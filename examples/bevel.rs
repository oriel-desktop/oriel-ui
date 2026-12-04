//! Buttons that stand a little off the page, as they did before flat
//! design: lighter at the top than at the bottom, with a thin highlight
//! along their top edge inside, a soft shadow under them, and pressed, a
//! gradient turned over, a shadow inside and the whole button a pixel
//! lower. Three boards of them: on a light, glazed page; on dark metal;
//! and one button's states and sizes beside a group pressed into the
//! page, a segmented control and a switch. Each label has a line of
//! light under it, or of shade over it: a `text_shadow` a pixel off.
//! `cargo run --example bevel`

use oriel_ui::spacing::Spacing;
use oriel_ui::*;

fn rgba(rgb: u32, a: f32) -> Color {
    Color::hex(rgb).alpha(a)
}

fn white(a: f32) -> Color {
    Color::WHITE.alpha(a)
}

fn black(a: f32) -> Color {
    Color::BLACK.alpha(a)
}

/// Each part of a color multiplied by `f`, as CSS's `brightness` has it:
/// what a button is while hovered.
fn bright(c: Color, f: f32) -> Color {
    Color::rgba(
        (c.r * f).min(1.0),
        (c.g * f).min(1.0),
        (c.b * f).min(1.0),
        c.a,
    )
}

/// From top to bottom, through these stops.
fn down(stops: &[(f32, Color)]) -> Gradient {
    Gradient::linear(Angle::deg(180.0), stops.iter().copied())
}

/// The same gradient a little brighter.
fn brighter(stops: &[(f32, Color)], f: f32) -> Gradient {
    down(
        &stops
            .iter()
            .map(|&(at, c)| (at, bright(c, f)))
            .collect::<Vec<_>>(),
    )
}

/// A shadow in CSS's words: x, y, blur.
fn sh(x: f32, y: f32, blur: f32, c: Color) -> Shadow {
    Shadow::new(x, y, blur, c)
}

/// One kind of button: how it is at rest and while pressed.
#[derive(Clone)]
struct Skin {
    rest: Vec<(f32, Color)>,
    pressed: Vec<(f32, Color)>,
    border: Color,
    ink: Color,
    /// The shadow of the text in it: light under dark text, shade over light.
    emboss: TextShadow,
    shadows: Vec<Shadow>,
    pressed_shadows: Vec<Shadow>,
    /// How much brighter it is while hovered.
    hover: f32,
    /// What it is while hovered instead of brighter, when it says.
    hover_rest: Option<Vec<(f32, Color)>>,
    hover_border: Option<Color>,
    ring: Color,
}

/// How big a button is.
#[derive(Clone, Copy)]
struct Size {
    h: f32,
    px: f32,
    font: f32,
    radius: f32,
}

const MEDIUM: Size = Size {
    h: 34.0,
    px: 16.0,
    font: 13.5,
    radius: 5.0,
};

/// A state a button is shown in whatever the pointer does, for the board
/// of states.
#[derive(Clone, Copy, PartialEq)]
enum Pin {
    None,
    Hover,
    Pressed,
}

/// A label of one line.
fn label(words: &str, size: f32, weight: u16) -> El<kind::Text> {
    text(words).nowrap().font_size(size).font_weight(weight)
}

/// An icon drawn in `color`: an SVG of a 16 by 16 box, stroked unless
/// `filled`, drawn in black and painted in `color` by `tint`.
fn icon(body: &str, color: Color, size: f32, filled: bool) -> El<kind::Image> {
    let paint = if filled {
        r#"fill="black" stroke="none""#
    } else {
        r#"fill="none" stroke="black" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round""#
    };
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16" {paint}>{body}</svg>"#
    );
    image(Image::bytes(svg.into_bytes()))
        .size(size, size)
        .tint(color)
}

const DOWNLOAD: &str =
    r#"<path d="M8 2.5v8"/><path d="M4.5 7 8 10.5 11.5 7"/><path d="M2.5 13h11"/>"#;
const PLUS: &str = r#"<path d="M3 8h10"/><path d="M8 3v10"/>"#;
const GEAR: &str = r#"<circle cx="8" cy="8" r="2.3"/><path d="M8 1.6v1.8M8 12.6v1.8M1.6 8h1.8M12.6 8h1.8M3.5 3.5l1.3 1.3M11.2 11.2l1.3 1.3M12.5 3.5l-1.3 1.3M4.8 11.2l-1.3 1.3"/>"#;
const DOTS: &str = r#"<circle cx="3.5" cy="8" r="1.2"/><circle cx="8" cy="8" r="1.2"/><circle cx="12.5" cy="8" r="1.2"/>"#;
const SYNC: &str = r#"<path d="M13.5 8a5.5 5.5 0 1 1-1.9-4.2"/><path d="M13.6 2.5v3.1h-3.1"/>"#;
const SPEAKER: &str =
    r#"<path d="M8.5 3 5.2 5.6H2.8v4.8h2.4L8.5 13z"/><path d="M11.2 6.1a2.8 2.8 0 0 1 0 3.8"/>"#;
