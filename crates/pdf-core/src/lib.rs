//! pdf-core: a lightweight Rust PDF engine.
//!
//! Responsibilities (the "Rust core" of the app):
//!   * open / validate / inspect PDFs (page count, metadata)
//!   * text extraction (for search index, copy, future OCR pipeline)
//!   * structural page operations: rotate / delete / reorder / extract
//!   * burn vector annotations into page content streams
//!
//! Rendering is intentionally left to the webview (pdf.js) which is the most
//! mature & lightweight rasterizer available; the Rust core handles the heavy
//! parsing / rewriting work where speed and memory matter most.

use lopdf::{Object, ObjectId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub mod annotate;
pub mod annot_v2;
pub mod outline_v2;
pub mod xfdf;
pub mod cmap;
pub mod encrypt;
pub mod font_embed;
pub mod forms;
pub mod ops;
pub mod attach;
pub mod ocg;
pub mod pagebox;
pub mod diff;
pub mod measure;
pub mod pdfa;
pub mod preflight;
pub mod opt_v2;
pub mod ofd;
pub mod openxml;
pub mod form_auto;
pub mod export_extra;
pub mod pro_align;
pub mod linearize;
pub mod latex_export;
pub mod tsa;
pub mod convert_v2;
pub mod pades;
pub mod pdfjs_extract;
pub mod pro;
pub mod pro_edit;
pub mod sign;
pub mod textedit;
pub mod pages_extra;
pub mod imgedit;
pub mod shapedit;

pub use annotate::{AnnKind, Annotation};
pub use encrypt::{encrypt, EncryptOptions};
pub use lopdf::Document;
pub use ops::{delete_pages, extract_pages, merge, reorder_pages, rotate_pages};
pub use sign::{sign_bytes, verify_bytes, SignatureInfo};
pub use textedit::{analyze_text_runs, edit_text_run, reflow_edit_run, TextRun};
pub use imgedit::{analyze_images, move_image, replace_image, ImagePlacement};
pub use shapedit::{analyze_shapes, delete_shape, move_shape, recolor_shape, Shape};

#[derive(Debug, thiserror::Error)]
pub enum PdfError {
    #[error("pdf error: {0}")]
    Lopdf(#[from] lopdf::Error),
    #[error("{0}")]
    Msg(String),
}

pub type Result<T> = std::result::Result<T, PdfError>;

impl PdfError {
    pub fn msg(s: impl Into<String>) -> Self {
        PdfError::Msg(s.into())
    }
}

/// Basic document information returned to the UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfInfo {
    pub page_count: usize,
    pub title: String,
    pub author: String,
    pub subject: String,
    pub producer: String,
    pub encrypted: bool,
    /// Page sizes in PDF points (width, height) in displayed orientation order.
    pub page_sizes: Vec<(f32, f32)>,
}

/// Load a PDF from an in-memory buffer.
pub fn load(bytes: &[u8]) -> Result<Document> {
    let doc = Document::load_mem(bytes)?;
    Ok(doc)
}

/// Serialize a document back to bytes.
pub fn save_to_bytes(doc: &Document) -> Result<Vec<u8>> {
    let mut owned = doc.clone();
    let mut buf = Vec::new();
    owned
        .save_to(&mut buf)
        .map_err(|e| PdfError::msg(e.to_string()))?;
    Ok(buf)
}

fn info_string(doc: &Document, key: &[u8]) -> String {
    doc.trailer
        .get(b"Info")
        .ok()
        .and_then(|o| o.as_reference().ok())
        .and_then(|id| doc.get_object(id).ok())
        .and_then(|o| o.as_dict().ok())
        .and_then(|d| d.get(key).ok())
        .map(object_to_text)
        .unwrap_or_default()
}

fn object_to_text(o: &Object) -> String {
    match o {
        Object::String(bytes, _) => {
            // try utf-16 (BOM) then latin1-ish
            if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
                let u16s: Vec<u16> = bytes[2..]
                    .chunks_exact(2)
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect();
                String::from_utf16_lossy(&u16s)
            } else {
                String::from_utf8_lossy(bytes).to_string()
            }
        }
        Object::Name(n) => String::from_utf8_lossy(n).to_string(),
        other => format!("{other:?}"),
    }
}

