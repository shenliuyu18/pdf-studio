//! Rich standard PDF annotation model (`/Annots` objects with AP appearance streams).
//!
//! Pure `lopdf` implementation: cross-platform unit-testable, stable object-id string handles
//! (`"num_gen"`), native `/QuadPoints` `/InkList` `/Vertices` `/L` `/IRT` review replies and
//! `/State` review statuses, CJK-capable appearance streams via `font_embed`.

use crate::font_embed::{self, TextRunSpec};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

fn default_color() -> [f32; 3] {
    [1.0, 0.85, 0.2]
}
fn default_opacity() -> f32 {
    0.85
}
fn default_lw() -> f32 {
    2.0
}
fn default_fs() -> f32 {
    12.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PdfAnnotItem {
    pub id: String,
    pub page: u32,
    pub subtype: String,
    pub pdf_subtype: String,
    pub rect: [f32; 4],
    #[serde(default = "default_color")]
    pub color: [f32; 3],
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    #[serde(default = "default_lw")]
    pub line_width: f32,
    #[serde(default)]
    pub contents: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub quads: Vec<[f32; 4]>,
    #[serde(default)]
    pub quad_raw: Vec<f32>,
    #[serde(default)]
    pub points: Vec<[f32; 2]>,
    #[serde(default)]
    pub ink_paths: Vec<Vec<[f32; 2]>>,
    #[serde(default)]
    pub in_reply_to: String,
    #[serde(default)]
    pub flags: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewAnnotSpec {
    pub page: u32,
    pub kind: String,
    #[serde(default)]
    pub rect: [f32; 4],
    #[serde(default = "default_color")]
    pub color: [f32; 3],
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    #[serde(default = "default_lw")]
    pub line_width: f32,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub title: String,
    #[serde(default = "default_fs")]
    pub font_size: f32,
    #[serde(default)]
    pub points: Vec<[f32; 2]>,
    #[serde(default)]
    pub quad_raw: Vec<f32>,
    #[serde(default)]
    pub ink_paths: Vec<Vec<[f32; 2]>>,
    #[serde(default)]
    pub in_reply_to: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub angle_deg: f32,
    #[serde(default)]
    pub style: String,
}

impl Default for NewAnnotSpec {
    fn default() -> Self {
        Self {
            page: 1,
            kind: "rect".into(),
            rect: [100.0, 600.0, 100.0, 30.0],
            color: default_color(),
            opacity: default_opacity(),
            line_width: default_lw(),
            text: String::new(),
            title: String::new(),
            font_size: default_fs(),
            points: Vec::new(),
            quad_raw: Vec::new(),
            ink_paths: Vec::new(),
            in_reply_to: String::new(),
            state: String::new(),
            angle_deg: 0.0,
            style: String::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAnnotPatch {
    #[serde(default)]
    pub rect: Option<[f32; 4]>,
    #[serde(default)]
    pub color: Option<[f32; 3]>,
    #[serde(default)]
    pub opacity: Option<f32>,
    #[serde(default)]
    pub line_width: Option<f32>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub font_size: Option<f32>,
    #[serde(default)]
    pub angle_deg: Option<f32>,
}

pub(crate) fn fmt_num(v: f32) -> String {
    if !v.is_finite() {
        return "0".into();
    }
    let s = format!("{v:.3}");
    let t = s.trim_end_matches('0').trim_end_matches('.');
    if t.is_empty() || t == "-0" { "0".into() } else { t.to_string() }
}

fn obj_f(v: f32) -> Object {
    Object::Real(v as f64)
}

pub(crate) fn make_pdf_string(s: &str) -> Object {
    let mut b = vec![0xFEu8, 0xFF];
    for u in s.encode_utf16() {
        b.extend_from_slice(&u.to_be_bytes());
    }
    Object::String(b, StringFormat::Literal)
}

pub(crate) fn decode_pdf_string(o: &Object) -> String {
    let Object::String(bytes, _) = o else { return String::new() };
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let u: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&u);
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        if !s.contains('\u{fffd}') {
            return s.to_string();
        }
    }
    bytes.iter().map(|&b| b as char).collect()
}

pub(crate) fn oid_str(id: ObjectId) -> String {
    format!("{}_{}", id.0, id.1)
}

pub(crate) fn parse_oid(s: &str) -> Option<ObjectId> {
    let (a, b) = s.split_once('_')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

fn resolve_obj<'a>(doc: &'a Document, o: &'a Object) -> Option<&'a Object> {
    match o {
        Object::Reference(r) => doc.get_object(*r).ok(),
        other => Some(other),
    }
}

fn resolve_dict(doc: &Document, o: &Object) -> Option<Dictionary> {
    resolve_obj(doc, o)?.as_dict().ok().cloned()
}

fn num_f32(o: &Object) -> f32 {
    o.as_float().or_else(|_| o.as_i64().map(|i| i as f32)).unwrap_or(0.0)
}

fn rect_from_obj(doc: &Document, d: &Dictionary) -> [f32; 4] {
    let arr = d.get(b"Rect").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok());
    if let Some(a) = arr {
        if a.len() >= 4 {
            let v: Vec<f32> = a.iter().take(4).map(num_f32).collect();
            let (x0, x1) = (v[0].min(v[2]), v[0].max(v[2]));
            let (y0, y1) = (v[1].min(v[3]), v[1].max(v[3]));
            return [x0, y0, (x1 - x0).max(0.1), (y1 - y0).max(0.1)];
        }
    }
    [0.0, 0.0, 0.0, 0.0]
}

fn arr_f32(doc: &Document, d: &Dictionary, key: &[u8]) -> Vec<f32> {
    d.get(key).ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok())
        .map(|arr| arr.iter().map(num_f32).collect())
        .unwrap_or_default()
}

fn pairs_from_flat(vals: &[f32]) -> Vec<[f32; 2]> {
    vals.chunks_exact(2).map(|p| [p[0], p[1]]).collect()
}

fn pdf_subtype_to_kind(sub: &str, d: &Dictionary) -> String {
    match sub {
        "Highlight" => "highlight",
        "Underline" => "underline",
        "StrikeOut" => "strikeout",
        "Squiggly" => "squiggly",
        "Text" => {
            if d.get(b"IRT").is_ok() && d.get(b"Contents").is_ok() && d.get(b"F").ok().and_then(|o| o.as_i64().ok()) == Some(32) {
                "reply"
            } else {
                "note"
            }
        }
        "FreeText" => "freetext",
        "Square" => "rect",
        "Circle" => "circle",
        "Line" => {
            let le = d.get(b"LE").ok().and_then(|o| o.as_array().ok());
            let has_arrow = le.map(|a| a.iter().any(|e| e.as_name().map(|n| n != b"None").unwrap_or(false))).unwrap_or(false);
            if has_arrow { "arrow" } else { "line" }
        }
        "Polygon" => "polygon",
        "PolyLine" => "polyline",
        "Ink" => "ink",
        "Stamp" => "stamp",
        "Caret" => "caret",
        "Redact" => "redact",
        "Link" => "link",
        "Widget" => "widget",
        "FileAttachment" => "fileattachment",
        other => other,
    }
    .to_string()
}

fn state_label(d: &Dictionary) -> String {
    if let Ok(st) = d.get(b"State").and_then(|o| o.as_name()) {
        return match st {
            b"Accepted" => "已接受".into(),
            b"Rejected" => "已拒绝".into(),
            b"Resolved" | b"Completed" => "已解决".into(),
            _ => "未处理".into(),
        };
    }
    String::new()
}

fn state_names(label: &str) -> Option<&'static str> {
    match label {
        "已接受" | "接受" | "Accepted" | "accepted" => Some("Accepted"),
        "已拒绝" | "拒绝" | "Rejected" | "rejected" => Some("Rejected"),
        "已解决" | "解决" | "Resolved" | "resolved" | "Completed" => Some("Resolved"),
        "未处理" | "未完成" | "Unmarked" | "None" => Some("Unmarked"),
        _ => None,
    }
}

pub fn list_pdf_annots(doc: &Document) -> Vec<PdfAnnotItem> {
    let mut out = Vec::new();
    let pages: Vec<(u32, ObjectId)> = doc.get_pages().into_iter().collect();
    for (pnum, page_id) in pages {
        let Some(pd) = doc.get_object(page_id).ok().and_then(|o| o.as_dict().ok()) else { continue };
        let Some(annots) = pd.get(b"Annots").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok()) else { continue };
        for entry in annots {
            let oid = entry.as_reference().ok();
            let Some(ad) = resolve_dict(doc, entry) else { continue };
            let pdf_sub = ad.get(b"Subtype").ok().and_then(|o| o.as_name().ok()).map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_else(|| "Square".into());
            if pdf_sub == "Popup" {
                continue;
            }
            let kind = pdf_subtype_to_kind(&pdf_sub, &ad);
            let id = oid.map(oid_str).unwrap_or_else(|| format!("p{pnum}_i{}", out.len()));
            let rect = rect_from_obj(doc, &ad);
            let color_arr = arr_f32(doc, &ad, b"C");
            let color = match color_arr.len() {
                1 => [color_arr[0]; 3],
                l if l >= 3 => [color_arr[0], color_arr[1], color_arr[2]],
                _ => default_color(),
            };
            let opacity = ad.get(b"CA").ok().map(num_f32).unwrap_or(if kind == "highlight" { 0.45 } else { 1.0 });
            let line_width = ad.get(b"BS").ok().and_then(|o| resolve_dict(doc, o))
                .and_then(|b| b.get(b"W").ok().map(|w| num_f32(w))).unwrap_or(1.5);
            let contents = ad.get(b"Contents").ok().map(decode_pdf_string).unwrap_or_default();
            let title = ad.get(b"T").ok().map(decode_pdf_string).unwrap_or_default();
            let subject = ad.get(b"Subj").ok().map(decode_pdf_string).unwrap_or_default();
            let qr = arr_f32(doc, &ad, b"QuadPoints");
            let mut quads = Vec::new();
            for q in qr.chunks_exact(8) {
                let xs = [q[0], q[2], q[4], q[6]];
                let ys = [q[1], q[3], q[5], q[7]];
                let (x0, x1) = (xs.iter().cloned().fold(f32::INFINITY, f32::min), xs.iter().cloned().fold(f32::NEG_INFINITY, f32::max));
                let (y0, y1) = (ys.iter().cloned().fold(f32::INFINITY, f32::min), ys.iter().cloned().fold(f32::NEG_INFINITY, f32::max));
                quads.push([x0, y0, x1 - x0, y1 - y0]);
            }
            let l_arr = arr_f32(doc, &ad, b"L");
            let v_arr = arr_f32(doc, &ad, b"Vertices");
            let points = if !l_arr.is_empty() { pairs_from_flat(&l_arr) } else { pairs_from_flat(&v_arr) };
            let ink_paths: Vec<Vec<[f32; 2]>> = ad.get(b"InkList").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok())
                .map(|list| list.iter().filter_map(|p| resolve_obj(doc, p).and_then(|x| x.as_array().ok())).map(|a| pairs_from_flat(&a.iter().map(num_f32).collect::<Vec<_>>())).collect())
                .unwrap_or_default();
            let in_reply_to = ad.get(b"IRT").ok().and_then(|o| o.as_reference().ok()).map(oid_str).unwrap_or_default();
            let flags = ad.get(b"F").ok().and_then(|o| o.as_i64().ok()).unwrap_or(4);
            out.push(PdfAnnotItem {
                id, page: pnum, subtype: kind, pdf_subtype: pdf_sub, rect, color, opacity, line_width,
                contents, title, subject, state: state_label(&ad), quads, quad_raw: qr, points, ink_paths, in_reply_to, flags,
            });
        }
    }
    out
}

