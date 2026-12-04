//! Where the blocks are. How high one is is known once it is laid out, which
//! those near what shows are; the others are taken to be as high as they
//! look to be. What shows is kept where it is as that turns out otherwise.
//!
//! Places are in the document's coordinates: 0 down is its top, and 0 across
//! the left of its column.

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use oriel_ui::{
    Affinity, Font, Motion, Preedit, Rect, TextAlign, TextBuffer, TextOptions, TextRun, Vec2,
};

use crate::doc::{Align, Block, BlockId, Doc, Kind, Pos, Splice, depth_of};
use crate::rich::{Marks, Rich};

/// How far beyond what shows blocks are laid out, each way.
pub const AHEAD: f32 = 800.0;
/// How many laid out are kept, about, before those far off are let go of.
const KEPT: usize = 400;

fn font(kind: Kind) -> Font {
    match kind {
        Kind::Paragraph | Kind::Item { .. } | Kind::Cell { .. } => {
            Font::new(16.0).line_height(26.0)
        }
        Kind::Heading(1) => Font::new(30.0).line_height(40.0).bold(),
        Kind::Heading(2) => Font::new(24.0).line_height(34.0).bold(),
        Kind::Heading(3) => Font::new(19.0).line_height(28.0).bold(),
        Kind::Heading(_) => Font::new(16.0).line_height(26.0).bold(),
        Kind::Raw | Kind::Code(_) => Font::new(14.0).line_height(22.0).family("monospace"),
    }
}

/// As `font`, marked so. A line is as high whatever is on it.
fn marked(kind: Kind, marks: &Marks) -> Font {
    let font = font(kind);
    let font = if marks.bold { font.bold() } else { font };
    let font = font.italic(marks.italic);
    if !marks.code {
        return font;
    }
    // It looks bigger than what is about it.
    let size = font.size * 0.9;
    Font { size, ..font }.family("monospace")
}

/// How much room there is above and below what a block says.
fn room(kind: Kind) -> (f32, f32) {
    match kind {
        Kind::Paragraph => (3.0, 5.0),
        Kind::Item { .. } => (1.0, 2.0),
        Kind::Cell { .. } => (5.0, 5.0),
        Kind::Raw | Kind::Code(_) => (12.0, 12.0),
        Kind::Heading(1) => (26.0, 8.0),
        Kind::Heading(_) => (18.0, 6.0),
    }
}

/// How much room there is either side of what a cell says.
const CELL: f32 = 8.0;

/// How much further in an item of a list is than what it is under, which is
/// where what it begins with is.
pub const INDENT: f32 = 28.0;

/// How much room there is either side of code, and of what is as it is
/// written.
const RAW: f32 = 12.0;

/// How far in what a block says begins.
fn inset(kind: Kind) -> f32 {
    match kind {
        Kind::Cell { .. } => CELL,
        Kind::Raw | Kind::Code(_) => RAW,
        kind => depth_of(kind).map_or(0.0, |d| (d + 1) as f32 * INDENT),
    }
}

/// How wide each column of a table is, one `width` wide: all as wide, so that
/// none is another width for what is in a part that is not laid out.
fn column(width: f32, cols: usize) -> f32 {
    width / cols as f32
}

/// How wide what a block says is laid out.
fn wide(kind: Kind, width: f32) -> f32 {
    match kind {
        Kind::Cell { cols, .. } => (column(width, cols) - 2.0 * CELL).max(1.0),
        Kind::Raw | Kind::Code(_) => (width - 2.0 * RAW).max(40.0),
        kind => (width - inset(kind)).max(40.0),
    }
}

/// How high a block looks to be, in a column `width` wide.
fn guess(b: &Block, width: f32) -> f32 {
    let f = font(b.kind);
    let width = wide(b.kind, width);
    // Chinese is as wide as it is high, and three bytes; Latin half of both.
    let lines = b.text().split('\n').map(|line| {
        let across = line.len() as f32 * f.size * 0.4;
        (across / width.max(1.0)).ceil().max(1.0)
    });
    let lines: f32 = lines.sum();
    let (above, below) = room(b.kind);
    above + lines * f.line_height.unwrap_or(f.size) + below
}

