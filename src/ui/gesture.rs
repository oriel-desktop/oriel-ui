//! Pointers and gestures.
//!
//! The mouse's left button and every finger are pointers, each followed
//! from going down to coming up. When one goes down, what the nodes under
//! it (nearest first) recognize joins an arena of its own: a tap, a drag
//! (either way, or one), and for a finger a long press, a pinch and the
//! scrolling of a scrolled box. They compete until one wins:
//!
//! - Moving further than the slop rules out taps and long presses; the
//!   nearest drag that may go the way it moved wins, or a box that scrolls
//!   that way (a vertical list keeps a horizontal swipe for a card in it).
//! - A long press wins when its time is up without that. The mouse has
//!   none: it has a right button for what holding a finger brings out (a
//!   menu), and a slow click, or a press held before a drag, is not
//!   meant as one.
//! - What can be dragged out of the app (`on_drag_out`) is a drag either
//!   way for the mouse, and for a finger is won by holding as a long press
//!   is, so that a finger moving over it still scrolls. Winning, it is
//!   asked what it gives; the compositor then has the pointer
//!   (`Response::drag_out`) and it is let go of here, as nothing more of
//!   it comes. One that gives nothing is out, and the rest go on.
//! - A tap wins when the pointer comes up over what it pressed.
//! - Two fingers on a node that pinches make a pinch once the distance
//!   between them or their angle changes enough; it wins both.
//!
//! The others are dropped. The winner then has the pointer until it comes
//! up, wherever it goes: what a drag is told does not depend on what the
//! pointer is over; one whose node is disabled meanwhile is cancelled. A
//! mouse press on a node that only drags starts the drag
//! at once, so that a slider follows the pointer from the press.
//!
//! An `on_pointer_down` that takes the press keeps the mouse from all this;
//! whether it is asked before what is nearer, and what comes of the other
//! buttons meanwhile, is `capture.rs`.
//!
//! The mouse's other buttons are no part of this: a right or middle click
//! is a press and a release over the same node (`events.rs`).
//!
//! A finger that scrolls a box moves it, with some give past its ends, and
//! one that lets go fast leaves it coasting, until it stops or another
//! finger catches it (`scroll.rs`, which the wheel and touchpad go by too).
//! Pinches on the touchpad come from the compositor already recognized and
//! go to the nearest node under the pointer that pinches.

use std::collections::VecDeque;
use std::f32::consts::{PI, TAU};
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::Ui;
use super::events::Response;
use crate::dnd::{DragStart, Give};
use crate::geom::{Rect, Vec2};
use crate::input::Mods;
use crate::input::Phase as WPhase;
use crate::text::TextSystem;
use crate::tree::{self, Axis, Handlers, NodeId};

/// What a gesture came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Device {
    Mouse,
    Touch,
    Touchpad,
    /// Enter or Space on a focused element.
    Keyboard,
}

/// Where a continuous gesture is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Start,
    Update,
    /// It ended as the user meant it to.
    End,
    /// It was taken over (by another gesture, or the compositor), or the
    /// element was disabled: what it did may be undone.
    Cancel,
}

/// A button of the mouse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

/// A click or tap. `pos` is in the window, `local` in the element.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Click {
    pub pos: Vec2,
    pub local: Vec2,
    /// Where the element is in the window.
    pub bounds: Rect,
    /// 1, 2 for a double click, 3 for a triple one.
    pub count: u32,
    /// The button it was made with: the left one for `on_click` (as a tap
    /// and Enter are), the right for `on_right_click` (as the Menu key is).
    pub button: Button,
    pub device: Device,
    /// The modifiers held on the keyboard as it was made (a Ctrl-click),
    /// or with the key that made it.
    pub mods: Mods,
}

/// A finger held without moving.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LongPress {
    pub pos: Vec2,
    pub local: Vec2,
    pub bounds: Rect,
}

/// A drag: a pointer moved while pressed, from `start`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Drag {
    pub phase: Phase,
    pub start: Vec2,
    pub pos: Vec2,
    pub local: Vec2,
    /// How far it moved since it was last told; at the start, since the press.
    pub delta: Vec2,
    /// Logical pixels a second, over the last moments: at the end, how fast
    /// it was let go.
    pub velocity: Vec2,
    pub bounds: Rect,
    pub device: Device,
}

/// Two fingers (or a touchpad's pinch) scaling, turning and moving.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pinch {
    pub phase: Phase,
    /// The point between the fingers (the pointer, on a touchpad).
    pub focus: Vec2,
    pub local: Vec2,
    /// How much it scaled since it started, and since it was last told.
    pub scale: f32,
    pub scale_delta: f32,
    /// How much it turned (radians, clockwise) since it started, and since
    /// it was last told.
    pub rotation: f32,
    pub rotation_delta: f32,
    /// How far the focus moved since it was last told.
    pub pan_delta: Vec2,
    pub bounds: Rect,
    pub device: Device,
}

/// What an element is asked when a drag out of the app begins on it.
pub(crate) type OutHandler = Rc<dyn Fn(&DragStart) -> Option<Give>>;

/// What the user began to drag out of the surface (`Response::drag_out`):
/// what is given, and the finger that drags it, or the mouse.
#[derive(Debug)]
pub struct DragOut {
    pub give: Give,
    pub finger: Option<i32>,
}

/// What `node` competes with for a pointer of `device` that goes down on it.
fn wants(node: &tree::Node, device: Device) -> impl Iterator<Item = Want> + use<> {
    let touch = device == Device::Touch;
    let mouse = device == Device::Mouse;
    let g = node.handlers();
    [
        (node.clickable() || (touch && node.input().is_some())).then_some(Want::Tap),
        (touch && node.handles(|g| &g.long_press)).then_some(Want::LongPress),
        g.and_then(|g| g.drag.as_ref())
            .map(|&(axis, _)| Want::Drag(axis)),
        g.is_some_and(|g| g.drag_out.is_some())
            .then_some(Want::DragOut),
        (touch && g.is_some_and(|g| g.pinch.is_some())).then_some(Want::Pinch),
        (touch && node.scrolls()).then_some(Want::Scroll),
        (mouse && node.selectable()).then_some(Want::Select),
    ]
    .into_iter()
    .flatten()
}

/// Whether `node` recognizes anything of the mouse's left button.
pub(super) fn takes_mouse(node: &tree::Node) -> bool {
    wants(node, Device::Mouse).next().is_some()
}

/// The mouse's left button; fingers are their ids plus one.
pub(super) const MOUSE: u32 = 0;
/// How far a pointer may move and still tap.
pub(super) const MOUSE_SLOP: f32 = 4.0;
const TOUCH_SLOP: f32 = 8.0;
const LONG_PRESS: Duration = Duration::from_millis(500);
/// How much two fingers scale or turn (radians) before they are a pinch.
const PINCH_SCALE: f32 = 0.05;
const PINCH_TURN: f32 = 0.08;
/// How long velocity is measured over.
const VELOCITY_WINDOW: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Want {
    Tap,
    LongPress,
    Drag(Option<Axis>),
    Scroll,
    Pinch,
    /// The mouse selecting a text: a drag either way.
    Select,
    /// Dragged out of the app: the mouse moving either way, or a finger held.
    DragOut,
}

