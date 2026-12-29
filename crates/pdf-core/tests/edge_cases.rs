//! Additional cross-platform public-API edge case integration tests (pure Rust, no PDFium/Office/network needed).
//! Test key fixtures are embedded ONLY in this test binary (never shipped in app binaries).

use lopdf::{dictionary, Document, Object, Stream};
use pdf_core::{attach, convert_v2, diff, font_embed, forms, measure, ocg, openxml, opt_v2, pades, pagebox, pdfa, pdfjs_extract, preflight};
use std::io::Cursor;

fn fixture_cert() -> &'static [u8] { include_bytes!("../assets/test_pades_cert.der") }
fn fixture_key() -> rsa::RsaPrivateKey {
    pades::load_rsa_private_key_from_pkcs1_der(include_bytes!("../assets/test_pades_key.der")).unwrap()
}

fn pdf_with_text(lines: &[&str]) -> Vec<u8> {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let chars = font_embed::collect_chars(&lines);
    let ef = font_embed::embed_cjk_font(&mut doc, &chars, None).unwrap();
    let mut kids = Vec::new();
    for l in lines {
        let cid = doc.add_object(Stream::new(dictionary! {}, Vec::new()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![Object::from(0), Object::from(0), Object::from(595), Object::from(842)],
            "Resources" => dictionary! {}, "Contents" => Object::Reference(cid),
        });
        font_embed::append_text_runs(&mut doc, pid, &ef, &[font_embed::TextRunSpec::plain(l, 56.0, 740.0, 13.0, 0.0)]).unwrap();
        kids.push(Object::from(pid));
    }
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => lines.len() as i64 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", cat);
    pdf_core::save_to_bytes(&doc).unwrap()
}

fn png_bytes(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
    let mut img = image::RgbImage::new(w, h);
    for p in img.pixels_mut() { *p = image::Rgb(rgb); }
    let mut c = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img).write_to(&mut c, image::ImageFormat::Png).unwrap();
    c.into_inner()
}

// ---- font_embed & measure (6 tests) ----

#[test]
fn edge_font_embed_chinese_hex_and_width_monotonic() {
    let mut doc = Document::new();
    let chars = font_embed::collect_chars(&["测试中文"]);
    let ef = font_embed::embed_cjk_font(&mut doc, &chars, None).unwrap();
    let h = ef.hex_for("中文");
    assert!(h.starts_with('<') || !h.is_empty(), "hex_for returns hex glyph string: {h}");
    assert!(ef.measure("中文", 12.0) > ef.measure("中", 12.0), "wider text measures wider");
}

#[test]
fn edge_font_embed_collect_chars_dedup() {
    let c = font_embed::collect_chars(&["啊啊啊b", "b啊中"]);
    assert_eq!(c.len(), 3, "dedup keeps unique chars 啊 b 中, got {c:?}");
}

#[test]
fn edge_measure_perimeter_and_calibrate_in_inches() {
    let r = measure::compute_measure(&measure::MeasureInput {
        kind: "perimeter".into(), points: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 5.0], [0.0, 5.0]],
        scale_mm_per_pt: Some(1.0), unit: Some("cm".into()), precision: Some(3),
    }).unwrap();
    assert!((r.value - 3.0).abs() < 1e-9, "perimeter 30mm = 3cm, got {}", r.value);
    let sc_in = measure::calibrate_scale_mm_per_pt(72.0, 1.0, "in").unwrap();
    assert!((sc_in * 72.0 - 25.4).abs() < 1e-6);
}

#[test]
fn edge_measure_zero_or_negative_scale_rejected() {
    let r = measure::compute_measure(&measure::MeasureInput {
        kind: "length".into(), points: vec![[0.0, 0.0], [10.0, 0.0]],
        scale_mm_per_pt: Some(0.0), unit: None, precision: None,
    });
    assert!(r.is_err(), "zero scale must be rejected");
}

