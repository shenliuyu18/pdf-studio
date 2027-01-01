//! PAdES B-B embedded PDF signatures (`/SubFilter /ETSI.CAdES.detached`) with RFC 5652 CMS SignedData DER,
//! fixed-width ByteRange incremental updates preserving original PDF bytes, DocMDP, CJK appearance stream,
//! and full pure-Rust mathematical verification (RSA PKCS#1 v1.5 SHA-256 + ByteRange digest + SCV2 cert hash).

use lopdf::{dictionary, Document, Object, ObjectId, Stream, StringFormat, Writer};
use rsa::pkcs1::{DecodeRsaPrivateKey, DecodeRsaPublicKey};
use rsa::pkcs1v15::Pkcs1v15Sign;
use rsa::{RsaPrivateKey, RsaPublicKey};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};

const OID_SIGNED_DATA: &str = "1.2.840.113549.1.7.2";
const OID_DATA: &str = "1.2.840.113549.1.7.1";
const OID_SHA256: &str = "2.16.840.1.101.3.4.2.1";
const OID_SHA256_RSA: &str = "1.2.840.113549.1.1.11";
const OID_RSA_ENC: &str = "1.2.840.113549.1.1.1";
const OID_CONTENT_TYPE: &str = "1.2.840.113549.1.9.3";
const OID_MESSAGE_DIGEST: &str = "1.2.840.113549.1.9.4";
const OID_SIGNING_TIME: &str = "1.2.840.113549.1.9.5";
const OID_SIGNING_CERT_V2: &str = "1.2.840.113549.1.9.16.2.47";
const OID_CN: &str = "2.5.4.3";
const OID_SUBJECT_KEY_IDENTIFIER: &str = "2.5.29.14";

fn pdf_string_obj(s: &str) -> Object {
    let mut b = vec![0xFE, 0xFF];
    for u in s.encode_utf16() { b.extend_from_slice(&u.to_be_bytes()); }
    Object::String(b, StringFormat::Literal)
}

fn pdf_string_str(o: &Object) -> String {
    lopdf::decode_text_string(o).unwrap_or_else(|_| String::from_utf8_lossy(o.as_str().unwrap_or(&[])).into_owned())
}

// ------------------------------------------------------------------ DER primitives

fn der_len(n: usize) -> Vec<u8> {
    if n < 128 { return vec![n as u8]; }
    let bytes = (n as u64).to_be_bytes();
    let first_nz = bytes.iter().position(|b| *b != 0).unwrap_or(7);
    let mut out = Vec::new();
    out.push(0x80 | ((8 - first_nz) as u8));
    out.extend_from_slice(&bytes[first_nz..]);
    out
}

pub(crate) fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + 9 + body.len());
    out.push(tag);
    out.extend_from_slice(&der_len(body.len()));
    out.extend_from_slice(body);
    out
}

pub(crate) fn concat(parts: &[Vec<u8>]) -> Vec<u8> {
    let cap: usize = parts.iter().map(|p| p.len()).sum();
    let mut out = Vec::with_capacity(cap);
    for p in parts { out.extend_from_slice(p); }
    out
}

pub(crate) fn seq(parts: &[Vec<u8>]) -> Vec<u8> { tlv(0x30, &concat(parts)) }

pub(crate) fn set_of_sorted(mut items: Vec<Vec<u8>>) -> Vec<u8> {
    items.sort_by(|a, b| a.as_slice().cmp(b.as_slice()));
    tlv(0x31, &concat(&items))
}

fn base128(mut v: u64) -> Vec<u8> {
    let mut stack = Vec::new();
    stack.push((v & 0x7f) as u8);
    v >>= 7;
    while v > 0 {
        stack.push(((v & 0x7f) as u8) | 0x80);
        v >>= 7;
    }
    stack.reverse();
    stack
}

pub(crate) fn der_oid(dotted: &str) -> Vec<u8> {
    let arcs: Vec<u64> = dotted.split('.').filter_map(|x| x.parse().ok()).collect();
    let mut body = Vec::new();
    if arcs.len() >= 2 {
        body.extend_from_slice(&base128(arcs[0] * 40 + arcs[1]));
        for a in &arcs[2..] { body.extend_from_slice(&base128(*a)); }
    }
    tlv(0x06, &body)
}

pub(crate) fn oid_content(dotted: &str) -> Vec<u8> {
    let t = der_oid(dotted);
    let (_, body) = parse_first(&t).map(|v| (v.tag, v.body)).unwrap_or((0x06, &t[2..]));
    body.to_vec()
}

pub(crate) fn der_null() -> Vec<u8> { vec![0x05, 0x00] }
pub(crate) fn alg_id_sha256() -> Vec<u8> { seq(&[der_oid(OID_SHA256), der_null()]) }
pub(crate) fn alg_id_sha256_rsa() -> Vec<u8> { seq(&[der_oid(OID_SHA256_RSA), der_null()]) }
pub(crate) fn der_octet(b: &[u8]) -> Vec<u8> { tlv(0x04, b) }
fn der_utf8(s: &str) -> Vec<u8> { tlv(0x0C, s.as_bytes()) }

pub(crate) fn der_int_u64(v: u64) -> Vec<u8> {
    if v == 0 { return vec![0x02, 0x01, 0x00]; }
    let b = v.to_be_bytes();
    let first = b.iter().position(|x| *x != 0).unwrap_or(7);
    let mut body = b[first..].to_vec();
    if body[0] & 0x80 != 0 { body.insert(0, 0); }
    tlv(0x02, &body)
}

fn civil_from_days(days_since_epoch: i64) -> (i64, i64, i64) {
    let z = days_since_epoch + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub(crate) fn format_utc_compact(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86400);
    let secs_day = unix_secs.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    let hh = secs_day / 3600;
    let mm = (secs_day % 3600) / 60;
    let ss = secs_day % 60;
    format!("{:04}{:02}{:02}{:02}{:02}{:02}Z", y, m, d, hh, mm, ss)
}

pub(crate) fn der_utctime(unix_secs: i64) -> Vec<u8> {
    let full = format_utc_compact(unix_secs);
    let yy = &full[2..4];
    tlv(0x17, format!("{yy}{}", &full[4..]).as_bytes())
}

fn pdf_date_from_unix(unix_secs: i64) -> String {
    format!("D:{}+00'00'", format_utc_compact(unix_secs).trim_end_matches('Z'))
}

// ------------------------------------------------------------------ TLV reader

#[derive(Clone, Copy, Debug)]
pub struct TlvView<'a> {
    pub tag: u8,
    pub raw: &'a [u8],
    pub body: &'a [u8],
}

pub(crate) fn read_tlv_at<'a>(input: &'a [u8], pos: &mut usize) -> Result<TlvView<'a>, String> {
    if *pos + 2 > input.len() { return Err("DER TLV 截断".into()); }
    let start = *pos;
    let tag = input[start];
    let first_len = input[start + 1];
    *pos += 2;
    let len = if first_len & 0x80 == 0 { first_len as usize } else {
        let nb = (first_len & 0x7f) as usize;
        if nb == 0 || nb > 8 || *pos + nb > input.len() { return Err("DER 长度字段非法".into()); }
        let mut v = 0usize;
        for i in 0..nb { v = (v << 8) | (input[*pos + i] as usize); }
        *pos += nb;
        v
    };
    if *pos + len > input.len() { return Err("DER 内容超出输入范围".into()); }
    let body = &input[*pos..*pos + len];
    *pos += len;
    Ok(TlvView { tag, raw: &input[start..*pos], body })
}

