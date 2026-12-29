use pdfium_render::prelude::*;
use std::os::raw::{c_int, c_ulong, c_void};
use std::sync::{Mutex, OnceLock};

static SHARED_PDFIUM: OnceLock<Result<&'static Pdfium, String>> = OnceLock::new();
pub(crate) static PDFIUM_OP_LOCK: Mutex<()> = Mutex::new(());

/// PDFium C API numeric constants (from fpdfview.h, fpdf_annot.h, fpdf_text.h).
#[allow(dead_code)]
pub mod pc {
    pub const ERR_PASSWORD: u32 = 4;
    pub const ERR_SECURITY: u32 = 5;
    pub const REMOVE_SECURITY: u32 = 3;
    pub const ANNOT_RENDER_FLAG: u32 = 1;
    pub const PAGEOBJ_TEXT: u32 = 1;
    pub const PAGEOBJ_PATH: u32 = 2;
    pub const PAGEOBJ_IMAGE: u32 = 3;
    pub const PAGEOBJ_FORM: u32 = 5;
    pub const TEXT_RENDERMODE_INVISIBLE: i32 = 3;
    pub const ANNOT_TEXT: u32 = 1;
    pub const ANNOT_LINK: u32 = 2;
    pub const ANNOT_FREETEXT: u32 = 3;
    pub const ANNOT_LINE: u32 = 4;
    pub const ANNOT_SQUARE: u32 = 5;
    pub const ANNOT_CIRCLE: u32 = 6;
    pub const ANNOT_POLYGON: u32 = 7;
    pub const ANNOT_POLYLINE: u32 = 8;
    pub const ANNOT_HIGHLIGHT: u32 = 9;
    pub const ANNOT_UNDERLINE: u32 = 10;
    pub const ANNOT_SQUIGGLY: u32 = 11;
    pub const ANNOT_STRIKEOUT: u32 = 12;
    pub const ANNOT_STAMP: u32 = 13;
    pub const ANNOT_CARET: u32 = 14;
    pub const ANNOT_INK: u32 = 15;
    pub const ANNOT_POPUP: u32 = 16;
    pub const ANNOT_FILEATTACHMENT: u32 = 17;
    pub const ANNOT_WIDGET: u32 = 20;
    pub const ANNOT_REDACT: u32 = 28;
    pub const ANNOT_FLAG_PRINT: u32 = 4;
    pub const ANNOT_FLAG_READONLY: u32 = 64;
}

pub fn shared_pdfium() -> Result<&'static Pdfium, String> {
    match SHARED_PDFIUM.get_or_init(|| {
        let path = crate::pdfium_dll_path().ok_or_else(|| "缺少 pdfium.dll".to_string())?;
        Pdfium::bind_to_library(&path)
            .map(|b| Box::leak(Box::new(Pdfium::new(b))) as &'static Pdfium)
            .map_err(|e| e.to_string())
    }) {
        Ok(p) => Ok(*p),
        Err(e) => Err(e.clone()),
    }
}

#[repr(C)]
struct SaveCtx {
    fw: FPDF_FILEWRITE,
    buf: Vec<u8>,
}

unsafe extern "C" fn write_block_cb(p_this: *mut FPDF_FILEWRITE, data: *const c_void, size: c_ulong) -> c_int {
    if p_this.is_null() || data.is_null() {
        return 0;
    }
    let ctx = &mut *(p_this as *mut SaveCtx);
    let bytes = std::slice::from_raw_parts(data as *const u8, size as usize);
    ctx.buf.extend_from_slice(bytes);
    1
}

pub fn save_with_flags(b: &dyn PdfiumLibraryBindings, doc: FPDF_DOCUMENT, flags: u32) -> Result<Vec<u8>, String> {
    let mut ctx = SaveCtx {
        fw: FPDF_FILEWRITE { version: 1, WriteBlock: Some(write_block_cb) },
        buf: Vec::with_capacity(64 * 1024),
    };
    let ok = b.FPDF_SaveAsCopy(doc, &mut ctx.fw, flags);
    if !b.is_true(ok) {
        return Err(format!("PDFium 保存文档失败（错误码 {}）", b.FPDF_GetLastError()));
    }
    if ctx.buf.is_empty() {
        return Err("PDFium 保存结果为空".to_string());
    }
    Ok(ctx.buf)
}

