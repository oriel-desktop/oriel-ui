//! Text set in its box: cut off with "…" at the start, in the middle or at
//! the end, held to two lines, aligned four ways, and made of spans in
//! fonts, colors and lines of their own (one a link, lit and underlined
//! while the pointer is over it, reached with Tab, that counts its clicks)
//! that can be selected and copied, all in a box whose
//! width the handle on its right drags. Beside it, inputs: a password with
//! a button that shows it, one that is read-only, one that takes eight
//! characters, one centered, one with a selection of its own color, and
//! one whose cursor is chosen with the buttons over it: still, blinking or
//! pulsing, thin or thick, in the text's color or the accent, jumping or
//! gliding.
//! `cargo run --example text`

use oriel_ui::*;

const BG: Color = Color::hex(0x1e1e2e);
const SURFACE: Color = Color::hex(0x313244);
const OVERLAY: Color = Color::hex(0x45475a);
const TEXT: Color = Color::hex(0xcdd6f4);
const SUBTLE: Color = Color::hex(0x9399b2);
const ACCENT: Color = Color::hex(0x89b4fa);

const PATH: &str = "/home/someone/Pictures/Holidays/2026 by the sea/the boat at dawn.jpg";
const PARAGRAPH: &str = "Text is broken into lines at the width of its box, and set \
    across it as it is told: from where its writing begins, in the middle, to where \
    it ends, or stretched to both sides but for its last line.";

/// A label above an example.
fn sample(label: &str, el: El<kind::Text>) -> El<kind::Div> {
    col()
        .gap(4.0)
        .child(text(label).font_size(12.0).color(SUBTLE))
        .child(el.background(SURFACE).padding(6.0).radius(4.0))
}

/// An input with a label above it.
fn labelled<K: kind::Boxed>(label: &str, el: El<K>) -> El<kind::Div> {
    col()
        .gap(4.0)
        .child(text(label).font_size(12.0).color(SUBTLE))
        .child(el)
}

/// How an input looks here.
fn field(value: Signal<String>) -> El<kind::Input> {
    input(value)
        .w_full()
        .padding(Edges::xy(8.0, 6.0))
        .radius(4.0)
        .background(SURFACE)
        .border(1.0, SURFACE)
        .focused(|l| l.border_color(ACCENT))
        .on_change(move |t| value.set(t))
}

fn inputs() -> El<kind::Div> {
    let password = signal(String::from("hunter2"));
    let shown = signal(false);
    let short = signal(String::new());
    let centered = signal(String::from("centered"));
    let colored = signal(String::from("select me"));
    let eye = row()
        .padding(Edges::xy(10.0, 6.0))
        .radius(4.0)
        .background(OVERLAY)
        .no_shrink()
        .on_click(move |_| shown.update(|s| *s = !*s))
        .child(text(move || if shown.get() { "Hide" } else { "Show" }.to_owned()).nowrap());
    col()
        .w(280.0)
        .no_shrink()
        .gap(14.0)
        .child(labelled(
            "password(hidden)",
            row()
                .gap(6.0)
                .child(field(password).password(move || !shown.get()).grow())
                .child(eye),
        ))
        .child(labelled(
            "read_only(true)",
            input("Selected and copied, not edited")
                .w_full()
                .padding(Edges::xy(8.0, 6.0))
                .radius(4.0)
                .background(SURFACE.alpha(0.5))
                .color(SUBTLE)
                .read_only(true),
        ))
        .child(labelled(
            "max_length(8)",
            row()
                .gap(6.0)
                .items_center()
                .child(
                    field(short)
                        .max_length(8)
                        .placeholder("Eight at most")
                        .grow(),
                )
                .child(
                    text(move || format!("{}/8", short.with(|s| s.chars().count())))
                        .color(SUBTLE)
                        .nowrap(),
                ),
        ))
        .child(labelled(
            "align(TextAlign::Center)",
            field(centered).align(TextAlign::Center),
        ))
        .child(labelled(
            "selection_color",
            field(colored).selection_color(Color::hex(0xa6e3a1).alpha(0.45)),
        ))
        .child(labelled("caret", caret_choices()))
}

/// A button that is lit while `on`, and leaves the focus where it was when
/// pressed, so that the input keeps showing its cursor.
fn toggle(label: &'static str, on: impl Fn() -> bool + 'static, click: impl Fn() + 'static) -> El {
    row()
        .padding(Edges::xy(8.0, 4.0))
        .radius(4.0)
        .background(move || if on() { ACCENT.alpha(0.35) } else { OVERLAY })
        .focus(Focus::Never)
        .on_click(move |_| click())
        .child(text(label).font_size(12.0).nowrap())
        .any()
}

