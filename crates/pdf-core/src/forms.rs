//! Complete AcroForm engine: read/write all standard field types with CJK-capable AP streams,
//! field designer CRUD, tab order, and XFDF/XML/CSV form data interchange.

use crate::annot_v2::{decode_pdf_string, make_pdf_string, oid_str, parse_oid};
use crate::font_embed::{self, TextRunSpec};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use quick_xml::events::Event;
use quick_xml::Reader;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

// PDF spec field flag constants (Table 226):
const FF_READONLY: i64 = 1;
const FF_REQUIRED: i64 = 2;
const FF_MULTILINE: i64 = 4096;
const FF_PASSWORD: i64 = 8192;
const FF_RADIO: i64 = 32768;
const FF_PUSHBUTTON: i64 = 65536;
const FF_COMBO: i64 = 131072;
const FF_EDIT: i64 = 262144;
const FF_MULTISELECT: i64 = 2_097_152;

fn set_ff(ff: i64, bit: i64, on: bool) -> i64 {
    if on { ff | bit } else { ff & !bit }
}

fn obj_f(v: f32) -> Object { Object::Real(v as f64) }

fn rect_arr(x: f32, y: f32, w: f32, h: f32) -> Vec<Object> {
    vec![obj_f(x), obj_f(y), obj_f(x + w), obj_f(y + h)]
}

fn parse_rect(d: &Dictionary) -> [f32; 4] {
    let arr = d.get(b"Rect").ok().and_then(|o| match o { Object::Array(a) => Some(a.clone()), Object::Reference(r) => None, _ => None });
    let arr = if arr.is_some() { arr } else { None };
    let Some(a) = arr else { return [0.0, 0.0, 100.0, 20.0] };
    if a.len() < 4 { return [0.0, 0.0, 100.0, 20.0]; }
    let n = |o: &Object| o.as_float().or_else(|_| o.as_i64().map(|v| v as f32)).unwrap_or(0.0);
    let (x0, x1) = (n(&a[0]).min(n(&a[2])), n(&a[0]).max(n(&a[2])));
    let (y0, y1) = (n(&a[1]).min(n(&a[3])), n(&a[1]).max(n(&a[3])));
    [x0, y0, (x1 - x0).max(1.0), (y1 - y0).max(1.0)]
}

fn resolve_obj<'a>(doc: &'a Document, o: &'a Object) -> Option<&'a Object> {
    match o {
        Object::Reference(r) => doc.get_object(*r).ok(),
        other => Some(other),
    }
}

fn dict_clone(doc: &Document, o: &Object) -> Option<Dictionary> {
    resolve_obj(doc, o)?.as_dict().ok().cloned()
}

fn acro_info(doc: &Document) -> Option<(ObjectId, Dictionary)> {
    let cat = doc.catalog().ok()?;
    let o = cat.get(b"AcroForm").ok()?;
    let id = o.as_reference().ok()?;
    let d = doc.get_object(id).ok()?.as_dict().ok()?.clone();
    Some((id, d))
}

fn parse_da_font_size(da: &str, fallback: f32) -> f32 {
    let toks: Vec<&str> = da.split_whitespace().collect();
    for i in 0..toks.len() {
        if toks[i] == "Tf" && i > 0 {
            if let Ok(v) = toks[i - 1].parse::<f32>() {
                if v > 0.0 { return v; }
            }
        }
    }
    fallback
}

fn parse_da_color(da: &str) -> [f32; 3] {
    let toks: Vec<&str> = da.split_whitespace().collect();
    for i in 0..toks.len() {
        if toks[i] == "rg" && i >= 3 {
            let r: Vec<f32> = toks[i - 3..i].iter().filter_map(|s| s.parse::<f32>().ok()).collect();
            if r.len() == 3 { return [r[0], r[1], r[2]]; }
        }
        if toks[i] == "g" && i >= 1 {
            if let Ok(v) = toks[i - 1].parse::<f32>() { return [v, v, v]; }
        }
    }
    [0.0, 0.0, 0.0]
}

fn field_kind(ft: &[u8], ff: i64) -> &'static str {
    match ft {
        b"Tx" => "text",
        b"Btn" => {
            if ff & FF_PUSHBUTTON != 0 { "button" }
            else if ff & FF_RADIO != 0 { "radio" }
            else { "checkbox" }
        }
        b"Ch" => {
            if ff & FF_COMBO != 0 { "combo" } else { "list" }
        }
        b"Sig" => "signature",
        _ => "text",
    }
}

fn export_value_of_widget(doc: &Document, wd: &Dictionary, fallback: &str) -> String {
    // Look in /AP /N dictionary keys != "Off"
    if let Ok(ap) = wd.get(b"AP") {
        if let Some(apd) = dict_clone(doc, ap) {
            if let Some(n) = apd.get(b"N").ok().and_then(|o| dict_clone(doc, o)) {
                for (k, _) in n.iter() {
                    if k.as_slice() != b"Off" {
                        return String::from_utf8_lossy(&k).into_owned();
                    }
                }
            }
        }
    }
    fallback.to_string()
}

struct WalkCtx {
    root_field_id: ObjectId,
    root_ft: Vec<u8>,
    root_ff: i64,
    root_v: Option<Object>,
    page_by_ref: HashMap<ObjectId, u32>,
    widget_page_map: HashMap<ObjectId, u32>,
    annot_order_in_page: HashMap<ObjectId, usize>,
}

fn build_widget_page_maps(doc: &Document) -> (HashMap<ObjectId, u32>, HashMap<ObjectId, usize>) {
    let mut pmap = HashMap::new();
    let mut amap = HashMap::new();
    for (pnum, pid) in doc.get_pages() {
        if let Ok(Object::Dictionary(d)) = doc.get_object(pid) {
            if let Some(arr) = d.get(b"Annots").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok()) {
                for (i, e) in arr.iter().enumerate() {
                    if let Ok(r) = e.as_reference() {
                        pmap.entry(r).or_insert(pnum);
                        amap.entry(r).or_insert(i);
                    }
                }
            }
        }
    }
    (pmap, amap)
}

fn opt_strings(doc: &Document, d: &Dictionary) -> Vec<String> {
    let Some(o) = d.get(b"Opt").ok() else { return Vec::new() };
    let Some(arr) = resolve_obj(doc, o).and_then(|x| x.as_array().ok()) else { return Vec::new() };
    arr.iter().map(|item| {
        if let Some(pair) = resolve_obj(doc, item).and_then(|x| x.as_array().ok()) {
            if pair.len() >= 2 { return decode_pdf_string(&pair[1]); }
        }
        decode_pdf_string(item)
    }).collect()
}

#[allow(clippy::too_many_arguments)]
fn walk_field(doc: &Document, oid: ObjectId, inherited_name: &str, inherited_ft: &[u8], inherited_ff: i64, inherited_v: Option<&Object>, depth: u32, visited: &mut HashSet<ObjectId>, ctx: &mut WalkCtx, out: &mut Vec<FormFieldInfo>) {
    if depth > 32 || !visited.insert(oid) {
        return;
    }
    let Some(d) = doc.get_object(oid).ok().and_then(|o| o.as_dict().ok()).cloned() else { return };
    let own_t = d.get(b"T").ok().map(decode_pdf_string).unwrap_or_default();
    let full_name = if own_t.is_empty() { inherited_name.to_string() } else if inherited_name.is_empty() { own_t.clone() } else { format!("{inherited_name}.{own_t}") };
    let ft = d.get(b"FT").ok().and_then(|o| o.as_name().ok()).map(|n| n.to_vec()).unwrap_or_else(|| inherited_ft.to_vec());
    let ff = d.get(b"Ff").ok().and_then(|o| o.as_i64().ok()).unwrap_or(inherited_ff);
    let v_obj = d.get(b"V").ok().cloned().or_else(|| inherited_v.cloned());

    // Merge effective FT/FF for root context.
    if ctx.root_ft.is_empty() && !ft.is_empty() { ctx.root_ft = ft.clone(); }
    if ctx.root_ff == 0 { ctx.root_ff = ff; }

    let kids: Vec<ObjectId> = d.get(b"Kids").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok())
        .map(|a| a.iter().filter_map(|x| x.as_reference().ok()).collect()).unwrap_or_default();

    let is_widget = d.get(b"Rect").is_ok() || d.get(b"Subtype").ok().and_then(|o| o.as_name().ok()) == Some(b"Widget");
    let page = ctx.page_by_ref.get(&oid).copied().or_else(|| {
        d.get(b"P").ok().and_then(|o| o.as_reference().ok()).and_then(|pr| ctx.page_by_ref.get(&pr).copied())
    }).unwrap_or(1);

    if is_widget {
        let kind = field_kind(&ft, ff);
        let name_for_item = if full_name.is_empty() { oid_str(ctx.root_field_id) } else { full_name.clone() };
        let val_str = v_obj.as_ref().map(decode_pdf_string).unwrap_or_default();
        let as_name = d.get(b"AS").ok().and_then(|o| o.as_name().ok()).map(|n| String::from_utf8_lossy(n).into_owned());
        let cur_check = as_name.clone().unwrap_or_else(|| {
            if let Some(vo) = &v_obj {
                if let Ok(n) = vo.as_name() { return String::from_utf8_lossy(n).into_owned(); }
            }
            val_str.clone()
        });
        let export_value = if kind == "checkbox" || kind == "radio" {
            export_value_of_widget(doc, &d, &ctx_name_fallback(kind))
        } else { val_str.clone() };
        let checked = if kind == "checkbox" || kind == "radio" {
            !cur_check.is_empty() && cur_check != "Off" && cur_check != "0"
        } else { false };
        let da = d.get(b"DA").ok().map(decode_pdf_string).unwrap_or_default();
        let rect = parse_rect(&d);
        let fallback_fs = (rect[3] * 0.55).clamp(8.0, 14.0);
        let font_size = parse_da_font_size(&da, fallback_fs);
        let font_color = parse_da_color(&da);
        let align = d.get(b"Q").ok().and_then(|o| o.as_i64().ok()).unwrap_or(0);
        out.push(FormFieldInfo {
            id: oid_str(ctx.root_field_id),
            widget_id: oid_str(oid),
            name: name_for_item,
            tooltip: d.get(b"TU").ok().map(decode_pdf_string).unwrap_or_default(),
            kind: kind.to_string(),
            value: val_str,
            checked,
            export_value,
            options: opt_strings(doc, &d),
            multiline: ff & FF_MULTILINE != 0,
            password: ff & FF_PASSWORD != 0,
            read_only: ff & FF_READONLY != 0,
            required: ff & FF_REQUIRED != 0,
            multi_select: ff & FF_MULTISELECT != 0,
            font_size,
            color: font_color,
            align,
            max_len: d.get(b"MaxLen").ok().and_then(|o| o.as_i64().ok()),
            rect,
            page,
            flags: ff,
            annot_flags: d.get(b"F").ok().and_then(|o| o.as_i64().ok()).unwrap_or(4),
        });
    }

    let next_v = v_obj.as_ref();
    for kid in kids {
        let kid_oid_is_parent_root = ctx.root_field_id != oid && ctx.root_field_id == kid;
        let _ = kid_oid_is_parent_root;
        walk_field(doc, kid, &full_name, &ft, ff, next_v, depth + 1, visited, ctx, out);
    }
}

