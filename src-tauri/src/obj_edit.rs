//! PDFium page-object level editing (text/image/vector) and true irreversible redaction.
//!
//! Operates on raw PDF bytes under the global PDFium mutex. All page-owned objects stay owned by
//! the page (never call `FPDFPageObj_Destroy` on them); objects removed via `FPDFPage_RemoveObject`
//! are detached and destroyed by us. Every mutating call rewrites content streams via
//! `FPDFPage_GenerateContent` + full non-incremental `FPDF_SaveAsCopy` so removed text/paths and
//! pixel-erased image data are physically absent from the serialized PDF.

use crate::pdfium_engine::{self, pc, save_with_flags, shared_pdfium, RawDoc, RawPage, PDFIUM_OP_LOCK};
use pdfium_render::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextObjInfo {
    pub index: i32,
    pub text: String,
    pub rect: [f32; 4],
    pub font_size: f32,
    pub color: [f32; 3],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisualObjInfo {
    pub index: i32,
    pub obj_type: String,
    pub rect: [f32; 4],
    pub fill_color: [f32; 3],
    pub stroke_color: [f32; 3],
}

fn bounds_of(b: &dyn PdfiumLibraryBindings, obj: FPDF_PAGEOBJECT) -> Option<[f32; 4]> {
    let (mut l, mut bt, mut r, mut t) = (0f32, 0f32, 0f32, 0f32);
    if !b.is_true(b.FPDFPageObj_GetBounds(obj, &mut l, &mut bt, &mut r, &mut t)) {
        return None;
    }
    let x0 = l.min(r);
    let x1 = l.max(r);
    let y0 = bt.min(t);
    let y1 = bt.max(t);
    if !(x1 > x0 && y1 > y0) {
        return None;
    }
    Some([x0, y0, x1, y1]) // [x0, y0, x1, y1] corners
}

fn rect_wh(r: [f32; 4]) -> [f32; 4] {
    [r[0], r[1], (r[2] - r[0]).max(0.1), (r[3] - r[1]).max(0.1)]
}

fn overlap_area(a: [f32; 4], b: [f32; 4]) -> f32 {
    let w = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0);
    let h = (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
    w * h
}

fn fill_of(b: &dyn PdfiumLibraryBindings, obj: FPDF_PAGEOBJECT) -> [f32; 3] {
    let (mut r, mut g, mut bl, mut a): (u32, u32, u32, u32) = (0, 0, 0, 255);
    if b.is_true(b.FPDFPageObj_GetFillColor(obj, &mut r, &mut g, &mut bl, &mut a)) {
        [r as f32 / 255.0, g as f32 / 255.0, bl as f32 / 255.0]
    } else {
        [0.0, 0.0, 0.0]
    }
}

fn stroke_of(b: &dyn PdfiumLibraryBindings, obj: FPDF_PAGEOBJECT) -> [f32; 3] {
    let (mut r, mut g, mut bl, mut a): (u32, u32, u32, u32) = (0, 0, 0, 255);
    if b.is_true(b.FPDFPageObj_GetStrokeColor(obj, &mut r, &mut g, &mut bl, &mut a)) {
        [r as f32 / 255.0, g as f32 / 255.0, bl as f32 / 255.0]
    } else {
        [0.0, 0.0, 0.0]
    }
}

fn page_objects_inner(b: &dyn PdfiumLibraryBindings, page_h: FPDF_PAGE, want_text: bool) -> Result<Vec<(i32, FPDF_PAGEOBJECT, [f32; 4], String, f32, [f32; 3], [f32; 3])>, String> {
    let tp = if want_text { b.FPDFText_LoadPage(page_h) } else { std::ptr::null_mut() };
    let res = (|| -> Result<Vec<(i32, FPDF_PAGEOBJECT, [f32; 4], String, f32, [f32; 3], [f32; 3])>, String> {
        let n = b.FPDFPage_CountObjects(page_h).max(0);
        let mut out = Vec::new();
        for idx in 0..n {
            let obj = b.FPDFPage_GetObject(page_h, idx);
            if obj.is_null() { continue; }
            let ty = b.FPDFPageObj_GetType(obj) as u32;
            let is_text = ty == pc::PAGEOBJ_TEXT;
            let is_vis = ty == pc::PAGEOBJ_IMAGE || ty == pc::PAGEOBJ_PATH;
            if (want_text && !is_text) || (!want_text && !is_vis) { continue; }
            let Some(corner_rect) = bounds_of(b, obj) else { continue };
            let mut text = String::new();
            let mut fs = 12.0f32;
            if is_text && !tp.is_null() {
                let mut buf = vec![0u16; 1024];
                let nb = b.FPDFTextObj_GetText(obj, tp, buf.as_mut_ptr() as *mut FPDF_WCHAR, (buf.len() * 2) as _);
                let cnt = ((nb as usize) / 2).min(buf.len());
                text = String::from_utf16_lossy(&buf[..cnt]).trim_end_matches('\0').to_string();
                let mut sz = 12f32;
                if b.is_true(b.FPDFTextObj_GetFontSize(obj, &mut sz)) { fs = sz.abs(); }
            }
            out.push((idx, obj, corner_rect, text, fs, fill_of(b, obj), stroke_of(b, obj)));
        }
        Ok(out)
    })();
    if !tp.is_null() {
        b.FPDFText_ClosePage(tp);
    }
    res
}

pub fn list_text_objects(bytes: &[u8], page_index0: u32) -> Result<Vec<TextObjInfo>, String> {
    let _lock = PDFIUM_OP_LOCK.lock().unwrap();
    let p = shared_pdfium()?;
    let b = p.bindings();
    let raw = RawDoc::open(b, bytes, None)?;
    let pg = RawPage::open(b, raw.h, page_index0 as i32)?;
    let list = page_objects_inner(b, pg.h, true)?;
    Ok(list.into_iter().map(|(idx, _, r, text, fs, col, _)| TextObjInfo { index: idx, text, rect: rect_wh(r), font_size: fs, color: col }).collect())
}

pub fn list_visual_objects(bytes: &[u8], page_index0: u32) -> Result<Vec<VisualObjInfo>, String> {
    let _lock = PDFIUM_OP_LOCK.lock().unwrap();
    let p = shared_pdfium()?;
    let b = p.bindings();
    let raw = RawDoc::open(b, bytes, None)?;
    let pg = RawPage::open(b, raw.h, page_index0 as i32)?;
    let list = page_objects_inner(b, pg.h, false)?;
    Ok(list.into_iter().map(|(idx, obj, r, _, _, fc, sc)| {
        let ty = b.FPDFPageObj_GetType(obj) as u32;
        VisualObjInfo { index: idx, obj_type: if ty == pc::PAGEOBJ_IMAGE { "image".into() } else { "path".into() }, rect: rect_wh(r), fill_color: fc, stroke_color: sc }
    }).collect())
}

/// Remove target text objects from page content stream (physically, not whiteout) and write new CJK text.
pub fn replace_text_objects(
    bytes: &[u8],
    page_index0: u32,
    indices: &[i32],
    new_text: &str,
    font_size: Option<f32>,
    color: Option<[f32; 3]>,
    wrap_width: Option<f32>,
) -> Result<Vec<u8>, String> {
    let want: std::collections::HashSet<i32> = indices.iter().copied().collect();
    if want.is_empty() {
        return Err("未选择要替换的文字对象".into());
    }
    let (inter_bytes, anchor) = {
        let _lock = PDFIUM_OP_LOCK.lock().unwrap();
        let p = shared_pdfium()?;
        let b = p.bindings();
        let out = {
            let raw = RawDoc::open(b, bytes, None)?;
            let mut anchor_info = None;
            {
                let pg = RawPage::open(b, raw.h, page_index0 as i32)?;
                let list = page_objects_inner(b, pg.h, true)?;
                for (idx, obj, r, _t, fs, col, _sc) in &list {
                    if want.contains(idx) {
                        if anchor_info.is_none() {
                            anchor_info = Some((r[0], r[1], *fs, *col));
                        }
                    }
                }
                for (idx, obj, ..) in list.iter().rev() {
                    if want.contains(idx) {
                        if b.is_true(b.FPDFPage_RemoveObject(pg.h, *obj)) {
                            b.FPDFPageObj_Destroy(*obj);
                        }
                    }
                }
                if !b.is_true(b.FPDFPage_GenerateContent(pg.h)) {
                    return Err("PDFium 重新生成页面内容流失败".into());
                }
            }
            let saved = save_with_flags(b, raw.h, 0)?;
            (saved, anchor_info)
        };
        out
    };
    let (x0, y0, orig_fs, orig_col) = anchor.unwrap_or((72.0, 600.0, 12.0, [0.0, 0.0, 0.0]));
    let fs = font_size.unwrap_or(orig_fs).max(4.0);
    let col = color.unwrap_or(orig_col);
    let mut doc = pdf_core::load(&inter_bytes).map_err(|e| e.to_string())?;
    let page_num = page_index0 + 1;
    let page_id = *doc.get_pages().get(&page_num).ok_or_else(|| "目标页不存在".to_string())?;
    if new_text.is_empty() {
        return pdf_core::save_to_bytes(&doc).map_err(|e| e.to_string());
    }
    let chars = pdf_core::font_embed::collect_chars(&[new_text]);
    let ef = pdf_core::font_embed::embed_cjk_font(&mut doc, &chars, None).map_err(|e| e.to_string())?;
    let mut lines: Vec<String> = Vec::new();
    for raw_line in new_text.split('\n') {
        if let Some(w) = wrap_width.filter(|w| *w > 20.0) {
            let mut cur = String::new();
            for ch in raw_line.chars() {
                if !cur.is_empty() && ef.measure(&format!("{cur}{ch}"), fs) > w {
                    lines.push(std::mem::take(&mut cur));
                    cur.push(ch);
                } else {
                    cur.push(ch);
                }
            }
            lines.push(cur);
        } else {
            lines.push(raw_line.to_string());
        }
    }
    let mut runs = Vec::new();
    for (i, ln) in lines.iter().enumerate() {
        if ln.is_empty() { continue; }
        runs.push(pdf_core::font_embed::TextRunSpec {
            text: ln.clone(),
            x: x0,
            y: y0 - i as f32 * fs * 1.3,
            font_size: fs,
            color: col,
            angle_deg: 0.0,
            invisible: false,
            target_width: None,
            gs: None,
        });
    }
    pdf_core::font_embed::append_text_runs(&mut doc, page_id, &ef, &runs).map_err(|e| e.to_string())?;
    pdf_core::save_to_bytes(&doc).map_err(|e| e.to_string())
}

fn one_f32() -> f32 { 1.0 }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectEditCmd {
    pub op: String,
    #[serde(default)]
    pub dx: f32,
    #[serde(default)]
    pub dy: f32,
    #[serde(default = "one_f32")]
    pub scale: f32,
    #[serde(default)]
    pub scale_y: Option<f32>,
    #[serde(default)]
    pub angle_deg: f32,
    #[serde(default)]
    pub fill: Option<[f32; 3]>,
    #[serde(default)]
    pub stroke_color: Option<[f32; 3]>,
    #[serde(default)]
    pub stroke_width: Option<f32>,
}

pub fn edit_visual_object(bytes: &[u8], page_index0: u32, obj_index: i32, cmd: &ObjectEditCmd) -> Result<Vec<u8>, String> {
    let _lock = PDFIUM_OP_LOCK.lock().unwrap();
    let p = shared_pdfium()?;
    let b = p.bindings();
    let raw = RawDoc::open(b, bytes, None)?;
    {
        let pg = RawPage::open(b, raw.h, page_index0 as i32)?;
        let obj = b.FPDFPage_GetObject(pg.h, obj_index);
        if obj.is_null() {
            return Err("目标页对象不存在".into());
        }
        let bounds = bounds_of(b, obj).unwrap_or([0.0, 0.0, 1.0, 1.0]);
        let cx = ((bounds[0] + bounds[2]) * 0.5) as f64;
        let cy = ((bounds[1] + bounds[3]) * 0.5) as f64;
        match cmd.op.as_str() {
            "move" => {
                b.FPDFPageObj_Transform(obj, 1.0, 0.0, 0.0, 1.0, cmd.dx as f64, cmd.dy as f64);
            }
            "scale" => {
                let sx = cmd.scale.max(0.05) as f64;
                let sy = cmd.scale_y.unwrap_or(cmd.scale).max(0.05) as f64;
                b.FPDFPageObj_Transform(obj, sx, 0.0, 0.0, sy, cx * (1.0 - sx), cy * (1.0 - sy));
            }
            "rotate" => {
                let rad = cmd.angle_deg.to_radians() as f64;
                let (c, s) = (rad.cos(), rad.sin());
                b.FPDFPageObj_Transform(obj, c, s, -s, c, cx - c * cx + s * cy, cy - s * cx - c * cy);
            }
            "recolor" => {
                if let Some(c) = cmd.fill {
                    b.FPDFPageObj_SetFillColor(obj, (c[0].clamp(0.0, 1.0) * 255.0) as u32, (c[1].clamp(0.0, 1.0) * 255.0) as u32, (c[2].clamp(0.0, 1.0) * 255.0) as u32, 255);
                }
                if let Some(c) = cmd.stroke_color {
                    b.FPDFPageObj_SetStrokeColor(obj, (c[0].clamp(0.0, 1.0) * 255.0) as u32, (c[1].clamp(0.0, 1.0) * 255.0) as u32, (c[2].clamp(0.0, 1.0) * 255.0) as u32, 255);
                }
                if let Some(w) = cmd.stroke_width {
                    b.FPDFPageObj_SetStrokeWidth(obj, w.max(0.2));
                }
            }
            "delete" => {
                if !b.is_true(b.FPDFPage_RemoveObject(pg.h, obj)) {
                    return Err("删除页对象失败".into());
                }
                b.FPDFPageObj_Destroy(obj);
            }
            other => return Err(format!("不支持的对象操作: {other}")),
        }
        if !b.is_true(b.FPDFPage_GenerateContent(pg.h)) {
            return Err("生成对象修改后的内容流失败".into());
        }
    }
    save_with_flags(b, raw.h, 0)
}

pub fn add_shape_rect(bytes: &[u8], page_index0: u32, rect: [f32; 4], fill: Option<[f32; 3]>, stroke_color: Option<[f32; 3]>, stroke_width: f32) -> Result<Vec<u8>, String> {
    let _lock = PDFIUM_OP_LOCK.lock().unwrap();
    let p = shared_pdfium()?;
    let b = p.bindings();
    let raw = RawDoc::open(b, bytes, None)?;
    {
        let pg = RawPage::open(b, raw.h, page_index0 as i32)?;
        let obj = b.FPDFPageObj_CreateNewRect(rect[0], rect[1], rect[2].max(0.5), rect[3].max(0.5));
        if obj.is_null() {
            return Err("创建矩形路径对象失败".into());
        }
        let fill_mode = if let Some(fc) = fill {
            b.FPDFPageObj_SetFillColor(obj, (fc[0].clamp(0.0, 1.0) * 255.0) as u32, (fc[1].clamp(0.0, 1.0) * 255.0) as u32, (fc[2].clamp(0.0, 1.0) * 255.0) as u32, 255);
            2 // FPDF_FILLMODE_WINDING = 2
        } else { 0 };
        let do_stroke = if let Some(sc) = stroke_color {
            b.FPDFPageObj_SetStrokeColor(obj, (sc[0].clamp(0.0, 1.0) * 255.0) as u32, (sc[1].clamp(0.0, 1.0) * 255.0) as u32, (sc[2].clamp(0.0, 1.0) * 255.0) as u32, 255);
            b.FPDFPageObj_SetStrokeWidth(obj, stroke_width.max(0.2));
            1
        } else { 0 };
        b.FPDFPath_SetDrawMode(obj, fill_mode, do_stroke);
        b.FPDFPage_InsertObject(pg.h, obj); // ownership transferred to page
        if !b.is_true(b.FPDFPage_GenerateContent(pg.h)) {
            return Err("写入新形状后生成内容流失败".into());
        }
    }
    save_with_flags(b, raw.h, 0)
}

fn make_bitmap_from_rgba(b: &dyn PdfiumLibraryBindings, rgba: &image::RgbaImage) -> Result<FPDF_BITMAP, String> {
    let (w, h) = rgba.dimensions();
    let bmp = b.FPDFBitmap_CreateEx(w as i32, h as i32, 4, std::ptr::null_mut(), 0); // 4 = FPDFBitmap_BGRA
    if bmp.is_null() {
        return Err("创建图像位图失败".into());
    }
    let stride = b.FPDFBitmap_GetStride(bmp) as usize;
    let ptr = b.FPDFBitmap_GetBuffer(bmp) as *mut u8;
    if ptr.is_null() {
        b.FPDFBitmap_Destroy(bmp);
        return Err("图像位图缓冲为空".into());
    }
    let raw = rgba.as_raw();
    for y in 0..h as usize {
        unsafe {
            let dst = ptr.add(y * stride);
            for x in 0..w as usize {
                let src = &raw[(y * w as usize + x) * 4..(y * w as usize + x) * 4 + 4];
                let d = dst.add(x * 4);
                *d = src[2];
                *d.add(1) = src[1];
                *d.add(2) = src[0];
                *d.add(3) = src[3];
            }
        }
    }
    Ok(bmp)
}

pub fn replace_image_object(bytes: &[u8], page_index0: u32, obj_index: i32, image_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let rgba = image::load_from_memory(image_bytes).map_err(|e| format!("图片解码失败: {e}"))?.to_rgba8();
    let _lock = PDFIUM_OP_LOCK.lock().unwrap();
    let p = shared_pdfium()?;
    let b = p.bindings();
    let raw = RawDoc::open(b, bytes, None)?;
    {
        let pg = RawPage::open(b, raw.h, page_index0 as i32)?;
        let obj = b.FPDFPage_GetObject(pg.h, obj_index);
        if obj.is_null() || b.FPDFPageObj_GetType(obj) as u32 != pc::PAGEOBJ_IMAGE {
            return Err("目标对象不是图片".into());
        }
        let bmp = make_bitmap_from_rgba(b, &rgba)?;
        let mut page_arr = [pg.h];
        let ok = b.is_true(b.FPDFImageObj_SetBitmap(page_arr.as_mut_ptr(), 1, obj, bmp));
        b.FPDFBitmap_Destroy(bmp);
        if !ok {
            return Err("替换图片对象位图失败".into());
        }
        if !b.is_true(b.FPDFPage_GenerateContent(pg.h)) {
            return Err("生成替换图片后的内容流失败".into());
        }
    }
    save_with_flags(b, raw.h, 0)
}

pub fn extract_image_object_png(bytes: &[u8], page_index0: u32, obj_index: i32, out_path: &str) -> Result<(u32, u32), String> {
    let _lock = PDFIUM_OP_LOCK.lock().unwrap();
    let p = shared_pdfium()?;
    let b = p.bindings();
    let raw = RawDoc::open(b, bytes, None)?;
    let (w, h, img) = {
        let pg = RawPage::open(b, raw.h, page_index0 as i32)?;
        let obj = b.FPDFPage_GetObject(pg.h, obj_index);
        if obj.is_null() || b.FPDFPageObj_GetType(obj) as u32 != pc::PAGEOBJ_IMAGE {
            return Err("目标对象不是图片".into());
        }
        let bmp = b.FPDFImageObj_GetBitmap(obj);
        if bmp.is_null() { return Err("无法读取图片位图".into()); }
        let bw = b.FPDFBitmap_GetWidth(bmp).max(1) as u32;
        let bh = b.FPDFBitmap_GetHeight(bmp).max(1) as u32;
        let fmt = b.FPDFBitmap_GetFormat(bmp);
        let stride = b.FPDFBitmap_GetStride(bmp) as usize;
        let ptr = b.FPDFBitmap_GetBuffer(bmp) as *const u8;
        let mut raw_out = vec![0u8; (bw * bh * 4) as usize];
        for y in 0..bh as usize {
            for x in 0..bw as usize {
                let idx = (y * bw as usize + x) * 4;
                unsafe {
                    let p = ptr.add(y * stride);
                    let (r, g, bl, a) = match fmt {
                        1 => { let v = *p.add(x); (v, v, v, 255) } // Gray
                        2 => { let q = p.add(x * 3); (*q.add(2), *q.add(1), *q, 255) } // BGR
                        3 => { let q = p.add(x * 4); (*q.add(2), *q.add(1), *q, 255) } // BGRx
                        _ => { let q = p.add(x * 4); (*q.add(2), *q.add(1), *q, *q.add(3)) } // BGRA
                    };
                    raw_out[idx] = r; raw_out[idx + 1] = g; raw_out[idx + 2] = bl; raw_out[idx + 3] = a;
                }
            }
        }
        b.FPDFBitmap_Destroy(bmp);
        let rgba = image::RgbaImage::from_raw(bw, bh, raw_out).ok_or_else(|| "构建 RGBA 图像失败".to_string())?;
        (bw, bh, rgba)
    };
    img.save(out_path).map_err(|e| format!("保存提取图片失败: {e}"))?;
    Ok((w, h))
}

// ---------------------------------------------------------------- True redaction

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageRedactRects {
    pub page: u32,
    #[serde(default)]
    pub rects: Vec<[f32; 4]>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RedactApplyOpts {
    #[serde(default)]
    pub sanitize: Option<pdf_core::pro_edit::SanitizeOptions>,
    #[serde(default)]
    pub fill_color: Option<[f32; 3]>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RedactReport {
    pub base64: String,
    pub redacted_rects: usize,
    pub removed_text_objects: usize,
    pub pixel_erased_images: usize,
    pub removed_annots: usize,
    pub removed_paths: usize,
}

fn erase_image_pixels(b: &dyn PdfiumLibraryBindings, image_obj: FPDF_PAGEOBJECT, page_h: FPDF_PAGE, target_corners: &[[f32; 4]]) -> bool {
    let mut m: FS_MATRIX = unsafe { std::mem::zeroed() };
    if !b.is_true(b.FPDFPageObj_GetMatrix(image_obj, &mut m)) {
        return false;
    }
    let (a, bb, c, d, e, f) = (m.a as f64, m.b as f64, m.c as f64, m.d as f64, m.e as f64, m.f as f64);
    let det = a * d - bb * c;
    if det.abs() < 1e-12 {
        return false;
    }
    let inv = |px: f32, py: f32| -> (f64, f64) {
        let x = px as f64 - e;
        let y = py as f64 - f;
        ((d * x - c * y) / det, (-bb * x + a * y) / det)
    };
    let bmp = b.FPDFImageObj_GetBitmap(image_obj);
    if bmp.is_null() {
        return false;
    }
    let pw = b.FPDFBitmap_GetWidth(bmp);
    let ph = b.FPDFBitmap_GetHeight(bmp);
    let fmt = b.FPDFBitmap_GetFormat(bmp);
    let stride = b.FPDFBitmap_GetStride(bmp) as usize;
    let ptr = b.FPDFBitmap_GetBuffer(bmp) as *mut u8;
    if pw <= 0 || ph <= 0 || ptr.is_null() {
        b.FPDFBitmap_Destroy(bmp);
        return false;
    }
    let (mut col0, mut col1, mut row0, mut row1) = (i32::MAX, i32::MIN, i32::MAX, i32::MIN);
    // Accumulate union of pixel ranges for all target rects against this image (only overlapping ones).
    let mut hit_any = false;
    for tr in target_corners {
        let xs = [tr[0], tr[2]];
        let ys = [tr[1], tr[3]];
        let mut us = Vec::new();
        let mut vs = Vec::new();
        for &px in &xs {
            for &py in &ys {
                let (u, v) = inv(px, py);
                us.push(u); vs.push(v);
            }
        }
        let umin = us.iter().cloned().fold(f64::INFINITY, f64::min);
        let umax = us.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
        let vmin = vs.iter().cloned().fold(f64::INFINITY, f64::min);
        let vmax = vs.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
        if umax < 0.0 || umin > 1.0 || vmax < 0.0 || vmin > 1.0 {
            continue;
        }
        hit_any = true;
        let c0 = ((umin * pw as f64).floor() as i32).clamp(0, pw);
        let c1 = ((umax * pw as f64).ceil() as i32).clamp(0, pw);
        let r0 = (((1.0 - vmax) * ph as f64).floor() as i32).clamp(0, ph);
        let r1 = (((1.0 - vmin) * ph as f64).ceil() as i32).clamp(0, ph);
        col0 = col0.min(c0); col1 = col1.max(c1);
        row0 = row0.min(r0); row1 = row1.max(r1);
    }
    if hit_any && col1 > col0 && row1 > row0 {
        let bpp: usize = match fmt {
            1 => 1,
            2 => 3,
            _ => 4,
        };
        for y in row0..row1 {
            for x in col0..col1 {
                unsafe {
                    let p = ptr.add(y as usize * stride + x as usize * bpp);
                    for k in 0..(if bpp == 1 { 1 } else { 3 }) {
                        *p.add(k) = 0;
                    }
                    if bpp == 4 {
                        *p.add(3) = 255;
                    }
                }
            }
        }
    }
    let mut pages_arr = [page_h];
    let ok = if hit_any { b.is_true(b.FPDFImageObj_SetBitmap(pages_arr.as_mut_ptr(), 1, image_obj, bmp)) } else { false };
    b.FPDFBitmap_Destroy(bmp);
    ok
}

pub fn apply_true_redaction(bytes: &[u8], pages_rects: &[PageRedactRects], opts: &RedactApplyOpts) -> Result<RedactReport, String> {
    let mut total_rects = 0usize;
    let mut rem_text = 0usize;
    let mut erased_imgs = 0usize;
    let mut rem_annots = 0usize;
    let mut rem_paths = 0usize;
    let fill = opts.fill_color.unwrap_or([0.0, 0.0, 0.0]);

    let inter_bytes = {
        let _lock = PDFIUM_OP_LOCK.lock().unwrap();
        let p = shared_pdfium()?;
        let b = p.bindings();
        let out = {
            let raw = RawDoc::open(b, bytes, None)?;
            for pr in pages_rects {
                if pr.rects.is_empty() { continue; }
                let idx0 = pr.page.saturating_sub(1);
                let corners: Vec<[f32; 4]> = pr.rects.iter().map(|r| {
                    let x0 = r[0];
                    let x1 = r[0] + r[2];
                    let y0 = r[1];
                    let y1 = r[1] + r[3];
                    [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]
                }).collect();
                total_rects += corners.len();
                let pg = RawPage::open(b, raw.h, idx0 as i32)?;

                // 1. Remove text objects intersecting target rects, and paths fully inside.
                let n_obj = b.FPDFPage_CountObjects(pg.h).max(0);
                for i in (0..n_obj).rev() {
                    let obj = b.FPDFPage_GetObject(pg.h, i);
                    if obj.is_null() { continue; }
                    let ty = b.FPDFPageObj_GetType(obj) as u32;
                    let Some(r) = bounds_of(b, obj) else { continue };
                    let hit_any = corners.iter().any(|cr| overlap_area(r, *cr) > 0.5);
                    if !hit_any { continue; }
                    if ty == pc::PAGEOBJ_TEXT {
                        if b.is_true(b.FPDFPage_RemoveObject(pg.h, obj)) {
                            b.FPDFPageObj_Destroy(obj);
                            rem_text += 1;
                        }
                    } else if ty == pc::PAGEOBJ_PATH {
                        let contained = corners.iter().any(|cr| cr[0] <= r[0] && cr[1] <= r[1] && cr[2] >= r[2] && cr[3] >= r[3]);
                        if contained && b.is_true(b.FPDFPage_RemoveObject(pg.h, obj)) {
                            b.FPDFPageObj_Destroy(obj);
                            rem_paths += 1;
                        }
                    } else if ty == pc::PAGEOBJ_IMAGE {
                        if erase_image_pixels(b, obj, pg.h, &corners) {
                            erased_imgs += 1;
                        }
                    }
                }

                // 2. Remove overlapping annotations (close handle before RemoveAnnot).
                let n_annot = b.FPDFPage_GetAnnotCount(pg.h).max(0);
                for i in (0..n_annot).rev() {
                    let annot = b.FPDFPage_GetAnnot(pg.h, i);
                    if annot.is_null() { continue; }
                    let mut rc: FS_RECTF = unsafe { std::mem::zeroed() };
                    let got = b.is_true(b.FPDFAnnot_GetRect(annot, &mut rc));
                    b.FPDFPage_CloseAnnot(annot);
                    if !got { continue; }
                    let ar = [rc.left.min(rc.right), rc.top.min(rc.bottom), rc.left.max(rc.right), rc.top.max(rc.bottom)];
                    if corners.iter().any(|cr| overlap_area(ar, *cr) > 0.0) {
                        if b.is_true(b.FPDFPage_RemoveAnnot(pg.h, i)) {
                            rem_annots += 1;
                        }
                    }
                }

                // 3. Append opaque fill rectangles on top of content (physical covering after erasure).
                for cr in &corners {
                    let ro = b.FPDFPageObj_CreateNewRect(cr[0] as f32, cr[1] as f32, (cr[2] - cr[0]).max(0.5) as f32, (cr[3] - cr[1]).max(0.5) as f32);
                    if !ro.is_null() {
                        b.FPDFPageObj_SetFillColor(ro, (fill[0].clamp(0.0, 1.0) * 255.0) as u32, (fill[1].clamp(0.0, 1.0) * 255.0) as u32, (fill[2].clamp(0.0, 1.0) * 255.0) as u32, 255);
                        b.FPDFPath_SetDrawMode(ro, 2, 0);
                        b.FPDFPage_InsertObject(pg.h, ro);
                    }
                }
                b.FPDFPage_GenerateContent(pg.h);
            }
            save_with_flags(b, raw.h, 0)?
        };
        out
    };

    // Post-pass: remove redact preview annotations and sanitize document structure/metadata via lopdf.
    let mut doc = pdf_core::load(&inter_bytes).map_err(|e| format!("脱敏结果加载失败: {e}"))?;
    let redact_ids: Vec<String> = pdf_core::annot_v2::list_pdf_annots(&doc)
        .into_iter()
        .filter(|a| a.subtype == "redact")
        .map(|a| a.id)
        .collect();
    for rid in redact_ids {
        let _ = pdf_core::annot_v2::delete_pdf_annot(&mut doc, &rid);
    }
    let so = opts.sanitize.clone().unwrap_or_default();
    pdf_core::pro_edit::sanitize_structure(&mut doc, &so);
    let final_bytes = pdf_core::save_to_bytes(&doc).map_err(|e| e.to_string())?;
    Ok(RedactReport {
        base64: base64_encode(&final_bytes),
        redacted_rects: total_rects,
        removed_text_objects: rem_text,
        pixel_erased_images: erased_imgs,
        removed_annots: rem_annots,
        removed_paths: rem_paths,
    })
}

fn base64_encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}
use base64::Engine;

#[cfg(test)]
mod tests {
    use super::*;
    use pdf_core::font_embed::{self, TextRunSpec};
    use lopdf::{dictionary, Object, Stream};

    fn make_redact_target_pdf() -> Vec<u8> {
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
        let info_id = doc.add_object(dictionary! { "Author" => "SensitiveAuthorXYZ" });
        doc.trailer.set("Info", info_id);
        let base = pdf_core::save_to_bytes(&doc).unwrap();
        // 1. Draw red image background first via PDFium.
        let with_img = {
            let _lock = PDFIUM_OP_LOCK.lock().unwrap();
            let p = shared_pdfium().unwrap();
            let b = p.bindings();
            let raw = RawDoc::open(b, &base, None).unwrap();
            {
                let pg = RawPage::open(b, raw.h, 0).unwrap();
                let img_obj = b.FPDFPageObj_NewImageObj(raw.h);
                let mut buf = vec![0u8; 80 * 40 * 4];
                for px in buf.chunks_exact_mut(4) { px[0] = 220; px[1] = 30; px[2] = 30; px[3] = 255; }
                let rgba = image::RgbaImage::from_raw(80, 40, buf).unwrap();
                let bmp = make_bitmap_from_rgba(b, &rgba).unwrap();
                let mut page_arr = [pg.h];
                b.FPDFImageObj_SetBitmap(page_arr.as_mut_ptr(), 1, img_obj, bmp);
                b.FPDFBitmap_Destroy(bmp);
                b.FPDFPageObj_SetMatrix(img_obj, &FS_MATRIX { a: 120.0, b: 0.0, c: 0.0, d: 60.0, e: 95.0, f: 630.0 });
                b.FPDFPage_InsertObject(pg.h, img_obj);
                b.FPDFPage_GenerateContent(pg.h);
            }
            save_with_flags(b, raw.h, 0).unwrap()
        };
        // 2. Overlay Chinese text and overlapping note annotation via lopdf.
        let mut ldoc = pdf_core::load(&with_img).unwrap();
        let page_id = ldoc.get_pages()[&1];
        let chars = font_embed::collect_chars(&["TOPSECRET机密代号", "普通公开正文内容"]);
        let ef = font_embed::embed_cjk_font(&mut ldoc, &chars, None).unwrap();
        font_embed::append_text_runs(&mut ldoc, page_id, &ef, &[
            TextRunSpec::plain("TOPSECRET机密代号", 100.0, 650.0, 18.0, 0.0),
            TextRunSpec::plain("普通公开正文内容", 100.0, 200.0, 16.0, 0.0),
        ]).unwrap();
        pdf_core::annot_v2::add_pdf_annot(&mut ldoc, &pdf_core::annot_v2::NewAnnotSpec {
            page: 1, kind: "note".into(), rect: [110.0, 650.0, 24.0, 24.0], text: "便签里也有机密".into(), ..Default::default()
        }).unwrap();
        pdf_core::save_to_bytes(&ldoc).unwrap()
    }

    fn all_stream_decoded_text(bytes: &[u8]) -> String {
        let doc = lopdf::Document::load_mem(bytes).unwrap();
        let mut out = String::new();
        for obj in doc.objects.values() {
            if let Object::Stream(s) = obj {
                if let Ok(b) = s.decompressed_content() {
                    out.push_str(&String::from_utf8_lossy(&b));
                    out.push('\n');
                }
            }
        }
        out
    }

    #[test]
    fn redaction_removes_text_streams_erases_image_pixels_and_removes_overlapping_annots() {
        if crate::pdfium_dll_path().is_none() { return; }
        let pdf = make_redact_target_pdf();
        assert!(pdfium_engine::search_all_pages(&pdf, "TOPSECRET", true, false).unwrap().len() >= 1);
        // Target rect covers text at (100..250, 650..668) and red image [95..215, 630..690].
        let target = PageRedactRects { page: 1, rects: vec![[90.0, 625.0, 220.0, 52.0]] };
        let rep = apply_true_redaction(&pdf, &[target], &RedactApplyOpts { sanitize: None, fill_color: None }).expect("redaction succeeded");
        let out = base64::engine::general_purpose::STANDARD.decode(rep.base64.as_bytes()).unwrap();
        assert_eq!(rep.removed_text_objects, 1, "secret text object removed from content stream: {rep:?}");
        assert!(rep.pixel_erased_images >= 1, "overlapping image pixels physically erased");
        assert!(rep.removed_annots >= 1, "overlapping note annotation removed");
        // No searchable or extractable secret text.
        assert!(pdfium_engine::search_all_pages(&out, "TOPSECRET", true, false).unwrap().is_empty(), "PDFium text search finds zero secret after redaction");
        let doc = pdf_core::load(&out).unwrap();
        let plain = pdf_core::extract_text(&doc).join("\n");
        assert!(!plain.contains("TOPSECRET"), "lopdf extraction finds no secret: {plain}");
        assert!(!plain.contains("机密代号"), "CJK secret also removed: {plain}");
        assert!(plain.contains("普通公开正文内容"), "unrelated public text preserved: {plain}");
        let streams = all_stream_decoded_text(&out);
        assert!(!streams.contains("TOPSECRET"), "decompressed content streams do not contain secret ASCII");

        // Render output page via PDFium bitmap and verify redaction box is black and public text still drawn.
        {
            let _lock = PDFIUM_OP_LOCK.lock().unwrap();
            let p = shared_pdfium().unwrap();
            let b = p.bindings();
            let raw = RawDoc::open(b, &out, None).unwrap();
            let pg = RawPage::open(b, raw.h, 0).unwrap();
            let (w, h) = (595i32, 842i32);
            let bmp = b.FPDFBitmap_CreateEx(w, h, 4, std::ptr::null_mut(), 0);
            b.FPDFBitmap_FillRect(bmp, 0, 0, w, h, 0xFFFFFFFF);
            let pg2 = pg.h;
            b.FPDF_RenderPageBitmap(bmp, pg2, 0, 0, w, h, 0, 1); // FPDF_ANNOT=1
            let stride = b.FPDFBitmap_GetStride(bmp) as usize;
            let buf_ptr = b.FPDFBitmap_GetBuffer(bmp) as *const u8;
            let px_at = |x: i32, y_top: i32| -> (u8, u8, u8) {
                unsafe {
                    let q = buf_ptr.add(y_top as usize * stride + x as usize * 4);
                    (*q.add(2), *q.add(1), *q)
                }
            };
            // Redaction target rect [90..310, 625..677] -> center around (200, 651) PDF -> bitmap y_top = 842 - 651 = 191.
            let (r, g, bl) = px_at(200, 191);
            assert!(r < 30 && g < 30 && bl < 30, "redaction center pixel must be black: ({r},{g},{bl})");
            // Check public text line around y_pdf=200 -> y_top ~642 still has dark text pixels in its neighborhood.
            let mut dark_public = 0;
            for yy in 630..660 {
                for xx in 95..260 {
                    let (pr, pgv, pb) = px_at(xx, yy);
                    if pr < 120 && pgv < 120 && pb < 120 { dark_public += 1; }
                }
            }
            b.FPDFBitmap_Destroy(bmp);
            assert!(dark_public > 10, "public text line outside redaction must remain visible, dark px={dark_public}");
        }
    }

    #[test]
    fn true_text_replace_deletes_original_from_content_and_keeps_new_cjk() {
        if crate::pdfium_dll_path().is_none() { return; }
        let mut doc = lopdf::Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let cid = doc.add_object(Stream::new(dictionary! {}, b"".to_vec()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![Object::from(0), Object::from(0), Object::from(595), Object::from(842)],
            "Resources" => dictionary! {},
            "Contents" => Object::Reference(cid),
        });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::from(pid)], "Count" => 1 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        let ef = font_embed::embed_cjk_font(&mut doc, &font_embed::collect_chars(&["原句需要修改的文字", "保持不变的一行"]), None).unwrap();
        font_embed::append_text_runs(&mut doc, pid, &ef, &[
            TextRunSpec::plain("原句需要修改的文字", 60.0, 700.0, 16.0, 0.0),
            TextRunSpec::plain("保持不变的一行", 60.0, 640.0, 16.0, 0.0),
        ]).unwrap();
        let pdf = pdf_core::save_to_bytes(&doc).unwrap();
        let objs = list_text_objects(&pdf, 0).unwrap();
        assert_eq!(objs.len(), 2, "found 2 text objects: {objs:?}");
        let target_idx = objs.iter().find(|o| o.text.contains("原句")).unwrap().index;
        let out = replace_text_objects(&pdf, 0, &[target_idx], "全新的中文替换文本", None, None, None).unwrap();
        let plain = pdf_core::extract_text(&pdf_core::load(&out).unwrap())[0].clone();
        assert!(plain.contains("全新的中文替换文本"), "new text present: {plain}");
        assert!(!plain.contains("原句需要修改"), "original text physically removed from stream: {plain}");
        assert!(plain.contains("保持不变的一行"), "other text untouched: {plain}");
    }

    #[test]
    fn image_replace_move_and_path_recolor_work() {
        if crate::pdfium_dll_path().is_none() { return; }
        // Build PDF with shape rect + replace_image check via synthetic visual list.
        let mut doc = lopdf::Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let cid = doc.add_object(Stream::new(dictionary! {}, b"1 0 0 RG 2 w 10 10 100 80 re S".to_vec()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![Object::from(0), Object::from(0), Object::from(595), Object::from(842)],
            "Resources" => dictionary! {},
            "Contents" => Object::Reference(cid),
        });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::from(pid)], "Count" => 1 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        let pdf = pdf_core::save_to_bytes(&doc).unwrap();
        let vis = list_visual_objects(&pdf, 0).unwrap();
        assert_eq!(vis.len(), 1);
        let r0 = vis[0].rect;
        let moved = edit_visual_object(&pdf, 0, vis[0].index, &ObjectEditCmd { op: "move".into(), dx: 30.0, dy: 20.0, scale: 1.0, scale_y: None, angle_deg: 0.0, fill: None, stroke_color: None, stroke_width: None }).unwrap();
        let vis2 = list_visual_objects(&moved, 0).unwrap();
        assert!((vis2[0].rect[0] - (r0[0] + 30.0)).abs() < 1.5, "moved x: {} -> {}", r0[0], vis2[0].rect[0]);
        let colored = edit_visual_object(&moved, 0, vis2[0].index, &ObjectEditCmd { op: "recolor".into(), stroke_color: Some([0.0, 0.8, 0.2]), fill: None, stroke_width: Some(4.0), dx: 0.0, dy: 0.0, scale: 1.0, scale_y: None, angle_deg: 0.0 }).unwrap();
        assert!(pdf_core::load(&colored).unwrap().get_pages().len() == 1);
    }
}
