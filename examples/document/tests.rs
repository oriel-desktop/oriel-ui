//! The editor as it is used, in a window that is not there.

use super::*;

struct Rig {
    s: Session<'static>,
    ed: Editor,
    width: Signal<f32>,
}

const HIGH: f32 = 600.0;

impl Rig {
    fn new(doc: Doc) -> Rig {
        let mut made = None;
        let mut s = Session::new(Shot::new(1000.0, HIGH), || {
            let ed = Editor::new(doc);
            let width = signal(800.0);
            made = Some((ed.clone(), width));
            col().w(width).h(HIGH).child(ed.view())
        })
        .unwrap();
        s.keyboard_focus(true);
        let (ed, width) = made.unwrap();
        s.advance(frames(2));
        Rig { s, ed, width }
    }

    fn step(&mut self, n: u64) {
        self.s.advance(frames(n));
    }

    fn texts(&self) -> Vec<String> {
        self.ed.with(|s| {
            (0..s.doc.len())
                .map(|i| s.doc.get(i).text().to_owned())
                .collect()
        })
    }

    fn copied(&self) -> String {
        markdown::text(&self.ed.with(|s| s.doc.copied()))
    }

    fn put(&mut self, i: usize, at: usize) {
        let pos = self.ed.with(|s| Pos {
            block: s.doc.get(i).id,
            at,
        });
        self.ed.place(pos, false);
        self.step(2);
    }

    fn head(&self) -> (usize, usize) {
        self.ed.with(|s| {
            let head = s.doc.selection().head;
            (s.doc.index_of(head.block).unwrap(), head.at)
        })
    }

    /// Where the cursor is in the window, from its top.
    fn caret(&self) -> Rect {
        self.ed.with(|s| {
            let left = (s.size.x - s.layout.width()) / 2.0;
            s.caret().moved(Vec2::new(left, PAD - s.offset))
        })
    }

    fn key(&mut self, sym: Keysym) {
        self.s.key(sym, Mods::default());
        self.step(1);
    }

    fn ctrl(&mut self, sym: Keysym) {
        let mods = Mods {
            ctrl: true,
            ..Mods::default()
        };
        self.s.key(sym, mods);
        self.step(1);
    }

    /// How far down the document the top of what shows is, all of it being
    /// known: block and place as each frame drew it since it was last asked.
    fn drawn(&self) -> Vec<f32> {
        let (drawn, doc) = self.ed.with(|s| {
            let drawn = std::mem::take(&mut s.drawn);
            let blocks = (0..s.doc.len()).map(|i| s.doc.get(i));
            let doc: Vec<_> = blocks.map(|b| (b.kind, b.says.clone())).collect();
            (drawn, doc)
        });
        let doc = Doc::new(doc);
        let width = self.ed.with(|s| s.layout.width());
        let mut layout = Layout::new(&doc, width);
        (0..doc.len()).for_each(|i| drop(layout.text(&doc, i)));
        let tops = drawn.iter().map(|&(i, into)| layout.top(&doc, i) + into);
        tops.collect()
    }
}

fn frames(n: u64) -> Duration {
    Duration::from_millis(16 * n)
}

fn lines(lines: &[&str]) -> Doc {
    Doc::new(markdown::lines(&lines.join("\n")))
}

#[test]
fn it_is_written_in() {
    let mut r = Rig::new(lines(&["one", "two"]));
    r.put(0, 3);
    r.s.type_text(" more");
    r.key(Keysym::Return);
    r.s.type_text("# head");
    assert_eq!(r.texts(), ["one more", "head", "two"]);
    r.ctrl(Keysym::z);
    r.ctrl(Keysym::z);
    assert_eq!(r.texts(), ["one more", "# ", "two"], "a heading no more");
    for _ in 0..9 {
        r.ctrl(Keysym::z);
    }
    assert_eq!(r.texts(), ["one", "two"]);
    r.put(1, 0);
    r.key(Keysym::BackSpace);
    assert_eq!((r.texts(), r.head()), (vec!["onetwo".to_owned()], (0, 3)));
}

#[test]
fn the_cursor_goes_from_block_to_block() {
    let mut r = Rig::new(lines(&["one", "a longer one", "x"]));
    r.put(0, 3);
    r.key(Keysym::Right);
    assert_eq!(r.head(), (1, 0));
    r.key(Keysym::Left);
    assert_eq!(r.head(), (0, 3));
    r.put(1, 8);
    // Where it is across is kept to, though a block is shorter than that.
    r.key(Keysym::Down);
    assert_eq!(r.head(), (2, 1));
    r.key(Keysym::Up);
    assert_eq!(r.head(), (1, 8));
    r.key(Keysym::Up);
    r.key(Keysym::Up);
    assert_eq!(r.head(), (0, 0));
    r.ctrl(Keysym::End);
    assert_eq!(r.head(), (2, 1));
    r.ctrl(Keysym::Left);
    r.ctrl(Keysym::Left);
    assert_eq!(r.head(), (1, 12), "from the first word to the block before");
}

#[test]
fn blocks_are_selected_across_by_the_mouse() {
    let mut r = Rig::new(lines(&["first block", "second block", "third block"]));
    r.put(0, 6);
    let a = r.caret();
    r.put(2, 5);
    let b = r.caret();
    r.s.pointer_move(a.x, a.y + 5.0);
    r.s.press(Button::Left);
    r.s.pointer_move(b.x, b.y + 5.0);
    r.s.release(Button::Left);
    assert_eq!(r.copied(), "block\n\nsecond block\n\nthird");
    r.s.pointer_move(300.0, 300.0);
    assert_eq!(r.copied(), "block\n\nsecond block\n\nthird", "it is over");
    r.ctrl(Keysym::c);
    assert_eq!(r.s.clipboard(), "block\n\nsecond block\n\nthird");
    r.s.type_text("X");
    assert_eq!(r.texts(), ["first X block"]);
    r.ctrl(Keysym::v);
    r.step(2);
    assert_eq!(r.texts(), ["first Xblock", "second block", "third block"]);
    // By words, the other way.
    r.put(1, 8);
    let c = r.caret();
    for _ in 0..2 {
        r.s.pointer_move(c.x + 2.0, c.y + 5.0);
        r.s.press(Button::Left);
        r.s.release(Button::Left);
    }
    assert_eq!(r.copied(), "block");
}

#[test]
fn it_scrolls_as_it_is_selected_out_of_view() {
    let mut r = Rig::new(crate::made_up(300));
    r.s.pointer_move(300.0, 300.0);
    r.s.press(Button::Left);
    r.s.pointer_move(300.0, HIGH + 60.0);
    r.step(60);
    let (i, _) = r.head();
    assert!(i > 12, "{i}");
    let there = r.ed.with(|s| s.offset);
    assert!(there > 600.0, "{there}");
    r.s.release(Button::Left);
    r.step(30);
    assert_eq!(r.ed.with(|s| s.offset), there, "until it is let go");
}

