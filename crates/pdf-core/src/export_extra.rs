//! Offline multi-format document export: semantic XHTML/HTML, RTF, EPUB 3, and per-page SVG.

use crate::pages_extra::inherited_media_box;
use crate::pro_align::build_reflow_blocks;
use crate::textedit::analyze_text_runs;
use crate::{PdfError, Result};
use lopdf::Document;
use std::io::{Cursor, Write};
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

fn esc_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' | '\n' | '\r' => out.push(ch),
            c if (c as u32) >= 0x20 => out.push(c),
            _ => {}
        }
    }
    out
}

pub fn export_html(doc: &Document, title: &str) -> String {
    let blocks = build_reflow_blocks(doc);
    let mut body = String::new();
    let mut last_page = 0u32;
    for b in &blocks {
        if b.page != last_page {
            body.push_str(&format!("<div class=\"page-mark\" data-page=\"{}\">第 {} 页</div>\n", b.page, b.page));
            last_page = b.page;
        }
        if b.kind == "heading" {
            let lvl = b.level.clamp(1, 3);
            body.push_str(&format!("<h{lvl} class=\"lv{lvl}\">{txt}</h{lvl}>\n", lvl = lvl, txt = esc_xml(&b.text)));
        } else {
            body.push_str(&format!("<p class=\"para\">{}</p>\n", esc_xml(&b.text)));
        }
    }
    if body.is_empty() { body.push_str("<p class=\"para\">（未提取到文字内容）</p>\n"); }
    format!(
        "<!DOCTYPE html>\n<html lang=\"zh-CN\"><head><meta charset=\"utf-8\"/><title>{}</title><style>body{{font-family:'Microsoft YaHei',Arial,sans-serif;max-width:780px;margin:32px auto;line-height:1.8;color:#1a1a1a}}.lv1{{font-size:24pt;border-bottom:1px solid #ddd;padding-bottom:4pt}}.lv2{{font-size:18pt}}.lv3{{font-size:14pt}}.para{{margin:0 0 9pt;text-align:justify}}.page-mark{{font-size:10pt;color:#777;text-align:center;margin:14pt 0}}</style></head><body>\n<h1 class=\"doc-title\">{}</h1>\n{}</body></html>",
        esc_xml(title), esc_xml(title), body
    )
}

fn rtf_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '{' => out.push_str("\\{"),
            '}' => out.push_str("\\}"),
            '\n' => out.push_str("\\line "),
            c if (c as u32) >= 0x20 && (c as u32) < 0x7F => out.push(c),
            c => {
                let mut buf = [0u16; 2];
                for u in ch.encode_utf16(&mut buf).iter() {
                    out.push_str(&format!("\\u{}?", *u as i16));
                }
            }
        }
    }
    out
}

pub fn export_rtf(doc: &Document, title: &str) -> String {
    let blocks = build_reflow_blocks(doc);
    let mut out = String::from("{\\rtf1\\ansi\\deff0{\\fonttbl{\\f0 Microsoft YaHei;}{\\f1 Arial;}}\\viewkind4\\uc1\n");
    out.push_str(&format!("\\pard\\qc\\b\\fs32 {}\\b0\\fs22\\par\n", rtf_escape(title)));
    for b in &blocks {
        if b.kind == "heading" {
            let fs = match b.level { 1 => 32, 2 => 28, _ => 24 };
            out.push_str(&format!("\\pard\\sb160\\sa80\\b\\fs{fs} {}\\b0\\fs22\\par\n", rtf_escape(&b.text)));
        } else {
            out.push_str(&format!("\\pard\\sa100 {}\\par\n", rtf_escape(&b.text)));
        }
    }
    out.push('}');
    out
}

