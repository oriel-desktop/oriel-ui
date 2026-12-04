//! A slider: a number between two others, set by pressing or dragging along
//! a track, by the wheel or the touchpad over it, or with the arrows, Page
//! Up and Down, Home and End.

use std::cell::Cell;
use std::rc::Rc;

use oriel_ui::{
    Click, Color, Curve, Drag, El, Interaction, IntoValue, Keysym, Phase, Signal, Track, Tracks,
    Vec2, View, Wheel, animate_by, from_theme, grid, kind, row, signal,
};

use crate::{Handlers, Prop, dimmed, ring};

/// How wide the thumb is: a round dot.
const THUMB: f32 = 16.0;

/// How far fingers move on the touchpad for one step. A mouse's wheel goes
/// a step a notch, however far the library scrolls a notch.
const TOUCHPAD_STEP: f32 = 15.0;

/// How the thumb goes to where the value puts it: a spring as damped as it
/// can be without overshooting, quick enough to stay close behind a drag
/// and keep its speed when the value changes on the way.
const GLIDE: Curve = Curve::Spring {
    stiffness: 800.0,
    damping: 57.0,
};

/// A slider, made by `slider`.
pub struct Slider {
    value: Prop<f32>,
    range: (f32, f32),
    step: Option<f32>,
    disabled: Prop<bool>,
    on_change: Handlers<f32>,
}

/// A slider showing `value`, from 0 to 1 unless given a `range`.
pub fn slider(value: impl IntoValue<f32>) -> Slider {
    Slider {
        value: Prop::new(value),
        range: (0.0, 1.0),
        step: None,
        disabled: Prop::new(false),
        on_change: Handlers::default(),
    }
}

impl Slider {
    pub fn range(mut self, min: f32, max: f32) -> Self {
        self.range = (min, max.max(min));
        self
    }

    /// What it goes up and down in: what it is set to is a whole number of
    /// these from the range's start, and the arrows go by one. Without it,
    /// it goes anywhere, and the arrows go by a twentieth of the range.
    pub fn step(mut self, s: f32) -> Self {
        self.step = (s > 0.0).then_some(s);
        self
    }

    pub fn disabled(mut self, d: impl IntoValue<bool>) -> Self {
        self.disabled = Prop::new(d);
        self
    }

    /// Called with what it is set to, as it moves.
    pub fn on_change(mut self, f: impl Fn(f32) + 'static) -> Self {
        self.on_change.push(f);
        self
    }

    pub fn bind(mut self, s: Signal<f32>) -> Self {
        self.value = Prop::new(s);
        self.on_change(move |v| s.set(v))
    }
}

impl View for Slider {
    type Kind = kind::Div;

    fn el(self) -> El<kind::Div> {
        let Slider {
            value,
            range: (min, max),
            step,
            disabled,
            on_change,
        } = self;
        let span = (max - min).max(f32::EPSILON);
        let snap = move |v: f32| {
            let v = v.clamp(min, max);
            match step {
                Some(s) => (min + ((v - min) / s).round() * s).min(max),
                None => v,
            }
        };
        let set = {
            let value = value.clone();
            move |v: f32| {
                let v = snap(v);
                if v != value.get() {
                    on_change.call(v);
                }
            }
        };
        // Where along the track a point is: the thumb's center goes from
        // half its width in to half its width from the end.
        let at = move |x: f32, w: f32| min + span * ((x - THUMB / 2.0) / (w - THUMB).max(1.0));
        // Where the thumb shows, as a part of the way along: it glides to
        // where the value puts it rather than jumping there, whether the
        // value was set by a press, a key or from outside, but while it is
        // dragged it is under the pointer, so that it does not lag behind.
        let dragging = signal(false);
        let frac = {
            let value = value.clone();
            animate_by(
                move || ((value.get() - min) / span).clamp(0.0, 1.0),
                move |_| if dragging.get() { Curve::JUMP } else { GLIDE },
            )
        };
        // How far from the thumb's center a point is, when it is on the
        // thumb (where it shows, even on its way): the thumb is then held
        // where it was pressed rather than jumping to put its center under
        // the pointer.
        let off_thumb = move |x: f32, w: f32| {
            let d = x - (THUMB / 2.0 + frac.get() * (w - THUMB).max(0.0));
            (d.abs() <= THUMB / 2.0).then_some(d)
        };
        let grip = Rc::new(Cell::new(0.0f32));
        // The grid takes the pointer and the keys; the thumb shows its states.
        let i = Interaction::new();
        let ring = ring(i);
        let by = step.unwrap_or(span / 20.0);
        let keys = {
            let (set, value) = (set.clone(), value.clone());
            move |k: &oriel_ui::Key| {
                let v = value.get();
                let to = match k.sym {
                    s if s == Keysym::Right || s == Keysym::Up => v + by,
                    s if s == Keysym::Left || s == Keysym::Down => v - by,
                    s if s == Keysym::Page_Up => v + by * 10.0,
                    s if s == Keysym::Page_Down => v - by * 10.0,
                    s if s == Keysym::Home => min,
                    s if s == Keysym::End => max,
                    _ => return false,
                };
                set(to);
                true
            }
        };
        // The wheel goes by what the arrows go by, a step a notch, and the
        // touchpad a step every `TOUCHPAD_STEP` pixels: up or to the right
        // is more. What is less than a step is kept for the next move, so
        // that the touchpad's small moves (and a fine wheel's parts of a
        // notch) add up. Over the slider the wheel is its own, so the box
        // it is in does not scroll.
        let rest = Rc::new(Cell::new(0.0f32));
        let wheel = {
            let (set, value) = (set.clone(), value.clone());
            move |w: &Wheel| {
                let by_now = if w.notches != Vec2::ZERO {
                    w.notches.x - w.notches.y
                } else {
                    (w.delta.x - w.delta.y) / TOUCHPAD_STEP
                };
                // Turned back the other way, what was kept is dropped.
                let kept = if rest.get() * by_now < 0.0 {
                    0.0
                } else {
                    rest.get()
                };
                let turned = kept + by_now;
                let steps = turned.trunc();
                rest.set(turned - steps);
                if steps != 0.0 {
                    set(value.get() + steps * by);
                }
                true
            }
        };
        let (click, drag) = (set.clone(), set);
        let on_click = move |c: &Click| {
            // A click on the thumb leaves it where it is.
            if off_thumb(c.local.x, c.bounds.w).is_none() {
                click(at(c.local.x, c.bounds.w))
            }
        };
        let on_drag = move |d: &Drag| {
            if d.phase == Phase::Start {
                let pressed = d.start.x - d.bounds.x;
                grip.set(off_thumb(pressed, d.bounds.w).unwrap_or(0.0));
            }
            dragging.set(matches!(d.phase, Phase::Start | Phase::Update));
            // One taken away leaves the value as it is now.
            if d.phase != Phase::Cancel {
                drag(at(d.local.x - grip.get(), d.bounds.w))
            }
        };
        // The track is a thin line, the part below the value in the accent.
        let bar =
            |c: fn(&oriel_ui::Theme) -> Color| row().h(4.0).radius(2.0).background(from_theme(c));
        // The track is three columns, as wide as what is below the value,
        // the thumb, and what is above: no width need be known to draw it.
        grid()
            .h(24.0)
            .min_w(80.0)
            .items_center()
            .columns(move || {
                let f = frac.get();
                Tracks::from([Track::fr(f), Track::px(THUMB), Track::fr(1.0 - f)])
            })
            .interaction(i)
            .disabled(disabled.follow())
            .opacity(dimmed(&disabled))
            .on_click(on_click)
            .on_drag_x(on_drag)
            .on_key(keys)
            .on_wheel(wheel)
            .child(bar(|t| t.accent).in_col(0u16))
            .child(
                row()
                    .in_col(1u16)
                    .size(THUMB, THUMB)
                    .radius(THUMB / 2.0)
                    .background(Color::WHITE)
                    // Its border thicker while the pointer is over it or it
                    // is held, and the ring around it while the focus shows.
                    .border(
                        move || if i.hovered() || i.pressed() { 3.0 } else { 2.0 },
                        from_theme(|t| t.accent),
                    )
                    .shadow(ring),
            )
            .child(bar(|t| t.outline()).in_col(2u16))
    }
}

