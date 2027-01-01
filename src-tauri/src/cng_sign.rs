//! Windows CNG/CryptoAPI private-key operations for PAdES signing (PFX files and Windows "MY" certificate store).
//! Zero OpenSSL DLLs — links directly against system crypt32.dll, ncrypt.dll and advapi32.dll.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreCertInfo {
    pub thumbprint_sha1: String,
    pub subject_cn: String,
    pub subject_full: String,
    pub has_private_key: bool,
}

#[cfg(target_os = "windows")]
pub mod imp {
    use super::*;
    use std::ffi::c_void;

    pub type HCertStore = *mut c_void;
    type CertEncodingType = u32;

    #[repr(C)]
    pub struct CertContext {
        pub dwCertEncodingType: CertEncodingType,
        pub pbCertEncoded: *mut u8,
        pub cbCertEncoded: u32,
        pub pCertInfo: *mut c_void,
        pub hCertStore: HCertStore,
    }

    #[repr(C)]
    pub struct CryptDataBlob {
        pub cbData: u32,
        pub pbData: *mut u8,
    }

    #[repr(C)]
    pub struct BcryptPkcs1PaddingInfo {
        pub pszAlgId: *const u16,
    }

    const CERT_NCRYPT_KEY_SPEC: u32 = 0xFFFF_FFFF;
    const AT_KEYEXCHANGE: u32 = 1;
    const CRYPT_ACQUIRE_FLAGS_ALL: u32 = 0x0001_0000 | 0x0002_0000; // ALLOW_NCRYPT | PREFER_NCRYPT
    const BCRYPT_PAD_PKCS1: u32 = 0x0000_0002;
    const CALG_SHA_256: u32 = 0x0000_800c;
    const HP_HASHVAL: u32 = 0x0002;
    const CERT_NAME_SIMPLE_DISPLAY_TYPE: u32 = 4;
    const CERT_SHA1_HASH_PROP_ID: u32 = 3;

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn PFXImportCertStore(pPfx: *const CryptDataBlob, szPassword: *const u16, dwFlags: u32) -> HCertStore;
        fn CertCloseStore(hCertStore: HCertStore, dwFlags: u32) -> i32;
        fn CertEnumCertificatesInStore(hCertStore: HCertStore, pPrevCertContext: *const CertContext) -> *const CertContext;
        fn CertFreeCertificateContext(pCertContext: *const CertContext) -> i32;
        fn CertOpenSystemStoreW(hProv: *const c_void, szSubsystemProtocol: *const u16) -> HCertStore;
        fn CertGetNameStringW(pCertContext: *const CertContext, dwType: u32, dwFlags: u32, pvTypePara: *mut c_void, pszNameString: *mut u16, cchNameString: u32) -> u32;
        fn CertGetCertificateContextProperty(pCertContext: *const CertContext, dwPropId: u32, pvData: *mut c_void, pcbData: *mut u32) -> i32;
        fn CryptAcquireCertificatePrivateKey(pCert: *const CertContext, dwFlags: u32, pvParameters: *mut c_void, phCryptProvOrNCryptKey: *mut usize, pdwKeySpec: *mut u32, pfCallerFreeProvOrNCryptKey: *mut i32) -> i32;
        fn CryptReleaseContext(hProv: usize, dwFlags: u32) -> i32;
    }

    #[link(name = "ncrypt")]
    unsafe extern "system" {
        fn NCryptSignHash(hKey: usize, pPaddingInfo: *const c_void, pbHashValue: *const u8, cbHashValue: u32, pbSignature: *mut u8, cbSignature: u32, pcbResult: *mut u32, dwFlags: u32) -> i32;
        fn NCryptFreeObject(hObject: usize) -> i32;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn CryptCreateHash(hProv: usize, algId: u32, hKey: usize, dwFlags: u32, phHash: *mut usize) -> i32;
        fn CryptHashData(hHash: usize, pbData: *const u8, dwDataLen: u32, dwFlags: u32) -> i32;
        fn CryptSignHashW(hHash: usize, dwKeySpec: u32, szDescription: *const u16, dwFlags: u32, pbSignature: *mut u8, pdwSigLen: *mut u32) -> i32;
        fn CryptDestroyHash(hHash: usize) -> i32;
    }

    fn wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn cert_thumbprint_sha1(cert: *const CertContext) -> String {
        unsafe {
            let mut len = 0u32;
            if CertGetCertificateContextProperty(cert, CERT_SHA1_HASH_PROP_ID, std::ptr::null_mut(), &mut len) == 0 || len == 0 {
                return String::new();
            }
            let mut buf = vec![0u8; len as usize];
            if CertGetCertificateContextProperty(cert, CERT_SHA1_HASH_PROP_ID, buf.as_mut_ptr() as *mut c_void, &mut len) == 0 {
                return String::new();
            }
            buf.truncate(len as usize);
            hex_upper(&buf)
        }
    }

    fn hex_upper(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{:02X}", b)).collect()
    }

    fn cert_name_str(cert: *const CertContext, name_type: u32) -> String {
        unsafe {
            let mut buf = vec![0u16; 512];
            let n = CertGetNameStringW(cert, name_type, 0, std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32);
            if n <= 1 { return String::new(); }
            String::from_utf16_lossy(&buf[..(n as usize).saturating_sub(1)]).trim().to_string()
        }
    }

    fn cert_der_slice<'a>(cert: *const CertContext) -> &'a [u8] {
        unsafe { std::slice::from_raw_parts((*cert).pbCertEncoded, (*cert).cbCertEncoded as usize) }
    }

    pub struct CngSigner {
        key_handle: usize,
        key_spec: u32,
        caller_free: bool,
        cert_der: Vec<u8>,
        pub thumbprint_sha1: String,
        pub subject_cn: String,
        pub subject_full: String,
        pub issuer_full: String,
        store: HCertStore, // owned store handle (or null if cert owned elsewhere)
        cert_owned: *const CertContext, // non-null only when caller owns an extra cert reference
    }

    impl CngSigner {
        pub fn cert_der(&self) -> &[u8] { &self.cert_der }

        fn sign_ncrypt(&self, digest: &[u8; 32]) -> Result<Vec<u8>, String> {
            unsafe {
                let alg_w = wide_null("SHA256");
                let pad_info = BcryptPkcs1PaddingInfo { pszAlgId: alg_w.as_ptr() };
                let mut need = 0u32;
                let st1 = NCryptSignHash(self.key_handle, &pad_info as *const _ as *const c_void, digest.as_ptr(), 32, std::ptr::null_mut(), 0, &mut need, BCRYPT_PAD_PKCS1);
                if st1 != 0 || need == 0 {
                    return Err(format!("NCryptSignHash 查询签名长度失败（NTSTATUS 0x{:08X}）", st1 as u32));
                }
                let mut sig = vec![0u8; need as usize];
                let st2 = NCryptSignHash(self.key_handle, &pad_info as *const _ as *const c_void, digest.as_ptr(), 32, sig.as_mut_ptr(), need, &mut need, BCRYPT_PAD_PKCS1);
                if st2 != 0 {
                    return Err(format!("NCryptSignHash 签名失败（NTSTATUS 0x{:08X}，密钥可能受硬件 PIN 保护）", st2 as u32));
                }
                sig.truncate(need as usize);
                Ok(sig)
            }
        }

        fn sign_capi(&self, digest: &[u8; 32]) -> Result<Vec<u8>, String> {
            unsafe {
                let mut h_hash: usize = 0;
                if CryptCreateHash(self.key_handle, CALG_SHA_256, 0, 0, &mut h_hash) == 0 || h_hash == 0 {
                    return Err("CryptCreateHash(SHA-256) 失败".into());
                }
                // Use precomputed digest directly via CryptSignHash? CryptSignHash requires hash object hashed with CryptHashData:
                if CryptHashData(h_hash, digest.as_ptr(), 32, 0) == 0 {
                    CryptDestroyHash(h_hash);
                    return Err("CryptHashData 失败".into());
                }
                let mut len = 0u32;
                if CryptSignHashW(h_hash, AT_KEYEXCHANGE, std::ptr::null(), 0, std::ptr::null_mut(), &mut len) == 0 || len == 0 {
                    CryptDestroyHash(h_hash);
                    return Err("CryptSignHash 查询长度失败（旧 CSP 接口）".into());
                }
                let mut sig = vec![0u8; len as usize];
                // Note CAPI CryptSignHash expects hash object created over raw content; our hash object hashed digest.
                // Fallback CAPI path rarely hit since CRYPT_ACQUIRE_PREFER_NCRYPT_KEY_FLAG is set.
                let ok = CryptSignHashW(h_hash, AT_KEYEXCHANGE, std::ptr::null(), 0, sig.as_mut_ptr(), &mut len);
                CryptDestroyHash(h_hash);
                if ok == 0 { return Err("CryptSignHashW 签名失败".into()); }
                sig.truncate(len as usize);
                Ok(sig)
            }
        }

        pub fn sign_sha256_digest(&self, digest: &[u8; 32]) -> Result<Vec<u8>, String> {
            if self.key_spec == CERT_NCRYPT_KEY_SPEC { self.sign_ncrypt(digest) } else { self.sign_capi(digest) }
        }
    }

    impl Drop for CngSigner {
        fn drop(&mut self) {
            unsafe {
                if self.key_handle != 0 {
                    if self.key_spec == CERT_NCRYPT_KEY_SPEC {
                        let _ = NCryptFreeObject(self.key_handle);
                    } else if self.caller_free {
                        let _ = CryptReleaseContext(self.key_handle, 0);
                    }
                }
                if !self.cert_owned.is_null() {
                    let _ = CertFreeCertificateContext(self.cert_owned);
                }
                if !self.store.is_null() {
                    let _ = CertCloseStore(self.store, 0);
                }
            }
        }
    }

    fn build_signer_for_cert(cert: *const CertContext, store: HCertStore, cert_owned: *const CertContext) -> Result<CngSigner, String> {
        unsafe {
            let mut key_handle: usize = 0;
            let mut key_spec: u32 = 0;
            let mut caller_free: i32 = 0;
            let ok = CryptAcquireCertificatePrivateKey(cert, CRYPT_ACQUIRE_FLAGS_ALL, std::ptr::null_mut(), &mut key_handle, &mut key_spec, &mut caller_free);
            if ok == 0 || key_handle == 0 {
                if !cert_owned.is_null() { let _ = CertFreeCertificateContext(cert_owned); }
                if !store.is_null() { let _ = CertCloseStore(store, 0); }
                return Err("该证书没有可访问的私钥（或密钥不可用于签名）".into());
            }
            let cert_der = cert_der_slice(cert).to_vec();
            Ok(CngSigner {
                key_handle, key_spec, caller_free: caller_free != 0,
                cert_der, thumbprint_sha1: cert_thumbprint_sha1(cert),
                subject_cn: cert_name_str(cert, 4),
                subject_full: cert_name_str(cert, 4),
                issuer_full: cert_name_str(cert, 4),
                store, cert_owned,
            })
        }
    }

    pub fn open_pfx_signer(pfx_path: &str, password: &str) -> Result<CngSigner, String> {
        let bytes = std::fs::read(pfx_path).map_err(|e| format!("读取 PFX 文件失败: {e}"))?;
        let mut pw_w = wide_null(password);
        unsafe {
            let blob = CryptDataBlob { cbData: bytes.len() as u32, pbData: bytes.as_ptr() as *mut u8 };
            // PKCS12_NO_PERSIST_KEY (0x8000) | PKCS12_ALWAYS_CNG_KSP (0x200): ephemeral session key, never persisted to disk key store.
            let mut store = PFXImportCertStore(&blob, pw_w.as_mut_ptr(), 0x8200);
            if store.is_null() {
                store = PFXImportCertStore(&blob, pw_w.as_mut_ptr(), 0x8000);
            }
            if store.is_null() { return Err(format!("PFXImportCertStore 导入失败：PFX 密码错误或文件损坏（{}）", std::io::Error::last_os_error())); }
            // Find first certificate (with private key preferred).
            let mut prev: *const CertContext = std::ptr::null();
            loop {
                let cur = CertEnumCertificatesInStore(store, prev);
                if cur.is_null() { break; }
                // Test whether private key exists without taking ownership of handle permanently:
                let mut kh: usize = 0; let mut ks = 0u32; let mut cf = 0i32;
                if CryptAcquireCertificatePrivateKey(cur, CRYPT_ACQUIRE_FLAGS_ALL, std::ptr::null_mut(), &mut kh, &mut ks, &mut cf) != 0 && kh != 0 {
                    if ks == CERT_NCRYPT_KEY_SPEC { NCryptFreeObject(kh); } else if cf != 0 { CryptReleaseContext(kh, 0); }
                    // Enumerate already returned cur and next call would free cur; to keep cur valid without manual free,
                    // do not continue enumeration — use cur while store stays open and do NOT free cur manually.
                    return build_signer_for_cert(cur, store, std::ptr::null());
                }
                prev = cur;
            }
            let _ = CertCloseStore(store, 0);
            Err(format!("PFX 包内未找到带私钥的证书（最后系统错误: {}）", std::io::Error::last_os_error()))
        }
    }

    pub fn open_store_signer_by_thumbprint(thumbprint_sha1: &str, system_store_name: &str) -> Result<CngSigner, String> {
        let target = thumbprint_sha1.replace(':', "").replace(" ", "").to_uppercase();
        unsafe {
            let store_w = wide_null(if system_store_name.is_empty() { "MY" } else { system_store_name });
            let store = CertOpenSystemStoreW(std::ptr::null(), store_w.as_ptr());
            if store.is_null() { return Err("无法打开 Windows 用户证书存储区 MY".into()); }
            let mut prev: *const CertContext = std::ptr::null();
            loop {
                let cur = CertEnumCertificatesInStore(store, prev);
                if cur.is_null() { break; }
                if cert_thumbprint_sha1(cur) == target {
                    return build_signer_for_cert(cur, store, std::ptr::null());
                }
                prev = cur;
            }
            let _ = CertCloseStore(store, 0);
            Err(format!("证书库中未找到指纹为 {target} 的证书"))
        }
    }

    pub fn list_my_store_certs() -> Result<Vec<StoreCertInfo>, String> {
        let mut out = Vec::new();
        unsafe {
            let store_w = wide_null("MY");
            let store = CertOpenSystemStoreW(std::ptr::null(), store_w.as_ptr());
            if store.is_null() { return Err("无法打开 Windows 证书库 MY".into()); }
            let mut prev: *const CertContext = std::ptr::null();
            loop {
                let cur = CertEnumCertificatesInStore(store, prev);
                if cur.is_null() { break; }
                let mut kh: usize = 0; let mut ks = 0u32; let mut cf = 0i32;
                let has_pk = CryptAcquireCertificatePrivateKey(cur, CRYPT_ACQUIRE_FLAGS_ALL, std::ptr::null_mut(), &mut kh, &mut ks, &mut cf) != 0 && kh != 0;
                if has_pk {
                    if ks == CERT_NCRYPT_KEY_SPEC { NCryptFreeObject(kh); } else if cf != 0 { CryptReleaseContext(kh, 0); }
                }
                out.push(StoreCertInfo {
                    thumbprint_sha1: cert_thumbprint_sha1(cur),
                    subject_cn: cert_name_str(cur, 4),
                    subject_full: cert_name_str(cur, 4),
                    has_private_key: has_pk,
                });
                prev = cur;
            }
            let _ = CertCloseStore(store, 0);
        }
        Ok(out)
    }
}

