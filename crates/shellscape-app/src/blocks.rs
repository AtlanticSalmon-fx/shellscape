//! Command blocks in the UI: gutter decorations, hit-testing and navigation,
//! and the card look: the block under the pointer is highlighted with
//! buttons on its prompt row (fold, copy output, rerun), and failed
//! commands get a red tint and an exit-code chip.

use shellscape_core::{
    BlockId, BlockState, CellFlags, CommandBlock, Rgb, RowSource, ScreenSnapshot,
};

use crate::overlay;
use shellscape_render::Decoration;
use unicode_width::UnicodeWidthStr;

const RUNNING: Rgb = Rgb::new(0x7a, 0xa6, 0xda);
const OK: Rgb = Rgb::new(0x5f, 0xb8, 0x6a);
const FAILED: Rgb = Rgb::new(0xd5, 0x4e, 0x53);

/// What a card button does when clicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardAction {
    /// Fold the output away, or show it again.
    Fold,
    /// Copy the output to the clipboard.
    Copy,
    /// Type the command again at the prompt.
    Rerun,
}

/// A clickable button drawn on a card's prompt row: cells
/// `start..end` of view row `row`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chip {
    pub row: u16,
    pub start: u16,
    pub end: u16,
    pub block: BlockId,
    pub action: CardAction,
}

/// The chip under a cell.
pub fn chip_at(chips: &[Chip], col: u16, row: u16) -> Option<Chip> {
    chips
        .iter()
        .copied()
        .find(|c| c.row == row && (c.start..c.end).contains(&col))
}

/// What the card drawing needs to know besides the blocks.
pub struct CardContext {
    /// Block under the pointer: its card is highlighted and gets buttons.
    pub hovered: Option<BlockId>,
    /// The shell waits at a prompt, so a command can be typed again.
    pub idle: bool,
}

const CHIP_BG: Rgb = Rgb::new(0x3c, 0x42, 0x4c);

/// `a` moved towards `b` by `t` (0..=1).
fn blend(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Rgb::new(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b))
}

fn chip_label(action: CardAction, folded: bool) -> &'static str {
    match action {
        CardAction::Fold if folded => " ▸ 展开 ",
        CardAction::Fold => " ▾ 折叠 ",
        CardAction::Copy => " ⧉ 复制 ",
        CardAction::Rerun => " ↻ 重跑 ",
    }
}

/// Exit code of a failed block.
fn failure(b: &CommandBlock) -> Option<i32> {
    match b.state {
        BlockState::Finished { exit_code: Some(c) } if c != 0 => Some(c),
        _ => None,
    }
}

/// Draw the cards into `snap` and return the buttons drawn. `reserved`
/// is how many columns at the right end of a block's prompt row are
/// already taken (the table badge).
pub fn draw_cards(
    snap: &mut ScreenSnapshot,
    blocks: &[CommandBlock],
    ctx: &CardContext,
    reserved: impl Fn(BlockId) -> usize,
) -> Vec<Chip> {
    let mut chips = Vec::new();
    let rows = snap.rows as i32;
    let cols = snap.cols as usize;
    for b in blocks {
        let hovered = ctx.hovered == Some(b.id);
        let failed = failure(b);
        if !hovered && failed.is_none() {
            continue;
        }
        let first = snap.row_of_line(b.prompt_line);
        let last = snap.row_of_line(end_line(b, snap.cursor_line) - 1) + 1;
        // Background tint: red for failures, a light lift for the hovered card.
        let tint = match (failed, hovered) {
            (Some(_), true) => blend(snap.default_bg, FAILED, 0.18),
            (Some(_), false) => blend(snap.default_bg, FAILED, 0.10),
            (None, _) => blend(snap.default_bg, snap.default_fg, 0.08),
        };
        let bg = snap.default_bg;
        for row in first.max(0)..last.min(rows) {
            let base = row as usize * cols;
            for c in &mut snap.cells[base..base + cols] {
                if c.bg == bg {
                    c.bg = tint;
                }
            }
        }
        if first < 0 || first >= rows || !matches!(b.state, BlockState::Finished { .. }) {
            continue;
        }
        let row = first as u16;
        // Right to left: [status] [fold] [copy] [rerun] | reserved
        let mut items: Vec<(String, Option<CardAction>)> = Vec::new();
        if let Some(code) = failed {
            items.push((format!(" ✗ 退出码 {code} "), None));
        }
        if hovered {
            if b.foldable() {
                items.push((
                    chip_label(CardAction::Fold, b.folded).into(),
                    Some(CardAction::Fold),
                ));
                items.push((
                    chip_label(CardAction::Copy, false).into(),
                    Some(CardAction::Copy),
                ));
            }
            if ctx.idle && b.command.as_deref().is_some_and(|c| !c.trim().is_empty()) {
                items.push((
                    chip_label(CardAction::Rerun, false).into(),
                    Some(CardAction::Rerun),
                ));
            }
        }
        let width: usize = items.iter().map(|(t, _)| t.width() + 1).sum();
        let end = cols.saturating_sub(reserved(b.id));
        // Leave room for the prompt itself and only draw on blank cells.
        if width == 0 || end < width + 20 {
            continue;
        }
        let start = end - width;
        if snap.row(row)[start..end]
            .iter()
            .any(|c| c.ch != ' ' || c.flags.wide_spacer)
        {
            continue;
        }
        let mut col = start + 1;
        for (text, action) in items {
            let fg = if action.is_none() {
                blend(FAILED, Rgb::new(0xff, 0xff, 0xff), 0.35)
            } else {
                overlay::mix(snap.default_fg, Rgb::new(0xff, 0xff, 0xff))
            };
            let chip_bg = if action.is_none() {
                blend(snap.default_bg, FAILED, 0.45)
            } else {
                blend(snap.default_bg, CHIP_BG, 0.85)
            };
            let after = overlay::put_text_with(
                snap,
                row,
                col as u16,
                &text,
                fg,
                CellFlags::default(),
                |_, _| {},
            );
            for c in &mut snap.cells[row as usize * cols + col..row as usize * cols + after] {
                c.bg = chip_bg;
            }
            if let Some(action) = action {
                chips.push(Chip {
                    row,
                    start: col as u16,
                    end: after as u16,
                    block: b.id,
                    action,
                });
            }
            col = after + 1;
        }
    }
    chips
}

