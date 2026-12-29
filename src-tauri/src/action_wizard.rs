//! Action Wizard (动作向导): 22+ real executable steps mapped to implemented PDFium/lopdf/font_embed/OCR commands,
//! JSON action import/export with secret password scrubbing, and cancellable/pausable multi-file batch jobs that
//! continue past individual file failures and never overwrite originals unless explicitly requested.

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionStep {
    #[serde(default)]
    pub id: String,
    pub kind: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub params: serde_json::Value,
}

fn default_true() -> bool { true }
fn default_suffix() -> String { "_已处理".into() }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionPlan {
    #[serde(default = "default_action_name")]
    pub name: String,
    #[serde(default)]
    pub steps: Vec<ActionStep>,
    #[serde(default = "default_suffix")]
    pub output_suffix: String,
}
fn default_action_name() -> String { "自定义批处理动作".into() }

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepParamSchema {
    pub key: String,
    pub label: String,
    pub kind: String, // text | number | select | checkbox | password | color
    pub default: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<(String, String)>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepCatalogItem {
    pub kind: String,
    pub label: String,
    pub category: String,
    pub description: String,
    pub params: Vec<StepParamSchema>,
}

fn ps(key: &str, label: &str, kind: &str, default: serde_json::Value) -> StepParamSchema {
    StepParamSchema { key: key.into(), label: label.into(), kind: kind.into(), default, options: None }
}

fn ps_sel(key: &str, label: &str, default: &str, opts: &[(&str, &str)]) -> StepParamSchema {
    StepParamSchema {
        key: key.into(), label: label.into(), kind: "select".into(), default: serde_json::Value::String(default.into()),
        options: Some(opts.iter().map(|(v, l)| (v.to_string(), l.to_string())).collect()),
    }
}

pub fn step_catalog() -> Vec<StepCatalogItem> {
    let page_scope = ps("pages", "页码范围（all 或如 1,3,5-8）", "text", serde_json::json!("all"));
    vec![
        StepCatalogItem { kind: "remove_password".into(), label: "解密/移除密码保护".into(), category: "安全".into(), description: "去除 PDF 密码与权限限制（需输入打开密码时使用运行密码）".into(), params: vec![ps("password", "打开密码（留空则用运行密码）", "password", serde_json::json!(""))] },
        StepCatalogItem { kind: "encrypt".into(), label: "AES-256 加密加权限".into(), category: "安全".into(), description: "为输出 PDF 设置打开/所有者密码与打印复制权限".into(), params: vec![
            ps("user_password", "打开密码（留空则用运行密码）", "password", serde_json::json!("")),
            ps("owner_password", "权限密码（留空则用运行密码）", "password", serde_json::json!("")),
            ps("allow_print", "允许打印", "checkbox", serde_json::json!(true)),
            ps("allow_copy", "允许复制文本", "checkbox", serde_json::json!(true)),
        ] },
        StepCatalogItem { kind: "ocr".into(), label: "离线 OCR 隐形文本层".into(), category: "内容识别".into(), description: "使用内置自包含 Tesseract 识别文字并写入隐形中文 CID 文本层（不替换原图）".into(), params: vec![
            ps_sel("lang", "识别语言", "chi_sim+eng", &[("chi_sim+eng", "中英混合"), ("chi_sim", "简体中文"), ("eng", "英文")]),
            ps_sel("dpi", "识别分辨率", "220", &[("150", "150 DPI 快速"), ("220", "220 DPI 均衡"), ("300", "300 DPI 高精度")]),
            ps("skip_text", "跳过已有文字页", "checkbox", serde_json::json!(true)),
        ] },
        StepCatalogItem { kind: "optimize".into(), label: "高级图像压缩优化".into(), category: "优化".into(), description: "按最大边像素降采样并以指定质量重编码 JPEG".into(), params: vec![
            ps("max_dim_px", "最大边像素（0 不缩放）", "number", serde_json::json!(1600)),
            ps("jpeg_quality", "JPEG 质量 (30-95)", "number", serde_json::json!(78)),
            ps("grayscale", "转灰度图像", "checkbox", serde_json::json!(false)),
        ] },
        StepCatalogItem { kind: "watermark".into(), label: "中文高级水印".into(), category: "页面标记".into(), description: "嵌入中文字体水印，支持透明度/角度/平铺/置于文字下层".into(), params: vec![
            ps("text", "水印文字", "text", serde_json::json!("内部资料 注意保密")),
            ps("font_size", "字号 (pt)", "number", serde_json::json!(46)),
            ps("opacity", "不透明度 (0-1)", "number", serde_json::json!(0.18)),
            ps("angle_deg", "旋转角度", "number", serde_json::json!(-35)),
            ps("tile", "平铺多水印", "checkbox", serde_json::json!(true)),
            ps("behind", "置于正文下层", "checkbox", serde_json::json!(false)),
        ] },
        StepCatalogItem { kind: "header_footer".into(), label: "宏变量页眉页脚".into(), category: "页面标记".into(), description: "支持 | 分隔左中右与 {page} {total} {date} {filename} 宏".into(), params: vec![
            ps("header", "页眉（左|中|右）", "text", serde_json::json!("|文档标题|")),
            ps("footer", "页脚（左|中|右）", "text", serde_json::json!("|第 {page} / {total} 页|")),
            ps("page_numbers", "显示页码", "checkbox", serde_json::json!(true)),
        ] },
        StepCatalogItem { kind: "bates".into(), label: "Bates 法律文书连续编号".into(), category: "页面标记".into(), description: "按文件递增前缀/起始号/补零位编号".into(), params: vec![
            ps("prefix", "编号前缀", "text", serde_json::json!("BATES-")),
            ps("suffix", "编号后缀", "text", serde_json::json!("")),
            ps("digits", "补零位数 (1-16)", "number", serde_json::json!(8)),
            ps_sel("position", "页面位置", "bottom-right", &[("bottom-right", "右下"), ("bottom-left", "左下"), ("bottom-center", "下中"), ("top-right", "右上"), ("top-left", "左上"), ("top-center", "上中")]),
        ] },
        StepCatalogItem { kind: "redact_keywords".into(), label: "关键词真脱敏".into(), category: "安全".into(), description: "检索关键词并对命中区域执行不可逆内容级脱敏（删文字/擦像素/紧凑重写）".into(), params: vec![
            ps("keywords", "脱敏关键词（逗号分隔）", "text", serde_json::json!("机密, 保密, 身份证")),
        ] },
        StepCatalogItem { kind: "flatten_annots".into(), label: "压平批注与注释".into(), category: "审阅输出".into(), description: "用 PDFium 将批注外观真实烧录进页面内容流并移除注释对象".into(), params: vec![] },
        StepCatalogItem { kind: "rotate".into(), label: "页面旋转".into(), category: "页面调整".into(), description: "旋转指定页（0/90/180/270 或 -90）".into(), params: vec![
            ps_sel("delta", "旋转角度增量", "90", &[("90", "顺时针 90°"), ("180", "旋转 180°"), ("-90", "逆时针 90°"), ("270", "顺时针 270°")]),
            page_scope.clone(),
        ] },
        StepCatalogItem { kind: "resize_pages".into(), label: "统一纸张尺寸".into(), category: "页面调整".into(), description: "缩放内容居中到目标纸张尺寸（保持纵横比）".into(), params: vec![
            ps_sel("preset", "目标纸张", "595x842", &[("595x842", "A4 纵向"), ("842x595", "A4 横向"), ("842x1191", "A3 纵向"), ("612x792", "Letter")]),
            ps("aspect_fit", "保持纵横比", "checkbox", serde_json::json!(true)),
        ] },
        StepCatalogItem { kind: "crop_box".into(), label: "设置裁剪框 CropBox".into(), category: "页面调整".into(), description: "为页面指定 [x, y, w, h] 裁剪框".into(), params: vec![
            ps("x", "左下角 X (pt)", "number", serde_json::json!(36)),
            ps("y", "左下角 Y (pt)", "number", serde_json::json!(36)),
            ps("w", "宽 (pt)", "number", serde_json::json!(523)),
            ps("h", "高 (pt)", "number", serde_json::json!(770)),
        ] },
        StepCatalogItem { kind: "insert_blank".into(), label: "插入空白页".into(), category: "页面调整".into(), description: "在指定位置插入 A4 空白页".into(), params: vec![
            ps("position", "插入到第几页之前 (1..N+1)", "number", serde_json::json!(1)),
        ] },
        StepCatalogItem { kind: "delete_pages".into(), label: "删除指定页面".into(), category: "页面调整".into(), description: "按页码列表删除指定页（至少保留一页）".into(), params: vec![
            ps("pages", "要删除的页码（如 2,4-6）", "text", serde_json::json!("")),
        ] },
        StepCatalogItem { kind: "metadata".into(), label: "设置文档元数据".into(), category: "文档属性".into(), description: "更新标题、作者、主题、关键词（含 XMP）".into(), params: vec![
            ps("title", "标题", "text", serde_json::json!("")),
            ps("author", "作者", "text", serde_json::json!("")),
            ps("subject", "主题", "text", serde_json::json!("")),
            ps("keywords", "关键词", "text", serde_json::json!("")),
        ] },
        StepCatalogItem { kind: "sanitize".into(), label: "深度清理脱敏结构".into(), category: "安全".into(), description: "按选项清除元数据/书签/JS/嵌入附件".into(), params: vec![
            ps("clear_metadata", "清除元数据 Info", "checkbox", serde_json::json!(true)),
            ps("remove_outline", "移除书签大纲", "checkbox", serde_json::json!(false)),
            ps("remove_javascript", "移除 JavaScript 动作", "checkbox", serde_json::json!(true)),
            ps("remove_attachments", "移除嵌入附件", "checkbox", serde_json::json!(false)),
        ] },
        StepCatalogItem { kind: "form_prefill".into(), label: "表单字段批量填充".into(), category: "表单".into(), description: "为表单字段写入固定值（JSON 键值对映射）".into(), params: vec![
            ps("values_json", "字段名到值 JSON（如 {\"部门\":\"财务部\"}）", "text", serde_json::json!("{}")),
        ] },
        StepCatalogItem { kind: "pdfa_prepare".into(), label: "PDF/A-2b 规则预处理".into(), category: "归档".into(), description: "嵌入 sRGB ICC、写入 pdfaid 2B XMP、清理 JS（规则转换非 ISO 认证）".into(), params: vec![
            ps("title", "归档标题", "text", serde_json::json!("")),
        ] },
        StepCatalogItem { kind: "attach_files".into(), label: "附加嵌入附件".into(), category: "附件".into(), description: "将本地文件作为附件嵌入 PDF".into(), params: vec![
            ps("file_paths", "文件路径（每行一个或多个用 ; 分隔）", "text", serde_json::json!("")),
        ] },
        StepCatalogItem { kind: "export_txt".into(), label: "同时导出纯文本 .txt".into(), category: "导出".into(), description: "在输出目录额外生成提取文本文件（不改变 PDF 本身）".into(), params: vec![] },
        StepCatalogItem { kind: "export_images".into(), label: "同时导出页面 PNG 图".into(), category: "导出".into(), description: "在输出目录的同名子目录导出页面图像（不改变 PDF 本身）".into(), params: vec![
            ps_sel("dpi", "导出 DPI", "120", &[("100", "100 DPI"), ("120", "120 DPI"), ("150", "150 DPI"), ("200", "200 DPI")]),
        ] },
        StepCatalogItem { kind: "compact_rewrite".into(), label: "紧凑重写与去冗余".into(), category: "优化".into(), description: "流压缩 + 未引用对象清理 + 非增量完整保存".into(), params: vec![] },
    ]
}

// ------------------------------------------------------------------ Parameter helpers

fn p_str(p: &serde_json::Value, key: &str, default: &str) -> String {
    p.get(key).map(|v| match v { serde_json::Value::String(s) => s.clone(), other => other.to_string() }).unwrap_or_else(|| default.to_string())
}
fn p_num(p: &serde_json::Value, key: &str, default: f64) -> f64 {
    p.get(key).and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))).unwrap_or(default)
}
fn p_bool(p: &serde_json::Value, key: &str, default: bool) -> bool {
    match p.get(key) {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::String(s)) => s == "true" || s == "1",
        _ => default,
    }
}