pub fn export_epub(doc: &Document, title: &str) -> Result<Vec<u8>> {
    let blocks = build_reflow_blocks(doc);
    let mut page_set: Vec<u32> = blocks.iter().map(|b| b.page).collect();
    page_set.sort_unstable(); page_set.dedup();
    let page_groups: Vec<Vec<u32>> = if page_set.is_empty() { vec![vec![1]] } else { page_set.chunks(10).map(|c| c.to_vec()).collect() };
    let mut chapters: Vec<(String, String)> = Vec::new();
    let mut chap_bodies: Vec<String> = Vec::new();

    for (ci, grp) in page_groups.iter().enumerate() {
        let fname = format!("ch{}.xhtml", ci + 1);
        let first_p = grp[0];
        let last_p = *grp.last().unwrap();
        let ctitle = format!("第 {}-{} 页", first_p, last_p);
        let mut inner = String::new();
        for b in blocks.iter().filter(|b| b.page >= first_p && b.page <= last_p) {
            if b.kind == "heading" {
                let lvl = b.level.clamp(1, 3) + 1;
                inner.push_str(&format!("<h{lvl}>{txt}</h{lvl}>\n", lvl = lvl, txt = esc_xml(&b.text)));
            } else {
                inner.push_str(&format!("<p>{}</p>\n", esc_xml(&b.text)));
            }
        }
        if inner.is_empty() { inner.push_str("<p>（本组页面无可提取文字）</p>\n"); }
        let xhtml = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<html xmlns=\"http://www.w3.org/1999/xhtml\" xml:lang=\"zh-CN\"><head><title>{}</title><link rel=\"stylesheet\" type=\"text/css\" href=\"styles.css\"/></head><body><h2>{}</h2>\n{}</body></html>",
            esc_xml(&ctitle), esc_xml(&ctitle), inner
        );
        chapters.push((fname, ctitle));
        chap_bodies.push(xhtml);
    }

    let css = "body{font-family:serif;line-height:1.8;margin:1em;}p{margin:0 0 0.8em;text-align:justify;}";
    let nav_items: String = chapters.iter().map(|(f, t)| format!("<li><a href=\"{f}\">{}</a></li>", esc_xml(t))).collect();
    let nav_xhtml = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\" xml:lang=\"zh-CN\"><head><title>目录</title></head><body><nav epub:type=\"toc\" id=\"toc\"><h1>目录</h1><ol>{}</ol></nav></body></html>",
        nav_items
    );

    let manifest_items: String = std::iter::once("<item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>".to_string())
        .chain(std::iter::once("<item id=\"css\" href=\"styles.css\" media-type=\"text/css\"/>".to_string()))
        .chain(chapters.iter().enumerate().map(|(i, (f, _))| format!("<item id=\"c{}\" href=\"{}\" media-type=\"application/xhtml+xml\"/>", i + 1, f)))
        .collect::<Vec<_>>().join("\n");
    let spine_items: String = chapters.iter().enumerate().map(|(i, _)| format!("<itemref idref=\"c{}\"/>", i + 1)).collect::<Vec<_>>().join("\n");

    let opf = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"BookId\"><metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:identifier id=\"BookId\">urn:pdfstudio:{}</dc:identifier><dc:title>{}</dc:title><dc:language>zh-CN</dc:language></metadata><manifest>\n{}\n</manifest><spine>\n{}\n</spine></package>",
        pdf_hash_tag(title), esc_xml(title), manifest_items, spine_items
    );
    let container = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\"><rootfiles><rootfile full-path=\"OEBPS/content.opf\" media-type=\"application/oebps-package+xml\"/></rootfiles></container>";

    let mut zw = ZipWriter::new(Cursor::new(Vec::new()));
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zw.start_file("mimetype", stored).map_err(|e| PdfError::msg(e.to_string()))?;
    zw.write_all(b"application/epub+zip").map_err(|e| PdfError::msg(e.to_string()))?;
    let mut add = |name: &str, data: &[u8]| -> Result<()> {
        zw.start_file(name, deflated).map_err(|e| PdfError::msg(e.to_string()))?;
        zw.write_all(data).map_err(|e| PdfError::msg(e.to_string()))?;
        Ok(())
    };
    add("META-INF/container.xml", container.as_bytes())?;
    add("OEBPS/content.opf", opf.as_bytes())?;
    add("OEBPS/nav.xhtml", nav_xhtml.as_bytes())?;
    add("OEBPS/styles.css", css.as_bytes())?;
    for (i, xhtml) in chap_bodies.iter().enumerate() {
        add(&format!("OEBPS/{}", chapters[i].0), xhtml.as_bytes())?;
    }
    let cur = zw.finish().map_err(|e| PdfError::msg(e.to_string()))?;
    Ok(cur.into_inner())
}

fn pdf_hash_tag(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() { h ^= *b as u64; h = h.wrapping_mul(0x100000001b3); }
    format!("{:016x}", h)
}

