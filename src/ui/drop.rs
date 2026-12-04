//! What another program drags over the surface and drops: each time it
//! moves, the elements under it, nearest first and not disabled, are asked
//! what they would take (`El::on_drag_over`) until one says, and that is
//! the surface's answer to the compositor; the one that said is given what
//! was dropped (`on_drop`) if it is let go of there. Being asked is what
//! coming and going are by, not where the pointer is: one asked at a move
//! and not at the one before is told it came (`on_drag_enter`) before it
//! is asked, and one asked before and not now that it went
//! (`on_drag_leave`), after those it came to.

use std::rc::Rc;

use crate::dnd::{Action, DragOver, DropOffer, Mime, Offer, Take};
use crate::geom::Vec2;
use crate::text::TextSystem;
use crate::tree::{self, NodeId, On, Rect};

use super::{Response, Ui};

/// A drag over the surface: what it offers, where it would go, and the
/// elements asked about it where it was last, nearest first.
pub(super) struct Dragging {
    offer: Offer,
    over: Option<DropOver>,
    asked: Vec<NodeId>,
}

/// Where a drag over the surface would go if let go of: the element, what
/// it said it would take, and where the drag is.
struct DropOver {
    node: NodeId,
    take: Take,
    pos: Vec2,
    /// Where in an input's text it would go, if the input itself takes it.
    offset: Option<usize>,
}

/// One of those under a drag that may take it.
struct Under {
    node: NodeId,
    bounds: Rect,
    enter: Vec<On<DragOver>>,
    over: Vec<OverHandler>,
    /// Whether it has handlers of a drag, and so is asked and told when the
    /// drag leaves it.
    told: bool,
    /// Set for an input that takes text dropped on it itself.
    input: Option<TakesText>,
}

struct TakesText {
    /// Whether what is dragged out of it now is its own selection.
    own: bool,
}

impl Under {
    fn of(t: &tree::Tree, node: NodeId) -> Option<Under> {
        let n = &t.nodes[node];
        let (enter, over, told) = match n.handlers() {
            Some(h) => (
                h.drag_enter.clone(),
                h.drag_over.clone(),
                !(h.drag_over.is_empty() && h.drag_enter.is_empty() && h.drag_leave.is_empty()),
            ),
            None => (Vec::new(), Vec::new(), false),
        };
        // An input with an `on_drag_over` of its own answers for itself,
        // so that it can take something else or nothing.
        let input = n
            .input()
            .filter(|i| i.editable() && over.is_empty())
            .map(|i| TakesText {
                own: i.dragged.is_some(),
            });
        (told || input.is_some()).then_some(Under {
            node,
            bounds: n.placed.rect,
            enter,
            over,
            told,
            input,
        })
    }
}

impl Dragging {
    pub(super) fn input_cursor(&self) -> Option<(NodeId, usize)> {
        let over = self.over.as_ref()?;
        Some((over.node, over.offset?))
    }
}

impl Ui {
    /// A drag came over the surface at (x, y): says what would be taken
    /// there (`Response::accept`).
    pub fn drop_enter(&mut self, x: f32, y: f32, offer: Offer, ts: &mut TextSystem) -> Response {
        let left = self.drop_leave();
        let d = Dragging {
            offer,
            over: None,
            asked: Vec::new(),
        };
        let r = self.drop_move_with(x, y, d, ts);
        Response {
            changed: r.changed || left.changed,
            ..r
        }
    }

    /// The drag moved to (x, y).
    pub fn drop_move(&mut self, x: f32, y: f32, ts: &mut TextSystem) -> Response {
        match self.drop.take() {
            Some(d) => self.drop_move_with(x, y, d, ts),
            None => Response::default(),
        }
    }

