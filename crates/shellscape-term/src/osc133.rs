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
//!
//! And it collects inline images, which the VT parser drops: kitty graphics
//! (`APC G … ST`), iTerm2 files (`OSC 1337;File=… ST`) and sixel
//! (`DCS … q … ST`).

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
    /// An inline-image sequence, still encoded.
    Graphic(Graphic),
    /// The last this many bytes before the offset are the rest of an
    /// overlong OSC string: don't feed them to the parser, which would
    /// keep them all in memory.
    Skip(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Graphic {
    /// Body of a kitty graphics APC, starting with `G`.
    Kitty(Vec<u8>),
    /// Whole OSC body, starting with `1337;File=`.
    Iterm(Vec<u8>),
    /// DCS parameters (before `q`) and the sixel data.
    Sixel { params: Vec<u8>, data: Vec<u8> },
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
    /// Inside an APC (`ESC _`) or DCS (`ESC P`) string.
    Str(StrKind),
    /// Saw ESC inside an APC or DCS string.
    StrEsc(StrKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StrKind {
    Apc,
    Dcs,
}

/// How far into a DCS string we are.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Dcs {
    /// Still in the parameters before the first letter.
    #[default]
    Params,
    /// That letter was `q`: image data follows.
    Sixel,
    Other,
}

#[derive(Default)]
pub struct Scanner {
    state: State,
    buf: Vec<u8>,
    /// Length of the OSC string so far, including what `buf` left out.
    osc_len: usize,
    /// Bytes of an overlong OSC string to skip, up to the current one.
    skipped: usize,
    dcs: Dcs,
}

const MAX_OSC: usize = 4096;
/// Longest OSC string (title, link, …) the parser gets to see.
const MAX_OSC_FED: usize = 64 * 1024;
/// The same for a clipboard write (OSC 52).
const MAX_CLIPBOARD_FED: usize = 16 * 1024 * 1024;
/// Encoded images can be large; anything bigger is dropped.
const MAX_IMAGE: usize = 64 * 1024 * 1024;

impl Scanner {
    /// Room left in the buffer for the string being collected: images get
    /// [`MAX_IMAGE`], everything else [`MAX_OSC`] (and APC/DCS strings that
    /// aren't images nothing).
    fn keep(&self, kind: Option<StrKind>) -> bool {
        let limit = match kind {
            None if self.buf.len() < MAX_OSC => return true,
            None => {
                if is_iterm_file(&self.buf) {
                    MAX_IMAGE
                } else {
                    MAX_OSC
                }
            }
            Some(StrKind::Apc) => {
                if self.buf.is_empty() || self.buf[0] == b'G' {
                    MAX_IMAGE
                } else {
                    0
                }
            }
            Some(StrKind::Dcs) if self.dcs == Dcs::Other => 0,
            Some(StrKind::Dcs) => MAX_IMAGE,
        };
        self.buf.len() < limit
    }
}

fn is_iterm_file(body: &[u8]) -> bool {
    body.starts_with(b"1337;File=")
}

/// The image a finished APC or DCS string carries, if any.
fn graphic(kind: StrKind, body: &[u8]) -> Option<Graphic> {
    match kind {
        StrKind::Apc => body
            .starts_with(b"G")
            .then(|| Graphic::Kitty(body.to_vec())),
        StrKind::Dcs => {
            let q = body.iter().position(|&b| b == b'q')?;
            body[..q]
                .iter()
                .all(|b| matches!(b, b'0'..=b'9' | b';'))
                .then(|| Graphic::Sixel {
                    params: body[..q].to_vec(),
                    data: body[q + 1..].to_vec(),
                })
        }
    }
}

impl Scanner {
    /// The state after `ESC b`.
    fn after_esc(&mut self, i: usize, b: u8, out: &mut Vec<(usize, Mark)>) -> State {
        if b == b']' {
            self.buf.clear();
            self.osc_len = 0;
            State::Osc
        } else if b == b'[' {
            self.buf.clear();
            State::Csi
        } else if b == b'_' {
            self.buf.clear();
            State::Str(StrKind::Apc)
        } else if b == b'P' {
            self.buf.clear();
            self.dcs = Dcs::Params;
            State::Str(StrKind::Dcs)
        } else if b == b'c' {
            out.push((i, Mark::ClearHistory));
            State::Ground
        } else if b == 0x1b || (b < 0x20 && !matches!(b, 0x18 | 0x1a)) || b >= 0x7f {
            // Controls take effect inside a sequence without ending it.
            State::Esc
        } else {
            State::Ground
        }
    }

    /// The most bytes of the current OSC string to feed to the parser.
    fn osc_limit(&self) -> usize {
        if self.buf.starts_with(b"52;") {
            MAX_CLIPBOARD_FED
        } else if is_iterm_file(&self.buf) {
            // Collected here; the parser has no use for it.
            MAX_OSC
        } else {
            MAX_OSC_FED
        }
    }

    /// Returns `(offset_after_sequence, mark)` for every mark completed in
    /// `bytes`.
    pub fn scan(&mut self, bytes: &[u8]) -> Vec<(usize, Mark)> {
        let mut out = Vec::new();
        for (i, &b) in bytes.iter().enumerate() {
            if self.skipped > 0 && matches!(b, 0x07 | 0x18 | 0x1a | 0x1b) {
                out.push((i, Mark::Skip(std::mem::take(&mut self.skipped))));
            }
            self.state = match std::mem::take(&mut self.state) {
                State::Ground => {
                    if b == 0x1b {
                        State::Esc
                    } else {
                        State::Ground
                    }
                }
                State::Esc => self.after_esc(i, b, &mut out),
                State::Osc => match b {
                    0x07 => {
                        if is_iterm_file(&self.buf) {
                            out.push((
                                i + 1,
                                Mark::Graphic(Graphic::Iterm(std::mem::take(&mut self.buf))),
                            ));
                        } else if let Some(m) = parse(&self.buf) {
                            out.push((i + 1, m));
                        }
                        State::Ground
                    }
                    0x1b => State::OscEsc,
                    0x18 | 0x1a => State::Ground,
                    _ => {
                        if self.keep(None) {
                            self.buf.push(b);
                        }
                        self.osc_len += 1;
                        if self.osc_len > self.osc_limit() {
                            self.skipped += 1;
                        }
                        State::Osc
                    }
                },
                State::Str(kind) => match b {
                    0x1b => State::StrEsc(kind),
                    // BEL doesn't end these, but CAN/SUB abort them.
                    0x18 | 0x1a => State::Ground,
                    _ => {
                        if kind == StrKind::Dcs && self.dcs == Dcs::Params {
                            self.dcs = match b {
                                b'0'..=b'9' | b';' => Dcs::Params,
                                b'q' => Dcs::Sixel,
                                _ => Dcs::Other,
                            };
                        }
                        if self.keep(Some(kind)) {
                            self.buf.push(b);
                        } else if self.buf.len() >= MAX_IMAGE {
                            // Too big: forget it, but keep skipping to ST.
                            self.buf.clear();
                            self.buf.push(0);
                        }
                        State::Str(kind)
                    }
                },
                State::StrEsc(kind) => {
                    if b == b'\\' {
                        if let Some(g) = graphic(kind, &self.buf) {
                            out.push((i + 1, Mark::Graphic(g)));
                        }
                        self.buf = Vec::new();
                        State::Ground
                    } else {
                        // ESC inside the string aborts it; this ESC starts
                        // the next sequence.
                        self.after_esc(i, b, &mut out)
                    }
                }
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
                        if is_iterm_file(&self.buf) {
                            out.push((
                                i + 1,
                                Mark::Graphic(Graphic::Iterm(std::mem::take(&mut self.buf))),
                            ));
                        } else if let Some(m) = parse(&self.buf) {
                            out.push((i + 1, m));
                        }
                        State::Ground
                    } else {
                        self.after_esc(i, b, &mut out)
                    }
                }
            };
        }
        if self.skipped > 0 {
            out.push((bytes.len(), Mark::Skip(std::mem::take(&mut self.skipped))));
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
        // A network share: looking at it (for links, suggestions) would make
        // Windows send the user's credentials to whatever server it names.
        if cfg!(windows) && (path.starts_with("//") || path.starts_with("/\\")) {
            return None;
        }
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
    fn collects_images_across_chunks() {
        let mut s = Scanner::default();
        assert!(s.scan(b"a\x1b_Ga=T;AA").is_empty());
        let m = s.scan(b"AA\x1b\\b\x1bP0;1q#1~\x1b\\");
        assert_eq!(
            m[0],
            (4, Mark::Graphic(Graphic::Kitty(b"Ga=T;AAAA".to_vec())))
        );
        assert_eq!(
            m[1].1,
            Mark::Graphic(Graphic::Sixel {
                params: b"0;1".to_vec(),
                data: b"#1~".to_vec()
            })
        );
        let big = format!("\x1b]1337;File=inline=1:{}\x07", "A".repeat(10_000));
        let m = s.scan(big.as_bytes());
        // Most of it is kept from the parser, which has no use for it.
        assert!(matches!(m[0].1, Mark::Skip(_)));
        let Mark::Graphic(Graphic::Iterm(body)) = &m[1].1 else {
            panic!()
        };
        assert_eq!(body.len(), 10_000 + 19, "image OSCs aren't cut at 4 KiB");
    }

    #[test]
    fn other_apc_and_dcs_are_skipped() {
        let mut s = Scanner::default();
        // DECRQSS, a non-kitty APC, an aborted APC; marks after them still count.
        let m = s.scan(b"\x1bP$qm\x1b\\\x1b_Xyz\x1b\\\x1b_Ga=T\x1b]133;A\x07");
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].1, Mark::PromptStart);
    }

    #[test]
    fn overlong_strings_are_skipped() {
        let mut s = Scanner::default();
        let long = "x".repeat(MAX_OSC_FED + 10);
        // `2;` counts too, so 12 bytes are over the limit.
        let m = s.scan(format!("\x1b]2;{long}").as_bytes());
        assert_eq!(m, vec![(4 + long.len(), Mark::Skip(12))]);
        let m = s.scan(b"yyy\x07\x1b]133;A\x07");
        assert_eq!(m, vec![(3, Mark::Skip(3)), (12, Mark::PromptStart)]);
        // A copied text may be longer.
        let m = s.scan(format!("\x1b]52;c;{long}\x07").as_bytes());
        assert!(m.is_empty());
    }

    #[test]
    fn stays_in_step_with_the_parser() {
        let mut s = Scanner::default();
        // Controls inside `ESC ]`, a string cut off by CAN or another ESC.
        assert_eq!(s.scan(b"\x1b\n]133;A\x07")[0].1, Mark::PromptStart);
        assert_eq!(
            s.scan(b"\x1b]2;a\x18\x1b]133;A\x07"),
            vec![(14, Mark::PromptStart)]
        );
        assert_eq!(
            s.scan(b"\x1b]2;a\x1b[2J"),
            vec![(9, Mark::ClearScreen)],
            "a new sequence ends the string"
        );
    }

    #[test]
    fn ignores_other_osc() {
        let mut s = Scanner::default();
        assert!(s.scan(b"\x1b]0;title\x07").is_empty());
    }
}
