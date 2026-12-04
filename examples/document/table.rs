//! Tables. The cells of one are blocks as any others, one after another and
//! row by row, which say what table they are of and how many of them are a
//! row of it. Where each is in it is by where it is among them.

use super::*;

pub type TableId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

/// Where a cell is in its table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct At {
    /// The block that is the table's first cell.
    pub start: usize,
    pub rows: usize,
    pub cols: usize,
    pub row: usize,
    pub col: usize,
}

impl At {
    pub fn end(&self) -> usize {
        self.start + self.rows * self.cols
    }

    pub fn block(&self, row: usize, col: usize) -> usize {
        self.start + row * self.cols + col
    }
}

/// The cells selected of a table: these rows and columns of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cells {
    pub at: At,
    pub rows: Range<usize>,
    pub cols: Range<usize>,
}

impl Cells {
    pub fn blocks(&self) -> impl Iterator<Item = usize> + '_ {
        let rows = self.rows.clone();
        rows.flat_map(move |r| self.cols.clone().map(move |c| self.at.block(r, c)))
    }
}

/// A table taken apart to be changed. What has no id yet is new.
struct Grid {
    rows: Vec<Vec<(Option<BlockId>, Rich)>>,
    aligns: Vec<Align>,
}

impl Grid {
    fn add_rows(&mut self, at: usize, n: usize) {
        let row = vec![(None, Rich::default()); self.aligns.len()];
        self.rows.splice(at..at, vec![row; n]);
    }

    fn add_cols(&mut self, at: usize, n: usize) {
        self.aligns.splice(at..at, vec![Align::Start; n]);
        for row in &mut self.rows {
            row.splice(at..at, vec![(None, Rich::default()); n]);
        }
    }
}

pub fn table_of(kind: Kind) -> Option<TableId> {
    match kind {
        Kind::Cell { table, .. } => Some(table),
        _ => None,
    }
}

impl Doc {
    /// Where block `i` is in its table, if it is of one.
    pub fn cell(&self, i: usize) -> Option<At> {
        let Kind::Cell { table, cols, .. } = self.blocks[i].kind else {
            return None;
        };
        let start = self.tables[&table];
        let rest = &self.blocks[start..];
        let len = rest.partition_point(|b| table_of(b.kind) == Some(table));
        Some(At {
            start,
            rows: len / cols,
            cols,
            row: (i - start) / cols,
            col: (i - start) % cols,
        })
    }

    /// The blocks that are beside one another with `i`: a row of a table, or
    /// itself.
    pub fn row(&self, i: usize) -> Range<usize> {
        match self.cell(i) {
            Some(at) => at.block(at.row, 0)..at.block(at.row, at.cols),
            None => i..i + 1,
        }
    }

    /// The table the cursor is in, and where.
    pub fn here(&self) -> Option<At> {
        self.cell(self.index_of(self.selection.head.block)?)
    }

    /// The cells selected, if it is from one of a table to another of it.
    pub fn cells(&self) -> Option<Cells> {
        let Selection { anchor, head } = self.selection;
        self.between(anchor, head)
    }

    /// The cells from that of one place to that of another of the table.
    pub(super) fn between(&self, anchor: Pos, head: Pos) -> Option<Cells> {
        if anchor.block == head.block {
            return None;
        }
        let a = self.cell(self.index_of(anchor.block)?)?;
        let b = self.cell(self.index_of(head.block)?)?;
        (a.start == b.start).then(|| Cells {
            at: a,
            rows: a.row.min(b.row)..a.row.max(b.row) + 1,
            cols: a.col.min(b.col)..a.col.max(b.col) + 1,
        })
    }

    /// Whether all of cell `i` is selected, rather than some of what it says.
    pub fn cell_selected(&self, i: usize) -> bool {
        let one = self.selection.anchor.block == self.selection.head.block;
        !one && self.cell(i).is_some() && self.selected_in(i).is_some()
    }