pub struct RawDoc {
    pub b: &'static dyn PdfiumLibraryBindings,
    pub h: FPDF_DOCUMENT,
    _bytes: Vec<u8>,
}

impl RawDoc {
    pub fn open(b: &'static dyn PdfiumLibraryBindings, bytes: &[u8], password: Option<&str>) -> Result<Self, String> {
        let owned = bytes.to_vec();
        let h = b.FPDF_LoadMemDocument64(owned.as_slice(), password);
        if h.is_null() {
            let code = b.FPDF_GetLastError();
            let msg = if code == pc::ERR_PASSWORD || code == pc::ERR_SECURITY {
                "PDF 密码错误或需要密码才能打开"
            } else {
                "PDF 无法加载（文件损坏或格式不支持）"
            };
            return Err(format!("{msg}（PDFium 错误码 {code}）"));
        }
        Ok(Self { b, h, _bytes: owned })
    }
}

impl Drop for RawDoc {
    fn drop(&mut self) {
        self.b.FPDF_CloseDocument(self.h);
    }
}

pub fn unlock_pdf_bytes(bytes: &[u8], password: &str) -> Result<Vec<u8>, String> {
    let _lock = PDFIUM_OP_LOCK.lock().unwrap();
    let p = shared_pdfium()?;
    let b = p.bindings();
    let out = {
        let raw = RawDoc::open(b, bytes, Some(password))?;
        save_with_flags(b, raw.h, pc::REMOVE_SECURITY)?
    };
    let doc = pdf_core::load(&out).map_err(|e| format!("解密后文档校验失败: {e}"))?;
    if doc.is_encrypted() || doc.get_pages().is_empty() {
        return Err("密码解锁后文档校验未通过".to_string());
    }
    Ok(out)
}

