//! What the things a user does most cost a frame, counted (`counts`):
//! hovering, scrolling, typing and a list whose items change. Each says
//! what is done again and, as much, that it does not grow with what did
//! not change: a letter typed beside thirty labels costs what it does
//! beside one. A change that makes one of them lay out, shape or make more
//! than it did fails here.

use super::tests::{Rig, numbers};
use crate::counts::{self, Counts};
use crate::input::Mods;
use crate::reactive::{flush, signal};
use crate::style::Color;
use crate::text::TextSystem;
use crate::view::{El, col, for_each, input, kind, list, row, scroll, text};
use xkbcommon::xkb::Keysym;

/// Whether there are fonts to shape and rasterize with: without them a
/// text is never shaped, and the counts of text are left out.
fn fonts() -> bool {
    TextSystem::new().has_fonts()
}

/// Rows of the same label, white and grey when hovered.
fn rows(n: usize) -> impl Iterator<Item = El<kind::Div>> {
    (0..n).map(|_| {
        row()
            .h(30.0)
            .background(Color::WHITE)
            .hover(|l| l.background(Color::hex(0x808080)))
            .child(text("row"))
    })
}

#[test]
fn hovering_is_only_painted() {
    let tint = signal(Color::BLACK);
    let view = col().background(move || tint.get()).children(rows(10));
    let mut r = Rig::new(view, (200.0, 300.0));
    counts::take();
    // Onto a row, onto the next, and off them all.
    for y in [5.0, 35.0, 65.0] {
        r.ui.pointer_move(50.0, y, &mut r.ts);
        r.frame();
    }
    r.ui.pointer_leave();
    r.frame();
    // A color the program changes.
    tint.set(Color::hex(0x202020));
    r.frame();
    assert_eq!(counts::take(), Counts::default(), "only painted");
}

#[test]
fn scrolling_places_again_and_does_nothing_else() {
    let view = col().child(scroll().h(100.0).children(rows(20)));
    let mut r = Rig::new(view, (200.0, 100.0));
    r.ui.pointer_move(50.0, 50.0, &mut r.ts);
    r.frame();
    counts::take();
    r.wheel(0.0, 200.0);
    r.wheel(0.0, -50.0);
    let c = counts::take();
    assert!(c.layouts > 0, "placed again as it moves");
    // Text that moves is drawn with the glyphs it had, wherever it stops.
    assert_eq!(
        Counts { layouts: 0, ..c },
        Counts::default(),
        "nothing measured, shaped, rasterized or made"
    );
}

/// What a letter typed into a field costs, with `labels` beside it.
fn typed(labels: usize, letter: &str) -> Counts {
    let name = signal(String::new());
    let view = col().children((0..labels).map(|_| text("a label"))).child(
        input(name)
            .w(200.0)
            .autofocus()
            .on_change(move |t| name.set(t)),
    );
    let mut r = Rig::new(view, (300.0, 600.0));
    r.ui.keyboard_focus(true);
    r.frame();
    counts::take();
    let sym = Keysym::from_char(letter.chars().next().unwrap());
    r.ui.key(sym, letter, true, Mods::default(), &mut r.ts);
    flush();
    r.frame();
    assert_eq!(name.get(), letter);
    counts::take()
}

#[test]
fn a_letter_typed_shapes_its_line() {
    let c = typed(1, "z");
    assert_eq!((c.layouts, c.nodes, c.reactive), (1, 0, 0), "{c:?}");
    if fonts() {
        assert_eq!(c.shaped, 1, "its one line: {c:?}");
        assert_eq!(c.rasterized, 1, "a z: {c:?}");
        assert!(c.measured > 0, "{c:?}");
    }
    assert_eq!(typed(30, "z"), c, "the labels beside it are not measured");
}

/// A row for each item of `items` (a key and a label), each a box with a
/// label and a color following `marked`.
fn keyed_rows(
    items: crate::Signal<Vec<(usize, &'static str)>>,
    marked: crate::Signal<usize>,
) -> El<kind::Div> {
    col().child(for_each(
        move || items.get(),
        |&(k, _)| k,
        move |(k, label)| {
            row()
                .h(20.0)
                .background(move || {
                    if marked.get() == k {
                        Color::BLACK
                    } else {
                        Color::WHITE
                    }
                })
                .child(text(label))
        },
    ))
}

/// What replacing one of `n` items with another costs.
fn replaced(n: usize) -> Counts {
    let items = signal((0..n).map(|k| (k, "item")).collect());
    let mut r = Rig::new(keyed_rows(items, signal(0)), (200.0, 20.0 * n as f32));
    counts::take();
    items.update(|v| v[1] = (n, "new"));
    r.frame();
    counts::take()
}

#[test]
fn an_item_that_changes_makes_its_row_alone() {
    let c = replaced(4);
    assert_eq!(
        (c.layouts, c.nodes, c.reactive),
        (1, 2, 1),
        "its box and label, and its color's effect: {c:?}"
    );
    if fonts() {
        assert_eq!(c.shaped, 1, "{c:?}");
    }
    assert_eq!(replaced(40), c, "the rows kept are not looked at");

    let items = signal(vec![(0, "zero"), (1, "one"), (2, "two")]);
    let marked = signal(0);
    let mut r = Rig::new(keyed_rows(items, marked), (200.0, 100.0));
    counts::take();
    // What a row reads changes: it is only painted.
    marked.set(2);
    r.frame();
    assert_eq!(counts::take(), Counts::default(), "only painted");
    // The rows put in another order are moved, not made.
    items.update(|v| v.reverse());
    r.frame();
    let c = counts::take();
    assert_eq!(
        Counts { layouts: 0, ..c },
        Counts::default(),
        "only laid out: {c:?}"
    );
}

/// What scrolling a list of `n` items down by the wheel costs, and which
/// rows it made, in turn.
fn list_scrolled(n: usize) -> (Counts, Vec<usize>) {
    let made = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let m = made.clone();
    let view = col().child(
        list(
            numbers(n),
            |&i| i,
            move |&i| {
                m.borrow_mut().push(i);
                row().child(text("item"))
            },
        )
        .row_height(20.0)
        .h(100.0),
    );
    let mut r = Rig::new(view, (200.0, 100.0));
    r.ui.pointer_move(50.0, 50.0, &mut r.ts);
    r.frame();
    counts::take();
    made.borrow_mut().clear();
    r.wheel(0.0, 200.0);
    (counts::take(), made.take())
}

#[test]
fn a_list_scrolled_makes_each_row_that_comes_once() {
    let (c, made) = list_scrolled(1000);
    // It coasts on past the rows that showed and the two made below them.
    assert!(made.len() > 3, "{made:?}");
    assert!(
        made.windows(2).all(|w| w[0] < w[1]),
        "each once, as it comes: {made:?}"
    );
    assert_eq!(
        c.nodes,
        3 * made.len(),
        "a row is the list's box around it, its own and its label: {c:?}"
    );
    if fonts() {
        assert_eq!(c.shaped, made.len(), "{c:?}");
    }
    assert_eq!(
        list_scrolled(100_000),
        (c, made),
        "the items far from what shows are not looked at"
    );
}
