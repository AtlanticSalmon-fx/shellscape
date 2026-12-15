//! Session restore: the tabs, splits, directories and SSH destinations of
//! the last run, saved on quit and reopened on start.
//!
//! Only the layout is kept, not what was on screen. Quitting with every
//! pane closed forgets it, so the next start is a fresh window.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use shellscape_core::{Shape, SplitDir};

const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub version: u32,
    /// Logical window size.
    pub window: Option<(u32, u32)>,
    pub active: usize,
    pub tabs: Vec<SavedTab>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedTab {
    /// Index (left to right) of the focused pane.
    pub focus: usize,
    pub layout: Node,
}

/// What it takes to start a pane again.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PaneSpec {
    pub cwd: Option<String>,
    /// SSH destination.
    pub remote: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Node {
    Pane(PaneSpec),
    Split {
        /// `"right"` (side by side) or `"down"` (stacked).
        dir: String,
        ratio: f32,
        first: Box<Node>,
        second: Box<Node>,
    },
}

impl Node {
    pub fn from_shape(shape: &Shape<PaneSpec>) -> Self {
        match shape {
            Shape::Pane(p) => Node::Pane(p.clone()),
            Shape::Split {
                dir,
                ratio,
                first,
                second,
            } => Node::Split {
                dir: match dir {
                    SplitDir::Right => "right",
                    SplitDir::Down => "down",
                }
                .into(),
                ratio: *ratio,
                first: Box::new(Node::from_shape(first)),
                second: Box::new(Node::from_shape(second)),
            },
        }
    }

    pub fn to_shape(&self) -> Shape<PaneSpec> {
        match self {
            Node::Pane(p) => Shape::Pane(p.clone()),
            Node::Split {
                dir,
                ratio,
                first,
                second,
            } => Shape::Split {
                dir: if dir == "down" {
                    SplitDir::Down
                } else {
                    SplitDir::Right
                },
                ratio: *ratio,
                first: Box::new(first.to_shape()),
                second: Box::new(second.to_shape()),
            },
        }
    }
}

/// Where the session is kept: `$SHELLSCAPE_STATE_DIR`, else the platform
/// state/data dir. Scripted test runs only use it when the variable is
/// set, so they never touch the user's session.
pub fn path() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("SHELLSCAPE_STATE_DIR") {
        return Some(PathBuf::from(dir).join("session.json"));
    }
    if std::env::var_os("SHELLSCAPE_SCRIPT").is_some() {
        return None;
    }
    dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .map(|d| d.join("shellscape").join("session.json"))
}

pub fn load() -> Option<Saved> {
    let path = path()?;
    let text = std::fs::read_to_string(&path).ok()?;
    match serde_json::from_str::<Saved>(&text) {
        Ok(s) if s.version == VERSION && !s.tabs.is_empty() => Some(s),
        Ok(_) => None,
        Err(e) => {
            log::warn!("session {}: {e}", path.display());
            None
        }
    }
}

pub fn save(saved: &Saved) {
    let Some(path) = path() else { return };
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(saved)?)?;
        std::fs::rename(&tmp, &path)
    };
    match write() {
        Ok(()) => log::info!("session saved to {}", path.display()),
        Err(e) => log::warn!("session {}: {e}", path.display()),
    }
}

/// Forget the session (everything was closed on purpose).
pub fn clear() {
    if let Some(path) = path()
        && path.exists()
    {
        let _ = std::fs::remove_file(&path);
        log::info!("session cleared");
    }
}

impl Saved {
    pub fn new(window: Option<(u32, u32)>, active: usize, tabs: Vec<SavedTab>) -> Self {
        Self {
            version: VERSION,
            window,
            active,
            tabs,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_json() {
        let pane = |cwd: &str| {
            Shape::Pane(PaneSpec {
                cwd: Some(cwd.into()),
                remote: None,
            })
        };
        let shape = Shape::Split {
            dir: SplitDir::Down,
            ratio: 0.3,
            first: Box::new(pane("/tmp")),
            second: Box::new(Shape::Pane(PaneSpec {
                cwd: None,
                remote: Some("web".into()),
            })),
        };
        let saved = Saved::new(
            Some((900, 600)),
            1,
            vec![
                SavedTab {
                    focus: 1,
                    layout: Node::from_shape(&shape),
                },
                SavedTab {
                    focus: 0,
                    layout: Node::from_shape(&pane("/")),
                },
            ],
        );
        let json = serde_json::to_string(&saved).unwrap();
        assert!(json.contains("\"type\":\"split\"") && json.contains("\"dir\":\"down\""));
        let back: Saved = serde_json::from_str(&json).unwrap();
        assert_eq!(back, saved);
        assert_eq!(back.tabs[0].layout.to_shape(), shape);
    }

    #[test]
    fn saves_and_loads_from_the_state_dir() {
        let dir = std::env::temp_dir().join(format!("shellscape-restore-{}", std::process::id()));
        // SAFETY: tests in this module don't read the environment in
        // parallel with this one.
        unsafe { std::env::set_var("SHELLSCAPE_STATE_DIR", &dir) };
        let saved = Saved::new(
            None,
            0,
            vec![SavedTab {
                focus: 0,
                layout: Node::Pane(PaneSpec::default()),
            }],
        );
        save(&saved);
        assert_eq!(load(), Some(saved));
        clear();
        assert_eq!(load(), None);
        unsafe { std::env::remove_var("SHELLSCAPE_STATE_DIR") };
        let _ = std::fs::remove_dir_all(&dir);
    }
}
