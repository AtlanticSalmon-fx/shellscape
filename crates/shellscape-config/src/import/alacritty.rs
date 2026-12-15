//! Alacritty: `alacritty.toml` (0.13+), following its `import` list.

use std::path::{Path, PathBuf};

use toml::{Table, Value};

use super::{Imported, combo, key_name};
use crate::{AnsiColors, Binding};

pub fn import(path: &Path, out: &mut Imported) -> Result<(), String> {
    let table = load_with_imports(path, 0)?;
    apply(&table, out);
    Ok(())
}

/// Read a file and merge the files it imports underneath it.
fn load_with_imports(path: &Path, depth: u8) -> Result<Table, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let own: Table = toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let imports = own
        .get("general")
        .and_then(|g| g.get("import"))
        .or_else(|| own.get("import"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut merged = Table::new();
    if depth < 4 {
        for imp in imports.iter().filter_map(Value::as_str) {
            let p = expand(imp, path);
            if let Ok(t) = load_with_imports(&p, depth + 1) {
                merge(&mut merged, t);
            }
        }
    }
    merge(&mut merged, own);
    Ok(merged)
}

fn expand(p: &str, relative_to: &Path) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    let p = PathBuf::from(p);
    if p.is_absolute() {
        p
    } else {
        relative_to.parent().unwrap_or(Path::new(".")).join(p)
    }
}

fn merge(into: &mut Table, from: Table) {
    for (k, v) in from {
        match (into.get_mut(&k), v) {
            (Some(Value::Table(a)), Value::Table(b)) => merge(a, b),
            (_, v) => {
                into.insert(k, v);
            }
        }
    }
}

fn get<'a>(t: &'a Table, path: &[&str]) -> Option<&'a Value> {
    let (first, rest) = path.split_first()?;
    let v = t.get(*first)?;
    if rest.is_empty() {
        Some(v)
    } else {
        get(v.as_table()?, rest)
    }
}

fn string(t: &Table, path: &[&str]) -> Option<String> {
    get(t, path)?.as_str().map(str::to_owned)
}

fn number(t: &Table, path: &[&str]) -> Option<f64> {
    let v = get(t, path)?;
    v.as_float().or_else(|| v.as_integer().map(|i| i as f64))
}

/// Alacritty colors are `#rrggbb` or `0xrrggbb`; store them as `#rrggbb`.
fn color(t: &Table, path: &[&str]) -> Option<String> {
    let s = string(t, path)?;
    shellscape_core::Rgb::parse_hex(&s).map(|c| c.to_hex())
}

fn ansi(t: &Table, group: &str) -> AnsiColors {
    let c = |name: &str| color(t, &["colors", group, name]);
    AnsiColors {
        black: c("black"),
        red: c("red"),
        green: c("green"),
        yellow: c("yellow"),
        blue: c("blue"),
        magenta: c("magenta"),
        cyan: c("cyan"),
        white: c("white"),
    }
}

fn apply(t: &Table, out: &mut Imported) {
    let cfg = &mut out.config;
    let mut font = false;
    if let Some(f) = string(t, &["font", "normal", "family"]) {
        cfg.font.family = Some(f);
        font = true;
    }
    if let Some(size) = number(t, &["font", "size"]) {
        cfg.font.size = size as f32;
        font = true;
    }
    if font {
        out.imported.push("字体".into());
    }

    let c = &mut cfg.colors;
    c.foreground = color(t, &["colors", "primary", "foreground"]);
    c.background = color(t, &["colors", "primary", "background"]);
    c.cursor = color(t, &["colors", "cursor", "cursor"]);
    c.selection = color(t, &["colors", "selection", "background"]);
    c.normal = ansi(t, "normal");
    c.bright = ansi(t, "bright");
    if *c != crate::ColorsConfig::default() {
        out.imported.push("配色".into());
    }

    if let Some(x) = number(t, &["window", "padding", "x"]) {
        cfg.window.padding = x as f32;
        out.imported.push("边距".into());
    }
    if let Some(h) = number(t, &["scrolling", "history"]) {
        cfg.scrollback = h as usize;
        out.imported.push("回滚行数".into());
    }
    let shell = get(t, &["terminal", "shell"]).or_else(|| get(t, &["shell"]));
    match shell {
        Some(Value::String(p)) => {
            cfg.shell.program = Some(p.clone());
            out.imported.push("shell".into());
        }
        Some(Value::Table(s)) => {
            if let Some(p) = s.get("program").and_then(Value::as_str) {
                cfg.shell.program = Some(p.into());
                cfg.shell.args = s
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(Into::into).collect())
                    .unwrap_or_default();
                out.imported.push("shell".into());
            }
        }
        _ => {}
    }

    let bindings = get(t, &["keyboard", "bindings"])
        .or_else(|| get(t, &["key_bindings"]))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut unsupported = 0;
    for b in bindings.iter().filter_map(Value::as_table) {
        match binding(b) {
            Some((combo, bind)) => out.bind(Some(combo), bind),
            None => unsupported += 1,
        }
    }
    if unsupported > 0 {
        out.skipped.push(format!(
            "{unsupported} 个快捷键（Vi 模式、鼠标或 Shellscape 没有的动作）"
        ));
    }
}