struct Laid {
    block: Rc<Block>,
    /// Whether it is in the first row of a table.
    head: bool,
    /// What is being composed, where in the block, and how it is marked.
    composed: Option<(usize, Preedit, Marks)>,
    text: TextBuffer,
    looks: Rc<Looks>,
}

/// How what is laid out of a block is marked: each run of it but the first,
/// which says nothing, and where in it there is code.
pub struct Looks {
    pub runs: Vec<(Range<usize>, Marks)>,
    pub code: Vec<Range<usize>>,
}

impl Looks {
    fn of(says: &Rich) -> Looks {
        let mut code: Vec<Range<usize>> = Vec::new();
        for (run, _) in says.runs().filter(|(_, m)| m.code) {
            match code.last_mut() {
                Some(last) if last.end == run.start => last.end = run.end,
                _ => code.push(run),
            }
        }
        let runs = says.runs().map(|(range, m)| (range, m.clone())).collect();
        Looks { runs, code }
    }
}

impl Laid {
    /// Where in what is laid out a place in the block is.
    fn shown(&self, at: usize) -> usize {
        match &self.composed {
            Some((from, p, _)) if at > *from => at + p.text.len(),
            _ => at,
        }
    }

    /// Where in the block a place in what is laid out is.
    fn own(&self, at: usize) -> usize {
        match &self.composed {
            Some((from, p, _)) if at > *from => at.saturating_sub(p.text.len()).max(*from),
            _ => at,
        }
    }
}

/// What is to stay where it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchor {
    pub block: BlockId,
    /// How far into it what shows begins, or it begins into what shows.
    pub into: f32,
}

pub struct Layout {
    width: f32,
    /// How high each block is; of a row of a table, its first, and the
    /// others not at all.
    heights: Vec<f32>,
    /// Where each block begins, and last where they end.
    tops: Vec<f32>,
    stale: bool,
    laid: HashMap<BlockId, Laid>,
    composed: Option<(Pos, Preedit, Marks)>,
    /// How many times a block was shaped.
    pub shaped: usize,
}

impl Layout {
    pub fn new(doc: &Doc, width: f32) -> Self {
        let mut l = Layout {
            width,
            heights: Vec::new(),
            tops: Vec::new(),
            stale: true,
            laid: HashMap::new(),
            composed: None,
            shaped: 0,
        };
        l.guess_all(doc);
        l
    }

    /// How high block `i` looks to be, with those beside it.
    fn guessed(&self, doc: &Doc, i: usize) -> f32 {
        let row = doc.row(i);
        if i != row.start {
            return 0.0;
        }
        let of = row.map(|i| guess(doc.get(i), self.width));
        of.fold(0.0, f32::max)
    }

    fn guess_all(&mut self, doc: &Doc) {
        self.heights = (0..doc.len()).map(|i| self.guessed(doc, i)).collect();
        self.stale = true;
    }

    #[cfg(test)]
    pub fn kept(&self) -> usize {
        self.laid.len()
    }

    pub fn width(&self) -> f32 {
        self.width
    }

    /// The column is another width: every block is as high as it now looks
    /// to be. Those laid out are only broken into lines again.
    pub fn set_width(&mut self, doc: &Doc, width: f32) {
        self.width = width;
        self.guess_all(doc);
    }

    /// Takes in what changed of the document.
    pub fn follow(&mut self, doc: &Doc, changes: &[Splice]) {
        for s in changes {
            // One that changed in place stays as high until it is laid out.
            let same = s.removed.min(s.inserted);
            let gone = s.at + same..s.at + s.removed;
            let new = vec![f32::NAN; s.inserted - same];
            self.heights.splice(gone, new);
            // But for cells, as it may be another that is first in a row.
            for h in &mut self.heights[s.at..s.at + same] {
                *h = -h.abs();
            }
        }
        if !changes.is_empty() {
            for i in 0..doc.len() {
                let h = self.heights[i];
                if h.is_nan() || (h.is_sign_negative() && doc.cell(i).is_some()) {
                    self.heights[i] = self.guessed(doc, i);
                } else {
                    self.heights[i] = h.abs();
                }
            }
            self.stale = true;
        }
    }

