//! True text content editing, including CID/embedded fonts (via /ToUnicode)
//! and a best-effort horizontal reflow.

use crate::{PdfError, Result};
use lopdf::content::{Content, Operation};
use lopdf::{dictionary, Document, Object, StringFormat};
use serde::Serialize;
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize)]
pub struct TextRun {
    pub index: usize,
    pub x: f32,
    pub y: f32,
    pub size: f32,
    pub font: String,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
struct FontInfo {
    codelen: usize,
    to_uni: HashMap<u32, String>,
    reverse: HashMap<char, u32>,
}

struct RunMeta {
    op_index: usize,
    pos_op: Option<usize>,
    pos_is_tm: bool,
    x: f32,
    y: f32,
    size: f32,
    font: String,
    text: String,
}

fn num(o: &Object) -> f32 {
    o.as_float().or_else(|_| o.as_i64().map(|i| i as f32)).unwrap_or(0.0)
}
fn name_of(o: &Object) -> String {
    match o {
        Object::Name(n) => String::from_utf8_lossy(n).to_string(),
        _ => String::new(),
    }
}

// ---------- ToUnicode CMap ----------
fn hex_to_u32(tok: &str) -> Option<u32> {
    let t = tok.trim().trim_start_matches('<').trim_end_matches('>');
    u32::from_str_radix(t, 16).ok()
}
fn hex_to_unicode(tok: &str) -> Option<String> {
    let t = tok.trim().trim_start_matches('<').trim_end_matches('>');
    let bytes: Vec<u8> = (0..t.len()).step_by(2).filter_map(|i| u8::from_str_radix(&t[i..i + 2], 16).ok()).collect();
    if bytes.len() % 2 == 0 && bytes.len() >= 2 {
        let u: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        Some(String::from_utf16_lossy(&u))
    } else if bytes.len() == 1 {
        Some((bytes[0] as char).to_string())
    } else {
        Some(bytes.iter().map(|&b| b as char).collect())
    }
}
fn hex_first_u32(tok: &str) -> Option<u32> {
    let t = tok.trim().trim_start_matches('<').trim_end_matches('>');
    if t.len() >= 4 {
        u32::from_str_radix(&t[0..4], 16).ok()
    } else {
        hex_to_u32(tok)
    }
}

fn parse_tounicode(s: &str, info: &mut FontInfo) {
    let toks: Vec<&str> = s.split_whitespace().collect();
    let mut i = 0;
    while i < toks.len() {
        match toks[i] {
            "beginbfchar" => {
                i += 1;
                while i + 1 < toks.len() && toks[i] != "endbfchar" {
                    if toks[i].starts_with('<') && toks[i + 1].starts_with('<') {
                        if let (Some(code), Some(u)) = (hex_to_u32(toks[i]), hex_to_unicode(toks[i + 1])) {
                            info.to_uni.insert(code, u);
                        }
                    }
                    i += 2;
                }
            }
            "beginbfrange" => {
                i += 1;
                while i + 2 < toks.len() && toks[i] != "endbfrange" {
                    if toks[i].starts_with('<') && toks[i + 1].starts_with('<') && toks[i + 2].starts_with('<') {
                        if let (Some(lo), Some(hi), Some(base)) = (hex_to_u32(toks[i]), hex_to_u32(toks[i + 1]), hex_first_u32(toks[i + 2])) {
                            for c in lo..=hi {
                                if let Some(ch) = char::from_u32(base.wrapping_add(c - lo)) {
                                    info.to_uni.insert(c, ch.to_string());
                                }
                            }
                        }
                    }
                    i += 3;
                }
            }
            _ => i += 1,
        }
    }
}

fn page_font_dict(doc: &Document, page_id: lopdf::ObjectId) -> Option<lopdf::Dictionary> {
    let mut cur = page_id;
    let mut depth = 0;
    while depth < 32 {
        if let Ok(Object::Dictionary(d)) = doc.get_object(cur) {
            if let Ok(res) = d.get(b"Resources") {
                let rd = match res {
                    Object::Dictionary(x) => Some(x.clone()),
                    Object::Reference(r) => doc.get_object(*r).ok().and_then(|o| o.as_dict().ok()).cloned(),
                    _ => None,
                };
                if let Some(rd) = rd {
                    if let Ok(Object::Dictionary(fonts)) = rd.get(b"Font") {
                        return Some(fonts.clone());
                    }
                }
            }
            if let Ok(p) = d.get(b"Parent") {
                if let Ok(pid) = p.as_reference() {
                    cur = pid;
                    depth += 1;
                    continue;
                }
            }
        }
        break;
    }
    None
}

fn collect_fonts(doc: &Document, page_id: lopdf::ObjectId) -> HashMap<String, FontInfo> {
    let mut map = HashMap::new();
    if let Some(fonts) = page_font_dict(doc, page_id) {
        for (name, obj) in fonts.iter() {
            let fname = String::from_utf8_lossy(name).to_string();
            let fdict = match obj {
                Object::Reference(r) => doc.get_object(*r).ok().and_then(|o| o.as_dict().ok()),
                Object::Dictionary(d) => Some(d),
                _ => None,
            };
            if let Some(fd) = fdict {
                let mut info = FontInfo::default();
                let is_identity = matches!(fd.get(b"Encoding").ok(), Some(Object::Name(n)) if n == b"Identity-H" || n == b"Identity-V");
                let mut has_tu = false;
                if let Ok(Object::Reference(tu)) = fd.get(b"ToUnicode") {
                    if let Ok(s) = doc.get_object(*tu).and_then(|o| o.as_stream()) {
                        let t = String::from_utf8_lossy(&s.content).to_string();
                        parse_tounicode(&t, &mut info);
                        has_tu = true;
                    }
                }
                info.codelen = if is_identity {
                    2
                } else if has_tu && info.to_uni.keys().any(|&k| k > 0xFF) {
                    2
                } else {
                    1
                };
                for (code, u) in info.to_uni.iter() {
                    let mut it = u.chars();
                    if let (Some(c), None) = (it.next(), it.next()) {
                        info.reverse.entry(c).or_insert(*code);
                    }
                }
                map.insert(fname, info);
            }
        }
    }
    map
}

fn decode_with(fonts: &HashMap<String, FontInfo>, fname: &str, bytes: &[u8]) -> String {
    match fonts.get(fname) {
        Some(fi) if fi.codelen == 2 && !fi.to_uni.is_empty() => {
            let mut s = String::new();
            let mut i = 0;
            while i + 1 < bytes.len() {
                let code = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as u32;
                s.push_str(fi.to_uni.get(&code).map(|x| x.as_str()).unwrap_or("\u{FFFD}"));
                i += 2;
            }
            s
        }
        Some(fi) if !fi.to_uni.is_empty() => {
            let mut s = String::new();
            for &b in bytes {
                s.push_str(fi.to_uni.get(&(b as u32)).map(|x| x.as_str()).unwrap_or("\u{FFFD}"));
            }
            s
        }
        _ => {
            if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
                let u: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
                String::from_utf16_lossy(&u)
            } else {
                bytes.iter().map(|&c| c as char).collect()
            }
        }
    }
}

