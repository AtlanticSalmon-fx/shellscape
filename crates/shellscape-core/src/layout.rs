//! Tabs and split panes, as pure data.
//!
//! A [`Workspace`] is a list of tabs; each tab is a binary tree of splits
//! whose leaves are sessions. It knows nothing about windows or pixels
//! beyond the rectangles it hands out, so it can be tested on its own and
//! reused by any frontend.

use crate::SessionId;

/// A rectangle in whatever unit the frontend lays out in (pixels).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}

/// How a pane is split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitDir {
    /// Side by side; the new pane goes to the right.
    Right,
    /// Stacked; the new pane goes below.
    Down,
}

/// Direction for moving focus between panes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Leaf(SessionId),
    Split {
        dir: SplitDir,
        /// Share of the first child, 0..1.
        ratio: f32,
        first: Box<Node>,
        second: Box<Node>,
    },
}

impl Node {
    fn contains(&self, id: SessionId) -> bool {
        match self {
            Node::Leaf(l) => *l == id,
            Node::Split { first, second, .. } => first.contains(id) || second.contains(id),
        }
    }

    fn leaves(&self, out: &mut Vec<SessionId>) {
        match self {
            Node::Leaf(l) => out.push(*l),
            Node::Split { first, second, .. } => {
                first.leaves(out);
                second.leaves(out);
            }
        }
    }

    fn layout(&self, area: Rect, gap: f32, out: &mut Vec<(SessionId, Rect)>) {
        match self {
            Node::Leaf(id) => out.push((*id, area)),
            Node::Split {
                dir,
                ratio,
                first,
                second,
            } => {
                let (a, b) = match dir {
                    SplitDir::Right => {
                        let w1 = ((area.w - gap) * ratio).round();
                        (
                            Rect::new(area.x, area.y, w1, area.h),
                            Rect::new(area.x + w1 + gap, area.y, area.w - w1 - gap, area.h),
                        )
                    }
                    SplitDir::Down => {
                        let h1 = ((area.h - gap) * ratio).round();
                        (
                            Rect::new(area.x, area.y, area.w, h1),
                            Rect::new(area.x, area.y + h1 + gap, area.w, area.h - h1 - gap),
                        )
                    }
                };
                first.layout(a, gap, out);
                second.layout(b, gap, out);
            }
        }
    }

    /// Replace leaf `id` with a split of it and `new`.
    fn split(&mut self, id: SessionId, new: SessionId, dir: SplitDir) -> bool {
        match self {
            Node::Leaf(l) if *l == id => {
                *self = Node::Split {
                    dir,
                    ratio: 0.5,
                    first: Box::new(Node::Leaf(id)),
                    second: Box::new(Node::Leaf(new)),
                };
                true
            }
            Node::Leaf(_) => false,
            Node::Split { first, second, .. } => {
                first.split(id, new, dir) || second.split(id, new, dir)
            }
        }
    }

    fn first_leaf(&self) -> SessionId {
        match self {
            Node::Leaf(l) => *l,
            Node::Split { first, .. } => first.first_leaf(),
        }
    }

    fn last_leaf(&self) -> SessionId {
        match self {
            Node::Leaf(l) => *l,
            Node::Split { second, .. } => second.last_leaf(),
        }
    }

    /// Remove leaf `id`; its sibling takes the parent's place. Returns the
    /// remaining tree (`None` when the node itself was that leaf) and the
    /// pane that moved into the freed space, which should get focus.
    fn remove(self, id: SessionId) -> (Option<Node>, Option<SessionId>) {
        match self {
            Node::Leaf(l) if l == id => (None, None),
            Node::Leaf(_) => (Some(self), None),
            Node::Split {
                dir,
                ratio,
                first,
                second,
            } => {
                let (a, heir_a) = first.remove(id);
                let (b, heir_b) = second.remove(id);
                match (a, b) {
                    (Some(a), Some(b)) => (
                        Some(Node::Split {
                            dir,
                            ratio,
                            first: Box::new(a),
                            second: Box::new(b),
                        }),
                        heir_a.or(heir_b),
                    ),
                    // The first child went: the second grows towards it.
                    (None, Some(b)) => {
                        let heir = b.first_leaf();
                        (Some(b), Some(heir))
                    }
                    (Some(a), None) => {
                        let heir = a.last_leaf();
                        (Some(a), Some(heir))
                    }
                    (None, None) => (None, None),
                }
            }
        }
    }
}

