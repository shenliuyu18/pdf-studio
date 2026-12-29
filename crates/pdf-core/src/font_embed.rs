//! CJK / full-Unicode font subset embedding into PDF (Type0 + CIDFontType2 + FontFile2 + ToUnicode).
//!
//! Uses bundled SIL OFL Noto Sans SC base subset (GB2312 + symbols, ~7,718 glyphs with a cmap table
//! kept for runtime glyph lookup). At write time each document subset only embeds the glyphs it
//! actually uses via Typst's `subsetter`, so embedded font streams are tiny (~10–60 KB) and all
//! Chinese text extracts and renders faithfully. Missing rare characters fall back to embeddable
//! Windows CJK system fonts (TTC index 0 supported) or space rather than `?` replacement.

use crate::{PdfError, Result};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use subsetter::{subset, GlyphRemapper};

pub const DEFAULT_CJK_TTF: &[u8] = include_bytes!("../assets/NotoSansSC-BaseWithCmap.ttf");

static FONT_SEQ: AtomicU32 = AtomicU32::new(0);

fn next_base_font_name() -> String {
    let mut n = FONT_SEQ.fetch_add(1, Ordering::Relaxed) % 308_915_776u32; // 26^6
    let mut tag = [b'A'; 6];
    for slot in &mut tag {
        *slot = b'A' + (n % 26) as u8;
        n /= 26;
    }
    format!("{}+CjkSubset", String::from_utf8_lossy(&tag).to_string())
}

#[derive(Debug, Clone)]
pub struct EmbeddedFont {
    pub font_ref: ObjectId,
    pub char_gid: BTreeMap<char, u16>,
    pub char_w: BTreeMap<char, f32>,
}

impl EmbeddedFont {
    pub fn hex_for(&self, text: &str) -> String {
        let fallback = self.char_gid.get(&' ').copied();
        let mut s = String::with_capacity(text.len() * 2);
        for c in text.chars() {
            if let Some(g) = self.char_gid.get(&c).copied().or(fallback) {
                s.push_str(&format!("{g:04X}"));
            }
        }
        s
    }

    /// Advance width in PDF points for `text` at `font_size`.
    pub fn measure(&self, text: &str, font_size: f32) -> f32 {
        let u: f32 = text.chars().filter_map(|c| self.char_w.get(&c)).sum();
        u / 1000.0 * font_size
    }
}

fn hex_utf16(s: &str) -> String {
    let mut out = String::new();
    for u in s.encode_utf16() {
        out.push_str(&format!("{u:04X}"));
    }
    out
}

fn windows_fonts_dir() -> Option<PathBuf> {
    std::env::var("WINDIR").ok().map(|w| PathBuf::from(w).join("Fonts"))
}

/// Named system Chinese font bytes + face index (TTC face 0 works directly with ttf-parser/subsetter).
pub fn system_cjk_font_bytes(font_key: &str) -> Option<(Vec<u8>, u32)> {
    let dir = windows_fonts_dir()?;
    let files: &[&str] = match font_key.to_ascii_lowercase().as_str() {
        "simsun" | "songti" | "song" => &["simsun.ttc", "simsun.ttf"],
        "simhei" | "heiti" | "hei" => &["simhei.ttf", "simsun.ttc"],
        "msyh" | "yahei" => &["msyh.ttc", "simsun.ttc"],
        "deng" | "dengxian" => &["Deng.ttf", "msyh.ttc", "simsun.ttc"],
        _ => return None,
    };
    for f in files {
        let p = dir.join(f);
        if p.is_file() {
            if let Ok(bytes) = std::fs::read(&p) {
                if let Ok(face) = ttf_parser::Face::parse(&bytes, 0) {
                    if face.is_outline_embedding_allowed() {
                        return Some((bytes, 0));
                    }
                }
            }
        }
    }
    None
}

