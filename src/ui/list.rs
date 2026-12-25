//! A list's rows: which are made, how high they are, and where the list is
//! scrolled when that changes.
//!
//! A list has an item for each row. Only the rows that show, and a couple
//! either side, are made, each in a box of its own between two spacers as
//! high as the rows above and below them. A row is as high as the list says
//! (`row_height`), or as it comes out: until it has been made and laid out
//! it is taken to be as high as `estimate`, and what it is measured at is
//! kept by its name, so that it is not measured again when rows come and go
//! above it.
//!
//! A row is known by its item's key, through a name (`RowId`) that
//! `view::list` keeps for the key; but only a row that needs one has one:
//! one made, measured, focused or anchored to (`wants_name`). The others,
//! nearly all of a long list, are only places in it, so that what its
//! items changing costs is a key worked out for each item and looked up
//! among the few named, and nothing kept for each.
//!
//! When rows above those that show change height, or come or go, the list
//! is scrolled by as much, so that what shows does not move: each placing
//! notes which row is at the top and how far into it the list is scrolled
//! (its anchor), and making the rows again puts that row back there. A list
//! told to `stick_to_end` that is at its end stays there as rows above
//! change; one scrolled to within that far of its end goes to its end when
//! its items change, but not as rows are made or measured while it is
//! scrolled, which would pull it back while the user scrolls up.
//!
//! A frame goes back and forth between laying out and making rows (`frame`
//! in `mod.rs`): a placing measures the rows made and says whether the list
//! is to be made again (`place`), and `sync` makes and removes rows, until
//! nothing changes.

use std::ops::Range;

use rustc_hash::FxHashMap;

use taffy::prelude::Dimension;

use crate::reactive::Scope;
use crate::tree::{self, Kind, ListNode, Node, NodeId, Tree};
use crate::view::col;

/// How many rows beyond those that show are made either side.
const OVERSCAN: usize = 2;
/// How far a row's height may be from what was kept and still be the same.
const SAME: f32 = 0.5;

/// A row's name, the same for as long as the list has an item of its key
/// and the row needs a name.
pub(crate) type RowId = u64;

/// What `ListNode::ids` has for a row with no name; names begin at 1.
pub(crate) const UNNAMED: RowId = 0;

/// Where a list was scrolled, to be kept there when rows above change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Anchor {
    /// This far down into this row.
    Row(RowId, f32),
    /// This far down into the row at this place, which has no name (it was
    /// scrolled to and is not made yet): once made, it is a `Row`.
    Place(usize, f32),
    /// At its end (a list that sticks to it).
    End,
}

/// How high a list's rows are, and where each begins.
#[derive(Debug)]
pub(crate) struct Heights {
    /// Each row this high; or, when `None`, as measured, and `estimate`
    /// until then.
    pub fixed: Option<f32>,
    pub estimate: f32,
    measured: FxHashMap<RowId, f32>,
    /// Where each row begins, and last where they all end; worked out again
    /// by `refresh` when `stale`.
    tops: Vec<f32>,
    stale: bool,
}

impl Default for Heights {
    fn default() -> Self {
        Self {
            fixed: None,
            estimate: 40.0,
            measured: FxHashMap::default(),
            tops: vec![0.0],
            stale: true,
        }
    }
}

impl Heights {
    /// Its rows changed, or how high they are taken to be.
    pub fn changed(&mut self) {
        self.stale = true;
    }

    /// Forgets what rows no longer there measured.
    pub fn keep(&mut self, alive: impl Fn(RowId) -> bool) {
        self.measured.retain(|&id, _| alive(id));
    }

    /// Whether what the row `id` came out at is kept.
    fn is_measured(&self, id: RowId) -> bool {
        self.measured.contains_key(&id)
    }

    fn height(&self, id: RowId) -> f32 {
        match self.fixed {
            Some(h) => h,
            None if id == UNNAMED => self.estimate,
            None => self.measured.get(&id).copied().unwrap_or(self.estimate),
        }
    }

    /// Works out where the rows begin, if that may have changed.
    fn refresh(&mut self, ids: &[RowId]) {
        if self.fixed.is_some() || (!self.stale && self.tops.len() == ids.len() + 1) {
            return;
        }
        self.tops.clear();
        self.tops.reserve(ids.len() + 1);
        let mut y = 0.0;
        for &id in ids {
            self.tops.push(y);
            y += self.height(id);
        }
        self.tops.push(y);
        self.stale = false;
    }

