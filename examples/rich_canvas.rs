//! Minimal rich-text editor host built on `oriel-ui`'s low-level primitives:
//! - `TextBuffer` with multi-style `TextRun`s, `InlineBox` chips, and `ink_rects`
//! - `canvas(...)` layered custom painting + breathing caret via `request_frame()`
//! - Multi-slot `TextClient` (`ImeContext::scope` + `NodeRef::reset_ime()`)
//! - Immediate pointer capture (`on_pointer_down` / `move` / `up` with click count)
//! - Multi-MIME rich clipboard (`set_clipboard(Content)` + `clipboard()`)
//!
//! Run with: `cargo run --example rich_canvas`

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use oriel_ui::*;

const BG: Color = Color::hex(0x181825);
const CARD: Color = Color::hex(0x1e1e2e);
const SURFACE: Color = Color::hex(0x313244);
const TEXT: Color = Color::hex(0xcdd6f4);
const SUBTLE: Color = Color::hex(0x9399b2);
const ACCENT: Color = Color::hex(0x89b4fa);
const HIGHLIGHT: Color = Color::rgba(0.98, 0.89, 0.69, 0.22);
const SELECTION: Color = Color::rgba(0.54, 0.71, 0.98, 0.28);
const TAG_BG: Color = Color::hex(0x45475a);
const SLICE_MIME: &str = "application/x-oriel-rich-slice";

#[derive(Clone, Debug)]
struct RichSlice {
    block: usize,
    text: String,
}

#[derive(Clone)]
struct Block {
    heading: bool,
    text: String,
    tag: Option<&'static str>,
}

#[derive(Clone)]
struct DocState {
    blocks: Vec<Block>,
    active: usize,
    anchor: usize,
    cursor: usize,
    preedit: Option<Preedit>,
    status: String,
}

struct BlockLayout {
    y: f32,
    x: f32,
    buf: TextBuffer,
    paints: Vec<TextPaint>,
    highlight: Option<std::ops::Range<usize>>,
}

impl DocState {
    fn initial() -> Self {
        Self {
            blocks: vec![
                Block {
                    heading: true,
                    text: String::from("Incipit-Style Rich Canvas"),
                    tag: Some("v0.1"),
                },
                Block {
                    heading: false,
                    text: String::from(
                        "Click or drag anywhere to place the caret, double-click a word, type with an IME, or press Ctrl+C / Ctrl+V to test multi-MIME rich clipboard.",
                    ),
                    tag: Some("inline-box"),
                },
            ],
            active: 1,
            anchor: 0,
            cursor: 0,
            preedit: None,
            status: String::from("Ready — click inside the canvas to edit"),
        }
    }

    fn selection(&self) -> std::ops::Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    /// Where in block `idx`'s own text a point of the canvas is: what is
    /// being composed is laid out with it but is not of it, nor is its tag.
    fn offset_at(&self, idx: usize, bl: &BlockLayout, pos: Vec2) -> (usize, Affinity) {
        let (hit, affinity) = bl.buf.hit((pos.x - bl.x, pos.y - bl.y));
        let text = &self.blocks[idx].text;
        let cursor = self.cursor.min(text.len());
        let composed = match &self.preedit {
            Some(pre) if idx == self.active => pre.text.len(),
            _ => 0,
        };
        let own = if hit > cursor {
            cursor.max(hit.saturating_sub(composed))
        } else {
            hit
        };
        (own.min(text.len()), affinity)
    }

