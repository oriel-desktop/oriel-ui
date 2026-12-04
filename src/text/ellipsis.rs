//! Text cut off with "…" where it does not fit its box.
//!
//! What was shaped stays as it is, and so do the offsets into it: only where
//! its lines are broken changes. The line that is cut is broken after what is
//! kept of its start and before what is kept of its end, and those are drawn
//! on one row with a "…", shaped on its own, for what is between them.

use std::ops::Range;

use parley::{Alignment, BaseDirection};

use super::buffer::free_before;
use super::{Buffer, Piece, Shaper, TextOptions};
use crate::style::Ellipsis;

/// The row that is cut off, the last there is; the rows before it are lines
/// as the text has them. What is kept of the end may be of another paragraph
/// than what is kept of the start.
#[derive(Clone)]
pub(super) struct Cut {
    /// Which row it is.
    pub row: usize,
    /// What is on it, from left to right.
    pub parts: Vec<Part>,
    pub top: f32,
    pub height: f32,
    pub baseline: f32,
    pub width: f32,
    /// It is written right to left.
    pub rtl: bool,
    /// What of the text the "…" stands for.
    pub hidden: Range<usize>,
}

#[derive(Clone)]
pub(super) struct Part {
    pub what: What,
    /// How far across it is from where its line has it.
    pub dx: f32,
}

#[derive(Clone, Copy)]
pub(super) enum What {
    /// A line of a paragraph: which, and which of its lines.
    Line(usize, usize),
    /// The "…", as run so many has it (`Buffer::dots`).
    Dots(usize),
}

/// What is kept or left out as one: a character as the user sees it, or all
/// of those a ligature is drawn for.
struct Unit {
    range: Range<usize>,
    width: f32,
    run: usize,
    paragraph: usize,
    newline: bool,
    blank: bool,
}

/// The units from line `line` of paragraph `first` on, as they are written.
/// Only so many as there is to choose from: with the end left out, no more
/// than come before a line break or are wider than `width`.
fn units(buffer: &Buffer, (first, line): (usize, usize), at: Ellipsis, width: f32) -> Vec<Unit> {
    let mut out: Vec<Unit> = Vec::new();
    let mut wide = 0.0;
    let paragraphs = buffer.paragraphs.iter().enumerate().skip(first);
    let lines = paragraphs.flat_map(|(i, p)| {
        let skip = if i == first { line } else { 0 };
        p.layout.lines().skip(skip).map(move |line| (i, p, line))
    });
    for (paragraph, p, line) in lines {
        let mut clusters: Vec<_> = line.runs().flat_map(|run| run.clusters()).collect();
        // A line's runs come in the order they are drawn.
        clusters.sort_by_key(|c| c.text_range().start);
        for c in clusters {
            let range = p.range.start + c.text_range().start..p.range.start + c.text_range().end;
            wide += c.advance();
            match out.last_mut() {
                Some(unit) if c.is_ligature_continuation() => {
                    unit.range.end = range.end;
                    unit.width += c.advance();
                }
                _ => out.push(Unit {
                    width: c.advance(),
                    run: c.style().brush,
                    paragraph,
                    newline: c.is_hard_line_break(),
                    blank: buffer.text[range.clone()].chars().all(char::is_whitespace),
                    range,
                }),
            }
        }
        if at == Ellipsis::End && (wide > width || out.last().is_some_and(|u| u.newline)) {
            break;
        }
    }
    out
}

/// How many units of the start and of the end fit in `room`, without the
/// blanks that would be beside the "…". Neither goes past a line break.
fn keep(units: &[Unit], at: Ellipsis, room: f32) -> (usize, usize) {
    let (mut left, mut right) = (0, 0);
    let (mut more_left, mut more_right) = (at != Ellipsis::Start, at != Ellipsis::End);
    let mut used = 0.0;
    let mut turn_left = true;
    while (more_left || more_right) && left + right < units.len() {
        let on_left = more_left && (turn_left || !more_right);
        let unit = match on_left {
            true => &units[left],
            false => &units[units.len() - 1 - right],
        };
        if unit.newline || used + unit.width > room {
            match on_left {
                true => more_left = false,
                false => more_right = false,
            }
            continue;
        }
        used += unit.width;
        match on_left {
            true => left += 1,
            false => right += 1,
        }
        turn_left = !on_left;
    }
    while left > 0 && units[left - 1].blank {
        left -= 1;
    }
    while right > 0 && units[units.len() - right].blank {
        right -= 1;
    }
    (left, right)
}