    /// Where row `i` begins (`i` may be the count, where they all end).
    fn top(&self, i: usize) -> f32 {
        match self.fixed {
            Some(h) => i as f32 * h,
            None => self.tops[i.min(self.tops.len() - 1)],
        }
    }

    /// The row `y` is in, of `n` (the last if past them all).
    fn index_at(&self, y: f32, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        let i = match self.fixed {
            Some(h) => (y.max(0.0) / h).floor() as usize,
            None => self.tops[..n]
                .partition_point(|&t| t <= y)
                .saturating_sub(1),
        };
        i.min(n - 1)
    }

    /// How many of `n` rows begin above `y`.
    fn count_above(&self, y: f32, n: usize) -> usize {
        match self.fixed {
            Some(h) => ((y / h).ceil().max(0.0) as usize).min(n),
            None => self.tops[..n].partition_point(|&t| t < y),
        }
    }

    /// A made row came out `h` high; says whether that differs from what
    /// was taken.
    fn measure(&mut self, id: RowId, h: f32) -> bool {
        if self.fixed.is_some() || (self.height(id) - h).abs() < SAME {
            return false;
        }
        self.measured.insert(id, h);
        self.stale = true;
        true
    }
}

fn list_mut(t: &mut Tree, id: NodeId) -> Option<&mut ListNode> {
    match &mut t.get_mut(id)?.kind {
        Kind::List(l) => Some(l),
        _ => None,
    }
}

/// Where the top of row `i` of the list is, for `scroll_to_row`.
pub(crate) fn row_top(t: &mut Tree, id: NodeId, i: usize) -> Option<f32> {
    let l = list_mut(t, id)?;
    l.heights.refresh(&l.ids);
    Some(l.heights.top(i.min(l.ids.len())))
}

/// The box of row `i` of a list, if it is made.
pub(crate) fn row_box(l: &ListNode, i: usize) -> Option<NodeId> {
    l.rows.get(l.ids.get(i)?).map(|row| row.1)
}

/// Whether the row named `r` is to keep its name when the items change:
/// it is made, its height was measured, the focus was last in it or the
/// list is anchored to it. Every other row is named again if it is made.
pub(crate) fn wants_name(l: &ListNode, r: RowId) -> bool {
    l.rows.contains_key(&r)
        || l.heights.is_measured(r)
        || l.focus_row == Some(r)
        || l.focus_to == Some(r)
        || matches!(l.anchor, Some(Anchor::Row(a, _)) if a == r)
}

/// The name of row `i` of the list `id`, given one if it has none.
pub(crate) fn name_row(id: NodeId, i: usize) -> Option<RowId> {
    let (r, name) = tree::with(|t| {
        let l = list_mut(t, id)?;
        Some((*l.ids.get(i)?, l.name.clone()))
    })?;
    if r != UNNAMED {
        return Some(r);
    }
    // The program's key says it, so not while the tree is borrowed.
    let r = name(i);
    tree::with(|t| {
        let l = list_mut(t, id)?;
        l.ids[i] = r;
        l.index.insert(r, i);
        Some(r)
    })
}

/// Which of a list's rows is in the box `node`.
pub(crate) fn row_in(l: &ListNode, node: NodeId) -> Option<RowId> {
    l.rows
        .iter()
        .find(|(_, row)| row.1 == node)
        .map(|(&r, _)| r)
}

/// Where the row the focus was last in is among the list's rows, if the
/// list still has it.
pub(crate) fn focus_row(l: &ListNode) -> Option<usize> {
    l.index.get(&l.focus_row?).copied()
}

/// The list was asked to be scrolled somewhere: that is where it is, not
/// where its anchor would put it.
pub(crate) fn asked(n: &mut Node) {
    if let Kind::List(l) = &mut n.kind {
        l.anchor = None;
    }
}

/// The list was asked to go to its end: its anchor is its end, until it
/// has been put there. Says whether it is a list.
pub(crate) fn to_end(n: &mut Node) -> bool {
    let Kind::List(l) = &mut n.kind else {
        return false;
    };
    l.anchor = Some(Anchor::End);
    l.settled = false;
    true
}

