//! What `NodeRef::shift_scroll` comes to: a box whose children grow above
//! what it shows goes on as though they had been that high all along.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use xkbcommon::xkb::Keysym;

use super::gesture::{Button, Phase};
use crate::geom::Rect;
use crate::input::Mods;
use crate::offscreen::Shot;
use crate::reactive::{Signal, signal};
use crate::session::Session;
use crate::style::Color;
use crate::view::{NodeRef, canvas, col, div, kind, scroll};

const VIEW: f32 = 300.0;

fn frames(n: u64) -> Duration {
    Duration::from_millis(16 * n)
}

/// A box 300 high of something `height` high.
struct Doc {
    s: Session<'static>,
    node: NodeRef<kind::Scroll>,
    height: Signal<f32>,
    /// Where `on_scroll` last said it is, and how far it goes.
    told: Rc<Cell<(f32, f32)>>,
}

impl Doc {
    fn new(height: f32) -> Doc {
        let height = signal(height);
        let node = NodeRef::new();
        let told = Rc::new(Cell::new((0.0, 0.0)));
        let to = told.clone();
        let s = Session::new(Shot::new(400.0, VIEW), move || {
            scroll()
                .node_ref(node)
                .size(400.0, VIEW)
                .on_scroll(move |s| to.set((s.offset, s.max)))
                .child(col().w(400.0).h(height).no_shrink())
        });
        let mut s = s.unwrap();
        s.keyboard_focus(true);
        s.pointer_move(50.0, 50.0);
        Doc {
            s,
            node,
            height,
            told,
        }
    }

    fn at(height: f32, offset: f32) -> Doc {
        let mut d = Doc::new(height);
        d.node.scroll_to(offset);
        d.step(1);
        assert_eq!(d.told.get().0, offset);
        d
    }

    fn step(&mut self, n: u64) {
        self.s.advance(frames(n));
    }

    /// Something above what shows grew by `by`.
    fn grow(&mut self, by: f32) {
        self.height.update(|h| *h += by);
        self.node.shift_scroll(by);
    }

    fn offset(&self) -> f32 {
        self.told.get().0
    }

    /// Whether it is drawn past an end, as `on_scroll` does not say.
    fn raw(&self) -> f32 {
        let id = self.node.id().unwrap();
        crate::tree::with(|t| t.nodes[id].placed.scroll)
    }
}

/// Does `before` and `after` to a box, and to another that grows by `by`
/// between the two, and sees that it shows what the other does at each
/// frame from then on. One after the other, as they go by one clock.
fn goes_on_as_it_was(by: f32, before: impl Fn(&mut Doc), after: impl Fn(&mut Doc)) {
    let run = |by: f32| -> Vec<f32> {
        let mut d = Doc::at(20_000.0, 8000.0);
        before(&mut d);
        if by != 0.0 {
            d.grow(by);
        }
        d.step(1);
        let mut seen = vec![d.offset() - by];
        after(&mut d);
        for _ in 0..300 {
            seen.push(d.offset() - by);
            d.step(1);
        }
        assert!(!d.s.animating(), "it comes to rest");
        seen
    };
    let (plain, grown) = (run(0.0), run(by));
    let moved = plain.last().unwrap() - plain[0];
    assert!(
        moved.abs() > 20.0,
        "it still moves as the other grows: {moved}"
    );
    for (n, (a, b)) in plain.iter().zip(&grown).enumerate() {
        assert!(
            (a - b).abs() < 0.2,
            "{n} frames on it is at {b} rather than {a}"
        );
    }
}

fn wheel(d: &mut Doc, n: usize, by: f32) {
    for _ in 0..n {
        d.s.scroll(0.0, by);
        d.step(1);
    }
}

#[test]
fn it_coasts_on() {
    for by in [300.0, -300.0, 0.7] {
        let up = |d: &mut Doc| {
            wheel(d, 6, -40.0);
            d.s.scroll_stop();
            d.step(2);
        };
        goes_on_as_it_was(by, up, |_| ());
    }
}

