//! Painting a placed tree into instances, in painter's order.

use std::ops::Range;

use super::{bar, caret};
use crate::canvas::{CanvasClip, CanvasOp, CanvasShape};
use crate::edit::Laid;
use crate::geom::{Corners, Vec2};
use crate::gpu::{self, Instance};
use crate::image::Images;
use crate::style::{
    Color, Fill, Gradient, GradientForm, Lines, Look, TextAlign, TextShadow, TextShadows,
};
use crate::text::{AtlasFull, Buffer, GlyphSlot, PlacedGlyph, PlacedText, Stroke, TextSystem};
use crate::tree::{InputNode, Kind, Node, NodeId, Rect, Showing, Tint, Tree};

/// How thick the ring round what has the focus is.
const RING: f32 = 2.0;

pub(super) struct States {
    /// The node under the pointer and those above it.
    pub hovered: Vec<NodeId>,
    pub pressed: Option<NodeId>,
    pub focused: Option<NodeId>,
    pub focus_visible: bool,
    /// What the ring round the focused node is drawn in.
    pub ring: Option<Color>,
    pub window_focused: bool,
    /// The box whose bar the mouse is over or drags, which is wide.
    pub bar_wide: Option<NodeId>,
    /// Where a drag over an input would put its text, if let go of now.
    pub drop_cursor: Option<(NodeId, usize)>,
}

/// Where a box is painted: its rect, its outline (the rect and what its
/// shape adds), its corners, its shape's parts (where they begin in
/// `Painter::parts` and how many they are), its border's widths, and what
/// clips it.
struct BoxPaint {
    rect: Rect,
    outline: Rect,
    radius: Corners,
    parts: [f32; 2],
    border: [f32; 4],
    clip: Rect,
    round: Option<(Rect, Corners)>,
}

/// How one run of a text's glyphs is drawn: in its color, with the
/// opacity already in its alpha, over its shadows, and with the lines it
/// has.
#[derive(Clone)]
struct RunInk {
    color: Color,
    shadows: TextShadows,
    opacity: f32,
    lines: Lines,
}

impl RunInk {
    fn new(color: Color, shadows: TextShadows, lines: Lines, opacity: f32) -> Self {
        Self {
            color: color.alpha(opacity),
            shadows,
            opacity,
            lines,
        }
    }

    /// Its `k`th shadow, with the opacity in its color, if it shows.
    fn shadow(&self, k: usize) -> Option<TextShadow> {
        let s = *self.shadows.as_slice().get(k)?;
        (s.color.a > 0.0).then(|| TextShadow {
            color: s.color.alpha(self.opacity),
            ..s
        })
    }
}

pub(super) struct Painter {
    pub out: Vec<Instance>,
    /// The parts of shapes, three to a part, which instances name by where
    /// they begin and how many they are, and gradients, which a rect names
    /// by one `vec4` saying where its background's and its border's begin.
    pub parts: Vec<[f32; 4]>,
    glyphs: PlacedText,
    scale: f32,
    /// How high the surface is, in logical pixels.
    height: f32,
}

impl Painter {
    pub fn new(scale: f32, height: f32) -> Self {
        Self {
            out: Vec::new(),
            parts: Vec::new(),
            glyphs: PlacedText::default(),
            scale,
            height,
        }
    }

    /// A rect on physical pixel edges.
    fn snap(&self, r: Rect) -> [f32; 4] {
        let s = self.scale;
        let (x0, y0) = ((r.x * s).round(), (r.y * s).round());
        let (x1, y1) = (((r.x + r.w) * s).round(), ((r.y + r.h) * s).round());
        [x0, y0, x1 - x0, y1 - y0]
    }

    fn push(&mut self, mut inst: Instance, clip: Rect, round: Option<(Rect, Corners)>) {
        inst.clip = self.snap(clip);
        if let Some((r, radius)) = round {
            inst.round_clip = self.snap(r);
            inst.round_clip_radii = radius.map(|r| r * self.scale).to_array();
        }
        self.out.push(inst);
    }