    fn layouts(&self, width: f32) -> Vec<BlockLayout> {
        let mut y = 16.0;
        let mut out = Vec::with_capacity(self.blocks.len());
        for (idx, b) in self.blocks.iter().enumerate() {
            let x = if b.heading { 16.0 } else { 28.0 };
            let avail = (width - x - 16.0).max(60.0);
            let base = if b.heading {
                Font::new(24.0).bold().line_height(32.0)
            } else {
                Font::new(15.0).line_height(24.0)
            };
            let mut shown = b.text.clone();
            let cursor = self.cursor.min(shown.len());
            if idx == self.active
                && let Some(pre) = &self.preedit
            {
                shown.insert_str(cursor, &pre.text);
            }
            let mut runs = vec![TextRun::text(&shown, base.clone())];
            let mut paints = vec![TextPaint::new(TEXT)];
            if b.tag.is_some() {
                runs.push(TextRun::text(" ", base.clone()));
                paints.push(TextPaint::new(TEXT));
                runs.push(TextRun::inline_box(
                    InlineBox::new(idx as u64, 72.0, 20.0).baseline(15.0),
                    base,
                ));
                paints.push(TextPaint::new(ACCENT));
            }
            let buf = TextBuffer::shaped(&runs, TextOptions::default(), Some(avail));
            let h = buf.size().y;
            let highlight = (!b.heading && shown.len() >= 13).then_some(0..13);
            out.push(BlockLayout {
                y,
                x,
                buf,
                paints,
                highlight,
            });
            y += h + 16.0;
        }
        out
    }
}

struct EditorClient {
    state: Signal<DocState>,
    width: Rc<RefCell<f32>>,
}

impl TextClient for EditorClient {
    fn context(&self) -> Option<ImeContext> {
        let w = *self.width.borrow();
        self.state.with_untracked(|s| {
            let layouts = s.layouts(w);
            let bl = layouts.get(s.active)?;
            let b = &s.blocks[s.active];
            let cm = bl
                .buf
                .caret(s.cursor.min(b.text.len()), Affinity::Downstream, 0.0);
            let rect = Rect::new(bl.x + cm.x, bl.y + cm.top, 2.0, cm.height);
            Some(
                ImeContext::new(rect)
                    .scope(s.active as u64)
                    .multiline(true)
                    .surrounding(surrounding(&b.text, s.cursor, s.anchor)),
            )
        })
    }

    fn apply(&self, scope: u64, edit: &ImeEdit) {
        self.state.update(|s| {
            // Of a block that was left: what was composed there is gone.
            if scope != s.active as u64 {
                return;
            }
            s.preedit = None;
            let sel = s.selection();
            let b = &mut s.blocks[s.active];
            // An input method may count what it deletes as it likes.
            let start = sel.start.saturating_sub(edit.delete.0);
            let start = b.text.floor_char_boundary(start);
            let end = sel.end.saturating_add(edit.delete.1);
            let end = b.text.ceil_char_boundary(end);
            if edit.commit.is_some()
                || edit.delete != (0, 0)
                || (edit.preedit.is_some() && !sel.is_empty())
            {
                let ins = edit.commit.as_deref().unwrap_or("");
                b.text.replace_range(start..end, ins);
                s.cursor = start + ins.len();
                s.anchor = s.cursor;
            }
            s.preedit = edit.preedit.clone();
        });
    }
}

fn copy_selection(state: Signal<DocState>) {
    state.update(|s| {
        let mut range = s.selection();
        let text = &s.blocks[s.active].text;
        if range.is_empty() {
            range = 0..text.len();
        }
        let slice = text[range].to_owned();
        let html = format!("<strong>{}</strong>", slice);
        let json = format!("{{\"block\":{},\"text\":{:?}}}", s.active, slice);
        set_clipboard(
            Content::new()
                .value(RichSlice {
                    block: s.active,
                    text: slice.clone(),
                })
                .bytes(SLICE_MIME, json.into_bytes())
                .bytes(Mime::HTML, html.into_bytes())
                .text(slice.clone()),
        );
        s.status = format!("Copied {:?} as RichSlice + JSON + HTML + UTF-8 text", slice);
    });
}

fn paste_clipboard(state: Signal<DocState>) {
    let Some(offer) = clipboard() else {
        state.update(|s| s.status = String::from("Clipboard is empty"));
        return;
    };
    if let Some(in_proc) = offer.value::<RichSlice>() {
        state.update(|s| {
            let sel = s.selection();
            s.blocks[s.active]
                .text
                .replace_range(sel.clone(), &in_proc.text);
            s.cursor = sel.start + in_proc.text.len();
            s.anchor = s.cursor;
            s.status = format!("Pasted zero-copy RichSlice from block {}", in_proc.block);
        });
        return;
    }
    let types: Vec<String> = offer.types().iter().map(ToString::to_string).collect();
    spawn_local(async move {
        let html = if offer.has(&Mime::HTML) {
            offer.read(Mime::HTML).await.map(|b| b.len())
        } else {
            None
        };
        if let Some(txt) = offer.text().await {
            state.update(|s| {
                let sel = s.selection();
                s.blocks[s.active].text.replace_range(sel.clone(), &txt);
                s.cursor = sel.start + txt.len();
                s.anchor = s.cursor;
                s.status = format!(
                    "Pasted external text (HTML bytes: {:?}, types: {:?})",
                    html, types
                );
            });
        }
    });
}

