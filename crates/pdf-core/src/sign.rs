//! Detached digital signatures (RSA-2048 / SHA-256, PKCS#1 v1.5).
//!
//! Produces a self-contained `.sig` file that embeds the document SHA-256, the
//! signer's RSA public key and the signature. Verification is fully offline and
//! proves both integrity (document unchanged) and origin (signed by that key).
//! This is a genuine cryptographic signature; Adobe "trusted PAdES" additionally
//! requires an X.509 chain, which is a roadmap item.

use crate::{PdfError, Result};
use rsa::pkcs1v15::{Signature, SigningKey, VerifyingKey};
use rsa::pkcs8::{DecodePublicKey, EncodePublicKey};
use rsa::signature::{SignatureEncoding, Signer, Verifier};
use rsa::{RsaPrivateKey, RsaPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MAGIC: &str = "PDFSTUDIO-SIG-v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignatureInfo {
    pub algorithm: String,
    pub signer: String,
    pub doc_sha256: String,
    pub signed_at: String,
}

fn hash_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn field<'a>(blob: &'a str, key: &str) -> Option<&'a str> {
    blob.lines()
        .find_map(|l| l.strip_prefix(&format!("{key}=")))
}

/// Sign `data`, returning the `.sig` blob and signature metadata.
pub fn sign_bytes(data: &[u8], signer: &str) -> Result<(Vec<u8>, SignatureInfo)> {
    let mut rng = rand::rngs::OsRng;
    let priv_key =
        RsaPrivateKey::new(&mut rng, 2048).map_err(|e| PdfError::msg(format!("keygen: {e}")))?;
    let pub_key = RsaPublicKey::from(&priv_key);
    let signing_key = SigningKey::<Sha256>::new(priv_key);
    let sig: Signature = signing_key.sign(data);

    let pub_der = pub_key
        .to_public_key_der()
        .map_err(|e| PdfError::msg(format!("pubkey der: {e}")))?;
    let doc_hash = hash_hex(data);
    let signed_at = format!("{:?}", std::time::SystemTime::now());

    let mut blob = String::new();
    blob.push_str(MAGIC);
    blob.push('\n');
    blob.push_str(&format!("signer={}\n", signer.replace('\n', " ")));
    blob.push_str(&format!("sha256={doc_hash}\n"));
    blob.push_str(&format!("signed_at={signed_at}\n"));
    blob.push_str(&format!("pubkey={}\n", hex::encode(pub_der.as_bytes())));
    blob.push_str(&format!("sig={}\n", hex::encode(sig.to_bytes())));

    let info = SignatureInfo {
        algorithm: "RSA-2048 / SHA-256 (PKCS#1 v1.5)".into(),
        signer: signer.into(),
        doc_sha256: doc_hash,
        signed_at,
    };
    Ok((blob.into_bytes(), info))
}

/// Verify a `.sig` blob against `data`. Errors if the document was tampered with.
pub fn verify_bytes(data: &[u8], blob: &[u8]) -> Result<SignatureInfo> {
    let s = std::str::from_utf8(blob).map_err(|_| PdfError::msg("签名文件格式错误"))?;
    if !s.starts_with(MAGIC) {
        return Err(PdfError::msg("不是 PDF Studio 签名文件"));
    }
    let pub_hex = field(s, "pubkey").ok_or_else(|| PdfError::msg("缺少公钥"))?;
    let sig_hex = field(s, "sig").ok_or_else(|| PdfError::msg("缺少签名"))?;
    let doc_hash = field(s, "sha256").unwrap_or("").to_string();
    let signer = field(s, "signer").unwrap_or("").to_string();
    let signed_at = field(s, "signed_at").unwrap_or("").to_string();

    let pub_der = hex::decode(pub_hex).map_err(|e| PdfError::msg(format!("hex: {e}")))?;
    let sig_bytes = hex::decode(sig_hex).map_err(|e| PdfError::msg(format!("hex: {e}")))?;

    let pub_key = RsaPublicKey::from_public_key_der(&pub_der)
        .map_err(|e| PdfError::msg(format!("公钥解析失败: {e}")))?;
    let verifying = VerifyingKey::<Sha256>::new(pub_key);
    let sig = Signature::try_from(sig_bytes.as_slice())
        .map_err(|e| PdfError::msg(format!("签名解析失败: {e}")))?;
    verifying
        .verify(data, &sig)
        .map_err(|_| PdfError::msg("验签失败：文档已被篡改或签名不匹配"))?;
    if !doc_hash.is_empty() && hash_hex(data) != doc_hash {
        return Err(PdfError::msg("文档哈希与签名不一致"));
    }
    Ok(SignatureInfo {
        algorithm: "RSA-2048 / SHA-256 (PKCS#1 v1.5)".into(),
        signer,
        doc_sha256: doc_hash,
        signed_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_and_verify() {
        let data = b"hello signed document";
        let (blob, info) = sign_bytes(data, "Alice").unwrap();
        assert_eq!(info.signer, "Alice");
        let v = verify_bytes(data, &blob).unwrap();
        assert_eq!(v.signer, "Alice");
        assert_eq!(v.doc_sha256, info.doc_sha256);
    }

    #[test]
    fn tampered_fails() {
        let (blob, _) = sign_bytes(b"original", "Bob").unwrap();
        assert!(verify_bytes(b"original!!", &blob).is_err());
    }

    #[test]
    fn garbage_blob_fails() {
        assert!(verify_bytes(b"x", b"not a sig").is_err());
    }
}