fn encode_with(fonts: &HashMap<String, FontInfo>, fname: &str, text: &str) -> Object {
    if let Some(fi) = fonts.get(fname) {
        if fi.codelen == 2 && !fi.reverse.is_empty() {
            let mut bytes: Vec<u8> = Vec::new();
            for ch in text.chars() {
                let code = fi.reverse.get(&ch).copied().unwrap_or(0x003F);
                bytes.extend_from_slice(&(code as u16).to_be_bytes());
            }
            return Object::String(bytes, StringFormat::Hexadecimal);
        } else if !fi.reverse.is_empty() {
            let mut bytes: Vec<u8> = Vec::new();
            for ch in text.chars() {
                let code = fi.reverse.get(&ch).copied().unwrap_or(0x3F);
                bytes.push((code & 0xFF) as u8);
            }
            return Object::String(bytes, StringFormat::Literal);
        }
    }
    // fallback latin1
    let bytes: Vec<u8> = text.chars().map(|c| if (c as u32) < 256 { c as u8 } else { b'?' }).collect();
    Object::String(bytes, StringFormat::Literal)
}

fn parse_runs(doc: &Document, page_id: lopdf::ObjectId, fonts: &HashMap<String, FontInfo>) -> Result<(Vec<RunMeta>, Content)> {
    let bytes = doc.get_page_content(page_id);
    let content = Content::decode(&bytes).unwrap_or(Content { operations: vec![] });
    let mut tm = [1.0f32, 0.0, 0.0, 1.0, 0.0, 0.0];
    let mut tlm = tm;
    let mut font = String::new();
    let mut size = 0.0f32;
    let mut leading = 0.0f32;
    let mut pos_op: Option<usize> = None;
    let mut pos_is_tm = false;
    let mut runs: Vec<RunMeta> = Vec::new();
    let ops = content.operations.clone();
    for (i, op) in ops.iter().enumerate() {
        match op.operator.as_str() {
            "BT" => {
                tm = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
                tlm = tm;
            }
            "Tf" if op.operands.len() >= 2 => {
                font = name_of(&op.operands[0]);
                size = num(&op.operands[1]);
            }
            "Tm" if op.operands.len() >= 6 => {
                for k in 0..6 {
                    tm[k] = num(&op.operands[k]);
                }
                tlm = tm;
                pos_op = Some(i);
                pos_is_tm = true;
            }
            "Td" if op.operands.len() >= 2 => {
                let tx = num(&op.operands[0]);
                let ty = num(&op.operands[1]);
                tlm[4] += tx * tlm[0] + ty * tlm[2];
                tlm[5] += tx * tlm[1] + ty * tlm[3];
                tm = tlm;
                pos_op = Some(i);
                pos_is_tm = false;
            }
            "TD" if op.operands.len() >= 2 => {
                let tx = num(&op.operands[0]);
                let ty = num(&op.operands[1]);
                leading = -ty;
                tlm[4] += tx * tlm[0] + ty * tlm[2];
                tlm[5] += tx * tlm[1] + ty * tlm[3];
                tm = tlm;
                pos_op = Some(i);
                pos_is_tm = false;
            }
            "TL" if !op.operands.is_empty() => {
                leading = num(&op.operands[0]);
            }
            "T*" => {
                tlm[4] += -leading * tlm[2];
                tlm[5] += -leading * tlm[3];
                tm = tlm;
            }
            "Tj" | "'" | "\"" => {
                if let Some(Object::String(b, _)) = op.operands.last() {
                    runs.push(RunMeta {
                        op_index: i,
                        pos_op,
                        pos_is_tm,
                        x: tm[4],
                        y: tm[5],
                        size,
                        font: font.clone(),
                        text: decode_with(fonts, &font, b),
                    });
                }
            }
            "TJ" => {
                if let Some(Object::Array(arr)) = op.operands.last() {
                    let mut raw: Vec<u8> = Vec::new();
                    for o in arr {
                        if let Object::String(b, _) = o {
                            raw.extend_from_slice(b);
                        }
                    }
                    runs.push(RunMeta {
                        op_index: i,
                        pos_op,
                        pos_is_tm,
                        x: tm[4],
                        y: tm[5],
                        size,
                        font: font.clone(),
                        text: decode_with(fonts, &font, &raw),
                    });
                }
            }
            _ => {}
        }
    }
    Ok((runs, content))
}