    /// What is being composed, at a place of the document.
    pub fn compose(&mut self, composed: Option<(Pos, Preedit, Marks)>) {
        self.composed = composed;
    }

    fn refresh(&mut self) {
        if !std::mem::take(&mut self.stale) {
            return;
        }
        self.tops.clear();
        self.tops.push(0.0);
        // Added up finely, and each rounded once: there may be many.
        let mut y = 0.0f64;
        for h in &self.heights {
            y += *h as f64;
            self.tops.push(y as f32);
        }
    }

    pub fn total(&mut self) -> f32 {
        self.refresh();
        *self.tops.last().expect("there is always one")
    }

    /// Where what is after block `i` and those beside it begins.
    pub fn bottom(&mut self, doc: &Doc, i: usize) -> f32 {
        self.refresh();
        self.tops[doc.row(i).end]
    }

    /// Where block `i` begins, or the first of those beside it.
    pub fn top(&mut self, doc: &Doc, i: usize) -> f32 {
        self.refresh();
        self.tops[doc.row(i).start]
    }

    /// How far across block `i` begins, and how wide it is.
    pub fn across(&self, doc: &Doc, i: usize) -> Range<f32> {
        let Some(at) = doc.cell(i) else {
            return 0.0..self.width;
        };
        let wide = column(self.width, at.cols);
        at.col as f32 * wide..(at.col + 1) as f32 * wide
    }

    /// All the room block `i` has.
    pub fn bounds(&mut self, doc: &Doc, i: usize) -> Rect {
        let (top, bottom) = (self.top(doc, i), self.bottom(doc, i));
        let x = self.across(doc, i);
        Rect::new(x.start, top, x.end - x.start, bottom - top)
    }

    /// The block `y` is in, the first of those beside it, or the nearest.
    pub fn at(&mut self, y: f32) -> usize {
        self.refresh();
        let n = self.heights.len();
        let after = self.tops[..n].partition_point(|&t| t <= y);
        after.saturating_sub(1)
    }

    /// Lays out block `i`, if it was not as it now is.
    fn lay(&mut self, doc: &Doc, i: usize) {
        let block = doc.get(i);
        let width = wide(block.kind, self.width);
        let head = doc.cell(i).is_some_and(|at| at.row == 0);
        let composed = match &self.composed {
            Some((pos, p, m)) if pos.block == block.id => Some((pos.at, p.clone(), m.clone())),
            _ => None,
        };
        if let Some(l) = self.laid.get_mut(&block.id)
            && Rc::ptr_eq(&l.block, block)
            && l.composed == composed
            && l.head == head
        {
            l.text.lay(Some(width));
            return;
        }
        let mut says = block.says.clone();
        if let Some((at, p, marks)) = &composed {
            let with = Rich::marked(&p.text, marks.clone());
            says = says.replaced(*at..*at, &with);
        }
        // What lines are to be, whatever is on them.
        let strut = TextRun::text("", font(block.kind));
        let runs = says.runs().map(|(range, m)| {
            let font = marked(block.kind, m);
            let font = if head { font.bold() } else { font };
            TextRun::text(&says.text()[range], font)
        });
        let runs: Vec<_> = std::iter::once(strut).chain(runs).collect();
        let options = TextOptions {
            even_lines: true,
            align: match block.kind {
                Kind::Cell { align, .. } => match align {
                    Align::Start => TextAlign::Start,
                    Align::Center => TextAlign::Center,
                    Align::End => TextAlign::End,
                },
                _ => TextAlign::Start,
            },
            ..TextOptions::default()
        };
        let text = TextBuffer::shaped(&runs, options, Some(width));
        self.shaped += 1;
        let looks = Rc::new(Looks::of(&says));
        let block = block.clone();
        let id = block.id;
        let laid = Laid {
            block,
            head,
            composed,
            text,
            looks,
        };
        self.laid.insert(id, laid);
    }