#[test]
fn an_input_method_writes_into_the_block_with_the_cursor() {
    let mut r = Rig::new(lines(&["前后", "other"]));
    r.put(0, 3);
    let before = r.caret();
    r.s.ime(Some(("ni hao", 6, 6)), None, (0, 0));
    r.step(1);
    let context = r.s.ime_context().unwrap();
    assert_eq!(
        context.surrounding.unwrap().text,
        "前后",
        "not what is composed"
    );
    assert!(r.caret().x > before.x + 20.0, "the cursor is after it");
    assert_eq!(r.texts()[0], "前后");
    r.s.ime(None, Some("你好"), (0, 0));
    r.step(1);
    assert_eq!((r.texts()[0].as_str(), r.head()), ("前你好后", (0, 9)));
    r.ctrl(Keysym::z);
    assert_eq!(r.texts()[0], "前后", "undone at once");
    // Another block: what was composed in the one before is gone.
    r.s.ime(Some(("x", 1, 1)), None, (0, 0));
    r.put(1, 2);
    assert!(r.ed.with(|s| s.preedit.is_none()));
    let text = r.ed.with(|s| s.layout.text(&s.doc, 0).0);
    assert_eq!(text.text(), "前后", "nor is it drawn any more");
    r.s.ime(None, Some("字"), (0, 0));
    assert_eq!(r.texts(), ["前后", "ot字her"]);
    // In place of what is selected, of several blocks.
    r.put(0, 3);
    r.ed.place(r.ed.with(|s| s.doc.end()), true);
    r.step(1);
    r.s.ime(Some(("w", 1, 1)), None, (0, 0));
    assert_eq!(r.texts(), ["前"]);
    r.s.ime(None, Some("我"), (0, 0));
    assert_eq!(r.texts(), ["前我"]);
    // Bytes deleted about the cursor.
    r.s.ime(None, Some("们"), (3, 0));
    assert_eq!(r.texts(), ["前们"]);
}

#[test]
fn what_is_composed_is_where_the_mouse_finds_the_text_after_it() {
    let mut r = Rig::new(lines(&["abcdef"]));
    r.put(0, 6);
    let end = r.caret();
    r.put(0, 3);
    r.s.ime(Some(("wwww", 4, 4)), None, (0, 0));
    r.step(1);
    let moved = r.caret().x;
    r.put(0, 3);
    let (after, _) = r.ed.with(|s| {
        s.layout.compose(Some((
            s.doc.selection().head,
            Preedit {
                text: "wwww".into(),
                cursor: Some(4..4),
            },
            Marks::default(),
        )));
        let p = s.point(Vec2::new(moved + 1.0, end.y + 5.0));
        s.layout.hit(&s.doc, p)
    });
    assert_eq!(after.at, 3);
}

/// Where the top of what shows is, at each frame of a fling up from
/// the middle of a long document, as `keeps` has it.
fn flung(keeps: Keeps) -> Vec<f32> {
    let mut r = Rig::new(crate::made_up(4000));
    r.ed.keeps(keeps);
    let middle = r.ed.with(|s| s.layout.top(&s.doc, 2000));
    r.ed.scroll.scroll_to(middle);
    r.step(60);
    r.s.pointer_move(300.0, 300.0);
    r.ed.with(|s| s.drawn.clear());
    let mut at = Vec::new();
    for n in 0..500 {
        match n {
            0..8 => r.s.scroll(0.0, -60.0),
            8 => r.s.scroll_stop(),
            _ => {}
        }
        r.step(1);
        // The last drawn is what the frame shows.
        let last = r.ed.with(|s| {
            let last = s.drawn.last().copied();
            s.drawn.clear();
            s.drawn.extend(last);
            last
        });
        at.push(last);
    }
    r.ed.with(|s| s.drawn = at.into_iter().flatten().collect());
    let at = r.drawn();
    at.iter().map(|y| y - at[0]).collect()
}

/// A fling goes on alike whatever comes into view, as one through blocks all
/// of one height would.
#[test]
fn a_fling_up_is_smooth_through_what_was_not_known() {
    let steps = |at: &[f32]| -> Vec<f32> { at.windows(2).map(|w| w[1] - w[0]).collect() };
    let shifting = flung(Keeps::Shifting);
    let gone = -shifting.last().unwrap();
    assert!(gone > 2000.0, "{gone}");
    let by = steps(&shifting);
    // Once it coasts it slows down, and never jumps or turns round.
    for (n, w) in by[12..].windows(2).enumerate() {
        assert!(w[0] <= 0.6 && w[1] <= 0.6, "frame {n}: {w:?}");
        assert!((w[1] - w[0]).abs() < 6.0, "frame {n}: {w:?}");
    }
    // What the others come to, which says that this does see it.
    let worst = |by: &[f32]| {
        by.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max)
    };
    let nothing = flung(Keeps::Nothing);
    assert!(worst(&steps(&nothing)[12..]) > 20.0, "it jumps");
    let scrolling = flung(Keeps::Scrolling);
    let went = -scrolling.last().unwrap();
    assert!(went < gone * 0.6, "it is stopped short: {went} of {gone}");
}

#[test]
fn a_column_of_another_width_has_the_same_at_its_top() {
    let mut r = Rig::new(crate::made_up(4000));
    let middle = r.ed.with(|s| s.layout.top(&s.doc, 2000));
    r.ed.scroll.scroll_to(middle + 100.0);
    r.step(60);
    let top = |r: &Rig| r.ed.with(|s| *s.drawn.last().unwrap());
    let (before, _) = top(&r);
    r.ed.with(|s| s.drawn.clear());
    for w in [760.0, 640.0, 500.0, 360.0, 900.0, 800.0] {
        r.width.set(w);
        r.step(1);
        // From the frame it is of that width on, not some frames later.
        assert_eq!(top(&r).0, before, "{w}");
    }
    r.step(30);
    assert_eq!(top(&r).0, before);
    assert!(
        r.ed.with(|s| s.layout.shaped) < 400,
        "only what is near is laid out"
    );
}

#[test]
fn as_far_into_a_long_block_is_as_far_into_it_at_another_width() {
    let long = "a word and another ".repeat(400);
    let mut r = Rig::new(lines(&["first", &long, "last"]));
    r.ed.scroll.scroll_to(1200.0);
    r.step(5);
    let part = |r: &Rig| {
        r.ed.with(|s| {
            let (i, into) = *s.drawn.last().unwrap();
            assert_eq!(i, 1);
            into / (s.layout.bottom(&s.doc, 1) - s.layout.top(&s.doc, 1))
        })
    };
    let before = part(&r);
    for w in [500.0, 300.0, 800.0] {
        r.width.set(w);
        r.step(2);
        let now = part(&r);
        assert!((now - before).abs() < 0.02, "{w}: {now} from {before}");
    }
}