    fn drop_move_with(&mut self, x: f32, y: f32, mut d: Dragging, ts: &mut TextSystem) -> Response {
        let hit = self.hit_test(x, y);
        // Those under it that are asked, with the tree let go of to ask them.
        let under = tree::with(|t| {
            Self::chain(t, hit)
                .into_iter()
                .filter_map(|node| Under::of(t, node))
                .collect::<Vec<_>>()
        });
        let actions = d.offer.source.actions();
        let pos = Vec2::new(x, y);
        let mut asked = Vec::new();
        let mut ran = false;
        let found = under.into_iter().find_map(|u| {
            let at = DragOver {
                offered: (*d.offer).clone(),
                actions,
                pos,
                local: pos - u.bounds.origin(),
                bounds: u.bounds,
            };
            if u.told {
                asked.push(u.node);
                if !d.asked.contains(&u.node) {
                    u.enter.iter().for_each(|h| h(&at));
                    ran |= !u.enter.is_empty();
                }
                ran |= !u.over.is_empty();
                // What is not offered cannot be taken.
                if let Some(take) = u
                    .over
                    .iter()
                    .find_map(|h| h(&at))
                    .filter(|t| at.has(&t.mime))
                {
                    return Some(DropOver {
                        node: u.node,
                        take,
                        pos,
                        offset: None,
                    });
                }
            }
            let input = u.input?;
            let take = Take::new(at.text_mime()?);
            Some(DropOver {
                node: u.node,
                // Its own selection is moved, as it is within any editor;
                // what comes from elsewhere is copied unless the source
                // says otherwise.
                take: if input.own {
                    take.prefer(Action::Move)
                } else {
                    take
                },
                pos,
                offset: Some(self.offset_at(u.node, x, y, ts)),
            })
        });
        let accept = found.as_ref().map(|o| o.take.clone());
        let gone: Vec<NodeId> = d
            .asked
            .iter()
            .copied()
            .filter(|n| !asked.contains(n))
            .collect();
        d.over = found;
        d.asked = asked;
        self.drop = Some(d);
        Response {
            accept,
            ..Response::ran(tell_left(&gone) || ran)
        }
    }

    /// The drag left, or was given up.
    pub fn drop_leave(&mut self) -> Response {
        let Some(d) = self.drop.take() else {
            return Response::default();
        };
        Response::ran(tell_left(&d.asked))
    }

    /// The drag was let go of: it goes to where it would go, if that is
    /// still there and not disabled. Those asked are told it went only
    /// after, so that `on_drop` still sees what they showed for it.
    pub fn drop_release(&mut self) -> Response {
        let Some(Dragging { offer, over, asked }) = self.drop.take() else {
            return Response::default();
        };
        let mut ran = false;
        if let Some(at) = &over {
            if let Some(offset) = at.offset {
                ran = self.drop_into_input(at.node, offset, offer, at.take.mime.clone(), at.pos);
            } else {
                let found = tree::with(|t| {
                    let n = t.get(at.node).filter(|_| !t.disabled(at.node))?;
                    Some((n.handlers_of(|h| &h.drop), n.placed.rect))
                });
                if let Some((handlers, bounds)) = found {
                    let dropped = DropOffer::new(offer, at.take.mime.clone(), bounds, at.pos);
                    handlers.iter().for_each(|h| h(&dropped));
                    ran = !handlers.is_empty();
                }
            }
        }
        Response::ran(tell_left(&asked) || ran)
    }

    fn drop_into_input(
        &mut self,
        node: NodeId,
        offset: usize,
        offer: Offer,
        mime: Mime,
        pos: Vec2,
    ) -> bool {
        let Some((scope, bounds)) = tree::with(|t| {
            let n = t.get(node).filter(|_| !t.disabled(node))?;
            let inp = n.input().filter(|i| i.editable())?;
            Some((inp.scope, n.placed.rect))
        }) else {
            return false;
        };
        if !scope.is_alive() {
            return false;
        }
        self.focus.visible = false;
        self.set_focus(Some(node));
        self.end_composition();
        let dropped = DropOffer::new(offer, mime, bounds, pos);
        scope.run(|| {
            crate::spawn_local(async move {
                if let Some(s) = dropped.text().await {
                    super::events::drop_input_text(node, offset, &s, dropped.action());
                }
            })
            .detach();
        });
        true
    }
}

