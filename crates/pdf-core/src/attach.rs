//! Embedded attachments and page FileAttachment listing, extraction, multi-add and deletion.

use crate::annot_v2::{decode_pdf_string, make_pdf_string};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentInfo {
    pub index: usize,
    pub name: String,
    pub description: String,
    pub size: u64,
    pub mime: String,
    pub page: u32,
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

fn dict_from_obj(doc: &Document, o: &Object) -> Option<Dictionary> {
    resolve_dict(doc, o)
}

fn safe_name(raw: &str) -> String {
    let base = raw.replace('\\', "/").split('/').filter(|s| !s.is_empty()).last().unwrap_or("attachment.bin").to_string();
    let clean: String = base.chars().filter(|c| *c != '\0' && !c.is_control() && *c != ':' && *c != '*' && *c != '/' && *c != '\\').collect();
    let trimmed = clean.trim_matches('.').to_string();
    if trimmed.is_empty() { "attachment.bin".into() } else { trimmed.chars().take(120).collect() }
}

fn collect_name_tree_refs(doc: &Document, node: &Object, out: &mut Vec<Object>, visited: &mut HashSet<ObjectId>) {
    let Some(nd) = resolve_dict(doc, node) else { return };
    if let Ok(names_o) = nd.get(b"Names") {
        if let Some(arr) = resolve_obj(doc, names_o).and_then(|o| o.as_array().ok()).cloned() {
            let mut i = 0;
            while i + 1 < arr.len() {
                // Name-tree values may be indirect Filespec refs OR direct inline Filespec dictionaries.
                if let Ok(r) = arr[i + 1].as_reference() {
                    if !visited.insert(r) { i += 2; continue; }
                }
                out.push(arr[i + 1].clone());
                i += 2;
            }
        }
    }
    if let Some(kids) = nd.get(b"Kids").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok()).cloned() {
        for k in kids { collect_name_tree_refs(doc, &k, out, visited); }
    }
}

struct EntryRef {
    filespec_oid: Option<ObjectId>,
    stream_oid: ObjectId,
    filespec_dict: Dictionary,
    page: u32,
}

fn filespec_stream_id(doc: &Document, fs: &Dictionary) -> Option<ObjectId> {
    let ef = fs.get(b"EF").ok().and_then(|o| resolve_dict(doc, o)).unwrap_or_default();
    ef.get(b"F").ok().and_then(|o| o.as_reference().ok())
        .or_else(|| ef.get(b"UF").ok().and_then(|o| o.as_reference().ok()))
        .or_else(|| ef.iter().find_map(|(_, v)| v.as_reference().ok()))
}

fn entry_from_filespec_obj(doc: &Document, fs_obj: &Object, seen_streams: &mut HashSet<ObjectId>, page: u32) -> Option<EntryRef> {
    let fs = resolve_dict(doc, fs_obj)?;
    let sid = filespec_stream_id(doc, &fs)?;
    if !seen_streams.insert(sid) { return None; }
    Some(EntryRef { filespec_oid: fs_obj.as_reference().ok(), stream_oid: sid, filespec_dict: fs, page })
}

fn collect_entries(doc: &Document) -> Vec<EntryRef> {
    let mut out: Vec<EntryRef> = Vec::new();
    let mut seen_streams = HashSet::new();
    if let Ok(cat) = doc.catalog() {
        if let Some(names) = cat.get(b"Names").ok().and_then(|o| resolve_dict(doc, o)) {
            if let Ok(ef) = names.get(b"EmbeddedFiles") {
                let mut vals: Vec<Object> = Vec::new();
                collect_name_tree_refs(doc, ef, &mut vals, &mut HashSet::new());
                for v in vals {
                    if let Some(entry) = entry_from_filespec_obj(doc, &v, &mut seen_streams, 0) { out.push(entry); }
                }
            }
        }
    }
    for (pnum, pid) in doc.get_pages() {
        if let Ok(Object::Dictionary(pd)) = doc.get_object(pid) {
            if let Some(annots) = pd.get(b"Annots").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok()).cloned() {
                for a in annots {
                    let Some(aoid) = a.as_reference().ok() else { continue };
                    let Some(ad) = doc.get_object(aoid).ok().and_then(|o| o.as_dict().ok()).cloned() else { continue };
                    if ad.get(b"Subtype").ok().and_then(|o| o.as_name().ok()) != Some(b"FileAttachment".as_slice()) { continue; }
                    if let Ok(fs_obj) = ad.get(b"FS") {
                        if let Some(entry) = entry_from_filespec_obj(doc, fs_obj, &mut seen_streams, pnum) { out.push(entry); }
                    }
                }
            }
        }
    }
    out
}

