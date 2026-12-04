//! The document: blocks of text one under another, what of them is selected,
//! and every change that was made to them, to be undone. It knows nothing of
//! how any of it is shown.

#[path = "code.rs"]
mod code;
#[path = "list.rs"]
mod list;
#[path = "table.rs"]
mod table;

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use unicode_segmentation::UnicodeSegmentation;

use crate::markdown::{self, Becomes};
use crate::rich::{Mark, Marks, Rich};
use code::is_code;
pub use code::{Lang, fit, lang};
pub use list::{DEEPEST, List, Numbers, depth_of};
pub use table::{Align, At, TableId, table_of};

/// What a block is known by for as long as there is one, whatever comes
/// before it and whatever it says.
pub type BlockId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Paragraph,
    Heading(u8),
    /// What there is no block for, as it is written in Markdown: it is there
    /// to be seen, copied and taken away, but not to be written in.
    Raw,
    /// Lines of code, none of which is marked in any way.
    Code(Lang),
    /// An item of a list, under as many others.
    Item {
        list: List,
        depth: usize,
    },
    /// A cell of a table, so many of which are a row of it.
    Cell {
        table: TableId,
        cols: usize,
        align: Align,
    },
}

/// Whether a block is not gone on from, nor into: what is taken away of
/// several is all of it.
fn apart(kind: Kind) -> bool {
    kind == Kind::Raw || table_of(kind).is_some()
}

/// Whether there is to be something after a block, as there is no going on
/// from it otherwise.
fn ends(kind: Kind) -> bool {
    apart(kind) || is_code(kind)
}

/// One that changes is another, so that what was worked out of one holds for
/// as long as it is the same one.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub id: BlockId,
    pub kind: Kind,
    pub says: Rich,
}

impl Block {
    pub fn text(&self) -> &str {
        self.says.text()
    }
}

/// A place in a block's text, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pos {
    pub block: BlockId,
    pub at: usize,
}

/// What is selected: from where it was begun to where the cursor is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub anchor: Pos,
    pub head: Pos,
}

impl Selection {
    pub fn at(pos: Pos) -> Self {
        Selection {
            anchor: pos,
            head: pos,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }
}

/// `removed` blocks from the one at `at` are now `inserted` others. Every
/// change is one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Splice {
    pub at: usize,
    pub removed: usize,
    pub inserted: usize,
}

/// A change to undo, or to do again: what to put where, and what is then
/// selected.
struct Change {
    at: usize,
    /// How many blocks are there now.
    len: usize,
    blocks: Vec<Rc<Block>>,
    selection: Selection,
    /// Where the cursor was left by what was typed, which typing there goes
    /// on with.
    typed: Option<Pos>,
}

pub struct Doc {
    blocks: Vec<Rc<Block>>,
    /// Where each block is.
    index: HashMap<BlockId, usize>,
    /// The first cell of each table (of those there were as well).
    tables: HashMap<TableId, usize>,
    selection: Selection,
    undo: Vec<Change>,
    redo: Vec<Change>,
    next: BlockId,
    /// What changed since it was last asked.
    changes: Vec<Splice>,
    /// How what is typed next is marked, if not as what is there is.
    marks: Option<Marks>,
}

impl Doc {
    /// A document of these blocks, or of an empty one if there are none.
    pub fn new(blocks: impl IntoIterator<Item = (Kind, Rich)>) -> Self {
        let mut doc = Doc {
            blocks: Vec::new(),
            index: HashMap::new(),
            tables: HashMap::new(),
            selection: Selection::at(Pos { block: 0, at: 0 }),
            undo: Vec::new(),
            redo: Vec::new(),
            next: 0,
            changes: Vec::new(),
            marks: None,
        };
        let blocks = doc.renumbered(blocks.into_iter().collect());
        let mut blocks: Vec<_> = blocks
            .into_iter()
            .map(|(kind, says)| fit(doc.block(kind, says)))
            .collect();
        if blocks.last().is_none_or(|b| ends(b.kind)) {
            blocks.push(doc.block(Kind::Paragraph, Rich::default()));
        }
        doc.splice(0, 0, blocks);
        doc.changes.clear();
        doc.selection = Selection::at(doc.start());
        doc
    }

    fn block(&mut self, kind: Kind, says: Rich) -> Rc<Block> {
        self.next += 1;
        Rc::new(Block {
            id: self.next,
            kind,
            says,
        })
    }

    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    pub fn get(&self, i: usize) -> &Rc<Block> {
        &self.blocks[i]
    }

    pub fn index_of(&self, id: BlockId) -> Option<usize> {
        self.index.get(&id).copied()
    }

    pub fn selection(&self) -> Selection {
        self.selection
    }

    pub fn start(&self) -> Pos {
        let block = self.blocks[0].id;
        Pos { block, at: 0 }
    }

    pub fn end(&self) -> Pos {
        self.end_of(self.len() - 1)
    }

    pub fn end_of(&self, i: usize) -> Pos {
        let b = &self.blocks[i];
        Pos {
            block: b.id,
            at: b.says.len(),
        }
    }

    /// Which block a place is in, and where in it.
    fn place(&self, p: Pos) -> (usize, usize) {
        (self.index[&p.block], p.at)
    }

    /// Both ends of what is selected, the first first, all of a table that
    /// only one of them is in being selected; of cells selected, where the
    /// first begins and the last ends.
    pub fn range(&self) -> (Pos, Pos) {
        if let Some(cells) = self.cells() {
            let (first, last) = (cells.blocks().next(), cells.blocks().last());
            let first = first.expect("one at least");
            return (self.start_of(first), self.end_of(last.unwrap_or(first)));
        }
        let Selection { anchor, head } = self.selection;
        if self.place(anchor) <= self.place(head) {
            self.widened(anchor, head)
        } else {
            self.widened(head, anchor)
        }
    }

    /// What is selected of block `i`, and whether what is goes on after it.
    pub fn selected_in(&self, i: usize) -> Option<(Range<usize>, bool)> {
        if self.selection.is_empty() {
            return None;
        }
        if let Some(cells) = self.cells() {
            let at = self.cell(i).filter(|at| at.start == cells.at.start)?;
            let here = cells.rows.contains(&at.row) && cells.cols.contains(&at.col);
            return here.then(|| (0..self.blocks[i].says.len(), false));
        }
        let (from, to) = self.range();
        let ((a, start), (b, end)) = (self.place(from), self.place(to));
        (a..=b).contains(&i).then(|| {
            let start = if i == a { start } else { 0 };
            let end = if i == b {
                end
            } else {
                self.blocks[i].says.len()
            };
            (start..end, i < b)
        })
    }

    pub fn select(&mut self, selection: Selection) {
        if selection != self.selection {
            self.marks = None;
        }
        self.selection = selection;
    }

    /// What changed since it was last asked, one after another.
    pub fn take_changes(&mut self) -> Vec<Splice> {
        std::mem::take(&mut self.changes)
    }

    fn splice(&mut self, at: usize, len: usize, with: Vec<Rc<Block>>) -> Vec<Rc<Block>> {
        self.changes.push(Splice {
            at,
            removed: len,
            inserted: with.len(),
        });
        let moved = with.len() != len;
        let inserted = with.len();
        let gone: Vec<_> = self.blocks.splice(at..at + len, with).collect();
        for b in &gone {
            self.index.remove(&b.id);
        }
        let until = if moved { self.len() } else { at + inserted };
        for i in at..until {
            self.index.insert(self.blocks[i].id, i);
            if let Some(table) = table_of(self.blocks[i].kind) {
                let before = i.checked_sub(1).and_then(|b| table_of(self.blocks[b].kind));
                if before != Some(table) {
                    self.tables.insert(table, i);
                }
            }
        }
        gone
    }

    /// Puts `with` where the `len` blocks from `at` are and selects `to`, to
    /// be undone at once, with what was typed just before if it goes on.
    fn change(&mut self, at: usize, len: usize, with: Vec<Rc<Block>>, to: Selection, typed: bool) {
        let mut with: Vec<_> = with.into_iter().map(fit).collect();
        let last = with.last().map(|b| b.kind);
        if at + len == self.len() && last.is_some_and(ends) {
            with.push(self.block(Kind::Paragraph, Rich::default()));
        }
        let now = with.len();
        let before = self.selection;
        let gone = self.splice(at, len, with);
        self.selection = to;
        self.marks = None;
        self.redo.clear();
        let typed = typed.then_some(to.head);
        if let Some(last) = self.undo.last_mut()
            && typed.is_some()
            && before.is_empty()
            && last.typed == Some(before.head)
            && (last.at, last.len, len, now) == (at, 1, 1, 1)
        {
            last.typed = typed;
            return;
        }
        self.undo.push(Change {
            at,
            len: now,
            blocks: gone,
            selection: before,
            typed,
        });
    }