/// The finished block whose card covers absolute line `line` (for hover).
pub fn card_at(blocks: &[CommandBlock], line: i64, cursor_line: i64) -> Option<BlockId> {
    blocks
        .iter()
        .rev()
        .find(|b| {
            matches!(b.state, BlockState::Finished { .. })
                && b.prompt_line <= line
                && line < end_line(b, cursor_line)
        })
        .map(|b| b.id)
}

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

/// The folded block hidden behind the fold `start..end`. The fold starts
/// later than the block when the output's first lines left the scrollback.
pub fn folded_block(blocks: &[CommandBlock], start: i64, end: i64) -> Option<BlockId> {
    blocks
        .iter()
        .find(|b| {
            b.folded
                && b.output_range()
                    .is_some_and(|(s, e)| s <= start && e == end)
        })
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
        // The first output line has left the scrollback.
        assert_eq!(folded_block(&b, 2, 4), Some(BlockId(0)));
    }

    fn snap(cols: u16, rows: u16) -> ScreenSnapshot {
        use shellscape_core::ScreenCell;
        let blank = ScreenCell {
            ch: ' ',
            fg: Rgb::new(200, 200, 200),
            bg: Rgb::new(0, 0, 0),
            flags: CellFlags::default(),
        };
        ScreenSnapshot {
            sources: (0..rows as i64).map(RowSource::Line).collect(),
            cols,
            rows,
            cells: vec![blank; cols as usize * rows as usize],
            cursor_line: 9,
            default_fg: Rgb::new(200, 200, 200),
            ..Default::default()
        }
    }

    fn with_commands() -> Vec<CommandBlock> {
        let mut b = sample();
        b[0].command = Some("ls".into());
        b[1].command = Some("false".into());
        b
    }

    #[test]
    fn hovered_card_gets_buttons_and_tint() {
        let b = with_commands();
        let mut s = snap(80, 10);
        let ctx = CardContext {
            hovered: Some(BlockId(0)),
            idle: true,
        };
        let chips = draw_cards(&mut s, &b, &ctx, |_| 0);
        let row0 = s.row_text(0);
        assert!(
            row0.trim_end().ends_with("▾ 折叠   ⧉ 复制   ↻ 重跑"),
            "{row0}"
        );
        let actions: Vec<_> = chips
            .iter()
            .filter(|c| c.block == BlockId(0))
            .map(|c| c.action)
            .collect();
        assert_eq!(
            actions,
            [CardAction::Fold, CardAction::Copy, CardAction::Rerun]
        );
        // Every chip cell hit-tests back to its chip.
        for c in &chips {
            for col in c.start..c.end {
                assert_eq!(chip_at(&chips, col, c.row), Some(*c));
            }
        }
        assert_eq!(chip_at(&chips, 0, 0), None);
        // Rows of the hovered card are lifted, rows outside are not.
        assert_ne!(s.row(2)[0].bg, s.default_bg);
        assert_eq!(s.row(8)[0].bg, s.default_bg);
    }

    #[test]
    fn failed_card_is_red_with_exit_code() {
        let b = with_commands();
        let mut s = snap(80, 10);
        let ctx = CardContext {
            hovered: None,
            idle: true,
        };
        let chips = draw_cards(&mut s, &b, &ctx, |_| 0);
        assert!(chips.is_empty(), "no buttons without hover");
        assert!(s.row_text(4).contains("✗ 退出码 2"), "{}", s.row_text(4));
        let tint = s.row(5)[0].bg;
        assert!(tint.r > tint.g && tint.r > tint.b, "{tint:?}");
        assert_eq!(s.row(0)[0].bg, s.default_bg, "successful cards stay plain");
    }

    #[test]
    fn buttons_respect_state_and_space() {
        let mut b = with_commands();
        b[0].folded = true;
        let mut s = snap(80, 10);
        let busy = CardContext {
            hovered: Some(BlockId(0)),
            idle: false,
        };
        let chips = draw_cards(&mut s, &b, &busy, |_| 10);
        assert!(s.row_text(0).contains("▸ 展开"));
        assert!(
            !chips.iter().any(|c| c.action == CardAction::Rerun),
            "no rerun while busy"
        );
        assert!(chips.iter().all(|c| c.end <= 70), "table badge space kept");
        // A right prompt in the way: no buttons rather than drawing over it.
        let mut s = snap(80, 10);
        overlay::put_text(
            &mut s,
            0,
            70,
            "12:00",
            Rgb::new(1, 1, 1),
            CellFlags::default(),
        );
        assert!(draw_cards(&mut s, &b, &busy, |_| 0).is_empty());
        // Running blocks get no buttons.
        let mut s = snap(80, 10);
        let ctx = CardContext {
            hovered: Some(BlockId(2)),
            idle: false,
        };
        assert!(draw_cards(&mut s, &b, &ctx, |_| 0).is_empty());
        assert_eq!(card_at(&b, 7, 9), None);
        assert_eq!(card_at(&b, 5, 9), Some(BlockId(1)));
    }
}
