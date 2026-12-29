//! Line-level document text diff (LCS with prefix/suffix trimming and bounded large-input fallback)
//! plus a color-coded Chinese diff report PDF generator.

use crate::font_embed::{self, TextRunSpec};
use lopdf::{dictionary, Document, Object, Stream};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq)]
pub enum DiffOp {
    Equal(String),
    Delete(String),
    Insert(String),
}

fn lcs_diff_inner(a: &[String], b: &[String]) -> Vec<DiffOp> {
    let n = a.len();
    let m = b.len();
    if n == 0 {
        return b.iter().map(|s| DiffOp::Insert(s.clone())).collect();
    }
    if m == 0 {
        return a.iter().map(|s| DiffOp::Delete(s.clone())).collect();
    }
    if n.saturating_mul(m) > 3_000_000 {
        // Bounded fallback for huge documents: emit block changes (O(n+m), memory-safe).
        let mut out = Vec::with_capacity(n + m);
        for s in a { out.push(DiffOp::Delete(s.clone())); }
        for s in b { out.push(DiffOp::Insert(s.clone())); }
        return out;
    }
    let stride = m + 1;
    let mut dp = vec![0u32; (n + 1) * stride];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i * stride + j] = if a[i] == b[j] {
                1 + dp[(i + 1) * stride + j + 1]
            } else {
                dp[(i + 1) * stride + j].max(dp[i * stride + j + 1])
            };
        }
    }
    let mut out = Vec::with_capacity(n + m);
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            out.push(DiffOp::Equal(a[i].clone()));
            i += 1;
            j += 1;
        } else if dp[(i + 1) * stride + j] >= dp[i * stride + j + 1] {
            out.push(DiffOp::Delete(a[i].clone()));
            i += 1;
        } else {
            out.push(DiffOp::Insert(b[j].clone()));
            j += 1;
        }
    }
    while i < n { out.push(DiffOp::Delete(a[i].clone())); i += 1; }
    while j < m { out.push(DiffOp::Insert(b[j].clone())); j += 1; }
    out
}