/// Tells the elements that were asked about the drag that it is gone from
/// them; says whether any was told.
fn tell_left(nodes: &[NodeId]) -> bool {
    let mut ran = false;
    for &node in nodes {
        let handlers = tree::with(|t| t.get(node).map(|n| n.handlers_of(|h| &h.drag_leave)));
        for h in handlers.unwrap_or_default() {
            h(&());
            ran = true;
        }
    }
    ran
}

/// What an element is asked as a drag moves over it.
pub(crate) type OverHandler = Rc<dyn Fn(&DragOver) -> Option<Take>>;

#[cfg(test)]
mod tests {
    use super::super::tests::Rig;
    use crate::dnd::fake::Fake;
    use crate::dnd::{Action, Mime};
    use crate::reactive::signal;
    use crate::view::{col, row};
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    impl Rig {
        fn drop_enter(&mut self, x: f32, y: f32, offer: Offer) -> Response {
            self.ui.drop_enter(x, y, offer, &mut self.ts)
        }

        fn drop_move(&mut self, x: f32, y: f32) -> Response {
            self.ui.drop_move(x, y, &mut self.ts)
        }
    }

    fn both() -> Rc<Fake> {
        Fake::new(&[
            (&Mime::URI_LIST, b"file:///tmp/a.png\n"),
            (&Mime::TEXT, b"hi"),
        ])
    }

    #[test]
    fn the_nearest_that_takes_it_is_where_it_goes() {
        let got = Rc::new(RefCell::new(Vec::new()));
        let (g1, g2) = (got.clone(), got.clone());
        let over = signal(false);
        let view = col()
            .size(200.0, 200.0)
            .on_drag_over(|d| d.has(&Mime::URI_LIST).then(|| Take::new(Mime::URI_LIST)))
            .on_drop(move |d| g1.borrow_mut().push(("outer", d.mime().clone(), d.local)))
            .child(
                row()
                    .size(100.0, 100.0)
                    // Whether it is where it would go, as a highlight is.
                    .on_drag_over(move |d| {
                        let t = d.text_mime().map(Take::new);
                        over.set(t.is_some());
                        t
                    })
                    .on_drag_leave(move || over.set(false))
                    .on_drop(move |d| g2.borrow_mut().push(("inner", d.mime().clone(), d.local))),
            );
        let mut r = Rig::new(view, (200.0, 200.0));

        // Over the inner box, which takes only text: text is taken.
        let a = r.drop_enter(50.0, 40.0, both().offer()).accept;
        assert_eq!(a.map(|t| t.mime), Some(Mime::TEXT));
        assert!(over.get());
        // Files alone go past it to the outer box.
        let files = Fake::new(&[(&Mime::URI_LIST, b"file:///tmp/a.png\n")]);
        let a = r.drop_enter(50.0, 40.0, files.offer()).accept;
        assert_eq!(a.map(|t| t.mime), Some(Mime::URI_LIST));
        assert!(!over.get());
        r.ui.drop_release();
        assert_eq!(
            *got.borrow(),
            [("outer", Mime::URI_LIST, Vec2::new(50.0, 40.0))]
        );
        // Nothing read it, so it was done with as it was given.
        assert_eq!(files.finished.get(), Some(None));
    }

    #[test]
    fn the_answer_follows_where_it_is_and_what_is_allowed() {
        let view = col().size(200.0, 200.0).on_drag_over(|d| {
            // Only the left half, and only if it may be moved.
            (d.local.x < 100.0 && d.actions.has(Action::Move))
                .then(|| Take::new(Mime::TEXT).only(Action::Move))
        });
        let mut r = Rig::new(view, (200.0, 200.0));
        let src = both();
        let a = r.drop_enter(10.0, 10.0, src.offer()).accept.unwrap();
        assert_eq!((a.mime, a.preferred), (Mime::TEXT, Action::Move));
        assert_eq!(r.drop_move(150.0, 10.0).accept, None);
        src.actions.set(crate::dnd::Actions::COPY);
        assert_eq!(r.drop_move(10.0, 10.0).accept, None);
    }

