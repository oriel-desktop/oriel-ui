//! Gestures: a card to drag, pinch and long-press, and a list whose rows
//! swipe away sideways while the list scrolls up and down.
//! `cargo run --example gestures`

use oriel_ui::*;

const BG: Color = Color::hex(0x1e1e2e);
const SURFACE: Color = Color::hex(0x313244);
const OVERLAY: Color = Color::hex(0x45475a);
const TEXT: Color = Color::hex(0xcdd6f4);
const SUBTLE: Color = Color::hex(0x9399b2);
const ACCENT: Color = Color::hex(0x89b4fa);
const RED: Color = Color::hex(0xf38ba8);

/// How far a row is swiped before it goes.
const SWIPE_AWAY: f32 = 120.0;

/// A board with a card on it: dragged it moves, pinched it scales, held it
/// goes back where it began.
fn board(status: Signal<String>) -> El<kind::Div> {
    let at = signal(Vec2::new(40.0, 40.0));
    let scale = signal(1.0f32);
    let size = move || 120.0 * scale.get();
    let card = col()
        .absolute()
        .left(move || at.get().x)
        .top(move || at.get().y)
        .w(size)
        .h(size)
        .radius(16.0)
        .background(ACCENT)
        .active(|l| l.background(Color::hex(0xb4befe)))
        .shadow(Shadow::new(0.0, 4.0, 12.0, Color::BLACK.alpha(0.4)))
        .center()
        .child(
            text(move || format!("{:.0}%", scale.get() * 100.0))
                .color(BG)
                .bold(),
        )
        .on_drag(move |e| {
            at.update(|p| *p += e.delta);
            if e.phase == Phase::End {
                status.set(format!("Let go at {:.0} px/s", e.velocity.length()));
            }
        })
        .on_pinch(move |e| {
            scale.update(|s| *s = (*s * e.scale_delta).clamp(0.3, 4.0));
            at.update(|p| *p += e.pan_delta);
        })
        .on_long_press(move |_| {
            at.set(Vec2::new(40.0, 40.0));
            scale.set(1.0);
            status.set("Held: back where it began".into());
        })
        .on_click(move |e| {
            status.set(format!(
                "Clicked {} time(s) with the {:?}",
                e.count, e.device
            ))
        });
    col()
        .grow()
        .clip()
        .radius(12.0)
        .background(SURFACE.alpha(0.5))
        .child(card)
}

/// A row that follows a finger (or the mouse) sideways and goes when let
/// go far enough, or springs back.
fn swipe_row(n: u32, rows: Signal<Vec<u32>>) -> El<kind::Div> {
    let offset = signal(0.0f32);
    let dragging = signal(false);
    let back = animate(
        move || if dragging.get() { offset.get() } else { 0.0 },
        Curve::SPRING,
    );
    let shown = move || {
        if dragging.get() {
            offset.get()
        } else {
            back.get()
        }
    };
    row().h(44.0).no_shrink().background(RED.alpha(0.6)).child(
        row()
            .grow()
            .padding(Edges::x(14.0))
            .items_center()
            .left(shown)
            .background(SURFACE)
            .hover(|l| l.background(OVERLAY))
            .child(text(format!("Row {n} — swipe me sideways")).nowrap())
            .on_drag_x(move |e| match e.phase {
                Phase::Start => {
                    dragging.set(true);
                    offset.set(e.delta.x);
                }
                Phase::Update => offset.update(|o| *o += e.delta.x),
                Phase::End | Phase::Cancel => {
                    if e.phase == Phase::End && offset.get_untracked().abs() > SWIPE_AWAY {
                        rows.update(|r| r.retain(|&x| x != n));
                    } else {
                        dragging.set(false);
                    }
                }
            }),
    )
}

fn view() -> El<kind::Div> {
    let status = signal(String::from(
        "Drag or pinch the card, or hold a finger on it; swipe the rows",
    ));
    let rows = signal((1..=30).collect::<Vec<u32>>());
    col()
        .background(BG)
        .color(TEXT)
        .padding(16.0)
        .gap(12.0)
        .child(text(status).color(SUBTLE))
        .child(row().grow().gap(16.0).child(board(status)).child(
            scroll().w(280.0).radius(12.0).gap(2.0).child(for_each(
                move || rows.get(),
                |n| *n,
                move |n| swipe_row(n, rows),
            )),
        ))
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    App::new()
        .window(
            Window::new("oriel-ui gestures")
                .app_id("oriel-ui-gestures")
                .size(760.0, 560.0),
            view,
        )
        .run()
}
