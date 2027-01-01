//! Professional-grade operations built on lopdf:
//!   * watermark (diagonal, alpha)      * page cropping (CropBox)
//!   * compression / optimization        * insert pages from another PDF at a position
//!   * split into ranges                 * visual redaction (opaque black boxes)
//!   * XMP metadata                       * document outline (bookmarks)
//!   * AcroForm field filling

use crate::annotate::{AnnKind, Annotation};
use crate::{PdfError, Result};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId};
use std::collections::HashMap;
use serde::Serialize;

// ---------------------------------------------------------------- helpers
fn resolve_resources(doc: &Document, page_id: ObjectId) -> Option<Dictionary> {
    let mut current = page_id;
    let mut depth = 0;
    while depth < 64 {
        if let Ok(Object::Dictionary(dict)) = doc.get_object(current) {
            if let Ok(res) = dict.get(b"Resources") {
                match res {
                    Object::Dictionary(d) => return Some(d.clone()),
                    Object::Reference(r) => {
                        if let Ok(Object::Dictionary(d)) = doc.get_object(*r) {
                            return Some(d.clone());
                        }
                    }
                    _ => {}
                }
            }
            if let Ok(parent) = dict.get(b"Parent") {
                if let Ok(pid) = parent.as_reference() {
                    current = pid;
                    depth += 1;
                    continue;
                }
            }
        }
        break;
    }
    None
}

fn set_page_resources(doc: &mut Document, page_id: ObjectId, res: Dictionary) {
    if let Ok(Object::Dictionary(dict)) = doc.get_object_mut(page_id) {
        dict.set("Resources", Object::Dictionary(res));
    }
}

/// Append raw content operators to a page, ensuring a Helvetica font (F_wm)
/// and optionally an alpha ExtGState (GS_wm) are present in the page resources.
fn append_content(doc: &mut Document, page_id: ObjectId, ops: Vec<u8>, font: bool, alpha: Option<f64>) -> Result<()> {
    let mut resources = resolve_resources(doc, page_id).unwrap_or_default();
    if font {
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
            "Encoding" => "WinAnsiEncoding",
        });
        let mut f = match resources.get(b"Font") {
            Ok(Object::Dictionary(d)) => d.clone(),
            _ => Dictionary::new(),
        };
        f.set("F_wm", Object::Reference(font_id));
        resources.set("Font", Object::Dictionary(f));
    }
    if let Some(a) = alpha {
        let gs_id = doc.add_object(dictionary! { "Type" => "ExtGState", "ca" => a, "CA" => a });
        let mut gs = match resources.get(b"ExtGState") {
            Ok(Object::Dictionary(d)) => d.clone(),
            _ => Dictionary::new(),
        };
        gs.set("GS_wm", Object::Reference(gs_id));
        resources.set("ExtGState", Object::Dictionary(gs));
    }
    set_page_resources(doc, page_id, resources);
    doc.add_page_contents(page_id, ops)?;
    Ok(())
}

fn media_box(doc: &Document, page_id: ObjectId) -> [f32; 4] {
    if let Ok(Object::Dictionary(dict)) = doc.get_object(page_id) {
        if let Ok(arr) = dict.get(b"MediaBox") {
            if let Ok(a) = arr.as_array() {
                if a.len() == 4 {
                    let n = |o: &Object| o.as_float().or_else(|_| o.as_i64().map(|i| i as f32)).unwrap_or(0.0);
                    return [n(&a[0]), n(&a[1]), n(&a[2]), n(&a[3])];
                }
            }
        }
    }
    [0.0, 0.0, 612.0, 792.0]
}

// ---------------------------------------------------------------- watermark
/// Stamp diagonal text across every page (semi-transparent, behind content colour).
pub fn watermark(doc: &mut Document, text: &str, opacity: f32, font_size: f32, gray: f32) -> Result<()> {
    if text.is_empty() {
        return Ok(());
    }
    let chars = crate::font_embed::collect_chars(&[text]);
    let ef = crate::font_embed::embed_cjk_font(doc, &chars, None)?;
    let pages: Vec<(u32, ObjectId)> = doc.get_pages().into_iter().collect();
    let approx_w = ef.measure(text, font_size);
    for (_num, id) in pages {
        let [x0, y0, x1, y1] = media_box(doc, id);
        let (w, h) = ((x1 - x0), (y1 - y0));
        let cx = x0 + w * 0.5;
        let cy = y0 + h * 0.5;
        let tx = cx - approx_w * 0.3535;
        let ty = cy - approx_w * 0.3535;
        let g = gray.clamp(0.0, 1.0);
        let mut run = crate::font_embed::TextRunSpec::plain(text, tx, ty, font_size, g);
        run.angle_deg = 45.0;
        let gs = crate::font_embed::ensure_alpha_gs(doc, id, opacity.clamp(0.0, 1.0))?;
        run.gs = Some(gs);
        crate::font_embed::append_text_runs(doc, id, &ef, &[run])?;
    }
    Ok(())
}

