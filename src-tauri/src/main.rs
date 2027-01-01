// PDF Studio — Tauri backend.
//
// The document state is stored as raw PDF bytes per open document. Every
// editing command (re)loads those bytes through the Rust `pdf-core` engine,
// applies the structural change, and returns the re-serialized document
// (base64) so the webview can re-render it with pdf.js. This keeps the Rust
// core as the single source of truth while avoiding holding non-Send objects
// across threads.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cli_batch;
mod hotfolder;
mod doc_state;
mod pdfium_engine;
mod compare_vis;
mod ocr_runtime;
mod convert_offline;
mod action_wizard;
mod cng_sign;
mod js_sandbox;
mod obj_edit;
mod pdf_assoc;
mod latex_tools;

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use pdf_core::annotate::Annotation;
use pdf_core::{EncryptOptions, PdfInfo};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use pdfium_render::prelude::*;
use tauri::State;
use tauri::{Emitter, Manager};

struct AppState {
    docs: Mutex<HashMap<u64, doc_state::DocEntry>>,
    counter: AtomicU64,
}

fn estr<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

#[derive(Serialize, Clone)]
struct OpenResult {
    doc_id: u64,
    info: PdfInfo,
    base64: String,
    #[serde(default)]
    source_encrypted: bool,
    #[serde(default)]
    unlocked: bool,
}

fn encode(bytes: &[u8]) -> String {
    B64.encode(bytes)
}

fn open_bytes_result(doc_id: u64, bytes: Vec<u8>, password: Option<&str>) -> Result<(OpenResult, doc_state::DocEntry), String> {
    let is_enc = pdf_core::load(&bytes).map_err(estr)?.is_encrypted();
    let (work_bytes, unlocked) = if is_enc {
        match password.filter(|p| !p.is_empty()) {
            Some(pw) => (pdfium_engine::unlock_pdf_bytes(&bytes, pw)?, true),
            None => (bytes.clone(), false),
        }
    } else {
        (bytes, true)
    };
    let doc = pdf_core::load(&work_bytes).map_err(estr)?;
    let info = pdf_core::info(&doc);
    let base64 = encode(&work_bytes);
    let entry = doc_state::DocEntry::new(work_bytes, is_enc);
    Ok((OpenResult { doc_id, info, base64, source_encrypted: is_enc, unlocked }, entry))
}

#[tauri::command]
fn open_document(state: State<AppState>, path: String, password: Option<String>) -> Result<OpenResult, String> {
    let bytes = std::fs::read(&path).map_err(estr)?;
    let id = state.counter.fetch_add(1, Ordering::SeqCst) + 1;
    let (res, entry) = open_bytes_result(id, bytes, password.as_deref())?;
    state.docs.lock().unwrap().insert(id, entry);
    Ok(res)
}

#[tauri::command]
fn unlock_document(state: State<AppState>, doc_id: u64, password: String) -> Result<OpenResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let was_enc = pdf_core::load(&raw).map(|d| d.is_encrypted()).unwrap_or(false);
    let out = pdfium_engine::unlock_pdf_bytes(&raw, &password)?;
    let doc = pdf_core::load(&out).map_err(estr)?;
    let info = pdf_core::info(&doc);
    let mut docs = state.docs.lock().unwrap();
    let entry = docs.get_mut(&doc_id).ok_or_else(|| "document not found".to_string())?;
    let source_enc = entry.original_encrypted || was_enc;
    entry.reset_decrypted(out.clone());
    Ok(OpenResult {
        doc_id,
        info,
        base64: encode(&out),
        source_encrypted: source_enc,
        unlocked: true,
    })
}

#[tauri::command]
fn remove_password(state: State<AppState>, doc_id: u64) -> Result<String, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let out = pdfium_engine::remove_security_bytes(&raw)?;
    let mut docs = state.docs.lock().unwrap();
    doc_state::commit_map_bytes(&mut docs, doc_id, out.clone())?;
    Ok(encode(&out))
}

#[tauri::command]
fn undo_document(state: State<AppState>, doc_id: u64) -> Result<String, String> {
    let mut docs = state.docs.lock().unwrap();
    let entry = docs.get_mut(&doc_id).ok_or_else(|| "document not found".to_string())?;
    entry.undo().ok_or_else(|| "没有可撤销的文档修改".to_string())?;
    Ok(encode(&entry.bytes))
}

#[tauri::command]
fn redo_document(state: State<AppState>, doc_id: u64) -> Result<String, String> {
    let mut docs = state.docs.lock().unwrap();
    let entry = docs.get_mut(&doc_id).ok_or_else(|| "document not found".to_string())?;
    entry.redo().ok_or_else(|| "没有可重做的文档修改".to_string())?;
    Ok(encode(&entry.bytes))
}

#[derive(Serialize)]
struct DocStateInfo {
    rev: u64,
    dirty: bool,
    undo_len: usize,
    redo_len: usize,
    encrypted: bool,
    page_count: usize,
    original_encrypted: bool,
}

#[tauri::command]
fn get_document_state(state: State<AppState>, doc_id: u64) -> Result<DocStateInfo, String> {
    let docs = state.docs.lock().unwrap();
    let entry = docs.get(&doc_id).ok_or_else(|| "document not found".to_string())?;
    let (encrypted, page_count) = pdf_core::load(&entry.bytes)
        .map(|d| (d.is_encrypted(), d.get_pages().len()))
        .unwrap_or((false, 0));
    Ok(DocStateInfo {
        rev: entry.rev,
        dirty: entry.dirty,
        undo_len: entry.undo.len(),
        redo_len: entry.redo.len(),
        encrypted,
        page_count,
        original_encrypted: entry.original_encrypted,
    })
}

/// Load -> apply -> re-serialize -> store -> return base64.
fn mutate<F>(state: &State<AppState>, doc_id: u64, f: F) -> Result<String, String>
where
    F: FnOnce(&mut pdf_core::Document) -> pdf_core::Result<()>,
{
    let bytes = doc_bytes(state, doc_id)?;
    let mut doc = pdf_core::load(&bytes).map_err(estr)?;
    f(&mut doc).map_err(estr)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    let mut docs = state.docs.lock().unwrap();
    doc_state::commit_map_bytes(&mut docs, doc_id, out.clone())?;
    Ok(encode(&out))
}

#[tauri::command]
fn rotate_pages(
    state: State<AppState>,
    doc_id: u64,
    pages: Vec<u32>,
    delta: i64,
) -> Result<String, String> {
    mutate(&state, doc_id, |d| pdf_core::rotate_pages(d, &pages, delta))
}

#[tauri::command]
fn delete_pages(state: State<AppState>, doc_id: u64, pages: Vec<u32>) -> Result<String, String> {
    mutate(&state, doc_id, |d| pdf_core::delete_pages(d, &pages))
}

#[tauri::command]
fn reorder_pages(state: State<AppState>, doc_id: u64, order: Vec<u32>) -> Result<String, String> {
    mutate(&state, doc_id, |d| pdf_core::reorder_pages(d, &order))
}

#[tauri::command]
fn merge_document(
    state: State<AppState>,
    doc_id: u64,
    other_path: String,
) -> Result<String, String> {
    let other_bytes = std::fs::read(&other_path).map_err(estr)?;
    let other = pdf_core::load(&other_bytes).map_err(estr)?;
    let bytes = doc_bytes(&state, doc_id)?;
    let base = pdf_core::load(&bytes).map_err(estr)?;
    let merged = pdf_core::merge(vec![base, other]).map_err(estr)?;
    let out = pdf_core::save_to_bytes(&merged).map_err(estr)?;
    let mut docs = state.docs.lock().unwrap();
    doc_state::commit_map_bytes(&mut docs, doc_id, out.clone())?;
    Ok(encode(&out))
}

#[tauri::command]
fn extract_pages_to(
    state: State<AppState>,
    doc_id: u64,
    keep: Vec<u32>,
    save_path: String,
) -> Result<(), String> {
    let docs = state.docs.lock().unwrap();
    let bytes = doc_state::map_bytes(&docs, doc_id)?;
    let doc = pdf_core::load(&bytes).map_err(estr)?;
    let out_doc = pdf_core::extract_pages(&doc, &keep).map_err(estr)?;
    let out = pdf_core::save_to_bytes(&out_doc).map_err(estr)?;
    std::fs::write(&save_path, out).map_err(estr)?;
    Ok(())
}

#[tauri::command]
fn save_document(
    state: State<AppState>,
    doc_id: u64,
    path: String,
    annots: Vec<Annotation>,
) -> Result<(), String> {
    let docs = state.docs.lock().unwrap();
    let bytes = doc_state::map_bytes(&docs, doc_id)?;
    let mut doc = pdf_core::load(&bytes).map_err(estr)?;
    if !annots.is_empty() {
        pdf_core::annotate::apply_annotations(&mut doc, &annots).map_err(estr)?;
    }
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    std::fs::write(&path, out).map_err(estr)?;
    Ok(())
}

#[tauri::command]
fn get_text(state: State<AppState>, doc_id: u64) -> Result<Vec<String>, String> {
    let docs = state.docs.lock().unwrap();
    let bytes = doc_state::map_bytes(&docs, doc_id)?;
    let doc = pdf_core::load(&bytes).map_err(estr)?;
    Ok(pdf_core::extract_text(&doc))
}

#[tauri::command]
fn set_metadata(
    state: State<AppState>,
    doc_id: u64,
    title: String,
    author: String,
    subject: String,
    keywords: String,
) -> Result<String, String> {
    mutate(&state, doc_id, |d| {
        pdf_core::set_metadata(d, &title, &author, &subject, &keywords)
    })
}

#[tauri::command]
fn watermark(state: State<AppState>, doc_id: u64, text: String, opacity: f32, font_size: f32, gray: f32) -> Result<String, String> {
    mutate(&state, doc_id, |d| pdf_core::pro::watermark(d, &text, opacity, font_size, gray))
}

#[tauri::command]
fn crop_pages(state: State<AppState>, doc_id: u64, pages: Vec<u32>, left: f32, bottom: f32, right: f32, top: f32) -> Result<String, String> {
    mutate(&state, doc_id, |d| pdf_core::pro::crop_pages(d, &pages, left, bottom, right, top))
}

#[tauri::command]
fn optimize(state: State<AppState>, doc_id: u64) -> Result<String, String> {
    mutate(&state, doc_id, |d| pdf_core::pro::optimize(d))
}

#[tauri::command]
fn redact(state: State<AppState>, doc_id: u64, page: u32, rects: Vec<[f32; 4]>) -> Result<String, String> {
    mutate(&state, doc_id, |d| pdf_core::pro::redact(d, page, &rects))
}

#[tauri::command]
fn redact_content(state: State<AppState>, doc_id: u64, page: u32, rects: Vec<[f32; 4]>) -> Result<String, String> {
    mutate(&state, doc_id, |d| pdf_core::pro::redact_content(d, page, &rects).map(|_| ()))
}

#[tauri::command]
fn set_metadata_xmp(state: State<AppState>, doc_id: u64, title: String, author: String, subject: String, keywords: String) -> Result<String, String> {
    mutate(&state, doc_id, |d| pdf_core::pro::set_xmp(d, &title, &author, &subject, &keywords))
}

#[tauri::command]
fn add_outline(state: State<AppState>, doc_id: u64, items: Vec<(String, u32)>) -> Result<String, String> {
    mutate(&state, doc_id, |d| pdf_core::pro::add_outline(d, &items))
}

#[tauri::command]
fn fill_form(state: State<AppState>, doc_id: u64, values: HashMap<String, String>) -> Result<String, String> {
    mutate(&state, doc_id, |d| pdf_core::pro::fill_form(d, &values).map(|_| ()))
}

#[tauri::command]
fn insert_document(state: State<AppState>, doc_id: u64, other_path: String, position: usize) -> Result<String, String> {
    let ob = std::fs::read(&other_path).map_err(estr)?;
    let other = pdf_core::load(&ob).map_err(estr)?;
    let bytes = doc_bytes(&state, doc_id)?;
    let base = pdf_core::load(&bytes).map_err(estr)?;
    let merged = pdf_core::pro::insert_pages(base, other, position).map_err(estr)?;
    let out = pdf_core::save_to_bytes(&merged).map_err(estr)?;
    let mut docs = state.docs.lock().unwrap();
    doc_state::commit_map_bytes(&mut docs, doc_id, out.clone())?;
    Ok(encode(&out))
}

#[tauri::command]
fn split_to(state: State<AppState>, doc_id: u64, ranges: Vec<(u32, u32)>, dir: String, prefix: String) -> Result<Vec<String>, String> {
    let docs = state.docs.lock().unwrap();
    let bytes = doc_state::map_bytes(&docs, doc_id)?;
    let doc = pdf_core::load(&bytes).map_err(estr)?;
    let parts = pdf_core::pro::split(&doc, &ranges).map_err(estr)?;
    let base = if prefix.is_empty() { "split".to_string() } else { prefix };
    let mut paths = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        let p = std::path::Path::new(&dir).join(format!("{base}-{}.pdf", i + 1));
        std::fs::write(&p, part).map_err(estr)?;
        paths.push(p.to_string_lossy().to_string());
    }
    Ok(paths)
}

#[derive(Deserialize, Clone)]
struct MetaIn {
    #[serde(default)]
    title: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    subject: String,
    #[serde(default)]
    keywords: String,
}

#[derive(Deserialize, Clone)]
struct SaveOpts {
    path: String,
    #[serde(default)]
    annots: Vec<Annotation>,
    #[serde(default)]
    flatten: bool,
    #[serde(default)]
    encrypt: Option<EncryptOptions>,
    #[serde(default)]
    meta: Option<MetaIn>,
    #[serde(default, alias = "allowSignedRewrite")]
    allow_signed_rewrite: Option<bool>,
}

fn build_save_output(bytes: &[u8], opts: &SaveOpts) -> Result<Vec<u8>, String> {
    // Protect embedded PAdES signatures from silent non-incremental full rewrite.
    let has_sigs = !pdf_core::pades::verify_pades_signatures(bytes).is_empty();
    if has_sigs {
        let unchanged = opts.annots.is_empty() && opts.meta.is_none() && opts.encrypt.is_none();
        if unchanged && opts.allow_signed_rewrite != Some(true) {
            return Ok(bytes.to_vec()); // verbatim signed bytes -> signature remains 100% valid
        }
        if !unchanged && opts.allow_signed_rewrite != Some(true) {
            return Err("已保护数字签名：当前文档含有嵌入式 PAdES 数字签名，带修改覆盖保存会使原签名摘要失效。请使用另存为副本，或确认允许签名失效后重签。".into());
        }
    }
    let mut doc = pdf_core::load(bytes).map_err(estr)?;
    if !opts.annots.is_empty() {
        if opts.flatten {
            pdf_core::annotate::apply_annotations(&mut doc, &opts.annots).map_err(estr)?;
        } else {
            pdf_core::annotate::apply_as_annots(&mut doc, &opts.annots).map_err(estr)?;
        }
    }
    if let Some(m) = &opts.meta {
        pdf_core::pro::set_xmp(&mut doc, &m.title, &m.author, &m.subject, &m.keywords).map_err(estr)?;
    }
    if let Some(enc) = &opts.encrypt {
        pdf_core::encrypt(&mut doc, enc).map_err(estr)?;
    }
    pdf_core::save_to_bytes(&doc).map_err(estr)
}

#[tauri::command]
fn save_document_ex(state: State<AppState>, doc_id: u64, opts: SaveOpts) -> Result<(), String> {
    let entry_bytes = doc_bytes(&state, doc_id)?;
    let out = build_save_output(&entry_bytes, &opts)?;
    std::fs::write(&opts.path, out).map_err(estr)?;
    let mut docs = state.docs.lock().unwrap();
    if let Some(entry) = docs.get_mut(&doc_id) {
        if let Some(m) = &opts.meta {
            let mut work = pdf_core::load(&entry.bytes).map_err(estr)?;
            pdf_core::pro::set_xmp(&mut work, &m.title, &m.author, &m.subject, &m.keywords).map_err(estr)?;
            let nb = pdf_core::save_to_bytes(&work).map_err(estr)?;
            entry.commit(nb);
        }
        entry.mark_saved();
    }
    Ok(())
}

#[tauri::command]
fn read_file_base64(path: String) -> Result<String, String> {
    let b = std::fs::read(&path).map_err(estr)?;
    Ok(encode(&b))
}

#[tauri::command]
fn prep_pdfa(state: State<AppState>, doc_id: u64, title: String) -> Result<String, String> {
    mutate(&state, doc_id, |d| pdf_core::pro::prep_pdfa(d, &title))
}

#[tauri::command]
fn add_image_stamp(state: State<AppState>, doc_id: u64, page: u32, image_base64: String, x: f32, y: f32, w: f32, h: f32) -> Result<String, String> {
    let bytes = B64.decode(image_base64.as_bytes()).map_err(estr)?;
    mutate(&state, doc_id, move |d| pdf_core::pro::add_image_stamp(d, page, bytes, [x, y, w, h]))
}

#[tauri::command]
fn sign_document(state: State<AppState>, doc_id: u64, sig_path: String, signer: String) -> Result<pdf_core::sign::SignatureInfo, String> {
    let docs = state.docs.lock().unwrap();
    let bytes = doc_state::map_bytes(&docs, doc_id)?;
    let (blob, info) = pdf_core::sign_bytes(&bytes, &signer).map_err(estr)?;
    std::fs::write(&sig_path, blob).map_err(estr)?;
    Ok(info)
}

#[tauri::command]
fn verify_document(state: State<AppState>, doc_id: u64, sig_path: String) -> Result<pdf_core::sign::SignatureInfo, String> {
    let docs = state.docs.lock().unwrap();
    let bytes = doc_state::map_bytes(&docs, doc_id)?;
    let blob = std::fs::read(&sig_path).map_err(estr)?;
    pdf_core::verify_bytes(&bytes, &blob).map_err(estr)
}

fn push_unique_dir(dirs: &mut Vec<PathBuf>, dir: PathBuf) {
    if !dirs.contains(&dir) {
        dirs.push(dir);
    }
}

/// Candidate tessdata directories, ordered by priority.
fn candidate_tessdata_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        push_unique_dir(&mut dirs, PathBuf::from(local).join("PDFStudio").join("tessdata"));
    }
    if let Some(prefix) = std::env::var_os("TESSDATA_PREFIX").map(PathBuf::from) {
        push_unique_dir(&mut dirs, prefix.clone());
        push_unique_dir(&mut dirs, prefix.join("tessdata"));
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for bin in std::env::split_paths(&path_var) {
            if bin.join("tesseract.exe").is_file() || bin.join("tesseract").is_file() {
                push_unique_dir(&mut dirs, bin.join("tessdata"));
                if let Some(parent) = bin.parent() {
                    push_unique_dir(&mut dirs, parent.join("tessdata"));
                    push_unique_dir(&mut dirs, parent.join("share").join("tessdata"));
                }
            }
        }
    }
    for key in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Ok(v) = std::env::var(key) {
            push_unique_dir(&mut dirs, PathBuf::from(v).join("Tesseract-OCR").join("tessdata"));
        }
    }
    dirs
}

/// First candidate directory containing both chi_sim and eng traineddata.
fn find_chinese_tessdata_in(dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter()
        .find(|d| d.join("chi_sim.traineddata").is_file() && d.join("eng.traineddata").is_file())
        .cloned()
}

/// Ordered `(lang, tessdata_dir)` attempts. Chinese primary (`chi_sim+eng`) is tried
/// first when a pack is found, then default-path lookup, then plain English fallback.
fn ocr_attempts(chinese_td: Option<&Path>) -> Vec<(String, Option<PathBuf>)> {
    let mut attempts: Vec<(String, Option<PathBuf>)> = Vec::new();
    if let Some(td) = chinese_td {
        attempts.push(("chi_sim+eng".to_string(), Some(td.to_path_buf())));
    }
    attempts.push(("chi_sim+eng".to_string(), None));
    attempts.push(("eng".to_string(), None));
    attempts
}

