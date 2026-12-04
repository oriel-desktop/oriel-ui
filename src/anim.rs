//! Animation: signals that move. `animate(target, curve)` is a signal that
//! goes to whatever `target` gives, along `curve`, each time that changes;
//! `clock()` is the seconds since it was made. The loop steps them at the
//! start of each frame, so they are signals like any other: what follows
//! them changes as they move, and the windows that show it are drawn again,
//! at the compositor's pace, until they stop.
//!
//! They live as long as the scope they were made in.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::geom::Vec2;
use crate::reactive::{Signal, effect, signal, untrack};
use crate::shape::Angle;
use crate::style::Color;

/// How a value goes to a new target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Curve {
    /// At an even speed.
    Linear(Duration),
    /// Fast, then slowing down (cubic ease-out): for things that respond to the user.
    EaseOut(Duration),
    /// Slow at both ends (cubic ease-in-out): for things that move on their own.
    EaseInOut(Duration),
    /// A spring pulling it to its target; it keeps its speed when the target
    /// changes on the way. Stiffness is how hard it pulls, damping how much
    /// it is held back (less than `2 * sqrt(stiffness)` overshoots).
    Spring { stiffness: f32, damping: f32 },
}

impl Curve {
    /// An ease-out of `ms` milliseconds.
    pub const fn ms(ms: u64) -> Curve {
        Curve::EaseOut(Duration::from_millis(ms))
    }

    /// A spring that settles quickly without overshooting.
    pub const SPRING: Curve = Curve::Spring {
        stiffness: 300.0,
        damping: 35.0,
    };

    /// A spring that bounces a little.
    pub const BOUNCY: Curve = Curve::Spring {
        stiffness: 300.0,
        damping: 18.0,
    };

    /// No way at all: the value is its target at once, in the same pass,
    /// and whatever it was on its way to is forgotten.
    pub const JUMP: Curve = Curve::Linear(Duration::ZERO);

    /// Whether it takes no time, so that the value is set rather than moved.
    fn is_jump(self) -> bool {
        matches!(self, Curve::Linear(d) | Curve::EaseOut(d) | Curve::EaseInOut(d) if d.is_zero())
    }
}

/// What `animate` can move: a value that is a few numbers, each of which
/// goes to its target on its own (a length, a point, a color).
pub trait Animated: Clone + PartialEq + 'static {
    /// Its numbers; those it has none for are 0.
    fn parts(&self) -> [f32; 4];
    fn from_parts(parts: [f32; 4]) -> Self;
}

impl Animated for f32 {
    fn parts(&self) -> [f32; 4] {
        [*self, 0.0, 0.0, 0.0]
    }

    fn from_parts(p: [f32; 4]) -> Self {
        p[0]
    }
}

impl Animated for Vec2 {
    fn parts(&self) -> [f32; 4] {
        [self.x, self.y, 0.0, 0.0]
    }

    fn from_parts(p: [f32; 4]) -> Self {
        Vec2::new(p[0], p[1])
    }
}

impl Animated for Color {
    fn parts(&self) -> [f32; 4] {
        self.to_array()
    }

    fn from_parts([r, g, b, a]: [f32; 4]) -> Self {
        Color::rgba(r, g, b, a)
    }
}

impl Animated for Angle {
    fn parts(&self) -> [f32; 4] {
        [self.radians(), 0.0, 0.0, 0.0]
    }

    fn from_parts(p: [f32; 4]) -> Self {
        Angle::rad(p[0])
    }
}

struct Anim {
    /// Which `animate` it is of.
    id: u64,
    /// Sets its signal; says whether the signal is still there.
    set: Rc<dyn Fn([f32; 4]) -> bool>,
    curve: Curve,
    from: [f32; 4],
    to: [f32; 4],
    start: Instant,
    value: [f32; 4],
    velocity: [f32; 4],
    last: Instant,
}

struct Clock {
    signal: Signal<f32>,
    began: Instant,
}

#[derive(Default)]
struct Animator {
    anims: Vec<Anim>,
    clocks: Vec<Clock>,
    next: u64,
}