#[test]
fn what_is_far_off_is_let_go_of() {
    let mut r = Rig::new(crate::made_up(4000));
    for n in 0..40 {
        r.ed.scroll.scroll_to(n as f32 * 4000.0);
        r.step(1);
    }
    let (kept, shaped) = r.ed.with(|s| (s.layout.kept(), s.layout.shaped));
    assert!(shaped > 700, "{shaped}");
    assert!(kept < 600, "{kept}");
}

#[test]
fn what_comes_in_above_moves_nothing() {
    let mut r = Rig::new(crate::made_up(1000));
    r.put(500, 2);
    r.step(60);
    let there = r.caret();
    for _ in 0..20 {
        r.ed.arrive();
        r.step(1);
        let now = r.caret();
        assert!((now.y - there.y).abs() < 0.6, "{now:?} from {there:?}");
    }
    assert_eq!(r.head(), (520, 2));
    // The cursor far off, what is at the top of what shows stays there.
    r.ed.scroll
        .scroll_to(r.ed.with(|s| s.layout.top(&s.doc, 300)));
    r.step(60);
    let top = r.ed.with(|s| *s.drawn.last().unwrap());
    r.ed.arrive();
    r.step(2);
    let now = r.ed.with(|s| *s.drawn.last().unwrap());
    assert_eq!(now.0, top.0 + 1);
    assert!((now.1 - top.1).abs() < 0.6);
}

#[test]
fn the_cursor_is_followed_out_of_view_and_to_the_end() {
    let mut r = Rig::new(crate::made_up(3000));
    r.ctrl(Keysym::End);
    r.step(30);
    let c = r.caret();
    assert!(c.y > 0.0 && c.y + c.h < HIGH, "{c:?}");
    assert_eq!(r.head().0, r.ed.with(|s| s.doc.len()) - 1);
    for _ in 0..80 {
        r.key(Keysym::Up);
        let c = r.caret();
        assert!(c.y >= 0.0 && c.y + c.h <= HIGH, "{c:?}");
    }
    r.ctrl(Keysym::Home);
    r.step(30);
    assert_eq!(r.caret().y as i32 / 100, 0);
    for _ in 0..60 {
        r.key(Keysym::Return);
        let c = r.caret();
        assert!(c.y >= 0.0 && c.y + c.h <= HIGH, "{c:?}");
    }
}

#[test]
fn nothing_is_drawn_while_nothing_happens() {
    let mut r = Rig::new(crate::made_up(1000));
    r.step(60);
    r.ed.with(|s| s.drawn.clear());
    r.step(200);
    // The cursor blinks on a canvas of its own.
    assert_eq!(r.ed.with(|s| s.drawn.len()), 0);
}

#[test]
fn the_bar_is_taken_before_the_text_under_it() {
    let mut r = Rig::new(crate::made_up(1000));
    r.s.pointer_move(300.0, 300.0);
    r.s.scroll(0.0, 30.0);
    r.s.scroll_stop();
    r.step(10);
    r.s.pointer_move(797.0, 300.0);
    r.step(2);
    r.s.press(Button::Left);
    r.s.pointer_move(797.0, HIGH);
    r.step(2);
    assert!(r.ed.with(|s| s.selecting.is_none()));
    let (at, all) = r.ed.with(|s| (s.offset, s.height()));
    assert!(at > all - HIGH - 1.0, "at its end: {at} of {all}");
    r.s.pointer_move(797.0, 0.0);
    r.step(2);
    assert_eq!(r.ed.with(|s| s.offset), 0.0);
}

impl Rig {
    /// Each block as Markdown has it.
    fn written(&self) -> Vec<String> {
        let blocks: Vec<_> = self.ed.with(|s| {
            let blocks = (0..s.doc.len()).map(|i| s.doc.get(i));
            blocks.map(|b| (b.kind, b.says.clone())).collect()
        });
        let lines = blocks.iter().map(|(k, r)| markdown::to_markdown(*k, r));
        lines.collect()
    }

    fn select(&mut self, a: (usize, usize), b: (usize, usize)) {
        self.put(a.0, a.1);
        let head = self.ed.with(|s| Pos {
            block: s.doc.get(b.0).id,
            at: b.1,
        });
        self.ed.place(head, true);
        self.step(1);
    }
}

#[test]
fn it_is_marked_with_the_keys_and_as_it_is_typed() {
    let mut r = Rig::new(lines(&["one two", "three"]));
    r.select((0, 4), (1, 2));
    r.ctrl(Keysym::b);
    assert_eq!(r.written(), ["one **two**", "**th**ree"]);
    r.ctrl(Keysym::i);
    r.ctrl(Keysym::b);
    assert_eq!(r.written(), ["one *two*", "*th*ree"]);
    r.ctrl(Keysym::z);
    assert_eq!(r.written(), ["one ***two***", "***th***ree"]);
    r.put(1, 5);
    r.ctrl(Keysym::e);
    r.s.type_text("x");
    r.ctrl(Keysym::e);
    r.s.type_text(" **b** y");
    assert_eq!(r.written()[1], "***th***ree`x` **b** y");
    let shift = Mods {
        ctrl: true,
        shift: true,
        ..Mods::default()
    };
    r.select((0, 0), (0, 3));
    r.s.key(Keysym::X, shift);
    assert_eq!(r.written()[0], "~~one~~ ***two***");
}

#[test]
fn what_is_copied_keeps_how_it_is_marked() {
    // A space that is bold is not something Markdown can say.
    let mut r = Rig::new(lines(&["# A *title*", "x **bold** `c` [l](http://u)", ""]));
    r.select((0, 2), (1, 2));
    r.ctrl(Keysym::b);
    r.select((1, 1), (1, 2));
    r.ctrl(Keysym::b);
    let before =
        r.ed.with(|s| (s.doc.get(0).says.clone(), s.doc.get(1).says.clone()));
    let end = r.ed.with(|s| s.doc.get(1).says.len());
    r.select((0, 0), (1, end));
    r.ctrl(Keysym::c);
    let offer = r.s.clipboard_offer().unwrap();
    assert!(offer.has(&Mime::HTML));
    r.put(2, 0);
    r.ctrl(Keysym::v);
    r.step(2);
    let after =
        r.ed.with(|s| (s.doc.get(2).says.clone(), s.doc.get(3).says.clone()));
    assert_eq!(after, before);
    assert_eq!(r.ed.with(|s| s.doc.get(2).kind), Kind::Heading(1));
    // From another program it is Markdown, and in code only what it says.
    r.s.set_clipboard("**b**\n## h");
    let last = r.ed.with(|s| s.doc.end());
    r.ed.place(last, false);
    r.key(Keysym::Return);
    r.ctrl(Keysym::v);
    r.step(2);
    let written = r.written();
    assert_eq!(written[written.len() - 2..], ["**b**", "## h"]);
    let mut r = Rig::new(lines(&["`ab`", "x **y**"]));
    r.select((1, 0), (1, 3));
    r.ctrl(Keysym::c);
    r.put(0, 1);
    r.ctrl(Keysym::v);
    r.step(2);
    assert_eq!(r.written()[0], "`ax **y**b`", "of the editor's own as well");
    let mut r = Rig::new(lines(&["`ab`"]));
    r.put(0, 1);
    r.s.set_clipboard("**b**\n## h");
    r.ctrl(Keysym::v);
    r.step(2);
    assert_eq!(r.written(), ["`a**b** ## hb`"]);
}

