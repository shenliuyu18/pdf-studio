//! Preflight inspection and one-click rule fixes + Chinese preflight report PDF.

use crate::pdfa::{apply_pdfa2b_rules, font_embedding_summary, remove_javascript};
use lopdf::{dictionary, Document, Object};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightItem {
    pub id: String,
    pub category: String,
    pub severity: String, // "pass" | "warning" | "error"
    pub title: String,
    pub detail: String,
    pub fixable: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightReport {
    pub items: Vec<PreflightItem>,
    pub pass_count: usize,
    pub warning_count: usize,
    pub error_count: usize,
    pub pdf_version: String,
    pub page_count: usize,
    pub unembedded_fonts: Vec<String>,
    pub total_images: usize,
    pub high_dpi_images: usize,
    pub is_certified: bool,
}

fn resolve<'a>(doc: &'a Document, o: &'a Object) -> Option<&'a Object> {
    match o {
        Object::Reference(r) => doc.get_object(*r).ok(),
        other => Some(other),
    }
}

fn has_icc_output_intent(doc: &Document) -> bool {
    let Ok(cat) = doc.catalog() else { return false };
    let Some(arr) = cat.get(b"OutputIntents").ok().and_then(|o| resolve(doc, o)).and_then(|o| o.as_array().ok()) else { return false };
    for oi in arr {
        if let Some(oid) = oi.as_reference().ok() {
            if let Some(d) = doc.get_object(oid).ok().and_then(|o| o.as_dict().ok()) {
                if let Ok(dp) = d.get(b"DestOutputProfile") {
                    if let Some(st) = resolve(doc, dp).and_then(|o| o.as_stream().ok()) {
                        if st.content.len() > 128 { return true; }
                    }
                }
            }
        }
    }
    false
}

fn count_images_and_dpi(doc: &Document) -> (usize, usize, BTreeSet<String>) {
    let mut img_ids = BTreeSet::new();
    for (oid, obj) in &doc.objects {
        if let Ok(s) = obj.as_stream() {
            if s.dict.get(b"Subtype").ok().and_then(|o| o.as_name().ok()) == Some(b"Image".as_slice()) {
                img_ids.insert(*oid);
            }
        }
    }
    let mut high_dpi = 0usize;
    let mut widths = Vec::new();
    for oid in &img_ids {
        if let Ok(s) = doc.get_object(*oid).and_then(|o| o.as_stream()) {
            let w = s.dict.get(b"Width").ok().and_then(|o| o.as_i64().ok()).unwrap_or(0).max(0) as u32;
            widths.push(w);
        }
    }
    // Estimate high DPI assuming images placed across a typical ~595pt page width (8.26 in): > 4150 px -> >500 dpi.
    let page_in = 595.0 / 72.0;
    for w in &widths {
        let dpi = (*w as f32 / page_in).round();
        if *w > 0 && dpi > 450.0 { high_dpi += 1; }
    }
    (img_ids.len(), high_dpi, widths.into_iter().map(|w| w.to_string()).collect())
}

pub fn run_preflight(doc: &Document) -> PreflightReport {
    let pages = doc.get_pages();
    let page_count = pages.len();
    let mut missing_mediabox = 0usize;
    for (_, pid) in &pages {
        let mut cur = Some(*pid);
        let mut found = false;
        let mut hops = 0;
        while let Some(id) = cur {
            if hops > 10 { break; }
            hops += 1;
            let Ok(Object::Dictionary(d)) = doc.get_object(id) else { break };
            if d.get(b"MediaBox").is_ok() { found = true; break; }
            cur = d.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
        }
        if !found { missing_mediabox += 1; }
    }

    let cat = doc.catalog().ok();
    let has_xmp = cat.map(|c| c.get(b"Metadata").is_ok()).unwrap_or(false);
    let icc_ok = has_icc_output_intent(doc);
    let mut pdfaid_ok = false;
    if let Some(c) = cat {
        if let Ok(mref) = c.get(b"Metadata") {
            if let Some(moid) = mref.as_reference().ok() {
                if let Ok(s) = doc.get_object(moid).and_then(|o| o.as_stream()) {
                    let x = String::from_utf8_lossy(&s.content);
                    pdfaid_ok = x.contains("pdfaid:part") && x.contains("pdfaid:conformance");
                }
            }
        }
    }
    let mut js_count = 0usize;
    for obj in doc.objects.values() {
        if let Ok(d) = obj.as_dict() {
            if d.get(b"S").ok().and_then(|o| o.as_name().ok()) == Some(b"JavaScript".as_slice()) { js_count += 1; }
            if d.get(b"AA").is_ok() { js_count += 1; }
        }
    }

    let fs = font_embedding_summary(doc);
    let (total_images, high_dpi_images, _) = count_images_and_dpi(doc);
    let encrypted = doc.is_encrypted();

    let mut items = Vec::new();
    items.push(if missing_mediabox == 0 {
        PreflightItem { id: "media_box".into(), category: "页面结构".into(), severity: "pass".into(), title: "页面 MediaBox 完整".into(), detail: format!("全部 {page_count} 页均具有有效 MediaBox 介质框"), fixable: false }
    } else {
        PreflightItem { id: "media_box".into(), category: "页面结构".into(), severity: "error".into(), title: "部分页面缺少 MediaBox".into(), detail: format!("{missing_mediabox} 个页面缺少 MediaBox（MediaBox 不可沿继承默认）"), fixable: false }
    });

    items.push(if encrypted {
        PreflightItem { id: "encrypt".into(), category: "安全权限".into(), severity: "error".into(), title: "文档仍处于加密状态".into(), detail: "PDF/A 与多数印前流程不允许加密 PDF，可先使用「移除密码」生成未加密工作副本".into(), fixable: false }
    } else {
        PreflightItem { id: "encrypt".into(), category: "安全权限".into(), severity: "pass".into(), title: "文档未加密".into(), detail: "符合 PDF/A-2b 不允许文档加密的要求".into(), fixable: false }
    });

    items.push(if has_xmp {
        PreflightItem { id: "xmp".into(), category: "PDF/A 与元数据".into(), severity: "pass".into(), title: "包含 XMP 元数据".into(), detail: "目录字典存在 /Metadata XMP 数据流".into(), fixable: false }
    } else {
        PreflightItem { id: "xmp".into(), category: "PDF/A 与元数据".into(), severity: "warning".into(), title: "缺少 XMP 元数据".into(), detail: "PDF/A 要求包含标识 pdfaid 的 XMP 元数据流".into(), fixable: true }
    });

    items.push(if icc_ok {
        PreflightItem { id: "output_icc".into(), category: "色彩管理".into(), severity: "pass".into(), title: "OutputIntent 含有效 ICC 色彩配置".into(), detail: "已嵌入 sRGB /N 3 输出色彩配置文件（非空占位符）".into(), fixable: false }
    } else {
        PreflightItem { id: "output_icc".into(), category: "色彩管理".into(), severity: "warning".into(), title: "OutputIntent 缺少真实 ICC 配置文件".into(), detail: "PDF/A-2b 要求 OutputIntent 通过 /DestOutputProfile 嵌入真实 ICC 输出配置".into(), fixable: true }
    });

    items.push(if pdfaid_ok {
        PreflightItem { id: "pdfaid".into(), category: "PDF/A 与元数据".into(), severity: "pass".into(), title: "XMP pdfaid 标识完整".into(), detail: "包含 pdfaid:part 与 pdfaid:conformance 标识".into(), fixable: false }
    } else {
        PreflightItem { id: "pdfaid".into(), category: "PDF/A 与元数据".into(), severity: "warning".into(), title: "XMP 缺少 pdfaid 标识或完整度不足".into(), detail: "可通过「PDF/A-2b 规则转换」写入 part 2 / conformance B 标识".into(), fixable: true }
    });

    if fs.unembedded_names.is_empty() {
        items.push(PreflightItem { id: "fonts".into(), category: "字体嵌入".into(), severity: "pass".into(), title: "页面与表单字体均已嵌入".into(), detail: format!("检测到 {} 个字体字典，均含嵌入字体文件或为 Type3 字体", fs.total_fonts), fixable: false });
    } else {
        let list = fs.unembedded_names.iter().take(8).cloned().collect::<Vec<_>>().join("、");
        items.push(PreflightItem { id: "fonts".into(), category: "字体嵌入".into(), severity: "warning".into(), title: format!("存在 {} 个未嵌入字体", fs.unembedded_names.len()), detail: format!("未嵌入字体：{list}。PDF/A-2b 严格要求字体全部嵌入；纯规则转换无法把未嵌入的外文 Type1 字体凭空变为原字形，请结合「文字替换/内嵌中文字体」或外部嵌入流程处理").into(), fixable: false });
    }

    items.push(if js_count == 0 {
        PreflightItem { id: "js".into(), category: "交互与脚本".into(), severity: "pass".into(), title: "无 JavaScript 动作触发器".into(), detail: "未发现 /JavaScript 动作或 /AA 附加动作字典".into(), fixable: false }
    } else {
        PreflightItem { id: "js".into(), category: "交互与脚本".into(), severity: "warning".into(), title: "文档包含 JavaScript / 附加动作".into(), detail: format!("检测到 {js_count} 处脚本动作或 /AA 触发器；PDF/A-2b 不允许 JavaScript，可一键清除").into(), fixable: true }
    });

    items.push(if high_dpi_images == 0 {
        PreflightItem { id: "images_dpi".into(), category: "图像与印前".into(), severity: "pass".into(), title: "图像尺寸适合常规印前输出".into(), detail: format!("共 {total_images} 个图像对象，未发现异常超高像素尺寸"), fixable: false }
    } else {
        PreflightItem { id: "images_dpi".into(), category: "图像与印前".into(), severity: "warning".into(), title: "部分图像有效分辨率偏高".into(), detail: format!("{high_dpi_images} 个图像按整页铺放估算有效 DPI 超过 450（共 {total_images} 个图像），可通过「高级优化」降采样压缩"), fixable: false }
    });

    let pass_count = items.iter().filter(|i| i.severity == "pass").count();
    let warning_count = items.iter().filter(|i| i.severity == "warning").count();
    let error_count = items.iter().filter(|i| i.severity == "error").count();
    PreflightReport {
        items, pass_count, warning_count, error_count,
        pdf_version: doc.version.clone(), page_count,
        unembedded_fonts: fs.unembedded_names, total_images, high_dpi_images,
        is_certified: false,
    }
}

/// Apply rule-based fixes. `pdfa` also applies ICC + XMP; `remove_js` strips scripts; `compress` re-compresses streams.
pub fn apply_preflight_fixes(doc: &mut Document, title: &str, fixes: &[String]) -> crate::Result<Vec<String>> {
    let set: std::collections::HashSet<&str> = fixes.iter().map(|s| s.as_str()).collect();
    let mut applied = Vec::new();
    if set.contains("pdfa") || set.contains("xmp") || set.contains("pdfaid") || set.contains("output_icc") || set.contains("icc") {
        apply_pdfa2b_rules(doc, title)?;
        applied.push("PDF/A-2b 规则转换（嵌入 sRGB ICC 输出配置、写入 pdfaid part 2 conformance B XMP、清理 JS）".into());
    }
    if set.contains("remove_js") || set.contains("js") {
        let n = remove_javascript(doc);
        applied.push(format!("清除 {n} 处 JavaScript / AA 动作并修剪孤儿对象"));
    }
    if set.contains("compress") {
        doc.compress();
        doc.prune_objects();
        applied.push("压缩未压缩流并清理未引用对象".into());
    }
    Ok(applied)
}

pub fn build_preflight_report_pdf(rep: &PreflightReport, label: &str) -> crate::Result<Vec<u8>> {
    use crate::font_embed::{self, TextRunSpec};
    struct Row { text: String, color: [f32; 3], size: f32 }
    let mut rows = vec![
        Row { text: "PDF 印前预检报告（规则自检，非商业 ISO 认证）".into(), color: [0.09, 0.35, 0.74], size: 16.0 },
        Row { text: format!("文档：{label}   PDF 版本：{}   页数：{}", rep.pdf_version, rep.page_count), color: [0.2, 0.2, 0.2], size: 10.5 },
        Row { text: format!("统计：通过 {} 项 · 警告 {} 项 · 问题 {} 项   图像总数 {}（偏高 DPI 估算 {}）", rep.pass_count, rep.warning_count, rep.error_count, rep.total_images, rep.high_dpi_images), color: [0.15, 0.15, 0.15], size: 10.5 },
        Row { text: "".into(), color: [0.0, 0.0, 0.0], size: 6.0 },
    ];
    for (i, it) in rep.items.iter().enumerate() {
        let col = match it.severity.as_str() { "pass" => [0.1, 0.55, 0.2], "warning" => [0.75, 0.48, 0.05], _ => [0.82, 0.12, 0.12] };
        let badge = match it.severity.as_str() { "pass" => "通过", "warning" => "警告", _ => "问题" };
        rows.push(Row { text: format!("#{} [{}] {} — {}", i + 1, badge, it.title, it.category), color: col, size: 11.0 });
        rows.push(Row { text: format!("    说明：{}", it.detail), color: [0.25, 0.25, 0.25], size: 9.5 });
        rows.push(Row { text: "".into(), color: [0.0, 0.0, 0.0], size: 4.0 });
    }

    let mut doc = Document::with_version("1.7");
    let ascii: String = (32u8..=126u8).map(|b| b as char).collect();
    let mut sample = ascii;
    for r in &rows { sample.push_str(&r.text); sample.push('\n'); }
    let ef = font_embed::embed_cjk_font(&mut doc, &font_embed::collect_chars(&[sample.as_str()]), None)?;

    fn wrap(ef: &font_embed::EmbeddedFont, s: &str, size: f32, max_w: f32) -> Vec<String> {
        if s.is_empty() { return vec![String::new()]; }
        let mut out = Vec::new();
        let mut cur = String::new();
        for ch in s.chars() {
            if !cur.is_empty() && ef.measure(&format!("{cur}{ch}"), size) > max_w {
                out.push(std::mem::take(&mut cur));
                cur.push(ch);
            } else { cur.push(ch); }
        }
        out.push(cur);
        out
    }

    let mut pages_rows: Vec<Vec<(String, [f32; 3], f32)>> = Vec::new();
    let mut cur: Vec<(String, [f32; 3], f32)> = Vec::new();
    let mut y = 792.0f32;
    for r in &rows {
        for wl in wrap(&ef, &r.text, r.size, 492.0) {
            if y < 50.0 { pages_rows.push(std::mem::take(&mut cur)); y = 792.0; }
            y -= r.size * 1.4;
            cur.push((wl, r.color, r.size));
        }
    }
    if !cur.is_empty() || pages_rows.is_empty() { pages_rows.push(cur); }

    let pages_id = doc.new_object_id();
    let mut kids = Vec::new();
    for pr in &pages_rows {
        let mut ops = String::new();
        let mut yy = 792.0f32;
        for (txt, col, size) in pr {
            yy -= size * 1.4;
            if txt.is_empty() { continue; }
            let mut spec = TextRunSpec::plain(txt, 52.0, yy, *size, 0.1);
            spec.color = *col;
            ops.push_str(&String::from_utf8_lossy(&font_embed::build_text_ops("F0", &ef, &[spec])));
        }
        let sid = doc.add_object(lopdf::Stream::new(dictionary! {}, ops.into_bytes()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![Object::from(0), Object::from(0), Object::from(595), Object::from(842)],
            "Resources" => dictionary! { "Font" => dictionary! { "F0" => Object::Reference(ef.font_ref) } },
            "Contents" => Object::Reference(sid),
        });
        kids.push(Object::from(pid));
    }
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! {
        "Type" => "Pages", "Kids" => kids, "Count" => pages_rows.len() as i64,
    }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", cat);
    crate::save_to_bytes(&doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdfa::apply_pdfa2b_rules;
    use lopdf::Stream;

    fn preflight_doc() -> Document {
        let mut doc = Document::with_version("1.4");
        let pages_id = doc.new_object_id();
        let cid = doc.add_object(Stream::new(dictionary! {}, b"q Q".to_vec()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => dictionary! {}, "Contents" => Object::Reference(cid),
        });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::from(pid)], "Count" => 1 }));
        let js = doc.add_object(dictionary! { "S" => "JavaScript", "JS" => Object::string_literal("app.alert(1)") });
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id, "OpenAction" => Object::Reference(js) });
        doc.trailer.set("Root", cat);
        doc
    }

    #[test]
    fn preflight_reports_and_fixes_issues_and_exports_pdf() {
        let mut doc = preflight_doc();
        let r0 = run_preflight(&doc);
        assert!(r0.warning_count >= 3, "warnings on bare doc");
        assert!(r0.items.iter().any(|i| i.id == "js" && i.fixable));
        let applied = apply_preflight_fixes(&mut doc, "预检测试文档", &["pdfa".into(), "remove_js".into()]).unwrap();
        assert!(!applied.is_empty());
        let r1 = run_preflight(&doc);
        assert!(r1.items.iter().any(|i| i.id == "js" && i.severity == "pass"), "JS cleared after fix");
        assert!(r1.items.iter().any(|i| i.id == "output_icc" && i.severity == "pass"), "ICC present after fix");
        let pdf = build_preflight_report_pdf(&r1, "示例.pdf").unwrap();
        let d = crate::load(&pdf).unwrap();
        let txt = crate::extract_text(&d).join("\n");
        assert!(txt.contains("PDF 印前预检报告") && txt.contains("印前"), "report text extracts: {txt}");
    }
}