fn ctx_name_fallback(kind: &str) -> String {
    if kind == "checkbox" { "Yes".into() } else { "Choice1".into() }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormFieldInfo {
    pub id: String,
    pub widget_id: String,
    pub name: String,
    pub tooltip: String,
    pub kind: String,
    pub value: String,
    pub checked: bool,
    pub export_value: String,
    pub options: Vec<String>,
    pub multiline: bool,
    pub password: bool,
    pub read_only: bool,
    pub required: bool,
    pub multi_select: bool,
    pub font_size: f32,
    pub color: [f32; 3],
    pub align: i64,
    pub max_len: Option<i64>,
    pub rect: [f32; 4],
    pub page: u32,
    pub flags: i64,
    pub annot_flags: i64,
}

pub fn list_form_fields(doc: &Document) -> Vec<FormFieldInfo> {
    let Some((_, acro)) = acro_info(doc) else { return Vec::new() };
    let Some(fields) = acro.get(b"Fields").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok()).cloned() else { return Vec::new() };
    let (page_by_ref, order_map) = {
        let (mut pbr, om) = build_widget_page_maps(doc);
        // also map page dict refs
        for (pnum, pid) in doc.get_pages() { pbr.entry(pid).or_insert(pnum); }
        (pbr, om)
    };
    let mut out = Vec::new();
    let mut visited = HashSet::new();
    for f in &fields {
        let Some(root_oid) = f.as_reference().ok() else { continue };
        let mut ctx = WalkCtx {
            root_field_id: root_oid, root_ft: Vec::new(), root_ff: 0, root_v: None,
            page_by_ref: page_by_ref.clone(), widget_page_map: page_by_ref.clone(), annot_order_in_page: order_map.clone(),
        };
        walk_field(doc, root_oid, "", b"", 0, None, 0, &mut visited, &mut ctx, &mut out);
    }
    // Stable order by page then page /Annots order.
    let order_of = |it: &FormFieldInfo| {
        parse_oid(&it.widget_id).and_then(|oid| order_map.get(&oid).copied()).unwrap_or(999_999)
    };
    out.sort_by(|a, b| (a.page, order_of(a)).cmp(&(b.page, order_of(b))));
    out
}

fn name_for_widget_target(doc: &Document, target_oid: ObjectId) -> String {
    let mut cur = target_oid;
    for _ in 0..32 {
        let Ok(Object::Dictionary(d)) = doc.get_object(cur) else { break };
        if let Ok(t) = d.get(b"T") {
            return decode_pdf_string(t);
        }
        if let Ok(Object::Reference(p)) = d.get(b"Parent") { cur = *p; continue; }
        break;
    }
    String::new()
}

fn find_root_field_id(doc: &Document, target_oid: ObjectId) -> Option<ObjectId> {
    let mut cur = target_oid;
    for _ in 0..32 {
        let d = doc.get_object(cur).ok()?.as_dict().ok()?;
        if d.get(b"FT").is_ok() || d.get(b"Parent").is_err() {
            return Some(cur);
        }
        if let Ok(Object::Reference(p)) = d.get(b"Parent") { cur = *p; continue; }
        break;
    }
    Some(cur)
}

fn set_flag_in_dict(d: &mut Dictionary, key: &str, bit: i64, on: bool) {
    let cur = d.get(key.as_bytes()).ok().and_then(|o| o.as_i64().ok()).unwrap_or(0);
    d.set(key, Object::from(set_ff(cur, bit, on)));
}

// ---------------------------------------------------------------- Appearance builders

fn form_xobj(doc: &mut Document, w: f32, h: f32, body: String, font_ref: Option<ObjectId>) -> ObjectId {
    let mut res = Dictionary::new();
    if let Some(fr) = font_ref {
        res.set("Font", dictionary! { "F0" => Object::Reference(fr) });
    }
    let dict = dictionary! {
        "Type" => "XObject", "Subtype" => "Form",
        "BBox" => rect_arr(0.0, 0.0, w.max(1.0), h.max(1.0)),
        "Resources" => Object::Dictionary(res),
    };
    let mut s = Stream::new(dict, body.into_bytes());
    s.compress().ok();
    doc.add_object(Object::Stream(s))
}

fn text_widget_ap(doc: &mut Document, w: f32, h: f32, display_text: &str, font_size: f32, color: [f32; 3], align: i64, multiline: bool, password: bool) -> ObjectId {
    let mut body = format!("q 1 1 1 rg 0 0 {} {} re f\n0.75 0.78 0.85 RG 0.8 w 0.5 0.5 {} {} re S Q\n", fmt3(w), fmt3(h), fmt3((w - 1.0).max(1.0)), fmt3((h - 1.0).max(1.0)));
    let shown = if password {
        "*".repeat(display_text.chars().count())
    } else {
        display_text.to_string()
    };
    if !shown.is_empty() {
        let fs = if font_size > 0.5 { font_size } else { (h * 0.5).clamp(7.0, 14.0) };
        let chars = font_embed::collect_chars(&[shown.as_str()]);
        let ef = font_embed::embed_cjk_font(doc, &chars, None).ok();
        if let Some(ef) = &ef {
            let mut lines: Vec<String> = Vec::new();
            if multiline {
                for raw in shown.split('\n') {
                    let mut cur = String::new();
                    for ch in raw.chars() {
                        if !cur.is_empty() && ef.measure(&format!("{cur}{ch}"), fs) > w - 8.0 {
                            lines.push(std::mem::take(&mut cur));
                            cur.push(ch);
                        } else { cur.push(ch); }
                    }
                    lines.push(cur);
                }
            } else {
                lines.push(shown.clone());
            }
            let mut runs = Vec::new();
            let base_y = if multiline { h - fs * 1.15 - 2.0 } else { ((h - fs) * 0.5 + fs * 0.18).max(2.0) };
            for (i, ln) in lines.iter().take(if multiline { 40 } else { 1 }).enumerate() {
                if ln.is_empty() { continue; }
                let lw = ef.measure(ln, fs);
                let x = match align {
                    1 => ((w - lw) * 0.5).max(2.0),
                    2 => (w - lw - 4.0).max(2.0),
                    _ => 4.0,
                };
                let y = base_y - i as f32 * fs * 1.25;
                if y < 1.0 && multiline { break; }
                runs.push(TextRunSpec { text: ln.clone(), x, y, font_size: fs, color, angle_deg: 0.0, invisible: false, target_width: None, gs: None });
            }
            body.push_str(&String::from_utf8_lossy(&font_embed::build_text_ops("F0", ef, &runs)));
        }
        return form_xobj(doc, w, h, body, ef.map(|f| f.font_ref));
    }
    form_xobj(doc, w, h, body, None)
}

