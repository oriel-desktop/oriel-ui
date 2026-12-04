//! Scrolling that moves on by itself.
//!
//! The wheel and the touchpad are not told apart: each is a run of moves
//! the compositor sends, and the touchpad's run ends with a stop where the
//! wheel's ends when nothing more comes for a moment. A move goes further
//! the faster the moves come, and where it takes the box is followed over a
//! few milliseconds rather than jumped to, so that a wheel's notches glide.
//! When the run ends going fast, the box coasts on, slowing down; a move
//! the same way while it coasts adds to that rather than stopping it.
//!
//! Past either end a box gives a little, less the further it is pushed,
//! and once nothing pushes it a spring takes it back; a box that coasts
//! into an end goes past it as far as its speed takes it, but never
//! further than moves could push it, and comes back.
//! A finger that scrolls a box moves it as it moves, with the same give
//! past the ends, and coasts it when lifted (`gesture.rs`).
//!
//! What a box is doing is its `Motion`, kept on its node (so that it goes
//! with it, and asking to scroll it somewhere ends it); the surface keeps
//! which boxes have one, and steps them at each frame.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use super::Ui;
use super::events::{Response, Wheel};
use crate::geom::Vec2;
use crate::tree::{self, Axis, Node, NodeId};

/// How long the box takes to come most of the way to where moves took it.
const FOLLOW: f32 = 0.040;
/// How long the speed of moves is measured over.
const WINDOW: Duration = Duration::from_millis(100);
/// A run of moves with no stop ends when nothing more comes for this long.
const END_GAP: Duration = Duration::from_millis(60);
/// Moves faster than this (logical pixels a second) go further, by
/// `SPEEDUP` more for each time as fast again, at most `MOST` times as far.
const QUICK: f32 = 600.0;
const SPEEDUP: f32 = 0.5;
const MOST: f32 = 3.0;
/// A run that ends faster than this coasts.
const COAST_FROM: f32 = 100.0;
/// A coasting box slows down by e every this many seconds, and stops below
/// this speed (logical pixels a second).
const DECAY: f32 = 0.325;
const STOP: f32 = 20.0;
pub(super) const FLING_MAX: f32 = 8000.0;
/// How far past an end a box gives, at most, as a part of how long it is.
const GIVE: f32 = 0.15;
/// How stiff the spring that takes it back is: from at rest, it is back
/// within a pixel or so in about five over this seconds.
const SPRING: f32 = 7.5;
/// How far past an end moves may push it (as many times as it gives).
const REACH: f32 = 9.0;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Stage {
    /// Moves are coming in.
    Following,
    /// They ended; it goes the rest of the way they took it.
    Settling,
    Coasting,
    /// Past an end, going back to it: the one at 0, or the other.
    Returning {
        low: bool,
    },
}

/// What a scrolled box is doing.
pub(crate) struct Motion {
    stage: Stage,
    /// A finger moves it, as it moves.
    held: bool,
    /// Where moves took it and where it is now, before the ends hold it back
    /// (`Room::shown` is where that is drawn).
    target: f32,
    raw: f32,
    /// How fast it goes, coasting or returning (logical pixels a second).
    vel: f32,
    /// How fast it was coasting when moves the same way came in: they carry
    /// it on at that, slowing down, besides where they take it.
    carry: f32,
    /// The moves of the last moments: when, how far they asked, and how far
    /// that took it.
    samples: VecDeque<(Instant, f32, f32)>,
    last_input: Instant,
    /// When it was last stepped.
    at: Instant,
}

/// Which scrolled boxes move by themselves, and where the wheel's moves go.
#[derive(Default)]
pub(super) struct State {
    /// The boxes that move by themselves, stepped at each frame.
    pub moving: Vec<NodeId>,
    /// The one the wheel's or touchpad's last moves went to.
    pub wheel: Option<NodeId>,
    /// The node whose `on_wheel` took the last moves, and when: the run
    /// goes on to it until it ends, wherever the pointer goes.
    pub taker: Option<(NodeId, Instant)>,
}

/// How far a box scrolls, and how far past either end it gives.
#[derive(Debug, Clone, Copy)]
struct Room {
    max: f32,
    give: f32,
}

impl Room {
    fn of(n: &Node) -> Option<Room> {
        let axis = n.scroll_axis()?;
        let p = &n.placed;
        let inner = p.rect.inset(p.border);
        let len = match axis {
            Axis::Y => inner.h,
            Axis::X => inner.w,
        };
        Some(Room {
            max: p.max_scroll,
            give: (len * GIVE).max(1.0),
        })
    }

