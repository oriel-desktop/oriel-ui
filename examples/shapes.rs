//! Outlines that are not a rounded box: chat bubbles with tails, a bar
//! with a notch a button sits in, a ticket with holes down its fold, a tab
//! joined smoothly to its panel, and one whose parts follow a spring.
//! Each has a border and a shadow, which follow the outline. Below them,
//! gradients (a line under two shadows, and an ellipse, shaped and shaded
//! inside) and inset shadows: a well that looks pressed in, and a field
//! that glows inside and is ringed outside while hovered.
//! `cargo run --example shapes`

use oriel_ui::*;

const BG: Color = Color::hex(0xeff1f5);
const CARD: Color = Color::WHITE;
const LINE: Color = Color::hex(0xbcc0cc);
const TEXT: Color = Color::hex(0x4c4f69);
const ACCENT: Color = Color::hex(0x1e66f5);

fn shadow() -> Shadow {
    Shadow::new(0.0, 4.0, 14.0, Color::BLACK.alpha(0.22))
}

/// A chat bubble whose tail is at the bottom, on the side that is `mine`.
fn bubble(words: &str, mine: bool) -> El<kind::Div> {
    let fill = if mine { ACCENT } else { CARD };
    row()
        .padding(Edges::xy(14.0, 10.0))
        .radius(16.0)
        .background(fill)
        .border(1.0, if mine { ACCENT } else { LINE })
        .shadow(shadow())
        .shape(move |r, s| {
            // A triangle leaning outwards, joined smoothly so that its
            // sides run into the bubble's.
            let (x, lean) = if mine {
                (r.w - 30.0, 10.0)
            } else {
                (30.0, -10.0)
            };
            s.add(
                Triangle::new(
                    (x - 9.0, r.h - 2.0),
                    (x + 9.0, r.h - 2.0),
                    (x + lean, r.h + 11.0),
                )
                .round(1.5),
            )
            .smooth(6.0);
        })
        .child(text(words).color(if mine { Color::WHITE } else { TEXT }))
}

/// A bar with a round notch in the middle of its top, and a button in it.
fn notched_bar() -> El<kind::Div> {
    row()
        .w(320.0)
        .h(56.0)
        .radius(18.0)
        .background(CARD)
        .border(1.0, LINE)
        .shadow(shadow())
        .justify_center()
        .shape(|r, s| {
            s.cut(Circle::new((r.w / 2.0, 0.0), 30.0)).smooth(10.0);
        })
        .child(
            row()
                .size(44.0, 44.0)
                .radius(22.0)
                .offset_y(-22.0)
                .background(ACCENT)
                .shadow(Shadow::new(0.0, 3.0, 8.0, ACCENT.alpha(0.45)))
                .center()
                .child(text("+").color(Color::WHITE).font_size(22.0)),
        )
}

/// A ticket: bites out of both ends of its fold, and holes down it.
fn ticket() -> El<kind::Div> {
    const FOLD: f32 = 96.0;
    row()
        .w(320.0)
        .h(96.0)
        .radius(12.0)
        .background(CARD)
        .border(1.0, LINE)
        .shadow(shadow())
        .items_center()
        .shape(|r, s| {
            s.cut(Circle::new((FOLD, 0.0), 9.0));
            s.cut(Circle::new((FOLD, r.h), 9.0));
            let mut y = 18.0;
            while y < r.h - 14.0 {
                s.cut(RoundRect::new((FOLD - 1.5, y), (3.0, 6.0)).round(1.5));
                y += 12.0;
            }
        })
        .child(
            col()
                .w(FOLD)
                .items_center()
                .child(text("07").font_size(30.0).color(ACCENT)),
        )
        .child(
            col()
                .padding(Edges::x(18.0))
                .gap(4.0)
                .child(text("Row 12, seat 7").color(TEXT))
                .child(text("Doors at 19:30").color(LINE)),
        )
}

/// A panel with a tab on its top edge; `smooth` rounds where they meet.
fn tabbed(label: &str, smooth: f32) -> El<kind::Div> {
    row()
        .w(150.0)
        .h(64.0)
        .radius(10.0)
        .background(CARD)
        .border(1.0, LINE)
        .shadow(shadow())
        .center()
        .shape(move |_, s| {
            s.add(RoundRect::new((24.0, -22.0), (64.0, 34.0)).round(9.0))
                .smooth(smooth);
        })
        .child(text(label).color(TEXT))
}

/// A box whose parts follow a spring: pressed, it grows a tail and a
/// slot turns in its corner.
fn lively() -> El<kind::Div> {
    let on = signal(false);
    let t = animate(move || if on.get() { 1.0 } else { 0.0 }, Curve::BOUNCY);
    row()
        .w(320.0)
        .h(64.0)
        .radius(14.0)
        .background(CARD)
        .border(1.0, LINE)
        .shadow(shadow())
        .hover(|l| l.border_color(ACCENT))
        .center()
        .on_click(move |_| on.update(|v| *v = !*v))
        .shape(move |r, s| {
            let k = t.get();
            s.add(Triangle::new(
                (r.w / 2.0 - 12.0 * k, r.h - 1.0),
                (r.w / 2.0 + 12.0 * k, r.h - 1.0),
                (r.w / 2.0, r.h + 14.0 * k),
            ))
            .smooth(8.0 * k);
            s.cut(
                RoundRect::new((r.w - 40.0, r.h / 2.0 - 4.0), (26.0, 8.0))
                    .round(4.0)
                    .rotate(Angle::deg(135.0 * k)),
            );
            s.cut(Circle::new((0.0, r.h / 2.0), 12.0 * k)).smooth(6.0);
        })
        .child(text("Press me").color(TEXT))
}

