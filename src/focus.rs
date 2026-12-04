//! Where the keyboard's focus may go: whether an element takes it at all
//! (`Focus`), elements that are one stop for Tab and are gone through with
//! the arrows (`FocusGroup`), and the order Tab goes in, which is the order
//! the elements were given in, a group counting once.
//!
//! What has the focus is each surface's own (`Ui::focused`); this is only
//! what the tree says of where it may be.

use crate::geom::Rect;
use crate::tree::{Kind, NodeId, Tree};
use crate::ui::list;

/// How an element takes the keyboard's focus. An element not told is
/// `Tab` if it is clickable or an input, `Press` if it is a text that can
/// be selected, and otherwise takes none (a press on it is then for what
/// it is in).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    /// Tab stops at it, and a press on it focuses it.
    Tab,
    /// A press on it focuses it, and a program can (`NodeRef::focus`), but
    /// Tab passes it by.
    Press,
    /// It never has the focus, and a press on it leaves the focus where it
    /// is: a button of a toolbar, or one inside an input, that is not to
    /// take the keyboard from what the user is typing in.
    Never,
}

/// Which arrows go through a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    Vertical,
    Horizontal,
    Either,
    Grid,
}

/// Makes of the elements in an element one stop for Tab, gone through
/// with the arrows (`El::focus_group`): a toolbar, a menu's items, a group
/// of radio buttons, the cells of a grid. Tab comes to the one marked
/// `focus_default`, or else the one the focus was on when it last left,
/// or else the first, and from any of them leaves the group. The arrows
/// go to the next and the one before of those in it Tab would stop at,
/// Home and End to the first and the last. A group in a group is one of
/// the outer one's stops, and arrows it does not take are the outer's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusGroup {
    pub(crate) way: Way,
    pub(crate) wrap: bool,
}

impl FocusGroup {
    fn new(way: Way) -> Self {
        FocusGroup { way, wrap: false }
    }

    /// Up and Down go through it, in the order its elements were given.
    pub fn vertical() -> Self {
        Self::new(Way::Vertical)
    }

    /// Left and Right go through it, in the order its elements were given.
    pub fn horizontal() -> Self {
        Self::new(Way::Horizontal)
    }

    /// Down and Right both go to the next, Up and Left to the one before,
    /// as in a group of radio buttons, however it is laid out.
    pub fn either() -> Self {
        Self::new(Way::Either)
    }

    /// Each arrow goes to the nearest element that way, by where they are
    /// on the screen: the cells of a grid, or rows that wrap.
    pub fn grid() -> Self {
        Self::new(Way::Grid)
    }

    /// Past the last comes the first again, and before the first the last
    /// (not in a `grid`, where an arrow at an edge is not taken).
    pub fn wrap(mut self) -> Self {
        self.wrap = true;
        self
    }
}

/// A group as its node keeps it: what it was told, and the one of its
/// elements that last had the focus.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Group {
    pub kind: FocusGroup,
    pub last: Option<NodeId>,
}

/// Where in a group a key goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Up,
    Down,
    Left,
    Right,
    First,
    Last,
}

/// What a program asks of the focus through a `NodeRef`, carried out by
/// the surface the node shows in at its next frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ask {
    /// The node is focused.
    Take,
    /// Nothing is, if the focus is on the node or in it.
    Drop,
    /// The focus goes to the stop after the node, as Tab would take it.
    Next,
    /// And to the one before it.
    Prev,
    /// The focus goes into this row of the node, a list, which is made
    /// first if it is not.
    Row(usize),
}

/// Where a key takes the focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Go {
    To(NodeId),
    /// Into this row of this list, made or not.
    Row(NodeId, usize),
}

impl Tree {
    /// The nodes at and under `scope` that Tab stops at, in the order they
    /// were given (which is not the order they are drawn in, where some
    /// are out of the flow). A group is the one of its elements Tab comes
    /// to. `at`, where the focus is, is among them whatever it is, and is
    /// the one its group gives, so that Tab goes on from it.
    pub fn tab_order(&self, scope: NodeId, at: Option<NodeId>) -> Vec<NodeId> {
        let mut out = Vec::new();
        self.stops(scope, at, &mut out);
        out
    }

