//! What a text is in Markdown. Every block that is written is read again
//! before it is taken for what it says. A block that is as it was read is
//! written as it was, to the byte, and so is the space between two of them.

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use super::read::{self, Defs, FLAGS, Read, unwrapped};
use super::{Align, Depths, Kind, Lang, List, Mark, Marks, Numbers, Rich, depth_of, table_of};
use crate::doc::{Block, BlockId, Doc};

/// How a text is written: what is tried first is nearest to what it says.
#[derive(Debug, Clone, Copy)]
struct How {
    /// Italic as `_` has it, not `*`.
    under: bool,
    /// What is kept from being taken for something: nothing, what may be
    /// anywhere, or all there is.
    kept: u8,
    /// Lines are as they were.
    wraps: bool,
    /// What a line begins with is kept as well.
    guarded: bool,
}

fn special(c: char, kept: u8) -> bool {
    match kept {
        0 => false,
        1 => "\\`*_[]<&~".contains(c),
        _ => c.is_ascii_punctuation(),
    }
}

/// What is not said at the end of a block.
fn unsaid(c: char) -> bool {
    space(c) || c == '\n'
}

fn space(c: char) -> bool {
    c == ' ' || c == '\t'
}

#[derive(Debug, Clone, PartialEq)]
enum Open {
    Flag(Mark),
    Link(Rc<str>),
}

impl Open {
    fn on(&self, m: &Marks) -> bool {
        match self {
            Open::Flag(f) => m.has(*f),
            Open::Link(to) => m.link.as_ref() == Some(to),
        }
    }
}

/// Among spaces that are not written yet, where a line ends in the block: as
/// a sign, or as spaces.
const BREAK: char = '\0';
const SPACED: char = '\u{1}';

struct Writing {
    out: String,
    /// Spaces that are not written yet, as nothing that is marked begins or
    /// ends with one.
    spaces: String,
    how: How,
}

impl Writing {
    fn flush(&mut self) {
        let spaces = std::mem::take(&mut self.spaces);
        if spaces == "\n" {
            return self.out.push('\n');
        }
        for c in spaces.chars() {
            match c {
                '\n' => self.out.push(' '),
                BREAK => self.out.push_str("\\\n"),
                SPACED if self.how.wraps => self.out.push_str("  \n"),
                SPACED => self.out.push_str("\\\n"),
                // Those a line begins with would not be seen.
                c if space(c) && (self.out.is_empty() || self.out.ends_with('\n')) => {
                    self.out.push_str(&format!("&#{};", c as u32));
                }
                c => self.out.push(c),
            }
        }
    }

    fn sign(&self, f: Mark) -> &'static str {
        match f {
            Mark::Bold => "**",
            Mark::Italic if self.how.under => "_",
            Mark::Italic => "*",
            Mark::Strike => "~~",
            Mark::Code => "`",
        }
    }

    fn open(&mut self, o: &Open) {
        self.flush();
        match o {
            Open::Flag(f) => self.out.push_str(self.sign(*f)),
            Open::Link(_) => self.out.push('['),
        }
    }

    fn close(&mut self, o: &Open) {
        match o {
            Open::Flag(f) => self.out.push_str(self.sign(*f)),
            Open::Link(to) => {
                self.flush();
                self.out.push_str("](");
                self.out.push_str(&address(to));
                self.out.push(')');
            }
        }
    }

    fn text(&mut self, s: &str) {
        for c in s.chars() {
            if c.is_whitespace() {
                self.spaces.push(if c == '\n' { BREAK } else { c });
                continue;
            }
            self.flush();
            if special(c, self.how.kept) {
                self.out.push('\\');
            }
            self.out.push(c);
        }
    }

    fn code(&mut self, s: &str) {
        self.flush();
        // More than there are of them anywhere in it would do.
        let runs: Vec<usize> = s.split(|c| c != '`').map(str::len).collect();
        let n = (1..).find(|n| !runs.contains(n)).unwrap_or(1);
        let fence = "`".repeat(n);
        let spaced = s.starts_with(' ') && s.ends_with(' ') && !s.trim().is_empty();
        let pad = spaced || s.starts_with('`') || s.ends_with('`');
        let pad = if pad { " " } else { "" };
        self.out.push_str(&format!("{fence}{pad}{s}{pad}{fence}"));
    }
}

