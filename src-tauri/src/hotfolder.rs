//! Hot-folder auto-batch worker: watches a folder's top-level PDFs, waits for file size stability,
//! and writes processed PDFs into a separate output subdirectory so outputs are never re-consumed.

use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HotFolderStatus {
    pub running: bool,
    pub dir: String,
    pub out_dir: String,
    pub action: String,
    pub processed: u32,
    pub last_message: String,
    pub recent: Vec<String>,
}

impl Default for HotFolderStatus {
    fn default() -> Self {
        Self { running: false, dir: String::new(), out_dir: String::new(), action: String::new(), processed: 0, last_message: String::new(), recent: Vec::new() }
    }
}

struct WorkerHandle {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    shared: Arc<Mutex<HotFolderStatus>>,
}

fn registry() -> &'static Mutex<Option<WorkerHandle>> {
    static HOT: OnceLock<Mutex<Option<WorkerHandle>>> = OnceLock::new();
    HOT.get_or_init(|| Mutex::new(None))
}

fn process_pdf_file(src: &Path, out_dir: &Path, action: &str) -> Result<(String, usize), String> {
    let bytes = std::fs::read(src).map_err(|e| format!("读取失败: {e}"))?;
    let mut doc = pdf_core::load(&bytes).map_err(|e| format!("PDF 解析失败: {e}"))?;
    if doc.is_encrypted() { return Err("文档已加密，跳过自动处理".into()); }
    match action {
        "optimize" => pdf_core::pro::optimize(&mut doc).map_err(|e| format!("压缩优化失败: {e}"))?,
        "reverse" => { pdf_core::pages_extra::reverse_pages(&mut doc).map_err(|e| format!("页序逆序失败: {e}"))?; }
        "pdfa" => {
            let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("document");
            pdf_core::pdfa::apply_pdfa2b_rules(&mut doc, stem).map_err(|e| format!("PDF/A 预处理失败: {e}"))?;
        }
        _ => return Err(format!("不支持的自动处理动作「{action}」")),
    }
    let pages = doc.get_pages().len();
    let out_bytes = pdf_core::save_to_bytes(&doc).map_err(|e| format!("保存失败: {e}"))?;
    let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("doc");
    let suffix = match action { "optimize" => "优化", "reverse" => "逆序", _ => "PDFA" };
    let out_name = format!("{stem}-{suffix}.pdf");
    let target = out_dir.join(&out_name);
    std::fs::write(&target, out_bytes).map_err(|e| format!("写入输出失败: {e}"))?;
    Ok((out_name, pages))
}

pub fn start_hotfolder(dir: String, action: String, interval_ms: Option<u64>) -> Result<HotFolderStatus, String> {
    let p = PathBuf::from(&dir);
    if !p.is_dir() { return Err(format!("监视目录不存在或不是文件夹：{dir}")); }
    if !matches!(action.as_str(), "optimize" | "reverse" | "pdfa") {
        return Err("自动处理动作仅支持 optimize（压缩优化）/ pdfa（PDF/A 预处理）/ reverse（页序逆序）".into());
    }
    let interval = Duration::from_millis(interval_ms.unwrap_or(1500).clamp(200, 30000));

    // Stop any previous watcher first (joins its thread cleanly).
    let _ = stop_hotfolder();

    let out_dir = p.join("PDFStudio输出");
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("创建输出子目录失败: {e}"))?;
    let out_dir_str = out_dir.to_string_lossy().to_string();

    let stop = Arc::new(AtomicBool::new(false));
    let shared = Arc::new(Mutex::new(HotFolderStatus {
        running: true,
        dir: dir.clone(),
        out_dir: out_dir_str,
        action: action.clone(),
        processed: 0,
        last_message: format!("正在监视文件夹，输出写入「PDFStudio输出」子目录（动作：{}）", action_label(&action)),
        recent: Vec::new(),
    }));

    let stop_c = stop.clone();
    let shared_c = shared.clone();
    let action_c = action.clone();
    let join = std::thread::spawn(move || {
        let mut seen: HashMap<PathBuf, (u64, u128, u32)> = HashMap::new();
        let mut done_sigs: HashMap<PathBuf, (u64, u128)> = HashMap::new();

        while !stop_c.load(Ordering::Relaxed) {
            if let Ok(rd) = std::fs::read_dir(&p) {
                let mut present = std::collections::HashSet::new();
                for entry in rd.flatten() {
                    let path = entry.path();
                    if !path.is_file() { continue; }
                    let ext_ok = path.extension().and_then(|s| s.to_str()).map(|e| e.eq_ignore_ascii_case("pdf")).unwrap_or(false);
                    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
                    if !ext_ok || name.starts_with("~$") { continue; }
                    present.insert(path.clone());
                    let Ok(meta) = std::fs::metadata(&path) else { continue };
                    let size = meta.len();
                    let mtime = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);

                    let entry_state = seen.entry(path.clone()).or_insert((size, mtime, 0));
                    if entry_state.0 == size && entry_state.1 == mtime {
                        entry_state.2 = entry_state.2.saturating_add(1);
                    } else {
                        *entry_state = (size, mtime, 0);
                    }
                    let stable = entry_state.2;
                    let already_done = done_sigs.get(&path).map(|&(s, m)| s == size && m == mtime).unwrap_or(false);
                    if stable >= 1 && !already_done {
                        done_sigs.insert(path.clone(), (size, mtime));
                        match process_pdf_file(&path, &out_dir, &action_c) {
                            Ok((out_name, pages)) => {
                                if let Ok(mut st) = shared_c.lock() {
                                    st.processed += 1;
                                    st.last_message = format!("已处理 {name}（{pages} 页）→ {out_name}");
                                    let msg = st.last_message.clone(); st.recent.insert(0, msg);
                                    st.recent.truncate(30);
                                }
                            }
                            Err(msg) => {
                                if let Ok(mut st) = shared_c.lock() {
                                    st.last_message = format!("跳过 {name}：{msg}");
                                }
                            }
                        }
                    }
                }
                seen.retain(|k, _| present.contains(k));
            }

            // Interruptible sleep so stop_hotfolder joins promptly
            let mut waited = Duration::ZERO;
            while waited < interval && !stop_c.load(Ordering::Relaxed) {
                let step = Duration::from_millis(100).min(interval - waited);
                std::thread::sleep(step);
                waited += step;
            }
        }
        if let Ok(mut st) = shared_c.lock() { st.running = false; }
    });

    let handle = WorkerHandle { stop, join: Some(join), shared: shared.clone() };
    if let Ok(mut slot) = registry().lock() { *slot = Some(handle); }
    shared.lock().map(|s| s.clone()).map_err(|_| "状态锁异常".to_string())
}