const FULLSCREEN: &str = r#"<path d="M6 2.5H2.5V6"/><path d="M10 2.5h3.5V6"/><path d="M10 13.5h3.5V10"/><path d="M6 13.5H2.5V10"/>"#;

/// A button of `skin`, of `size`, holding `children`, shown in `pin`.
fn button_of(skin: &Skin, size: Size, pin: Pin, children: Vec<El>) -> El<kind::Div> {
    let i = Interaction::new();
    let rest = down(&skin.rest);
    let hovered = match &skin.hover_rest {
        Some(stops) => down(stops),
        None => brighter(&skin.rest, skin.hover),
    };
    let pressed = down(&skin.pressed);
    let shadows = Shadows::from(skin.shadows.clone());
    let pressed_shadows = Shadows::from(skin.pressed_shadows.clone());
    let ringed: Shadows = skin
        .shadows
        .iter()
        .copied()
        .chain([sh(0.0, 0.0, 0.0, skin.ring).spread(2.0)])
        .collect();
    let (base, base_shadows) = match pin {
        Pin::None => (rest, shadows),
        Pin::Hover => (hovered.clone(), shadows),
        Pin::Pressed => (pressed.clone(), pressed_shadows.clone()),
    };
    let hover_border = skin.hover_border;
    let mut el = row()
        .h(size.h)
        .px(size.px)
        .min_w(44.0)
        .gap(7.0)
        .center()
        .radius(size.radius)
        .border(1.0, skin.border)
        .gradient(base)
        .shadows(base_shadows)
        .color(skin.ink)
        .cursor(Cursor::Pointer)
        .interaction(i)
        .focused(move |l| l.shadows(ringed.clone()))
        .children(children);
    if pin == Pin::None {
        el = el
            .hover(move |l| {
                let l = l.gradient(hovered.clone());
                match hover_border {
                    Some(c) => l.border_color(c),
                    None => l,
                }
            })
            .active(move |l| l.gradient(pressed.clone()).shadows(pressed_shadows.clone()))
            // A pixel lower while pressed, its shadows with it.
            .offset_y(move || if i.pressed() { 1.0 } else { 0.0 });
    } else if pin == Pin::Pressed {
        el = el.offset_y(1.0);
    }
    el
}

fn button(skin: &Skin, label: &str) -> El<kind::Div> {
    button_of(skin, MEDIUM, Pin::None, vec![labelled(skin, label, MEDIUM)])
}

/// A button's label, with the shadow of its skin.
fn labelled(skin: &Skin, words: &str, size: Size) -> El {
    label(words, size.font, 600).text_shadow(skin.emboss).any()
}

fn with_icon(skin: &Skin, svg: &str, label: &str) -> El<kind::Div> {
    button_of(
        skin,
        MEDIUM,
        Pin::None,
        vec![
            icon(svg, skin.ink, 14.0, false).any(),
            labelled(skin, label, MEDIUM),
        ],
    )
}

fn icon_only(skin: &Skin, svg: &str, filled: bool, name: &str) -> El<kind::Div> {
    button_of(
        skin,
        MEDIUM,
        Pin::None,
        vec![icon(svg, skin.ink, 15.0, filled).any()],
    )
    .px(0.0)
    .w(34.0)
    .tooltip(name.to_string())
}

/// A button no one can press, in the look of `skin` for that.
fn unavailable(skin: &Skin, label: &str) -> El<kind::Div> {
    button_of(
        skin,
        MEDIUM,
        Pin::Hover,
        vec![labelled(skin, label, MEDIUM)],
    )
    .cursor(Cursor::Default)
    .disabled(true)
}

// --- The light board's skins.

/// A colored button on the light page: white on its color, the text's
/// shadow above it.
fn glazed(
    top: u32,
    mid: u32,
    bottom: u32,
    border: u32,
    shade: u32,
    pressed: [u32; 3],
    deep: u32,
) -> Skin {
    Skin {
        rest: vec![
            (0.0, Color::hex(top)),
            (0.52, Color::hex(mid)),
            (1.0, Color::hex(bottom)),
        ],
        pressed: vec![
            (0.0, Color::hex(pressed[0])),
            (0.6, Color::hex(pressed[1])),
            (1.0, Color::hex(pressed[2])),
        ],
        border: Color::hex(border),
        ink: Color::WHITE,
        emboss: TextShadow::new(0.0, -1.0, black(0.3)),
        shadows: vec![
            sh(0.0, 1.0, 0.0, white(0.42)).inset(),
            sh(0.0, -1.0, 0.0, black(0.18)).inset(),
            sh(0.0, 1.0, 0.0, black(0.08)),
            sh(0.0, 2.0, 4.0, rgba(shade, 0.3)),
        ],
        pressed_shadows: vec![
            sh(0.0, 2.0, 5.0, rgba(deep, 0.5)).inset(),
            sh(0.0, -1.0, 0.0, white(0.18)).inset(),
        ],
        hover: 1.06,
        hover_rest: None,
        hover_border: None,
        ring: rgba(0x3a6cc4, 0.9),
    }
}