#[test]
fn a_link_is_asked_for_and_changed() {
    let mut r = Rig::new(lines(&["go to it", "[here](http://a) on"]));
    r.put(0, 0);
    r.ctrl(Keysym::k);
    assert!(
        !r.ed.linking.get_untracked(),
        "there is nothing to lead anywhere"
    );
    r.select((0, 3), (0, 5));
    r.ctrl(Keysym::k);
    assert!(r.ed.linking.get_untracked());
    let at = r.ed.at.get_untracked();
    r.ed.link(" http://b ");
    r.step(1);
    assert_eq!(r.written()[0], "go [to](http://b) it");
    assert!(!r.ed.linking.get_untracked());
    r.put(0, 3);
    let c = r.caret();
    assert_eq!((at.x, at.y), (c.x, c.y), "it was brought out there");
    // All of one, from anywhere in it; and taken away.
    r.put(1, 2);
    r.ctrl(Keysym::k);
    assert_eq!(r.ed.address.get_untracked(), "http://a");
    r.ed.link("");
    assert_eq!(r.written()[1], "here on");
    // Out of view it is still brought out in it.
    let mut r = Rig::new(crate::made_up(300));
    r.select((0, 0), (0, 3));
    r.ed.scroll.scroll_to(3000.0);
    r.step(2);
    r.ctrl(Keysym::k);
    let at = r.ed.at.get_untracked();
    assert!(at.y >= 0.0 && at.y + at.h <= HIGH, "{at:?}");
}

#[test]
fn only_what_is_on_the_web_is_followed() {
    // (Neither is started: there is nothing to see but that it does not
    // select.)
    let mut r = Rig::new(lines(&["[here](file:///etc/passwd) on"]));
    r.put(0, 6);
    let before = r.head();
    r.put(0, 2);
    let c = r.caret();
    r.put(0, 6);
    let pos =
        r.ed.with(|s| s.layout.hit(&s.doc, s.point(Vec2::new(c.x, c.y + 5.0))).0);
    assert!(r.ed.with(|s| s.doc.link_at(pos)).is_some());
    let press = PointerButton {
        pos: Vec2::new(c.x, c.y + 5.0),
        local: Vec2::new(c.x, c.y + 5.0),
        bounds: Rect::default(),
        button: Button::Left,
        count: 1,
        mods: Mods {
            ctrl: true,
            ..Mods::default()
        },
        device: Device::Mouse,
    };
    assert!(!r.ed.pressed(&press), "the press is not for selecting");
    assert_eq!(r.head(), before);
}

#[test]
fn a_line_is_as_high_whatever_is_on_it() {
    let mut r = Rig::new(lines(&[
        "plain text",
        "**bold** *italic* `code` ~~gone~~ [link](u) 中文 😀",
        "`code`",
        "😀",
        "**`bold code`** 😀 中",
        "",
    ]));
    let high = |r: &mut Rig, i: usize| {
        r.ed.with(|s| s.layout.bottom(&s.doc, i) - s.layout.top(&s.doc, i))
    };
    let plain = high(&mut r, 0);
    for i in 1..6 {
        assert_eq!(high(&mut r, i), plain, "{i}");
    }
    // Nor does it change as it is typed, or composed.
    r.put(0, 5);
    r.s.type_text(" `code` ");
    r.s.ime(Some(("😀中", 7, 7)), None, (0, 0));
    r.step(1);
    assert_eq!(high(&mut r, 0), plain);
}

#[test]
fn each_run_is_drawn_as_it_is_marked() {
    let mut r = Rig::new(lines(&["plain **bold** [link](u) `code`"]));
    let (text, looks) =
        r.ed.with(|s| (s.layout.text(&s.doc, 0).0, s.layout.looks(&s.doc, 0)));
    // One more than there is anything of, which says how high lines are.
    assert_eq!(text.run_count(), looks.runs.len() + 1);
    let boxes = text.run_boxes();
    assert_eq!(boxes.len(), looks.runs.len());
    for ((run, at), (range, _)) in boxes.iter().zip(&looks.runs) {
        let (hit, _) = text.hit((at.x + 1.0, at.y + 5.0));
        assert!(
            range.contains(&hit),
            "run {run} at {at:?} is {hit}, not in {range:?}"
        );
        let says = &text.text()[range.clone()];
        let color = match says {
            "link" => ACCENT,
            "code" => CODE,
            _ => INK,
        };
        let drawn = paints(&looks, false)[*run].clone();
        assert_eq!(
            (drawn.color, drawn.underline),
            (color, says == "link"),
            "{says}"
        );
    }
    r.step(1);
}

#[test]
fn what_is_composed_is_marked_as_what_is_typed_there() {
    let mut r = Rig::new(lines(&["**bold** plain"]));
    r.put(0, 4);
    r.s.ime(Some(("x", 1, 1)), None, (0, 0));
    r.step(1);
    let bold = |r: &Rig| -> Vec<String> {
        let (looks, text) =
            r.ed.with(|s| (s.layout.looks(&s.doc, 0), s.layout.text(&s.doc, 0).0));
        let runs = looks.runs.iter().filter(|(_, m)| m.bold);
        runs.map(|(range, _)| text.text()[range.clone()].to_owned())
            .collect()
    };
    assert_eq!(bold(&r), ["boldx"]);
    r.s.ime(None, Some("字"), (0, 0));
    assert_eq!(r.written(), ["**bold字** plain"]);
    // With it turned off first.
    r.ctrl(Keysym::b);
    r.step(1);
    r.s.ime(Some(("y", 1, 1)), None, (0, 0));
    r.step(1);
    assert_eq!(bold(&r), ["bold字"]);
    r.s.ime(None, Some("文"), (0, 0));
    assert_eq!(r.written(), ["**bold字**文 plain"]);
}