#[test]
fn it_goes_the_rest_of_the_way_moves_took_it_and_on_with_the_next() {
    goes_on_as_it_was(300.0, |d| wheel(d, 4, -30.0), |_| ());
    goes_on_as_it_was(
        300.0,
        |d| wheel(d, 4, -30.0),
        |d| {
            wheel(d, 4, -30.0);
            d.s.scroll_stop();
        },
    );
}

#[test]
fn it_glides_where_a_key_took_it() {
    let down = |d: &mut Doc| {
        d.s.key(Keysym::Page_Down, Mods::default());
        d.step(1);
    };
    goes_on_as_it_was(300.0, down, |_| ());
    goes_on_as_it_was(-300.0, down, down);
}

#[test]
fn it_follows_the_finger_and_coasts_once_that_is_lifted() {
    let drag = |d: &mut Doc, from: i32, to: i32| {
        for y in from..to {
            d.s.touch(1, Phase::Update, 50.0, 100.0 + y as f32 * 15.0);
            d.step(1);
        }
    };
    let before = |d: &mut Doc| {
        d.s.touch(1, Phase::Start, 50.0, 100.0);
        drag(d, 1, 6);
    };
    goes_on_as_it_was(300.0, before, |d| {
        drag(d, 6, 10);
        d.s.touch(1, Phase::End, 0.0, 0.0);
    });
}

#[test]
fn at_rest_it_shows_what_it_did() {
    let mut d = Doc::at(20_000.0, 8000.0);
    d.grow(120.0);
    d.step(1);
    assert_eq!(d.told.get(), (8120.0, 19_820.0), "in the next frame");
    d.grow(-320.0);
    d.step(1);
    assert_eq!(d.told.get(), (7800.0, 19_500.0));
}

#[test]
fn at_its_end_it_is_not_cut_short_first() {
    let mut d = Doc::at(20_000.0, 19_600.0);
    d.grow(-300.0);
    d.step(1);
    assert_eq!(d.told.get(), (19_300.0, 19_400.0));
}

#[test]
fn it_is_not_taken_past_its_ends() {
    // More went from above than there was: what is left is at its top, and
    // nothing springs back.
    let moves: [fn(&mut Doc); 3] = [
        |_| (),
        |d| wheel(d, 2, 4.0),
        |d| {
            wheel(d, 6, 30.0);
            d.s.scroll_stop();
            d.step(1);
        },
    ];
    for act in moves {
        let mut d = Doc::at(20_000.0, 100.0);
        act(&mut d);
        d.grow(-5000.0);
        d.step(1);
        assert!(d.raw() >= 0.0, "{}", d.raw());
        let mut d = Doc::at(20_000.0, 19_600.0);
        act(&mut d);
        d.node.shift_scroll(9000.0);
        d.step(1);
        assert_eq!(d.offset(), 19_700.0);
    }
    for (a, by, at) in [(100.0, -500.0, 0.0), (19_600.0, 500.0, 19_700.0)] {
        let mut d = Doc::at(20_000.0, a);
        d.node.shift_scroll(by);
        d.step(1);
        assert_eq!((d.offset(), d.raw()), (at, at));
    }
}

#[test]
fn past_an_end_it_comes_back_to_that_end() {
    // Pulled past its end, as what is above gets lower.
    let mut d = Doc::at(20_000.0, 19_690.0);
    wheel(&mut d, 6, 40.0);
    let over = d.raw() - 19_700.0;
    assert!(over > 5.0, "{over}");
    d.grow(-300.0);
    d.step(1);
    assert!(d.raw() - 19_400.0 > 5.0, "{}", d.raw());
    d.s.scroll_stop();
    d.s.settle();
    assert_eq!((d.offset(), d.raw()), (19_400.0, 19_400.0));
    // Going back to its top, and something came in there: it stays with
    // what it showed rather than go on back to what came.
    let mut d = Doc::at(20_000.0, 10.0);
    wheel(&mut d, 6, -40.0);
    d.s.scroll_stop();
    d.step(3);
    let over = d.raw();
    assert!(over < -1.0, "{over}");
    d.grow(300.0);
    d.s.settle();
    assert!(
        (d.raw() - 300.0 - over).abs() < 10.0,
        "{} from {over}",
        d.raw()
    );
}