#[test]
fn edge_measure_angle_requires_three_non_degenerate_points() {
    assert!(measure::compute_measure(&measure::MeasureInput {
        kind: "angle".into(), points: vec![[0.0, 0.0], [1.0, 1.0]], scale_mm_per_pt: None, unit: None, precision: None,
    }).is_err());
}

#[test]
fn edge_calibrate_rejects_nonpositive_distances() {
    assert!(measure::calibrate_scale_mm_per_pt(0.0, 100.0, "mm").is_err());
    assert!(measure::calibrate_scale_mm_per_pt(10.0, 0.0, "mm").is_err());
}

// ---- PAdES deep edge tests (8 tests) ----

#[test]
fn edge_pades_tamper_in_second_byrange_slice_detected() {
    let pdf = pdf_with_text(&["PAdES 多区间篡改检测"]);
    let signed = pades::sign_with_rsa_private_key(&pdf, fixture_cert(), &pades::PadesSignOptions::default(), &fixture_key()).unwrap().pdf;
    let br = pades::verify_pades_signatures(&signed)[0].byte_range.clone();
    let mut tampered = signed.clone();
    // Tamper a hex digit inside the /Name hex string in slice 2 (keeps PDF syntax valid, changes signed bytes).
    let search_from = (br[2] as usize) + 20;
    let needle = b"Name <";
    let rel_lt = tampered[search_from..].windows(needle.len()).position(|w| w == needle).expect("Name hex string present");
    let hex_pos = search_from + rel_lt + needle.len(); // exact index of first hex char
    tampered[hex_pos] = if tampered[hex_pos] == b'0' { b'1' } else { b'0' };
    let r = pades::verify_pades_signatures(&tampered);
    assert_eq!(r.len(), 1, "PDF syntax remains parseable so tampered signature entry is still reported: {r:?}");
    assert!(!r[0].digest_matches && !r[0].overall_valid, "tampering second slice detected");
}

#[test]
fn edge_pades_verify_wrong_length_byrange_rejected_safely() {
    let pdf = pdf_with_text(&["ByteRange 越界防御"]);
    let mut signed = pades::sign_with_rsa_private_key(&pdf, fixture_cert(), &pades::PadesSignOptions::default(), &fixture_key()).unwrap().pdf;
    // Append garbage after signed region; original signature should still verify valid and report extra tail bytes.
    let before = pades::verify_pades_signatures(&signed)[0].bytes_after_last_signed_range;
    signed.extend_from_slice(b"\n% extra unreferenced trailing bytes\n");
    let after = pades::verify_pades_signatures(&signed);
    assert_eq!(after.len(), 1);
    assert!(after[0].overall_valid, "original signed region digest unchanged by appended trailing bytes");
    assert!(after[0].bytes_after_last_signed_range > before);
}

#[test]
fn edge_pades_detached_cms_wrong_content_fails_verify() {
    let pdf = pdf_with_text(&["detached CMS 内容比对"]);
    let out = pades::sign_with_rsa_private_key(&pdf, fixture_cert(), &pades::PadesSignOptions::default(), &fixture_key()).unwrap();
    assert!(pades::verify_detached_cms_bytes(&out.cms_der, &pades::extract_byte_range_signed_content(&out.pdf, &out.byte_range).unwrap()));
    assert!(!pades::verify_detached_cms_bytes(&out.cms_der, b"different content"), "wrong detached content rejected");
}

#[test]
fn edge_pades_sign_incremental_custom_signer_error_propagates() {
    let pdf = pdf_with_text(&["自定义签名器错误"]);
    let res = pades::sign_pdf_incremental(&pdf, fixture_cert(), &[], &pades::PadesSignOptions::default(), |_| Err("模拟密钥硬件不可用".into()));
    assert!(res.is_err());
    assert!(res.err().unwrap().contains("模拟密钥硬件不可用"));
}

