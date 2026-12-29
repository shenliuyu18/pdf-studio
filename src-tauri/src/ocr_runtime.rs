//! Bundled minimal offline Tesseract OCR runtime, PGM raster bridge, TSV word geometry,
//! and cancellable background whole-document OCR jobs.

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use pdfium_render::prelude::*;
use serde::Serialize;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

#[cfg(target_os = "windows")]
fn hide_window(cmd: &mut Command) -> &mut Command {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x08000000) // CREATE_NO_WINDOW
}

#[cfg(not(target_os = "windows"))]
fn hide_window(cmd: &mut Command) -> &mut Command { cmd }

/// Find the bundled self-contained OCR directory (`tesseract.exe` + `tessdata/`).
pub fn bundled_ocr_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() { candidates.push(parent.join("ocr")); }
    }
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ocr"));
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("ocr"));
        candidates.push(cwd.join("src-tauri").join("ocr"));
    }
    candidates.into_iter().find(|d| d.join("tesseract.exe").is_file() && d.join("tessdata").is_dir())
}

/// Encode 8-bit grayscale pixels as uncompressed 24-bit BMP with exact DPI resolution header
/// (Leptonica reads BMP natively with zero external codec libraries and honors pixel-per-meter header).
pub fn luma_to_bmp(w: u32, h: u32, luma: &[u8], dpi: u32) -> Result<Vec<u8>, String> {
    if luma.len() != (w as usize) * (h as usize) || w == 0 || h == 0 {
        return Err("BMP 像素长度与宽高不匹配".into());
    }
    let stride = (w as usize * 3 + 3) & !3;
    let total = 54 + stride * h as usize;
    let mut bmp = vec![0u8; total];
    bmp[0] = b'B'; bmp[1] = b'M';
    bmp[2..6].copy_from_slice(&(total as u32).to_le_bytes());
    bmp[10..14].copy_from_slice(&54u32.to_le_bytes());
    bmp[14..18].copy_from_slice(&40u32.to_le_bytes());
    bmp[18..22].copy_from_slice(&(w as i32).to_le_bytes());
    bmp[22..26].copy_from_slice(&(h as i32).to_le_bytes());
    bmp[26..28].copy_from_slice(&1u16.to_le_bytes());
    bmp[28..30].copy_from_slice(&24u16.to_le_bytes());
    bmp[34..38].copy_from_slice(&((stride * h as usize) as u32).to_le_bytes());
    let ppm = ((dpi.clamp(72, 600) as f32) * 39.37007874f32).round() as u32;
    bmp[38..42].copy_from_slice(&ppm.to_le_bytes());
    bmp[42..46].copy_from_slice(&ppm.to_le_bytes());
    for y in 0..h as usize {
        let src = &luma[(h as usize - 1 - y) * w as usize..(h as usize - y) * w as usize];
        let off0 = 54 + y * stride;
        for x in 0..w as usize {
            let v = src[x];
            let off = off0 + x * 3;
            bmp[off] = v; bmp[off + 1] = v; bmp[off + 2] = v;
        }
    }
    Ok(bmp)
}

pub fn image_bytes_to_bmp(bytes: &[u8], dpi_hint: u32) -> Result<Vec<u8>, String> {
    let img = image::load_from_memory(bytes).map_err(|e| format!("解码输入图像失败: {e}"))?;
    let luma = img.to_luma8();
    let (w, h) = luma.dimensions();
    luma_to_bmp(w, h, luma.as_raw(), dpi_hint)
}

