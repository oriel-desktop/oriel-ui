//! Text: one `FontContext` and `LayoutContext`, shaping and line breaking
//! through parley (font fallback, BiDi), glyphs rasterized by skrifa into two
//! atlases: R8 coverage masks and premultiplied RGBA color glyphs (emoji).
//!
//! An atlas is pages, made as they are needed. When it has as many as it
//! may, the page longest undrawn is cleared for what comes next, so that a
//! program that goes through many glyphs (Chinese, several sizes) loses
//! only the ones it has not shown for longest, a page at a time.

mod atlas;
mod blur;
mod buffer;
mod colr;
mod ellipsis;
mod raster;

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub use buffer::{Buffer, CaretMetrics, InkRect, LineMetrics, PlacedInlineBox};
pub use parley::Affinity;
use parley::{
    Alignment, BaseDirection, Cluster, FontContext, FontData, FontFamily, FontFamilyName,
    FontStyle, FontWeight, GenericFamily, InlineBoxKind, Layout, LayoutContext, LineHeight,
    OverflowWrap, PositionedLayoutItem, StyleProperty, TextWrapMode, VerticalAlign,
};
use rustc_hash::FxHashMap;
use skrifa::MetadataProvider;
use skrifa::instance::{LocationRef, NormalizedCoord};

use crate::geom::{Rect, Vec2};
use crate::style::{Ellipsis, Font, TextAlign};
use atlas::Pages;
use buffer::{Paragraph, Shown};
use raster::{GlyphKey, SubpixelBin, hash_coords};

/// The character an inline box (`InlineBox`) stands at in laid-out text.
pub const OBJECT_REPLACEMENT: &str = "\u{FFFC}";

/// Width and height of a square page of the glyph atlases, in pixels.
pub const ATLAS_SIZE: u32 = 2048;
/// How many pages the mask atlas may have (a byte a pixel: 4 MB a page).
/// `shaders/common.glsl` says the same.
pub const MASK_PAGES: u32 = 8;
/// How many the color atlas may (four bytes a pixel: 16 MB a page).
pub const COLOR_PAGES: u32 = 4;

/// Cursor movement directions in laid-out text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    Previous,
    Next,
    PreviousWord,
    NextWord,
    Up,
    Down,
    Home,
    End,
}

/// A rasterized glyph's place in its atlas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlyphSlot {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// Offset of the bitmap's top-left corner from the glyph origin (y up).
    pub left: i32,
    pub top: i32,
    /// In the RGBA color atlas (emoji) rather than the coverage mask atlas.
    pub color: bool,
    /// Which page of that atlas.
    pub page: u8,
}

/// A bitmap that must be copied into an atlas before the frame is drawn.
#[derive(Debug, Clone)]
pub struct GlyphUpload {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// For the color atlas (RGBA8, 4 bytes a pixel) rather than the mask atlas (R8).
    pub color: bool,
    /// Which page of that atlas.
    pub page: u8,
    pub data: Vec<u8>,
}

/// One positioned glyph, in physical pixels.
#[derive(Debug, Clone, Copy)]
pub struct PlacedGlyph {
    pub x: f32,
    pub y: f32,
    pub slot: GlyphSlot,
    /// Which of the buffer's runs it is of (`TextSystem::buffer`).
    pub run: usize,
    /// Where its shadows begin in `PlacedText::shadows`, one for each of
    /// its run's.
    pub shadows: usize,
}

/// The glyphs of a buffer placed in physical pixels, and the shadows
/// they cast that are blurred.
#[derive(Default)]
pub struct PlacedText {
    pub glyphs: Vec<PlacedGlyph>,
    /// For each glyph, from its `shadows`, one for each shadow of its run:
    /// that shadow blurred, before it is moved, or `None` for one that is
    /// not (or too big to be), which is the glyph itself again.
    pub shadows: Vec<Option<BlurredGlyph>>,
}

impl PlacedText {
    pub fn clear(&mut self) {
        self.glyphs.clear();
        self.shadows.clear();
    }

    /// The `k`th shadow of glyph `g` blurred, if it is.
    pub fn blurred(&self, g: &PlacedGlyph, k: usize) -> Option<&BlurredGlyph> {
        self.shadows.get(g.shadows + k)?.as_ref()
    }
}

/// A glyph's blurred shadow, in physical pixels: a coverage mask bigger
/// than the glyph by the room its blur takes.
#[derive(Debug, Clone, Copy)]
pub struct BlurredGlyph {
    pub x: f32,
    pub y: f32,
    pub slot: GlyphSlot,
}

static SHARED_FONTS: OnceLock<Mutex<FontContext>> = OnceLock::new();
static FONT_GEN: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// How many times fonts were registered on this thread.
    static FONTS: Cell<u64> = const { Cell::new(0) };
}

/// A number that is another once fonts were registered on this thread, by
/// which what was shaped before is known to want shaping again.
pub(crate) fn fonts() -> u64 {
    FONTS.get()
}

fn shared_fonts() -> &'static Mutex<FontContext> {
    SHARED_FONTS.get_or_init(|| {
        let start = std::time::Instant::now();
        let mut fonts = FontContext {
            collection: fontique::Collection::new(fontique::CollectionOptions {
                shared: true,
                system_fonts: true,
            }),
            source_cache: fontique::SourceCache::new_shared(),
        };
        let count = fonts.collection.family_names().count();
        log::debug!("loaded {} font families in {:?}", count, start.elapsed());
        Mutex::new(fonts)
    })
}

/// Has the faces in `data` (a TTF, OTF or TTC file) found by their family's
/// name, as the system's are, and says how many there were. They are found
/// by name alone: a character another font lacks is not looked for in them.
///
/// What the windows of this thread show is shaped again, and their canvases
/// drawn again; a `TextBuffer` kept from before stays as it was shaped.
/// Called on another thread than the windows', it is for text shaped from
/// then on.
pub fn register_font(data: impl Into<Arc<[u8]>>) -> usize {
    let bytes: Arc<[u8]> = data.into();
    let blob = fontique::Blob::new(Arc::new(bytes));
    let mut fonts = shared_fonts().lock().unwrap_or_else(|e| e.into_inner());
    let added = fonts.collection.register_fonts(blob, None);
    let faces: usize = added.iter().map(|(_, infos)| infos.len()).sum();
    if faces > 0 {
        FONT_GEN.fetch_add(1, Ordering::Release);
        FONTS.set(FONTS.get() + 1);
    }
    faces
}

fn probe_emoji_family(fonts: &mut FontContext) -> Option<String> {
    ["Noto Color Emoji", "Twemoji", "JoyPixels"]
        .into_iter()
        .find(|name| fonts.collection.family_id(name).is_some())
        .map(str::to_owned)
}

/// Specification of an atomic inline object placed inside laid-out text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InlineBox {
    pub id: u64,
    pub width: f32,
    pub height: f32,
    /// Distance from the top of the box to the text baseline (`None` aligns the
    /// bottom edge of the box to the baseline).
    pub baseline: Option<f32>,
}

impl InlineBox {
    pub const fn new(id: u64, width: f32, height: f32) -> Self {
        Self {
            id,
            width,
            height,
            baseline: None,
        }
    }

    pub const fn baseline(mut self, baseline: f32) -> Self {
        self.baseline = Some(baseline);
        self
    }
}

/// One styled span of text or inline placeholder box fed into [`TextBuffer`].
#[derive(Debug, Clone)]
pub struct TextRun<'a> {
    pub text: &'a str,
    pub font: Font,
    pub inline: Option<InlineBox>,
}

impl<'a> TextRun<'a> {
    pub fn text(text: &'a str, font: Font) -> Self {
        Self {
            text,
            font,
            inline: None,
        }
    }

    /// Creates a single-character (`\u{FFFC}`) inline box run whose enclosing
    /// span metrics come from `font`.
    pub fn inline_box(spec: InlineBox, font: Font) -> Self {
        Self {
            text: OBJECT_REPLACEMENT,
            font,
            inline: Some(spec),
        }
    }
}

/// How a text is broken into lines and set in its box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextOptions {
    /// Broken into lines where they would be wider than its box; else
    /// each paragraph is one line.
    pub wrap: bool,
    pub align: TextAlign,
    /// Cut off where it does not fit, with "…" there; one line unless
    /// `max_lines` says more.
    pub ellipsis: Option<Ellipsis>,
    /// At most this many lines, the last cut off with "…" at its end
    /// unless `ellipsis` says where.
    pub max_lines: Option<usize>,
    /// Every line is as high as one of the first run's font alone, and has
    /// its letters where that has them, whatever else is on it. Otherwise
    /// what is of another font makes a line higher, if only by a little:
    /// the letters of the two are elsewhere between their lines, though
    /// those be as high. An inline box higher than a line still does. The
    /// first run may have no text, and only say what lines are to be.
    pub even_lines: bool,
}

impl Default for TextOptions {
    fn default() -> Self {
        Self {
            wrap: true,
            align: TextAlign::Start,
            ellipsis: None,
            max_lines: None,
            even_lines: false,
        }
    }
}

impl TextOptions {
    /// One that is as wide as its lines, as an input is.
    pub(crate) fn plain(wrap: bool) -> Self {
        Self {
            wrap,
            ..Self::default()
        }
    }

    /// Where it is cut off, and after how many lines; `None` if it is not.
    fn cut(&self) -> Option<(Ellipsis, usize)> {
        if self.ellipsis.is_none() && self.max_lines.is_none() {
            return None;
        }
        let at = self.ellipsis.unwrap_or(Ellipsis::End);
        Some((at, self.max_lines.unwrap_or(1).max(1)))
    }

    /// Broken into more than one line where it does not fit. Text cut off
    /// after one line is not: it is cut where it stops fitting, in the
    /// middle of a word if need be, as one line.
    fn breaks(&self) -> bool {
        self.wrap && self.cut().is_none_or(|(_, lines)| lines > 1)
    }

    /// How big it is depends on how wide a box it is given: it is measured
    /// against the room there is.
    pub(crate) fn shrinks(&self) -> bool {
        self.breaks() || self.cut().is_some()
    }

    /// It is laid out at its box's width to be drawn, which alignment needs
    /// as well as breaking and cutting.
    pub(crate) fn fills(&self) -> bool {
        self.shrinks() || self.align != TextAlign::Start
    }

    fn alignment(&self) -> Alignment {
        match self.align {
            TextAlign::Start => Alignment::Start,
            TextAlign::Center => Alignment::Center,
            TextAlign::End => Alignment::End,
            TextAlign::Justify => Alignment::Justify,
        }
    }
}

/// Shaped and line-broken rich text that can be measured, hit-tested, queried
/// for inline boxes and glyph-hugging rectangles, and drawn onto a [`crate::Canvas`].
///
/// Cloning a `TextBuffer` shares the underlying shaped paragraphs via `Rc`
/// until [`Self::lay`] mutates its line-break width.
#[derive(Clone)]
pub struct TextBuffer {
    buf: Rc<Buffer>,
    size: Vec2,
    laid_width: Option<Option<f32>>,
}

impl std::fmt::Debug for TextBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextBuffer")
            .field("text", &self.buf.text)
            .field("runs", &self.buf.runs.len())
            .field("boxes", &self.buf.boxes.len())
            .field("size", &self.size)
            .finish()
    }
}

thread_local! {
    static SHAPER: RefCell<Shaper> = RefCell::new(Shaper::new());
}

