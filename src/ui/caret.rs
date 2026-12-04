//! How an input's cursor is drawn as time goes: blinking or pulsing while
//! it is left where it is, and gliding along a line to where it goes.
//!
//! What it is drawn as is worked out when the input is painted, from where
//! it is and how long ago it came there (`Drawn::at`), which also says
//! when it would next look otherwise and whether it moves at every frame
//! now. Only the focused input shows a cursor, so the `Ui` asks only that
//! one: `step_caret` has it painted again when that time comes, and the
//! loop waits for it by `deadline` and `animating`, so that a blinking
//! cursor costs a frame at each blink and nothing between.

use std::f32::consts::TAU;
use std::time::{Duration, Instant};

use super::Ui;
use crate::style::{Caret, CaretMotion};
use crate::tree::{self, InputNode};

/// Half a round: shown, then hidden; or still, then shrinking and growing.
const HALF: Duration = Duration::from_millis(600);
/// How many rounds it blinks or pulses before it stays still and shown:
/// about ten seconds.
const ROUNDS: u32 = 9;
/// How long a glide takes.
const GLIDE: Duration = Duration::from_millis(100);
/// How short a pulse makes it, as a part of its height.
const SHORTEST: f32 = 0.2;

/// Where a cursor is, as its text is laid out: x, the top of its line and
/// the line's height, in the text's own pixels; and its offset and how
/// long the text shown is, so that an edit that leaves it where it was
/// (a character deleted after it) still starts it over.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Spot {
    pub x: f32,
    pub top: f32,
    pub h: f32,
    pub offset: usize,
    pub len: usize,
}

/// What a cursor is drawn as now: where along its line, whether it shows,
/// and how much of its height (from its middle).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Now {
    pub x: f32,
    pub shown: bool,
    pub part: f32,
}

/// How an input's cursor was last drawn.
#[derive(Debug, Default)]
pub(crate) struct Drawn {
    /// Where it was, and since when it has been there.
    last: Option<(Spot, Instant)>,
    /// The x it glides from, and when it began to.
    glide: Option<(f32, Instant)>,
    /// When it next looks other than it was drawn.
    next: Option<Instant>,
    /// It looks otherwise at every frame now: it glides or pulses.
    moving: bool,
}

impl Drawn {
    /// What the cursor, at `spot` now (`None` while it shows none), is drawn
    /// as, and what is to be known of it until it is drawn again.
    pub fn at(&mut self, spot: Option<Spot>, caret: &Caret, now: Instant) -> Option<Now> {
        let Some(spot) = spot else {
            *self = Self::default();
            return None;
        };
        let since = match self.last {
            Some((last, since)) if last == spot => since,
            Some((last, _)) => {
                // A glide turned on its way starts from where it had got to.
                let along = caret.smooth && last.top == spot.top && last.h == spot.h;
                self.glide = along.then(|| (self.glided(last.x, now).0, now));
                now
            }
            None => {
                self.glide = None;
                now
            }
        };
        self.last = Some((spot, since));
        let (x, gliding) = self.glided(spot.x, now);
        if !gliding {
            self.glide = None;
        }

        let idle = now.saturating_duration_since(since);
        let halves = (idle.as_nanos() / HALF.as_nanos()) as u32;
        let still = caret.motion == CaretMotion::Still || halves >= 2 * ROUNDS;
        let second = halves % 2 == 1;
        let next = (!still).then(|| since + HALF * (halves + 1));
        let (shown, part, pulsing) = match caret.motion {
            _ if still => (true, 1.0, false),
            CaretMotion::Blink => (!second, 1.0, false),
            CaretMotion::Pulse if second => {
                let u = (idle - HALF * halves).as_secs_f32() / HALF.as_secs_f32();
                let dip = (1.0 - (u * TAU).cos()) / 2.0;
                (true, 1.0 - (1.0 - SHORTEST) * dip, true)
            }
            _ => (true, 1.0, false),
        };
        self.next = next;
        self.moving = gliding || pulsing;
        Some(Now { x, shown, part })
    }

    /// Where a glide towards `to` has got to now, and whether it goes on.
    fn glided(&self, to: f32, now: Instant) -> (f32, bool) {
        let Some((from, began)) = self.glide else {
            return (to, false);
        };
        let u = now.saturating_duration_since(began).as_secs_f32() / GLIDE.as_secs_f32();
        if u >= 1.0 {
            return (to, false);
        }
        // Quick at first and slowing to a stop.
        let eased = 1.0 - (1.0 - u).powi(3);
        (from + (to - from) * eased, true)
    }

    /// Whether it is to be painted again at `now`. Once it is, what was
    /// known of it is forgotten until it is painted: one that is not (its
    /// input scrolled out of sight) asks for no more frames.
    fn due(&mut self, now: Instant) -> bool {
        let due = self.moving || self.next.is_some_and(|n| n <= now);
        if due {
            self.next = None;
            self.moving = false;
        }
        due
    }
}

impl Ui {
    /// The focused input, if it is one.
    fn with_focused_input<R>(&self, f: impl FnOnce(&InputNode) -> R) -> Option<R> {
        let id = self.focus.node?;
        tree::with(|t| t.get(id).and_then(|n| n.input()).map(f))
    }