#[allow(dead_code)]
fn escape(s: &str) -> String {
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

// ---------------------------------------------------------------- crop
/// Crop the given pages by insetting the CropBox by the given margins (points).
pub fn crop_pages(doc: &mut Document, pages: &[u32], left: f32, bottom: f32, right: f32, top: f32) -> Result<()> {
    let map = doc.get_pages();
    for n in pages {
        let id = map.get(n).copied().ok_or_else(|| PdfError::msg(format!("page {n} not found")))?;
        let [x0, y0, x1, y1] = media_box(doc, id);
        let cb = vec![
            Object::Real((x0 + left) as f64),
            Object::Real((y0 + bottom) as f64),
            Object::Real((x1 - right) as f64),
            Object::Real((y1 - top) as f64),
        ];
        if let Ok(Object::Dictionary(dict)) = doc.get_object_mut(id) {
            dict.set("CropBox", Object::Array(cb));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- optimize
/// Recompress streams and drop unreferenced objects.
pub fn optimize(doc: &mut Document) -> Result<()> {
    doc.compress();
    doc.prune_objects();
    Ok(())
}

// ---------------------------------------------------------------- insert / split
/// Insert all pages of `other` into `base` starting at `position` (0 = before first page).
pub fn insert_pages(base: Document, other: Document, position: usize) -> Result<Document> {
    let b = base.get_pages().len();
    let o = other.get_pages().len();
    if o == 0 {
        return Ok(base);
    }
    let mut merged = crate::ops::merge(vec![base, other])?;
    let mut order: Vec<u32> = (1..=b as u32).collect();
    let others: Vec<u32> = ((b as u32 + 1)..=(b as u32 + o as u32)).collect();
    let pos = position.min(order.len());
    for (k, p) in others.into_iter().enumerate() {
        order.insert(pos + k, p);
    }
    crate::ops::reorder_pages(&mut merged, &order)?;
    Ok(merged)
}

/// Replace pages `from..=to` (1-based inclusive) of `base` with pages from `other`
/// starting at `other_from` (1-based). Total page count stays unchanged.
pub fn replace_pages(base: Document, other: Document, from: u32, to: u32, other_from: u32) -> Result<Document> {
    let b = base.get_pages().len() as u32;
    let o = other.get_pages().len() as u32;
    if from < 1 || from > to || to > b {
        return Err(PdfError::msg(format!("替换目标页范围 {from}-{to} 超出当前文档页数 1..={b}")));
    }
    let count = to - from + 1;
    if other_from < 1 || other_from + count - 1 > o {
        return Err(PdfError::msg(format!(
            "源 PDF 页数不足：需要从第 {other_from} 页起连续取 {count} 页，但源文件共 {o} 页"
        )));
    }
    let mut merged = crate::ops::merge(vec![base, other])?;
    let mut final_pages: Vec<u32> = Vec::with_capacity(b as usize);
    for p in 1..=b {
        if p >= from && p <= to {
            final_pages.push(b + other_from + (p - from));
        } else {
            final_pages.push(p);
        }
    }
    let mut order = final_pages.clone();
    let keep_set: std::collections::BTreeSet<u32> = final_pages.iter().copied().collect();
    for n in 1..=(b + o) {
        if !keep_set.contains(&n) {
            order.push(n);
        }
    }
    crate::ops::reorder_pages(&mut merged, &order)?;
    let tail: Vec<u32> = ((b as usize + 1)..=(b + o) as usize).map(|n| n as u32).collect();
    if !tail.is_empty() {
        crate::ops::delete_pages(&mut merged, &tail)?;
        merged.prune_objects();
    }
    Ok(merged)
}

/// Split the document into one file per (from,to) inclusive page range.
/// Returns the serialized bytes for each range.
pub fn split(doc: &Document, ranges: &[(u32, u32)]) -> Result<Vec<Vec<u8>>> {
    let mut out = Vec::with_capacity(ranges.len());
    for (from, to) in ranges {
        if from > to {
            return Err(PdfError::msg(format!("invalid range {from}-{to}")));
        }
        let keep: Vec<u32> = (*from..=*to).collect();
        let d = crate::ops::extract_pages(doc, &keep)?;
        out.push(crate::save_to_bytes(&d)?);
    }
    Ok(out)
}

// ---------------------------------------------------------------- redaction
/// Paint opaque black boxes (visual redaction) over the given rectangles on a page.
/// Rectangles are `[x, y, w, h]` in PDF points (bottom-left origin).
pub fn redact(doc: &mut Document, page: u32, rects: &[[f32; 4]]) -> Result<()> {
    let annots: Vec<Annotation> = rects
        .iter()
        .map(|r| Annotation {
            page,
            kind: AnnKind::Highlight,
            color: [0.0, 0.0, 0.0],
            opacity: 1.0,
            line_width: 1.0,
            rect: Some(*r),
            line: None,
            points: None,
            text: None,
            pos: None,
            font_size: 12.0,
        })
        .collect();
    crate::annotate::apply_annotations(doc, &annots)
}

// ---------------------------------------------------------------- XMP metadata
/// Attach an XMP metadata packet to the catalog as well as the Info dictionary.
pub fn set_xmp(doc: &mut Document, title: &str, author: &str, subject: &str, keywords: &str) -> Result<()> {
    crate::set_metadata(doc, title, author, subject, keywords)?;
    let xmp = format!(
        r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">
   <dc:title><rdf:Alt><rdf:li xml:lang="x-default">{}</rdf:li></rdf:Alt></dc:title>
   <dc:creator><rdf:Seq><rdf:li>{}</rdf:li></rdf:Seq></dc:creator>
   <dc:description><rdf:Alt><rdf:li xml:lang="x-default">{}</rdf:li></rdf:Alt></dc:description>
  </rdf:Description>
  <rdf:Description rdf:about="" xmlns:pdf="http://ns.adobe.com/pdf/1.3/">
   <pdf:Keywords>{}</pdf:Keywords>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#,
        xml_escape(title),
        xml_escape(author),
        xml_escape(subject),
        xml_escape(keywords)
    );
    let id = doc.add_object(lopdf::Stream::new(
        dictionary! { "Type" => "Metadata", "Subtype" => "XML" },
        xmp.into_bytes(),
    ));
    doc.catalog_mut()?.set("Metadata", Object::Reference(id));
    Ok(())
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

// ---------------------------------------------------------------- outline
/// Add a flat bookmark outline: each item is (title, 1-based page number).
pub fn add_outline(doc: &mut Document, items: &[(String, u32)]) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    let pages = doc.get_pages();
    let outlines_id = doc.new_object_id();
    let item_ids: Vec<ObjectId> = items.iter().map(|_| doc.new_object_id()).collect();
    for (i, (title, page)) in items.iter().enumerate() {
        let page_id = pages
            .get(page)
            .copied()
            .ok_or_else(|| PdfError::msg(format!("page {page} not found")))?;
        let mut d = dictionary! {
            "Title" => Object::string_literal(title.clone()),
            "Parent" => Object::Reference(outlines_id),
            "Dest" => vec![Object::Reference(page_id), Object::Name(b"Fit".to_vec())],
        };
        if i > 0 {
            d.set("Prev", Object::Reference(item_ids[i - 1]));
        }
        if i + 1 < items.len() {
            d.set("Next", Object::Reference(item_ids[i + 1]));
        }
        doc.objects.insert(item_ids[i], Object::Dictionary(d));
    }
    let first = item_ids[0];
    let last = item_ids[item_ids.len() - 1];
    let outlines = dictionary! {
        "Type" => "Outlines",
        "First" => Object::Reference(first),
        "Last" => Object::Reference(last),
        "Count" => items.len() as i64,
    };
    doc.objects.insert(outlines_id, Object::Dictionary(outlines));
    doc.catalog_mut()?.set("Outlines", Object::Reference(outlines_id));
    Ok(())
}

// ---------------------------------------------------------------- form filling
/// Fill AcroForm text fields. `values` maps fully-qualified field name -> value.
pub fn fill_form(doc: &mut Document, values: &HashMap<String, String>) -> Result<usize> {
    crate::forms::fill_form_compat(doc, values)
}

/// Build a Form XObject appearance stream (Helvetica) for a widget rectangle.
fn build_form(doc: &mut Document, bbox: [f32; 4], content: String, need_font: bool) -> ObjectId {
    let mut res = Dictionary::new();
    if need_font {
        let fid = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
        });
        res.set("Font", dictionary! { "Helv" => Object::Reference(fid) });
    }
    let dict = dictionary! {
        "Type" => "XObject", "Subtype" => "Form",
        "BBox" => vec![Object::Real(bbox[0] as f64), Object::Real(bbox[1] as f64), Object::Real(bbox[2] as f64), Object::Real(bbox[3] as f64)],
        "Resources" => Object::Dictionary(res),
    };
    doc.add_object(lopdf::Stream::new(dict, content.into_bytes()))
}

fn attach_text_appearance(doc: &mut Document, field_id: ObjectId, value: &str) {
    if value.is_empty() {
        return;
    }
    let rect = match doc.get_object(field_id).ok().and_then(|o| o.as_dict().ok()) {
        Some(d) => match d.get(b"Rect").ok().and_then(|o| o.as_array().ok()) {
            Some(a) if a.len() == 4 => {
                let n = |o: &Object| o.as_float().or_else(|_| o.as_i64().map(|i| i as f32)).unwrap_or(0.0);
                Some([n(&a[0]), n(&a[1]), n(&a[2]), n(&a[3])])
            }
            _ => None,
        },
        None => None,
    };
    let rect = match rect {
        Some(r) => r,
        None => return,
    };
    let w = (rect[2] - rect[0]).abs().max(1.0);
    let h = (rect[3] - rect[1]).abs().max(1.0);
    let size = (h * 0.6).max(4.0);
    let pad = (w * 0.02).max(1.0);
    let content = format!(
        "q\nBT\n/Helv {size} Tf\n0 0 0 rg\n{} {} Td\n({}) Tj\nET\nQ\n",
        rect[0] + pad,
        rect[1] + h * 0.25,
        escape(value)
    );
    let ap = build_form(doc, rect, content, true);
    if let Ok(Object::Dictionary(dict)) = doc.get_object_mut(field_id) {
        dict.set("AP", dictionary! { "N" => Object::Reference(ap) });
    }
}

// ---------------------------------------------------------------- content-level redaction
/// True redaction: removes text-showing operators whose position falls inside the
/// given rectangles from the page content stream, then paints opaque black boxes.
/// The redacted text is therefore no longer searchable/extractable.
pub fn redact_content(doc: &mut Document, page: u32, rects: &[[f32; 4]]) -> Result<usize> {
    let map = doc.get_pages();
    let id = map
        .get(&page)
        .copied()
        .ok_or_else(|| PdfError::msg(format!("page {page} not found")))?;
    let bytes = doc.get_page_content(id);
    let mut content = lopdf::content::Content::decode(&bytes)
        .unwrap_or(lopdf::content::Content { operations: vec![] });

    let in_rect = |x: f32, y: f32| {
        rects
            .iter()
            .any(|r| x >= r[0] && x <= r[0] + r[2] && y >= r[1] && y <= r[1] + r[3])
    };

    let mut tm = [1.0f32, 0.0, 0.0, 1.0, 0.0, 0.0];
    let mut leading = 0.0f32;
    let mut kept: Vec<lopdf::content::Operation> = Vec::new();
    let mut removed = 0usize;

    for op in content.operations.iter() {
        match op.operator.as_str() {
            "Tm" if op.operands.len() >= 6 => {
                for k in 0..6 {
                    tm[k] = num(&op.operands[k]);
                }
                kept.push(op.clone());
            }
            "Td" if op.operands.len() >= 2 => {
                let tx = num(&op.operands[0]);
                let ty = num(&op.operands[1]);
                tm[4] += tx * tm[0] + ty * tm[2];
                tm[5] += tx * tm[1] + ty * tm[3];
                kept.push(op.clone());
            }
            "TD" if op.operands.len() >= 2 => {
                let tx = num(&op.operands[0]);
                let ty = num(&op.operands[1]);
                leading = -ty;
                tm[4] += tx * tm[0] + ty * tm[2];
                tm[5] += tx * tm[1] + ty * tm[3];
                kept.push(op.clone());
            }
            "T*" => {
                tm[4] += -leading * tm[2];
                tm[5] += -leading * tm[3];
                kept.push(op.clone());
            }
            "Tj" | "'" | "\"" | "TJ" => {
                if in_rect(tm[4], tm[5]) {
                    removed += 1;
                } else {
                    kept.push(op.clone());
                }
            }
            _ => kept.push(op.clone()),
        }
    }
    content.operations = kept;

    let mut newbytes = content.encode()?;
    for r in rects {
        newbytes.extend_from_slice(
            format!("q\n0 0 0 rg\n{} {} {} {} re\nf\nQ\n", r[0], r[1], r[2], r[3]).as_bytes(),
        );
    }
    let sid = doc.add_object(lopdf::Stream::new(dictionary! {}, newbytes));
    if let Ok(Object::Dictionary(d)) = doc.get_object_mut(id) {
        d.set("Contents", Object::Reference(sid));
    }
    Ok(removed)
}

fn num(o: &Object) -> f32 {
    o.as_float().or_else(|_| o.as_i64().map(|i| i as f32)).unwrap_or(0.0)
}

fn obj_to_text(o: &Object) -> String {
    match o {
        Object::String(b, _) => String::from_utf8_lossy(b).to_string(),
        Object::Name(n) => String::from_utf8_lossy(n).to_string(),
        other => format!("{other:?}"),
    }
}

// ---------------------------------------------------------------- image stamp
/// Stamp an image (PNG/JPEG bytes) onto a page, scaled into `rect` = [x,y,w,h] (points).
pub fn add_image_stamp(doc: &mut Document, page: u32, image_bytes: Vec<u8>, rect: [f32; 4]) -> Result<()> {
    let map = doc.get_pages();
    let id = map
        .get(&page)
        .copied()
        .ok_or_else(|| PdfError::msg(format!("page {page} not found")))?;
    let stream = lopdf::xobject::image_from(image_bytes)?;
    let img_id = doc.add_object(stream);
    let mut res = resolve_resources(doc, id).unwrap_or_default();
    let mut xo = match res.get(b"XObject") {
        Ok(Object::Dictionary(d)) => d.clone(),
        Ok(Object::Reference(r)) => match doc.get_object(*r) {
            Ok(Object::Dictionary(d)) => d.clone(),
            _ => Dictionary::new(),
        },
        _ => Dictionary::new(),
    };
    let mut idx = 1u32;
    let name = loop {
        let cand = if idx == 1 { "ImStamp".to_string() } else { format!("ImStamp{idx}") };
        if xo.get(cand.as_bytes()).is_err() { break cand; }
        idx += 1;
    };
    xo.set(name.as_bytes(), Object::Reference(img_id));
    res.set("XObject", Object::Dictionary(xo));
    set_page_resources(doc, id, res);
    let [x, y, w, h] = rect;
    let ops = format!("q\n{w} 0 0 {h} {x} {y} cm\n/{name} Do\nQ\n");
    doc.add_page_contents(id, ops.into_bytes())?;
    Ok(())
}

/// Embed vector PDF operators (drawn in local [0..w, 0..h] points with Y up) as a Form XObject
/// and place it at `rect` = [x, y, w, h] on `page` (1-based). Uses a fresh XObject name each time.
pub fn add_vector_form_xobject(doc: &mut Document, page: u32, rect: [f32; 4], content: &[u8]) -> Result<()> {
    let [x, y, w, h] = rect;
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return Err(PdfError::msg("vector XObject rect must have positive finite width and height"));
    }
    if content.is_empty() {
        return Err(PdfError::msg("vector XObject content stream is empty"));
    }
    let map = doc.get_pages();
    let id = map
        .get(&page)
        .copied()
        .ok_or_else(|| PdfError::msg(format!("page {page} not found")))?;
    let stream = lopdf::Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "FormType" => 1,
            "BBox" => vec![Object::Integer(0), Object::Integer(0), Object::Real(w as f64), Object::Real(h as f64)],
            "Resources" => dictionary! {},
        },
        content.to_vec(),
    );
    let form_id = doc.add_object(stream);
    let mut res = resolve_resources(doc, id).unwrap_or_default();
    let mut xo = match res.get(b"XObject") {
        Ok(Object::Dictionary(d)) => d.clone(),
        Ok(Object::Reference(r)) => match doc.get_object(*r) {
            Ok(Object::Dictionary(d)) => d.clone(),
            _ => Dictionary::new(),
        },
        _ => Dictionary::new(),
    };
    let mut n = 1u32;
    let name = loop {
        let cand = format!("LxForm{n}");
        if xo.get(cand.as_bytes()).is_err() { break cand; }
        n += 1;
    };
    xo.set(name.as_bytes(), Object::Reference(form_id));
    res.set("XObject", Object::Dictionary(xo));
    set_page_resources(doc, id, res);
    let ops = format!("q\n1 0 0 1 {x:.4} {y:.4} cm\n/{name} Do\nQ\n");
    doc.add_page_contents(id, ops.into_bytes())?;
    Ok(())
}