fn subtype_for_kind(kind: &str) -> &'static str {
    match kind {
        "highlight" => "Highlight",
        "underline" => "Underline",
        "strikeout" => "StrikeOut",
        "squiggly" => "Squiggly",
        "note" | "reply" => "Text",
        "freetext" => "FreeText",
        "circle" | "ellipse" => "Circle",
        "line" | "arrow" => "Line",
        "polygon" => "Polygon",
        "polyline" | "cloud" => "PolyLine",
        "ink" => "Ink",
        "stamp" => "Stamp",
        "caret" => "Caret",
        "redact" => "Redact",
        _ => "Square",
    }
}

fn kind_color_array(color: [f32; 3]) -> Object {
    Object::Array(vec![obj_f(color[0]), obj_f(color[1]), obj_f(color[2])])
}

fn date_pdf_string() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    // Howard Hinnant civil_from_days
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
    format!("D:{year:04}{:02}{:02}{hh:02}{mm:02}{ss:02}Z", m, d)
}

struct Geom {
    rect: [f32; 4], // [x, y, w, h]
    points: Vec<[f32; 2]>,
    quads8: Vec<[f32; 8]>,
    quad_raw: Vec<f32>,
    ink_paths: Vec<Vec<[f32; 2]>>,
}

fn build_geom(kind: &str, rect: [f32; 4], lw: f32, quad_raw: &[f32], points: &[[f32; 2]], ink: &[Vec<[f32; 2]>]) -> Geom {
    let mut r = [rect[0], rect[1], rect[2].max(1.0), rect[3].max(1.0)];
    let mut quads8 = Vec::new();
    let mut quad_flat = Vec::new();
    if matches!(kind, "highlight" | "underline" | "strikeout" | "squiggly") {
        if quad_raw.len() >= 8 {
            for ch in quad_raw.chunks_exact(8) {
                quads8.push([ch[0], ch[1], ch[2], ch[3], ch[4], ch[5], ch[6], ch[7]]);
                quad_flat.extend_from_slice(ch);
            }
            let xs: Vec<f32> = quads8.iter().flat_map(|q| [q[0], q[2], q[4], q[6]]).collect();
            let ys: Vec<f32> = quads8.iter().flat_map(|q| [q[1], q[3], q[5], q[7]]).collect();
            let (x0, x1) = (xs.iter().cloned().fold(f32::INFINITY, f32::min), xs.iter().cloned().fold(f32::NEG_INFINITY, f32::max));
            let (y0, y1) = (ys.iter().cloned().fold(f32::INFINITY, f32::min), ys.iter().cloned().fold(f32::NEG_INFINITY, f32::max));
            r = [x0, y0, (x1 - x0).max(1.0), (y1 - y0).max(1.0)];
        } else {
            let (x, y, w, h) = (r[0], r[1], r[2], r[3]);
            quads8.push([x, y + h, x + w, y + h, x, y, x + w, y]);
            quad_flat = quads8[0].to_vec();
        }
        return Geom { rect: r, points: points.to_vec(), quads8, quad_raw: quad_flat, ink_paths: ink.to_vec() };
    }
    if matches!(kind, "line" | "arrow") {
        let p = if points.len() >= 2 { vec![points[0], points[1]] } else { vec![[r[0], r[1]], [r[0] + r[2], r[1] + r[3]]] };
        let pad = lw.max(1.0) * 0.5 + 5.0;
        let x0 = p[0][0].min(p[1][0]) - pad;
        let x1 = p[0][0].max(p[1][0]) + pad;
        let y0 = p[0][1].min(p[1][1]) - pad;
        let y1 = p[0][1].max(p[1][1]) + pad;
        return Geom { rect: [x0, y0, (x1 - x0).max(2.0), (y1 - y0).max(2.0)], points: p, quads8, quad_raw: quad_flat, ink_paths: ink.to_vec() };
    }
    if matches!(kind, "polygon" | "polyline" | "cloud") && points.len() >= 2 {
        let pad = lw.max(1.0) * 0.5 + 5.0;
        let xs: Vec<f32> = points.iter().map(|p| p[0]).collect();
        let ys: Vec<f32> = points.iter().map(|p| p[1]).collect();
        let x0 = xs.iter().cloned().fold(f32::INFINITY, f32::min) - pad;
        let x1 = xs.iter().cloned().fold(f32::NEG_INFINITY, f32::max) + pad;
        let y0 = ys.iter().cloned().fold(f32::INFINITY, f32::min) - pad;
        let y1 = ys.iter().cloned().fold(f32::NEG_INFINITY, f32::max) + pad;
        return Geom { rect: [x0, y0, (x1 - x0).max(2.0), (y1 - y0).max(2.0)], points: points.to_vec(), quads8, quad_raw: quad_flat, ink_paths: ink.to_vec() };
    }
    if kind == "ink" && !ink.is_empty() {
        let all: Vec<[f32; 2]> = ink.iter().flatten().copied().collect();
        if !all.is_empty() {
            let pad = lw.max(1.0) * 0.5 + 4.0;
            let x0 = all.iter().map(|p| p[0]).fold(f32::INFINITY, f32::min) - pad;
            let x1 = all.iter().map(|p| p[0]).fold(f32::NEG_INFINITY, f32::max) + pad;
            let y0 = all.iter().map(|p| p[1]).fold(f32::INFINITY, f32::min) - pad;
            let y1 = all.iter().map(|p| p[1]).fold(f32::NEG_INFINITY, f32::max) + pad;
            return Geom { rect: [x0, y0, (x1 - x0).max(2.0), (y1 - y0).max(2.0)], points: points.to_vec(), quads8, quad_raw: quad_flat, ink_paths: ink.to_vec() };
        }
    }
    Geom { rect: r, points: points.to_vec(), quads8, quad_raw: quad_flat, ink_paths: ink.to_vec() }
}