fn fmt3(v: f32) -> String {
    if !v.is_finite() { return "0".into(); }
    let s = format!("{v:.3}");
    let t = s.trim_end_matches('0').trim_end_matches('.');
    if t.is_empty() || t == "-0" { "0".into() } else { t.to_string() }
}

fn checkbox_ap_pair(doc: &mut Document, w: f32, h: f32, export_name: &str, is_radio: bool) -> (ObjectId, ObjectId) {
    let border = format!("q 1 1 1 rg {} {} {} {} re f\n0.35 0.4 0.5 RG 1 w 0.8 0.8 {} {} re S Q\n", fmt3(1.0), fmt3(1.0), fmt3((w - 2.0).max(1.0)), fmt3((h - 2.0).max(1.0)), fmt3((w - 1.6).max(1.0)), fmt3((h - 1.6).max(1.0)));
    let off_id = form_xobj(doc, w, h, border.clone(), None);
    let mark = if is_radio {
        let (cx, cy, r) = (w * 0.5, h * 0.5, (w.min(h) * 0.28).max(2.0));
        let k = 0.5523 * r;
        format!("q 0.1 0.25 0.7 rg\n{} {} m\n{} {} {} {} {} {} c\n{} {} {} {} {} {} c\n{} {} {} {} {} {} c\n{} {} {} {} {} {} c\nf\nQ\n",
            fmt3(cx + r), fmt3(cy), fmt3(cx + r), fmt3(cy + k), fmt3(cx + k), fmt3(cy + r), fmt3(cx), fmt3(cy + r),
            fmt3(cx - k), fmt3(cy + r), fmt3(cx - r), fmt3(cy + k), fmt3(cx - r), fmt3(cy),
            fmt3(cx - r), fmt3(cy - k), fmt3(cx - k), fmt3(cy - r), fmt3(cx), fmt3(cy - r),
            fmt3(cx + k), fmt3(cy - r), fmt3(cx + r), fmt3(cy - k), fmt3(cx + r), fmt3(cy))
    } else {
        format!("q 0.08 0.25 0.72 RG {} w 1 J 1 j\n{} {} m\n{} {} l\n{} {} l\nS Q\n",
            fmt3((w.min(h) * 0.12).max(1.2)),
            fmt3(w * 0.22), fmt3(h * 0.5), fmt3(w * 0.43), fmt3(h * 0.25), fmt3(w * 0.82), fmt3(h * 0.78))
    };
    let on_id = form_xobj(doc, w, h, format!("{border}{mark}"), None);
    (on_id, off_id)
}

fn choice_ap(doc: &mut Document, w: f32, h: f32, text: &str, fs: f32, is_combo: bool) -> ObjectId {
    let mut body = format!("q 1 1 1 rg 0 0 {} {} re f\n0.7 0.75 0.82 RG 0.8 w 0.4 0.4 {} {} re S Q\n", fmt3(w), fmt3(h), fmt3(w - 0.8), fmt3(h - 0.8));
    if is_combo {
        body.push_str(&format!("q 0.92 0.94 0.97 rg {} 1 {} {} re f Q\n", fmt3(w - 15.0), fmt3(14.0), fmt3((h - 2.0).max(1.0))));
        body.push_str(&format!("q 0.2 0.2 0.2 rg\n{} {} m\n{} {} l\n{} {} l\nh\nf\nQ\n", fmt3(w - 11.5), fmt3(h * 0.58), fmt3(w - 9.0), fmt3(h * 0.36), fmt3(w - 6.5), fmt3(h * 0.58)));
    }
    if !text.is_empty() {
        let chars = font_embed::collect_chars(&[text]);
        if let Ok(ef) = font_embed::embed_cjk_font(doc, &chars, None) {
            let fsize = if fs > 0.5 { fs } else { (h * 0.45).clamp(8.0, 12.0) };
            let run = TextRunSpec { text: text.to_string(), x: 4.0, y: ((h - fsize) * 0.5 + fsize * 0.15).max(2.0), font_size: fsize, color: [0.05, 0.05, 0.05], angle_deg: 0.0, invisible: false, target_width: None, gs: None };
            body.push_str(&String::from_utf8_lossy(&font_embed::build_text_ops("F0", &ef, &[run])));
            return form_xobj(doc, w, h, body, Some(ef.font_ref));
        }
    }
    form_xobj(doc, w, h, body, None)
}

fn button_ap(doc: &mut Document, w: f32, h: f32, label: &str) -> ObjectId {
    let mut body = format!("q 0.86 0.91 0.99 rg 0 0 {} {} re f\n0.2 0.4 0.75 RG 1.2 w 0.6 0.6 {} {} re S Q\n", fmt3(w), fmt3(h), fmt3(w - 1.2), fmt3(h - 1.2));
    let chars = font_embed::collect_chars(&[label]);
    let mut fref = None;
    if let Ok(ef) = font_embed::embed_cjk_font(doc, &chars, None) {
        let fs = (h * 0.42).clamp(8.0, 13.0);
        let tw = ef.measure(label, fs);
        let run = TextRunSpec { text: label.to_string(), x: ((w - tw) * 0.5).max(2.0), y: ((h - fs) * 0.5 + fs * 0.2).max(2.0), font_size: fs, color: [0.09, 0.35, 0.74], angle_deg: 0.0, invisible: false, target_width: None, gs: None };
        body.push_str(&String::from_utf8_lossy(&font_embed::build_text_ops("F0", &ef, &[run])));
        fref = Some(ef.font_ref);
    }
    form_xobj(doc, w, h, body, fref)
}

fn attach_n_ap(doc: &mut Document, widget_oid: ObjectId, ap_obj: ObjectId, is_dict_state: Option<&str>) {
    if let Ok(Object::Dictionary(d)) = doc.get_object_mut(widget_oid) {
        if let Some(state) = is_dict_state {
            d.set("AP", dictionary! { "N" => dictionary! { state => Object::Reference(ap_obj), "Off" => Object::Reference(ap_obj) } });
            // Caller replaces full N dict properly below when Off differs.
        } else {
            d.set("AP", dictionary! { "N" => Object::Reference(ap_obj) });
        }
    }
}

fn set_btn_ap_states(doc: &mut Document, widget_oid: ObjectId, on_id: ObjectId, off_id: ObjectId, on_name: &str, current_on: bool) {
    if let Ok(Object::Dictionary(d)) = doc.get_object_mut(widget_oid) {
        d.set("AP", dictionary! { "N" => dictionary! { on_name => Object::Reference(on_id), "Off" => Object::Reference(off_id) } });
        d.set("AS", Object::Name(if current_on { on_name.as_bytes().to_vec() } else { b"Off".to_vec() }));
    }
}


fn ensure_dr_helv(doc: &mut Document, acro_id: ObjectId) {
    let (mut dr, mut fonts, has_helv) = {
        let ad = match doc.get_object(acro_id).ok().and_then(|o| o.as_dict().ok()) { Some(x) => x, None => return };
        let dr = ad.get(b"DR").ok().and_then(|o| dict_clone(doc, o)).unwrap_or_default();
        let fonts = dr.get(b"Font").ok().and_then(|o| dict_clone(doc, o)).unwrap_or_default();
        let has = fonts.get(b"Helv").is_ok();
        (dr, fonts, has)
    };
    if !has_helv {
        let helv = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" });
        fonts.set("Helv", Object::Reference(helv));
        dr.set("Font", Object::Dictionary(fonts));
        if let Ok(Object::Dictionary(ad)) = doc.get_object_mut(acro_id) {
            ad.set("DR", Object::Dictionary(dr));
            if ad.get(b"DA").is_err() { ad.set("DA", make_pdf_string("/Helv 0 Tf 0 g")); }
        }
    } else if let Ok(Object::Dictionary(ad)) = doc.get_object_mut(acro_id) {
        if ad.get(b"DA").is_err() { ad.set("DA", make_pdf_string("/Helv 0 Tf 0 g")); }
    }
}

fn ensure_acro(doc: &mut Document) -> (ObjectId, Dictionary) {
    if let Some((id, d)) = acro_info(doc) {
        return (id, d);
    }
    let id = doc.add_object(dictionary! { "Fields" => Object::Array(Vec::new()), "DA" => make_pdf_string("/Helv 0 Tf 0 g") });
    if let Ok(cat) = doc.catalog_mut() {
        cat.set("AcroForm", Object::Reference(id));
    }
    (id, doc.get_object(id).ok().and_then(|o| o.as_dict().ok()).cloned().unwrap_or_default())
}

fn acro_fields_vec(doc: &Document, acro: &Dictionary) -> Vec<Object> {
    acro.get(b"Fields").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok()).cloned().unwrap_or_default()
}

fn write_acro_fields(doc: &mut Document, acro_id: ObjectId, fields: Vec<Object>) {
    if let Ok(Object::Dictionary(d)) = doc.get_object_mut(acro_id) {
        // Keep inline array on AcroForm dict for maximum compatibility.
        d.set("Fields", Object::Array(fields));
    }
}