/// List editable text runs on a page.
pub fn analyze_text_runs(doc: &Document, page: u32) -> Result<Vec<TextRun>> {
    let id = doc.get_pages().get(&page).copied().ok_or_else(|| PdfError::msg(format!("page {page} not found")))?;
    let fonts = collect_fonts(doc, id);
    let (runs, _c) = parse_runs(doc, id, &fonts)?;
    Ok(runs
        .into_iter()
        .enumerate()
        .map(|(idx, r)| TextRun { index: idx, x: r.x, y: r.y, size: r.size, font: r.font, text: r.text })
        .collect())
}

fn commit(doc: &mut Document, page_id: lopdf::ObjectId, content: &Content) -> Result<()> {
    let newbytes = content.encode()?;
    let sid = doc.add_object(lopdf::Stream::new(lopdf::dictionary! {}, newbytes));
    if let Ok(Object::Dictionary(d)) = doc.get_object_mut(page_id) {
        d.set("Contents", Object::Reference(sid));
    }
    Ok(())
}

/// Replace run text in place (CID-aware via ToUnicode reverse mapping).
pub fn edit_text_run(doc: &mut Document, page: u32, run_index: usize, new_text: &str) -> Result<()> {
    edit_text_run_reflow(doc, page, run_index, new_text, false)
}

