//! Table detection, then everything the UI does with a table: sort each
//! column both ways, filter with text from the input, row actions, TSV.
#![no_main]

use libfuzzer_sys::fuzz_target;
use shellscape_table::{SortDir, TableView, detect, row_actions};

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    // First line is the command (as the shell reported it), rest the output.
    let (command, output) = text.split_once('\n').unwrap_or(("", &text));
    let command = (!command.is_empty()).then_some(command);
    for cmd in [command, None] {
        let Some(table) = detect(cmd, output) else {
            continue;
        };
        let mut view = TableView::new(&table);
        for col in 0..table.columns.len().min(8) {
            view.set_sort(&table, Some((col, SortDir::Asc)));
            view.set_sort(&table, Some((col, SortDir::Desc)));
        }
        let filter: String = command.unwrap_or("").chars().take(40).collect();
        view.set_filter(&table, &filter);
        for &row in view.rows().iter().take(4) {
            let _ = row_actions(&table, row);
        }
        let rows: Vec<usize> = view.rows().iter().copied().take(16).collect();
        let _ = table.to_tsv(&rows);
    }
});
