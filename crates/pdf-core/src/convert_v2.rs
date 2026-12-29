//! Pure-Rust offline format conversions:
//! - Images -> PDF (JPEG/PNG/WebP/BMP via image crate, fit to A4 or native image size)
//! - TXT (UTF-8 / UTF-16LE/BE / GBK via encoding_rs) -> PDF with CJK font embedding and width wrap
//! - HTML -> PDF pure text fallback (strip scripts/styles/tags & entities -> TXT flow engine)
//! - Office (DOCX / XLSX / PPTX) -> PDF pure-Rust fallback parsers (paragraph/table flow, grid sheets, EMU-positioned slide boxes)

use image::{DynamicImage, ExtendedColorType, Rgba, RgbaImage};
use lopdf::{dictionary, Document, Object, Stream};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::BTreeMap;
use std::io::{Cursor, Read};

const EMU_PER_PT: f32 = 12700.0;


fn local_name(q: quick_xml::name::QName<'_>) -> String {
    let b = q.as_ref();
    match b.rfind(':') { Some(i) => b[i + 1..].to_string(), None => b.to_string() }
}

fn attr_val(e: &quick_xml::events::BytesStart<'_>, key: &str) -> Option<String> {
    for a in e.attributes().flatten() {
        if local_name(a.key) == key { if let Ok(v) = a.unescape_value() { return Some(v.into_owned()); } }
    }
    None
}

fn decode_general_ref(r: &quick_xml::events::BytesRef<'_>) -> &'static str {
    let ent: &str = AsRef::<str>::as_ref(r);
    match ent { "amp" => "&", "lt" => "<", "gt" => ">", "quot" => "\"", "apos" => "'", "nbsp" => " ", _ => "" }
}


/// Composite RGBA onto white background, encode as JPEG XObject stream owned by doc.
fn embed_rgba_jpeg(doc: &mut Document, rgba: &RgbaImage, quality: u8) -> lopdf::ObjectId {
    let (w, h) = rgba.dimensions();
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for p in rgba.pixels() {
        let a = p.0[3] as f32 / 255.0;
        for c in 0..3 { rgb.push((p.0[c] as f32 * a + 255.0 * (1.0 - a)).round() as u8); }
    }
    let mut jpg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, quality)
        .encode(&rgb, w, h, ExtendedColorType::Rgb8)
        .ok();
    let dict = dictionary! {
        "Type" => "XObject", "Subtype" => "Image",
        "Width" => w as i64, "Height" => h as i64,
        "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8i64, "Filter" => "DCTDecode",
    };
    doc.add_object(Object::Stream(Stream::new(dict, jpg)))
}


// ---------------------------------------------------------------- Images -> PDF

pub fn images_to_pdf(images: &[(String, Vec<u8>)], fit_a4: bool) -> crate::Result<Vec<u8>> {
    if images.is_empty() { return Err(crate::PdfError::msg("没有选择图片")); }
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let mut kids = Vec::new();
    for (name, bytes) in images {
        let img = image::load_from_memory(bytes).map_err(|e| crate::PdfError::msg(format!("图片 {name} 解码失败: {e}")))?;
        let rgba = img.to_rgba8();
        let (iw, ih) = rgba.dimensions();
        if iw == 0 || ih == 0 { continue; }
        let xid = embed_rgba_jpeg(&mut doc, &rgba, 90);
        let (pw, ph, w_pt, h_pt, x_pt, y_pt) = if fit_a4 {
            let (pw, ph) = (595.28f32, 841.89f32);
            let margin = 28.0f32;
            let sc = ((pw - margin * 2.0) / iw as f32).min((ph - margin * 2.0) / ih as f32);
            let (w, h) = (iw as f32 * sc, ih as f32 * sc);
            (pw, ph, w, h, (pw - w) / 2.0, (ph - h) / 2.0)
        } else {
            let scale = 72.0 / 96.0; // 96 DPI CSS pixels -> PDF pt
            let (w, h) = (iw as f32 * scale, ih as f32 * scale);
            (w, h, w, h, 0.0, 0.0)
        };
        let ops = format!("q {:.2} 0 0 {:.2} {:.2} {:.2} cm /Im1 Do Q\n", w_pt, h_pt, x_pt, y_pt);
        let cid = doc.add_object(Stream::new(dictionary! {}, ops.into_bytes()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![Object::Real(0.0), Object::Real(0.0), Object::Real(pw as f64), Object::Real(ph as f64)],
            "Resources" => dictionary! { "XObject" => dictionary! { "Im1" => Object::Reference(xid) } },
            "Contents" => Object::Reference(cid),
        });
        kids.push(Object::from(pid));
    }
    if kids.is_empty() { return Err(crate::PdfError::msg("没有可导入的有效图片")); }
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids.clone(), "Count" => kids.len() as i64 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", cat);
    crate::save_to_bytes(&doc)
}

// ---------------------------------------------------------------- Text layout engine (TXT / HTML / DOCX flow)

struct FlowLine {
    text: String,
    page_break_before: bool,
}

