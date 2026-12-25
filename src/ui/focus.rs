//! The keyboard's focus in one surface: moving it and telling who it came
//! to and left, where Tab and the arrows take it (`crate::focus` says what
//! the tree allows), what a program asks of it, and the traps it is in.

use xkbcommon::xkb::{Keysym, keysyms};

use crate::focus::{Ask, Focus, Go, Step};
use crate::input::Mods;
use crate::tree::{self, NodeId, ScrollTo, Tree};

use super::{Ui, list};

/// Where a surface's keyboard focus is, and what it keeps to know where
/// it goes next.
#[derive(Default)]
pub(super) struct State {
    /// The node that has it.
    pub node: Option<NodeId>,
    /// The nodes above it that could take it, nearest first: where it goes
    /// if it is taken away (a list's row that scrolls out of sight leaves
    /// it with the list).
    pub above: Vec<NodeId>,
    /// Where it is among what Tab stops at (`Tree::place_of`), and once it
    /// is lost, where it was.
    pub place: Vec<(NodeId, usize)>,
    /// Whether what has it, or had it, is written into.
    pub typed: bool,
    /// What had it and was disabled, which has it again when it is
    /// enabled, unless something else has had it.
    pub waits: Option<NodeId>,
    /// The traps it came into that are still there, outermost first, each
    /// with where it was before: where it goes back to when the trap is
    /// gone.
    pub traps: Vec<(NodeId, Option<NodeId>)>,
    /// A list and the row of it it was sent into, which is not made yet:
    /// it goes into it when it is, unless it has gone somewhere else by
    /// then.
    pub row_wanted: Option<(NodeId, list::RowId)>,
    /// The nodes told it is in them.
    pub told: Vec<NodeId>,
    /// It was moved by the keyboard, so it shows (inputs always show it).
    pub visible: bool,
}

impl State {
    /// Lets go of the focus once what has it is gone or disabled, and of
    /// the traps that are gone, and says where the focus goes for that:
    /// `None` to leave it as it is, else what has it next, if anything.
    /// `here` says whether a node is neither gone nor disabled.
    pub fn forget(&mut self, here: impl Fn(NodeId) -> bool) -> Option<Option<NodeId>> {
        let had_focus = self.node.is_some();
        if self.node.is_some_and(|id| !here(id)) {
            self.node = None;
        }
        // A trap that is gone gives the focus back to where it was before
        // it came in (the outermost of those gone says where), unless it
        // has gone on to something else since.
        let mut back = None;
        self.traps.retain(|&(trap, from)| {
            let stays = here(trap);
            if !stays && back.is_none() {
                back = Some(from.filter(|&id| here(id)));
            }
            stays
        });
        let above = self.above.iter().copied().find(|&id| here(id));
        match back {
            Some(from) => Some(from.or(above.filter(|_| had_focus))),
            None => had_focus.then_some(above),
        }
    }
}

impl Ui {
    /// Moves the keyboard focus, ending what was being composed in what it leaves.
    pub(super) fn set_focus(&mut self, to: Option<NodeId>) {
        if self.ime.composing.is_some_and(|c| Some(c.element) != to) {
            self.end_composition();
        }
        self.focus.row_wanted = None;
        let from = std::mem::replace(&mut self.focus.node, to);
        self.focus.above = tree::with(|t| {
            let above = Self::path(t, to);
            if let Some(to) = to.filter(|_| !above.is_empty()) {
                t.remember_focus(to);
                // The traps it came into, outermost first, are where the
                // focus goes back from to where it was.
                for &trap in above.iter().rev().filter(|&&i| t.nodes[i].traps()) {
                    if !self.focus.traps.iter().any(|&(known, _)| known == trap) {
                        self.focus.traps.push((trap, from));
                    }
                }
            }
            Self::chain(t, to)
                .into_iter()
                .skip(1)
                .filter(|&i| {
                    // A list that is a group has the focus for a row of it
                    // that is scrolled away.
                    let n = &t.nodes[i];
                    n.focus() != Focus::Never || (n.list().is_some() && n.group().is_some())
                })
                .collect()
        });
        self.focus.waits = None;
        self.note_place();
        self.tell_focus();
    }

    /// Notes where the focus is among what Tab stops at, for when what has
    /// it is gone.
    pub(super) fn note_place(&mut self) {
        self.focus.typed = self
            .focus
            .node
            .is_some_and(|f| tree::with(|t| t.get(f).is_some_and(|n| n.written_into())));
        self.focus.place = match self.focus.node {
            Some(f) => tree::with(|t| t.place_of(f, self.tab_scope(t, Some(f)))),
            None => Vec::new(),
        };
    }