/// A recognizer in an arena: a node and what it recognizes.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Member {
    node: NodeId,
    want: Want,
}

/// A pointer that is down.
struct Track {
    id: u32,
    device: Device,
    start: Vec2,
    start_at: Instant,
    pos: Vec2,
    /// Where it was when the winner was last told.
    last: Vec2,
    samples: VecDeque<(Instant, Vec2)>,
    /// What still competes, nearest first.
    members: Vec<Member>,
    winner: Option<Member>,
}

impl Track {
    fn slop(&self) -> f32 {
        if self.device == Device::Touch {
            TOUCH_SLOP
        } else {
            MOUSE_SLOP
        }
    }

    /// Whether `m` is won by the pointer being held where it went down: a
    /// long press (only a finger's), or a finger on what can be dragged out.
    fn held(&self, m: &Member) -> bool {
        m.want == Want::LongPress || (m.want == Want::DragOut && self.device == Device::Touch)
    }

    fn velocity(&self) -> Vec2 {
        let (Some(&(t0, p0)), Some(&(t1, p1))) = (self.samples.front(), self.samples.back()) else {
            return Vec2::ZERO;
        };
        let dt = t1.saturating_duration_since(t0).as_secs_f32();
        if dt < 0.005 {
            Vec2::ZERO
        } else {
            (p1 - p0) / dt
        }
    }
}

/// The distance, angle and middle of two fingers.
#[derive(Debug, Clone, Copy)]
struct Span {
    dist: f32,
    angle: f32,
    center: Vec2,
}

impl Span {
    fn of(a: Vec2, b: Vec2) -> Span {
        let d = b - a;
        Span {
            dist: d.length().max(1.0),
            angle: d.y.atan2(d.x),
            center: (a + b) / 2.0,
        }
    }
}

/// An angle between -π and π.
fn wrap(a: f32) -> f32 {
    (a + PI).rem_euclid(TAU) - PI
}

/// Two fingers on a node that pinches.
struct TwoFingers {
    node: NodeId,
    a: u32,
    b: u32,
    start: Span,
    last: Span,
    /// They are a pinch (rather than still deciding).
    pinching: bool,
}

impl TwoFingers {
    fn has(&self, p: u32) -> bool {
        self.a == p || self.b == p
    }
}

/// A touchpad pinch going on: its node, and the scale last told.
struct TouchpadPinch {
    node: NodeId,
    scale: f32,
    rotation: f32,
}

/// What a surface keeps of pointers and gestures.
#[derive(Default)]
pub(super) struct Pointers {
    tracks: Vec<Track>,
    two: Option<TwoFingers>,
    touchpad: Option<TouchpadPinch>,
    /// The nodes under the mouse that want to know.
    hovered: Vec<NodeId>,
}

impl Ui {
    /// How many pointers are down.
    pub(super) fn pointers_down(&self) -> usize {
        self.pointers.tracks.len()
    }

    /// The mouse's left button is down on something.
    pub(super) fn mouse_tracked(&self) -> bool {
        self.pointers.tracks.iter().any(|t| t.id == MOUSE)
    }

    fn track(&mut self, p: u32) -> Option<&mut Track> {
        self.pointers.tracks.iter_mut().find(|t| t.id == p)
    }

    /// A finger touched, moved, was lifted or was taken over.
    pub fn touch(
        &mut self,
        id: i32,
        phase: WPhase,
        x: f32,
        y: f32,
        time: Instant,
        ts: &mut TextSystem,
    ) -> Response {
        let p = id as u32 + 1;
        let pos = Vec2::new(x, y);
        let told = self.let_go_of_disabled();
        let mut r = match phase {
            WPhase::Begin => self.down(p, Device::Touch, pos, time),
            WPhase::Update => self.moved(p, pos, time),
            WPhase::End => self.up(p, pos, time, ts),
            WPhase::Cancel => self.cancel(p),
        };
        r.redraw |= told;
        r.changed |= told;
        r
    }

    /// Takes the pointers away from what has them and is now disabled: the
    /// press that has the mouse, and drags. Those that have not begun no
    /// longer compete. Says whether there was anything to tell.
    pub(super) fn let_go_of_disabled(&mut self) -> bool {
        let mut told = self.let_go_of_capture();
        let off =
            |m: &Member| matches!(m.want, Want::Drag(_)) && tree::with(|t| t.disabled(m.node));
        let mut over = Vec::new();
        for tr in &mut self.pointers.tracks {
            tr.members.retain(|m| !off(m));
            if tr.winner.as_ref().is_some_and(off) {
                over.push(tr.id);
            }
        }
        for p in over {
            told |= self.cancel(p).changed;
        }
        told
    }

    pub(super) fn down(&mut self, p: u32, device: Device, pos: Vec2, time: Instant) -> Response {
        self.let_go_of_gone();
        let hit = self.hit_test(pos.x, pos.y);
        let (members, focus) = tree::with(|t| {
            let mut members = Vec::new();
            let path = Self::path(t, hit);
            let inert = Self::inert(t, &path);
            for (k, n) in path.into_iter().enumerate() {
                let node = &t.nodes[n];
                let mut add = |want| members.push(Member { node: n, want });
                // A disabled box takes nothing but a finger's scrolling.
                if k < inert {
                    if device == Device::Touch && node.scrolls() {
                        add(Want::Scroll);
                    }
                    continue;
                }
                wants(node, device).for_each(&mut add);
            }
            (members, Self::press_focus(t, hit))
        });
        // A finger on a coasting box catches it.
        if device == Device::Touch {
            let boxes: Vec<NodeId> = members
                .iter()
                .filter(|m| m.want == Want::Scroll)
                .map(|m| m.node)
                .collect();
            self.catch_scrolls(&boxes, time);
        }
        // A press on what was told to take no focus leaves it where it is.
        if let Some(focus) = focus {
            self.focus.visible = false;
            self.set_focus(focus);
        }
        self.mouse.pressed = members
            .iter()
            .find(|m| matches!(m.want, Want::Tap | Want::Drag(_)))
            .map(|m| m.node);

        // A second finger on what the first pinches.
        if device == Device::Touch
            && self.pointers.two.is_none()
            && let Some(&m) = members.iter().find(|m| m.want == Want::Pinch)
            && let Some(a) = self.pointers.tracks.iter().find(|a| {
                a.device == Device::Touch
                    && (a.members.contains(&m) || a.winner.is_some_and(|w| w.node == m.node))
            })
        {
            let span = Span::of(a.pos, pos);
            self.pointers.two = Some(TwoFingers {
                node: m.node,
                a: a.id,
                b: p,
                start: span,
                last: span,
                pinching: false,
            });
        }

        self.pointers.tracks.retain(|t| t.id != p);
        self.pointers.tracks.push(Track {
            id: p,
            device,
            start: pos,
            start_at: time,
            pos,
            last: pos,
            samples: VecDeque::from([(time, pos)]),
            members: members.clone(),
            winner: None,
        });
        if device == Device::Mouse && members.len() == 1 && matches!(members[0].want, Want::Drag(_))
        {
            return self.win(p, members[0]);
        }
        Response::redraw()
    }

