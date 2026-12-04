//! A picture of a view with no window: a card (a gradient, a shadow, text,
//! an image, a bubble with a tail) drawn offscreen and written as a PNG,
//! then again half way through an animation. Nothing of Wayland is used,
//! so it runs over ssh or in a test; `ORIEL_UI_GPU=llvmpipe` draws on the
//! CPU.
//! `cargo run --example snapshot -- /tmp/card.png`

use std::time::Duration;

use oriel_ui::*;

const TEXT: Color = Color::hex(0x4c4f69);
const ACCENT: Color = Color::hex(0x1e66f5);

/// A checkerboard, made here so that the example needs no file.
fn checks() -> Image {
    let n = 64u32;
    let pixels: Vec<u8> = (0..n * n)
        .flat_map(|i| {
            let dark = (i % n / 8 + i / n / 8).is_multiple_of(2);
            if dark {
                [0x1e, 0x66, 0xf5, 0xff]
            } else {
                [0xdc, 0xe0, 0xe8, 0xff]
            }
        })
        .collect();
    Image::rgba(n, n, pixels)
}

/// The card; `slide` is how far along the bar under it is, from 0 to 1.
fn card(slide: Signal<f32>) -> El<kind::Div> {
    col().padding(24.0).gap(16.0).child(
        col()
            .padding(20.0)
            .gap(14.0)
            .radius(16.0)
            .background(Color::WHITE)
            .shadow(Shadow::new(0.0, 6.0, 20.0, Color::BLACK.alpha(0.2)))
            .color(TEXT)
            .child(
                row()
                    .gap(14.0)
                    .items_center()
                    .child(image(checks()).w(48.0).h(48.0).radius(10.0))
                    .child(
                        col()
                            .gap(2.0)
                            .child(text("Drawn with no window").font_size(18.0).bold())
                            .child(text("同一套着色器，读回成图片 👋").color(TEXT.alpha(0.7))),
                    ),
            )
            .child(
                row()
                    .padding(Edges::xy(14.0, 10.0))
                    .radius(16.0)
                    .gradient(Gradient::linear(
                        Angle::deg(90.0),
                        [ACCENT, Color::hex(0x8839ef)],
                    ))
                    .shape(|r, s| {
                        s.add(Triangle::new(
                            (24.0, r.h - 2.0),
                            (40.0, r.h - 2.0),
                            (22.0, r.h + 10.0),
                        ))
                        .smooth(3.0);
                    })
                    .child(text("A bubble with a tail").color(Color::WHITE)),
            )
            .child(
                row()
                    .h(6.0)
                    .radius(3.0)
                    .background(Color::hex(0xdce0e8))
                    .child(row().w(part(slide)).h_full().radius(3.0).background(ACCENT)),
            ),
    )
}

/// The card with its bar filling up over a second.
fn filling() -> El<kind::Div> {
    let full = signal(false);
    let slide = animate(
        move || if full.get() { 1.0 } else { 0.0 },
        Curve::Linear(Duration::from_secs(1)),
    );
    full.set(true);
    card(slide)
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    let path = std::env::args().nth(1).unwrap_or("snapshot.png".into());
    let mut offscreen = Offscreen::new()?;
    // At rest, twice as sharp as a screen of scale 1 would show it.
    let shot = Shot::new(380.0, 230.0).scale(2.0);
    offscreen.draw(shot, filling)?.save(&path)?;
    println!("{path}");
    // The same, half a second in.
    let half = std::path::Path::new(&path).with_extension("half.png");
    offscreen
        .draw(shot.after(Duration::from_millis(500)), filling)?
        .save(&half)?;
    println!("{}", half.display());
    Ok(())
}
