//! Automatic form field detection from underscore fill-in blanks and batch AcroForm field creation.

use crate::forms::{add_form_field_v2, list_form_fields, NewFieldSpec};
use crate::textedit::analyze_text_runs;
use lopdf::Document;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormCandidate {
    pub page: u32,
    pub rect: [f32; 4],
    pub label: String,
}

fn is_cjk_wide(c: char) -> bool {
    let u = c as u32;
    (0x2E80..=0x9FFF).contains(&u) || (0xF900..=0xFAFF).contains(&u) || (0xFF00..=0xFFEF).contains(&u)
}

fn char_adv(c: char, size: f32) -> f32 {
    if c == '_' { size * 0.556 }
    else if c == '＿' || is_cjk_wide(c) { size }
    else { size * 0.52 }
}

fn rects_overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    let ax1 = a[0] + a[2].max(0.0);
    let ay1 = a[1] + a[3].max(0.0);
    let bx1 = b[0] + b[2].max(0.0);
    let by1 = b[1] + b[3].max(0.0);
    let ix = (ax1.min(bx1) - a[0].max(b[0])).max(0.0);
    let iy = (ay1.min(by1) - a[1].max(b[1])).max(0.0);
    let inter = ix * iy;
    let area_min = (a[2] * a[3]).abs().min((b[2] * b[3]).abs()).max(1.0);
    inter / area_min > 0.3
}

fn clean_label(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() { return None; }
    let base = t.trim_end_matches(['：', ':', ' ', '\t']);
    let seg = base.rsplit(['：', ':', '\t', ' ']).next().unwrap_or(base).trim();
    let cleaned: String = seg.chars().filter(|c| !c.is_control() && *c != '/' && *c != '\\').collect();
    let count = cleaned.chars().count();
    if count == 0 || count > 20 { None } else { Some(cleaned) }
}

pub fn detect_text_field_candidates(doc: &Document) -> Vec<FormCandidate> {
    let existing = list_form_fields(doc);
    let mut out: Vec<FormCandidate> = Vec::new();
    for (pnum, _) in doc.get_pages() {
        let runs = analyze_text_runs(doc, pnum).unwrap_or_default();
        for r in &runs {
            let chars: Vec<char> = r.text.chars().collect();
            let size = r.size.max(6.0);
            let mut i = 0usize;
            while i < chars.len() {
                if chars[i] == '_' || chars[i] == '＿' {
                    let ch_c = chars[i];
                    let s = i;
                    while i < chars.len() && chars[i] == ch_c { i += 1; }
                    let e = i;
                    let n = e - s;
                    if n < 3 { continue; }
                    let x_start: f32 = chars[..s].iter().map(|&c| char_adv(c, size)).sum::<f32>() + r.x;
                    let span_w: f32 = chars[s..e].iter().map(|&c| char_adv(c, size)).sum::<f32>();
                    let w = (span_w - 2.0).clamp(24.0, 420.0);
                    let rect = [x_start + 1.0, r.y - size * 0.3, w, size * 1.45];
                    if existing.iter().any(|f| f.page == pnum && rects_overlap(rect, f.rect)) { continue; }
                    if out.iter().any(|c| c.page == pnum && rects_overlap(rect, c.rect)) { continue; }

                    let label = runs.iter()
                        .filter(|o| o.index != r.index && (o.y - r.y).abs() < size * 0.35)
                        .filter_map(|o| {
                            let o_end = o.x + o.text.chars().map(|c| char_adv(c, size)).sum::<f32>();
                            if o_end <= x_start + size * 1.5 { Some((o_end, o.text.as_str())) } else { None }
                        })
                        .max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
                        .and_then(|(_, txt)| clean_label(txt));
                    let label = label.or_else(|| clean_label(&chars[..s].iter().collect::<String>())).unwrap_or_else(|| format!("字段{}", out.len() + 1));
                    out.push(FormCandidate { page: pnum, rect, label });
                } else {
                    i += 1;
                }
            }
        }
    }
    out
}

pub fn create_form_candidates(doc: &mut Document, candidates: &[FormCandidate]) -> Result<usize, String> {
    if candidates.is_empty() { return Ok(0); }
    let existing = list_form_fields(doc);
    let mut used_names: HashSet<String> = existing.iter().map(|f| f.name.clone()).collect();
    let mut next_num = used_names.len() + 1;
    let mut count = 0usize;
    for c in candidates {
        let name = loop {
            let cand = format!("field_{next_num}");
            next_num += 1;
            if used_names.insert(cand.clone()) { break cand; }
        };
        let spec = NewFieldSpec {
            page: c.page,
            name,
            kind: "text".to_string(),
            rect: c.rect,
            value: String::new(),
            options: Vec::new(),
            export_value: String::new(),
            tooltip: c.label.clone(),
            multiline: false,
            password: false,
            required: false,
            read_only: false,
            editable: true,
            font_size: 11.0,
        };
        add_form_field_v2(doc, &spec)?;
        count += 1;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Object, Stream};

    #[test]
    fn detects_underscores_with_labels_creates_fields_and_avoids_duplicates() {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let fid = doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica"});
        let content = "BT /F1 11 Tf 72 700 Td (Name: ) Tj (____________) Tj 0 -30 Td (Phone: ) Tj (__________) Tj ET";
        let sid = doc.add_object(Stream::new(dictionary! {}, content.as_bytes().to_vec()));
        let pid = doc.add_object(dictionary! {
            "Type"=>"Page","Parent"=>Object::Reference(pages_id),"MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],
            "Resources"=>dictionary!{"Font"=>dictionary!{"F1"=>Object::Reference(fid)}},"Contents"=>Object::Reference(sid),
        });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! {"Type"=>"Pages","Kids"=>vec![Object::Reference(pid)],"Count"=>1}));
        let cat = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>Object::Reference(pages_id)});
        doc.trailer.set("Root", Object::Reference(cat));

        let cands = detect_text_field_candidates(&doc);
        assert_eq!(cands.len(), 2, "expected 2 underscore fields, got {cands:?}");
        assert_eq!(cands[0].label, "Name");
        assert_eq!(cands[1].label, "Phone");
        assert!(cands[0].rect[2] > 30.0 && cands[0].rect[3] > 10.0);

        assert_eq!(create_form_candidates(&mut doc, &cands).unwrap(), 2);
        assert_eq!(list_form_fields(&doc).len(), 2);
        let after = detect_text_field_candidates(&doc);
        assert_eq!(after.len(), 0, "already-covered fields must not be proposed again");
    }
}
