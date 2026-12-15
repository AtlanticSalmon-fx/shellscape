//! Plugin API.
//!
//! Plugins will be WASM components run by `wasmtime`, sandboxed and
//! capability-gated. The host-side contract is defined here first, in plain
//! Rust, so that the app and the core can be built against it now and the
//! WASM runtime can be slotted in behind [`PluginHost`] later without
//! touching callers. The WIT interface will mirror these types.

use shellscape_core::{CommandBlock, CoreEvent, SessionId};

/// What a plugin is allowed to do. Granted per plugin by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Capability {
    /// Receive session/block events.
    ReadEvents,
    /// Read screen text and command output.
    ReadScreen,
    /// Write input to a session.
    WriteInput,
    /// Register palette commands.
    Commands,
    /// Contribute panels / rich views for command blocks.
    Views,
    Network,
    Filesystem,
}

#[derive(Debug, Clone)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub capabilities: Vec<Capability>,
}

/// A command shown in the command palette.
#[derive(Debug, Clone)]
pub struct PaletteCommand {
    pub id: String,
    pub title: String,
    pub plugin: Option<String>,
}

/// A request from a plugin back to the app.
#[derive(Debug, Clone)]
pub enum PluginAction {
    WriteInput(SessionId, Vec<u8>),
    Notify(String),
    /// Attach a rich view (e.g. table, image, chart) to a command block.
    AttachView {
        session: SessionId,
        block: CommandBlock,
        view_kind: String,
        payload: Vec<u8>,
    },
}

/// The host the app talks to. Today: an in-process no-op host.
/// Later: a wasmtime-backed implementation.
pub trait PluginHost: Send {
    fn plugins(&self) -> Vec<PluginManifest>;
    fn commands(&self) -> Vec<PaletteCommand>;
    /// Deliver a core event to all subscribed plugins; collect their actions.
    fn dispatch(&mut self, event: &CoreEvent) -> Vec<PluginAction>;
    fn run_command(&mut self, id: &str) -> Vec<PluginAction>;
}

#[derive(Default)]
pub struct NullHost;

impl PluginHost for NullHost {
    fn plugins(&self) -> Vec<PluginManifest> {
        Vec::new()
    }
    fn commands(&self) -> Vec<PaletteCommand> {
        Vec::new()
    }
    fn dispatch(&mut self, _event: &CoreEvent) -> Vec<PluginAction> {
        Vec::new()
    }
    fn run_command(&mut self, id: &str) -> Vec<PluginAction> {
        log::debug!("no plugin handles command {id}");
        Vec::new()
    }
}