impl Buffer {
    /// Breaks paragraph `paragraph` again: its first `rows` lines as they
    /// were, then a line of each of `parts` that is not empty, whatever is
    /// in it. Says which lines those are.
    fn rebreak<const N: usize>(
        &mut self,
        paragraph: usize,
        rows: usize,
        width: f32,
        parts: [&[Unit]; N],
    ) -> [Option<What>; N] {
        let layout = &mut self.paragraphs[paragraph].layout;
        layout.set_alignment(self.cfg.alignment(), Default::default());
        let mut lines = layout.break_lines();
        lines.state_mut().set_layout_max_advance(width);
        lines.state_mut().set_line_max_advance(width);
        for _ in 0..rows {
            lines.break_next();
        }
        // With no room to be set in, a line is not moved or justified.
        lines.state_mut().set_line_max_advance(0.0);
        let mut next = rows;
        let text = &self.text;
        parts.map(|units| {
            let range = units.first()?.range.start..units.last()?.range.end;
            lines.break_next_with_length(text[range].chars().count() as u32)?;
            next += 1;
            Some(What::Line(paragraph, next - 1))
        })
    }
}

impl Shaper {
    /// Cuts row `row` of `buffer`, broken into lines `width` wide, off at
    /// `at`: breaks what is on it again into lines that are what is kept.
    pub(super) fn cut(&mut self, buffer: &mut Buffer, at: Ellipsis, row: usize, width: f32) -> Cut {
        let align = buffer.cfg.alignment();
        let (first, line) = buffer.line_at_row(row).unwrap_or_default();
        let begins = {
            let p = &buffer.paragraphs[first];
            let line = p.layout.get(line).map_or(0, |l| l.text_range().start);
            p.range.start + line
        };
        // Justified lines' blanks are wider than they are.
        if align == Alignment::Justify {
            for p in &mut buffer.paragraphs[first..] {
                p.layout.set_alignment(Alignment::Start, Default::default());
                p.layout.break_all_lines(Some(width));
            }
        }
        let mut units = units(buffer, (first, line), at, width);
        // The end of a text is the last there is to see of it.
        if at != Ellipsis::End {
            while units.pop_if(|u| u.newline).is_some() {}
        }

        // The "…" is in the font of what it is beside, which is only known
        // once its width is.
        let beside = |(left, right): (usize, usize)| match (left, right) {
            (0, 0) => None,
            (0, right) => Some(units[units.len() - right].run),
            (left, _) => Some(units[left - 1].run),
        };
        let nearest = match at {
            Ellipsis::Start => units.last(),
            Ellipsis::Middle | Ellipsis::End => units.first(),
        };
        let mut run = nearest.map_or(0, |u| u.run);
        let mut kept = keep(&units, at, width - self.dots(buffer, run));
        if let Some(other) = beside(kept).filter(|&other| other != run) {
            run = other;
            kept = keep(&units, at, width - self.dots(buffer, run));
        }
        // All there is fits, but for line breaks it ends with.
        if kept.0 + kept.1 == units.len() {
            kept = (units.len(), 0);
        }
        let (left, rest) = units.split_at(kept.0);
        let (hidden, right) = rest.split_at(rest.len() - kept.1);

        let last = right.first().map_or(first, |u| u.paragraph);
        let (left_line, right_line) = if last == first {
            // Nothing need be broken after what is kept.
            let hidden = if right.is_empty() { &[] } else { hidden };
            let [left, _, right] = buffer.rebreak(first, line, width, [left, hidden, right]);
            (left, right)
        } else {
            let [left] = buffer.rebreak(first, line, width, [left]);
            let own = hidden.partition_point(|u| u.paragraph < last);
            let [_, right] = buffer.rebreak(last, 0, width, [&hidden[own..], right]);
            (left, right)
        };

        let parts = [left_line, Some(What::Dots(run)), right_line];
        let mut parts: Vec<What> = parts.into_iter().flatten().collect();
        // It goes the way what begins it does.
        let of = if left.is_empty() { last } else { first };
        let rtl = buffer.paragraphs[of].layout.is_rtl();
        if rtl {
            parts.reverse();
        }
        let metrics = |what| *buffer.line(what).metrics();
        let wide = parts.iter().map(|&what| metrics(what).advance).sum::<f32>();
        // What has no room goes out of the box where its writing ends.
        let spare = width - wide;
        let mut x = match spare > 0.0 {
            true => spare * free_before(align, rtl),
            false => spare * free_before(Alignment::Start, rtl),
        };
        // As high as what is on it, on one baseline.
        let (mut over, mut under) = (0.0_f32, 0.0_f32);
        let parts = parts.into_iter().map(|what| {
            let m = metrics(what);
            over = over.max(m.baseline - m.block_min_coord);
            under = under.max(m.block_max_coord - m.baseline);
            let dx = x - (m.offset + m.inline_min_coord);
            x += m.advance;
            Part { what, dx }
        });
        let parts = parts.collect();
        let top = buffer.paragraphs[first].line_top(line);
        Cut {
            row,
            parts,
            top,
            height: over + under,
            baseline: top + over,
            width: wide,
            rtl,
            hidden: left.last().map_or(begins, |u| u.range.end)
                ..right.first().map_or(buffer.text.len(), |u| u.range.start),
        }
    }