fn page_annots_vec(doc: &Document, page_id: ObjectId) -> Vec<Object> {
    doc.get_object(page_id).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"Annots").ok())
        .and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok()).cloned().unwrap_or_default()
}

fn write_page_annots(doc: &mut Document, page_id: ObjectId, arr: Vec<Object>) {
    let existing_ref = doc.get_object(page_id).ok().and_then(|o| o.as_dict().ok())
        .and_then(|d| d.get(b"Annots").ok().and_then(|o| o.as_reference().ok()));
    if let Some(arid) = existing_ref {
        if doc.get_object(arid).map(|o| o.as_array().is_ok()).unwrap_or(false) {
            doc.objects.insert(arid, Object::Array(arr));
            return;
        }
    }
    if let Ok(Object::Dictionary(d)) = doc.get_object_mut(page_id) {
        d.set("Annots", Object::Array(arr));
    }
}

fn push_widget_to_page(doc: &mut Document, page_id: ObjectId, widget_ref: Object) {
    let mut arr = page_annots_vec(doc, page_id);
    arr.push(widget_ref);
    write_page_annots(doc, page_id, arr);
}

fn widget_ids_for_field(doc: &Document, root_oid: ObjectId) -> Vec<ObjectId> {
    // Root field dict with /Rect itself is a widget, otherwise recurse /Kids with /Rect.
    let mut out = Vec::new();
    let mut stack = vec![root_oid];
    let mut seen = HashSet::new();
    while let Some(oid) = stack.pop() {
        if !seen.insert(oid) { continue; }
        let Some(d) = doc.get_object(oid).ok().and_then(|o| o.as_dict().ok()).cloned() else { continue };
        if d.get(b"Rect").is_ok() {
            out.push(oid);
        }
        if let Some(kids) = d.get(b"Kids").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok()).cloned() {
            for k in kids.into_iter().rev() {
                if let Ok(kid) = k.as_reference() { stack.push(kid); }
            }
        }
    }
    if out.is_empty() { out.push(root_oid); }
    out
}

fn full_field_name_of(doc: &Document, root_oid: ObjectId) -> String {
    let mut chain = Vec::new();
    let mut cur = root_oid;
    for _ in 0..32 {
        chain.push(cur);
        match doc.get_object(cur).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"Parent").ok().and_then(|p| p.as_reference().ok())) {
            Some(p) => cur = p,
            None => break,
        }
    }
    chain.reverse();
    let mut parts = Vec::new();
    for id in chain {
        if let Ok(d) = doc.get_object(id).and_then(|o| o.as_dict()) {
            if let Ok(t) = d.get(b"T") {
                let s = decode_pdf_string(t);
                if !s.is_empty() { parts.push(s); }
            }
        }
    }
    parts.join(".")
}

// ---------------------------------------------------------------- Public set values

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldSetItem {
    pub name: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub widget_id: String,
}

pub fn set_form_values(doc: &mut Document, items: &[FieldSetItem]) -> Result<usize, String> {
    if items.is_empty() { return Ok(0); }
    let infos = list_form_fields(doc);
    let mut affected_roots: BTreeSet<ObjectId> = BTreeSet::new();
    let mut applied = 0usize;

    for item in items {
        let matches: Vec<&FormFieldInfo> = infos.iter().filter(|f| {
            if !item.widget_id.is_empty() && f.widget_id == item.widget_id { return true; }
            f.name == item.name
        }).collect();
        if matches.is_empty() { continue; }
        for m in &matches { if let Some(oid) = parse_oid(&m.id) { affected_roots.insert(oid); } }
        let first = matches[0];
        let target_widget_oids: Vec<ObjectId> = matches.iter().filter_map(|m| parse_oid(&m.widget_id)).collect();

        match first.kind.as_str() {
            "text" => {
                let da_fs = first.font_size;
                let w = target_widget_oids.len().max(1);
                for (idx, woid) in target_widget_oids.iter().enumerate() {
                    let d = doc.get_object(*woid).ok().and_then(|o| o.as_dict().ok()).cloned().unwrap_or_default();
                    let rect = parse_rect(&d);
                    let mut vstr = item.value.clone();
                    if let Some(maxl) = first.max_len { if maxl > 0 { vstr = vstr.chars().take(maxl as usize).collect(); } }
                    let ap_id = text_widget_ap(doc, rect[2], rect[3], &vstr, da_fs, first.color, first.align, first.multiline, first.password);
                    attach_n_ap(doc, *woid, ap_id, None);
                    // Set /V on root field (and merged widget field itself).
                    if let Ok(Object::Dictionary(rd)) = doc.get_object_mut(parse_oid(&first.id).unwrap_or(*woid)) {
                        rd.set("V", make_pdf_string(&vstr));
                    }
                    if *woid != parse_oid(&first.id).unwrap_or(*woid) {
                        if let Ok(Object::Dictionary(wd)) = doc.get_object_mut(*woid) { wd.remove(b"V"); }
                    }
                    let _ = (idx, w);
                }
            }
            "checkbox" => {
                for woid in &target_widget_oids {
                    let d = doc.get_object(*woid).ok().and_then(|o| o.as_dict().ok()).cloned().unwrap_or_default();
                    let rect = parse_rect(&d);
                    let on_name = export_value_of_widget(doc, &d, &first.export_value);
                    let on_name = if on_name == "Off" || on_name.is_empty() { "Yes".to_string() } else { on_name };
                    let truthy = matches!(item.value.to_ascii_lowercase().as_str(), "true" | "1" | "yes" | "on" | "checked" | "on") || item.value == on_name;
                    let (on_ap, off_ap) = checkbox_ap_pair(doc, rect[2], rect[3], &on_name, false);
                    set_btn_ap_states(doc, *woid, on_ap, off_ap, &on_name, truthy);
                    let state = Object::Name(if truthy { on_name.as_bytes().to_vec() } else { b"Off".to_vec() });
                    let root = parse_oid(&first.id).unwrap_or(*woid);
                    if let Ok(Object::Dictionary(rd)) = doc.get_object_mut(root) { rd.set("V", state.clone()); }
                    if root != *woid {
                        if let Ok(Object::Dictionary(wd)) = doc.get_object_mut(*woid) { wd.set("V", state); }
                    }
                }
            }
            "radio" => {
                // Select kid whose export_value matches item.value (or matches index "0".."n"), Off others.
                let root = parse_oid(&first.id).unwrap_or_else(|| target_widget_oids[0]);
                let mut chosen_on = false;
                let mut chosen_export = String::from("Off");
                for (i, woid) in target_widget_oids.iter().enumerate() {
                    let d = doc.get_object(*woid).ok().and_then(|o| o.as_dict().ok()).cloned().unwrap_or_default();
                    let rect = parse_rect(&d);
                    let ev = export_value_of_widget(doc, &d, &format!("Choice{}", i + 1));
                    let is_selected = item.value != "Off" && (item.value == ev || item.value == (i as u32 + 1).to_string() || (item.value == "true" && target_widget_oids.len() == 1));
                    if is_selected { chosen_on = true; chosen_export = ev.clone(); }
                    let (on_ap, off_ap) = checkbox_ap_pair(doc, rect[2], rect[3], &ev, true);
                    set_btn_ap_states(doc, *woid, on_ap, off_ap, &ev, is_selected);
                }
                let state = Object::Name(chosen_export.as_bytes().to_vec());
                if let Ok(Object::Dictionary(rd)) = doc.get_object_mut(root) { rd.set("V", state); }
            }
            "combo" | "list" => {
                let vals: Vec<String> = if first.multi_select {
                    item.value.split('|').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
                } else { vec![item.value.clone()] };
                let root = parse_oid(&first.id).unwrap_or_else(|| target_widget_oids[0]);
                if first.multi_select && vals.len() > 1 {
                    let arr: Vec<Object> = vals.iter().map(|v| make_pdf_string(v)).collect();
                    if let Ok(Object::Dictionary(rd)) = doc.get_object_mut(root) { rd.set("V", Object::Array(arr)); }
                } else {
                    if let Ok(Object::Dictionary(rd)) = doc.get_object_mut(root) { rd.set("V", make_pdf_string(&vals[0])); }
                }
                // Build /I indices based on options order if matched.
                let opts = &first.options;
                let mut idxs: Vec<Object> = vals.iter().filter_map(|v| opts.iter().position(|o| o == v)).map(|i| Object::from(i as i64)).collect();
                idxs.sort_by(|a, b| a.as_i64().unwrap_or(0).cmp(&b.as_i64().unwrap_or(0)));
                if !idxs.is_empty() {
                    if let Ok(Object::Dictionary(rd)) = doc.get_object_mut(root) { rd.set("I", Object::Array(idxs)); }
                } else {
                    if let Ok(Object::Dictionary(rd)) = doc.get_object_mut(root) { rd.remove(b"I"); }
                }
                for woid in &target_widget_oids {
                    let d = doc.get_object(*woid).ok().and_then(|o| o.as_dict().ok()).cloned().unwrap_or_default();
                    let rect = parse_rect(&d);
                    let disp = vals.first().cloned().unwrap_or_default();
                    let ap = choice_ap(doc, rect[2], rect[3], &disp, first.font_size, first.kind == "combo");
                    attach_n_ap(doc, *woid, ap, None);
                }
            }
            _ => {} // button / signature value set skipped here (button action handled by UI/JS layer)
        }
        applied += 1;
    }

    for oid in affected_roots { let _ = oid; }
    if let Some((acro_id, _)) = acro_info(doc) { ensure_dr_helv(doc, acro_id); }
    Ok(applied)
}

