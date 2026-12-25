//! Custom layered 2D drawing inside a leaf `canvas(...)` element.
//!
//! A `Canvas` closure runs after layout placement (never while the thread-local
//! `Tree` is borrowed) inside a reactive effect scope: reading any `Signal` or
//! `Memo` inside the closure subscribes the canvas to repaint automatically
//! without triggering a Taffy layout pass, and calling `request_frame()` steps
//! frame-driven animations until the closure stops requesting frames.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Instant;

use crate::geom::{Corners, Edges, Rect, Vec2};
use crate::image::Image;
use crate::reactive::{Scope, Signal};
use crate::style::{Color, Fill, Gradient, Look, TextShadow, TextShadows};
use crate::text::{Buffer, TextBuffer};

const UNBOUNDED: Rect = Rect {
    x: -1.0e6,
    y: -1.0e6,
    w: 2.0e6,
    h: 2.0e6,
};

/// Dynamic per-run styling applied when drawing a [`TextBuffer`] on a [`Canvas`].
///
/// Changing colors, decorations, or shadows here does not re-shape the buffer.
#[derive(Debug, Clone, PartialEq)]
pub struct TextPaint {
    pub color: Color,
    pub underline: bool,
    pub strikethrough: bool,
    /// Its shadows, the first drawn over the others.
    pub shadows: TextShadows,
}

impl TextPaint {
    pub const fn new(color: Color) -> Self {
        Self {
            color,
            underline: false,
            strikethrough: false,
            shadows: TextShadows::NONE,
        }
    }

    pub const fn underline(mut self, on: bool) -> Self {
        self.underline = on;
        self
    }

    pub const fn strikethrough(mut self, on: bool) -> Self {
        self.strikethrough = on;
        self
    }

    /// One shadow, in place of any it had.
    pub fn shadow(self, shadow: TextShadow) -> Self {
        self.shadows(shadow)
    }

    /// Several shadows (an array or a `Vec`), the first drawn over the
    /// others, in place of any it had.
    pub fn shadows(mut self, shadows: impl Into<TextShadows>) -> Self {
        self.shadows = shadows.into();
        self
    }
}

impl From<Color> for TextPaint {
    fn from(color: Color) -> Self {
        Self::new(color)
    }
}

/// Sampling, rounding, and tint parameters when drawing an [`Image`] on a [`Canvas`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImagePaint {
    /// Normalized texture UV rectangle (`0.0..1.0` on each axis).
    pub uv: Rect,
    pub radius: Corners,
    pub tint: Option<Color>,
    pub opacity: f32,
}

impl Default for ImagePaint {
    fn default() -> Self {
        Self {
            uv: Rect::new(0.0, 0.0, 1.0, 1.0),
            radius: Corners::default(),
            tint: None,
            opacity: 1.0,
        }
    }
}

impl ImagePaint {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn uv(mut self, uv: Rect) -> Self {
        self.uv = uv;
        self
    }

    pub fn radius(mut self, radius: impl Into<Corners>) -> Self {
        self.radius = radius.into();
        self
    }

    pub fn tint(mut self, color: Color) -> Self {
        self.tint = Some(color);
        self
    }

    pub fn opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CanvasEnv {
    pub size: Vec2,
    pub scale: f32,
    pub focused: bool,
    pub window_focused: bool,
    pub hovered: bool,
    pub tick: u64,
    /// Which fonts there are (`text::fonts`): text it shapes may come out
    /// otherwise with others.
    pub fonts: u64,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct CanvasClip {
    pub rect: Rect,
    pub round: Option<(Rect, Corners)>,
}

impl Default for CanvasClip {
    fn default() -> Self {
        Self {
            rect: UNBOUNDED,
            round: None,
        }
    }
}

/// What is drawn is drawn in: what `offset`, `opacity` and `clip` say, one
/// in another.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CanvasState {
    /// How far from where the canvas's own do the coordinates given begin,
    /// in an offset. In physical pixels, whole ones, of which those far down
    /// a long document and back up add up to just what is left.
    offset: Option<Vec2>,
    pub opacity: f32,
    /// In the canvas's own coordinates, whatever the offset.
    pub clip: CanvasClip,
}

impl Default for CanvasState {
    fn default() -> Self {
        Self {
            offset: None,
            opacity: 1.0,
            clip: CanvasClip::default(),
        }
    }
}

/// How much further than its offset what is in one is moved, in physical
/// pixels. An edge midway between two pixels, as whole coordinates are at a
/// scale of 1.25, is put on the one or the other by the error of adding the
/// offset to it: with this it is on the same side of the middle wherever it
/// is moved.
const TOWARDS: f32 = 1.0 / 128.0;

impl CanvasState {
    /// Where what is at `at` is once moved by its offset, at `scale`.
    pub fn place(&self, at: Vec2, scale: f32) -> Vec2 {
        match self.offset {
            Some(by) => at + (by + Vec2::new(TOWARDS, TOWARDS)) * (1.0 / scale),
            None => at,
        }
    }
}

/// What was drawn, and what it was drawn in.
pub(crate) struct CanvasOp {
    pub state: CanvasState,
    pub shape: CanvasShape,
}

pub(crate) enum CanvasShape {
    Fill {
        rect: Rect,
        radius: Corners,
        color: Color,
    },
    Stroke {
        rect: Rect,
        radius: Corners,
        border: [f32; 4],
        color: Color,
    },
    StyledBox {
        rect: Rect,
        radius: Corners,
        border: [f32; 4],
        look: Box<Look>,
    },
    Line {
        from: Vec2,
        to: Vec2,
        width: f32,
        color: Color,
    },
    Text {
        buffer: Rc<Buffer>,
        origin: Vec2,
        runs: Vec<TextPaint>,
        moving: bool,
    },
    Image {
        image: Image,
        dest: Rect,
        paint: ImagePaint,
    },
}

pub(crate) struct CanvasRecording {
    pub ops: Vec<CanvasOp>,
    pub images: HashSet<u64>,
    pub bounds: Rect,
    pub animating: bool,
}

pub(crate) struct CanvasNode {
    pub scope: Scope,
    pub env: Signal<Option<CanvasEnv>>,
    pub told: Option<CanvasEnv>,
    pub tick: u64,
    pub ops: Vec<CanvasOp>,
    pub images: HashSet<u64>,
    pub bounds: Rect,
    pub animating: bool,
}

impl CanvasNode {
    pub fn new(scope: Scope, env: Signal<Option<CanvasEnv>>) -> Self {
        Self {
            scope,
            env,
            told: None,
            tick: 0,
            ops: Vec::new(),
            images: HashSet::new(),
            bounds: Rect::default(),
            animating: false,
        }
    }
}

/// Immediate-style drawing context passed to `canvas(|cx| { ... })`.
///
/// All coordinates and rectangles are in logical pixels relative to the
/// element's content box (`0, 0` at top-left, `cx.size()` wide and high),
/// or to where an [`offset`](Self::offset) puts them.
pub struct Canvas {
    env: CanvasEnv,
    now: Instant,
    state: CanvasState,
    ops: Vec<CanvasOp>,
    images: HashSet<u64>,
    bounds: Rect,
    animating: bool,
}

impl Canvas {
    pub(crate) fn new(env: CanvasEnv, now: Instant) -> Self {
        Self {
            env,
            now,
            state: CanvasState::default(),
            ops: Vec::new(),
            images: HashSet::new(),
            bounds: Rect::new(0.0, 0.0, env.size.x, env.size.y),
            animating: false,
        }
    }

