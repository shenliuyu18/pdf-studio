//! Visual PDF comparison: PDFium page rendering to RGBA, pixel diff overlay (red = A-only, blue = B-only),
//! and diff image export into a multi-page Chinese-annotated PDF.

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use lopdf::{dictionary, Document, Object, Stream};
use pdfium_render::prelude::*;
use serde::Serialize;
use std::io::Cursor;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VisualPageDiff {
    pub page: u32,
    pub width: u32,
    pub height: u32,
    pub changed_ratio: f64,
    pub page_count_a: usize,
    pub page_count_b: usize,
    pub diff_png: String,
    pub png_a: String,
    pub png_b: String,
}

pub fn compute_pixel_diff(a: &RgbaImage, b: &RgbaImage) -> (RgbaImage, f64) {
    let (w, h) = a.dimensions();
    let b_aligned = if b.dimensions() != (w, h) {
        image::imageops::resize(b, w, h, image::imageops::FilterType::Triangle)
    } else {
        b.clone()
    };
    let mut out = RgbaImage::new(w, h);
    let mut changed = 0u64;
    for y in 0..h {
        for x in 0..w {
            let pa = a.get_pixel(x, y).0;
            let pb = b_aligned.get_pixel(x, y).0;
            let la = 0.299 * pa[0] as f32 + 0.587 * pa[1] as f32 + 0.114 * pa[2] as f32;
            let lb = 0.299 * pb[0] as f32 + 0.587 * pb[1] as f32 + 0.114 * pb[2] as f32;
            if (la - lb).abs() > 22.0 {
                changed += 1;
                let ink_a = (255.0 - la) / 255.0;
                let ink_b = (255.0 - lb) / 255.0;
                let col = if ink_a > ink_b + 0.12 { Rgba([232, 42, 42, 255]) }
                    else if ink_b > ink_a + 0.12 { Rgba([26, 96, 232, 255]) }
                    else { Rgba([196, 50, 190, 255]) };
                out.put_pixel(x, y, col);
            } else {
                let g = (lb * 0.32 + 255.0 * 0.68) as u8;
                out.put_pixel(x, y, Rgba([g, g, g, 255]));
            }
        }
    }
    let total = (w as u64 * h as u64).max(1);
    (out, changed as f64 / total as f64)
}

fn encode_png_bytes(img: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut cur = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(img.clone())
        .write_to(&mut cur, ImageFormat::Png)
        .map_err(|e| format!("PNG 编码失败: {e}"))?;
    Ok(cur.into_inner())
}

pub struct PageDiffRaw {
    pub page: u32,
    pub width: u32,
    pub height: u32,
    pub changed_ratio: f64,
    pub page_count_a: usize,
    pub page_count_b: usize,
    pub diff_img: RgbaImage,
    pub img_a: RgbaImage,
    pub img_b: RgbaImage,
}

fn render_one_page_rgba(
    b: &'static dyn PdfiumLibraryBindings,
    doc_handle: pdfium_render::prelude::FPDF_DOCUMENT,
    page_index0: usize,
    target_w: i32,
) -> Result<RgbaImage, String> {
    use crate::pdfium_engine::RawPage;
    // Caller holds PDFIUM_OP_LOCK.
    let pg = RawPage::open(b, doc_handle, page_index0 as i32)?;
    let pw = b.FPDF_GetPageWidthF(pg.h).max(1.0);
    let ph = b.FPDF_GetPageHeightF(pg.h).max(1.0);
    let scale = target_w as f32 / pw;
    let w = target_w.max(64);
    let h = (ph * scale).round().max(64.0) as i32;
    let bmp = b.FPDFBitmap_CreateEx(w, h, 4, std::ptr::null_mut(), 0);
    if bmp.is_null() { return Err("创建对比位图失败".into()); }
    b.FPDFBitmap_FillRect(bmp, 0, 0, w, h, 0xFFFFFFFF);
    b.FPDF_RenderPageBitmap(bmp, pg.h, 0, 0, w, h, 0, 1); // 1 = FPDF_ANNOT
    let stride = b.FPDFBitmap_GetStride(bmp) as usize;
    let ptr = b.FPDFBitmap_GetBuffer(bmp) as *const u8;
    let mut img = RgbaImage::new(w as u32, h as u32);
    if !ptr.is_null() {
        for y in 0..h as usize {
            unsafe {
                let row = ptr.add(y * stride);
                for x in 0..w as usize {
                    let p = row.add(x * 4);
                    img.put_pixel(x as u32, y as u32, Rgba([*p.add(2), *p.add(1), *p, 255]));
                }
            }
        }
    }
    b.FPDFBitmap_Destroy(bmp);
    Ok(img)
}

