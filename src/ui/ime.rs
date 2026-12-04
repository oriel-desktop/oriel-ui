//! What input methods write into: inputs, whose text is the library's own,
//! and elements that were given a `TextClient`, which says what the input
//! method should know of the element and does to its text what the input
//! method did.
//!
//! The `Ui` keeps what is being composed in, so that it ends in one place
//! and whatever ends it: the focus leaving, the window losing the keyboard,
//! the element going, being disabled or taking nothing more, a click that
//! puts the cursor elsewhere. The input method is not asked then, and may
//! be in the middle of a word, so a new stretch of writing begins
//! (`ImeStretch`), in which it starts with nothing composed, and what it
//! said in the one before is not heard.

use std::rc::Rc;

use super::events::{edit, multiline, replace, reshow, show_cursor, value};
use super::{Response, Ui};
use crate::edit;
use crate::geom::Rect;
use crate::input::{ImeContext, ImeEdit, ImeState, ImeStretch, TextClient};
use crate::tree::{self, NodeId};

/// The stretch of writing an input method is composing in, and how often
/// something else ended what it was, which numbers each stretch.
#[derive(Default)]
pub(super) struct State {
    pub composing: Option<ImeStretch>,
    pub stretches: u32,
}

/// What input methods write into `id` by, which an input has no need of.
/// It is called with the tree let go of.
fn client(id: NodeId) -> Option<Rc<dyn TextClient>> {
    tree::with(|t| t.get(id)?.text_client().cloned())
}

fn is_input(id: NodeId) -> bool {
    tree::with(|t| t.get(id).is_some_and(|n| n.input().is_some()))
}

/// What the input method should know of `id`; `None` while it takes nothing
/// from it.
fn context(id: NodeId) -> Option<ImeContext> {
    if tree::with(|t| t.disabled(id)) {
        None
    } else if is_input(id) {
        input_context(id)
    } else {
        client(id)?.context()
    }
}

/// A rect in `id`'s content box, in its window.
fn in_window(id: NodeId, r: Rect) -> Option<[i32; 4]> {
    let origin = tree::with(|t| t.get(id).map(|n| n.placed.content.origin()))?;
    let r = r.moved(origin);
    Some([
        r.x.round() as i32,
        r.y.round() as i32,
        r.w.ceil().max(1.0) as i32,
        r.h.ceil().max(1.0) as i32,
    ])
}

/// Does to the text written into what the input method did. An edit with
/// nothing in it ends what is composed.
fn apply(stretch: ImeStretch, done: &ImeEdit) -> Response {
    let id = stretch.element;
    if is_input(id) {
        return input_apply(id, done);
    }
    let Some(client) = client(id) else {
        return Response::default();
    };
    client.apply(stretch.scope, done);
    Response::ran(true)
}

impl Ui {
    /// Applies any queued `NodeRef::reset_ime()` requests belonging to this surface.
    pub(super) fn drain_ime_resets(&mut self) {
        let root = self.root;
        let resets: Vec<NodeId> = tree::with(|t| {
            let mut here = Vec::new();
            let mut other = Vec::new();
            for id in std::mem::take(&mut t.ime_resets) {
                if t.root_of(id) == Some(root) {
                    here.push(id);
                } else if t.get(id).is_some() {
                    other.push(id);
                }
            }
            t.ime_resets = other;
            here
        });
        for id in resets {
            if self.ime.composing.is_some_and(|c| c.element == id) {
                self.end_composition();
            } else if self.focus.node == Some(id) {
                self.ime.stretches = self.ime.stretches.wrapping_add(1);
            }
        }
    }

    /// What the input method did, if it was in the stretch of writing
    /// there is now.
    pub fn ime(&mut self, stretch: ImeStretch, done: &ImeEdit) -> Response {
        // A node disabled since the last frame is not written into.
        self.let_go_of_gone();
        self.drain_ime_resets();
        if self.stretch() != Some(stretch) {
            return Response::default();
        }
        self.ime.composing = done.preedit.is_some().then_some(stretch);
        let r = apply(stretch, done);
        if is_input(stretch.element) {
            show_cursor(stretch.element);
        }
        r
    }

    /// What the input method should know of what is focused, if it should
    /// be on at all.
    pub fn ime_state(&self) -> Option<ImeState> {
        let id = self.focus.node.filter(|_| self.window_focused)?;
        let context = context(id)?;
        let rect = in_window(id, context.cursor_rect)?;
        let stretch = ImeStretch {
            element: id,
            scope: context.scope,
            told: context.surrounding.is_some(),
            number: self.ime.stretches,
        };
        Some(ImeState {
            stretch,
            context,
            rect,
        })
    }