fn view() -> El<kind::Div> {
    let state = signal(DocState::initial());
    let host_ref: NodeRef<kind::Canvas> = NodeRef::new();
    let last_width = Rc::new(RefCell::new(640.0_f32));
    let dragging = Rc::new(RefCell::new(false));

    let w_paint = last_width.clone();
    let w_down = last_width.clone();
    let w_move = last_width.clone();
    let drag_down = dragging.clone();
    let drag_move = dragging.clone();
    let drag_up = dragging.clone();
    let drag_cancel = dragging.clone();

    // When the caret began to breathe.
    let began: Cell<Option<Instant>> = Cell::new(None);

    let editor = canvas(move |cx| {
        let w = cx.size().x.max(100.0);
        *w_paint.borrow_mut() = w;
        let focused = cx.focused() && cx.window_focused();
        state.with(|s| {
            let layouts = s.layouts(w);
            for (idx, bl) in layouts.iter().enumerate() {
                cx.offset((bl.x, bl.y), |cx| {
                    if !s.blocks[idx].heading {
                        let bar = 16.0 - bl.x;
                        cx.line((bar, 2.0), (bar, bl.buf.size().y - 2.0), 3.0, ACCENT);
                    }
                    if let Some(hl) = &bl.highlight {
                        for ink in bl.buf.ink_rects(hl.clone()) {
                            cx.fill(ink.rect, 4.0, HIGHLIGHT);
                        }
                    }
                    if idx == s.active {
                        let sel = s.selection();
                        if !sel.is_empty() {
                            for r in bl.buf.selection_rects(sel) {
                                cx.fill(r, 3.0, SELECTION);
                            }
                        }
                    }
                    cx.text(&bl.buf, (0.0, 0.0), &bl.paints, false);
                    if let Some(tag_label) = s.blocks[idx].tag {
                        let tag_font = Font::new(11.0).bold();
                        let pill_text = TextBuffer::plain(tag_label, tag_font);
                        for ib in bl.buf.inline_boxes() {
                            let r = ib.rect;
                            cx.fill(r, 10.0, TAG_BG);
                            cx.stroke(r, 10.0, 1.0, ACCENT.alpha(0.5));
                            let ts = pill_text.size();
                            let tx = r.x + (r.w - ts.x) * 0.5;
                            let ty = r.y + (r.h - ts.y) * 0.5;
                            cx.text(&pill_text, (tx, ty), &[TextPaint::new(ACCENT)], false);
                        }
                    }
                    if idx == s.active && focused {
                        let max_off = s.blocks[idx].text.len();
                        let caret_off =
                            s.cursor.min(max_off) + s.preedit.as_ref().map_or(0, |p| p.text.len());
                        if let Some(pre) = &s.preedit {
                            let start = s.cursor.min(max_off);
                            for ink in bl.buf.ink_rects(start..start + pre.text.len()) {
                                let y = ink.baseline + 2.0;
                                cx.line((ink.rect.x, y), (ink.rect.x + ink.rect.w, y), 1.5, ACCENT);
                            }
                        }
                        let cm = bl.buf.caret(caret_off, Affinity::Downstream, 0.0);
                        let start = began.get().unwrap_or(cx.now());
                        began.set(Some(start));
                        let secs = (cx.now() - start).as_secs_f32();
                        let pulse = 0.55 + 0.45 * (secs * 5.0).cos();
                        let h = cm.ascent + cm.descent;
                        let top = cm.baseline - cm.ascent;
                        cx.fill(
                            Rect::new(cm.x, top, 2.0, h.max(14.0)),
                            1.0,
                            ACCENT.alpha(pulse),
                        );
                        cx.request_frame();
                    }
                });
            }
        });
    })
    .node_ref(host_ref)
    .w_full()
    .h(220.0)
    .background(CARD)
    .radius(8.0)
    .border(1.0, SURFACE)
    .focused(|l| l.border_color(ACCENT))
    .cursor(Cursor::Text)
    .autofocus()
    .text_client(EditorClient {
        state,
        width: last_width.clone(),
    })
    .on_pointer_down(move |ev| {
        if ev.button != Button::Left {
            return false;
        }
        *drag_down.borrow_mut() = true;
        let w = *w_down.borrow();
        let mut same_block = false;
        state.update(|s| {
            let layouts = s.layouts(w);
            let idx = layouts
                .iter()
                .rposition(|bl| ev.local.y >= bl.y - 6.0)
                .unwrap_or(0);
            same_block = s.active == idx;
            let max_len = s.blocks[idx].text.len();
            let (at, aff) = s.offset_at(idx, &layouts[idx], ev.local);
            s.active = idx;
            s.preedit = None;
            match ev.count {
                2 => {
                    // As it is laid out with nothing composed in it.
                    let word = s.layouts(w)[idx].buf.word_at(at, aff);
                    s.anchor = word.start.min(max_len);
                    s.cursor = word.end.min(max_len);
                }
                3.. => {
                    s.anchor = 0;
                    s.cursor = max_len;
                }
                _ => {
                    // A selection is within one block.
                    if !ev.mods.shift || !same_block {
                        s.anchor = at;
                    }
                    s.cursor = at;
                }
            }
        });
        if same_block {
            host_ref.reset_ime();
        }
        true
    })
    .on_pointer_move(move |ev| {
        if !*drag_move.borrow() {
            return;
        }
        let w = *w_move.borrow();
        state.update(|s| {
            let layouts = s.layouts(w);
            (s.cursor, _) = s.offset_at(s.active, &layouts[s.active], ev.local);
        });
    })
    .on_pointer_up(move |_| {
        *drag_up.borrow_mut() = false;
    })
    .on_pointer_cancel(move || {
        *drag_cancel.borrow_mut() = false;
    })
    .on_key(move |k| {
        if k.ctrl(Keysym::c) {
            copy_selection(state);
            return true;
        }
        if k.ctrl(Keysym::v) {
            paste_clipboard(state);
            return true;
        }
        if k.is(Keysym::BackSpace) {
            state.update(|s| {
                let sel = s.selection();
                let t = &mut s.blocks[s.active].text;
                if !sel.is_empty() {
                    t.replace_range(sel.clone(), "");
                    s.cursor = sel.start;
                    s.anchor = s.cursor;
                } else if s.cursor > 0 {
                    let prev = t[..s.cursor]
                        .char_indices()
                        .next_back()
                        .map_or(0, |(i, _)| i);
                    t.replace_range(prev..s.cursor, "");
                    s.cursor = prev;
                    s.anchor = prev;
                }
            });
            return true;
        }
        if !k.mods.ctrl && !k.mods.alt && !k.mods.logo && !k.text.is_empty() {
            state.update(|s| {
                let sel = s.selection();
                s.blocks[s.active].text.replace_range(sel.clone(), &k.text);
                s.cursor = sel.start + k.text.len();
                s.anchor = s.cursor;
            });
            return true;
        }
        false
    });

    col()
        .w_full()
        .h_full()
        .padding(20.0)
        .gap(12.0)
        .background(BG)
        .color(TEXT)
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(
                    row()
                        .padding(Edges::xy(12.0, 6.0))
                        .background(SURFACE)
                        .radius(6.0)
                        .on_click(move |_| copy_selection(state))
                        .child(text("Copy Rich (Ctrl+C)").font_size(13.0)),
                )
                .child(
                    row()
                        .padding(Edges::xy(12.0, 6.0))
                        .background(SURFACE)
                        .radius(6.0)
                        .on_click(move |_| paste_clipboard(state))
                        .child(text("Paste Rich (Ctrl+V)").font_size(13.0)),
                ),
        )
        .child(editor)
        .child(
            text(move || state.with(|s| s.status.clone()))
                .font_size(12.0)
                .color(SUBTLE),
        )
}

fn main() -> Result<()> {
    App::new()
        .window(Window::new("Rich Canvas Demo").size(720.0, 340.0), view)
        .run()
}
