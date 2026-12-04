//! How every component looks: flat and plain. Nothing has a gradient or a
//! shadow of its own (but a menu, which floats over what is under it);
//! what can be pressed is a faint fill with a thin border round it, which
//! the pointer over it darkens a little and pressing darkens more, and what
//! is on or chosen is filled in the accent.
//!
//! All of it is worked out from the theme's colors, so that a theme of any
//! colors looks the same way.

use oriel_ui::{Color, Interaction, Shadow, Theme};

/// How wide every border is.
pub(crate) const BORDER: f32 = 1.0;

/// The border of what can be pressed or typed into: stronger than the
/// theme's `outline`, which is for lines between things, so that a button
/// shows where it ends on any background; stronger again while the
/// pointer is over it.
pub(crate) fn edge(t: &Theme, over: bool) -> Color {
    t.text.alpha(if over { 0.32 } else { 0.2 })
}

/// What something that can be pressed is filled with: the theme's faint
/// fill, darker while the pointer is over it and darker again pressed.
pub(crate) fn fill(t: &Theme, i: Interaction) -> Color {
    if i.pressed() {
        t.pressed()
    } else if i.hovered() {
        t.hover()
    } else {
        t.fill()
    }
}

/// `c` while the pointer is over it or it is pressed: a little of the
/// text's color mixed in, more when pressed.
pub(crate) fn lit(c: Color, t: &Theme, i: Interaction) -> Color {
    if i.pressed() {
        c.mix(t.text, 0.2)
    } else if i.hovered() {
        c.mix(t.text, 0.1)
    } else {
        c
    }
}

/// The focus ring alone, while the focus in `i` shows.
pub(crate) fn ring_of(i: Interaction, t: &Theme) -> Shadow {
    let c = if i.focus_visible() {
        t.accent.alpha(0.6)
    } else {
        Color::TRANSPARENT
    };
    Shadow::new(0.0, 0.0, 0.0, c).spread(2.0)
}
