use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tauri::State;

use crate::pdfium_engine::{shared_pdfium, PDFIUM_OP_LOCK};
use crate::{commit_bytes_return, doc_bytes, AppState};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LatexToolchainInfo {
    pub available: bool,
    pub bin_dir: String,
    pub xelatex: String,
    pub pdflatex: String,
    pub lualatex: String,
    pub latexmk: String,
    pub synctex: String,
}

fn candidate_tex_bin_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(custom) = std::env::var("PDF_STUDIO_TEX_DIR") {
        let p = PathBuf::from(custom.trim());
        if p.is_dir() {
            dirs.push(p);
        }
    }
    if let Ok(path_env) = std::env::var("PATH") {
        for d in std::env::split_paths(&path_env) {
            if d.is_dir() {
                dirs.push(d);
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        for drive in ["C:\\texlive", "D:\\texlive"] {
            let root = PathBuf::from(drive);
            if let Ok(rd) = std::fs::read_dir(&root) {
                let mut year_dirs: Vec<PathBuf> = rd
                    .filter_map(|e| e.ok().map(|x| x.path()))
                    .filter(|p| {
                        p.is_dir()
                            && p.file_name()
                                .map(|n| n.to_string_lossy().chars().all(|c| c.is_ascii_digit()))
                                .unwrap_or(false)
                    })
                    .collect();
                year_dirs.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
                for yd in year_dirs {
                    for sub in ["bin/windows", "bin/win32"] {
                        let bd = yd.join(sub);
                        if bd.is_dir() {
                            dirs.push(bd);
                        }
                    }
                }
            }
        }
    }
    dirs.dedup();
    dirs
}

fn find_tex_binary(stem: &str) -> Option<PathBuf> {
    let exe_name = format!("{}{}", stem, std::env::consts::EXE_SUFFIX);
    for dir in candidate_tex_bin_dirs() {
        let p = dir.join(&exe_name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn pstr(p: Option<PathBuf>) -> String {
    p.map(|x| x.to_string_lossy().into_owned()).unwrap_or_default()
}

fn synctex_binary() -> Result<PathBuf, String> {
    find_tex_binary("synctex").ok_or_else(|| {
        "未找到 synctex 可执行文件，请确认本机已安装 TeX Live 或 MiKTeX 并加入 PATH".to_string()
    })
}

#[tauri::command]
pub fn latex_toolchain_status() -> LatexToolchainInfo {
    let xelatex = find_tex_binary("xelatex");
    let bin_dir = xelatex
        .as_ref()
        .and_then(|p| p.parent())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| {
            find_tex_binary("pdflatex")
                .as_ref()
                .and_then(|p| p.parent())
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
    let pdflatex = find_tex_binary("pdflatex");
    let lualatex = find_tex_binary("lualatex");
    let available = xelatex.is_some() || pdflatex.is_some() || lualatex.is_some();
    LatexToolchainInfo {
        available,
        bin_dir,
        xelatex: pstr(xelatex),
        pdflatex: pstr(pdflatex),
        lualatex: pstr(lualatex),
        latexmk: pstr(find_tex_binary("latexmk")),
        synctex: pstr(find_tex_binary("synctex")),
    }
}

struct KillOnDrop { child: std::process::Child, done: bool }
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if !self.done {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn run_hidden_process(exe: &Path, args: &[OsString], cwd: &Path, timeout_secs: u64) -> Result<(i32, String, String), String> {
    let seq = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = std::env::temp_dir().join(format!("pdfstudio_tex_cmd_{}_{seq}", std::process::id()));
    std::fs::create_dir_all(&tmp).map_err(|e| format!("创建子进程临时目录失败: {e}"))?;
    struct DirGuard(PathBuf);
    impl Drop for DirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _guard = DirGuard(tmp.clone());

    let out_f = std::fs::File::create(tmp.join("stdout.bin")).map_err(|e| e.to_string())?;
    let err_f = std::fs::File::create(tmp.join("stderr.bin")).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(out_f))
        .stderr(Stdio::from(err_f));
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let child = cmd.spawn().map_err(|e| format!("启动子进程失败 ({}): {e}", exe.display()))?;
    let mut guard = KillOnDrop { child, done: false };
    let timeout = timeout_secs.clamp(3, 600);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout);
    loop {
        match guard.child.try_wait() {
            Ok(Some(status)) => {
                let stdout = std::fs::read(tmp.join("stdout.bin")).unwrap_or_default();
                let stderr = std::fs::read(tmp.join("stderr.bin")).unwrap_or_default();
                guard.done = true;
                return Ok((
                    status.code().unwrap_or(-1),
                    String::from_utf8_lossy(&stdout).into_owned(),
                    String::from_utf8_lossy(&stderr).into_owned(),
                ));
            }
            Ok(None) => {
                if std::time::Instant::now() > deadline {
                    return Err(format!("子进程超时（{timeout} 秒），已终止子进程 PID {}", guard.child.id()));
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(e) => return Err(format!("查询子进程状态失败: {e}")),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LatexCompileRequest {
    pub source_path: Option<String>,
    pub tex_content: Option<String>,
    pub engine: Option<String>,
    pub passes: Option<u32>,
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LatexCompileResult {
    pub success: bool,
    pub exit_code: i32,
    pub pdf_path: String,
    pub tex_path: String,
    pub synctex_path: String,
    pub log_tail: String,
    pub error_summary: String,
    pub duration_ms: u128,
    pub engine: String,
    pub page_count: usize,
}

fn tail_chars(s: &str, max_chars: usize) -> String {
    let total = s.chars().count();
    if total <= max_chars {
        s.to_string()
    } else {
        s.chars().skip(total - max_chars).collect()
    }
}

fn extract_tex_errors(log: &str, stderr: &str) -> String {
    let mut errs: Vec<String> = Vec::new();
    let lines: Vec<&str> = log.lines().collect();
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim();
        if t.starts_with('!') || (t.contains(".tex:") && t.contains(':')) {
            let ctx: Vec<&str> = lines[i..(i + 4).min(lines.len())].to_vec();
            errs.push(ctx.join(" "));
            if errs.len() >= 3 {
                break;
            }
        }
    }
    if errs.is_empty() {
        let st: Vec<&str> = stderr.lines().filter(|l| !l.trim().is_empty()).take(6).collect();
        errs = st.into_iter().map(|s| s.trim().to_string()).collect();
    }
    tail_chars(&errs.join("\n"), 1500)
}

fn prune_stale_tex_jobs() {
    let root = std::env::temp_dir().join("pdf_studio_latex");
    let Ok(rd) = std::fs::read_dir(&root) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with("job_") { continue; }
        let stale = e.metadata().and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .map(|d| d.as_secs() > 24 * 3600)
            .unwrap_or(false);
        if stale { let _ = std::fs::remove_dir_all(e.path()); }
    }
}

fn run_latex_compile_inner(req: LatexCompileRequest) -> Result<LatexCompileResult, String> {
    let engine = req.engine.as_deref().unwrap_or("xelatex").trim().to_string();
    if !["xelatex", "pdflatex", "lualatex"].contains(&engine.as_str()) {
        return Err("不支持的编译引擎（仅允许 xelatex / pdflatex / lualatex）".into());
    }
    prune_stale_tex_jobs();
    let exe = find_tex_binary(&engine)
        .ok_or_else(|| format!("未在 PATH 或 TeX Live 安装目录中找到 {engine}，请确认已安装 TeX Live/MiKTeX"))?;

    let (work_dir, tex_path) = if let Some(sp) = req.source_path.as_ref().filter(|s| !s.trim().is_empty()) {
        let tp = PathBuf::from(sp.trim());
        if !tp.is_file() {
            return Err(format!(".tex 源文件不存在：{}", tp.display()));
        }
        if !tp.extension().map(|e| e.eq_ignore_ascii_case("tex")).unwrap_or(false) {
            return Err("源文件扩展名必须是 .tex".into());
        }
        let parent = tp.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
        (parent, tp)
    } else {
        let content = req.tex_content.as_deref().unwrap_or("");
        if content.trim().is_empty() {
            return Err("LaTeX 源码为空".into());
        }
        if content.len() > 5 * 1024 * 1024 {
            return Err("LaTeX 源码超过 5MB 上限".into());
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir()
            .join("pdf_studio_latex")
            .join(format!("job_{}_{}", std::process::id(), nanos));
        std::fs::create_dir_all(&dir).map_err(|e| format!("创建编译目录失败: {e}"))?;
        let body = if content.contains("\\documentclass") {
            content.to_string()
        } else {
            format!("\\documentclass[UTF8]{{ctexart}}\n\\usepackage{{amsmath,amssymb}}\n\\begin{{document}}\n{content}\n\\end{{document}}\n")
        };
        let tp = dir.join("main.tex");
        std::fs::write(&tp, body.as_bytes()).map_err(|e| format!("写入临时 .tex 失败: {e}"))?;
        (dir, tp)
    };

    let raw_name = tex_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .ok_or_else(|| "无效的 .tex 文件名".to_string())?;
    if raw_name.starts_with('-') || raw_name.contains(':') {
        return Err(format!("不安全的 .tex 文件名（不能以 '-' 开头或包含冒号）：{raw_name}"));
    }
    let file_name: OsString = format!("./{raw_name}").into();
    let stem = tex_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "main".into());
    let passes = req.passes.unwrap_or(1).clamp(1, 3);
    let timeout = req.timeout_secs.unwrap_or(60).clamp(5, 300);
    let start = std::time::Instant::now();

    let mut last_code = 0;
    let mut last_stderr = String::new();
    for pass in 0..passes {
        let args: Vec<OsString> = vec![
            "-interaction=nonstopmode".into(),
            "-halt-on-error".into(),
            "-synctex=1".into(),
            "-file-line-error".into(),
            "-no-shell-escape".into(),
            file_name.clone(),
        ];
        let (code, _out, serr) = run_hidden_process(&exe, &args, &work_dir, timeout).map_err(|e| {
            let log_hint = std::fs::read(work_dir.join(format!("{stem}.log")))
                .ok()
                .map(|b| tail_chars(&String::from_utf8_lossy(&b), 2500))
                .unwrap_or_default();
            format!("{engine} 第 {} 遍编译失败：{e}
日志尾部：
{log_hint}", pass + 1)
        })?;
        last_code = code;
        last_stderr = serr;
        if code != 0 {
            break;
        }
    }

    let log_path = work_dir.join(format!("{stem}.log"));
    let log_raw = std::fs::read(&log_path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let pdf_path = work_dir.join(format!("{stem}.pdf"));
    let pdf_ok = pdf_path.is_file() && std::fs::metadata(&pdf_path).map(|m| m.len() > 0).unwrap_or(false);
    let page_count = if pdf_ok {
        std::fs::read(&pdf_path)
            .ok()
            .and_then(|b| pdf_core::load(&b).ok())
            .map(|d| d.get_pages().len())
            .unwrap_or(0)
    } else {
        0
    };
    let synctex_gz = work_dir.join(format!("{stem}.synctex.gz"));
    let synctex_plain = work_dir.join(format!("{stem}.synctex"));
    let synctex_path = if synctex_gz.is_file() { synctex_gz } else { synctex_plain };

    Ok(LatexCompileResult {
        success: last_code == 0 && pdf_ok,
        exit_code: last_code,
        pdf_path: pdf_path.to_string_lossy().into_owned(),
        tex_path: tex_path.to_string_lossy().into_owned(),
        synctex_path: if synctex_path.is_file() { synctex_path.to_string_lossy().into_owned() } else { String::new() },
        log_tail: tail_chars(&log_raw, 14_000),
        error_summary: if last_code == 0 { String::new() } else { extract_tex_errors(&log_raw, &last_stderr) },
        duration_ms: start.elapsed().as_millis(),
        engine,
        page_count,
    })
}

#[tauri::command]
pub async fn pdf_latex_compile(req: LatexCompileRequest) -> Result<LatexCompileResult, String> {
    tauri::async_runtime::spawn_blocking(move || run_latex_compile_inner(req))
        .await
        .map_err(|e| format!("LaTeX 编译线程错误: {e}"))?
}

fn page_mediabox_and_rotate(doc: &lopdf::Document, page: u32) -> Option<([f32; 4], i64)> {
    let mut cur = *doc.get_pages().get(&page)?;
    let mut mb = None;
    let mut rot = 0i64;
    for _ in 0..64 {
        let dict = match doc.get_object(cur) { Ok(lopdf::Object::Dictionary(d)) => d, _ => break };
        if mb.is_none() {
            if let Ok(lopdf::Object::Array(arr)) = dict.get(b"MediaBox") {
                let vals: Vec<f32> = arr.iter().filter_map(|o| match o {
                    lopdf::Object::Integer(i) => Some(*i as f32),
                    lopdf::Object::Real(r) => Some(*r as f32),
                    _ => None,
                }).collect();
                if vals.len() == 4 { mb = Some([vals[0], vals[1], vals[2], vals[3]]); }
            }
        }
        if rot == 0 {
            if let Ok(r) = dict.get(b"Rotate") {
                if let Ok(i) = r.as_i64() { rot = i; }
            }
        }
        if mb.is_some() && rot != 0 { break; }
        match dict.get(b"Parent") { Ok(lopdf::Object::Reference(p)) => cur = *p, _ => break }
    }
    mb.map(|m| (m, rot))
}

fn page_height_for_pdf(pdf_path: &str, page: u32) -> Result<f32, String> {
    let bytes = std::fs::read(pdf_path).map_err(|e| format!("读取 PDF 失败: {e}"))?;
    let doc = pdf_core::load(&bytes).map_err(|e| format!("解析 PDF 失败: {e}"))?;
    let (mb, _) = page_mediabox_and_rotate(&doc, page).ok_or_else(|| format!("PDF 中不存在第 {page} 页 MediaBox"))?;
    Ok((mb[3] - mb[1]).abs().max(1.0))
}

fn display_page_size_pt(doc: &lopdf::Document, page: u32) -> Option<(f32, f32)> {
    let (mb, rot) = page_mediabox_and_rotate(doc, page)?;
    let w = (mb[2] - mb[0]).abs();
    let h = (mb[3] - mb[1]).abs();
    if rot.rem_euclid(180) == 90 { Some((h, w)) } else { Some((w, h)) }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SynctexInverseResult {
    pub line: u32,
    pub input: String,
    pub snippet: String,
    pub column: i32,
}

fn parse_synctex_kv(out: &str, key: &str) -> Option<String> {
    for line in out.lines() {
        if let Some(rest) = line.strip_prefix(key) {
            return Some(rest.trim().to_string());
        }
    }
    None
}

fn run_synctex_inverse_inner(pdf_path: String, page: u32, pdf_x: f32, pdf_y: f32) -> Result<SynctexInverseResult, String> {
    {
        if page == 0 {
            return Err("页码必须 >= 1".into());
        }
        let synctex = synctex_binary()?;
        let page_h = page_height_for_pdf(&pdf_path, page)?;
        let v_top = (page_h - pdf_y).max(0.0);
        let h_left = pdf_x.max(0.0);
        let norm_pdf = pdf_path.replace('\\', "/");
        let cwd = PathBuf::from(&pdf_path).parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
        let o_arg = format!("{}:{:.2}:{:.2}:{}", page, h_left, v_top, norm_pdf);
        let args: Vec<OsString> = vec!["edit".into(), "-o".into(), o_arg.into()];
        let (code, out, serr) = run_hidden_process(&synctex, &args, &cwd, 15)?;
        if code != 0 {
            return Err(format!("synctex edit 失败：{}", if serr.trim().is_empty() { &out } else { &serr }));
        }
        let input_raw = parse_synctex_kv(&out, "Input:").unwrap_or_default();
        let line = parse_synctex_kv(&out, "Line:")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let column = parse_synctex_kv(&out, "Column:")
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or(-1);
        let input_path = if PathBuf::from(&input_raw).is_absolute() {
            PathBuf::from(&input_raw)
        } else {
            cwd.join(&input_raw)
        };
        let snippet = std::fs::read(&input_path)
            .ok()
            .and_then(|b| {
                let text = String::from_utf8_lossy(&b).into_owned();
                text.lines().nth(line.saturating_sub(1) as usize).map(|s| s.trim().to_string())
            })
            .unwrap_or_default();
        Ok(SynctexInverseResult {
            line,
            input: input_path.to_string_lossy().into_owned(),
            snippet,
            column,
        })
    }
}

#[tauri::command]
pub async fn pdf_latex_synctex_inverse(
    pdf_path: String,
    page: u32,
    pdf_x: f32,
    pdf_y: f32,
) -> Result<SynctexInverseResult, String> {
    tauri::async_runtime::spawn_blocking(move || run_synctex_inverse_inner(pdf_path, page, pdf_x, pdf_y))
        .await
        .map_err(|e| format!("synctex 线程错误: {e}"))?
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SynctexForwardResult {
    pub page: u32,
    pub x: f32,
    pub y: f32,
    pub y_top: f32,
}

fn run_synctex_forward_inner(pdf_path: String, tex_path: String, line: u32) -> Result<SynctexForwardResult, String> {
    {
        if line == 0 {
            return Err("源码行号必须 >= 1".into());
        }
        let synctex = synctex_binary()?;
        let cwd = PathBuf::from(&pdf_path).parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
        let norm_pdf = pdf_path.replace('\\', "/");
        let norm_tex = tex_path.replace('\\', "/");
        let args: Vec<OsString> = vec![
            "view".into(),
            "-i".into(),
            format!("{}:0:{}", line, norm_tex).into(),
            "-o".into(),
            norm_pdf.into(),
        ];
        let (code, out, serr) = run_hidden_process(&synctex, &args, &cwd, 15)?;
        if code != 0 {
            return Err(format!("synctex view 失败：{}", if serr.trim().is_empty() { &out } else { &serr }));
        }
        let page = parse_synctex_kv(&out, "Page:")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(1);
        let x = parse_synctex_kv(&out, "x:")
            .or_else(|| parse_synctex_kv(&out, "h:"))
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(0.0);
        let y_top = parse_synctex_kv(&out, "y:")
            .or_else(|| parse_synctex_kv(&out, "v:"))
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(0.0);
        let page_h = page_height_for_pdf(&pdf_path, page).unwrap_or(792.0);
        Ok(SynctexForwardResult { page, x, y: page_h - y_top, y_top })
    }
}

#[tauri::command]
pub async fn pdf_latex_synctex_forward(
    pdf_path: String,
    tex_path: String,
    line: u32,
) -> Result<SynctexForwardResult, String> {
    tauri::async_runtime::spawn_blocking(move || run_synctex_forward_inner(pdf_path, tex_path, line))
        .await
        .map_err(|e| format!("synctex 线程错误: {e}"))?
}

fn parse_hex_rgb(hex: &str) -> (f32, f32, f32) {
    let s = hex.trim().trim_start_matches('#');
    if s.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&s[0..2], 16),
            u8::from_str_radix(&s[2..4], 16),
            u8::from_str_radix(&s[4..6], 16),
        ) {
            return (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
        }
    }
    (0.0, 0.0, 0.0)
}

fn mutate_offloaded<F>(raw: Vec<u8>, f: F) -> Result<Vec<u8>, String>
where
    F: FnOnce(&mut pdf_core::Document) -> pdf_core::Result<()> + Send + 'static,
{
    let mut doc = pdf_core::load(&raw).map_err(|e| e.to_string())?;
    f(&mut doc).map_err(|e| e.to_string())?;
    pdf_core::save_to_bytes(&doc).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn pdf_insert_latex_shapes(
    state: State<'_, AppState>,
    doc_id: u64,
    page: u32,
    rect: Vec<f32>,
    color: Option<String>,
    contents: Vec<String>,
) -> Result<String, String> {
    if rect.len() != 4 {
        return Err("rect 必须为 [x, y, w, h]".into());
    }
    if contents.is_empty() {
        return Err("公式矢量内容为空".into());
    }
    let total_len: usize = contents.iter().map(|s| s.len()).sum();
    if total_len > 16 * 1024 * 1024 {
        return Err("公式矢量内容过大".into());
    }
    let raw = doc_bytes(&state, doc_id)?;
    let (r, g, b) = parse_hex_rgb(color.as_deref().unwrap_or("#000000"));
    let mut stream = format!("q\n{r:.4} {g:.4} {b:.4} rg\n");
    stream.push_str(&contents.join("\n"));
    stream.push_str("\nQ\n");
    let rect4 = [rect[0], rect[1], rect[2], rect[3]];
    let out = tauri::async_runtime::spawn_blocking(move || {
        mutate_offloaded(raw, move |d| pdf_core::pro::add_vector_form_xobject(d, page, rect4, stream.as_bytes()))
    })
    .await
    .map_err(|e| format!("公式写入线程错误: {e}"))??;
    commit_bytes_return(&state, doc_id, out)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LatexExportResult {
    pub output_path: String,
    pub page_count: usize,
    pub char_count: usize,
    pub use_ctex: bool,
}

#[tauri::command]
pub async fn pdf_export_latex(
    state: State<'_, AppState>,
    doc_id: u64,
    save_path: String,
    use_ctex: Option<bool>,
) -> Result<LatexExportResult, String> {
    let raw = doc_bytes(&state, doc_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        let doc = pdf_core::load(&raw).map_err(|e| e.to_string())?;
        let page_count = doc.get_pages().len();
        let text = pdf_core::latex_export::export_to_latex(
            &doc,
            &pdf_core::latex_export::LatexExportOptions { use_ctex: use_ctex.unwrap_or(false), include_page_comments: true },
        );
        let out_p = PathBuf::from(&save_path);
        if let Some(parent) = out_p.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
            }
        }
        std::fs::write(&out_p, text.as_bytes()).map_err(|e| format!("写入 .tex 失败: {e}"))?;
        let effective_ctex = text.contains("\\documentclass[UTF8]{ctexart}");
        Ok(LatexExportResult {
            output_path: save_path,
            page_count,
            char_count: text.chars().count(),
            use_ctex: effective_ctex,
        })
    })
    .await
    .map_err(|e| format!("导出 LaTeX 线程错误: {e}"))?
}

#[tauri::command]
pub async fn pdf_latex_write_source(path: String, content: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if content.len() > 5 * 1024 * 1024 {
            return Err("LaTeX 源码超过 5MB 上限".into());
        }
        let mut p = PathBuf::from(path.trim());
        if p.as_os_str().is_empty() {
            return Err("保存路径为空".into());
        }
        if !p.extension().map(|e| e.eq_ignore_ascii_case("tex")).unwrap_or(false) {
            p.set_extension("tex");
        }
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
            }
        }
        std::fs::write(&p, content.as_bytes()).map_err(|e| format!("写入 .tex 失败: {e}"))?;
        Ok(p.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| format!("写入源码线程错误: {e}"))?
}

fn render_external_pdf_page_png(bytes: Vec<u8>, page_index0: u32, target_w: i32, target_h: i32) -> Result<Vec<u8>, String> {
    let _lock = PDFIUM_OP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let pdf = shared_pdfium().map_err(|e| format!("PDFium 不可用: {e}"))?;
    let doc = pdf.load_pdf_from_byte_vec(bytes, None).map_err(|e| format!("PDFium 打开外部 PDF 失败: {e}"))?;
    let pg = doc.pages().get(page_index0 as u16).map_err(|e| format!("外部 PDF 页码越界: {e}"))?;
    let cfg = pdfium_render::prelude::PdfRenderConfig::new()
        .set_target_width(target_w.max(1))
        .set_target_height(target_h.max(1));
    let bmp = pg.render_with_config(&cfg).map_err(|e| format!("渲染外部 PDF 页失败: {e}"))?;
    let img = bmp.as_image();
    let mut buf: Vec<u8> = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
        .map_err(|e| format!("PNG 编码失败: {e}"))?;
    Ok(buf)
}

fn fit_rect(outer: [f32; 4], src_w: f32, src_h: f32) -> [f32; 4] {
    let [x, y, w, h] = outer;
    if src_w <= 0.0 || src_h <= 0.0 {
        return outer;
    }
    let scale = (w / src_w).min(h / src_h);
    let dw = src_w * scale;
    let dh = src_h * scale;
    [x + (w - dw) * 0.5, y + (h - dh) * 0.5, dw, dh]
}

#[tauri::command]
pub async fn pdf_import_formula_source(
    state: State<'_, AppState>,
    doc_id: u64,
    source_path: String,
    mode: String,
    source_page: Option<u32>,
    target_page: u32,
    rect: Option<Vec<f32>>,
    insert_after: Option<bool>,
) -> Result<serde_json::Value, String> {
    let sp = PathBuf::from(&source_path);
    if !sp.is_file() {
        return Err(format!("源文件不存在：{source_path}"));
    }
    let raw = doc_bytes(&state, doc_id)?;
    let sp_clone = sp.clone();
    let (out, meta) = tauri::async_runtime::spawn_blocking(move || -> Result<(Vec<u8>, serde_json::Value), String> {
        if mode == "pdf_pages" {
            let bytes = std::fs::read(&sp_clone).map_err(|e| format!("读取外部 PDF 失败: {e}"))?;
            let other = pdf_core::load(&bytes).map_err(|e| format!("解析外部 PDF 失败: {e}"))?;
            let inserted = other.get_pages().len();
            if inserted == 0 { return Err("外部 PDF 没有页面".into()); }
            let pos = if insert_after.unwrap_or(true) { target_page.max(1) as usize } else { target_page.saturating_sub(1) as usize };
            let out = mutate_offloaded(raw, move |d| {
                let nd = pdf_core::pro::insert_pages(d.clone(), other, pos)?;
                *d = nd;
                Ok(())
            })?;
            return Ok((out, serde_json::json!({ "mode": mode, "insertedPages": inserted, "position": pos })));
        }

        let rvec = rect.ok_or_else(|| "缺少放置区域 rect [x, y, w, h]".to_string())?;
        if rvec.len() != 4 || rvec[2] <= 0.0 || rvec[3] <= 0.0 {
            return Err("放置区域宽和高必须大于 0".into());
        }
        let outer = [rvec[0], rvec[1], rvec[2], rvec[3]];

        if mode == "pdf_image" {
            let s_page = source_page.unwrap_or(1).max(1);
            let bytes = std::fs::read(&sp_clone).map_err(|e| format!("读取外部 PDF 失败: {e}"))?;
            let doc0 = pdf_core::load(&bytes).map_err(|e| format!("解析外部 PDF 失败: {e}"))?;
            let total_pages = doc0.get_pages().len();
            let (sw_pt, sh_pt) = display_page_size_pt(&doc0, s_page)
                .ok_or_else(|| format!("外部 PDF 页码超出范围（共 {total_pages} 页）"))?;
            let fit = fit_rect(outer, sw_pt, sh_pt);
            let pw = (fit[2] * 4.0).round().clamp(64.0, 3200.0) as i32;
            let ph = ((pw as f32) * sh_pt / sw_pt.max(1.0)).round().clamp(1.0, 4000.0) as i32;
            let png = render_external_pdf_page_png(bytes, s_page - 1, pw, ph)?;
            let out = mutate_offloaded(raw, move |d| pdf_core::pro::add_image_stamp(d, target_page, png, fit))?;
            return Ok((out, serde_json::json!({ "mode": mode, "placedRect": fit, "rasterizedAtDpi": 288 })));
        }

        if mode == "image" {
            let bytes = std::fs::read(&sp_clone).map_err(|e| format!("读取图片失败: {e}"))?;
            if bytes.len() > 50 * 1024 * 1024 { return Err("图片超过 50MB 上限".into()); }
            let img = image::load_from_memory(&bytes).map_err(|e| format!("图片解码失败（支持 PNG/JPEG）: {e}"))?;
            let fit = fit_rect(outer, (img.width() as f32).max(1.0), (img.height() as f32).max(1.0));
            let out = mutate_offloaded(raw, move |d| pdf_core::pro::add_image_stamp(d, target_page, bytes, fit))?;
            return Ok((out, serde_json::json!({ "mode": mode, "placedRect": fit })));
        }

        Err(format!("不支持的导入模式：{mode}"))
    })
    .await
    .map_err(|e| format!("导入公式线程错误: {e}"))??;

    let b64 = commit_bytes_return(&state, doc_id, out)?;
    let mut v = meta;
    if let Some(obj) = v.as_object_mut() {
        obj.insert("base64".into(), serde_json::Value::String(b64));
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latex_toolchain_finds_local_texlive_when_installed() {
        let info = latex_toolchain_status();
        if std::path::Path::new("C:/texlive/2026/bin/windows/xelatex.exe").exists() {
            assert!(info.available, "TeX Live exists on disk so toolchain must be detected");
            assert!(info.synctex.to_lowercase().contains("synctex"));
        }
    }

    #[test]
    fn rejects_dash_prefixed_tex_filename_to_prevent_flag_injection() {
        if find_tex_binary("xelatex").is_none() { return; }
        let dir = std::env::temp_dir().join(format!("pdfstudio_neg_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bad = dir.join("-jobname=evil.tex");
        std::fs::write(&bad, b"\\documentclass{article}\\begin{document}x\\end{document}").unwrap();
        let r = run_latex_compile_inner(LatexCompileRequest {
            source_path: Some(bad.to_string_lossy().into_owned()),
            tex_content: None,
            engine: Some("xelatex".into()),
            passes: Some(1),
            timeout_secs: Some(15),
        });
        assert!(r.is_err(), "dash-prefixed .tex filename must be rejected before spawning engine");
        assert!(r.unwrap_err().contains("不安全的 .tex 文件名"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn xelatex_compile_and_synctex_roundtrip() {
        if find_tex_binary("xelatex").is_none() || find_tex_binary("synctex").is_none() {
            eprintln!("xelatex/synctex not installed; skipping real TeX roundtrip");
            return;
        }
        let tex = "\\documentclass{ctexart}\n\\begin{document}\n\\section{测试标题}\n第一行正文测试文字。\n\\begin{equation} E = mc^2 \\end{equation}\n\\end{document}\n";
        let res = run_latex_compile_inner(LatexCompileRequest {
            source_path: None,
            tex_content: Some(tex.to_string()),
            engine: Some("xelatex".into()),
            passes: Some(1),
            timeout_secs: Some(90),
        }).expect("compile command should run");
        assert!(res.success, "xelatex should succeed: {} {}", res.error_summary, &res.log_tail[res.log_tail.len().saturating_sub(800)..]);
        assert_eq!(res.page_count, 1);
        assert!(!res.synctex_path.is_empty(), "synctex file must be produced");

        let written = std::fs::read_to_string(&res.tex_path).unwrap();
        let eq_line = written.lines().position(|l| l.contains("E = mc^2")).unwrap() + 1;
        let fwd = run_synctex_forward_inner(res.pdf_path.clone(), res.tex_path.clone(), eq_line as u32).expect("synctex view");
        assert_eq!(fwd.page, 1);
        assert!(fwd.y_top > 10.0 && fwd.y_top < 800.0);

        let inv = run_synctex_inverse_inner(res.pdf_path.clone(), fwd.page, fwd.x + 10.0, fwd.y - 2.0).expect("synctex edit");
        assert!(inv.line >= 1, "inverse should find a source line, got {}", inv.line);
        assert!(inv.input.to_lowercase().contains("main.tex"));

        let bad = run_latex_compile_inner(LatexCompileRequest {
            source_path: None,
            tex_content: Some("\\documentclass{article}\\begin{document}\\undefinedcmdxyz\\end{document}".into()),
            engine: Some("xelatex".into()),
            passes: Some(1),
            timeout_secs: Some(60),
        }).expect("bad compile runs");
        assert!(!bad.success);
        assert_ne!(bad.exit_code, 0);
        assert!(!bad.error_summary.is_empty() || !bad.log_tail.is_empty());
    }
}