    #[test]
    fn what_is_not_offered_or_what_left_is_taken_by_none() {
        let n = Rc::new(RefCell::new(0));
        let n2 = n.clone();
        let view = col().size(200.0, 200.0).child(
            row()
                .size(100.0, 100.0)
                .on_drag_over(|_| Some(Take::new(Mime::PNG)))
                .on_drop(move |_| *n2.borrow_mut() += 1),
        );
        let mut r = Rig::new(view, (200.0, 200.0));
        // Asked for a type it is not offered as.
        assert_eq!(r.drop_enter(10.0, 10.0, both().offer()).accept, None);
        let png = Fake::new(&[(&Mime::PNG, b"")]);
        assert!(r.drop_enter(10.0, 10.0, png.offer()).accept.is_some());
        assert_eq!(r.drop_move(150.0, 150.0).accept, None);
        assert!(r.drop_move(10.0, 10.0).accept.is_some());
        // Taken, then left: letting go after is for no one.
        r.ui.drop_leave();
        r.ui.drop_release();
        assert_eq!(*n.borrow(), 0);
    }

    #[test]
    fn what_was_asked_is_told_when_it_is_left() {
        let log = Rc::new(RefCell::new(Vec::<&str>::new()));
        let (l1, l2, l3, l4) = (log.clone(), log.clone(), log.clone(), log.clone());
        // An insertion line, shown wherever it is asked, taken or not.
        let line = signal(None::<f32>);
        let view = col()
            .size(200.0, 200.0)
            .on_drag_over(move |d| {
                line.set(Some(d.local.y));
                (d.local.x < 100.0).then(|| Take::new(Mime::TEXT))
            })
            .on_drag_leave(move || {
                line.set(None);
                l1.borrow_mut().push("outer left")
            })
            .on_drop(move |_| {
                // Still shown when it is dropped.
                assert!(line.get_untracked().is_some());
                l2.borrow_mut().push("dropped")
            })
            .child(
                row()
                    .size(50.0, 50.0)
                    .on_drag_over(|_| Some(Take::new(Mime::TEXT)))
                    .on_drag_leave(move || l3.borrow_mut().push("inner left")),
            )
            .child(
                row()
                    .size(50.0, 50.0)
                    .on_drag_over(|_| None)
                    .on_drag_leave(move || l4.borrow_mut().push("refuser left")),
            );
        let mut r = Rig::new(view, (200.0, 200.0));
        // Not taken where it is, but asked, so the line shows.
        r.drop_enter(150.0, 150.0, both().offer());
        assert_eq!(line.get(), Some(150.0));
        // Into the inner box, which takes it: the outer is not asked.
        r.drop_move(10.0, 10.0);
        assert_eq!(*log.borrow(), ["outer left"]);
        assert_eq!(line.get(), None);
        // Over the one that says no: it and the outer are asked.
        r.drop_move(10.0, 60.0);
        assert_eq!(*log.borrow(), ["outer left", "inner left"]);
        assert_eq!(line.get(), Some(60.0));
        // Off it, onto the outer alone, which takes it there.
        r.drop_move(10.0, 150.0);
        r.ui.drop_release();
        assert_eq!(
            *log.borrow(),
            [
                "outer left",
                "inner left",
                "refuser left",
                "dropped",
                "outer left"
            ]
        );
        assert_eq!(line.get(), None);
        // Left the window: those asked are told.
        r.drop_enter(150.0, 150.0, both().offer());
        r.ui.drop_leave();
        assert_eq!(log.borrow().last(), Some(&"outer left"));
    }

    #[test]
    fn coming_is_told_once_before_it_is_asked() {
        let log = Rc::new(RefCell::new(Vec::<String>::new()));
        let (l1, l2, l3, l4) = (log.clone(), log.clone(), log.clone(), log.clone());
        let view = col()
            .size(200.0, 200.0)
            .on_drag_enter(move |d| l1.borrow_mut().push(format!("outer came {}", d.local.y)))
            .on_drag_over(move |_| {
                l2.borrow_mut().push("outer asked".into());
                None
            })
            .child(
                row()
                    .size(50.0, 50.0)
                    // Told without being asked what it takes.
                    .on_drag_enter(move |_| l3.borrow_mut().push("inner came".into()))
                    .on_drag_leave(move || l4.borrow_mut().push("inner went".into())),
            );
        let mut r = Rig::new(view, (200.0, 200.0));
        r.drop_enter(10.0, 100.0, both().offer());
        r.drop_move(10.0, 120.0);
        assert_eq!(
            *log.borrow(),
            ["outer came 100", "outer asked", "outer asked"]
        );
        // Into the inner box, which takes nothing, so the outer is asked still.
        log.borrow_mut().clear();
        r.drop_move(10.0, 10.0);
        r.drop_move(20.0, 10.0);
        assert_eq!(*log.borrow(), ["inner came", "outer asked", "outer asked"]);
        log.borrow_mut().clear();
        r.ui.drop_release();
        assert_eq!(*log.borrow(), ["inner went"]);
    }

