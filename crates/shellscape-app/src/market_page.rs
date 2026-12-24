//! The plugin market: a full-pane page, like the settings page, listing
//! the plugins and theme packs of the market index next to what is
//! installed, with buttons to install, update, remove, and switch to an
//! installed theme.
//!
//! Downloads run on a background thread; the page wakes the app when one
//! finishes and hands back an [`Outcome`] from [`MarketPage::poll`].
//! Typing filters the list; Tab switches between 全部 / 插件 / 主题 /
//! 已安装.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use shellscape_core::CellWidth;
use shellscape_core::{CellFlags, ScreenSnapshot};
use shellscape_market::{self as market, Index, Installed, Item, Kind, Status};
use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};

use crate::ime::Preedit;
use crate::overlay::fill;
use crate::settings_page::{ACCENT, BAR_BG, BUTTON_BG, DIM, FG, HEAD_BG, PAGE_BG, SEL_BG, put};
use crate::table::truncate;
use shellscape_core::Rgb;

const OK: Rgb = Rgb::new(0x8f, 0xd1, 0x9e);
const WARN: Rgb = Rgb::new(0xf0, 0x8c, 0x7a);
const UPDATE: Rgb = Rgb::new(0xf2, 0xc9, 0x6b);

const TABS: &[&str] = &["全部", "插件", "主题", "已安装"];
const MAX_WIDTH: usize = 86;

/// A key for the page (from the keyboard, or a test script).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageKey {
    Up,
    Down,
    Tab,
    BackTab,
    /// Install or update the focused entry; confirms a removal.
    Enter,
    /// Remove the focused entry (asks first).
    Delete,
    Backspace,
    Esc,
    /// Read the index again.
    Refresh,
    /// Typed text: goes into the search box.
    Text(String),
}

impl PageKey {
    pub fn from_event(event: &KeyEvent, mods: ModifiersState) -> Option<Self> {
        let plain = mods.is_empty() || mods == ModifiersState::SHIFT;
        Some(match &event.logical_key {
            Key::Named(NamedKey::ArrowUp) => Self::Up,
            Key::Named(NamedKey::ArrowDown) => Self::Down,
            Key::Named(NamedKey::Tab) if mods.shift_key() => Self::BackTab,
            Key::Named(NamedKey::Tab) => Self::Tab,
            Key::Named(NamedKey::Enter) => Self::Enter,
            Key::Named(NamedKey::Delete) => Self::Delete,
            Key::Named(NamedKey::Backspace) if plain => Self::Backspace,
            Key::Named(NamedKey::Escape) => Self::Esc,
            Key::Named(NamedKey::F5) => Self::Refresh,
            _ if plain => {
                let text = event.text.as_ref()?;
                if text.chars().any(char::is_control) {
                    return None;
                }
                Self::Text(text.to_string())
            }
            _ => return None,
        })
    }

    /// `up`, `down`, `tab`, `backtab`, `enter`, `delete`, `backspace`,
    /// `esc`, `refresh`.
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name.trim() {
            "up" => Self::Up,
            "down" => Self::Down,
            "tab" => Self::Tab,
            "backtab" => Self::BackTab,
            "enter" => Self::Enter,
            "delete" => Self::Delete,
            "backspace" => Self::Backspace,
            "esc" => Self::Esc,
            "refresh" => Self::Refresh,
            _ => return None,
        })
    }
}