    pub(crate) fn finish(self) -> CanvasRecording {
        CanvasRecording {
            ops: self.ops,
            images: self.images,
            bounds: self.bounds,
            animating: self.animating,
        }
    }

    /// Logical width and height of the canvas's content box.
    pub fn size(&self) -> Vec2 {
        self.env.size
    }

    /// Display scale factor (physical pixels per logical pixel).
    pub fn scale(&self) -> f32 {
        self.env.scale
    }

    /// The time, for what moves by itself: how far along it is goes by the
    /// difference from a time kept when it began (`Instant::elapsed` would
    /// only say how long ago this drawing began).
    pub fn now(&self) -> Instant {
        self.now
    }

    /// Whether this canvas element currently holds keyboard focus.
    pub fn focused(&self) -> bool {
        self.env.focused
    }

    /// Whether the containing window/surface currently holds keyboard focus.
    pub fn window_focused(&self) -> bool {
        self.env.window_focused
    }

    /// Whether the pointer is currently over this canvas element.
    pub fn hovered(&self) -> bool {
        self.env.hovered
    }

    /// Requests another animation frame so this closure runs again on the next tick.
    pub fn request_frame(&mut self) {
        self.animating = true;
    }

    /// Draws `shape`, which is all in `bounds`, unless none of that shows;
    /// says whether it did.
    fn push(&mut self, bounds: Rect, shape: impl FnOnce() -> CanvasShape) -> bool {
        let CanvasState { opacity, clip, .. } = self.state;
        let shown = self.placed(bounds).intersect(&clip.rect);
        if shown.is_empty() || opacity <= 0.0 {
            return false;
        }
        self.bounds = self.bounds.union(&shown);
        self.ops.push(CanvasOp {
            state: self.state,
            shape: shape(),
        });
        true
    }

    /// Where `rect` is in the canvas's own coordinates.
    fn placed(&self, rect: Rect) -> Rect {
        let at = self.state.place(rect.origin(), self.env.scale);
        Rect::new(at.x, at.y, rect.w, rect.h)
    }

    /// Draws what `f` does in `state`.
    fn within(&mut self, state: CanvasState, f: impl FnOnce(&mut Self)) {
        let before = std::mem::replace(&mut self.state, state);
        f(self);
        self.state = before;
    }

    /// Draws a solid rounded rectangle.
    pub fn fill(&mut self, rect: Rect, radius: impl Into<Corners>, color: Color) {
        if rect.is_empty() || color.a <= 0.0 {
            return;
        }
        let radius = radius.into();
        let shape = || CanvasShape::Fill {
            rect,
            radius,
            color,
        };
        self.push(rect, shape);
    }

    /// Draws a rounded rectangle filled with `gradient`.
    pub fn gradient(&mut self, rect: Rect, radius: impl Into<Corners>, gradient: Gradient) {
        if rect.is_empty() {
            return;
        }
        let look = Look {
            background: Some(Fill::Gradient(gradient)),
            ..Look::default()
        };
        self.styled_box(rect, radius, 0.0, &look);
    }

    /// Draws an anti-aliased rounded border inside `rect`.
    pub fn stroke(
        &mut self,
        rect: Rect,
        radius: impl Into<Corners>,
        border: impl Into<Edges>,
        color: Color,
    ) {
        if rect.is_empty() || color.a <= 0.0 {
            return;
        }
        let edges = border.into();
        let widths = [edges.top, edges.right, edges.bottom, edges.left];
        if widths.iter().all(|&w| w <= 0.0) {
            return;
        }
        let shape = || CanvasShape::Stroke {
            rect,
            radius: radius.into(),
            border: widths,
            color,
        };
        self.push(rect, shape);
    }

