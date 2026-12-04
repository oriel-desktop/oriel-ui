//! A text as it is laid out: where its lines are, what is at a point of it,
//! and where a cursor is and goes.
//!
//! Each paragraph (what is up to a `\n`, and that) is a layout of its own,
//! which is what has a direction: it is set the way its own writing goes.
//! Offsets are into the whole text everywhere but in a paragraph's layout.

use std::ops::Range;

use parley::editing::{Cursor, Selection};
use parley::{Affinity, Alignment, BreakReason, Cluster, Layout, Line, PositionedLayoutItem};
use rustc_hash::FxHashMap;

use super::ellipsis::{Cut, DOTS, What};
use super::{InlineBox, Motion, Piece, TextOptions};
use crate::geom::Rect;

/// However far down a buffer goes (`Buffer::shown_in`).
pub(super) const ALL: Range<f32> = f32::NEG_INFINITY..f32::INFINITY;

/// An inline box positioned within a laid-out `TextBuffer`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedInlineBox {
    pub id: u64,
    /// Byte offset of its `\u{FFFC}` placeholder in the buffer's text.
    pub index: usize,
    pub rect: Rect,
    /// Baseline Y coordinate in buffer coordinates.
    pub baseline: f32,
    pub row: usize,
}

/// Metrics of one laid-out visual line in a `TextBuffer`.
#[derive(Debug, Clone, PartialEq)]
pub struct LineMetrics {
    pub row: usize,
    pub range: Range<usize>,
    pub top: f32,
    pub height: f32,
    pub baseline: f32,
    pub ascent: f32,
    pub descent: f32,
    pub ink_x: f32,
    pub ink_w: f32,
    pub explicit_break: bool,
}

/// A glyph-hugging rectangle covering part of one visual line, excluding leading.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InkRect {
    pub rect: Rect,
    pub baseline: f32,
    pub descent: f32,
    pub row: usize,
}

/// Detailed caret placement and line metrics at a byte offset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaretMetrics {
    pub x: f32,
    pub top: f32,
    pub height: f32,
    pub baseline: f32,
    pub ascent: f32,
    pub descent: f32,
    pub row: usize,
}

/// Shaped rich text ready to be broken into lines at any width.
#[derive(Clone)]
pub struct Buffer {
    pub(super) text: String,
    /// Each run whole, in order: a run's place here is its number.
    pub(super) runs: Vec<Piece>,
    /// Inline boxes in byte-offset order: `(byte_index, spec)`.
    pub(super) boxes: Vec<(usize, InlineBox)>,
    pub(super) cfg: TextOptions,
    /// There is always one, if only an empty one.
    pub(super) paragraphs: Vec<Paragraph>,
    /// What is cut off at `width`, if it does not fit.
    pub(super) cut: Option<Cut>,
    /// The "…" as each run that was asked has it.
    pub(super) dots: FxHashMap<usize, Layout<usize>>,
    pub(super) width: Option<f32>,
}

#[derive(Clone)]
pub(super) struct Paragraph {
    /// Where it is in the text, with the line break it ends with.
    pub range: Range<usize>,
    pub layout: Layout<usize>,
    /// How many of the layout's lines are its own. After a line break the
    /// layout has an empty line, which is the next paragraph's, if there is
    /// one, to show; the last paragraph's is where the text goes on.
    pub lines: usize,
    /// Where its layout is in the buffer.
    top: f32,
    dx: f32,
}

impl Paragraph {
    pub fn new(range: Range<usize>, layout: Layout<usize>) -> Self {
        Self {
            range,
            layout,
            lines: 0,
            top: 0.0,
            dx: 0.0,
        }
    }