    /// A box's look: its shadows outside, under its background and border,
    /// and those inside over them.
    fn boxed(&mut self, b: &BoxPaint, look: &Look, opacity: f32) {
        let s = self.scale;
        let (outline, radius, parts) = (b.outline, b.radius, b.parts);
        // How far each way what is added goes out of the box.
        let added = Rect {
            x: outline.x - b.rect.x,
            y: outline.y - b.rect.y,
            w: outline.w - b.rect.w,
            h: outline.h - b.rect.h,
        };

        // The shadows, the first over the others: those outside, back to
        // front, under the background, and those inside over it.
        let shadows = look.shadows.as_ref().map_or(&[][..], |s| &s.0[..]);
        let drawn = |inset: bool| {
            shadows
                .iter()
                .rev()
                .filter(move |sh| sh.inset == inset && sh.color.a > 0.0)
        };
        for sh in drawn(false) {
            let sigma = (sh.blur * 0.5 * s).max(0.01);
            let caster = Rect {
                x: b.rect.x + sh.x - sh.spread,
                y: b.rect.y + sh.y - sh.spread,
                w: b.rect.w + 2.0 * sh.spread,
                h: b.rect.h + 2.0 * sh.spread,
            };
            let cast = self.snap(caster);
            let all = self.snap(Rect {
                x: caster.x + added.x,
                y: caster.y + added.y,
                w: caster.w + added.w,
                h: caster.h + added.h,
            });
            let reach = 3.0 * sigma;
            let inst = Instance {
                rect: [
                    all[0] - reach,
                    all[1] - reach,
                    all[2] + 2.0 * reach,
                    all[3] + 2.0 * reach,
                ],
                radii: radius.map(|r| ((r + sh.spread) * s).max(0.0)).to_array(),
                fill: sh.color.alpha(opacity).to_array(),
                // The parts are grown as the box is; and how far it is
                // moved, so that the element's own box can be cut out of it.
                border: [sh.spread * s, sh.x * s, sh.y * s, 0.0],
                uv: cast,
                params: [gpu::KIND_SHADOW, sigma, parts[0], parts[1]],
                ..Instance::default()
            };
            self.push(inst, b.clip, b.round);
        }

        let has_border = b.border.iter().any(|&w| w > 0.0) && look.border_color.is_some();
        let border = b.border.map(|w| {
            if w > 0.0 {
                (w * s).round().max(1.0)
            } else {
                0.0
            }
        });
        let own = self.snap(b.rect);
        if look.background.is_some() || has_border {
            // A color, or white with the gradient where it begins in
            // `parts` (plus one), its alpha the opacity either way.
            let paint = |f: Option<&Fill>, p: &mut Painter| match f {
                Some(Fill::Color(c)) => (c.alpha(opacity), 0.0),
                Some(Fill::Gradient(g)) => (Color::WHITE.alpha(opacity), p.gradient(g, own)),
                None => (Color::TRANSPARENT, 0.0),
            };
            let (fill, fill_gradient) = paint(look.background.as_ref(), self);
            let (border_color, border_gradient) = if has_border {
                paint(look.border_color.as_ref(), self)
            } else {
                (Color::TRANSPARENT, 0.0)
            };
            // Both gradients are named by one `vec4` of `parts`, so that a
            // rect needs no more room for a second.
            let gradients = if fill_gradient > 0.0 || border_gradient > 0.0 {
                self.parts.push([fill_gradient, border_gradient, 0.0, 0.0]);
                self.parts.len() as f32
            } else {
                0.0
            };
            let inst = Instance {
                rect: self.snap(outline),
                radii: radius.map(|r| r * s).to_array(),
                uv: own,
                fill: fill.to_array(),
                border_color: border_color.to_array(),
                border: if has_border { border } else { [0.0; 4] },
                params: [gpu::KIND_RECT, gradients, parts[0], parts[1]],
                ..Instance::default()
            };
            self.push(inst, b.clip, b.round);
        }

        // Inside its border whether or not that is drawn, as CSS has it.
        for sh in drawn(true) {
            let inst = Instance {
                rect: self.snap(outline),
                radii: radius.map(|r| r * s).to_array(),
                uv: own,
                fill: sh.color.alpha(opacity).to_array(),
                border,
                border_color: [sh.spread * s, sh.x * s, sh.y * s, 0.0],
                params: [
                    gpu::KIND_INSET_SHADOW,
                    (sh.blur * 0.5 * s).max(0.01),
                    parts[0],
                    parts[1],
                ],
                ..Instance::default()
            };
            self.push(inst, b.clip, b.round);
        }
    }

    /// The ring round what has the focus, just outside its box; on a side
    /// where that would be cut off (a row as wide as the card it is in),
    /// as far out as shows, or else inside its edge, rounded as what cuts
    /// it off there.
    fn ring(
        &mut self,
        b: Rect,
        radius: Corners,
        color: Color,
        clip: Rect,
        round: Option<(Rect, Corners)>,
    ) {
        let room = |r: f32| r.clamp(0.0, RING);
        let (left, top) = (room(b.x - clip.x), room(b.y - clip.y));
        let right = room(clip.x + clip.w - b.x - b.w);
        let bottom = room(clip.y + clip.h - b.y - b.h);
        let rect = Rect {
            x: b.x - left,
            y: b.y - top,
            w: b.w + left + right,
            h: b.h + top + bottom,
        };
        let mut corners = Corners {
            top_left: radius.top_left + left.min(top),
            top_right: radius.top_right + right.min(top),
            bottom_right: radius.bottom_right + right.min(bottom),
            bottom_left: radius.bottom_left + left.min(bottom),
        };
        if let Some((c, r)) = round {
            let (l, t) = (rect.x - c.x, rect.y - c.y);
            let (rt, bt) = (c.x + c.w - rect.x - rect.w, c.y + c.h - rect.y - rect.h);
            corners.top_left = corners.top_left.max(r.top_left - l.max(t));
            corners.top_right = corners.top_right.max(r.top_right - rt.max(t));
            corners.bottom_right = corners.bottom_right.max(r.bottom_right - rt.max(bt));
            corners.bottom_left = corners.bottom_left.max(r.bottom_left - l.max(bt));
        }
        let inst = Instance {
            rect: self.snap(rect),
            radii: corners.map(|r| r * self.scale).to_array(),
            uv: self.snap(rect),
            border_color: color.to_array(),
            border: [(RING * self.scale).round().max(1.0); 4],
            params: [gpu::KIND_RECT, 0.0, 0.0, 0.0],
            ..Instance::default()
        };
        self.push(inst, clip, round);
    }

    /// A filled rect with rounded corners.
    fn fill(
        &mut self,
        r: Rect,
        radius: f32,
        color: Color,
        clip: Rect,
        round: Option<(Rect, Corners)>,
    ) {
        self.fill_corners(r, Corners::from(radius), color, clip, round);
    }

    fn fill_corners(
        &mut self,
        r: Rect,
        radius: Corners,
        color: Color,
        clip: Rect,
        round: Option<(Rect, Corners)>,
    ) {
        let s = self.scale;
        let inst = Instance {
            rect: self.snap(r),
            radii: radius.map(|rad| rad * s).to_array(),
            fill: color.to_array(),
            params: [gpu::KIND_RECT, 0.0, 0.0, 0.0],
            ..Instance::default()
        };
        self.push(inst, clip, round);
    }

    /// A rect blurred with standard deviation `sigma` (physical pixels):
    /// the blurred shadow of a text's line, which, as its glyphs' shadows,
    /// shows under where the line is and is blended as text is, unlike a
    /// box's.
    fn blurred(
        &mut self,
        r: Rect,
        sigma: f32,
        color: Color,
        clip: Rect,
        round: Option<(Rect, Corners)>,
    ) {
        let [x, y, w, h] = self.snap(r);
        let reach = 3.0 * sigma;
        let inst = Instance {
            rect: [x - reach, y - reach, w + 2.0 * reach, h + 2.0 * reach],
            fill: color.to_array(),
            border: [0.0, 0.0, 0.0, 1.0],
            uv: [x, y, w, h],
            params: [gpu::KIND_SHADOW, sigma, 0.0, 0.0],
            ..Instance::default()
        };
        self.push(inst, clip, round);
    }

