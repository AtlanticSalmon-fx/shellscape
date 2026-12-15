//! iTerm2: the default profile in `com.googlecode.iterm2.plist` (binary or
//! XML plist).

use std::path::Path;

use plist::{Dictionary, Value};
use shellscape_core::Rgb;

use super::{Imported, combo};
use crate::{AnsiColors, Binding};

pub fn import(path: &Path, out: &mut Imported) -> Result<(), String> {
    let root = Value::from_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let root = root
        .as_dictionary()
        .ok_or_else(|| format!("{}: not a preferences file", path.display()))?;
    let Some(profile) = default_profile(root) else {
        out.skipped
            .push("没有找到 iTerm2 的默认描述文件（Profile）".into());
        return Ok(());
    };
    apply_profile(profile, out);
    // App-wide key bindings, then the profile's own (which win).
    let mut unsupported = 0;
    for map in [root.get("GlobalKeyMap"), profile.get("Keyboard Map")] {
        if let Some(map) = map.and_then(Value::as_dictionary) {
            unsupported += keys(map, out);
        }
    }
    if unsupported > 0 {
        out.skipped.push(format!(
            "{unsupported} 个快捷键（菜单项、切换描述文件等 Shellscape 没有的动作）"
        ));
    }
    Ok(())
}

/// The profile whose `Guid` is `Default Bookmark Guid`, else the first.
fn default_profile(root: &Dictionary) -> Option<&Dictionary> {
    let profiles = root.get("New Bookmarks")?.as_array()?;
    let guid = root.get("Default Bookmark Guid").and_then(Value::as_string);
    profiles
        .iter()
        .filter_map(Value::as_dictionary)
        .find(|p| guid.is_some() && p.get("Guid").and_then(Value::as_string) == guid)
        .or_else(|| profiles.first()?.as_dictionary())
}

/// `{ "Red Component" = 0.5, … }` -> `#rrggbb` (sRGB; iTerm2's other
/// color spaces are close enough for a starting point).
fn color(d: &Dictionary, key: &str) -> Option<String> {
    let c = d.get(key)?.as_dictionary()?;
    let comp = |name: &str| {
        let v = c.get(name)?;
        let f = v
            .as_real()
            .or_else(|| v.as_signed_integer().map(|i| i as f64))?;
        Some((f.clamp(0.0, 1.0) * 255.0).round() as u8)
    };
    Some(
        Rgb::new(
            comp("Red Component")?,
            comp("Green Component")?,
            comp("Blue Component")?,
        )
        .to_hex(),
    )
}

/// "JetBrainsMono-Regular 13" -> ("JetBrainsMono-Regular", 13.0). The
/// renderer resolves PostScript names to families.
fn parse_font(s: &str) -> Option<(String, f32)> {
    let (name, size) = s.trim().rsplit_once(' ')?;
    Some((name.to_owned(), size.parse().ok()?))
}

fn apply_profile(p: &Dictionary, out: &mut Imported) {
    let cfg = &mut out.config;
    if let Some((family, size)) = p
        .get("Normal Font")
        .and_then(Value::as_string)
        .and_then(parse_font)
    {
        cfg.font.family = Some(family);
        cfg.font.size = size;
        out.imported.push("字体".into());
    }
    let c = &mut cfg.colors;
    c.foreground = color(p, "Foreground Color");
    c.background = color(p, "Background Color");
    c.cursor = color(p, "Cursor Color");
    c.selection = color(p, "Selection Color");
    let ansi = |base: usize| {
        let a = |i: usize| color(p, &format!("Ansi {} Color", base + i));
        AnsiColors {
            black: a(0),
            red: a(1),
            green: a(2),
            yellow: a(3),
            blue: a(4),
            magenta: a(5),
            cyan: a(6),
            white: a(7),
        }
    };
    c.normal = ansi(0);
    c.bright = ansi(8);
    if *c != crate::ColorsConfig::default() {
        out.imported.push("配色".into());
    }
    if p.get("Unlimited Scrollback").and_then(Value::as_boolean) == Some(true) {
        cfg.scrollback = 100_000;
        out.imported.push("回滚行数".into());
    } else if let Some(n) = p.get("Scrollback Lines").and_then(Value::as_signed_integer)
        && n > 0
    {
        cfg.scrollback = n as usize;
        out.imported.push("回滚行数".into());
    }
    if p.get("Custom Command").and_then(Value::as_string) == Some("Yes")
        && let Some(cmd) = p.get("Command").and_then(Value::as_string)
    {
        let mut parts = cmd.split_whitespace().map(str::to_owned);
        if let Some(prog) = parts.next() {
            cfg.shell.program = Some(prog);
            cfg.shell.args = parts.collect();
            out.imported.push("shell".into());
        }
    }
    if let Some(n) = p.get("Side Margins").and_then(|v| {
        v.as_real()
            .or_else(|| v.as_signed_integer().map(|i| i as f64))
    }) {
        cfg.window.padding = n as f32;
        out.imported.push("边距".into());
    }
}

