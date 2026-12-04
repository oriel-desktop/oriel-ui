//! The editor: a canvas as big as what shows of the document, under a box
//! that scrolls nothing but how long the document is, both in what has the
//! keyboard. Nothing of the document is an element of its own.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use oriel_ui::*;

use crate::doc::{At, Doc, Kind, List, Pos, Selection, depth_of};
use crate::layout::{Anchor, Layout, Looks};
use crate::markdown;
use crate::rich::{Mark, Marks, Rich};

const BACK: Color = Color::hex(0xfbfbfd);
const INK: Color = Color::hex(0x24292f);
const FAINT: Color = Color::hex(0x8a919c);
const ACCENT: Color = Color::hex(0x3366cc);
const CHOSEN: Color = Color::rgba(0.2, 0.4, 0.8, 0.22);
const CODE: Color = Color::hex(0xb3365e);
const CODE_BACK: Color = Color::rgba(0.4, 0.45, 0.55, 0.13);
const EDGE: Color = Color::hex(0xd5dae2);
const HEAD: Color = Color::hex(0xf1f3f7);
/// The widest a column is, and the least there is either side of it.
const COLUMN: f32 = 720.0;
const MARGIN: f32 = 40.0;
/// How much there is above and below the document.
const PAD: f32 = 32.0;
/// How near the edge the cursor is let come.
const NEAR: f32 = 24.0;
const BLINK: Duration = Duration::from_millis(530);

/// What is copied, as it is pasted here: with nothing lost to what other
/// programs are told of it.
struct Copied(Vec<(Kind, Rich)>);

/// How a run is drawn.
fn paint(marks: &Marks) -> TextPaint {
    let color = match marks {
        Marks { link: Some(_), .. } => ACCENT,
        Marks { code: true, .. } => CODE,
        _ => INK,
    };
    TextPaint::new(color)
        .underline(marks.link.is_some())
        .strikethrough(marks.strike)
}

/// How each run of what is laid out is drawn, the first with nothing to be.
fn paints(looks: &Looks, done: bool) -> Vec<TextPaint> {
    let marks = looks.runs.iter().map(|(_, m)| match paint(m) {
        paint if done => TextPaint {
            color: FAINT,
            ..paint.strikethrough(true)
        },
        paint => paint,
    });
    std::iter::once(INK.into()).chain(marks).collect()
}

/// What is done as what is above what shows turns out higher than it was
/// taken to be: what this is here to be tried with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Keeps {
    Shifting,
    Scrolling,
    Nothing,
}

struct State {
    doc: Doc,
    layout: Layout,
    affinity: Affinity,
    /// Where Up and Down keep to, across.
    goal: Option<f32>,
    preedit: Option<Preedit>,
    /// How far down the document what shows begins, as it is or is about to
    /// be, and how big what shows is.
    offset: f32,
    size: Vec2,
    keeps: Keeps,
    /// The mouse selects: from where it pressed, and where it is.
    selecting: Option<((Pos, Pos), Vec2)>,
    shifts: usize,
    /// The numbers of items, as they are drawn.
    numbers: HashMap<usize, TextBuffer>,
    blinked: Instant,
    began: Instant,
    /// What the last drawing had at its top.
    top: Option<Anchor>,
    /// Where each frame had what shows begin, as a block and how far into it.
    #[cfg(test)]
    pub drawn: Vec<(usize, f32)>,
}

impl State {
    fn column(size: Vec2) -> f32 {
        (size.x - 2.0 * MARGIN).clamp(80.0, COLUMN)
    }

    /// Where in the document a point of what shows is.
    fn point(&self, p: Vec2) -> Vec2 {
        let left = (self.size.x - self.layout.width()) / 2.0;
        Vec2::new(p.x - left, p.y + self.offset - PAD)
    }

    fn caret(&mut self) -> Rect {
        let head = self.doc.selection().head;
        self.layout.caret(&self.doc, head, self.affinity)
    }

    /// What is to stay where it is as the document changes: the block with
    /// the cursor while that shows, else the one at the top.
    fn anchor(&mut self) -> Anchor {
        let caret = self.caret();
        let y = caret.y + PAD - self.offset;
        let block = self.doc.selection().head.block;
        match self.doc.index_of(block) {
            Some(i) if y >= 0.0 && y < self.size.y => Anchor {
                block,
                into: self.offset - PAD - self.layout.top(&self.doc, i),
            },
            _ => self.layout.anchor(&self.doc, self.offset - PAD),
        }
    }

    /// What is to be done whose box is at a point of what shows.
    fn check_at(&mut self, p: Vec2) -> Option<usize> {
        let p = self.point(p);
        let i = self.layout.near(&self.doc, p);
        let Kind::Item {
            list: List::Todo(_),
            ..
        } = self.doc.get(i).kind
        else {
            return None;
        };
        let at = self.layout.marker(&self.doc, i)?;
        at.contains(p.x, p.y).then_some(i)
    }

