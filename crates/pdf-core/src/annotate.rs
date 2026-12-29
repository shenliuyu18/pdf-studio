//! Burn vector annotations into PDF page content streams.
//!
//! The frontend converts screen coordinates into **PDF user-space points**
//! (origin bottom-left) before sending them here, so this module works purely
//! in page coordinates.

use crate::{PdfError, Result};
use lopdf::{dictionary, Document, Object};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AnnKind {
    Rect,
    Highlight,
    Ellipse,
    Line,
    Ink,
    Text,
}

/// A single annotation. Geometry is in PDF points, origin bottom-left.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Annotation {
    /// 1-based page number.
    pub page: u32,
    pub kind: AnnKind,
    /// RGB in 0.0..=1.0.
    #[serde(default = "default_color")]
    pub color: [f32; 3],
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    #[serde(default = "default_width")]
    pub line_width: f32,
    /// [x, y, w, h] for Rect / Highlight / Ellipse.
    #[serde(default)]
    pub rect: Option<[f32; 4]>,
    /// [x1, y1, x2, y2] for Line.
    #[serde(default)]
    pub line: Option<[f32; 4]>,
    /// Freehand path points for Ink.
    #[serde(default)]
    pub points: Option<Vec<[f32; 2]>>,
    /// Text content + anchor [x, y] (bottom-left baseline) for Text notes.
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub pos: Option<[f32; 2]>,
    #[serde(default = "default_font")]
    pub font_size: f32,
}

fn default_color() -> [f32; 3] {
    [1.0, 0.85, 0.0]
}
fn default_opacity() -> f32 {
    0.35
}
fn default_width() -> f32 {
    1.5
}
fn default_font() -> f32 {
    12.0
}

