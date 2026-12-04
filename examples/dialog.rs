//! Windows of a window: a search box that goes with it (`Window::parent`)
//! and modal dialogs that keep it from being used until they are answered
//! (`Window::modal`), one of them asked before the window closes.
//! `cargo run --example dialog`

use std::rc::Rc;

use oriel_ui::*;

const BG: Color = Color::hex(0x1e1e2e);
const SURFACE: Color = Color::hex(0x313244);
const TEXT: Color = Color::hex(0xcdd6f4);
const SUBTLE: Color = Color::hex(0x9399b2);
const ACCENT: Color = Color::hex(0x89b4fa);
const DANGER: Color = Color::hex(0xf38ba8);

fn button(label: &str, color: Color, on_click: impl Fn() + 'static) -> El<kind::Div> {
    row()
        .padding(Edges::xy(14.0, 8.0))
        .radius(8.0)
        .background(SURFACE)
        .border(1.0, SURFACE)
        .hover(|l| l.background(Color::hex(0x45475a)))
        .active(move |l| l.background(color).color(BG))
        .focused(move |l| l.border_color(color))
        .on_click(move |_| on_click())
        .child(text(label).nowrap())
}

/// Asks `question` in a modal dialog of `parent`'s, and calls `then` if the
/// answer is yes. Escape, the dialog's close button and "Cancel" are no.
fn confirm(parent: WindowRef, question: &str, yes: &str, then: impl Fn() + 'static) {
    let (question, yes) = (question.to_owned(), yes.to_owned());
    let then = Rc::new(then);
    open_window(
        Window::new("Are you sure?")
            .modal(parent)
            .size(360.0, 140.0),
        move || {
            let me = current_window().expect("made as a window's view");
            col()
                .w_full()
                .h_full()
                .padding(16.0)
                .gap(16.0)
                .background(BG)
                .color(TEXT)
                .on_key(move |k| {
                    k.is(Keysym::Escape) && {
                        me.close();
                        true
                    }
                })
                .child(text(question).grow())
                .child(
                    row()
                        .gap(8.0)
                        .justify_end()
                        .child(button("Cancel", ACCENT, move || me.close()))
                        .child(
                            button(&yes, DANGER, move || {
                                me.close();
                                then();
                            })
                            .autofocus(),
                        ),
                )
        },
    );
}

/// A search box of `parent`'s, which says how often `query` is in `notes`.
/// It stays above the notes and they can still be written in.
fn find(parent: WindowRef, notes: Signal<String>, query: Signal<String>) -> WindowRef {
    open_window(
        Window::new("Find").parent(parent).size(320.0, 110.0),
        move || {
            let found = move || {
                let q = query.get();
                match notes.with(|n| n.matches(q.as_str()).count()) {
                    _ if q.is_empty() => String::new(),
                    0 => "Not there".into(),
                    1 => "Once".into(),
                    n => format!("{n} times"),
                }
            };
            col()
                .w_full()
                .h_full()
                .padding(16.0)
                .gap(8.0)
                .background(BG)
                .color(TEXT)
                .child(
                    input(query)
                        .padding(Edges::xy(10.0, 8.0))
                        .radius(8.0)
                        .background(SURFACE.alpha(0.5))
                        .placeholder("Find in the notes")
                        .on_change(move |t| query.set(t))
                        .autofocus(),
                )
                .child(text(found).color(SUBTLE))
        },
    )
}

fn notes_window(notes: Signal<String>) -> El<kind::Div> {
    let me = current_window().expect("made as a window's view");
    let query = signal(String::new());
    let finder: Signal<Option<WindowRef>> = signal(None);
    col()
        .w_full()
        .h_full()
        .padding(16.0)
        .gap(12.0)
        .background(BG)
        .color(TEXT)
        .child(
            row()
                .gap(8.0)
                .child(button("Find…", ACCENT, move || {
                    match finder.get().filter(|f| f.is_open()) {
                        // Already open: closing it is what the button does then.
                        Some(f) => f.close(),
                        None => finder.set(Some(find(me, notes, query))),
                    }
                }))
                .child(button("Clear…", DANGER, move || {
                    confirm(me, "Clear all the notes?", "Clear", move || {
                        notes.set(String::new())
                    })
                })),
        )
        .child(
            input(notes)
                .multiline()
                .grow()
                .padding(Edges::xy(10.0, 8.0))
                .radius(8.0)
                .background(SURFACE.alpha(0.5))
                .placeholder("Notes, which closing the window asks about")
                .on_change(move |t| notes.set(t))
                .autofocus(),
        )
        .child(
            text("The search box stays above this window and goes with it; a dialog keeps it from being used.")
                .color(SUBTLE),
        )
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    let notes = Scope::root().run(|| signal(String::new()));
    let window = Window::new("Notes").size(560.0, 400.0);
    // Its `WindowRef` is only known once it opens, so the question is
    // asked through a signal the view fills in.
    let me: Signal<Option<WindowRef>> = Scope::root().run(|| signal(None));
    let window = window.on_close(move || {
        let Some(me) = me.get() else { return true };
        if notes.with(String::is_empty) {
            return true;
        }
        confirm(me, "Close and lose the notes?", "Close", move || me.close());
        false
    });
    App::new()
        .window(window, move || {
            me.set(current_window());
            notes_window(notes)
        })
        .run()
}