/// Where a link leads, as it is written.
fn address(to: &str) -> String {
    let bare = |c: char| c.is_alphanumeric() || "-._~:/?#@!$'+,;=%".contains(c);
    if to.chars().all(bare) && !to.is_empty() {
        return to.to_owned();
    }
    let mut out = String::from("<");
    for c in to.chars() {
        if "<>\\&".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out + ">"
}

/// Whether a link is as it would be with nothing said of it.
fn automatic(says: &str, to: &str) -> bool {
    let scheme = to.split_once(':').map_or("", |s| s.0);
    let letters = scheme.chars().all(|c| c.is_ascii_alphanumeric());
    let fits = (2..=32).contains(&scheme.len()) && letters;
    let plain = |c: char| !c.is_whitespace() && !c.is_control() && !"<>\\".contains(c);
    says == to
        && fits
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && to.chars().all(plain)
}

/// A text as it would be written so, whatever that comes to.
fn written(r: &Rich, how: How) -> String {
    let runs: Vec<(Range<usize>, &Marks)> = r.runs().collect();
    // How far on from a run something goes on.
    let until = |o: &Open, i: usize| {
        let on = runs[i..].iter().take_while(|run| o.on(run.1));
        i + on.count()
    };
    let mut w = Writing {
        out: String::new(),
        spaces: String::new(),
        how,
    };
    let mut stack: Vec<Open> = Vec::new();
    let mut i = 0;
    while i < runs.len() {
        let (range, marks) = &runs[i];
        let text = &r.text()[range.clone()];
        let link = marks.link.clone().map(Open::Link);
        // Where what is open first has to be closed, and all within it: what
        // ends, and what would end amid a link that begins.
        let begins = link.as_ref().filter(|l| !stack.contains(l));
        let over = stack.iter().position(|o| {
            let crosses = begins.is_some_and(|l| until(o, i) < until(l, i));
            !o.on(marks) || crosses
        });
        for o in stack.drain(over.unwrap_or(stack.len())..).rev() {
            w.close(&o);
        }
        if let Some(Open::Link(to)) = &link
            && !stack.iter().any(|o| matches!(o, Open::Link(_)))
            && until(link.as_ref().expect("it is one"), i) == i + 1
            && !marks.code
            && automatic(text, to)
            && FLAGS
                .iter()
                .all(|&f| marks.has(f) == stack.contains(&Open::Flag(f)))
        {
            w.flush();
            w.out.push_str(&format!("<{to}>"));
            i += 1;
            continue;
        }
        let flags = FLAGS.map(Open::Flag);
        let mut new: Vec<Open> = link.into_iter().chain(flags).collect();
        let nothing = text.trim().is_empty() && !marks.code;
        new.retain(|o| {
            let shown = !nothing || matches!(o, Open::Link(_));
            o.on(marks) && shown && !stack.contains(o)
        });
        // What goes on furthest is about the others.
        new.sort_by_key(|o| std::cmp::Reverse(until(o, i)));
        let lead = text.len() - text.trim_start().len();
        let mut rest = text;
        if !marks.code {
            // A link may begin with a space, but nothing else.
            let links = new.iter().position(|o| matches!(o, Open::Link(_)));
            let outside = links.map_or(0, |at| at + 1);
            for o in new.drain(..outside) {
                w.open(&o);
                stack.push(o);
            }
            if marks.wrap {
                w.spaces.extend(text[..lead].chars().map(|c| match c {
                    ' ' if how.wraps => '\n',
                    '\n' => SPACED,
                    c => c,
                }));
            } else {
                w.text(&text[..lead]);
            }
            rest = &text[lead..];
        }
        for o in new {
            w.open(&o);
            stack.push(o);
        }
        match marks.code {
            true => w.code(text),
            false => w.text(rest),
        }
        i += 1;
    }
    for o in stack.into_iter().rev() {
        w.close(&o);
    }
    w.flush();
    if !how.guarded {
        return w.out;
    }
    let lines: Vec<_> = w.out.split('\n').map(guard).collect();
    lines.join("\n")
}

/// A line with what it begins with kept from being taken for anything.
fn guard(line: &str) -> String {
    let digits = line.trim_start_matches(|c: char| c.is_ascii_digit());
    let at = match digits.starts_with(['.', ')']) && digits.len() < line.len() {
        true => line.len() - digits.len(),
        false => 0,
    };
    match line[at..].starts_with(|c: char| c.is_ascii_punctuation() && c != '\\') {
        true => format!("{}\\{}", &line[..at], &line[at..]),
        false => line.to_owned(),
    }
}

/// A text with all of it named by what number it is, where it is not a letter.
fn spelled(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c.is_alphanumeric() {
            true => out.push(c),
            false if c == '\n' => out.push_str("\\\n"),
            false => out.push_str(&format!("&#{};", c as u32)),
        }
    }
    out
}

/// Whether two texts look the same: spaces do not show what flags they have.
pub fn alike(a: &Rich, b: &Rich) -> bool {
    let seen = |r: &Rich| {
        let mut out = unwrapped(r);
        for (i, c) in r.text().char_indices().filter(|c| c.1.is_whitespace()) {
            if r.at(i).is_some_and(|m| !m.code) {
                out = out.with(i..i + c.len_utf8(), |m| {
                    FLAGS.iter().for_each(|&f| m.set(f, false))
                });
            }
        }
        out
    };
    a.text() == b.text() && (a == b || seen(a) == seen(b))
}

fn sign(c: char) -> bool {
    !c.is_alphanumeric() && !c.is_whitespace()
}

/// A text of which nothing that is marked begins or ends with a sign where
/// Markdown would not see it do so, which is against a letter.
fn shrunk(r: &Rich) -> Rich {
    let mut out = r.clone();
    for flag in FLAGS {
        let mut ranges: Vec<Range<usize>> = Vec::new();
        for (run, _) in r.runs().filter(|(_, m)| m.has(flag)) {
            match ranges.last_mut() {
                Some(last) if last.end == run.start => last.end = run.end,
                _ => ranges.push(run),
            }
        }
        for Range { mut start, mut end } in ranges {
            let whole = start..end;
            let at = |i: usize| r.text()[i..].chars().next();
            let before = |i: usize| r.text()[..i].chars().next_back();
            let code = |i: usize| r.at(i).is_some_and(|m| m.code || m.link.is_some());
            let is = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
            while start < end
                && (sign(at(start).unwrap_or('a')) || code(start))
                && is(before(start))
            {
                start += at(start).map_or(1, char::len_utf8);
            }
            while start < end
                && let Some(c) = before(end)
                && (sign(c) || code(end - c.len_utf8()))
                && is(at(end))
            {
                end -= c.len_utf8();
            }
            for lost in [whole.start..start, end.max(start)..whole.end] {
                out = out.with(lost, |m| m.set(flag, false));
            }
        }
    }
    out
}

