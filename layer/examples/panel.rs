//! Screens and layer surfaces: a window that lists the screens, and a
//! panel on each of them (opened again when a screen comes back), which
//! the window's buttons change while it is open: which edge it is on, how
//! tall, whether windows keep out of it, whether it floats, its layer.
//! `cargo run -p oriel-ui-layer --example panel`

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use oriel_ui::*;
use oriel_ui_layer::{Layer, LayerRef, LayerSurface};

const BG: Color = Color::hex(0x1e1e2e);
const SURFACE: Color = Color::hex(0x313244);
const OVERLAY: Color = Color::hex(0x45475a);
const TEXT: Color = Color::hex(0xcdd6f4);
const SUBTLE: Color = Color::hex(0x9399b2);
const ACCENT: Color = Color::hex(0x89b4fa);

/// What every panel follows.
#[derive(Clone, Copy)]
struct Panels {
    bottom: Signal<bool>,
    height: Signal<f32>,
    exclusive: Signal<bool>,
    floating: Signal<bool>,
    overlay: Signal<bool>,
}

fn button(label: impl IntoValue<String>, on_click: impl Fn() + 'static) -> El<kind::Div> {
    row()
        .padding(Edges::xy(12.0, 6.0))
        .radius(6.0)
        .background(SURFACE)
        .hover(|l| l.background(OVERLAY))
        .active(|l| l.background(ACCENT).color(BG))
        .on_click(move |_| on_click())
        .child(text(label).nowrap())
}

fn toggle(on: Signal<bool>, yes: &'static str, no: &'static str) -> El<kind::Div> {
    button(
        move || if on.get() { yes } else { no }.to_owned(),
        move || on.update(|v| *v = !*v),
    )
}

/// One screen's panel. It changes what it asked of the compositor as the
/// settings change, all in one pass.
fn panel(name: String, p: Panels) -> El<kind::Div> {
    let me = current_window().expect("a panel's view is made for its window");
    effect(move || {
        let bottom = p.bottom.get();
        let h = p.height.get();
        let m = if p.floating.get() { 8 } else { 0 };
        me.set_anchor(!bottom, true, bottom, true);
        me.set_size(0.0, h);
        me.set_margin(m, m, m, m);
        me.set_exclusive_zone(if p.exclusive.get() { h as i32 } else { 0 });
        me.set_layer(if p.overlay.get() {
            Layer::Overlay
        } else {
            Layer::Top
        });
    });
    let info = memo(move || outputs().into_iter().find(|o| o.name == name));
    let time = clock();
    row()
        .h_full()
        .padding(Edges::x(12.0))
        .gap(12.0)
        .items_center()
        .background(BG)
        .radius(move || if p.floating.get() { 8.0 } else { 0.0 })
        .color(TEXT)
        .child(
            text(move || info.with(|o| o.as_ref().map_or(String::new(), |o| o.name.clone())))
                .bold(),
        )
        .child(
            text(move || {
                info.with(|o| {
                    o.as_ref().map_or(String::new(), |o| {
                        format!(
                            "{}×{} at {},{} · scale {} · {:.0} Hz",
                            o.size.0, o.size.1, o.position.0, o.position.1, o.scale, o.refresh
                        )
                    })
                })
            })
            .color(SUBTLE)
            .nowrap(),
        )
        .child(div().grow())
        .child(text(move || format!("{:.0}s", time.get())).color(SUBTLE))
}

fn screen_row(o: &Output) -> El<kind::Div> {
    col()
        .padding(10.0)
        .gap(2.0)
        .radius(6.0)
        .background(SURFACE)
        .child(text(format!("{} — {}", o.name, o.description)).bold())
        .child(
            text(format!(
                "{} {} · {}×{} logical at {},{} · {}×{} pixels · scale {} · {:.2} Hz",
                o.make,
                o.model,
                o.size.0,
                o.size.1,
                o.position.0,
                o.position.1,
                o.pixels.0,
                o.pixels.1,
                o.scale,
                o.refresh
            ))
            .color(SUBTLE),
        )
}

fn controls() -> El<kind::Div> {
    let p = Panels {
        bottom: signal(false),
        height: signal(32.0),
        exclusive: signal(true),
        floating: signal(false),
        overlay: signal(false),
    };
    // A panel on every screen, opened again when its screen comes back
    // (the compositor closes it when the screen goes).
    let open: Rc<RefCell<HashMap<String, WindowRef>>> = Rc::default();
    effect(move || {
        for o in outputs() {
            if open.borrow().get(&o.name).is_some_and(|r| r.is_open()) {
                continue;
            }
            let h = untrack(|| p.height.get());
            let window = LayerSurface::new(Layer::Top, "panel")
                .output(o.name.clone())
                .anchor(true, true, false, true)
                .size(0.0, h)
                .window();
            let name = o.name.clone();
            let r = open_window(window, move || panel(name, p));
            open.borrow_mut().insert(o.name, r);
        }
    });
    col()
        .w_full()
        .h_full()
        .padding(16.0)
        .gap(12.0)
        .background(BG)
        .color(TEXT)
        .child(text("Screens").font_size(20.0).bold())
        .child(col().gap(8.0).child(dynamic(|| {
            let screens = outputs();
            if screens.is_empty() {
                return vec![
                    text("The compositor tells of no screens.")
                        .color(SUBTLE)
                        .any(),
                ];
            }
            screens.iter().map(|o| screen_row(o).any()).collect()
        })))
        .child(text("Panels").font_size(20.0).bold())
        .child(
            row()
                .gap(8.0)
                .wrap()
                .child(toggle(p.bottom, "At the bottom", "At the top"))
                .child(button("Taller", move || {
                    p.height.update(|h| *h = (*h + 8.0).min(96.0))
                }))
                .child(button("Shorter", move || {
                    p.height.update(|h| *h = (*h - 8.0).max(24.0))
                }))
                .child(toggle(p.exclusive, "Windows keep out", "Windows go under"))
                .child(toggle(p.floating, "Floating", "Flush"))
                .child(toggle(p.overlay, "Overlay layer", "Top layer")),
        )
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    App::new()
        .window(
            Window::new("Screens and panels")
                .size(640.0, 420.0)
                .on_close(|| {
                    quit();
                    true
                }),
            controls,
        )
        .run()
}