fn make_form_ap(doc: &mut Document, w: f32, h: f32, content: String, font_ref: Option<ObjectId>, alpha: f32, multiply: bool) -> ObjectId {
    let mut res = Dictionary::new();
    if font_ref.is_some() || alpha < 0.999 || multiply {
        let mut gs = dictionary! { "Type" => "ExtGState", "ca" => alpha.clamp(0.0, 1.0) as f64, "CA" => alpha.clamp(0.0, 1.0) as f64 };
        if multiply {
            gs.set("BM", "Multiply");
        }
        let gs_id = doc.add_object(gs);
        res.set("ExtGState", dictionary! { "GS_ap" => Object::Reference(gs_id) });
    }
    if let Some(fr) = font_ref {
        res.set("Font", dictionary! { "F0" => Object::Reference(fr) });
    }
    let body = if alpha < 0.999 || multiply { format!("/GS_ap gs\n{content}") } else { content };
    let dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Form",
        "BBox" => vec![obj_f(0.0), obj_f(0.0), obj_f(w), obj_f(h)],
        "Matrix" => vec![obj_f(1.0), obj_f(0.0), obj_f(0.0), obj_f(1.0), obj_f(0.0), obj_f(0.0)],
        "Resources" => Object::Dictionary(res),
    };
    let mut s = Stream::new(dict, body.into_bytes());
    s.compress().ok();
    doc.add_object(Object::Stream(s))
}