    /// The stretch of writing there is now.
    fn stretch(&self) -> Option<ImeStretch> {
        self.ime_state().map(|s| s.stretch)
    }

    /// Ends what is being composed, which is not committed.
    pub(super) fn end_composition(&mut self) {
        if let Some(stretch) = self.ime.composing.take() {
            self.ime.stretches = self.ime.stretches.wrapping_add(1);
            apply(stretch, &ImeEdit::default());
        }
    }

    /// Ends what is being composed if what it is in has no focus any more,
    /// takes nothing from an input method any more, switched `scope`, or is a password now.
    pub(super) fn let_go_of_composition(&mut self) {
        if self.ime.composing.is_some() && self.ime.composing != self.stretch() {
            self.end_composition();
        }
    }
}

/// What the input method should know of the input `id`.
fn input_context(id: NodeId) -> Option<ImeContext> {
    tree::with(|t| {
        let n = t.get(id)?;
        let inp = n.input().filter(|i| i.editable())?;
        let es = &inp.edit;
        let c = n.placed.content;
        let [x, y, w, h] = es.caret.unwrap_or([c.x, c.y, 1.0, c.h]);
        Some(ImeContext {
            scope: 0,
            surrounding: (!inp.password)
                .then(|| edit::surrounding(&inp.value, es.cursor, es.anchor)),
            cursor_rect: Rect::new(x - c.x, y - c.y, w, h),
            multiline: inp.multiline,
            password: inp.password,
        })
    })
}

/// Does to the text of the input `id` what the input method did.
fn input_apply(id: NodeId, done: &ImeEdit) -> Response {
    let range = edit(id, |es| {
        es.preedit = None;
        es.range()
    });
    let mut r = Response::redraw();
    let over = done.preedit.is_some() && !range.is_empty();
    if done.delete != (0, 0) || done.commit.is_some() || over {
        let value = value(id);
        let start = edit::floor_boundary(&value, range.start.saturating_sub(done.delete.0));
        let end = edit::ceil_boundary(&value, range.end.saturating_add(done.delete.1));
        let with = done.commit.as_deref().unwrap_or_default();
        r = replace(id, start..end, &edit::normalize(with, multiline(id)), true);
        r.redraw = true;
    }
    edit(id, |es| {
        es.preedit = done.preedit.clone();
        if over && done.commit.is_none() {
            es.write_over();
        }
    });
    reshow(id);
    r
}

#[cfg(test)]
mod tests {
    use super::super::tests::Rig;
    use super::*;
    use crate::input::{Mods, Surrounding};
    use crate::reactive::{Signal, flush, signal};
    use crate::style::Color;
    use crate::view::{El, col, input, kind};
    use xkbcommon::xkb::{Keysym, keysyms};

    fn composed(text: &str) -> Option<(String, i32, i32)> {
        Some((text.into(), text.len() as i32, text.len() as i32))
    }

    /// Two inputs, the first focused and "ni" being composed in it.
    fn composing(
        make: impl FnOnce(El<kind::Input>) -> El<kind::Input>,
    ) -> (Signal<String>, Signal<String>, Rig, NodeId) {
        let (a, b) = (signal(String::new()), signal(String::new()));
        let first = make(input(a).w(200.0).on_change(move |t| a.set(t)));
        let second = input(b).w(200.0).on_change(move |t| b.set(t));
        let mut r = Rig::new(
            col().padding(10.0).gap(10.0).child(first).child(second),
            (300.0, 200.0),
        );
        r.ui.keyboard_focus(true);
        tab(&mut r);
        let id = r.ui.focused_input().expect("the first is focused");
        r.ime(composed("ni"), None, (0, 0));
        assert_eq!(shown(&mut r, id), "ni");
        (a, b, r, id)
    }

    fn key(r: &mut Rig, k: u32, text: &str) {
        let (sym, mods) = (Keysym::from(k), Mods::default());
        r.ui.key(sym, text, true, mods, &mut r.ts);
        flush();
    }

    fn tab(r: &mut Rig) {
        key(r, keysyms::KEY_Tab, "");
        r.frame();
    }

