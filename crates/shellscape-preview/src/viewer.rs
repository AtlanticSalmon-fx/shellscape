//! The preview's state and drawing, kept free of threads and I/O so it can
//! be tested directly: feed it a [`Loaded`] file and keys, get frames.

use crate::csv::CsvDoc;
use crate::image;
use crate::json::{self, Parsed};
use crate::kind::{Kind, image_format};
use crate::line::{Line, fit, pad};
use crate::log::{self, Level};
use crate::markdown;
use crate::source::{Cut, HEAD_MAX, Loaded, Meta, TAIL_MAX, human_size};
use crate::text;
use shellscape_core::{CellWidth, tail};

/// A key typed into the pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    Enter,
    Esc,
    Backspace,
    CtrlC,
    Char(char),
}

/// Keys in the bytes a terminal sends (arrows as CSI or SS3).
pub fn parse_keys(bytes: &[u8]) -> Vec<Key> {
    let mut out = Vec::new();
    let s = String::from_utf8_lossy(bytes);
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        let k = match c {
            '\x1b' => match it.peek() {
                Some('[') | Some('O') => {
                    it.next();
                    let mut params = String::new();
                    let mut fin = None;
                    for c in it.by_ref() {
                        if ('@'..='~').contains(&c) {
                            fin = Some(c);
                            break;
                        }
                        params.push(c);
                    }
                    match (fin, params.as_str()) {
                        (Some('A'), _) => Key::Up,
                        (Some('B'), _) => Key::Down,
                        (Some('C'), _) => Key::Right,
                        (Some('D'), _) => Key::Left,
                        (Some('H'), _) | (Some('~'), "1" | "7") => Key::Home,
                        (Some('F'), _) | (Some('~'), "4" | "8") => Key::End,
                        (Some('~'), "5") => Key::PageUp,
                        (Some('~'), "6") => Key::PageDown,
                        _ => continue,
                    }
                }
                _ => Key::Esc,
            },
            '\r' | '\n' => Key::Enter,
            '\x7f' | '\x08' => Key::Backspace,
            '\x03' => Key::CtrlC,
            '\x02' => Key::PageUp,   // Ctrl+B
            '\x06' => Key::PageDown, // Ctrl+F
            c if c.is_control() => continue,
            c => Key::Char(c),
        };
        out.push(k);
    }
    out
}

/// What the pane should do after a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    None,
    Quit,
    Reload,
    /// Follow mode turned on or off.
    Follow(bool),
}

enum Doc {
    Image {
        format: &'static str,
        dims: Option<(u32, u32)>,
        pending: Option<Vec<u8>>,
    },
    Markdown(String),
    Json(Parsed),
    Csv(Box<CsvDoc>),
    Log,
    Text,
    Binary(Vec<u8>),
}

enum State {
    Loading,
    Failed(String),
    Ready(Doc),
}

/// See the module docs.
pub struct Viewer {
    /// Before the path in the title bar: `web1:` for remote files.
    label: String,
    /// Shown in the title bar: `web1:/var/log/syslog`.
    pub title: String,
    state: State,
    kind: Option<Kind>,
    meta: Meta,
    cut: Cut,
    /// Source lines of text kinds.
    lines: Vec<String>,
    scroll: usize,
    /// Keep the view at the end (logs; follow mode).
    stick_bottom: bool,
    filter: String,
    /// The filter being typed.
    editing: Option<String>,
    min_level: Option<Level>,
    raw: bool,
    follow: bool,
    flash: Option<String>,
    image_id: u32,
    /// Body rows on the last frame, for paging.
    page: usize,
}

impl Viewer {
    /// A viewer for `path` (`label` = `web1:` for remote files).
    pub fn new(label: &str, path: &str) -> Self {
        Viewer {
            label: label.to_string(),
            title: format!("{label}{path}"),
            state: State::Loading,
            kind: None,
            meta: Meta::default(),
            cut: Cut::Whole,
            lines: Vec::new(),
            scroll: 0,
            stick_bottom: false,
            filter: String::new(),
            editing: None,
            min_level: None,
            raw: false,
            follow: false,
            flash: None,
            image_id: image::new_id(),
            page: 10,
        }
    }