    /// Block `i` laid out, with those beside it, which are as high as the
    /// highest.
    fn laid(&mut self, doc: &Doc, i: usize) -> &Laid {
        let row = doc.row(i);
        let mut height = 0.0f32;
        for i in row.clone() {
            self.lay(doc, i);
            let block = doc.get(i);
            let (above, below) = room(block.kind);
            height = height.max(above + self.laid[&block.id].text.size().y + below);
        }
        for i in row.clone() {
            let height = if i == row.start { height } else { 0.0 };
            if self.heights[i] != height {
                self.heights[i] = height;
                self.stale = true;
            }
        }
        &self.laid[&doc.get(i).id]
    }

    /// Where what shows from `offset` is as a block and how far into it.
    pub fn anchor(&mut self, doc: &Doc, offset: f32) -> Anchor {
        let i = self.at(offset);
        Anchor {
            block: doc.get(i).id,
            into: offset - self.top(doc, i),
        }
    }

    /// Lays out what shows, `view` high, with `anchor` where it is, and what
    /// is near that; says where that then begins.
    pub fn settle(&mut self, doc: &Doc, anchor: Anchor, view: f32) -> f32 {
        let a = doc.index_of(anchor.block).unwrap_or(0);
        // Each time all that it took to be there is known, so that more may
        // be there, or less.
        for _ in 0..8 {
            let from = self.top(doc, a) + anchor.into;
            let mut i = doc.row(self.at(from - AHEAD)).start;
            let mut y = self.top(doc, i);
            while i < doc.len() && y < from + view + AHEAD {
                self.laid(doc, i);
                y += self.heights[i];
                i = doc.row(i).end;
            }
            if !self.stale {
                break;
            }
        }
        let from = self.top(doc, a) + anchor.into;
        if self.laid.len() > KEPT {
            let first = self.at(from - 3.0 * AHEAD);
            let last = doc.row(self.at(from + view + 3.0 * AHEAD)).end;
            let near = |id: &BlockId| {
                doc.index_of(*id)
                    .is_some_and(|i| (first..last).contains(&i))
            };
            self.laid.retain(|id, _| near(id));
        }
        from
    }

    /// Block `i` as it is laid out, and where what it says is.
    pub fn text(&mut self, doc: &Doc, i: usize) -> (TextBuffer, Vec2) {
        let text = self.laid(doc, i).text.clone();
        let kind = doc.get(i).kind;
        let (above, _) = room(kind);
        let x = self.across(doc, i).start + inset(kind);
        (text, Vec2::new(x, self.top(doc, i) + above))
    }

    /// Where what an item of a list begins with is: the room before its first
    /// line.
    pub fn marker(&mut self, doc: &Doc, i: usize) -> Option<Rect> {
        depth_of(doc.get(i).kind)?;
        let (text, at) = self.text(doc, i);
        let high = text.lines().first().map_or(0.0, |l| l.height);
        Some(Rect::new(at.x - INDENT, at.y, INDENT, high))
    }

    /// How block `i` is marked, as it is laid out.
    pub fn looks(&mut self, doc: &Doc, i: usize) -> Rc<Looks> {
        self.laid(doc, i).looks.clone()
    }

    /// The parts of block `i` there are between two of its places, in what
    /// its `text` is laid out as.
    pub fn shown(&mut self, doc: &Doc, i: usize, range: Range<usize>) -> Range<usize> {
        let l = self.laid(doc, i);
        l.shown(range.start)..l.shown(range.end)
    }

    /// What is being composed in block `i`, in what it is laid out as, and
    /// the part of that a word is being chosen for.
    pub fn composed(&mut self, doc: &Doc, i: usize) -> Option<(Range<usize>, Range<usize>)> {
        let (from, p, _) = self.laid(doc, i).composed.as_ref()?;
        let chosen = p.cursor.clone().unwrap_or(0..0);
        Some((
            *from..from + p.text.len(),
            from + chosen.start..from + chosen.end,
        ))
    }

    /// Where the cursor is drawn at `pos`: after what is composed there.
    pub fn caret(&mut self, doc: &Doc, pos: Pos, affinity: Affinity) -> Rect {
        let i = doc.index_of(pos.block).unwrap_or(0);
        let (text, at) = self.text(doc, i);
        let l = self.laid(doc, i);
        let shown = match &l.composed {
            Some((from, p, _)) if *from == pos.at => {
                from + p.cursor.as_ref().map_or(p.text.len(), |c| c.end)
            }
            _ => l.shown(pos.at),
        };
        let c = text.caret(shown, affinity, 0.0);
        let h = c.ascent + c.descent;
        Rect::new(at.x + c.x, at.y + c.baseline - c.ascent, 2.0, h)
    }

