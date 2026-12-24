//! Screen reader support (VoiceOver, Narrator, Orca) through AccessKit.
//!
//! The app gathers what is on screen into a plain [`Model`]; [`build`] turns
//! it into an AccessKit tree. Only the model knows about panes and tables,
//! so the tree code can be tested without a window.
//!
//! Tree shape:
//!
//! ```text
//! Window "Shellscape"
//! ├─ TabList (two tabs or more) ─ Tab …
//! ├─ Terminal "<pane label>"        one per visible pane; the focused
//! │  ├─ TextRun …                   one per screen row; caret on the cursor
//! │  ├─ List "命令"                  finished/running command blocks
//! │  │  └─ ListItem "ls -la，成功"
//! │  └─ Table                       an open table view
//! │     └─ Row ─ Cell …
//! ├─ Dialog "命令面板"               while open: TextInput + ListBox
//! └─ Status (live, polite)          announcements: a command finished
//! ```

use accesskit::{
    Action, Live, Node, NodeId, Rect, Role, TextPosition, TextSelection, TreeId, TreeInfo,
    TreeUpdate,
};

/// Everything a screen reader is told about, in physical window pixels.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Model {
    pub tabs: Vec<String>,
    pub active_tab: usize,
    pub panes: Vec<PaneInfo>,
    pub palette: Option<PaletteInfo>,
    /// Latest announcement (e.g. "ls 已完成"); read once when it changes.
    pub announcement: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PaneInfo {
    pub id: u64,
    pub label: String,
    /// `x, y, width, height` of the pane.
    pub rect: (f32, f32, f32, f32),
    /// Cell size, for the bounds of each row.
    pub cell: (f32, f32),
    /// Plain text of each screen row, top to bottom.
    pub lines: Vec<String>,
    /// Cursor row and column, when visible.
    pub cursor: Option<(u16, u16)>,
    pub focused: bool,
    pub blocks: Vec<BlockInfo>,
    pub table: Option<TableInfo>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BlockInfo {
    /// Index in the pane's block list (passed back on activation).
    pub index: usize,
    pub label: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableInfo {
    pub title: String,
    pub headers: Vec<String>,
    /// Shown rows (already filtered and sorted), capped at [`MAX_TABLE_ROWS`].
    pub rows: Vec<Vec<String>>,
    /// Rows after filtering, before the cap.
    pub total: usize,
    /// Position (among the filtered rows) of `rows[0]`.
    pub first: usize,
    /// Index into `rows` of the selected row.
    pub selected: Option<usize>,
}

impl TableInfo {
    /// A window of up to [`MAX_TABLE_ROWS`] rows around the selection.
    pub fn from_ui(t: &crate::table::TableUi) -> Self {
        let table = t.table();
        let order = t.visible_rows();
        let sel = t.selected_index();
        let first = sel
            .saturating_sub(MAX_TABLE_ROWS / 2)
            .min(order.len().saturating_sub(MAX_TABLE_ROWS));
        let headers = table
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| match t.sort() {
                Some((col, shellscape_table::SortDir::Asc)) if col == i => {
                    format!("{}，升序", c.name)
                }
                Some((col, shellscape_table::SortDir::Desc)) if col == i => {
                    format!("{}，降序", c.name)
                }
                _ => c.name.clone(),
            })
            .collect();
        let rows = order
            .iter()
            .skip(first)
            .take(MAX_TABLE_ROWS)
            .map(|&r| table.rows[r].cells.clone())
            .collect();
        let mut title = t.title().to_string();
        if !t.filter().is_empty() {
            title.push_str(&format!("，筛选：{}", t.filter()));
        }
        Self {
            title,
            headers,
            rows,
            total: order.len(),
            first,
            selected: (!order.is_empty()).then(|| sel - first),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PaletteInfo {
    pub query: String,
    pub placeholder: String,
    /// Label and shortcut hint of each visible match.
    pub items: Vec<(String, Option<String>)>,
    pub selected: usize,
}

/// Table rows handed to the screen reader; more would only slow it down.
pub const MAX_TABLE_ROWS: usize = 500;
const MAX_TABLE_COLS: usize = 100;

const ROOT: NodeId = NodeId(1);
const TAB_LIST: NodeId = NodeId(2);
const PALETTE: NodeId = NodeId(3);
const PALETTE_INPUT: NodeId = NodeId(4);
const PALETTE_LIST: NodeId = NodeId(5);
const STATUS: NodeId = NodeId(6);
const PALETTE_TEXT: NodeId = NodeId(7);
const TAB_BASE: u64 = 100;
const PALETTE_ITEM_BASE: u64 = 1_000;

// Per pane: a block of ids starting at `(pane id + 1) << 32`.
const LINE: u64 = 1;
const BLOCK_LIST: u64 = 1 << 20;
const BLOCK: u64 = BLOCK_LIST + 1;
const TABLE: u64 = 2 << 20;
const TABLE_ROW: u64 = TABLE + 1;
const TABLE_CELL: u64 = 4 << 20;

fn pane_base(pane: u64) -> u64 {
    (pane + 1) << 32
}

/// What a node id stands for, when a screen reader asks to act on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Tab(usize),
    Pane(u64),
    Block { pane: u64, index: usize },
    TableRow { pane: u64, row: usize },
    PaletteItem(usize),
    Other,
}

pub fn target(id: NodeId) -> Target {
    let n = id.0;
    if n >> 32 == 0 {
        return match n {
            _ if (TAB_BASE..PALETTE_ITEM_BASE).contains(&n) => Target::Tab((n - TAB_BASE) as usize),
            _ if n >= PALETTE_ITEM_BASE => Target::PaletteItem((n - PALETTE_ITEM_BASE) as usize),
            _ => Target::Other,
        };
    }
    let pane = (n >> 32) - 1;
    let local = n & 0xffff_ffff;
    if (BLOCK..TABLE).contains(&local) {
        Target::Block {
            pane,
            index: (local - BLOCK) as usize,
        }
    } else if (TABLE_ROW..TABLE_CELL).contains(&local) {
        Target::TableRow {
            pane,
            row: (local - TABLE_ROW) as usize,
        }
    } else {
        Target::Pane(pane)
    }
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::new(x as f64, y as f64, (x + w) as f64, (y + h) as f64)
}

/// The whole tree. AccessKit diffs it against the previous one.
pub fn build(model: &Model) -> TreeUpdate {
    let mut nodes = Vec::new();
    let mut root = Node::new(Role::Window);
    root.set_label("Shellscape");
    let mut focus = ROOT;

    if model.tabs.len() > 1 {
        let mut list = Node::new(Role::TabList);
        list.set_label("标签页");
        for (i, title) in model.tabs.iter().enumerate() {
            let id = NodeId(TAB_BASE + i as u64);
            let mut tab = Node::new(Role::Tab);
            tab.set_label(title.as_str());
            tab.set_selected(i == model.active_tab);
            tab.add_action(Action::Click);
            list.push_child(id);
            nodes.push((id, tab));
        }
        root.push_child(TAB_LIST);
        nodes.push((TAB_LIST, list));
    }

    for pane in &model.panes {
        let (id, f) = pane_nodes(pane, &mut nodes);
        root.push_child(id);
        if pane.focused {
            focus = f;
        }
    }

    if let Some(p) = &model.palette {
        let mut dialog = Node::new(Role::Dialog);
        dialog.set_label("命令面板");
        let mut input = Node::new(Role::TextInput);
        input.set_label("搜索命令");
        input.set_value(p.query.as_str());
        input.set_placeholder(p.placeholder.as_str());
        // The typed text as a text run, caret at the end, so readers can
        // read and spell it.
        let mut run = Node::new(Role::TextRun);
        run.set_value(p.query.as_str());
        let lengths: Vec<u8> = p.query.chars().map(|c| c.len_utf8() as u8).collect();
        let end = TextPosition {
            node: PALETTE_TEXT,
            character_index: lengths.len(),
        };
        run.set_character_lengths(lengths);
        input.push_child(PALETTE_TEXT);
        input.set_text_selection(TextSelection {
            anchor: end,
            focus: end,
        });
        nodes.push((PALETTE_TEXT, run));
        let mut list = Node::new(Role::ListBox);
        list.set_label("命令");
        for (i, (label, hint)) in p.items.iter().enumerate() {
            let id = NodeId(PALETTE_ITEM_BASE + i as u64);
            let mut item = Node::new(Role::ListBoxOption);
            item.set_label(label.as_str());
            if let Some(h) = hint {
                item.set_description(h.as_str());
            }
            item.set_selected(i == p.selected);
            item.add_action(Action::Click);
            list.push_child(id);
            nodes.push((id, item));
        }
        if !p.items.is_empty() {
            input.set_active_descendant(NodeId(PALETTE_ITEM_BASE + p.selected as u64));
        }
        input.set_controls(vec![PALETTE_LIST]);
        dialog.set_children(vec![PALETTE_INPUT, PALETTE_LIST]);
        nodes.push((PALETTE_INPUT, input));
        nodes.push((PALETTE_LIST, list));
        nodes.push((PALETTE, dialog));
        root.push_child(PALETTE);
        focus = PALETTE_INPUT;
    }

    let mut status = Node::new(Role::Status);
    status.set_live(Live::Polite);
    status.set_label(model.announcement.as_str());
    root.push_child(STATUS);
    nodes.push((STATUS, status));

    nodes.push((ROOT, root));
    let mut tree = TreeInfo::new(ROOT);
    tree.toolkit_name = Some("Shellscape".into());
    tree.toolkit_version = Some(env!("CARGO_PKG_VERSION").into());
    TreeUpdate {
        nodes,
        tree: Some(tree),
        tree_id: TreeId::ROOT,
        focus,
    }
}

/// A pane's nodes; returns its id and the node that takes focus in it.
fn pane_nodes(pane: &PaneInfo, nodes: &mut Vec<(NodeId, Node)>) -> (NodeId, NodeId) {
    let base = pane_base(pane.id);
    let id = NodeId(base);
    let (x, y, w, h) = pane.rect;
    let (_, ch) = pane.cell;
    let mut term = Node::new(Role::Terminal);
    term.set_label(pane.label.as_str());
    term.set_bounds(rect(x, y, w, h));
    term.set_read_only();
    term.add_action(Action::Focus);

    let last = pane.lines.len().saturating_sub(1);
    for (row, text) in pane.lines.iter().enumerate() {
        let lid = NodeId(base + LINE + row as u64);
        let mut run = Node::new(Role::TextRun);
        // Every row but the last ends in a line break, so readers see
        // separate lines when they read the whole terminal.
        let value = if row < last {
            format!("{text}\n")
        } else {
            text.clone()
        };
        let lengths: Vec<u8> = value.chars().map(|c| c.len_utf8() as u8).collect();
        run.set_value(value);
        run.set_character_lengths(lengths);
        run.set_bounds(rect(x, y + row as f32 * ch, w, ch));
        term.push_child(lid);
        nodes.push((lid, run));
    }
    if let Some((row, col)) = pane.cursor
        && let Some(line) = pane.lines.get(row as usize)
    {
        let pos = TextPosition {
            node: NodeId(base + LINE + row as u64),
            character_index: char_index(line, col),
        };
        term.set_text_selection(TextSelection {
            anchor: pos,
            focus: pos,
        });
    }

    if !pane.blocks.is_empty() {
        let lid = NodeId(base + BLOCK_LIST);
        let mut list = Node::new(Role::List);
        list.set_label("命令");
        for b in &pane.blocks {
            let bid = NodeId(base + BLOCK + b.index as u64);
            let mut item = Node::new(Role::ListItem);
            item.set_label(b.label.as_str());
            item.add_action(Action::Click);
            list.push_child(bid);
            nodes.push((bid, item));
        }
        term.push_child(lid);
        nodes.push((lid, list));
    }

    let mut focus = id;
    if let Some(t) = &pane.table {
        let tid = NodeId(base + TABLE);
        let mut table = Node::new(Role::Table);
        table.set_label(t.title.as_str());
        table.set_bounds(rect(x, y, w, h));
        let cols = t.headers.len().min(MAX_TABLE_COLS);
        table.set_column_count(cols);
        table.set_row_count(t.total + 1);
        if t.total > t.rows.len() {
            table.set_description(format!("显示前 {} 行，共 {} 行", t.rows.len(), t.total));
        }
        let mut row_node = |r: usize, cells: &[String], header: bool| {
            let rid = NodeId(base + TABLE_ROW + r as u64);
            let mut row = Node::new(Role::Row);
            row.set_row_index(r);
            for (c, text) in cells.iter().take(cols).enumerate() {
                let cid = NodeId(base + TABLE_CELL + (r * MAX_TABLE_COLS + c) as u64);
                let mut cell = Node::new(if header {
                    Role::ColumnHeader
                } else {
                    Role::Cell
                });
                cell.set_label(text.as_str());
                cell.set_column_index(c);
                cell.set_row_index(r);
                row.push_child(cid);
                nodes.push((cid, cell));
            }
            if !header {
                row.add_action(Action::Click);
                row.set_selected(t.selected == Some(r - 1));
            }
            table.push_child(rid);
            nodes.push((rid, row));
            rid
        };
        row_node(0, &t.headers, true);
        let mut selected_row = None;
        for (i, cells) in t.rows.iter().enumerate() {
            let rid = row_node(i + 1, cells, false);
            if t.selected == Some(i) {
                selected_row = Some(rid);
            }
        }
        if let Some(r) = selected_row {
            table.set_active_descendant(r);
        }
        table.add_action(Action::Focus);
        term.push_child(tid);
        nodes.push((tid, table));
        focus = tid;
    }
    nodes.push((id, term));
    (id, focus)
}

/// Character index of screen column `col` in a row's text (wide characters
/// take two columns).
fn char_index(line: &str, col: u16) -> usize {
    let mut width = 0usize;
    for (i, c) in line.chars().enumerate() {
        // Combining characters belong to the character before them.
        let w = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
        if width >= col as usize && w > 0 {
            return i;
        }
        width += w;
    }
    line.chars().count()
}

/// How a finished command is announced: its name, the outcome, and short
/// output read out in full.
pub fn finished_announcement(
    command: &str,
    exit_code: Option<i32>,
    output: Option<&str>,
) -> String {
    let name = if command.trim().is_empty() {
        "命令"
    } else {
        command.trim()
    };
    let outcome = match exit_code {
        Some(0) | None => "完成".to_string(),
        Some(code) => format!("失败，退出码 {code}"),
    };
    let mut s = format!("{name} {outcome}");
    if let Some(out) = output.map(str::trim).filter(|o| !o.is_empty()) {
        let lines = out.lines().count();
        if lines <= 5 && out.chars().count() <= 400 {
            s.push('。');
            s.push_str(out);
        } else {
            s.push_str(&format!("，输出 {lines} 行"));
        }
    }
    s
}

/// Label of a command block in the list.
pub fn block_label(command: Option<&str>, state: &shellscape_core::BlockState) -> String {
    use shellscape_core::BlockState;
    let cmd = command
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .unwrap_or("命令");
    match state {
        BlockState::Prompt => format!("{cmd}，等待输入"),
        BlockState::Running => format!("{cmd}，运行中"),
        BlockState::Finished {
            exit_code: Some(0) | None,
        } => format!("{cmd}，成功"),
        BlockState::Finished {
            exit_code: Some(code),
        } => format!("{cmd}，失败，退出码 {code}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(id: u64, focused: bool) -> PaneInfo {
        PaneInfo {
            id,
            label: format!("pane {id}"),
            rect: (0.0, 0.0, 800.0, 600.0),
            cell: (8.0, 16.0),
            lines: vec!["$ ls".into(), "a.txt  中文.md".into(), "$ ".into()],
            cursor: Some((2, 2)),
            focused,
            blocks: vec![BlockInfo {
                index: 0,
                label: "ls，成功".into(),
            }],
            table: None,
        }
    }

    fn node(update: &TreeUpdate, id: NodeId) -> &Node {
        &update.nodes.iter().find(|(n, _)| *n == id).expect("node").1
    }

    #[test]
    fn panes_become_terminals_with_a_caret() {
        let m = Model {
            panes: vec![pane(0, false), pane(1, true)],
            ..Default::default()
        };
        let u = build(&m);
        assert_eq!(u.focus, NodeId(pane_base(1)));
        let term = node(&u, NodeId(pane_base(1)));
        assert_eq!(term.role(), Role::Terminal);
        assert_eq!(term.children().len(), 4); // 3 lines + command list
        let sel = term.text_selection().expect("caret");
        assert_eq!(sel.focus.node, NodeId(pane_base(1) + LINE + 2));
        assert_eq!(sel.focus.character_index, 2);
        let line = node(&u, NodeId(pane_base(1) + LINE + 1));
        assert_eq!(line.value(), Some("a.txt  中文.md\n"));
        assert_eq!(
            line.character_lengths().len(),
            "a.txt  中文.md\n".chars().count()
        );
        // The last row has no line break.
        assert_eq!(
            node(&u, NodeId(pane_base(1) + LINE + 2)).value(),
            Some("$ ")
        );
        // Every child named by a node is in the update.
        for (_, n) in &u.nodes {
            for c in n.children() {
                assert!(u.nodes.iter().any(|(id, _)| id == c), "missing {c:?}");
            }
        }
    }

    #[test]
    fn combining_characters_go_with_their_base() {
        assert_eq!(char_index("e\u{301}x", 0), 0);
        assert_eq!(char_index("e\u{301}x", 1), 2);
        assert_eq!(char_index("e\u{301}", 1), 2);
    }

    #[test]
    fn wide_characters_count_as_one_character() {
        assert_eq!(char_index("中文ab", 4), 2);
        assert_eq!(char_index("中文ab", 5), 3);
        assert_eq!(char_index("ab", 10), 2);
    }

    #[test]
    fn palette_takes_focus_and_points_at_the_selection() {
        let m = Model {
            panes: vec![pane(0, true)],
            palette: Some(PaletteInfo {
                query: "spl".into(),
                placeholder: String::new(),
                items: vec![
                    ("向右分屏".into(), Some("⌘D".into())),
                    ("向下分屏".into(), None),
                ],
                selected: 1,
            }),
            ..Default::default()
        };
        let u = build(&m);
        assert_eq!(u.focus, PALETTE_INPUT);
        let input = node(&u, PALETTE_INPUT);
        assert_eq!(input.value(), Some("spl"));
        assert_eq!(
            input.active_descendant(),
            Some(NodeId(PALETTE_ITEM_BASE + 1))
        );
        assert_eq!(
            target(NodeId(PALETTE_ITEM_BASE + 1)),
            Target::PaletteItem(1)
        );
    }

    #[test]
    fn tables_have_header_and_rows() {
        let mut p = pane(3, true);
        p.table = Some(TableInfo {
            title: "ps".into(),
            headers: vec!["PID".into(), "CMD".into()],
            rows: vec![
                vec!["1".into(), "init".into()],
                vec!["2".into(), "zsh".into()],
            ],
            total: 2,
            first: 0,
            selected: Some(1),
        });
        let u = build(&Model {
            panes: vec![p],
            ..Default::default()
        });
        let table_id = NodeId(pane_base(3) + TABLE);
        assert_eq!(u.focus, table_id);
        let table = node(&u, table_id);
        assert_eq!(table.role(), Role::Table);
        assert_eq!(table.children().len(), 3);
        let selected = NodeId(pane_base(3) + TABLE_ROW + 2);
        assert_eq!(table.active_descendant(), Some(selected));
        assert!(node(&u, selected).is_selected().unwrap_or(false));
        assert_eq!(target(selected), Target::TableRow { pane: 3, row: 2 });
    }

    #[test]
    fn ids_map_back_to_targets() {
        assert_eq!(target(NodeId(TAB_BASE + 2)), Target::Tab(2));
        assert_eq!(target(NodeId(pane_base(5))), Target::Pane(5));
        assert_eq!(target(NodeId(pane_base(5) + LINE + 7)), Target::Pane(5));
        assert_eq!(
            target(NodeId(pane_base(5) + BLOCK + 4)),
            Target::Block { pane: 5, index: 4 }
        );
        assert_eq!(target(ROOT), Target::Other);
    }

    #[test]
    fn tabs_only_with_two_or_more() {
        let one = build(&Model {
            tabs: vec!["zsh".into()],
            panes: vec![pane(0, true)],
            ..Default::default()
        });
        assert!(!one.nodes.iter().any(|(id, _)| *id == TAB_LIST));
        let two = build(&Model {
            tabs: vec!["zsh".into(), "vim".into()],
            active_tab: 1,
            panes: vec![pane(0, true)],
            ..Default::default()
        });
        assert!(
            node(&two, NodeId(TAB_BASE + 1))
                .is_selected()
                .unwrap_or(false)
        );
    }

    #[test]
    fn announcements() {
        assert_eq!(
            finished_announcement("ls", Some(0), Some("a\nb\n")),
            "ls 完成。a\nb"
        );
        assert_eq!(
            finished_announcement("make", Some(2), Some(&"x\n".repeat(50))),
            "make 失败，退出码 2，输出 50 行"
        );
        assert_eq!(finished_announcement("", None, None), "命令 完成");
        assert_eq!(
            block_label(
                Some("ls"),
                &shellscape_core::BlockState::Finished { exit_code: Some(1) }
            ),
            "ls，失败，退出码 1"
        );
    }
}
