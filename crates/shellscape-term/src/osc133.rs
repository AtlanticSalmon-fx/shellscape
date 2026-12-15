//! Incremental scanner for OSC 133 shell-integration marks.
//!
//! The VT parser ignores OSC 133, so we spot the marks ourselves and report
//! the byte offset just *after* each sequence. The engine feeds bytes to the
//! parser up to that offset, then records the mark at the current cursor
//! position.
//!
//! It also spots the sequences that wipe scrollback (`CSI 3 J`, `ESC c`),
//! reported at the offset of their *final* byte, i.e. just before they take
//! effect, so the engine can account for the lines that disappear.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mark {
    PromptStart,
    CommandStart,
    /// Command is about to run; carries the command line when the shell
    /// integration reports it (`cmdline_url=` percent-encoded, as in kitty).
    OutputStart(Option<String>),
    CommandEnd(Option<i32>),
    /// Scrollback is about to be erased (`clear` sends `CSI 3 J`).
    ClearHistory,
    /// The screen was just erased (`CSI 2 J`, reported after it applied).
    ClearScreen,
    /// Working directory reported by the shell (OSC 7 `file://host/path`).
    Cwd(String),
    /// A full-screen program is about to switch to the alternate screen
    /// (`CSI ? 1049 h`, `? 1047 h`, `? 47 h`); reported just before it
    /// applies, while the main screen can still be read.
    EnterAlt,
}

#[derive(Default)]
enum State {
    #[default]
    Ground,
    Esc,
    /// Inside an OSC body; collecting bytes.
    Osc,
    /// Saw ESC inside an OSC body (possible ST).
    OscEsc,
    /// Inside a CSI sequence; collecting parameter bytes.
    Csi,
}

#[derive(Default)]
pub struct Scanner {
    state: State,
    buf: Vec<u8>,
}

const MAX_OSC: usize = 4096;

impl Scanner {
    /// Returns `(offset_after_sequence, mark)` for every mark completed in
    /// `bytes`.
    pub fn scan(&mut self, bytes: &[u8]) -> Vec<(usize, Mark)> {
        let mut out = Vec::new();
        for (i, &b) in bytes.iter().enumerate() {
            self.state = match std::mem::take(&mut self.state) {
                State::Ground => {
                    if b == 0x1b {
                        State::Esc
                    } else {
                        State::Ground
                    }
                }
                State::Esc => {
                    if b == b']' {
                        self.buf.clear();
                        State::Osc
                    } else if b == b'[' {
                        self.buf.clear();
                        State::Csi
                    } else if b == b'c' {
                        out.push((i, Mark::ClearHistory));
                        State::Ground
                    } else if b == 0x1b {
                        State::Esc
                    } else {
                        State::Ground
                    }
                }
                State::Osc => match b {
                    0x07 => {
                        if let Some(m) = parse(&self.buf) {
                            out.push((i + 1, m));
                        }
                        State::Ground
                    }
                    0x1b => State::OscEsc,
                    _ => {
                        if self.buf.len() < MAX_OSC {
                            self.buf.push(b);
                        }
                        State::Osc
                    }
                },
                State::Csi => match b {
                    0x1b => State::Esc,
                    0x20..=0x3f => {
                        if self.buf.len() < 16 {
                            self.buf.push(b);
                        }
                        State::Csi
                    }
                    _ => {
                        if b == b'J' && self.buf == b"3" {
                            out.push((i, Mark::ClearHistory));
                        } else if b == b'J' && self.buf == b"2" {
                            out.push((i + 1, Mark::ClearScreen));
                        } else if b == b'h' && enters_alt(&self.buf) {
                            out.push((i, Mark::EnterAlt));
                        }
                        State::Ground
                    }
                },
                State::OscEsc => {
                    if b == b'\\' {
                        if let Some(m) = parse(&self.buf) {
                            out.push((i + 1, m));
                        }
                        State::Ground
                    } else if b == b']' {
                        self.buf.clear();
                        State::Osc
                    } else {
                        State::Ground
                    }
                }
            };
        }
        out
    }
}

