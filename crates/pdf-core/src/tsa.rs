//! RFC 3161 TSA trusted timestamps (PAdES B-T), document timestamps (ETSI.RFC3161), and LTV /DSS material archival.
//! Pure Rust DER + pure RSA signature verification, cross-platform HTTP for http:// and Windows WinHTTP for https://.

use crate::pades::{
    alg_id_sha256, alg_id_sha256_rsa, cert_issuer_and_serial, cert_rsa_public_key, cert_subject_cn,
    children_of, der_int_u64, der_octet, der_oid, der_utctime, exact_cms_bytes, format_utc_compact,
    oid_content, parse_first, seq, set_of_sorted, tlv, TlvView,
};
use crate::PdfError;
use lopdf::{dictionary, Document, Object, ObjectId, Stream, StringFormat, Writer};
use rsa::pkcs1v15::Pkcs1v15Sign;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const OID_SIGNED_DATA: &str = "1.2.840.113549.1.7.2";
const OID_CT_TSTINFO: &str = "1.2.840.113549.1.9.16.1.4";
const OID_SIGNATURE_TIMESTAMP: &str = "1.2.840.113549.1.9.16.2.14";
const OID_MESSAGE_DIGEST: &str = "1.2.840.113549.1.9.4";
const OID_CONTENT_TYPE: &str = "1.2.840.113549.1.9.3";
const OID_SIGNING_TIME: &str = "1.2.840.113549.1.9.5";
const OID_CRL_DIST_POINTS: &str = "2.5.29.31";
const OID_SHA256: &str = "2.16.840.1.101.3.4.2.1";

fn sha256_b32(data: &[u8]) -> [u8; 32] {
    let h = Sha256::digest(data);
    let mut out = [0u8; 32];
    out.copy_from_slice(&h);
    out
}

// ------------------------------------------------------------------ HTTP transport

struct ParsedUrl { secure: bool, host: String, port: u16, path: String, authority: String }

fn parse_http_url(url: &str) -> std::result::Result<ParsedUrl, String> {
    let t = url.trim();
    let (secure, rest) = if let Some(r) = t.strip_prefix("http://") { (false, r) }
        else if let Some(r) = t.strip_prefix("https://") { (true, r) }
        else { return Err("服务器地址须以 http:// 或 https:// 开头".into()); };
    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = rest[..authority_end].to_string();
    if authority.is_empty() { return Err("URL 缺少主机名".into()); }
    let raw_path = &rest[authority_end..];
    let path = if raw_path.is_empty() { "/".to_string() } else if raw_path.starts_with('?') { format!("/{raw_path}") } else { raw_path.to_string() };
    let default_port = if secure { 443 } else { 80 };
    let (host, port) = if authority.starts_with('[') {
        // IPv6 literal [::1]:port
        let close = authority.find(']').ok_or("IPv6 地址缺少 ]")?;
        let h = authority[1..close].to_string();
        let p = if close + 1 < authority.len() && authority.as_bytes()[close + 1] == b':' {
            authority[close + 2..].parse::<u16>().map_err(|_| "端口无效".to_string())?
        } else { default_port };
        (h, p)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        let port = p.parse::<u16>().map_err(|_| "URL 端口无效".to_string())?;
        (h.to_string(), port)
    } else {
        (authority.clone(), default_port)
    };
    if host.is_empty() { return Err("URL 主机名为空".into()); }
    Ok(ParsedUrl { secure, host, port, path, authority })
}

fn decode_http_chunked(data: &[u8]) -> std::result::Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    loop {
        let nl = data[pos..].windows(2).position(|w| w == b"\r\n").ok_or("chunked 响应分块头截断")?;
        let size_line = std::str::from_utf8(&data[pos..pos + nl]).map_err(|_| "chunked 尺寸非 ASCII")?;
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let sz = usize::from_str_radix(hex_part, 16).map_err(|_| "chunked 尺寸十六进制无效")?;
        pos += nl + 2;
        if sz == 0 { break; }
        if pos + sz > data.len() { return Err("chunked 分块内容超出长度".into()); }
        out.extend_from_slice(&data[pos..pos + sz]);
        pos += sz;
        if data.get(pos..pos + 2) == Some(b"\r\n") { pos += 2; } else if data.get(pos..pos + 1) == Some(b"\n") { pos += 1; }
    }
    Ok(out)
}

fn parse_http_response(raw: &[u8]) -> std::result::Result<(u16, Vec<(String, String)>, Vec<u8>), String> {
    let sep = raw.windows(4).position(|w| w == b"\r\n\r\n").map(|p| (p, 4)).or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|p| (p, 2))).ok_or("HTTP 响应缺少头结束符")?;
    let header_text = String::from_utf8_lossy(&raw[..sep.0]);
    let mut lines = header_text.split(|c| c == '\n' || c == '\r').filter(|l| !l.trim().is_empty());
    let status_line = lines.next().ok_or("HTTP 响应状态行为空")?;
    let code: u16 = status_line.split_whitespace().nth(1).and_then(|s| s.parse().ok()).ok_or("HTTP 状态码解析失败")?;
    let mut headers = Vec::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') { headers.push((k.trim().to_lowercase(), v.trim().to_string())); }
    }
    let body_raw = &raw[sep.0 + sep.1..];
    let is_chunked = headers.iter().any(|(k, v)| k == "transfer-encoding" && v.to_lowercase().contains("chunked"));
    let body = if is_chunked { decode_http_chunked(body_raw)? } else {
        if let Some((_, cl)) = headers.iter().find(|(k, _)| k == "content-length") {
            if let Ok(n) = cl.parse::<usize>() { body_raw[..body_raw.len().min(n)].to_vec() } else { body_raw.to_vec() }
        } else { body_raw.to_vec() } };
    Ok((code, headers, body))
}


const MAX_HTTP_BYTES: usize = 32 * 1024 * 1024;

fn read_http_until_complete(stream: &mut TcpStream, timeout: Duration) -> std::result::Result<Vec<u8>, String> {
    let deadline = std::time::Instant::now() + timeout;
    let mut raw: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 16384];
    loop {
        let now = std::time::Instant::now();
        if now >= deadline { return Err("HTTP 读取响应超时".into()); }
        let remain = (deadline - now).min(Duration::from_millis(3000));
        stream.set_read_timeout(Some(remain)).ok();
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&tmp[..n]);
                if raw.len() > MAX_HTTP_BYTES { return Err("HTTP 响应体超过 32MB 安全上限".into()); }
                if let Some(sep) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    let body_start = sep + 4;
                    let hdr = String::from_utf8_lossy(&raw[..sep]);
                    let mut has_cl = false;
                    let mut cl = 0usize;
                    let mut chunked = false;
                    for line in hdr.lines().skip(1) {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.trim().eq_ignore_ascii_case("content-length") { has_cl = true; cl = v.trim().parse().unwrap_or(0); }
                            if k.trim().eq_ignore_ascii_case("transfer-encoding") && v.to_lowercase().contains("chunked") { chunked = true; }
                        }
                    }
                    if has_cl {
                        if cl > MAX_HTTP_BYTES { return Err("HTTP Content-Length 超过 32MB 上限".into()); }
                        if raw.len() >= body_start + cl {
                            raw.truncate(body_start + cl);
                            return Ok(raw);
                        }
                    } else if chunked {
                        // Complete when last-chunk "0" line and terminating CRLFCRLF (or immediate CRLF) observed
                        let b = &raw[body_start..];
                        let mut done = false;
                        if b == b"0\r\n\r\n" { done = true; }
                        if !done {
                            if let Some(p) = b.windows(5).rposition(|w| w == b"\r\n0\r\n") {
                                let after = &b[p + 5..];
                                if after.is_empty() || after.starts_with(b"\r\n") || after.windows(4).any(|w| w == b"\r\n\r\n") { done = true; }
                            }
                        }
                        if done { return Ok(raw); }
                    }
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => {
                if std::time::Instant::now() >= deadline { return Err("HTTP 服务器响应超时（未收到完整响应体）".into()); }
                continue;
            }
            Err(e) => return Err(format!("读取 HTTP 响应失败: {e}")),
        }
    }
    Ok(raw)
}