    #[test]
    fn a_disabled_element_takes_nothing() {
        let off = signal(true);
        let view = col()
            .size(200.0, 200.0)
            .disabled(off)
            .on_drag_over(|_| panic!("disabled"));
        let mut r = Rig::new(view, (200.0, 200.0));
        assert_eq!(r.drop_enter(10.0, 10.0, both().offer()).accept, None);
    }

    #[test]
    fn files_and_text_are_read_for_what_takes_them() {
        let got = Rc::new(RefCell::new(Vec::<String>::new()));
        let (g1, g2) = (got.clone(), got.clone());
        let view = col()
            .size(200.0, 200.0)
            .on_drop_files(move |paths, _| {
                g1.borrow_mut()
                    .extend(paths.iter().map(|p| p.display().to_string()))
            })
            .on_drop_text(move |s, _| g2.borrow_mut().push(s.to_string()));
        let mut r = Rig::new(view, (200.0, 200.0));
        // Files are given first, so they are taken first.
        let src = both();
        let a = r.drop_enter(10.0, 10.0, src.offer()).accept;
        assert_eq!(a.map(|t| t.mime), Some(Mime::URI_LIST));
        r.ui.drop_release();
        crate::task::run(std::time::Instant::now());
        assert_eq!(*got.borrow(), ["/tmp/a.png"]);
        assert_eq!(*src.reads.borrow(), [Mime::URI_LIST]);
        assert_eq!(src.finished.get(), Some(None));

        let text = Fake::new(&[(&Mime::new("UTF8_STRING"), b"hi")]);
        r.drop_enter(10.0, 10.0, text.offer());
        r.ui.drop_release();
        crate::task::run(std::time::Instant::now());
        assert_eq!(got.borrow().last().unwrap(), "hi");
    }

    #[test]
    fn values_from_here_are_seen_while_dragged_and_when_dropped() {
        #[derive(Debug, PartialEq)]
        struct Card(u32);
        let got = Rc::new(RefCell::new(Vec::new()));
        let g = got.clone();
        let view = col()
            .size(200.0, 200.0)
            // Takes only even cards, by looking at the card itself.
            .on_drag_over(|d| {
                let card = d.value::<Card>()?;
                (card.0 % 2 == 0).then(Take::value)
            })
            .on_drop(move |d| {
                assert!(d.from_here());
                assert_eq!(*d.mime(), Mime::here());
                g.borrow_mut().push(d.value::<Card>().unwrap().0);
            });
        let mut r = Rig::new(view, (200.0, 200.0));
        let from_here = |n| {
            let content = crate::Content::new()
                .text("card")
                .value(Card(n))
                .value(Card(n));
            assert_eq!(content.types().last(), Some(&Mime::here()));
            let src = Fake::new(&[(&Mime::TEXT, b"card"), (&Mime::here(), b"")]);
            (src.offer().here(content.values()), src)
        };
        let (odd, _) = from_here(3);
        assert_eq!(r.drop_enter(10.0, 10.0, odd).accept, None);
        let (even, src) = from_here(4);
        let a = r.drop_enter(10.0, 10.0, even).accept;
        assert_eq!(a.map(|t| t.mime), Some(Mime::here()));
        r.ui.drop_release();
        assert_eq!(*got.borrow(), [4]);
        // Nothing was read: the value was there.
        assert!(src.reads.borrow().is_empty());
        assert_eq!(src.finished.get(), Some(None));
        // Another program's offer carries none, even of the same types.
        let other = Fake::new(&[(&Mime::here(), b"")]);
        assert_eq!(r.drop_enter(10.0, 10.0, other.offer()).accept, None);
    }

