//! Short names for padding and margin, for a program that would rather
//! write `.px(12.0).py(6.0)` than `.padding(Edges::xy(12.0, 6.0))`. They
//! are not methods of `El` itself, so that only a program that brings
//! `Spacing` in (`use oriel_ui::spacing::Spacing;`) has them.
//!
//! Each sets only the sides its name says, whenever what it follows
//! changes, so `.p(8.0).pl(16.0)` is 8 everywhere but the left.

use taffy::Style;

use super::{El, IntoValue, kind::Boxed, lp, lpa};

/// The side or sides one of the shorthands sets.
#[derive(Clone, Copy)]
enum Sides {
    All,
    X,
    Y,
    Top,
    Right,
    Bottom,
    Left,
}

impl Sides {
    /// Whether it has the top, right, bottom and left.
    fn has(self) -> [bool; 4] {
        match self {
            Sides::All => [true; 4],
            Sides::X => [false, true, false, true],
            Sides::Y => [true, false, true, false],
            Sides::Top => [true, false, false, false],
            Sides::Right => [false, true, false, false],
            Sides::Bottom => [false, false, true, false],
            Sides::Left => [false, false, false, true],
        }
    }
}

fn set<T: Copy>(rect: &mut taffy::Rect<T>, sides: Sides, v: T) {
    let [t, r, b, l] = sides.has();
    for (on, side) in [
        (t, &mut rect.top),
        (r, &mut rect.right),
        (b, &mut rect.bottom),
        (l, &mut rect.left),
    ] {
        if on {
            *side = v;
        }
    }
}

fn pad(s: &mut Style, sides: Sides, v: f32) {
    set(&mut s.padding, sides, lp(v));
}

fn mar(s: &mut Style, sides: Sides, v: f32) {
    set(&mut s.margin, sides, lpa(v));
}

macro_rules! shorthands {
    ($($(#[$doc:meta])* $name:ident: $f:ident $sides:ident;)*) => {
        /// Padding and margin by side, in pixels, as Tailwind names them: `p`
        /// all four, `px` left and right, `py` top and bottom, `pt`, `pr`,
        /// `pb` and `pl` one each, and the same with `m` for the margin.
        pub trait Spacing: Sized {
            $($(#[$doc])* fn $name(self, v: impl IntoValue<f32>) -> Self;)*
        }

        impl<K: Boxed> Spacing for El<K> {
            $(fn $name(self, v: impl IntoValue<f32>) -> Self {
                self.style_value(v, |s, v| $f(s, Sides::$sides, v))
            })*
        }
    };
}

shorthands! {
    p: pad All;
    px: pad X;
    py: pad Y;
    pt: pad Top;
    pr: pad Right;
    pb: pad Bottom;
    pl: pad Left;
    m: mar All;
    mx: mar X;
    my: mar Y;
    mt: mar Top;
    mr: mar Right;
    mb: mar Bottom;
    ml: mar Left;
}
