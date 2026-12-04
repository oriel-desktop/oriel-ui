//! Input, dispatched against the last frame: clicks and hovers, the wheel,
//! focus, keys, and editing the focused input (keys, the clipboard; what
//! input methods do is `ime.rs`).
//!
//! What a node is told of goes one of two ways. Keys and the wheel are
//! offered from the nearest node up until one takes them (its handler
//! returns true); a box that scrolls takes the wheel if it can still go
//! that way. Everything else is told to whoever asked: every handler of
//! the node a click is on, and for hovering, focus and the pointer moving,
//! those of the nodes above it too.
//!
//! Handlers are a program's code, so they are called with the tree let go
//! of. An edit calls the input's `on_change` with the new text and leaves
//! the input's value alone: the value is what it is given, and comes in at
//! the flush that follows each event (so the next key edits it), or does
//! not if the program does not take the edit.

use std::ops::Range;
use std::time::Duration;

use xkbcommon::xkb::{Keysym, keysyms};

use super::gesture::{Button, Device, MOUSE};
use super::{Click, LastClick, Ui, shape};
use crate::dnd::Content;
use crate::edit::{self, EditState, Laid};
use crate::focus::Go;
use crate::geom::Rect;
use crate::geom::Vec2;
use crate::input::Mods;
use crate::text::{Affinity, Motion, TextSystem};
use crate::time;
use crate::tree::{
    self, ChangeHandler, Handler, InputNode, Kind, NodeId, ScrollTo, Selected, Showing, Tree,
};

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;
/// Clicks closer together than this, and nearer than `CLICK_SLOP`, count as one double or triple click.
const MULTI_CLICK: Duration = Duration::from_millis(400);
const CLICK_SLOP: f32 = 4.0;

/// Where the mouse is over a surface, what it is over and what it pressed.
#[derive(Default)]
pub(super) struct Mouse {
    /// Where it is, if it is over the surface.
    pub at: Option<(f32, f32)>,
    /// The node under it.
    pub hit: Option<NodeId>,
    /// The node its left button pressed, until it is let go.
    pub pressed: Option<NodeId>,
    /// A button other than the left pressed on a node that takes its
    /// click, until it is let go.
    pub other: Option<(Button, NodeId)>,
    /// The last click, to tell double and triple clicks.
    pub last_click: Option<LastClick>,
}

/// Text being selected with the mouse.
#[derive(Default)]
pub(super) struct Select {
    /// The input or text whose text is being selected by dragging.
    pub node: Option<NodeId>,
    /// The input or selectable text pressed on what is selected in it, with
    /// where the press was: moving past the slop drags the selection out,
    /// letting go there puts the cursor there instead.
    pub grab: Option<(NodeId, Vec2)>,
    /// The last press on a selectable text, counted apart from clicks so
    /// that a click of what the text is in does not break a double press.
    pub last_press: Option<LastClick>,
}

impl Mouse {
    /// Lets go of what it pressed once that is gone or disabled; `here`
    /// says whether a node is neither.
    pub fn forget(&mut self, here: impl Fn(NodeId) -> bool) {
        if self.pressed.is_some_and(|id| !here(id)) {
            self.pressed = None;
        }
    }
}

impl Select {
    /// The mouse let go of what it was selecting, or was taken away.
    pub fn let_go(&mut self) {
        self.node = None;
        self.grab = None;
    }

    /// Lets go of what is selected in once it is gone or disabled.
    pub fn forget(&mut self, here: impl Fn(NodeId) -> bool) {
        if self.node.is_some_and(|id| !here(id)) {
            self.node = None;
        }
        if self.grab.is_some_and(|(id, _)| !here(id)) {
            self.grab = None;
        }
    }
}

/// The mouse pointer over an element, as an `on_pointer_move` handler is
/// given it. `pos` is in the window, `local` in the element.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pointer {
    pub pos: Vec2,
    pub local: Vec2,
    /// Where the element is in the window.
    pub bounds: Rect,
}

/// A button of the mouse pressed or let go over an element, as its
/// `on_pointer_down` and `on_pointer_up` are given it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointerButton {
    pub pos: Vec2,
    pub local: Vec2,
    pub bounds: Rect,
    pub button: Button,
    /// 1, 2 for a double press, 3 for a triple one; the release says what
    /// its press said.
    pub count: u32,
    pub mods: Mods,
    pub device: Device,
}

/// The wheel turned (or two fingers moved on the touchpad) over an element,
/// as an `on_wheel` handler is given it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wheel {
    /// How far, in logical pixels: down and to the right are positive.
    pub delta: Vec2,
    /// By how many notches, when a mouse's wheel turned (a part of one for
    /// a wheel that turns finely); none for the touchpad. Something that
    /// goes a step a notch counts these, since how far a notch scrolls is
    /// the library's to say.
    pub notches: Vec2,
    pub pos: Vec2,
    pub local: Vec2,
    pub bounds: Rect,
    /// The modifiers held at the last key.
    pub mods: Mods,
    /// The fingers were lifted from the touchpad, which ends what it was
    /// moving; `delta` and `notches` are then zero.
    pub stopped: bool,
}

/// A key pressed (or repeated while held) or let go, as an `on_key` or
/// `on_key_up` handler is given it.
#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    /// Which key, as the keyboard's layout and the modifiers held make it
    /// (`Keysym::Escape`, `Keysym::a`, `Keysym::A` with Shift…).
    pub sym: Keysym,
    /// What it types, if anything.
    pub text: String,
    pub mods: Mods,
}

impl Key {
    /// Whether it is `sym` with no modifiers but Shift.
    pub fn is(&self, sym: Keysym) -> bool {
        self.sym == sym && !self.mods.ctrl && !self.mods.alt && !self.mods.logo
    }

    /// Whether it is `sym` with Ctrl (and neither Alt nor Logo).
    pub fn ctrl(&self, sym: Keysym) -> bool {
        self.sym == sym && self.mods.ctrl && !self.mods.alt && !self.mods.logo
    }
}

/// What handling an input asks for.
#[derive(Debug, Default)]
pub struct Response {
    /// The surface should be drawn again.
    pub redraw: bool,
    /// A handler ran.
    pub changed: bool,
    /// What was copied or cut, for the clipboard (`clipboard::copied`).
    pub copy: Option<Content>,
    /// What would be taken of a drag where it is (`drop_enter`, `drop_move`).
    pub accept: Option<crate::dnd::Take>,
    /// What the user began to drag out of the surface, for the compositor
    /// to carry from here on.
    pub drag_out: Option<super::gesture::DragOut>,
}

impl Response {
    pub(super) fn redraw() -> Self {
        Self {
            redraw: true,
            ..Self::default()
        }
    }

    pub(super) fn ran(ran: bool) -> Self {
        Self {
            redraw: true,
            changed: ran,
            ..Self::default()
        }
    }
}

fn right_clicks(h: &tree::Handlers) -> &Vec<tree::ClickHandler> {
    &h.right_click
}

fn middle_clicks(h: &tree::Handlers) -> &Vec<tree::ClickHandler> {
    &h.middle_click
}

/// Where a node keeps the handlers for the clicks of the right or middle
/// button.
pub(super) fn clicks_of(button: Button) -> fn(&tree::Handlers) -> &Vec<tree::ClickHandler> {
    match button {
        Button::Right => right_clicks,
        _ => middle_clicks,
    }
}

/// Calls handlers; says whether there were any.
pub(super) fn call(handlers: Vec<Handler>) -> bool {
    handlers.iter().for_each(|f| f());
    !handlers.is_empty()
}

pub(super) fn input_mut(t: &mut Tree, id: NodeId) -> Option<&mut InputNode> {
    t.get_mut(id).and_then(|n| n.input_mut())
}

/// Lends the input's editing state to `f`.
pub(super) fn edit<R>(id: NodeId, f: impl FnOnce(&mut EditState) -> R) -> R {
    tree::with(|t| {
        let inp = input_mut(t, id).expect("an input");
        f(&mut inp.edit)
    })
}

/// What the input shows changed (what is composed, or the cursor of it).
pub(super) fn reshow(id: NodeId) {
    tree::with(|t| {
        if let Some(inp) = input_mut(t, id) {
            inp.shown = None;
        }
        t.relayout(id);
    });
}

impl Ui {
    /// The surface got or lost the keyboard, with which what an input
    /// method was composing in it goes.
    pub fn keyboard_focus(&mut self, focused: bool) -> Response {
        self.window_focused = focused;
        if !focused {
            self.end_composition();
        }
        Response::redraw()
    }

    pub fn pointer_move(&mut self, x: f32, y: f32, ts: &mut TextSystem) -> Response {
        self.mouse.at = Some((x, y));
        let hit = self.hit_test(x, y);
        let mut redraw = hit != self.mouse.hit;
        self.mouse.hit = hit;
        let mut changed = self.update_hover();
        if let Some(id) = self
            .select
            .node
            .filter(|&id| tree::with(|t| t.get(id).is_some()))
        {
            let at = self.offset_at(id, x, y, ts);
            redraw |= edit(id, |es| {
                let moved = es.cursor != at;
                es.move_to(at, true);
                moved
            });
        }
        // Those the pointer is over that follow it.
        let pos = Vec2::new(x, y);
        if let Some((id, start)) = self.select.grab
            && tree::with(|t| t.get(id).is_some_and(|n| n.input().is_some()))
            && (pos - start).length() > super::gesture::MOUSE_SLOP
        {
            self.select.grab = None;
            if let Some(give) = self.input_drag_out(id) {
                return Response {
                    redraw: true,
                    changed: true,
                    drag_out: Some(super::gesture::DragOut { give, finger: None }),
                    ..Response::default()
                };
            }
        }
        changed |= self.let_go_of_disabled();
        let captured = self.capture.held.map(|c| c.node);
        let follow: Vec<_> = tree::with(|t| {
            Self::chain(t, captured.or(self.mouse.hit))
                .into_iter()
                .map(|i| &t.nodes[i])
                .filter(|n| n.handles(|h| &h.pointer_move))
                .map(|n| (n.handlers_of(|h| &h.pointer_move), n.placed.rect))
                .collect()
        });
        for (handlers, bounds) in follow {
            let at = Pointer {
                pos,
                local: pos - bounds.origin(),
                bounds,
            };
            handlers.iter().for_each(|h| h(&at));
            changed = true;
        }
        if captured.is_some() {
            return Response {
                redraw: redraw || changed,
                changed,
                ..Response::default()
            };
        }
        redraw |= self.bar_pointer(pos);
        let r = self.moved(MOUSE, pos, time::now());
        changed |= r.changed;
        if let Some((text, true)) = self.mouse_text() {
            redraw |= self.select_to(text, pos, ts);
        }
        // What it began to drag out, if it did, goes on with the answer.
        Response {
            redraw: redraw || r.redraw || changed,
            changed,
            ..r
        }
    }