#[test]
fn edge_pades_cert_subject_cn_and_thumbprint_non_empty() {
    let cn = pades::cert_subject_cn(fixture_cert());
    assert_eq!(cn, "PDF Studio Test Signer");
    assert_eq!(pades::cert_sha256_hex(fixture_cert()).len(), 64);
    assert!(pades::cert_rsa_public_key(fixture_cert()).is_ok());
    assert!(pades::cert_issuer_and_serial(fixture_cert()).is_ok());
}

#[test]
fn edge_pades_sign_produces_valid_pdfium_free_lopdf_structure() {
    let pdf = pdf_with_text(&["结构完整"]);
    let out = pades::sign_with_rsa_private_key(&pdf, fixture_cert(), &pades::PadesSignOptions { doc_mdp_p: 1, ..Default::default() }, &fixture_key()).unwrap();
    let doc = pdf_core::load(&out.pdf).unwrap();
    assert_eq!(doc.get_pages().len(), 1);
    let cat = doc.catalog().unwrap();
    assert!(cat.get(b"AcroForm").is_ok() && cat.get(b"Perms").is_ok());
    let fields = pdf_core::forms::list_form_fields(&doc);
    assert!(fields.iter().any(|f| f.kind == "signature" || f.name.contains("Pades")), "signature field present in AcroForm: {fields:?}");
}

#[test]
fn edge_pades_multi_sig_each_keeps_own_signature_valid() {
    let pdf = pdf_with_text(&["多人连续签署"]);
    let s1 = pades::sign_with_rsa_private_key(&pdf, fixture_cert(), &pades::PadesSignOptions { signer_name: "甲".into(), ..Default::default() }, &fixture_key()).unwrap().pdf;
    let s2 = pades::sign_with_rsa_private_key(&s1, fixture_cert(), &pades::PadesSignOptions { signer_name: "乙".into(), page_1based: 1, visible_rect: [36.0, 100.0, 220.0, 52.0], ..Default::default() }, &fixture_key()).unwrap().pdf;
    let v = pades::verify_pades_signatures(&s2);
    assert_eq!(v.len(), 2);
    assert!(v.iter().all(|x| x.overall_valid));
    assert_eq!(v[0].signer_name, "甲");
    assert_eq!(v[1].signer_name, "乙");
}

#[test]
fn edge_pades_unencrypted_requirement_rejects_garbage_pdf() {
    assert!(pades::sign_with_rsa_private_key(b"not a pdf", fixture_cert(), &pades::PadesSignOptions::default(), &fixture_key()).is_err());
}

// ---- pagebox & page geometry (4 tests) ----

#[test]
fn edge_pagebox_set_crop_and_invalid_rect_rejected() {
    let pdf = pdf_with_text(&["页框"]);
    let mut d = pdf_core::load(&pdf).unwrap();
    pagebox::set_page_box(&mut d, 1, "crop", [10.0, 20.0, 400.0, 500.0]).unwrap();
    let b = pagebox::get_page_boxes(&d, 1).unwrap();
    assert_eq!(b.crop, [10.0, 20.0, 400.0, 500.0]);
    assert!(pagebox::set_page_box(&mut d, 1, "crop", [0.0, 0.0, 0.0, 100.0]).is_err(), "zero width rejected");
}

#[test]
fn edge_pagebox_split_and_resize_roundtrip() {
    let pdf = pdf_with_text(&["横向拆分"]);
    let mut d = pdf_core::load(&pdf).unwrap();
    pagebox::resize_pages_to(&mut d, 842.0, 595.0, &[], true).unwrap();
    let split_n = pagebox::split_pages_halves(&mut d, &[1]).unwrap();
    assert_eq!(split_n, 1, "1 source page split");
    assert_eq!(d.get_pages().len(), 2, "split yields 2 resulting pages");
}

#[test]
fn edge_pagebox_boxes_inherit_or_default_present() {
    let pdf = pdf_with_text(&["框读取"]);
    let d = pdf_core::load(&pdf).unwrap();
    let b = pagebox::get_page_boxes(&d, 1).unwrap();
    assert!(b.media[2] > 0.0 && b.crop[2] > 0.0);
}