    /// Draws a full `Look` box (outer/inset shadows, color or gradient fill, and border).
    pub fn styled_box(
        &mut self,
        rect: Rect,
        radius: impl Into<Corners>,
        border: impl Into<Edges>,
        look: &Look,
    ) {
        if rect.is_empty() {
            return;
        }
        let reach = look.shadows.as_ref().map_or(0.0_f32, |s| {
            s.0.iter().filter(|sh| !sh.inset).fold(0.0_f32, |m, sh| {
                m.max(sh.x.abs().max(sh.y.abs()) + sh.spread.max(0.0) + sh.blur * 1.5)
            })
        });
        let edges = border.into();
        let shape = || CanvasShape::StyledBox {
            rect,
            radius: radius.into(),
            border: [edges.top, edges.right, edges.bottom, edges.left],
            look: Box::new(look.clone()),
        };
        self.push(rect.grown(reach), shape);
    }

    /// Draws a segment from `from` to `to` of logical thickness `width`.
    /// Horizontal and vertical lines snap to physical pixel edges; diagonal
    /// lines render as anti-aliased SDF capsules.
    pub fn line(&mut self, from: impl Into<Vec2>, to: impl Into<Vec2>, width: f32, color: Color) {
        if width <= 0.0 || color.a <= 0.0 {
            return;
        }
        let (from, to) = (from.into(), to.into());
        let pad = width * 0.5 + 2.0;
        let x0 = from.x.min(to.x) - pad;
        let y0 = from.y.min(to.y) - pad;
        let x1 = from.x.max(to.x) + pad;
        let y1 = from.y.max(to.y) + pad;
        let bbox = Rect::new(x0, y0, x1 - x0, y1 - y0);
        let shape = || CanvasShape::Line {
            from,
            to,
            width,
            color,
        };
        self.push(bbox, shape);
    }

    /// Cuts off what `f` draws at `rect`, and at whatever already cuts it
    /// off. Corners are rounded by the innermost that has round ones alone:
    /// those of a clip it is in, or of the element's own box, are then cut
    /// square.
    pub fn clip(&mut self, rect: Rect, radius: impl Into<Corners>, f: impl FnOnce(&mut Self)) {
        let before = self.state.clip;
        let radius = radius.into();
        let rect = self.placed(rect);
        let clip = CanvasClip {
            rect: before.rect.intersect(&rect),
            round: if radius.is_round() {
                Some((rect, radius))
            } else {
                before.round
            },
        };
        let state = CanvasState { clip, ..self.state };
        self.within(state, f);
    }

    /// Draws what `f` does `by` further to the right and down, on top of any
    /// offset it is in already: `f` goes by coordinates of its own. What it
    /// is told of the canvas (`size`), and the pointer, are still in the
    /// canvas's.
    ///
    /// It is moved by whole physical pixels, so that what `f` draws keeps
    /// together however far it is moved: the edges of rects, lines and text
    /// are each put on a pixel, and moved by less than one, some would go
    /// to the next before others.
    pub fn offset(&mut self, by: impl Into<Vec2>, f: impl FnOnce(&mut Self)) {
        let (by, s) = (by.into(), self.env.scale);
        let by = Vec2::new((by.x * s).round(), (by.y * s).round());
        let offset = self.state.offset.unwrap_or_default() + by;
        let state = CanvasState {
            offset: Some(offset),
            ..self.state
        };
        self.within(state, f);
    }

    /// Draws what `f` does fainter, by as much as `opacity` (0 to 1), and
    /// by that of any other it is in already. It is each thing drawn that
    /// is, not all of them as one: where one is over another, that shows
    /// through it. With none at all it is not drawn, and the images in it
    /// are not kept for it.
    pub fn opacity(&mut self, opacity: f32, f: impl FnOnce(&mut Self)) {
        let opacity = self.state.opacity * opacity.clamp(0.0, 1.0);
        let state = CanvasState {
            opacity,
            ..self.state
        };
        self.within(state, f);
    }

    /// Draws a shaped [`TextBuffer`] with its top-left at `origin` and per-run
    /// [`TextPaint`] styles. Runs there is none for are painted as the first
    /// is, and with none at all, in the color text has where the canvas is.
    /// Set `moving` to `true` during smooth scroll animations to lock relative
    /// subpixel glyph spacing.
    pub fn text(
        &mut self,
        buffer: &TextBuffer,
        origin: impl Into<Vec2>,
        runs: &[TextPaint],
        moving: bool,
    ) {
        let origin = origin.into();
        let reach = runs.iter().map(|r| r.shadows.reach()).fold(0.0, f32::max);
        let bbox = buffer.ink().moved(origin).grown(reach);
        let shape = || CanvasShape::Text {
            buffer: buffer.raw_rc(),
            origin,
            runs: runs.to_vec(),
            moving,
        };
        self.push(bbox, shape);
    }