    #[test]
    fn what_asks_is_finished_with_the_choice() {
        let view = col()
            .size(200.0, 200.0)
            .on_drag_over(|_| Some(Take::new(Mime::TEXT).prefer(Action::Ask)))
            .on_drop(|d| {
                assert_eq!(d.action(), Action::Ask);
                d.choose(Action::Move);
            });
        let mut r = Rig::new(view, (200.0, 200.0));
        let src = both();
        src.action.set(Some(Action::Ask));
        r.drop_enter(10.0, 10.0, src.offer());
        r.ui.drop_release();
        assert_eq!(src.finished.get(), Some(Some(Action::Move)));
    }

    #[test]
    fn text_is_dropped_into_an_input_at_the_pointer() {
        let val = signal(String::from("hello world"));
        let ro = signal(String::from("fixed"));
        let view = col()
            .padding(10.0)
            .gap(10.0)
            .child(
                crate::view::input(val)
                    .w(200.0)
                    .on_change(move |t| val.set(t)),
            )
            .child(
                crate::view::input(ro)
                    .w(200.0)
                    .read_only(true)
                    .on_change(move |t| ro.set(t)),
            );
        let mut r = Rig::new(view, (300.0, 100.0));
        if !r.ts.has_fonts() {
            return;
        }
        let y = 10.0 + crate::style::Font::default().size * 1.25 / 2.0;
        // Find where the space after "hello" is.
        let id = tree::with(|t| t.nodes.iter().find(|(_, n)| n.input().is_some()).unwrap().0);
        let mut space_x = 10.0;
        for x in 10..200 {
            if r.ui.offset_at(id, x as f32, y, &mut r.ts) == 6 {
                space_x = x as f32;
                break;
            }
        }
        let offer = Fake::new(&[(&Mime::TEXT, b"brave\n")]).offer();
        let take = r.drop_enter(space_x, y, offer).accept.expect("taken");
        // From another program, it is copied.
        assert_eq!((take.mime, take.preferred), (Mime::TEXT, Action::Copy));
        assert_eq!(
            r.ui.drop.as_ref().and_then(|d| d.input_cursor()),
            Some((id, 6))
        );
        // The drop cursor is drawn even while the window does not have the keyboard.
        r.frame();
        let caret = tree::with(|t| t.get(id).unwrap().input().unwrap().edit.caret);
        assert!(caret.is_some());
        r.ui.drop_release();
        crate::task::run(std::time::Instant::now());
        crate::reactive::flush();
        assert_eq!(val.get(), "hello brave world");
        assert_eq!(r.ui.focus.node, Some(id));

        // A read-only input takes nothing.
        let ro_y = 10.0 + crate::style::Font::default().size * 1.25 + 10.0 + 5.0;
        let offer = Fake::new(&[(&Mime::TEXT, b"no")]).offer();
        assert_eq!(r.drop_enter(20.0, ro_y, offer).accept, None);
    }

    #[test]
    fn an_input_with_its_own_on_drag_over_answers_for_itself() {
        let val = signal(String::from("hello"));
        let outer = Rc::new(RefCell::new(0));
        let o = outer.clone();
        let view = col().w(200.0).h(200.0).on_drag_over(move |d| {
            *o.borrow_mut() += 1;
            d.text_mime().map(Take::new)
        });
        let view = view.child(
            crate::view::input(val)
                .w(200.0)
                .on_change(move |t| val.set(t))
                .on_drag_over(|_| None),
        );
        let mut r = Rig::new(view, (200.0, 200.0));
        let offer = Fake::new(&[(&Mime::TEXT, b"hi")]).offer();
        // The input says no, so it goes to the box it is in.
        r.drop_enter(10.0, 5.0, offer).accept.expect("taken");
        assert_eq!(*outer.borrow(), 1);
        assert_eq!(r.ui.drop.as_ref().and_then(|d| d.input_cursor()), None);
    }
}
