//! Extract embedded JavaScript scripts from PDF documents (Names/JavaScript tree, OpenAction,
//! field/widget /AA triggers and button /A actions). Pure Rust, cross-platform unit-testable.

use lopdf::{Dictionary, Document, Object, ObjectId};
use serde::Serialize;
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PdfJsScript {
    pub name: String,
    pub location: String, // "document-name" | "open-action" | "field-aa" | "annotation-aa" | "field-action"
    pub field: String,
    pub trigger: String,
    pub code: String,
}

fn resolve<'a>(doc: &'a Document, o: &'a Object) -> Option<&'a Object> {
    match o {
        Object::Reference(r) => doc.get_object(*r).ok(),
        other => Some(other),
    }
}

fn resolve_dict(doc: &Document, o: &Object) -> Option<Dictionary> {
    resolve(doc, o)?.as_dict().ok().cloned()
}

fn decode_pdf_bytes(b: &[u8]) -> String {
    if b.starts_with(&[0xFE, 0xFF]) {
        let u16s: Vec<u16> = b[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&u16s)
    } else if b.starts_with(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(&b[3..]).into_owned()
    } else if std::str::from_utf8(b).is_ok() {
        String::from_utf8(b.to_vec()).unwrap_or_default()
    } else {
        lopdf::decode_text_string(&Object::String(b.to_vec(), lopdf::StringFormat::Literal))
            .unwrap_or_else(|_| String::from_utf8_lossy(b).into_owned())
    }
}

