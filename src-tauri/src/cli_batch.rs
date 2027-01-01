//! Headless CLI batch mode for `pdf-studio.exe --cli ...` (bypasses Tauri GUI and single-instance forwarding).

use pdf_core::pages_extra::reverse_pages;
use pdf_core::{ops, pro};
use std::path::Path;

pub fn parse_page_spec(spec: &str, max_page: u32) -> Result<Vec<u32>, String> {
    let s = spec.trim();
    if s.is_empty() { return Err("页码范围不能为空".into()); }
    let mut out = std::collections::BTreeSet::new();
    for part in s.split([',', '，', ';', '；']) {
        let t = part.trim();
        if t.is_empty() { return Err(format!("无效页码段「{t}」")); }
        if let Some((a, b)) = t.split_once('-').or_else(|| t.split_once('–')) {
            let lo: u32 = a.trim().parse().map_err(|_| format!("无效起始页码「{a}」"))?;
            let hi: u32 = b.trim().parse().map_err(|_| format!("无效结束页码「{b}」"))?;
            if lo < 1 || hi > max_page || lo > hi { return Err(format!("页码范围 {lo}-{hi} 超出 1-{max_page}")); }
            for n in lo..=hi { out.insert(n); }
        } else {
            let n: u32 = t.parse().map_err(|_| format!("无效页码「{t}」"))?;
            if n < 1 || n > max_page { return Err(format!("页码 {n} 超出 1-{max_page}")); }
            out.insert(n);
        }
    }
    Ok(out.into_iter().collect())
}

/// Pure CLI task runner returning a JSON-serializable summary value on success.
pub fn run_cli_task(raw: &[String]) -> Result<serde_json::Value, String> {
    let mut out_path: Option<String> = None;
    let mut pages_spec: Option<String> = None;
    let mut pos: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < raw.len() {
        let t = raw[i].as_str();
        match t {
            "-o" | "--out" => {
                if i + 1 >= raw.len() { return Err("-o/--out 需要指定输出文件路径".into()); }
                out_path = Some(raw[i + 1].clone());
                i += 2;
            }
            "--pages" | "-p" => {
                if i + 1 >= raw.len() { return Err("--pages 需要指定页码范围".into()); }
                pages_spec = Some(raw[i + 1].clone());
                i += 2;
            }
            _ => { pos.push(raw[i].clone()); i += 1; }
        }
    }
    let cmd = pos.first().map(|s| s.as_str()).unwrap_or("");
    if cmd.is_empty() || cmd == "help" || cmd == "--help" || cmd == "-h" {
        return Ok(serde_json::json!({
            "ok": true,
            "help": "pdf-studio.exe --cli <merge|extract|optimize|reverse|linearize> -o <out.pdf> [input...] [--pages 1,3-5]",
            "commands": ["merge", "extract", "optimize", "reverse", "linearize"]
        }));
    }
    let out = out_path.ok_or_else(|| "缺少 -o 输出路径（如 --cli merge -o out.pdf a.pdf b.pdf）".to_string())?;
    let inputs = &pos[1..];
    let out_bytes: Vec<u8>;
    match cmd {
        "merge" => {
            if inputs.len() < 2 { return Err("merge 需要至少 2 个输入 PDF 文件".into()); }
            let mut docs = Vec::new();
            for p in inputs {
                let raw_b = std::fs::read(p).map_err(|e| format!("读取失败 {p}: {e}"))?;
                docs.push(pdf_core::load(&raw_b).map_err(|e| format!("解析 PDF 失败 {p}: {e}"))?);
            }
            let merged = ops::merge(docs).map_err(|e| format!("合并失败: {e}"))?;
            let page_count = merged.get_pages().len();
            out_bytes = pdf_core::save_to_bytes(&merged).map_err(|e| format!("保存失败: {e}"))?;
            write_output(&out, &out_bytes)?;
            return Ok(serde_json::json!({ "ok": true, "command": "merge", "pages": page_count, "bytes": out_bytes.len(), "output": out }));
        }
        "extract" => {
            if inputs.len() != 1 { return Err("extract 需要且仅需要 1 个输入 PDF".into()); }
            let raw_b = std::fs::read(&inputs[0]).map_err(|e| format!("读取失败: {e}"))?;
            let doc = pdf_core::load(&raw_b).map_err(|e| format!("解析失败: {e}"))?;
            let total = doc.get_pages().len() as u32;
            let spec = pages_spec.ok_or_else(|| "extract 需要 --pages 指定提取页码（如 1,3-5）".to_string())?;
            let keep = parse_page_spec(&spec, total)?;
            let ex = ops::extract_pages(&doc, &keep).map_err(|e| format!("提取页面失败: {e}"))?;
            let n = ex.get_pages().len();
            out_bytes = pdf_core::save_to_bytes(&ex).map_err(|e| format!("保存失败: {e}"))?;
            write_output(&out, &out_bytes)?;
            return Ok(serde_json::json!({ "ok": true, "command": "extract", "pages": n, "bytes": out_bytes.len(), "output": out }));
        }
        "optimize" | "reverse" => {
            if inputs.len() != 1 { return Err(format!("{cmd} 需要 1 个输入 PDF")); }
            let raw_b = std::fs::read(&inputs[0]).map_err(|e| format!("读取失败: {e}"))?;
            let mut doc = pdf_core::load(&raw_b).map_err(|e| format!("解析失败: {e}"))?;
            if cmd == "optimize" { pro::optimize(&mut doc).map_err(|e| format!("优化失败: {e}"))?; }
            else { reverse_pages(&mut doc).map_err(|e| format!("逆序失败: {e}"))?; }
            let n = doc.get_pages().len();
            out_bytes = pdf_core::save_to_bytes(&doc).map_err(|e| format!("保存失败: {e}"))?;
            write_output(&out, &out_bytes)?;
            return Ok(serde_json::json!({ "ok": true, "command": cmd, "pages": n, "bytes": out_bytes.len(), "output": out }));
        }
        "linearize" => {
            if inputs.len() != 1 { return Err("linearize 需要 1 个输入 PDF".into()); }
            let raw_b = std::fs::read(&inputs[0]).map_err(|e| format!("读取失败: {e}"))?;
            let doc = pdf_core::load(&raw_b).map_err(|e| format!("解析失败: {e}"))?;
            let n = doc.get_pages().len();
            out_bytes = pdf_core::linearize::linearize_pdf_bytes(&raw_b).map_err(|e| format!("线性化失败: {e}"))?;
            write_output(&out, &out_bytes)?;
            return Ok(serde_json::json!({ "ok": true, "command": "linearize", "pages": n, "bytes": out_bytes.len(), "linearized": true, "output": out }));
        }
        other => return Err(format!("不支持的 CLI 子命令「{other}」（支持 merge/extract/optimize/reverse/linearize）")),
    }
}

