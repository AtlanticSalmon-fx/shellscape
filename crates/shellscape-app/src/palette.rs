//! The command palette: every command, searchable by name, with its
//! shortcut shown so it sticks. Pure state; the renderer draws it.

/// One command in the palette.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// Menu / script id (`split-right`, `tab:2`, `plugin:<id>`).
    pub id: String,
    pub label: String,
    /// Extra search words (English names, synonyms).
    pub keywords: String,
    pub hint: Option<String>,
}

/// Rows visible at once.
pub const VISIBLE: usize = 10;
/// Rows visible at once in a guided form.
pub const FORM_VISIBLE: usize = 20;

#[derive(Debug, Clone)]
pub struct Palette {
    pub query: String,
    /// Shown while the query is empty.
    pub placeholder: std::borrow::Cow<'static, str>,
    /// When nothing matches, Enter takes the typed text: the chosen id is
    /// this prefix followed by the query (e.g. a font size in settings).
    pub free_input: Option<String>,
    items: Vec<Item>,
    /// A guided command form shown in place of a list (see `guide`).
    pub form: Option<crate::guide::Form>,
    /// Indices into `items`, best match first.
    matches: Vec<usize>,
    selected: usize,
}

impl Palette {
    pub fn new(items: Vec<Item>) -> Self {
        let mut p = Self {
            query: String::new(),
            placeholder: "输入命令名称搜索，例如“分屏”或 split".into(),
            free_input: None,
            form: None,
            matches: Vec::new(),
            items,
            selected: 0,
        };
        p.refilter();
        p
    }

    /// A palette showing `form`: one row per field, then the buttons and
    /// the command explained. Typing edits the selected field.
    pub fn form(form: crate::guide::Form) -> Self {
        let mut p = Self::new(Vec::new());
        p.form = Some(form);
        p.sync_form();
        p
    }

    /// Rebuild the rows, query and placeholder from the form.
    fn sync_form(&mut self) {
        let Some(f) = &self.form else { return };
        self.items = f
            .rows()
            .into_iter()
            .enumerate()
            .map(|(i, r)| Item {
                id: format!("{}{i}", if r.selectable { "form:" } else { "" }),
                label: r.label,
                keywords: String::new(),
                hint: r.hint,
            })
            .collect();
        self.matches = (0..self.items.len()).collect();
        self.selected = f.selected_row();
        self.query = f.query().to_owned();
        self.placeholder = f.placeholder().into();
    }

    /// Apply `edit` to the form, if this palette shows one.
    fn with_form(&mut self, edit: impl FnOnce(&mut crate::guide::Form)) -> bool {
        let Some(f) = &mut self.form else {
            return false;
        };
        edit(f);
        self.sync_form();
        true
    }

    /// Enter in a form: the finished command, or `None` to stay open.
    pub fn form_enter(&mut self) -> Option<crate::guide::Done> {
        let done = self.form.as_mut()?.enter();
        self.sync_form();
        done
    }

    /// A click on visible row `row` of a form.
    pub fn form_click(&mut self, row: usize) -> Option<crate::guide::Done> {
        let start = self.window_start();
        let done = self.form.as_mut()?.click(start + row);
        self.sync_form();
        done
    }

    /// ←/→: step a form's toggle or choice. Nothing in a plain list.
    pub fn cycle(&mut self, delta: isize) {
        self.with_form(|f| f.cycle(delta));
    }

    pub fn push_str(&mut self, s: &str) {
        if self.with_form(|f| f.push_str(s)) {
            return;
        }
        self.query.extend(s.chars().filter(|c| !c.is_control()));
        self.refilter();
    }

    pub fn set_query(&mut self, q: &str) {
        if self.with_form(|f| f.set(q)) {
            return;
        }
        self.query.clear();
        self.push_str(q);
    }

    pub fn backspace(&mut self) {
        if self.with_form(|f| f.backspace()) {
            return;
        }
        self.query.pop();
        self.refilter();
    }

    /// Move the selection, wrapping around.
    pub fn move_by(&mut self, delta: isize) {
        if self.with_form(|f| f.move_by(delta)) {
            return;
        }
        let n = self.matches.len() as isize;
        if n > 0 {
            self.selected = (self.selected as isize + delta).rem_euclid(n) as usize;
        }
    }

    pub fn chosen(&self) -> Option<&Item> {
        self.matches.get(self.selected).map(|&i| &self.items[i])
    }

    /// The id Enter runs: the selected row, else the typed text if this
    /// palette takes free input.
    pub fn chosen_id(&self) -> Option<String> {
        if let Some(item) = self.chosen() {
            return Some(item.id.clone());
        }
        let prefix = self.free_input.as_ref()?;
        let q = self.query.trim();
        (!q.is_empty()).then(|| format!("{prefix}{q}"))
    }

