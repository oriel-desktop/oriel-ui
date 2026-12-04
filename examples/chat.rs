//! A chat: messages as long as they are, wrapped, in a list that sticks to
//! its end: scrolled to within 80 of the bottom, what comes shows there,
//! while scrolled further up it stays where it was; what you send scrolls
//! to the bottom however far up it was. "Earlier" puts older messages
//! above without moving what shows. Each message is its row's key.
//! `cargo run --example chat`

use oriel_ui::*;

const BG: Color = Color::hex(0x1e1e2e);
const SURFACE: Color = Color::hex(0x313244);
const MINE: Color = Color::hex(0x3b4f7a);
const TEXT: Color = Color::hex(0xcdd6f4);
const SUBTLE: Color = Color::hex(0x9399b2);

const WORDS: &[&str] = &[
    "ok",
    "Are you coming tonight?",
    "The list measures each row as it comes out, so a long message takes as many lines as it needs and the ones below it move down.",
    "sure",
    "Rows above what shows can change height without what shows moving.",
    "👍",
    "When this list is scrolled to its end it stays there as messages come; scrolled up, it stays where it is.",
];

#[derive(Clone)]
struct Message {
    id: u64,
    mine: bool,
    text: String,
}

fn message(id: u64) -> Message {
    let i = id as usize;
    Message {
        id,
        mine: i.is_multiple_of(3),
        text: WORDS[i % WORDS.len()].to_owned(),
    }
}

fn bubble(m: &Message) -> El<kind::Div> {
    let b = col()
        .max_w(320.0)
        .padding(Edges::xy(12.0, 8.0))
        // The corner on the sender's side, at the bottom, is square.
        .corners(if m.mine {
            Corners::new(12.0, 12.0, 3.0, 12.0)
        } else {
            Corners::new(12.0, 12.0, 12.0, 3.0)
        })
        .background(if m.mine { MINE } else { SURFACE })
        .child(text(m.text.clone()).selectable())
        .child(text(format!("#{}", m.id)).font_size(11.0).color(SUBTLE));
    let line = row().padding(Edges::xy(12.0, 4.0));
    if m.mine {
        line.justify_end().child(b)
    } else {
        line.child(b)
    }
}

fn view() -> El<kind::Div> {
    let messages = signal((100..130).map(message).collect::<Vec<_>>());
    let draft = signal(String::new());
    let next = signal(130u64);
    let list_ref = NodeRef::new();
    let send = move || {
        let text = draft.get_untracked();
        if text.trim().is_empty() {
            return;
        }
        let id = next.get_untracked();
        next.set(id + 1);
        messages.update(|v| {
            v.push(Message {
                id,
                mine: true,
                text,
            })
        });
        draft.set(String::new());
        list_ref.scroll_to_end();
    };
    let earlier = move || {
        let first = messages.with_untracked(|v| v.first().map_or(100, |m| m.id));
        let older: Vec<_> = (first.saturating_sub(20)..first).map(message).collect();
        messages.update(|v| v.splice(0..0, older).for_each(drop));
    };
    let button = |label: &str| {
        row()
            .padding(Edges::xy(12.0, 6.0))
            .radius(6.0)
            .background(SURFACE)
            .no_shrink()
            .child(text(label).nowrap())
    };
    col()
        .background(BG)
        .color(TEXT)
        .child(
            row()
                .padding(8.0)
                .gap(8.0)
                .items_center()
                .child(button("Earlier").on_click(move |_| earlier()))
                .child(text(move || format!("{} messages", messages.with(Vec::len))).color(SUBTLE)),
        )
        .child(
            list(messages, |m| m.id, bubble)
                .estimate(56.0)
                .stick_to_end(80.0)
                .grow()
                .node_ref(list_ref),
        )
        .child(
            row()
                .padding(8.0)
                .gap(8.0)
                .child(
                    input(draft)
                        .grow()
                        .padding(Edges::xy(10.0, 6.0))
                        .radius(6.0)
                        .background(SURFACE)
                        .placeholder("Message")
                        .autofocus()
                        .on_change(move |t| draft.set(t))
                        .on_submit(send),
                )
                .child(button("Send").on_click(move |_| send())),
        )
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    App::new()
        .window(
            Window::new("Chat")
                .app_id("oriel-ui-chat")
                .size(420.0, 560.0),
            view,
        )
        .run()
}