#[tauri::command]
fn ocr_page(state: State<AppState>, doc_id: u64, page: u32, png_base64: String, img_w: u32, img_h: u32) -> Result<String, String> {
    use std::process::Command;
    static OCR_SEQ: AtomicU64 = AtomicU64::new(0);
    let png = B64.decode(png_base64.as_bytes()).map_err(estr)?;
    // M8: Prefer self-contained bundled Tesseract with codec-free PGM grayscale input (zero external deps).
    if let Some(bdir) = ocr_runtime::bundled_ocr_dir() {
        if let Ok(bmp_bytes) = ocr_runtime::image_bytes_to_bmp(&png, 200) {
            let (pt_w, pt_h) = {
                let docs = state.docs.lock().unwrap();
                let bytes = doc_state::map_bytes(&docs, doc_id)?;
                let d = pdf_core::load(&bytes).map_err(estr)?;
                let info = pdf_core::info(&d);
                info.page_sizes.get((page - 1) as usize).copied().unwrap_or((612.0, 792.0))
            };
            let stem0 = format!("pdfstudio_bocr_{}_{}", std::process::id(), OCR_SEQ.fetch_add(1, Ordering::Relaxed));
            let bmp_path = std::env::temp_dir().join(format!("{stem0}.bmp"));
            let cfg_path = std::env::temp_dir().join(format!("{stem0}.cfg"));
            let out_path = std::env::temp_dir().join(format!("{stem0}.out"));
            if std::fs::write(&bmp_path, &bmp_bytes).is_ok() && std::fs::write(&cfg_path, "tessedit_create_tsv 1\n").is_ok() {
                let mut cmd = std::process::Command::new(bdir.join("tesseract.exe"));
                cmd.arg(&bmp_path).arg("stdout").arg("--tessdata-dir").arg(bdir.join("tessdata"))
                    .arg("--oem").arg("1").arg("-l").arg("chi_sim+eng").arg(&cfg_path)
                    .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).stdin(std::process::Stdio::null());
                #[cfg(target_os = "windows")]
                {
                    use std::os::windows::process::CommandExt;
                    cmd.creation_flags(0x08000000);
                }
                if let Ok(out) = cmd.output() {
                    if out.status.success() {
                        let tsv = String::from_utf8_lossy(&out.stdout);
                        let words = ocr_runtime::parse_tesseract_tsv_words(&tsv, pt_w, pt_h, img_w, img_h, 20.0);
                        let _ = std::fs::remove_file(&bmp_path);
                        let _ = std::fs::remove_file(&cfg_path);
                        return mutate(&state, doc_id, move |d| pdf_core::pro::add_ocr_text_layer(d, page, &words).map(|_| ()));
                    }
                }
                let _ = std::fs::remove_file(&bmp_path);
                let _ = std::fs::remove_file(&cfg_path);
                let _ = std::fs::remove_file(&out_path);
            }
        }
    }
    let seq = OCR_SEQ.fetch_add(1, Ordering::Relaxed);
    let stem = format!("pdfstudio_ocr_{}_{}", std::process::id(), seq);
    let img_path = std::env::temp_dir().join(format!("{stem}.png"));
    let cfg_path = std::env::temp_dir().join(format!("{stem}.cfg"));
    std::fs::write(&img_path, &png).map_err(estr)?;
    // Self-contained TSV output config (portable tesseract may lack tessdata/configs on PATH).
    if let Err(e) = std::fs::write(&cfg_path, "tessedit_create_tsv 1") {
        let _ = std::fs::remove_file(&img_path);
        return Err(e.to_string());
    }
    let chinese_td = find_chinese_tessdata_in(&candidate_tessdata_dirs());
    let mk = |lang: &str, td: Option<&Path>| {
        let mut c = Command::new("tesseract");
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x08000000);
        }
        c.arg(&img_path).arg("stdout");
        if let Some(d) = td {
            c.arg("--tessdata-dir").arg(d);
        }
        c.arg("-l").arg(lang).arg(&cfg_path);
        c
    };
    let mut last_output: Option<std::process::Output> = None;
    for (idx, (lang, td)) in ocr_attempts(chinese_td.as_deref()).into_iter().enumerate() {
        let out = match mk(&lang, td.as_deref()).output() {
            Ok(o) => o,
            Err(e) => {
                let _ = std::fs::remove_file(&img_path);
                let _ = std::fs::remove_file(&cfg_path);
                return Err(if idx == 0 {
                    format!("未找到 tesseract（请安装 Tesseract-OCR 并加入 PATH）: {e}")
                } else {
                    format!("tesseract 运行失败: {e}")
                });
            }
        };
        if out.status.success() {
            last_output = Some(out);
            break;
        }
        last_output = Some(out);
    }
    let _ = std::fs::remove_file(&img_path);
    let _ = std::fs::remove_file(&cfg_path);
    let output = last_output.ok_or_else(|| "tesseract 未执行".to_string())?;
    if !output.status.success() {
        return Err(format!("tesseract 执行失败: {}", String::from_utf8_lossy(&output.stderr)));
    }
    let tsv = String::from_utf8_lossy(&output.stdout);
    let (pt_w, pt_h) = {
        let docs = state.docs.lock().unwrap();
        let bytes = doc_state::map_bytes(&docs, doc_id)?;
        let doc = pdf_core::load(&bytes).map_err(estr)?;
        let info = pdf_core::info(&doc);
        info.page_sizes.get((page - 1) as usize).copied().unwrap_or((612.0, 792.0))
    };
    let sx = pt_w / img_w as f32;
    let sy = pt_h / img_h as f32;
    let mut words: Vec<(String, f32, f32, f32, f32)> = Vec::new();
    for line in tsv.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 12 || cols[0] != "5" {
            continue;
        }
        let text = cols[11].trim();
        if text.is_empty() {
            continue;
        }
        let left: f32 = cols[6].parse().unwrap_or(0.0);
        let top: f32 = cols[7].parse().unwrap_or(0.0);
        let w: f32 = cols[8].parse().unwrap_or(0.0);
        let h: f32 = cols[9].parse().unwrap_or(0.0);
        let x = left * sx;
        let y = pt_h - (top + h) * sy;
        words.push((text.to_string(), x, y, w * sx, h * sy));
    }
    mutate(&state, doc_id, move |d| pdf_core::pro::add_ocr_text_layer(d, page, &words).map(|_| ()))
}

#[tauri::command]
fn insert_blank_page(state: State<AppState>, doc_id: u64, position: u32, width: f32, height: f32) -> Result<String, String> {
    mutate(&state, doc_id, move |d| pdf_core::pro::add_blank_page(d, position, width, height))
}

#[tauri::command]
fn export_text(state: State<AppState>, doc_id: u64, path: String) -> Result<(), String> {
    let docs = state.docs.lock().unwrap();
    let bytes = doc_state::map_bytes(&docs, doc_id)?;
    let doc = pdf_core::load(&bytes).map_err(estr)?;
    let texts = pdf_core::extract_text(&doc);
    let joined = texts
        .iter()
        .enumerate()
        .map(|(i, t)| format!("===== 第 {} 页 =====\n{}", i + 1, t))
        .collect::<Vec<_>>()
        .join("\n\n");
    std::fs::write(&path, joined).map_err(estr)?;
    Ok(())
}

#[tauri::command]
fn add_attachment(state: State<AppState>, doc_id: u64, name: String, data_base64: String) -> Result<String, String> {
    let bytes = B64.decode(data_base64.as_bytes()).map_err(estr)?;
    mutate(&state, doc_id, move |d| pdf_core::pro::add_attachment(d, &name, bytes))
}

#[tauri::command]
fn add_form_field(state: State<AppState>, doc_id: u64, page: u32, name: String, kind: String, x: f32, y: f32, w: f32, h: f32, value: String) -> Result<String, String> {
    mutate(&state, doc_id, move |d| pdf_core::pro::add_form_field(d, page, &name, &kind, [x, y, w, h], &value))
}

#[tauri::command]
fn add_layer(state: State<AppState>, doc_id: u64, name: String, visible: bool) -> Result<String, String> {
    mutate(&state, doc_id, move |d| pdf_core::pro::add_layer(d, &name, visible))
}

#[tauri::command]
fn add_layer_text(state: State<AppState>, doc_id: u64, page: u32, text: String, name: String, font_size: f32, gray: f32) -> Result<String, String> {
    mutate(&state, doc_id, move |d| pdf_core::pro::add_layer_text(d, page, &text, &name, font_size, gray))
}

#[tauri::command]
fn batch_process(files: Vec<String>, op: String, out_dir: String, text: String, delta: i64) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for f in files {
        let bytes = std::fs::read(&f).map_err(estr)?;
        let mut doc = pdf_core::load(&bytes).map_err(estr)?;
        match op.as_str() {
            "optimize" => pdf_core::pro::optimize(&mut doc).map_err(estr)?,
            "watermark" => pdf_core::pro::watermark(&mut doc, &text, 0.15, 48.0, 0.5).map_err(estr)?,
            "encrypt" => {
                let opts = pdf_core::EncryptOptions { owner_password: text.clone(), user_password: text.clone(), ..Default::default() };
                pdf_core::encrypt(&mut doc, &opts).map_err(estr)?;
            }
            "rotate90" | "rotate180" => {
                let pages: Vec<u32> = doc.get_pages().keys().cloned().collect();
                let d2 = if op == "rotate180" { 180 } else { delta.max(90) };
                pdf_core::rotate_pages(&mut doc, &pages, d2).map_err(estr)?;
            }
            other => return Err(format!("未知操作: {other}")),
        }
        let out_bytes = pdf_core::save_to_bytes(&doc).map_err(estr)?;
        let name = std::path::Path::new(&f).file_stem().and_then(|s| s.to_str()).unwrap_or("out").to_string();
        let outp = std::path::Path::new(&out_dir).join(format!("{name}-{op}.pdf"));
        std::fs::write(&outp, &out_bytes).map_err(estr)?;
        out.push(outp.to_string_lossy().to_string());
    }
    Ok(out)
}

#[tauri::command]
fn enable_portfolio(state: State<AppState>, doc_id: u64, title: String) -> Result<String, String> {
    mutate(&state, doc_id, move |d| pdf_core::pro::enable_portfolio(d, &title))
}

#[tauri::command]
fn add_header_footer(state: State<AppState>, doc_id: u64, header: String, footer: String, page_numbers: bool) -> Result<String, String> {
    mutate(&state, doc_id, move |d| pdf_core::pro::add_header_footer(d, &header, &footer, page_numbers))
}

#[tauri::command]
fn edit_text(state: State<AppState>, doc_id: u64, page: u32, x: f32, y: f32, w: f32, h: f32, text: String, font_size: f32, gray: f32) -> Result<String, String> {
    mutate(&state, doc_id, move |d| pdf_core::pro::edit_text(d, page, [x, y, w, h], &text, font_size, gray))
}

#[tauri::command]
fn add_text_content(state: State<AppState>, doc_id: u64, page: u32, x: f32, y: f32, text: String, font_size: f32, gray: f32) -> Result<String, String> {
    mutate(&state, doc_id, move |d| pdf_core::pro::add_text_content(d, page, x, y, &text, font_size, gray))
}

#[tauri::command]
fn whiteout(state: State<AppState>, doc_id: u64, page: u32, x: f32, y: f32, w: f32, h: f32, gray: f32) -> Result<String, String> {
    mutate(&state, doc_id, move |d| pdf_core::pro::whiteout(d, page, [x, y, w, h], gray))
}

#[tauri::command]
fn pdfa_check(state: State<AppState>, doc_id: u64) -> Result<pdf_core::pro::PdfaReport, String> {
    let docs = state.docs.lock().unwrap();
    let bytes = doc_state::map_bytes(&docs, doc_id)?;
    let doc = pdf_core::load(&bytes).map_err(estr)?;
    Ok(pdf_core::pro::pdfa_check(&doc))
}

#[tauri::command]
fn analyze_text_runs(state: State<AppState>, doc_id: u64, page: u32) -> Result<Vec<pdf_core::TextRun>, String> {
    let docs = state.docs.lock().unwrap();
    let bytes = doc_state::map_bytes(&docs, doc_id)?;
    let doc = pdf_core::load(&bytes).map_err(estr)?;
    pdf_core::analyze_text_runs(&doc, page).map_err(estr)
}

#[tauri::command]
fn edit_text_run(state: State<AppState>, doc_id: u64, page: u32, run_index: usize, new_text: String) -> Result<String, String> {
    mutate(&state, doc_id, move |d| pdf_core::textedit::edit_text_run(d, page, run_index, &new_text))
}

#[tauri::command]
fn analyze_images(state: State<AppState>, doc_id: u64, page: u32) -> Result<Vec<pdf_core::ImagePlacement>, String> {
    let docs = state.docs.lock().unwrap();
    let bytes = doc_state::map_bytes(&docs, doc_id)?;
    let doc = pdf_core::load(&bytes).map_err(estr)?;
    pdf_core::analyze_images(&doc, page).map_err(estr)
}

#[tauri::command]
fn replace_image(state: State<AppState>, doc_id: u64, page: u32, index: usize, image_base64: String) -> Result<String, String> {
    let bytes = B64.decode(image_base64.as_bytes()).map_err(estr)?;
    mutate(&state, doc_id, move |d| pdf_core::imgedit::replace_image(d, page, index, bytes))
}

#[tauri::command]
fn move_image(state: State<AppState>, doc_id: u64, page: u32, index: usize, dx: f32, dy: f32) -> Result<String, String> {
    mutate(&state, doc_id, move |d| pdf_core::imgedit::move_image(d, page, index, dx, dy))
}

#[tauri::command]
fn edit_text_run_reflow(state: State<AppState>, doc_id: u64, page: u32, run_index: usize, new_text: String, reflow: bool) -> Result<String, String> {
    mutate(&state, doc_id, move |d| pdf_core::textedit::edit_text_run_reflow(d, page, run_index, &new_text, reflow))
}

#[tauri::command]
fn reflow_edit_run(state: State<AppState>, doc_id: u64, page: u32, run_index: usize, new_text: String, column_width: f32) -> Result<String, String> {
    mutate(&state, doc_id, move |d| pdf_core::textedit::reflow_edit_run(d, page, run_index, &new_text, column_width))
}

#[tauri::command]
fn analyze_shapes(state: State<AppState>, doc_id: u64, page: u32) -> Result<Vec<pdf_core::Shape>, String> {
    let docs = state.docs.lock().unwrap();
    let bytes = doc_state::map_bytes(&docs, doc_id)?;
    let doc = pdf_core::load(&bytes).map_err(estr)?;
    pdf_core::analyze_shapes(&doc, page).map_err(estr)
}

#[tauri::command]
fn delete_shape(state: State<AppState>, doc_id: u64, page: u32, index: usize) -> Result<String, String> {
    mutate(&state, doc_id, move |d| pdf_core::shapedit::delete_shape(d, page, index))
}

#[tauri::command]
fn recolor_shape(state: State<AppState>, doc_id: u64, page: u32, index: usize, r: f32, g: f32, b: f32) -> Result<String, String> {
    mutate(&state, doc_id, move |d| pdf_core::shapedit::recolor_shape(d, page, index, r, g, b))
}

#[tauri::command]
fn move_shape(state: State<AppState>, doc_id: u64, page: u32, index: usize, dx: f32, dy: f32) -> Result<String, String> {
    mutate(&state, doc_id, move |d| pdf_core::shapedit::move_shape(d, page, index, dx, dy))
}

#[tauri::command]
fn compare_documents(state: State<AppState>, doc_id: u64, other_path: String) -> Result<pdf_core::pro::CompareReport, String> {
    let ob = std::fs::read(&other_path).map_err(estr)?;
    let other = pdf_core::load(&ob).map_err(estr)?;
    let docs = state.docs.lock().unwrap();
    let bytes = doc_state::map_bytes(&docs, doc_id)?;
    let cur = pdf_core::load(&bytes).map_err(estr)?;
    Ok(pdf_core::pro::compare_docs(&cur, &other))
}


// ---------------------------------------------------------------- M3: PDF annotations, review, outlines, XFDF

#[derive(Serialize)]
struct PdfOpResult {
    base64: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    count: usize,
}

fn run_add_annot_bytes(bytes: &[u8], spec: &pdf_core::annot_v2::NewAnnotSpec) -> Result<(String, Vec<u8>), String> {
    let mut doc = pdf_core::load(bytes).map_err(estr)?;
    let id = pdf_core::annot_v2::add_pdf_annot(&mut doc, spec)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    Ok((id, out))
}

fn commit_out_bytes(state: &State<AppState>, doc_id: u64, out: Vec<u8>) -> String {
    if let Ok(mut docs) = state.docs.lock() {
        let _ = doc_state::commit_map_bytes(&mut docs, doc_id, out.clone());
    }
    encode(&out)
}

#[tauri::command]
fn get_pdf_annots(state: State<AppState>, doc_id: u64) -> Result<Vec<pdf_core::annot_v2::PdfAnnotItem>, String> {
    let bytes = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&bytes).map_err(estr)?;
    Ok(pdf_core::annot_v2::list_pdf_annots(&doc))
}

#[tauri::command]
fn pdf_annot_add(state: State<AppState>, doc_id: u64, spec: pdf_core::annot_v2::NewAnnotSpec) -> Result<PdfOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let (id, out) = run_add_annot_bytes(&raw, &spec)?;
    let b64 = commit_out_bytes(&state, doc_id, out);
    Ok(PdfOpResult { base64: b64, id, count: 1 })
}

#[tauri::command]
fn pdf_annot_update(state: State<AppState>, doc_id: u64, id: String, patch: pdf_core::annot_v2::UpdateAnnotPatch) -> Result<PdfOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::annot_v2::update_pdf_annot(&mut doc, &id, &patch)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    let b64 = commit_out_bytes(&state, doc_id, out);
    Ok(PdfOpResult { base64: b64, id, count: 1 })
}

#[tauri::command]
fn pdf_annot_delete(state: State<AppState>, doc_id: u64, id: String) -> Result<PdfOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::annot_v2::delete_pdf_annot(&mut doc, &id)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    let b64 = commit_out_bytes(&state, doc_id, out);
    Ok(PdfOpResult { base64: b64, id: String::new(), count: 1 })
}

#[tauri::command]
fn pdf_annot_reply(state: State<AppState>, doc_id: u64, parent_id: String, text: String, author: String) -> Result<PdfOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    let rid = pdf_core::annot_v2::add_annot_reply(&mut doc, &parent_id, &text, &author)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    let b64 = commit_out_bytes(&state, doc_id, out);
    Ok(PdfOpResult { base64: b64, id: rid, count: 1 })
}

#[tauri::command]
fn pdf_annots_commit_session(state: State<AppState>, doc_id: u64, annots: Vec<pdf_core::annotate::Annotation>) -> Result<PdfOpResult, String> {
    use pdf_core::AnnKind;
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    let count = annots.len();
    for a in &annots {
        let mut s = pdf_core::annot_v2::NewAnnotSpec::default();
        s.color = a.color;
        s.opacity = a.opacity;
        s.line_width = a.line_width;
        s.font_size = a.font_size;
        match a.kind {
            AnnKind::Rect => {
                s.kind = "rect".into();
                s.rect = a.rect.unwrap_or([50.0, 500.0, 100.0, 40.0]);
            }
            AnnKind::Highlight => {
                s.kind = "highlight".into();
                s.rect = a.rect.unwrap_or([50.0, 500.0, 100.0, 16.0]);
            }
            AnnKind::Ellipse => {
                s.kind = "ellipse".into();
                s.rect = a.rect.unwrap_or([50.0, 500.0, 80.0, 50.0]);
            }
            AnnKind::Line => {
                s.kind = "line".into();
                if let Some([x1, y1, x2, y2]) = a.line {
                    s.points = vec![[x1, y1], [x2, y2]];
                    s.rect = [x1.min(x2), y1.min(y2), (x1 - x2).abs().max(2.0), (y1 - y2).abs().max(2.0)];
                }
            }
            AnnKind::Ink => {
                s.kind = "ink".into();
                if let Some(pts) = &a.points {
                    s.ink_paths = vec![pts.clone()];
                }
            }
            AnnKind::Text => {
                s.kind = "freetext".into();
                let txt = a.text.clone().unwrap_or_default();
                let [px, py] = a.pos.unwrap_or([100.0, 600.0]);
                let fs = if a.font_size > 0.0 { a.font_size } else { 12.0 };
                let est_w = txt.chars().map(|c| if (c as u32) > 255 { fs } else { fs * 0.55 }).sum::<f32>() + 8.0;
                s.rect = [px, py - fs * 0.25, est_w.max(20.0), fs * 1.4];
                s.text = txt;
            }
        }
        if !s.text.is_empty() || a.text.is_some() || s.text.is_empty() {
            if let Some(t) = &a.text { if s.kind != "freetext" { s.text = t.clone(); } }
        }
        pdf_core::annot_v2::add_pdf_annot(&mut doc, &s)?;
    }
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    let b64 = commit_out_bytes(&state, doc_id, out);
    Ok(PdfOpResult { base64: b64, id: String::new(), count })
}