impl TextBuffer {
    /// Shapes `runs` with `options` and breaks lines at unbounded width (`None`).
    /// Call [`Self::lay`] (or [`Self::shaped`]) to break lines at a target width.
    pub fn new(runs: &[TextRun<'_>], options: TextOptions) -> Self {
        Self::shaped(runs, options, None)
    }

    /// Shapes `runs` with `options` and breaks lines for `width` in one step.
    pub fn shaped(runs: &[TextRun<'_>], options: TextOptions, width: Option<f32>) -> Self {
        SHAPER.with_borrow_mut(|shaper| {
            let mut buf = shaper.buffer_runs(runs, options);
            let (w, h) = shaper.layout(&mut buf, width);
            Self {
                buf: Rc::new(buf),
                size: Vec2::new(w, h),
                laid_width: Some(width),
            }
        })
    }

    /// Shapes a single plain-text run with default wrapping options.
    pub fn plain(text: &str, font: Font) -> Self {
        Self::new(&[TextRun::text(text, font)], TextOptions::default())
    }

    /// Re-breaks lines for `width` (`None` leaves lines unbroken except at `\n`)
    /// without re-shaping paragraphs, returning the resulting logical size.
    pub fn lay(&mut self, width: Option<f32>) -> Vec2 {
        if self.laid_width == Some(width) {
            return self.size;
        }
        let buf = Rc::make_mut(&mut self.buf);
        let (w, h) = SHAPER.with_borrow_mut(|shaper| shaper.layout(buf, width));
        self.size = Vec2::new(w, h);
        self.laid_width = Some(width);
        self.size
    }

    /// Logical bounding size of the laid-out text.
    pub fn size(&self) -> Vec2 {
        self.size
    }

    /// Width passed to the most recent [`Self::lay`] or [`Self::shaped`] call.
    pub fn width(&self) -> Option<f32> {
        self.buf.width
    }

    /// Full UTF-8 text of the buffer (inline boxes appear as [`OBJECT_REPLACEMENT`]).
    pub fn text(&self) -> &str {
        &self.buf.text
    }

    /// Number of runs in the buffer.
    pub fn run_count(&self) -> usize {
        self.buf.runs.len()
    }

    /// Metrics of each visible visual row.
    pub fn lines(&self) -> Vec<LineMetrics> {
        self.buf.line_metrics()
    }

    /// Positioned inline boxes across visible rows.
    pub fn inline_boxes(&self) -> Vec<PlacedInlineBox> {
        self.buf.inline_boxes()
    }

    /// Line-height selection rectangles covering byte `range`.
    pub fn selection_rects(&self, range: Range<usize>) -> Vec<Rect> {
        self.buf
            .selection_spans(range)
            .into_iter()
            .map(|[x, y, w, h]| Rect { x, y, w, h })
            .collect()
    }

    /// Glyph-hugging ink rectangles (ascent + descent, excluding line leading)
    /// covering byte `range`, suitable for inline highlight pills and underlines.
    pub fn ink_rects(&self, range: Range<usize>) -> Vec<InkRect> {
        self.buf.ink_rects(range)
    }

    /// Per-run bounding boxes across visible lines (`(run_index, rect)`).
    pub fn run_boxes(&self) -> Vec<(usize, Rect)> {
        TextSystem::run_boxes(&self.buf)
    }

    /// Caret placement and typographic baseline metrics at byte `offset`.
    pub fn caret(&self, offset: usize, affinity: Affinity, empty_x: f32) -> CaretMetrics {
        let lh = font_line_height(&self.buf.runs[0].font);
        self.buf
            .caret_metrics(offset.min(self.buf.text.len()), affinity, lh, empty_x)
    }

    /// Nearest byte offset and cursor affinity to `pos` (in buffer-local logical pixels).
    pub fn hit(&self, pos: impl Into<Vec2>) -> (usize, Affinity) {
        let p = pos.into();
        self.buf.hit(p.x, p.y)
    }

    /// Byte range of the word (or whitespace/punctuation run) under `(offset, affinity)`.
    pub fn word_at(&self, offset: usize, affinity: Affinity) -> Range<usize> {
        self.buf.word_at(offset.min(self.buf.text.len()), affinity)
    }

    /// Moves a cursor at `(offset, affinity)` by `motion`, returning
    /// `(new_offset, new_affinity, next_goal_x)`.
    pub fn motion(
        &self,
        offset: usize,
        affinity: Affinity,
        goal_x: Option<f32>,
        motion: Motion,
    ) -> Option<(usize, Affinity, Option<f32>)> {
        self.buf
            .motion(offset.min(self.buf.text.len()), affinity, goal_x, motion)
    }

    /// What its ink is in, from its top left corner: as far as the width it
    /// was laid out for, in which alignment puts its lines anywhere, and as
    /// far to the left again as they are wider than that, as those written
    /// right to left go out of it there; and out of its rows by as much as a
    /// font's size.
    pub(crate) fn ink(&self) -> Rect {
        let over = self.width().map_or(0.0, |w| (self.size.x - w).max(0.0));
        let right = self.width().map_or(self.size.x, |w| w.max(self.size.x));
        Rect::new(-over, 0.0, over + right, self.size.y).grown(self.buf.largest())
    }

    pub(crate) fn raw_rc(&self) -> Rc<Buffer> {
        Rc::clone(&self.buf)
    }
}

pub(crate) struct Shaper {
    fonts: FontContext,
    layout_ctx: LayoutContext<usize>,
    emoji_family: Option<String>,
    font_gen: u64,
    #[cfg(test)]
    has_fonts: bool,
}

impl Shaper {
    pub fn new() -> Self {
        let font_gen = FONT_GEN.load(Ordering::Acquire);
        let mut fonts = shared_fonts()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        #[cfg(test)]
        let has_fonts = fonts.collection.family_names().next().is_some();
        let emoji_family = probe_emoji_family(&mut fonts);
        Self {
            fonts,
            layout_ctx: LayoutContext::new(),
            emoji_family,
            font_gen,
            #[cfg(test)]
            has_fonts,
        }
    }

    fn sync_fonts(&mut self) {
        let cur = FONT_GEN.load(Ordering::Acquire);
        if self.font_gen != cur {
            self.fonts = shared_fonts()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            #[cfg(test)]
            {
                self.has_fonts = self.fonts.collection.family_names().next().is_some();
            }
            self.emoji_family = probe_emoji_family(&mut self.fonts);
            self.font_gen = cur;
        }
    }

    pub fn buffer(&mut self, runs: &[(&str, &Font)], layout: TextOptions) -> Buffer {
        let mapped: Vec<TextRun<'_>> = runs
            .iter()
            .map(|&(text, font)| TextRun {
                text,
                font: font.clone(),
                inline: None,
            })
            .collect();
        self.buffer_runs(&mapped, layout)
    }

    pub fn buffer_runs(&mut self, runs: &[TextRun<'_>], layout: TextOptions) -> Buffer {
        self.sync_fonts();
        let mut text = String::new();
        let mut pieces = Vec::with_capacity(runs.len().max(1));
        let mut boxes: Vec<(usize, InlineBox)> = Vec::new();
        for (run, r) in runs.iter().enumerate() {
            let start = text.len();
            if let Some(spec) = r.inline {
                let clean = InlineBox {
                    id: spec.id,
                    width: spec.width.max(0.0),
                    height: spec.height.max(0.0),
                    baseline: spec.baseline,
                };
                boxes.push((start, clean));
                text.push_str(OBJECT_REPLACEMENT);
            } else {
                text.push_str(r.text);
            }
            pieces.push(Piece {
                range: start..text.len(),
                font: r.font.clone(),
                run,
            });
        }
        if pieces.is_empty() {
            pieces.push(Piece {
                range: 0..0,
                font: Font::default(),
                run: 0,
            });
        }
        // Each paragraph with the line break it ends with; text that ends
        // with one goes on after it in the same. One with no letters goes
        // the way the one before it does.
        let mut start = 0;
        let mut paragraphs: Vec<Paragraph> = Vec::new();
        for paragraph in text.split_inclusive('\n') {
            let range = start..start + paragraph.len();
            start = range.end;
            let way = match paragraphs.last() {
                Some(p) if !paragraph.contains(char::is_alphabetic) && p.layout.is_rtl() => {
                    BaseDirection::Rtl
                }
                _ => BaseDirection::Auto,
            };
            let shaped = self.shape(&text, range.clone(), &pieces, &boxes, layout, way);
            paragraphs.push(Paragraph::new(range, shaped));
        }
        if paragraphs.is_empty() {
            let empty = self.shape("", 0..0, &pieces, &boxes, layout, BaseDirection::Auto);
            paragraphs.push(Paragraph::new(0..0, empty));
        }
        Buffer {
            text,
            runs: pieces,
            boxes,
            cfg: layout,
            paragraphs,
            cut: None,
            dots: FxHashMap::default(),
            width: None,
        }
    }

    /// Shapes what of `text` is in `range`, `text` being `pieces` one after
    /// another. The first of them is what an empty line is as high as, and
    /// every line at least. If `options` say it breaks, it may be broken into
    /// lines other than at a `\n`.
    fn shape(
        &mut self,
        text: &str,
        range: Range<usize>,
        pieces: &[Piece],
        boxes: &[(usize, InlineBox)],
        options: TextOptions,
        way: BaseDirection,
    ) -> Layout<usize> {
        crate::counts::add(|c| c.shaped += 1);
        let text = &text[range.clone()];
        let mut builder = self
            .layout_ctx
            .ranged_builder(&mut self.fonts, text, 1.0, false);

        builder.set_base_direction(way);

        let base = &pieces[0];
        for property in properties(&base.font, base.run) {
            builder.push_default(property);
        }
        let mode = match options.breaks() {
            true => TextWrapMode::Wrap,
            false => TextWrapMode::NoWrap,
        };
        builder.push_default(StyleProperty::TextWrapMode(mode));
        builder.push_default(StyleProperty::OverflowWrap(OverflowWrap::Anywhere));

        // What is of no height makes no line higher: each is then as high as
        // the base is.
        let flat = || StyleProperty::LineHeight(LineHeight::Absolute(0.0));

        let first = pieces.partition_point(|p| p.range.end <= range.start);
        for piece in &pieces[first..] {
            if piece.range.start >= range.end {
                break;
            }
            // Where it is in what is shaped.
            let at = piece.range.start.max(range.start) - range.start
                ..piece.range.end.min(range.end) - range.start;
            if at.is_empty() {
                continue;
            }
            // Text is as the base is unless told otherwise.
            if piece.run != base.run {
                for property in properties(&piece.font, piece.run) {
                    builder.push(property, at.clone());
                }
                if options.even_lines {
                    builder.push(flat(), at.clone());
                }
            }
            // Emoji sequences use the color emoji font even when the text's
            // own has (monochrome) glyphs for them.
            let Some(emoji_family) = self.emoji_family.as_deref() else {
                continue;
            };
            for (sub, emoji) in emoji_segments(&text[at.clone()]) {
                if emoji {
                    let families = [
                        FontFamilyName::Named(Cow::Borrowed(emoji_family)),
                        font_family(piece.font.family.as_deref()),
                    ];
                    let sub = at.start + sub.start..at.start + sub.end;
                    builder.push(
                        StyleProperty::FontFamily(FontFamily::List(Cow::Borrowed(&families))),
                        sub.clone(),
                    );
                    if options.even_lines {
                        builder.push(flat(), sub);
                    }
                }
            }
        }

        let first_box = boxes.partition_point(|&(idx, _)| idx < range.start);
        for (offset_in_slice, &(idx, spec)) in boxes[first_box..].iter().enumerate() {
            if idx >= range.end {
                break;
            }
            let box_id = (first_box + offset_in_slice) as u64;
            builder.push_inline_box(parley::InlineBox {
                id: box_id,
                kind: InlineBoxKind::InFlow,
                index: idx - range.start,
                width: spec.width,
                height: spec.height,
                baseline: spec.baseline,
                vertical_align: VerticalAlign::BASELINE,
            });
        }

        builder.build(text)
    }

    /// Lays the buffer out for `width` (None: as wide as its lines) and
    /// returns its size in logical pixels: as wide as its widest line,
    /// wherever alignment puts it.
    pub fn layout(&mut self, buffer: &mut Buffer, width: Option<f32>) -> (f32, f32) {
        self.sync_fonts();
        let (mut w, mut h) = buffer.break_lines(width);
        if let (Some(width), Some((at, most))) = (width, buffer.cfg.cut()) {
            let inked = |m: &parley::LineMetrics| m.advance - m.hanging_advance;
            let width = width.max(0.0);
            let row = most.min(buffer.rows()) - 1;
            let over = buffer.rows() > most
                || buffer.line_at_row(row).is_some_and(|(p, line)| {
                    let line = buffer.paragraphs[p].layout.get(line);
                    line.is_some_and(|l| inked(l.metrics()) > width + 0.05)
                });
            if over {
                let cut = self.cut(buffer, at, row, width);
                let rows = buffer.shown().take(row);
                w = rows
                    .map(|s| inked(s.line.metrics()))
                    .fold(cut.width, f32::max);
                h = cut.top + cut.height;
                buffer.cut = Some(cut);
            }
        }
        (w.ceil(), h.ceil())
    }
}

/// A stretch of a text in one font, and which run it is of.
#[derive(Debug, Clone)]
struct Piece {
    range: Range<usize>,
    font: Font,
    run: usize,
}

/// An atlas has no room left that this frame does not draw from; the
/// atlases must be cleared and the frame painted again.
#[derive(Debug)]
pub struct AtlasFull;

pub struct TextSystem {
    shaper: Shaper,
    raster: raster::Rasterizer,
    masks: Pages,
    colors: Pages,
    /// Which frame is being painted (`next_frame`), by which the pages
    /// know when they were last drawn from.
    frame: u64,
    /// Looked up for every glyph of every frame: a fast hash pays off.
    glyphs: FxHashMap<GlyphKey, Option<GlyphSlot>>,
    uploads: Vec<GlyphUpload>,
    /// The atlases were cleared since uploads were last taken.
    reset: bool,
    /// The pages (of the color atlas or not) cleared since then.
    evicted: Vec<(bool, u8)>,
    /// The files of the faces anything here is kept of. A font put away when
    /// not used for a while is another once it is read again (its id is),
    /// and what was kept of it is of no use: these are not put away.
    faces: FxHashMap<u64, FontData>,
    /// Where each face (at variation coordinates) puts its lines, once asked.
    lines: FxHashMap<(u64, u32, u64), StrokeMetrics>,
}

impl Default for TextSystem {
    fn default() -> Self {
        Self::new()
    }
}

fn is_emoji_base(c: char) -> bool {
    matches!(c as u32,
        0x1F000..=0x1FAFF   // pictographs, emoticons, transport, supplemental symbols, flags
        | 0x2600..=0x27BF   // misc symbols, dingbats
        | 0x2B00..=0x2BFF   // arrows and stars (⭐)
        | 0x2300..=0x23FF   // technical (⌚ ⏰)
        | 0x3030 | 0x303D | 0x3297 | 0x3299 | 0x00A9 | 0x00AE | 0x2122)
}

/// Characters that continue an emoji sequence.
fn is_emoji_joiner(c: char) -> bool {
    matches!(c as u32,
        0x200D              // zero width joiner
        | 0xFE0F            // emoji presentation selector
        | 0x20E3            // combining keycap
        | 0x1F3FB..=0x1F3FF // skin tone modifiers
        | 0xE0020..=0xE007F) // tag characters (subdivision flags)
}

/// Splits text into (byte range, is emoji) segments.
fn emoji_segments(text: &str) -> Vec<(Range<usize>, bool)> {
    let mut out: Vec<(Range<usize>, bool)> = Vec::new();
    let mut prev_emoji = false;
    for (i, c) in text.char_indices() {
        let emoji = is_emoji_base(c) || (prev_emoji && is_emoji_joiner(c));
        let end = i + c.len_utf8();
        match out.last_mut() {
            Some((r, e)) if *e == emoji => r.end = end,
            _ => out.push((i..end, emoji)),
        }
        prev_emoji = emoji;
    }
    out
}

/// Where a run's lines go along one stretch of a line it covers, in
/// logical pixels from the buffer's top-left corner: how far across, the
/// baseline, and for each line how far its top is above the baseline and
/// how thick it is, as the font says.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stroke {
    pub run: usize,
    pub x: f32,
    pub w: f32,
    pub baseline: f32,
    pub under: (f32, f32),
    pub through: (f32, f32),
}

/// Where a face puts its lines, in ems: the top of each above the baseline
/// (below it, negative), and how thick it is.
#[derive(Debug, Clone, Copy)]
struct StrokeMetrics {
    under: (f32, f32),
    through: (f32, f32),
}

impl Default for StrokeMetrics {
    /// What most fonts say, for one that says nothing.
    fn default() -> Self {
        Self {
            under: (-0.1, 0.06),
            through: (0.3, 0.06),
        }
    }
}

fn font_family(name: Option<&str>) -> FontFamilyName<'_> {
    match name {
        None | Some("sans-serif") => FontFamilyName::Generic(GenericFamily::SansSerif),
        Some("serif") => FontFamilyName::Generic(GenericFamily::Serif),
        Some("monospace") => FontFamilyName::Generic(GenericFamily::Monospace),
        Some(named) => FontFamilyName::Named(Cow::Borrowed(named)),
    }
}

fn font_line_height(font: &Font) -> f32 {
    let size = font.size.max(1.0);
    font.line_height.unwrap_or(size * 1.25).max(1.0)
}

fn font_style(font: &Font) -> FontStyle {
    if font.italic {
        FontStyle::Italic
    } else {
        FontStyle::Normal
    }
}

/// What text in `font`, of run `run`, is shaped with.
fn properties(font: &Font, run: usize) -> [StyleProperty<'_, usize>; 6] {
    let family = font_family(font.family.as_deref());
    [
        StyleProperty::Brush(run),
        StyleProperty::FontFamily(FontFamily::Single(family)),
        StyleProperty::FontSize(font.size.max(1.0)),
        StyleProperty::LineHeight(LineHeight::Absolute(font_line_height(font))),
        StyleProperty::FontWeight(FontWeight::new(font.weight as f32)),
        StyleProperty::FontStyle(font_style(font)),
    ]
}

impl TextSystem {
    pub fn new() -> Self {
        Self {
            shaper: Shaper::new(),
            raster: raster::Rasterizer::default(),
            masks: Pages::new(MASK_PAGES as usize, ATLAS_SIZE),
            colors: Pages::new(COLOR_PAGES as usize, ATLAS_SIZE),
            frame: 0,
            glyphs: FxHashMap::default(),
            uploads: Vec::new(),
            faces: FxHashMap::default(),
            lines: FxHashMap::default(),
            reset: false,
            evicted: Vec::new(),
        }
    }