#[test]
fn it_is_as_far_past_an_end_as_it_was_and_no_further() {
    // Pulled past its top, as a little came in there.
    let mut d = Doc::at(20_000.0, 10.0);
    d.s.touch(1, Phase::Start, 50.0, 50.0);
    for y in 1..12 {
        d.s.touch(1, Phase::Update, 50.0, 50.0 + y as f32 * 15.0);
        d.step(1);
    }
    let over = d.raw();
    assert!(over < -15.0, "{over}");
    d.node.shift_scroll(5.0);
    d.s.advance(Duration::ZERO);
    d.step(1);
    assert!(d.raw() < -5.0, "{} from {over}", d.raw());
    // At its end and held there, as far more goes from below what it shows
    // than from above it.
    let mut d = Doc::at(20_000.0, 19_700.0);
    d.s.touch(1, Phase::Start, 50.0, 250.0);
    for y in [225.0, 235.0, 245.0, 250.0, 260.0] {
        d.s.touch(1, Phase::Update, 50.0, y);
        d.step(1);
    }
    let up = d.raw();
    assert!((19_600.0..19_700.0).contains(&up), "{up}");
    d.height.update(|h| *h -= 1000.0);
    d.node.shift_scroll(-1.0);
    d.step(1);
    assert!(d.raw() <= 18_700.0, "{}", d.raw());
}

#[test]
fn what_else_is_asked_goes_with_it() {
    let asked = |f: fn(&Doc)| {
        let mut d = Doc::at(20_000.0, 8000.0);
        f(&d);
        d.step(1);
        d.offset()
    };
    let both = |d: &Doc| {
        d.node.shift_scroll(100.0);
        d.node.shift_scroll(-30.0);
    };
    assert_eq!(asked(both), 8070.0, "both");
    let then = |d: &Doc| {
        d.node.scroll_to(500.0);
        d.node.shift_scroll(100.0);
    };
    assert_eq!(asked(then), 600.0, "where it was to go is moved");
    let first = |d: &Doc| {
        d.node.shift_scroll(100.0);
        d.node.scroll_to(500.0);
    };
    assert_eq!(asked(first), 500.0, "where it is to go now is where");
    let end = |d: &Doc| {
        d.node.scroll_to_end();
        d.node.shift_scroll(-100.0);
    };
    assert_eq!(asked(end), 19_700.0, "the end is the end");
    let none = |d: &Doc| {
        d.node.shift_scroll(0.0);
        d.node.shift_scroll(f32::NAN);
        d.node.shift_scroll(f32::INFINITY);
    };
    assert_eq!(asked(none), 8000.0);
    NodeRef::<kind::Scroll>::new().shift_scroll(5.0);
}

#[test]
fn what_is_scrolled_into_view_is_where_it_was_moved() {
    let node: NodeRef<kind::Scroll> = NodeRef::new();
    let caret: NodeRef<kind::Div> = NodeRef::new();
    let above = signal(5000.0);
    let mut s = Session::new(Shot::new(400.0, VIEW), move || {
        scroll().node_ref(node).size(400.0, VIEW).child(
            col()
                .no_shrink()
                .child(col().h(above).no_shrink())
                .child(div().node_ref(caret).h(20.0).no_shrink())
                .child(col().h(5000.0).no_shrink()),
        )
    })
    .unwrap();
    node.scroll_to(4900.0);
    s.advance(frames(1));
    // In view before and after: it stays where it is.
    let y = caret.bounds().unwrap().y;
    above.update(|h| *h += 1000.0);
    node.shift_scroll(1000.0);
    caret.scroll_into_view();
    s.advance(frames(2));
    assert_eq!(caret.bounds().unwrap().y, y);
}

