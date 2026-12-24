//! The handle a frontend holds for one terminal session.

use crate::{
    BlockId, CommandBlock, ScreenSnapshot, SearchError, SearchMatch, SearchQuery, Theme,
    TransportError, WindowSize,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionId(pub u64);

/// A cell in the visible viewport (0-based, row 0 = top of the window), as
/// laid out by the last snapshot (folded output takes one row).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridPoint {
    pub col: u16,
    pub row: u16,
}

/// Which half of a cell the pointer is over; makes selections feel natural.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellSide {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionKind {
    /// Character-wise (click and drag).
    Simple,
    /// Whole words (double click).
    Word,
    /// Whole lines (triple click).
    Line,
    /// Rectangular block.
    Block,
}

/// Mouse tracking the running program asked for (DECSET 1000/1002/1003/1006…).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MouseMode {
    /// Report button presses and releases.
    pub click: bool,
    /// Also report motion while a button is held.
    pub drag: bool,
    /// Report all motion.
    pub motion: bool,
    /// SGR (1006) encoding.
    pub sgr: bool,
    /// UTF-8 (1005) encoding.
    pub utf8: bool,
    /// Alternate screen is active (full-screen app like vim/less).
    pub alt_screen: bool,
    /// Wheel should become arrow keys on the alternate screen.
    pub alternate_scroll: bool,
}

impl MouseMode {
    pub fn reporting(&self) -> bool {
        self.click || self.drag || self.motion
    }
}

/// The command line being typed (see [`Session::prompt_input`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptInput {
    pub text: String,
    /// Nothing but blanks after the cursor.
    pub at_end: bool,
}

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

    /// Scroll the viewport by view rows (a fold is one row); positive =
    /// towards history.
    fn scroll(&self, lines: i32);

    /// Whether the program asked for application cursor keys (DECCKM).
    fn app_cursor_mode(&self) -> bool;

    /// Whether the program asked for bracketed paste (DECSET 2004).
    fn bracketed_paste_mode(&self) -> bool;

    fn mouse_mode(&self) -> MouseMode;

    /// Start a new selection (replacing any existing one).
    fn start_selection(&self, at: GridPoint, side: CellSide, kind: SelectionKind);
    /// Extend the current selection to `at`.
    fn update_selection(&self, at: GridPoint, side: CellSide);
    fn clear_selection(&self);
    /// Selected text, or `None` if nothing (or only an empty range) is selected.
    fn selection_text(&self) -> Option<String>;

    /// Output text of a finished block (without the prompt and command).
    /// Lines that have left the scrollback are missing from its start (see
    /// [`Session::oldest_line`]). `None` while a full-screen program is up.
    fn block_output(&self, id: BlockId) -> Option<String>;
    /// Oldest absolute line still in the scrollback.
    fn oldest_line(&self) -> i64;
    /// Select a block's output lines (then copy as usual).
    fn select_block_output(&self, id: BlockId);
    /// Scroll so an absolute line is at the top of the view (e.g. jump to a
    /// prompt).
    fn scroll_to_line(&self, abs: i64);
    /// Fold or unfold a finished block's output. Returns whether it changed.
    fn set_folded(&self, id: BlockId, folded: bool) -> bool;
    /// Fold or unfold every finished block.
    fn set_all_folded(&self, folded: bool);

    /// All matches in the scrollback and screen, oldest first, at most
    /// `limit` (the newest ones are kept when there are more).
    fn search(&self, query: &SearchQuery, limit: usize) -> Result<Vec<SearchMatch>, SearchError>;

    /// Drop the scrollback and everything above the cursor line, keeping
    /// the line being typed on at the top (Cmd+K). Full-screen programs
    /// only lose the scrollback.
    fn clear_scrollback(&self);

    /// Replace the color theme (takes effect on the next snapshot).
    fn set_theme(&self, theme: Theme);

    fn is_alive(&self) -> bool;

    /// Working directory the shell last reported (OSC 7), if any.
    fn cwd(&self) -> Option<String>;

    /// What is typed at an idle shell prompt, when the shell marks where
    /// input starts (OSC 133 B) and the cursor is in it.
    fn prompt_input(&self) -> Option<PromptInput>;

    /// End the program; an `Exited` event follows.
    fn close(&self);
}