/// Render a page via PDFium to an uncompressed 24-bit BMP with DPI header.
pub fn render_page_bmp(bytes: &[u8], page_index0: usize, dpi: u32) -> Result<(Vec<u8>, u32, u32, f32, f32), String> {
    use crate::pdfium_engine::{shared_pdfium, RawDoc, RawPage, PDFIUM_OP_LOCK};
    let _lock = PDFIUM_OP_LOCK.lock().unwrap();
    let pdf = shared_pdfium()?;
    let b = pdf.bindings();
    let raw = RawDoc::open(b, bytes, None)?;
    let pg = RawPage::open(b, raw.h, page_index0 as i32)?;
    let pw_pt = b.FPDF_GetPageWidthF(pg.h).max(1.0);
    let ph_pt = b.FPDF_GetPageHeightF(pg.h).max(1.0);
    let dpi_eff = dpi.clamp(72, 450);
    let scale = dpi_eff as f32 / 72.0;
    let w = (pw_pt * scale).round().max(32.0) as i32;
    let h = (ph_pt * scale).round().max(32.0) as i32;
    let bmp = b.FPDFBitmap_CreateEx(w, h, 4, std::ptr::null_mut(), 0);
    if bmp.is_null() { return Err("OCR 创建位图失败".into()); }
    b.FPDFBitmap_FillRect(bmp, 0, 0, w, h, 0xFFFFFFFF);
    b.FPDF_RenderPageBitmap(bmp, pg.h, 0, 0, w, h, 0, 0);
    let stride = b.FPDFBitmap_GetStride(bmp) as usize;
    let ptr = b.FPDFBitmap_GetBuffer(bmp) as *const u8;
    let mut luma = vec![255u8; (w as usize) * (h as usize)];
    if !ptr.is_null() {
        for y in 0..h as usize {
            unsafe {
                let row = ptr.add(y * stride);
                for x in 0..w as usize {
                    let p = row.add(x * 4);
                    let gray = (0.114 * (*p as f32) + 0.587 * (*p.add(1) as f32) + 0.299 * (*p.add(2) as f32)).round();
                    luma[y * (w as usize) + x] = gray.clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
    b.FPDFBitmap_Destroy(bmp);
    let out_bmp = luma_to_bmp(w as u32, h as u32, &luma, dpi_eff)?;
    Ok((out_bmp, w as u32, h as u32, pw_pt, ph_pt))
}

/// Parse tesseract TSV into `(text, x_pt, y_pt, w_pt, h_pt)` words (bottom-left origin).
pub fn parse_tesseract_tsv_words(tsv: &str, pt_w: f32, pt_h: f32, img_w: u32, img_h: u32, min_conf: f32) -> Vec<(String, f32, f32, f32, f32)> {
    if img_w == 0 || img_h == 0 { return Vec::new(); }
    let sx = pt_w / img_w as f32;
    let sy = pt_h / img_h as f32;
    let mut words = Vec::new();
    for line in tsv.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 12 || cols[0] != "5" { continue; }
        let text = cols[11].trim();
        if text.is_empty() { continue; }
        let conf: f32 = cols[10].parse().unwrap_or(0.0);
        if conf < min_conf { continue; }
        let left: f32 = cols[6].parse().unwrap_or(0.0);
        let top: f32 = cols[7].parse().unwrap_or(0.0);
        let w: f32 = cols[8].parse().unwrap_or(0.0);
        let h: f32 = cols[9].parse().unwrap_or(0.0);
        if w <= 0.0 || h <= 0.0 { continue; }
        let x = (left * sx).max(0.0);
        let y = (pt_h - (top + h) * sy).max(0.0);
        words.push((text.to_string(), x, y, (w * sx).max(1.0), (h * sy).max(1.0)));
    }
    words
}

struct ChildGuard {
    child: std::process::Child,
    out_path: PathBuf,
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.out_path);
    }
}

pub fn write_tsv_config(dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let cfg = dir.join("tsv.cfg");
    std::fs::write(&cfg, "tessedit_create_tsv 1\n").map_err(|e| e.to_string())?;
    Ok(cfg)
}

fn run_tess_with_cancel(
    exe: &Path,
    pgm_path: &Path,
    cfg_path: &Path,
    out_path: &Path,
    tessdata: Option<&Path>,
    lang: &str,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let out_file = File::create(out_path).map_err(|e| format!("创建 OCR 输出文件失败: {e}"))?;
    let mut cmd = Command::new(exe);
    cmd.arg(pgm_path).arg("stdout");
    if let Some(td) = tessdata { cmd.arg("--tessdata-dir").arg(td); }
    cmd.arg("--oem").arg("1").arg("-l").arg(lang).arg(cfg_path)
        .stdout(Stdio::from(out_file)).stderr(Stdio::piped()).stdin(Stdio::null());
    hide_window(&mut cmd);
    let child = cmd.spawn().map_err(|e| format!("无法启动 OCR 引擎 {}: {e}", exe.display()))?;
    let mut guard = ChildGuard { child, out_path: out_path.to_path_buf() };
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("OCR 任务已取消".into()); // Drop kills child and deletes partial output file
        }
        match guard.child.try_wait() {
            Ok(Some(status)) => {
                let mut err_buf = Vec::new();
                if let Some(mut se) = guard.child.stderr.take() { let _ = se.read_to_end(&mut err_buf); }
                if !status.success() {
                    return Err(format!("Tesseract 执行失败（退出码 {:?}）: {}", status.code(), String::from_utf8_lossy(&err_buf).trim()));
                }
                // Prevent Drop from killing already-exited child (kill on reaped is harmless).
                let bytes = std::fs::read(out_path).map_err(|e| e.to_string())?;
                let _ = std::fs::remove_file(out_path);
                return Ok(String::from_utf8_lossy(&bytes).into_owned());
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(80)),
            Err(e) => return Err(format!("查询 OCR 进程状态失败: {e}")),
        }
    }
}