fn primary() -> Skin {
    glazed(
        0x5f8ed8,
        0x3f70c2,
        0x2d55a4,
        0x27498b,
        0x1e3464,
        [0x2a51a0, 0x3a67b6, 0x4a79c8],
        0x0c1a3a,
    )
}

fn danger() -> Skin {
    glazed(
        0xd9735a,
        0xc04f33,
        0xa33a22,
        0x8d2f19,
        0x642818,
        [0x9c3620, 0xb4462c, 0xc45739],
        0x3c1208,
    )
}

fn go() -> Skin {
    glazed(
        0x78a86a,
        0x558b48,
        0x406e36,
        0x35592c,
        0x284620,
        [0x3c6a33, 0x4b7c40, 0x5c8d4e],
        0x12280e,
    )
}

fn plain() -> Skin {
    Skin {
        rest: vec![
            (0.0, Color::WHITE),
            (0.48, Color::hex(0xf4f1eb)),
            (1.0, Color::hex(0xe6e1d8)),
        ],
        pressed: vec![
            (0.0, Color::hex(0xdcd7cd)),
            (0.6, Color::hex(0xe9e5dd)),
            (1.0, Color::hex(0xf1eee8)),
        ],
        border: Color::hex(0xb4afa5),
        ink: Color::hex(0x302e2a),
        emboss: TextShadow::new(0.0, 1.0, white(0.9)),
        shadows: vec![
            sh(0.0, 1.0, 0.0, white(0.95)).inset(),
            sh(0.0, -1.0, 0.0, black(0.05)).inset(),
            sh(0.0, 1.0, 0.0, black(0.05)),
            sh(0.0, 2.0, 3.0, rgba(0x3c372d, 0.12)),
        ],
        pressed_shadows: vec![
            sh(0.0, 2.0, 4.0, rgba(0x463e32, 0.26)).inset(),
            sh(0.0, -1.0, 0.0, white(0.6)).inset(),
        ],
        hover: 1.03,
        hover_rest: None,
        hover_border: None,
        ring: rgba(0x3a6cc4, 0.9),
    }
}

fn ghost() -> Skin {
    Skin {
        rest: vec![(0.0, white(0.9)), (1.0, rgba(0xf3f0ea, 0.55))],
        pressed: vec![(0.0, Color::hex(0xe4e0d8)), (1.0, Color::hex(0xefece6))],
        border: Color::hex(0xc2bcb1),
        ink: Color::hex(0x3c3933),
        emboss: TextShadow::new(0.0, 1.0, white(0.8)),
        shadows: vec![
            sh(0.0, 1.0, 0.0, white(0.8)).inset(),
            sh(0.0, 1.0, 1.0, rgba(0x3c372d, 0.07)),
        ],
        pressed_shadows: vec![sh(0.0, 2.0, 3.0, rgba(0x463e32, 0.18)).inset()],
        hover: 1.02,
        hover_rest: None,
        hover_border: Some(Color::hex(0xa9a299)),
        ring: rgba(0x3a6cc4, 0.9),
    }
}

/// What a button no one can press is on the light page.
fn faded() -> Skin {
    Skin {
        rest: vec![(0.0, Color::hex(0xf3f1ec)), (1.0, Color::hex(0xeae7e0))],
        border: Color::hex(0xcdc8bf),
        ink: Color::hex(0x99948b),
        emboss: TextShadow::new(0.0, 1.0, white(0.8)),
        shadows: vec![sh(0.0, 1.0, 0.0, white(0.7)).inset()],
        hover: 1.0,
        ..plain()
    }
    .resting()
}

impl Skin {
    /// The same skin, looking the same whatever is done to it.
    fn resting(mut self) -> Self {
        self.pressed = self.rest.clone();
        self.pressed_shadows = self.shadows.clone();
        self.hover_rest = Some(self.rest.clone());
        self
    }
}

// --- The dark board's skins.