    /// What Tab goes round in from `from`: the trap it is in, or else the
    /// topmost trap there is, or else the whole surface.
    pub(super) fn tab_scope(&self, t: &Tree, from: Option<NodeId>) -> NodeId {
        let live = |i: &NodeId| t.get(*i).is_some_and(|n| n.traps()) && !t.disabled(*i);
        Self::path(t, from)
            .into_iter()
            .find(live)
            .or_else(|| self.last.order.iter().rev().copied().find(live))
            .unwrap_or(self.root)
    }

    /// The focus has nothing to be on, as `was`, which had it, is gone or
    /// disabled with nothing above it that takes it. What is gone leaves it
    /// to what is in its place, if the focus shows: one that does not came
    /// with a press, and is not to wake an input that nobody asked for. Nor
    /// does one on what is written into go to anything but another: what
    /// is typed next, its Enter too, would be for a button that nobody
    /// meant. Of what is disabled it is only kept where it was, as it may be enabled
    /// again in a moment (a button, while what it does is under way), and
    /// then has the focus back unless something else has it. Either way
    /// Tab goes on from there.
    pub(super) fn focus_lost(&mut self, was: NodeId) {
        let place = std::mem::take(&mut self.focus.place);
        let typed = self.focus.typed;
        self.set_focus(None);
        let (there, next) = tree::with(|t| {
            let next = t.stop_at(&place);
            let next = next.filter(|&n| !typed || t.nodes[n].written_into());
            (t.get(was).is_some(), next)
        });
        match next.filter(|_| !there && self.focus.visible) {
            Some(next) => self.set_focus(Some(next)),
            None => {
                self.focus.place = place;
                self.focus.waits = there.then_some(was);
            }
        }
    }

    /// Where Tab (or with `back`, Shift+Tab) goes from `from`: the stop
    /// after it of those in its `tab_scope`, from the last to the first
    /// again. From nowhere, what is now where the focus was lost (or the
    /// one before it); from there or from somewhere out of them, if that is
    /// nowhere, the first (or last).
    pub(super) fn tab_from(&self, from: Option<NodeId>, back: bool) -> Option<NodeId> {
        tree::with(|t| {
            let order = t.tab_order(self.tab_scope(t, from), from);
            let find = |id: NodeId| order.iter().position(|&i| i == id);
            let at = from.and_then(find);
            let n = order.len();
            if from.is_none()
                && let Some(lost) = t.stop_at(&self.focus.place).and_then(find)
            {
                return Some(order[if back { (lost + n - 1) % n } else { lost }]);
            }
            let next = match (at, back) {
                _ if n == 0 => return None,
                (None, false) => 0,
                (None, true) => n - 1,
                (Some(a), false) => (a + 1) % n,
                (Some(a), true) => (a + n - 1) % n,
            };
            Some(order[next]).filter(|&to| Some(to) != from)
        })
    }

    /// Does what a program asked of the focus at `id`.
    pub(super) fn asked(&mut self, id: NodeId, ask: Ask) {
        match ask {
            Ask::Take => {
                let may = tree::with(|t| {
                    t.get(id)
                        .is_some_and(|n| n.interact.focus != Some(Focus::Never))
                });
                if may {
                    self.set_focus(Some(id));
                }
            }
            Ask::Drop => {
                if tree::with(|t| Self::path(t, self.focus.node).contains(&id)) {
                    self.set_focus(None);
                }
            }
            Ask::Next | Ask::Prev => {
                if let Some(to) = self.tab_from(Some(id), ask == Ask::Prev) {
                    self.go(Go::To(to));
                }
            }
            Ask::Row(i) => self.go(Go::Row(id, i)),
        }
    }

    /// Takes the focus where a key or a program sends it, scrolled into
    /// view. Into a row of a list that is not made, the list is scrolled
    /// to the row, and the focus goes into it once it is made
    /// (`take_row`); a list come to with Tab stands for the row the focus
    /// was last in there.
    pub(super) fn go(&mut self, to: Go) {
        let to = match to {
            Go::To(id) => tree::with(|t| t.unmade_row(id)).map_or(to, |i| Go::Row(id, i)),
            row => row,
        };
        let (list, i) = match to {
            Go::To(id) => {
                self.set_focus(Some(id));
                tree::with(|t| t.request_scroll(id, ScrollTo::IntoView));
                return;
            }
            Go::Row(list, i) => (list, i),
        };
        // Named, so that it is found again however the items change while
        // the list goes to it.
        self.focus.row_wanted = list::name_row(list, i).map(|r| (list, r));
        tree::with(|t| {
            if let Some(tree::Kind::List(l)) = t.get_mut(list).map(|n| &mut n.kind) {
                l.focus_to = self.focus.row_wanted.map(|(_, r)| r);
            }
        });
        self.take_row();
        // Not made: the list goes to it, which makes it.
        if self.focus.row_wanted.is_some() {
            tree::with(|t| {
                if let Some(y) = list::row_top(t, list, i) {
                    t.request_scroll(list, ScrollTo::Offset(y));
                }
            });
        }
    }