    /// Has the focused input painted again if its cursor would look
    /// otherwise now; says whether it does.
    pub(super) fn step_caret(&self, now: Instant) -> bool {
        let Some(id) = self.focus.node else {
            return false;
        };
        tree::with(|t| {
            let due = t
                .get_mut(id)
                .and_then(|n| n.input_mut())
                .is_some_and(|i| i.drawn.due(now));
            if due {
                t.mark_paint(id);
            }
            due
        })
    }

    /// When the focused input's cursor next blinks, or stops pulsing.
    pub(super) fn caret_due(&self) -> Option<Instant> {
        self.with_focused_input(|i| i.drawn.next).flatten()
    }

    /// The focused input's cursor glides or pulses, wanting a frame at
    /// every one.
    pub(super) fn caret_moving(&self) -> bool {
        self.with_focused_input(|i| i.drawn.moving).unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spot(x: f32, top: f32, offset: usize) -> Option<Spot> {
        Some(Spot {
            x,
            top,
            h: 20.0,
            offset,
            len: 10,
        })
    }

    fn caret(motion: CaretMotion, smooth: bool) -> Caret {
        Caret {
            motion,
            smooth,
            ..Caret::default()
        }
    }

    fn ms(t: Instant, n: u64) -> Instant {
        t + Duration::from_millis(n)
    }

    #[test]
    fn it_blinks_from_where_it_came_and_then_stays_shown() {
        let c = caret(CaretMotion::Blink, false);
        let mut d = Drawn::default();
        let t0 = Instant::now();
        assert!(d.at(spot(5.0, 0.0, 1), &c, t0).unwrap().shown);
        assert_eq!(d.next, Some(ms(t0, 600)));
        assert!(!d.moving, "a blink is a frame at a time");
        assert!(!d.at(spot(5.0, 0.0, 1), &c, ms(t0, 700)).unwrap().shown);
        assert_eq!(d.next, Some(ms(t0, 1200)));
        // Moved, it shows again at once and counts from there.
        assert!(d.at(spot(9.0, 0.0, 2), &c, ms(t0, 800)).unwrap().shown);
        assert_eq!(d.next, Some(ms(t0, 1400)));
        // Left long enough, it shows and stays.
        let late = ms(t0, 800 + 1200 * ROUNDS as u64);
        assert!(d.at(spot(9.0, 0.0, 2), &c, late).unwrap().shown);
        assert_eq!(d.next, None);
    }

    #[test]
    fn an_edit_that_leaves_it_where_it_was_starts_it_over() {
        let c = caret(CaretMotion::Blink, false);
        let mut d = Drawn::default();
        let t0 = Instant::now();
        d.at(spot(5.0, 0.0, 1), &c, t0);
        let mut shorter = spot(5.0, 0.0, 1);
        shorter.as_mut().unwrap().len = 9;
        assert!(d.at(shorter, &c, ms(t0, 700)).unwrap().shown);
    }

    #[test]
    fn it_pulses_between_stills() {
        let c = caret(CaretMotion::Pulse, false);
        let mut d = Drawn::default();
        let t0 = Instant::now();
        assert_eq!(d.at(spot(5.0, 0.0, 1), &c, t0).unwrap().part, 1.0);
        assert!(!d.moving);
        assert_eq!(d.next, Some(ms(t0, 600)));
        let mid = d.at(spot(5.0, 0.0, 1), &c, ms(t0, 900)).unwrap();
        assert!(mid.shown);
        assert!((mid.part - SHORTEST).abs() < 1e-3, "{}", mid.part);
        assert!(d.moving);
        let late = ms(t0, 1200 * ROUNDS as u64);
        assert_eq!(d.at(spot(5.0, 0.0, 1), &c, late).unwrap().part, 1.0);
        assert!(!d.moving);
        assert_eq!(d.next, None);
    }

    #[test]
    fn it_glides_along_a_line_and_jumps_to_another() {
        let c = caret(CaretMotion::Still, true);
        let mut d = Drawn::default();
        let t0 = Instant::now();
        assert_eq!(d.at(spot(0.0, 0.0, 0), &c, t0).unwrap().x, 0.0);
        assert!(!d.moving, "shown for the first time, it is there at once");
        let x = d.at(spot(10.0, 0.0, 1), &c, t0).unwrap().x;
        assert_eq!(x, 0.0);
        assert!(d.moving);
        let half = d.at(spot(10.0, 0.0, 1), &c, ms(t0, 50)).unwrap().x;
        assert!(half > 5.0 && half < 10.0, "{half}");
        // Typed on before it got there, it goes on from where it is.
        let on = d.at(spot(20.0, 0.0, 2), &c, ms(t0, 50)).unwrap().x;
        assert_eq!(on, half);
        assert_eq!(d.at(spot(20.0, 0.0, 2), &c, ms(t0, 150)).unwrap().x, 20.0);
        assert!(!d.moving);
        // To the next line it jumps.
        assert_eq!(d.at(spot(3.0, 20.0, 3), &c, ms(t0, 200)).unwrap().x, 3.0);
        assert!(!d.moving);
    }

    #[test]
    fn without_smooth_it_jumps() {
        let c = caret(CaretMotion::Still, false);
        let mut d = Drawn::default();
        let t0 = Instant::now();
        d.at(spot(0.0, 0.0, 0), &c, t0);
        assert_eq!(d.at(spot(10.0, 0.0, 1), &c, t0).unwrap().x, 10.0);
        assert!(!d.moving);
        assert_eq!(d.next, None, "still, it is not drawn again by itself");
    }
}