pub fn reset_form_fields(doc: &mut Document) -> Result<usize, String> {
    let infos = list_form_fields(doc);
    let mut reset_items = Vec::new();
    let mut seen_fields = HashSet::new();
    for f in &infos {
        let root_oid = match parse_oid(&f.id) { Some(o) => o, None => continue };
        let default_val = doc.get_object(root_oid).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"DV").ok().cloned());
        let dv_str = default_val.as_ref().map(|o| match o {
            Object::Name(n) => String::from_utf8_lossy(n).into_owned(),
            _ => decode_pdf_string(o),
        }).unwrap_or_else(|| if f.kind == "checkbox" || f.kind == "radio" { "Off".into() } else { String::new() });
        let key = format!("{}", root_oid.0);
        if f.kind != "checkbox" || seen_fields.insert(key) {
            reset_items.push(FieldSetItem { name: f.name.clone(), value: dv_str, widget_id: f.widget_id.clone() });
        }
    }
    set_form_values(doc, &reset_items)
}

// ---------------------------------------------------------------- Field creation & CRUD

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewFieldSpec {
    pub page: u32,
    pub name: String,
    pub kind: String,
    pub rect: [f32; 4],
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub export_value: String,
    #[serde(default)]
    pub tooltip: String,
    #[serde(default)]
    pub multiline: bool,
    #[serde(default)]
    pub password: bool,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub editable: bool,
    #[serde(default = "default_font_size_opt")]
    pub font_size: f32,
}

fn default_font_size_opt() -> f32 { 12.0 }

fn find_existing_radio_root(doc: &Document, name: &str) -> Option<ObjectId> {
    let (acro_id, acro) = acro_info(doc)?;
    let _ = acro_id;
    let fields = acro_fields_vec(doc, &acro);
    for f in fields {
        let Some(oid) = f.as_reference().ok() else { continue };
        let Some(d) = doc.get_object(oid).ok().and_then(|o| o.as_dict().ok()) else { continue };
        let t = d.get(b"T").ok().map(decode_pdf_string).unwrap_or_default();
        let ft = d.get(b"FT").ok().and_then(|o| o.as_name().ok());
        let ff = d.get(b"Ff").ok().and_then(|o| o.as_i64().ok()).unwrap_or(0);
        if t == name && ft == Some(b"Btn".as_slice()) && ff & FF_RADIO != 0 {
            return Some(oid);
        }
    }
    None
}

pub fn add_form_field_v2(doc: &mut Document, spec: &NewFieldSpec) -> Result<String, String> {
    if spec.name.trim().is_empty() && spec.kind != "radio" {
        return Err("字段名称不能为空".into());
    }
    let page_id = *doc.get_pages().get(&spec.page).ok_or_else(|| format!("页码 {} 不存在", spec.page))?;
    let (acro_id, mut acro) = ensure_acro(doc);
    let [x, y, w, h] = spec.rect;
    let (w, h) = (w.max(6.0), h.max(6.0));
    let font_size = if spec.font_size > 0.0 { spec.font_size } else { 11.0 };

    // Handle radio group kid into existing root field if same group name exists.
    if spec.kind == "radio" {
        if let Some(rid) = find_existing_radio_root(doc, &spec.name) {
            let ev = if spec.export_value.is_empty() { format!("Choice{}", spec.value.len() + 1) } else { spec.export_value.clone() };
            let ev = if spec.export_value.is_empty() { "OptA".to_string() } else { ev };
            // Make export value deterministic unique among siblings.
            let kid_count = doc.get_object(rid).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"Kids").ok()).and_then(|o| o.as_array().ok()).map(|a| a.len()).unwrap_or(0);
            let ev = if spec.export_value.is_empty() { format!("Choice{}", kid_count + 1) } else { ev };
            let (on_ap, off_ap) = checkbox_ap_pair(doc, w, h, &ev, true);
            let mut kd = dictionary! {
                "Type" => "Annot", "Subtype" => "Widget", "FT" => "Btn",
                "Rect" => rect_arr(x, y, w, h), "F" => Object::from(4i64), "P" => Object::Reference(page_id),
                "Parent" => Object::Reference(rid), "AS" => "Off",
                "AP" => dictionary! { "N" => dictionary! { ev.as_str() => Object::Reference(on_ap), "Off" => Object::Reference(off_ap) } },
            };
            if !spec.tooltip.is_empty() { kd.set("TU", make_pdf_string(&spec.tooltip)); }
            let kid_id = doc.add_object(Object::Dictionary(kd));
            let mut ks: Vec<Object> = doc.get_object(rid).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"Kids").ok()).and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok()).cloned().unwrap_or_default();
            if let Ok(Object::Dictionary(rd)) = doc.get_object_mut(rid) {
                ks.push(Object::Reference(kid_id));
                rd.set("Kids", Object::Array(ks));
            }
            push_widget_to_page(doc, page_id, Object::Reference(kid_id));
            ensure_dr_helv(doc, acro_id);
            return Ok(oid_str(kid_id));
        }
    }

    let mut fields = acro_fields_vec(doc, &acro);
    let mut ff: i64 = 0;
    if spec.read_only { ff = set_ff(ff, FF_READONLY, true); }
    if spec.required { ff = set_ff(ff, FF_REQUIRED, true); }

    let oid = match spec.kind.as_str() {
        "checkbox" => {
            let on_name = if spec.export_value.is_empty() { "Yes".to_string() } else { spec.export_value.clone() };
            let (on_ap, off_ap) = checkbox_ap_pair(doc, w, h, &on_name, false);
            let on = matches!(spec.value.as_str(), "1" | "true" | "True" | "yes" | "on" | "Yes");
            let st = if on { on_name.as_str() } else { "Off" };
            let mut d = dictionary! {
                "Type" => "Annot", "Subtype" => "Widget", "FT" => "Btn", "T" => make_pdf_string(&spec.name),
                "Rect" => rect_arr(x, y, w, h), "F" => Object::from(4i64), "P" => Object::Reference(page_id), "Ff" => Object::from(ff),
                "V" => Object::Name(st.as_bytes().to_vec()), "AS" => Object::Name(st.as_bytes().to_vec()),
                "AP" => dictionary! { "N" => dictionary! { on_name.as_str() => Object::Reference(on_ap), "Off" => Object::Reference(off_ap) } },
            };
            if !spec.tooltip.is_empty() { d.set("TU", make_pdf_string(&spec.tooltip)); }
            doc.add_object(Object::Dictionary(d))
        }
        "radio" => {
            let ev = if spec.export_value.is_empty() { "Choice1".to_string() } else { spec.export_value.clone() };
            ff = set_ff(ff, FF_RADIO, true);
            let (on_ap, off_ap) = checkbox_ap_pair(doc, w, h, &ev, true);
            let mut d = dictionary! {
                "Type" => "Annot", "Subtype" => "Widget", "FT" => "Btn", "T" => make_pdf_string(&spec.name),
                "Rect" => rect_arr(x, y, w, h), "F" => Object::from(4i64), "P" => Object::Reference(page_id), "Ff" => Object::from(ff),
                "V" => "Off", "AS" => "Off",
                "AP" => dictionary! { "N" => dictionary! { ev.as_str() => Object::Reference(on_ap), "Off" => Object::Reference(off_ap) } },
            };
            if !spec.tooltip.is_empty() { d.set("TU", make_pdf_string(&spec.tooltip)); }
            doc.add_object(Object::Dictionary(d))
        }
        "combo" | "list" => {
            if spec.kind == "combo" { ff = set_ff(ff, FF_COMBO, true); if spec.editable { ff = set_ff(ff, FF_EDIT, true); } }
            let opt_objs: Vec<Object> = spec.options.iter().map(|s| make_pdf_string(s)).collect();
            let disp = spec.options.iter().find(|o| **o == spec.value).cloned().unwrap_or_else(|| spec.value.clone());
            let ap = choice_ap(doc, w, h, &disp, font_size, spec.kind == "combo");
            let mut d = dictionary! {
                "Type" => "Annot", "Subtype" => "Widget", "FT" => "Ch", "T" => make_pdf_string(&spec.name),
                "Rect" => rect_arr(x, y, w, h), "F" => Object::from(4i64), "P" => Object::Reference(page_id), "Ff" => Object::from(ff),
                "Opt" => Object::Array(opt_objs), "V" => make_pdf_string(&spec.value), "DA" => make_pdf_string(&format!("/Helv {} Tf 0 g", fmt3(font_size))),
                "AP" => dictionary! { "N" => Object::Reference(ap) },
            };
            if !spec.tooltip.is_empty() { d.set("TU", make_pdf_string(&spec.tooltip)); }
            doc.add_object(Object::Dictionary(d))
        }
        "button" => {
            ff = set_ff(ff, FF_PUSHBUTTON, true);
            let label = if spec.value.is_empty() { if spec.tooltip.is_empty() { "按钮" } else { spec.tooltip.as_str() } } else { spec.value.as_str() };
            let ap = button_ap(doc, w, h, label);
            let mut d = dictionary! {
                "Type" => "Annot", "Subtype" => "Widget", "FT" => "Btn", "T" => make_pdf_string(&spec.name),
                "Rect" => rect_arr(x, y, w, h), "F" => Object::from(4i64), "P" => Object::Reference(page_id), "Ff" => Object::from(ff),
                "MK" => dictionary! { "CA" => make_pdf_string(label) },
                "AP" => dictionary! { "N" => Object::Reference(ap) },
            };
            if !spec.tooltip.is_empty() { d.set("TU", make_pdf_string(&spec.tooltip)); }
            doc.add_object(Object::Dictionary(d))
        }
        "signature" => {
            let ap = text_widget_ap(doc, w, h, "（数字签名域）", font_size, [0.4, 0.4, 0.4], 1, false, false);
            let mut d = dictionary! {
                "Type" => "Annot", "Subtype" => "Widget", "FT" => "Sig", "T" => make_pdf_string(&spec.name),
                "Rect" => rect_arr(x, y, w, h), "F" => Object::from(4i64), "P" => Object::Reference(page_id),
                "AP" => dictionary! { "N" => Object::Reference(ap) },
            };
            if !spec.tooltip.is_empty() { d.set("TU", make_pdf_string(&spec.tooltip)); }
            doc.add_object(Object::Dictionary(d))
        }
        _ => {
            // text field
            if spec.multiline { ff = set_ff(ff, FF_MULTILINE, true); }
            if spec.password { ff = set_ff(ff, FF_PASSWORD, true); }
            let ap = text_widget_ap(doc, w, h, &spec.value, font_size, [0.0, 0.0, 0.0], 0, spec.multiline, spec.password);
            let mut d = dictionary! {
                "Type" => "Annot", "Subtype" => "Widget", "FT" => "Tx", "T" => make_pdf_string(&spec.name),
                "Rect" => rect_arr(x, y, w, h), "F" => Object::from(4i64), "P" => Object::Reference(page_id), "Ff" => Object::from(ff),
                "DA" => make_pdf_string(&format!("/Helv {} Tf 0 g", fmt3(font_size))),
                "V" => make_pdf_string(&spec.value),
                "AP" => dictionary! { "N" => Object::Reference(ap) },
            };
            if !spec.value.is_empty() { d.set("DV", make_pdf_string(&spec.value)); }
            if !spec.tooltip.is_empty() { d.set("TU", make_pdf_string(&spec.tooltip)); }
            doc.add_object(Object::Dictionary(d))
        }
    };

    fields.push(Object::Reference(oid));
    write_acro_fields(doc, acro_id, fields);
    push_widget_to_page(doc, page_id, Object::Reference(oid));
    ensure_dr_helv(doc, acro_id);
    Ok(oid_str(oid))
}

