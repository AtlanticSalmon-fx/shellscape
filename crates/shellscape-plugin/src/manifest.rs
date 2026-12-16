//! `plugin.toml`.

use std::path::{Component, Path};

use serde::Deserialize;

/// A plugin's manifest.
///
/// ```toml
/// id = "hello"
/// name = "Hello"
/// version = "0.1.0"
/// description = "Example plugin"
/// wasm = "plugin.wasm"            # default
///
/// [[commands]]
/// id = "shout"
/// title = "Upper-case the selection"
/// keywords = "upper case"
///
/// [[parsers]]
/// id = "env"
/// programs = ["env", "printenv"]
///
/// [[themes]]
/// name = "Hello Dusk"
/// file = "dusk.toml"
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// The module, relative to the plugin folder.
    #[serde(default = "default_wasm")]
    pub wasm: String,
    #[serde(default)]
    pub commands: Vec<CommandSpec>,
    #[serde(default)]
    pub parsers: Vec<ParserSpec>,
    #[serde(default)]
    pub themes: Vec<ThemeSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandSpec {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub keywords: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParserSpec {
    pub id: String,
    /// Program names (first word of the command line) this parser handles.
    pub programs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThemeSpec {
    pub name: String,
    /// TOML file with `[colors]`-style keys, relative to the plugin folder.
    pub file: String,
}

fn default_wasm() -> String {
    "plugin.wasm".into()
}

fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut m: Manifest = toml::from_str(text).map_err(|e| e.message().to_owned())?;
        if !valid_id(&m.id) {
            return Err(format!("id {:?}: use letters, digits, - _ .", m.id));
        }
        for c in &m.commands {
            if !valid_id(&c.id) {
                return Err(format!("command id {:?}: use letters, digits, - _ .", c.id));
            }
        }
        for path in std::iter::once(&m.wasm).chain(m.themes.iter().map(|t| &t.file)) {
            let p = Path::new(path);
            // Only plain names: no `..`, no root (`/x` is not absolute on
            // Windows but still leaves the folder), no drive prefix.
            let escapes = p
                .components()
                .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir));
            if escapes || path.starts_with(['/', '\\']) || path.contains(':') {
                return Err(format!("{path:?}: must stay inside the plugin folder"));
            }
        }
        if m.name.is_empty() {
            m.name = m.id.clone();
        }
        Ok(m)
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        Self::parse(&text)
    }
}
