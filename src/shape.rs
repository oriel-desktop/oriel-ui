//! An element's outline made other than its rounded box: parts added to it
//! (a bubble's tail, a tab) or cut out of it (a notch, a ticket's holes).
//!
//! The outline is a signed distance: that of the box, joined with each
//! part's in the order they were given. The fragment shader works it out
//! for every pixel (`shaders/ui.frag`) and background, border and shadow
//! are all read off that one distance, so the outline has no seams; the
//! same is worked out here for the pointer. Layout knows nothing of it:
//! what is added is drawn outside the box, as a shadow is.
//!
//! A program says the parts in a closure (`El::shape`) given the box, which
//! is run again when the box is another size or a signal it read changes,
//! so a shape is animated by reading a signal that moves.

use crate::geom::{Corners, Rect, Vec2};
use crate::reactive::Signal;

/// An angle, turning clockwise as y points down.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Angle(f32);

impl Angle {
    pub fn deg(degrees: f32) -> Self {
        Self(degrees.to_radians())
    }

    pub fn rad(radians: f32) -> Self {
        Self(radians)
    }

    pub(crate) fn radians(self) -> f32 {
        self.0
    }
}

/// A circle, by its center and radius.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Circle {
    center: Vec2,
    radius: f32,
}

impl Circle {
    pub fn new(center: impl Into<Vec2>, radius: f32) -> Self {
        Self {
            center: center.into(),
            radius,
        }
    }
}

/// A rect by its top-left corner and size, whose corners may be rounded
/// and which may be turned about its center.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoundRect {
    center: Vec2,
    half: Vec2,
    round: f32,
    angle: f32,
}

impl RoundRect {
    pub fn new(origin: impl Into<Vec2>, size: impl Into<Vec2>) -> Self {
        let half = size.into() / 2.0;
        Self {
            center: origin.into() + half,
            half,
            round: 0.0,
            angle: 0.0,
        }
    }

    /// How round its corners are; as round as it can be when more (a pill).
    pub fn round(mut self, radius: f32) -> Self {
        self.round = radius;
        self
    }

    /// Turned about its center.
    pub fn rotate(mut self, by: Angle) -> Self {
        self.angle = by.0;
        self
    }
}

/// A triangle by its corners, which may be rounded: the rounded one stays
/// inside the corners given.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Triangle {
    points: [Vec2; 3],
    round: f32,
}

impl Triangle {
    pub fn new(a: impl Into<Vec2>, b: impl Into<Vec2>, c: impl Into<Vec2>) -> Self {
        Self {
            points: [a.into(), b.into(), c.into()],
            round: 0.0,
        }
    }

    pub fn round(mut self, radius: f32) -> Self {
        self.round = radius;
        self
    }
}

/// What a part is, as its distance is worked out. A circle is a box that
/// is all corner.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Form {
    /// Nothing: a part with no size, which is left out.
    Empty,
    Box {
        center: Vec2,
        half: Vec2,
        round: f32,
        /// The cosine and sine of the angle it is turned by.
        turn: (f32, f32),
    },
    /// The triangle its rounding grows out of, which is inside the one given.
    Triangle { points: [Vec2; 3], round: f32 },
}

/// One part of a shape: added to the outline or cut out of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Part {
    form: Form,
    cut: bool,
    smooth: f32,
}

impl Part {
    /// Joins it with what was there before it smoothly, the corners where
    /// they meet filled in (or worn away, where it is cut) over about this
    /// far. 0, a sharp corner, unless said.
    pub fn smooth(&mut self, by: f32) -> &mut Self {
        self.smooth = by.max(0.0);
        self
    }
}

impl From<Circle> for Part {
    fn from(c: Circle) -> Part {
        let r = c.radius;
        RoundRect {
            center: c.center,
            half: Vec2::new(r, r),
            round: r,
            angle: 0.0,
        }
        .into()
    }
}

impl From<RoundRect> for Part {
    fn from(r: RoundRect) -> Part {
        // A size or a rounding below nothing, which a spring that goes past
        // its end may give, is none.
        let form = if r.half.x > 0.0 && r.half.y > 0.0 {
            Form::Box {
                center: r.center,
                half: r.half,
                round: r.round.clamp(0.0, r.half.x.min(r.half.y)),
                turn: (r.angle.cos(), r.angle.sin()),
            }
        } else {
            Form::Empty
        };
        Part::of(form)
    }
}