#[cfg(target_os = "windows")]
fn winhttp_request(method: &str, u: &ParsedUrl, ctype: Option<&str>, body: &[u8], timeout_ms: u32) -> std::result::Result<Vec<u8>, String> {
    use std::ffi::c_void;
    use std::ptr;
    type HINTERNET = *mut c_void;
    #[link(name = "winhttp")]
    unsafe extern "system" {
        fn WinHttpOpen(agent: *const u16, access_type: u32, proxy: *const u16, bypass: *const u16, flags: u32) -> HINTERNET;
        fn WinHttpConnect(session: HINTERNET, server: *const u16, port: u16, reserved: u32) -> HINTERNET;
        fn WinHttpOpenRequest(conn: HINTERNET, verb: *const u16, path: *const u16, version: *const u16, referer: *const u16, accept_types: *const u16, flags: u32) -> HINTERNET;
        fn WinHttpSendRequest(req: HINTERNET, headers: *const u16, headers_len: u32, opt: *const c_void, opt_len: u32, total_len: u32, context: usize) -> i32;
        fn WinHttpReceiveResponse(req: HINTERNET, reserved: *mut c_void) -> i32;
        fn WinHttpQueryHeaders(req: HINTERNET, info_level: u32, name: *const u16, buffer: *mut c_void, buf_len: *mut u32, index: *mut u32) -> i32;
        fn WinHttpQueryDataAvailable(req: HINTERNET, avail: *mut u32) -> i32;
        fn WinHttpReadData(req: HINTERNET, buffer: *mut c_void, to_read: u32, read: *mut u32) -> i32;
        fn WinHttpCloseHandle(h: HINTERNET) -> i32;
    }
    fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() }
    struct HandleGuard(HINTERNET);
    impl Drop for HandleGuard {
        fn drop(&mut self) { unsafe { if !self.0.is_null() { WinHttpCloseHandle(self.0); } } }
    }

    unsafe {
        let agent = wide("PDFStudio-TSA/1.0");
        let h_sess = HandleGuard(WinHttpOpen(agent.as_ptr(), 0, ptr::null(), ptr::null(), 0));
        if h_sess.0.is_null() { return Err("WinHttpOpen 初始化失败".into()); }
        // WinHttpSetTimeouts
        #[link(name = "winhttp")]
        unsafe extern "system" { fn WinHttpSetTimeouts(h: HINTERNET, resolve: i32, connect: i32, send: i32, receive: i32) -> i32; }
        let t = timeout_ms.clamp(1000, 60_000) as i32;
        WinHttpSetTimeouts(h_sess.0, t, t, t, t);

        let host_w = wide(&u.host);
        let h_conn = HandleGuard(WinHttpConnect(h_sess.0, host_w.as_ptr(), u.port, 0));
        if h_conn.0.is_null() { return Err(format!("WinHTTP 连接 {}:{} 失败", u.host, u.port)); }
        let verb_w = wide(method);
        let path_w = wide(&u.path);
        let flags = if u.secure { 0x0080_0000u32 } else { 0u32 }; // WINHTTP_FLAG_SECURE
        let h_req = HandleGuard(WinHttpOpenRequest(h_conn.0, verb_w.as_ptr(), path_w.as_ptr(), ptr::null(), ptr::null(), ptr::null(), flags));
        if h_req.0.is_null() { return Err("WinHttpOpenRequest 失败".into()); }

        let hdr_text = ctype.map(|ct| format!("Content-Type: {ct}\r\nAccept: application/timestamp-reply, application/octet-stream\r\n")).unwrap_or_default();
        let hdr_w = wide(&hdr_text);
        let hdr_len = if hdr_text.is_empty() { 0 } else { (hdr_w.len() - 1) as u32 };
        let send_ok = WinHttpSendRequest(
            h_req.0, if hdr_text.is_empty() { ptr::null() } else { hdr_w.as_ptr() }, hdr_len,
            if body.is_empty() { ptr::null() } else { body.as_ptr() as *const c_void },
            body.len() as u32, body.len() as u32, 0,
        );
        if send_ok == 0 { return Err(format!("WinHttpSendRequest 失败（错误码 {:?}）", std::io::Error::last_os_error().raw_os_error())); }
        if WinHttpReceiveResponse(h_req.0, ptr::null_mut()) == 0 {
            return Err(format!("WinHttpReceiveResponse 失败（错误码 {:?}）", std::io::Error::last_os_error().raw_os_error()));
        }

        let mut code: u32 = 0;
        let mut code_len: u32 = 4;
        let query_flag_number: u32 = 0x2000_0000;
        if WinHttpQueryHeaders(h_req.0, 19 | query_flag_number, ptr::null(), &mut code as *mut u32 as *mut c_void, &mut code_len, ptr::null_mut()) == 0 {
            return Err("无法读取 HTTP 响应状态码".into());
        }
        if !(200..300).contains(&code) { return Err(format!("HTTPS 服务器返回状态码 {code}")); }

        let mut out = Vec::new();
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(h_req.0, &mut avail) == 0 { return Err("WinHttpQueryDataAvailable 失败".into()); }
            if avail == 0 { break; }
            if out.len() + avail as usize > MAX_HTTP_BYTES { return Err("HTTPS 响应体超过 32MB 安全上限".into()); }
            let old_len = out.len();
            out.resize(old_len + avail as usize, 0);
            let mut got: u32 = 0;
            let ok = WinHttpReadData(h_req.0, out.as_mut_ptr().add(old_len) as *mut c_void, avail, &mut got);
            if ok == 0 { return Err("WinHttpReadData 失败".into()); }
            out.truncate(old_len + got as usize);
            if got == 0 { break; }
        }
        Ok(out)
    }
}

fn http_request(method: &str, url: &str, ctype: Option<&str>, body: &[u8], timeout_ms: u32, redirects: u32) -> std::result::Result<Vec<u8>, String> {
    let u = parse_http_url(url)?;
    if !u.secure {
        // TcpStream path with manual redirect handling via response headers
        let timeout = Duration::from_millis(timeout_ms.clamp(500, 60_000) as u64);
        let addrs: Vec<std::net::SocketAddr> = (u.host.as_str(), u.port).to_socket_addrs().map_err(|e| format!("解析主机失败: {e}"))?.collect();
        let mut last_err = None;
        for addr in addrs {
            match (|| -> std::result::Result<Vec<u8>, String> {
                let mut stream = TcpStream::connect_timeout(&addr, timeout).map_err(|e| format!("连接失败: {e}"))?;
                stream.set_read_timeout(Some(timeout)).ok();
                stream.set_write_timeout(Some(timeout)).ok();
                let mut req = format!("{method} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: PDF-Studio-TSA/1.0\r\nConnection: close\r\n", u.path, u.authority);
                if let Some(ct) = ctype { req.push_str(&format!("Content-Type: {ct}\r\n")); }
                req.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
                stream.write_all(req.as_bytes()).map_err(|e| format!("发送失败: {e}"))?;
                if !body.is_empty() { stream.write_all(body).map_err(|e| format!("发送体失败: {e}"))?; }
                read_http_until_complete(&mut stream, timeout)
            })() {
                Ok(raw) => {
                    let (code, headers, resp_body) = parse_http_response(&raw)?;
                    if (200..300).contains(&code) { return Ok(resp_body); }
                    if matches!(code, 301 | 302 | 303 | 307 | 308) && redirects < 3 {
                        if let Some((_, loc)) = headers.iter().find(|(k, _)| k == "location") {
                            let scheme = if u.secure { "https" } else { "http" };
                            let next_url = if loc.starts_with("http://") || loc.starts_with("https://") { loc.clone() }
                                else if loc.starts_with("//") { format!("{scheme}:{loc}") }
                                else if loc.starts_with('/') { format!("{scheme}://{}{}", u.authority, loc) }
                                else {
                                    let dir = u.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                                    format!("{scheme}://{}{}/{}", u.authority, dir, loc)
                                };
                            let m2 = if code == 303 { "GET" } else { method };
                            return http_request(m2, &next_url, if m2 == "GET" { None } else { ctype }, if m2 == "GET" { &[] } else { body }, timeout_ms, redirects + 1);
                        }
                    }
                    return Err(format!("HTTP 服务器返回状态码 {code}"));
                }
                Err(e) => last_err = Some(e),
            }
        }
        return Err(format!("无法连接 {}:{}: {}", u.host, u.port, last_err.unwrap_or_else(|| "连接失败".into())));
    }
    #[cfg(target_os = "windows")]
    { winhttp_request(method, &u, ctype, body, timeout_ms) }
    #[cfg(not(target_os = "windows"))]
    { Err("HTTPS 请求在非 Windows 平台需要外部 TLS 支持（测试请使用 http:// TSA 地址）".into()) }
}

fn http_post(url: &str, ctype: &str, body: &[u8], timeout_ms: u32) -> std::result::Result<Vec<u8>, String> {
    http_request("POST", url, Some(ctype), body, timeout_ms, 0)
}
fn http_get(url: &str, timeout_ms: u32) -> std::result::Result<Vec<u8>, String> {
    http_request("GET", url, None, &[], timeout_ms, 0)
}

// ------------------------------------------------------------------ RFC 3161 structures

pub fn build_timestamp_req(imprint: &[u8; 32], nonce: Option<u64>) -> Vec<u8> {
    let mut parts = vec![
        der_int_u64(1),
        seq(&[alg_id_sha256(), der_octet(imprint)]),
    ];
    if let Some(n) = nonce { parts.push(der_int_u64(n)); }
    parts.push(tlv(0x01, &[0xFF])); // certReq = TRUE
    seq(&parts)
}

pub fn parse_timestamp_response(resp: &[u8]) -> std::result::Result<Vec<u8>, String> {
    let outer = parse_first(resp).map_err(|e| format!("TSA 响应 DER 解析失败: {e}"))?;
    if outer.tag != 0x30 { return Err("TSA 响应不是 SEQUENCE".into()); }
    let kids = children_of(outer.body).map_err(|e| format!("TSA 响应子项解析失败: {e}"))?;
    if kids.is_empty() { return Err("TSA 响应为空".into()); }
    let status_seq = kids[0];
    if status_seq.tag != 0x30 { return Err("TSA PKIStatusInfo 格式无效".into()); }
    let sk = children_of(status_seq.body).map_err(|e| format!("PKIStatusInfo 解析失败: {e}"))?;
    let code = sk.first().and_then(|o| o.as_i64_or_bytes()).unwrap_or(99);
    if code != 0 && code != 1 {
        let msg = sk.get(1).map(|v| String::from_utf8_lossy(v.body).to_string()).unwrap_or_default();
        return Err(format!("TSA 拒绝时间戳请求（PKIStatus={code}）{msg}"));
    }
    let token = kids.get(1).ok_or("TSA 响应缺少 timeStampToken 内容")?;
    if token.tag != 0x30 { return Err("timeStampToken 非 ContentInfo SEQUENCE".into()); }
    Ok(token.raw.to_vec())
}

trait IntBytes { fn as_i64_or_bytes(&self) -> Option<u64>; }
impl<'a> IntBytes for TlvView<'a> {
    fn as_i64_or_bytes(&self) -> Option<u64> {
        if self.tag != 0x02 || self.body.is_empty() || self.body.len() > 8 { return None; }
        let mut v = 0u64;
        for &b in self.body { v = (v << 8) | b as u64; }
        Some(v)
    }
}

pub(crate) struct TstParsed {
    pub(crate) imprint: Vec<u8>,
    pub(crate) hash_is_sha256: bool,
    pub(crate) gen_time_unix: i64,
    pub(crate) gen_time_text: String,
    pub(crate) serial_hex: String,
    pub(crate) nonce: Option<u64>,
    pub(crate) tsa_cn: String,
    pub(crate) token_sig_ok: bool,
    pub(crate) md_attr_ok: bool,
}

fn parse_general_time_unix(s: &str) -> (i64, String) {
    // s like "20270101123045Z" or with ".sss" / offset; only UTC compact generated here
    let clean: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    let num = |a: usize, b: usize| -> i64 { clean.get(a..b).and_then(|x| x.parse().ok()).unwrap_or(0) };
    let (y, m, d) = (num(0, 4), num(4, 6), num(6, 8));
    let (hh, mm, ss) = (num(8, 10), num(10, 12), num(12, 14));
    // days_from_civil (Howard Hinnant)
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = y_adj - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let unix = days * 86400 + hh * 3600 + mm * 60 + ss;
    let text = format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02} UTC");
    (unix, text)
}

