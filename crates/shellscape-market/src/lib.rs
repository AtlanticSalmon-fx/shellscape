//! The plugin market: a JSON index of plugins and themes, and installing,
//! updating and removing them in the plugins directory.
//!
//! The index is a JSON file anywhere on the web (by default `market/` in
//! the Shellscape repository on GitHub). Each entry lists its files with a
//! SHA-256; a file's URL defaults to `<index folder>/plugins/<id>/<path>`.
//!
//! ```json
//! {
//!   "version": 1,
//!   "items": [{
//!     "id": "hello", "name": "Hello", "version": "0.1.0", "kind": "plugin",
//!     "description": "…", "author": "…",
//!     "files": [{ "path": "plugin.toml", "sha256": "…" }]
//!   }]
//! }
//! ```
//!
//! **Installing** downloads every file into a hidden folder next to the
//! plugins, checks each hash and the manifest, and only then swaps the
//! folder in, so a failed or interrupted install never leaves a half
//! plugin behind. What was installed from the market is recorded in
//! `.market.json` inside the plugin folder. Plugins still run in the
//! sandbox described in `shellscape-plugin`: the market adds no rights.

mod fetch;
mod version;

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use shellscape_plugin::Manifest;

pub use fetch::fetch;
pub use version::compare as compare_versions;

/// The index used unless the config names another.
pub const DEFAULT_INDEX: &str =
    "https://raw.githubusercontent.com/AtlanticSalmon-fx/shellscape/main/market/index.json";

/// Receipt written into a plugin folder installed from the market.
const RECEIPT: &str = ".market.json";
/// Biggest index accepted.
const MAX_INDEX: u64 = 4 << 20;
/// Biggest single plugin file accepted.
const MAX_FILE: u64 = 32 << 20;

/// Why a market operation failed, in words for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

fn err(msg: impl Into<String>) -> Error {
    Error(msg.into())
}

/// What an entry mainly is (for the tabs of the market page).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Plugin,
    Theme,
}

/// The market index.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Index {
    /// Format version; this build reads 1.
    #[serde(default = "one")]
    pub version: u32,
    #[serde(default)]
    pub items: Vec<Item>,
}

fn one() -> u32 {
    1
}

/// One plugin or theme pack in the index.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub kind: Kind,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub homepage: String,
    pub files: Vec<File>,
}

/// A file of an entry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct File {
    /// Name inside the plugin folder.
    pub path: String,
    /// Lower-case hex SHA-256 of the content.
    pub sha256: String,
    /// Where to download it; default `<index folder>/plugins/<id>/<path>`.
    #[serde(default)]
    pub url: Option<String>,
}

impl Index {
    /// Parse and check an index: ids and file names must be safe, ids
    /// unique.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let index: Index =
            serde_json::from_slice(bytes).map_err(|e| err(format!("市场索引格式有误：{e}")))?;
        if index.version != 1 {
            return Err(err(format!(
                "市场索引是新版格式（{}），请升级 Shellscape",
                index.version
            )));
        }
        for (n, item) in index.items.iter().enumerate() {
            if !valid_id(&item.id) {
                return Err(err(format!("市场索引里的 id {:?} 不合法", item.id)));
            }
            if index.items[..n].iter().any(|o| o.id == item.id) {
                return Err(err(format!("市场索引里 {:?} 出现了两次", item.id)));
            }
            if !item.files.iter().any(|f| f.path == "plugin.toml") {
                return Err(err(format!("{} 缺少 plugin.toml", item.id)));
            }
            for f in &item.files {
                if !safe_name(&f.path) {
                    return Err(err(format!("{} 的文件名 {:?} 不合法", item.id, f.path)));
                }
                if f.sha256.len() != 64 || !f.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(err(format!("{} 的 {} 校验值不合法", item.id, f.path)));
                }
            }
        }
        Ok(index)
    }

    /// Download and parse the index at `url` (https, http, file:// or a
    /// path).
    pub fn load(url: &str) -> Result<Self, Error> {
        Self::parse(&fetch(url, MAX_INDEX)?)
    }

    pub fn get(&self, id: &str) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id)
    }
}

/// Same rule as plugin ids in manifests.
fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('.')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// A plain file name: no folders, no `..`, nothing that could leave the
/// plugin folder on any system.
fn safe_name(path: &str) -> bool {
    let p = Path::new(path);
    let mut parts = p.components();
    matches!(parts.next(), Some(Component::Normal(_)))
        && parts.next().is_none()
        && !path.starts_with('.')
        && !path.contains(['/', '\\', ':'])
}

/// Where a file of `item` is downloaded from.
pub fn file_url(index_url: &str, item: &Item, file: &File) -> String {
    if let Some(url) = &file.url {
        return url.clone();
    }
    let base = match index_url.rfind(['/', '\\']) {
        Some(i) => &index_url[..=i],
        None => "",
    };
    format!("{base}plugins/{}/{}", item.id, file.path)
}

/// A plugin in the plugins directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub kind: Kind,
    /// Names of the color themes it adds.
    pub themes: Vec<String>,
    pub dir: PathBuf,
    /// Installed from the market (has a receipt), not copied in by hand.
    pub from_market: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct Receipt {
    index: String,
    version: String,
}