const TABLE: [&str; 6] = [
    "above",
    "| a | b | c |",
    "|---|:-:|--:|",
    "| d | e | f |",
    "| g | h | i |",
    "below",
];

impl Rig {
    fn bounds(&self, i: usize) -> Rect {
        self.ed.with(|s| {
            let left = (s.size.x - s.layout.width()) / 2.0;
            let r = s.layout.bounds(&s.doc, i);
            r.moved(Vec2::new(left, PAD - s.offset))
        })
    }

    fn press(&mut self, i: usize) {
        let r = self.bounds(i);
        self.s.pointer_move(r.x + r.w / 2.0, r.y + r.h / 2.0);
        self.s.press(Button::Left);
    }

    fn alt(&mut self, sym: Keysym) {
        let mods = Mods {
            alt: true,
            shift: true,
            ..Mods::default()
        };
        self.s.key(sym, mods);
        self.step(1);
    }
}

#[test]
fn cells_are_beside_one_another_and_as_high_as_the_highest() {
    let mut r = Rig::new(lines(&TABLE));
    let above = r.bounds(0);
    for row in 0..3 {
        let cells: Vec<Rect> = (0..3).map(|c| r.bounds(1 + row * 3 + c)).collect();
        for (c, b) in cells.iter().enumerate() {
            assert_eq!((b.y, b.w, b.h), (cells[0].y, above.w / 3.0, cells[0].h));
            assert_eq!(b.x, above.x + c as f32 * b.w);
        }
        let top = if row == 0 {
            above.y + above.h
        } else {
            r.bounds(row * 3).y + r.bounds(row * 3).h
        };
        assert_eq!(cells[0].y, top, "one row under another");
    }
    let (row, below) = (r.bounds(4), r.bounds(10));
    // Into one that then has to be higher, and all of its row with it.
    r.put(5, 1);
    r.s.type_text(&" more words".repeat(8));
    r.step(1);
    let now = r.bounds(4);
    assert!(now.h >= row.h + 2.0 * 26.0, "{now:?}");
    assert_eq!(r.bounds(6).h, now.h);
    assert_eq!(r.bounds(10).y - below.y, now.h - row.h);
    // As they are set, and the first row bold.
    let x = |r: &Rig, i: usize| {
        let (text, at) = r.ed.with(|s| s.layout.text(&s.doc, i));
        let ink = text.run_boxes()[0].1;
        let cell = r.ed.with(|s| s.layout.bounds(&s.doc, i));
        (
            at.x + ink.x - cell.x,
            cell.x + cell.w - at.x - ink.x - ink.w,
        )
    };
    let (a, g, i, h) = (x(&r, 1), x(&r, 7), x(&r, 9), x(&r, 8));
    assert!(
        g.0 < 10.0 && i.1 < 10.0 && (h.0 - h.1).abs() < 2.0,
        "{g:?} {h:?} {i:?}"
    );
    assert!(a.1 < g.1 + 40.0);
    let wide = |r: &Rig, i: usize| r.ed.with(|s| s.layout.text(&s.doc, i).0.size().x);
    let mut plain = Rig::new(lines(&["| mmmm |", "|---|", "| mmmm |"]));
    plain.step(1);
    assert!(wide(&plain, 0) > wide(&plain, 1), "a head is bold");
}

#[test]
fn the_cursor_goes_up_and_down_through_a_table() {
    let mut r = Rig::new(lines(&TABLE));
    // Where it is across says which cell it comes into.
    for (i, want) in [(1, 1), (2, 2), (3, 3)] {
        r.put(i, 1);
        for k in 1..3 {
            r.key(Keysym::Down);
            assert_eq!(r.head().0, want + 3 * k);
        }
        r.key(Keysym::Down);
        assert_eq!(r.head().0, 10);
        r.key(Keysym::Up);
        assert_eq!(r.head().0, want + 6, "and back, from what is shorter");
    }
    r.put(3, 1);
    r.key(Keysym::Up);
    assert_eq!(r.head().0, 0);
    // Along, from one to the next.
    r.put(1, 1);
    r.key(Keysym::Right);
    assert_eq!(r.head(), (2, 0));
    r.key(Keysym::Left);
    assert_eq!(r.head(), (1, 1));
    // In one of several lines first through those.
    let mut r = Rig::new(lines(&["| a | b |", "|---|---|", "| c | d |"]));
    r.put(0, 1);
    r.s.type_text(&" words".repeat(30));
    r.put(0, 2);
    r.key(Keysym::Down);
    assert_eq!(r.head().0, 0);
    r.put(1, 0);
    r.key(Keysym::Down);
    assert_eq!(r.head().0, 3);
    // There is nothing above the first: it stays in its cell.
    r.put(1, 1);
    r.key(Keysym::Up);
    assert_eq!(r.head(), (1, 0));
}

#[test]
fn cells_are_selected_by_the_mouse() {
    let mut r = Rig::new(lines(&TABLE));
    r.press(4);
    let to = r.bounds(9);
    r.s.pointer_move(to.x + 5.0, to.y + 5.0);
    r.s.release(Button::Left);
    assert_eq!(
        r.copied(),
        "| d | e | f |\n| --- | :-: | --: |\n| g | h | i |"
    );
    r.ctrl(Keysym::c);
    r.key(Keysym::Delete);
    let text = |r: &Rig, i: usize| r.texts()[i].clone();
    assert_eq!(
        (text(&r, 4), text(&r, 9), text(&r, 1)),
        ("".into(), "".into(), "a".into())
    );
    r.ctrl(Keysym::z);
    r.put(1, 0);
    r.ctrl(Keysym::v);
    r.step(2);
    assert_eq!(r.texts()[1..7], ["d", "e", "f", "g", "h", "i"]);
    // Down out of it, all of it.
    r.press(5);
    let to = r.bounds(10);
    r.s.pointer_move(to.x + to.w - 5.0, to.y + 10.0);
    r.s.release(Button::Left);
    assert!((1..10).all(|i| r.ed.with(|s| s.doc.cell_selected(i))));
    // In one, what it says.
    r.put(4, 0);
    let a = r.caret();
    r.s.pointer_move(a.x, a.y + 5.0);
    r.s.press(Button::Left);
    r.s.pointer_move(a.x + 60.0, a.y + 5.0);
    r.s.release(Button::Left);
    assert_eq!(r.copied(), "g");
    assert!(!r.ed.with(|s| s.doc.cell_selected(4)));
}

