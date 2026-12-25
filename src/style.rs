//! What an element looks like, apart from its layout (which is Taffy's
//! `Style`, set through the builder methods of `Element`).

use std::rc::Rc;

/// An sRGB color with straight (not premultiplied) alpha, each part 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const TRANSPARENT: Color = Color::rgba(0.0, 0.0, 0.0, 0.0);
    pub const BLACK: Color = Color::rgba(0.0, 0.0, 0.0, 1.0);
    pub const WHITE: Color = Color::rgba(1.0, 1.0, 1.0, 1.0);

    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// `0xRRGGBB`, opaque.
    pub const fn hex(rgb: u32) -> Self {
        Self::rgba(
            ((rgb >> 16) & 0xff) as f32 / 255.0,
            ((rgb >> 8) & 0xff) as f32 / 255.0,
            (rgb & 0xff) as f32 / 255.0,
            1.0,
        )
    }

    /// From the shared palette's opaque sRGB value.
    pub const fn from_rgb(rgb: oriel_ui_palette::Rgb) -> Self {
        let [r, g, b] = rgb.to_f32();
        Self::rgba(r, g, b, 1.0)
    }

    /// Rounded to 8-bit sRGB channels (alpha dropped).
    pub fn to_rgb(self) -> oriel_ui_palette::Rgb {
        let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        oriel_ui_palette::Rgb::new(c(self.r), c(self.g), c(self.b))
    }

    /// Formatted as `"#rrggbb"` (alpha dropped).
    pub fn to_hex(self) -> String {
        self.to_rgb().to_hex()
    }

    /// The same color with its alpha multiplied by `a`.
    pub const fn alpha(self, a: f32) -> Self {
        Self::rgba(self.r, self.g, self.b, self.a * a)
    }

    /// This color `t` of the way (0 to 1) to `other`, each part straight:
    /// what laying `other` over this at that alpha would show, kept opaque
    /// (an accent a little lighter while hovered, where a translucent one
    /// would let what is under it through).
    pub fn mix(self, other: Color, t: f32) -> Self {
        let m = |a: f32, b: f32| a + (b - a) * t;
        Self::rgba(
            m(self.r, other.r),
            m(self.g, other.g),
            m(self.b, other.b),
            m(self.a, other.a),
        )
    }

    pub(crate) fn to_array(self) -> [f32; 4] {
        [self.r, self.g, self.b, self.a]
    }
}

impl From<oriel_ui_palette::Rgb> for Color {
    fn from(rgb: oriel_ui_palette::Rgb) -> Self {
        Self::from_rgb(rgb)
    }
}

/// A box shadow: its box moved by (x, y), grown by `spread` and blurred by
/// `blur` (as CSS has it, about twice the standard deviation of the blur),
/// all in logical pixels. It is drawn under the element and outside it,
/// not inside its own box; or, `inset`, inside its border, over its
/// background and under its children, as if the box were a hole in what
/// is around it, which `spread` draws in.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Shadow {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Color,
    pub inset: bool,
}

impl Shadow {
    pub fn new(x: f32, y: f32, blur: f32, color: Color) -> Self {
        Self {
            x,
            y,
            blur,
            spread: 0.0,
            color,
            inset: false,
        }
    }

    pub fn spread(mut self, spread: f32) -> Self {
        self.spread = spread;
        self
    }

    /// Inside the element rather than outside it.
    pub fn inset(mut self) -> Self {
        self.inset = true;
        self
    }
}

/// The shadow of text: its glyphs again, moved by (x, y) logical pixels
/// (whole physical pixels, so that it is as sharp as they are) and drawn
/// in `color` under them, a color glyph's as its outline in that color.
/// Unblurred, it is the line of light under the label of a bevelled
/// button, or of shade over it; blurred by `blur` (as CSS has it, about
/// twice the standard deviation of the blur, in logical pixels) it is the
/// soft shade that keeps a label readable over a picture. It is a text's
/// own, which its spans have unless they say otherwise; `TextShadow::NONE`
/// gives one none. A text may have several (`TextShadows`).
///
/// A blurred shadow is each glyph blurred on its own, kept beside the
/// glyph itself, so another blur is new glyphs to blur: one changed now
/// and then is only painted again, but one that glides blurs every glyph
/// at each step of the way. Shadows blurred alike share their glyphs;
/// each other blur is the glyphs blurred again, and kept again.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TextShadow {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub color: Color,
}