/// Replace run text, optionally shifting following same-line runs (heuristic reflow).
pub fn edit_text_run_reflow(doc: &mut Document, page: u32, run_index: usize, new_text: &str, reflow: bool) -> Result<()> {
    let id = doc.get_pages().get(&page).copied().ok_or_else(|| PdfError::msg(format!("page {page} not found")))?;
    let fonts = collect_fonts(doc, id);
    let (runs, mut content) = parse_runs(doc, id, &fonts)?;
    let meta = runs.get(run_index).ok_or_else(|| PdfError::msg("text run index out of range"))?;
    let obj = encode_with(&fonts, &meta.font, new_text);
    if let Some(op) = content.operations.get_mut(meta.op_index) {
        *op = Operation::new("Tj", vec![obj]);
    }
    if reflow {
        let delta = (new_text.chars().count() as f32 - meta.text.chars().count() as f32) * meta.size * 0.5;
        if delta.abs() > 0.01 {
            for r in runs.iter() {
                if r.op_index == meta.op_index {
                    continue;
                }
                let same_line = (r.y - meta.y).abs() < meta.size.max(1.0) * 0.6;
                if same_line && r.x >= meta.x && r.pos_is_tm {
                    if let Some(po) = r.pos_op {
                        if let Some(op) = content.operations.get_mut(po) {
                            if op.operator == "Tm" && op.operands.len() >= 6 {
                                let e = num(&op.operands[4]) + delta;
                                op.operands[4] = Object::Real(e as f64);
                            }
                        }
                    }
                }
            }
        }
    }
    commit(doc, id, &content)
}

/// Batch replace specific run texts on a page in one parse/commit pass (one undo step).
pub fn edit_text_runs_batch(doc: &mut Document, page: u32, replacements: &[(usize, String)]) -> Result<usize> {
    if replacements.is_empty() { return Ok(0); }
    let id = doc.get_pages().get(&page).copied().ok_or_else(|| PdfError::msg(format!("page {page} not found")))?;
    let fonts = collect_fonts(doc, id);
    let (runs, mut content) = parse_runs(doc, id, &fonts)?;
    let mut applied = 0usize;
    for (run_index, new_text) in replacements {
        let meta = runs.get(*run_index).ok_or_else(|| PdfError::msg("text run index out of range"))?;
        let obj = encode_with(&fonts, &meta.font, new_text);
        if let Some(op) = content.operations.get_mut(meta.op_index) {
            *op = Operation::new("Tj", vec![obj]);
            applied += 1;
        }
    }
    if applied > 0 { commit(doc, id, &content)?; }
    Ok(applied)
}