/// Compatibility wrapper matching legacy `add_form_field` semantics (text/checkbox).
pub fn add_form_field_compat(doc: &mut Document, page: u32, name: &str, kind: &str, rect: [f32; 4], value: &str) -> crate::Result<()> {
    let spec = NewFieldSpec {
        page, name: name.to_string(),
        kind: if kind == "checkbox" { "checkbox".into() } else { "text".into() },
        rect, value: value.to_string(), options: Vec::new(), export_value: "Yes".into(), tooltip: String::new(),
        multiline: false, password: false, required: false, read_only: false, editable: false, font_size: 11.0,
    };
    add_form_field_v2(doc, &spec).map(|_| ()).map_err(|e| crate::PdfError::msg(e))
}

/// Legacy fill_form compatibility (HashMap name -> value).
pub fn fill_form_compat(doc: &mut Document, values: &HashMap<String, String>) -> crate::Result<usize> {
    let items: Vec<FieldSetItem> = values.iter().map(|(k, v)| FieldSetItem { name: k.clone(), value: v.clone(), widget_id: String::new() }).collect();
    set_form_values(doc, &items).map_err(|e| crate::PdfError::msg(e))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldPatch {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub tooltip: Option<String>,
    #[serde(default)]
    pub rect: Option<[f32; 4]>,
    #[serde(default)]
    pub required: Option<bool>,
    #[serde(default)]
    pub read_only: Option<bool>,
    #[serde(default)]
    pub multiline: Option<bool>,
    #[serde(default)]
    pub password: Option<bool>,
    #[serde(default)]
    pub font_size: Option<f32>,
    #[serde(default)]
    pub options: Option<Vec<String>>,
}

pub fn update_field_props(doc: &mut Document, target_id: &str, patch: &FieldPatch) -> Result<(), String> {
    let target_oid = parse_oid(target_id).ok_or_else(|| "无效的字段标识".to_string())?;
    if doc.get_object(target_oid).is_err() { return Err("字段不存在".into()); }
    let root_oid = find_root_field_id(doc, target_oid).unwrap_or(target_oid);
    let name_field_oid = if doc.get_object(target_oid).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"T").ok()).is_some() { target_oid } else { root_oid };

    if let Some(name) = &patch.name {
        let nm = make_pdf_string(name);
        if let Ok(Object::Dictionary(d)) = doc.get_object_mut(name_field_oid) { d.set("T", nm); }
    }
    if let Some(tt) = &patch.tooltip {
        let tu = make_pdf_string(tt);
        if let Ok(Object::Dictionary(d)) = doc.get_object_mut(target_oid) { d.set("TU", tu); }
    }
    // Update /Ff flags on root (and field dict if different).
    for oid in [root_oid, target_oid] {
        if let Ok(Object::Dictionary(d)) = doc.get_object_mut(oid) {
            if let Some(v) = patch.required { set_flag_in_dict(d, "Ff", FF_REQUIRED, v); }
            if let Some(v) = patch.read_only { set_flag_in_dict(d, "Ff", FF_READONLY, v); }
            if let Some(v) = patch.multiline { set_flag_in_dict(d, "Ff", FF_MULTILINE, v); }
            if let Some(v) = patch.password { set_flag_in_dict(d, "Ff", FF_PASSWORD, v); }
        }
    }
    if let Some(opts) = &patch.options {
        let arr = Object::Array(opts.iter().map(|s| make_pdf_string(s)).collect());
        if let Ok(Object::Dictionary(d)) = doc.get_object_mut(root_oid) { d.set("Opt", arr); }
    }

    // Rect move/resize on target widget(s), and rebuild AP via re-applying current value.
    let widgets = if patch.rect.is_some() { widget_ids_for_field(doc, target_oid) } else { Vec::new() };
    if let Some(r) = patch.rect {
        for woid in &widgets {
            if let Ok(Object::Dictionary(d)) = doc.get_object_mut(*woid) { d.set("Rect", rect_arr(r[0], r[1], r[2].max(4.0), r[3].max(4.0))); }
        }
    }
    // Rebuild appearances by re-setting current value(s) for root field name.
    let full_name = full_field_name_of(doc, root_oid);
    let infos = list_form_fields(doc);
    if let Some(cur) = infos.iter().find(|f| f.id == oid_str(root_oid) || f.widget_id == target_id).cloned() {
        let new_fs = patch.font_size.unwrap_or(cur.font_size);
        // Update font size in DA string too.
        if patch.font_size.is_some() {
            for woid in widget_ids_for_field(doc, root_oid) {
                if let Ok(Object::Dictionary(d)) = doc.get_object_mut(woid) {
                    d.set("DA", make_pdf_string(&format!("/Helv {} Tf 0 g", fmt3(new_fs))));
                }
            }
        }
        if patch.rect.is_some() || patch.font_size.is_some() || patch.multiline.is_some() || patch.password.is_some() || patch.options.is_some() {
            let cur_val = if cur.kind == "checkbox" || cur.kind == "radio" {
                infos.iter().filter(|f| f.id == cur.id).map(|f| if f.checked { f.export_value.clone() } else { "Off".to_string() }).collect::<Vec<_>>().join(",")
            } else { cur.value.clone() };
            let _ = cur_val;
            // Direct AP rebuild on widgets to preserve per-widget checked states.
            for w in infos.iter().filter(|f| f.id == cur.id) {
                let wd = doc.get_object(parse_oid(&w.widget_id).unwrap_or(root_oid)).ok().and_then(|o| o.as_dict().ok()).cloned().unwrap_or_default();
                let r = parse_rect(&wd);
                match w.kind.as_str() {
                    "text" => {
                        let cur_text = doc.get_object(root_oid).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"V").ok()).map(decode_pdf_string).unwrap_or_else(|| w.value.clone());
                        let ap = text_widget_ap(doc, r[2], r[3], &cur_text, new_fs, w.color, w.align, w.multiline, w.password);
                        if let Some(woid) = parse_oid(&w.widget_id) { attach_n_ap(doc, woid, ap, None); }
                    }
                    "checkbox" | "radio" => {
                        let ev = if w.export_value.is_empty() { "Yes".into() } else { w.export_value.clone() };
                        let (on_ap, off_ap) = checkbox_ap_pair(doc, r[2], r[3], &ev, w.kind == "radio");
                        if let Some(woid) = parse_oid(&w.widget_id) { set_btn_ap_states(doc, woid, on_ap, off_ap, &ev, w.checked); }
                    }
                    "combo" | "list" => {
                        let ap = choice_ap(doc, r[2], r[3], &w.value, new_fs, w.kind == "combo");
                        if let Some(woid) = parse_oid(&w.widget_id) { attach_n_ap(doc, woid, ap, None); }
                    }
                    _ => {}
                }
            }
        }
    }
    let _ = full_name;
    Ok(())
}