    /// How far what was at the top of the last drawing is from there now:
    /// what the user sees it move by.
    fn moved(&mut self) -> Option<f32> {
        let now = self.layout.anchor(&self.doc, self.offset - PAD);
        let was = self.top.replace(now)?;
        let i = self.doc.index_of(was.block)?;
        Some(self.layout.top(&self.doc, i) + was.into - (self.offset - PAD))
    }

    /// Lays out what shows and is near with `anchor` where it is; says how
    /// much further down it then begins.
    fn settle(&mut self, anchor: Anchor) -> f32 {
        let from = self.layout.settle(&self.doc, anchor, self.size.y);
        from + PAD - self.offset
    }

    /// What an item of a list begins with, in the room there is for it.
    fn draw_marker(&mut self, cx: &mut Canvas, r: Rect, i: usize, number: Option<usize>) {
        let kind = self.doc.get(i).kind;
        let middle = Vec2::new(r.x + r.w - 14.0, r.y + r.h / 2.0);
        let about = |h: f32| Rect::new(middle.x - h, middle.y - h, 2.0 * h, 2.0 * h);
        match kind {
            Kind::Item {
                list: List::Todo(done),
                ..
            } => {
                let b = about(8.0);
                if !done {
                    return cx.stroke(b, 4.0, 1.5, FAINT);
                }
                cx.fill(b, 4.0, ACCENT);
                let at = |x: f32, y: f32| Vec2::new(b.x + x, b.y + y);
                cx.line(at(4.0, 8.5), at(7.0, 11.5), 1.8, Color::WHITE);
                cx.line(at(7.0, 11.5), at(12.0, 5.0), 1.8, Color::WHITE);
            }
            _ if number.is_some() => {
                let n = number.unwrap_or(1);
                let font = Font::new(16.0).line_height(26.0);
                let text = self.numbers.entry(n);
                let text = text.or_insert_with(|| TextBuffer::plain(&format!("{n}."), font));
                // It ends where they all do.
                let x = r.x + r.w - 6.0 - text.size().x;
                cx.text(text, (x, r.y), &[INK.into()], false);
                if self.numbers.len() > 1000 {
                    self.numbers.clear();
                }
            }
            kind => match depth_of(kind).unwrap_or(0) % 3 {
                0 => cx.fill(about(3.0), 3.0, INK),
                1 => cx.stroke(about(3.0), 3.0, 1.0, INK),
                _ => cx.fill(about(2.5), 0.0, INK),
            },
        }
    }

    fn height(&mut self) -> f32 {
        self.layout.total() + 2.0 * PAD
    }

    fn extend(&mut self, head: Pos, affinity: Affinity, more: bool) {
        let anchor = if more {
            self.doc.selection().anchor
        } else {
            head
        };
        self.doc.select(Selection { anchor, head });
        self.affinity = affinity;
    }
}

/// The editor, as each of its handlers has it.
#[derive(Clone)]
pub struct Editor {
    state: Rc<RefCell<State>>,
    /// It is to be drawn again.
    changed: Signal<u64>,
    offset: Signal<f32>,
    height: Signal<f32>,
    focused: Signal<bool>,
    blink: Signal<bool>,
    /// The box a link is written in is open, and what is written there; and
    /// where it is to be brought out.
    linking: Signal<bool>,
    /// What the pointer looks like.
    cursor: Signal<Cursor>,
    address: Signal<String>,
    at: Signal<Rect>,
    host: NodeRef<kind::Div>,
    scroll: NodeRef<kind::Scroll>,
}

impl Editor {
    pub fn new(doc: Doc) -> Self {
        let mut layout = Layout::new(&doc, COLUMN);
        let height = layout.total() + 2.0 * PAD;
        let state = State {
            doc,
            layout,
            affinity: Affinity::Downstream,
            goal: None,
            preedit: None,
            offset: 0.0,
            size: Vec2::new(COLUMN + 2.0 * MARGIN, 0.0),
            keeps: Keeps::Shifting,
            selecting: None,
            shifts: 0,
            numbers: HashMap::new(),
            blinked: Instant::now(),
            began: Instant::now(),
            top: None,
            #[cfg(test)]
            drawn: Vec::new(),
        };
        Editor {
            state: Rc::new(RefCell::new(state)),
            changed: signal(0),
            offset: signal(0.0),
            height: signal(height),
            focused: signal(false),
            blink: signal(true),
            linking: signal(false),
            cursor: signal(Cursor::Text),
            address: signal(String::new()),
            at: signal(Rect::default()),
            host: NodeRef::new(),
            scroll: NodeRef::new(),
        }
    }

