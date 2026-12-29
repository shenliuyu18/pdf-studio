//! GB/T 33190 OFD (Open Fixed-layout Document) reader, OFD -> PDF and PDF -> OFD conversion.
//! Pure Rust (zip + quick-xml + lopdf + font_embed + image), cross-platform unit-testable on Linux CI.

use image::RgbaImage;
use lopdf::{dictionary, Document, Object, Stream};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::{BTreeMap, HashMap};
use std::io::{Cursor, Read, Write};
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

const MM_TO_PT: f32 = 72.0 / 25.4;
const PT_TO_MM: f32 = 25.4 / 72.0;

fn local_name(q: quick_xml::name::QName<'_>) -> String {
    let b = q.as_ref();
    match b.rfind(':') { Some(i) => b[i + 1..].to_string(), None => b.to_string() }
}

fn attr_val(e: &quick_xml::events::BytesStart<'_>, key: &str) -> Option<String> {
    for a in e.attributes().flatten() {
        if local_name(a.key) == key {
            if let Ok(v) = a.unescape_value() { return Some(v.into_owned()); }
        }
    }
    None
}

fn parse_f32_list(s: &str) -> Vec<f32> {
    s.split(|c: char| c.is_whitespace() || c == ',').filter(|x| !x.is_empty()).filter_map(|x| x.parse().ok()).collect()
}

fn norm_zip_path(base_dir: &str, rel: &str) -> String {
    let clean_rel = rel.trim_start_matches('/');
    let joined = if base_dir.is_empty() { clean_rel.to_string() } else { format!("{base_dir}/{clean_rel}") };
    let mut stack: Vec<&str> = Vec::new();
    for part in joined.split('/') {
        match part {
            "" | "." => {}
            ".." => { stack.pop(); }
            other => stack.push(other),
        }
    }
    stack.join("/")
}

fn parent_dir(p: &str) -> String {
    match p.rfind('/') { Some(i) => p[..i].to_string(), None => String::new() }
}

fn read_ofd_entries(zip_bytes: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let mut za = ZipArchive::new(Cursor::new(zip_bytes)).map_err(|e| format!("不是有效的 OFD/ZIP 文件: {e}"))?;
    if za.len() > 2000 { return Err("OFD 包内文件条目过多".into()); }
    let mut map = BTreeMap::new();
    for i in 0..za.len() {
        let f = za.by_index(i).map_err(|e| e.to_string())?;
        let name = f.name().map_err(|e| e.to_string())?.replace('\\', "/");
        if name.ends_with('/') { continue; }
        if f.size() > 200 * 1024 * 1024 { return Err(format!("OFD 内部文件 {name} 超过 200MB 安全上限")); }
        let mut data = Vec::new();
        f.take(200 * 1024 * 1024 + 1).read_to_end(&mut data).map_err(|e| e.to_string())?;
        map.insert(name, data);
    }
    Ok(map)
}

struct OfdPageSpec {
    id: String,
    content_path: String,
    w_pt: f32,
    h_pt: f32,
}

struct OfdTextItem {
    text: String,
    x_pt: f32,
    y_pt: f32, // PDF baseline from bottom
    w_pt: f32,
    h_pt: f32,
    size_pt: f32,
    color: [f32; 3],
}

struct OfdPathItem {
    ops: String, // PDF path operators already converted to PDF points
    stroke: bool,
    fill: bool,
    lw_pt: f32,
}

