//! Plain text and binary files.

use crate::line::{Line, Seg};

/// Text without escape sequences or stray control characters; tabs
/// expanded to 4-column stops.
pub fn sanitize_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut col = 0usize;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.peek() {
                // CSI: parameters then a final byte in @..~.
                Some('[') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                // OSC: up to BEL or ST.
                Some(']') => {
                    chars.next();
                    while let Some(c) = chars.next() {
                        if c == '\x07' || c == '\x1b' && chars.peek() == Some(&'\\') {
                            if c == '\x1b' {
                                chars.next();
                            }
                            break;
                        }
                    }
                }
                _ => {
                    chars.next();
                }
            },
            '\t' => {
                let n = 4 - col % 4;
                out.extend(std::iter::repeat_n(' ', n));
                col += n;
            }
            '\r' => {}
            c if c.is_control() => {
                out.push('�');
                col += 1;
            }
            c => {
                out.push(c);
                col += unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
            }
        }
    }
    out
}

/// Lines of a text file (a lossy UTF-8 decode).
pub fn lines(bytes: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let mut v: Vec<String> = text.split('\n').map(sanitize_line).collect();
    if v.last().is_some_and(String::is_empty) {
        v.pop();
    }
    v
}

/// Text with a line-number gutter.
pub fn numbered(lines: &[String], first: usize) -> Vec<Line> {
    let digits = (first + lines.len()).to_string().len().max(3);
    lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let mut line = Line::new();
            line.push("90", format!("{:>digits$} │ ", first + i));
            line.push("", l.clone());
            line.cont = vec![Seg::new("90", format!("{} │ ", " ".repeat(digits)))];
            line
        })
        .collect()
}

/// `xxd`-style dump of the first bytes.
pub fn hexdump(bytes: &[u8], max: usize) -> Vec<Line> {
    bytes[..bytes.len().min(max)]
        .chunks(16)
        .enumerate()
        .map(|(i, chunk)| {
            let mut l = Line::new();
            l.push("90", format!("{:08x}  ", i * 16));
            let hex: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
            let mut h = hex.join(" ");
            h.push_str(&" ".repeat((16 - chunk.len()) * 3));
            l.push("36", h);
            let ascii: String = chunk
                .iter()
                .map(|&b| {
                    if b.is_ascii_graphic() || b == b' ' {
                        b as char
                    } else {
                        '.'
                    }
                })
                .collect();
            l.push("90", "  │");
            l.push("", ascii);
            l.push("90", "│");
            l
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes() {
        assert_eq!(sanitize_line("\x1b[31mred\x1b[0m"), "red");
        assert_eq!(sanitize_line("a\tb"), "a   b");
        assert_eq!(sanitize_line("ab\tc"), "ab  c");
        assert_eq!(sanitize_line("x\x07y\r"), "x�y");
        assert_eq!(sanitize_line("\x1b]0;title\x07ok"), "ok");
        assert_eq!(lines(b"a\r\nb\n"), vec!["a", "b"]);
    }

    #[test]
    fn numbers_and_hex() {
        let n = numbered(&["x".into(), "y".into()], 1);
        assert_eq!(n[1].plain(), "  2 │ y");
        let h = hexdump(b"ABC\x00", 64);
        assert_eq!(h.len(), 1);
        assert!(h[0].plain().starts_with("00000000  41 42 43 00"));
        assert!(h[0].plain().ends_with("│ABC.│"));
    }
}