    pub fn pointer_leave(&mut self) -> Response {
        self.mouse.at = None;
        let redraw = self.mouse.hit.is_some() || self.mouse.pressed.is_some();
        self.mouse.hit = None;
        let changed = self.update_hover();
        if self.pointers_down() == 0 && self.capture.held.is_none() {
            self.mouse.pressed = None;
        }
        // A bar being dragged keeps the mouse until it is let go.
        if self.bars.drag.is_none()
            && let Some(id) = self.bars.hover.take()
        {
            tree::with(|t| t.mark_paint(id));
        }
        Response {
            redraw: redraw || changed,
            changed,
            ..Response::default()
        }
    }

    /// The right or middle button pressed or let go: a click of it is a
    /// press and a release over the same element, the nearest that takes it.
    fn other_button(&mut self, button: Button, pressed: bool) -> Response {
        let pick = clicks_of(button);
        if pressed {
            self.mouse.other = tree::with(|t| {
                Self::chain(t, self.mouse.hit)
                    .into_iter()
                    .find(|&i| t.nodes[i].handles(pick))
                    .map(|i| (button, i))
            });
            return Response::default();
        }
        let Some((_, node)) = self.mouse.other.take().filter(|p| p.0 == button) else {
            return Response::default();
        };
        if !tree::with(|t| Self::chain(t, self.mouse.hit).contains(&node)) {
            return Response::default();
        }
        let pos = self.mouse.at.map_or(Vec2::ZERO, |(x, y)| Vec2::new(x, y));
        Response::ran(self.click(node, pick, button, Device::Mouse, Some(pos), 1))
    }

    /// Calls the click handlers of `node` that `pick` picks; at `pos`, or
    /// in the middle of it. Says whether there were any.
    pub(super) fn click(
        &self,
        node: NodeId,
        pick: impl FnOnce(&tree::Handlers) -> &Vec<tree::ClickHandler>,
        button: Button,
        device: Device,
        pos: Option<Vec2>,
        count: u32,
    ) -> bool {
        let found = tree::with(|t| t.get(node).map(|n| (n.handlers_of(pick), n.placed.rect)));
        let Some((handlers, bounds)) = found.filter(|f| !f.0.is_empty()) else {
            return false;
        };
        let pos = pos.unwrap_or(bounds.center());
        let click = Click {
            pos,
            local: pos - bounds.origin(),
            bounds,
            count,
            button,
            device,
            mods: self.mods,
        };
        handlers.iter().for_each(|h| h(&click));
        true
    }

    /// How many clicks this one makes with those just before it on the same node.
    pub(super) fn count_click(&mut self, node: NodeId, pos: Vec2) -> u32 {
        counted(&mut self.mouse.last_click, node, pos)
    }

    /// The offset in a selectable text's text (its spans' with it) nearest
    /// a point of the window.
    fn text_offset_at(&self, id: NodeId, pos: Vec2, ts: &mut TextSystem) -> usize {
        self.with_text_at(id, pos, ts, |_, at, _| at).unwrap_or(0)
    }

    /// Lends `f` a text as it is laid out, with the offset nearest a point
    /// of the window and which side of it the point is.
    fn with_text_at<R>(
        &self,
        id: NodeId,
        pos: Vec2,
        ts: &mut TextSystem,
        f: impl FnOnce(&crate::text::Buffer, usize, Affinity) -> R,
    ) -> Option<R> {
        tree::with(|t| {
            let all = t.text_of(id);
            let n = t.get_mut(id)?;
            let c = n.placed.content;
            let Kind::Text(tn) = &mut n.kind else {
                return None;
            };
            let shaped = tn.shaped.as_mut()?;
            shaped.lay(ts, shaped.layout.fills().then_some(c.w));
            let (offset, affinity) = shaped.buffer.hit((pos.x - c.x).max(0.0), pos.y - c.y);
            let offset = edit::floor_boundary(&all, offset);
            Some(f(&shaped.buffer, offset, affinity))
        })
    }

    /// Whether `pos` is over what is selected in selectable text `id`.
    fn in_text_selection(&self, id: NodeId, pos: Vec2, ts: &mut TextSystem) -> bool {
        tree::with(|t| {
            let all = t.text_of(id);
            let n = t.get_mut(id)?;
            let c = n.placed.content;
            let Kind::Text(tn) = &mut n.kind else {
                return None;
            };
            let range = tn.select?.range();
            if range.is_empty() {
                return Some(false);
            }
            let shaped = tn.shaped.as_mut()?;
            shaped.lay(ts, shaped.layout.fills().then_some(c.w));
            let (lx, ly) = (pos.x - c.x, pos.y - c.y);
            let spans = super::paint::spans(&shaped.buffer, &Laid::new(&all, false), range);
            Some(
                spans
                    .iter()
                    .any(|&[x, y, w, h]| lx >= x && lx <= x + w && ly >= y && ly <= y + h),
            )
        })
        .unwrap_or(false)
    }

    /// Whether `pos` is over what is selected in input `id` (and it is not
    /// a password, which is never dragged out).
    fn in_input_selection(&self, id: NodeId, pos: Vec2, ts: &mut TextSystem) -> bool {
        if self.password(id) {
            return false;
        }
        let Some(range) = edit(id, |es| es.has_selection().then(|| es.range())) else {
            return false;
        };
        let c = tree::with(|t| t.get(id).map(|n| n.placed.content)).unwrap_or_default();
        self.with_value_layout(id, ts, |buffer, laid, es| {
            let (lx, ly) = (pos.x - c.x + es.scroll_x, pos.y - c.y);
            super::paint::spans(buffer, laid, range)
                .iter()
                .any(|&[x, y, w, h]| lx >= x && lx <= x + w && ly >= y && ly <= y + h)
        })
        .unwrap_or(false)
    }

    /// The left button pressed on a selectable text: the selection starts
    /// there (or, with Shift, goes to there); a double press selects the
    /// word there, a triple press all of it. Pressing on what is already
    /// selected waits to see whether the mouse drags it out or lets go.
    pub(super) fn press_text(
        &mut self,
        id: NodeId,
        pos: Vec2,
        was_focused: bool,
        ts: &mut TextSystem,
    ) {
        let count = counted(&mut self.select.last_press, id, pos);
        if count == 1 && !self.mods.shift && was_focused && self.in_text_selection(id, pos, ts) {
            self.select.grab = Some((id, pos));
            return;
        }
        let Some((at, word)) = self.with_text_at(id, pos, ts, |buffer, at, affinity| {
            (at, buffer.word_at(at, affinity))
        }) else {
            return;
        };
        let extend = self.mods.shift;
        tree::with(|t| {
            let len = t.text_of(id).len();
            let Some(sel) = selected_mut(t, id) else {
                return;
            };
            *sel = match count {
                1 if extend => Selected { cursor: at, ..*sel },
                1 => Selected {
                    anchor: at,
                    cursor: at,
                },
                2 => Selected {
                    anchor: word.start,
                    cursor: word.end,
                },
                _ => Selected {
                    anchor: 0,
                    cursor: len,
                },
            };
            t.mark_paint(id);
        });
    }

    /// The mouse, selecting a text, moved: the selection goes to it.
    fn select_to(&mut self, id: NodeId, pos: Vec2, ts: &mut TextSystem) -> bool {
        let at = self.text_offset_at(id, pos, ts);
        tree::with(|t| {
            let moved = selected_mut(t, id).is_some_and(|sel| {
                let moved = sel.cursor != at;
                sel.cursor = at;
                moved
            });
            if moved {
                t.mark_paint(id);
            }
            moved
        })
    }

    /// Keys for a focused selectable text: Ctrl+C or Ctrl+Insert copies what
    /// is selected, Ctrl+A selects all of it.
    #[allow(non_upper_case_globals)]
    fn text_key(&mut self, id: NodeId, sym: Keysym, mods: Mods) -> Option<Response> {
        use keysyms::*;
        if !mods.ctrl || mods.alt || mods.logo {
            return None;
        }
        match sym.raw() {
            KEY_a | KEY_A => {
                tree::with(|t| {
                    let len = t.text_of(id).len();
                    if let Some(sel) = selected_mut(t, id) {
                        *sel = Selected {
                            anchor: 0,
                            cursor: len,
                        };
                    }
                    t.mark_paint(id);
                });
                Some(Response::redraw())
            }
            KEY_c | KEY_C | KEY_Insert => {
                let copied = tree::with(|t| {
                    let range = selected_mut(t, id)?.range();
                    let all = t.text_of(id);
                    (!range.is_empty()).then(|| all.get(range).map(str::to_owned))?
                });
                Some(Response {
                    copy: copied.map(Content::from),
                    ..Response::default()
                })
            }
            _ => None,
        }
    }
    /// Puts an input's cursor where it was clicked; a double click selects
    /// the word there, a triple click everything.
    pub(super) fn place_cursor(&mut self, id: NodeId, pos: Vec2, count: u32, ts: &mut TextSystem) {
        let (at, affinity) = self.hit_at(id, pos.x, pos.y, ts);
        let len = value(id).len();
        let extend = self.mods.shift;
        // Where a password's words are is not given away.
        let count = if count == 2 && self.password(id) {
            3
        } else {
            count
        };
        let word = match count {
            2 => self.with_value_layout(id, ts, |buffer, _, _| buffer.word_at(at, affinity)),
            _ => None,
        };
        edit(id, |es| {
            es.goal_x = None;
            match count {
                1 => es.move_to_with_affinity(at, affinity, extend),
                2 => es.select(word.unwrap_or(at..at)),
                _ => es.select(0..len),
            }
        });
        self.end_composition();
    }

    /// A button of the mouse pressed or let go, said by name rather than
    /// by the code the compositor gives.
    pub fn mouse_button(&mut self, button: Button, pressed: bool, ts: &mut TextSystem) -> Response {
        let code = match button {
            Button::Left => BTN_LEFT,
            Button::Right => BTN_RIGHT,
            Button::Middle => BTN_MIDDLE,
        };
        self.button(code, pressed, ts)
    }

    pub fn button(&mut self, button: u32, pressed: bool, ts: &mut TextSystem) -> Response {
        let btn = match button {
            BTN_LEFT => Button::Left,
            BTN_RIGHT => Button::Right,
            BTN_MIDDLE => Button::Middle,
            _ => return Response::default(),
        };
        let pos = self.mouse.at.map_or(Vec2::ZERO, |(x, y)| Vec2::new(x, y));
        // What had the mouse and no longer may is told so before anything
        // else hears of the button.
        let told = self.let_go_of_disabled();
        let mut r = match self.captured_button(btn, pressed, pos) {
            Some(r) => r,
            None => self.free_button(btn, pressed, pos, ts),
        };
        r.redraw |= told;
        r.changed |= told;
        r
    }