    /// Where a position before the ends hold it back is drawn: past one,
    /// less far the further it goes, never as far as `give`.
    fn shown(self, raw: f32) -> f32 {
        let held = |d: f32| self.give * d / (self.give + d);
        if raw < 0.0 {
            -held(-raw)
        } else if raw > self.max {
            self.max + held(raw - self.max)
        } else {
            raw
        }
    }

    /// The position that is drawn at `pos`.
    fn raw(self, pos: f32) -> f32 {
        let freed = |y: f32| {
            let y = y.min(self.give * 0.99);
            self.give * y / (self.give - y)
        };
        if pos < 0.0 {
            -freed(-pos)
        } else if pos > self.max {
            self.max + freed(pos - self.max)
        } else {
            pos
        }
    }

    fn inside(self, pos: f32) -> bool {
        (0.0..=self.max).contains(&pos)
    }

    fn reach(self, raw: f32) -> f32 {
        raw.clamp(-REACH * self.give, self.max + REACH * self.give)
    }
}

/// Where a box at `pos` of `was` is, now it is of `max`, if it goes on from
/// `by` further on: not past an end, or no further than it was.
pub(super) fn shifted(pos: f32, was: f32, max: f32, by: f32) -> f32 {
    (pos + by).clamp(pos.min(0.0), max + (pos - was).max(0.0))
}

impl Motion {
    fn new(pos: f32, room: Room, now: Instant) -> Self {
        let raw = room.raw(pos);
        Motion {
            stage: Stage::Settling,
            held: false,
            target: raw,
            raw,
            vel: 0.0,
            carry: 0.0,
            samples: VecDeque::new(),
            last_input: now,
            at: now,
        }
    }

    /// Whether moves still come in for it: a run of them goes on to the
    /// box it began on.
    fn taking(&self, now: Instant) -> bool {
        self.held
            || (self.stage == Stage::Following
                && now.saturating_duration_since(self.last_input) < END_GAP)
    }

    /// Takes it from where it is drawn, if it was not going by moves: no
    /// further past an end than moves could have pushed it, so that the
    /// next move takes it on from there rather than back.
    fn rejoin(&mut self, pos: f32, room: Room) {
        if !matches!(self.stage, Stage::Following | Stage::Settling) {
            self.raw = room.reach(room.raw(pos));
            self.target = self.raw;
        }
    }

    fn forget(&mut self, now: Instant) {
        while self
            .samples
            .front()
            .is_some_and(|s| now.saturating_duration_since(s.0) > WINDOW)
        {
            self.samples.pop_front();
        }
    }

    /// The wheel or the touchpad moved it by `by`.
    fn push(&mut self, by: f32, now: Instant, pos: f32, room: Room) {
        self.forget(now);
        let going = self.samples.iter().map(|s| s.2).sum::<f32>();
        let coasting = if self.stage == Stage::Coasting {
            self.vel
        } else {
            self.carry
        };
        if going * by < 0.0 || coasting * by < 0.0 {
            // The other way: it starts again from nothing.
            self.samples.clear();
            self.carry = 0.0;
        } else if self.stage == Stage::Coasting {
            self.carry = self.vel;
        }
        self.rejoin(pos, room);
        let asked = self.samples.iter().map(|s| s.1.abs()).sum::<f32>() + by.abs();
        let speed = asked / WINDOW.as_secs_f32() + self.carry.abs();
        let gain = (1.0 + SPEEDUP * (speed - QUICK).max(0.0) / QUICK).min(MOST);
        self.samples.push_back((now, by, by * gain));
        self.target = room.reach(self.target + by * gain);
        self.stage = Stage::Following;
        self.held = false;
        self.last_input = now;
    }

    /// Asked to go to `to` (the keys): it glides there and stops.
    fn glide(&mut self, to: f32, pos: f32, room: Room) {
        self.rejoin(pos, room);
        self.held = false;
        self.carry = 0.0;
        self.samples.clear();
        self.target = to.clamp(0.0, room.max);
        self.stage = Stage::Settling;
    }

    /// What it shows was moved by `by` (rows above a list's changed
    /// height): it goes on from as far on.
    pub(crate) fn shift(&mut self, by: f32) {
        self.raw += by;
        self.target += by;
    }

    /// The box was asked to go on from `by` further on, and is at `pos` of
    /// `max`. One that a spring was taking back to an end it is not past any
    /// more stays where it is.
    pub(super) fn shifted(&mut self, by: f32, pos: f32, max: f32) {
        self.shift(by);
        if matches!(self.stage, Stage::Returning { .. }) && (0.0..=max).contains(&pos) {
            (self.raw, self.target) = (pos, pos);
            self.stage = Stage::Settling;
        }
    }

    /// Where it is going, if moves or keys took it somewhere it has not
    /// reached: the next key goes on from there.
    pub(super) fn aim(&self) -> Option<f32> {
        matches!(self.stage, Stage::Following | Stage::Settling).then_some(self.target)
    }