/// What is read as `r` again by `read`, as nearly as there is a way to say
/// it.
fn said(r: &Rich, read: impl Fn(&str) -> Option<Rich>) -> String {
    let text = r.text().trim_end_matches(unsaid);
    let r = r.slice(0..text.len());
    // What has the least lost first.
    let without = |r: &Rich, lost: &[Mark]| {
        r.with(0..r.len(), |m| lost.iter().for_each(|&f| m.set(f, false)))
    };
    let wanted: [&dyn Fn() -> Rich; 7] = [
        &|| r.clone(),
        &|| shrunk(&r),
        &|| without(&shrunk(&r), &[Mark::Italic]),
        &|| without(&shrunk(&r), &[Mark::Bold]),
        &|| without(&shrunk(&r), &[Mark::Strike]),
        &|| without(&r, &FLAGS),
        &|| Rich::from(text),
    ];
    let wraps = r.runs().any(|run| run.1.wrap);
    // What may be the name of a note is kept from it, as it is not known
    // whether there is one, and what
    // not all who read it take for the same.
    let least = u8::from(text.contains("[^") || text.contains(['~', '`']));
    for wanted in wanted {
        let wanted = wanted();
        let mut last = None;
        for wraps in [true, false].into_iter().filter(|w| !w || wraps) {
            for (under, kept) in [
                (false, 0),
                (false, 1),
                (true, 0),
                (true, 1),
                (false, 2),
                (true, 2),
            ] {
                for guarded in [false, true] {
                    if kept < least {
                        continue;
                    }
                    let how = How {
                        under,
                        kept,
                        wraps,
                        guarded,
                    };
                    let s = written(&wanted, how);
                    if last.as_ref() == Some(&s) {
                        continue;
                    }
                    if read(&s).is_some_and(|r| alike(&r, &wanted)) {
                        return s;
                    }
                    last = Some(s);
                }
            }
        }
    }
    spelled(text)
}

/// A text as a block of some kind, with `before` in front of it.
fn block(kind: Kind, r: &Rich, before: &str, defs: &Defs) -> String {
    let same = |k: Kind| match (kind, k) {
        (Kind::Item { list: a, .. }, Kind::Item { list: b, .. }) => a == b,
        (a, b) => a == b,
    };
    said(r, |s| {
        // Some take what is before such a line for the head of a table.
        let columns = |l: &str| l.contains('-') && l.chars().all(|c| "|:- \t".contains(c));
        if s.lines().skip(1).any(columns) {
            return None;
        }
        let wrapped = s.contains('\n');
        let s = match kind {
            Kind::Item { .. } => {
                let within = " ".repeat(marker_end(before));
                before.to_owned() + &s.replace('\n', &format!("\n{within}"))
            }
            Kind::Heading(_) if wrapped => return None,
            // Some take that for what closes it.
            Kind::Heading(_) if s.ends_with('#') && !s.ends_with("\\#") => return None,
            Kind::Cell { .. } if wrapped => return None,
            Kind::Cell { .. } => format!("| {} |\n| --- |", s.replace('|', "\\|")),
            _ => before.to_owned() + s,
        };
        let mut read = read::read(&s, defs).blocks;
        let (k, r) = read.pop().filter(|_| read.is_empty())?;
        let cell = matches!((kind, k), (Kind::Cell { .. }, Kind::Cell { .. }));
        (cell || same(k)).then_some(r)
    })
}

/// How far in what an item says is to be, after `before`, which may go on with
/// whether it is done.
fn marker_end(before: &str) -> usize {
    Style::of(before.split('[').next().unwrap_or("")).map_or(0, |s| s.content)
}

/// What an item of a list begins with.
#[derive(Debug, Clone, PartialEq)]
struct Style {
    indent: usize,
    /// What tells its list from another: "-", or what is after its number.
    mark: char,
    number: String,
    /// Up to what it says, which begins so far in.
    lead: String,
    content: usize,
}

impl Style {
    fn of(line: &str) -> Option<Style> {
        let rest = line.trim_start_matches(space);
        let indent = across(&line[..line.len() - rest.len()], 0);
        let after = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        let number = rest[..rest.len() - after.len()].to_owned();
        let mark = after.chars().next()?;
        let says = after[mark.len_utf8()..].trim_start_matches(space);
        let lead = line[..line.len() - says.len()].to_owned();
        let from = indent + number.len() + 1;
        let content = across(&lead[line.len() - after.len() + 1..], from);
        // So far in it would be code; and where there is nothing it is one.
        let nothing = says.is_empty() && !lead.ends_with(space);
        let content = match (nothing, content - from) {
            (false, 1..=4) => content,
            _ => from + 1,
        };
        Some(Style {
            indent,
            mark,
            number,
            lead,
            content,
        })
    }
}

/// How far across one is after some spaces, from so far.
fn across(spaces: &str, from: usize) -> usize {
    spaces.chars().fold(from, |n, c| match c {
        '\t' => n + 4 - n % 4,
        _ => n + 1,
    })
}

/// A text that was read, and which blocks it came to.
#[derive(Default)]
pub struct File {
    text: String,
    pieces: Vec<Piece>,
    /// Which piece a block is the first of.
    by: HashMap<BlockId, usize>,
    defs: Defs,
    crlf: bool,
}

struct Piece {
    at: Range<usize>,
    blocks: Vec<Rc<Block>>,
}

