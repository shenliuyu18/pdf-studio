//! Structural page operations implemented with `lopdf`.
//!
//! All page numbers are **1-based** (PDF convention, matching `Document::get_pages`).

use crate::{PdfError, Result};
use lopdf::{dictionary, Document, Object, ObjectId};
use std::collections::BTreeMap;

/// Return the MediaBox of a page as (width, height) in points, following the
/// `/Parent` chain if the box is inherited.
pub fn page_size(doc: &Document, page_id: ObjectId) -> (f32, f32) {
    let mut current = page_id;
    let mut depth = 0;
    while depth < 64 {
        if let Ok(Object::Dictionary(dict)) = doc.get_object(current) {
            if let Ok(box_obj) = dict.get(b"MediaBox") {
                if let Some((w, h)) = media_box_size(doc, box_obj) {
                    return (w, h);
                }
            }
            // walk up to parent pages node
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
    (612.0, 792.0) // Letter fallback
}

fn media_box_size(doc: &Document, obj: &Object) -> Option<(f32, f32)> {
    let arr = match obj {
        Object::Array(a) => a.clone(),
        Object::Reference(r) => doc.get_object(*r).ok()?.as_array().ok()?.clone(),
        _ => return None,
    };
    if arr.len() != 4 {
        return None;
    }
    let nums: Vec<f32> = arr
        .iter()
        .map(|o| o.as_float().or_else(|_| o.as_i64().map(|i| i as f32)).unwrap_or(0.0))
        .collect();
    Some(((nums[2] - nums[0]).abs(), (nums[3] - nums[1]).abs()))
}

/// Rotate the given pages by `delta` degrees (must be multiple of 90).
pub fn rotate_pages(doc: &mut Document, page_numbers: &[u32], delta: i64) -> Result<()> {
    let pages = doc.get_pages();
    for num in page_numbers {
        let id = pages
            .get(num)
            .copied()
            .ok_or_else(|| PdfError::msg(format!("page {num} not found")))?;
        if let Ok(Object::Dictionary(dict)) = doc.get_object_mut(id) {
            let current = dict
                .get(b"Rotate")
                .ok()
                .and_then(|o| o.as_i64().ok())
                .unwrap_or(0);
            let next = (((current + delta) % 360) + 360) % 360;
            dict.set("Rotate", Object::Integer(next));
        }
    }
    Ok(())
}

/// Delete pages by their 1-based page numbers.
pub fn delete_pages(doc: &mut Document, page_numbers: &[u32]) -> Result<()> {
    let total = doc.get_pages().len() as u32;
    for n in page_numbers {
        if *n < 1 || *n > total {
            return Err(PdfError::msg(format!("page {n} out of range 1..={total}")));
        }
    }
    doc.delete_pages(page_numbers);
    Ok(())
}

/// Reorder pages. `order` is 1-based and must be a permutation of current pages.
pub fn reorder_pages(doc: &mut Document, order: &[u32]) -> Result<()> {
    let pages = doc.get_pages();
    let total = pages.len() as u32;
    let mut seen = vec![false; total as usize + 1];
    for n in order {
        if *n < 1 || *n > total {
            return Err(PdfError::msg(format!("page {n} out of range 1..={total}")));
        }
        if seen[*n as usize] {
            return Err(PdfError::msg("duplicate page number in order"));
        }
        seen[*n as usize] = true;
    }
    if order.len() as u32 != total {
        return Err(PdfError::msg(format!(
            "order has {} entries but document has {total} pages",
            order.len()
        )));
    }

    let root_pages_id = doc
        .catalog()
        .ok()
        .and_then(|c| c.get(b"Pages").ok())
        .and_then(|o| o.as_reference().ok())
        .ok_or_else(|| PdfError::msg("document has no page tree"))?;

    let kids = doc
        .get_dictionary(root_pages_id)
        .ok()
        .and_then(|d| d.get(b"Kids").ok())
        .and_then(|o| o.as_array().ok())
        .cloned();
    let is_flat = kids
        .as_ref()
        .map(|k| {
            k.iter().all(|o| {
                o.as_reference()
                    .map(|id| {
                        doc.get_dictionary(id)
                            .map(|d| {
                                d.get(b"Type")
                                    .map(|t| *t == Object::Name(b"Page".to_vec()))
                                    .unwrap_or(false)
                            })
                            .unwrap_or(false)
                    })
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false);

    let new_kids: Vec<Object> = order.iter().map(|n| Object::Reference(pages[n])).collect();

    if is_flat {
        let node = doc.get_dictionary_mut(root_pages_id)?;
        node.set("Kids", Object::Array(new_kids));
        node.set("Count", Object::Integer(order.len() as i64));
    } else {
        for id in pages.values() {
            materialize_inherited(doc, *id);
        }
        for n in order {
            let id = pages[n];
            if let Ok(dict) = doc.get_dictionary_mut(id) {
                dict.set("Parent", Object::Reference(root_pages_id));
            }
        }
        let node = doc.get_dictionary_mut(root_pages_id)?;
        node.set("Kids", Object::Array(new_kids));
        node.set("Count", Object::Integer(order.len() as i64));
    }
    Ok(())
}

/// Ensure a page owns its inherited `Resources` and `MediaBox` so the page can
/// be safely re-parented when flattening a nested page tree.
fn materialize_inherited(doc: &mut Document, page_id: ObjectId) {
    let res = inherited_resources(doc, page_id);
    let mb = inherited_media_box(doc, page_id);
    if let Ok(dict) = doc.get_dictionary_mut(page_id) {
        let has_res = dict.get(b"Resources").is_ok();
        if !has_res {
            if let Some(r) = res {
                dict.set("Resources", Object::Dictionary(r));
            }
        }
        let has_mb = dict.get(b"MediaBox").is_ok();
        if !has_mb {
            if let Some(m) = mb {
                dict.set("MediaBox", m);
            }
        }
    }
}

fn inherited_resources(doc: &Document, page_id: ObjectId) -> Option<lopdf::Dictionary> {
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

fn inherited_media_box(doc: &Document, page_id: ObjectId) -> Option<Object> {
    let mut current = page_id;
    let mut depth = 0;
    while depth < 64 {
        if let Ok(Object::Dictionary(dict)) = doc.get_object(current) {
            if let Ok(mb) = dict.get(b"MediaBox") {
                return Some(mb.clone());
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

/// Extract (keep) the given 1-based pages into a brand new document.
pub fn extract_pages(doc: &Document, keep: &[u32]) -> Result<Document> {
    let total = doc.get_pages().len() as u32;
    for n in keep {
        if *n < 1 || *n > total {
            return Err(PdfError::msg(format!("page {n} out of range 1..={total}")));
        }
    }
    let mut new_doc = doc.clone();
    let drop: Vec<u32> = (1..=total).filter(|n| !keep.contains(n)).collect();
    if !drop.is_empty() {
        new_doc.delete_pages(&drop);
    }
    Ok(new_doc)
}

/// Merge several documents into one. Pages are concatenated in argument order.
pub fn merge(documents: Vec<Document>) -> Result<Document> {
    let mut max_id = 1u32;
    let mut all_pages: BTreeMap<ObjectId, Object> = BTreeMap::new();
    let mut all_objects: BTreeMap<ObjectId, Object> = BTreeMap::new();

    for mut document in documents {
        document.renumber_objects_with(max_id);
        max_id = document.max_id + 1;
        let pages = document.get_pages();
        for (_num, id) in pages {
            if let Ok(obj) = document.get_object(id) {
                all_pages.insert(id, obj.clone());
            }
        }
        all_objects.extend(document.objects);
    }

    let mut doc = Document::with_version("1.7");
    // Start allocating new ids above every imported object to avoid collisions.
    doc.max_id = all_objects.keys().map(|(n, _)| *n).max().unwrap_or(0);
    let pages_id = doc.new_object_id();

    let count = all_pages.len() as i64;
    let mut page_ids: Vec<Object> = all_pages.keys().map(|id| Object::Reference(*id)).collect();
    let pages_dict = dictionary! {
        "Type" => "Pages",
        "Count" => count,
        "Kids" => std::mem::take(&mut page_ids),
    };
    doc.objects.insert(pages_id, Object::Dictionary(pages_dict));

    for (id, obj) in all_objects {
        doc.objects.insert(id, obj);
    }

    for id in all_pages.keys() {
        if let Ok(Object::Dictionary(dict)) = doc.get_object_mut(*id) {
            dict.set("Parent", Object::Reference(pages_id));
        }
    }

    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
    });
    doc.trailer.set("Root", Object::Reference(catalog_id));
    doc.compress();
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_doc(pages: usize) -> (Document, Vec<ObjectId>) {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let mut kids = Vec::new();
        let mut ids = Vec::new();
        for i in 0..pages {
            let font_id = doc.add_object(dictionary! {
                "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
            });
            let content = lopdf::content::Content {
                operations: vec![lopdf::content::Operation::new(
                    "Tj",
                    vec![Object::string_literal(format!("page{i}"))],
                )],
            };
            let content_id = doc.add_object(lopdf::Stream::new(
                dictionary! {},
                content.encode().unwrap(),
            ));
            let page_id = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => Object::Reference(pages_id),
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => Object::Reference(font_id) } },
                "Contents" => Object::Reference(content_id),
            });
            kids.push(Object::Reference(page_id));
            ids.push(page_id);
        }
        let pages = dictionary! { "Type"=>"Pages","Kids"=>kids,"Count"=>pages as i64 };
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let catalog = doc.add_object(dictionary! { "Type"=>"Catalog","Pages"=>Object::Reference(pages_id) });
        doc.trailer.set("Root", Object::Reference(catalog));
        (doc, ids)
    }

    #[test]
    fn page_count_and_size() {
        let (doc, _) = build_doc(3);
        assert_eq!(doc.get_pages().len(), 3);
        let info = crate::info(&doc);
        assert_eq!(info.page_count, 3);
        assert_eq!(info.page_sizes[0], (612.0, 792.0));
    }

    #[test]
    fn rotate_sets_and_accumulates() {
        let (mut doc, ids) = build_doc(2);
        rotate_pages(&mut doc, &[1], 90).unwrap();
        rotate_pages(&mut doc, &[1], 90).unwrap();
        let obj = doc.get_object(ids[0]).unwrap().as_dict().unwrap();
        assert_eq!(obj.get(b"Rotate").unwrap().as_i64().unwrap(), 180);
    }

    #[test]
    fn delete_reduces_pages() {
        let (mut doc, _) = build_doc(5);
        delete_pages(&mut doc, &[2, 4]).unwrap();
        assert_eq!(doc.get_pages().len(), 3);
    }

    #[test]
    fn reorder_moves_pages() {
        let (mut doc, _) = build_doc(3);
        reorder_pages(&mut doc, &[3, 1, 2]).unwrap();
        assert_eq!(doc.get_pages().len(), 3);
    }

    #[test]
    fn reorder_rejects_bad_order() {
        let (mut doc, _) = build_doc(3);
        assert!(reorder_pages(&mut doc, &[1, 1, 2]).is_err());
        assert!(reorder_pages(&mut doc, &[1, 2]).is_err());
    }

    #[test]
    fn extract_keeps_subset() {
        let (doc, _) = build_doc(5);
        let out = extract_pages(&doc, &[2, 4, 5]).unwrap();
        assert_eq!(out.get_pages().len(), 3);
    }

    #[test]
    fn merge_concatenates() {
        let (a, _) = build_doc(2);
        let (b, _) = build_doc(3);
        let out = merge(vec![a, b]).unwrap();
        assert_eq!(out.get_pages().len(), 5);
    }
}