pub fn lcs_diff(a: &[String], b: &[String]) -> Vec<DiffOp> {
    // Trim common prefix and suffix first (huge memory & speed win for similar documents).
    let mut start = 0;
    while start < a.len() && start < b.len() && a[start] == b[start] {
        start += 1;
    }
    let mut end_a = a.len();
    let mut end_b = b.len();
    while end_a > start && end_b > start && a[end_a - 1] == b[end_b - 1] {
        end_a -= 1;
        end_b -= 1;
    }
    let mut out = Vec::with_capacity(a.len().max(b.len()));
    for s in &a[..start] { out.push(DiffOp::Equal(s.clone())); }
    out.extend(lcs_diff_inner(&a[start..end_a], &b[start..end_b]));
    for s in &a[end_a..] { out.push(DiffOp::Equal(s.clone())); }
    out
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffHunk {
    pub kind: String, // "delete" | "insert" | "change"
    pub page: u32,    // 1-based page to jump to (page in A for delete, page in B for insert/change)
    pub a_text: String,
    pub b_text: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextCompareReport {
    pub total_lines_a: usize,
    pub total_lines_b: usize,
    pub equal_lines: usize,
    pub added_lines: usize,
    pub removed_lines: usize,
    pub changed_blocks: usize,
    pub similarity: f32,
    pub page_count_a: usize,
    pub page_count_b: usize,
    pub hunks: Vec<DiffHunk>,
}

fn page_lines_with_map(doc: &lopdf::Document) -> (Vec<String>, Vec<u32>) {
    let texts = crate::extract_text(doc);
    let mut lines = Vec::new();
    let mut pages = Vec::new();
    for (idx, t) in texts.iter().enumerate() {
        for raw in t.lines() {
            let l = raw.trim();
            if !l.is_empty() {
                lines.push(l.to_string());
                pages.push((idx + 1) as u32);
            }
        }
    }
    (lines, pages)
}

pub fn compare_pdf_bytes_text(bytes_a: &[u8], bytes_b: &[u8]) -> Result<TextCompareReport, String> {
    let da = crate::load(bytes_a).map_err(|e| format!("读取文档A失败: {e}"))?;
    let db = crate::load(bytes_b).map_err(|e| format!("读取文档B失败: {e}"))?;
    let (la, pa) = page_lines_with_map(&da);
    let (lb, pb) = page_lines_with_map(&db);

    let ops = lcs_diff(&la, &lb);
    let mut ai = 0usize;
    let mut bi = 0usize;
    let mut hunks: Vec<DiffHunk> = Vec::new();
    let mut equal_lines = 0usize;
    let mut added_lines = 0usize;
    let mut removed_lines = 0usize;

    // Pass 1: collect raw diff hunks with page attribution and simple page counters.
    for op in ops {
        match op {
            DiffOp::Equal(_) => { equal_lines += 1; ai += 1; bi += 1; }
            DiffOp::Delete(s) => {
                let pg = pa.get(ai).copied().unwrap_or(1);
                ai += 1;
                removed_lines += 1;
                hunks.push(DiffHunk { kind: "delete".into(), page: pg, a_text: s, b_text: String::new() });
            }
            DiffOp::Insert(s) => {
                let pg = pb.get(bi).copied().unwrap_or(1);
                bi += 1;
                added_lines += 1;
                hunks.push(DiffHunk { kind: "insert".into(), page: pg, a_text: String::new(), b_text: s });
            }
        }
    }
    // Second pass: coalesce adjacent delete + insert into "change" blocks and drop pure separator markers.
    let mut merged: Vec<DiffHunk> = Vec::new();
    for h in hunks {
        if h.kind == "insert" {
            if let Some(prev) = merged.last_mut() {
                if prev.kind == "delete" {
                    prev.kind = "change".into();
                    prev.b_text = h.b_text;
                    continue;
                }
            }
        } else if h.kind == "delete" {
            if let Some(prev) = merged.last_mut() {
                if prev.kind == "insert" {
                    prev.kind = "change".into();
                    prev.a_text = h.a_text;
                    continue;
                }
            }
        }
        merged.push(h);
    }
    // Merge consecutive hunks of same kind onto same page.
    let mut compact: Vec<DiffHunk> = Vec::new();
    for h in merged {
        if let Some(prev) = compact.last_mut() {
            if prev.kind == h.kind && prev.page == h.page {
                if !h.a_text.is_empty() { if !prev.a_text.is_empty() { prev.a_text.push('\n'); } prev.a_text.push_str(&h.a_text); }
                if !h.b_text.is_empty() { if !prev.b_text.is_empty() { prev.b_text.push('\n'); } prev.b_text.push_str(&h.b_text); }
                continue;
            }
        }
        compact.push(h);
    }
    let changed_blocks = compact.len();
    let ca: usize = la.iter().map(|s| s.chars().count()).sum();
    let cb: usize = lb.iter().map(|s| s.chars().count()).sum();
    // Compute exact common character count from matched equal lines:
    let matched_chars: usize = lcs_diff(&la, &lb).iter().map(|op| match op { DiffOp::Equal(s) => s.chars().count(), _ => 0 }).sum();
    let denom = ca.max(cb).max(1) as f32;
    let similarity = ((matched_chars as f32 / denom) * 10000.0).round() / 100.0;
    Ok(TextCompareReport {
        total_lines_a: la.len(), total_lines_b: lb.len(), equal_lines, added_lines, removed_lines,
        changed_blocks, similarity,
        page_count_a: da.get_pages().len(), page_count_b: db.get_pages().len(),
        hunks: compact,
    })
}

pub fn build_compare_report_pdf(rep: &TextCompareReport, title_a: &str, title_b: &str) -> Result<Vec<u8>, String> {
    let mut doc = Document::with_version("1.7");
    struct RLine { text: String, color: [f32; 3], size: f32 }
    let mut lines: Vec<RLine> = vec![
        RLine { text: "PDF 文档差异对比报告".into(), color: [0.09, 0.35, 0.74], size: 19.0 },
        RLine { text: format!("原文档 A：{title_a}（{} 页，{} 行）", rep.page_count_a, rep.total_lines_a), color: [0.2, 0.2, 0.2], size: 11.0 },
        RLine { text: format!("对比档 B：{title_b}（{} 页，{} 行）", rep.page_count_b, rep.total_lines_b), color: [0.2, 0.2, 0.2], size: 11.0 },
        RLine { text: format!("相似度：{:.2}%   新增 {} 行 · 删除 {} 行 · 差异块 {}", rep.similarity, rep.added_lines, rep.removed_lines, rep.changed_blocks), color: [0.1, 0.1, 0.1], size: 11.5 },
        RLine { text: "".into(), color: [0.0, 0.0, 0.0], size: 8.0 },
    ];
    for (i, h) in rep.hunks.iter().enumerate() {
        match h.kind.as_str() {
            "delete" => {
                lines.push(RLine { text: format!("#{} [删除] A 第 {} 页：", i + 1, h.page), color: [0.75, 0.12, 0.12], size: 10.5 });
                for l in h.a_text.lines() { lines.push(RLine { text: format!("- {l}"), color: [0.8, 0.15, 0.15], size: 10.0 }); }
            }
            "insert" => {
                lines.push(RLine { text: format!("#{} [新增] B 第 {} 页：", i + 1, h.page), color: [0.1, 0.55, 0.2], size: 10.5 });
                for l in h.b_text.lines() { lines.push(RLine { text: format!("+ {l}"), color: [0.1, 0.6, 0.2], size: 10.0 }); }
            }
            _ => {
                lines.push(RLine { text: format!("#{} [修改] 第 {} 页：", i + 1, h.page), color: [0.09, 0.35, 0.74], size: 10.5 });
                for l in h.a_text.lines() { lines.push(RLine { text: format!("- {l}"), color: [0.8, 0.15, 0.15], size: 10.0 }); }
                for l in h.b_text.lines() { lines.push(RLine { text: format!("+ {l}"), color: [0.1, 0.6, 0.2], size: 10.0 }); }
            }
        }
        lines.push(RLine { text: "".into(), color: [0.0, 0.0, 0.0], size: 5.0 });
    }

    let ascii: String = (32u8..=126u8).map(|b| b as char).collect();
    let mut sample = format!("{}\n", ascii);
    for l in &lines { sample.push_str(&l.text); sample.push('\n'); }
    let chars = font_embed::collect_chars(&[sample.as_str()]);
    let ef = font_embed::embed_cjk_font(&mut doc, &chars, None).map_err(|e| e.to_string())?;

    // Paginate
    let mut pages_lines: Vec<Vec<(String, [f32; 3], f32)>> = Vec::new();
    let mut cur: Vec<(String, [f32; 3], f32)> = Vec::new();
    let mut y = 790.0f32;
    for l in lines {
        let wrapped = wrap_width(&ef, &l.text, l.size, 480.0);
        for wl in wrapped {
            if y < 56.0 { pages_lines.push(std::mem::take(&mut cur)); y = 790.0; }
            y -= l.size * 1.35;
            cur.push((wl, l.color, l.size));
        }
    }
    if !cur.is_empty() || pages_lines.is_empty() { pages_lines.push(cur); }

    let pages_id = doc.new_object_id();
    let mut kids = Vec::new();
    for plines in &pages_lines {
        let mut ops = String::new();
        let mut y = 790.0f32;
        for (txt, col, size) in plines {
            y -= size * 1.35;
            if txt.is_empty() { continue; }
            let mut spec = TextRunSpec::plain(txt, 56.0, y, *size, 0.1);
            spec.color = *col;
            ops.push_str(&String::from_utf8_lossy(&font_embed::build_text_ops("F0", &ef, &[spec])));
        }
        let sid = doc.add_object(Stream::new(dictionary! {}, ops.into_bytes()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![Object::from(0), Object::from(0), Object::from(595), Object::from(842)],
            "Resources" => dictionary! { "Font" => dictionary! { "F0" => Object::Reference(ef.font_ref) } },
            "Contents" => Object::Reference(sid),
        });
        kids.push(Object::from(pid));
    }
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! {
        "Type" => "Pages", "Kids" => kids, "Count" => pages_lines.len() as i64,
    }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", cat);
    crate::save_to_bytes(&doc).map_err(|e| e.to_string())
}

fn wrap_width(ef: &font_embed::EmbeddedFont, text: &str, size: f32, max_w: f32) -> Vec<String> {
    if text.is_empty() { return vec![String::new()]; }
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if !cur.is_empty() && ef.measure(&format!("{cur}{ch}"), size) > max_w {
            out.push(std::mem::take(&mut cur));
            cur.push(ch);
        } else { cur.push(ch); }
    }
    out.push(cur);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lcs_diff_finds_exact_insertions_and_deletions() {
        let a: Vec<String> = ["一", "二", "三", "四"].iter().map(|s| s.to_string()).collect();
        let b: Vec<String> = ["一", "二改", "三", "四点五", "五"].iter().map(|s| s.to_string()).collect();
        let ops = lcs_diff(&a, &b);
        let dels = ops.iter().filter(|o| matches!(o, DiffOp::Delete(_))).count();
        let ins = ops.iter().filter(|o| matches!(o, DiffOp::Insert(_))).count();
        let eqs = ops.iter().filter(|o| matches!(o, DiffOp::Equal(_))).count();
        assert_eq!(eqs, 2, "common lines 一 and 三 preserved");
        assert_eq!(dels, 2); // 二 and 四 removed
        assert_eq!(ins, 3); // 二改, 四点五, 五 inserted
    }

    #[test]
    fn compare_pdf_bytes_reports_pages_and_builds_chinese_pdf_report() {
        fn make_pdf(lines: &[&str]) -> Vec<u8> {
            let mut d = lopdf::Document::with_version("1.7");
            let pages_id = d.new_object_id();
            let mut kids = Vec::new();
            for _page_t in lines {
                let cid = d.add_object(Stream::new(dictionary! {}, b"".to_vec()));
                let pid = d.add_object(dictionary! {
                    "Type" => "Page", "Parent" => Object::Reference(pages_id),
                    "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
                    "Resources" => dictionary! {},
                    "Contents" => Object::Reference(cid),
                });
                kids.push(Object::from(pid));
            }
            d.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => lines.len() as i64 }));
            let cat = d.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
            d.trailer.set("Root", cat);
            let ef = font_embed::embed_cjk_font(&mut d, &font_embed::collect_chars(&lines.iter().copied().collect::<Vec<_>>()), None).unwrap();
            for (i, t) in lines.iter().enumerate() {
                let pid = d.get_pages()[&((i + 1) as u32)];
                font_embed::append_text_runs(&mut d, pid, &ef, &[TextRunSpec::plain(t, 60.0, 700.0, 14.0, 0.0)]).unwrap();
            }
            crate::save_to_bytes(&d).unwrap()
        }
        let a = make_pdf(&["共同开头", "第一版旧句子", "共同结尾"]);
        let b = make_pdf(&["共同开头", "第二版全新句子", "新增一行说明", "共同结尾"]);
        let rep = compare_pdf_bytes_text(&a, &b).unwrap();
        assert_eq!(rep.page_count_a, 3);
        assert_eq!(rep.page_count_b, 4);
        assert!(rep.similarity < 100.0 && rep.similarity > 0.0);
        assert!(rep.hunks.iter().any(|h| h.b_text.contains("第二版全新句子")), "inserted line in report: {:#?}", rep.hunks.iter().map(|h| &h.b_text).collect::<Vec<_>>());
        let pdf = build_compare_report_pdf(&rep, "旧版.pdf", "新版.pdf").unwrap();
        let doc = Document::load_mem(&pdf).unwrap();
        let t = crate::extract_text(&doc).join("\n");
        assert!(t.contains("PDF 文档差异对比报告") && t.contains("第二版全新句子") && t.contains("[修改]"), "report PDF text: {t}");
    }
}
