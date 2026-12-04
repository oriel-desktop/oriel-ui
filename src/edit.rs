//! The editing core one-line and multiline inputs share: where the cursor
//! and the selection are, what the input method is composing, and what can
//! be undone. The text itself is the app's; this keeps only what goes with
//! it, by byte offsets into it.
//!
//! Pasted and committed text has its `\r\n`s and `\r`s normalized to `\n`.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use crate::input::Surrounding;
use crate::text::Affinity;

/// What the input method is composing, shown at the cursor until committed.
#[derive(Debug, Clone, PartialEq)]
pub struct Preedit {
    pub text: String,
    /// Where its own cursor is in it (byte offsets), if it shows one: a
    /// place, or with something in it the part of the text being chosen a
    /// word for, which is shown as what is selected is.
    pub cursor: Option<Range<usize>>,
}

#[derive(Debug, Clone, PartialEq)]
struct Snapshot {
    text: String,
    cursor: usize,
    anchor: usize,
}

/// How many edits can be undone.
const UNDO_LIMIT: usize = 100;

#[derive(Debug, Default)]
pub struct EditState {
    pub cursor: usize,
    /// The other end of the selection; the same as `cursor` when nothing is selected.
    pub anchor: usize,
    /// Which side of a soft wrap or BiDi boundary the cursor is attached to.
    pub affinity: Affinity,
    pub preedit: Option<Preedit>,
    /// Where up and down aim for, kept while moving up and down.
    pub goal_x: Option<f32>,
    /// How far a one-line input's text is scrolled left to show the cursor.
    pub scroll_x: f32,
    /// Where the cursor was last drawn, in logical pixels of the window, for the input method.
    pub caret: Option<[f32; 4]>,
    /// The text the last edit handed the program: when the value comes back
    /// as that, the cursor stays where the edit left it; as anything else,
    /// the program changed it, and the cursor goes to the end.
    pub sent: Option<String>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// The last edit was typing, which the next one joins as one undo step.
    typing: bool,
    /// The last edit took text out for what is composed to be put there:
    /// what is written next joins it even where a word ended.
    over: bool,
}

impl EditState {
    pub fn range(&self) -> Range<usize> {
        self.cursor.min(self.anchor)..self.cursor.max(self.anchor)
    }

    pub fn has_selection(&self) -> bool {
        self.cursor != self.anchor
    }

    /// Keeps the offsets on `text` after the app changed it.
    pub fn clamp(&mut self, text: &str) {
        self.cursor = floor_boundary(text, self.cursor);
        self.anchor = floor_boundary(text, self.anchor);
    }

    /// The input's value became `text`.
    pub fn value_changed(&mut self, text: &str) {
        if self.sent.take().as_deref() == Some(text) {
            self.clamp(text);
        } else {
            self.move_to(text.len(), false);
            self.goal_x = None;
        }
    }

    /// Puts the cursor at `at`, keeping the selection's other end if `extend`.
    pub fn move_to(&mut self, at: usize, extend: bool) {
        self.move_to_with_affinity(at, Affinity::Downstream, extend);
    }

    /// Puts the cursor at `at` with `affinity`, keeping the selection's other end if `extend`.
    pub fn move_to_with_affinity(&mut self, at: usize, affinity: Affinity, extend: bool) {
        self.cursor = at;
        self.affinity = affinity;
        if !extend {
            self.anchor = at;
        }
        self.typing = false;
    }

    pub fn select(&mut self, range: Range<usize>) {
        self.anchor = range.start;
        self.cursor = range.end;
        self.affinity = Affinity::Downstream;
        self.typing = false;
    }