impl From<Rect> for Part {
    fn from(r: Rect) -> Part {
        RoundRect::new((r.x, r.y), (r.w, r.h)).into()
    }
}

impl From<Triangle> for Part {
    fn from(t: Triangle) -> Part {
        let [a, b, c] = t.points;
        let (ab, bc, ca) = ((b - a).length(), (c - b).length(), (a - c).length());
        let around = ab + bc + ca;
        let area2 = cross(b - a, c - a).abs();
        // The radius of the circle inside it: no rounding is more than that.
        let inner = if around > 0.0 { area2 / around } else { 0.0 };
        if inner <= 1e-3 {
            return Part::of(Form::Empty);
        }
        let round = t.round.clamp(0.0, inner);
        // Moving every side in by `round` leaves a triangle of the same
        // shape, smaller about the center of that circle.
        let center = (a * bc + b * ca + c * ab) / around;
        let k = 1.0 - round / inner;
        Part::of(Form::Triangle {
            points: t.points.map(|p| center + (p - center) * k),
            round,
        })
    }
}

fn cross(a: Vec2, b: Vec2) -> f32 {
    a.x * b.y - a.y * b.x
}

fn dot(a: Vec2, b: Vec2) -> f32 {
    a.x * b.x + a.y * b.y
}

/// The signed distance to a box with rounded corners about the origin.
fn sd_box(p: Vec2, half: Vec2, round: f32) -> f32 {
    let q = Vec2::new(p.x.abs() - half.x + round, p.y.abs() - half.y + round);
    q.x.max(q.y).min(0.0) + Vec2::new(q.x.max(0.0), q.y.max(0.0)).length() - round
}

/// The signed distance to a triangle.
fn sd_triangle(p: Vec2, [a, b, c]: [Vec2; 3]) -> f32 {
    let s = cross(b - a, a - c).signum();
    let side = |from: Vec2, to: Vec2| {
        let (e, v) = (to - from, p - from);
        let near = v - e * (dot(v, e) / dot(e, e)).clamp(0.0, 1.0);
        (dot(near, near), s * cross(v, e))
    };
    let (d, inside) = [side(a, b), side(b, c), side(c, a)]
        .into_iter()
        .fold((f32::MAX, f32::MAX), |m, x| (m.0.min(x.0), m.1.min(x.1)));
    -d.sqrt() * inside.signum()
}

/// The lesser of two distances, rounded off where they are within `k` of
/// each other.
fn smooth_min(a: f32, b: f32, k: f32) -> f32 {
    if k <= 0.0 {
        return a.min(b);
    }
    let h = (k - (a - b).abs()).max(0.0) / k;
    a.min(b) - h * h * k * 0.25
}

impl Part {
    fn of(form: Form) -> Part {
        Part {
            form,
            cut: false,
            smooth: 0.0,
        }
    }

    fn distance(&self, p: Vec2) -> f32 {
        match self.form {
            Form::Empty => f32::MAX,
            Form::Box {
                center,
                half,
                round,
                turn: (c, s),
            } => {
                let v = p - center;
                sd_box(Vec2::new(c * v.x + s * v.y, c * v.y - s * v.x), half, round)
            }
            Form::Triangle { points, round } => sd_triangle(p, points) - round,
        }
    }

    /// What it may add to the outline, smoothing included.
    fn bounds(&self) -> Rect {
        let (lo, hi) = match self.form {
            Form::Empty => return Rect::default(),
            Form::Box {
                center,
                half,
                turn: (c, s),
                ..
            } => {
                let e = Vec2::new(
                    c.abs() * half.x + s.abs() * half.y,
                    s.abs() * half.x + c.abs() * half.y,
                );
                (center - e, center + e)
            }
            Form::Triangle { points, round } => {
                let lo = points
                    .iter()
                    .fold(points[0], |m, p| Vec2::new(m.x.min(p.x), m.y.min(p.y)));
                let hi = points
                    .iter()
                    .fold(points[0], |m, p| Vec2::new(m.x.max(p.x), m.y.max(p.y)));
                let r = Vec2::new(round, round);
                (lo - r, hi + r)
            }
        };
        Rect {
            x: lo.x,
            y: lo.y,
            w: hi.x - lo.x,
            h: hi.y - lo.y,
        }
        .grown(self.smooth * 0.25)
    }

