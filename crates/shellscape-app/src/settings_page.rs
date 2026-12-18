//! The settings page: a full-pane view with clickable controls, so the
//! common settings (theme, font, window, input, shortcuts) can be changed
//! without opening config.toml. Every control writes the file (comments
//! kept) and the change shows at once.
//!
//! Layout: title bar, a strip of categories, the settings of the chosen
//! category (label, then its control), and a hint line at the bottom.
//! Controls: segmented choices (`开 | 关`), steppers (`− 15 +`), cyclers
//! (`◀ Dracula ▶`) with a "全部…" button that opens the searchable list,
//! and shortcut buttons that record the next key combination pressed.

use shellscape_config::edit::Value;
use shellscape_config::{Binding, Config};
use shellscape_core::{CellFlags, Rgb, ScreenSnapshot, Theme};
use unicode_width::UnicodeWidthStr;
use winit::event::KeyEvent;
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};

use crate::overlay;
use crate::settings::{self, Kind};
use crate::shortcuts::{self, Bound, Combo, Keymap};

pub(crate) const BAR_BG: Rgb = Rgb::new(0x30, 0x34, 0x3c);
pub(crate) const HEAD_BG: Rgb = Rgb::new(0x26, 0x29, 0x30);
pub(crate) const SEL_BG: Rgb = Rgb::new(0x2f, 0x4a, 0x6e);
pub(crate) const FG: Rgb = Rgb::new(0xe6, 0xe6, 0xe6);
pub(crate) const DIM: Rgb = Rgb::new(0x9a, 0xa0, 0xa8);
pub(crate) const ACCENT: Rgb = Rgb::new(0x8c, 0xc8, 0xff);
pub(crate) const BUTTON_BG: Rgb = Rgb::new(0x3c, 0x42, 0x4c);
pub(crate) const PAGE_BG: Rgb = Rgb::new(0x1c, 0x1f, 0x24);

/// Categories and the settings in each (keys from `settings`); the last
/// category, 快捷键, lists [`BINDINGS`].
const SECTIONS: &[(&str, &[&str])] = &[
    (
        "外观",
        &[
            "colors.scheme",
            "accessibility.high_contrast",
            "window.padding",
        ],
    ),
    ("字体", &["font.family", "font.size", "font.line_height"]),
    (
        "窗口",
        &[
            "window.restore_session",
            "window.hotkey",
            "window.dropdown",
            "sidebar.show",
            "sidebar.open_tools",
        ],
    ),
    (
        "输入",
        &["shell.suggestions", "shell.completion_menu", "scrollback"],
    ),
];
const SHORTCUTS_TITLE: &str = "快捷键";

/// Shortcuts offered on the page: (action config name, label).
const BINDINGS: &[(&str, &str)] = &[
    ("palette", "命令面板"),
    ("settings", "设置"),
    ("new-tab", "新建标签页"),
    ("close", "关闭面板或标签页"),
    ("next-tab", "下一个标签页"),
    ("prev-tab", "上一个标签页"),
    ("split-right", "左右分屏"),
    ("split-down", "上下分屏"),
    ("find", "查找"),
    ("history", "历史命令"),
    ("table", "表格视图"),
    ("copy", "复制"),
    ("paste", "粘贴"),
    ("clear", "清屏"),
    ("font-bigger", "放大字号"),
    ("font-smaller", "缩小字号"),
];

/// Widest the content gets on a big window.
const MAX_WIDTH: usize = 78;
/// Labels of shortcut rows are padded to this width.
const BINDING_LABEL: usize = 18;

/// A key for the page (from the keyboard, or a test script).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageKey {
    Up,
    Down,
    Left,
    Right,
    /// Enter or Space: toggle, or open the list / start recording.
    Enter,
    Tab,
    BackTab,
    Esc,
    /// A key combination (only used while recording a shortcut).
    Combo(Combo),
}

impl PageKey {
    pub fn from_event(event: &KeyEvent, mods: ModifiersState, recording: bool) -> Option<Self> {
        if recording {
            if event.logical_key == Key::Named(NamedKey::Escape) && mods.is_empty() {
                return Some(Self::Esc);
            }
            let PhysicalKey::Code(code) = event.physical_key else {
                return None;
            };
            if is_modifier(code) {
                return None;
            }
            return Some(Self::Combo(Combo {
                key: code,
                mods: mods.into(),
            }));
        }
        if !(mods.is_empty() || mods == ModifiersState::SHIFT) {
            return None;
        }
        Some(match &event.logical_key {
            Key::Named(NamedKey::ArrowUp) => Self::Up,
            Key::Named(NamedKey::ArrowDown) => Self::Down,
            Key::Named(NamedKey::ArrowLeft) => Self::Left,
            Key::Named(NamedKey::ArrowRight) => Self::Right,
            Key::Named(NamedKey::Enter | NamedKey::Space) => Self::Enter,
            Key::Named(NamedKey::Tab) if mods.shift_key() => Self::BackTab,
            Key::Named(NamedKey::Tab) => Self::Tab,
            Key::Named(NamedKey::Escape) => Self::Esc,
            _ => return None,
        })
    }

