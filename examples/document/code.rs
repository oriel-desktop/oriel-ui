//! Code, and lines that end within a block. What there may be in a block is
//! said here as well, as it is by these that it differs.

use std::cell::RefCell;
use std::collections::HashSet;

use super::*;

/// What language code is in, as it is said where it begins.
pub type Lang = &'static str;

/// A language by its name, each of which is kept for good: there are few.
pub fn lang(name: &str) -> Lang {
    thread_local! {
        static KNOWN: RefCell<HashSet<Lang>> = RefCell::default();
    }
    KNOWN.with_borrow_mut(|known| match known.get(name) {
        Some(known) => known,
        None => {
            let name: Lang = Box::leak(name.into());
            known.insert(name);
            name
        }
    })
}

pub(super) fn is_code(kind: Kind) -> bool {
    matches!(kind, Kind::Code(_))
}

/// What a block of some kind would say, if it may not say this: as long, so
/// that every place in it is one still.
fn fitting(kind: Kind, says: &Rich) -> Option<Rich> {
    match kind {
        Kind::Raw => None,
        Kind::Code(_) => {
            let marked = says.runs().any(|run| *run.1 != Marks::default());
            marked.then(|| Rich::from(says.text()))
        }
        // These are one line.
        Kind::Heading(_) | Kind::Cell { .. } => says.text().contains('\n').then(|| {
            let mut out = Rich::default();
            for (run, marks) in says.runs() {
                out.push(&says.text()[run].replace('\n', " "), marks);
            }
            out
        }),
        // No code goes over the end of one.
        Kind::Paragraph | Kind::Item { .. } => {
            let mut out = None;
            for (i, _) in says.text().match_indices('\n') {
                let now = out.as_ref().unwrap_or(says);
                if now.at(i).is_some_and(|m| m.code) {
                    out = Some(now.with(i..i + 1, |m| m.code = false));
                }
            }
            out
        }
    }
}

/// A block that says what one of its kind may.
pub fn fit(b: Rc<Block>) -> Rc<Block> {
    match fitting(b.kind, &b.says) {
        Some(says) => Rc::new(Block {
            id: b.id,
            kind: b.kind,
            says,
        }),
        None => b,
    }
}

impl Doc {
    /// Whether what is typed goes into code.
    pub fn in_code(&self) -> bool {
        let (i, _) = self.place(self.range().0);
        is_code(self.blocks[i].kind)
    }

    /// The code both ends of what is selected are in.
    fn code(&self) -> Option<usize> {
        let Selection { anchor, head } = self.selection;
        let (i, _) = self.place(head);
        (anchor.block == head.block && is_code(self.blocks[i].kind)).then_some(i)
    }

    /// Ends a line within the block, if it may have another.
    pub fn break_line(&mut self) {
        let (i, _) = self.place(self.range().0);
        match self.blocks[i].kind {
            Kind::Paragraph | Kind::Item { .. } => {
                let marks = self.typing();
                let says = Rich::marked("\n", marks);
                self.replace(self.range(), vec![(Kind::Paragraph, says)], false);
            }
            Kind::Code(_) => self.next_line(),
            _ => self.split(),
        }
    }

    /// Goes to another line of code, as far in as the one before it; whether
    /// the cursor is in code.
    pub(super) fn split_code(&mut self) -> bool {
        let Some(i) = self.code() else {
            return false;
        };
        let at = self.selection.head.at;
        let b = &self.blocks[i];
        // Out of it from its end, with nothing on its last line.
        if self.selection.is_empty()
            && at == b.says.len()
            && let Some(text) = b.text().strip_suffix('\n')
        {
            let (id, kind, says) = (b.id, b.kind, text.into());
            let left = Rc::new(Block { id, kind, says });
            let new = self.block(Kind::Paragraph, Rich::default());
            let to = Selection::at(Pos {
                block: new.id,
                at: 0,
            });
            self.change(i, 1, vec![left, new], to, false);
        } else {
            self.next_line();
        }
        true
    }