fn metal(rest: [u32; 3], pressed: &[u32], border: u32, ink: u32) -> Skin {
    let at = |cs: &[u32]| -> Vec<(f32, Color)> {
        let last = (cs.len() - 1) as f32;
        cs.iter()
            .enumerate()
            .map(|(i, &c)| {
                // The middle stop of a pressed one is further down.
                let at = if cs.len() == 3 && i == 1 {
                    0.6
                } else {
                    i as f32 / last
                };
                (at, Color::hex(c))
            })
            .collect()
    };
    Skin {
        rest: vec![
            (0.0, Color::hex(rest[0])),
            (0.5, Color::hex(rest[1])),
            (1.0, Color::hex(rest[2])),
        ],
        pressed: at(pressed),
        border: Color::hex(border),
        ink: Color::hex(ink),
        emboss: TextShadow::new(0.0, -1.0, black(0.55)),
        shadows: vec![
            sh(0.0, 1.0, 0.0, white(0.22)).inset(),
            sh(0.0, -1.0, 0.0, black(0.4)).inset(),
            sh(0.0, 1.0, 0.0, black(0.35)),
            sh(0.0, 2.0, 5.0, black(0.4)),
        ],
        pressed_shadows: vec![
            sh(0.0, 2.0, 6.0, black(0.65)).inset(),
            sh(0.0, -1.0, 0.0, white(0.08)).inset(),
        ],
        hover: 1.12,
        hover_rest: None,
        hover_border: None,
        ring: rgba(0x7ea7e8, 0.9),
    }
}

fn steel() -> Skin {
    metal(
        [0x5b5f66, 0x44484e, 0x353940],
        &[0x2c3036, 0x383c43, 0x44484f],
        0x23262b,
        0xf2f3f5,
    )
}

fn graphite() -> Skin {
    Skin {
        emboss: TextShadow::new(0.0, -1.0, black(0.6)),
        shadows: vec![
            sh(0.0, 1.0, 0.0, white(0.13)).inset(),
            sh(0.0, -1.0, 0.0, black(0.45)).inset(),
            sh(0.0, 1.0, 3.0, black(0.4)),
        ],
        pressed_shadows: vec![sh(0.0, 2.0, 6.0, black(0.7)).inset()],
        hover: 1.18,
        ..metal(
            [0x3b3e44, 0x2f3238, 0x262930],
            &[0x202329, 0x2a2d33],
            0x1b1e22,
            0xd8dade,
        )
    }
}

fn blue() -> Skin {
    Skin {
        rest: vec![
            (0.0, Color::hex(0x5b8ede)),
            (0.52, Color::hex(0x3d6fc4)),
            (1.0, Color::hex(0x2b549f)),
        ],
        emboss: TextShadow::new(0.0, -1.0, black(0.4)),
        // A ring of its own color and a glow under it, kept faint.
        shadows: vec![
            sh(0.0, 1.0, 0.0, white(0.38)).inset(),
            sh(0.0, -1.0, 0.0, black(0.3)).inset(),
            sh(0.0, 1.0, 0.0, black(0.3)),
            sh(0.0, 2.0, 6.0, rgba(0x1c3e84, 0.6)),
            sh(0.0, 0.0, 0.0, rgba(0x5b8ede, 0.18)).spread(1.0),
        ],
        pressed_shadows: vec![sh(0.0, 2.0, 6.0, rgba(0x06122c, 0.7)).inset()],
        hover: 1.1,
        ..metal([0; 3], &[0x27508f, 0x3362ad, 0x4273c2], 0x1f3f7d, 0xffffff)
    }
}

fn amber() -> Skin {
    Skin {
        rest: vec![
            (0.0, Color::hex(0xd79a47)),
            (0.52, Color::hex(0xbc7d2c)),
            (1.0, Color::hex(0x9c631c)),
        ],
        // Dark text on it, so its shadow is light and under it.
        emboss: TextShadow::new(0.0, 1.0, white(0.3)),
        shadows: vec![
            sh(0.0, 1.0, 0.0, white(0.45)).inset(),
            sh(0.0, -1.0, 0.0, black(0.25)).inset(),
            sh(0.0, 1.0, 0.0, black(0.3)),
            sh(0.0, 2.0, 5.0, black(0.4)),
        ],
        pressed_shadows: vec![sh(0.0, 2.0, 6.0, rgba(0x281602, 0.6)).inset()],
        hover: 1.08,
        ..metal([0; 3], &[0x96601b, 0xad7225, 0xc08432], 0x764a13, 0x1f1608)
    }
}

fn red() -> Skin {
    Skin {
        rest: vec![
            (0.0, Color::hex(0xd1604a)),
            (0.52, Color::hex(0xb4432c)),
            (1.0, Color::hex(0x93311d)),
        ],
        emboss: TextShadow::new(0.0, -1.0, black(0.45)),
        shadows: vec![
            sh(0.0, 1.0, 0.0, white(0.32)).inset(),
            sh(0.0, -1.0, 0.0, black(0.3)).inset(),
            sh(0.0, 1.0, 0.0, black(0.3)),
            sh(0.0, 2.0, 5.0, black(0.42)),
        ],
        pressed_shadows: vec![sh(0.0, 2.0, 6.0, rgba(0x1e0802, 0.65)).inset()],
        hover: 1.1,
        ..metal([0; 3], &[0x8b2d1a, 0xa53c26, 0xb84c33], 0x6d2213, 0xffffff)
    }
}