/// Inspect a document.
pub fn info(doc: &Document) -> PdfInfo {
    let pages = doc.get_pages();
    let mut page_sizes = Vec::with_capacity(pages.len());
    for (_num, id) in pages.iter() {
        let (w, h) = ops::page_size(doc, *id);
        page_sizes.push((w, h));
    }
    PdfInfo {
        page_count: pages.len(),
        title: info_string(doc, b"Title"),
        author: info_string(doc, b"Author"),
        subject: info_string(doc, b"Subject"),
        producer: info_string(doc, b"Producer"),
        encrypted: doc.is_encrypted(),
        page_sizes,
    }
}

/// Extract plain text per page (index 0 = page 1). Best-effort.
pub fn extract_text(doc: &Document) -> Vec<String> {
    let pages = doc.get_pages();
    let mut out = Vec::with_capacity(pages.len());
    for (_num, id) in pages.iter() {
        out.push(extract_page_text(doc, *id));
    }
    out
}

struct FontDecodeInfo {
    is_type0: bool,
    cmap: std::collections::HashMap<u32, String>,
}

fn resolve_obj<'a>(doc: &'a Document, o: &'a Object) -> Option<&'a Object> {
    match o {
        Object::Reference(r) => doc.get_object(*r).ok(),
        other => Some(other),
    }
}

fn page_font_decoders(doc: &Document, page_id: ObjectId) -> std::collections::HashMap<Vec<u8>, FontDecodeInfo> {
    let mut out = std::collections::HashMap::new();
    let mut cur = page_id;
    for _ in 0..64 {
        if let Ok(Object::Dictionary(d)) = doc.get_object(cur) {
            if let Ok(res_o) = d.get(b"Resources") {
                if let Some(res) = resolve_obj(doc, res_o).and_then(|x| x.as_dict().ok()) {
                    if let Ok(fonts_o) = res.get(b"Font") {
                        if let Some(fonts) = resolve_obj(doc, fonts_o).and_then(|x| x.as_dict().ok()) {
                            for (key, val) in fonts.iter() {
                                let k: Vec<u8> = key.to_vec();
                                let Some(fd) = resolve_obj(doc, val).and_then(|x| x.as_dict().ok()) else { continue };
                                let is_type0 = fd.get(b"Subtype").ok().and_then(|x| x.as_name().ok()).map(|n| n == b"Type0").unwrap_or(false)
                                    || fd.get(b"DescendantFonts").is_ok();
                                let mut cmap = std::collections::HashMap::new();
                                if let Ok(tu) = fd.get(b"ToUnicode") {
                                    if let Some(st) = resolve_obj(doc, tu).and_then(|x| x.as_stream().ok()) {
                                        if let Ok(raw) = st.decompressed_content() {
                                            cmap = crate::cmap::parse_tounicode(&raw);
                                        }
                                    }
                                }
                                out.insert(k, FontDecodeInfo { is_type0, cmap });
                            }
                        }
                    }
                }
            }
            if let Ok(Object::Reference(pid)) = d.get(b"Parent") {
                cur = *pid;
                continue;
            }
        }
        break;
    }
    out
}

fn decode_bytes_for_font(bytes: &[u8], info: Option<&FontDecodeInfo>) -> String {
    if let Some(info) = info {
        if info.is_type0 {
            let mut out = String::new();
            for pair in bytes.chunks_exact(2) {
                let code = u16::from_be_bytes([pair[0], pair[1]]) as u32;
                if let Some(s) = info.cmap.get(&code) {
                    out.push_str(s);
                } else if let Some(ch) = char::from_u32(code) {
                    if !ch.is_control() || code >= 0x20 {
                        out.push(ch);
                    }
                }
            }
            if !out.is_empty() || !bytes.is_empty() {
                return out;
            }
        } else if !info.cmap.is_empty() {
            let mut out = String::new();
            for &b in bytes {
                if let Some(s) = info.cmap.get(&(b as u32)) {
                    out.push_str(s);
                } else {
                    out.push(b as char);
                }
            }
            return out;
        }
    }
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&u16s)
    } else {
        String::from_utf8_lossy(bytes).to_string()
    }
}

fn append_operand_text(o: &Object, fonts: &std::collections::HashMap<Vec<u8>, FontDecodeInfo>, cur_font: &Option<Vec<u8>>, out: &mut String) {
    match o {
        Object::String(bytes, _) => {
            let info = cur_font.as_ref().and_then(|k| fonts.get(k.as_slice()));
            out.push_str(&decode_bytes_for_font(bytes, info));
        }
        Object::Array(arr) => {
            for item in arr {
                append_operand_text(item, fonts, cur_font, out);
            }
        }
        _ => {}
    }
}