#[tauri::command]
fn pdf_annots_import_xfdf(state: State<AppState>, doc_id: u64, xml: String) -> Result<PdfOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    let n = pdf_core::xfdf::import_xfdf(&mut doc, &xml)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    let b64 = commit_out_bytes(&state, doc_id, out);
    Ok(PdfOpResult { base64: b64, id: String::new(), count: n })
}

#[tauri::command]
fn pdf_annots_export_xfdf(state: State<AppState>, doc_id: u64, path: String) -> Result<PdfOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    let items = pdf_core::annot_v2::list_pdf_annots(&doc);
    let xml = pdf_core::xfdf::export_xfdf(&items);
    std::fs::write(&path, xml.as_bytes()).map_err(estr)?;
    Ok(PdfOpResult { base64: String::new(), id: String::new(), count: items.len() })
}

#[tauri::command]
fn pdf_annots_export_summary(state: State<AppState>, doc_id: u64, path: String) -> Result<PdfOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    let items = pdf_core::annot_v2::list_pdf_annots(&doc);
    let pdf = pdf_core::xfdf::build_annotation_summary_pdf(&items)?;
    std::fs::write(&path, pdf).map_err(estr)?;
    Ok(PdfOpResult { base64: String::new(), id: String::new(), count: items.len() })
}

#[tauri::command]
fn pdf_flatten_annots(state: State<AppState>, doc_id: u64) -> Result<PdfOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let (out, pages) = pdfium_engine::flatten_pdfium_annots(&raw)?;
    let b64 = commit_out_bytes(&state, doc_id, out);
    Ok(PdfOpResult { base64: b64, id: String::new(), count: pages })
}

#[tauri::command]
fn outline_get(state: State<AppState>, doc_id: u64) -> Result<Vec<pdf_core::outline_v2::OutlineNode>, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    Ok(pdf_core::outline_v2::get_outline(&doc))
}

#[tauri::command]
fn pdf_outline_add(state: State<AppState>, doc_id: u64, title: String, page: u32, parent_id: Option<String>) -> Result<PdfOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::outline_v2::outline_add(&mut doc, &title, page, parent_id.as_deref())?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    let b64 = commit_out_bytes(&state, doc_id, out);
    Ok(PdfOpResult { base64: b64, id: String::new(), count: 1 })
}

#[tauri::command]
fn pdf_outline_update(state: State<AppState>, doc_id: u64, id: String, title: String, page: u32) -> Result<PdfOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::outline_v2::outline_update(&mut doc, &id, &title, page)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    let b64 = commit_out_bytes(&state, doc_id, out);
    Ok(PdfOpResult { base64: b64, id: String::new(), count: 1 })
}

#[tauri::command]
fn pdf_outline_delete(state: State<AppState>, doc_id: u64, id: String) -> Result<PdfOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::outline_v2::outline_delete(&mut doc, &id)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    let b64 = commit_out_bytes(&state, doc_id, out);
    Ok(PdfOpResult { base64: b64, id: String::new(), count: 1 })
}


// ---------------------------------------------------------------- M4: True content editing & redaction

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Base64CountResult {
    base64: String,
    count: usize,
}

#[tauri::command]
fn pdf_reverse_pages(state: State<AppState>, doc_id: u64) -> Result<Base64CountResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    let count = pdf_core::pages_extra::reverse_pages(&mut doc).map_err(estr)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    let b64 = commit_bytes_return(&state, doc_id, out)?;
    Ok(Base64CountResult { base64: b64, count })
}

#[tauri::command]
fn pdf_interleave_merge(state: State<AppState>, doc_id: u64, other_path: String, reverse_second: bool) -> Result<Base64CountResult, String> {
    let raw_other = std::fs::read(&other_path).map_err(estr)?;
    let other = pdf_core::load(&raw_other).map_err(estr)?;
    let raw = doc_bytes(&state, doc_id)?;
    let base = pdf_core::load(&raw).map_err(estr)?;
    let merged = pdf_core::pages_extra::build_interleaved(base, other, reverse_second).map_err(estr)?;
    let count = merged.get_pages().len();
    let out = pdf_core::save_to_bytes(&merged).map_err(estr)?;
    let b64 = commit_bytes_return(&state, doc_id, out)?;
    Ok(Base64CountResult { base64: b64, count })
}

#[tauri::command]
fn pdf_page_background(state: State<AppState>, doc_id: u64, color_hex: String, opacity: f32, pages: Option<Vec<u32>>) -> Result<Base64CountResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    let count = pdf_core::pages_extra::set_page_background(&mut doc, &color_hex, opacity, pages.as_deref()).map_err(estr)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    let b64 = commit_bytes_return(&state, doc_id, out)?;
    Ok(Base64CountResult { base64: b64, count })
}

#[tauri::command]
fn pdf_set_page_labels(state: State<AppState>, doc_id: u64, style: String, front_roman_pages: u32, start: i64, prefix: Option<String>) -> Result<Base64CountResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::pages_extra::set_page_labels(&mut doc, &style, front_roman_pages, start, prefix.as_deref()).map_err(estr)?;
    let page_count = doc.get_pages().len();
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    let b64 = commit_bytes_return(&state, doc_id, out)?;
    Ok(Base64CountResult { base64: b64, count: page_count })
}

#[tauri::command]
fn pdf_auto_bookmarks(state: State<AppState>, doc_id: u64, replace_existing: bool) -> Result<Base64CountResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    let count = pdf_core::pages_extra::auto_bookmarks(&mut doc, replace_existing).map_err(estr)?;
    if count == 0 {
        return Ok(Base64CountResult { base64: encode(&raw), count: 0 });
    }
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    let b64 = commit_bytes_return(&state, doc_id, out)?;
    Ok(Base64CountResult { base64: b64, count })
}

#[tauri::command]
fn pdf_get_doc_base64(state: State<AppState>, doc_id: u64) -> Result<String, String> {
    Ok(encode(&doc_bytes(&state, doc_id)?))
}

#[tauri::command]
fn close_document(state: State<AppState>, doc_id: u64) {
    if let Ok(mut docs) = state.docs.lock() {
        docs.remove(&doc_id);
    }
}

#[tauri::command]
fn pdf_annot_export_csv(state: State<AppState>, doc_id: u64, save_path: String, ids: Option<Vec<String>>) -> Result<usize, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    let items = pdf_core::annot_v2::list_pdf_annots(&doc);
    let allowed: Option<std::collections::HashSet<&str>> = ids.as_ref().map(|v| v.iter().map(|s| s.as_str()).collect());
    let row_count = items.iter().filter(|a| {
        if !a.in_reply_to.is_empty() { return false; }
        match &allowed { None => true, Some(set) => set.contains(a.id.as_str()) }
    }).count();
    let csv = pdf_core::pages_extra::annots_to_csv(&items, ids.as_deref());
    std::fs::write(&save_path, format!("\u{feff}{csv}")).map_err(estr)?;
    Ok(row_count)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct FindReplaceItem {
    page: u32,
    run_index: usize,
    old_text: String,
    new_text: String,
    old_match: String,
    count_in_run: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct FindReplacePreview {
    total: usize,
    pages_with_matches: usize,
    skipped_unencodable: usize,
    items: Vec<FindReplaceItem>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct FindReplaceApplyResult {
    replaced: usize,
    skipped_unencodable: usize,
    base64: String,
}


#[tauri::command]
fn pdf_page_background_image(state: State<AppState>, doc_id: u64, image_path: String, fit: String, opacity: f32, pages: Option<Vec<u32>>) -> Result<Base64CountResult, String> {
    let img_bytes = std::fs::read(&image_path).map_err(|e| format!("读取背景图片失败：{e}"))?;
    if img_bytes.is_empty() || img_bytes.len() > 50 * 1024 * 1024 { return Err("背景图片为空或超过 50MB 上限".into()); }
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    let count = pdf_core::pages_extra::set_page_background_image(&mut doc, &img_bytes, &fit, opacity, pages.as_deref()).map_err(estr)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    let b64 = commit_bytes_return(&state, doc_id, out)?;
    Ok(Base64CountResult { base64: b64, count })
}

#[tauri::command]
fn pdf_list_links(state: State<AppState>, doc_id: u64, page: Option<u32>) -> Result<Vec<pdf_core::pro_align::LinkItem>, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    Ok(pdf_core::pro_align::list_links(&doc, page))
}

#[tauri::command]
fn pdf_add_link(state: State<AppState>, doc_id: u64, page: u32, rect: Vec<f32>, kind: String, target: String) -> Result<String, String> {
    mutate(&state, doc_id, move |d| pdf_core::pro_align::add_link(d, page, &rect, &kind, &target))
}

#[tauri::command]
fn pdf_update_link(state: State<AppState>, doc_id: u64, page: u32, id: String, kind: String, target: String) -> Result<String, String> {
    mutate(&state, doc_id, move |d| pdf_core::pro_align::update_link(d, page, &id, &kind, &target))
}

#[tauri::command]
fn pdf_delete_link(state: State<AppState>, doc_id: u64, page: u32, id: String) -> Result<String, String> {
    mutate(&state, doc_id, move |d| pdf_core::pro_align::delete_link(d, page, &id))
}

#[tauri::command]
fn pdf_inspect_document(state: State<AppState>, doc_id: u64) -> Result<pdf_core::pro_align::InspectReport, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    Ok(pdf_core::pro_align::inspect_document(&doc))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct InspectCleanResult {
    base64: String,
    removed: Vec<String>,
}

#[tauri::command]
fn pdf_apply_inspect_clean(state: State<AppState>, doc_id: u64, opts: pdf_core::pro_align::InspectCleanOptions) -> Result<InspectCleanResult, String> {
    let any = opts.clear_metadata || opts.remove_javascript || opts.remove_attachments || opts.remove_annotations || opts.remove_links || opts.remove_outline;
    if !any { return Err("请至少勾选一项要清理的内容".into()); }
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    let removed = pdf_core::pro_align::apply_inspect_clean(&mut doc, &opts).map_err(estr)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    let b64 = commit_bytes_return(&state, doc_id, out)?;
    Ok(InspectCleanResult { base64: b64, removed })
}

#[tauri::command]
fn pdf_annot_export_xlsx(state: State<AppState>, doc_id: u64, save_path: String, ids: Option<Vec<String>>) -> Result<usize, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    let items = pdf_core::annot_v2::list_pdf_annots(&doc);
    let allowed: Option<std::collections::HashSet<&str>> = ids.as_ref().map(|v| v.iter().map(|s| s.as_str()).collect());
    let row_count = items.iter().filter(|a| a.in_reply_to.is_empty() && match &allowed { None => true, Some(set) => set.contains(a.id.as_str()) }).count();
    let xlsx = pdf_core::openxml::annots_to_xlsx(&items, ids.as_deref()).map_err(estr)?;
    std::fs::write(&save_path, xlsx).map_err(estr)?;
    Ok(row_count)
}

#[tauri::command]
fn pdf_reflow_blocks(state: State<AppState>, doc_id: u64) -> Result<Vec<pdf_core::pro_align::ReflowBlock>, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    Ok(pdf_core::pro_align::build_reflow_blocks(&doc))
}


#[tauri::command]
fn pdf_detect_form_fields(state: State<AppState>, doc_id: u64) -> Result<Vec<pdf_core::form_auto::FormCandidate>, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    Ok(pdf_core::form_auto::detect_text_field_candidates(&doc))
}

#[tauri::command]
fn pdf_create_detected_form_fields(state: State<AppState>, doc_id: u64, items: Vec<pdf_core::form_auto::FormCandidate>) -> Result<Base64CountResult, String> {
    if items.is_empty() { return Err("未选择要创建的候选表单域".into()); }
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    let count = pdf_core::form_auto::create_form_candidates(&mut doc, &items).map_err(estr)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    let b64 = commit_bytes_return(&state, doc_id, out)?;
    Ok(Base64CountResult { base64: b64, count })
}

#[tauri::command]
fn pdf_export_extra_format(state: State<AppState>, doc_id: u64, format: String, save_path: String, page: Option<u32>) -> Result<u64, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    let title = std::path::Path::new(&save_path).file_stem().and_then(|s| s.to_str()).unwrap_or("document");
    let bytes: Vec<u8> = match format.as_str() {
        "html" => pdf_core::export_extra::export_html(&doc, title).into_bytes(),
        "rtf" => pdf_core::export_extra::export_rtf(&doc, title).into_bytes(),
        "epub" => pdf_core::export_extra::export_epub(&doc, title).map_err(estr)?,
        "svg" => {
            let p = page.unwrap_or(1);
            if p < 1 || p > doc.get_pages().len() as u32 { return Err(format!("SVG 页码 {p} 超出范围 1-{}", doc.get_pages().len())); }
            pdf_core::export_extra::export_svg_page(&doc, p).map_err(estr)?.into_bytes()
        }
        other => return Err(format!("不支持的导出格式「{other}」")),
    };
    if let Some(parent) = std::path::Path::new(&save_path).parent() {
        if !parent.as_os_str().is_empty() { std::fs::create_dir_all(parent).map_err(estr)?; }
    }
    let len = bytes.len() as u64;
    std::fs::write(&save_path, bytes).map_err(estr)?;
    Ok(len)
}

#[tauri::command]
fn pdf_create_doc_from_image(state: State<AppState>, image_base64: String, filename: String) -> Result<OpenResult, String> {
    let raw_str = if image_base64.starts_with("data:") {
        image_base64.split_once(',').map(|(_, s)| s).unwrap_or(image_base64.as_str())
    } else { image_base64.as_str() };
    let img_bytes = B64.decode(raw_str.as_bytes()).map_err(|e| format!("图片 Base64 解码失败: {e}"))?;
    if img_bytes.is_empty() || img_bytes.len() > 50 * 1024 * 1024 { return Err("图片数据为空或超过 50MB".into()); }
    let name = if filename.trim().is_empty() { "clipboard.png".to_string() } else { filename };
    let pdf_bytes = pdf_core::convert_v2::images_to_pdf(&[(name, img_bytes)], false).map_err(estr)?;
    let id = state.counter.fetch_add(1, Ordering::SeqCst) + 1;
    let doc = pdf_core::load(&pdf_bytes).map_err(estr)?;
    let info = pdf_core::info(&doc);
    let entry = doc_state::DocEntry::new(pdf_bytes.clone(), false);
    state.docs.lock().unwrap().insert(id, entry);
    Ok(OpenResult { doc_id: id, info, base64: encode(&pdf_bytes), source_encrypted: false, unlocked: true })
}

#[tauri::command]
fn hotfolder_start(dir: String, action: String, interval_ms: Option<u64>) -> Result<hotfolder::HotFolderStatus, String> {
    hotfolder::start_hotfolder(dir, action, interval_ms)
}

#[tauri::command]
fn hotfolder_stop() -> Result<hotfolder::HotFolderStatus, String> {
    hotfolder::stop_hotfolder()
}

#[tauri::command]
fn hotfolder_status() -> Result<hotfolder::HotFolderStatus, String> {
    Ok(hotfolder::hotfolder_status())
}

#[tauri::command]
fn pdf_find_replace_preview(state: State<AppState>, doc_id: u64, query: String, replacement: String, match_case: bool) -> Result<FindReplacePreview, String> {
    if query.is_empty() { return Err("查找内容不能为空".into()); }
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    let pages: Vec<u32> = doc.get_pages().keys().copied().collect();
    let mut total = 0usize;
    let mut hit_pages = 0usize;
    let mut skipped = 0usize;
    let mut items = Vec::new();
    for p in pages {
        let plan = pdf_core::textedit::plan_page_find_replace(&doc, p, &query, &replacement, match_case).map_err(estr)?;
        if plan.matched > 0 {
            total += plan.matched;
            hit_pages += 1;
        }
        skipped += plan.skipped_unencodable;
        for it in plan.items {
            if items.len() >= 2000 { break; }
            items.push(FindReplaceItem {
                page: p,
                run_index: it.run_index,
                old_text: it.old_snippet,
                new_text: it.new_snippet,
                old_match: it.matched_text,
                count_in_run: 1,
            });
        }
    }
    Ok(FindReplacePreview { total, pages_with_matches: hit_pages, skipped_unencodable: skipped, items })
}

#[tauri::command]
fn pdf_find_replace_apply(state: State<AppState>, doc_id: u64, query: String, replacement: String, match_case: bool) -> Result<FindReplaceApplyResult, String> {
    if query.is_empty() { return Err("查找内容不能为空".into()); }
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    let pages: Vec<u32> = doc.get_pages().keys().copied().collect();
    let mut occ_total = 0usize;
    let mut skipped = 0usize;
    for p in pages {
        let plan = pdf_core::textedit::plan_page_find_replace(&doc, p, &query, &replacement, match_case).map_err(estr)?;
        skipped += plan.skipped_unencodable;
        if !plan.replacements.is_empty() {
            pdf_core::textedit::edit_text_runs_batch(&mut doc, p, &plan.replacements).map_err(estr)?;
            occ_total += plan.matched;
        }
    }
    if occ_total == 0 {
        return Ok(FindReplaceApplyResult { replaced: 0, skipped_unencodable: skipped, base64: encode(&raw) });
    }
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    let b64 = commit_bytes_return(&state, doc_id, out)?;
    Ok(FindReplaceApplyResult { replaced: occ_total, skipped_unencodable: skipped, base64: b64 })
}

#[tauri::command]
fn pdf_list_text_objects(state: State<AppState>, doc_id: u64, page_index: u32) -> Result<Vec<obj_edit::TextObjInfo>, String> {
    let raw = doc_bytes(&state, doc_id)?;
    obj_edit::list_text_objects(&raw, page_index)
}

#[tauri::command]
fn pdf_replace_text_objects(state: State<AppState>, doc_id: u64, page_index: u32, indices: Vec<i32>, text: String, font_size: Option<f32>, color: Option<[f32; 3]>, wrap_width: Option<f32>) -> Result<String, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let out = obj_edit::replace_text_objects(&raw, page_index, &indices, &text, font_size, color, wrap_width)?;
    commit_bytes_return(&state, doc_id, out)
}

fn commit_bytes_return(state: &State<AppState>, doc_id: u64, out: Vec<u8>) -> Result<String, String> {
    {
        let mut docs = state.docs.lock().map_err(|_| "文档状态锁异常".to_string())?;
        doc_state::commit_map_bytes(&mut docs, doc_id, out.clone())?;
    }
    Ok(encode(&out))
}

#[tauri::command]
fn pdf_list_visual_objects(state: State<AppState>, doc_id: u64, page_index: u32) -> Result<Vec<obj_edit::VisualObjInfo>, String> {
    let raw = doc_bytes(&state, doc_id)?;
    obj_edit::list_visual_objects(&raw, page_index)
}

#[tauri::command]
fn pdf_edit_visual_object(state: State<AppState>, doc_id: u64, page_index: u32, obj_index: i32, cmd: obj_edit::ObjectEditCmd) -> Result<String, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let out = obj_edit::edit_visual_object(&raw, page_index, obj_index, &cmd)?;
    commit_bytes_return(&state, doc_id, out)
}