// ---------------------------------------------------------------- OCR text layer
/// Add an invisible (render-mode 3) text layer so an OCR'd page becomes searchable.
/// Each word is `(text, x, y, w, h)` already in PDF points (x,y = baseline left).
pub fn add_ocr_text_layer(doc: &mut Document, page: u32, words: &[(String, f32, f32, f32, f32)]) -> Result<usize> {
    let map = doc.get_pages();
    let id = map
        .get(&page)
        .copied()
        .ok_or_else(|| PdfError::msg(format!("page {page} not found")))?;
    let valid: Vec<&(String, f32, f32, f32, f32)> = words.iter().filter(|w| !w.0.trim().is_empty()).collect();
    if valid.is_empty() {
        return Ok(0);
    }
    let refs: Vec<&str> = valid.iter().map(|w| w.0.as_str()).collect();
    let chars = crate::font_embed::collect_chars(&refs);
    let ef = crate::font_embed::embed_cjk_font(doc, &chars, None)?;
    let mut runs = Vec::with_capacity(valid.len());
    for (text, x, y, w, h) in valid {
        let size = (*h).max(1.0);
        let mut r = crate::font_embed::TextRunSpec::plain(text, *x, *y, size, 0.0);
        r.invisible = true;
        r.target_width = Some(*w);
        runs.push(r);
    }
    crate::font_embed::append_text_runs(doc, id, &ef, &runs)
}

// ---------------------------------------------------------------- PDF/A (best effort)
/// Best-effort PDF/A-2b preparation: XMP `pdfaid` identification + an sRGB
/// OutputIntent + version. **Not** a certified PDF/A conversion (font / output
/// profile embedding are not guaranteed).
pub fn prep_pdfa(doc: &mut Document, title: &str) -> Result<()> {
    crate::pdfa::apply_pdfa2b_rules(doc, title).map(|_| ())
}

// ---------------------------------------------------------------- blank page
/// Insert an empty page of the given size at `position` (1-based).
pub fn add_blank_page(doc: &mut Document, position: u32, width: f32, height: f32) -> Result<()> {
    let root = doc
        .catalog()
        .ok()
        .and_then(|c| c.get(b"Pages").ok())
        .and_then(|o| o.as_reference().ok())
        .ok_or_else(|| PdfError::msg("document has no page tree"))?;
    let content_id = doc.add_object(lopdf::Stream::new(dictionary! {}, Vec::new()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => Object::Reference(root),
        "MediaBox" => vec![Object::Real(0.0), Object::Real(0.0), Object::Real(width as f64), Object::Real(height as f64)],
        "Resources" => Object::Dictionary(Dictionary::new()),
        "Contents" => Object::Reference(content_id),
    });
    let mut kids: Vec<Object> = match doc
        .get_dictionary(root)
        .ok()
        .and_then(|d| d.get(b"Kids").ok())
        .and_then(|o| o.as_array().ok())
    {
        Some(a) => a.clone(),
        None => Vec::new(),
    };
    kids.push(Object::Reference(page_id));
    if let Ok(d) = doc.get_dictionary_mut(root) {
        let count = kids.len() as i64;
        d.set("Kids", Object::Array(kids));
        d.set("Count", Object::Integer(count));
    }
    let total = doc.get_pages().len() as u32;
    let pos = position.clamp(1, total);
    if pos != total {
        let mut order: Vec<u32> = (1..=total).collect();
        order.pop();
        order.insert((pos - 1) as usize, total);
        crate::ops::reorder_pages(doc, &order)?;
    }
    Ok(())
}

