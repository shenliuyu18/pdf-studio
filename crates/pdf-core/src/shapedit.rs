//! Vector / table object editing.
//!
//! Scans a page's path-construction/content operators to find painted shapes
//! (the building blocks of tables, rules, boxes, lines) and supports deleting,
//! recoloring and translating them in place.

use crate::{PdfError, Result};
use lopdf::content::{Content, Operation};
use lopdf::{dictionary, Document, Object};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Shape {
    pub index: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// "stroke" | "fill" | "both"
    pub kind: String,
}

struct ShapeMeta {
    start: usize,
    end: usize,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    fill: bool,
    stroke: bool,
}

fn num(o: &Object) -> f32 {
    o.as_float().or_else(|_| o.as_i64().map(|i| i as f32)).unwrap_or(0.0)
}

fn scan(doc: &Document, page_id: lopdf::ObjectId) -> Result<(Vec<ShapeMeta>, Content)> {
    let bytes = doc.get_page_content(page_id);
    let content = Content::decode(&bytes).unwrap_or(Content { operations: vec![] });
    let mut pts: Vec<(f32, f32)> = Vec::new();
    let mut start: Option<usize> = None;
    let mut out: Vec<ShapeMeta> = Vec::new();

    let mut push = |pts: &mut Vec<(f32, f32)>, x: f32, y: f32, i: usize, start: &mut Option<usize>| {
        if start.is_none() {
            *start = Some(i);
        }
        pts.push((x, y));
    };

    let finalize = |pts: &Vec<(f32, f32)>, start: Option<usize>, end: usize, fill: bool, stroke: bool, out: &mut Vec<ShapeMeta>| {
        if pts.is_empty() {
            return;
        }
        let (mut mnx, mut mny, mut mxx, mut mxy) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for (x, y) in pts {
            mnx = mnx.min(*x);
            mny = mny.min(*y);
            mxx = mxx.max(*x);
            mxy = mxy.max(*y);
        }
        out.push(ShapeMeta { start: start.unwrap_or(end), end, x: mnx, y: mny, w: mxx - mnx, h: mxy - mny, fill, stroke });
    };

    for (i, op) in content.operations.iter().enumerate() {
        let ops = &op.operands;
        match op.operator.as_str() {
            "m" | "l" if ops.len() >= 2 => push(&mut pts, num(&ops[0]), num(&ops[1]), i, &mut start),
            "c" if ops.len() >= 6 => {
                push(&mut pts, num(&ops[0]), num(&ops[1]), i, &mut start);
                push(&mut pts, num(&ops[4]), num(&ops[5]), i, &mut start);
            }
            "v" | "y" if ops.len() >= 4 => {
                push(&mut pts, num(&ops[0]), num(&ops[1]), i, &mut start);
                push(&mut pts, num(&ops[2]), num(&ops[3]), i, &mut start);
            }
            "re" if ops.len() >= 4 => {
                let x = num(&ops[0]);
                let y = num(&ops[1]);
                let w = num(&ops[2]);
                let h = num(&ops[3]);
                push(&mut pts, x, y, i, &mut start);
                push(&mut pts, x + w, y + h, i, &mut start);
            }
            "S" | "s" => {
                finalize(&pts, start, i, false, true, &mut out);
                pts.clear();
                start = None;
            }
            "f" | "F" | "f*" => {
                finalize(&pts, start, i, true, false, &mut out);
                pts.clear();
                start = None;
            }
            "B" | "B*" | "b" | "b*" => {
                finalize(&pts, start, i, true, true, &mut out);
                pts.clear();
                start = None;
            }
            "n" => {
                pts.clear();
                start = None;
            }
            _ => {}
        }
    }
    Ok((out, content))
}

/// List painted vector shapes on a page.
pub fn analyze_shapes(doc: &Document, page: u32) -> Result<Vec<Shape>> {
    let id = doc.get_pages().get(&page).copied().ok_or_else(|| PdfError::msg(format!("page {page} not found")))?;
    let (shapes, _c) = scan(doc, id)?;
    Ok(shapes
        .into_iter()
        .enumerate()
        .map(|(idx, s)| Shape {
            index: idx,
            x: s.x,
            y: s.y,
            w: s.w,
            h: s.h,
            kind: if s.fill && s.stroke { "both".into() } else if s.fill { "fill".into() } else { "stroke".into() },
        })
        .collect())
}

fn replace_content(doc: &mut Document, page_id: lopdf::ObjectId, content: &Content) -> Result<()> {
    let newbytes = content.encode()?;
    let sid = doc.add_object(lopdf::Stream::new(dictionary! {}, newbytes));
    if let Ok(Object::Dictionary(d)) = doc.get_object_mut(page_id) {
        d.set("Contents", Object::Reference(sid));
    }
    Ok(())
}

/// Delete the shape at `index`.
pub fn delete_shape(doc: &mut Document, page: u32, index: usize) -> Result<()> {
    let id = doc.get_pages().get(&page).copied().ok_or_else(|| PdfError::msg(format!("page {page} not found")))?;
    let (shapes, mut content) = scan(doc, id)?;
    let m = shapes.get(index).ok_or_else(|| PdfError::msg("shape index out of range"))?;
    let (s, e) = (m.start, m.end);
    let mut ops: Vec<Operation> = Vec::new();
    for (i, op) in content.operations.into_iter().enumerate() {
        if i < s || i > e {
            ops.push(op);
        }
    }
    content.operations = ops;
    replace_content(doc, id, &content)
}

