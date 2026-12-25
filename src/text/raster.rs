//! Glyph rasterization with skrifa: COLR glyphs through `colr`, embedded
//! color bitmaps (CBDT, sbix) scaled from the nearest strike, and outlines
//! hinted by skrifa and filled into coverage masks by tiny-skia.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use rustc_hash::FxHasher;
use skrifa::bitmap::{BitmapData, Origin};
use skrifa::instance::{LocationRef, NormalizedCoord, Size};
use skrifa::outline::{
    DrawSettings, Engine, HintingInstance, HintingOptions, OutlineGlyphCollection, SmoothMode,
    Target,
};
use skrifa::raw::TableProvider;
use skrifa::{FontRef, GlyphId, MetadataProvider};
use tiny_skia as ts;

use crate::text::blur;
use crate::text::colr::{self, PathPen};

/// How far past a whole pixel a glyph begins across, in quarters of one.
/// Up and down it is on whole pixels, which hinting has fitted it to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubpixelBin {
    Zero,
    One,
    Two,
    Three,
}

impl SubpixelBin {
    /// Splits a physical coordinate into an integer pixel origin and a quarter-pixel bin.
    pub fn split(pos: f32) -> (i32, Self) {
        let scaled = (pos * 4.0).round() as i32;
        let base = scaled.div_euclid(4);
        let bin = match scaled.rem_euclid(4) {
            0 => Self::Zero,
            1 => Self::One,
            2 => Self::Two,
            _ => Self::Three,
        };
        (base, bin)
    }

    pub fn as_float(self) -> f32 {
        match self {
            Self::Zero => 0.0,
            Self::One => 0.25,
            Self::Two => 0.5,
            Self::Three => 0.75,
        }
    }
}

/// Cache key identifying a rasterized glyph in the atlas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GlyphKey {
    pub font_id: u64,
    pub font_index: u32,
    pub glyph_id: u32,
    pub size_bits: u32,
    pub coords_hash: u64,
    pub x_bin: SubpixelBin,
    /// Synthetic oblique skew angle in degrees (0 when none).
    pub skew: i8,
    /// For the blurred shadow of the glyph, the standard deviation of its
    /// blur, in quarters of a physical pixel; 0 for the glyph itself.
    pub blur: u16,
}

pub fn hash_coords<T: Hash>(coords: &[T]) -> u64 {
    if coords.is_empty() {
        return 0;
    }
    let mut h = FxHasher::default();
    coords.hash(&mut h);
    h.finish()
}

/// A rasterized glyph: bitmap placement relative to the glyph origin (y up).
pub struct GlyphImage {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    /// Premultiplied RGBA8 rather than an R8 coverage mask.
    pub color: bool,
    pub data: Vec<u8>,
}

/// Largest glyph bitmap, in pixels per side.
const MAX_SIZE: u32 = 1024;

/// Hinting that only snaps vertically, so glyphs keep the advances (and
/// subpixel positions) parley laid them out with.
const HINTING: HintingOptions = HintingOptions {
    engine: Engine::AutoFallback,
    target: Target::Smooth {
        mode: SmoothMode::Light,
        symmetric_rendering: true,
        preserve_linear_metrics: true,
    },
};

#[derive(Default)]
pub struct Rasterizer {
    /// By face, size and variation coordinates; building one runs the font's `prep` program.
    hinters: HashMap<(u64, u32, u32, u64), Option<HintingInstance>>,
}

impl Rasterizer {
    /// Rasterizes the glyph of `key` from face `key.font_index` of the font
    /// file `data`, or its shadow blurred, if `key.blur` says it is.
    pub fn render(
        &mut self,
        data: &[u8],
        key: GlyphKey,
        coords: impl ExactSizeIterator<Item = i16>,
    ) -> Option<GlyphImage> {
        let font = FontRef::from_index(data, key.font_index).ok()?;
        let glyph = GlyphId::new(key.glyph_id);
        let size = f32::from_bits(key.size_bits);
        let len = coords.len();
        let mut stack = [NormalizedCoord::default(); 8];
        let heap: Vec<NormalizedCoord>;
        let norm: &[NormalizedCoord] = if len <= stack.len() {
            for (dst, bits) in stack.iter_mut().zip(coords) {
                *dst = NormalizedCoord::from_bits(bits);
            }
            &stack[..len]
        } else {
            heap = coords.map(NormalizedCoord::from_bits).collect();
            &heap
        };
        let location = LocationRef::new(norm);
        let image = colr::rasterize(&font, glyph, size, location)
            .or_else(|| bitmap(&font, glyph, size))
            .or_else(|| self.outline(&font, key, glyph, size, location))?;
        if key.blur == 0 {
            return Some(image);
        }
        Some(blur::blurred(&image, key.blur as f32 / 4.0))
    }