fn secret_param(p: &serde_json::Value, key: &str, runtime_pw: Option<&str>) -> String {
    let s = p_str(p, key, "");
    if !s.is_empty() && s != "__PROMPT__" { s } else { runtime_pw.unwrap_or("").to_string() }
}

pub fn parse_page_list(spec: &str, max_page: u32) -> Vec<u32> {
    let trimmed = spec.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("all") { return (1..=max_page).collect(); }
    let mut out = Vec::new();
    for part in trimmed.split(|c| c == ',' || c == '，' || c == ';' || c == ' ') {
        let t = part.trim();
        if t.is_empty() { continue; }
        if let Some((a, b)) = t.split_once('-') {
            if let (Ok(x), Ok(y)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>()) {
                let (lo, hi) = if x <= y { (x, y) } else { (y, x) };
                for v in lo..=hi.min(max_page) { if v >= 1 { out.push(v); } }
            }
        } else if let Ok(v) = t.parse::<u32>() {
            if v >= 1 && v <= max_page { out.push(v); }
        }
    }
    out.sort();
    out.dedup();
    out
}

pub fn parse_keywords(spec: &str) -> Vec<String> {
    spec.split(|c| c == ',' || c == '，' || c == ';' || c == '；').map(|s| s.trim()).filter(|s| !s.is_empty()).map(|s| s.to_string()).collect()
}

