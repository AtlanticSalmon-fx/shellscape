//! WezTerm: `wezterm.lua`. We don't run Lua; a small reader understands
//! the literal parts of a config (`config.x = …` or `return { x = … }`
//! with strings, numbers, tables and `wezterm.font(…)` /
//! `act.SendString '…'` calls), which is what nearly every config is.

use super::{Imported, combo, key_name};
use crate::{AnsiColors, Binding};

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Name(String),
    Str(String),
    Num(f64),
    Punct(char),
}

fn tokenize(src: &str) -> Vec<Tok> {
    let s: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < s.len() {
        let c = s[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '-' && s.get(i + 1) == Some(&'-') {
            // Comment: `--[[ … ]]` or to the end of the line.
            if s.get(i + 2) == Some(&'[')
                && let Some(end) = long_bracket(&s, i + 2)
            {
                i = end.1;
                continue;
            }
            while i < s.len() && s[i] != '\n' {
                i += 1;
            }
        } else if c == '[' && matches!(s.get(i + 1), Some('[') | Some('=')) {
            match long_bracket(&s, i) {
                Some((text, end)) => {
                    out.push(Tok::Str(text));
                    i = end;
                }
                None => {
                    out.push(Tok::Punct('['));
                    i += 1;
                }
            }
        } else if c == '"' || c == '\'' {
            let (text, end) = quoted(&s, i);
            out.push(Tok::Str(text));
            i = end;
        } else if c.is_ascii_digit() {
            let start = i;
            while i < s.len() && (s[i].is_ascii_alphanumeric() || s[i] == '.') {
                i += 1;
            }
            let t: String = s[start..i].iter().collect();
            let n = t
                .strip_prefix("0x")
                .and_then(|h| i64::from_str_radix(h, 16).ok().map(|v| v as f64))
                .or_else(|| t.parse().ok())
                .unwrap_or(0.0);
            out.push(Tok::Num(n));
        } else if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < s.len() && (s[i].is_alphanumeric() || s[i] == '_') {
                i += 1;
            }
            out.push(Tok::Name(s[start..i].iter().collect()));
        } else {
            out.push(Tok::Punct(c));
            i += 1;
        }
    }
    out
}

/// `[[…]]` / `[==[…]==]` starting at `i`: (contents, index after).
fn long_bracket(s: &[char], i: usize) -> Option<(String, usize)> {
    let mut j = i + 1;
    let mut level = 0;
    while s.get(j) == Some(&'=') {
        level += 1;
        j += 1;
    }
    if s.get(j) != Some(&'[') {
        return None;
    }
    let body = j + 1;
    let mut k = body;
    while k < s.len() {
        if s[k] == ']' {
            let mut m = k + 1;
            let mut l = 0;
            while s.get(m) == Some(&'=') {
                l += 1;
                m += 1;
            }
            if l == level && s.get(m) == Some(&']') {
                return Some((s[body..k].iter().collect(), m + 1));
            }
        }
        k += 1;
    }
    None
}

/// A quoted string with Lua escapes: (decoded, index after).
fn quoted(s: &[char], i: usize) -> (String, usize) {
    let q = s[i];
    let mut out = String::new();
    let mut j = i + 1;
    while j < s.len() && s[j] != q {
        if s[j] == '\\' && j + 1 < s.len() {
            j += 1;
            match s[j] {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                'a' => out.push('\x07'),
                'b' => out.push('\x08'),
                'f' => out.push('\x0c'),
                'v' => out.push('\x0b'),
                'e' => out.push('\x1b'),
                'x' => {
                    let h: String = s[j + 1..(j + 3).min(s.len())].iter().collect();
                    if let Ok(v) = u8::from_str_radix(&h, 16) {
                        out.push(v as char);
                        j += 2;
                    }
                }
                'u' if s.get(j + 1) == Some(&'{') => {
                    let end = s[j..].iter().position(|&c| c == '}').map(|p| j + p);
                    if let Some(end) = end {
                        let h: String = s[j + 2..end].iter().collect();
                        if let Some(c) = u32::from_str_radix(&h, 16).ok().and_then(char::from_u32) {
                            out.push(c);
                        }
                        j = end;
                    }
                }
                d if d.is_ascii_digit() => {
                    let mut k = j;
                    let mut v: u32 = 0;
                    while k < s.len() && k < j + 3 && s[k].is_ascii_digit() {
                        v = v * 10 + s[k].to_digit(10).unwrap_or(0);
                        k += 1;
                    }
                    if let Some(c) = char::from_u32(v) {
                        out.push(c);
                    }
                    j = k - 1;
                }
                other => out.push(other),
            }
        } else {
            out.push(s[j]);
        }
        j += 1;
    }
    (out, j + 1)
}