impl File {
    /// What a file says, and that as a document.
    pub fn open(text: String) -> (File, Doc) {
        let bom = if text.starts_with('\u{feff}') { 3 } else { 0 };
        let (Read { blocks, pieces }, defs) = read::file(&text[bom..]);
        let doc = Doc::new(blocks);
        let piece = |p: read::Piece| Piece {
            at: p.at.start + bom..p.at.end + bom,
            blocks: p.blocks.map(|i| doc.get(i).clone()).collect(),
        };
        let pieces: Vec<_> = pieces.into_iter().map(piece).collect();
        let by = pieces.iter().enumerate();
        let by = by.map(|(k, p)| (p.blocks[0].id, k)).collect();
        let crlf = text.find('\n').is_some_and(|at| text[..at].ends_with('\r'));
        let file = File {
            text,
            pieces,
            by,
            defs,
            crlf,
        };
        (file, doc)
    }

    /// What the document is now as a file.
    #[cfg_attr(not(test), expect(dead_code, reason = "there is no saving it yet"))]
    pub fn write(&self, doc: &Doc) -> String {
        let blocks: Vec<_> = (0..doc.len()).map(|i| doc.get(i).clone()).collect();
        Writer::new(self, &blocks).file(&blocks)
    }

    fn source(&self, k: usize) -> &str {
        &self.text[self.pieces[k].at.clone()]
    }

    /// What is between piece `k` and the one after it.
    fn gap(&self, k: usize) -> &str {
        &self.text[self.pieces[k].at.end..self.pieces[k + 1].at.start]
    }
}

/// What was written last.
#[derive(Clone)]
struct Last {
    kind: Kind,
    empty: bool,
    piece: Option<usize>,
    same: bool,
    /// Where it begins, or the list it is of.
    from: usize,
}

struct Writer<'a> {
    file: &'a File,
    defs: Defs,
    /// Names lead elsewhere than they did.
    moved: bool,
    out: String,
    last: Option<Last>,
    /// The lists that what was written last is within.
    lists: Vec<Style>,
    /// What tells the list apart that was just left, if nothing else is
    /// between.
    left: Option<char>,
    /// How far in what is of that is.
    within: usize,
    /// All that was written last, one piece after another, is as it was: back
    /// to where the list began, if it is of one.
    intact: bool,
}

impl<'a> Writer<'a> {
    fn new(file: &'a File, blocks: &[Rc<Block>]) -> Self {
        let raw = blocks.iter().filter(|b| b.kind == Kind::Raw);
        let raw: Vec<_> = raw.map(|b| b.text()).collect();
        let defs = match raw.is_empty() {
            true => Defs::new(),
            false => read::defs(&raw.join("\n\n")),
        };
        Writer {
            moved: defs != file.defs,
            file,
            defs,
            out: String::new(),
            last: None,
            lists: Vec::new(),
            left: None,
            within: 0,
            intact: false,
        }
    }

    /// Lines of its own end as those of the file do.
    fn lines(&self, s: &str) -> String {
        match self.file.crlf {
            true => s.replace('\n', "\r\n"),
            false => s.to_owned(),
        }
    }

    fn file(mut self, blocks: &[Rc<Block>]) -> String {
        let file = self.file;
        self.all(blocks);
        let Some(last) = &self.last else {
            return match file.pieces.is_empty() {
                true => file.text.clone(),
                false => String::new(),
            };
        };
        let tail = match last.piece {
            Some(k) if k + 1 == file.pieces.len() => file.text[file.pieces[k].at.end..].to_owned(),
            _ if file.text.is_empty() || file.text.ends_with('\n') => self.lines("\n"),
            _ => String::new(),
        };
        let bom = if file.text.starts_with('\u{feff}') {
            3
        } else {
            0
        };
        let first = blocks.iter().find(|b| !skipped(b));
        let first = first.and_then(|b| file.by.get(&b.id));
        let head = match first {
            Some(0) => &file.text[..file.pieces[0].at.start],
            _ => &file.text[..bom],
        };
        // What is not about a file is not to look like it.
        let about = blocks.iter().find(|b| !skipped(b));
        let about = about.is_some_and(|b| b.kind == Kind::Raw && b.text().starts_with("---\n"));
        // (Some take it for that with an empty line first. As it was, it is
        // no worse than it was.)
        let looks = |s: &str| {
            let mut lines = s.lines().map(str::trim_end);
            lines.next() == Some("---") && lines.any(|l| l == "---")
        };
        let was = first == Some(&0) && looks(&file.text[bom..]);
        let looks = looks(&self.out) && head.len() == bom;
        let apart = if looks && !was && !about {
            self.lines("\n")
        } else {
            String::new()
        };
        head.to_owned() + &apart + &self.out + &tail
    }

    fn all(&mut self, blocks: &[Rc<Block>]) {
        let mut depths = Depths::default();
        let mut numbers = Numbers::default();
        let mut i = 0;
        while i < blocks.len() {
            let b = &blocks[i];
            let kind = depths.next(b.kind);
            let number = numbers.next(kind);
            if skipped(b) {
                // It only keeps two lists apart.
                self.leave();
                i += 1;
                continue;
            }
            if !matches!(kind, Kind::Item { .. }) {
                self.leave();
                self.left = None;
            }
            let n = match kind {
                Kind::Cell { cols, .. } => {
                    let of = |b: &&Rc<Block>| table_of(b.kind) == table_of(kind);
                    let len = blocks[i..].iter().take_while(of).count();
                    for (k, row) in blocks[i..i + len].chunks(cols).enumerate() {
                        self.row(row, k == 0);
                    }
                    len
                }
                Kind::Item { list, depth } => {
                    let next = blocks.get(i + 1).and_then(|b| depth_of(b.kind));
                    self.item(b, list, depth, number, next.is_some_and(|n| n > depth));
                    1
                }
                Kind::Raw => {
                    self.raw(b);
                    1
                }
                Kind::Code(lang) => {
                    let more = blocks[i + 1..].iter().any(|b| !skipped(b));
                    self.code(b, lang, more);
                    1
                }
                _ => {
                    self.single(b);
                    1
                }
            };
            i += n;
        }
    }