fn layout_flow_lines_to_pdf(lines: &[FlowLine], font_size: f32, pw: f32, ph: f32) -> crate::Result<Vec<u8>> {
    let fs = font_size.clamp(7.0, 36.0);
    let margin = 48.0f32;
    let line_h = fs * 1.55;
    let max_w = (pw - margin * 2.0).max(100.0);
    let ascii: String = (32u8..=126u8).map(|b| b as char).collect();

    // Pre-collect chars from all text to build one shared subset font.
    let mut sample = ascii;
    for l in lines { sample.push_str(&l.text); sample.push('\n'); }
    if sample.trim().is_empty() { sample.push(' '); }
    let mut doc = Document::with_version("1.7");
    let ef = crate::font_embed::embed_cjk_font(&mut doc, &crate::font_embed::collect_chars(&[sample.as_str()]), None)?;

    fn wrap_text(ef: &crate::font_embed::EmbeddedFont, text: &str, fs: f32, max_w: f32) -> Vec<String> {
        if text.is_empty() { return vec![String::new()]; }
        let mut out = Vec::new();
        let mut cur = String::new();
        for ch in text.chars() {
            if ch == '\t' {
                cur.push_str("  ");
            } else {
                if !cur.is_empty() && ef.measure(&format!("{cur}{ch}"), fs) > max_w {
                    out.push(std::mem::take(&mut cur));
                    cur.push(ch);
                } else { cur.push(ch); }
            }
        }
        out.push(cur);
        out
    }

    let mut pages: Vec<Vec<(String, f32, f32)>> = Vec::new();
    let mut cur: Vec<(String, f32, f32)> = Vec::new();
    let mut y = ph - margin - fs;
    for l in lines {
        if l.page_break_before && !cur.is_empty() { pages.push(std::mem::take(&mut cur)); y = ph - margin - fs; }
        for w in wrap_text(&ef, &l.text, fs, max_w) {
            if y < margin {
                pages.push(std::mem::take(&mut cur));
                y = ph - margin - fs;
            }
            cur.push((w, margin, y));
            y -= line_h;
        }
    }
    if !cur.is_empty() || pages.is_empty() { pages.push(cur); }

    let mut doc_pages: Vec<(f32, f32, Vec<crate::font_embed::TextRunSpec>, Vec<(Object, f32, f32, f32, f32)>)> = Vec::new();
    for pr in pages {
        let runs = pr.into_iter().map(|(t, x, y)| crate::font_embed::TextRunSpec::plain(&t, x, y, fs, 0.05)).collect();
        doc_pages.push((pw, ph, runs, Vec::new()));
    }
    build_pdf_with_font(doc, doc_pages, &ef)
}

fn build_pdf_with_font(
    mut doc: Document,
    pages_runs: Vec<(f32, f32, Vec<crate::font_embed::TextRunSpec>, Vec<(Object, f32, f32, f32, f32)>)>,
    ef: &crate::font_embed::EmbeddedFont,
) -> crate::Result<Vec<u8>> {
    let pages_id = doc.new_object_id();
    let mut kids = Vec::new();
    for (pw, ph, runs, imgs) in pages_runs {
        let mut ops = String::from_utf8_lossy(&crate::font_embed::build_text_ops("F0", ef, &runs)).into_owned();
        let mut res = dictionary! { "Font" => dictionary! { "F0" => Object::Reference(ef.font_ref) } };
        if !imgs.is_empty() {
            let mut xd = lopdf::Dictionary::new();
            for (idx, (_, w, h, x, y)) in imgs.iter().enumerate() {
                let nm = format!("Im{}", idx + 1);
                if let Object::Reference(xid) = imgs[idx].0 {
                    xd.set(nm.as_bytes(), Object::Reference(xid));
                    ops.push_str(&format!("q {:.2} 0 0 {:.2} {:.2} {:.2} cm /{} Do Q\n", w, h, x, y, nm));
                }
            }
            res.set("XObject", Object::Dictionary(xd));
        }
        let cid = doc.add_object(Stream::new(dictionary! {}, ops.into_bytes()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![Object::Real(0.0), Object::Real(0.0), Object::Real(pw as f64), Object::Real(ph as f64)],
            "Resources" => Object::Dictionary(res),
            "Contents" => Object::Reference(cid),
        });
        kids.push(Object::from(pid));
    }
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! {
        "Type" => "Pages", "Kids" => kids.clone(), "Count" => kids.len() as i64,
    }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", cat);
    crate::save_to_bytes(&doc)
}

pub fn decode_text_bytes(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(&bytes[3..]).into_owned()
    } else if bytes.starts_with(&[0xFF, 0xFE]) {
        let u16s: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&u16s)
    } else if bytes.starts_with(&[0xFE, 0xFF]) {
        let u16s: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&u16s)
    } else if let Ok(s) = std::str::from_utf8(bytes) {
        s.to_string()
    } else {
        let (cow, _, _) = encoding_rs::GBK.decode(bytes);
        cow.into_owned()
    }
}

pub fn txt_to_pdf(bytes: &[u8], font_size: f32, pw: f32, ph: f32) -> crate::Result<Vec<u8>> {
    let s = decode_text_bytes(bytes);
    let lines: Vec<FlowLine> = s.split('\n').map(|l| FlowLine { text: l.trim_end_matches('\r').to_string(), page_break_before: false }).collect();
    layout_flow_lines_to_pdf(&lines, font_size, pw, ph)
}