    pub fn kind(&self) -> Option<Kind> {
        self.kind
    }

    pub fn image_id(&self) -> u32 {
        self.image_id
    }

    pub fn following(&self) -> bool {
        self.follow
    }

    pub fn failed(&mut self, msg: impl Into<String>) {
        self.state = State::Failed(msg.into());
    }

    pub fn set_flash(&mut self, msg: impl Into<String>) {
        self.flash = Some(msg.into());
    }

    /// Show a freshly read file (first load or reload).
    pub fn loaded(&mut self, f: Loaded) {
        let reload = self.kind == Some(f.kind);
        let was_bottom = self.stick_bottom;
        self.kind = Some(f.kind);
        self.meta = f.meta;
        self.cut = f.cut;
        self.title = format!("{}{}", self.label, f.path);
        let text_of = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        self.lines = match f.kind {
            Kind::Image | Kind::Binary => Vec::new(),
            _ => text::lines(&f.bytes),
        };
        let doc = match f.kind {
            Kind::Image => Doc::Image {
                format: image_format(&f.bytes).unwrap_or("图片"),
                dims: image::dimensions(&f.bytes),
                pending: Some(f.bytes),
            },
            Kind::Markdown => Doc::Markdown(text_of(&f.bytes)),
            Kind::Json => Doc::Json(json::parse(&text_of(&f.bytes), false)),
            Kind::JsonLines => Doc::Json(json::parse(&text_of(&f.bytes), true)),
            Kind::Csv(d) => match CsvDoc::parse(&text_of(&f.bytes), d) {
                Some(mut c) => {
                    if let State::Ready(Doc::Csv(old)) = &self.state {
                        c.col = old.col.min(c.table.columns.len().saturating_sub(1));
                        if let Some(s) = old.view.sort {
                            c.view.set_sort(&c.table, Some(s));
                        }
                    }
                    c.set_filter(&self.filter);
                    Doc::Csv(Box::new(c))
                }
                None => Doc::Text,
            },
            Kind::Log => Doc::Log,
            Kind::Text => Doc::Text,
            Kind::Binary => Doc::Binary(f.bytes),
        };
        self.state = State::Ready(doc);
        if !reload {
            self.scroll = 0;
            self.stick_bottom = f.kind == Kind::Log;
        } else {
            self.stick_bottom = was_bottom || self.follow;
        }
    }

    fn doc(&self) -> Option<&Doc> {
        match &self.state {
            State::Ready(d) => Some(d),
            _ => None,
        }
    }

    fn is_csv(&self) -> bool {
        matches!(self.doc(), Some(Doc::Csv(_))) && !self.raw
    }

    fn has_raw(&self) -> bool {
        matches!(
            self.doc(),
            Some(Doc::Markdown(_) | Doc::Json(_) | Doc::Csv(_))
        )
    }

    fn set_filter(&mut self, f: String) {
        if let State::Ready(Doc::Csv(c)) = &mut self.state {
            c.set_filter(&f);
        }
        self.filter = f;
        self.scroll = 0;
        self.stick_bottom = self.kind == Some(Kind::Log);
    }

