//! First launch: bring settings over from the terminal already in use
//! (iTerm2, WezTerm, Alacritty), or write a commented template, so the
//! app opens looking and behaving like what the user is used to.
//!
//! `shellscape --import <iterm2|wezterm|alacritty>` re-runs an import on
//! demand (the old config is kept as `config.toml.bak`).

use std::path::Path;

use shellscape_config::import::{self, Imported, Source};

/// If there is no config yet, create one. Returns a message for the user
/// when something was imported.
pub fn ensure_config(path: &Path) -> Option<String> {
    if path.exists() {
        return None;
    }
    let home = dirs::home_dir()?;
    let found = import::detect(&home);
    let imported = found
        .iter()
        .find_map(|(src, p)| match import::import(*src, p) {
            Ok(imp) if !imp.imported.is_empty() => Some(imp),
            Ok(_) => None,
            Err(e) => {
                log::warn!("import from {}: {e}", src.name());
                None
            }
        });
    let (text, message) = match &imported {
        Some(imp) => (import::to_toml(imp), Some(imp.summary())),
        None => (import::template(), None),
    };
    if let Err(e) = write(path, &text) {
        log::warn!("could not write {}: {e}", path.display());
        return None;
    }
    match &imported {
        Some(imp) => log_import(imp, path),
        None => log::info!("wrote a config template to {}", path.display()),
    }
    message
}

/// `--import <name>`: import now, keeping the old file as a backup.
pub fn import_now(name: &str, path: &Path) -> Result<String, String> {
    let source = Source::parse(name)
        .ok_or_else(|| format!("unknown terminal {name:?} (iterm2, wezterm or alacritty)"))?;
    let home = dirs::home_dir().ok_or("no home directory")?;
    let from = import::locate(source, &home)
        .ok_or_else(|| format!("no {} settings found", source.name()))?;
    let imp = import::import(source, &from)?;
    if path.exists() {
        let backup = path.with_extension("toml.bak");
        std::fs::copy(path, &backup).map_err(|e| format!("backup: {e}"))?;
    }
    write(path, &import::to_toml(&imp)).map_err(|e| format!("{}: {e}", path.display()))?;
    log_import(&imp, path);
    let mut msg = format!("{}\n写入 {}", imp.summary(), path.display());
    for s in &imp.skipped {
        msg.push_str(&format!("\n未导入：{s}"));
    }
    Ok(msg)
}

fn write(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, text)
}

fn log_import(imp: &Imported, path: &Path) {
    log::info!(
        "imported {} settings from {} into {}: {}",
        imp.source.name(),
        imp.path.display(),
        path.display(),
        imp.imported.join(", ")
    );
    for s in &imp.skipped {
        log::info!("  not imported: {s}");
    }
}