pub fn list_attachments(doc: &Document) -> Vec<AttachmentInfo> {
    collect_entries(doc).into_iter().enumerate().map(|(i, e)| {
        let name = e.filespec_dict.get(b"UF").ok().map(decode_pdf_string).filter(|s| !s.is_empty())
            .or_else(|| e.filespec_dict.get(b"F").ok().map(decode_pdf_string)).unwrap_or_else(|| format!("file_{}.bin", i + 1));
        let desc = e.filespec_dict.get(b"Desc").ok().map(decode_pdf_string).unwrap_or_default();
        let st = doc.get_object(e.stream_oid).ok().and_then(|o| o.as_stream().ok());
        let size = st.map(|s| s.dict.get(b"Params").ok()
            .and_then(|p| dict_from_obj(doc, p))
            .and_then(|p| p.get(b"Size").ok().and_then(|o| o.as_i64().ok()))
            .map(|v| v.max(0) as u64)
            .unwrap_or_else(|| s.content.len() as u64)).unwrap_or(0);
        let mime = st.and_then(|s| s.dict.get(b"Subtype").ok()).and_then(|o| o.as_name().ok()).map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_else(|| "application/octet-stream".into());
        AttachmentInfo { index: i, name: safe_name(&name), description: desc, size, mime, page: e.page }
    }).collect()
}

pub fn extract_attachment(doc: &Document, index: usize) -> Result<(String, Vec<u8>), String> {
    let entries = collect_entries(doc);
    let e = entries.get(index).ok_or_else(|| format!("附件索引 {} 不存在", index))?;
    let name = e.filespec_dict.get(b"UF").ok().map(decode_pdf_string).filter(|s| !s.is_empty())
        .or_else(|| e.filespec_dict.get(b"F").ok().map(decode_pdf_string)).unwrap_or_else(|| format!("attachment_{index}.bin"));
    let st = doc.get_object(e.stream_oid).map_err(|err| err.to_string())?.as_stream().map_err(|e| e.to_string())?;
    let data = st.decompressed_content().unwrap_or_else(|_| st.content.clone());
    Ok((safe_name(&name), data))
}

pub fn add_files_multi(doc: &mut Document, files: &[(String, Vec<u8>)]) -> Result<usize, String> {
    if files.is_empty() { return Ok(0); }
    let root_names_ref = doc.catalog().ok().and_then(|c| c.get(b"Names").ok()).and_then(|o| o.as_reference().ok());
    let mut names_dict = dict_from_obj(doc, &doc.catalog().ok().and_then(|c| c.get(b"Names").ok()).cloned().unwrap_or(Object::Dictionary(Dictionary::new()))).unwrap_or_default();
    let ef_id = names_dict.get(b"EmbeddedFiles").ok().and_then(|o| o.as_reference().ok());
    let mut ef_dict = names_dict.get(b"EmbeddedFiles").ok().and_then(|o| resolve_dict(doc, o)).unwrap_or_default();

    let mut pairs: Vec<(Object, Object)> = Vec::new();
    if let Some(arr) = ef_dict.get(b"Names").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok()).cloned() {
        let mut i = 0;
        while i + 1 < arr.len() { pairs.push((arr[i].clone(), arr[i + 1].clone())); i += 2; }
    }

    for (raw_name, bytes) in files {
        let name = safe_name(raw_name);
        let size = bytes.len() as i64;
        let mut st = Stream::new(dictionary! { "Type" => "EmbeddedFile", "Params" => dictionary! { "Size" => size } }, bytes.clone());
        st.compress().ok();
        let stream_id = doc.add_object(Object::Stream(st));
        let fs_id = doc.add_object(dictionary! {
            "Type" => "Filespec",
            "F" => make_pdf_string(&name),
            "UF" => make_pdf_string(&name),
            "EF" => dictionary! { "F" => Object::Reference(stream_id) },
        });
        pairs.push((make_pdf_string(&name), Object::Reference(fs_id)));
    }
    fn key_bytes(o: &Object) -> Vec<u8> { match o { Object::String(b, _) => b.clone(), Object::Name(n) => n.clone(), _ => Vec::new() } }
    pairs.sort_by_key(|(k, _)| key_bytes(k));
    let mut flat = Vec::with_capacity(pairs.len() * 2);
    for (k, v) in pairs { flat.push(k); flat.push(v); }
    ef_dict.set("Names", Object::Array(flat));
    ef_dict.remove(b"Kids");
    let ef_ref = if let Some(eid) = ef_id {
        doc.objects.insert(eid, Object::Dictionary(ef_dict));
        Object::Reference(eid)
    } else {
        let eid = doc.add_object(Object::Dictionary(ef_dict));
        Object::Reference(eid)
    };
    names_dict.set("EmbeddedFiles", ef_ref);
    if let Some(nid) = root_names_ref {
        doc.objects.insert(nid, Object::Dictionary(names_dict));
    } else {
        doc.catalog_mut().map_err(|e| e.to_string())?.set("Names", Object::Dictionary(names_dict));
    }
    Ok(files.len())
}

