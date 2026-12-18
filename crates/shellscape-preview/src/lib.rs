//! # shellscape-preview
//!
//! A full-pane preview of one file, drawn with ANSI text (and kitty
//! graphics for pictures) so the terminal renderer does all the drawing,
//! like the SSH file browser and monitor panes.
//!
//! | kind | shown as |
//! |---|---|
//! | PNG, JPEG, GIF, WebP, BMP | the picture, fitted to the pane |
//! | Markdown | headings, lists, quotes, code blocks, tables, links |
//! | JSON / JSON Lines | pretty-printed and coloured; parse errors pointed at |
//! | CSV / TSV | aligned table, sortable by column, filterable |
//! | logs | levels and timestamps coloured, filter by level or text, follow |
//! | other text | line numbers; binary files as a hex dump |
//!
//! Files come from a [`Source`]: [`LocalSource`] reads this machine; the
//! app supplies one that reads over SFTP, so remote files preview the same
//! way. [`PreviewPane`] is the [`shellscape_core::Transport`] a frontend
//! opens as a split.

mod csv;
mod image;
mod json;
mod kind;
mod line;
mod log;
mod markdown;
mod pane;
mod source;
mod text;
mod viewer;

pub use kind::{Kind, detect};
pub use line::{Line, Seg};
pub use log::Level;
pub use pane::PreviewPane;
pub use source::{Cut, Loaded, LocalSource, Meta, Source, load};
pub use viewer::{Key, Viewer, parse_keys};
