//! Command blocks in the UI: gutter decorations, hit-testing and navigation.

use shellscape_core::{
    BlockId, BlockState, CellFlags, CommandBlock, Rgb, RowSource, ScreenSnapshot,
};

use crate::overlay;
use shellscape_render::Decoration;

const RUNNING: Rgb = Rgb::new(0x7a, 0xa6, 0xda);
const OK: Rgb = Rgb::new(0x5f, 0xb8, 0x6a);
const FAILED: Rgb = Rgb::new(0xd5, 0x4e, 0x53);

/// Absolute line one past a block's last line. Unfinished blocks extend to
/// the line after `cursor_line`.
fn end_line(b: &CommandBlock, cursor_line: i64) -> i64 {
    b.end_line.unwrap_or(cursor_line + 1).max(b.prompt_line + 1)
}

/// Gutter decorations. `row_of` maps an absolute line to its view row
/// (see [`ScreenSnapshot::row_of_line`]), which takes folds into account.
pub fn decorations(
    blocks: &[CommandBlock],
    row_of: impl Fn(i64) -> i32,
    cursor_line: i64,
) -> Vec<Decoration> {
    blocks
        .iter()
        .map(|b| Decoration {
            row_start: row_of(b.prompt_line),
            row_end: row_of(end_line(b, cursor_line) - 1) + 1,
            bar: match b.state {
                BlockState::Prompt => None,
                BlockState::Running => Some(RUNNING),
                BlockState::Finished { exit_code: Some(c) } if c != 0 => Some(FAILED),
                BlockState::Finished { .. } => Some(OK),
            },
            separator: true,
        })
        .collect()
}

/// The block (with output) covering absolute line `line`.
pub fn block_at(blocks: &[CommandBlock], line: i64, cursor_line: i64) -> Option<BlockId> {
    blocks
        .iter()
        .rev()
        .find(|b| {
            b.output_line.is_some() && b.prompt_line <= line && line < end_line(b, cursor_line)
        })
        .map(|b| b.id)
}

/// Last finished block that produced output.
pub fn last_finished(blocks: &[CommandBlock]) -> Option<BlockId> {
    blocks
        .iter()
        .rev()
        .find(|b| matches!(b.state, BlockState::Finished { .. }) && b.output_line.is_some())
        .map(|b| b.id)
}

/// The foldable block whose prompt is on absolute line `line`.
pub fn header_at(blocks: &[CommandBlock], line: i64) -> Option<&CommandBlock> {
    blocks
        .iter()
        .find(|b| b.prompt_line == line && b.foldable())
}

/// The folded block hidden behind the fold `start..end`.
pub fn folded_block(blocks: &[CommandBlock], start: i64, end: i64) -> Option<BlockId> {
    blocks
        .iter()
        .find(|b| b.folded && b.output_range() == Some((start, end)))
        .map(|b| b.id)
}

/// Last finished block with output (the target of the fold shortcut).
pub fn last_foldable(blocks: &[CommandBlock]) -> Option<&CommandBlock> {
    blocks.iter().rev().find(|b| b.foldable())
}

/// "Fold all" folds when anything is still open, otherwise unfolds.
pub fn fold_all_target(blocks: &[CommandBlock]) -> bool {
    blocks.iter().any(|b| b.foldable() && !b.folded)
}

/// Write the summary into each fold row, e.g. "⋯ 已折叠 20 行".
pub fn label_folds(snap: &mut ScreenSnapshot) {
    let dim = overlay::mix(snap.default_fg, snap.default_bg);
    for row in 0..snap.rows {
        if let Some(RowSource::Fold { lines, .. }) = snap.sources.get(row as usize).copied() {
            let text = format!("⋯ 已折叠 {lines} 行");
            let flags = CellFlags {
                selected: snap.row(row)[0].flags.selected,
                ..Default::default()
            };
            overlay::put_text(snap, row, 2, &text, dim, flags);
        }
    }
}

/// Prompt line to jump to from a view whose top is `top_line`.
pub fn jump_target(blocks: &[CommandBlock], top_line: i64, up: bool) -> Option<i64> {
    let prompts = blocks.iter().map(|b| b.prompt_line);
    if up {
        prompts.filter(|&l| l < top_line).max()
    } else {
        prompts.filter(|&l| l > top_line).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(
        id: u64,
        prompt: i64,
        out: Option<i64>,
        end: Option<i64>,
        state: BlockState,
    ) -> CommandBlock {
        CommandBlock {
            id: BlockId(id),
            state,
            prompt_line: prompt,
            output_line: out,
            end_line: end,
            command: None,
            folded: false,
            cwd: None,
        }
    }

    fn sample() -> Vec<CommandBlock> {
        vec![
            block(
                0,
                0,
                Some(1),
                Some(4),
                BlockState::Finished { exit_code: Some(0) },
            ),
            block(
                1,
                4,
                Some(5),
                Some(6),
                BlockState::Finished { exit_code: Some(2) },
            ),
            block(2, 6, Some(7), None, BlockState::Running),
        ]
    }

    #[test]
    fn decorations_follow_status_and_view() {
        let d = decorations(&sample(), |l| (l - 2) as i32, 9);
        assert_eq!((d[0].row_start, d[0].row_end), (-2, 2));
        assert_eq!(d[0].bar, Some(OK));
        assert_eq!(d[1].bar, Some(FAILED));
        assert_eq!((d[2].row_start, d[2].row_end), (4, 8));
        assert_eq!(d[2].bar, Some(RUNNING));
    }

    #[test]
    fn hit_testing_and_navigation() {
        let b = sample();
        assert_eq!(block_at(&b, 2, 9), Some(BlockId(0)));
        assert_eq!(block_at(&b, 5, 9), Some(BlockId(1)));
        assert_eq!(block_at(&b, 9, 9), Some(BlockId(2)));
        assert_eq!(block_at(&b, 10, 9), None);
        assert_eq!(last_finished(&b), Some(BlockId(1)));
        assert_eq!(jump_target(&b, 5, true), Some(4));
        assert_eq!(jump_target(&b, 5, false), Some(6));
        assert_eq!(jump_target(&b, 0, true), None);
    }

    #[test]
    fn folding_targets() {
        let mut b = sample();
        assert_eq!(header_at(&b, 0).map(|b| b.id), Some(BlockId(0)));
        assert!(header_at(&b, 6).is_none(), "running blocks don't fold");
        assert_eq!(last_foldable(&b).map(|b| b.id), Some(BlockId(1)));
        assert!(fold_all_target(&b));
        b[0].folded = true;
        b[1].folded = true;
        assert!(!fold_all_target(&b));
        assert_eq!(folded_block(&b, 1, 4), Some(BlockId(0)));
        assert_eq!(folded_block(&b, 1, 5), None);
    }
}