fn build_ap_and_assets(
    doc: &mut Document,
    pdf_sub: &str,
    kind: &str,
    geom: &Geom,
    color: [f32; 3],
    opacity: f32,
    lw: f32,
    text: &str,
    font_size: f32,
    angle_deg: f32,
    style: &str,
) -> ObjectId {
    let (rx, ry, w, h) = (geom.rect[0], geom.rect[1], geom.rect[2].max(1.0), geom.rect[3].max(1.0));
    let (r, g, b) = (color[0].clamp(0.0, 1.0), color[1].clamp(0.0, 1.0), color[2].clamp(0.0, 1.0));
    let lc = format!("{} {} {} RG\n", fmt_num(r), fmt_num(g), fmt_num(b));
    let fc = format!("{} {} {} rg\n", fmt_num(r), fmt_num(g), fmt_num(b));
    let width_cmd = format!("{} w\n", fmt_num(lw.max(0.2)));
    let local = |px: f32, py: f32| (px - rx, py - ry);

    match kind {
        "highlight" | "underline" | "strikeout" | "squiggly" => {
            let mut body = String::from("1 J 1 j\n");
            if kind == "highlight" {
                body.push_str(&fc);
                for q in &geom.quads8 {
                    let (ax, ay) = local(q[0], q[1]);
                    let (bx, by) = local(q[2], q[3]);
                    let (cx, cy) = local(q[6], q[7]);
                    let (dx, dy) = local(q[4], q[5]);
                    body.push_str(&format!("{} {} m\n{} {} l\n{} {} l\n{} {} l\nh\nf\n", fmt_num(ax), fmt_num(ay), fmt_num(bx), fmt_num(by), fmt_num(dx), fmt_num(dy), fmt_num(cx), fmt_num(cy)));
                }
                return make_form_ap(doc, w, h, body, None, opacity.clamp(0.05, 1.0), true);
            } else {
                body.push_str(&lc);
                body.push_str(&width_cmd);
                for q in &geom.quads8 {
                    let (x0, x1) = (q[0].min(q[2]).min(q[4]).min(q[6]), q[0].max(q[2]).max(q[4]).max(q[6]));
                    let y_top = (q[1] + q[3]) * 0.5;
                    let y_bot = (q[5] + q[7]) * 0.5;
                    if kind == "underline" {
                        let yl = y_bot - 1.5;
                        body.push_str(&format!("{} {} m\n{} {} l\nS\n", fmt_num(x0 - rx), fmt_num(yl - ry), fmt_num(x1 - rx), fmt_num(yl - ry)));
                    } else if kind == "strikeout" {
                        let yl = (y_top + y_bot) * 0.5 - ry;
                        body.push_str(&format!("{} {} m\n{} {} l\nS\n", fmt_num(x0 - rx), fmt_num(yl), fmt_num(x1 - rx), fmt_num(yl)));
                    } else {
                        let yl = y_bot + 2.5 - ry;
                        let steps = ((x1 - x0) / 3.0).ceil().max(4.0) as i32;
                        for i in 0..=steps {
                            let t = i as f32 / steps as f32;
                            let px = (x0 + t * (x1 - x0)) - rx;
                            let py = yl + (t * (x1 - x0).max(1.0) * 0.9).sin() * 1.6;
                            if i == 0 { body.push_str(&format!("{} {} m\n", fmt_num(px), fmt_num(py))); }
                            else { body.push_str(&format!("{} {} l\n", fmt_num(px), fmt_num(py))); }
                        }
                        body.push_str("S\n");
                    }
                }
                return make_form_ap(doc, w, h, body, None, opacity, false);
            }
        }
        "note" => {
            // Sticky note bubble icon drawn in local [2..w-2, 2..h-2].
            let pad = 2.0;
            let bw = (w - pad * 2.0).max(8.0);
            let bh = (h - pad * 2.0).max(8.0);
            let mut body = String::from(&fc);
            body.push_str(&format!("{} {} {} {} re\nf\n", fmt_num(pad), fmt_num(pad + bh * 0.18), fmt_num(bw), fmt_num(bh * 0.82)));
            body.push_str(&format!("{} {} m\n{} {} l\n{} {} l\nh\nf\n", fmt_num(pad + bw * 0.2), fmt_num(pad + bh * 0.22), fmt_num(pad + bw * 0.08), fmt_num(pad), fmt_num(pad + bw * 0.36), fmt_num(pad + bh * 0.22)));
            body.push_str(&lc);
            body.push_str("0.8 w\n0.25 0.25 0.25 RG\n");
            for frac in [0.38, 0.56, 0.72] {
                let yl = pad + bh * frac;
                body.push_str(&format!("{} {} m\n{} {} l\nS\n", fmt_num(pad + bw * 0.18), fmt_num(yl), fmt_num(pad + bw * 0.82), fmt_num(yl)));
            }
            return make_form_ap(doc, w, h, body, None, 1.0, false);
        }
        "freetext" => {
            let chars = font_embed::collect_chars(&[text]);
            let ef = font_embed::embed_cjk_font(doc, &chars, None).ok();
            let mut body = String::new();
            let size = font_size.max(4.0);
            if let Some(ef) = &ef {
                let lines: Vec<&str> = text.split('\n').collect();
                let mut y0 = h - size * 1.15;
                for ln in lines {
                    if y0 < 2.0 { break; }
                    let mut spec = TextRunSpec::plain(ln, 2.0, y0, size, 0.0);
                    spec.color = [r, g, b];
                    body.push_str(&String::from_utf8_lossy(&font_embed::build_text_ops("F0", ef, &[spec])));
                    y0 -= size * 1.28;
                }
            }
            let fref = ef.as_ref().map(|f| f.font_ref);
            return make_form_ap(doc, w, h, body, fref, 1.0, false);
        }
        "stamp" => {
            let chars = font_embed::collect_chars(&[text]);
            let ef = font_embed::embed_cjk_font(doc, &chars, None).ok();
            let mut body = String::from(&lc);
            body.push_str(&format!("{} w\n2 2 {} {} re\nS\n", fmt_num((lw * 1.4).max(2.0)), fmt_num((w - 4.0).max(2.0)), fmt_num((h - 4.0).max(2.0))));
            body.push_str(&format!("1.2 w\n5.5 5.5 {} {} re\nS\n", fmt_num((w - 11.0).max(1.0)), fmt_num((h - 11.0).max(1.0))));
            let fs = if font_size > 0.0 { font_size } else { (h * 0.42).min(34.0).max(12.0) };
            let fref = ef.as_ref().map(|f| f.font_ref);
            if let Some(f) = &ef {
                let txt = if text.is_empty() { "已阅" } else { text };
                let fs2 = font_size.max(8.0);
                let tw = f.measure(txt, fs2);
                let scale_fit = if tw > w - 18.0 && tw > 0.0 { ((w - 18.0) / tw) } else { 1.0 };
                let eff_fs = fs2 * scale_fit.max(0.4);
                let eff_tw = f.measure(txt, eff_fs);
                let tx = (w - eff_tw) * 0.5;
                let ty = (h - eff_fs) * 0.45;
                let rad = angle_deg.to_radians();
                let mut spec = TextRunSpec::plain(txt, 0.0, 0.0, eff_fs, 0.0);
                spec.color = [r, g, b];
                spec.angle_deg = angle_deg;
                // Center rotated text around stamp center using Tm translation
                let c = rad.cos();
                let s = rad.sin();
                let hx = w * 0.5 - eff_tw * 0.5 * c - eff_fs * 0.3 * s;
                let hy = h * 0.5 - eff_tw * 0.5 * s + eff_fs * 0.3 * c;
                spec.x = hx; spec.y = hy;
                let _ = (tx, ty);
                body.push_str(&String::from_utf8_lossy(&font_embed::build_text_ops("F0", f, &[spec])));
            }
            return make_form_ap(doc, w, h, body, fref, opacity, false);
        }
        _ => {}
    }

    // Vector shapes: rect, circle, line, arrow, polygon, polyline, cloud, ink, caret, redact.
    let mut body = String::from("1 J 1 j\n");
    body.push_str(&lc);
    body.push_str(&width_cmd);
    let stroke = |bstr: &mut String| { bstr.push_str("S\n"); };
    match kind {
        "circle" | "ellipse" => {
            let (cx, cy, rxr, ryr) = (w * 0.5, h * 0.5, (w * 0.5 - lw * 0.5).max(0.5), (h * 0.5 - lw * 0.5).max(0.5));
            let k = 0.55228475f32;
            let (kx, ky) = (rxr * k, ryr * k);
            body.push_str(&format!("{} {} m\n", fmt_num(cx + rxr), fmt_num(cy)));
            body.push_str(&format!("{} {} {} {} {} {} c\n", fmt_num(cx + rxr), fmt_num(cy + ky), fmt_num(cx + kx), fmt_num(cy + ryr), fmt_num(cx), fmt_num(cy + ryr)));
            body.push_str(&format!("{} {} {} {} {} {} c\n", fmt_num(cx - kx), fmt_num(cy + ryr), fmt_num(cx - rxr), fmt_num(cy + ky), fmt_num(cx - rxr), fmt_num(cy)));
            body.push_str(&format!("{} {} {} {} {} {} c\n", fmt_num(cx - rxr), fmt_num(cy - ky), fmt_num(cx - kx), fmt_num(cy - ryr), fmt_num(cx), fmt_num(cy - ryr)));
            body.push_str(&format!("{} {} {} {} {} {} c\n", fmt_num(cx + kx), fmt_num(cy - ryr), fmt_num(cx + rxr), fmt_num(cy - ky), fmt_num(cx + rxr), fmt_num(cy)));
            stroke(&mut body);
        }
        "line" | "arrow" if geom.points.len() >= 2 => {
            let (x1, y1) = local(geom.points[0][0], geom.points[0][1]);
            let (x2, y2) = local(geom.points[1][0], geom.points[1][1]);
            body.push_str(&format!("{} {} m\n{} {} l\nS\n", fmt_num(x1), fmt_num(y1), fmt_num(x2), fmt_num(y2)));
            if kind == "arrow" {
                let (dx, dy) = (x2 - x1, y2 - y1);
                let len = (dx * dx + dy * dy).sqrt().max(1.0);
                let (ux, uy) = (dx / len, dy / len);
                let al = (lw * 3.5).max(8.0).min(20.0);
                let aw = al * 0.48;
                let bx = x2 - ux * al;
                let by = y2 - uy * al;
                body.push_str(&fc);
                body.push_str(&format!("{} {} m\n{} {} l\n{} {} l\nh\nf\n", fmt_num(x2), fmt_num(y2), fmt_num(bx - uy * aw), fmt_num(by + ux * aw), fmt_num(bx + uy * aw), fmt_num(by - ux * aw)));
            }
        }
        "polygon" | "polyline" | "cloud" if geom.points.len() >= 2 => {
            let close = kind != "polyline";
            let is_cloud = style == "cloud" || kind == "cloud";
            if !is_cloud {
                let (x0, y0) = local(geom.points[0][0], geom.points[0][1]);
                body.push_str(&format!("{} {} m\n", fmt_num(x0), fmt_num(y0)));
                for p in &geom.points[1..] {
                    let (lx, ly) = local(p[0], p[1]);
                    body.push_str(&format!("{} {} l\n", fmt_num(lx), fmt_num(ly)));
                }
                if close { body.push_str("h\n"); }
                stroke(&mut body);
            } else {
                // Cloud-like scalloped path along polygon edges (quadratic bumps).
                let n = geom.points.len();
                let seg_count = if close { n } else { n - 1 };
                let (sx, sy) = local(geom.points[0][0], geom.points[0][1]);
                body.push_str(&format!("{} {} m\n", fmt_num(sx), fmt_num(sy)));
                let step = 7.0f32;
                for si in 0..seg_count {
                    let a = geom.points[si];
                    let bpt = geom.points[(si + 1) % n];
                    let (dx, dy) = (bpt[0] - a[0], bpt[1] - a[1]);
                    let len = (dx * dx + dy * dy).sqrt().max(1.0);
                    let segs = (len / step).ceil().max(1.0) as usize;
                    let (ux, uy) = (dx / len, dy / len);
                    for k in 0..segs {
                        let t0 = k as f32 / segs as f32;
                        let t1 = (k + 1) as f32 / segs as f32;
                        let mx = a[0] + (t0 + t1) * 0.5 * dx + (-uy) * (step * 0.55);
                        let my = a[1] + (t0 + t1) * 0.5 * dy + ux * (step * 0.55);
                        let (ex, ey) = local(a[0] + t1 * dx, a[1] + t1 * dy);
                        let (mcx, mcy) = local(mx, my);
                        body.push_str(&format!("{} {} {} {} l\n", fmt_num(mcx), fmt_num(mcy), fmt_num(ex), fmt_num(ey)));
                    }
                }
                if close { body.push_str("h\n"); }
                stroke(&mut body);
            }
        }
        "ink" => {
            body.push_str("2 J 1 j\n");
            for path in &geom.ink_paths {
                if path.len() < 2 { continue; }
                let (x0, y0) = local(path[0][0], path[0][1]);
                body.push_str(&format!("{} {} m\n", fmt_num(x0), fmt_num(y0)));
                for p in &path[1..] {
                    let (lx, ly) = local(p[0], p[1]);
                    body.push_str(&format!("{} {} l\n", fmt_num(lx), fmt_num(ly)));
                }
                body.push_str("S\n");
            }
        }
        "redact" => {
            body.push_str(&format!("1 0.88 0.88 rg\n1 1 {} {} re\nf\n", fmt_num((w - 2.0).max(1.0)), fmt_num((h - 2.0).max(1.0))));
            body.push_str("0.85 0.1 0.1 RG\n1.5 w\n");
            body.push_str(&format!("1 1 {} {} re\nS\n", fmt_num((w - 2.0).max(1.0)), fmt_num((h - 2.0).max(1.0))));
        }
        _ => {
            body.push_str(&format!("{} {} {} {} re\n", fmt_num(lw.max(1.0) * 0.5), fmt_num(lw.max(1.0) * 0.5), fmt_num((w - lw.max(1.0)).max(1.0)), fmt_num((h - lw.max(1.0)).max(1.0))));
            stroke(&mut body);
        }
    }
    let _ = pdf_sub;
    make_form_ap(doc, w, h, body, None, 1.0, false)
}

