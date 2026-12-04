//! Points, moves and rects, in logical pixels of a window, and lengths
//! that may be a part of what a box is in.

use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

/// A point, or a move from one to another.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const ZERO: Vec2 = Vec2 { x: 0.0, y: 0.0 };

    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn length(self) -> f32 {
        self.x.hypot(self.y)
    }
}

/// How long a side of a box is, or how far it is put from its parent's
/// edge: logical pixels, or a part of what it is in.
///
/// A plain number is pixels, so `.w(120.0)` is `.w(Length::Px(120.0))`.
/// `Length::Part(0.4)` is four tenths of the parent's width (for a width, a
/// left or a right) or height (for a height, a top or a bottom), measured
/// inside its border and padding as CSS's percentages are. A parent whose
/// size its content decides (a box laid out as big as what is in it, as a
/// popup is) has no size for that to be a part of, and the part is then as
/// though not given.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Length {
    Px(f32),
    Part(f32),
}

impl From<f32> for Length {
    fn from(px: f32) -> Length {
        Length::Px(px)
    }
}

impl From<(f32, f32)> for Vec2 {
    fn from((x, y): (f32, f32)) -> Vec2 {
        Vec2::new(x, y)
    }
}

impl Add for Vec2 {
    type Output = Vec2;
    fn add(self, o: Vec2) -> Vec2 {
        Vec2::new(self.x + o.x, self.y + o.y)
    }
}

impl Sub for Vec2 {
    type Output = Vec2;
    fn sub(self, o: Vec2) -> Vec2 {
        Vec2::new(self.x - o.x, self.y - o.y)
    }
}

impl Mul<f32> for Vec2 {
    type Output = Vec2;
    fn mul(self, k: f32) -> Vec2 {
        Vec2::new(self.x * k, self.y * k)
    }
}

impl Div<f32> for Vec2 {
    type Output = Vec2;
    fn div(self, k: f32) -> Vec2 {
        Vec2::new(self.x / k, self.y / k)
    }
}

impl Neg for Vec2 {
    type Output = Vec2;
    fn neg(self) -> Vec2 {
        Vec2::new(-self.x, -self.y)
    }
}

impl AddAssign for Vec2 {
    fn add_assign(&mut self, o: Vec2) {
        *self = *self + o;
    }
}

impl SubAssign for Vec2 {
    fn sub_assign(&mut self, o: Vec2) {
        *self = *self - o;
    }
}

/// An axis-aligned rect in logical pixels of the window.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn size(&self) -> Vec2 {
        Vec2::new(self.w, self.h)
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    pub fn intersect(&self, o: &Rect) -> Rect {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = (self.x + self.w).min(o.x + o.w);
        let y1 = (self.y + self.h).min(o.y + o.h);
        Rect {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0.0),
            h: (y1 - y0).max(0.0),
        }
    }

    /// Shrunk by top, right, bottom, left.
    pub fn inset(&self, [t, r, b, l]: [f32; 4]) -> Rect {
        Rect {
            x: self.x + l,
            y: self.y + t,
            w: (self.w - l - r).max(0.0),
            h: (self.h - t - b).max(0.0),
        }
    }
}

impl Rect {
    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    /// Whether any of it is in `o`.
    pub fn intersects(&self, o: &Rect) -> bool {
        !self.intersect(o).is_empty()
    }

    /// Bigger by `by` on every side.
    pub fn grown(&self, by: f32) -> Rect {
        Rect {
            x: self.x - by,
            y: self.y - by,
            w: self.w + 2.0 * by,
            h: self.h + 2.0 * by,
        }
    }

    /// Put `by` further to the right and down.
    pub fn moved(&self, by: Vec2) -> Rect {
        Rect {
            x: self.x + by.x,
            y: self.y + by.y,
            ..*self
        }
    }

    /// The smallest rect holding both; an empty one holds nothing.
    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        let (x0, y0) = (self.x.min(o.x), self.y.min(o.y));
        let (x1, y1) = (
            (self.x + self.w).max(o.x + o.w),
            (self.y + self.h).max(o.y + o.h),
        );
        Rect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    }

    /// Its top-left corner.
    pub fn origin(&self) -> Vec2 {
        Vec2::new(self.x, self.y)
    }

    pub fn center(&self) -> Vec2 {
        Vec2::new(self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}

/// How round each corner of a box is, in logical pixels: what
/// `.corners` takes, where `.radius` gives all four the same.
///
/// A corner is at most as round as half the box's shorter side, as with
/// one radius, so a large number still makes a pill's end; a corner's
/// rounding never takes room from the one beside it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Corners {
    pub top_left: f32,
    pub top_right: f32,
    pub bottom_right: f32,
    pub bottom_left: f32,
}