impl TextShadow {
    /// No shadow, for a span of a text that has one.
    pub const NONE: TextShadow = TextShadow::new(0.0, 0.0, Color::TRANSPARENT);

    /// The largest standard deviation a blur is given, in physical pixels:
    /// what is blurred more is no softer.
    const MAX_SIGMA: f32 = 64.0;

    pub const fn new(x: f32, y: f32, color: Color) -> Self {
        Self {
            x,
            y,
            blur: 0.0,
            color,
        }
    }

    /// Blurred by `blur` logical pixels.
    pub const fn blur(mut self, blur: f32) -> Self {
        self.blur = blur;
        self
    }

    /// How far it goes out of the glyphs it is the shadow of.
    pub(crate) fn reach(self) -> f32 {
        1.5 * self.blur.max(0.0) + self.x.abs().max(self.y.abs())
    }

    /// The standard deviation of its blur at `scale`, in physical pixels,
    /// in quarters of one, so that a blur that differs by less than a
    /// quarter is the same glyphs; 0 when it is too little to be blurred.
    pub(crate) fn sigma(self, scale: f32) -> f32 {
        let sigma = (self.blur * 0.5 * scale).clamp(0.0, Self::MAX_SIGMA);
        (sigma * 4.0).round() / 4.0
    }
}

/// The shadows of a text, the first drawn over the others, as CSS has it:
/// a tight one that keeps the edges of the glyphs over a wide soft one
/// that shades what is around them, say, so that a label reads over any
/// picture. Every glyph's shadows are under every glyph, and each shadow
/// of all of them under the one before it. Shared rather than copied, and
/// none at all is nothing to share, so they are cheap to clone and keep.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TextShadows(Option<Rc<[TextShadow]>>);

impl TextShadows {
    /// None at all, for a span of a text that has some.
    pub const NONE: TextShadows = TextShadows(None);

    fn of(s: Rc<[TextShadow]>) -> Self {
        Self((!s.is_empty()).then_some(s))
    }

    pub(crate) fn as_slice(&self) -> &[TextShadow] {
        self.0.as_deref().unwrap_or(&[])
    }

    /// How far they go out of the glyphs they are the shadows of.
    pub(crate) fn reach(&self) -> f32 {
        self.as_slice()
            .iter()
            .map(|s| s.reach())
            .fold(0.0, f32::max)
    }
}

impl From<TextShadow> for TextShadows {
    fn from(s: TextShadow) -> Self {
        Self::of(Rc::new([s]))
    }
}

impl<const N: usize> From<[TextShadow; N]> for TextShadows {
    fn from(s: [TextShadow; N]) -> Self {
        Self::of(Rc::new(s))
    }
}

impl From<Vec<TextShadow>> for TextShadows {
    fn from(s: Vec<TextShadow>) -> Self {
        Self::of(s.into())
    }
}

impl FromIterator<TextShadow> for TextShadows {
    fn from_iter<I: IntoIterator<Item = TextShadow>>(iter: I) -> Self {
        Self::of(iter.into_iter().collect())
    }
}

/// How an input's cursor looks while it is typed into: whether it blinks
/// or pulses, its color and width, and whether it glides. The theme has
/// one (`Theme::caret`) that every input follows unless told its own
/// (`El<kind::Input>::caret`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Caret {
    pub motion: CaretMotion,
    /// Its color; `None` is the text's.
    pub color: Option<Color>,
    /// How wide it is, in logical pixels: drawn on whole physical pixels,
    /// one at least.
    pub width: f32,
    /// It glides to where it goes along a line, as it is moved or typed
    /// on, rather than jumping there; to another line it still jumps.
    pub smooth: bool,
}

impl Default for Caret {
    /// Blinking, in the text's color, a pixel wide, jumping.
    fn default() -> Self {
        Self {
            motion: CaretMotion::Blink,
            color: None,
            width: 1.0,
            smooth: false,
        }
    }
}

/// What a cursor does by itself while it is left where it is. Moved or
/// typed on, it shows whole again and starts over; left for about ten
/// seconds, it stays still and shown, so that an input nobody types into
/// does not keep its window drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaretMotion {
    /// Always shown, whole.
    Still,
    /// Shown and hidden in turn.
    #[default]
    Blink,
    /// Shrinks from both ends to its middle and grows back, a little
    /// while still between.
    Pulse,
}

