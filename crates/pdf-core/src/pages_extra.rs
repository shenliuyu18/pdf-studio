//! Additional professional page tools, auto-bookmarks from font hierarchy and annotation CSV export.

use crate::annot_v2::PdfAnnotItem;
use crate::ops;
use crate::outline_v2::{get_outline, write_outline_tree, OutlineNode};
use crate::textedit::analyze_text_runs;
use crate::{PdfError, Result};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use std::collections::{BTreeMap, HashMap};

pub fn reverse_pages(doc: &mut Document) -> Result<usize> {
    let total = doc.get_pages().len() as u32;
    if total == 0 { return Ok(0); }
    let order: Vec<u32> = (1..=total).rev().collect();
    ops::reorder_pages(doc, &order)?;
    Ok(total as usize)
}

pub fn build_interleaved(a: Document, b: Document, reverse_second: bool) -> Result<Document> {
    let na = a.get_pages().len();
    let nb = b.get_pages().len();
    if na == 0 || nb == 0 {
        return Err(PdfError::msg("两份 PDF 均需至少包含 1 页才能交叉合并"));
    }
    let mut merged = ops::merge(vec![a, b])?;
    // After merge, first na pages are A in original order, next nb pages are B in original order.
    let mut order: Vec<u32> = Vec::with_capacity(na + nb);
    for i in 0..na.max(nb) {
        if i < na { order.push((i + 1) as u32); }
        if i < nb {
            let b_idx = if reverse_second { nb - 1 - i } else { i };
            order.push((na + b_idx + 1) as u32);
        }
    }
    ops::reorder_pages(&mut merged, &order)?;
    Ok(merged)
}

fn parse_hex_rgb(hex: &str) -> Result<(f64, f64, f64)> {
    let h = hex.trim().trim_start_matches('#');
    if h.len() != 6 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(PdfError::msg(format!("颜色格式无效：{hex}（需为 #RRGGBB）")));
    }
    let r = u8::from_str_radix(&h[0..2], 16).map_err(|_| PdfError::msg("颜色解析失败"))?;
    let g = u8::from_str_radix(&h[2..4], 16).map_err(|_| PdfError::msg("颜色解析失败"))?;
    let b = u8::from_str_radix(&h[4..6], 16).map_err(|_| PdfError::msg("颜色解析失败"))?;
    Ok((r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0))
}

pub(crate) fn inherited_media_box(doc: &Document, page_id: ObjectId) -> [f64; 4] {
    let mut cur = page_id;
    for _ in 0..32 {
        if let Ok(Object::Dictionary(d)) = doc.get_object(cur) {
            if let Ok(mb) = d.get(b"MediaBox") {
                let arr = match mb {
                    Object::Array(a) => Some(a.clone()),
                    Object::Reference(r) => doc.get_object(*r).ok().and_then(|o| o.as_array().ok()).cloned(),
                    _ => None,
                };
                if let Some(a) = arr {
                    if a.len() == 4 {
                        let nums: Vec<f64> = a.iter().map(|o| match o {
                            Object::Integer(n) => *n as f64,
                            Object::Real(f) => *f as f64,
                            _ => 0.0,
                        }).collect();
                        return [nums[0], nums[1], nums[2], nums[3]];
                    }
                }
            }
            if let Ok(Object::Reference(p)) = d.get(b"Parent") {
                cur = *p;
                continue;
            }
        }
        break;
    }
    [0.0, 0.0, 595.28, 841.89]
}

fn resolve_dict(doc: &Document, o: &Object) -> Option<Dictionary> {
    match o {
        Object::Dictionary(d) => Some(d.clone()),
        Object::Reference(r) => doc.get_object(*r).ok().and_then(|x| x.as_dict().ok()).cloned(),
        _ => None,
    }
}

fn inherited_resources(doc: &Document, page_id: ObjectId) -> Dictionary {
    let mut cur = page_id;
    for _ in 0..32 {
        if let Ok(Object::Dictionary(d)) = doc.get_object(cur) {
            if let Ok(res) = d.get(b"Resources") {
                if let Some(rd) = resolve_dict(doc, res) { return rd; }
            }
            if let Ok(Object::Reference(p)) = d.get(b"Parent") {
                cur = *p;
                continue;
            }
        }
        break;
    }
    dictionary! { "Font" => dictionary! {} }
}

