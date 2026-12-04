//! A picture made by the program itself, given to an `ExternalTexture`
//! at each frame while it shows, in a box that scrolls: scrolled out of
//! sight, it is given nothing and the task that draws it waits, as a
//! window's preview stops being taken where it cannot be seen.
//! `cargo run --example external`

use oriel_ui::*;

const BG: Color = Color::hex(0x1e1e2e);
const SURFACE: Color = Color::hex(0x313244);
const TEXT: Color = Color::hex(0xcdd6f4);

/// How big the picture is, in pixels.
const SIDE: u32 = 160;

/// Rings that move outwards as `t` (in frames) goes on.
fn rings(t: u32) -> Vec<u8> {
    let mut px = Vec::with_capacity((SIDE * SIDE * 4) as usize);
    let c = SIDE as f32 / 2.0;
    for y in 0..SIDE {
        for x in 0..SIDE {
            let d = ((x as f32 - c).powi(2) + (y as f32 - c).powi(2)).sqrt();
            let wave = ((d - t as f32) * 0.25).sin() * 0.5 + 0.5;
            px.extend([(wave * 137.0) as u8, (wave * 180.0 + 40.0) as u8, 250, 255]);
        }
    }
    px
}

fn view() -> El {
    let tex = ExternalTexture::new();
    let picture = NodeRef::new();
    let shown = picture.shown();
    let visible = move || shown.get().is_some_and(|s| s.visible);
    spawn_local(async move {
        let mut t = 0;
        loop {
            // Nothing is drawn while none of it shows.
            until(visible).await;
            tex.set_rgba(SIDE, SIDE, rings(t));
            t += 1;
            next_frame().await;
        }
    });
    let note = move || match shown.get() {
        Some(s) if s.visible => {
            format!("showing {}×{} of it at y {}", s.clip.w, s.clip.h, s.rect.y)
        }
        Some(_) => "scrolled out of sight".into(),
        None => "not placed yet".into(),
    };
    col()
        .size(part(1.0), part(1.0))
        .background(BG)
        .color(TEXT)
        .padding(16.0)
        .gap(12.0)
        .child(text(note))
        .child(
            scroll()
                .grow()
                .radius(8.0)
                .background(SURFACE)
                .padding(16.0)
                .items_center()
                .child(text("Scroll down to the picture, and past it."))
                .child(row().h(500.0).no_shrink())
                .child(
                    image(tex)
                        .size(SIDE as f32, SIDE as f32)
                        .radius(12.0)
                        .node_ref(picture),
                )
                .child(row().h(800.0).no_shrink()),
        )
        .any()
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    App::new()
        .window(
            Window::new("oriel-ui external")
                .app_id("oriel-ui-external")
                .size(420.0, 480.0),
            view,
        )
        .run()
}