fn parse_doc_root_paths(ofd_xml: &[u8]) -> Vec<String> {
    let xml_str = String::from_utf8_lossy(ofd_xml);
    let mut r = Reader::from_str(&xml_str);
    r.config_mut().trim_text(true);
    let mut roots = Vec::new();
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                if local_name(e.name()) == "DocRoot" {
                    if let Ok(t) = r.read_event() {
                        if let Event::Text(bt) = t { roots.push(AsRef::<str>::as_ref(&bt).trim().to_string()); }
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    roots
}

fn parse_physical_box_mm(text: &str) -> Option<[f32; 4]> {
    let v = parse_f32_list(text);
    if v.len() >= 4 && v[2] > 0.0 && v[3] > 0.0 { Some([v[0], v[1], v[2], v[3]]) } else { None }
}

fn parse_res_entries(res_xml: &[u8], res_dir: &str) -> HashMap<String, String> {
    let xml_str = String::from_utf8_lossy(res_xml);
    let mut r = Reader::from_str(&xml_str);
    r.config_mut().trim_text(false);
    let mut out = HashMap::new();
    let mut cur_id: Option<String> = None;
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let n = local_name(e.name());
                if n == "MultiMedia" { cur_id = attr_val(&e, "ID"); }
                if n == "MediaFile" {
                    if let Ok(ev) = r.read_event() {
                        if let Event::Text(t) = ev {
                            if let Some(id) = cur_id.take() {
                                out.insert(id, norm_zip_path(res_dir, AsRef::<str>::as_ref(&t).trim()));
                            }
                        }
                    }
                }
            }
            Ok(Event::Empty(e)) => {
                if local_name(e.name()) == "MediaFile" {
                    if let Some(p) = attr_val(&e, "Path") { if let Some(id) = cur_id.take() { out.insert(id, norm_zip_path(res_dir, &p)); } }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

fn parse_color_rgb(val: &str) -> Option<[f32; 3]> {
    let v = parse_f32_list(val);
    if v.len() >= 3 { Some([v[0] / 255.0, v[1] / 255.0, v[2] / 255.0]) } else { None }
}

/// Convert OFD AbbreviatedData path commands (mm relative to Boundary top-left) into PDF operators in points.
fn ofd_path_to_pdf_ops(abbrev: &str, bx: f32, by: f32, page_h_pt: f32) -> String {
    let toks: Vec<&str> = abbrev.split_whitespace().collect();
    let mut i = 0usize;
    let mut out = String::new();
    let px = |x_mm: f32| (bx + x_mm) * MM_TO_PT;
    let py = |y_mm: f32| page_h_pt - (by + y_mm) * MM_TO_PT;
    while i < toks.len() {
        let cmd = toks[i];
        match cmd {
            "M" if i + 2 < toks.len() => {
                if let (Ok(x), Ok(y)) = (toks[i+1].parse::<f32>(), toks[i+2].parse::<f32>()) {
                    out.push_str(&format!("{:.2} {:.2} m\n", px(x), py(y)));
                }
                i += 3;
            }
            "L" if i + 2 < toks.len() => {
                if let (Ok(x), Ok(y)) = (toks[i+1].parse::<f32>(), toks[i+2].parse::<f32>()) {
                    out.push_str(&format!("{:.2} {:.2} l\n", px(x), py(y)));
                }
                i += 3;
            }
            "B" if i + 6 < toks.len() => {
                let vals: Option<Vec<f32>> = toks[i+1..i+7].iter().map(|s| s.parse().ok()).collect();
                if let Some(v) = vals {
                    out.push_str(&format!("{:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c\n",
                        px(v[0]), py(v[1]), px(v[2]), py(v[3]), px(v[4]), py(v[5])));
                }
                i += 7;
            }
            "A" if i + 7 < toks.len() => {
                let vals: Option<Vec<f32>> = toks[i+1..i+8].iter().map(|s| s.parse::<f32>().ok()).collect();
                if let Some(v) = vals {
                    out.push_str(&format!("{:.2} {:.2} l\n", px(v[5]), py(v[6])));
                }
                i += 8;
            }
            "Z" | "C" => {
                if cmd == "Z" || i + 1 >= toks.len() || toks.get(i + 1).map(|t| t.parse::<f32>().is_err()).unwrap_or(true) {
                    out.push_str("h\n");
                    i += 1;
                } else { i += 1; }
            }
            _ => { i += 1; }
        }
    }
    out
}

pub fn ofd_to_pdf(ofd_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let files = read_ofd_entries(ofd_bytes)?;
    let root_xml = files.iter().find(|(k, _)| k.eq_ignore_ascii_case("OFD.xml")).map(|(_, v)| v.clone())
        .ok_or_else(|| "OFD 包缺少根入口 OFD.xml".to_string())?;
    let doc_roots = parse_doc_root_paths(&root_xml);
    if doc_roots.is_empty() { return Err("OFD.xml 未声明 DocRoot 文档入口".into()); }

    let mut out_doc = Document::with_version("1.7");
    let pages_id = out_doc.new_object_id();
    let mut page_kids = Vec::new();

    for dr in &doc_roots {
        let doc_path = norm_zip_path("", dr);
        let doc_dir = parent_dir(&doc_path);
        let Some(doc_xml) = files.get(&doc_path) else { continue };
        let xml_str = String::from_utf8_lossy(doc_xml);

        // Collect PageArea boxes, PublicRes, Pages via event walk.
        let mut def_box_mm = [0.0f32, 0.0f32, 210.0, 297.0];
        let mut public_res = Vec::new();
        let mut pages_spec: Vec<OfdPageSpec> = Vec::new();
        let mut r = Reader::from_str(&xml_str);
        r.config_mut().trim_text(true);
        let mut cur_page: Option<(String, String, [f32; 4])> = None;
        let mut cur_page_id = String::new();
        let mut cur_page_box: Option<[f32; 4]> = None;
        let mut in_physical_box = false;
        loop {
            match r.read_event() {
                Ok(Event::Start(e)) => {
                    let n = local_name(e.name());
                    if n == "Page" {
                        let id = attr_val(&e, "ID").unwrap_or_else(|| "1".into());
                        let base = attr_val(&e, "BaseLoc").unwrap_or_default();
                        cur_page = Some((id, base, def_box_mm));
                    } else if n == "PublicRes" {
                        if let Ok(Event::Text(t)) = r.read_event() {
                            let p = AsRef::<str>::as_ref(&t).trim().to_string();
                            if !p.is_empty() { public_res.push(norm_zip_path(&doc_dir, &p)); }
                        }
                    } else if n == "PhysicalBox" || n == "PageBox" {
                        in_physical_box = true;
                        if let Ok(Event::Text(t)) = r.read_event() {
                            if let Some(b) = parse_physical_box_mm(AsRef::<str>::as_ref(&t)) {
                                if cur_page.is_some() { cur_page_box = Some(b); } else { def_box_mm = b; }
                            }
                        }
                        in_physical_box = false;
                    }
                }
                Ok(Event::Empty(e)) => {
                    if local_name(e.name()) == "Page" {
                        let id = attr_val(&e, "ID").unwrap_or_else(|| "1".into());
                        let base = attr_val(&e, "BaseLoc").unwrap_or_default();
                        pages_spec.push(OfdPageSpec {
                            id, content_path: norm_zip_path(&doc_dir, &base),
                            w_pt: def_box_mm[2] * MM_TO_PT, h_pt: def_box_mm[3] * MM_TO_PT,
                        });
                    }
                }
                Ok(Event::End(e)) => {
                    if local_name(e.name()) == "Page" {
                        if let Some((id, base, b0)) = cur_page.take() {
                            let bb = cur_page_box.take().unwrap_or(b0);
                            pages_spec.push(OfdPageSpec {
                                id, content_path: norm_zip_path(&doc_dir, &base),
                                w_pt: bb[2] * MM_TO_PT, h_pt: bb[3] * MM_TO_PT,
                            });
                        }
                    }
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
        let _ = in_physical_box;
        if pages_spec.is_empty() { continue; }

        // Merge public resources into media map.
        let mut media_map: HashMap<String, String> = HashMap::new();
        for rp in &public_res {
            if let Some(rb) = files.get(rp) {
                for (k, v) in parse_res_entries(rb, &parent_dir(rp)) { media_map.insert(k, v); }
            }
        }

        for ps in &pages_spec {
            let mut texts: Vec<OfdTextItem> = Vec::new();
            let mut paths: Vec<OfdPathItem> = Vec::new();
            let mut images: Vec<(RgbaImage, f32, f32, f32, f32)> = Vec::new(); // (pixels, w_pt, h_pt, x_pt, y_top_left_from_bottom?)
            if let Some(cxml) = files.get(&ps.content_path) {
                let cdir = parent_dir(&ps.content_path);
                // Content-level local Res may exist at PageArea/... or parent Document's Page Res; also parse sibling PageRes if listed.
                parse_page_content(&String::from_utf8_lossy(cxml), &cdir, ps.h_pt, &media_map, &files, &mut texts, &mut paths, &mut images);
            }

            // Build PDF page content stream + resources.
            let mut ops = String::new();
            for p in &paths {
                ops.push_str(&format!("q {:.3} {:.3} {:.3} RG {:.2} w {} ",
                    0.1, 0.1, 0.1, p.lw_pt.max(0.2), ""));
                ops.push_str(&p.ops);
                ops.push_str(if p.fill && p.stroke { "B Q\n" } else if p.fill { "f Q\n" } else { "S Q\n" });
            }

            // Collect all text chars for one shared CJK subset font per page.
            let refs: Vec<&str> = texts.iter().map(|t| t.text.as_str()).collect();
            let ef = if refs.is_empty() { None } else {
                Some(crate::font_embed::embed_cjk_font(&mut out_doc, &crate::font_embed::collect_chars(&refs), None).map_err(|e| e.to_string())?)
            };
            if let Some(ef) = &ef {
                let runs: Vec<crate::font_embed::TextRunSpec> = texts.iter().map(|t| {
                    let mut s = crate::font_embed::TextRunSpec::plain(&t.text, t.x_pt, t.y_pt, t.size_pt.max(4.0), 0.0);
                    s.color = t.color;
                    s.target_width = if t.w_pt > 1.0 { Some(t.w_pt) } else { None };
                    s
                }).collect();
                ops.push_str(&String::from_utf8_lossy(&crate::font_embed::build_text_ops("F0", ef, &runs)));
            }

            let mut xobj_entries = Vec::new();
            let mut img_counter = 0usize;
            for (img, w_pt, h_pt, x_pt, y_pt) in &images {
                let res_name = format!("Im{}", img_counter);
                img_counter += 1;
                if let Some(xref) = embed_pixels_image(&mut out_doc, img, *w_pt, *h_pt, *x_pt, *y_pt, &res_name, &mut ops, &mut xobj_entries) {
                    let _ = xref;
                }
            }

            let mut res_dict = dictionary! { "Font" => dictionary! {} };
            if let Some(ef) = &ef {
                res_dict.set("Font", dictionary! { "F0" => Object::Reference(ef.font_ref) });
            }
            if !xobj_entries.is_empty() {
                let mut xd = lopdf::Dictionary::new();
                for (k, v) in xobj_entries { xd.set(k, Object::Reference(v)); }
                res_dict.set("XObject", Object::Dictionary(xd));
            }
            let stream_id = out_doc.add_object(Stream::new(dictionary! {}, ops.into_bytes()));
            let pid = out_doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => Object::Reference(pages_id),
                "MediaBox" => vec![0.into(), 0.into(), 1.into(), 1.into()],
                // Use exact MediaBox floats via Real:
                "Resources" => Object::Dictionary(res_dict),
                "Contents" => Object::Reference(stream_id),
            });
            if let Ok(lopdf::Object::Dictionary(pd)) = out_doc.get_object_mut(pid) {
                pd.set("MediaBox", Object::Array(vec![Object::Real(0.0), Object::Real(0.0), Object::Real(((ps.w_pt * 100.0).round() as f64) / 100.0), Object::Real(((ps.h_pt * 100.0).round() as f64) / 100.0)]));
            }
            page_kids.push(Object::Reference(pid));
        }
    }

    if page_kids.is_empty() { return Err("OFD 文档未解析到任何有效页面".into()); }
    out_doc.objects.insert(pages_id, Object::Dictionary(dictionary! {
        "Type" => "Pages", "Kids" => page_kids.clone(), "Count" => page_kids.len() as i64,
    }));
    let cat = out_doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    out_doc.trailer.set("Root", cat);
    crate::save_to_bytes(&out_doc).map_err(|e| format!("生成 PDF 失败: {e}"))
}

#[allow(clippy::too_many_arguments)]
fn embed_pixels_image(
    out_doc: &mut Document, img: &RgbaImage, w_pt: f32, h_pt: f32, x_pt: f32, y_bottom_pt: f32,
    res_name: &str, ops: &mut String, xobj_entries: &mut Vec<(String, lopdf::ObjectId)>,
) -> Option<lopdf::ObjectId> {
    let rgb = image::DynamicImage::ImageRgba8(img.clone()).to_rgb8();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 88)
        .encode(&rgb.into_raw(), img.width(), img.height(), image::ExtendedColorType::Rgb8).ok()?;
    let st = lopdf::xobject::image_from(jpeg).ok()?;
    let xid = out_doc.add_object(Object::Stream(st));
    ops.push_str(&format!("q {:.2} 0 0 {:.2} {:.2} {:.2} cm /{} Do Q\n", w_pt, h_pt, x_pt, y_bottom_pt, res_name));
    xobj_entries.push((res_name.to_string(), xid));
    Some(xid)
}

fn parse_page_content(
    xml: &str, cdir: &str, page_h_pt: f32,
    media_map: &HashMap<String, String>, files: &BTreeMap<String, Vec<u8>>,
    texts: &mut Vec<OfdTextItem>, paths: &mut Vec<OfdPathItem>, images: &mut Vec<(RgbaImage, f32, f32, f32, f32)>,
) {
    let mut r = Reader::from_str(xml);
    r.config_mut().trim_text(false);
    enum CurObj {
        Text { bx: f32, by: f32, bw: f32, bh: f32, tx: Option<f32>, ty: Option<f32>, size_mm: f32, color: [f32; 3], buf: String },
        Path { bx: f32, by: f32, lw_mm: f32, stroke: bool, fill: bool, data: String },
        Image { res_id: String, bx: f32, by: f32, bw: f32, bh: f32 },
    }
    let mut cur: Option<CurObj> = None;
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let n = local_name(e.name());
                match n.as_str() {
                    "TextObject" => {
                        let b = attr_val(&e, "Boundary").and_then(|s| { let v = parse_f32_list(&s); if v.len()>=4 { Some([v[0],v[1],v[2],v[3]]) } else { None } }).unwrap_or([0.0,0.0,50.0,8.0]);
                        let size = attr_val(&e, "Size").and_then(|s| s.parse().ok()).unwrap_or(4.2);
                        cur = Some(CurObj::Text { bx: b[0], by: b[1], bw: b[2], bh: b[3], tx: None, ty: None, size_mm: size, color: [0.0, 0.0, 0.0], buf: String::new() });
                    }
                    "PathObject" => {
                        let b = attr_val(&e, "Boundary").and_then(|s| { let v = parse_f32_list(&s); if v.len()>=4 { Some([v[0],v[1],v[2],v[3]]) } else { None } }).unwrap_or([0.0; 4]);
                        let stroke = attr_val(&e, "Stroke").map(|s| s != "false" && s != "0").unwrap_or(true);
                        let fill = attr_val(&e, "Fill").map(|s| s == "true" || s == "1").unwrap_or(false);
                        let lw = attr_val(&e, "LineWidth").and_then(|s| s.parse().ok()).unwrap_or(0.5);
                        cur = Some(CurObj::Path { bx: b[0], by: b[1], lw_mm: lw, stroke, fill, data: String::new() });
                    }
                    "ImageObject" => {
                        let b = attr_val(&e, "Boundary").and_then(|s| { let v = parse_f32_list(&s); if v.len()>=4 { Some([v[0],v[1],v[2],v[3]]) } else { None } }).unwrap_or([0.0; 4]);
                        let rid = attr_val(&e, "ResourceID").unwrap_or_default();
                        cur = Some(CurObj::Image { res_id: rid, bx: b[0], by: b[1], bw: b[2], bh: b[3] });
                    }
                    "TextCode" => {
                        if let Some(CurObj::Text { tx, ty, .. }) = cur.as_mut() {
                            if let Some(x) = attr_val(&e, "X").and_then(|s| s.parse().ok()) { *tx = Some(x); }
                            if let Some(y) = attr_val(&e, "Y").and_then(|s| s.parse().ok()) { *ty = Some(y); }
                        }
                    }
                    "FillColor" => {
                        if let Some(CurObj::Text { color, .. }) = cur.as_mut() {
                            if let Some(v) = attr_val(&e, "Value").and_then(|s| parse_color_rgb(&s)) { *color = v; }
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                if local_name(e.name()) == "FillColor" {
                    if let Some(CurObj::Text { color, .. }) = cur.as_mut() {
                        if let Some(v) = attr_val(&e, "Value").and_then(|s| parse_color_rgb(&s)) { *color = v; }
                    }
                }
            }
            Ok(Event::Text(t)) => {
                let s: String = AsRef::<str>::as_ref(&t).to_string();
                match cur.as_mut() {
                    Some(CurObj::Text { buf, .. }) => buf.push_str(&s),
                    Some(CurObj::Path { data, .. }) => data.push_str(&s),
                    _ => {}
                }
            }
            Ok(Event::GeneralRef(ref r)) => {
                let ent: &str = AsRef::<str>::as_ref(r);
                let decoded = match ent { "amp" => "&", "lt" => "<", "gt" => ">", "quot" => "\"", "apos" => "'", _ => "" };
                if !decoded.is_empty() {
                    if let Some(CurObj::Text { buf, .. }) = cur.as_mut() { buf.push_str(decoded); }
                    else if let Some(CurObj::Path { data, .. }) = cur.as_mut() { data.push_str(decoded); }
                }
            }
            Ok(Event::End(e)) => {
                let n = local_name(e.name());
                let take = matches!((&n[..], &cur),
                    ("TextObject", Some(CurObj::Text { .. })) | ("PathObject", Some(CurObj::Path { .. })) | ("ImageObject", Some(CurObj::Image { .. })));
                if take {
                    if let Some(obj) = cur.take() {
                        match obj {
                            CurObj::Text { bx, by, bw, bh, tx, ty, size_mm, color, buf } => {
                                let clean = buf.trim();
                                if !clean.is_empty() {
                                    let size_pt = size_mm * MM_TO_PT;
                                    let ox = tx.unwrap_or(0.0);
                                    let oy = ty.unwrap_or(size_mm * 0.92);
                                    let y_pt = page_h_pt - (by + oy) * MM_TO_PT;
                                    texts.push(OfdTextItem {
                                        text: clean.to_string(), x_pt: (bx + ox) * MM_TO_PT, y_pt,
                                        w_pt: (bw * MM_TO_PT).min(1000.0), h_pt: bh * MM_TO_PT,
                                        size_pt, color,
                                    });
                                }
                            }
                            CurObj::Path { bx, by, lw_mm, stroke, fill, data } => {
                                let ops = ofd_path_to_pdf_ops(&data, bx, by, page_h_pt);
                                if !ops.is_empty() {
                                    paths.push(OfdPathItem { ops, stroke, fill, lw_pt: lw_mm * MM_TO_PT });
                                }
                            }
                            CurObj::Image { res_id, bx, by, bw, bh } => {
                                if let Some(p) = media_map.get(&res_id).or_else(|| media_map.get(res_id.trim_start_matches('/'))) {
                                    if let Some(bytes) = files.get(p) {
                                        if let Ok(dyn_img) = image::load_from_memory(bytes) {
                                            let rgba = dyn_img.to_rgba8();
                                            images.push((rgba, bw * MM_TO_PT, bh * MM_TO_PT, bx * MM_TO_PT, page_h_pt - (by + bh) * MM_TO_PT));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    let _ = cdir;
}

fn build_zip(files: Vec<(String, Vec<u8>)>) -> Result<Vec<u8>, String> {
    let mut zw = ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in files {
        zw.start_file(name, opts).map_err(|e| e.to_string())?;
        zw.write_all(&data).map_err(|e| e.to_string())?;
    }
    let cur = zw.finish().map_err(|e| e.to_string())?;
    Ok(cur.into_inner())
}

fn esc_xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub fn pdf_to_ofd(pdf_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let doc = crate::load(pdf_bytes).map_err(|e| format!("读取 PDF 失败: {e}"))?;
    let pages_map = doc.get_pages();
    let n_pages = pages_map.len();
    if n_pages == 0 { return Err("PDF 没有页面".into()); }

    // Embed a CJK font into a helper doc to extract subset TTF font file bytes for OFD self-containment.
    let all_text: Vec<String> = crate::extract_text(&doc);
    let sample = all_text.join("\n");
    let font_ttf: Option<Vec<u8>> = if sample.trim().is_empty() { None } else {
        let mut tmp = Document::new();
        crate::font_embed::embed_cjk_font(&mut tmp, &crate::font_embed::collect_chars(&[sample.as_str()]), None).ok().and_then(|ef| {
            for obj in tmp.objects.values() {
                if let Ok(s) = obj.as_stream() {
                    if s.dict.get(b"Length1").is_ok() {
                        if let Ok(raw) = s.decompressed_content() { return Some(raw); }
                    }
                }
            }
            None
        })
    };

    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    files.push(("OFD.xml".into(), b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><ofd:OFD xmlns:ofd=\"http://www.ofdspec.org/2016\" DocType=\"OFD\" Version=\"1.0\"><ofd:DocBody><ofd:DocInfo><ofd:DocID>PDFSTUDIO001</ofd:DocID><ofd:Title>PDF Studio OFD Export</ofd:Title><ofd:Creator>PDF Studio</ofd:Creator></ofd:DocInfo><ofd:DocRoot>Doc_0/Document.xml</ofd:DocRoot></ofd:DocBody></ofd:OFD>".to_vec()));

    let mut public_res_parts = Vec::new();
    if font_ttf.is_some() {
        files.push(("Doc_0/NotoSub.ttf".into(), font_ttf.unwrap()));
        public_res_parts.push(r#"<ofd:Fonts><ofd:Font ID="1" FontName="Noto Sans SC"><ofd:FontFile>NotoSub.ttf</ofd:FontFile></ofd:Font></ofd:Fonts>"#.to_string());
    } else {
        public_res_parts.push(r#"<ofd:Fonts><ofd:Font ID="1" FontName="SimSun"/></ofd:Fonts>"#.to_string());
    }

    let mut pages_xml_entries = String::new();
    let mut multi_media = String::from("<ofd:MultiMedia>");
    let mut media_count = 0usize;
    let mut max_unit_id = 1000u32;
    let mut page_area_blocks = String::new();

    for (idx, (pnum, pid)) in pages_map.iter().enumerate() {
        let pd = doc.get_object(*pid).ok().and_then(|o| o.as_dict().ok());
        let (w_pt, h_pt) = pd.and_then(|d| d.get(b"MediaBox").ok()).and_then(|o| match o {
            Object::Array(a) if a.len() >= 4 => {
                let x0 = a[0].as_float().unwrap_or(0.0); let y0 = a[1].as_float().unwrap_or(0.0);
                let x1 = a[2].as_float().unwrap_or(595.0); let y1 = a[3].as_float().unwrap_or(842.0);
                Some((x1 - x0, y1 - y0))
            }
            _ => None,
        }).unwrap_or((595.28, 841.89));
        let (w_mm, h_mm) = (w_pt * PT_TO_MM, h_pt * PT_TO_MM);
        page_area_blocks.push_str(&format!(r#"<ofd:Area><ofd:PhysicalBox>0 0 {:.3} {:.3}</ofd:PhysicalBox></ofd:Area>"#, w_mm, h_mm));

        let lines: Vec<String> = all_text.get(idx).map(|t| t.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).map(|l| l.to_string()).collect()).unwrap_or_default();
        let mut layer_objs = String::new();
        let line_h_mm = 6.2f32;
        for (li, line) in lines.iter().enumerate() {
            let y_mm = 14.0 + (li as f32) * line_h_mm;
            if y_mm + line_h_mm > h_mm - 6.0 { break; }
            layer_objs.push_str(&format!(
                r#"<ofd:TextObject ID="{}" Font="1" Size="4.2" Boundary="14 {:.3} {:.3} {:.3}"><ofd:FillColor Value="0 0 0"/><ofd:TextCode X="0" Y="3.8">{}</ofd:TextCode></ofd:TextObject>"#,
                100 + li, y_mm, (w_mm - 28.0).max(20.0), line_h_mm, esc_xml(line)
            ));
        }
        // Export embedded images of this PDF page as MultiMedia ImageObjects below text so roundtrip keeps visuals.
        let img_refs: Vec<Object> = extract_page_image_xobjects(&doc, *pid);
        for ir in img_refs {
            if let Ok(oid) = ir.as_reference() {
                if let Ok(st) = doc.get_object(oid).and_then(|o| o.as_stream()) {
                    if let Some(img) = extract_stream_to_rgba(&doc, st) {
                        media_count += 1;
                        let rid = format!("M{}", 500 + media_count);
                        let rel_name = format!("Image_{media_count}.png");
                        let mut png = Cursor::new(Vec::new());
                        image::DynamicImage::ImageRgba8(img.clone()).write_to(&mut png, image::ImageFormat::Png).map_err(|e| e.to_string())?;
                        files.push((format!("Doc_0/{rel_name}"), png.into_inner()));
                        multi_media.push_str(&format!(r#"<ofd:MultiMedia ID="{rid}" Type="Image" Format="PNG"><ofd:MediaFile>{rel_name}</ofd:MediaFile></ofd:MultiMedia>"#));
                        layer_objs.push_str(&format!(
                            r#"<ofd:ImageObject ID="{}" ResourceID="{}" Boundary="14 {:.3} {:.3} {:.3}"/>"#,
                            5000 + media_count, rid, h_mm * 0.35, (w_mm * 0.5).max(20.0), (w_mm - 28.0).min(w_mm * 0.7).max(20.0)
                        ));
                    }
                }
            }
        }
        max_unit_id = 6000 + media_count as u32;

        let content_xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><ofd:Page xmlns:ofd=\"http://www.ofdspec.org/2016\"><ofd:Area><ofd:PhysicalBox>0 0 {w_mm:.3} {h_mm:.3}</ofd:PhysicalBox></ofd:Area><ofd:Content><ofd:Layer ID=\"1\">{layer_objs}</ofd:Layer></ofd:Content></ofd:Page>"
        );
        let rel_base = format!("Pages/Page_{idx}/Content.xml");
        files.push((format!("Doc_0/{rel_base}"), content_xml.into_bytes()));
        pages_xml_entries.push_str(&format!(r#"<ofd:Page ID="{}" BaseLoc="{}"/>"#, pnum, rel_base));
    }

    multi_media.push_str("</ofd:MultiMedia>");
    let res_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><ofd:Res xmlns:ofd=\"http://www.ofdspec.org/2016\">{}{}</ofd:Res>",
        public_res_parts.join(""),
        multi_media
    );
    files.push(("Doc_0/Res.xml".into(), res_xml.into_bytes()));

    let doc_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><ofd:Document xmlns:ofd=\"http://www.ofdspec.org/2016\"><ofd:CommonData><ofd:MaxUnitID>{}</ofd:MaxUnitID><ofd:PageArea>{}</ofd:PageArea><ofd:PublicRes>Res.xml</ofd:PublicRes></ofd:CommonData><ofd:Pages>{}</ofd:Pages></ofd:Document>",
        max_unit_id, page_area_blocks, pages_xml_entries
    );
    files.push(("Doc_0/Document.xml".into(), doc_xml.into_bytes()));
    build_zip(files)
}

fn extract_page_image_xobjects(doc: &Document, pid: lopdf::ObjectId) -> Vec<Object> {
    let mut out = Vec::new();
    if let Ok(Object::Dictionary(pd)) = doc.get_object(pid) {
        if let Ok(res) = pd.get(b"Resources") {
            let rd = match res {
                Object::Dictionary(d) => Some(d.clone()),
                Object::Reference(r) => doc.get_object(*r).ok().and_then(|o| o.as_dict().ok()).cloned(),
                _ => None,
            };
            if let Some(rd) = rd {
                if let Ok(xo) = rd.get(b"XObject") {
                    let xd = match xo {
                        Object::Dictionary(d) => Some(d.clone()),
                        Object::Reference(r) => doc.get_object(*r).ok().and_then(|o| o.as_dict().ok()).cloned(),
                        _ => None,
                    };
                    if let Some(xd) = xd {
                        for (_, v) in xd.iter() {
                            if let Ok(r) = v.as_reference() {
                                if let Ok(st) = doc.get_object(r).and_then(|o| o.as_stream()) {
                                    if st.dict.get(b"Subtype").ok().and_then(|o| o.as_name().ok()) == Some(b"Image".as_slice()) { out.push(v.clone()); }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

fn extract_stream_to_rgba(doc: &Document, st: &lopdf::Stream) -> Option<image::RgbaImage> {
    let w = st.dict.get(b"Width").ok()?.as_i64().ok()?.max(1) as u32;
    let h = st.dict.get(b"Height").ok()?.as_i64().ok()?.max(1) as u32;
    let bpc = st.dict.get(b"BitsPerComponent").ok().and_then(|o| o.as_i64().ok()).unwrap_or(8);
    if bpc != 8 { return None; }
    match st.dict.get(b"Filter") {
        Ok(Object::Name(n)) if n.as_slice() == b"DCTDecode" => image::load_from_memory(&st.content).ok().map(|i| i.to_rgba8()),
        Ok(Object::Array(arr)) if arr.len() == 1 && arr[0].as_name().ok() == Some(b"DCTDecode".as_slice()) => image::load_from_memory(&st.content).ok().map(|i| i.to_rgba8()),
        _ => {
            let raw = st.decompressed_content().ok()?;
            if raw.len() == (w * h * 3) as usize { rgb_to_rgba(&raw, w, h) } else if raw.len() == (w * h) as usize {
                Some(image::RgbaImage::from_fn(w, h, |x, y| { let v = raw[(y * w + x) as usize]; image::Rgba([v, v, v, 255]) }))
            } else { None }
        }
    }
}

#[allow(non_snake_case)]
fn rgb_to_rgba(raw: &[u8], w: u32, h: u32) -> Option<image::RgbaImage> {
    let mut out = image::RgbaImage::new(w, h);
    for i in 0..(w * h) as usize { out.put_pixel((i % w as usize) as u32, (i / w as usize) as u32, image::Rgba([raw[i * 3], raw[i * 3 + 1], raw[i * 3 + 2], 255])); }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font_embed::{self, TextRunSpec};

    fn make_sample_pdf() -> Vec<u8> {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let text = "第一章 财务报告与利润分配说明";
        let ef = font_embed::embed_cjk_font(&mut doc, &font_embed::collect_chars(&[text]), None).unwrap();
        let cid = doc.add_object(Stream::new(dictionary! {}, Vec::new()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![Object::Real(0.0), Object::Real(0.0), Object::Real(595.0), Object::Real(842.0)],
            "Resources" => dictionary! {}, "Contents" => Object::Reference(cid),
        });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::from(pid)], "Count" => 1 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        font_embed::append_text_runs(&mut doc, pid, &ef, &[TextRunSpec::plain(text, 56.0, 760.0, 16.0, 0.0)]).unwrap();
        crate::save_to_bytes(&doc).unwrap()
    }

    #[test]
    fn pdf_ofd_roundtrip_preserves_pages_chinese_text_and_xml_validity() {
        let pdf1 = make_sample_pdf();
        let ofd_zip = pdf_to_ofd(&pdf1).unwrap();
        // Verify expected OFD zip entries exist.
        let za = ZipArchive::new(Cursor::new(&ofd_zip)).unwrap();
        let names: Vec<String> = za.file_names().filter_map(|n| n.ok()).map(|c| c.into_owned()).collect();
        assert!(names.iter().any(|n| n == "OFD.xml") && names.iter().any(|n| n == "Doc_0/Document.xml") && names.iter().any(|n| n == "Doc_0/Res.xml"), "OFD package entries: {names:?}");

        let pdf2 = ofd_to_pdf(&ofd_zip).unwrap();
        let d2 = crate::load(&pdf2).unwrap();
        assert_eq!(d2.get_pages().len(), 1);
        let t = crate::extract_text(&d2).join("\n");
        assert!(t.contains("财务报告") && t.contains("利润分配"), "OFD->PDF roundtrip text: {t}");
    }

    #[test]
    fn path_parser_converts_ofd_mm_to_pdf_points_and_handles_cubic_beziers() {
        let ops = ofd_path_to_pdf_ops("M 0 10 L 20 10 B 25 10 30 5 30 0 Z", 10.0, 20.0, 842.0);
        assert!(ops.contains("m") && ops.contains("l") && ops.contains("c\n") && ops.contains("h\n"), "ops: {ops}");
        assert!(ops.starts_with(&format!("{:.2}", (10.0 + 0.0) * MM_TO_PT)), "origin shifted by boundary: {ops}");
    }
}