    /// A finger moved it by `by`; says where it is drawn now.
    fn hold(&mut self, by: f32, pos: f32, room: Room) -> f32 {
        if !self.held {
            self.raw = room.raw(pos);
            self.held = true;
            self.stage = Stage::Following;
            self.carry = 0.0;
            self.samples.clear();
        }
        self.raw = room.reach(self.raw + by);
        self.target = self.raw;
        room.shown(self.raw)
    }

    /// The moves ended: going `v` fast (or as fast as they were coming),
    /// it coasts.
    fn end(&mut self, now: Instant, v: Option<f32>) {
        self.held = false;
        let v = v.unwrap_or_else(|| self.speed(now)) + self.carry;
        self.carry = 0.0;
        self.samples.clear();
        if v.abs() > COAST_FROM {
            // It coasts as far again as moves had still to take it.
            self.vel = (v + (self.target - self.raw) / DECAY).clamp(-FLING_MAX, FLING_MAX);
            self.stage = Stage::Coasting;
        } else {
            self.stage = Stage::Settling;
        }
    }

    /// How fast moves were taking it, up to `now`.
    fn speed(&mut self, now: Instant) -> f32 {
        self.forget(now);
        let Some(&(t0, ..)) = self.samples.front() else {
            return 0.0;
        };
        let dt = now.saturating_duration_since(t0).as_secs_f32();
        if dt < 0.005 {
            return 0.0;
        }
        self.samples.iter().skip(1).map(|s| s.2).sum::<f32>() / dt
    }

    /// Moves it on to `now` from `pos`: where it is drawn, and whether it
    /// still moves.
    fn step(&mut self, now: Instant, pos: f32, room: Room) -> (f32, bool) {
        let dt = now.saturating_duration_since(self.at).as_secs_f32();
        self.at = now;
        self.advance(dt, now, pos, room)
    }

    /// Moves it on by `dt` seconds from `pos`. What changes how it moves
    /// on the way (the moves ended, it reached an end) goes on for the rest
    /// of `dt` as it now moves, so that no frame stands still or is pinned
    /// to an end.
    fn advance(&mut self, dt: f32, now: Instant, pos: f32, room: Room) -> (f32, bool) {
        match self.stage {
            Stage::Following | Stage::Settling => {
                if self.held {
                    return (room.shown(self.raw), true);
                }
                if self.stage == Stage::Following
                    && now.saturating_duration_since(self.last_input) >= END_GAP
                {
                    self.end(now, None);
                    if self.stage == Stage::Coasting {
                        return self.advance(dt, now, pos, room);
                    }
                }
                self.target = room.reach(self.target + self.carry * dt);
                self.carry *= (-dt / DECAY).exp();
                let next = self.raw + (self.target - self.raw) * (1.0 - (-dt / FOLLOW).exp());
                // Near enough, or as near as a float this far down gets.
                self.raw = if (self.target - next).abs() < 0.1 || (next == self.raw && dt > 0.0) {
                    self.target
                } else {
                    next
                };
                let pos = room.shown(self.raw);
                if self.stage == Stage::Settling && self.raw == self.target {
                    if room.inside(pos) {
                        return (pos, false);
                    }
                    self.vel = 0.0;
                    self.stage = Stage::Returning { low: pos < 0.0 };
                }
                (pos, true)
            }
            Stage::Coasting => {
                if !room.inside(pos) {
                    // Let go past an end: the spring takes it back from
                    // where it is, and no further out.
                    let low = pos < 0.0;
                    let inward = if low {
                        self.vel.max(0.0)
                    } else {
                        self.vel.min(0.0)
                    };
                    let most = SPRING * room.give;
                    self.vel = inward.clamp(-most, most);
                    self.stage = Stage::Returning { low };
                    return self.advance(dt, now, pos, room);
                }
                let to = pos + self.vel * dt;
                if !room.inside(to) {
                    // From the end, for what is left of `dt`, as fast as
                    // goes no further past it than moves can push it: a
                    // move that comes while it is out there takes it on,
                    // not back.
                    let edge = to.clamp(0.0, room.max);
                    let rest = dt * (to - edge) / (to - pos);
                    self.vel *= (-(dt - rest) / DECAY).exp();
                    let most = SPRING * std::f32::consts::E * room.give * REACH / (REACH + 1.0);
                    self.vel = self.vel.clamp(-most, most);
                    self.stage = Stage::Returning { low: to < 0.0 };
                    return self.advance(rest, now, edge, room);
                }
                self.vel *= (-dt / DECAY).exp();
                (to, self.vel.abs() > STOP)
            }
            Stage::Returning { low } => {
                // A spring damped just enough not to swing back and forth.
                let edge = if low { 0.0 } else { room.max };
                let (x0, v0) = (pos - edge, self.vel);
                let k = (-SPRING * dt).exp();
                let b = v0 + SPRING * x0;
                let x = (x0 + b * dt) * k;
                self.vel = (v0 - SPRING * b * dt) * k;
                // Near enough, or as near as a float this far down gets.
                if (x.abs() < 0.5 || (edge + x == pos && dt > 0.0)) && self.vel.abs() < STOP {
                    return (edge, false);
                }
                (edge + x, true)
            }
        }
    }
}