/// The literal values we understand.
#[derive(Debug, Clone, PartialEq)]
enum Val {
    Str(String),
    Num(f64),
    /// Entries in order; positional ones have no key.
    Table(Vec<(Option<String>, Val)>),
    /// `a.b.c(args)` or `a.b.c 'x'` or `a.b.c { … }`, or a bare name.
    Call(String, Vec<Val>),
}

impl Val {
    fn str(&self) -> Option<&str> {
        match self {
            Val::Str(s) => Some(s),
            _ => None,
        }
    }

    fn num(&self) -> Option<f64> {
        match self {
            Val::Num(n) => Some(*n),
            _ => None,
        }
    }

    fn get(&self, key: &str) -> Option<&Val> {
        match self {
            Val::Table(t) => t
                .iter()
                .find(|(k, _)| k.as_deref() == Some(key))
                .map(|(_, v)| v),
            _ => None,
        }
    }

    fn items(&self) -> Vec<&Val> {
        match self {
            Val::Table(t) => t
                .iter()
                .filter(|(k, _)| k.is_none())
                .map(|(_, v)| v)
                .collect(),
            _ => Vec::new(),
        }
    }
}

struct Parser<'a> {
    t: &'a [Tok],
    i: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(&Tok::Punct(c)) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn expr(&mut self) -> Option<Val> {
        match self.peek()?.clone() {
            Tok::Str(s) => {
                self.i += 1;
                Some(Val::Str(s))
            }
            Tok::Num(n) => {
                self.i += 1;
                Some(Val::Num(n))
            }
            Tok::Punct('-') => {
                self.i += 1;
                Some(Val::Num(-self.expr()?.num()?))
            }
            Tok::Punct('{') => self.table(),
            Tok::Name(n) => {
                self.i += 1;
                let mut name = n;
                while self.eat('.') || self.eat(':') {
                    match self.peek() {
                        Some(Tok::Name(m)) => {
                            name.push('.');
                            name.push_str(m);
                            self.i += 1;
                        }
                        _ => return None,
                    }
                }
                let args = match self.peek() {
                    Some(Tok::Punct('(')) => {
                        self.i += 1;
                        let mut args = Vec::new();
                        while !self.eat(')') {
                            args.push(self.expr()?);
                            self.eat(',');
                        }
                        args
                    }
                    Some(Tok::Str(s)) => {
                        let s = s.clone();
                        self.i += 1;
                        vec![Val::Str(s)]
                    }
                    Some(Tok::Punct('{')) => vec![self.table()?],
                    _ => Vec::new(),
                };
                Some(Val::Call(name, args))
            }
            _ => None,
        }
    }

    fn table(&mut self) -> Option<Val> {
        if !self.eat('{') {
            return None;
        }
        let mut entries = Vec::new();
        loop {
            if self.eat('}') {
                return Some(Val::Table(entries));
            }
            let key = match (self.peek(), self.t.get(self.i + 1)) {
                (Some(Tok::Name(k)), Some(Tok::Punct('='))) => {
                    let k = k.clone();
                    self.i += 2;
                    Some(k)
                }
                (Some(Tok::Punct('[')), _) => {
                    self.i += 1;
                    let k = self.expr()?;
                    if !(self.eat(']') && self.eat('=')) {
                        return None;
                    }
                    k.str().map(str::to_owned)
                }
                _ => None,
            };
            let v = self.expr()?;
            entries.push((key, v));
            if !(self.eat(',') || self.eat(';')) && self.peek() != Some(&Tok::Punct('}')) {
                return None;
            }
        }
    }
}