    pub(super) fn moved(&mut self, p: u32, pos: Vec2, time: Instant) -> Response {
        let Some(tr) = self.track(p) else {
            return Response::default();
        };
        tr.pos = pos;
        tr.samples.push_back((time, pos));
        while tr.samples.len() > 2
            && time.saturating_duration_since(tr.samples[0].0) > VELOCITY_WINDOW
        {
            tr.samples.pop_front();
        }
        if self.pointers.two.as_ref().is_some_and(|two| two.has(p)) {
            let r = self.two_fingers_moved();
            if self.pointers.two.as_ref().is_some_and(|two| two.pinching) {
                return r;
            }
        }
        let tr = self.track(p).expect("found above");
        if let Some(w) = tr.winner {
            let delta = pos - tr.last;
            tr.last = pos;
            let (start, device, velocity) = (tr.start, tr.device, tr.velocity());
            return match w.want {
                Want::Drag(_) => Response::ran(self.send_drag(
                    w.node,
                    Phase::Update,
                    start,
                    pos,
                    delta,
                    velocity,
                    device,
                )),
                Want::Scroll => self.finger_scroll(w.node, -self.along(w.node, delta), time),
                _ => Response::default(),
            };
        }
        self.decide(p)
    }

    /// Pointer `p`, which nothing has won yet, moved: past the slop, the
    /// way it went decides who has it.
    fn decide(&mut self, p: u32) -> Response {
        let Some(tr) = self.track(p) else {
            return Response::default();
        };
        let d = tr.pos - tr.start;
        if d.length() <= tr.slop() {
            return Response::default();
        }
        // Past the slop: no tap or long press, nor a finger's dragging out
        // (which is by holding), and the way it went decides.
        let touch = tr.device == Device::Touch;
        tr.members.retain(|m| {
            !matches!(m.want, Want::Tap | Want::LongPress) && !(touch && m.want == Want::DragOut)
        });
        let horizontal = d.x.abs() > d.y.abs();
        let found = tree::with(|t| {
            tr.members.iter().copied().find(|m| match m.want {
                Want::Drag(None) | Want::Select | Want::DragOut => true,
                Want::Drag(Some(Axis::X)) => horizontal,
                Want::Drag(Some(Axis::Y)) => !horizontal,
                Want::Scroll => t.get(m.node).is_some_and(|n| {
                    n.placed.max_scroll > 0.0 && horizontal == (n.scroll_axis() == Some(Axis::X))
                }),
                _ => false,
            })
        });
        let members: Vec<NodeId> = tr.members.iter().map(|m| m.node).collect();
        if self.mouse.pressed.is_some_and(|n| !members.contains(&n)) {
            self.mouse.pressed = None;
        }
        // Two fingers still deciding on a pinch keep the node's own drag waiting.
        if let (Some(m), Some(two)) = (found, &self.pointers.two)
            && two.has(p)
            && m.node == two.node
        {
            return Response::redraw();
        }
        match found {
            // One that gives nothing leaves it to the next.
            Some(m) if m.want == Want::DragOut => match self.drag_out(p, m) {
                Some(r) => r,
                None => self.decide(p),
            },
            Some(m)
                if m.want == Want::Select
                    && self.select.grab.is_some_and(|(id, _)| id == m.node) =>
            {
                self.select.grab = None;
                match self.text_drag_out(p, m.node) {
                    Some(r) => r,
                    None => self.win(p, m),
                }
            }
            Some(m) => self.win(p, m),
            None => {
                let tr = self.track(p).expect("found above");
                tr.members.retain(|m| m.want == Want::Pinch);
                Response::redraw()
            }
        }
    }

    /// Drags out what is selected in selectable text `id`, when the mouse
    /// was pressed on that selection and moved past the slop.
    fn text_drag_out(&mut self, p: u32, id: NodeId) -> Option<Response> {
        self.select.last_press = None;
        let text = tree::with(|t| {
            let range = super::events::selected_mut(t, id)?.range();
            let all = t.text_of(id);
            (!range.is_empty()).then(|| all.get(range).map(str::to_owned))?
        })?;
        Some(Response {
            changed: true,
            drag_out: Some(DragOut {
                give: Give::new(text),
                finger: None,
            }),
            ..self.cancel(p)
        })
    }

    /// Asks `m`'s node what it gives as pointer `p` drags it out of the
    /// app. What it gives is the compositor's to carry from here
    /// (`Response::drag_out`), and the pointer, which will not come here
    /// again until it is over, is let go of. `None` if it gives nothing:
    /// it is then out of the arena.
    fn drag_out(&mut self, p: u32, m: Member) -> Option<Response> {
        let tr = self.track(p)?;
        tr.members.retain(|x| *x != m);
        let (start, pos, device) = (tr.start, tr.pos, tr.device);
        let (ask, bounds) = tree::with(|t| {
            let n = t.get(m.node)?;
            Some((n.handlers()?.drag_out.clone()?, n.placed.rect))
        })?;
        let give = ask(&DragStart {
            start,
            pos,
            local: pos - bounds.origin(),
            bounds,
            device,
        })
        .filter(|g| !g.content.types().is_empty())?;
        if device == Device::Mouse {
            self.select.let_go();
        }
        Some(Response {
            changed: true,
            drag_out: Some(DragOut {
                give,
                finger: (device == Device::Touch).then(|| p as i32 - 1),
            }),
            ..self.cancel(p)
        })
    }

    pub(super) fn up(&mut self, p: u32, pos: Vec2, time: Instant, ts: &mut TextSystem) -> Response {
        let Some(i) = self.pointers.tracks.iter().position(|t| t.id == p) else {
            return Response::default();
        };
        let tr = self.pointers.tracks.remove(i);
        let mut r = Response::redraw();
        if self.pointers.two.as_ref().is_some_and(|two| two.has(p)) {
            r.changed |= self.end_two_fingers(Phase::End);
        }
        let velocity = tr.velocity();
        match tr.winner {
            Some(Member {
                node,
                want: Want::Drag(_),
            }) => {
                r.changed |= self.send_drag(
                    node,
                    Phase::End,
                    tr.start,
                    pos,
                    Vec2::ZERO,
                    velocity,
                    tr.device,
                );
            }
            Some(Member {
                node,
                want: Want::Scroll,
            }) => {
                let v = -self.along(node, velocity);
                self.finger_lifted(node, v, time);
            }
            Some(_) => {}
            None => {
                if let Some(m) = tr.members.iter().find(|m| m.want == Want::Tap) {
                    // Let go over what it pressed.
                    let hit = self.hit_test(pos.x, pos.y);
                    if tree::with(|t| Self::chain(t, hit).contains(&m.node)) {
                        r = self.tap(m.node, tr.device, pos, ts);
                    }
                }
            }
        }
        if self.pointers.tracks.is_empty() {
            self.mouse.pressed = None;
        }
        r
    }

