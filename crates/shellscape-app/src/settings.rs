//! The settings page: common settings in the command palette, so they can
//! be changed without knowing TOML. Choosing a row toggles it or opens its
//! choices; the change is written into config.toml (comments kept) and
//! applied at once. Everything else is one row away: "open config file".
//!
//! Ids: `settings:` (the page), `settings:<key>` (a row),
//! `settings:<key>=<value>` (a choice; value is `b:true`, `n:14`, `i:5000`,
//! `s:Dracula` or `unset`), `settings:file`.

use shellscape_config::Config;
use shellscape_config::edit::Value;

use crate::palette::Item;

pub const PREFIX: &str = "settings:";
pub const PLACEHOLDER: &str = "设置：回车修改，改完立即生效，Esc 关闭";
pub const FILE: &str = "settings:file";

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Toggle,
    /// Decimal numbers; `presets` are offered, any other can be typed.
    Float(&'static [f64]),
    Int(&'static [i64]),
    FontFamily,
    Scheme,
    /// A global shortcut, or none.
    Hotkey,
    /// One of fixed values: (TOML string, label).
    Choice(&'static [(&'static str, &'static str)]),
}

const FOLLOW: &[(&str, &str)] = &[("auto", "跟随系统"), ("on", "开"), ("off", "关")];

const SIDEBAR_SHOW: &[(&str, &str)] = &[
    ("auto", "有主机时显示"),
    ("on", "总是显示"),
    ("off", "隐藏"),
];

/// Global shortcuts offered for showing the window.
const HOTKEYS: &[&str] = &["ctrl+`", "alt+space", "ctrl+alt+t", "f12"];

struct Setting {
    key: &'static str,
    label: &'static str,
    kind: Kind,
    keywords: &'static str,
}

const SETTINGS: &[Setting] = &[
    Setting {
        key: "font.family",
        label: "字体",
        kind: Kind::FontFamily,
        keywords: "font family typeface",
    },
    Setting {
        key: "font.size",
        label: "字号",
        kind: Kind::Float(&[10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0, 18.0, 20.0, 24.0]),
        keywords: "font size zoom",
    },
    Setting {
        key: "font.line_height",
        label: "行高",
        kind: Kind::Float(&[1.0, 1.1, 1.2, 1.3, 1.4, 1.5]),
        keywords: "line height spacing",
    },
    Setting {
        key: "colors.scheme",
        label: "配色方案",
        kind: Kind::Scheme,
        keywords: "theme colors scheme 主题 颜色",
    },
    Setting {
        key: "window.padding",
        label: "窗口边距",
        kind: Kind::Float(&[0.0, 2.0, 4.0, 8.0, 12.0, 16.0]),
        keywords: "padding margin",
    },
    Setting {
        key: "window.restore_session",
        label: "启动时恢复上次的标签页和分屏",
        kind: Kind::Toggle,
        keywords: "restore session reopen",
    },
    Setting {
        key: "shell.suggestions",
        label: "输入时显示历史命令提示（按 → 接受）",
        kind: Kind::Toggle,
        keywords: "suggestions autosuggest history completion 补全 提示",
    },
    Setting {
        key: "shell.completion_menu",
        label: "多个文件名都能接上时弹出补全菜单（可点击）",
        kind: Kind::Toggle,
        keywords: "completion menu popup tab 补全 菜单",
    },
    Setting {
        key: "window.hotkey",
        label: "全局快捷键（在任何地方显示/隐藏窗口）",
        kind: Kind::Hotkey,
        keywords: "hotkey global shortcut quake dropdown 呼出",
    },
    Setting {
        key: "window.dropdown",
        label: "全局快捷键呼出时从屏幕顶部下拉",
        kind: Kind::Toggle,
        keywords: "dropdown quake hotkey top 下拉",
    },
    Setting {
        key: "accessibility.high_contrast",
        label: "高对比度配色",
        kind: Kind::Choice(FOLLOW),
        keywords: "accessibility high contrast a11y 无障碍 对比度 视力",
    },
    Setting {
        key: "sidebar.show",
        label: "服务器侧边栏",
        kind: Kind::Choice(SIDEBAR_SHOW),
        keywords: "sidebar servers hosts ssh 侧边栏 服务器 主机",
    },
    Setting {
        key: "sidebar.open_tools",
        label: "双击服务器时同时打开文件和资源监控",
        kind: Kind::Toggle,
        keywords: "sidebar ssh files monitor 侧边栏 文件 监控",
    },
    Setting {
        key: "scrollback",
        label: "回滚行数",
        kind: Kind::Int(&[1000, 5000, 10_000, 50_000, 100_000]),
        keywords: "scrollback history lines buffer",
    },
];

fn find(key: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|s| s.key == key)
}

/// A setting's current value as TOML, `None` when left at the default
/// and the default is "nothing" (system font, no scheme).
fn current(config: &Config, key: &str) -> Option<toml::Value> {
    let mut v = toml::Value::try_from(config).ok()?;
    for part in key.split('.') {
        v = v.get(part)?.clone();
    }
    Some(v)
}

fn show(v: Option<&toml::Value>) -> String {
    match v {
        None => "默认".into(),
        Some(toml::Value::Boolean(true)) => "开".into(),
        Some(toml::Value::Boolean(false)) => "关".into(),
        Some(toml::Value::String(s)) => s.clone(),
        Some(toml::Value::Float(f)) => trim_float(*f),
        Some(other) => other.to_string(),
    }
}

fn trim_float(f: f64) -> String {
    let s = format!("{f:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// The settings page.
pub fn page(config: &Config) -> Vec<Item> {
    let mut out: Vec<Item> = SETTINGS
        .iter()
        .map(|s| Item {
            id: format!("{PREFIX}{}", s.key),
            label: s.label.to_owned(),
            keywords: format!("{} {}", s.key, s.keywords),
            hint: Some(match (current(config, s.key), &s.kind) {
                (None, Kind::Hotkey) => "不使用".to_owned(),
                (Some(toml::Value::String(v)), Kind::Choice(opts)) => opts
                    .iter()
                    .find(|(val, _)| *val == v)
                    .map_or(v, |(_, label)| (*label).to_owned()),
                (v, _) => show(v.as_ref()),
            }),
        })
        .collect();
    out.push(Item {
        id: FILE.to_owned(),
        label: "打开配置文件（快捷键和全部设置）".into(),
        keywords: "config file toml keybindings edit".into(),
        hint: None,
    });
    out
}

/// What choosing an id on the settings palettes does.
#[derive(Debug, Clone, PartialEq)]
pub enum Choice {
    /// Write this value, then show the page again.
    Set(&'static str, Value),
    /// Show the choices for this key.
    Open(&'static str),
    OpenFile,
    /// Typed text that isn't a valid value.
    Invalid(String),
}

pub fn choose(id: &str, config: &Config) -> Option<Choice> {
    let rest = id.strip_prefix(PREFIX)?;
    if id == FILE {
        return Some(Choice::OpenFile);
    }
    let (key, value) = match rest.split_once('=') {
        Some((k, v)) => (k, Some(v)),
        None => (rest, None),
    };
    let s = find(key)?;
    let Some(value) = value else {
        return Some(match s.kind {
            Kind::Toggle => {
                let on = matches!(current(config, key), Some(toml::Value::Boolean(true)));
                Choice::Set(s.key, Value::Bool(!on))
            }
            _ => Choice::Open(s.key),
        });
    };
    let bad = || Choice::Invalid(format!("{}：无效的值", s.label));
    Some(if value == "unset" {
        Choice::Set(s.key, Value::Unset)
    } else if let Some(n) = value.strip_prefix("n:") {
        match n.trim().parse::<f64>() {
            Ok(f) if f.is_finite() && f >= 0.0 => Choice::Set(s.key, Value::Float(f)),
            _ => bad(),
        }
    } else if let Some(n) = value.strip_prefix("i:") {
        match n.trim().replace([',', '_'], "").parse::<i64>() {
            Ok(i) if i >= 0 => Choice::Set(s.key, Value::Int(i)),
            _ => bad(),
        }
    } else if let Some(text) = value.strip_prefix("s:") {
        Choice::Set(s.key, Value::Str(text.trim().to_owned()))
    } else {
        bad()
    })
}

/// The scheme a palette row would set: `Some(Some(name))`, or
/// `Some(None)` for the default colors. `None` for any other row.
pub fn scheme_row(id: &str) -> Option<Option<String>> {
    let value = id.strip_prefix(PREFIX)?.strip_prefix("colors.scheme=")?;
    match value {
        "unset" => Some(None),
        v => v.strip_prefix("s:").map(|n| Some(n.to_owned())),
    }
}

/// The choices for `key`, the current one marked, and the free-input
/// prefix (so another value can be typed).
/// `plugin_schemes` are color schemes from plugins, listed first.
pub fn options(
    key: &str,
    config: &Config,
    fonts: &[String],
    plugin_schemes: &[String],
) -> (Vec<Item>, Option<String>, String) {
    let Some(s) = find(key) else {
        return (Vec::new(), None, PLACEHOLDER.into());
    };
    let now = current(config, key);
    let row = |value: String, label: String, current: bool| Item {
        id: format!("{PREFIX}{key}={value}"),
        keywords: String::new(),
        hint: current.then(|| "当前".to_owned()),
        label,
    };
    let now_str = now.as_ref().and_then(|v| v.as_str()).map(str::to_owned);
    match s.kind {
        Kind::Toggle => (Vec::new(), None, PLACEHOLDER.into()),
        Kind::Float(presets) => {
            let now = now.as_ref().and_then(toml::Value::as_float);
            let items = presets
                .iter()
                .map(|p| row(format!("n:{p}"), trim_float(*p), now == Some(*p)))
                .collect();
            (
                items,
                Some(format!("{PREFIX}{key}=n:")),
                format!("{}：选一个，或输入数字后回车", s.label),
            )
        }
        Kind::Int(presets) => {
            let now = now.as_ref().and_then(toml::Value::as_integer);
            let items = presets
                .iter()
                .map(|p| row(format!("i:{p}"), p.to_string(), now == Some(*p)))
                .collect();
            (
                items,
                Some(format!("{PREFIX}{key}=i:")),
                format!("{}：选一个，或输入数字后回车", s.label),
            )
        }
        Kind::Choice(opts) => {
            let items = opts
                .iter()
                .map(|(v, label)| {
                    row(
                        format!("s:{v}"),
                        (*label).to_owned(),
                        now_str.as_deref() == Some(*v),
                    )
                })
                .collect();
            (items, None, format!("{}：选一个", s.label))
        }
        Kind::Hotkey => {
            let mut items = vec![row("unset".into(), "不使用".into(), now_str.is_none())];
            items.extend(HOTKEYS.iter().map(|k| {
                let cur = now_str.as_deref() == Some(*k);
                row(format!("s:{k}"), (*k).to_owned(), cur)
            }));
            let hint = "全局快捷键：选一个，或输入组合键（如 cmd+shift+space）后回车".to_owned();
            (items, Some(format!("{PREFIX}{key}=s:")), hint)
        }
        Kind::FontFamily | Kind::Scheme => {
            let names: Vec<String> = if s.kind == Kind::Scheme {
                plugin_schemes
                    .iter()
                    .cloned()
                    .chain(shellscape_config::schemes::names().map(str::to_owned))
                    .collect()
            } else {
                fonts.to_vec()
            };
            let default = if s.kind == Kind::Scheme {
                "默认配色"
            } else {
                "系统默认等宽字体"
            };
            let names_len = names.len();
            let mut items = vec![row("unset".into(), default.into(), now_str.is_none())];
            items.extend(names.into_iter().map(|n| {
                let cur = now_str.as_deref() == Some(n.as_str());
                row(format!("s:{n}"), n.clone(), cur)
            }));
            let hint = if s.kind == Kind::Scheme {
                format!(
                    "配色方案（{} 套）：上下键实时预览，回车套用，Esc 取消",
                    names_len
                )
            } else {
                "字体：输入名称搜索已安装的等宽字体，或输入任意字体名后回车".to_owned()
            };
            let free = (s.kind == Kind::FontFamily).then(|| format!("{PREFIX}{key}=s:"));
            (items, free, hint)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_shows_current_values() {
        let mut c = Config::default();
        c.font.size = 15.0;
        c.colors.scheme = Some("Dracula".into());
        let page = page(&c);
        let hint = |id: &str| {
            page.iter()
                .find(|i| i.id == format!("{PREFIX}{id}"))
                .and_then(|i| i.hint.clone())
        };
        assert_eq!(hint("font.size").as_deref(), Some("15"));
        assert_eq!(hint("colors.scheme").as_deref(), Some("Dracula"));
        assert_eq!(hint("font.family").as_deref(), Some("默认"));
        assert_eq!(hint("window.restore_session").as_deref(), Some("开"));
        assert!(page.iter().any(|i| i.id == FILE));
        assert_eq!(
            hint("accessibility.high_contrast").as_deref(),
            Some("跟随系统")
        );
    }

    #[test]
    fn high_contrast_choices() {
        let c = Config::default();
        assert_eq!(
            choose("settings:accessibility.high_contrast", &c),
            Some(Choice::Open("accessibility.high_contrast"))
        );
        let (items, free, _) = options("accessibility.high_contrast", &c, &[], &[]);
        assert!(free.is_none());
        let labels: Vec<_> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["跟随系统", "开", "关"]);
        assert_eq!(items[0].hint.as_deref(), Some("当前"));
        assert_eq!(
            choose(&items[1].id, &c),
            Some(Choice::Set(
                "accessibility.high_contrast",
                Value::Str("on".into())
            ))
        );
    }

    #[test]
    fn choosing_rows_and_values() {
        let c = Config::default();
        assert_eq!(
            choose("settings:window.restore_session", &c),
            Some(Choice::Set("window.restore_session", Value::Bool(false)))
        );
        assert_eq!(
            choose("settings:font.size", &c),
            Some(Choice::Open("font.size"))
        );
        assert_eq!(
            choose("settings:font.size=n:17.5", &c),
            Some(Choice::Set("font.size", Value::Float(17.5)))
        );
        assert!(matches!(
            choose("settings:font.size=n:big", &c),
            Some(Choice::Invalid(_))
        ));
        assert_eq!(
            choose("settings:scrollback=i:20,000", &c),
            Some(Choice::Set("scrollback", Value::Int(20_000)))
        );
        assert_eq!(
            choose("settings:colors.scheme=unset", &c),
            Some(Choice::Set("colors.scheme", Value::Unset))
        );
        assert_eq!(choose(FILE, &c), Some(Choice::OpenFile));
        assert_eq!(choose("split-right", &c), None);
    }

    #[test]
    fn options_mark_the_current_value_and_take_typed_ones() {
        let c = Config::default();
        let (items, free, _) = options("font.size", &c, &[], &[]);
        let marked: Vec<_> = items.iter().filter(|i| i.hint.is_some()).collect();
        assert_eq!(marked.len(), 1);
        assert_eq!(free.as_deref(), Some("settings:font.size=n:"));
        let (items, free, _) = options("font.family", &c, &["Menlo".into()], &[]);
        assert_eq!(items[0].hint.as_deref(), Some("当前"));
        assert_eq!(items[1].id, "settings:font.family=s:Menlo");
        assert!(free.is_some());
        let (items, free, _) = options("colors.scheme", &c, &[], &["Mine".into()]);
        assert!(items.len() > 300);
        assert_eq!(items[1].id, "settings:colors.scheme=s:Mine");
        assert!(free.is_none());
        assert_eq!(scheme_row(&items[1].id), Some(Some("Mine".into())));
        assert_eq!(scheme_row(&items[0].id), Some(None));
        assert_eq!(scheme_row("settings:font.size=n:14"), None);
    }

    #[test]
    fn every_setting_exists_in_the_config() {
        let mut c = Config::default();
        c.font.family = Some("x".into());
        c.colors.scheme = Some("x".into());
        c.window.hotkey = Some("f12".into());
        for s in SETTINGS {
            assert!(
                current(&c, s.key).is_some(),
                "{} is not a config key",
                s.key
            );
        }
    }
}