#[test]
fn the_keys_of_a_table_do_nothing_out_of_one() {
    let mut r = Rig::new(lines(&TABLE));
    r.put(5, 0);
    r.alt(Keysym::Down);
    r.alt(Keysym::Right);
    assert_eq!(r.ed.with(|s| s.doc.len()), 2 + 4 * 4);
    r.alt(Keysym::Delete);
    r.alt(Keysym::BackSpace);
    assert_eq!(r.ed.with(|s| s.doc.len()), 2 + 3 * 3);
    r.alt(Keysym::A);
    let set = r.ed.with(|s| markdown::text(&s.doc.copied()));
    assert_eq!(set, "");
    r.key(Keysym::Tab);
    assert!(r.ed.with(|s| s.doc.here().is_some()));
    let before = r.texts();
    r.put(0, 0);
    for k in [
        Keysym::Down,
        Keysym::Right,
        Keysym::Delete,
        Keysym::BackSpace,
    ] {
        r.alt(k);
    }
    assert_eq!(r.texts(), before);
}

#[test]
fn an_input_method_writes_into_a_cell() {
    let mut r = Rig::new(lines(&TABLE));
    r.put(6, 1);
    let before = r.caret();
    let cell = r.bounds(6);
    r.s.ime(Some(("zi", 2, 2)), None, (0, 0));
    r.step(1);
    let context = r.s.ime_context().unwrap();
    assert_eq!(context.surrounding.unwrap().text, "f");
    let at = context.cursor_rect;
    assert!(
        at.x > cell.x && at.x < cell.x + cell.w,
        "{at:?} in {cell:?}"
    );
    assert!((at.y - before.y).abs() < 1.0);
    r.s.ime(None, Some("字"), (0, 0));
    assert_eq!(r.texts()[6], "f字");
    // Over several cells, into the first of them.
    r.put(4, 0);
    let last = r.ed.with(|s| s.doc.start_of(8));
    r.ed.place(last, true);
    r.step(1);
    r.s.ime(Some(("w", 1, 1)), None, (0, 0));
    r.s.ime(None, Some("我"), (0, 0));
    assert_eq!(r.texts()[4..10], ["我", "", "f字", "", "", "i"]);
}

/// Whatever was done, all of it is where it would be had it been opened so.
#[test]
fn heights_come_to_what_they_would_afresh() {
    for seed in 1..7u64 {
        let mut rng = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut up_to = |n: usize| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng % n as u64) as usize
        };
        let mut r = Rig::new(crate::made_up(30));
        for _ in 0..25 {
            let i = up_to(r.ed.with(|s| s.doc.len()));
            r.put(i, 0);
            match up_to(9) {
                0 => r.s.type_text(&"words and more ".repeat(up_to(12))),
                1 => r.alt(Keysym::Down),
                2 => r.alt(Keysym::Right),
                3 => r.alt(Keysym::BackSpace),
                4 => r.alt(Keysym::Delete),
                5 => r.ctrl(Keysym::z),
                6 => r.key(Keysym::Return),
                7 => {
                    let to =
                        r.ed.with(|s| s.doc.end_of((i + up_to(8)).min(s.doc.len() - 1)));
                    r.ed.place(to, true);
                    r.key(Keysym::BackSpace);
                }
                _ => {
                    let text = "x\n| p | q |\n|---|---|\n| a long one to wrap about | s |";
                    r.ed.put(markdown::lines(text));
                }
            }
            r.step(1);
            r.ed.with(|s| s.doc.check());
        }
        let (kept, new) = afresh(&r);
        assert_eq!(kept, new, "{seed}");
    }
}

#[test]
fn what_was_not_laid_out_is_taken_to_be_about_as_high() {
    // What is far off and only guessed at is never some other block's.
    for seed in 0..12usize {
        let mut r = Rig::new(crate::made_up(400));
        let far = 40;
        let i = (far..far + 60).find(|&i| r.ed.with(|s| s.doc.cell(i).is_some()));
        r.put(i.unwrap() + seed % 3, 0);
        match seed % 4 {
            0 => r.alt(Keysym::Right),
            1 => r.alt(Keysym::Delete),
            2 => r.alt(Keysym::Down),
            _ => r.alt(Keysym::BackSpace),
        }
        r.step(1);
        let (total, fresh) = r.ed.with(|s| {
            let mut new = Layout::new(&s.doc, s.layout.width());
            (0..s.doc.len()).for_each(|i| drop(new.text(&s.doc, i)));
            (s.layout.total(), new.total())
        });
        assert!(
            (total / fresh - 1.0).abs() < 0.15,
            "{seed}: {total} for {fresh}"
        );
    }
}

/// How each block is laid out, and how it is from nothing.
fn afresh(r: &Rig) -> (Vec<Rect>, Vec<Rect>) {
    r.ed.with(|s| {
        let State { layout, doc, .. } = s;
        let all = |l: &mut Layout| -> Vec<Rect> {
            (0..doc.len()).for_each(|i| drop(l.text(doc, i)));
            (0..doc.len()).map(|i| l.bounds(doc, i)).collect()
        };
        let mut new = Layout::new(doc, layout.width());
        (all(layout), all(&mut new))
    })
}

#[test]
fn at_another_width_all_is_broken_into_lines_again() {
    let mut r = Rig::new(crate::made_up(20));
    for w in [400.0, 620.0, 300.0, 800.0] {
        r.width.set(w);
        r.step(2);
        let (kept, new) = afresh(&r);
        assert_eq!(kept, new, "{w}");
    }
}

#[test]
fn far_down_a_long_table_rows_are_taken_to_be_as_high_as_they_look() {
    let row = |n: usize| format!("| {n} | {} | x |", "words ".repeat(1 + n % 40));
    let rows: Vec<String> = (0..400).map(row).collect();
    let text = format!("| a | b | c |\n|---|---|---|\n{}\nafter", rows.join("\n"));
    let mut r = Rig::new(Doc::new(markdown::lines(&text)));
    for k in [Keysym::Right, Keysym::Delete, Keysym::Down, Keysym::Delete] {
        r.put(1, 0);
        r.alt(k);
        let total = r.ed.with(|s| s.layout.total());
        let (_, new) = afresh(&r);
        let fresh = new.last().map_or(0.0, |b| b.y + b.h);
        assert!((total / fresh - 1.0).abs() < 0.25, "{total} for {fresh}");
        // What was measured for that is not to help what comes.
        let width = r.ed.with(|s| s.layout.width());
        r.ed.with(|s| s.layout = Layout::new(&s.doc, width));
        r.step(1);
    }
}

