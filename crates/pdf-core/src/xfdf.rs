//! XFDF annotation import/export and Chinese annotation summary PDF generation.

use crate::annot_v2::{add_pdf_annot, NewAnnotSpec, PdfAnnotItem};
use crate::font_embed::{self, TextRunSpec};
use lopdf::{dictionary, Document, Object, Stream};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::BTreeMap;

fn esc_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[allow(dead_code)]
fn unesc_xml(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn kind_to_tag(kind: &str) -> &'static str {
    match kind {
        "highlight" => "highlight",
        "underline" => "underline",
        "strikeout" => "strikeout",
        "squiggly" => "squiggly",
        "note" | "reply" => "text",
        "freetext" => "freetext",
        "rect" => "square",
        "circle" => "circle",
        "line" | "arrow" => "line",
        "polygon" => "polygon",
        "polyline" | "cloud" => "polyline",
        "ink" => "ink",
        "stamp" => "stamp",
        "caret" => "caret",
        "redact" => "redact",
        _ => "square",
    }
}

fn color_hex(c: [f32; 3]) -> String {
    let r = (c[0].clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (c[1].clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (c[2].clamp(0.0, 1.0) * 255.0).round() as u32;
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn parse_color_hex(s: &str) -> Option<[f32; 3]> {
    let t = s.trim().trim_start_matches('#');
    if t.len() < 6 { return None; }
    let r = u8::from_str_radix(&t[0..2], 16).ok()? as f32 / 255.0;
    let g = u8::from_str_radix(&t[2..4], 16).ok()? as f32 / 255.0;
    let b = u8::from_str_radix(&t[4..6], 16).ok()? as f32 / 255.0;
    Some([r, g, b])
}

fn parse_float_list(s: &str) -> Vec<f32> {
    s.split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .filter_map(|p| p.trim().parse::<f32>().ok())
        .collect()
}

pub fn export_xfdf(items: &[PdfAnnotItem]) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<xfdf xmlns=\"http://ns.adobe.com/xfdf/\" xml:space=\"preserve\">\n<annots>\n");
    for a in items {
        if a.subtype == "link" || a.subtype == "widget" || a.subtype == "other" || a.subtype == "fileattachment" {
            continue;
        }
        let tag = kind_to_tag(&a.subtype);
        let [x, y, w, h] = a.rect;
        let mut attrs = format!(
            "rect=\"{},{},{},{}\" page=\"{}\" color=\"{}\" opacity=\"{}\" pdf_kind=\"{}\" id=\"{}\" title=\"{}\" subject=\"{}\" state=\"{}\"",
            x, y, x + w, y + h, a.page.saturating_sub(1), color_hex(a.color), a.opacity, a.subtype, a.id,
            esc_xml(&a.title), esc_xml(&a.subject), esc_xml(&a.state)
        );
        if !a.in_reply_to.is_empty() {
            attrs.push_str(&format!(" in-reply-to=\"{}\"", esc_xml(&a.in_reply_to)));
        }
        if !a.quad_raw.is_empty() {
            let qr: Vec<String> = a.quad_raw.iter().map(|v| format!("{v:.3}")).collect();
            attrs.push_str(&format!(" quad_raw=\"{}\"", qr.join(",")));
        }
        if a.points.len() >= 2 {
            attrs.push_str(&format!(" start=\"{},{}\" end=\"{},{}\"", a.points[0][0], a.points[0][1], a.points[1][0], a.points[1][1]));
            let vs: Vec<String> = a.points.iter().map(|p| format!("{},{}", p[0], p[1])).collect();
            attrs.push_str(&format!(" vertices=\"{}\"", vs.join(";")));
        }
        out.push_str(&format!("<{tag} {attrs}>"));
        out.push_str(&format!("<contents>{}</contents>", esc_xml(&a.contents)));
        if a.subtype == "ink" {
            for path in &a.ink_paths {
                let coords: Vec<String> = path.iter().map(|p| format!("{},{}", p[0], p[1])).collect();
                out.push_str(&format!("<gesture>{}</gesture>", coords.join(" ")));
            }
        }
        out.push_str(&format!("</{tag}>\n"));
    }
    out.push_str("</annots>\n</xfdf>\n");
    out
}

struct PendingItem {
    tag: String,
    attrs: BTreeMap<String, String>,
    text: String,
    ink_paths: Vec<Vec<[f32; 2]>>,
}

fn known_annot_tag(tag: &str) -> bool {
    matches!(tag, "highlight" | "underline" | "strikeout" | "squiggly" | "text" | "freetext" | "square" | "circle" | "line" | "polygon" | "polyline" | "ink" | "stamp" | "caret" | "redact")
}

fn tag_to_default_kind(tag: &str) -> &'static str {
    match tag {
        "highlight" => "highlight",
        "underline" => "underline",
        "strikeout" => "strikeout",
        "squiggly" => "squiggly",
        "text" => "note",
        "freetext" => "freetext",
        "square" => "rect",
        "circle" => "circle",
        "line" => "line",
        "polygon" => "polygon",
        "polyline" => "polyline",
        "ink" => "ink",
        "stamp" => "stamp",
        "caret" => "caret",
        "redact" => "redact",
        _ => "rect",
    }
}