pub(crate) fn parse_first(input: &[u8]) -> Result<TlvView<'_>, String> {
    let mut p = 0;
    read_tlv_at(input, &mut p)
}

pub(crate) fn children_of(body: &[u8]) -> Result<Vec<TlvView<'_>>, String> {
    let mut out = Vec::new();
    let mut p = 0usize;
    while p < body.len() {
        out.push(read_tlv_at(body, &mut p)?);
    }
    Ok(out)
}

// ------------------------------------------------------------------ X.509 helpers (minimal DER walk)

fn tbs_children(cert_der: &[u8]) -> Result<(Vec<u8>, Vec<TlvView<'_>>, Vec<Vec<u8>>), String> {
    // Returns (tbs_body_owned? can't own & return borrow of cert_der without lifetime complexity) — inline walker below.
    let cert_seq = parse_first(cert_der)?;
    let top = children_of(cert_seq.body)?;
    if top.is_empty() || top[0].tag != 0x30 { return Err("证书外层结构非 SEQUENCE".into()); }
    let tbs = &top[0];
    let tbs_kids = children_of(tbs.body)?;
    let raw_vec: Vec<Vec<u8>> = tbs_kids.iter().map(|k| k.raw.to_vec()).collect();
    Ok((tbs.body.to_vec(), tbs_kids, raw_vec))
}