    /// Handle one key.
    pub fn key(&mut self, k: Key) -> Act {
        self.flash = None;
        if let Some(buf) = &mut self.editing {
            match k {
                Key::Char(c) => buf.push(c),
                Key::Backspace => {
                    buf.pop();
                }
                Key::Enter => {
                    self.editing = None;
                    return Act::None;
                }
                Key::Esc | Key::CtrlC => {
                    self.editing = None;
                    self.set_filter(String::new());
                    return Act::None;
                }
                _ => return Act::None,
            }
            let f = buf.clone();
            self.set_filter(f);
            return Act::None;
        }
        let page = self.page.max(1);
        let is_log = self.kind == Some(Kind::Log);
        match k {
            Key::Char('q') | Key::CtrlC => return Act::Quit,
            Key::Esc => {
                if self.filter.is_empty() && self.min_level.is_none() {
                    return Act::Quit;
                }
                self.min_level = None;
                self.set_filter(String::new());
            }
            Key::Up | Key::Char('k') => self.scroll_by(-1),
            Key::Down | Key::Char('j') => self.scroll_by(1),
            Key::PageUp | Key::Char('b') => self.scroll_by(-(page as isize)),
            Key::PageDown | Key::Char(' ') => self.scroll_by(page as isize),
            Key::Home | Key::Char('g') => {
                self.scroll = 0;
                self.stick_bottom = false;
            }
            Key::End | Key::Char('G') => self.stick_bottom = true,
            Key::Char('/') => {
                if !matches!(self.doc(), Some(Doc::Image { .. } | Doc::Binary(_)) | None) {
                    self.editing = Some(self.filter.clone());
                }
            }
            Key::Char('r') => return Act::Reload,
            Key::Char('e') if is_log => self.set_level(Some(Level::Error)),
            Key::Char('w') if is_log => self.set_level(Some(Level::Warn)),
            Key::Char('i') if is_log => self.set_level(Some(Level::Info)),
            Key::Char('a') if is_log => self.set_level(None),
            Key::Char('f') if matches!(self.doc(), Some(Doc::Log | Doc::Text)) => {
                self.follow = !self.follow;
                if self.follow {
                    self.stick_bottom = true;
                }
                self.flash = Some(if self.follow {
                    "跟随：文件有新内容时自动刷新并滚到底".into()
                } else {
                    "已停止跟随".into()
                });
                return Act::Follow(self.follow);
            }
            Key::Char('v') if self.has_raw() => {
                self.raw = !self.raw;
                self.scroll = 0;
                self.flash = Some(
                    if self.raw {
                        "显示原文"
                    } else {
                        "显示排版后的样子"
                    }
                    .into(),
                );
            }
            Key::Left | Key::Char('h') => {
                if let State::Ready(Doc::Csv(c)) = &mut self.state {
                    c.move_col(-1);
                }
            }
            Key::Right | Key::Char('l') => {
                if let State::Ready(Doc::Csv(c)) = &mut self.state {
                    c.move_col(1);
                }
            }
            Key::Char('s') => {
                if self.is_csv()
                    && let State::Ready(Doc::Csv(c)) = &mut self.state
                {
                    c.sort();
                }
            }
            _ => {}
        }
        Act::None
    }

    fn set_level(&mut self, l: Option<Level>) {
        self.min_level = l;
        self.scroll = 0;
        self.stick_bottom = true;
        self.flash = Some(match l {
            Some(Level::Error) => "只看错误".into(),
            Some(l) => format!("只看{}及以上", l.label()),
            None => "显示全部级别".into(),
        });
    }

    fn scroll_by(&mut self, d: isize) {
        self.scroll = (self.scroll as isize + d).max(0) as usize;
        if d < 0 {
            self.stick_bottom = false;
        }
    }

    /// Notes about what was read, at the top.
    fn banner(&self) -> Vec<Line> {
        let size = human_size(self.meta.size);
        match self.cut {
            Cut::Whole => Vec::new(),
            Cut::Head => vec![Line::styled(
                "33",
                format!("文件有 {size}，只显示开头 {}", human_size(HEAD_MAX as u64)),
            )],
            Cut::Tail => vec![Line::styled(
                "33",
                format!("文件有 {size}，只显示最后 {}", human_size(TAIL_MAX as u64)),
            )],
        }
    }