#[tauri::command]
fn pdf_add_shape_rect(state: State<AppState>, doc_id: u64, page_index: u32, rect: [f32; 4], fill: Option<[f32; 3]>, stroke_color: Option<[f32; 3]>, stroke_width: f32) -> Result<String, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let out = obj_edit::add_shape_rect(&raw, page_index, rect, fill, stroke_color, stroke_width)?;
    commit_bytes_return(&state, doc_id, out)
}

#[tauri::command]
fn pdf_replace_image_object(state: State<AppState>, doc_id: u64, page_index: u32, obj_index: i32, image_base64: String) -> Result<String, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let img = B64.decode(image_base64.as_bytes()).map_err(estr)?;
    let out = obj_edit::replace_image_object(&raw, page_index, obj_index, &img)?;
    commit_bytes_return(&state, doc_id, out)
}

#[tauri::command]
fn pdf_extract_image_object(state: State<AppState>, doc_id: u64, page_index: u32, obj_index: i32, save_path: String) -> Result<(u32, u32), String> {
    let raw = doc_bytes(&state, doc_id)?;
    obj_edit::extract_image_object_png(&raw, page_index, obj_index, &save_path)
}

#[tauri::command]
fn watermark_advanced_cmd(state: State<AppState>, doc_id: u64, spec: pdf_core::pro_edit::WatermarkSpec) -> Result<String, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::pro_edit::watermark_advanced(&mut doc, &spec).map_err(estr)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    commit_bytes_return(&state, doc_id, out)
}

#[tauri::command]
fn header_footer_v2_cmd(state: State<AppState>, doc_id: u64, header: String, footer: String, page_numbers: bool, filename: String) -> Result<String, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::pro_edit::header_footer_macros(&mut doc, &header, &footer, page_numbers, &filename).map_err(estr)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    commit_bytes_return(&state, doc_id, out)
}

#[tauri::command]
fn bates_numbering_cmd(state: State<AppState>, doc_id: u64, prefix: String, suffix: String, start: u64, digits: u32, position: String, font_size: f32) -> Result<String, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::pro_edit::bates_numbering(&mut doc, &prefix, &suffix, start, digits, &position, font_size).map_err(estr)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    commit_bytes_return(&state, doc_id, out)
}

#[tauri::command]
fn pdf_apply_redaction(state: State<AppState>, doc_id: u64, pages_rects: Vec<obj_edit::PageRedactRects>, opts: obj_edit::RedactApplyOpts) -> Result<obj_edit::RedactReport, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let rep = obj_edit::apply_true_redaction(&raw, &pages_rects, &opts)?;
    let bytes = B64.decode(rep.base64.as_bytes()).map_err(estr)?;
    {
        let mut docs = state.docs.lock().map_err(|_| "文档状态锁异常".to_string())?;
        doc_state::commit_map_bytes(&mut docs, doc_id, bytes)?;
    }
    Ok(rep)
}

/// Search keywords and return redaction page rects (M4 keyword auto-redaction helper).
#[tauri::command]
fn redact_keyword_rects(state: State<AppState>, doc_id: u64, keywords: Vec<String>) -> Result<Vec<obj_edit::PageRedactRects>, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut by_page: std::collections::BTreeMap<u32, Vec<[f32; 4]>> = std::collections::BTreeMap::new();
    for kw in keywords.iter().filter(|k| !k.trim().is_empty()) {
        let hits = pdfium_engine::search_all_pages(&raw, kw, false, false)?;
        for h in hits {
            by_page.entry(h.page).or_default().push(h.rect);
        }
    }
    Ok(by_page.into_iter().map(|(page, rects)| obj_edit::PageRedactRects { page, rects }).collect())
}


// ---------------------------------------------------------------- M5: AcroForm engine commands

#[derive(Serialize)]
struct FormOpResult {
    base64: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    count: usize,
}

fn commit_form_bytes(state: &State<AppState>, doc_id: u64, doc: &pdf_core::Document) -> Result<String, String> {
    let out = pdf_core::save_to_bytes(doc).map_err(estr)?;
    {
        let mut docs = state.docs.lock().map_err(|_| "文档状态锁异常".to_string())?;
        doc_state::commit_map_bytes(&mut docs, doc_id, out.clone())?;
    }
    Ok(encode(&out))
}

#[tauri::command]
fn pdf_form_fields(state: State<AppState>, doc_id: u64) -> Result<Vec<pdf_core::forms::FormFieldInfo>, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    Ok(pdf_core::forms::list_form_fields(&doc))
}

#[tauri::command]
fn pdf_form_set_values(state: State<AppState>, doc_id: u64, values: Vec<pdf_core::forms::FieldSetItem>) -> Result<FormOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    let n = pdf_core::forms::set_form_values(&mut doc, &values)?;
    let b64 = commit_form_bytes(&state, doc_id, &doc)?;
    Ok(FormOpResult { base64: b64, id: String::new(), count: n })
}

#[tauri::command]
fn pdf_form_reset(state: State<AppState>, doc_id: u64) -> Result<FormOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    let n = pdf_core::forms::reset_form_fields(&mut doc)?;
    let b64 = commit_form_bytes(&state, doc_id, &doc)?;
    Ok(FormOpResult { base64: b64, id: String::new(), count: n })
}

#[tauri::command]
fn pdf_form_add_field(state: State<AppState>, doc_id: u64, spec: pdf_core::forms::NewFieldSpec) -> Result<FormOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    let id = pdf_core::forms::add_form_field_v2(&mut doc, &spec)?;
    let b64 = commit_form_bytes(&state, doc_id, &doc)?;
    Ok(FormOpResult { base64: b64, id, count: 1 })
}

#[tauri::command]
fn pdf_form_update(state: State<AppState>, doc_id: u64, id: String, patch: pdf_core::forms::FieldPatch) -> Result<FormOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::forms::update_field_props(&mut doc, &id, &patch)?;
    let b64 = commit_form_bytes(&state, doc_id, &doc)?;
    Ok(FormOpResult { base64: b64, id, count: 1 })
}

#[tauri::command]
fn pdf_form_delete(state: State<AppState>, doc_id: u64, id: String) -> Result<FormOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::forms::delete_form_field(&mut doc, &id)?;
    let b64 = commit_form_bytes(&state, doc_id, &doc)?;
    Ok(FormOpResult { base64: b64, id: String::new(), count: 1 })
}

#[tauri::command]
fn pdf_form_tab_order(state: State<AppState>, doc_id: u64, page: u32, widget_ids: Vec<String>) -> Result<FormOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::forms::set_page_tab_order(&mut doc, page, &widget_ids)?;
    let b64 = commit_form_bytes(&state, doc_id, &doc)?;
    Ok(FormOpResult { base64: b64, id: String::new(), count: widget_ids.len() })
}

#[tauri::command]
fn pdf_form_export_xfdf(state: State<AppState>, doc_id: u64, path: String) -> Result<FormOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    let xml = pdf_core::forms::export_form_data_xfdf(&doc);
    std::fs::write(&path, xml.as_bytes()).map_err(estr)?;
    Ok(FormOpResult { base64: String::new(), id: String::new(), count: 1 })
}

#[tauri::command]
fn pdf_form_import_xfdf(state: State<AppState>, doc_id: u64, xml: String) -> Result<FormOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    let n = pdf_core::forms::import_form_data_xfdf(&mut doc, &xml)?;
    let b64 = commit_form_bytes(&state, doc_id, &doc)?;
    Ok(FormOpResult { base64: b64, id: String::new(), count: n })
}

#[tauri::command]
fn pdf_form_export_csv(state: State<AppState>, doc_id: u64, path: String) -> Result<FormOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    let csv = pdf_core::forms::export_form_csv(&doc);
    std::fs::write(&path, csv.as_bytes()).map_err(estr)?;
    Ok(FormOpResult { base64: String::new(), id: String::new(), count: 1 })
}

#[tauri::command]
fn pdf_form_import_csv(state: State<AppState>, doc_id: u64, csv: String) -> Result<FormOpResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    let n = pdf_core::forms::import_form_csv(&mut doc, &csv)?;
    let b64 = commit_form_bytes(&state, doc_id, &doc)?;
    Ok(FormOpResult { base64: b64, id: String::new(), count: n })
}


// ---------------------------------------------------------------- M6: OCG layers, attachments, page boxes/organizer, multi-merge

#[tauri::command]
fn pdf_list_ocgs(state: State<AppState>, doc_id: u64) -> Result<Vec<pdf_core::ocg::OcgInfo>, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    Ok(pdf_core::ocg::list_ocgs(&doc))
}

#[tauri::command]
fn pdf_set_ocg_visibility(state: State<AppState>, doc_id: u64, id: String, visible: bool) -> Result<String, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::ocg::set_ocg_visibility(&mut doc, &id, visible)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    commit_bytes_return(&state, doc_id, out)
}

#[tauri::command]
fn pdf_create_ocg_cmd(state: State<AppState>, doc_id: u64, name: String, visible: bool) -> Result<String, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::ocg::create_ocg(&mut doc, &name, visible)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    commit_bytes_return(&state, doc_id, out)
}

#[tauri::command]
fn pdf_list_attachments(state: State<AppState>, doc_id: u64) -> Result<Vec<pdf_core::attach::AttachmentInfo>, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    Ok(pdf_core::attach::list_attachments(&doc))
}

fn extract_att_bytes(doc_id: u64, index: usize, state: &State<AppState>) -> Result<(String, Vec<u8>), String> {
    let raw = doc_bytes(state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::attach::extract_attachment(&doc, index)
}

#[tauri::command]
fn pdf_extract_attachment_to(state: State<AppState>, doc_id: u64, index: usize, save_path: String) -> Result<u64, String> {
    let (_, bytes) = extract_att_bytes(doc_id, index, &state)?;
    let n = bytes.len() as u64;
    std::fs::write(&save_path, bytes).map_err(estr)?;
    Ok(n)
}

#[tauri::command]
fn pdf_open_attachment_external(state: State<AppState>, doc_id: u64, index: usize) -> Result<String, String> {
    let (name, bytes) = extract_att_bytes(doc_id, index, &state)?;
    let dir = std::env::temp_dir().join(format!("PDFStudio_attach_{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(estr)?;
    let p = dir.join(name);
    std::fs::write(&p, bytes).map_err(estr)?;
    open_path_with_system_default(&p)?;
    Ok(p.to_string_lossy().to_string())
}

fn open_path_with_system_default(path: &std::path::Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer.exe").arg(path).spawn().map_err(|e| format!("无法调用系统默认程序: {e}"))?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(path).spawn().map_err(|e| format!("无法打开文件: {e}"))?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(path).spawn().map_err(|e| format!("无法打开文件: {e}"))?;
        Ok(())
    }
}

#[tauri::command]
fn pdf_add_attachments_cmd(state: State<AppState>, doc_id: u64, paths: Vec<String>) -> Result<String, String> {
    let mut files = Vec::new();
    for p in paths {
        let path = std::path::Path::new(&p);
        let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "attachment.bin".into());
        let bytes = std::fs::read(path).map_err(estr)?;
        files.push((name, bytes));
    }
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::attach::add_files_multi(&mut doc, &files)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    commit_bytes_return(&state, doc_id, out)
}

#[tauri::command]
fn pdf_delete_attachment(state: State<AppState>, doc_id: u64, index: usize) -> Result<String, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::attach::delete_attachment(&mut doc, index)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    commit_bytes_return(&state, doc_id, out)
}

#[tauri::command]
fn pdf_get_page_boxes(state: State<AppState>, doc_id: u64, page: u32) -> Result<pdf_core::pagebox::PageBoxes, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::pagebox::get_page_boxes(&doc, page)
}

#[tauri::command]
fn pdf_set_page_box(state: State<AppState>, doc_id: u64, page: u32, kind: String, rect: [f32; 4]) -> Result<String, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::pagebox::set_page_box(&mut doc, page, &kind, rect)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    commit_bytes_return(&state, doc_id, out)
}

#[tauri::command]
fn pdf_resize_pages(state: State<AppState>, doc_id: u64, width: f32, height: f32, pages: Vec<u32>, aspect_fit: bool) -> Result<String, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::pagebox::resize_pages_to(&mut doc, width, height, &pages, aspect_fit)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    commit_bytes_return(&state, doc_id, out)
}

#[tauri::command]
fn pdf_split_halves(state: State<AppState>, doc_id: u64, pages: Vec<u32>) -> Result<String, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    pdf_core::pagebox::split_pages_halves(&mut doc, &pages)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    commit_bytes_return(&state, doc_id, out)
}

fn merge_files_impl(paths: &[String], out_path: &str, add_bookmarks: bool) -> Result<usize, String> {
    if paths.is_empty() { return Err("没有要合并的文件".into()); }
    let mut docs = Vec::new();
    let mut titles: Vec<(String, u32)> = Vec::new();
    let mut running = 1u32;
    for p in paths {
        let b = std::fs::read(p).map_err(|e| format!("读取 {p} 失败: {e}"))?;
        let d = pdf_core::load(&b).map_err(|e| format!("解析 {p} 失败: {e}"))?;
        let n = d.get_pages().len() as u32;
        let title = std::path::Path::new(p).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "文档".into());
        titles.push((title, running));
        running += n;
        docs.push(d);
    }
    let mut merged = pdf_core::merge(docs).map_err(estr)?;
    let total = merged.get_pages().len();
    if add_bookmarks && !titles.is_empty() {
        let nodes: Vec<pdf_core::outline_v2::OutlineNode> = titles.into_iter().map(|(t, pg)| pdf_core::outline_v2::OutlineNode {
            id: String::new(), title: t, page: pg, bold: false, color: [0.0, 0.0, 0.0], children: Vec::new(),
        }).collect();
        pdf_core::outline_v2::write_outline_tree(&mut merged, &nodes)?;
    }
    let out = pdf_core::save_to_bytes(&merged).map_err(estr)?;
    std::fs::write(out_path, out).map_err(estr)?;
    Ok(total)
}

#[tauri::command]
fn merge_files_to_pdf(paths: Vec<String>, out_path: String, add_bookmarks: bool) -> Result<usize, String> {
    merge_files_impl(&paths, &out_path, add_bookmarks)
}


// ---------------------------------------------------------------- M7: Document compare & engineering measure

#[tauri::command]
fn pdf_compare_text_report(state: State<AppState>, doc_id: u64, other_path: String) -> Result<pdf_core::diff::TextCompareReport, String> {
    let raw_a = doc_bytes(&state, doc_id)?;
    let raw_b = std::fs::read(&other_path).map_err(|e| format!("读取对比文件失败: {e}"))?;
    pdf_core::diff::compare_pdf_bytes_text(&raw_a, &raw_b)
}

#[tauri::command]
fn pdf_compare_visual_page(state: State<AppState>, doc_id: u64, other_path: String, page: u32) -> Result<compare_vis::VisualPageDiff, String> {
    let raw_a = doc_bytes(&state, doc_id)?;
    let raw_b = std::fs::read(&other_path).map_err(|e| format!("读取对比文件失败: {e}"))?;
    compare_vis::compute_visual_page(&raw_a, &raw_b, page)
}

#[tauri::command]
fn pdf_compare_export_text_pdf(state: State<AppState>, doc_id: u64, other_path: String, save_path: String) -> Result<u64, String> {
    let raw_a = doc_bytes(&state, doc_id)?;
    let raw_b = std::fs::read(&other_path).map_err(|e| format!("读取对比文件失败: {e}"))?;
    let rep = pdf_core::diff::compare_pdf_bytes_text(&raw_a, &raw_b)?;
    let title_b = std::path::Path::new(&other_path).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "对比文档 B".into());
    let pdf = pdf_core::diff::build_compare_report_pdf(&rep, "当前文档 A", &title_b)?;
    let n = pdf.len() as u64;
    std::fs::write(&save_path, pdf).map_err(estr)?;
    Ok(n)
}

#[tauri::command]
fn pdf_compare_export_visual_pdf(state: State<AppState>, doc_id: u64, other_path: String, save_path: String, max_pages: Option<u32>) -> Result<usize, String> {
    let raw_a = doc_bytes(&state, doc_id)?;
    let raw_b = std::fs::read(&other_path).map_err(|e| format!("读取对比文件失败: {e}"))?;
    let title_b = std::path::Path::new(&other_path).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "对比文档 B".into());
    let (pdf, count) = compare_vis::export_visual_diff_pdf(&raw_a, &raw_b, "当前文档 A", &title_b, max_pages.unwrap_or(50))?;
    std::fs::write(&save_path, pdf).map_err(estr)?;
    Ok(count)
}

#[tauri::command]
fn pdf_measure_geometry(input: pdf_core::measure::MeasureInput) -> Result<pdf_core::measure::MeasureResult, String> {
    pdf_core::measure::compute_measure(&input)
}

#[tauri::command]
fn pdf_measure_calibrate(dist_pt: f64, real_value: f64, real_unit: String) -> Result<f64, String> {
    pdf_core::measure::calibrate_scale_mm_per_pt(dist_pt, real_value, &real_unit)
}


// ---------------------------------------------------------------- M8: Bundled OCR jobs, advanced optimization, PDF/A & preflight

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OptimizeV2Result {
    base64: String,
    original_bytes: usize,
    optimized_bytes: usize,
    saved_bytes: i64,
    saved_percent: f64,
    total_images: usize,
    processed_images: usize,
    downsampled_images: usize,
}

#[tauri::command]
fn optimize_advanced(state: State<AppState>, doc_id: u64, opts: pdf_core::opt_v2::OptimizeV2Options) -> Result<OptimizeV2Result, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let original_bytes = raw.len();
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    let stats = pdf_core::opt_v2::optimize_images_v2(&mut doc, &opts).map_err(estr)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    let optimized_bytes = out.len();
    let saved_bytes = original_bytes as i64 - optimized_bytes as i64;
    let saved_percent = if original_bytes > 0 { ((saved_bytes as f64 / original_bytes as f64) * 10000.0).round() / 100.0 } else { 0.0 };
    let base64 = commit_bytes_return(&state, doc_id, out)?;
    Ok(OptimizeV2Result {
        base64, original_bytes, optimized_bytes, saved_bytes, saved_percent,
        total_images: stats.total_images, processed_images: stats.processed_images, downsampled_images: stats.downsampled_images,
    })
}

#[tauri::command]
fn pdf_preflight(state: State<AppState>, doc_id: u64) -> Result<pdf_core::preflight::PreflightReport, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    Ok(pdf_core::preflight::run_preflight(&doc))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PreflightFixResult {
    base64: String,
    applied: Vec<String>,
}

#[tauri::command]
fn pdf_preflight_fix(state: State<AppState>, doc_id: u64, fixes: Vec<String>) -> Result<PreflightFixResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    let title = format!("文档-{doc_id}");
    let applied = pdf_core::preflight::apply_preflight_fixes(&mut doc, &title, &fixes).map_err(estr)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    let base64 = commit_bytes_return(&state, doc_id, out)?;
    Ok(PreflightFixResult { base64, applied })
}

#[tauri::command]
fn pdf_preflight_export_pdf(state: State<AppState>, doc_id: u64, save_path: String) -> Result<u64, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    let rep = pdf_core::preflight::run_preflight(&doc);
    let pdf = pdf_core::preflight::build_preflight_report_pdf(&rep, &format!("工作文档-{doc_id}")).map_err(estr)?;
    let n = pdf.len() as u64;
    std::fs::write(&save_path, pdf).map_err(estr)?;
    Ok(n)
}

#[tauri::command]
fn ocr_start_job(state: State<AppState>, doc_id: u64, lang: Option<String>, dpi: Option<u32>, pages: Option<Vec<u32>>, skip_text: Option<bool>) -> Result<u64, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    let pc = doc.get_pages().len() as u32;
    ocr_runtime::start_document_ocr_job(doc_id, raw, pc, pages, skip_text.unwrap_or(false), lang.unwrap_or_else(|| "chi_sim+eng".into()), dpi.unwrap_or(220))
}

#[tauri::command]
fn ocr_job_status(job_id: u64) -> Result<ocr_runtime::OcrJobStatus, String> {
    ocr_runtime::ocr_job_status(job_id)
}