/// Apply a batch of annotations to the document (in place).
pub fn apply_annotations(doc: &mut Document, annots: &[Annotation]) -> Result<()> {
    use std::collections::BTreeMap;

    // group by page
    let mut by_page: BTreeMap<u32, Vec<&Annotation>> = BTreeMap::new();
    for a in annots {
        by_page.entry(a.page).or_default().push(a);
    }

    let pages = doc.get_pages();
    for (page_num, page_annots) in by_page {
        let page_id = pages
            .get(&page_num)
            .copied()
            .ok_or_else(|| PdfError::msg(format!("page {page_num} not found")))?;

        // --- prepare resources (font + per-annotation alpha states) ---
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
            "Encoding" => "WinAnsiEncoding",
        });

        let mut gs_map: Vec<(usize, String, Object)> = Vec::new();
        for (i, a) in page_annots.iter().enumerate() {
            if a.opacity < 1.0 {
                let ca = a.opacity.clamp(0.0, 1.0) as f64;
                let gs_id = doc.add_object(dictionary! {
                    "Type" => "ExtGState", "ca" => ca, "CA" => ca,
                });
                gs_map.push((i, format!("GS{i}"), Object::Reference(gs_id)));
            }
        }

        // Resolve (possibly inherited) resources, clone them inline, augment.
        let mut resources = resolve_resources(doc, page_id).unwrap_or_default();
        // Font subdict
        let mut font = match resources.get(b"Font") {
            Ok(Object::Dictionary(d)) => d.clone(),
            _ => lopdf::Dictionary::new(),
        };
        font.set("F_annot", Object::Reference(font_id));
        resources.set("Font", Object::Dictionary(font));
        let t_chars = crate::font_embed::collect_chars(&page_annots.iter().filter_map(|a| {
            if matches!(a.kind, AnnKind::Text) { a.text.as_deref() } else { None }
        }).collect::<Vec<_>>());
        let cjk_font = if !t_chars.is_empty() {
            crate::font_embed::embed_cjk_font(doc, &t_chars, None).ok().map(|ef| {
                let mut f2 = match resources.get(b"Font") {
                    Ok(Object::Dictionary(d)) => d.clone(),
                    _ => lopdf::Dictionary::new(),
                };
                f2.set("F_annot_cjk", Object::Reference(ef.font_ref));
                resources.set("Font", Object::Dictionary(f2));
                ef
            })
        } else { None };
        // ExtGState subdict
        if !gs_map.is_empty() {
            let mut gs = match resources.get(b"ExtGState") {
                Ok(Object::Dictionary(d)) => d.clone(),
                _ => lopdf::Dictionary::new(),
            };
            for (_i, name, obj) in &gs_map {
                gs.set(name.as_str(), obj.clone());
            }
            resources.set("ExtGState", Object::Dictionary(gs));
        }

        // --- build content stream ---
        let mut ops = String::new();
        for (i, a) in page_annots.iter().enumerate() {
            let [r, g, b] = a.color;
            let gs_ref = gs_map.iter().find(|(idx, _, _)| *idx == i).map(|(_, n, _)| n.clone());
            match a.kind {
                AnnKind::Rect => {
                    if let Some([x, y, w, h]) = a.rect {
                        ops.push_str("q\n");
                        if let Some(name) = &gs_ref {
                            ops.push_str(&format!("/{name} gs\n"));
                        }
                        ops.push_str(&format!("{r} {g} {b} RG\n{} w\n", a.line_width));
                        ops.push_str(&format!("{x} {y} {w} {h} re\nS\nQ\n"));
                    }
                }
                AnnKind::Highlight => {
                    if let Some([x, y, w, h]) = a.rect {
                        ops.push_str("q\n");
                        if let Some(name) = &gs_ref {
                            ops.push_str(&format!("/{name} gs\n"));
                        }
                        ops.push_str(&format!("{r} {g} {b} rg\n{x} {y} {w} {h} re\nf\nQ\n"));
                    }
                }
                AnnKind::Ellipse => {
                    if let Some([x, y, w, h]) = a.rect {
                        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
                        let (rx, ry) = (w / 2.0, h / 2.0);
                        let k = 0.5523_f32;
                        ops.push_str("q\n");
                        if let Some(name) = &gs_ref {
                            ops.push_str(&format!("/{name} gs\n"));
                        }
                        ops.push_str(&format!("{r} {g} {b} RG\n{} w\n", a.line_width));
                        ops.push_str(&format!(
                            "{:.3} {:.3} m\n{:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c\n{:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c\n{:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c\n{:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c\nS\nQ\n",
                            cx + rx, cy,
                            cx + rx, cy + k * ry, cx + k * rx, cy + ry, cx, cy + ry,
                            cx - k * rx, cy + ry, cx - rx, cy + k * ry, cx - rx, cy,
                            cx - rx, cy - k * ry, cx - k * rx, cy - ry, cx, cy - ry,
                            cx + k * rx, cy - ry, cx + rx, cy - k * ry, cx + rx, cy,
                        ));
                    }
                }
                AnnKind::Line => {
                    if let Some([x1, y1, x2, y2]) = a.line {
                        ops.push_str("q\n");
                        if let Some(name) = &gs_ref {
                            ops.push_str(&format!("/{name} gs\n"));
                        }
                        ops.push_str(&format!(
                            "{r} {g} {b} RG\n{} w\n{x1} {y1} m {x2} {y2} l S\nQ\n",
                            a.line_width
                        ));
                    }
                }
                AnnKind::Ink => {
                    if let Some(pts) = &a.points {
                        if pts.len() >= 2 {
                            ops.push_str("q\n");
                            if let Some(name) = &gs_ref {
                                ops.push_str(&format!("/{name} gs\n"));
                            }
                            ops.push_str(&format!(
                                "{r} {g} {b} RG\n{} w\n1 J 1 j\n",
                                a.line_width
                            ));
                            ops.push_str(&format!("{} {} m\n", pts[0][0], pts[0][1]));
                            for p in &pts[1..] {
                                ops.push_str(&format!("{} {} l\n", p[0], p[1]));
                            }
                            ops.push_str("S\nQ\n");
                        }
                    }
                }
                AnnKind::Text => {
                    if let (Some(text), Some([x, y]), Some(ef)) = (&a.text, a.pos, &cjk_font) {
                        let mut spec = crate::font_embed::TextRunSpec::plain(text, x, y, a.font_size, 0.0);
                        spec.color = [r, g, b];
                        spec.gs = gs_ref.clone();
                        ops.push_str(&String::from_utf8_lossy(&crate::font_embed::build_text_ops("F_annot_cjk", ef, &[spec])));
                    }
                }
            }
        }

        if ops.is_empty() {
            continue;
        }

        // write resources back onto the page
        if let Ok(Object::Dictionary(dict)) = doc.get_object_mut(page_id) {
            dict.set("Resources", Object::Dictionary(resources));
        }

        // append a new content stream (handles Contents being a stream or array)
        doc.add_page_contents(page_id, ops.into_bytes())?;
    }
    Ok(())
}