fn wire() -> Skin {
    Skin {
        rest: vec![(0.0, white(0.07)), (1.0, white(0.015))],
        pressed: vec![(0.0, white(0.11)), (1.0, white(0.03))],
        border: Color::hex(0x52565d),
        ink: Color::hex(0xd3d6da),
        emboss: TextShadow::new(0.0, -1.0, black(0.5)),
        shadows: vec![sh(0.0, 1.0, 0.0, white(0.1)).inset()],
        pressed_shadows: vec![sh(0.0, 2.0, 5.0, black(0.5)).inset()],
        hover: 1.0,
        hover_rest: Some(vec![(0.0, white(0.11)), (1.0, white(0.03))]),
        hover_border: Some(Color::hex(0x71767e)),
        ring: rgba(0x7ea7e8, 0.9),
    }
}

fn dark_faded() -> Skin {
    Skin {
        rest: vec![(0.0, Color::hex(0x33363b)), (1.0, Color::hex(0x2c2f34))],
        border: Color::hex(0x23262a),
        ink: Color::hex(0x74787e),
        emboss: TextShadow::new(0.0, -1.0, black(0.5)),
        shadows: vec![sh(0.0, 1.0, 0.0, white(0.06)).inset()],
        ..steel()
    }
    .resting()
}

// --- Pieces of the boards.

/// A board: a page of its own, `w` wide, filled from top to bottom.
fn board(top: u32, bottom: u32) -> El<kind::Div> {
    col()
        .w(920.0)
        .px(52.0)
        .py(48.0)
        .gap(26.0)
        .radius(6.0)
        .gradient(down(&[(0.0, Color::hex(top)), (1.0, Color::hex(bottom))]))
        .shadow(sh(0.0, 6.0, 24.0, black(0.25)))
}

fn heading(title: &str, words: &str, ink: u32, dim: u32, emboss: TextShadow) -> El<kind::Div> {
    col()
        .gap(6.0)
        .child(
            label(title, 26.0, 700)
                .color(Color::hex(ink))
                .text_shadow(emboss),
        )
        .child(text(words).font_size(13.0).color(Color::hex(dim)))
}

/// A line across the board that fades out to the right.
fn rule(c: Color) -> El<kind::Div> {
    div()
        .h(1.0)
        .w_full()
        .gradient(Gradient::linear(Angle::deg(90.0), [c, c.alpha(c.a * 0.15)]))
}

fn section(label: &str, ink: u32, body: El<kind::Div>) -> El<kind::Div> {
    col()
        .gap(12.0)
        .child(
            text(label)
                .font_size(11.5)
                .font_weight(500)
                .color(Color::hex(ink)),
        )
        .child(body)
}

fn line() -> El<kind::Div> {
    row().items_center().gap(12.0).wrap()
}

/// Buttons side by side as one: the group has their border and their
/// shadow, and a line of the border between each two.
fn joined(skin: &Skin, outer: Vec<Shadow>, labels: &[&str]) -> El<kind::Div> {
    let inside = Skin {
        // Only the shadows inside, the ones outside being the group's.
        shadows: skin.shadows.iter().copied().filter(|s| s.inset).collect(),
        ..skin.clone()
    };
    let mut g = row()
        .radius(5.0)
        .border(1.0, skin.border)
        .shadows(outer)
        .clip();
    for (n, label) in labels.iter().enumerate() {
        if n > 0 {
            g = g.child(div().w(1.0).h(32.0).background(skin.border));
        }
        g = g.child(
            button_of(
                &inside,
                MEDIUM,
                Pin::None,
                vec![labelled(skin, label, MEDIUM)],
            )
            .h(32.0)
            .radius(0.0)
            .border_width(0.0),
        );
    }
    g
}

