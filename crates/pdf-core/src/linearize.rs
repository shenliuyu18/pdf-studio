//! PDF linearization (Fast Web View, ISO 32000-1 Annex F) implemented in pure Rust on lopdf.
//! Classic-xref two-section layout (first-page xref + main xref) with a FlateDecode primary hint stream
//! containing page-offset and shared-object hint tables.

use crate::{PdfError, Result};
use lopdf::{Document, Object, ObjectId, Stream, StringFormat, Writer};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};

fn bits_needed(v: usize) -> usize {
    if v == 0 { 0 } else { 32 - (v as u32).leading_zeros() as usize }
}

struct BitWriter { out: Vec<u8>, cur: u8, nbits: u8 }
impl BitWriter {
    fn new() -> Self { Self { out: Vec::new(), cur: 0, nbits: 0 } }
    fn write_bits(&mut self, val: u64, bits: usize) {
        if bits == 0 { return; }
        for i in (0..bits).rev() {
            self.cur = (self.cur << 1) | (((val >> i) & 1) as u8);
            self.nbits += 1;
            if self.nbits == 8 { self.out.push(self.cur); self.cur = 0; self.nbits = 0; }
        }
    }
    fn flush(&mut self) {
        if self.nbits > 0 { self.cur <<= 8 - self.nbits; self.out.push(self.cur); self.cur = 0; self.nbits = 0; }
    }
}
fn write_vec(w: &mut BitWriter, vals: &[u64], bits: usize) {
    for &v in vals { w.write_bits(v, bits); }
    w.flush();
}
fn write_vec_vec(w: &mut BitWriter, rows: &[Vec<u64>], bits: usize) {
    for r in rows { for &v in r { w.write_bits(v, bits); } }
    w.flush();
}

fn ser_object(id: ObjectId, obj: &Object) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    let owned;
    let use_obj = match obj {
        Object::Stream(s) => {
            owned = Object::Stream({ let mut ns = s.clone(); ns.dict.set("Length", ns.content.len() as i64); ns });
            &owned
        }
        _ => obj,
    };
    Writer::write_object(&mut body, use_obj).map_err(|e| PdfError::msg(format!("序列化对象失败: {e}")))?;
    let mut full = format!("{} {} obj\n", id.0, id.1).into_bytes();
    full.extend_from_slice(&body);
    full.extend_from_slice(b"\nendobj\n");
    Ok(full)
}

fn collect_refs_in_obj(obj: &Object, out: &mut Vec<ObjectId>, skip_parent_thumb: bool) {
    match obj {
        Object::Reference(r) => out.push(*r),
        Object::Array(a) => for x in a { collect_refs_in_obj(x, out, skip_parent_thumb); },
        Object::Dictionary(d) => for (k, v) in d.iter() {
            if skip_parent_thumb && (k.as_slice() == b"Parent" || k.as_slice() == b"Thumb") { continue; }
            collect_refs_in_obj(v, out, skip_parent_thumb);
        },
        Object::Stream(s) => for (k, v) in s.dict.iter() { collect_refs_in_obj(v, out, skip_parent_thumb); },
        _ => {}
    }
}

fn remap_obj(obj: &Object, map: &HashMap<ObjectId, ObjectId>) -> Object {
    match obj {
        Object::Reference(r) => Object::Reference(map.get(r).copied().unwrap_or(*r)),
        Object::Array(a) => Object::Array(a.iter().map(|x| remap_obj(x, map)).collect()),
        Object::Dictionary(d) => { let mut nd = lopdf::Dictionary::new(); for (k, v) in d.iter() { nd.set(k.clone(), remap_obj(v, map)); } Object::Dictionary(nd) }
        Object::Stream(s) => {
            let mut ns = s.clone();
            let mut nd = lopdf::Dictionary::new();
            for (k, v) in s.dict.iter() { nd.set(k.clone(), remap_obj(v, map)); }
            ns.dict = nd;
            Object::Stream(ns)
        }
        other => other.clone(),
    }
}