#[tauri::command]
fn ocr_cancel_job(job_id: u64) -> Result<(), String> {
    ocr_runtime::ocr_cancel_job(job_id)
}

#[tauri::command]
fn ocr_job_apply(state: State<AppState>, job_id: u64, doc_id: u64) -> Result<String, String> {
    ocr_runtime::take_and_apply_job_bytes(job_id, doc_id, |bytes| commit_bytes_return(&state, doc_id, bytes))
}


// ---------------------------------------------------------------- M9: Offline format conversions and OFD

#[tauri::command]
fn pdf_export_office(state: State<AppState>, doc_id: u64, kind: String, mode: String, save_path: String) -> Result<convert_offline::ConvertReport, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let pages = pdf_core::load(&raw).map_err(estr)?.get_pages().len();
    let out = match kind.as_str() {
        "docx" => pdf_core::openxml::export_docx(&raw, &mode).map_err(estr)?,
        "xlsx" => pdf_core::openxml::export_xlsx(&raw).map_err(estr)?,
        "pptx" => pdf_core::openxml::export_pptx(&raw).map_err(estr)?,
        other => return Err(format!("不支持的导出格式: {other}")),
    };
    std::fs::write(&save_path, &out).map_err(estr)?;
    Ok(convert_offline::ConvertReport {
        output_path: save_path, page_count: pages, size_bytes: out.len() as u64,
        method: "pure-rust-openxml".into(), message: format!("已导出 {kind} 格式"),
    })
}

#[tauri::command]
async fn convert_files_batch(paths: Vec<String>, out_dir: String, prefer_pure: Option<bool>) -> Result<convert_offline::BatchConvertReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        Ok(convert_offline::convert_batch(&paths, &out_dir, prefer_pure.unwrap_or(false)))
    }).await.map_err(|e| format!("批量转换任务线程错误: {e}"))?
}

#[tauri::command]
async fn images_to_pdf_cmd(paths: Vec<String>, save_path: String, fit_a4: bool) -> Result<convert_offline::ConvertReport, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<convert_offline::ConvertReport, String> {
        let mut items = Vec::new();
        for p in &paths {
            let b = std::fs::read(p).map_err(|e| format!("读取图片 {p} 失败: {e}"))?;
            let name = std::path::Path::new(p).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            items.push((name, b));
        }
        let pdf = pdf_core::convert_v2::images_to_pdf(&items, fit_a4).map_err(estr)?;
        let pages = pdf_core::load(&pdf).map_err(estr)?.get_pages().len();
        std::fs::write(&save_path, &pdf).map_err(estr)?;
        Ok(convert_offline::ConvertReport {
            output_path: save_path, page_count: pages, size_bytes: pdf.len() as u64,
            method: "pure-rust-image".into(), message: format!("已将 {pages} 张图片合成 PDF"),
        })
    }).await.map_err(|e| format!("图片合成任务错误: {e}"))?
}

#[tauri::command]
async fn pdf_export_pages_images(state: State<'_, AppState>, doc_id: u64, out_dir: String, format: String, dpi: u32) -> Result<usize, String> {
    let raw = doc_bytes(&state, doc_id)?;
    tauri::async_runtime::spawn_blocking(move || convert_offline::export_pdf_pages_images(&raw, &out_dir, &format, dpi))
        .await.map_err(|e| format!("导出页图任务错误: {e}"))?
}

#[tauri::command]
async fn html_or_txt_to_pdf(input: String, save_path: String, mode: String) -> Result<convert_offline::ConvertReport, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<convert_offline::ConvertReport, String> {
        match mode.as_str() {
            "txt" => {
                let b = std::fs::read(&input).map_err(|e| format!("读取 TXT 失败: {e}"))?;
                let pdf = pdf_core::convert_v2::txt_to_pdf(&b, 11.0, 595.28, 841.89).map_err(estr)?;
                let pages = pdf_core::load(&pdf).map_err(estr)?.get_pages().len();
                std::fs::write(&save_path, &pdf).map_err(estr)?;
                Ok(convert_offline::ConvertReport {
                    output_path: save_path, page_count: pages, size_bytes: pdf.len() as u64,
                    method: "pure-rust-txt".into(), message: "TXT 已转换为 PDF".into(),
                })
            }
            "html" | "url" => {
                let is_url = mode == "url";
                if let Ok(rep) = convert_offline::html_or_url_via_edge(&input, &save_path, is_url, 45) {
                    return Ok(rep);
                } else if is_url {
                    return convert_offline::html_or_url_via_edge(&input, &save_path, true, 45);
                } else {
                    // Pure Rust HTML fallback when Edge unavailable
                    let b = std::fs::read(&input).map_err(|e| format!("读取 HTML 失败: {e}"))?;
                    let pdf = pdf_core::convert_v2::html_to_text_pdf(&b, 11.0).map_err(estr)?;
                    let pages = pdf_core::load(&pdf).map_err(estr)?.get_pages().len();
                    std::fs::write(&save_path, &pdf).map_err(estr)?;
                    Ok(convert_offline::ConvertReport {
                        output_path: save_path, page_count: pages, size_bytes: pdf.len() as u64,
                        method: "pure-rust-html".into(), message: "HTML 已通过纯 Rust 排版转换为 PDF".into(),
                    })
                }
            }
            _ => Err(format!("不支持的输入模式: {mode}")),
        }
    }).await.map_err(|e| format!("网页/文本转换任务错误: {e}"))?
}

#[tauri::command]
async fn ofd_convert_cmd(state: State<'_, AppState>, direction: String, input_path: Option<String>, doc_id: Option<u64>, save_path: String) -> Result<convert_offline::ConvertReport, String> {
    let raw = match (direction.as_str(), input_path, doc_id) {
        ("ofd_to_pdf", Some(inp), _) => std::fs::read(&inp).map_err(|e| format!("读取 OFD 失败: {e}"))?,
        ("pdf_to_ofd", _, Some(did)) => doc_bytes(&state, did)?,
        _ => return Err("OFD 转换参数不完整".into()),
    };
    tauri::async_runtime::spawn_blocking(move || -> Result<convert_offline::ConvertReport, String> {
        match direction.as_str() {
            "ofd_to_pdf" => {
                let pdf = pdf_core::ofd::ofd_to_pdf(&raw)?;
                let pages = pdf_core::load(&pdf).map_err(estr)?.get_pages().len();
                std::fs::write(&save_path, &pdf).map_err(estr)?;
                Ok(convert_offline::ConvertReport {
                    output_path: save_path, page_count: pages, size_bytes: pdf.len() as u64,
                    method: "ofd-to-pdf".into(), message: format!("OFD 已转换为 {pages} 页 PDF"),
                })
            }
            _ => {
                let ofd = pdf_core::ofd::pdf_to_ofd(&raw)?;
                // Count pages from OFD Document.xml or original pdf
                let d = pdf_core::load(&raw).map_err(estr)?;
                let pages = d.get_pages().len();
                std::fs::write(&save_path, &ofd).map_err(estr)?;
                Ok(convert_offline::ConvertReport {
                    output_path: save_path, page_count: pages, size_bytes: ofd.len() as u64,
                    method: "pdf-to-ofd".into(), message: format!("PDF 已转换为 GB/T 33190 OFD（{pages} 页）"),
                })
            }
        }
    }).await.map_err(|e| format!("OFD 转换任务错误: {e}"))?
}

#[tauri::command]
fn open_ofd_as_pdf(state: State<AppState>, path: String, password: Option<String>) -> Result<OpenResult, String> {
    let ofd_bytes = std::fs::read(&path).map_err(|e| format!("读取 OFD 文件失败: {e}"))?;
    let pdf_bytes = pdf_core::ofd::ofd_to_pdf(&ofd_bytes)?;
    let id = state.counter.fetch_add(1, Ordering::SeqCst) + 1;
    let (mut res, entry) = open_bytes_result(id, pdf_bytes, password.as_deref())?;
    res.info.title = format!("{}（OFD 已转 PDF）", res.info.title);
    state.docs.lock().unwrap().insert(id, entry);
    Ok(res)
}


// ---------------------------------------------------------------- M10: PAdES signatures, JS sandbox, Action Wizard

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PadesSignCommandResult {
    base64: String,
    output_path: String,
    page_count: usize,
    signer_cn: String,
    thumbprint: String,
}

#[tauri::command]
async fn pdf_pades_sign(state: State<'_, AppState>, doc_id: u64, save_path: Option<String>, req: cng_sign::PadesSignRequest) -> Result<PadesSignCommandResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let (signed_bytes, page_count, signer_cn, thumbprint) = tauri::async_runtime::spawn_blocking(move || -> Result<(Vec<u8>, usize, String, String), String> {
        let (pdf, info) = cng_sign::sign_pdf_with_cng(&raw, &req)?;
        let pages = pdf_core::load(&pdf).map_err(|e| e.to_string())?.get_pages().len();
        Ok((pdf, pages, info.subject_cn, info.thumbprint_sha1))
    }).await.map_err(|e| format!("PAdES 签名工作线程错误: {e}"))??;

    let out_path_str = save_path.unwrap_or_default();
    if !out_path_str.is_empty() {
        std::fs::write(&out_path_str, &signed_bytes).map_err(|e| format!("保存签名 PDF 到磁盘失败: {e}"))?;
    }
    let b64 = commit_bytes_return(&state, doc_id, signed_bytes)?;
    Ok(PadesSignCommandResult { base64: b64, output_path: out_path_str, page_count, signer_cn, thumbprint })
}

fn write_file_atomic_replace(path: &str, bytes: &[u8]) -> Result<(), String> {
    let target = std::path::Path::new(path);
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() { std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?; }
    }
    let tmp = target.with_extension(format!("pdfstudio-tmp-{}", std::process::id()));
    std::fs::write(&tmp, bytes).map_err(|e| format!("写入临时文件失败: {e}"))?;
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" { fn MoveFileExW(existing: *const u16, new_path: *const u16, flags: u32) -> i32; }
        let from: Vec<u16> = tmp.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let to: Vec<u16> = target.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        // MOVEFILE_REPLACE_EXISTING (1) | MOVEFILE_WRITE_THROUGH (8)
        let ok = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0x9) };
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("替换目标文件失败: {err}"));
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::fs::rename(&tmp, target).map_err(|e| { let _ = std::fs::remove_file(&tmp); format!("重命名临时文件失败: {e}") })?;
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LinearizeSaveResult {
    output_path: String,
    page_count: usize,
    original_size: usize,
    output_size: usize,
}

#[tauri::command]
async fn pdf_linearize_save(state: State<'_, AppState>, doc_id: u64, save_path: String) -> Result<LinearizeSaveResult, String> {
    if save_path.trim().is_empty() { return Err("缺少输出文件路径".into()); }
    let raw = doc_bytes(&state, doc_id)?;
    let orig_len = raw.len();
    let out_bytes = tauri::async_runtime::spawn_blocking(move || {
        pdf_core::linearize::linearize_pdf_bytes(&raw).map_err(|e| format!("线性化失败: {e}"))
    }).await.map_err(|e| format!("线性化工作线程错误: {e}"))??;
    let doc = pdf_core::load(&out_bytes).map_err(|e| e.to_string())?;
    let page_count = doc.get_pages().len();
    write_file_atomic_replace(&save_path, &out_bytes)?;
    Ok(LinearizeSaveResult { output_path: save_path, page_count, original_size: orig_len, output_size: out_bytes.len() })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LtvArchiveCommandResult {
    base64: String,
    output_path: String,
    certs_archived: usize,
    crls_archived: usize,
}

#[tauri::command]
async fn pdf_ltv_archive(state: State<'_, AppState>, doc_id: u64, save_path: Option<String>) -> Result<LtvArchiveCommandResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let (out_bytes, n_certs, n_crls) = tauri::async_runtime::spawn_blocking(move || -> Result<(Vec<u8>, usize, usize), String> {
        pdf_core::tsa::add_ltv_dss_incremental(&raw, &[], &[], true)
    }).await.map_err(|e| format!("LTV 归档工作线程错误: {e}"))??;

    let out_path_str = save_path.unwrap_or_default();
    if !out_path_str.is_empty() {
        write_file_atomic_replace(&out_path_str, &out_bytes)?;
    }
    let b64 = commit_bytes_return(&state, doc_id, out_bytes)?;
    Ok(LtvArchiveCommandResult { base64: b64, output_path: out_path_str, certs_archived: n_certs, crls_archived: n_crls })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DocTimestampCommandResult {
    base64: String,
    output_path: String,
    page_count: usize,
    tsa_subject_cn: String,
    gen_time_text: String,
    serial_hex: String,
}

#[tauri::command]
async fn pdf_doc_timestamp(state: State<'_, AppState>, doc_id: u64, save_path: Option<String>, tsa_url: String, ltv_archive: Option<bool>) -> Result<DocTimestampCommandResult, String> {
    let tsa_trim = tsa_url.trim().to_string();
    if tsa_trim.is_empty() { return Err("请填写 RFC 3161 TSA 服务器地址".into()); }
    let raw = doc_bytes(&state, doc_id)?;
    let do_ltv = ltv_archive.unwrap_or(true);
    let (out_bytes, tv) = tauri::async_runtime::spawn_blocking(move || -> Result<(Vec<u8>, pdf_core::tsa::TimestampVerify), String> {
        let mut base = raw;
        if do_ltv {
            let (b, _nc, _nr) = pdf_core::tsa::add_ltv_dss_incremental(&base, &[], &[], true)?;
            base = b;
        }
        pdf_core::tsa::add_doc_timestamp_incremental(&base, |region| {
            pdf_core::tsa::fetch_timestamp_token_for_data(&tsa_trim, region, 15_000)
        })
    }).await.map_err(|e| format!("文档时间戳工作线程错误: {e}"))??;

    let out_path_str = save_path.unwrap_or_default();
    if !out_path_str.is_empty() {
        write_file_atomic_replace(&out_path_str, &out_bytes)?;
    }
    let page_count = pdf_core::load(&out_bytes).map_err(|e| e.to_string())?.get_pages().len();
    let b64 = commit_bytes_return(&state, doc_id, out_bytes)?;
    Ok(DocTimestampCommandResult {
        base64: b64, output_path: out_path_str, page_count,
        tsa_subject_cn: tv.tsa_subject_cn, gen_time_text: tv.gen_time_text, serial_hex: tv.serial_hex,
    })
}

#[tauri::command]
fn pdf_list_store_certs() -> Result<Vec<cng_sign::StoreCertInfo>, String> {
    cng_sign::list_my_store_certs()
}

#[tauri::command]
fn pdf_gen_self_signed_cert(cn_name: String) -> Result<String, String> {
    cng_sign::generate_self_signed_cert_cn(&cn_name)
}

#[tauri::command]
fn pdf_pades_verify(state: State<AppState>, doc_id: u64) -> Result<Vec<pdf_core::pades::PadesSigVerify>, String> {
    let raw = doc_bytes(&state, doc_id)?;
    Ok(pdf_core::pades::verify_pades_signatures(&raw))
}

#[tauri::command]
fn pdf_pades_verify_file(path: String) -> Result<Vec<pdf_core::pades::PadesSigVerify>, String> {
    let raw = std::fs::read(&path).map_err(|e| format!("读取文件失败: {e}"))?;
    Ok(pdf_core::pades::verify_pades_signatures(&raw))
}

#[tauri::command]
fn pdf_js_list_scripts(state: State<AppState>, doc_id: u64) -> Result<Vec<pdf_core::pdfjs_extract::PdfJsScript>, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    Ok(pdf_core::pdfjs_extract::extract_pdf_js_scripts(&doc))
}

#[tauri::command]
async fn pdf_js_run(state: State<'_, AppState>, doc_id: u64, code: String, target_field: Option<String>) -> Result<js_sandbox::JsRunResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let doc = pdf_core::load(&raw).map_err(estr)?;
    let fields = pdf_core::forms::list_form_fields(&doc);
    let mut fmap = serde_json::Map::new();
    for f in fields {
        if !f.name.is_empty() {
            fmap.entry(f.name).or_insert_with(|| serde_json::json!({
                "value": f.value, "readonly": f.read_only, "required": f.required, "multiline": f.multiline, "kind": f.kind,
            }));
        }
    }
    let pc = doc.get_pages().len() as u32;
    let info_title = pdf_core::info(&doc).title;
    let model = serde_json::json!({
        "numPages": pc, "fields": fmap, "info": { "Title": info_title },
    }).to_string();
    let tf = target_field.unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || js_sandbox::run_js_sandbox(&code, &model, pc, &tf, 1500))
        .await.map_err(|e| format!("JS 沙箱线程错误: {e}"))
}

#[tauri::command]
fn pdf_js_apply_field_changes(state: State<AppState>, doc_id: u64, changes: Vec<js_sandbox::JsFieldChange>) -> Result<String, String> {
    let raw = doc_bytes(&state, doc_id)?;
    let mut doc = pdf_core::load(&raw).map_err(estr)?;
    let items: Vec<pdf_core::forms::FieldSetItem> = changes.into_iter().map(|c| pdf_core::forms::FieldSetItem {
        name: c.name, value: c.value, widget_id: String::new(),
    }).collect();
    pdf_core::forms::set_form_values(&mut doc, &items)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(estr)?;
    commit_bytes_return(&state, doc_id, out)
}

// Action Wizard commands
#[tauri::command]
fn aw_catalog() -> Vec<action_wizard::StepCatalogItem> {
    action_wizard::step_catalog()
}

#[tauri::command]
fn aw_plan_save(plan: serde_json::Value, save_path: String) -> Result<(), String> {
    let mut parsed = action_wizard::parse_plan(&plan)?;
    action_wizard::scrub_secrets_in_plan(&mut parsed);
    let txt = serde_json::to_string_pretty(&parsed).map_err(|e| e.to_string())?;
    std::fs::write(&save_path, txt).map_err(|e| format!("写入动作文件失败: {e}"))
}

#[tauri::command]
fn aw_plan_load(path: String) -> Result<serde_json::Value, String> {
    let txt = std::fs::read_to_string(&path).map_err(|e| format!("读取动作文件失败: {e}"))?;
    let v: serde_json::Value = serde_json::from_str(&txt).map_err(|e| format!("动作 JSON 解析失败: {e}"))?;
    let parsed = action_wizard::parse_plan(&v)?;
    serde_json::to_value(parsed).map_err(|e| e.to_string())
}

#[tauri::command]
fn aw_batch_start(plan: serde_json::Value, files: Vec<String>, out_dir: String, output_suffix: Option<String>, overwrite_original: Option<bool>, runtime_password: Option<String>) -> Result<u64, String> {
    let parsed = action_wizard::parse_plan(&plan)?;
    let suffix = output_suffix.unwrap_or_else(|| parsed.output_suffix.clone());
    action_wizard::start_action_batch(parsed, files, out_dir, suffix, overwrite_original.unwrap_or(false), runtime_password)
}

#[tauri::command]
fn aw_batch_status(job_id: u64) -> Result<action_wizard::ActionBatchStatus, String> {
    action_wizard::get_action_batch_status(job_id)
}

#[tauri::command]
fn aw_batch_pause(job_id: u64, paused: bool) -> Result<(), String> {
    action_wizard::set_batch_pause(job_id, paused)
}

#[tauri::command]
fn aw_batch_cancel(job_id: u64) -> Result<(), String> {
    action_wizard::cancel_batch(job_id)
}

#[tauri::command]
fn aw_batch_export_csv(job_id: u64, save_path: String) -> Result<u64, String> {
    action_wizard::export_batch_csv(job_id, &save_path)
}

#[tauri::command]
fn aw_list_folder_files(dir_path: String) -> Result<Vec<String>, String> {
    action_wizard::list_pdf_files_in_dir(&dir_path)
}

fn pdfium_dll_path() -> Option<PathBuf> {
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            cands.push(dir.join("pdfium.dll"));
        }
    }
    cands.push(PathBuf::from("pdfium.dll"));
    cands.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("pdfium/bin/pdfium.dll"));
    cands.push(PathBuf::from("src-tauri/pdfium/bin/pdfium.dll"));
    cands.into_iter().find(|p| p.exists())
}