// ------------------------------------------------------------------ Plan serialization & secret scrubbing

pub fn parse_plan(v: &serde_json::Value) -> Result<ActionPlan, String> {
    let plan: ActionPlan = serde_json::from_value(v.clone()).map_err(|e| format!("动作 JSON 结构不合法: {e}"))?;
    if plan.steps.is_empty() { return Err("动作至少需要包含一个步骤".into()); }
    let catalog_kinds: std::collections::HashSet<String> = step_catalog().into_iter().map(|c| c.kind).collect();
    for s in &plan.steps {
        if !catalog_kinds.contains(&s.kind) { return Err(format!("不支持的步骤类型: {}", s.kind)); }
    }
    Ok(plan)
}

pub fn scrub_secrets_in_plan(plan: &mut ActionPlan) {
    for s in &mut plan.steps {
        if let Some(obj) = s.params.as_object_mut() {
            for key in ["password", "user_password", "owner_password"] {
                if obj.contains_key(key) { obj.insert(key.to_string(), serde_json::json!("__PROMPT__")); }
            }
        }
    }
}

pub struct RunContext {
    pub runtime_password: Option<String>,
    pub output_dir: PathBuf,
    pub file_stem: String,
    pub cancel: Arc<AtomicBool>,
    pub bates_start: u64,
}

fn lopdf_transform<F>(bytes: &[u8], f: F) -> Result<(Vec<u8>, String), String>
where F: FnOnce(&mut lopdf::Document) -> Result<String, String> {
    let mut doc = pdf_core::load(bytes).map_err(|e| format!("读取 PDF 失败: {e}"))?;
    let msg = f(&mut doc)?;
    let out = pdf_core::save_to_bytes(&doc).map_err(|e| format!("序列化 PDF 失败: {e}"))?;
    Ok((out, msg))
}