    /// Puts `with` where what is between two places is, the first of it going
    /// on from what is before that, and the cursor after it. A table is put
    /// between what is before and after, and one is taken away whole.
    pub fn replace(&mut self, (from, to): (Pos, Pos), with: Vec<(Kind, Rich)>, typed: bool) {
        if let Some(cells) = self.between(from, to) {
            return self.replace_cells(cells, &table::joined(&with));
        }
        let (from, to) = self.widened(from, to);
        if self.within_raw(from, to) {
            return;
        }
        let ((a, start), (b, end)) = (self.place(from), self.place(to));
        let (first, last) = (self.blocks[a].clone(), self.blocks[b].clone());
        // A cell is one block, whatever is put in it.
        let with = match a == b && self.cell(a).is_some() {
            true => vec![(Kind::Paragraph, table::joined(&with))],
            // And code is code, line by line.
            false if a == b && is_code(first.kind) => {
                let lines: Vec<_> = with.iter().map(|b| b.1.text()).collect();
                vec![(Kind::Paragraph, lines.join("\n").as_str().into())]
            }
            false => self.renumbered(with),
        };
        // What is gone on from, unless that is a table that goes.
        let within = a == b;
        let goes = |b: &Block| b.kind == Kind::Raw || !within && table_of(b.kind).is_some();
        let mut now = match (goes(&first), goes(&last)) {
            (false, _) => (first.id, first.kind, first.says.slice(0..start)),
            (true, false) if with.is_empty() => (last.id, last.kind, Rich::default()),
            _ => {
                self.next += 1;
                (self.next, Kind::Paragraph, Rich::default())
            }
        };
        // What comes into nothing is what it was.
        let bare = now.1 == Kind::Paragraph && now.2.is_empty() && start == 0;
        let empty = first.says.is_empty() || goes(&first);
        let mut blocks = Vec::new();
        for (k, (kind, says)) in with.into_iter().enumerate() {
            let lines = is_code(kind) && says.text().contains('\n');
            let bare_here = bare && empty;
            if k == 0 && !apart(kind) && !(lines && !bare_here) {
                now.1 = if bare && empty && !says.is_empty() {
                    kind
                } else {
                    now.1
                };
                now.2.append(&says);
                continue;
            }
            let was = std::mem::replace(&mut now, (0, kind, says));
            // Nothing is left before a table where there was nothing.
            if !(k == 0 && bare) {
                blocks.push(was);
            }
            self.next += 1;
            now.0 = self.next;
        }
        // After a table that was put there, what was after it is a block.
        let own = now.0 == first.id || now.0 == last.id;
        if ends(now.1) && !own {
            blocks.push(now);
            self.next += 1;
            now = (self.next, Kind::Paragraph, Rich::default());
        }
        let cursor = Pos {
            block: now.0,
            at: now.2.len(),
        };
        if !goes(&last) {
            now.2.append(&last.says.slice(end..last.says.len()));
        }
        blocks.push(now);
        let blocks = blocks.into_iter();
        let blocks = blocks.map(|(id, kind, says)| Rc::new(Block { id, kind, says }));
        let blocks = blocks.collect();
        self.change(a, b - a + 1, blocks, Selection::at(cursor), typed);
    }

    fn remove(&mut self, range: (Pos, Pos), typed: bool) {
        self.replace(range, Vec::new(), typed);
    }

    /// How what is typed now is marked.
    pub fn typing(&self) -> Marks {
        let (from, to) = self.range();
        let (i, at) = self.place(from);
        if is_code(self.blocks[i].kind) {
            return Marks::default();
        }
        let says = &self.blocks[i].says;
        // In place of what is selected, as that was.
        let over = (from != to).then(|| says.at(at).cloned()).flatten();
        self.marks
            .clone()
            .or(over)
            .map(|m| Marks { wrap: false, ..m })
            .unwrap_or_else(|| says.typing(at))
    }

    /// Whether the cursor is where nothing is written.
    pub fn fixed(&self) -> bool {
        let (i, _) = self.place(self.selection.head);
        self.blocks[i].kind == Kind::Raw
    }

    /// Whether both places are in a block that is only taken away whole, and
    /// not all of it is between them.
    fn within_raw(&self, from: Pos, to: Pos) -> bool {
        let ((a, start), (b, end)) = (self.place(from), self.place(to));
        let block = &self.blocks[a];
        a == b && block.kind == Kind::Raw && (start, end) != (0, block.says.len())
    }

    /// Selects all of a block.
    fn take(&mut self, i: usize) {
        let (anchor, head) = (self.start_of(i), self.end_of(i));
        self.select(Selection { anchor, head });
    }

    /// Goes from a block that is not written in to a new one after it, or
    /// before it from its beginning.
    fn out_of(&mut self, i: usize, at: usize) {
        let new = self.block(Kind::Paragraph, Rich::default());
        let block = new.id;
        let b = self.blocks[i].clone();
        let with = if at == 0 { vec![new, b] } else { vec![b, new] };
        self.change(i, 1, with, Selection::at(Pos { block, at: 0 }), false);
    }

    /// Puts `text` where what is selected is, as it was typed. It may then
    /// be what it looks like, as "**so**" is bold; that is undone first.
    pub fn insert(&mut self, text: &str) {
        let marks = self.typing();
        let says = Rich::marked(text, marks.clone());
        let word = !text.contains(' ');
        let told = self.marks.clone();
        match self.cells() {
            Some(cells) => self.replace_cells(cells, &says),
            None => self.replace(self.range(), vec![(Kind::Paragraph, says)], word),
        }
        if self.fixed() || self.in_code() {
            return;
        }
        // As it was told to be marked it goes on, until the cursor does not.
        self.marks = told;
        // (Typed into nothing it is a paragraph, which that was.)
        if !marks.code {
            self.take_for();
        }
    }

    fn take_for(&mut self) {
        let head = self.selection.head;
        let (i, at) = self.place(head);
        let b = self.blocks[i].clone();
        let before = &b.text()[..at];
        if let Some((level, "")) = markdown::heading(before)
            && b.kind == Kind::Paragraph
        {
            let says = b.says.slice(at..b.says.len());
            self.set(i, Kind::Heading(level), says, 0);
            return;
        }
        // As does what an item of a list begins with.
        let todo = match before {
            "[] " | "[ ] " => Some(false),
            "[x] " | "[X] " => Some(true),
            _ => None,
        };
        let todo = todo.map(|done| Kind::Item {
            list: List::Todo(done),
            depth: depth_of(b.kind).unwrap_or(0),
        });
        let todo = todo.filter(|_| b.kind == Kind::Paragraph || depth_of(b.kind).is_some());
        if let Some(kind) = todo.or_else(|| self.marker(i, before)) {
            let says = b.says.slice(at..b.says.len());
            self.set(i, kind, says, 0);
            return;
        }
        let Some(rule) = markdown::rule(before) else {
            return;
        };
        if !b.says.all(rule.whole.clone(), |m| !m.code) {
            return;
        }
        let says = b.says.slice(rule.says);
        let says = says.with(0..says.len(), |m| match &rule.becomes {
            Becomes::Marked(marks) => marks.iter().for_each(|&mark| m.set(mark, true)),
            Becomes::Link(to) => m.link = Some(to.as_str().into()),
        });
        let len = says.len();
        // What is typed on is not what that became.
        let on = b.says.typing(at);
        let from = rule.whole.start;
        let says = b.says.replaced(rule.whole, &says);
        self.set(i, b.kind, says, from + len);
        self.marks = Some(on);
    }

    /// Ends the block at the cursor: what is after that is another.
    /// In a table it goes to the cell below, and a line that looks like the
    /// first of one becomes it.
    pub fn split(&mut self) {
        if self.chosen().is_some()
            && let Some(at) = self.here()
        {
            return self.cell_below(at);
        }
        let head = self.selection.head;
        let (i, at) = self.place(head);
        if self.split_code() {
            return;
        }
        let b = &self.blocks[i];
        if b.kind == Kind::Raw {
            return self.out_of(i, at);
        }
        let typed = b.kind == Kind::Paragraph && at == b.says.len();
        if self.selection.is_empty() && typed && self.begins(i) {
            return;
        }
        let b = &self.blocks[i];
        if self.selection.is_empty()
            && b.kind == Kind::Paragraph
            && at == b.says.len()
            && !b.text().contains('\n')
            && let Some(cells) = markdown::cells(b.text())
        {
            let cells = cells.into_iter().map(|r| b.says.slice(r)).collect();
            return self.make_table(i, cells);
        }
        // Out of an item there is nothing in, rather than to another.
        if self.selection.is_empty() && b.says.is_empty() && depth_of(b.kind).is_some() {
            return self.less(i);
        }
        let marks = self.typing();
        let range = self.range();
        let (i, _) = self.place(range.0);
        // After an item is another, with nothing of it done.
        let next = match self.blocks[i].kind {
            Kind::Item { list, depth } => Kind::Item {
                list: match list {
                    List::Todo(_) => List::Todo(false),
                    list => list,
                },
                depth,
            },
            _ => Kind::Paragraph,
        };
        // At its beginning it is what comes before it that is new.
        let b = self.blocks[i].clone();
        if self.selection.is_empty() && at == 0 && !b.says.is_empty() {
            let new = self.block(next, Rich::default());
            let to = Selection::at(self.start_of(i));
            return self.change(i, 1, vec![new, b], to, false);
        }
        let nothing = || (next, Rich::default());
        let kind = match self.blocks[i].kind {
            Kind::Cell { .. } | Kind::Raw => Kind::Paragraph,
            kind => kind,
        };
        self.replace(range, vec![(kind, Rich::default()), nothing()], false);
        let on = Marks {
            code: false,
            link: None,
            ..marks
        };
        self.marks = (on != Marks::default()).then_some(on);
    }

    /// Makes an item one less deep, or a paragraph if it is not deep.
    fn less(&mut self, i: usize) {
        if depth_of(self.blocks[i].kind) == Some(0) {
            self.set(i, Kind::Paragraph, self.blocks[i].says.clone(), 0);
        } else {
            self.indent(false);
        }
    }

    fn set(&mut self, i: usize, kind: Kind, says: Rich, at: usize) {
        let id = self.blocks[i].id;
        let block = Rc::new(Block { id, kind, says });
        let to = Selection::at(Pos { block: id, at });
        self.change(i, 1, vec![block], to, false);
    }

    /// Whether all that is selected is marked so, or what is typed now is.
    pub fn marked(&self, mark: Mark) -> bool {
        if self.selection.is_empty() {
            return self.typing().has(mark);
        }
        let (a, b) = self.selected();
        (a..=b).all(|i| {
            let range = self.selected_in(i).map_or(0..0, |s| s.0);
            // What is never marked is no reason to go on.
            let kind = self.blocks[i].kind;
            let never = kind == Kind::Raw || is_code(kind);
            never || self.blocks[i].says.all(range, |m| m.has(mark))
        })
    }

    /// The first and the last block something is selected of.
    fn selected(&self) -> (usize, usize) {
        let (from, to) = self.range();
        (self.place(from).0, self.place(to).0)
    }