    /// A button pressed or let go while no press has the mouse.
    fn free_button(
        &mut self,
        btn: Button,
        pressed: bool,
        pos: Vec2,
        ts: &mut TextSystem,
    ) -> Response {
        if !pressed {
            if btn != Button::Left {
                return self.other_button(btn, false);
            }
            self.select.node = None;
            if let Some((id, _)) = self.select.grab.take() {
                if tree::with(|t| t.get(id).is_some_and(|n| n.input().is_some())) {
                    self.place_cursor(id, pos, 1, ts);
                    return Response::redraw();
                }
                let at = self.text_offset_at(id, pos, ts);
                tree::with(|t| {
                    if let Some(sel) = selected_mut(t, id) {
                        *sel = Selected {
                            anchor: at,
                            cursor: at,
                        };
                        t.mark_paint(id);
                    }
                });
            }
            if self.release_bar() {
                return Response::redraw();
            }
            return self.up(MOUSE, pos, time::now(), ts);
        }
        // A bar takes the left button before anything under it.
        if btn == Button::Left && self.press_bar(pos) {
            return Response::redraw();
        }
        if let Some(r) = self.press_captures(btn, pos) {
            return r;
        }
        if btn != Button::Left {
            return self.other_button(btn, true);
        }
        // An input takes the mouse for selecting its text.
        let input = tree::with(|t| {
            Self::interactive(t, self.mouse.hit).filter(|&i| t.nodes[i].input().is_some())
        });
        let Some(id) = input else {
            let focused = self.focus.node;
            let r = self.down(MOUSE, Device::Mouse, pos, time::now());
            if let Some((text, _)) = self.mouse_text() {
                self.press_text(text, pos, focused == Some(text), ts);
            }
            return r;
        };
        let was_focused = self.focus.node == Some(id);
        self.focus.visible = false;
        self.mouse.pressed = None;
        self.set_focus(Some(id));
        let count = self.count_click(id, pos);
        if count == 1 && !self.mods.shift && was_focused && self.in_input_selection(id, pos, ts) {
            self.select.grab = Some((id, pos));
            return Response::redraw();
        }
        self.place_cursor(id, pos, count, ts);
        self.select.node = (count == 1).then_some(id);
        Response::redraw()
    }

    /// The modifiers held on the keyboard, as told with a press of the
    /// pointer's, so that the click it makes says them.
    pub fn set_mods(&mut self, mods: Mods) {
        self.mods = mods;
    }

    /// A key pressed or let go; `text` is what it types.
    pub fn key(
        &mut self,
        sym: Keysym,
        text: &str,
        pressed: bool,
        mods: Mods,
        ts: &mut TextSystem,
    ) -> Response {
        // A node disabled since the last frame takes no more keys.
        self.let_go_of_gone();
        if pressed {
            self.key_on = self.focus.node;
        }
        self.key_at_focus(sym, text, pressed, mods, ts)
    }

    /// The key held, pressed again by itself.
    pub fn key_repeated(
        &mut self,
        sym: Keysym,
        text: &str,
        mods: Mods,
        ts: &mut TextSystem,
    ) -> Response {
        self.let_go_of_gone();
        self.key_at_focus(sym, text, true, mods, ts)
    }

    fn key_at_focus(
        &mut self,
        sym: Keysym,
        text: &str,
        pressed: bool,
        mods: Mods,
        ts: &mut TextSystem,
    ) -> Response {
        self.mods = mods;
        if !pressed {
            let ran = self.offer(sym, text, mods, false);
            return Response {
                redraw: ran,
                changed: ran,
                ..Response::default()
            };
        }
        if self.offer_key(sym, text, mods) {
            return Response::ran(true);
        }
        if let Some(id) = self.focused_input()
            && let Some(r) = self.input_key(id, sym, text, mods, ts)
        {
            if r.redraw || r.changed {
                show_cursor(id);
            }
            return r;
        }
        if let Some(id) = self
            .focus
            .node
            .filter(|&f| tree::with(|t| t.get(f).is_some_and(|n| n.selectable())))
            && let Some(r) = self.text_key(id, sym, mods)
        {
            return r;
        }
        match sym.raw() {
            keysyms::KEY_Tab | keysyms::KEY_ISO_Left_Tab => {
                let back = mods.shift || sym.raw() == keysyms::KEY_ISO_Left_Tab;
                let Some(next) = self.tab_from(self.focus.node, back) else {
                    return Response::default();
                };
                self.go(Go::To(next));
                self.focus.visible = true;
                Response::redraw()
            }
            keysyms::KEY_Return | keysyms::KEY_KP_Enter | keysyms::KEY_space => {
                // Held down, it clicks only what it was pressed on: not what
                // the focus went to because of it (a menu it opened, the
                // row after the one it removed).
                let ran = self.focus.node.filter(|_| self.key_on == self.focus.node);
                let ran = ran.is_some_and(|f| {
                    let handlers = tree::with(|t| {
                        t.get(f)
                            .map(|n| (n.interact.on_click.clone(), n.placed.rect))
                    });
                    let Some((handlers, bounds)) = handlers.filter(|h| !h.0.is_empty()) else {
                        return false;
                    };
                    let click = Click {
                        pos: bounds.center(),
                        local: bounds.center() - bounds.origin(),
                        bounds,
                        count: 1,
                        button: Button::Left,
                        device: Device::Keyboard,
                        mods: self.mods,
                    };
                    handlers.iter().for_each(|h| h(&click));
                    true
                });
                Response::ran(ran)
            }
            // The Menu key (or Shift+F10) is a right click on what is focused,
            // or the nearest above it that takes one.
            keysyms::KEY_Menu | keysyms::KEY_F10
                if sym.raw() == keysyms::KEY_Menu || mods.shift =>
            {
                let node = tree::with(|t| {
                    Self::chain(t, self.focus.node)
                        .into_iter()
                        .find(|&i| t.nodes[i].handles(|h| &h.right_click))
                });
                let ran = node.is_some_and(|n| {
                    self.click(n, right_clicks, Button::Right, Device::Keyboard, None, 1)
                });
                Response::ran(ran)
            }
            keysyms::KEY_Escape if self.focus.node.is_some() => {
                self.set_focus(None);
                Response::redraw()
            }
            _ if self.group_key(sym, mods) => Response::redraw(),
            // What is left of the keys that scroll scrolls the nearest box.
            _ => Response {
                redraw: self.scroll_key(sym, mods, time::now()),
                ..Response::default()
            },
        }
    }

    /// Asks the program's `on_key` handlers, from the focused element up,
    /// whether one takes a key pressed; says whether one did.
    pub fn offer_key(&mut self, sym: Keysym, text: &str, mods: Mods) -> bool {
        self.offer(sym, text, mods, true)
    }

    /// Offers a key pressed to the `on_key` handlers, or one let go to the
    /// `on_key_up` ones, from the focused element up, until one takes it.
    fn offer(&mut self, sym: Keysym, text: &str, mods: Mods, pressed: bool) -> bool {
        let handlers: Vec<_> = tree::with(|t| {
            let from = self
                .focus
                .node
                .filter(|&f| t.get(f).is_some())
                .unwrap_or(self.key_root);
            Self::chain(t, Some(from))
                .into_iter()
                .flat_map(|i| match pressed {
                    true => t.nodes[i].interact.on_key.clone(),
                    false => t.nodes[i].handlers_of(|h| &h.key_up),
                })
                .collect()
        });
        if handlers.is_empty() {
            return false;
        }
        let key = Key {
            sym,
            text: text.to_owned(),
            mods,
        };
        handlers.iter().any(|h| h(&key))
    }

    /// Has the clipboard's text take the place of what is selected in input
    /// `id`, once it is read. Of several asked for before any is there only
    /// the last is wanted. No text, or an empty one (which a program that
    /// went before it could write it leaves), takes nothing away.
    fn paste(&mut self, id: NodeId) {
        let Some(offer) = crate::clipboard().filter(|o| o.text_mime().is_some()) else {
            return;
        };
        let scope = tree::with(|t| t.get(id).and_then(|n| n.input()).map(|i| i.scope));
        let Some(scope) = scope.filter(|s| s.is_alive() && editable(id).is_some()) else {
            return;
        };
        if let Some(before) = self.pasting.take() {
            before.cancel();
        }
        let text = offer.text();
        self.pasting = Some(scope.run(|| {
            crate::spawn_local(async move {
                if let Some(text) = text.await.filter(|t| !t.is_empty()) {
                    put_pasted(id, &text);
                }
            })
        }));
    }

    pub(super) fn focused_input(&self) -> Option<NodeId> {
        let f = self.focus.node?;
        tree::with(|t| t.get(f).and_then(|n| n.input()).is_some()).then_some(f)
    }

    /// Lends `f` the input's value as laid out (what it shows may be other
    /// text: a placeholder, or what is composed in it).
    fn with_value_layout<R>(
        &self,
        id: NodeId,
        ts: &mut TextSystem,
        f: impl FnOnce(&crate::text::Buffer, &Laid, &EditState) -> R,
    ) -> Option<R> {
        tree::with(|t| {
            let n = t.get_mut(id)?;
            let width = n.placed.content.w;
            let inp = n.input_mut()?;
            let layout = inp.layout();
            let caret = inp.caret.width.max(0.0);
            let laid = Laid::new(&inp.value, inp.password);
            let shaped = match &mut inp.shown {
                Some(shown) if inp.showing == Showing::Value => shown,
                _ => inp.value_shaped.get_or_insert_with(|| {
                    shape(ts, laid.text(), &inp.font, Vec::new(), layout, caret)
                }),
            };
            shaped.lay(ts, layout.fills().then_some(width));
            Some(f(&shaped.buffer, &laid, &inp.edit))
        })
    }

    /// The offset in an input's text nearest a point of the window.
    pub(super) fn offset_at(&self, id: NodeId, x: f32, y: f32, ts: &mut TextSystem) -> usize {
        self.hit_at(id, x, y, ts).0
    }

    fn hit_at(&self, id: NodeId, x: f32, y: f32, ts: &mut TextSystem) -> (usize, Affinity) {
        let c = tree::with(|t| t.get(id).map(|n| n.placed.content)).unwrap_or_default();
        self.with_value_layout(id, ts, |buffer, laid, es| {
            let (lx, ly) = (x - c.x + es.scroll_x, y - c.y);
            if ly < 0.0 {
                return (0, Affinity::Downstream);
            }
            let (off, aff) = buffer.hit(lx.max(0.0), ly);
            (laid.from(off), aff)
        })
        .unwrap_or((0, Affinity::Downstream))
    }

    /// Where `m` takes the input's cursor.
    fn motion(&self, id: NodeId, m: Motion, ts: &mut TextSystem) -> Option<(usize, Affinity)> {
        let (to, affinity, goal) = self
            .with_value_layout(id, ts, |buffer, laid, es| {
                let (c, aff, goal) =
                    buffer.motion(laid.at(es.cursor), es.affinity, es.goal_x, m)?;
                Some((laid.from(c), aff, goal))
            })
            .flatten()?;
        let vertical = matches!(m, Motion::Up | Motion::Down);
        edit(id, |es| es.goal_x = if vertical { goal } else { None });
        Some((to, affinity))
    }