fn choose_font_for_chars(chars: &BTreeSet<char>, font_key: &str) -> (Vec<u8>, u32) {
    if !font_key.is_empty() && font_key != "noto" && font_key != "default" {
        if let Some((b, idx)) = system_cjk_font_bytes(font_key) {
            return (b, idx);
        }
    }
    // Default embedded font: only use it directly when it covers all requested characters;
    // otherwise look for a system font covering all characters (rare-character support).
    if let Ok(face) = ttf_parser::Face::parse(DEFAULT_CJK_TTF, 0) {
        let all_covered = chars.iter().all(|c| face.glyph_index(*c).map(|g| g.0 != 0).unwrap_or(false));
        if all_covered {
            return (DEFAULT_CJK_TTF.to_vec(), 0);
        }
    }
    for key in ["simsun", "msyh", "simhei"] {
        if let Some((b, idx)) = system_cjk_font_bytes(key) {
            if let Ok(face) = ttf_parser::Face::parse(&b, idx) {
                let covered = chars.iter().all(|c| face.glyph_index(*c).map(|g| g.0 != 0).unwrap_or(false));
                if covered {
                    return (b, idx);
                }
            }
        }
    }
    (DEFAULT_CJK_TTF.to_vec(), 0)
}

/// Subset `chars` (plus ASCII space fallback) from `custom_font` (or the chosen default/system font)
/// and create a PDF Type0 font object. Returns its object id and glyph/width maps.
pub fn embed_cjk_font(
    doc: &mut Document,
    chars: &BTreeSet<char>,
    custom_font: Option<(&[u8], u32)>,
) -> Result<EmbeddedFont> {
    embed_cjk_font_for_key(doc, chars, None, custom_font)
}

pub fn embed_cjk_font_for_key(
    doc: &mut Document,
    chars: &BTreeSet<char>,
    font_key: Option<&str>,
    custom_font: Option<(&[u8], u32)>,
) -> Result<EmbeddedFont> {
    let mut all_chars = chars.clone();
    all_chars.insert(' ');
    let (owned_font, face_index) = match custom_font {
        Some((b, idx)) => (b.to_vec(), idx),
        None => choose_font_for_chars(&all_chars, font_key.unwrap_or("noto")),
    };
    let font_bytes: &[u8] = &owned_font;
    let face = ttf_parser::Face::parse(font_bytes, face_index)
        .map_err(|e| PdfError::msg(format!("字体解析失败: {e}")))?;
    let upem = face.units_per_em() as f32;

    let mut old_gids: Vec<u16> = all_chars
        .iter()
        .filter_map(|c| face.glyph_index(*c).map(|g| g.0))
        .filter(|g| *g != 0)
        .collect();
    old_gids.sort_unstable();
    old_gids.dedup();
    if old_gids.is_empty() {
        return Err(PdfError::msg("字体中未找到任何可嵌入字形"));
    }
    let mut remapper = GlyphRemapper::new();
    for g in &old_gids {
        remapper.remap(*g);
    }
    let sub_bytes = subset(font_bytes, face_index, &remapper)
        .map_err(|e| PdfError::msg(format!("字体子集生成失败: {e}")))?;

    let mut ff_stream = Stream::new(dictionary! { "Length1" => sub_bytes.len() as i64 }, sub_bytes);
    ff_stream.compress().ok();
    let ff_id = doc.add_object(Object::Stream(ff_stream));

    let base_font_name = next_base_font_name();
    let scale = |v: f32| (v * 1000.0 / upem).round() as i64;
    let bbox = face.global_bounding_box();
    let fd_id = doc.add_object(dictionary! {
        "Type" => "FontDescriptor",
        "FontName" => base_font_name.as_str(),
        "Flags" => 32,
        "FontBBox" => vec![
            Object::from(scale(bbox.x_min as f32)),
            Object::from(scale(bbox.y_min as f32)),
            Object::from(scale(bbox.x_max as f32)),
            Object::from(scale(bbox.y_max as f32)),
        ],
        "ItalicAngle" => 0,
        "Ascent" => scale(face.ascender() as f32),
        "Descent" => scale(face.descender() as f32),
        "CapHeight" => scale(face.capital_height().unwrap_or(700) as f32),
        "StemV" => 80,
        "FontFile2" => ff_id,
    });

    let mut char_gid = BTreeMap::new();
    let mut char_w = BTreeMap::new();
    let mut gid_w: Vec<(u16, f32)> = Vec::new();
    let mut gid_u: Vec<(u16, char)> = Vec::new();
    for &ch in &all_chars {
        let Some(gid) = face.glyph_index(ch) else { continue };
        if gid.0 == 0 {
            continue;
        }
        let Some(new_gid) = remapper.get(gid.0) else { continue };
        let w = face.glyph_hor_advance(gid).unwrap_or(0) as f32 * 1000.0 / upem;
        char_gid.insert(ch, new_gid);
        char_w.insert(ch, w);
        gid_w.push((new_gid, w));
        gid_u.push((new_gid, ch));
    }
    gid_w.sort_by_key(|x| x.0);
    gid_u.sort_by_key(|x| x.0);

    let mut w_arr: Vec<Object> = Vec::new();
    let mut i = 0;
    while i < gid_w.len() {
        let start = gid_w[i].0;
        let mut ws = vec![Object::from(gid_w[i].1.round() as i64)];
        let mut j = i + 1;
        while j < gid_w.len() && gid_w[j].0 == gid_w[j - 1].0 + 1 {
            ws.push(Object::from(gid_w[j].1.round() as i64));
            j += 1;
        }
        w_arr.push(Object::from(start as i64));
        w_arr.push(Object::Array(ws));
        i = j;
    }

    let mut tou = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    for chunk in gid_u.chunks(100) {
        tou.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for (g, c) in chunk {
            tou.push_str(&format!("<{g:04X}> <{}>\n", hex_utf16(&c.to_string())));
        }
        tou.push_str("endbfchar\n");
    }
    tou.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    let mut tstream = Stream::new(dictionary! {}, tou.into_bytes());
    tstream.compress().ok();
    let tou_id = doc.add_object(Object::Stream(tstream));

    let cid_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "CIDFontType2",
        "BaseFont" => base_font_name.as_str(),
        "CIDSystemInfo" => dictionary! { "Registry" => "Adobe", "Ordering" => "Identity", "Supplement" => 0 },
        "FontDescriptor" => fd_id,
        "DW" => 1000,
        "W" => w_arr,
        "CIDToGIDMap" => "Identity",
    });
    let type0_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type0",
        "BaseFont" => base_font_name.as_str(),
        "Encoding" => "Identity-H",
        "DescendantFonts" => vec![Object::from(cid_id)],
        "ToUnicode" => tou_id,
    });

    Ok(EmbeddedFont { font_ref: type0_id, char_gid, char_w })
}

