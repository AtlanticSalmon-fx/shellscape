//! Bring settings over from the terminal someone already uses, so
//! switching costs nothing: font, colors, padding, shell, scrollback and
//! key bindings from iTerm2, WezTerm or Alacritty.
//!
//! Each importer turns the other terminal's file into a [`Config`] plus
//! notes on what came over and what didn't; [`to_toml`] writes that out as
//! a commented `config.toml`.

mod alacritty;
mod iterm2;
mod wezterm;

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::{Binding, Config};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    ITerm2,
    WezTerm,
    Alacritty,
}

impl Source {
    pub const ALL: [Source; 3] = [Source::ITerm2, Source::WezTerm, Source::Alacritty];

    pub fn name(self) -> &'static str {
        match self {
            Source::ITerm2 => "iTerm2",
            Source::WezTerm => "WezTerm",
            Source::Alacritty => "Alacritty",
        }
    }

    /// `"iterm2"`, `"wezterm"`, `"alacritty"` (case-insensitive).
    pub fn parse(s: &str) -> Option<Source> {
        Source::ALL
            .into_iter()
            .find(|src| src.name().eq_ignore_ascii_case(s.trim()))
    }

    /// Where this terminal keeps its settings, first match wins.
    fn candidates(self, home: &Path) -> Vec<PathBuf> {
        let xdg = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".config"));
        match self {
            Source::ITerm2 => vec![home.join("Library/Preferences/com.googlecode.iterm2.plist")],
            Source::WezTerm => vec![home.join(".wezterm.lua"), xdg.join("wezterm/wezterm.lua")],
            Source::Alacritty => vec![
                xdg.join("alacritty/alacritty.toml"),
                home.join(".alacritty.toml"),
                xdg.join("alacritty.toml"),
            ],
        }
    }
}

/// One terminal's settings, converted.
#[derive(Debug, Clone)]
pub struct Imported {
    pub source: Source,
    pub path: PathBuf,
    pub config: Config,
    /// What came over, for the user.
    pub imported: Vec<String>,
    /// What couldn't be brought over, for the user.
    pub skipped: Vec<String>,
}

impl Imported {
    fn new(source: Source, path: &Path) -> Self {
        Self {
            source,
            path: path.to_path_buf(),
            config: Config::default(),
            imported: Vec::new(),
            skipped: Vec::new(),
        }
    }

    /// A short line for a notice: "已从 iTerm2 导入：字体、配色、3 个快捷键".
    pub fn summary(&self) -> String {
        if self.imported.is_empty() {
            format!("在 {} 的配置里没有找到可导入的设置", self.source.name())
        } else {
            format!(
                "已从 {} 导入：{}",
                self.source.name(),
                self.imported.join("、")
            )
        }
    }

    fn bind(&mut self, combo: Option<String>, binding: Binding) {
        if let Some(c) = combo {
            self.config.keybindings.insert(c, binding);
        }
    }

    /// Record "N 个快捷键" if any came over.
    fn note_keys(&mut self) {
        let n = self.config.keybindings.len();
        if n > 0 {
            self.imported.push(format!("{n} 个快捷键"));
        }
    }
}

/// Terminals with settings on this machine, most recently changed first
/// (that is most likely the one in use).
pub fn detect(home: &Path) -> Vec<(Source, PathBuf)> {
    let mut found: Vec<(Source, PathBuf, SystemTime)> = Source::ALL
        .into_iter()
        .filter_map(|src| {
            let path = src.candidates(home).into_iter().find(|p| p.is_file())?;
            let modified = std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            Some((src, path, modified))
        })
        .collect();
    found.sort_by_key(|f| std::cmp::Reverse(f.2));
    found.into_iter().map(|(s, p, _)| (s, p)).collect()
}

/// Find `source`'s settings under `home`.
pub fn locate(source: Source, home: &Path) -> Option<PathBuf> {
    source.candidates(home).into_iter().find(|p| p.is_file())
}