    /// Marks what is selected so, or no more if all of it is; with nothing
    /// selected, what is typed next.
    pub fn toggle(&mut self, mark: Mark) {
        let on = !self.marked(mark);
        if self.selection.is_empty() {
            let mut marks = self.typing();
            marks.set(mark, on);
            self.marks = Some(marks);
        } else {
            self.mark(|m| m.set(mark, on));
        }
    }

    /// Marks what is selected as `f` does.
    pub fn mark(&mut self, f: impl Fn(&mut Marks)) {
        let (a, b) = self.selected();
        let blocks: Vec<_> = (a..=b)
            .map(|i| {
                let b = &self.blocks[i];
                let Some((range, _)) = self
                    .selected_in(i)
                    .filter(|_| b.kind != Kind::Raw && !is_code(b.kind))
                else {
                    return b.clone();
                };
                let says = b.says.with(range, &f);
                Rc::new(Block {
                    id: b.id,
                    kind: b.kind,
                    says,
                })
            })
            .collect();
        let same = blocks.iter().zip(&self.blocks[a..=b]).all(|(x, y)| x == y);
        if !same {
            self.change(a, b - a + 1, blocks, self.selection, false);
        }
    }

    /// Selects all of the link the cursor is in, if it is and nothing is
    /// selected; says where what is selected leads.
    pub fn take_link(&mut self) -> Option<Rc<str>> {
        let head = self.selection.head;
        let (i, at) = self.place(head);
        if self.selection.is_empty()
            && let Some((range, to)) = self.blocks[i].says.link(at)
        {
            let pos = |at| Pos { at, ..head };
            self.select(Selection {
                anchor: pos(range.start),
                head: pos(range.end),
            });
            return Some(to);
        }
        let (from, _) = self.range();
        let (i, at) = self.place(from);
        self.blocks[i].says.at(at)?.link.clone()
    }

    /// Where the text at a place leads.
    pub fn link_at(&self, pos: Pos) -> Option<Rc<str>> {
        let (i, at) = self.place(pos);
        Some(self.blocks[i].says.link(at)?.1)
    }

    /// Takes away what is selected, or the character before the cursor (a
    /// heading becomes a paragraph, and a paragraph goes on from the one
    /// before it).
    pub fn delete_back(&mut self) {
        if !self.selection.is_empty() {
            return match self.cells() {
                Some(cells) => self.replace_cells(cells, &Rich::default()),
                None => self.remove(self.range(), false),
            };
        }
        let head = self.selection.head;
        let (i, at) = self.place(head);
        let b = self.blocks[i].clone();
        if b.kind == Kind::Raw {
            // All of it first, so that it is seen what goes.
            return self.take(i);
        }
        if let Some((before, _)) = b.text()[..at].grapheme_indices(true).next_back() {
            let from = Pos { at: before, ..head };
            self.remove((from, head), true);
        } else if let Some(at) = self.cell(i) {
            // A cell is not gone on from another.
            self.remove_empty(at);
        } else if depth_of(b.kind).is_some() {
            self.less(i);
        } else if b.kind != Kind::Paragraph {
            self.set(i, Kind::Paragraph, b.says.clone(), 0);
        } else if i > 0 && (self.cell(i - 1).is_some() || is_code(self.blocks[i - 1].kind)) {
            // Nor is what is after a table from its last, where the cursor
            // goes; nothing that is there is nothing to keep.
            let to = self.end_of(i - 1);
            if b.says.is_empty() && i + 1 < self.len() {
                self.change(i, 1, Vec::new(), Selection::at(to), false);
            } else {
                self.select(Selection::at(to));
            }
        } else if i > 0 && self.blocks[i - 1].kind == Kind::Raw {
            if b.says.is_empty() && i + 1 < self.len() {
                let to = Selection::at(self.end_of(i - 1));
                self.change(i, 1, Vec::new(), to, false);
            } else {
                self.take(i - 1);
            }
        } else if i > 0 {
            self.remove((self.end_of(i - 1), head), false);
        }
    }

    /// Takes away what is selected, or the character after the cursor.
    pub fn delete_on(&mut self) {
        if !self.selection.is_empty() {
            return match self.cells() {
                Some(cells) => self.replace_cells(cells, &Rich::default()),
                None => self.remove(self.range(), false),
            };
        }
        let head = self.selection.head;
        let (i, at) = self.place(head);
        let text = self.blocks[i].text();
        if self.blocks[i].kind == Kind::Raw {
            return self.take(i);
        }
        if let Some(c) = text[at..].graphemes(true).next() {
            let to = Pos {
                at: at + c.len(),
                ..head
            };
            self.remove((head, to), false);
        } else if self.cell(i).is_some() || is_code(self.blocks[i].kind) {
        } else if i + 1 < self.len() && self.blocks[i + 1].kind == Kind::Raw && !text.is_empty() {
            self.take(i + 1);
        } else if i + 1 < self.len() && ends(self.blocks[i + 1].kind) {
            if text.is_empty() {
                let to = Selection::at(self.start_of(i + 1));
                self.change(i, 1, Vec::new(), to, false);
            }
        } else if i + 1 < self.len() {
            let block = self.blocks[i + 1].id;
            self.remove((head, Pos { block, at: 0 }), false);
        }
    }