fn page_annots_raw(doc: &Document, page_id: ObjectId) -> Vec<Object> {
    doc.get_object(page_id).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"Annots").ok())
        .and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok()).cloned().unwrap_or_default()
}

fn write_page_annots(doc: &mut Document, page_id: ObjectId, arr: Vec<Object>) {
    let existing_ref = doc.get_object(page_id).ok().and_then(|o| o.as_dict().ok())
        .and_then(|d| d.get(b"Annots").ok().and_then(|o| o.as_reference().ok()));
    if let Some(arr_id) = existing_ref {
        if doc.get_object(arr_id).map(|o| o.as_array().is_ok()).unwrap_or(false) {
            doc.objects.insert(arr_id, Object::Array(arr));
            return;
        }
    }
    if let Ok(Object::Dictionary(d)) = doc.get_object_mut(page_id) {
        d.set("Annots", Object::Array(arr));
    }
}

fn set_annot_dict_fields(d: &mut Dictionary, pdf_sub: &str, kind: &str, geom: &Geom, color: [f32; 3], opacity: f32, lw: f32, text: &str, title: &str, state: &str, style: &str, angle: f32) {
    let [x, y, w, h] = geom.rect;
    d.set("Type", "Annot");
    d.set("Subtype", pdf_sub);
    d.set("Rect", vec![obj_f(x), obj_f(y), obj_f(x + w), obj_f(y + h)]);
    d.set("C", kind_color_array(color));
    d.set("CA", obj_f(opacity));
    d.set("F", if kind == "reply" { 32i64 } else { 4i64 });
    d.set("Contents", make_pdf_string(text));
    if !title.is_empty() {
        d.set("T", make_pdf_string(title));
    }
    let bs_s_clean = if style == "dash" { "D" } else { "S" };
    d.set("BS", dictionary! { "W" => obj_f(lw), "S" => bs_s_clean });
    d.set("M", make_pdf_string(&date_pdf_string()));
    if !state.is_empty() {
        if let Some(sn) = state_names(state) {
            d.set("StateModel", "Review");
            d.set("State", sn);
            d.set("Subj", make_pdf_string(state));
        }
    }
    if pdf_sub == "Highlight" || pdf_sub == "Underline" || pdf_sub == "StrikeOut" || pdf_sub == "Squiggly" {
        let flat: Vec<Object> = geom.quad_raw.iter().map(|&v| obj_f(v)).collect();
        d.set("QuadPoints", flat);
    } else {
        d.remove(b"QuadPoints");
    }
    if kind == "line" || kind == "arrow" {
        if geom.points.len() >= 2 {
            d.set("L", vec![obj_f(geom.points[0][0]), obj_f(geom.points[0][1]), obj_f(geom.points[1][0]), obj_f(geom.points[1][1])]);
        }
        if kind == "arrow" {
            d.set("LE", Object::Array(vec!["None".into(), "ClosedArrow".into()]));
        }
    }
    if matches!(kind, "polygon" | "polyline" | "cloud") {
        let mut v = Vec::new();
        for p in &geom.points { v.push(obj_f(p[0])); v.push(obj_f(p[1])); }
        d.set("Vertices", v);
    }
    if kind == "ink" {
        let list: Vec<Object> = geom.ink_paths.iter().map(|p| {
            let mut flat = Vec::new();
            for q in p { flat.push(obj_f(q[0])); flat.push(obj_f(q[1])); }
            Object::Array(flat)
        }).collect();
        d.set("InkList", list);
    }
    if kind == "note" {
        d.set("Name", "Comment");
    }
    let _ = angle;
}