    fn stroke_rect(
        &mut self,
        r: Rect,
        radius: Corners,
        border: [f32; 4],
        color: Color,
        clip: Rect,
        round: Option<(Rect, Corners)>,
    ) {
        let s = self.scale;
        let snapped_border = border.map(|w| {
            if w > 0.0 {
                (w * s).round().max(1.0)
            } else {
                0.0
            }
        });
        let own = self.snap(r);
        let inst = Instance {
            rect: own,
            radii: radius.map(|rad| rad * s).to_array(),
            uv: own,
            border_color: color.to_array(),
            border: snapped_border,
            params: [gpu::KIND_RECT, 0.0, 0.0, 0.0],
            ..Instance::default()
        };
        self.push(inst, clip, round);
    }

    fn line_seg(
        &mut self,
        from: Vec2,
        to: Vec2,
        width: f32,
        color: Color,
        clip: Rect,
        round: Option<(Rect, Corners)>,
    ) {
        let s = self.scale;
        if (from.y - to.y).abs() < 1e-3 {
            let x0 = (from.x.min(to.x) * s).round();
            let x1 = (from.x.max(to.x) * s).round();
            if x1 <= x0 {
                return;
            }
            let h = (width * s).round().max(1.0);
            let y0 = ((from.y * s) - h * 0.5).round();
            let inst = Instance {
                rect: [x0, y0, x1 - x0, h],
                fill: color.to_array(),
                params: [gpu::KIND_RECT, 0.0, 0.0, 0.0],
                ..Instance::default()
            };
            self.push(inst, clip, round);
            return;
        }
        if (from.x - to.x).abs() < 1e-3 {
            let y0 = (from.y.min(to.y) * s).round();
            let y1 = (from.y.max(to.y) * s).round();
            if y1 <= y0 {
                return;
            }
            let w = (width * s).round().max(1.0);
            let x0 = ((from.x * s) - w * 0.5).round();
            let inst = Instance {
                rect: [x0, y0, w, y1 - y0],
                fill: color.to_array(),
                params: [gpu::KIND_RECT, 0.0, 0.0, 0.0],
                ..Instance::default()
            };
            self.push(inst, clip, round);
            return;
        }
        let p0 = from * s;
        let p1 = to * s;
        let delta = p1 - p0;
        let len = delta.length();
        if len < 1e-3 {
            return;
        }
        let half_w = (width * s * 0.5).max(0.5);
        let mid = (p0 + p1) * 0.5;
        let (cos, sin) = (delta.x / len, delta.y / len);
        let first = self.parts.len();
        self.parts.push([0.0, 0.0, 0.0, half_w]);
        self.parts.push([0.0, 0.0, len * 0.5 + half_w, half_w]);
        self.parts.push([cos, sin, 0.0, 0.0]);
        let pad = half_w + 2.0;
        let rx0 = p0.x.min(p1.x) - pad;
        let ry0 = p0.y.min(p1.y) - pad;
        let rx1 = p0.x.max(p1.x) + pad;
        let ry1 = p0.y.max(p1.y) + pad;
        let inst = Instance {
            rect: [rx0, ry0, rx1 - rx0, ry1 - ry0],
            uv: [mid.x, mid.y, 0.0, 0.0],
            fill: color.to_array(),
            params: [gpu::KIND_RECT, 0.0, first as f32, 1.0],
            ..Instance::default()
        };
        self.push(inst, clip, round);
    }

    /// A gradient over the box `b` (physical pixels), put after what is
    /// in `parts`: where it begins there, plus one, so that 0 is none.
    ///
    /// Two to begin with, its form and where it is (a line: where it
    /// starts, and which way it goes divided by how long it is; an ellipse:
    /// its center, and one over each radius), then two to a stop: its
    /// color, then its place.
    fn gradient(&mut self, g: &Gradient, b: [f32; 4]) -> f32 {
        let at = self.parts.len();
        let g = &*g.0;
        let n = g.stops.len() as f32;
        let [x, y, w, h] = b;
        match g.form {
            GradientForm::Linear(angle) => {
                let (sin, cos) = angle.sin_cos();
                let len = ((w * sin).abs() + (h * cos).abs()).max(1e-3);
                let (dx, dy) = (sin / len, -cos / len);
                let start = (x + w / 2.0 - sin * len / 2.0, y + h / 2.0 + cos * len / 2.0);
                self.parts.push([0.0, n, start.0, start.1]);
                self.parts.push([dx, dy, 0.0, 0.0]);
            }
            GradientForm::Radial { x: fx, y: fy } => {
                // As far as the farthest side, each way, and then by √2
                // to reach the farthest corner, as CSS's ellipse does.
                let r = |f: f32, size: f32| {
                    (std::f32::consts::SQRT_2 * f.max(1.0 - f) * size).max(1e-3)
                };
                self.parts.push([1.0, n, x + w * fx, y + h * fy]);
                self.parts.push([1.0 / r(fx, w), 1.0 / r(fy, h), 0.0, 0.0]);
            }
        }
        for &(place, color) in g.stops.iter() {
            self.parts.push(color.to_array());
            self.parts.push([place, 0.0, 0.0, 0.0]);
        }
        (at + 1) as f32
    }

    /// The glyphs of laid-out text whose top-left corner is at `origin`,
    /// each as its run says (the first for a run that says nothing): first
    /// the shadows of all of them, so that no glyph's shadow is over the
    /// glyph before it, the last shadow of each under the one before it,
    /// then the glyphs. Only those of rows that show are drawn, however
    /// many the text has.
    fn glyphs(
        &mut self,
        ts: &mut TextSystem,
        buffer: &Buffer,
        origin: (f32, f32),
        runs: &[RunInk],
        clip: Rect,
        round: Option<(Rect, Corners)>,
    ) -> Result<(), AtlasFull> {
        self.glyphs_with_motion(ts, buffer, origin, runs, false, clip, round)
    }