fn ensure_page_extgstate(doc: &mut Document, page_id: ObjectId, alpha: f64) -> Result<String> {
    // Clone resources and ExtGState into page-private dictionaries so inline/inherited/shared
    // dictionaries keep all Font/XObject entries and never get mutated across pages.
    let mut res_dict = inherited_resources(doc, page_id);
    let mut extgs_dict = match res_dict.get(b"ExtGState") {
        Ok(o) => resolve_dict(doc, o).unwrap_or_default(),
        Err(_) => Dictionary::new(),
    };
    let mut idx = 1usize;
    let gs_name = loop {
        let cand = format!("PSBgGS{idx}");
        if extgs_dict.get(cand.as_bytes()).is_err() { break cand; }
        idx += 1;
    };
    let gs_obj = dictionary! {
        "Type" => "ExtGState",
        "ca" => Object::Real(alpha.clamp(0.0, 1.0)),
        "CA" => Object::Real(alpha.clamp(0.0, 1.0)),
    };
    let gs_dict_id = doc.add_object(Object::Dictionary(gs_obj));
    extgs_dict.set(gs_name.as_bytes(), Object::Reference(gs_dict_id));
    let extgs_id = doc.add_object(Object::Dictionary(extgs_dict));
    res_dict.set("ExtGState", Object::Reference(extgs_id));
    let res_id = doc.add_object(Object::Dictionary(res_dict));
    if let Ok(Object::Dictionary(pd)) = doc.get_object_mut(page_id) {
        pd.set("Resources", Object::Reference(res_id));
    } else {
        return Err(PdfError::msg("无法更新页面资源字典"));
    }
    Ok(gs_name)
}

fn content_stream_items(doc: &Document, old: Option<Object>) -> Vec<Object> {
    match old {
        Some(Object::Array(existing)) => existing,
        Some(Object::Reference(r)) => {
            match doc.get_object(r) {
                Ok(Object::Array(arr)) => arr.clone(),
                Ok(Object::Stream(_)) => vec![Object::Reference(r)],
                _ => Vec::new(),
            }
        }
        Some(Object::Stream(_)) => Vec::new(), // inline stream dictionaries are non-standard in page Contents; omit rather than nest invalid refs
        _ => Vec::new(),
    }
}

pub fn set_page_background(doc: &mut Document, color_hex: &str, opacity: f32, pages: Option<&[u32]>) -> Result<usize> {
    let (r, g, b) = parse_hex_rgb(color_hex)?;
    let alpha = opacity.clamp(0.05, 1.0) as f64;
    let all_pages = doc.get_pages();
    let target: Vec<u32> = match pages {
        Some(list) if !list.is_empty() => {
            for p in list {
                if !all_pages.contains_key(p) {
                    return Err(PdfError::msg(format!("页码超出范围：{p}")));
                }
            }
            list.to_vec()
        }
        _ => all_pages.keys().copied().collect(),
    };
    for p in &target {
        let page_id = *all_pages.get(p).unwrap();
        let gs_name = ensure_page_extgstate(doc, page_id, alpha)?;
        let mb = inherited_media_box(doc, page_id);
        let (x0, y0, x1, y1) = (mb[0].min(mb[2]), mb[1].min(mb[3]), mb[0].max(mb[2]), mb[1].max(mb[3]));
        let w = (x1 - x0).max(1.0);
        let h = (y1 - y0).max(1.0);
        let content = format!(
            "q /{gs_name} gs {r:.4} {g:.4} {b:.4} rg {x0:.2} {y0:.2} {w:.2} {h:.2} re f Q\n"
        );
        let stream_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
        let old = doc.get_object(page_id).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"Contents").ok().cloned());
        let mut arr: Vec<Object> = vec![Object::Reference(stream_id)];
        arr.extend(content_stream_items(doc, old));
        if let Ok(Object::Dictionary(d)) = doc.get_object_mut(page_id) {
            d.set("Contents", Object::Array(arr));
        }
    }
    Ok(target.len())
}