    /// As the shader reads it (`Piece` in `shaders/ui.frag`): in physical
    /// pixels from the center of the box, which is `center` here.
    fn encode(&self, center: Vec2, scale: f32) -> [[f32; 4]; 3] {
        let at = |p: Vec2| (p - center) * scale;
        let cut = if self.cut { 1.0 } else { 0.0 };
        match self.form {
            Form::Empty => [[0.0; 4]; 3],
            Form::Box {
                center: c,
                half,
                round,
                turn,
            } => {
                let c = at(c);
                [
                    [0.0, cut, self.smooth * scale, round * scale],
                    [c.x, c.y, half.x * scale, half.y * scale],
                    [turn.0, turn.1, 0.0, 0.0],
                ]
            }
            Form::Triangle { points, round } => {
                let [a, b, c] = points.map(at);
                [
                    [1.0, cut, self.smooth * scale, round * scale],
                    [a.x, a.y, b.x, b.y],
                    [c.x, c.y, 0.0, 0.0],
                ]
            }
        }
    }
}

/// What a `shape` closure says an element's parts with, in the order they
/// are joined to its box: one cut after one added takes of that one too.
/// Places are in logical pixels from the box's top-left corner.
#[derive(Default)]
pub struct Shape {
    parts: Vec<Part>,
}

impl Shape {
    /// Adds a part to the outline.
    pub fn add(&mut self, part: impl Into<Part>) -> &mut Part {
        self.push(part.into(), false)
    }

    /// Cuts a part out of the outline.
    pub fn cut(&mut self, part: impl Into<Part>) -> &mut Part {
        self.push(part.into(), true)
    }

    fn push(&mut self, mut part: Part, cut: bool) -> &mut Part {
        part.cut = cut;
        self.parts.push(part);
        self.parts.last_mut().expect("just pushed")
    }

    pub(crate) fn finish(mut self) -> Vec<Part> {
        self.parts.retain(|p| p.form != Form::Empty);
        self.parts
    }
}

/// The size of a shaped element's box, once layout has given it one.
pub(crate) type BoxSize = Signal<Option<(f32, f32)>>;

/// An element's shape as the tree keeps it.
pub(crate) struct Outline {
    /// The size of the box, which the closure follows: set when layout
    /// gives it another.
    pub size: BoxSize,
    /// The size the closure was last told.
    pub told: Option<(f32, f32)>,
    /// What the closure last said.
    pub parts: Vec<Part>,
    /// What the parts added may draw in, from the box's corner; empty when
    /// nothing is added.
    pub bounds: Rect,
}

impl Outline {
    pub fn new(size: BoxSize) -> Self {
        Self {
            size,
            told: None,
            parts: Vec::new(),
            bounds: Rect::default(),
        }
    }

    pub fn set(&mut self, parts: Vec<Part>) {
        self.bounds = parts
            .iter()
            .filter(|p| !p.cut)
            .fold(Rect::default(), |b, p| b.union(&p.bounds()));
        self.parts = parts;
    }

    /// Whether `p`, from the corner of a box of `size` with corners as
    /// round as `corners`, is inside the outline.
    pub fn contains(&self, p: Vec2, size: Vec2, corners: Corners) -> bool {
        let half = size / 2.0;
        // The corner of the quarter `p` is in, as the shader takes it.
        let radius = corners.at(p - half).clamp(0.0, half.x.min(half.y));
        let d = self
            .parts
            .iter()
            .fold(sd_box(p - half, half, radius), |d, part| {
                let with = part.distance(p);
                if part.cut {
                    -smooth_min(-d, with, part.smooth)
                } else {
                    smooth_min(d, with, part.smooth)
                }
            });
        d <= 0.0
    }