fn porcelain() -> El<kind::Div> {
    let (plain, primary, ghost) = (plain(), primary(), ghost());
    let group_shadow = vec![
        sh(0.0, 1.0, 0.0, black(0.05)),
        sh(0.0, 2.0, 3.0, rgba(0x3c372d, 0.12)),
    ];
    board(0xf1efe9, 0xe5e2db)
        .child(heading(
            "浅色瓷釉",
            "垂直渐变 + 1px 内高光 + 2px 柔投影。圆角 5px，按下时渐变反转、整体下沉 1px。",
            0x2b2925,
            0x635f58,
            TextShadow::new(0.0, 1.0, white(0.9)),
        ))
        .child(rule(rgba(0x787062, 0.26)))
        .child(section(
            "层级",
            0x6a665e,
            line()
                .child(button(&primary, "保存更改"))
                .child(button(&plain, "取消"))
                .child(button(&ghost, "了解更多"))
                .child(button(&go(), "立即安装"))
                .child(button(&danger(), "删除"))
                .child(unavailable(&faded(), "不可用")),
        ))
        .child(section(
            "带图标",
            0x6a665e,
            line()
                .child(with_icon(&primary, DOWNLOAD, "下载"))
                .child(with_icon(&plain, PLUS, "新建"))
                .child(icon_only(&plain, GEAR, false, "设置"))
                .child(icon_only(&ghost, DOTS, true, "更多")),
        ))
        .child(section(
            "成组",
            0x6a665e,
            line()
                .gap(20.0)
                .child(joined(&plain, group_shadow, &["剪切", "复制", "粘贴"]))
                // A well pressed into the page with a button in it.
                .child(
                    row()
                        .items_center()
                        .gap(10.0)
                        .p(7.0)
                        .px(12.0)
                        .radius(6.0)
                        .border(1.0, Color::hex(0xc6c0b5))
                        .gradient(down(&[
                            (0.0, Color::hex(0xebe7e0)),
                            (1.0, Color::hex(0xf6f4ef)),
                        ]))
                        .shadows([
                            sh(0.0, 2.0, 4.0, rgba(0x463e32, 0.14)).inset(),
                            sh(0.0, 1.0, 0.0, white(0.7)),
                        ])
                        .child(
                            text("凹槽内放按钮")
                                .font_size(13.0)
                                .font_weight(600)
                                .color(Color::hex(0x4a463f)),
                        )
                        .child(button_of(
                            &primary,
                            Size {
                                h: 28.0,
                                px: 12.0,
                                font: 12.5,
                                radius: 5.0,
                            },
                            Pin::None,
                            vec![label("应用", 12.5, 600).text_shadow(primary.emboss).any()],
                        )),
                ),
        ))
        .child(section(
            "实际场景",
            0x6a665e,
            row()
                .items_center()
                .gap(10.0)
                .px(18.0)
                .py(16.0)
                .radius(7.0)
                .border(1.0, Color::hex(0xcbc5ba))
                .gradient(down(&[
                    (0.0, Color::hex(0xfbfaf7)),
                    (1.0, Color::hex(0xefece5)),
                ]))
                .shadows([
                    sh(0.0, 1.0, 0.0, white(0.95)).inset(),
                    sh(0.0, 2.0, 5.0, rgba(0x3c372d, 0.1)),
                ])
                .child(
                    text("是否放弃这次修改？")
                        .font_size(13.0)
                        .font_weight(600)
                        .color(Color::hex(0x504c45))
                        .grow(),
                )
                .child(button(&plain, "返回编辑"))
                .child(button(&danger(), "放弃")),
        ))
}

fn dark_metal() -> El<kind::Div> {
    let (steel, graphite, blue, wire) = (steel(), graphite(), blue(), wire());
    let group_shadow = vec![
        sh(0.0, 1.0, 0.0, black(0.35)),
        sh(0.0, 2.0, 5.0, black(0.4)),
    ];
    board(0x2a2d33, 0x1e2126)
        .child(heading(
            "深色金属",
            "同一套结构换到暗背景：顶边白高光压到 22%，底边加暗线，文字一律 1px 下压阴影。",
            0xf0f1f3,
            0xa7adb5,
            TextShadow::new(0.0, -1.0, black(0.5)),
        ))
        .child(rule(white(0.14)))
        .child(section(
            "层级",
            0x9aa0a8,
            line()
                .child(button(&blue, "开始同步"))
                .child(button(&steel, "稍后"))
                .child(button(&graphite, "设置"))
                .child(button(&wire, "查看日志"))
                .child(button(&amber(), "强制重启"))
                .child(button(&red(), "抹掉磁盘"))
                .child(unavailable(&dark_faded(), "已禁用")),
        ))
        .child(section(
            "带图标与成组",
            0x9aa0a8,
            line()
                .gap(18.0)
                .child(with_icon(&blue, SYNC, "重新同步"))
                .child(joined(&steel, group_shadow, &["1x", "2x", "4x"]))
                .child(icon_only(&graphite, SPEAKER, false, "静音"))
                .child(icon_only(&wire, FULLSCREEN, false, "全屏")),
        ))
        .child(section(
            "实际场景",
            0x9aa0a8,
            row()
                .items_center()
                .gap(12.0)
                .px(18.0)
                .py(16.0)
                .radius(7.0)
                .border(1.0, Color::hex(0x16181c))
                .gradient(down(&[
                    (0.0, Color::hex(0x32363c)),
                    (1.0, Color::hex(0x272a30)),
                ]))
                .shadows([
                    sh(0.0, 1.0, 0.0, white(0.1)).inset(),
                    sh(0.0, 3.0, 8.0, black(0.4)),
                ])
                .child(
                    col()
                        .gap(3.0)
                        .grow()
                        .child(
                            text("有一个固件更新可用")
                                .font_size(13.5)
                                .font_weight(600)
                                .color(Color::hex(0xeceef0)),
                        )
                        .child(
                            text("版本 4.2.1 · 约 180 MB")
                                .font_size(12.0)
                                .color(Color::hex(0xa7adb5)),
                        ),
                )
                .child(button(&wire, "跳过"))
                .child(button(&blue, "安装并重启")),
        ))
}