pub fn add_pdf_annot(doc: &mut Document, spec: &NewAnnotSpec) -> Result<String, String> {
    let page_id = doc.get_pages().get(&spec.page).copied().ok_or_else(|| format!("页码 {} 超出范围", spec.page))?;
    let kind = if spec.in_reply_to.is_empty() { spec.kind.clone() } else { "reply".to_string() };
    let pdf_sub = subtype_for_kind(&kind).to_string();
    let font_size = if spec.font_size > 0.0 { spec.font_size } else { 12.0 };
    let geom = build_geom(&kind, spec.rect, spec.line_width, &spec.quad_raw, &spec.points, &spec.ink_paths);
    let effective_text = if kind == "stamp" && spec.text.is_empty() { "已审阅" } else { spec.text.as_str() };

    let ap_id = build_ap_and_assets(doc, &pdf_sub, &kind, &geom, spec.color, spec.opacity, spec.line_width, effective_text, font_size, spec.angle_deg, &spec.style);
    let mut d = Dictionary::new();
    set_annot_dict_fields(&mut d, &pdf_sub, &kind, &geom, spec.color, spec.opacity, spec.line_width, effective_text, &spec.title, &spec.state, &spec.style, spec.angle_deg);
    d.set("AP", dictionary! { "N" => Object::Reference(ap_id) });
    if kind == "freetext" {
        d.set("DA", make_pdf_string(&format!("/Helv {} Tf 0 0 0 rg", fmt_num(font_size))));
    }
    if !spec.in_reply_to.is_empty() {
        if let Some(parent_oid) = parse_oid(&spec.in_reply_to) {
            if doc.get_object(parent_oid).is_ok() {
                d.set("IRT", Object::Reference(parent_oid));
                d.set("RT", "R");
            }
        }
    }
    let oid = doc.add_object(Object::Dictionary(d));
    let mut arr = page_annots_raw(doc, page_id);
    arr.push(Object::Reference(oid));
    write_page_annots(doc, page_id, arr);
    Ok(oid_str(oid))
}

pub fn add_annot_reply(doc: &mut Document, parent_id: &str, text: &str, author: &str) -> Result<String, String> {
    let parent_oid = parse_oid(parent_id).ok_or_else(|| "无效的父批注标识".to_string())?;
    if doc.get_object(parent_oid).is_err() {
        return Err("父批注不存在".to_string());
    }
    let parent_rect = doc.get_object(parent_oid).ok().and_then(|o| o.as_dict().ok()).map(|d| rect_from_obj(doc, d)).unwrap_or([100.0, 600.0, 40.0, 40.0]);
    let spec = NewAnnotSpec {
        page: find_page_of_annot(doc, parent_oid).unwrap_or(1),
        kind: "reply".into(),
        rect: parent_rect,
        color: [0.92, 0.92, 0.92],
        opacity: 1.0,
        text: text.to_string(),
        title: author.to_string(),
        in_reply_to: parent_id.to_string(),
        ..Default::default()
    };
    add_pdf_annot(doc, &spec)
}