// ---------------------------------------------------------------- attachments
/// Attach a file to the document's `/Names /EmbeddedFiles` tree.
pub fn add_attachment(doc: &mut Document, name: &str, data: Vec<u8>) -> Result<()> {
    let size = data.len() as i64;
    let stream = lopdf::Stream::new(
        dictionary! { "Type" => "EmbeddedFile", "Subtype" => Object::Name(b"application/octet-stream".to_vec()), "Params" => dictionary!{ "Size" => size } },
        data,
    );
    let file_id = doc.add_object(stream);
    let filespec_id = doc.add_object(dictionary! {
        "Type" => "Filespec",
        "F" => Object::string_literal(name.to_string()),
        "UF" => Object::string_literal(name.to_string()),
        "EF" => dictionary!{ "F" => Object::Reference(file_id) },
    });

    let mut names_dict = match doc.catalog().ok().and_then(|c| c.get(b"Names").ok()) {
        Some(Object::Dictionary(d)) => d.clone(),
        Some(Object::Reference(r)) => doc.get_object(*r).ok().and_then(|o| o.as_dict().ok()).cloned().unwrap_or_else(Dictionary::new),
        _ => Dictionary::new(),
    };
    let mut ef = match names_dict.get(b"EmbeddedFiles") {
        Ok(Object::Dictionary(d)) => d.clone(),
        _ => Dictionary::new(),
    };
    let mut arr: Vec<Object> = match ef.get(b"Names") {
        Ok(Object::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    arr.push(Object::string_literal(name.to_string()));
    arr.push(Object::Reference(filespec_id));
    ef.set("Names", Object::Array(arr));
    names_dict.set("EmbeddedFiles", Object::Dictionary(ef));
    doc.catalog_mut()?.set("Names", Object::Dictionary(names_dict));
    Ok(())
}

// ---------------------------------------------------------------- compare
#[derive(Debug, Clone, Serialize)]
pub struct PageDiff {
    pub page: usize,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub similarity: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct CompareReport {
    pub pages_a: usize,
    pub pages_b: usize,
    pub identical: bool,
    pub diffs: Vec<PageDiff>,
}

fn split_lines(opt: Option<&String>) -> Vec<String> {
    match opt {
        Some(s) => s
            .split(['\n', '\r'])
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
            .collect(),
        None => Vec::new(),
    }
}

/// Text-level document comparison (per page line diff).
pub fn compare_docs(a: &Document, b: &Document) -> CompareReport {
    let ta = crate::extract_text(a);
    let tb = crate::extract_text(b);
    let n = ta.len().max(tb.len());
    let mut diffs = Vec::new();
    let mut identical = true;
    for i in 0..n {
        let la = split_lines(ta.get(i));
        let lb = split_lines(tb.get(i));
        let mut remain = lb.clone();
        let mut removed = Vec::new();
        for x in &la {
            if let Some(pos) = remain.iter().position(|y| y == x) {
                remain.remove(pos);
            } else {
                removed.push(x.clone());
            }
        }
        let added = remain;
        if !added.is_empty() || !removed.is_empty() {
            identical = false;
        }
        let maxlen = la.len().max(lb.len()).max(1);
        let same = la.iter().filter(|x| lb.contains(x)).count();
        let similarity = same as f32 / maxlen as f32;
        diffs.push(PageDiff { page: i + 1, added, removed, similarity });
    }
    CompareReport { pages_a: ta.len(), pages_b: tb.len(), identical, diffs }
}

#[cfg(test)]
mod pro2_tests {
    use super::*;
    use lopdf::{dictionary, Document, Object};

    fn build(pages: usize) -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let mut kids = Vec::new();
        for i in 0..pages {
            let font = doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica"});
            let cid = doc.add_object(lopdf::Stream::new(dictionary! {}, format!("BT /F1 12 Tf 72 700 Td (P{i}) Tj ET").into_bytes()));
            let pid = doc.add_object(dictionary! {
                "Type"=>"Page","Parent"=>Object::Reference(pages_id),
                "MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],
                "Resources"=>dictionary!{"Font"=>dictionary!{"F1"=>Object::Reference(font)}},
                "Contents"=>Object::Reference(cid),
            });
            kids.push(Object::Reference(pid));
        }
        let pages_dict = dictionary!{"Type"=>"Pages","Kids"=>kids,"Count"=>pages as i64};
        doc.objects.insert(pages_id, Object::Dictionary(pages_dict));
        let cat = doc.add_object(dictionary!{"Type"=>"Catalog","Pages"=>Object::Reference(pages_id)});
        doc.trailer.set("Root", Object::Reference(cat));
        doc
    }
    fn reload(doc: &Document) -> Document {
        Document::load_mem(&crate::save_to_bytes(doc).unwrap()).unwrap()
    }

    #[test]
    fn image_stamp_embeds() {
        use std::io::Cursor;
        let mut img = image::RgbImage::new(4, 4);
        for p in img.pixels_mut() {
            *p = image::Rgb([200, 30, 30]);
        }
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let mut doc = build(1);
        add_image_stamp(&mut doc, 1, png, [50.0, 50.0, 100.0, 100.0]).unwrap();
        let d = reload(&doc);
        let id = *d.get_pages().get(&1).unwrap();
        let res = d.get_object(id).unwrap().as_dict().unwrap().get(b"Resources").unwrap().as_dict().unwrap();
        assert!(res.get(b"XObject").is_ok());
    }

    #[test]
    fn pdfa_sets_output_intent() {
        let mut doc = build(1);
        prep_pdfa(&mut doc, "T").unwrap();
        let d = reload(&doc);
        let cat = d.catalog().unwrap();
        assert!(cat.get(b"Metadata").is_ok());
        assert!(cat.get(b"OutputIntents").is_ok());
    }

    #[test]
    fn ocr_layer_appends() {
        let mut doc = build(1);
        let n = add_ocr_text_layer(&mut doc, 1, &[("Hello".into(), 72.0, 700.0, 40.0, 12.0)]).unwrap();
        assert_eq!(n, 1);
        assert_eq!(reload(&doc).get_pages().len(), 1);
    }
}

#[cfg(test)]
mod pro3_tests {
    use super::*;
    use lopdf::{dictionary, Document, Object};

    fn build_text(text: &str) -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let font = doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica"});
        let content = format!("BT /F1 12 Tf 72 700 Td ({text}) Tj ET");
        let cid = doc.add_object(lopdf::Stream::new(dictionary! {}, content.into_bytes()));
        let pid = doc.add_object(dictionary! {"Type"=>"Page","Parent"=>Object::Reference(pages_id),"MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],"Resources"=>dictionary!{"Font"=>dictionary!{"F1"=>Object::Reference(font)}},"Contents"=>Object::Reference(cid)});
        let pages = dictionary! {"Type"=>"Pages","Kids"=>vec![Object::Reference(pid)],"Count"=>1};
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let cat = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>Object::Reference(pages_id)});
        doc.trailer.set("Root", Object::Reference(cat));
        doc
    }
    fn reload(doc: &Document) -> Document {
        Document::load_mem(&crate::save_to_bytes(doc).unwrap()).unwrap()
    }

    #[test]
    fn redact_removes_text() {
        let mut doc = build_text("SECRET123");
        assert!(crate::extract_text(&doc)[0].contains("SECRET123"));
        let removed = redact_content(&mut doc, 1, &[[60.0, 690.0, 200.0, 30.0]]).unwrap();
        assert!(removed >= 1, "expected text op removed");
        let d = reload(&doc);
        let after = crate::extract_text(&d);
        assert!(!after[0].contains("SECRET123"), "redacted text still present: {after:?}");
    }

    #[test]
    fn fill_form_generates_appearance() {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let pid = doc.add_object(dictionary! {"Type"=>"Page","Parent"=>Object::Reference(pages_id),"MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()]});
        let pages = dictionary! {"Type"=>"Pages","Kids"=>vec![Object::Reference(pid)],"Count"=>1};
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let field_id = doc.new_object_id();
        let field = dictionary! {"Type"=>"Annot","Subtype"=>"Widget","FT"=>"Tx","T"=>Object::string_literal("name"),"Rect"=>vec![100.into(),100.into(),300.into(),130.into()],"P"=>Object::Reference(pid)};
        doc.objects.insert(field_id, Object::Dictionary(field));
        let acro = doc.add_object(dictionary! {"Fields"=>vec![Object::Reference(field_id)]});
        let cat = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>Object::Reference(pages_id),"AcroForm"=>Object::Reference(acro)});
        doc.trailer.set("Root", Object::Reference(cat));

        let mut values = std::collections::HashMap::new();
        values.insert("name".to_string(), "Alice".to_string());
        let n = fill_form(&mut doc, &values).unwrap();
        assert_eq!(n, 1);
        let d = reload(&doc);
        let fd = d.get_object(field_id).unwrap().as_dict().unwrap();
        assert!(fd.get(b"V").is_ok());
        assert!(fd.get(b"AP").is_ok());
    }
}

fn rect_array([x1, y1, x2, y2]: [f32; 4]) -> Vec<Object> {
    vec![Object::Real(x1 as f64), Object::Real(y1 as f64), Object::Real(x2 as f64), Object::Real(y2 as f64)]
}

// ---------------------------------------------------------------- form field creation
/// Create a new AcroForm field (text or checkbox) as a widget on `page`.
/// `rect` = [x, y, w, h] in points; `kind` = "text" | "checkbox".
pub fn add_form_field(doc: &mut Document, page: u32, name: &str, kind: &str, rect: [f32; 4], value: &str) -> Result<()> {
    crate::forms::add_form_field_compat(doc, page, name, kind, rect, value)
}

// ---------------------------------------------------------------- layers (OCG)
fn register_ocg(doc: &mut Document, ocg_id: ObjectId, visible: bool) -> Result<()> {
    let mut ocp = match doc.catalog().ok().and_then(|c| c.get(b"OCProperties").ok()) {
        Some(Object::Dictionary(d)) => d.clone(),
        Some(Object::Reference(r)) => doc.get_object(*r).ok().and_then(|o| o.as_dict().ok()).cloned().unwrap_or_else(Dictionary::new),
        _ => Dictionary::new(),
    };
    let mut ocgs: Vec<Object> = match ocp.get(b"OCGs").ok().and_then(|o| o.as_array().ok()) {
        Some(a) => a.clone(),
        None => vec![],
    };
    ocgs.push(Object::Reference(ocg_id));
    ocp.set("OCGs", Object::Array(ocgs.clone()));
    let mut d = match ocp.get(b"D").ok().and_then(|o| o.as_dict().ok()) {
        Some(x) => x.clone(),
        None => Dictionary::new(),
    };
    d.set("Order", Object::Array(ocgs.clone()));
    let mut on: Vec<Object> = match d.get(b"ON").ok().and_then(|o| o.as_array().ok()) {
        Some(a) => a.clone(),
        None => vec![],
    };
    let mut off: Vec<Object> = match d.get(b"OFF").ok().and_then(|o| o.as_array().ok()) {
        Some(a) => a.clone(),
        None => vec![],
    };
    if visible {
        on.push(Object::Reference(ocg_id));
    } else {
        off.push(Object::Reference(ocg_id));
    }
    d.set("ON", Object::Array(on));
    d.set("OFF", Object::Array(off));
    ocp.set("D", Object::Dictionary(d));
    doc.catalog_mut()?.set("OCProperties", Object::Dictionary(ocp));
    Ok(())
}

/// Create an empty optional-content layer (OCG).
pub fn add_layer(doc: &mut Document, name: &str, visible: bool) -> Result<()> {
    let ocg_id = doc.add_object(dictionary! { "Type" => "OCG", "Name" => Object::string_literal(name.to_string()) });
    register_ocg(doc, ocg_id, visible)
}

/// Add a text layer marked with an OCG so it can be toggled in viewers.
pub fn add_layer_text(doc: &mut Document, page: u32, text: &str, name: &str, font_size: f32, gray: f32) -> Result<()> {
    let pages = doc.get_pages();
    let id = pages.get(&page).copied().ok_or_else(|| PdfError::msg(format!("page {page} not found")))?;
    let ocg_id = doc.add_object(dictionary! { "Type" => "OCG", "Name" => Object::string_literal(name.to_string()) });
    register_ocg(doc, ocg_id, true)?;
    let mut res = resolve_resources(doc, id).unwrap_or_default();
    let mut props = match res.get(b"Properties").ok().and_then(|o| o.as_dict().ok()) {
        Some(x) => x.clone(),
        None => Dictionary::new(),
    };
    props.set("McLyr", Object::Reference(ocg_id));
    res.set("Properties", Object::Dictionary(props));
    set_page_resources(doc, id, res);
    let [x0, y0, x1, y1] = media_box(doc, id);
    let x = x0 + (x1 - x0) * 0.15;
    let y = y0 + (y1 - y0) * 0.5;
    let chars = crate::font_embed::collect_chars(&[text]);
    let ef = crate::font_embed::embed_cjk_font(doc, &chars, None)?;
    let res_name = crate::font_embed::attach_font_to_page(doc, id, &ef)?;
    let run = crate::font_embed::TextRunSpec::plain(text, x, y, font_size, gray.clamp(0.0, 1.0));
    let inner = String::from_utf8_lossy(&crate::font_embed::build_text_ops(&res_name, &ef, &[run])).into_owned();
    let ops = format!("q\n/OC /McLyr BDC\n{inner}EMC\nQ\n");
    doc.add_page_contents(id, ops.into_bytes()).map_err(|e| PdfError::msg(e.to_string()))
}

#[cfg(test)]
mod layer_tests {
    use super::*;
    use lopdf::{dictionary, Document, Object};
    fn build() -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let cid = doc.add_object(lopdf::Stream::new(dictionary! {}, b"q Q".to_vec()));
        let pid = doc.add_object(dictionary! {"Type"=>"Page","Parent"=>Object::Reference(pages_id),"MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],"Resources"=>dictionary!{},"Contents"=>Object::Reference(cid)});
        let pages = dictionary! {"Type"=>"Pages","Kids"=>vec![Object::Reference(pid)],"Count"=>1};
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let cat = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>Object::Reference(pages_id)});
        doc.trailer.set("Root", Object::Reference(cat));
        doc
    }
    #[test]
    fn layer_text_registers_ocg() {
        let mut doc = build();
        add_layer_text(&mut doc, 1, "LAYER-TEXT", "L1", 14.0, 0.3).unwrap();
        let d = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        let ocp = d.catalog().unwrap().get(b"OCProperties").unwrap().as_dict().unwrap();
        assert!(!ocp.get(b"OCGs").unwrap().as_array().unwrap().is_empty());
        let id = *d.get_pages().get(&1).unwrap();
        let res = d.get_object(id).unwrap().as_dict().unwrap().get(b"Resources").unwrap().as_dict().unwrap();
        assert!(res.get(b"Properties").is_ok());
        let content = d.get_page_content(id);
        assert!(String::from_utf8_lossy(&content).contains("BDC"));
    }
}

