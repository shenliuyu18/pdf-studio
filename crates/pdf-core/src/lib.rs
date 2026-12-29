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
pub mod encrypt;
pub mod ops;
pub mod pro;
pub mod sign;
pub mod textedit;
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

fn extract_page_text(doc: &Document, page_id: ObjectId) -> String {
    let content = doc.get_page_content(page_id);
    let mut text = String::new();
    if content.is_empty() {
        return text;
    }
    if let Ok(operations) = lopdf::content::Content::decode(&content) {
        for op in operations.operations {
            if op.operator == "Tj" || op.operator == "TJ" {
                for operand in &op.operands {
                    collect_text(operand, &mut text);
                }
            } else if op.operator == "Td" || op.operator == "TD" || op.operator == "T*" {
                text.push(' ');
            }
        }
    }
    text
}

fn collect_text(o: &Object, out: &mut String) {
    match o {
        Object::String(bytes, _) => {
            if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
                let u16s: Vec<u16> = bytes[2..]
                    .chunks_exact(2)
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect();
                out.push_str(&String::from_utf16_lossy(&u16s));
            } else {
                out.push_str(&String::from_utf8_lossy(bytes));
            }
        }
        Object::Array(arr) => {
            for item in arr {
                collect_text(item, out);
            }
        }
        _ => {}
    }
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