    pub(super) fn cancel(&mut self, p: u32) -> Response {
        let Some(i) = self.pointers.tracks.iter().position(|t| t.id == p) else {
            return Response::default();
        };
        let tr = self.pointers.tracks.remove(i);
        let mut r = Response::redraw();
        if self.pointers.two.as_ref().is_some_and(|two| two.has(p)) {
            r.changed |= self.end_two_fingers(Phase::Cancel);
        }
        if let Some(Member {
            node,
            want: Want::Drag(_),
        }) = tr.winner
        {
            r.changed |= self.send_drag(
                node,
                Phase::Cancel,
                tr.start,
                tr.pos,
                Vec2::ZERO,
                Vec2::ZERO,
                tr.device,
            );
        }
        if self.pointers.tracks.is_empty() {
            self.mouse.pressed = None;
        }
        r
    }

    /// Lets go of everything the mouse, the fingers and the touchpad are
    /// doing here, as if each were taken away, and of where the pointer is:
    /// for a window a modal dialog now keeps from being used, where what
    /// they do next will not come.
    pub fn cancel_pointers(&mut self) -> Response {
        self.select.let_go();
        self.bars.drag = None;
        let mut r = Response::redraw();
        r.changed |= self.cancel_capture();
        let ids: Vec<u32> = self.pointers.tracks.iter().map(|t| t.id).collect();
        for p in ids {
            r.changed |= self.cancel(p).changed;
        }
        if self.pointers.touchpad.is_some() {
            r.changed |= self
                .touchpad_pinch(WPhase::Cancel, 0.0, 0.0, 1.0, 0.0)
                .changed;
        }
        r.changed |= self.pointer_leave().changed;
        r
    }

    /// The selectable text the mouse is pressed on, and whether its
    /// selecting has won the mouse (it has moved past the slop).
    pub(super) fn mouse_text(&self) -> Option<(NodeId, bool)> {
        let tr = self.pointers.tracks.iter().find(|t| t.id == MOUSE)?;
        if let Some(w) = tr.winner {
            return (w.want == Want::Select).then_some((w.node, true));
        }
        let m = tr.members.iter().find(|m| m.want == Want::Select)?;
        Some((m.node, false))
    }

    /// What has the mouse wherever it goes, if that is still there: what it
    /// drags, or the text or input it selects in.
    pub(super) fn mouse_held(&self) -> Option<NodeId> {
        if let Some(c) = self.capture.held {
            return tree::with(|t| t.get(c.node).is_some()).then_some(c.node);
        }
        let tr = self.pointers.tracks.iter().find(|t| t.id == MOUSE);
        let id = match tr.and_then(|t| t.winner) {
            Some(w) => w.node,
            None => self.select.node?,
        };
        tree::with(|t| t.get(id).is_some()).then_some(id)
    }