    /// Does `f` to it, with nothing told of it until that is done.
    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        f(&mut self.state.borrow_mut())
    }

    fn redraw(&self) {
        self.changed.update(|n| *n += 1);
    }

    /// Goes on from `by` further down, where there is more above.
    fn shift(&self, by: f32) {
        let (height, keeps, to) = self.with(|s| {
            if by != 0.0 {
                s.shifts += 1;
                if s.keeps != Keeps::Nothing {
                    s.offset += by;
                }
            }
            (s.height(), s.keeps, s.offset)
        });
        self.height.set_if_changed(height);
        match keeps {
            Keeps::Shifting => self.scroll.shift_scroll(by),
            Keeps::Scrolling if by != 0.0 => self.scroll.scroll_to(to),
            _ => {}
        }
    }

    fn scrolled(&self, to: f32) {
        self.offset.set_if_changed(to);
        let by = self.with(|s| {
            s.offset = to;
            let anchor = s.layout.anchor(&s.doc, to - PAD);
            s.settle(anchor)
        });
        self.shift(by);
    }

    /// What shows is as big as `size`: a column of another width is laid out
    /// again, with what was at the top of what shows there still.
    fn sized(&self, size: Vec2) {
        let by = self.with(|s| {
            if s.size == size {
                return None;
            }
            let part = {
                let a = s.layout.anchor(&s.doc, s.offset - PAD);
                let i = s.doc.index_of(a.block).expect("it was just found");
                let high = s.layout.bottom(&s.doc, i) - s.layout.top(&s.doc, i);
                (a, a.into / high)
            };
            s.size = size;
            let (mut anchor, part) = part;
            if State::column(size) != s.layout.width() {
                s.layout.set_width(&s.doc, State::column(size));
                // As far into it as it was, of how high it is now.
                if anchor.into > 0.0 {
                    let i = s.doc.index_of(anchor.block).expect("as before");
                    s.layout.text(&s.doc, i);
                    let high = s.layout.bottom(&s.doc, i) - s.layout.top(&s.doc, i);
                    anchor.into = part * high;
                }
            }
            Some(s.settle(anchor))
        });
        if let Some(by) = by {
            self.shift(by);
        }
    }

    /// Changes the document, and keeps what shows where it is.
    fn edit(&self, f: impl FnOnce(&mut Doc)) {
        let by = self.with(|s| {
            let before = s.anchor();
            let place = s
                .doc
                .index_of(before.block)
                .map(|i| s.layout.top(&s.doc, i));
            f(&mut s.doc);
            let changes = s.doc.take_changes();
            s.layout.follow(&s.doc, &changes);
            s.affinity = Affinity::Downstream;
            s.goal = None;
            // Gone with the change, what is there now is where it was.
            let anchor = match s.doc.index_of(before.block) {
                Some(_) => before,
                None => {
                    let y = place.unwrap_or(0.0) + before.into;
                    s.layout.anchor(&s.doc, y)
                }
            };
            s.settle(anchor)
        });
        self.shift(by);
        self.redraw();
    }

    /// Scrolls as little as shows the cursor.
    fn reveal(&self) {
        let to = self.with(|s| {
            let was = s.offset;
            // Where it goes is laid out as it gets there, and is then
            // elsewhere.
            for _ in 0..4 {
                let c = s.caret();
                let (top, bottom) = (c.y + PAD - NEAR, c.y + c.h + PAD + NEAR);
                let most = (s.height() - s.size.y).max(0.0);
                let to = s.offset.max(bottom - s.size.y).min(top).clamp(0.0, most);
                if (to - s.offset).abs() < 0.5 {
                    break;
                }
                let block = s.doc.selection().head.block;
                let i = s.doc.index_of(block).expect("the cursor is in it");
                let into = to - PAD - s.layout.top(&s.doc, i);
                s.offset = to;
                s.offset += s.settle(Anchor { block, into });
            }
            (s.offset != was).then(|| (s.offset, s.height()))
        });
        if let Some((to, height)) = to {
            self.height.set_if_changed(height);
            self.scroll.scroll_to(to);
        }
        self.wake();
    }

    /// The cursor shows, and blinks from now.
    fn wake(&self) {
        self.with(|s| s.blinked = Instant::now());
        self.blink.set_if_changed(true);
        self.redraw();
    }

    fn go(&self, motion: Motion, more: bool) {
        self.with(|s| {
            let sel = s.doc.selection();
            // Out of what is selected, to its one end or the other.
            let (from, to) = s.doc.range();
            let out = match motion {
                Motion::Previous => Some(from),
                Motion::Next => Some(to),
                _ => None,
            };
            if let Some(out) = out.filter(|_| !more && !sel.is_empty()) {
                s.goal = None;
                return s.extend(out, Affinity::Downstream, false);
            }
            let goal = s.goal;
            let at = (sel.head, s.affinity);
            let (head, affinity, goal) = s.layout.go(&s.doc, at, goal, motion);
            s.goal = goal;
            s.extend(head, affinity, more);
        });
        self.host.reset_ime();
        self.reveal();
    }

    fn place(&self, head: Pos, more: bool) {
        self.with(|s| {
            s.goal = None;
            s.extend(head, Affinity::Downstream, more);
        });
        self.host.reset_ime();
        self.reveal();
    }

    fn type_in(&self, text: &str) {
        self.edit(|d| d.insert(text));
        self.reveal();
    }

    fn turn_list(&self, list: List) {
        self.edit(|d| d.turn_list(list));
        self.host.reset_ime();
        self.reveal();
    }

    fn toggle(&self, mark: Mark) {
        self.edit(|d| d.toggle(mark));
        self.wake();
    }

    /// Has where what is selected leads, or the link the cursor is in, asked
    /// for in a box under it.
    fn ask_link(&self) {
        let to = self.with(|s| s.doc.take_link());
        let nothing = self.with(|s| s.doc.selection().is_empty());
        self.host.reset_ime();
        self.redraw();
        if nothing {
            return;
        }
        let at = self.with(|s| {
            let (from, _) = s.doc.range();
            let left = (s.size.x - s.layout.width()) / 2.0;
            let r = s.layout.caret(&s.doc, from, Affinity::Downstream);
            let r = r.moved(Vec2::new(left, PAD - s.offset));
            // Out of view, it is at the edge it is past.
            let y = r.y.clamp(0.0, (s.size.y - r.h).max(0.0));
            Rect { y, ..r }
        });
        self.at.set_if_changed(at);
        self.address.set(to.as_deref().unwrap_or("").to_owned());
        self.linking.set(true);
    }

    /// What is selected leads to `to`, or nowhere if that is nothing.
    fn link(&self, to: &str) {
        let to = to.trim();
        let link: Option<Rc<str>> = (!to.is_empty()).then(|| to.into());
        self.edit(|d| d.mark(|m| m.link = link.clone()));
        self.linking.set(false);
        self.wake();
    }

    fn copy(&self) -> bool {
        let copied = self.with(|s| s.doc.copied());
        if copied.is_empty() {
            return false;
        }
        // Of code it is only that.
        let text = match &copied[..] {
            [(Kind::Code(_), says)] => says.text().to_owned(),
            _ => markdown::text(&copied),
        };
        let html = markdown::to_html(&copied);
        set_clipboard(
            Content::new()
                .value(Copied(copied))
                .bytes(Mime::HTML, html.into_bytes())
                .text(text),
        );
        true
    }

    fn paste(&self) {
        let Some(offer) = clipboard() else { return };
        // In code it is only what it says.
        let lines = self.with(|s| s.doc.in_code());
        let code = lines || self.with(|s| s.doc.typing().code);
        if let Some(copied) = offer.value::<Copied>().filter(|_| !code) {
            return self.put(copied.0.clone());
        }
        let ed = self.clone();
        spawn_local(async move {
            let Some(text) = offer.text().await else {
                return;
            };
            let text = text.replace("\r\n", "\n");
            let marks = ed.with(|s| s.doc.typing());
            if lines {
                return ed.put(vec![(Kind::Paragraph, text.as_str().into())]);
            }
            ed.put(match code {
                true => vec![(
                    Kind::Paragraph,
                    Rich::marked(&text.replace('\n', " "), marks),
                )],
                false => markdown::blocks(&text),
            });
        });
    }

    fn put(&self, blocks: Vec<(Kind, Rich)>) {
        self.edit(|d| d.paste(blocks));
        self.host.reset_ime();
        self.reveal();
    }

    fn key(&self, k: &Key) -> bool {
        // What is being composed is the input method's to go about in.
        let more = k.mods.shift;
        let word = k.mods.ctrl;
        let motion = match k.sym {
            Keysym::Left if word => Some(Motion::PreviousWord),
            Keysym::Right if word => Some(Motion::NextWord),
            Keysym::Left => Some(Motion::Previous),
            Keysym::Right => Some(Motion::Next),
            Keysym::Up => Some(Motion::Up),
            Keysym::Down => Some(Motion::Down),
            Keysym::Home if !word => Some(Motion::Home),
            Keysym::End if !word => Some(Motion::End),
            _ => None,
        };
        if let Some(done) = self.table_key(k) {
            if done {
                self.host.reset_ime();
                self.reveal();
            }
            return done;
        }
        if let Some(motion) = motion.filter(|_| !k.mods.alt && !k.mods.logo) {
            self.go(motion, more);
            return true;
        }
        if k.ctrl(k.sym) {
            match k.sym {
                Keysym::Home => self.place(self.with(|s| s.doc.start()), more),
                Keysym::End => self.place(self.with(|s| s.doc.end()), more),
                Keysym::a => {
                    self.with(|s| {
                        let (anchor, head) = (s.doc.start(), s.doc.end());
                        s.doc.select(Selection { anchor, head });
                    });
                    self.host.reset_ime();
                    self.redraw();
                }
                Keysym::c => {
                    self.copy();
                }
                Keysym::x => {
                    if self.copy() {
                        self.edit(|d| d.delete_on());
                        self.reveal();
                    }
                }
                Keysym::v => self.paste(),
                Keysym::b => self.toggle(Mark::Bold),
                Keysym::i => self.toggle(Mark::Italic),
                Keysym::e => self.toggle(Mark::Code),
                Keysym::X => self.toggle(Mark::Strike),
                Keysym::k => self.ask_link(),
                Keysym::ampersand => self.turn_list(List::Number),
                Keysym::asterisk => self.turn_list(List::Bullet),
                Keysym::parenleft => self.turn_list(List::Todo(false)),
                Keysym::Return => {
                    self.edit(|d| {
                        // Out of code, as there is nothing to do in it.
                        let _ = d.leave_code() || d.turn_all_done();
                    });
                    self.wake();
                }
                Keysym::z => self.undone(Doc::undo),
                Keysym::y | Keysym::Z => self.undone(Doc::redo),
                _ => return false,
            }
            return true;
        }
        match k.sym {
            Keysym::Return | Keysym::KP_Enter if k.mods.shift => self.edit(|d| d.break_line()),
            Keysym::Return | Keysym::KP_Enter => self.edit(|d| d.split()),
            Keysym::BackSpace => self.edit(|d| d.delete_back()),
            Keysym::Delete => self.edit(|d| d.delete_on()),
            Keysym::F1 => self.keeps(Keeps::Shifting),
            Keysym::F2 => self.keeps(Keeps::Scrolling),
            Keysym::F3 => self.keeps(Keeps::Nothing),
            _ if k.mods.alt || k.mods.logo || k.text.chars().any(char::is_control) => {
                return false;
            }
            _ if k.text.is_empty() => return false,
            _ => {
                self.type_in(&k.text);
                return true;
            }
        }
        self.host.reset_ime();
        self.reveal();
        true
    }

    /// What a key does to the table the cursor is in: whether it did, if it
    /// is one that does. Tab goes through its cells; with Alt and Shift an
    /// arrow adds a row or a column that way, Backspace takes the rows
    /// selected away, Delete the columns, and A sets what is in them
    /// otherwise.
    fn table_key(&self, k: &Key) -> Option<bool> {
        let f: fn(&mut Doc) -> bool = match k.sym {
            Keysym::Tab if !k.mods.ctrl && !k.mods.alt => |d| d.next_cell(false),
            Keysym::ISO_Left_Tab => |d| d.next_cell(true),
            _ if !k.mods.alt || !k.mods.shift || k.mods.ctrl => return None,
            Keysym::Up => |d| d.add_row(false),
            Keysym::Down => |d| d.add_row(true),
            Keysym::Left => |d| d.add_col(false),
            Keysym::Right => |d| d.add_col(true),
            Keysym::BackSpace => |d| d.remove_rows(),
            Keysym::Delete => |d| d.remove_cols(),
            Keysym::A | Keysym::a => |d| d.turn_align(),
            _ => return None,
        };
        if self.with(|s| s.doc.here().is_none()) {
            // Items of a list go deeper with it, and back, as do lines of code.
            let deeper = k.sym == Keysym::Tab && !k.mods.shift;
            let tab = matches!(k.sym, Keysym::Tab | Keysym::ISO_Left_Tab);
            let mut item = false;
            if tab {
                self.edit(|d| item = d.indent_code(deeper) || d.indent(deeper));
            }
            return Some(item);
        }
        self.edit(|d| {
            f(d);
        });
        Some(true)
    }

    fn undone(&self, f: fn(&mut Doc) -> bool) {
        self.edit(|d| {
            f(d);
        });
        self.host.reset_ime();
        self.reveal();
    }

    fn keeps(&self, how: Keeps) {
        self.with(|s| {
            s.keeps = how;
            // All of it to be found out again.
            s.layout = Layout::new(&s.doc, s.layout.width());
            s.shifts = 0;
        });
        let to = self.with(|s| s.offset);
        self.scrolled(to);
        self.redraw();
    }

    /// A block comes in far above what shows, as from someone else.
    pub fn arrive(&self) {
        self.edit(|d| {
            let i = d.index_of(d.selection().head.block).unwrap_or(0);
            let says = "Something came in above. ".repeat(12);
            d.arrive(i.min(1), says.as_str().into());
        });
    }

    fn pressed(&self, p: &PointerButton) -> bool {
        if p.button != Button::Left {
            return false;
        }
        // With Ctrl held, to where it leads.
        if p.mods.ctrl
            && let Some(to) = self.with(|s| {
                let pos = s.layout.hit(&s.doc, s.point(p.local)).0;
                s.doc.link_at(pos)
            })
        {
            follow(&to);
            return false;
        }
        if let Some(i) = self.with(|s| s.check_at(p.local)) {
            self.edit(|d| {
                d.turn_done(i);
            });
            return true;
        }
        self.with(|s| {
            let (pos, affinity) = s.layout.hit(&s.doc, s.point(p.local));
            let (from, to) = match p.count {
                1 => (pos, pos),
                2 => s.layout.word(&s.doc, pos, affinity),
                _ => {
                    let i = s.doc.index_of(pos.block).unwrap_or(0);
                    (Pos { at: 0, ..pos }, s.doc.end_of(i))
                }
            };
            s.goal = None;
            if p.mods.shift {
                s.extend(to, affinity, true);
                let from = s.doc.selection().anchor;
                s.selecting = Some(((from, from), p.local));
            } else {
                s.doc.select(Selection {
                    anchor: from,
                    head: to,
                });
                s.affinity = affinity;
                s.selecting = Some(((from, to), p.local));
            }
        });
        self.host.reset_ime();
        self.wake();
        true
    }

    /// Selects from where the mouse pressed to where it is.
    fn drag(&self) {
        self.with(|s| {
            let Some(((from, to), p)) = s.selecting else {
                return;
            };
            let (head, affinity) = s.layout.hit(&s.doc, s.point(p));
            let order = |p: Pos| (s.doc.index_of(p.block), p.at);
            // What a double press selected stays so, whichever way it goes.
            let anchor = if order(head) < order(from) { to } else { from };
            let within = order(head) >= order(from) && order(head) < order(to);
            let head = if within { to } else { head };
            s.doc.select(Selection { anchor, head });
            s.affinity = affinity;
        });
        self.redraw();
    }

    fn moved(&self, p: &Pointer) {
        let check = self.with(|s| s.selecting.is_none() && s.check_at(p.local).is_some());
        let cursor = if check { Cursor::Pointer } else { Cursor::Text };
        self.cursor.set_if_changed(cursor);
        let began = self.with(|s| {
            let (_, at) = s.selecting.as_mut()?;
            let out = |y: f32, high: f32| !(0.0..high).contains(&y);
            let was = out(at.y, s.size.y);
            *at = p.local;
            Some(!was && out(p.local.y, s.size.y))
        });
        let Some(began) = began else { return };
        self.drag();
        // Past an edge it scrolls for as long as it is held there.
        if began {
            let ed = self.clone();
            spawn_local(async move {
                loop {
                    next_frame().await;
                    let to = ed.with(|s| {
                        let (_, p) = s.selecting?;
                        let past = p.y.min(0.0) + (p.y - s.size.y).max(0.0);
                        let most = (s.height() - s.size.y).max(0.0);
                        (past != 0.0).then(|| (s.offset + past * 0.3).clamp(0.0, most))
                    });
                    let Some(to) = to else { break };
                    ed.scroll.scroll_to(to);
                    ed.drag();
                }
            });
        }
    }

    /// All that shows, but for the cursor.
    fn draw(&self, cx: &mut Canvas) {
        self.sized(cx.size());
        self.with(|s| {
            if let Some(by) = s.moved() {
                // Against the time, as frames come when they do.
                let at = cx.now().duration_since(s.began).as_secs_f32() * 1000.0;
                log::debug!("at {at:.2} ms moved by {by:.2}, {} shifts", s.shifts);
            }
            let offset = s.offset;
            let view = s.size;
            #[cfg(test)]
            {
                let a = s.layout.anchor(&s.doc, offset - PAD);
                let i = s.doc.index_of(a.block).unwrap();
                s.drawn.push((i, a.into));
            }
            let left = (view.x - s.layout.width()) / 2.0;
            cx.offset((left, PAD - offset), |cx| {
                let mut i = s.layout.at(offset - PAD);
                let mut numbers = s.doc.numbers(i);
                while i < s.doc.len() && s.layout.top(&s.doc, i) < offset - PAD + view.y {
                    let (text, at) = s.layout.text(&s.doc, i);
                    let looks = s.layout.looks(&s.doc, i);
                    if let Some(at) = s.doc.cell(i) {
                        let r = s.layout.bounds(&s.doc, i);
                        draw_cell(cx, r, at, s.doc.cell_selected(i));
                    }
                    let b = s.doc.get(i).clone();
                    let line = b.kind == Kind::Raw && markdown::across(b.text());
                    let r = s.layout.bounds(&s.doc, i);
                    match b.kind {
                        Kind::Raw if line => {
                            let y = r.y + r.h / 2.0;
                            cx.line((r.x, y), (r.x + r.w, y), 1.0, EDGE);
                        }
                        Kind::Raw | Kind::Code(_) => {
                            let r = Rect::new(r.x, r.y + 4.0, r.w, r.h - 8.0);
                            cx.fill(r, 6.0, CODE_BACK);
                        }
                        _ => {}
                    }
                    if let Kind::Code(lang) = b.kind {
                        let name = TextBuffer::plain(lang, Font::new(11.0));
                        let x = r.x + r.w - name.size().x - 8.0;
                        cx.text(&name, (x, r.y + 5.0), &[FAINT.into()], false);
                    }
                    let number = numbers.next(s.doc.get(i).kind);
                    if let Some(r) = s.layout.marker(&s.doc, i) {
                        s.draw_marker(cx, r, i, number);
                    }
                    let whole = s.doc.cell_selected(i);
                    cx.offset(at, |cx| {
                        draw_code(cx, &text, &looks);
                        if let Some((range, more)) = s.doc.selected_in(i).filter(|_| !whole) {
                            let range = s.layout.shown(&s.doc, i, range);
                            for r in text.selection_rects(range.clone()) {
                                cx.fill(r, 2.0, CHOSEN);
                            }
                            if more {
                                // The end of the line, which is chosen too.
                                let c = text.caret(range.end, Affinity::Upstream, 0.0);
                                cx.fill(Rect::new(c.x, c.top, 6.0, c.height), 2.0, CHOSEN);
                            }
                        }
                        let done = matches!(
                            s.doc.get(i).kind,
                            Kind::Item {
                                list: List::Todo(true),
                                ..
                            }
                        );
                        if !line {
                            cx.text(&text, (0.0, 0.0), &paints(&looks, done), false);
                        }
                        if let Some((all, chosen)) = s.layout.composed(&s.doc, i) {
                            for r in text.selection_rects(chosen) {
                                cx.fill(r, 2.0, CHOSEN);
                            }
                            for r in text.ink_rects(all) {
                                let y = r.baseline + 3.0;
                                let x = r.rect.x;
                                cx.line((x, y), (x + r.rect.w, y), 1.0, ACCENT);
                            }
                        }
                    });
                    i += 1;
                }
            });
            let (at, n) = (s.layout.at(offset - PAD), s.doc.len());
            let says = format!(
                "{:?} (F1–F3) · block {at} of {n} · {} shaped · {} put right",
                s.keeps, s.layout.shaped, s.shifts
            );
            let says = TextBuffer::plain(&says, Font::new(11.0));
            let size = says.size();
            let r = Rect::new(8.0, view.y - size.y - 12.0, size.x + 12.0, size.y + 4.0);
            cx.fill(r, 4.0, Color::rgba(1.0, 1.0, 1.0, 0.9));
            cx.text(&says, (r.x + 6.0, r.y + 2.0), &[FAINT.into()], false);
        });
    }

    /// Where a link is written, brought out where the cursor is on the canvas.
    fn link_box(&self) -> El<kind::Div> {
        let (ed, at, address) = (self.clone(), self.at, self.address);
        let content = move || {
            let ed = ed.clone();
            let write = input(address)
                .w(320.0)
                .placeholder("https://…")
                .autofocus()
                .on_change(move |to| address.set(to))
                .on_submit(move || ed.link(&address.get_untracked()));
            row()
                .padding(Edges::xy(12.0, 8.0))
                .background(Color::WHITE)
                .border(1.0, Color::hex(0xd0d5dd))
                .radius(8.0)
                .color(INK)
                .child(write)
        };
        div()
            .absolute()
            .left(move || at.get().x)
            .top(move || at.get().y)
            .size(1.0, move || at.get().h)
            .popup(Popup::menu(self.linking, content))
    }

    fn draw_caret(&self, cx: &mut Canvas) {
        self.with(|s| {
            let hidden = s.preedit.as_ref().is_some_and(|p| p.cursor.is_none());
            if hidden || (!s.doc.selection().is_empty() && s.preedit.is_none()) {
                return;
            }
            let i = s.doc.index_of(s.doc.selection().head.block).unwrap_or(0);
            let (first, last) = {
                let from = s.offset - PAD;
                (s.layout.at(from), s.layout.at(from + s.size.y))
            };
            // Not to lay out what is far off for nothing.
            if (first..=last).contains(&i) {
                let left = (s.size.x - s.layout.width()) / 2.0;
                let caret = s.caret();
                cx.offset((left, PAD - s.offset), |cx| cx.fill(caret, 1.0, ACCENT));
            }
        });
    }

    pub fn view(&self) -> El<kind::Div> {
        let ed = || self.clone();
        let (changed, offset, height) = (self.changed, self.offset, self.height);
        let (focused, blink) = (self.focused, self.blink);
        let fills = |el: El<kind::Canvas>| {
            let el = el.absolute().top(0.0).left(0.0);
            el.size(part(1.0), part(1.0))
        };
        let text = {
            let ed = ed();
            canvas(move |cx| {
                changed.get();
                offset.get();
                ed.draw(cx);
            })
        };
        let caret = {
            let ed = ed();
            canvas(move |cx| {
                changed.get();
                offset.get();
                height.get();
                if focused.get() && cx.window_focused() && blink.get() {
                    ed.draw_caret(cx);
                }
            })
        };
        let scrolls = {
            let ed = ed();
            scroll()
                .node_ref(self.scroll)
                .absolute()
                .top(0.0)
                .left(0.0)
                .size(part(1.0), part(1.0))
                .on_scroll(move |s| ed.scrolled(s.offset))
                .child(col().h(height).no_shrink())
        };
        {
            let ed = ed();
            spawn_local(async move {
                let mut tick = interval(BLINK);
                loop {
                    tick.tick().await;
                    let on = ed.with(|s| s.blinked.elapsed() < BLINK);
                    ed.blink.update(|b| *b = on || !*b);
                }
            });
        }
        let (keys, down, moved, up, gone, tap) = (ed(), ed(), ed(), ed(), ed(), ed());
        div()
            .node_ref(self.host)
            .size(part(1.0), part(1.0))
            .background(BACK)
            .cursor(self.cursor)
            .autofocus()
            .text_client(Writes(ed()))
            .on_focus(move |on| focused.set(on))
            .on_key(move |k| keys.key(k))
            .on_pointer_down(move |p| down.pressed(p))
            .on_pointer_move(move |p| moved.moved(p))
            .on_pointer_up(move |_| up.with(|s| s.selecting = None))
            .on_pointer_cancel(move || gone.with(|s| s.selecting = None))
            .on_click(move |c| {
                if c.device == Device::Touch {
                    if let Some(i) = tap.with(|s| s.check_at(c.local)) {
                        return tap.edit(|d| {
                            d.turn_done(i);
                        });
                    }
                    let pos = tap.with(|s| s.layout.hit(&s.doc, s.point(c.local)).0);
                    tap.place(pos, false);
                }
            })
            .child(fills(text))
            .child(fills(caret))
            .child(self.link_box())
            .child(scrolls)
    }
}