    fn leave(&mut self) {
        if let Some(style) = self.lists.first() {
            self.left = Some(style.mark);
            self.within = style.content;
        }
        self.lists.clear();
    }

    /// The piece that is of these blocks, and whether they say what they did.
    fn piece(&self, blocks: &[Rc<Block>]) -> (Option<usize>, bool) {
        let k = self.file.by.get(&blocks[0].id).copied();
        let k = k.filter(|&k| {
            let was = &self.file.pieces[k].blocks;
            was.len() == blocks.len()
        });
        let Some(k) = k else {
            return (None, false);
        };
        let was = &self.file.pieces[k].blocks;
        let same = was.iter().zip(blocks).all(|(a, b)| {
            let kind = match (a.kind, b.kind) {
                // How deep it is it is told otherwise.
                (Kind::Item { list: x, .. }, Kind::Item { list: y, .. }) => x == y,
                (x, y) => x == y,
            };
            kind && a.says == b.says
        });
        // A name in it may be of something else now.
        let same = same
            && (!self.moved || matches!(blocks[0].kind, Kind::Raw | Kind::Code(_)) || {
                let src = self.file.source(k);
                !src.contains('[') || self.reads(src, blocks)
            });
        (Some(k), same)
    }

    fn reads(&self, src: &str, blocks: &[Rc<Block>]) -> bool {
        let src = match blocks[0].kind {
            Kind::Item { .. } => src.trim_start_matches(space),
            // Only what it says is asked.
            Kind::Cell { .. } => return false,
            _ => src,
        };
        // (Whichever number it has.)
        let says: Vec<_> = read::read(src, &self.defs).blocks;
        says.len() == blocks.len() && says.iter().zip(blocks).all(|(a, b)| a.1 == b.says)
    }

    /// Writes `text`, with as much before it as there has to be.
    fn put(&mut self, text: &str, kind: Kind, empty: bool, piece: Option<usize>, same: bool) {
        let of_list = |k: Kind| matches!(k, Kind::Item { .. });
        let goes_on = of_list(kind) && self.last.as_ref().is_some_and(|l| of_list(l.kind));
        let follows = self.last.as_ref().and_then(|l| l.piece).map(|p| p + 1) == piece;
        self.intact = same && (!goes_on || self.intact && follows);

        let from = self.out.len();
        let Some(last) = self.last.clone() else {
            self.out.push_str(text);
            self.last = Some(Last {
                kind,
                empty,
                piece,
                same,
                from,
            });
            return;
        };
        let item = |k: Kind| match k {
            Kind::Item { list, depth } => Some((list, depth)),
            _ => None,
        };
        let rows = table_of(kind).is_some() && table_of(kind) == table_of(last.kind);
        // Within one list, or one that goes on from it.
        let goes_on = item(last.kind).is_some() && item(kind).is_some() && self.left.is_none();
        let original = last.piece.zip(piece).filter(|(a, b)| a + 1 == *b);
        let gap = original.map(|(a, _)| self.file.gap(a).to_owned());
        let wide = |s: &str| s.matches('\n').count() > 1;
        let both = last.same && same;
        let gap = gap.filter(|g| match rows {
            true => !wide(g),
            false => wide(g) || both || self.close(&last, kind, empty, text),
        });
        // What is under one that says something is taken for more of that, if
        // it does not look like another.
        let under = match (item(last.kind), item(kind)) {
            (Some((_, a)), Some((list, b))) => {
                b > a
                    && !last.empty
                    && (empty || list == List::Number && !text.trim_start().starts_with("1"))
            }
            _ => false,
        };
        let raw = kind == Kind::Raw || last.kind == Kind::Raw;
        let untouched = raw && both && gap.is_some();
        // And nothing is under one that says nothing but on the next line.
        let next = match (item(last.kind), item(kind)) {
            (Some((_, a)), Some((_, b))) => b > a && last.empty,
            _ => false,
        };
        let gap = gap.filter(|g| both || (!under || wide(g)) && (!next || !wide(g)));
        let gap = gap.unwrap_or_else(|| {
            let close = rows || (goes_on && !under);
            self.lines(if close { "\n" } else { "\n\n" })
        });
        if raw && !untouched {
            self.keep_apart(last.from, text, &gap);
        } else {
            self.out.push_str(&gap);
        }
        let list = goes_on || rows;
        let from = if list { last.from } else { self.out.len() };
        self.out.push_str(text);
        self.last = Some(Last {
            kind,
            empty,
            piece,
            same,
            from,
        });
    }

    /// Whether a block may come after another with no line between them,
    /// whatever either says.
    fn close(&self, last: &Last, kind: Kind, empty: bool, text: &str) -> bool {
        match (last.kind, kind) {
            (Kind::Code(_), _) => true,
            // (It is fenced, as it would not be code otherwise.)
            (Kind::Paragraph | Kind::Item { .. }, Kind::Code(_)) => true,
            // (After that it is seen whether it may.)
            (Kind::Raw | Kind::Heading(_), _) => true,
            (_, Kind::Raw) => last.kind == Kind::Paragraph && text.starts_with('>'),
            (_, Kind::Heading(_)) => true,
            (Kind::Item { .. }, Kind::Item { .. }) => self.left.is_none(),
            (Kind::Paragraph, Kind::Item { list, .. }) => {
                !empty && (list != List::Number || text.trim_start().starts_with("1"))
            }
            _ => false,
        }
    }