    /// Header (kept on screen) and body lines, before wrapping.
    fn content(&self, width: usize) -> (Vec<Line>, Vec<Line>) {
        let mut head = self.banner();
        let Some(doc) = self.doc() else {
            return (head, Vec::new());
        };
        let numbered = || text::numbered(&self.lines, 1);
        let body = match doc {
            Doc::Image { .. } => Vec::new(),
            _ if self.raw => numbered(),
            Doc::Text => numbered(),
            Doc::Markdown(src) => markdown::render(src, width),
            Doc::Json(Parsed::One(v)) => json::pretty(v),
            Doc::Json(Parsed::Many(vs)) => vs.iter().map(json::compact).collect(),
            Doc::Json(Parsed::Error(msg, line)) => {
                let partial = if self.cut == Cut::Head {
                    "（文件没有读完）"
                } else {
                    ""
                };
                head.push(Line::styled(
                    "1;31",
                    format!("JSON 解析失败{partial}：{msg}，下面是原文"),
                ));
                let mut v = numbered();
                if let Some(l) = v.get_mut(line.saturating_sub(1)) {
                    l.fill = Some("48;5;52".into());
                    for s in &mut l.segs {
                        s.style = if s.style.is_empty() {
                            "48;5;52".into()
                        } else {
                            format!("{};48;5;52", s.style)
                        };
                    }
                    l.sticky = true;
                }
                v
            }
            Doc::Csv(c) => {
                let (h, b) = c.lines(width);
                head.extend(h);
                b
            }
            Doc::Log => {
                let mut v: Vec<Line> = self.lines.iter().map(|l| log::style(l)).collect();
                log::inherit_levels(&mut v);
                if let Some(min) = self.min_level {
                    v.retain(|l| l.level.is_some_and(|x| x >= min));
                }
                v
            }
            Doc::Binary(b) => {
                head.push(Line::styled(
                    "33",
                    "二进制文件，下面是开头 4 KB 的十六进制内容",
                ));
                text::hexdump(b, 4096)
            }
        };
        if self.filter.is_empty() || self.is_csv() {
            return (head, body);
        }
        let needle = self.filter.to_lowercase();
        let body = body
            .into_iter()
            .filter(|l| l.sticky || l.plain().to_lowercase().contains(&needle))
            .map(|l| l.highlight(&self.filter))
            .collect();
        (head, body)
    }

    fn hints(&self) -> String {
        let mut v: Vec<&str> = Vec::new();
        match self.doc() {
            Some(Doc::Image { .. }) => return " r 刷新 · q 关闭".into(),
            Some(Doc::Log) => v.push("e/w/i/a 级别 · f 跟随"),
            Some(Doc::Text) => v.push("f 跟随"),
            Some(Doc::Csv(_)) if !self.raw => v.push("←→ 选列 · s 排序 · v 原文"),
            Some(Doc::Markdown(_) | Doc::Json(_) | Doc::Csv(_)) => v.push("v 原文"),
            _ => {}
        }
        v.push("/ 过滤 · ↑↓ 空格 滚动 · g/G 顶/底 · r 刷新 · q 关闭");
        format!(" {}", v.join(" · "))
    }

    /// Filter/level/row summary for the footer.
    fn summary(&self, shown: usize, first: usize, last: usize) -> String {
        let mut parts = Vec::new();
        if let Some(l) = self.min_level {
            parts.push(match l {
                Level::Error => "只看错误".to_string(),
                l => format!("{}及以上", l.label()),
            });
        }
        if !self.filter.is_empty() {
            parts.push(format!("过滤“{}”", self.filter));
        }
        if self.follow {
            parts.push("跟随中".into());
        }
        let total = match self.doc() {
            Some(Doc::Csv(c)) if self.is_csv() => {
                if c.shown() == c.total() {
                    format!("{} 行数据", c.total())
                } else {
                    format!("{}/{} 行数据", c.shown(), c.total())
                }
            }
            _ if shown == 0 => "0 行".into(),
            _ => format!("{first}-{last}/{shown}"),
        };
        parts.push(total);
        parts.join(" · ")
    }