    fn next_line(&mut self) {
        let (from, _) = self.range();
        let (i, at) = self.place(from);
        let text = &self.blocks[i].text()[..at];
        let line = &text[text.rfind('\n').map_or(0, |n| n + 1)..];
        let before = line.len() - line.trim_start_matches([' ', '\t']).len();
        let says = format!("\n{}", &line[..before]);
        self.replace(
            self.range(),
            vec![(Kind::Paragraph, says.as_str().into())],
            false,
        );
    }

    /// Goes on after the code the cursor is in, if it is.
    pub fn leave_code(&mut self) -> bool {
        let code = self.code();
        if let Some(i) = code {
            self.out_of(i, usize::MAX);
        }
        code.is_some()
    }

    /// Puts the lines selected further in, or less far; whether they are of
    /// code.
    pub fn indent_code(&mut self, deeper: bool) -> bool {
        const BY: usize = 4;
        let Some(i) = self.code() else {
            return false;
        };
        let (from, to) = self.range();
        let text = self.blocks[i].text();
        let tabs = text.lines().any(|l| l.starts_with('\t'));
        let more = if tabs { "\t" } else { "    " };
        if deeper && from == to {
            let says = vec![(Kind::Paragraph, more.into())];
            self.replace((from, to), says, false);
            return true;
        }
        let Selection {
            mut anchor,
            mut head,
        } = self.selection;
        let mut out = String::new();
        let mut at = 0;
        for line in text.split_inclusive('\n') {
            let end = at + line.len();
            // One of which only the beginning is selected is not.
            let on =
                from.at < end || (end == text.len() && from.at == end && !line.ends_with('\n'));
            let on = on && (to.at > at || from == to && to.at == at);
            let spaces = line.len() - line.trim_start_matches(' ').len();
            let gone = match line.starts_with('\t') {
                true => 1,
                false => spaces.min(BY),
            };
            let empty = line.trim().is_empty();
            let (new, gone) = match (on, deeper) {
                (true, true) if !empty => (more, 0),
                (true, false) => ("", gone),
                _ => ("", 0),
            };
            let start = out.len();
            out.push_str(new);
            out.push_str(&line[gone..]);
            for (p, was) in [
                (&mut anchor, self.selection.anchor),
                (&mut head, self.selection.head),
            ] {
                if (at..end).contains(&was.at) || was.at == end && end == text.len() {
                    // Where the line begins it still does.
                    let within = was.at - at;
                    p.at = start
                        + match within {
                            0 => 0,
                            n => n + new.len() - gone.min(n),
                        };
                }
            }
            at = end;
        }
        if out != text {
            let (id, kind) = (self.blocks[i].id, self.blocks[i].kind);
            let says = out.as_str().into();
            let block = Rc::new(Block { id, kind, says });
            self.change(i, 1, vec![block], Selection { anchor, head }, false);
        }
        true
    }

    /// What a line that is ended becomes, if it looks like where code begins,
    /// or like a line across.
    pub(super) fn begins(&mut self, i: usize) -> bool {
        let b = &self.blocks[i];
        let (id, text) = (b.id, b.text());
        if let Some(name) = markdown::fence(text) {
            let kind = Kind::Code(lang(name));
            let says = Rich::default();
            let code = Rc::new(Block { id, kind, says });
            let to = Selection::at(Pos { block: id, at: 0 });
            self.change(i, 1, vec![code], to, false);
        } else if markdown::across(text) {
            let line = self.block(Kind::Raw, Rich::from(text.trim()));
            let new = self.block(Kind::Paragraph, Rich::default());
            let to = Selection::at(Pos {
                block: new.id,
                at: 0,
            });
            self.change(i, 1, vec![line, new], to, false);
        } else {
            return false;
        }
        true
    }
}