pub fn remove_security_bytes(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if let Ok(doc) = pdf_core::load(bytes) {
        if !doc.is_encrypted() {
            return Ok(bytes.to_vec());
        }
    }
    let _lock = PDFIUM_OP_LOCK.lock().unwrap();
    let p = shared_pdfium()?;
    let b = p.bindings();
    for pw in [None, Some("")] {
        if let Ok(raw) = RawDoc::open(b, bytes, pw) {
            let out = save_with_flags(b, raw.h, pc::REMOVE_SECURITY)?;
            if let Ok(doc) = pdf_core::load(&out) {
                if !doc.is_encrypted() {
                    return Ok(out);
                }
            }
        }
    }
    Err("当前文档需要打开密码才能移除加密保护，请先输入密码解锁".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{content::Content, dictionary, Document, Stream};

    fn sample_pdf(page_count: usize, label: &str) -> Vec<u8> {
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let mut page_ids = Vec::new();
        for i in 0..page_count {
            let content = Content {
                operations: vec![
                    lopdf::content::Operation::new("BT", vec![]),
                    lopdf::content::Operation::new("Tf", vec!["F1".into(), 18.into()]),
                    lopdf::content::Operation::new("Td", vec![50.into(), 700.into()]),
                    lopdf::content::Operation::new("Tj", vec![lopdf::Object::string_literal(format!("{label} page {}", i + 1))]),
                    lopdf::content::Operation::new("ET", vec![]),
                ],
            };
            let stream_id = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
            let page_id = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
                "Contents" => stream_id,
            });
            page_ids.push(page_id);
        }
        for pid in &page_ids {
            let _ = pid;
        }
        let kids: Vec<lopdf::Object> = page_ids.iter().map(|id| (*id).into()).collect();
        doc.objects.insert(pages_id, lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => page_count as i64,
        }));
        let catalog = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog);
        pdf_core::save_to_bytes(&doc).unwrap()
    }

    fn encrypted_sample(password: &str) -> Vec<u8> {
        let mut doc = pdf_core::load(&sample_pdf(2, "SecretLabel")).unwrap();
        pdf_core::encrypt(
            &mut doc,
            &pdf_core::EncryptOptions {
                user_password: password.to_string(),
                owner_password: "owner-sec".to_string(),
                ..Default::default()
            },
        )
        .unwrap();
        pdf_core::save_to_bytes(&doc).unwrap()
    }

    #[test]
    fn unlock_wrong_password_fails_and_right_password_succeeds() {
        if crate::pdfium_dll_path().is_none() {
            eprintln!("pdfium.dll not found, skipping");
            return;
        }
        let enc = encrypted_sample("pw123");
        assert!(pdf_core::load(&enc).unwrap().is_encrypted());
        assert!(unlock_pdf_bytes(&enc, "wrong-pw").is_err());
        let out = unlock_pdf_bytes(&enc, "pw123").expect("correct password must unlock");
        let doc = pdf_core::load(&out).unwrap();
        assert!(!doc.is_encrypted());
        assert_eq!(doc.get_pages().len(), 2);
        // Unlocked bytes must also open in PDFium without password.
        let _lock = PDFIUM_OP_LOCK.lock().unwrap();
        let p = shared_pdfium().unwrap();
        let raw = RawDoc::open(p.bindings(), &out, None).unwrap();
        assert!(b_page_count(p.bindings(), raw.h) == 2);
    }

    fn b_page_count(b: &dyn PdfiumLibraryBindings, doc: FPDF_DOCUMENT) -> i32 {
        b.FPDF_GetPageCount(doc)
    }

    #[test]
    fn save_with_flags_and_remove_security_roundtrip() {
        if crate::pdfium_dll_path().is_none() {
            return;
        }
        let plain = sample_pdf(3, "BridgeTest");
        {
            let _lock = PDFIUM_OP_LOCK.lock().unwrap();
            let p = shared_pdfium().unwrap();
            let out = {
                let raw = RawDoc::open(p.bindings(), &plain, None).unwrap();
                save_with_flags(p.bindings(), raw.h, 0).unwrap()
            };
            assert!(!out.is_empty());
            assert_eq!(pdf_core::load(&out).unwrap().get_pages().len(), 3);
        }

        let enc = encrypted_sample("topsecret");
        assert!(remove_security_bytes(&enc).is_err(), "user-password PDF must not decrypt with empty password");
        assert!(remove_security_bytes(&plain).is_ok());
    }
}

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct CharBox {
    pub ch: String,
    pub index: i32,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub size: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchHit {
    pub page: u32,
    /// [x, y, width, height] in PDF points (bottom-left origin).
    pub rect: [f32; 4],
}

pub struct RawPage {
    pub b: &'static dyn PdfiumLibraryBindings,
    pub h: FPDF_PAGE,
}

impl RawPage {
    pub fn open(b: &'static dyn PdfiumLibraryBindings, doc: FPDF_DOCUMENT, page_index0: i32) -> Result<Self, String> {
        let h = b.FPDF_LoadPage(doc, page_index0);
        if h.is_null() {
            return Err(format!("PDFium 加载页面 {} 失败", page_index0 + 1));
        }
        Ok(Self { b, h })
    }
}

impl Drop for RawPage {
    fn drop(&mut self) {
        self.b.FPDF_ClosePage(self.h);
    }
}

fn page_char_boxes_inner(b: &dyn PdfiumLibraryBindings, page_h: FPDF_PAGE) -> Result<Vec<CharBox>, String> {
    let tp_h = b.FPDFText_LoadPage(page_h);
    if tp_h.is_null() {
        return Err("PDFium 文本页不可用".to_string());
    }
    let count = b.FPDFText_CountChars(tp_h).max(0);
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let uni = b.FPDFText_GetUnicode(tp_h, i);
        if uni == 0 || (uni < 32 && uni != 0x20) {
            continue;
        }
        let Some(ch) = char::from_u32(uni) else { continue };
        let (mut l, mut r, mut bt, mut tp) = (0f64, 0f64, 0f64, 0f64);
        if !b.is_true(b.FPDFText_GetCharBox(tp_h, i, &mut l, &mut r, &mut bt, &mut tp)) {
            continue;
        }
        let size = b.FPDFText_GetFontSize(tp_h, i) as f32;
        out.push(CharBox {
            ch: ch.to_string(),
            index: i,
            x0: (l.min(r)) as f32,
            x1: (l.max(r)) as f32,
            y0: (bt.min(tp)) as f32,
            y1: (bt.max(tp)) as f32,
            size: size.abs(),
        });
    }
    b.FPDFText_ClosePage(tp_h);
    Ok(out)
}

