//! Page boxes (Media/Crop/Trim/Bleed/Art), page size normalization and landscape spread split.

use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageBoxes {
    pub media: [f32; 4],
    pub crop: [f32; 4],
    pub trim: [f32; 4],
    pub bleed: [f32; 4],
    pub art: [f32; 4],
}

fn resolve_obj<'a>(doc: &'a Document, o: &'a Object) -> Option<&'a Object> {
    match o {
        Object::Reference(r) => doc.get_object(*r).ok(),
        other => Some(other),
    }
}

fn arr_corners_wh(doc: &Document, o: &Object) -> Option<[f32; 4]> {
    let a = resolve_obj(doc, o)?.as_array().ok()?;
    if a.len() < 4 { return None; }
    let n = |x: &Object| x.as_float().or_else(|_| x.as_i64().map(|v| v as f32)).unwrap_or(0.0);
    let (x0, x1) = (n(&a[0]).min(n(&a[2])), n(&a[0]).max(n(&a[2])));
    let (y0, y1) = (n(&a[1]).min(n(&a[3])), n(&a[1]).max(n(&a[3])));
    Some([x0, y0, (x1 - x0).max(1.0), (y1 - y0).max(1.0)])
}

fn box_corners_from_wh(r: [f32; 4]) -> [Object; 4] {
    [Object::Real(r[0] as f64), Object::Real(r[1] as f64), Object::Real((r[0] + r[2]) as f64), Object::Real((r[1] + r[3]) as f64)]
}

pub fn get_page_boxes(doc: &Document, page: u32) -> Result<PageBoxes, String> {
    let pid = *doc.get_pages().get(&page).ok_or_else(|| format!("页码 {page} 不存在"))?;
    let pd = doc.get_object(pid).and_then(|o| o.as_dict()).map_err(|e| e.to_string())?;
    let media = pd.get(b"MediaBox").ok().and_then(|o| arr_corners_wh(doc, o)).unwrap_or([0.0, 0.0, 612.0, 792.0]);
    let crop = pd.get(b"CropBox").ok().and_then(|o| arr_corners_wh(doc, o)).unwrap_or(media);
    let trim = pd.get(b"TrimBox").ok().and_then(|o| arr_corners_wh(doc, o)).unwrap_or(crop);
    let bleed = pd.get(b"BleedBox").ok().and_then(|o| arr_corners_wh(doc, o)).unwrap_or(crop);
    let art = pd.get(b"ArtBox").ok().and_then(|o| arr_corners_wh(doc, o)).unwrap_or(crop);
    Ok(PageBoxes { media, crop, trim, bleed, art })
}

pub fn set_page_box(doc: &mut Document, page: u32, kind: &str, rect: [f32; 4]) -> Result<(), String> {
    if rect[2] < 1.0 || rect[3] < 1.0 {
        return Err("页面框宽高必须大于 1 pt".into());
    }
    let key: &[u8] = match kind {
        "media" => b"MediaBox",
        "crop" => b"CropBox",
        "trim" => b"TrimBox",
        "bleed" => b"BleedBox",
        "art" => b"ArtBox",
        _ => return Err(format!("未知页面框类型: {kind}")),
    };
    let pid = *doc.get_pages().get(&page).ok_or_else(|| format!("页码 {page} 不存在"))?;
    if key != b"MediaBox" {
        let boxes = get_page_boxes(doc, page)?;
        let m = boxes.media; // [x, y, w, h]
        let mut r = rect;
        if r[0] < m[0] { r[2] -= m[0] - r[0]; r[0] = m[0]; }
        if r[1] < m[1] { r[3] -= m[1] - r[1]; r[1] = m[1]; }
        r[2] = r[2].max(1.0).min(m[0] + m[2] - r[0]).max(1.0);
        r[3] = r[3].max(1.0).min(m[1] + m[3] - r[1]).max(1.0);
        let c = box_corners_from_wh(r);
        if let Ok(d) = doc.get_object_mut(pid).and_then(|o| o.as_dict_mut()) {
            d.set(key, Object::Array(c.to_vec()));
        }
    } else if let Ok(d) = doc.get_object_mut(pid).and_then(|o| o.as_dict_mut()) {
        d.set(key, Object::Array(box_corners_from_wh(rect).to_vec()));
    }
    Ok(())
}

fn wrap_contents_with_cm(doc: &mut Document, page_id: ObjectId, cm_prefix: String) -> lopdf::Result<()> {
    let existing_items: Vec<Object> = doc.get_dictionary(page_id)?.get(b"Contents").ok()
        .and_then(|o| resolve_obj(doc, o))
        .and_then(|o| o.as_array().ok())
        .cloned()
        .unwrap_or_else(|| {
            doc.get_dictionary(page_id).ok().and_then(|d| d.get(b"Contents").ok().cloned()).map(|o| vec![o]).unwrap_or_default()
        });
    let pre = doc.add_object(Object::Stream(Stream::new(dictionary! {}, cm_prefix.into_bytes())));
    let post = doc.add_object(Object::Stream(Stream::new(dictionary! {}, b"\nQ\n".to_vec())));
    let mut new_arr = vec![Object::Reference(pre)];
    new_arr.extend(existing_items);
    new_arr.push(Object::Reference(post));
    if let Ok(d) = doc.get_object_mut(page_id).and_then(|o| o.as_dict_mut()) {
        d.set("Contents", Object::Array(new_arr));
    }
    Ok(())
}