fn js_code_from_action(doc: &Document, action_obj: &Object) -> Option<String> {
    let d = resolve_dict(doc, action_obj)?;
    if d.get(b"S").ok().and_then(|o| o.as_name().ok()) != Some(b"JavaScript".as_slice()) { return None; }
    let js = d.get(b"JS").ok()?;
    match js {
        Object::String(b, _) => Some(decode_pdf_bytes(b)),
        Object::Stream(_) => {
            let st = resolve(doc, js)?.as_stream().ok()?;
            let data = st.decompressed_content().unwrap_or_else(|_| st.content.clone());
            Some(decode_pdf_bytes(&data))
        }
        Object::Reference(r) => {
            let target = doc.get_object(*r).ok()?;
            match target {
                Object::String(b, _) => Some(decode_pdf_bytes(b)),
                Object::Stream(s) => {
                    let data = s.decompressed_content().unwrap_or_else(|_| s.content.clone());
                    Some(decode_pdf_bytes(&data))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn walk_name_tree(doc: &Document, node: &Object, visited: &mut HashSet<ObjectId>, out: &mut Vec<PdfJsScript>) {
    let Some(nd) = resolve_dict(doc, node) else { return };
    if let Ok(names_o) = nd.get(b"Names") {
        if let Some(arr) = resolve(doc, names_o).and_then(|o| o.as_array().ok()).cloned() {
            let mut i = 0;
            while i + 1 < arr.len() {
                let key_name = match &arr[i] {
                    Object::String(b, _) => decode_pdf_bytes(b),
                    other => lopdf::decode_text_string(other).unwrap_or_else(|_| format!("脚本{}", i / 2 + 1)),
                };
                if let Some(code) = js_code_from_action(doc, &arr[i + 1]) {
                    out.push(PdfJsScript { name: key_name, location: "document-name".into(), field: String::new(), trigger: "Document".into(), code });
                }
                i += 2;
            }
        }
    }
    if let Ok(kids_o) = nd.get(b"Kids") {
        if let Some(kids) = resolve(doc, kids_o).and_then(|o| o.as_array().ok()).cloned() {
            for k in kids {
                if let Ok(kid) = k.as_reference() {
                    if visited.insert(kid) { walk_name_tree(doc, &Object::Reference(kid), visited, out); }
                } else {
                    walk_name_tree(doc, &k, visited, out);
                }
            }
        }
    }
}

fn field_full_name(d: &Dictionary, inherited_t: &str) -> String {
    let own = d.get(b"T").ok().map(|o| lopdf::decode_text_string(o).unwrap_or_else(|_| String::new())).unwrap_or_default();
    if inherited_t.is_empty() { own } else if own.is_empty() { inherited_t.to_string() } else { format!("{inherited_t}.{own}") }
}

fn walk_field_aa(doc: &Document, field_obj: &Object, parent_t: &str, visited: &mut HashSet<ObjectId>, page_num: u32, out: &mut Vec<PdfJsScript>) {
    if let Ok(oid) = field_obj.as_reference() {
        if !visited.insert(oid) { return; }
    }
    let Some(d) = resolve_dict(doc, field_obj) else { return };
    let full_t = field_full_name(&d, parent_t);
    let is_widget = d.get(b"Subtype").ok().and_then(|o| o.as_name().ok()) == Some(b"Widget".as_slice());
    let label = if full_t.is_empty() { format!("第{}页批注", page_num) } else { full_t.clone() };

    if let Ok(aa) = d.get(b"AA") {
        if let Some(aad) = resolve_dict(doc, aa) {
            for (k, val) in aad.iter() {
                let trig = String::from_utf8_lossy(k).into_owned();
                if let Some(code) = js_code_from_action(doc, val) {
                    out.push(PdfJsScript {
                        name: format!("{} [{}]", label, trig),
                        location: if is_widget { "field-aa".into() } else { "annotation-aa".into() },
                        field: label.clone(), trigger: trig, code,
                    });
                }
            }
        }
    }
    if let Ok(a_o) = d.get(b"A") {
        if let Some(code) = js_code_from_action(doc, a_o) {
            out.push(PdfJsScript {
                name: format!("{} [MouseUp]", label),
                location: "field-action".into(), field: label.clone(), trigger: "MouseUp".into(), code,
            });
        }
    }

    if let Ok(kids) = d.get(b"Kids") {
        if let Some(arr) = resolve(doc, kids).and_then(|o| o.as_array().ok()).cloned() {
            for kid in arr { walk_field_aa(doc, &kid, &full_t, visited, page_num, out); }
        }
    }
}

pub fn extract_pdf_js_scripts(doc: &Document) -> Vec<PdfJsScript> {
    let mut out = Vec::new();
    let mut seen_fields: HashSet<ObjectId> = HashSet::new();
    if let Ok(cat) = doc.catalog() {
        if let Some(names) = cat.get(b"Names").ok().and_then(|o| resolve_dict(doc, o)) {
            if let Ok(js_tree) = names.get(b"JavaScript") {
                walk_name_tree(doc, js_tree, &mut HashSet::new(), &mut out);
            }
        }
        if let Ok(oa) = cat.get(b"OpenAction") {
            if let Some(code) = js_code_from_action(doc, oa) {
                out.push(PdfJsScript { name: "OpenAction 文档打开动作".into(), location: "open-action".into(), field: String::new(), trigger: "Open".into(), code });
            }
        }
        if let Some(acro) = cat.get(b"AcroForm").ok().and_then(|o| resolve_dict(doc, o)) {
            if let Ok(fl) = acro.get(b"Fields") {
                if let Some(arr) = resolve(doc, fl).and_then(|o| o.as_array().ok()).cloned() {
                    for f in arr { walk_field_aa(doc, &f, "", &mut seen_fields, 0, &mut out); }
                }
            }
        }
    }
    for (pnum, pid) in doc.get_pages() {
        if let Ok(Object::Dictionary(pd)) = doc.get_object(pid) {
            if let Ok(ann) = pd.get(b"Annots") {
                if let Some(arr) = resolve(doc, ann).and_then(|o| o.as_array().ok()).cloned() {
                    for a in arr { walk_field_aa(doc, &a, "", &mut seen_fields, pnum, &mut out); }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;

    #[test]
    fn extracts_doc_tree_openaction_stream_and_field_aa_scripts_with_chinese_intact() {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let js_str = "this.getField('sum').value = 42;";
        let js_obj = doc.add_object(dictionary! { "S" => "JavaScript", "JS" => Object::string_literal("app.alert('打开脚本')") });
        let aa_action = doc.add_object(dictionary! { "S" => "JavaScript", "JS" => Object::string_literal(js_str) });
        let field = doc.add_object(dictionary! {
            "FT" => "Tx", "T" => Object::string_literal("total"), "Type" => "Annot", "Subtype" => "Widget",
            "AA" => dictionary! { "C" => Object::Reference(aa_action) },
        });
        let field_ref = Object::Reference(field);
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => dictionary! {}, "Contents" => Object::Reference((0u32, 0u16)),
            "Annots" => vec![field_ref.clone()],
        });
        // Clean Contents ref 0 (use real stream)
        let cid = doc.add_object(lopdf::Stream::new(dictionary! {}, b"q Q".to_vec()));
        if let Ok(Object::Dictionary(pd)) = doc.get_object_mut(pid) { pd.set("Contents", Object::Reference(cid)); }
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::from(pid)], "Count" => 1 }));

        let mut js_stream = lopdf::Stream::new(dictionary! { "S" => "JavaScript" }, "this.addScript(); // 中文JS注释".as_bytes().to_vec());
        // Wrap stream with JS key or use dict /JS referencing stream object
        js_stream.dict.set("Type", "Action");
        js_stream.dict.set("S", "JavaScript");
        let js_stream_id = doc.add_object(Object::Stream(js_stream));
        let oa_action = doc.add_object(dictionary! { "S" => "JavaScript", "JS" => Object::Reference(js_stream_id) });
        let js_action_dict = doc.add_object(dictionary! { "S" => "JavaScript", "JS" => Object::string_literal("console.log('named doc script');") });
        let acro = doc.add_object(dictionary! { "Fields" => vec![field_ref] });
        let cat = doc.add_object(dictionary! {
            "Type" => "Catalog", "Pages" => pages_id, "AcroForm" => Object::Reference(acro),
            "OpenAction" => Object::Reference(oa_action),
            "Names" => dictionary! { "JavaScript" => dictionary! { "Names" => vec![Object::string_literal("命名计算脚本"), Object::Reference(js_action_dict)] } },
        });
        doc.trailer.set("Root", cat);

        let scripts = extract_pdf_js_scripts(&doc);
        assert_eq!(scripts.len(), 3, "expected 1 named + 1 open-action + 1 field AA script, got {scripts:#?}");
        assert!(scripts.iter().any(|s| s.location == "document-name" && s.name == "命名计算脚本" && s.code.contains("named doc script")));
        assert!(scripts.iter().any(|s| s.location == "open-action" && s.code.contains("中文JS注释")));
        assert!(scripts.iter().any(|s| s.location == "field-aa" && s.trigger == "C" && s.field == "total" && s.code == js_str));
    }
}
