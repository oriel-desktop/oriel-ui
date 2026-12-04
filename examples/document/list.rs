//! Lists: blocks that say they are an item of one, and how deep. What number
//! one has is by those before it.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum List {
    Bullet,
    Number,
    /// Something to do, and whether it is done.
    Todo(bool),
}

/// The deepest an item is.
pub const DEEPEST: usize = 7;

/// How many items of a numbered list there were, at each depth, up to where
/// it is now.
#[derive(Debug, Clone, Default)]
pub struct Numbers(Vec<usize>);

impl Numbers {
    /// Which the next item at `depth` is, if it is of a numbered list.
    pub fn peek(&self, depth: usize) -> usize {
        self.0.get(depth).map_or(1, |n| n + 1)
    }

    /// Goes past a block; says what number it has, if it has one.
    pub fn next(&mut self, kind: Kind) -> Option<usize> {
        let Kind::Item { list, depth } = kind else {
            self.0.clear();
            return None;
        };
        // What is deeper begins again after it.
        self.0.resize(depth + 1, 0);
        let n = &mut self.0[depth];
        *n = if list == List::Number { *n + 1 } else { 0 };
        (list == List::Number).then_some(*n)
    }
}

pub fn depth_of(kind: Kind) -> Option<usize> {
    match kind {
        Kind::Item { depth, .. } => Some(depth),
        _ => None,
    }
}

impl Doc {
    /// The count as it is before block `i`, which is from where that begins.
    pub fn numbers(&self, i: usize) -> Numbers {
        let item = |b: &&Rc<Block>| depth_of(b.kind).is_some();
        let before = self.blocks[..i].iter().rev().take_while(item).count();
        let mut numbers = Numbers::default();
        for b in &self.blocks[i - before..i] {
            numbers.next(b.kind);
        }
        numbers
    }

    /// Sets what `f` says of each block selected, if it says anything else.
    fn set_kinds(&mut self, a: usize, b: usize, f: impl Fn(usize, Kind) -> Kind) -> bool {
        let with = (a..=b).map(|i| {
            let block = &self.blocks[i];
            let kind = f(i, block.kind);
            if kind == block.kind {
                return block.clone();
            }
            let (id, says) = (block.id, block.says.clone());
            Rc::new(Block { id, kind, says })
        });
        let with: Vec<_> = with.collect();
        let old = self.blocks[a..=b].iter();
        let changed = old.zip(&with).any(|(x, y)| !Rc::ptr_eq(x, y));
        if changed {
            self.change(a, b - a + 1, with, self.selection, false);
        }
        changed
    }

    /// Puts the items selected deeper, or less deep, with those under the
    /// last; says whether the first is one. None goes deeper than under the
    /// item before it.
    pub fn indent(&mut self, deeper: bool) -> bool {
        let (a, mut b) = self.selected();
        let Some(first) = depth_of(self.blocks[a].kind) else {
            return false;
        };
        if let Some(last) = depth_of(self.blocks[b].kind) {
            let under = |i: usize| self.blocks.get(i).and_then(|b| depth_of(b.kind));
            while under(b + 1).is_some_and(|d| d > last) {
                b += 1;
            }
        }
        let before = a.checked_sub(1).and_then(|i| depth_of(self.blocks[i].kind));
        let most = before.map_or(0, |d| d + 1);
        if deeper && first >= most {
            return true;
        }
        self.set_kinds(a, b, |_, kind| match kind {
            Kind::Item { list, depth } => {
                let depth = match deeper {
                    true => (depth + 1).min(DEEPEST),
                    false => depth.saturating_sub(1),
                };
                Kind::Item { list, depth }
            }
            kind => kind,
        });
        true
    }

    /// Makes items of `list` of the blocks selected, or no more if they all
    /// are.
    pub fn turn_list(&mut self, list: List) {
        let (a, b) = self.selected();
        let same = |of: List| match (of, list) {
            (List::Todo(_), List::Todo(_)) => true,
            (of, list) => of == list,
        };
        let is = |kind: Kind| matches!(kind, Kind::Item { list, .. } if same(list));
        let cell = |kind: Kind| matches!(kind, Kind::Cell { .. } | Kind::Raw | Kind::Code(_));
        let mut of = self.blocks[a..=b].iter().filter(|b| !cell(b.kind));
        let all = of.all(|b| is(b.kind));
        self.set_kinds(a, b, |_, kind| match kind {
            Kind::Cell { .. } | Kind::Raw | Kind::Code(_) => kind,
            _ if all => Kind::Paragraph,
            kind if is(kind) => kind,
            kind => Kind::Item {
                list,
                depth: depth_of(kind).unwrap_or(0),
            },
        });
    }

    /// Whether what is to be done at `i` is done, the other way from now.
    pub fn turn_done(&mut self, i: usize) -> bool {
        self.set_kinds(i, i, |_, kind| match kind {
            Kind::Item {
                list: List::Todo(done),
                depth,
            } => Kind::Item {
                list: List::Todo(!done),
                depth,
            },
            kind => kind,
        })
    }

    /// The same of all that is selected, done if any of it is not.
    pub fn turn_all_done(&mut self) -> bool {
        let (a, b) = self.selected();
        let todo = |kind| match kind {
            Kind::Item {
                list: List::Todo(done),
                ..
            } => Some(done),
            _ => None,
        };
        let done = self.blocks[a..=b]
            .iter()
            .any(|b| todo(b.kind) == Some(false));
        self.set_kinds(a, b, |_, kind| match kind {
            Kind::Item {
                list: List::Todo(_),
                depth,
            } => Kind::Item {
                list: List::Todo(done),
                depth,
            },
            kind => kind,
        })
    }

    /// What an item typed so far, all of it a marker, becomes.
    pub(super) fn marker(&self, i: usize, before: &str) -> Option<Kind> {
        let kind = self.blocks[i].kind;
        let (indent, marker, rest) = markdown::item(before)?;
        let depth = depth_of(kind).unwrap_or(0);
        if indent > 0 || !rest.is_empty() {
            return None;
        }
        let list = match (kind, marker) {
            (Kind::Paragraph, markdown::Marker::Bullet) => List::Bullet,
            // Not a year or the like, with which a sentence begins.
            (Kind::Paragraph, markdown::Marker::Number(n)) => {
                (n == 1 || n == self.numbers(i).peek(0)).then_some(List::Number)?
            }
            _ => return None,
        };
        Some(Kind::Item { list, depth })
    }
}