pub fn export_svg_page(doc: &Document, page: u32) -> Result<String> {
    let pid = doc.get_pages().get(&page).copied().ok_or_else(|| PdfError::msg(format!("页码 {page} 不存在")))?;
    let mb = inherited_media_box(doc, pid);
    let x0 = mb[0].min(mb[2]) as f32;
    let y0 = mb[1].min(mb[3]) as f32;
    let w = (mb[2] - mb[0]).abs().max(1.0) as f32;
    let h = (mb[3] - mb[1]).abs().max(1.0) as f32;
    let runs = analyze_text_runs(doc, page).unwrap_or_default();
    let mut body = String::new();
    for r in &runs {
        if r.text.trim().is_empty() { continue; }
        let sx = r.x - x0;
        let sy = (h - (r.y - y0)).max(0.0);
        body.push_str(&format!(
            "<text x=\"{sx:.2}\" y=\"{sy:.2}\" font-family=\"Arial, Microsoft YaHei, sans-serif\" font-size=\"{size:.2}\" fill=\"#111111\">{txt}</text>\n",
            sx = sx, sy = sy, size = r.size.max(1.0), txt = esc_xml(&r.text)
        ));
    }
    Ok(format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\" version=\"1.1\" width=\"{w:.0}\" height=\"{h:.0}\" viewBox=\"0 0 {w:.2} {h:.2}\"><rect x=\"0\" y=\"0\" width=\"{w:.2}\" height=\"{h:.2}\" fill=\"#ffffff\"/>\n{body}</svg>",
        w = w, h = h, body = body
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Object, Stream};
    use quick_xml::Reader;
    use std::io::Read;

    fn xml_well_formed(s: &str) -> bool {
        let mut r = Reader::from_str(s);
        loop {
            match r.read_event() {
                Ok(quick_xml::events::Event::Eof) => return true,
                Err(_) => return false,
                _ => {}
            }
        }
    }

    fn sample_doc() -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let fid = doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica"});
        let raw = "BT /F1 18 Tf 72 730 Td (Title One) Tj ET\nBT /F1 11 Tf 72 700 Td (Body {braces} text line here.) Tj ET";
        let sid = doc.add_object(Stream::new(dictionary! {}, raw.as_bytes().to_vec()));
        let pid = doc.add_object(dictionary! {
            "Type"=>"Page","Parent"=>Object::Reference(pages_id),"MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],
            "Resources"=>dictionary!{"Font"=>dictionary!{"F1"=>Object::Reference(fid)}},"Contents"=>Object::Reference(sid),
        });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! {"Type"=>"Pages","Kids"=>vec![Object::Reference(pid)],"Count"=>1}));
        let cat = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>Object::Reference(pages_id)});
        doc.trailer.set("Root", Object::Reference(cat));
        doc
    }

    #[test]
    fn html_rtf_svg_wellformed_and_escape_special_chars() {
        let doc = sample_doc();
        let html = export_html(&doc, "测试 <文档> & A");
        assert!(xml_well_formed(&html), "HTML must be XHTML well-formed");
        assert!(html.starts_with("<!DOCTYPE html>"), "HTML must use HTML5 doctype so Word/browsers parse in HTML mode");
        assert!(html.contains("Title One") && !html.contains("<文档>"), "escapes title");

        let rtf = export_rtf(&doc, "中文标题");
        assert!(rtf.starts_with("{\\rtf1") && rtf.ends_with('}'));
        assert!(rtf.contains("\\u20013?") && rtf.contains("\\{braces\\}"), "RTF unicode & brace escapes: {rtf}");

        let svg = export_svg_page(&doc, 1).unwrap();
        assert!(xml_well_formed(&svg));
        assert!(svg.contains("<text") && svg.contains("Title One"), "svg has text elements");
    }

    #[test]
    fn epub_is_valid_zip_with_stored_first_mimetype_and_wellformed_entries() {
        let doc = sample_doc();
        let epub = export_epub(&doc, "电子书标题").unwrap();
        let mut za = zip::ZipArchive::new(Cursor::new(epub)).unwrap();
        assert_eq!(za.by_index(0).unwrap().name().unwrap(), "mimetype", "mimetype must be first entry");
        assert_eq!(za.by_index(0).unwrap().compression(), zip::CompressionMethod::Stored, "mimetype must be Stored");
        let mut mime = String::new();
        za.by_index(0).unwrap().read_to_string(&mut mime).unwrap();
        assert_eq!(mime, "application/epub+zip");
        for name in ["META-INF/container.xml", "OEBPS/content.opf", "OEBPS/nav.xhtml", "OEBPS/ch1.xhtml"] {
            let mut f = za.by_name(name).unwrap();
            let mut s = String::new();
            f.read_to_string(&mut s).unwrap();
            assert!(xml_well_formed(&s), "{name} must be well-formed XML");
        }
    }
}