    /// What the input gives when what is selected in it is dragged out:
    /// allowed to be moved when the input can be edited, and taken from
    /// where it was if moved.
    fn input_drag_out(&mut self, id: NodeId) -> Option<crate::dnd::Give> {
        use crate::dnd::{Action, Actions, DragEnd, Give};
        self.mouse.last_click = None;
        if self.password(id) {
            return None;
        }
        let range = edit(id, |es| es.range());
        if range.is_empty() {
            return None;
        }
        let text = value(id).get(range.clone())?.to_owned();
        let actions = if editable(id).is_some() {
            Actions::COPY | Actions::MOVE
        } else {
            Actions::COPY
        };
        tree::with(|t| {
            if let Some(inp) = input_mut(t, id) {
                inp.dragged = Some(range);
            }
        });
        Some(Give::new(text).actions(actions).on_end(move |end| {
            let from = tree::with(|t| input_mut(t, id).and_then(|i| i.dragged.take()));
            if end == DragEnd::Dropped(Action::Move)
                && let Some(from) = from
            {
                replace(id, from, "", false);
            }
        }))
    }

    /// Whether the input is a password, which nothing is copied out of.
    fn password(&self, id: NodeId) -> bool {
        tree::with(|t| {
            t.get(id)
                .and_then(|n| n.input())
                .is_some_and(|i| i.password)
        })
    }

    /// Keys for the focused input; `None` for those it leaves to the window
    /// (Tab, Escape, and shortcuts it does not know).
    // Keysyms are named as xkb names them.
    #[allow(non_upper_case_globals)]
    fn input_key(
        &mut self,
        id: NodeId,
        sym: Keysym,
        text: &str,
        mods: Mods,
        ts: &mut TextSystem,
    ) -> Option<Response> {
        use keysyms::*;
        let multiline = multiline(id);
        let len = value(id).len();
        let (ctrl, shift) = (mods.ctrl, mods.shift);
        let k = sym.raw();
        let moved = |to: Option<(usize, Affinity)>| {
            if let Some((to, aff)) = to {
                edit(id, |es| es.move_to_with_affinity(to, aff, shift));
            }
            Some(Response::redraw())
        };
        let moved_plain = |to: usize| {
            edit(id, |es| {
                es.goal_x = None;
                es.move_to(to, shift);
            });
            Some(Response::redraw())
        };
        match k {
            KEY_Left | KEY_Right => {
                let left = k == KEY_Left;
                let collapsed = edit(id, |es| {
                    if es.has_selection() && !shift && !ctrl {
                        let r = es.range();
                        es.goal_x = None;
                        es.move_to(if left { r.start } else { r.end }, false);
                        true
                    } else {
                        false
                    }
                });
                if collapsed {
                    return Some(Response::redraw());
                }
                let m = match (left, ctrl) {
                    (true, false) => Motion::Previous,
                    (false, false) => Motion::Next,
                    (true, true) => Motion::PreviousWord,
                    (false, true) => Motion::NextWord,
                };
                moved(self.motion(id, m, ts))
            }
            KEY_Up | KEY_Down if multiline && !ctrl => moved(self.motion(
                id,
                if k == KEY_Up {
                    Motion::Up
                } else {
                    Motion::Down
                },
                ts,
            )),
            KEY_Up | KEY_Down => moved_plain(if k == KEY_Up { 0 } else { len }),
            KEY_Home | KEY_End if ctrl => moved_plain(if k == KEY_Home { 0 } else { len }),
            KEY_Home | KEY_End => moved(self.motion(
                id,
                if k == KEY_Home {
                    Motion::Home
                } else {
                    Motion::End
                },
                ts,
            )),
            KEY_BackSpace | KEY_Delete => {
                let (selected, cursor) =
                    edit(id, |es| (es.has_selection().then(|| es.range()), es.cursor));
                let range = match selected {
                    Some(r) => r,
                    None => {
                        let m = match (k == KEY_BackSpace, ctrl) {
                            (true, false) => Motion::Previous,
                            (true, true) => Motion::PreviousWord,
                            (false, false) => Motion::Next,
                            (false, true) => Motion::NextWord,
                        };
                        let to = self.motion(id, m, ts).map_or(cursor, |(o, _)| o);
                        to.min(cursor)..to.max(cursor)
                    }
                };
                if range.is_empty() {
                    return Some(Response::default());
                }
                Some(replace(id, range, "", false))
            }
            KEY_Return | KEY_KP_Enter if multiline && !ctrl => {
                let range = edit(id, |es| es.range());
                Some(replace(id, range, "\n", true))
            }
            KEY_Return | KEY_KP_Enter => {
                let h = tree::with(|t| {
                    t.get(id)
                        .map(|n| n.input().map(|i| i.on_submit.clone()).unwrap_or_default())
                });
                Some(Response::ran(call(h.unwrap_or_default())))
            }
            KEY_a | KEY_A if ctrl => {
                edit(id, |es| es.select(0..len));
                Some(Response::redraw())
            }
            KEY_c | KEY_C | KEY_Insert | KEY_x | KEY_X if ctrl => {
                let range = edit(id, |es| es.range());
                if range.is_empty() || self.password(id) {
                    return Some(Response::default());
                }
                let copied = value(id)[range.clone()].to_owned();
                let mut r = if k == KEY_x || k == KEY_X {
                    replace(id, range, "", false)
                } else {
                    Response::default()
                };
                r.copy = Some(copied.into());
                Some(r)
            }
            KEY_v | KEY_V if ctrl => {
                self.paste(id);
                Some(Response::default())
            }
            KEY_z | KEY_Z | KEY_y | KEY_Y if ctrl => {
                let Some((on_change, _)) = editable(id) else {
                    return Some(Response::default());
                };
                let redo = shift || k == KEY_y || k == KEY_Y;
                let value = value(id);
                let back = edit(id, |es| {
                    if redo {
                        es.redo(&value)
                    } else {
                        es.undo(&value)
                    }
                });
                Some(match back {
                    Some(text) => {
                        edit(id, |es| es.sent = Some(text.clone()));
                        on_change.iter().for_each(|h| h(text.clone()));
                        Response::ran(true)
                    }
                    None => Response::default(),
                })
            }
            _ if !ctrl && !mods.alt && !mods.logo && !text.is_empty() => {
                let range = edit(id, |es| es.range());
                Some(replace(id, range, text, true))
            }
            _ => None,
        }
    }
}

/// Where a selectable text's selection is.
pub(super) fn selected_mut(t: &mut Tree, id: NodeId) -> Option<&mut Selected> {
    match &mut t.get_mut(id)?.kind {
        Kind::Text(tn) => tn.select.as_mut(),
        _ => None,
    }
}

/// The input's value.
pub(super) fn value(id: NodeId) -> String {
    tree::with(|t| {
        t.get(id)
            .and_then(|n| n.input())
            .map_or_else(String::new, |i| i.value.clone())
    })
}

pub(super) fn multiline(id: NodeId) -> bool {
    tree::with(|t| {
        t.get(id)
            .and_then(|n| n.input())
            .is_some_and(|i| i.multiline)
    })
}

/// Has the boxes input `id` scrolls in show its cursor at the next frame,
/// where it is once what was typed is in: the line typed on, and the one
/// moved to. An input in no such box asks nothing, so that a frame is only
/// painted for it as it was before.
pub(super) fn show_cursor(id: NodeId) {
    tree::with(|t| {
        let mut at = id;
        while let Some(b) = t.box_parent(at) {
            if t.nodes[b].scroll_axis().is_some() {
                t.request_scroll(id, ScrollTo::IntoView);
                return;
            }
            at = b;
        }
    });
}

/// What is told of an edit of the input, and how long it may be: `None`
/// if it cannot be edited (read-only, disabled, or nothing would hear of it).
fn editable(id: NodeId) -> Option<(Vec<ChangeHandler>, Option<usize>)> {
    tree::with(|t| {
        if t.disabled(id) {
            return None;
        }
        let inp = t.get(id)?.input()?;
        inp.editable()
            .then(|| (inp.on_change.clone(), inp.max_length))
    })
}

/// `range` narrowed to whole characters of `text`.
fn whole(text: &str, range: Range<usize>) -> Range<usize> {
    let start = edit::floor_boundary(text, range.start);
    start..edit::floor_boundary(text, range.end).max(start)
}

/// Replaces `range` of input `id`'s text with `with`, the cursor after it.
pub(super) fn replace(id: NodeId, range: Range<usize>, with: &str, typing: bool) -> Response {
    let Some((on_change, max)) = editable(id) else {
        return Response::default();
    };
    let old = value(id);
    let range = whole(&old, range);
    let with = match max {
        Some(max) => edit::fit(&old, range.clone(), with, max),
        None => with,
    };
    let mut new = old.clone();
    new.replace_range(range.clone(), with);
    commit(id, &old, new, range.start + with.len(), typing, &on_change)
}

/// Gives input `id` the text `new` in place of `old`, with the cursor at
/// `cursor`: one step to undo, told to `on_change`. When the text comes out
/// the same, only the cursor moves.
fn commit(
    id: NodeId,
    old: &str,
    new: String,
    cursor: usize,
    typing: bool,
    on_change: &[ChangeHandler],
) -> Response {
    if new == old {
        edit(id, |es| es.move_to(cursor, false));
        return Response::redraw();
    }
    edit(id, |es| {
        es.record(old, typing);
        es.cursor = cursor;
        es.anchor = cursor;
        es.goal_x = None;
        es.sent = Some(new.clone());
    });
    // If the program does not take the edit, the cursor is put back in
    // the text at the next frame.
    tree::with(|t| {
        t.restyle(id, tree::Restyle::Own);
        t.mark(id);
    });
    on_change.iter().for_each(|h| h(new.clone()));
    Response::ran(true)
}

/// Puts `text`, dropped on input `id` at byte `offset` with `action`, into
/// it. When it was moved from elsewhere in the same input, taking it out
/// and putting it in are one step.
pub(super) fn drop_input_text(id: NodeId, offset: usize, text: &str, action: crate::dnd::Action) {
    let Some((on_change, max)) = editable(id) else {
        return;
    };
    let text = edit::normalize(text, multiline(id));
    let dragged = tree::with(|t| input_mut(t, id).and_then(|i| i.dragged.take()));
    let old = value(id);
    let mut at = edit::floor_boundary(&old, offset);
    let mut new = old.clone();
    if action == crate::dnd::Action::Move
        && let Some(from) = dragged
    {
        let from = whole(&old, from);
        // Let go of on itself: it stays, and the cursor goes there.
        if (from.start..=from.end).contains(&at) {
            edit(id, |es| {
                es.move_to(at, false);
                es.goal_x = None;
            });
            reshow(id);
            return;
        }
        new.replace_range(from.clone(), "");
        if at > from.end {
            at -= from.len();
        }
    }
    let with = match max {
        Some(max) => edit::fit(&new, at..at, &text, max),
        None => &text,
    };
    new.insert_str(at, with);
    let cursor = at + with.len();
    commit(id, &old, new, cursor, false, &on_change);
    reshow(id);
}