fn resolve_resources(doc: &Document, page_id: lopdf::ObjectId) -> Option<lopdf::Dictionary> {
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

#[allow(dead_code)]
fn escape_pdf_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 128 => out.push(c),
            _ => out.push('?'),
        }
    }
    out
}

/// Add annotations as standard PDF annotation objects (`/Annots`) with
/// appearance streams, so they remain editable in other viewers (not flattened).
pub fn apply_as_annots(doc: &mut Document, annots: &[Annotation]) -> Result<()> {
    let pages = doc.get_pages();
    for a in annots {
        let page_id = pages
            .get(&a.page)
            .copied()
            .ok_or_else(|| crate::PdfError::msg(format!("page {} not found", a.page)))?;
        let [r, g, b] = a.color;
        let wd = a.line_width.max(0.1);
        let mut d: lopdf::Dictionary;
        match a.kind {
            AnnKind::Rect => {
                let [x, y, w, h] = a.rect.unwrap_or([0.0; 4]);
                let rect = [x, y, x + w, y + h];
                let content = format!("q\n{r} {g} {b} RG\n{wd} w\n{x} {y} {w} {h} re\nS\nQ\n");
                let ap = form_xobject(doc, rect, content, false);
                d = base_annot(page_id, "Square", rect, a);
                d.set("AP", dictionary! { "N" => Object::Reference(ap) });
            }
            AnnKind::Highlight => {
                let [x, y, w, h] = a.rect.unwrap_or([0.0; 4]);
                let rect = [x, y, x + w, y + h];
                let content = format!("q\n{r} {g} {b} rg\n{x} {y} {w} {h} re\nf\nQ\n");
                let ap = form_xobject(doc, rect, content, false);
                d = base_annot(page_id, "Highlight", rect, a);
                d.set("AP", dictionary! { "N" => Object::Reference(ap) });
                d.set(
                    "QuadPoints",
                    vec![
                        Object::Real(x as f64),
                        Object::Real((y + h) as f64),
                        Object::Real((x + w) as f64),
                        Object::Real((y + h) as f64),
                        Object::Real((x + w) as f64),
                        Object::Real(y as f64),
                        Object::Real(x as f64),
                        Object::Real(y as f64),
                    ],
                );
            }
            AnnKind::Ellipse => {
                let [x, y, w, h] = a.rect.unwrap_or([0.0; 4]);
                let rect = [x, y, x + w, y + h];
                let (cx, cy) = (x + w / 2.0, y + h / 2.0);
                let (rx, ry) = (w / 2.0, h / 2.0);
                let k = 0.5523_f32;
                let content = format!(
                    "q\n{r} {g} {b} RG\n{wd} w\n{cxr} {cy} m\n{cxr} {cy2r} {cx2r} {cyr} {cx} {cyr} c\n{cxl} {cyr} {cxl2} {cy2r} {cxl} {cy} c\n{cxl} {cyl} {cxl2} {cyl2} {cx} {cyl} c\n{cxr} {cyl} {cxr} {cyl2} {cxr} {cy} c\nS\nQ\n",
                    cxr = cx + rx, cy = cy, cy2r = cy + k * ry, cx2r = cx + k * rx, cyr = cy + ry,
                    cxl = cx - rx, cxl2 = cx - k * rx, cyl = cy - ry, cyl2 = cy - k * ry,
                );
                let ap = form_xobject(doc, rect, content, false);
                d = base_annot(page_id, "Square", rect, a);
                d.set("AP", dictionary! { "N" => Object::Reference(ap) });
            }
            AnnKind::Line => {
                let [x1, y1, x2, y2] = a.line.unwrap_or([0.0, 0.0, 0.0, 0.0]);
                let rect = [x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2)];
                let content = format!("q\n{r} {g} {b} RG\n{wd} w\n{x1} {y1} m {x2} {y2} l S\nQ\n");
                let ap = form_xobject(doc, rect, content, false);
                d = base_annot(page_id, "Line", rect, a);
                d.set("AP", dictionary! { "N" => Object::Reference(ap) });
                d.set(
                    "L",
                    vec![
                        Object::Real(x1 as f64),
                        Object::Real(y1 as f64),
                        Object::Real(x2 as f64),
                        Object::Real(y2 as f64),
                    ],
                );
            }
            AnnKind::Ink => {
                let pts = a.points.clone().unwrap_or_default();
                if pts.len() < 2 {
                    continue;
                }
                let (mut mnx, mut mny, mut mxx, mut mxy) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
                for p in &pts {
                    mnx = mnx.min(p[0]);
                    mny = mny.min(p[1]);
                    mxx = mxx.max(p[0]);
                    mxy = mxy.max(p[1]);
                }
                let mut path = format!("q\n{r} {g} {b} RG\n{wd} w\n1 J 1 j\n");
                path.push_str(&format!("{} {} m\n", pts[0][0], pts[0][1]));
                for p in &pts[1..] {
                    path.push_str(&format!("{} {} l\n", p[0], p[1]));
                }
                path.push_str("S\nQ\n");
                let rect = [mnx, mny, mxx, mxy];
                let ap = form_xobject(doc, rect, path, false);
                d = base_annot(page_id, "Ink", rect, a);
                d.set("AP", dictionary! { "N" => Object::Reference(ap) });
                let mut flat: Vec<Object> = Vec::new();
                for p in &pts {
                    flat.push(Object::Real(p[0] as f64));
                    flat.push(Object::Real(p[1] as f64));
                }
                d.set("InkList", vec![Object::Array(flat)]);
            }
            AnnKind::Text => {
                let text = a.text.clone().unwrap_or_default();
                let [x, y] = a.pos.unwrap_or([0.0, 0.0]);
                let size = a.font_size.max(1.0);
                let chars = crate::font_embed::collect_chars(&[text.as_str()]);
                let ef = crate::font_embed::embed_cjk_font(doc, &chars, None)?;
                let w_text = ef.measure(&text, size).max(4.0);
                let w_ap = w_text + 4.0;
                let h_ap = size * 1.4;
                let ap_rect_local = [0.0, 0.0, w_ap, h_ap];
                let rect = [x, y, x + w_ap, y + h_ap];
                let mut spec = crate::font_embed::TextRunSpec::plain(&text, 2.0, size * 0.3, size, 0.0);
                spec.color = [r, g, b];
                let content = crate::font_embed::build_text_ops("F_cjk", &ef, &[spec]);
                let mut ap_res = lopdf::Dictionary::new();
                ap_res.set("Font", dictionary! { "F_cjk" => Object::Reference(ef.font_ref) });
                let ap_dict = dictionary! {
                    "Type" => "XObject",
                    "Subtype" => "Form",
                    "BBox" => rect_array(ap_rect_local),
                    "Resources" => Object::Dictionary(ap_res),
                };
                let mut ap_stream = lopdf::Stream::new(ap_dict, content);
                ap_stream.compress().ok();
                let ap = doc.add_object(lopdf::Object::Stream(ap_stream));
                d = base_annot(page_id, "FreeText", rect, a);
                d.set("AP", dictionary! { "N" => Object::Reference(ap) });
                d.set("Contents", Object::string_literal(text));
                d.set("DA", Object::string_literal(format!("/Helv {size} Tf {r} {g} {b} rg")));
            }
        }
        let annot_id = doc.add_object(d);
        push_annot(doc, page_id, annot_id);
    }
    Ok(())
}