#[test]
fn a_dragged_bar_puts_it_where_the_bar_is_once_it_moves() {
    let mut d = Doc::at(3000.0, 1000.0);
    d.s.pointer_move(396.0, 120.0);
    d.s.press(Button::Left);
    let held = d.offset();
    d.grow(300.0);
    d.step(2);
    assert_eq!(d.offset(), held + 300.0, "while it is held still");
    d.s.pointer_move(396.0, VIEW);
    d.step(1);
    assert_eq!(d.offset(), d.told.get().1, "it can be taken to its end");
    d.s.pointer_move(396.0, 0.0);
    d.step(1);
    assert_eq!(d.offset(), 0.0, "and to its top");
}

/// A document drawn on a canvas as big as the view, which takes its blocks
/// to be 40 high until they come near it, and then asks for as much of a
/// shift as it was wrong by above what shows.
struct Blocks {
    s: Session<'static>,
    node: NodeRef<kind::Scroll>,
    /// What each frame showed at the top: which block, and how far into it.
    top: Rc<Cell<(usize, f32)>>,
    draws: Rc<Cell<u32>>,
}

/// When it finds out how high they are.
#[derive(Clone, Copy, PartialEq)]
enum Finds {
    AtFirst,
    OnScroll,
    Drawing,
}

const BLOCKS: usize = 2000;

fn height(i: usize) -> f32 {
    [24.0, 260.0, 48.0, 96.0, 31.0, 530.0, 24.0][i * 5 % 7]
}

impl Blocks {
    fn new(finds: Finds) -> Blocks {
        let heights: Vec<f32> = match finds {
            Finds::AtFirst => (0..BLOCKS).map(height).collect(),
            _ => vec![40.0; BLOCKS],
        };
        let all = signal(heights.iter().sum::<f32>());
        let heights = Rc::new(RefCell::new(heights));
        let node: NodeRef<kind::Scroll> = NodeRef::new();
        let offset = signal(0.0f32);
        let top = Rc::new(Cell::new((0, 0.0)));
        let draws = Rc::new(Cell::new(0));
        // The block `y` is in, and where that begins.
        fn at(heights: &[f32], y: f32) -> (usize, f32) {
            let mut from = 0.0;
            for (i, h) in heights.iter().enumerate() {
                if y < from + h {
                    return (i, from);
                }
                from += h;
            }
            (heights.len(), from)
        }
        let find = {
            let heights = heights.clone();
            move |y: f32| {
                let mut hs = heights.borrow_mut();
                let (first, _) = at(&hs, y);
                // What shows: the block at the top goes on from its top.
                let mut room = 0.0;
                for (i, h) in hs.iter_mut().enumerate().skip(first) {
                    *h = height(i);
                    room += *h;
                    if room > height(first) + VIEW {
                        break;
                    }
                }
                // A view further up, so that what comes in there is known.
                let (mut shift, mut room) = (0.0, 0.0);
                for i in (0..first).rev() {
                    shift += height(i) - std::mem::replace(&mut hs[i], height(i));
                    room += height(i);
                    if room > VIEW {
                        break;
                    }
                }
                let sum = hs.iter().sum();
                drop(hs);
                all.set_if_changed(sum);
                node.shift_scroll(shift);
            }
        };
        let (in_scroll, in_draw) = (find.clone(), find);
        let (seen, n, hs) = (top.clone(), draws.clone(), heights);
        let s = Session::new(Shot::new(400.0, VIEW), move || {
            div()
                .size(400.0, VIEW)
                .child(
                    canvas(move |cx| {
                        let y = offset.get();
                        n.set(n.get() + 1);
                        if finds == Finds::Drawing {
                            in_draw(y);
                        }
                        let hs = hs.borrow();
                        let (i, from) = at(&hs, y);
                        seen.set((i, y - from));
                        cx.fill(Rect::new(0.0, from - y, 9.0, 9.0), 0.0, Color::WHITE);
                    })
                    .absolute()
                    .top(0.0)
                    .left(0.0)
                    .size(400.0, VIEW),
                )
                .child(
                    scroll()
                        .node_ref(node)
                        .absolute()
                        .top(0.0)
                        .left(0.0)
                        .size(400.0, VIEW)
                        .on_scroll(move |s| {
                            offset.set_if_changed(s.offset);
                            if finds == Finds::OnScroll {
                                in_scroll(s.offset);
                            }
                        })
                        .child(col().w(400.0).h(all).no_shrink()),
                )
        });
        let mut s = s.unwrap();
        s.pointer_move(50.0, 50.0);
        Blocks {
            s,
            node,
            top,
            draws,
        }
    }