    /// Goes on to a text so that neither it nor what is there from `from` on
    /// is another than by itself, as one is that is not ended.
    fn keep_apart(&mut self, from: usize, text: &str, gap: &str) {
        let before = self.out[from..].to_owned();
        let read = |s: &str| read::read(s, &self.defs).blocks;
        let mut wanted = read(&before);
        let own = wanted.len();
        wanted.extend(read(text));
        let tables = |b: &(Kind, Rich)| match b.0 {
            Kind::Cell { cols, align, .. } => (
                Kind::Cell {
                    table: 0,
                    cols,
                    align,
                },
                b.1.clone(),
            ),
            _ => b.clone(),
        };
        let wanted: Vec<_> = wanted.iter().map(tables).collect();
        let fits = |sep: &str, added: usize| {
            let got: Vec<_> = read(&format!("{before}{sep}{text}"))
                .iter()
                .map(tables)
                .collect();
            let more = got.len() == wanted.len() + added;
            let (a, b) = wanted.split_at(own);
            more && got.starts_with(a) && got.ends_with(b)
        };
        let two = self.lines("\n\n");
        let comment = format!("{two}<!-- -->{two}");
        let first = [(gap.to_owned(), 0), (two.clone(), 0), (comment.clone(), 1)];
        let sep = first
            .iter()
            .find(|(sep, n)| fits(sep, *n))
            .map(|f| f.0.clone());
        let sep = sep.unwrap_or_else(|| {
            // What ends it, which changes what it is itself.
            let first = before.trim_start_matches(space);
            let c = first.chars().next().unwrap_or(' ');
            let fence = &first[..first.len() - first.trim_start_matches(c).len()];
            let ends = [
                "-->",
                "?>",
                "]]>",
                ">",
                "</script>",
                "</pre>",
                "</style>",
                "</textarea>",
            ];
            let ends = std::iter::once(fence).chain(ends);
            let last = read(text);
            for end in ends {
                let sep = format!("{}{end}{two}", self.lines("\n"));
                let got = read(&format!("{before}{sep}{text}"));
                if got.len() == own + last.len() && got.ends_with(&last) {
                    return sep;
                }
            }
            two.clone()
        });
        self.out.push_str(&sep);
    }

    /// A piece as it was, but not so far in that it would be of the list it
    /// comes after.
    fn out_of_lists(&self, k: usize) -> String {
        let src = self.file.source(k);
        let says = src.trim_start_matches(space);
        let indent = across(&src[..src.len() - says.len()], 0);
        // (What comes after it as it did was not.)
        let of_list = self.last.as_ref().is_some_and(|last| {
            let as_it_was = self.intact && last.piece.is_some_and(|p| p + 1 == k);
            matches!(last.kind, Kind::Item { .. }) && !as_it_was
        });
        let src = if of_list && indent >= self.within {
            says
        } else {
            src
        };
        src.to_owned()
    }

    fn single(&mut self, b: &Rc<Block>) {
        let (piece, same) = self.piece(std::slice::from_ref(b));
        let text = match piece.filter(|_| same) {
            Some(k) => self.out_of_lists(k),
            None => self.lines(&single(b.kind, &b.says, &self.defs)),
        };
        let empty = b.says.is_empty();
        self.put(&text, b.kind, empty, piece, same);
    }

    fn raw(&mut self, b: &Rc<Block>) {
        let (piece, same) = self.piece(std::slice::from_ref(b));
        let text = match piece.filter(|_| same) {
            Some(k) => self.file.source(k).to_owned(),
            None => self.lines(b.text()),
        };
        // What is about a file is that only at its beginning.
        let about = b.text().starts_with("---\n") && self.last.is_some();
        let (text, same) = match about {
            true => (self.lines(&format!("```yaml\n{}\n```", b.text())), false),
            false => (text, same),
        };
        self.put(&text, b.kind, false, piece, same);
    }

    /// Code as it was, if it would be read so here; else between what it was
    /// between, or as far in; else with what there has to be about it.
    fn code(&mut self, b: &Rc<Block>, lang: Lang, more: bool) {
        let (piece, same) = self.piece(std::slice::from_ref(b));
        // Only what was code says how it was written.
        let was = piece.map(|k| self.file.pieces[k].blocks[0].clone());
        let was = was.filter(|b| matches!(b.kind, Kind::Code(_)));
        let src = piece.filter(|_| was.is_some());
        let src = src.map(|k| self.file.source(k).to_owned());
        let reads = |s: &str| {
            let mut read = read::read(&format!("{s}\n\nx"), &self.defs).blocks;
            // That it is ended as well.
            let x = (Kind::Paragraph, Rich::from("x"));
            read.pop() == Some(x) && read == [(b.kind, b.says.clone())]
        };
        let after = self.last.as_ref().map(|l| (l.kind, l.piece));
        let follows = after.is_some_and(|l| l.1.is_some() && l.1.map(|p| p + 1) == piece);
        // Where what is far in is something of its own.
        let free = match after {
            _ if self.intact && follows => true,
            Some((Kind::Item { .. } | Kind::Raw | Kind::Code(_), _)) => false,
            _ => true,
        };
        let far = |s: &str| s.starts_with([' ', '\t']);
        let fits = |s: &str| free || !far(s);
        // (Only the last of a file is not ended, which it need not be there.)
        let last = piece.is_some_and(|k| k + 1 == self.file.pieces.len());
        if let Some(src) = src.as_ref().filter(|s| same && fits(s))
            && (!last || !more || reads(src))
        {
            let src = src.clone();
            return self.put(&src, b.kind, false, piece, true);
        }
        let text = b.text();
        let mut ways = Vec::new();
        if let Some((src, was)) = src.as_ref().zip(was) {
            ways.extend(as_written(src, was.text(), text).filter(|w| fits(w)));
        }
        let escaped: String = lang
            .chars()
            .flat_map(|c| [c.is_ascii_punctuation().then_some('\\'), Some(c)])
            .flatten()
            .collect();
        for c in ['`', '~'] {
            let runs = text.split('\n').map(|l| l.trim_start_matches(space));
            let most = runs.map(|l| l.len() - l.trim_start_matches(c).len()).max();
            let fence = String::from(c).repeat(most.unwrap_or(0).max(2) + 1);
            for lang in [lang, &*escaped] {
                // With nothing in it, there is no line of it.
                let body = if text.is_empty() { "" } else { "\n" };
                ways.push(format!("{fence}{lang}{body}{text}\n{fence}"));
            }
        }
        let way = ways.iter().find(|w| reads(w)).or(ways.last());
        let text = self.lines(way.expect("there are some"));
        self.put(&text, b.kind, false, piece, false);
    }