    /// Drops the hinting instances; they are built again on demand.
    pub fn clear(&mut self) {
        self.hinters.clear();
    }

    fn outline(
        &mut self,
        font: &FontRef,
        key: GlyphKey,
        glyph: GlyphId,
        size: f32,
        location: LocationRef<'_>,
    ) -> Option<GlyphImage> {
        let outlines = font.outline_glyphs();
        let outline = outlines.get(glyph)?;
        let hinter = self.hinter(&outlines, key, size, location);
        let settings = match hinter {
            Some(h) => DrawSettings::hinted(h, false),
            None => DrawSettings::unhinted(Size::new(size), location),
        };
        let mut pen = PathPen(ts::PathBuilder::new());
        outline.draw(settings, &mut pen).ok()?;
        let path = pen.0.finish()?;

        // Subpixel offset and synthetic oblique skew.
        let dx = key.x_bin.as_float();
        let skew = if key.skew != 0 {
            (key.skew as f32).to_radians().tan()
        } else {
            0.0
        };
        let path = path.transform(ts::Transform::from_row(1.0, 0.0, skew, 1.0, dx, 0.0))?;

        let b = path.bounds();
        let left = b.left().floor();
        let top = b.bottom().ceil();
        let width = (b.right().ceil() - left) as u32;
        let height = (top - b.top().floor()) as u32;
        if width == 0 || height == 0 || width > MAX_SIZE || height > MAX_SIZE {
            return None;
        }
        let mut mask = ts::Mask::new(width, height)?;
        mask.fill_path(
            &path,
            ts::FillRule::Winding,
            true,
            ts::Transform::from_row(1.0, 0.0, 0.0, -1.0, -left, top),
        );
        Some(GlyphImage {
            left: left as i32,
            top: top as i32,
            width,
            height,
            color: false,
            data: mask.take(),
        })
    }

    fn hinter(
        &mut self,
        outlines: &OutlineGlyphCollection,
        key: GlyphKey,
        size: f32,
        location: LocationRef<'_>,
    ) -> Option<&HintingInstance> {
        self.hinters
            .entry((key.font_id, key.font_index, key.size_bits, key.coords_hash))
            .or_insert_with(|| {
                HintingInstance::new(outlines, Size::new(size), location, HINTING).ok()
            })
            .as_ref()
    }
}

/// An embedded color bitmap, scaled from the strike closest to `size`.
/// Monochrome strikes are left to the outline.
fn bitmap(font: &FontRef, glyph: GlyphId, size: f32) -> Option<GlyphImage> {
    let g = font
        .bitmap_strikes()
        .glyph_for_size(Size::new(size), glyph)?;
    let src = match g.data {
        BitmapData::Png(png) => ts::Pixmap::decode_png(png).ok()?,
        BitmapData::Bgra(bgra) => {
            let mut rgba = bgra.to_vec();
            for px in rgba.chunks_exact_mut(4) {
                px.swap(0, 2);
            }
            ts::Pixmap::from_vec(rgba, ts::IntSize::from_wh(g.width, g.height)?)?
        }
        BitmapData::Mask(_) => return None,
    };
    let (sx, sy) = (size / g.ppem_x, size / g.ppem_y);
    // Outer bearings are in font units, inner ones in strike pixels.
    let units = size / font.head().ok()?.units_per_em() as f32;
    let x0 = g.bearing_x * units + g.inner_bearing_x * sx;
    let mut y1 = g.bearing_y * units + g.inner_bearing_y * sy;
    if g.placement_origin == Origin::BottomLeft {
        y1 += src.height() as f32 * sy;
    }
    let x1 = x0 + src.width() as f32 * sx;
    let y0 = y1 - src.height() as f32 * sy;

    let left = x0.floor();
    let top = y1.ceil();
    let width = (x1.ceil() - left) as u32;
    let height = (top - y0.floor()) as u32;
    if width == 0 || height == 0 || width > MAX_SIZE || height > MAX_SIZE {
        return None;
    }
    let mut out = ts::Pixmap::new(width, height)?;
    out.draw_pixmap(
        0,
        0,
        src.as_ref(),
        &ts::PixmapPaint {
            quality: ts::FilterQuality::Bilinear,
            ..Default::default()
        },
        ts::Transform::from_row(sx, 0.0, 0.0, sy, x0 - left, top - y1),
        None,
    );
    Some(GlyphImage {
        left: left as i32,
        top: top as i32,
        width,
        height,
        color: true,
        data: out.take(),
    })
}