    /// Two places, the first first, with all of a table that only one of
    /// them is in, and of what is only taken whole.
    pub(super) fn widened(&self, from: Pos, to: Pos) -> (Pos, Pos) {
        let (a, b) = (self.place(from).0, self.place(to).0);
        if a == b {
            return (from, to);
        }
        let raw = |i: usize| self.blocks[i].kind == Kind::Raw;
        let from = if raw(a) { self.start_of(a) } else { from };
        let to = if raw(b) { self.end_of(b) } else { to };
        let (ta, tb) = (self.cell(a), self.cell(b));
        if ta.zip(tb).is_some_and(|(x, y)| x.start == y.start) {
            return (from, to);
        }
        let from = ta.map_or(from, |t| self.start_of(t.start));
        let to = tb.map_or(to, |t| self.end_of(t.end() - 1));
        (from, to)
    }

    pub fn start_of(&self, i: usize) -> Pos {
        let block = self.blocks[i].id;
        Pos { block, at: 0 }
    }

    /// Blocks with tables of their own, whatever they were known by.
    pub(super) fn renumbered(&mut self, blocks: Vec<(Kind, Rich)>) -> Vec<(Kind, Rich)> {
        let mut was = None;
        let mut now = 0;
        let mut out = Vec::with_capacity(blocks.len());
        for (kind, says) in blocks {
            let kind = match kind {
                Kind::Cell { table, cols, align } => {
                    if was != Some(table) {
                        self.next += 1;
                        now = self.next;
                        was = Some(table);
                    }
                    let table = now;
                    Kind::Cell { table, cols, align }
                }
                kind => {
                    was = None;
                    kind
                }
            };
            out.push((kind, says));
        }
        out
    }

    /// Changes the table of cell `i`, and puts the cursor in the cell `f`
    /// says: its row and column, and where in it.
    fn change_table(&mut self, at: At, f: impl FnOnce(&mut Grid) -> (usize, usize, usize)) {
        let blocks = &self.blocks[at.start..at.end()];
        let row = |r: &[Rc<Block>]| -> Vec<_> {
            let cells = r.iter().map(|b| (Some(b.id), b.says.clone()));
            cells.collect()
        };
        let first = blocks[..at.cols].iter();
        let aligns = first.map(|b| match b.kind {
            Kind::Cell { align, .. } => align,
            _ => Align::Start,
        });
        let mut grid = Grid {
            aligns: aligns.collect(),
            rows: blocks.chunks(at.cols).map(row).collect(),
        };
        let table = table_of(blocks[0].kind).expect("a cell of it");
        let (r, c, place) = f(&mut grid);
        let cols = grid.aligns.len();
        if grid.rows.is_empty() || cols == 0 {
            // Nothing is left of it.
            let empty = self.block(Kind::Paragraph, Rich::default());
            let to = Selection::at(Pos {
                block: empty.id,
                at: 0,
            });
            let len = at.end() - at.start;
            return self.change(at.start, len, vec![empty], to, false);
        }
        let mut with = Vec::with_capacity(cols * grid.rows.len());
        for row in grid.rows {
            for ((id, says), &align) in row.into_iter().zip(&grid.aligns) {
                let kind = Kind::Cell { table, cols, align };
                with.push(match id {
                    Some(id) => Rc::new(Block { id, kind, says }),
                    None => self.block(kind, says),
                });
            }
        }
        let block = &with[r * cols + c];
        let to = Selection::at(Pos {
            block: block.id,
            at: place.min(block.says.len()),
        });
        self.change(at.start, at.end() - at.start, with, to, false);
    }

    /// What is selected of a table, or the cell the cursor is in.
    pub(super) fn chosen(&self) -> Option<Cells> {
        self.cells().or_else(|| {
            let at = self.here()?;
            (self.selection.anchor.block == self.selection.head.block).then(|| Cells {
                at,
                rows: at.row..at.row + 1,
                cols: at.col..at.col + 1,
            })
        })
    }

    pub fn add_row(&mut self, below: bool) -> bool {
        let Some(Cells { at, rows, cols }) = self.chosen() else {
            return false;
        };
        let row = if below { rows.end } else { rows.start };
        self.change_table(at, |g| {
            g.add_rows(row, 1);
            (row, cols.start, 0)
        });
        true
    }

    pub fn add_col(&mut self, after: bool) -> bool {
        let Some(Cells { at, rows, cols }) = self.chosen() else {
            return false;
        };
        let col = if after { cols.end } else { cols.start };
        self.change_table(at, |g| {
            g.add_cols(col, 1);
            (rows.start, col, 0)
        });
        true
    }