    /// A buffer holding `runs` one after another, each a text in its font,
    /// set as `layout` says: lines are broken at word (or, failing that,
    /// glyph) boundaries, and are as high as the highest run on them. The
    /// first run's font is the buffer's, which an empty line takes; there
    /// must be one. Each glyph is told which run it is of (`PlacedGlyph::run`).
    pub fn buffer(&mut self, runs: &[(&str, &Font)], layout: TextOptions) -> Buffer {
        self.shaper.buffer(runs, layout)
    }

    /// Lays the buffer out for `width` (None: as wide as its lines) and
    /// returns its size in logical pixels: as wide as its widest line,
    /// wherever alignment puts it.
    pub fn layout(&mut self, buffer: &mut Buffer, width: Option<f32>) -> (f32, f32) {
        self.shaper.layout(buffer, width)
    }

    /// The glyphs of a laid-out buffer whose top-left corner is at `origin`
    /// (logical pixels), rasterized for `scale` and placed in physical pixels.
    #[cfg(test)]
    pub fn glyphs(
        &mut self,
        buffer: &Buffer,
        origin: (f32, f32),
        scale: f32,
        out: &mut Vec<PlacedGlyph>,
    ) -> Result<(), AtlasFull> {
        let mut placed = PlacedText {
            glyphs: std::mem::take(out),
            shadows: Vec::new(),
        };
        let r = self.glyphs_with_motion(
            buffer,
            origin,
            scale,
            false,
            buffer::ALL,
            |_| [],
            &mut placed,
        );
        *out = placed.glyphs;
        r
    }

    /// Like [`Self::glyphs`], with subpixel motion stabilization when `moving`
    /// is `true`: glyph rasterization bins and relative pixel offsets are
    /// computed in buffer-local coordinates and translated by `origin * scale`,
    /// keeping inter-glyph spacing invariant during smooth scrolling. Only
    /// the glyphs of the rows in `rows` (in the buffer's coordinates) are
    /// placed, and rasterized if they were not. With each glyph come its
    /// run's shadows blurred, as `blur` says: for each shadow of a run, the
    /// standard deviation of its blur in physical pixels
    /// (`TextShadow::sigma`), 0 for one not blurred.
    #[allow(clippy::too_many_arguments)]
    pub fn glyphs_with_motion<B: IntoIterator<Item = f32>>(
        &mut self,
        buffer: &Buffer,
        origin: (f32, f32),
        scale: f32,
        moving: bool,
        rows: Range<f32>,
        blur: impl Fn(usize) -> B,
        out: &mut PlacedText,
    ) -> Result<(), AtlasFull> {
        let ox = origin.0 * scale;
        let oy = origin.1 * scale;
        let mut sigmas = Vec::new();
        for s in buffer.shown_in(rows) {
            for item in s.line.items() {
                let PositionedLayoutItem::GlyphRun(gr) = item else {
                    continue;
                };
                let run_id = gr.style().brush;
                let run = gr.run();
                let font = run.font();
                let font_id = font.data.id();
                let font_index = font.index;
                let size_bits = (run.font_size() * scale).to_bits();
                let coords = run.normalized_coords();
                let coords_hash = hash_coords(coords);
                let skew = run.synthesis().skew().map_or(0, |s| s as i8);
                sigmas.clear();
                sigmas.extend(blur(run_id));

                for g in gr.positioned_glyphs() {
                    let (base_x, base_y, x_bin) = if moving {
                        let rel_x = (s.dx + g.x) * scale;
                        let rel_y = (s.dy + g.y) * scale;
                        let (gx, x_bin) = SubpixelBin::split(rel_x);
                        let gy = rel_y.round() as i32;
                        (ox + gx as f32, oy + gy as f32, x_bin)
                    } else {
                        let px = ox + (s.dx + g.x) * scale;
                        let py = oy + (s.dy + g.y) * scale;
                        let (gx, x_bin) = SubpixelBin::split(px);
                        // Hinted up and down, a glyph is sharp on whole pixels only.
                        let gy = py.round() as i32;
                        (gx as f32, gy as f32, x_bin)
                    };
                    let key = GlyphKey {
                        font_id,
                        font_index,
                        glyph_id: g.id,
                        size_bits,
                        coords_hash,
                        x_bin,
                        skew,
                        blur: 0,
                    };
                    let bits = || coords.iter().map(|c| c.to_bits());
                    let Some(slot) = self.slot(font, bits(), key)? else {
                        continue;
                    };
                    let shadows = out.shadows.len();
                    for &sigma in &sigmas {
                        if sigma <= 0.0 {
                            out.shadows.push(None);
                            continue;
                        }
                        // Blurred, a quarter of a pixel is not seen: the
                        // shadow is on the whole pixel nearest, made once
                        // for all four. Those blurred alike are one.
                        let key = GlyphKey {
                            x_bin: SubpixelBin::Zero,
                            blur: (sigma * 4.0).round() as u16,
                            ..key
                        };
                        let x = base_x + x_bin.as_float().round();
                        let blurred = self.slot(font, bits(), key)?.map(|slot| BlurredGlyph {
                            x: x + slot.left as f32,
                            y: base_y - slot.top as f32,
                            slot,
                        });
                        out.shadows.push(blurred);
                    }
                    out.glyphs.push(PlacedGlyph {
                        x: base_x + slot.left as f32,
                        y: base_y - slot.top as f32,
                        slot,
                        run: run_id,
                        shadows,
                    });
                }
            }
        }
        Ok(())
    }

