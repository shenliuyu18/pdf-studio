//! Advanced CJK-capable watermarking, macro header/footer, Bates numbering and metadata/structure sanitization.

use crate::font_embed::{self, TextRunSpec};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

fn today_ymd() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let days = secs.div_euclid(86400);
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

fn media_box(doc: &Document, page_id: ObjectId) -> [f32; 4] {
    if let Ok(d) = doc.get_object(page_id).and_then(|o| o.as_dict()) {
        if let Ok(a) = d.get(b"MediaBox") {
            let arr = match a {
                Object::Array(arr) => Some(arr.clone()),
                Object::Reference(r) => doc.get_object(*r).ok().and_then(|o| o.as_array().ok()).cloned(),
                _ => None,
            };
            if let Some(arr) = arr {
                if arr.len() >= 4 {
                    let n = |o: &Object| o.as_float().or_else(|_| o.as_i64().map(|v| v as f32)).unwrap_or(0.0);
                    let (x0, x1) = (n(&arr[0]), n(&arr[2]));
                    let (y0, y1) = (n(&arr[1]), n(&arr[3]));
                    return [x0, y0, x1, y1];
                }
            }
        }
    }
    [0.0, 0.0, 612.0, 792.0]
}

/// Prepend or append a content stream into page `/Contents` (handling stream refs and array refs).
fn insert_page_content(doc: &mut Document, page_id: ObjectId, ops: Vec<u8>, front: bool) -> lopdf::Result<()> {
    let sid = doc.add_object(Object::Stream(Stream::new(dictionary! {}, ops)));
    let cur = doc.get_dictionary(page_id)?.get(b"Contents").ok().cloned();
    let new_ref = Object::Reference(sid);
    match cur {
        None => {
            if let Ok(d) = doc.get_object_mut(page_id).and_then(|o| o.as_dict_mut()) {
                d.set("Contents", Object::Array(vec![new_ref]));
            }
        }
        Some(Object::Reference(arr_id)) => {
            if let Ok(Object::Array(arr)) = doc.get_object(arr_id) {
                let mut arr = arr.clone();
                if front { arr.insert(0, new_ref); } else { arr.push(new_ref); }
                doc.objects.insert(arr_id, Object::Array(arr));
            } else {
                let list = if front { vec![new_ref, Object::Reference(arr_id)] } else { vec![Object::Reference(arr_id), new_ref] };
                if let Ok(d) = doc.get_object_mut(page_id).and_then(|o| o.as_dict_mut()) {
                    d.set("Contents", Object::Array(list));
                }
            }
        }
        Some(Object::Array(mut arr)) => {
            if front { arr.insert(0, new_ref); } else { arr.push(new_ref); }
            if let Ok(d) = doc.get_object_mut(page_id).and_then(|o| o.as_dict_mut()) {
                d.set("Contents", Object::Array(arr));
            }
        }
        Some(other) => {
            let list = if front { vec![new_ref, other] } else { vec![other, new_ref] };
            if let Ok(d) = doc.get_object_mut(page_id).and_then(|o| o.as_dict_mut()) {
                d.set("Contents", Object::Array(list));
            }
        }
    }
    Ok(())
}

fn default_font_size() -> f32 { 48.0 }
fn default_opacity() -> f32 { 0.15 }
fn default_angle() -> f32 { 45.0 }
fn default_wm_color() -> [f32; 3] { [0.5, 0.5, 0.5] }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatermarkSpec {
    pub text: String,
    #[serde(default)]
    pub pages: Vec<u32>,
    #[serde(default = "default_font_size")]
    pub font_size: f32,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    #[serde(default = "default_angle")]
    pub angle_deg: f32,
    #[serde(default = "default_wm_color")]
    pub color: [f32; 3],
    #[serde(default)]
    pub tile: bool,
    #[serde(default)]
    pub behind: bool,
}