struct TempJobDir(PathBuf);
impl Drop for TempJobDir {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}

// ---------------------------------------------------------------- Background whole-document OCR jobs


/// Synchronous whole-document OCR used by Action Wizard steps (cancellable via AtomicBool; cleans temp files).
pub fn run_ocr_sync_bytes(bytes: &[u8], lang: &str, dpi: u32, skip_text_pages: bool, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    let dir = bundled_ocr_dir().ok_or_else(|| "未找到内置 OCR 引擎目录".to_string())?;
    let exe = dir.join("tesseract.exe");
    let td_dir = dir.join("tessdata");
    let td_arg = if td_dir.join("chi_sim.traineddata").is_file() { Some(td_dir.as_path()) } else { None };
    let doc = pdf_core::load(bytes).map_err(|e| format!("OCR 读取 PDF 失败: {e}"))?;
    let n_pages = doc.get_pages().len();
    let orig_texts = if skip_text_pages { Some(pdf_core::extract_text(&doc)) } else { None };
    let tmp_dir = std::env::temp_dir().join(format!("pdfstudio_ocr_sync_{}", std::process::id()));
    let _guard = TempJobDir(tmp_dir.clone());
    let cfg = write_tsv_config(&tmp_dir)?;
    let mut page_words: Vec<(u32, Vec<(String, f32, f32, f32, f32)>)> = Vec::new();
    for p in 1..=n_pages {
        if cancel.load(Ordering::Relaxed) { return Err("任务已取消".into()); }
        if let Some(ref ts) = orig_texts {
            if ts.get(p - 1).map(|t| t.trim().chars().count() > 12).unwrap_or(false) { continue; }
        }
        let (bmp_bytes, iw, ih, pw, ph) = render_page_bmp(bytes, p - 1, dpi)?;
        let bmp_path = tmp_dir.join(format!("p{}.bmp", p));
        std::fs::write(&bmp_path, &bmp_bytes).map_err(|e| e.to_string())?;
        let out_path = tmp_dir.join(format!("p{}.out", p));
        let res = run_tess_with_cancel(&exe, &bmp_path, &cfg, &out_path, td_arg, lang, cancel);
        let _ = std::fs::remove_file(&bmp_path);
        let tsv = res?;
        let words = parse_tesseract_tsv_words(&tsv, pw, ph, iw, ih, 20.0);
        page_words.push((p as u32, words));
    }
    let mut d = pdf_core::load(bytes).map_err(|e| e.to_string())?;
    for (p, words) in &page_words {
        pdf_core::pro::add_ocr_text_layer(&mut d, *p, words).map_err(|e| e.to_string())?;
    }
    pdf_core::save_to_bytes(&d).map_err(|e| e.to_string())
}

struct OcrJobShared {
    status: String, // running | done | cancelled | error
    current_page: u32,
    total_pages: u32,
    error: String,
    doc_id: u64,
    result_base64: Option<String>,
}

struct OcrJobEntry {
    shared: Mutex<OcrJobShared>,
    cancel: AtomicBool,
}

static OCR_JOBS: OnceLock<Mutex<HashMap<u64, Arc<OcrJobEntry>>>> = OnceLock::new();
static OCR_JOB_SEQ: AtomicU64 = AtomicU64::new(1);

fn jobs_map() -> &'static Mutex<HashMap<u64, Arc<OcrJobEntry>>> {
    OCR_JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrJobStatus {
    pub job_id: u64,
    pub state: String,
    pub current_page: u32,
    pub total_pages: u32,
    pub error: String,
}

