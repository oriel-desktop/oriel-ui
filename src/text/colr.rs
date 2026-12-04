//! COLR color glyphs (emoji fonts such as Noto Color Emoji): skrifa walks the
//! glyph's paint graph (COLRv0 layers or a COLRv1 paint tree) and tiny-skia
//! rasterizes it. Output is premultiplied RGBA.

use skrifa::color::{Brush, ColorPainter, ColorStop, CompositeMode, Extend, Transform};
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::TableProvider;
use skrifa::{FontRef, GlyphId, MetadataProvider};
use tiny_skia as ts;

use crate::text::raster::GlyphImage;

pub fn rasterize<'a>(
    font: &FontRef<'a>,
    glyph: GlyphId,
    px_size: f32,
    location: LocationRef<'a>,
) -> Option<GlyphImage> {
    let color = font.color_glyphs().get(glyph)?;
    let upem = font.head().ok()?.units_per_em() as f32;
    let scale = px_size / upem;
    let bbox = color
        .bounding_box(location, Size::new(px_size))
        .unwrap_or_else(|| {
            // No clip box: assume the em square above the baseline plus descent.
            skrifa::metrics::BoundingBox {
                x_min: 0.0,
                y_min: -px_size * 0.25,
                x_max: px_size,
                y_max: px_size,
            }
        });
    let left = bbox.x_min.floor();
    let top = bbox.y_max.ceil();
    let width = (bbox.x_max.ceil() - left).max(1.0) as u32;
    let height = (top - bbox.y_min.floor()).max(1.0) as u32;
    if width > 1024 || height > 1024 {
        return None;
    }
    let palette: Vec<[u8; 4]> = font
        .color_palettes()
        .get(0)
        .map(|p| {
            p.colors()
                .iter()
                .map(|c| [c.red, c.green, c.blue, c.alpha])
                .collect()
        })
        .unwrap_or_default();
    // Font units (y up) → bitmap pixels (y down).
    let base = ts::Transform::from_row(scale, 0.0, 0.0, -scale, -left, top);
    let mut painter = Painter {
        font: font.clone(),
        location,
        palette,
        transforms: vec![base],
        clips: vec![None],
        layers: vec![(ts::Pixmap::new(width, height)?, CompositeMode::SrcOver)],
        size: (width, height),
    };
    color.paint(location, &mut painter).ok()?;
    let (pixmap, _) = painter.layers.pop()?;
    Some(GlyphImage {
        left: left as i32,
        top: top as i32,
        width,
        height,
        color: true,
        data: pixmap.take(),
    })
}

struct Painter<'a> {
    font: FontRef<'a>,
    location: LocationRef<'a>,
    palette: Vec<[u8; 4]>,
    transforms: Vec<ts::Transform>,
    clips: Vec<Option<ts::Mask>>,
    layers: Vec<(ts::Pixmap, CompositeMode)>,
    size: (u32, u32),
}

pub(crate) struct PathPen(pub(crate) ts::PathBuilder);

impl OutlinePen for PathPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.0.quad_to(cx0, cy0, x, y);
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.0.cubic_to(cx0, cy0, cx1, cy1, x, y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

fn to_ts(t: &Transform) -> ts::Transform {
    ts::Transform::from_row(t.xx, t.yx, t.xy, t.yy, t.dx, t.dy)
}

fn blend(mode: CompositeMode) -> ts::BlendMode {
    use ts::BlendMode as B;
    match mode {
        CompositeMode::Clear => B::Clear,
        CompositeMode::Src => B::Source,
        CompositeMode::Dest => B::Destination,
        CompositeMode::DestOver => B::DestinationOver,
        CompositeMode::SrcIn => B::SourceIn,
        CompositeMode::DestIn => B::DestinationIn,
        CompositeMode::SrcOut => B::SourceOut,
        CompositeMode::DestOut => B::DestinationOut,
        CompositeMode::SrcAtop => B::SourceAtop,
        CompositeMode::DestAtop => B::DestinationAtop,
        CompositeMode::Xor => B::Xor,
        CompositeMode::Plus => B::Plus,
        CompositeMode::Screen => B::Screen,
        CompositeMode::Overlay => B::Overlay,
        CompositeMode::Darken => B::Darken,
        CompositeMode::Lighten => B::Lighten,
        CompositeMode::ColorDodge => B::ColorDodge,
        CompositeMode::ColorBurn => B::ColorBurn,
        CompositeMode::HardLight => B::HardLight,
        CompositeMode::SoftLight => B::SoftLight,
        CompositeMode::Difference => B::Difference,
        CompositeMode::Exclusion => B::Exclusion,
        CompositeMode::Multiply => B::Multiply,
        CompositeMode::HslHue => B::Hue,
        CompositeMode::HslSaturation => B::Saturation,
        CompositeMode::HslColor => B::Color,
        CompositeMode::HslLuminosity => B::Luminosity,
        _ => B::SourceOver,
    }
}

impl Painter<'_> {
    fn transform(&self) -> ts::Transform {
        *self.transforms.last().unwrap()
    }

    fn color(&self, palette_index: u16, alpha: f32) -> ts::Color {
        // 0xFFFF is the text's foreground color; emoji rarely use it.
        let [r, g, b, a] = self
            .palette
            .get(palette_index as usize)
            .copied()
            .unwrap_or([0, 0, 0, 255]);
        ts::Color::from_rgba8(r, g, b, (a as f32 * alpha.clamp(0.0, 1.0)).round() as u8)
    }

    fn stops(&self, stops: &[ColorStop]) -> Vec<ts::GradientStop> {
        stops
            .iter()
            .map(|s| ts::GradientStop::new(s.offset, self.color(s.palette_index, s.alpha)))
            .collect()
    }

    fn push_clip_path(&mut self, path: Option<ts::Path>) {
        let t = self.transform();
        let (w, h) = self.size;
        let mask = path.and_then(|path| {
            let mut m = match self.clips.last().unwrap() {
                Some(m) => m.clone(),
                None => {
                    let mut m = ts::Mask::new(w, h)?;
                    m.fill_path(&path, ts::FillRule::Winding, true, t);
                    return Some(m);
                }
            };
            m.intersect_path(&path, ts::FillRule::Winding, true, t);
            Some(m)
        });
        // An empty or invalid path clips everything away.
        self.clips
            .push(Some(mask.unwrap_or_else(|| ts::Mask::new(w, h).unwrap())));
    }
}