/// Literal (non-regex) substring replacement inside a text run with Unicode-safe case folding.
pub fn replace_substr(text: &str, query: &str, replacement: &str, match_case: bool) -> (String, usize) {
    let qlen = query.chars().count();
    if qlen == 0 { return (text.to_string(), 0); }
    let q_lower = query.to_lowercase();
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    let mut count = 0usize;
    while i < chars.len() {
        if i + qlen <= chars.len() {
            let window: String = chars[i..i + qlen].iter().collect();
            let ok = if match_case { window == query } else { window.to_lowercase() == q_lower };
            if ok {
                out.push_str(replacement);
                count += 1;
                i += qlen;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    (out, count)
}

fn esc(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        match c {
            '(' => o.push_str("\\("),
            ')' => o.push_str("\\)"),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 128 => o.push(c),
            _ => o.push('?'),
        }
    }
    o
}

fn page_resources(doc: &Document, page_id: lopdf::ObjectId) -> Option<lopdf::Dictionary> {
    let mut cur = page_id;
    let mut depth = 0;
    while depth < 32 {
        if let Ok(Object::Dictionary(d)) = doc.get_object(cur) {
            if let Ok(res) = d.get(b"Resources") {
                match res {
                    Object::Dictionary(x) => return Some(x.clone()),
                    Object::Reference(r) => {
                        if let Ok(Object::Dictionary(x)) = doc.get_object(*r) {
                            return Some(x.clone());
                        }
                    }
                    _ => {}
                }
            }
            if let Ok(p) = d.get(b"Parent") {
                if let Ok(pid) = p.as_reference() {
                    cur = pid;
                    depth += 1;
                    continue;
                }
            }
        }
        break;
    }
    None
}

fn ensure_font_and_append(doc: &mut Document, page_id: lopdf::ObjectId, ops: Vec<u8>) -> Result<()> {
    let mut res = page_resources(doc, page_id).unwrap_or_default();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
    });
    let mut f = match res.get(b"Font") {
        Ok(Object::Dictionary(d)) => d.clone(),
        _ => lopdf::Dictionary::new(),
    };
    f.set("F_wm", Object::Reference(font_id));
    res.set("Font", Object::Dictionary(f));
    if let Ok(Object::Dictionary(p)) = doc.get_object_mut(page_id) {
        p.set("Resources", Object::Dictionary(res));
    }
    let sid = doc.add_object(lopdf::Stream::new(dictionary! {}, ops));
    if let Ok(Object::Dictionary(p)) = doc.get_object_mut(page_id) {
        let mut arr: Vec<Object> = match p.get(b"Contents") {
            Ok(Object::Array(a)) => a.clone(),
            Ok(Object::Reference(r)) => vec![Object::Reference(*r)],
            _ => vec![],
        };
        arr.push(Object::Reference(sid));
        p.set("Contents", Object::Array(arr));
    }
    Ok(())
}