    /// Draws `image` into `dest` with custom UV crop, corner rounding, tint, and opacity.
    pub fn image(&mut self, image: &Image, dest: Rect, paint: ImagePaint) {
        if dest.is_empty() || paint.opacity <= 0.0 {
            return;
        }
        let shape = || CanvasShape::Image {
            image: image.clone(),
            dest,
            paint,
        };
        if self.push(dest, shape) {
            self.images.insert(image.key());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;

    use super::*;
    use crate::gpu;
    use crate::offscreen::Shot;
    use crate::reactive::{flush, signal};
    use crate::session::Session;
    use crate::style::{Font, Shadow};
    use crate::tree;
    use crate::ui::{Fit, Ui};
    use crate::view::{canvas, col};

    #[test]
    fn signal_change_repaints_canvas_without_relayout() {
        let width_sig = signal(30.0_f32);
        let view = col().padding(10.0).child(
            canvas(move |cx| {
                cx.fill(
                    Rect::new(5.0, 6.0, width_sig.get(), 20.0),
                    4.0,
                    Color::rgba(1.0, 0.0, 0.0, 1.0),
                );
            })
            .size(100.0, 60.0),
        );
        let mut ts = crate::text::TextSystem::new();
        let mut im = crate::image::Images::new(crate::dispatch::Waker::new().unwrap());
        let mut ui = Ui::new(view);

        crate::counts::take();
        let f1 = ui.frame(Fit::Window(200.0, 120.0), 1.0, &mut ts, &mut im);
        assert_eq!(crate::counts::take().layouts, 1);
        assert!(
            f1.instances
                .iter()
                .any(|i| i.rect == [15.0, 16.0, 30.0, 20.0]),
            "{:?}",
            f1.instances
        );
        assert!(!ui.needs_frame());

        // Updating the signal marks repaint only: layout pass count stays 1!
        width_sig.set(70.0);
        flush();
        assert!(ui.needs_frame());
        let f2 = ui.frame(Fit::Window(200.0, 120.0), 1.0, &mut ts, &mut im);
        assert_eq!(
            crate::counts::take().layouts,
            0,
            "canvas signal updates must not re-run Taffy layout"
        );
        assert!(
            f2.instances
                .iter()
                .any(|i| i.rect == [15.0, 16.0, 70.0, 20.0]),
            "{:?}",
            f2.instances
        );
    }

    #[test]
    fn request_frame_steps_animation_and_settles_when_done() {
        let frames = Rc::new(Cell::new(0u32));
        let count = frames.clone();
        let mut s = Session::new(Shot::new(200.0, 100.0), move || {
            canvas(move |cx| {
                let n = count.get() + 1;
                count.set(n);
                cx.fill(
                    Rect::new(0.0, 0.0, n as f32 * 10.0, 10.0),
                    0.0,
                    Color::WHITE,
                );
                if n < 5 {
                    cx.request_frame();
                }
            })
            .size(150.0, 50.0)
        })
        .unwrap();

        // Session::new runs `settle()`, which advances frames until `n == 5` stops requesting frames!
        assert_eq!(frames.get(), 5);
        // Advancing further with nothing animating does not re-run the canvas closure.
        s.advance(Duration::from_millis(64));
        assert_eq!(frames.get(), 5);
    }

    #[test]
    fn what_is_out_of_view_is_not_animated() {
        let frames = Rc::new(Cell::new(0u32));
        let count = frames.clone();
        let list: crate::NodeRef<crate::kind::Scroll> = crate::NodeRef::new();
        let mut s = Session::new(Shot::new(200.0, 100.0), move || {
            crate::view::scroll()
                .node_ref(list)
                .size(200.0, 100.0)
                .child(
                    col()
                        .no_shrink()
                        .child(
                            canvas(move |cx| {
                                count.set(count.get() + 1);
                                cx.request_frame();
                            })
                            .size(50.0, 50.0)
                            .no_shrink(),
                        )
                        .child(col().h(2000.0).no_shrink()),
                )
        })
        .unwrap();
        let runs = |s: &mut Session| {
            let before = frames.get();
            s.advance(Duration::from_millis(200));
            frames.get() - before
        };
        assert!(runs(&mut s) > 5);
        assert!(s.animating());

        // Long enough for the scrolling to end and the bar to fade.
        list.scroll_to(1000.0);
        s.advance(Duration::from_secs(3));
        assert_eq!(runs(&mut s), 0);
        assert!(!s.animating(), "nothing wants another frame");

        list.scroll_to(0.0);
        s.advance(Duration::from_secs(1));
        assert!(runs(&mut s) > 5, "it goes on");
    }

    #[test]
    fn the_time_is_that_of_the_drawing() {
        let seen = Rc::new(Cell::new(None));
        let runs = Rc::new(Cell::new(0));
        let (at, n) = (seen.clone(), runs.clone());
        let again = signal(());
        let mut s = Session::new(Shot::new(200.0, 100.0), move || {
            canvas(move |cx| {
                again.get();
                at.set(Some(cx.now()));
                n.set(n.get() + 1);
                if n.get() < 3 {
                    cx.request_frame();
                }
            })
            .size(50.0, 50.0)
        })
        .unwrap();
        // Long after it last moved by itself, it is drawn for another reason.
        s.advance(Duration::from_secs(3));
        again.set(());
        s.advance(Duration::from_millis(16));
        assert_eq!(runs.get(), 4);
        assert_eq!(seen.get(), Some(crate::time::now()));
    }

    #[test]
    fn a_cropped_svg_is_drawn_as_big_as_all_of_it_would_show() {
        let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='64' height='64'/>";
        let image = Image::bytes(svg.as_bytes().to_vec());
        let quarter = ImagePaint::new().uv(Rect::new(0.0, 0.0, 0.25, 0.25));
        let view = canvas(move |cx| {
            cx.image(&image, Rect::new(0.0, 0.0, 32.0, 32.0), quarter);
        })
        .size(50.0, 50.0);
        let mut ts = crate::text::TextSystem::new();
        let waker = crate::dispatch::Waker::new().unwrap();
        let mut im = crate::image::Images::new(waker.clone());
        let mut ui = Ui::new(view);
        let until = Instant::now() + Duration::from_secs(5);
        while im.uploads.is_empty() && Instant::now() < until {
            ui.redraw();
            ui.frame(Fit::Window(100.0, 100.0), 1.0, &mut ts, &mut im);
            waker.wait(Duration::from_millis(50));
            im.poll();
        }
        let sizes: Vec<_> = im
            .uploads
            .iter()
            .filter_map(|u| match u {
                crate::image::TextureUpload::Pixels { width, height, .. } => {
                    Some((*width, *height))
                }
                _ => None,
            })
            .collect();
        assert_eq!(sizes, [(128, 128)]);
    }

    /// The glyphs a frame paints of a long text on a canvas, its top at
    /// `y`, and how many of them show.
    fn long_text(fit: Fit, font: &Font, paint: &TextPaint, y: f32) -> (usize, usize) {
        let of = text_frame(fit, font, paint, y);
        let glyphs = of.iter().filter(|i| i.params[0] == gpu::KIND_GLYPH);
        let showing = glyphs
            .clone()
            .filter(|i| i.rect[1] < 100.0 && i.rect[1] + i.rect[3] > 0.0);
        (glyphs.count(), showing.count())
    }

    fn text_frame(fit: Fit, font: &Font, paint: &TextPaint, y: f32) -> Vec<gpu::Instance> {
        let text = "line of text\n".repeat(2000);
        let buf = TextBuffer::plain(&text, font.clone());
        let paint = paint.clone();
        let view = canvas(move |cx| {
            cx.text(&buf, (0.0, y), std::slice::from_ref(&paint), false);
        })
        .size(200.0, 100.0);
        let mut ts = crate::text::TextSystem::new();
        let mut im = crate::image::Images::new(crate::dispatch::Waker::new().unwrap());
        Ui::new(view).frame(fit, 1.0, &mut ts, &mut im).instances
    }

    #[test]
    fn of_a_long_text_only_rows_that_show_are_drawn() {
        if !crate::text::TextSystem::new().has_fonts() {
            return;
        }
        let font = Font::new(14.0).line_height(20.0);
        let window = Fit::Window(200.0, 100.0);
        let plain = TextPaint::new(Color::WHITE);
        let (drawn, showing) = long_text(window, &font, &plain, -10_000.0);
        // Ten letters a row, and a row or so out of view either side.
        assert!(showing >= 50, "{showing}");
        assert!(drawn <= showing + 40, "{drawn} drawn, {showing} showing");
        // What cuts off a popup, or a window that draws its own frame, is
        // far outside it.
        for fit in [Fit::Framed(200.0, 100.0), Fit::Content] {
            let (drawn, showing) = long_text(fit, &font, &plain, -10_000.0);
            assert!(showing >= 50, "{showing}");
            assert!(drawn <= showing + 40, "{drawn} drawn, {showing} showing");
        }
        // So are the lines under and through it: two a row.
        let lined = plain.clone().underline(true).strikethrough(true);
        let frame = text_frame(window, &font, &lined, -10_000.0);
        let lines = frame.iter().filter(|i| i.params[0] != gpu::KIND_GLYPH);
        let lines = lines.filter(|i| i.rect[2] > 20.0).count();
        assert!((10..=16).contains(&lines), "{lines}");
        // Out of view altogether.
        assert_eq!(long_text(window, &font, &plain, -50_000.0).0, 0);
    }

    #[test]
    fn ink_that_goes_out_of_its_row_is_drawn_where_the_row_does_not_show() {
        if !crate::text::TextSystem::new().has_fonts() {
            return;
        }
        // Rows half as high as what is on them: ink of more of them shows
        // than there are rows in view.
        let tight = Font::new(40.0).line_height(20.0);
        let window = Fit::Window(200.0, 100.0);
        let plain = TextPaint::new(Color::WHITE);
        let (_, showing) = long_text(window, &tight, &plain, -10_000.0);
        assert!(showing > 50, "{showing}");
        // A row above the window whose shadow falls in it.
        let font = Font::new(14.0).line_height(20.0);
        let shadow = plain
            .clone()
            .shadow(TextShadow::new(0.0, 60.0, Color::WHITE));
        let (with, _) = long_text(window, &font, &shadow, -10_000.0);
        let (without, _) = long_text(window, &font, &plain, -10_000.0);
        assert!(with / 2 >= without + 30, "{with} against {without}");
    }

    /// How many glyphs of `buf`, its top left corner at `at`, are painted on
    /// a canvas that cuts them off at `clip`, and how many of them show there.
    fn clipped(buf: TextBuffer, at: (f32, f32), clip: Rect) -> (usize, usize) {
        let view = canvas(move |cx| {
            cx.clip(clip, 0.0, |cx| {
                cx.text(&buf, at, &[TextPaint::new(Color::WHITE)], false);
            });
        })
        .size(400.0, 200.0);
        let mut ts = crate::text::TextSystem::new();
        let mut im = crate::image::Images::new(crate::dispatch::Waker::new().unwrap());
        let frame = Ui::new(view).frame(Fit::Window(400.0, 200.0), 1.0, &mut ts, &mut im);
        let glyphs = frame.instances.iter();
        let glyphs = glyphs.filter(|i| i.params[0] == gpu::KIND_GLYPH);
        let showing = glyphs.clone().filter(|i| {
            let [x, y, w, h] = i.rect;
            Rect::new(x, y, w, h).intersects(&clip)
        });
        (glyphs.count(), showing.count())
    }

    #[test]
    fn text_whose_ink_comes_into_a_clip_is_drawn_though_its_rows_do_not() {
        if !crate::text::TextSystem::new().has_fonts() {
            return;
        }
        let tight = TextBuffer::plain("gjpqy", Font::new(40.0).line_height(4.0));
        // Its one row ends 5 above the clip, or begins 5 below it.
        let (_, above) = clipped(
            tight.clone(),
            (10.0, 41.0),
            Rect::new(0.0, 50.0, 400.0, 100.0),
        );
        assert!(above > 0);
        let (_, below) = clipped(
            tight.clone(),
            (10.0, 55.0),
            Rect::new(0.0, 0.0, 400.0, 50.0),
        );
        assert!(below > 0);
        // Not what is nowhere near it.
        let far = clipped(tight, (10.0, 0.0), Rect::new(0.0, 150.0, 400.0, 50.0));
        assert_eq!(far, (0, 0));
    }

    #[test]
    fn text_out_of_a_clip_is_left_out_but_for_its_shadow() {
        let buf = TextBuffer::plain("word", Font::new(14.0).line_height(20.0));
        // Its row ends 80 above the clip.
        let kept = |paint: TextPaint| {
            let of = recorded(|cx| {
                cx.clip(Rect::new(0.0, 100.0, 400.0, 50.0), 0.0, |cx| {
                    cx.text(&buf, (0.0, 0.0), &[paint], false);
                })
            });
            of.ops.len()
        };
        let plain = TextPaint::new(Color::WHITE);
        assert_eq!(kept(plain.clone()), 0);
        let shadow = |y| plain.clone().shadow(TextShadow::new(0.0, y, Color::WHITE));
        assert_eq!(kept(shadow(20.0)), 0);
        assert_eq!(kept(shadow(90.0)), 1);
        // Of several, the one that reaches farthest.
        let near = TextShadow::new(0.0, 20.0, Color::WHITE);
        let far = TextShadow::new(0.0, 90.0, Color::WHITE);
        assert_eq!(kept(plain.clone().shadows([near, far])), 1);
    }

    #[test]
    fn text_is_drawn_where_alignment_puts_it() {
        if !crate::text::TextSystem::new().has_fonts() {
            return;
        }
        let set = |text: &str, align, wrap| {
            let options = crate::TextOptions {
                align,
                wrap,
                ..Default::default()
            };
            let run = crate::TextRun::text(text, Font::new(14.0));
            TextBuffer::shaped(&[run], options, Some(300.0))
        };
        use crate::style::TextAlign::{Center, End, Start};
        // Where it is, which is not where its box begins.
        let middle = Rect::new(140.0, 0.0, 40.0, 50.0);
        let end = Rect::new(270.0, 0.0, 30.0, 50.0);
        assert!(clipped(set("word", Center, true), (10.0, 0.0), middle).1 > 0);
        assert!(clipped(set("word", End, true), (0.0, 0.0), end).1 > 0);
        assert!(clipped(set("שלום", Start, true), (0.0, 0.0), end).1 > 0);
        // A line too long for its box goes out of it at the start, written
        // right to left.
        let long = set(&"שלום ".repeat(30), Start, false);
        let left = Rect::new(0.0, 0.0, 60.0, 50.0);
        assert!(clipped(long, (100.0, 0.0), left).1 > 0);
    }

    /// What a frame paints of a canvas drawn by `paint`, at `scale`, in an
    /// element as faint as `opacity`, and the parts those name.
    fn painted(
        scale: f32,
        opacity: f32,
        paint: impl Fn(&mut Canvas) + 'static,
    ) -> (Vec<gpu::Instance>, Vec<[f32; 4]>) {
        let view = canvas(paint).size(400.0, 300.0).opacity(opacity);
        let mut ts = crate::text::TextSystem::new();
        let mut im = crate::image::Images::new(crate::dispatch::Waker::new().unwrap());
        let mut ui = Ui::new(view);
        let frame = ui.frame(Fit::Window(400.0, 300.0), scale, &mut ts, &mut im);
        (frame.instances, frame.parts)
    }

    /// Where what is painted is from the first thing that is, in physical
    /// pixels: the sides of each, and of what cuts it off.
    fn apart(instances: &[gpu::Instance]) -> Vec<[i32; 4]> {
        let [x, y, ..] = instances[0].rect;
        let from = |r: [f32; 4]| {
            let [l, t, w, h] = [r[0] - x, r[1] - y, r[2], r[3]];
            [l, t, w, h].map(|v| (v * 16.0).round() as i32)
        };
        let of = |i: &gpu::Instance| [from(i.rect), from(i.round_clip)];
        instances.iter().flat_map(of).collect()
    }

    #[test]
    fn what_is_moved_keeps_together() {
        if !crate::text::TextSystem::new().has_fonts() {
            return;
        }
        let buf = TextBuffer::plain("word", Font::new(15.0).line_height(21.0));
        for scale in [1.0, 1.25, 1.5, 1.75, 4.0 / 3.0, 2.0] {
            // Every half pixel there is round what falls between two.
            for at in [0.0, 1.0, 2.0, 3.0, 0.4, 0.5, 7.3, 10.2] {
                let draw = |by: f32, deep: f32, far: f32| {
                    let buf = buf.clone();
                    let (instances, _) = painted(scale, 1.0, move |cx| {
                        cx.offset((by * 0.7, by - far), |cx| {
                            cx.offset((0.0, far + deep), |cx| {
                                let y = 60.0 + at - deep.round();
                                cx.clip(Rect::new(at, y, 300.0, 90.0), 4.0, |cx| {
                                    cx.fill(Rect::new(at, y, 40.0, 20.0), 0.0, Color::WHITE);
                                    cx.line((at, y + 21.0), (50.0, y + 21.0), 1.0, Color::WHITE);
                                    cx.text(&buf, (at + 5.0, y), &[Color::WHITE.into()], false);
                                    cx.stroke(
                                        Rect::new(at, y + 3.0, 9.0, 9.0),
                                        2.0,
                                        1.0,
                                        Color::WHITE,
                                    );
                                });
                            });
                        });
                    });
                    apart(&instances)
                };
                // A little way in, and far down a long document.
                for (deep, far) in [(0.0, 0.0), (13.7, 0.0), (-8.5, 0.0), (3.0, 1_000_003.0)] {
                    let still = draw(0.0, deep, far);
                    assert!(still.len() > 8);
                    for i in 1..16 {
                        let by = i as f32 * 1.37 - 11.0;
                        assert_eq!(draw(by, deep, far), still, "{scale} {at} {by} {deep} {far}");
                    }
                }
            }
        }
    }

    /// One of everything, `at` from where the coordinates are from.
    fn everything(buf: &TextBuffer, image: &Image) -> impl Fn(&mut Canvas, Vec2) + use<> {
        let (buf, image) = (buf.clone(), image.clone());
        move |cx, at| {
            let r = |x, y, w, h| Rect::new(x, y, w, h).moved(at);
            let look = Look::default()
                .background(Color::rgba(0.2, 0.4, 0.6, 0.8))
                .border_color(Color::WHITE)
                .opacity(0.5)
                .shadow(Shadow::new(1.0, 2.0, 6.0, Color::BLACK));
            let shades = [Color::rgba(1.0, 0.0, 0.0, 0.5), Color::WHITE];
            cx.fill(
                r(4.0, 4.0, 20.0, 12.0),
                3.0,
                Color::rgba(1.0, 1.0, 1.0, 0.6),
            );
            cx.stroke(r(28.0, 4.0, 20.0, 12.0), 2.0, 1.0, Color::WHITE);
            let turned = Gradient::linear(crate::Angle::deg(30.0), shades);
            cx.gradient(r(52.0, 4.0, 20.0, 12.0), 4.0, turned);
            cx.styled_box(r(76.0, 4.0, 20.0, 12.0), 4.0, 1.0, &look);
            cx.line(
                at + Vec2::new(4.0, 20.0),
                at + Vec2::new(40.0, 20.0),
                2.0,
                Color::WHITE,
            );
            cx.line(
                at + Vec2::new(44.0, 20.0),
                at + Vec2::new(60.0, 32.0),
                2.0,
                Color::WHITE,
            );
            let paint = ImagePaint::new().opacity(0.5);
            cx.image(&image, r(64.0, 20.0, 20.0, 12.0), paint);
            let paint = TextPaint::new(Color::rgba(0.0, 1.0, 0.0, 0.5)).underline(true);
            let shadow = TextShadow::new(1.0, 1.0, Color::rgba(0.0, 0.0, 1.0, 0.5));
            cx.text(
                &buf,
                at + Vec2::new(4.0, 36.0),
                &[paint.shadow(shadow)],
                false,
            );
            // In the color text has here.
            cx.text(&buf, at + Vec2::new(60.0, 36.0), &[], false);
        }
    }

    fn one_image() -> Image {
        let tex = crate::ExternalTexture::new();
        tex.set_rgba(1, 1, vec![255u8; 4]);
        tex.image()
    }

    /// The same, but for what is moved a little further than its offset.
    fn same(a: &[gpu::Instance], b: &[gpu::Instance]) {
        assert_eq!(a.len(), b.len());
        let all = |i: &gpu::Instance| {
            [
                i.rect,
                i.radii,
                i.fill,
                i.border_color,
                i.border,
                i.uv,
                i.params,
                i.clip,
                i.round_clip,
                i.round_clip_radii,
            ]
            .concat()
        };
        for (a, b) in a.iter().zip(b) {
            let near = all(a).iter().zip(all(b)).all(|(x, y)| (x - y).abs() < 0.02);
            assert!(near, "{a:?}\n{b:?}");
        }
    }

    #[test]
    fn an_offset_is_as_coordinates_that_much_further() {
        if !crate::text::TextSystem::new().has_fonts() {
            return;
        }
        let buf = TextBuffer::plain("word", Font::new(14.0).line_height(20.0));
        let image = one_image();
        for scale in [1.0, 1.25, 2.0] {
            let draw = everything(&buf, &image);
            let clips = [
                Rect::new(10.0, 8.0, 70.0, 40.0),
                Rect::new(0.0, 12.0, 60.0, 90.0),
            ];
            let (moved, parts) = painted(scale, 1.0, move |cx| {
                let zero = Vec2::new(0.0, 0.0);
                cx.offset((8.0, 16.0), |cx| {
                    draw(cx, zero);
                    cx.offset((20.0, 40.0), |cx| draw(cx, zero));
                    // A clip is where the offset it is in puts it, and what
                    // it cuts off is not moved out of it by those in it.
                    cx.clip(clips[0], 6.0, |cx| {
                        cx.offset((4.0, 4.0), |cx| cx.clip(clips[1], 0.0, |cx| draw(cx, zero)));
                    });
                });
            });
            let draw = everything(&buf, &image);
            let (by_hand, its_parts) = painted(scale, 1.0, move |cx| {
                draw(cx, Vec2::new(8.0, 16.0));
                draw(cx, Vec2::new(28.0, 56.0));
                cx.clip(clips[0].moved(Vec2::new(8.0, 16.0)), 6.0, |cx| {
                    cx.clip(clips[1].moved(Vec2::new(12.0, 20.0)), 0.0, |cx| {
                        draw(cx, Vec2::new(12.0, 20.0));
                    });
                });
            });
            assert!(moved.len() > 24);
            same(&moved, &by_hand);
            assert_eq!(parts.len(), its_parts.len());
        }
    }

    #[test]
    fn opacity_is_as_that_of_the_element() {
        let buf = TextBuffer::plain("word", Font::new(14.0).line_height(20.0));
        let image = one_image();
        let zero = Vec2::new(0.0, 0.0);
        let draw = everything(&buf, &image);
        let (of_element, parts) = painted(1.0, 0.25, move |cx| draw(cx, zero));
        let draw = everything(&buf, &image);
        let (own, own_parts) = painted(1.0, 1.0, move |cx| {
            cx.opacity(0.5, |cx| cx.opacity(0.5, |cx| draw(cx, zero)));
        });
        assert_eq!(own, of_element);
        assert_eq!(own_parts, parts);
        // Of what there is already, no more than all of it.
        let draw = everything(&buf, &image);
        let (over, _) = painted(1.0, 0.25, move |cx| cx.opacity(3.0, |cx| draw(cx, zero)));
        assert_eq!(over, of_element);
        // It is not for what comes after, nor is an offset or a clip.
        let draw = everything(&buf, &image);
        let (after, _) = painted(1.0, 0.25, move |cx| {
            let clip = Rect::new(0.0, 0.0, 1.0, 1.0);
            cx.opacity(0.1, |cx| {
                cx.offset((9.0, 9.0), |cx| cx.clip(clip, 2.0, |_| ()))
            });
            draw(cx, zero);
        });
        assert_eq!(after, of_element);
    }

    /// What is kept of what `paint` draws on a canvas 400 by 200.
    fn recorded(paint: impl FnOnce(&mut Canvas)) -> CanvasRecording {
        let env = CanvasEnv {
            size: Vec2::new(400.0, 200.0),
            scale: 1.25,
            focused: false,
            window_focused: false,
            hovered: false,
            tick: 0,
            fonts: 0,
        };
        let mut cx = Canvas::new(env, crate::time::now());
        paint(&mut cx);
        cx.finish()
    }

    #[test]
    fn a_clip_is_cut_off_by_what_it_is_in() {
        let (cut, _) = painted(1.0, 1.0, |cx| {
            cx.clip(Rect::new(10.0, 10.0, 50.0, 50.0), 0.0, |cx| {
                let all = Rect::new(0.0, 0.0, 400.0, 300.0);
                cx.clip(Rect::new(40.0, 0.0, 90.0, 90.0), 0.0, |cx| {
                    cx.fill(all, 0.0, Color::WHITE)
                });
            });
        });
        let clips: Vec<_> = cut.iter().map(|i| i.clip).collect();
        assert_eq!(clips, [[40.0, 10.0, 20.0, 50.0]]);
        // One out of the window has nothing drawn in it.
        let (out, _) = painted(1.0, 1.0, |cx| {
            let there = Rect::new(500.0, 10.0, 50.0, 50.0);
            cx.clip(there, 0.0, |cx| cx.fill(there, 0.0, Color::WHITE));
        });
        assert_eq!(out, []);
    }

    #[test]
    fn whether_it_shows_goes_by_where_it_is_moved() {
        let clip = Rect::new(0.0, 0.0, 100.0, 100.0);
        let there = Rect::new(10.0, 10.0, 20.0, 20.0);
        let kept = |from: Rect, by: (f32, f32)| {
            let of = recorded(|cx| {
                cx.clip(clip, 0.0, |cx| {
                    cx.offset(by, |cx| cx.fill(from, 0.0, Color::WHITE))
                })
            });
            of.ops.len()
        };
        assert_eq!(kept(there, (0.0, 0.0)), 1);
        assert_eq!(kept(there, (0.0, 120.0)), 0, "moved out");
        assert_eq!(
            kept(there.moved(Vec2::new(0.0, 5e6)), (0.0, -5e6)),
            1,
            "moved in"
        );
        // Where the canvas draws out of its box too.
        let of = recorded(|cx| cx.offset((0.0, 300.0), |cx| cx.fill(there, 0.0, Color::WHITE)));
        assert!(of.bounds.y + of.bounds.h >= 330.0, "{:?}", of.bounds);
    }

    #[test]
    fn what_is_drawn_with_no_opacity_is_not_kept() {
        let image = one_image();
        let at = Rect::new(0.0, 0.0, 10.0, 10.0);
        let of = |opacity| {
            recorded(|cx| cx.opacity(opacity, |cx| cx.image(&image, at, ImagePaint::new())))
        };
        let some = of(0.5);
        assert_eq!((some.ops.len(), some.images.len()), (1, 1));
        for none in [of(0.0), of(-1.0)] {
            assert_eq!((none.ops.len(), none.images.len()), (0, 0));
        }
        let far = recorded(|cx| {
            cx.clip(at, 0.0, |cx| {
                cx.offset((50.0, 0.0), |cx| cx.image(&image, at, ImagePaint::new()))
            })
        });
        assert_eq!(far.images.len(), 0, "nor what does not show");
    }

    #[test]
    fn clip_lines_text_and_cropped_image_emit_expected_instances_and_gc_root() {
        let img = Image::rgba(2, 2, vec![255u8; 16]);
        let img_key = img.key();
        let img_in_canvas = img.clone();
        let view = col().padding(8.0).child(
            canvas(move |cx| {
                cx.clip(Rect::new(4.0, 4.0, 80.0, 60.0), 6.0, |cx| {
                    cx.line((10.0, 12.0), (50.0, 36.0), 2.0, Color::WHITE);
                    cx.image(
                        &img_in_canvas,
                        Rect::new(10.0, 10.0, 32.0, 24.0),
                        ImagePaint::new()
                            .uv(Rect::new(0.25, 0.5, 0.5, 0.25))
                            .tint(Color::rgba(0.0, 1.0, 0.0, 1.0)),
                    );
                    let tb = TextBuffer::plain("hi", Font::new(14.0));
                    cx.text(
                        &tb,
                        (6.0, 8.0),
                        &[TextPaint::new(Color::WHITE).underline(true)],
                        true,
                    );
                });
            })
            .size(120.0, 90.0),
        );

        let s = Session::new(Shot::new(200.0, 150.0), move || view).unwrap();

        // Image drawn inside Canvas is tracked in Tree::shown_images() so GC retains its texture!
        let shown = tree::with(|t| t.shown_images());
        assert!(
            shown.contains(&img_key),
            "shown_images must retain canvas images"
        );

        // Verify custom UV crop + tint + clip on KIND_IMAGE instance, and SDF capsule part on diagonal line.
        let img_inst = s
            .frame_instances()
            .iter()
            .find(|i| i.params[0] == gpu::KIND_IMAGE)
            .expect("KIND_IMAGE instance emitted");
        assert_eq!(img_inst.uv, [0.25, 0.5, 0.75, 0.75]);
        assert_eq!(img_inst.params[2], 1.0, "tinted flag set");
        assert_eq!(img_inst.clip, [12.0, 12.0, 80.0, 60.0], "translated clip");
        assert_eq!(img_inst.round_clip, [12.0, 12.0, 80.0, 60.0]);
        drop(s);
    }
}