pub fn delete_form_field(doc: &mut Document, target_id: &str) -> Result<(), String> {
    let target_oid = parse_oid(target_id).ok_or_else(|| "无效的字段标识".to_string())?;
    if doc.get_object(target_oid).is_err() { return Err("字段不存在".into()); }
    let root_oid = find_root_field_id(doc, target_oid).unwrap_or(target_oid);

    // Remove target from page /Annots.
    for (_, page_id) in doc.get_pages().into_iter().collect::<Vec<_>>() {
        let mut arr = page_annots_vec(doc, page_id);
        let before = arr.len();
        arr.retain(|e| e.as_reference().ok() != Some(target_oid));
        if arr.len() != before { write_page_annots(doc, page_id, arr); }
    }

    // Remove from parent /Kids if a child widget.
    let parent_ref = doc.get_object(target_oid).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"Parent").ok().and_then(|p| p.as_reference().ok()));
    if let Some(pid) = parent_ref {
        if let Some(d) = doc.get_object(pid).ok().and_then(|o| o.as_dict().ok()) {
            if let Ok(Object::Array(arr)) = d.get(b"Kids") {
                let mut arr = arr.clone();
                arr.retain(|e| e.as_reference().ok() != Some(target_oid));
                let empty = arr.is_empty();
                if let Ok(Object::Dictionary(pd)) = doc.get_object_mut(pid) {
                    pd.set("Kids", Object::Array(arr));
                    if empty { pd.remove(b"Kids"); }
                }
            }
        }
    }

    // Determine if root field now has any remaining widgets.
    let root_is_target = root_oid == target_oid;
    let remaining_kids = doc.get_object(root_oid).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"Kids").ok()).and_then(|o| o.as_array().ok()).map(|a| a.len()).unwrap_or(0);
    if root_is_target || remaining_kids == 0 {
        if let Some((acro_id, acro)) = acro_info(doc) {
            let mut fields = acro_fields_vec(doc, &acro);
            fields.retain(|e| e.as_reference().ok() != Some(root_oid) && e.as_reference().ok() != Some(target_oid));
            write_acro_fields(doc, acro_id, fields);
        }
        // Also remove root merged widget from page /Annots.
        for (_, page_id) in doc.get_pages().into_iter().collect::<Vec<_>>() {
            let mut arr = page_annots_vec(doc, page_id);
            let before = arr.len();
            arr.retain(|e| e.as_reference().ok() != Some(root_oid));
            if arr.len() != before { write_page_annots(doc, page_id, arr); }
        }
    }
    doc.prune_objects();
    Ok(())
}

/// Reorder Widget entries in a page's `/Annots` array to define tab order.
pub fn set_page_tab_order(doc: &mut Document, page: u32, ordered_widget_ids: &[String]) -> Result<(), String> {
    let page_id = *doc.get_pages().get(&page).ok_or_else(|| format!("页码 {page} 不存在"))?;
    let mut arr = page_annots_vec(doc, page_id);
    let wanted: Vec<ObjectId> = ordered_widget_ids.iter().filter_map(|s| parse_oid(s)).collect();
    let mut reordered: Vec<Object> = Vec::new();
    for oid in &wanted {
        if let Some(pos) = arr.iter().position(|e| e.as_reference().ok() == Some(*oid)) {
            reordered.push(arr.remove(pos));
        }
    }
    reordered.extend(arr);
    write_page_annots(doc, page_id, reordered);
    // Use PDF 2.0 annotation order tab setting so viewers honor the array order.
    if let Ok(Object::Dictionary(pd)) = doc.get_object_mut(page_id) {
        pd.set("Tabs", "A");
    }
    Ok(())
}

// ---------------------------------------------------------------- Form data XFDF / CSV import-export