/// The shadows of an element, the first drawn over the others, as CSS has
/// it: outside ones under the background, inset ones over it. Shared rather
/// than copied, so a look that has some is cheap to clone and no bigger.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shadows(pub(crate) Rc<[Shadow]>);

impl Shadows {
    /// How far out of its box the shadows reach.
    pub(crate) fn reach(&self) -> f32 {
        self.0
            .iter()
            .filter(|s| !s.inset)
            .map(|s| 1.5 * s.blur + s.spread.max(0.0) + s.x.abs().max(s.y.abs()))
            .fold(0.0, f32::max)
    }
}

impl From<Shadow> for Shadows {
    fn from(s: Shadow) -> Self {
        Self(Rc::new([s]))
    }
}

impl<const N: usize> From<[Shadow; N]> for Shadows {
    fn from(s: [Shadow; N]) -> Self {
        Self(Rc::new(s))
    }
}

impl From<Vec<Shadow>> for Shadows {
    fn from(s: Vec<Shadow>) -> Self {
        Self(s.into())
    }
}

impl FromIterator<Shadow> for Shadows {
    fn from_iter<I: IntoIterator<Item = Shadow>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}

/// A color of a gradient and where along it it is (0 at its start, 1 at
/// its end). A plain `Color` is a stop with no place of its own, put
/// halfway between the stops on either side of it that have one (the
/// first at 0 and the last at 1 when they have none), as CSS has it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stop {
    pub at: Option<f32>,
    pub color: Color,
}

impl From<Color> for Stop {
    fn from(color: Color) -> Self {
        Self { at: None, color }
    }
}

impl From<(f32, Color)> for Stop {
    fn from((at, color): (f32, Color)) -> Self {
        Self {
            at: Some(at),
            color,
        }
    }
}

/// Which way a gradient goes over the box it fills.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum GradientForm {
    /// Along a line through the center at this angle from straight up,
    /// clockwise, long enough that the corners get the end colors.
    Linear(f32),
    /// Out from a point (fractions of the box's width and height) in an
    /// ellipse of the box's proportions, ending at the farthest corner.
    Radial { x: f32, y: f32 },
}

/// A background that goes from color to color across an element's box,
/// mixed as CSS mixes them (premultiplied, in sRGB). It fills the box
/// and what its shape adds, with the box's size: the parts of a shape
/// that go out of the box take the end colors.
///
/// It is shared rather than copied: cloning one is cheap, and a look that
/// has one is no bigger than one with a color.
#[derive(Debug, Clone, PartialEq)]
pub struct Gradient(pub(crate) Rc<GradientOf>);

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct GradientOf {
    pub form: GradientForm,
    /// Each stop's place, never less than the one before it.
    pub stops: Vec<(f32, Color)>,
}

impl Gradient {
    /// Along a line at `angle` from straight up, clockwise: 0° goes up,
    /// 90° to the right, 180° down.
    pub fn linear<S: Into<Stop>>(angle: crate::Angle, stops: impl IntoIterator<Item = S>) -> Self {
        Self(Rc::new(GradientOf {
            form: GradientForm::Linear(angle.radians()),
            stops: place_stops(stops),
        }))
    }

    /// Out from the center to the farthest corner, in an ellipse of the
    /// box's proportions; `at` moves where it comes from.
    pub fn radial<S: Into<Stop>>(stops: impl IntoIterator<Item = S>) -> Self {
        Self(Rc::new(GradientOf {
            form: GradientForm::Radial { x: 0.5, y: 0.5 },
            stops: place_stops(stops),
        }))
    }

    /// Where a radial gradient comes from, as fractions of the box's width
    /// and height (0.5, 0.5 is its center). A linear one is not moved.
    pub fn at(mut self, x: f32, y: f32) -> Self {
        if let GradientForm::Radial { .. } = self.0.form {
            Rc::make_mut(&mut self.0).form = GradientForm::Radial { x, y };
        }
        self
    }
}

