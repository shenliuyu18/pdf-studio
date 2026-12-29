//! PDF/A-2b rule-based conversion (sRGB ICC OutputIntent + pdfaid XMP + JS removal) and font embedding audit.
//! Honest scope: rule-based conversion and self-check, NOT a commercial ISO certification engine.

use lopdf::{dictionary, Document, Object, ObjectId};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

fn esc_xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub const SRGB_ICC_V2: &[u8] = include_bytes!("../assets/srgb-v2.icc");

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PdfaApplyInfo {
    pub icc_bytes: usize,
    pub removed_js: usize,
    pub unembedded_fonts: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FontEmbeddingSummary {
    pub total_fonts: usize,
    pub embedded_count: usize,
    pub unembedded_names: Vec<String>,
}

fn resolve<'a>(doc: &'a Document, o: &'a Object) -> Option<&'a Object> {
    match o {
        Object::Reference(r) => doc.get_object(*r).ok(),
        other => Some(other),
    }
}

fn resolve_dict(doc: &Document, o: &Object) -> Option<lopdf::Dictionary> {
    resolve(doc, o)?.as_dict().ok().cloned()
}

fn has_font_file(doc: &Document, font_dict: &lopdf::Dictionary) -> bool {
    let fd = font_dict.get(b"FontDescriptor").ok().and_then(|o| resolve_dict(doc, o));
    if let Some(d) = fd {
        for k in [b"FontFile".as_slice(), b"FontFile2", b"FontFile3"] {
            if d.get(k).is_ok() { return true; }
        }
    }
    false
}

fn font_embedded(doc: &Document, fd: &lopdf::Dictionary) -> bool {
    let sub = fd.get(b"Subtype").ok().and_then(|o| o.as_name().ok()).unwrap_or(b"");
    if sub == b"Type3" { return true; }
    if sub == b"Type0" {
        if let Some(arr) = fd.get(b"DescendantFonts").ok().and_then(|o| resolve(doc, o)).and_then(|o| o.as_array().ok()) {
            if let Some(first) = arr.first().and_then(|o| resolve_dict(doc, o)) {
                return has_font_file(doc, &first);
            }
        }
        return false;
    }
    has_font_file(doc, fd)
}

pub fn collect_font_dicts(doc: &Document) -> BTreeMap<ObjectId, lopdf::Dictionary> {
    let mut map: BTreeMap<ObjectId, lopdf::Dictionary> = BTreeMap::new();
    for (_, pid) in doc.get_pages() {
        let mut cur = Some(pid);
        let mut res_dict: Option<lopdf::Dictionary> = None;
        let mut hops = 0;
        while let Some(id) = cur {
            if hops > 10 { break; }
            hops += 1;
            let Ok(Object::Dictionary(d)) = doc.get_object(id) else { break };
            if let Ok(r) = d.get(b"Resources") {
                if let Some(rd) = resolve_dict(doc, r) { res_dict = Some(rd); break; }
            }
            cur = d.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
        }
        let Some(res) = res_dict else { continue };
        if let Some(fonts) = res.get(b"Font").ok().and_then(|o| resolve_dict(doc, o)) {
            for (_, fval) in fonts.iter() {
                if let Ok(fid) = fval.as_reference() {
                    if let Some(fd) = resolve_dict(doc, fval) { map.entry(fid).or_insert(fd); }
                }
            }
        }
    }
    // Also AcroForm default resource fonts.
    if let Ok(cat) = doc.catalog() {
        if let Some(acro) = cat.get(b"AcroForm").ok().and_then(|o| resolve_dict(doc, o)) {
            if let Some(dr) = acro.get(b"DR").ok().and_then(|o| resolve_dict(doc, o)) {
                if let Some(fonts) = dr.get(b"Font").ok().and_then(|o| resolve_dict(doc, o)) {
                    for (_, fval) in fonts.iter() {
                        if let Ok(fid) = fval.as_reference() {
                            if let Some(fd) = resolve_dict(doc, fval) { map.entry(fid).or_insert(fd); }
                        }
                    }
                }
            }
        }
    }
    map
}

pub fn font_embedding_summary(doc: &Document) -> FontEmbeddingSummary {
    let map = collect_font_dicts(doc);
    let mut unembedded = BTreeSet::new();
    let mut embedded = 0usize;
    for (_, fd) in &map {
        if font_embedded(doc, fd) {
            embedded += 1;
        } else {
            let name = fd.get(b"BaseFont").ok().and_then(|o| o.as_name().ok())
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_else(|| "未命名字体".into());
            unembedded.insert(name);
        }
    }
    FontEmbeddingSummary { total_fonts: map.len(), embedded_count: embedded, unembedded_names: unembedded.into_iter().collect() }
}

/// Remove JavaScript actions, field/widget AA triggers and JS OpenAction from document; prune orphans.
pub fn remove_javascript(doc: &mut Document) -> usize {
    let mut removed = 0usize;
    // Identify JavaScript action ObjectIds to also strip /A pointing to them.
    let mut js_action_ids: BTreeSet<ObjectId> = BTreeSet::new();
    for (oid, obj) in &doc.objects {
        if let Ok(d) = obj.as_dict() {
            if d.get(b"S").ok().and_then(|o| o.as_name().ok()) == Some(b"JavaScript".as_slice()) {
                js_action_ids.insert(*oid);
            }
        }
    }

    if let Ok(cat) = doc.catalog().cloned() {
        let mut new_cat = cat.clone();
        // Names -> remove JavaScript subtree entry
        if let Ok(names_o) = cat.get(b"Names") {
            if let Some(mut nd) = resolve_dict(doc, names_o) {
                if nd.get(b"JavaScript").is_ok() { nd.remove(b"JavaScript"); removed += 1; }
                match names_o {
                    Object::Reference(nid) => { doc.objects.insert(*nid, Object::Dictionary(nd)); }
                    _ => { new_cat.set("Names", Object::Dictionary(nd)); }
                }
            }
        }
        if cat.get(b"AA").is_ok() { new_cat.remove(b"AA"); removed += 1; }
        if let Ok(oa) = cat.get(b"OpenAction") {
            let is_js = oa.as_reference().ok().map(|r| js_action_ids.contains(&r)).unwrap_or(false)
                || resolve_dict(doc, oa).map(|d| d.get(b"S").ok().and_then(|s| s.as_name().ok()) == Some(b"JavaScript".as_slice())).unwrap_or(false);
            if is_js { new_cat.remove(b"OpenAction"); removed += 1; }
        }
        doc.catalog_mut().map(|c| *c = new_cat).ok();
    }

    // Remove /AA and JS /A references on widget/field/page dicts.
    let mut keys_aa: Vec<ObjectId> = Vec::new();
    for (oid, obj) in &doc.objects {
        if let Ok(d) = obj.as_dict() {
            if d.get(b"AA").is_ok() { keys_aa.push(*oid); }
        }
    }
    for oid in keys_aa {
        if let Ok(Object::Dictionary(d)) = doc.get_object_mut(oid) {
            d.remove(b"AA");
            removed += 1;
        }
    }
    // Remove /A on fields/widgets when it points to a JS action (keep link GoTo/URI actions).
    let mut a_refs: Vec<(ObjectId, Object)> = Vec::new();
    for (oid, obj) in &doc.objects {
        if let Ok(d) = obj.as_dict() {
            if let Ok(a) = d.get(b"A") {
                let target_js = a.as_reference().ok().map(|r| js_action_ids.contains(&r)).unwrap_or(false)
                    || resolve_dict(doc, a).map(|ad| ad.get(b"S").ok().and_then(|s| s.as_name().ok()) == Some(b"JavaScript".as_slice())).unwrap_or(false);
                if target_js { a_refs.push((*oid, a.clone())); }
            }
        }
    }
    for (oid, _) in a_refs {
        if let Ok(Object::Dictionary(d)) = doc.get_object_mut(oid) {
            let is_widget_or_field = d.get(b"FT").is_ok() || d.get(b"Parent").is_ok() || d.get(b"Subtype").ok().and_then(|s| s.as_name().ok()) == Some(b"Widget".as_slice());
            if is_widget_or_field { d.remove(b"A"); removed += 1; }
        }
    }
    doc.prune_objects();
    removed
}

pub fn apply_pdfa2b_rules(doc: &mut Document, title: &str) -> crate::Result<PdfaApplyInfo> {
    if doc.is_encrypted() {
        return Err(crate::PdfError::msg("请先移除加密再转换为 PDF/A（可先使用「移除密码」工具）"));
    }
    let removed_js = remove_javascript(doc);
    let title_esc = esc_xml(title);
    let xmp = format!(
        r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/">
   <pdfaid:part>2</pdfaid:part>
   <pdfaid:conformance>B</pdfaid:conformance>
  </rdf:Description>
  <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xmp="http://ns.adobe.com/xap/1.0/">
   <dc:title><rdf:Alt><rdf:li xml:lang="x-default">{}</rdf:li></rdf:Alt></dc:title>
   <xmp:CreatorTool>PDF Studio (rule-based PDF/A-2b)</xmp:CreatorTool>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#,
        title_esc
    );
    let meta_id = doc.add_object(lopdf::Stream::new(
        dictionary! { "Type" => "Metadata", "Subtype" => "XML" },
        xmp.into_bytes(),
    ));
    let icc_id = doc.add_object(lopdf::Stream::new(
        dictionary! { "N" => 3i64, "Alternate" => "DeviceRGB" },
        SRGB_ICC_V2.to_vec(),
    ));
    let oi_id = doc.add_object(dictionary! {
        "Type" => "OutputIntent",
        "S" => "GTS_PDFA1",
        "OutputConditionIdentifier" => Object::string_literal("sRGB IEC61966-2.1"),
        "Info" => Object::string_literal("sRGB IEC61966-2.1"),
        "RegistryName" => Object::string_literal("http://www.color.org"),
        "DestOutputProfile" => Object::Reference(icc_id),
    });
    doc.catalog_mut()?.set("Metadata", Object::Reference(meta_id));
    doc.catalog_mut()?.set("OutputIntents", vec![Object::Reference(oi_id)]);
    doc.version = "1.7".to_string();
    let fonts = font_embedding_summary(doc);
    Ok(PdfaApplyInfo {
        icc_bytes: SRGB_ICC_V2.len(),
        removed_js,
        unembedded_fonts: fonts.unembedded_names,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::Stream;

    fn base_doc() -> Document {
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let f1 = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
        let cid = doc.add_object(Stream::new(dictionary! {}, b"BT /F1 12 Tf 72 700 Td (Hi) Tj ET".to_vec()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => Object::Reference(f1) } },
            "Contents" => Object::Reference(cid),
        });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::from(pid)], "Count" => 1 }));
        let js = doc.add_object(dictionary! { "S" => "JavaScript", "JS" => Object::string_literal("app.alert(1)") });
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id, "OpenAction" => Object::Reference(js) });
        doc.trailer.set("Root", cat);
        doc
    }

    #[test]
    fn pdfa2b_embeds_real_icc_stream_and_removes_js_and_xmp_conformance_b() {
        let mut doc = base_doc();
        let info = apply_pdfa2b_rules(&mut doc, "报告 & 测试").unwrap();
        assert!(info.removed_js >= 1, "OpenAction JS removed");
        let d = crate::load(&crate::save_to_bytes(&doc).unwrap()).unwrap();
        let cat = d.catalog().unwrap();
        assert!(cat.get(b"OpenAction").is_err(), "JS OpenAction removed");
        let ois = cat.get(b"OutputIntents").unwrap().as_array().unwrap();
        let oi = d.get_object(ois[0].as_reference().unwrap()).unwrap().as_dict().unwrap();
        let icc_ref = oi.get(b"DestOutputProfile").unwrap().as_reference().unwrap();
        let st = d.get_object(icc_ref).unwrap().as_stream().unwrap();
        assert_eq!(st.dict.get(b"N").unwrap().as_i64().unwrap(), 3);
        assert_eq!(st.content.len(), SRGB_ICC_V2.len());
        assert_eq!(&st.content[0..4], &(SRGB_ICC_V2.len() as u32).to_be_bytes(), "valid ICC header profile size");
        let mref = cat.get(b"Metadata").unwrap().as_reference().unwrap();
        let ms = d.get_object(mref).unwrap().as_stream().unwrap();
        let xml = String::from_utf8_lossy(&ms.content);
        assert!(xml.contains("<pdfaid:conformance>B</pdfaid:conformance>") && xml.contains("报告 &amp; 测试"));
        // Unembedded Helvetica should be honestly reported in font summary.
        let fs = font_embedding_summary(&d);
        assert!(fs.unembedded_names.iter().any(|n| n.contains("Helvetica")));
    }

    #[test]
    fn icc_profile_header_is_valid_srgb_v2_acsp() {
        assert_eq!(&SRGB_ICC_V2[36..40], b"acsp");
        assert_eq!(&SRGB_ICC_V2[16..20], b"RGB ");
        let sz = u32::from_be_bytes([SRGB_ICC_V2[0], SRGB_ICC_V2[1], SRGB_ICC_V2[2], SRGB_ICC_V2[3]]) as usize;
        assert_eq!(sz, SRGB_ICC_V2.len());
    }
}