impl Ui {
    /// The wheel turned, or fingers moved on the touchpad, over the
    /// pointer. From the nearest node under it up, an `on_wheel` handler
    /// may take it, or a box that can still scroll that way does; if none
    /// can, the nearest that scrolls that way gives past its end. The
    /// moves that follow go on to the same box, or the same handler, until
    /// they end. With Shift held, a wheel that only goes up and down goes
    /// sideways.
    pub fn scroll(&mut self, dx: f32, dy: f32, now: Instant) -> Response {
        self.scroll_notched(dx, dy, Vec2::ZERO, now)
    }

    /// The same, from a mouse's wheel turned by `notches`.
    pub fn scroll_notched(&mut self, dx: f32, dy: f32, notches: Vec2, now: Instant) -> Response {
        let sideways = self.mods.shift && dx == 0.0;
        let turn = |v: Vec2| if sideways { Vec2::new(v.y, 0.0) } else { v };
        let (delta, notches) = (turn(Vec2::new(dx, dy)), turn(notches));
        let pos = self.mouse.at.map_or(Vec2::ZERO, |(x, y)| Vec2::new(x, y));
        // Every handler of node `i` is told, whichever takes it; whether
        // one did, or `None` when the node is gone.
        let ask = |i: NodeId, inert: bool| {
            let (mut handlers, bounds) = tree::with(|t| {
                t.get(i)
                    .map(|n| (n.handlers_of(|h| &h.wheel), n.placed.rect))
            })?;
            if inert {
                handlers.clear();
            }
            let wheel = Wheel {
                delta,
                notches,
                pos,
                local: pos - bounds.origin(),
                bounds,
                mods: self.mods,
                stopped: false,
            };
            let taken = handlers.iter().fold(false, |taken, h| h(&wheel) | taken);
            Some((!handlers.is_empty(), taken))
        };
        let mut r = Response::default();
        // A run a handler took goes on to it while it is there and not
        // disabled, even once the pointer has left it, as a slider's
        // would.
        let taker = self.scroll.taker.take().filter(|&(id, at)| {
            now.saturating_duration_since(at) < END_GAP
                && tree::with(|t| t.get(id).is_some() && !t.disabled(id))
        });
        if let Some((id, _)) = taker
            && let Some((_, true)) = ask(id, false)
        {
            self.scroll.taker = Some((id, now));
            r.changed = true;
            r.redraw = true;
            return r;
        }
        let latched = self.scroll.wheel.filter(|&id| {
            tree::with(|t| {
                t.get(id)
                    .and_then(|n| n.scroller()?.motion.as_ref())
                    .is_some_and(|m| m.taking(now))
            })
        });
        let (mut to, mut fallback) = (None, None);
        // A box the wheel still moves (moves still coming, or going the
        // rest of the way they took it) keeps the wheel from what is in it:
        // what scrolls past the pointer does not take it on the way, as a
        // slider would.
        let carried = self.scroll.wheel.filter(|&id| {
            tree::with(|t| {
                t.get(id)
                    .is_some_and(|n| n.scroller().is_some_and(|s| s.motion.is_some()))
            })
        });
        let (path, inert) = tree::with(|t| {
            let path = Self::path(t, self.mouse.hit);
            let inert = Self::inert(t, &path);
            (path, inert)
        });
        let inside = carried
            .and_then(|c| path.iter().position(|&i| i == c))
            .unwrap_or(0);
        for (k, i) in path.into_iter().enumerate() {
            // A disabled box still scrolls, but is not asked first.
            let Some((asked, taken)) = ask(i, k < inert.max(inside)) else {
                continue;
            };
            r.changed |= asked;
            if taken {
                self.scroll.taker = Some((i, now));
                r.redraw = true;
                return r;
            }
            if latched.is_some() {
                if latched == Some(i) {
                    break;
                }
                continue;
            }
            let can = tree::with(|t| {
                let n = t.get(i)?;
                let by = n.scroll_axis()?.of(delta);
                let p = &n.placed;
                (by != 0.0 && p.max_scroll > 0.0).then_some({
                    (by > 0.0 && p.scroll < p.max_scroll - 0.5) || (by < 0.0 && p.scroll > 0.5)
                })
            });
            match can {
                Some(true) => {
                    to = Some(i);
                    break;
                }
                Some(false) => fallback = fallback.or(Some(i)),
                None => {}
            }
        }
        if let Some(id) = latched.or(to).or(fallback) {
            self.with_motion(id, now, true, |m, by, pos, room| {
                m.push(by.of(delta), now, pos, room);
                None
            });
            self.scroll.wheel = Some(id);
            r.redraw = true;
        }
        r.redraw |= r.changed;
        r
    }

