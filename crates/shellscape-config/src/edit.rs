//! Change one setting in the config file without touching the rest:
//! comments, order and formatting stay as the user wrote them. Used by the
//! settings page; the file watcher then reloads it like a hand edit.

use std::path::Path;

use toml_edit::{DocumentMut, Item, Table, value};

/// A new value for a key.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    /// Remove the key, going back to the default.
    Unset,
}

/// Set `key` (dotted, e.g. `font.size`) in the TOML `text`.
pub fn set_in(text: &str, key: &str, v: &Value) -> Result<String, String> {
    let mut doc: DocumentMut = text.parse().map_err(|e| format!("{e}"))?;
    let mut parts: Vec<&str> = key.split('.').collect();
    let leaf = parts.pop().filter(|l| !l.is_empty()).ok_or("empty key")?;
    let mut table: &mut Table = doc.as_table_mut();
    for name in parts {
        if v == &Value::Unset && !table.contains_key(name) {
            return Ok(doc.to_string());
        }
        let entry = table.entry(name).or_insert_with(|| {
            let mut t = Table::new();
            t.set_implicit(false);
            Item::Table(t)
        });
        table = entry
            .as_table_mut()
            .ok_or_else(|| format!("{name} is not a table"))?;
    }
    let new = match v {
        Value::Bool(b) => value(*b),
        Value::Int(i) => value(*i),
        // Whole numbers stay readable: 14.0, not 14.000000000000002.
        Value::Float(f) => value((*f * 100.0).round() / 100.0),
        Value::Str(s) => value(s.as_str()),
        Value::Unset => {
            table.remove(leaf);
            return Ok(doc.to_string());
        }
    };
    match table.get_mut(leaf) {
        // Keep the comment after the old value.
        Some(Item::Value(old)) => {
            let decor = old.decor().clone();
            *old = new.into_value().expect("a value");
            *old.decor_mut() = decor;
        }
        _ => {
            table.insert(leaf, new);
            // The template lists every setting commented out; drop that
            // example line now that the real one is there.
            let section = key[..key.len() - leaf.len()].trim_end_matches('.');
            return Ok(drop_example(&doc.to_string(), section, leaf));
        }
    }
    Ok(doc.to_string())
}

/// `text` without the first commented-out `# leaf = …` line of table
/// `section` (`""` for top-level keys).
fn drop_example(text: &str, section: &str, leaf: &str) -> String {
    let mut current = String::new();
    let mut dropped = false;
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let t = line.trim();
        if t.starts_with('[') && !t.starts_with("[[") {
            current = t.trim_matches(['[', ']']).trim().to_owned();
        } else if !dropped
            && current == section
            && let Some(rest) = t.strip_prefix('#')
            && let Some(after) = rest.trim_start().strip_prefix(leaf)
            && after.trim_start().starts_with('=')
        {
            dropped = true;
            continue;
        }
        out.push_str(line);
    }
    out
}

/// Change `[keybindings]` in the TOML `text`: each `(combo, Some(action))`
/// binds the combo (written exactly as given), `(combo, None)` removes the
/// entry. Combos aren't dotted keys (`"cmd+."`), so this doesn't go
/// through [`set_in`].
pub fn set_keybindings_in(
    text: &str,
    changes: &[(String, Option<String>)],
) -> Result<String, String> {
    let mut doc: DocumentMut = text.parse().map_err(|e| format!("{e}"))?;
    if !doc.contains_key("keybindings") {
        if changes.iter().all(|(_, a)| a.is_none()) {
            return Ok(doc.to_string());
        }
        let mut t = Table::new();
        t.set_implicit(false);
        doc.insert("keybindings", Item::Table(t));
    }
    let table = doc["keybindings"]
        .as_table_mut()
        .ok_or("keybindings is not a table")?;
    for (combo, action) in changes {
        match action {
            Some(a) => match table.get_mut(combo) {
                Some(Item::Value(old)) => {
                    let decor = old.decor().clone();
                    *old = value(a.as_str()).into_value().expect("a value");
                    *old.decor_mut() = decor;
                }
                _ => {
                    table.insert(combo, value(a.as_str()));
                }
            },
            None => {
                table.remove(combo);
            }
        }
    }
    Ok(doc.to_string())
}

/// Set `key` in the file at `path` (created if missing).
pub fn set(path: &Path, key: &str, v: &Value) -> Result<(), String> {
    rewrite(path, |text| set_in(text, key, v))
}