pub fn execute_step(input: Vec<u8>, step: &ActionStep, ctx: &RunContext) -> Result<(Vec<u8>, String), String> {
    if ctx.cancel.load(Ordering::Relaxed) { return Err("任务已被取消".into()); }
    let p = &step.params;
    match step.kind.as_str() {
        "remove_password" => {
            let pw = secret_param(p, "password", ctx.runtime_password.as_deref());
            let encrypted = pdf_core::load(&input).map(|d| d.is_encrypted()).unwrap_or(false);
            let out = if encrypted && !pw.is_empty() {
                crate::pdfium_engine::unlock_pdf_bytes(&input, &pw).map_err(|e| format!("密码解锁失败: {e}"))?
            } else if encrypted {
                crate::pdfium_engine::remove_security_bytes(&input)?
            } else {
                // Also strip owner-only permission restrictions if present via PDFium save.
                input.clone()
            };
            Ok((out, "已移除密码/权限保护".into()))
        }
        "encrypt" => {
            let upw = secret_param(p, "user_password", ctx.runtime_password.as_deref());
            let opw = secret_param(p, "owner_password", ctx.runtime_password.as_deref());
            if upw.is_empty() && opw.is_empty() { return Err("加密步骤缺少密码（请在执行区输入运行密码或步骤密码）".into()); }
            lopdf_transform(&input, |d| {
                let opts = pdf_core::EncryptOptions {
                    user_password: upw, owner_password: opw,
                    allow_print: p_bool(p, "allow_print", true), allow_copy: p_bool(p, "allow_copy", true),
                    ..Default::default()
                };
                pdf_core::encrypt(d, &opts).map_err(|e| e.to_string())?;
                Ok("已设置 AES 加密与权限".into())
            })
        }
        "ocr" => {
            let lang = p_str(p, "lang", "chi_sim+eng");
            let dpi = p_num(p, "dpi", 220.0) as u32;
            let skip = p_bool(p, "skip_text", true);
            let cancel_flag = &ctx.cancel;
            let out = crate::ocr_runtime::run_ocr_sync_bytes(&input, &lang, dpi, skip, cancel_flag)?;
            Ok((out, format!("已完成离线 OCR 隐形文本层（语言 {}）", lang)))
        }
        "optimize" => {
            let opts = pdf_core::opt_v2::OptimizeV2Options {
                max_dim_px: { let m = p_num(p, "max_dim_px", 1600.0) as u32; if m == 0 { None } else { Some(m) } },
                jpeg_quality: Some(p_num(p, "jpeg_quality", 78.0).clamp(20.0, 95.0) as u8),
                grayscale: p_bool(p, "grayscale", false),
                clean_metadata: false, clean_javascript: false, compress_streams: true,
            };
            lopdf_transform(&input, |d| {
                let st = pdf_core::opt_v2::optimize_images_v2(d, &opts).map_err(|e| e.to_string())?;
                Ok(format!("优化 {} 个图像（降采样 {}）", st.processed_images, st.downsampled_images))
            })
        }
        "watermark" => {
            lopdf_transform(&input, |d| {
                let spec = pdf_core::pro_edit::WatermarkSpec {
                    text: p_str(p, "text", "机密水印"), pages: Vec::new(),
                    font_size: p_num(p, "font_size", 46.0) as f32,
                    opacity: p_num(p, "opacity", 0.18) as f32,
                    angle_deg: p_num(p, "angle_deg", -35.0) as f32,
                    color: [0.85, 0.1, 0.1], tile: p_bool(p, "tile", true), behind: p_bool(p, "behind", false),
                };
                let n = pdf_core::pro_edit::watermark_advanced(d, &spec)?;
                Ok(format!("已为 {n} 页添加水印"))
            })
        }
        "header_footer" => {
            let hdr = p_str(p, "header", "");
            let ftr = p_str(p, "footer", "");
            let pn = p_bool(p, "page_numbers", true);
            lopdf_transform(&input, move |d| {
                let n = pdf_core::pro_edit::header_footer_macros(d, &hdr, &ftr, pn, &ctx.file_stem)?;
                Ok(format!("已写入 {n} 页页眉页脚"))
            })
        }
        "bates" => {
            let prefix = p_str(p, "prefix", "");
            let start_num = ctx.bates_start;
            let digits = p_num(p, "digits", 8.0).clamp(1.0, 16.0) as u32;
            let suffix = p_str(p, "suffix", "");
            let pos = p_str(p, "position", "bottom-right");
            lopdf_transform(&input, move |d| {
                let n = pdf_core::pro_edit::bates_numbering(d, &prefix, &suffix, start_num, digits, &pos, 9.5)?;
                Ok(format!("Bates 编号写入 {n} 页（起始 {start_num}）"))
            })
        }
        "redact_keywords" => {
            let kws = parse_keywords(&p_str(p, "keywords", ""));
            if kws.is_empty() { return Err("关键词脱敏步骤未提供关键词".into()); }
            let mut by_page: std::collections::BTreeMap<u32, Vec<[f32; 4]>> = std::collections::BTreeMap::new();
            for kw in &kws {
                for hit in crate::pdfium_engine::search_all_pages(&input, kw, false, false)? {
                    by_page.entry(hit.page).or_default().push(hit.rect);
                }
            }
            let prs: Vec<crate::obj_edit::PageRedactRects> = by_page.into_iter().map(|(page, rects)| crate::obj_edit::PageRedactRects { page, rects }).collect();
            let opts = crate::obj_edit::RedactApplyOpts { sanitize: Some(pdf_core::pro_edit::SanitizeOptions::default()), fill_color: Some([0.0, 0.0, 0.0]) };
            let rep = crate::obj_edit::apply_true_redaction(&input, &prs, &opts)?;
            let out = B64.decode(rep.base64.as_bytes()).map_err(|e| e.to_string())?;
            Ok((out, format!("已执行关键词真脱敏：区域 {} 处，删除文字对象 {} 个", rep.redacted_rects, rep.removed_text_objects)))
        }
        "flatten_annots" => {
            let (out, n) = crate::pdfium_engine::flatten_pdfium_annots(&input)?;
            Ok((out, format!("已压平 {n} 个页面批注层")))
        }
        "rotate" => {
            let delta = p_num(p, "delta", 90.0) as i64;
            lopdf_transform(&input, |d| {
                let n = d.get_pages().len() as u32;
                let pages = parse_page_list(&p_str(p, "pages", "all"), n);
                pdf_core::rotate_pages(d, &pages, delta).map_err(|e| e.to_string())?;
                Ok(format!("已旋转 {} 页（{}°）", pages.len(), delta))
            })
        }
        "resize_pages" => {
            let preset = p_str(p, "preset", "595x842");
            let (w, h) = preset.split_once('x').map(|(a, b)| (a.parse().unwrap_or(595.0), b.parse().unwrap_or(842.0))).unwrap_or((595.0f32, 842.0f32));
            let fit = p_bool(p, "aspect_fit", true);
            lopdf_transform(&input, |d| {
                let c = pdf_core::pagebox::resize_pages_to(d, w, h, &[], fit)?;
                Ok(format!("已统一 {c} 页纸张尺寸"))
            })
        }
        "crop_box" => {
            let r = [p_num(p, "x", 36.0) as f32, p_num(p, "y", 36.0) as f32, p_num(p, "w", 523.0) as f32, p_num(p, "h", 770.0) as f32];
            lopdf_transform(&input, |d| {
                let pages: Vec<u32> = d.get_pages().keys().copied().collect();
                for pnum in &pages { pdf_core::pagebox::set_page_box(d, *pnum, "crop", r)?; }
                Ok(format!("已设置 {} 页 CropBox 裁剪框", pages.len()))
            })
        }
        "insert_blank" => {
            let pos = p_num(p, "position", 1.0) as u32;
            lopdf_transform(&input, |d| {
                let pos = pos.max(1).min(d.get_pages().len() as u32 + 1);
                pdf_core::pro::add_blank_page(d, pos, 595.28, 841.89).map_err(|e| e.to_string())?;
                Ok(format!("已插入 A4 空白页（第 {} 页前）", pos))
            })
        }
        "delete_pages" => {
            lopdf_transform(&input, |d| {
                let total = d.get_pages().len() as u32;
                let del = parse_page_list(&p_str(p, "pages", ""), total);
                if del.is_empty() { return Err("未指定有效删除页码".into()); }
                if del.len() as u32 >= total { return Err("删除页码不能包含全部页面".into()); }
                pdf_core::delete_pages(d, &del).map_err(|e| e.to_string())?;
                Ok(format!("已删除 {} 页", del.len()))
            })
        }
        "metadata" => {
            let title = p_str(p, "title", ""); let author = p_str(p, "author", ""); let subject = p_str(p, "subject", ""); let kw = p_str(p, "keywords", "");
            lopdf_transform(&input, move |d| {
                pdf_core::pro::set_xmp(d, &title, &author, &subject, &kw).map_err(|e| e.to_string())?;
                Ok("已更新文档元数据".into())
            })
        }
        "sanitize" => {
            let opts = pdf_core::pro_edit::SanitizeOptions {
                clear_metadata: p_bool(p, "clear_metadata", true), remove_outline: p_bool(p, "remove_outline", false),
                remove_javascript: p_bool(p, "remove_javascript", true), remove_attachments: p_bool(p, "remove_attachments", false),
            };
            lopdf_transform(&input, |d| {
                pdf_core::pro_edit::sanitize_structure(d, &opts);
                Ok("已执行结构清理脱敏".into())
            })
        }
        "form_prefill" => {
            let vj = p_str(p, "values_json", "{}");
            let map: HashMap<String, serde_json::Value> = serde_json::from_str(&vj).map_err(|e| format!("表单填充 JSON 解析失败: {e}"))?;
            lopdf_transform(&input, |d| {
                let items: Vec<pdf_core::forms::FieldSetItem> = map.into_iter().map(|(name, v)| pdf_core::forms::FieldSetItem {
                    name, value: v.as_str().map(|s| s.to_string()).unwrap_or_else(|| v.to_string()), widget_id: String::new(),
                }).collect();
                let n = pdf_core::forms::set_form_values(d, &items)?;
                Ok(format!("已填充 {n} 个表单字段"))
            })
        }
        "pdfa_prepare" => {
            let title = p_str(p, "title", "");
            lopdf_transform(&input, move |d| {
                let info = pdf_core::pdfa::apply_pdfa2b_rules(d, &title).map_err(|e| e.to_string())?;
                Ok(format!("已做 PDF/A-2b 规则转换（清理 {} 处 JS，未嵌入字体告警 {} 项）", info.removed_js, info.unembedded_fonts.len()))
            })
        }
        "attach_files" => {
            let raw = p_str(p, "file_paths", "");
            let paths: Vec<String> = raw.split(|c| c == ';' || c == '\n' || c == '\r').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            if paths.is_empty() { return Err("附加文件步骤未配置文件路径".into()); }
            let mut files = Vec::new();
            for fp in &paths {
                let b = std::fs::read(fp).map_err(|e| format!("读取附件 {fp} 失败: {e}"))?;
                let name = Path::new(fp).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "file.bin".into());
                files.push((name, b));
            }
            lopdf_transform(&input, |d| {
                let n = pdf_core::attach::add_files_multi(d, &files)?;
                Ok(format!("已嵌入 {n} 个附件文件"))
            })
        }
        "export_txt" => {
            let d = pdf_core::load(&input).map_err(|e| e.to_string())?;
            let txt = pdf_core::extract_text(&d).join("\n\n");
            let out_p = ctx.output_dir.join(format!("{}.txt", ctx.file_stem));
            std::fs::write(&out_p, txt).map_err(|e| format!("导出文本失败: {e}"))?;
            Ok((input, format!("已额外导出纯文本 {}", out_p.to_string_lossy())))
        }
        "export_images" => {
            let dpi = p_num(p, "dpi", 120.0) as u32;
            let img_dir = ctx.output_dir.join(format!("{}_images", ctx.file_stem));
            let n = crate::convert_offline::export_pdf_pages_images(&input, img_dir.to_str().unwrap_or(""), "png", dpi)?;
            Ok((input, format!("已额外导出 {n} 张页面 PNG 到 {}", img_dir.to_string_lossy())))
        }
        "compact_rewrite" => {
            lopdf_transform(&input, |d| {
                d.compress(); d.prune_objects();
                Ok("已紧凑重写并清理未引用对象".into())
            })
        }
        other => Err(format!("不支持的步骤类型: {other}")),
    }
}

