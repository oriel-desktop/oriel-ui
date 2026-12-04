//! A counter, a list that scrolls, inputs (one with completions in a
//! dropdown), buttons that show hover, press, keyboard focus and a
//! tooltip, a task on a timer, and work done on other threads.
//! `cargo run --example counter`

use oriel_ui::*;

const BG: Color = Color::hex(0x1e1e2e);
const SURFACE: Color = Color::hex(0x313244);
const TEXT: Color = Color::hex(0xcdd6f4);
const ACCENT: Color = Color::hex(0x89b4fa);

fn button(label: &str, on_click: impl Fn() + 'static) -> El<kind::Div> {
    row()
        .padding(Edges::xy(14.0, 8.0))
        .radius(8.0)
        .background(SURFACE)
        .border(1.0, SURFACE)
        .shadow(Shadow::new(0.0, 2.0, 6.0, Color::BLACK.alpha(0.3)))
        .hover(|l| l.background(Color::hex(0x45475a)))
        .active(|l| l.background(ACCENT).color(BG))
        .focused(|l| l.border_color(ACCENT))
        .on_click(move |_| on_click())
        .child(text(label).nowrap())
}

/// An input's frame: what shows it is focused is the border.
fn field<K: kind::Boxed>(input: El<K>) -> El<K> {
    input
        .padding(Edges::xy(10.0, 8.0))
        .radius(8.0)
        .background(SURFACE.alpha(0.5))
        .border(1.0, SURFACE)
        .hover(|l| l.border_color(Color::hex(0x585b70)))
        .focused(|l| l.border_color(ACCENT))
}

/// How many primes there are below `n`, slowly enough to take a moment.
fn primes_below(n: u32) -> usize {
    (2..n)
        .filter(|&k| (2..).take_while(|d| d * d <= k).all(|d| k % d != 0))
        .count()
}

fn view() -> El<kind::Div> {
    let count = signal(0);
    let primes = signal(String::from("Not counted yet"));
    let busy = signal(false);
    let uptime = signal(0u64);
    // A thread of its own that tells the window every second.
    let remote = uptime.remote();
    std::thread::spawn(move || {
        let mut s = 0;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            s += 1;
            remote.set(s);
        }
    });
    // A task on the UI thread: a countdown on a timer, which pressing
    // again starts over (the last one is cancelled).
    let countdown = signal(String::new());
    let running: std::rc::Rc<std::cell::RefCell<Option<Task<()>>>> = Default::default();
    let start_countdown = move || {
        if let Some(old) = running.borrow_mut().take() {
            old.cancel();
        }
        *running.borrow_mut() = Some(spawn_local(async move {
            let mut every = interval(std::time::Duration::from_millis(500));
            for left in (1..=5).rev() {
                countdown.set(format!("{left}…"));
                every.tick().await;
            }
            countdown.set("Go!".into());
        }));
    };
    let items = signal((1..=30).map(|i| format!("Item {i}")).collect::<Vec<_>>());
    let draft = signal(String::new());
    let notes = signal(String::new());
    let add = move || {
        let text = draft.get_untracked();
        draft.set(String::new());
        items.update(|items| {
            let n = items.len() + 1;
            items.push(if text.trim().is_empty() {
                format!("Item {n}: 中文和 emoji 👋 也能显示")
            } else {
                text
            });
        });
    };
    // Completions: the items that begin with what is typed, shown under the
    // input while there are any (and Escape has not put them away).
    let matches = memo(move || {
        let typed = draft.get().to_lowercase();
        if typed.trim().is_empty() {
            return Vec::new();
        }
        items.with(|items| {
            items
                .iter()
                .filter(|i| i.to_lowercase().starts_with(&typed) && i.to_lowercase() != typed)
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let suggest = signal(false);
    effect(move || {
        let any = !matches.with(Vec::is_empty);
        if suggest.get_untracked() != any {
            suggest.set(any);
        }
    });
    let completions = move || {
        col()
            .min_w(220.0)
            .padding(4.0)
            .radius(8.0)
            .background(SURFACE)
            .color(TEXT)
            .child(for_each(
                move || matches.get(),
                |m| m.clone(),
                move |m| {
                    let chosen = m.clone();
                    row()
                        .padding(Edges::xy(10.0, 6.0))
                        .radius(4.0)
                        .hover(|l| l.background(Color::hex(0x45475a)))
                        .on_click(move |_| {
                            draft.set(chosen.clone());
                            suggest.set(false);
                        })
                        .child(text(m).nowrap())
                },
            ))
    };
    col()
        .background(BG)
        .color(TEXT)
        .padding(20.0)
        .gap(16.0)
        .child(
            text(move || format!("Count: {}", count.get()))
                .font_size(28.0)
                .bold(),
        )
        .child(
            row()
                .gap(8.0)
                .child(button("−1", move || count.update(|c| *c -= 1)))
                .child(button("+1", move || count.update(|c| *c += 1)))
                .child(button("Add item", add))
                .child(button("Clear", move || items.update(Vec::clear))),
        )
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(button("Count down", start_countdown))
                .child(text(countdown).nowrap()),
        )
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(
                    button("Count primes", move || {
                        if busy.get_untracked() {
                            return;
                        }
                        busy.set(true);
                        primes.set("Counting on another thread…".into());
                        background(
                            || primes_below(300_000),
                            move |n| {
                                busy.set(false);
                                primes.set(format!("{n} primes below 300,000"));
                            },
                        );
                    })
                    .tooltip("Counts on a thread of its own: the window goes on answering"),
                )
                .child(text(primes))
                .child(
                    text(move || format!("· up {} s", uptime.get())).color(Color::hex(0x9399b2)),
                ),
        )
        .child(
            field(input(draft))
                .placeholder("New item, Enter to add")
                .on_change(move |t| draft.set(t))
                .on_submit(add)
                .popup(Popup::dropdown(suggest, completions)),
        )
        .child(
            field(input(notes))
                .multiline()
                .min_h(60.0)
                .placeholder("Notes")
                .on_change(move |t| notes.set(t)),
        )
        .child(
            scroll()
                .grow()
                .radius(10.0)
                .background(SURFACE.alpha(0.5))
                .padding(8.0)
                .gap(4.0)
                .child(
                    for_each(
                        move || items.get().into_iter().enumerate(),
                        |item| item.clone(),
                        |(_, item)| {
                            row()
                                .padding(8.0)
                                .radius(6.0)
                                .hover(|l| l.background(SURFACE))
                                .child(text(item))
                        },
                    )
                    .fallback(|| text("Nothing here yet").padding(8.0).color(TEXT.alpha(0.5))),
                ),
        )
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    App::new()
        .window(
            Window::new("oriel-ui counter")
                .app_id("oriel-ui-counter")
                .size(480.0, 640.0),
            view,
        )
        .run()
}