/// What is behind code.
fn draw_code(cx: &mut Canvas, text: &TextBuffer, looks: &Looks) {
    for code in &looks.code {
        for ink in text.ink_rects(code.clone()) {
            let r = ink.rect;
            let r = Rect::new(r.x - 2.0, r.y - 1.0, r.w + 4.0, r.h + 2.0);
            cx.fill(r, 4.0, CODE_BACK);
        }
    }
}

/// A cell in all the room it has, with the edges it has to itself.
fn draw_cell(cx: &mut Canvas, r: Rect, at: At, selected: bool) {
    if at.row == 0 {
        cx.fill(r, 0.0, HEAD);
    }
    if selected {
        cx.fill(r, 0.0, CHOSEN);
    }
    let (right, bottom) = (r.x + r.w, r.y + r.h);
    let mut edge = |from: (f32, f32), to: (f32, f32)| cx.line(from, to, 1.0, EDGE);
    // Each has the two it begins with, and the last the other two.
    edge((r.x, r.y), (right, r.y));
    edge((r.x, r.y), (r.x, bottom));
    if at.col + 1 == at.cols {
        edge((right, r.y), (right, bottom));
    }
    if at.row + 1 == at.rows {
        edge((r.x, bottom), (right, bottom));
    }
}

/// Opens what a link leads to, if that is on the web: it may have been
/// pasted from anywhere.
fn follow(to: &str) {
    let web = ["http://", "https://"].iter().any(|s| to.starts_with(s));
    if !web {
        return log::info!("{to:?} is not followed");
    }
    if let Err(e) = std::process::Command::new("xdg-open").arg(to).spawn() {
        log::warn!("cannot open {to}: {e}");
    }
}