/// Values assigned to config keys: `config.k = v`, `c.k = v`, or entries
/// of a returned table. Later assignments win.
fn settings(src: &str) -> Vec<(String, Val)> {
    let toks = tokenize(src);
    let mut out = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        // `x.key = value` at statement level.
        if let (
            Some(Tok::Name(_)),
            Some(Tok::Punct('.')),
            Some(Tok::Name(k)),
            Some(Tok::Punct('=')),
        ) = (
            toks.get(i),
            toks.get(i + 1),
            toks.get(i + 2),
            toks.get(i + 3),
        ) && toks.get(i + 4) != Some(&Tok::Punct('='))
            && (i == 0 || !matches!(toks.get(i - 1), Some(Tok::Punct('.'))))
        {
            let mut p = Parser { t: &toks, i: i + 4 };
            if let Some(v) = p.expr() {
                out.push((k.clone(), v));
                i = p.i;
                continue;
            }
        }
        // `return { … }`
        if toks.get(i) == Some(&Tok::Name("return".into()))
            && toks.get(i + 1) == Some(&Tok::Punct('{'))
        {
            let mut p = Parser { t: &toks, i: i + 1 };
            if let Some(Val::Table(entries)) = p.table() {
                out.extend(entries.into_iter().filter_map(|(k, v)| Some((k?, v))));
                i = p.i;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn color(v: Option<&Val>) -> Option<String> {
    let s = v?.str()?;
    shellscape_core::Rgb::parse_hex(s).map(|c| c.to_hex())
}

fn ansi(list: Option<&Val>) -> AnsiColors {
    let Some(list) = list else {
        return AnsiColors::default();
    };
    let cs: Vec<Option<String>> = list.items().into_iter().map(|v| color(Some(v))).collect();
    let at = |i: usize| cs.get(i).cloned().flatten();
    AnsiColors {
        black: at(0),
        red: at(1),
        green: at(2),
        yellow: at(3),
        blue: at(4),
        magenta: at(5),
        cyan: at(6),
        white: at(7),
    }
}

/// The family in `wezterm.font('X')`, `wezterm.font { family = 'X' }` or
/// `wezterm.font_with_fallback { 'X', … }`.
fn font_family(v: &Val) -> Option<String> {
    let Val::Call(name, args) = v else {
        return v.str().map(str::to_owned);
    };
    if !name.ends_with("font") && !name.ends_with("font_with_fallback") {
        return None;
    }
    let first = args.first()?;
    match first {
        Val::Str(s) => Some(s.clone()),
        Val::Table(_) => first
            .get("family")
            .and_then(Val::str)
            .or_else(|| {
                let items = first.items();
                let item = items.first()?;
                item.str().or_else(|| item.get("family")?.str())
            })
            .map(str::to_owned),
        _ => None,
    }
}

pub fn import(src: &str, out: &mut Imported) {
    let mut font = false;
    let mut colors = false;
    for (key, v) in settings(src) {
        let cfg = &mut out.config;
        match key.as_str() {
            "font" => {
                if let Some(f) = font_family(&v) {
                    cfg.font.family = Some(f);
                    font = true;
                }
            }
            "font_size" => {
                if let Some(n) = v.num() {
                    cfg.font.size = n as f32;
                    font = true;
                }
            }
            "line_height" => {
                if let Some(n) = v.num() {
                    cfg.font.line_height = (n as f32) * 1.25;
                }
            }
            "scrollback_lines" => {
                if let Some(n) = v.num() {
                    cfg.scrollback = n as usize;
                    out.imported.push("回滚行数".into());
                }
            }
            "default_prog" => {
                let parts: Vec<String> = v
                    .items()
                    .iter()
                    .filter_map(|x| x.str().map(Into::into))
                    .collect();
                if let Some((prog, args)) = parts.split_first() {
                    cfg.shell.program = Some(prog.clone());
                    cfg.shell.args = args.to_vec();
                    out.imported.push("shell".into());
                }
            }
            "window_padding" => {
                if let Some(n) = v.get("left").and_then(Val::num) {
                    cfg.window.padding = n as f32;
                    out.imported.push("边距".into());
                }
            }
            "colors" => {
                let c = &mut cfg.colors;
                c.foreground = color(v.get("foreground")).or(c.foreground.take());
                c.background = color(v.get("background")).or(c.background.take());
                c.cursor = color(v.get("cursor_bg")).or(c.cursor.take());
                c.selection = color(v.get("selection_bg")).or(c.selection.take());
                if v.get("ansi").is_some() {
                    c.normal = ansi(v.get("ansi"));
                }
                if v.get("brights").is_some() {
                    c.bright = ansi(v.get("brights"));
                }
                colors = true;
            }
            "color_scheme" => {
                if let Some(name) = v.str() {
                    match crate::schemes::find(name) {
                        Some((ours, _)) => {
                            cfg.colors.scheme = Some(ours.to_owned());
                            colors = true;
                        }
                        None => out.skipped.push(format!(
                            "配色方案 \"{name}\"（内置方案库里没有同名的，可在 [colors] 里手动填写）"
                        )),
                    }
                }
            }
            "keys" => {
                let mut unsupported = 0;
                for k in v.items() {
                    match binding(k) {
                        Some((c, b)) => out.bind(Some(c), b),
                        None => unsupported += 1,
                    }
                }
                if unsupported > 0 {
                    out.skipped.push(format!(
                        "{unsupported} 个快捷键（LEADER 组合或 Shellscape 没有的动作）"
                    ));
                }
            }
            _ => {}
        }
    }
    if font {
        out.imported.insert(0, "字体".into());
    }
    if colors {
        out.imported.push("配色".into());
    }
}

/// `{ key = 'k', mods = 'CMD', action = act.SendString '\x0c' }`.
fn binding(k: &Val) -> Option<(String, Binding)> {
    let key = key_name(k.get("key")?.str()?)?;
    let mods = k
        .get("mods")
        .and_then(Val::str)
        .unwrap_or("")
        .to_ascii_uppercase();
    let parts: Vec<&str> = mods
        .split('|')
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .collect();
    if parts.contains(&"LEADER") {
        return None;
    }
    let has = |names: &[&str]| parts.iter().any(|p| names.contains(p));
    let combo = combo(
        has(&["CMD", "SUPER", "WIN"]),
        has(&["CTRL"]),
        has(&["ALT", "OPT", "META"]),
        has(&["SHIFT"]),
        &key,
    );
    let Val::Call(name, args) = k.get("action")? else {
        return None;
    };
    // `wezterm.action { SendString = 'x' }` (old style) or `act.SendString 'x'`.
    let (action, arg) = match args.first() {
        Some(t @ Val::Table(entries)) if name.ends_with("action") => {
            let (k, v) = entries.first()?;
            let _ = t;
            (k.clone()?, Some(v.clone()))
        }
        first => (name.rsplit('.').next()?.to_string(), first.cloned()),
    };
    let named = |s: &str| Some((combo.clone(), Binding::Action(s.into())));
    match action.as_str() {
        "SendString" => Some((
            combo.clone(),
            Binding::Send {
                send: arg?.str()?.to_owned(),
            },
        )),
        "DisableDefaultAssignment" | "Nop" => named("none"),
        "SpawnTab" | "SpawnWindow" => named("new-tab"),
        "SplitHorizontal" => named("split-right"),
        "SplitVertical" => named("split-down"),
        "CloseCurrentPane" | "CloseCurrentTab" => named("close"),
        "Search" => named("find"),
        "CopyTo" => named("copy"),
        "PasteFrom" => named("paste"),
        "QuitApplication" => named("quit"),
        "ActivateTabRelative" => match arg?.num()? {
            n if n < 0.0 => named("prev-tab"),
            _ => named("next-tab"),
        },
        "ActivateTab" => {
            let n = arg?.num()? as i64;
            (0..9)
                .contains(&n)
                .then(|| (combo.clone(), Binding::Action(format!("tab-{}", n + 1))))
        }
        "ActivatePaneDirection" => match arg?.str()? {
            "Left" => named("focus-left"),
            "Right" => named("focus-right"),
            "Up" => named("focus-up"),
            "Down" => named("focus-down"),
            _ => None,
        },
        "ScrollToPrompt" => match arg?.num()? {
            n if n < 0.0 => named("prompt-up"),
            _ => named("prompt-down"),
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::{Imported, Source};

    const CONFIG: &str = r#"
local wezterm = require 'wezterm'
local act = wezterm.action
local config = wezterm.config_builder()

-- Fonts
config.font = wezterm.font_with_fallback { 'Fira Code', 'PingFang SC' }
config.font_size = 13.5
config.color_scheme = 'Tokyo Night'
config.colors = {
  foreground = '#c0caf5',
  background = '#1a1b26',
  cursor_bg = '#c0caf5',
  selection_bg = '#33467c',
  ansi = { '#15161e', '#f7768e', '#9ece6a', '#e0af68', '#7aa2f7', '#bb9af7', '#7dcfff', '#a9b1d6' },
  brights = { '#414868', '#f7768e', '#9ece6a', '#e0af68', '#7aa2f7', '#bb9af7', '#7dcfff', '#c0caf5' },
}
config.default_prog = { '/bin/zsh', '-l' }
config.scrollback_lines = 20000
config.window_padding = { left = 4, right = 4, top = 2, bottom = 2 }
--[[ a block
comment ]]
config.keys = {
  { key = 'k', mods = 'CMD', action = act.SendString '\x0c' },
  { key = 'd', mods = 'CMD|SHIFT', action = act.SplitVertical { domain = 'CurrentPaneDomain' } },
  { key = '{', mods = 'CMD', action = act.ActivateTabRelative(-1) },
  { key = 'LeftArrow', mods = 'OPT', action = wezterm.action { SendString = "\x1bb" } },
  { key = 'a', mods = 'LEADER', action = act.ActivateKeyTable { name = 'x' } },
  { key = 'm', mods = 'CMD', action = act.DisableDefaultAssignment },
  { key = '2', mods = 'CMD', action = act.ActivateTab(1) },
}
return config
"#;

    #[test]
    fn imports_a_typical_wezterm_lua() {
        let mut imp = Imported::new(Source::WezTerm, std::path::Path::new("wezterm.lua"));
        import(CONFIG, &mut imp);
        let c = &imp.config;
        assert_eq!(c.font.family.as_deref(), Some("Fira Code"));
        assert_eq!(c.font.size, 13.5);
        assert_eq!(c.colors.background.as_deref(), Some("#1a1b26"));
        assert_eq!(c.colors.normal.red.as_deref(), Some("#f7768e"));
        assert_eq!(c.colors.bright.black.as_deref(), Some("#414868"));
        assert_eq!(c.colors.selection.as_deref(), Some("#33467c"));
        assert_eq!(c.shell.program.as_deref(), Some("/bin/zsh"));
        assert_eq!(c.shell.args, vec!["-l".to_string()]);
        assert_eq!(c.scrollback, 20_000);
        assert_eq!(c.window.padding, 4.0);
        let k = &c.keybindings;
        assert_eq!(
            k["cmd+k"],
            Binding::Send {
                send: "\x0c".into()
            }
        );
        assert_eq!(k["cmd+shift+d"], Binding::Action("split-down".into()));
        assert_eq!(
            k["alt+left"],
            Binding::Send {
                send: "\x1bb".into()
            }
        );
        assert_eq!(k["cmd+m"], Binding::Action("none".into()));
        assert_eq!(k["cmd+2"], Binding::Action("tab-2".into()));
        // `{` isn't a key we know; LEADER combos don't map.
        assert_eq!(k.len(), 5, "{k:?}");
        assert_eq!(c.colors.scheme.as_deref(), Some("tokyonight"));
        assert_eq!(imp.skipped.len(), 1, "{:?}", imp.skipped);
        assert!(
            imp.skipped.iter().any(|s| s.starts_with("2 个快捷键")),
            "{:?}",
            imp.skipped
        );
    }

    #[test]
    fn return_table_style() {
        let src = r#"
local wezterm = require("wezterm")
return {
  font = wezterm.font("JetBrains Mono", { weight = "Medium" }),
  font_size = 15,
  default_prog = { "/opt/homebrew/bin/fish" },
}
"#;
        let mut imp = Imported::new(Source::WezTerm, std::path::Path::new("w.lua"));
        import(src, &mut imp);
        assert_eq!(imp.config.font.family.as_deref(), Some("JetBrains Mono"));
        assert_eq!(imp.config.font.size, 15.0);
        assert_eq!(
            imp.config.shell.program.as_deref(),
            Some("/opt/homebrew/bin/fish")
        );
    }

    #[test]
    fn lua_string_escapes() {
        let toks = tokenize(r#"'a\x1b\65\u{4e2d}\n' [[raw\n]]"#);
        assert_eq!(toks[0], Tok::Str("a\x1bA中\n".into()));
        assert_eq!(toks[1], Tok::Str("raw\\n".into()));
    }
}