    /// Puts `text` before block `i`, which nobody typed and nobody undoes:
    /// what is selected stays so.
    pub fn arrive(&mut self, i: usize, says: Rich) {
        // Not amid a table.
        let i = self.cell(i).map_or(i, |at| at.start);
        let block = self.block(Kind::Paragraph, says);
        self.splice(i, 0, vec![block]);
        // Amid the blocks of a change there is no telling what undoing it
        // would come to.
        let amid = |c: &Change| c.at < i && i < c.at + c.len;
        if self.undo.iter().chain(&self.redo).any(amid) {
            self.undo.clear();
            self.redo.clear();
        }
        for c in self.undo.iter_mut().chain(&mut self.redo) {
            if c.at >= i {
                c.at += 1;
            }
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some(c) = self.undo.pop() else {
            return false;
        };
        let back = self.turn(c);
        self.redo.push(back);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(c) = self.redo.pop() else {
            return false;
        };
        let back = self.turn(c);
        self.undo.push(back);
        true
    }

    /// Makes a change, and says what it is to make it unmade.
    fn turn(&mut self, c: Change) -> Change {
        let len = c.blocks.len();
        self.marks = None;
        let selection = std::mem::replace(&mut self.selection, c.selection);
        let blocks = self.splice(c.at, c.len, c.blocks);
        Change {
            at: c.at,
            len,
            blocks,
            selection,
            typed: None,
        }
    }

    /// What is selected: of a block that is not begun with only what it
    /// says.
    pub fn copied(&self) -> Vec<(Kind, Rich)> {
        if self.selection.is_empty() {
            return Vec::new();
        }
        let (a, b_) = self.selected();
        let cells = self.cells();
        // Of what is not written in, the lines that are.
        if a == b_ && self.blocks[a].kind == Kind::Raw {
            let (range, _) = self.selected_in(a).expect("it is");
            let b = &self.blocks[a];
            if range.len() < b.says.len() {
                let lines = b.text()[range].split('\n');
                return lines.map(|l| (Kind::Paragraph, l.into())).collect();
            }
        }
        let blocks = (a..=b_).filter_map(|i| {
            let (range, _) = self.selected_in(i)?;
            let b = &self.blocks[i];
            let kind = match (b.kind, &cells) {
                // So many a row as are selected; and of one, what it says.
                (Kind::Cell { table, align, .. }, Some(cells)) => Kind::Cell {
                    table,
                    align,
                    cols: cells.cols.len(),
                },
                (Kind::Cell { .. }, None) if a == b_ => Kind::Paragraph,
                (kind @ Kind::Code(_), _) => kind,
                (kind, _) if range.start == 0 => kind,
                _ => Kind::Paragraph,
            };
            Some((kind, b.says.slice(range)))
        });
        blocks.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(lines: &[&str]) -> Doc {
        Doc::new(markdown::lines(&lines.join("\n")))
    }

    fn says(d: &Doc) -> Vec<(Kind, Rich)> {
        let blocks = d.blocks.iter();
        blocks.map(|b| (b.kind, b.says.clone())).collect()
    }

    /// Each block as Markdown has it.
    fn written(d: &Doc) -> Vec<String> {
        let blocks = says(d).into_iter();
        blocks.map(|(k, r)| markdown::to_markdown(k, &r)).collect()
    }

    fn typed(d: &mut Doc, text: &str) {
        text.graphemes(true).for_each(|c| d.insert(c));
    }

    fn texts(d: &Doc) -> Vec<&str> {
        d.blocks.iter().map(|b| b.text()).collect()
    }

    fn at(d: &Doc, i: usize, at: usize) -> Pos {
        let block = d.get(i).id;
        Pos { block, at }
    }

    fn select(d: &mut Doc, a: (usize, usize), b: (usize, usize)) {
        let (anchor, head) = (at(d, a.0, a.1), at(d, b.0, b.1));
        d.select(Selection { anchor, head });
    }

    #[test]
    fn what_is_selected_of_several_blocks_is_replaced() {
        let mut d = doc(&["one", "two", "# three", "four"]);
        select(&mut d, (2, 2), (0, 1));
        let copied = d.copied().into_iter();
        let copied: Vec<_> = copied.map(|(k, r)| markdown::to_markdown(k, &r)).collect();
        assert_eq!(copied, ["ne", "two", "# th"]);
        select(&mut d, (2, 2), (3, 1));
        let kinds: Vec<_> = d.copied().into_iter().map(|b| b.0).collect();
        assert_eq!(
            kinds,
            [Kind::Paragraph; 2],
            "not of a heading, only what it says"
        );
        select(&mut d, (2, 2), (0, 1));
        d.insert("X");
        assert_eq!(texts(&d), ["oXree", "four"]);
        assert_eq!(d.selection(), Selection::at(at(&d, 0, 2)));
        assert!(d.undo());
        assert_eq!(texts(&d), ["one", "two", "three", "four"]);
        assert_eq!(d.selection().head, at(&d, 0, 1));
        assert!(d.redo());
        assert_eq!(texts(&d), ["oXree", "four"]);
    }

    #[test]
    fn blocks_are_split_and_go_on_from_one_another() {
        let mut d = doc(&["# one", "two"]);
        select(&mut d, (0, 1), (0, 1));
        d.split();
        use Kind::*;
        let says_now = says(&d);
        let want = [(Heading(1), "o"), (Paragraph, "ne"), (Paragraph, "two")];
        assert_eq!(says_now, want.map(|(k, t)| (k, Rich::from(t))));
        d.delete_back();
        assert_eq!(texts(&d), ["one", "two"]);
        select(&mut d, (0, 3), (0, 3));
        d.delete_on();
        assert_eq!(texts(&d), ["onetwo"]);
        select(&mut d, (0, 0), (0, 0));
        d.delete_back();
        assert_eq!(d.get(0).kind, Paragraph, "a heading is first one no more");
        d.delete_back();
        assert_eq!(texts(&d), ["onetwo"]);
    }

    #[test]
    fn a_word_that_is_typed_is_undone_at_once() {
        let mut d = doc(&[""]);
        for c in ["a", "b", " ", "c", "d"] {
            d.insert(c);
        }
        assert_eq!(texts(&d), ["ab cd"]);
        d.undo();
        assert_eq!(texts(&d), ["ab "]);
        d.undo();
        assert_eq!(texts(&d), ["ab"]);
        d.undo();
        assert_eq!(texts(&d), [""]);
        assert!(!d.undo());
    }

    #[test]
    fn a_hash_and_a_space_make_a_heading() {
        let mut d = doc(&["title"]);
        for c in ["#", "#", " "] {
            d.insert(c);
        }
        assert_eq!(says(&d), [(Kind::Heading(2), "title".into())]);
        d.undo();
        assert_eq!(texts(&d), ["## title"]);
    }

    #[test]
    fn a_character_is_taken_away_whole() {
        let mut d = doc(&["e\u{301}👩‍👩‍👧中"]);
        d.select(Selection::at(d.end()));
        for left in ["e\u{301}👩‍👩‍👧", "e\u{301}", ""] {
            d.delete_back();
            assert_eq!(texts(&d), [left]);
        }
    }

    #[test]
    fn what_arrives_leaves_what_is_undone_and_selected_where_it_is() {
        let mut d = doc(&["a", "b", "c"]);
        select(&mut d, (2, 1), (2, 1));
        d.insert("x");
        d.arrive(1, "new".into());
        assert_eq!(d.selection().head, at(&d, 3, 2));
        d.undo();
        assert_eq!(texts(&d), ["a", "new", "b", "c"]);
        d.redo();
        assert_eq!(texts(&d), ["a", "new", "b", "cx"]);
    }

    #[test]
    fn what_is_selected_is_marked_across_blocks_and_no_more() {
        let mut d = doc(&["one", "two", "three"]);
        select(&mut d, (0, 1), (2, 2));
        d.toggle(Mark::Bold);
        assert_eq!(written(&d), ["o**ne**", "**two**", "**th**ree"]);
        assert!(d.marked(Mark::Bold));
        d.toggle(Mark::Bold);
        assert_eq!(written(&d), ["one", "two", "three"]);
        // Only some of it is: then all of it.
        select(&mut d, (1, 0), (1, 2));
        d.toggle(Mark::Italic);
        select(&mut d, (1, 0), (1, 3));
        assert!(!d.marked(Mark::Italic));
        d.toggle(Mark::Italic);
        assert_eq!(written(&d)[1], "*two*");
        assert_eq!(d.selection().head, at(&d, 1, 3), "it stays selected");
        d.undo();
        assert_eq!(written(&d)[1], "*tw*o");
    }

    #[test]
    fn what_is_typed_next_is_marked() {
        let mut d = doc(&["a"]);
        d.select(Selection::at(d.end()));
        d.toggle(Mark::Bold);
        typed(&mut d, "bc");
        d.toggle(Mark::Bold);
        typed(&mut d, "d");
        assert_eq!(written(&d), ["a**bc**d"]);
        // Not if the cursor goes elsewhere first.
        d.toggle(Mark::Bold);
        select(&mut d, (0, 0), (0, 0));
        d.select(Selection::at(d.end()));
        typed(&mut d, "e");
        assert_eq!(written(&d), ["a**bc**de"]);
        // As code and links are not gone on with, they are while it is told.
        let mut d = doc(&["a&#32;"]);
        d.select(Selection::at(d.end()));
        d.toggle(Mark::Code);
        typed(&mut d, "co de");
        d.toggle(Mark::Code);
        typed(&mut d, " x");
        assert_eq!(written(&d), ["a `co de` x"]);
        // Not into the next block, if that is told amid it.
        let mut d = doc(&["`code`"]);
        select(&mut d, (0, 2), (0, 2));
        d.split();
        typed(&mut d, "x");
        assert_eq!(written(&d), ["`co`", "x`de`"]);
        // Into the next block, and in place of what is marked.
        let mut d = doc(&["**bold**"]);
        d.select(Selection::at(d.end()));
        d.split();
        typed(&mut d, "x");
        assert_eq!(written(&d), ["**bold**", "**x**"]);
        let mut d = doc(&["a **bold** c"]);
        select(&mut d, (0, 2), (0, 6));
        typed(&mut d, "x");
        assert_eq!(written(&d), ["a **x** c"]);
        let mut d = doc(&["# **t**"]);
        d.select(Selection::at(d.end()));
        d.split();
        assert_eq!(d.get(0).kind, Kind::Heading(1));
        assert_eq!(d.get(1).kind, Kind::Paragraph);
    }

    #[test]
    fn what_looks_like_it_becomes_it_as_it_is_typed() {
        for (text, want) in [
            ("a **b** c", "a **b** c"),
            ("*i* and `c` x", "*i* and `c` x"),
            ("~~s~~.", "~~s~~."),
            ("[to](http://x) on", "[to](http://x) on"),
            ("**b *i* b** x", "**b *i* b** x"),
            ("***both*** x", "***both*** x"),
        ] {
            let mut d = doc(&[""]);
            typed(&mut d, text);
            assert_eq!(written(&d), [want], "{text}");
            assert!(d.get(0).says.runs().count() > 1, "{text}");
        }
        // Nothing does in code.
        let mut d = doc(&["`ab`"]);
        select(&mut d, (0, 1), (0, 1));
        typed(&mut d, "*x*");
        assert_eq!(d.get(0).text(), "a*x*b");
        let mut d = doc(&["`#b`"]);
        select(&mut d, (0, 1), (0, 1));
        typed(&mut d, " ");
        assert_eq!((d.get(0).kind, d.get(0).text()), (Kind::Paragraph, "# b"));
        // Undone, it is what was typed.
        let mut d = doc(&[""]);
        typed(&mut d, "**b**");
        assert_eq!(d.get(0).text(), "b");
        d.undo();
        assert_eq!(d.get(0).text(), "**b**");
        typed(&mut d, "x");
        assert_eq!(d.get(0).text(), "**b**x");
    }

    #[test]
    fn a_link_is_taken_whole_to_be_changed() {
        let mut d = doc(&["go [to **it**](u) now"]);
        select(&mut d, (0, 5), (0, 5));
        assert_eq!(d.take_link().as_deref(), Some("u"));
        assert_eq!(d.copied()[0].1.text(), "to it");
        d.mark(|m| m.link = None);
        assert_eq!(written(&d), ["go to **it** now"]);
        select(&mut d, (0, 0), (0, 2));
        assert_eq!(d.take_link(), None);
        d.mark(|m| m.link = Some("v".into()));
        assert_eq!(written(&d), ["[go](v) to **it** now"]);
        assert_eq!(d.link_at(at(&d, 0, 1)).as_deref(), Some("v"));
        assert_eq!(d.link_at(at(&d, 0, 6)), None);
    }

    #[test]
    fn what_is_copied_is_put_back_as_it_was() {
        let mut d = doc(&["# head **b**", "x `c` y", "", "last"]);
        let before = says(&d);
        d.select(Selection {
            anchor: d.start(),
            head: d.end(),
        });
        let copied = d.copied();
        d.delete_back();
        assert_eq!(texts(&d), [""]);
        d.set(0, Kind::Paragraph, Rich::default(), 0);
        d.replace(d.range(), copied, false);
        assert_eq!(says(&d), before);
    }

    fn table(d: &Doc) -> String {
        // With no empty lines about it.
        markdown::text(&says(d)).replace("\n\n", "\n")
    }

    const TABLE: [&str; 5] = ["before", "| a | b |", "| --- | --: |", "| c | d |", "after"];

    #[test]
    fn a_cell_is_written_in_as_any_block() {
        let mut d = doc(&TABLE);
        d.check();
        assert_eq!(texts(&d), ["before", "a", "b", "c", "d", "after"]);
        select(&mut d, (2, 1), (2, 1));
        typed(&mut d, " **x**");
        d.check();
        assert_eq!(table(&d).lines().nth(1), Some("| a | b **x** |"));
        while d.undo() {}
        assert_eq!(texts(&d)[2], "b");
        // Not a heading, and it goes on from none.
        select(&mut d, (3, 0), (3, 0));
        typed(&mut d, "# ");
        assert_eq!(texts(&d)[3], "# c");
        select(&mut d, (3, 0), (3, 0));
        d.delete_back();
        select(&mut d, (3, 3), (3, 3));
        d.delete_on();
        assert_eq!(texts(&d), ["before", "a", "b", "# c", "d", "after"]);
    }

    #[test]
    fn what_is_about_a_table_does_not_go_on_into_it() {
        let mut d = doc(&TABLE);
        select(&mut d, (5, 0), (5, 0));
        d.delete_back();
        assert_eq!((texts(&d).len(), d.selection().head), (6, at(&d, 4, 1)));
        select(&mut d, (0, 6), (0, 6));
        d.delete_on();
        assert_eq!(texts(&d).len(), 6);
        // What is nothing goes.
        let mut d = doc(&["x", "", "| a |", "|---|", "", "y"]);
        select(&mut d, (1, 0), (1, 0));
        d.delete_on();
        assert_eq!(texts(&d), ["x", "a", "", "y"]);
        assert_eq!(d.selection().head, at(&d, 1, 0));
        select(&mut d, (2, 0), (2, 0));
        d.delete_back();
        assert_eq!(texts(&d), ["x", "a", "y"]);
        assert_eq!(d.selection().head, at(&d, 1, 1));
        d.check();
        d.undo();
        d.undo();
        assert_eq!(texts(&d), ["x", "", "a", "", "y"]);
        // But for what there has to be after one.
        let mut d = doc(&["| a |", "|---|"]);
        assert_eq!(texts(&d), ["a", ""]);
        select(&mut d, (1, 0), (1, 0));
        d.delete_back();
        assert_eq!(texts(&d), ["a", ""]);
        // One with nothing in it goes from its cells.
        let mut d = doc(&["x", "| | |", "|---|---|", "y"]);
        select(&mut d, (2, 0), (2, 0));
        d.delete_back();
        assert_eq!(texts(&d), ["x", "", "y"]);
        d.check();
    }

    #[test]
    fn from_cell_to_cell_it_is_cells_that_are_selected() {
        let grid = [
            "| a | b | c |",
            "|---|---|---|",
            "| d | e | f |",
            "| g | h | i |",
        ];
        let mut d = doc(&grid);
        // From the one corner to the other, whichever they are.
        for (x, y) in [((1, 0), (5, 1)), ((5, 0), (1, 1)), ((2, 1), (4, 0))] {
            select(&mut d, x, y);
            let cells = d.cells().unwrap();
            let chosen: Vec<_> = cells.blocks().map(|i| d.get(i).text()).collect();
            assert_eq!(chosen, ["b", "c", "e", "f"]);
            assert!(d.cell_selected(4) && !d.cell_selected(3) && !d.cell_selected(6));
        }
        let copied = d.copied();
        assert_eq!(
            markdown::text(&copied),
            "| b | c |\n| --- | --- |\n| e | f |"
        );
        d.toggle(Mark::Bold);
        assert_eq!(table(&d).lines().nth(2), Some("| d | **e** | **f** |"));
        d.undo();
        d.delete_back();
        assert_eq!(texts(&d), ["a", "", "", "d", "", "", "g", "h", "i", ""]);
        d.check();
        d.undo();
        select(&mut d, (0, 1), (3, 0));
        typed(&mut d, "xy");
        assert_eq!(texts(&d)[..6], ["xy", "b", "c", "", "e", "f"]);
        d.check();
        // Of one cell it is what it says.
        let mut d = doc(&["| abc | d |", "|---|---|"]);
        select(&mut d, (0, 1), (0, 2));
        assert_eq!(d.cells(), None);
        assert_eq!(d.copied(), [(Kind::Paragraph, "b".into())]);
        typed(&mut d, "x");
        assert_eq!(texts(&d)[0], "axc");
    }

    #[test]
    fn from_without_it_is_all_of_a_table_that_is_selected() {
        let mut d = doc(&TABLE);
        for (x, y) in [((0, 3), (2, 0)), ((2, 1), (0, 3))] {
            select(&mut d, x, y);
            assert_eq!((1..5).filter(|&i| d.cell_selected(i)).count(), 4);
        }
        let copied = markdown::text(&d.copied());
        assert_eq!(copied, "ore\n\n| a | b |\n| --- | --: |\n| c | d |");
        d.delete_back();
        assert_eq!(texts(&d), ["bef", "after"].map(|s| s).to_vec());
        d.check();
        d.undo();
        assert_eq!(table(&d), TABLE.join("\n"));
        select(&mut d, (3, 0), (5, 2));
        d.delete_back();
        assert_eq!(texts(&d), ["before", "ter"]);
        d.check();
        d.undo();
        select(&mut d, (3, 0), (5, 2));
        typed(&mut d, "x");
        assert_eq!(texts(&d), ["before", "xter"]);
        // All of it, beginning with one.
        let mut d = doc(&["| a |", "|---|"]);
        let (anchor, head) = (d.start(), d.end());
        d.select(Selection { anchor, head });
        d.delete_back();
        assert_eq!(texts(&d), [""]);
        d.check();
        // From one to another.
        let mut d = doc(&["| a | b |", "|---|---|", "x", "| c |", "|---|", "y"]);
        select(&mut d, (1, 0), (3, 0));
        assert_eq!(d.copied().len(), 4);
        d.delete_back();
        assert_eq!(texts(&d), ["", "y"]);
        d.check();
    }

    #[test]
    fn rows_and_columns_come_and_go() {
        let mut d = doc(&TABLE);
        let t = |d: &Doc| {
            d.check();
            table(d)
        };
        let before = t(&d);
        select(&mut d, (2, 1), (2, 1));
        assert!(d.add_row(true));
        assert_eq!(texts(&d), ["before", "a", "b", "", "", "c", "d", "after"]);
        assert_eq!(d.selection().head, at(&d, 4, 0));
        t(&d);
        d.undo();
        assert_eq!(t(&d), before);
        assert!(d.add_col(false));
        assert_eq!(texts(&d), ["before", "a", "", "b", "c", "", "d", "after"]);
        assert_eq!(t(&d).lines().nth(2), Some("| --- | --- | --: |"));
        assert!(d.remove_cols());
        assert_eq!(t(&d), before);
        assert!(d.remove_rows());
        assert_eq!(texts(&d), ["before", "c", "d", "after"]);
        assert!(d.remove_rows());
        assert_eq!(texts(&d), ["before", "", "after"], "nothing is left of it");
        while d.undo() {}
        assert_eq!(t(&d), before);
        select(&mut d, (1, 0), (2, 0));
        assert!(d.remove_cols());
        assert_eq!(texts(&d), ["before", "", "after"]);
        d.undo();
        assert!(d.turn_align());
        assert_eq!(t(&d).lines().nth(2), Some("| :-: | :-: |"));
        select(&mut d, (0, 0), (0, 0));
        assert!(!d.add_row(true) && !d.remove_cols() && !d.next_cell(false));
    }

    #[test]
    fn the_cursor_goes_through_cells() {
        let mut d = doc(&TABLE);
        select(&mut d, (1, 0), (1, 0));
        assert!(d.next_cell(false));
        assert_eq!(d.selection().head, at(&d, 2, 1));
        assert!(d.next_cell(true) && d.next_cell(true));
        assert_eq!(d.selection().head, at(&d, 1, 1), "there is none before it");
        for _ in 0..4 {
            d.next_cell(false);
        }
        assert_eq!(texts(&d), ["before", "a", "b", "c", "d", "", "", "after"]);
        assert_eq!(d.selection().head, at(&d, 5, 0));
        d.check();
        select(&mut d, (2, 1), (2, 1));
        d.split();
        assert_eq!(d.selection().head, at(&d, 4, 0));
        d.split();
        d.split();
        assert_eq!(d.selection().head, at(&d, 7, 0), "out of it");
    }

    #[test]
    fn what_looks_like_the_first_row_becomes_a_table() {
        let mut d = doc(&["x", ""]);
        d.select(Selection::at(d.end()));
        typed(&mut d, "| a | **b** |");
        d.split();
        d.check();
        assert_eq!(table(&d), "x\n| a | **b** |\n| --- | --- |\n|  |  |");
        assert_eq!(d.selection().head, at(&d, 3, 0));
        d.undo();
        assert_eq!(d.get(1).text(), "| a | b |");
        // Not amid it.
        select(&mut d, (1, 3), (1, 3));
        d.split();
        assert_eq!(texts(&d), ["x", "| a", " | b |"]);
    }

    #[test]
    fn what_is_pasted_in_a_table_is_put_in_its_cells() {
        let small = markdown::lines("| 1 | 2 |\n|---|---|\n| 3 | 4 |");
        let mut d = doc(&TABLE);
        select(&mut d, (1, 0), (1, 0));
        d.paste(small.clone());
        assert_eq!(texts(&d), ["before", "1", "2", "3", "4", "after"]);
        d.check();
        d.undo();
        // With as many more as there have to be.
        select(&mut d, (4, 0), (4, 0));
        d.paste(small.clone());
        assert_eq!(
            texts(&d)[1..10],
            ["a", "b", "", "c", "1", "2", "", "3", "4"]
        );
        d.check();
        d.undo();
        assert_eq!(table(&d), TABLE.join("\n"));
        // Anything else is one text.
        select(&mut d, (1, 1), (1, 1));
        d.paste(markdown::lines("x **y**\n\n# z"));
        assert_eq!(texts(&d)[1], "ax y z");
        select(&mut d, (1, 0), (2, 0));
        d.paste(markdown::lines("n"));
        assert_eq!(texts(&d)[1..3], ["n", ""]);
        d.check();
        // Out of one it is put between what is before and after, and is
        // another than what it was copied of.
        let mut d = doc(&TABLE);
        let (anchor, head) = (d.start(), d.end());
        d.select(Selection { anchor, head });
        let copied = d.copied();
        select(&mut d, (5, 2), (5, 2));
        d.paste(copied);
        d.check();
        let want = [
            "before", "a", "b", "c", "d", "afbefore", "a", "b", "c", "d", "afterter",
        ];
        assert_eq!(texts(&d), want);
        let mut d = doc(&["", "x"]);
        d.paste(small.clone());
        assert_eq!(
            texts(&d),
            ["1", "2", "3", "4", "", "x"],
            "nothing is left before it"
        );
        d.check();
        // What it comes before stays what it is.
        let mut d = doc(&["x"]);
        d.paste(markdown::lines("# h"));
        assert_eq!(written(&d), ["hx"]);
        let mut d = doc(&["ab"]);
        select(&mut d, (0, 1), (0, 1));
        d.paste(small);
        assert_eq!(texts(&d), ["a", "1", "2", "3", "4", "b"]);
        assert_eq!(d.selection().head, at(&d, 5, 0));
        d.check();
    }

    #[test]
    fn nothing_comes_in_amid_a_table() {
        let mut d = doc(&TABLE);
        select(&mut d, (4, 1), (4, 1));
        d.arrive(3, "new".into());
        assert_eq!(texts(&d), ["before", "new", "a", "b", "c", "d", "after"]);
        assert_eq!(d.selection().head, at(&d, 5, 1));
        d.check();
    }

    fn depths(d: &Doc) -> Vec<Option<usize>> {
        d.blocks.iter().map(|b| depth_of(b.kind)).collect()
    }

    fn numbered(d: &Doc) -> Vec<Option<usize>> {
        let one = |i: usize| d.numbers(i).next(d.get(i).kind);
        (0..d.len()).map(one).collect()
    }

    #[test]
    fn what_an_item_begins_with_makes_one_as_it_is_typed() {
        for (text, want) in [
            ("- a", "- a"),
            ("* a", "- a"),
            ("1. a", "1. a"),
            ("[] a", "- [ ] a"),
            ("[ ] a", "- [ ] a"),
            ("[x] a", "- [x] a"),
            ("1986. a", r"1986\. a"),
            ("2. a", r"2\. a"),
            ("a - b", "a - b"),
            ("-a", "-a"),
        ] {
            let mut d = doc(&[""]);
            typed(&mut d, text);
            assert_eq!(written(&d), [want], "{text}");
            while d.undo() {}
            assert_eq!(written(&d), [""]);
        }
        // Only what is typed right after it makes one.
        for text in ["- x", "1. x", " - "] {
            let mut d = Doc::new([(Kind::Paragraph, text.into())]);
            d.select(Selection::at(d.end()));
            d.insert(" ");
            assert_eq!(d.get(0).kind, Kind::Paragraph, "{text}");
        }
        // Where a list is gone on with, the next of it as well.
        let mut d = doc(&["1. a", "2. b", ""]);
        d.select(Selection::at(d.end()));
        typed(&mut d, "3. c");
        assert_eq!(numbered(&d), [Some(1), Some(2), Some(3)]);
        // An item becomes something to do; a heading and a cell are not.
        let mut d = doc(&["- x", "# h", "| c |", "|---|"]);
        for i in 0..3 {
            select(&mut d, (i, 0), (i, 0));
            typed(&mut d, "[ ] ");
        }
        assert!(matches!(
            d.get(0).kind,
            Kind::Item {
                list: List::Todo(false),
                depth: 0
            }
        ));
        assert_eq!(texts(&d)[..3], ["x", "[ ] h", "[ ] c"]);
        for text in ["- ", "1. "] {
            let mut d = doc(&["# h", "| c |", "|---|", "- i"]);
            for i in [0, 1, 2] {
                select(&mut d, (i, 0), (i, 0));
                typed(&mut d, text);
            }
            let want = [
                format!("{text}h"),
                format!("{text}c"),
                String::new(),
                format!("{text}i"),
            ];
            assert_eq!(texts(&d)[..2], want[..2]);
        }
    }

    #[test]
    fn items_go_on_and_out() {
        let mut d = doc(&["- [x] ab", "    1. c"]);
        select(&mut d, (0, 1), (0, 1));
        d.split();
        assert_eq!(written(&d), ["- [x] a", "- [ ] b", "    1. c"]);
        select(&mut d, (2, 1), (2, 1));
        d.split();
        assert_eq!(depths(&d), [Some(0), Some(0), Some(1), Some(1)]);
        // Out, one less deep at a time.
        d.split();
        assert_eq!(depths(&d)[3], Some(0));
        d.split();
        assert_eq!(depths(&d)[3], None);
        assert_eq!(d.selection().head, at(&d, 3, 0));
        // So with Backspace at its beginning, and then to the one before.
        let mut d = doc(&["- a", "    - b"]);
        select(&mut d, (1, 0), (1, 0));
        d.delete_back();
        assert_eq!(depths(&d), [Some(0), Some(0)]);
        d.delete_back();
        assert_eq!(depths(&d), [Some(0), None]);
        d.delete_back();
        assert_eq!((texts(&d), depths(&d)), (vec!["ab"], vec![Some(0)]));
        // At its beginning one comes before it, and it stays what it is.
        let mut d = doc(&["- [x] a"]);
        select(&mut d, (0, 0), (0, 0));
        d.split();
        assert_eq!(texts(&d), ["", "a"]);
        assert_eq!(written(&d), ["- [ ]", "- [x] a"]);
        let mut d = doc(&["# h"]);
        select(&mut d, (0, 0), (0, 0));
        d.split();
        assert_eq!(written(&d), ["", "# h"], "as does a heading");
        assert_eq!(d.selection().head, at(&d, 1, 0));
        d.undo();
        assert_eq!(written(&d), ["# h"]);
    }

    #[test]
    fn items_go_deeper_with_those_under_them() {
        let mut d = doc(&["- a", "- b", "    - c", "        - d", "- e", "x"]);
        let of = |d: &Doc| {
            depths(d)[..5]
                .iter()
                .map(|d| d.unwrap())
                .collect::<Vec<_>>()
        };
        select(&mut d, (0, 0), (0, 0));
        assert!(d.indent(true));
        assert_eq!(of(&d), [0, 0, 1, 2, 0], "there is none for it to be under");
        select(&mut d, (1, 1), (1, 1));
        assert!(d.indent(true));
        assert_eq!(of(&d), [0, 1, 2, 3, 0]);
        assert!(d.indent(true));
        assert_eq!(
            of(&d),
            [0, 1, 2, 3, 0],
            "no deeper than under the one before"
        );
        assert!(d.indent(false));
        assert_eq!(of(&d), [0, 0, 1, 2, 0]);
        assert!(d.indent(false));
        assert_eq!(of(&d), [0, 0, 0, 1, 0]);
        d.undo();
        select(&mut d, (1, 0), (4, 0));
        assert!(d.indent(true));
        assert_eq!(of(&d), [0, 1, 2, 3, 1]);
        assert_eq!(d.selection().anchor, at(&d, 1, 0), "it stays selected");
        select(&mut d, (5, 0), (5, 0));
        assert!(!d.indent(true), "it is no item");
        let mut d = doc(&["- a", "    - b"]);
        for _ in 0..30 {
            d.select(Selection::at(d.end()));
            d.split();
            typed(&mut d, "x");
            d.indent(true);
        }
        assert_eq!(depths(&d).iter().max(), Some(&Some(DEEPEST)));
    }

    #[test]
    fn numbers_are_as_many_as_there_are_before() {
        let mut d = doc(&[
            "1. a", "    1. b", "    2. c", "2. d", "    1. e", "x", "1. f",
        ]);
        let want = [Some(1), Some(1), Some(2), Some(2), Some(1), None, Some(1)];
        assert_eq!(numbered(&d), want);
        select(&mut d, (3, 0), (3, 0));
        d.split();
        assert_eq!(numbered(&d)[3..6], [Some(2), Some(3), Some(1)]);
        // Others at the same depth come between two lists; deeper ones do not.
        let d = doc(&["1. a", "- b", "1. c", "    - d", "2. e"]);
        assert_eq!(numbered(&d), [Some(1), None, Some(1), None, Some(2)]);
    }

    #[test]
    fn what_is_selected_is_made_a_list_and_no_more() {
        let mut d = doc(&["a", "# b", "- c", "| t |", "|---|", "d"]);
        select(&mut d, (0, 0), (4, 1));
        d.turn_list(List::Number);
        assert_eq!(numbered(&d), [Some(1), Some(2), Some(3), None, Some(1)]);
        assert!(table_of(d.get(3).kind).is_some());
        d.turn_list(List::Number);
        assert_eq!(depths(&d), [None; 5]);
        d.undo();
        d.undo();
        assert_eq!(table(&d), "a\n# b\n- c\n| t |\n| --- |\nd");
        select(&mut d, (0, 0), (2, 0));
        d.turn_list(List::Todo(false));
        d.turn_done(1);
        assert_eq!(written(&d)[..3], ["- [ ] a", "- [x] b", "- [ ] c"]);
        d.turn_all_done();
        assert_eq!(written(&d)[..3], ["- [x] a", "- [x] b", "- [x] c"]);
        d.turn_all_done();
        assert_eq!(written(&d)[..3], ["- [ ] a", "- [ ] b", "- [ ] c"]);
        assert!(!d.turn_done(4));
        d.check();
        // With something of it done it is one all the same.
        d.turn_done(0);
        d.turn_list(List::Todo(false));
        assert_eq!(depths(&d)[..3], [None; 3]);
    }

    const CODE: Kind = Kind::Code("");

    fn code(lines: &str) -> Doc {
        let p = |s: &str| (Kind::Paragraph, s.into());
        Doc::new([p("one"), (Kind::Code(lang("")), lines.into()), p("two")])
    }

    #[test]
    fn what_looks_like_where_code_begins_becomes_it() {
        for (text, name) in [("```", ""), ("```rust", "rust"), ("~~~ sh ", "sh")] {
            let mut d = doc(&[""]);
            typed(&mut d, text);
            d.split();
            assert_eq!(
                says(&d),
                [(Kind::Code(name), "".into()), (Kind::Paragraph, "".into())]
            );
            typed(&mut d, "**a** - ");
            assert_eq!(d.get(0).text(), "**a** - ", "it is only what it says");
            d.check();
            while d.undo() {}
            assert_eq!(texts(&d), [""]);
        }
        for text in ["``", "```a`", "x```", "```\na"] {
            let mut d = doc(&[""]);
            d.insert(text);
            d.split();
            assert!(d.blocks.iter().all(|b| b.kind == Kind::Paragraph), "{text}");
        }
        for text in ["---", "***", "_ _ _", "-----"] {
            let mut d = doc(&[""]);
            d.insert(text);
            d.split();
            let line = (Kind::Raw, Rich::from(text));
            assert_eq!(says(&d), [line, (Kind::Paragraph, "".into())]);
            assert_eq!(d.selection().head, d.end());
        }
        for text in ["--", "- -", "-*-", "--- x", "", "|a\nb|"] {
            let mut d = doc(&[""]);
            d.insert(text);
            d.split();
            assert!(d.blocks.iter().all(|b| b.kind == Kind::Paragraph), "{text}");
        }
        // Not amid a line.
        let mut d = doc(&[""]);
        d.insert("```x");
        select(&mut d, (0, 3), (0, 3));
        d.split();
        assert_eq!(texts(&d), ["```", "x"]);
    }

    #[test]
    fn code_goes_on_line_by_line() {
        let mut d = code("a\n  b");
        select(&mut d, (1, 5), (1, 5));
        d.split();
        typed(&mut d, "c");
        assert_eq!(d.get(1).text(), "a\n  b\n  c");
        // Only as far in as is before the cursor.
        select(&mut d, (1, 3), (1, 3));
        d.split();
        assert_eq!(d.get(1).text(), "a\n \n  b\n  c");
        d.undo();
        select(&mut d, (1, 0), (1, 1));
        d.split();
        assert_eq!(d.get(1).text(), "\n\n  b\n  c");
        // Out of it from an empty line at its end.
        let mut d = code("a\n");
        select(&mut d, (1, 2), (1, 2));
        d.split();
        assert_eq!(texts(&d), ["one", "a", "", "two"]);
        assert_eq!(d.selection().head, at(&d, 2, 0));
        let mut d = code("a\n");
        select(&mut d, (1, 2), (1, 2));
        d.break_line();
        assert_eq!(texts(&d), ["one", "a\n\n", "two"]);
        assert!(d.leave_code());
        assert_eq!(texts(&d), ["one", "a\n\n", "", "two"]);
        assert!(!d.leave_code());
        let mut d = code("a\n");
        select(&mut d, (1, 1), (1, 1));
        d.split();
        assert_eq!(texts(&d), ["one", "a\n\n", "two"], "only from its end");
        let mut d = code("");
        select(&mut d, (1, 0), (1, 0));
        d.split();
        assert_eq!(texts(&d), ["one", "\n", "two"]);
    }

    #[test]
    fn lines_of_code_go_in_and_out() {
        let of = |d: &Doc| {
            let Selection { anchor, head } = d.selection();
            (d.get(1).text().to_owned(), anchor.at, head.at)
        };
        let mut d = code("a\nb\n\nc");
        select(&mut d, (1, 1), (1, 1));
        assert!(d.indent_code(true));
        assert_eq!(of(&d), ("a    \nb\n\nc".into(), 5, 5));
        d.undo();
        // Those of which something is selected, but for empty ones.
        select(&mut d, (1, 5), (1, 2));
        d.indent_code(true);
        assert_eq!(of(&d), ("a\n    b\n\nc".into(), 9, 2));
        d.undo();
        select(&mut d, (1, 0), (1, 5));
        d.indent_code(true);
        assert_eq!(of(&d), ("    a\n    b\n\nc".into(), 0, 13));
        d.indent_code(false);
        assert_eq!(of(&d), ("a\nb\n\nc".into(), 0, 5));
        // Out, of the line the cursor is on, as far as there is.
        let mut d = code("a\n  b\n\tc");
        select(&mut d, (1, 4), (1, 4));
        d.indent_code(false);
        assert_eq!(of(&d), ("a\nb\n\tc".into(), 2, 2));
        select(&mut d, (1, 6), (1, 6));
        d.indent_code(false);
        assert_eq!(of(&d), ("a\nb\nc".into(), 5, 5));
        let mut d = code("\ta\nb");
        select(&mut d, (1, 4), (1, 4));
        d.indent_code(true);
        assert_eq!(of(&d).0, "\ta\nb\t", "with what it is done with");
        let mut d = code("  a\n");
        select(&mut d, (1, 4), (1, 4));
        d.indent_code(false);
        assert_eq!(of(&d).0, "  a\n", "it is on the line after that");
        let mut d = code("a");
        assert!(!d.indent_code(true));
    }

    #[test]
    fn code_is_not_marked_nor_gone_on_from() {
        let mut d = code("a\nb");
        select(&mut d, (0, 0), (2, 3));
        d.toggle(Mark::Bold);
        assert_eq!(d.get(1).says, "a\nb".into());
        assert!(d.get(0).says.at(0).unwrap().bold && d.marked(Mark::Bold));
        d.toggle(Mark::Bold);
        assert!(!d.get(0).says.at(0).unwrap().bold);
        d.turn_list(List::Bullet);
        assert_eq!(depths(&d), [Some(0), None, Some(0)]);
        d.turn_list(List::Bullet);
        assert_eq!(depths(&d), [None; 3]);
        let mut d = code("a\nb");
        select(&mut d, (2, 0), (2, 0));
        d.delete_back();
        assert_eq!(d.selection().head, at(&d, 1, 3));
        d.delete_on();
        assert_eq!(texts(&d), ["one", "a\nb", "two"]);
        // What is taken away over its end leaves one of them.
        select(&mut d, (1, 1), (2, 1));
        d.delete_back();
        assert_eq!(texts(&d), ["one", "awo", ""]);
        assert_eq!(d.get(1).kind, CODE);
        d.check();
        let mut d = code("a\nb");
        select(&mut d, (0, 1), (1, 1));
        d.delete_back();
        assert_eq!(texts(&d), ["o\nb", "two"]);
        assert_eq!(d.get(0).kind, Kind::Paragraph);
        // What is marked is not where it comes into it.
        let mut d = code("a\nb");
        select(&mut d, (2, 0), (2, 3));
        d.toggle(Mark::Bold);
        select(&mut d, (1, 3), (2, 0));
        d.delete_back();
        assert_eq!(d.get(1).says, "a\nbtwo".into());
        // Nor is there anything to undo where nothing can be.
        let mut d = code("a\nb");
        select(&mut d, (1, 0), (1, 2));
        d.toggle(Mark::Bold);
        d.mark(|m| m.link = Some("u".into()));
        assert!(!d.undo());
        select(&mut d, (1, 1), (1, 1));
        d.toggle(Mark::Bold);
        assert_eq!(d.typing(), Marks::default());
        // What is taken away up to amid it leaves that.
        let blocks = [(Kind::Raw, "***".into()), (CODE, "a\nb".into())];
        let mut d = Doc::new(blocks);
        select(&mut d, (0, 0), (1, 2));
        d.delete_back();
        assert_eq!(says(&d), [(CODE, "b".into()), (Kind::Paragraph, "".into())]);
        // Nothing before it goes with nothing of it.
        let mut d = code("a\nb");
        select(&mut d, (0, 0), (0, 3));
        d.delete_back();
        d.delete_on();
        assert_eq!(texts(&d), ["a\nb", "two"]);
        assert_eq!((d.get(0).kind, d.selection().head), (CODE, d.start()));
        // From its beginning it is what it says.
        let mut d = code("a\nb");
        select(&mut d, (1, 0), (1, 0));
        d.delete_back();
        assert_eq!((d.get(1).kind, d.get(1).text()), (Kind::Paragraph, "a\nb"));
    }

    #[test]
    fn what_is_pasted_in_code_is_only_what_it_says() {
        let mut d = code("ab");
        select(&mut d, (1, 1), (1, 1));
        d.paste(markdown::lines("**x**\n# y\n- z"));
        assert_eq!(texts(&d), ["one", "ax\ny\nzb", "two"]);
        assert_eq!(d.get(1).says.runs().count(), 1);
        // And code pasted: in a line if it is less than one.
        let mut d = code("a\nb");
        select(&mut d, (1, 0), (1, 1));
        let some = d.copied();
        assert_eq!(some, [(CODE, "a".into())]);
        select(&mut d, (1, 1), (1, 3));
        assert_eq!(d.copied(), [(CODE, "\nb".into())]);
        select(&mut d, (1, 0), (1, 3));
        let all = d.copied();
        // Where there was nothing it is all there is.
        let mut e = doc(&["", "x"]);
        e.paste(all.clone());
        assert_eq!(texts(&e), ["a\nb", "x"]);
        select(&mut d, (0, 1), (0, 1));
        d.paste(some);
        assert_eq!(texts(&d)[0], "oane");
        d.paste(all);
        assert_eq!(texts(&d), ["oa", "a\nb", "ne", "a\nb", "two"]);
        assert_eq!(d.get(1).kind, CODE);
        assert_eq!(d.selection().head, at(&d, 2, 0));
        d.check();
    }

    #[test]
    fn a_line_ends_within_a_block() {
        let mut d = doc(&["a **bc** d", "- i", "# h", "| t |", "|---|"]);
        select(&mut d, (0, 3), (0, 3));
        d.break_line();
        typed(&mut d, "x");
        assert_eq!(written(&d)[0], "a **b\\\nxc** d");
        d.delete_back();
        d.delete_back();
        assert_eq!(written(&d)[0], "a **bc** d");
        select(&mut d, (1, 1), (1, 1));
        d.break_line();
        assert_eq!((d.get(1).text(), depth_of(d.get(1).kind)), ("i\n", Some(0)));
        // Where there is one line, as Enter does.
        select(&mut d, (2, 1), (2, 1));
        d.break_line();
        assert_eq!(texts(&d)[2..4], ["h", ""]);
        let cell = d.len() - 2;
        select(&mut d, (cell, 1), (cell, 1));
        d.insert("x\ny");
        assert_eq!(d.get(cell).text(), "tx y");
        d.check();
        // A heading that was lines is one.
        let mut d = doc(&["a"]);
        d.insert("b\nc ");
        select(&mut d, (0, 0), (0, 0));
        typed(&mut d, "# ");
        assert_eq!(says(&d), [(Kind::Heading(1), "b c a".into())]);
        // Nor does code in a line go over its end.
        let mut d = doc(&["`ab`"]);
        select(&mut d, (0, 1), (0, 1));
        d.insert("\n");
        let code: Vec<_> = d.get(0).says.runs().map(|r| (r.0, r.1.code)).collect();
        assert_eq!(code, [(0..1, true), (1..2, false), (2..3, true)]);
        d.check();
    }

    const RAW: &str = "> a\n> b";

    /// One paragraph before what is not written in, and one after it.
    fn raw() -> Doc {
        let p = |s: &str| (Kind::Paragraph, s.into());
        Doc::new([p("one"), (Kind::Raw, RAW.into()), p("two")])
    }

    #[test]
    fn what_is_not_written_in_stays_as_it_is() {
        let mut d = raw();
        for (a, b) in [(0, 0), (2, 2), (RAW.len(), RAW.len()), (1, 4)] {
            select(&mut d, (1, a), (1, b));
            d.insert("x");
            d.insert("**b**");
            d.paste(markdown::lines("# h\n- x"));
            d.toggle(Mark::Bold);
            d.mark(|m| m.link = Some("u".into()));
            d.turn_list(List::Bullet);
            d.indent(true);
            d.turn_all_done();
            assert_eq!(texts(&d), ["one", RAW, "two"]);
            assert_eq!(d.get(1).kind, Kind::Raw);
        }
        assert!(!d.undo(), "nothing was done");
        assert!(d.fixed());
        // Not of several either, where the others are marked.
        select(&mut d, (0, 0), (2, 3));
        d.toggle(Mark::Bold);
        assert_eq!(written(&d), ["**one**", RAW, "**two**"]);
        d.turn_list(List::Bullet);
        assert_eq!(depths(&d), [Some(0), None, Some(0)]);
    }

    #[test]
    fn what_is_not_written_in_is_taken_away_whole() {
        // It is seen first what goes, from wherever that is.
        type Takes = fn(&mut Doc);
        let from: [((usize, usize), Takes); 4] = [
            ((2, 0), Doc::delete_back),
            ((0, 3), Doc::delete_on),
            ((1, 2), Doc::delete_back),
            ((1, 2), Doc::delete_on),
        ];
        for (p, takes) in from {
            let mut d = raw();
            select(&mut d, p, p);
            takes(&mut d);
            assert_eq!(texts(&d), ["one", RAW, "two"], "{p:?}");
            let (anchor, head) = (d.start_of(1), d.end_of(1));
            assert_eq!(d.selection(), Selection { anchor, head });
            takes(&mut d);
            assert_eq!(texts(&d), ["one", "", "two"], "{p:?}");
            assert_eq!(d.get(1).kind, Kind::Paragraph);
            d.check();
            d.undo();
            assert_eq!(texts(&d), ["one", RAW, "two"]);
        }
        // All of it with some of what is about it.
        let mut d = raw();
        select(&mut d, (0, 1), (1, 2));
        d.insert("x");
        assert_eq!(texts(&d), ["ox", "two"]);
        d.undo();
        d.undo();
        select(&mut d, (2, 1), (1, 4));
        d.delete_back();
        assert_eq!(texts(&d), ["one", "wo"]);
        d.check();
        // What is empty beside it goes, rather than that.
        for (empty, takes) in [(2, Doc::delete_back as Takes), (0, Doc::delete_on)] {
            let mut d = raw();
            select(&mut d, (empty, 0), (empty, 3));
            d.delete_back();
            select(&mut d, (2, 0), (2, 0));
            if empty == 2 {
                d.select(Selection::at(d.end()));
                d.split();
                select(&mut d, (2, 0), (2, 0));
            } else {
                select(&mut d, (0, 0), (0, 0));
            }
            let n = d.len();
            takes(&mut d);
            assert_eq!(d.len(), n - 1);
            assert!(d.blocks.iter().any(|b| b.kind == Kind::Raw));
            assert!(d.fixed());
        }
    }

    #[test]
    fn there_is_a_way_out_of_what_is_not_written_in() {
        let mut d = raw();
        select(&mut d, (1, 3), (1, 3));
        d.split();
        assert_eq!(texts(&d), ["one", RAW, "", "two"]);
        d.insert("x");
        assert_eq!(texts(&d), ["one", RAW, "x", "two"]);
        select(&mut d, (1, 0), (1, 0));
        d.split();
        assert_eq!(texts(&d), ["one", "", RAW, "x", "two"]);
        assert_eq!(d.selection().head, at(&d, 1, 0));
        let d = Doc::new([(Kind::Raw, RAW.into())]);
        assert_eq!(texts(&d), [RAW, ""]);
        d.check();
    }

    #[test]
    fn what_is_copied_of_what_is_not_written_in_is_its_lines() {
        let mut d = raw();
        select(&mut d, (1, 2), (1, 6));
        let lines = [
            (Kind::Paragraph, "a".into()),
            (Kind::Paragraph, "> ".into()),
        ];
        assert_eq!(d.copied(), lines);
        select(&mut d, (1, 0), (1, RAW.len()));
        let whole = d.copied();
        assert_eq!(whole, [(Kind::Raw, RAW.into())]);
        // Put amid a text it is between its parts.
        select(&mut d, (0, 1), (0, 1));
        d.paste(whole.clone());
        assert_eq!(texts(&d), ["o", RAW, "ne", RAW, "two"]);
        d.check();
        let mut d = doc(&TABLE);
        select(&mut d, (1, 1), (1, 1));
        d.paste(whole);
        assert_eq!(texts(&d)[1], "a> a > b");
        d.check();
    }

    #[test]
    fn where_a_line_ended_is_not_typed_on() {
        let mut d = Doc::new([]);
        let mut r = Rich::from("a");
        let wrap = true;
        r.push(
            " ",
            &Marks {
                wrap,
                ..Marks::default()
            },
        );
        r.push("b", &Marks::default());
        d.set(0, Kind::Paragraph, r, 0);
        select(&mut d, (0, 2), (0, 2));
        assert!(!d.typing().wrap);
        typed(&mut d, "x y");
        select(&mut d, (0, 1), (0, 2));
        assert!(!d.typing().wrap);
        assert_eq!(markdown::text(&says(&d)), "a\nx yb");
    }

    /// Whatever is done is undone to what there was, and done again.
    #[test]
    fn all_of_it_is_undone_and_done_again() {
        for seed in 1..400u64 {
            let mut rng = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut up_to = |n: usize| {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                (rng % n as u64) as usize
            };
            let mut d = doc(&[
                "one 中文",
                "# two",
                "| a | b |",
                "|---|:-:|",
                "| c | |",
                "",
                "é👩‍👩‍👧x",
                "| t |",
                "|---|",
            ]);
            let raw = [
                (Kind::Raw, "> raw\n> more".into()),
                (Kind::Raw, "***".into()),
            ];
            d.replace((d.start(), d.start()), raw.into(), false);
            while d.undo.pop().is_some() {}
            d.check();
            let start = says(&d);
            for _ in 0..80 {
                let mut place = |d: &Doc| {
                    let i = up_to(d.len());
                    let text = d.get(i).text();
                    let places: Vec<_> = text.grapheme_indices(true).map(|g| g.0).collect();
                    let n = up_to(places.len() + 1);
                    at(d, i, places.get(n).copied().unwrap_or(text.len()))
                };
                let head = place(&d);
                let anchor = place(&d);
                let anchor = if up_to(3) == 0 { anchor } else { head };
                d.select(Selection { anchor, head });
                match up_to(34) {
                    0 => d.insert("a"),
                    1 => d.insert(" "),
                    2 => {
                        let lines = ["x **b**", "# y", "z `中`"].map(markdown::line);
                        d.replace(d.range(), lines.into(), false);
                    }
                    3 => d.split(),
                    4 => d.delete_on(),
                    5 => d.insert("字"),
                    6 => d.toggle(Mark::Bold),
                    7 => d.toggle(Mark::Code),
                    8 => d.mark(|m| m.link = Some("u".into())),
                    9 => typed(&mut d, "**b**"),
                    10 => drop(d.take_link()),
                    20 => drop(d.indent(true)),
                    21 => drop(d.indent(false)),
                    22 => d.turn_list([List::Bullet, List::Number, List::Todo(true)][up_to(3)]),
                    23 => drop(d.turn_all_done()),
                    24 => typed(&mut d, ["- ", "1. ", "[ ] "][up_to(3)]),
                    25 => d.paste(markdown::lines("- x\n    1. y\nz")),
                    26 => d.split(),
                    27 => d.break_line(),
                    28 => drop(d.indent_code(true)),
                    29 => drop(d.indent_code(false)),
                    30 => drop(d.leave_code()),
                    31 => {
                        typed(&mut d, ["```rs", "---", "~~~"][up_to(3)]);
                        d.split();
                    }
                    32 => d.insert("p\n\tq"),
                    11 => drop(d.add_row(seed % 2 == 0)),
                    12 => drop(d.add_col(seed % 2 == 0)),
                    13 => drop(d.remove_rows()),
                    14 => drop(d.remove_cols()),
                    15 => drop(d.next_cell(seed % 3 == 0)),
                    16 => drop(d.turn_align()),
                    17 => d.paste(markdown::lines("| p | q | r |\n|---|---|---|\n| s | | |")),
                    18 => d.paste(markdown::lines("x\n| p |\n|---|\n# y")),
                    19 => {
                        let copied = d.copied();
                        d.paste(copied);
                        typed(&mut d, "|a|b|");
                        d.split();
                    }
                    _ => d.delete_back(),
                }
                d.check();
            }
            let end = says(&d);
            while d.undo() {
                d.check();
            }
            assert_eq!(says(&d), start, "{seed}");
            while d.redo() {
                d.check();
            }
            assert_eq!(says(&d), end, "{seed}");
        }
    }
}
