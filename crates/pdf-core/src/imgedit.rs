//! True image content editing: locate image do-placements (CTM of `/Name Do`),
//! replace an image's XObject, or move it by adjusting its `cm` transform.

use crate::{PdfError, Result};
use lopdf::content::Content;
use lopdf::{dictionary, Document, Object};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct ImagePlacement {
    pub index: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub name: String,
}

struct ImgMeta {
    cm_op: usize,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    name: String,
}

fn num(o: &Object) -> f32 {
    o.as_float().or_else(|_| o.as_i64().map(|i| i as f32)).unwrap_or(0.0)
}

fn scan(doc: &Document, page_id: lopdf::ObjectId) -> Result<(Vec<ImgMeta>, Content)> {
    let bytes = doc.get_page_content(page_id);
    let content = Content::decode(&bytes).unwrap_or(Content { operations: vec![] });
    let mut m = [1.0f32, 0.0, 0.0, 1.0, 0.0, 0.0];
    let mut stack: Vec<[f32; 6]> = Vec::new();
    let mut last_cm = 0usize;
    let mut out = Vec::new();
    for (i, op) in content.operations.iter().enumerate() {
        match op.operator.as_str() {
            "q" => stack.push(m),
            "Q" => {
                if let Some(prev) = stack.pop() {
                    m = prev;
                }
            }
            "cm" if op.operands.len() >= 6 => {
                m = [
                    num(&op.operands[0]),
                    num(&op.operands[1]),
                    num(&op.operands[2]),
                    num(&op.operands[3]),
                    num(&op.operands[4]),
                    num(&op.operands[5]),
                ];
                last_cm = i;
            }
            "Do" => {
                if let Some(Object::Name(nm)) = op.operands.first() {
                    out.push(ImgMeta {
                        cm_op: last_cm,
                        x: m[4],
                        y: m[5],
                        w: m[0].abs(),
                        h: m[3].abs(),
                        name: String::from_utf8_lossy(nm).to_string(),
                    });
                }
            }
            _ => {}
        }
    }
    Ok((out, content))
}

/// List image placements on a page.
pub fn analyze_images(doc: &Document, page: u32) -> Result<Vec<ImagePlacement>> {
    let id = doc.get_pages().get(&page).copied().ok_or_else(|| PdfError::msg(format!("page {page} not found")))?;
    let (imgs, _c) = scan(doc, id)?;
    Ok(imgs
        .into_iter()
        .enumerate()
        .map(|(idx, r)| ImagePlacement { index: idx, x: r.x, y: r.y, w: r.w, h: r.h, name: r.name })
        .collect())
}