    /// One full-screen frame for a pane `cols`×`rows` (cell size in
    /// pixels, 0 if unknown, for fitting pictures).
    pub fn render(&mut self, cols: u16, rows: u16, cell: (u16, u16)) -> String {
        let width = cols.max(10) as usize;
        let height = rows.max(4) as usize;
        let mut out = String::from("\x1b[?7l\x1b[H");
        let mut screen: Vec<String> = Vec::with_capacity(height);

        // Title bar.
        let right = match (self.kind, &self.state) {
            (Some(k), State::Ready(_)) => {
                format!(" {} · {} ", k.label(), human_size(self.meta.size))
            }
            (_, State::Loading) => " 读取中… ".into(),
            _ => String::new(),
        };
        let right_w = CellWidth::width(right.as_str()).min(width / 2);
        let title = pad(&format!(" {}", self.title), width - right_w);
        screen.push(format!("\x1b[0;7m{title}{}\x1b[0m", fit(&right, right_w)));

        let mut image_place = None;
        let footer;
        match &mut self.state {
            State::Loading => {
                screen.push(format!(
                    "\x1b[90m 正在读取 {}…\x1b[0m",
                    fit(&self.title, width - 10)
                ));
                footer = " q 关闭".to_string();
            }
            State::Failed(msg) => {
                for l in Line::styled("31", format!("预览失败：{msg}")).wrap(width - 1) {
                    screen.push(format!(" {}", l.to_ansi(width - 1)));
                }
                footer = " r 重试 · q 关闭".to_string();
            }
            State::Ready(Doc::Image {
                format,
                dims,
                pending,
            }) => {
                let info = match dims {
                    Some((w, h)) => format!(" {format} · {w}×{h} 像素"),
                    None => format!(" {format} · 读不出尺寸"),
                };
                screen.push(format!("\x1b[90m{}\x1b[0m", fit(&info, width)));
                let area = (cols, rows.saturating_sub(3).max(1));
                let (off, _, r) = image::fit(*dims, area, cell);
                let mut seq = String::new();
                if let Some(data) = pending.take() {
                    seq.push_str(&image::transmit(self.image_id, &data));
                }
                seq.push_str(&image::place(self.image_id, 2, off, r));
                image_place = Some(seq);
                footer = self.hints();
            }
            State::Ready(_) => {
                let (head, body) = self.content(width);
                let head: Vec<Line> = head.iter().flat_map(|l| l.wrap(width)).collect();
                let body: Vec<Line> = body.iter().flat_map(|l| l.wrap(width)).collect();
                let avail = height - 2;
                let head_n = head.len().min(avail.saturating_sub(1));
                let body_h = avail - head_n;
                self.page = body_h.saturating_sub(1).max(1);
                let max_scroll = body.len().saturating_sub(body_h);
                if self.stick_bottom || self.scroll > max_scroll {
                    self.scroll = max_scroll;
                }
                for l in &head[..head_n] {
                    screen.push(l.to_ansi(width));
                }
                let end = (self.scroll + body_h).min(body.len());
                for l in &body[self.scroll..end] {
                    screen.push(l.to_ansi(width));
                }
                let summary = self.summary(body.len(), self.scroll + 1, end);
                footer = match &self.editing {
                    Some(_) => String::new(),
                    None => format!("{}  \x1b[0;90m{}", summary, self.hints()),
                };
            }
        }
        while screen.len() < height - 1 {
            screen.push(String::new());
        }
        screen.truncate(height - 1);
        // Where the filter is typed: the input method composes there.
        let mut caret = None;
        // Footer: the filter being typed, a message, or the key hints.
        let foot = if let Some(buf) = &self.editing {
            let label = " 过滤：";
            let hint = "  Enter 确定 · Esc 清除";
            let room = width.saturating_sub(label.width() + 1);
            let shown = tail(buf, room.saturating_sub(hint.width()).max(room.min(10)));
            let used = label.width() + shown.width();
            caret = Some(used + 1);
            let hint = fit(hint, width.saturating_sub(used + 1));
            format!("\x1b[0;1m{label}\x1b[0m{shown}\x1b[7m \x1b[0;90m{hint}")
        } else if let Some(f) = &self.flash {
            format!("\x1b[0;33m {}", fit(f, width - 1))
        } else {
            let plain = strip(&footer);
            if CellWidth::width(plain.as_str()) > width {
                format!("\x1b[0;90m{}", fit(&plain, width))
            } else {
                format!("\x1b[0;36m{footer}")
            }
        };
        screen.push(format!("{foot}\x1b[0m"));
        for (i, l) in screen.iter().enumerate() {
            out.push_str(l);
            out.push_str("\x1b[0m\x1b[K");
            if i + 1 < screen.len() {
                out.push_str("\r\n");
            }
        }
        out.push_str("\x1b[?7h");
        if let Some(p) = image_place {
            out.push_str(&p);
        }
        if let Some(col) = caret {
            out.push_str(&format!("\x1b[{height};{col}H"));
        }
        out
    }
}

