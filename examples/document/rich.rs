//! Text parts of which are bold, a link and so on.

use std::ops::Range;
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Bold,
    Italic,
    Strike,
    Code,
}

/// All that a part of a text is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Marks {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    /// Where it leads, if it is a link.
    pub link: Option<Rc<str>>,
    /// It is a space where a line ended in the file it is of, and is written
    /// as such; it looks no other. Of where a line ends in the block, that it
    /// was written as spaces rather than as a sign.
    pub wrap: bool,
}

impl Marks {
    pub fn has(&self, mark: Mark) -> bool {
        match mark {
            Mark::Bold => self.bold,
            Mark::Italic => self.italic,
            Mark::Strike => self.strike,
            Mark::Code => self.code,
        }
    }

    pub fn set(&mut self, mark: Mark, on: bool) {
        *match mark {
            Mark::Bold => &mut self.bold,
            Mark::Italic => &mut self.italic,
            Mark::Strike => &mut self.strike,
            Mark::Code => &mut self.code,
        } = on;
    }
}

/// A text, and the runs it is made of: each has something in it, and is
/// marked otherwise than the one before it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Rich {
    text: String,
    /// Where each run ends, and how it is marked.
    runs: Vec<(usize, Marks)>,
}

impl From<&str> for Rich {
    fn from(text: &str) -> Self {
        Rich::marked(text, Marks::default())
    }
}