    /// Where each run's glyphs are in a laid-out buffer: a box for each
    /// stretch of a line one covers, from the buffer's top-left corner, as
    /// high as the line, but for the blanks the line ends with. A run cut
    /// off altogether has none.
    pub fn run_boxes(buffer: &Buffer) -> Vec<(usize, crate::geom::Rect)> {
        let mut out: Vec<(usize, crate::geom::Rect)> = Vec::new();
        let mut last = None;
        for s in buffer.shown() {
            for item in inked_clusters(&s) {
                match out.last_mut() {
                    Some((_, b)) if last == Some((s.row, item.brush)) => {
                        let right = (b.x + b.w).max(item.x + item.w);
                        b.x = b.x.min(item.x);
                        b.w = right - b.x;
                    }
                    _ => out.push((
                        item.brush,
                        crate::geom::Rect {
                            x: item.x,
                            y: s.top,
                            w: item.w,
                            h: s.height,
                        },
                    )),
                }
                last = Some((s.row, item.brush));
            }
        }
        out
    }

    /// Where the lines of the runs `wanted` go in a laid-out buffer, on its
    /// rows in `rows`: one for each stretch of a line a run covers, from the
    /// buffer's top-left corner, as `run_boxes` has them.
    pub fn strokes(
        &mut self,
        buffer: &Buffer,
        rows: Range<f32>,
        wanted: impl Fn(usize) -> bool,
    ) -> Vec<Stroke> {
        let mut out: Vec<Stroke> = Vec::new();
        let mut last = None;
        for s in buffer.shown_in(rows) {
            for item in inked_clusters(&s) {
                let at = Some((s.row, item.brush));
                match out.last_mut() {
                    Some(st) if last == at => {
                        let right = (st.x + st.w).max(item.x + item.w);
                        st.x = st.x.min(item.x);
                        st.w = right - st.x;
                    }
                    _ if wanted(item.brush) => {
                        let lm = self.stroke_metrics(&item.run);
                        let size = item.run.font_size();
                        out.push(Stroke {
                            run: item.brush,
                            x: item.x,
                            w: item.w,
                            baseline: s.baseline,
                            under: (lm.under.0 * size, lm.under.1 * size),
                            through: (lm.through.0 * size, lm.through.1 * size),
                        });
                    }
                    _ => {}
                }
                // Only a run wanted is gone on with.
                last = at.filter(|_| wanted(item.brush));
            }
        }
        out
    }

    fn stroke_metrics(&mut self, run: &parley::Run<'_, usize>) -> StrokeMetrics {
        let font = run.font();
        let coords = run.normalized_coords();
        let key = (font.data.id(), font.index, hash_coords(coords));
        if let Some(m) = self.lines.get(&key) {
            return *m;
        }
        let read = || {
            let face = skrifa::FontRef::from_index(font.data.data(), font.index).ok()?;
            let norm: Vec<NormalizedCoord> = coords
                .iter()
                .map(|c| NormalizedCoord::from_bits(c.to_bits()))
                .collect();
            let loc = LocationRef::new(&norm);
            // At a size of one, the metrics are in ems.
            let m = face.metrics(skrifa::instance::Size::new(1.0), loc);
            let fallback = StrokeMetrics::default();
            let good = |d: Option<skrifa::metrics::Decoration>, or: (f32, f32)| {
                d.filter(|d| d.thickness > 0.0)
                    .map_or(or, |d| (d.offset, d.thickness))
            };
            Some(StrokeMetrics {
                under: good(m.underline, fallback.under),
                through: good(m.strikeout, fallback.through),
            })
        };
        let m = read().unwrap_or_default();
        self.faces.entry(key.0).or_insert_with(|| font.clone());
        self.lines.insert(key, m);
        m
    }

    /// Another frame is painted from here on: the pages its glyphs are
    /// in stay as they are until it is done, and any other may be cleared
    /// for a glyph that has no room.
    pub fn next_frame(&mut self) {
        self.frame += 1;
    }

    fn slot(
        &mut self,
        font: &FontData,
        coords: impl ExactSizeIterator<Item = i16>,
        key: GlyphKey,
    ) -> Result<Option<GlyphSlot>, AtlasFull> {
        if let Some(&s) = self.glyphs.get(&key) {
            if let Some(s) = s {
                let pages = if s.color {
                    &mut self.colors
                } else {
                    &mut self.masks
                };
                pages.touch(s.page, self.frame);
            }
            return Ok(s);
        }
        self.faces
            .entry(key.font_id)
            .or_insert_with(|| font.clone());
        let Some(image) = self.raster.render(font.data.data(), key, coords) else {
            self.glyphs.insert(key, None);
            return Ok(None);
        };
        let (w, h) = (image.width, image.height);
        // One bigger than a page is never drawn, whatever is cleared.
        if w >= ATLAS_SIZE || h >= ATLAS_SIZE {
            self.glyphs.insert(key, None);
            return Ok(None);
        }
        let color = image.color;
        let pages = if color {
            &mut self.colors
        } else {
            &mut self.masks
        };
        // A pixel of padding keeps neighbours from bleeding in under filtering.
        let at = pages.allocate(w + 1, h + 1, self.frame).ok_or(AtlasFull)?;
        if at.evicted {
            // What was in the page is rasterized again when next drawn,
            // and what of it was not yet copied in never is.
            let gone = |c: bool, page: u8| c == color && page == at.page;
            self.glyphs
                .retain(|_, s| !s.is_some_and(|s| gone(s.color, s.page)));
            self.uploads.retain(|u| !gone(u.color, u.page));
            self.evicted.push((color, at.page));
        }
        let (x, y) = (at.x, at.y);
        let slot = GlyphSlot {
            page: at.page,
            x,
            y,
            width: w,
            height: h,
            left: image.left,
            top: image.top,
            color: image.color,
        };
        crate::counts::add(|c| c.rasterized += 1);
        self.uploads.push(GlyphUpload {
            x,
            y,
            width: w,
            height: h,
            color: image.color,
            page: at.page,
            data: image.data,
        });
        self.glyphs.insert(key, Some(slot));
        Ok(Some(slot))
    }

    /// Forgets every glyph; they are rasterized again when next drawn.
    pub fn reset_atlas(&mut self) {
        self.masks = Pages::new(MASK_PAGES as usize, ATLAS_SIZE);
        self.colors = Pages::new(COLOR_PAGES as usize, ATLAS_SIZE);
        self.glyphs.clear();
        self.raster.clear();
        self.uploads.clear();
        self.evicted.clear();
        self.reset = true;
    }

    /// Adds the bitmaps rasterized since last asked to `pending`, those
    /// taken earlier and not yet copied into the atlases, after dropping
    /// from it the ones whose page was cleared since: something else is
    /// there now.
    pub fn take_uploads(&mut self, pending: &mut Vec<GlyphUpload>) {
        if std::mem::take(&mut self.reset) {
            pending.clear();
        }
        let evicted = std::mem::take(&mut self.evicted);
        if !evicted.is_empty() {
            pending.retain(|u| !evicted.contains(&(u.color, u.page)));
        }
        pending.append(&mut self.uploads);
    }

    #[cfg(test)]
    pub fn has_fonts(&mut self) -> bool {
        self.shaper.sync_fonts();
        self.shaper.has_fonts
    }
}

struct InkedCluster<'a> {
    brush: usize,
    x: f32,
    w: f32,
    blank: bool,
    rtl: bool,
    run: parley::Run<'a, usize>,
}

/// What of a line shows something: not the blanks it ends with, if it is
/// all written left to right.
fn inked_clusters<'a>(shown: &Shown<'a>) -> Vec<InkedCluster<'a>> {
    let ink = |(x, w, c): (f32, f32, Cluster<'a, usize>)| InkedCluster {
        brush: c.style().brush,
        x,
        w,
        blank: shown.text[c.text_range()].chars().all(char::is_whitespace),
        rtl: c.is_rtl(),
        run: c.run(),
    };
    let mut all: Vec<_> = shown.clusters().map(ink).collect();
    if !all.iter().any(|c| c.rtl) {
        while all.pop_if(|c| c.blank).is_some() {}
    }
    all
}

#[cfg(test)]
mod tests {
    use super::buffer::ALL;
    use super::*;