impl Corners {
    pub const fn new(top_left: f32, top_right: f32, bottom_right: f32, bottom_left: f32) -> Self {
        Self {
            top_left,
            top_right,
            bottom_right,
            bottom_left,
        }
    }

    pub const fn all(r: f32) -> Self {
        Self::new(r, r, r, r)
    }

    /// The two top corners round, the others square.
    pub const fn top(r: f32) -> Self {
        Self::new(r, r, 0.0, 0.0)
    }

    pub const fn bottom(r: f32) -> Self {
        Self::new(0.0, 0.0, r, r)
    }

    pub const fn left(r: f32) -> Self {
        Self::new(r, 0.0, 0.0, r)
    }

    pub const fn right(r: f32) -> Self {
        Self::new(0.0, r, r, 0.0)
    }

    /// Top left, top right, bottom right, bottom left, as the shader has them.
    pub(crate) fn to_array(self) -> [f32; 4] {
        [
            self.top_left,
            self.top_right,
            self.bottom_right,
            self.bottom_left,
        ]
    }

    pub(crate) fn map(self, f: impl Fn(f32) -> f32) -> Self {
        let [a, b, c, d] = self.to_array().map(f);
        Self::new(a, b, c, d)
    }

    pub(crate) fn is_round(self) -> bool {
        self.to_array().iter().any(|&r| r > 0.0)
    }

    /// The corners of the box inside a border of these widths (top, right,
    /// bottom, left): each less by the wider of the two sides beside it, as
    /// the shader's `inner_radii` has it.
    pub(crate) fn inside(self, [t, r, b, l]: [f32; 4]) -> Self {
        Self::new(
            (self.top_left - l.max(t)).max(0.0),
            (self.top_right - r.max(t)).max(0.0),
            (self.bottom_right - r.max(b)).max(0.0),
            (self.bottom_left - l.max(b)).max(0.0),
        )
    }

    /// The one of a point `p` from the box's center (y down): the corner of
    /// its quarter.
    pub(crate) fn at(self, p: Vec2) -> f32 {
        match (p.x > 0.0, p.y > 0.0) {
            (false, false) => self.top_left,
            (true, false) => self.top_right,
            (true, true) => self.bottom_right,
            (false, true) => self.bottom_left,
        }
    }
}

impl From<f32> for Corners {
    fn from(r: f32) -> Self {
        Self::all(r)
    }
}

/// How much room each side of a box keeps, for its padding (inside its
/// border) or its margin (outside it), in pixels: top, right, bottom and
/// left, the order CSS and `Corners` go round in. A margin may be less than
/// nothing, which pulls the box (or what comes after it) that way.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Edges {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Edges {
    pub const fn new(top: f32, right: f32, bottom: f32, left: f32) -> Self {
        Self {
            top,
            right,
            bottom,
            left,
        }
    }

    pub const fn all(v: f32) -> Self {
        Self::new(v, v, v, v)
    }

    /// `x` on the left and right, `y` at the top and bottom.
    pub const fn xy(x: f32, y: f32) -> Self {
        Self::new(y, x, y, x)
    }

    /// Only the left and right, the others nothing.
    pub const fn x(v: f32) -> Self {
        Self::xy(v, 0.0)
    }

    /// Only the top and bottom.
    pub const fn y(v: f32) -> Self {
        Self::xy(0.0, v)
    }
}

impl From<f32> for Edges {
    fn from(v: f32) -> Self {
        Self::all(v)
    }
}

/// Two numbers are as CSS takes two: the top and bottom first, then the
/// left and right, so `(4.0, 8.0)` is `Edges::xy(8.0, 4.0)`.
impl From<(f32, f32)> for Edges {
    fn from((y, x): (f32, f32)) -> Self {
        Self::xy(x, y)
    }
}

/// Four numbers are top, right, bottom and left, as `Edges::new` takes them.
impl From<(f32, f32, f32, f32)> for Edges {
    fn from((top, right, bottom, left): (f32, f32, f32, f32)) -> Self {
        Self::new(top, right, bottom, left)
    }
}

#[cfg(test)]
mod tests {
    use super::Edges;

    #[test]
    fn edges_from_tuples_go_as_css_does() {
        assert_eq!(Edges::from((4.0, 8.0)), Edges::new(4.0, 8.0, 4.0, 8.0));
        assert_eq!(
            Edges::from((1.0, 2.0, 3.0, 4.0)),
            Edges::new(1.0, 2.0, 3.0, 4.0)
        );
    }
}