/// The list `id` was placed: measures its rows, notes where it is
/// scrolled, and says whether its rows are to be made again.
pub(super) fn place(t: &mut Tree, id: NodeId) -> bool {
    let n = &t.nodes[id];
    let p = n.placed;
    let Kind::List(l) = &n.kind else {
        return false;
    };
    let viewport = p.rect.inset(p.border).h;
    // What the rows made came out at, each in its box.
    let measured: Vec<(RowId, f32)> = l
        .rows
        .iter()
        .filter_map(|(&r, &(_, node))| {
            let tn = t.nodes.get(node)?.link.taffy?;
            Some((r, t.taffy.layout(tn).ok()?.size.height))
        })
        .collect();
    let Some(l) = list_mut(t, id) else {
        return false;
    };
    let mut changed = false;
    for (r, h) in measured {
        changed |= l.heights.measure(r, h);
    }
    l.heights.refresh(&l.ids);
    l.viewport = viewport;
    if changed {
        l.settled = false;
    }
    // Where it is now, while that says where the rows are.
    if l.settled {
        l.anchor = anchor(l, p.scroll, p.max_scroll);
    }
    let wanted = wanted(l, p.scroll);
    let spaced = spaced(l, &wanted);
    let made = wanted.len() == l.rows.len()
        && l.ids[wanted.clone()]
            .iter()
            .all(|r| l.rows.contains_key(r));
    !l.settled || !made || spaced != l.spaced
}

/// Its items changed: a list that sticks to its end and was scrolled to
/// within that far of it goes to its end, so that what came shows. Only
/// then: rows made or measured as it is scrolled leave it where it is.
pub(crate) fn items_changed(n: &mut Node) {
    let p = n.placed;
    let Kind::List(l) = &mut n.kind else {
        return;
    };
    // Near enough its end, but not pulled past it: that springs back by
    // itself.
    let near = p.scroll <= p.max_scroll + 0.5 && p.max_scroll - p.scroll <= l.stick_to_end;
    if l.stick_to_end > 0.0 && near && l.settled {
        l.anchor = Some(Anchor::End);
    }
    l.settled = false;
}

/// Where a list scrolled to `scroll` of `max` is, as a row and how far
/// into it, or at its end (a list that sticks to it and is there).
fn anchor(l: &ListNode, scroll: f32, max: f32) -> Option<Anchor> {
    if l.stick_to_end > 0.0 && (scroll - max).abs() <= SAME {
        return Some(Anchor::End);
    }
    let n = l.ids.len();
    if n == 0 {
        return None;
    }
    let i = l.heights.index_at(scroll, n);
    let into = scroll - l.heights.top(i);
    Some(match l.ids[i] {
        UNNAMED => Anchor::Place(i, into),
        r => Anchor::Row(r, into),
    })
}

/// The rows to make for a list scrolled to `scroll`.
fn wanted(l: &ListNode, scroll: f32) -> Range<usize> {
    let n = l.ids.len();
    if n == 0 {
        return 0..0;
    }
    let first = l.heights.index_at(scroll, n).saturating_sub(OVERSCAN);
    let last = (l.heights.count_above(scroll + l.viewport, n) + OVERSCAN).min(n);
    first..last
}

/// How high the spacers above and below `rows` are.
fn spaced(l: &ListNode, rows: &Range<usize>) -> (f32, f32) {
    let total = l.heights.top(l.ids.len());
    let top = l.heights.top(rows.start);
    (top, total - l.heights.top(rows.end))
}