pub fn start_document_ocr_job(
    doc_id: u64,
    initial_bytes: Vec<u8>,
    page_count: u32,
    pages: Option<Vec<u32>>,
    skip_text_pages: bool,
    lang: String,
    dpi: u32,
) -> Result<u64, String> {
    if bundled_ocr_dir().is_none() {
        return Err("未找到内置 OCR 引擎目录（ocr/tesseract.exe）".into());
    }
    let target_pages: Vec<u32> = match pages {
        Some(list) if !list.is_empty() => list.into_iter().filter(|p| *p >= 1 && *p <= page_count).collect(),
        _ => (1..=page_count).collect(),
    };
    if target_pages.is_empty() { return Err("没有需要 OCR 的页面".into()); }
    let total = target_pages.len() as u32;
    let job_id = OCR_JOB_SEQ.fetch_add(1, Ordering::Relaxed);
    let entry = Arc::new(OcrJobEntry {
        shared: Mutex::new(OcrJobShared { status: "running".into(), current_page: 0, total_pages: total, error: String::new(), doc_id, result_base64: None }),
        cancel: AtomicBool::new(false),
    });
    {
        let mut map = jobs_map().lock().unwrap();
        map.retain(|_, e| e.shared.lock().unwrap().status == "running");
        map.insert(job_id, entry.clone());
    }

    std::thread::Builder::new().name(format!("ocr-job-{job_id}")).spawn(move || {
        let tmp_dir = std::env::temp_dir().join(format!("pdfstudio_ocr_job_{}_{}", std::process::id(), job_id));
        let _tmp_guard = TempJobDir(tmp_dir.clone());
        let cfg = match write_tsv_config(&tmp_dir) {
            Ok(c) => c,
            Err(e) => {
                let mut s = entry.shared.lock().unwrap();
                s.status = "error".into(); s.error = e;
                return;
            }
        };
        let ocr_dir = bundled_ocr_dir().unwrap();
        let exe = ocr_dir.join("tesseract.exe");
        let tessdata = ocr_dir.join("tessdata");
        let td_arg = if tessdata.join("chi_sim.traineddata").is_file() { Some(tessdata.as_path()) } else { None };

        let mut page_words: Vec<(u32, Vec<(String, f32, f32, f32, f32)>)> = Vec::new();
        for (idx, pnum) in target_pages.iter().enumerate() {
            if entry.cancel.load(Ordering::Relaxed) {
                let mut s = entry.shared.lock().unwrap();
                s.status = "cancelled".into();
                return;
            }
            {
                let mut s = entry.shared.lock().unwrap();
                s.current_page = idx as u32 + 1;
            }
            let rendered = render_page_bmp(&initial_bytes, (*pnum - 1) as usize, dpi.clamp(72, 400));
            let (bmp_img, iw, ih, pw, ph) = match rendered {
                Ok(v) => v,
                Err(e) => {
                    let mut s = entry.shared.lock().unwrap();
                    s.status = "error".into(); s.error = format!("第 {pnum} 页渲染失败: {e}");
                    return;
                }
            };
            if skip_text_pages {
                if let Ok(d) = pdf_core::load(&initial_bytes) {
                    let t = pdf_core::extract_text(&d);
                    let has_t = t.get((*pnum - 1) as usize).map(|x| x.trim().chars().count() > 12).unwrap_or(false);
                    if has_t { continue; }
                }
            }
            let bmp_path = tmp_dir.join(format!("page_{}.bmp", pnum));
            if let Err(e) = std::fs::write(&bmp_path, &bmp_img) {
                let mut s = entry.shared.lock().unwrap();
                s.status = "error".into(); s.error = format!("写入临时图像失败: {e}");
                return;
            }
            let out_path = tmp_dir.join(format!("page_{}.out", pnum));
            let res = run_tess_with_cancel(&exe, &bmp_path, &cfg, &out_path, td_arg, &lang, &entry.cancel);
            let _ = std::fs::remove_file(&bmp_path);
            match res {
                Ok(tsv) => {
                    let words = parse_tesseract_tsv_words(&tsv, pw, ph, iw, ih, 20.0);
                    page_words.push((*pnum, words));
                }
                Err(e) if e.contains("已取消") || entry.cancel.load(Ordering::Relaxed) => {
                    let mut s = entry.shared.lock().unwrap();
                    s.status = "cancelled".into();
                    return;
                }
                Err(e) => {
                    let mut s = entry.shared.lock().unwrap();
                    s.status = "error".into(); s.error = format!("第 {pnum} 页识别失败: {e}");
                    return;
                }
            }
        }

        if entry.cancel.load(Ordering::Relaxed) {
            let mut s = entry.shared.lock().unwrap();
            s.status = "cancelled".into();
            return;
        }
        let build_res = (|| -> Result<Vec<u8>, String> {
            let mut doc = pdf_core::load(&initial_bytes).map_err(|e| e.to_string())?;
            for (p, words) in &page_words {
                pdf_core::pro::add_ocr_text_layer(&mut doc, *p, words).map_err(|e| e.to_string())?;
            }
            pdf_core::save_to_bytes(&doc).map_err(|e| e.to_string())
        })();
        let mut s = entry.shared.lock().unwrap();
        match build_res {
            Ok(out_bytes) => { s.result_base64 = Some(B64.encode(out_bytes)); s.status = "done".into(); }
            Err(e) => { s.status = "error".into(); s.error = format!("写入隐形文本层失败: {e}"); }
        }
    }).map_err(|e| {
        jobs_map().lock().unwrap().remove(&job_id);
        format!("启动后台 OCR 线程失败: {e}")
    })?;
    Ok(job_id)
}