fn pending_to_spec(p: &PendingItem, parent_new_id: Option<&str>) -> NewAnnotSpec {
    let a = &p.attrs;
    let kind = a.get("pdf_kind").cloned().filter(|k| !k.is_empty()).unwrap_or_else(|| tag_to_default_kind(&p.tag).to_string());
    let mut rect = [100.0, 600.0, 100.0, 30.0];
    if let Some(r) = a.get("rect") {
        let v = parse_float_list(r);
        if v.len() >= 4 {
            rect = [v[0].min(v[2]), v[1].min(v[3]), (v[2] - v[0]).abs().max(1.0), (v[3] - v[1]).abs().max(1.0)];
        }
    }
    let page = a.get("page").and_then(|s| s.trim().parse::<u32>().ok()).map(|p| p + 1).unwrap_or(1);
    let color = a.get("color").and_then(|s| parse_color_hex(s)).unwrap_or([1.0, 0.85, 0.2]);
    let opacity = a.get("opacity").and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.85);
    let title = a.get("title").cloned().unwrap_or_default();
    let mut points = Vec::new();
    if let (Some(st), Some(en)) = (a.get("start"), a.get("end")) {
        let sv = parse_float_list(st);
        let ev = parse_float_list(en);
        if sv.len() >= 2 && ev.len() >= 2 {
            points.push([sv[0], sv[1]]);
            points.push([ev[0], ev[1]]);
        }
    }
    if points.is_empty() {
        if let Some(vs) = a.get("vertices") {
            for pair in vs.split(';').filter(|s| !s.trim().is_empty()) {
                let f = parse_float_list(pair);
                if f.len() >= 2 { points.push([f[0], f[1]]); }
            }
        }
    }
    let quad_raw = a.get("quad_raw").map(|s| parse_float_list(s)).unwrap_or_default();
    let in_reply_to = parent_new_id.unwrap_or("").to_string();
    NewAnnotSpec {
        page, kind, rect, color, opacity, text: p.text.clone(), title, points, quad_raw,
        ink_paths: p.ink_paths.clone(), in_reply_to, state: a.get("state").cloned().unwrap_or_default(),
        line_width: 2.0, font_size: 12.0, angle_deg: -12.0, style: String::new(),
    }
}


fn decode_entity_name(ent: &str) -> String {
    match ent {
        "amp" => "&".to_string(),
        "lt" => "<".to_string(),
        "gt" => ">".to_string(),
        "quot" => "\"".to_string(),
        "apos" => "'".to_string(),
        _ => {
            if let Some(h) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
                u32::from_str_radix(h, 16).ok().and_then(char::from_u32).map(|c| c.to_string()).unwrap_or_else(|| format!("&{ent};"))
            } else if let Some(d) = ent.strip_prefix('#') {
                d.parse::<u32>().ok().and_then(char::from_u32).map(|c| c.to_string()).unwrap_or_else(|| format!("&{ent};"))
            } else {
                format!("&{ent};")
            }
        }
    }
}