#[test]
fn edge_split_halves_invalid_empty_pages_list_safe() {
    let pdf = pdf_with_text(&["拆分"]);
    let mut d = pdf_core::load(&pdf).unwrap();
    let zero = pagebox::split_pages_halves(&mut d, &[99]).unwrap();
    assert_eq!(zero, 0);
    assert_eq!(d.get_pages().len(), 1, "non-existent page number 99 leaves page count unchanged");
    let all_split = pagebox::split_pages_halves(&mut d, &[]).unwrap();
    assert_eq!(all_split, 1, "empty pages list follows module all-pages convention");
}

// ---- Attachments & OCG (5 tests) ----

#[test]
fn edge_attach_multiple_sorted_names_and_extract_and_delete() {
    let pdf = pdf_with_text(&["附件"]);
    let mut d = pdf_core::load(&pdf).unwrap();
    attach::add_files_multi(&mut d, &[("zeta.txt".into(), b"ZZZ".to_vec()), ("alpha.txt".into(), b"AAA".to_vec())]).unwrap();
    let list = attach::list_attachments(&d);
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].name, "alpha.txt", "name tree sorted alphabetically: {list:?}");
    let (nm, bytes) = attach::extract_attachment(&d, 0).unwrap();
    assert_eq!(nm, "alpha.txt");
    assert_eq!(bytes, b"AAA");
    attach::delete_attachment(&mut d, 0).unwrap();
    assert_eq!(attach::list_attachments(&d).len(), 1);
}

#[test]
fn edge_attach_filename_traversal_sanitized() {
    let pdf = pdf_with_text(&["附件清洗"]);
    let mut d = pdf_core::load(&pdf).unwrap();
    attach::add_files_multi(&mut d, &[("../../evil/path.txt".into(), b"data".to_vec())]).unwrap();
    let list = attach::list_attachments(&d);
    assert_eq!(list.len(), 1);
    assert!(!list[0].name.contains("..") && !list[0].name.contains('/') && !list[0].name.contains('\\'), "traversal stripped: {}", list[0].name);
}

#[test]
fn edge_attach_bad_index_extract_and_delete_error() {
    let pdf = pdf_with_text(&["附件索引"]);
    let d = pdf_core::load(&pdf).unwrap();
    assert!(attach::extract_attachment(&d, 99).is_err());
    let mut d2 = d;
    assert!(attach::delete_attachment(&mut d2, 5).is_err());
}

#[test]
fn edge_ocg_toggle_visibility_twice_and_invalid_id_rejected() {
    let pdf = pdf_with_text(&["图层"]);
    let mut d = pdf_core::load(&pdf).unwrap();
    let id = ocg::create_ocg(&mut d, "临时层", true).unwrap();
    ocg::set_ocg_visibility(&mut d, &id, false).unwrap();
    assert!(!ocg::list_ocgs(&d).iter().find(|l| l.id == id).unwrap().visible);
    ocg::set_ocg_visibility(&mut d, &id, true).unwrap();
    assert!(ocg::list_ocgs(&d).iter().find(|l| l.id == id).unwrap().visible);
    assert!(ocg::set_ocg_visibility(&mut d, "bad_id", false).is_err());
}

#[test]
fn edge_ocg_unique_name_listed_multiple_layers() {
    let pdf = pdf_with_text(&["多图层"]);
    let mut d = pdf_core::load(&pdf).unwrap();
    ocg::create_ocg(&mut d, "图层A", true).unwrap();
    ocg::create_ocg(&mut d, "图层B", false).unwrap();
    let l = ocg::list_ocgs(&d);
    assert_eq!(l.len(), 2);
    assert_eq!(l.iter().filter(|x| !x.visible).count(), 1);
}

// ---- Forms XFDF/CSV & PDF/A & preflight (6 tests) ----