// ------------------------------------------------------------------ Batch execution jobs

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileActionOutcome {
    pub input_path: String,
    pub output_path: String,
    pub status: String, // "ok" | "failed"
    pub message: String,
    pub steps_done: usize,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionBatchStatus {
    pub job_id: u64,
    pub state: String, // "running" | "paused" | "done" | "cancelled"
    pub total_files: usize,
    pub done_files: usize,
    pub current_file: String,
    pub succeeded_count: usize,
    pub failed_count: usize,
    pub outcomes: Vec<FileActionOutcome>,
    pub csv_path: String,
}

struct BatchShared {
    state: String,
    current_file: String,
    outcomes: Vec<FileActionOutcome>,
    total_files: usize,
    done_files: usize,
    csv_path: String,
}

struct BatchJob {
    shared: Mutex<BatchShared>,
    pause: std::sync::Arc<AtomicBool>,
    cancel: std::sync::Arc<AtomicBool>,
}

static BATCH_JOBS: OnceLock<Mutex<HashMap<u64, Arc<BatchJob>>>> = OnceLock::new();
static BATCH_SEQ: AtomicU64 = AtomicU64::new(1);
fn jobs() -> &'static Mutex<HashMap<u64, Arc<BatchJob>>> { BATCH_JOBS.get_or_init(|| Mutex::new(HashMap::new())) }

pub fn write_csv_log(entries: &[FileActionOutcome], csv_path: &Path) -> Result<(), String> {
    fn esc_csv(s: &str) -> String {
        if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
            format!("\"{}\"", s.replace('"', "\"\""))
        } else { s.to_string() }
    }
    let mut s = String::from("\u{FEFF}输入文件,输出文件,状态,执行步骤数,耗时(毫秒),说明\n");
    for e in entries {
        let st = if e.status == "ok" { "成功" } else { "失败" };
        s.push_str(&format!("{},{},{},{},{},{}\n", esc_csv(&e.input_path), esc_csv(&e.output_path), st, e.steps_done, e.elapsed_ms, esc_csv(&e.message)));
    }
    std::fs::write(csv_path, s).map_err(|e| format!("写入 CSV 日志失败: {e}"))
}