/// Text without SGR sequences.
fn strip(s: &str) -> String {
    let mut out = String::new();
    let mut esc = false;
    for c in s.chars() {
        if esc {
            if c.is_ascii_alphabetic() {
                esc = false;
            }
        } else if c == '\x1b' {
            esc = true;
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, data: &[u8]) -> Loaded {
        Loaded {
            path: path.into(),
            meta: Meta {
                size: data.len() as u64,
                ..Meta::default()
            },
            kind: crate::kind::detect(path, data),
            bytes: data.to_vec(),
            cut: Cut::Whole,
        }
    }

    /// The frame as plain text rows.
    fn rows(v: &mut Viewer, cols: u16, rows: u16) -> Vec<String> {
        let f = v.render(cols, rows, (8, 16));
        let f = f.split("\x1b_G").next().unwrap().to_string();
        strip(&f)
            .split("\r\n")
            .map(|l| l.trim_end().to_string())
            .collect()
    }

    #[test]
    fn keys() {
        assert_eq!(
            parse_keys(b"j\x1b[A\x1bOB\x1b[5~\x1b[6~q\x1b\x7f\r/"),
            vec![
                Key::Char('j'),
                Key::Up,
                Key::Down,
                Key::PageUp,
                Key::PageDown,
                Key::Char('q'),
                Key::Esc,
                Key::Backspace,
                Key::Enter,
                Key::Char('/'),
            ]
        );
    }

    #[test]
    fn markdown_frame_fits() {
        let mut v = Viewer::new("", "/tmp/README.md");
        v.loaded(file(
            "/tmp/README.md",
            b"# Hello\n\nSome *text* here.\n\n- a\n- b\n",
        ));
        let r = rows(&mut v, 40, 10);
        assert_eq!(r.len(), 10);
        assert!(r[0].contains("README.md") && r[0].contains("Markdown"));
        assert_eq!(r[1], "Hello");
        assert!(r.iter().any(|l| l == "• a"));
        assert!(r[9].contains("v 原文"), "{:?}", r[9]);
        // Raw view shows the source with line numbers.
        v.key(Key::Char('v'));
        let r = rows(&mut v, 40, 10);
        assert!(r[1].ends_with("│ # Hello"), "{:?}", r[1]);
    }

    #[test]
    fn logs_start_at_the_end_and_filter_by_level_and_text() {
        let mut log = String::new();
        for i in 0..50 {
            let lvl = match i % 10 {
                0 => "ERROR",
                5 => "WARN",
                _ => "INFO",
            };
            log.push_str(&format!("2026-12-18 10:00:{:02} {lvl} event {i}\n", i));
        }
        let mut v = Viewer::new("", "app.log");
        v.loaded(file("app.log", log.as_bytes()));
        let r = rows(&mut v, 60, 8);
        assert!(r[6].contains("event 49"), "{r:?}");
        v.key(Key::Char('e'));
        let r = rows(&mut v, 60, 12);
        let shown: Vec<&String> = r[1..11].iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(shown.len(), 5, "{r:?}");
        assert!(shown.iter().all(|l| l.contains("ERROR")));
        assert!(r[11].contains("只看错误"));
        v.key(Key::Char('a'));
        v.key(Key::Char('/'));
        for c in "event 4".chars() {
            v.key(Key::Char(c));
        }
        v.key(Key::Enter);
        let r = rows(&mut v, 60, 20);
        let shown: Vec<&String> = r[1..19].iter().filter(|l| !l.is_empty()).collect();
        // event 4 and 40..49
        assert_eq!(shown.len(), 11, "{r:?}");
        assert!(r[19].contains("过滤“event 4”"));
        // Esc clears the filter, a second Esc closes.
        assert_eq!(v.key(Key::Esc), Act::None);
        assert_eq!(v.key(Key::Esc), Act::Quit);
    }

    #[test]
    fn json_pretty_and_errors() {
        let mut v = Viewer::new("", "a.json");
        v.loaded(file("a.json", br#"{"name":"x","list":[1,2]}"#));
        let r = rows(&mut v, 40, 10);
        assert_eq!(r[1], "{");
        assert_eq!(r[2], "  \"name\": \"x\",");
        let mut v = Viewer::new("", "b.json");
        v.loaded(file("b.json", b"{\n  \"a\": 1,\n  oops\n}"));
        let r = rows(&mut v, 60, 10);
        assert!(r[1].contains("JSON 解析失败"), "{r:?}");
        assert!(r.iter().any(|l| l.contains("3 │   oops")), "{r:?}");
    }

    #[test]
    fn csv_table_sorts() {
        let mut v = Viewer::new("", "p.csv");
        v.loaded(file("p.csv", b"name,age\nbob,30\namy,4\n"));
        let r = rows(&mut v, 40, 8);
        assert!(r[1].contains("name") && r[1].contains("age"), "{r:?}");
        assert!(r[3].contains("bob"));
        v.key(Key::Right);
        v.key(Key::Char('s'));
        let r = rows(&mut v, 40, 8);
        assert!(r[1].contains("age ▼"));
        assert!(r[3].contains("bob"), "{r:?}");
        v.key(Key::Char('s'));
        let r = rows(&mut v, 40, 8);
        assert!(r[1].contains("age ▲"));
        assert!(r[3].contains("amy"), "{r:?}");
        assert!(r[7].contains("2 行数据"));
    }

    #[test]
    fn images_are_placed() {
        use base64::Engine;
        let png = base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==")
            .unwrap();
        let mut v = Viewer::new("", "dot.png");
        v.loaded(file("dot.png", &png));
        let f = v.render(40, 10, (8, 16));
        assert!(f.contains("a=t,f=100"));
        assert!(f.contains("a=p,i="));
        assert!(strip(&f).contains("PNG · 1×1 像素"));
        // Sent once; placed every frame.
        let f = v.render(40, 10, (8, 16));
        assert!(!f.contains("a=t,"));
        assert!(f.contains("a=p,i="));
    }

    #[test]
    fn rows_never_overflow() {
        let long = "x".repeat(300) + " 中文" + &"y ".repeat(100);
        for (name, data) in [
            ("t.txt", long.as_bytes().to_vec()),
            (
                "t.md",
                format!("# {long}\n\n> {long}\n\n```\n{long}\n```").into_bytes(),
            ),
            ("t.log", format!("10:00:00 ERROR {long}\n").into_bytes()),
            ("t.bin", vec![0u8, 1, 2, 3, 255]),
        ] {
            let mut v = Viewer::new("", name);
            v.loaded(file(name, &data));
            for w in [10u16, 23, 80] {
                for row in rows(&mut v, w, 12) {
                    assert!(
                        CellWidth::width(row.as_str()) <= w as usize,
                        "{name} at {w}: {row:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn typing_a_long_filter_shows_its_end_and_leaves_the_cursor_there() {
        let mut v = Viewer::new("", "a.log");
        v.loaded(file("a.log", "10:00:00 INFO 好\n".as_bytes()));
        for c in format!("/{}结尾", "连接超时".repeat(10)).chars() {
            v.key(Key::Char(c));
        }
        let f = v.render(40, 6, (8, 16));
        let foot = f.rsplit("\r\n").next().unwrap();
        assert!(foot.contains("结尾\x1b[7m \x1b[0;90m"), "{foot:?}");
        assert!(strip(foot).width() <= 40, "{foot:?}");
        let col = 1 + strip(foot).split("结尾").next().unwrap().width() + 4;
        assert!(foot.ends_with(&format!("\x1b[6;{col}H")), "{foot:?}");
    }

    #[test]
    fn failures_and_loading() {
        let mut v = Viewer::new("", "x");
        assert!(rows(&mut v, 40, 6)[1].contains("正在读取"));
        v.failed("文件不存在");
        let r = rows(&mut v, 40, 6);
        assert!(r[1].contains("预览失败：文件不存在"));
        assert!(r[5].contains("r 重试"));
    }
}
