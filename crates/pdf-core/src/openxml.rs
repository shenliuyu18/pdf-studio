//! Pure-Rust offline OpenXML exporters: PDF -> DOCX (layout vs flow modes), XLSX (per-page sheets with numeric/inlineStr cells),
//! and PPTX (per-page slides with EMU-positioned editable text boxes and embedded images).
//! No Office installation or COM required. Cross-platform unit-testable on Ubuntu CI.

use lopdf::{Document, Object};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::io::{Cursor, Write};
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' | '\n' | '\r' => out.push(ch),
            c if (c as u32) >= 0x20 => out.push(c),
            _ => {} // strip XML-illegal control chars (U+0000..U+001F except tab/lf/cr)
        }
    }
    out
}

fn zip_pack(files: Vec<(String, Vec<u8>)>) -> crate::Result<Vec<u8>> {
    let mut zw = ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in files {
        zw.start_file(name, opts).map_err(|e| crate::PdfError::msg(e.to_string()))?;
        zw.write_all(&data).map_err(|e| crate::PdfError::msg(e.to_string()))?;
    }
    let cur = zw.finish().map_err(|e| crate::PdfError::msg(e.to_string()))?;
    Ok(cur.into_inner())
}

fn xml_ok(xml: &str) -> bool {
    let mut r = Reader::from_str(xml);
    loop {
        match r.read_event() {
            Ok(Event::Eof) => return true,
            Err(_) => return false,
            _ => {}
        }
    }
}

fn col_letter(mut idx0: usize) -> String {
    let mut s = String::new();
    loop {
        let rem = idx0 % 26;
        s.insert(0, (b'A' + rem as u8) as char);
        if idx0 < 26 { break; }
        idx0 = idx0 / 26 - 1;
    }
    s
}

fn first_page_size_pt(doc: &Document) -> (f32, f32) {
    if let Some((_, pid)) = doc.get_pages().into_iter().next() {
        if let Ok(Object::Dictionary(d)) = doc.get_object(pid) {
            if let Ok(Object::Array(a)) = d.get(b"MediaBox") {
                if a.len() >= 4 {
                    let x0 = a[0].as_float().unwrap_or(0.0);
                    let y0 = a[1].as_float().unwrap_or(0.0);
                    let x1 = a[2].as_float().unwrap_or(595.0);
                    let y1 = a[3].as_float().unwrap_or(842.0);
                    return ((x1 - x0).max(100.0), (y1 - y0).max(100.0));
                }
            }
        }
    }
    (595.28, 841.89)
}

struct EmbeddedMedia {
    zip_name: String, // e.g. image1.jpeg
    bytes: Vec<u8>,
    ext: String,      // "jpeg" or "png"
    px_w: u32,
    px_h: u32,
}

/// Extract a bounded number of embedded images from PDF pages as JPEG/PNG byte buffers for OpenXML media parts.
fn collect_media_images(doc: &Document, max_images: usize) -> Vec<EmbeddedMedia> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (_, pid) in doc.get_pages() {
        if out.len() >= max_images { break; }
        if let Ok(Object::Dictionary(pd)) = doc.get_object(pid) {
            let res = pd.get(b"Resources").ok().and_then(|r| match r {
                Object::Dictionary(d) => Some(d.clone()),
                Object::Reference(id) => doc.get_object(*id).ok().and_then(|o| o.as_dict().ok()).cloned(),
                _ => None,
            });
            let Some(res) = res else { continue };
            let xo = res.get(b"XObject").ok().and_then(|x| match x {
                Object::Dictionary(d) => Some(d.clone()),
                Object::Reference(id) => doc.get_object(*id).ok().and_then(|o| o.as_dict().ok()).cloned(),
                _ => None,
            });
            let Some(xo) = xo else { continue };
            for (_, v) in xo.iter() {
                if out.len() >= max_images { break; }
                let Some(oid) = v.as_reference().ok() else { continue };
                if !seen.insert(oid) { continue; }
                let Ok(st) = doc.get_object(oid).and_then(|o| o.as_stream()) else { continue };
                if st.dict.get(b"Subtype").ok().and_then(|o| o.as_name().ok()) != Some(b"Image".as_slice()) { continue; }
                let w = st.dict.get(b"Width").ok().and_then(|o| o.as_i64().ok()).unwrap_or(0).max(0) as u32;
                let h = st.dict.get(b"Height").ok().and_then(|o| o.as_i64().ok()).unwrap_or(0).max(0) as u32;
                if w < 2 || h < 2 { continue; }
                let n = out.len() + 1;
                let is_dct = matches!(st.dict.get(b"Filter"), Ok(Object::Name(nm)) if nm.as_slice() == b"DCTDecode");
                if is_dct {
                    out.push(EmbeddedMedia { zip_name: format!("image{n}.jpeg"), bytes: st.content.clone(), ext: "jpeg".into(), px_w: w, px_h: h });
                } else if let Ok(raw) = st.decompressed_content() {
                    if raw.len() == (w * h * 3) as usize {
                        let mut rgb = Vec::with_capacity(raw.len());
                        // Convert raw RGB to PNG via image crate RgbImage
                        if let Some(buf) = image::RgbImage::from_raw(w, h, raw) {
                            let mut cur = Cursor::new(Vec::new());
                            image::DynamicImage::ImageRgb8(buf).write_to(&mut cur, image::ImageFormat::Png).map(|_| ()).ok();
                            rgb = cur.into_inner();
                        }
                        if !rgb.is_empty() {
                            out.push(EmbeddedMedia { zip_name: format!("image{n}.png"), bytes: rgb, ext: "png".into(), px_w: w, px_h: h });
                        }
                    }
                }
            }
        }
    }
    out
}