/// A button over a word saying what it shows.
fn captioned(b: El<kind::Div>, caption: &str) -> El<kind::Div> {
    col().items_center().gap(8.0).child(b).child(
        text(caption)
            .font_size(11.5)
            .font_weight(500)
            .color(Color::hex(0x706c64)),
    )
}

/// The look of a debossed button: pressed into the page already.
fn debossed(label: El<kind::Text>) -> El<kind::Div> {
    let rest = [
        (0.0, Color::hex(0xddd8ce)),
        (0.7, Color::hex(0xe9e5dd)),
        (1.0, Color::hex(0xf0ede7)),
    ];
    let hovered = [
        (0.0, Color::hex(0xd8d2c8)),
        (0.7, Color::hex(0xe5e1d8)),
        (1.0, Color::hex(0xece9e2)),
    ];
    row()
        .h(34.0)
        .px(16.0)
        .min_w(34.0)
        .center()
        .radius(5.0)
        .border(1.0, Color::hex(0xb5b0a6))
        .gradient(down(&rest))
        .shadows([
            sh(0.0, 2.0, 4.0, rgba(0x463e32, 0.22)).inset(),
            sh(0.0, -1.0, 0.0, white(0.7)).inset(),
            sh(0.0, 1.0, 0.0, white(0.6)),
        ])
        .color(Color::hex(0x3a3731))
        .cursor(Cursor::Pointer)
        .hover(move |l| l.gradient(down(&hovered)))
        .active(|l| {
            l.shadows([
                sh(0.0, 3.0, 6.0, rgba(0x463e32, 0.32)).inset(),
                sh(0.0, 1.0, 0.0, white(0.6)),
            ])
        })
        .child(label.text_shadow(TextShadow::new(0.0, 1.0, white(0.75))))
}

/// Days, weeks or months: three buttons in a groove, the one chosen
/// standing out of it.
fn segmented() -> El<kind::Div> {
    let range = signal(1usize);
    let mut seg = row()
        .p(2.0)
        .radius(6.0)
        .border(1.0, Color::hex(0xc0bab0))
        .gradient(down(&[
            (0.0, Color::hex(0xe3dfd7)),
            (1.0, Color::hex(0xefece6)),
        ]))
        .shadows([
            sh(0.0, 2.0, 4.0, rgba(0x463e32, 0.18)).inset(),
            sh(0.0, 1.0, 0.0, white(0.7)),
        ]);
    for (n, name) in ["日", "周", "月"].into_iter().enumerate() {
        let on = move || range.get() == n;
        seg = seg.child(
            row()
                .h(28.0)
                .px(15.0)
                .center()
                .radius(4.0)
                .border(1.0, move || {
                    if on() {
                        Color::hex(0xb4afa5)
                    } else {
                        Color::TRANSPARENT
                    }
                })
                .gradient(move || {
                    if on() {
                        down(&[(0.0, Color::WHITE), (1.0, Color::hex(0xf4f1eb))])
                    } else {
                        down(&[(0.0, Color::TRANSPARENT), (1.0, Color::TRANSPARENT)])
                    }
                })
                .shadows(move || {
                    if on() {
                        Shadows::from([
                            sh(0.0, 1.0, 0.0, white(0.95)).inset(),
                            sh(0.0, 1.0, 2.0, rgba(0x3c372d, 0.2)),
                        ])
                    } else {
                        Shadows::default()
                    }
                })
                .color(move || {
                    if on() {
                        Color::hex(0x2c2a26)
                    } else {
                        Color::hex(0x5d594f)
                    }
                })
                .hover(|l| l.color(Color::hex(0x38352f)))
                .cursor(Cursor::Pointer)
                .on_click(move |_| range.set(n))
                .child(label(name, 12.5, 600).text_shadow(TextShadow::new(0.0, 1.0, white(0.6)))),
        );
    }
    seg
}

/// A switch whose knob slides across a well that turns blue when on.
fn switch(on: Signal<bool>) -> El<kind::Div> {
    let x = animate(move || if on.get() { 22.0 } else { 0.0 }, Curve::ms(120));
    div()
        .size(50.0, 28.0)
        .radius(5.0)
        .border(1.0, move || {
            if on.get() {
                Color::hex(0x27498b)
            } else {
                Color::hex(0xb2ada3)
            }
        })
        .gradient(move || {
            if on.get() {
                down(&[(0.0, Color::hex(0x4e7fcd)), (1.0, Color::hex(0x35619f))])
            } else {
                down(&[(0.0, Color::hex(0xddd8ce)), (1.0, Color::hex(0xebe7e0))])
            }
        })
        .shadow(move || {
            if on.get() {
                sh(0.0, 2.0, 4.0, rgba(0x0a1c3e, 0.4)).inset()
            } else {
                sh(0.0, 2.0, 4.0, rgba(0x463e32, 0.26)).inset()
            }
        })
        .cursor(Cursor::Pointer)
        .on_click(move |_| on.update(|o| *o = !*o))
        .child(
            div()
                .absolute()
                .left(1.0)
                .top(1.0)
                .size(22.0, 22.0)
                .radius(4.0)
                .border(1.0, Color::hex(0xa9a49a))
                .gradient(down(&[(0.0, Color::WHITE), (1.0, Color::hex(0xece8e1))]))
                .shadows([
                    sh(0.0, 1.0, 0.0, Color::WHITE).inset(),
                    sh(0.0, 1.0, 2.0, black(0.28)),
                ])
                .offset_x(x),
        )
}