thread_local! {
    static ANIMATOR: RefCell<Animator> = RefCell::default();
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

fn ease_in_out(t: f32) -> f32 {
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

impl Anim {
    /// Moves it to where it is at `now`; says whether it is still moving.
    fn step(&mut self, now: Instant) -> bool {
        let timed = |d: Duration, f: fn(f32) -> f32, a: &mut Anim| {
            let t = if d.is_zero() {
                1.0
            } else {
                (now.saturating_duration_since(a.start).as_secs_f32() / d.as_secs_f32()).min(1.0)
            };
            let k = f(t);
            for i in 0..4 {
                a.value[i] = a.from[i] + (a.to[i] - a.from[i]) * k;
            }
            if t >= 1.0 {
                // Its target itself, not that to the last bit: what waits
                // for it to arrive asks whether it is there.
                a.value = a.to;
            }
            t < 1.0
        };
        let moving = match self.curve {
            Curve::Linear(d) => timed(d, |t| t, self),
            Curve::EaseOut(d) => timed(d, ease_out, self),
            Curve::EaseInOut(d) => timed(d, ease_in_out, self),
            Curve::Spring { stiffness, damping } => {
                // A frame's time in steps of a millisecond, at most a tenth
                // of a second (after a stall it picks up rather than jumps).
                let dt = now
                    .saturating_duration_since(self.last)
                    .as_secs_f32()
                    .min(0.1);
                let steps = (dt * 1000.0).ceil() as usize;
                let h = if steps > 0 { dt / steps as f32 } else { 0.0 };
                let mut settled = true;
                for i in 0..4 {
                    let (mut value, mut velocity, to) =
                        (self.value[i], self.velocity[i], self.to[i]);
                    for _ in 0..steps {
                        let force = -stiffness * (value - to) - damping * velocity;
                        velocity += force * h;
                        value += velocity * h;
                    }
                    let scale = (to - self.from[i]).abs().max(1.0);
                    (self.value[i], self.velocity[i]) = (value, velocity);
                    settled &= (value - to).abs() < 0.001 * scale && velocity.abs() < 0.01 * scale;
                }
                if settled {
                    self.value = self.to;
                    self.velocity = [0.0; 4];
                }
                !settled
            }
        };
        self.last = now;
        moving
    }
}

/// The curves of something that comes and goes (`presence`, `transition`):
/// one `Curve` for both ways, or `(coming, going)`.
pub trait IntoCurves {
    fn into_curves(self) -> (Curve, Curve);
}

impl IntoCurves for Curve {
    fn into_curves(self) -> (Curve, Curve) {
        (self, self)
    }
}

impl IntoCurves for (Curve, Curve) {
    fn into_curves(self) -> (Curve, Curve) {
        self
    }
}

/// A signal that is `target` at first and goes to each new value it gives
/// along `curve`, from wherever it is then: a number, a point or a color
/// (each of whose parts goes on its own).
pub fn animate<T: Animated>(target: impl Fn() -> T + 'static, curve: Curve) -> Signal<T> {
    animate_with(untrack(&target), target, move |_| curve)
}

/// `animate`, along the curve `curve` gives for each new target, asked when
/// the target changes and again when a signal it reads does: a thumb that
/// glides to where a click puts it but is under the pointer while dragged
/// gives `Curve::JUMP` while dragged.
pub fn animate_by<T: Animated>(
    target: impl Fn() -> T + 'static,
    curve: impl Fn(&T) -> Curve + 'static,
) -> Signal<T> {
    animate_with(untrack(&target), target, curve)
}

/// `animate`, but `from` at first, so that it sets off for `target` at
/// once, and along the curve `curve` gives for where it is to go.
pub(crate) fn animate_with<T: Animated>(
    from: T,
    target: impl Fn() -> T + 'static,
    curve: impl Fn(&T) -> Curve + 'static,
) -> Signal<T> {
    let value = signal(from);
    let id = ANIMATOR.with(|a| {
        let mut a = a.borrow_mut();
        a.next += 1;
        a.next
    });
    effect(move || {
        let to = target();
        let curve = curve(&to);
        let to = to.parts();
        let now = crate::time::now();
        let at = untrack(|| value.with(T::parts));
        if curve.is_jump() {
            ANIMATOR.with(|a| a.borrow_mut().anims.retain(|x| x.id != id));
            if at != to {
                value.set(T::from_parts(to));
            }
            return;
        }
        ANIMATOR.with(|a| {
            let mut a = a.borrow_mut();
            match a.anims.iter_mut().find(|x| x.id == id) {
                Some(x) if x.to != to => {
                    x.from = x.value;
                    x.to = to;
                    x.start = now;
                    x.curve = curve;
                }
                Some(_) => {}
                None if at != to => a.anims.push(Anim {
                    id,
                    set: Rc::new(move |parts| {
                        value.set(T::from_parts(parts));
                        value.is_alive()
                    }),
                    curve,
                    from: at,
                    to,
                    start: now,
                    value: at,
                    velocity: [0.0; 4],
                    last: now,
                }),
                None => {}
            }
        });
    });
    value
}

/// A signal of the seconds since it was made, for what moves all the time
/// (a spinner): while it lives, the windows that show what follows it are
/// drawn at every frame.
pub fn clock() -> Signal<f32> {
    let s = signal(0.0);
    ANIMATOR.with(|a| {
        a.borrow_mut().clocks.push(Clock {
            signal: s,
            began: crate::time::now(),
        })
    });
    s
}

/// Steps every animation and clock to `now`, setting their signals.
pub(crate) fn tick(now: Instant) {
    type Moved = (u64, Rc<dyn Fn([f32; 4]) -> bool>, [f32; 4]);
    let (moved, clocks): (Vec<Moved>, Vec<(Signal<f32>, f32)>) = ANIMATOR.with(|a| {
        let mut a = a.borrow_mut();
        a.clocks.retain(|c| c.signal.is_alive());
        let mut moved = Vec::new();
        a.anims.retain_mut(|x| {
            let moving = x.step(now);
            moved.push((x.id, x.set.clone(), x.value));
            moving
        });
        let clocks = a
            .clocks
            .iter()
            .map(|c| {
                (
                    c.signal,
                    now.saturating_duration_since(c.began).as_secs_f32(),
                )
            })
            .collect();
        (moved, clocks)
    });
    for (id, set, value) in moved {
        if !set(value) {
            // Its signal went with its scope.
            ANIMATOR.with(|a| a.borrow_mut().anims.retain(|x| x.id != id));
        }
    }
    for (s, v) in clocks {
        s.set(v);
    }
}

/// Something is moving: frames are wanted.
pub(crate) fn running() -> bool {
    ANIMATOR.with(|a| {
        let a = a.borrow();
        !a.anims.is_empty() || !a.clocks.is_empty()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reactive::{Scope, flush};

    #[test]
    fn eases_to_its_target() {
        let target = signal(0.0);
        let v = animate(move || target.get(), Curve::ms(100));
        assert_eq!(v.get(), 0.0, "starts at its target");
        assert!(!running());
        target.set(100.0);
        flush();
        assert!(running());
        let t0 = Instant::now();
        tick(t0 + Duration::from_millis(50));
        let mid = v.get();
        assert!(mid > 50.0 && mid < 100.0, "{mid}");
        tick(t0 + Duration::from_millis(200));
        assert_eq!(v.get(), 100.0);
        assert!(!running(), "done");
    }

    #[test]
    fn colors_go_part_by_part() {
        let on = signal(false);
        let c = animate(
            move || if on.get() { Color::WHITE } else { Color::BLACK },
            Curve::Linear(Duration::from_millis(100)),
        );
        on.set(true);
        flush();
        let t0 = Instant::now();
        tick(t0 + Duration::from_millis(50));
        let mid = c.get();
        assert!(
            mid.r > 0.3 && mid.r < 0.7 && mid.r == mid.g && mid.a == 1.0,
            "{mid:?}"
        );
        tick(t0 + Duration::from_millis(200));
        assert_eq!(c.get(), Color::WHITE);
    }

    #[test]
    fn springs_settle() {
        let target = signal(0.0);
        let v = animate(move || target.get(), Curve::SPRING);
        target.set(10.0);
        flush();
        let t0 = Instant::now();
        for frame in 1..200 {
            tick(t0 + Duration::from_millis(frame * 16));
            if !running() {
                break;
            }
        }
        assert_eq!(v.get(), 10.0);
        assert!(!running());
    }

    #[test]
    fn jumps_while_told_to() {
        let (target, held) = (signal(0.0), signal(false));
        let v = animate_by(
            move || target.get(),
            move |_| {
                if held.get() {
                    Curve::JUMP
                } else {
                    Curve::SPRING
                }
            },
        );
        target.set(10.0);
        flush();
        assert!(running(), "glides when not held");
        held.set(true);
        target.set(20.0);
        flush();
        assert_eq!(v.get(), 20.0, "at its target in the same pass");
        assert!(!running(), "the glide on its way is forgotten");
        held.set(false);
        flush();
        assert!(!running(), "letting go moves nothing");
        target.set(30.0);
        flush();
        assert!(running(), "and it glides again");
        assert_eq!(v.get(), 20.0);
    }

    #[test]
    fn go_with_their_scope() {
        let scope = Scope::new();
        scope.run(|| {
            clock();
        });
        assert!(running());
        scope.dispose();
        tick(Instant::now());
        assert!(!running());
    }
}
