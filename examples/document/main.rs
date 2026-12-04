//! A long document, drawn on one canvas and edited as one text: blocks that
//! are selected across, undone, written into with an input method, and laid
//! out only as they come near. It is here to try what that takes of the
//! library, scrolling above all: F1 keeps what shows where it is by
//! `shift_scroll`, F2 by `scroll_to`, and F3 not at all; a touchpad's fling
//! up tells them apart.
//!
//! What is written may be bold (Ctrl+B), italic (Ctrl+I), struck
//! (Ctrl+Shift+X), code (Ctrl+E) or a link (Ctrl+K, and Ctrl and a click to
//! follow it), or be typed as Markdown has those. `| a | b |` and Enter make
//! a table: Tab goes through its cells, and Alt and Shift with an arrow add a
//! row or a column, with Backspace and Delete take them away, and with A set
//! what is in them otherwise. "- ", "1. " and "[ ] " begin lists, which Tab
//! puts deeper; Ctrl+Enter has something to do done. "```" and Enter begin
//! code, which Ctrl+Enter leaves, "---" and Enter make a line across, and
//! Shift and Enter end a line within a block.
//!
//! A file that is named is shown in place of what is made up, with what there
//! is no block for as it is written, which is not edited. There is no saving
//! it yet; `markdown::File` is what would write it.
//!
//! `cargo run --example document [FILE.md | BLOCKS] [--arriving]`

mod doc;
mod layout;
mod markdown;
mod rich;
mod view;

use std::cell::Cell;
use std::time::Duration;

use doc::Doc;
use markdown::File;
use oriel_ui::{App, Result, Window, interval, spawn_local};
use view::Editor;

/// Something to read, its blocks of all sorts of lengths.
fn made_up(n: usize) -> Doc {
    const SAYS: [&str; 4] = [
        "The **quick** brown fox jumps over the *lazy* dog, and goes on to `see(what)` there is. ",
        "滚动的时候，**上面的内容**还没有排版，高度只能~~猜~~先估计。",
        "Mixed 中英文 in one paragraph, with [a link](https://example.org/), `3.14` and emoji 😀. ",
        "一段不长也不短的文字，用来看看换行和标点。",
    ];
    let block = |i: usize| match i {
        _ if i.is_multiple_of(40) => format!("# Chapter {}", i / 40 + 1),
        _ if i.is_multiple_of(13) => format!("## 第 {i} *节*"),
        _ if i % 17 == 3 => {
            let item = |n: usize| {
                let mark = ["- ", "1. ", "- [ ] ", "- [x] "][(i / 17 + n / 3) % 4];
                let says = SAYS[(i + n) % 4].repeat(1 + (i * n) % 5 / 4);
                format!("{}{mark}{says}", "    ".repeat(n % 3))
            };
            (0..3 + i % 5).map(item).collect::<Vec<_>>().join("\n")
        }
        _ if i % 11 == 5 => {
            let row = |r: usize| {
                let cell = |c: usize| SAYS[(i + r + c) % 4].repeat((i + r * c) % 3 / 2 + 1);
                format!("| **{r}** | {} | {} |\n", cell(1), cell(2))
            };
            let rows: String = (1..2 + i % 4).map(row).collect();
            format!("| {i} | one | two |\n| --: | --- | :-: |\n{rows}")
                .trim_end()
                .to_owned()
        }
        _ => format!("({i}) {}", SAYS[i % 4].repeat(1 + i * 7 % 11)),
    };
    let text: Vec<_> = (0..n).map(block).collect();
    File::open(text.join("\n\n")).1
}

fn main() -> Result<()> {
    env_logger::init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let n = args.iter().find_map(|a| a.parse().ok()).unwrap_or(10_000);
    let arriving = args.iter().any(|a| a == "--arriving");
    let named = args.iter().find(|a| a.ends_with(".md"));
    let doc = match named.map(|f| (f, std::fs::read_to_string(f))) {
        Some((f, Err(e))) => {
            eprintln!("{f}: {e}");
            std::process::exit(1);
        }
        Some((_, Ok(text))) => File::open(text).1,
        None => made_up(n),
    };
    let doc = Cell::new(Some(doc));
    let window = Window::new("Document")
        .app_id("oriel-ui-document")
        .size(900.0, 700.0);
    let view = move || {
        let editor = Editor::new(doc.take().expect("it is shown once"));
        if arriving {
            let ed = editor.clone();
            spawn_local(async move {
                let mut tick = interval(Duration::from_millis(400));
                loop {
                    tick.tick().await;
                    ed.arrive();
                }
            });
        }
        editor.view()
    };
    App::new().window(window, view).run()
}