/// The stops with every place filled in: the first at 0 and the last at
/// 1 if they have none, those between spread evenly, and none before the
/// one before it.
fn place_stops<S: Into<Stop>>(stops: impl IntoIterator<Item = S>) -> Vec<(f32, Color)> {
    let mut stops: Vec<Stop> = stops.into_iter().map(Into::into).collect();
    if stops.is_empty() {
        stops.push(Color::TRANSPARENT.into());
    }
    let last = stops.len() - 1;
    stops[0].at.get_or_insert(0.0);
    stops[last].at.get_or_insert(1.0);
    let mut placed = Vec::with_capacity(stops.len());
    let mut floor = f32::MIN;
    let mut i = 0;
    while i < stops.len() {
        if let Some(at) = stops[i].at {
            floor = floor.max(at);
            placed.push((floor, stops[i].color));
            i += 1;
            continue;
        }
        // A run of stops with no place, between `floor` and the next that has one.
        let end = (i..stops.len()).find(|&j| stops[j].at.is_some()).unwrap();
        let to = stops[end].at.unwrap().max(floor);
        let n = (end - i + 1) as f32;
        for (k, s) in stops[i..end].iter().enumerate() {
            placed.push((floor + (to - floor) * (k + 1) as f32 / n, s.color));
        }
        i = end;
    }
    placed
}

/// What fills an element's box, or its border.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Fill {
    Color(Color),
    Gradient(Gradient),
}

/// The parts of how an element looks that change without changing its
/// layout, so that they can differ while it is hovered, pressed or focused.
/// What is left unset is taken from the element's own look (and the text
/// color from its parent).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Look {
    pub(crate) background: Option<Fill>,
    pub(crate) border_color: Option<Fill>,
    pub(crate) shadows: Option<Shadows>,
    pub(crate) color: Option<Color>,
    pub(crate) opacity: Option<f32>,
    pub(crate) underline: Option<bool>,
    pub(crate) strikethrough: Option<bool>,
}

impl Look {
    pub fn background(mut self, c: Color) -> Self {
        self.background = Some(Fill::Color(c));
        self
    }

    /// A gradient in place of the background color (and the other way
    /// round: whichever is set last, or by the state over the other).
    pub fn gradient(mut self, g: Gradient) -> Self {
        self.background = Some(Fill::Gradient(g));
        self
    }

    pub fn border_color(mut self, c: Color) -> Self {
        self.border_color = Some(Fill::Color(c));
        self
    }

    /// A gradient in place of the border's color (and the other way round,
    /// as for the background). It lies over the whole box, as a gradient
    /// of the background does, so the same one given to both lines up.
    pub fn border_gradient(mut self, g: Gradient) -> Self {
        self.border_color = Some(Fill::Gradient(g));
        self
    }

    /// One shadow, outside or `inset`, in place of whatever shadows the
    /// look under this one has.
    pub fn shadow(mut self, s: Shadow) -> Self {
        self.shadows = Some(s.into());
        self
    }

    /// Several shadows, the first drawn over the others, in place of
    /// whatever the look under this one has: they are one property, so a
    /// look while focused that adds a ring gives the others again too.
    pub fn shadows(mut self, s: impl Into<Shadows>) -> Self {
        self.shadows = Some(s.into());
        self
    }

    /// The color of text in the element, which its children inherit.
    pub fn color(mut self, c: Color) -> Self {
        self.color = Some(c);
        self
    }

    /// Multiplies the alpha of everything the element and its children
    /// draw. Children that overlap show through each other, since nothing
    /// is drawn apart and then blended as a whole.
    pub fn opacity(mut self, o: f32) -> Self {
        self.opacity = Some(o);
        self
    }

    /// A line under the text in the element, which its children inherit
    /// (false takes away one they would).
    pub fn underline(mut self, on: bool) -> Self {
        self.underline = Some(on);
        self
    }

    /// A line through the text in the element, inherited as `underline` is.
    pub fn strikethrough(mut self, on: bool) -> Self {
        self.strikethrough = Some(on);
        self
    }

    /// This look with what `top` sets put over it.
    pub(crate) fn under(&self, top: &Look) -> Look {
        Look {
            background: top.background.clone().or_else(|| self.background.clone()),
            border_color: top
                .border_color
                .clone()
                .or_else(|| self.border_color.clone()),
            shadows: top.shadows.clone().or_else(|| self.shadows.clone()),
            color: top.color.or(self.color),
            opacity: top.opacity.or(self.opacity),
            underline: top.underline.or(self.underline),
            strikethrough: top.strikethrough.or(self.strikethrough),
        }
    }
}

/// The lines drawn with a text's glyphs, as its element and those above it
/// say: carried down as its color is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Lines {
    pub under: bool,
    pub through: bool,
}