/// What input methods write into: the block the cursor is in.
struct Writes(Editor);

impl TextClient for Writes {
    fn context(&self) -> Option<ImeContext> {
        self.0.with(|s| {
            let Selection { anchor, head } = s.doc.selection();
            let i = s.doc.index_of(head.block)?;
            let text = s.doc.get(i).text();
            let from = if anchor.block == head.block {
                anchor.at
            } else {
                head.at
            };
            let around = surrounding(text, head.at, from);
            let left = (s.size.x - s.layout.width()) / 2.0;
            let caret = s.caret().moved(Vec2::new(left, PAD - s.offset));
            let context = ImeContext::new(caret).scope(head.block).multiline(true);
            Some(context.surrounding(around))
        })
    }

    fn apply(&self, scope: u64, edit: &ImeEdit) {
        let here = self.0.with(|s| {
            s.preedit = None;
            s.layout.compose(None);
            s.doc.selection().head.block == scope
        });
        if here {
            let over = edit.preedit.is_some() && !self.0.with(|s| s.doc.selection().is_empty());
            if edit.delete != (0, 0) || edit.commit.is_some() || over {
                let text = edit.commit.as_deref().unwrap_or("");
                self.0.edit(|d| {
                    if edit.delete != (0, 0) {
                        around(d, edit.delete);
                    }
                    if text.is_empty() {
                        d.replace(d.range(), Vec::new(), false);
                    } else {
                        d.insert(text);
                    }
                });
            }
            self.0.with(|s| {
                let head = s.doc.selection().head;
                s.preedit = edit.preedit.clone();
                let marks = s.doc.typing();
                let fixed = s.doc.fixed();
                s.preedit = s.preedit.take().filter(|_| !fixed);
                let composed = s.preedit.clone().map(|p| (head, p, marks));
                s.layout.compose(composed);
            });
        }
        // What is composed takes room, as what is written does.
        self.0.edit(|_| ());
        if here {
            self.0.reveal();
        }
    }
}

/// Selects as many bytes before and after what is selected as well, of the
/// blocks those are in.
fn around(d: &mut Doc, (before, after): (usize, usize)) {
    let (from, to) = d.range();
    let text = |p: Pos| d.get(d.index_of(p.block).expect("selected")).text();
    let start = text(from).floor_char_boundary(from.at.saturating_sub(before));
    let end = text(to).ceil_char_boundary(to.at.saturating_add(after));
    d.select(Selection {
        anchor: Pos { at: start, ..from },
        head: Pos { at: end, ..to },
    });
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