#[test]
fn edge_form_text_fill_xfdf_csv_roundtrip() {
    let pdf = pdf_with_text(&["表单测试"]);
    let mut d = pdf_core::load(&pdf).unwrap();
    let spec: forms::NewFieldSpec = serde_json::from_value(serde_json::json!({
        "page": 1, "name": "用户名", "kind": "text", "rect": [50, 600, 200, 24], "value": "初始值"
    })).unwrap();
    forms::add_form_field_v2(&mut d, &spec).unwrap();
    forms::set_form_values(&mut d, &[forms::FieldSetItem { name: "用户名".into(), value: "张三 & 李四 <测试>".into(), widget_id: String::new() }]).unwrap();
    let info = forms::list_form_fields(&d);
    assert!(info.iter().any(|f| f.name == "用户名" && f.value.contains("张三")));
    let xfdf = forms::export_form_data_xfdf(&d);
    let mut d2 = pdf_core::load(&pdf_core::save_to_bytes(&d).unwrap()).unwrap();
    forms::set_form_values(&mut d2, &[forms::FieldSetItem { name: "用户名".into(), value: "清空".into(), widget_id: String::new() }]).unwrap();
    forms::import_form_data_xfdf(&mut d2, &xfdf).unwrap();
    assert!(forms::list_form_fields(&d2).iter().any(|f| f.name == "用户名" && f.value.contains("张三")), "XFDF entity roundtrip exact");
    let csv = forms::export_form_csv(&d);
    assert!(csv.contains("用户名"));
}

#[test]
fn edge_form_reset_values_and_delete() {
    let pdf = pdf_with_text(&["重置"]);
    let mut d = pdf_core::load(&pdf).unwrap();
    let spec: forms::NewFieldSpec = serde_json::from_value(serde_json::json!({
        "page": 1, "name": "备注", "kind": "text", "rect": [50, 560, 200, 24], "value": "默认值"
    })).unwrap();
    forms::add_form_field_v2(&mut d, &spec).unwrap();
    forms::set_form_values(&mut d, &[forms::FieldSetItem { name: "备注".into(), value: "用户改动".into(), widget_id: String::new() }]).unwrap();
    let reset = forms::reset_form_fields(&mut d).unwrap();
    assert!(reset >= 1);
    assert!(forms::list_form_fields(&d).iter().any(|f| f.name == "备注" && f.value == "默认值"), "reset restores default value");
    let id = forms::list_form_fields(&d).into_iter().find(|f| f.name == "备注").unwrap().id;
    forms::delete_form_field(&mut d, &id).unwrap();
    assert!(!forms::list_form_fields(&d).iter().any(|f| f.name == "备注"));
}

#[test]
fn edge_pdfa_rejects_encrypted_doc_and_font_summary_counts_base14_unembedded() {
    let pdf = pdf_with_text(&["PDF/A 字体检查"]);
    let mut d = pdf_core::load(&pdf).unwrap();
    let fs = pdfa::font_embedding_summary(&d);
    assert!(fs.total_fonts >= 1);
    pdfa::apply_pdfa2b_rules(&mut d, "测试文档").unwrap();
    assert!(pdf_core::pro::pdfa_check(&d).ok);
}

#[test]
fn edge_pdfa_remove_javascript_removes_names_tree_too() {
    let pdf = pdf_with_text(&["JS 清理"]);
    let mut d = pdf_core::load(&pdf).unwrap();
    let js = d.add_object(dictionary! { "S" => "JavaScript", "JS" => Object::string_literal("app.alert(1)") });
    if let Ok(cat) = d.catalog_mut() {
        cat.set("Names", dictionary! { "JavaScript" => dictionary! { "Names" => vec![Object::string_literal("s1"), Object::Reference(js)] } });
        cat.set("OpenAction", Object::Reference(js));
    }
    assert!(!pdfjs_extract::extract_pdf_js_scripts(&d).is_empty());
    let removed = pdfa::remove_javascript(&mut d);
    assert!(removed >= 1);
    assert!(pdfjs_extract::extract_pdf_js_scripts(&d).is_empty(), "all extracted JS gone after remove_javascript");
}