    /// Shapes the "…" run `run` of the buffer would have, unless it was,
    /// and says how wide it is.
    fn dots(&mut self, buffer: &mut Buffer, run: usize) -> f32 {
        let dots = buffer.dots.entry(run).or_insert_with(|| {
            // After nothing in the first run's font, which every line is at
            // least as high as.
            let piece = |run: usize, range| Piece {
                range,
                font: buffer.runs[run].font.clone(),
                run,
            };
            let pieces = [piece(0, 0..0), piece(run, 0..DOTS.len())];
            let options = TextOptions {
                wrap: false,
                ..buffer.cfg
            };
            let mut dots = self.shape(
                DOTS,
                0..DOTS.len(),
                &pieces,
                &[],
                options,
                BaseDirection::Auto,
            );
            dots.break_all_lines(None);
            dots
        });
        dots.width()
    }
}

/// What shows for what is cut off.
pub(super) const DOTS: &str = "…";

#[cfg(test)]
mod tests {
    use super::*;

    /// Each character of `text` a unit, as wide as ten pixels.
    fn of(text: &str) -> Vec<Unit> {
        let unit = |(i, c): (usize, char)| Unit {
            range: i..i + c.len_utf8(),
            width: 10.0,
            run: 0,
            paragraph: 0,
            newline: c == '\n',
            blank: c.is_whitespace(),
        };
        text.char_indices().map(unit).collect()
    }

    #[test]
    fn what_fits_is_kept() {
        use Ellipsis::*;
        let kept = |text, at, room| keep(&of(text), at, room);
        assert_eq!(kept("abcdef", End, 35.0), (3, 0));
        assert_eq!(kept("abcdef", Start, 35.0), (0, 3));
        assert_eq!(kept("abcdef", Middle, 35.0), (2, 1));
        assert_eq!(kept("abcdef", Middle, 45.0), (2, 2));
        for at in [Start, Middle, End] {
            assert_eq!(kept("abcdef", at, -5.0), (0, 0), "{at:?}");
            assert_eq!(kept("", at, 50.0), (0, 0), "{at:?}");
        }
    }

    #[test]
    fn blanks_beside_the_dots_are_not() {
        use Ellipsis::*;
        assert_eq!(keep(&of("ab  ef"), End, 45.0), (2, 0));
        assert_eq!(keep(&of("ab  ef"), Start, 45.0), (0, 2));
        assert_eq!(keep(&of("ab    ef"), Middle, 60.0), (2, 2));
    }

    #[test]
    fn neither_end_goes_past_a_line_break() {
        use Ellipsis::*;
        assert_eq!(keep(&of("ab\ncdef"), End, 60.0), (2, 0));
        assert_eq!(keep(&of("abcd\nef"), Start, 60.0), (0, 2));
        // What one does not take, the other may.
        assert_eq!(keep(&of("a\nbcdef"), Middle, 60.0), (1, 5));
    }
}