fn find_page_of_annot(doc: &Document, target: ObjectId) -> Option<u32> {
    for (pnum, page_id) in doc.get_pages().into_iter().collect::<Vec<_>>() {
        for e in page_annots_raw(doc, page_id) {
            if e.as_reference().ok() == Some(target) {
                return Some(pnum);
            }
        }
    }
    None
}

pub fn update_pdf_annot(doc: &mut Document, id: &str, patch: &UpdateAnnotPatch) -> Result<(), String> {
    let oid = parse_oid(id).ok_or_else(|| "无效的批注标识".to_string())?;
    let old_d = doc.get_object(oid).map_err(|e| format!("批注不存在: {e}"))?.as_dict().map_err(|e| e.to_string())?.clone();
    let pdf_sub = old_d.get(b"Subtype").ok().and_then(|o| o.as_name().ok()).map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_else(|| "Square".into());
    let mut kind = pdf_subtype_to_kind(&pdf_sub, &old_d);
    if old_d.get(b"IRT").is_ok() && old_d.get(b"F").ok().and_then(|o| o.as_i64().ok()) == Some(32) {
        kind = "reply".into();
    }
    let old_rect = rect_from_obj(doc, &old_d);
    let color = patch.color.unwrap_or_else(|| {
        let c = arr_f32(doc, &old_d, b"C");
        if c.len() >= 3 { [c[0], c[1], c[2]] } else { default_color() }
    });
    let opacity = patch.opacity.unwrap_or_else(|| old_d.get(b"CA").ok().map(num_f32).unwrap_or(1.0));
    let lw = patch.line_width.unwrap_or_else(|| old_d.get(b"BS").ok().and_then(|o| resolve_dict(doc, o)).and_then(|b| b.get(b"W").ok().map(num_f32)).unwrap_or(1.5));
    let text = patch.text.clone().unwrap_or_else(|| old_d.get(b"Contents").ok().map(decode_pdf_string).unwrap_or_default());
    let title = patch.title.clone().unwrap_or_else(|| old_d.get(b"T").ok().map(decode_pdf_string).unwrap_or_default());
    let state = patch.state.clone().unwrap_or_else(|| state_label(&old_d));
    let font_size = patch.font_size.unwrap_or_else(|| 12.0);

    // Transform geometry arrays from old rect to new rect.
    let new_rect = patch.rect.unwrap_or(old_rect);
    let (dx, dy) = (new_rect[0] - old_rect[0], new_rect[1] - old_rect[1]);
    let (sx, sy) = if old_rect[2] > 0.01 && old_rect[3] > 0.01 { (new_rect[2] / old_rect[2], new_rect[3] / old_rect[3]) } else { (1.0, 1.0) };
    let tf_pt = |px: f32, py: f32| [old_rect[0] + (px - old_rect[0]) * sx + dx, old_rect[1] + (py - old_rect[1]) * sy + dy];

    let old_qr = arr_f32(doc, &old_d, b"QuadPoints");
    let mut qr_out = Vec::new();
    for pair in old_qr.chunks_exact(2) {
        let p = tf_pt(pair[0], pair[1]);
        qr_out.push(p[0]); qr_out.push(p[1]);
    }
    let old_l = arr_f32(doc, &old_d, b"L");
    let old_v = arr_f32(doc, &old_d, b"Vertices");
    let mut points: Vec<[f32; 2]> = if !old_l.is_empty() { pairs_from_flat(&old_l) } else { pairs_from_flat(&old_v) };
    for p in &mut points {
        *p = tf_pt(p[0], p[1]);
    }
    let old_ink: Vec<Vec<[f32; 2]>> = old_d.get(b"InkList").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok())
        .map(|list| list.iter().filter_map(|p| resolve_obj(doc, p).and_then(|x| x.as_array().ok())).map(|a| pairs_from_flat(&a.iter().map(num_f32).collect::<Vec<_>>())).collect())
        .unwrap_or_default();
    let ink: Vec<Vec<[f32; 2]>> = old_ink.into_iter().map(|path| path.into_iter().map(|q| tf_pt(q[0], q[1])).collect()).collect();

    let geom = build_geom(&kind, new_rect, lw, &qr_out, &points, &ink);
    let ap_id = build_ap_and_assets(doc, &pdf_sub, &kind, &geom, color, opacity, lw, &text, font_size, 0.0, "");

    if let Ok(Object::Dictionary(d)) = doc.get_object_mut(oid) {
        d.set("Rect", vec![obj_f(geom.rect[0]), obj_f(geom.rect[1]), obj_f(geom.rect[0] + geom.rect[2]), obj_f(geom.rect[1] + geom.rect[3])]);
        d.set("C", kind_color_array(color));
        d.set("CA", obj_f(opacity));
        d.set("Contents", make_pdf_string(&text));
        if !title.is_empty() { d.set("T", make_pdf_string(&title)); }
        if !state.is_empty() {
            if let Some(sn) = state_names(&state) {
                d.set("StateModel", "Review");
                d.set("State", sn);
            }
        }
        if !qr_out.is_empty() { d.set("QuadPoints", qr_out.iter().map(|&v| obj_f(v)).collect::<Vec<_>>()); }
        if kind == "line" || kind == "arrow" {
            if geom.points.len() >= 2 { d.set("L", vec![obj_f(geom.points[0][0]), obj_f(geom.points[0][1]), obj_f(geom.points[1][0]), obj_f(geom.points[1][1])]); }
        }
        if matches!(kind.as_str(), "polygon" | "polyline") {
            let mut v = Vec::new();
            for p in &geom.points { v.push(obj_f(p[0])); v.push(obj_f(p[1])); }
            d.set("Vertices", v);
        }
        if kind == "ink" {
            let list: Vec<Object> = geom.ink_paths.iter().map(|p| Object::Array(p.iter().flat_map(|q| [obj_f(q[0]), obj_f(q[1])]).collect())).collect();
            d.set("InkList", list);
        }
        d.set("AP", dictionary! { "N" => Object::Reference(ap_id) });
    }
    Ok(())
}

