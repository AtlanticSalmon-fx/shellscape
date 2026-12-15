//! Scrollback search over the emulator grid.
//!
//! Each logical line (rows joined across soft wraps, trailing blanks
//! trimmed) is matched on its own, so `^` and `$` mean the start and end of
//! a line of output, like in an editor.

use alacritty_terminal::Term;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use regex::RegexBuilder;
use shellscape_core::{LinePoint, SearchError, SearchMatch, SearchQuery};

/// Compiled patterns can be large; keep a broken regex from eating memory.
const REGEX_SIZE_LIMIT: usize = 4 << 20;

pub fn search<T>(
    term: &Term<T>,
    live_top: i64,
    query: &SearchQuery,
    limit: usize,
) -> Result<Vec<SearchMatch>, SearchError> {
    if query.pattern.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    // Smart case, as in most editors and terminals.
    let case_insensitive = !query.pattern.chars().any(char::is_uppercase);
    let pattern = if query.regex {
        query.pattern.clone()
    } else {
        regex::escape(&query.pattern)
    };
    let re = RegexBuilder::new(&pattern)
        .case_insensitive(case_insensitive)
        .size_limit(REGEX_SIZE_LIMIT)
        .build()
        .map_err(|e| SearchError::InvalidPattern(short_error(&e)))?;

    let grid = term.grid();
    let cols = term.columns();
    let top = -(grid.history_size() as i32);
    let bottom = term.screen_lines() as i32 - 1;

    let mut out = Vec::new();
    let mut text = String::new();
    // Byte offset in `text` -> cell, one entry per char.
    let mut cells: Vec<(usize, LinePoint)> = Vec::new();
    let mut line = top;
    while line <= bottom {
        text.clear();
        cells.clear();
        // Gather one logical line.
        loop {
            let row = &grid[Line(line)];
            let abs = line as i64 + live_top;
            for col in 0..cols {
                let cell = &row[Column(col)];
                if cell
                    .flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    continue;
                }
                let at = LinePoint {
                    line: abs,
                    col: col as u16,
                };
                cells.push((text.len(), at));
                text.push(cell.c);
                for &c in cell.zerowidth().unwrap_or_default() {
                    text.push(c);
                }
            }
            let wrapped = cols > 0 && row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
            line += 1;
            if !wrapped || line > bottom {
                break;
            }
        }
        let trimmed = text.trim_end().len();
        for m in re.find_iter(&text[..trimmed]) {
            if m.is_empty() {
                continue;
            }
            let start = cell_at(&cells, m.start());
            let end = cell_at(&cells, m.end() - 1);
            out.push(SearchMatch { start, end });
        }
    }
    if out.len() > limit {
        out.drain(..out.len() - limit);
    }
    Ok(out)
}

/// The cell whose text contains byte `byte`.
fn cell_at(cells: &[(usize, LinePoint)], byte: usize) -> LinePoint {
    let i = cells.partition_point(|&(b, _)| b <= byte);
    cells[i.saturating_sub(1)].1
}

/// First line of a regex error, without the pattern echo.
fn short_error(e: &regex::Error) -> String {
    let s = e.to_string();
    s.lines()
        .rev()
        .find(|l| l.starts_with("error:"))
        .map(|l| l.trim_start_matches("error:").trim().to_string())
        .unwrap_or(s)
}
