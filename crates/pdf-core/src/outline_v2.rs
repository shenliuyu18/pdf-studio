//! Multi-level PDF outline (bookmarks) reader and writer (`/Outlines` tree).

use crate::annot_v2::{decode_pdf_string, make_pdf_string, oid_str};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutlineNode {
    pub id: String,
    pub title: String,
    #[serde(default = "default_page")]
    pub page: u32,
    #[serde(default)]
    pub bold: bool,
    #[serde(default)]
    pub color: [f32; 3],
    #[serde(default)]
    pub children: Vec<OutlineNode>,
}

fn default_page() -> u32 {
    1
}

fn resolve_obj<'a>(doc: &'a Document, o: &'a Object) -> Option<&'a Object> {
    match o {
        Object::Reference(r) => doc.get_object(*r).ok(),
        other => Some(other),
    }
}

fn obj_str_key(o: &Object) -> Option<Vec<u8>> {
    match o {
        Object::Name(n) => Some(n.clone()),
        Object::String(b, _) => Some(b.clone()),
        _ => None,
    }
}

fn find_in_name_tree(doc: &Document, node: &Object, key: &[u8]) -> Option<Object> {
    let d = resolve_obj(doc, node)?.as_dict().ok()?;
    if let Some(names) = d.get(b"Names").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok()) {
        let mut i = 0;
        while i + 1 < names.len() {
            if obj_str_key(&names[i]).as_deref() == Some(key) {
                return Some(names[i + 1].clone());
            }
            i += 2;
        }
    }
    if let Some(kids) = d.get(b"Kids").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok()) {
        for k in kids {
            if let Some(v) = find_in_name_tree(doc, k, key) {
                return Some(v);
            }
        }
    }
    None
}

fn resolve_named_dest(doc: &Document, key: &[u8]) -> Option<Object> {
    let cat = doc.catalog().ok()?;
    if let Some(dd) = cat.get(b"Dests").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_dict().ok()) {
        if let Ok(v) = dd.get(key) {
            return resolve_obj(doc, v).cloned();
        }
    }
    if let Some(names) = cat.get(b"Names").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_dict().ok()) {
        if let Ok(dnames) = names.get(b"Dests") {
            if let Some(v) = find_in_name_tree(doc, dnames, key) {
                return Some(v);
            }
        }
    }
    None
}

fn dest_page_from_obj(doc: &Document, rev_pages: &HashMap<ObjectId, u32>, dest: &Object, depth: u32) -> Option<u32> {
    if depth > 16 {
        return None;
    }
    match dest {
        Object::Reference(r) => {
            if let Some(p) = rev_pages.get(r) {
                return Some(*p);
            }
            let inner = doc.get_object(*r).ok()?;
            dest_page_from_obj(doc, rev_pages, inner, depth + 1)
        }
        Object::Array(arr) => {
            let first = arr.first()?;
            dest_page_from_obj(doc, rev_pages, first, depth + 1)
        }
        Object::Name(n) => resolve_named_dest(doc, n).and_then(|v| dest_page_from_obj(doc, rev_pages, &v, depth + 1)),
        Object::String(s, _) => resolve_named_dest(doc, s).and_then(|v| dest_page_from_obj(doc, rev_pages, &v, depth + 1)),
        Object::Integer(idx) => {
            if *idx >= 0 { Some((*idx as u32) + 1) } else { None }
        }
        Object::Dictionary(d) => {
            if let Ok(dd) = d.get(b"D") {
                return dest_page_from_obj(doc, rev_pages, dd, depth + 1);
            }
            None
        }
        _ => None,
    }
}

fn bookmark_page(doc: &Document, d: &Dictionary, rev_pages: &HashMap<ObjectId, u32>) -> u32 {
    if let Ok(dest) = d.get(b"Dest") {
        if let Some(p) = dest_page_from_obj(doc, rev_pages, dest, 0) {
            return p;
        }
    }
    if let Ok(action_o) = d.get(b"A") {
        if let Some(ad) = resolve_obj(doc, action_o).and_then(|o| o.as_dict().ok()) {
            if ad.get(b"S").ok().and_then(|s| s.as_name().ok()) == Some(b"GoTo") {
                if let Ok(dd) = ad.get(b"D") {
                    if let Some(p) = dest_page_from_obj(doc, rev_pages, dd, 0) {
                        return p;
                    }
                }
            }
        }
    }
    1
}