/// An input whose cursor the buttons over it change.
fn caret_choices() -> El<kind::Div> {
    let caret = signal(Caret::default());
    let typed = signal(String::from("Move me with the arrows"));
    let motion = |m: CaretMotion, label| {
        toggle(
            label,
            move || caret.with(|c| c.motion == m),
            move || caret.update(|c| c.motion = m),
        )
    };
    let wide = toggle(
        "Thick",
        move || caret.with(|c| c.width > 1.0),
        move || caret.update(|c| c.width = if c.width > 1.0 { 1.0 } else { 2.0 }),
    );
    let accent = toggle(
        "Accent",
        move || caret.with(|c| c.color.is_some()),
        move || {
            caret.update(|c| {
                c.color = if c.color.is_some() {
                    None
                } else {
                    Some(ACCENT)
                }
            })
        },
    );
    let smooth = toggle(
        "Smooth",
        move || caret.with(|c| c.smooth),
        move || caret.update(|c| c.smooth = !c.smooth),
    );
    col()
        .gap(6.0)
        .child(
            row()
                .gap(4.0)
                .wrap()
                .child(motion(CaretMotion::Still, "Still"))
                .child(motion(CaretMotion::Blink, "Blink"))
                .child(motion(CaretMotion::Pulse, "Pulse"))
                .child(wide)
                .child(accent)
                .child(smooth),
        )
        .child(field(typed).caret(caret))
}

/// A row as a file list has it: a name that gives way to its size and a button.
fn file_row() -> El<kind::Div> {
    row()
        .gap(8.0)
        .items_center()
        .padding(6.0)
        .radius(4.0)
        .background(SURFACE)
        .child(text(PATH).ellipsis(Ellipsis::Middle).grow())
        .child(text("4.2 MB").color(SUBTLE).nowrap().no_shrink())
        .child(
            row()
                .padding(Edges::xy(10.0, 4.0))
                .radius(4.0)
                .background(OVERLAY)
                .no_shrink()
                .child(text("Open").nowrap()),
        )
}

/// Spans: bold, italic, bigger, monospace, underlined and struck out, and a
/// link that counts its clicks, underlined while the pointer is over it and
/// ringed when Tab comes to it.
fn spans() -> El<kind::Text> {
    let clicks = signal(0u32);
    text("Spans go on ")
        .span(span("in bold, ").bold())
        .span(span("in italics, ").italic(true))
        .span(span("bigger, ").font_size(22.0))
        .span(span("in monospace").font_family("monospace"))
        .span(span("underlined").underline(true))
        .span(span(" or "))
        .span(span("struck out").strikethrough(true))
        .span(span(", on the same lines as the text, and ").color(SUBTLE))
        .span(
            span("one of them takes clicks")
                .color(ACCENT)
                .hover(|l| l.color(TEXT).underline(true))
                .focused(|l| l.shadow(Shadow::new(0.0, 0.0, 0.0, ACCENT).spread(2.0)))
                .on_click(move |_| clicks.update(|n| *n += 1)),
        )
        .span(
            span(move || match clicks.get() {
                0 => String::from("."),
                n => format!(" ({n})."),
            })
            .color(SUBTLE),
        )
}

fn view() -> El<kind::Scroll> {
    let width = signal(420.0f32);
    let column = col()
        .w(width)
        .gap(14.0)
        .child(sample("Ellipsis::End", text(PATH).ellipsis(Ellipsis::End)))
        .child(sample(
            "Ellipsis::Middle",
            text(PATH).ellipsis(Ellipsis::Middle),
        ))
        .child(sample(
            "Ellipsis::Start",
            text(PATH).ellipsis(Ellipsis::Start),
        ))
        .child(sample("max_lines(2)", text(PARAGRAPH).max_lines(2)))
        .child(file_row())
        .child(sample("TextAlign::Start", text(PARAGRAPH)))
        .child(sample(
            "TextAlign::Center",
            text("Two lines,\nin the middle").align(TextAlign::Center),
        ))
        .child(sample(
            "TextAlign::End",
            text("Two lines,\nat the end").align(TextAlign::End),
        ))
        .child(sample(
            "TextAlign::Justify",
            text(PARAGRAPH).align(TextAlign::Justify),
        ))
        .child(sample("span, selectable()", spans().selectable()));
    let handle = col()
        .w(8.0)
        .h(160.0)
        .radius(4.0)
        .background(OVERLAY)
        .hover(|l| l.background(ACCENT))
        .cursor(Cursor::ColResize)
        .on_drag_x(move |d| width.update(|w| *w = (*w + d.delta.x).clamp(60.0, 900.0)));
    scroll().w_full().h_full().background(BG).color(TEXT).child(
        row()
            .padding(16.0)
            .gap(8.0)
            .items_start()
            .child(column)
            .child(handle)
            .child(
                text(move || format!("{:.0} px", width.get()))
                    .color(SUBTLE)
                    .nowrap(),
            )
            .child(inputs()),
    )
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    App::new()
        .window(Window::new("Text").size(1000.0, 760.0), view)
        .run()
}