/// Puts `text` in place of what is selected in input `id`, if that is still
/// there to be edited.
fn put_pasted(id: NodeId, text: &str) {
    if editable(id).is_none() {
        return;
    }
    let range = edit(id, |es| es.range());
    let text = edit::normalize(text, multiline(id));
    replace(id, range, &text, false);
    show_cursor(id);
    reshow(id);
}

/// How many clicks a press on `node` makes with those just before it there,
/// as `last` (which it then is) remembers them.
pub(super) fn counted(last: &mut Option<LastClick>, node: NodeId, pos: Vec2) -> u32 {
    let pos = (pos.x, pos.y);
    let count = match &*last {
        Some(c)
            if c.node == node
                && time::now().saturating_duration_since(c.at) < MULTI_CLICK
                && (c.pos.0 - pos.0).abs() < CLICK_SLOP
                && (c.pos.1 - pos.1).abs() < CLICK_SLOP =>
        {
            c.count % 3 + 1
        }
        _ => 1,
    };
    *last = Some(LastClick {
        at: time::now(),
        node,
        pos,
        count,
    });
    count
}

#[cfg(test)]
mod tests {
    use super::super::tests::{BTN_LEFT, Rig};
    use super::*;
    use crate::dnd::{Done, Mime, Offer, Source};
    use crate::input::Cursor;
    use crate::reactive::{Signal, flush, signal};
    use crate::style::{Color, Font};
    use crate::view::{El, col, input, kind, row, span, text};
    use std::cell::RefCell;
    use std::rc::Rc;

    struct Form {
        name: Signal<String>,
        notes: Signal<String>,
        submitted: Signal<u32>,
    }

    fn form() -> (Form, Rig) {
        let f = Form {
            name: signal(String::new()),
            notes: signal(String::new()),
            submitted: signal(0),
        };
        let (name, notes, submitted) = (f.name, f.notes, f.submitted);
        let view = col()
            .padding(10.0)
            .gap(10.0)
            .child(
                input(name)
                    .w(200.0)
                    .placeholder("Name")
                    .on_change(move |t| name.set(t))
                    .on_submit(move || submitted.update(|n| *n += 1)),
            )
            .child(
                input(notes)
                    .w(200.0)
                    .multiline()
                    .on_change(move |t| notes.set(t)),
            );
        let mut r = Rig::new(view, (300.0, 300.0));
        r.ui.keyboard_focus(true);
        (f, r)
    }

    impl Rig {
        /// A key, then the flush the loop does after each event.
        fn key(&mut self, k: u32, text: &str, mods: Mods) -> Response {
            let r = self.ui.key(Keysym::from(k), text, true, mods, &mut self.ts);
            flush();
            r
        }

        /// What an input method does that knows how things are now.
        pub fn ime(
            &mut self,
            preedit: Option<(String, i32, i32)>,
            commit: Option<String>,
            delete: (u32, u32),
        ) {
            let now = self.ui.ime_state().expect("the input method is on");
            let edit = crate::input::ImeEdit::new(preedit, commit, delete);
            self.ui.ime(now.stretch, &edit);
            flush();
        }

        fn typed(&mut self, text: &str) {
            for c in text.chars() {
                // Keysyms of Latin-1 characters are their code points.
                self.key(c as u32, &c.to_string(), Mods::default());
            }
        }
    }

    const CTRL: Mods = Mods {
        ctrl: true,
        shift: false,
        alt: false,
        logo: false,
    };

    const SHIFT: Mods = Mods {
        ctrl: false,
        shift: true,
        alt: false,
        logo: false,
    };

    #[test]
    fn typing_editing_and_undo() {
        let (f, mut r) = form();
        r.key(keysyms::KEY_Tab, "\t", Mods::default());
        // Several keys before a frame: none is lost.
        r.typed("hello world");
        assert_eq!(f.name.get(), "hello world");
        r.frame();
        r.key(keysyms::KEY_BackSpace, "", CTRL);
        assert_eq!(f.name.get(), "hello ");
        r.key(keysyms::KEY_Home, "", Mods::default());
        r.typed("oh ");
        assert_eq!(f.name.get(), "oh hello ");
        r.key(keysyms::KEY_a, "a", CTRL);
        let copied = text_of(r.key(keysyms::KEY_x, "x", CTRL));
        assert_eq!(copied.as_deref(), Some("oh hello "));
        assert_eq!(f.name.get(), "");
        paste(&mut r, "pasted\nline");
        assert_eq!(f.name.get(), "pasted line", "one line keeps no line breaks");
        r.key(keysyms::KEY_z, "z", CTRL);
        assert_eq!(f.name.get(), "");
        r.key(keysyms::KEY_z, "z", CTRL);
        assert_eq!(f.name.get(), "oh hello ");
        r.key(keysyms::KEY_Return, "\r", Mods::default());
        assert_eq!(f.submitted.get(), 1);
    }

    #[test]
    fn a_value_the_program_puts_in_has_the_cursor_at_its_end() {
        let (f, mut r) = form();
        r.key(keysyms::KEY_Tab, "\t", Mods::default());
        r.typed("ab");
        r.key(keysyms::KEY_Left, "", Mods::default());
        // An edit's own value keeps the cursor where the edit left it…
        r.typed("x");
        assert_eq!(f.name.get(), "axb");
        // …one the program chose puts it at the end.
        f.name.set("chosen".into());
        flush();
        r.typed("!");
        assert_eq!(f.name.get(), "chosen!");
    }

    #[test]
    fn an_edit_the_program_does_not_take() {
        let value = signal(String::from("fixed"));
        let mut r = Rig::new(
            col().child(input(value).w(100.0).on_change(|_| {})),
            (200.0, 100.0),
        );
        r.ui.keyboard_focus(true);
        r.key(keysyms::KEY_Tab, "\t", Mods::default());
        r.typed("x");
        assert_eq!(super::value(r.ui.focus.node.unwrap()), "fixed");
    }

    #[test]
    fn multiline_and_clicks() {
        let (f, mut r) = form();
        if !r.ts.has_fonts() {
            return;
        }
        // The notes are below the name: 10 of padding, a line, 10 of gap.
        let line = Font::default().size * 1.25;
        let notes_y = 10.0 + line + 10.0;
        r.click(50.0, notes_y + 2.0);
        r.typed("ab");
        r.key(keysyms::KEY_Return, "\r", Mods::default());
        r.typed("cd");
        assert_eq!(f.notes.get(), "ab\ncd");
        r.frame();
        r.key(keysyms::KEY_Up, "", Mods::default());
        r.typed("X");
        assert_eq!(f.notes.get(), "abX\ncd");
        // A click at the start of the second line.
        r.frame();
        r.click(10.5, notes_y + line * 1.5);
        r.typed("Y");
        assert_eq!(f.notes.get(), "abX\nYcd");
        // A double click selects the word under it.
        r.frame();
        r.click(10.5, notes_y + 2.0);
        r.click(10.5, notes_y + 2.0);
        r.typed("Z");
        assert_eq!(f.notes.get(), "Z\nYcd");
    }

    #[test]
    fn a_multiline_input_in_a_scroll_keeps_its_cursor_in_view() {
        // A box four lines high, the input in it with a little room inside
        // its edges, as a text area is.
        let value = signal(String::new());
        let line = Font::default().size * 1.25;
        let view = col().child(
            crate::view::scroll().h(4.0 * line + 8.0).child(
                input(value)
                    .w(200.0)
                    .padding(4.0)
                    .multiline()
                    .on_change(move |t| value.set(t)),
            ),
        );
        let mut r = Rig::new(view, (300.0, 300.0));
        if !r.ts.has_fonts() {
            return;
        }
        r.ui.keyboard_focus(true);
        r.key(keysyms::KEY_Tab, "\t", Mods::default());
        let scrolled = || tree::with(|t| t.nodes.values().find(|n| n.scrolls()).unwrap().placed);
        let enter = |r: &mut Rig| {
            r.key(keysyms::KEY_Return, "\r", Mods::default());
            r.frame();
        };
        for _ in 0..3 {
            enter(&mut r);
        }
        assert_eq!(scrolled().scroll, 0.0, "four lines fit");
        for _ in 0..6 {
            enter(&mut r);
        }
        // Ten lines: the last, the one typed on, at the bottom with the
        // room under it, which is as far as the box goes.
        let p = scrolled();
        assert!(p.max_scroll > 0.0);
        assert_eq!(p.scroll, p.max_scroll);
        // Going up to the top line scrolls back as little as shows it.
        r.key(keysyms::KEY_Home, "", CTRL);
        r.frame();
        assert_eq!(scrolled().scroll, 0.0);
        // And down a line at a time, only once it goes past the bottom.
        for _ in 0..3 {
            r.key(keysyms::KEY_Down, "", Mods::default());
            r.frame();
        }
        assert_eq!(scrolled().scroll, 0.0, "the fourth line shows");
        r.key(keysyms::KEY_Down, "", Mods::default());
        r.frame();
        let down = scrolled().scroll;
        assert!((down - line).abs() < 0.5, "a line down: {down}");
    }

    #[test]
    fn a_double_click_past_the_end_of_a_line_takes_its_last_word() {
        let (value, mut r) = one(|v| input(v).multiline().on_change(move |t| v.set(t)));
        if !r.ts.has_fonts() {
            return;
        }
        r.typed("ab cd");
        r.key(keysyms::KEY_Return, "\r", Mods::default());
        r.typed("ef");
        r.frame();
        // Far to the right of the first line, which ends in a line break.
        let line = Font::default().size * 1.25;
        r.click(180.0, 10.0 + line / 2.0);
        r.click(180.0, 10.0 + line / 2.0);
        r.typed("Z");
        assert_eq!(value.get(), "ab Z\nef");
    }

    #[test]
    fn a_double_click_takes_the_word_it_is_on() {
        // In an input and in text, on the right half of a word's last character.
        let v = signal(String::from("今天天气很好"));
        let edited = input(v).w(200.0).on_change(move |t| v.set(t));
        let shown = text("今天天气很好").selectable();
        let mut r = Rig::new(
            col().padding(10.0).child(edited).child(shown),
            (300.0, 100.0),
        );
        if !r.ts.has_fonts() {
            return;
        }
        r.ui.keyboard_focus(true);
        let line = Font::default().size * 1.25;
        let mut b = r.ts.buffer(
            &[("今天", &Font::default())],
            crate::text::TextOptions::plain(false),
        );
        let x = 10.0 + r.ts.layout(&mut b, None).0 - 2.0;
        for row in [0.5, 1.5] {
            let y = 10.0 + line * row;
            r.click(x, y);
            r.click(x, y);
            let copied = text_of(r.key(keysyms::KEY_c, "", CTRL));
            assert_eq!(copied.as_deref(), Some("今天"), "row {row}");
        }
    }