// ---------------------------------------------------------------- portfolio & header/footer
/// Turn the document into a PDF Portfolio by adding a `/Collection` dictionary
/// (works with `/EmbeddedFiles` attachments to show a file browser in viewers).
pub fn enable_portfolio(doc: &mut Document, title: &str) -> Result<()> {
    let mut coll = dictionary! {
        "Type" => "Collection",
        "View" => Object::Name(b"D".to_vec()),
        "Schema" => dictionary! { "Type" => "CollectionSchema" },
        "Sort" => dictionary! { "Type" => "CollectionSort" },
    };
    if !title.trim().is_empty() {
        coll.set("Title", crate::annot_v2::make_pdf_string(title));
    }
    doc.catalog_mut()?.set("Collection", Object::Dictionary(coll));
    Ok(())
}

/// Add a header and footer (optionally with page numbers) to every page.
pub fn add_header_footer(doc: &mut Document, header: &str, footer: &str, page_numbers: bool) -> Result<()> {
    let pages: Vec<(u32, ObjectId)> = doc.get_pages().into_iter().collect();
    let total = pages.len();
    let mut char_texts: Vec<&str> = vec![header, footer, "0123456789 /"];
    let ef = {
        char_texts.push(header);
        crate::font_embed::embed_cjk_font(doc, &crate::font_embed::collect_chars(&char_texts), None)?
    };
    for (num, id) in pages {
        let [x0, y0, x1, y1] = media_box(doc, id);
        let cx = x0 + (x1 - x0) * 0.5;
        let mut runs = Vec::new();
        if !header.is_empty() {
            let hx = cx - ef.measure(header, 10.0) * 0.5;
            let mut r = crate::font_embed::TextRunSpec::plain(header, hx, y1 - 26.0, 10.0, 0.3);
            r.color = [0.3, 0.3, 0.3];
            runs.push(r);
        }
        let foot = if page_numbers {
            let base = if footer.is_empty() { String::new() } else { format!("{footer}   ") };
            format!("{base}{num} / {total}")
        } else {
            footer.to_string()
        };
        if !foot.is_empty() {
            let fx = cx - ef.measure(&foot, 9.0) * 0.5;
            let mut r = crate::font_embed::TextRunSpec::plain(&foot, fx, y0 + 20.0, 9.0, 0.3);
            r.color = [0.3, 0.3, 0.3];
            runs.push(r);
        }
        if !runs.is_empty() {
            crate::font_embed::append_text_runs(doc, id, &ef, &runs)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod portfolio_tests {
    use super::*;
    use lopdf::{dictionary, Document, Object};
    fn build() -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let cid = doc.add_object(lopdf::Stream::new(dictionary! {}, b"q Q".to_vec()));
        let pid = doc.add_object(dictionary! {"Type"=>"Page","Parent"=>Object::Reference(pages_id),"MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],"Resources"=>dictionary!{},"Contents"=>Object::Reference(cid)});
        let pages = dictionary! {"Type"=>"Pages","Kids"=>vec![Object::Reference(pid)],"Count"=>1};
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let cat = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>Object::Reference(pages_id)});
        doc.trailer.set("Root", Object::Reference(cat));
        doc
    }
    #[test]
    fn portfolio_and_headerfooter() {
        let mut doc = build();
        enable_portfolio(&mut doc, "Docs").unwrap();
        add_header_footer(&mut doc, "My Header", "My Footer", true).unwrap();
        let d = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        assert!(d.catalog().unwrap().get(b"Collection").is_ok());
        let id = *d.get_pages().get(&1).unwrap();
        let extracted = crate::extract_text(&d)[0].clone();
        assert!(extracted.contains("My Header"), "extracted: {extracted}");
        assert!(extracted.contains("1 / 1"), "extracted: {extracted}");
    }
}

// ---------------------------------------------------------------- content editing
/// Cover a rectangle with a solid fill (white by default) — "white-out".
pub fn whiteout(doc: &mut Document, page: u32, rect: [f32; 4], gray: f32) -> Result<()> {
    let id = doc.get_pages().get(&page).copied().ok_or_else(|| PdfError::msg(format!("page {page} not found")))?;
    let [x, y, w, h] = rect;
    let g = gray.clamp(0.0, 1.0);
    let ops = format!("q\n{g} {g} {g} rg\n{x} {y} {w} {h} re f\nQ\n");
    append_content(doc, id, ops.into_bytes(), false, None)
}

/// Insert text onto a page at (x,y) baseline (content-level, burned).
pub fn add_text_content(doc: &mut Document, page: u32, x: f32, y: f32, text: &str, font_size: f32, gray: f32) -> Result<()> {
    let id = doc.get_pages().get(&page).copied().ok_or_else(|| PdfError::msg(format!("page {page} not found")))?;
    if text.is_empty() {
        return Ok(());
    }
    let chars = crate::font_embed::collect_chars(&[text]);
    let ef = crate::font_embed::embed_cjk_font(doc, &chars, None)?;
    let mut r = crate::font_embed::TextRunSpec::plain(text, x, y, font_size, gray.clamp(0.0, 1.0));
    r.color = [gray.clamp(0.0, 1.0); 3];
    crate::font_embed::append_text_runs(doc, id, &ef, &[r]).map(|_| ())
}

/// Cover a rectangular region and write replacement text inside it ("edit text").
pub fn edit_text(doc: &mut Document, page: u32, rect: [f32; 4], text: &str, font_size: f32, gray: f32) -> Result<()> {
    let id = doc.get_pages().get(&page).copied().ok_or_else(|| PdfError::msg(format!("page {page} not found")))?;
    let [x, y, w, h] = rect;
    let size = if font_size > 0.0 { font_size } else { (h * 0.6).max(6.0) };
    let ty = y + (h - size) * 0.5 + size * 0.2;
    let cover = format!("q\n1 1 1 rg\n{x} {y} {w} {h} re f\nQ\n");
    doc.add_page_contents(id, cover.into_bytes()).map_err(|e| PdfError::msg(e.to_string()))?;
    if text.is_empty() {
        return Ok(());
    }
    let chars = crate::font_embed::collect_chars(&[text]);
    let ef = crate::font_embed::embed_cjk_font(doc, &chars, None)?;
    let g = gray.clamp(0.0, 1.0);
    let mut r = crate::font_embed::TextRunSpec::plain(text, x + 2.0, ty, size, g);
    r.color = [g, g, g];
    crate::font_embed::append_text_runs(doc, id, &ef, &[r]).map(|_| ())
}

// ---------------------------------------------------------------- PDF/A check
#[derive(Debug, Clone, Serialize)]
pub struct PdfaReport {
    pub has_xmp: bool,
    pub has_output_intent: bool,
    pub encrypted: bool,
    pub pdfa_part: Option<i64>,
    pub issues: Vec<String>,
    pub ok: bool,
    pub conformance: Option<String>,
    pub icc_stream_ok: bool,
    pub unembedded_font_count: usize,
    pub unembedded_font_names: Vec<String>,
    pub is_certified: bool,
}

/// Self-check whether the document has the basic PDF/A identification pieces.
pub fn pdfa_check(doc: &Document) -> PdfaReport {
    let cat = doc.catalog().ok();
    let has_xmp = cat.map(|c| c.get(b"Metadata").is_ok()).unwrap_or(false);
    let has_oi = cat.map(|c| c.get(b"OutputIntents").is_ok()).unwrap_or(false);
    let encrypted = doc.is_encrypted();
    let mut pdfa_part = None;
    let mut conformance = None;
    if let Some(c) = cat {
        if let Ok(mobj) = c.get(b"Metadata") {
            let mref = mobj.as_reference().ok();
            if let Some(mid) = mref {
                if let Ok(s) = doc.get_object(mid).and_then(|o| o.as_stream()) {
                    let txt = String::from_utf8_lossy(&s.content);
                    if txt.contains("<pdfaid:part>2</pdfaid:part>") || txt.contains("pdfaid:part") {
                        pdfa_part = Some(2);
                    }
                    if txt.contains("<pdfaid:conformance>B</pdfaid:conformance>") || txt.contains("conformance>B<") {
                        conformance = Some("B".to_string());
                    }
                }
            }
        }
    }
    // Check real ICC DestOutputProfile stream inside OutputIntents.
    let mut icc_stream_ok = false;
    if let Some(c) = cat {
        if let Ok(ois) = c.get(b"OutputIntents") {
            let oi_arr = match ois {
                Object::Array(a) => Some(a.clone()),
                Object::Reference(r) => doc.get_object(*r).ok().and_then(|o| o.as_array().ok()).cloned(),
                _ => None,
            };
            if let Some(arr) = oi_arr {
                for item in arr {
                    let oid = item.as_reference().ok();
                    let d = oid.and_then(|id| doc.get_object(id).ok()).and_then(|o| o.as_dict().ok()).cloned();
                    if let Some(d) = d {
                        if let Ok(dp) = d.get(b"DestOutputProfile") {
                            let dp_res = dp.as_reference().ok()
                                .and_then(|r| doc.get_object(r).ok())
                                .or_else(|| Some(dp));
                            if let Some(st) = dp_res.and_then(|o| o.as_stream().ok()) {
                                if st.content.len() > 128 { icc_stream_ok = true; }
                            }
                        }
                    }
                }
            }
        }
    }
    let fs = crate::pdfa::font_embedding_summary(doc);
    let mut issues = Vec::new();
    if !has_xmp { issues.push("缺少 XMP 元数据(/Metadata)".into()); }
    if !has_oi { issues.push("缺少 OutputIntent".into()); }
    else if !icc_stream_ok { issues.push("OutputIntent 缺少真实 /DestOutputProfile ICC 色彩配置文件".into()); }
    if encrypted { issues.push("文档已加密（PDF/A 不允许加密）".into()); }
    if pdfa_part.is_none() { issues.push("XMP 未标注 pdfaid:part".into()); }
    if !fs.unembedded_names.is_empty() {
        issues.push(format!("字体未全部嵌入（{} 个：{}；规则自检不伪造字体认证）", fs.unembedded_names.len(), fs.unembedded_names.iter().take(5).cloned().collect::<Vec<_>>().join("、")));
    }
    let ok = !encrypted && has_xmp && has_oi && pdfa_part.is_some() && icc_stream_ok && conformance.is_some();
    PdfaReport {
        has_xmp, has_output_intent: has_oi, encrypted, pdfa_part, issues, ok,
        conformance, icc_stream_ok, unembedded_font_count: fs.unembedded_names.len(),
        unembedded_font_names: fs.unembedded_names, is_certified: false,
    }
}

#[cfg(test)]
mod editing_tests {
    use super::*;
    use lopdf::{dictionary, Document, Object};
    fn build() -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let cid = doc.add_object(lopdf::Stream::new(dictionary! {}, b"BT /F1 12 Tf 72 700 Td (ORIGINAL) Tj ET".to_vec()));
        let fid = doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica"});
        let pid = doc.add_object(dictionary! {"Type"=>"Page","Parent"=>Object::Reference(pages_id),"MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],"Resources"=>dictionary!{"Font"=>dictionary!{"F1"=>Object::Reference(fid)}},"Contents"=>Object::Reference(cid)});
        let pages = dictionary! {"Type"=>"Pages","Kids"=>vec![Object::Reference(pid)],"Count"=>1};
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let cat = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>Object::Reference(pages_id)});
        doc.trailer.set("Root", Object::Reference(cat));
        doc
    }
    #[test]
    fn edit_text_inserts_and_whiteout() {
        let mut doc = build();
        edit_text(&mut doc, 1, [60.0, 690.0, 200.0, 24.0], "REPLACED", 12.0, 0.0).unwrap();
        add_text_content(&mut doc, 1, 72.0, 600.0, "ADDED-LINE", 12.0, 0.0).unwrap();
        whiteout(&mut doc, 1, [300.0, 300.0, 50.0, 20.0], 1.0).unwrap();
        let d = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        let text = crate::extract_text(&d)[0].to_string();
        assert!(text.contains("REPLACED"));
        assert!(text.contains("ADDED-LINE"));
    }
    #[test]
    fn pdfa_check_after_prep() {
        let mut doc = build();
        prep_pdfa(&mut doc, "T").unwrap();
        let r = pdfa_check(&doc);
        assert!(r.has_xmp && r.has_output_intent && !r.encrypted);
        assert!(r.ok);
    }
}

#[cfg(test)]
mod pro4_tests {
    use super::*;
    use lopdf::{dictionary, Document, Object};

    fn build_text(text: &str) -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let cid = doc.add_object(lopdf::Stream::new(dictionary! {}, format!("BT /F1 12 Tf 72 700 Td ({text}) Tj ET").into_bytes()));
        let pid = doc.add_object(dictionary! {"Type"=>"Page","Parent"=>Object::Reference(pages_id),"MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],"Resources"=>dictionary!{},"Contents"=>Object::Reference(cid)});
        let pages = dictionary! {"Type"=>"Pages","Kids"=>vec![Object::Reference(pid)],"Count"=>1};
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let cat = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>Object::Reference(pages_id)});
        doc.trailer.set("Root", Object::Reference(cat));
        doc
    }
    fn reload(doc: &Document) -> Document {
        Document::load_mem(&crate::save_to_bytes(doc).unwrap()).unwrap()
    }

    #[test]
    fn attachment_embeds() {
        let mut doc = build_text("Body");
        add_attachment(&mut doc, "readme.txt", b"hello attachment".to_vec()).unwrap();
        let d = reload(&doc);
        let names = d.catalog().unwrap().get(b"Names").unwrap().as_dict().unwrap();
        let ef = names.get(b"EmbeddedFiles").unwrap().as_dict().unwrap();
        let arr = ef.get(b"Names").unwrap().as_array().unwrap();
        assert_eq!(arr.len(), 2);
    }

    #[test]
    fn compare_detects_changes() {
        let a = build_text("AAA");
        let b = build_text("BBB");
        let r = compare_docs(&a, &b);
        assert!(!r.identical);
        assert!(r.diffs[0].removed.iter().any(|x| x.contains("AAA")));
        assert!(r.diffs[0].added.iter().any(|x| x.contains("BBB")));
        let same = compare_docs(&a, &a);
        assert!(same.identical);
    }

    #[test]
    fn create_form_fields() {
        let mut doc = build_text("Form body");
        add_form_field(&mut doc, 1, "full_name", "text", [72.0, 680.0, 200.0, 24.0], "Alice").unwrap();
        add_form_field(&mut doc, 1, "agree", "checkbox", [72.0, 640.0, 16.0, 16.0], "1").unwrap();
        let d = reload(&doc);
        let acro_ref = d.catalog().unwrap().get(b"AcroForm").unwrap().as_reference().unwrap();
        let acro = d.get_object(acro_ref).unwrap().as_dict().unwrap();
        let fields = acro.get(b"Fields").unwrap().as_array().unwrap();
        assert_eq!(fields.len(), 2);
        let id = *d.get_pages().get(&1).unwrap();
        let annots = d.get_object(id).unwrap().as_dict().unwrap().get(b"Annots").unwrap().as_array().unwrap();
        assert_eq!(annots.len(), 2);
        // text field carries appearance
        let txt = d.get_object(fields[0].as_reference().unwrap()).unwrap().as_dict().unwrap();
        assert!(txt.get(b"AP").is_ok());
        assert!(txt.get(b"V").is_ok());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Document, Object};

    fn build(pages: usize) -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let mut kids = Vec::new();
        for i in 0..pages {
            let font = doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica"});
            let content = format!("BT /F1 12 Tf 72 700 Td (P{i}) Tj ET");
            let cid = doc.add_object(lopdf::Stream::new(dictionary!{}, content.into_bytes()));
            let pid = doc.add_object(dictionary! {
                "Type"=>"Page","Parent"=>Object::Reference(pages_id),
                "MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],
                "Resources"=>dictionary!{"Font"=>dictionary!{"F1"=>Object::Reference(font)}},
                "Contents"=>Object::Reference(cid),
            });
            kids.push(Object::Reference(pid));
        }
        let pages = dictionary!{"Type"=>"Pages","Kids"=>kids,"Count"=>pages as i64};
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let cat = doc.add_object(dictionary!{"Type"=>"Catalog","Pages"=>Object::Reference(pages_id)});
        doc.trailer.set("Root", Object::Reference(cat));
        doc
    }

    fn reload(doc: &Document) -> Document {
        Document::load_mem(&crate::save_to_bytes(doc).unwrap()).unwrap()
    }

    #[test]
    fn watermark_reloads() {
        let mut doc = build(2);
        watermark(&mut doc, "CONFIDENTIAL", 0.2, 48.0, 0.5).unwrap();
        assert_eq!(reload(&doc).get_pages().len(), 2);
    }

    #[test]
    fn crop_sets_cropbox() {
        let mut doc = build(1);
        crop_pages(&mut doc, &[1], 10.0, 10.0, 10.0, 10.0).unwrap();
        let d = reload(&doc);
        let id = *d.get_pages().get(&1).unwrap();
        let cb = d.get_object(id).unwrap().as_dict().unwrap().get(b"CropBox").unwrap().as_array().unwrap();
        assert_eq!(cb[0].as_float().unwrap(), 10.0);
    }

    #[test]
    fn optimize_reloads() {
        let mut doc = build(2);
        optimize(&mut doc).unwrap();
        assert_eq!(reload(&doc).get_pages().len(), 2);
    }

    #[test]
    fn insert_brings_pages_together() {
        let base = build(2);
        let other = build(3);
        let out = insert_pages(base, other, 1).unwrap();
        assert_eq!(out.get_pages().len(), 5);
    }

    #[test]
    fn split_yields_ranges() {
        let doc = build(5);
        let parts = split(&doc, &[(1, 2), (3, 5)]).unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(Document::load_mem(&parts[0]).unwrap().get_pages().len(), 2);
        assert_eq!(Document::load_mem(&parts[1]).unwrap().get_pages().len(), 3);
    }

    #[test]
    fn redact_reloads() {
        let mut doc = build(1);
        redact(&mut doc, 1, &[[50.0, 500.0, 200.0, 40.0]]).unwrap();
        assert_eq!(reload(&doc).get_pages().len(), 1);
    }

    #[test]
    fn xmp_and_outline_attach() {
        let mut doc = build(2);
        set_xmp(&mut doc, "Title", "Me", "Sub", "kw").unwrap();
        add_outline(&mut doc, &[("One".into(), 1), ("Two".into(), 2)]).unwrap();
        let d = reload(&doc);
        let cat = d.catalog().unwrap();
        assert!(cat.get(b"Metadata").is_ok());
        assert!(cat.get(b"Outlines").is_ok());
    }
}