/// Every plugin in `dir` (hidden folders, used while installing, are
/// skipped; so are folders whose manifest does not parse).
pub fn installed(dir: &Path) -> Vec<Installed> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<Installed> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| !hidden(p))
        .filter_map(|p| {
            let m = Manifest::load(&p.join("plugin.toml")).ok()?;
            let kind = if m.commands.is_empty() && m.parsers.is_empty() && !m.themes.is_empty() {
                Kind::Theme
            } else {
                Kind::Plugin
            };
            Some(Installed {
                from_market: p.join(RECEIPT).is_file(),
                themes: m.themes.iter().map(|t| t.name.clone()).collect(),
                id: m.id,
                name: m.name,
                version: m.version,
                description: m.description,
                kind,
                dir: p,
            })
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out.dedup_by(|a, b| a.id == b.id);
    out
}

fn hidden(p: &Path) -> bool {
    p.file_name()
        .and_then(|n| n.to_str())
        .is_none_or(|n| n.starts_with('.'))
}

/// How an index entry relates to what is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    NotInstalled,
    UpToDate,
    /// A newer version is in the index; the installed one is given.
    Update(String),
}

pub fn status(item: &Item, installed: &[Installed]) -> Status {
    match installed.iter().find(|i| i.id == item.id) {
        None => Status::NotInstalled,
        Some(i) if compare_versions(&item.version, &i.version).is_gt() => {
            Status::Update(i.version.clone())
        }
        Some(_) => Status::UpToDate,
    }
}

fn io(what: &str, path: &Path, e: std::io::Error) -> Error {
    err(format!("{what} {} 失败：{e}", path.display()))
}

/// Download `item` and put it in `dir` (replacing an older copy).
pub fn install(dir: &Path, index_url: &str, item: &Item) -> Result<(), Error> {
    install_with(dir, index_url, item, |url| fetch(url, MAX_FILE))
}

/// [`install`] with a custom downloader (for tests).
pub fn install_with(
    dir: &Path,
    index_url: &str,
    item: &Item,
    mut get: impl FnMut(&str) -> Result<Vec<u8>, Error>,
) -> Result<(), Error> {
    std::fs::create_dir_all(dir).map_err(|e| io("创建", dir, e))?;
    let staging = dir.join(format!(".install-{}", item.id));
    if staging.exists() {
        std::fs::remove_dir_all(&staging).map_err(|e| io("清理", &staging, e))?;
    }
    std::fs::create_dir(&staging).map_err(|e| io("创建", &staging, e))?;
    let result = stage(&staging, index_url, item, &mut get);
    if let Err(e) = result {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    // Swap in: the old folder (whatever it is called) moves aside first.
    let old = installed(dir).into_iter().find(|i| i.id == item.id);
    let target = old
        .as_ref()
        .map_or_else(|| dir.join(&item.id), |i| i.dir.clone());
    let aside = dir.join(format!(".remove-{}", item.id));
    if old.is_some() || target.exists() {
        if aside.exists() {
            let _ = std::fs::remove_dir_all(&aside);
        }
        std::fs::rename(&target, &aside).map_err(|e| io("移动", &target, e))?;
    }
    if let Err(e) = std::fs::rename(&staging, &target) {
        // Put the old one back.
        let _ = std::fs::rename(&aside, &target);
        let _ = std::fs::remove_dir_all(&staging);
        return Err(io("安装到", &target, e));
    }
    if aside.exists()
        && let Err(e) = std::fs::remove_dir_all(&aside)
    {
        log::warn!("{}: {e}", aside.display());
    }
    log::info!("market: installed {} {}", item.id, item.version);
    Ok(())
}

fn stage(
    staging: &Path,
    index_url: &str,
    item: &Item,
    get: &mut impl FnMut(&str) -> Result<Vec<u8>, Error>,
) -> Result<(), Error> {
    for f in &item.files {
        if !safe_name(&f.path) {
            return Err(err(format!("文件名 {:?} 不合法", f.path)));
        }
        let url = file_url(index_url, item, f);
        let bytes = get(&url)?;
        let sum = hex(&Sha256::digest(&bytes));
        if !sum.eq_ignore_ascii_case(&f.sha256) {
            return Err(err(format!(
                "{} 的校验值不对，可能下载不完整或被篡改，已停止安装",
                f.path
            )));
        }
        let path = staging.join(&f.path);
        std::fs::write(&path, &bytes).map_err(|e| io("写入", &path, e))?;
    }
    let manifest = Manifest::load(&staging.join("plugin.toml"))
        .map_err(|e| err(format!("{} 的 plugin.toml 有误：{e}", item.id)))?;
    if manifest.id != item.id {
        return Err(err(format!(
            "{} 的 plugin.toml 写的是另一个 id（{}）",
            item.id, manifest.id
        )));
    }
    let needs_wasm = !manifest.commands.is_empty() || !manifest.parsers.is_empty();
    let wanted = needs_wasm
        .then_some(&manifest.wasm)
        .into_iter()
        .chain(manifest.themes.iter().map(|t| &t.file));
    for name in wanted {
        if !staging.join(name).is_file() {
            return Err(err(format!("{} 缺少文件 {name}", item.id)));
        }
    }
    let receipt = Receipt {
        index: index_url.to_owned(),
        version: item.version.clone(),
    };
    let path = staging.join(RECEIPT);
    let json = serde_json::to_vec_pretty(&receipt).expect("serializable");
    std::fs::write(&path, json).map_err(|e| io("写入", &path, e))?;
    Ok(())
}

/// Remove the plugin `id` from `dir`.
pub fn uninstall(dir: &Path, id: &str) -> Result<(), Error> {
    let Some(p) = installed(dir).into_iter().find(|i| i.id == id) else {
        return Err(err(format!("没有安装 {id}")));
    };
    // Only ever a folder directly inside the plugins directory.
    if p.dir.parent() != Some(dir) {
        return Err(err(format!("{} 不在插件目录里", p.dir.display())));
    }
    std::fs::remove_dir_all(&p.dir).map_err(|e| io("删除", &p.dir, e))?;
    log::info!("market: removed {id}");
    Ok(())
}

/// Lower-case hex of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 of `bytes` as lower-case hex (for building indexes).
pub fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

#[cfg(test)]
mod tests;
