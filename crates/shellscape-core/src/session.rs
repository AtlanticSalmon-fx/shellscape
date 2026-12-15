//! The handle a frontend holds for one terminal session.

use crate::{CommandBlock, ScreenSnapshot, TransportError, WindowSize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionId(pub u64);

/// What a frontend can do with a session. Implemented by the engine
/// (`shellscape-term`); frontends depend only on this trait.
pub trait Session: Send {
    fn id(&self) -> SessionId;
    fn title(&self) -> String;

    /// Send raw bytes (already-encoded keystrokes, paste data) to the program.
    fn write(&self, bytes: &[u8]) -> Result<(), TransportError>;

    fn resize(&self, size: WindowSize) -> Result<(), TransportError>;

    /// Copy out the visible screen.
    fn snapshot(&self) -> ScreenSnapshot;

    /// Command blocks seen so far (requires shell integration).
    fn blocks(&self) -> Vec<CommandBlock>;

    /// Scroll the viewport; positive = towards history.
    fn scroll(&self, lines: i32);

    /// Whether the program asked for application cursor keys (DECCKM).
    fn app_cursor_mode(&self) -> bool;

    /// Whether the program asked for bracketed paste (DECSET 2004).
    fn bracketed_paste_mode(&self) -> bool;

    fn is_alive(&self) -> bool;
}