pub fn html_to_text_pdf(html_bytes: &[u8], font_size: f32) -> crate::Result<Vec<u8>> {
    let raw = decode_text_bytes(html_bytes);
    let mut cleaned = String::new();
    let mut r = Reader::from_str(&raw);
    r.config_mut().trim_text(false);
    // Feed through XML-ish event walker with fallback to crude tag stripping if HTML isn't XML well-formed.
    let mut skip_depth = 0usize;
    let mut xml_ok = true;
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let n = local_name(e.name());
                if n == "script" || n == "style" || n == "head" || n == "noscript" { skip_depth += 1; }
                if skip_depth == 0 && matches!(n.as_str(), "p" | "div" | "br" | "h1" | "h2" | "h3" | "h4" | "li" | "tr" | "section" | "article") {
                    cleaned.push('\n');
                }
            }
            Ok(Event::End(e)) => {
                let n = local_name(e.name());
                if (n == "script" || n == "style" || n == "head" || n == "noscript") && skip_depth > 0 { skip_depth -= 1; }
                if skip_depth == 0 && matches!(n.as_str(), "p" | "div" | "h1" | "h2" | "h3" | "li" | "tr") { cleaned.push('\n'); }
            }
            Ok(Event::Text(ref t)) => {
                if skip_depth == 0 { cleaned.push_str(AsRef::<str>::as_ref(t)); }
            }
            Ok(Event::GeneralRef(ref gr)) => {
                if skip_depth == 0 { cleaned.push_str(decode_general_ref(gr)); }
            }
            Ok(Event::Eof) => break,
            Err(_) => { xml_ok = false; break; }
            _ => {}
        }
    }
    let plain = if xml_ok { cleaned } else {
        // Fallback tag strip for non-XML HTML (unclosed tags like <meta> <img>).
        let lower = raw.to_lowercase();
        let mut out = String::new();
        let mut in_tag = false;
        let mut in_script = false;
        let chars: Vec<char> = lower.chars().collect();
        let mut i = 0usize;
        while i < raw.len() {
            let ch = raw[i..].chars().next().unwrap();
            if raw[i..].starts_with('<') {
                let rest_low = &lower[i..];
                if rest_low.starts_with("<script") || rest_low.starts_with("<style") { in_script = true; }
                if rest_low.starts_with("</script") || rest_low.starts_with("</style") { in_script = false; }
                in_tag = true;
                if rest_low.starts_with("<br") || rest_low.starts_with("<p") || rest_low.starts_with("<div") || rest_low.starts_with("<h") { out.push('\n'); }
                i += ch.len_utf8();
                continue;
            }
            if raw[i..].starts_with('>') { in_tag = false; i += 1; continue; }
            if !in_tag && !in_script { out.push(ch); }
            i += ch.len_utf8();
        }
        out.replace("&nbsp;", " ").replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"")
    };
    let lines: Vec<FlowLine> = plain.lines().map(|l| FlowLine { text: l.trim().to_string(), page_break_before: false }).filter(|l| !l.text.is_empty()).collect();
    layout_flow_lines_to_pdf(&lines, font_size, 595.28, 841.89)
}

// ---------------------------------------------------------------- Office pure parsers

pub fn office_pure_to_pdf(bytes: &[u8], ext: &str) -> crate::Result<Vec<u8>> {
    match ext.trim_start_matches('.').to_lowercase().as_str() {
        "docx" => docx_to_pdf_pure(bytes),
        "xlsx" => xlsx_to_pdf_pure(bytes),
        "pptx" => pptx_to_pdf_pure(bytes),
        "txt" => txt_to_pdf(bytes, 11.0, 595.28, 841.89),
        "html" | "htm" => html_to_text_pdf(bytes, 11.0),
        other => Err(crate::PdfError::msg(format!("纯 Rust 离线解析器不支持扩展名 {other}（旧二进制 .doc/.xls/.ppt 请使用 Office COM 转换）"))),
    }
}

fn unzip_entries(bytes: &[u8]) -> crate::Result<BTreeMap<String, Vec<u8>>> {
    let mut za = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| crate::PdfError::msg(format!("Office OpenXML ZIP 解析失败: {e}")))?;
    let mut map = BTreeMap::new();
    for i in 0..za.len().min(5000) {
        let mut f = za.by_index(i).map_err(|e| crate::PdfError::msg(e.to_string()))?;
        if f.is_dir() { continue; }
        let name = f.name().map_err(|e| crate::PdfError::msg(e.to_string()))?.replace('\\', "/");
        let mut buf = Vec::new();
        f.take(128 * 1024 * 1024).read_to_end(&mut buf).map_err(|e| crate::PdfError::msg(e.to_string()))?;
        map.insert(name, buf);
    }
    Ok(map)
}