fn color_array(a: &Annotation) -> Vec<Object> {
    vec![
        Object::Real(a.color[0] as f64),
        Object::Real(a.color[1] as f64),
        Object::Real(a.color[2] as f64),
    ]
}

fn rect_array([x1, y1, x2, y2]: [f32; 4]) -> Vec<Object> {
    vec![
        Object::Real(x1 as f64),
        Object::Real(y1 as f64),
        Object::Real(x2 as f64),
        Object::Real(y2 as f64),
    ]
}

fn base_annot(page_id: lopdf::ObjectId, subtype: &str, rect: [f32; 4], a: &Annotation) -> lopdf::Dictionary {
    dictionary! {
        "Type" => "Annot",
        "Subtype" => Object::Name(subtype.as_bytes().to_vec()),
        "Rect" => rect_array(rect),
        "C" => color_array(a),
        "CA" => Object::Real(a.opacity.clamp(0.0, 1.0) as f64),
        "F" => Object::Integer(4),
        "Border" => vec![Object::Integer(0), Object::Integer(0), Object::Real(a.line_width.max(0.1) as f64)],
        "P" => Object::Reference(page_id),
    }
}

fn form_xobject(doc: &mut Document, bbox: [f32; 4], content: String, need_font: bool) -> lopdf::ObjectId {
    let mut res = lopdf::Dictionary::new();
    if need_font {
        let fid = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
        });
        res.set("Font", dictionary! { "Helv" => Object::Reference(fid) });
    }
    let dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Form",
        "BBox" => rect_array(bbox),
        "Resources" => Object::Dictionary(res),
    };
    doc.add_object(lopdf::Stream::new(dict, content.into_bytes()))
}

