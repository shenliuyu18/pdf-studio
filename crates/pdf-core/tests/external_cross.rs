//! Optional external cross-verification harness (run only when PDF_STUDIO_EXT_DIR is set by scripts).
//! CI runs this as an immediate no-op when the environment variable is absent.

use lopdf::Object;
use pdf_core::pades::{extract_byte_range_signed_content, load_rsa_private_key_from_pkcs1_der, sign_with_rsa_private_key, verify_pades_signatures, PadesSignOptions};
use pdf_core::{linearize, tsa};

fn outer_der_len(b: &[u8]) -> usize {
    if b.len() < 2 { return b.len(); }
    if b[1] & 0x80 == 0 { return (2 + b[1] as usize).min(b.len()); }
    let nb = (b[1] & 0x7f) as usize;
    let mut l = 0usize;
    for i in 0..nb { l = (l << 8) | b[2 + i] as usize; }
    (2 + nb + l).min(b.len())
}

fn latest_sig_cms_and_region(pdf: &[u8]) -> (Vec<u8>, Vec<u8>, Vec<u64>) {
    let doc = pdf_core::load(pdf).unwrap();
    let mut best: Option<(Vec<u64>, Vec<u8>)> = None;
    for obj in doc.objects.values() {
        if let Ok(d) = obj.as_dict() {
            if d.get(b"Type").ok().and_then(|t| t.as_name().ok()) != Some(b"Sig") { continue; }
            if let Ok(Object::Array(a)) = d.get(b"ByteRange") {
                let br: Vec<u64> = a.iter().filter_map(|x| x.as_i64().ok().map(|v| v as u64)).collect();
                if br.len() == 4 {
                    if let Ok(Object::String(bytes, _)) = d.get(b"Contents") {
                        let cms = bytes[..outer_der_len(bytes)].to_vec();
                        if best.as_ref().map(|(old, _)| br[2] + br[3] >= old[2] + old[3]).unwrap_or(true) {
                            best = Some((br, cms));
                        }
                    }
                }
            }
        }
    }
    let (br, cms) = best.expect("expected signature dict");
    let region = extract_byte_range_signed_content(pdf, &br).unwrap();
    (cms, region, br)
}

