//! # shellscape-table
//!
//! Turns the text output of a finished command block into a [`Table`] that a
//! frontend can sort, filter and act on, without ever touching the raw
//! output (which stays in the terminal for copying and piping).
//!
//! Recognised today:
//!
//! | source | how it is recognised |
//! |---|---|
//! | `ls -l` (GNU, BSD/macOS, long-iso) | command is `ls`/`ll` with `-l`, or output looks like a long listing |
//! | plain `ls` | command is `ls` without `-l`; grid or one-per-line |
//! | `ps` (any column set) | command is `ps` |
//! | `docker ps`, `docker images`, `kubectl get`, … | header with columns separated by 2+ spaces |
//! | `df`, `free`, `lsof`, … | whitespace-separated with a header, last column takes the rest |
//! | JSON, JSON Lines | output parses as JSON |
//! | CSV / TSV | a `.csv`/`.tsv` file in the command, or consistent delimiters |
//!
//! Everything here is plain data and pure functions; it depends on no UI,
//! terminal or PTY crate.

mod action;
mod columns;
mod command;
mod csv;
mod json;
mod ls;
mod value;
mod view;

pub use action::{ActionId, ActionKind, RowAction, row_actions, shell_quote};
pub use command::CommandLine;
pub use value::SortKey;
pub use view::{SortDir, TableView};

/// What produced a table; decides the row actions on offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TableKind {
    /// `ls -l` style listing.
    LsLong,
    /// Plain `ls`: names only.
    Ls,
    /// `ps` in any of its column layouts.
    Ps,
    /// `docker ps` / `podman ps`.
    DockerPs,
    /// `docker images`.
    DockerImages,
    /// `lsof`: open files with their process.
    Lsof,
    /// `netstat` / `ss`: sockets.
    Sockets,
    /// Any other column-aligned tool output (`kubectl get`, `df`, …).
    Columns,
    Json,
    Csv,
    Tsv,
}

/// How a column's values compare when sorting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColumnKind {
    Text,
    /// Plain numbers, optionally with a trailing `%`.
    Number,
    /// Byte sizes like `512`, `4.0K`, `1.2GB`, `3.5 MiB`.
    Size,
    /// `ls -l` timestamps (`Dec 15 21:34`, `Dec 15  2025`, ISO).
    Time,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub kind: ColumnKind,
    /// Numbers read better right-aligned.
    pub align_right: bool,
}