fn read_siblings(
    doc: &Document,
    first_oid: ObjectId,
    rev_pages: &HashMap<ObjectId, u32>,
    visited: &mut HashSet<ObjectId>,
    depth: u32,
    out: &mut Vec<OutlineNode>,
) {
    if depth > 32 {
        return;
    }
    let mut cur = Some(first_oid);
    let mut steps = 0;
    while let Some(oid) = cur {
        steps += 1;
        if steps > 20_000 || !visited.insert(oid) {
            break;
        }
        let Some(d) = doc.get_object(oid).ok().and_then(|o| o.as_dict().ok()) else { break };
        let title = d.get(b"Title").ok().map(decode_pdf_string).unwrap_or_default();
        let page = bookmark_page(doc, d, rev_pages);
        let color = d.get(b"C").ok().and_then(|o| resolve_obj(doc, o)).and_then(|o| o.as_array().ok())
            .map(|a| {
                let v: Vec<f32> = a.iter().map(|x| x.as_float().unwrap_or(0.0)).collect();
                if v.len() >= 3 { [v[0], v[1], v[2]] } else { [0.0, 0.0, 0.0] }
            })
            .unwrap_or([0.0, 0.0, 0.0]);
        let bold = d.get(b"F").ok().and_then(|o| o.as_i64().ok()).map(|f| (f & 2) != 0).unwrap_or(false);
        let mut children = Vec::new();
        if let Ok(Object::Reference(f)) = d.get(b"First") {
            if !visited.contains(f) {
                read_siblings(doc, *f, rev_pages, visited, depth + 1, &mut children);
            }
        }
        out.push(OutlineNode { id: oid_str(oid), title, page, bold, color, children });
        cur = d.get(b"Next").ok().and_then(|o| o.as_reference().ok());
    }
}

pub fn get_outline(doc: &Document) -> Vec<OutlineNode> {
    let mut out = Vec::new();
    let Ok(cat) = doc.catalog() else { return out };
    let Ok(ol_o) = cat.get(b"Outlines") else { return out };
    let Some(ol) = resolve_obj(doc, ol_o).and_then(|o| o.as_dict().ok()) else { return out };
    let Some(first_oid) = ol.get(b"First").ok().and_then(|o| o.as_reference().ok()) else { return out };
    let rev_pages: HashMap<ObjectId, u32> = doc.get_pages().into_iter().map(|(p, id)| (id, p)).collect();
    let mut visited = HashSet::new();
    read_siblings(doc, first_oid, &rev_pages, &mut visited, 0, &mut out);
    out
}

fn count_descendants(nodes: &[OutlineNode]) -> usize {
    let mut total = 0;
    for n in nodes {
        total += 1 + count_descendants(&n.children);
    }
    total
}

fn write_sibling_level(
    doc: &mut Document,
    nodes: &[OutlineNode],
    parent_ref: ObjectId,
    pages: &BTreeMap<u32, ObjectId>,
) -> Vec<ObjectId> {
    write_sibling_level_used(doc, nodes, parent_ref, pages, &mut HashSet::new())
}