impl Lines {
    /// These, but for what `look` says itself.
    pub fn with(self, look: &Look) -> Lines {
        Lines {
            under: look.underline.unwrap_or(self.under),
            through: look.strikethrough.unwrap_or(self.through),
        }
    }

    pub fn any(self) -> bool {
        self.under || self.through
    }
}

/// Where the lines of a text go across its box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextAlign {
    /// Where its paragraph begins: the left, or the right for
    /// right-to-left writing.
    #[default]
    Start,
    Center,
    /// Where its paragraph ends.
    End,
    /// Stretched to both sides, but for the last line of each paragraph.
    Justify,
}

/// Where text cut off to fit its box is marked with "…".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ellipsis {
    /// The start is left out: "…ng/file.txt".
    Start,
    /// The middle: "/home/…/file.txt", for paths and names whose ends say most.
    Middle,
    /// The end: "A long titl…".
    End,
}

/// The font text is set in, which children inherit.
#[derive(Debug, Clone, PartialEq)]
pub struct Font {
    /// A family name, or `sans-serif`, `serif` or `monospace`; `None` is sans-serif.
    pub family: Option<Rc<str>>,
    /// In logical pixels.
    pub size: f32,
    pub weight: u16,
    /// Set in the family's italic (or, failing that, oblique) faces.
    pub italic: bool,
    /// In logical pixels; `None` is 1.25 times the size.
    pub line_height: Option<f32>,
}

impl Default for Font {
    fn default() -> Self {
        Self {
            family: None,
            size: 14.0,
            weight: 400,
            italic: false,
            line_height: None,
        }
    }
}

impl Font {
    pub fn new(size: f32) -> Self {
        Self {
            size,
            ..Self::default()
        }
    }

    pub fn family(mut self, family: impl Into<Rc<str>>) -> Self {
        self.family = Some(family.into());
        self
    }

    pub fn weight(mut self, weight: u16) -> Self {
        self.weight = weight;
        self
    }

    pub fn bold(self) -> Self {
        self.weight(700)
    }

    pub fn italic(mut self, italic: bool) -> Self {
        self.italic = italic;
        self
    }

    pub fn line_height(mut self, line_height: f32) -> Self {
        self.line_height = Some(line_height);
        self
    }
}

/// What an element changes of the font it inherits.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct FontPatch {
    pub family: Option<Rc<str>>,
    pub size: Option<f32>,
    pub weight: Option<u16>,
    pub italic: Option<bool>,
    pub line_height: Option<f32>,
}

impl Font {
    pub(crate) fn patched(&self, p: &FontPatch) -> Font {
        Font {
            family: p.family.clone().or_else(|| self.family.clone()),
            size: p.size.unwrap_or(self.size),
            weight: p.weight.unwrap_or(self.weight),
            italic: p.italic.unwrap_or(self.italic),
            line_height: p.line_height.or(self.line_height),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(g: &Gradient) -> Vec<f32> {
        g.0.stops.iter().map(|s| s.0).collect()
    }

    #[test]
    fn stops_with_no_place_are_spread_between_those_that_have_one() {
        let (a, b) = (Color::BLACK, Color::WHITE);
        let g = Gradient::radial([a, b, a, b, a]);
        assert_eq!(places(&g), [0.0, 0.25, 0.5, 0.75, 1.0]);
        let g = Gradient::radial([
            Stop::from(a),
            (0.2, b).into(),
            a.into(),
            a.into(),
            (0.8, b).into(),
        ]);
        let p = places(&g);
        assert_eq!(p[0], 0.0);
        assert!(
            (p[2] - 0.4).abs() < 1e-6 && (p[3] - 0.6).abs() < 1e-6,
            "{p:?}"
        );
        assert_eq!(p[4], 0.8);
    }

    #[test]
    fn no_stop_comes_before_the_one_before_it() {
        let (a, b) = (Color::BLACK, Color::WHITE);
        let g = Gradient::radial([Stop::from((0.6, a)), (0.3, b).into(), a.into()]);
        assert_eq!(places(&g), [0.6, 0.6, 1.0]);
    }

    #[test]
    fn a_gradient_of_one_color_is_that_color() {
        let g = Gradient::linear(crate::Angle::deg(90.0), [Color::WHITE]);
        assert_eq!(g.0.stops, [(0.0, Color::WHITE)]);
    }
}
