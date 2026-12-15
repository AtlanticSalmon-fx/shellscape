//! Command blocks: the "every command is an object" model.
//!
//! A block is created from shell-integration marks (OSC 133 A/B/C/D, the
//! FinalTerm protocol that bash/zsh/fish/pwsh integrations already emit).
//! Frontends can then fold, copy, rerun, or attach rich views to a block,
//! and plugins can subscribe to block lifecycle events.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockState {
    /// Prompt is shown, user is typing (after OSC 133;A / B).
    Prompt,
    /// Command is executing (after OSC 133;C).
    Running,
    /// Command finished (after OSC 133;D).
    Finished { exit_code: Option<i32> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandBlock {
    pub id: BlockId,
    pub state: BlockState,
    /// Absolute line (scrollback-inclusive) where the prompt started.
    pub prompt_line: i64,
    /// Absolute line where command output started, once running.
    pub output_line: Option<i64>,
    /// Absolute line where the block ended, once finished.
    pub end_line: Option<i64>,
    /// Command text, if the shell integration reported it.
    pub command: Option<String>,
    /// Directory the command started in (from OSC 7), if known.
    pub cwd: Option<String>,
    /// Output is folded away (only finished blocks with output fold).
    pub folded: bool,
}

impl CommandBlock {
    /// Absolute lines `start..end` of the output, once finished.
    pub fn output_range(&self) -> Option<(i64, i64)> {
        match self.state {
            BlockState::Finished { .. } => Some((self.output_line?, self.end_line?)),
            _ => None,
        }
    }

    /// Finished with at least one line of output.
    pub fn foldable(&self) -> bool {
        self.output_range().is_some_and(|(s, e)| e > s)
    }
}