fn page_resources_xobject(doc: &mut Document, page_id: lopdf::ObjectId) -> Option<lopdf::Dictionary> {
    let mut current = page_id;
    let mut depth = 0;
    let mut res: Option<lopdf::Dictionary> = None;
    while depth < 32 {
        if let Ok(Object::Dictionary(dict)) = doc.get_object(current) {
            if let Ok(r) = dict.get(b"Resources") {
                match r {
                    Object::Dictionary(d) => {
                        res = Some(d.clone());
                        break;
                    }
                    Object::Reference(rr) => {
                        if let Ok(Object::Dictionary(d)) = doc.get_object(*rr) {
                            res = Some(d.clone());
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if let Ok(parent) = dict.get(b"Parent") {
                if let Ok(pid) = parent.as_reference() {
                    current = pid;
                    depth += 1;
                    continue;
                }
            }
        }
        break;
    }
    res
}

/// Replace the image resource named by placement `index` with new image bytes
/// (placement unchanged).
pub fn replace_image(doc: &mut Document, page: u32, index: usize, image_bytes: Vec<u8>) -> Result<()> {
    let id = doc.get_pages().get(&page).copied().ok_or_else(|| PdfError::msg(format!("page {page} not found")))?;
    let (imgs, _c) = scan(doc, id)?;
    let name = imgs.get(index).ok_or_else(|| PdfError::msg("image index out of range"))?.name.clone();
    let stream = lopdf::xobject::image_from(image_bytes)?;
    let new_id = doc.add_object(stream);
    let mut res = page_resources_xobject(doc, id).unwrap_or_default();
    let mut xo = match res.get(b"XObject") {
        Ok(Object::Dictionary(d)) => d.clone(),
        _ => lopdf::Dictionary::new(),
    };
    xo.set(name.as_str(), Object::Reference(new_id));
    res.set("XObject", Object::Dictionary(xo));
    if let Ok(Object::Dictionary(p)) = doc.get_object_mut(id) {
        p.set("Resources", Object::Dictionary(res));
    }
    Ok(())
}

/// Move the image at `index` by (dx, dy) points (adjusts its `cm`).
pub fn move_image(doc: &mut Document, page: u32, index: usize, dx: f32, dy: f32) -> Result<()> {
    let id = doc.get_pages().get(&page).copied().ok_or_else(|| PdfError::msg(format!("page {page} not found")))?;
    let (imgs, mut content) = scan(doc, id)?;
    let meta = imgs.get(index).ok_or_else(|| PdfError::msg("image index out of range"))?;
    let cm_op = meta.cm_op;
    if let Some(op) = content.operations.get_mut(cm_op) {
        if op.operator == "cm" && op.operands.len() >= 6 {
            let e = num(&op.operands[4]) + dx;
            let f = num(&op.operands[5]) + dy;
            op.operands[4] = Object::Real(e as f64);
            op.operands[5] = Object::Real(f as f64);
        }
    }
    let newbytes = content.encode()?;
    let sid = doc.add_object(lopdf::Stream::new(dictionary! {}, newbytes));
    if let Ok(Object::Dictionary(d)) = doc.get_object_mut(id) {
        d.set("Contents", Object::Reference(sid));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn png(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
        let mut img = image::RgbImage::new(w, h);
        for p in img.pixels_mut() {
            *p = image::Rgb(rgb);
        }
        let mut buf = Vec::new();
        image::DynamicImage::ImageRgb8(img).write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Png).unwrap();
        buf
    }

    fn build(img_bytes: Vec<u8>) -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let img_stream = lopdf::xobject::image_from(img_bytes).unwrap();
        let img_id = doc.add_object(img_stream);
        let content = b"q 100 0 0 80 50 60 cm /Im0 Do Q".to_vec();
        let cid = doc.add_object(lopdf::Stream::new(dictionary! {}, content));
        let pid = doc.add_object(dictionary! {
            "Type"=>"Page","Parent"=>Object::Reference(pages_id),
            "MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],
            "Resources"=>dictionary!{"XObject"=>dictionary!{"Im0"=>Object::Reference(img_id)}},
            "Contents"=>Object::Reference(cid),
        });
        let pages = dictionary! {"Type"=>"Pages","Kids"=>vec![Object::Reference(pid)],"Count"=>1};
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let cat = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>Object::Reference(pages_id)});
        doc.trailer.set("Root", Object::Reference(cat));
        doc
    }

    #[test]
    fn analyze_and_move_image() {
        let mut doc = build(png(4, 4, [200, 30, 30]));
        let imgs = analyze_images(&doc, 1).unwrap();
        assert_eq!(imgs.len(), 1);
        assert_eq!(imgs[0].name, "Im0");
        assert!((imgs[0].x - 50.0).abs() < 0.5 && (imgs[0].y - 60.0).abs() < 0.5);
        assert!((imgs[0].w - 100.0).abs() < 0.5 && (imgs[0].h - 80.0).abs() < 0.5);

        move_image(&mut doc, 1, 0, 10.0, 20.0).unwrap();
        let d = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        let imgs2 = analyze_images(&d, 1).unwrap();
        assert!(
            (imgs2[0].x - 60.0).abs() < 0.6 && (imgs2[0].y - 80.0).abs() < 0.6,
            "expected moved to (60,80), got ({}, {})",
            imgs2[0].x,
            imgs2[0].y
        );
    }

    #[test]
    fn replace_image_keeps_name() {
        let mut doc = build(png(4, 4, [10, 10, 200]));
        replace_image(&mut doc, 1, 0, png(8, 8, [0, 180, 0])).unwrap();
        let d = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        let id = *d.get_pages().get(&1).unwrap();
        let res = d.get_object(id).unwrap().as_dict().unwrap().get(b"Resources").unwrap().as_dict().unwrap();
        let xo = res.get(b"XObject").unwrap().as_dict().unwrap();
        assert!(xo.get(b"Im0").is_ok());
    }
}