/// Convert one terminal's settings file.
pub fn import(source: Source, path: &Path) -> Result<Imported, String> {
    let mut out = Imported::new(source, path);
    match source {
        Source::ITerm2 => iterm2::import(path, &mut out)?,
        Source::WezTerm => {
            let text =
                std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
            wezterm::import(&text, &mut out);
        }
        Source::Alacritty => alacritty::import(path, &mut out)?,
    }
    out.note_keys();
    Ok(out)
}

/// The config file for an import: a header saying where it came from and
/// what didn't make it, then the settings.
pub fn to_toml(imp: &Imported) -> String {
    let mut s = String::new();
    s.push_str(&format!(
        "# Shellscape 配置，从 {} 导入：{}\n",
        imp.source.name(),
        imp.path.display()
    ));
    if !imp.skipped.is_empty() {
        s.push_str("# 以下设置没有导入：\n");
        for k in &imp.skipped {
            s.push_str(&format!("#   - {k}\n"));
        }
    }
    s.push_str("# 保存后立即生效。全部选项见 README 的\"配置\"一节。\n\n");
    s.push_str(&settings_toml(&imp.config));
    s
}

/// The settings that differ from the defaults, with key bindings written
/// one per line (`"cmd+k" = { send = "\u000c" }`).
pub fn settings_toml(config: &Config) -> String {
    let mut out = String::new();
    if let (Ok(mut v), Ok(d)) = (
        toml::Value::try_from(config),
        toml::Value::try_from(Config::default()),
    ) {
        if let Some(t) = v.as_table_mut() {
            t.remove("keybindings");
        }
        prune(&mut v, &d);
        if v.as_table().is_some_and(|t| !t.is_empty()) {
            out.push_str(&toml::to_string_pretty(&v).unwrap_or_default());
        }
    }
    if !config.keybindings.is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str("[keybindings]\n");
        for (combo, b) in &config.keybindings {
            let value = match b {
                Binding::Action(a) => quote(a),
                Binding::Send { send } => format!("{{ send = {} }}", quote(send)),
            };
            out.push_str(&format!("{} = {value}\n", quote(combo)));
        }
    }
    out
}

/// Drop what equals the default, then tables left empty.
fn prune(v: &mut toml::Value, default: &toml::Value) {
    let (Some(t), Some(d)) = (v.as_table_mut(), default.as_table()) else {
        return;
    };
    t.retain(|k, val| match d.get(k) {
        Some(dv) if dv == val => false,
        Some(dv) => {
            prune(val, dv);
            !val.as_table().is_some_and(|t| t.is_empty())
        }
        None => !val.as_table().is_some_and(|t| t.is_empty()),
    });
}

/// A TOML basic string.
fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The config file written when there is nothing to import: every
/// setting, commented out at its default, so they're easy to discover.
pub fn template() -> String {
    let body = toml::to_string_pretty(&Config::default()).unwrap_or_default();
    let mut s = String::from(
        "# Shellscape 配置。保存后立即生效；去掉行首的 # 即可修改。\n\
         # 快捷键示例：\n\
         # [keybindings]\n\
         # \"cmd+shift+t\" = \"new-tab\"\n\
         # \"cmd+d\" = \"none\"\n\n",
    );
    for line in body.lines() {
        if line.is_empty() || line.starts_with('[') {
            s.push_str(line);
        } else {
            s.push_str("# ");
            s.push_str(line);
        }
        s.push('\n');
    }
    s
}

/// Shortcut text in our syntax from modifier flags and a key name.
fn combo(cmd: bool, ctrl: bool, alt: bool, shift: bool, key: &str) -> String {
    let mut s = String::new();
    for (on, name) in [(cmd, "cmd"), (ctrl, "ctrl"), (alt, "alt"), (shift, "shift")] {
        if on {
            s.push_str(name);
            s.push('+');
        }
    }
    s.push_str(key);
    s
}