fn render_pair_raw(bytes_a: &[u8], bytes_b: &[u8], page_1based: u32, target_w: i32) -> Result<PageDiffRaw, String> {
    use crate::pdfium_engine::{shared_pdfium, RawDoc, PDFIUM_OP_LOCK};
    let _lock = PDFIUM_OP_LOCK.lock().unwrap();
    let pdf = shared_pdfium().map_err(|e| e.to_string())?;
    let b = pdf.bindings();
    let da = RawDoc::open(b, bytes_a, None).map_err(|e| format!("PDFium 打开原文档 A 失败: {e}"))?;
    let db = RawDoc::open(b, bytes_b, None).map_err(|e| format!("PDFium 打开对比文档 B 失败: {e}"))?;
    let ca = b.FPDF_GetPageCount(da.h).max(0) as usize;
    let cb = b.FPDF_GetPageCount(db.h).max(0) as usize;
    if page_1based == 0 { return Err("页码必须从 1 开始".into()); }
    let max_pages = ca.max(cb).max(1);
    if page_1based as usize > max_pages {
        return Err(format!("页码 {} 超出对比范围（共 {} 页）", page_1based, max_pages));
    }
    // Pick target width from whichever doc has this page.
    let tw = target_w.max(200).min(2400);
    let white_for = |pw: f32, ph: f32| -> RgbaImage {
        let sc = tw as f32 / pw.max(1.0);
        RgbaImage::from_pixel(tw as u32, (ph * sc).round().max(64.0) as u32, Rgba([255, 255, 255, 255]))
    };
    let img_a = if (page_1based as usize) <= ca {
        render_one_page_rgba(b, da.h, (page_1based - 1) as usize, tw)?
    } else {
        let pgw = 595.0; let pgh = 842.0;
        white_for(pgw, pgh)
    };
    let img_b = if (page_1based as usize) <= cb {
        render_one_page_rgba(b, db.h, (page_1based - 1) as usize, tw)?
    } else {
        white_for(595.0, 842.0)
    };
    let (diff_img, ratio) = compute_pixel_diff(&img_a, &img_b);
    Ok(PageDiffRaw {
        page: page_1based, width: diff_img.width(), height: diff_img.height(), changed_ratio: ratio,
        page_count_a: ca, page_count_b: cb, diff_img, img_a, img_b,
    })
}

pub fn compute_visual_page(bytes_a: &[u8], bytes_b: &[u8], page_1based: u32) -> Result<VisualPageDiff, String> {
    let raw = render_pair_raw(bytes_a, bytes_b, page_1based, 900)?;
    let diff_png = B64.encode(encode_png_bytes(&raw.diff_img)?);
    let png_a = B64.encode(encode_png_bytes(&raw.img_a)?);
    let png_b = B64.encode(encode_png_bytes(&raw.img_b)?);
    Ok(VisualPageDiff {
        page: raw.page, width: raw.width, height: raw.height, changed_ratio: raw.changed_ratio,
        page_count_a: raw.page_count_a, page_count_b: raw.page_count_b, diff_png, png_a, png_b,
    })
}