#[test]
fn within_a_cell_up_and_down_keep_to_where_they_are_across() {
    let long = "words and more words ".repeat(12);
    let mut r = Rig::new(lines(&["| a | b | c |", "|---|---|---|", "| d | e | f |"]));
    r.put(4, 0);
    r.s.type_text(&long);
    r.put(4, 15);
    let x = r.caret().x;
    let mut y = r.caret().y;
    for _ in 0..4 {
        r.key(Keysym::Down);
        let c = r.caret();
        assert_eq!(r.head().0, 4);
        assert!((c.x - x).abs() < 12.0 && c.y > y + 20.0, "{c:?} from {x}");
        y = c.y;
    }
    for _ in 0..4 {
        r.key(Keysym::Up);
        assert!((r.caret().x - x).abs() < 12.0);
    }
    r.key(Keysym::Up);
    assert_eq!(r.head().0, 1, "out of it, to the cell above");
}

#[test]
fn the_row_that_is_first_is_the_head() {
    let mut r = Rig::new(lines(&["| x |", "|---|", "| mmmm |", "| mmmm |"]));
    let wide = |r: &Rig, i: usize| r.ed.with(|s| s.layout.text(&s.doc, i).0.size().x);
    assert_eq!(wide(&r, 1), wide(&r, 2));
    r.put(0, 0);
    r.alt(Keysym::BackSpace);
    assert!(wide(&r, 0) > wide(&r, 1), "bold once it is");
}

#[test]
fn what_is_selected_stays_so_as_it_is_set_otherwise() {
    let mut r = Rig::new(lines(&TABLE));
    r.put(4, 0);
    let to = r.ed.with(|s| s.doc.end_of(8));
    r.ed.place(to, true);
    let before = r.ed.with(|s| s.doc.selection());
    r.alt(Keysym::A);
    assert_eq!(r.ed.with(|s| s.doc.selection()), before);
    let first = r.texts().len();
    let set = r.ed.with(|s| markdown::text(&s.doc.copied()));
    assert!(set.contains("| :-: | :-: |"), "{set}");
    assert_eq!(r.texts().len(), first);
    // Enter in place of what is selected from without into it.
    r.put(0, 2);
    let to = r.ed.with(|s| s.doc.end_of(4));
    r.ed.place(to, true);
    r.key(Keysym::Return);
    assert_eq!(r.texts(), ["ab", "", "below"]);
    // Tab is for a table's cells, and otherwise goes on.
    let key = |sym| Key {
        sym,
        text: String::new(),
        mods: Mods::default(),
    };
    assert!(!r.ed.key(&key(Keysym::Tab)));
    r.put(0, 0);
    r.ed.put(markdown::lines("| a | b |\n|---|---|"));
    r.put(0, 0);
    let cell = (0..r.texts().len()).find(|&i| r.ed.with(|s| s.doc.cell(i).is_some()));
    r.put(cell.unwrap(), 0);
    assert!(r.ed.key(&key(Keysym::Tab)));
}

const LIST: [&str; 7] = [
    "above",
    "- one",
    "    1. two",
    "        - [ ] three",
    "- [x] four",
    "1. five",
    "below",
];

impl Rig {
    fn marker(&self, i: usize) -> Option<Rect> {
        self.ed.with(|s| {
            let left = (s.size.x - s.layout.width()) / 2.0;
            let r = s.layout.marker(&s.doc, i)?;
            Some(r.moved(Vec2::new(left, PAD - s.offset)))
        })
    }

    fn depths(&self) -> Vec<Option<usize>> {
        self.ed.with(|s| {
            (0..s.doc.len())
                .map(|i| depth_of(s.doc.get(i).kind))
                .collect()
        })
    }
}

#[test]
fn items_are_further_in_the_deeper_they_are() {
    let mut r = Rig::new(lines(&LIST));
    let x = |r: &Rig, i: usize| r.ed.with(|s| s.layout.text(&s.doc, i).1.x);
    let at: Vec<f32> = (0..7).map(|i| x(&r, i)).collect();
    assert_eq!(at, [0.0, 28.0, 56.0, 84.0, 28.0, 28.0, 0.0]);
    for i in [0, 6] {
        assert_eq!(r.marker(i), None);
    }
    for i in 1..6 {
        let m = r.marker(i).unwrap();
        r.put(i, 0);
        let c = r.caret();
        assert_eq!((m.x + m.w, m.h), (c.x, 26.0));
        assert!(c.y >= m.y && c.y + c.h <= m.y + m.h, "on its first line");
    }
    // A long one is broken into lines in the room there is, under its text.
    r.put(3, 5);
    r.s.type_text(&" words to fill it".repeat(12));
    let high = r.bounds(3).h;
    assert!(high > 50.0, "{high}");
    let ink = r.ed.with(|s| {
        let (text, at) = s.layout.text(&s.doc, 3);
        let right = text
            .run_boxes()
            .iter()
            .map(|(_, b)| b.x + b.w)
            .fold(0.0, f32::max);
        (at.x + right, s.layout.width())
    });
    assert!(ink.0 <= ink.1 + 1.0, "{ink:?}");
    let m = r.marker(3).unwrap();
    assert_eq!(
        m.h, 26.0,
        "what it begins with is before its first line alone"
    );
    let first = r.bounds(3).y;
    r.s.pointer_move(r.bounds(3).x + 90.0, first + high - 8.0);
    r.s.press(Button::Left);
    r.s.release(Button::Left);
    let c = r.caret();
    assert!(c.y > first + 26.0);
    r.key(Keysym::Home);
    let wide = r.caret().x;
    r.put(3, 0);
    assert_eq!(r.caret().x, wide);
    let (kept, new) = afresh(&r);
    assert_eq!(kept, new);
}

#[test]
fn what_is_to_be_done_is_ticked_off_where_its_box_is() {
    let mut r = Rig::new(lines(&LIST));
    r.put(1, 2);
    let before = r.head();
    let m = r.marker(3).unwrap();
    let (x, y) = (m.x + m.w - 14.0, m.y + m.h / 2.0);
    r.s.pointer_move(x, y);
    r.step(1);
    assert_eq!(r.s.cursor(), Cursor::Pointer);
    r.s.press(Button::Left);
    r.s.release(Button::Left);
    assert_eq!(r.written()[3], "        - [x] three");
    assert_eq!(r.head(), before, "the cursor stays where it is");
    r.ctrl(Keysym::z);
    assert_eq!(r.written()[3], "        - [ ] three");
    r.s.pointer_move(x + 40.0, y);
    r.step(1);
    assert_eq!(r.s.cursor(), Cursor::Text);
    // Of other items it is where they begin.
    let m = r.marker(5).unwrap();
    r.s.pointer_move(m.x + m.w - 14.0, m.y + 13.0);
    r.step(1);
    assert_eq!(r.s.cursor(), Cursor::Text);
    r.s.press(Button::Left);
    r.s.release(Button::Left);
    assert_eq!(r.head(), (5, 0));
    // Nor is the pointer, as it goes over one selecting.
    r.s.press(Button::Left);
    let m = r.marker(3).unwrap();
    r.s.pointer_move(m.x + m.w - 14.0, m.y + 13.0);
    r.step(1);
    assert_eq!(r.s.cursor(), Cursor::Text);
    r.s.release(Button::Left);
    assert!(r.written()[3].contains("[ ]"));
    // With a finger as well.
    let m = r.marker(4).unwrap();
    let (x, y) = (m.x + m.w - 14.0, m.y + 13.0);
    r.s.touch(1, Phase::Start, x, y);
    r.s.touch(1, Phase::End, x, y);
    r.step(1);
    assert_eq!(r.written()[4], "- [ ] four");
}