    /// What the input shows, once what is to be drawn is.
    fn shown(r: &mut Rig, id: NodeId) -> String {
        r.frame();
        if r.ui.needs_frame() {
            r.frame();
        }
        tree::with(|t| t.get(id).unwrap().input().unwrap().shown_text.clone())
    }

    #[test]
    fn it_ends_as_the_window_loses_the_keyboard() {
        let (a, _, mut r, id) = composing(|i| i);
        let before = r.ui.ime_state().unwrap().stretch;
        r.ui.keyboard_focus(false);
        assert_eq!(shown(&mut r, id), "");
        r.ui.keyboard_focus(true);
        key(&mut r, keysyms::KEY_x, "x");
        assert_eq!((a.get().as_str(), shown(&mut r, id).as_str()), ("x", "x"));
        assert_ne!(r.ui.ime_state().unwrap().stretch, before);
    }

    #[test]
    fn it_ends_as_the_focus_goes_and_does_not_go_with_it() {
        let (a, b, mut r, first) = composing(|i| i);
        let before = r.ui.ime_state().unwrap().stretch;
        tab(&mut r);
        let second = r.ui.focused_input().unwrap();
        assert_ne!(first, second);
        // What the input method said before it knew.
        let late = ImeEdit::new(composed("nih"), Some("你".into()), (0, 0));
        r.ui.ime(before, &late);
        flush();
        assert_eq!(shown(&mut r, first), "");
        assert_eq!(shown(&mut r, second), "");
        assert_eq!((a.get(), b.get()), (String::new(), String::new()));
        // Nor is it heard once the focus is back.
        r.ui.set_focus(Some(first));
        r.ui.ime(before, &late);
        flush();
        assert_eq!(shown(&mut r, first), "");
        // What it says knowing is.
        r.ime(None, Some("你".into()), (0, 0));
        assert_eq!(a.get(), "你");
    }

    #[test]
    fn it_ends_as_the_focus_goes_and_comes_back_at_once() {
        let (_, _, mut r, id) = composing(|i| i);
        let before = r.ui.ime_state().unwrap().stretch;
        r.ui.set_focus(None);
        r.ui.set_focus(Some(id));
        assert_ne!(r.ui.ime_state().unwrap().stretch, before);
        assert_eq!(shown(&mut r, id), "");
    }

    #[test]
    fn it_ends_in_what_is_disabled() {
        let off = signal(false);
        let (_, _, mut r, id) = composing(|i| i.disabled(off));
        off.set(true);
        flush();
        assert!(r.ui.ime_state().is_none(), "before it is drawn, too");
        assert_eq!(shown(&mut r, id), "");
    }

    #[test]
    fn it_ends_in_what_takes_no_more() {
        let fixed = signal(false);
        let (a, _, mut r, id) = composing(|i| i.read_only(fixed));
        let before = r.ui.ime_state().unwrap().stretch;
        fixed.set(true);
        flush();
        assert!(r.ui.ime_state().is_none());
        r.ui.ime(before, &ImeEdit::new(None, Some("你".into()), (0, 0)));
        flush();
        assert_eq!(shown(&mut r, id), "");
        assert_eq!(a.get(), "");
    }

    #[test]
    fn it_ends_in_what_becomes_a_password() {
        let hidden = signal(false);
        let (_, _, mut r, id) = composing(|i| i.password(hidden));
        let before = r.ui.ime_state().unwrap().stretch;
        hidden.set(true);
        flush();
        assert_eq!(shown(&mut r, id), "");
        assert_ne!(r.ui.ime_state().unwrap().stretch, before);
    }

    #[test]
    fn it_ends_where_the_cursor_is_put_elsewhere() {
        let (_, _, mut r, id) = composing(|i| i);
        let before = r.ui.ime_state().unwrap().stretch;
        r.click(20.0, 15.0);
        assert_eq!(r.ui.focused_input(), Some(id));
        assert_eq!(shown(&mut r, id), "");
        assert_ne!(r.ui.ime_state().unwrap().stretch, before);
    }

    #[test]
    fn writing_on_is_one_stretch() {
        let (a, _, mut r, _) = composing(|i| i);
        let before = r.ui.ime_state().unwrap().stretch;
        r.ime(composed("ni h"), None, (0, 0));
        r.ime(None, Some("你".into()), (0, 0));
        key(&mut r, keysyms::KEY_x, "x");
        r.ime(composed("hao"), Some("好".into()), (0, 0));
        assert_eq!(a.get(), "你x好");
        assert_eq!(r.ui.ime_state().unwrap().stretch, before);
    }