fn remove_fs_from_node(doc: &mut Document, node: &Object, target_stream: ObjectId, visited: &mut HashSet<ObjectId>) -> Object {
    let Some(nd) = resolve_dict(doc, node) else { return node.clone() };
    let mut out = nd.clone();
    if let Ok(names_o) = nd.get(b"Names") {
        if let Some(arr) = resolve_obj(doc, names_o).and_then(|o| o.as_array().ok()).cloned() {
            let mut flat = Vec::new();
            let mut i = 0;
            while i + 1 < arr.len() {
                let match_stream = resolve_dict(doc, &arr[i + 1]).and_then(|fs| filespec_stream_id(doc, &fs)) == Some(target_stream);
                if !match_stream { flat.push(arr[i].clone()); flat.push(arr[i + 1].clone()); }
                i += 2;
            }
            out.set("Names", Object::Array(flat));
        }
    }
    if let Some(kids) = nd.get(b"Kids").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok()).cloned() {
        let mut new_kids = Vec::new();
        for k in kids {
            if let Ok(kid) = k.as_reference() {
                if visited.insert(kid) {
                    let nk = remove_fs_from_node(doc, &k, target_stream, visited);
                    doc.objects.insert(kid, nk);
                    new_kids.push(k);
                } else { new_kids.push(k); }
            } else {
                new_kids.push(remove_fs_from_node(doc, &k, target_stream, visited));
            }
        }
        out.set("Kids", Object::Array(new_kids));
    }
    Object::Dictionary(out)
}