/// A tab's split tree as plain data, for saving and restoring layouts.
/// `T` is whatever stands for a pane (a session id, or what's needed to
/// start one again).
#[derive(Debug, Clone, PartialEq)]
pub enum Shape<T> {
    Pane(T),
    Split {
        dir: SplitDir,
        /// Share of the first child, 0..1.
        ratio: f32,
        first: Box<Shape<T>>,
        second: Box<Shape<T>>,
    },
}

impl<T> Shape<T> {
    /// Same tree, each pane replaced by `f(pane)` (in order, left to right).
    pub fn map<U>(&self, f: &mut impl FnMut(&T) -> U) -> Shape<U> {
        match self {
            Shape::Pane(t) => Shape::Pane(f(t)),
            Shape::Split {
                dir,
                ratio,
                first,
                second,
            } => {
                let first = Box::new(first.map(f));
                let second = Box::new(second.map(f));
                Shape::Split {
                    dir: *dir,
                    ratio: *ratio,
                    first,
                    second,
                }
            }
        }
    }

    /// The panes, left to right.
    pub fn panes(&self) -> Vec<&T> {
        match self {
            Shape::Pane(t) => vec![t],
            Shape::Split { first, second, .. } => {
                let mut v = first.panes();
                v.extend(second.panes());
                v
            }
        }
    }
}

impl Node {
    fn shape(&self) -> Shape<SessionId> {
        match self {
            Node::Leaf(id) => Shape::Pane(*id),
            Node::Split {
                dir,
                ratio,
                first,
                second,
            } => Shape::Split {
                dir: *dir,
                ratio: *ratio,
                first: Box::new(first.shape()),
                second: Box::new(second.shape()),
            },
        }
    }