pub fn watermark_advanced(doc: &mut Document, spec: &WatermarkSpec) -> Result<usize, String> {
    if spec.text.trim().is_empty() {
        return Err("水印文字不能为空".into());
    }
    let chars = font_embed::collect_chars(&[spec.text.as_str()]);
    let ef = font_embed::embed_cjk_font(doc, &chars, None).map_err(|e| e.to_string())?;
    let pages_map = doc.get_pages();
    let targets: Vec<(u32, ObjectId)> = if spec.pages.is_empty() {
        pages_map.iter().map(|(k, v)| (*k, *v)).collect()
    } else {
        spec.pages.iter().filter_map(|p| pages_map.get(p).map(|id| (*p, *id))).collect()
    };
    if targets.is_empty() {
        return Err("没有可加水印的页面".into());
    }
    let fs = spec.font_size.max(4.0);
    let tw = ef.measure(&spec.text, fs);
    let rad = spec.angle_deg.to_radians();
    let (c, s) = (rad.cos(), rad.sin());
    let angle = spec.angle_deg;
    let mut total = 0usize;

    for (_, pid) in targets {
        let [x0, y0, x1, y1] = media_box(doc, pid);
        let (w, h) = (x1 - x0, y1 - y0);
        let gs = font_embed::ensure_alpha_gs(doc, pid, spec.opacity).map_err(|e| e.to_string())?;
        let mut centers = Vec::new();
        if spec.tile {
            for row in 0..3 {
                for col in 0..3 {
                    centers.push((x0 + w * (col as f32 + 0.5) / 3.0, y0 + h * (row as f32 + 0.5) / 3.2));
                }
            }
        } else {
            centers.push((x0 + w * 0.5, y0 + h * 0.5));
        }
        let mut runs = Vec::new();
        for (cx, cy) in centers {
            // Offset vector (-tw/2, -fs*0.35) rotated by angle -> place center of glyph box at (cx, cy).
            let (dx, dy) = (-tw * 0.5, -fs * 0.35);
            let tx = cx + dx * c - dy * s;
            let ty = cy + dx * s + dy * c;
            runs.push(TextRunSpec {
                text: spec.text.clone(),
                x: tx,
                y: ty,
                font_size: fs,
                color: spec.color,
                angle_deg: angle,
                invisible: false,
                target_width: None,
                gs: Some(gs.clone()),
            });
        }
        let res_name = font_embed::attach_font_to_page(doc, pid, &ef).map_err(|e| e.to_string())?;
        let ops = font_embed::build_text_ops(&res_name, &ef, &runs);
        insert_page_content(doc, pid, ops, spec.behind).map_err(|e| e.to_string())?;
        total += runs.len();
    }
    Ok(total)
}

fn expand_macros(t: &str, page: u32, total: u32, filename: &str) -> String {
    t.replace("{page}", &page.to_string())
        .replace("{total}", &total.to_string())
        .replace("{date}", &today_ymd())
        .replace("{filename}", filename)
}