    /// `m` wins pointer `p`'s arena.
    fn win(&mut self, p: u32, m: Member) -> Response {
        let Some(tr) = self.track(p) else {
            return Response::default();
        };
        tr.winner = Some(m);
        tr.members.clear();
        tr.last = tr.pos;
        let (start, pos, velocity, device) = (tr.start, tr.pos, tr.velocity(), tr.device);
        let at = tr.samples.back().map_or(tr.start_at, |s| s.0);
        // A drag's node shows it is pressed for as long as it drags.
        self.mouse.pressed = matches!(m.want, Want::Drag(_)).then_some(m.node);
        match m.want {
            Want::Drag(_) => Response::ran(self.send_drag(
                m.node,
                Phase::Start,
                start,
                pos,
                pos - start,
                velocity,
                device,
            )),
            Want::Scroll => self.finger_scroll(m.node, -self.along(m.node, pos - start), at),
            Want::LongPress => {
                let found = tree::with(|t| {
                    t.get(m.node)
                        .map(|n| (n.handlers_of(|h| &h.long_press), n.placed.rect))
                });
                let Some((handlers, bounds)) = found else {
                    return Response::redraw();
                };
                let press = LongPress {
                    pos,
                    local: pos - bounds.origin(),
                    bounds,
                };
                handlers.iter().for_each(|h| h(&press));
                Response::ran(!handlers.is_empty())
            }
            _ => Response::redraw(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn send_drag(
        &self,
        node: NodeId,
        phase: Phase,
        start: Vec2,
        pos: Vec2,
        delta: Vec2,
        velocity: Vec2,
        device: Device,
    ) -> bool {
        let Some((h, bounds)) = tree::with(|t| {
            let n = t.get(node)?;
            Some((n.handlers()?.drag.as_ref()?.1.clone(), n.placed.rect))
        }) else {
            return false;
        };
        h(&Drag {
            phase,
            start,
            pos,
            local: pos - bounds.origin(),
            delta,
            velocity,
            bounds,
            device,
        });
        true
    }

    /// A click or tap on `node`: an input takes the focus and the cursor
    /// goes where it was tapped; anything else is clicked.
    fn tap(&mut self, node: NodeId, device: Device, pos: Vec2, ts: &mut TextSystem) -> Response {
        let count = self.count_click(node, pos);
        if tree::with(|t| t.get(node).is_some_and(|n| n.input().is_some())) {
            self.set_focus(Some(node));
            self.place_cursor(node, pos, count, ts);
            return Response::redraw();
        }
        let Some((handlers, bounds)) = tree::with(|t| {
            t.get(node)
                .map(|n| (n.interact.on_click.clone(), n.placed.rect))
        }) else {
            return Response::redraw();
        };
        let click = Click {
            pos,
            local: pos - bounds.origin(),
            bounds,
            count,
            button: Button::Left,
            device,
            mods: self.mods,
        };
        handlers.iter().for_each(|h| h(&click));
        Response::ran(!handlers.is_empty())
    }

    /// The part of a move that goes the way `node` scrolls.
    fn along(&self, node: NodeId, v: Vec2) -> f32 {
        tree::with(|t| t.get(node).and_then(|n| n.scroll_axis())).map_or(0.0, |axis| axis.of(v))
    }

    /// The two fingers moved: they may become a pinch, or go on with one.
    fn two_fingers_moved(&mut self) -> Response {
        let Some(two) = &self.pointers.two else {
            return Response::default();
        };
        let at = |p: u32| {
            self.pointers
                .tracks
                .iter()
                .find(|t| t.id == p)
                .map(|t| t.pos)
        };
        let (Some(a), Some(b)) = (at(two.a), at(two.b)) else {
            return Response::default();
        };
        let span = Span::of(a, b);
        let (node, start, last) = (two.node, two.start, two.last);
        let scale = span.dist / start.dist;
        let rotation = wrap(span.angle - start.angle);
        let phase = if two.pinching {
            Phase::Update
        } else if (scale - 1.0).abs() > PINCH_SCALE || rotation.abs() > PINCH_TURN {
            Phase::Start
        } else {
            return Response::default();
        };
        let mut changed = false;
        if phase == Phase::Start {
            // It wins both fingers; a drag one of them had is taken over.
            let ids = (two.a, two.b);
            for p in [ids.0, ids.1] {
                let tr = self.track(p).expect("found above");
                let (start, pos, device) = (tr.start, tr.pos, tr.device);
                let had = tr.winner.replace(Member {
                    node,
                    want: Want::Pinch,
                });
                tr.members.clear();
                if let Some(Member {
                    node: dn,
                    want: Want::Drag(_),
                }) = had
                {
                    changed |= self.send_drag(
                        dn,
                        Phase::Cancel,
                        start,
                        pos,
                        Vec2::ZERO,
                        Vec2::ZERO,
                        device,
                    );
                }
            }
            self.mouse.pressed = None;
        }
        let two = self.pointers.two.as_mut().expect("found above");
        two.pinching = true;
        two.last = span;
        let (scale_delta, rotation_delta, pan_delta) = if phase == Phase::Start {
            (scale, rotation, span.center - start.center)
        } else {
            (
                span.dist / last.dist,
                wrap(span.angle - last.angle),
                span.center - last.center,
            )
        };
        changed |= self.send_pinch(
            node,
            phase,
            span.center,
            scale,
            scale_delta,
            rotation,
            rotation_delta,
            pan_delta,
            Device::Touch,
        );
        Response::ran(changed)
    }

    /// A finger of two was lifted or taken over: the pinch, if they made
    /// one, ends. The other finger does nothing more until it is lifted.
    fn end_two_fingers(&mut self, phase: Phase) -> bool {
        let Some(two) = self.pointers.two.take() else {
            return false;
        };
        if !two.pinching {
            return false;
        }
        let scale = two.last.dist / two.start.dist;
        let rotation = wrap(two.last.angle - two.start.angle);
        self.send_pinch(
            two.node,
            phase,
            two.last.center,
            scale,
            1.0,
            rotation,
            0.0,
            Vec2::ZERO,
            Device::Touch,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn send_pinch(
        &self,
        node: NodeId,
        phase: Phase,
        focus: Vec2,
        scale: f32,
        scale_delta: f32,
        rotation: f32,
        rotation_delta: f32,
        pan_delta: Vec2,
        device: Device,
    ) -> bool {
        let Some((h, bounds)) = tree::with(|t| {
            let n = t.get(node)?;
            Some((n.handlers()?.pinch.clone()?, n.placed.rect))
        }) else {
            return false;
        };
        h(&Pinch {
            phase,
            focus,
            local: focus - bounds.origin(),
            scale,
            scale_delta,
            rotation,
            rotation_delta,
            pan_delta,
            bounds,
            device,
        });
        true
    }

    /// A pinch on the touchpad, where the pointer is.
    pub fn touchpad_pinch(
        &mut self,
        phase: WPhase,
        dx: f32,
        dy: f32,
        scale: f32,
        rotation: f32,
    ) -> Response {
        let focus = self.mouse.at.map_or(Vec2::ZERO, |(x, y)| Vec2::new(x, y));
        let (node, phase, total, scale_delta, total_rotation, rotation_delta) = match phase {
            WPhase::Begin => {
                let Some(node) = tree::with(|t| {
                    Self::chain(t, self.mouse.hit)
                        .into_iter()
                        .find(|&n| t.nodes[n].handlers().is_some_and(|g| g.pinch.is_some()))
                }) else {
                    return Response::default();
                };
                self.pointers.touchpad = Some(TouchpadPinch {
                    node,
                    scale: 1.0,
                    rotation: 0.0,
                });
                (node, Phase::Start, 1.0, 1.0, 0.0, 0.0)
            }
            WPhase::Update => {
                let Some(tp) = &mut self.pointers.touchpad else {
                    return Response::default();
                };
                let delta = scale / tp.scale.max(1e-3);
                let turn = rotation.to_radians();
                tp.scale = scale;
                tp.rotation += turn;
                (tp.node, Phase::Update, scale, delta, tp.rotation, turn)
            }
            WPhase::End | WPhase::Cancel => {
                let Some(tp) = self.pointers.touchpad.take() else {
                    return Response::default();
                };
                let p = if phase == WPhase::End {
                    Phase::End
                } else {
                    Phase::Cancel
                };
                // Taken above, so the scale it ends at is its own.
                (tp.node, p, tp.scale, 1.0, tp.rotation, 0.0)
            }
        };
        let ran = self.send_pinch(
            node,
            phase,
            focus,
            total,
            scale_delta,
            total_rotation,
            rotation_delta,
            Vec2::new(dx, dy),
            Device::Touchpad,
        );
        Response::ran(ran)
    }

    /// Long presses whose time is up win; coasting boxes move on.
    pub fn tick(&mut self, now: Instant) -> Response {
        let mut r = Response::default();
        let due: Vec<(u32, Member)> = self
            .pointers
            .tracks
            .iter()
            .filter(|t| {
                t.winner.is_none() && now.saturating_duration_since(t.start_at) >= LONG_PRESS
            })
            .filter_map(|t| Some((t.id, *t.members.iter().find(|m| t.held(m))?)))
            .collect();
        for (p, m) in due {
            // A finger held on what can be dragged out drags it.
            let w = if m.want == Want::DragOut {
                self.drag_out(p, m).unwrap_or_default()
            } else {
                self.win(p, m)
            };
            r.redraw |= w.redraw;
            r.changed |= w.changed;
            r.drag_out = w.drag_out.or(r.drag_out);
        }
        r.redraw |= self.step_scrolls(now);
        r.redraw |= self.step_bars(now);
        r.redraw |= self.step_caret(now);
        r.redraw |= self.step_canvases();
        r
    }

    /// When `tick` next has something to do, other than coasting: a long
    /// press, a bar to fade, a cursor to blink.
    pub fn deadline(&self) -> Option<Instant> {
        self.pointers
            .tracks
            .iter()
            .filter(|t| t.winner.is_none() && t.members.iter().any(|m| t.held(m)))
            .map(|t| t.start_at + LONG_PRESS)
            .chain(self.bars_due().0)
            .chain(self.caret_due())
            .min()
    }

    /// Something scrolls by itself, a bar fades, a cursor glides or pulses,
    /// or a canvas asked for another animation frame: it wants a tick at every frame.
    pub fn animating(&self) -> bool {
        !self.scroll.moving.is_empty()
            || self.bars_due().1
            || self.caret_moving()
            || self.last.canvas_animating
    }

    /// Tells the nodes the mouse came over or left that want to know.
    pub(super) fn update_hover(&mut self) -> bool {
        let now: Vec<NodeId> = tree::with(|t| {
            Self::chain(t, self.mouse.hit)
                .into_iter()
                .filter(|&n| t.nodes[n].handles(|h: &Handlers| &h.hover))
                .collect()
        });
        if now == self.pointers.hovered {
            return false;
        }
        let old = std::mem::replace(&mut self.pointers.hovered, now.clone());
        let calls: Vec<(NodeId, bool)> = old
            .iter()
            .filter(|n| !now.contains(n))
            .map(|&n| (n, false))
            .chain(now.iter().filter(|n| !old.contains(n)).map(|&n| (n, true)))
            .collect();
        let mut ran = false;
        for (n, over) in calls {
            let handlers = tree::with(|t| t.get(n).map(|n| n.handlers_of(|h| &h.hover)));
            for h in handlers.unwrap_or_default() {
                h(&over);
                ran = true;
            }
        }
        ran
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::Rig;
    use super::*;
    use crate::reactive::{flush, signal};
    use crate::style::Color;
    use crate::view::{col, row, scroll};
    use std::cell::RefCell;
    use std::rc::Rc;

    fn ms(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    impl Rig {
        fn finger(&mut self, id: i32, phase: WPhase, x: f32, y: f32, at: Instant) -> Response {
            let r = self.ui.touch(id, phase, x, y, at, &mut self.ts);
            flush();
            r
        }
    }

    #[test]
    fn letting_go_of_the_pointers_clicks_and_drags_nothing() {
        let clicks = signal(0);
        let drags = Rc::new(RefCell::new(Vec::new()));
        let d = drags.clone();
        let view = col().child(
            row()
                .size(100.0, 100.0)
                .on_click(move |_| clicks.update(|c| *c += 1))
                .on_drag(move |e| d.borrow_mut().push(e.phase)),
        );
        let mut r = Rig::new(view, (200.0, 200.0));
        let t0 = Instant::now();
        // One finger only pressed, another dragging.
        r.finger(0, WPhase::Begin, 20.0, 20.0, t0);
        r.finger(1, WPhase::Begin, 50.0, 50.0, t0);
        r.finger(1, WPhase::Update, 80.0, 50.0, ms(t0, 20));
        r.ui.cancel_pointers();
        flush();
        assert_eq!(r.ui.pointers_down(), 0);
        assert_eq!(drags.borrow().last(), Some(&Phase::Cancel));
        // What the fingers do after that is not taken for theirs.
        r.finger(0, WPhase::End, 20.0, 20.0, ms(t0, 40));
        r.finger(1, WPhase::End, 80.0, 50.0, ms(t0, 40));
        assert_eq!(clicks.get(), 0);
        assert_eq!(drags.borrow().last(), Some(&Phase::Cancel));
    }

    /// A box that drags, disabled while `off`, and the phases it was told.
    fn dragged(off: crate::Signal<bool>) -> (Rig, Rc<RefCell<Vec<Phase>>>) {
        let told = Rc::new(RefCell::new(Vec::new()));
        let put = told.clone();
        let inner = row()
            .size(100.0, 100.0)
            .on_drag(move |e| put.borrow_mut().push(e.phase));
        // What is above it is disabled, and so it is.
        let view = col().disabled(move || off.get()).child(inner);
        (Rig::new(view, (200.0, 200.0)), told)
    }

    #[test]
    fn a_drag_is_cancelled_when_its_element_is_disabled() {
        let t0 = Instant::now();
        for finger in [false, true] {
            // By what comes next, whichever that is: a frame, a move, or
            // the pointer coming up.
            for next in 0..3 {
                let off = signal(false);
                let (mut r, told) = dragged(off);
                let act = |r: &mut Rig, phase, x: f32, t| {
                    if finger {
                        return r.finger(0, phase, x, 50.0, ms(t0, t)).changed;
                    }
                    let did = match phase {
                        WPhase::Update => r.ui.pointer_move(x, 50.0, &mut r.ts),
                        _ => r.ui.button(0x110, phase == WPhase::Begin, &mut r.ts),
                    };
                    flush();
                    did.changed
                };
                r.ui.pointer_move(50.0, 50.0, &mut r.ts);
                act(&mut r, WPhase::Begin, 50.0, 0);
                act(&mut r, WPhase::Update, 70.0, 20);
                assert_eq!(told.take().first(), Some(&Phase::Start));
                off.set(true);
                flush();
                match next {
                    0 => drop(r.frame()),
                    1 => assert!(act(&mut r, WPhase::Update, 80.0, 40)),
                    _ => assert!(act(&mut r, WPhase::End, 80.0, 40)),
                }
                assert_eq!(told.take(), [Phase::Cancel], "{finger}, {next}");
                assert_eq!(r.ui.pointers_down(), 0);
                // Enabled again while still held, it has not got it back.
                off.set(false);
                flush();
                act(&mut r, WPhase::Update, 90.0, 60);
                act(&mut r, WPhase::End, 90.0, 80);
                assert!(told.take().is_empty());
                // It drags again when pressed again.
                act(&mut r, WPhase::Update, 50.0, 1000);
                act(&mut r, WPhase::Begin, 50.0, 1000);
                act(&mut r, WPhase::Update, 70.0, 1020);
                act(&mut r, WPhase::End, 70.0, 1040);
                assert_eq!(told.take().last(), Some(&Phase::End));
            }
        }
    }

    #[test]
    fn a_drag_does_not_begin_once_its_element_is_disabled() {
        let off = signal(false);
        let (mut r, told) = dragged(off);
        let t0 = Instant::now();
        r.finger(0, WPhase::Begin, 50.0, 50.0, t0);
        off.set(true);
        r.finger(0, WPhase::Update, 50.0, 52.0, ms(t0, 10));
        r.finger(0, WPhase::Update, 50.0, 90.0, ms(t0, 20));
        r.finger(0, WPhase::End, 50.0, 90.0, ms(t0, 40));
        assert!(told.borrow().is_empty());
    }

    #[test]
    fn a_disabled_box_goes_on_scrolling_under_a_finger() {
        let off = signal(false);
        let at = signal(0.0f32);
        let view = crate::scroll()
            .size(100.0, 100.0)
            .disabled(move || off.get())
            .on_scroll(move |s| at.set(s.offset))
            .child(row().size(100.0, 1000.0));
        let mut r = Rig::new(view, (200.0, 200.0));
        let t0 = Instant::now();
        r.finger(0, WPhase::Begin, 50.0, 90.0, t0);
        r.finger(0, WPhase::Update, 50.0, 70.0, ms(t0, 20));
        r.frame();
        let before = at.get_untracked();
        off.set(true);
        flush();
        r.finger(0, WPhase::Update, 50.0, 40.0, ms(t0, 40));
        r.frame();
        assert!(before > 0.0 && at.get_untracked() > before);
    }

    #[test]
    fn a_tap_clicks_and_a_drag_does_not() {
        let clicks = signal(0);
        let view = col().child(row().size(100.0, 100.0).on_click(move |e| {
            assert_eq!(e.device, Device::Touch);
            clicks.update(|c| *c += 1)
        }));
        let mut r = Rig::new(view, (200.0, 200.0));
        let t0 = Instant::now();
        r.finger(0, WPhase::Begin, 50.0, 50.0, t0);
        r.finger(0, WPhase::Update, 53.0, 52.0, ms(t0, 20));
        r.finger(0, WPhase::End, 53.0, 52.0, ms(t0, 40));
        assert_eq!(clicks.get(), 1, "within the slop");
        r.finger(0, WPhase::Begin, 50.0, 50.0, ms(t0, 1000));
        r.finger(0, WPhase::Update, 70.0, 50.0, ms(t0, 1020));
        r.finger(0, WPhase::End, 70.0, 50.0, ms(t0, 1040));
        assert_eq!(clicks.get(), 1, "moved too far");
    }

    #[test]
    fn a_drag_keeps_the_pointer_and_knows_its_speed() {
        let seen: Rc<RefCell<Vec<Drag>>> = Rc::default();
        let s = seen.clone();
        let view = col().child(
            row()
                .size(50.0, 50.0)
                .background(Color::WHITE)
                .on_drag(move |e| s.borrow_mut().push(*e)),
        );
        let mut r = Rig::new(view, (300.0, 300.0));
        let t0 = Instant::now();
        r.finger(0, WPhase::Begin, 10.0, 10.0, t0);
        r.finger(0, WPhase::Update, 30.0, 10.0, ms(t0, 10));
        // Far outside the element: it still has the finger.
        r.finger(0, WPhase::Update, 230.0, 10.0, ms(t0, 60));
        r.finger(0, WPhase::End, 230.0, 10.0, ms(t0, 60));
        let seen = seen.borrow();
        let phases: Vec<Phase> = seen.iter().map(|d| d.phase).collect();
        assert_eq!(phases, [Phase::Start, Phase::Update, Phase::End]);
        assert_eq!(
            seen[0].delta,
            Vec2::new(20.0, 0.0),
            "the start carries the move so far"
        );
        assert_eq!(seen[1].delta, Vec2::new(200.0, 0.0));
        // 220 to the right in the 60 ms measured.
        assert!(
            (seen[2].velocity.x - 220.0 / 0.06).abs() < 1.0,
            "{:?}",
            seen[2].velocity
        );
    }

    #[test]
    fn a_list_scrolls_one_way_and_a_card_in_it_swipes_the_other() {
        let swiped = signal(0.0f32);
        let view = col().child(scroll().h(100.0).children((0..10).map(|_| {
            row()
                .h(40.0)
                .background(Color::WHITE)
                .on_drag_x(move |e| swiped.update(|s| *s += e.delta.x))
        })));
        let mut r = Rig::new(view, (100.0, 100.0));
        let t0 = Instant::now();
        // Up: the list scrolls.
        r.finger(0, WPhase::Begin, 50.0, 80.0, t0);
        r.finger(0, WPhase::Update, 50.0, 60.0, ms(t0, 16));
        r.finger(0, WPhase::Update, 52.0, 30.0, ms(t0, 32));
        r.finger(0, WPhase::End, 52.0, 30.0, ms(t0, 48));
        let scrolled = || {
            tree::with(|t| {
                t.nodes
                    .values()
                    .find(|n| n.scrolls())
                    .unwrap()
                    .placed
                    .scroll
            })
        };
        assert_eq!(scrolled(), 50.0);
        assert_eq!(swiped.get(), 0.0);
        // It coasts on, slowing down, after the finger is lifted fast.
        assert!(r.ui.animating());
        r.ui.tick(ms(t0, 100));
        assert!(scrolled() > 50.0);
        // Sideways: the card swipes.
        r.finger(1, WPhase::Begin, 50.0, 50.0, ms(t0, 5000));
        assert!(!r.ui.animating(), "the finger caught it");
        r.finger(1, WPhase::Update, 70.0, 52.0, ms(t0, 5016));
        r.finger(1, WPhase::Update, 90.0, 52.0, ms(t0, 5032));
        assert_eq!(swiped.get(), 40.0);
    }

    #[test]
    fn a_long_press_beats_the_tap() {
        let (pressed, clicked) = (signal(false), signal(false));
        let view = col().child(
            row()
                .size(100.0, 100.0)
                .on_click(move |_| clicked.set(true))
                .on_long_press(move |_| pressed.set(true)),
        );
        let mut r = Rig::new(view, (200.0, 200.0));
        let t0 = Instant::now();
        r.finger(0, WPhase::Begin, 50.0, 50.0, t0);
        assert_eq!(r.ui.deadline(), Some(ms(t0, 500)));
        r.ui.tick(ms(t0, 499));
        assert!(!pressed.get());
        r.ui.tick(ms(t0, 500));
        assert!(pressed.get());
        r.finger(0, WPhase::End, 50.0, 50.0, ms(t0, 600));
        assert!(!clicked.get());
        assert_eq!(r.ui.deadline(), None);
    }

    const LEFT: u32 = 0x110;

    #[test]
    fn the_mouse_drags_out_what_a_press_alone_clicks() {
        use crate::dnd::{Action, DragEnd, Mime};
        let clicks = signal(0);
        let ended = signal(None::<DragEnd>);
        let asked: Rc<RefCell<Vec<DragStart>>> = Rc::default();
        let a = asked.clone();
        let view = col().padding(10.0).child(
            row()
                .size(100.0, 100.0)
                .active(|l| l.background(Color::WHITE))
                .on_click(move |_| clicks.update(|c| *c += 1))
                .on_drag_out(move |s| {
                    a.borrow_mut().push(*s);
                    Some(Give::new("hi").on_end(move |e| ended.set(Some(e))))
                }),
        );
        let mut r = Rig::new(view, (200.0, 200.0));
        // A press that does not move is a click, and nothing is asked.
        r.click(50.0, 50.0);
        assert_eq!(clicks.get(), 1);
        assert!(asked.borrow().is_empty());

        r.ui.pointer_move(50.0, 50.0, &mut r.ts);
        r.ui.button(LEFT, true, &mut r.ts);
        assert!(r.ui.pointer_move(52.0, 50.0, &mut r.ts).drag_out.is_none());
        let out = r.ui.pointer_move(70.0, 55.0, &mut r.ts).drag_out;
        let mut out = out.expect("past the slop it is dragged out");
        assert_eq!(out.finger, None);
        assert_eq!(out.give.content.types()[0], Mime::TEXT);
        let s = asked.borrow()[0];
        assert_eq!(
            (s.start, s.pos),
            (Vec2::new(50.0, 50.0), Vec2::new(70.0, 55.0))
        );
        assert_eq!((s.local, s.device), (Vec2::new(60.0, 45.0), Device::Mouse));
        // The pointer is the compositor's: nothing is held here, and the
        // release, if it came, would click nothing.
        assert_eq!(r.ui.pointers_down(), 0);
        assert_eq!(r.ui.mouse.pressed, None);
        r.ui.button(LEFT, false, &mut r.ts);
        assert_eq!((clicks.get(), asked.borrow().len()), (1, 1));
        out.give.end(DragEnd::Dropped(Action::Copy));
        assert_eq!(ended.get(), Some(DragEnd::Dropped(Action::Copy)));
    }

    #[test]
    fn what_gives_nothing_leaves_the_move_to_the_next() {
        let drags = signal(0);
        let on = signal(false);
        let view = col()
            .size(200.0, 200.0)
            .on_drag(move |_| drags.update(|d| *d += 1))
            .child(
                row()
                    .size(100.0, 100.0)
                    .on_drag_out(move |_| on.get_untracked().then(|| Give::new("hi"))),
            )
            // One with nothing in it is as none.
            .child(
                row()
                    .size(100.0, 100.0)
                    .on_drag_out(|_| Some(Give::new(crate::Content::new()))),
            );
        let mut r = Rig::new(view, (200.0, 200.0));
        for y in [50.0, 150.0] {
            r.ui.pointer_move(50.0, y, &mut r.ts);
            r.ui.button(LEFT, true, &mut r.ts);
            assert!(r.ui.pointer_move(80.0, y, &mut r.ts).drag_out.is_none());
            r.ui.button(LEFT, false, &mut r.ts);
        }
        // The outer box was dragged both times: begun and ended.
        assert_eq!(drags.get(), 4);
        on.set(true);
        r.ui.pointer_move(50.0, 50.0, &mut r.ts);
        r.ui.button(LEFT, true, &mut r.ts);
        assert!(r.ui.pointer_move(80.0, 50.0, &mut r.ts).drag_out.is_some());
        assert_eq!(drags.get(), 4);
    }

    #[test]
    fn a_finger_scrolls_over_what_it_drags_out_by_holding() {
        let asked = signal(0);
        let ended = signal(0);
        let view = col().child(scroll().h(100.0).children((0..10).map(move |_| {
            row()
                .h(40.0)
                .background(Color::WHITE)
                .on_drag_out(move |_| {
                    asked.update(|a| *a += 1);
                    Some(Give::new("row").on_end(move |_| ended.update(|e| *e += 1)))
                })
        })));
        let mut r = Rig::new(view, (100.0, 100.0));
        let t0 = Instant::now();
        // Moving at once scrolls, and holding after that drags nothing.
        r.finger(0, WPhase::Begin, 50.0, 80.0, t0);
        r.finger(0, WPhase::Update, 50.0, 40.0, ms(t0, 20));
        assert!(r.ui.tick(ms(t0, 600)).drag_out.is_none());
        r.finger(0, WPhase::End, 50.0, 40.0, ms(t0, 620));
        assert_eq!(asked.get(), 0);
        r.frame();
        assert!(tree::with(|t| t
            .nodes
            .values()
            .any(|n| n.placed.scroll > 0.0)));

        // Held where it went down, it is dragged out by that finger.
        let t1 = ms(t0, 5000);
        r.finger(3, WPhase::Begin, 50.0, 50.0, t1);
        assert!(r.ui.deadline().is_some_and(|d| d <= t1 + LONG_PRESS));
        assert!(r.ui.tick(ms(t1, 499)).drag_out.is_none());
        let out = r.ui.tick(ms(t1, 500)).drag_out.expect("held");
        assert_eq!((out.finger, asked.get()), (Some(3), 1));
        assert_eq!(r.ui.pointers_down(), 0);
        // Nothing carried it, so it was given up.
        drop(out);
        assert_eq!(ended.get(), 1);
    }

    #[test]
    fn what_is_disabled_is_not_dragged_out() {
        let view = col().child(
            row()
                .size(100.0, 100.0)
                .disabled(true)
                .on_drag_out(|_| panic!("disabled")),
        );
        let mut r = Rig::new(view, (200.0, 200.0));
        r.ui.pointer_move(50.0, 50.0, &mut r.ts);
        r.ui.button(LEFT, true, &mut r.ts);
        assert!(r.ui.pointer_move(90.0, 50.0, &mut r.ts).drag_out.is_none());
    }

    #[test]
    fn two_fingers_pinch() {
        let scale = signal(1.0f32);
        let phases: Rc<RefCell<Vec<Phase>>> = Rc::default();
        let ph = phases.clone();
        let view = col().child(row().size(200.0, 200.0).on_pinch(move |e| {
            ph.borrow_mut().push(e.phase);
            scale.update(|s| *s *= e.scale_delta);
        }));
        let mut r = Rig::new(view, (300.0, 300.0));
        let t0 = Instant::now();
        r.finger(0, WPhase::Begin, 50.0, 100.0, t0);
        r.finger(1, WPhase::Begin, 150.0, 100.0, ms(t0, 10));
        r.finger(1, WPhase::Update, 152.0, 100.0, ms(t0, 20));
        assert!(phases.borrow().is_empty(), "not enough to be a pinch");
        r.finger(1, WPhase::Update, 200.0, 100.0, ms(t0, 30));
        r.finger(0, WPhase::Update, 0.0, 100.0, ms(t0, 40));
        r.finger(1, WPhase::End, 200.0, 100.0, ms(t0, 50));
        assert_eq!(*phases.borrow(), [Phase::Start, Phase::Update, Phase::End]);
        assert!((scale.get() - 2.0).abs() < 1e-4, "{}", scale.get());
    }

    #[test]
    fn hover_comes_and_goes() {
        let over = signal(false);
        let view = col()
            .padding(50.0)
            .child(row().size(50.0, 50.0).on_hover(move |h| over.set(h)));
        let mut r = Rig::new(view, (200.0, 200.0));
        r.ui.pointer_move(60.0, 60.0, &mut r.ts);
        assert!(over.get());
        r.ui.pointer_move(10.0, 10.0, &mut r.ts);
        assert!(!over.get());
        r.ui.pointer_move(60.0, 60.0, &mut r.ts);
        r.ui.pointer_leave();
        assert!(!over.get());
    }

    #[test]
    fn touchpad_pinch_ends_at_its_scale() {
        let seen: Rc<RefCell<Vec<(Phase, f32)>>> = Rc::default();
        let s = seen.clone();
        let view = col().child(
            row()
                .size(200.0, 200.0)
                .on_pinch(move |e| s.borrow_mut().push((e.phase, e.scale))),
        );
        let mut r = Rig::new(view, (300.0, 300.0));
        r.ui.pointer_move(50.0, 50.0, &mut r.ts);
        r.ui.touchpad_pinch(WPhase::Begin, 0.0, 0.0, 1.0, 0.0);
        r.ui.touchpad_pinch(WPhase::Update, 0.0, 0.0, 1.5, 0.0);
        r.ui.touchpad_pinch(WPhase::End, 0.0, 0.0, 1.0, 0.0);
        assert_eq!(
            *seen.borrow(),
            [(Phase::Start, 1.0), (Phase::Update, 1.5), (Phase::End, 1.5)]
        );
    }

    #[test]
    fn the_mouse_held_is_still_a_click() {
        let (pressed, clicked) = (signal(false), signal(false));
        let view = col().child(
            row()
                .size(100.0, 100.0)
                .on_click(move |_| clicked.set(true))
                .on_long_press(move |_| pressed.set(true)),
        );
        let mut r = Rig::new(view, (200.0, 200.0));
        let t0 = Instant::now();
        r.ui.pointer_move(50.0, 50.0, &mut r.ts);
        r.ui.button(LEFT, true, &mut r.ts);
        assert_eq!(r.ui.deadline(), None, "nothing waits for it to be held");
        r.ui.tick(ms(t0, 2000));
        assert!(!pressed.get());
        r.ui.button(LEFT, false, &mut r.ts);
        assert!(clicked.get());
    }
}