    /// Its parts as the shader reads them, three to a part, for a box of `size`.
    pub fn encode(&self, size: Vec2, scale: f32, out: &mut Vec<[f32; 4]>) {
        for p in &self.parts {
            out.extend(p.encode(size / 2.0, scale));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outline(f: impl FnOnce(&mut Shape)) -> Outline {
        let mut s = Shape::default();
        f(&mut s);
        let mut o = Outline::new(crate::signal(None));
        o.set(s.finish());
        o
    }

    const SIZE: Vec2 = Vec2::new(100.0, 40.0);

    #[test]
    fn parts_are_added_and_cut_in_order() {
        let o = outline(|s| {
            s.add(Circle::new((50.0, 40.0), 10.0));
            s.cut(Circle::new((100.0, 20.0), 8.0));
        });
        let has = |x, y| o.contains(Vec2::new(x, y), SIZE, Corners::default());
        assert!(has(50.0, 20.0), "the box itself");
        assert!(has(50.0, 48.0), "what was added below it");
        assert!(!has(50.0, 51.0));
        assert!(!has(95.0, 20.0), "what was cut out of its side");
        assert!(has(90.0, 20.0));
        assert_eq!(
            o.bounds,
            Rect {
                x: 40.0,
                y: 30.0,
                w: 20.0,
                h: 20.0
            },
            "only what is added draws outside"
        );

        // Cut first, then added over the cut: the later one wins.
        let o = outline(|s| {
            s.cut(Circle::new((50.0, 20.0), 10.0));
            s.add(Circle::new((50.0, 20.0), 5.0));
        });
        assert!(o.contains(Vec2::new(50.0, 20.0), SIZE, Corners::default()));
        assert!(!o.contains(Vec2::new(50.0, 28.0), SIZE, Corners::default()));
    }

    #[test]
    fn a_rect_turns_about_its_center() {
        // A bar lying along the top edge, stood on end.
        let o = outline(|s| {
            s.add(RoundRect::new((30.0, -5.0), (40.0, 10.0)).rotate(Angle::deg(90.0)));
        });
        let has = |x, y| o.contains(Vec2::new(x, y), SIZE, Corners::default());
        assert!(has(50.0, -15.0), "its end is above the box now");
        assert!(!has(35.0, -3.0), "and it no longer lies along the edge");
        assert!((o.bounds.x - 45.0).abs() < 1e-3 && (o.bounds.h - 40.0).abs() < 1e-3);
    }

    #[test]
    fn a_rounded_triangle_stays_inside_its_corners() {
        let tail = |round| {
            outline(|s| {
                s.add(Triangle::new((20.0, 40.0), (40.0, 40.0), (30.0, 60.0)).round(round));
            })
        };
        let (sharp, round) = (tail(0.0), tail(3.0));
        let tip = Vec2::new(30.0, 59.0);
        assert!(sharp.contains(tip, SIZE, Corners::default()));
        assert!(
            !round.contains(tip, SIZE, Corners::default()),
            "the tip is rounded off"
        );
        assert!(round.contains(Vec2::new(30.0, 50.0), SIZE, Corners::default()));
        assert!(round.bounds.y + round.bounds.h <= 60.0 + 1e-3);
    }

    #[test]
    fn smoothing_fills_in_where_parts_meet() {
        let tab = |k| {
            outline(|s| {
                s.add(RoundRect::new((40.0, -10.0), (20.0, 12.0))).smooth(k);
            })
        };
        // Just outside the corner the tab makes with the top edge.
        let corner = Vec2::new(38.5, -1.5);
        assert!(!tab(0.0).contains(corner, SIZE, Corners::default()));
        assert!(tab(12.0).contains(corner, SIZE, Corners::default()));
    }

    #[test]
    fn each_corner_is_its_own() {
        // A small part far away, so that the box itself is tested.
        let o = outline(|s| {
            s.add(Circle::new((50.0, 100.0), 1.0));
        });
        let corners = Corners::top(20.0);
        let has = |x, y| o.contains(Vec2::new(x, y), SIZE, corners);
        assert!(!has(2.0, 2.0), "the top left is round");
        assert!(!has(98.0, 2.0), "and the top right");
        assert!(has(1.0, 39.0), "the bottom left is square");
        assert!(has(99.0, 39.0), "and the bottom right");
        // No corner is rounder than half the shorter side.
        let o2 = |x, y| o.contains(Vec2::new(x, y), SIZE, Corners::left(100.0));
        assert!(o2(20.0, 20.0) && !o2(5.0, 5.0) && o2(99.0, 1.0));
    }

    #[test]
    fn what_has_no_size_is_left_out() {
        let o = outline(|s| {
            s.cut(Circle::new((0.0, 0.0), -2.0));
            s.add(RoundRect::new((0.0, 0.0), (0.0, 5.0)));
            s.add(Triangle::new((0.0, 0.0), (5.0, 5.0), (10.0, 10.0)));
        });
        assert!(o.parts.is_empty());
    }
}