/// Gradients, for backgrounds and borders, and shadows inside boxes.
fn fills() -> El<kind::Div> {
    let sunset = Gradient::linear(
        Angle::deg(135.0),
        [
            Color::hex(0xfe640b),
            Color::hex(0xea76cb),
            Color::hex(0x7287fd),
        ],
    );
    let glow = Gradient::radial([
        Stop::from(Color::WHITE),
        (0.35, Color::hex(0xdce0e8)).into(),
        Color::hex(0x9ca0b0).into(),
    ])
    .at(0.3, 0.3);
    let well = Shadow::new(0.0, 2.0, 6.0, Color::BLACK.alpha(0.3)).inset();
    col()
        .gap(20.0)
        .child(
            row()
                .gap(20.0)
                .child(
                    row()
                        .size(150.0, 72.0)
                        .radius(14.0)
                        .gradient(sunset.clone())
                        // Two at once: a sharp one near it and a soft one further.
                        .shadows([
                            Shadow::new(0.0, 1.0, 3.0, Color::BLACK.alpha(0.2)),
                            Shadow::new(0.0, 10.0, 24.0, Color::hex(0x7287fd).alpha(0.35)),
                        ])
                        .center()
                        .child(text("linear").color(Color::WHITE)),
                )
                .child(
                    row()
                        .size(72.0, 72.0)
                        .radius(36.0)
                        .gradient(glow)
                        .shadows([
                            Shadow::new(-5.0, -6.0, 12.0, Color::BLACK.alpha(0.18)).inset(),
                            shadow(),
                        ])
                        .shape(|r, s| {
                            s.add(Circle::new((r.w, 8.0), 14.0)).smooth(8.0);
                        }),
                ),
        )
        .child(
            row()
                .gap(20.0)
                .child(
                    row()
                        .w(150.0)
                        .h(44.0)
                        .radius(22.0)
                        .background(Color::hex(0xe6e9ef))
                        .shadow(well)
                        .center()
                        .child(text("pressed in")),
                )
                .child(
                    row()
                        .w(150.0)
                        .h(44.0)
                        .radius(8.0)
                        .background(CARD)
                        .border(1.0, LINE)
                        .shadow(Shadow::new(0.0, 1.0, 3.0, Color::BLACK.alpha(0.12)).inset())
                        // A look while hovered gives all its shadows: a glow
                        // inside and a ring outside.
                        .hover(|l| {
                            l.shadows([
                                Shadow::new(0.0, 0.0, 10.0, ACCENT.alpha(0.5))
                                    .spread(1.0)
                                    .inset(),
                                Shadow::new(0.0, 0.0, 0.0, ACCENT.alpha(0.35)).spread(3.0),
                            ])
                        })
                        .center()
                        .child(text("hover me")),
                ),
        )
        .child(
            row()
                .gap(20.0)
                .child(
                    row()
                        .w(150.0)
                        .h(44.0)
                        .radius(22.0)
                        .background(CARD)
                        .border_width(2.0)
                        .border_gradient(sunset)
                        .center()
                        .child(text("bordered")),
                )
                .child({
                    // A border whose line turns all the time, around the
                    // rounded corners as the box does.
                    let t = clock();
                    let stops = [ACCENT, Color::hex(0xea76cb), ACCENT];
                    row()
                        .w(150.0)
                        .h(44.0)
                        .radius(8.0)
                        .background(CARD)
                        .border_width(2.0)
                        .border_gradient(move || {
                            Gradient::linear(Angle::deg(t.get() * 90.0), stops)
                        })
                        .center()
                        .child(text("turning"))
                }),
        )
}

fn view() -> El<kind::Div> {
    col()
        .w_full()
        .h_full()
        .background(BG)
        .padding(32.0)
        .gap(34.0)
        .color(TEXT)
        .child(
            col()
                .w(320.0)
                .gap(20.0)
                .child(row().child(bubble("Is the tail part of the bubble?", false)))
                .child(
                    row()
                        .justify_end()
                        .child(bubble("Border and shadow say so.", true)),
                ),
        )
        .child(notched_bar())
        .child(ticket())
        .child(
            row()
                .gap(20.0)
                .padding(Edges::y(22.0))
                .child(tabbed("sharp", 0.0))
                .child(tabbed("smooth", 14.0)),
        )
        .child(lively())
        .child(fills())
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    App::new()
        .window(Window::new("Shapes").size(384.0, 860.0), view)
        .run()
}
