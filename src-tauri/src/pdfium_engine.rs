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