fn scale_annots_on_page(doc: &mut Document, page_id: ObjectId, sx: f32, sy: f32, tx: f32, ty: f32) {
    let refs: Vec<ObjectId> = doc.get_object(page_id).ok().and_then(|o| o.as_dict().ok())
        .and_then(|d| d.get(b"Annots").ok())
        .and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok())
        .map(|arr| arr.iter().filter_map(|e| e.as_reference().ok()).collect()).unwrap_or_default();
    for oid in refs {
        let old_r = doc.get_object(oid).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"Rect").ok()).and_then(|o| arr_corners_wh(doc, o));
        if let Some(r) = old_r {
            let nx = tx + r[0] * sx;
            let ny = ty + r[1] * sy;
            let nw = r[2] * sx;
            let nh = r[3] * sy;
            if let Ok(d) = doc.get_object_mut(oid).and_then(|o| o.as_dict_mut()) {
                d.set("Rect", Object::Array(box_corners_from_wh([nx, ny, nw, nh]).to_vec()));
            }
        }
    }
}

pub fn resize_pages_to(doc: &mut Document, target_w: f32, target_h: f32, pages: &[u32], aspect_fit: bool) -> Result<usize, String> {
    if target_w < 10.0 || target_h < 10.0 { return Err("目标页面尺寸过小".into()); }
    let page_map = doc.get_pages();
    let targets: Vec<(u32, ObjectId)> = if pages.is_empty() {
        page_map.iter().map(|(k, v)| (*k, *v)).collect()
    } else {
        pages.iter().filter_map(|p| page_map.get(p).map(|id| (*p, *id))).collect()
    };
    if targets.is_empty() { return Err("没有匹配的页面".into()); }
    let mut done = 0usize;
    for (_, pid) in targets {
        let m = media_rect_corners(doc, pid);
        let (mx, my, mw, mh) = (m[0], m[1], m[2], m[3]);
        let (sx, sy, tx, ty) = if aspect_fit {
            let s = (target_w / mw).min(target_h / mh);
            (s, s, (target_w - mw * s) * 0.5 - mx * s, (target_h - mh * s) * 0.5 - my * s)
        } else {
            let sx = target_w / mw;
            let sy = target_h / mh;
            (sx, sy, -mx * sx, -my * sy)
        };
        wrap_contents_with_cm(doc, pid, format!("q\n{sx:.5} 0 0 {sy:.5} {tx:.3} {ty:.3} cm\n")).map_err(|e| e.to_string())?;
        scale_annots_on_page(doc, pid, sx, sy, tx, ty);
        if let Ok(d) = doc.get_object_mut(pid).and_then(|o| o.as_dict_mut()) {
            d.set("MediaBox", Object::Array(box_corners_from_wh([0.0, 0.0, target_w, target_h]).to_vec()));
            d.remove(b"CropBox");
        }
        done += 1;
    }
    Ok(done)
}

fn media_rect_corners(doc: &Document, pid: ObjectId) -> [f32; 4] {
    doc.get_object(pid).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"MediaBox").ok()).and_then(|o| arr_corners_wh(doc, o)).unwrap_or([0.0, 0.0, 612.0, 792.0])
}

fn increment_count_chain(doc: &mut Document, start_parent: ObjectId) {
    let mut cur = Some(start_parent);
    let mut hops = 0;
    while let Some(id) = cur {
        hops += 1;
        if hops > 64 { break; }
        if let Ok(Object::Dictionary(d)) = doc.get_object_mut(id) {
            let c = d.get(b"Count").ok().and_then(|o| o.as_i64().ok()).unwrap_or(1);
            d.set("Count", Object::from(c + 1));
            cur = d.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
        } else { break; }
    }
}