/// `? 1049`, `? 1047` or `? 47` among the parameters of a `CSI ? … h`.
fn enters_alt(params: &[u8]) -> bool {
    params.strip_prefix(b"?").is_some_and(|p| {
        p.split(|&b| b == b';')
            .any(|n| matches!(n, b"1049" | b"1047" | b"47"))
    })
}

fn parse(body: &[u8]) -> Option<Mark> {
    let body = std::str::from_utf8(body).ok()?;
    if let Some(url) = body.strip_prefix("7;") {
        // file://host/path: drop the scheme and host, keep the path.
        let path = url.strip_prefix("file://")?;
        let path = percent_decode(&path[path.find('/')?..]);
        // Windows: file://host/C:/Users/x -> C:/Users/x
        let b = path.as_bytes();
        if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
            return Some(Mark::Cwd(path[1..].to_string()));
        }
        return Some(Mark::Cwd(path));
    }
    let rest = body.strip_prefix("133;")?;
    let mut parts = rest.split(';');
    match parts.next()? {
        "A" => Some(Mark::PromptStart),
        "B" => Some(Mark::CommandStart),
        "C" => Some(Mark::OutputStart(parts.find_map(|kv| {
            kv.strip_prefix("cmdline_url=")
                .map(percent_decode)
                .or_else(|| kv.strip_prefix("cmdline=").map(str::to_owned))
        }))),
        "D" => Some(Mark::CommandEnd(parts.next().and_then(|s| s.parse().ok()))),
        _ => None,
    }
}

fn percent_decode(s: &str) -> String {
    fn hex(b: u8) -> Option<u8> {
        (b as char).to_digit(16).map(|d| d as u8)
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push(h << 4 | l);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_working_directory() {
        let mut s = Scanner::default();
        let m = s.scan(b"\x1b]7;file://mac.local/Users/x/my%20dir\x07");
        assert_eq!(m, vec![(38, Mark::Cwd("/Users/x/my dir".into()))]);
        let m = s.scan(b"\x1b]7;file://PC/C:/Users/x/My%20Docs\x07");
        assert_eq!(m[0].1, Mark::Cwd("C:/Users/x/My Docs".into()));
    }

    #[test]
    fn spots_scrollback_wipes_before_they_apply() {
        let mut s = Scanner::default();
        assert_eq!(s.scan(b"\x1b[H\x1b[2J\x1b[3"), vec![(7, Mark::ClearScreen)]);
        assert_eq!(s.scan(b"J$ "), vec![(0, Mark::ClearHistory)]);
        assert_eq!(s.scan(b"ab\x1bc"), vec![(3, Mark::ClearHistory)]);
        assert_eq!(s.scan(b"\x1b[13J\x1b[3K"), vec![]);
    }

    use super::*;

    #[test]
    fn spots_alt_screen_before_it_applies() {
        let mut s = Scanner::default();
        assert_eq!(s.scan(b"x\x1b[?1049h"), vec![(8, Mark::EnterAlt)]);
        assert_eq!(s.scan(b"\x1b[?2004;47h"), vec![(10, Mark::EnterAlt)]);
        assert!(s.scan(b"\x1b[?1049l\x1b[?25h\x1b[1049h").is_empty());
    }

    #[test]
    fn command_line_is_decoded() {
        let mut s = Scanner::default();
        let m = s.scan(b"\x1b]133;C;cmdline_url=ls%20-la%20%E4%B8%AD\x07");
        assert_eq!(m[0].1, Mark::OutputStart(Some("ls -la 中".into())));
        let m = s.scan(b"\x1b]133;C\x07");
        assert_eq!(m[0].1, Mark::OutputStart(None));
    }

    #[test]
    fn finds_marks_across_chunks() {
        let mut s = Scanner::default();
        let a = s.scan(b"hi\x1b]133;A\x07$ ");
        assert_eq!(a, vec![(10, Mark::PromptStart)]);
        let b = s.scan(b"\x1b]133;D;");
        assert!(b.is_empty());
        let c = s.scan(b"2\x1b\\x");
        assert_eq!(c, vec![(3, Mark::CommandEnd(Some(2)))]);
    }

    #[test]
    fn ignores_other_osc() {
        let mut s = Scanner::default();
        assert!(s.scan(b"\x1b]0;title\x07").is_empty());
    }
}
