//! Events flowing from the engine to frontends and plugins.

use crate::{BlockId, CommandBlock, SessionId};

#[derive(Debug, Clone)]
pub enum CoreEvent {
    /// Screen content changed; the frontend should request a redraw.
    Wakeup(SessionId),
    TitleChanged(SessionId, String),
    Bell(SessionId),
    /// Clipboard store request (OSC 52).
    ClipboardStore(SessionId, String),
    BlockStarted(SessionId, CommandBlock),
    BlockUpdated(SessionId, CommandBlock),
    BlockFinished(SessionId, BlockId, Option<i32>),
    /// The transport closed (shell exited / connection dropped).
    Exited(SessionId, Option<i32>),
}

/// Where the engine pushes events. Frontends implement this to bridge into
/// their own event loop (e.g. winit `EventLoopProxy`).
pub trait EventSink: Send + Sync + 'static {
    fn send(&self, event: CoreEvent);
}

impl<F: Fn(CoreEvent) + Send + Sync + 'static> EventSink for F {
    fn send(&self, event: CoreEvent) {
        self(event)
    }
}