#[test]
fn the_keys_of_a_list() {
    let mut r = Rig::new(lines(&LIST));
    r.put(5, 0);
    r.key(Keysym::Tab);
    assert_eq!(r.depths()[5], Some(1));
    let shift = Mods {
        shift: true,
        ..Mods::default()
    };
    r.s.key(Keysym::ISO_Left_Tab, shift);
    r.step(1);
    assert_eq!(r.depths()[5], Some(0));
    r.put(3, 0);
    r.ctrl(Keysym::Return);
    assert_eq!(r.written()[3], "        - [x] three");
    assert_eq!(r.texts().len(), 7, "it is not split");
    let shifted = Mods {
        ctrl: true,
        shift: true,
        ..Mods::default()
    };
    for (key, want) in [
        (Keysym::ampersand, "1. above"),
        (Keysym::asterisk, "- above"),
        (Keysym::parenleft, "- [ ] above"),
        (Keysym::parenleft, "above"),
    ] {
        r.put(0, 1);
        r.s.key(key, shifted);
        r.step(1);
        assert_eq!(r.written()[0], want);
    }
    // Tab is not for what is no list.
    let key = |sym| Key {
        sym,
        text: String::new(),
        mods: Mods::default(),
    };
    r.put(0, 0);
    assert!(!r.ed.key(&key(Keysym::Tab)));
    // Enter goes on, and out where there is nothing.
    r.put(5, 4);
    r.key(Keysym::Return);
    assert_eq!(r.depths()[6], Some(0));
    r.key(Keysym::Return);
    assert_eq!(r.depths()[6], None);
}

#[test]
fn numbers_are_as_they_are_counted_from_the_beginning() {
    let items: Vec<String> = (0..300).map(|n| format!("{}. x", n + 1)).collect();
    let mut r = Rig::new(lines(&items.iter().map(|s| s.as_str()).collect::<Vec<_>>()));
    r.ed.scroll.scroll_to(4000.0);
    r.step(3);
    // Those drawn, from the one at the top on.
    let drawn = r.ed.with(|s| {
        let at = s.layout.at(s.offset - PAD);
        s.numbers.clear();
        at
    });
    r.ed.redraw();
    r.step(1);
    let mut seen = r.ed.with(|s| s.numbers.keys().copied().collect::<Vec<_>>());
    seen.sort();
    assert!(drawn > 50);
    let want: Vec<usize> = (drawn + 1..drawn + 1 + seen.len()).collect();
    assert_eq!(seen, want);
    assert!(seen.len() > 15);
}

#[test]
fn what_is_done_is_fainter_and_struck() {
    let mut r = Rig::new(lines(&["- [x] done **b** [l](u)"]));
    let looks = r.ed.with(|s| s.layout.looks(&s.doc, 0));
    let done = paints(&looks, true);
    assert!(
        done[1..]
            .iter()
            .all(|p| p.color == FAINT && p.strikethrough)
    );
    let not = paints(&looks, false);
    assert!(
        not[1..]
            .iter()
            .all(|p| p.color != FAINT && !p.strikethrough)
    );
    r.step(1);
}

#[test]
fn the_keys_of_code() {
    let mut r = Rig::new(lines(&["", "x"]));
    let shift = Mods {
        shift: true,
        ..Mods::default()
    };
    let texts = |r: &Rig| -> Vec<String> {
        r.ed.with(|s| {
            let blocks = (0..s.doc.len()).map(|i| s.doc.get(i));
            blocks.map(|b| b.text().to_owned()).collect()
        })
    };
    r.put(0, 0);
    r.s.type_text("```c");
    r.key(Keysym::Return);
    r.s.type_text("a");
    r.key(Keysym::Tab);
    r.s.type_text("**b**");
    r.key(Keysym::Return);
    r.key(Keysym::Tab);
    r.s.type_text("c");
    assert_eq!(texts(&r), ["a    **b**\n    c", "x"]);
    r.s.key(Keysym::ISO_Left_Tab, shift);
    assert_eq!(texts(&r)[0], "a    **b**\nc");
    r.s.key(Keysym::Return, shift);
    r.s.type_text("d");
    assert_eq!(texts(&r)[0], "a    **b**\nc\nd");
    // It is copied as it is, and so put back.
    r.select((0, 5), (0, 12));
    r.ctrl(Keysym::c);
    assert_eq!(r.s.clipboard(), "**b**\nc");
    r.ctrl(Keysym::v);
    r.step(2);
    assert_eq!(texts(&r)[0], "a    **b**\nc\nd");
    r.s.set_clipboard("# p\r\n- *q*");
    r.ctrl(Keysym::v);
    r.step(2);
    assert_eq!(texts(&r)[0], "a    **b**\nc# p\n- *q*\nd");
    // Out of it, into a line that is ended within its block.
    r.ctrl(Keysym::Return);
    r.s.type_text("e");
    r.s.key(Keysym::Return, shift);
    r.s.type_text("f");
    assert_eq!(texts(&r)[1..], ["e\nf", "x"]);
    r.key(Keysym::Up);
    r.key(Keysym::Home);
    r.s.type_text("^");
    assert_eq!(texts(&r)[1], "^e\nf");
    // As high as its lines are.
    let high = |r: &Rig, i: usize| {
        r.ed.with(|s| {
            let State { doc, layout, .. } = s;
            layout.bottom(doc, i) - layout.top(doc, i)
        })
    };
    assert_eq!(high(&r, 1) - high(&r, 2), 26.0);
    assert_eq!(high(&r, 0), 24.0 + 4.0 * 22.0);
}

#[test]
fn nothing_is_composed_in_what_is_not_written_in() {
    let mut r = Rig::new(Doc::new([(Kind::Raw, "> a".into())]));
    let preedit = |text: &str| ImeEdit {
        preedit: Some(Preedit {
            text: text.into(),
            cursor: None,
        }),
        ..ImeEdit::default()
    };
    for (i, some) in [(0, false), (1, true)] {
        r.put(i, 0);
        let scope = r.ed.with(|s| s.doc.get(i).id);
        Writes(r.ed.clone()).apply(scope, &preedit("ni"));
        assert_eq!(r.ed.with(|s| s.preedit.is_some()), some);
    }
}