    fn from_shape(shape: &Shape<SessionId>) -> Node {
        match shape {
            Shape::Pane(id) => Node::Leaf(*id),
            Shape::Split {
                dir,
                ratio,
                first,
                second,
            } => Node::Split {
                dir: *dir,
                ratio: ratio.clamp(0.05, 0.95),
                first: Box::new(Node::from_shape(first)),
                second: Box::new(Node::from_shape(second)),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tab {
    root: Node,
    focus: SessionId,
}

impl Tab {
    fn new(id: SessionId) -> Self {
        Self {
            root: Node::Leaf(id),
            focus: id,
        }
    }

    pub fn focused(&self) -> SessionId {
        self.focus
    }

    pub fn sessions(&self) -> Vec<SessionId> {
        let mut v = Vec::new();
        self.root.leaves(&mut v);
        v
    }

    /// The split tree, for saving.
    pub fn shape(&self) -> Shape<SessionId> {
        self.root.shape()
    }
}

/// What closing a pane did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    /// The pane wasn't in the workspace.
    NotFound,
    /// A pane went away; its tab is still there.
    Pane,
    /// It was the last pane of its tab, so the tab went too.
    Tab,
    /// It was the very last pane: nothing is left.
    Everything,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Workspace {
    tabs: Vec<Tab>,
    active: usize,
}

impl Workspace {
    /// Rebuild from saved tabs: each a split tree of started sessions and
    /// the one to focus (falls back to its first pane). `None` if there
    /// are no tabs.
    pub fn from_shapes(
        tabs: Vec<(Shape<SessionId>, Option<SessionId>)>,
        active: usize,
    ) -> Option<Self> {
        let tabs: Vec<Tab> = tabs
            .into_iter()
            .map(|(shape, focus)| {
                let root = Node::from_shape(&shape);
                let focus = focus
                    .filter(|f| root.contains(*f))
                    .unwrap_or_else(|| root.first_leaf());
                Tab { root, focus }
            })
            .collect();
        if tabs.is_empty() {
            return None;
        }
        let active = active.min(tabs.len() - 1);
        Some(Self { tabs, active })
    }

    pub fn new(first: SessionId) -> Self {
        Self {
            tabs: vec![Tab::new(first)],
            active: 0,
        }
    }

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn active_tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    /// The session that gets keyboard input.
    pub fn focused(&self) -> SessionId {
        self.active_tab().focus
    }

    /// Every session in every tab.
    pub fn sessions(&self) -> Vec<SessionId> {
        self.tabs.iter().flat_map(Tab::sessions).collect()
    }

    /// Open a new tab after the active one and switch to it.
    pub fn add_tab(&mut self, id: SessionId) {
        self.active += 1;
        self.tabs.insert(self.active, Tab::new(id));
    }

    /// Split the focused pane; the new pane gets focus.
    pub fn split(&mut self, new: SessionId, dir: SplitDir) {
        let tab = &mut self.tabs[self.active];
        if tab.root.split(tab.focus, new, dir) {
            tab.focus = new;
        }
    }

    pub fn select_tab(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.active = index;
        }
    }

    /// Next (`delta` = 1) or previous (-1) tab, wrapping around.
    pub fn cycle_tab(&mut self, delta: isize) {
        let n = self.tabs.len() as isize;
        self.active = (self.active as isize + delta).rem_euclid(n) as usize;
    }

    /// Focus `id` (and switch to its tab).
    pub fn focus(&mut self, id: SessionId) {
        if let Some(i) = self.tabs.iter().position(|t| t.root.contains(id)) {
            self.active = i;
            self.tabs[i].focus = id;
        }
    }

    pub fn close(&mut self, id: SessionId) -> Closed {
        let Some(i) = self.tabs.iter().position(|t| t.root.contains(id)) else {
            return Closed::NotFound;
        };
        let tab = &mut self.tabs[i];
        let old = std::mem::replace(&mut tab.root, Node::Leaf(id));
        match old.remove(id) {
            (Some(root), heir) => {
                tab.root = root;
                if tab.focus == id {
                    tab.focus = heir.unwrap_or_else(|| tab.root.first_leaf());
                }
                Closed::Pane
            }
            (None, _) if self.tabs.len() == 1 => Closed::Everything,
            (None, _) => {
                self.tabs.remove(i);
                if self.active > i || self.active == self.tabs.len() {
                    self.active = self.active.saturating_sub(1);
                }
                Closed::Tab
            }
        }
    }

    /// Rectangles of the active tab's panes inside `area`, with `gap`
    /// between neighbours.
    pub fn layout(&self, area: Rect, gap: f32) -> Vec<(SessionId, Rect)> {
        self.layout_tab(self.active, area, gap)
    }

    /// Like [`Self::layout`], for any tab (background tabs keep their
    /// terminals sized to the window too).
    pub fn layout_tab(&self, index: usize, area: Rect, gap: f32) -> Vec<(SessionId, Rect)> {
        let mut out = Vec::new();
        if let Some(tab) = self.tabs.get(index) {
            tab.root.layout(area, gap, &mut out);
        }
        out
    }

    /// The pane under a point.
    pub fn pane_at(&self, area: Rect, gap: f32, x: f32, y: f32) -> Option<SessionId> {
        self.layout(area, gap)
            .into_iter()
            .find(|(_, r)| r.contains(x, y))
            .map(|(id, _)| id)
    }

    /// Move focus to the nearest pane in `dir`. Returns whether it moved.
    pub fn focus_dir(&mut self, area: Rect, gap: f32, dir: Direction) -> bool {
        let panes = self.layout(area, gap);
        let focus = self.focused();
        let Some(&(_, from)) = panes.iter().find(|(id, _)| *id == focus) else {
            return false;
        };
        let (cx, cy) = from.center();
        let eps = gap + 1.0;
        let best = panes
            .iter()
            .filter(|(id, _)| *id != focus)
            .filter(|(_, r)| match dir {
                // Beyond the edge, and overlapping on the other axis.
                Direction::Left => r.x + r.w <= from.x + eps && overlaps_y(r, &from),
                Direction::Right => r.x + eps >= from.x + from.w && overlaps_y(r, &from),
                Direction::Up => r.y + r.h <= from.y + eps && overlaps_x(r, &from),
                Direction::Down => r.y + eps >= from.y + from.h && overlaps_x(r, &from),
            })
            .min_by(|(_, a), (_, b)| {
                let d = |r: &Rect| {
                    let (x, y) = r.center();
                    (x - cx).abs() + (y - cy).abs()
                };
                d(a).total_cmp(&d(b))
            })
            .map(|(id, _)| *id);
        match best {
            Some(id) => {
                self.tabs[self.active].focus = id;
                true
            }
            None => false,
        }
    }
}

fn overlaps_x(a: &Rect, b: &Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w
}

fn overlaps_y(a: &Rect, b: &Rect) -> bool {
    a.y < b.y + b.h && b.y < a.y + a.h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_round_trip() {
        let mut w = Workspace::new(SessionId(1));
        w.split(SessionId(2), SplitDir::Right);
        w.split(SessionId(3), SplitDir::Down);
        w.add_tab(SessionId(4));
        let shapes: Vec<_> = w
            .tabs()
            .iter()
            .map(|t| (t.shape(), Some(t.focused())))
            .collect();
        let back = Workspace::from_shapes(shapes, w.active_index()).unwrap();
        assert_eq!(back, w);
        let ids: Vec<_> = w.tabs()[0].shape().panes().into_iter().copied().collect();
        assert_eq!(ids, vec![SessionId(1), SessionId(2), SessionId(3)]);
        // Renumbered, as when restoring with new sessions.
        let renum = w.tabs()[0].shape().map(&mut |id| SessionId(id.0 + 10));
        let again = Workspace::from_shapes(vec![(renum, None)], 5).unwrap();
        assert_eq!(again.focused(), SessionId(11));
        assert_eq!(again.sessions().len(), 3);
        assert!(Workspace::from_shapes(Vec::new(), 0).is_none());
    }

    const S: fn(u64) -> SessionId = SessionId;
    const AREA: Rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 101.0,
        h: 51.0,
    };

    #[test]
    fn splits_lay_out_without_overlap() {
        let mut w = Workspace::new(S(1));
        w.split(S(2), SplitDir::Right);
        assert_eq!(w.focused(), S(2));
        w.split(S(3), SplitDir::Down);
        let l = w.layout(AREA, 1.0);
        assert_eq!(
            l,
            vec![
                (S(1), Rect::new(0.0, 0.0, 50.0, 51.0)),
                (S(2), Rect::new(51.0, 0.0, 50.0, 25.0)),
                (S(3), Rect::new(51.0, 26.0, 50.0, 25.0)),
            ]
        );
        assert_eq!(w.pane_at(AREA, 1.0, 10.0, 40.0), Some(S(1)));
        assert_eq!(w.pane_at(AREA, 1.0, 50.5, 40.0), None, "the gap");
    }

    #[test]
    fn focus_moves_by_direction() {
        let mut w = Workspace::new(S(1));
        w.split(S(2), SplitDir::Right);
        w.split(S(3), SplitDir::Down);
        assert!(w.focus_dir(AREA, 1.0, Direction::Up));
        assert_eq!(w.focused(), S(2));
        assert!(w.focus_dir(AREA, 1.0, Direction::Left));
        assert_eq!(w.focused(), S(1));
        assert!(!w.focus_dir(AREA, 1.0, Direction::Left), "nothing there");
        assert!(w.focus_dir(AREA, 1.0, Direction::Right));
        assert_eq!(w.focused(), S(2), "nearest of the two on the right");
    }

    #[test]
    fn closing_collapses_splits_then_tabs() {
        let mut w = Workspace::new(S(1));
        w.split(S(2), SplitDir::Right);
        w.add_tab(S(3));
        w.add_tab(S(4));
        assert_eq!(w.active_index(), 2);
        assert_eq!(w.sessions(), vec![S(1), S(2), S(3), S(4)]);

        assert_eq!(w.close(S(2)), Closed::Pane);
        assert_eq!(w.tabs()[0].sessions(), vec![S(1)]);
        assert_eq!(w.tabs()[0].focused(), S(1));

        assert_eq!(w.close(S(4)), Closed::Tab);
        assert_eq!(w.focused(), S(3), "falls back to the previous tab");
        w.select_tab(0);
        assert_eq!(w.close(S(3)), Closed::Tab);
        assert_eq!(w.focused(), S(1), "active tab stays put");
        assert_eq!(w.close(S(9)), Closed::NotFound);
        assert_eq!(w.close(S(1)), Closed::Everything);
    }

    #[test]
    fn focus_goes_to_the_pane_that_takes_the_space() {
        // 1 | (2 / 3); close 2 -> 3 grows up and gets focus.
        let mut w = Workspace::new(S(1));
        w.split(S(2), SplitDir::Right);
        w.split(S(3), SplitDir::Down);
        w.focus(S(2));
        w.close(S(2));
        assert_eq!(w.focused(), S(3));
        // (1 | 3); close 3 -> 1.
        w.close(S(3));
        assert_eq!(w.focused(), S(1));
    }

    #[test]
    fn tabs_cycle_and_focus_switches_tab() {
        let mut w = Workspace::new(S(1));
        w.add_tab(S(2));
        w.add_tab(S(3));
        w.cycle_tab(1);
        assert_eq!(w.focused(), S(1));
        w.cycle_tab(-1);
        assert_eq!(w.focused(), S(3));
        w.focus(S(2));
        assert_eq!(w.active_index(), 1);
    }
}