    /// `up`, `down`, `left`, `right`, `enter`, `space`, `tab`, `backtab`,
    /// `esc`, or a combination such as `ctrl+alt+k`.
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name.trim() {
            "up" => Self::Up,
            "down" => Self::Down,
            "left" => Self::Left,
            "right" => Self::Right,
            "enter" | "space" => Self::Enter,
            "tab" => Self::Tab,
            "backtab" => Self::BackTab,
            "esc" => Self::Esc,
            other => Self::Combo(shortcuts::parse_combo(other).ok()?),
        })
    }
}

fn is_modifier(code: KeyCode) -> bool {
    use KeyCode::*;
    matches!(
        code,
        ShiftLeft
            | ShiftRight
            | ControlLeft
            | ControlRight
            | AltLeft
            | AltRight
            | SuperLeft
            | SuperRight
            | Meta
            | Hyper
            | Fn
            | CapsLock
    )
}

/// What the app should do after a key or click.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Ignored,
    Redraw,
    Close,
    /// Write this setting.
    Set(&'static str, Value),
    /// Open the searchable list of choices for a setting.
    Open(&'static str),
    OpenFile,
    /// Change `[keybindings]` (see `edit::set_keybindings`), then show
    /// the note.
    Keybindings(Vec<(String, Option<String>)>, String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Row {
    Setting(&'static str),
    /// Index into [`BINDINGS`].
    Binding(usize),
}

#[derive(Debug, Clone, PartialEq)]
enum Op {
    Set(Value),
    Open,
    Record,
    Reset,
}

#[derive(Debug, Clone, PartialEq)]
enum Hit {
    Section(usize),
    /// An operation on a row (by index in the section).
    Row(usize, Op),
    File,
    Close,
}

/// A piece of a line: text with colors and what clicking it does.
struct Span {
    text: String,
    fg: Rgb,
    bg: Option<Rgb>,
    bold: bool,
    hit: Option<Hit>,
}

impl Span {
    fn text(text: impl Into<String>, fg: Rgb) -> Self {
        Self {
            text: text.into(),
            fg,
            bg: None,
            bold: false,
            hit: None,
        }
    }

    fn button(text: impl Into<String>, on: bool, hit: Hit) -> Self {
        Self {
            text: format!(" {} ", text.into()),
            fg: if on { FG } else { DIM },
            bg: Some(if on { SEL_BG } else { BUTTON_BG }),
            bold: on,
            hit: Some(hit),
        }
    }

    fn bold(mut self) -> Self {
        self.bold = true;
        self
    }
}

struct BindingInfo {
    /// Current shortcut as shown in menus; `None` = not bound.
    shown: Option<String>,
    /// The user changed it in `[keybindings]`.
    customized: bool,
}

pub struct SettingsPage {
    section: usize,
    focus: usize,
    scroll: usize,
    /// Keep the focused row in view on the next draw.
    follow: bool,
    /// Recording a new shortcut for this row of [`BINDINGS`].
    recording: Option<usize>,
    flash: Option<String>,
    config: Config,
    mac: bool,
    fonts: Vec<String>,
    bindings: Vec<BindingInfo>,
    /// Where the clickable spans were last drawn: (row, start col, end col).
    hits: Vec<(usize, usize, usize, Hit)>,
}

impl SettingsPage {
    pub fn new(config: &Config, keys: &Keymap, mac: bool, fonts: Vec<String>) -> Self {
        let mut page = Self {
            section: 0,
            focus: 0,
            scroll: 0,
            follow: true,
            recording: None,
            flash: None,
            config: config.clone(),
            mac,
            fonts,
            bindings: Vec::new(),
            hits: Vec::new(),
        };
        page.refresh(config, keys);
        page
    }

    /// Show the config as it is now (after a change was applied).
    pub fn refresh(&mut self, config: &Config, keys: &Keymap) {
        self.config = config.clone();
        self.bindings = BINDINGS
            .iter()
            .map(|(name, _)| {
                let action = shortcuts::action_by_name(name).expect("known action");
                BindingInfo {
                    shown: keys.accelerator(action),
                    customized: !rebind(&self.config, self.mac, name, None).is_empty(),
                }
            })
            .collect();
        self.recording = None;
    }

    pub fn set_flash(&mut self, text: impl Into<String>) {
        self.flash = Some(text.into());
    }

    pub fn recording(&self) -> bool {
        self.recording.is_some()
    }

    /// For logs and tests: "外观 row 0", "快捷键 row 3 recording".
    pub fn describe(&self) -> String {
        format!(
            "{} row {}{}",
            self.section_title(self.section),
            self.focus,
            if self.recording.is_some() {
                " recording"
            } else {
                ""
            }
        )
    }

    fn section_count() -> usize {
        SECTIONS.len() + 1
    }

    fn section_title(&self, i: usize) -> &'static str {
        SECTIONS.get(i).map_or(SHORTCUTS_TITLE, |(t, _)| t)
    }

    fn rows(&self) -> Vec<Row> {
        match SECTIONS.get(self.section) {
            Some((_, keys)) => keys.iter().map(|k| Row::Setting(k)).collect(),
            None => (0..BINDINGS.len()).map(Row::Binding).collect(),
        }
    }

    pub fn scroll_by(&mut self, lines: i32) {
        self.follow = false;
        self.scroll = (self.scroll as i64 - lines as i64).max(0) as usize;
    }

    pub fn key(&mut self, key: PageKey) -> Outcome {
        self.flash = None;
        if let Some(i) = self.recording {
            return match key {
                PageKey::Esc => {
                    self.recording = None;
                    Outcome::Redraw
                }
                PageKey::Combo(c) => self.record(i, c),
                _ => Outcome::Ignored,
            };
        }
        let n = self.rows().len();
        match key {
            PageKey::Esc => Outcome::Close,
            PageKey::Tab | PageKey::BackTab => {
                let count = Self::section_count();
                let step = if key == PageKey::Tab { 1 } else { count - 1 };
                self.select_section((self.section + step) % count);
                Outcome::Redraw
            }
            PageKey::Up | PageKey::Down => {
                self.focus = if key == PageKey::Up {
                    self.focus.saturating_sub(1)
                } else {
                    (self.focus + 1).min(n.saturating_sub(1))
                };
                self.follow = true;
                Outcome::Redraw
            }
            PageKey::Left | PageKey::Right => {
                let dir = if key == PageKey::Left { -1 } else { 1 };
                match self.adjust(self.focus, dir) {
                    Some(op) => self.apply(self.focus, op),
                    None => Outcome::Ignored,
                }
            }
            PageKey::Enter => match self.activate(self.focus) {
                Some(op) => self.apply(self.focus, op),
                None => Outcome::Ignored,
            },
            PageKey::Combo(_) => Outcome::Ignored,
        }
    }

    pub fn click(&mut self, col: u16, row: u16) -> Outcome {
        self.flash = None;
        let (col, row) = (col as usize, row as usize);
        let Some(hit) = self
            .hits
            .iter()
            .find(|(r, a, b, _)| *r == row && (*a..*b).contains(&col))
            .map(|(_, _, _, h)| h.clone())
        else {
            return Outcome::Ignored;
        };
        self.recording = None;
        match hit {
            Hit::Close => Outcome::Close,
            Hit::File => Outcome::OpenFile,
            Hit::Section(i) => {
                self.select_section(i);
                Outcome::Redraw
            }
            Hit::Row(i, op) => {
                self.focus = i;
                self.apply(i, op)
            }
        }
    }

    fn select_section(&mut self, i: usize) {
        self.section = i;
        self.focus = 0;
        self.scroll = 0;
        self.follow = true;
        self.recording = None;
    }

    fn apply(&mut self, i: usize, op: Op) -> Outcome {
        let row = self.rows().get(i).copied();
        match (row, op) {
            (Some(Row::Setting(key)), Op::Set(v)) => Outcome::Set(key, v),
            (Some(Row::Setting(key)), Op::Open) => Outcome::Open(key),
            (Some(Row::Binding(b)), Op::Record) => {
                self.recording = Some(b);
                Outcome::Redraw
            }
            (Some(Row::Binding(b)), Op::Reset) => {
                let name = BINDINGS[b].0;
                Outcome::Keybindings(
                    rebind(&self.config, self.mac, name, None),
                    format!("「{}」已恢复默认快捷键", BINDINGS[b].1),
                )
            }
            _ => Outcome::Ignored,
        }
    }

    /// A combination pressed while recording a shortcut for row `b`.
    fn record(&mut self, b: usize, combo: Combo) -> Outcome {
        let m = combo.mods;
        let fkey = format!("{:?}", combo.key)
            .strip_prefix('F')
            .is_some_and(|n| n.parse::<u8>().is_ok());
        let Some(label) = shortcuts::combo_label(combo) else {
            self.flash = Some("这个键不能用作快捷键，请换一个（Esc 取消）".into());
            return Outcome::Redraw;
        };
        if !(m.cmd || m.ctrl || m.alt || fkey) {
            let hint = if self.mac {
                "Cmd、Ctrl 或 Option"
            } else {
                "Ctrl 或 Alt"
            };
            self.flash = Some(format!("快捷键需要配合 {hint}（Esc 取消）"));
            return Outcome::Redraw;
        }
        self.recording = None;
        let (name, title) = BINDINGS[b];
        let combo_str = label.to_ascii_lowercase();
        let mut note = format!("「{title}」的快捷键改为 {label}");
        let keys = Keymap::new(self.mac, &self.config.keybindings, &mut Vec::new());
        if let Some(Bound::Action(old)) = keys.get(&combo)
            && shortcuts::action_name(*old) != Some(name)
        {
            let old_name = shortcuts::action_name(*old).unwrap_or("");
            let old_title = BINDINGS
                .iter()
                .find(|(n, _)| *n == old_name)
                .map_or(old_name, |(_, t)| t);
            note.push_str(&format!("（原来是「{old_title}」的快捷键）"));
        }
        Outcome::Keybindings(rebind(&self.config, self.mac, name, Some(&combo_str)), note)
    }

    /// The setting's current value as TOML.
    fn value(&self, key: &str) -> Option<toml::Value> {
        settings::current(&self.config, key)
    }

    /// What ← / → (`dir` -1 / 1) does on row `i`.
    fn adjust(&self, i: usize, dir: i32) -> Option<Op> {
        let Row::Setting(key) = *self.rows().get(i)? else {
            return None;
        };
        let s = settings::find(key)?;
        let now = self.value(key);
        Some(match s.kind {
            Kind::Toggle => Op::Set(Value::Bool(dir > 0)),
            Kind::Float(presets) => {
                let cur = now.as_ref().and_then(toml::Value::as_float)?;
                Op::Set(Value::Float(step(presets, cur, dir)?))
            }
            Kind::Int(presets) => {
                let cur = now.as_ref().and_then(toml::Value::as_integer)?;
                let all: Vec<f64> = presets.iter().map(|p| *p as f64).collect();
                Op::Set(Value::Int(step(&all, cur as f64, dir)? as i64))
            }
            Kind::Choice(opts) => {
                let names: Vec<Option<&str>> = opts.iter().map(|(v, _)| Some(*v)).collect();
                let cur = now.as_ref().and_then(toml::Value::as_str);
                Op::Set(cycle_value(&names, cur, dir))
            }
            Kind::Hotkey => {
                let names: Vec<Option<&str>> = std::iter::once(None)
                    .chain(settings::HOTKEYS.iter().map(|h| Some(*h)))
                    .collect();
                let cur = now.as_ref().and_then(toml::Value::as_str);
                Op::Set(cycle_value(&names, cur, dir))
            }
            Kind::Scheme | Kind::FontFamily => {
                let list: Vec<&str> = if s.kind == Kind::Scheme {
                    shellscape_config::schemes::names().collect()
                } else {
                    self.fonts.iter().map(String::as_str).collect()
                };
                let names: Vec<Option<&str>> = std::iter::once(None)
                    .chain(list.into_iter().map(Some))
                    .collect();
                let cur = now.as_ref().and_then(toml::Value::as_str);
                Op::Set(cycle_value(&names, cur, dir))
            }
        })
    }

    /// What Enter / Space does on row `i`.
    fn activate(&self, i: usize) -> Option<Op> {
        match *self.rows().get(i)? {
            Row::Binding(_) => Some(Op::Record),
            Row::Setting(key) => {
                let s = settings::find(key)?;
                match s.kind {
                    Kind::Toggle => {
                        let on = matches!(self.value(key), Some(toml::Value::Boolean(true)));
                        Some(Op::Set(Value::Bool(!on)))
                    }
                    Kind::Choice(_) => self.adjust(i, 1),
                    Kind::Scheme | Kind::FontFamily | Kind::Hotkey => Some(Op::Open),
                    Kind::Float(_) | Kind::Int(_) => self.adjust(i, 1),
                }
            }
        }
    }

    /// The lines of the content area, each with the row it belongs to.
    fn lines(&self) -> Vec<(usize, Vec<Span>)> {
        let mut out = Vec::new();
        for (i, row) in self.rows().into_iter().enumerate() {
            let focused = i == self.focus;
            match row {
                Row::Setting(key) => {
                    let Some(s) = settings::find(key) else {
                        continue;
                    };
                    let mark = if focused { "▸ " } else { "  " };
                    out.push((
                        i,
                        vec![
                            Span::text(mark, ACCENT),
                            Span::text(s.label, if focused { ACCENT } else { FG }).bold(),
                        ],
                    ));
                    let mut control = vec![Span::text("  ", FG)];
                    control.extend(self.control(i, s));
                    out.push((i, control));
                    if s.kind == Kind::Scheme
                        && let Some(swatch) = self.swatch()
                    {
                        out.push((i, swatch));
                    }
                    out.push((i, Vec::new()));
                }
                Row::Binding(b) => {
                    let (_, title) = BINDINGS[b];
                    let info = &self.bindings[b];
                    let mark = if focused { "▸ " } else { "  " };
                    let pad = BINDING_LABEL.saturating_sub(title.width());
                    let mut line = vec![
                        Span::text(mark, ACCENT),
                        Span::text(
                            format!("{title}{}", " ".repeat(pad)),
                            if focused { ACCENT } else { FG },
                        ),
                    ];
                    if self.recording == Some(b) {
                        line.push(Span::button(
                            "请按下新的组合键…  Esc 取消",
                            true,
                            Hit::Row(i, Op::Record),
                        ));
                    } else {
                        let shown = info.shown.clone().unwrap_or_else(|| "未设置".into());
                        line.push(Span::button(shown, false, Hit::Row(i, Op::Record)));
                        if info.customized {
                            line.push(Span::text("  ", FG));
                            line.push(Span::button("恢复默认", false, Hit::Row(i, Op::Reset)));
                        }
                    }
                    out.push((i, line));
                }
            }
        }
        out
    }

    /// The clickable control of a setting.
    fn control(&self, i: usize, s: &settings::Setting) -> Vec<Span> {
        let now = self.value(s.key);
        let mut out = Vec::new();
        let gap = || Span::text(" ", FG);
        match s.kind {
            Kind::Toggle => {
                let on = matches!(now, Some(toml::Value::Boolean(true)));
                out.push(Span::button(
                    "开",
                    on,
                    Hit::Row(i, Op::Set(Value::Bool(true))),
                ));
                out.push(gap());
                out.push(Span::button(
                    "关",
                    !on,
                    Hit::Row(i, Op::Set(Value::Bool(false))),
                ));
            }
            Kind::Choice(opts) => {
                let cur = now.as_ref().and_then(toml::Value::as_str);
                for (n, (v, label)) in opts.iter().enumerate() {
                    if n > 0 {
                        out.push(gap());
                    }
                    let hit = Hit::Row(i, Op::Set(Value::Str((*v).to_owned())));
                    out.push(Span::button(*label, cur == Some(*v), hit));
                }
            }
            Kind::Float(_) | Kind::Int(_) => {
                let minus = self.adjust(i, -1);
                let plus = self.adjust(i, 1);
                out.push(stepper("−", minus, i));
                out.push(Span::text(format!("  {:^6}  ", settings::show(now.as_ref())), FG).bold());
                out.push(stepper("+", plus, i));
            }
            Kind::Scheme | Kind::FontFamily | Kind::Hotkey => {
                let shown = match (&now, s.kind) {
                    (None, Kind::Scheme) => "默认配色".to_owned(),
                    (None, Kind::FontFamily) => "系统默认等宽字体".to_owned(),
                    (None, _) => "不使用".to_owned(),
                    (Some(v), _) => settings::show(Some(v)),
                };
                if let Some(op) = self.adjust(i, -1) {
                    out.push(Span::button("◀", false, Hit::Row(i, op)));
                }
                out.push(Span::text(format!("  {shown}  "), FG).bold());
                if let Some(op) = self.adjust(i, 1) {
                    out.push(Span::button("▶", false, Hit::Row(i, op)));
                }
                out.push(Span::text("   ", FG));
                let more = match s.kind {
                    Kind::Scheme => "全部配色…",
                    Kind::FontFamily => "全部字体…",
                    _ => "自定义…",
                };
                out.push(Span::button(more, false, Hit::Row(i, Op::Open)));
            }
        }
        out
    }

    /// A preview of the chosen color scheme: sample text on its
    /// background, then its eight normal colors.
    fn swatch(&self) -> Option<Vec<Span>> {
        let theme = match self.value("colors.scheme") {
            Some(toml::Value::String(name)) => shellscape_config::schemes::find(&name)?.1,
            _ => Theme::default(),
        };
        let mut out = vec![
            Span::text("  ", FG),
            Span {
                text: " ~ $ ls ".into(),
                fg: theme.foreground,
                bg: Some(theme.background),
                bold: false,
                hit: None,
            },
        ];
        for c in &theme.ansi[..8] {
            out.push(Span {
                text: "  ".into(),
                fg: *c,
                bg: Some(*c),
                bold: false,
                hit: None,
            });
        }
        out.push(Span {
            text: " ".into(),
            fg: theme.foreground,
            bg: Some(theme.background),
            bold: false,
            hit: None,
        });
        Some(out)
    }

    pub fn draw(&mut self, snap: &mut ScreenSnapshot) {
        let (cols, rows) = (snap.cols as usize, snap.rows as usize);
        self.hits.clear();
        if cols < 20 || rows < 6 {
            return;
        }
        snap.cursor.visible = false;
        for r in 0..rows {
            fill(snap, r, 0, cols, PAGE_BG);
        }
        let plain = CellFlags::default();
        let bold = CellFlags {
            bold: true,
            ..plain
        };

        // Title bar: "⚙ 设置           配置文件  关闭 Esc".
        fill(snap, 0, 0, cols, BAR_BG);
        let x = put(snap, 0, 1, "⚙ ", ACCENT, bold, BAR_BG);
        put(snap, 0, x, "设置", FG, bold, BAR_BG);
        let close = " 关闭 Esc ";
        let file = " 打开配置文件 ";
        let close_at = cols.saturating_sub(close.width() + 1);
        let file_at = close_at.saturating_sub(file.width() + 1);
        if file_at > x + 6 {
            let end = put(snap, 0, file_at, file, DIM, plain, BUTTON_BG);
            self.hits.push((0, file_at, end, Hit::File));
        }
        let end = put(snap, 0, close_at, close, DIM, plain, BUTTON_BG);
        self.hits.push((0, close_at, end, Hit::Close));

        // Categories.
        fill(snap, 1, 0, cols, HEAD_BG);
        let width = cols.min(MAX_WIDTH);
        let left = (cols - width) / 2 + 1;
        let mut x = left;
        for i in 0..Self::section_count() {
            let title = format!(" {} ", self.section_title(i));
            let on = i == self.section;
            let (fg, bg, f) = if on {
                (FG, SEL_BG, bold)
            } else {
                (DIM, HEAD_BG, plain)
            };
            let end = put(snap, 1, x, &title, fg, f, bg);
            self.hits.push((1, x, end, Hit::Section(i)));
            x = end + 1;
        }

        // Content, scrolled to keep the focused row in view.
        let top = 3;
        let body = rows.saturating_sub(top + 1).max(1);
        let lines = self.lines();
        if self.follow {
            let first = lines
                .iter()
                .position(|(r, _)| *r == self.focus)
                .unwrap_or(0);
            let last = lines
                .iter()
                .rposition(|(r, _)| *r == self.focus)
                .unwrap_or(0);
            if first < self.scroll {
                self.scroll = first;
            } else if last >= self.scroll + body {
                self.scroll = (last + 1).saturating_sub(body).min(first);
            }
            self.follow = false;
        }
        self.scroll = self.scroll.min(lines.len().saturating_sub(body));
        for (n, (_, spans)) in lines.iter().skip(self.scroll).take(body).enumerate() {
            let row = top + n;
            let mut x = left;
            for s in spans {
                let f = if s.bold { bold } else { plain };
                let end = put(snap, row, x, &s.text, s.fg, f, s.bg.unwrap_or(PAGE_BG));
                if let Some(h) = &s.hit {
                    self.hits.push((row, x, end, h.clone()));
                }
                x = end;
            }
        }

        // Hint line (or the last message).
        let last = rows - 1;
        fill(snap, last, 0, cols, HEAD_BG);
        let (text, fg) = match &self.flash {
            Some(f) => (f.clone(), ACCENT),
            None if self.recording.is_some() => ("按下新的组合键；Esc 取消".to_owned(), DIM),
            None => (
                "点击即可修改，立即生效 · ↑↓ 选择 · ←→ 调整 · 回车 打开 · Tab 切换分类".to_owned(),
                DIM,
            ),
        };
        put(snap, last, 1, &text, fg, plain, HEAD_BG);
    }
}

fn stepper(label: &str, op: Option<Op>, i: usize) -> Span {
    match op {
        Some(op) => Span::button(label, false, Hit::Row(i, op)),
        None => Span {
            text: format!(" {label} "),
            fg: BUTTON_BG,
            bg: Some(HEAD_BG),
            bold: false,
            hit: None,
        },
    }
}

/// The next preset above (`dir` > 0) or below `cur`.
fn step(presets: &[f64], cur: f64, dir: i32) -> Option<f64> {
    const EPS: f64 = 1e-6;
    if dir > 0 {
        presets.iter().copied().find(|p| *p > cur + EPS)
    } else {
        presets.iter().rev().copied().find(|p| *p < cur - EPS)
    }
}

/// The value after (or before) `cur` in `names`, wrapping around; a `None`
/// entry means "unset" (the default).
fn cycle_value(names: &[Option<&str>], cur: Option<&str>, dir: i32) -> Value {
    let n = names.len();
    let at = names
        .iter()
        .position(|v| match (v, cur) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            (None, None) => true,
            _ => false,
        })
        .unwrap_or(0);
    let next = (at as i64 + dir as i64).rem_euclid(n as i64) as usize;
    match names[next] {
        Some(v) => Value::Str(v.to_owned()),
        None => Value::Unset,
    }
}

/// The `[keybindings]` changes that give `name` the shortcut `new` (and
/// only that one), or with `None` put its built-in shortcuts back.
/// Empty when there is nothing to change.
pub fn rebind(
    config: &Config,
    mac: bool,
    name: &str,
    new: Option<&str>,
) -> Vec<(String, Option<String>)> {
    let Some(action) = shortcuts::action_by_name(name) else {
        return Vec::new();
    };
    let parse = |s: &str| shortcuts::parse_combo(s).ok();
    let defaults = shortcuts::default_combos(mac, action);
    let default_combos: Vec<Combo> = defaults.iter().filter_map(|d| parse(d)).collect();
    let new_combo = new.and_then(parse);
    let mut out = Vec::new();
    for (k, b) in &config.keybindings {
        let combo = parse(k);
        let mine = *b == Binding::Action(name.to_owned());
        let unbound_default = *b == Binding::Action("none".into())
            && combo.is_some_and(|c| default_combos.contains(&c));
        let taken = new_combo.is_some() && combo == new_combo;
        if mine || unbound_default || taken {
            out.push((k.clone(), None));
        }
    }
    if let (Some(new), Some(new_combo)) = (new, new_combo) {
        for (d, c) in defaults.iter().zip(&default_combos) {
            if *c != new_combo {
                out.push((d.clone(), Some("none".into())));
            }
        }
        out.push((new.to_owned(), Some(name.to_owned())));
    }
    out
}

pub(crate) fn fill(snap: &mut ScreenSnapshot, row: usize, col: usize, width: usize, bg: Rgb) {
    let cols = snap.cols as usize;
    let base = row * cols;
    for c in &mut snap.cells[base + col.min(cols)..base + (col + width).min(cols)] {
        c.ch = ' ';
        c.bg = bg;
        c.flags = CellFlags::default();
    }
}

/// Text on a colored background. Returns the column after it.
pub(crate) fn put(
    snap: &mut ScreenSnapshot,
    row: usize,
    col: usize,
    text: &str,
    fg: Rgb,
    flags: CellFlags,
    bg: Rgb,
) -> usize {
    let cols = snap.cols as usize;
    if col >= cols {
        return col;
    }
    let end = overlay::put_text_with(snap, row as u16, col as u16, text, fg, flags, |_, _| {});
    let base = row * cols;
    for c in &mut snap.cells[base + col..base + end.min(cols)] {
        c.bg = bg;
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shortcuts::Action;

    fn page(config: &Config) -> SettingsPage {
        let keys = Keymap::new(true, &config.keybindings, &mut Vec::new());
        SettingsPage::new(config, &keys, true, vec!["Menlo".into(), "Monaco".into()])
    }

    fn snapshot(cols: u16, rows: u16) -> ScreenSnapshot {
        let blank = shellscape_core::ScreenCell {
            ch: ' ',
            fg: Default::default(),
            bg: Default::default(),
            flags: Default::default(),
        };
        ScreenSnapshot {
            cols,
            rows,
            cells: vec![blank; cols as usize * rows as usize],
            ..Default::default()
        }
    }

    fn row_text(snap: &ScreenSnapshot, row: usize) -> String {
        let cols = snap.cols as usize;
        snap.cells[row * cols..(row + 1) * cols]
            .iter()
            .filter(|c| !c.flags.wide_spacer)
            .map(|c| c.ch)
            .collect()
    }

    /// Click the first span on screen whose text contains `label`.
    fn click(p: &mut SettingsPage, snap: &mut ScreenSnapshot, label: &str) -> Outcome {
        p.draw(snap);
        for r in 0..snap.rows as usize {
            let text = row_text(snap, r);
            if let Some(byte) = text.find(label) {
                let col = text[..byte].width() + 1;
                return p.click(col as u16, r as u16);
            }
        }
        panic!("{label:?} not on screen");
    }

    #[test]
    fn every_setting_is_on_the_page() {
        for s in settings::SETTINGS {
            assert!(
                SECTIONS.iter().any(|(_, keys)| keys.contains(&s.key)),
                "{} is not on the settings page",
                s.key
            );
        }
    }

    #[test]
    fn draws_categories_and_current_values() {
        let mut c = Config::default();
        c.colors.scheme = Some("Dracula".into());
        let mut p = page(&c);
        let mut snap = snapshot(90, 30);
        p.draw(&mut snap);
        let all: String = (0..30).map(|r| row_text(&snap, r) + "\n").collect();
        assert!(all.contains("外观"), "{all}");
        assert!(all.contains("快捷键"));
        assert!(all.contains("配色方案"));
        assert!(all.contains("Dracula"));
        assert!(all.contains("全部配色…"));
        assert!(all.contains("跟随系统"));
        assert!(!snap.cursor.visible);
    }

    #[test]
    fn clicking_controls_sets_values() {
        let mut p = page(&Config::default());
        let mut snap = snapshot(90, 30);
        assert_eq!(
            click(&mut p, &mut snap, " 开 "),
            Outcome::Set("accessibility.high_contrast", Value::Str("on".into()))
        );
        assert_eq!(
            click(&mut p, &mut snap, "全部配色"),
            Outcome::Open("colors.scheme")
        );
        let first = shellscape_config::schemes::names().next().unwrap();
        assert_eq!(
            click(&mut p, &mut snap, "▶"),
            Outcome::Set("colors.scheme", Value::Str(first.into()))
        );
        assert_eq!(click(&mut p, &mut snap, " 字体 "), Outcome::Redraw);
        assert_eq!(p.describe(), "字体 row 0");
        assert_eq!(
            click(&mut p, &mut snap, " + "),
            Outcome::Set("font.size", Value::Float(16.0))
        );
        assert_eq!(click(&mut p, &mut snap, "打开配置文件"), Outcome::OpenFile);
        assert_eq!(click(&mut p, &mut snap, "关闭 Esc"), Outcome::Close);
    }

    #[test]
    fn keys_move_and_change() {
        let mut p = page(&Config::default());
        assert_eq!(p.key(PageKey::Tab), Outcome::Redraw);
        assert_eq!(p.key(PageKey::Tab), Outcome::Redraw);
        assert_eq!(p.describe(), "窗口 row 0");
        assert_eq!(
            p.key(PageKey::Enter),
            Outcome::Set("window.restore_session", Value::Bool(false))
        );
        p.key(PageKey::Down);
        assert_eq!(
            p.key(PageKey::Right),
            Outcome::Set("window.hotkey", Value::Str("ctrl+`".into()))
        );
        assert_eq!(
            p.key(PageKey::Left),
            Outcome::Set("window.hotkey", Value::Str("f12".into()))
        );
        assert_eq!(p.key(PageKey::Enter), Outcome::Open("window.hotkey"));
        assert_eq!(p.key(PageKey::Esc), Outcome::Close);
    }

    #[test]
    fn steppers_stop_at_the_ends() {
        let mut c = Config::default();
        c.font.size = 24.0;
        let mut p = page(&c);
        p.key(PageKey::Tab);
        p.key(PageKey::Down);
        assert_eq!(p.key(PageKey::Right), Outcome::Ignored);
        assert_eq!(
            p.key(PageKey::Left),
            Outcome::Set("font.size", Value::Float(20.0))
        );
    }

    #[test]
    fn recording_a_shortcut() {
        let mut p = page(&Config::default());
        p.key(PageKey::BackTab);
        assert_eq!(p.describe(), "快捷键 row 0");
        assert_eq!(p.key(PageKey::Enter), Outcome::Redraw);
        assert!(p.recording());
        // A plain letter would hijack typing.
        let k = PageKey::parse("k").unwrap();
        assert_eq!(p.key(k), Outcome::Redraw);
        assert!(p.recording());
        let Outcome::Keybindings(changes, note) = p.key(PageKey::parse("cmd+shift+k").unwrap())
        else {
            panic!("expected a keybinding change");
        };
        assert!(note.contains("Cmd+Shift+K"), "{note}");
        assert!(changes.contains(&("cmd+shift+k".into(), Some("palette".into()))));
        assert!(changes.contains(&("cmd+p".into(), Some("none".into()))));
        assert!(!p.recording());
        // Esc stops recording without closing the page.
        p.key(PageKey::Enter);
        assert_eq!(p.key(PageKey::Esc), Outcome::Redraw);
        assert_eq!(p.key(PageKey::Esc), Outcome::Close);
    }

    #[test]
    fn rebinding_takes_over_and_resets() {
        let mut c = Config::default();
        let changes = rebind(&c, true, "new-tab", Some("cmd+n"));
        assert_eq!(
            changes,
            vec![
                ("cmd+t".into(), Some("none".into())),
                ("cmd+n".into(), Some("new-tab".into())),
            ]
        );
        for (k, v) in changes {
            c.keybindings.insert(k, Binding::Action(v.unwrap()));
        }
        let keys = Keymap::new(true, &c.keybindings, &mut Vec::new());
        assert_eq!(keys.accelerator(Action::NewTab).as_deref(), Some("Cmd+N"));
        let p = page(&c);
        let row = BINDINGS.iter().position(|(n, _)| *n == "new-tab").unwrap();
        assert!(p.bindings[row].customized);
        let reset = rebind(&c, true, "new-tab", None);
        assert_eq!(reset, vec![("cmd+n".into(), None), ("cmd+t".into(), None)]);
        assert!(rebind(&Config::default(), true, "new-tab", None).is_empty());
    }

    #[test]
    fn small_panes_scroll_to_the_focused_row() {
        let mut p = page(&Config::default());
        p.key(PageKey::BackTab);
        for _ in 0..BINDINGS.len() {
            p.key(PageKey::Down);
        }
        let mut snap = snapshot(60, 10);
        p.draw(&mut snap);
        let all: String = (0..10).map(|r| row_text(&snap, r) + "\n").collect();
        assert!(all.contains(BINDINGS.last().unwrap().1), "{all}");
    }
}