pub fn page_char_boxes(bytes: &[u8], page_index0: u32) -> Result<Vec<CharBox>, String> {
    let _lock = PDFIUM_OP_LOCK.lock().unwrap();
    let p = shared_pdfium()?;
    let b = p.bindings();
    let raw = RawDoc::open(b, bytes, None)?;
    let pg = RawPage::open(b, raw.h, page_index0 as i32)?;
    page_char_boxes_inner(b, pg.h)
}

fn search_page_inner(
    b: &dyn PdfiumLibraryBindings,
    page_h: FPDF_PAGE,
    page_num1: u32,
    query: &str,
    case_sensitive: bool,
    whole_word: bool,
) -> Vec<SearchHit> {
    let tp_h = b.FPDFText_LoadPage(page_h);
    if tp_h.is_null() {
        return Vec::new();
    }
    // Empirically verified on bundled pdfium.dll: bit 0 set => case-sensitive, clear => case-insensitive.
    let mut flags: u32 = 0;
    if case_sensitive {
        flags |= 1;
    }
    if whole_word {
        flags |= 2;
    }
    let sch = b.FPDFText_FindStart_str(tp_h, query, flags as _, 0);
    if sch.is_null() {
        b.FPDFText_ClosePage(tp_h);
        return Vec::new();
    }
    let mut hits = Vec::new();
    let mut guard_iters = 0;
    while b.is_true(b.FPDFText_FindNext(sch)) {
        guard_iters += 1;
        if guard_iters > 50_000 {
            break;
        }
        let start = b.FPDFText_GetSchResultIndex(sch);
        let cnt = b.FPDFText_GetSchCount(sch);
        if cnt <= 0 {
            continue;
        }
        let nrects = b.FPDFText_CountRects(tp_h, start, cnt);
        if nrects <= 0 {
            continue;
        }
        for ridx in 0..nrects {
            let (mut l, mut t, mut r, mut bt) = (0f64, 0f64, 0f64, 0f64);
            if !b.is_true(b.FPDFText_GetRect(tp_h, ridx, &mut l, &mut t, &mut r, &mut bt)) {
                continue;
            }
            let x0 = l.min(r) as f32;
            let x1 = l.max(r) as f32;
            let y0 = bt.min(t) as f32;
            let y1 = bt.max(t) as f32;
            if x1 > x0 && y1 > y0 {
                hits.push(SearchHit { page: page_num1, rect: [x0, y0, x1 - x0, y1 - y0] });
            }
        }
    }
    b.FPDFText_FindClose(sch);
    b.FPDFText_ClosePage(tp_h);
    hits
}

pub fn search_all_pages(bytes: &[u8], query: &str, case_sensitive: bool, whole_word: bool) -> Result<Vec<SearchHit>, String> {
    if query.trim().is_empty() {
        return Ok(Vec::new());
    }
    let _lock = PDFIUM_OP_LOCK.lock().unwrap();
    let p = shared_pdfium()?;
    let b = p.bindings();
    let raw = RawDoc::open(b, bytes, None)?;
    let n = b.FPDF_GetPageCount(raw.h).max(0);
    let mut all = Vec::new();
    for idx in 0..n {
        let pg = RawPage::open(b, raw.h, idx)?;
        all.extend(search_page_inner(b, pg.h, (idx as u32) + 1, query, case_sensitive, whole_word));
    }
    Ok(all)
}

#[cfg(test)]
mod m2_geom_tests {
    use super::*;
    use pdf_core::font_embed::{self, TextRunSpec};
    use lopdf::{dictionary, Object, Stream};