#[test]
fn external_cross_verification_driver() {
    let Ok(dir) = std::env::var("PDF_STUDIO_EXT_DIR") else { return };
    let root = std::path::PathBuf::from(dir);
    let out = root.join("out");
    std::fs::create_dir_all(&out).unwrap();

    let cert = std::fs::read(root.join("signer.der")).unwrap();
    let key = load_rsa_private_key_from_pkcs1_der(&std::fs::read(root.join("signer_pkcs1.der")).unwrap()).unwrap();
    let base = std::fs::read(root.join("base.pdf")).unwrap();
    let tsa_url = std::fs::read_to_string(root.join("tsa_url.txt")).unwrap().trim().to_string();

    // 1. B-B baseline
    let bb = sign_with_rsa_private_key(&base, &cert, &PadesSignOptions { signer_name: "External Signer".into(), ..Default::default() }, &key).unwrap();
    std::fs::write(out.join("signed_bb.pdf"), &bb.pdf).unwrap();
    let (bb_cms, bb_region, _) = latest_sig_cms_and_region(&bb.pdf);
    std::fs::write(out.join("bb_cms.der"), &bb_cms).unwrap();
    std::fs::write(out.join("bb_region.bin"), &bb_region).unwrap();
    assert!(verify_pades_signatures(&bb.pdf).into_iter().all(|s| s.overall_valid));

    // 2. PAdES B-T via real OpenSSL TSA over HTTP (uses pure Rust TcpStream HTTP on 127.0.0.1)
    let (bt_pdf, bt_tv) = tsa::embed_tst_into_cades_signature(&bb.pdf, |sig_val| {
        tsa::fetch_timestamp_token_for_data(&tsa_url, sig_val, 20_000)
    }).expect("B-T embed failed");
    assert!(bt_tv.valid, "embedded TST token self-verification failed");
    std::fs::write(out.join("signed_bt.pdf"), &bt_pdf).unwrap();

    let (bt_cms, bt_region, _) = latest_sig_cms_and_region(&bt_pdf);
    std::fs::write(out.join("bt_cms.der"), &bt_cms).unwrap();
    std::fs::write(out.join("bt_region.bin"), &bt_region).unwrap();
    let bt_tokens = tsa::extract_timestamp_tokens_from_cms(&bt_cms);
    assert!(!bt_tokens.is_empty(), "expected id-signature-time-stamp unsigned attr token");
    std::fs::write(out.join("bt_token.der"), &bt_tokens[0]).unwrap();
    let sig_val = tsa::extract_cms_signature_value(&bt_cms).unwrap();
    std::fs::write(out.join("bt_sigval.bin"), &sig_val).unwrap();

    let v_bb = verify_pades_signatures(&bt_pdf);
    assert_eq!(v_bb.len(), 1);
    assert!(v_bb[0].overall_valid && v_bb[0].has_timestamp && v_bb[0].timestamp_valid, "CAdES B-B signature broken by B-T embedding: {:?}", v_bb);

    // 3. LTV /DSS with extra certs & optional pre-supplied CRL DER
    let pre_crls: Vec<Vec<u8>> = if let Ok(crl) = std::fs::read(root.join("crl.der")) { vec![crl] } else { vec![] };
    let (ltv_pdf, ncerts, ncrls) = tsa::add_ltv_dss_incremental(&bt_pdf, std::slice::from_ref(&cert), &pre_crls, false).expect("LTV failed");
    assert!(ncerts >= 1);
    std::fs::write(out.join("signed_ltv.pdf"), &ltv_pdf).unwrap();

    // 4. Document timestamp (/SubFilter /ETSI.RFC3161) over latest ByteRange region via real OpenSSL TSA
    let (dts_pdf, dts_tv) = tsa::add_doc_timestamp_incremental(&ltv_pdf, |region| {
        tsa::fetch_timestamp_token_for_data(&tsa_url, region, 20_000)
    }).expect("DocTimeStamp failed");
    assert!(dts_tv.valid);
    std::fs::write(out.join("signed_dts.pdf"), &dts_pdf).unwrap();

    let doc = pdf_core::load(&dts_pdf).unwrap();
    let mut best_br: Vec<u64> = Vec::new();
    for obj in doc.objects.values() {
        if let Ok(d) = obj.as_dict() {
            if d.get(b"SubFilter").ok().and_then(|s| s.as_name().ok()) == Some(b"ETSI.RFC3161") {
                if let Ok(Object::Array(a)) = d.get(b"ByteRange") {
                    let br: Vec<u64> = a.iter().filter_map(|x| x.as_i64().ok().map(|v| v as u64)).collect();
                    if best_br.is_empty() || br[2] + br[3] > best_br[2] + best_br[3] { best_br = br; }
                    if let Ok(Object::String(bytes, _)) = d.get(b"Contents") {
                        std::fs::write(out.join("dts_token.der"), &bytes[..outer_der_len(bytes)]).unwrap();
                    }
                }
            }
        }
    }
    let dts_region = extract_byte_range_signed_content(&dts_pdf, &best_br).unwrap();
    std::fs::write(out.join("dts_region.bin"), &dts_region).unwrap();

    let all_v = verify_pades_signatures(&dts_pdf);
    assert_eq!(all_v.len(), 2);
    assert!(all_v.iter().all(|s| s.overall_valid), "final signature+timestamp verification failed: {:?}", all_v);

    // 5. Linearization outputs for external qpdf/pdfinfo/PyMuPDF verification
    let lin_dir = root.join("lin_inputs");
    let lin_out = root.join("lin_out");
    std::fs::create_dir_all(&lin_out).unwrap();
    if lin_dir.is_dir() {
        let mut entries: Vec<_> = std::fs::read_dir(&lin_dir).unwrap().map(|e| e.unwrap().path()).collect();
        entries.sort();
        for p in entries {
            if p.extension().and_then(|s| s.to_str()).map(|s| s.eq_ignore_ascii_case("pdf")) != Some(true) { continue; }
            let raw = std::fs::read(&p).unwrap();
            let lin = linearize::linearize_pdf_bytes(&raw).expect("linearize failed on fixture");
            std::fs::write(lin_out.join(p.file_name().unwrap()), &lin).unwrap();
        }
    }

    println!("EXTERNAL_CROSS_DRIVER_OK certs={} crls={} out={}", ncerts, ncrls, out.display());
}
