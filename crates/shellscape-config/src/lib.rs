//! User configuration.
//!
//! Static settings live in TOML (`~/.config/shellscape/config.toml`, or the
//! platform config dir). Programmable behaviour (keybindings with logic,
//! custom commands) is meant to go through WASM plugins rather than a
//! scripting language in the config, so there is exactly one extension
//! mechanism.
//!
//! The file is re-read while the app runs (see [`Watcher`]); a broken file
//! keeps the last good settings and reports why.

pub mod edit;
pub mod import;
pub mod schemes;
mod watch;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use shellscape_core::{Rgb, Theme};

pub use watch::Watcher;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub font: FontConfig,
    pub shell: ShellConfig,
    pub window: WindowConfig,
    pub scrollback: usize,
    pub colors: ColorsConfig,
    /// `"cmd+shift+d" = "split-down"`, `"ctrl+alt+x" = { send = "…" }`, or
    /// `"cmd+k" = "none"` to free a default shortcut.
    pub keybindings: BTreeMap<String, Binding>,
    pub accessibility: AccessibilityConfig,
    pub sidebar: SidebarConfig,
    pub market: MarketConfig,
}

/// The plugin and theme market.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MarketConfig {
    /// URL (or path) of the market index; the Shellscape repository's
    /// `market/index.json` when unset.
    pub index: Option<String>,
}

/// The server sidebar on the left of the window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarConfig {
    /// `"auto"` shows it when there are saved or `~/.ssh/config` hosts.
    pub show: Follow,
    /// Double-clicking a host also opens its file browser and monitor
    /// once connected.
    pub open_tools: bool,
    /// Width in cells.
    pub width: u16,
}

