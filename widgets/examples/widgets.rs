//! Every component, following the theme, which the switch at the top
//! turns from dark to light; and a part of the window in a theme of its own.
//! `cargo run -p oriel-ui-widgets --example widgets`

use oriel_ui::*;
use oriel_ui_widgets::*;

fn section(title: &str, body: impl View) -> El<kind::Div> {
    col()
        .gap(from_theme(|t| t.gap))
        .child(
            text(title)
                .font_size(from_theme(|t| t.text_small))
                .color(from_theme(|t| t.text_faint)),
        )
        .child(body)
}

fn view() -> El<kind::Scroll> {
    let dark = signal(true);
    let app = theme();
    effect(move || {
        app.set(if dark.get() {
            Theme::dark()
        } else {
            Theme::light()
        })
    });

    let clicks = signal(0);
    let busy = signal(false);
    let agree = signal(false);
    let wifi = signal(true);
    let size = signal("medium");
    let volume = signal(0.4f32);
    let name = signal(String::new());
    let notes = signal(String::new());
    let fruit = signal(1u32);
    let picked_date = signal(Some(Date::today()));
    let off = signal(false);

    let buttons = row()
        .gap(from_theme(|t| t.gap))
        .wrap()
        .child(button("Plain").on_click(move || clicks.update(|n| *n += 1)))
        .child(
            button("Primary")
                .primary()
                .on_click(move || clicks.update(|n| *n += 1)),
        )
        .child(button("Delete").danger())
        .child(button("Ghost").ghost())
        .child(button("Small").small())
        .child(button("Disabled").disabled(true))
        .child(
            button(move || {
                if busy.get() {
                    "Working…".into()
                } else {
                    "Busy for a while".into()
                }
            })
            .disabled(busy)
            .on_click(move || {
                busy.set(true);
                spawn_local(async move {
                    sleep(std::time::Duration::from_secs(2)).await;
                    busy.set(false);
                });
            }),
        );

    let toggles = col()
        .gap(from_theme(|t| t.gap_small))
        .child(
            switch(off)
                .bind(off)
                .label("Turn the sliders and fields off"),
        )
        .child(
            checkbox(agree)
                .bind(agree)
                .label("I have read what I agree to"),
        )
        .child(checkbox(false).label("Turned off").disabled(true))
        .child(
            switch(wifi)
                .bind(wifi)
                .label(move || format!("Wi-Fi is {}", if wifi.get() { "on" } else { "off" })),
        );

    let radios = radio_group(
        [("small", "Small"), ("medium", "Medium"), ("large", "Large")],
        size,
    )
    .bind(size)
    .horizontal();

    let sliders = col()
        .gap(from_theme(|t| t.gap))
        .child(
            row()
                .gap(from_theme(|t| t.gap))
                .items_center()
                .child(slider(volume).bind(volume).disabled(off).el().grow())
                .child(text(move || format!("{:.0}%", volume.get() * 100.0)).w(48.0)),
        )
        .child(slider(volume).step(0.25).bind(volume).disabled(off))
        .child(progress(volume));

    let fields = col()
        .gap(from_theme(|t| t.gap))
        .child(
            text_field(name)
                .bind(name)
                .label("Name")
                .placeholder("At least three letters")
                .disabled(off)
                .error(move || {
                    let n = name.with(|n| n.chars().count());
                    (n > 0 && n < 3).then(|| "Too short".to_string())
                }),
        )
        .child(text_field("hunter2").label("Password").password(true))
        .child(
            textarea(notes)
                .bind(notes)
                .label("Notes")
                .placeholder("Type past four lines and it scrolls with you")
                .disabled(off)
                .el()
                .w(320.0),
        )
        .child(
            select(
                [(0u32, "Apple"), (1, "Pear"), (2, "Plum"), (3, "Quince")],
                fruit,
            )
            .bind(fruit)
            .el()
            .w(200.0),
        );

    // A part of the window in the other theme, following the window's.
    let other = with_theme(
        move || {
            if app.get().dark {
                Theme::light()
            } else {
                Theme::dark()
            }
        },
        || {
            col()
                .padding(from_theme(|t| Edges::all(t.pad)))
                .gap(from_theme(|t| t.gap))
                .radius(4.0)
                .background(from_theme(|t| t.surface))
                .color(from_theme(|t| t.text))
                .child(text("In the other theme"))
                .child(
                    row()
                        .gap(from_theme(|t| t.gap))
                        .child(button("Plain"))
                        .child(button("Primary").primary()),
                )
                .child(switch(wifi).bind(wifi).label("Wi-Fi"))
        },
    );

    scroll().h_full().child(
        col()
            .padding(from_theme(|t| Edges::all(t.pad_large)))
            .gap(from_theme(|t| t.pad_large))
            .child(
                row()
                    .items_center()
                    .justify_between()
                    .child(
                        text("Components")
                            .font_size(from_theme(|t| t.text_large))
                            .bold(),
                    )
                    .child(switch(dark).bind(dark).label("Dark")),
            )
            .child(section("Buttons", buttons))
            .child(
                text(move || format!("Clicked {} times", clicks.get()))
                    .color(from_theme(|t| t.text_dim)),
            )
            .child(separator())
            .child(section("Check boxes and switches", toggles))
            .child(section("Radio buttons", radios))
            .child(separator())
            .child(section("Sliders and progress", sliders))
            .child(section("Fields", fields))
            .child(separator())
            .child(section(
                "Calendar",
                col()
                    .gap(from_theme(|t| t.gap))
                    .items_start()
                    .child(
                        calendar(picked_date)
                            .bind(picked_date)
                            .disabled(off)
                            .el()
                            .w(280.0),
                    )
                    .child(
                        text(move || match picked_date.get() {
                            Some(d) => format!("Selected: {d}"),
                            None => "Selected: none".into(),
                        })
                        .color(from_theme(|t| t.text_dim)),
                    ),
            ))
            .child(separator())
            .child(other),
    )
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    App::new()
        .window(Window::new("Components").size(560.0, 760.0), view)
        .run()
}