/// Puts the list back where its anchor says, makes the rows that show and
/// removes those that do not; the rows are laid out in order between
/// spacers as high as the rest.
pub(super) fn sync(id: NodeId) {
    // Where it goes, which rows those are, and which of them have no name.
    let Some((wanted, unnamed, name)) = tree::with(|t| {
        let n = t.get_mut(id)?;
        let pos = n.placed.scroll;
        let Kind::List(l) = &mut n.kind else {
            return None;
        };
        l.heights.refresh(&l.ids);
        let total = l.heights.top(l.ids.len());
        let to = match l.anchor {
            Some(Anchor::End) => (total - l.viewport).max(0.0),
            Some(Anchor::Row(r, into)) => match l.index.get(&r) {
                Some(&i) => l.heights.top(i) + into,
                None => pos,
            },
            Some(Anchor::Place(i, into)) => l.heights.top(i.min(l.ids.len())) + into,
            None => pos,
        };
        l.settled = true;
        let wanted = wanted(l, to);
        let unnamed: Vec<usize> = wanted.clone().filter(|&i| l.ids[i] == UNNAMED).collect();
        let name = l.name.clone();
        if to != pos {
            n.placed.scroll = to;
            if let Some(m) = n.scroller_mut().and_then(|s| s.motion.as_mut()) {
                m.shift(to - pos);
            }
        }
        Some((wanted, unnamed, name))
    }) else {
        return;
    };
    // Naming works out the item's key, which is the program's to say, so
    // not while the tree is borrowed.
    let named: Vec<(usize, RowId)> = unnamed.into_iter().map(|i| (i, name(i))).collect();
    let Some((build, scope, gone)) = tree::with(|t| {
        let l = list_mut(t, id)?;
        for &(i, r) in &named {
            l.ids[i] = r;
            l.index.insert(r, i);
        }
        let keep = &l.ids[wanted.clone()];
        let gone: Vec<(Scope, NodeId)> = l
            .rows
            .extract_if(|r, _| !keep.contains(r))
            .map(|(_, row)| row)
            .collect();
        let found = (l.build.clone(), l.scope);
        for &(_, node) in &gone {
            t.remove(node);
        }
        Some((found.0, found.1, gone))
    }) else {
        return;
    };
    for (scope, _) in gone {
        scope.dispose();
    }
    if scope.is_alive() {
        for item in wanted.clone() {
            let r = tree::with(|t| {
                let l = list_mut(t, id)?;
                let r = l.ids[item];
                (!l.rows.contains_key(&r)).then_some(r)
            });
            let Some(r) = r else {
                continue;
            };
            let row_scope = scope.run(Scope::new);
            let build = build.clone();
            let node = row_scope.run(|| col().child(build(item))).into_id();
            tree::with(|t| {
                if let Some(l) = list_mut(t, id) {
                    l.rows.insert(r, (row_scope, node));
                }
            });
        }
    }
    tree::with(|t| {
        let Some(l) = list_mut(t, id) else {
            return;
        };
        let (above, below, fixed) = (l.above, l.below, l.heights.fixed);
        let spaced = spaced(l, &wanted);
        l.spaced = spaced;
        let mut children = vec![above];
        children.extend(
            l.ids[wanted.clone()]
                .iter()
                .filter_map(|r| l.rows.get(r).map(|&(_, n)| n)),
        );
        children.push(below);
        let rows = children[1..children.len() - 1].to_vec();
        t.set_children(id, children);
        t.set_style(above, |s| s.size.height = Dimension::length(spaced.0));
        t.set_style(below, |s| s.size.height = Dimension::length(spaced.1));
        // The row itself is that high, as it was told; one with no box of
        // its own, its box.
        if let Some(h) = fixed {
            for r in rows {
                let own = t.nodes[r].link.children.first().copied();
                let target = own
                    .filter(|&c| t.nodes[c].link.taffy.is_some())
                    .unwrap_or(r);
                t.set_style(target, |s| s.size.height = Dimension::length(h));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Rig, numbers};
    use crate::geom::Rect;
    use crate::reactive::{flush, signal};
    use crate::tree::{self, Kind};
    use crate::view::{NodeRef, col, kind, list, row, text};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    /// Where the row of the `i`th item of the list is, if it is made.
    fn row_of(list: NodeRef<kind::List>, i: usize) -> Option<Rect> {
        tree::with(|t| {
            let Kind::List(l) = &t.get(list.id()?)?.kind else {
                return None;
            };
            let node = l.rows.get(l.ids.get(i)?)?.1;
            Some(t.get(node)?.placed.rect)
        })
    }

    fn scrolled(list: NodeRef<kind::List>) -> (f32, f32) {
        let p = tree::with(|t| t.get(list.id().unwrap()).unwrap().placed);
        (p.scroll, p.max_scroll)
    }

    /// Rows 10, 20 and 30 high in turn, taken to be 20 until made.
    fn uneven(i: usize) -> f32 {
        10.0 * (i % 3 + 1) as f32
    }

    #[test]
    fn rows_are_as_high_as_they_come_out() {
        let l = NodeRef::new();
        let view = col().child(
            list(numbers(30), |&i| i, |&i| row().h(uneven(i)))
                .estimate(20.0)
                .h(100.0)
                .node_ref(l),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        // 10 + 20 + 30 + 10 + 20 + 30 + ...: each where those above end.
        assert_eq!(row_of(l, 3).unwrap().y, 60.0);
        assert_eq!(row_of(l, 4).unwrap().y, 70.0);
        // At the end, all of them are measured. The last few came out
        // higher than taken, and the row at the top stayed where it was,
        // so it is no longer at the end, until asked again.
        l.scroll_to(1e9);
        r.frame();
        assert_eq!(scrolled(l), (490.0, 500.0));
        l.scroll_to(1e9);
        r.frame();
        let (at, max) = scrolled(l);
        assert_eq!((at, max), (600.0 - 100.0, 600.0 - 100.0));
        assert_eq!(
            row_of(l, 29).unwrap().y + 30.0,
            100.0,
            "the last ends at the bottom"
        );
    }

    #[test]
    fn a_row_scrolled_to_stays_as_those_above_it_are_measured() {
        let l = NodeRef::new();
        let view = col().child(
            list(numbers(1000), |&i| i, |&i| row().h(uneven(i)))
                .estimate(15.0)
                .h(100.0)
                .node_ref(l),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        l.scroll_to_row(500);
        r.frame();
        // The two above it were made and came out other than 15, but it is
        // still at the top.
        assert_eq!(row_of(l, 500).unwrap().y, 0.0);
        assert!(row_of(l, 498).is_some());
        r.frame();
        assert_eq!(row_of(l, 500).unwrap().y, 0.0);
    }

    #[test]
    fn rows_that_come_above_move_nothing_that_shows() {
        let items = numbers(100);
        let made = Rc::new(Cell::new(0));
        let m = made.clone();
        let l = NodeRef::new();
        let view = col().child(
            list(
                items,
                |&i| i,
                move |&i| {
                    m.set(m.get() + 1);
                    row().h(uneven(i))
                },
            )
            .estimate(25.0)
            .h(100.0)
            .node_ref(l),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        l.scroll_to_row(40);
        r.frame();
        assert_eq!(row_of(l, 40).unwrap().y, 0.0);
        let before = made.get();
        // Ten come before them all: what showed is where it was, the rows
        // made are kept, and only those about it that were not are made.
        items.update(|v| v.splice(0..0, 1000..1010).for_each(drop));
        flush();
        r.frame();
        assert_eq!(row_of(l, 50).unwrap().y, 0.0, "item 40 is the 50th now");
        assert_eq!(made.get(), before, "no row was made again");
        // And some go from above.
        items.update(|v| v.drain(0..30).for_each(drop));
        flush();
        r.frame();
        assert_eq!(row_of(l, 20).unwrap().y, 0.0);
    }

    #[test]
    fn a_list_that_sticks_to_its_end_stays_there() {
        let items = numbers(5);
        let l = NodeRef::new();
        let view = col().child(
            list(items, |&i| i, |_| row().h(30.0))
                .estimate(30.0)
                .stick_to_end(20.0)
                .h(100.0)
                .node_ref(l),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        let push = |r: &mut Rig| {
            items.update(|v| v.push(v.len()));
            flush();
            r.frame();
            scrolled(l)
        };
        assert_eq!(scrolled(l), (50.0, 50.0), "it begins at its end");
        assert_eq!(push(&mut r), (80.0, 80.0));
        // Scrolled up a little, within 20 of the end: still at the end.
        l.scroll_to(65.0);
        r.frame();
        assert_eq!(push(&mut r), (110.0, 110.0));
        // Further up, it stays where it is.
        l.scroll_to(50.0);
        r.frame();
        assert_eq!(push(&mut r), (50.0, 140.0));
        // Asked to go to its end, it is there, and stays there.
        l.scroll_to_end();
        r.frame();
        assert_eq!(scrolled(l), (140.0, 140.0));
        assert_eq!(push(&mut r), (170.0, 170.0));
    }

    #[test]
    fn a_list_scrolled_up_from_its_end_is_not_pulled_back() {
        // Rows come out higher than taken, so that each one made as the
        // list is scrolled up makes it longer.
        let l = NodeRef::new();
        let view = col().child(
            list(numbers(30), |&i| i, |_| row().h(30.0))
                .estimate(20.0)
                .stick_to_end(80.0)
                .h(100.0)
                .node_ref(l),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        let (at, max) = scrolled(l);
        assert_eq!(at, max, "it begins at its end");
        let mut from_end = 0.0;
        for _ in 0..12 {
            r.ui.pointer_move(50.0, 50.0, &mut r.ts);
            r.wheel(0.0, -10.0);
            let (at, max) = scrolled(l);
            assert!(
                max - at > from_end,
                "{at} of {max}: it went back towards its end"
            );
            from_end = max - at;
        }
    }

    #[test]
    fn a_list_that_does_not_stick_goes_to_its_end_when_asked() {
        let items = numbers(5);
        let l = NodeRef::new();
        let view = col().child(
            // Taken to be 10 until made: its end is further than it seems.
            list(items, |&i| i, |_| row().h(30.0))
                .estimate(10.0)
                .stick_to_end(0.0)
                .h(100.0)
                .node_ref(l),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        assert_eq!(scrolled(l), (0.0, 50.0), "it begins at its start");
        items.update(|v| v.extend(5..20));
        flush();
        r.frame();
        assert_eq!(scrolled(l).0, 0.0, "and stays there");
        // At its end, though the rows there came out higher than taken
        // (those between, never made, are still taken to be 10).
        l.scroll_to_end();
        r.frame();
        let (at, max) = scrolled(l);
        assert!(at == max && max > 200.0, "{at} of {max}");
        items.update(|v| v.push(20));
        flush();
        r.frame();
        assert_eq!(scrolled(l).0, at, "it does not follow what comes");
    }

    #[test]
    fn two_items_with_one_key_are_two_rows() {
        let items = signal(vec![1, 2, 2, 3]);
        let l = NodeRef::new();
        let view = col().child(list(items, |&i| i, |_| row().h(10.0)).h(100.0).node_ref(l));
        let mut r = Rig::new(view, (100.0, 100.0));
        r.frame();
        let rows = |r: &mut Rig| {
            r.frame();
            tree::with(|t| match &t.get(l.id().unwrap()).unwrap().kind {
                Kind::List(l) => (l.ids.len(), l.rows.len()),
                _ => (0, 0),
            })
        };
        assert_eq!(rows(&mut r), (4, 4), "each made, the second with a name of its own");
        items.set(vec![2, 1, 2, 3]);
        flush();
        assert_eq!(rows(&mut r), (4, 4));
    }

    #[test]
    fn items_changing_cost_a_key_for_each_until_the_rows_made_are_found() {
        let items = signal((0..100_000).collect::<Vec<usize>>());
        let keys = Rc::new(Cell::new(0));
        let k = keys.clone();
        let made = Rc::new(Cell::new(0));
        let m = made.clone();
        let l = NodeRef::new();
        let view = col().child(
            list(
                items,
                move |&i| {
                    k.set(k.get() + 1);
                    i
                },
                move |_| {
                    m.set(m.get() + 1);
                    row()
                },
            )
            .row_height(10.0)
            .h(100.0)
            .node_ref(l),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        let shown = made.get();
        assert!(shown < 20, "{shown} rows made");
        assert!(keys.get() <= shown, "only the rows made were named");
        // One more at the end: the rows made are the first, found at once.
        keys.set(0);
        items.update(|v| v.push(100_000));
        flush();
        r.frame();
        assert!(keys.get() <= shown, "{} keys worked out", keys.get());
        assert_eq!(made.get(), shown, "no row made again");
        // Turned round, all are looked at once, and the rows that show now
        // are made; those that showed are gone.
        keys.set(0);
        items.update(|v| v.reverse());
        flush();
        r.frame();
        assert!(keys.get() <= 100_001, "{} keys worked out", keys.get());
        // What showed is kept where it shows: at the end now.
        assert_eq!(scrolled(l), (1_000_010.0 - 100.0, 1_000_010.0 - 100.0));
        let (names, rows) = tree::with(|t| match &t.get(l.id().unwrap()).unwrap().kind {
            Kind::List(l) => (l.index.len(), l.rows.len()),
            _ => (0, 0),
        });
        assert!(names <= rows + 1, "{names} names for {rows} rows made");
    }

    #[test]
    fn a_row_whose_item_is_gone_does_not_run() {
        let items = signal(vec![1, 2, 3]);
        let names = signal(vec![(1, "a"), (2, "b"), (3, "c")]);
        let seen: Rc<RefCell<Vec<(i32, bool)>>> = Rc::default();
        let s = seen.clone();
        let view = col().child(
            list(
                items,
                |&i| i,
                move |&k| {
                    let seen = s.clone();
                    text(move || {
                        let name = names.with(|n| n.iter().find(|(i, _)| *i == k).map(|(_, n)| *n));
                        seen.borrow_mut().push((k, name.is_some()));
                        name.unwrap_or("?").to_string()
                    })
                },
            )
            .row_height(10.0)
            .h(100.0),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        seen.borrow_mut().clear();
        // Rows are taken away by the list when its items change, not when
        // it is next laid out, so the one whose name is gone never runs.
        names.update(|n| n.retain(|(i, _)| *i != 2));
        items.set(vec![1, 3]);
        flush();
        assert_eq!(*seen.borrow(), [(1, true), (3, true)]);
        r.frame();
    }
}