pub fn build_visual_diff_pdf(pages: &[PageDiffRaw], title_a: &str, title_b: &str) -> Result<Vec<u8>, String> {
    use pdf_core::font_embed::{self, TextRunSpec};
    let mut doc = Document::with_version("1.7");
    let mut sample: String = (32u8..=126u8).map(|b| b as char).collect();
    sample.push_str(&format!("视觉差异对比报告 原文档 对比文档 第 页 像素差异率 红色为原文档独有内容删除或旧版内容 蓝色为对比文档新增内容 图例：红色 = 原文档独有（删除或旧版内容）   蓝色 = 对比文档独有（新增内容）{} {} 0123456789.%：·", title_a, title_b));
    for p in pages { sample.push_str(&format!("{}", p.page)); }
    let ef = font_embed::embed_cjk_font(&mut doc, &font_embed::collect_chars(&[sample.as_str()]), None).map_err(|e| e.to_string())?;
    let pages_id = doc.new_object_id();
    let mut kids = Vec::new();
    for p in pages {
        let png = encode_png_bytes(&p.diff_img)?;
        let st = lopdf::xobject::image_from(png).map_err(|e| format!("嵌入差异图失败: {e}"))?;
        let xid = doc.add_object(Object::Stream(st));
        // Fit into A4 landscape content box: x=28, top=545..562 header, image area 786 x 500
        let (iw, ih) = (p.width as f32, p.height as f32);
        let sc = (786.0f32 / iw).min(495.0f32 / ih);
        let dw = iw * sc;
        let dh = ih * sc;
        let dx = (842.0 - dw) / 2.0;
        let dy = 34.0 + (495.0 - dh) / 2.0;
        let hdr1 = format!("视觉差异对比：第 {} 页  像素差异率 {:.3}%", p.page, p.changed_ratio * 100.0);
        let hdr2 = "图例：红色 = 原文档独有（删除或旧版内容）   蓝色 = 对比文档独有（新增内容）";
        let mut ops = String::new();
        ops.push_str(&String::from_utf8_lossy(&font_embed::build_text_ops("F0", &ef, &[
            TextRunSpec::plain(&hdr1, 28.0, 568.0, 13.0, 0.1),
            TextRunSpec::plain(hdr2, 28.0, 550.0, 9.5, 0.35),
        ])));
        ops.push_str(&format!("q {:.2} 0 0 {:.2} {:.2} {:.2} cm /ImDiff Do Q\n", dw, dh, dx, dy));
        let cid = doc.add_object(Stream::new(dictionary! {}, ops.into_bytes()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![Object::from(0), Object::from(0), Object::from(842), Object::from(595)],
            "Resources" => dictionary! {
                "Font" => dictionary! { "F0" => Object::Reference(ef.font_ref) },
                "XObject" => dictionary! { "ImDiff" => Object::Reference(xid) },
            },
            "Contents" => Object::Reference(cid),
        });
        kids.push(Object::from(pid));
    }
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! {
        "Type" => "Pages", "Kids" => kids, "Count" => pages.len() as i64,
    }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", cat);
    pdf_core::save_to_bytes(&doc).map_err(|e| e.to_string())
}

pub fn export_visual_diff_pdf(bytes_a: &[u8], bytes_b: &[u8], title_a: &str, title_b: &str, max_pages: u32) -> Result<(Vec<u8>, usize), String> {
    // Get page counts via lopdf quickly so we know loop count without opening PDFium repeatedly.
    let da = pdf_core::load(bytes_a).map_err(|e| e.to_string())?;
    let db = pdf_core::load(bytes_b).map_err(|e| e.to_string())?;
    let n = (da.get_pages().len().max(db.get_pages().len())).min(max_pages.max(1).min(120) as usize);
    let mut raw_pages: Vec<PageDiffRaw> = Vec::new();
    for p in 1..=n {
        raw_pages.push(render_pair_raw(bytes_a, bytes_b, p as u32, 1000)?);
    }
    let pdf = build_visual_diff_pdf(&raw_pages, title_a, title_b)?;
    Ok((pdf, raw_pages.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_diff_marks_red_for_removed_and_blue_for_added_ink() {
        let mut a = RgbaImage::from_pixel(40, 40, Rgba([255, 255, 255, 255]));
        let mut b = a.clone();
        // 10x10 black square in A at x=2..12 (removed -> red), and in B at x=26..36 (added -> blue)
        for y in 10..20 {
            for x in 2..12 { a.put_pixel(x, y, Rgba([0, 0, 0, 255])); }
            for x in 26..36 { b.put_pixel(x, y, Rgba([0, 0, 0, 255])); }
        }
        let (diff, ratio) = compute_pixel_diff(&a, &b);
        assert!(ratio > 0.1 && ratio < 0.3, "ratio {ratio}");
        let px_red = diff.get_pixel(5, 15).0;
        let px_blue = diff.get_pixel(30, 15).0;
        assert!(px_red[0] > 200 && px_red[2] < 80, "removed ink marked red: {px_red:?}");
        assert!(px_blue[2] > 200 && px_blue[0] < 80, "added ink marked blue: {px_blue:?}");
    }

    #[test]
    fn pixel_diff_blank_documents_have_near_zero_ratio() {
        let a = RgbaImage::from_pixel(50, 50, Rgba([255, 255, 255, 255]));
        let b = a.clone();
        let (_, ratio) = compute_pixel_diff(&a, &b);
        assert_eq!(ratio, 0.0);
    }
}