/// [`set_keybindings_in`] on the file at `path` (created if missing).
pub fn set_keybindings(path: &Path, changes: &[(String, Option<String>)]) -> Result<(), String> {
    rewrite(path, |text| set_keybindings_in(text, changes))
}

fn rewrite(path: &Path, edit: impl FnOnce(&str) -> Result<String, String>) -> Result<(), String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let out = edit(&text)?;
    // Check before writing so a bad edit can never break the file.
    crate::Config::parse(&out)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "# my settings\n[font]\nsize = 13.0 # small screen\nfamily = \"Menlo\"\n\n[window]\npadding = 4.0\n";

    #[test]
    fn changes_one_value_and_keeps_comments() {
        let out = set_in(TEXT, "font.size", &Value::Float(15.0)).unwrap();
        assert!(out.contains("size = 15.0 # small screen"), "{out}");
        assert!(out.starts_with("# my settings\n[font]"));
        assert!(out.contains("family = \"Menlo\""));
        assert!(out.contains("padding = 4.0"));
    }

    #[test]
    fn adds_missing_tables_and_keys() {
        let out = set_in(TEXT, "window.restore_session", &Value::Bool(false)).unwrap();
        assert!(
            out.contains("[window]\npadding = 4.0\nrestore_session = false"),
            "{out}"
        );
        let out = set_in("", "colors.scheme", &Value::Str("Dracula".into())).unwrap();
        assert_eq!(
            crate::Config::parse(&out).unwrap().colors.scheme.as_deref(),
            Some("Dracula")
        );
        let out = set_in("", "scrollback", &Value::Int(5000)).unwrap();
        assert_eq!(out.trim(), "scrollback = 5000");
    }

    #[test]
    fn replaces_the_templates_example_line() {
        let template = crate::import::template();
        let out = set_in(&template, "font.size", &Value::Float(16.0)).unwrap();
        assert!(out.contains("size = 16.0"), "{out}");
        assert!(!out.contains("# size ="), "{out}");
        // Other examples, and the same name in other tables, stay.
        assert!(out.contains("# line_height ="));
        let out = set_in(&template, "scrollback", &Value::Int(5000)).unwrap();
        assert!(!out.contains("# scrollback ="), "{out}");
        assert_eq!(crate::Config::parse(&out).unwrap().scrollback, 5000);
    }

    #[test]
    fn unset_goes_back_to_the_default() {
        let out = set_in(TEXT, "font.family", &Value::Unset).unwrap();
        assert!(!out.contains("Menlo"));
        assert_eq!(set_in(TEXT, "shell.program", &Value::Unset).unwrap(), TEXT);
    }

    #[test]
    fn keybindings_with_dots_and_removal() {
        let text = "[keybindings]\n\"cmd+k\" = \"none\" # mine\n";
        let out = set_keybindings_in(
            text,
            &[
                ("cmd+.".into(), Some("settings".into())),
                ("cmd+k".into(), Some("clear".into())),
            ],
        )
        .unwrap();
        let c = crate::Config::parse(&out).unwrap();
        assert_eq!(
            c.keybindings["cmd+."],
            crate::Binding::Action("settings".into())
        );
        assert_eq!(
            c.keybindings["cmd+k"],
            crate::Binding::Action("clear".into())
        );
        assert!(out.contains("# mine"), "{out}");
        let out = set_keybindings_in(&out, &[("cmd+k".into(), None)]).unwrap();
        assert!(
            !crate::Config::parse(&out)
                .unwrap()
                .keybindings
                .contains_key("cmd+k")
        );
        let out = set_keybindings_in("", &[("ctrl+alt+t".into(), Some("new-tab".into()))]).unwrap();
        assert!(out.contains("[keybindings]"), "{out}");
        assert_eq!(set_keybindings_in("", &[("x".into(), None)]).unwrap(), "");
    }

    #[test]
    fn refuses_to_write_a_broken_config() {
        let dir = std::env::temp_dir().join(format!("shellscape-edit-{}", std::process::id()));
        let path = dir.join("config.toml");
        set(&path, "font.size", &Value::Float(16.0)).unwrap();
        assert!(set(&path, "font.size", &Value::Str("big".into())).is_err());
        let back = crate::Config::load_from(&path).unwrap();
        assert_eq!(back.font.size, 16.0);
        let _ = std::fs::remove_dir_all(dir);
    }
}