/// Normalize another terminal's key name to ours (`"Return"` -> `"enter"`,
/// `"Key1"` -> `"1"`). `None` if we have no such key.
fn key_name(k: &str) -> Option<String> {
    let l = k.trim().to_ascii_lowercase();
    let l = l
        .strip_prefix("key")
        .filter(|d| d.len() == 1)
        .unwrap_or(&l)
        .to_string();
    let named = match l.as_str() {
        "return" | "enter" => "enter",
        "back" | "backspace" => "backspace",
        "escape" | "esc" => "esc",
        "arrowup" | "up" | "uparrow" => "up",
        "arrowdown" | "down" | "downarrow" => "down",
        "arrowleft" | "left" | "leftarrow" => "left",
        "arrowright" | "right" | "rightarrow" => "right",
        "pageup" | "pgup" => "pageup",
        "pagedown" | "pgdn" => "pagedown",
        "delete" | "del" => "delete",
        "leftbracket" | "bracketleft" => "[",
        "rightbracket" | "bracketright" => "]",
        "minus" => "-",
        "equals" | "equal" | "plus" => "=",
        "comma" => ",",
        "period" => ".",
        "slash" => "/",
        "backslash" => "\\",
        "semicolon" => ";",
        "grave" | "backquote" => "`",
        "space" | "tab" | "home" | "end" | "insert" => l.as_str(),
        _ => "",
    };
    if !named.is_empty() {
        return Some(named.to_string());
    }
    let mut chars = l.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphanumeric() || "[];',./\\-=`".contains(c) => {
            Some(c.to_string())
        }
        _ => {
            let f = l.strip_prefix('f')?.parse::<u8>().ok()?;
            (1..=12).contains(&f).then(|| l.clone())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_names() {
        assert_eq!(key_name("Return").as_deref(), Some("enter"));
        assert_eq!(key_name("Key1").as_deref(), Some("1"));
        assert_eq!(key_name("K").as_deref(), Some("k"));
        assert_eq!(key_name("F5").as_deref(), Some("f5"));
        assert_eq!(key_name("LeftBracket").as_deref(), Some("["));
        assert_eq!(key_name("NumpadEnter"), None);
        assert_eq!(combo(true, false, false, true, "d"), "cmd+shift+d");
    }

    #[test]
    fn writes_only_what_differs() {
        let mut c = Config::default();
        c.font.size = 17.0;
        c.colors.normal.red = Some("#ff0000".into());
        c.keybindings.insert(
            "cmd+k".into(),
            Binding::Send {
                send: "\x0c\"q\\\n".into(),
            },
        );
        c.keybindings
            .insert("cmd+t".into(), Binding::Action("none".into()));
        let text = settings_toml(&c);
        assert!(!text.contains("width"), "{text}");
        assert!(!text.contains("bright"), "{text}");
        assert!(!text.contains("[shell]"), "{text}");
        assert!(
            text.contains(r#""cmd+k" = { send = "\u000C\"q\\\n" }"#),
            "{text}"
        );
        assert!(text.contains(r#""cmd+t" = "none""#), "{text}");
        assert_eq!(Config::parse(&text).unwrap(), c);
        assert_eq!(settings_toml(&Config::default()), "");
    }

    #[test]
    fn template_parses_to_defaults() {
        assert_eq!(Config::parse(&template()).unwrap(), Config::default());
    }

    #[test]
    fn detect_prefers_the_newest() {
        let home = std::env::temp_dir().join(format!("shellscape-detect-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".config/alacritty")).unwrap();
        std::fs::write(home.join(".wezterm.lua"), "return {}").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(home.join(".alacritty.toml"), "").unwrap();
        let found = detect(&home);
        assert_eq!(found[0].0, Source::Alacritty, "{found:?}");
        assert_eq!(found[1].0, Source::WezTerm);
        assert_eq!(Source::parse("iterm2"), Some(Source::ITerm2));
        std::fs::remove_dir_all(&home).unwrap();
    }
}