fn write_sibling_level_used(
    doc: &mut Document,
    nodes: &[OutlineNode],
    parent_ref: ObjectId,
    pages: &BTreeMap<u32, ObjectId>,
    used: &mut HashSet<ObjectId>,
) -> Vec<ObjectId> {
    let ids: Vec<ObjectId> = nodes.iter().map(|n| {
        if let Some(oid) = crate::annot_v2::parse_oid(&n.id) {
            if !used.contains(&oid) {
                used.insert(oid);
                return oid;
            }
        }
        let fresh = doc.new_object_id();
        used.insert(fresh);
        fresh
    }).collect();
    for (i, node) in nodes.iter().enumerate() {
        let my_id = ids[i];
        let child_ids = write_sibling_level_used(doc, &node.children, my_id, pages, used);
        let page_num = if pages.is_empty() { 1 } else { node.page.clamp(1, pages.len() as u32) };
        let page_ref = pages.get(&page_num).or_else(|| pages.values().next()).copied();
        let mut d = Dictionary::new();
        d.set("Title", make_pdf_string(&node.title));
        d.set("Parent", Object::Reference(parent_ref));
        if let Some(pr) = page_ref {
            d.set("Dest", Object::Array(vec![Object::Reference(pr), "Fit".into()]));
        }
        if i > 0 {
            d.set("Prev", Object::Reference(ids[i - 1]));
        }
        if i + 1 < ids.len() {
            d.set("Next", Object::Reference(ids[i + 1]));
        }
        if !child_ids.is_empty() {
            d.set("First", Object::Reference(child_ids[0]));
            d.set("Last", Object::Reference(child_ids[child_ids.len() - 1]));
            d.set("Count", Object::Integer(count_descendants(&node.children) as i64));
        }
        let c = node.color;
        d.set("C", Object::Array(vec![Object::Real(c[0] as f64), Object::Real(c[1] as f64), Object::Real(c[2] as f64)]));
        if node.bold {
            d.set("F", Object::Integer(2));
        }
        doc.objects.insert(my_id, Object::Dictionary(d));
    }
    ids
}

pub fn write_outline_tree(doc: &mut Document, nodes: &[OutlineNode]) -> Result<(), String> {
    let pages = doc.get_pages();
    let root_id = doc.new_object_id();
    if nodes.is_empty() {
        if let Ok(cat_id) = doc.trailer.get(b"Root").and_then(|o| o.as_reference()) {
            if let Ok(Object::Dictionary(cat)) = doc.get_object_mut(cat_id) {
                cat.remove(b"Outlines");
            }
        }
        doc.prune_objects();
        return Ok(());
    }
    let ids = write_sibling_level(doc, nodes, root_id, &pages);
    let mut root = Dictionary::new();
    root.set("Type", "Outlines");
    if !ids.is_empty() {
        root.set("First", Object::Reference(ids[0]));
        root.set("Last", Object::Reference(ids[ids.len() - 1]));
        root.set("Count", Object::Integer(count_descendants(nodes) as i64));
    }
    doc.objects.insert(root_id, Object::Dictionary(root));

    if let Ok(cat_id) = doc.trailer.get(b"Root").and_then(|o| o.as_reference()) {
        if let Ok(Object::Dictionary(cat)) = doc.get_object_mut(cat_id) {
            cat.set("Outlines", Object::Reference(root_id));
        }
    }
    doc.prune_objects();
    Ok(())
}

fn find_mut<'a>(nodes: &'a mut [OutlineNode], id: &str) -> Option<&'a mut OutlineNode> {
    for n in nodes {
        if n.id == id {
            return Some(n);
        }
        if let Some(f) = find_mut(&mut n.children, id) {
            return Some(f);
        }
    }
    None
}

fn remove_from(nodes: &mut Vec<OutlineNode>, id: &str) -> bool {
    if let Some(pos) = nodes.iter().position(|n| n.id == id) {
        nodes.remove(pos);
        return true;
    }
    for n in nodes.iter_mut() {
        if remove_from(&mut n.children, id) {
            return true;
        }
    }
    false
}

pub fn outline_add(doc: &mut Document, title: &str, page: u32, parent_id: Option<&str>) -> Result<(), String> {
    let mut tree = get_outline(doc);
    let node = OutlineNode { id: String::new(), title: title.to_string(), page, bold: false, color: [0.0, 0.0, 0.0], children: Vec::new() };
    match parent_id.filter(|s| !s.is_empty()) {
        Some(pid) => {
            let p = find_mut(&mut tree, pid).ok_or_else(|| "指定的父书签不存在".to_string())?;
            p.children.push(node);
        }
        None => tree.push(node),
    }
    write_outline_tree(doc, &tree)
}

pub fn outline_update(doc: &mut Document, id: &str, title: &str, page: u32) -> Result<(), String> {
    let mut tree = get_outline(doc);
    {
        let n = find_mut(&mut tree, id).ok_or_else(|| "书签不存在".to_string())?;
        n.title = title.to_string();
        n.page = page;
    }
    write_outline_tree(doc, &tree)
}