#[tauri::command]
fn pdfium_ready() -> bool {
    // Never construct a temporary Pdfium here: pdfium-render's Pdfium::drop calls FPDF_DestroyLibrary(),
    // which destroys the process-wide PDFium library shared with render workers and pdfium_engine.
    pdfium_engine::shared_pdfium().is_ok()
}

enum RenderJob {
    Render {
        doc_id: u64,
        bytes: Vec<u8>,
        page: u16,
        w: i32,
        h: i32,
        reply: std::sync::mpsc::Sender<Result<String, String>>,
    },
    Text {
        doc_id: u64,
        bytes: Vec<u8>,
        page: u16,
        reply: std::sync::mpsc::Sender<Result<String, String>>,
    },
    Find {
        doc_id: u64,
        bytes: Vec<u8>,
        query: String,
        reply: std::sync::mpsc::Sender<Result<Vec<u32>, String>>,
    },
}

static RENDER_TX: OnceLock<crossbeam_channel::Sender<RenderJob>> = OnceLock::new();

fn fnv(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn ensure_doc(
    pdf: Option<&'static Pdfium>,
    cache: &mut Option<(u64, u64, PdfDocument<'static>)>,
    doc_id: u64,
    bytes: &[u8],
) -> Result<(), String> {
    let pdf = pdf.ok_or("PDFium 未加载（缺少 pdfium.dll）")?;
    let hash = fnv(bytes);
    let need = match cache.as_ref() {
        Some((id, h2, _)) => !(*id == doc_id && *h2 == hash),
        None => true,
    };
    if need {
        let doc = pdf.load_pdf_from_byte_vec(bytes.to_vec(), None).map_err(|e| e.to_string())?;
        *cache = Some((doc_id, hash, doc));
    }
    Ok(())
}

fn render_one(
    pdf: Option<&'static Pdfium>,
    cache: &mut Option<(u64, u64, PdfDocument<'static>)>,
    doc_id: u64,
    bytes: &[u8],
    page: u16,
    w: i32,
    h: i32,
) -> Result<String, String> {
    ensure_doc(pdf, cache, doc_id, bytes)?;
    let doc = &cache.as_ref().unwrap().2;
    let pages = doc.pages();
    let pg = pages.get(page).map_err(|e| e.to_string())?;
    let cfg = PdfRenderConfig::new()
        .set_target_width(w.max(1))
        .set_target_height(h.max(1));
    let bmp = pg.render_with_config(&cfg).map_err(|e| e.to_string())?;
    let img = bmp.as_image();
    let mut buf: Vec<u8> = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(B64.encode(&buf))
}

fn render_worker(rx: crossbeam_channel::Receiver<RenderJob>) {
    // Use the single process-wide Pdfium instance (no extra FPDF_InitLibrary / leaked duplicate bindings).
    let pdf: Option<&'static Pdfium> = pdfium_engine::shared_pdfium().ok();
    let mut cache: Option<(u64, u64, PdfDocument<'static>)> = None;
    while let Ok(job) = rx.recv() {
        // Serialize all PDFium calls across render workers and pdfium_engine (PDFium is not reentrant thread-safe).
        let _pdf_guard = pdfium_engine::PDFIUM_OP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        match job {
            RenderJob::Render { doc_id, bytes, page, w, h, reply } => {
                let out = render_one(pdf, &mut cache, doc_id, &bytes, page, w, h);
                let _ = reply.send(out);
            }
            RenderJob::Text { doc_id, bytes, page, reply } => {
                let out = (|| -> Result<String, String> {
                    ensure_doc(pdf, &mut cache, doc_id, &bytes)?;
                    let doc = &cache.as_ref().unwrap().2;
                    let pages = doc.pages();
                    let pg = pages.get(page).map_err(|e| e.to_string())?;
                    let t = pg.text().map_err(|e| e.to_string())?;
                    let s = t.all();
                    Ok(s)
                })();
                let _ = reply.send(out);
            }
            RenderJob::Find { doc_id, bytes, query, reply } => {
                let out = (|| -> Result<Vec<u32>, String> {
                    ensure_doc(pdf, &mut cache, doc_id, &bytes)?;
                    let doc = &cache.as_ref().unwrap().2;
                    let pages = doc.pages();
                    let ql = query.to_lowercase();
                    let mut hits: Vec<u32> = Vec::new();
                    for i in 0..pages.len() {
                        if let Ok(pg) = pages.get(i) {
                            if let Ok(t) = pg.text() {
                                if t.all().to_lowercase().contains(&ql) {
                                    hits.push(i as u32 + 1);
                                }
                            }
                        }
                    }
                    Ok(hits)
                })();
                let _ = reply.send(out);
            }
        }
    }
}

fn render_tx() -> &'static crossbeam_channel::Sender<RenderJob> {
    RENDER_TX.get_or_init(|| {
        let (tx, rx) = crossbeam_channel::unbounded();
        let n = std::thread::available_parallelism().map(|v| v.get()).unwrap_or(4).min(4).max(2);
        for _ in 0..n {
            let rx2 = rx.clone();
            std::thread::spawn(move || render_worker(rx2));
        }
        tx
    })
}

fn doc_bytes(state: &State<AppState>, doc_id: u64) -> Result<Vec<u8>, String> {
    let docs = state.docs.lock().unwrap();
    doc_state::map_bytes(&docs, doc_id)
}

#[tauri::command]
fn render_page_png(state: State<AppState>, doc_id: u64, page_index: u16, target_width: i32, target_height: i32) -> Result<String, String> {
    let bytes = doc_bytes(&state, doc_id)?;
    let (tx, rx) = std::sync::mpsc::channel();
    render_tx()
        .send(RenderJob::Render { doc_id, bytes, page: page_index, w: target_width, h: target_height, reply: tx })
        .map_err(|e| e.to_string())?;
    rx.recv().map_err(|e| e.to_string())?
}

#[tauri::command]
fn render_pages_png(state: State<AppState>, doc_id: u64, jobs: Vec<(u16, i32, i32)>) -> Result<Vec<Option<String>>, String> {
    let bytes = doc_bytes(&state, doc_id)?;
    let tx = render_tx();
    let mut rxs = Vec::with_capacity(jobs.len());
    for (page, w, h) in jobs {
        let (rtx, rrx) = std::sync::mpsc::channel();
        tx.send(RenderJob::Render { doc_id, bytes: bytes.clone(), page, w, h, reply: rtx })
            .map_err(|e| e.to_string())?;
        rxs.push(rrx);
    }
    let mut out = Vec::with_capacity(rxs.len());
    for rrx in rxs {
        out.push(rrx.recv().ok().and_then(|r| r.ok()));
    }
    Ok(out)
}

fn prune_thumb_cache(dir: &std::path::Path, max_files: usize) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        let mut entries: Vec<(std::time::SystemTime, std::path::PathBuf)> = rd
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let p = e.path();
                let m = e.metadata().ok()?;
                if m.is_file() { Some((m.modified().ok()?, p)) } else { None }
            })
            .collect();
        if entries.len() > max_files {
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            let keep = max_files * 3 / 4;
            let del = entries.len().saturating_sub(keep);
            for (_, p) in entries.into_iter().take(del) {
                let _ = std::fs::remove_file(p);
            }
        }
    }
}

#[tauri::command]
fn render_thumb_png(state: State<AppState>, doc_id: u64, page: u16, w: i32, h: i32) -> Result<String, String> {
    let bytes = doc_bytes(&state, doc_id)?;
    let hash = fnv(&bytes);
    let dir = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir())
        .join("PDFStudio")
        .join("thumbcache");
    let file = dir.join(format!("{hash:x}_{page}_{w}x{h}.png"));
    if let Ok(data) = std::fs::read(&file) {
        return Ok(B64.encode(&data));
    }
    let (tx, rx) = std::sync::mpsc::channel();
    render_tx()
        .send(RenderJob::Render { doc_id, bytes, page, w, h, reply: tx })
        .map_err(|e| e.to_string())?;
    let b64 = rx.recv().map_err(|e| e.to_string())??;
    if let Ok(raw) = B64.decode(b64.as_bytes()) {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(&file, raw);
        prune_thumb_cache(&dir, 500);
    }
    Ok(b64)
}

#[tauri::command]
fn pdfium_page_text(state: State<AppState>, doc_id: u64, page_index: u16) -> Result<String, String> {
    let bytes = doc_bytes(&state, doc_id)?;
    let (tx, rx) = std::sync::mpsc::channel();
    render_tx()
        .send(RenderJob::Text { doc_id, bytes, page: page_index, reply: tx })
        .map_err(|e| e.to_string())?;
    rx.recv().map_err(|e| e.to_string())?
}

#[tauri::command]
fn page_text_geometry(state: State<AppState>, doc_id: u64, page_index: u16) -> Result<Vec<pdfium_engine::CharBox>, String> {
    let bytes = doc_bytes(&state, doc_id)?;
    pdfium_engine::page_char_boxes(&bytes, page_index as u32)
}

#[tauri::command]
fn search_text_precise(state: State<AppState>, doc_id: u64, query: String, case_sensitive: Option<bool>, whole_word: Option<bool>) -> Result<Vec<pdfium_engine::SearchHit>, String> {
    let bytes = doc_bytes(&state, doc_id)?;
    pdfium_engine::search_all_pages(&bytes, &query, case_sensitive.unwrap_or(false), whole_word.unwrap_or(false))
}

#[tauri::command]
fn pdfium_find(state: State<AppState>, doc_id: u64, query: String) -> Result<Vec<u32>, String> {
    let bytes = doc_bytes(&state, doc_id)?;
    let (tx, rx) = std::sync::mpsc::channel();
    render_tx()
        .send(RenderJob::Find { doc_id, bytes, query, reply: tx })
        .map_err(|e| e.to_string())?;
    rx.recv().map_err(|e| e.to_string())?
}

#[tauri::command]
fn startup_file() -> Option<String> {
    extract_openable_files(&std::env::args().collect::<Vec<_>>(), &std::env::current_dir().unwrap_or_default().to_string_lossy())
        .into_iter()
        .next()
}

fn extract_openable_files(args: &[String], cwd: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for a in args {
        if a.is_empty() || a.starts_with('-') {
            continue;
        }
        let p = PathBuf::from(a);
        let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        if ext != "pdf" && ext != "ofd" {
            continue;
        }
        let full = if p.is_absolute() { p } else { PathBuf::from(cwd).join(p) };
        if full.is_file() {
            let s = full.to_string_lossy().to_string();
            if !out.contains(&s) {
                out.push(s);
            }
        }
    }
    out
}

#[tauri::command]
fn pdf_replace_pages_from_file(
    state: State<AppState>,
    doc_id: u64,
    other_path: String,
    from: u32,
    to: u32,
    other_from: u32,
) -> Result<String, String> {
    let ob = std::fs::read(&other_path).map_err(estr)?;
    let other = pdf_core::load(&ob).map_err(estr)?;
    let bytes = doc_bytes(&state, doc_id)?;
    let base = pdf_core::load(&bytes).map_err(estr)?;
    let replaced = pdf_core::pro::replace_pages(base, other, from, to, other_from).map_err(estr)?;
    let out = pdf_core::save_to_bytes(&replaced).map_err(estr)?;
    let mut docs = state.docs.lock().unwrap();
    doc_state::commit_map_bytes(&mut docs, doc_id, out.clone())?;
    Ok(encode(&out))
}

#[cfg(target_os = "windows")]
fn enable_webview_pinch_zoom(webview: &tauri::WebviewWindow) {
    use std::ffi::c_void;
    type QueryInterfaceFn = unsafe extern "system" fn(*mut c_void, *const u8, *mut *mut c_void) -> i32;
    type GetPinchFn = unsafe extern "system" fn(*mut c_void, *mut i32) -> i32;
    type SetPinchFn = unsafe extern "system" fn(*mut c_void, i32) -> i32;
    type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;

    #[repr(align(4))]
    struct AlignedIid([u8; 16]);
    // IID_ICoreWebView2Settings5 = {183e7052-1d03-43a0-ab99-98e043b66b39}
    let iid = AlignedIid([
        0x52, 0x70, 0x3e, 0x18, 0x03, 0x1d, 0xa0, 0x43,
        0xab, 0x99, 0x98, 0xe0, 0x43, 0xb6, 0x6b, 0x39,
    ]);

    let dispatch = webview.with_webview(move |pwv| unsafe {
        let run = || -> Result<String, String> {
            let controller = pwv.controller();
            let webview = controller.CoreWebView2().map_err(|e| format!("CoreWebView2: {e}"))?;
            let settings = webview.Settings().map_err(|e| format!("Settings: {e}"))?;
            if std::mem::size_of_val(&settings) != std::mem::size_of::<*mut c_void>() {
                return Err("unexpected settings wrapper size".into());
            }
            let raw_settings = std::ptr::read(&settings as *const _ as *const *mut c_void);
            if raw_settings.is_null() {
                return Err("null settings pointer".into());
            }
            let vt = *(raw_settings as *mut *mut *mut c_void);
            if vt.is_null() {
                return Err("null settings vtable".into());
            }
            let qi: QueryInterfaceFn = std::mem::transmute(*vt);
            let mut s5: *mut c_void = std::ptr::null_mut();
            let hr_qi = qi(raw_settings, iid.0.as_ptr(), &mut s5);
            if hr_qi < 0 || s5.is_null() {
                return Err(format!("QI Settings5 failed hr={hr_qi}"));
            }
            let vt5 = *(s5 as *mut *mut *mut c_void);
            if vt5.is_null() {
                return Err("null settings5 vtable".into());
            }
            let get_fn: GetPinchFn = std::mem::transmute(*vt5.add(29));
            let set_fn: SetPinchFn = std::mem::transmute(*vt5.add(30));
            let rel: ReleaseFn = std::mem::transmute(*vt5.add(2));
            let mut before: i32 = -1;
            let _ = get_fn(s5, &mut before);
            let hr_set = set_fn(s5, 1);
            let mut after: i32 = -1;
            let _ = get_fn(s5, &mut after);
            rel(s5);
            if hr_set < 0 || after != 1 {
                return Err(format!("SetIsPinchZoomEnabled failed hr={hr_set} after={after}"));
            }
            Ok(format!("IsPinchZoomEnabled before={before} after={after}"))
        };
        match run() {
            Ok(msg) => eprintln!("pdf-studio native pinch zoom ok: {msg}"),
            Err(e) => eprintln!("pdf-studio native pinch zoom failed: {e}"),
        }
    });
    if let Err(e) = dispatch {
        eprintln!("pdf-studio native pinch zoom dispatch failed: {e}");
    }
}