    #[test]
    fn it_is_off_in_an_input_nothing_hears_of() {
        let view = col().child(input("fixed").w(200.0));
        let mut r = Rig::new(view, (300.0, 100.0));
        r.ui.keyboard_focus(true);
        tab(&mut r);
        assert!(r.ui.focused_input().is_some());
        assert!(r.ui.ime_state().is_none());
    }

    #[test]
    fn candidates_stay_by_what_is_composed_without_a_cursor() {
        let (_, _, mut r, _) = composing(|i| i);
        r.frame();
        if !r.ts.has_fonts() {
            return;
        }
        let with = r.ui.ime_state().unwrap().rect;
        r.ime(Some(("ni".into(), -1, -1)), None, (0, 0));
        r.frame();
        let without = r.ui.ime_state().unwrap().rect;
        assert!(with[0] > 10, "past where the input begins: {with:?}");
        assert_eq!(with, without);
    }

    #[test]
    fn it_is_told_of_no_place_out_of_the_text() {
        // The program takes no edit, which leaves the cursor past the end.
        let view = col().child(input("").w(200.0).on_change(|_| {}));
        let mut r = Rig::new(view, (300.0, 100.0));
        r.ui.keyboard_focus(true);
        tab(&mut r);
        key(&mut r, keysyms::KEY_x, "x");
        let told = r.ui.ime_state().unwrap().context.surrounding;
        let nothing = Surrounding {
            text: String::new(),
            cursor: 0,
            anchor: 0,
        };
        assert_eq!(told, Some(nothing));
    }

    /// An input with `text` in it, all or some of it selected.
    fn selected(
        text: &str,
        range: std::ops::Range<usize>,
        make: impl FnOnce(El<kind::Input>) -> El<kind::Input>,
    ) -> (Signal<String>, Rig, NodeId) {
        let v = signal(text.to_owned());
        let el = make(input(v).w(200.0).on_change(move |t| v.set(t)));
        let mut r = Rig::new(col().padding(10.0).child(el), (300.0, 100.0));
        r.ui.keyboard_focus(true);
        tab(&mut r);
        let id = r.ui.focused_input().unwrap();
        edit(id, |es| es.select(range));
        r.frame();
        (v, r, id)
    }

    fn undo(r: &mut Rig) {
        let mods = Mods {
            ctrl: true,
            ..Mods::default()
        };
        let z = Keysym::from(keysyms::KEY_z);
        r.ui.key(z, "", true, mods, &mut r.ts);
        flush();
    }

    #[test]
    fn what_is_selected_goes_as_composing_begins() {
        let (v, mut r, id) = selected("one two three", 4..7, |i| i);
        r.ime(composed("ni"), None, (0, 0));
        assert_eq!(v.get(), "one  three");
        assert_eq!(shown(&mut r, id), "one ni three");
        let told = r.ui.ime_state().unwrap().context.surrounding.unwrap();
        assert_eq!((told.cursor, told.anchor), (4, 4));
        // Composing on takes nothing more.
        r.ime(composed("ni h"), None, (0, 0));
        assert_eq!(shown(&mut r, id), "one ni h three");
        r.ime(None, Some("你好".into()), (0, 0));
        assert_eq!(v.get(), "one 你好 three");
        undo(&mut r);
        assert_eq!(v.get(), "one two three", "one step to undo");
        assert_eq!(edit(id, |es| es.range()), 4..7);
    }

    #[test]
    fn writing_over_the_last_word_is_one_step_to_undo() {
        // What is left ends as a word does, where typing begins a step.
        let (v, mut r, _) = selected("one two", 4..7, |i| i);
        r.ime(composed("ni"), None, (0, 0));
        r.ime(composed("ni h"), None, (0, 0));
        r.ime(None, Some("你好".into()), (0, 0));
        assert_eq!(v.get(), "one 你好");
        undo(&mut r);
        assert_eq!(v.get(), "one two");
        undo(&mut r);
        assert_eq!(v.get(), "one two", "nothing more to undo");
    }

    #[test]
    fn what_is_selected_stays_while_nothing_is_composed() {
        let (v, mut r, id) = selected("ab", 0..2, |i| i);
        r.ime(None, None, (0, 0));
        assert_eq!(v.get(), "ab");
        assert_eq!(edit(id, |es| es.range()), 0..2);
    }

