//! Optional Content Groups (layers) listing and visibility toggling (`/OCProperties` `/D` `/ON` `/OFF`).

use crate::annot_v2::{decode_pdf_string, make_pdf_string, oid_str, parse_oid};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcgInfo {
    pub id: String,
    pub name: String,
    pub visible: bool,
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

pub fn list_ocgs(doc: &Document) -> Vec<OcgInfo> {
    let mut out = Vec::new();
    let Some(ocp) = doc.catalog().ok().and_then(|c| c.get(b"OCProperties").ok()).and_then(|o| resolve_dict(doc, o)) else { return out };
    let Some(ocgs) = ocp.get(b"OCGs").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok()).cloned() else { return out };
    let d = ocp.get(b"D").ok().and_then(|o| resolve_dict(doc, o)).unwrap_or_default();
    let off_refs: Vec<ObjectId> = d.get(b"OFF").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok())
        .map(|arr| arr.iter().filter_map(|e| e.as_reference().ok()).collect()).unwrap_or_default();
    let on_refs: Vec<ObjectId> = d.get(b"ON").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok())
        .map(|arr| arr.iter().filter_map(|e| e.as_reference().ok()).collect()).unwrap_or_default();
    let mut seen = HashSet::new();
    for item in ocgs {
        let Some(oid) = item.as_reference().ok() else { continue };
        if !seen.insert(oid) { continue; }
        let name = doc.get_object(oid).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"Name").ok()).map(decode_pdf_string).unwrap_or_else(|| format!("图层 {}", out.len() + 1));
        let base_on = d.get(b"BaseState").ok().and_then(|o| o.as_name().ok()).map(|n| n != b"OFF").unwrap_or(true);
        let visible = if off_refs.contains(&oid) { false } else if on_refs.contains(&oid) { true } else { base_on };
        out.push(OcgInfo { id: oid_str(oid), name, visible });
    }
    out
}

pub fn set_ocg_visibility(doc: &mut Document, ocg_id: &str, visible: bool) -> Result<(), String> {
    let target = parse_oid(ocg_id).ok_or_else(|| "无效的图层标识".to_string())?;
    if doc.get_object(target).is_err() { return Err("图层对象不存在".to_string()); }

    let mut ocp = doc.catalog().ok().and_then(|c| c.get(b"OCProperties").ok()).and_then(|o| resolve_dict(doc, o)).ok_or_else(|| "文档没有图层属性 OCProperties".to_string())?;
    let mut d = ocp.get(b"D").ok().and_then(|o| resolve_dict(doc, o)).unwrap_or_else(|| {
        let ocgs = ocp.get(b"OCGs").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok()).cloned().unwrap_or_default();
        dictionary! { "Order" => Object::Array(ocgs), "BaseState" => "ON" }
    });
    if d.get(b"BaseState").is_err() { d.set("BaseState", "ON"); }

    let mut off_arr: Vec<Object> = d.get(b"OFF").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok()).cloned().unwrap_or_default();
    let mut on_arr: Vec<Object> = d.get(b"ON").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok()).cloned().unwrap_or_default();
    let tref = Object::Reference(target);

    off_arr.retain(|e| e.as_reference().ok() != Some(target));
    on_arr.retain(|e| e.as_reference().ok() != Some(target));
    if visible {
        on_arr.push(tref);
    } else {
        off_arr.push(tref);
    }
    d.set("OFF", Object::Array(off_arr));
    d.set("ON", Object::Array(on_arr));
    ocp.set("D", Object::Dictionary(d));
    doc.catalog_mut().map_err(|e| e.to_string())?.set("OCProperties", Object::Dictionary(ocp));
    Ok(())
}

/// Add a brand-new OCG layer (with optional initial visibility) and return its id.
pub fn create_ocg(doc: &mut Document, name: &str, visible: bool) -> Result<String, String> {
    let mut doc_ocgs: Vec<Object> = Vec::new();
    let mut ocp = doc.catalog().ok().and_then(|c| c.get(b"OCProperties").ok()).and_then(|o| resolve_dict(doc, o)).unwrap_or_default();
    if let Some(arr) = ocp.get(b"OCGs").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok()).cloned() {
        doc_ocgs = arr;
    }
    let ocg_id = doc.add_object(dictionary! { "Type" => "OCG", "Name" => make_pdf_string(name) });
    doc_ocgs.push(Object::Reference(ocg_id));
    ocp.set("OCGs", Object::Array(doc_ocgs.clone()));
    let mut d = ocp.get(b"D").ok().and_then(|o| resolve_dict(doc, o)).unwrap_or_default();
    let mut order = d.get(b"Order").ok().and_then(|o| resolve_obj(doc, &o)).and_then(|o| o.as_array().ok()).cloned().unwrap_or_default();
    order.push(Object::Reference(ocg_id));
    d.set("Order", Object::Array(order));
    if d.get(b"BaseState").is_err() { d.set("BaseState", "ON"); }
    if visible {
        let mut on = d.get(b"ON").ok().and_then(|o| resolve_obj(doc, &o)).and_then(|o| o.as_array().ok()).cloned().unwrap_or_default();
        if !on.iter().any(|e| e.as_reference().ok() == Some(ocg_id)) { on.push(Object::Reference(ocg_id)); }
        d.set("ON", Object::Array(on));
    }
    if !visible {
        let mut off = d.get(b"OFF").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok()).cloned().unwrap_or_default();
        off.push(Object::Reference(ocg_id));
        d.set("OFF", Object::Array(off));
    }
    ocp.set("D", Object::Dictionary(d));
    doc.catalog_mut().map_err(|e| e.to_string())?.set("OCProperties", Object::Dictionary(ocp));
    Ok(oid_str(ocg_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::Stream;

    fn doc_with_ocg() -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let cid = doc.add_object(Stream::new(dictionary! {}, b"q Q".to_vec()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![Object::from(0), Object::from(0), Object::from(595), Object::from(842)],
            "Resources" => dictionary! {},
            "Contents" => Object::Reference(cid),
        });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::from(pid)], "Count" => 1 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        doc
    }

    #[test]
    fn create_toggle_and_list_layers_roundtrip() {
        let mut doc = doc_with_ocg();
        let l1 = create_ocg(&mut doc, "底图图层".to_string().as_str(), true).unwrap();
        let l2 = create_ocg(&mut doc, "隐藏标注层".to_string().as_str(), false).unwrap();
        let d = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        let list = list_ocgs(&d);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "底图图层");
        assert!(list[0].visible);
        assert!(!list[1].visible, "layer created with visible=false is in OFF");

        let mut d2 = d;
        set_ocg_visibility(&mut d2, &l2, true).unwrap();
        set_ocg_visibility(&mut d2, &l1, false).unwrap();
        let d3 = Document::load_mem(&crate::save_to_bytes(&d2).unwrap()).unwrap();
        let l3 = list_ocgs(&d3);
        assert!(l3.iter().find(|x| x.id == l2).unwrap().visible, "toggled hidden layer now ON");
        assert!(!l3.iter().find(|x| x.id == l1).unwrap().visible, "toggled visible layer now OFF");
    }
}