pub fn import_xfdf(doc: &mut Document, xml: &str) -> Result<usize, String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut in_annots = false;
    let mut pending: Option<PendingItem> = None;
    let mut in_contents = false;
    let mut in_gesture = false;
    let mut cur_stroke: Vec<[f32; 2]> = Vec::new();
    let mut items: Vec<PendingItem> = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                let full = e.name().as_ref().to_string();
                let local = full.rsplit(':').next().unwrap_or(&full).to_string();
                if local == "annots" {
                    in_annots = true;
                    continue;
                }
                if !in_annots {
                    continue;
                }
                if pending.is_none() {
                    if known_annot_tag(&local) || e.attributes().flatten().any(|at| at.key.as_ref() == "rect") {
                        let mut attrs = BTreeMap::new();
                        for at in e.attributes() {
                            if let Ok(attr) = at {
                                let k = attr.key.as_ref().to_string();
                                let v = attr.unescape_value().map(|c| c.into_owned()).unwrap_or_else(|_| attr.value.to_string());
                                attrs.insert(k, v);
                            }
                        }
                        pending = Some(PendingItem { tag: local, attrs, text: String::new(), ink_paths: Vec::new() });
                    }
                } else {
                    match local.as_str() {
                        "contents" => in_contents = true,
                        "gesture" => { in_gesture = true; cur_stroke.clear(); }
                        _ => {}
                    }
                }
            }
            Ok(Event::Empty(ref e)) => {
                if in_annots && pending.is_none() {
                    let local_full = e.name().as_ref().to_string();
                    let local = local_full.rsplit(':').next().unwrap_or(&local_full);
                    if known_annot_tag(local) {
                        let mut attrs = BTreeMap::new();
                        for at in e.attributes() {
                            if let Ok(attr) = at {
                                attrs.insert(attr.key.as_ref().to_string(), attr.unescape_value().map(|c| c.into_owned()).unwrap_or_default());
                            }
                        }
                        items.push(PendingItem { tag: local.to_string(), attrs, text: String::new(), ink_paths: Vec::new() });
                    }
                }
            }
            Ok(Event::GeneralRef(ref r)) => {
                if in_contents {
                    let ent: String = AsRef::<str>::as_ref(r).to_string();
                    let decoded = decode_entity_name(&ent);
                    if let Some(p) = pending.as_mut() { p.text.push_str(&decoded); }
                }
            }
            Ok(Event::Text(ref t)) => {
                let decoded: String = AsRef::<str>::as_ref(t).to_string();
                if in_contents {
                    if let Some(p) = pending.as_mut() {
                        p.text.push_str(&decoded);
                    }
                } else if in_gesture {
                    for tok in decoded.split_whitespace() {
                        let xy: Vec<&str> = tok.split(',').collect();
                        if xy.len() >= 2 {
                            if let (Ok(x), Ok(y)) = (xy[0].parse::<f32>(), xy[1].parse::<f32>()) {
                                cur_stroke.push([x, y]);
                            }
                        }
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                let full = e.name().as_ref().to_string();
                let local = full.rsplit(':').next().unwrap_or(&full).to_string();
                match local.as_str() {
                    "annots" if pending.is_none() => in_annots = false,
                    "contents" => in_contents = false,
                    "gesture" => {
                        in_gesture = false;
                        if let Some(p) = pending.as_mut() {
                            if !cur_stroke.is_empty() { p.ink_paths.push(std::mem::take(&mut cur_stroke)); }
                        }
                    }
                    tag => {
                        if let Some(p) = pending.as_ref() {
                            if p.tag == tag {
                                if let Some(done) = pending.take() { items.push(done); }
                            }
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => return Err(format!("XFDF XML 解析失败: {err}")),
            _ => {}
        }
    }

    let mut created = 0usize;
    let mut id_map: BTreeMap<String, String> = BTreeMap::new();
    let mut deferred: Vec<(PendingItem, String)> = Vec::new();

    // Pass 1: non-replies and orphans; defer items whose parent hasn't been mapped yet.
    for item in items {
        let orig_id = item.attrs.get("id").cloned().unwrap_or_default();
        let parent_ref = item.attrs.get("in-reply-to").cloned().unwrap_or_default();
        if !parent_ref.is_empty() {
            deferred.push((item, parent_ref));
            continue;
        }
        let spec = pending_to_spec(&item, None);
        let new_id = add_pdf_annot(doc, &spec)?;
        if !orig_id.is_empty() { id_map.insert(orig_id, new_id); }
        created += 1;
    }
    // Pass 2: replies resolving mapped parent ids.
    for (item, parent_ref) in deferred {
        let mapped = id_map.get(&parent_ref).map(String::as_str);
        let spec = pending_to_spec(&item, mapped);
        add_pdf_annot(doc, &spec)?;
        created += 1;
    }
    Ok(created)
}

fn wrap_text_line(ef: &font_embed::EmbeddedFont, text: &str, font_size: f32, max_w: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for raw in text.split('\n') {
        if raw.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut cur = String::new();
        for ch in raw.chars() {
            let test = format!("{cur}{ch}");
            if !cur.is_empty() && ef.measure(&test, font_size) > max_w {
                lines.push(std::mem::take(&mut cur));
                cur.push(ch);
            } else {
                cur = test;
            }
        }
        lines.push(cur);
    }
    lines
}

pub fn build_annotation_summary_pdf(items: &[PdfAnnotItem]) -> Result<Vec<u8>, String> {
    let mut all_texts: Vec<String> = vec!["批注审阅汇总报告 生成条数 页 类型 作者 状态 回复 图形批注 第 高亮 下划线 删除线 波浪线 便签 自由文本 矩形 椭圆 直线 箭头 多边形 折线 云线 画笔 图章 插入符 脱敏预览 未处理 已接受 已拒绝 已解决 0123456789:#·()（）【】".to_string()];
    for it in items {
        all_texts.push(it.contents.clone());
        all_texts.push(it.title.clone());
        all_texts.push(it.state.clone());
    }
    let refs: Vec<&str> = all_texts.iter().map(String::as_str).collect();
    let chars = font_embed::collect_chars(&refs);

    let kind_cn = |k: &str| -> &str {
        match k {
            "highlight" => "高亮", "underline" => "下划线", "strikeout" => "删除线", "squiggly" => "波浪线",
            "note" => "便签", "freetext" => "自由文本", "rect" => "矩形", "circle" => "椭圆", "line" => "直线",
            "arrow" => "箭头", "polygon" => "多边形", "polyline" => "折线", "cloud" => "云线", "ink" => "画笔",
            "stamp" => "图章", "caret" => "插入符", "redact" => "脱敏预览", "reply" => "回复", _ => "图形批注",
        }
    };

    // Build line items with kind/color/size/indent per line.
    struct Line { text: String, size: f32, bold: bool }
    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line { text: "批注审阅汇总报告".into(), size: 20.0, bold: true });
    lines.push(Line { text: format!("共 {} 条批注（含回复线程）", items.len()), size: 11.0, bold: false });
    lines.push(Line { text: "------------------------------------------------------------".into(), size: 10.0, bold: false });
    for (i, it) in items.iter().enumerate() {
        let prefix = if it.in_reply_to.is_empty() { format!("#{} ", i + 1) } else { "  ↳ 回复 ".to_string() };
        let mut meta = format!("{prefix}第 {} 页 · {}", it.page, kind_cn(&it.subtype));
        if !it.state.is_empty() { meta.push_str(&format!(" · 状态：{}", it.state)); }
        if !it.title.is_empty() { meta.push_str(&format!(" · 作者：{}", it.title)); }
        lines.push(Line { text: meta, size: 11.0, bold: !it.in_reply_to.is_empty() });
        let body = if it.contents.is_empty() { "（无文字内容）" } else { it.contents.as_str() };
        lines.push(Line { text: format!("    {}", body), size: 10.0, bold: false });
    }

    // Embed font once (temporarily wrap lines then build pages with same EmbeddedFont clone).
    let mut doc = Document::with_version("1.7");
    let ef = font_embed::embed_cjk_font(&mut doc, &chars, None).map_err(|e| e.to_string())?;
    let mut wrapped: Vec<(String, f32)> = Vec::new();
    for l in lines {
        for wl in wrap_text_line(&ef, &l.text, l.size, if l.size > 15.0 { 490.0 } else { 475.0 }) {
            wrapped.push((wl, l.size));
        }
    }

    let pages_map: Vec<Vec<(String, f32)>> = {
        let mut pages_v: Vec<Vec<(String, f32)>> = Vec::new();
        let mut cur_page: Vec<(String, f32)> = Vec::new();
        let mut y = 780.0f32;
        for (txt, size) in wrapped {
            if y < 56.0 {
                pages_v.push(std::mem::take(&mut cur_page));
                y = 780.0;
            }
            y -= size * 1.55;
            cur_page.push((txt, size));
        }
        if !cur_page.is_empty() || pages_v.is_empty() { pages_v.push(cur_page); }
        pages_v
    };

    let pages_id = doc.new_object_id();
    let mut kids = Vec::new();
    for page_lines in &pages_map {
        let mut ops = String::new();
        let mut y = 780.0f32;
        for (txt, size) in page_lines {
            y -= size * 1.55;
            if txt.is_empty() { continue; }
            let mut spec = TextRunSpec::plain(txt, 56.0, y, *size, 0.12);
            spec.color = if *size > 15.0 { [0.09, 0.35, 0.74] } else { [0.14, 0.14, 0.14] };
            ops.push_str(&String::from_utf8_lossy(&font_embed::build_text_ops("F0", &ef, &[spec])));
        }
        let sid = doc.add_object(Stream::new(dictionary! {}, ops.into_bytes()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![Object::from(0), Object::from(0), Object::from(595), Object::from(842)],
            "Resources" => dictionary! { "Font" => dictionary! { "F0" => Object::Reference(ef.font_ref) } },
            "Contents" => Object::Reference(sid),
        });
        kids.push(Object::from(pid));
    }
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! {
        "Type" => "Pages", "Kids" => kids, "Count" => pages_map.len() as i64,
    }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", cat);
    crate::save_to_bytes(&doc).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annot_v2::{add_annot_reply, list_pdf_annots};
    use lopdf::dictionary;

    fn blank() -> Document {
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
    fn xfdf_roundtrip_preserves_chinese_special_chars_geometry_and_replies() {
        let mut src = blank();
        let pid = add_pdf_annot(&mut src, &NewAnnotSpec { page: 1, kind: "freetext".into(), rect: [50.0, 600.0, 200.0, 30.0], text: "标题 & <重点> \"引号\"".into(), title: "张三 & 李四".into(), ..Default::default() }).unwrap();
        add_pdf_annot(&mut src, &NewAnnotSpec { page: 1, kind: "ink".into(), text: "手绘".into(), ink_paths: vec![vec![[10.0, 20.0], [40.0, 50.0]]], ..Default::default() }).unwrap();
        add_annot_reply(&mut src, &pid, "回复正文".into(), "王五").unwrap();
        let items = list_pdf_annots(&src);
        assert_eq!(items.len(), 3);
        let xml = export_xfdf(&items);
        // Validate XML well-formedness independently via quick-xml event stream.
        let mut r = Reader::from_str(&xml);
        loop { match r.read_event() { Ok(Event::Eof) => break, Err(e) => panic!("exported XML invalid: {e}"), _ => {} } }

        let mut dst = blank();
        let n = import_xfdf(&mut dst, &xml).unwrap();
        assert_eq!(n, 3, "should import 3 annotations, got {n}");
        let d = crate::save_to_bytes(&dst).unwrap();
        let dl = Document::load_mem(&d).unwrap();
        let out = list_pdf_annots(&dl);
        assert_eq!(out.len(), 3, "reloaded imported annots count");
        let ft = out.iter().find(|a| a.subtype == "freetext").unwrap();
        assert_eq!(ft.contents, "标题 & <重点> \"引号\"");
        assert_eq!(ft.title, "张三 & 李四");
        assert_eq!(ft.page, 1);
        assert!(out.iter().any(|a| a.in_reply_to == ft.id && a.contents == "回复正文"), "reply mapped to newly created parent id");
    }

    #[test]
    fn summary_pdf_contains_chinese_text_and_valid_pages() {
        let items = vec![PdfAnnotItem {
            id: "1_0".into(), page: 3, subtype: "highlight".into(), pdf_subtype: "Highlight".into(),
            rect: [10.0, 10.0, 50.0, 10.0], color: [1.0, 0.8, 0.0], opacity: 0.5, line_width: 1.0,
            contents: "这是一段需要汇总的重要中文批注内容，包含标点符号。".into(), title: "审阅人".into(),
            subject: "".into(), state: "已接受".into(), quads: vec![], quad_raw: vec![], points: vec![], ink_paths: vec![], in_reply_to: "".into(), flags: 4,
        }];
        let pdf = build_annotation_summary_pdf(&items).unwrap();
        let d = Document::load_mem(&pdf).unwrap();
        assert!(d.get_pages().len() >= 1);
        let t = crate::extract_text(&d)[0].clone();
        assert!(t.contains("批注审阅汇总报告"), "summary title present: {t}");
        assert!(t.contains("重要中文批注内容"), "summary body present: {t}");
    }
}
