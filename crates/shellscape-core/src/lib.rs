//! # shellscape-core
//!
//! The contract between the terminal engine and every frontend.
//!
//! Nothing in here knows about windows, GPUs, PTYs or SSH. A frontend (the
//! wgpu desktop app, a future TUI/web frontend, tests) only ever talks to the
//! types in this crate; a backend (local PTY, SSH channel, …) only ever
//! implements [`Transport`].

pub mod block;
pub mod event;
pub mod layout;
pub mod links;
pub mod screen;
pub mod search;
pub mod session;
pub mod text;
pub mod theme;
pub mod transport;

pub use block::{BlockId, BlockState, CommandBlock};
pub use event::{CoreEvent, EventSink};
pub use layout::{Closed, Direction, Rect, Shape, SplitDir, Tab, Workspace};
pub use links::{LinkHit, LinkTarget, link_at};
pub use screen::{
    CellFlags, Cursor, Image, ImagePlacement, Rgb, RowSource, ScreenCell, ScreenSnapshot,
};
pub use search::{LinePoint, SearchError, SearchMatch, SearchQuery};
pub use session::{CellSide, GridPoint, MouseMode, PromptInput, SelectionKind, Session, SessionId};
pub use text::{CellWidth, tail};
pub use theme::Theme;
pub use transport::{Transport, TransportError, TransportKind, WindowSize};