pub fn outline_delete(doc: &mut Document, id: &str) -> Result<(), String> {
    let mut tree = get_outline(doc);
    if !remove_from(&mut tree, id) {
        return Err("书签不存在".to_string());
    }
    write_outline_tree(doc, &tree)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::Stream;

    fn multi_page_doc(n: usize) -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let mut kids = Vec::new();
        for _ in 0..n {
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
            "Type" => "Pages", "Kids" => kids, "Count" => n as i64,
        }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        doc
    }

    #[test]
    fn nested_outline_crud_roundtrip_with_real_object_ids() {
        let mut doc = multi_page_doc(5);
        outline_add(&mut doc, "第一章 绪论", 1, None).unwrap();
        outline_add(&mut doc, "第二章 方法", 3, None).unwrap();
        let t1 = get_outline(&doc);
        assert_eq!(t1.len(), 2);
        let ch1 = t1[0].id.clone();
        outline_add(&mut doc, "1.1 研究背景", 2, Some(&ch1)).unwrap();
        outline_add(&mut doc, "1.2 研究意义", 3, Some(&ch1)).unwrap();
        let tree = get_outline(&doc);
        assert_eq!(tree.len(), 2);
        assert_eq!(tree[0].children.len(), 2);
        assert_eq!(tree[0].children[0].page, 2);
        assert_eq!(tree[0].children[0].title, "1.1 研究背景");

        // Reload from serialized bytes to verify /Next links and xrefs persist.
        let bytes = crate::save_to_bytes(&doc).unwrap();
        let mut reloaded = Document::load_mem(&bytes).unwrap();
        let rt = get_outline(&reloaded);
        assert_eq!(rt[0].children.len(), 2);
        let sub0 = rt[0].children[0].id.clone();
        outline_update(&mut reloaded, &sub0, "1.1 修改后背景", 4).unwrap();
        let t2 = get_outline(&reloaded);
        assert_eq!(t2[0].children[0].title, "1.1 修改后背景");
        assert_eq!(t2[0].children[0].page, 4);
        assert_eq!(t2[0].children[1].title, "1.2 研究意义");

        let ch2 = t2[1].id.clone();
        outline_delete(&mut reloaded, &ch1).unwrap();
        let t3 = get_outline(&reloaded);
        assert_eq!(t3.len(), 1, "only second top chapter remains");
        assert_eq!(t3[0].id, ch2);
        assert_eq!(t3[0].title, "第二章 方法");

        outline_delete(&mut reloaded, &ch2).unwrap();
        let t4 = get_outline(&reloaded);
        assert!(t4.is_empty());
    }

    #[test]
    fn named_destination_bookmark_resolves_page() {
        let mut doc = multi_page_doc(3);
        outline_add(&mut doc, "命名目标测试", 2, None).unwrap();
        // Convert first outline's /Dest to a named destination and put it in catalog /Dests.
        let pages = doc.get_pages();
        let target_pid = pages[&2];
        let dest_arr = doc.add_object(Object::Array(vec![Object::Reference(target_pid), "Fit".into()]));
        doc.trailer.get(b"Root").ok().and_then(|r| r.as_reference().ok()).map(|rid| {
            doc.get_object_mut(rid).unwrap().as_dict_mut().unwrap().set("Dests", dictionary! { "chapA" => Object::Reference(dest_arr) });
        });
        let t = get_outline(&doc);
        // /Dest array still works normally; now switch item's /Dest to Name(chapA).
        let cat_id = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
        let root_ol = doc.get_object(cat_id).unwrap().as_dict().unwrap().get(b"Outlines").unwrap().as_reference().unwrap();
        let first = doc.get_object(root_ol).unwrap().as_dict().unwrap().get(b"First").unwrap().as_reference().unwrap();
        doc.get_object_mut(first).unwrap().as_dict_mut().unwrap().set("Dest", "chapA");
        let t2 = get_outline(&doc);
        assert_eq!(t2[0].page, 2, "named destination resolved to page 2");
        assert!(!t.is_empty());
    }
}