#[cfg(test)]
mod cjk_pro_tests {
    use super::*;

    fn build_blank() -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let cid = doc.add_object(lopdf::Stream::new(dictionary! {}, b"q Q".to_vec()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => dictionary! {},
            "Contents" => Object::Reference(cid),
        });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::from(pid)], "Count" => 1 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) });
        doc.trailer.set("Root", cat);
        doc
    }

    #[test]
    fn chinese_watermark_and_header_footer_and_text_extract_exact() {
        let mut doc = build_blank();
        watermark(&mut doc, "机密文件", 0.2, 40.0, 0.5).unwrap();
        add_header_footer(&mut doc, "中文页眉标题", "内部页脚", true).unwrap();
        add_text_content(&mut doc, 1, 72.0, 500.0, "正文插入中文 ABC", 14.0, 0.0).unwrap();
        edit_text(&mut doc, 1, [60.0, 400.0, 200.0, 24.0], "覆盖中文文字", 12.0, 0.0).unwrap();
        add_ocr_text_layer(&mut doc, 1, &[("识别中文词".into(), 72.0, 350.0, 60.0, 12.0)]).unwrap();
        let d = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        let t = crate::extract_text(&d)[0].clone();
        for part in ["机密文件", "中文页眉标题", "内部页脚", "正文插入中文 ABC", "覆盖中文文字", "识别中文词"] {
            assert!(t.contains(part), "missing {part} in extracted: {t}");
        }
        assert!(!t.contains('?'), "no ASCII question-mark replacement: {t}");
    }

    #[test]
    fn invisible_ocr_layer_extracts_text_but_renders_invisible_mode() {
        let mut doc = build_blank();
        add_ocr_text_layer(&mut doc, 1, &[("隐形中文".into(), 50.0, 200.0, 48.0, 12.0)]).unwrap();
        let content = String::from_utf8_lossy(&doc.get_page_content(doc.get_pages()[&1])).into_owned();
        assert!(content.contains("3 Tr"));
        assert!(crate::extract_text(&doc)[0].contains("隐形中文"));
    }
}