/// Draw a background image (PNG/JPEG bytes) beneath page content using page-private XObject resources.
pub fn set_page_background_image(doc: &mut Document, image_bytes: &[u8], fit: &str, opacity: f32, pages: Option<&[u32]>) -> Result<usize> {
    if !matches!(fit, "fit" | "fill" | "stretch") {
        return Err(PdfError::msg("背景图片填充模式须为 fit（适应）、fill（铺满裁剪）或 stretch（拉伸）"));
    }
    let img_stream = lopdf::xobject::image_from(image_bytes.to_vec())
        .map_err(|e| PdfError::msg(format!("背景图片解码失败（支持 PNG/JPEG）：{e}")))?;
    let (iw, ih) = match (img_stream.dict.get(b"Width").ok(), img_stream.dict.get(b"Height").ok()) {
        (Some(Object::Integer(w)), Some(Object::Integer(h))) => (*w as f64, *h as f64),
        _ => return Err(PdfError::msg("背景图片尺寸信息缺失")),
    };
    if iw <= 0.0 || ih <= 0.0 { return Err(PdfError::msg("背景图片尺寸无效")); }
    let img_id = doc.add_object(Object::Stream(img_stream));

    let alpha = opacity.clamp(0.05, 1.0) as f64;
    let all_pages = doc.get_pages();
    let target: Vec<u32> = match pages {
        Some(list) if !list.is_empty() => {
            for p in list {
                if !all_pages.contains_key(p) {
                    return Err(PdfError::msg(format!("页码超出范围：{p}")));
                }
            }
            list.to_vec()
        }
        _ => all_pages.keys().copied().collect(),
    };

    for p in &target {
        let page_id = *all_pages.get(p).unwrap();
        let gs_name = ensure_page_extgstate(doc, page_id, alpha)?;
        // ensure_page_extgstate just installed a page-private indirect Resources dictionary
        let res_id = doc.get_object(page_id).ok().and_then(|o| o.as_dict().ok())
            .and_then(|d| d.get(b"Resources").ok()).and_then(|o| o.as_reference().ok())
            .ok_or_else(|| PdfError::msg("页面私有资源字典缺失"))?;
        let mut xobj_dict = match doc.get_object(res_id) {
            Ok(Object::Dictionary(rd)) => match rd.get(b"XObject") {
                Ok(xo) => resolve_dict(doc, xo).unwrap_or_default(),
                Err(_) => Dictionary::new(),
            },
            _ => Dictionary::new(),
        };
        let mut xi = 1usize;
        let img_name = loop {
            let cand = format!("PSBgImg{xi}");
            if xobj_dict.get(cand.as_bytes()).is_err() { break cand; }
            xi += 1;
        };
        xobj_dict.set(img_name.as_bytes(), Object::Reference(img_id));
        let xobj_id = doc.add_object(Object::Dictionary(xobj_dict));
        if let Ok(Object::Dictionary(rd)) = doc.get_object_mut(res_id) {
            rd.set("XObject", Object::Reference(xobj_id));
        }

        let mb = inherited_media_box(doc, page_id);
        let x0 = mb[0].min(mb[2]);
        let y0 = mb[1].min(mb[3]);
        let pw = (mb[2] - mb[0]).abs().max(1.0);
        let ph = (mb[3] - mb[1]).abs().max(1.0);
        let (dw, dh) = match fit {
            "stretch" => (pw, ph),
            "fit" => {
                let s = (pw / iw).min(ph / ih);
                (iw * s, ih * s)
            }
            _ => { // fill (cover)
                let s = (pw / iw).max(ph / ih);
                (iw * s, ih * s)
            }
        };
        let dx = x0 + (pw - dw) / 2.0;
        let dy = y0 + (ph - dh) / 2.0;
        let content = format!(
            "q /{gs_name} gs {dw:.2} 0 0 {dh:.2} {dx:.2} {dy:.2} cm /{img_name} Do Q\n"
        );
        let stream_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
        let old = doc.get_object(page_id).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"Contents").ok().cloned());
        let mut arr: Vec<Object> = vec![Object::Reference(stream_id)];
        arr.extend(content_stream_items(doc, old));
        if let Ok(Object::Dictionary(d)) = doc.get_object_mut(page_id) {
            d.set("Contents", Object::Array(arr));
        }
    }
    Ok(target.len())
}