/// iTerm2 modifier bits in a key-map entry.
const SHIFT: u64 = 0x20000;
const CTRL: u64 = 0x40000;
const ALT: u64 = 0x80000;
const CMD: u64 = 0x100000;

/// iTerm2 key-map actions we can express.
const SEND_ESC: i64 = 10;
const SEND_HEX: i64 = 11;
const SEND_TEXT: i64 = 12;
const IGNORE: i64 = 14;

/// Key-map entries (`"0x6b-0x100000" = { Action = 12, Text = "…" }`).
/// Returns how many couldn't be converted.
fn keys(map: &Dictionary, out: &mut Imported) -> usize {
    let mut unsupported = 0;
    for (k, v) in map {
        let Some(entry) = v.as_dictionary() else {
            continue;
        };
        let combo = parse_key(k);
        let action = entry
            .get("Action")
            .and_then(Value::as_signed_integer)
            .unwrap_or(-1);
        let text = entry.get("Text").and_then(Value::as_string).unwrap_or("");
        let binding = match action {
            SEND_ESC => Some(Binding::Send {
                send: format!("\x1b{text}"),
            }),
            SEND_HEX => hex_codes(text).map(|send| Binding::Send { send }),
            SEND_TEXT => Some(Binding::Send {
                send: unescape(text),
            }),
            IGNORE => Some(Binding::Action("none".into())),
            _ => None,
        };
        match (combo, binding) {
            (Some(c), Some(b)) => out.bind(Some(c), b),
            _ => unsupported += 1,
        }
    }
    unsupported
}

/// `"0x6b-0x100000"` (character code, modifier mask; an optional third
/// part is a key code) -> `"cmd+k"`.
fn parse_key(k: &str) -> Option<String> {
    let mut parts = k.split('-');
    let code = u32::from_str_radix(parts.next()?.trim_start_matches("0x"), 16).ok()?;
    let mods = u64::from_str_radix(parts.next()?.trim_start_matches("0x"), 16).ok()?;
    let key = match code {
        0xf700 => "up".to_string(),
        0xf701 => "down".into(),
        0xf702 => "left".into(),
        0xf703 => "right".into(),
        0xf704..=0xf70f => format!("f{}", code - 0xf704 + 1),
        0xf729 => "home".into(),
        0xf72b => "end".into(),
        0xf72c => "pageup".into(),
        0xf72d => "pagedown".into(),
        0xf728 | 0x7f => "backspace".into(),
        0x0d => "enter".into(),
        0x09 => "tab".into(),
        0x1b => "esc".into(),
        0x20 => "space".into(),
        _ => {
            let c = char::from_u32(code)?.to_ascii_lowercase();
            if c.is_ascii_alphanumeric() || "[];',./\\-=`".contains(c) {
                c.to_string()
            } else {
                return None;
            }
        }
    };
    Some(combo(
        mods & CMD != 0,
        mods & CTRL != 0,
        mods & ALT != 0,
        mods & SHIFT != 0,
        &key,
    ))
}

/// `"0x1b 0x5b 0x41"` -> the bytes as text.
fn hex_codes(s: &str) -> Option<String> {
    let bytes: Option<Vec<u8>> = s
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|p| !p.is_empty())
        .map(|p| u8::from_str_radix(p.trim_start_matches("0x"), 16).ok())
        .collect();
    String::from_utf8(bytes?).ok()
}