fn extract_page_text(doc: &Document, page_id: ObjectId) -> String {
    let content = doc.get_page_content(page_id);
    let mut text = String::new();
    if content.is_empty() {
        return text;
    }
    let fonts = page_font_decoders(doc, page_id);
    if let Ok(operations) = lopdf::content::Content::decode(&content) {
        let mut cur_font: Option<Vec<u8>> = None;
        for op in operations.operations {
            match op.operator.as_str() {
                "Tf" => {
                    if let Some(Object::Name(n)) = op.operands.first() {
                        cur_font = Some(n.clone());
                    }
                }
                "Tj" | "TJ" | "'" | "\"" => {
                    for operand in &op.operands {
                        append_operand_text(operand, &fonts, &cur_font, &mut text);
                    }
                }
                "Td" | "TD" | "T*" => {
                    if !text.ends_with(' ') && !text.is_empty() {
                        text.push(' ');
                    }
                }
                "ET" => {
                    if !text.ends_with('\n') && !text.is_empty() {
                        text.push('\n');
                    }
                }
                _ => {}
            }
        }
    }
    text.trim_end_matches('\n').to_string()
}

/// Helper: list page numbers and their object ids.
pub fn page_map(doc: &Document) -> BTreeMap<u32, ObjectId> {
    doc.get_pages()
}

fn make_pdf_string(s: &str) -> Object {
    // UTF-16BE with BOM for broad viewer support.
    let mut bytes = vec![0xFEu8, 0xFF];
    for u in s.encode_utf16() {
        bytes.extend_from_slice(&u.to_be_bytes());
    }
    Object::String(bytes, lopdf::StringFormat::Literal)
}

/// Write basic document metadata (Info dictionary).
pub fn set_metadata(
    doc: &mut Document,
    title: &str,
    author: &str,
    subject: &str,
    keywords: &str,
) -> Result<()> {
    let info_id = match doc
        .trailer
        .get(b"Info")
        .ok()
        .and_then(|o| o.as_reference().ok())
    {
        Some(id) => id,
        None => {
            let id = doc.add_object(lopdf::Dictionary::new());
            doc.trailer.set("Info", Object::Reference(id));
            id
        }
    };
    let dict = doc.get_dictionary_mut(info_id)?;
    dict.set("Title", make_pdf_string(title));
    dict.set("Author", make_pdf_string(author));
    dict.set("Subject", make_pdf_string(subject));
    if !keywords.is_empty() {
        dict.set("Keywords", make_pdf_string(keywords));
    }
    Ok(())
}

#[cfg(test)]
mod extract_tests {
    use super::*;
    use crate::font_embed::{self, TextRunSpec};
    use lopdf::{dictionary, Stream};

    fn doc_with_simple_text() -> Document {
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
        let data = b"BT /F1 12 Tf 50 700 Td (Hello Simple) Tj ET";
        let sid = doc.add_object(Stream::new(dictionary! {}, data.to_vec()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => Object::Reference(font_id) } },
            "Contents" => Object::Reference(sid),
        });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::from(pid)], "Count" => 1 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) });
        doc.trailer.set("Root", cat);
        doc
    }

    #[test]
    fn simple_type1_extraction_unchanged() {
        let d = doc_with_simple_text();
        assert!(extract_text(&d)[0].contains("Hello Simple"));
    }

    #[test]
    fn cjk_embedded_font_roundtrips_via_extract_text() {
        let mut d = doc_with_simple_text();
        let pid = d.get_pages()[&1];
        let chars = font_embed::collect_chars(&["中文标题 第一章：序言"]);
        let ef = font_embed::embed_cjk_font(&mut d, &chars, None).unwrap();
        let mut spec = TextRunSpec::plain("中文标题 第一章：序言", 60.0, 620.0, 18.0, 0.0);
        spec.text = "中文标题 第一章：序言".into();
        font_embed::append_text_runs(&mut d, pid, &ef, &[spec]).unwrap();
        let saved = save_to_bytes(&d).unwrap();
        let reloaded = load(&saved).unwrap();
        let t = extract_text(&reloaded)[0].clone();
        assert!(t.contains("中文标题 第一章：序言"), "extracted: {t}");
    }
}