    #[allow(clippy::too_many_arguments)]
    fn glyphs_with_motion(
        &mut self,
        ts: &mut TextSystem,
        buffer: &Buffer,
        origin: (f32, f32),
        runs: &[RunInk],
        moving: bool,
        clip: Rect,
        round: Option<(Rect, Corners)>,
    ) -> Result<(), AtlasFull> {
        if runs.is_empty() {
            return Ok(());
        }
        let s = self.scale;
        let origin = if moving {
            origin
        } else {
            ((origin.0 * s).round() / s, (origin.1 * s).round() / s)
        };
        let mut placed = std::mem::take(&mut self.glyphs);
        placed.clear();
        // Ink goes out of its row by as much as a font's size, and its
        // shadows out of that. What cuts off a popup is far outside it: what
        // shows of that is the surface.
        let reach = runs.iter().map(|r| r.shadows.reach()).fold(0.0, f32::max);
        let reach = reach + buffer.largest();
        let (top, bottom) = (clip.y.max(0.0), (clip.y + clip.h).min(self.height));
        let rows = top - reach - origin.1..bottom + reach - origin.1;
        let ink = move |i: usize| runs.get(i).unwrap_or(&runs[0]);
        // How blurred each shadow of a run is; one that does not show is
        // not blurred, there being nothing to see.
        let sigma = move |i: usize| {
            let r = ink(i);
            (0..r.shadows.as_slice().len()).map(move |k| r.shadow(k).map_or(0.0, |sh| sh.sigma(s)))
        };
        let result =
            ts.glyphs_with_motion(buffer, origin, s, moving, rows.clone(), sigma, &mut placed);
        let run = |g: &PlacedGlyph| ink(g.run);
        let strokes = if runs.iter().any(|r| r.lines.any()) {
            ts.strokes(buffer, rows, |i| ink(i).lines.any())
        } else {
            Vec::new()
        };
        // Each line wanted of each stroke, moved by `by` (logical pixels).
        let wanted = |st: &Stroke, under: bool| {
            let lines = ink(st.run).lines;
            if under { lines.under } else { lines.through }
        };
        let lines = |under: bool, by: (f32, f32)| {
            strokes
                .iter()
                .filter(move |st| wanted(st, under))
                .map(move |st| (st.run, line(s, st, under, origin, by, moving)))
        };
        // Each shadow of all of them, the last first: its lines', then its
        // glyphs'.
        let depth = runs.iter().map(|r| r.shadows.as_slice().len()).max();
        for k in (0..depth.unwrap_or(0)).rev() {
            for under in [true, false] {
                for st in strokes.iter().filter(|st| wanted(st, under)) {
                    let Some(sh) = ink(st.run).shadow(k) else {
                        continue;
                    };
                    let r = line(s, st, under, origin, (sh.x, sh.y), moving);
                    let sigma = sh.sigma(s);
                    if sigma > 0.0 {
                        self.blurred(r, sigma, sh.color, clip, round);
                    } else {
                        self.fill(r, 0.0, sh.color, clip, round);
                    }
                }
            }
            for g in &placed.glyphs {
                let Some(sh) = run(g).shadow(k) else {
                    continue;
                };
                let (dx, dy) = ((sh.x * s).round(), (sh.y * s).round());
                // One too big to blur is left as it is.
                let inst = match placed.blurred(g, k) {
                    Some(b) => glyph((b.x + dx, b.y + dy), &b.slot, sh.color, true),
                    None => glyph((g.x + dx, g.y + dy), &g.slot, sh.color, true),
                };
                self.push(inst, clip, round);
            }
        }
        // Lines under the glyphs, and through them over them.
        for (i, r) in lines(true, (0.0, 0.0)) {
            self.fill(r, 0.0, ink(i).color, clip, round);
        }
        for g in &placed.glyphs {
            self.push(glyph((g.x, g.y), &g.slot, run(g).color, false), clip, round);
        }
        for (i, r) in lines(false, (0.0, 0.0)) {
            self.fill(r, 0.0, ink(i).color, clip, round);
        }
        self.glyphs = placed;
        result
    }
}

/// A glyph from its place in the atlas, at (x, y): the glyph itself, or
/// its shadow (`tint`), which of a color glyph is its outline in the
/// shadow's color.
fn glyph((x, y): (f32, f32), slot: &GlyphSlot, color: Color, tint: bool) -> Instance {
    let kind = if slot.color {
        gpu::KIND_COLOR_GLYPH
    } else {
        gpu::KIND_GLYPH
    };
    let (w, h) = (slot.width as f32, slot.height as f32);
    Instance {
        rect: [x, y, w, h],
        fill: color.to_array(),
        uv: [slot.x as f32, slot.y as f32, w, h],
        params: [kind, if tint { 1.0 } else { 0.0 }, slot.page as f32, 0.0],
        ..Instance::default()
    }
}

/// Where a stroke's line goes (under its glyphs, or through them),
/// from a text at `origin`, moved by `by`: its top and thickness on
/// whole physical pixels, at least one, so that it is sharp.
fn line(
    s: f32,
    st: &Stroke,
    under: bool,
    origin: (f32, f32),
    by: (f32, f32),
    moving: bool,
) -> Rect {
    let (top, thick) = if under { st.under } else { st.through };
    let raw_y = (origin.1 + st.baseline - top + by.1) * s;
    let y = if moving { raw_y } else { raw_y.round() };
    let h = (thick * s).round().max(1.0);
    Rect {
        x: origin.0 + st.x + by.0,
        y: y / s,
        w: st.w,
        h: h / s,
    }
}