#[cfg(test)]
mod tests {
    use oriel_ui::{Button, Mods, Session, Shot, dynamic, signal};

    use super::*;

    #[test]
    fn the_wheel_moves_it_a_step_a_notch() {
        let value = signal(0.5f32);
        let mut s = Session::new(Shot::new(200.0, 40.0), move || {
            slider(value).step(0.1).bind(value).el()
        })
        .unwrap();
        s.pointer_move(100.0, 20.0);
        s.wheel(0.0, -1.0);
        assert!((value.get() - 0.6).abs() < 1e-4, "up is more");
        s.wheel(0.0, 2.0);
        assert!((value.get() - 0.4).abs() < 1e-4, "down is less");
        // A fine wheel's parts of a notch add up to a step.
        s.wheel(0.0, -0.5);
        assert!((value.get() - 0.4).abs() < 1e-4);
        s.wheel(0.0, -0.5);
        assert!((value.get() - 0.5).abs() < 1e-4);
    }

    #[test]
    fn the_touchpad_moves_it_a_step_a_little_way() {
        let value = signal(0.5f32);
        let mut s = Session::new(Shot::new(200.0, 40.0), move || {
            slider(value).step(0.1).bind(value).el()
        })
        .unwrap();
        s.pointer_move(100.0, 20.0);
        s.scroll(0.0, -TOUCHPAD_STEP);
        assert!((value.get() - 0.6).abs() < 1e-4, "up is more");
        // Its small moves add up to a step.
        s.scroll(0.0, TOUCHPAD_STEP / 2.0);
        assert!((value.get() - 0.6).abs() < 1e-4);
        s.scroll(0.0, TOUCHPAD_STEP / 2.0);
        assert!((value.get() - 0.5).abs() < 1e-4);
    }

    #[test]
    fn one_disabled_as_it_is_dragged_leaves_the_value_alone() {
        let (value, off) = (signal(0.5f32), signal(false));
        let mut s = Session::new(Shot::new(200.0, 40.0), move || {
            slider(value).bind(value).disabled(off).el()
        })
        .unwrap();
        s.pointer_move(100.0, 20.0);
        s.press(Button::Left);
        s.pointer_move(150.0, 20.0);
        assert!(value.get() > 0.6);
        off.set(true);
        value.set(0.1);
        s.advance(std::time::Duration::from_millis(16));
        s.pointer_move(180.0, 20.0);
        s.release(Button::Left);
        assert_eq!(value.get(), 0.1);
    }

    #[test]
    fn the_focus_coming_to_it_does_not_make_it_again() {
        let (made, on) = (Rc::new(Cell::new(0)), signal(false));
        let count = made.clone();
        let mut s = Session::new(Shot::new(200.0, 60.0), move || {
            row().on_focus(move |f| on.set(f)).child(dynamic(move || {
                count.set(count.get() + 1);
                slider(0.5).el()
            }))
        })
        .unwrap();
        s.key(Keysym::Tab, Mods::default());
        s.advance(std::time::Duration::from_millis(50));
        assert!(on.get());
        assert_eq!(made.get(), 1);
    }
}