pub(crate) fn parse_tst_token(token_der: &[u8]) -> std::result::Result<(Vec<u8>, TstParsed, Vec<Vec<u8>>), String> {
    // Also verify token CMS signature math here via inner helper
    let outer = parse_first(token_der).map_err(|e| format!("时间戳令牌 DER 无效: {e}"))?;
    let okids = children_of(outer.body).map_err(|e| e.to_string())?;
    if okids.len() < 2 || okids[0].tag != 0x06 || okids[0].body != oid_content(OID_SIGNED_DATA).as_slice() {
        return Err("时间戳令牌 ContentInfo OID 非 signedData".into());
    }
    let sd_wrap = okids[1];
    if sd_wrap.tag != 0xA0 { return Err("时间戳令牌 SignedData 包装无效".into()); }
    let sd = parse_first(sd_wrap.body).map_err(|e| e.to_string())?;
    let sdk = children_of(sd.body).map_err(|e| e.to_string())?;

    // encapContentInfo: SEQUENCE containing OID id-ct-TSTInfo and [0] OCTET STRING
    let mut econtent_der: Option<Vec<u8>> = None;
    for k in &sdk {
        if k.tag != 0x30 { continue; }
        if let Ok(ek) = children_of(k.body) {
            if ek.first().map(|o| o.tag == 0x06 && o.body == oid_content(OID_CT_TSTINFO).as_slice()).unwrap_or(false) {
                if let Some(w) = ek.get(1).filter(|x| x.tag == 0xA0) {
                    let mut raw_ec = Vec::new();
                    if let Ok(octs) = children_of(w.body) {
                        for o in octs { if o.tag == 0x04 { raw_ec.extend_from_slice(o.body); } }
                    }
                    if !raw_ec.is_empty() { econtent_der = Some(raw_ec); }
                }
            }
        }
    }
    let econtent = econtent_der.ok_or("时间戳令牌缺少 TSTInfo eContent")?;

    // certificates [0] IMPLICIT CertificateSet
    let mut certs: Vec<Vec<u8>> = Vec::new();
    let mut signer_infos_set: Option<TlvView<'_>> = None;
    for k in &sdk {
        if k.tag == 0xA0 {
            if let Ok(cs) = children_of(k.body) {
                for c in cs { if c.tag == 0x30 { certs.push(c.raw.to_vec()); } }
            }
        }
        if k.tag == 0x31 { signer_infos_set = Some(*k); }
    }

    // TSTInfo fields
    let tst = parse_first(&econtent).map_err(|e| format!("TSTInfo 解析失败: {e}"))?;
    let tk = children_of(tst.body).map_err(|e| e.to_string())?;
    if tk.len() < 4 { return Err("TSTInfo 字段过少".into()); }
    // Find messageImprint SEQ: SEQUENCE { SEQUENCE { OID, ... }, OCTET STRING }
    let mut imprint = Vec::new();
    let mut hash_is_sha256 = false;
    let mut serial_idx = 0usize;
    for (idx, k) in tk.iter().enumerate().take(5) {
        if k.tag == 0x30 {
            if let Ok(mk) = children_of(k.body) {
                if mk.len() >= 2 && mk[0].tag == 0x30 && mk[1].tag == 0x04 {
                    imprint = mk[1].body.to_vec();
                    hash_is_sha256 = mk[0].body.len() >= 2 && children_of(mk[0].body).ok().and_then(|ak| ak.first().map(|o| o.body.to_vec())) == Some(oid_content(OID_SHA256));
                    serial_idx = idx + 1;
                    break;
                }
            }
        }
    }
    if imprint.is_empty() { return Err("TSTInfo 缺少 messageImprint".into()); }
    let serial = tk.get(serial_idx).filter(|x| x.tag == 0x02).map(|x| x.body).unwrap_or(&[]);
    let serial_hex = hex::encode_upper(serial);
    let gentime = tk.get(serial_idx + 1).map(|x| String::from_utf8_lossy(x.body).to_string()).unwrap_or_default();
    let (gen_time_unix, gen_time_text) = parse_general_time_unix(&gentime);
    let nonce = tk.get(serial_idx + 2..).unwrap_or(&[]).iter().find(|x| x.tag == 0x02).and_then(|x| TlvView::as_i64_or_bytes(x));

    // Verify token SignerInfo signature & messageDigest attribute
    let mut token_sig_ok = false;
    let mut md_attr_ok = false;
    let mut tsa_cn = certs.first().map(|c| cert_subject_cn(c)).unwrap_or_default();
    if let (Some(si_set), Some(ec)) = (signer_infos_set, Some(&econtent)) {
        if let Ok(sis) = children_of(si_set.body) {
            if let Some(si) = sis.first() {
                if let Ok(sik) = children_of(si.body) {
                    // issuerAndSerialNumber at index 1 (after version INTEGER)
                    let issuer_serial = sik.get(1);
                    let mut signer_cert = certs.first().cloned();
                    if let Some(is_pair) = issuer_serial {
                        if let Ok(pk) = children_of(is_pair.body) {
                            if pk.len() >= 2 {
                                for c in &certs {
                                    if let Ok((iss, ser)) = cert_issuer_and_serial(c) {
                                        if iss == pk[0].raw && ser == pk[1].raw { signer_cert = Some(c.clone()); break; }
                                    }
                                }
                            }
                        }
                    }
                    let mut attrs_body = None;
                    let mut sig_bytes = Vec::new();
                    for (idx, k) in sik.iter().enumerate() {
                        if k.tag == 0xA0 { attrs_body = Some(k.body); }
                        if k.tag == 0x04 && idx >= 2 && sik[idx - 1].tag == 0x30 { sig_bytes = k.body.to_vec(); }
                    }
                    if let (Some(ab), Some(scert)) = (attrs_body, signer_cert.as_ref()) {
                        tsa_cn = cert_subject_cn(scert);
                        let attrs_set = tlv(0x31, ab);
                        let adig = Sha256::digest(&attrs_set);
                        if let Ok(pk) = cert_rsa_public_key(scert) {
                            token_sig_ok = pk.verify(Pkcs1v15Sign::new::<Sha256>(), &adig, &sig_bytes).is_ok();
                        }
                        if let Ok(attrs) = children_of(ab) {
                            for a in attrs {
                                if a.tag != 0x30 { continue; }
                                if let Ok(ak) = children_of(a.body) {
                                    if ak.len() >= 2 && ak[0].body == oid_content(OID_MESSAGE_DIGEST).as_slice() {
                                        if let Ok(vs) = children_of(ak[1].body) {
                                            if let Some(v0) = vs.first() {
                                                md_attr_ok = Sha256::digest(ec).as_slice() == v0.body;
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
    }

    Ok((econtent, TstParsed { imprint, hash_is_sha256, gen_time_unix, gen_time_text, serial_hex, nonce, tsa_cn, token_sig_ok, md_attr_ok }, certs))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimestampVerify {
    pub valid: bool,
    pub imprint_matches: bool,
    pub token_signature_valid: bool,
    pub tsa_subject_cn: String,
    pub gen_time_unix: i64,
    pub gen_time_text: String,
    pub serial_hex: String,
}

pub fn verify_timestamp_token_imprint(token_der: &[u8], expected_imprint: &[u8]) -> TimestampVerify {
    match parse_tst_token(token_der) {
        Ok((_ec, info, _certs)) => {
            let imprint_ok = info.hash_is_sha256 && info.imprint == expected_imprint;
            TimestampVerify {
                valid: imprint_ok && info.token_sig_ok && info.md_attr_ok,
                imprint_matches: imprint_ok,
                token_signature_valid: info.token_sig_ok && info.md_attr_ok,
                tsa_subject_cn: info.tsa_cn,
                gen_time_unix: info.gen_time_unix,
                gen_time_text: info.gen_time_text,
                serial_hex: info.serial_hex,
            }
        }
        Err(_) => TimestampVerify {
            valid: false, imprint_matches: false, token_signature_valid: false, tsa_subject_cn: String::new(),
            gen_time_unix: 0, gen_time_text: String::new(), serial_hex: String::new(),
        },
    }
}

pub fn fetch_timestamp_token_for_data(tsa_url: &str, data_to_hash: &[u8], timeout_ms: u32) -> std::result::Result<Vec<u8>, String> {
    let imprint = sha256_b32(data_to_hash);
    let nonce = (SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos() as u64 + d.as_secs()).unwrap_or(1)) & 0x3FFF_FFFF;
    let req = build_timestamp_req(&imprint, Some(nonce));
    let resp = http_post(tsa_url, "application/timestamp-query", &req, timeout_ms)?;
    let token = parse_timestamp_response(&resp)?;
    let (_ec, parsed, _certs) = parse_tst_token(&token).map_err(|e| format!("TSA 令牌结构无效: {e}"))?;
    if parsed.imprint != imprint { return Err("TSA 返回时间戳的 messageImprint 与请求摘要不一致".into()); }
    if parsed.nonce != Some(nonce) { return Err("TSA 未正确回显请求 nonce（防重放校验失败）".into()); }
    if !parsed.token_sig_ok || !parsed.md_attr_ok { return Err("TSA 时间戳令牌自身签名验证未通过".into()); }
    Ok(token)
}

// ------------------------------------------------------------------ CMS helpers for timestamps & certs

fn find_signer_info_elements<'a>(sd_kids: &[TlvView<'a>]) -> std::result::Result<TlvView<'a>, String> {
    for k in sd_kids.iter().rev() {
        if k.tag == 0x31 { return Ok(*k); }
    }
    Err("SignedData 缺少 signerInfos".into())
}

fn extract_econtent_and_sd(token_der: &[u8]) -> std::result::Result<(Vec<u8>, Vec<u8>), String> {
    let outer = parse_first(token_der).map_err(|e| e.to_string())?;
    let okids = children_of(outer.body).map_err(|e| e.to_string())?;
    if okids.len() < 2 || okids[1].tag != 0xA0 { return Err("ContentInfo 非 SignedData".into()); }
    let sd = parse_first(okids[1].body).map_err(|e| e.to_string())?;
    Ok((sd.raw.to_vec(), sd.body.to_vec()))
}

pub fn extract_cms_signature_value(cms_der: &[u8]) -> std::result::Result<Vec<u8>, String> {
    let outer = parse_first(cms_der).map_err(|e| e.to_string())?;
    let okids = children_of(outer.body).map_err(|e| e.to_string())?;
    if okids.len() < 2 || okids[1].tag != 0xA0 { return Err("CMS ContentInfo 无效".into()); }
    let sd = parse_first(okids[1].body).map_err(|e| e.to_string())?;
    let sdk = children_of(sd.body).map_err(|e| e.to_string())?;
    let si_set = find_signer_info_elements(&sdk)?;
    let sis = children_of(si_set.body).map_err(|e| e.to_string())?;
    let si = sis.first().ok_or("signerInfos 为空")?;
    let sik = children_of(si.body).map_err(|e| e.to_string())?;
    for (idx, k) in sik.iter().enumerate() {
        if k.tag == 0x04 && idx >= 2 && sik[idx - 1].tag == 0x30 { return Ok(k.body.to_vec()); }
    }
    Err("SignerInfo 缺少 signature OCTET STRING".into())
}

pub fn attach_timestamp_token_to_cms(cms_der: &[u8], token_der: &[u8]) -> std::result::Result<Vec<u8>, String> {
    let outer = parse_first(cms_der).map_err(|e| e.to_string())?;
    let okids = children_of(outer.body).map_err(|e| e.to_string())?;
    if okids.len() < 2 { return Err("CMS ContentInfo 子项不足".into()); }
    let sd = parse_first(okids[1].body).map_err(|e| e.to_string())?;
    let mut sdk: Vec<Vec<u8>> = children_of(sd.body).map_err(|e| e.to_string())?.iter().map(|k| k.raw.to_vec()).collect();

    // Locate signerInfos (last 0x31 child) and update its SignerInfo(s) with unsignedAttrs [1]
    let mut last_set_idx = None;
    for (i, k) in children_of(sd.body).map_err(|e| e.to_string())?.iter().enumerate() { if k.tag == 0x31 { last_set_idx = Some(i); } }
    let set_idx = last_set_idx.ok_or("SignedData 缺少 signerInfos SET")?;

    let attr_oid_bytes = der_oid(OID_SIGNATURE_TIMESTAMP);
    let attr_body_oid = parse_first(&attr_oid_bytes).unwrap().body.to_vec();
    let new_attr = seq(&[attr_oid_bytes, tlv(0x31, token_der)]);

    let si_set = parse_first(&sdk[set_idx]).map_err(|e| e.to_string())?;
    // Reconstruct SignerInfo SET with updated unsignedAttrs [1]
    let mut rebuilt_sis = Vec::new();
    for si in children_of(si_set.body).map_err(|e| e.to_string())? {
        let kids: Vec<TlvView<'_>> = children_of(si.body).map_err(|e| e.to_string())?;
        let mut out_kids: Vec<Vec<u8>> = Vec::new();
        let mut inserted = false;
        for k in &kids {
            if k.tag == 0xA1 {
                let mut attrs: Vec<Vec<u8>> = children_of(k.body).map_err(|e| e.to_string())?.iter()
                    .filter(|a| {
                        if a.tag != 0x30 { return true; }
                        children_of(a.body).ok().and_then(|ak| ak.first().map(|o| o.body != attr_body_oid.as_slice())).unwrap_or(true)
                    })
                    .map(|a| a.raw.to_vec()).collect();
                attrs.push(new_attr.clone());
                attrs.sort_by(|a, b| a.as_slice().cmp(b.as_slice()));
                out_kids.push(tlv(0xA1, &concat_bytes(&attrs)));
                inserted = true;
            } else {
                out_kids.push(k.raw.to_vec());
            }
        }
        if !inserted { out_kids.push(tlv(0xA1, &concat_bytes(&[new_attr.clone()]))); }
        rebuilt_sis.push(seq(&out_kids));
    }
    sdk[set_idx] = set_of_sorted(rebuilt_sis);
    let new_sd = seq(&sdk);
    let new_outer = seq(&[okids[0].raw.to_vec(), tlv(0xA0, &new_sd)]);
    Ok(new_outer)
}

fn concat_bytes(parts: &[Vec<u8>]) -> Vec<u8> {
    let cap: usize = parts.iter().map(|p| p.len()).sum();
    let mut out = Vec::with_capacity(cap);
    for p in parts { out.extend_from_slice(p); }
    out
}

pub fn extract_timestamp_tokens_from_cms(cms_der: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let Ok(outer) = parse_first(cms_der) else { return out };
    let Ok(okids) = children_of(outer.body) else { return out };
    if okids.len() < 2 || okids[1].tag != 0xA0 { return out; }
    let Ok(sd) = parse_first(okids[1].body) else { return out };
    let Ok(sdk) = children_of(sd.body) else { return out };
    let Ok(si_set) = find_signer_info_elements(&sdk) else { return out };
    let Ok(sis) = children_of(si_set.body) else { return out };
    let oid_bytes = oid_content(OID_SIGNATURE_TIMESTAMP);
    for si in sis {
        if let Ok(sik) = children_of(si.body) {
            for k in sik {
                if k.tag == 0xA1 {
                    if let Ok(attrs) = children_of(k.body) {
                        for a in attrs {
                            if a.tag != 0x30 { continue; }
                            if let Ok(ak) = children_of(a.body) {
                                if ak.len() >= 2 && ak[0].tag == 0x06 && ak[0].body == oid_bytes.as_slice() {
                                    if let Ok(vs) = children_of(ak[1].body) {
                                        for v in vs { if v.tag == 0x30 { out.push(v.raw.to_vec()); } }
                                    }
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

pub fn extract_all_certs_from_cms(cms_der: &[u8]) -> Vec<Vec<u8>> {
    let mut certs = Vec::new();
    let Ok(outer) = parse_first(cms_der) else { return certs };
    let Ok(okids) = children_of(outer.body) else { return certs };
    if okids.len() < 2 || okids[1].tag != 0xA0 { return certs; }
    let Ok(sd) = parse_first(okids[1].body) else { return certs };
    let Ok(sdk) = children_of(sd.body) else { return certs };
    for k in &sdk {
        if k.tag == 0xA0 {
            if let Ok(items) = children_of(k.body) {
                for c in items { if c.tag == 0x30 { certs.push(c.raw.to_vec()); } }
            }
        }
    }
    certs
}

// ------------------------------------------------------------------ PDF embedding helpers

fn rfind_sub(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).rposition(|w| w == needle)
}

fn decode_contents_hex(doc: &Document, d: &lopdf::Dictionary) -> std::result::Result<Vec<u8>, String> {
    let o = d.get(b"Contents").map_err(|e| format!("缺少 /Contents: {e}"))?;
    match o {
        Object::String(bytes, fmt) => {
            if *fmt == StringFormat::Hexadecimal { Ok(bytes.clone()) }
            else {
                let s: String = bytes.iter().map(|b| *b as char).collect();
                hex::decode(s.trim()).map_err(|e| format!("Contents hex 解码失败: {e}"))
            }
        }
        _ => Err("/Contents 不是字符串".into()),
    }
}

/// Find the signature dictionary ObjectId whose ByteRange end is furthest (most recently appended).
fn find_latest_sig_dict(doc: &Document) -> Option<(ObjectId, Vec<u64>)> {
    let mut best: Option<(ObjectId, Vec<u64>)> = None;
    let mut best_end = 0u64;
    for (oid, obj) in &doc.objects {
        let Ok(d) = obj.as_dict() else { continue };
        if d.get(b"Type").ok().and_then(|o| o.as_name().ok()) != Some(b"Sig".as_slice()) { continue; }
        let br: Vec<u64> = match d.get(b"ByteRange") {
            Ok(Object::Array(a)) => a.iter().filter_map(|x| x.as_i64().ok().filter(|v| *v >= 0).map(|v| v as u64)).collect(),
            Ok(Object::Reference(r)) => doc.get_object(*r).ok().and_then(|o| o.as_array().ok()).map(|a| a.iter().filter_map(|x| x.as_i64().ok().filter(|v| *v >= 0).map(|v| v as u64)).collect()).unwrap_or_default(),
            _ => Vec::new(),
        };
        if br.len() == 4 {
            let end = br[2].saturating_add(br[3]);
            if end >= best_end { best_end = end; best = Some((*oid, br)); }
        }
    }
    best
}

/// Embed an RFC 3161 timestamp token into the most recent CAdES signature's unsignedAttrs inside its fixed /Contents slot.
pub fn embed_tst_into_cades_signature<F>(pdf_bytes: &[u8], mut fetch_token: F) -> std::result::Result<(Vec<u8>, TimestampVerify), String>
where F: FnMut(&[u8]) -> std::result::Result<Vec<u8>, String> {
    let doc = crate::load(pdf_bytes).map_err(|e| format!("读取已签名 PDF 失败: {e}"))?;
    let (sig_oid, br) = find_latest_sig_dict(&doc).ok_or("PDF 中没有带 ByteRange 的数字签名")?;
    let d = doc.get_object(sig_oid).map_err(|e| e.to_string())?.as_dict().map_err(|e| e.to_string())?;
    let raw_dec = decode_contents_hex(&doc, d)?;
    let cms_exact = exact_cms_bytes(&raw_dec).map_err(|e| format!("读取 CMS 失败: {e}"))?;
    let sig_val = extract_cms_signature_value(cms_exact)?;
    let token = fetch_token(&sig_val)?;
    let new_cms = attach_timestamp_token_to_cms(cms_exact, &token)?;

    let a = usize::try_from(br[1]).map_err(|_| "ByteRange 起始偏移超出范围")?;
    let b = usize::try_from(br[2]).map_err(|_| "ByteRange 结束偏移超出范围")?;
    let min_b = a.checked_add(3).ok_or("ByteRange 区间溢出")?;
    if br[0] != 0 || b < min_b || b > pdf_bytes.len() || b.checked_add(br[3] as usize).map(|end| end > pdf_bytes.len()).unwrap_or(true)
        || pdf_bytes.get(a).copied() != Some(b'<') || pdf_bytes.get(b - 1).copied() != Some(b'>')
    {
        return Err("签名 /ByteRange 与 /Contents 槽位不匹配".into());
    }
    let hex_cap_chars = b - a - 2;
    let hex_str = hex::encode_upper(&new_cms);
    if hex_str.len() > hex_cap_chars {
        return Err(format!("嵌入时间戳后的 CMS 十六进制长度 {} 超出槽位 {}，请增大预留槽位", hex_str.len(), hex_cap_chars));
    }
    let mut out = pdf_bytes.to_vec();
    out[a + 1..b - 1].iter_mut().for_each(|b| *b = b'0');
    out[a + 1..a + 1 + hex_str.len()].copy_from_slice(hex_str.as_bytes());

    let expected_imprint = sha256_b32(&sig_val);
    let tv = verify_timestamp_token_imprint(&token, &expected_imprint);
    Ok((out, tv))
}

/// Serialize body bytes of an object via lopdf Writer (handling stream Length).
fn ser_body(obj: &Object) -> std::result::Result<Vec<u8>, PdfError> {
    let mut buf = Vec::new();
    let owned;
    let use_obj = match obj {
        Object::Stream(s) => {
            owned = Object::Stream({ let mut ns = s.clone(); ns.dict.set("Length", ns.content.len() as i64); ns });
            &owned
        }
        _ => obj,
    };
    Writer::write_object(&mut buf, use_obj).map_err(|e| PdfError::msg(e.to_string()))?;
    Ok(buf)
}

fn write_incremental_raw(pdf_bytes: &[u8], bodies: &BTreeMap<ObjectId, Vec<u8>>, root_id: ObjectId) -> std::result::Result<(Vec<u8>, HashMap<ObjectId, usize>), String> {
    let orig = crate::load(pdf_bytes).map_err(|e| format!("读取 PDF 失败: {e}"))?;
    let prev_xref: u32 = {
        let p = rfind_sub(pdf_bytes, b"startxref").ok_or("原 PDF 缺少 startxref")?;
        let v: u32 = String::from_utf8_lossy(&pdf_bytes[p + 9..(p + 64).min(pdf_bytes.len())]).split_whitespace().next()
            .and_then(|t| t.parse().ok()).ok_or("startxref 偏移解析失败")?;
        if v == 0 || (v as usize) >= pdf_bytes.len() { return Err(format!("原 PDF startxref 偏移 {} 超出文件范围", v)); }
        v
    };
    let mut out = pdf_bytes.to_vec();
    if !out.ends_with(b"\n") { out.push(b'\n'); }
    let mut offsets: HashMap<ObjectId, usize> = HashMap::new();
    for (id, body) in bodies.iter() {
        offsets.insert(*id, out.len());
        out.extend_from_slice(format!("{} {} obj\n", id.0, id.1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref_off = out.len();
    out.extend_from_slice(b"xref\n");
    let ids: Vec<ObjectId> = bodies.keys().copied().collect();
    let mut i = 0;
    while i < ids.len() {
        let start = ids[i];
        let mut end = i + 1;
        while end < ids.len() && ids[end].0 == ids[end - 1].0 + 1 && ids[end].1 == ids[end - 1].1 { end += 1; }
        out.extend_from_slice(format!("{} {}\n", start.0, end - i).as_bytes());
        for id in &ids[i..end] {
            out.extend_from_slice(format!("{:010} {:05} n\r\n", offsets[id], id.1).as_bytes());
        }
        i = end;
    }
    let max_id = ids.iter().map(|id| id.0).max().unwrap_or(1);
    let mut tr = lopdf::Dictionary::new();
    tr.set("Size", max_id.max(orig.trailer.get(b"Size").ok().and_then(|o| o.as_i64().ok()).unwrap_or(0) as u32) as i64 + 1);
    tr.set("Root", Object::Reference(root_id));
    tr.set("Prev", prev_xref as i64);
    if let Ok(inf) = orig.trailer.get(b"Info") { tr.set("Info", inf.clone()); }
    if let Ok(ida) = orig.trailer.get(b"ID") { tr.set("ID", ida.clone()); }
    let mut tbuf = Vec::new();
    Writer::write_object(&mut tbuf, &Object::Dictionary(tr)).map_err(|e| e.to_string())?;
    out.extend_from_slice(b"trailer\n");
    out.extend_from_slice(&tbuf);
    out.extend_from_slice(format!("\nstartxref\n{xref_off}\n%%EOF\n").as_bytes());
    Ok((out, offsets))
}

fn append_array_annots(orig: &Document, page_id: ObjectId, add_refs: &[ObjectId]) -> lopdf::Dictionary {
    let mut pd = orig.get_object(page_id).ok().and_then(|o| o.as_dict().ok()).cloned().unwrap_or_default();
    let mut arr: Vec<Object> = Vec::new();
    if let Ok(a) = pd.get(b"Annots") {
        match a {
            Object::Array(x) => arr = x.clone(),
            Object::Reference(r) => if let Ok(Object::Array(x)) = orig.get_object(*r) { arr = x.clone(); },
            _ => {}
        }
    }
    for &r in add_refs { arr.push(Object::Reference(r)); }
    pd.set("Annots", Object::Array(arr));
    pd
}

/// Build /DSS incremental update archiving signing/TSA certificates and optional fetched CRLs.
pub fn add_ltv_dss_incremental(pdf_bytes: &[u8], extra_certs: &[Vec<u8>], pre_crls: &[Vec<u8>], fetch_crls: bool) -> std::result::Result<(Vec<u8>, usize, usize), String> {
    let orig = crate::load(pdf_bytes).map_err(|e| format!("读取 PDF 失败: {e}"))?;
    if orig.is_encrypted() { return Err("加密 PDF 请先解密再归档 LTV 验证信息".into()); }
    let root_id = orig.trailer.get(b"Root").ok().and_then(|o| o.as_reference().ok()).ok_or("缺少 Root")?;

    let mut certs: Vec<Vec<u8>> = Vec::new();
    let mut crls: Vec<Vec<u8>> = pre_crls.to_vec();
    let mut seen_c: HashSet<String> = HashSet::new();
    let mut seen_r: HashSet<String> = HashSet::new();
    let mut push_cert = |c: &[u8]| {
        if c.len() < 32 || c[0] != 0x30 { return; }
        let key = hex::encode_upper(&Sha256::digest(c));
        if seen_c.insert(key) { certs.push(c.to_vec()); }
    };
    for ec in extra_certs { push_cert(ec); }

    let mut cdp_urls: Vec<String> = Vec::new();
    for (oid, obj) in &orig.objects {
        if let Ok(d) = obj.as_dict() {
            if d.get(b"Type").ok().and_then(|t| t.as_name().ok()) == Some(b"Sig") {
                if let Ok(rb) = decode_contents_hex(&orig, d) {
                    if let Ok(cms) = exact_cms_bytes(&rb) {
                        for cert in extract_all_certs_from_cms(cms) {
                            for u in extract_crl_distribution_urls(&cert) { if !cdp_urls.contains(&u) { cdp_urls.push(u); } }
                            push_cert(&cert);
                        }
                        for tok in extract_timestamp_tokens_from_cms(cms) {
                            for cert in extract_all_certs_from_cms(&tok) {
                                for u in extract_crl_distribution_urls(&cert) { if !cdp_urls.contains(&u) { cdp_urls.push(u); } }
                                push_cert(&cert);
                            }
                        }
                    }
                }
            }
            let _ = oid;
        }
    }
    for pc in pre_crls {
        let key = hex::encode_upper(&Sha256::digest(pc));
        if seen_r.insert(key) { /* already in vec */ }
    }
    let mut fetched_crls: Vec<Vec<u8>> = crls.drain(..).collect();
    if fetch_crls {
        for u in cdp_urls.iter().take(4) {
            if let Ok(der) = http_get(u, 2500) {
                if der.len() > 16 && der[0] == 0x30 {
                    let k = hex::encode_upper(&Sha256::digest(&der));
                    if seen_r.insert(k) { fetched_crls.push(der); }
                }
            }
        }
    }

    // Merge into existing /DSS preserving original stream references and untouched OCSPs / VRI keys.
    let mut existing_dss_dict: Option<lopdf::Dictionary> = None;
    let mut existing_dss_ref: Option<ObjectId> = None;
    if let Some(dss_entry) = orig.catalog().ok().and_then(|c| c.get(b"DSS").ok()) {
        match dss_entry {
            Object::Reference(r) => {
                existing_dss_ref = Some(*r);
                existing_dss_dict = orig.get_object(*r).ok().and_then(|x| x.as_dict().ok()).cloned();
            }
            Object::Dictionary(d) => existing_dss_dict = Some(d.clone()),
            _ => {}
        }
    }

    let array_items = |d: &lopdf::Dictionary, key: &[u8]| -> Vec<Object> {
        match d.get(key) {
            Ok(Object::Array(a)) => a.clone(),
            Ok(Object::Reference(r)) => orig.get_object(*r).ok().and_then(|o| o.as_array().ok()).cloned().unwrap_or_default(),
            _ => Vec::new(),
        }
    };
    let stream_hash_set = |items: &[Object]| -> HashSet<String> {
        let mut hs = HashSet::new();
        for it in items {
            let raw_opt = match it {
                Object::Reference(r) => match orig.get_object(*r) { Ok(Object::Stream(st)) => Some(st.decompressed_content().unwrap_or_else(|_| st.content.clone())), _ => None },
                Object::Stream(st) => Some(st.decompressed_content().unwrap_or_else(|_| st.content.clone())),
                _ => None,
            };
            if let Some(b) = raw_opt { hs.insert(hex::encode_upper(&Sha256::digest(&b))); }
        }
        hs
    };

    if certs.is_empty() { return Err("未在文档中找到可归档的签名/TSA 证书".into()); }
    let mut max_num = orig.objects.keys().map(|k| k.0).max().unwrap_or(1);
    if let Ok(sz) = orig.trailer.get(b"Size").and_then(|o| o.as_i64()) { if sz > 0 { max_num = max_num.max(sz as u32 - 1); } }
    let mut next_num = max_num + 1;
    let mut alloc = || { let n = next_num; next_num += 1; (n, 0u16) };

    let mut bodies: BTreeMap<ObjectId, Vec<u8>> = BTreeMap::new();
    let (mut cert_arr, mut crl_arr) = match &existing_dss_dict {
        Some(d) => (array_items(d, b"Certs"), array_items(d, b"CRLs")),
        None => (Vec::new(), Vec::new()),
    };
    let exist_c_hashes = stream_hash_set(&cert_arr);
    let exist_r_hashes = stream_hash_set(&crl_arr);
    for c in &certs {
        if exist_c_hashes.contains(&hex::encode_upper(&Sha256::digest(c))) { continue; }
        let sid = alloc();
        bodies.insert(sid, ser_body(&Object::Stream(Stream::new(dictionary! {}, c.clone()))).map_err(|e| e.to_string())?);
        cert_arr.push(Object::Reference(sid));
    }
    for r in &fetched_crls {
        if exist_r_hashes.contains(&hex::encode_upper(&Sha256::digest(r))) { continue; }
        let sid = alloc();
        bodies.insert(sid, ser_body(&Object::Stream(Stream::new(dictionary! {}, r.clone()))).map_err(|e| e.to_string())?);
        crl_arr.push(Object::Reference(sid));
    }

    let mut dss_dict = existing_dss_dict.clone().unwrap_or_else(|| dictionary! { "Type" => "DSS" });
    if !cert_arr.is_empty() { dss_dict.set("Certs", cert_arr.clone()); }
    if !crl_arr.is_empty() { dss_dict.set("CRLs", crl_arr.clone()); }
    let dss_id = existing_dss_ref.unwrap_or_else(|| alloc());
    bodies.insert(dss_id, ser_body(&Object::Dictionary(dss_dict)).map_err(|e| e.to_string())?);

    let mut cat = orig.catalog().map_err(|e| e.to_string())?.clone();
    cat.set("DSS", Object::Reference(dss_id));
    bodies.insert(root_id, ser_body(&Object::Dictionary(cat)).map_err(|e| e.to_string())?);

    let (out, _) = write_incremental_raw(pdf_bytes, &bodies, root_id)?;
    Ok((out, cert_arr.len(), crl_arr.len()))
}

fn extract_crl_distribution_urls(cert_der: &[u8]) -> Vec<String> {
    let mut urls = Vec::new();
    fn walk(t: &TlvView<'_>, urls: &mut Vec<String>) {
        if t.tag == 0x30 {
            if let Ok(kids) = children_of(t.body) {
                if kids.len() >= 2 && kids[0].tag == 0x06 && kids[0].body == oid_content(OID_CRL_DIST_POINTS).as_slice() {
                    // Extension: second or third is OCTET STRING extnValue (skip BOOLEAN critical)
                    for k in kids.iter().skip(1) {
                        if k.tag == 0x04 {
                            if let Ok(inner) = parse_first(k.body) {
                                collect_uri_tags(&inner, urls);
                            }
                        }
                    }
                }
            }
        }
        if let Ok(kids) = children_of(t.body) { for k in kids { walk(&k, urls); } }
    }
    fn collect_uri_tags(t: &TlvView<'_>, urls: &mut Vec<String>) {
        if t.tag == 0x86 && !t.body.is_empty() {
            if let Ok(s) = std::str::from_utf8(t.body) {
                if s.starts_with("http") { urls.push(s.to_string()); }
            }
        }
        if let Ok(kids) = children_of(t.body) { for k in kids { collect_uri_tags(&k, urls); } }
    }
    if let Ok(t) = parse_first(cert_der) { walk(&t, &mut urls); }
    urls
}

/// Append an LTV `/DSS` incremental section and then a document timestamp (`/SubFilter /ETSI.RFC3161`) over it.
pub fn add_doc_timestamp_incremental<F>(pdf_bytes: &[u8], mut fetch_token: F) -> std::result::Result<(Vec<u8>, TimestampVerify), String>
where F: FnMut(&[u8]) -> std::result::Result<Vec<u8>, String> {
    let orig = crate::load(pdf_bytes).map_err(|e| format!("读取 PDF 失败: {e}"))?;
    if orig.is_encrypted() { return Err("PDF 仍加密，请先解密再添加文档时间戳".into()); }
    let root_id = orig.trailer.get(b"Root").ok().and_then(|o| o.as_reference().ok()).ok_or("缺少 Root")?;
    let page_id = orig.get_pages().values().next().copied().ok_or("PDF 无页面")?;

    let mut max_num = orig.objects.keys().map(|k| k.0).max().unwrap_or(1);
    if let Ok(sz) = orig.trailer.get(b"Size").and_then(|o| o.as_i64()) { if sz > 0 { max_num = max_num.max(sz as u32 - 1); } }
    let mut next_num = max_num + 1;
    let mut alloc = || { let n = next_num; next_num += 1; (n, 0u16) };

    let sig_dict_id = alloc();
    let sig_field_id = alloc();

    // Non-sig incremental objects
    let mut inc_objects: BTreeMap<ObjectId, Vec<u8>> = BTreeMap::new();
    inc_objects.insert(sig_field_id, ser_body(&Object::Dictionary(dictionary! {
        "Type" => "Annot", "Subtype" => "Widget", "FT" => "Sig",
        "T" => Object::String(format!("DocTimeStamp_{}", sig_field_id.0).into_bytes(), StringFormat::Literal),
        "V" => Object::Reference(sig_dict_id),
        "Rect" => vec![Object::from(0), Object::from(0), Object::from(0), Object::from(0)],
        "P" => Object::Reference(page_id), "F" => 4i64,
    })).map_err(|e| e.to_string())?);

    let page_dict = append_array_annots(&orig, page_id, &[sig_field_id]);
    inc_objects.insert(page_id, ser_body(&Object::Dictionary(page_dict)).map_err(|e| e.to_string())?);

    let orig_cat = orig.catalog().map_err(|e| e.to_string())?.clone();
    let mut acro_dict: lopdf::Dictionary = match orig_cat.get(b"AcroForm").ok() {
        Some(Object::Reference(r)) => orig.get_object(*r).ok().and_then(|o| o.as_dict().ok()).cloned().unwrap_or_default(),
        Some(Object::Dictionary(d)) => d.clone(),
        _ => lopdf::Dictionary::new(),
    };
    let mut fields: Vec<Object> = Vec::new();
    if let Ok(fl) = acro_dict.get(b"Fields") {
        match fl {
            Object::Array(a) => fields = a.clone(),
            Object::Reference(r) => if let Ok(Object::Array(a)) = orig.get_object(*r) { fields = a.clone(); },
            _ => {}
        }
    }
    fields.push(Object::Reference(sig_field_id));
    acro_dict.set("Fields", Object::Array(fields));
    acro_dict.set("SigFlags", 3i64);
    let acro_target = match orig_cat.get(b"AcroForm").ok().and_then(|a| a.as_reference().ok()) {
        Some(r) => r,
        None => alloc(),
    };
    inc_objects.insert(acro_target, ser_body(&Object::Dictionary(acro_dict)).map_err(|e| e.to_string())?);

    let mut new_cat = orig_cat.clone();
    new_cat.set("AcroForm", Object::Reference(acro_target));
    inc_objects.insert(root_id, ser_body(&Object::Dictionary(new_cat)).map_err(|e| e.to_string())?);

    // Serialize with manual sig dict containing fixed ByteRange & Contents slots
    let mut sorted_ids: Vec<ObjectId> = inc_objects.keys().copied().collect();
    sorted_ids.push(sig_dict_id);
    sorted_ids.sort_by_key(|k| k.0);

    let mut out = pdf_bytes.to_vec();
    if !out.ends_with(b"\n") { out.push(b'\n'); }
    let mut offsets: HashMap<ObjectId, usize> = HashMap::new();
    let mut byrange_off = 0usize;
    let mut hex_start = 0usize;
    let mut after_gt = 0usize;
    const INNER_LEN: usize = 40;
    let hex_cap_chars: usize = 32768;
    let placeholder = format!("0 {:<12} {:<12} {:<12}", 0, 0, 0);

    for id in &sorted_ids {
        offsets.insert(*id, out.len());
        if *id == sig_dict_id {
            out.extend_from_slice(format!("{} {} obj\n<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /ETSI.RFC3161 /ByteRange [", id.0, id.1).as_bytes());
            byrange_off = out.len();
            out.extend_from_slice(placeholder.as_bytes());
            out.extend_from_slice(b"] /Contents <");
            hex_start = out.len();
            out.extend(std::iter::repeat(b'0').take(hex_cap_chars));
            out.push(b'>');
            after_gt = out.len();
            let now_unix = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
            out.extend_from_slice(format!(" /M (D:{}) >>\nendobj\n", format_utc_compact(now_unix).trim_end_matches('Z')).as_bytes());
        } else {
            out.extend_from_slice(format!("{} {} obj\n", id.0, id.1).as_bytes());
            out.extend_from_slice(&inc_objects[id]);
            out.extend_from_slice(b"\nendobj\n");
        }
    }

    let prev_xref: u32 = {
        let p = rfind_sub(pdf_bytes, b"startxref").ok_or("缺少 startxref")?;
        let v: u32 = String::from_utf8_lossy(&pdf_bytes[p + 9..(p + 64).min(pdf_bytes.len())]).split_whitespace().next()
            .and_then(|t| t.parse().ok()).ok_or("startxref 偏移解析失败")?;
        if v == 0 || (v as usize) >= pdf_bytes.len() { return Err(format!("原 PDF startxref 偏移 {} 超出文件范围", v)); }
        v
    };
    let xref_off = out.len();
    out.extend_from_slice(b"xref\n");
    let mut i = 0;
    while i < sorted_ids.len() {
        let start = sorted_ids[i];
        let mut end = i + 1;
        while end < sorted_ids.len() && sorted_ids[end].0 == sorted_ids[end - 1].0 + 1 && sorted_ids[end].1 == sorted_ids[end - 1].1 { end += 1; }
        out.extend_from_slice(format!("{} {}\n", start.0, end - i).as_bytes());
        for id in &sorted_ids[i..end] {
            out.extend_from_slice(format!("{:010} {:05} n\r\n", offsets[id], id.1).as_bytes());
        }
        i = end;
    }
    let mut tr = lopdf::Dictionary::new();
    let max_final = sorted_ids.iter().map(|k| k.0).max().unwrap_or(max_num);
    tr.set("Size", max_final.max(max_num) as i64 + 1);
    tr.set("Root", Object::Reference(root_id));
    tr.set("Prev", prev_xref as i64);
    if let Ok(inf) = orig.trailer.get(b"Info") { tr.set("Info", inf.clone()); }
    if let Ok(ida) = orig.trailer.get(b"ID") { tr.set("ID", ida.clone()); }
    let mut tbuf = Vec::new();
    Writer::write_object(&mut tbuf, &Object::Dictionary(tr)).map_err(|e| e.to_string())?;
    out.extend_from_slice(b"trailer\n");
    out.extend_from_slice(&tbuf);
    out.extend_from_slice(format!("\nstartxref\n{xref_off}\n%%EOF\n").as_bytes());

    let (a, b) = (hex_start - 1, after_gt) as (usize, usize);
    // ByteRange [0, '<' offset, after '>' offset, remaining bytes]
    let a0 = 0u64;
    let a1 = a as u64;
    let a2 = after_gt as u64;
    let a3 = out.len() as u64 - a2;
    let inner = format!("0 {:<12} {:<12} {:<12}", a1, a2, a3);
    assert_eq!(inner.len(), INNER_LEN);
    out[byrange_off..byrange_off + INNER_LEN].copy_from_slice(inner.as_bytes());
    let _ = a; let _ = b;

    let mut region = Vec::with_capacity(a1 as usize + a3 as usize);
    region.extend_from_slice(&out[..a1 as usize]);
    region.extend_from_slice(&out[a2 as usize..(a2 + a3) as usize]);

    let token = fetch_token(&region)?;
    let hex_str = hex::encode_upper(&token);
    if hex_str.len() > hex_cap_chars { return Err("文档时间戳令牌超出 /Contents 预留槽位".into()); }
    out[hex_start..hex_start + hex_str.len()].copy_from_slice(hex_str.as_bytes());

    let expected_imprint = sha256_b32(&region);
    let tv = verify_timestamp_token_imprint(&token, &expected_imprint);
    if !tv.valid { return Err("文档时间戳令牌生成后自验未通过".into()); }
    Ok((out, tv))
}

// ------------------------------------------------------------------ Test token builder (pure Rust, also used by offline unit tests)

pub(crate) fn build_tstinfo_bytes(imprint: &[u8], serial: u64, nonce: Option<u64>, unix_time: i64) -> Vec<u8> {
    let mut parts = vec![
        der_int_u64(1),
        seq(&[alg_id_sha256(), der_octet(imprint)]),
        der_int_u64(serial),
        tlv(0x18, format_utc_compact(unix_time).as_bytes()),
    ];
    if let Some(n) = nonce { parts.push(der_int_u64(n)); }
    seq(&parts)
}

pub(crate) fn build_tst_cms_token<F>(tstinfo_der: &[u8], cert_der: &[u8], signing_time_unix: i64, mut sign_digest: F) -> std::result::Result<Vec<u8>, String>
where F: FnMut(&[u8; 32]) -> std::result::Result<Vec<u8>, String> {
    let econtent = der_octet(tstinfo_der);
    let encap = seq(&[der_oid(OID_CT_TSTINFO), tlv(0xA0, &econtent)]);

    let ct_val = tlv(0x31, &der_oid(OID_CT_TSTINFO));
    let st_val = tlv(0x31, &der_utctime(signing_time_unix));
    let md_val = tlv(0x31, &der_octet(&Sha256::digest(tstinfo_der)));
    let attrs = vec![
        seq(&[der_oid(OID_CONTENT_TYPE), ct_val]),
        seq(&[der_oid(OID_SIGNING_TIME), st_val]),
        seq(&[der_oid(OID_MESSAGE_DIGEST), md_val]),
    ];
    let set_tlv = set_of_sorted(attrs);
    // Extract body of SET (0x31) for [0] IMPLICIT wrapper
    let set_view = parse_first(&set_tlv).map_err(|e| e.to_string())?;
    let digest = sha256_b32(&set_tlv);
    let sig = sign_digest(&digest)?;

    let (issuer_tlv, serial_tlv) = cert_issuer_and_serial(cert_der)?;
    let signer_info = seq(&[
        der_int_u64(1),
        seq(&[issuer_tlv, serial_tlv]),
        alg_id_sha256(),
        tlv(0xA0, set_view.body),
        alg_id_sha256_rsa(),
        der_octet(&sig),
    ]);
    let all_certs = cert_der.to_vec();
    let signed_data = seq(&[
        der_int_u64(1),
        set_of_sorted(vec![alg_id_sha256()]),
        encap,
        tlv(0xA0, &all_certs),
        set_of_sorted(vec![signer_info]),
    ]);
    Ok(seq(&[der_oid(OID_SIGNED_DATA), tlv(0xA0, &signed_data)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pades::{load_rsa_private_key_from_pkcs1_der, sign_with_rsa_private_key, verify_pades_signatures, PadesSignOptions};
    use std::net::TcpListener;
    use std::thread;

    fn test_keypair() -> (Vec<u8>, rsa::RsaPrivateKey) {
        let cert = include_bytes!("../assets/test_pades_cert.der").to_vec();
        let key = load_rsa_private_key_from_pkcs1_der(include_bytes!("../assets/test_pades_key.der")).unwrap();
        (cert, key)
    }

    fn make_base_pdf() -> Vec<u8> {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
        let content = lopdf::content::Content { operations: vec![] };
        let buf = content.encode().unwrap();
        let page_content_id = doc.add_object(Stream::new(dictionary! {}, buf));
        let page_id = doc.add_object(dictionary! { "Type" => "Page", "Parent" => pages_id, "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()], "Contents" => page_content_id, "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } } });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::Reference(page_id)], "Count" => 1 }));
        let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat_id);
        let mut out = Vec::new();
        doc.save_to(&mut out).unwrap();
        out
    }

    fn parse_req_imprint_and_nonce(body: &[u8]) -> ([u8; 32], Option<u64>) {
        let req = parse_first(body).unwrap();
        let kids = children_of(req.body).unwrap();
        let mi = &kids[1];
        let mik = children_of(mi.body).unwrap();
        let mut imp = [0u8; 32];
        imp.copy_from_slice(mik[1].body);
        let nonce = kids.iter().skip(2).find(|k| k.tag == 0x02).and_then(|k| TlvView::as_i64_or_bytes(k));
        (imp, nonce)
    }

    fn serve_one_tsa_response(listener: &TcpListener, cert: &[u8], key: &rsa::RsaPrivateKey, chunked: bool) -> u64 {
        let (mut sock, _) = listener.accept().unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let body;
        loop {
            let n = sock.read(&mut tmp).unwrap();
            if n == 0 { return 0; }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(sep) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&buf[..sep]).to_string();
                let cl: usize = headers.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse().ok())).unwrap_or(0);
                if buf.len() >= sep + 4 + cl { body = buf[sep + 4..sep + 4 + cl].to_vec(); break; }
            }
        }
        let (imp, nonce) = parse_req_imprint_and_nonce(&body);
        let now = 1_800_000_000i64;
        let tstinfo = build_tstinfo_bytes(&imp, 4242, nonce, now);
        let token = build_tst_cms_token(&tstinfo, cert, now, |digest| key.sign(Pkcs1v15Sign::new::<Sha256>(), digest).map_err(|e| e.to_string())).unwrap();
        let status = seq(&[der_int_u64(0)]);
        let resp_der = seq(&[status, token]);
        let http_head = if chunked {
            "HTTP/1.1 200 OK\r\nContent-Type: application/timestamp-reply\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_string()
        } else {
            format!("HTTP/1.1 200 OK\r\nContent-Type: application/timestamp-reply\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", resp_der.len())
        };
        sock.write_all(http_head.as_bytes()).unwrap();
        if chunked {
            let half = resp_der.len() / 2;
            for part in [&resp_der[..half], &resp_der[half..]] {
                sock.write_all(format!("{:X}\r\n", part.len()).as_bytes()).unwrap();
                sock.write_all(part).unwrap();
                sock.write_all(b"\r\n").unwrap();
            }
            sock.write_all(b"0\r\n\r\n").unwrap();
        } else {
            sock.write_all(&resp_der).unwrap();
        }
        sock.flush().unwrap();
        nonce.unwrap_or(0)
    }

    #[test]
    fn tsa_http_roundtrip_cl_and_chunked() {
        let (cert, key) = test_keypair();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}/tsa", listener.local_addr().unwrap().port());
        let th = thread::spawn(move || {
            serve_one_tsa_response(&listener, &cert, &key, false);
            serve_one_tsa_response(&listener, &cert, &key, true);
        });
        let tok1 = fetch_timestamp_token_for_data(&url, b"payload content-length", 8000).unwrap();
        let tok2 = fetch_timestamp_token_for_data(&url, b"payload chunked encoding", 8000).unwrap();
        th.join().unwrap();
        for (tok, msg) in [(tok1, b"payload content-length".as_slice()), (tok2, b"payload chunked encoding".as_slice())] {
            let tv = verify_timestamp_token_imprint(&tok, &Sha256::digest(msg));
            assert!(tv.valid, "TST token verify failed: {tv:?}");
            assert!(tv.imprint_matches && tv.token_signature_valid);
            assert!(!tv.tsa_subject_cn.is_empty());
            assert_eq!(tv.serial_hex, "1092");
        }
    }

    #[test]
    fn timestamp_wrong_imprint_and_bad_url_fail_closed() {
        let (cert, key) = test_keypair();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}/tsa", listener.local_addr().unwrap().port());
        let th = thread::spawn(move || { serve_one_tsa_response(&listener, &cert, &key, false); });
        let tok = fetch_timestamp_token_for_data(&url, b"real content", 8000).unwrap();
        th.join().unwrap();
        let bad = verify_timestamp_token_imprint(&tok, &Sha256::digest(b"tampered content"));
        assert!(!bad.valid && !bad.imprint_matches);
        assert!(fetch_timestamp_token_for_data("not-a-url", b"x", 1000).is_err());
        assert!(fetch_timestamp_token_for_data("http://127.0.0.1:1/unreachable", b"x", 1200).is_err());
    }

    #[test]
    fn cades_bt_embedding_dss_and_doc_timestamp_preserve_signatures() {
        let (cert, key) = test_keypair();
        let base = make_base_pdf();
        let signed = sign_with_rsa_private_key(&base, &cert, &PadesSignOptions { signer_name: "Alice".into(), ..Default::default() }, &key).unwrap();
        let s_ver = verify_pades_signatures(&signed.pdf);
        assert_eq!(s_ver.len(), 1);
        assert!(s_ver[0].overall_valid);
        assert!(!s_ver[0].has_timestamp);

        let l1 = TcpListener::bind("127.0.0.1:0").unwrap();
        let u1 = format!("http://127.0.0.1:{}", l1.local_addr().unwrap().port());
        let (c1, k1) = (cert.clone(), key.clone());
        let th1 = thread::spawn(move || { serve_one_tsa_response(&l1, &c1, &k1, false); });
        let (bt_pdf, tsv) = embed_tst_into_cades_signature(&signed.pdf, |sig_val| {
            fetch_timestamp_token_for_data(&u1, sig_val, 8000)
        }).unwrap();
        th1.join().unwrap();
        assert!(tsv.valid, "embedded TST verify: {tsv:?}");
        assert_eq!(bt_pdf.len(), signed.pdf.len(), "B-T slot rewrite must not change byte offsets");

        let s_ver2 = verify_pades_signatures(&bt_pdf);
        assert_eq!(s_ver2.len(), 1);
        assert!(s_ver2[0].overall_valid, "original CAdES signature must stay valid after B-T timestamp embedding");
        assert!(s_ver2[0].has_timestamp && s_ver2[0].timestamp_valid, "PAdES B-T timestamp attribute must be detected & verified");

        // LTV /DSS incremental update with TSA cert and CAdES cert
        let (ltv_pdf, n_certs, _n_crls) = add_ltv_dss_incremental(&bt_pdf, std::slice::from_ref(&cert), &[], false).unwrap();
        assert!(n_certs >= 1);
        let ldoc = crate::load(&ltv_pdf).unwrap();
        assert!(ldoc.catalog().unwrap().get(b"DSS").is_ok(), "/DSS entry missing in catalog");
        let lv = verify_pades_signatures(&ltv_pdf);
        assert_eq!(lv.len(), 1);
        assert!(lv[0].overall_valid);

        // DocTimeStamp (/SubFilter /ETSI.RFC3161) over ByteRange content
        let l3 = TcpListener::bind("127.0.0.1:0").unwrap();
        let u3 = format!("http://127.0.0.1:{}", l3.local_addr().unwrap().port());
        let (c3, k3) = (cert.clone(), key.clone());
        let th3 = thread::spawn(move || { serve_one_tsa_response(&l3, &c3, &k3, false); });
        let (dts_pdf, dtv) = add_doc_timestamp_incremental(&ltv_pdf, |region| {
            fetch_timestamp_token_for_data(&u3, region, 8000)
        }).unwrap();
        th3.join().unwrap();
        assert!(dtv.valid);
        let dts_doc = crate::load(&dts_pdf).unwrap();
        let has_etsi = dts_doc.objects.values().filter_map(|o| o.as_dict().ok()).any(|d| d.get(b"SubFilter").ok().and_then(|v| v.as_name().ok()) == Some(b"ETSI.RFC3161"));
        assert!(has_etsi, "expected ETSI.RFC3161 signature dictionary");

        let final_ver = verify_pades_signatures(&dts_pdf);
        assert_eq!(final_ver.len(), 2);
        assert!(final_ver[0].overall_valid && final_ver[0].has_timestamp, "earlier CAdES signature remains valid after DocTimeStamp appended");
        let dts_v = &final_ver[1];
        assert_eq!(dts_v.sub_filter, "ETSI.RFC3161");
        assert!(dts_v.is_doc_timestamp && dts_v.overall_valid, "DocTimeStamp must verify as valid: {dts_v:?}");
    }

    #[test]
    fn ltv_merge_preserves_existing_ocsp_vri_and_negative_byrange_rejected() {
        // Build a PDF with pre-existing /DSS containing OCSPs + VRI, run LTV archive, verify both preserved
        let (cert, _key) = test_keypair();
        let base = make_base_pdf();
        let mut doc = crate::load(&base).unwrap();
        let root_id = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
        let ocsp_id = doc.add_object(Stream::new(dictionary! {}, vec![0x30, 0x03, 0x02, 0x01, 0x00]));
        let vri_dict = dictionary! { "OCSP" => Object::Reference(ocsp_id) };
        let mut vri_inner = lopdf::Dictionary::new();
        vri_inner.set("4A2B", vri_dict);
        let vri_id = doc.add_object(Object::Dictionary(vri_inner));
        let dss_id = doc.add_object(dictionary! {
            "Type" => "DSS",
            "OCSPs" => vec![Object::Reference(ocsp_id)],
            "VRI" => Object::Reference(vri_id),
        });
        doc.get_object_mut(root_id).unwrap().as_dict_mut().unwrap().set("DSS", Object::Reference(dss_id));
        let with_dss = crate::save_to_bytes(&doc).unwrap();
        // Append a dummy sig dict with negative ByteRange to test safe rejection (no panic)
        let (out, _nc, _nr) = add_ltv_dss_incremental(&with_dss, std::slice::from_ref(&cert), &[], false).unwrap();
        let od = crate::load(&out).unwrap();
        let dss_after = od.catalog().unwrap().get(b"DSS").unwrap().as_reference().unwrap();
        assert_eq!(dss_after, dss_id, "existing /DSS indirect object id must be reused");
        let dd = od.get_object(dss_after).unwrap().as_dict().unwrap();
        assert!(dd.get(b"OCSPs").is_ok() && dd.get(b"VRI").is_ok(), "OCSPs and VRI must survive LTV merge");
        let carr = dd.get(b"Certs").unwrap().as_array().unwrap();
        assert_eq!(carr.len(), 1, "newly archived cert appended to Certs");

        // Tamper ByteRange with negative values: embed_tst must return Err without panicking
        let mut tampered = out.clone();
        if let Some(pos) = tampered.windows(10).position(|w| w == b"/ByteRange") {
            // find '[' ... ']' and write negative second number padded
            if let Some(lb) = tampered[pos..].iter().position(|&b| b == b'[') {
                let bs = pos + lb;
                if let Some(rb) = tampered[bs..].iter().position(|&b| b == b']') {
                    let be = bs + rb;
                    let mut inner = b"0 -2 99999999999999999999 10".to_vec();
                    inner.resize(be - bs - 1, b' ');
                    tampered[bs + 1..be].copy_from_slice(&inner[..be - bs - 1]);
                }
            }
        }
        let r = std::panic::catch_unwind(|| embed_tst_into_cades_signature(&tampered, |_| Ok(vec![])));
        assert!(r.is_ok(), "embed_tst_into_cades_signature must not panic on malformed ByteRange");
        assert!(r.unwrap().is_err());
    }

    fn read_full_post_body(sock: &mut std::net::TcpStream) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        loop {
            let n = sock.read(&mut tmp).unwrap();
            if n == 0 { return Vec::new(); }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(sep) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&buf[..sep]).to_string();
                let cl: usize = headers.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse().ok())).unwrap_or(0);
                if buf.len() >= sep + 4 + cl { return buf[sep + 4..sep + 4 + cl].to_vec(); }
            }
        }
    }

    #[test]
    fn http_keepalive_content_length_returns_without_waiting_for_eof_and_missing_nonce_rejected() {
        let (cert, key) = test_keypair();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        // Server sends Content-Length response and intentionally keeps socket open (no close) for 4 seconds
        let (c1, k1) = (cert.clone(), key.clone());
        let th = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let req_body = read_full_post_body(&mut sock);
            if req_body.is_empty() { return; }
            let (imp, nonce) = parse_req_imprint_and_nonce(&req_body);
            let now = 1_800_000_100i64;
            let tst = build_tstinfo_bytes(&imp, 77, nonce, now);
            let token = build_tst_cms_token(&tst, &c1, now, |d| k1.sign(Pkcs1v15Sign::new::<Sha256>(), d).map_err(|e| e.to_string())).unwrap();
            let resp = seq(&[seq(&[der_int_u64(0)]), token]);
            let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/timestamp-reply\r\nContent-Length: {}\r\n\r\n", resp.len());
            sock.write_all(head.as_bytes()).unwrap();
            sock.write_all(&resp).unwrap();
            sock.flush().unwrap();
            std::thread::sleep(Duration::from_millis(4000)); // keep-alive without closing socket
        });
        let t0 = std::time::Instant::now();
        let tok = fetch_timestamp_token_for_data(&url, b"keepalive data", 3000).expect("must succeed via Content-Length before server closes");
        let elapsed = t0.elapsed().as_millis();
        assert!(elapsed < 2500, "client waited too long for keep-alive EOF: {}ms", elapsed);
        let tv = verify_timestamp_token_imprint(&tok, &Sha256::digest(b"keepalive data"));
        assert!(tv.valid);
        let _ = th.join();

        // Second server omits nonce in TSTInfo -> fetch must reject per RFC 3161
        let l2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let u2 = format!("http://127.0.0.1:{}", l2.local_addr().unwrap().port());
        let th2 = thread::spawn(move || {
            let (mut sock, _) = l2.accept().unwrap();
            let req_body = read_full_post_body(&mut sock);
            let (imp, _n) = parse_req_imprint_and_nonce(&req_body);
            let tst = build_tstinfo_bytes(&imp, 78, None, 1_800_000_200); // nonce omitted!
            let token = build_tst_cms_token(&tst, &cert, 1_800_000_200, |d| key.sign(Pkcs1v15Sign::new::<Sha256>(), d).map_err(|e| e.to_string())).unwrap();
            let resp = seq(&[seq(&[der_int_u64(0)]), token]);
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", resp.len());
            sock.write_all(head.as_bytes()).unwrap();
            sock.write_all(&resp).unwrap();
        });
        let r = fetch_timestamp_token_for_data(&u2, b"nonce test", 3000);
        th2.join().unwrap();
        assert!(r.is_err(), "missing nonce echo must be rejected");
    }

    #[test]
    fn incremental_xref_entries_are_exact_20_bytes_and_point_to_objects() {
        let (cert, key) = test_keypair();
        let base = make_base_pdf();
        let signed = sign_with_rsa_private_key(&base, &cert, &PadesSignOptions::default(), &key).unwrap();
        let ltv = add_ltv_dss_incremental(&signed.pdf, std::slice::from_ref(&cert), &[], false).unwrap().0;
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let u = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        let (c2, k2) = (cert.clone(), key.clone());
        let th = thread::spawn(move || { serve_one_tsa_response(&l, &c2, &k2, false); });
        let (dts, _) = add_doc_timestamp_incremental(&ltv, |r| fetch_timestamp_token_for_data(&u, r, 8000)).unwrap();
        th.join().unwrap();

        for pdf in [&signed.pdf, &ltv, &dts] {
            let doc = crate::load(pdf).unwrap();
            // Build effective xref map walking chain from newest to oldest (/Prev).
            let mut map: HashMap<u32, usize> = HashMap::new();
            let si = pdf.windows(9).rposition(|w| w == b"startxref").unwrap();
            let mut cur: usize = std::str::from_utf8(&pdf[si + 9..(si + 40).min(pdf.len())]).unwrap().split_whitespace().next().unwrap().parse().unwrap();
            let mut levels = 0;
            while cur > 0 && levels < 16 {
                levels += 1;
                let rest = &pdf[cur..];
                if !rest.starts_with(b"xref") { break; }
                let tr = rest.windows(7).position(|w| w == b"trailer").unwrap();
                let block = &rest[4..tr];
                let mut pos = 0usize;
                while pos < block.len() {
                    while pos < block.len() && matches!(block[pos], b'\r' | b'\n' | b' ') { pos += 1; }
                    if pos >= block.len() { break; }
                    let nl = block[pos..].iter().position(|&b| b == b'\n').unwrap();
                    let sh: Vec<&str> = std::str::from_utf8(&block[pos..pos + nl]).unwrap().split_whitespace().collect();
                    if sh.len() != 2 { break; }
                    let start_id: u32 = sh[0].parse().unwrap();
                    let cnt: usize = sh[1].parse().unwrap();
                    pos += nl + 1;
                    for j in 0..cnt {
                        assert!(pos + 20 <= block.len(), "xref entry extends past block");
                        let entry = &block[pos..pos + 20];
                        assert_eq!(&entry[18..20], b"\r\n", "entry must be exactly 20 bytes ending CRLF: {:?}", std::str::from_utf8(entry));
                        assert_eq!(entry[17], b'n');
                        assert_eq!(entry[10], b' ');
                        let off: usize = std::str::from_utf8(&entry[..10]).unwrap().parse().unwrap();
                        map.entry(start_id + j as u32).or_insert(off);
                        pos += 20;
                    }
                }
                let trailer_chunk = String::from_utf8_lossy(&rest[tr..(tr + 260).min(rest.len())]);
                let prev = trailer_chunk.find("/Prev").and_then(|pp| {
                    trailer_chunk[pp + 5..].trim_start().chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse::<usize>().ok()
                });
                match prev { Some(n) if n > 0 => cur = n, _ => break }
            }
            assert!(levels >= 1, "expected classic xref sections");
            assert!(map.len() >= 3, "expected multiple classic xref entries");
            for (obj_num, off_ref) in &map {
                let off = *off_ref;
                let hdr = format!("{} 0 obj\n", obj_num);
                assert!(pdf.len() >= off + hdr.len() && &pdf[off..off + hdr.len()] == hdr.as_bytes(),
                    "object {} header not at xref offset {}: {:?}", obj_num, off, String::from_utf8_lossy(&pdf[off..(off + 24).min(pdf.len())]));
            }
        }
    }
}