    fn own_lines(&self) -> impl Iterator<Item = Line<'_, usize>> {
        self.layout.lines().take(self.lines)
    }

    /// Where line `line` of it begins in the buffer.
    pub fn line_top(&self, line: usize) -> f32 {
        let above = self.layout.lines().take(line);
        self.top + above.map(|l| l.metrics().line_height).sum::<f32>()
    }

    /// The cursor nearest a point of the buffer, on one of its own lines.
    fn cursor_at(&self, x: f32, y: f32) -> Cursor {
        let end = self.own_lines().last();
        let end = end.map_or(0.0, |l| l.metrics().block_max_coord.next_down());
        let (x, y) = (x - self.dx, (y - self.top).min(end));
        match Cluster::from_point(&self.layout, x, y) {
            // On the line break of a line written right to left: not after
            // it, which is on the next line.
            Some((c, _)) if c.is_rtl() && c.is_hard_line_break() => {
                Cursor::from_byte_index(&self.layout, c.text_range().start, DOWN)
            }
            _ => Cursor::from_point(&self.layout, x, y),
        }
    }

    /// Which line `cursor` is on, and its x in the layout.
    fn line_of(&self, cursor: Cursor) -> (usize, f32) {
        let at = cursor.geometry(&self.layout, 0.0);
        let middle = ((at.y0 + at.y1) * 0.5) as f32;
        let below = |l: &Line<'_, usize>| middle < l.metrics().block_max_coord;
        let line = self.own_lines().position(|l| below(&l));
        (line.unwrap_or(self.lines.saturating_sub(1)), at.x0 as f32)
    }
}

/// A line as it is shown: all of a row, or a part of the row that is cut off.
pub(super) struct Shown<'a> {
    pub line: Line<'a, usize>,
    /// What the line's offsets are into, and where that is in the text.
    pub text: &'a str,
    start: usize,
    pub row: usize,
    /// Where it is from where its layout has it.
    pub dx: f32,
    pub dy: f32,
    /// Where its row is.
    pub top: f32,
    pub height: f32,
    pub baseline: f32,
    /// What it is of is written right to left.
    rtl: bool,
    /// It is the "…", and what of the text that stands for.
    pub hidden: Option<&'a Range<usize>>,
}

impl<'a> Shown<'a> {
    /// What is on it but the line break it ends with, from left to right:
    /// each where it begins and how wide it is.
    pub fn clusters(&self) -> impl Iterator<Item = (f32, f32, Cluster<'a, usize>)> + use<'a> {
        let m = self.line.metrics();
        let mut x = m.offset + m.inline_min_coord + self.dx;
        let clusters = self.line.runs().flat_map(|run| run.visual_clusters());
        clusters.filter(|c| !c.is_hard_line_break()).map(move |c| {
            let (at, w) = (x, c.advance());
            x += w;
            (at, w, c)
        })
    }

    /// Where in the text one of its clusters is; the "…" is where all it
    /// stands for is.
    pub fn range(&self, cluster: &Cluster<'a, usize>) -> Range<usize> {
        match self.hidden {
            Some(hidden) => hidden.clone(),
            None => {
                let range = cluster.text_range();
                self.start + range.start..self.start + range.end
            }
        }
    }
}

impl Buffer {
    /// Breaks the paragraphs into lines for `width` (None: as wide as they
    /// are) and puts them one under another; says how big that is.
    pub(super) fn break_lines(&mut self, width: Option<f32>) -> (f32, f32) {
        let align = self.cfg.alignment();
        self.width = width;
        self.cut = None;
        let last = self.paragraphs.len() - 1;
        let mut height = 0.0_f64;
        for (i, p) in self.paragraphs.iter_mut().enumerate() {
            p.layout.set_alignment(align, Default::default());
            p.layout.break_all_lines(width);
            p.lines = p.layout.len() - usize::from(i < last);
            p.top = height as f32;
            let own = p.own_lines().map(|l| l.metrics().line_height as f64);
            height += own.sum::<f64>();
        }
        let layouts = || self.paragraphs.iter().map(|p| &p.layout);
        let inked = layouts().map(|l| l.width()).fold(0.0, f32::max);
        let wide = match width {
            Some(_) => inked,
            None => layouts().map(|l| l.full_width()).fold(0.0, f32::max),
        };
        // Given no width, each is aligned in its own: they are in the widest's.
        for p in &mut self.paragraphs {
            let spare = match width {
                Some(_) => 0.0,
                None => inked - p.layout.width(),
            };
            p.dx = spare * free_before(align, p.layout.is_rtl());
        }
        (wide, height as f32)
    }