    /// Box `id` glides to `to`.
    pub(super) fn glide(&mut self, id: NodeId, to: f32, now: Instant) {
        self.with_motion(id, now, true, |m, _, pos, room| {
            m.glide(to, pos, room);
            None
        });
    }

    /// The touchpad's moves stopped: the fingers were lifted.
    pub fn scroll_stop(&mut self, now: Instant) -> Response {
        let mut r = Response::default();
        if let Some((id, _)) = self.scroll.taker.take() {
            let pos = self.mouse.at.map_or(Vec2::ZERO, |(x, y)| Vec2::new(x, y));
            let found = tree::with(|t| {
                let n = t.get(id).filter(|_| !t.disabled(id))?;
                Some((n.handlers_of(|h| &h.wheel), n.placed.rect))
            });
            if let Some((handlers, bounds)) = found.filter(|(h, _)| !h.is_empty()) {
                let wheel = Wheel {
                    delta: Vec2::ZERO,
                    notches: Vec2::ZERO,
                    pos,
                    local: pos - bounds.origin(),
                    bounds,
                    mods: self.mods,
                    stopped: true,
                };
                let taken = handlers.iter().fold(false, |taken, h| h(&wheel) | taken);
                r.changed = true;
                r.redraw = taken || r.changed;
            }
        }
        if let Some(id) = self.scroll.wheel.take() {
            self.with_motion(id, now, false, |m, _, _, _| {
                if m.taking(now) {
                    m.end(now, None);
                }
                None
            });
        }
        r
    }

    /// A finger that scrolls `node` moved `by` the way it scrolls.
    pub(super) fn finger_scroll(&mut self, node: NodeId, by: f32, now: Instant) -> Response {
        let moved = self.with_motion(node, now, true, |m, _, pos, room| {
            Some(m.hold(by, pos, room))
        });
        Response {
            redraw: moved,
            ..Response::default()
        }
    }

    /// The finger that scrolled `node` was lifted, going `v` fast.
    pub(super) fn finger_lifted(&mut self, node: NodeId, v: f32, now: Instant) {
        self.with_motion(node, now, false, |m, _, _, _| {
            m.end(now, Some(v.clamp(-FLING_MAX, FLING_MAX)));
            None
        });
    }

    /// A finger came down on `nodes`: those that move stop, or go back to
    /// their ends.
    pub(super) fn catch_scrolls(&mut self, nodes: &[NodeId], now: Instant) {
        for &id in nodes {
            let stopped = tree::with(|t| {
                let n = t.get_mut(id)?;
                let room = Room::of(n)?;
                let pos = n.placed.scroll;
                let s = n.scroller_mut()?;
                let m = s.motion.as_mut()?;
                if room.inside(pos) {
                    s.motion = None;
                    return Some(true);
                }
                *m = Motion::new(pos, room, now);
                Some(false)
            });
            if stopped == Some(true) {
                self.scroll.moving.retain(|&n| n != id);
            }
        }
    }

    /// Moves the boxes that move on to `now`; says whether any did.
    pub(super) fn step_scrolls(&mut self, now: Instant) -> bool {
        let mut moved = false;
        for id in std::mem::take(&mut self.scroll.moving) {
            let (alive, changed) = tree::with(|t| {
                let Some(n) = t.get_mut(id) else {
                    return (false, false);
                };
                let (Some(room), pos) = (Room::of(n), n.placed.scroll) else {
                    return (false, false);
                };
                let Some(s) = n.scroller_mut() else {
                    return (false, false);
                };
                let Some(m) = s.motion.as_mut() else {
                    return (false, false);
                };
                let (to, alive) = m.step(now, pos, room);
                if !alive {
                    s.motion = None;
                }
                n.placed.scroll = to;
                let changed = to != pos;
                if changed {
                    t.mark(id);
                }
                (alive, changed)
            });
            moved |= changed;
            if alive {
                self.scroll.moving.push(id);
            }
        }
        moved
    }