fn resolve_dict(doc: &Document, obj: &Object) -> Option<Dictionary> {
    match obj {
        Object::Dictionary(d) => Some(d.clone()),
        Object::Reference(r) => doc.get_object(*r).ok()?.as_dict().ok().cloned(),
        _ => None,
    }
}

/// Walk parent chain to find page resources (does not mutate shared parent resources).
pub fn page_resources(doc: &Document, page_id: ObjectId) -> Dictionary {
    let mut cur = page_id;
    for _ in 0..64 {
        if let Ok(Object::Dictionary(d)) = doc.get_object(cur) {
            if let Ok(res) = d.get(b"Resources") {
                if let Some(rd) = resolve_dict(doc, res) {
                    return rd;
                }
            }
            if let Ok(Object::Reference(pid)) = d.get(b"Parent") {
                cur = *pid;
                continue;
            }
        }
        break;
    }
    Dictionary::new()
}

pub fn attach_font_to_page(doc: &mut Document, page_id: ObjectId, font: &EmbeddedFont) -> Result<String> {
    let mut res = page_resources(doc, page_id);
    let mut fdict = res.get(b"Font").ok().and_then(|o| resolve_dict(doc, o)).unwrap_or_default();
    let mut name = "F_cjk".to_string();
    let mut idx = 1;
    while fdict.get(name.as_bytes()).is_ok() {
        name = format!("F_cjk{idx}");
        idx += 1;
    }
    fdict.set(name.as_bytes(), Object::Reference(font.font_ref));
    res.set("Font", Object::Dictionary(fdict));
    doc.get_object_mut(page_id)
        .and_then(Object::as_dict_mut)
        .map_err(|e| PdfError::msg(e.to_string()))?
        .set("Resources", Object::Dictionary(res));
    Ok(name)
}

/// Ensure a Form XObject AP stream gets the given font under a unique `/Font` resource key.
pub fn attach_font_to_stream(stream: &mut Stream, font_ref: ObjectId) -> String {
    let mut res = stream.dict.get(b"Resources").ok().and_then(|o| match o {
        Object::Dictionary(d) => Some(d.clone()),
        _ => None,
    }).unwrap_or_default();
    let mut fdict = match res.get(b"Font") {
        Ok(Object::Dictionary(d)) => d.clone(),
        _ => Dictionary::new(),
    };
    let mut name = "F_cjk".to_string();
    let mut idx = 1;
    while fdict.get(name.as_bytes()).is_ok() {
        name = format!("F_cjk{idx}");
        idx += 1;
    }
    fdict.set(name.as_bytes(), Object::Reference(font_ref));
    res.set("Font", Object::Dictionary(fdict));
    stream.dict.set("Resources", Object::Dictionary(res));
    name
}