pub fn set_page_labels(doc: &mut Document, style: &str, front_roman_pages: u32, start: i64, prefix: Option<&str>) -> Result<usize> {
    let s_name: &[u8] = match style {
        "decimal" => b"D",
        "lower-roman" => b"r",
        "upper-roman" => b"R",
        _ => return Err(PdfError::msg("不支持的页码标签样式")),
    };
    let total = doc.get_pages().len();
    let front = (front_roman_pages as usize).min(total);
    let pdf_str = |px: &str| -> Object {
        if px.is_ascii() {
            Object::String(px.as_bytes().to_vec(), lopdf::StringFormat::Literal)
        } else {
            let mut b = vec![0xFEu8, 0xFFu8];
            for u in px.encode_utf16() { b.extend_from_slice(&u.to_be_bytes()); }
            Object::String(b, lopdf::StringFormat::Hexadecimal)
        }
    };
    let make_entry = |s: &[u8], st: i64, px: Option<&str>| {
        let mut d = Dictionary::new();
        d.set("S", Object::Name(s.to_vec()));
        d.set("St", Object::Integer(st.max(1)));
        if let Some(px) = px.filter(|x| !x.is_empty()) {
            d.set("P", pdf_str(px));
        }
        Object::Dictionary(d)
    };
    let mut nums: Vec<Object> = Vec::new();
    if front > 0 {
        nums.push(Object::Integer(0));
        nums.push(make_entry(b"r", 1, None));
        if front < total {
            nums.push(Object::Integer(front as i64));
            nums.push(make_entry(s_name, start, prefix));
        }
    } else {
        nums.push(Object::Integer(0));
        nums.push(make_entry(s_name, start, prefix));
    }
    let count = nums.len() / 2;
    let mut pl = Dictionary::new();
    pl.set("Nums", Object::Array(nums));
    let cat_id = doc.trailer.get(b"Root").and_then(|o| o.as_reference()).map_err(|_| PdfError::msg("缺少文档目录根对象"))?;
    if let Ok(Object::Dictionary(cat)) = doc.get_object_mut(cat_id) {
        cat.set("PageLabels", Object::Dictionary(pl));
    } else {
        return Err(PdfError::msg("无法写入 PageLabels"));
    }
    Ok(count)
}

#[derive(Debug, Clone)]
struct LineCluster {
    page: u32,
    y: f32,
    size: f32,
    text: String,
}

fn child_list_mut<'a>(root: &'a mut Vec<OutlineNode>, path: &[usize]) -> &'a mut Vec<OutlineNode> {
    let mut cur = root;
    for &idx in path {
        cur = &mut cur[idx].children;
    }
    cur
}

pub fn auto_bookmarks(doc: &mut Document, replace_existing: bool) -> Result<usize> {
    let pages: Vec<u32> = doc.get_pages().keys().copied().collect();
    let mut clusters: Vec<LineCluster> = Vec::new();
    for p in pages {
        let runs = analyze_text_runs(doc, p).unwrap_or_default();
        let mut page_lines: Vec<LineCluster> = Vec::new();
        for r in runs {
            let t = r.text.trim();
            if t.is_empty() { continue; }
            if let Some(lc) = page_lines.iter_mut().find(|lc| (lc.y - r.y).abs() < 2.2 && (lc.size - r.size).abs() < 0.9) {
                lc.text.push_str(t);
            } else {
                page_lines.push(LineCluster { page: p, y: r.y, size: r.size, text: t.to_string() });
            }
        }
        page_lines.sort_by(|a, b| b.y.partial_cmp(&a.y).unwrap_or(std::cmp::Ordering::Equal));
        clusters.extend(page_lines);
    }

    // Body font size = character-weighted mode of integer-rounded font sizes
    let mut weight: HashMap<i32, usize> = HashMap::new();
    for c in &clusters {
        let n = c.text.chars().count();
        *weight.entry(c.size.round() as i32).or_insert(0) += n;
    }
    let body_size = weight.into_iter().max_by_key(|(_, w)| *w).map(|(s, _)| s as f32).unwrap_or(10.0);

    let mut candidates: Vec<LineCluster> = clusters.into_iter().filter(|c| {
        let clean = c.text.trim();
        let n = clean.chars().count();
        if n < 2 || n > 70 { return false; }
        if clean.chars().all(|ch| ch.is_ascii_digit()) { return false; }
        c.size.round() >= body_size.round() + 2.0
    }).collect();

    if candidates.is_empty() { return Ok(0); }
    if candidates.len() > 400 { candidates.truncate(400); }

    let mut sizes: Vec<i32> = candidates.iter().map(|c| c.size.round() as i32).collect();
    sizes.sort_unstable();
    sizes.dedup();
    sizes.reverse();

    let mut tree: Vec<OutlineNode> = if replace_existing { Vec::new() } else { get_outline(doc) };
    let mut stack: Vec<usize> = Vec::new();
    let mut created = 0usize;
    for c in candidates {
        let sz = c.size.round() as i32;
        let depth = sizes.iter().position(|&s| s == sz).unwrap_or(0).min(2);
        stack.truncate(depth);
        let node = OutlineNode {
            id: String::new(),
            title: c.text.trim().to_string(),
            page: c.page,
            bold: depth == 0,
            color: [0.0, 0.0, 0.0],
            children: Vec::new(),
        };
        let list = child_list_mut(&mut tree, &stack);
        list.push(node);
        stack.push(list.len() - 1);
        created += 1;
    }
    write_outline_tree(doc, &tree).map_err(|e| PdfError::msg(e))?;
    Ok(created)
}