    #[test]
    fn the_cursor_moves_from_after_a_line_break_the_text_ends_with() {
        let (value, mut r) = one(|v| input(v).multiline().on_change(move |t| v.set(t)));
        if !r.ts.has_fonts() {
            return;
        }
        let cursor = |r: &Rig| edit(r.ui.focus.node.unwrap(), |es| es.cursor);
        r.typed("ab");
        r.key(keysyms::KEY_Return, "\r", Mods::default());
        r.frame();
        assert_eq!(cursor(&r), 3);
        // Two lines high, the cursor on the second.
        let line = Font::default().size * 1.25;
        let id = r.ui.focus.node.unwrap();
        let h = tree::with(|t| t.get(id).unwrap().placed.rect.h);
        assert!((h - 2.0 * line).abs() < 1.0, "{h}");
        r.key(keysyms::KEY_Left, "", Mods::default());
        assert_eq!(cursor(&r), 2, "left, to the end of the line above");
        r.key(keysyms::KEY_Right, "", Mods::default());
        assert_eq!(cursor(&r), 3, "and right, back after the line break");
        r.key(keysyms::KEY_Up, "", Mods::default());
        assert_eq!(cursor(&r), 0, "up, to the line above");
        r.key(keysyms::KEY_Down, "", Mods::default());
        assert_eq!(cursor(&r), 3, "and down, to the empty last line");
        r.key(keysyms::KEY_BackSpace, "", Mods::default());
        assert_eq!(value.get(), "ab");
    }

    #[test]
    fn a_selection_shows_the_line_breaks_it_takes() {
        let (value, mut r) = one(|v| {
            input(v)
                .multiline()
                .selection_color(RED)
                .on_change(move |t| v.set(t))
        });
        if !r.ts.has_fonts() {
            return;
        }
        r.typed("ab");
        for _ in 0..2 {
            r.key(keysyms::KEY_Return, "\r", Mods::default());
        }
        r.typed("cd");
        r.key(keysyms::KEY_Return, "\r", Mods::default());
        assert_eq!(value.get(), "ab\n\ncd\n");
        r.frame();
        r.key(keysyms::KEY_a, "a", CTRL);
        let line = Font::default().size * 1.25;
        let mut painted = painted_in(&mut r, RED);
        painted.sort_by(|a, b| a[1].total_cmp(&b[1]).then(a[0].total_cmp(&b[0])));
        // Each line with letters, and a little past its end for its line
        // break; the empty line between them a little at its start; the
        // empty last line, whose start the selection ends at, not at all.
        assert_eq!(painted.len(), 5, "{painted:?}");
        let [ab, ab_break, empty, cd, cd_break] = [0, 1, 2, 3, 4].map(|i| painted[i]);
        for (text, brk) in [(ab, ab_break), (cd, cd_break)] {
            assert_eq!(brk[1], text[1], "on its line: {brk:?}");
            assert!(
                (brk[0] - (text[0] + text[2])).abs() <= 1.0,
                "after it: {brk:?}"
            );
            assert!(brk[2] >= 1.0 && brk[2] < line, "a little wide: {brk:?}");
        }
        assert_eq!(empty[0], 10.0, "at the start of the line: {empty:?}");
        assert!(
            (empty[1] - (10.0 + line)).abs() <= 1.0,
            "on the second line: {empty:?}"
        );
        assert!(
            empty[2] >= 1.0 && empty[2] < line,
            "a little wide: {empty:?}"
        );
        // From the empty line's start to the next line's: only it.
        r.key(keysyms::KEY_Up, "", Mods::default());
        r.key(keysyms::KEY_Up, "", Mods::default());
        r.key(keysyms::KEY_Down, "", SHIFT);
        let painted = painted_in(&mut r, RED);
        assert_eq!(painted.len(), 1, "{painted:?}");
        assert!((painted[0][1] - (10.0 + line)).abs() <= 1.0, "{painted:?}");
    }

    #[test]
    fn a_wrapped_line_s_break_shows_after_its_last_row() {
        let (_, mut r) = one(|v| {
            input(v)
                .multiline()
                .selection_color(RED)
                .on_change(move |t| v.set(t))
        });
        if !r.ts.has_fonts() {
            return;
        }
        r.typed("words enough to wrap at two hundred pixels wide");
        r.key(keysyms::KEY_Return, "\r", Mods::default());
        r.typed("x");
        r.frame();
        r.key(keysyms::KEY_a, "a", CTRL);
        let painted = painted_in(&mut r, RED);
        let rows = |p: &[[f32; 4]]| {
            let mut ys: Vec<f32> = p.iter().map(|r| r[1]).collect();
            ys.dedup();
            ys
        };
        let ys = rows(&painted);
        assert!(ys.len() >= 3, "two rows or more, then the x: {painted:?}");
        // Two pieces on the last row of the wrapped line, its text and its
        // break; one on each row before it and on the x.
        let wrapped_last = ys[ys.len() - 2];
        for y in &ys {
            let on = painted.iter().filter(|p| p[1] == *y).count();
            let want = if *y == wrapped_last { 2 } else { 1 };
            assert_eq!(on, want, "row at {y}: {painted:?}");
        }
    }

    #[test]
    fn input_method() {
        let (f, mut r) = form();
        r.key(keysyms::KEY_Tab, "\t", Mods::default());
        r.typed("ab");
        r.ime(Some(("ni".into(), 2, 2)), None, (0, 0));
        flush();
        assert_eq!(f.name.get(), "ab", "what is composed is not the text yet");
        r.frame();
        let st = r.ui.ime_state().expect("on while an input is focused");
        let around = st.context.surrounding.expect("it is told the text");
        assert_eq!((around.text.as_str(), around.cursor), ("ab", 2));
        r.ime(None, Some("你".into()), (0, 0));
        flush();
        assert_eq!(f.name.get(), "ab你");
        // Deleting around the cursor, then committing.
        r.ime(None, Some("好".into()), (3, 0));
        flush();
        assert_eq!(f.name.get(), "ab好");
        r.ui.keyboard_focus(false);
        assert!(r.ui.ime_state().is_none());
        let _ = BTN_LEFT;
    }

    /// One input, made by `make` from its value's signal, focused.
    fn one(make: impl FnOnce(Signal<String>) -> El<kind::Input>) -> (Signal<String>, Rig) {
        let value = signal(String::new());
        let view = col().padding(10.0).child(make(value).w(200.0));
        let mut r = Rig::new(view, (300.0, 100.0));
        r.ui.keyboard_focus(true);
        r.key(keysyms::KEY_Tab, "\t", Mods::default());
        (value, r)
    }

    /// The glyphs a frame paints, as their rects.
    fn glyphs(r: &mut Rig) -> Vec<[f32; 4]> {
        let out = r.frame().instances;
        let glyphs = out.iter().filter(|i| i.params[0] == crate::gpu::KIND_GLYPH);
        glyphs.map(|i| i.rect).collect()
    }

    #[test]
    fn a_password_shows_dots_and_gives_nothing_away() {
        let hidden = signal(true);
        let (value, mut r) = one(|v| input(v).password(hidden).on_change(move |t| v.set(t)));
        r.typed("pä ss");
        assert_eq!(value.get(), "pä ss");
        if r.ts.has_fonts() {
            let dots = glyphs(&mut r);
            assert_eq!(dots.len(), 5, "a dot for each, the space too");
            assert!(dots.iter().all(|d| d[2..] == dots[0][2..]), "{dots:?}");
            hidden.set(false);
            let shown = glyphs(&mut r);
            assert_eq!(shown.len(), 4, "shown, the space is no glyph: {shown:?}");
            hidden.set(true);
            r.frame();
        }
        // The cursor moves through it as through the text.
        r.key(keysyms::KEY_Left, "", Mods::default());
        r.key(keysyms::KEY_Left, "", Mods::default());
        r.typed("_");
        assert_eq!(value.get(), "pä _ss");
        r.key(keysyms::KEY_a, "a", CTRL);
        assert_eq!(copied(&mut r), None, "nothing copied");
        let cut = text_of(r.key(keysyms::KEY_x, "x", CTRL));
        assert_eq!(cut, None, "nor cut");
        assert_eq!(value.get(), "pä _ss");
        let st = r.ui.ime_state().expect("the input method is on");
        assert!(st.context.password, "{st:?}");
        assert_eq!(st.context.surrounding, None);
        // A double click selects all of it, not a word.
        r.frame();
        r.click(20.0, 15.0);
        r.click(20.0, 15.0);
        r.typed("n");
        assert_eq!(value.get(), "n");
    }

    #[test]
    fn a_read_only_input_is_selected_and_copied_but_not_edited() {
        let value = signal(String::from("fixed"));
        let changed = signal(0);
        let view = col()
            .padding(10.0)
            .child(input(value).w(200.0).read_only(true).on_change(move |t| {
                changed.update(|n| *n += 1);
                value.set(t)
            }));
        let mut r = Rig::new(view, (300.0, 100.0));
        r.ui.keyboard_focus(true);
        r.key(keysyms::KEY_Tab, "\t", Mods::default());
        r.typed("x");
        r.key(keysyms::KEY_BackSpace, "", Mods::default());
        paste(&mut r, "pasted");
        r.key(keysyms::KEY_a, "a", CTRL);
        paste(&mut r, "pasted");
        let cut = text_of(r.key(keysyms::KEY_x, "x", CTRL));
        assert_eq!(cut.as_deref(), Some("fixed"), "cutting copies");
        assert_eq!((value.get().as_str(), changed.get()), ("fixed", 0));
        assert!(r.ui.ime_state().is_none(), "no input method");
    }

    #[test]
    fn what_goes_past_the_max_length_is_left_out() {
        let (value, mut r) = one(|v| input(v).max_length(4).on_change(move |t| v.set(t)));
        r.typed("abcdef");
        assert_eq!(value.get(), "abcd");
        r.key(keysyms::KEY_Home, "", Mods::default());
        r.key(keysyms::KEY_Delete, "", Mods::default());
        paste(&mut r, "XYZ");
        assert_eq!(value.get(), "Xbcd", "as much of the paste as fits");
        r.ime(None, Some("你好".into()), (0, 0));
        flush();
        assert_eq!(value.get(), "Xbcd", "nor what the input method commits");
        // Replacing makes room.
        r.key(keysyms::KEY_a, "a", CTRL);
        paste(&mut r, "🇨🇭🇨🇭🇨🇭🇨🇭🇨🇭");
        assert_eq!(value.get(), "🇨🇭🇨🇭🇨🇭🇨🇭", "four flags");
    }