    /// Calls `f` with the motion of box `id` (made if there is none and
    /// `make`), the way it scrolls, where it is and its room; draws it where
    /// `f` says, if it says. Says whether it moved.
    fn with_motion(
        &mut self,
        id: NodeId,
        now: Instant,
        make: bool,
        f: impl FnOnce(&mut Motion, Axis, f32, Room) -> Option<f32>,
    ) -> bool {
        let found = tree::with(|t| {
            let n = t.get_mut(id)?;
            let room = Room::of(n)?;
            let pos = n.placed.scroll;
            let s = n.scroller_mut()?;
            let axis = s.axis;
            if s.motion.is_none() && !make {
                return None;
            }
            let m = s.motion.get_or_insert_with(|| Motion::new(pos, room, now));
            let to = f(m, axis, pos, room);
            if let Some(to) = to
                && to != pos
            {
                n.placed.scroll = to;
                t.mark(id);
                return Some(true);
            }
            Some(false)
        });
        if found.is_some() && !self.scroll.moving.contains(&id) {
            self.scroll.moving.push(id);
        }
        found == Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOM: Room = Room {
        max: 200.0,
        give: 15.0,
    };

    fn ms(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    /// Steps `m` from `pos` every 8 ms from `from` until it stops; where it
    /// ends, and the furthest it went past the end at `max`.
    fn settle(m: &mut Motion, mut pos: f32, t0: Instant, from: u64) -> (f32, f32) {
        let mut over = 0.0f32;
        for i in 1..2000 {
            let (to, alive) = m.step(ms(t0, from + i * 8), pos, ROOM);
            pos = to;
            over = over.max(pos - ROOM.max).max(-pos);
            if !alive {
                return (pos, over);
            }
        }
        panic!("still moving at {pos}");
    }

    #[test]
    fn the_ends_give_less_the_further_they_are_pushed() {
        for d in [1.0, 10.0, 100.0, 1000.0] {
            let shown = ROOM.shown(ROOM.max + d);
            assert!(shown > ROOM.max && shown < ROOM.max + ROOM.give, "{shown}");
            assert!((ROOM.raw(shown) - (ROOM.max + d)).abs() < d * 1e-3);
            assert!((ROOM.shown(-d) + (shown - ROOM.max)).abs() < 1e-3);
        }
        assert_eq!(ROOM.shown(50.0), 50.0);
    }

    #[test]
    fn slow_moves_go_as_far_and_quick_ones_further() {
        let t0 = Instant::now();
        let mut slow = Motion::new(0.0, ROOM, t0);
        for i in 0..5 {
            slow.push(4.0, ms(t0, i * 16), 0.0, ROOM);
        }
        assert_eq!(slow.target, 20.0);
        let mut quick = Motion::new(0.0, ROOM, t0);
        for i in 0..5 {
            quick.push(40.0, ms(t0, i * 16), 0.0, ROOM);
        }
        assert!(quick.target > 250.0, "{}", quick.target);
    }

    #[test]
    fn it_glides_to_where_a_notch_takes_it() {
        let t0 = Instant::now();
        let mut m = Motion::new(0.0, ROOM, t0);
        m.push(15.0, t0, 0.0, ROOM);
        let (pos, _) = m.step(ms(t0, 16), 0.0, ROOM);
        assert!(pos > 0.0 && pos < 15.0, "on its way: {pos}");
        assert_eq!(settle(&mut m, pos, t0, 16).0, 15.0, "and no further");
    }

    #[test]
    fn a_quick_run_coasts_and_a_still_one_does_not() {
        let t0 = Instant::now();
        let mut m = Motion::new(0.0, ROOM, t0);
        for i in 0..4 {
            m.push(10.0, ms(t0, i * 8), 0.0, ROOM);
        }
        m.end(ms(t0, 24), None);
        assert_eq!(m.stage, Stage::Coasting);
        let (pos, _) = settle(&mut m, 0.0, t0, 24);
        assert!(
            pos > m.target,
            "it coasted past where the moves took it: {pos}"
        );

        let mut m = Motion::new(0.0, ROOM, t0);
        for i in 0..4 {
            m.push(10.0, ms(t0, i * 8), 0.0, ROOM);
        }
        // The fingers rested before they were lifted.
        m.end(ms(t0, 200), None);
        assert_eq!(m.stage, Stage::Settling);
    }

    #[test]
    fn a_run_with_no_stop_ends_by_itself() {
        let t0 = Instant::now();
        let mut m = Motion::new(0.0, ROOM, t0);
        m.push(15.0, t0, 0.0, ROOM);
        assert!(m.taking(ms(t0, 59)));
        assert!(!m.taking(ms(t0, 60)));
    }

    #[test]
    fn past_the_end_it_comes_back() {
        let t0 = Instant::now();
        let mut m = Motion::new(200.0, ROOM, t0);
        m.push(100.0, t0, 200.0, ROOM);
        m.end(ms(t0, 100), None);
        let (pos, over) = settle(&mut m, 200.0, t0, 0);
        assert_eq!(pos, 200.0);
        assert!(over > 0.0 && over < ROOM.give, "{over}");
    }

    #[test]
    fn coasting_into_an_end_goes_past_it_and_back() {
        let t0 = Instant::now();
        let mut m = Motion::new(150.0, ROOM, t0);
        m.raw = 150.0;
        m.end(t0, Some(3000.0));
        let (pos, over) = settle(&mut m, 150.0, t0, 0);
        assert_eq!(pos, 200.0);
        assert!(over > 1.0 && over <= ROOM.give, "{over}");
    }

    #[test]
    fn a_move_while_a_coast_bounces_off_an_end_takes_it_on() {
        let t0 = Instant::now();
        let mut m = Motion::new(150.0, ROOM, t0);
        m.end(t0, Some(FLING_MAX));
        // Out as far as the bounce takes it.
        let (mut pos, mut i) = (150.0, 0);
        loop {
            i += 1;
            let (to, _) = m.step(ms(t0, i * 8), pos, ROOM);
            if to < pos && to > ROOM.max {
                break;
            }
            pos = to;
        }
        let most = ROOM.shown(ROOM.reach(f32::MAX));
        assert!(pos > ROOM.max + 1.0 && pos <= most + 1e-3, "{pos}");
        // Moves the same way from there take it no further back.
        for k in 0..5 {
            let at = ms(t0, (i + k) * 8);
            m.push(15.0, at, pos, ROOM);
            let (to, _) = m.step(ms(t0, (i + k) * 8 + 8), pos, ROOM);
            assert!(to >= pos - 1e-3, "taken back: {pos} to {to}");
            pos = to;
        }
    }

    #[test]
    fn no_frame_stands_still_as_a_run_turns_to_coasting() {
        let t0 = Instant::now();
        let mut m = Motion::new(0.0, ROOM, t0);
        let mut pos = 0.0;
        for i in 0..6 {
            m.push(10.0, ms(t0, i * 8), pos, ROOM);
            pos = m.step(ms(t0, i * 8), pos, ROOM).0;
        }
        for i in 6..20 {
            let (to, _) = m.step(ms(t0, i * 8), pos, ROOM);
            if m.stage == Stage::Coasting {
                assert!(to > pos + 1.0, "stood still at {pos}");
                return;
            }
            pos = to;
        }
        panic!("it did not coast");
    }

    #[test]
    fn a_coast_that_reaches_an_end_goes_past_it_in_the_same_frame() {
        let t0 = Instant::now();
        let mut m = Motion::new(190.0, ROOM, t0);
        m.end(t0, Some(3000.0));
        let (pos, alive) = m.step(ms(t0, 16), 190.0, ROOM);
        assert!(alive && pos > ROOM.max, "{pos}");
        assert!(matches!(m.stage, Stage::Returning { low: false }));
    }

    #[test]
    fn the_other_way_stops_the_coasting() {
        let t0 = Instant::now();
        let mut m = Motion::new(0.0, ROOM, t0);
        m.end(t0, Some(2000.0));
        let (pos, _) = m.step(ms(t0, 16), 0.0, ROOM);
        m.push(-5.0, ms(t0, 16), pos, ROOM);
        assert_eq!(m.carry, 0.0);
        assert_eq!(m.target, pos - 5.0);
        // The same way carries it on.
        let mut m = Motion::new(0.0, ROOM, t0);
        m.end(t0, Some(2000.0));
        let (pos, _) = m.step(ms(t0, 16), 0.0, ROOM);
        m.push(5.0, ms(t0, 16), pos, ROOM);
        assert!(m.carry > 1000.0);
    }

    #[test]
    fn let_go_past_an_end_it_eases_back_from_where_it_is() {
        let t0 = Instant::now();
        let mut m = Motion::new(0.0, ROOM, t0);
        // Pulled down at the top, and let go while still pulling.
        for i in 0..6 {
            m.push(-20.0, ms(t0, i * 8), ROOM.shown(m.raw), ROOM);
            m.step(ms(t0, i * 8), ROOM.shown(m.raw), ROOM);
        }
        let mut pos = ROOM.shown(m.raw);
        assert!(pos < -5.0, "{pos}");
        m.end(ms(t0, 40), None);
        let pulled = pos;
        let mut back = None;
        for i in 1..500 {
            let (to, alive) = m.step(ms(t0, 40 + i * 8), pos, ROOM);
            assert!(to >= pulled - 1e-3, "no further out: {to} < {pulled}");
            assert!(to - pos < 1.5, "no jump: {pos} to {to}");
            pos = to;
            if !alive {
                back = Some(i * 8);
                break;
            }
        }
        assert_eq!(pos, 0.0);
        assert!(back.is_some_and(|t| t > 300), "{back:?} ms");
    }

    mod in_a_window {
        use super::super::super::tests::Rig;
        use super::ms;
        use crate::input::Phase as WPhase;
        use crate::reactive::flush;
        use crate::style::Color;
        use crate::tree;
        use crate::view::{col, row, scroll};
        use std::time::Instant;

        /// How far each scrolled box is scrolled, outermost first.
        fn scrolled() -> Vec<f32> {
            tree::with(|t| {
                let mut found: Vec<(f32, f32)> = t
                    .nodes
                    .values()
                    .filter(|n| n.scrolls())
                    .map(|n| (n.placed.rect.h, n.placed.scroll))
                    .collect();
                found.sort_by(|a, b| b.0.total_cmp(&a.0));
                found.into_iter().map(|f| f.1).collect()
            })
        }

        #[test]
        fn a_run_of_moves_stays_on_its_box() {
            let inner = scroll()
                .h(50.0)
                .children((0..4).map(|_| row().h(25.0).background(Color::WHITE)));
            let view = col().child(
                scroll()
                    .h(100.0)
                    .child(inner)
                    .children((0..10).map(|_| row().h(30.0))),
            );
            let mut r = Rig::new(view, (100.0, 100.0));
            r.ui.pointer_move(50.0, 25.0, &mut r.ts);
            let t0 = r.clock;
            for i in 0..10 {
                r.ui.scroll(0.0, 10.0, ms(t0, i * 8));
                r.ui.tick(ms(t0, i * 8));
                r.frame();
            }
            let s = scrolled();
            assert_eq!(s[0], 0.0, "the outer box did not take it");
            assert!(s[1] > 50.0, "the inner one went past its end: {s:?}");
            r.ui.scroll_stop(ms(t0, 80));
            r.clock = ms(t0, 80);
            r.settle();
            assert_eq!(scrolled(), [0.0, 50.0]);
            // A new run, from the inner box's end, goes to the outer one.
            r.wheel(0.0, 10.0);
            assert_eq!(scrolled(), [10.0, 50.0]);
        }

        #[test]
        fn the_touchpad_lifted_fast_coasts() {
            let view = col().child(scroll().h(100.0).children((0..100).map(|_| row().h(30.0))));
            let mut r = Rig::new(view, (100.0, 100.0));
            r.ui.pointer_move(50.0, 50.0, &mut r.ts);
            let t0 = r.clock;
            for i in 0..5 {
                r.ui.scroll(0.0, 8.0, ms(t0, i * 8));
            }
            r.ui.scroll_stop(ms(t0, 32));
            r.clock = ms(t0, 32);
            r.settle();
            assert!(scrolled()[0] > 100.0, "{:?}", scrolled());
        }

        #[test]
        fn a_finger_pulls_past_the_end_and_it_comes_back() {
            let view = col().child(
                scroll()
                    .h(100.0)
                    .children((0..10).map(|_| row().h(30.0).background(Color::WHITE))),
            );
            let mut r = Rig::new(view, (100.0, 100.0));
            let t0 = Instant::now();
            r.ui.touch(0, WPhase::Begin, 50.0, 20.0, t0, &mut r.ts);
            r.ui.touch(0, WPhase::Update, 50.0, 50.0, ms(t0, 100), &mut r.ts);
            r.ui.touch(0, WPhase::Update, 50.0, 80.0, ms(t0, 200), &mut r.ts);
            flush();
            r.frame();
            let pulled = scrolled()[0];
            assert!(pulled < 0.0 && pulled > -15.0, "{pulled}");
            r.ui.touch(0, WPhase::End, 50.0, 80.0, ms(t0, 400), &mut r.ts);
            r.clock = ms(t0, 400);
            r.settle();
            assert_eq!(scrolled(), [0.0]);
        }

        #[test]
        fn asking_for_a_place_stops_it() {
            let to = crate::view::NodeRef::new();
            let view = col().child(
                scroll()
                    .h(100.0)
                    .node_ref(to)
                    .children((0..100).map(|_| row().h(30.0))),
            );
            let mut r = Rig::new(view, (100.0, 100.0));
            r.ui.pointer_move(50.0, 50.0, &mut r.ts);
            let t0 = r.clock;
            r.ui.scroll(0.0, 300.0, t0);
            r.ui.tick(ms(t0, 16));
            to.scroll_to(40.0);
            r.frame();
            r.clock = ms(t0, 16);
            r.settle();
            assert_eq!(scrolled(), [40.0]);
        }
    }
}