    /// How far down the document the top of the view is, as it truly is.
    fn truly(&self) -> f32 {
        let (i, into) = self.top.get();
        (0..i).map(height).sum::<f32>() + into
    }
}

#[test]
fn a_document_of_heights_found_out_coasts_as_one_that_is_known() {
    // How far up it has gone at each frame.
    let run = |finds: Finds| -> Vec<f32> {
        let mut d = Blocks::new(finds);
        let known = finds == Finds::AtFirst;
        let there = (0..1000).map(|i| if known { height(i) } else { 40.0 });
        d.node.scroll_to(there.sum());
        d.s.advance(frames(2));
        let start = d.truly();
        let seen = (0..400).map(|n| {
            match n {
                0..8 => d.s.scroll(0.0, -60.0),
                8 => d.s.scroll_stop(),
                _ => {}
            }
            d.s.advance(frames(1));
            start - d.truly()
        });
        let seen = seen.collect();
        assert!(!d.s.animating(), "it comes to rest");
        seen
    };
    let known = run(Finds::AtFirst);
    let gone = *known.last().unwrap();
    assert!(gone > 2000.0, "past many blocks: {gone}");
    for finds in [Finds::OnScroll, Finds::Drawing] {
        for (n, (a, b)) in known.iter().zip(run(finds)).enumerate() {
            assert!(
                (a - b).abs() < 0.5,
                "{n} frames on it is at {b} rather than {a}"
            );
        }
    }
}

#[test]
fn a_shift_asked_for_as_the_frame_is_made_is_in_that_frame() {
    for finds in [Finds::OnScroll, Finds::Drawing] {
        let mut d = Blocks::new(finds);
        d.node.scroll_to(40.0 * 1000.0);
        d.s.advance(frames(1));
        // At rest after one frame: nothing is left to be put right.
        let there = d.top.get();
        let drawn = d.draws.get();
        d.s.advance(frames(5));
        assert_eq!(d.top.get(), there);
        assert_eq!(d.draws.get(), drawn, "nothing more to draw");
    }
}

#[test]
fn one_that_is_always_shifted_is_drawn_all_the_same() {
    let node: NodeRef<kind::Scroll> = NodeRef::new();
    let told = Rc::new(Cell::new(0));
    let n = told.clone();
    let mut s = Session::new(Shot::new(400.0, VIEW), move || {
        scroll()
            .node_ref(node)
            .size(400.0, VIEW)
            .on_scroll(move |_| {
                n.set(n.get() + 1);
                node.shift_scroll(if n.get() % 2 == 0 { 1.0 } else { -1.0 });
            })
            .child(col().w(400.0).h(5000.0).no_shrink())
    })
    .unwrap();
    node.scroll_to(1000.0);
    let before = told.get();
    s.advance(frames(1));
    assert!(told.get() - before <= 24, "{}", told.get() - before);
}