impl Column {
    pub fn new(name: impl Into<String>, kind: ColumnKind) -> Self {
        Column {
            name: name.into(),
            kind,
            align_right: matches!(kind, ColumnKind::Number | ColumnKind::Size),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// One string per column (empty when missing).
    pub cells: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub kind: TableKind,
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
    /// The command that produced it (empty when unknown); row actions use
    /// it to talk to the same tool (`podman` vs `docker`, `kubectl -n x`).
    pub source: CommandLine,
    /// The output had more rows than [`MAX_ROWS`]; only the first ones
    /// are here.
    pub truncated: bool,
}

impl Table {
    /// Index of the first column whose name matches (ASCII case-insensitive).
    pub fn column(&self, name: &str) -> Option<usize> {
        self.columns
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(name))
    }

    /// Cell text, or `""` when out of range.
    pub fn cell(&self, row: usize, col: usize) -> &str {
        self.rows
            .get(row)
            .and_then(|r| r.cells.get(col))
            .map(String::as_str)
            .unwrap_or("")
    }

    /// Tab-separated copy of the whole table (header first), handy for
    /// pasting into a spreadsheet.
    pub fn to_tsv(&self, rows: &[usize]) -> String {
        let mut out = self
            .columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>()
            .join("\t");
        for &r in rows {
            out.push('\n');
            let cells: Vec<&str> = (0..self.columns.len()).map(|c| self.cell(r, c)).collect();
            out.push_str(&cells.join("\t").replace('\n', " "));
        }
        out
    }

    /// Build from rows, padding short rows and inferring a kind for every
    /// column the caller left as `Text`.
    pub(crate) fn build(kind: TableKind, mut columns: Vec<Column>, mut rows: Vec<Row>) -> Self {
        let n = columns.len();
        for r in &mut rows {
            r.cells.resize(n, String::new());
        }
        for (i, col) in columns.iter_mut().enumerate() {
            if col.kind == ColumnKind::Text {
                let k = value::infer_kind(rows.iter().map(|r| r.cells[i].as_str()));
                *col = Column::new(std::mem::take(&mut col.name), k);
            }
        }
        Table {
            kind,
            columns,
            rows,
            source: CommandLine::default(),
            truncated: false,
        }
    }
}

/// Largest output (in bytes) worth parsing; beyond this the table would be
/// unusable anyway and parsing would stall the UI.
pub const MAX_INPUT: usize = 8 * 1024 * 1024;

/// Most rows a table keeps; more would make sorting and filtering laggy.
pub const MAX_ROWS: usize = 100_000;

/// Most columns a table keeps (a CSV line full of commas isn't a table).
pub const MAX_COLUMNS: usize = 512;

/// `output` cut after its first `lines` lines, if it has more.
fn first_lines(output: &str, lines: usize) -> Option<&str> {
    output
        .match_indices('\n')
        .nth(lines)
        .map(|(i, _)| &output[..=i])
}

/// Try to turn a command's output into a table.
///
/// `command` is the command line as typed (if the shell integration
/// reported it); it is only used as a hint. Returns `None` when the output
/// does not look tabular, so the frontend can stay out of the way.
pub fn detect(command: Option<&str>, output: &str) -> Option<Table> {
    if output.len() > MAX_INPUT || output.trim().is_empty() {
        return None;
    }
    let cmd = command.map(CommandLine::parse).unwrap_or_default();
    // Line-based output: don't parse what would be cut anyway. (JSON can
    // spread one row over many lines, so it is parsed whole.)
    let json = output.trim_start().starts_with(['[', '{']);
    let (output, cut) = match first_lines(output, MAX_ROWS + 64) {
        Some(head) if !json => (head, true),
        _ => (output, false),
    };
    let mut table = by_command(&cmd, output).or_else(|| by_content(&cmd, output))?;
    if table.columns.len() > MAX_COLUMNS {
        return None;
    }
    if table.rows.len() > MAX_ROWS {
        table.rows.truncate(MAX_ROWS);
        table.truncated = true;
    }
    table.truncated |= cut;
    table.source = cmd;
    (!table.rows.is_empty() && !table.columns.is_empty()).then_some(table)
}

/// A CSV/TSV file's text as a table (header row first). `delim` = `None`
/// picks the best of `,` `\t` `;` `|`. `None` when it isn't a table.
pub fn parse_delimited(text: &str, delim: Option<char>) -> Option<Table> {
    csv::parse(text, delim).filter(|t| !t.columns.is_empty())
}

/// A table someone else parsed (a plugin): a header and rows of cells.
/// Column kinds (number, size, time) are inferred as for built-in tables.
/// `None` when there are no columns or no rows.
pub fn from_cells(
    command: Option<&str>,
    columns: Vec<String>,
    rows: Vec<Vec<String>>,
) -> Option<Table> {
    if columns.is_empty() || rows.is_empty() {
        return None;
    }
    let columns = columns
        .into_iter()
        .map(|c| Column::new(c, ColumnKind::Text))
        .collect();
    let rows = rows.into_iter().map(|cells| Row { cells }).collect();
    let mut table = Table::build(TableKind::Columns, columns, rows);
    table.source = command.map(CommandLine::parse).unwrap_or_default();
    Some(table)
}

fn by_command(cmd: &CommandLine, output: &str) -> Option<Table> {
    // Output that went through a filter (`ps aux | grep x`) has usually
    // lost its header, so only trust the program name without a pipe —
    // except for formatters that keep the shape (`| head`, `| sort`).
    if !cmd.output_shape_kept() {
        return None;
    }
    let prog = cmd.program.as_str();
    let sub = cmd.args.first().map(String::as_str).unwrap_or("");
    match prog {
        "ls" | "ll" | "la" | "l" | "gls" | "eza" | "exa" => {
            let long = matches!(prog, "ll" | "l") || cmd.has_short_flag('l');
            match ls::parse_long(output) {
                Some(t) => Some(t),
                None if long => None,
                None => ls::parse_names(output),
            }
        }
        "ps" => columns::parse_whitespace(output, TableKind::Ps),
        "docker" | "podman" | "nerdctl" => {
            let kind = match (sub, cmd.args.get(1).map(String::as_str)) {
                ("ps", _) | ("container", Some("ls" | "list" | "ps")) => TableKind::DockerPs,
                ("images", _) | ("image", Some("ls" | "list")) => TableKind::DockerImages,
                _ => TableKind::Columns,
            };
            columns::parse_aligned(output, kind)
        }
        "kubectl" | "k" | "helm" | "oc" | "nomad" | "consul" | "systemctl" | "brew" => {
            columns::parse_aligned(output, TableKind::Columns)
        }
        "lsof" => columns::parse_spans(
            output,
            TableKind::Lsof,
            |l| l.starts_with("COMMAND"),
            |_| false,
        ),
        "netstat" => columns::parse_spans(
            output,
            TableKind::Sockets,
            |l| l.starts_with("Proto"),
            |l| l.starts_with("Active "),
        ),
        "ss" => columns::parse_spans(
            output,
            TableKind::Sockets,
            |l| l.starts_with("Netid") || l.starts_with("State"),
            |_| false,
        ),
        "df" | "free" | "lsblk" => columns::parse_whitespace(output, TableKind::Columns)
            .or_else(|| columns::parse_aligned(output, TableKind::Columns)),
        _ => None,
    }
}

fn by_content(cmd: &CommandLine, output: &str) -> Option<Table> {
    let t = output.trim_start();
    if (t.starts_with('{') || t.starts_with('['))
        && let Some(table) = json::parse(output)
    {
        return Some(table);
    }
    if let Some(ext) = cmd.data_file_ext() {
        match ext {
            "csv" => return csv::parse(output, Some(',')),
            "tsv" | "tab" => return csv::parse(output, Some('\t')),
            "json" | "jsonl" | "ndjson" => return json::parse(output),
            _ => {}
        }
    }
    if let Some(table) = ls::parse_long(output) {
        return Some(table);
    }
    csv::sniff(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_from_cells_pad_rows_and_infer_kinds() {
        let t = from_cells(
            Some("kv --all"),
            vec!["Key".into(), "Size".into()],
            vec![vec!["a".into(), "4.0K".into()], vec!["b".into()]],
        )
        .unwrap();
        assert_eq!(t.columns[1].kind, ColumnKind::Size);
        assert_eq!(t.cell(1, 1), "");
        assert_eq!(t.source.program, "kv");
        assert!(from_cells(None, vec![], vec![vec!["x".into()]]).is_none());
        assert!(from_cells(None, vec!["A".into()], vec![]).is_none());
    }

    #[test]
    fn empty_and_prose_are_not_tables() {
        assert!(detect(None, "").is_none());
        assert!(detect(Some("echo hi"), "hi\n").is_none());
        assert!(
            detect(
                Some("cat notes.txt"),
                "Hello there.\nThis is, well, text.\n"
            )
            .is_none()
        );
        assert!(
            detect(
                Some("git status"),
                "On branch main\nnothing to commit, working tree clean\n"
            )
            .is_none()
        );
    }

    #[test]
    fn grep_loses_ps_header() {
        let out = "jo  123  0.0  0.1  1234  567 s000  S  9:00PM  0:00.01 vim\n";
        assert!(detect(Some("ps aux | grep vim"), out).is_none());
    }

    #[test]
    fn tsv_copy() {
        let t = detect(Some("cat a.csv"), "a,b\n1,\"x\ny\"\n").unwrap();
        assert_eq!(t.to_tsv(&[0]), "a\tb\n1\tx y");
    }
}
