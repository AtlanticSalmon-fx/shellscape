//! Shellscape plugin: convert the selected text (Base64, URL encoding,
//! JSON formatting) and copy the result. Same contract as the `hello`
//! example; see docs/PLUGINS.md.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[unsafe(no_mangle)]
pub extern "C" fn ss_alloc(len: usize) -> *mut u8 {
    Vec::<u8>::with_capacity(len).leak().as_mut_ptr()
}

fn input<T: for<'a> Deserialize<'a>>(ptr: *const u8, len: usize) -> Option<T> {
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    serde_json::from_slice(bytes).ok()
}

fn output(value: &impl Serialize) -> u64 {
    let bytes = serde_json::to_vec(value).unwrap_or_default().leak();
    ((bytes.as_ptr() as u64) << 32) | bytes.len() as u64
}

#[derive(Deserialize)]
struct Command {
    command: String,
    selection: Option<String>,
}

#[unsafe(no_mangle)]
pub extern "C" fn ss_command(ptr: *const u8, len: usize) -> u64 {
    let Some(c) = input::<Command>(ptr, len) else {
        return 0;
    };
    let notify = |text: &str| output(&json!([{ "type": "notify", "text": text }]));
    let Some(sel) = c.selection.filter(|s| !s.is_empty()) else {
        return notify("先选中一些文字");
    };
    let result = match c.command.as_str() {
        "base64-encode" => Ok(base64_encode(sel.as_bytes())),
        "base64-decode" => base64_decode(sel.trim())
            .and_then(|b| String::from_utf8(b).ok())
            .ok_or("不是有效的 Base64 文本"),
        "url-encode" => Ok(url_encode(&sel)),
        "url-decode" => url_decode(sel.trim()).ok_or("不是有效的 URL 编码"),
        "json-pretty" | "json-compact" => match serde_json::from_str::<Value>(sel.trim()) {
            Ok(v) if c.command == "json-pretty" => Ok(serde_json::to_string_pretty(&v).unwrap()),
            Ok(v) => Ok(v.to_string()),
            Err(_) => Err("选中的不是有效的 JSON"),
        },
        _ => return 0,
    };
    match result {
        Ok(text) => {
            let n = text.chars().count();
            output(&json!([
                { "type": "copy", "text": text },
                { "type": "notify", "text": format!("已复制结果（{n} 个字符）") },
            ]))
        }
        Err(msg) => notify(msg),
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(data: &[u8]) -> String {
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Standard or URL-safe alphabet, padding optional, whitespace ignored.
fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut bits = 0u32;
    let mut count = 0;
    let mut out = Vec::new();
    for c in text.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        bits = bits << 6 | v as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    Some(out)
}

fn url_encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn url_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = text.get(i + 1..i + 3)?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        for s in ["", "a", "ab", "abc", "hello 世界", "x\ny"] {
            assert_eq!(base64_decode(&base64_encode(s.as_bytes())).unwrap(), s.as_bytes());
            assert_eq!(url_decode(&url_encode(s)).unwrap(), s);
        }
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
        assert_eq!(url_encode("a b/c"), "a%20b%2Fc");
    }
}