    pub fn remove_rows(&mut self) -> bool {
        let Some(Cells { at, rows, cols }) = self.chosen() else {
            return false;
        };
        self.change_table(at, |g| {
            g.rows.drain(rows.clone());
            let row = rows.start.min(g.rows.len().saturating_sub(1));
            (row, cols.start, 0)
        });
        true
    }

    pub fn remove_cols(&mut self) -> bool {
        let Some(Cells { at, rows, cols }) = self.chosen() else {
            return false;
        };
        self.change_table(at, |g| {
            g.aligns.drain(cols.clone());
            for row in &mut g.rows {
                row.drain(cols.clone());
            }
            let col = cols.start.min(g.aligns.len().saturating_sub(1));
            (rows.start, col, 0)
        });
        true
    }

    /// Sets what is in the columns selected, or the one the cursor is in, to
    /// the next way there is.
    pub fn turn_align(&mut self) -> bool {
        let Some(Cells { at, cols, .. }) = self.chosen() else {
            return false;
        };
        // All that is selected stays so.
        let selection = self.selection;
        self.change_table(at, |g| {
            let next = match g.aligns[cols.start] {
                Align::Start => Align::Center,
                Align::Center => Align::End,
                Align::End => Align::Start,
            };
            g.aligns[cols].fill(next);
            (at.row, at.col, 0)
        });
        self.selection = selection;
        true
    }

    /// Puts `says` in the first cell selected, and nothing in the others.
    pub(super) fn replace_cells(&mut self, cells: Cells, says: &Rich) {
        let (first, at) = (cells.blocks().next().expect("one at least"), says.len());
        let last = cells.blocks().last().expect("one at least");
        let chosen: Vec<usize> = cells.blocks().collect();
        let with = (first..=last).map(|i| {
            let b = &self.blocks[i];
            let says = match chosen.contains(&i) {
                true if i == first => says.clone(),
                true => Rich::default(),
                false => return b.clone(),
            };
            let (id, kind) = (b.id, b.kind);
            Rc::new(Block { id, kind, says })
        });
        let with = with.collect();
        let block = self.blocks[first].id;
        let to = Selection::at(Pos { block, at });
        self.change(first, last - first + 1, with, to, false);
    }

    /// Puts a table's cells, so many a row, over those from the first
    /// selected on, with as many more as there have to be.
    fn fill(&mut self, cells: Cells, with: Vec<Rich>, n: usize) {
        let (r0, c0) = (cells.rows.start, cells.cols.start);
        self.change_table(cells.at, |g| {
            let rows = with.len().div_ceil(n);
            let (high, wide) = (g.rows.len(), g.aligns.len());
            g.add_rows(high, (r0 + rows).saturating_sub(high));
            g.add_cols(wide, (c0 + n).saturating_sub(wide));
            for (k, says) in with.into_iter().enumerate() {
                g.rows[r0 + k / n][c0 + k % n].1 = says;
            }
            (r0 + rows - 1, c0 + n - 1, usize::MAX)
        });
    }

    /// Puts what was copied where what is selected is. In a table, another
    /// goes over its cells, and anything else into one of them as one text.
    pub fn paste(&mut self, with: Vec<(Kind, Rich)>) {
        let Some(cells) = self.chosen() else {
            return self.replace(self.range(), with, false);
        };
        let first = with.first().map(|b| b.0);
        if let Some(Kind::Cell { table, cols, .. }) = first
            && with.iter().all(|b| table_of(b.0) == Some(table))
        {
            let says = with.into_iter().map(|b| b.1).collect();
            return self.fill(cells, says, cols);
        }
        let says = joined(&with);
        match self.cells() {
            Some(cells) => self.replace_cells(cells, &says),
            None => self.replace(self.range(), vec![(Kind::Paragraph, says)], false),
        }
    }