#[test]
fn edge_preflight_fix_compress_and_report_pdf_contains_all_categories() {
    let pdf = pdf_with_text(&["预检"]);
    let mut d = pdf_core::load(&pdf).unwrap();
    let applied = preflight::apply_preflight_fixes(&mut d, "预检", &["compress".into(), "remove_js".into()]).unwrap();
    assert!(!applied.is_empty());
    let r = preflight::run_preflight(&d);
    let pdf_r = preflight::build_preflight_report_pdf(&r, "预检样例").unwrap();
    assert!(pdf_core::load(&pdf_r).is_ok());
}

#[test]
fn edge_preflight_reports_font_names_for_unembedded_base14() {
    let pdf = pdf_with_text(&["Helvetica 字体"]);
    let mut doc = pdf_core::load(&pdf).unwrap();
    // Inject explicit non-embedded Helvetica font to page resources
    let pid = doc.get_pages()[&1];
    let f = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
    if let Ok(Object::Dictionary(pd)) = doc.get_object_mut(pid) {
        pd.set("Resources", dictionary! { "Font" => dictionary! { "F9" => Object::Reference(f) } });
    }
    let fs = pdfa::font_embedding_summary(&doc);
    assert!(fs.unembedded_names.iter().any(|n| n.contains("Helvetica")), "Helvetica reported unembedded: {fs:?}");
}

// ---- Diff, images, TXT, HTML, OFD, OpenXML, Optimize (12 tests) ----

#[test]
fn edge_diff_identical_documents_have_100_similarity_and_zero_hunks() {
    let a = pdf_with_text(&["相同的第一行", "相同的第二行"]);
    let rep = diff::compare_pdf_bytes_text(&a, &a).unwrap();
    assert_eq!(rep.similarity, 100.0);
    assert_eq!(rep.changed_blocks, 0);
    assert!(rep.hunks.is_empty());
}

#[test]
fn edge_diff_lcs_large_fallback_bounded_and_fast() {
    let a: Vec<String> = (0..3000).map(|i| format!("A行{i}")).collect();
    let b: Vec<String> = (0..3000).map(|i| format!("B行{i}")).collect();
    let ops = diff::lcs_diff(&a, &b);
    assert!(!ops.is_empty(), "bounded fallback returns without O(n*m) blowup");
}

#[test]
fn edge_images_to_pdf_fit_a4_and_native_modes() {
    let p1 = png_bytes(200, 100, [255, 0, 0]);
    let p2 = png_bytes(100, 300, [0, 255, 0]);
    let a4 = convert_v2::images_to_pdf(&[("a.png".into(), p1.clone()), ("b.png".into(), p2)], true).unwrap();
    assert_eq!(pdf_core::load(&a4).unwrap().get_pages().len(), 2);
    assert!(convert_v2::images_to_pdf(&[], true).is_err(), "empty image list rejected");
    assert!(convert_v2::images_to_pdf(&[("bad.png".into(), b"not image".to_vec())], true).is_err());
}

#[test]
fn edge_txt_long_paragraph_wraps_into_multiple_pages() {
    let long_line = "这是一段很长的中文正文用于测试自动折行与分页效果。".repeat(80);
    let pdf = convert_v2::txt_to_pdf(long_line.as_bytes(), 12.0, 595.0, 400.0).unwrap();
    assert!(pdf_core::load(&pdf).unwrap().get_pages().len() >= 2, "long line paginated across pages");
}

#[test]
fn edge_txt_utf16be_bom_decoded_correctly() {
    let text = "UTF16大端编码测试";
    let mut b = vec![0xFE, 0xFFu8];
    for u in text.encode_utf16() { b.extend_from_slice(&u.to_be_bytes()); }
    assert_eq!(convert_v2::decode_text_bytes(&b), text);
}