fn csv_field(s: &str) -> String {
    // Neutralize spreadsheet formula injection (=, +, -, @ after leading spaces/tabs).
    let trimmed = s.trim_start_matches([' ', '\t']);
    let safe: std::borrow::Cow<'_, str> = if trimmed.starts_with(['=', '+', '-', '@']) {
        std::borrow::Cow::Owned(format!("'{s}"))
    } else {
        std::borrow::Cow::Borrowed(s)
    };
    let v = safe.as_ref();
    let needs = v.contains(',') || v.contains('"') || v.contains('\n') || v.contains('\r');
    if needs {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v.to_string()
    }
}

pub fn annots_to_csv(items: &[PdfAnnotItem], ids_filter: Option<&[String]>) -> String {
    let allowed: Option<std::collections::HashSet<&str>> = ids_filter.map(|v| v.iter().map(|s| s.as_str()).collect());
    let keep = |a: &PdfAnnotItem| -> bool {
        match &allowed {
            None => true,
            Some(set) => set.contains(a.id.as_str()) || set.contains(a.in_reply_to.as_str()),
        }
    };
    let selected: Vec<&PdfAnnotItem> = items.iter().filter(|a| keep(a) && a.in_reply_to.is_empty()).collect();
    let mut out = String::from("序号,页码,类型,批注内容,作者标题,审阅状态,回复数,回复摘要,批注ID\n");
    for (i, item) in selected.iter().enumerate() {
        let replies: Vec<String> = items.iter()
            .filter(|r| r.in_reply_to == item.id)
            .map(|r| r.contents.replace('\n', " ").trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let row = vec![
            (i + 1).to_string(),
            item.page.to_string(),
            csv_field(&item.subtype),
            csv_field(&item.contents),
            csv_field(&item.title),
            csv_field(&item.state),
            replies.len().to_string(),
            csv_field(&replies.join(" | ")),
            csv_field(&item.id),
        ];
        out.push_str(&row.join(","));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    
    fn make_doc(pages: &[&str]) -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        });
        let mut kids = Vec::new();
        for (i, body) in pages.iter().enumerate() {
            let stream = Stream::new(dictionary! {}, body.as_bytes().to_vec());
            let cid = doc.add_object(stream);
            let pid = doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => Object::Reference(pages_id),
                "MediaBox" => vec![0.into(), 0.into(), 600.into(), 800.into()],
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => Object::Reference(font_id) } },
                "Contents" => Object::Reference(cid),
            });
            let _ = i;
            kids.push(Object::Reference(pid));
        }
        let count = kids.len() as i64;
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => kids, "Count" => count, "MediaBox" => vec![0.into(),0.into(),600.into(),800.into()],
        }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) });
        doc.trailer.set("Root", Object::Reference(cat));
        doc
    }

    #[test]
    fn reverse_pages_flips_order_and_reversible() {
        let mut doc = make_doc(&[
            "BT /F1 12 Tf 72 700 Td (P1) Tj ET",
            "BT /F1 12 Tf 72 700 Td (P2) Tj ET",
            "BT /F1 12 Tf 72 700 Td (P3) Tj ET",
        ]);
        assert_eq!(reverse_pages(&mut doc).unwrap(), 3);
        let texts = crate::extract_text(&doc);
        assert!(texts[0].contains("P3") && texts[2].contains("P1"), "unexpected texts: {texts:?}");
        assert!(crate::load(&crate::save_to_bytes(&doc).unwrap()).is_ok());
    }

    #[test]
    fn interleave_alternates_and_reverse_second() {
        let a = make_doc(&["BT (A1) Tj", "BT (A2) Tj"]);
        let b = make_doc(&["BT (B1) Tj", "BT (B2) Tj", "BT (B3) Tj"]);
        let mut merged = build_interleaved(a, b, false).unwrap();
        assert_eq!(merged.get_pages().len(), 5);
        let t = crate::extract_text(&merged);
        assert!(t[0].contains("A1") && t[1].contains("B1") && t[2].contains("A2") && t[3].contains("B2") && t[4].contains("B3"), "got {t:?}");

        let a2 = make_doc(&["BT (A1) Tj", "BT (A2) Tj"]);
        let b2 = make_doc(&["BT (B1) Tj", "BT (B2) Tj", "BT (B3) Tj"]);
        let m2 = build_interleaved(a2, b2, true).unwrap();
        let t2 = crate::extract_text(&m2);
        assert!(t2[0].contains("A1") && t2[1].contains("B3") && t2[2].contains("A2") && t2[4].contains("B1"), "reverseB got {t2:?}");
        let _ = &mut merged;
    }

    #[test]
    fn page_background_prepends_content_and_sets_opacity() {
        let mut doc = make_doc(&["BT /F1 12 Tf 72 700 Td (Hello) Tj ET"]);
        assert_eq!(set_page_background(&mut doc, "#fff8e7", 0.35, None).unwrap(), 1);
        let pages = doc.get_pages();
        let pid = pages[&1];
        let contents = doc.get_object(doc.get_dictionary(pid).unwrap().get(b"Contents").unwrap().as_array().unwrap()[0].as_reference().unwrap()).unwrap();
        let data = contents.as_stream().unwrap().decompressed_content().unwrap_or_else(|_| contents.as_stream().unwrap().content.clone());
        let s = String::from_utf8_lossy(&data);
        assert!(s.contains("1.0000") || s.contains("0.9686"), "missing fill color: {s}");
        assert!(s.contains("re f"), "missing rect fill: {s}");
        assert!(doc.get_dictionary(pid).unwrap().get(b"Resources").is_ok());
    }

    #[test]
    fn page_labels_writes_num_tree() {
        let mut doc = make_doc(&["BT (x) Tj", "BT (y) Tj", "BT (z) Tj"]);
        assert_eq!(set_page_labels(&mut doc, "decimal", 2, 1, None).unwrap(), 2);
        let cat_id = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
        let cat = doc.get_object(cat_id).unwrap().as_dict().unwrap();
        let pl = cat.get(b"PageLabels").unwrap().as_dict().unwrap();
        let nums = pl.get(b"Nums").unwrap().as_array().unwrap();
        assert_eq!(nums.len(), 4);
        assert_eq!(nums[0].as_i64().unwrap(), 0);
        assert_eq!(nums[2].as_i64().unwrap(), 2);
        let d0 = nums[1].as_dict().unwrap();
        assert_eq!(d0.get(b"S").unwrap().as_name().unwrap(), b"r");
    }

    #[test]
    fn auto_bookmarks_builds_hierarchy_from_font_sizes() {
        let mut doc = make_doc(&[
            "BT /F1 20 Tf 72 730 Td (Chapter One) Tj ET\nBT /F1 14 Tf 72 680 Td (Section 1.1 Intro) Tj ET\nBT /F1 10 Tf 72 640 Td (body text here body text here body) Tj ET",
            "BT /F1 14 Tf 72 700 Td (Section 1.2 Detail) Tj ET\nBT /F1 10 Tf 72 660 Td (more body content more body content more) Tj ET",
            "BT /F1 20 Tf 72 730 Td (Chapter Two) Tj ET\nBT /F1 10 Tf 72 680 Td (more body content more body content more) Tj ET",
        ]);
        let n = auto_bookmarks(&mut doc, false).unwrap();
        assert_eq!(n, 4, "expected 2 H1 + 2 H2 total 4, actual {n}");
        let tree = get_outline(&doc);
        assert_eq!(tree.len(), 2);
        assert_eq!(tree[0].title, "Chapter One");
        assert_eq!(tree[0].children.len(), 2);
        assert_eq!(tree[0].children[0].title, "Section 1.1 Intro");
        assert_eq!(tree[0].children[1].title, "Section 1.2 Detail");
        assert_eq!(tree[0].children[1].page, 2);
        assert_eq!(tree[1].title, "Chapter Two");
        assert_eq!(tree[1].page, 3);
    }

    #[test]
    fn csv_escapes_quotes_commas_newlines() {
        let items = vec![PdfAnnotItem {
            id: "a1".into(), page: 2, subtype: "highlight".into(), pdf_subtype: "Highlight".into(),
            rect: [0.0, 0.0, 10.0, 10.0], color: [1.0, 0.0, 0.0], opacity: 1.0, line_width: 1.0,
            contents: "第一行,含\"引号\"\n第二行".into(), title: "张三".into(), subject: String::new(),
            state: "已接受".into(), quads: vec![], quad_raw: vec![], points: vec![], ink_paths: vec![],
            in_reply_to: String::new(), flags: 0,
        }];
        let csv = annots_to_csv(&items, None);
        assert!(csv.starts_with("序号,页码"));
        assert!(csv.contains("\"第一行,含\"\"引号\"\"\n第二行\""));
    }

    #[test]
    fn background_preserves_inline_and_inherited_fonts_and_flattens_contents_ref() {
        let mut doc = make_doc(&[
            "BT /F1 12 Tf 72 700 Td (InlineRes) Tj ET",
            "BT /F1 12 Tf 72 700 Td (InheritRes) Tj ET",
        ]);
        let pages = doc.get_pages();
        let p1 = pages[&1];
        let p2 = pages[&2];
        // Page 1: inline Resources (already inline in make_doc) + Contents as Reference to an Array.
        let s1 = doc.get_dictionary(p1).unwrap().get(b"Contents").unwrap().as_reference().unwrap();
        let s2_extra = doc.add_object(Stream::new(dictionary! {}, b"q Q\n".to_vec()));
        let arr_id = doc.add_object(Object::Array(vec![Object::Reference(s1), Object::Reference(s2_extra)]));
        doc.get_object_mut(p1).unwrap().as_dict_mut().unwrap().set("Contents", Object::Reference(arr_id));

        // Page 2: remove direct Resources and MediaBox so both must come from /Parent Pages node.
        doc.get_object_mut(p2).unwrap().as_dict_mut().unwrap().remove(b"Resources");
        doc.get_object_mut(p2).unwrap().as_dict_mut().unwrap().remove(b"MediaBox");
        let pages_id = doc.get_object(p2).unwrap().as_dict().unwrap().get(b"Parent").unwrap().as_reference().unwrap();
        // Use real font ref from page 1 for validity check instead of arbitrary id
        let font_obj = doc.get_dictionary(p1).unwrap().get(b"Resources").unwrap().as_dict().unwrap().get(b"Font").unwrap().as_dict().unwrap().get(b"F1").unwrap().clone();
        doc.get_object_mut(pages_id).unwrap().as_dict_mut().unwrap().set("Resources", dictionary! { "Font" => dictionary! { "F1" => font_obj } });

        set_page_background(&mut doc, "#80c0ff", 0.5, Some(&[1, 2])).unwrap();

        for pid in [p1, p2] {
            let res = resolve_dict(&doc, doc.get_dictionary(pid).unwrap().get(b"Resources").unwrap()).unwrap();
            let fonts = resolve_dict(&doc, res.get(b"Font").unwrap()).unwrap();
            assert!(fonts.get(b"F1").is_ok(), "font resource must survive background on page {pid:?}");
            let c_arr = doc.get_dictionary(pid).unwrap().get(b"Contents").unwrap().as_array().unwrap();
            for item in c_arr {
                assert!(matches!(item, Object::Reference(_)), "Contents array must contain stream refs, got {item:?}");
            }
        }
        assert_eq!(doc.get_dictionary(p1).unwrap().get(b"Contents").unwrap().as_array().unwrap().len(), 3);
        // Re-applying background a second time must create distinct ExtGState names instead of clobbering shared ones
        set_page_background(&mut doc, "#00ff00", 0.8, Some(&[1])).unwrap();
        let res1 = resolve_dict(&doc, doc.get_dictionary(p1).unwrap().get(b"Resources").unwrap()).unwrap();
        let ext1 = resolve_dict(&doc, res1.get(b"ExtGState").unwrap()).unwrap();
        assert!(ext1.len() >= 2, "second background gets its own ExtGState name: {}", ext1.len());
    }

    #[test]
    fn page_labels_utf16_prefix_and_front_clamp() {
        let mut doc = make_doc(&["BT (x) Tj", "BT (y) Tj"]);
        assert_eq!(set_page_labels(&mut doc, "decimal", 5, 1, Some("附-")).unwrap(), 1);
        let cat_id = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
        let pl = doc.get_object(cat_id).unwrap().as_dict().unwrap().get(b"PageLabels").unwrap().as_dict().unwrap();
        let nums = pl.get(b"Nums").unwrap().as_array().unwrap();
        assert_eq!(nums.len(), 2, "front_roman_pages >= total must not emit out-of-range key");
        assert_eq!(nums[0].as_i64().unwrap(), 0);

        set_page_labels(&mut doc, "decimal", 0, 3, Some("附-")).unwrap();
        let pl2 = doc.get_object(cat_id).unwrap().as_dict().unwrap().get(b"PageLabels").unwrap().as_dict().unwrap();
        let nums2 = pl2.get(b"Nums").unwrap().as_array().unwrap();
        let d = nums2[1].as_dict().unwrap();
        if let Ok(Object::String(bs, _)) = d.get(b"P") {
            assert_eq!(&bs[..2], &[0xFE, 0xFF]);
        } else if let Ok(r) = d.get(b"P").and_then(|o| o.as_reference()) {
            if let Ok(Object::String(bs, _)) = doc.get_object(r) { assert_eq!(&bs[..2], &[0xFE, 0xFF]); } else { panic!("expected string P"); }
        } else { panic!("expected string P"); }
    }

    #[test]
    fn csv_blocks_formula_injection() {
        let items = vec![PdfAnnotItem {
            id: "a1".into(), page: 1, subtype: "Text".into(), pdf_subtype: "Text".into(),
            rect: [0.0, 0.0, 10.0, 10.0], color: [1.0, 0.0, 0.0], opacity: 1.0, line_width: 1.0,
            contents: "=HYPERLINK(\"http://x\")".into(), title: "  @cmd".into(), subject: String::new(),
            state: String::new(), quads: vec![], quad_raw: vec![], points: vec![], ink_paths: vec![],
            in_reply_to: String::new(), flags: 0,
        }];
        let csv = annots_to_csv(&items, None);
        assert!(csv.contains("'=HYPERLINK"), "formula must be neutralized: {csv}");
        assert!(csv.contains("'  @cmd"), "trimmed @ formula must be neutralized: {csv}");
    }

    #[test]
    fn background_image_preserves_fonts_adds_xobject_and_fits_rect() {
        // Build a tiny valid PNG via image crate (32x16 red RGB)
        let buf_img = image::RgbaImage::from_pixel(32, 16, image::Rgba([200, 40, 40, 255]));
        let mut png = Vec::new();
        let enc = image::codecs::png::PngEncoder::new(&mut png);
        image::ImageEncoder::write_image(enc, &buf_img, 32, 16, image::ExtendedColorType::Rgba8).unwrap();

        let mut doc = make_doc(&["BT /F1 12 Tf 72 700 Td (ImageBgPage) Tj ET"]);
        assert_eq!(set_page_background_image(&mut doc, &png, "fit", 0.8, Some(&[1])).unwrap(), 1);
        assert!(set_page_background_image(&mut doc, &png, "bad-mode", 0.8, Some(&[1])).is_err());
        let pid = doc.get_pages()[&1];
        let res = resolve_dict(&doc, doc.get_dictionary(pid).unwrap().get(b"Resources").unwrap()).unwrap();
        let fonts = resolve_dict(&doc, res.get(b"Font").unwrap()).unwrap();
        assert!(fonts.get(b"F1").is_ok(), "Font F1 must survive image background");
        let xobj = resolve_dict(&doc, res.get(b"XObject").unwrap()).unwrap();
        assert!(xobj.len() >= 1, "XObject image added");
        let first_c = doc.get_dictionary(pid).unwrap().get(b"Contents").unwrap().as_array().unwrap()[0].as_reference().unwrap();
        let cbytes = doc.get_object(first_c).unwrap().as_stream().unwrap().content.clone();
        let cs = String::from_utf8_lossy(&cbytes);
        assert!(cs.contains("Do Q") && cs.contains("cm") && cs.contains(&format!("/PSBgImg")), "content: {cs}");
    }
}