fn main() {
    cli_batch::exit_if_cli();
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.unminimize();
                let _ = win.show();
                let _ = win.set_focus();
            }
            let files = extract_openable_files(&args, &cwd);
            if !files.is_empty() {
                let _ = app.emit("open-pdf-files", files);
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState {
            docs: Mutex::new(HashMap::new()),
            counter: AtomicU64::new(0),
        })
        .setup(|app| {
            #[cfg(target_os = "windows")]
            if let Some(win) = app.get_webview_window("main") {
                enable_webview_pinch_zoom(&win);
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            open_document,
            unlock_document,
            remove_password,
            undo_document,
            redo_document,
            get_document_state,
            rotate_pages,
            delete_pages,
            reorder_pages,
            merge_document,
            extract_pages_to,
            save_document,
            get_text,
            set_metadata,
            watermark,
            crop_pages,
            optimize,
            redact,
            redact_content,
            set_metadata_xmp,
            add_outline,
            fill_form,
            insert_document,
            split_to,
            save_document_ex,
            prep_pdfa,
            read_file_base64,
            insert_blank_page,
            export_text,
            add_attachment,
            compare_documents,
            add_form_field,
            add_layer,
            add_layer_text,
            batch_process,
            enable_portfolio,
            add_header_footer,
            edit_text,
            add_text_content,
            whiteout,
            pdfa_check,
            analyze_text_runs,
            edit_text_run,
            analyze_images,
            replace_image,
            move_image,
            edit_text_run_reflow,
            reflow_edit_run,
            analyze_shapes,
            delete_shape,
            recolor_shape,
            move_shape,
            add_image_stamp,
            sign_document,
            verify_document,
            ocr_page,
            pdfium_ready,
            render_page_png,
            render_pages_png,
            render_thumb_png,
            pdfium_page_text,
            pdfium_find,
            page_text_geometry,
            search_text_precise,
            get_pdf_annots,
            pdf_annot_add,
            pdf_annot_update,
            pdf_annot_delete,
            pdf_annot_reply,
            pdf_annots_commit_session,
            pdf_annots_import_xfdf,
            pdf_annots_export_xfdf,
            pdf_annots_export_summary,
            pdf_flatten_annots,
            outline_get,
            pdf_outline_add,
            pdf_outline_update,
            pdf_outline_delete,
            pdf_list_text_objects,
            pdf_replace_text_objects,
            pdf_list_visual_objects,
            pdf_edit_visual_object,
            pdf_add_shape_rect,
            pdf_replace_image_object,
            pdf_extract_image_object,
            watermark_advanced_cmd,
            header_footer_v2_cmd,
            bates_numbering_cmd,
            pdf_apply_redaction,
            redact_keyword_rects,
            pdf_form_fields,
            pdf_form_set_values,
            pdf_form_reset,
            pdf_form_add_field,
            pdf_form_update,
            pdf_form_delete,
            pdf_form_tab_order,
            pdf_form_export_xfdf,
            pdf_form_import_xfdf,
            pdf_form_export_csv,
            pdf_form_import_csv,
            pdf_list_ocgs,
            pdf_set_ocg_visibility,
            pdf_create_ocg_cmd,
            pdf_list_attachments,
            pdf_extract_attachment_to,
            pdf_open_attachment_external,
            pdf_add_attachments_cmd,
            pdf_delete_attachment,
            pdf_get_page_boxes,
            pdf_set_page_box,
            pdf_resize_pages,
            pdf_split_halves,
            merge_files_to_pdf,
            pdf_compare_text_report,
            pdf_compare_visual_page,
            pdf_compare_export_text_pdf,
            pdf_compare_export_visual_pdf,
            pdf_measure_geometry,
            pdf_measure_calibrate,
            optimize_advanced,
            pdf_preflight,
            pdf_preflight_fix,
            pdf_preflight_export_pdf,
            ocr_start_job,
            ocr_job_status,
            ocr_cancel_job,
            ocr_job_apply,
            pdf_export_office,
            convert_files_batch,
            images_to_pdf_cmd,
            pdf_export_pages_images,
            html_or_txt_to_pdf,
            ofd_convert_cmd,
            open_ofd_as_pdf,
            pdf_pades_sign,
            pdf_linearize_save,
            pdf_doc_timestamp,
            latex_tools::latex_toolchain_status,
            latex_tools::pdf_latex_compile,
            latex_tools::pdf_latex_synctex_inverse,
            latex_tools::pdf_latex_synctex_forward,
            latex_tools::pdf_insert_latex_shapes,
            latex_tools::pdf_export_latex,
            latex_tools::pdf_latex_write_source,
            latex_tools::pdf_import_formula_source,
            pdf_ltv_archive,
            pdf_list_store_certs,
            pdf_gen_self_signed_cert,
            pdf_pades_verify,
            pdf_pades_verify_file,
            pdf_js_list_scripts,
            pdf_js_run,
            pdf_js_apply_field_changes,
            aw_catalog,
            aw_plan_save,
            aw_plan_load,
            aw_batch_start,
            aw_batch_status,
            aw_batch_pause,
            aw_batch_cancel,
            aw_batch_export_csv,
            aw_list_folder_files,
            startup_file,
            pdf_replace_pages_from_file,
            pdf_reverse_pages,
            pdf_interleave_merge,
            pdf_page_background,
            pdf_set_page_labels,
            pdf_auto_bookmarks,
            pdf_get_doc_base64,
            close_document,
            pdf_annot_export_csv,
            pdf_find_replace_preview,
            pdf_find_replace_apply,
            pdf_page_background_image,
            pdf_list_links,
            pdf_add_link,
            pdf_update_link,
            pdf_delete_link,
            pdf_inspect_document,
            pdf_apply_inspect_clean,
            pdf_annot_export_xlsx,
            pdf_reflow_blocks,
            pdf_detect_form_fields,
            pdf_create_detected_form_fields,
            pdf_export_extra_format,
            pdf_create_doc_from_image,
            hotfolder_start,
            hotfolder_stop,
            hotfolder_status,
            pdf_assoc::pdf_register_open_with,
            pdf_assoc::pdf_unregister_open_with,
            pdf_assoc::pdf_open_with_status,
        ])
        .run(tauri::generate_context!())
        .expect("error while running PDF Studio");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_tessdata_prefers_first_complete_dir() {
        let base = std::env::temp_dir().join(format!("pdfstudio_tess_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let only_chi = base.join("only_chi");
        let both1 = base.join("both1");
        let both2 = base.join("both2");
        for d in [&only_chi, &both1, &both2] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(only_chi.join("chi_sim.traineddata"), b"x").unwrap();
        for d in [&both1, &both2] {
            std::fs::write(d.join("chi_sim.traineddata"), b"x").unwrap();
            std::fs::write(d.join("eng.traineddata"), b"x").unwrap();
        }
        let found = find_chinese_tessdata_in(&[only_chi, both1.clone(), both2]);
        assert_eq!(found, Some(both1));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn chinese_tessdata_returns_none_when_absent() {
        let dirs = vec![std::env::temp_dir().join(format!("pdfstudio_no_tessdata_{}", std::process::id()))];
        assert_eq!(find_chinese_tessdata_in(&dirs), None);
    }

    #[test]
    fn ocr_attempts_prioritize_chinese_then_fallback() {
        let attempts = ocr_attempts(Some(Path::new("C:\\tessdata")));
        assert_eq!(attempts.len(), 3);
        assert_eq!(attempts[0].0, "chi_sim+eng");
        assert_eq!(attempts[0].1, Some(PathBuf::from("C:\\tessdata")));
        assert_eq!(attempts[1].0, "chi_sim+eng");
        assert_eq!(attempts[1].1, None);
        assert_eq!(attempts[2].0, "eng");
        assert_eq!(attempts[2].1, None);

        let fallback = ocr_attempts(None);
        assert_eq!(fallback.len(), 2);
        assert_eq!(fallback[0], ("chi_sim+eng".to_string(), None));
        assert_eq!(fallback[1], ("eng".to_string(), None));
    }

    fn m1_sample_pdf() -> Vec<u8> {
        use lopdf::{dictionary, Document, Stream};
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
        let mut kids = Vec::new();
        for i in 0..2 {
            let data = format!("BT /F1 14 Tf 50 700 Td (Page {i}) Tj ET");
            let sid = doc.add_object(Stream::new(dictionary! {}, data.into_bytes()));
            let pid = doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => pages_id,
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
                "Contents" => sid,
            });
            kids.push(lopdf::Object::from(pid));
        }
        doc.objects.insert(pages_id, lopdf::Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 2 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        pdf_core::save_to_bytes(&doc).unwrap()
    }

    fn m1_enc_pdf(pw: &str) -> Vec<u8> {
        let mut doc = pdf_core::load(&m1_sample_pdf()).unwrap();
        pdf_core::encrypt(&mut doc, &pdf_core::EncryptOptions {
            user_password: pw.to_string(),
            owner_password: "owner".to_string(),
            ..Default::default()
        }).unwrap();
        pdf_core::save_to_bytes(&doc).unwrap()
    }

    #[test]
    fn m1_open_bytes_encrypted_states() {
        let enc = m1_enc_pdf("pw123");
        let (r0, e0) = open_bytes_result(1, enc.clone(), None).unwrap();
        assert!(r0.source_encrypted && !r0.unlocked && r0.info.encrypted);
        assert_eq!(e0.bytes, enc);
        assert!(open_bytes_result(2, enc.clone(), Some("bad-pw")).is_err());
        let (r1, e1) = open_bytes_result(3, enc, Some("pw123")).unwrap();
        assert!(r1.source_encrypted && r1.unlocked && !r1.info.encrypted);
        assert_eq!(r1.info.page_count, 2);
        assert!(!pdf_core::load(&e1.bytes).unwrap().is_encrypted());
    }

    #[test]
    fn m1_build_save_output_idempotent() {
        let plain = m1_sample_pdf();
        let opts = SaveOpts {
            allow_signed_rewrite: None,
            path: "unused.pdf".into(),
            annots: vec![Annotation {
                page: 1,
                kind: pdf_core::AnnKind::Rect,
                color: [1.0, 0.0, 0.0],
                opacity: 1.0,
                line_width: 2.0,
                rect: Some([10.0, 10.0, 40.0, 30.0]),
                line: None,
                points: None,
                text: None,
                pos: None,
                font_size: 10.0,
            }],
            flatten: false,
            encrypt: None,
            meta: Some(MetaIn { title: "T".into(), author: "A".into(), subject: "".into(), keywords: "".into() }),
        };
        let out1 = build_save_output(&plain, &opts).unwrap();
        let out2 = build_save_output(&plain, &opts).unwrap();
        let d1 = pdf_core::load(&out1).unwrap();
        let d2 = pdf_core::load(&out2).unwrap();
        let annots_count = |doc: &pdf_core::Document| -> usize {
            doc.get_pages().values().map(|id| {
                let arr = doc.get_object(*id).ok().and_then(|o| o.as_dict().ok())
                    .and_then(|d| d.get(b"Annots").ok())
                    .and_then(|o| match o {
                        lopdf::Object::Array(arr) => Some(arr.len()),
                        lopdf::Object::Reference(rid) => doc.get_object(*rid).ok().and_then(|x| x.as_array().ok()).map(|a| a.len()),
                        _ => None,
                    });
                arr.unwrap_or(0)
            }).sum()
        };
        assert_eq!(annots_count(&d1), 1);
        assert_eq!(annots_count(&d2), 1);
    }

    #[test]
    fn m3_pure_annot_bytes_workflow_and_undo_stack() {
        let base = m1_sample_pdf();
        let mut store: std::collections::HashMap<u64, doc_state::DocEntry> = std::collections::HashMap::new();
        store.insert(9, doc_state::DocEntry::new(base.clone(), false));
        let spec = pdf_core::annot_v2::NewAnnotSpec { page: 1, kind: "highlight".into(), text: "重点标注".into(), ..Default::default() };
        let (id, out1) = run_add_annot_bytes(&store.get(&9).unwrap().bytes, &spec).unwrap();
        doc_state::commit_map_bytes(&mut store, 9, out1).unwrap();
        assert_eq!(pdf_core::annot_v2::list_pdf_annots(&pdf_core::load(&store.get(&9).unwrap().bytes).unwrap()).len(), 1);
        // Undo restores base byte length and removes added annotation.
        store.get_mut(&9).unwrap().undo();
        assert_eq!(store.get(&9).unwrap().bytes, base);
        assert_eq!(pdf_core::annot_v2::list_pdf_annots(&pdf_core::load(&store.get(&9).unwrap().bytes).unwrap()).len(), 0);
        assert!(!id.is_empty());
    }

    #[test]
    fn m4_watermark_bates_and_keyword_redact_rects_pure() {
        let mut doc = pdf_core::load(&m1_sample_pdf()).unwrap();
        pdf_core::pro_edit::watermark_advanced(&mut doc, &pdf_core::pro_edit::WatermarkSpec {
            text: "内部机密".into(), pages: vec![], font_size: 36.0, opacity: 0.2, angle_deg: 30.0, color: [0.5, 0.5, 0.5], tile: false, behind: true,
        }).unwrap();
        pdf_core::pro_edit::bates_numbering(&mut doc, "A-", "", 1, 4, "bottom-center", 10.0).unwrap();
        let out = pdf_core::save_to_bytes(&doc).unwrap();
        let d = pdf_core::load(&out).unwrap();
        let t = pdf_core::extract_text(&d).join("\n");
        assert!(t.contains("内部机密") && t.contains("A-0001") && t.contains("A-0002"), "extracted: {t}");
    }

    #[test]
    fn m5_legacy_and_full_form_commands_preserve_and_fill() {
        let base = m1_sample_pdf();
        let mut doc = pdf_core::load(&base).unwrap();
        pdf_core::pro::add_form_field(&mut doc, 1, "agree", "checkbox", [60.0, 600.0, 16.0, 16.0], "0").unwrap();
        pdf_core::pro::add_form_field(&mut doc, 1, "name_cn", "text", [60.0, 550.0, 180.0, 24.0], "").unwrap();
        pdf_core::pro::add_form_field(&mut doc, 1, "city", "combo", [60.0, 500.0, 120.0, 22.0], "北京").unwrap();
        let infos0 = pdf_core::forms::list_form_fields(&doc);
        assert_eq!(infos0.len(), 3, "3 fields via legacy entry points");
        let saved = pdf_core::save_to_bytes(&doc).unwrap();
        let n = pdf_core::forms::set_form_values(&mut doc, &[
            pdf_core::forms::FieldSetItem { name: "name_cn".into(), value: "王小明".into(), widget_id: String::new() },
            pdf_core::forms::FieldSetItem { name: "city".into(), value: "上海".into(), widget_id: String::new() },
        ]).unwrap();
        assert_eq!(n, 2);
        let bytes = pdf_core::save_to_bytes(&doc).unwrap();
        let dl = pdf_core::load(&bytes).unwrap();
        let out = pdf_core::forms::list_form_fields(&dl);
        assert_eq!(out.iter().find(|f| f.name == "name_cn").unwrap().value, "王小明");
        assert_eq!(out.iter().find(|f| f.name == "city").unwrap().value, "上海");
        // Undo stack restores bytes before form set
        let mut store = std::collections::HashMap::new();
        store.insert(1u64, doc_state::DocEntry::new(saved.clone(), false));
        doc_state::commit_map_bytes(&mut store, 1, bytes.clone()).unwrap();
        store.get_mut(&1).unwrap().undo();
        assert_eq!(store.get(&1).unwrap().bytes.len(), saved.len());
    }

    #[allow(unused_imports)]
    use lopdf::dictionary;

    fn m6_write_tiny_pdf(path: &std::path::Path, page_count: usize) {
        let mut doc = lopdf::Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let mut kids = Vec::new();
        for i in 0..page_count {
            let data = "BT ET".to_string();
            let cid = doc.add_object(lopdf::Stream::new(lopdf::dictionary! {}, data.into_bytes()));
            let pid = doc.add_object(lopdf::dictionary! {
                "Type" => "Page", "Parent" => lopdf::Object::Reference(pages_id),
                "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
                "Resources" => lopdf::dictionary! {},
                "Contents" => lopdf::Object::Reference(cid),
            });
            let _ = i;
            kids.push(lopdf::Object::from(pid));
        }
        doc.objects.insert(pages_id, lopdf::Object::Dictionary(lopdf::dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => page_count as i64 }));
        let cat = doc.add_object(lopdf::dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        doc.save(path).unwrap();
    }

    #[test]
    fn m6_merge_multiple_pdfs_with_filename_bookmarks() {
        let dir = std::env::temp_dir().join(format!("pdfstudio_m6_merge_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("alpha.pdf");
        let b = dir.join("beta.pdf");
        m6_write_tiny_pdf(&a, 2);
        m6_write_tiny_pdf(&b, 3);
        let out = dir.join("merged.pdf");
        let n = merge_files_impl(&[a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned()], &out.to_string_lossy(), true).unwrap();
        assert_eq!(n, 5, "merged page count 2+3=5");
        let merged = pdf_core::load(&std::fs::read(&out).unwrap()).unwrap();
        assert_eq!(merged.get_pages().len(), 5);
        let ol = pdf_core::outline_v2::get_outline(&merged);
        assert_eq!(ol.len(), 2, "2 filename bookmarks");
        assert_eq!(ol[0].title, "alpha");
        assert_eq!(ol[0].page, 1);
        assert_eq!(ol[1].title, "beta");
        assert_eq!(ol[1].page, 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn m6_pdfium_respects_ocg_off_for_layer_visibility_pixels() {
        use pdfium_render::prelude::*;
        if pdfium_dll_path().is_none() { return; }
        // Build a PDF with a filled black square inside an OCG marked content block.
        let mut doc = lopdf::Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let data = b"q 0 0 0 rg 50 650 100 100 re f Q".to_vec();
        let cid = doc.add_object(lopdf::Stream::new(lopdf::dictionary! {}, data));
        let pid = doc.add_object(lopdf::dictionary! {
            "Type" => "Page", "Parent" => lopdf::Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => lopdf::dictionary! {},
            "Contents" => lopdf::Object::Reference(cid),
        });
        doc.objects.insert(pages_id, lopdf::Object::Dictionary(lopdf::dictionary! { "Type" => "Pages", "Kids" => vec![lopdf::Object::from(pid)], "Count" => 1 }));
        let cat = doc.add_object(lopdf::dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        let ocg_oid = pdf_core::ocg::create_ocg(&mut doc, "测试图层", true).unwrap();
        let (n1, n2) = ocg_oid.split_once('_').unwrap();
        let target_ocg_id: (u32, u16) = (n1.parse().unwrap(), n2.parse().unwrap());
        // Wrap content in marked content /OC /L1 BDC ... EMC and bind L1 in page Resources Properties.
        let raw_stream = b"/OC /L1 BDC\nq 0 0 0 rg 50 650 100 100 re f Q\nEMC".to_vec();
        let new_cid = doc.add_object(lopdf::Stream::new(lopdf::dictionary! {}, raw_stream));
        doc.get_object_mut(pid).unwrap().as_dict_mut().unwrap().set("Contents", lopdf::Object::Reference(new_cid));
        doc.get_object_mut(pid).unwrap().as_dict_mut().unwrap().set("Resources", lopdf::dictionary! { "Properties" => lopdf::dictionary! { "L1" => lopdf::Object::Reference(target_ocg_id) } });
        let on_pdf = pdf_core::save_to_bytes(&doc).unwrap();

        let count_dark_in_box = |bytes: &[u8]| -> usize {
            let _lock = pdfium_engine::PDFIUM_OP_LOCK.lock().unwrap();
            let p = pdfium_engine::shared_pdfium().unwrap();
            let b = p.bindings();
            let raw = pdfium_engine::RawDoc::open(b, bytes, None).unwrap();
            let pg = pdfium_engine::RawPage::open(b, raw.h, 0).unwrap();
            let bmp = b.FPDFBitmap_CreateEx(595, 842, 4, std::ptr::null_mut(), 0);
            b.FPDFBitmap_FillRect(bmp, 0, 0, 595, 842, 0xFFFFFFFF);
            b.FPDF_RenderPageBitmap(bmp, pg.h, 0, 0, 595, 842, 0, 1);
            let stride = b.FPDFBitmap_GetStride(bmp) as usize;
            let ptr = b.FPDFBitmap_GetBuffer(bmp) as *const u8;
            let mut dark = 0;
            for y in 100..230 { // page y 650..750 => bitmap y ~92..192
                for x in 55..145 {
                    unsafe {
                        let q = ptr.add(y * stride + x * 4);
                        if *q < 80 && *q.add(1) < 80 { dark += 1; }
                    }
                }
            }
            b.FPDFBitmap_Destroy(bmp);
            dark
        };
        let dark_on = count_dark_in_box(&on_pdf);
        assert!(dark_on > 1000, "layer visible -> black square drawn, dark px={dark_on}");

        let mut d_off = pdf_core::load(&on_pdf).unwrap();
        pdf_core::ocg::set_ocg_visibility(&mut d_off, &ocg_oid, false).unwrap();
        let off_pdf = pdf_core::save_to_bytes(&d_off).unwrap();
        let dark_off = count_dark_in_box(&off_pdf);
        assert!(dark_off < dark_on / 10, "layer OFF must hide black square from PDFium render: on={dark_on} off={dark_off}");
    }

    #[test]
    fn m7_measure_commands_compute_and_calibrate() {
        let r = pdf_measure_geometry(pdf_core::measure::MeasureInput {
            kind: "length".into(), points: vec![[0.0, 0.0], [72.0, 0.0]],
            scale_mm_per_pt: None, unit: Some("mm".into()), precision: Some(2),
        }).unwrap();
        assert!((r.value - 25.4).abs() < 1e-6);
        let sc = pdf_measure_calibrate(72.0, 25.4, "mm".into()).unwrap();
        assert!((sc - 25.4 / 72.0).abs() < 1e-9);
    }

    #[test]
    fn m7_visual_compare_and_diff_report_pdf_on_real_pages() {
        if pdfium_dll_path().is_none() { return; }
        fn build_rect_pdf(rect_x: f32, text: &str) -> Vec<u8> {
            let mut d = lopdf::Document::with_version("1.7");
            let pages_id = d.new_object_id();
            let rstream0 = format!("q 0 0 0 rg {:.1} 120 40 40 re f Q\n", rect_x);
            let cid = d.add_object(lopdf::Stream::new(lopdf::dictionary! {}, rstream0.into_bytes()));
            let pid = d.add_object(lopdf::dictionary! {
                "Type" => "Page", "Parent" => lopdf::Object::Reference(pages_id),
                "MediaBox" => vec![0.into(), 0.into(), 300.into(), 400.into()],
                "Resources" => lopdf::dictionary! {},
                "Contents" => lopdf::Object::Reference(cid),
            });
            d.objects.insert(pages_id, lopdf::Object::Dictionary(lopdf::dictionary! { "Type" => "Pages", "Kids" => vec![lopdf::Object::from(pid)], "Count" => 1 }));
            let cat = d.add_object(lopdf::dictionary! { "Type" => "Catalog", "Pages" => pages_id });
            d.trailer.set("Root", cat);
            let chars = pdf_core::font_embed::collect_chars(&[text]);
            let ef = pdf_core::font_embed::embed_cjk_font(&mut d, &chars, None).unwrap();
            pdf_core::font_embed::append_text_runs(&mut d, pid, &ef, &[pdf_core::font_embed::TextRunSpec::plain(text, 30.0, 320.0, 14.0, 0.0)]).unwrap();
            pdf_core::save_to_bytes(&d).unwrap()
        }
        let pa = build_rect_pdf(30.0, "原始文档的共同句子与旧版本内容");
        let pb = build_rect_pdf(90.0, "原始文档的共同句子与新版替换内容");
        let vd = compare_vis::compute_visual_page(&pa, &pb, 1).unwrap();
        assert!(vd.changed_ratio > 0.001, "pixel diff ratio non-zero: {}", vd.changed_ratio);
        assert!(vd.diff_png.len() > 100 && vd.png_a.len() > 100);
        let (vpdf, cnt) = compare_vis::export_visual_diff_pdf(&pa, &pb, "A.pdf", "B.pdf", 5).unwrap();
        assert_eq!(cnt, 1);
        let vdoc = lopdf::Document::load_mem(&vpdf).unwrap();
        assert_eq!(vdoc.get_pages().len(), 1, "visual diff PDF has 1 page");

        let trep = pdf_core::diff::compare_pdf_bytes_text(&pa, &pb).unwrap();
        assert!(trep.hunks.iter().any(|h| h.b_text.contains("新版替换内容")), "text diff captured changed Chinese line; hunks={:?} textsA={:?} textsB={:?}", trep.hunks.iter().map(|h| (&h.kind, &h.a_text, &h.b_text)).collect::<Vec<_>>(), pdf_core::extract_text(&pdf_core::load(&pa).unwrap()), pdf_core::extract_text(&pdf_core::load(&pb).unwrap()));
        let tpdf = pdf_core::diff::build_compare_report_pdf(&trep, "A.pdf", "B.pdf").unwrap();
        let tdoc = lopdf::Document::load_mem(&tpdf).unwrap();
        assert!(pdf_core::extract_text(&tdoc).join("\n").contains("差异"));
    }

    #[test]
    fn m8_pdfa_preflight_and_advanced_optimize_pure_integration() {
        let mut doc = lopdf::Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let w = 200u32; let h = 100u32;
        let mut pix = Vec::with_capacity((w*h*3) as usize);
        for y in 0..h { for x in 0..w { pix.push((x % 255) as u8); pix.push((y*2 % 255) as u8); pix.push(60u8); } }
        let mut ist = lopdf::Stream::new(lopdf::dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => w as i64, "Height" => h as i64,
            "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8i64,
        }, pix);
        ist.compress().unwrap();
        let iid = doc.add_object(lopdf::Object::Stream(ist));
        let font_id = doc.add_object(lopdf::dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
        let cid = doc.add_object(lopdf::Stream::new(lopdf::dictionary! {}, b"q 200 0 0 100 20 600 cm /Im1 Do Q".to_vec()));
        let pid = doc.add_object(lopdf::dictionary! {
            "Type" => "Page", "Parent" => lopdf::Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => lopdf::dictionary! { "XObject" => lopdf::dictionary! { "Im1" => lopdf::Object::Reference(iid) }, "Font" => lopdf::dictionary! { "F1" => lopdf::Object::Reference(font_id) } },
            "Contents" => lopdf::Object::Reference(cid),
        });
        doc.objects.insert(pages_id, lopdf::Object::Dictionary(lopdf::dictionary! { "Type" => "Pages", "Kids" => vec![lopdf::Object::from(pid)], "Count" => 1 }));
        let js = doc.add_object(lopdf::dictionary! { "S" => "JavaScript", "JS" => lopdf::Object::string_literal("app.alert(1)") });
        let cat = doc.add_object(lopdf::dictionary! { "Type" => "Catalog", "Pages" => pages_id, "OpenAction" => lopdf::Object::Reference(js) });
        doc.trailer.set("Root", cat);

        let pf0 = pdf_core::preflight::run_preflight(&doc);
        assert!(pf0.warning_count >= 3 && !pf0.is_certified);
        pdf_core::preflight::apply_preflight_fixes(&mut doc, "集成测试", &["pdfa".into(), "js".into()]).unwrap();
        let pf1 = pdf_core::preflight::run_preflight(&doc);
        assert!(pf1.items.iter().any(|i| i.id == "js" && i.severity == "pass"));
        let pr = pdf_core::pro::pdfa_check(&doc);
        assert!(pr.ok && pr.icc_stream_ok && pr.conformance.as_deref() == Some("B") && !pr.is_certified, "pdfa_check after rule conversion ok");
        assert!(pr.unembedded_font_count >= 1, "honestly reports unembedded Helvetica");

        let ost = pdf_core::opt_v2::optimize_images_v2(&mut doc, &pdf_core::opt_v2::OptimizeV2Options {
            max_dim_px: Some(120), jpeg_quality: Some(72), grayscale: false,
            clean_metadata: false, clean_javascript: true, compress_streams: true,
        }).unwrap();
        assert_eq!(ost.processed_images, 1);
        assert_eq!(ost.downsampled_images, 1);
        let bytes = pdf_core::save_to_bytes(&doc).unwrap();
        assert!(pdf_core::load(&bytes).is_ok());
    }

    #[test]
    fn m8_background_ocr_job_completes_and_applies_cjk_text_layer() {
        if ocr_runtime::bundled_ocr_dir().is_none() { return; }
        let src_lines = [
            "年度报告与财务报表附注说明",
            "营业收入达到 1250000 元且保持稳定增长趋势。",
            "合并范围包含各主要控股子公司与分支机构。",
        ];
        let mut doc = lopdf::Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let ef = pdf_core::font_embed::embed_cjk_font(&mut doc, &pdf_core::font_embed::collect_chars(&src_lines), None).unwrap();
        let cid = doc.add_object(lopdf::Stream::new(lopdf::dictionary! {}, Vec::new()));
        let pid = doc.add_object(lopdf::dictionary! {
            "Type" => "Page", "Parent" => lopdf::Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => lopdf::dictionary! {}, "Contents" => lopdf::Object::Reference(cid),
        });
        doc.objects.insert(pages_id, lopdf::Object::Dictionary(lopdf::dictionary! { "Type" => "Pages", "Kids" => vec![lopdf::Object::from(pid)], "Count" => 1 }));
        let cat = doc.add_object(lopdf::dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        let runs: Vec<_> = src_lines.iter().enumerate().map(|(i, l)| pdf_core::font_embed::TextRunSpec::plain(l, 56.0, 750.0 - (i as f32) * 38.0, 14.0, 0.0)).collect();
        pdf_core::font_embed::append_text_runs(&mut doc, pid, &ef, &runs).unwrap();
        let text_pdf = pdf_core::save_to_bytes(&doc).unwrap();
        let job_id = ocr_runtime::start_document_ocr_job(9999, text_pdf, 1, None, false, "chi_sim+eng".into(), 220).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
        loop {
            let st = ocr_runtime::ocr_job_status(job_id).unwrap();
            if st.state != "running" {
                assert_eq!(st.state, "done", "job state {:?} error {}", st.state, st.error);
                break;
            }
            assert!(std::time::Instant::now() < deadline, "OCR background job timed out");
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        let out_b64 = ocr_runtime::take_and_apply_job_bytes(job_id, 9999, |bytes| {
            let d = lopdf::Document::load_mem(&bytes).map_err(|e| e.to_string())?;
            let txt = pdf_core::extract_text(&d).join(" ");
            let hits = ["财务", "报表", "营业", "收入", "合并"].iter().filter(|k| txt.contains(**k)).count();
            if hits < 2 { return Err(format!("OCR applied layer text did not match expected Chinese keywords (hits={hits}): {txt}")); }
            Ok(base64::engine::general_purpose::STANDARD.encode(txt))
        }).unwrap();
        assert!(out_b64.len() > 4);
        assert!(ocr_runtime::ocr_job_status(job_id).is_err(), "completed job cleaned from map after apply");
    }

    #[test]
    fn m9_pdfium_page_image_export_and_ofd_open_roundtrip() {
        if pdfium_dll_path().is_none() { return; }
        let lines = ["第一章 OFD 与图像导出验证", "第二行中文正文用于页图渲染。"];
        let mut doc = lopdf::Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let ef = pdf_core::font_embed::embed_cjk_font(&mut doc, &pdf_core::font_embed::collect_chars(&lines), None).unwrap();
        let cid = doc.add_object(lopdf::Stream::new(lopdf::dictionary! {}, Vec::new()));
        let pid = doc.add_object(lopdf::dictionary! {
            "Type" => "Page", "Parent" => lopdf::Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => lopdf::dictionary! {}, "Contents" => lopdf::Object::Reference(cid),
        });
        doc.objects.insert(pages_id, lopdf::Object::Dictionary(lopdf::dictionary! { "Type" => "Pages", "Kids" => vec![lopdf::Object::from(pid)], "Count" => 1 }));
        let cat = doc.add_object(lopdf::dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        pdf_core::font_embed::append_text_runs(&mut doc, pid, &ef, &[pdf_core::font_embed::TextRunSpec::plain(lines[0], 56.0, 750.0, 14.0, 0.0)]).unwrap();
        let pdf_bytes = pdf_core::save_to_bytes(&doc).unwrap();

        let dir = std::env::temp_dir().join(format!("pdfstudio_m9_img_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let n = convert_offline::export_pdf_pages_images(&pdf_bytes, dir.to_str().unwrap(), "png", 120).unwrap();
        assert_eq!(n, 1);
        assert!(dir.join("page_001.png").is_file());

        let ofd_bytes = pdf_core::ofd::pdf_to_ofd(&pdf_bytes).unwrap();
        let back_pdf = pdf_core::ofd::ofd_to_pdf(&ofd_bytes).unwrap();
        let t = pdf_core::extract_text(&pdf_core::load(&back_pdf).unwrap()).join(" ");
        assert!(t.contains("OFD"), "OFD->PDF text present: {t}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn m10_pades_signed_pdf_opens_renders_in_pdfium_and_signed_save_guard() {
        if pdfium_dll_path().is_none() { return; }
        use lopdf::dictionary;
        let mut doc = lopdf::Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let ef = pdf_core::font_embed::embed_cjk_font(&mut doc, &pdf_core::font_embed::collect_chars(&["签名保护测试文档正文"]), None).unwrap();
        let cid = doc.add_object(lopdf::Stream::new(dictionary! {}, Vec::new()));
        let pid = doc.add_object(lopdf::dictionary! {
            "Type" => "Page", "Parent" => lopdf::Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => lopdf::dictionary! {}, "Contents" => lopdf::Object::Reference(cid),
        });
        doc.objects.insert(pages_id, lopdf::Object::Dictionary(lopdf::dictionary! { "Type" => "Pages", "Kids" => vec![lopdf::Object::from(pid)], "Count" => 1 }));
        let cat = doc.add_object(lopdf::dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        pdf_core::font_embed::append_text_runs(&mut doc, pid, &ef, &[pdf_core::font_embed::TextRunSpec::plain("签名保护测试文档正文", 56.0, 740.0, 14.0, 0.0)]).unwrap();
        let orig_pdf = pdf_core::save_to_bytes(&doc).unwrap();

        let cert = include_bytes!("../../crates/pdf-core/assets/test_pades_cert.der");
        let key = pdf_core::pades::load_rsa_private_key_from_pkcs1_der(include_bytes!("../../crates/pdf-core/assets/test_pades_key.der")).unwrap();
        let signed = pdf_core::pades::sign_with_rsa_private_key(&orig_pdf, cert, &pdf_core::pades::PadesSignOptions::default(), &key).unwrap().pdf;
        let _ = std::fs::write("C:/Users/shenliuyu/Documents/Qoder/2026-12-29/ac81db29/ocr-build/unit_signed.pdf", &signed);
        assert!(pdf_core::pades::verify_pades_signatures(&signed)[0].overall_valid);

        // PDFium opens signed PDF and renders visible signature box with non-white pixels.
        {
            let _lk = pdfium_engine::PDFIUM_OP_LOCK.lock().unwrap();
            let p = pdfium_engine::shared_pdfium().unwrap();
            let b = p.bindings();
            let raw = pdfium_engine::RawDoc::open(b, &signed, None).unwrap();
            let pg = pdfium_engine::RawPage::open(b, raw.h, 0).unwrap();
            assert_eq!(b.FPDF_GetPageCount(raw.h), 1);
            // PDFium renders Widget annotation /AP appearances through Form Fill pipeline (FPDF_FFLDraw).
            let mut ffi_buf = vec![0u8; 1024];
            ffi_buf[0..4].copy_from_slice(&2u32.to_ne_bytes());
            let ff = b.FPDFDOC_InitFormFillEnvironment(raw.h, ffi_buf.as_mut_ptr().cast());
            b.FORM_OnAfterLoadPage(pg.h, ff);
            let bmp = b.FPDFBitmap_CreateEx(595, 842, 4, std::ptr::null_mut(), 0);
            b.FPDFBitmap_FillRect(bmp, 0, 0, 595, 842, 0xFFFFFFFF);
            b.FPDF_RenderPageBitmap(bmp, pg.h, 0, 0, 595, 842, 0, 1);
            b.FPDF_FFLDraw(ff, bmp, pg.h, 0, 0, 595, 842, 0, 1);
            let stride = b.FPDFBitmap_GetStride(bmp) as usize;
            let ptr = b.FPDFBitmap_GetBuffer(bmp) as *const u8;
            let mut non_white = 0u32;
            unsafe {
                // Signature box at rect [36, 30, 230, 54] pt from bottom -> top of image y ~ 842-84 = 758 .. 812
                for y in 755..815usize {
                    for x in 38..265usize {
                        let q = ptr.add(y * stride + x * 4);
                        if *q < 230 || *q.add(2) < 230 { non_white += 1; }
                    }
                }
            }
            b.FPDFBitmap_Destroy(bmp);
            b.FORM_OnBeforeClosePage(pg.h, ff);
            b.FPDFDOC_ExitFormFillEnvironment(ff);
            assert!(non_white > 300, "visible signature appearance painted by PDFium FPDF_FFLDraw (non-white px={non_white})");
        }

        // Signed save guard: unchanged save writes exact bytes preserving signature; modified save blocked without flag.
        let plain_opts = SaveOpts { path: "unused.pdf".into(), annots: Vec::new(), flatten: false, encrypt: None, meta: None, allow_signed_rewrite: None };
        let verbatim = build_save_output(&signed, &plain_opts).unwrap();
        assert_eq!(verbatim, signed, "unchanged signed save writes byte-identical signed PDF");
        assert!(pdf_core::pades::verify_pades_signatures(&verbatim)[0].overall_valid);

        let mut mod_opts = SaveOpts { path: "unused.pdf".into(), annots: Vec::new(), flatten: false, encrypt: None, meta: Some(MetaIn { title: "改".into(), author: String::new(), subject: String::new(), keywords: String::new() }), allow_signed_rewrite: None };
        assert!(build_save_output(&signed, &mod_opts).is_err(), "modified save on signed doc blocked without confirmation");
        mod_opts.allow_signed_rewrite = Some(true);
        let rewritten = build_save_output(&signed, &mod_opts).unwrap();
        assert!(rewritten != signed);
    }

    #[test]
    fn m10_cng_ephemeral_pfx_signs_pdf_and_leaves_no_persistent_key_or_cert() {
        let dir = std::env::temp_dir().join(format!("pdfstudio_m10_cng_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let pfx_path = dir.join("ephemeral.pfx");
        let tp_file = dir.join("tp.txt");
        let ps_create = format!(
            "$ErrorActionPreference='Stop'; $pw = ConvertTo-SecureString -String 'CngTest#2026' -Force -AsPlainText; $c = New-SelfSignedCertificate -Subject 'CN=PDFStudio M10 Ephemeral Test' -CertStoreLocation 'Cert:\\CurrentUser\\My' -KeyExportPolicy Exportable -KeySpec Signature -KeyLength 2048 -KeyAlgorithm RSA -HashAlgorithm SHA256 -NotAfter (Get-Date).AddDays(3); Export-PfxCertificate -Cert $c -FilePath '{}' -Password $pw | Out-Null; Set-Content -Path '{}' -Value $c.Thumbprint",
            pfx_path.to_string_lossy().replace('\'', "''"), tp_file.to_string_lossy().replace('\'', "''")
        );
        let mut cmd = std::process::Command::new("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &ps_create]);
        #[cfg(target_os = "windows")]
        { use std::os::windows::process::CommandExt; cmd.creation_flags(0x08000000); }
        let Ok(out) = cmd.output() else { let _ = std::fs::remove_dir_all(&dir); return; };
        if !out.status.success() || !tp_file.exists() {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let tp = std::fs::read_to_string(&tp_file).unwrap().trim().to_uppercase();

        let orig = {
            let mut doc = lopdf::Document::new();
            let pages_id = doc.new_object_id();
            let cid = doc.add_object(lopdf::Stream::new(lopdf::dictionary! {}, b"q 0 0 0 rg 50 700 80 30 re f Q".to_vec()));
            let pid = doc.add_object(lopdf::dictionary! { "Type" => "Page", "Parent" => lopdf::Object::Reference(pages_id), "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()], "Resources" => lopdf::dictionary! {}, "Contents" => lopdf::Object::Reference(cid) });
            doc.objects.insert(pages_id, lopdf::Object::Dictionary(lopdf::dictionary! { "Type" => "Pages", "Kids" => vec![lopdf::Object::from(pid)], "Count" => 1 }));
            let cat = doc.add_object(lopdf::dictionary! { "Type" => "Catalog", "Pages" => pages_id });
            doc.trailer.set("Root", cat);
            pdf_core::save_to_bytes(&doc).unwrap()
        };
        let req = cng_sign::PadesSignRequest {
            source: "pfx".into(), pfx_path: Some(pfx_path.to_string_lossy().into_owned()), password: Some("CngTest#2026".into()),
            thumbprint: None, signer_name: Some("CNG 测试签署者".into()), reason: None, location: None, contact: None,
            page: Some(1), rect: None, doc_mdp_p: Some(2), tsa_url: None, ltv_archive: None,
        };
        let sign_res = cng_sign::sign_pdf_with_cng(&orig, &req);

        // Cleanup original store cert and its CNG key container AFTER signing.
        let ps_cleanup = format!(
            "$c = Get-Item 'Cert:\\CurrentUser\\My\\{}' -ErrorAction SilentlyContinue; if ($c) {{ $r = [System.Security.Cryptography.X509Certificates.RSACertificateExtensions]::GetRSAPrivateKey($c); if ($r) {{ & certutil.exe -user -delkey $r.Key.KeyName | Out-Null }}; Remove-Item 'Cert:\\CurrentUser\\My\\{}' -Force -ErrorAction SilentlyContinue }}",
            tp, tp
        );
        let mut ccmd = std::process::Command::new("powershell.exe");
        ccmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &ps_cleanup]);
        #[cfg(target_os = "windows")]
        { use std::os::windows::process::CommandExt; ccmd.creation_flags(0x08000000); }
        let _ = ccmd.output();

        let (signed_pdf, info) = sign_res.expect("ephemeral PFX CNG signing succeeds");
        assert_eq!(info.thumbprint_sha1.to_uppercase(), tp);
        assert!(pdf_core::pades::verify_pades_signatures(&signed_pdf)[0].overall_valid, "CNG PFX signed PAdES signature verifies");

        let certs = cng_sign::list_my_store_certs().unwrap();
        assert!(!certs.iter().any(|c| c.thumbprint_sha1.to_uppercase() == tp), "test store cert cleaned up");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn m10_regression_pdfium_ready_preserves_singleton_and_render_worker_renders() {
        if pdfium_dll_path().is_none() { return; }
        assert!(pdfium_ready() && pdfium_ready() && pdfium_ready(), "repeated pdfium_ready calls must succeed without destroying library");
        let mut doc = lopdf::Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let cid = doc.add_object(lopdf::Stream::new(lopdf::dictionary! {}, b"q 0 0 0 rg 50 600 120 60 re f Q".to_vec()));
        let pid = doc.add_object(lopdf::dictionary! {
            "Type" => "Page", "Parent" => lopdf::Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => lopdf::dictionary! {}, "Contents" => lopdf::Object::Reference(cid),
        });
        doc.objects.insert(pages_id, lopdf::Object::Dictionary(lopdf::dictionary! { "Type" => "Pages", "Kids" => vec![lopdf::Object::from(pid)], "Count" => 1 }));
        let cat = doc.add_object(lopdf::dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        let pdf_bytes = pdf_core::save_to_bytes(&doc).unwrap();

        for p in 0..4 {
            let (rtx, rrx) = std::sync::mpsc::channel();
            render_tx().send(RenderJob::Render { doc_id: 4242 + p, bytes: pdf_bytes.clone(), page: 0, w: 200, h: 280, reply: rtx }).unwrap();
            let res = rrx.recv_timeout(std::time::Duration::from_secs(15)).expect("render worker must not hang after pdfium_ready").unwrap();
            let raw = base64::engine::general_purpose::STANDARD.decode(&res).unwrap();
            assert!(raw[0] == 0x89 && &raw[1..4] == b"PNG", "rendered output is valid PNG header");
        }
        let _lk = pdfium_engine::PDFIUM_OP_LOCK.lock().unwrap();
        let p = pdfium_engine::shared_pdfium().unwrap();
        let raw_doc = pdfium_engine::RawDoc::open(p.bindings(), &pdf_bytes, None).unwrap();
        assert_eq!(p.bindings().FPDF_GetPageCount(raw_doc.h), 1);
    }

    #[test]
    fn extract_openable_files_resolves_cwd_and_filters_args() {
        let dir = std::env::temp_dir().join(format!("pdfstudio_args_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("a.pdf"), b"%PDF-1.4").unwrap();
        std::fs::write(dir.join("b.OFD"), b"ofd").unwrap();
        std::fs::write(dir.join("c.txt"), b"txt").unwrap();
        let cwd = dir.to_string_lossy().to_string();
        let args = vec![
            "C:\\app\\pdf-studio.exe".to_string(),
            "--no-sandbox".to_string(),
            "a.pdf".to_string(),
            "b.OFD".to_string(),
            "c.txt".to_string(),
            "missing.pdf".to_string(),
            "a.pdf".to_string(),
        ];
        let got = extract_openable_files(&args, &cwd);
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got[0].ends_with("a.pdf") && got[1].to_lowercase().ends_with("b.ofd"), "{got:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