    /// Remembers `text`, as it was before an edit, for undoing. Typing
    /// right after typing joins its step, up to the end of a word.
    pub fn record(&mut self, text: &str, typing: bool) {
        let goes_on = self.over || !text.ends_with(char::is_whitespace);
        let joins = typing && self.typing && goes_on;
        if !joins {
            self.undo.push(Snapshot {
                text: text.to_owned(),
                cursor: self.cursor,
                anchor: self.anchor,
            });
            if self.undo.len() > UNDO_LIMIT {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.typing = typing;
        self.over = false;
    }

    /// The edit just made took out what is to be written over, and what
    /// is written next is one step to undo with it.
    pub fn write_over(&mut self) {
        self.over = true;
    }

    /// The text to go back to from `text`, with the cursor put where it was.
    pub fn undo(&mut self, text: &str) -> Option<String> {
        let s = self.undo.pop()?;
        self.redo.push(self.snapshot(text));
        Some(self.restore(s))
    }

    pub fn redo(&mut self, text: &str) -> Option<String> {
        let s = self.redo.pop()?;
        self.undo.push(self.snapshot(text));
        Some(self.restore(s))
    }

    fn snapshot(&self, text: &str) -> Snapshot {
        Snapshot {
            text: text.to_owned(),
            cursor: self.cursor,
            anchor: self.anchor,
        }
    }

    fn restore(&mut self, s: Snapshot) -> String {
        self.cursor = s.cursor;
        self.anchor = s.anchor;
        self.affinity = Affinity::Downstream;
        self.typing = false;
        s.text
    }
}

/// The nearest character boundary at or before `i`.
pub fn floor_boundary(text: &str, i: usize) -> usize {
    let mut i = i.min(text.len());
    while !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// The nearest character boundary at or after `i`.
pub fn ceil_boundary(text: &str, i: usize) -> usize {
    let mut i = i.min(text.len());
    while !text.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// Line breaks as the editor keeps them; a one-line input has none.
pub fn normalize(text: &str, multiline: bool) -> String {
    let t = text.replace("\r\n", "\n").replace('\r', "\n");
    if multiline { t } else { t.replace('\n', " ") }
}

/// What a password shows for each character a person would count.
const MASK: &str = "•";

/// How a character of text is laid out: as it is, or as a dot in a
/// password (but for line breaks, which stay).
fn masked(g: &str, password: bool) -> &str {
    if password && g != "\n" { MASK } else { g }
}

/// Text as it is laid out, and the way between byte offsets into it and
/// into the text: the same, but for a password, whose characters are each
/// laid out as a dot, so that where they are is not given away.
pub struct Laid<'a> {
    text: &'a str,
    password: bool,
    laid: std::borrow::Cow<'a, str>,
}

impl<'a> Laid<'a> {
    pub fn new(text: &'a str, password: bool) -> Self {
        let laid = if password {
            let dots = text.graphemes(true).map(|g| masked(g, true));
            std::borrow::Cow::Owned(dots.collect())
        } else {
            std::borrow::Cow::Borrowed(text)
        };
        Self {
            text,
            password,
            laid,
        }
    }

    /// What is laid out.
    pub fn text(&self) -> &str {
        &self.laid
    }

    /// Where byte `offset` of the text is in what is laid out.
    pub fn at(&self, offset: usize) -> usize {
        if !self.password {
            return offset;
        }
        let before = &self.text[..floor_boundary(self.text, offset)];
        before.graphemes(true).map(|g| masked(g, true).len()).sum()
    }

    /// Where byte `offset` of what is laid out is in the text.
    pub fn from(&self, offset: usize) -> usize {
        if !self.password {
            return offset;
        }
        let mut laid = 0;
        for (i, g) in self.text.grapheme_indices(true) {
            if laid >= offset {
                return i;
            }
            laid += masked(g, true).len();
        }
        self.text.len()
    }
}

/// What may go in for `range` of `text` so that it has at most `max`
/// characters (as a person counts them): `with`, or as much of its start as
/// fits. Taking out is always let be, even from text already too long.
pub fn fit<'w>(text: &str, range: Range<usize>, with: &'w str, max: usize) -> &'w str {
    let count = |t: &str| t.graphemes(true).count();
    let kept = count(&text[..range.start]) + count(&text[range.end..]);
    let room = max.saturating_sub(kept);
    match with.grapheme_indices(true).nth(room) {
        Some((i, _)) => &with[..i],
        None => with,
    }
}

/// Text-input-v3 takes at most 4000 bytes of the text around the cursor.
const SURROUNDING_MAX: usize = 4000;

/// The text around the selection for the input method, and the cursor and
/// anchor in it.
pub fn surrounding(text: &str, cursor: usize, anchor: usize) -> Surrounding {
    // Where an edit the program has not yet taken put them may be past the end.
    let cursor = floor_boundary(text, cursor);
    let anchor = floor_boundary(text, anchor);
    if text.len() <= SURROUNDING_MAX {
        return Surrounding {
            text: text.to_owned(),
            cursor: cursor as i32,
            anchor: anchor as i32,
        };
    }
    let lo = cursor.min(anchor);
    let hi = cursor.max(anchor);
    let room = SURROUNDING_MAX.saturating_sub(hi - lo) / 2;
    let start = floor_boundary(text, lo.saturating_sub(room));
    let end = floor_boundary(text, (hi + room).min(text.len()).max(start));
    let end = if end - start > SURROUNDING_MAX {
        floor_boundary(text, start + SURROUNDING_MAX)
    } else {
        end
    };
    let clip = |i: usize| (i.clamp(start, end) - start) as i32;
    Surrounding {
        text: text[start..end].to_owned(),
        cursor: clip(cursor),
        anchor: clip(anchor),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_is_undone_a_word_at_a_time() {
        let mut e = EditState::default();
        let mut text = String::new();
        for c in "ab cd".chars() {
            e.record(&text, true);
            text.push(c);
            e.move_to(text.len(), false);
            e.typing = true;
        }
        // "ab " then "cd": two steps.
        let back = e.undo(&text).unwrap();
        assert_eq!(back, "ab ");
        let back = e.undo(&back).unwrap();
        assert_eq!(back, "");
        assert!(e.undo(&back).is_none());
        assert_eq!(e.redo(&back).unwrap(), "ab ");
    }

    #[test]
    fn a_password_is_laid_out_as_dots() {
        let t = "pä🇨🇭\nx";
        let laid = Laid::new(t, true);
        assert_eq!(laid.text(), "•••\n•", "a flag is one character");
        let boundaries = [0, 1, 3, 11, 12, 13];
        for (n, &i) in boundaries.iter().enumerate() {
            let at = laid.at(i);
            assert_eq!(laid.from(at), i, "{i}");
            assert_eq!(at, [0, 3, 6, 9, 10, 13][n], "{i}");
        }
        let plain = Laid::new(t, false);
        assert_eq!((plain.text(), plain.at(3), plain.from(3)), (t, 3, 3));
    }

    #[test]
    fn what_goes_in_fits() {
        assert_eq!(fit("abc", 3..3, "def", 5), "de");
        assert_eq!(
            fit("abc", 0..3, "defgh", 4),
            "defg",
            "what is replaced makes room"
        );
        assert_eq!(fit("abcdef", 6..6, "g", 4), "", "already too long");
        assert_eq!(fit("abcdef", 2..4, "", 4), "", "taking out is let be");
        assert_eq!(fit("", 0..0, "a🇨🇭b", 2), "a🇨🇭", "whole characters");
    }

    #[test]
    fn what_is_written_over_is_undone_with_what_is_written() {
        let mut e = EditState::default();
        e.select(6..9);
        e.record("hello abc", true);
        e.write_over();
        (e.cursor, e.anchor) = (6, 6);
        e.record("hello ", true);
        assert_eq!(e.undo("hello x").as_deref(), Some("hello abc"));
        assert_eq!(e.range(), 6..9, "selected again");
        assert_eq!(e.undo("hello abc"), None, "one step");
        // Only what is written next.
        e.record("hello abc", true);
        e.write_over();
        e.record("hello ", true);
        e.record("hello x ", true);
        assert_eq!(e.undo("hello x y").as_deref(), Some("hello x "));
    }

    #[test]
    fn surrounding_is_bounded() {
        let text = "字".repeat(3000);
        let at = 4500;
        let Surrounding {
            text: s,
            cursor: c,
            anchor: a,
        } = surrounding(&text, at, at);
        assert!(s.len() <= SURROUNDING_MAX);
        assert_eq!(c, a);
        assert!(s.is_char_boundary(c as usize));
        // The cursor is still before the same character.
        assert_eq!(&s[c as usize..c as usize + 3], "字");
    }
}