fn all_reachable(doc: &Document, seeds: &[ObjectId]) -> Vec<ObjectId> {
    let mut seen = BTreeSet::new();
    let mut stack = seeds.to_vec();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) { continue; }
        if let Ok(o) = doc.get_object(id) {
            let mut refs = Vec::new();
            collect_refs_in_obj(o, &mut refs, false);
            for r in refs { if !seen.contains(&r) { stack.push(r); } }
        }
    }
    seen.into_iter().collect()
}

fn make_lind_bytes(lind_num: u32, l_len: u64, h_off: u64, h_len: u64, o_obj: u32, e_off: u64, n_pages: u64, t_off: u64) -> Vec<u8> {
    format!(
        "{lind_num} 0 obj\n<< /Linearized 1 /L {l_len:<14} /H [ {h_off:<14} {h_len:<14} ] /O {o_obj:<12} /E {e_off:<14} /N {n_pages:<12} /T {t_off:<14} >>\nendobj\n"
    ).into_bytes()
}

struct LayoutResult {
    buf: Vec<u8>,
    offsets: HashMap<ObjectId, usize>,
    lind_off: usize,
    lind_len: usize,
    fp_trailer_off: usize,
    fp_trailer_len: usize,
    xref_items_start: usize,
    hint_off: usize,
    e_off: usize,
    main_xref_off: usize,
    t_off: usize,
}

#[allow(clippy::too_many_arguments)]
fn run_layout(
    version: &str,
    hint_bytes: Option<&[u8]>,
    lind_num: u32,
    hint_id: ObjectId,
    part4_new: &[ObjectId],
    part6_new: &[ObjectId],
    low_new: &[ObjectId],
    new_ser: &HashMap<ObjectId, Vec<u8>>,
    root_new: ObjectId,
    info_new: Option<ObjectId>,
    id1: &str,
    id2: &str,
) -> Result<LayoutResult> {
    let mut out: Vec<u8> = Vec::new();
    let ver_s = version.trim().trim_start_matches("PDF-");
    let ver_s = if ver_s.is_empty() { "1.7" } else { ver_s };
    out.extend_from_slice(format!("%PDF-{ver_s}\n").as_bytes());
    out.extend_from_slice(b"%\xE2\xE3\xCF\xD3\n");

    let lind_off = out.len();
    out.extend_from_slice(&make_lind_bytes(lind_num, 999999999999, 999999999999, 999999999999, u32::MAX, 999999999999, 999999999999, 999999999999));
    let lind_len = out.len() - lind_off;

    // First-page xref section (entries patched with real pass offsets after layout)
    out.extend_from_slice(b"xref\n");
    let fp_first = lind_num;
    let fp_count = 1 + part4_new.len() + 1 + part6_new.len();
    out.extend_from_slice(format!("{fp_first} {fp_count}\n").as_bytes());
    let xref_items_start = out.len();
    for _ in 0..fp_count { out.extend_from_slice(b"0000000000 00000 n \n"); }

    let fp_trailer_off = out.len();
    let info_part = info_new.map(|r| format!(" /Info {} {} R", r.0, r.1)).unwrap_or_default();
    let fp_trailer = format!(
        "trailer << /Root {} {} R /Size {:<12} /Prev {:<15}{info_part} /ID [{id1}{id2}] >>\n",
        root_new.0, root_new.1, fp_first as u64 + fp_count as u64, 0u64
    );
    out.extend_from_slice(fp_trailer.as_bytes());
    let fp_trailer_len = fp_trailer.len();
    out.extend_from_slice(b"startxref\n0\n%%EOF\n");

    let mut offsets: HashMap<ObjectId, usize> = HashMap::new();
    offsets.insert((lind_num, 0u16), lind_off);
    for &id in part4_new { offsets.insert(id, out.len()); out.extend_from_slice(&new_ser[&id]); }
    let hint_off = out.len();
    offsets.insert(hint_id, hint_off);
    if let Some(hb) = hint_bytes { out.extend_from_slice(hb); }
    for &id in part6_new { offsets.insert(id, out.len()); out.extend_from_slice(&new_ser[&id]); }
    let e_off = out.len();
    for &id in low_new { offsets.insert(id, out.len()); out.extend_from_slice(&new_ser[&id]); }

    let main_xref_off = out.len();
    let l_low = low_new.len();
    out.extend_from_slice(b"xref\n0 ");
    out.extend_from_slice(format!("{}\n", l_low + 1).as_bytes());
    let t_off = main_xref_off + format!("xref\n0 {}", l_low + 1).len(); // index of '\n' before first xref entry
    out.extend_from_slice(b"0000000000 65535 f \n");
    for id in low_new {
        let off = offsets[id];
        out.extend_from_slice(format!("{:010} 00000 n \n", off).as_bytes());
    }
    out.extend_from_slice(format!("trailer << /Size {} /ID [{id1}{id2}] >>\n", l_low + 1).as_bytes());
    out.extend_from_slice(format!("startxref\n{}\n%%EOF\n", lind_off + lind_len).as_bytes());

    Ok(LayoutResult { buf: out, offsets, lind_off, lind_len, fp_trailer_off, fp_trailer_len, xref_items_start, hint_off, e_off, main_xref_off, t_off })
}


