//! Popups (a menu with a submenu), animation (a sidebar on a spring, a
//! busy bar on a clock), a list of a hundred thousand rows moved through
//! with the arrow keys, and a window opened while the app runs.
//! `cargo run --example showcase`

use oriel_ui::*;

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Ascending,
    Descending,
}

const BG: Color = Color::hex(0x1e1e2e);
const SURFACE: Color = Color::hex(0x313244);
const OVERLAY: Color = Color::hex(0x45475a);
const TEXT: Color = Color::hex(0xcdd6f4);
const SUBTLE: Color = Color::hex(0x9399b2);
const ACCENT: Color = Color::hex(0x89b4fa);

fn button(label: impl IntoValue<String>, on_click: impl Fn() + 'static) -> El<kind::Div> {
    row()
        .padding(Edges::xy(12.0, 6.0))
        .radius(6.0)
        .background(SURFACE)
        .border(1.0, SURFACE)
        .hover(|l| l.background(OVERLAY))
        .active(|l| l.background(ACCENT).color(BG))
        .focused(|l| l.border_color(ACCENT))
        .on_click(move |_| on_click())
        .child(text(label).nowrap())
}

fn menu_item(label: &str, on_click: impl Fn() + 'static) -> El<kind::Div> {
    row()
        .padding(Edges::xy(10.0, 6.0))
        .radius(4.0)
        .hover(|l| l.background(OVERLAY))
        .focused(|l| l.background(OVERLAY))
        .on_click(move |_| on_click())
        .child(text(label).nowrap())
}

fn menu_box() -> El<kind::Div> {
    col()
        .min_w(160.0)
        .padding(4.0)
        .gap(2.0)
        .radius(8.0)
        .background(SURFACE)
        .border(1.0, OVERLAY)
        .color(TEXT)
}

/// The sort menu, open while `menu` is; its submenu while `more` is.
fn sort_menu(
    rows: Signal<usize>,
    sort: Signal<Sort>,
    menu: Signal<bool>,
    more: Signal<bool>,
) -> El<kind::Div> {
    let show_rows = move |n: usize| {
        move || {
            rows.set(n);
            menu.set(false);
        }
    };
    let sort_by = move |s: Sort| {
        move || {
            sort.set(s);
            menu.set(false);
        }
    };
    menu_box()
        .child(menu_item("Ascending", sort_by(Sort::Ascending)))
        .child(menu_item("Descending", sort_by(Sort::Descending)))
        .child(
            menu_item("More ▸", move || more.update(|m| *m = !*m)).popup(
                Popup::menu(more, move || {
                    menu_box()
                        .child(menu_item("Show 1,000 rows", show_rows(1_000)))
                        .child(menu_item("Show 100,000 rows", show_rows(100_000)))
                })
                .placement(Placement::Right),
            ),
        )
}

/// A bar whose dot goes back and forth for as long as it shows.
/// It grows in with a bounce and sinks as it fades out, more slowly: `presence` keeps it
/// there until it has.
fn busy_bar(p: Presence) -> El<kind::Div> {
    let t = clock();
    row()
        .w(move || 60.0 * p.enter.get())
        .h(8.0)
        .radius(4.0)
        .background(SURFACE)
        .opacity(move || 1.0 - p.exit.get())
        .offset_y(move || 6.0 * p.exit.get())
        .clip()
        .child(
            row()
                .size(8.0, 8.0)
                .radius(4.0)
                .background(ACCENT)
                // Moved without laying anything out again.
                .offset_x(move || ((t.get() * 3.0).sin() * 0.5 + 0.5) * 52.0),
        )
}

/// A small window of its own, which closes itself from its button or Escape.
fn about(opened: Signal<u32>) -> El<kind::Div> {
    let me = current_window().expect("made as a window's view");
    col()
        .background(BG)
        .color(TEXT)
        .padding(16.0)
        .gap(12.0)
        .on_key(move |k| {
            if k.is(Keysym::Escape) {
                me.close();
            }
            k.is(Keysym::Escape)
        })
        .child(text("oriel-ui showcase").bold())
        .child(
            text(move || format!("Opened {} times. Escape closes it.", opened.get())).color(SUBTLE),
        )
        .child(
            row()
                .gap(8.0)
                .child(button("Maximize", move || {
                    me.set_maximized(!me.state().maximized)
                }))
                .child(button("Close", move || me.close())),
        )
}

