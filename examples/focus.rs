//! Where the keyboard's focus goes: a toolbar and a grid that are each one
//! stop for Tab and are gone through with the arrows, a button that takes
//! no focus from the input beside it, a list of ten thousand rows the
//! arrows, Home and End go through, and a sheet that keeps Tab in it and
//! gives the focus back when it closes.
//! `cargo run --example focus`

use oriel_ui::*;

const BG: Color = Color::hex(0x1e1e2e);
const SURFACE: Color = Color::hex(0x313244);
const TEXT: Color = Color::hex(0xcdd6f4);
const ACCENT: Color = Color::hex(0x89b4fa);

/// A box that shows the focus the keyboard brought it as a ring.
fn ringed(el: El<kind::Div>) -> El<kind::Div> {
    el.radius(8.0)
        .background(SURFACE)
        .hover(|l| l.background(Color::hex(0x45475a)))
        .focused(|l| l.shadow(Shadow::new(0.0, 0.0, 0.0, ACCENT).spread(2.0)))
}

fn button(label: &str, on_click: impl Fn() + 'static) -> El<kind::Div> {
    ringed(row().padding(Edges::xy(14.0, 8.0)))
        .on_click(move |_| on_click())
        .child(text(label).nowrap())
}

fn caption(s: &str) -> El<kind::Text> {
    text(s).font_size(12.0).color(TEXT.alpha(0.6))
}

/// The sheet: Tab goes round its two buttons, Escape or either of them
/// closes it, and the focus is then back on the button that opened it.
fn sheet(open: Signal<bool>) -> El<kind::Div> {
    let close = move || open.set(false);
    row()
        .absolute()
        .top(0.0)
        .left(0.0)
        .w(part(1.0))
        .h(part(1.0))
        .center()
        .background(Color::BLACK.alpha(0.5))
        // What is under it takes no presses while it is there.
        .on_click(|_| {})
        .focus(Focus::Never)
        .child(
            col()
                .focus_trap()
                .on_key(move |k| {
                    let escape = k.is(Keysym::Escape);
                    if escape {
                        close();
                    }
                    escape
                })
                .padding(20.0)
                .gap(14.0)
                .radius(12.0)
                .background(BG)
                .border(1.0, SURFACE)
                .child(text("Discard the draft?"))
                .child(
                    row()
                        .gap(8.0)
                        .child(button("Keep", close).autofocus())
                        .child(button("Discard", close)),
                ),
        )
}

fn view() -> El<kind::Div> {
    let query = signal(String::new());
    let open = signal(false);
    let rows = signal((0..10_000).collect::<Vec<u32>>());
    let tools = ["Cut", "Copy", "Paste", "Undo"];
    col()
        .padding(20.0)
        .gap(10.0)
        .background(BG)
        .color(TEXT)
        .child(caption(
            "One stop for Tab; Left and Right inside, and round",
        ))
        .child(
            row()
                .gap(6.0)
                .focus_group(FocusGroup::horizontal().wrap())
                .children(tools.map(|t| button(t, || {}))),
        )
        .child(caption(
            "Clear is clicked without taking the focus from the input",
        ))
        .child(
            row()
                .gap(6.0)
                .items_center()
                .child(
                    input(query)
                        .on_change(move |s| query.set(s))
                        .grow()
                        .padding(Edges::xy(10.0, 8.0))
                        .radius(8.0)
                        .border(1.0, SURFACE)
                        .focused(|l| l.border_color(ACCENT)),
                )
                .child(button("Clear", move || query.set(String::new())).focus(Focus::Never)),
        )
        .child(caption("A grid: each arrow to the nearest that way"))
        .child(
            grid()
                .columns([Track::px(40.0); 6])
                .gap(6.0)
                .focus_group(FocusGroup::grid())
                .children((0..15).map(|i| {
                    ringed(row().size(40.0, 40.0).center())
                        .focusable()
                        .child(text(format!("{i}")))
                })),
        )
        .child(caption(
            "A list: Up, Down, Home and End through all its rows",
        ))
        .child(
            list(
                rows,
                |&n| n,
                |&n| {
                    ringed(row().padding(Edges::x(10.0)).h(28.0).items_center())
                        .background(Color::TRANSPARENT)
                        .focused(|l| l.background(SURFACE))
                        .on_click(|_| {})
                        .child(text(format!("Row {n}")))
                },
            )
            .row_height(28.0)
            .grow()
            .focus_group(FocusGroup::vertical()),
        )
        .child(button("Open a sheet", move || open.set(true)))
        .child(show(move || open.get(), move || sheet(open)))
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    App::new()
        .window(
            Window::new("oriel-ui focus")
                .app_id("oriel-ui-focus")
                .size(420.0, 640.0),
            view,
        )
        .run()
}