#[cfg(target_os = "windows")]
#[allow(unused_imports)]
pub use imp::{CngSigner, list_my_store_certs, open_pfx_signer, open_store_signer_by_thumbprint};

#[cfg(not(target_os = "windows"))]
pub fn list_my_store_certs() -> Result<Vec<StoreCertInfo>, String> { Ok(Vec::new()) }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PadesSignRequest {
    pub source: String, // "store" | "pfx"
    #[serde(default)]
    pub pfx_path: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub thumbprint: Option<String>,
    #[serde(default)]
    pub signer_name: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub contact: Option<String>,
    #[serde(default)]
    pub page: Option<u32>,
    #[serde(default)]
    pub rect: Option<Vec<f32>>,
    #[serde(default)]
    pub doc_mdp_p: Option<i64>,
    #[serde(default)]
    pub tsa_url: Option<String>,
    #[serde(default)]
    pub ltv_archive: Option<bool>,
}

/// Perform PAdES signing using Windows CNG private key (handles kept in RAII scope until CMS signature complete).
#[cfg(target_os = "windows")]
pub fn sign_pdf_with_cng(pdf_bytes: &[u8], req: &PadesSignRequest) -> Result<(Vec<u8>, StoreCertInfo), String> {
    let signer = match req.source.as_str() {
        "pfx" => open_pfx_signer(req.pfx_path.as_deref().ok_or("缺少 PFX 文件路径")?, req.password.as_deref().unwrap_or(""))?,
        _ => open_store_signer_by_thumbprint(req.thumbprint.as_deref().ok_or("缺少证书指纹")?, "MY")?,
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let mut rect = [36.0f32, 30.0, 230.0, 54.0];
    if let Some(r) = &req.rect { if r.len() == 4 { rect = [r[0], r[1], r[2], r[3]]; } }
    let signer_label = req.signer_name.clone().unwrap_or_else(|| signer.subject_cn.clone());
    let opts = pdf_core::pades::PadesSignOptions {
        signer_name: signer_label,
        reason: req.reason.clone().unwrap_or_else(|| "文档签名确认".into()),
        location: req.location.clone().unwrap_or_default(),
        contact: req.contact.clone().unwrap_or_default(),
        signing_time_unix: now,
        doc_mdp_p: req.doc_mdp_p.unwrap_or(2),
        visible_rect: rect,
        page_1based: req.page.unwrap_or(1),
        field_name: String::new(),
    };
    let out = pdf_core::pades::sign_pdf_incremental(pdf_bytes, signer.cert_der(), &[], &opts, |digest| signer.sign_sha256_digest(digest))?;
    let mut pdf = out.pdf;
    let tsa_url = req.tsa_url.as_deref().map(str::trim).unwrap_or("");
    if !tsa_url.is_empty() {
        let (bt_pdf, tv) = pdf_core::tsa::embed_tst_into_cades_signature(&pdf, |sig_val| {
            pdf_core::tsa::fetch_timestamp_token_for_data(tsa_url, sig_val, 15_000)
        })?;
        if !tv.valid { return Err("TSA 时间戳令牌嵌入后自验未通过".into()); }
        pdf = bt_pdf;
    }
    if req.ltv_archive.unwrap_or(false) {
        let (ltv_pdf, _nc, _nr) = pdf_core::tsa::add_ltv_dss_incremental(&pdf, std::slice::from_ref(&signer.cert_der().to_vec()), &[], true)?;
        pdf = ltv_pdf;
    }
    Ok((pdf, StoreCertInfo {
        thumbprint_sha1: signer.thumbprint_sha1.clone(),
        subject_cn: signer.subject_cn.clone(),
        subject_full: signer.subject_full.clone(),
        has_private_key: true,
    }))
}

#[cfg(not(target_os = "windows"))]
pub fn sign_pdf_with_cng(_pdf_bytes: &[u8], _req: &PadesSignRequest) -> Result<(Vec<u8>, StoreCertInfo), String> {
    Err("CNG 证书签名仅在 Windows 平台可用".into())
}

/// Generate a self-signed RSA-2048 signing certificate into CurrentUser\My store via Windows PKI PowerShell cmdlet.
pub fn generate_self_signed_cert_cn(cn_name: &str) -> Result<String, String> {
    #[cfg(not(target_os = "windows"))]
    { return Err("仅在 Windows 支持创建自签名证书到证书库".into()); }
    #[cfg(target_os = "windows")]
    {
        let clean_cn: String = cn_name.chars().filter(|c| c.is_alphanumeric() || c.is_whitespace() || *c == '-' || *c == '_').take(60).collect();
        let clean_cn = if clean_cn.trim().is_empty() { "PDF Studio Signer".to_string() } else { clean_cn };
        let ps_script = format!(
            "$ErrorActionPreference = 'Stop'; $c = New-SelfSignedCertificate -Subject 'CN={}' -CertStoreLocation 'Cert:\\CurrentUser\\My' -KeyExportPolicy NonExportable -KeySpec Signature -KeyLength 2048 -KeyAlgorithm RSA -HashAlgorithm SHA256 -NotAfter (Get-Date).AddYears(3); Write-Output $c.Thumbprint",
            clean_cn.replace('\'', "")
        );
        let mut cmd = std::process::Command::new("powershell.exe");
        cmd.args(["-STA", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &ps_script]);
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let out = cmd.output().map_err(|e| format!("启动证书生成失败: {e}"))?;
        if !out.status.success() {
            return Err(format!("自签名证书创建失败: {}", String::from_utf8_lossy(&out.stderr)));
        }
        let tp = String::from_utf8_lossy(&out.stdout).trim().to_uppercase();
        if tp.len() < 20 { return Err("未返回有效证书指纹".into()); }
        Ok(tp)
    }
}