/// Draw 1-to-3-segment header/footer strings separated by `|` (left | center | right).
pub fn header_footer_macros(doc: &mut Document, header: &str, footer: &str, page_numbers: bool, filename: &str) -> Result<usize, String> {
    let pages: Vec<(u32, ObjectId)> = doc.get_pages().into_iter().collect();
    let total = pages.len();
    let mut sample_texts: Vec<String> = Vec::new();
    for p in [1u32, total as u32] {
        sample_texts.push(expand_macros(header, p, total as u32, filename));
        sample_texts.push(expand_macros(footer, p, total as u32, filename));
    }
    sample_texts.push("0123456789 /-".to_string());
    let char_refs: Vec<&str> = sample_texts.iter().map(String::as_str).collect();
    let chars = font_embed::collect_chars(&char_refs);
    let ef = font_embed::embed_cjk_font(doc, &chars, None).map_err(|e| e.to_string())?;
    let mut written = 0usize;

    for (num, pid) in pages {
        let p_u32 = num as u32;
        let [x0, y0, x1, y1] = media_box(doc, pid);
        let (w, margin) = (x1 - x0, 36.0);
        let mut runs: Vec<TextRunSpec> = Vec::new();
        let place_band = |text: &str, y: f32, fs: f32, runs: &mut Vec<TextRunSpec>| {
            let t = expand_macros(text, p_u32, total as u32, filename);
            if t.trim().is_empty() { return; }
            let parts: Vec<&str> = t.split('|').collect();
            if parts.len() >= 2 {
                let left = parts[0].trim();
                let mid = parts[1].trim();
                let right = parts.get(2).map(|s| s.trim()).unwrap_or("");
                if !left.is_empty() {
                    let mut r = TextRunSpec::plain(left, x0 + margin, y, fs, 0.3);
                    r.color = [0.3, 0.3, 0.3];
                    runs.push(r);
                }
                if !mid.is_empty() {
                    let mx = x0 + w * 0.5 - ef.measure(mid, fs) * 0.5;
                    let mut r = TextRunSpec::plain(mid, mx, y, fs, 0.3);
                    r.color = [0.3, 0.3, 0.3];
                    runs.push(r);
                }
                if !right.is_empty() {
                    let rx = x1 - margin - ef.measure(right, fs);
                    let mut r = TextRunSpec::plain(right, rx, y, fs, 0.3);
                    r.color = [0.3, 0.3, 0.3];
                    runs.push(r);
                }
            } else {
                let cx = x0 + w * 0.5 - ef.measure(&t, fs) * 0.5;
                let mut r = TextRunSpec::plain(&t, cx, y, fs, 0.3);
                r.color = [0.3, 0.3, 0.3];
                runs.push(r);
            }
        };
        place_band(header, y1 - 26.0, 10.0, &mut runs);
        let footer_text = if page_numbers && !footer.contains("{page}") {
            if footer.is_empty() { "{page} / {total}".to_string() } else { format!("{footer} | {{page}} / {{total}}") }
        } else {
            footer.to_string()
        };
        place_band(&footer_text, y0 + 20.0, 9.0, &mut runs);
        if !runs.is_empty() {
            written += font_embed::append_text_runs(doc, pid, &ef, &runs).map_err(|e| e.to_string())?;
        }
    }
    Ok(written)
}

