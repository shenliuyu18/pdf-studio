//! Document encryption & permission controls (AES-256, PDF 2.0 / R6).
//!
//! Uses lopdf's standard security handler. Produces an encrypted PDF protected by
//! a user password (to open) and an owner password (to change permissions), with
//! fine-grained permission flags (print / modify / copy / annotate / fill / assemble).

use crate::{PdfError, Result};
use lopdf::encryption::crypt_filters::{Aes256CryptFilter, CryptFilter};
use lopdf::{Document, EncryptionState, EncryptionVersion, Permissions};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

fn yes() -> bool {
    true
}

/// Options describing how to protect a document.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncryptOptions {
    /// Password to change permissions (may be empty).
    #[serde(default)]
    pub owner_password: String,
    /// Password required to open the document (may be empty → opens freely but still restricted).
    #[serde(default)]
    pub user_password: String,
    #[serde(default = "yes")]
    pub allow_print: bool,
    #[serde(default = "yes")]
    pub allow_modify: bool,
    #[serde(default = "yes")]
    pub allow_copy: bool,
    #[serde(default = "yes")]
    pub allow_annotate: bool,
    #[serde(default = "yes")]
    pub allow_fill_forms: bool,
    #[serde(default = "yes")]
    pub allow_assemble: bool,
}

impl Default for EncryptOptions {
    fn default() -> Self {
        EncryptOptions {
            owner_password: String::new(),
            user_password: String::new(),
            allow_print: true,
            allow_modify: true,
            allow_copy: true,
            allow_annotate: true,
            allow_fill_forms: true,
            allow_assemble: true,
        }
    }
}

impl EncryptOptions {
    fn permissions(&self) -> Permissions {
        let mut p = Permissions::empty();
        if self.allow_print {
            p |= Permissions::PRINTABLE | Permissions::PRINTABLE_IN_HIGH_QUALITY;
        }
        if self.allow_modify {
            p |= Permissions::MODIFIABLE;
        }
        if self.allow_copy {
            p |= Permissions::COPYABLE | Permissions::COPYABLE_FOR_ACCESSIBILITY;
        }
        if self.allow_annotate {
            p |= Permissions::ANNOTABLE;
        }
        if self.allow_fill_forms {
            p |= Permissions::FILLABLE;
        }
        if self.allow_assemble {
            p |= Permissions::ASSEMBLABLE;
        }
        p
    }
}

/// Encrypt `doc` in place with AES-256. The document must not already be encrypted.
pub fn encrypt(doc: &mut Document, opts: &EncryptOptions) -> Result<()> {
    if doc.is_encrypted() {
        return Err(PdfError::msg("document is already encrypted"));
    }
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|e| PdfError::msg(format!("rng: {e}")))?;

    let mut filters: BTreeMap<Vec<u8>, Arc<dyn CryptFilter>> = BTreeMap::new();
    filters.insert(b"StdCF".to_vec(), Arc::new(Aes256CryptFilter));

    let state = EncryptionState::try_from(EncryptionVersion::V5 {
        encrypt_metadata: true,
        crypt_filters: filters,
        file_encryption_key: &key,
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: &opts.owner_password,
        user_password: &opts.user_password,
        permissions: opts.permissions(),
    })
    .map_err(|e| PdfError::msg(format!("encrypt state: {e}")))?;

    doc.encrypt(&state)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Object};

    fn build() -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let content_id = doc.add_object(lopdf::Stream::new(
            dictionary! {},
            b"BT /F1 12 Tf 72 700 Td (secret) Tj ET".to_vec(),
        ));
        let font_id = doc.add_object(dictionary! { "Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica" });
        let page_id = doc.add_object(dictionary! {
            "Type"=>"Page","Parent"=>Object::Reference(pages_id),
            "MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],
            "Resources"=>dictionary!{ "Font"=>dictionary!{ "F1"=>Object::Reference(font_id) } },
            "Contents"=>Object::Reference(content_id),
        });
        let pages = dictionary!{ "Type"=>"Pages","Kids"=>vec![Object::Reference(page_id)],"Count"=>1 };
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let cat = doc.add_object(dictionary!{ "Type"=>"Catalog","Pages"=>Object::Reference(pages_id) });
        doc.trailer.set("Root", Object::Reference(cat));
        doc
    }

    #[test]
    fn encrypt_roundtrip_in_memory_and_file_marked() {
        let mut doc = build();
        let opts = EncryptOptions {
            owner_password: "owner".into(),
            user_password: "user".into(),
            ..Default::default()
        };
        encrypt(&mut doc, &opts).unwrap();

        // In-memory decrypt (correct password) restores readable structure.
        let mut mem = doc.clone();
        mem.decrypt("user").expect("correct user password");
        assert_eq!(mem.get_pages().len(), 1);

        // Saved file is a real encrypted PDF (carries /Encrypt). Full-file
        // decrypt correctness is verified independently with pdf.js
        // (scripts/verify_enc.mjs): correct password opens, wrong fails.
        let bytes = crate::save_to_bytes(&doc).unwrap();
        let loaded = Document::load_mem(&bytes).unwrap();
        assert!(loaded.is_encrypted());
        assert!(loaded.trailer.get(b"Encrypt").is_ok());
    }

    #[test]
    fn wrong_password_fails() {
        let mut doc = build();
        let opts = EncryptOptions {
            owner_password: "owner".into(),
            user_password: "user".into(),
            ..Default::default()
        };
        encrypt(&mut doc, &opts).unwrap();
        let bytes = crate::save_to_bytes(&doc).unwrap();
        let mut d = Document::load_mem(&bytes).unwrap();
        assert!(d.decrypt("nope").is_err());
    }

    #[test]
    fn rejects_double_encrypt() {
        let mut doc = build();
        let opts = EncryptOptions::default();
        encrypt(&mut doc, &opts).unwrap();
        assert!(encrypt(&mut doc, &opts).is_err());
    }
}