impl Rich {
    pub fn marked(text: &str, marks: Marks) -> Self {
        let mut r = Rich::default();
        r.push(text, &marks);
        r
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn len(&self) -> usize {
        self.text.len()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn runs(&self) -> impl Iterator<Item = (Range<usize>, &Marks)> {
        let starts = std::iter::once(0).chain(self.runs.iter().map(|r| r.0));
        let runs = starts.zip(&self.runs);
        runs.map(|(start, (end, marks))| (start..*end, marks))
    }

    pub fn push(&mut self, text: &str, marks: &Marks) {
        if text.is_empty() {
            return;
        }
        self.text.push_str(text);
        match self.runs.last_mut() {
            Some((end, m)) if m == marks => *end = self.text.len(),
            _ => self.runs.push((self.text.len(), marks.clone())),
        }
    }

    pub fn append(&mut self, other: &Rich) {
        for (range, marks) in other.runs() {
            self.push(&other.text[range], marks);
        }
    }

    pub fn slice(&self, range: Range<usize>) -> Rich {
        let mut out = Rich::default();
        for (run, marks) in self.runs() {
            let (start, end) = (run.start.max(range.start), run.end.min(range.end));
            if start < end {
                out.push(&self.text[start..end], marks);
            }
        }
        out
    }

    /// It with `with` where `range` is.
    pub fn replaced(&self, range: Range<usize>, with: &Rich) -> Rich {
        let mut out = self.slice(0..range.start);
        out.append(with);
        out.append(&self.slice(range.end..self.len()));
        out
    }

    /// It with what is in `range` marked as `f` does.
    pub fn with(&self, range: Range<usize>, f: impl Fn(&mut Marks)) -> Rich {
        let mut out = self.slice(0..range.start);
        let part = self.slice(range.clone());
        for (r, marks) in part.runs() {
            let mut marks = marks.clone();
            f(&mut marks);
            out.push(&part.text[r], &marks);
        }
        out.append(&self.slice(range.end..self.len()));
        out
    }

    /// Whether `f` holds of all that is in `range`.
    pub fn all(&self, range: Range<usize>, f: impl Fn(&Marks) -> bool) -> bool {
        self.slice(range).runs.iter().all(|(_, m)| f(m))
    }

    /// How the character at `at` is marked.
    pub fn at(&self, at: usize) -> Option<&Marks> {
        let i = self.runs.partition_point(|r| r.0 <= at);
        self.runs.get(i).map(|r| &r.1)
    }

    /// How what is typed at `at` is marked: as what is before it is. Code and
    /// links only go on in their midst, as there would be no way out of them
    /// at their end.
    pub fn typing(&self, at: usize) -> Marks {
        let before = at.checked_sub(1).and_then(|b| self.at(b));
        let after = self.at(at);
        let mut marks = before.or(after).cloned().unwrap_or_default();
        marks.wrap = false;
        let midst = before.zip(after);
        marks.code &= midst.is_some_and(|(a, b)| a.code && b.code);
        if !midst.is_some_and(|(a, b)| a.link == b.link) {
            marks.link = None;
        }
        marks
    }

    /// The link that `at` is in or at an end of, all of it.
    pub fn link(&self, at: usize) -> Option<(Range<usize>, Rc<str>)> {
        let before = at.checked_sub(1).and_then(|b| self.at(b));
        let link = [self.at(at), before]
            .into_iter()
            .find_map(|m| m?.link.clone())?;
        let mut whole: Option<Range<usize>> = None;
        for (run, marks) in self.runs() {
            if marks.link.as_ref() != Some(&link) {
                if whole.as_ref().is_some_and(|w| w.end >= at) {
                    break;
                }
                whole = None;
            } else {
                whole = Some(whole.map_or(run.start, |w| w.start)..run.end);
            }
        }
        whole.map(|w| (w, link))
    }

    #[cfg(test)]
    pub fn check(&self) {
        let ends: Vec<usize> = self.runs.iter().map(|r| r.0).collect();
        assert!(ends.windows(2).all(|w| w[0] < w[1]), "{self:?}");
        assert!(ends.iter().all(|&e| e > 0 && self.text.is_char_boundary(e)));
        assert_eq!(ends.last().copied().unwrap_or(0), self.len(), "{self:?}");
        assert!(self.runs.windows(2).all(|w| w[0].1 != w[1].1), "{self:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bold() -> Marks {
        Marks {
            bold: true,
            ..Marks::default()
        }
    }

    fn linked(to: &str) -> Marks {
        Marks {
            link: Some(to.into()),
            ..Marks::default()
        }
    }

    #[test]
    fn runs_alike_are_one() {
        let mut r = Rich::from("one ");
        r.push("two", &bold());
        r.push(" three", &bold());
        r.check();
        assert_eq!(r.runs.len(), 2);
        let r = r.with(0..r.len(), |m| m.bold = false);
        assert_eq!(r, Rich::from("one two three"));
        let r = r.with(4..7, |m| m.italic = true).replaced(4..7, &"".into());
        assert_eq!(r, Rich::from("one  three"));
        assert_eq!(Rich::from(""), Rich::default());
    }

    #[test]
    fn what_is_typed_goes_on_as_what_is_before_it() {
        let mut r = Rich::from("a");
        r.push("b", &bold());
        assert!(!r.typing(0).bold && !r.typing(1).bold && r.typing(2).bold);
        let r = Rich::marked("b", bold());
        assert!(r.typing(0).bold, "there is nothing before it");
        // Not at the ends of these.
        let code = Marks {
            code: true,
            ..bold()
        };
        for marks in [code, linked("x")] {
            let r = Rich::marked("ab", marks.clone());
            assert_eq!(r.typing(1), marks);
            for at in [0, 2] {
                let t = r.typing(at);
                assert!(!t.code && t.link.is_none(), "{at}");
                assert_eq!(t.bold, marks.bold);
            }
        }
        // Between two of them is at the ends of both.
        let mut r = Rich::marked("a", linked("x"));
        r.push("b", &linked("y"));
        assert_eq!(r.typing(1).link, None);
    }

    #[test]
    fn a_link_is_found_whole() {
        let mut r = Rich::from("in ");
        r.push("one ", &linked("x"));
        let mut both = linked("x");
        both.bold = true;
        r.push("two", &both);
        r.push("y", &linked("y"));
        r.push(" out ", &Marks::default());
        r.push("again", &linked("x"));
        for at in [3, 5, 7, 9] {
            assert_eq!(r.link(at), Some((3..10, "x".into())), "{at}");
        }
        assert_eq!(r.link(10), Some((10..11, "y".into())));
        assert_eq!(r.link(11), Some((10..11, "y".into())));
        assert_eq!(r.link(18), Some((16..21, "x".into())));
        assert_eq!(r.link(13), None);
        assert_eq!(r.link(1), None);
    }
}