/// What the app should do after a key, click or finished job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Ignored,
    Redraw,
    Close,
    /// Plugins were installed or removed: load them again.
    PluginsChanged,
    /// Switch the color scheme to this (plugin) theme.
    UseTheme(String),
    /// Open a web page.
    Open(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Hit {
    Tab(usize),
    Close,
    Refresh,
    Install(String),
    Remove(String),
    ConfirmRemove(String),
    Cancel,
    Theme(String),
    Home(String),
}

/// One finished background job.
enum Done {
    Index(Result<Index, market::Error>),
    Install {
        id: String,
        name: String,
        version: String,
        update: bool,
        result: Result<(), market::Error>,
    },
}

enum Load {
    Loading,
    Ready(Index),
    Failed(String),
}

/// A row of the list: something in the index, something installed, or
/// both.
#[derive(Debug, Clone)]
struct Entry {
    item: Option<Item>,
    installed: Option<Installed>,
}

impl Entry {
    fn id(&self) -> &str {
        self.item
            .as_ref()
            .map(|i| i.id.as_str())
            .or(self.installed.as_ref().map(|i| i.id.as_str()))
            .unwrap_or("")
    }

    fn name(&self) -> &str {
        self.item
            .as_ref()
            .map(|i| i.name.as_str())
            .or(self.installed.as_ref().map(|i| i.name.as_str()))
            .unwrap_or("")
    }

    fn kind(&self) -> Kind {
        self.item
            .as_ref()
            .map(|i| i.kind)
            .or(self.installed.as_ref().map(|i| i.kind))
            .unwrap_or_default()
    }

    fn description(&self) -> &str {
        self.item
            .as_ref()
            .map(|i| i.description.as_str())
            .filter(|d| !d.is_empty())
            .or(self.installed.as_ref().map(|i| i.description.as_str()))
            .unwrap_or("")
    }

    fn status(&self) -> Status {
        match (&self.item, &self.installed) {
            (Some(item), Some(i)) => market::status(item, std::slice::from_ref(i)),
            (Some(_), None) => Status::NotInstalled,
            (None, _) => Status::UpToDate,
        }
    }

    fn matches(&self, filter: &str) -> bool {
        if filter.is_empty() {
            return true;
        }
        let f = filter.to_lowercase();
        let author = self.item.as_ref().map_or("", |i| i.author.as_str());
        let themes = self
            .installed
            .as_ref()
            .map(|i| i.themes.join(" "))
            .unwrap_or_default();
        [self.id(), self.name(), self.description(), author, &themes]
            .iter()
            .any(|s| s.to_lowercase().contains(&f))
    }
}

pub struct MarketPage {
    index_url: String,
    dir: PathBuf,
    index: Load,
    installed: Vec<Installed>,
    tab: usize,
    filter: String,
    focus: usize,
    scroll: usize,
    follow: bool,
    /// Id of the entry being installed or updated.
    busy: Option<String>,
    /// Id whose removal waits for a second press.
    confirm: Option<String>,
    flash: Option<(String, bool)>,
    /// The color scheme in use, to mark its button.
    scheme: Option<String>,
    hits: Vec<(usize, usize, usize, Hit)>,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl MarketPage {
    /// Open the page for the plugins in `dir` and start reading the index.
    /// `wake` is called (from another thread) when a job finishes.
    pub fn new(
        index_url: String,
        dir: PathBuf,
        scheme: Option<String>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let (tx, rx) = channel();
        let mut page = Self {
            index_url,
            installed: market::installed(&dir),
            dir,
            index: Load::Loading,
            tab: 0,
            filter: String::new(),
            focus: 0,
            scroll: 0,
            follow: true,
            busy: None,
            confirm: None,
            flash: None,
            scheme,
            hits: Vec::new(),
            tx,
            rx,
            wake,
        };
        page.refresh();
        page
    }

    /// Read the index again (in the background).
    fn refresh(&mut self) {
        self.index = Load::Loading;
        let url = self.index_url.clone();
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        std::thread::Builder::new()
            .name("market-index".into())
            .spawn(move || {
                let r = Index::load(&url);
                if let Err(e) = &r {
                    log::warn!("market: {url}: {e}");
                }
                let _ = tx.send(Done::Index(r));
                wake();
            })
            .expect("spawn market thread");
    }

    pub fn set_scheme(&mut self, scheme: Option<String>) {
        self.scheme = scheme;
    }

    /// For logs and tests.
    pub fn describe(&self) -> String {
        let state = match &self.index {
            Load::Loading => "loading".to_owned(),
            Load::Ready(i) => format!("{} in index", i.items.len()),
            Load::Failed(e) => format!("failed: {e}"),
        };
        let installed: Vec<String> = self
            .installed
            .iter()
            .map(|i| format!("{}@{}", i.id, i.version))
            .collect();
        format!(
            "tab {} filter {:?} focus {} ({state}); installed {installed:?}{}{}",
            TABS[self.tab],
            self.filter,
            self.entries()
                .get(self.focus)
                .map_or("-".to_owned(), |e| e.id().to_owned()),
            self.busy
                .as_ref()
                .map_or(String::new(), |b| format!("; busy {b}")),
            self.flash
                .as_ref()
                .map_or(String::new(), |(f, _)| format!("; flash {f:?}")),
        )
    }

    /// Whether a download is running.
    #[cfg(test)]
    fn busy(&self) -> bool {
        self.busy.is_some() || matches!(self.index, Load::Loading)
    }

    /// Take finished jobs.
    pub fn poll(&mut self) -> Outcome {
        let mut out = Outcome::Ignored;
        while let Ok(done) = self.rx.try_recv() {
            out = match (done, out) {
                (Done::Index(r), prev) => {
                    self.index = match r {
                        Ok(i) => Load::Ready(i),
                        Err(e) => Load::Failed(e.0),
                    };
                    if prev == Outcome::Ignored {
                        Outcome::Redraw
                    } else {
                        prev
                    }
                }
                (
                    Done::Install {
                        id,
                        name,
                        version,
                        update,
                        result,
                    },
                    _,
                ) => {
                    if self.busy.as_deref() == Some(&id) {
                        self.busy = None;
                    }
                    self.installed = market::installed(&self.dir);
                    match result {
                        Ok(()) => {
                            let verb = if update { "更新到" } else { "安装了" };
                            let mut note = format!("已{verb} {name} {version}");
                            if let Some(i) = self.installed.iter().find(|i| i.id == id)
                                && i.kind == Kind::Theme
                            {
                                note.push_str("，点「使用」换上配色");
                            }
                            self.flash = Some((note, false));
                        }
                        Err(e) => self.flash = Some((format!("{name} 没有装上：{e}"), true)),
                    }
                    Outcome::PluginsChanged
                }
            };
        }
        out
    }

    /// The rows of the current tab that match the search.
    fn entries(&self) -> Vec<Entry> {
        let mut out: Vec<Entry> = Vec::new();
        if let Load::Ready(index) = &self.index {
            for item in &index.items {
                out.push(Entry {
                    item: Some(item.clone()),
                    installed: self.installed.iter().find(|i| i.id == item.id).cloned(),
                });
            }
        }
        for i in &self.installed {
            if !out.iter().any(|e| e.id() == i.id) {
                out.push(Entry {
                    item: None,
                    installed: Some(i.clone()),
                });
            }
        }
        out.retain(|e| match self.tab {
            1 => e.kind() == Kind::Plugin,
            2 => e.kind() == Kind::Theme,
            3 => e.installed.is_some(),
            _ => true,
        });
        out.retain(|e| e.matches(&self.filter));
        out
    }

    pub fn scroll_by(&mut self, lines: i32) {
        self.follow = false;
        self.scroll = (self.scroll as i64 - lines as i64).max(0) as usize;
    }

    pub fn type_text(&mut self, text: &str) -> Outcome {
        self.key(PageKey::Text(text.to_owned()))
    }

    pub fn key(&mut self, key: PageKey) -> Outcome {
        if !matches!(key, PageKey::Enter | PageKey::Delete) {
            self.confirm = None;
        }
        let n = self.entries().len();
        match key {
            PageKey::Esc => {
                if self.confirm.take().is_some() {
                    return Outcome::Redraw;
                }
                if !self.filter.is_empty() {
                    self.filter.clear();
                    self.focus = 0;
                    return Outcome::Redraw;
                }
                Outcome::Close
            }
            PageKey::Tab | PageKey::BackTab => {
                let step = if key == PageKey::Tab {
                    1
                } else {
                    TABS.len() - 1
                };
                self.select_tab((self.tab + step) % TABS.len());
                Outcome::Redraw
            }
            PageKey::Up => {
                self.focus = self.focus.saturating_sub(1);
                self.follow = true;
                Outcome::Redraw
            }
            PageKey::Down => {
                self.focus = (self.focus + 1).min(n.saturating_sub(1));
                self.follow = true;
                Outcome::Redraw
            }
            PageKey::Refresh => {
                self.flash = None;
                self.refresh();
                Outcome::Redraw
            }
            PageKey::Text(t) => {
                self.filter.push_str(&t);
                self.focus = 0;
                self.scroll = 0;
                Outcome::Redraw
            }
            PageKey::Backspace => {
                self.filter.pop();
                self.focus = 0;
                Outcome::Redraw
            }
            PageKey::Enter | PageKey::Delete => {
                let Some(e) = self.entries().into_iter().nth(self.focus) else {
                    return Outcome::Ignored;
                };
                let id = e.id().to_owned();
                if self.confirm.as_deref() == Some(id.as_str()) {
                    return self.act(Hit::ConfirmRemove(id));
                }
                if key == PageKey::Delete {
                    return self.act(Hit::Remove(id));
                }
                match e.status() {
                    Status::NotInstalled | Status::Update(_) => self.act(Hit::Install(id)),
                    Status::UpToDate => {
                        let theme = e.installed.as_ref().and_then(|i| i.themes.first().cloned());
                        match theme {
                            Some(t) => self.act(Hit::Theme(t)),
                            None => Outcome::Ignored,
                        }
                    }
                }
            }
        }
    }

    pub fn click(&mut self, col: u16, row: u16) -> Outcome {
        let (col, row) = (col as usize, row as usize);
        let Some(hit) = self
            .hits
            .iter()
            .find(|(r, a, b, _)| *r == row && (*a..*b).contains(&col))
            .map(|(_, _, _, h)| h.clone())
        else {
            return Outcome::Ignored;
        };
        if !matches!(hit, Hit::ConfirmRemove(_)) {
            self.confirm = None;
        }
        self.act(hit)
    }

    fn select_tab(&mut self, i: usize) {
        self.tab = i;
        self.focus = 0;
        self.scroll = 0;
        self.follow = true;
    }

    fn focus_on(&mut self, id: &str) {
        if let Some(i) = self.entries().iter().position(|e| e.id() == id) {
            self.focus = i;
        }
    }

    fn act(&mut self, hit: Hit) -> Outcome {
        self.flash = None;
        match hit {
            Hit::Close => Outcome::Close,
            Hit::Tab(i) => {
                self.select_tab(i);
                Outcome::Redraw
            }
            Hit::Refresh => {
                self.refresh();
                Outcome::Redraw
            }
            Hit::Cancel => {
                self.confirm = None;
                Outcome::Redraw
            }
            Hit::Home(url) => Outcome::Open(url),
            Hit::Theme(name) => {
                self.flash = Some((format!("已换成配色「{name}」"), false));
                Outcome::UseTheme(name)
            }
            Hit::Remove(id) => {
                self.focus_on(&id);
                if self.installed.iter().any(|i| i.id == id) {
                    self.confirm = Some(id);
                }
                Outcome::Redraw
            }
            Hit::ConfirmRemove(id) => {
                self.confirm = None;
                let name = self
                    .installed
                    .iter()
                    .find(|i| i.id == id)
                    .map_or(id.clone(), |i| i.name.clone());
                match market::uninstall(&self.dir, &id) {
                    Ok(()) => self.flash = Some((format!("已卸载 {name}"), false)),
                    Err(e) => self.flash = Some((format!("卸载失败：{e}"), true)),
                }
                self.installed = market::installed(&self.dir);
                let n = self.entries().len();
                self.focus = self.focus.min(n.saturating_sub(1));
                Outcome::PluginsChanged
            }
            Hit::Install(id) => {
                self.focus_on(&id);
                if let Some(b) = &self.busy {
                    self.flash = Some((format!("{b} 还在安装，请稍等"), false));
                    return Outcome::Redraw;
                }
                let Load::Ready(index) = &self.index else {
                    return Outcome::Ignored;
                };
                let Some(item) = index.get(&id).cloned() else {
                    return Outcome::Ignored;
                };
                let update = self.installed.iter().any(|i| i.id == id);
                self.busy = Some(id.clone());
                let (dir, url, tx, wake) = (
                    self.dir.clone(),
                    self.index_url.clone(),
                    self.tx.clone(),
                    self.wake.clone(),
                );
                std::thread::Builder::new()
                    .name("market-install".into())
                    .spawn(move || {
                        let result = market::install(&dir, &url, &item);
                        if let Err(e) = &result {
                            log::warn!("market: install {}: {e}", item.id);
                        }
                        let _ = tx.send(Done::Install {
                            id: item.id,
                            name: item.name,
                            version: item.version,
                            update,
                            result,
                        });
                        wake();
                    })
                    .expect("spawn market thread");
                Outcome::Redraw
            }
        }
    }

    /// The lines of the list: (entry index, spans).
    fn lines(&self, width: usize) -> Vec<(usize, Vec<Span>)> {
        let mut out = Vec::new();
        match &self.index {
            Load::Loading => out.push((usize::MAX, vec![Span::text("正在读取市场列表…", DIM)])),
            Load::Failed(e) => {
                out.push((
                    usize::MAX,
                    vec![
                        Span::text(truncate(&format!("读不到市场列表：{e}"), width - 10), WARN),
                        Span::text("  ", FG),
                        Span::button("重试", false, Hit::Refresh),
                    ],
                ));
                out.push((usize::MAX, Vec::new()));
            }
            Load::Ready(_) => {}
        }
        let entries = self.entries();
        if entries.is_empty() && !matches!(self.index, Load::Loading) {
            let text = if !self.filter.is_empty() {
                format!("没有和「{}」匹配的插件", self.filter)
            } else if self.tab == 3 {
                "还没有安装插件".to_owned()
            } else {
                "这里还是空的".to_owned()
            };
            out.push((usize::MAX, vec![Span::text(text, DIM)]));
        }
        for (i, e) in entries.iter().enumerate() {
            let focused = i == self.focus;
            let mark = if focused { "▸ " } else { "  " };
            let mut head = vec![
                Span::text(mark, ACCENT),
                Span::text(e.name(), if focused { ACCENT } else { FG }).bold(),
            ];
            let version = match (&e.item, &e.installed) {
                (Some(item), _) => item.version.clone(),
                (None, Some(i)) => i.version.clone(),
                _ => String::new(),
            };
            if !version.is_empty() {
                head.push(Span::text(format!("  {version}"), DIM));
            }
            let kind = match e.kind() {
                Kind::Plugin => "插件",
                Kind::Theme => "主题",
            };
            head.push(Span::text(format!("  · {kind}"), DIM));
            if let Some(item) = &e.item
                && !item.author.is_empty()
            {
                head.push(Span::text(format!(" · {}", item.author), DIM));
            }
            if e.item.is_none() {
                head.push(Span::text(" · 本地安装", DIM));
            }
            out.push((i, head));
            let desc = e.description();
            if !desc.is_empty() {
                out.push((
                    i,
                    vec![
                        Span::text("    ", FG),
                        Span::text(truncate(desc, width.saturating_sub(5)), DIM),
                    ],
                ));
            }
            out.push((i, self.buttons(e)));
            out.push((i, Vec::new()));
        }
        out
    }

    fn buttons(&self, e: &Entry) -> Vec<Span> {
        let id = e.id().to_owned();
        let mut out = vec![Span::text("    ", FG)];
        let gap = || Span::text(" ", FG);
        if self.busy.as_deref() == Some(id.as_str()) {
            out.push(Span::text("正在下载并校验…", UPDATE));
            return out;
        }
        if self.confirm.as_deref() == Some(id.as_str()) {
            out.push(Span::text(format!("卸载 {}？", e.name()), WARN));
            out.push(gap());
            out.push(Span::button("确认卸载", true, Hit::ConfirmRemove(id)));
            out.push(gap());
            out.push(Span::button("取消", false, Hit::Cancel));
            return out;
        }
        match e.status() {
            Status::NotInstalled => {
                out.push(Span::button("安装", true, Hit::Install(id.clone())));
            }
            Status::Update(old) => {
                out.push(Span::text(format!("已安装 {old}，有新版本  "), UPDATE));
                let to = e.item.as_ref().map_or("", |i| i.version.as_str());
                out.push(Span::button(
                    format!("更新到 {to}"),
                    true,
                    Hit::Install(id.clone()),
                ));
                out.push(gap());
                out.push(Span::button("卸载", false, Hit::Remove(id.clone())));
            }
            Status::UpToDate => {
                out.push(Span::text("✓ 已安装  ", OK));
                out.push(Span::button("卸载", false, Hit::Remove(id.clone())));
            }
        }
        if let Some(i) = &e.installed {
            for t in &i.themes {
                out.push(gap());
                let on = self
                    .scheme
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(t));
                let label = if on {
                    format!("● {t}")
                } else {
                    format!("使用「{t}」")
                };
                out.push(Span::button(label, on, Hit::Theme(t.clone())));
            }
        }
        if let Some(item) = &e.item
            && item.homepage.starts_with("https://")
        {
            out.push(gap());
            out.push(Span::button(
                "主页",
                false,
                Hit::Home(item.homepage.clone()),
            ));
        }
        out
    }

    /// `preedit` is the IME's unfinished text, shown in the search. The
    /// (hidden) cursor is left there for the candidate window.
    pub fn draw(&mut self, snap: &mut ScreenSnapshot, preedit: Option<&Preedit>) {
        let (cols, rows) = (snap.cols as usize, snap.rows as usize);
        self.hits.clear();
        if cols < 30 || rows < 6 {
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

        fill(snap, 0, 0, cols, BAR_BG);
        let x = put(snap, 0, 1, "⊞ ", ACCENT, bold, BAR_BG);
        put(snap, 0, x, "插件和主题市场", FG, bold, BAR_BG);
        let close = " 关闭 Esc ";
        let refresh = " 刷新 ";
        let close_at = cols.saturating_sub(close.width() + 1);
        let refresh_at = close_at.saturating_sub(refresh.width() + 1);
        if refresh_at > x + 16 {
            let end = put(snap, 0, refresh_at, refresh, DIM, plain, BUTTON_BG);
            self.hits.push((0, refresh_at, end, Hit::Refresh));
        }
        let end = put(snap, 0, close_at, close, DIM, plain, BUTTON_BG);
        self.hits.push((0, close_at, end, Hit::Close));

        fill(snap, 1, 0, cols, HEAD_BG);
        let width = cols.min(MAX_WIDTH);
        let left = (cols - width) / 2 + 1;
        let mut x = left;
        let installed = self.installed.len();
        for (i, t) in TABS.iter().enumerate() {
            let title = if i == 3 && installed > 0 {
                format!(" {t} {installed} ")
            } else {
                format!(" {t} ")
            };
            let on = i == self.tab;
            let (fg, bg, f) = if on {
                (FG, SEL_BG, bold)
            } else {
                (DIM, HEAD_BG, plain)
            };
            let end = put(snap, 1, x, &title, fg, f, bg);
            self.hits.push((1, x, end, Hit::Tab(i)));
            x = end + 1;
        }
        let preedit = preedit.filter(|p| !p.is_empty());
        let before = format!("  搜索：{}", self.filter);
        let typed = format!("{before}{}", preedit.map_or("", |p| &p.text));
        let (search, fg) = if self.filter.is_empty() && preedit.is_none() {
            ("  输入文字即可搜索".to_owned(), DIM)
        } else {
            (format!("{typed}▏"), FG)
        };
        put(snap, 1, x + 1, &search, fg, plain, HEAD_BG);
        snap.cursor.row = 1;
        let caret = before.width() + preedit.map_or(0, Preedit::caret_width);
        snap.cursor.col = (x + 1 + caret).min(cols - 1) as u16;

        let top = 3;
        let body = rows.saturating_sub(top + 1).max(1);
        let lines = self.lines(width.saturating_sub(2).max(20));
        if self.follow {
            let first = lines.iter().position(|(r, _)| *r == self.focus);
            let last = lines.iter().rposition(|(r, _)| *r == self.focus);
            if let (Some(first), Some(last)) = (first, last) {
                if first < self.scroll {
                    self.scroll = first;
                } else if last >= self.scroll + body {
                    self.scroll = (last + 1).saturating_sub(body).min(first);
                }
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

        let last = rows - 1;
        fill(snap, last, 0, cols, HEAD_BG);
        let (text, fg) = match &self.flash {
            Some((f, err)) => (f.clone(), if *err { WARN } else { OK }),
            None => (
                "插件在沙箱里运行，不能读写文件或联网 · ↑↓ 选择 · 回车 安装/更新 · Delete 卸载 · Tab 分类"
                    .to_owned(),
                DIM,
            ),
        };
        put(
            snap,
            last,
            1,
            &truncate(&text, cols - 2),
            fg,
            plain,
            HEAD_BG,
        );
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::{Duration, Instant};

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "shellscape-market-page-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn shipped_index() -> String {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../market/index.json")
            .to_string_lossy()
            .into_owned()
    }

    fn page(dir: &Path, url: &str) -> MarketPage {
        let mut p = MarketPage::new(url.into(), dir.to_path_buf(), None, Arc::new(|| {}));
        settle(&mut p);
        p
    }

    /// Wait for background jobs; returns the last outcome that mattered.
    fn settle(p: &mut MarketPage) -> Outcome {
        let start = Instant::now();
        let mut last = Outcome::Ignored;
        loop {
            match p.poll() {
                Outcome::Ignored => {}
                o => last = o,
            }
            if !p.busy() {
                return last;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "market job hung");
            std::thread::sleep(Duration::from_millis(10));
        }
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

    fn screen(p: &mut MarketPage) -> (ScreenSnapshot, Vec<String>) {
        let mut snap = snapshot(100, 60);
        p.draw(&mut snap, None);
        let cols = snap.cols as usize;
        let text = (0..snap.rows as usize)
            .map(|r| {
                snap.cells[r * cols..(r + 1) * cols]
                    .iter()
                    .filter(|c| !c.flags.wide_spacer)
                    .map(|c| c.ch)
                    .collect()
            })
            .collect();
        (snap, text)
    }

    /// Click the first `label` at or after the line containing `after`.
    fn click(p: &mut MarketPage, after: &str, label: &str) -> Outcome {
        let (_, text) = screen(p);
        let start = text.iter().position(|l| l.contains(after)).expect(after);
        for (r, line) in text.iter().enumerate().skip(start) {
            if let Some(byte) = line.find(label) {
                let col = line[..byte].width() + 1;
                return p.click(col as u16, r as u16);
            }
        }
        panic!(
            "{label:?} after {after:?} not on screen:\n{}",
            text.join("\n")
        );
    }

    #[test]
    fn lists_installs_uses_and_removes() {
        let dir = temp_dir("flow");
        let mut p = page(&dir, &shipped_index());
        let (_, text) = screen(&mut p);
        let all = text.join("\n");
        assert!(all.contains("山水配色"), "{all}");
        assert!(all.contains("文本工具"));

        // Install a theme pack by clicking.
        assert_eq!(click(&mut p, "山水配色", "安装"), Outcome::Redraw);
        assert!(screen(&mut p).1.join("\n").contains("正在下载并校验"));
        assert_eq!(settle(&mut p), Outcome::PluginsChanged);
        assert!(
            p.describe().contains("themes-shanshui@1.0.0"),
            "{}",
            p.describe()
        );
        let all = screen(&mut p).1.join("\n");
        assert!(all.contains("✓ 已安装"), "{all}");
        assert!(all.contains("已安装了 山水配色 1.0.0"), "{all}");

        // Its themes can be switched to.
        assert_eq!(
            click(&mut p, "山水配色", "使用「青山」"),
            Outcome::UseTheme("青山".into())
        );

        // Installed tab shows only it.
        p.key(PageKey::BackTab);
        let all = screen(&mut p).1.join("\n");
        assert!(all.contains("已安装 1"));
        assert!(!all.contains("文本工具"), "{all}");

        // Remove asks first.
        assert_eq!(click(&mut p, "山水配色", "卸载"), Outcome::Redraw);
        assert!(screen(&mut p).1.join("\n").contains("卸载 山水配色？"));
        assert_eq!(
            click(&mut p, "山水配色", "确认卸载"),
            Outcome::PluginsChanged
        );
        assert!(market::installed(&dir).is_empty());
        assert!(screen(&mut p).1.join("\n").contains("还没有安装插件"));
    }

    #[test]
    fn keyboard_search_install_and_update() {
        let dir = temp_dir("keys");
        let mut p = page(&dir, &shipped_index());
        p.type_text("文本");
        assert!(
            p.describe().contains("focus text-tools"),
            "{}",
            p.describe()
        );
        p.key(PageKey::Enter);
        assert_eq!(settle(&mut p), Outcome::PluginsChanged);
        assert_eq!(market::installed(&dir)[0].id, "text-tools");

        // Pretend an older version is installed: an update is offered.
        let toml = dir.join("text-tools/plugin.toml");
        let text = std::fs::read_to_string(&toml).unwrap();
        std::fs::write(
            &toml,
            text.replace("version = \"0.1.0\"", "version = \"0.0.9\""),
        )
        .unwrap();
        p.key(PageKey::Refresh);
        settle(&mut p);
        p.installed = market::installed(&dir);
        let all = screen(&mut p).1.join("\n");
        assert!(all.contains("已安装 0.0.9，有新版本"), "{all}");
        p.key(PageKey::Enter);
        assert_eq!(settle(&mut p), Outcome::PluginsChanged);
        assert_eq!(market::installed(&dir)[0].version, "0.1.0");

        // Delete, then Enter confirms.
        p.key(PageKey::Delete);
        assert!(market::installed(&dir).len() == 1);
        assert_eq!(p.key(PageKey::Enter), Outcome::PluginsChanged);
        assert!(market::installed(&dir).is_empty());

        // Esc clears the search, then closes.
        assert_eq!(p.key(PageKey::Esc), Outcome::Redraw);
        assert_eq!(p.key(PageKey::Esc), Outcome::Close);
    }

    #[test]
    fn unreachable_index_still_lists_installed() {
        let dir = temp_dir("offline");
        std::fs::create_dir_all(dir.join("mine")).unwrap();
        std::fs::write(
            dir.join("mine/plugin.toml"),
            "id = \"mine\"\nversion = \"1\"\n",
        )
        .unwrap();
        let mut p = page(&dir, "/nonexistent/index.json");
        let all = screen(&mut p).1.join("\n");
        assert!(all.contains("读不到市场列表"), "{all}");
        assert!(all.contains("本地安装"), "{all}");
        assert!(all.contains("重试"));
    }
}