fn view() -> El<kind::Div> {
    let rows = signal(100_000usize);
    let sort = signal(Sort::Ascending);
    let menu = signal(false);
    let more = signal(false);
    let sidebar = signal(true);
    let busy = signal(false);
    let selected = signal(None::<usize>);
    let opened = signal(0u32);
    let about_window = signal(None::<WindowRef>);
    let open_about = move || match about_window.get_untracked().filter(|w| w.is_open()) {
        Some(w) => w.close(),
        None => {
            opened.update(|n| *n += 1);
            let w = open_window(
                Window::new("About")
                    .app_id("oriel-ui-showcase")
                    .size(320.0, 140.0)
                    .min_size(240.0, 120.0),
                move || about(opened),
            );
            about_window.set(Some(w));
        }
    };
    let list_ref = NodeRef::new();

    let sort_label = move || {
        match sort.get() {
            Sort::Ascending => "Sort: ascending ▾",
            Sort::Descending => "Sort: descending ▾",
        }
        .to_string()
    };
    let bar = row()
        .gap(8.0)
        .padding(10.0)
        .items_center()
        .child(
            button(sort_label, move || {
                menu.update(|m| *m = !*m);
                more.set(false);
            })
            .popup(
                Popup::menu(menu, move || sort_menu(rows, sort, menu, more))
                    .on_dismiss(move || more.set(false)),
            ),
        )
        .child(button("Sidebar", move || sidebar.update(|s| *s = !*s)))
        .child(button(
            move || if busy.get() { "Stop" } else { "Work" }.to_string(),
            move || busy.update(|b| *b = !*b),
        ))
        .child(button("About", open_about))
        .child(presence(
            move || busy.get(),
            (Curve::BOUNCY, Curve::ms(400)),
            busy_bar,
        ));

    // The rows' numbers, in the order they are sorted; each number is its
    // row's key, so sorting the other way keeps the rows that were made.
    let numbers = memo(move || {
        let n = rows.get();
        match sort.get() {
            Sort::Ascending => (1..=n).collect::<Vec<_>>(),
            Sort::Descending => (1..=n).rev().collect(),
        }
    });
    let row_view = move |&n: &usize| {
        let stripe = if n.is_multiple_of(2) {
            Color::TRANSPARENT
        } else {
            SURFACE.alpha(0.35)
        };
        row()
            .padding(Edges::x(12.0))
            .items_center()
            .justify_between()
            .background(move || {
                if selected.get() == Some(n) {
                    ACCENT.alpha(0.3)
                } else {
                    stripe
                }
            })
            .hover(|l| l.background(OVERLAY))
            .on_click(move |_| selected.set(Some(n)))
            .child(text(format!("Row {n}")).nowrap())
            .child(
                text(format!("{:x}", n * 2654435761 % 0xffffff))
                    .nowrap()
                    .color(SUBTLE),
            )
    };
    let status = move || match selected.get() {
        Some(n) => format!("{} rows, row {n} selected", rows.get()),
        None => format!("{} rows", rows.get()),
    };
    col()
        .background(BG)
        .color(TEXT)
        .child(bar)
        .child(
            row()
                .grow()
                // One spring both ways; what is in it is there only while
                // it shows.
                .child(transition(
                    move || sidebar.get(),
                    Curve::SPRING,
                    |t| {
                        col()
                            .w(move || 180.0 * t.get().max(0.0))
                            .no_shrink()
                            .clip()
                            .background(SURFACE.alpha(0.5))
                            .child(
                                col()
                                    .w(180.0)
                                    .padding(12.0)
                                    .gap(8.0)
                                    .child(text("Sidebar").bold())
                                    .child(text("It slides in and out on a spring.").color(SUBTLE)),
                            )
                    },
                ))
                .child(
                    list(numbers, |&n| n, row_view)
                        .row_height(28.0)
                        .grow()
                        .node_ref(list_ref)
                        .focusable()
                        .on_key(move |k| {
                            let by: i64 = if k.is(Keysym::Down) {
                                1
                            } else if k.is(Keysym::Up) {
                                -1
                            } else {
                                return false;
                            };
                            // Up and down are on the screen: the row moves,
                            // and which number it shows is as the list is sorted now.
                            let n = rows.get_untracked() as i64;
                            let descending = sort.get_untracked() == Sort::Descending;
                            let flip = |x: i64| if descending { n + 1 - x } else { x };
                            let i = selected
                                .get_untracked()
                                .map_or(1, |s| flip(s as i64) + by)
                                .clamp(1, n);
                            selected.set(Some(flip(i) as usize));
                            list_ref.scroll_to(((i - 6).max(0) * 28) as f32);
                            true
                        }),
                ),
        )
        .child(
            row()
                .padding(Edges::xy(12.0, 6.0))
                .child(text(status).color(SUBTLE)),
        )
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    App::new()
        .window(
            Window::new("oriel-ui showcase")
                .app_id("oriel-ui-showcase")
                .size(560.0, 520.0),
            view,
        )
        .run()
}