/// Recolor the shape at `index` (r,g,b in 0..1). Colors the fill and/or stroke.
pub fn recolor_shape(doc: &mut Document, page: u32, index: usize, r: f32, g: f32, b: f32) -> Result<()> {
    let id = doc.get_pages().get(&page).copied().ok_or_else(|| PdfError::msg(format!("page {page} not found")))?;
    let (shapes, mut content) = scan(doc, id)?;
    let m = shapes.get(index).ok_or_else(|| PdfError::msg("shape index out of range"))?;
    let at = m.start;
    let mut inserts: Vec<Operation> = Vec::new();
    if m.fill {
        inserts.push(Operation::new("rg", vec![Object::Real(r as f64), Object::Real(g as f64), Object::Real(b as f64)]));
    }
    if m.stroke {
        inserts.push(Operation::new("RG", vec![Object::Real(r as f64), Object::Real(g as f64), Object::Real(b as f64)]));
    }
    for (k, ins) in inserts.into_iter().enumerate() {
        content.operations.insert(at + k, ins);
    }
    replace_content(doc, id, &content)
}

/// Translate the shape at `index` by (dx, dy) points (adjusts coordinate ops).
pub fn move_shape(doc: &mut Document, page: u32, index: usize, dx: f32, dy: f32) -> Result<()> {
    let id = doc.get_pages().get(&page).copied().ok_or_else(|| PdfError::msg(format!("page {page} not found")))?;
    let (shapes, mut content) = scan(doc, id)?;
    let m = shapes.get(index).ok_or_else(|| PdfError::msg("shape index out of range"))?;
    let (s, e) = (m.start, m.end);
    for op in content.operations.iter_mut().take(e + 1).skip(s) {
        let is_re = op.operator == "re";
        let pairs = match op.operator.as_str() {
            "m" | "l" => 1,
            "c" => 3,
            "v" | "y" => 2,
            _ => 0,
        };
        if is_re {
            if op.operands.len() >= 2 {
                let x = num(&op.operands[0]) + dx;
                let y = num(&op.operands[1]) + dy;
                op.operands[0] = Object::Real(x as f64);
                op.operands[1] = Object::Real(y as f64);
            }
        } else {
            for p in 0..pairs {
                let xi = p * 2;
                let yi = p * 2 + 1;
                if op.operands.len() > yi {
                    let x = num(&op.operands[xi]) + dx;
                    let y = num(&op.operands[yi]) + dy;
                    op.operands[xi] = Object::Real(x as f64);
                    op.operands[yi] = Object::Real(y as f64);
                }
            }
        }
    }
    replace_content(doc, id, &content)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(content: &str) -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let cid = doc.add_object(lopdf::Stream::new(dictionary! {}, content.as_bytes().to_vec()));
        let pid = doc.add_object(dictionary! {
            "Type"=>"Page","Parent"=>Object::Reference(pages_id),
            "MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],
            "Resources"=>dictionary!{},"Contents"=>Object::Reference(cid),
        });
        let pages = dictionary! {"Type"=>"Pages","Kids"=>vec![Object::Reference(pid)],"Count"=>1};
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let cat = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>Object::Reference(pages_id)});
        doc.trailer.set("Root", Object::Reference(cat));
        doc
    }

    #[test]
    fn analyze_delete_recolor_move() {
        let mut doc = build("q 0 0 1 RG 2 w 10 10 m 100 100 l S Q q 1 0 0 rg 20 20 30 40 re f Q");
        let shapes = analyze_shapes(&doc, 1).unwrap();
        assert_eq!(shapes.len(), 2);
        // rect should have bbox (20,20,30,40)
        let rect = shapes.iter().find(|s| s.kind == "fill").unwrap();
        assert!((rect.x - 20.0).abs() < 0.5 && (rect.w - 30.0).abs() < 0.5);
        assert!((rect.h - 40.0).abs() < 0.5);

        // recolor the line to red, then delete the rectangle
        recolor_shape(&mut doc, 1, 0, 1.0, 0.0, 0.0).unwrap();
        let d1 = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        assert_eq!(analyze_shapes(&d1, 1).unwrap().len(), 2);

        // re-analyze after recolor (indices stable), delete the fill rect (index 1)
        let mut doc2 = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        delete_shape(&mut doc2, 1, 1).unwrap();
        let d2 = Document::load_mem(&crate::save_to_bytes(&doc2).unwrap()).unwrap();
        let shapes2 = analyze_shapes(&d2, 1).unwrap();
        assert_eq!(shapes2.len(), 1, "rectangle should be deleted");
    }

    #[test]
    fn move_shape_shifts_bbox() {
        let mut doc = build("q 0 0 0 RG 1 w 100 100 40 20 re S Q");
        let s = analyze_shapes(&doc, 1).unwrap();
        assert!((s[0].x - 100.0).abs() < 0.5);
        move_shape(&mut doc, 1, 0, 15.0, 25.0).unwrap();
        let d = Document::load_mem(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        let s2 = analyze_shapes(&d, 1).unwrap();
        assert!((s2[0].x - 115.0).abs() < 0.5 && (s2[0].y - 125.0).abs() < 0.5, "got {:?}", (s2[0].x, s2[0].y));
    }
}
