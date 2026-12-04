//! Lucide's icons, found by name: the first that match what is typed, in
//! as many columns as fit, painted in the color of the text and taking
//! the accent's while hovered, as wide as the slider says.
//! `cargo run -p oriel-ui-lucide --example icons`

use oriel_ui::*;
use oriel_ui_lucide::{Icon, icon};

const BG: Color = Color::hex(0x1e1e2e);
const SURFACE: Color = Color::hex(0x313244);
const TEXT: Color = Color::hex(0xcdd6f4);
const ACCENT: Color = Color::hex(0x89b4fa);

/// How many show at once: each icon at each width is a texture, and there
/// are some hundreds of those.
const SHOWN: usize = 160;

fn view() -> El<kind::Div> {
    let typed = signal(String::new());
    let thin = signal(false);
    let found = memo(move || {
        let typed = typed.get().trim().to_lowercase();
        let all = Icon::all().iter().filter(|i| i.name().contains(&typed));
        let count = all.clone().count();
        (all.take(SHOWN).map(|i| i.name()).collect::<Vec<_>>(), count)
    });
    col()
        .background(BG)
        .color(TEXT)
        .padding(20.0)
        .gap(14.0)
        .child(
            row()
                .gap(10.0)
                .items_center()
                .child(
                    input(typed)
                        .grow()
                        .autofocus()
                        .placeholder("Search Lucide's icons")
                        .on_change(move |t| typed.set(t))
                        .padding(Edges::xy(10.0, 8.0))
                        .radius(8.0)
                        .background(SURFACE.alpha(0.5))
                        .border(1.0, SURFACE)
                        .focused(|l| l.border_color(ACCENT)),
                )
                .child(
                    row()
                        .padding(Edges::xy(12.0, 8.0))
                        .gap(6.0)
                        .items_center()
                        .radius(8.0)
                        .background(SURFACE)
                        .hover(|l| l.color(ACCENT))
                        .on_click(move |_| thin.update(|t| *t = !*t))
                        .child(icon(oriel_ui_lucide::PEN_LINE))
                        .child(
                            text(move || if thin.get() { "Thin" } else { "Regular" }.to_string())
                                .nowrap(),
                        ),
                ),
        )
        .child(
            text(move || {
                let (_, n) = found.get();
                format!("{n} of {}", Icon::all().len())
            })
            .font_size(12.0)
            .color(TEXT.alpha(0.6)),
        )
        .child(
            scroll().grow().child(
                grid()
                    .columns(Tracks::fill(Track::px(56.0)))
                    .gap(6.0)
                    .child(for_each(
                        move || found.get().0,
                        |name| *name,
                        move |name| {
                            let shown = Icon::named(name).expect("a name from the list");
                            let drawn = move || {
                                let width = if thin.get() { 1.25 } else { 2.0 };
                                shown.stroke_width(width).image()
                            };
                            col()
                                .h(56.0)
                                .center()
                                .radius(8.0)
                                .hover(|l| l.background(SURFACE).color(ACCENT))
                                .tooltip(name)
                                .child(image(drawn).symbolic().size(24.0, 24.0))
                        },
                    )),
            ),
        )
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    App::new()
        .window(
            Window::new("Lucide")
                .app_id("oriel-ui-lucide-icons")
                .size(640.0, 640.0),
            view,
        )
        .run()
}
