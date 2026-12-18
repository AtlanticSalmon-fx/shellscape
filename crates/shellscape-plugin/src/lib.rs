//! Plugins: palette commands, table parsers and color themes.
//!
//! A plugin is a folder in the plugins directory with a `plugin.toml`
//! manifest and, for commands and parsers, a WebAssembly module. See
//! `docs/PLUGINS.md` for the authoring guide.
//!
//! **Lazy.** Startup only reads the manifests. The wasmtime engine is
//! created, and a plugin's module compiled, the first time one of its
//! commands or parsers actually runs, so plugins cost nothing until used.
//!
//! **Sandboxed.** Modules get no WASI and no host functions besides `log`:
//! no files, no network, no clock, no processes. Each call runs in a fresh
//! instance with a fuel budget and a memory cap, so a buggy plugin can
//! neither hang the UI nor keep state around. What a plugin can do to the
//! terminal is limited to the [`PluginAction`]s it returns, and text it
//! types is stripped of control characters, so it can fill in a command
//! but never press Enter for the user.

mod manifest;
mod runtime;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub use manifest::{CommandSpec, Manifest, ParserSpec, ThemeSpec};
use runtime::Runtime;
use serde::{Deserialize, Serialize};

/// A command a plugin adds to the command palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteCommand {
    /// `plugin:<plugin id>/<command id>`, the id used by menus and scripts.
    pub id: String,
    pub title: String,
    pub keywords: String,
    /// The plugin's display name.
    pub plugin: String,
}

/// Prefix of palette ids that belong to plugins.
pub const COMMAND_PREFIX: &str = "plugin:";

/// What the app tells a command about where it was run.
#[derive(Debug, Clone, Default, Serialize)]
pub struct CommandContext {
    /// Working directory of the focused pane, if known.
    pub cwd: Option<String>,
    /// Selected text, if any.
    pub selection: Option<String>,
    /// The last finished command line in the focused pane.
    pub last_command: Option<String>,
    /// Its output.
    pub last_output: Option<String>,
}

/// Something a plugin asks the app to do.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum PluginAction {
    /// Type text at the prompt (control characters removed: the user
    /// presses Enter).
    Write { text: String },
    /// Show a short message in the corner.
    Notify { text: String },
    /// Put text on the clipboard.
    Copy { text: String },
}

impl PluginAction {
    /// The action with anything unsafe taken out.
    fn sanitized(self) -> Self {
        match self {
            PluginAction::Write { text } => PluginAction::Write {
                text: text.chars().filter(|c| !c.is_control()).collect(),
            },
            other => other,
        }
    }
}

/// A table a parser produced: header plus rows of cells.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ParsedTable {
    pub columns: Vec<String>,
    #[serde(default)]
    pub rows: Vec<Vec<String>>,
}

/// A theme file contributed by a plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginTheme {
    pub name: String,
    /// A TOML file with the same keys as the config's `[colors]`.
    pub path: PathBuf,
}

/// Why a plugin call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginError(pub String);

impl std::fmt::Display for PluginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PluginError {}

struct Plugin {
    manifest: Manifest,
    dir: PathBuf,
}

impl Plugin {
    fn wasm_path(&self) -> PathBuf {
        self.dir.join(&self.manifest.wasm)
    }
}

/// The installed plugins. Cheap to clone (shared handle).
#[derive(Clone, Default)]
pub struct Plugins {
    list: Arc<Vec<Plugin>>,
    runtime: Arc<Mutex<Option<Runtime>>>,
}

impl std::fmt::Debug for Plugins {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.list.iter().map(|p| &p.manifest.id))
            .finish()
    }
}

impl Plugins {
    /// No plugins.
    pub fn none() -> Self {
        Self::default()
    }