    /// Focuses the first stop in the row of a list the focus was sent
    /// into, if the row is made by now; forgets it if the list no longer
    /// has that row.
    pub(super) fn take_row(&mut self) {
        let Some((list, row)) = self.focus.row_wanted else {
            return;
        };
        let found = tree::with(|t| {
            let l = t.get(list)?.list()?;
            let made = list::row_box(l, *l.index.get(&row)?);
            Some(made.map(|node| t.tab_order(node, None).first().copied()))
        });
        match found {
            // Not made yet: at a frame to come.
            Some(None) => return,
            Some(Some(Some(to))) => {
                self.set_focus(Some(to));
                tree::with(|t| t.request_scroll(to, ScrollTo::IntoView));
            }
            // Nothing in it takes the focus, or it is gone.
            _ => self.focus.row_wanted = None,
        }
        // Gone into, or not to be: the row need not keep its name for it.
        tree::with(|t| {
            if let Some(tree::Kind::List(l)) = t.get_mut(list).map(|n| &mut n.kind)
                && l.focus_to == Some(row)
            {
                l.focus_to = None;
            }
        });
    }

    /// An arrow, Home or End while the focus is in a group: it goes where
    /// the nearest group that takes the key says, and shows.
    #[allow(non_upper_case_globals)]
    pub(super) fn group_key(&mut self, sym: Keysym, mods: Mods) -> bool {
        use keysyms::*;
        if mods.ctrl || mods.alt || mods.logo {
            return false;
        }
        let step = match sym.raw() {
            KEY_Up => Step::Up,
            KEY_Down => Step::Down,
            KEY_Left => Step::Left,
            KEY_Right => Step::Right,
            KEY_Home => Step::First,
            KEY_End => Step::Last,
            _ => return false,
        };
        let Some(from) = self.focus.node else {
            return false;
        };
        let to = tree::with(|t| {
            Self::chain(t, Some(from)).into_iter().find_map(|g| {
                let n = &t.nodes[g];
                let kind = n.group()?.kind;
                match n.list() {
                    Some(_) => t.list_step(g, from, step),
                    None if g == from => None,
                    None => t.group_step(g, from, step, kind).map(Go::To),
                }
            })
        });
        let Some(to) = to else {
            return false;
        };
        self.go(to);
        self.focus.visible = true;
        true
    }