fn states() -> El<kind::Div> {
    let primary = primary();
    let named = |s: &str| labelled(&primary, s, MEDIUM);
    let sized = |s: &str, size: Size| {
        button_of(
            &primary,
            size,
            Pin::None,
            vec![label(s, size.font, 600).text_shadow(primary.emboss).any()],
        )
    };
    let rounded = |r: f32, caption: &str| {
        captioned(
            button_of(
                &primary,
                Size {
                    radius: r,
                    ..MEDIUM
                },
                Pin::None,
                vec![named(&format!("{r}px"))],
            ),
            caption,
        )
    };
    let auto_update = signal(true);
    board(0xf1efe9, 0xe5e2db)
        .gap(24.0)
        .child(heading(
            "状态、尺寸与控件",
            "左边四个是同一个按钮的状态快照；下面的分段控件和开关都能真的点。",
            0x2b2925,
            0x635f58,
            TextShadow::new(0.0, 1.0, white(0.9)),
        ))
        .child(rule(rgba(0x787062, 0.26)))
        .child(
            row()
                .gap(48.0)
                .wrap()
                .child(section(
                    "四个状态",
                    0x6a665e,
                    row()
                        .items_start()
                        .gap(14.0)
                        .child(captioned(
                            button_of(&primary, MEDIUM, Pin::None, vec![named("默认")]),
                            "default",
                        ))
                        .child(captioned(
                            button_of(&primary, MEDIUM, Pin::Hover, vec![named("悬停")]),
                            "hover",
                        ))
                        .child(captioned(
                            button_of(&primary, MEDIUM, Pin::Pressed, vec![named("按下")]),
                            "pressed",
                        ))
                        .child(captioned(unavailable(&faded(), "禁用"), "disabled")),
                ))
                .child(section(
                    "三档尺寸",
                    0x6a665e,
                    row()
                        .items_end()
                        .gap(12.0)
                        .child(sized(
                            "小 26",
                            Size {
                                h: 26.0,
                                px: 11.0,
                                font: 12.0,
                                radius: 4.0,
                            },
                        ))
                        .child(sized("中 34", MEDIUM))
                        .child(sized(
                            "大 42",
                            Size {
                                h: 42.0,
                                px: 22.0,
                                font: 15.0,
                                radius: 6.0,
                            },
                        )),
                )),
        )
        .child(section(
            "圆角档位 · 都停在小圆角区间",
            0x6a665e,
            row()
                .items_center()
                .gap(14.0)
                .child(rounded(2.0, "硬朗"))
                .child(rounded(4.0, "紧实"))
                .child(rounded(5.0, "默认"))
                .child(rounded(7.0, "上限")),
        ))
        .child(section(
            "凹陷式（用在已选中、或次级工具）",
            0x6a665e,
            line()
                .child(debossed(label("网格对齐", 13.5, 600)))
                .child(debossed(label("显示标尺", 13.5, 600)))
                .child(debossed(text("B").font_size(14.0).bold()).px(0.0).w(34.0))
                .child(
                    debossed(text("I").font_size(14.0).font_family("serif").italic(true))
                        .px(0.0)
                        .w(34.0),
                ),
        ))
        .child(
            row()
                .items_end()
                .gap(48.0)
                .wrap()
                .child(section("分段控件", 0x6a665e, row().child(segmented())))
                .child(section(
                    "开关",
                    0x6a665e,
                    row()
                        .items_center()
                        .gap(12.0)
                        .child(switch(auto_update))
                        .child(
                            text("自动更新")
                                .font_size(13.0)
                                .font_weight(500)
                                .color(Color::hex(0x4a463f)),
                        ),
                )),
        )
}

fn view() -> El<kind::Scroll> {
    scroll().grow().child(
        col()
            .items_center()
            .p(24.0)
            .gap(28.0)
            .font_family("Inter")
            .child(porcelain())
            .child(dark_metal())
            .child(states()),
    )
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    App::new()
        .window(
            Window::new("Bevelled buttons")
                .app_id("oriel-ui-bevel")
                .size(968.0, 820.0)
                .background(|| Color::hex(0xc9c5bd)),
            view,
        )
        .run()
}