    /// The block nearest a point: of those beside one another, the one it is
    /// across from.
    pub fn near(&mut self, doc: &Doc, p: Vec2) -> usize {
        let row = doc.row(self.at(p.y));
        let mut cells = row.clone();
        let here = cells.find(|&i| p.x < self.across(doc, i).end);
        here.unwrap_or(row.end - 1)
    }

    /// The place nearest a point.
    pub fn hit(&mut self, doc: &Doc, p: Vec2) -> (Pos, Affinity) {
        let i = self.near(doc, p);
        self.hit_in(doc, i, p)
    }

    fn hit_in(&mut self, doc: &Doc, i: usize, p: Vec2) -> (Pos, Affinity) {
        let (text, at) = self.text(doc, i);
        let y = (p.y - at.y).clamp(0.0, (text.size().y - 1.0).max(0.0));
        let (hit, affinity) = text.hit((p.x - at.x, y));
        let pos = Pos {
            block: doc.get(i).id,
            at: self.laid(doc, i).own(hit),
        };
        (pos, affinity)
    }

    /// The word at a place.
    pub fn word(&mut self, doc: &Doc, pos: Pos, affinity: Affinity) -> (Pos, Pos) {
        let i = doc.index_of(pos.block).unwrap_or(0);
        let l = self.laid(doc, i);
        let word = l.text.word_at(l.shown(pos.at), affinity);
        let at = |at| Pos { at, ..pos };
        (at(l.own(word.start)), at(l.own(word.end)))
    }

    /// Where `motion` takes the cursor, into the block before or after where
    /// there is no more of the one it is in.
    pub fn go(
        &mut self,
        doc: &Doc,
        (pos, affinity): (Pos, Affinity),
        goal: Option<f32>,
        motion: Motion,
    ) -> (Pos, Affinity, Option<f32>) {
        let i = doc.index_of(pos.block).unwrap_or(0);
        let x = self.caret(doc, pos, affinity).x;
        let left = self.text(doc, i).1.x;
        let l = self.laid(doc, i);
        // Where Up and Down keep to is in the document, whatever it is in.
        let within = goal.map(|g| g - left);
        let to = l.text.motion(l.shown(pos.at), affinity, within, motion);
        let own = to.map(|(at, affinity, goal)| (l.own(at), affinity, goal.map(|g| g + left)));
        match own {
            // (A word further on from its last place is no further on.)
            Some((at, affinity, goal)) if at != pos.at => {
                return (Pos { at, ..pos }, affinity, goal);
            }
            Some((_, affinity, goal))
                if !matches!(motion, Motion::PreviousWord | Motion::NextWord) =>
            {
                return (pos, affinity, goal);
            }
            _ => {}
        }
        let back = matches!(motion, Motion::Previous | Motion::PreviousWord | Motion::Up);
        let vertical = matches!(motion, Motion::Up | Motion::Down);
        // Up and down, past those beside it.
        let here = if vertical { doc.row(i) } else { i..i + 1 };
        let next = match back {
            true => here.start.checked_sub(1),
            false => Some(here.end).filter(|&n| n < doc.len()),
        };
        let Some(n) = next else {
            // Up from the first line is to its beginning.
            let end = if back { doc.start_of(i) } else { doc.end_of(i) };
            return (end, Affinity::Downstream, goal.filter(|_| vertical));
        };
        if vertical {
            let goal = goal.unwrap_or(x);
            let y = self.top(doc, n);
            let n = self.near(doc, Vec2::new(goal, y));
            let (text, at) = self.text(doc, n);
            let y = if back { text.size().y - 1.0 } else { 0.0 };
            let (pos, affinity) = self.hit_in(doc, n, Vec2::new(goal, at.y + y.max(0.0)));
            return (pos, affinity, Some(goal));
        }
        let pos = if back { doc.end_of(n) } else { doc.start_of(n) };
        (pos, Affinity::Downstream, None)
    }
}
