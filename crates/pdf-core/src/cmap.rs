//! Minimal ToUnicode CMap parser (`bfchar` and `bfrange`) for PDF text extraction.

use std::collections::HashMap;

fn decode_hex_str(tok: &str) -> Vec<u8> {
    let t = tok.trim().trim_start_matches('<').trim_end_matches('>');
    let mut clean: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    if clean.len() % 2 == 1 {
        clean.push('0');
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    let bytes = clean.as_bytes();
    for i in (0..bytes.len()).step_by(2) {
        if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&bytes[i..i + 2]).unwrap_or("00"), 16) {
            out.push(v);
        }
    }
    out
}

fn utf16be_bytes_to_string(b: &[u8]) -> String {
    if b.len() >= 2 && b[0] == 0xFE && b[1] == 0xFF {
        let u: Vec<u16> = b[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&u);
    }
    let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
    if u.is_empty() {
        String::from_utf8_lossy(b).to_string()
    } else {
        String::from_utf16_lossy(&u)
    }
}

fn code_of_hex(tok: &str) -> Option<u32> {
    let t = tok.trim().trim_start_matches('<').trim_end_matches('>');
    let clean: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    u32::from_str_radix(&clean, 16).ok()
}

pub fn parse_tounicode(bytes: &[u8]) -> HashMap<u32, String> {
    let raw = String::from_utf8_lossy(bytes).to_string();
    let spaced = raw.replace('[', " [ ").replace(']', " ] ");
    let toks: Vec<&str> = spaced.split_whitespace().collect();
    let mut map = HashMap::new();
    let mut i = 0;
    while i < toks.len() {
        if toks[i].ends_with("beginbfchar") {
            i += 1;
            while i < toks.len() && !toks[i].ends_with("endbfchar") {
                if i + 1 < toks.len() && toks[i].starts_with('<') && toks[i + 1].starts_with('<') {
                    if let Some(code) = code_of_hex(toks[i]) {
                        let dst = decode_hex_str(toks[i + 1]);
                        map.insert(code, utf16be_bytes_to_string(&dst));
                    }
                    i += 2;
                } else {
                    i += 1;
                }
            }
        } else if toks[i].ends_with("beginbfrange") {
            i += 1;
            while i < toks.len() && !toks[i].ends_with("endbfrange") {
                if i + 2 < toks.len() {
                    let lo = code_of_hex(toks[i]);
                    let hi = code_of_hex(toks[i + 1]);
                    if let (Some(lo), Some(hi)) = (lo, hi) {
                        if toks[i + 2].starts_with('<') {
                            let base_bytes = decode_hex_str(toks[i + 2]);
                            if !base_bytes.is_empty() {
                                let step_start = utf16be_bytes_to_string(&base_bytes);
                                let base_u16 = step_start.encode_utf16().next().unwrap_or(0);
                                for c in lo..=hi {
                                    let val = base_u16.wrapping_add((c - lo) as u16) as u32;
                                    if let Some(ch) = char::from_u32(val) {
                                        map.insert(c, ch.to_string());
                                    }
                                }
                            }
                            i += 3;
                            continue;
                        } else if toks[i + 2] == "[" {
                            let mut j = i + 3;
                            let mut c = lo;
                            while j < toks.len() && toks[j] != "]" && c <= hi {
                                if toks[j].starts_with('<') {
                                    let dst = decode_hex_str(toks[j]);
                                    map.insert(c, utf16be_bytes_to_string(&dst));
                                    c += 1;
                                }
                                j += 1;
                            }
                            i = if j < toks.len() { j + 1 } else { j };
                            continue;
                        }
                    }
                }
                i += 1;
            }
        }
        i += 1;
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bfchar_and_bfrange_forms() {
        let cm = br#"
1 begincodespacerange
<0000> <FFFF>
endcodespacerange
2 beginbfchar
<0001> <4E2D>
<0002> <6587>
endbfchar
2 beginbfrange
<0010> <0012> <0061>
<0020> <0021> [<4E00> <4E01>]
endbfrange
"#;
        let m = parse_tounicode(cm);
        assert_eq!(m.get(&1).map(String::as_str), Some("中"));
        assert_eq!(m.get(&2).map(String::as_str), Some("文"));
        assert_eq!(m.get(&0x10).map(String::as_str), Some("a"));
        assert_eq!(m.get(&0x12).map(String::as_str), Some("c"));
        assert_eq!(m.get(&0x20).map(String::as_str), Some("一"));
        assert_eq!(m.get(&0x21).map(String::as_str), Some("丁"));
    }
}