    /// Tells the nodes the focus came into or left that want to know: the
    /// focused one and those above it, as with hovering.
    pub(super) fn tell_focus(&mut self) {
        let now: Vec<NodeId> = tree::with(|t| {
            Self::chain(t, self.focus.node)
                .into_iter()
                .filter(|&n| t.nodes[n].handles(|h| &h.focus))
                .collect()
        });
        if now == self.focus.told {
            return;
        }
        let old = std::mem::replace(&mut self.focus.told, now.clone());
        let calls = old
            .iter()
            .filter(|n| !now.contains(n))
            .map(|&n| (n, false))
            .chain(now.iter().filter(|n| !old.contains(n)).map(|&n| (n, true)));
        for (n, focused) in calls.collect::<Vec<_>>() {
            let handlers = tree::with(|t| t.get(n).map(|n| n.handlers_of(|h| &h.focus)));
            handlers.into_iter().flatten().for_each(|h| h(&focused));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Rig, numbers};
    use super::*;
    use crate::focus::FocusGroup;
    use crate::grid::Track;
    use crate::reactive::{flush, signal};
    use crate::view::{El, NodeRef, col, grid, kind, list, row, show};

    type Ref = NodeRef<kind::Div>;

    /// A box 20 high that Tab stops at, known by `r`.
    fn stop(r: Ref) -> El<kind::Div> {
        row().size(20.0, 20.0).focusable().node_ref(r)
    }

    fn refs<const N: usize>() -> [Ref; N] {
        std::array::from_fn(|_| NodeRef::new())
    }

    fn key(r: &mut Rig, sym: Keysym, shift: bool) -> bool {
        let mods = Mods {
            shift,
            ..Mods::default()
        };
        let resp = r.ui.key(sym, "", true, mods, &mut r.ts);
        flush();
        r.frame();
        resp.redraw
    }

    fn tab(r: &mut Rig) {
        key(r, Keysym::Tab, false);
    }

    fn back(r: &mut Rig) {
        key(r, Keysym::Tab, true);
    }

    /// Which of `refs` has the focus.
    fn at(r: &Rig, refs: &[Ref]) -> Option<usize> {
        refs.iter().position(|x| x.id() == r.ui.focus.node)
    }

    #[test]
    fn tab_passes_what_only_a_press_focuses() {
        let [a, b, c] = refs();
        let view = col()
            .child(stop(a))
            .child(stop(b).focus(Focus::Press))
            .child(stop(c));
        let mut r = Rig::new(view, (100.0, 100.0));
        tab(&mut r);
        tab(&mut r);
        assert_eq!(at(&r, &[a, b, c]), Some(2), "Tab passes it by");
        r.click(10.0, 30.0);
        assert_eq!(at(&r, &[a, b, c]), Some(1), "a press focuses it");
        // And Tab goes on from where it is, not from the start.
        tab(&mut r);
        assert_eq!(at(&r, &[a, b, c]), Some(2));
        back(&mut r);
        assert_eq!(at(&r, &[a, b, c]), Some(0), "and back past it");
    }

    #[test]
    fn what_never_takes_the_focus_leaves_it_where_it_is() {
        let [a, b] = refs();
        let clicks = signal(0);
        let view = col()
            .child(stop(a))
            .child(
                stop(b)
                    .focus(Focus::Never)
                    .on_click(move |_| clicks.update(|n| *n += 1)),
            )
            .child(row().size(20.0, 20.0));
        let mut r = Rig::new(view, (100.0, 100.0));
        tab(&mut r);
        r.click(10.0, 30.0);
        assert_eq!(clicks.get(), 1, "it is still clicked");
        assert_eq!(at(&r, &[a, b]), Some(0), "the focus stays");
        // A program cannot focus it either, and Tab does not stop at it.
        b.focus();
        r.frame();
        tab(&mut r);
        assert_eq!(at(&r, &[a, b]), Some(0));
        // A press on nothing still takes the focus away.
        r.click(10.0, 50.0);
        assert_eq!(r.ui.focus.node, None);
    }

    /// Before, a group of three, after.
    fn grouped(group: FocusGroup) -> ([Ref; 5], Rig) {
        let all @ [before, x, y, z, after] = refs();
        let view = col()
            .child(stop(before))
            .child(
                col()
                    .focus_group(group)
                    .child(stop(x))
                    .child(stop(y))
                    .child(stop(z)),
            )
            .child(stop(after));
        (all, Rig::new(view, (100.0, 200.0)))
    }

    #[test]
    fn a_group_is_one_stop_the_arrows_go_through() {
        let (all, mut r) = grouped(FocusGroup::vertical());
        tab(&mut r);
        tab(&mut r);
        assert_eq!(at(&r, &all), Some(1), "Tab comes to its first");
        assert!(key(&mut r, Keysym::Down, false));
        assert!(key(&mut r, Keysym::Down, false));
        assert_eq!(at(&r, &all), Some(3));
        assert!(!key(&mut r, Keysym::Down, false), "it does not wrap");
        assert!(!key(&mut r, Keysym::Right, false), "nor go sideways");
        assert_eq!(at(&r, &all), Some(3));
        key(&mut r, Keysym::Up, false);
        assert_eq!(at(&r, &all), Some(2));
        // Tab leaves it from wherever in it the focus is.
        tab(&mut r);
        assert_eq!(at(&r, &all), Some(4));
        // And comes back to the one it left.
        back(&mut r);
        assert_eq!(at(&r, &all), Some(2));
        back(&mut r);
        assert_eq!(at(&r, &all), Some(0));
        // Home and End go to its ends.
        tab(&mut r);
        key(&mut r, Keysym::End, false);
        assert_eq!(at(&r, &all), Some(3));
        key(&mut r, Keysym::Home, false);
        assert_eq!(at(&r, &all), Some(1));
        // A press on one of it is remembered as Tab's way in too.
        r.click(10.0, 70.0);
        assert_eq!(at(&r, &all), Some(3));
        tab(&mut r);
        back(&mut r);
        assert_eq!(at(&r, &all), Some(3));
    }

    #[test]
    fn a_group_that_wraps_goes_round() {
        let (all, mut r) = grouped(FocusGroup::either().wrap());
        tab(&mut r);
        tab(&mut r);
        key(&mut r, Keysym::Left, false);
        assert_eq!(at(&r, &all), Some(3), "before the first is the last");
        key(&mut r, Keysym::Down, false);
        assert_eq!(at(&r, &all), Some(1));
    }

    #[test]
    fn tab_comes_to_the_one_a_group_marks() {
        let all @ [x, y, z] = refs();
        let chosen = signal(2usize);
        let view = col().focus_group(FocusGroup::vertical()).children(
            [x, y, z]
                .into_iter()
                .enumerate()
                .map(|(i, r)| stop(r).focus_default(move || chosen.get() == i)),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        tab(&mut r);
        assert_eq!(at(&r, &all), Some(2));
        // The arrows still go from where the focus is.
        key(&mut r, Keysym::Up, false);
        assert_eq!(at(&r, &all), Some(1));
        // The one marked wins over the one last left.
        key(&mut r, Keysym::Escape, false);
        chosen.set(0);
        flush();
        tab(&mut r);
        assert_eq!(at(&r, &all), Some(0));
    }

    #[test]
    fn a_group_in_a_group_is_one_of_its_stops() {
        // Two columns side by side: Left and Right go between them, Up and
        // Down inside each.
        let all @ [a1, a2, b1, b2] = refs();
        let column = |x: Ref, y: Ref| {
            col()
                .focus_group(FocusGroup::vertical())
                .child(stop(x))
                .child(stop(y))
        };
        let view = row()
            .focus_group(FocusGroup::horizontal())
            .child(column(a1, a2))
            .child(column(b1, b2));
        let mut r = Rig::new(view, (100.0, 100.0));
        tab(&mut r);
        key(&mut r, Keysym::Down, false);
        assert_eq!(at(&r, &all), Some(1));
        key(&mut r, Keysym::Right, false);
        assert_eq!(at(&r, &all), Some(2), "the other column's first");
        key(&mut r, Keysym::Down, false);
        key(&mut r, Keysym::Left, false);
        assert_eq!(at(&r, &all), Some(1), "the one left in the first column");
        // All of it is one stop.
        tab(&mut r);
        assert_eq!(at(&r, &all), Some(1));
    }

    #[test]
    fn a_grid_group_goes_by_where_things_are() {
        // Three columns, five cells: 0 1 2 / 3 4.
        let cells: [Ref; 5] = refs();
        let view = grid()
            .columns([Track::px(20.0); 3])
            .focus_group(FocusGroup::grid())
            .children(cells.into_iter().map(stop));
        let mut r = Rig::new(view, (100.0, 100.0));
        tab(&mut r);
        key(&mut r, Keysym::Right, false);
        key(&mut r, Keysym::Down, false);
        assert_eq!(at(&r, &cells), Some(4));
        key(&mut r, Keysym::Left, false);
        assert_eq!(at(&r, &cells), Some(3));
        assert!(!key(&mut r, Keysym::Left, false), "nothing is that way");
        key(&mut r, Keysym::Up, false);
        key(&mut r, Keysym::Right, false);
        key(&mut r, Keysym::Right, false);
        assert_eq!(at(&r, &cells), Some(2));
        // Nothing is right under it: the nearest of the row below.
        key(&mut r, Keysym::Down, false);
        assert_eq!(at(&r, &cells), Some(4));
    }

    #[test]
    fn a_trap_keeps_tab_and_gives_the_focus_back() {
        let all @ [opener, other, x, y] = refs();
        let open = signal(false);
        let view = col().child(stop(opener)).child(stop(other)).child(show(
            move || open.get(),
            move || col().focus_trap().child(stop(x).autofocus()).child(stop(y)),
        ));
        let mut r = Rig::new(view, (100.0, 200.0));
        tab(&mut r);
        open.set(true);
        r.frame();
        assert_eq!(at(&r, &all), Some(2));
        tab(&mut r);
        tab(&mut r);
        assert_eq!(at(&r, &all), Some(2), "Tab goes round in it");
        back(&mut r);
        assert_eq!(at(&r, &all), Some(3));
        // Focus let go of in it comes back into it with Tab.
        key(&mut r, Keysym::Escape, false);
        assert_eq!(r.ui.focus.node, None);
        tab(&mut r);
        assert_eq!(at(&r, &all), Some(2));
        open.set(false);
        r.frame();
        assert_eq!(at(&r, &all), Some(0), "back to where it was");
        tab(&mut r);
        assert_eq!(at(&r, &all), Some(1), "and Tab is the window's again");

        // Gone while the focus is on something else, it leaves it there.
        open.set(true);
        r.frame();
        r.click(10.0, 10.0);
        tab(&mut r);
        assert_eq!(at(&r, &all), Some(2), "Tab goes into the trap from outside");
        r.click(10.0, 30.0);
        open.set(false);
        r.frame();
        assert_eq!(at(&r, &all), Some(1));
    }

    /// A thousand rows 20 high, five showing, between two stops; and
    /// which row last had the focus.
    fn listed(group: FocusGroup) -> (NodeRef<kind::List>, crate::Signal<i32>, Rig) {
        let (list_ref, row_at) = (NodeRef::new(), signal(-1));
        let rows = list(
            numbers(1000),
            |&i| i,
            move |&i| {
                row()
                    .on_click(|_| {})
                    .on_focus(move |on| row_at.set(if on { i as i32 } else { -1 }))
            },
        )
        .row_height(20.0)
        .h(100.0)
        .focus_group(group)
        .node_ref(list_ref);
        let view = col()
            .child(row().size(20.0, 20.0).focusable())
            .child(rows)
            .child(row().size(20.0, 20.0).focusable());
        (list_ref, row_at, Rig::new(view, (100.0, 200.0)))
    }

    /// A key, and the frames a row not made takes to be made and focused.
    fn list_key(r: &mut Rig, sym: Keysym, shift: bool) -> bool {
        let took = key(r, sym, shift);
        r.frame();
        r.frame();
        took
    }

    #[test]
    fn a_list_that_is_a_group_goes_through_all_its_rows() {
        let (list_ref, row_at, mut r) = listed(FocusGroup::vertical());
        tab(&mut r);
        tab(&mut r);
        assert_eq!(row_at.get(), 0);
        for _ in 0..12 {
            assert!(list_key(&mut r, Keysym::Down, false));
        }
        assert_eq!(row_at.get(), 12, "on past those first made");
        let shown = |r: &Rig| {
            let id = r.ui.focus.node.unwrap();
            tree::with(|t| (t.nodes[id].placed.rect.y, t.nodes[id].placed.clip))
        };
        let (y, clip) = shown(&r);
        assert!(y >= clip.y && y + 20.0 <= clip.y + clip.h, "and in view");
        // The ends are the list's, not those of the rows made.
        list_key(&mut r, Keysym::End, false);
        assert_eq!(row_at.get(), 999);
        assert!(!list_key(&mut r, Keysym::Down, false), "it does not wrap");
        list_key(&mut r, Keysym::Home, false);
        assert_eq!(row_at.get(), 0);
        list_key(&mut r, Keysym::Down, false);
        // Scrolled away, the row is gone and the list has the focus for it.
        list_ref.scroll_to(500.0 * 20.0);
        r.frame();
        assert_eq!(r.ui.focus.node, list_ref.id());
        list_key(&mut r, Keysym::Down, false);
        assert_eq!(row_at.get(), 2, "the arrows go on from where it was");
        // Tab leaves the list, and comes back to the row it left, made or not.
        tab(&mut r);
        assert_eq!(row_at.get(), -1);
        list_ref.scroll_to(500.0 * 20.0);
        r.frame();
        list_key(&mut r, Keysym::Tab, true);
        assert_eq!(row_at.get(), 2);
        // A program sends the focus into a row.
        list_ref.focus_row(700);
        r.frame();
        r.frame();
        r.frame();
        assert_eq!(row_at.get(), 700);
    }

    #[test]
    fn a_list_that_wraps_goes_round_all_its_rows() {
        let (_, row_at, mut r) = listed(FocusGroup::vertical().wrap());
        tab(&mut r);
        tab(&mut r);
        list_key(&mut r, Keysym::Up, false);
        assert_eq!(row_at.get(), 999);
        list_key(&mut r, Keysym::Down, false);
        assert_eq!(row_at.get(), 0);
    }

    #[test]
    fn a_program_moves_the_focus_on_and_takes_it_away() {
        let all @ [a, b, c] = refs();
        let outer: Ref = NodeRef::new();
        let view = col()
            .node_ref(outer)
            .child(stop(a))
            .child(stop(b))
            .child(stop(c));
        let mut r = Rig::new(view, (100.0, 100.0));
        a.focus_next();
        r.frame();
        assert_eq!(at(&r, &all), Some(1));
        assert!(!r.ui.focus.visible, "it shows no more than it did");
        b.focus_prev();
        r.frame();
        assert_eq!(at(&r, &all), Some(0));
        // From a box that is no stop, the first in it.
        c.focus();
        r.frame();
        outer.focus_next();
        r.frame();
        assert_eq!(at(&r, &all), Some(0));
        // Taken from something else, the focus stays; from what it is in, it goes.
        b.blur();
        r.frame();
        assert_eq!(at(&r, &all), Some(0));
        outer.blur();
        r.frame();
        assert_eq!(r.ui.focus.node, None);
    }

    /// The spans of the text `t`.
    fn spans_of(t: NodeRef<kind::Text>) -> Vec<NodeId> {
        tree::with(|tr| tr.nodes[t.id().unwrap()].link.children.clone())
    }

    #[test]
    fn tab_stops_at_a_clickable_span() {
        if !crate::text::TextSystem::new().has_fonts() {
            return;
        }
        use crate::view::{span, text};
        let [a, b] = refs();
        let (t, cut): (NodeRef<kind::Text>, NodeRef<kind::Text>) = (NodeRef::new(), NodeRef::new());
        let clicked = signal(0);
        let off = signal(false);
        let view = col()
            .child(stop(a))
            .child(
                text("see ")
                    .span(span("this").on_click(move |_| clicked.update(|n| *n += 1)))
                    .span(span(" and that"))
                    .disabled(off)
                    .node_ref(t),
            )
            // Cut off altogether, it is passed by.
            .child(
                text("a long line that does not fit ")
                    .span(span("gone").on_click(|_| {}))
                    .max_lines(1)
                    .w(60.0)
                    .node_ref(cut),
            )
            .child(stop(b));
        let mut r = Rig::new(view, (300.0, 200.0));
        let link = spans_of(t)[0];
        tab(&mut r);
        assert_eq!(at(&r, &[a, b]), Some(0));
        tab(&mut r);
        assert_eq!(r.ui.focus.node, Some(link));
        // Enter clicks it.
        key(&mut r, Keysym::Return, false);
        assert_eq!(clicked.get(), 1);
        tab(&mut r);
        assert_eq!(at(&r, &[a, b]), Some(1), "the span cut off is passed by");
        back(&mut r);
        assert_eq!(r.ui.focus.node, Some(link));
        // Disabled with its text, it is let go of and passed by.
        off.set(true);
        flush();
        r.frame();
        assert_ne!(r.ui.focus.node, Some(link));
        tab(&mut r);
        tab(&mut r);
        assert_ne!(r.ui.focus.node, Some(link));
        assert!(spans_of(cut).iter().all(|&s| Some(s) != r.ui.focus.node));
    }

    #[test]
    fn a_press_on_a_span_in_selectable_text_focuses_the_text() {
        if !crate::text::TextSystem::new().has_fonts() {
            return;
        }
        use crate::view::{span, text};
        let t: NodeRef<kind::Text> = NodeRef::new();
        let clicked = signal(0);
        let view = col().child(
            text("see ")
                .span(span("this").on_click(move |_| clicked.update(|n| *n += 1)))
                .selectable()
                .node_ref(t),
        );
        let mut r = Rig::new(view, (300.0, 200.0));
        let link = spans_of(t)[0];
        let at = tree::with(|tr| tr.nodes[link].placed.rect.center());
        r.click(at.x, at.y);
        r.frame();
        assert_eq!(clicked.get(), 1);
        assert_eq!(r.ui.focus.node, t.id(), "selecting goes on in it");
    }

    /// A stop of a column made again whenever `version` changes, `n` of
    /// A column of stops: `n` of them, made again whenever `n` is set,
    /// between two that stay. The refs are of those made last.
    fn remade(n: crate::reactive::Signal<usize>, all: [Ref; 5]) -> El<kind::Div> {
        let [before, x, y, z, after] = all;
        col()
            .child(stop(before))
            .child(crate::view::dynamic(move || {
                let n = n.get();
                [x, y, z].into_iter().take(n).map(stop).collect::<Vec<_>>()
            }))
            .child(stop(after))
    }

    #[test]
    fn what_is_made_again_has_the_focus_it_had() {
        let all = refs();
        let n = signal(3usize);
        let mut r = Rig::new(remade(n, all), (100.0, 200.0));
        tab(&mut r);
        tab(&mut r);
        tab(&mut r);
        assert_eq!(at(&r, &all), Some(2));
        let old = r.ui.focus.node;
        n.set(3);
        flush();
        r.frame();
        assert_ne!(r.ui.focus.node, old, "it is another node");
        assert_eq!(at(&r, &all), Some(2), "in the place of the one that went");
        assert!(r.ui.focus.visible);
        // With fewer there, the last of them has it.
        tab(&mut r);
        assert_eq!(at(&r, &all), Some(3));
        n.set(2);
        flush();
        r.frame();
        assert_eq!(at(&r, &all), Some(2));
        // And with none, what came after.
        n.set(0);
        flush();
        r.frame();
        assert_eq!(at(&r, &all), Some(4));
    }

    #[test]
    fn a_focus_that_does_not_show_goes_nowhere_but_tab_goes_on_from_there() {
        let all = refs();
        let n = signal(3usize);
        let mut r = Rig::new(remade(n, all), (100.0, 200.0));
        r.click(10.0, 50.0);
        assert_eq!(at(&r, &all), Some(2));
        n.set(3);
        flush();
        r.frame();
        assert_eq!(r.ui.focus.node, None, "nothing asked for it");
        tab(&mut r);
        assert_eq!(at(&r, &all), Some(2));
        r.click(10.0, 50.0);
        n.set(3);
        flush();
        r.frame();
        back(&mut r);
        assert_eq!(at(&r, &all), Some(1));
        // A press on nothing leaves no place to go on from.
        r.click(10.0, 50.0);
        n.set(3);
        flush();
        r.frame();
        r.click(10.0, 150.0);
        key(&mut r, Keysym::Escape, false);
        r.click(10.0, 10.0);
        key(&mut r, Keysym::Escape, false);
        tab(&mut r);
        assert_eq!(at(&r, &all), Some(0));
    }

    #[test]
    fn a_focus_on_an_input_goes_only_to_another() {
        use crate::view::{dynamic, input};
        let inputs = signal(2usize);
        let clicks = signal(0);
        let view = col()
            .child(dynamic(move || {
                (0..inputs.get())
                    .map(|_| input("").w(50.0))
                    .collect::<Vec<_>>()
            }))
            .child(
                row()
                    .size(20.0, 20.0)
                    .on_click(move |_| clicks.update(|n| *n += 1)),
            );
        let mut r = Rig::new(view, (100.0, 100.0));
        tab(&mut r);
        tab(&mut r);
        let set = |r: &mut Rig, n| {
            inputs.set(n);
            flush();
            r.frame();
        };
        set(&mut r, 1);
        assert!(r.ui.focused_input().is_some(), "to the one left");
        set(&mut r, 0);
        assert_eq!(r.ui.focus.node, None);
        key(&mut r, Keysym::Return, false);
        assert_eq!(clicks.get(), 0, "Enter was for the input");
        tab(&mut r);
        key(&mut r, Keysym::Return, false);
        assert_eq!(clicks.get(), 1, "Tab goes on to it");
    }

    #[test]
    fn what_is_disabled_for_a_while_has_the_focus_back() {
        let all @ [a, b, c] = refs();
        let off = signal(false);
        let view = col()
            .child(stop(a))
            .child(stop(b).disabled(off))
            .child(stop(c));
        let mut r = Rig::new(view, (100.0, 100.0));
        let turn = |r: &mut Rig, on: bool| {
            off.set(on);
            flush();
            r.frame();
        };
        tab(&mut r);
        tab(&mut r);
        turn(&mut r, true);
        assert_eq!(r.ui.focus.node, None, "Enter is for nothing meanwhile");
        turn(&mut r, false);
        assert_eq!(at(&r, &all), Some(1));
        // Tab meanwhile goes on from it, and it is then not given back.
        turn(&mut r, true);
        tab(&mut r);
        assert_eq!(at(&r, &all), Some(2));
        turn(&mut r, false);
        assert_eq!(at(&r, &all), Some(2));
    }

    #[test]
    fn a_held_enter_clicks_only_what_it_was_pressed_on() {
        let n = signal(3usize);
        let view = col().child(crate::view::dynamic(move || {
            (0..n.get())
                .map(|_| {
                    row()
                        .size(20.0, 20.0)
                        .on_click(move |_| n.update(|n| *n -= 1))
                })
                .collect::<Vec<_>>()
        }));
        let mut r = Rig::new(view, (100.0, 100.0));
        tab(&mut r);
        key(&mut r, Keysym::Return, false);
        assert_eq!(n.get(), 2);
        let held = |r: &mut Rig| {
            r.ui.key_repeated(Keysym::Return, "", Mods::default(), &mut r.ts);
            flush();
            r.frame();
        };
        held(&mut r);
        held(&mut r);
        assert_eq!(n.get(), 2, "those that came in its place are not clicked");
        key(&mut r, Keysym::Return, false);
        assert_eq!(n.get(), 1, "until Enter is pressed again");
        // A button that stays goes on being clicked.
        let clicks = signal(0);
        let view = row()
            .size(20.0, 20.0)
            .on_click(move |_| clicks.update(|n| *n += 1));
        let mut r = Rig::new(view, (100.0, 100.0));
        tab(&mut r);
        key(&mut r, Keysym::Return, false);
        held(&mut r);
        assert_eq!(clicks.get(), 2);
    }

    #[test]
    fn a_ring_shows_the_focus_where_nothing_else_does() {
        use crate::style::Color;
        use crate::ui::Interaction;
        let red = Color::hex(0xff0000);
        let i = Interaction::new();
        let box_ = || row().size(20.0, 20.0).on_click(|_| {});
        // In a card with round corners that cuts it off, one in the middle
        // of nothing, and those that show it themselves.
        let view = col()
            .items_start()
            .child(
                col()
                    .clip()
                    .radius(8.0)
                    .child(row().size(60.0, 20.0).on_click(|_| {}))
                    .child(row().size(60.0, 20.0)),
            )
            .child(box_().margin(10.0))
            .child(box_().focused(move |l| l.background(red)))
            .child(box_().interaction(i))
            .child(box_().focus(Focus::Tab).focused(|l| l));
        let mut r = Rig::new(view, (100.0, 200.0));
        tree::with(|t| t.ring.insert(r.ui.root, red));
        let ring = |r: &mut Rig| -> Option<([f32; 4], [f32; 4])> {
            r.frame()
                .instances
                .iter()
                .find(|i| i.border_color == red.to_array() && i.border == [2.0; 4])
                .map(|i| (i.rect, i.radii))
        };
        assert_eq!(ring(&mut r), None);
        tab(&mut r);
        assert_eq!(
            ring(&mut r),
            Some(([0.0, 0.0, 60.0, 22.0], [8.0, 8.0, 0.0, 0.0])),
            "inside the card's edges and corners, outside where there is room"
        );
        tab(&mut r);
        assert_eq!(ring(&mut r), Some(([8.0, 48.0, 24.0, 24.0], [2.0; 4])));
        for _ in 0..3 {
            tab(&mut r);
            assert!(r.ui.focus.node.is_some());
            assert_eq!(ring(&mut r), None, "it shows the focus itself, or will not");
        }
        // One that came with a press does not show.
        r.click(15.0, 55.0);
        assert!(r.ui.focus.node.is_some());
        assert_eq!(ring(&mut r), None);
    }
}