    fn row(&mut self, row: &[Rc<Block>], first: bool) {
        let (piece, mut same) = self.piece(row);
        // The first is written with how its columns are set.
        let head = |k: usize| {
            let first = &self.file.pieces[k].blocks[0];
            let before = k
                .checked_sub(1)
                .map(|p| table_of(self.file.pieces[p].blocks[0].kind));
            before != Some(table_of(first.kind))
        };
        same &= piece.is_some_and(|k| head(k) == first);
        let text = match piece.filter(|_| same) {
            Some(k) => self.out_of_lists(k),
            None => {
                let text = written_row(row, &self.defs);
                // How its columns are set is said as it was, if they are.
                let was = piece.filter(|&k| first && head(k)).filter(|&k| {
                    let was = &self.file.pieces[k].blocks;
                    was.iter().zip(row).all(|(a, b)| a.kind == b.kind)
                });
                let was = was.and_then(|k| self.file.source(k).lines().nth(1));
                let set = match (first, was) {
                    (false, _) => String::new(),
                    (true, Some(was)) => self.lines("\n") + was,
                    (true, None) => self.lines("\n") + &columns(row),
                };
                text + &set
            }
        };
        self.put(&text, row[0].kind, false, piece, same);
    }

    /// `over` is whether there is another under it.
    fn item(&mut self, b: &Rc<Block>, list: List, depth: usize, number: Option<usize>, over: bool) {
        let (piece, same) = self.piece(std::slice::from_ref(b));
        let src = piece.map(|k| self.file.source(k).to_owned());
        let was = piece.map(|k| &self.file.pieces[k].blocks[0]);
        let was = was.filter(|b| matches!(b.kind, Kind::Item { .. }));
        self.lists.truncate(depth + 1);
        let numbered = list == List::Number;
        let sort = |s: &Style| s.number.is_empty() != numbered;
        let beside = self.lists.get(depth).cloned();
        let within = depth.checked_sub(1).map(|d| self.lists[d].content);
        let going = beside.clone().filter(|s| sort(s));
        let avoid = self.left.filter(|_| depth == 0 && beside.is_none());
        let task = match list {
            List::Todo(true) => "[x] ",
            List::Todo(false) => "[ ] ",
            _ => "",
        };
        let empty = b.says.text().trim_matches(unsaid).is_empty();
        // As it was, if that is still what it would be.
        let style = src.as_deref().filter(|_| was.is_some()).and_then(Style::of);
        let style = style.filter(|s| {
            let from = within.unwrap_or(0);
            let there = (from..from + 4).contains(&s.indent);
            // Nor under what is of the list that was just left.
            let there = there && (avoid.is_none() || s.indent < self.within);
            let there = there && beside.as_ref().is_none_or(|b| s.indent < b.content);
            let of = match &going {
                Some(b) => b.mark == s.mark,
                None => {
                    let n = number.map_or(String::new(), |n| n.to_string());
                    avoid != Some(s.mark) && s.number == n
                }
            };
            sort(s) && there && of
        });
        if let Some(style) = &style
            && same
        {
            let src = src.as_deref().expect("it has a style");
            let style = style.clone();
            self.listed(depth, style);
            let text = src.to_owned();
            let kind = Kind::Item { list, depth };
            self.put(&text, kind, empty && task.is_empty(), piece, true);
            self.left = None;
            return;
        }
        let mark = match (&going, numbered) {
            (Some(b), _) => b.mark,
            (None, true) => {
                if avoid == Some('.') {
                    ')'
                } else {
                    '.'
                }
            }
            (None, false) => {
                if avoid == Some('-') {
                    '*'
                } else {
                    '-'
                }
            }
        };
        let lead = match style {
            // With nothing but spaces after it, and only those.
            Some(s) if s.content == across(&s.lead, 0) && s.lead.ends_with(space) => s.lead,
            _ => {
                let from = within.unwrap_or(0);
                let indent = beside
                    .as_ref()
                    .map_or(from, |b| b.indent.clamp(from, from + 3));
                let number = number.map_or(String::new(), |n| n.to_string());
                format!("{}{number}{mark} ", " ".repeat(indent))
            }
        };
        let own = format!("{}{task}", lead.trim_start_matches(space));
        let style = Style::of(&(lead.clone() + "x")).expect("it has a marker");
        let text = match empty {
            // With nothing said of it, what is to be done is only what looks
            // like it, and what is under that is read in more than one way.
            true if over && !task.is_empty() => format!("{lead}{task}&#32;"),
            true => format!("{lead}{task}").trim_end().to_owned(),
            false => {
                // By itself it is the first.
                let judged = match numbered {
                    true => format!("1{mark} "),
                    false => own,
                };
                let kind = Kind::Item { list, depth: 0 };
                let says = block(kind, &b.says, &judged, &self.defs);
                let within = " ".repeat(style.content);
                format!("{lead}{task}{}", says.replace('\n', &format!("\n{within}")))
            }
        };
        let style = match empty {
            true => Style::of(&text).expect("it has a marker"),
            false => style,
        };
        // (With what is to be done it is not empty.)
        self.listed(depth, style);
        let text = self.lines(&text);
        let empty = empty && task.is_empty();
        self.put(&text, Kind::Item { list, depth }, empty, piece, false);
        self.left = None;
    }