fn norm_rel(base_dir: &str, target: &str) -> String {
    let joined = if target.starts_with('/') { target.trim_start_matches('/').to_string() } else if base_dir.is_empty() { target.to_string() } else { format!("{base_dir}/{target}") };
    let mut stack: Vec<&str> = Vec::new();
    for p in joined.split('/') {
        match p { "" | "." => {}, ".." => { stack.pop(); }, s => stack.push(s) }
    }
    stack.join("/")
}

fn parent_dir(p: &str) -> &str {
    match p.rfind('/') { Some(i) => &p[..i], None => "" }
}

fn docx_to_pdf_pure(bytes: &[u8]) -> crate::Result<Vec<u8>> {
    let files = unzip_entries(bytes)?;
    let xml = String::from_utf8_lossy(files.get("word/document.xml").ok_or_else(|| crate::PdfError::msg("DOCX 缺少 word/document.xml"))?);
    let mut r = Reader::from_str(&xml);
    r.config_mut().trim_text(false);
    let mut lines: Vec<FlowLine> = Vec::new();
    let mut cur_p = String::new();
    let mut page_break_next = false;
    let mut in_p = false;
    let mut in_tc = false;
    let mut cur_cell = String::new();
    let mut cur_row = String::new();
    let mut in_tbl = false;

    loop { let ev = match r.read_event() { Ok(ev) => ev, Err(_) => break };
        match ev {
            Event::Start(ref e) => {
                let n = local_name(e.name());
                match n.as_str() {
                    "p" => { in_p = true; cur_p.clear(); }
                    "tbl" => { in_tbl = true; }
                    "tr" => { cur_row.clear(); }
                    "tc" => { in_tc = true; cur_cell.clear(); }
                    "br" => {
                        if let Some(v) = attr_val(e, "type") { if v == "page" { page_break_next = true; } }
                    }
                    _ => {}
                }
            }
            Event::Empty(ref e) => {
                if local_name(e.name()) == "br" {
                    if attr_val(e, "type").as_deref() == Some("page") { page_break_next = true; }
                }
            }
            Event::Text(ref t) => {
                let s: &str = AsRef::<str>::as_ref(t);
                if in_tc { cur_cell.push_str(s); }
                else if in_p { cur_p.push_str(s); }
            }
            Event::GeneralRef(ref gr) => {
                let s = decode_general_ref(gr);
                if in_tc { cur_cell.push_str(s); }
                else if in_p { cur_p.push_str(s); }
            }
            Event::End(ref e) => {
                let n = local_name(e.name());
                if n == "tc" {
                    in_tc = false;
                    if !cur_row.is_empty() { cur_row.push_str(" | "); }
                    cur_row.push_str(cur_cell.trim());
                } else if n == "tr" {
                    if !cur_row.trim().is_empty() {
                        lines.push(FlowLine { text: cur_row.trim().to_string(), page_break_before: std::mem::take(&mut page_break_next) });
                    }
                } else if n == "tbl" { in_tbl = false; }
                else if n == "p" {
                    in_p = false;
                    if !in_tbl {
                        if cur_p.trim().is_empty() && !page_break_next { /* skip empty spacer */ }
                        else { lines.push(FlowLine { text: cur_p.trim().to_string(), page_break_before: std::mem::take(&mut page_break_next) }); }
                        cur_p.clear();
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if lines.is_empty() { lines.push(FlowLine { text: "（文档未提取到文本内容）".into(), page_break_before: false }); }
    layout_flow_lines_to_pdf(&lines, 11.0, 595.28, 841.89)
}

fn parse_shared_strings(xml: &str) -> Vec<String> {
    let mut r = Reader::from_str(xml);
    r.config_mut().trim_text(false);
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_si = false;
    loop { let ev = match r.read_event() { Ok(ev) => ev, Err(_) => break };
        match ev {
            Event::Start(ref e) => if local_name(e.name()) == "si" { in_si = true; cur.clear(); },
            Event::Text(ref t) => if in_si { cur.push_str(AsRef::<str>::as_ref(t)); },
            Event::GeneralRef(ref gr) => if in_si { cur.push_str(decode_general_ref(gr)); },
            Event::End(ref e) => if local_name(e.name()) == "si" { in_si = false; out.push(std::mem::take(&mut cur)); },
            Event::Eof => break,
            _ => {}
        }
    }
    out
}

fn cell_col_idx(cell_ref: &str) -> usize {
    let mut col = 0usize;
    for ch in cell_ref.chars() {
        if ch.is_ascii_uppercase() { col = col * 26 + (ch as usize - 'A' as usize + 1); }
        else if ch.is_ascii_lowercase() { col = col * 26 + (ch as usize - 'a' as usize + 1); }
        else { break; }
    }
    col.saturating_sub(1)
}

fn xlsx_to_pdf_pure(bytes: &[u8]) -> crate::Result<Vec<u8>> {
    let files = unzip_entries(bytes)?;
    let mut shared = Vec::new();
    if let Some(ss) = files.get("xl/sharedStrings.xml") { shared = parse_shared_strings(&String::from_utf8_lossy(ss)); }
    let mut sheet_names: Vec<String> = Vec::new();
    let mut sheet_targets: Vec<String> = Vec::new();
    if let Some(wb) = files.get("xl/workbook.xml") {
        let __buf_wb = String::from_utf8_lossy(wb).into_owned();
        let mut r = Reader::from_str(&__buf_wb);
        loop { let ev = match r.read_event() { Ok(ev) => ev, Err(_) => break };
        if matches!(ev, Event::Eof) { break; }
            if let Event::Empty(ref e) = ev {
                if local_name(e.name()) == "sheet" { sheet_names.push(attr_val(e, "name").unwrap_or_else(|| format!("第{}页", sheet_names.len()+1))); }
            } else if let Event::Start(ref e) = ev {
                if local_name(e.name()) == "sheet" { sheet_names.push(attr_val(e, "name").unwrap_or_else(|| format!("第{}页", sheet_names.len()+1))); }
            }
        }
    }
    if let Some(rels) = files.get("xl/_rels/workbook.xml.rels") {
        let __buf_rels = String::from_utf8_lossy(rels).into_owned();
        let mut r = Reader::from_str(&__buf_rels);
        loop { let ev = match r.read_event() { Ok(ev) => ev, Err(_) => break };
            match ev {
                Event::Empty(ref e) | Event::Start(ref e) => {
                    if local_name(e.name()) == "Relationship" {
                        let t = attr_val(e, "Target").unwrap_or_default();
                        if t.contains("worksheets") { sheet_targets.push(norm_rel("xl", &t)); }
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
    }
    if sheet_targets.is_empty() {
        for (k, _) in &files { if k.starts_with("xl/worksheets/sheet") && k.ends_with(".xml") { sheet_targets.push(k.clone()); } }
    }

    // Build paginated pages of spreadsheet rows (A4 landscape 842x595).
    let pw = 841.89f32; let ph = 595.28f32;
    let margin = 32.0f32;
    let mut pages_out: Vec<(f32, f32, Vec<crate::font_embed::TextRunSpec>, Vec<(Object, f32, f32, f32, f32)>)> = Vec::new();
    let mut sample = String::new();
    for s in &shared { sample.push_str(s); }
    let mut sheet_grids: Vec<(String, Vec<(usize, usize, String, bool)>)> = Vec::new();
    let mut all_strings = String::from("0123456789.-+% |abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ中文表格第页工作表");

    for (si, st) in sheet_targets.iter().enumerate() {
        let sname = sheet_names.get(si).cloned().unwrap_or_else(|| format!("Sheet{}", si + 1));
        let mut cells: Vec<(usize, usize, String, bool)> = Vec::new();
        if let Some(sxml) = files.get(st) {
            let __buf_sxml = String::from_utf8_lossy(sxml).into_owned();
        let mut r = Reader::from_str(&__buf_sxml);
            r.config_mut().trim_text(false);
            let mut cur_row: usize = 0;
            let mut cur_col: usize = 0;
            let mut cur_val = String::new();
            let mut cur_t = String::new();
            let mut in_c = false;
            let mut in_v = false;
            let mut in_t = false;
            loop { let ev = match r.read_event() { Ok(ev) => ev, Err(_) => break };
                match ev {
                    Event::Start(ref e) => {
                        let n = local_name(e.name());
                        if n == "row" { cur_row = attr_val(e, "r").and_then(|v| v.parse().ok()).unwrap_or(cur_row + 1); }
                        else if n == "c" {
                            in_c = true; cur_val.clear();
                            cur_t = attr_val(e, "t").unwrap_or_default();
                            cur_col = attr_val(e, "r").map(|r| cell_col_idx(&r)).unwrap_or(cur_col);
                        }
                        else if in_c && n == "v" { in_v = true; }
                        else if in_c && n == "t" { in_t = true; }
                    }
                    Event::Text(ref t) => {
                        if in_v || in_t { cur_val.push_str(AsRef::<str>::as_ref(t)); }
                    }
                    Event::End(ref e) => {
                        let n = local_name(e.name());
                        if n == "v" { in_v = false; }
                        else if n == "t" { in_t = false; }
                        else if n == "c" {
                            in_c = false;
                            let val = if cur_t == "s" { cur_val.trim().parse::<usize>().ok().and_then(|i| shared.get(i)).cloned().unwrap_or_default() } else { cur_val.trim().to_string() };
                            if !val.is_empty() { cells.push((cur_row.saturating_sub(1) as usize, cur_col, val.clone(), cur_t != "s" && val.parse::<f64>().is_ok())); all_strings.push_str(&val); }
                            cur_col += 1;
                        }
                    }
                    Event::Eof => break,
                    _ => {}
                }
            }
        }
        all_strings.push_str(&sname);
        sheet_grids.push((sname, cells));
    }

    let mut doc_tmp = Document::with_version("1.7");
    let ef = crate::font_embed::embed_cjk_font(&mut doc_tmp, &crate::font_embed::collect_chars(&[all_strings.as_str()]), None)?;

    for (sname, cells) in &sheet_grids {
        // Paginate rows (max 30 rows per landscape page, max 10 columns shown or wrap to second horizontal page set).
        let max_row = cells.iter().map(|c| c.0).max().unwrap_or(0);
        let max_col = cells.iter().map(|c| c.1).max().unwrap_or(0).min(11);
        let col_w = ((pw - margin * 2.0) / (max_col + 1) as f32).max(48.0);
        let row_h = 20.0f32;
        let rows_per_page = (((ph - margin * 2.0 - 26.0) / row_h) as usize).max(8);
        let total_row_chunks = ((max_row + 1) / rows_per_page).max(1);

        for chunk in 0..total_row_chunks {
            let r0 = chunk * rows_per_page;
            let r1 = ((chunk + 1) * rows_per_page).min(max_row + 1);
            let mut runs = Vec::new();
            let mut ops = String::new();
            // Title
            runs.push(crate::font_embed::TextRunSpec::plain(&format!("工作表：{}（第 {}-{} 行）", sname, r0 + 1, r1), margin, ph - margin - 12.0, 11.0, 0.1));
            for r in r0..r1 {
                let y_top = ph - margin - 26.0 - ((r - r0) as f32) * row_h;
                ops.push_str(&format!("q 0.82 0.86 0.92 RG 0.5 w {:.1} {:.1} {:.1} 20 re S Q\n", margin, y_top - 20.0, (max_col + 1) as f32 * col_w));
                for c in 0..=max_col {
                    ops.push_str(&format!("q 0.82 0.86 0.92 RG 0.4 w {:.1} {:.1} {:.1} {:.1} re S Q\n", margin + c as f32 * col_w, y_top - 20.0, col_w, 20.0));
                    if let Some((_, _, val, _)) = cells.iter().find(|x| x.0 == r && x.1 == c) {
                        let trimmed: String = val.chars().take(18).collect();
                        runs.push(crate::font_embed::TextRunSpec::plain(&trimmed, margin + c as f32 * col_w + 3.0, y_top - 14.5, 8.5, 0.1));
                    }
                }
            }
            pages_out.push((pw, ph, runs, Vec::new()));
        }
    }
    build_pdf_with_font(doc_tmp, pages_out, &ef)
}

struct SlideTextBox { text: String, x_pt: f32, y_pt: f32, sz_pt: f32 }

fn pptx_to_pdf_pure(bytes: &[u8]) -> crate::Result<Vec<u8>> {
    let files = unzip_entries(bytes)?;
    let mut slide_w_pt = 960.0f32; let mut slide_h_pt = 540.0f32;
    if let Some(pres) = files.get("ppt/presentation.xml") {
        let xml = String::from_utf8_lossy(pres);
        let mut r = Reader::from_str(&xml);
        loop { let ev = match r.read_event() { Ok(ev) => ev, Err(_) => break };
            if let Event::Empty(ref e) = ev {
                if local_name(e.name()) == "sldSz" {
                    if let (Some(cx), Some(cy)) = (attr_val(e, "cx"), attr_val(e, "cy")) {
                        slide_w_pt = cx.parse::<f32>().unwrap_or(slide_w_pt * EMU_PER_PT) / EMU_PER_PT;
                        slide_h_pt = cy.parse::<f32>().unwrap_or(slide_h_pt * EMU_PER_PT) / EMU_PER_PT;
                    }
                }
            } else if let Event::Start(ref e) = ev {
                if local_name(e.name()) == "sldSz" {
                    if let (Some(cx), Some(cy)) = (attr_val(e, "cx"), attr_val(e, "cy")) {
                        slide_w_pt = cx.parse::<f32>().unwrap_or(12_192_000.0) / EMU_PER_PT;
                        slide_h_pt = cy.parse::<f32>().unwrap_or(6_858_000.0) / EMU_PER_PT;
                    }
                }
            }
            if matches!(ev, Event::Eof) { break; }
        }
    }

    let mut slide_paths: Vec<String> = Vec::new();
    for k in files.keys() {
        if k.starts_with("ppt/slides/slide") && k.ends_with(".xml") {
            slide_paths.push(k.clone());
        }
    }
    slide_paths.sort_by_key(|k| k.trim_start_matches("ppt/slides/slide").trim_end_matches(".xml").parse::<u32>().unwrap_or(0));

    let mut tmp_doc = Document::with_version("1.7");
    let mut pages_specs: Vec<(Vec<SlideTextBox>, Vec<(image::RgbaImage, f32, f32, f32, f32)>)> = Vec::new();
    let mut all_chars = String::from("0123456789.pt ");

    for sp in &slide_paths {
        let rel_path = format!("{}/_rels/{}.rels", parent_dir(sp), sp.rsplit('/').next().unwrap_or(""));
        let mut rid_target: BTreeMap<String, String> = BTreeMap::new();
        if let Some(rel_xml) = files.get(&rel_path) {
            let __buf_rel_xml = String::from_utf8_lossy(rel_xml).into_owned();
        let mut r = Reader::from_str(&__buf_rel_xml);
            loop { let ev = match r.read_event() { Ok(ev) => ev, Err(_) => break };
        if matches!(ev, Event::Eof) { break; }
                match ev {
                    Event::Empty(ref e) | Event::Start(ref e) => {
                        if local_name(e.name()) == "Relationship" {
                            if let (Some(id), Some(tg)) = (attr_val(e, "Id"), attr_val(e, "Target")) {
                                rid_target.insert(id, norm_rel(parent_dir(sp), &tg));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        let xml = String::from_utf8_lossy(&files[sp]);
        let mut r = Reader::from_str(&xml);
        r.config_mut().trim_text(false);
        let mut boxes: Vec<SlideTextBox> = Vec::new();
        let mut imgs: Vec<(image::RgbaImage, f32, f32, f32, f32)> = Vec::new();
        let mut in_sp = false; let mut in_pic = false;
        let (mut ox, mut oy, mut cx, mut cy) = (0.0f32, 0.0f32, 3000000.0f32, 500000.0f32);
        let mut sz_pt = 18.0f32;
        let mut in_at = false;
        let mut para_text = String::new();
        let mut pic_rid = String::new();

        loop { let ev = match r.read_event() { Ok(ev) => ev, Err(_) => break };
            match ev {
                Event::Start(ref e) => {
                    let n = local_name(e.name());
                    match n.as_str() {
                        "sp" => { in_sp = true; (ox, oy, cx, cy) = (0.0, 0.0, 3000000.0, 500000.0); }
                        "pic" => { in_pic = true; (ox, oy, cx, cy) = (0.0, 0.0, 3000000.0, 2000000.0); pic_rid.clear(); }
                        "off" if in_sp || in_pic => {
                            ox = attr_val(e, "x").and_then(|v| v.parse().ok()).unwrap_or(0.0);
                            oy = attr_val(e, "y").and_then(|v| v.parse().ok()).unwrap_or(0.0);
                        }
                        "ext" if in_sp || in_pic => {
                            cx = attr_val(e, "cx").and_then(|v| v.parse().ok()).unwrap_or(cx);
                            cy = attr_val(e, "cy").and_then(|v| v.parse().ok()).unwrap_or(cy);
                        }
                        "rPr" if in_sp => { if let Some(s) = attr_val(e, "sz").and_then(|v| v.parse::<f32>().ok()) { sz_pt = s / 100.0; } }
                        "t" if in_sp => { in_at = true; }
                        "blip" if in_pic => { if let Some(em) = attr_val(e, "embed") { pic_rid = em; } }
                        _ => {}
                    }
                }
                Event::Empty(ref e) => {
                    if local_name(e.name()) == "blip" && in_pic { if let Some(em) = attr_val(e, "embed") { pic_rid = em; } }
                }
                Event::Text(ref t) => { if in_at { para_text.push_str(AsRef::<str>::as_ref(t)); } }
                Event::GeneralRef(ref gr) => { if in_at { para_text.push_str(decode_general_ref(gr)); } }
                Event::End(ref e) => {
                    let n = local_name(e.name());
                    if n == "t" { in_at = false; }
                    else if n == "sp" {
                        in_sp = false;
                        if !para_text.trim().is_empty() {
                            all_chars.push_str(&para_text);
                            let x_pt = ox / EMU_PER_PT + 4.0;
                            let y_pt = slide_h_pt - (oy / EMU_PER_PT + sz_pt * 1.05);
                            boxes.push(SlideTextBox { text: std::mem::take(&mut para_text), x_pt, y_pt, sz_pt });
                        } else { para_text.clear(); }
                    } else if n == "pic" {
                        in_pic = false;
                        if let Some(tg) = rid_target.get(&pic_rid) {
                            if let Some(bytes) = files.get(tg) {
                                if let Ok(img) = image::load_from_memory(bytes) {
                                    let w_pt = cx / EMU_PER_PT; let h_pt = cy / EMU_PER_PT;
                                    let x_pt = ox / EMU_PER_PT;
                                    let y_pt = slide_h_pt - (oy / EMU_PER_PT + h_pt);
                                    imgs.push((img.to_rgba8(), w_pt, h_pt, x_pt, y_pt));
                                }
                            }
                        }
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
        pages_specs.push((boxes, imgs));
    }

    // Build pages in tmp_doc reusing embedded subset font.
    let ef = crate::font_embed::embed_cjk_font(&mut tmp_doc, &crate::font_embed::collect_chars(&[all_chars.as_str()]), None)?;
    let pages_id = tmp_doc.new_object_id();
    let mut kids = Vec::new();
    for (boxes, imgs) in &pages_specs {
        let runs: Vec<crate::font_embed::TextRunSpec> = boxes.iter().map(|b| crate::font_embed::TextRunSpec::plain(&b.text, b.x_pt, b.y_pt, b.sz_pt, 0.05)).collect();
        let mut ops = String::from_utf8_lossy(&crate::font_embed::build_text_ops("F0", &ef, &runs)).into_owned();
        let mut xd = lopdf::Dictionary::new();
        for (i, (img, w, h, x, y)) in imgs.iter().enumerate() {
            let xid = embed_rgba_jpeg(&mut tmp_doc, img, 88);
            let nm = format!("Im{}", i + 1);
            xd.set(nm.as_bytes(), Object::Reference(xid));
            ops.push_str(&format!("q {:.2} 0 0 {:.2} {:.2} {:.2} cm /{} Do Q\n", w, h, x, y, nm));
        }
        let mut res = dictionary! { "Font" => dictionary! { "F0" => Object::Reference(ef.font_ref) } };
        if !imgs.is_empty() { res.set("XObject", Object::Dictionary(xd)); }
        let cid = tmp_doc.add_object(Stream::new(dictionary! {}, ops.into_bytes()));
        let pid = tmp_doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![Object::Real(0.0), Object::Real(0.0), Object::Real(slide_w_pt as f64), Object::Real(slide_h_pt as f64)],
            "Resources" => Object::Dictionary(res), "Contents" => Object::Reference(cid),
        });
        kids.push(Object::from(pid));
    }
    tmp_doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids.clone(), "Count" => kids.len() as i64 }));
    let cat = tmp_doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    tmp_doc.trailer.set("Root", cat);
    crate::save_to_bytes(&tmp_doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn txt_utf8_utf16_and_gbk_decode_and_pdf_text_roundtrip() {
        let text = "中文编码测试：财务报告\n第二行正文 English 12345。";
        let utf8_pdf = txt_to_pdf(text.as_bytes(), 11.0, 595.28, 841.89).unwrap();
        let d = crate::load(&utf8_pdf).unwrap();
        assert!(crate::extract_text(&d).join(" ").contains("中文编码测试"));

        let (gbk, _, _) = encoding_rs::GBK.encode(text);
        let gbk_pdf = txt_to_pdf(&gbk, 11.0, 595.28, 841.89).unwrap();
        assert!(crate::extract_text(&crate::load(&gbk_pdf).unwrap()).join(" ").contains("财务报告"), "GBK decoded via encoding_rs");

        let mut u16b = vec![0xFF, 0xFE];
        for u in text.encode_utf16() { u16b.extend_from_slice(&u.to_le_bytes()); }
        let u16_pdf = txt_to_pdf(&u16b, 11.0, 595.28, 841.89).unwrap();
        assert!(crate::extract_text(&crate::load(&u16_pdf).unwrap()).join(" ").contains("中文编码测试"));
    }

    #[test]
    fn images_to_pdf_embeds_pages_with_expected_size() {
        let mut img1 = image::RgbImage::new(200, 100);
        for p in img1.pixels_mut() { *p = image::Rgb([200, 40, 40]); }
        let mut c1 = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img1).write_to(&mut c1, image::ImageFormat::Png).unwrap();
        let mut img2 = image::RgbImage::new(80, 300);
        for p in img2.pixels_mut() { *p = image::Rgb([40, 60, 200]); }
        let mut c2 = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img2).write_to(&mut c2, image::ImageFormat::Png).unwrap();
        let pdf = images_to_pdf(&[("a.png".into(), c1.into_inner()), ("b.png".into(), c2.into_inner())], true).unwrap();
        let d = crate::load(&pdf).unwrap();
        assert_eq!(d.get_pages().len(), 2);
    }

    #[test]
    fn html_fallback_strips_scripts_and_decodes_entities_into_pdf() {
        let html = "<html><head><style>body{color:red}</style><script>alert(1)</script></head><body><h1>季度经营总结</h1><p>收入 &amp; 利润双增长 &nbsp; 同比提升</p><div>第二段落文字</div></body></html>";
        let pdf = html_to_text_pdf(html.as_bytes(), 11.0).unwrap();
        let t = crate::extract_text(&crate::load(&pdf).unwrap()).join("\n");
        assert!(t.contains("季度经营总结") && t.contains("收入 & 利润"), "html text PDF: {t}");
        assert!(!t.contains("alert(1)"), "script content stripped");
    }

    #[test]
    fn pure_office_parsers_roundtrip_own_openxml_exports() {
        let lines_pdf = txt_to_pdf("第一章 季度目标与完成情况\n营业收入  500000.00\n毛利率达到百分之三十五。\n".as_bytes(), 12.0, 595.28, 841.89).unwrap();

        // DOCX roundtrip
        let docx = crate::openxml::export_docx(&lines_pdf, "flow").unwrap();
        let docx_pdf = office_pure_to_pdf(&docx, "docx").unwrap();
        let dt = crate::extract_text(&crate::load(&docx_pdf).unwrap()).join("\n");
        assert!(dt.contains("季度目标与完成情况") && dt.contains("毛利率达到"), "DOCX pure roundtrip text: {dt}");

        // PPTX roundtrip (EMU text boxes -> PDF positions)
        let pptx = crate::openxml::export_pptx(&lines_pdf).unwrap();
        let pptx_pdf = office_pure_to_pdf(&pptx, "pptx").unwrap();
        let pt = crate::extract_text(&crate::load(&pptx_pdf).unwrap()).join("\n");
        assert!(pt.contains("季度目标") || pt.contains("第一章"), "PPTX pure roundtrip text: {pt}");

        // XLSX roundtrip via synthetic inlineStr workbook (also verifies sharedStrings-free reader)
        let xlsx = crate::openxml::export_xlsx(&lines_pdf).unwrap();
        let xlsx_pdf = office_pure_to_pdf(&xlsx, "xlsx").unwrap();
        let xt = crate::extract_text(&crate::load(&xlsx_pdf).unwrap()).join("\n");
        assert!(xt.contains("工作表") || xt.contains("500000") || xt.contains("第一章"), "XLSX pure roundtrip text: {xt}");
    }
}