impl States {
    /// How node `id` looks now: its own look, under that of the states
    /// it is in.
    fn look(&self, id: NodeId, n: &Node) -> Look {
        let mut look = n.paint.look.clone();
        let Some(states) = &n.paint.states else {
            return look;
        };
        if self.hovered.contains(&id) {
            if let Some(h) = &states.hover {
                look = look.under(h);
            }
            if self.pressed == Some(id)
                && let Some(a) = &states.active
            {
                look = look.under(a);
            }
        }
        if self.focused == Some(id)
            && (self.focus_visible || n.input().is_some())
            && let Some(f) = &states.focused
        {
            look = look.under(f);
        }
        look
    }

    /// What a ring is drawn round node `id` in: when it has the focus, came
    /// to with the keyboard, is clicked by its keys, and says nothing itself
    /// of how it looks then (with a look while focused, or an `Interaction`
    /// it draws its states by).
    fn ring(&self, id: NodeId, n: &Node) -> Option<Color> {
        let own = n.paint.states.as_ref().is_some_and(|s| s.focused.is_some())
            || n.handlers().is_some_and(|h| h.watch.is_some());
        let shows = self.focused == Some(id) && self.focus_visible;
        self.ring
            .filter(|_| shows && n.clickable() && n.input().is_none() && !own)
    }
}

pub(super) struct Ctx<'a> {
    pub t: &'a mut Tree,
    pub ts: &'a mut TextSystem,
    pub images: &'a mut Images,
    pub states: &'a States,
    pub p: &'a mut Painter,
}

/// Where an input's cursor goes on its text, laid out for a box `width`
/// wide: how wide the text is, the offset the cursor is at, and its x, top
/// and height from the corner of the content (before a one-line input is
/// scrolled sideways). While what the input method composes shows no
/// cursor there is no offset, and the place is where the part it marks
/// begins, or else the end of what it composes.
/// `drop_at` is where a drag over it would put its text.
pub(super) fn caret_spot(
    inp: &mut InputNode,
    width: f32,
    drop_at: Option<usize>,
    ts: &mut TextSystem,
) -> (f32, Option<usize>, Option<(f32, f32, f32)>) {
    let Some(shown) = &mut inp.shown else {
        return (0.0, None, None);
    };
    let fills = inp.multiline || inp.align != TextAlign::Start;
    let (text_w, _) = shown.lay(ts, fills.then_some(width));
    let masked = inp.password && inp.showing != Showing::Placeholder;
    let laid = Laid::new(&inp.shown_text, masked);
    let empty_x = match inp.align {
        TextAlign::Center => width / 2.0,
        TextAlign::End => width,
        _ => 0.0,
    };
    let (offset, affinity) = match (drop_at, inp.showing) {
        (_, Showing::Placeholder) => (Some(0), crate::text::Affinity::Downstream),
        (Some(o), Showing::Preedit { at, len, .. }) => (
            Some(if o > at { o + len } else { o }),
            crate::text::Affinity::Downstream,
        ),
        (Some(o), Showing::Value) => (Some(o), crate::text::Affinity::Downstream),
        (None, Showing::Value) => (Some(inp.edit.cursor), inp.edit.affinity),
        (None, Showing::Preedit { cursor, .. }) => (
            cursor.filter(|(from, to)| from == to).map(|(at, _)| at),
            crate::text::Affinity::Downstream,
        ),
    };
    let place = match (offset, inp.showing) {
        (None, Showing::Preedit { at, len, cursor }) => cursor.map_or(at + len, |(from, _)| from),
        (o, _) => o.unwrap_or(0),
    };
    let caret = shown
        .buffer
        .caret(laid.at(place), affinity, shown.line_height, empty_x);
    (text_w, offset, Some(caret))
}

/// The pieces of laid-out text a byte range of it covers: x, y, width,
/// height. A line break in the range, which has no glyph of its own, is
/// covered a little where its line ends (where an empty line begins),
/// about as wide as a space, so that a selection shows it goes on past the
/// end of the line and through the empty ones.
pub(super) fn spans(buffer: &Buffer, laid: &Laid, range: Range<usize>) -> Vec<[f32; 4]> {
    buffer.selection_spans(laid.at(range.start)..laid.at(range.end))
}

