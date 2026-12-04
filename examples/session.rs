//! A view acted on with no window: a small form is hovered, clicked and
//! typed into through a `Session`, and a picture of it is written after
//! each step. Nothing of Wayland is used, so it runs over ssh or in a
//! test; `ORIEL_UI_GPU=llvmpipe` draws on the CPU.
//! `cargo run --example session -- /tmp/form` writes `/tmp/form-1.png`…

use std::time::Duration;

use oriel_ui::*;

const TEXT: Color = Color::hex(0x4c4f69);
const ACCENT: Color = Color::hex(0x1e66f5);
const FIELD: Color = Color::hex(0xe6e9ef);

/// A name to type and a button that greets it, sliding a bar as it does.
fn form() -> El<kind::Div> {
    let name = signal(String::new());
    let greeted = signal(false);
    let slide = animate(
        move || if greeted.get() { 1.0 } else { 0.0 },
        Curve::Linear(Duration::from_millis(400)),
    );
    col()
        .padding(20.0)
        .gap(12.0)
        .color(TEXT)
        .child(
            input(name)
                .on_change(move |v| name.set(v))
                .padding(8.0)
                .radius(6.0)
                .background(FIELD)
                .border(2.0, FIELD)
                .focused(|l| l.border_color(ACCENT)),
        )
        .child(
            row()
                .padding(Edges::xy(14.0, 8.0))
                .radius(6.0)
                .background(ACCENT)
                .hover(|l| l.background(Color::hex(0x7287fd)))
                .active(|l| l.background(Color::hex(0x04a5e5)))
                .on_click(move |_| greeted.set(true))
                .child(text("Greet").color(Color::WHITE)),
        )
        .child(text(move || match greeted.get() {
            true => format!("Hello, {}!", name.get()),
            false => "…".into(),
        }))
        .child(
            row()
                .h(6.0)
                .radius(3.0)
                .background(FIELD)
                .child(row().w(part(slide)).h_full().radius(3.0).background(ACCENT)),
        )
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    let stem = std::env::args().nth(1).unwrap_or("session".into());
    let mut offscreen = Offscreen::new()?;
    let mut session = offscreen.session(
        Shot::new(260.0, 170.0)
            .scale(2.0)
            .background(Color::hex(0xeff1f5)),
        form,
    );
    let mut step = 0;
    let mut save = |session: &mut Session| -> oriel_ui::Result<()> {
        step += 1;
        let path = format!("{stem}-{step}.png");
        session.picture()?.save(&path)?;
        println!("{path}");
        Ok(())
    };
    // As it is made.
    save(&mut session)?;
    // The input clicked, and a name typed into it.
    session.click(40.0, 35.0);
    session.type_text("oriel");
    save(&mut session)?;
    // The button with the mouse held down on it.
    session.pointer_move(50.0, 80.0);
    session.press(Button::Left);
    save(&mut session)?;
    // Let go: the bar is half way after 200 ms, and full once at rest.
    session.release(Button::Left);
    session.advance(Duration::from_millis(200));
    save(&mut session)?;
    session.settle();
    save(&mut session)?;
    Ok(())
}