pub fn export_form_data_xfdf(doc: &Document) -> String {
    let items = list_form_fields(doc);
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<xfdf xmlns=\"http://ns.adobe.com/xfdf/\" xml:space=\"preserve\">\n<fields>\n");
    let mut done: HashSet<String> = HashSet::new();
    for f in items {
        if f.kind == "button" || f.kind == "signature" { continue; }
        if !done.insert(f.name.clone()) { continue; }
        let val = if f.kind == "checkbox" { if f.checked { f.export_value.as_str() } else { "Off" } } else { f.value.as_str() };
        out.push_str(&format!("<field name=\"{}\"><value>{}</value></field>\n", xml_escape(&f.name), xml_escape(val)));
    }
    out.push_str("</fields>\n</xfdf>\n");
    out
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub fn import_form_data_xfdf(doc: &mut Document, xml: &str) -> Result<usize, String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut cur_field: Option<(String, Vec<String>, String)> = None; // (name, values, buf)
    let mut in_value = false;
    let mut pairs: Vec<(String, String)> = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                let tag = e.name().as_ref().to_string();
                let local = tag.rsplit(':').next().unwrap_or(&tag).to_string();
                if local == "field" {
                    let mut name = String::new();
                    for at in e.attributes() {
                        if let Ok(a) = at {
                            if a.key.as_ref() == "name" {
                                name = a.unescape_value().map(|c| c.into_owned()).unwrap_or_default();
                            }
                        }
                    }
                    cur_field = Some((name, Vec::new(), String::new()));
                } else if local == "value" {
                    in_value = true;
                }
            }
            Ok(Event::Text(ref t)) => {
                if in_value {
                    if let Some((_, _, buf)) = cur_field.as_mut() {
                        buf.push_str(AsRef::<str>::as_ref(t));
                    }
                }
            }
            Ok(Event::GeneralRef(ref r)) => {
                if in_value {
                    let ent: &str = AsRef::<str>::as_ref(r);
                    let s = match ent { "amp" => "&", "lt" => "<", "gt" => ">", "quot" => "\"", "apos" => "'", _ => "" };
                    if !s.is_empty() {
                        if let Some((_, _, buf)) = cur_field.as_mut() { buf.push_str(s); }
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                let tag = e.name().as_ref().to_string();
                let local = tag.rsplit(':').next().unwrap_or(&tag).to_string();
                if local == "value" {
                    in_value = false;
                    if let Some((_, vals, buf)) = cur_field.as_mut() {
                        vals.push(std::mem::take(buf).trim().to_string());
                    }
                } else if local == "field" {
                    if let Some((name, vals, _)) = cur_field.take() {
                        if !name.is_empty() { pairs.push((name, vals.join("|"))); }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => return Err(format!("XFDF 表单数据解析失败: {err}")),
            _ => {}
        }
    }
    let items: Vec<FieldSetItem> = pairs.into_iter().map(|(name, value)| FieldSetItem { name, value, widget_id: String::new() }).collect();
    set_form_values(doc, &items)
}

pub fn export_form_csv(doc: &Document) -> String {
    let mut out = String::from("field_name,value\n");
    let mut done: HashSet<String> = HashSet::new();
    for f in list_form_fields(doc) {
        if !done.insert(f.name.clone()) { continue; }
        let val = if f.kind == "checkbox" { if f.checked { f.export_value.clone() } else { "Off".into() } } else { f.value.clone() };
        out.push_str(&format!("{},{}\n", csv_quote(&f.name), csv_quote(&val)));
    }
    out
}

fn csv_quote(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else { s.to_string() }
}

fn parse_csv_line(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_q = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if in_q {
            if c == '"' {
                if chars.peek() == Some(&'"') { cur.push('"'); chars.next(); } else { in_q = false; }
            } else { cur.push(c); }
        } else if c == '"' {
            in_q = true;
        } else if c == ',' {
            out.push(std::mem::take(&mut cur));
        } else { cur.push(c); }
    }
    out.push(cur);
    out
}

pub fn import_form_csv(doc: &mut Document, csv: &str) -> Result<usize, String> {
    let mut items = Vec::new();
    for (idx, line) in csv.lines().enumerate() {
        if line.trim().is_empty() { continue; }
        let cols = parse_csv_line(line);
        if cols.len() >= 2 {
            if idx == 0 && matches!(cols[0].trim().to_ascii_lowercase().as_str(), "field_name" | "name" | "field") {
                continue;
            }
            items.push(FieldSetItem { name: cols[0].trim().to_string(), value: cols[1].clone(), widget_id: String::new() });
        }
    }
    set_form_values(doc, &items)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc_with_form() -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let mut kids = Vec::new();
        for _ in 0..2 {
            let cid = doc.add_object(Stream::new(dictionary! {}, b"q Q".to_vec()));
            let pid = doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => Object::Reference(pages_id),
                "MediaBox" => vec![Object::from(0), Object::from(0), Object::from(595), Object::from(842)],
                "Resources" => dictionary! {},
                "Contents" => Object::Reference(cid),
            });
            kids.push(Object::from(pid));
        }
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 2 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        doc
    }

    fn spec(name: &str, kind: &str, rect: [f32; 4]) -> NewFieldSpec {
        NewFieldSpec {
            page: 1, name: name.into(), kind: kind.into(), rect, value: String::new(), options: Vec::new(),
            export_value: String::new(), tooltip: "提示".into(), multiline: false, password: false, required: false,
            read_only: false, editable: false, font_size: 12.0,
        }
    }

    #[test]
    fn create_and_fill_all_field_types_with_chinese_values() {
        let mut doc = doc_with_form();
        add_form_field_v2(&mut doc, &NewFieldSpec { value: "初始".into(), multiline: true, ..spec("student_name", "text", [50.0, 700.0, 200.0, 30.0]) }).unwrap();
        add_form_field_v2(&mut doc, &spec("agree", "checkbox", [50.0, 650.0, 16.0, 16.0])).unwrap();
        // Radio group with 2 kids same group name
        add_form_field_v2(&mut doc, &spec("gender", "radio", [50.0, 600.0, 16.0, 16.0])).unwrap();
        let mut r2 = spec("gender", "radio", [90.0, 600.0, 16.0, 16.0]);
        r2.export_value = "ChoiceB".into();
        add_form_field_v2(&mut doc, &r2).unwrap();
        let mut combo = spec("major", "combo", [50.0, 550.0, 140.0, 24.0]);
        combo.options = vec!["数学".into(), "物理".into(), "计算机".into()];
        add_form_field_v2(&mut doc, &combo).unwrap();
        add_form_field_v2(&mut doc, &spec("submit", "button", [50.0, 500.0, 80.0, 26.0])).unwrap();
        add_form_field_v2(&mut doc, &spec("sign_field", "signature", [50.0, 450.0, 120.0, 30.0])).unwrap();

        let infos = list_form_fields(&doc);
        assert!(infos.iter().any(|f| f.name == "student_name" && f.multiline), "multiline text listed");
        assert!(infos.iter().any(|f| f.name == "agree" && f.kind == "checkbox"));
        assert_eq!(infos.iter().filter(|f| f.name == "gender" && f.kind == "radio").count(), 2, "2 radio widgets under one group");
        assert!(infos.iter().any(|f| f.name == "major" && f.options.len() == 3));

        let applied = set_form_values(&mut doc, &[
            FieldSetItem { name: "student_name".into(), value: "张三中文姓名".into(), widget_id: String::new() },
            FieldSetItem { name: "agree".into(), value: "true".into(), widget_id: String::new() },
            FieldSetItem { name: "gender".into(), value: "ChoiceB".into(), widget_id: String::new() },
            FieldSetItem { name: "major".into(), value: "计算机".into(), widget_id: String::new() },
        ]).unwrap();
        assert_eq!(applied, 4);
        let saved = crate::save_to_bytes(&doc).unwrap();
        let dl = Document::load_mem(&saved).unwrap();
        let out = list_form_fields(&dl);
        assert_eq!(out.iter().find(|f| f.name == "student_name").unwrap().value, "张三中文姓名");
        assert!(out.iter().find(|f| f.name == "agree").unwrap().checked);
        let gender = out.iter().filter(|f| f.name == "gender").collect::<Vec<_>>();
        assert!(gender.iter().any(|g| g.export_value == "ChoiceB" && g.checked) && gender.iter().any(|g| !g.checked), "radio B selected and A unselected");
        assert_eq!(out.iter().find(|f| f.name == "major").unwrap().value, "计算机");
        assert!(out.iter().all(|f| f.page == 1));
    }

    #[test]
    fn preserves_existing_dr_fonts_and_acro_fields_across_additions() {
        let mut doc = doc_with_form();
        add_form_field_v2(&mut doc, &spec("f1", "text", [10.0, 10.0, 100.0, 20.0])).unwrap();
        // Inject a custom DR font name "MyFont" to verify it is NOT clobbered by later additions.
        let acro_id = acro_info(&doc).unwrap().0;
        let (mut dr, mut fdict) = {
            let ad = doc.get_object(acro_id).unwrap().as_dict().unwrap();
            let dr = dict_clone(&doc, ad.get(b"DR").unwrap()).unwrap_or_default();
            let fdict = dr.get(b"Font").ok().and_then(|o| dict_clone(&doc, o)).unwrap_or_default();
            (dr, fdict)
        };
        let custom_font = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Courier" });
        fdict.set("MyFont", Object::Reference(custom_font));
        dr.set("Font", Object::Dictionary(fdict));
        if let Ok(Object::Dictionary(ad)) = doc.get_object_mut(acro_id) {
            ad.set("DR", Object::Dictionary(dr));
        }
        add_form_field_v2(&mut doc, &spec("f2", "checkbox", [10.0, 50.0, 16.0, 16.0])).unwrap();
        let dl = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        let (_, acro) = acro_info(&dl).unwrap();
        let dr = dict_clone(&dl, acro.get(b"DR").unwrap()).unwrap();
        let fonts = dict_clone(&dl, dr.get(b"Font").unwrap()).unwrap();
        assert!(fonts.get(b"MyFont").is_ok(), "custom DR font key must survive");
        assert_eq!(acro.get(b"Fields").unwrap().as_array().unwrap().len(), 2);
    }

    #[test]
    fn update_props_move_delete_and_tab_order_work() {
        let mut doc = doc_with_form();
        add_form_field_v2(&mut doc, &spec("a", "text", [10.0, 10.0, 50.0, 20.0])).unwrap();
        add_form_field_v2(&mut doc, &spec("b", "text", [100.0, 10.0, 50.0, 20.0])).unwrap();
        let list = list_form_fields(&doc);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "a");
        // Swap tab order
        set_page_tab_order(&mut doc, 1, &[list[1].widget_id.clone(), list[0].widget_id.clone()]).unwrap();
        let reordered = list_form_fields(&doc);
        assert_eq!(reordered[0].name, "b", "b placed first in tab order: {:?}", reordered.iter().map(|f| f.name.as_str()).collect::<Vec<_>>());

        update_field_props(&mut doc, &list[0].id, &FieldPatch { rect: Some([200.0, 500.0, 120.0, 24.0]), required: Some(true), read_only: Some(true), tooltip: Some("新提示".into()), name: Some("renamed_a".into()), ..Default::default() }).unwrap();
        let l2 = list_form_fields(&doc);
        let a = l2.iter().find(|f| f.name == "renamed_a").unwrap();
        assert_eq!(a.rect[0], 200.0);
        assert!(a.required && a.read_only);
        assert_eq!(a.tooltip, "新提示");

        delete_form_field(&mut doc, &list[1].id).unwrap();
        let l3 = list_form_fields(&doc);
        assert_eq!(l3.len(), 1, "only a remains");
        assert_eq!(l3[0].name, "renamed_a");
    }

    #[test]
    fn xdf_and_csv_form_data_roundtrip() {
        let mut src = doc_with_form();
        add_form_field_v2(&mut src, &NewFieldSpec { value: String::new(), ..spec("comment", "text", [10.0, 10.0, 200.0, 30.0]) }).unwrap();
        set_form_values(&mut src, &[FieldSetItem { name: "comment".into(), value: "中文 & 反馈 <good>".into(), widget_id: String::new() }]).unwrap();
        let xml = export_form_data_xfdf(&src);
        let mut dst = doc_with_form();
        add_form_field_v2(&mut dst, &spec("comment", "text", [10.0, 10.0, 200.0, 30.0])).unwrap();
        let n = import_form_data_xfdf(&mut dst, &xml).unwrap();
        assert_eq!(n, 1);
        assert_eq!(list_form_fields(&dst)[0].value, "中文 & 反馈 <good>");

        let csv = export_form_csv(&src);
        let mut dst2 = doc_with_form();
        add_form_field_v2(&mut dst2, &spec("comment", "text", [10.0, 10.0, 200.0, 30.0])).unwrap();
        import_form_csv(&mut dst2, &csv).unwrap();
        assert_eq!(list_form_fields(&dst2)[0].value, "中文 & 反馈 <good>");
    }
}