fn action_label(action: &str) -> &'static str {
    match action { "optimize" => "无损压缩整理", "reverse" => "页序逆序", _ => "PDF/A-2b 预处理" }
}

pub fn stop_hotfolder() -> Result<HotFolderStatus, String> {
    let taken = registry().lock().ok().and_then(|mut s| s.take());
    let Some(mut h) = taken else {
        return Ok(HotFolderStatus { last_message: "当前没有运行中的热文件夹监视".into(), ..Default::default() });
    };
    h.stop.store(true, Ordering::Relaxed);
    if let Some(j) = h.join.take() { let _ = j.join(); }
    let mut snap = h.shared.lock().map(|s| s.clone()).unwrap_or_default();
    snap.running = false;
    if !snap.last_message.contains("已停止") { snap.last_message = format!("已停止监视（本次共自动处理 {} 个文件）", snap.processed); }
    Ok(snap)
}

pub fn hotfolder_status() -> HotFolderStatus {
    if let Ok(guard) = registry().lock() {
        if let Some(h) = guard.as_ref() {
            if let Ok(s) = h.shared.lock() { return s.clone(); }
        }
    }
    HotFolderStatus { last_message: "未启动热文件夹监视".into(), ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Document, Object, Stream};

    fn two_page_pdf() -> Vec<u8> {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let fid = doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica"});
        let mut kids = Vec::new();
        for i in 1..=2 {
            let sid = doc.add_object(Stream::new(dictionary! {}, format!("BT /F1 12 Tf 72 700 Td (Page{i}) Tj ET").into_bytes()));
            let pid = doc.add_object(dictionary! {
                "Type"=>"Page","Parent"=>Object::Reference(pages_id),"MediaBox"=>vec![Object::from(0),Object::from(0),Object::from(612),Object::from(792)],
                "Resources"=>dictionary!{"Font"=>dictionary!{"F1"=>Object::Reference(fid)}},"Contents"=>Object::Reference(sid),
            });
            kids.push(Object::Reference(pid));
        }
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! {"Type"=>"Pages","Kids"=>kids,"Count"=>2}));
        let cat = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>Object::Reference(pages_id)});
        doc.trailer.set("Root", Object::Reference(cat));
        pdf_core::save_to_bytes(&doc).unwrap()
    }

    #[test]
    fn hotfolder_processes_dropped_pdf_once_and_stops_cleanly() {
        let _ = stop_hotfolder();
        let dir = std::env::temp_dir().join(format!("pdfstudio_hotfolder_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir_s = dir.to_string_lossy().to_string();

        start_hotfolder(dir_s, "reverse".into(), Some(200)).unwrap();
        // Simulate user copying a file into watched folder
        std::fs::write(dir.join("incoming.pdf"), two_page_pdf()).unwrap();

        let mut done = false;
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(100));
            let st = hotfolder_status();
            if st.processed >= 1 { done = true; break; }
        }
        assert!(done, "hotfolder did not process dropped file in time: {:?}", hotfolder_status());
        // Give a couple more intervals to ensure output is NOT re-consumed in a loop
        std::thread::sleep(Duration::from_millis(600));
        let st = hotfolder_status();
        assert_eq!(st.processed, 1, "output subdir must not be reprocessed");
        let stopped = stop_hotfolder().unwrap();
        assert!(!stopped.running);

        let out_pdf = dir.join("PDFStudio输出").join("incoming-逆序.pdf");
        assert!(out_pdf.is_file(), "expected output at {}", out_pdf.display());
        let d = pdf_core::load(&std::fs::read(out_pdf).unwrap()).unwrap();
        assert_eq!(d.get_pages().len(), 2);
        assert!(pdf_core::extract_text(&d)[0].contains("Page2"), "reverse action actually reversed pages");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
