//! Byte transports a session runs on top of (local PTY, SSH channel, …).

use std::io::{Read, Write};

/// Terminal size in cells plus (optional) pixel size of one cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowSize {
    pub cols: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

impl WindowSize {
    pub fn cells(cols: u16, rows: u16) -> Self {
        Self {
            cols,
            rows,
            cell_width: 0,
            cell_height: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportKind {
    LocalPty,
    Ssh { host: String },
    Other(String),
}

#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

/// A bidirectional byte stream with a notion of window size.
///
/// The emulator never cares whether the bytes come from a local shell or a
/// remote host, which is what makes "works the same over SSH" possible.
pub trait Transport: Send {
    fn kind(&self) -> TransportKind;

    /// Take the read half. Called exactly once; the engine reads it on its
    /// own thread.
    fn take_reader(&mut self) -> Result<Box<dyn Read + Send>, TransportError>;

    /// Take the write half. Called exactly once.
    fn take_writer(&mut self) -> Result<Box<dyn Write + Send>, TransportError>;

    fn resize(&mut self, size: WindowSize) -> Result<(), TransportError>;

    /// Whether the other end redraws the whole screen after a resize, from
    /// its own copy of it (Windows' ConPTY), instead of leaving old output
    /// to the emulator. The emulator then has to lay out the screen the
    /// same way, or the redraw lands on the wrong lines.
    fn redraws_on_resize(&self) -> bool {
        false
    }

    /// Exit status of the child, if it has exited.
    fn try_wait(&mut self) -> Option<i32> {
        None
    }

    /// End the program (closing a tab or pane). The reader then sees EOF.
    fn kill(&mut self) {}
}