    fn make_cjk_pdf(line_text: &str) -> Vec<u8> {
        let mut doc = lopdf::Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let cid = doc.add_object(Stream::new(dictionary! {}, b"".to_vec()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![Object::from(0), Object::from(0), Object::from(612), Object::from(792)],
            "Resources" => dictionary! {},
            "Contents" => Object::Reference(cid),
        });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => vec![Object::from(pid)], "Count" => 1,
        }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        let chars = font_embed::collect_chars(&[line_text, "前半段后半段"]);
        let ef = font_embed::embed_cjk_font(&mut doc, &chars, None).unwrap();
        let r = TextRunSpec::plain(line_text, 60.0, 700.0, 24.0, 0.0);
        font_embed::append_text_runs(&mut doc, pid, &ef, &[r]).unwrap();
        pdf_core::save_to_bytes(&doc).unwrap()
    }

    #[test]
    fn pdfium_reads_embedded_cjk_exact_and_char_boxes_valid() {
        if crate::pdfium_dll_path().is_none() {
            return;
        }
        let pdf = make_cjk_pdf("中文排版测试 ABC 123，。");
        let boxes = page_char_boxes(&pdf, 0).expect("char geometry must work");
        let joined: String = boxes.iter().map(|b| b.ch.as_str()).collect::<String>().replace(' ', "");
        assert_eq!(joined, "中文排版测试ABC123，。");
        assert!(!joined.contains('?'));
        for b in &boxes {
            assert!(b.x1 > b.x0 && b.y1 > b.y0, "positive box: {:?}", b);
        }
        let hits = search_all_pages(&pdf, "排版测试", false, false).unwrap();
        assert!(!hits.is_empty(), "search phrase must hit");
        assert!(hits.iter().all(|h| h.page == 1 && h.rect[2] > 10.0 && h.rect[3] > 5.0));
        assert!(search_all_pages(&pdf, "排版测试", true, false).is_ok());
    }

    #[test]
    fn pdfium_search_is_case_sensitive_when_requested() {
        if crate::pdfium_dll_path().is_none() {
            return;
        }
        let pdf = make_cjk_pdf("Hello World");
        assert!(!search_all_pages(&pdf, "hello world", false, false).unwrap().is_empty());
        assert!(search_all_pages(&pdf, "hello world", true, false).unwrap().is_empty());
        assert!(!search_all_pages(&pdf, "Hello World", true, false).unwrap().is_empty());
    }
}


/// Flatten all annotations and form appearances into page content streams via PDFium.
pub fn flatten_pdfium_annots(bytes: &[u8]) -> Result<(Vec<u8>, usize), String> {
    let _lock = PDFIUM_OP_LOCK.lock().unwrap();
    let p = shared_pdfium()?;
    let b = p.bindings();
    let out = {
        let raw = RawDoc::open(b, bytes, None)?;
        let n = b.FPDF_GetPageCount(raw.h).max(0);
        let mut done_pages = 0usize;
        for idx in 0..n {
            let pg = RawPage::open(b, raw.h, idx)?;
            let res = b.FPDFPage_Flatten(pg.h, 0);
            if res == 1 || res == 2 {
                done_pages += 1;
            }
            // RawPage drop closes page handle.
        }
        let saved = save_with_flags(b, raw.h, 0)?;
        (saved, done_pages)
    };
    Ok(out)
}

#[cfg(test)]
mod m3_flatten_tests {
    use super::*;
    use pdf_core::annot_v2::{self, NewAnnotSpec};
    use lopdf::{dictionary, Object, Stream};

    #[test]
    fn flatten_removes_annots_and_bakes_appearance_into_page() {
        if crate::pdfium_dll_path().is_none() {
            return;
        }
        let mut doc = lopdf::Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let cid = doc.add_object(Stream::new(dictionary! {}, b"".to_vec()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![Object::from(0), Object::from(0), Object::from(595), Object::from(842)],
            "Resources" => dictionary! {},
            "Contents" => Object::Reference(cid),
        });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => vec![Object::from(pid)], "Count" => 1,
        }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        annot_v2::add_pdf_annot(&mut doc, &NewAnnotSpec {
            page: 1, kind: "rect".into(), rect: [50.0, 500.0, 120.0, 60.0], color: [0.1, 0.3, 0.85], line_width: 4.0,
            ..Default::default()
        }).unwrap();
        let raw_pdf = pdf_core::save_to_bytes(&doc).unwrap();
        assert_eq!(annot_v2::list_pdf_annots(&pdf_core::load(&raw_pdf).unwrap()).len(), 1);
        let (flat_bytes, pages) = flatten_pdfium_annots(&raw_pdf).expect("flatten must succeed");
        assert_eq!(pages, 1);
        let flat_doc = pdf_core::load(&flat_bytes).unwrap();
        assert_eq!(annot_v2::list_pdf_annots(&flat_doc).len(), 0, "annotations must be flattened away from /Annots");
        let content = String::from_utf8_lossy(&flat_doc.get_page_content(pid)).into_owned();
        assert!(!content.trim().is_empty(), "page content stream has flattened drawing ops");
    }
}