    #[test]
    fn the_rows_in_a_part_of_it_are_those_that_reach_into_it() {
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            return;
        }
        let font = Font::new(14.0).line_height(20.0);
        // Paragraphs of one row, of several, and of none but their line break.
        let text = "one\n\nword word word word word word\n\n\nlast one".repeat(3);
        let cut = |max_lines, ellipsis| TextOptions {
            max_lines,
            ellipsis,
            ..TextOptions::default()
        };
        for options in [
            TextOptions::default(),
            cut(Some(1), None),
            cut(Some(7), None),
            cut(Some(9), Some(Ellipsis::Middle)),
        ] {
            let mut buf = ts.buffer(&[(&text, &font)], options);
            let (_, h) = ts.layout(&mut buf, Some(80.0));
            // Which rows they are, and where, with the parts of one cut off.
            let of = |rows: Vec<Shown>| -> Vec<_> {
                rows.iter().map(|s| (s.row, s.top, s.dx, s.dy)).collect()
            };
            let mut y = -50.0;
            while y < h + 50.0 {
                for len in [0.5, 20.0, 33.0, 400.0] {
                    let all = buf.shown();
                    let there = all.filter(|s| s.top < y + len && s.top + s.height > y);
                    let there = of(there.collect());
                    let found = of(buf.shown_in(y..y + len).collect());
                    assert_eq!(found, there, "{options:?} from {y}, {len}");
                }
                y += 7.0;
            }
        }
    }

    #[test]
    fn glyphs_of_other_rows_are_not_rasterized() {
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            return;
        }
        let font = Font::new(14.0).line_height(20.0);
        let mut buf = ts.buffer(&[("a\nb\nc", &font)], TextOptions::default());
        ts.layout(&mut buf, None);
        let mut out = PlacedText::default();
        ts.glyphs_with_motion(&buf, (0.0, 0.0), 1.0, false, 21.0..39.0, |_| [], &mut out)
            .unwrap();
        assert_eq!(out.glyphs.len(), 1, "the b");
        let mut made = Vec::new();
        ts.take_uploads(&mut made);
        assert_eq!(made.len(), 1);
    }

    /// Each row's height, and where its letters are in it.
    fn rows(b: &TextBuffer) -> Vec<(f32, f32)> {
        let lines = b.lines().into_iter();
        let finely = |v: f32| (v * 64.0).round() / 64.0;
        let row = |l: LineMetrics| (finely(l.height), finely(l.baseline - l.top));
        lines.map(row).collect()
    }

    #[test]
    fn lines_that_are_even_are_as_high_whatever_is_on_them() {
        if !TextSystem::new().has_fonts() {
            return;
        }
        let font = Font::new(16.0).line_height(26.0);
        let mono = Font::new(14.4).line_height(26.0).family("monospace");
        let big = Font::new(40.0);
        let even = TextOptions {
            even_lines: true,
            ..TextOptions::default()
        };
        let words = "words and 中文 and 😀 ".repeat(3);
        let runs = [
            TextRun::text(&words, font.clone()),
            TextRun::text("code 😀 ", mono.clone()),
            TextRun::text("bold italic ", font.clone().bold().italic(true)),
            TextRun::text("\n\n", mono.clone()),
            TextRun::text("big", big.clone()),
            TextRun::text("\nlast ", font.clone()),
        ];
        let alone = rows(&TextBuffer::plain("x", font.clone()))[0];
        for width in [None, Some(60.0), Some(140.0), Some(1000.0)] {
            let b = TextBuffer::shaped(&runs, even, width);
            let got = rows(&b);
            assert!(got.len() >= 4);
            assert!(got.iter().all(|r| *r == alone), "{got:?}, not {alone:?}");
            assert_eq!(b.size().y, 26.0 * got.len() as f32);
            // Where they otherwise are not.
            let b = TextBuffer::shaped(&runs, TextOptions::default(), width);
            assert!(rows(&b).iter().any(|r| *r != alone));
        }
        // Emoji of the first run's own, and lines it is none of.
        let b = TextBuffer::shaped(&[TextRun::text("a 😀\n😀\n", font.clone())], even, None);
        assert_eq!(rows(&b), [alone; 3]);
        // They begin with whatever they begin with: a run of nothing says.
        let strut = TextRun::text("", font.clone());
        for (first, f) in [("code", &mono), ("big", &big), ("😀", &font), ("", &big)] {
            let b = TextBuffer::shaped(
                &[strut.clone(), TextRun::text(first, f.clone())],
                even,
                None,
            );
            assert_eq!(rows(&b), [alone], "{first}");
            assert_eq!(b.caret(0, Affinity::Downstream, 0.0).height, 26.0);
        }
    }

    #[test]
    fn a_box_higher_than_an_even_line_makes_it_higher() {
        if !TextSystem::new().has_fonts() {
            return;
        }
        let font = Font::new(16.0).line_height(26.0);
        let even = TextOptions {
            even_lines: true,
            ..TextOptions::default()
        };
        let with = |height: f32| {
            let spec = InlineBox::new(1, 20.0, height).baseline(height * 0.75);
            let runs = [
                TextRun::text("a\n", font.clone()),
                TextRun::inline_box(spec, font.clone()),
                TextRun::text("\nb", font.clone()),
            ];
            rows(&TextBuffer::shaped(&runs, even, None))
        };
        let low = with(12.0);
        assert!(low.iter().all(|r| *r == low[0]), "{low:?}");
        let high = with(60.0);
        assert_eq!((high[0], high[2]), (low[0], low[0]));
        assert!(high[1].0 >= 60.0, "{high:?}");
    }

    #[test]
    fn a_line_cut_off_is_even_with_the_others() {
        if !TextSystem::new().has_fonts() {
            return;
        }
        let font = Font::new(16.0).line_height(26.0);
        let mono = Font::new(15.0).line_height(26.0).family("monospace");
        let big = Font::new(34.0);
        let (monos, bigs) = ("mono 😀 ".repeat(8), "big ".repeat(8));
        for ellipsis in [Ellipsis::Start, Ellipsis::Middle, Ellipsis::End] {
            let options = TextOptions {
                max_lines: Some(2),
                ellipsis: Some(ellipsis),
                even_lines: true,
                ..TextOptions::default()
            };
            let runs = [
                TextRun::text("", font.clone()),
                TextRun::text(&monos, mono.clone()),
                TextRun::text(&bigs, big.clone()),
            ];
            let b = TextBuffer::shaped(&runs, options, Some(150.0));
            let alone = rows(&TextBuffer::plain("x", font.clone()))[0];
            assert_eq!(rows(&b), [alone; 2], "{ellipsis:?}");
            assert_eq!(b.size().y, 52.0);
        }
    }

    /// What shows of a text written left to right, its rows one after another.
    fn shown(buf: &Buffer) -> String {
        let clusters = buf.shown().flat_map(|s| {
            let text = s.text;
            s.clusters().map(move |(_, _, c)| &text[c.text_range()])
        });
        clusters.collect()
    }

    #[test]
    fn a_run_is_lined_where_its_glyphs_are() {
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            return;
        }
        let font = Font::default();
        let mut buf = ts.buffer(&[("aaa ", &font), ("bbb ", &font)], TextOptions::default());
        ts.layout(&mut buf, None);
        let all = TextSystem::run_boxes(&buf);
        let strokes = ts.strokes(&buf, ALL, |run| run == 1);
        assert_eq!(strokes.len(), 1, "{strokes:?}");
        let st = strokes[0];
        let b = all.iter().find(|(r, _)| *r == 1).unwrap().1;
        assert_eq!(st.x, b.x, "it begins where the run does");
        assert_eq!(st.w, b.w);
        let mut all_of_it = ts.buffer(&[("aaa ", &font), ("bbb", &font)], TextOptions::default());
        ts.layout(&mut all_of_it, None);
        let whole = TextSystem::run_boxes(&all_of_it);
        assert_eq!(
            whole[1].1.w, b.w,
            "the blank it ends the line with is left out"
        );
        assert!(st.under.0 < 0.0 && st.under.1 > 0.0, "{:?}", st.under);
        assert!(st.through.0 > 0.0 && st.through.1 > 0.0, "{:?}", st.through);
        assert!(st.baseline > 0.0);
    }

    #[test]
    fn measure_and_rasterize() {
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            eprintln!("no system fonts; skipping");
            return;
        }
        let font = Font::default();
        let mut buf = ts.buffer(&[("Hello world", &font)], TextOptions::default());
        let (w, h) = ts.layout(&mut buf, None);
        assert!(w > 40.0 && h >= 16.0, "{w}x{h}");

        // Wrapping makes it taller.
        let (w2, h2) = ts.layout(&mut buf, Some(w / 2.0));
        assert!(w2 <= w / 2.0 + 1.0 && h2 > h, "{w2}x{h2}");

        let mut glyphs = Vec::new();
        ts.layout(&mut buf, None);
        ts.glyphs(&buf, (10.0, 10.0), 1.5, &mut glyphs).unwrap();
        assert_eq!(glyphs.len(), 10, "a space has no bitmap");
        let mut uploads = Vec::new();
        ts.take_uploads(&mut uploads);
        assert!(
            !uploads.is_empty() && uploads.len() <= 10,
            "l and o are shared"
        );
        ts.glyphs(&buf, (10.0, 10.0), 1.5, &mut glyphs).unwrap();
        uploads.clear();
        ts.take_uploads(&mut uploads);
        assert!(uploads.is_empty(), "cached");
    }

    /// What the emoji font has no glyph for is in the same font whether or
    /// not the text is cut off: the one the text was in anyway.
    #[test]
    fn cut_text_is_in_the_fonts_it_was_in() {
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            return;
        }
        let face = |buf: &Buffer| {
            let run = buf.shown().next().unwrap().line.runs().next().unwrap();
            (run.font().data.id(), run.font().index)
        };
        for family in ["serif", "monospace"] {
            let font = Font {
                family: Some(family.into()),
                ..Font::default()
            };
            for c in "✓★⌘⌥❶☐⌈⎋".chars() {
                let text = format!("{c} and more than there is room for");
                let cfg = TextOptions {
                    ellipsis: Some(Ellipsis::End),
                    ..TextOptions::default()
                };
                let mut buf = ts.buffer(&[(&text, &font)], cfg);
                let (w, _) = ts.layout(&mut buf, None);
                let whole = face(&buf);
                ts.layout(&mut buf, Some(w / 2.0));
                assert!(buf.cut.is_some());
                assert_eq!(face(&buf), whole, "{c} in {family}");
            }
        }
    }

    /// Each paragraph goes the way its own writing does, whatever those
    /// before it do.
    #[test]
    fn each_paragraph_has_its_own_direction() {
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            return;
        }
        let font = Font::default();
        let text = "the first, and the widest\nمرحبا بالعالم!\nlast";
        let mut buf = ts.buffer(&[(text, &font)], TextOptions::default());
        // As wide as it is given, and as wide as its widest paragraph is.
        for width in [Some(300.0), None] {
            let (w, _) = ts.layout(&mut buf, width);
            let w = width.unwrap_or(w);
            let edges: Vec<(f32, f32)> = buf
                .shown()
                .map(|s| {
                    let all: Vec<_> = s.clusters().collect();
                    let (x, w, _) = all[all.len() - 1];
                    (all[0].0, x + w)
                })
                .collect();
            assert_eq!(edges.len(), 3);
            assert!(edges[0].0.abs() < 0.1, "{width:?} {edges:?}");
            assert!((edges[1].1 - w).abs() < 1.1, "{width:?} {edges:?}");
            assert!(edges[2].0.abs() < 0.1, "{width:?} {edges:?}");
            // What it ends with is at its left, and its line break after that.
            let (bang, end) = (text.find('!').unwrap(), text.rfind('\n').unwrap());
            let at = buf.selection_spans(bang..bang + 1)[0];
            assert!((at[0] - edges[1].0).abs() < 0.1, "{width:?} {at:?}");
            let at = buf.selection_spans(end..end + 1)[0];
            assert!((at[0] + at[2] - edges[1].0).abs() < 0.1, "{width:?} {at:?}");
        }
    }

    /// A font not used for long is not taken for another when it is again:
    /// what was made of it is found.
    #[test]
    fn a_font_is_known_again() {
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            return;
        }
        let (font, other) = (
            Font::default(),
            Font {
                family: Some("monospace".into()),
                ..Font::default()
            },
        );
        let uploads = |ts: &mut TextSystem| {
            let mut buf = ts.buffer(&[("seldom", &other)], TextOptions::default());
            ts.layout(&mut buf, None);
            ts.glyphs(&buf, (0.0, 0.0), 1.0, &mut Vec::new()).unwrap();
            let mut uploads = Vec::new();
            ts.take_uploads(&mut uploads);
            uploads.len()
        };
        assert!(uploads(&mut ts) > 0);
        for _ in 0..300 {
            ts.buffer(&[("often", &font)], TextOptions::default());
        }
        assert_eq!(uploads(&mut ts), 0);
    }

    /// Whatever is cut off, what shows of the text and what the "…" stands
    /// for are all of it, each once, in the order it is written, and the
    /// "…" is not put into what is not cut.
    #[test]
    fn what_shows_and_what_is_hidden_are_the_text() {
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            return;
        }
        let font = Font::default();
        let texts = [
            "plain words that go on for some while",
            "small\n\nend\n",
            "\n\n\n",
            "line\nbreaks in\n\nit, and more\n",
            "crlf\r\nhere and\u{2028}there\r\n",
            "中文混排 with 👍🏽 and cafe\u{301}s\n和很多字",
            "first\nمرحبا بالعالم!\nlast of them",
            "مرحبا بالعالم\nthen english\nثم المزيد",
        ];
        let widths = [0.0, 20.0, 45.0, 97.0, 180.0, 400.0];
        for (text, at, lines, width) in texts.iter().flat_map(|&text| {
            [Ellipsis::Start, Ellipsis::Middle, Ellipsis::End]
                .into_iter()
                .flat_map(move |at| (1..4).map(move |n| (text, at, n)))
                .flat_map(move |(t, at, n)| widths.map(|w| (t, at, n, w)))
        }) {
            let why = format!("{text:?} {at:?} {lines} {width}");
            let mut buf = ts.buffer(&[(text, &font)], cut_off(at, lines, TextAlign::Start));
            ts.layout(&mut buf, Some(width));
            let Some(cut) = &buf.cut else {
                continue;
            };
            assert!(cut.row < lines, "{why}");
            let mut ranges: Vec<_> = buf
                .shown()
                .flat_map(|s| s.clusters().map(|c| s.range(&c.2)).collect::<Vec<_>>())
                .collect();
            ranges.sort_by_key(|r| (r.start, r.end));
            // Line breaks show as nothing.
            let blank = |r: Range<usize>| text[r].chars().all(|c| "\r\n\u{2028}".contains(c));
            let mut end = 0;
            for r in &ranges {
                assert!(end <= r.start && blank(end..r.start), "{why}: {ranges:?}");
                end = r.end;
            }
            assert!(blank(end..text.len()), "{why}: {ranges:?}");
            assert!(!cut.hidden.is_empty(), "{why}");
        }
    }

    /// Left and right go through writing that goes right to left the way
    /// the arrows point, from one paragraph to another and back.
    #[test]
    fn the_cursor_goes_through_paragraphs_either_way() {
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            return;
        }
        let font = Font::default();
        for (text, forward, back) in [
            ("one\n\ntwo", Motion::Next, Motion::Previous),
            ("ابج\n\nدهو", Motion::Previous, Motion::Next),
            ("ابج\n?!\n\nدهو\n", Motion::Previous, Motion::Next),
        ] {
            let mut buf = ts.buffer(&[(text, &font)], TextOptions::default());
            ts.layout(&mut buf, Some(300.0));
            let all: Vec<usize> = (0..=text.len())
                .filter(|&i| text.is_char_boundary(i))
                .collect();
            for (motion, want) in [
                (forward, all.clone()),
                (back, all.iter().rev().copied().collect()),
            ] {
                let mut at = (want[0], Affinity::Downstream);
                let mut seen = vec![at.0];
                while let Some((to, affinity, _)) = buf.motion(at.0, at.1, None, motion) {
                    at = (to, affinity);
                    seen.push(to);
                    assert!(seen.len() <= all.len(), "{text:?} {seen:?}");
                }
                assert_eq!(seen, want, "{text:?} {motion:?}");
            }
        }
    }

    #[test]
    fn words_are_found_where_nothing_is_between_them() {
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            return;
        }
        let mut words = |text: &str, wanted: &[&str]| {
            let mut b = ts.buffer(&[(text, &Font::default())], TextOptions::plain(false));
            ts.layout(&mut b, None);
            let there = Affinity::Downstream;
            let (mut at, mut ends) = (0, vec![0]);
            while let Some((to, ..)) = b.motion(at, there, None, Motion::NextWord)
                && to > at
            {
                at = to;
                ends.push(at);
            }
            let found: Vec<_> = ends.windows(2).map(|e| &text[e[0]..e[1]]).collect();
            assert_eq!(found, wanted);
            // And back through the same.
            for &end in ends.iter().rev().skip(1) {
                at = b.motion(at, there, None, Motion::PreviousWord).unwrap().0;
                assert_eq!(at, end, "{text}");
            }
        };
        words("今天天气很好", &["今天", "天气", "很好"]);
        words("東京大学の学生", &["東京", "大学", "の", "学生"]);
        words("in 中华 today", &["in ", "中华 ", "today"]);
    }

    #[test]
    fn the_word_at_a_place() {
        const UP: Affinity = Affinity::Upstream;
        const DOWN: Affinity = Affinity::Downstream;
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            return;
        }
        let mut word = |text: &str, at: usize, side: Affinity, width: Option<f32>| {
            let layout = TextOptions::plain(width.is_some());
            let mut b = ts.buffer(&[(text, &Font::default())], layout);
            ts.layout(&mut b, width);
            let range = b.word_at(at, side);
            assert!(!range.is_empty() || range == (at..at), "{range:?}");
            text[range].to_owned()
        };
        let t = "hello, wide world";
        assert_eq!(word(t, 2, DOWN, None), "hello");
        assert_eq!(word(t, 9, DOWN, None), "wide");
        assert_eq!(word(t, t.len(), DOWN, None), "world");
        assert_eq!(word("", 0, DOWN, None), "");
        // Between two, the one on the side asked for.
        assert_eq!(word(t, 5, UP, None), "hello");
        assert_eq!(word(t, 5, DOWN, None), ",");
        assert_eq!(word("a   b", 2, DOWN, None), "   ");
        assert_eq!(word("今天天气很好", 6, UP, None), "今天");
        assert_eq!(word("今天天气很好", 6, DOWN, None), "天气");
        assert_eq!(word("今天天气很好", 3, DOWN, None), "今天");
        assert_eq!(word("東京大学", 9, UP, None), "大学");
        // At the end of a line, the word it ends with; on an empty one,
        // and after a line break the text ends with, nothing.
        let t = "one two\n\nthree\n";
        for side in [UP, DOWN] {
            assert_eq!(word(t, 7, side, None), "two");
            assert_eq!(word(t, 8, side, None), "");
            assert_eq!(word(t, t.len(), side, None), "");
        }
        assert_eq!(word(t, 9, DOWN, None), "three");
        assert_eq!(word(t, 14, UP, None), "three");
        // A word broken over lines is one.
        assert_eq!(word("onetwothree", 5, DOWN, Some(30.0)), "onetwothree");
        assert_eq!(word("今天天气很好", 3, DOWN, Some(20.0)), "今天");
    }

    #[test]
    fn a_word_is_what_is_under_the_point() {
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            return;
        }
        // Over all of each character, its right half too, either way.
        for (text, words) in [
            ("今天天气很好", &["今天", "天气", "很好"][..]),
            ("ab cd", &["ab", " ", "cd"]),
            ("שלום עולם", &["שלום", " ", "עולם"]),
        ] {
            let mut b = ts.buffer(&[(text, &Font::default())], TextOptions::plain(false));
            let (w, h) = ts.layout(&mut b, None);
            for word in words {
                let start = text.find(word).unwrap();
                for (at, c) in text[start..start + word.len()].char_indices() {
                    let at = start + at..start + at + c.len_utf8();
                    let [x, _, w, _] = b.selection_spans(at)[0];
                    for part in [0.1, 0.4, 0.6, 0.9] {
                        let (to, side) = b.hit(x + w * part, h / 2.0);
                        assert_eq!(&text[b.word_at(to, side)], *word, "{c} at {part}");
                    }
                }
            }
            // Past the end of it, its last.
            let rtl = text.starts_with('ש');
            let past = if rtl { 0.0 } else { w + 50.0 };
            let (to, side) = b.hit(past, h / 2.0);
            assert_eq!(&text[b.word_at(to, side)], words[words.len() - 1]);
        }
        // So of a row that is followed by another, and of one cut off.
        for text in ["今天天气\nab", "שלום עולם\nab"] {
            let mut b = ts.buffer(&[(text, &Font::default())], TextOptions::plain(true));
            ts.layout(&mut b, Some(300.0));
            let x = if text.starts_with('ש') { 1.0 } else { 299.0 };
            let (to, side) = b.hit(x, 5.0);
            assert!(to <= text.find('\n').unwrap(), "on its own line: {to}");
            let last = if text.starts_with('ש') {
                "עולם"
            } else {
                "天气"
            };
            assert_eq!(&text[b.word_at(to, side)], last);
        }
        // After a line break the text ends with is a line of its own.
        let mut b = ts.buffer(&[("שלום\n", &Font::default())], TextOptions::plain(true));
        let (_, h) = ts.layout(&mut b, Some(300.0));
        assert_eq!(b.hit(1.0, 5.0).0, "שלום".len());
        assert_eq!(b.hit(1.0, h - 5.0).0, "שלום\n".len());
        let text = "今天天气很好我们去公园散步";
        let mut b = ts.buffer(
            &[(text, &Font::default())],
            cut_off(Ellipsis::End, 1, TextAlign::Start),
        );
        ts.layout(&mut b, Some(100.0));
        let [x, _, w, _] = b.selection_spans(3..6)[0];
        let (to, side) = b.hit(x + w * 0.9, 5.0);
        assert_eq!(&text[b.word_at(to, side)], "今天");
    }

    fn cut_off(at: Ellipsis, lines: usize, align: TextAlign) -> TextOptions {
        TextOptions {
            ellipsis: Some(at),
            max_lines: Some(lines),
            align,
            ..TextOptions::default()
        }
    }

    #[test]
    fn a_cut_row_is_as_high_as_what_is_on_it() {
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            return;
        }
        let small = Font::default();
        let big = Font {
            size: 60.0,
            ..Font::default()
        };
        let runs = [("small words first, ", &small), ("then big ones", &big)];
        let line = font_line_height(&small).ceil();
        let mut buf = ts.buffer(&runs, cut_off(Ellipsis::End, 1, TextAlign::Start));
        assert_eq!(ts.layout(&mut buf, Some(60.0)).1, line);
        let mut buf = ts.buffer(&runs, cut_off(Ellipsis::Middle, 1, TextAlign::Start));
        assert!(ts.layout(&mut buf, Some(200.0)).1 > 2.0 * line);
        // All on one baseline, the first row's top being its own.
        let tops: Vec<_> = TextSystem::run_boxes(&buf).iter().map(|b| b.1.y).collect();
        assert!(tops.iter().all(|&y| y == 0.0), "{tops:?}");
    }

    /// The line before the one that is cut goes on to it, so it is justified
    /// as it would be were it not.
    #[test]
    fn the_lines_before_a_cut_are_justified() {
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            return;
        }
        let font = Font::default();
        let words = "words enough to need a good deal more than three lines of their own";
        let mut buf = ts.buffer(
            &[(words, &font)],
            cut_off(Ellipsis::End, 2, TextAlign::Justify),
        );
        ts.layout(&mut buf, Some(150.0));
        assert!(shown(&buf).ends_with('…'));
        let boxes = TextSystem::run_boxes(&buf);
        assert!((boxes[0].1.w - 150.0).abs() < 0.5, "{boxes:?}");
        assert!(boxes[1].1.w <= 150.0, "{boxes:?}");
    }

    #[test]
    fn a_cut_row_goes_where_it_is_aligned() {
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            return;
        }
        let font = Font::default();
        for (text, rtl) in [("words cut off", false), ("كلمات كثيرة هنا", true)] {
            for align in [TextAlign::Start, TextAlign::Center, TextAlign::End] {
                let mut buf = ts.buffer(&[(text, &font)], cut_off(Ellipsis::End, 1, align));
                ts.layout(&mut buf, Some(60.0));
                let parts: Vec<_> = buf.shown().collect();
                let (left, right) = (&parts[0], &parts[parts.len() - 1]);
                // The "…" ends it, which is at the left of what is
                // written right to left.
                assert_eq!(left.hidden.is_some(), rtl, "{text}");
                assert_eq!(right.hidden.is_some(), !rtl, "{text}");
                let x = left.clusters().next().unwrap().0;
                let (at, w, _) = right.clusters().last().unwrap();
                let spare = 60.0 - (at + w - x);
                let want = match (align, rtl) {
                    (TextAlign::Center, _) => spare / 2.0,
                    (TextAlign::End, false) | (TextAlign::Start, true) => spare,
                    _ => 0.0,
                };
                assert!((x - want).abs() < 0.1, "{text} {align:?}: {x} {want}");
            }
        }
    }

    /// Selecting what the "…" stands for is selecting the "…", and what is
    /// either side of it goes on from it.
    #[test]
    fn the_dots_are_selected_as_what_they_stand_for() {
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            return;
        }
        let font = Font::default();
        let text = "alpha/beta/gamma/delta/epsilon";
        let mut buf = ts.buffer(
            &[(text, &font)],
            cut_off(Ellipsis::Middle, 1, TextAlign::Start),
        );
        let (w, _) = ts.layout(&mut buf, Some(100.0));
        let hidden = buf.cut.as_ref().unwrap().hidden.clone();
        let dots = buf.shown().find(|s| s.hidden.is_some()).unwrap();
        let (x, dots_w, _) = dots.clusters().next().unwrap();
        let spans = buf.selection_spans(hidden.start + 1..hidden.start + 2);
        assert_eq!(spans.len(), 1);
        assert!((spans[0][0] - x).abs() < 0.1 && (spans[0][2] - dots_w).abs() < 0.1);
        let spans = buf.selection_spans(0..text.len());
        assert_eq!(spans.len(), 1, "one stretch: {spans:?}");
        assert!((spans[0][2].ceil() - w).abs() <= 1.0);
        assert_eq!(buf.hit(x + 1.0, 5.0).0, hidden.start);
        assert_eq!(buf.hit(x + dots_w - 1.0, 5.0).0, hidden.end);
        // Given the room, it is not cut any more.
        ts.layout(&mut buf, Some(1000.0));
        assert_eq!(shown(&buf), text);
    }

    /// Glyphs are hinted up and down, which holds only on whole pixels: at
    /// whatever height a line is, its glyphs are the same bitmaps.
    #[test]
    fn glyphs_sit_on_whole_pixels_up_and_down() {
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            return;
        }
        let font = Font::default();
        let mut buf = ts.buffer(&[("Hello", &font)], TextOptions::default());
        ts.layout(&mut buf, None);
        let mut slots = |y: f32| {
            let mut glyphs = Vec::new();
            ts.glyphs(&buf, (0.0, y), 1.5, &mut glyphs).unwrap();
            glyphs.iter().map(|g| g.slot).collect::<Vec<_>>()
        };
        let first = slots(0.0);
        for y in [0.1, 0.25, 0.4, 0.5, 0.6, -0.3] {
            assert_eq!(slots(y), first, "{y} down");
        }
    }

    #[test]
    fn ellipsis_start_middle_and_end() {
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            return;
        }
        let font = Font::default();
        let sample = "alpha/beta/gamma/delta/epsilon/zeta/eta/theta";
        for mode in [Ellipsis::Start, Ellipsis::Middle, Ellipsis::End] {
            let mut buf = ts.buffer(
                &[(sample, &font)],
                TextOptions {
                    ellipsis: Some(mode),
                    ..TextOptions::default()
                },
            );
            let (full_w, _) = ts.layout(&mut buf, None);
            let limit = full_w * 0.45;
            let (cut_w, cut_h) = ts.layout(&mut buf, Some(limit));
            assert!(cut_w <= limit.ceil() + 1.0, "{mode:?}: {cut_w} > {limit}");
            assert!(cut_h <= font_line_height(&font).ceil() + 1.0);
            let shown = shown(&buf);
            assert!(shown.contains('…'), "{mode:?}: {shown}");
            match mode {
                Ellipsis::Start => {
                    assert!(
                        shown.starts_with('…') && shown.ends_with("theta"),
                        "{shown}"
                    );
                }
                Ellipsis::End => {
                    assert!(
                        shown.starts_with("alpha") && shown.ends_with('…'),
                        "{shown}"
                    );
                }
                Ellipsis::Middle => {
                    assert!(
                        shown.starts_with("alpha") && shown.ends_with("theta"),
                        "{shown}"
                    );
                }
            }
        }
    }

    #[test]
    fn ellipsis_preserves_multi_span_runs_and_max_lines() {
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            return;
        }
        let normal = Font::default();
        let bold = Font {
            weight: 700,
            ..Font::default()
        };
        let mut buf = ts.buffer(
            &[
                ("first span stays ", &normal),
                (
                    "second bold span goes on long enough to wrap past two lines easily",
                    &bold,
                ),
            ],
            TextOptions {
                max_lines: Some(2),
                ellipsis: Some(Ellipsis::End),
                ..TextOptions::default()
            },
        );
        let (w, h) = ts.layout(&mut buf, Some(120.0));
        let line_h = font_line_height(&normal);
        assert!(w <= 121.0, "{w}");
        assert!((h - 2.0 * line_h).abs() <= 1.0, "{h}");
        let boxes = TextSystem::run_boxes(&buf);
        assert!(boxes.iter().any(|(r, _)| *r == 0), "run 0 kept: {boxes:?}");
        assert!(boxes.iter().any(|(r, _)| *r == 1), "run 1 kept: {boxes:?}");
    }

    /// Glyphs enough to fill every page: the frames go on being painted,
    /// the pages longest undrawn giving way, and what was waiting to be
    /// copied into a page that was cleared is dropped.
    #[test]
    fn a_full_atlas_gives_up_its_oldest_page() {
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            eprintln!("no system fonts; skipping");
            return;
        }
        let mut pending = Vec::new();
        let mut glyphs = Vec::new();
        let mut pages = std::collections::HashSet::new();
        // Each size is glyphs of its own; big ones fill a page in a few.
        for size in 0..400 {
            let font = Font {
                size: 150.0 + size as f32,
                ..Font::default()
            };
            let mut buf = ts.buffer(&[("ABCDEFGHIJKLMNOP", &font)], TextOptions::plain(false));
            ts.layout(&mut buf, None);
            ts.next_frame();
            glyphs.clear();
            ts.glyphs(&buf, (0.0, 0.0), 1.0, &mut glyphs)
                .expect("a frame that fits in a page is painted");
            assert_eq!(glyphs.len(), 16);
            ts.take_uploads(&mut pending);
            pages.extend(glyphs.iter().map(|g| g.slot.page));
        }
        assert_eq!(pages.len(), MASK_PAGES as usize, "every page was used");
        // No two of what waits to be copied into a page overlap: what a
        // cleared page held went with it.
        for (i, a) in pending.iter().enumerate() {
            for b in &pending[i + 1..] {
                let apart = a.page != b.page
                    || a.x + a.width <= b.x
                    || b.x + b.width <= a.x
                    || a.y + a.height <= b.y
                    || b.y + b.height <= a.y;
                assert!(
                    apart,
                    "{:?} and {:?}",
                    (a.page, a.x, a.y),
                    (b.page, b.x, b.y)
                );
            }
        }
    }

    #[test]
    fn emoji_segmentation() {
        let t = "hi 👍🏽 ok 👨‍👩‍👧!";
        let segs: Vec<(&str, bool)> = emoji_segments(t)
            .into_iter()
            .map(|(r, e)| (&t[r], e))
            .collect();
        assert_eq!(
            segs,
            vec![
                ("hi ", false),
                ("👍🏽", true),
                (" ok ", false),
                ("👨‍👩‍👧", true),
                ("!", false)
            ]
        );
    }

    /// Builds a minimal valid TrueType font in memory whose `'A'` glyph has an
    /// advance width of `advance_upem` out of 1000 units-per-em.
    fn synthetic_ttf(family: &str, advance_upem: u16) -> Vec<u8> {
        let u16be = |v: u16| v.to_be_bytes();
        let i16be = |v: i16| v.to_be_bytes();
        let u32be = |v: u32| v.to_be_bytes();

        // head (54 bytes)
        let mut head = vec![0u8; 54];
        head[0..4].copy_from_slice(&u32be(0x0001_0000));
        head[12..16].copy_from_slice(&u32be(0x5F0F_3CF5));
        head[16..18].copy_from_slice(&u16be(0x000B));
        head[18..20].copy_from_slice(&u16be(1000)); // unitsPerEm = 1000
        head[36..38].copy_from_slice(&i16be(0));
        head[38..40].copy_from_slice(&i16be(0));
        head[40..42].copy_from_slice(&i16be(advance_upem as i16));
        head[42..44].copy_from_slice(&i16be(800));
        head[50..52].copy_from_slice(&i16be(0)); // short loca

        // hhea (36 bytes)
        let mut hhea = vec![0u8; 36];
        hhea[0..4].copy_from_slice(&u32be(0x0001_0000));
        hhea[4..6].copy_from_slice(&i16be(800));
        hhea[6..8].copy_from_slice(&i16be(-200));
        hhea[10..12].copy_from_slice(&u16be(advance_upem));
        hhea[34..36].copy_from_slice(&u16be(2)); // numberOfHMetrics = 2

        // maxp (32 bytes)
        let mut maxp = vec![0u8; 32];
        maxp[0..4].copy_from_slice(&u32be(0x0001_0000));
        maxp[4..6].copy_from_slice(&u16be(2)); // numGlyphs = 2 (.notdef, 'A')
        maxp[6..8].copy_from_slice(&u16be(4));
        maxp[8..10].copy_from_slice(&u16be(1));

        // OS/2 (78 bytes, version 0)
        let mut os2 = vec![0u8; 78];
        os2[4..6].copy_from_slice(&u16be(400)); // regular weight
        os2[6..8].copy_from_slice(&u16be(5)); // normal width
        os2[64..66].copy_from_slice(&u16be(0x0041));
        os2[66..68].copy_from_slice(&u16be(0x0041));
        os2[68..70].copy_from_slice(&i16be(800));
        os2[70..72].copy_from_slice(&i16be(-200));
        os2[74..76].copy_from_slice(&u16be(800));
        os2[76..78].copy_from_slice(&u16be(200));

        // hmtx (8 bytes)
        let mut hmtx = Vec::with_capacity(8);
        hmtx.extend_from_slice(&u16be(500));
        hmtx.extend_from_slice(&i16be(0));
        hmtx.extend_from_slice(&u16be(advance_upem));
        hmtx.extend_from_slice(&i16be(0));

        // glyf (empty glyph 0, 4-point filled rectangle contour for glyph 1 = 34 bytes) & loca (6 bytes)
        let mut glyf = Vec::with_capacity(34);
        glyf.extend_from_slice(&i16be(1)); // numberOfContours = 1
        glyf.extend_from_slice(&i16be(100)); // xMin
        glyf.extend_from_slice(&i16be(100)); // yMin
        glyf.extend_from_slice(&i16be(400)); // xMax
        glyf.extend_from_slice(&i16be(700)); // yMax
        glyf.extend_from_slice(&u16be(3)); // endPtsOfContours[0] = 3 (4 points)
        glyf.extend_from_slice(&u16be(0)); // instructionLength = 0
        glyf.extend_from_slice(&[0x01, 0x01, 0x01, 0x01]); // 4 on-curve points, i16 deltas
        for dx in [100_i16, 0, 300, 0] {
            glyf.extend_from_slice(&i16be(dx));
        }
        for dy in [100_i16, 600, 0, -600] {
            glyf.extend_from_slice(&i16be(dy));
        }
        let mut loca = Vec::with_capacity(6);
        loca.extend_from_slice(&u16be(0));
        loca.extend_from_slice(&u16be(0));
        loca.extend_from_slice(&u16be((glyf.len() / 2) as u16));

        // cmap format 4 mapping U+0041 ('A') -> glyph 1
        let mut cmap = Vec::new();
        cmap.extend_from_slice(&u16be(0)); // version
        cmap.extend_from_slice(&u16be(1)); // numTables = 1
        cmap.extend_from_slice(&u16be(3)); // platformID = Windows
        cmap.extend_from_slice(&u16be(1)); // encodingID = Unicode BMP
        cmap.extend_from_slice(&u32be(12)); // subtable offset
        // Format 4 subtable (32 bytes)
        cmap.extend_from_slice(&u16be(4));
        cmap.extend_from_slice(&u16be(32));
        cmap.extend_from_slice(&u16be(0));
        cmap.extend_from_slice(&u16be(4)); // segCountX2 = 4 (2 segments)
        cmap.extend_from_slice(&u16be(4)); // searchRange
        cmap.extend_from_slice(&u16be(1)); // entrySelector
        cmap.extend_from_slice(&u16be(0)); // rangeShift
        cmap.extend_from_slice(&u16be(0x0041)); // endCode[0]
        cmap.extend_from_slice(&u16be(0xFFFF)); // endCode[1]
        cmap.extend_from_slice(&u16be(0)); // reservedPad
        cmap.extend_from_slice(&u16be(0x0041)); // startCode[0]
        cmap.extend_from_slice(&u16be(0xFFFF)); // startCode[1]
        cmap.extend_from_slice(&i16be(1 - 0x0041)); // idDelta[0] -> glyph 1
        cmap.extend_from_slice(&i16be(1)); // idDelta[1] -> glyph 0
        cmap.extend_from_slice(&u16be(0)); // idRangeOffset[0]
        cmap.extend_from_slice(&u16be(0)); // idRangeOffset[1]

        // name table (Windows UTF-16BE)
        let utf16: Vec<u8> = family
            .encode_utf16()
            .flat_map(|c| c.to_be_bytes())
            .collect();
        let regular: Vec<u8> = "Regular"
            .encode_utf16()
            .flat_map(|c| c.to_be_bytes())
            .collect();
        let records = [(1u16, &utf16), (2u16, &regular), (4u16, &utf16)];
        let mut name_tbl = Vec::new();
        name_tbl.extend_from_slice(&u16be(0));
        name_tbl.extend_from_slice(&u16be(records.len() as u16));
        name_tbl.extend_from_slice(&u16be((6 + records.len() * 12) as u16));
        let mut str_storage = Vec::new();
        for &(name_id, bytes) in &records {
            name_tbl.extend_from_slice(&u16be(3));
            name_tbl.extend_from_slice(&u16be(1));
            name_tbl.extend_from_slice(&u16be(0x0409));
            name_tbl.extend_from_slice(&u16be(name_id));
            name_tbl.extend_from_slice(&u16be(bytes.len() as u16));
            name_tbl.extend_from_slice(&u16be(str_storage.len() as u16));
            str_storage.extend_from_slice(bytes);
        }
        name_tbl.extend_from_slice(&str_storage);

        // post version 3.0 (32 bytes)
        let mut post = vec![0u8; 32];
        post[0..4].copy_from_slice(&u32be(0x0003_0000));

        let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![
            (*b"OS/2", os2),
            (*b"cmap", cmap),
            (*b"glyf", glyf),
            (*b"head", head),
            (*b"hhea", hhea),
            (*b"hmtx", hmtx),
            (*b"loca", loca),
            (*b"maxp", maxp),
            (*b"name", name_tbl),
            (*b"post", post),
        ];
        tables.sort_by_key(|(tag, _)| *tag);

        let num_tables = tables.len() as u16;
        let mut out = Vec::new();
        out.extend_from_slice(&u32be(0x0001_0000));
        out.extend_from_slice(&u16be(num_tables));
        out.extend_from_slice(&u16be(128));
        out.extend_from_slice(&u16be(3));
        out.extend_from_slice(&u16be(num_tables * 16 - 128));

        let mut offset = 12 + tables.len() * 16;
        let mut dir = Vec::new();
        let mut body = Vec::new();
        for (tag, mut data) in tables {
            let len = data.len() as u32;
            while data.len() % 4 != 0 {
                data.push(0);
            }
            let sum: u32 = data
                .chunks_exact(4)
                .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]))
                .fold(0u32, u32::wrapping_add);
            dir.extend_from_slice(&tag);
            dir.extend_from_slice(&u32be(sum));
            dir.extend_from_slice(&u32be(offset as u32));
            dir.extend_from_slice(&u32be(len));
            offset += data.len();
            body.extend_from_slice(&data);
        }
        out.extend_from_slice(&dir);
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn register_custom_font_and_shape() {
        let ttf = synthetic_ttf("OrielCustomWideTest", 3000);
        let faces = register_font(ttf);
        assert_eq!(faces, 1);

        // At 20px font size, 3000/1000 upem gives a 60px advance per 'A' -> "AA" is 120px wide.
        let custom_font = Font::new(20.0).family("OrielCustomWideTest");
        let buf = TextBuffer::plain("AA", custom_font);
        assert!(
            (buf.size().x - 120.0).abs() <= 1.0,
            "expected ~120px width from custom font, got {:?}",
            buf.size()
        );
    }

    #[test]
    fn what_shows_is_shaped_again_when_its_font_is_registered() {
        use crate::view::{canvas, col, input, text};

        const FAMILY: &str = "OrielLateTest";
        let font = || Font::new(20.0).family(FAMILY);
        let [label, field] = [0; 2].map(|_| crate::signal(0.0_f32));
        let drawn = Rc::new(Cell::new(0.0));
        let seen = drawn.clone();
        let (text_ref, input_ref) = (crate::NodeRef::new(), crate::NodeRef::new());
        let mut s = crate::Session::new(crate::Shot::new(600.0, 200.0), move || {
            let follow = |r: crate::NodeRef<crate::kind::Text>, to: crate::Signal<f32>| {
                let shown = r.shown();
                crate::effect(move || to.set(shown.get().map_or(0.0, |s| s.rect.w)));
            };
            follow(text_ref, label);
            let of_input: crate::NodeRef<crate::kind::Input> = input_ref;
            let shown = of_input.shown();
            crate::effect(move || field.set(shown.get().map_or(0.0, |s| s.rect.h)));
            col()
                .items_start()
                .font_family(FAMILY)
                .font_size(20.0)
                .child(text("AA").node_ref(text_ref))
                .child(input("AA").multiline().w(100.0).node_ref(input_ref))
                .child(
                    canvas(move |_| seen.set(TextBuffer::plain("AA", font()).size().x))
                        .size(10.0, 10.0),
                )
        })
        .unwrap();
        let line = field.get();
        assert!(label.get() < 100.0 && drawn.get() < 100.0);

        // 60 pixels to a letter.
        assert!(!s.needs_frame());
        assert_eq!(register_font(synthetic_ttf(FAMILY, 3000)), 1);
        assert!(s.needs_frame());
        s.advance(std::time::Duration::from_millis(50));
        assert!((label.get() - 120.0).abs() <= 1.0, "{}", label.get());
        assert!((drawn.get() - 120.0).abs() <= 1.0, "{}", drawn.get());
        assert!(field.get() > line, "the second letter is on another line");
    }

    #[test]
    fn inline_boxes_place_wrap_hit_and_move_cursor() {
        let ttf = synthetic_ttf("OrielInlineBoxFont", 1000);
        register_font(ttf);
        let font = Font::new(20.0)
            .family("OrielInlineBoxFont")
            .line_height(30.0);

        let runs = [
            TextRun::text("AA", font.clone()),
            TextRun::inline_box(InlineBox::new(42, 50.0, 18.0).baseline(14.0), font.clone()),
            TextRun::text("\nA", font.clone()),
            TextRun::inline_box(InlineBox::new(99, 80.0, 22.0), font.clone()),
        ];
        let mut buf = TextBuffer::new(&runs, TextOptions::default());
        let boxes = buf.inline_boxes();
        assert_eq!(boxes.len(), 2, "{boxes:?}");
        assert_eq!(boxes[0].id, 42);
        assert_eq!(boxes[0].row, 0);
        assert!((boxes[0].rect.x - 40.0).abs() <= 1.0, "{:?}", boxes[0]);
        assert!((boxes[0].rect.w - 50.0).abs() <= 0.1);
        assert!((boxes[0].baseline - (boxes[0].rect.y + 14.0)).abs() <= 0.1);

        assert_eq!(boxes[1].id, 99);
        assert_eq!(boxes[1].row, 1);
        assert!((boxes[1].rect.w - 80.0).abs() <= 0.1);

        // Moving cursor right from byte 2 (before first inline box `\u{FFFC}`, 3 bytes) steps over it to byte 5.
        let (next_off, _, _) = buf
            .motion(2, Affinity::Downstream, None, Motion::Next)
            .expect("moves past inline box");
        assert_eq!(next_off, 2 + OBJECT_REPLACEMENT.len());

        // Hit-testing on the right half of the first inline box lands after it.
        let (hit_off, _) = buf.hit((boxes[0].rect.x + 45.0, boxes[0].rect.y + 8.0));
        assert_eq!(hit_off, 2 + OBJECT_REPLACEMENT.len());

        // Wrapping at 60px pushes the 50px inline box after 40px "AA" onto the next visual row.
        buf.lay(Some(60.0));
        let wrapped = buf.inline_boxes();
        assert_eq!(wrapped[0].row, 1, "{wrapped:?}");
    }

    #[test]
    fn ink_rects_hug_glyph_metrics_tighter_than_line_leading() {
        let ttf = synthetic_ttf("OrielInkMetricsFont", 1000);
        register_font(ttf);
        // Font is 20px (ascent 16px + descent 4px = 20px ink) inside a 48px line-height box.
        let font = Font::new(20.0)
            .family("OrielInkMetricsFont")
            .line_height(48.0);
        let buf = TextBuffer::plain("AAAA", font);
        let sel = buf.selection_rects(1..3);
        let ink = buf.ink_rects(1..3);
        assert_eq!(sel.len(), 1);
        assert_eq!(ink.len(), 1);
        assert!((sel[0].h - 48.0).abs() <= 0.5, "{sel:?}");
        assert!(
            ink[0].rect.h < sel[0].h - 15.0,
            "ink rect ({:?}) should exclude line leading ({:?})",
            ink[0],
            sel[0]
        );
        assert!((ink[0].rect.x - sel[0].x).abs() <= 0.05);
        assert!((ink[0].rect.w - sel[0].w).abs() <= 0.05);
    }

    #[test]
    fn moving_mode_keeps_inter_glyph_spacing_invariant() {
        let ttf = synthetic_ttf("OrielMotionPhaseFont", 1000);
        register_font(ttf);
        let mut ts = TextSystem::new();
        let font = Font::new(17.0).family("OrielMotionPhaseFont");
        let mut buf = ts.buffer(&[("AAAA", &font)], TextOptions::default());
        ts.layout(&mut buf, None);

        let mut base = PlacedText::default();
        ts.glyphs_with_motion(&buf, (0.0, 0.0), 1.25, true, ALL, |_| [], &mut base)
            .unwrap();
        assert_eq!(base.glyphs.len(), 4);
        let base_gaps: Vec<f32> = base.glyphs.windows(2).map(|w| w[1].x - w[0].x).collect();
        let uploads_before = {
            let mut u = Vec::new();
            ts.take_uploads(&mut u);
            u.len()
        };
        assert!(uploads_before > 0);

        for frac in [0.11_f32, 0.27, 0.43, 0.68, 0.89] {
            let mut moved = PlacedText::default();
            ts.glyphs_with_motion(
                &buf,
                (10.0 + frac, 20.0 + frac),
                1.25,
                true,
                ALL,
                |_| [],
                &mut moved,
            )
            .unwrap();
            let gaps: Vec<f32> = moved.glyphs.windows(2).map(|w| w[1].x - w[0].x).collect();
            for (a, b) in base_gaps.iter().zip(&gaps) {
                assert!(
                    (a - b).abs() < 1e-4,
                    "inter-glyph spacing drifted under subpixel scroll: {base_gaps:?} vs {gaps:?}"
                );
            }
        }
        // Moving across subpixel origins must reuse cached subpixel bins with zero new uploads.
        let mut extra_uploads = Vec::new();
        ts.take_uploads(&mut extra_uploads);
        assert_eq!(extra_uploads.len(), 0);
    }
}