    #[test]
    fn what_was_written_over_comes_back_by_undoing() {
        let (v, mut r, id) = selected("ab", 0..2, |i| i);
        r.ime(composed("ni"), None, (0, 0));
        r.ime(None, None, (0, 0));
        assert_eq!((v.get().as_str(), shown(&mut r, id).as_str()), ("", ""));
        undo(&mut r);
        assert_eq!(v.get(), "ab");
    }

    #[test]
    fn what_is_committed_takes_the_place_of_what_is_selected_once() {
        // Committed and composing on at once.
        let (v, mut r, id) = selected("one two", 4..7, |i| i);
        r.ime(composed("hao"), Some("你".into()), (0, 0));
        assert_eq!(v.get(), "one 你");
        assert_eq!(shown(&mut r, id), "one 你hao");
    }

    #[test]
    fn a_program_that_takes_no_edit_keeps_what_was_selected() {
        let view = col().child(input("ab").w(200.0).on_change(|_| {}));
        let mut r = Rig::new(view, (300.0, 100.0));
        r.ui.keyboard_focus(true);
        tab(&mut r);
        let id = r.ui.focused_input().unwrap();
        edit(id, |es| es.select(0..2));
        r.ime(composed("ni"), None, (0, 0));
        assert_eq!(shown(&mut r, id), "niab");
        r.ime(None, None, (0, 0));
        assert_eq!(shown(&mut r, id), "ab");
    }

    const RED: Color = Color::rgba(1.0, 0.0, 0.0, 1.0);

    /// Where what is painted in the selection's color is.
    fn red(r: &mut Rig) -> Vec<[f32; 4]> {
        let out = r.frame().instances;
        let red = out.iter().filter(|i| i.fill == RED.to_array());
        red.map(|i| i.rect).collect()
    }

    #[test]
    fn the_part_a_word_is_chosen_for_is_marked() {
        let caret = crate::style::Caret {
            color: Some(Color::rgba(0.0, 1.0, 0.0, 1.0)),
            ..Default::default()
        };
        let (_, mut r, _) = selected("", 0..0, |i| i.selection_color(RED).caret(caret));
        if !r.ts.has_fonts() {
            return;
        }
        r.ime(Some(("mmmm".into(), 2, 2)), None, (0, 0));
        assert!(red(&mut r).is_empty(), "a place is no part");
        let cursors = |r: &mut Rig| {
            let out = r.frame().instances;
            let green = [0.0, 1.0, 0.0, 1.0];
            out.iter().filter(|i| i.fill == green).count()
        };
        assert_eq!(cursors(&mut r), 1);
        let half = r.ui.ime_state().unwrap().rect[0];
        r.ime(Some(("mmmm".into(), 2, 4)), None, (0, 0));
        let marked = red(&mut r);
        assert_eq!(marked.len(), 1, "{marked:?}");
        assert!((marked[0][0] - half as f32).abs() <= 1.0, "{marked:?}");
        // The candidates are where it begins, and there is no cursor.
        assert_eq!(r.ui.ime_state().unwrap().rect[0], half);
        assert_eq!(cursors(&mut r), 0);
    }

    #[test]
    fn the_part_a_word_is_chosen_for_is_in_view() {
        let (_, mut r, _) = selected("", 0..0, |i| i.selection_color(RED));
        if !r.ts.has_fonts() {
            return;
        }
        // Longer than the input is wide (10 to 210).
        let text = "m".repeat(60);
        let inside = |m: &[f32; 4]| m[0] >= 9.0 && m[0] + m[2] <= 211.0;
        for (from, to) in [(50, 54), (0, 4), (30, 34)] {
            r.ime(Some((text.clone(), from, to)), None, (0, 0));
            let marked = red(&mut r);
            assert!(marked.len() == 1 && inside(&marked[0]), "{marked:?}");
        }
    }

    #[test]
    fn a_password_s_part_is_marked_by_its_dots() {
        let (_, mut r, _) = selected("", 0..0, |i| i.selection_color(RED).password(true));
        if !r.ts.has_fonts() {
            return;
        }
        r.ime(Some(("你好吗".into(), 0, 9)), None, (0, 0));
        let all = red(&mut r)[0][2];
        r.ime(Some(("你好吗".into(), 3, 6)), None, (0, 0));
        let one = red(&mut r)[0][2];
        assert!((all / 3.0 - one).abs() < 1.5, "{one} of {all}");
    }
}