    fn stops(&self, id: NodeId, at: Option<NodeId>, out: &mut Vec<NodeId>) {
        let Some(n) = self.nodes.get(id).filter(|n| !n.interact.disabled) else {
            return;
        };
        // A span shows only where its glyphs are, and not at all when it
        // is cut off.
        let placed = match &n.kind {
            Kind::Span(sp) => !sp.boxes.is_empty(),
            _ => n.link.taffy.is_some(),
        };
        let own = placed && n.focus() == Focus::Tab;
        if n.group().is_none() {
            if own || at == Some(id) {
                out.push(id);
            }
            n.link.children.iter().for_each(|&c| self.stops(c, at, out));
        } else if at == Some(id) {
            // The focus is on the group itself, for all that is in it.
            out.push(id);
        } else {
            // A group that is a stop itself is one only while empty.
            let members = self.group_members(id, at);
            out.extend(self.group_stop(id, &members, at).or(own.then_some(id)));
        }
    }

    /// What the arrows go through in the group `group`: the stops under
    /// it, a group in it being one.
    pub fn group_members(&self, group: NodeId, at: Option<NodeId>) -> Vec<NodeId> {
        let mut out = Vec::new();
        for &c in &self.nodes[group].link.children {
            self.stops(c, at, &mut out);
        }
        out
    }

    /// The one of a group's `members` Tab comes to.
    fn group_stop(&self, group: NodeId, members: &[NodeId], at: Option<NodeId>) -> Option<NodeId> {
        let has = |id: &NodeId| members.contains(id);
        let marked = || {
            members
                .iter()
                .copied()
                .find(|&m| self.nodes[m].handlers().is_some_and(|h| h.focus_default))
        };
        let last = || self.nodes[group].group().and_then(|g| g.last).filter(has);
        // A list's row that is not made: the list, for it (`Tree::unmade_row`).
        let unmade = || self.unmade_row(group).map(|_| group);
        at.filter(has)
            .or_else(marked)
            .or_else(last)
            .or_else(unmade)
            .or(members.first().copied())
    }

    /// The row the focus was last in in the list `id`, if it is a group
    /// and that row is not made now: where Tab coming to the list goes,
    /// once the row is made.
    pub fn unmade_row(&self, id: NodeId) -> Option<usize> {
        let n = self.nodes.get(id)?;
        let l = n.list().filter(|_| n.group().is_some())?;
        list::focus_row(l).filter(|&i| list::row_box(l, i).is_none())
    }

    /// Where `step` goes from `from` in a list that is a group, or from
    /// the list itself: among the rows made as in any group, and beyond
    /// them by where the rows are in the list, made or not.
    pub fn list_step(&self, id: NodeId, from: NodeId, step: Step) -> Option<Go> {
        let n = self.nodes.get(id)?;
        let (l, kind) = (n.list()?, n.group()?.kind);
        let rows = l.ids.len() as isize;
        if rows == 0 {
            return None;
        }
        let by = match (step, kind.way) {
            (Step::First, _) => return Some(Go::Row(id, 0)),
            (Step::Last, _) => return Some(Go::Row(id, rows as usize - 1)),
            (Step::Up, _) => -1,
            (Step::Down, _) => 1,
            (Step::Left, Way::Either) => -1,
            (Step::Right, Way::Either) => 1,
            _ => return None,
        };
        let stay = FocusGroup {
            wrap: false,
            ..kind
        };
        if let Some(to) = self.group_step(id, from, step, stay).filter(|_| from != id) {
            return Some(Go::To(to));
        }
        let to = match list::focus_row(l) {
            Some(at) => at as isize + by,
            None => (by < 0) as isize * (rows - 1),
        };
        let to = if kind.wrap { to.rem_euclid(rows) } else { to };
        (0..rows).contains(&to).then_some(Go::Row(id, to as usize))
    }

    /// Where `step` goes from `from` in the group `group`, if the group
    /// takes it and there is anywhere to go.
    pub fn group_step(
        &self,
        group: NodeId,
        from: NodeId,
        step: Step,
        kind: FocusGroup,
    ) -> Option<NodeId> {
        let members = self.group_members(group, Some(from));
        let at = members.iter().position(|&m| m == from)?;
        let by = |d: isize| {
            let n = members.len() as isize;
            let to = at as isize + d;
            let to = if kind.wrap { to.rem_euclid(n) } else { to };
            (0..n).contains(&to).then(|| members[to as usize])
        };
        let to = match (step, kind.way) {
            (Step::First, _) => members.first().copied(),
            (Step::Last, _) => members.last().copied(),
            (_, Way::Grid) => self.nearest(&members, from, step),
            (Step::Up, Way::Vertical | Way::Either) => by(-1),
            (Step::Down, Way::Vertical | Way::Either) => by(1),
            (Step::Left, Way::Horizontal | Way::Either) => by(-1),
            (Step::Right, Way::Horizontal | Way::Either) => by(1),
            _ => None,
        };
        to.filter(|&t| t != from)
    }

