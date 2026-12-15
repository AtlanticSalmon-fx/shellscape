//! Scrollback search: what a frontend asks for and what it gets back.
//!
//! Positions are absolute lines (scrollback-inclusive, like command blocks),
//! so matches stay put while new output arrives.

/// A search request.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchQuery {
    pub pattern: String,
    /// Treat `pattern` as a regular expression instead of plain text.
    pub regex: bool,
}

impl SearchQuery {
    pub fn plain(pattern: impl Into<String>) -> Self {
        Self {
            pattern: pattern.into(),
            regex: false,
        }
    }

    pub fn regex(pattern: impl Into<String>) -> Self {
        Self {
            pattern: pattern.into(),
            regex: true,
        }
    }
}

/// A cell position in absolute coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LinePoint {
    pub line: i64,
    pub col: u16,
}

/// One match, `start..=end` (inclusive; a match can wrap across lines).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SearchMatch {
    pub start: LinePoint,
    pub end: LinePoint,
}

impl SearchMatch {
    /// Columns of this match on absolute line `line` (inclusive), given
    /// the screen width.
    pub fn cols_on(&self, line: i64, cols: u16) -> Option<(u16, u16)> {
        if line < self.start.line || line > self.end.line || cols == 0 {
            return None;
        }
        let from = if line == self.start.line {
            self.start.col
        } else {
            0
        };
        let to = if line == self.end.line {
            self.end.col
        } else {
            cols - 1
        };
        Some((from.min(cols - 1), to.min(cols - 1)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchError {
    /// The regex does not compile (message for the user).
    InvalidPattern(String),
}

impl std::fmt::Display for SearchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SearchError::InvalidPattern(m) => write!(f, "invalid pattern: {m}"),
        }
    }
}

impl std::error::Error for SearchError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_of_a_wrapped_match() {
        let m = SearchMatch {
            start: LinePoint { line: 3, col: 8 },
            end: LinePoint { line: 4, col: 1 },
        };
        assert_eq!(m.cols_on(2, 10), None);
        assert_eq!(m.cols_on(3, 10), Some((8, 9)));
        assert_eq!(m.cols_on(4, 10), Some((0, 1)));
    }
}