fn write_output(path: &str, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = Path::new(path).parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建输出目录失败: {e}"))?;
        }
    }
    std::fs::write(path, bytes).map_err(|e| format!("写入输出文件失败 {path}: {e}"))
}

/// If `--cli` appears in process args, run task, print result, and exit process (never enters Tauri GUI).
pub fn exit_if_cli() {
    let all: Vec<String> = std::env::args().collect();
    if let Some(idx) = all.iter().position(|a| a == "--cli") {
        let sub = &all[idx + 1..];
        match run_cli_task(sub) {
            Ok(v) => {
                println!("{}", v);
                use std::io::Write;
                let _ = std::io::stdout().flush();
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("pdf-studio --cli 错误: {e}");
                std::process::exit(2);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Document, Object, Stream};

    fn make_pdf(pages: usize, tag: &str) -> Vec<u8> {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let fid = doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica"});
        let mut kids = Vec::new();
        for i in 0..pages {
            let body = format!("BT /F1 12 Tf 72 700 Td ({}-{}) Tj ET", tag, i + 1);
            let sid = doc.add_object(Stream::new(dictionary! {}, body.into_bytes()));
            let pid = doc.add_object(dictionary! {
                "Type"=>"Page","Parent"=>Object::Reference(pages_id),"MediaBox"=>vec![Object::from(0),Object::from(0),Object::from(612),Object::from(792)],
                "Resources"=>dictionary!{"Font"=>dictionary!{"F1"=>Object::Reference(fid)}},"Contents"=>Object::Reference(sid),
            });
            kids.push(Object::Reference(pid));
        }
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! {"Type"=>"Pages","Kids"=>kids,"Count"=>pages as i64}));
        let cat = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>Object::Reference(pages_id)});
        doc.trailer.set("Root", Object::Reference(cat));
        pdf_core::save_to_bytes(&doc).unwrap()
    }

    #[test]
    fn cli_merge_extract_reverse_optimize_tasks_work_without_gui() {
        let dir = std::env::temp_dir().join(format!("pdfstudio_cli_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.pdf");
        let b = dir.join("b.pdf");
        std::fs::write(&a, make_pdf(2, "A")).unwrap();
        std::fs::write(&b, make_pdf(1, "B")).unwrap();

        let m_out = dir.join("merged.pdf").to_string_lossy().to_string();
        let v = run_cli_task(&["merge".into(), "-o".into(), m_out.clone(), a.to_string_lossy().into(), b.to_string_lossy().into()]).unwrap();
        assert_eq!(v["pages"], 3);
        let mdoc = pdf_core::load(&std::fs::read(&m_out).unwrap()).unwrap();
        assert_eq!(mdoc.get_pages().len(), 3);

        let e_out = dir.join("extracted.pdf").to_string_lossy().to_string();
        let v2 = run_cli_task(&["extract".into(), "-o".into(), e_out.clone(), m_out.clone(), "--pages".into(), "1, 3".into()]).unwrap();
        assert_eq!(v2["pages"], 2);

        let r_out = dir.join("rev.pdf").to_string_lossy().to_string();
        run_cli_task(&["reverse".into(), "-o".into(), r_out.clone(), m_out.clone()]).unwrap();
        let rdoc = pdf_core::load(&std::fs::read(&r_out).unwrap()).unwrap();
        assert!(pdf_core::extract_text(&rdoc)[0].contains("B-1"), "reversed first page must be B-1: {:?}", pdf_core::extract_text(&rdoc));

        let o_out = dir.join("opt.pdf").to_string_lossy().to_string();
        run_cli_task(&["optimize".into(), "-o".into(), o_out.clone(), m_out.clone()]).unwrap();
        assert!(pdf_core::load(&std::fs::read(&o_out).unwrap()).is_ok());
        assert!(run_cli_task(&["extract".into(), "-o".into(), o_out, m_out, "--pages".into(), "99".into()]).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