pub fn bates_numbering(doc: &mut Document, prefix: &str, suffix: &str, start: u64, digits: u32, position: &str, font_size: f32) -> Result<usize, String> {
    let pages: Vec<(u32, ObjectId)> = doc.get_pages().into_iter().collect();
    let total = pages.len() as u64;
    let fs = if font_size > 0.0 { font_size } else { 10.0 };
    let width = digits.clamp(1, 16) as usize;
    let mut formatted = Vec::with_capacity(pages.len());
    let mut char_sample = String::from(prefix.to_string() + suffix + "0123456789");
    for i in 0..(total as usize) {
        let val = start + i as u64;
        let text = format!("{prefix}{:0width$}{suffix}", val, width = width);
        char_sample.push_str(&text);
        formatted.push(text);
    }
    let refs: Vec<&str> = formatted.iter().map(String::as_str).collect();
    let chars = font_embed::collect_chars(&refs);
    let ef = font_embed::embed_cjk_font(doc, &chars, None).map_err(|e| e.to_string())?;
    let mut count = 0usize;
    for ((num, pid), text) in pages.into_iter().zip(formatted.into_iter()) {
        let _ = num;
        let [x0, y0, x1, y1] = media_box(doc, pid);
        let (tw, margin) = (ef.measure(&text, fs), 36.0);
        let (pos, is_top) = match position {
            "bottom-left" => ("left", false),
            "bottom-center" => ("center", false),
            "top-left" => ("left", true),
            "top-center" => ("center", true),
            _ => ("right", position.starts_with("top")),
        };
        let x = match pos {
            "left" => x0 + margin,
            "center" => (x0 + x1) * 0.5 - tw * 0.5,
            _ => x1 - margin - tw,
        };
        let y = if is_top { y1 - 26.0 } else { y0 + 22.0 };
        let mut run = TextRunSpec::plain(&text, x, y, fs, 0.2);
        run.color = [0.2, 0.2, 0.2];
        count += font_embed::append_text_runs(doc, pid, &ef, &[run]).map_err(|e| e.to_string())?;
    }
    Ok(count)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SanitizeOptions {
    #[serde(default = "default_true")]
    pub clear_metadata: bool,
    #[serde(default)]
    pub remove_outline: bool,
    #[serde(default = "default_true")]
    pub remove_javascript: bool,
    #[serde(default)]
    pub remove_attachments: bool,
}

fn default_true() -> bool { true }

impl Default for SanitizeOptions {
    fn default() -> Self {
        Self { clear_metadata: true, remove_outline: false, remove_javascript: true, remove_attachments: false }
    }
}

pub fn sanitize_structure(doc: &mut Document, opts: &SanitizeOptions) {
    if opts.clear_metadata {
        doc.trailer.remove(b"Info");
    }
    let root_ref = doc.trailer.get(b"Root").ok().and_then(|o| o.as_reference().ok());
    if let Some(rid) = root_ref {
        if opts.clear_metadata { if let Ok(d) = doc.get_object_mut(rid).and_then(|o| o.as_dict_mut()) { d.remove(b"Metadata"); } }
        if opts.remove_outline { if let Ok(d) = doc.get_object_mut(rid).and_then(|o| o.as_dict_mut()) { d.remove(b"Outlines"); } }
        if opts.remove_javascript {
            if let Ok(d) = doc.get_object_mut(rid).and_then(|o| o.as_dict_mut()) {
                d.remove(b"OpenAction");
                d.remove(b"AA");
            }
            let names_key = doc.get_object(rid).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"Names").ok().and_then(|o| o.as_reference().ok()));
            if let Some(nid) = names_key {
                if let Ok(Object::Dictionary(nd)) = doc.get_object_mut(nid) {
                    nd.remove(b"JavaScript");
                }
            } else if let Some(nd) = doc.get_object(rid).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"Names").ok().and_then(|o| o.as_dict().ok()).cloned()) {
                let mut nd2 = nd;
                nd2.remove(b"JavaScript");
                if let Ok(d) = doc.get_object_mut(rid).and_then(|o| o.as_dict_mut()) { d.set("Names", Object::Dictionary(nd2)); }
            }
        }
        if opts.remove_attachments {
            if let Ok(d) = doc.get_object_mut(rid).and_then(|o| o.as_dict_mut()) { d.remove(b"AF"); }
            if let Some(nid) = doc.get_object(rid).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"Names").ok().and_then(|o| o.as_reference().ok())) {
                if let Ok(Object::Dictionary(nd)) = doc.get_object_mut(nid) { nd.remove(b"EmbeddedFiles"); }
            } else if let Some(mut nd2) = doc.get_object(rid).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"Names").ok().and_then(|o| o.as_dict().ok()).cloned()) {
                nd2.remove(b"EmbeddedFiles");
                if let Ok(d) = doc.get_object_mut(rid).and_then(|o| o.as_dict_mut()) { d.set("Names", Object::Dictionary(nd2)); }
            }
        }
    }
    doc.prune_objects();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank_doc(n: usize) -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let mut kids = Vec::new();
        for _ in 0..n {
            let cid = doc.add_object(Stream::new(dictionary! {}, b"BT ET".to_vec()));
            let pid = doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => Object::Reference(pages_id),
                "MediaBox" => vec![Object::from(0), Object::from(0), Object::from(595), Object::from(842)],
                "Resources" => dictionary! {},
                "Contents" => Object::Reference(cid),
            });
            kids.push(Object::from(pid));
        }
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => n as i64 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        doc
    }

    #[test]
    fn watermark_behind_prepends_and_tile_creates_grid() {
        let mut doc = blank_doc(2);
        let spec = WatermarkSpec { text: "内部机密".into(), pages: vec![], font_size: 36.0, opacity: 0.2, angle_deg: 45.0, color: [0.5, 0.5, 0.5], tile: true, behind: true };
        let n = watermark_advanced(&mut doc, &spec).unwrap();
        assert_eq!(n, 18, "2 pages * 9 tiles");
        let d = crate::save_to_bytes(&doc).unwrap();
        let dl = Document::load_mem(&d).unwrap();
        let p1 = dl.get_pages()[&1];
        let contents = dl.get_object(p1).unwrap().as_dict().unwrap().get(b"Contents").unwrap().as_array().unwrap();
        assert_eq!(contents.len(), 2, "prepended stream adds one to /Contents array");
        assert!(crate::extract_text(&dl)[0].contains("内部机密"));
    }

    #[test]
    fn header_footer_macros_and_pipe_positions_expand() {
        let mut doc = blank_doc(3);
        header_footer_macros(&mut doc, "密级：内部|项目：{filename}|{date}", "第 {page} 页", true, "测试文件.pdf").unwrap();
        let d = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        let t1 = crate::extract_text(&d)[0].clone();
        let t2 = crate::extract_text(&d)[1].clone();
        assert!(t1.contains("密级：内部") && t1.contains("测试文件.pdf"), "pipe segments extracted: {t1}");
        assert!(t1.contains("第 1 页"), "page macro expanded: {t1}");
        assert!(t2.contains("第 2 页"), "page 2 macro: {t2}");
        assert!(!t1.contains("{page}"), "no unexpanded macro");
    }

    #[test]
    fn bates_numbers_zero_padded_sequence() {
        let mut doc = blank_doc(3);
        let n = bates_numbering(&mut doc, "B-", "号", 7, 4, "bottom-right", 10.0).unwrap();
        assert_eq!(n, 3);
        let d = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        let t = crate::extract_text(&d).join("\n");
        assert!(t.contains("B-0007号") && t.contains("B-0008号") && t.contains("B-0009号"), "bates sequence: {t}");
    }

    #[test]
    fn sanitize_removes_info_metadata_outlines_and_prunes_objects() {
        let mut doc = blank_doc(2);
        crate::set_metadata(&mut doc, "绝密标题XYZ", "秘密作者", "秘密主题", "关键词").unwrap();
        let cat_id = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
        let fake_info_extra = doc.add_object(Object::string_literal("SECRET-ORPHAN-MARKER"));
        let ol_id = doc.add_object(dictionary! { "Type" => "Outlines" });
        doc.get_object_mut(cat_id).unwrap().as_dict_mut().unwrap().set("Outlines", Object::Reference(ol_id));
        crate::annot_v2::add_pdf_annot(&mut doc, &crate::annot_v2::NewAnnotSpec { page: 1, kind: "rect".into(), text: "批注".into(), ..Default::default() }).unwrap();
        sanitize_structure(&mut doc, &SanitizeOptions { clear_metadata: true, remove_outline: true, remove_javascript: true, remove_attachments: true });
        assert!(doc.trailer.get(b"Info").is_err(), "Info removed from trailer");
        assert!(doc.catalog().unwrap().get(b"Outlines").is_err());
        assert!(doc.get_object(fake_info_extra).is_err(), "prune_objects removed unreferenced orphan object");
        assert!(doc.get_object(ol_id).is_err(), "prune_objects removed unreferenced outline root");
        let bytes = crate::save_to_bytes(&doc).unwrap();
        let dl = Document::load_mem(&bytes).unwrap();
        assert_eq!(dl.get_pages().len(), 2, "pages untouched");
    }

    #[test]
    fn sanitize_removes_inline_names_embedded_files_and_js_and_af() {
        let mut doc = blank_doc(1);
        let cat_id = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
        let st = doc.add_object(Stream::new(dictionary! {}, b"payload".to_vec()));
        doc.get_object_mut(cat_id).unwrap().as_dict_mut().unwrap().set("Names", dictionary! {
            "EmbeddedFiles" => dictionary! { "Names" => vec![Object::string_literal("a.txt"), dictionary! { "EF" => dictionary! { "F" => Object::Reference(st) } }.into()] },
            "JavaScript" => dictionary! { "Names" => vec![Object::string_literal("js1"), Object::Dictionary(dictionary! {"S"=>"JavaScript"})] },
        });
        doc.get_object_mut(cat_id).unwrap().as_dict_mut().unwrap().set("AF", vec![Object::from(0)]);
        doc.get_object_mut(cat_id).unwrap().as_dict_mut().unwrap().set("OpenAction", Object::from(1));
        sanitize_structure(&mut doc, &SanitizeOptions { clear_metadata: false, remove_outline: false, remove_javascript: true, remove_attachments: true });
        let cat = doc.catalog().unwrap();
        assert!(cat.get(b"AF").is_err(), "AF removed");
        assert!(cat.get(b"OpenAction").is_err(), "OpenAction removed");
        let names = cat.get(b"Names").unwrap().as_dict().unwrap();
        assert!(names.get(b"EmbeddedFiles").is_err(), "inline EmbeddedFiles removed");
        assert!(names.get(b"JavaScript").is_err(), "inline JavaScript removed");
    }

}