    /// Read every `<dir>/*/plugin.toml`. Problems (bad manifests, duplicate
    /// ids) are reported in `warnings` and the plugin is skipped. A missing
    /// directory simply means no plugins.
    pub fn load(dir: &Path, warnings: &mut Vec<String>) -> Self {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Self::none();
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            // Hidden folders are the market's half-done installs.
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| !n.starts_with('.'))
            })
            .filter(|p| p.join("plugin.toml").is_file())
            .collect();
        dirs.sort();
        let mut list: Vec<Plugin> = Vec::new();
        for dir in dirs {
            let path = dir.join("plugin.toml");
            match Manifest::load(&path) {
                Ok(m) if list.iter().any(|p| p.manifest.id == m.id) => {
                    warnings.push(format!(
                        "plugin {:?}: duplicate id, skipped {}",
                        m.id,
                        dir.display()
                    ));
                }
                Ok(manifest) => {
                    log::info!(
                        "plugin {} {} from {}",
                        manifest.id,
                        manifest.version,
                        dir.display()
                    );
                    list.push(Plugin { manifest, dir });
                }
                Err(e) => warnings.push(format!("{}: {e}", path.display())),
            }
        }
        Plugins {
            list: Arc::new(list),
            runtime: Arc::default(),
        }
    }

    /// The plugins directory next to the config file.
    pub fn default_dir(config_path: &Path) -> PathBuf {
        config_path
            .parent()
            .map(|p| p.join("plugins"))
            .unwrap_or_else(|| PathBuf::from("plugins"))
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn manifests(&self) -> impl Iterator<Item = &Manifest> {
        self.list.iter().map(|p| &p.manifest)
    }

    /// Commands for the palette.
    pub fn commands(&self) -> Vec<PaletteCommand> {
        self.list
            .iter()
            .flat_map(|p| {
                p.manifest.commands.iter().map(|c| PaletteCommand {
                    id: format!("{COMMAND_PREFIX}{}/{}", p.manifest.id, c.id),
                    title: c.title.clone(),
                    keywords: c.keywords.clone(),
                    plugin: p.manifest.name.clone(),
                })
            })
            .collect()
    }

    /// Themes from all plugins.
    pub fn themes(&self) -> Vec<PluginTheme> {
        self.list
            .iter()
            .flat_map(|p| {
                p.manifest.themes.iter().map(|t| PluginTheme {
                    name: t.name.clone(),
                    path: p.dir.join(&t.file),
                })
            })
            .collect()
    }

    /// The theme called `name` (case-insensitive), if a plugin has one.
    pub fn theme(&self, name: &str) -> Option<PluginTheme> {
        self.themes()
            .into_iter()
            .find(|t| t.name.eq_ignore_ascii_case(name.trim()))
    }

    /// Run the palette command `id` (`plugin:<plugin>/<command>`).
    pub fn run_command(
        &self,
        id: &str,
        ctx: &CommandContext,
    ) -> Result<Vec<PluginAction>, PluginError> {
        let rest = id
            .strip_prefix(COMMAND_PREFIX)
            .ok_or_else(|| PluginError(format!("not a plugin command: {id}")))?;
        let (plugin_id, command) = rest
            .split_once('/')
            .ok_or_else(|| PluginError(format!("not a plugin command: {id}")))?;
        let plugin = self
            .find(plugin_id)
            .ok_or_else(|| PluginError(format!("no plugin {plugin_id:?}")))?;
        if !plugin.manifest.commands.iter().any(|c| c.id == command) {
            return Err(PluginError(format!(
                "plugin {plugin_id:?} has no command {command:?}"
            )));
        }
        #[derive(Serialize)]
        struct Input<'a> {
            command: &'a str,
            #[serde(flatten)]
            ctx: &'a CommandContext,
        }
        let input = serde_json::to_vec(&Input { command, ctx }).expect("serializable");
        let out = self.call(plugin, "ss_command", &input)?;
        if out.is_empty() {
            return Ok(Vec::new());
        }
        let actions: Vec<PluginAction> = serde_json::from_slice(&out)
            .map_err(|e| PluginError(format!("plugin {plugin_id:?}: bad command result: {e}")))?;
        Ok(actions.into_iter().map(PluginAction::sanitized).collect())
    }

    /// Offer a finished command's output to the parsers that claim its
    /// program. The first table wins. Failures are logged, not shown: a
    /// broken parser just means no table.
    pub fn parse_table(&self, command: Option<&str>, output: &str) -> Option<ParsedTable> {
        let program = command.and_then(program_name)?;
        for plugin in self.list.iter() {
            for parser in &plugin.manifest.parsers {
                if !parser.programs.iter().any(|p| p == program) {
                    continue;
                }
                #[derive(Serialize)]
                struct Input<'a> {
                    parser: &'a str,
                    command: Option<&'a str>,
                    output: &'a str,
                }
                let input = serde_json::to_vec(&Input {
                    parser: &parser.id,
                    command,
                    output,
                })
                .expect("serializable");
                let out = match self.call(plugin, "ss_parse", &input) {
                    Ok(out) => out,
                    Err(e) => {
                        log::warn!("{e}");
                        continue;
                    }
                };
                if out.is_empty() {
                    continue;
                }
                match serde_json::from_slice::<Option<ParsedTable>>(&out) {
                    Ok(Some(t)) if !t.columns.is_empty() => return Some(t),
                    Ok(_) => {}
                    Err(e) => log::warn!(
                        "plugin {:?} parser {:?}: bad result: {e}",
                        plugin.manifest.id,
                        parser.id
                    ),
                }
            }
        }
        None
    }

    fn find(&self, id: &str) -> Option<&Plugin> {
        self.list.iter().find(|p| p.manifest.id == id)
    }

    /// Call `export` in `plugin`, compiling it first if needed.
    fn call(&self, plugin: &Plugin, export: &str, input: &[u8]) -> Result<Vec<u8>, PluginError> {
        let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        let rt = rt.get_or_insert_with(Runtime::new);
        rt.call(&plugin.manifest.id, &plugin.wasm_path(), export, input)
            .map_err(|e| PluginError(format!("plugin {:?}: {e}", plugin.manifest.id)))
    }

    /// Whether the wasm engine has been started (for tests of laziness).
    pub fn runtime_started(&self) -> bool {
        self.runtime.lock().map(|r| r.is_some()).unwrap_or(true)
    }

    /// How many plugin modules are compiled.
    pub fn compiled(&self) -> usize {
        self.runtime
            .lock()
            .ok()
            .and_then(|r| r.as_ref().map(Runtime::compiled))
            .unwrap_or(0)
    }
}

/// The program a command line runs: first word, path and `sudo` stripped.
fn program_name(command: &str) -> Option<&str> {
    let mut words = command.split_whitespace();
    let mut first = words.next()?;
    while matches!(first, "sudo" | "command" | "exec" | "time" | "nice")
        || first.contains('=') && !first.starts_with('=')
    {
        first = words.next()?;
    }
    let name = first.rsplit(['/', '\\']).next().unwrap_or(first);
    let exe = name
        .len()
        .checked_sub(4)
        .filter(|&i| name.is_char_boundary(i));
    Some(match exe {
        Some(i) if name[i..].eq_ignore_ascii_case(".exe") => &name[..i],
        _ => name,
    })
}

#[cfg(test)]
mod tests;