/// iTerm2 "Send Text" understands `\n`, `\t`, `\e`, `\a` and `\\`.
fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('e') => out.push('\x1b'),
            Some('a') => out.push('\x07'),
            Some(o) => out.push(o),
            None => out.push('\\'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::{Source, import as run};

    fn rgb(r: f64, g: f64, b: f64) -> Value {
        let mut d = Dictionary::new();
        d.insert("Red Component".into(), Value::Real(r));
        d.insert("Green Component".into(), Value::Real(g));
        d.insert("Blue Component".into(), Value::Real(b));
        d.insert("Color Space".into(), Value::String("sRGB".into()));
        Value::Dictionary(d)
    }

    fn key(action: i64, text: &str) -> Value {
        let mut d = Dictionary::new();
        d.insert("Action".into(), Value::Integer(action.into()));
        d.insert("Text".into(), Value::String(text.into()));
        Value::Dictionary(d)
    }

    #[test]
    fn imports_the_default_profile() {
        let mut other = Dictionary::new();
        other.insert("Guid".into(), Value::String("A".into()));
        other.insert("Normal Font".into(), Value::String("Monaco 10".into()));

        let mut p = Dictionary::new();
        p.insert("Guid".into(), Value::String("B".into()));
        p.insert(
            "Normal Font".into(),
            Value::String("JetBrainsMono-Regular 13".into()),
        );
        p.insert("Foreground Color".into(), rgb(1.0, 1.0, 1.0));
        p.insert("Background Color".into(), rgb(0.0, 0.0, 0.2));
        p.insert("Ansi 1 Color".into(), rgb(0.8, 0.0, 0.0));
        p.insert("Ansi 9 Color".into(), rgb(1.0, 0.2, 0.2));
        p.insert("Scrollback Lines".into(), Value::Integer(5000.into()));
        p.insert("Custom Command".into(), Value::String("Yes".into()));
        p.insert("Command".into(), Value::String("/bin/zsh -l".into()));
        let mut km = Dictionary::new();
        km.insert("0x6b-0x100000".into(), key(SEND_HEX, "0x0c"));
        km.insert("0xf702-0x280000".into(), key(SEND_ESC, "b"));
        km.insert("0x74-0x120000".into(), key(SEND_TEXT, "echo hi\\n"));
        km.insert("0x77-0x100000".into(), key(25, "")); // menu item
        p.insert("Keyboard Map".into(), Value::Dictionary(km));

        let mut root = Dictionary::new();
        root.insert(
            "New Bookmarks".into(),
            Value::Array(vec![Value::Dictionary(other), Value::Dictionary(p)]),
        );
        root.insert("Default Bookmark Guid".into(), Value::String("B".into()));

        let dir = std::env::temp_dir().join(format!("shellscape-iterm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("com.googlecode.iterm2.plist");
        // iTerm2 writes binary plists.
        Value::Dictionary(root).to_file_binary(&path).unwrap();

        let imp = run(Source::ITerm2, &path).unwrap();
        let c = &imp.config;
        assert_eq!(c.font.family.as_deref(), Some("JetBrainsMono-Regular"));
        assert_eq!(c.font.size, 13.0);
        assert_eq!(c.colors.foreground.as_deref(), Some("#ffffff"));
        assert_eq!(c.colors.background.as_deref(), Some("#000033"));
        assert_eq!(c.colors.normal.red.as_deref(), Some("#cc0000"));
        assert_eq!(c.colors.bright.red.as_deref(), Some("#ff3333"));
        assert_eq!(c.scrollback, 5000);
        assert_eq!(c.shell.program.as_deref(), Some("/bin/zsh"));
        assert_eq!(c.shell.args, vec!["-l".to_string()]);
        let k = &c.keybindings;
        assert_eq!(
            k["cmd+k"],
            Binding::Send {
                send: "\x0c".into()
            }
        );
        assert_eq!(
            k["alt+left"],
            Binding::Send {
                send: "\x1bb".into()
            }
        );
        assert_eq!(
            k["cmd+shift+t"],
            Binding::Send {
                send: "echo hi\n".into()
            }
        );
        assert_eq!(k.len(), 3);
        assert!(imp.skipped.iter().any(|s| s.starts_with("1 个快捷键")));
        assert!(
            imp.summary().starts_with("已从 iTerm2 导入：字体、配色"),
            "{}",
            imp.summary()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
