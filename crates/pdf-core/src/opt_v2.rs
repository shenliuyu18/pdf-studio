//! Advanced image optimization: downsampling by max dimension, JPEG recompression, grayscale conversion,
//! metadata/JS cleanup. Safely skips unsupported filters/predictors/color spaces.

use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, RgbImage};
use lopdf::{dictionary, Document, Object, ObjectId, Stream};
use serde::{Deserialize, Serialize};
use std::io::Cursor;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptimizeV2Options {
    #[serde(default)]
    pub max_dim_px: Option<u32>,
    #[serde(default)]
    pub jpeg_quality: Option<u8>,
    #[serde(default)]
    pub grayscale: bool,
    #[serde(default)]
    pub clean_metadata: bool,
    #[serde(default)]
    pub clean_javascript: bool,
    #[serde(default)]
    pub compress_streams: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OptimizeV2Stats {
    pub total_images: usize,
    pub processed_images: usize,
    pub downsampled_images: usize,
    pub grayscale_converted: usize,
    pub skipped_images: usize,
}

fn decode_to_pixels(st: &lopdf::Stream, w: u32, h: u32, channels: usize) -> Option<Vec<u8>> {
    let filter_names: Vec<Vec<u8>> = match st.dict.get(b"Filter") {
        Err(_) => vec![],
        Ok(Object::Name(n)) => vec![n.clone()],
        Ok(Object::Array(arr)) => arr.iter().filter_map(|o| o.as_name().ok().map(|n| n.to_vec())).collect(),
        _ => return None,
    };
    if filter_names.len() > 1 { return None; }
    let expected = w as usize * h as usize * channels;
    match filter_names.first().map(|v| v.as_slice()) {
        None => {
            if st.content.len() == expected { Some(st.content.clone()) } else { None }
        }
        Some(b"DCTDecode") => {
            let img = image::load_from_memory(&st.content).ok()?;
            if channels == 1 { Some(img.to_luma8().into_raw()) } else { Some(img.to_rgb8().into_raw()) }
        }
        Some(b"FlateDecode") => {
            // lopdf 0.48 decode_filters already reverses TIFF/PNG predictors; bound memory to expected size.
            let raw = st.decompressed_content_with_limit(expected + 4096).ok()?;
            if raw.len() != expected { return None; }
            return Some(raw);
        }
        _ => None,
    }
}

fn resolve_color_channels(doc: &Document, st: &lopdf::Stream) -> Option<usize> {
    let cs = st.dict.get(b"ColorSpace").ok()?;
    let resolved = match cs {
        Object::Name(n) => Some(n.clone()),
        Object::Reference(r) => doc.get_object(*r).ok().and_then(|o| o.as_name().ok()).map(|n| n.to_vec()),
        _ => None,
    };
    let name = resolved?;
    match name.as_slice() {
        b"DeviceGray" | b"G" => Some(1),
        b"DeviceRGB" | b"RGB" => Some(3),
        _ => None,
    }
}

pub fn optimize_images_v2(doc: &mut Document, opts: &OptimizeV2Options) -> crate::Result<OptimizeV2Stats> {
    let quality = opts.jpeg_quality.unwrap_or(78).clamp(20, 95);
    let max_dim = opts.max_dim_px.unwrap_or(0);
    let mut ids = Vec::new();
    for (oid, obj) in &doc.objects {
        if let Ok(s) = obj.as_stream() {
            if s.dict.get(b"Subtype").ok().and_then(|o| o.as_name().ok()) == Some(b"Image".as_slice()) {
                ids.push(*oid);
            }
        }
    }
    let total = ids.len();
    let mut stats = OptimizeV2Stats { total_images: total, processed_images: 0, downsampled_images: 0, grayscale_converted: 0, skipped_images: 0 };

    for oid in ids {
        let Ok(st) = doc.get_object(oid).and_then(|o| o.as_stream()).cloned() else { stats.skipped_images += 1; continue };
        let bpc = st.dict.get(b"BitsPerComponent").ok().and_then(|o| o.as_i64().ok()).unwrap_or(8);
        let mask = st.dict.get(b"ImageMask").ok().and_then(|o| o.as_bool().ok()).unwrap_or(false);
        if bpc != 8 || mask { stats.skipped_images += 1; continue; }
        let w = st.dict.get(b"Width").ok().and_then(|o| o.as_i64().ok()).unwrap_or(0).max(0) as u32;
        let h = st.dict.get(b"Height").ok().and_then(|o| o.as_i64().ok()).unwrap_or(0).max(0) as u32;
        if w == 0 || h == 0 { stats.skipped_images += 1; continue; }
        let Some(orig_ch) = resolve_color_channels(doc, &st) else { stats.skipped_images += 1; continue; };

        // Skip re-encode if neither downsample nor grayscale nor jpeg conversion requested and already DCTDecode.
        let cur_filter_dct = matches!(st.dict.get(b"Filter"), Ok(Object::Name(n)) if n.as_slice() == b"DCTDecode");
        let needs_resize = max_dim > 0 && w.max(h) > max_dim;
        if !needs_resize && !opts.grayscale && (cur_filter_dct || opts.jpeg_quality.is_none()) {
            // Already JPEG and nothing requested on it -> leave untouched.
            stats.skipped_images += 1;
            continue;
        }

        let Some(pixels) = decode_to_pixels(&st, w, h, orig_ch) else { stats.skipped_images += 1; continue };

        // Build RGB working image (convert gray to RGB if needed for resize simplicity).
        let mut rgb: RgbImage = if orig_ch == 1 {
            RgbImage::from_fn(w, h, |x, y| {
                let v = pixels[(y * w + x) as usize];
                image::Rgb([v, v, v])
            })
        } else {
            match RgbImage::from_raw(w, h, pixels) {
                Some(b) => b,
                None => { stats.skipped_images += 1; continue; }
            }
        };
        let (mut nw, mut nh) = (w, h);
        if needs_resize {
            let sc = max_dim as f32 / w.max(h) as f32;
            nw = ((w as f32 * sc).round() as u32).max(1);
            nh = ((h as f32 * sc).round() as u32).max(1);
            rgb = image::imageops::resize(&rgb, nw, nh, image::imageops::FilterType::Triangle);
            stats.downsampled_images += 1;
        }

        let jpeg_bytes = if opts.grayscale {
            let luma = image::DynamicImage::ImageRgb8(rgb.clone()).to_luma8();
            let mut buf = Vec::new();
            JpegEncoder::new_with_quality(&mut buf, quality)
                .encode(&luma.into_raw(), nw, nh, ExtendedColorType::L8)
                .map_err(|e| crate::PdfError::msg(format!("JPEG 编码失败: {e}")))?;
            stats.grayscale_converted += 1;
            buf
        } else {
            let mut buf = Vec::new();
            JpegEncoder::new_with_quality(&mut buf, quality)
                .encode(&rgb.into_raw(), nw, nh, ExtendedColorType::Rgb8)
                .map_err(|e| crate::PdfError::msg(format!("JPEG 编码失败: {e}")))?;
            buf
        };

        let mut dict = dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => nw as i64,
            "Height" => nh as i64,
            "ColorSpace" => if opts.grayscale { "DeviceGray" } else { "DeviceRGB" },
            "BitsPerComponent" => 8i64,
            "Filter" => "DCTDecode",
        };
        // Preserve soft mask and metadata reference if present.
        for k in [b"SMask".as_slice(), b"Intent"] {
            if let Ok(v) = st.dict.get(k) { dict.set(k, v.clone()); }
        }
        doc.objects.insert(oid, Object::Stream(Stream::new(dict, jpeg_bytes)));
        stats.processed_images += 1;
    }

    if opts.clean_javascript {
        crate::pdfa::remove_javascript(doc);
    }
    if opts.clean_metadata {
        crate::pro_edit::sanitize_structure(doc, &crate::pro_edit::SanitizeOptions {
            clear_metadata: true, remove_outline: false, remove_javascript: true, remove_attachments: false,
        });
    }
    if opts.compress_streams {
        doc.compress();
        doc.prune_objects();
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_downsample_and_jpeg_recompress_reduces_dimensions_and_preserves_pdf() {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let (w, h) = (200u32, 120u32);
        let mut pixels = Vec::new();
        for y in 0..h {
            for x in 0..w {
                pixels.push(((x * 73 + y * 151 + (x * y) % 97) % 251) as u8); pixels.push(((x * 131 + y * 47) % 249) as u8); pixels.push(((x ^ y) * 59 % 245) as u8);
            }
        }
        let mut ist = Stream::new(dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => w as i64, "Height" => h as i64,
            "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8i64,
        }, pixels);
        ist.compress().unwrap();
        let iid = doc.add_object(Object::Stream(ist));
        let content = "q 200 0 0 120 10 600 cm /Im1 Do Q";
        let cid = doc.add_object(Stream::new(dictionary! {}, content.as_bytes().to_vec()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Im1" => Object::Reference(iid) } },
            "Contents" => Object::Reference(cid),
        });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::from(pid)], "Count" => 1 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);

        let before = crate::save_to_bytes(&doc).unwrap();
        let st = optimize_images_v2(&mut doc, &OptimizeV2Options {
            max_dim_px: Some(100), jpeg_quality: Some(70), grayscale: true,
            clean_metadata: false, clean_javascript: false, compress_streams: true,
        }).unwrap();
        assert_eq!(st.processed_images, 1, "image processed");
        assert_eq!(st.downsampled_images, 1);
        assert_eq!(st.grayscale_converted, 1);
        let after = crate::save_to_bytes(&doc).unwrap();
        let reloaded = crate::load(&after).unwrap();
        let ns = reloaded.get_object(iid).unwrap().as_stream().unwrap();
        assert_eq!(ns.dict.get(b"Width").unwrap().as_i64().unwrap(), 100);
        assert_eq!(ns.dict.get(b"Height").unwrap().as_i64().unwrap(), 60);
        assert_eq!(ns.dict.get(b"ColorSpace").unwrap().as_name().unwrap(), b"DeviceGray");
        assert!(after.len() < before.len(), "compressed smaller: {before:?} -> {after:?}");
        // Verify JPEG stream itself decodes with image crate
        let img = image::load_from_memory(&ns.content).unwrap();
        assert_eq!(img.width(), 100);
    }
}