impl Ctx<'_> {
    /// Paints `id` and what is under it, unless all of it is cut off: what
    /// is scrolled out of view costs a look at its rect and no more.
    pub fn paint(
        &mut self,
        id: NodeId,
        (color, opacity, lines): (Color, f32, Lines),
    ) -> Result<(), AtlasFull> {
        let n = &self.t.nodes[id];
        let st = self.states;
        let pl = n.placed;
        if !pl.in_view() {
            return Ok(());
        }
        // Its own box, as against what is under it or text that goes out of it.
        let outline = n.outline();
        let shows = outline.grown(n.shadow_reach()).intersects(&pl.clip);
        let look = st.look(id, n);
        let color = look.color.unwrap_or(color);
        let opacity = opacity * look.opacity.unwrap_or(1.0);
        let lines = lines.with(&look);
        let radius = n.paint.radius;
        let clips = n.paint.clips;
        let s = self.p.scale;
        // Its shape's parts, which its shadows and its background all read:
        // where they begin and how many they are.
        let parts = match n.paint.shape.as_deref() {
            Some(sh) if shows && !sh.parts.is_empty() => {
                let first = self.p.parts.len();
                sh.encode(Vec2::new(pl.rect.w, pl.rect.h), s, &mut self.p.parts);
                [first as f32, sh.parts.len() as f32]
            }
            _ => [0.0, 0.0],
        };
        if shows {
            let b = BoxPaint {
                rect: pl.rect,
                outline,
                radius,
                parts,
                border: pl.border,
                clip: pl.clip,
                round: pl.round_clip,
            };
            self.p.boxed(&b, &look, opacity);
        }

        // A text's own color and shadows, and then its spans', which are
        // theirs or its.
        let runs: Vec<RunInk> = match &n.kind {
            Kind::Text(tn) => {
                let own = tn.shadows.clone().unwrap_or_default();
                std::iter::once(RunInk::new(color, own, lines, opacity))
                    .chain(n.link.children.iter().filter_map(|&c| {
                        let span = &self.t.nodes[c];
                        let Kind::Span(sp) = &span.kind else {
                            return None;
                        };
                        let look = st.look(c, span);
                        let color = look.color.unwrap_or(color);
                        let shadows = sp.shadows.as_ref().or(tn.shadows.as_ref());
                        let shadows = shadows.cloned().unwrap_or_default();
                        Some(RunInk::new(color, shadows, lines.with(&look), opacity))
                    }))
                    .collect()
            }
            _ => Vec::new(),
        };
        // The spans' backgrounds and shadows (a ring while focused), on
        // each stretch of a line their glyphs cover, under all the glyphs.
        let mut boxes: Vec<(Rect, Look, f32)> = Vec::new();
        for &c in n.link.children.iter().filter(|_| shows) {
            let span = &self.t.nodes[c];
            if let Kind::Span(sp) = &span.kind {
                let look = st.look(c, span);
                let drawn = look.background.is_some() || look.shadows.is_some();
                let alpha = opacity * look.opacity.unwrap_or(1.0);
                let each = sp.boxes.iter().filter(|_| drawn);
                boxes.extend(each.map(|&r| (r, look.clone(), alpha)));
            }
        }
        for (r, look, alpha) in boxes {
            let b = BoxPaint {
                rect: r,
                outline: r,
                radius: Corners::default(),
                parts: [0.0, 0.0],
                border: [0.0; 4],
                clip: pl.clip,
                round: pl.round_clip,
            };
            self.p.boxed(&b, &look, alpha);
        }
        // A span shows the focus where its glyphs are.
        let mut rings: Vec<(Rect, Color)> = Vec::new();
        if shows {
            for &c in &self.t.nodes[id].link.children {
                let span = &self.t.nodes[c];
                if let Kind::Span(sp) = &span.kind
                    && let Some(color) = st.ring(c, span)
                {
                    rings.extend(sp.boxes.iter().map(|&r| (r, color.alpha(opacity))));
                }
            }
        }
        for (r, color) in rings {
            self.p
                .ring(r, Corners::default(), color, pl.clip, pl.round_clip);
        }
        match &mut self.t.nodes[id].kind {
            // Text is as big as it is, though its box be smaller.
            Kind::Text(tn) => {
                if let Some(shaped) = &mut tn.shaped {
                    let width = shaped.layout.fills().then_some(pl.content.w);
                    shaped.lay(self.ts, width);
                    let origin = (pl.content.x, pl.content.y);
                    // What is selected, under the glyphs, while it is focused.
                    if let Some(sel) = tn.select.filter(|s| s.anchor != s.cursor)
                        && st.focused == Some(id)
                        && st.window_focused
                    {
                        let all: String = std::iter::once(tn.text.as_str())
                            .chain(shaped.spans.iter().map(|(s, _)| s.as_str()))
                            .collect();
                        let fill = tn.selection_color.alpha(opacity);
                        for r in spans(&shaped.buffer, &Laid::new(&all, false), sel.range()) {
                            let r = Rect {
                                x: origin.0 + r[0],
                                y: origin.1 + r[1],
                                w: r[2],
                                h: r[3],
                            };
                            self.p.fill(r, 0.0, fill, pl.clip, pl.round_clip);
                        }
                    }
                    self.p.glyphs(
                        self.ts,
                        &shaped.buffer,
                        origin,
                        &runs,
                        pl.clip,
                        pl.round_clip,
                    )?;
                }
            }
            // An image scaled or turned without `clip` may show past its box.
            Kind::Image(img) => {
                if let Some((dest, uv)) = img.place(&pl, clips) {
                    let tint = img.tint.map(|t| match t {
                        Tint::Ink => color,
                        Tint::Color(c) => c,
                    });
                    let (image, scale, angle) = (img.image.clone(), img.scale, img.angle);
                    self.image(
                        &image,
                        (dest, uv),
                        (scale, angle),
                        clips,
                        tint,
                        &pl,
                        radius,
                        opacity,
                    );
                }
            }
            Kind::Canvas(_) => self.canvas(id, color, opacity, clips, &pl)?,
            _ if !shows => {}
            Kind::Input(_) => self.input(id, color, opacity)?,
            _ => {}
        }

        let axis = self.t.nodes[id].scroll_axis();
        for c in self.t.visible_children(id) {
            self.paint(c, (color, opacity, lines))?;
        }

        // The bar showing how far a scrolled box is scrolled, over its children.
        let n = &self.t.nodes[id];
        if let (Some(axis), Some(s)) = (axis, n.scroller())
            && shows
        {
            let alpha = bar::shown(&s.bar) * opacity;
            let wide = st.bar_wide == Some(id);
            if alpha > 0.0
                && let Some(g) = bar::geometry(&pl, axis, wide)
            {
                let (thumb, track) = bar::colors(&s.bar);
                let round = |r: Rect| r.w.min(r.h) / 2.0;
                let (clip, child_round) = (pl.child_clip, pl.child_round);
                if wide {
                    let r = round(g.track);
                    self.p
                        .fill(g.track, r, track.alpha(alpha), clip, child_round);
                }
                let r = round(g.thumb);
                self.p
                    .fill(g.thumb, r, thumb.alpha(alpha), clip, child_round);
            }
        }
        // And the ring while it has the focus, over all that is in it.
        if let Some(color) = st.ring(id, &self.t.nodes[id]).filter(|_| shows) {
            let color = color.alpha(opacity);
            self.p.ring(pl.rect, radius, color, pl.clip, pl.round_clip);
        }
        Ok(())
    }

    fn canvas(
        &mut self,
        id: NodeId,
        default_color: Color,
        opacity: f32,
        clips: bool,
        pl: &crate::tree::Placed,
    ) -> Result<(), AtlasFull> {
        let Kind::Canvas(cn) = &self.t.nodes[id].kind else {
            return Ok(());
        };
        let origin = pl.content.origin();
        let (base_clip, base_round) = if clips {
            (pl.child_clip, pl.child_round)
        } else {
            (pl.clip, pl.round_clip)
        };
        let resolve_clip = |c: &CanvasClip| {
            let rect = base_clip.intersect(&c.rect.moved(origin));
            let round = c
                .round
                .map(|(r, rad)| (r.moved(origin), rad))
                .or(base_round);
            (rect, round)
        };
        for CanvasOp { state, shape } in &cn.ops {
            let (clip, round) = resolve_clip(&state.clip);
            if clip.is_empty() {
                continue;
            }
            let origin = state.place(origin, self.p.scale);
            let opacity = opacity * state.opacity;
            match shape {
                CanvasShape::Fill {
                    rect,
                    radius,
                    color,
                } => {
                    self.p.fill_corners(
                        rect.moved(origin),
                        *radius,
                        color.alpha(opacity),
                        clip,
                        round,
                    );
                }
                CanvasShape::Stroke {
                    rect,
                    radius,
                    border,
                    color,
                } => {
                    self.p.stroke_rect(
                        rect.moved(origin),
                        *radius,
                        *border,
                        color.alpha(opacity),
                        clip,
                        round,
                    );
                }
                CanvasShape::StyledBox {
                    rect,
                    radius,
                    border,
                    look,
                } => {
                    let r = rect.moved(origin);
                    let b = BoxPaint {
                        rect: r,
                        outline: r,
                        radius: *radius,
                        parts: [0.0, 0.0],
                        border: *border,
                        clip,
                        round,
                    };
                    let alpha = opacity * look.opacity.unwrap_or(1.0);
                    self.p.boxed(&b, look, alpha);
                }
                CanvasShape::Line {
                    from,
                    to,
                    width,
                    color,
                } => {
                    self.p.line_seg(
                        *from + origin,
                        *to + origin,
                        *width,
                        color.alpha(opacity),
                        clip,
                        round,
                    );
                }
                CanvasShape::Text {
                    buffer,
                    origin: text_origin,
                    runs,
                    moving,
                } => {
                    let mut inks: Vec<RunInk> = runs
                        .iter()
                        .map(|rp| {
                            RunInk::new(
                                rp.color,
                                rp.shadows.clone(),
                                Lines {
                                    under: rp.underline,
                                    through: rp.strikethrough,
                                },
                                opacity,
                            )
                        })
                        .collect();
                    if inks.is_empty() {
                        let none = TextShadows::NONE;
                        inks.push(RunInk::new(default_color, none, Lines::default(), opacity));
                    }
                    let at = (origin.x + text_origin.x, origin.y + text_origin.y);
                    self.p
                        .glyphs_with_motion(self.ts, buffer, at, &inks, *moving, clip, round)?;
                }
                CanvasShape::Image { image, dest, paint } => {
                    let r = dest.moved(origin);
                    let base = self.p.snap(r);
                    let (bw, bh) = (base[2], base[3]);
                    if bw > 0.0 && bh > 0.0 {
                        // All of it, of which `uv` shows a part, is so
                        // much bigger than that part.
                        let whole = (1.0 / paint.uv.w.abs()).max(1.0 / paint.uv.h.abs());
                        let tex_size = crate::image::raster_size((bw, bh), whole);
                        if let Some(slot) = self.images.texture(image, tex_size) {
                            let alpha = opacity * paint.opacity;
                            let (fill, tinted) = match paint.tint {
                                Some(c) => (c.alpha(alpha), 1.0),
                                None => (Color::WHITE.alpha(alpha), 0.0),
                            };
                            let s = self.p.scale;
                            let (cx, cy) = (base[0] + bw * 0.5, base[1] + bh * 0.5);
                            let (hx, hy) = (bw * 0.5, bh * 0.5);
                            let uv = [
                                paint.uv.x,
                                paint.uv.y,
                                paint.uv.x + paint.uv.w,
                                paint.uv.y + paint.uv.h,
                            ];
                            let inst = Instance {
                                rect: base,
                                radii: paint.radius.map(|rad| rad * s).to_array(),
                                fill: fill.to_array(),
                                border_color: [1.0, 0.0, 0.0, 0.0],
                                border: [cx, cy, hx, hy],
                                uv,
                                params: [gpu::KIND_IMAGE, slot as f32, tinted, 0.0],
                                ..Instance::default()
                            };
                            self.p.push(inst, clip, round);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn image(
        &mut self,
        image: &crate::image::Image,
        (dest, uv): (Rect, [f32; 4]),
        (scale, angle): (f32, crate::shape::Angle),
        clips: bool,
        tint: Option<Color>,
        pl: &crate::tree::Placed,
        radius: Corners,
        opacity: f32,
    ) {
        let base = self.p.snap(dest);
        let (bw, bh) = (base[2], base[3]);
        if bw <= 0.0 || bh <= 0.0 {
            return;
        }
        let s = self.p.scale;
        let angle = if angle.radians().is_finite() {
            angle.radians()
        } else {
            0.0
        };
        let (cx, cy) = (base[0] + bw * 0.5, base[1] + bh * 0.5);
        let (hx, hy) = (bw * 0.5 * scale, bh * 0.5 * scale);
        let (sin, cos) = angle.sin_cos();
        let (ax, ay) = (
            cos.abs() * hx + sin.abs() * hy,
            sin.abs() * hx + cos.abs() * hy,
        );
        let rect = [cx - ax, cy - ay, 2.0 * ax, 2.0 * ay];
        let (clip, round) = if clips {
            (pl.child_clip, pl.child_round)
        } else {
            (pl.clip, pl.round_clip)
        };
        let sc = self.p.snap(clip);
        if rect[0] + rect[2] <= sc[0]
            || sc[0] + sc[2] <= rect[0]
            || rect[1] + rect[3] <= sc[1]
            || sc[1] + sc[3] <= rect[1]
        {
            return;
        }
        let tex_size = crate::image::raster_size((bw, bh), scale);
        if let Some(slot) = self.images.texture(image, tex_size) {
            // Untinted, the fill only carries the opacity; tinted, it is
            // the color its alpha is painted in (`params.z` says which).
            let (fill, tinted) = match tint {
                Some(c) => (c.alpha(c.a * opacity), 1.0),
                None => (Color::WHITE.alpha(opacity), 0.0),
            };
            let radii = if clips {
                [0.0; 4]
            } else {
                radius.map(|r| r * s * scale).to_array()
            };
            let inst = Instance {
                rect,
                radii,
                fill: fill.to_array(),
                border_color: [cos, sin, 0.0, 0.0],
                border: [cx, cy, hx, hy],
                uv,
                params: [gpu::KIND_IMAGE, slot as f32, tinted, 0.0],
                ..Instance::default()
            };
            self.p.push(inst, clip, round);
        }
    }

    /// An input: its selection, its text, what the input method composes
    /// underlined, and its cursor. One line scrolls sideways to keep the
    /// cursor in view.
    fn input(&mut self, id: NodeId, color: Color, opacity: f32) -> Result<(), AtlasFull> {
        let st = self.states;
        let typing = st.focused == Some(id) && st.window_focused;
        let n = &mut self.t.nodes[id];
        let pl = n.placed;
        let Kind::Input(inp) = &mut n.kind else {
            return Ok(());
        };
        let drop_at = st.drop_cursor.filter(|&(n, _)| n == id).map(|(_, o)| o);
        let (text_w, caret_offset, caret) = caret_spot(inp, pl.content.w, drop_at, self.ts);
        let Some(shown) = &inp.shown else {
            return Ok(());
        };
        let es = &mut inp.edit;
        let masked = inp.password && inp.showing != Showing::Placeholder;
        let laid = Laid::new(&inp.shown_text, masked);
        let s = self.p.scale;
        // The cursor's width, on whole physical pixels.
        let wide = (inp.caret.width * s).round().max(1.0) / s;
        // What is selected, or the part of what is composed that the input
        // method marks.
        let marked = match inp.showing {
            Showing::Value => es.range(),
            Showing::Preedit {
                cursor: Some((from, to)),
                ..
            } => from..to,
            _ => 0..0,
        };
        let marked = match typing {
            true => spans(&shown.buffer, &laid, marked),
            false => Vec::new(),
        };
        if inp.multiline {
            es.scroll_x = 0.0;
        } else {
            let room = pl.content.w;
            let mut sx = es.scroll_x;
            if (typing || drop_at.is_some())
                && let Some((x, ..)) = caret
            {
                let (mut from, mut to) = (x, x + wide);
                if caret_offset.is_none() {
                    from = marked.iter().fold(from, |m, r| m.min(r[0]));
                    to = marked.iter().fold(to, |m, r| m.max(r[0] + r[2]));
                }
                sx = sx.max(to - room).min(from);
            }
            es.scroll_x = sx.clamp(0.0, (text_w + wide - room).max(0.0));
        }
        let origin = (pl.content.x - es.scroll_x, pl.content.y);
        let at = |r: [f32; 4]| Rect {
            x: origin.0 + r[0],
            y: origin.1 + r[1],
            w: r[2],
            h: r[3],
        };
        // A line a physical pixel or more thick, on pixel edges.
        let hair = s.round().max(1.0) / s;
        let underline: Vec<Rect> = match inp.showing {
            Showing::Preedit { at: start, len, .. } => {
                spans(&shown.buffer, &laid, start..start + len)
                    .into_iter()
                    .map(|u| at([u[0], u[1] + u[3] - hair, u[2], hair]))
                    .collect()
            }
            _ => Vec::new(),
        };
        let caret = caret.filter(|_| (typing || drop_at.is_some()) && !inp.read_only);
        // Where it is, for the input method, which neither a blink nor a
        // glide moves, nor its not being shown; and where it is drawn now.
        // Where a drag would drop its text, it neither blinks nor glides.
        es.caret = caret.map(|(x, top, h)| [origin.0 + x, origin.1 + top, wide, h]);
        let caret = caret.filter(|_| caret_offset.is_some());
        let spot = caret
            .filter(|_| drop_at.is_none())
            .map(|(x, top, h)| caret::Spot {
                x,
                top,
                h,
                offset: caret_offset.unwrap_or(0),
                len: inp.shown_text.len(),
            });
        let looks = inp.drawn.at(spot, &inp.caret, crate::time::now());
        let caret = caret.and_then(|(x, top, h)| {
            let look = looks.unwrap_or(caret::Now {
                x,
                shown: true,
                part: 1.0,
            });
            look.shown.then(|| Rect {
                x: origin.0 + look.x,
                y: origin.1 + top + h * (1.0 - look.part) / 2.0,
                w: wide,
                h: h * look.part,
            })
        });

        let clip = pl.clip.intersect(&pl.rect.inset(pl.border));
        let round = pl.round_clip;
        for r in marked {
            let c = inp.selection;
            self.p.fill(at(r), 0.0, c.alpha(opacity), clip, round);
        }
        let faded = if inp.showing == Showing::Placeholder {
            0.45
        } else {
            1.0
        };
        let none = TextShadows::NONE;
        let run = RunInk::new(color, none, Lines::default(), faded * opacity);
        self.p
            .glyphs(self.ts, &shown.buffer, origin, &[run], clip, round)?;
        let ink = color.alpha(opacity);
        for r in underline {
            self.p.fill(r, 0.0, ink, clip, round);
        }
        if let Some(r) = caret {
            let ink = match inp.caret.color {
                Some(c) => c.alpha(opacity),
                None => ink,
            };
            self.p.fill(r, 0.0, ink, clip, round);
        }
        Ok(())
    }
}