    /// Select the row with `id`, if it is showing.
    pub fn select_id(&mut self, id: &str) {
        self.select_where(|item| item.id == id);
    }

    /// Select the first showing row that `f` accepts.
    pub fn select_where(&mut self, f: impl Fn(&Item) -> bool) {
        if let Some(pos) = self.matches.iter().position(|&i| f(&self.items[i])) {
            self.selected = pos;
        }
    }

    /// The visible window of matches and which of them is selected.
    pub fn visible(&self) -> (Vec<&Item>, usize) {
        let start = self.window_start();
        let rows = self.matches[start..]
            .iter()
            .take(self.limit())
            .map(|&i| &self.items[i])
            .collect();
        (rows, self.selected - start)
    }

    /// Rows shown at once: a form shows its fields and the explanation.
    fn limit(&self) -> usize {
        if self.form.is_some() {
            FORM_VISIBLE
        } else {
            VISIBLE
        }
    }

    fn window_start(&self) -> usize {
        self.selected.saturating_sub(self.limit() - 1)
    }

    fn refilter(&mut self) {
        let terms: Vec<String> = self
            .query
            .to_lowercase()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let mut scored: Vec<(i32, usize)> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| score(&terms, item).map(|s| (s, i)))
            .collect();
        // Best score first; ties keep menu order.
        scored.sort_by_key(|&(s, i)| (-s, i));
        self.matches = scored.into_iter().map(|(_, i)| i).collect();
        self.selected = 0;
    }
}

/// Every term must match the label or keywords: as a substring (better at
/// a word start) or, failing that, as a subsequence of the label.
fn score(terms: &[String], item: &Item) -> Option<i32> {
    let label = item.label.to_lowercase();
    let hay = format!("{label} {} {}", item.keywords.to_lowercase(), item.id);
    let mut total = 0;
    for t in terms {
        total += if let Some(pos) = hay.find(t.as_str()) {
            let word_start = pos == 0
                || hay[..pos]
                    .chars()
                    .next_back()
                    .is_some_and(|c| !c.is_alphanumeric());
            if label.starts_with(t.as_str()) {
                30
            } else if word_start {
                20
            } else {
                10
            }
        } else if is_subsequence(t, &label) || is_subsequence(t, &item.id) {
            1
        } else {
            return None;
        };
    }
    // The exact name wins over longer ones that start with it
    // ("dracula": Dracula before Dracula+).
    if !terms.is_empty() && terms.join(" ") == label.trim() {
        total += 50;
    }
    Some(total)
}

fn is_subsequence(needle: &str, hay: &str) -> bool {
    let mut it = hay.chars();
    needle.chars().all(|c| it.any(|h| h == c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_names_come_first() {
        let mut p = Palette::new(vec![item("a", "Dracula+", ""), item("b", "Dracula", "")]);
        p.set_query("dracula");
        assert_eq!(p.chosen().map(|i| i.id.as_str()), Some("b"));
    }

    fn item(id: &str, label: &str, keywords: &str) -> Item {
        Item {
            id: id.into(),
            label: label.into(),
            keywords: keywords.into(),
            hint: None,
        }
    }

    fn sample() -> Palette {
        Palette::new(vec![
            item("new-tab", "新建标签页", "new tab"),
            item("split-right", "左右分屏", "split right vertical pane"),
            item("split-down", "上下分屏", "split down horizontal pane"),
            item("fold", "折叠/展开上一条命令的输出", "fold collapse output"),
            item("close", "关闭窗格", "close pane"),
        ])
    }

    fn ids(p: &Palette) -> Vec<String> {
        p.visible().0.iter().map(|i| i.id.clone()).collect()
    }

    #[test]
    fn empty_query_lists_everything_in_order() {
        assert_eq!(ids(&sample())[0], "new-tab");
        assert_eq!(ids(&sample()).len(), 5);
    }

    #[test]
    fn matches_chinese_english_and_abbreviations() {
        let mut p = sample();
        p.set_query("分屏");
        assert_eq!(ids(&p), ["split-right", "split-down"]);
        p.set_query("split down");
        assert_eq!(ids(&p), ["split-down"]);
        p.set_query("fold");
        assert_eq!(p.chosen().unwrap().id, "fold");
        p.set_query("spr"); // subsequence of split-right
        assert_eq!(ids(&p), ["split-right"]);
        p.set_query("zzz");
        assert!(p.chosen().is_none());
    }

    #[test]
    fn selection_wraps_and_resets_on_typing() {
        let mut p = sample();
        p.move_by(-1);
        assert_eq!(p.chosen().unwrap().id, "close");
        p.push_str("s");
        assert_eq!(p.visible().1, 0);
        p.backspace();
        assert_eq!(p.query, "");
    }
}