pub fn cert_issuer_and_serial(cert_der: &[u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
    let (_, kids, _) = tbs_children(cert_der)?;
    let i = if kids.first().map(|k| k.tag) == Some(0xA0) { 1 } else { 0 };
    if kids.len() < i + 3 { return Err("证书 TBS 字段不足".into()); }
    let serial_raw = kids[i].raw.to_vec();
    let issuer_raw = kids[i + 2].raw.to_vec();
    Ok((issuer_raw, serial_raw))
}

pub fn cert_subject_cn(cert_der: &[u8]) -> String {
    let (_, kids, _) = tbs_children(cert_der).unwrap_or((Vec::new(), Vec::new(), Vec::new()));
    let i = if kids.first().map(|k| k.tag) == Some(0xA0) { 1 } else { 0 };
    let subject_raw: Vec<u8> = kids.get(i + 4).map(|k| k.raw.to_vec()).unwrap_or_default();
    find_oid_value_string(&subject_raw, OID_CN).unwrap_or_default()
}

fn decode_asn1_string(t: TlvView<'_>) -> String {
    match t.tag {
        0x0C | 0x13 | 0x14 | 0x16 | 0x12 => String::from_utf8_lossy(t.body).into_owned(),
        0x1E => {
            let u16s: Vec<u16> = t.body.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
            String::from_utf16_lossy(&u16s)
        }
        _ => String::from_utf8_lossy(t.body).into_owned(),
    }
}

fn find_oid_value_string(buf: &[u8], target_oid: &str) -> Option<String> {
    let target_content = oid_content(target_oid);
    let top = parse_first(buf).ok()?;
    let kids = children_of(top.body).ok()?;
    for k in &kids {
        if k.tag == 0x30 {
            let sk = children_of(k.body).ok()?;
            if sk.len() >= 2 && sk[0].tag == 0x06 && sk[0].body == target_content.as_slice() {
                return Some(decode_asn1_string(sk[1]));
            }
        }
        // Recurse into constructed container (SET Name children etc.)
        if k.tag & 0x20 != 0 {
            if let Some(sub) = find_oid_value_string(k.raw, target_oid) { return Some(sub); }
        }
    }
    None
}

pub fn cert_rsa_public_key(cert_der: &[u8]) -> Result<RsaPublicKey, String> {
    let (_, kids, _) = tbs_children(cert_der)?;
    let i = if kids.first().map(|k| k.tag) == Some(0xA0) { 1 } else { 0 };
    // TBS fields: version?, serial, signature, issuer, subject, subjectPublicKeyInfo
    let spki = kids.get(i + 5).ok_or_else(|| "找不到 SubjectPublicKeyInfo".to_string())?;
    let spki_kids = children_of(spki.body).map_err(|e| e.to_string())?;
    if spki_kids.len() < 2 || spki_kids[1].tag != 0x03 { return Err("SPKI 缺少公钥 BIT STRING".into()); }
    let bit_body = spki_kids[1].body;
    if bit_body.len() < 2 { return Err("公钥 BIT STRING 为空".into()); }
    RsaPublicKey::from_pkcs1_der(&bit_body[1..]).map_err(|e| format!("解析 RSA 公钥失败: {e}"))
}

fn is_rsa_key(cert_der: &[u8]) -> bool { cert_rsa_public_key(cert_der).is_ok() }
pub fn cert_sha256_hex(cert_der: &[u8]) -> String {
    format!("{:X}", Sha256::digest(cert_der))
}

// ------------------------------------------------------------------ CMS SignedData

fn build_signed_attrs(content_signed: &[u8], cert_der: &[u8], signing_time_unix: i64) -> (Vec<u8>, Vec<u8>) {
    // Returns (sorted_attr_tlvs_concat, attrs_der_set_tag_0x31_for_hash)
    let content_digest = Sha256::digest(content_signed);
    let cert_digest = Sha256::digest(cert_der);

    let attr_content_type = seq(&[der_oid(OID_CONTENT_TYPE), set_of_sorted(vec![der_oid(OID_DATA)])]);
    let attr_msg_digest = seq(&[der_oid(OID_MESSAGE_DIGEST), set_of_sorted(vec![der_octet(&content_digest)])]);
    let attr_sign_time = seq(&[der_oid(OID_SIGNING_TIME), set_of_sorted(vec![der_utctime(signing_time_unix)])]);

    // SigningCertificateV2 (RFC 5816): SEQUENCE { certs SEQUENCE OF ESSCertIDv2 }
    let ess = seq(&[alg_id_sha256(), der_octet(&cert_digest)]);
    let scv2 = seq(&[seq(&[ess])]);
    let attr_scv2 = seq(&[der_oid(OID_SIGNING_CERT_V2), set_of_sorted(vec![scv2])]);

    let mut attrs = vec![attr_content_type, attr_msg_digest, attr_sign_time, attr_scv2];
    attrs.sort_by(|a, b| a.as_slice().cmp(b.as_slice()));
    let concat_sorted = concat(&attrs);
    let set_tag_31 = tlv(0x31, &concat_sorted);
    (concat_sorted, set_tag_31)
}

/// Build detached CMS SignedData over `content_signed` bytes.
/// `rsa_sign_sha256_digest` receives the 32-byte SHA-256 digest of `DER(SET OF signedAttrs)` and returns
/// raw RSA PKCS#1 v1.5 signature bytes (signer internally encodes SHA-256 DigestInfo, matching NCryptSignHash BCRYPT_PAD_PKCS1).
pub fn build_cms_detached<F>(
    content_signed: &[u8],
    cert_der: &[u8],
    extra_certs_der: &[Vec<u8>],
    signing_time_unix: i64,
    mut rsa_sign_digest: F,
) -> Result<(Vec<u8>, Vec<u8>), String>
where F: FnMut(&[u8; 32]) -> Result<Vec<u8>, String> {
    let (concat_sorted, set_for_hash) = build_signed_attrs(content_signed, cert_der, signing_time_unix);
    let attrs_digest_vec = Sha256::digest(&set_for_hash);
    let mut attrs_digest = [0u8; 32];
    attrs_digest.copy_from_slice(&attrs_digest_vec);
    let sig_bytes = rsa_sign_digest(&attrs_digest)?;
    if sig_bytes.is_empty() { return Err("私钥签名返回空字节".into()); }

    let (issuer_tlv, serial_tlv) = cert_issuer_and_serial(cert_der)?;
    let signer_info = seq(&[
        der_int_u64(1),
        seq(&[issuer_tlv, serial_tlv]),
        alg_id_sha256(),
        tlv(0xA0, &concat_sorted),
        alg_id_sha256_rsa(),
        der_octet(&sig_bytes),
    ]);

    let mut all_certs: Vec<u8> = Vec::new();
    all_certs.extend_from_slice(cert_der);
    for c in extra_certs_der { all_certs.extend_from_slice(c); }
    let cert_set = tlv(0xA0, &all_certs);
    let encap = seq(&[der_oid(OID_DATA)]);
    let signer_infos = set_of_sorted(vec![signer_info]);
    let signed_data = seq(&[
        der_int_u64(1),
        set_of_sorted(vec![alg_id_sha256()]),
        encap,
        cert_set,
        signer_infos,
    ]);
    let content_info = seq(&[der_oid(OID_SIGNED_DATA), tlv(0xA0, &signed_data)]);
    Ok((content_info, set_for_hash))
}

struct ParsedCms {
    content_type_ok: bool,
    message_digest: Vec<u8>,
    signature: Vec<u8>,
    signer_cert_der: Vec<u8>,
    attrs_set_for_hash: Vec<u8>,
    signing_time: String,
    scv2_cert_hash: Option<Vec<u8>>,
    signer_info_issuer: String,
}

fn parse_cms(cms_der: &[u8]) -> Result<ParsedCms, String> {
    let outer = parse_first(cms_der)?;
    if outer.tag != 0x30 { return Err("CMS 外层非 SEQUENCE".into()); }
    let outer_kids = children_of(outer.body)?;
    if outer_kids.len() < 2 || outer_kids[0].tag != 0x06 || outer_kids[0].body != oid_content(OID_SIGNED_DATA) {
        return Err("CMS ContentInfo OID 非 signedData".into());
    }
    let ct_ok = true;
    let sd_wrap = &outer_kids[1];
    if sd_wrap.tag != 0xA0 { return Err("CMS content 非 [0] EXPLICIT".into()); }
    let sd = parse_first(sd_wrap.body)?;
    if sd.tag != 0x30 { return Err("SignedData 非 SEQUENCE".into()); }
    let sd_kids = children_of(sd.body)?;

    let mut encap_ok = false;
    let mut cert_der: Vec<u8> = Vec::new();
    let mut signer_infos_body: Option<&[u8]> = None;
    for k in &sd_kids {
        if k.tag == 0x30 && k.raw == sd_kids.get(2).map(|x| x.raw).unwrap_or(&[]) {
            if let Ok(ek) = children_of(k.body) {
                if ek.first().map(|o| o.tag == 0x06 && o.body == oid_content(OID_DATA)).unwrap_or(false) { encap_ok = true; }
            }
        }
        if k.tag == 0xA0 && cert_der.is_empty() {
            // certificates [0] IMPLICIT CertificateSet -> first Certificate SEQUENCE TLV
            if let Ok(Some(first_c)) = children_of(k.body).map(|v| v.into_iter().next()) {
                cert_der = first_c.raw.to_vec();
            }
        }
        if k.tag == 0x31 { signer_infos_body = Some(k.body); } // signerInfos SET OF (last SET)
    }
    // Note digestAlgorithms is also SET (tag 0x31) — take LAST 0x31 child (signerInfos)
    for k in sd_kids.iter().rev() { if k.tag == 0x31 { signer_infos_body = Some(k.body); break; } }
    let si_set = signer_infos_body.ok_or_else(|| "SignedData 缺少 signerInfos".to_string())?;
    let si_children = children_of(si_set)?;
    let si = si_children.first().ok_or_else(|| "signerInfos 为空".to_string())?;
    let si_kids = children_of(si.body)?;

    let mut attrs_body: Option<&[u8]> = None;
    let mut signature: Vec<u8> = Vec::new();
    let mut signing_time = String::new();
    let mut scv2_hash = None;
    let mut msg_digest: Vec<u8> = Vec::new();

    for (idx, k) in si_kids.iter().enumerate() {
        if k.tag == 0xA0 {
            attrs_body = Some(k.body);
        }
        // signature OCTET STRING comes AFTER signatureAlgorithm SEQUENCE (and after optional signedAttrs [0])
        if k.tag == 0x04 && idx >= 2 {
            // Choose OCTET STRING after signatureAlgorithm (not digest param)
            let prev_is_alg = si_kids.get(idx.wrapping_sub(1)).map(|p| p.tag == 0x30).unwrap_or(false);
            if prev_is_alg { signature = k.body.to_vec(); }
        }
    }
    let ab = attrs_body.ok_or_else(|| "SignerInfo 缺少 signedAttrs（PAdES 签名必需）".to_string())?;
    let attrs_set_for_hash = tlv(0x31, ab);
    for a in children_of(ab)? {
        if a.tag != 0x30 { continue; }
        let ak = children_of(a.body)?;
        if ak.len() < 2 || ak[0].tag != 0x06 { continue; }
        let oid_c = ak[0].body;
        if let Some(vset) = children_of(ak[1].body).ok().and_then(|v| v.into_iter().next()) {
            if oid_c == oid_content(OID_MESSAGE_DIGEST).as_slice() {
                msg_digest = vset.body.to_vec();
            } else if oid_c == oid_content(OID_SIGNING_TIME).as_slice() {
                signing_time = String::from_utf8_lossy(vset.body).into_owned();
            } else if oid_c == oid_content(OID_SIGNING_CERT_V2).as_slice() {
                // SCV2: SEQ { certs SEQ OF { ESSCertIDv2 SEQ { hashAlg, certHash } } }
                if vset.tag == 0x30 {
                    if let Ok(scv_kids) = children_of(vset.body) {
                        if let Some(certs_seq) = scv_kids.first() {
                            if let Ok(ess_list) = children_of(certs_seq.body) {
                                if let Some(ess) = ess_list.first() {
                                    if let Ok(ess_kids) = children_of(ess.body) {
                                        if let Some(h) = ess_kids.iter().rev().find(|x| x.tag == 0x04) {
                                            scv2_hash = Some(h.body.to_vec());
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(ParsedCms {
        content_type_ok: encap_ok && ct_ok, message_digest: msg_digest, signature, signer_cert_der: cert_der,
        attrs_set_for_hash, signing_time, scv2_cert_hash: scv2_hash, signer_info_issuer: String::new(),
    })
}


/// Verify a detached CMS SignedData DER (from any standard signer e.g. OpenSSL/Adobe) over `content_bytes`.
pub fn verify_detached_cms_bytes(cms_der: &[u8], content_bytes: &[u8]) -> bool {
    let Ok(parsed) = parse_cms(cms_der) else { return false };
    let actual = Sha256::digest(content_bytes);
    if actual.as_slice() != parsed.message_digest.as_slice() { return false; }
    let attrs_digest = Sha256::digest(&parsed.attrs_set_for_hash);
    if let Ok(pk) = cert_rsa_public_key(&parsed.signer_cert_der) {
        return pk.verify(Pkcs1v15Sign::new::<Sha256>(), &attrs_digest, &parsed.signature).is_ok();
    }
    false
}

// ------------------------------------------------------------------ Incremental PDF signer

#[derive(Debug, Clone)]
pub struct PadesSignOptions {
    pub signer_name: String,
    pub reason: String,
    pub location: String,
    pub contact: String,
    pub signing_time_unix: i64,
    pub doc_mdp_p: i64, // 1=no changes, 2=form fill & annotate (default), 3=annotate only
    pub visible_rect: [f32; 4],
    pub page_1based: u32,
    pub field_name: String,
}

impl Default for PadesSignOptions {
    fn default() -> Self {
        Self {
            signer_name: "数字签名用户".into(), reason: "文档审核确认".into(), location: "".into(), contact: "".into(),
            signing_time_unix: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0), doc_mdp_p: 2, visible_rect: [36.0, 30.0, 220.0, 52.0], page_1based: 1,
            field_name: String::new(),
        }
    }
}

pub struct PadesSignOutput {
    pub pdf: Vec<u8>,
    pub cms_der: Vec<u8>,
    pub byte_range: [u64; 4],
}

fn remap_object_refs(obj: &Object, map: &BTreeMap<ObjectId, ObjectId>) -> Object {
    match obj {
        Object::Reference(r) => Object::Reference(map.get(r).copied().unwrap_or(*r)),
        Object::Array(a) => Object::Array(a.iter().map(|x| remap_object_refs(x, map)).collect()),
        Object::Dictionary(d) => {
            let mut nd = lopdf::Dictionary::new();
            for (k, v) in d.iter() { nd.set(k.clone(), remap_object_refs(v, map)); }
            Object::Dictionary(nd)
        }
        Object::Stream(s) => {
            let mut ns = s.clone();
            let mut nd = lopdf::Dictionary::new();
            for (k, v) in s.dict.iter() { nd.set(k.clone(), remap_object_refs(v, map)); }
            ns.dict = nd;
            Object::Stream(ns)
        }
        other => other.clone(),
    }
}

fn collect_reachable_objects(doc: &Document, roots: &[ObjectId], out_ids: &mut Vec<ObjectId>, seen: &mut HashSet<ObjectId>) {
    for r in roots {
        if !seen.insert(*r) { continue; }
        out_ids.push(*r);
        if let Ok(obj) = doc.get_object(*r) {
            let mut refs: Vec<ObjectId> = Vec::new();
            fn walk_refs(o: &Object, acc: &mut Vec<ObjectId>) {
                match o {
                    Object::Reference(r) => acc.push(*r),
                    Object::Array(a) => for x in a { walk_refs(x, acc); },
                    Object::Dictionary(d) => for (_, v) in d.iter() { walk_refs(v, acc); },
                    Object::Stream(s) => for (_, v) in s.dict.iter() { walk_refs(v, acc); },
                    _ => {}
                }
            }
            walk_refs(obj, &mut refs);
            collect_reachable_objects(doc, &refs, out_ids, seen);
        }
    }
}

fn rfind_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).rposition(|w| w == needle)
}

fn make_pdf_doc_date_str(unix: i64) -> String {
    format!("D:{}", format_utc_compact(unix).trim_end_matches('Z'))
}

pub fn sign_pdf_incremental<F>(
    pdf_bytes: &[u8],
    cert_der: &[u8],
    extra_certs_der: &[Vec<u8>],
    opts: &PadesSignOptions,
    rsa_sign_digest: F,
) -> Result<PadesSignOutput, String>
where F: FnMut(&[u8; 32]) -> Result<Vec<u8>, String> {
    if !is_rsa_key(cert_der) { return Err("目前内置纯 Rust CMS 组装支持 RSA 证书（ECDSA 请使用 RSA 证书或外部签名器）".into()); }
    let orig_doc = crate::load(pdf_bytes).map_err(|e| format!("读取待签名 PDF 失败: {e}"))?;
    if orig_doc.is_encrypted() { return Err("文档仍加密，请先移除密码或解密后再签名".into()); }
    let pages_map = orig_doc.get_pages();
    if pages_map.is_empty() { return Err("文档无页面".into()); }
    let pg_idx = opts.page_1based.max(1).min(pages_map.len() as u32);
    let page_id = pages_map[&pg_idx];

    // Determine next unused object number and previous startxref offset.
    let mut max_obj_num = orig_doc.objects.keys().map(|k| k.0).max().unwrap_or(1);
    if let Ok(sz) = orig_doc.trailer.get(b"Size").and_then(|o| o.as_i64()) {
        if sz > 0 { max_obj_num = max_obj_num.max(sz as u32 - 1); }
    }
    let mut next_num = max_obj_num + 1;
    let mut alloc_id = || { let n = next_num; next_num += 1; (n, 0u16) };

    let prev_xref: u32 = {
        let p = rfind_subslice(pdf_bytes, b"startxref").ok_or_else(|| "原 PDF 缺少 startxref，无法追加增量更新".to_string())?;
        let after = String::from_utf8_lossy(&pdf_bytes[p + 9..(p + 60).min(pdf_bytes.len())]).into_owned();
        after.split_whitespace().next().and_then(|t| t.parse::<u32>().ok()).ok_or_else(|| "解析 startxref 偏移失败".to_string())?
    };

    let root_id: ObjectId = orig_doc.trailer.get(b"Root").ok().and_then(|o| o.as_reference().ok()).ok_or_else(|| "PDF 缺少 Root 目录引用".to_string())?;
    let sig_dict_id = alloc_id();
    let docmdp_id = alloc_id();
    let sig_field_id = alloc_id();

    // Build visible Chinese appearance XObject + subset font in scratch document.
    let mut scratch = Document::with_version("1.7");
    let [rx, ry, rw, rh] = opts.visible_rect;
    let rw = rw.max(80.0); let rh = rh.max(28.0);
    let date_str = format_utc_compact(opts.signing_time_unix);
    let line1 = format!("签名者：{}", opts.signer_name);
    let line2 = format!("时间：{}-{}-{} {}:{}", &date_str[0..4], &date_str[4..6], &date_str[6..8], &date_str[8..10], &date_str[10..12]);
    let line3 = format!("说明：{}", if opts.reason.is_empty() { "文档确认签名" } else { opts.reason.as_str() });
    let chars = crate::font_embed::collect_chars(&[line1.as_str(), line2.as_str(), line3.as_str(), "PDF 数字签名"]);
    let ef = crate::font_embed::embed_cjk_font(&mut scratch, &chars, None).map_err(|e| e.to_string())?;

    let mut ap_ops = format!("q 0.95 0.97 1.0 rg 0 0 {:.2} {:.2} re f Q\nq 0.09 0.35 0.74 RG 1 w 0.5 0.5 {:.2} {:.2} re S Q\n",
        rw, rh, rw - 1.0, rh - 1.0);
    let mut runs = Vec::new();
    let mut t1 = crate::font_embed::TextRunSpec::plain(&line1, 7.0, rh - 16.0, 9.5, 0.05); t1.color = [0.08, 0.28, 0.6];
    let t2 = crate::font_embed::TextRunSpec::plain(&line2, 7.0, rh - 29.0, 7.8, 0.2);
    let mut t3 = crate::font_embed::TextRunSpec::plain(&line3, 7.0, rh - 41.0, 7.5, 0.2); t3.color = [0.25, 0.25, 0.25];
    runs.push(t1); runs.push(t2); runs.push(t3);
    ap_ops.push_str(&String::from_utf8_lossy(&crate::font_embed::build_text_ops("F0", &ef, &runs)));
    let mut ap_stream = Stream::new(dictionary! {
        "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![Object::Real(0.0), Object::Real(0.0), Object::Real(rw as f64), Object::Real(rh as f64)],
        "Resources" => dictionary! { "Font" => dictionary! { "F0" => Object::Reference(ef.font_ref) } },
    }, ap_ops.into_bytes());
    ap_stream.compress().ok();
    let old_ap_id = scratch.add_object(Object::Stream(ap_stream));

    // Collect all reachable objects for AP & font and remap to fresh incremental ObjectIds.
    let mut old_order: Vec<ObjectId> = Vec::new();
    let mut seen = HashSet::new();
    collect_reachable_objects(&scratch, &[old_ap_id, ef.font_ref], &mut old_order, &mut seen);
    let mut id_map: BTreeMap<ObjectId, ObjectId> = BTreeMap::new();
    for old in &old_order { id_map.insert(*old, alloc_id()); }
    let new_ap_id = id_map[&old_ap_id];

    let mut inc_objects: BTreeMap<ObjectId, Object> = BTreeMap::new();
    for old in &old_order {
        if let Ok(obj) = scratch.get_object(*old) {
            inc_objects.insert(id_map[old], remap_object_refs(obj, &id_map));
        }
    }

    // DocMDP dictionary (P: 1 no changes, 2 form fill/annotate, 3 annotate only).
    inc_objects.insert(docmdp_id, Object::Dictionary(dictionary! {
        "Type" => "DocMDP", "V" => 2i64, "P" => opts.doc_mdp_p.clamp(1, 3),
    }));

    // Signature field / Widget object.
    let field_name = if opts.field_name.trim().is_empty() { format!("PadesSignature_{}", sig_field_id.0) } else { opts.field_name.clone() };
    inc_objects.insert(sig_field_id, Object::Dictionary(dictionary! {
        "Type" => "Annot", "Subtype" => "Widget", "FT" => "Sig",
        "T" => pdf_string_obj(&field_name),
        "V" => Object::Reference(sig_dict_id),
        "Rect" => vec![Object::Real(rx as f64), Object::Real(ry as f64), Object::Real((rx + rw) as f64), Object::Real((ry + rh) as f64)],
        "P" => Object::Reference(page_id), "F" => 4i64,
        "AP" => dictionary! { "N" => Object::Reference(new_ap_id) },
        "MK" => dictionary! {},
    }));

    // Updated page /Annots (preserve original ObjectId and generation).
    let orig_page_obj = orig_doc.get_object(page_id).map_err(|e| e.to_string())?.as_dict().map_err(|e| e.to_string())?.clone();
    let mut page_dict = orig_page_obj.clone();
    let mut annots: Vec<Object> = Vec::new();
    if let Ok(ann) = page_dict.get(b"Annots") {
        match ann {
            Object::Array(a) => annots = a.clone(),
            Object::Reference(r) => {
                if let Ok(Object::Array(a)) = orig_doc.get_object(*r) { annots = a.clone(); }
            }
            _ => {}
        }
    }
    annots.push(Object::Reference(sig_field_id));
    page_dict.set("Annots", Object::Array(annots));
    inc_objects.insert(page_id, Object::Dictionary(page_dict));

    // Updated AcroForm /Fields and /SigFlags 3, and catalog /Perms /DocMDP.
    let orig_cat = orig_doc.catalog().map_err(|e| e.to_string())?.clone();
    let mut new_cat = orig_cat.clone();
    let mut fields: Vec<Object> = Vec::new();
    let mut new_acro_id: Option<ObjectId> = None;
    let mut acro_dict: lopdf::Dictionary = match orig_cat.get(b"AcroForm").ok() {
        Some(a) => match a {
            Object::Reference(r) => { new_acro_id = Some(*r); orig_doc.get_object(*r).ok().and_then(|o| o.as_dict().ok()).cloned().unwrap_or_default() }
            Object::Dictionary(d) => d.clone(),
            _ => lopdf::Dictionary::new(),
        },
        None => lopdf::Dictionary::new(),
    };
    if let Ok(fl) = acro_dict.get(b"Fields") {
        match fl {
            Object::Array(a) => fields = a.clone(),
            Object::Reference(r) => { if let Ok(Object::Array(a)) = orig_doc.get_object(*r) { fields = a.clone(); } }
            _ => {}
        }
    }
    fields.push(Object::Reference(sig_field_id));
    acro_dict.set("Fields", Object::Array(fields));
    acro_dict.set("SigFlags", 3i64);
    acro_dict.set("NeedAppearances", false);
    let acro_target_id = match new_acro_id {
        Some(id) => id,
        None => alloc_id(),
    };
    inc_objects.insert(acro_target_id, Object::Dictionary(acro_dict));
    new_cat.set("AcroForm", Object::Reference(acro_target_id));

    let mut perms = new_cat.get(b"Perms").ok().and_then(|p| match p {
        Object::Dictionary(d) => Some(d.clone()),
        Object::Reference(r) => orig_doc.get_object(*r).ok().and_then(|o| o.as_dict().ok()).cloned(),
        _ => None,
    }).unwrap_or_default();
    perms.set("DocMDP", Object::Reference(docmdp_id));
    new_cat.set("Perms", Object::Dictionary(perms));
    inc_objects.insert(root_id, Object::Dictionary(new_cat));

    // Serialize all non-sig-dict objects into buffers and write sorted by ObjectId together with manual /Sig object.
    let sig_name = if opts.signer_name.is_empty() { "Digital Signer".to_string() } else { opts.signer_name.clone() };
    let reason_str = if opts.reason.is_empty() { "Approve".to_string() } else { opts.reason.clone() };
    let sig_static_after_hex = format!(
        " /M ({}) /Name {} /Reason {}{} /Reference [ << /Type /SigRef /TransformMethod /DocMDP /TransformParams << /P {} /V 2 >> >> ] >>",
        make_pdf_doc_date_str(opts.signing_time_unix),
        pdf_hex_string(&sig_name),
        pdf_hex_string(&reason_str),
        if opts.location.is_empty() { String::new() } else { format!(" /Location {}", pdf_hex_string(&opts.location)) },
        opts.doc_mdp_p.clamp(1, 3),
    );
    // Build manual /Sig object body in canonical order with /ByteRange and /Contents placeholders FIRST positions.
    let hex_capacity_chars: usize = 32768; // 16 KB CMS DER capacity -> 32 KB hex chars (fixed slot)
    let byrange_inner_placeholder = format!("0 {:<12} {:<12} {:<12}", 0u64, 0u64, 0u64);
    let _ = byrange_inner_placeholder;

    let mut sorted_entries: Vec<ObjectId> = inc_objects.keys().copied().collect();
    sorted_entries.push(sig_dict_id);
    sorted_entries.sort_by_key(|k| k.0);

    let mut out: Vec<u8> = Vec::with_capacity(pdf_bytes.len() + 120_000);
    out.extend_from_slice(pdf_bytes);
    if !out.ends_with(b"\n") { out.push(b'\n'); }

    let mut offsets: BTreeMap<ObjectId, usize> = BTreeMap::new();
    let mut byrange_inner_off = 0usize;
    let mut contents_lt_off = 0usize;
    let mut contents_hex_start = 0usize;
    let mut contents_after_gt_off = 0usize;
    const INNER_LEN: usize = 40; // "0 " (2) + 12 + " " (1) + 12 + " " (1) + 12 = 40

    for id in &sorted_entries {
        offsets.insert(*id, out.len());
        if *id == sig_dict_id {
            out.extend_from_slice(format!("{} {} obj\n<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /ETSI.CAdES.detached /ByteRange [", id.0, id.1).as_bytes());
            byrange_inner_off = out.len();
            out.extend_from_slice(byrange_inner_placeholder.as_bytes());
            out.extend_from_slice(b"] /Contents ");
            contents_lt_off = out.len(); // exact byte index of '<'
            out.push(b'<');
            contents_hex_start = out.len(); // exact index of first hex digit (contents_lt_off + 1)
            out.extend(std::iter::repeat(b'0').take(hex_capacity_chars));
            out.push(b'>');
            contents_after_gt_off = out.len(); // exact index right after '>'
            out.extend_from_slice(sig_static_after_hex.as_bytes());
            out.extend_from_slice(b"\nendobj\n");
        } else {
            let body = inc_objects.get(id).unwrap();
            let mut body_buf = Vec::new();
            Writer::write_object(&mut body_buf, body).map_err(|e| format!("序列化增量对象失败: {e}"))?;
            out.extend_from_slice(format!("{} {} obj\n", id.0, id.1).as_bytes());
            out.extend_from_slice(&body_buf);
            out.extend_from_slice(b"\nendobj\n");
        }
    }

    // Classic xref subsections in sorted contiguous runs.
    let xref_off = out.len();
    out.extend_from_slice(b"xref\n");
    let mut idx = 0usize;
    while idx < sorted_entries.len() {
        let start = sorted_entries[idx];
        let mut run_end = idx + 1;
        while run_end < sorted_entries.len() && sorted_entries[run_end].0 == sorted_entries[run_end - 1].0 + 1 && sorted_entries[run_end].1 == sorted_entries[run_end - 1].1 {
            run_end += 1;
        }
        out.extend_from_slice(format!("{} {}\n", start.0, run_end - idx).as_bytes());
        for id in &sorted_entries[idx..run_end] {
            let off = offsets[id];
            out.extend_from_slice(format!("{:010} {:05} n\r\n", off, id.1).as_bytes());
        }
        idx = run_end;
    }

    let mut trailer = lopdf::Dictionary::new();
    let max_final_id = sorted_entries.iter().map(|k| k.0).max().unwrap_or(max_obj_num);
    trailer.set("Size", max_final_id.max(max_obj_num) as i64 + 1);
    trailer.set("Root", Object::Reference(root_id));
    trailer.set("Prev", prev_xref as i64);
    if let Ok(inf) = orig_doc.trailer.get(b"Info") { trailer.set("Info", inf.clone()); }
    if let Ok(idarr) = orig_doc.trailer.get(b"ID") { trailer.set("ID", idarr.clone()); }
    out.extend_from_slice(b"trailer\n");
    let mut tbuf = Vec::new();
    Writer::write_object(&mut tbuf, &Object::Dictionary(trailer)).map_err(|e| e.to_string())?;
    out.extend_from_slice(&tbuf);
    out.extend_from_slice(format!("\nstartxref\n{}\n%%EOF\n", xref_off).as_bytes());

    let a = contents_lt_off as u64;
    let b = contents_after_gt_off as u64;
    let c = (out.len() as u64).saturating_sub(b);
    if a >= 1_000_000_000_000 || b >= 1_000_000_000_000 || c >= 1_000_000_000_000 {
        return Err("文件偏移超出 12 位 ByteRange 固定宽度上限".into());
    }
    let inner_str = format!("0 {:<12} {:<12} {:<12}", a, b, c);
    assert_eq!(inner_str.len(), INNER_LEN);
    out[byrange_inner_off..byrange_inner_off + INNER_LEN].copy_from_slice(inner_str.as_bytes());

    let mut signed_region = Vec::with_capacity(a as usize + c as usize);
    signed_region.extend_from_slice(&out[..a as usize]);
    signed_region.extend_from_slice(&out[b as usize..(b + c) as usize]);

    let (cms_der, _) = build_cms_detached(&signed_region, cert_der, extra_certs_der, opts.signing_time_unix, rsa_sign_digest)?;
    let cms_hex = hex::encode_upper(&cms_der);
    if cms_hex.len() > hex_capacity_chars {
        return Err(format!("CMS 签名数据 {} 字节超出预留槽位 {} 字节", cms_der.len(), hex_capacity_chars / 2));
    }
    let hex_bytes = cms_hex.as_bytes();
    out[contents_hex_start..contents_hex_start + hex_bytes.len()].copy_from_slice(hex_bytes);

    Ok(PadesSignOutput { pdf: out, cms_der, byte_range: [0, a, b, c] })
}

fn pdf_hex_string(s: &str) -> String {
    let mut b = vec![0xFE, 0xFFu8];
    for u in s.encode_utf16() { b.extend_from_slice(&u.to_be_bytes()); }
    format!("<{}>", hex::encode_upper(&b))
}

// ------------------------------------------------------------------ Verification

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PadesSigVerify {
    pub index: usize,
    pub field_name: String,
    pub signer_name: String,
    pub reason: String,
    pub location: String,
    pub signing_time: String,
    pub sub_filter: String,
    pub byte_range: Vec<u64>,
    pub byte_range_valid: bool,
    pub digest_matches: bool,
    pub signature_math_valid: bool,
    pub cert_binding_valid: bool,
    pub overall_valid: bool,
    pub subject_cn: String,
    pub cert_sha256_hex: String,
    pub file_size: usize,
    pub bytes_after_last_signed_range: usize,
    pub has_incremental_changes_after_sign: bool,
    pub is_doc_timestamp: bool,
    pub has_timestamp: bool,
    pub timestamp_valid: bool,
    pub timestamp_time: String,
    pub timestamp_authority: String,
}

fn decode_hex_cms_string(obj: &Object) -> Result<Vec<u8>, String> {
    match obj {
        Object::String(bytes, fmt) => {
            if *fmt == StringFormat::Hexadecimal { Ok(bytes.clone()) }
            else {
                // Literal containing ASCII hex digits -> decode
                let hex_str: String = bytes.iter().map(|b| *b as char).collect();
                hex::decode(hex_str.trim()).map_err(|e| format!("Contents hex 解码失败: {e}"))
            }
        }
        _ => Err("Contents 非字符串".into()),
    }
}

/// Parse outer DER SEQUENCE byte length so trailing '0' hex padding inside PDF /Contents can be stripped.
pub(crate) fn exact_cms_bytes(raw_decoded: &[u8]) -> Result<&[u8], String> {
    if raw_decoded.len() < 2 { return Err("Contents 数据过短".into()); }
    let first_len = raw_decoded[1];
    let (hdr_len, body_len) = if first_len & 0x80 == 0 {
        (2, first_len as usize)
    } else {
        let nb = (first_len & 0x7f) as usize;
        if nb == 0 || nb > 4 || raw_decoded.len() < 2 + nb { return Err("CMS DER 长度头非法".into()); }
        let mut v = 0usize;
        for i in 0..nb { v = (v << 8) | (raw_decoded[2 + i] as usize); }
        (2 + nb, v)
    };
    let total = hdr_len + body_len;
    if total > raw_decoded.len() { return Err("CMS DER 长度超出 Contents 槽位".into()); }
    Ok(&raw_decoded[..total])
}

pub fn verify_pades_signatures(pdf_bytes: &[u8]) -> Vec<PadesSigVerify> {
    let mut out = Vec::new();
    let Ok(doc) = crate::load(pdf_bytes) else { return out };

    for (oid, obj) in &doc.objects {
        let Ok(d) = obj.as_dict() else { continue };
        if d.get(b"Type").ok().and_then(|o| o.as_name().ok()) != Some(b"Sig".as_slice()) { continue; }
        let byte_range: Vec<u64> = d.get(b"ByteRange").ok()
            .and_then(|o| match o {
                Object::Array(a) => Some(a.clone()),
                Object::Reference(r) => doc.get_object(*r).ok().and_then(|x| x.as_array().ok()).cloned(),
                _ => None,
            })
            .map(|arr| arr.iter().filter_map(|x| x.as_i64().ok().map(|v| v.max(0) as u64)).collect()).unwrap_or_default();
        if byte_range.len() != 4 { continue; }
        let (a0, a1, a2, a3) = (byte_range[0] as usize, byte_range[1] as usize, byte_range[2] as usize, byte_range[3] as usize);
        let byte_range_valid = a0 == 0 && a0.checked_add(a1).map(|e| e <= a2).unwrap_or(false) && a2.checked_add(a3).map(|e| e <= pdf_bytes.len()).unwrap_or(false);
        let sub_filter = d.get(b"SubFilter").ok().and_then(|o| o.as_name().ok()).map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
        let signer_name = d.get(b"Name").ok().map(pdf_string_str).unwrap_or_default();
        let reason = d.get(b"Reason").ok().map(pdf_string_str).unwrap_or_default();
        let location = d.get(b"Location").ok().map(pdf_string_str).unwrap_or_default();
        let field_name = find_field_name_for_sig(&doc, *oid).unwrap_or_default();

        let mut overall_valid = false;
        let mut digest_matches = false;
        let mut signature_math_valid = false;
        let mut cert_binding_valid = false;
        let mut subject_cn = String::new();
        let mut cert_hash_hex = String::new();
        let mut signing_time = d.get(b"M").ok().map(pdf_string_str).unwrap_or_default();

        let mut is_doc_timestamp = false;
        let mut has_timestamp = false;
        let mut timestamp_valid = false;
        let mut timestamp_time = String::new();
        let mut timestamp_authority = String::new();
        if byte_range_valid {
            let mut signed_region = Vec::with_capacity(a1 + a3);
            signed_region.extend_from_slice(&pdf_bytes[a0..a0 + a1]);
            signed_region.extend_from_slice(&pdf_bytes[a2..a2 + a3]);
            if sub_filter == "ETSI.RFC3161" {
                is_doc_timestamp = true;
                if let Ok(contents_obj) = d.get(b"Contents") {
                    if let Ok(raw_bytes) = decode_hex_cms_string(contents_obj) {
                        if let Ok(tok) = exact_cms_bytes(&raw_bytes) {
                            if let Ok((_ec, info, _certs)) = crate::tsa::parse_tst_token(tok) {
                                subject_cn = info.tsa_cn.clone();
                                timestamp_time = info.gen_time_text.clone();
                                digest_matches = info.hash_is_sha256 && info.imprint == Sha256::digest(&signed_region).to_vec();
                                signature_math_valid = info.token_sig_ok && info.md_attr_ok;
                                cert_binding_valid = true;
                                overall_valid = digest_matches && signature_math_valid;
                                timestamp_valid = overall_valid;
                                has_timestamp = true;
                                timestamp_authority = info.tsa_cn;
                            }
                        }
                    }
                }
            } else if let Ok(contents_obj) = d.get(b"Contents") {
                if let Ok(raw_bytes) = decode_hex_cms_string(contents_obj) {
                    if let Ok(cms) = exact_cms_bytes(&raw_bytes) {
                        if let Ok(parsed) = parse_cms(cms) {
                            subject_cn = cert_subject_cn(&parsed.signer_cert_der);
                            if signing_time.is_empty() { signing_time = parsed.signing_time.clone(); }
                            cert_hash_hex = cert_sha256_hex(&parsed.signer_cert_der);
                            let actual_digest = Sha256::digest(&signed_region);
                            digest_matches = parsed.content_type_ok && actual_digest.as_slice() == parsed.message_digest.as_slice();
                            let attrs_digest = Sha256::digest(&parsed.attrs_set_for_hash);
                            if let Ok(pubkey) = cert_rsa_public_key(&parsed.signer_cert_der) {
                                signature_math_valid = pubkey.verify(Pkcs1v15Sign::new::<Sha256>(), &attrs_digest, &parsed.signature).is_ok();
                            }
                            if let Some(expected_ch) = &parsed.scv2_cert_hash {
                                let actual_ch = Sha256::digest(&parsed.signer_cert_der);
                                cert_binding_valid = expected_ch.as_slice() == actual_ch.as_slice();
                            } else { cert_binding_valid = true; }
                            overall_valid = digest_matches && signature_math_valid && cert_binding_valid;

                            let tokens = crate::tsa::extract_timestamp_tokens_from_cms(cms);
                            if !tokens.is_empty() {
                                has_timestamp = true;
                                let expected_imp = Sha256::digest(&parsed.signature);
                                for t in &tokens {
                                    let tv = crate::tsa::verify_timestamp_token_imprint(t, &expected_imp);
                                    if tv.valid { timestamp_valid = true; timestamp_time = tv.gen_time_text; timestamp_authority = tv.tsa_subject_cn; break; }
                                }
                            }
                        }
                    }
                }
            }
        }

        let end_signed = a2 + a3;
        let tail = if end_signed <= pdf_bytes.len() { &pdf_bytes[end_signed..] } else { &[][..] };
        // Later incremental update bytes appended after the signed slice end.
        let has_post = !tail.is_empty()
            && tail.windows(4).any(|w| w == b"trailer" || w == b"xref" || w == b"obj");
        out.push(PadesSigVerify {
            index: out.len(), field_name, signer_name, reason, location, signing_time, sub_filter,
            byte_range: byte_range.clone(), byte_range_valid, digest_matches, signature_math_valid,
            cert_binding_valid, overall_valid, subject_cn, cert_sha256_hex: cert_hash_hex,
            file_size: pdf_bytes.len(), bytes_after_last_signed_range: pdf_bytes.len().saturating_sub(end_signed),
            has_incremental_changes_after_sign: has_post,
            is_doc_timestamp, has_timestamp, timestamp_valid, timestamp_time, timestamp_authority,
        });
    }
    // Stable ordering by byte_range start (chronological order of signatures).
    out.sort_by_key(|s| s.byte_range.get(2).copied().unwrap_or(0));
    out
}

fn find_field_name_for_sig(doc: &Document, sig_oid: ObjectId) -> Option<String> {
    for (_, obj) in &doc.objects {
        if let Ok(d) = obj.as_dict() {
            if d.get(b"V").ok().and_then(|v| v.as_reference().ok()) == Some(sig_oid) {
                return d.get(b"T").ok().map(pdf_string_str);
            }
        }
    }
    None
}

/// In-app pure-Rust RSA signing helper used by tests and self-signed test key flows.
pub fn sign_with_rsa_private_key(pdf: &[u8], cert_der: &[u8], opts: &PadesSignOptions, pk: &RsaPrivateKey) -> Result<PadesSignOutput, String> {
    sign_pdf_incremental(pdf, cert_der, &[], opts, |digest| {
        pk.sign(Pkcs1v15Sign::new::<Sha256>(), digest).map_err(|e| format!("RSA 签名失败: {e}"))
    })
}

/// Extract ByteRange signed content bytes of signature `idx` (0-based) for external OpenSSL cross-verification.
pub fn extract_byte_range_signed_content(pdf: &[u8], byte_range: &[u64]) -> Result<Vec<u8>, String> {
    if byte_range.len() != 4 { return Err("ByteRange 长度非 4".into()); }
    let a = byte_range[0] as usize; let l1 = byte_range[1] as usize;
    let b = byte_range[2] as usize; let l2 = byte_range[3] as usize;
    if a + l1 > pdf.len() || b + l2 > pdf.len() { return Err("ByteRange 越界".into()); }
    let mut out = Vec::with_capacity(l1 + l2);
    out.extend_from_slice(&pdf[a..a + l1]);
    out.extend_from_slice(&pdf[b..b + l2]);
    Ok(out)
}

pub fn load_rsa_private_key_from_pkcs1_der(der: &[u8]) -> Result<RsaPrivateKey, String> {
    RsaPrivateKey::from_pkcs1_der(der).map_err(|e| format!("解析 PKCS#1 私钥失败: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::Object;

    fn test_pdf() -> Vec<u8> {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let ef = crate::font_embed::embed_cjk_font(&mut doc, &crate::font_embed::collect_chars(&["PAdES 签名验证文档"]), None).unwrap();
        let cid = doc.add_object(Stream::new(dictionary! {}, Vec::new()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![Object::Real(0.0), Object::Real(0.0), Object::Real(595.0), Object::Real(842.0)],
            "Resources" => dictionary! {}, "Contents" => Object::Reference(cid),
        });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::from(pid)], "Count" => 1 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        crate::font_embed::append_text_runs(&mut doc, pid, &ef, &[crate::font_embed::TextRunSpec::plain("PAdES 签名验证文档", 56.0, 720.0, 14.0, 0.0)]).unwrap();
        crate::save_to_bytes(&doc).unwrap()
    }

    fn fixtures() -> (&'static [u8], RsaPrivateKey) {
        let cert = include_bytes!("../assets/test_pades_cert.der");
        let key = load_rsa_private_key_from_pkcs1_der(include_bytes!("../assets/test_pades_key.der")).unwrap();
        (cert, key)
    }

    #[test]
    fn pades_sign_incremental_verify_math_and_tamper_detection() {
        let (cert, key) = fixtures();
        let orig = test_pdf();
        let out = sign_with_rsa_private_key(&orig, cert, &PadesSignOptions { signer_name: "张测试".into(), reason: "审核通过".into(), signing_time_unix: 1798200000, ..Default::default() }, &key).unwrap();
        assert_eq!(&out.pdf[..orig.len()], &orig[..], "original bytes prefix completely preserved in incremental signature");
        assert!(out.pdf.len() > orig.len());

        let reports = verify_pades_signatures(&out.pdf);
        assert_eq!(reports.len(), 1);
        let r0 = &reports[0];
        assert!(r0.byte_range_valid && r0.digest_matches && r0.signature_math_valid && r0.cert_binding_valid && r0.overall_valid, "report: {:#?}", r0);
        assert!(r0.subject_cn.contains("PDF Studio Test Signer"), "CN extracted: {}", r0.subject_cn);
        assert_eq!(r0.signer_name, "张测试", "Chinese signer name roundtrips cleanly");
        assert_eq!(r0.reason, "审核通过");
        assert_eq!(r0.sub_filter, "ETSI.CAdES.detached");

        // Tamper 1 byte inside ByteRange slice 1 -> digest mismatch and invalid overall.
        let mut tampered = out.pdf.clone();
        tampered[20] ^= 0x01;
        let rt = verify_pades_signatures(&tampered);
        assert_eq!(rt.len(), 1);
        assert!(!rt[0].digest_matches && !rt[0].overall_valid, "tampering must be detected: {:#?}", rt[0]);

        // Second signature appended incrementally -> first signature still valid and second also valid.
        let out2 = sign_with_rsa_private_key(&out.pdf, cert, &PadesSignOptions { signer_name: "第二签署人".into(), signing_time_unix: 1798203600, visible_rect: [36.0, 96.0, 220.0, 52.0], ..Default::default() }, &key).unwrap();
        assert_eq!(&out2.pdf[..out.pdf.len()], &out.pdf[..], "second signature preserves first signature bytes");
        let r2 = verify_pades_signatures(&out2.pdf);
        assert_eq!(r2.len(), 2);
        assert!(r2.iter().all(|x| x.overall_valid), "both chained PAdES signatures valid: {:#?}", r2);
    }

    #[test]
    fn cms_cross_check_self_consistency() {
        let (cert, key) = fixtures();
        let data = b"hello detached cms content 1234567890";
        let (cms, attrs_set) = build_cms_detached(data, cert, &[], 1798200000, |d| {
            key.sign(Pkcs1v15Sign::new::<Sha256>(), d).map_err(|e| e.to_string())
        }).unwrap();
        // Parse our CMS directly
        let parsed = parse_cms(&cms).unwrap();
        assert_eq!(attrs_set, parsed.attrs_set_for_hash);
        assert_eq!(Sha256::digest(data).as_slice(), parsed.message_digest.as_slice());
        let pk = cert_rsa_public_key(cert).unwrap();
        assert!(pk.verify(Pkcs1v15Sign::new::<Sha256>(), &Sha256::digest(&parsed.attrs_set_for_hash), &parsed.signature).is_ok());
    }
}
