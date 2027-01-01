//! Professional alignment tools (M12): link annotation CRUD, interactive document inspector clean-up,
//! and reflow reading block construction.

use crate::attach::list_attachments;
use crate::outline_v2::{get_outline, OutlineNode};
use crate::pdfjs_extract::extract_pdf_js_scripts;
use crate::pro_edit::{sanitize_structure, SanitizeOptions};
use crate::textedit::analyze_text_runs;
use crate::{PdfError, Result};
use lopdf::{dictionary, Document, Object, ObjectId};
use serde::Serialize;
use std::collections::BTreeMap;

fn resolve_obj<'a>(doc: &'a Document, o: &'a Object) -> &'a Object {
    match o {
        Object::Reference(r) => doc.get_object(*r).unwrap_or(o),
        other => other,
    }
}

fn resolve_dict_clone(doc: &Document, o: &Object) -> Option<lopdf::Dictionary> {
    resolve_obj(doc, o).as_dict().ok().cloned()
}

fn obj_num_f64(o: &Object) -> f64 {
    match o {
        Object::Integer(n) => *n as f64,
        Object::Real(f) => *f,
        _ => 0.0,
    }
}

fn decode_pdf_text(o: &Object) -> String {
    if let Object::String(b, _) = o {
        if b.len() >= 2 && b[0] == 0xFE && b[1] == 0xFF {
            let u: Vec<u16> = b[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
            return String::from_utf16_lossy(&u);
        }
        if let Ok(s) = std::str::from_utf8(b) { return s.to_string(); }
        return b.iter().map(|&c| c as char).collect();
    }
    String::new()
}

fn oid_key(id: ObjectId) -> String { format!("{}:{}", id.0, id.1) }

fn page_annots_items(doc: &Document, page_id: ObjectId) -> Vec<Object> {
    let Some(pd) = doc.get_object(page_id).ok().and_then(|o| o.as_dict().ok()) else { return Vec::new() };
    let Ok(a) = pd.get(b"Annots") else { return Vec::new() };
    match resolve_obj(doc, a) {
        Object::Array(arr) => arr.clone(),
        _ => Vec::new(),
    }
}

fn set_page_annots_items(doc: &mut Document, page_id: ObjectId, items: Vec<Object>) -> Result<()> {
    let pd = doc.get_object_mut(page_id).map_err(|e| PdfError::msg(e.to_string()))?;
    let d = pd.as_dict_mut().map_err(|e| PdfError::msg(e.to_string()))?;
    if items.is_empty() { d.remove(b"Annots"); } else { d.set("Annots", Object::Array(items)); }
    Ok(())
}

fn build_link_action(doc: &Document, kind: &str, target: &str) -> Result<lopdf::Dictionary> {
    match kind {
        "uri" => {
            let t = target.trim();
            let lower = t.to_lowercase();
            if !(lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")) {
                return Err(PdfError::msg("网页链接仅支持 http://、https:// 或 mailto: 开头的地址"));
            }
            let mut ascii_url = String::with_capacity(t.len());
            for &b in t.as_bytes() {
                if b < 0x80 { ascii_url.push(b as char); } else { ascii_url.push_str(&format!("%{:02X}", b)); }
            }
            Ok(dictionary! {
                "S" => "URI",
                "URI" => Object::String(ascii_url.into_bytes(), lopdf::StringFormat::Literal),
            })
        }
        "goto" => {
            let n: u32 = target.trim().parse().map_err(|_| PdfError::msg("目标页码必须是正整数"))?;
            let pages = doc.get_pages();
            let pref = pages.get(&n).copied().ok_or_else(|| PdfError::msg(format!("目标页码超出范围（1-{}）", pages.len())))?;
            let dest = Object::Array(vec![Object::Reference(pref), Object::Name(b"XYZ".to_vec()), Object::Null, Object::Null, Object::Null]);
            Ok(dictionary! { "S" => "GoTo", "D" => dest })
        }
        _ => Err(PdfError::msg("不支持的链接类型")),
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkItem {
    pub id: String,
    pub page: u32,
    pub rect: Vec<f32>,
    pub kind: String,
    pub target: String,
}

fn dest_array_page_num(doc: &Document, o: &Object) -> Option<u32> {
    let resolved = resolve_obj(doc, o);
    let arr = resolved.as_array().ok()?;
    let first = arr.first()?;
    let pages = doc.get_pages();
    if let Some(r) = first.as_reference().ok() {
        for (pnum, pid) in pages.iter() { if *pid == r { return Some(*pnum); } }
    } else if let Some(idx) = first.as_i64().ok() {
        if idx >= 0 && (idx as usize) < pages.len() { return Some((idx as u32) + 1); }
    }
    None
}

fn link_info_from_dict(doc: &Document, page: u32, id: String, d: &lopdf::Dictionary) -> LinkItem {
    let mut rect = Vec::new();
    if let Ok(o) = d.get(b"Rect") {
        if let Ok(arr) = resolve_obj(doc, o).as_array() {
            for v in arr.iter().take(4) { rect.push(obj_num_f64(&resolve_obj(doc, v)) as f32); }
        }
    }
    if rect.len() == 4 {
        let x0 = rect[0].min(rect[2]);
        let y0 = rect[1].min(rect[3]);
        let w = (rect[0] - rect[2]).abs();
        let h = (rect[1] - rect[3]).abs();
        rect = vec![x0, y0, w, h];
    }
    let mut kind = String::from("uri");
    let mut target = String::new();
    let action = d.get(b"A").ok().and_then(|o| resolve_dict_clone(doc, o));
    if let Some(act) = action {
        let s = act.get(b"S").ok().and_then(|x| x.as_name().ok()).unwrap_or(b"");
        if s == b"URI" {
            kind = "uri".into();
            target = act.get(b"URI").ok().map(decode_pdf_text).unwrap_or_default();
        } else if s == b"GoTo" {
            kind = "goto".into();
            target = act.get(b"D").ok().and_then(|o| dest_array_page_num(doc, o)).map(|p| p.to_string()).unwrap_or_default();
        }
    } else if let Ok(o) = d.get(b"Dest") {
        kind = "goto".into();
        target = dest_array_page_num(doc, o).map(|p| p.to_string()).unwrap_or_default();
    }
    LinkItem { id, page, rect, kind, target }
}

pub fn list_links(doc: &Document, page_filter: Option<u32>) -> Vec<LinkItem> {
    let mut out = Vec::new();
    for (pnum, pid) in doc.get_pages() {
        if page_filter.is_some_and(|pf| pf != pnum) { continue; }
        let items = page_annots_items(doc, pid);
        for (idx, entry) in items.iter().enumerate() {
            let Some(ad) = resolve_dict_clone(doc, entry) else { continue };
            let sub = ad.get(b"Subtype").ok().and_then(|x| x.as_name().ok()).unwrap_or(b"");
            if sub != b"Link" { continue; }
            let id = match entry {
                Object::Reference(r) => oid_key(*r),
                _ => format!("idx:{}", idx),
            };
            out.push(link_info_from_dict(doc, pnum, id, &ad));
        }
    }
    out
}

/// rect is [x, y, w, h] in PDF user space points (bottom-left origin), matching pickRegion.
pub fn add_link(doc: &mut Document, page: u32, rect: &[f32], kind: &str, target: &str) -> Result<()> {
    if rect.len() != 4 { return Err(PdfError::msg("链接矩形须为 [x, y, w, h]")); }
    let (x, y, w, h) = (rect[0], rect[1], rect[2], rect[3]);
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w < 2.0 || h < 2.0 {
        return Err(PdfError::msg("链接框选区域太小或坐标无效"));
    }
    let pages = doc.get_pages();
    let pid = *pages.get(&page).ok_or_else(|| PdfError::msg(format!("页码 {page} 不存在")))?;
    let action = build_link_action(doc, kind, target)?;
    let ad = dictionary! {
        "Type" => "Annot",
        "Subtype" => "Link",
        "Rect" => vec![Object::Real(x as f64), Object::Real(y as f64), Object::Real((x + w) as f64), Object::Real((y + h) as f64)],
        "Border" => vec![Object::Integer(0), Object::Integer(0), Object::Integer(0)],
        "F" => Object::Integer(4),
        "A" => action,
    };
    let aid = doc.add_object(Object::Dictionary(ad));
    let mut items = page_annots_items(doc, pid);
    items.push(Object::Reference(aid));
    set_page_annots_items(doc, pid, items)
}

pub fn update_link(doc: &mut Document, page: u32, id: &str, kind: &str, target: &str) -> Result<()> {
    let pages = doc.get_pages();
    let pid = *pages.get(&page).ok_or_else(|| PdfError::msg(format!("页码 {page} 不存在")))?;
    let items = page_annots_items(doc, pid);
    let action = build_link_action(doc, kind, target)?;
    let mut found = false;
    for entry in &items {
        let Object::Reference(r) = entry else { continue };
        if oid_key(*r) != id { continue; }
        if let Ok(obj) = doc.get_object_mut(*r) {
            if let Ok(d) = obj.as_dict_mut() {
                if d.get(b"Subtype").ok().and_then(|s| s.as_name().ok()) != Some(b"Link") { continue; }
                d.remove(b"Dest");
                d.set("A", action.clone());
                found = true;
            }
        }
    }
    if !found { return Err(PdfError::msg("未找到要修改的链接")); }
    Ok(())
}

pub fn delete_link(doc: &mut Document, page: u32, id: &str) -> Result<()> {
    let pages = doc.get_pages();
    let pid = *pages.get(&page).ok_or_else(|| PdfError::msg(format!("页码 {page} 不存在")))?;
    let items = page_annots_items(doc, pid);
    let mut removed = false;
    let mut kept = Vec::with_capacity(items.len());
    for (idx, entry) in items.into_iter().enumerate() {
        let key = match &entry {
            Object::Reference(r) => oid_key(*r),
            _ => format!("idx:{}", idx),
        };
        if key == id {
            let is_link = resolve_dict_clone(doc, &entry)
                .and_then(|d| d.get(b"Subtype").ok().and_then(|s| s.as_name().ok()).map(|n| n.to_vec()))
                .map(|n| n == b"Link")
                .unwrap_or(false);
            if is_link { removed = true; continue; }
        }
        kept.push(entry);
    }
    if !removed { return Err(PdfError::msg("未找到要删除的链接")); }
    set_page_annots_items(doc, pid, kept)
}

// ------------------------------------------------------------------ Document Inspector

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectReport {
    pub info_fields: usize,
    pub has_xmp: bool,
    pub js_scripts: usize,
    pub attachments: usize,
    pub annotations: usize,
    pub links: usize,
    pub outline_items: usize,
    pub form_fields: usize,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectCleanOptions {
    pub clear_metadata: bool,
    pub remove_javascript: bool,
    pub remove_attachments: bool,
    pub remove_annotations: bool,
    pub remove_links: bool,
    pub remove_outline: bool,
}

fn outline_count(nodes: &[OutlineNode]) -> usize {
    nodes.iter().map(|n| 1 + outline_count(&n.children)).sum()
}

pub fn inspect_document(doc: &Document) -> InspectReport {
    let info_fields = doc.trailer.get(b"Info").ok()
        .and_then(|o| resolve_dict_clone(doc, o))
        .map(|d| d.len()).unwrap_or(0);
    let has_xmp = doc.trailer.get(b"Root").ok()
        .and_then(|o| resolve_dict_clone(doc, o))
        .and_then(|d| d.get(b"Metadata").ok().map(|_| true))
        .unwrap_or(false);
    let js_scripts = extract_pdf_js_scripts(doc).len();
    let attachments = list_attachments(doc).len();
    let mut annotations = 0usize;
    let mut links = 0usize;
    for (_, pid) in doc.get_pages() {
        for entry in page_annots_items(doc, pid) {
            let sub = resolve_dict_clone(doc, &entry)
                .and_then(|d| d.get(b"Subtype").ok().and_then(|s| s.as_name().ok()).map(|n| n.to_vec()))
                .unwrap_or_default();
            if sub == b"Link" { links += 1; }
            else if sub != b"Popup" && sub != b"Widget" { annotations += 1; }
        }
    }
    let outline_items = outline_count(&get_outline(doc));
    let mut form_fields = 0usize;
    if let Some(root) = doc.trailer.get(b"Root").ok().and_then(|o| resolve_dict_clone(doc, o)) {
        if let Some(acro) = root.get(b"AcroForm").ok().and_then(|o| resolve_dict_clone(doc, o)) {
            if let Ok(f) = acro.get(b"Fields") {
                if let Ok(arr) = resolve_obj(doc, f).as_array() { form_fields = arr.len(); }
            }
        }
    }
    InspectReport { info_fields, has_xmp, js_scripts, attachments, annotations, links, outline_items, form_fields }
}

pub fn apply_inspect_clean(doc: &mut Document, opts: &InspectCleanOptions) -> Result<Vec<String>> {
    let mut removed = Vec::new();
    if opts.clear_metadata { removed.push("文档元数据与 XMP".into()); }
    if opts.remove_javascript { removed.push("JavaScript 脚本与自动动作".into()); }
    if opts.remove_attachments { removed.push("嵌入附件".into()); }
    if opts.remove_outline { removed.push("书签大纲".into()); }
    sanitize_structure(doc, &SanitizeOptions {
        clear_metadata: opts.clear_metadata,
        remove_outline: opts.remove_outline,
        remove_javascript: opts.remove_javascript,
        remove_attachments: opts.remove_attachments,
    });

    if opts.remove_annotations || opts.remove_links {
        let pages: Vec<ObjectId> = doc.get_pages().into_values().collect();
        for pid in pages {
            let items = page_annots_items(doc, pid);
            if items.is_empty() { continue; }
            let mut kept = Vec::new();
            let mut changed = false;
            for entry in items {
                let sub = resolve_dict_clone(doc, &entry)
                    .and_then(|d| d.get(b"Subtype").ok().and_then(|s| s.as_name().ok()).map(|n| n.to_vec()))
                    .unwrap_or_default();
                let drop = (opts.remove_links && sub == b"Link")
                    || (opts.remove_annotations && sub != b"Link" && sub != b"Widget" && sub != b"Popup");
                if drop { changed = true; } else { kept.push(entry); }
            }
            if changed { set_page_annots_items(doc, pid, kept)?; }
        }
        if opts.remove_annotations { removed.push("页面批注（保留链接与表单域）".into()); }
        if opts.remove_links { removed.push("网页与跳转链接批注".into()); }
    }
    doc.prune_objects();
    Ok(removed)
}

// ------------------------------------------------------------------ Reflow reading blocks

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReflowBlock {
    pub kind: String, // "heading" or "para"
    pub level: u8,
    pub text: String,
    pub page: u32,
}

#[derive(Debug, Clone)]
struct ReflowLine {
    page: u32,
    x: f32,
    y: f32,
    size: f32,
    text: String,
}

fn is_cjk(ch: char) -> bool {
    let u = ch as u32;
    (0x2E80..=0x9FFF).contains(&u) || (0xF900..=0xFAFF).contains(&u) || (0xFF00..=0xFFEF).contains(&u)
}

fn join_reflow_lines(a: &str, b: &str) -> String {
    let a_t = a.trim_end();
    let b_t = b.trim_start();
    if a_t.is_empty() { return b_t.to_string(); }
    if b_t.is_empty() { return a_t.to_string(); }
    let last = a_t.chars().last().unwrap();
    let first = b_t.chars().next().unwrap();
    if is_cjk(last) || is_cjk(first) || last.is_whitespace() || b_t.starts_with(',') || b_t.starts_with('.') {
        format!("{a_t}{b_t}")
    } else {
        format!("{a_t} {b_t}")
    }
}

fn ends_sentence(s: &str) -> bool {
    let t = s.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '）' | ')' | '”'));
    t.ends_with(['.', '!', '?', '。', '！', '？', '；', ';'])
}

pub fn build_reflow_blocks(doc: &Document) -> Vec<ReflowBlock> {
    let pages: Vec<u32> = doc.get_pages().keys().copied().collect();
    let mut all_lines: Vec<ReflowLine> = Vec::new();
    let mut size_weights: BTreeMap<i64, usize> = BTreeMap::new();

    for p in pages {
        let runs = analyze_text_runs(doc, p).unwrap_or_default();
        let mut page_runs: Vec<_> = runs.into_iter().filter(|r| !r.text.trim().is_empty() && r.size > 1.0).collect();
        page_runs.sort_by(|a, b| b.y.partial_cmp(&a.y).unwrap_or(std::cmp::Ordering::Equal).then(a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal)));
        let mut lines: Vec<ReflowLine> = Vec::new();
        for r in page_runs {
            let mut merged = false;
            if let Some(last) = lines.last_mut() {
                let tol = (last.size * 0.22).clamp(2.0, 4.0);
                if (last.y - r.y).abs() < tol {
                    let approx_right = last.x + last.text.chars().count() as f32 * last.size * 0.5;
                    let gap = r.x - approx_right;
                    let add = r.text.trim_start();
                    if gap > last.size * 0.28 && !last.text.ends_with(char::is_whitespace) && !add.is_empty() {
                        last.text.push(' ');
                    }
                    let prev_n = last.text.chars().count().max(1) as f32;
                    last.size = (last.size * prev_n + r.size) / (prev_n + 1.0);
                    last.text.push_str(&r.text);
                    merged = true;
                }
            }
            if !merged {
                let clean = r.text.trim().to_string();
                *size_weights.entry(r.size.round() as i64).or_insert(0) += clean.chars().count();
                lines.push(ReflowLine { page: p, x: r.x, y: r.y, size: r.size, text: r.text });
            }
        }
        for l in lines {
            let t = l.text.trim().to_string();
            if !t.is_empty() { all_lines.push(ReflowLine { text: t, ..l }); }
        }
    }

    let body_size = size_weights.iter().max_by_key(|(_, &c)| c).map(|(&s, _)| s as f32).unwrap_or(10.0).max(4.0);
    struct OpenPara { text: String, page: u32, last_y: f32, min_x: f32, last_page: u32 }
    let mut out: Vec<ReflowBlock> = Vec::new();
    let mut open: Option<OpenPara> = None;

    for ln in all_lines {
        let is_heading = ln.size >= body_size * 1.28 && ln.text.chars().count() <= 120;
        if is_heading {
            if let Some(p) = open.take() { if !p.text.trim().is_empty() { out.push(ReflowBlock { kind: "para".into(), level: 0, text: p.text.trim().to_string(), page: p.page }); } }
            let ratio = ln.size / body_size;
            let level = if ratio >= 1.65 { 1 } else if ratio >= 1.42 { 2 } else { 3 };
            out.push(ReflowBlock { kind: "heading".into(), level, text: ln.text, page: ln.page });
            continue;
        }
        let start_new = match &open {
            None => true,
            Some(p) => {
                if ln.page == p.last_page {
                    let dy = p.last_y - ln.y;
                    let x_dev = (ln.x - p.min_x).abs();
                    !(dy >= body_size * 0.6 && dy <= body_size * 1.85 && x_dev <= body_size * 3.0)
                } else {
                    !ends_sentence(&p.text) && (ln.size - body_size).abs() < 1.5
                }
            }
        };
        if start_new {
            if let Some(p) = open.take() { if !p.text.trim().is_empty() { out.push(ReflowBlock { kind: "para".into(), level: 0, text: p.text.trim().to_string(), page: p.page }); } }
            open = Some(OpenPara { text: ln.text, page: ln.page, last_y: ln.y, min_x: ln.x, last_page: ln.page });
        } else if let Some(p) = open.as_mut() {
            p.text = join_reflow_lines(&p.text, &ln.text);
            p.last_y = ln.y;
            p.min_x = p.min_x.min(ln.x);
            p.last_page = ln.page;
        }
    }
    if let Some(p) = open { if !p.text.trim().is_empty() { out.push(ReflowBlock { kind: "para".into(), level: 0, text: p.text.trim().to_string(), page: p.page }); } }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::Stream;

    fn make_pages_doc(page_bodies: &[&str]) -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let fid = doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica"});
        let mut kids = Vec::new();
        for body in page_bodies {
            let sid = doc.add_object(Stream::new(dictionary! {}, body.as_bytes().to_vec()));
            let pid = doc.add_object(dictionary! {
                "Type"=>"Page","Parent"=>Object::Reference(pages_id),"MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],
                "Resources"=>dictionary!{"Font"=>dictionary!{"F1"=>Object::Reference(fid)}},"Contents"=>Object::Reference(sid),
            });
            kids.push(Object::Reference(pid));
        }
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! {"Type"=>"Pages","Kids"=>kids,"Count"=>page_bodies.len() as i64}));
        let cat = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>Object::Reference(pages_id)});
        doc.trailer.set("Root", Object::Reference(cat));
        doc
    }

    #[test]
    fn links_add_list_update_delete_uri_and_goto() {
        let mut doc = make_pages_doc(&["BT /F1 12 Tf 72 700 Td (Page1) Tj ET", "BT /F1 12 Tf 72 700 Td (Page2) Tj ET"]);
        let other = doc.add_object(dictionary! {"Type"=>"Annot","Subtype"=>"Text","Rect"=>vec![0.into(),0.into(),20.into(),20.into()],"Contents"=>"note"});
        let pid1 = doc.get_pages()[&1];
        doc.get_object_mut(pid1).unwrap().as_dict_mut().unwrap().set("Annots", Object::Array(vec![Object::Reference(other)]));

        add_link(&mut doc, 1, &[100.0, 700.0, 80.0, 18.0], "uri", "https://example.com/中文?q=1").unwrap();
        add_link(&mut doc, 1, &[100.0, 650.0, 80.0, 18.0], "goto", "2").unwrap();
        assert!(add_link(&mut doc, 1, &[10.0, 10.0, 40.0, 10.0], "uri", "javascript:alert(1)").is_err());
        assert!(add_link(&mut doc, 1, &[10.0, 10.0, 40.0, 10.0], "goto", "99").is_err());

        let ls = list_links(&doc, Some(1));
        assert_eq!(ls.len(), 2);
        let u = ls.iter().find(|l| l.kind == "uri").unwrap();
        assert!(u.target.starts_with("https://example.com/%E4%B8%AD"));
        assert_eq!(u.rect, vec![100.0, 700.0, 80.0, 18.0]);
        let g = ls.iter().find(|l| l.kind == "goto").unwrap();
        assert_eq!(g.target, "2");

        update_link(&mut doc, 1, &u.id, "goto", "2").unwrap();
        assert_eq!(list_links(&doc, Some(1)).iter().filter(|l| l.kind == "goto").count(), 2);

        delete_link(&mut doc, 1, &u.id).unwrap();
        assert_eq!(list_links(&doc, Some(1)).len(), 1);
        assert_eq!(page_annots_items(&doc, pid1).len(), 2, "non-link annotation must survive link deletion");
    }

    #[test]
    fn inspector_reports_and_cleans_selected_categories_atomically() {
        let mut doc = make_pages_doc(&["BT /F1 12 Tf 72 700 Td (Body) Tj ET"]);
        let info_id = doc.add_object(dictionary! {"Title"=>"Secret","Author"=>"Alice"});
        doc.trailer.set("Info", Object::Reference(info_id));
        add_link(&mut doc, 1, &[50.0, 600.0, 80.0, 16.0], "uri", "https://example.com").unwrap();
        let ta = doc.add_object(dictionary! {"Type"=>"Annot","Subtype"=>"Text","Rect"=>vec![10.into(),10.into(),30.into(),30.into()],"Contents"=>"note"});
        let pid = doc.get_pages()[&1];
        let mut arr = page_annots_items(&doc, pid);
        arr.push(Object::Reference(ta));
        set_page_annots_items(&mut doc, pid, arr).unwrap();

        let rep = inspect_document(&doc);
        assert!(rep.info_fields >= 2);
        assert_eq!(rep.links, 1);
        assert_eq!(rep.annotations, 1);

        let rm = apply_inspect_clean(&mut doc, &InspectCleanOptions { clear_metadata: false, remove_javascript: false, remove_attachments: false, remove_annotations: false, remove_links: true, remove_outline: false }).unwrap();
        assert_eq!(rm.len(), 1);
        assert_eq!(list_links(&doc, None).len(), 0);
        let rep2 = inspect_document(&doc);
        assert_eq!(rep2.info_fields, rep.info_fields, "unselected metadata must remain");
        assert_eq!(rep2.annotations, 1, "unselected annotation must remain");
    }

    #[test]
    fn reflow_merges_body_lines_and_splits_headings() {
        let doc = make_pages_doc(&[
            "BT /F1 20 Tf 72 740 Td (Chapter One Introduction) Tj ET\nBT /F1 11 Tf 72 700 Td (First line of body text that continues) Tj ET\nBT /F1 11 Tf 72 684 Td (and finishes on the second body line.) Tj ET\nBT /F1 11 Tf 72 640 Td (Second paragraph starts here cleanly.) Tj ET",
        ]);
        let blocks = build_reflow_blocks(&doc);
        assert!(blocks.iter().any(|b| b.kind == "heading" && b.text.contains("Chapter One")), "blocks={blocks:?}");
        let paras: Vec<_> = blocks.iter().filter(|b| b.kind == "para").collect();
        assert_eq!(paras.len(), 2, "expected 2 paragraphs, got {paras:?}");
        assert!(paras[0].text.contains("continues and finishes"), "merged para text: {}", paras[0].text);
    }
}