/// Split landscape/two-column pages vertically into left and right half pages via /CropBox.
pub fn split_pages_halves(doc: &mut Document, pages: &[u32]) -> Result<usize, String> {
    let page_map = doc.get_pages();
    // Sort descending by page number so insertion into parent Kids does not shift lower target positions.
    let mut targets: Vec<(u32, ObjectId)> = if pages.is_empty() {
        page_map.iter().map(|(k, v)| (*k, *v)).collect()
    } else {
        pages.iter().filter_map(|p| page_map.get(p).map(|id| (*p, *id))).collect()
    };
    targets.sort_by(|a, b| b.0.cmp(&a.0));
    let mut count = 0usize;

    for (_, pid) in targets {
        let orig_dict = doc.get_object(pid).and_then(|o| o.as_dict()).map_err(|e| e.to_string())?.clone();
        let parent_oid = orig_dict.get(b"Parent").ok().and_then(|o| o.as_reference().ok())
            .or_else(|| doc.get_pages().values().next().and_then(|p| doc.get_object(*p).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"Parent").ok().and_then(|x| x.as_reference().ok()))))
            .ok_or_else(|| "找不到页面父节点".to_string())?;

        let m = media_rect_corners(doc, pid); // [x, y, w, h]
        let mid = m[0] + m[2] * 0.5;
        let left_wh = [m[0], m[1], mid - m[0], m[3]];
        let right_wh = [mid, m[1], m[0] + m[2] - mid, m[3]];

        let right_id = doc.add_object(Object::Dictionary(orig_dict));
        // Insert right_id immediately after pid in parent Kids array.
        let kids_info = doc.get_object(parent_oid).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"Kids").ok()).and_then(|o| o.as_array().ok()).cloned().unwrap_or_default();
        let mut kids = kids_info;
        let pos = kids.iter().position(|k| k.as_reference().ok() == Some(pid)).unwrap_or(kids.len().saturating_sub(1));
        if pos < kids.len() { kids.insert(pos + 1, Object::Reference(right_id)); } else { kids.push(Object::Reference(right_id)); }
        if let Ok(d) = doc.get_object_mut(parent_oid).and_then(|o| o.as_dict_mut()) {
            d.set("Kids", Object::Array(kids));
        }
        increment_count_chain(doc, parent_oid);

        let l_c = box_corners_from_wh(left_wh);
        let r_c = box_corners_from_wh(right_wh);
        if let Ok(d) = doc.get_object_mut(pid).and_then(|o| o.as_dict_mut()) { d.set("CropBox", Object::Array(l_c.to_vec())); }
        if let Ok(d) = doc.get_object_mut(right_id).and_then(|o| o.as_dict_mut()) { d.set("CropBox", Object::Array(r_c.to_vec())); }
        count += 1;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn landscape_doc(pages: usize) -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let mut kids = Vec::new();
        for _ in 0..pages {
            let cid = doc.add_object(Stream::new(dictionary! {}, b"BT /F1 12 Tf 50 300 Td (landscape) Tj ET".to_vec()));
            let pid = doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => Object::Reference(pages_id),
                "MediaBox" => vec![Object::from(0), Object::from(0), Object::from(842), Object::from(595)],
                "Resources" => dictionary! {},
                "Contents" => Object::Reference(cid),
            });
            kids.push(Object::from(pid));
        }
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => pages as i64 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        doc
    }

    #[test]
    fn get_set_page_boxes_works() {
        let mut doc = landscape_doc(1);
        let b0 = get_page_boxes(&doc, 1).unwrap();
        assert_eq!(b0.media[2], 842.0);
        set_page_box(&mut doc, 1, "crop", [20.0, 30.0, 500.0, 500.0]).unwrap();
        set_page_box(&mut doc, 1, "trim", [30.0, 40.0, 400.0, 400.0]).unwrap();
        let d = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        let b = get_page_boxes(&d, 1).unwrap();
        assert_eq!(b.crop[0], 20.0);
        assert_eq!(b.crop[2], 500.0);
        assert_eq!(b.trim[0], 30.0);
    }

    #[test]
    fn resize_pages_wraps_cm_and_updates_mediabox() {
        let mut doc = landscape_doc(2);
        crate::pro::add_attachment(&mut doc, "keep", b"x".to_vec()).unwrap();
        let n = resize_pages_to(&mut doc, 595.0, 842.0, &[], true).unwrap();
        assert_eq!(n, 2);
        let d = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        let b = get_page_boxes(&d, 1).unwrap();
        assert_eq!(b.media[2], 595.0);
        assert_eq!(b.media[3], 842.0);
        let raw_content = d.get_page_content(d.get_pages()[&1]);
        let s = String::from_utf8_lossy(&raw_content);
        assert!(s.contains("cm") && s.contains("Q"), "content wrapped with cm scale transform: {s}");
    }

    #[test]
    fn split_landscape_produces_left_and_right_crop_pages() {
        let mut doc = landscape_doc(2);
        let n = split_pages_halves(&mut doc, &[1]).unwrap();
        assert_eq!(n, 1);
        assert_eq!(doc.get_pages().len(), 3, "splitting 1 page of 2 gives 3 pages");
        let d = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        assert_eq!(d.get_pages().len(), 3);
        let b1 = get_page_boxes(&d, 1).unwrap();
        let b2 = get_page_boxes(&d, 2).unwrap();
        assert!((b1.crop[2] - 421.0).abs() < 0.5, "page 1 left half crop width: {}", b1.crop[2]);
        assert!((b2.crop[0] - 421.0).abs() < 0.5 && (b2.crop[2] - 421.0).abs() < 0.5, "page 2 right half crop: {:?}", b2.crop);
    }
}