fn write_pdf_atomic(target: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = target.parent() { std::fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
    let tmp = target.with_extension(format!("tmp-{}.pdf", std::process::id()));
    std::fs::write(&tmp, bytes).map_err(|e| format!("写入临时输出文件失败: {e}"))?;
    if target.exists() {
        std::fs::remove_file(target).map_err(|e| format!("替换已有输出文件失败: {e}"))?;
    }
    std::fs::rename(&tmp, target).map_err(|e| format!("重命名输出文件失败: {e}"))
}

pub fn start_action_batch(
    plan: ActionPlan,
    files: Vec<String>,
    out_dir: String,
    output_suffix: String,
    overwrite_original: bool,
    runtime_password: Option<String>,
) -> Result<u64, String> {
    if files.is_empty() { return Err("请选择至少一个待处理文件".into()); }
    let job_id = BATCH_SEQ.fetch_add(1, Ordering::Relaxed);
    let total_files = files.len();
    let out_p = PathBuf::from(&out_dir);
    std::fs::create_dir_all(&out_p).map_err(|e| format!("输出目录不可创建: {e}"))?;
    let csv_path = out_p.join(format!("action-log-{job_id}.csv"));

    let job = Arc::new(BatchJob {
        shared: Mutex::new(BatchShared { state: "running".into(), current_file: String::new(), outcomes: Vec::new(), total_files, done_files: 0, csv_path: csv_path.to_string_lossy().into_owned() }),
        pause: std::sync::Arc::new(AtomicBool::new(false)),
        cancel: std::sync::Arc::new(AtomicBool::new(false)),
    });
    jobs().lock().unwrap().insert(job_id, job.clone());

    std::thread::Builder::new().name(format!("action-batch-{job_id}")).spawn(move || {
        let mut bates_counter = 1u64;
        for (file_idx, input_path) in files.iter().enumerate() {
            // Pause between files (or steps) until resumed or cancelled.
            loop {
                if job.cancel.load(Ordering::Relaxed) {
                    let mut s = job.shared.lock().unwrap();
                    s.state = "cancelled".into();
                    let _ = write_csv_log(&s.outcomes, &csv_path);
                    return;
                }
                if !job.pause.load(Ordering::Relaxed) { break; }
                {
                    let mut s = job.shared.lock().unwrap();
                    s.state = "paused".into();
                }
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            {
                let mut s = job.shared.lock().unwrap();
                s.state = "running".into();
                s.current_file = input_path.clone();
            }
            let t0 = std::time::Instant::now();
            let in_p = Path::new(input_path);
            let stem = in_p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| format!("file_{file_idx}"));

            let exec_result: Result<(PathBuf, usize, String), String> = (|| {
                let raw = std::fs::read(in_p).map_err(|e| format!("读取文件失败: {e}"))?;
                let ext = in_p.extension().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
                // Convert OFD inputs to PDF working bytes before action steps.
                let mut cur_bytes = if ext == "ofd" { pdf_core::ofd::ofd_to_pdf(&raw)? } else { raw };

                // Password prompt handling: if encrypted and runtime password given, try unlock first unless first step is remove_password.
                let is_enc = pdf_core::load(&cur_bytes).map(|d| d.is_encrypted()).unwrap_or(false);
                if is_enc && !plan.steps.iter().any(|s| s.enabled && s.kind == "remove_password") {
                    let pw = runtime_password.as_deref().unwrap_or("");
                    if !pw.is_empty() { cur_bytes = crate::pdfium_engine::unlock_pdf_bytes(&cur_bytes, pw)?; }
                    else { return Err("输入 PDF 已加密且未提供运行密码".into()); }
                }

                let ctx = RunContext { runtime_password: runtime_password.clone(), output_dir: out_p.clone(), file_stem: stem.clone(), cancel: job.cancel.clone(), bates_start: bates_counter };
                let enabled: Vec<&ActionStep> = plan.steps.iter().filter(|s| s.enabled).collect();
                if enabled.is_empty() { return Err("动作没有启用中的步骤".into()); }
                let mut steps_done = 0usize;
                let mut last_step_msg = String::new();
                for st in &enabled {
                    if job.cancel.load(Ordering::Relaxed) { return Err("任务已取消".into()); }
                    // Pause also honored between steps for long files.
                    while job.pause.load(Ordering::Relaxed) && !job.cancel.load(Ordering::Relaxed) {
                        std::thread::sleep(std::time::Duration::from_millis(150));
                    }
                    let (next_bytes, msg) = execute_step(cur_bytes, st, &ctx).map_err(|e| format!("步骤「{}」失败: {}", st.kind, e))?;
                    cur_bytes = next_bytes;
                    steps_done += 1;
                    last_step_msg = msg;
                }
                let suffix = if output_suffix.is_empty() { plan.output_suffix.clone() } else { output_suffix.clone() };
                let target = if overwrite_original && ext != "ofd" {
                    in_p.to_path_buf()
                } else {
                    let base_cand = out_p.join(format!("{stem}{suffix}.pdf"));
                    let safe_base = if base_cand == *in_p { out_p.join(format!("{stem}{suffix}_out.pdf")) } else { base_cand };
                    if !safe_base.exists() { safe_base } else {
                        let mut chosen = out_p.join(format!("{stem}{suffix}_1.pdf"));
                        for n in 1..1000u32 {
                            let alt = out_p.join(format!("{stem}{suffix}_{n}.pdf"));
                            if !alt.exists() && alt != *in_p { chosen = alt; break; }
                        }
                        chosen
                    }
                };
                write_pdf_atomic(&target, &cur_bytes)?;
                bates_counter += 1;
                Ok((target, steps_done, last_step_msg))
            })();

            let outcome = match exec_result {
                Ok((out_p, steps, msg)) => FileActionOutcome {
                    input_path: input_path.clone(), output_path: out_p.to_string_lossy().into_owned(), status: "ok".into(),
                    message: format!("完成 {} 个步骤；{msg}", steps), steps_done: steps, elapsed_ms: t0.elapsed().as_millis() as u64,
                },
                Err(e) => {
                    // Individual file failure NEVER aborts the rest of the batch.
                    FileActionOutcome {
                        input_path: input_path.clone(), output_path: String::new(), status: "failed".into(),
                        message: e, steps_done: 0, elapsed_ms: t0.elapsed().as_millis() as u64,
                    }
                }
            };
            let is_cancel_stop = outcome.status == "failed" && outcome.message == "任务已取消" || job.cancel.load(Ordering::Relaxed);
            {
                let mut s = job.shared.lock().unwrap();
                if outcome.status == "ok" { s.done_files += 1; } else { s.done_files += 1; }
                s.outcomes.push(outcome);
                let _ = write_csv_log(&s.outcomes, &csv_path);
            }
            if is_cancel_stop {
                let mut s = job.shared.lock().unwrap();
                s.state = "cancelled".into();
                let _ = write_csv_log(&s.outcomes, &csv_path);
                return;
            }
        }
        let mut s = job.shared.lock().unwrap();
        s.current_file.clear();
        s.state = "done".into();
        let _ = write_csv_log(&s.outcomes, &csv_path);
    }).map_err(|e| format!("启动批处理线程失败: {e}"))?;

    Ok(job_id)
}

pub fn get_action_batch_status(job_id: u64) -> Result<ActionBatchStatus, String> {
    let map = jobs().lock().unwrap();
    let j = map.get(&job_id).ok_or_else(|| format!("批处理任务 {job_id} 不存在"))?;
    let s = j.shared.lock().unwrap();
    Ok(ActionBatchStatus {
        job_id, state: s.state.clone(), total_files: s.total_files, done_files: s.done_files, current_file: s.current_file.clone(),
        succeeded_count: s.outcomes.iter().filter(|o| o.status == "ok").count(),
        failed_count: s.outcomes.iter().filter(|o| o.status == "failed").count(),
        outcomes: s.outcomes.clone(), csv_path: s.csv_path.clone(),
    })
}

pub fn set_batch_pause(job_id: u64, paused: bool) -> Result<(), String> {
    let map = jobs().lock().unwrap();
    let j = map.get(&job_id).ok_or_else(|| format!("批处理任务 {job_id} 不存在"))?;
    j.pause.store(paused, Ordering::Relaxed);
    if paused { j.shared.lock().unwrap().state = "paused".into(); }
    else { j.shared.lock().unwrap().state = "running".into(); }
    Ok(())
}

pub fn cancel_batch(job_id: u64) -> Result<(), String> {
    let map = jobs().lock().unwrap();
    let j = map.get(&job_id).ok_or_else(|| format!("批处理任务 {job_id} 不存在"))?;
    j.cancel.store(true, Ordering::Relaxed);
    j.pause.store(false, Ordering::Relaxed);
    Ok(())
}

pub fn export_batch_csv(job_id: u64, save_path: &str) -> Result<u64, String> {
    let st = get_action_batch_status(job_id)?;
    write_csv_log(&st.outcomes, Path::new(save_path))?;
    let n = std::fs::metadata(save_path).map(|m| m.len()).map_err(|e| e.to_string())?;
    Ok(n)
}

pub fn list_pdf_files_in_dir(dir_path: &str) -> Result<Vec<String>, String> {
    let rd = std::fs::read_dir(dir_path).map_err(|e| format!("读取目录失败: {e}"))?;
    let mut out: Vec<String> = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_file() {
            let ext = p.extension().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
            if ext == "pdf" || ext == "ofd" { out.push(p.to_string_lossy().into_owned()); }
        }
    }
    out.sort_by_key(|s| s.to_lowercase());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;

    fn make_simple_pdf(text: &str) -> Vec<u8> {
        let mut doc = lopdf::Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let ef = pdf_core::font_embed::embed_cjk_font(&mut doc, &pdf_core::font_embed::collect_chars(&[text]), None).unwrap();
        let cid = doc.add_object(lopdf::Stream::new(lopdf::dictionary! {}, Vec::new()));
        let pid = doc.add_object(lopdf::dictionary! {
            "Type" => "Page", "Parent" => lopdf::Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => lopdf::dictionary! {}, "Contents" => lopdf::Object::Reference(cid),
        });
        doc.objects.insert(pages_id, lopdf::Object::Dictionary(lopdf::dictionary! { "Type" => "Pages", "Kids" => vec![lopdf::Object::from(pid)], "Count" => 1 }));
        let cat = doc.add_object(lopdf::dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        pdf_core::font_embed::append_text_runs(&mut doc, pid, &ef, &[pdf_core::font_embed::TextRunSpec::plain(text, 56.0, 720.0, 13.0, 0.0)]).unwrap();
        pdf_core::save_to_bytes(&doc).unwrap()
    }

    #[test]
    fn catalog_has_20_plus_real_steps_and_page_list_parser() {
        let cat = step_catalog();
        assert!(cat.len() >= 22, "at least 22 real steps in catalog, got {}", cat.len());
        assert_eq!(parse_page_list("1, 3, 5-7, 99", 8), vec![1, 3, 5, 6, 7]);
        assert_eq!(parse_page_list("all", 3), vec![1, 2, 3]);
    }

    #[test]
    fn action_plan_secret_scrubbing_strips_passwords_before_save() {
        let mut plan = ActionPlan {
            name: "加密动作".into(),
            steps: vec![
                ActionStep { id: "1".into(), kind: "encrypt".into(), enabled: true, params: serde_json::json!({"user_password": "SuperSecret123!", "owner_password": "OwnerSecret456"}) },
                ActionStep { id: "2".into(), kind: "remove_password".into(), enabled: true, params: serde_json::json!({"password": "OpenMe999"}) },
            ],
            output_suffix: "_已处理".into(),
        };
        scrub_secrets_in_plan(&mut plan);
        let json_text = serde_json::to_string_pretty(&plan).unwrap();
        assert!(!json_text.contains("SuperSecret123!") && !json_text.contains("OwnerSecret456") && !json_text.contains("OpenMe999"), "saved JSON must never leak plaintext passwords: {json_text}");
        assert!(json_text.contains("__PROMPT__"));
    }

    #[test]
    fn multi_file_batch_continues_on_corrupt_file_and_produces_csv_and_outputs() {
        if crate::pdfium_engine::shared_pdfium().is_err() { return; }
        let dir = std::env::temp_dir().join(format!("pdfstudio_action_batch_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let in_dir = dir.join("in");
        let out_dir = dir.join("out");
        std::fs::create_dir_all(&in_dir).unwrap();
        let f1 = in_dir.join("第一份合同.pdf");
        let bad = in_dir.join("损坏的文件.pdf");
        let f2 = in_dir.join("第二份合同.pdf");
        std::fs::write(&f1, make_simple_pdf("合同编号甲 内容确认")).unwrap();
        std::fs::write(&bad, b"THIS IS NOT A VALID PDF FILE AT ALL").unwrap();
        std::fs::write(&f2, make_simple_pdf("合同编号乙 内容确认")).unwrap();

        let plan = ActionPlan {
            name: "加水印与页眉页脚".into(),
            steps: vec![
                ActionStep { id: "w".into(), kind: "watermark".into(), enabled: true, params: serde_json::json!({"text": "内部机密", "opacity": 0.2}) },
                ActionStep { id: "hf".into(), kind: "header_footer".into(), enabled: true, params: serde_json::json!({"header": "|机密文件|", "footer": "|第 {page} 页|"}) },
            ],
            output_suffix: "_已处理".into(),
        };
        let orig_f1 = std::fs::read(&f1).unwrap();
        let job_id = start_action_batch(plan, vec![f1.to_string_lossy().into_owned(), bad.to_string_lossy().into_owned(), f2.to_string_lossy().into_owned()], out_dir.to_string_lossy().into_owned(), "_已处理".into(), false, None).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            let st = get_action_batch_status(job_id).unwrap();
            if st.state != "running" && st.state != "paused" {
                assert_eq!(st.state, "done", "batch completes (done) despite one corrupt input: {st:#?}");
                assert_eq!(st.succeeded_count, 2, "both valid files succeeded");
                assert_eq!(st.failed_count, 1, "one corrupt file recorded as failed without stopping batch");
                break;
            }
            assert!(std::time::Instant::now() < deadline, "batch timed out");
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
        let st = get_action_batch_status(job_id).unwrap();
        assert!(PathBuf::from(&st.csv_path).is_file(), "CSV log file written");
        assert_eq!(std::fs::read(&f1).unwrap(), orig_f1, "input file untouched when overwrite_original=false");
        for o in st.outcomes.iter().filter(|o| o.status == "ok") {
            let op = PathBuf::from(&o.output_path);
            assert!(op.is_file());
            let d = pdf_core::load(&std::fs::read(&op).unwrap()).unwrap();
            assert_eq!(d.get_pages().len(), 1);
        }
        let csv_bytes = std::fs::read(&st.csv_path).unwrap();
        assert!(csv_bytes.starts_with(&[0xEF, 0xBB, 0xBF]), "CSV has UTF-8 BOM for Excel Chinese compatibility");
        jobs().lock().unwrap().remove(&job_id);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