fn wrap(text: &str, maxchars: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        if cur.is_empty() {
            cur = word.to_string();
        } else if cur.chars().count() + 1 + word.chars().count() <= maxchars {
            cur.push(' ');
            cur.push_str(word);
        } else {
            lines.push(cur);
            cur = word.to_string();
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Paragraph/line reflow: replace `run_index`'s text, remove that line's original
/// runs, then re-typeset the whole line with Helvetica, **wrapping at column_width**
/// (overflow flows to additional lines below). This is a real re-layout of the line.
pub fn reflow_edit_run(doc: &mut Document, page: u32, run_index: usize, new_text: &str, column_width: f32) -> Result<()> {
    let id = doc.get_pages().get(&page).copied().ok_or_else(|| PdfError::msg(format!("page {page} not found")))?;
    let fonts = collect_fonts(doc, id);
    let (runs, mut content) = parse_runs(doc, id, &fonts)?;
    let target = runs.get(run_index).ok_or_else(|| PdfError::msg("text run index out of range"))?;
    let size = target.size.max(1.0);
    let tol = size * 0.6;
    let mut line: Vec<&RunMeta> = runs.iter().filter(|r| (r.y - target.y).abs() < tol).collect();
    line.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
    let start_x = line.first().map(|r| r.x).unwrap_or(target.x);

    let mut text = String::new();
    for r in &line {
        if r.op_index == target.op_index {
            text.push_str(new_text);
        } else {
            text.push_str(&r.text);
        }
        if !text.ends_with(' ') {
            text.push(' ');
        }
    }
    let text = text.trim().to_string();

    let mut idxs: Vec<usize> = line.iter().map(|r| r.op_index).collect();
    idxs.sort_unstable();
    idxs.dedup();
    let mut ops: Vec<Operation> = Vec::new();
    for (i, op) in content.operations.into_iter().enumerate() {
        if !idxs.contains(&i) {
            ops.push(op);
        }
    }
    content.operations = ops;
    commit(doc, id, &content)?;

    let cw = if column_width > 10.0 { column_width } else { 400.0 };
    let maxchars = ((cw / (size * 0.5)).floor() as usize).max(4);
    let segs = wrap(&text, maxchars);
    let mut s = String::new();
    s.push_str(&format!("q\nBT\n/F_wm {size} Tf\n0 0 0 rg\n"));
    let mut y = target.y;
    for (k, seg) in segs.iter().enumerate() {
        if k == 0 {
            s.push_str(&format!("1 0 0 1 {start_x} {y} Tm\n", start_x = start_x, y = y));
        } else {
            s.push_str(&format!("0 -{} Td\n", size * 1.2));
            y -= size * 1.2;
        }
        s.push_str(&format!("({}) Tj\n", esc(seg)));
    }
    s.push_str("ET\nQ\n");
    let _ = y;
    ensure_font_and_append(doc, id, s.into_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;

    fn build(content: &str) -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let fid = doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica"});
        let cid = doc.add_object(lopdf::Stream::new(dictionary! {}, content.as_bytes().to_vec()));
        let pid = doc.add_object(dictionary! {
            "Type"=>"Page","Parent"=>Object::Reference(pages_id),
            "MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],
            "Resources"=>dictionary!{"Font"=>dictionary!{"F1"=>Object::Reference(fid)}},
            "Contents"=>Object::Reference(cid),
        });
        let pages = dictionary! {"Type"=>"Pages","Kids"=>vec![Object::Reference(pid)],"Count"=>1};
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let cat = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>Object::Reference(pages_id)});
        doc.trailer.set("Root", Object::Reference(cat));
        doc
    }

    #[test]
    fn analyze_finds_runs() {
        let doc = build("BT /F1 12 Tf 72 700 Td (Hello) Tj 0 -20 Td (Second) Tj ET");
        let runs = analyze_text_runs(&doc, 1).unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].text, "Hello");
        assert_eq!(runs[1].text, "Second");
    }

    #[test]
    fn edit_replaces_original_text() {
        let mut doc = build("BT /F1 12 Tf 72 700 Td (Hello) Tj ET");
        edit_text_run(&mut doc, 1, 0, "World").unwrap();
        let d = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        let t = crate::extract_text(&d)[0].to_string();
        assert!(t.contains("World") && !t.contains("Hello"), "got {t:?}");
    }

    #[test]
    fn reflow_shifts_same_line_runs() {
        // two absolute-Tm runs on the same baseline
        let mut doc = build("BT /F1 12 Tf 1 0 0 1 72 700 Tm (AB) Tj 1 0 0 1 200 700 Tm (CD) Tj ET");
        let before = analyze_text_runs(&doc, 1).unwrap();
        assert!((before[1].x - 200.0).abs() < 0.5);
        edit_text_run_reflow(&mut doc, 1, 0, "ABCDEF", true).unwrap();
        let d = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        let after = analyze_text_runs(&d, 1).unwrap();
        // delta = (6-2)*12*0.5 = 24  -> second run x ~224
        assert!(after[1].x > 210.0, "expected reflow shift, got {}", after[1].x);
    }

    #[test]
    fn cid_tounicode_decode_and_edit() {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let cmap = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n/CMapName /Test def\n1 begincodespacerange <0000> <FFFF> endcodespacerange\n4 beginbfchar\n<0001> <0041>\n<0002> <0042>\n<0003> <0043>\n<0004> <0044>\nendbfchar\nendcmap end end\n".to_vec();
        let cmap_id = doc.add_object(lopdf::Stream::new(dictionary! {}, cmap));
        let font_id = doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type0","BaseFont"=>"Test","Encoding"=>Object::Name(b"Identity-H".to_vec()),"ToUnicode"=>Object::Reference(cmap_id)});
        let cid = doc.add_object(lopdf::Stream::new(dictionary! {}, b"BT /F1 12 Tf 72 700 Td <00010002> Tj ET".to_vec()));
        let pid = doc.add_object(dictionary! {"Type"=>"Page","Parent"=>Object::Reference(pages_id),"MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],"Resources"=>dictionary!{"Font"=>dictionary!{"F1"=>Object::Reference(font_id)}},"Contents"=>Object::Reference(cid)});
        let pages = dictionary! {"Type"=>"Pages","Kids"=>vec![Object::Reference(pid)],"Count"=>1};
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let cat = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>Object::Reference(pages_id)});
        doc.trailer.set("Root", Object::Reference(cat));

        let runs = analyze_text_runs(&doc, 1).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].text, "AB", "CID decode via ToUnicode failed");

        edit_text_run(&mut doc, 1, 0, "CD").unwrap();
        let d = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        let runs2 = analyze_text_runs(&d, 1).unwrap();
        assert_eq!(runs2[0].text, "CD", "CID edit failed");
    }

    #[test]
    fn paragraph_reflow_wraps() {
        let mut doc = build("BT /F1 12 Tf 72 700 Td (Hello) Tj ET");
        reflow_edit_run(&mut doc, 1, 0, "AAAA BBBB CCCC DDDD EEEE FFFF", 60.0).unwrap();
        let d = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        let t = crate::extract_text(&d)[0].to_string();
        assert!(!t.contains("Hello"), "original should be replaced: {t:?}");
        assert!(t.contains("FFFF"), "reflowed text missing: {t:?}");
        // narrow column forces wrapping into multiple lines
        let runs2 = analyze_text_runs(&d, 1).unwrap();
        assert!(runs2.len() >= 2, "expected multiple wrapped lines, got {}", runs2.len());
    }

    #[test]
    fn replace_substr_literal_and_case_insensitive() {
        let (r, n) = replace_substr("Cat cat CAT a.b a+b", "cat", "DOG", false);
        assert_eq!(n, 3);
        assert_eq!(r, "DOG DOG DOG a.b a+b");
        let (r2, n2) = replace_substr("a.*b a.*b", "a.*b", "X", true);
        assert_eq!(n2, 2);
        assert_eq!(r2, "X X", "regex chars must be literal");
        let (r3, n3) = replace_substr("中文测试中文", "中文", "", true);
        assert_eq!((n3, r3.as_str()), (2, "测试"));
        assert_eq!(replace_substr("abc", "", "x", true).1, 0);
    }

    #[test]
    fn batch_edit_updates_multiple_runs_once() {
        let mut doc = build("BT /F1 12 Tf 72 700 Td (Hello) Tj (World) Tj ET");
        let runs = analyze_text_runs(&doc, 1).unwrap();
        assert!(runs.len() >= 2);
        let n = edit_text_runs_batch(&mut doc, 1, &[(0, "ABC".into()), (1, "DEF".into())]).unwrap();
        assert_eq!(n, 2);
        let d = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        let txt = crate::extract_text(&d).join(" ");
        assert!(txt.contains("ABC") && txt.contains("DEF"), "got {txt}");
    }
}