#[cfg(test)]
mod replace_pages_tests {
    use lopdf::dictionary;
    fn make_doc(labels: &[&str]) -> lopdf::Document {
        let mut doc = lopdf::Document::with_version("1.7");
        let mut pages = Vec::new();
        for label in labels {
            let content = format!("BT /F1 12 Tf 72 720 Td ({label}) Tj ET").into_bytes();
            let stream_id = doc.add_object(lopdf::Stream::new(lopdf::Dictionary::new(), content));
            let font_id = doc.add_object(lopdf::dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
            let res = lopdf::dictionary! { "Font" => lopdf::dictionary! { "F1" => lopdf::Object::Reference(font_id) } };
            let page_id = doc.add_object(lopdf::dictionary! {
                "Type" => "Page",
                "Contents" => lopdf::Object::Reference(stream_id),
                "MediaBox" => lopdf::Object::Array(vec![0.into(), 0.into(), 595.into(), 842.into()]),
                "Resources" => res,
            });
            pages.push(page_id);
        }
        let kids: Vec<lopdf::Object> = pages.iter().map(|id| lopdf::Object::Reference(*id)).collect();
        let pages_id = doc.add_object(lopdf::dictionary! {
            "Type" => "Pages", "Count" => pages.len() as i64, "Kids" => lopdf::Object::Array(kids)
        });
        for pid in &pages {
            if let Ok(lopdf::Object::Dictionary(d)) = doc.get_object_mut(*pid) {
                d.set("Parent", lopdf::Object::Reference(pages_id));
            }
        }
        let cat = doc.add_object(lopdf::dictionary! { "Type" => "Catalog", "Pages" => lopdf::Object::Reference(pages_id) });
        doc.trailer.set("Root", lopdf::Object::Reference(cat));
        doc.renumber_objects();
        doc
    }

    #[test]
    fn replace_pages_swaps_range_with_source_slice() {
        let base = make_doc(&["BASE1", "BASE2", "BASE3", "BASE4", "BASE5"]);
        let other = make_doc(&["OTHER1", "OTHER2", "OTHER3", "OTHER4"]);
        let out = super::replace_pages(base, other, 2, 3, 2).expect("replace_pages ok");
        assert_eq!(out.get_pages().len(), 5);
        let mut seen = Vec::new();
        let map = out.get_pages();
        for n in 1..=5u32 {
            let id = map[&n];
            let bytes = out.get_page_content(id);
            seen.push(String::from_utf8_lossy(&bytes).into_owned());
        }
        assert!(seen[0].contains("BASE1"), "{seen:?}");
        assert!(seen[1].contains("OTHER2"), "{seen:?}");
        assert!(seen[2].contains("OTHER3"), "{seen:?}");
        assert!(seen[3].contains("BASE4"), "{seen:?}");
        assert!(seen[4].contains("BASE5"), "{seen:?}");
    }

    #[test]
    fn replace_pages_rejects_source_overrun_and_bad_range() {
        let b1 = make_doc(&["B1", "B2", "B3"]);
        let o1 = make_doc(&["O1", "O2"]);
        assert!(super::replace_pages(b1, o1, 1, 2, 2).is_err());
        let b2 = make_doc(&["B1", "B2", "B3"]);
        let o2 = make_doc(&["O1", "O2"]);
        assert!(super::replace_pages(b2, o2, 0, 2, 1).is_err());
        let b3 = make_doc(&["B1", "B2", "B3"]);
        let o3 = make_doc(&["O1", "O2"]);
        assert!(super::replace_pages(b3, o3, 2, 5, 1).is_err());
    }
}

#[cfg(test)]
mod image_stamp_tests {
    #[test]
    fn image_stamps_preserve_indirect_xobject_dict_and_unique_names() {
        use lopdf::{dictionary, Object, Stream};
        let mut doc = lopdf::Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        // Pre-existing indirect XObject dict containing an image Form placeholder
        let existing_id = doc.add_object(Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 10.into(), 10.into()] }, b"q Q".to_vec()));
        let xo_id = doc.add_object(dictionary! { "ExistingForm" => Object::Reference(existing_id) });
        let contents_id = doc.add_object(Stream::new(dictionary! {}, b"q Q".to_vec()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 600.into(), 800.into()], "Contents" => Object::Reference(contents_id),
            "Resources" => dictionary! { "XObject" => Object::Reference(xo_id) },
        });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::Reference(pid)], "Count" => 1 }));
        let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) });
        doc.trailer.set("Root", Object::Reference(cat_id));

        let mut png_buf = std::io::Cursor::new(Vec::new());
        let img = image::RgbImage::from_pixel(4, 4, image::Rgb([255, 0, 0]));
        image::DynamicImage::ImageRgb8(img).write_to(&mut png_buf, image::ImageFormat::Png).unwrap();
        let png = png_buf.into_inner();

        crate::pro::add_image_stamp(&mut doc, 1, png.clone(), [10.0, 10.0, 50.0, 50.0]).unwrap();
        crate::pro::add_image_stamp(&mut doc, 1, png, [100.0, 100.0, 50.0, 50.0]).unwrap();

        let pd = doc.get_object(pid).unwrap().as_dict().unwrap();
        let res = pd.get(b"Resources").unwrap().as_dict().unwrap();
        let xo = res.get(b"XObject").unwrap().as_dict().unwrap();
        assert!(xo.get(b"ExistingForm").is_ok(), "pre-existing indirect XObject entry lost");
        assert!(xo.get(b"ImStamp").is_ok() && xo.get(b"ImStamp2").is_ok(), "stamps must get distinct names");
        assert_ne!(xo.get(b"ImStamp").unwrap().as_reference().unwrap(), xo.get(b"ImStamp2").unwrap().as_reference().unwrap());
    }
}