#[derive(Debug, Clone)]
pub struct TextRunSpec {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub font_size: f32,
    pub color: [f32; 3],
    pub angle_deg: f32,
    pub invisible: bool,
    pub target_width: Option<f32>,
    pub gs: Option<String>,
}

impl TextRunSpec {
    pub fn plain(text: &str, x: f32, y: f32, font_size: f32, gray: f32) -> Self {
        Self {
            text: text.to_string(),
            x,
            y,
            font_size,
            color: [gray, gray, gray],
            angle_deg: 0.0,
            invisible: false,
            target_width: None,
            gs: None,
        }
    }
}

fn fmt_f(v: f32) -> String {
    if !v.is_finite() {
        return "0".to_string();
    }
    let s = format!("{v:.3}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-0" { "0".to_string() } else { trimmed.to_string() }
}

pub fn ensure_alpha_gs(doc: &mut Document, page_id: ObjectId, alpha: f32) -> Result<String> {
    let a = (alpha.clamp(0.0, 1.0) * 100.0).round() as i64;
    let mut res = page_resources(doc, page_id);
    let mut gs_dict = res.get(b"ExtGState").ok().and_then(|o| resolve_dict(doc, o)).unwrap_or_default();
    let name = format!("GS_cjk_{a}");
    if gs_dict.get(name.as_bytes()).is_err() {
        let gs_id = doc.add_object(dictionary! { "Type" => "ExtGState", "ca" => a as f64 / 100.0, "CA" => a as f64 / 100.0 });
        gs_dict.set(name.as_bytes(), Object::Reference(gs_id));
        res.set("ExtGState", Object::Dictionary(gs_dict));
        doc.get_object_mut(page_id)
            .and_then(Object::as_dict_mut)
            .map_err(|e| PdfError::msg(e.to_string()))?
            .set("Resources", Object::Dictionary(res));
    }
    Ok(name)
}

fn run_ops_fragment(res_name: &str, font: &EmbeddedFont, run: &TextRunSpec) -> String {
    if run.text.is_empty() || run.font_size <= 0.0 {
        return String::new();
    }
    let hex = font.hex_for(&run.text);
    if hex.is_empty() {
        return String::new();
    }
    let rad = run.angle_deg.to_radians();
    let (c, s) = (rad.cos(), rad.sin());
    let mut out = String::from("q\n");
    if let Some(gs) = &run.gs {
        out.push_str(&format!("/{gs} gs\n"));
    }
    out.push_str(&format!(
        "BT\n/{} {} Tf\n{} {} {} rg\n",
        res_name,
        fmt_f(run.font_size),
        fmt_f(run.color[0].clamp(0.0, 1.0)),
        fmt_f(run.color[1].clamp(0.0, 1.0)),
        fmt_f(run.color[2].clamp(0.0, 1.0)),
    ));
    if run.invisible {
        out.push_str("3 Tr\n");
    }
    if let Some(tw) = run.target_width {
        let mw = font.measure(&run.text, run.font_size);
        if tw > 0.0 && mw > 0.01 {
            let tz = (tw / mw * 100.0).clamp(5.0, 2000.0);
            out.push_str(&format!("{} Tz\n", fmt_f(tz)));
        }
    }
    out.push_str(&format!("{} {} {} {} {} {} Tm\n", fmt_f(c), fmt_f(s), fmt_f(-s), fmt_f(c), fmt_f(run.x), fmt_f(run.y)));
    out.push_str(&format!("<{hex}> Tj\nET\nQ\n"));
    out
}

pub fn build_text_ops(res_name: &str, font: &EmbeddedFont, runs: &[TextRunSpec]) -> Vec<u8> {
    let mut out = String::new();
    for run in runs {
        out.push_str(&run_ops_fragment(res_name, font, run));
    }
    out.into_bytes()
}

pub fn append_text_runs(doc: &mut Document, page_id: ObjectId, font: &EmbeddedFont, runs: &[TextRunSpec]) -> Result<usize> {
    if runs.is_empty() {
        return Ok(0);
    }
    let res_name = attach_font_to_page(doc, page_id, font)?;
    let mut total = 0usize;
    for chunk in runs.chunks(64) {
        let bytes = build_text_ops(&res_name, font, chunk);
        if bytes.is_empty() { continue; }
        doc.add_page_contents(page_id, bytes).map_err(|e| PdfError::msg(e.to_string()))?;
        total += chunk.len();
    }
    Ok(total)
}

pub fn collect_chars(texts: &[&str]) -> BTreeSet<char> {
    texts.iter().flat_map(|t| t.chars()).filter(|c| !c.is_control()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank_doc(pages: usize) -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let mut kids = Vec::new();
        for _ in 0..pages {
            let cid = doc.add_object(Stream::new(dictionary! {}, b"q Q".to_vec()));
            let pid = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => Object::Reference(pages_id),
                "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
                "Resources" => dictionary! {},
                "Contents" => Object::Reference(cid),
            });
            kids.push(Object::from(pid));
        }
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => pages as i64,
        }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        doc
    }

    #[test]
    fn embedded_font_is_small_and_has_cid_type0_structure() {
        let mut doc = blank_doc(1);
        let chars = collect_chars(&["中文排版测试 ABC 123，。！？"]);
        let ef = embed_cjk_font(&mut doc, &chars, None).unwrap();
        let pid = doc.get_pages()[&1];
        let name = attach_font_to_page(&mut doc, pid, &ef).unwrap();
        assert_eq!(name, "F_cjk");
        let runs = vec![TextRunSpec::plain("中文排版测试 ABC", 60.0, 700.0, 24.0, 0.0)];
        append_text_runs(&mut doc, pid, &ef, &runs).unwrap();

        // Find FontFile2 size to verify subsetting happened.
        let fdict = doc.get_object(ef.font_ref).unwrap().as_dict().unwrap();
        assert_eq!(fdict.get(b"Subtype").unwrap().as_name().unwrap(), b"Type0");
        let desc = fdict.get(b"DescendantFonts").unwrap().as_array().unwrap();
        assert_eq!(desc.len(), 1);
        let font_bytes = crate::save_to_bytes(&doc).unwrap();
        assert!(font_bytes.len() < 300_000, "document with 20-glyph subset must stay tiny, got {}", font_bytes.len());
    }

    #[test]
    fn text_ops_always_use_six_operand_tm_and_hex_gids() {
        let mut doc = blank_doc(1);
        let chars = collect_chars(&["中文测试，。 ABC"]);
        let ef = embed_cjk_font(&mut doc, &chars, None).unwrap();
        let mut r1 = TextRunSpec::plain("中文测试，。 ABC", 100.0, 200.0, 16.0, 0.2);
        r1.invisible = true;
        r1.target_width = Some(120.0);
        let pid = doc.get_pages()[&1];
        let gs = ensure_alpha_gs(&mut doc, pid, 0.5).unwrap();
        r1.gs = Some(gs);
        append_text_runs(&mut doc, pid, &ef, &[r1]).unwrap();
        let content = doc.get_page_content(pid);
        let text = String::from_utf8_lossy(&content);
        assert!(text.contains("1 0 0 1 100 200 Tm"), "Tm must have 6 operands: {text}");
        assert!(text.contains("3 Tr"), "invisible render mode must be emitted");
        assert!(text.contains("Tz\n"), "horizontal scale for OCR box fitting");
        assert!(text.contains("<") && text.contains("> Tj"), "glyphs must be hex encoded");
        assert!(!text.contains("(中文"), "raw non-ASCII literal strings forbidden");
        assert!(!text.contains("?"), "no question mark substitution allowed");
    }

    #[test]
    fn measure_widths_are_realistic_and_fallback_does_not_break() {
        let mut doc = blank_doc(1);
        let chars = collect_chars(&["中文 A "]);
        let ef = embed_cjk_font(&mut doc, &chars, None).unwrap();
        let cw = ef.measure("中", 20.0);
        let sw = ef.measure(" ", 20.0);
        assert!(cw > 15.0 && cw <= 22.0, "CJK width near em size: {cw}");
        assert!(sw > 2.0 && sw < cw, "space narrower than CJK: sw={sw} cw={cw}");
        // Unknown char falls back to space GID without emitting '?' ASCII.
        let hex = ef.hex_for("未包含字𠮷");
        assert!(!hex.is_empty());
    }
}
