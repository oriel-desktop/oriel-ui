//! What Markdown comes to, as CommonMark has it and with GitHub's tables,
//! struck text and things to do. What there is no block for is one as it is
//! written (`Kind::Raw`), and of every block it is known where it was read.

use std::collections::HashMap;
use std::ops::Range;

use pulldown_cmark::{
    Alignment, BrokenLink, CodeBlockKind, CowStr, Event, LinkType, Options, Parser, Tag,
};

use super::{Align, DEEPEST, Kind, List, Mark, Marks, Numbers, Rich, lang};

/// Where each of the names leads that links may be written with.
pub type Defs = HashMap<String, String>;

/// Blocks that are written in one place: one, or a row of a table.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    /// Where, in whole lines, but for what ends the last.
    pub at: Range<usize>,
    pub blocks: Range<usize>,
}

/// All of a text. Between its pieces there is only space; blocks of none are
/// empty, and keep two lists apart.
#[derive(Debug, Default)]
pub struct Read {
    pub blocks: Vec<(Kind, Rich)>,
    pub pieces: Vec<Piece>,
}

type Events<'a> = [(Event<'a>, Range<usize>)];

fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
}

/// Names are the same whatever their case, and the spaces in them.
fn name(s: &str) -> String {
    let words: Vec<_> = s.split_whitespace().collect();
    words.join(" ").to_lowercase()
}

/// The names that are given in a text.
pub fn defs(text: &str) -> Defs {
    let parser = Parser::new_ext(text, options());
    let defs = parser.reference_definitions().iter();
    defs.map(|(n, d)| (name(n), d.dest.to_string())).collect()
}