    #[test]
    fn an_empty_centered_input_has_its_cursor_in_the_middle() {
        let (_, mut r) = one(|v| {
            input(v)
                .align(crate::style::TextAlign::Center)
                .on_change(move |t| v.set(t))
        });
        r.frame();
        let id = r.ui.focused_input().unwrap();
        let caret = tree::with(|t| t.get(id).unwrap().input().unwrap().edit.caret);
        // The input's content is at 10 and 200 wide.
        let x = caret.expect("a cursor")[0];
        assert!((x - 110.0).abs() < 1.0, "{x}");
        if r.ts.has_fonts() {
            r.typed("mm");
            let g = glyphs(&mut r);
            let (l, rt) = (g[0][0], g[1][0] + g[1][2]);
            assert!(((l + rt) / 2.0 - 110.0).abs() < 2.0, "centered: {l}..{rt}");
        }
    }

    #[test]
    fn a_click_says_the_modifiers_held() {
        let got: Signal<Option<Mods>> = signal(None);
        let mut r = Rig::new(
            col()
                .size(100.0, 100.0)
                .on_click(move |c| got.set(Some(c.mods))),
            (200.0, 200.0),
        );
        r.ui.set_mods(CTRL);
        r.click(50.0, 50.0);
        assert_eq!(got.get(), Some(CTRL));
        r.ui.set_mods(Mods::default());
        r.click(50.0, 50.0);
        assert_eq!(got.get(), Some(Mods::default()));
    }

    /// Copies what the focused text has selected, as Ctrl+C does.
    fn copied(r: &mut Rig) -> Option<String> {
        text_of(r.key(keysyms::KEY_c, "c", CTRL))
    }

    /// The text of what an input asked to be put on the clipboard.
    fn text_of(r: Response) -> Option<String> {
        r.copy?.as_text()
    }

    /// Puts `text` on the clipboard and pastes it, as Ctrl+V does.
    fn paste(r: &mut Rig, text: &str) {
        crate::set_clipboard(text);
        r.key(keysyms::KEY_v, "v", CTRL);
        crate::task::run(std::time::Instant::now());
        flush();
    }

    /// What another program is slow to write: each read waits to be told
    /// what came.
    #[derive(Default)]
    struct Slow(RefCell<Vec<Done>>);

    impl Source for Slow {
        fn read(&self, _: &Mime, done: Done) {
            self.0.borrow_mut().push(done);
        }
    }

    /// A clipboard as another program has it, and its reads.
    fn slow_clipboard() -> Rc<Slow> {
        let slow = Rc::new(Slow::default());
        crate::clipboard::show(Some(Offer::new(vec![Mime::TEXT], slow.clone())));
        slow
    }

    fn comes(slow: &Slow, n: usize, what: Option<&str>) {
        let done = slow.0.borrow_mut().remove(n);
        done.give(what.map(|s| s.as_bytes().to_vec()));
        crate::task::run(std::time::Instant::now());
        flush();
    }

    #[test]
    fn of_several_pastes_waited_for_only_the_last_comes() {
        let (value, mut r) = one(|v| input(v).on_change(move |t| v.set(t)));
        let slow = slow_clipboard();
        r.key(keysyms::KEY_v, "v", CTRL);
        r.key(keysyms::KEY_v, "v", CTRL);
        crate::task::run(std::time::Instant::now());
        let wanted = |n: usize| slow.0.borrow()[n].wanted();
        assert!(!wanted(0) && wanted(1), "the first need not be read on");
        comes(&slow, 1, Some("second"));
        comes(&slow, 0, Some("first"));
        assert_eq!(value.get(), "second");
    }

    #[test]
    fn ctrl_insert_copies_from_an_input() {
        let (value, mut r) = one(|v| input(v).on_change(move |t| v.set(t)));
        r.typed("copied");
        assert!(text_of(r.key(keysyms::KEY_Insert, "", CTRL)).is_none());
        r.key(keysyms::KEY_a, "a", CTRL);
        let got = text_of(r.key(keysyms::KEY_Insert, "", CTRL));
        assert_eq!(got.as_deref(), Some("copied"));
        assert_eq!(value.get(), "copied", "copied, not cut");
        // By itself it is no key of an input's.
        let alone = text_of(r.key(keysyms::KEY_Insert, "", Mods::default()));
        assert_eq!(alone, None);
    }

    #[test]
    fn a_paste_goes_to_the_input_it_was_asked_in() {
        let (f, mut r) = form();
        r.key(keysyms::KEY_Tab, "\t", Mods::default());
        let slow = slow_clipboard();
        r.key(keysyms::KEY_v, "v", CTRL);
        crate::task::run(std::time::Instant::now());
        r.key(keysyms::KEY_Tab, "", Mods::default());
        comes(&slow, 0, Some("here"));
        assert_eq!(
            (f.name.get().as_str(), f.notes.get().as_str()),
            ("here", "")
        );
    }

    #[test]
    fn a_paste_with_no_text_takes_nothing_away() {
        let (value, mut r) = one(|v| input(v).on_change(move |t| v.set(t)));
        r.typed("keep");
        r.key(keysyms::KEY_a, "a", CTRL);
        // Nothing there, nothing that is text, and text that could not be
        // read or never came.
        crate::clipboard::show(None);
        r.key(keysyms::KEY_v, "v", CTRL);
        crate::set_clipboard(Content::new().bytes(Mime::PNG, b"x".as_slice()));
        r.key(keysyms::KEY_v, "v", CTRL);
        crate::task::run(std::time::Instant::now());
        for came in [None, Some("")] {
            let slow = slow_clipboard();
            r.key(keysyms::KEY_v, "v", CTRL);
            crate::task::run(std::time::Instant::now());
            comes(&slow, 0, came);
        }
        flush();
        assert_eq!(value.get(), "keep");
        paste(&mut r, "new");
        assert_eq!(value.get(), "new", "in place of what is selected");
    }

    /// The mouse pressed at `from`, moved to `to` and let go.
    fn drag(r: &mut Rig, from: (f32, f32), to: (f32, f32)) {
        r.ui.pointer_move(from.0, from.1, &mut r.ts);
        r.ui.button(BTN_LEFT, true, &mut r.ts);
        r.ui.pointer_move(to.0, to.1, &mut r.ts);
        r.ui.button(BTN_LEFT, false, &mut r.ts);
        flush();
    }

    /// The middle of the first line of a text 10 in from the window's corner.
    fn first_line() -> f32 {
        10.0 + Font::default().size * 1.25 / 2.0
    }

    #[test]
    fn a_selectable_text_is_selected_and_copied() {
        let view = col()
            .padding(10.0)
            .items_start()
            .child(text("hello brave").span(span(" world")).selectable());
        let mut r = Rig::new(view, (300.0, 100.0));
        if !r.ts.has_fonts() {
            return;
        }
        r.ui.keyboard_focus(true);
        let y = first_line();
        assert_eq!(r.ui.cursor(), Cursor::Default);
        r.ui.pointer_move(12.0, y, &mut r.ts);
        assert_eq!(r.ui.cursor(), Cursor::Text);

        // From the start to past the end, spans and all.
        drag(&mut r, (10.0, y), (290.0, y));
        assert_eq!(copied(&mut r).as_deref(), Some("hello brave world"));
        // A press that does not move selects nothing.
        std::thread::sleep(MULTI_CLICK);
        r.click(12.0, y);
        assert_eq!(copied(&mut r), None);
        // A double press, the word; a triple, all of it.
        r.click(12.0, y);
        assert_eq!(copied(&mut r).as_deref(), Some("hello"));
        r.click(12.0, y);
        assert_eq!(copied(&mut r).as_deref(), Some("hello brave world"));
        // Ctrl+A, all of it.
        r.click(12.0, y);
        std::thread::sleep(MULTI_CLICK);
        r.click(12.0, y);
        r.key(keysyms::KEY_a, "a", CTRL);
        assert_eq!(copied(&mut r).as_deref(), Some("hello brave world"));
    }

    /// Text cut off is selected as it was written: what its "…" stands
    /// for goes with it, and what is after it is not mistaken for it.
    #[test]
    fn a_cut_texts_selection_is_of_the_text_it_was() {
        use crate::style::Ellipsis;
        let whole = "alpha/beta/gamma/delta/epsilon/zeta/eta/theta";
        for at in [Ellipsis::Start, Ellipsis::Middle, Ellipsis::End] {
            let view = col()
                .padding(10.0)
                .child(text(whole).ellipsis(at).selectable());
            let mut r = Rig::new(view, (160.0, 100.0));
            if !r.ts.has_fonts() {
                return;
            }
            r.ui.keyboard_focus(true);
            let y = first_line();
            drag(&mut r, (10.0, y), (159.0, y));
            assert_eq!(copied(&mut r).as_deref(), Some(whole), "{at:?}");
            // Pressed on, what is selected would be dragged out of it.
            let unselect = |r: &mut Rig| {
                r.click(80.0, y);
                std::thread::sleep(MULTI_CLICK);
            };
            // The last thirty pixels of it alone.
            unselect(&mut r);
            drag(&mut r, (149.0, y), (119.0, y));
            let end = copied(&mut r).unwrap();
            assert!(whole.ends_with(&end), "{at:?}: {end}");
            if at != Ellipsis::End {
                assert!(end.len() < 10, "{at:?}: {end}");
            }
            // And the first thirty.
            unselect(&mut r);
            drag(&mut r, (10.0, y), (40.0, y));
            let start = copied(&mut r).unwrap();
            assert!(whole.starts_with(&start), "{at:?}: {start}");
            if at != Ellipsis::Start {
                assert!(start.len() < 10, "{at:?}: {start}");
            }
        }
    }

    #[test]
    fn a_selection_shows_while_its_text_is_focused() {
        let words = signal(String::from("hello world"));
        let view = col()
            .padding(10.0)
            .items_start()
            .child(
                text(words)
                    .selectable()
                    .selection_color(Color::hex(0x00ff00)),
            )
            .child(row().size(50.0, 20.0).on_click(|_| {}));
        let mut r = Rig::new(view, (300.0, 100.0));
        if !r.ts.has_fonts() {
            return;
        }
        r.ui.keyboard_focus(true);
        let green = |r: &mut Rig| {
            let frame = r.frame();
            frame
                .instances
                .iter()
                .filter(|i| i.fill == Color::hex(0x00ff00).to_array())
                .count()
        };
        let y = first_line();
        drag(&mut r, (10.0, y), (290.0, y));
        assert_eq!(green(&mut r), 1);
        r.ui.keyboard_focus(false);
        assert_eq!(green(&mut r), 0, "not while the window is not");
        r.ui.keyboard_focus(true);
        // Something else pressed takes the focus.
        let below = 10.0 + Font::default().size * 1.25 + 10.0;
        r.click(20.0, below);
        assert_eq!(green(&mut r), 0);
        // The text changed lets go of what was selected.
        drag(&mut r, (10.0, y), (290.0, y));
        words.set("bye".into());
        r.frame();
        assert_eq!(copied(&mut r), None);
    }