    /// The one of `members` nearest `from` the way `step` points, as they
    /// were last placed: of those beyond it that way, one beside which it
    /// lies before one that is off to a side, and then the closest.
    fn nearest(&self, members: &[NodeId], from: NodeId, step: Step) -> Option<NodeId> {
        // Along the way the arrow points, then across it.
        let spans = |r: Rect| match step {
            Step::Up | Step::Down => ((r.y, r.y + r.h), (r.x, r.x + r.w)),
            _ => ((r.x, r.x + r.w), (r.y, r.y + r.h)),
        };
        let back = matches!(step, Step::Up | Step::Left);
        let mid = |(a, b): (f32, f32)| (a + b) / 2.0;
        let (along, across) = spans(self.nodes[from].placed.rect);
        members
            .iter()
            .filter(|&&m| m != from)
            .filter_map(|&m| {
                let (a, c) = spans(self.nodes[m].placed.rect);
                let ahead = if back {
                    mid(along) - mid(a)
                } else {
                    mid(a) - mid(along)
                };
                // Beyond it: its middle past this one's edge.
                let beyond = if back {
                    mid(a) < along.0 + 0.5
                } else {
                    mid(a) > along.1 - 0.5
                };
                let beside = c.0 < across.1 - 0.5 && c.1 > across.0 + 0.5;
                let aside = (mid(c) - mid(across)).abs();
                beyond.then_some((
                    m,
                    (!beside, ahead + if beside { 0.0 } else { aside }, aside),
                ))
            })
            .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(m, _)| m)
    }

    /// Where `id` is among what Tab stops at: for each node above it, up to
    /// `scope`, nearest first, how many of the stops in that one come
    /// before it. What was there can then be found once `id`, and any of
    /// those above it, is gone (`stop_at`).
    pub fn place_of(&self, id: NodeId, scope: NodeId) -> Vec<(NodeId, usize)> {
        let mut out = Vec::new();
        let (mut at, mut before) = (id, 0);
        while at != scope
            && let Some(above) = self.nodes.get(at).and_then(|n| n.link.parent)
        {
            let mut stops = Vec::new();
            for &c in &self.nodes[above].link.children {
                if c == at {
                    break;
                }
                self.stops(c, None, &mut stops);
            }
            before += stops.len();
            out.push((above, before));
            // Seen from further up, a group is one stop.
            let n = &self.nodes[above];
            if n.group().is_some() {
                before = 0;
            } else if n.focus() == Focus::Tab {
                before += 1;
            }
            at = above;
        }
        out
    }

    /// What Tab stops at where a node was, by its `place_of`: in the
    /// nearest of those above it that is still there with a stop in it,
    /// the one now where it was, or the last if there are no longer that
    /// many. Nothing for a row of a list, which goes as it scrolls away.
    pub fn stop_at(&self, place: &[(NodeId, usize)]) -> Option<NodeId> {
        for &(above, before) in place {
            let Some(n) = self.nodes.get(above).filter(|_| !self.disabled(above)) else {
                continue;
            };
            if n.list().is_some() {
                return None;
            }
            let stops = self.group_members(above, None);
            if let Some(last) = stops.len().checked_sub(1) {
                return Some(stops[before.min(last)]);
            }
        }
        None
    }

    /// Notes in the groups `id` is in that the focus is on it, and in the
    /// lists which row it is in.
    pub fn remember_focus(&mut self, id: NodeId) {
        let mut under = id;
        while let Some(p) = self.nodes.get(under).and_then(|n| n.link.parent) {
            let n = &mut self.nodes[p];
            if let Some(g) = n.interact.more.as_mut().and_then(|h| h.group.as_mut()) {
                g.last = Some(id);
            }
            if let Kind::List(l) = &mut n.kind
                && let Some(row) = list::row_in(l, under)
            {
                l.focus_row = Some(row);
            }
            under = p;
        }
    }
}