pub fn blank(s: &str) -> bool {
    s.chars().all(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
}

/// Where the line `at` is in begins, and where it ends.
fn line_start(s: &str, at: usize) -> usize {
    s[..at].rfind(['\n', '\r']).map_or(0, |i| i + 1)
}

fn line_end(s: &str, at: usize) -> usize {
    s[at..].find(['\n', '\r']).map_or(s.len(), |i| at + i)
}

/// The whole lines there are in a range, without what is blank at its ends.
fn lines_of(s: &str, range: Range<usize>) -> Option<Range<usize>> {
    let part = &s[range.clone()];
    let space = [' ', '\t', '\r', '\n'];
    let trimmed = part.trim_start_matches(space);
    if trimmed.is_empty() {
        return None;
    }
    let from = range.end - trimmed.len();
    let to = from + trimmed.trim_end_matches(space).len();
    Some(line_start(s, from)..line_end(s, to))
}

/// Where what begins at `i` is over.
fn after(events: &Events, i: usize) -> usize {
    let mut depth = 0;
    for (k, (e, _)) in events.iter().enumerate().skip(i) {
        match e {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return k + 1;
        }
    }
    events.len()
}

fn plain(text: &str) -> bool {
    !text.contains(['\n', '\r', '\0'])
}

/// What some of a line comes to, if there is a way to say it.
fn inline(s: &str, events: &Events) -> Option<Rich> {
    let mut out = Rich::default();
    let mut now = Marks::default();
    let mut was = Vec::new();
    for (e, at) in events {
        match e {
            Event::Start(tag) => {
                was.push((now.clone(), out.len()));
                match tag {
                    Tag::Emphasis => now.italic = true,
                    Tag::Strong => now.bold = true,
                    Tag::Strikethrough => now.strike = true,
                    Tag::Link {
                        link_type,
                        dest_url,
                        title,
                        ..
                    } if title.is_empty() && !dest_url.is_empty() && plain(dest_url) => {
                        let mail = *link_type == LinkType::Email;
                        let to = if mail { "mailto:" } else { "" };
                        now.link = Some((to.to_owned() + dest_url).into());
                    }
                    _ => return None,
                }
            }
            Event::End(_) => {
                let (before, from) = was.pop()?;
                // One that says nothing would be lost.
                if from == out.len() {
                    return None;
                }
                now = before;
            }
            Event::Text(text) if plain(text) => out.push(text, &now),
            Event::Code(text) if plain(text) && !text.is_empty() => {
                let code = true;
                let marks = Marks {
                    code,
                    ..now.clone()
                };
                out.push(text, &marks);
            }
            Event::HardBreak => {
                let wrap = !s[at.clone()].starts_with('\\');
                let marks = Marks {
                    wrap,
                    ..now.clone()
                };
                out.push("\n", &marks);
            }
            Event::SoftBreak => {
                let wrap = true;
                let marks = Marks {
                    wrap,
                    ..now.clone()
                };
                out.push(" ", &marks);
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Lines of code.
fn code(how: &CodeBlockKind, events: &Events) -> Option<(Kind, Rich)> {
    let mut text = String::new();
    for (e, _) in events {
        let Event::Text(s) = e else {
            return None;
        };
        text.push_str(s);
    }
    let text = text.strip_suffix('\n').unwrap_or(&text);
    let name = match how {
        CodeBlockKind::Fenced(name) => name,
        CodeBlockKind::Indented => "",
    };
    let fits = !text.contains(['\r', '\0']) && plain(name);
    fits.then(|| (Kind::Code(lang(name)), Rich::from(text)))
}

/// What is read of a list, or of a table, before it is known whether there is
/// a way to say all of it.
#[derive(Default)]
struct Part {
    blocks: Vec<(Kind, Rich)>,
    pieces: Vec<Range<usize>>,
    numbers: Numbers,
}

/// How much of a file is about it, which is only there at its beginning.
fn front(s: &str) -> usize {
    let mut at = 0;
    for (i, line) in s.split_inclusive('\n').enumerate() {
        let text = line.trim_end();
        at += line.len();
        match i {
            0 if text != "---" => return 0,
            0 => {}
            1 if text.is_empty() => return 0,
            _ if text == "---" || text == "..." => return at,
            _ => {}
        }
    }
    0
}

/// What a file comes to.
pub fn file(s: &str) -> (Read, Defs) {
    let front = front(s);
    let mut out = Read::default();
    if front > 0 {
        raw(&mut out, s, 0..front);
    }
    // (Nothing in it depends on what is before it.)
    let rest = read(&s[front..], &Defs::new());
    let n = out.blocks.len();
    out.blocks.extend(rest.blocks);
    out.pieces.extend(rest.pieces.into_iter().map(|p| Piece {
        at: p.at.start + front..p.at.end + front,
        blocks: p.blocks.start + n..p.blocks.end + n,
    }));
    (out, defs(&s[front..]))
}

/// What some of a text is, as it is written; not if it is only space.
fn raw(out: &mut Read, s: &str, range: Range<usize>) -> bool {
    let Some(at) = lines_of(s, range) else {
        return false;
    };
    let text = s[at.clone()].replace("\r\n", "\n");
    let n = out.blocks.len();
    out.blocks.push((Kind::Raw, Rich::from(&*text)));
    let blocks = n..n + 1;
    out.pieces.push(Piece { at, blocks });
    true
}

/// A list, all of the events of which these are.
fn list(s: &str, events: &Events, depth: usize, part: &mut Part) -> Option<()> {
    let Event::Start(Tag::List(first)) = events[0].0 else {
        return None;
    };
    if depth > DEEPEST || first.is_some_and(|n| n != part.numbers.peek(depth) as u64) {
        return None;
    }
    let mut i = 1;
    while i + 1 < events.len() {
        let end = after(events, i);
        item(s, &events[i..end], first.is_some(), depth, part)?;
        i = end;
    }
    Some(())
}

fn item(s: &str, events: &Events, number: bool, depth: usize, part: &mut Part) -> Option<()> {
    let at = events[0].1.start;
    let within = &events[1..events.len() - 1];
    // What it says, as a paragraph or only as it is.
    let paragraph = matches!(within.first(), Some((Event::Start(Tag::Paragraph), _)));
    let (mut says, mut rest) = if paragraph {
        let end = after(within, 0);
        (&within[1..end - 1], &within[end..])
    } else {
        let lists = |e: &(Event, _)| matches!(e.0, Event::Start(Tag::List(_)));
        within.split_at(within.iter().position(lists).unwrap_or(within.len()))
    };
    let todo = match says.first() {
        Some((Event::TaskListMarker(done), _)) => Some(*done),
        _ => None,
    };
    let end = says.iter().map(|e| e.1.end).max().unwrap_or(at);
    if todo.is_some() {
        says = &says[1..];
    }
    let mut text = inline(s, says)?;
    // There is nothing to do in one that says nothing, as others read it.
    let empty = match s.get(says.first().map_or(0..0, |e| e.1.start..end)) {
        Some("[ ]") => Some(false),
        Some("[x]" | "[X]") => Some(true),
        _ => None,
    };
    let empty = empty.filter(|_| todo.is_none());
    if empty.is_some() || todo.is_some() && blank(text.text()) {
        text = Rich::default();
    }
    let list_ = match (todo.or(empty), number) {
        (Some(done), false) => List::Todo(done),
        (Some(_), true) if todo.is_some() => return None,
        (None, false) => List::Bullet,
        _ if empty.is_some() => return None,
        _ => List::Number,
    };
    let from = line_start(s, at);
    let blank_before = s[from..at].chars().all(|c| matches!(c, ' ' | '\t'));
    if !blank_before {
        return None;
    }
    let kind = Kind::Item { list: list_, depth };
    part.numbers.next(kind);
    part.blocks.push((kind, text));
    part.pieces.push(from..line_end(s, end.max(at)));
    let mut before = None;
    while let Some((Event::Start(Tag::List(first)), _)) = rest.first() {
        // Two of a sort would be one.
        if before == Some(first.is_some()) {
            return None;
        }
        before = Some(first.is_some());
        let end = after(rest, 0);
        list(s, &rest[..end], depth + 1, part)?;
        rest = &rest[end..];
    }
    rest.is_empty().then_some(())
}

/// How many cells a line of a table has, some of which may be too many.
fn cells_of(line: &str) -> usize {
    let line = line.trim();
    let mut kept = false;
    let mut bars = Vec::new();
    for (i, c) in line.char_indices() {
        if c == '|' && !kept {
            bars.push(i);
        }
        kept = c == '\\';
    }
    let inner = |&&i: &&usize| i > 0 && i + 1 < line.len();
    bars.iter().filter(inner).count() + 1
}

fn table(s: &str, events: &Events, id: u64, part: &mut Part) -> Option<()> {
    let Event::Start(Tag::Table(aligns)) = &events[0].0 else {
        return None;
    };
    let cols = aligns.len();
    let mut i = 1;
    while i + 1 < events.len() {
        let end = after(events, i);
        let row = &events[i..end];
        let from = line_start(s, row[0].1.start);
        let mut to = line_end(s, row[0].1.start);
        if cells_of(&s[from..to]) > cols {
            return None;
        }
        if i == 1 {
            // With the line that says how its columns are set.
            let more = s[to..].strip_prefix('\r').unwrap_or(&s[to..]);
            let more = more.strip_prefix('\n').unwrap_or(more);
            to = line_end(s, s.len() - more.len());
        }
        let mut k = 1;
        let mut col = 0;
        while k + 1 < row.len() {
            let end = after(row, k);
            let align = match aligns.get(col)? {
                Alignment::Center => Align::Center,
                Alignment::Right => Align::End,
                _ => Align::Start,
            };
            let kind = Kind::Cell {
                table: id,
                cols,
                align,
            };
            part.blocks.push((kind, inline(s, &row[k + 1..end - 1])?));
            col += 1;
            k = end;
        }
        (col == cols).then_some(())?;
        part.pieces.push(from..to);
        i = end;
    }
    Some(())
}

/// What a text comes to. Links may be by the names in `known` as well as by
/// its own.
pub fn read(s: &str, known: &Defs) -> Read {
    let known = |link: BrokenLink| {
        let to = known.get(&name(&link.reference))?;
        Some((CowStr::from(to.clone()), CowStr::from("")))
    };
    let parser = Parser::new_with_broken_link_callback(s, options(), Some(known));
    let events: Vec<_> = parser.into_offset_iter().collect();
    let mut out = Read::default();
    let mut upto = 0;
    let mut tables = 0;
    let mut numbers = Numbers::default();
    let mut i = 0;
    while i < events.len() {
        let end = after(&events, i);
        let own = &events[i..end];
        let range = own[0].1.clone();
        // What is between them is what nothing is said of, as the names of
        // links: on lines of its own.
        let from = line_start(s, range.start);
        if upto < from && raw(&mut out, s, upto..from) {
            numbers = Numbers::default();
        }
        let mut part = Part {
            numbers: numbers.clone(),
            ..Part::default()
        };
        let read = match &own[0].0 {
            Event::Start(Tag::Paragraph) => inline(s, &own[1..own.len() - 1]).map(|says| {
                part.blocks.push((Kind::Paragraph, says));
            }),
            Event::Start(Tag::Heading { level, .. }) => {
                let says = inline(s, &own[1..own.len() - 1]);
                let says = says.filter(|says| !says.text().contains('\n'));
                says.map(|says| part.blocks.push((Kind::Heading(*level as u8), says)))
            }
            Event::Start(Tag::List(first)) => {
                // After another of its sort it is kept apart.
                let last = out.blocks.last().map(|b| b.0);
                let sort = match last {
                    Some(Kind::Item { .. }) => out.blocks.iter().rev().find_map(|b| match b.0 {
                        Kind::Item { list, depth: 0 } => Some(list == List::Number),
                        _ => None,
                    }),
                    _ => None,
                };
                let apart = sort.is_some() && sort == Some(first.is_some());
                if apart {
                    part.numbers = Numbers::default();
                }
                let read = list(s, own, 0, &mut part);
                if read.is_some() && apart {
                    out.blocks.push((Kind::Paragraph, Rich::default()));
                }
                read
            }
            Event::Start(Tag::CodeBlock(how)) => code(how, &own[1..own.len() - 1]).map(|b| {
                part.blocks.push(b);
            }),
            Event::Start(Tag::Table(_)) => {
                tables += 1;
                table(s, own, tables, &mut part)
            }
            _ => None,
        };
        match read {
            Some(()) => {
                if part.pieces.is_empty() {
                    part.pieces.extend(lines_of(s, range.clone()));
                }
                let each = part.blocks.len() / part.pieces.len().max(1);
                let n = out.blocks.len();
                let is_list = matches!(part.blocks[0].0, Kind::Item { .. });
                out.blocks.append(&mut part.blocks);
                for (k, at) in part.pieces.drain(..).enumerate() {
                    let blocks = n + k * each..n + (k + 1) * each;
                    out.pieces.push(Piece { at, blocks });
                }
                numbers = match is_list {
                    true => part.numbers,
                    false => Numbers::default(),
                };
            }
            None => {
                raw(&mut out, s, from..range.end);
                numbers = Numbers::default();
            }
        }
        upto = out.pieces.last().map_or(0, |p| p.at.end).max(upto);
        i = end;
    }
    raw(&mut out, s, upto..s.len());
    out
}

/// What a text that comes from anywhere comes to: what there is no way to say
/// is what it looks like, line by line, as are lines that Markdown would take
/// for one.
pub fn blocks(s: &str) -> Vec<(Kind, Rich)> {
    let mut out = Vec::new();
    for (kind, says) in read(s, &Defs::new()).blocks {
        match kind {
            Kind::Raw => {
                let lines = says.text().split('\n');
                let lines = lines.filter(|l| !blank(l));
                out.extend(lines.map(|l| (Kind::Paragraph, Rich::from(l))));
            }
            Kind::Paragraph => {
                let mut from = 0;
                for (run, marks) in says.runs() {
                    if marks.wrap {
                        out.push((kind, says.slice(from..run.start)));
                        from = run.end;
                    }
                }
                out.push((kind, says.slice(from..says.len())));
            }
            kind => out.push((kind, says)),
        }
    }
    out.into_iter().map(|(k, r)| (k, unwrapped(&r))).collect()
}

/// A text on one line.
pub fn unwrapped(r: &Rich) -> Rich {
    r.with(0..r.len(), |m| m.wrap = false)
}

/// The flags that a space does not show, or not as anything else does.
pub const FLAGS: [Mark; 3] = [Mark::Bold, Mark::Italic, Mark::Strike];