    fn listed(&mut self, depth: usize, style: Style) {
        self.lists.truncate(depth);
        self.lists.push(style);
    }
}

/// Code between what it was between, or as far in, with the lines of it that
/// are as they were written as they were.
fn as_written(src: &str, was: &str, now: &str) -> Option<String> {
    let lines: Vec<&str> = src.lines().collect();
    let first = lines[0];
    let fenced = super::fence(first.trim_start_matches(space)).is_some() && {
        let spaces = first.len() - first.trim_start_matches(space).len();
        across(&first[..spaces], 0) < 4
    };
    let within = match fenced {
        true => lines.get(1..lines.len() - 1)?,
        false => &lines[..],
    };
    let (was, now): (Vec<_>, Vec<_>) = (was.split('\n').collect(), now.split('\n').collect());
    let end = *lines.last()?;
    let closes = |l: &&str| {
        let l = l.trim();
        l.starts_with(end.trim()) && l.trim_start_matches(['`', '~']).is_empty()
    };
    if was.len() != within.len() || fenced && now.iter().any(closes) {
        return None;
    }
    let same = was.iter().zip(&now).take_while(|(a, b)| a == b).count();
    let most = was.len().min(now.len()) - same;
    let ends = was.iter().rev().zip(now.iter().rev()).take(most);
    let after = ends.take_while(|(a, b)| a == b).count();
    let indent = match within.iter().find(|l| !l.trim().is_empty()) {
        Some(l) if !fenced && l.starts_with('\t') => "\t",
        _ if !fenced => "    ",
        _ => &first[..first.len() - first.trim_start_matches(space).len()],
    };
    let mut out: Vec<String> = Vec::new();
    for (i, line) in now.iter().enumerate() {
        out.push(match i {
            _ if i < same => within[i].to_owned(),
            _ if i >= now.len() - after => within[i + was.len() - now.len()].to_owned(),
            _ if line.is_empty() => String::new(),
            _ => format!("{indent}{line}"),
        });
    }
    if fenced {
        out.insert(0, first.to_owned());
        out.push(end.to_owned());
    }
    Some(out.join("\n"))
}

/// Whether a block is nothing, which Markdown does not say.
fn skipped(b: &Block) -> bool {
    b.kind == Kind::Paragraph && b.text().trim_matches(unsaid).is_empty()
}

fn single(kind: Kind, r: &Rich, defs: &Defs) -> String {
    let before = match kind {
        Kind::Heading(n) => "#".repeat(n as usize) + " ",
        _ => String::new(),
    };
    let s = before.clone() + &block(kind, r, &before, defs);
    s.trim_end_matches(space).to_owned()
}

fn written_row(row: &[Rc<Block>], defs: &Defs) -> String {
    let cell = |b: &Rc<Block>| {
        let s = block(b.kind, &b.says, "", defs);
        format!(" {} |", s.replace('|', "\\|"))
    };
    "|".to_owned() + &row.iter().map(cell).collect::<String>()
}

/// The line that says how the columns of a table are set.
fn columns(row: &[Rc<Block>]) -> String {
    let dashes = row.iter().map(|b| match b.kind {
        Kind::Cell {
            align: Align::Center,
            ..
        } => " :-: |",
        Kind::Cell {
            align: Align::End, ..
        } => " --: |",
        _ => " --- |",
    });
    "|".to_owned() + &dashes.collect::<String>()
}

/// Several blocks as Markdown has them, of no file.
pub fn text(blocks: &[(Kind, Rich)]) -> String {
    let blocks = blocks.iter().enumerate().map(|(i, (kind, says))| {
        let (id, kind, says) = (i as BlockId, *kind, says.clone());
        Rc::new(Block { id, kind, says })
    });
    let blocks: Vec<_> = blocks.collect();
    let file = File::default();
    let mut w = Writer::new(&file, &blocks);
    w.all(&blocks);
    w.out
}

/// A block that is no cell by itself, as Markdown has it.
#[cfg(test)]
pub fn to_markdown(kind: Kind, r: &Rich) -> String {
    let own = kind;
    let kind = match kind {
        Kind::Cell { .. } => Kind::Paragraph,
        Kind::Item { list, .. } => Kind::Item { list, depth: 0 },
        kind => kind,
    };
    let depth = depth_of(own).unwrap_or(0);
    "    ".repeat(depth) + &text(&[(kind, r.clone())])
}

#[cfg(test)]
#[path = "write_tests.rs"]
mod tests;