pub fn ocr_job_status(job_id: u64) -> Result<OcrJobStatus, String> {
    let map = jobs_map().lock().unwrap();
    let entry = map.get(&job_id).ok_or_else(|| format!("OCR 任务 {job_id} 不存在或已完成清理"))?;
    let s = entry.shared.lock().unwrap();
    Ok(OcrJobStatus { job_id, state: s.status.clone(), current_page: s.current_page, total_pages: s.total_pages, error: s.error.clone() })
}

pub fn ocr_cancel_job(job_id: u64) -> Result<(), String> {
    let map = jobs_map().lock().unwrap();
    if let Some(entry) = map.get(&job_id) { entry.cancel.store(true, Ordering::Relaxed); }
    Ok(())
}

/// Commit finished OCR result bytes into AppState via caller-supplied commit closure; removes job.
pub fn take_and_apply_job_bytes<F>(job_id: u64, expected_doc_id: u64, commit: F) -> Result<String, String>
where F: FnOnce(Vec<u8>) -> Result<String, String> {
    let entry = {
        let map = jobs_map().lock().unwrap();
        map.get(&job_id).cloned().ok_or_else(|| format!("OCR 任务 {job_id} 不存在"))?
    };
    let (b64, doc_id) = {
        let s = entry.shared.lock().unwrap();
        if s.status != "done" { return Err(format!("OCR 任务尚未完成（当前状态 {}）", s.status)); }
        (s.result_base64.clone().ok_or_else(|| "任务缺少结果数据".to_string())?, s.doc_id)
    };
    if doc_id != expected_doc_id { return Err("OCR 任务文档与当前打开文档不一致，未应用结果".into()); }
    let bytes = B64.decode(b64.as_bytes()).map_err(|e| e.to_string())?;
    let out = commit(bytes)?;
    jobs_map().lock().unwrap().remove(&job_id);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Object};

    #[test]
    fn bmp_header_dpi_and_size_and_tsv_word_box_conversion() {
        let luma = vec![128u8; 20 * 10];
        let bmp = luma_to_bmp(20, 10, &luma, 300).unwrap();
        assert_eq!(&bmp[0..2], b"BM");
        assert_eq!(bmp.len(), 54 + ((20 * 3 + 3) & !3) * 10);
        let ppm = u32::from_le_bytes([bmp[38], bmp[39], bmp[40], bmp[41]]);
        assert!((ppm as i32 - 11811).abs() <= 1, "300 dpi ppm header = {ppm}");

        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
                   5\t1\t1\t1\t1\t1\t100\t50\t200\t40\t96.5\t中文测试\n\
                   5\t1\t1\t1\t1\t2\t310\t50\t100\t40\t5.0\t噪声\t\n";
        let words = parse_tesseract_tsv_words(tsv, 600.0, 800.0, 1200, 1600, 20.0);
        assert_eq!(words.len(), 1);
        assert_eq!(words[0].0, "中文测试");
        assert!((words[0].1 - 50.0).abs() < 1e-4 && (words[0].3 - 100.0).abs() < 1e-4);
        assert!((words[0].2 - 755.0).abs() < 1e-4, "y={}", words[0].2);
    }

    fn realistic_raster_source_pdf(lines: &[&str]) -> Vec<u8> {
        let mut doc = lopdf::Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let refs: Vec<&str> = lines.to_vec();
        let ef = pdf_core::font_embed::embed_cjk_font(&mut doc, &pdf_core::font_embed::collect_chars(&refs), None).unwrap();
        let cid = doc.add_object(lopdf::Stream::new(dictionary! {}, Vec::new()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => lopdf::Object::Reference(pages_id),
            "MediaBox" => vec![Object::from(0), Object::from(0), Object::from(595), Object::from(842)],
            "Resources" => dictionary! {}, "Contents" => lopdf::Object::Reference(cid),
        });
        doc.objects.insert(pages_id, lopdf::Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![lopdf::Object::from(pid)], "Count" => 1 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        let runs: Vec<pdf_core::font_embed::TextRunSpec> = lines.iter().enumerate()
            .map(|(i, l)| pdf_core::font_embed::TextRunSpec::plain(l, 56.0, 750.0 - (i as f32) * 38.0, 14.0, 0.0)).collect();
        pdf_core::font_embed::append_text_runs(&mut doc, pid, &ef, &runs).unwrap();
        pdf_core::save_to_bytes(&doc).unwrap()
    }

    #[test]
    fn bundled_tesseract_real_ocr_writes_searchable_invisible_cjk_layer() {
        let dir = bundled_ocr_dir().expect("bundled ocr dir must exist in src-tauri/ocr");
        assert!(dir.join("tesseract.exe").is_file());
        let src_lines = [
            "第一章 年度报告与财务报表附注",
            "本公司营业收入为 1250000 元，同比增长百分之十八。",
            "合并财务报表范围包括境内子公司与分支机构。",
            "二零二六年度审计报告由董事会批准对外发布。",
        ];
        let pdf_bytes = realistic_raster_source_pdf(&src_lines);
        let (bmp_bytes, iw, ih, pw, ph) = render_page_bmp(&pdf_bytes, 0, 220).unwrap();

        let tmp = std::env::temp_dir().join(format!("pdfstudio_ocr_test_{}", std::process::id()));
        let cfg = write_tsv_config(&tmp).unwrap();
        let bmp_path = tmp.join("in.bmp");
        std::fs::write(&bmp_path, &bmp_bytes).unwrap();
        let out_path = tmp.join("out.tsv");
        let cancel = AtomicBool::new(false);
        let tsv = run_tess_with_cancel(&dir.join("tesseract.exe"), &bmp_path, &cfg, &out_path, Some(&dir.join("tessdata")), "chi_sim+eng", &cancel).unwrap();
        let _ = std::fs::remove_dir_all(&tmp);
        let words = parse_tesseract_tsv_words(&tsv, pw, ph, iw, ih, 20.0);
        assert!(words.len() >= 8, "OCR found multiple words on rendered Chinese page, got {}", words.len());

        let mut doc2 = lopdf::Document::with_version("1.7");
        let pages2 = doc2.new_object_id();
        let c2 = doc2.add_object(lopdf::Stream::new(dictionary! {}, b"q 1 1 1 rg 0 0 595 842 re f Q".to_vec()));
        let p2 = doc2.add_object(dictionary! {
            "Type" => "Page", "Parent" => lopdf::Object::Reference(pages2),
            "MediaBox" => vec![Object::from(0), Object::from(0), Object::from(595), Object::from(842)],
            "Resources" => dictionary! {}, "Contents" => lopdf::Object::Reference(c2),
        });
        doc2.objects.insert(pages2, lopdf::Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![lopdf::Object::from(p2)], "Count" => 1 }));
        let cat2 = doc2.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages2 });
        doc2.trailer.set("Root", cat2);
        pdf_core::pro::add_ocr_text_layer(&mut doc2, 1, &words).unwrap();
        let extracted = pdf_core::extract_text(&doc2)[0].clone();
        // Count specific Chinese bigrams/words from source that appear in OCR text.
        let anchors = ["财务", "报表", "营业", "收入", "合并", "范围", "年度", "审计", "董事"];
        let hits = anchors.iter().filter(|a| extracted.contains(**a)).count();
        assert!(hits >= 6, "OCR invisible layer preserves >=6/9 key Chinese phrases: hits={hits} extracted={extracted:?}");
        assert!(String::from_utf8_lossy(&doc2.get_page_content(p2)).contains("3 Tr"), "invisible render mode 3 Tr used");
    }
}
