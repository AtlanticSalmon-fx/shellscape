//! User configuration.
//!
//! Static settings live in TOML (`<config dir>/shellscape/config.toml`).
//! Programmable behaviour (keybindings with logic, custom commands) is meant
//! to go through WASM plugins rather than a scripting language in the config,
//! so there is exactly one extension mechanism.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub font: FontConfig,
    pub shell: ShellConfig,
    pub window: WindowConfig,
    pub scrollback: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FontConfig {
    /// Font family; `None` = system monospace.
    pub family: Option<String>,
    /// Font for Chinese/Japanese/Korean; `None` = pick an installed one.
    pub cjk_family: Option<String>,
    pub size: f32,
    pub line_height: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellConfig {
    /// Program to launch; `None` = login shell from the environment.
    pub program: Option<String>,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowConfig {
    pub width: u32,
    pub height: u32,
    pub padding: f32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            font: FontConfig::default(),
            shell: ShellConfig::default(),
            window: WindowConfig::default(),
            scrollback: 10_000,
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
        }
    }
}

impl Config {
    pub fn path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("shellscape").join("config.toml"))
    }

    /// Load from disk, falling back to defaults on any problem.
    pub fn load() -> Self {
        let Some(path) = Self::path() else {
            return Self::default();
        };
        match std::fs::read_to_string(&path) {
            Ok(s) => toml::from_str(&s).unwrap_or_else(|e| {
                log::warn!("invalid config {}: {e}", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_toml_uses_defaults() {
        let c: Config = toml::from_str("[font]\nsize = 18.0\n").unwrap();
        assert_eq!(c.font.size, 18.0);
        assert_eq!(c.scrollback, 10_000);
    }
}