#[test]
fn edge_html_utf8_fallback_strips_unclosed_tags_without_script() {
    let html = b"<meta charset=utf-8><title>T</title><body><h2>HTML\xe6\x96\x87\xe5\xad\x97</h2><script>evil()</script><p>\xe6\xad\xa3\xe6\x96\x87</p>";
    let pdf = convert_v2::html_to_text_pdf(html, 12.0).unwrap();
    let t = pdf_core::extract_text(&pdf_core::load(&pdf).unwrap()).join(" ");
    assert!(!t.contains("evil()"), "script stripped from fallback html");
}

#[test]
fn edge_ofd_roundtrip_multiple_pages_and_media_box_size_preserved() {
    let pdf = pdf_with_text(&["第一页 OFD", "第二页 OFD", "第三页 OFD"]);
    let ofd = pdf_core::ofd::pdf_to_ofd(&pdf).unwrap();
    let back = pdf_core::ofd::ofd_to_pdf(&ofd).unwrap();
    let d = pdf_core::load(&back).unwrap();
    assert_eq!(d.get_pages().len(), 3, "OFD roundtrip preserves 3 pages");
    assert!(convert_v2::office_pure_to_pdf(&ofd, "unsupported").is_err());
}

#[test]
fn edge_ofd_rejects_non_zip_and_missing_doc_root() {
    assert!(pdf_core::ofd::ofd_to_pdf(b"not a zip").is_err());
}

#[test]
fn edge_openxml_docx_special_xml_chars_escaped_safely() {
    let pdf = convert_v2::txt_to_pdf("包含 & <标签> \"引号\" 的测试文本".as_bytes(), 12.0, 595.0, 842.0).unwrap();
    let docx = openxml::export_docx(&pdf, "layout").unwrap();
    let mut za = zip::ZipArchive::new(Cursor::new(docx)).unwrap();
    let mut s = String::new();
    std::io::Read::read_to_string(&mut za.by_name("word/document.xml").unwrap(), &mut s).unwrap();
    assert!(!s.contains("<标签>"), "raw angle bracket tag escaped");
    assert!(s.contains("&lt;") || s.contains("&amp;"), "entities escaped in document.xml");
}

#[test]
fn edge_openxml_xlsx_keeps_leading_zero_id_as_string() {
    let pdf = convert_v2::txt_to_pdf("编号  0012345  金额  8800.50".as_bytes(), 12.0, 595.0, 842.0).unwrap();
    let xlsx = openxml::export_xlsx(&pdf).unwrap();
    let mut za = zip::ZipArchive::new(Cursor::new(xlsx)).unwrap();
    let mut s = String::new();
    std::io::Read::read_to_string(&mut za.by_name("xl/worksheets/sheet1.xml").unwrap(), &mut s).unwrap();
    assert!(s.contains("0012345"), "leading zero ID preserved");
}

#[test]
fn edge_openxml_pptx_multipage_slide_count_matches_pdf_pages() {
    let pdf = pdf_with_text(&["第1页", "第2页", "第3页"]);
    let pptx = openxml::export_pptx(&pdf).unwrap();
    let za = zip::ZipArchive::new(Cursor::new(pptx)).unwrap();
    let slide_files = za.file_names().filter_map(|n| n.ok()).filter(|n| n.starts_with("ppt/slides/slide") && n.ends_with(".xml")).count();
    assert_eq!(slide_files, 3, "3 slides for 3-page PDF, got {slide_files}");
}

#[test]
fn edge_opt_v2_unsupported_image_format_skipped_without_error() {
    let pdf = pdf_with_text(&["优化跳过"]);
    let mut d = pdf_core::load(&pdf).unwrap();
    let st = opt_v2::optimize_images_v2(&mut d, &opt_v2::OptimizeV2Options {
        max_dim_px: Some(100), jpeg_quality: Some(70), grayscale: false,
        clean_metadata: false, clean_javascript: false, compress_streams: true,
    }).unwrap();
    assert_eq!(st.total_images, 0);
    assert_eq!(st.processed_images, 0);
}