    /// Goes to the cell after the one the cursor is in, with a row more if
    /// that is the last, or to the one before it.
    pub fn next_cell(&mut self, back: bool) -> bool {
        let Some(at) = self.here() else {
            return false;
        };
        let i = at.block(at.row, at.col);
        let next = match back {
            true if i == at.start => i,
            true => i - 1,
            false => i + 1,
        };
        if next == at.end() {
            self.change_table(at, |g| {
                g.add_rows(at.rows, 1);
                (at.rows, 0, 0)
            });
            return true;
        }
        self.select(Selection {
            anchor: self.start_of(next),
            head: self.end_of(next),
        });
        true
    }

    /// Goes to the cell under the one the cursor is in, or out of the table
    /// from its last row.
    pub(super) fn cell_below(&mut self, at: At) {
        let next = match at.row + 1 < at.rows {
            true => at.block(at.row + 1, at.col),
            false => at.end(),
        };
        self.select(Selection::at(self.start_of(next)));
    }

    /// A table in place of block `i`, with a row of what that says and an
    /// empty one under it, in which the cursor is.
    pub(super) fn make_table(&mut self, i: usize, head: Vec<Rich>) {
        let cols = head.len();
        self.next += 1;
        let table = self.next;
        let kind = Kind::Cell {
            table,
            cols,
            align: Align::Start,
        };
        let says = head.into_iter().chain(vec![Rich::default(); cols]);
        let mut with: Vec<_> = says.map(|says| self.block(kind, says)).collect();
        let to = Selection::at(Pos {
            block: with[cols].id,
            at: 0,
        });
        if i + 1 == self.len() {
            with.push(self.block(Kind::Paragraph, Rich::default()));
        }
        self.change(i, 1, with, to, false);
    }

    /// Takes away the table the cursor is in if there is nothing in it.
    pub(super) fn remove_empty(&mut self, at: At) {
        if self.blocks[at.start..at.end()]
            .iter()
            .all(|b| b.says.is_empty())
        {
            self.change_table(at, |g| {
                g.rows.clear();
                (0, 0, 0)
            });
        }
    }

    #[cfg(test)]
    pub fn check(&self) {
        let mut seen = Vec::new();
        let mut i = 0;
        while i < self.len() {
            let Kind::Cell { table, cols, .. } = self.blocks[i].kind else {
                i += 1;
                continue;
            };
            assert!(!seen.contains(&table), "a table is in one piece");
            seen.push(table);
            let of = |b: &Rc<Block>| table_of(b.kind) == Some(table);
            let len = self.blocks[i..].iter().take_while(|b| of(b)).count();
            assert!(
                cols > 0 && len > 0 && len % cols == 0,
                "{len} cells of {cols}"
            );
            for k in 0..len {
                let b = &self.blocks[i + k];
                let Kind::Cell { cols: n, align, .. } = b.kind else {
                    unreachable!()
                };
                let Kind::Cell { align: above, .. } = self.blocks[i + k % cols].kind else {
                    unreachable!()
                };
                assert_eq!((n, align), (cols, above));
                let at = self.cell(i + k).unwrap();
                assert_eq!((at.start, at.rows), (i, len / cols));
                assert_eq!((at.row, at.col), (k / cols, k % cols));
            }
            i += len;
        }
        let last = self.blocks.last().unwrap();
        assert!(!ends(last.kind), "there is a way out after it");
        for (i, b) in self.blocks.iter().enumerate() {
            assert_eq!(self.index[&b.id], i);
            b.says.check();
            let raw = b.kind == Kind::Raw;
            assert!(Rc::ptr_eq(&fit(b.clone()), b), "{b:?}");
            assert!(!(raw && b.says.is_empty()));
            assert!(depth_of(b.kind).is_none_or(|d| d <= DEEPEST));
        }
        assert_eq!(self.index.len(), self.len());
        for p in [self.selection.anchor, self.selection.head] {
            let text = self.blocks[self.index[&p.block]].text();
            assert!(text.is_char_boundary(p.at), "{p:?} of {text:?}");
        }
    }
}

/// What several blocks say as one text.
pub(super) fn joined(blocks: &[(Kind, Rich)]) -> Rich {
    let mut out = Rich::default();
    for (_, says) in blocks.iter().filter(|b| !b.1.is_empty()) {
        if !out.is_empty() {
            out.push(" ", &Marks::default());
        }
        // On one line.
        for (run, marks) in says.runs() {
            out.push(&says.text()[run].replace('\n', " "), marks);
        }
    }
    out
}