/// One `[[keyboard.bindings]]` entry.
fn binding(b: &Table) -> Option<(String, Binding)> {
    // Bindings limited to a mode (vi, search, alt screen) don't map.
    if b.get("mode").is_some() {
        return None;
    }
    let key = key_name(b.get("key")?.as_str()?)?;
    let mods = b.get("mods").and_then(Value::as_str).unwrap_or("");
    let has = |m: &str| mods.split('|').any(|x| x.trim().eq_ignore_ascii_case(m));
    let combo = combo(
        has("Command") || has("Super"),
        has("Control"),
        has("Alt") || has("Option"),
        has("Shift"),
        &key,
    );
    if let Some(chars) = b.get("chars").and_then(Value::as_str) {
        return Some((
            combo,
            Binding::Send {
                send: chars.to_owned(),
            },
        ));
    }
    let action = b.get("action")?.as_str()?;
    let ours = match action.to_ascii_lowercase().as_str() {
        "paste" => "paste",
        "copy" => "copy",
        "quit" => "quit",
        "searchforward" | "searchbackward" => "find",
        "createnewtab" | "createnewwindow" | "spawnnewinstance" => "new-tab",
        "selectnexttab" => "next-tab",
        "selectprevioustab" => "prev-tab",
        "selecttab1" => "tab-1",
        "selecttab2" => "tab-2",
        "selecttab3" => "tab-3",
        "selecttab4" => "tab-4",
        "selecttab5" => "tab-5",
        "selecttab6" => "tab-6",
        "selecttab7" => "tab-7",
        "selecttab8" => "tab-8",
        "selecttab9" => "tab-9",
        "none" | "receivechar" => "none",
        _ => return None,
    };
    Some((combo, Binding::Action(ours.into())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::{Source, import as run};

    #[test]
    fn imports_alacritty_with_theme_import() {
        let dir = std::env::temp_dir().join(format!("shellscape-ala-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("themes")).unwrap();
        std::fs::write(
            dir.join("themes/dark.toml"),
            r##"
[colors.primary]
background = "0x1e1e2e"
foreground = "#cdd6f4"
[colors.normal]
red = "#f38ba8"
[colors.bright]
red = "#f38ba8"
"##,
        )
        .unwrap();
        std::fs::write(
            dir.join("alacritty.toml"),
            r##"
[general]
import = ["themes/dark.toml"]

[font]
size = 14.0
[font.normal]
family = "JetBrains Mono"

[colors.primary]
background = "#000000"

[window.padding]
x = 6
y = 6

[scrolling]
history = 50000

[terminal.shell]
program = "/opt/homebrew/bin/fish"
args = ["-l"]

[keyboard]
bindings = [
  { key = "K", mods = "Command", chars = "\u000c" },
  { key = "N", mods = "Command|Shift", action = "CreateNewTab" },
  { key = "Return", mods = "Alt", action = "ToggleFullscreen" },
  { key = "I", mode = "Vi", action = "ScrollToBottom" },
]
"##,
        )
        .unwrap();
        let imp = run(Source::Alacritty, &dir.join("alacritty.toml")).unwrap();
        let c = &imp.config;
        assert_eq!(c.font.family.as_deref(), Some("JetBrains Mono"));
        assert_eq!(c.font.size, 14.0);
        // The main file wins over its import.
        assert_eq!(c.colors.background.as_deref(), Some("#000000"));
        assert_eq!(c.colors.foreground.as_deref(), Some("#cdd6f4"));
        assert_eq!(c.colors.normal.red.as_deref(), Some("#f38ba8"));
        assert_eq!(c.window.padding, 6.0);
        assert_eq!(c.scrollback, 50_000);
        assert_eq!(c.shell.program.as_deref(), Some("/opt/homebrew/bin/fish"));
        assert_eq!(c.shell.args, vec!["-l".to_string()]);
        assert_eq!(
            c.keybindings["cmd+k"],
            Binding::Send {
                send: "\x0c".into()
            }
        );
        assert_eq!(
            c.keybindings["cmd+shift+n"],
            Binding::Action("new-tab".into())
        );
        assert_eq!(c.keybindings.len(), 2);
        assert!(
            imp.skipped[0].starts_with("2 个快捷键"),
            "{:?}",
            imp.skipped
        );
        assert!(imp.summary().contains("字体"), "{}", imp.summary());
        // What we write back parses as a Shellscape config.
        let text = crate::import::to_toml(&imp);
        assert_eq!(crate::Config::parse(&text).unwrap(), imp.config);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