fn collect_outline_ids(orig: &Document, root_id: ObjectId) -> Vec<ObjectId> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let outlines_id = orig.get_object(root_id).ok()
        .and_then(|o| o.as_dict().ok())
        .and_then(|d| d.get(b"Outlines").ok())
        .and_then(|o| o.as_reference().ok());
    if let Some(or) = outlines_id {
        let mut stack = vec![or];
        if seen.insert(or) { out.push(or); }
        while let Some(id) = stack.pop() {
            if let Ok(obj) = orig.get_object(id) {
                if let Ok(d) = obj.as_dict() {
                    for key in [b"First".as_slice(), b"Last".as_slice(), b"Next".as_slice()] {
                        if let Ok(o) = d.get(key) {
                            if let Ok(r) = o.as_reference() {
                                if seen.insert(r) { out.push(r); stack.push(r); }
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

pub fn linearize_pdf_bytes(pdf_bytes: &[u8]) -> Result<Vec<u8>> {
    let orig = crate::load(pdf_bytes).map_err(|e| PdfError::msg(format!("读取 PDF 失败: {e}")))?;
    if orig.is_encrypted() { return Err(PdfError::msg("线性化不支持加密 PDF，请先解除密码保护")); }
    let pages_map = orig.get_pages();
    let npages = pages_map.len();
    if npages == 0 { return Err(PdfError::msg("PDF 没有页面，无法线性化")); }
    let page_ids: Vec<ObjectId> = pages_map.values().copied().collect();
    let page_id_set: HashSet<ObjectId> = page_ids.iter().copied().collect();
    let root_id = orig.trailer.get(b"Root").ok().and_then(|o| o.as_reference().ok())
        .ok_or_else(|| PdfError::msg("PDF 缺少 Root 目录引用"))?;
    let info_ref: Option<ObjectId> = orig.trailer.get(b"Info").ok().and_then(|o| o.as_reference().ok());

    let mut seeds = vec![root_id];
    if let Some(ir) = info_ref { seeds.push(ir); }
    let all_objs: BTreeSet<ObjectId> = all_reachable(&orig, &seeds).into_iter().collect();

    // Open-document objects in Part 4: catalog root + /AcroForm closure (fields, widgets, AP, DR — excluding page dicts).
    let acroform_set: HashSet<ObjectId> = (|| {
        let mut set = HashSet::new();
        let af_obj = orig.get_object(root_id).ok()
            .and_then(|o| o.as_dict().ok())
            .and_then(|d| d.get(b"AcroForm").ok());
        let mut stack: Vec<ObjectId> = Vec::new();
        if let Some(afo) = af_obj {
            if let Some(r) = afo.as_reference().ok() { stack.push(r); }
            collect_refs_in_obj(afo, &mut stack, true);
        }
        while let Some(id) = stack.pop() {
            if page_id_set.contains(&id) || id == root_id || !set.insert(id) { continue; }
            if let Ok(o) = orig.get_object(id) {
                let mut refs = Vec::new();
                collect_refs_in_obj(o, &mut refs, true);
                for r in refs { if !page_id_set.contains(&r) { stack.push(r); } }
            }
        }
        set
    })();
    let part4_ids_set: BTreeSet<ObjectId> = acroform_set.iter().copied().collect();
    let part4: Vec<ObjectId> = std::iter::once(root_id).chain(part4_ids_set.iter().copied()).collect();
    let mut page_sets: Vec<HashSet<ObjectId>> = vec![HashSet::new(); npages];
    let mut page_ordered: Vec<Vec<ObjectId>> = vec![Vec::new(); npages];
    for (i, &pid) in page_ids.iter().enumerate() {
        let mut visited: HashSet<ObjectId> = HashSet::new();
        let mut order = Vec::new();
        let mut stack: Vec<ObjectId> = Vec::new();
        if let Ok(pobj) = orig.get_object(pid) { collect_refs_in_obj(pobj, &mut stack, true); }
        while let Some(id) = stack.pop() {
            if id == root_id || page_id_set.contains(&id) || acroform_set.contains(&id) { continue; }
            if !visited.insert(id) { continue; }
            order.push(id);
            if let Ok(o) = orig.get_object(id) {
                let mut refs = Vec::new();
                collect_refs_in_obj(o, &mut refs, true);
                for r in refs { stack.push(r); }
            }
        }
        for id in order { page_sets[i].insert(id); page_ordered[i].push(id); }
    }

    let part4: Vec<ObjectId> = std::iter::once(root_id).chain(acroform_set.iter().copied().collect::<BTreeSet<_>>()).collect();
    let mut part6_private: Vec<ObjectId> = Vec::new();
    let mut part6_shared: Vec<ObjectId> = Vec::new();
    let mut part7_private: Vec<Vec<ObjectId>> = vec![Vec::new(); npages];
    let mut part8_shared: Vec<ObjectId> = Vec::new();
    let mut part9_rest: Vec<ObjectId> = Vec::new();

    let outline_ids: Vec<ObjectId> = collect_outline_ids(&orig, root_id);
    let outline_set: HashSet<ObjectId> = outline_ids.iter().copied().collect();
    for &oid in &all_objs {
        if oid == root_id || page_id_set.contains(&oid) || outline_set.contains(&oid) || acroform_set.contains(&oid) { continue; }
        let is_pages_tree_node = orig.get_object(oid).ok().and_then(|o| o.as_dict().ok())
            .and_then(|d| d.get(b"Type").ok()).and_then(|t| t.as_name().ok()) == Some(b"Pages");
        if is_pages_tree_node { part9_rest.push(oid); continue; }
        let users: Vec<usize> = (0..npages).filter(|&i| page_sets[i].contains(&oid)).collect();
        if users.contains(&0) {
            if users.len() == 1 { part6_private.push(oid); } else { part6_shared.push(oid); }
        } else if users.len() >= 2 {
            part8_shared.push(oid);
        } else if users.len() == 1 {
            part7_private[users[0]].push(oid);
        } else {
            part9_rest.push(oid);
        }
    }
    let mut part9: Vec<ObjectId> = Vec::new();
    // Keep outline objects contiguous as a dedicated run in Part 9
    part9.extend(outline_ids.iter().copied());
    for oid in part9_rest.drain(..) { part9.push(oid); }
    let mut part6: Vec<ObjectId> = vec![page_ids[0]];
    part6.extend_from_slice(&part6_private);
    part6.extend_from_slice(&part6_shared);

    let mut part7: Vec<ObjectId> = Vec::new();
    let mut page7_nobjects: Vec<usize> = vec![0; npages];
    for i in 1..npages {
        part7.push(page_ids[i]);
        part7.extend_from_slice(&part7_private[i]);
        page7_nobjects[i] = 1 + part7_private[i].len();
    }

    // Low object numbers 1..=L_low: part7 + part8 + part9 (written in ascending id order after part6)
    let mut low_list: Vec<ObjectId> = Vec::new();
    low_list.extend_from_slice(&part7);
    low_list.extend_from_slice(&part8_shared);
    low_list.extend_from_slice(&part9);
    let l_low = low_list.len();

    // High first-page object ids: lind at S_high, then part4, hint, then part6
    let s_high: u32 = l_low as u32 + 1;
    let lind_new_id: ObjectId = (s_high, 0u16);
    let hint_new_id: ObjectId = (s_high + part4.len() as u32 + 1, 0u16);
    // exclusive end of contiguous first-page high id block computed after part6_new assignment

    let mut old_to_new: HashMap<ObjectId, ObjectId> = HashMap::new();
    for (idx, &old) in low_list.iter().enumerate() { old_to_new.insert(old, (idx as u32 + 1, 0u16)); }
    for (idx, &old) in part4.iter().enumerate() { old_to_new.insert(old, (s_high + 1 + idx as u32, 0u16)); }
    for (idx, &old) in part6.iter().enumerate() { old_to_new.insert(old, (s_high + 2 + part4.len() as u32 + idx as u32, 0u16)); }

    let mut new_ser: HashMap<ObjectId, Vec<u8>> = HashMap::new();
    for (&old, &new) in &old_to_new {
        let o = orig.get_object(old).map_err(|e| PdfError::msg(format!("读取对象失败: {e}")))?;
        let ro = remap_obj(o, &old_to_new);
        new_ser.insert(new, ser_object(new, &ro)?);
    }
    let mut part4_new: Vec<ObjectId> = part4.iter().map(|o| old_to_new[o]).collect();
    let part6_new: Vec<ObjectId> = part6.iter().map(|o| old_to_new[o]).collect();
    let low_new: Vec<ObjectId> = (1..=l_low as u32).map(|n| (n, 0u16)).collect();
    let root_new = old_to_new[&root_id];
    let info_new: Option<ObjectId> = info_ref.and_then(|r| old_to_new.get(&r).copied());

    // Document ID strings
    let id_arr: Vec<String> = match orig.trailer.get(b"ID").ok().and_then(|o| o.as_array().ok()) {
        Some(arr) => arr.iter().map(|o| match o {
            Object::String(b, _) => format!("<{}>", hex::encode_upper(b)),
            _ => "<00000000000000000000000000000000>".to_string(),
        }).collect(),
        None => {
            let h = hex::encode_upper(&Sha256::digest(pdf_bytes));
            vec![format!("<{}>", &h[..32]), format!("<{}>", &h[32..64])]
        }
    };
    let id1 = id_arr.first().cloned().unwrap_or_else(|| "<00000000000000000000000000000000>".into());
    let id2 = id_arr.get(1).cloned().unwrap_or_else(|| id1.clone());

    // PASS 1: layout WITHOUT hint stream bytes to compute pass-1 object positions (hint table coordinate basis)
    let p1 = run_layout(&orig.version, None, lind_new_id.0, hint_new_id, &part4_new, &part6_new, &low_new, &new_ser, root_new, info_new, &id1, &id2)?;
    let hint_off = p1.hint_off as u64;

    // Page hint table data
    let page_new_groups: Vec<Vec<ObjectId>> = {
        let mut v = vec![part6_new.clone()];
        for i in 1..npages {
            let mut g = vec![old_to_new[&page_ids[i]]];
            for &old in &part7_private[i] { g.push(old_to_new[&old]); }
            v.push(g);
        }
        v
    };
    let page_lengths: Vec<usize> = page_new_groups.iter().map(|g| g.iter().map(|id| new_ser[id].len()).sum()).collect();
    let page_nobjects: Vec<usize> = {
        let mut v = vec![part6.len()];
        for i in 1..npages { v.push(page7_nobjects[i]); }
        v
    };
    let min_nobjects = *page_nobjects.iter().min().unwrap_or(&0);
    let max_nobjects = *page_nobjects.iter().max().unwrap_or(&0);
    let first_page_offset_p1 = p1.offsets[&part6_new[0]] as u64;
    let min_page_length = *page_lengths.iter().min().unwrap_or(&0);
    let max_page_length = *page_lengths.iter().max().unwrap_or(&0);

    let shared_set: HashSet<ObjectId> = part6_shared.iter().copied().chain(part8_shared.iter().copied()).collect();
    let mut shared_table_objs: Vec<ObjectId> = part6.clone();
    shared_table_objs.extend_from_slice(&part8_shared);
    let nshared_first_page = part6.len();
    let nshared_total = shared_table_objs.len();
    let mut obj_to_shared_idx: HashMap<ObjectId, usize> = HashMap::new();
    for (idx, &oid) in shared_table_objs.iter().enumerate() { obj_to_shared_idx.insert(oid, idx); }

    let mut page_shared_ids: Vec<Vec<usize>> = vec![Vec::new(); npages];
    for i in 1..npages {
        for &oid in &page_ordered[i] {
            if shared_set.contains(&oid) {
                if let Some(&si) = obj_to_shared_idx.get(&oid) { page_shared_ids[i].push(si); }
            }
        }
    }
    let max_shared = page_shared_ids.iter().map(|v| v.len()).max().unwrap_or(0);

    let nbits_delta_nobjects = bits_needed(max_nobjects - min_nobjects);
    let nbits_delta_page_length = bits_needed(max_page_length - min_page_length);
    let nbits_nshared_objects = bits_needed(max_shared);
    let nbits_shared_identifier = bits_needed(nshared_total);

    let mut pw = BitWriter::new();
    pw.write_bits(min_nobjects as u64, 32);
    pw.write_bits(first_page_offset_p1, 32);
    pw.write_bits(nbits_delta_nobjects as u64, 16);
    pw.write_bits(min_page_length as u64, 32);
    pw.write_bits(nbits_delta_page_length as u64, 16);
    pw.write_bits(0, 32);
    pw.write_bits(0, 16);
    pw.write_bits(min_page_length as u64, 32);
    pw.write_bits(nbits_delta_page_length as u64, 16);
    pw.write_bits(nbits_nshared_objects as u64, 16);
    pw.write_bits(nbits_shared_identifier as u64, 16);
    pw.write_bits(0, 16);
    pw.write_bits(4, 16);
    write_vec(&mut pw, &page_nobjects.iter().map(|&n| (n - min_nobjects) as u64).collect::<Vec<_>>(), nbits_delta_nobjects);
    let dplen: Vec<u64> = page_lengths.iter().map(|&l| (l - min_page_length) as u64).collect();
    write_vec(&mut pw, &dplen, nbits_delta_page_length);
    write_vec(&mut pw, &(0..npages).map(|i| if i == 0 { 0 } else { page_shared_ids[i].len() as u64 }).collect::<Vec<_>>(), nbits_nshared_objects);
    let id_rows: Vec<Vec<u64>> = (0..npages).map(|i| if i == 0 { Vec::new() } else { page_shared_ids[i].iter().map(|&x| x as u64).collect() }).collect();
    write_vec_vec(&mut pw, &id_rows, nbits_shared_identifier);
    let num_rows: Vec<Vec<u64>> = id_rows.iter().map(|r| vec![0u64; r.len()]).collect();
    write_vec_vec(&mut pw, &num_rows, 0);
    write_vec(&mut pw, &vec![0u64; npages], 0); // delta_content_offset (0 bits)
    write_vec(&mut pw, &dplen, nbits_delta_page_length);
    let page_table_bytes = pw.out;

    // Shared object hint table: 1 object per group, nbits_nobjects = 0, nobjects_minus_one all 0
    let group_lengths: Vec<usize> = shared_table_objs.iter().map(|old| new_ser[&old_to_new[old]].len()).collect();
    let min_glen = group_lengths.iter().min().copied().unwrap_or(0);
    let max_glen = group_lengths.iter().max().copied().unwrap_or(0);
    let nbits_dglen = bits_needed(max_glen - min_glen);
    let first_shared_obj_val: u64 = if !part8_shared.is_empty() { old_to_new[&part8_shared[0]].0 as u64 } else { 0 };
    let first_shared_off_val: u64 = if !part8_shared.is_empty() { p1.offsets[&old_to_new[&part8_shared[0]]] as u64 } else { 0 };

    let mut sw = BitWriter::new();
    sw.write_bits(first_shared_obj_val, 32);
    sw.write_bits(first_shared_off_val, 32);
    sw.write_bits(nshared_first_page as u64, 32);
    sw.write_bits(nshared_total as u64, 32);
    sw.write_bits(0, 16);
    sw.write_bits(min_glen as u64, 32);
    sw.write_bits(nbits_dglen as u64, 16);
    let dglen: Vec<u64> = group_lengths.iter().map(|&l| (l - min_glen) as u64).collect();
    write_vec(&mut sw, &dglen, nbits_dglen);
    write_vec(&mut sw, &vec![0u64; nshared_total], 1); // signature_present bits
    write_vec(&mut sw, &vec![0u64; nshared_total], 0); // nobjects_minus_one (0 bits)
    let shared_table_bytes = sw.out;

    let mut raw_hints = page_table_bytes.clone();
    raw_hints.extend_from_slice(&shared_table_bytes);
    let outline_table_off = raw_hints.len();
    let has_outlines = !outline_ids.is_empty();
    if has_outlines {
        let first_oid_new = old_to_new[&outline_ids[0]];
        let first_off = p1.offsets[&first_oid_new] as u64;
        let group_len: usize = outline_ids.iter().map(|oid| new_ser[&old_to_new[oid]].len()).sum();
        // writeHGeneric: 4 x 32-bit big-endian integers
        for v in [first_oid_new.0 as u64, first_off, outline_ids.len() as u64, group_len as u64] {
            for b in (v as u32).to_be_bytes() { raw_hints.push(b); }
        }
    }
    let mut hd = lopdf::dictionary! { "S" => page_table_bytes.len() as i64 };
    if has_outlines { hd.set("O", outline_table_off as i64); }
    let mut hstream = Stream::new(hd, raw_hints);
    hstream.compress().map_err(|e| PdfError::msg(format!("提示流压缩失败: {e}")))?;
    hstream.dict.set("S", page_table_bytes.len() as i64);
    let hint_full_bytes = ser_object(hint_new_id, &Object::Stream(hstream))?;
    let hint_obj_len = hint_full_bytes.len();

    // PASS 2: layout WITH hint stream bytes inserted; slot lengths identical to pass 1
    let mut p2 = run_layout(&orig.version, Some(&hint_full_bytes), lind_new_id.0, hint_new_id, &part4_new, &part6_new, &low_new, &new_ser, root_new, info_new, &id1, &id2)?;
    let out_len = p2.buf.len();
    let final_lind = make_lind_bytes(lind_new_id.0, out_len as u64, hint_off, hint_obj_len as u64, part6_new[0].0, p2.e_off as u64, npages as u64, p2.t_off as u64);
    assert_eq!(final_lind.len(), p2.lind_len, "lind slot length changed");
    p2.buf[p2.lind_off..p2.lind_off + p2.lind_len].copy_from_slice(&final_lind);

    // First-page xref entries: lind, part4, hint, part6 in exact contiguous high id order
    let mut fp_ids: Vec<ObjectId> = vec![lind_new_id];
    fp_ids.extend_from_slice(&part4_new);
    fp_ids.push(hint_new_id);
    fp_ids.extend_from_slice(&part6_new);
    let e_high_u32 = fp_ids.iter().map(|id| id.0).max().unwrap_or(s_high) + 1;
    assert_eq!(fp_ids.len() as u32, e_high_u32 - s_high);
    for (idx, id) in fp_ids.iter().enumerate() { assert_eq!(id.0, s_high + idx as u32, "first-page ids must be contiguous"); }
    for (i, id) in fp_ids.iter().enumerate() {
        let off = p2.offsets[id];
        let line = format!("{:010} 00000 n \n", off);
        assert_eq!(line.len(), 20);
        let pos = p2.xref_items_start + i * 20;
        p2.buf[pos..pos + 20].copy_from_slice(line.as_bytes());
    }

    // First-page trailer /Prev = main xref offset (fixed template length)
    let info_part = info_new.map(|r| format!(" /Info {} {} R", r.0, r.1)).unwrap_or_default();
    let fp_tr_final = format!(
        "trailer << /Root {} {} R /Size {:<12} /Prev {:<15}{info_part} /ID [{id1}{id2}] >>\n",
        root_new.0, root_new.1, fp_ids.iter().map(|id| id.0).max().unwrap_or(1) as u64 + 1, p2.main_xref_off as u64
    );
    assert_eq!(fp_tr_final.len(), p2.fp_trailer_len, "fp trailer slot length changed");
    p2.buf[p2.fp_trailer_off..p2.fp_trailer_off + p2.fp_trailer_len].copy_from_slice(fp_tr_final.as_bytes());

    let out = p2.buf;
    let check_doc = crate::load(&out).map_err(|e| PdfError::msg(format!("线性化结果重载失败: {e}")))?;
    if let Some(l) = &check_doc.linearization {
        if l.file_length != out.len() as u64 { return Err(PdfError::msg("线性化 /L 与实际文件长度不符")); }
    } else {
        return Err(PdfError::msg("线性化结果未被 lopdf 识别出 /Linearization 参数"));
    }
    if check_doc.get_pages().len() != npages { return Err(PdfError::msg("线性化后页数变化")); }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;

    #[test]
    fn linearizes_multipage_pdf_with_contiguous_xref_and_valid_structure() {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let fid = doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica"});
        let mut kids = Vec::new();
        for i in 1..=5 {
            let sid = doc.add_object(Stream::new(lopdf::dictionary! {}, format!("BT /F1 12 Tf 72 700 Td (Page {i}) Tj ET").into_bytes()));
            let pid = doc.add_object(dictionary! {
                "Type"=>"Page","Parent"=>Object::Reference(pages_id),"MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],
                "Resources"=>dictionary!{"Font"=>dictionary!{"F1"=>Object::Reference(fid)}},"Contents"=>Object::Reference(sid),
            });
            kids.push(Object::Reference(pid));
        }
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! {"Type"=>"Pages","Kids"=>kids,"Count"=>5}));
        let cat = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>Object::Reference(pages_id)});
        doc.trailer.set("Root", Object::Reference(cat));
        let input = crate::save_to_bytes(&doc).unwrap();
        let lin = linearize_pdf_bytes(&input).unwrap();
        let reloaded = Document::load_mem(&lin).unwrap();
        assert!(reloaded.linearization.is_some());
        assert_eq!(reloaded.get_pages().len(), 5);
        let texts = crate::extract_text(&reloaded);
        assert!(texts[0].contains("Page 1") && texts[4].contains("Page 5"), "texts: {texts:?}");
    }
}