    /// The paragraph and its line that row `row` is.
    pub(super) fn line_at_row(&self, row: usize) -> Option<(usize, usize)> {
        let mut line = row;
        for (i, p) in self.paragraphs.iter().enumerate() {
            match line.checked_sub(p.lines) {
                None => return Some((i, line)),
                Some(rest) => line = rest,
            }
        }
        None
    }

    pub(super) fn rows(&self) -> usize {
        self.paragraphs.iter().map(|p| p.lines).sum()
    }

    /// The paragraph a cursor at `offset` is in.
    fn paragraph_at(&self, offset: usize) -> usize {
        let after = self.paragraphs.partition_point(|p| p.range.start <= offset);
        after.saturating_sub(1)
    }

    pub(super) fn line(&self, what: What) -> Line<'_, usize> {
        let line = match what {
            What::Line(p, i) => self.paragraphs[p].layout.get(i),
            What::Dots(run) => self.dots[&run].get(0),
        };
        line.expect("a cut is made of the lines there are")
    }

    /// The size of its largest font, which its ink may go out of its rows by.
    pub fn largest(&self) -> f32 {
        self.runs.iter().fold(0.0, |m, r| m.max(r.font.size))
    }

    /// What is shown of the text as it is laid out, row by row and each row
    /// from left to right.
    pub(super) fn shown(&self) -> impl Iterator<Item = Shown<'_>> {
        self.shown_in(ALL)
    }

    /// What is shown of it on the rows that are, if only in part, in `y`.
    pub(super) fn shown_in(&self, y: Range<f32>) -> impl Iterator<Item = Shown<'_>> {
        let whole = self.cut.as_ref().map_or(usize::MAX, |cut| cut.row);
        // The paragraphs are one under another: those above and below are
        // passed over without a look at their lines.
        let first = self.paragraphs.partition_point(|p| p.top <= y.start);
        let (above, rest) = self.paragraphs.split_at(first.saturating_sub(1));
        let above: usize = above.iter().map(|p| p.lines).sum();
        let lines = rest.iter().take_while(move |p| p.top < y.end);
        let lines = lines.flat_map(|p| p.own_lines().map(move |line| (p, line)));
        let lines = lines.take(whole.saturating_sub(above)).enumerate();
        let rows = lines.map(move |(i, (p, line))| {
            let row = above + i;
            let m = line.metrics();
            Shown {
                line,
                text: &self.text[p.range.clone()],
                start: p.range.start,
                row,
                dx: p.dx,
                dy: p.top,
                top: p.top + m.block_min_coord,
                height: m.line_height,
                baseline: p.top + m.baseline,
                rtl: p.layout.is_rtl(),
                hidden: None,
            }
        });
        rows.chain(self.cut.iter().flat_map(|cut| self.cut_row(cut)))
            .filter(move |s| s.top < y.end && s.top + s.height > y.start)
    }

    /// The parts of the row that is cut off.
    pub(super) fn cut_row<'a>(&'a self, cut: &'a Cut) -> impl Iterator<Item = Shown<'a>> {
        cut.parts.iter().map(|part| {
            let line = self.line(part.what);
            let (text, start) = match part.what {
                What::Line(p, _) => {
                    let range = self.paragraphs[p].range.clone();
                    (&self.text[range.clone()], range.start)
                }
                What::Dots(_) => (DOTS, 0),
            };
            Shown {
                dy: cut.baseline - line.metrics().baseline,
                line,
                text,
                start,
                row: cut.row,
                dx: part.dx,
                top: cut.top,
                height: cut.height,
                baseline: cut.baseline,
                rtl: cut.rtl,
                hidden: matches!(part.what, What::Dots(_)).then_some(&cut.hidden),
            }
        })
    }

    /// Nearest byte offset and cursor affinity in the laid-out text to `(x, y)`.
    pub fn hit(&self, x: f32, y: f32) -> (usize, Affinity) {
        if y < 0.0 {
            return (0, Affinity::Downstream);
        }
        let x = x.max(0.0);
        if let Some(cut) = self.cut.as_ref().filter(|cut| y >= cut.top) {
            return self.hit_cut(cut, x);
        }
        let below = self.paragraphs.partition_point(|p| p.top <= y);
        let p = &self.paragraphs[below.saturating_sub(1)];
        let c = p.cursor_at(x, y);
        (p.range.start + c.index(), c.affinity())
    }

    /// The offset nearest `x` on the row that is cut off, and which side of
    /// it `x` is. Past the middle of the "…" is after all it stands for.
    fn hit_cut(&self, cut: &Cut, x: f32) -> (usize, Affinity) {
        let mut nearest = (cut.hidden.start, DOWN);
        for part in self.cut_row(cut) {
            for (at, w, c) in part.clusters() {
                let range = part.range(&c);
                let rtl = match part.hidden {
                    Some(_) => cut.rtl,
                    None => c.is_rtl(),
                };
                let before = (x < at + w / 2.0) != rtl;
                nearest = match before {
                    true => (range.start, DOWN),
                    false => (range.end, Affinity::Upstream),
                };
                if x < at + w {
                    return nearest;
                }
            }
        }
        nearest
    }

    /// The word (or run of spaces, or punctuation) that is at `offset`, on
    /// the side of it `affinity` says, as `hit` gives them of a point: the
    /// one that point is on. At the end of a line it is the line's last
    /// word. A line break is never one, so on an empty line it is nothing.
    pub fn word_at(&self, offset: usize, affinity: Affinity) -> Range<usize> {
        let p = &self.paragraphs[self.paragraph_at(offset)];
        let at = Cursor::from_byte_index(&p.layout, offset - p.range.start, affinity);
        let [before, after] = at.logical_clusters(&p.layout);
        let sides = match affinity {
            Affinity::Upstream => [before, after],
            Affinity::Downstream => [after, before],
        };
        let word = |c: &Cluster<'_, usize>| !c.is_hard_line_break();
        let Some(on) = sides.into_iter().flatten().find(word) else {
            return offset..offset;
        };
        let mut first = on;
        while !first.is_word_boundary()
            && let Some(c) = first.previous_logical()
        {
            first = c;
        }
        let mut last = on;
        while let Some(c) = last.next_logical()
            && !c.is_word_boundary()
        {
            last = c;
        }
        p.range.start + first.text_range().start..p.range.start + last.text_range().end
    }

    /// Where a cursor at `offset` sits in laid-out text: `(x, line_top, line_height)`.
    /// On an empty line with no box width, `x` falls back to `empty_x`.
    pub fn caret(
        &self,
        offset: usize,
        affinity: Affinity,
        line_height: f32,
        empty_x: f32,
    ) -> (f32, f32, f32) {
        let cm = self.caret_metrics(offset, affinity, line_height, empty_x);
        (cm.x, cm.top, cm.height)
    }

    /// Detailed caret geometry and baseline metrics at `offset`.
    pub fn caret_metrics(
        &self,
        offset: usize,
        affinity: Affinity,
        line_height: f32,
        empty_x: f32,
    ) -> CaretMetrics {
        let pi = self.paragraph_at(offset);
        let p = &self.paragraphs[pi];
        let above: usize = self.paragraphs[..pi].iter().map(|p| p.lines).sum();
        let cursor = Cursor::from_byte_index(&p.layout, offset - p.range.start, affinity);
        let (line_idx, x) = p.line_of(cursor);
        let Some(line) = p.layout.get(line_idx) else {
            let ascent = line_height * 0.8;
            return CaretMetrics {
                x: empty_x,
                top: p.top,
                height: line_height,
                baseline: p.top + ascent,
                ascent,
                descent: line_height - ascent,
                row: above,
            };
        };
        let mut clusters = line.runs().flat_map(|r| r.visual_clusters());
        let empty = clusters.all(|c| c.is_hard_line_break());
        let x = match self.width {
            None if empty => empty_x,
            _ => p.dx + x,
        };
        let m = line.metrics();
        let ascent = (m.baseline - m.content_block_min_coord).max(0.0);
        let descent = (m.content_block_max_coord - m.baseline).max(0.0);
        CaretMetrics {
            x,
            top: p.top + m.block_min_coord,
            height: m.line_height,
            baseline: p.top + m.baseline,
            ascent,
            descent,
            row: above + line_idx,
        }
    }

    /// Positioned inline boxes across all visible lines of the laid-out buffer.
    pub fn inline_boxes(&self) -> Vec<PlacedInlineBox> {
        let mut out = Vec::new();
        for s in self.shown() {
            if s.hidden.is_some() {
                continue;
            }
            for item in s.line.items() {
                let PositionedLayoutItem::InlineBox(ib) = item else {
                    continue;
                };
                let Some(&(index, spec)) = self.boxes.get(ib.id as usize) else {
                    continue;
                };
                let top = s.dy + ib.y;
                let base_offset = ib.baseline.unwrap_or(ib.height);
                out.push(PlacedInlineBox {
                    id: spec.id,
                    index,
                    rect: Rect {
                        x: s.dx + ib.x,
                        y: top,
                        w: ib.width,
                        h: ib.height,
                    },
                    baseline: top + base_offset,
                    row: s.row,
                });
            }
        }
        out
    }

    /// Metrics of each visible visual row in the laid-out buffer.
    pub fn line_metrics(&self) -> Vec<LineMetrics> {
        let mut rows: Vec<LineMetrics> = Vec::new();
        for s in self.shown() {
            let m = s.line.metrics();
            let lr = s.line.text_range();
            let range = match s.hidden {
                Some(h) => h.clone(),
                None => s.start + lr.start..s.start + lr.end,
            };
            let ascent = (m.baseline - m.content_block_min_coord).max(0.0);
            let descent = (m.content_block_max_coord - m.baseline).max(0.0);
            let ink_x = m.offset + m.inline_min_coord + s.dx;
            let ink_w = (m.advance - m.hanging_advance).max(0.0);
            let explicit_break =
                s.hidden.is_none() && s.line.break_reason() == BreakReason::Explicit;
            match rows.last_mut() {
                Some(prev) if prev.row == s.row => {
                    let right = (prev.ink_x + prev.ink_w).max(ink_x + ink_w);
                    prev.ink_x = prev.ink_x.min(ink_x);
                    prev.ink_w = right - prev.ink_x;
                    prev.range.start = prev.range.start.min(range.start);
                    prev.range.end = prev.range.end.max(range.end);
                    prev.ascent = prev.ascent.max(ascent);
                    prev.descent = prev.descent.max(descent);
                }
                _ => rows.push(LineMetrics {
                    row: s.row,
                    range,
                    top: s.top,
                    height: s.height,
                    baseline: s.baseline,
                    ascent,
                    descent,
                    ink_x,
                    ink_w,
                    explicit_break,
                }),
            }
        }
        rows
    }

    /// Glyph-hugging rectangles covering byte `range`, sized vertically to each
    /// line's typographic ascent and descent rather than full line-height leading.
    pub fn ink_rects(&self, range: Range<usize>) -> Vec<InkRect> {
        if range.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<InkRect> = Vec::new();
        for s in self.shown() {
            let m = s.line.metrics();
            let ascent = (m.baseline - m.content_block_min_coord).max(0.0);
            let descent = (m.content_block_max_coord - m.baseline).max(0.0);
            let ink_top = (s.baseline - ascent).max(s.top);
            let ink_h = (ascent + descent)
                .max(1.0)
                .min(s.height.max(ascent + descent));
            let mut push = |x: f32, w: f32| match out.last_mut() {
                Some(r) if r.row == s.row && (r.rect.x + r.rect.w - x).abs() < 0.01 => {
                    r.rect.w += w;
                }
                _ => out.push(InkRect {
                    rect: Rect {
                        x,
                        y: ink_top,
                        w,
                        h: ink_h,
                    },
                    baseline: s.baseline,
                    descent,
                    row: s.row,
                }),
            };
            for (x, w, c) in s.clusters() {
                let at = s.range(&c);
                let selected = match s.hidden {
                    Some(_) => range.start < at.end && at.start < range.end,
                    None => range.contains(&at.start),
                };
                if selected && w > 0.0 {
                    push(x, w);
                }
            }
        }
        out
    }

    /// Rectangles `[x, y, width, height]` covering byte `range` of the laid-out text.
    /// Hard line breaks (`\n`) inside `range` receive a narrow trailing block so
    /// selections visibly include the newline and empty lines.
    pub fn selection_spans(&self, range: Range<usize>) -> Vec<[f32; 4]> {
        if range.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<[f32; 4]> = Vec::new();
        for s in self.shown() {
            // A stretch that goes on with the one before it is one with it,
            // whichever parts of the row they are in.
            let mut push = |x: f32, w: f32| match out.last_mut() {
                Some(r) if r[1] == s.top && (r[0] + r[2] - x).abs() < 0.01 => r[2] += w,
                _ => out.push([x, s.top, w, s.height]),
            };
            let mut ends: Option<(f32, f32)> = None;
            for (x, w, c) in s.clusters() {
                let (left, _) = ends.unwrap_or((x, x));
                ends = Some((left, x + w));
                let at = s.range(&c);
                let selected = match s.hidden {
                    Some(_) => range.start < at.end && at.start < range.end,
                    None => range.contains(&at.start),
                };
                if selected && w > 0.0 {
                    push(x, w);
                }
            }

            // Explicit `\n` at the end of this line: draw a narrow indicator when inside `range`.
            let cut = self.cut.as_ref().is_some_and(|cut| cut.row == s.row);
            if !cut
                && s.line.break_reason() == BreakReason::Explicit
                && let Some(newline) = (s.start + s.line.text_range().end).checked_sub(1)
                && range.contains(&newline)
            {
                let w = (s.height / 4.0).round().max(1.0);
                let x = match ends {
                    Some((left, _)) if s.rtl => left - w,
                    Some((_, right)) => right,
                    // Where its alignment puts what is typed there.
                    None if self.width.is_some() => {
                        let before = if s.rtl { w } else { 0.0 };
                        (s.line.metrics().offset - before).max(0.0)
                    }
                    None => 0.0,
                };
                out.push([x, s.top, w, s.height]);
            }
        }
        out
    }

    /// Where `motion` takes `(offset, affinity)`, if anywhere; `goal_x` is
    /// the horizontal coordinate that moving up and down aims for.
    pub fn motion(
        &self,
        offset: usize,
        affinity: Affinity,
        goal_x: Option<f32>,
        motion: Motion,
    ) -> Option<(usize, Affinity, Option<f32>)> {
        let i = self.paragraph_at(offset);
        let p = &self.paragraphs[i];
        let layout = &p.layout;
        let cur = Cursor::from_byte_index(layout, offset - p.range.start, affinity);
        let to = match motion {
            Motion::Previous | Motion::Next => {
                let step = |c: Cursor| match motion {
                    Motion::Previous => c.previous_visual(layout),
                    _ => c.next_visual(layout),
                };
                let mut next = step(cur);
                // Only to the other side of where it is: that is no move.
                if next != cur && next.index() == cur.index() {
                    next = step(next);
                }
                if next.index() == cur.index() {
                    let forward = (motion == Motion::Next) != layout.is_rtl();
                    return self.beside(i, forward).map(|(at, aff)| (at, aff, None));
                }
                next
            }
            Motion::PreviousWord => return Some((self.word_before(i, cur), DOWN, None)),
            Motion::NextWord => return Some((self.word_after(i, cur), DOWN, None)),
            Motion::Home => Selection::from(cur).line_start(layout, false).focus(),
            Motion::End => Selection::from(cur).line_end(layout, false).focus(),
            Motion::Up | Motion::Down => {
                let (line, x) = p.line_of(cur);
                let goal = goal_x.unwrap_or(p.dx + x);
                let above: usize = self.paragraphs[..i].iter().map(|p| p.lines).sum();
                let row = match motion {
                    Motion::Up => (above + line).checked_sub(1)?,
                    _ => above + line + 1,
                };
                let (i, line) = self.line_at_row(row)?;
                let p = &self.paragraphs[i];
                let m = *p.layout.get(line)?.metrics();
                let middle = (m.block_min_coord + m.block_max_coord) * 0.5;
                let next = p.cursor_at(goal, p.top + middle);
                return Some((p.range.start + next.index(), next.affinity(), Some(goal)));
            }
        };
        // (After its line break is where the next paragraph begins.)
        Some((p.range.start + to.index(), to.affinity(), None))
    }

    /// The start of the paragraph after paragraph `i`, or the end of the one
    /// before it: where a cursor that cannot go on in it goes.
    fn beside(&self, i: usize, after: bool) -> Option<(usize, Affinity)> {
        if after {
            return Some((self.paragraphs.get(i + 1)?.range.start, DOWN));
        }
        let p = &self.paragraphs[i.checked_sub(1)?];
        let end = Cluster::from_byte_index(&p.layout, p.range.len() - 1)?;
        Some((p.range.start + end.text_range().start, DOWN))
    }

    /// Where the word `cur` of paragraph `i` is in or after begins.
    fn word_before(&self, i: usize, cur: Cursor) -> usize {
        let mut from = cur;
        for (n, p) in self.paragraphs[..=i].iter().enumerate().rev() {
            if n < i {
                from = Cursor::from_byte_index(&p.layout, p.range.len(), Affinity::Upstream);
            }
            let to = from.previous_logical_word(&p.layout).index();
            let rest = &self.text[p.range.start + to..];
            let blank = rest.chars().next().is_none_or(char::is_whitespace);
            if (to < from.index() && !blank) || n == 0 {
                return p.range.start + to;
            }
        }
        0
    }

    /// Where the word after the one `cur` of paragraph `i` is in begins.
    fn word_after(&self, i: usize, cur: Cursor) -> usize {
        let p = &self.paragraphs[i];
        let to = p.range.start + cur.next_logical_word(&p.layout).index();
        if to < p.range.end {
            return to;
        }
        let rest = &self.text[to..];
        to + rest
            .find(|c: char| !c.is_whitespace())
            .unwrap_or(rest.len())
    }
}

/// How much of the room a line does not take is before it, set as `align`
/// in writing that goes right to left or not.
pub(super) fn free_before(align: Alignment, rtl: bool) -> f32 {
    match align {
        Alignment::Center => 0.5,
        Alignment::Left => 0.0,
        Alignment::Right => 1.0,
        Alignment::End => f32::from(!rtl),
        Alignment::Start | Alignment::Justify => f32::from(rtl),
    }
}

const DOWN: Affinity = Affinity::Downstream;
