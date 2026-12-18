//! What a file is, from its name and first bytes.

/// How a file is previewed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Image,
    Markdown,
    Json,
    /// One JSON value per line.
    JsonLines,
    /// Delimited table; `None` = sniff the delimiter.
    Csv(Option<char>),
    Log,
    Text,
    Binary,
}

impl Kind {
    /// Shown in the title bar.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Image => "图片",
            Kind::Markdown => "Markdown",
            Kind::Json => "JSON",
            Kind::JsonLines => "JSON Lines",
            Kind::Csv(Some('\t')) => "TSV",
            Kind::Csv(_) => "CSV",
            Kind::Log => "日志",
            Kind::Text => "文本",
            Kind::Binary => "二进制",
        }
    }

    /// Kinds whose file is best read from the end (newest lines).
    pub fn reads_tail(self) -> bool {
        self == Kind::Log
    }
}

fn file_name(path: &str) -> String {
    path.rsplit(['/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or(path)
        .to_ascii_lowercase()
}

/// From the name alone (`None` = look at the content).
pub fn by_name(path: &str) -> Option<Kind> {
    let name = file_name(path);
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    let kind = match ext {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => Kind::Image,
        "md" | "markdown" | "mdown" | "mkd" | "mdx" => Kind::Markdown,
        "json" | "geojson" | "har" | "jsonc" | "webmanifest" => Kind::Json,
        "jsonl" | "ndjson" => Kind::JsonLines,
        "csv" => Kind::Csv(Some(',')),
        "tsv" | "tab" => Kind::Csv(Some('\t')),
        "log" | "out" | "err" => Kind::Log,
        _ => {
            // Rotated logs (`app.log.1`, `syslog.2.gz` is binary anyway)
            // and the usual names under /var/log.
            let rotated = name.contains(".log.") || name.ends_with("_log");
            let known = matches!(
                name.as_str(),
                "syslog" | "messages" | "kern" | "auth" | "secure" | "dmesg" | "daemon"
            );
            if rotated || known || path.contains("/var/log/") && !name.contains('.') {
                Kind::Log
            } else if name == "readme" {
                Kind::Markdown
            } else {
                return None;
            }
        }
    };
    Some(kind)
}

/// Image formats recognised by their magic bytes.
pub fn image_format(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("PNG")
    } else if head.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("JPEG")
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some("GIF")
    } else if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        Some("WebP")
    } else if head.starts_with(b"BM") && head.len() > 14 {
        Some("BMP")
    } else {
        None
    }
}

/// Best guess from the name, then the content.
pub fn detect(path: &str, head: &[u8]) -> Kind {
    if image_format(head).is_some() {
        return Kind::Image;
    }
    if let Some(k) = by_name(path) {
        // A ".log" that is really binary (compressed) is still binary.
        if k != Kind::Image && looks_binary(head) {
            return Kind::Binary;
        }
        return k;
    }
    if looks_binary(head) {
        return Kind::Binary;
    }
    let text = String::from_utf8_lossy(&head[..head.len().min(64 * 1024)]);
    let t = text.trim_start_matches('\u{feff}').trim_start();
    if t.starts_with('{') || t.starts_with('[') {
        let lines: Vec<&str> = t
            .lines()
            .filter(|l| !l.trim().is_empty())
            .take(20)
            .collect();
        let jsonl = lines.len() >= 2
            && lines
                .iter()
                .all(|l| serde_json::from_str::<serde_json::Value>(l).is_ok());
        return if jsonl { Kind::JsonLines } else { Kind::Json };
    }
    if crate::log::looks_like_log(&text) {
        return Kind::Log;
    }
    Kind::Text
}

/// NUL bytes or mostly control characters in the first 8 KB.
pub fn looks_binary(head: &[u8]) -> bool {
    let h = &head[..head.len().min(8192)];
    if h.contains(&0) {
        return true;
    }
    let ctrl = h
        .iter()
        .filter(|&&b| b < 0x20 && !matches!(b, b'\n' | b'\r' | b'\t' | 0x1b | 0x0c))
        .count();
    !h.is_empty() && ctrl * 10 > h.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn by_extension_and_name() {
        assert_eq!(detect("/a/b.PNG", b"x"), Kind::Image);
        assert_eq!(detect("README.md", b"# hi"), Kind::Markdown);
        assert_eq!(detect("x.csv", b"a,b"), Kind::Csv(Some(',')));
        assert_eq!(detect("x.tsv", b"a\tb"), Kind::Csv(Some('\t')));
        assert_eq!(detect("/var/log/syslog", b"Dec 18 hi"), Kind::Log);
        assert_eq!(detect("app.log.3", b"hello"), Kind::Log);
        assert_eq!(detect("x.jsonl", b"{}\n{}"), Kind::JsonLines);
        assert_eq!(detect("x.log", b"\x1f\x8b\x08\x00\x00"), Kind::Binary);
    }

    #[test]
    fn by_content() {
        assert_eq!(detect("noext", b"\x89PNG\r\n\x1a\nrest"), Kind::Image);
        assert_eq!(detect("data", b"  {\"a\": 1}"), Kind::Json);
        assert_eq!(detect("data", b"{\"a\":1}\n{\"a\":2}\n"), Kind::JsonLines);
        assert_eq!(detect("bin", b"\x7fELF\x00\x01"), Kind::Binary);
        assert_eq!(detect("notes", b"just some words\nmore"), Kind::Text);
        let log = "2026-12-18 10:00:01 INFO started\n2026-12-18 10:00:02 WARN slow\n\
                   2026-12-18 10:00:03 ERROR failed\n";
        assert_eq!(detect("server", log.as_bytes()), Kind::Log);
    }
}
