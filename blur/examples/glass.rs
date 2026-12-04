//! A window the compositor blurs what is behind, under a translucent
//! background of its own, a button to stop and start that, and what to
//! do where the compositor does not blur: be less translucent.
//! `cargo run -p oriel-ui-blur --example glass`

use oriel_ui::*;
use oriel_ui_blur as blur;

const TEXT: Color = Color::hex(0xcdd6f4);
const DIM: Color = Color::hex(0x9399b2);
const SURFACE: Color = Color::hex(0x313244);

fn view() -> El<kind::Div> {
    let on = signal(true);
    blur::behind(on, 0.0);
    col()
        .grow()
        .color(TEXT)
        .padding(24.0)
        .gap(16.0)
        .items_start()
        .child(text("Frosted glass").font_size(24.0).bold())
        .child(
            text(move || {
                if blur::supported() {
                    "The compositor blurs what is behind this window.".to_string()
                } else {
                    "The compositor does not blur, so the window is nearly opaque.".to_string()
                }
            })
            .color(DIM),
        )
        .child(
            row()
                .padding(Edges::xy(14.0, 8.0))
                .radius(8.0)
                .background(SURFACE.alpha(0.6))
                .hover(|l| l.background(SURFACE))
                .on_click(move |_| on.update(|b| *b = !*b))
                .child(
                    text(move || if on.get() { "Stop blurring" } else { "Blur" }.to_string())
                        .nowrap(),
                ),
        )
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    App::new()
        .window(
            Window::new("oriel-ui glass")
                .app_id("oriel-ui-glass")
                .size(420.0, 220.0)
                // Translucent only where what is behind is blurred.
                .background(|| {
                    let alpha = if blur::supported() { 0.55 } else { 0.95 };
                    Color::hex(0x1e1e2e).alpha(alpha)
                }),
            view,
        )
        .run()
}