    #[test]
    fn pressing_a_selectable_text_still_clicks_what_it_is_in() {
        let (row_clicks, link_clicks) = (signal(0), signal(0));
        let view = col().padding(10.0).items_start().child(
            row()
                .on_click(move |_| row_clicks.update(|n| *n += 1))
                .child(
                    text("see ")
                        .span(span("here").on_click(move |_| link_clicks.update(|n| *n += 1)))
                        .selectable(),
                ),
        );
        let mut r = Rig::new(view, (300.0, 100.0));
        if !r.ts.has_fonts() {
            return;
        }
        r.ui.keyboard_focus(true);
        let y = first_line();
        r.click(12.0, y);
        assert_eq!(row_clicks.get(), 1);
        // The link is after "see ".
        let link = tree::with(|t| {
            let text = t.nodes.iter().find(|(_, n)| n.selectable()).unwrap().0;
            t.nodes[t.nodes[text].link.children[0]].placed.rect
        });
        std::thread::sleep(MULTI_CLICK);
        r.click(link.x + link.w / 2.0, y);
        assert_eq!((row_clicks.get(), link_clicks.get()), (1, 1));
        // A drag selects, and clicks nothing.
        drag(&mut r, (10.0, y), (290.0, y));
        assert_eq!((row_clicks.get(), link_clicks.get()), (1, 1));
        assert_eq!(copied(&mut r).as_deref(), Some("see here"));
    }

    #[test]
    fn text_that_is_not_selectable_is_not_selected() {
        let view = col().padding(10.0).items_start().child(text("hello world"));
        let mut r = Rig::new(view, (300.0, 100.0));
        r.ui.keyboard_focus(true);
        let y = first_line();
        drag(&mut r, (10.0, y), (290.0, y));
        assert_eq!(r.ui.focus.node, None);
        r.key(keysyms::KEY_a, "a", CTRL);
        assert_eq!(copied(&mut r), None);
    }

    #[test]
    fn a_selectable_texts_selection_is_dragged_out() {
        use crate::dnd::{Actions, Mime};
        let view = col()
            .padding(10.0)
            .items_start()
            .child(text("hello brave").span(span(" world")).selectable());
        let mut r = Rig::new(view, (300.0, 100.0));
        if !r.ts.has_fonts() {
            return;
        }
        r.ui.keyboard_focus(true);
        let y = first_line();
        // Double click selects "hello".
        r.click(12.0, y);
        r.click(12.0, y);
        assert_eq!(copied(&mut r).as_deref(), Some("hello"));
        std::thread::sleep(MULTI_CLICK);

        // Pressing inside the selection and dragging past the slop drags it out.
        r.ui.pointer_move(14.0, y, &mut r.ts);
        r.ui.button(BTN_LEFT, true, &mut r.ts);
        assert!(r.ui.pointer_move(16.0, y, &mut r.ts).drag_out.is_none());
        let out =
            r.ui.pointer_move(40.0, y, &mut r.ts)
                .drag_out
                .expect("dragged out");
        assert_eq!(out.give.allowed(), Actions::COPY);
        assert_eq!(&*out.give.content.data(&Mime::TEXT).unwrap(), b"hello");
        assert_eq!(copied(&mut r).as_deref(), Some("hello"));
    }

    #[test]
    fn an_inputs_selection_is_dragged_out_and_moved() {
        use crate::dnd::fake::Fake;
        use crate::dnd::{Action, Actions, DragEnd, Mime};
        let (value, mut r) = one(|v| input(v).on_change(move |t| v.set(t)));
        if !r.ts.has_fonts() {
            return;
        }
        r.typed("hello world");
        r.frame();
        let y = first_line();
        let id = r.ui.focused_input().unwrap();
        // Select "hello " (0..6).
        edit(id, |es| es.select(0..6));
        r.frame();

        // Dragging it out and copying leaves the input as it was.
        r.ui.pointer_move(15.0, y, &mut r.ts);
        r.ui.button(BTN_LEFT, true, &mut r.ts);
        let mut out =
            r.ui.pointer_move(40.0, y, &mut r.ts)
                .drag_out
                .expect("dragged out");
        assert_eq!(out.give.allowed(), Actions::COPY | Actions::MOVE);
        assert_eq!(&*out.give.content.data(&Mime::TEXT).unwrap(), b"hello ");
        out.give.end(DragEnd::Dropped(Action::Copy));
        flush();
        assert_eq!(value.get(), "hello world");

        // Moving it to another program takes it out, and Ctrl+Z brings it back.
        r.ui.pointer_move(15.0, y, &mut r.ts);
        r.ui.button(BTN_LEFT, true, &mut r.ts);
        let mut out =
            r.ui.pointer_move(40.0, y, &mut r.ts)
                .drag_out
                .expect("dragged out");
        out.give.end(DragEnd::Dropped(Action::Move));
        flush();
        assert_eq!(value.get(), "world");
        r.key(keysyms::KEY_z, "z", CTRL);
        assert_eq!(value.get(), "hello world");

        // Moving "world" (6..11) to the start of the same input is one undo step.
        r.frame();
        edit(id, |es| es.select(6..11));
        r.frame();
        let mut word_x = 50.0;
        for x in 10..200 {
            if r.ui.offset_at(id, x as f32, y, &mut r.ts) == 8 {
                word_x = x as f32;
                break;
            }
        }
        r.ui.pointer_move(word_x, y, &mut r.ts);
        r.ui.button(BTN_LEFT, true, &mut r.ts);
        let mut out =
            r.ui.pointer_move(word_x + 20.0, y, &mut r.ts)
                .drag_out
                .expect("dragged out");
        let src = Fake::new(&[(&Mime::TEXT, b"world")]);
        src.action.set(Some(Action::Move));
        // Its own selection is moved rather than copied.
        let take =
            r.ui.drop_enter(10.5, y, src.offer(), &mut r.ts)
                .accept
                .unwrap();
        assert_eq!(take.preferred, Action::Move);
        r.ui.drop_release();
        crate::task::run(std::time::Instant::now());
        out.give.end(DragEnd::Dropped(Action::Move));
        flush();
        assert_eq!(value.get(), "worldhello ");
        r.key(keysyms::KEY_z, "z", CTRL);
        assert_eq!(value.get(), "hello world");
    }

    /// The rects a frame paints in `c`: the cursor, given a color of its own.
    fn painted_in(r: &mut Rig, c: Color) -> Vec<[f32; 4]> {
        let out = r.frame().instances;
        let c = c.to_array();
        out.iter().filter(|i| i.fill == c).map(|i| i.rect).collect()
    }

    const RED: Color = Color::rgba(1.0, 0.0, 0.0, 1.0);

    fn red(motion: crate::CaretMotion, width: f32, smooth: bool) -> crate::Caret {
        crate::Caret {
            motion,
            color: Some(RED),
            width,
            smooth,
        }
    }

    #[test]
    fn a_cursor_blinks_at_its_times_and_shows_again_when_typed() {
        let own = time::Own::new();
        let t0 = time::now();
        let caret = red(crate::CaretMotion::Blink, 3.0, false);
        let (_, mut r) = one(|v| input(v).caret(caret).on_change(move |t| v.set(t)));
        let shown = painted_in(&mut r, RED);
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert_eq!(shown[0][2], 3.0, "as wide as told");
        assert!(!r.ui.animating(), "a blink is not a frame at every frame");
        let due = r.ui.deadline().expect("a blink to come");
        assert_eq!(due, t0 + std::time::Duration::from_millis(600));

        assert!(!r.ui.tick(t0).redraw, "nothing yet");
        own.advance(std::time::Duration::from_millis(600));
        assert!(r.ui.tick(time::now()).redraw);
        assert!(painted_in(&mut r, RED).is_empty(), "hidden");
        let id = r.ui.focused_input().unwrap();
        let ime = tree::with(|t| t.get(id).unwrap().input().unwrap().edit.caret);
        assert!(ime.is_some(), "the input method still knows where it is");

        r.typed("a");
        assert_eq!(painted_in(&mut r, RED).len(), 1, "shown again once typed");
    }

    #[test]
    fn a_cursor_not_painted_asks_for_no_more_frames() {
        let own = time::Own::new();
        let (_, mut r) = one(|v| input(v).on_change(move |t| v.set(t)));
        r.frame();
        let due = r.ui.deadline().expect("a blink to come");
        own.advance(std::time::Duration::from_millis(600));
        assert!(r.ui.tick(time::now()).redraw);
        // No frame painted it (as when it is scrolled out of sight).
        assert_eq!(r.ui.deadline(), None);
        assert!(!r.ui.tick(time::now()).redraw);
        r.frame();
        assert!(
            r.ui.deadline().is_some_and(|d| d > due),
            "painted, it blinks on"
        );
    }

    #[test]
    fn a_still_cursor_wants_no_frames() {
        let _own = time::Own::new();
        let caret = red(crate::CaretMotion::Still, 1.0, false);
        let (_, mut r) = one(|v| input(v).caret(caret).on_change(move |t| v.set(t)));
        assert_eq!(painted_in(&mut r, RED).len(), 1);
        assert_eq!(r.ui.deadline(), None);
        assert!(!r.ui.animating());
    }

    #[test]
    fn a_smooth_cursor_glides_as_it_is_typed_on() {
        let own = time::Own::new();
        let caret = red(crate::CaretMotion::Still, 1.0, true);
        let (_, mut r) = one(|v| input(v).caret(caret).on_change(move |t| v.set(t)));
        if !r.ts.has_fonts() {
            return;
        }
        let x0 = painted_in(&mut r, RED)[0][0];
        r.typed("mm");
        let x = painted_in(&mut r, RED)[0][0];
        assert_eq!(x, x0, "it has not moved yet");
        assert!(
            r.ui.animating(),
            "the frame that found it moved began a glide"
        );
        let id = r.ui.focused_input().unwrap();
        let to = tree::with(|t| t.get(id).unwrap().input().unwrap().edit.caret).unwrap()[0];
        own.advance(std::time::Duration::from_millis(50));
        let x = painted_in(&mut r, RED)[0][0];
        assert!(x > x0 && x < to, "{x0} < {x} < {to}");
        own.advance(std::time::Duration::from_millis(100));
        assert_eq!(painted_in(&mut r, RED)[0][0], to.round());
        assert!(!r.ui.animating(), "there");
    }

    #[test]
    fn the_theme_s_cursor_is_followed_until_one_is_told() {
        let theme = crate::theme::theme();
        let (_, mut r) = one(|v| input(v).on_change(move |t| v.set(t)));
        let id = r.ui.focused_input().unwrap();
        let width = || tree::with(|t| t.get(id).unwrap().input().unwrap().caret.width);
        assert_eq!(width(), 1.0);
        let before = theme.get_untracked();
        let mut wide = before.clone();
        wide.caret.width = 4.0;
        theme.set(wide);
        r.frame();
        assert_eq!(width(), 4.0);
        let measured = tree::with(|t| t.get(id).unwrap().placed.content.w);
        assert_eq!(
            measured, 200.0,
            "its width is its own; only its content takes the room"
        );
        theme.set(before);
        flush();
        assert_eq!(width(), 1.0);
    }
}