impl Default for SidebarConfig {
    fn default() -> Self {
        Self {
            show: Follow::Auto,
            open_tools: true,
            width: 24,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AccessibilityConfig {
    /// High-contrast colors: follow the system setting, or always on/off.
    pub high_contrast: Follow,
}

/// A setting that follows the operating system unless forced.
/// Written as `"auto"`, `"on"` or `"off"` (`true`/`false` also work).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Follow {
    #[default]
    Auto,
    On,
    Off,
}

impl Follow {
    /// Whether it is on, given the system's setting.
    pub fn resolve(self, system: impl FnOnce() -> bool) -> bool {
        match self {
            Follow::Auto => system(),
            Follow::On => true,
            Follow::Off => false,
        }
    }
}

impl<'de> Deserialize<'de> for Follow {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Bool(bool),
            Str(String),
        }
        match Raw::deserialize(d)? {
            Raw::Bool(true) => Ok(Follow::On),
            Raw::Bool(false) => Ok(Follow::Off),
            Raw::Str(s) => match s.to_ascii_lowercase().as_str() {
                "auto" | "system" => Ok(Follow::Auto),
                "on" | "true" | "yes" => Ok(Follow::On),
                "off" | "false" | "no" => Ok(Follow::Off),
                _ => Err(serde::de::Error::custom(format!(
                    "expected \"auto\", \"on\" or \"off\", got \"{s}\""
                ))),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FontConfig {
    /// Font family; `None` = system monospace.
    pub family: Option<String>,
    /// Font for Chinese/Japanese/Korean; `None` = pick an installed one.
    pub cjk_family: Option<String>,
    pub size: f32,
    pub line_height: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellConfig {
    /// Program to launch; `None` = login shell from the environment.
    pub program: Option<String>,
    pub args: Vec<String>,
    /// Suggest the rest of the command from history as you type (gray
    /// text after the cursor; → accepts it).
    pub suggestions: bool,
    /// When several files or directories could finish the path being
    /// typed, list them under the cursor (click one, or ↓ then Enter).
    pub completion_menu: bool,
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self {
            program: None,
            args: Vec::new(),
            suggestions: true,
            completion_menu: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowConfig {
    pub width: u32,
    pub height: u32,
    pub padding: f32,
    /// Reopen the last tabs, splits and directories on start.
    pub restore_session: bool,
    /// System-wide shortcut that shows/hides the window from any app,
    /// e.g. `"ctrl+`"`. Off when unset.
    pub hotkey: Option<String>,
    /// With `hotkey`: drop down from the top of the screen, full width.
    pub dropdown: bool,
}

/// Colors as `#rrggbb` strings; anything left out keeps the default theme.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColorsConfig {
    /// A built-in scheme to start from (`"Dracula"`, `"Tokyo Night"`, …);
    /// the colors below override it.
    pub scheme: Option<String>,
    pub foreground: Option<String>,
    pub background: Option<String>,
    pub cursor: Option<String>,
    pub selection: Option<String>,
    pub normal: AnsiColors,
    pub bright: AnsiColors,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AnsiColors {
    pub black: Option<String>,
    pub red: Option<String>,
    pub green: Option<String>,
    pub yellow: Option<String>,
    pub blue: Option<String>,
    pub magenta: Option<String>,
    pub cyan: Option<String>,
    pub white: Option<String>,
}

impl AnsiColors {
    fn slots(&self) -> [(&'static str, &Option<String>); 8] {
        [
            ("black", &self.black),
            ("red", &self.red),
            ("green", &self.green),
            ("yellow", &self.yellow),
            ("blue", &self.blue),
            ("magenta", &self.magenta),
            ("cyan", &self.cyan),
            ("white", &self.white),
        ]
    }

    /// Set from 8 colors in ANSI order.
    pub fn from_list(colors: &[Rgb]) -> Self {
        let get = |i: usize| colors.get(i).map(|c| c.to_hex());
        Self {
            black: get(0),
            red: get(1),
            green: get(2),
            yellow: get(3),
            blue: get(4),
            magenta: get(5),
            cyan: get(6),
            white: get(7),
        }
    }
}

/// What a key combination does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Binding {
    /// A named action (`"new-tab"`, `"find"`, …) or `"none"`.
    Action(String),
    /// Send text to the program, as if typed (escape sequences included).
    Send { send: String },
}

impl Default for Config {
    fn default() -> Self {
        Self {
            font: FontConfig::default(),
            shell: ShellConfig::default(),
            window: WindowConfig::default(),
            scrollback: 10_000,
            colors: ColorsConfig::default(),
            keybindings: BTreeMap::new(),
            accessibility: AccessibilityConfig::default(),
            sidebar: SidebarConfig::default(),
            market: MarketConfig::default(),
        }
    }
}

impl Default for FontConfig {
    fn default() -> Self {
        Self {
            family: None,
            cjk_family: None,
            size: 15.0,
            line_height: 1.25,
        }
    }
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            width: 960,
            height: 600,
            padding: 8.0,
            restore_session: true,
            hotkey: None,
            dropdown: false,
        }
    }
}

impl ColorsConfig {
    /// A theme file: the `[colors]` keys, either at the top level or under
    /// a `[colors]` table.
    pub fn parse_file(text: &str) -> Result<Self, String> {
        let mut table: toml::Table = toml::from_str(text).map_err(|e| e.message().to_owned())?;
        let value = match table.remove("colors") {
            Some(colors) if table.is_empty() => colors,
            Some(_) => return Err("put every color under [colors]".into()),
            None => toml::Value::Table(table),
        };
        value
            .try_into()
            .map_err(|e: toml::de::Error| e.message().to_owned())
    }

    /// The theme these colors describe, on top of the default one. Bad
    /// values are skipped and reported in `warnings`.
    pub fn theme(&self, warnings: &mut Vec<String>) -> Theme {
        self.theme_with(&|_| None, warnings)
    }

    /// Like [`theme`](Self::theme), with `extra` consulted for scheme
    /// names that are not built in (themes from plugins).
    pub fn theme_with(
        &self,
        extra: &dyn Fn(&str) -> Option<Theme>,
        warnings: &mut Vec<String>,
    ) -> Theme {
        let mut t = Theme::default();
        if let Some(name) = &self.scheme {
            match crate::schemes::find(name)
                .map(|(_, scheme)| scheme)
                .or_else(|| extra(name))
            {
                Some(scheme) => t = scheme,
                None => warnings.push(format!("colors.scheme: no scheme called \"{name}\"")),
            }
        }
        let mut parse = |name: &str, v: &Option<String>| -> Option<Rgb> {
            let s = v.as_ref()?;
            let c = Rgb::parse_hex(s);
            if c.is_none() {
                warnings.push(format!("colors.{name}: \"{s}\" is not a #rrggbb color"));
            }
            c
        };
        if let Some(c) = parse("foreground", &self.foreground) {
            t.foreground = c;
        }
        if let Some(c) = parse("background", &self.background) {
            t.background = c;
        }
        t.cursor = parse("cursor", &self.cursor).or(t.cursor);
        t.selection = parse("selection", &self.selection).or(t.selection);
        for (base, group, set) in [(0, "normal", &self.normal), (8, "bright", &self.bright)] {
            for (i, (name, v)) in set.slots().into_iter().enumerate() {
                if let Some(c) = parse(&format!("{group}.{name}"), v) {
                    t.ansi[base + i] = c;
                }
            }
        }
        t
    }

    /// The config form of a theme (every color spelled out).
    pub fn from_theme(t: &Theme) -> Self {
        Self {
            scheme: None,
            foreground: Some(t.foreground.to_hex()),
            background: Some(t.background.to_hex()),
            cursor: t.cursor.map(Rgb::to_hex),
            selection: t.selection.map(Rgb::to_hex),
            normal: AnsiColors::from_list(&t.ansi[..8]),
            bright: AnsiColors::from_list(&t.ansi[8..]),
        }
    }
}

impl Config {
    /// Where the config is read from: `$SHELLSCAPE_CONFIG`, else
    /// `~/.config/shellscape/config.toml` (also on macOS, like most
    /// terminals), else the platform config dir if a file is already there.
    pub fn path() -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("SHELLSCAPE_CONFIG") {
            return Some(PathBuf::from(p));
        }
        let xdg = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| dirs::home_dir().map(|h| h.join(".config")))
            .map(|d| d.join("shellscape").join("config.toml"));
        let platform = dirs::config_dir().map(|d| d.join("shellscape").join("config.toml"));
        if cfg!(windows) {
            return platform;
        }
        match (xdg, platform) {
            (Some(x), Some(p)) if !x.exists() && p.exists() => Some(p),
            (x, p) => x.or(p),
        }
    }

    /// Parse a config file's text.
    pub fn parse(text: &str) -> Result<Self, String> {
        toml::from_str(text).map_err(|e| e.to_string())
    }

    /// Read `path`. A missing file is the default config; a broken one is
    /// an error with a message for the user.
    pub fn load_from(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(s) => Self::parse(&s).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Load from disk, falling back to defaults on any problem.
    pub fn load() -> Self {
        let Some(path) = Self::path() else {
            return Self::default();
        };
        Self::load_from(&path).unwrap_or_else(|e| {
            log::warn!("invalid config: {e}");
            Self::default()
        })
    }

    /// The theme from `[colors]`, with problems reported in `warnings`.
    pub fn theme(&self, warnings: &mut Vec<String>) -> Theme {
        self.colors.theme(warnings)
    }

    /// The theme from `[colors]`, looking up unknown scheme names in `extra`.
    pub fn theme_with(
        &self,
        extra: &dyn Fn(&str) -> Option<Theme>,
        warnings: &mut Vec<String>,
    ) -> Theme {
        self.colors.theme_with(extra, warnings)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sidebar_defaults_and_overrides() {
        let c = Config::default();
        assert_eq!(c.sidebar.show, Follow::Auto);
        assert!(c.sidebar.open_tools);
        let c: Config =
            toml::from_str("[sidebar]\nshow = false\nopen_tools = false\nwidth = 30").unwrap();
        assert_eq!(c.sidebar.show, Follow::Off);
        assert!(!c.sidebar.open_tools);
        assert_eq!(c.sidebar.width, 30);
    }

    #[test]
    fn high_contrast_follows_the_system_unless_forced() {
        let c: Config = toml::from_str("[accessibility]\nhigh_contrast = \"on\"").unwrap();
        assert_eq!(c.accessibility.high_contrast, Follow::On);
        let c: Config = toml::from_str("[accessibility]\nhigh_contrast = false").unwrap();
        assert_eq!(c.accessibility.high_contrast, Follow::Off);
        let c: Config = toml::from_str("").unwrap();
        assert!(c.accessibility.high_contrast.resolve(|| true));
        assert!(!c.accessibility.high_contrast.resolve(|| false));
        assert!(toml::from_str::<Config>("[accessibility]\nhigh_contrast = \"loud\"").is_err());
        // Round-trips as a plain string.
        let mut c = Config::default();
        c.accessibility.high_contrast = Follow::Off;
        let text = toml::to_string(&c).unwrap();
        assert!(text.contains("high_contrast = \"off\""), "{text}");
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), c);
    }

    use super::*;

    #[test]
    fn partial_toml_uses_defaults() {
        let c: Config = toml::from_str("[font]\nsize = 18.0\n").unwrap();
        assert_eq!(c.font.size, 18.0);
        assert_eq!(c.scrollback, 10_000);
        assert_eq!(c.theme(&mut Vec::new()), Theme::default());
    }

    #[test]
    fn colors_and_keybindings() {
        let c = Config::parse(
            r##"
            [colors]
            background = "#000000"
            cursor = "#ff0000"
            selection = "nope"
            [colors.normal]
            red = "#110000"
            [colors.bright]
            white = "#fefefe"

            [keybindings]
            "cmd+k" = "none"
            "cmd+shift+d" = "split-down"
            "ctrl+alt+x" = { send = "\u001b[A" }
            "##,
        )
        .unwrap();
        let mut warnings = Vec::new();
        let t = c.theme(&mut warnings);
        assert_eq!(t.background, Rgb::new(0, 0, 0));
        assert_eq!(t.cursor, Some(Rgb::new(255, 0, 0)));
        assert_eq!(t.ansi[1], Rgb::new(0x11, 0, 0));
        assert_eq!(t.ansi[15], Rgb::new(0xfe, 0xfe, 0xfe));
        assert_eq!(t.foreground, Theme::default().foreground);
        assert_eq!(t.selection, None);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("selection"));

        assert_eq!(c.keybindings["cmd+k"], Binding::Action("none".into()));
        assert_eq!(
            c.keybindings["ctrl+alt+x"],
            Binding::Send {
                send: "\x1b[A".into()
            }
        );
    }

    #[test]
    fn scheme_then_overrides() {
        let c = Config::parse(
            r##"
            [colors]
            scheme = "Tokyo Night"
            background = "#000000"
            "##,
        )
        .unwrap();
        let mut w = Vec::new();
        let t = c.theme(&mut w);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(t.background, Rgb::new(0, 0, 0));
        assert_eq!(t.foreground, Rgb::new(0xc0, 0xca, 0xf5));
        let bad = Config::parse("[colors]\nscheme = \"nope\"").unwrap();
        bad.theme(&mut w);
        assert_eq!(w.len(), 1);
    }

    #[test]
    fn theme_round_trips_through_config() {
        let t = Theme {
            cursor: Some(Rgb::new(1, 2, 3)),
            ..Default::default()
        };
        let c = ColorsConfig::from_theme(&t);
        assert_eq!(c.theme(&mut Vec::new()), t);
    }

    #[test]
    fn broken_file_is_an_error_missing_file_is_default() {
        let dir = std::env::temp_dir().join(format!("shellscape-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.toml");
        assert_eq!(Config::load_from(&p).unwrap(), Config::default());
        std::fs::write(&p, "[font\nsize = 1").unwrap();
        let e = Config::load_from(&p).unwrap_err();
        assert!(e.contains("config.toml"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