// ------------------------------------------------------------------ DOCX

pub fn export_docx(pdf_bytes: &[u8], mode: &str) -> crate::Result<Vec<u8>> {
    let doc = crate::load(pdf_bytes).map_err(|e| crate::PdfError::msg(format!("读取 PDF 失败: {e}")))?;
    let texts = crate::extract_text(&doc);
    let (pw_pt, _ph_pt) = first_page_size_pt(&doc);
    let page_w_twips = (pw_pt * 20.0).round() as i32;
    let page_h_twips = (first_page_size_pt(&doc).1 * 20.0).round() as i32;
    let layout = mode != "flow";

    let media = collect_media_images(&doc, 30);
    let mut rels_xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdStyles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    );
    for (i, m) in media.iter().enumerate() {
        rels_xml.push_str(&format!(r#"<Relationship Id="rIdImg{i}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/{}"/>"#, m.zip_name));
    }
    rels_xml.push_str("</Relationships>");

    let mut body = String::new();
    let mut drawing_id = 1usize;
    if layout {
        for (pi, t) in texts.iter().enumerate() {
            for line in t.lines().map(|l| l.trim()).filter(|l| !l.is_empty()) {
                body.push_str(&format!(
                    r#"<w:p><w:pPr><w:spacing w:after="40"/></w:pPr><w:r><w:rPr><w:rFonts w:eastAsia="Microsoft YaHei"/><w:sz w:val="22"/></w:rPr><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#,
                    esc(line)
                ));
            }
            if pi + 1 < texts.len() {
                body.push_str(r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#);
            }
        }
        // Append embedded page images at the end with captions to retain visual reference without breaking layout text flow.
        if !media.is_empty() {
            body.push_str(r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#);
            body.push_str(r#"<w:p><w:r><w:t>内嵌图像参考（原始页面中的图片资源）</w:t></w:r></w:p>"#);
            for (i, m) in media.iter().enumerate() {
                let max_cx: f64 = 5_500_000.0;
                let (cx, cy) = if m.px_w > 0 {
                    let ratio = m.px_h as f64 / m.px_w as f64;
                    let w_emu = ((m.px_w as f64) * 12700.0).min(max_cx);
                    (w_emu as u64, (w_emu * ratio) as u64)
                } else { (3_000_000, 2_000_000) };
                body.push_str(&drawing_para(i, drawing_id, cx, cy));
                drawing_id += 1;
            }
        }
    } else {
        // Flow mode: merge short lines into flowing paragraphs until sentence end or length threshold, no hard page breaks.
        let mut para = String::new();
        for t in &texts {
            for raw in t.lines().map(|l| l.trim()).filter(|l| !l.is_empty()) {
                if !para.is_empty() { para.push(' '); }
                para.push_str(raw);
                let ends_sentence = raw.ends_with('。') || raw.ends_with('！') || raw.ends_with('？') || raw.ends_with('.') || raw.ends_with('!') || raw.ends_with('?');
                if ends_sentence || para.chars().count() >= 110 {
                    body.push_str(&format!(r#"<w:p><w:pPr><w:spacing w:after="160" w:line="300" w:lineRule="auto"/></w:pPr><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#, esc(&para)));
                    para.clear();
                }
            }
        }
        if !para.trim().is_empty() {
            body.push_str(&format!(r#"<w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#, esc(&para)));
        }
    }
    body.push_str(&format!(r#"<w:sectPr><w:pgSz w:w="{page_w_twips}" w:h="{page_h_twips}"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440"/></w:sectPr>"#));

    let document_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><w:body>{body}</w:body></w:document>"#
    );
    debug_assert!(xml_ok(&document_xml), "word/document.xml must be well-formed XML");

    let styles_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Calibri" w:hAnsi="Calibri" w:eastAsia="Microsoft YaHei"/><w:sz w:val="22"/></w:rPr></w:rPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style></w:styles>"#;

    let ct = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="jpeg" ContentType="image/jpeg"/><Default Extension="png" ContentType="image/png"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/></Types>"#,
    );

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;

    let mut files = vec![
        ("[Content_Types].xml".into(), ct.into_bytes()),
        ("_rels/.rels".into(), root_rels.as_bytes().to_vec()),
        ("word/document.xml".into(), document_xml.into_bytes()),
        ("word/styles.xml".into(), styles_xml.as_bytes().to_vec()),
        ("word/_rels/document.xml.rels".into(), rels_xml.into_bytes()),
    ];
    for m in media {
        files.push((format!("word/media/{}", m.zip_name), m.bytes));
    }
    zip_pack(files)
}

fn drawing_para(idx: usize, id: usize, cx: u64, cy: u64) -> String {
    format!(
        r#"<w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:r><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0"><wp:extent cx="{cx}" cy="{cy}"/><wp:docPr id="{id}" name="Picture {id}"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{id}" name="Picture {id}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rIdImg{idx}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#
    )
}

// ------------------------------------------------------------------ XLSX

fn is_plain_number(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() || t.len() > 15 { return false; }
    if t.starts_with('0') && t.len() > 1 && !t.starts_with("0.") { return false; } // keep IDs like 00123 as text
    t.parse::<f64>().map(|v| v.is_finite()).unwrap_or(false)
}

pub fn export_xlsx(pdf_bytes: &[u8]) -> crate::Result<Vec<u8>> {
    let doc = crate::load(pdf_bytes).map_err(|e| crate::PdfError::msg(format!("读取 PDF 失败: {e}")))?;
    let texts = crate::extract_text(&doc);
    let n_sheets = texts.len().min(200).max(1);

    let mut wb_sheets = String::new();
    let mut wb_rels = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    let mut ct_overrides = String::new();

    for i in 0..n_sheets {
        let r_id = i + 1;
        wb_sheets.push_str(&format!(r#"<sheet name="第{}页" sheetId="{}" r:id="rId{}"/>"#, i + 1, i + 1, r_id));
        wb_rels.push_str(&format!(r#"<Relationship Id="rId{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{}.xml"/>"#, r_id, r_id));
        ct_overrides.push_str(&format!(r#"<Override PartName="/xl/worksheets/sheet{i}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#, i = r_id));
    }
    let style_rid = n_sheets + 1;
    wb_rels.push_str(&format!(r#"<Relationship Id="rId{style_rid}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#));

    let workbook_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>{wb_sheets}</sheets></workbook>"#
    );
    let ct = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>{ct_overrides}</Types>"#
    );
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#;
    let styles_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs></styleSheet>"#;

    let mut files = vec![
        ("[Content_Types].xml".into(), ct.into_bytes()),
        ("_rels/.rels".into(), root_rels.as_bytes().to_vec()),
        ("xl/workbook.xml".into(), workbook_xml.into_bytes()),
        ("xl/_rels/workbook.xml.rels".into(), wb_rels.into_bytes()),
        ("xl/styles.xml".into(), styles_xml.as_bytes().to_vec()),
    ];

    for i in 0..n_sheets {
        let lines: Vec<&str> = texts.get(i).map(|t| t.lines().filter(|l| !l.trim().is_empty()).collect()).unwrap_or_default();
        let mut rows_xml = String::new();
        for (ri, line) in lines.iter().enumerate() {
            let rnum = ri + 1;
            // Split columns on 2+ spaces, tab, or Chinese full-width spaces; keep single-spaced CJK sentences in one cell.
            let cells: Vec<String> = line.split(|c: char| c == '\t' || c == '　').collect::<Vec<_>>()
                .into_iter().flat_map(|chunk| split_multi_spaces(&chunk)).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            let cells = if cells.is_empty() { vec![line.trim().to_string()] } else { cells };
            let mut cxml = String::new();
            for (ci, val) in cells.iter().take(64).enumerate() {
                let r = format!("{}{}", col_letter(ci), rnum);
                if is_plain_number(val) {
                    cxml.push_str(&format!(r#"<c r="{r}"><v>{val}</v></c>"#, r = r, val = val.trim()));
                } else {
                    cxml.push_str(&format!(r#"<c r="{r}" t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#, esc(val)));
                }
            }
            rows_xml.push_str(&format!(r#"<row r="{rnum}">{cxml}</row>"#));
        }
        let sheet_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cols><col min="1" max="16" width="22" customWidth="1"/></cols><sheetData>{rows_xml}</sheetData></worksheet>"#
        );
        files.push((format!("xl/worksheets/sheet{}.xml", i + 1), sheet_xml.into_bytes()));
    }
    zip_pack(files)
}

fn split_multi_spaces(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut sp = 0usize;
    for ch in s.chars() {
        if ch == ' ' {
            sp += 1;
            if sp >= 2 {
                if !cur.trim().is_empty() { out.push(cur.trim().to_string()); cur.clear(); }
            } else {
                cur.push(ch);
            }
        } else {
            sp = 0;
            cur.push(ch);
        }
    }
    if !cur.trim().is_empty() { out.push(cur.trim().to_string()); }
    out
}

// ------------------------------------------------------------------ PPTX

fn pptx_theme_xml() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="PDFStudioOffice"><a:themeElements><a:clrScheme name="Office"><a:dk1><a:sysClr val="windowText" lastClr="000000"/></a:dk1><a:lt1><a:sysClr val="window" lastClr="FFFFFF"/></a:lt1><a:dk2><a:srgbClr val="1F2937"/></a:dk2><a:lt2><a:srgbClr val="F3F4F6"/></a:lt2><a:accent1><a:srgbClr val="185ABD"/></a:accent1><a:accent2><a:srgbClr val="ED7D31"/></a:accent2><a:accent3><a:srgbClr val="A5A5A5"/></a:accent3><a:accent4><a:srgbClr val="FFC000"/></a:accent4><a:accent5><a:srgbClr val="5B9BD5"/></a:accent5><a:accent6><a:srgbClr val="70AD47"/></a:accent6><a:hlink><a:srgbClr val="0563C1"/></a:hlink><a:folHlink><a:srgbClr val="954F72"/></a:folHlink></a:clrScheme><a:fontScheme name="Office"><a:majorFont><a:latin typeface="Calibri Light"/><a:ea typeface="Microsoft YaHei"/><a:cs typeface=""/></a:majorFont><a:minorFont><a:latin typeface="Calibri"/><a:ea typeface="Microsoft YaHei"/><a:cs typeface=""/></a:minorFont></a:fontScheme><a:fmtScheme name="Office"><a:fillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:fillStyleLst><a:lnStyleLst><a:ln w="6350" cap="flat" cmpd="sng" algn="ctr"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:prstDash val="solid"/></a:ln><a:ln w="12700" cap="flat" cmpd="sng" algn="ctr"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:prstDash val="solid"/></a:ln><a:ln w="19050" cap="flat" cmpd="sng" algn="ctr"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:prstDash val="solid"/></a:ln></a:lnStyleLst><a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst><a:bgFillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"#
}

pub fn export_pptx(pdf_bytes: &[u8]) -> crate::Result<Vec<u8>> {
    let doc = crate::load(pdf_bytes).map_err(|e| crate::PdfError::msg(format!("读取 PDF 失败: {e}")))?;
    let texts = crate::extract_text(&doc);
    let (pw_pt, ph_pt) = first_page_size_pt(&doc);
    // EMU: 1 pt = 12700 EMU (exact).
    let slide_cx = (pw_pt as f64 * 12700.0).round() as u64;
    let slide_cy = (ph_pt as f64 * 12700.0).round() as u64;
    let n_slides = texts.len().max(1).min(300);
    let media = collect_media_images(&doc, 40);

    let mut ct_over = String::from(
        r#"<Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/><Override PartName="/ppt/slideMasters/slideMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/><Override PartName="/ppt/slideLayouts/slideLayout1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/><Override PartName="/ppt/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/>"#,
    );
    for i in 0..n_slides {
        ct_over.push_str(&format!(r#"<Override PartName="/ppt/slides/slide{i}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>"#, i = i + 1));
    }
    let ct = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="jpeg" ContentType="image/jpeg"/><Default Extension="png" ContentType="image/png"/>{ct_over}</Types>"#
    );
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/></Relationships>"#;

    let mut sld_ids = String::new();
    let mut pres_rels = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="slideMasters/slideMaster1.xml"/>"#,
    );
    for i in 0..n_slides {
        let rid = i + 2;
        sld_ids.push_str(&format!(r#"<p:sldId id="{}" r:id="rId{}"/>"#, 256 + i, rid));
        pres_rels.push_str(&format!(r#"<Relationship Id="rId{rid}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide{}.xml"/>"#, i + 1));
    }
    pres_rels.push_str("</Relationships>");
    let presentation_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:presentation xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId1"/></p:sldMasterIdLst><p:sldIdLst>{sld_ids}</p:sldIdLst><p:sldSz cx="{slide_cx}" cy="{slide_cy}"/><p:notesSz cx="6858000" cy="9144000"/></p:presentation>"#
    );

    let master_sp_tree = r#"<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>"#;
    let master_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sldMaster xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree>{master_sp_tree}</p:spTree></p:cSld><p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/><p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rId1"/></p:sldLayoutIdLst></p:sldMaster>"#
    );
    let master_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="../theme/theme1.xml"/></Relationships>"#;
    let layout_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sldLayout xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" type="blank" preserve="1"><p:cSld name="Blank"><p:spTree>{master_sp_tree}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>"#
    );
    let layout_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="../slideMasters/slideMaster1.xml"/></Relationships>"#;

    let mut files = vec![
        ("[Content_Types].xml".into(), ct.into_bytes()),
        ("_rels/.rels".into(), root_rels.as_bytes().to_vec()),
        ("ppt/presentation.xml".into(), presentation_xml.into_bytes()),
        ("ppt/_rels/presentation.xml.rels".into(), pres_rels.into_bytes()),
        ("ppt/slideMasters/slideMaster1.xml".into(), master_xml.into_bytes()),
        ("ppt/slideMasters/_rels/slideMaster1.xml.rels".into(), master_rels.as_bytes().to_vec()),
        ("ppt/slideLayouts/slideLayout1.xml".into(), layout_xml.into_bytes()),
        ("ppt/slideLayouts/_rels/slideLayout1.xml.rels".into(), layout_rels.as_bytes().to_vec()),
        ("ppt/theme/theme1.xml".into(), pptx_theme_xml().as_bytes().to_vec()),
    ];
    for m in &media {
        files.push((format!("ppt/media/{}", m.zip_name), m.bytes.clone()));
    }

    for si in 0..n_slides {
        let lines: Vec<&str> = texts.get(si).map(|t| t.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect()).unwrap_or_default();
        let mut shapes = String::new();
        let mut sp_id = 10u32;
        let usable_h = slide_cy.saturating_sub(1_000_000);
        let step_y = if lines.is_empty() { 500_000 } else { (usable_h / (lines.len().max(1) as u64)).min(750_000).max(180_000) };
        for (li, line) in lines.iter().take(60).enumerate() {
            let x_emu = slide_cx / 12;
            let y_emu = 600_000u64 + (li as u64) * step_y;
            let w_emu = slide_cx * 5 / 6;
            let h_emu = step_y.min(650_000).max(160_000);
            let sz100 = 1800u32;
            shapes.push_str(&format!(
                r#"<p:sp><p:nvSpPr><p:cNvPr id="{sp_id}" name="TextBox {sp_id}"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="{x_emu}" y="{y_emu}"/><a:ext cx="{w_emu}" cy="{h_emu}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:noFill/></p:spPr><p:txBody><a:bodyPr wrap="square"><a:normAutofit/></a:bodyPr><a:lstStyle/><a:p><a:r><a:rPr lang="zh-CN" sz="{sz100}"/><a:t>{txt}</a:t></a:r></a:p></p:txBody></p:sp>"#,
                sp_id = sp_id, x_emu = x_emu, y_emu = y_emu, w_emu = w_emu, h_emu = h_emu, sz100 = sz100, txt = esc(line)
            ));
            sp_id += 1;
        }

        let mut srels = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>"#
        );
        // Attach up to 2 images per slide as picture shapes.
        for (ii, m) in media.iter().take(2).enumerate() {
            let rid_num = 10 + ii as u32;
            srels.push_str(&format!(r#"<Relationship Id="rId{rid_num}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/{}"/>"#, m.zip_name));
            let cx_img = slide_cx / 3;
            let cy_img = if m.px_w > 0 { ((cx_img as f64 * m.px_h as f64) / m.px_w as f64) as u64 } else { cx_img / 2 };
            let x_img = slide_cx / 2 + (ii as u64) * (slide_cx / 5);
            let y_img = slide_cy / 2;
            shapes.push_str(&format!(
                r#"<p:pic><p:nvPicPr><p:cNvPr id="{sp_id}" name="Picture {sp_id}"/><p:cNvPicPr><a:picLocks noChangeAspect="1"/></p:cNvPicPr><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed="rId{rid_num}"/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr><a:xfrm><a:off x="{x_img}" y="{y_img}"/><a:ext cx="{cx_img}" cy="{cy_img}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:pic>"#,
            ));
            sp_id += 1;
        }
        srels.push_str("</Relationships>");

        let slide_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree>{master_sp_tree}{shapes}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"#
        );
        files.push((format!("ppt/slides/slide{}.xml", si + 1), slide_xml.into_bytes()));
        files.push((format!("ppt/slides/_rels/slide{}.xml.rels", si + 1), srels.into_bytes()));
    }
    zip_pack(files)
}


/// Export annotation rows to a single-sheet XLSX workbook using inline strings (no formula evaluation in Excel).
pub fn annots_to_xlsx(items: &[crate::annot_v2::PdfAnnotItem], ids_filter: Option<&[String]>) -> crate::Result<Vec<u8>> {
    let allowed: Option<std::collections::HashSet<&str>> = ids_filter.map(|v| v.iter().map(|s| s.as_str()).collect());
    let selected: Vec<&crate::annot_v2::PdfAnnotItem> = items.iter()
        .filter(|a| a.in_reply_to.is_empty() && match &allowed { None => true, Some(set) => set.contains(a.id.as_str()) })
        .collect();

    let headers = ["序号", "页码", "类型", "批注内容", "作者标题", "审阅状态", "回复数", "回复摘要", "批注ID"];
    let widths = [8, 8, 14, 48, 18, 12, 10, 40, 24];
    let mut cols_xml = String::from("<cols>");
    for (i, w) in widths.iter().enumerate() {
        cols_xml.push_str(&format!(r#"<col min="{}" max="{}" width="{}" customWidth="1"/>"#, i + 1, i + 1, w));
    }
    cols_xml.push_str("</cols>");

    let inline_cell = |ci: usize, rnum: usize, val: &str, style: &str| -> String {
        let r = format!("{}{}", col_letter(ci), rnum);
        format!(r#"<c r="{r}" t="inlineStr"{style}><is><t xml:space="preserve">{}</t></is></c>"#, esc(val))
    };
    let num_cell = |ci: usize, rnum: usize, val: i64, style: &str| -> String {
        let r = format!("{}{}", col_letter(ci), rnum);
        format!(r#"<c r="{r}"{style}><v>{val}</v></c>"#)
    };

    let mut rows_xml = String::new();
    let h_cells: Vec<String> = headers.iter().enumerate().map(|(ci, h)| inline_cell(ci, 1, h, r#" s="1""#)).collect();
    rows_xml.push_str(&format!(r#"<row r="1">{}</row>"#, h_cells.join("")));

    for (i, item) in selected.iter().enumerate() {
        let rnum = i + 2;
        let replies: Vec<String> = items.iter()
            .filter(|r| r.in_reply_to == item.id)
            .map(|r| r.contents.replace('\n', " ").trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let cells = [
            num_cell(0, rnum, (i + 1) as i64, ""),
            num_cell(1, rnum, item.page as i64, ""),
            inline_cell(2, rnum, &item.subtype, ""),
            inline_cell(3, rnum, &item.contents, ""),
            inline_cell(4, rnum, &item.title, ""),
            inline_cell(5, rnum, &item.state, ""),
            num_cell(6, rnum, replies.len() as i64, ""),
            inline_cell(7, rnum, &replies.join(" | "), ""),
            inline_cell(8, rnum, &item.id, ""),
        ];
        rows_xml.push_str(&format!(r#"<row r="{rnum}">{}</row>"#, cells.join("")));
    }

    let sheet_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{cols_xml}<sheetData>{rows_xml}</sheetData></worksheet>"#
    );
    debug_assert!(xml_ok(&sheet_xml), "annotation sheet XML must be well-formed");

    let workbook_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="批注列表" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
    let wb_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#;
    let ct = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#;
    let styles_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/></cellXfs></styleSheet>"#;

    zip_pack(vec![
        ("[Content_Types].xml".into(), ct.as_bytes().to_vec()),
        ("_rels/.rels".into(), root_rels.as_bytes().to_vec()),
        ("xl/workbook.xml".into(), workbook_xml.as_bytes().to_vec()),
        ("xl/_rels/workbook.xml.rels".into(), wb_rels.as_bytes().to_vec()),
        ("xl/styles.xml".into(), styles_xml.as_bytes().to_vec()),
        ("xl/worksheets/sheet1.xml".into(), sheet_xml.into_bytes()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;
    use zip::ZipArchive;
    use crate::font_embed::{self, TextRunSpec};

    fn sample_two_page_pdf() -> Vec<u8> {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let lines1 = ["第一章 总则与定义", "营业收入  1250000.50   成本合计", "本报告由财务部门编制完成。"];
        let lines2 = ["第二章 附则与解释", "002345  文本编号保持文本", "解释权归董事会所有。"];
        let mut all = lines1.to_vec(); all.extend_from_slice(&lines2);
        let ef = font_embed::embed_cjk_font(&mut doc, &font_embed::collect_chars(&all), None).unwrap();
        let mut kids = Vec::new();
        for lines in [&lines1[..], &lines2[..]] {
            let mut ops = String::new();
            for (i, l) in lines.iter().enumerate() {
                ops.push_str(&String::from_utf8_lossy(&font_embed::build_text_ops("F0", &ef, &[TextRunSpec::plain(l, 50.0, 750.0 - (i as f32)*28.0, 12.0, 0.0)])));
            }
            let cid = doc.add_object(lopdf::Stream::new(lopdf::dictionary! {}, ops.into_bytes()));
            let pid = doc.add_object(lopdf::dictionary! {
                "Type" => "Page", "Parent" => Object::Reference(pages_id),
                "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
                "Resources" => lopdf::dictionary! { "Font" => lopdf::dictionary! { "F0" => Object::Reference(ef.font_ref) } },
                "Contents" => Object::Reference(cid),
            });
            kids.push(Object::from(pid));
        }
        doc.objects.insert(pages_id, Object::Dictionary(lopdf::dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 2 }));
        let cat = doc.add_object(lopdf::dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        crate::save_to_bytes(&doc).unwrap()
    }

    fn zip_entry_text(zip_bytes: &[u8], name: &str) -> String {
        let mut za = ZipArchive::new(Cursor::new(zip_bytes)).unwrap();
        let mut f = za.by_name(name).unwrap();
        let mut s = String::new();
        std::io::Read::read_to_string(&mut f, &mut s).unwrap();
        s
    }

    #[test]
    fn docx_layout_and_flow_modes_valid_zip_and_xml() {
        let pdf = sample_two_page_pdf();
        let docx_l = export_docx(&pdf, "layout").unwrap();
        let dl = zip_entry_text(&docx_l, "word/document.xml");
        assert!(xml_ok(&dl), "document.xml well-formed");
        assert!(dl.contains("总则与定义") && dl.contains(r#"<w:br w:type="page"/>"#), "layout has Chinese and page break");
        let _ = zip_entry_text(&docx_l, "[Content_Types].xml");
        let _ = zip_entry_text(&docx_l, "word/_rels/document.xml.rels");

        let docx_f = export_docx(&pdf, "flow").unwrap();
        let df = zip_entry_text(&docx_f, "word/document.xml");
        assert!(xml_ok(&df) && !df.contains(r#"<w:br w:type="page"/>"#), "flow mode has no hard page breaks");
        assert!(esc("a\x07<b>&") == "a&lt;b&gt;&amp;", "control chars stripped");
    }

    #[test]
    fn xlsx_export_multi_sheet_numeric_and_inline_string_cells() {
        let pdf = sample_two_page_pdf();
        let xlsx = export_xlsx(&pdf).unwrap();
        let wb = zip_entry_text(&xlsx, "xl/workbook.xml");
        assert!(xml_ok(&wb) && wb.contains("第2页"), "two worksheets");
        let s1 = zip_entry_text(&xlsx, "xl/worksheets/sheet1.xml");
        assert!(xml_ok(&s1) && s1.contains(r#"t="inlineStr""#) && s1.contains("<v>1250000.50</v>"), "numeric cell recognized: {s1}");
        assert_eq!(col_letter(0), "A"); assert_eq!(col_letter(26), "AA"); assert_eq!(col_letter(27), "AB");
    }

    #[test]
    fn pptx_export_slides_with_emu_boxes_and_master_chain() {
        let pdf = sample_two_page_pdf();
        let pptx = export_pptx(&pdf).unwrap();
        let pres = zip_entry_text(&pptx, "ppt/presentation.xml");
        assert!(xml_ok(&pres) && pres.contains(r#"cx="7556500""#), "595pt * 12700 = 7556500 EMU: {pres}");
        for part in ["ppt/theme/theme1.xml", "ppt/slideMasters/slideMaster1.xml", "ppt/slideLayouts/slideLayout1.xml"] {
            assert!(xml_ok(&zip_entry_text(&pptx, part)), "{part} well-formed");
        }
        let s1 = zip_entry_text(&pptx, "ppt/slides/slide1.xml");
        assert!(xml_ok(&s1) && s1.contains("<a:t>") && s1.contains("总则与定义"), "slide1 editable text box");
        let _ = zip_entry_text(&pptx, "ppt/slides/_rels/slide1.xml.rels");
    }

    #[test]
    fn annots_xlsx_writes_inline_strings_and_numbers_and_respects_filter() {
        let items = vec![
            crate::annot_v2::PdfAnnotItem {
                id: "x1".into(), page: 2, subtype: "highlight".into(), pdf_subtype: "Highlight".into(),
                rect: [0.0; 4], color: [1.0, 1.0, 0.0], opacity: 1.0, line_width: 1.0,
                contents: "=SUM(A1:A2),含\"引号\"\n换行".into(), title: "张三".into(), subject: String::new(),
                state: "已接受".into(), quads: vec![], quad_raw: vec![], points: vec![], ink_paths: vec![],
                in_reply_to: String::new(), flags: 0,
            },
            crate::annot_v2::PdfAnnotItem {
                id: "x2".into(), page: 1, subtype: "text".into(), pdf_subtype: "Text".into(),
                rect: [0.0; 4], color: [0.0; 3], opacity: 1.0, line_width: 1.0,
                contents: "另一批注".into(), title: "李四".into(), subject: String::new(),
                state: String::new(), quads: vec![], quad_raw: vec![], points: vec![], ink_paths: vec![],
                in_reply_to: String::new(), flags: 0,
            },
        ];
        let only1 = annots_to_xlsx(&items, Some(&["x1".to_string()])).unwrap();
        let s1 = zip_entry_text(&only1, "xl/worksheets/sheet1.xml");
        assert!(xml_ok(&s1));
        assert!(s1.contains("x1") && !s1.contains("x2"), "filter must include only x1");
        assert!(s1.contains("t=\"inlineStr\"") && s1.contains("=SUM(A1:A2)"), "text cells are inlineStr so formula strings stay literal");
        assert!(s1.contains("张三") && !s1.contains("李四"), "escaped CJK present");
        assert!(s1.contains("<v>2</v>"), "page number numeric cell present");
        let all = annots_to_xlsx(&items, None).unwrap();
        assert!(zip_entry_text(&all, "xl/worksheets/sheet1.xml").contains("x2"));
    }
}
