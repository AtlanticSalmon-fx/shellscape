//! # shellscape-term
//!
//! The terminal engine. Binds an `alacritty_terminal` state machine to any
//! [`shellscape_core::Transport`] and exposes it through the UI-agnostic
//! [`shellscape_core::Session`] trait.
//!
//! `alacritty_terminal` types never leave this crate: frontends only see
//! [`shellscape_core::ScreenSnapshot`].

mod images;
mod osc133;
mod outbox;
mod palette;
mod search;
mod session;

pub use session::{SessionConfig, TermSession};