fn push_annot(doc: &mut Document, page_id: lopdf::ObjectId, annot_id: lopdf::ObjectId) {
    let mut arr: Vec<Object> = doc.get_object(page_id).ok()
        .and_then(|o| o.as_dict().ok())
        .and_then(|d| d.get(b"Annots").ok())
        .and_then(|o| match o {
            Object::Array(a) => Some(a.clone()),
            Object::Reference(r) => doc.get_object(*r).ok().and_then(|x| x.as_array().ok()).cloned(),
            _ => None,
        })
        .unwrap_or_default();
    arr.push(Object::Reference(annot_id));
    if let Ok(Object::Dictionary(page)) = doc.get_object_mut(page_id) {
        page.set("Annots", Object::Array(arr));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Document, Object};

    fn build_doc() -> (Document, lopdf::ObjectId) {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica",
        });
        let content_id = doc.add_object(lopdf::Stream::new(dictionary! {}, b"0 0 m 100 100 l S".to_vec()));
        let page_id = doc.add_object(dictionary! {
            "Type"=>"Page","Parent"=>Object::Reference(pages_id),
            "MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],
            "Resources"=>dictionary!{ "Font"=>dictionary!{"F1"=>Object::Reference(font_id)} },
            "Contents"=>Object::Reference(content_id),
        });
        let pages = dictionary! { "Type"=>"Pages","Kids"=>vec![Object::Reference(page_id)],"Count"=>1 };
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let catalog = doc.add_object(dictionary!{"Type"=>"Catalog","Pages"=>Object::Reference(pages_id)});
        doc.trailer.set("Root", Object::Reference(catalog));
        (doc, page_id)
    }

    #[test]
    fn burns_rect_and_reloads() {
        let (mut doc, page_id) = build_doc();
        let annots = vec![Annotation {
            page: 1, kind: AnnKind::Rect, color: [1.0, 0.0, 0.0], opacity: 1.0,
            line_width: 2.0, rect: Some([10.0, 10.0, 100.0, 50.0]), line: None,
            points: None, text: None, pos: None, font_size: 12.0,
        }];
        apply_annotations(&mut doc, &annots).unwrap();
        let bytes = crate::save_to_bytes(&doc).unwrap();
        let reloaded = Document::load_mem(&bytes).unwrap();
        assert_eq!(reloaded.get_pages().len(), 1);
        // Contents should now be an array with 2 streams
        let dict = reloaded.get_object(page_id).unwrap().as_dict().unwrap();
        let contents = dict.get(b"Contents").unwrap().as_array().unwrap();
        assert_eq!(contents.len(), 2);
    }

    #[test]
    fn burns_ink_path() {
        let (mut doc, _) = build_doc();
        let annots = vec![Annotation {
            page: 1, kind: AnnKind::Ink, color: [0.0, 0.0, 1.0], opacity: 0.8,
            line_width: 1.0, rect: None, line: None,
            points: Some(vec![[1.0, 1.0], [50.0, 60.0], [90.0, 20.0]]),
            text: None, pos: None, font_size: 12.0,
        }];
        apply_annotations(&mut doc, &annots).unwrap();
        let bytes = crate::save_to_bytes(&doc).unwrap();
        Document::load_mem(&bytes).unwrap();
    }

    #[test]
    fn text_note_escapes_parens() {
        let (mut doc, _) = build_doc();
        let annots = vec![Annotation {
            page: 1, kind: AnnKind::Text, color: [0.0, 0.0, 0.0], opacity: 1.0,
            line_width: 1.0, rect: None, line: None, points: None,
            text: Some("hello (world)".into()), pos: Some([50.0, 700.0]), font_size: 14.0,
        }];
        apply_annotations(&mut doc, &annots).unwrap();
    }

    #[test]
    fn annots_objects_with_appearance() {
        let (mut doc, _page_id) = build_doc();
        let annots = vec![
            Annotation { page: 1, kind: AnnKind::Rect, color: [1.0, 0.0, 0.0], opacity: 1.0, line_width: 2.0, rect: Some([10.0, 10.0, 100.0, 50.0]), line: None, points: None, text: None, pos: None, font_size: 12.0 },
            Annotation { page: 1, kind: AnnKind::Ink, color: [0.0, 0.0, 1.0], opacity: 0.9, line_width: 1.5, rect: None, line: None, points: Some(vec![[20.0, 20.0], [60.0, 80.0]]), text: None, pos: None, font_size: 12.0 },
            Annotation { page: 1, kind: AnnKind::Text, color: [0.0, 0.0, 0.0], opacity: 1.0, line_width: 1.0, rect: None, line: None, points: None, text: Some("note".into()), pos: Some([30.0, 600.0]), font_size: 12.0 },
        ];
        apply_as_annots(&mut doc, &annots).unwrap();
        let bytes = crate::save_to_bytes(&doc).unwrap();
        let d = Document::load_mem(&bytes).unwrap();
        let id = *d.get_pages().get(&1).unwrap();
        let page = d.get_object(id).unwrap().as_dict().unwrap();
        let ann = page.get(b"Annots").unwrap().as_array().unwrap();
        assert_eq!(ann.len(), 3);
        for a in ann {
            let ad = d.get_object(a.as_reference().unwrap()).unwrap().as_dict().unwrap();
            assert!(ad.get(b"AP").is_ok(), "annotation must carry appearance stream");
            assert!(ad.get(b"Subtype").is_ok());
        }
    }
}
