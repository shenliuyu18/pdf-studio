//! Offline file conversions in src-tauri: isolated Office COM conversion (never touches pre-existing Office
//! instances, opens sources read-only, timeouts kill only the spawned PowerShell child PID), pure-Rust fallback,
//! isolated-profile Edge headless HTML/URL printing (verified cleanup), PDFium page image export, OFD conversion.

use serde::Serialize;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(target_os = "windows")]
fn hide_window(cmd: &mut Command) -> &mut Command {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x08000000) // CREATE_NO_WINDOW
}

#[cfg(not(target_os = "windows"))]
fn hide_window(cmd: &mut Command) -> &mut Command { cmd }

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertReport {
    pub output_path: String,
    pub page_count: usize,
    pub size_bytes: u64,
    pub method: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchItemOk {
    pub input_path: String,
    pub output_path: String,
    pub method: String,
    pub page_count: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchItemErr {
    pub input_path: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchConvertReport {
    pub succeeded: Vec<BatchItemOk>,
    pub failed: Vec<BatchItemErr>,
}

pub fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Choose non-overwriting output PDF path inside out_dir (never clobbers existing files).
pub fn unique_output_pdf_path(out_dir: &Path, input_path: &Path) -> PathBuf {
    let stem = input_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "converted".into());
    let first = out_dir.join(format!("{stem}.pdf"));
    if !first.exists() { return first; }
    for i in 1..1000u32 {
        let cand = out_dir.join(format!("{stem}_{i}.pdf"));
        if !cand.exists() { return cand; }
    }
    out_dir.join(format!("{stem}_{}.pdf", std::process::id()))
}

struct KillOnDropChild { child: std::process::Child, done: bool }
impl Drop for KillOnDropChild {
    fn drop(&mut self) {
        if !self.done {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn run_cmd_with_timeout(mut cmd: Command, timeout_secs: u64) -> Result<std::process::Output, String> {
    // For short non-IO-heavy commands: spawn writing stdout/stderr to temp files to avoid pipe buffer deadlock on long output.
    let seq = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("pdfstudio_cmd_{}_{seq}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    struct DirGuard(PathBuf);
    impl Drop for DirGuard {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }
    let _guard = DirGuard(dir.clone());
    let out_f = std::fs::File::create(dir.join("stdout.bin")).map_err(|e| e.to_string())?;
    let err_f = std::fs::File::create(dir.join("stderr.bin")).map_err(|e| e.to_string())?;
    cmd.stdout(Stdio::from(out_f)).stderr(Stdio::from(err_f)).stdin(Stdio::null());
    hide_window(&mut cmd);
    let child = cmd.spawn().map_err(|e| format!("启动子进程失败: {e}"))?;
    let mut guard = KillOnDropChild { child, done: false };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        match guard.child.try_wait() {
            Ok(Some(status)) => {
                let stdout = std::fs::read(dir.join("stdout.bin")).unwrap_or_default();
                let stderr = std::fs::read(dir.join("stderr.bin")).unwrap_or_default();
                guard.done = true;
                return Ok(std::process::Output { status, stdout, stderr });
            }
            Ok(None) => {
                if std::time::Instant::now() > deadline {
                    return Err(format!("子进程超时（{} 秒），已终止子进程 PID {}", timeout_secs, guard.child.id()));
                }
                std::thread::sleep(std::time::Duration::from_millis(120));
            }
            Err(e) => return Err(format!("查询子进程状态失败: {e}")),
        }
    }
}

fn office_image_for_prog(prog_id: &str) -> &'static str {
    match prog_id {
        "Excel.Application" => "EXCEL.EXE",
        "PowerPoint.Application" => "POWERPNT.EXE",
        _ => "WINWORD.EXE",
    }
}

fn process_pids_of_image(image: &str) -> BTreeSet<u32> {
    let mut set = BTreeSet::new();
    let mut cmd = Command::new("tasklist");
    cmd.args(["/FI", &format!("IMAGENAME eq {image}"), "/FO", "CSV", "/NH"]);
    if let Ok(o) = run_cmd_with_timeout(cmd, 8) {
        let txt = String::from_utf8_lossy(&o.stdout).into_owned();
        for line in txt.lines() {
            let parts: Vec<&str> = line.split(',').collect();
            if parts.len() >= 2 {
                if let Ok(pid) = parts[1].trim_matches('"').trim().parse::<u32>() { set.insert(pid); }
            }
        }
    }
    set
}

/// Clean up ONLY newly-spawned headless COM automation Office processes not in baseline,
/// leaving every pre-existing user Office process untouched. Verifies /Automation/-Embedding or zero MainWindowHandle.
fn cleanup_new_headless_office_pids(image: &str, baseline: &BTreeSet<u32>) {
    let current = process_pids_of_image(image);
    let new_pids: Vec<u32> = current.difference(baseline).copied().collect();
    if new_pids.is_empty() { return; }
    let pid_list = new_pids.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(",");
    let script = format!(
        "Get-CimInstance Win32_Process -Filter \"Name='{image}'\" | Where-Object {{ $_.ProcessId -in @({pid_list}) -and ($_.CommandLine -match '/Automation|-Embedding' -or (Get-Process -Id $_.ProcessId -ErrorAction SilentlyContinue).MainWindowHandle -eq 0) }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}"
    );
    let mut ps = Command::new("powershell.exe");
    ps.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
    hide_window(&mut ps);
    let _ = ps.output();
}

pub fn office_com_available(prog_id: &str) -> bool {
    if !cfg!(target_os = "windows") { return false; }
    let mut cmd = Command::new("reg");
    cmd.args(["query", &format!("HKCR\\{prog_id}"), "/ve"]);
    match run_cmd_with_timeout(cmd, 8) {
        Ok(o) => o.status.success(),
        Err(_) => false,
    }
}

fn office_prog_for_ext(ext: &str) -> Option<&'static str> {
    match ext {
        "doc" | "docx" | "rtf" => Some("Word.Application"),
        "xls" | "xlsx" | "csv" => Some("Excel.Application"),
        "ppt" | "pptx" => Some("PowerPoint.Application"),
        _ => None,
    }
}

fn build_office_ps_script(prog_id: &str, input: &Path, output: &Path) -> String {
    let inp = ps_quote(&input.to_string_lossy());
    let outp = ps_quote(&output.to_string_lossy());
    match prog_id {
        "Word.Application" => format!(
            r#"$ErrorActionPreference = 'Stop'
$inPath = {inp}
$outPath = {outp}
$app = $null
$doc = $null
try {{
    $app = New-Object -ComObject Word.Application
    $app.Visible = $false
    $app.DisplayAlerts = 0
    $doc = $app.Documents.Open($inPath, $false, $true)
    $doc.ExportAsFixedFormat($outPath, 17)
    $doc.Close(0)
}} finally {{
    if ($doc -ne $null) {{ try {{ [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($doc) }} catch {{}} }}
    if ($app -ne $null) {{ try {{ $app.Quit(0) }} catch {{}};
    $doc = $null;
    $app = $null;
    [GC]::Collect();
    [GC]::WaitForPendingFinalizers();
     try {{ [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($app) }} catch {{}} }}
    [GC]::Collect()
    [GC]::WaitForPendingFinalizers()
}}
"#
        ),
        "Excel.Application" => format!(
            r#"$ErrorActionPreference = 'Stop'
$inPath = {inp}
$outPath = {outp}
$app = $null
$wb = $null
try {{
    $app = New-Object -ComObject Excel.Application
    $app.Visible = $false
    $app.DisplayAlerts = $false
    $wb = $app.Workbooks.Open($inPath, 0, $true)
    foreach ($ws in $wb.Worksheets) {{
        try {{ $ws.PageSetup.Zoom = $false; $ws.PageSetup.FitToPagesWide = 1; $ws.PageSetup.FitToPagesTall = 0 }} catch {{}}
    }}
    $wb.ExportAsFixedFormat(0, $outPath)
    $wb.Close($false)
}} finally {{
    if ($wb -ne $null) {{ try {{ [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($wb) }} catch {{}} }}
    if ($app -ne $null) {{ try {{ $app.Quit() }} catch {{}};
    $wb = $null; $pres = $null;
    $app = $null;
    [GC]::Collect();
    [GC]::WaitForPendingFinalizers();
     try {{ [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($app) }} catch {{}} }}
    [GC]::Collect()
    [GC]::WaitForPendingFinalizers()
}}
"#
        ),
        "PowerPoint.Application" => format!(
            r#"$ErrorActionPreference = 'Stop'
$inPath = {inp}
$outPath = {outp}
$app = $null
$pres = $null
try {{
    $app = New-Object -ComObject PowerPoint.Application
    $pres = $app.Presentations.Open($inPath, $true, $true, $false)
    $pres.SaveAs($outPath, 32)
    $pres.Close()
}} finally {{
    if ($pres -ne $null) {{ try {{ [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($pres) }} catch {{}} }}
    if ($app -ne $null) {{ try {{ $app.Quit() }} catch {{}};
    $wb = $null; $pres = $null;
    $app = $null;
    [GC]::Collect();
    [GC]::WaitForPendingFinalizers();
     try {{ [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($app) }} catch {{}} }}
    [GC]::Collect()
    [GC]::WaitForPendingFinalizers()
}}
"#
        ),
        _ => String::new(),
    }
}

/// Run isolated PowerShell COM conversion with -Command - via stdin. Returns (page_count, stderr_tail).
pub fn run_office_com_conversion(input: &Path, output: &Path, ext: &str, timeout_secs: u64) -> Result<usize, String> {
    let prog_id = office_prog_for_ext(ext).ok_or_else(|| format!("扩展名 .{ext} 不支持 Office COM 转换"))?;
    let baseline_pids = process_pids_of_image(office_image_for_prog(prog_id));
    if !office_com_available(prog_id) {
        return Err(format!("本机未注册 {prog_id} COM 组件"));
    }
    let script = build_office_ps_script(prog_id, input, output);
    let seq = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let tmp_dir = std::env::temp_dir().join(format!("pdfstudio_ps_{}_{seq}", std::process::id()));
    std::fs::create_dir_all(&tmp_dir).map_err(|e| e.to_string())?;
    let out_file = tmp_dir.join("stdout.txt");
    let err_file = tmp_dir.join("stderr.txt");
    struct Cleanup {
        dir: PathBuf,
        child: Option<std::process::Child>,
    }
    impl Drop for Cleanup {
        fn drop(&mut self) {
            if let Some(mut c) = self.child.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    let ps1_path = tmp_dir.join("convert.ps1");
    let mut ps1_bytes = vec![0xEF, 0xBB, 0xBF]; // UTF-8 BOM so Windows PowerShell 5.1 parses UTF-8 Chinese paths accurately
    ps1_bytes.extend_from_slice(script.as_bytes());
    std::fs::write(&ps1_path, &ps1_bytes).map_err(|e| format!("写入临时转换脚本失败: {e}"))?;
    let mut ps = Command::new("powershell.exe");
    ps.args(["-STA", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&ps1_path)
        .stdout(Stdio::from(std::fs::File::create(&out_file).map_err(|e| e.to_string())?))
        .stderr(Stdio::from(std::fs::File::create(&err_file).map_err(|e| e.to_string())?))
        .stdin(Stdio::null());
    hide_window(&mut ps);
    let child = ps.spawn().map_err(|e| format!("启动 PowerShell 转换子进程失败: {e}"))?;
    let mut guard = Cleanup { dir: tmp_dir, child: Some(child) };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    let ok_status = loop {
        match guard.child.as_mut().unwrap().try_wait() {
            Ok(Some(st)) => break st.success(),
            Ok(None) => {
                if std::time::Instant::now() > deadline {
                    return Err(format!("Office COM 转换超时（{} 秒），已终止该转换子进程", timeout_secs));
                }
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            Err(e) => return Err(format!("读取转换进程状态失败: {e}")),
        }
    };
    guard.child = None; // already reaped by try_wait; don't kill reused PID
    // Allow Office COM server natural shutdown, then clean only newly spawned headless automation PIDs.
    let image_name = office_image_for_prog(prog_id);
    let grace_end = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        let cur = process_pids_of_image(image_name);
        let new_cnt = cur.difference(&baseline_pids).count();
        if new_cnt == 0 { break; }
        if std::time::Instant::now() >= grace_end {
            cleanup_new_headless_office_pids(image_name, &baseline_pids);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(400));
    }
    let err_txt = std::fs::read(&err_file).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    if !ok_status {
        let tail: String = err_txt.trim().chars().take(600).collect();
        return Err(format!("Office COM 返回非零状态: {tail}"));
    }
    let meta = std::fs::metadata(output).map_err(|_| "Office COM 未生成输出 PDF 文件".to_string())?;
    if meta.len() < 100 { return Err(format!("Office COM 生成的 PDF 文件为空: {}", err_txt.trim())); }
    let d = pdf_core::load(&std::fs::read(output).map_err(|e| e.to_string())?).map_err(|e| format!("转换结果不是有效 PDF: {e}"))?;
    Ok(d.get_pages().len())
}

fn write_and_verify_pdf(pdf_bytes: &[u8], output: &Path) -> Result<usize, String> {
    let d = pdf_core::load(pdf_bytes).map_err(|e| format!("生成的 PDF 无法解析: {e}"))?;
    let pages = d.get_pages().len();
    std::fs::write(output, pdf_bytes).map_err(|e| format!("写入输出 PDF 失败: {e}"))?;
    Ok(pages)
}

pub fn convert_office_file_to_pdf(input_path: &str, output_pdf: &str, prefer_pure: bool) -> Result<ConvertReport, String> {
    let in_p = Path::new(input_path);
    let out_p = Path::new(output_pdf);
    let ext = in_p.extension().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    if !in_p.is_file() { return Err(format!("输入文件不存在: {input_path}")); }

    let is_image = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "bmp" | "webp" | "gif" | "tif" | "tiff");
    if is_image {
        let bytes = std::fs::read(in_p).map_err(|e| e.to_string())?;
        let pdf = pdf_core::convert_v2::images_to_pdf(&[(in_p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(), bytes)], true).map_err(|e| e.to_string())?;
        let pages = write_and_verify_pdf(&pdf, out_p)?;
        return Ok(ConvertReport { output_path: out_p.to_string_lossy().into_owned(), page_count: pages, size_bytes: pdf.len() as u64, method: "pure-rust-image".into(), message: "图片已合成 PDF 页面".into() });
    }
    if ext == "txt" {
        let bytes = std::fs::read(in_p).map_err(|e| e.to_string())?;
        let pdf = pdf_core::convert_v2::txt_to_pdf(&bytes, 11.0, 595.28, 841.89).map_err(|e| e.to_string())?;
        let pages = write_and_verify_pdf(&pdf, out_p)?;
        return Ok(ConvertReport { output_path: out_p.to_string_lossy().into_owned(), page_count: pages, size_bytes: pdf.len() as u64, method: "pure-rust-txt".into(), message: "TXT（自动识别编码并嵌入中文字体）已转换为 PDF".into() });
    }
    if !prefer_pure {
        if let Some(prog_id) = office_prog_for_ext(&ext) {
            if office_com_available(prog_id) {
                match run_office_com_conversion(in_p, out_p, &ext, 90) {
                    Ok(pages) => {
                        let size = std::fs::metadata(out_p).map(|m| m.len()).unwrap_or(0);
                        return Ok(ConvertReport {
                            output_path: out_p.to_string_lossy().into_owned(), page_count: pages, size_bytes: size,
                            method: "office-com".into(),
                            message: format!("已通过本机 Office COM（独立实例、只读打开源文件）转换为 {pages} 页 PDF"),
                        });
                    }
                    Err(com_err) => {
                        // Fall back to pure parser below and note COM failure honestly.
                        let pure_ext_ok = matches!(ext.as_str(), "docx" | "xlsx" | "pptx");
                        if pure_ext_ok {
                            let raw = std::fs::read(in_p).map_err(|e| e.to_string())?;
                            let pdf = pdf_core::convert_v2::office_pure_to_pdf(&raw, &ext).map_err(|pe| format!("COM 失败（{com_err}），纯 Rust 回退也失败: {pe}"))?;
                            let pages = write_and_verify_pdf(&pdf, out_p)?;
                            return Ok(ConvertReport {
                                output_path: out_p.to_string_lossy().into_owned(), page_count: pages, size_bytes: pdf.len() as u64,
                                method: "pure-rust-fallback".into(),
                                message: format!("Office COM 不可用/失败（{com_err}），已自动使用纯 Rust 离线解析转换（{pages} 页）"),
                            });
                        } else {
                            return Err(format!("Office COM 转换失败且该旧二进制格式（.{ext}）无纯 Rust 解析器: {com_err}"));
                        }
                    }
                }
            }
        }
    }
    let raw = std::fs::read(in_p).map_err(|e| e.to_string())?;
    let pdf = pdf_core::convert_v2::office_pure_to_pdf(&raw, &ext).map_err(|e| e.to_string())?;
    let pages = write_and_verify_pdf(&pdf, out_p)?;
    Ok(ConvertReport {
        output_path: out_p.to_string_lossy().into_owned(), page_count: pages, size_bytes: pdf.len() as u64,
        method: "pure-rust".into(), message: format!("已通过纯 Rust 离线解析器转换为 {pages} 页 PDF（无需本机 Office）"),
    })
}

pub fn convert_batch(paths: &[String], out_dir: &str, prefer_pure: bool) -> BatchConvertReport {
    let dir = Path::new(out_dir);
    let mut rep = BatchConvertReport { succeeded: Vec::new(), failed: Vec::new() };
    if std::fs::create_dir_all(dir).is_err() {
        for p in paths { rep.failed.push(BatchItemErr { input_path: p.clone(), error: "无法创建输出目录".into() }); }
        return rep;
    }
    for p in paths {
        let out_p = unique_output_pdf_path(dir, Path::new(p));
        let out_str = out_p.to_string_lossy().into_owned();
        match convert_office_file_to_pdf(p, &out_str, prefer_pure) {
            Ok(r) => rep.succeeded.push(BatchItemOk { input_path: p.clone(), output_path: r.output_path, method: r.method, page_count: r.page_count }),
            Err(e) => {
                // Individual file failure never stops the rest of the batch.
                let _ = std::fs::remove_file(&out_p);
                rep.failed.push(BatchItemErr { input_path: p.clone(), error: e });
            }
        }
    }
    rep
}

pub fn find_edge_exe() -> Option<PathBuf> {
    let mut cands = Vec::new();
    for key in ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"] {
        if let Ok(v) = std::env::var(key) {
            cands.push(PathBuf::from(v).join("Microsoft").join("Edge").join("Application").join("msedge.exe"));
        }
    }
    cands.into_iter().find(|p| p.is_file())
}

pub fn html_or_url_via_edge(input: &str, output_pdf: &str, is_url: bool, timeout_secs: u64) -> Result<ConvertReport, String> {
    let edge = find_edge_exe().ok_or_else(|| "未找到本机 Microsoft Edge 浏览器（可改用纯 Rust HTML 文本排版转换）".to_string())?;
    if is_url {
        let u = input.trim();
        if !(u.starts_with("https://") || u.starts_with("http://")) {
            return Err("网页 URL 仅支持 http:// 或 https:// 协议（禁止本地 file: 或其他脚本协议）".into());
        }
    }
    let out_p = Path::new(output_pdf);
    if let Some(parent) = out_p.parent() { std::fs::create_dir_all(parent).map_err(|e| e.to_string())?; }

    let seq = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let profile_dir = std::env::temp_dir().join(format!("pdfstudio_edge_profile_{}_{}", std::process::id(), seq));
    std::fs::create_dir_all(&profile_dir).map_err(|e| e.to_string())?;
    struct ProfileCleanup {
        dir: PathBuf,
        child: Option<std::process::Child>,
        force_kill_after_exit: bool,
    }
    impl Drop for ProfileCleanup {
        fn drop(&mut self) {
            if let Some(mut c) = self.child.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
            if self.force_kill_after_exit {
                // Edge sometimes leaves helper processes attached to profile briefly; kill by unique profile dir arg ONLY.
                let pat = self.dir.to_string_lossy().replace('\'', "''");
                let mut ps = Command::new("powershell.exe");
                ps.args(["-NoProfile", "-NonInteractive", "-Command",
                    &format!("Get-CimInstance Win32_Process -Filter \"Name='msedge.exe'\" | Where-Object {{ $_.CommandLine -like '*{pat}*' }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}")]);
                hide_window(&mut ps);
                let _ = ps.output();
            }
            // Remove temp profile directory (retry once after short settle).
            for _ in 0..3 {
                if std::fs::remove_dir_all(&self.dir).is_ok() { break; }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
        }
    }

    let target_arg = if is_url {
        input.trim().to_string()
    } else if Path::new(input).is_file() {
        let abs = std::fs::canonicalize(input).map_err(|e| e.to_string())?;
        format!("file:///{}", abs.to_string_lossy().replace('\\', "/"))
    } else {
        // Treat input as inline HTML string -> write to temp html inside profile dir
        let html_path = profile_dir.join("input.html");
        std::fs::write(&html_path, format!("<!DOCTYPE html><html><head><meta charset=\"utf-8\"></head><body>{}</body></html>", input))
            .map_err(|e| e.to_string())?;
        format!("file:///{}", html_path.to_string_lossy().replace('\\', "/"))
    };

    let abs_out = if out_p.is_absolute() { out_p.to_path_buf() } else {
        std::env::current_dir().map_err(|e| e.to_string())?.join(out_p)
    };
    if abs_out.exists() { let _ = std::fs::remove_file(&abs_out); }

    let mut cmd = Command::new(&edge);
    cmd.args([
        "--headless=new", "--disable-gpu", "--no-first-run", "--no-default-browser-check",
        "--disable-extensions", "--disable-background-networking", "--mute-audio",
        &format!("--user-data-dir={}", profile_dir.to_string_lossy()),
        "--no-pdf-header-footer",
        &format!("--print-to-pdf={}", abs_out.to_string_lossy()),
        &target_arg,
    ]).stdout(Stdio::null()).stderr(Stdio::null()).stdin(Stdio::null());
    hide_window(&mut cmd);
    let child = cmd.spawn().map_err(|e| format!("启动 Edge 无头打印失败: {e}"))?;
    let mut guard = ProfileCleanup { dir: profile_dir, child: Some(child), force_kill_after_exit: false };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        let mut child_done = false;
        let mut exit_ok = true;
        match guard.child.as_mut().unwrap().try_wait() {
            Ok(Some(st)) => { child_done = true; exit_ok = st.success(); }
            Ok(None) => {}
            Err(e) => return Err(format!("读取 Edge 进程状态失败: {e}")),
        }
        if child_done { guard.child = None; }
        let out_ready = std::fs::metadata(&abs_out).map(|m| m.len() > 500).unwrap_or(false);
        if out_ready {
            // Output PDF written: clean up remaining Edge helper process for this isolated profile via Drop guard.
            if let Some(mut c) = guard.child.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
            guard.force_kill_after_exit = true;
            break;
        }
        if child_done {
            return Err(if !exit_ok { "Edge 无头打印失败（非零退出码）".into() } else { "Edge 已退出但未生成有效 PDF".into() });
        }
        if std::time::Instant::now() > deadline {
            return Err("Edge 无头打印超时，已清理进程与临时配置".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    // Wait up to 3s for remaining Edge helpers of this unique profile to exit on their own; then force-clean any stragglers.
    std::thread::sleep(std::time::Duration::from_millis(400));
    guard.force_kill_after_exit = true;
    let pdf = std::fs::read(&abs_out).map_err(|e| format!("读取生成 PDF 失败: {e}"))?;
    let pages = pdf_core::load(&pdf).map_err(|e| format!("Edge 生成文件非有效 PDF: {e}"))?.get_pages().len();
    Ok(ConvertReport {
        output_path: abs_out.to_string_lossy().into_owned(), page_count: pages, size_bytes: pdf.len() as u64,
        method: "edge-headless".into(), message: format!("已通过本机 Edge 无头打印（隔离临时配置目录，已清理）转换为 {pages} 页 PDF"),
    })
}

/// Export PDF pages as high-resolution PNG or JPEG files in out_dir via PDFium rendering.
pub fn export_pdf_pages_images(bytes: &[u8], out_dir: &str, format: &str, dpi: u32) -> Result<usize, String> {
    use crate::pdfium_engine::{shared_pdfium, RawDoc, RawPage, PDFIUM_OP_LOCK};
    let out_d = Path::new(out_dir);
    std::fs::create_dir_all(out_d).map_err(|e| e.to_string())?;
    let is_jpg = format.eq_ignore_ascii_case("jpg") || format.eq_ignore_ascii_case("jpeg");
    let dpi_eff = dpi.clamp(72, 400);
    let _lock = PDFIUM_OP_LOCK.lock().unwrap();
    let pdf = shared_pdfium()?;
    let b = pdf.bindings();
    let raw = RawDoc::open(b, bytes, None)?;
    let count = b.FPDF_GetPageCount(raw.h).max(0) as usize;
    let mut saved = 0usize;
    for p in 0..count {
        let pg = RawPage::open(b, raw.h, p as i32)?;
        let pw = b.FPDF_GetPageWidthF(pg.h).max(1.0);
        let ph = b.FPDF_GetPageHeightF(pg.h).max(1.0);
        let scale = dpi_eff as f32 / 72.0;
        let w = (pw * scale).round().max(32.0) as i32;
        let h = (ph * scale).round().max(32.0) as i32;
        let bmp = b.FPDFBitmap_CreateEx(w, h, 4, std::ptr::null_mut(), 0);
        if bmp.is_null() { continue; }
        b.FPDFBitmap_FillRect(bmp, 0, 0, w, h, 0xFFFFFFFF);
        b.FPDF_RenderPageBitmap(bmp, pg.h, 0, 0, w, h, 0, 1);
        let stride = b.FPDFBitmap_GetStride(bmp) as usize;
        let ptr = b.FPDFBitmap_GetBuffer(bmp) as *const u8;
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        if !ptr.is_null() {
            unsafe {
                for y in 0..h as usize {
                    let row = ptr.add(y * stride);
                    for x in 0..w as usize {
                        let q = row.add(x * 4);
                        rgb.push(*q.add(2)); rgb.push(*q.add(1)); rgb.push(*q);
                    }
                }
            }
        }
        b.FPDFBitmap_Destroy(bmp);
        let fname = if is_jpg { format!("page_{:03}.jpg", p + 1) } else { format!("page_{:03}.png", p + 1) };
        let target = out_d.join(fname);
        if is_jpg {
            let mut buf = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 92)
                .encode(&rgb, w as u32, h as u32, image::ExtendedColorType::Rgb8).map_err(|e| e.to_string())?;
            std::fs::write(&target, &buf).map_err(|e| e.to_string())?;
        } else {
            let rgb_buf = image::RgbImage::from_raw(w as u32, h as u32, rgb).ok_or_else(|| "RGB 缓冲长度异常".to_string())?;
            image::DynamicImage::ImageRgb8(rgb_buf).save_with_format(&target, image::ImageFormat::Png).map_err(|e| e.to_string())?;
        }
        saved += 1;
    }
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn office_procs() -> BTreeSet<u32> {
        let mut set = BTreeSet::new();
        let mut cmd = Command::new("tasklist");
        cmd.args(["/FI", "IMAGENAME eq WINWORD.EXE", "/FO", "CSV", "/NH"]);
        if let Ok(out) = run_cmd_with_timeout(cmd, 10) {
            let txt = String::from_utf8_lossy(&out.stdout).into_owned();
            for line in txt.lines() {
                let parts: Vec<&str> = line.split(',').collect();
                if parts.len() >= 2 {
                    let pid_str = parts[1].trim_matches('"').trim();
                    if let Ok(pid) = pid_str.parse::<u32>() { set.insert(pid); }
                }
            }
        }
        set
    }

    #[test]
    fn ps_quote_and_unique_non_overwrite_output_path() {
        assert_eq!(ps_quote("a'b"), "'a''b'");
        let dir = std::env::temp_dir().join(format!("pdfstudio_unique_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let inp = dir.join("季度报告.docx");
        let out1 = unique_output_pdf_path(&dir, &inp);
        assert!(out1.ends_with("季度报告.pdf"));
        std::fs::write(&out1, b"existing").unwrap();
        let out2 = unique_output_pdf_path(&dir, &inp);
        assert_ne!(out1, out2, "never overwrites existing PDF");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pure_office_conversion_preserves_source_and_batch_continues_on_bad_files() {
        let dir = std::env::temp_dir().join(format!("pdfstudio_pure_conv_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let mut pdf_src = lopdf::Document::new();
        let _ = &mut pdf_src;
        let txt_pdf = pdf_core::convert_v2::txt_to_pdf("第一章 业务概览\n本季度净利润稳步增长。".as_bytes(), 12.0, 595.28, 841.89).unwrap();
        let docx_bytes = pdf_core::openxml::export_docx(&txt_pdf, "flow").unwrap();
        let docx_path = dir.join("测试文档.docx");
        std::fs::write(&docx_path, &docx_bytes).unwrap();
        let before = std::fs::read(&docx_path).unwrap();

        let out_pdf = dir.join("out_pure.pdf");
        let rep = convert_office_file_to_pdf(docx_path.to_str().unwrap(), out_pdf.to_str().unwrap(), true).unwrap();
        assert_eq!(rep.method, "pure-rust");
        assert!(rep.page_count >= 1 && rep.size_bytes > 200);
        assert_eq!(std::fs::read(&docx_path).unwrap(), before, "source DOCX bytes unchanged");

        // Batch with one nonexistent/bad file: must continue and succeed on valid ones.
        let batch = convert_batch(&[
            dir.join("不存在文件.docx").to_string_lossy().into_owned(),
            docx_path.to_string_lossy().into_owned(),
        ], dir.join("batch_out").to_str().unwrap(), true);
        assert_eq!(batch.succeeded.len(), 1);
        assert_eq!(batch.failed.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn real_office_com_isolated_conversion_does_not_modify_input_or_leave_winword() {
        if !office_com_available("Word.Application") { return; } // Skip on runners without MS Word
        let dir = std::env::temp_dir().join(format!("pdfstudio_com_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let txt_pdf = pdf_core::convert_v2::txt_to_pdf("Word COM 隔离转换验收文档\n第二行中文正文内容验证。".as_bytes(), 12.0, 595.28, 841.89).unwrap();
        let docx_bytes = pdf_core::openxml::export_docx(&txt_pdf, "layout").unwrap();
        let docx_path = dir.join("com_input.docx");
        std::fs::write(&docx_path, &docx_bytes).unwrap();
        let input_before = std::fs::read(&docx_path).unwrap();
        let pids_before = office_procs();

        let out_pdf = dir.join("com_out.pdf");
        let rep = convert_office_file_to_pdf(docx_path.to_str().unwrap(), out_pdf.to_str().unwrap(), false).unwrap();
        assert_eq!(rep.method, "office-com", "must actually use Office COM (report: {})", rep.message);
        assert!(rep.page_count >= 1);
        assert_eq!(std::fs::read(&docx_path).unwrap(), input_before, "input document untouched (read-only COM open)");

        // Verify no new WINWORD processes remain within up to 15s after Quit.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            let now = office_procs();
            let new_pids: Vec<u32> = now.difference(&pids_before).copied().collect();
            if new_pids.is_empty() { break; }
            assert!(std::time::Instant::now() < deadline, "COM conversion left lingering new WINWORD PIDs: {new_pids:?}");
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        // Confirm pre-existing baseline WINWORD processes were NOT killed.
        let final_set = office_procs();
        for base_pid in &pids_before {
            assert!(final_set.contains(base_pid), "pre-existing user Word process {base_pid} must never be killed!");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edge_headless_html_to_pdf_cleans_isolated_profile_and_processes() {
        if find_edge_exe().is_none() { return; }
        let dir = std::env::temp_dir().join(format!("pdfstudio_edge_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let html = "<h1>网页离线转 PDF 验证标题</h1><p>这是由本机 Edge 无头打印引擎生成的中文段落内容。</p>";
        let out_pdf = dir.join("edge_out.pdf");
        let profile_dirs = || -> std::collections::BTreeSet<String> {
            std::fs::read_dir(std::env::temp_dir()).unwrap().filter_map(|e| e.ok())
                .filter_map(|e| { let n = e.file_name().to_string_lossy().into_owned(); if n.starts_with("pdfstudio_edge_profile_") { Some(n) } else { None } }).collect()
        };
        let before_dirs = profile_dirs();
        let rep = html_or_url_via_edge(html, out_pdf.to_str().unwrap(), false, 45).unwrap();
        assert_eq!(rep.method, "edge-headless");
        assert!(rep.page_count >= 1);
        let after_dirs = profile_dirs();
        let new_leftovers: Vec<&String> = after_dirs.difference(&before_dirs).collect();
        assert!(new_leftovers.is_empty(), "new isolated Edge temp profile dirs left behind: {new_leftovers:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn real_excel_and_powerpoint_com_isolated_conversions() {
        if !office_com_available("Excel.Application") || !office_com_available("PowerPoint.Application") { return; }
        let dir = std::env::temp_dir().join(format!("pdfstudio_xl_ppt_com_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let txt_pdf = pdf_core::convert_v2::txt_to_pdf("表格与演示文稿 COM 转换测试\n季度收入  880000.00\n毛利率  31%".as_bytes(), 12.0, 595.28, 841.89).unwrap();
        let xlsx_path = dir.join("in.xlsx");
        std::fs::write(&xlsx_path, pdf_core::openxml::export_xlsx(&txt_pdf).unwrap()).unwrap();
        let pptx_path = dir.join("in.pptx");
        std::fs::write(&pptx_path, pdf_core::openxml::export_pptx(&txt_pdf).unwrap()).unwrap();

        for (src, ext, img_name) in [(&xlsx_path, "xlsx", "EXCEL.EXE"), (&pptx_path, "pptx", "POWERPNT.EXE")] {
            let baseline = process_pids_of_image(img_name);
            let src_before = std::fs::read(src).unwrap();
            let out_pdf = dir.join(format!("{ext}_com_out.pdf"));
            let rep = convert_office_file_to_pdf(src.to_str().unwrap(), out_pdf.to_str().unwrap(), false).unwrap();
            assert_eq!(rep.method, "office-com", "{ext} COM conversion should succeed (message: {})", rep.message);
            assert!(rep.page_count >= 1);
            assert_eq!(std::fs::read(src).unwrap(), src_before, "{ext} source bytes unchanged");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                let now = process_pids_of_image(img_name);
                if now.difference(&baseline).count() == 0 { break; }
                assert!(std::time::Instant::now() < deadline, "{img_name} leftover automation processes not cleaned");
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