pub fn delete_attachment(doc: &mut Document, index: usize) -> Result<(), String> {
    let entries = collect_entries(doc);
    let target = entries.get(index).ok_or_else(|| format!("附件索引 {} 不存在", index))?;
    let target_fs = target.filespec_oid;
    let stream_oid = target.stream_oid;

    let root_names_ref = doc.catalog().ok().and_then(|c| c.get(b"Names").ok()).and_then(|o| o.as_reference().ok());
    if let Ok(cat) = doc.catalog().cloned() {
        if let Ok(names_o) = cat.get(b"Names") {
            if let Some(mut nd) = resolve_dict(doc, names_o) {
                if let Ok(ef_o) = nd.get(b"EmbeddedFiles") {
                    if let Ok(eid) = ef_o.as_reference() {
                        let cleaned = remove_fs_from_node(doc, &Object::Reference(eid), stream_oid, &mut HashSet::new());
                        doc.objects.insert(eid, cleaned);
                    } else {
                        let cleaned = remove_fs_from_node(doc, ef_o, stream_oid, &mut HashSet::new());
                        nd.set("EmbeddedFiles", cleaned);
                        if let Some(nid) = root_names_ref { doc.objects.insert(nid, Object::Dictionary(nd.clone())); }
                        doc.catalog_mut().map_err(|e| e.to_string())?.set("Names", Object::Dictionary(nd));
                    }
                }
            }
        }
    }

    // Remove FileAttachment annotations referencing this Filespec from pages.
    let mut annots_to_del = Vec::new();
    for (_, pid) in doc.get_pages() {
        let Ok(Object::Dictionary(pd)) = doc.get_object(pid).cloned() else { continue };
        if let Ok(ann_o) = pd.get(b"Annots") {
            if let Some(arr) = resolve_obj(doc, ann_o).and_then(|o| o.as_array().ok()).cloned() {
                let mut keep = Vec::new();
                for a in arr {
                    let mut drop_it = false;
                    if let Ok(aid) = a.as_reference() {
                        if let Some(ad) = resolve_dict(doc, &a) {
                            let fs_match = ad.get(b"FS").ok().map(|fso| {
                                fso.as_reference().ok().is_some() && fso.as_reference().ok() == target_fs
                                    || resolve_dict(doc, fso).and_then(|fsd| filespec_stream_id(doc, &fsd)) == Some(stream_oid)
                            }).unwrap_or(false);
                            if fs_match {
                                drop_it = true;
                                annots_to_del.push(aid);
                            }
                        }
                    }
                    if !drop_it { keep.push(a); }
                }
                let new_arr = Object::Array(keep);
                if let Ok(oid) = ann_o.as_reference() {
                    doc.objects.insert(oid, new_arr);
                } else if let Ok(pd_mut) = doc.get_object_mut(pid).and_then(|o| o.as_dict_mut()) {
                    pd_mut.set("Annots", new_arr);
                }
            }
        }
    }
    for aid in annots_to_del { doc.delete_object(aid); }
    if let Some(tfs) = target_fs { doc.delete_object(tfs); }
    doc.delete_object(stream_oid);
    doc.prune_objects();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank_doc() -> Document {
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
    fn add_extract_delete_with_legacy_and_chinese_names_and_traversal_guard() {
        let mut doc = blank_doc();
        crate::pro::add_attachment(&mut doc, "legacy.txt", b"hello legacy".to_vec()).unwrap();
        add_files_multi(&mut doc, &[
            ("../恶意路径测试.txt".into(), "中文附件正文内容".as_bytes().to_vec()),
            ("report.pdf".into(), b"%PDF-1.4 fake".to_vec()),
        ]).unwrap();

        let d = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        let list = list_attachments(&d);
        assert_eq!(list.len(), 3, "3 attachments listed: {list:?}");
        assert!(list.iter().all(|a| !a.name.contains('/') && !a.name.contains("..")), "unsafe filename sanitized");
        let cn_idx = list.iter().find(|a| a.name.contains("恶意路径测试")).unwrap().index;
        let (_, bytes) = extract_attachment(&d, cn_idx).unwrap();
        assert_eq!(String::from_utf8(bytes).unwrap(), "中文附件正文内容");

        let mut d2 = d;
        delete_attachment(&mut d2, cn_idx).unwrap();
        let d3 = Document::load_mem(&crate::save_to_bytes(&d2).unwrap()).unwrap();
        assert_eq!(list_attachments(&d3).len(), 2, "remaining 2 attachments after deleting 1");
        let (n0, b0) = extract_attachment(&d3, 0).unwrap();
        assert!(!n0.is_empty() && !b0.is_empty());
    }

    #[test]
    fn inline_filespec_value_in_names_tree_is_listed_extracted_and_deleted() {
        let mut doc = blank_doc();
        let st = doc.add_object(Object::Stream(Stream::new(dictionary! {}, b"inline payload bytes".to_vec())));
        let fs_inline = dictionary! {
            "Type" => "Filespec", "F" => make_pdf_string("inline.txt"), "UF" => make_pdf_string("inline.txt"),
            "EF" => dictionary! { "F" => Object::Reference(st) },
        };
        // EmbeddedFiles direct dict with direct inline Filespec value in /Names array
        let catalog_id = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
        doc.get_object_mut(catalog_id).unwrap().as_dict_mut().unwrap().set("Names", dictionary! {
            "EmbeddedFiles" => dictionary! { "Names" => vec![Object::String(b"inline.txt".to_vec(), lopdf::StringFormat::Literal), fs_inline.into()] }
        });
        let list = list_attachments(&doc);
        assert_eq!(list.len(), 1, "inline Filespec dict must be listed: {list:?}");
        assert_eq!(list[0].name, "inline.txt");
        let (nm, data) = extract_attachment(&doc, 0).unwrap();
        assert_eq!(nm, "inline.txt");
        assert_eq!(data, b"inline payload bytes");
        delete_attachment(&mut doc, 0).unwrap();
        assert_eq!(list_attachments(&doc).len(), 0, "inline Filespec removed from tree");
    }

}