pub fn delete_pdf_annot(doc: &mut Document, id: &str) -> Result<(), String> {
    let target = parse_oid(id).ok_or_else(|| "无效的批注标识".to_string())?;
    let pages: Vec<(u32, ObjectId)> = doc.get_pages().into_iter().collect();
    // Collect reply ids pointing to target so we remove the whole thread cleanly.
    let mut to_remove: BTreeSet<ObjectId> = BTreeSet::new();
    to_remove.insert(target);
    for (_, page_id) in &pages {
        for entry in page_annots_raw(doc, *page_id) {
            let Some(oid) = entry.as_reference().ok() else { continue };
            let is_reply_of_target = doc.get_object(oid).ok().and_then(|o| o.as_dict().ok())
                .and_then(|d| d.get(b"IRT").ok().and_then(|r| r.as_reference().ok()))
                .map(|p| p == target).unwrap_or(false);
            if is_reply_of_target {
                to_remove.insert(oid);
            }
        }
    }
    for (_, page_id) in pages {
        let mut arr = page_annots_raw(doc, page_id);
        let before = arr.len();
        arr.retain(|e| !e.as_reference().ok().map(|r| to_remove.contains(&r)).unwrap_or(false));
        if arr.len() != before {
            write_page_annots(doc, page_id, arr);
        }
    }
    for oid in &to_remove {
        doc.delete_object(*oid);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank_doc(pages: usize) -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let mut kids = Vec::new();
        for _ in 0..pages {
            let cid = doc.add_object(Stream::new(dictionary! {}, b"q Q".to_vec()));
            let pid = doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => Object::Reference(pages_id),
                "MediaBox" => vec![Object::from(0), Object::from(0), Object::from(595), Object::from(842)],
                "Resources" => dictionary! {},
                "Contents" => Object::Reference(cid),
            });
            kids.push(Object::from(pid));
        }
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => kids, "Count" => pages as i64,
        }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        doc
    }

    fn reload(d: &Document) -> Document {
        Document::load_mem(&crate::save_to_bytes(d).unwrap()).unwrap()
    }

    #[test]
    fn add_and_list_all_main_kinds_roundtrip_with_chinese() {
        let mut doc = blank_doc(2);
        let kinds = ["highlight", "underline", "strikeout", "squiggly", "note", "freetext", "rect", "ellipse", "arrow", "polygon", "ink", "stamp", "redact"];
        for k in kinds {
            let mut s = NewAnnotSpec {
                page: 1, kind: k.into(), rect: [100.0, 600.0, 80.0, 20.0], text: "中文批注".into(),
                points: vec![[100.0, 600.0], [150.0, 630.0], [180.0, 605.0]],
                ink_paths: vec![vec![[105.0, 605.0], [120.0, 615.0], [135.0, 608.0]]],
                title: "审阅者".into(),
                ..Default::default()
            };
            if k == "freetext" { s.font_size = 11.0; }
            let id = add_pdf_annot(&mut doc, &s).unwrap();
            assert!(!id.is_empty());
        }
        let d = reload(&doc);
        let list = list_pdf_annots(&d);
        assert_eq!(list.len(), kinds.len(), "count mismatch: {list:#?}");
        assert!(list.iter().any(|a| a.subtype == "circle"), "circle subtype mapped");
        assert!(list.iter().any(|a| a.subtype == "arrow"), "arrow subtype mapped");
        assert!(list.iter().all(|a| a.pdf_subtype == "Redact" || a.pdf_subtype == "Stamp" || a.rect[2] >= 1.0));
        assert!(list.iter().all(|a| !a.contents.contains('?')));
        // Highlight AP uses Multiply blend mode and QuadPoints set.
        let hl = list.iter().find(|a| a.subtype == "highlight").unwrap();
        assert!(!hl.quads.is_empty() && !hl.quad_raw.is_empty());
        // Verify /Annots count on page 1 via lopdf directly.
        let p1 = d.get_object(d.get_pages()[&1]).unwrap().as_dict().unwrap();
        assert_eq!(p1.get(b"Annots").unwrap().as_array().unwrap().len(), kinds.len());
    }

    #[test]
    fn highlight_quadpoints_exact_and_update_move_resize_recolor() {
        let mut doc = blank_doc(1);
        let s = NewAnnotSpec {
            page: 1, kind: "highlight".into(), quad_raw: vec![10.0, 710.0, 50.0, 710.0, 10.0, 690.0, 50.0, 690.0],
            rect: [10.0, 690.0, 40.0, 20.0], color: [1.0, 0.9, 0.1], opacity: 0.5, text: "重点".into(),
            ..Default::default()
        };
        let id = add_pdf_annot(&mut doc, &s).unwrap();
        let mut patch = UpdateAnnotPatch {
            rect: Some([30.0, 710.0, 80.0, 40.0]),
            color: Some([0.2, 0.8, 0.3]),
            opacity: Some(0.6),
            state: Some("已接受".into()),
            text: Some("已核实".into()),
            ..Default::default()
        };
        update_pdf_annot(&mut doc, &id, &patch).unwrap();
        let d = reload(&doc);
        let items = list_pdf_annots(&d);
        assert_eq!(items.len(), 1);
        let it = &items[0];
        assert_eq!(it.rect[0], 30.0);
        assert_eq!(it.rect[2], 80.0);
        assert_eq!(it.color[1], 0.8);
        assert_eq!(it.contents, "已核实");
        assert_eq!(it.state, "已接受");
        assert_eq!(it.quad_raw[0], 30.0, "quad transformed with move/scale");
    }

    #[test]
    fn reply_thread_and_delete_cascade_cleanly() {
        let mut doc = blank_doc(1);
        let pid = add_pdf_annot(&mut doc, &NewAnnotSpec { page: 1, kind: "note".into(), text: "主批注".into(), ..Default::default() }).unwrap();
        let rid = add_annot_reply(&mut doc, &pid, "同意你的看法", "同事A").unwrap();
        let list = list_pdf_annots(&doc);
        assert_eq!(list.len(), 2);
        let rep = list.iter().find(|a| a.id == rid).unwrap();
        assert_eq!(rep.in_reply_to, pid);
        assert_eq!(rep.contents, "同意你的看法");

        delete_pdf_annot(&mut doc, &pid).unwrap();
        let d = reload(&doc);
        assert_eq!(list_pdf_annots(&d).len(), 0, "parent and reply removed cleanly");
    }

    #[test]
    fn preserves_existing_indirect_annots_array_when_adding() {
        let mut doc = blank_doc(1);
        let p1 = doc.get_pages()[&1];
        // Put an indirect /Annots array on page with an existing Square annot.
        let existing_id = add_pdf_annot(&mut doc, &NewAnnotSpec { page: 1, kind: "rect".into(), text: "原有".into(), ..Default::default() }).unwrap();
        let arr = page_annots_raw(&doc, p1);
        let arr_ref = doc.add_object(Object::Array(arr));
        doc.get_object_mut(p1).unwrap().as_dict_mut().unwrap().set("Annots", Object::Reference(arr_ref));

        let new_id = add_pdf_annot(&mut doc, &NewAnnotSpec { page: 1, kind: "circle".into(), text: "新增圆".into(), ..Default::default() }).unwrap();
        let d = reload(&doc);
        let list = list_pdf_annots(&d);
        assert_eq!(list.len(), 2, "existing reference-array annots preserved");
        assert!(list.iter().any(|a| a.id == existing_id) && list.iter().any(|a| a.id == new_id));
    }
}