fn spread(e: Extend) -> ts::SpreadMode {
    match e {
        Extend::Repeat => ts::SpreadMode::Repeat,
        Extend::Reflect => ts::SpreadMode::Reflect,
        _ => ts::SpreadMode::Pad,
    }
}

impl ColorPainter for Painter<'_> {
    fn push_transform(&mut self, transform: Transform) {
        let t = self.transform().pre_concat(to_ts(&transform));
        self.transforms.push(t);
    }

    fn pop_transform(&mut self) {
        if self.transforms.len() > 1 {
            self.transforms.pop();
        }
    }

    fn push_clip_glyph(&mut self, glyph_id: GlyphId) {
        let mut pen = PathPen(ts::PathBuilder::new());
        if let Some(outline) = self.font.outline_glyphs().get(glyph_id) {
            let _ = outline.draw(
                DrawSettings::unhinted(Size::unscaled(), self.location),
                &mut pen,
            );
        }
        self.push_clip_path(pen.0.finish());
    }

    fn push_clip_box(&mut self, b: skrifa::metrics::BoundingBox) {
        let rect = ts::Rect::from_ltrb(b.x_min, b.y_min, b.x_max, b.y_max);
        self.push_clip_path(rect.map(ts::PathBuilder::from_rect));
    }

    fn pop_clip(&mut self) {
        if self.clips.len() > 1 {
            self.clips.pop();
        }
    }

    fn fill(&mut self, brush: Brush<'_>) {
        let t = self.transform();
        let shader = match brush {
            Brush::Solid {
                palette_index,
                alpha,
            } => Some(ts::Shader::SolidColor(self.color(palette_index, alpha))),
            Brush::LinearGradient {
                p0,
                p1,
                color_stops,
                extend,
            } => ts::LinearGradient::new(
                ts::Point::from_xy(p0.x, p0.y),
                ts::Point::from_xy(p1.x, p1.y),
                self.stops(color_stops),
                spread(extend),
                t,
            ),
            Brush::RadialGradient {
                c0,
                r0,
                c1,
                r1,
                color_stops,
                extend,
            } => ts::RadialGradient::new(
                ts::Point::from_xy(c0.x, c0.y),
                r0,
                ts::Point::from_xy(c1.x, c1.y),
                r1,
                self.stops(color_stops),
                spread(extend),
                t,
            ),
            Brush::SweepGradient {
                c0,
                start_angle,
                end_angle,
                color_stops,
                extend,
            } => ts::SweepGradient::new(
                ts::Point::from_xy(c0.x, c0.y),
                start_angle,
                end_angle,
                self.stops(color_stops),
                spread(extend),
                t,
            ),
        };
        let Some(shader) = shader else { return };
        let (w, h) = self.size;
        let paint = ts::Paint {
            shader,
            anti_alias: true,
            ..Default::default()
        };
        let rect = ts::Rect::from_xywh(0.0, 0.0, w as f32, h as f32).unwrap();
        let mask = self.clips.last().unwrap().as_ref();
        let target = &mut self.layers.last_mut().unwrap().0;
        target.fill_rect(rect, &paint, ts::Transform::identity(), mask);
    }

    fn push_layer(&mut self, composite_mode: CompositeMode) {
        let (w, h) = self.size;
        if let Some(p) = ts::Pixmap::new(w, h) {
            self.layers.push((p, composite_mode));
        }
    }

    fn pop_layer(&mut self) {
        if self.layers.len() <= 1 {
            return;
        }
        let (layer, mode) = self.layers.pop().unwrap();
        let paint = ts::PixmapPaint {
            blend_mode: blend(mode),
            ..Default::default()
        };
        let target = &mut self.layers.last_mut().unwrap().0;
        target.draw_pixmap(
            0,
            0,
            layer.as_ref(),
            &paint,
            ts::Transform::identity(),
            None,
        );
    }
}
