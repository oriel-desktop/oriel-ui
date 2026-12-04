//! What a text is in Markdown, and in HTML, and what Markdown comes to: as
//! other programs are given it and give it, and as it is in files. Here is
//! what it becomes as it is typed, and HTML.
//!
//! Whatever a text says it says when it is read again. How it is marked is
//! kept as well but for what Markdown has no way to say, as spaces at the end
//! of what is bold, or a sign there with a letter after it.

#[path = "read.rs"]
mod read;
#[path = "write.rs"]
mod write;

use std::ops::Range;

use crate::doc::{Align, DEEPEST, Kind, Lang, List, Numbers, depth_of, lang, table_of};
use crate::rich::{Mark, Marks, Rich};
pub use read::blocks;
use read::unwrapped;
#[cfg(test)]
pub use write::to_markdown;
pub use write::{File, text};

/// How many of `c` the text begins with.
fn run(s: &str, c: char) -> usize {
    s.len() - s.trim_start_matches(c).len()
}

/// A link at the beginning of `s`: what it says, where it leads, and how long
/// it is.
fn link(s: &str) -> Option<(&str, String, usize)> {
    let mut depth = 0;
    let mut escaped = false;
    let close = s.char_indices().find_map(|(i, c)| {
        let was = escaped;
        escaped = c == '\\' && !was;
        match c {
            _ if was => {}
            '[' => depth += 1,
            ']' => depth -= 1,
            _ => {}
        }
        (depth == 0).then_some(i)
    })?;
    let says = &s[1..close];
    let rest = s[close + 1..].strip_prefix('(')?;
    let (to, len) = match rest.strip_prefix('<') {
        Some(inner) => {
            let end = inner.find(">)")?;
            (&inner[..end], end + 3)
        }
        None => {
            let end = rest.find(')')?;
            (&rest[..end], end + 1)
        }
    };
    let fits = !to.is_empty() && (rest.starts_with('<') || !to.contains([' ', '(']));
    (fits && !says.is_empty()).then(|| (says, to.to_owned(), close + 2 + len))
}

/// What level of a heading a line is, and what it says after that.
pub fn heading(s: &str) -> Option<(u8, &str)> {
    let level = run(s, '#');
    let text = s[level..].strip_prefix(' ')?;
    (1..=6).contains(&level).then_some((level as u8, text))
}

/// What is said of code where it begins, if that is what a line looks like.
pub fn fence(s: &str) -> Option<&str> {
    let c = ['`', '~'].into_iter().find(|&c| run(s, c) >= 3)?;
    let name = s.trim_start_matches(c).trim();
    let one = !s.contains('\n') && !name.contains(['`', '~']);
    one.then_some(name)
}

/// Whether a line is one across.
pub fn across(s: &str) -> bool {
    let s = s.trim();
    let of = |c: char| s.chars().all(|x| x == c || x == ' ' || x == '\t');
    s.len() >= 3
        && ['-', '*', '_']
            .into_iter()
            .any(|c| of(c) && s.matches(c).count() >= 3)
}

/// What a line of a list begins with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Marker {
    Bullet,
    Number(usize),
    Todo(bool),
}

/// How far a line is indented, what item of a list it looks like, and what
/// it says after that.
pub fn item(s: &str) -> Option<(usize, Marker, &str)> {
    let text = s.trim_start_matches([' ', '\t']);
    let before = &s[..s.len() - text.len()];
    let indent = before.chars().map(|c| if c == '\t' { 4 } else { 1 }).sum();
    if let Some(rest) = ["- ", "* ", "+ "].iter().find_map(|m| text.strip_prefix(m)) {
        for (mark, done) in [("[ ] ", false), ("[x] ", true), ("[X] ", true)] {
            if let Some(rest) = rest.strip_prefix(mark) {
                return Some((indent, Marker::Todo(done), rest));
            }
        }
        return Some((indent, Marker::Bullet, rest));
    }
    let digits = text.len() - text.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let rest = &text[digits..];
    let rest = rest
        .strip_prefix(". ")
        .or_else(|| rest.strip_prefix(") "))?;
    // (As many as there are no more than nine of is a number.)
    let n = text[..digits].parse().ok().filter(|_| digits <= 9)?;
    Some((indent, Marker::Number(n), rest))
}

/// Where in a line the cells of a table are, if it looks like one of one.
pub fn cells(s: &str) -> Option<Vec<Range<usize>>> {
    let mut out = Vec::new();
    let mut from = None;
    let mut kept = false;
    for (i, c) in s.char_indices() {
        // One that is kept from it is none of those between them.
        if c == '|' && !kept {
            if let Some(from) = from {
                out.push(from..i);
            }
            from = Some(i + 1);
        } else if from.is_none() && !c.is_whitespace() {
            return None;
        }
        kept = c == '\\';
    }
    // It ends with one as well.
    let ended = s[from?..].trim().is_empty();
    let trimmed = out.into_iter().map(|r| {
        let cell = &s[r.clone()];
        let start = r.start + cell.len() - cell.trim_start().len();
        start..start + cell.trim().len()
    });
    let out: Vec<_> = trimmed.collect();
    (ended && !out.is_empty()).then_some(out)
}

/// How deep each of some items is, if none is to be deeper than under the one
/// before it.
#[derive(Default)]
struct Depths(Vec<usize>);

impl Depths {
    fn next(&mut self, kind: Kind) -> Kind {
        let Kind::Item { list, depth } = kind else {
            self.0.clear();
            return kind;
        };
        while self.0.last().is_some_and(|&last| depth < last) {
            self.0.pop();
        }
        if self.0.last() != Some(&depth) {
            self.0.push(depth);
        }
        let depth = self.0.len() - 1;
        Kind::Item { list, depth }
    }
}

/// How many of the blocks from the first on are of one table.
fn of_table(blocks: &[(Kind, Rich)]) -> usize {
    let first = table_of(blocks[0].0);
    let same = blocks.iter().take_while(|b| table_of(b.0) == first);
    same.count()
}

fn escape(s: &str) -> String {
    let s = s.replace('&', "&amp;").replace('<', "&lt;");
    s.replace('>', "&gt;").replace('"', "&quot;")
}

fn html_of(r: &Rich) -> String {
    let mut out = String::new();
    let r = unwrapped(r);
    for (range, m) in r.runs() {
        let mut s = escape(&r.text()[range]);
        let tags = [
            (m.code, "code"),
            (m.strike, "s"),
            (m.italic, "em"),
            (m.bold, "strong"),
        ];
        for (_, tag) in tags.iter().filter(|t| t.0) {
            s = format!("<{tag}>{s}</{tag}>");
        }
        if let Some(to) = &m.link {
            s = format!("<a href=\"{}\">{s}</a>", escape(to));
        }
        out.push_str(&s.replace('\n', "<br>"));
    }
    out
}

/// Some items as lists, those that are deeper in the item before them.
fn html_items(items: &[(Kind, Rich)], depth: usize) -> String {
    let mut out = String::new();
    let mut open = None;
    let mut i = 0;
    while i < items.len() {
        let Kind::Item { list, .. } = items[i].0 else {
            break;
        };
        let tag = if list == List::Number { "ol" } else { "ul" };
        if open != Some(tag) {
            out.push_str(&open.map_or(String::new(), |t| format!("</{t}>")));
            out.push_str(&format!("<{tag}>"));
            open = Some(tag);
        }
        let under = |b: &&(Kind, Rich)| depth_of(b.0).is_some_and(|d| d > depth);
        let len = items[i + 1..].iter().take_while(under).count();
        let check = match list {
            List::Todo(true) => "<input type=\"checkbox\" checked disabled> ",
            List::Todo(false) => "<input type=\"checkbox\" disabled> ",
            _ => "",
        };
        let says = html_of(&items[i].1);
        let within = html_items(&items[i + 1..i + 1 + len], depth + 1);
        out.push_str(&format!("<li>{check}{says}{within}</li>"));
        i += 1 + len;
    }
    out + &open.map_or(String::new(), |t| format!("</{t}>"))
}

pub fn to_html(blocks: &[(Kind, Rich)]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < blocks.len() {
        let (kind, says) = &blocks[i];
        let tag = match kind {
            Kind::Raw if across(says.text()) => {
                out.push_str("<hr>");
                i += 1;
                continue;
            }
            Kind::Code(lang) => {
                let class = format!(" class=\"language-{}\"", escape(lang));
                let class = if lang.is_empty() { "" } else { &class };
                let says = escape(says.text());
                out.push_str(&format!("<pre><code{class}>{says}\n</code></pre>"));
                i += 1;
                continue;
            }
            Kind::Heading(n) => format!("h{n}"),
            Kind::Paragraph => "p".to_owned(),
            Kind::Raw => "pre".to_owned(),
            Kind::Item { .. } => {
                let of = blocks[i..].iter().take_while(|b| depth_of(b.0).is_some());
                let mut depths = Depths::default();
                let items: Vec<_> = of.map(|b| (depths.next(b.0), b.1.clone())).collect();
                out.push_str(&html_items(&items, 0));
                i += items.len();
                continue;
            }
            Kind::Cell { cols, .. } => {
                let len = of_table(&blocks[i..]);
                out.push_str("<table>");
                for (k, row) in blocks[i..i + len].chunks(*cols).enumerate() {
                    let tag = if k == 0 { "th" } else { "td" };
                    let cell = |b: &(Kind, Rich)| format!("<{tag}>{}</{tag}>", html_of(&b.1));
                    let cells: String = row.iter().map(cell).collect();
                    out.push_str(&format!("<tr>{cells}</tr>"));
                }
                out.push_str("</table>");
                i += len;
                continue;
            }
        };
        let says = match kind {
            Kind::Raw => escape(says.text()),
            _ => html_of(says),
        };
        out.push_str(&format!("<{tag}>{says}</{tag}>"));
        i += 1;
    }
    out
}

/// What the last of `before`, just typed, makes of it: the part that becomes
/// something, and what of that stays, marked so.
pub struct Rule {
    pub whole: Range<usize>,
    pub says: Range<usize>,
    pub becomes: Becomes,
}

#[derive(Debug, PartialEq)]
pub enum Becomes {
    Marked(&'static [Mark]),
    Link(String),
}

pub fn rule(before: &str) -> Option<Rule> {
    if before.ends_with(')') {
        let open = before.rfind("](")?;
        let from = before[..open].rfind('[')?;
        let (_, to, len) = link(&before[from..])?;
        return (from + len == before.len()).then_some(Rule {
            whole: from..before.len(),
            says: from + 1..open,
            becomes: Becomes::Link(to),
        });
    }
    // Ended by as many as it is begun with.
    let c = before.chars().next_back()?;
    let n = run_back(before, c);
    let marks = turns(c, n)?;
    let body = &before[..before.len() - n];
    let from = body.rfind(c).map(|last| last + 1)?;
    let says = &body[from..];
    let opens = run_back(&body[..from], c) == n;
    let fits = !says.is_empty() && says.trim() == says;
    (opens && fits).then(|| Rule {
        whole: from - n..before.len(),
        says: from..body.len(),
        becomes: Becomes::Marked(marks),
    })
}

/// What `n` of a sign turn on and off.
fn turns(c: char, n: usize) -> Option<&'static [Mark]> {
    match (c, n) {
        ('*', 1) => Some(&[Mark::Italic]),
        ('*', 2) => Some(&[Mark::Bold]),
        ('*', 3) => Some(&[Mark::Bold, Mark::Italic]),
        ('~', 2) => Some(&[Mark::Strike]),
        ('`', 1) => Some(&[Mark::Code]),
        _ => None,
    }
}

/// How many of `c` the text ends with.
fn run_back(s: &str, c: char) -> usize {
    s.len() - s.trim_end_matches(c).len()
}

/// What each line comes to by itself, but for those of a list or a table,
/// with empty ones being blocks: as tests say what there is.
#[cfg(test)]
pub fn lines(s: &str) -> Vec<(Kind, Rich)> {
    let sort = |l: &str| (item(l).is_some(), cells(l).is_some());
    let all: Vec<&str> = s.split('\n').collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < all.len() {
        let of = sort(all[i]);
        let n = match of {
            (false, false) => 1,
            _ => all[i..].iter().take_while(|l| sort(l) == of).count(),
        };
        let mut got = blocks(&all[i..i + n].join("\n"));
        if got.is_empty() {
            got.push((Kind::Paragraph, Rich::default()));
        }
        for (kind, says) in got {
            let kind = match kind {
                Kind::Cell { cols, align, .. } => Kind::Cell {
                    table: i as u64 + 1,
                    cols,
                    align,
                },
                kind => kind,
            };
            out.push((kind, says));
        }
        i += n;
    }
    out
}

#[cfg(test)]
pub fn line(s: &str) -> (Kind, Rich) {
    lines(s).swap_remove(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_typed_becomes_what_it_looks_like() {
        let found =
            |s: &str| rule(s).map(|r| (s[r.whole].to_owned(), s[r.says].to_owned(), r.becomes));
        let marked = |w: &str, s: &str, m: &'static [Mark]| {
            Some((w.to_owned(), s.to_owned(), Becomes::Marked(m)))
        };
        assert_eq!(found("a **b c**"), marked("**b c**", "b c", &[Mark::Bold]));
        assert_eq!(found("a *b*"), marked("*b*", "b", &[Mark::Italic]));
        assert_eq!(found("~~b~~"), marked("~~b~~", "b", &[Mark::Strike]));
        assert_eq!(found("中`b`"), marked("`b`", "b", &[Mark::Code]));
        let link = Some(("[b](u)".into(), "b".into(), Becomes::Link("u".into())));
        assert_eq!(found("a [b](u)"), link);
        for s in [
            "**b*", "a * b *", "**", "****", "*b *", "* b*", "``", "[b]", "(u)", "[](u)", "b**",
            "~b~", "[b](a b)", "***b**",
        ] {
            assert_eq!(found(s), None, "{s}");
        }
    }

    #[test]
    fn lists_and_the_rest_are_html_as_well() {
        let got = to_html(&lines("- a\n  1. b\n  2. c\n- [x] d\n1. e\nf"));
        let want = "<ul><li>a<ol><li>b</li><li>c</li></ol></li>\
                    <li><input type=\"checkbox\" checked disabled> d</li></ul>\
                    <ol><li>e</li></ol><p>f</p>";
        assert_eq!(got, want);
        let got = to_html(&lines("| a | **b** |\n|---|---|\n| c | d |"));
        assert!(got.starts_with("<table><tr><th>a</th><th><strong>b</strong></th></tr><tr><td>c"));
        let got = to_html(&[(Kind::Raw, "<b>\n> x".into())]);
        assert_eq!(got, "<pre>&lt;b&gt;\n&gt; x</pre>");
        let got = to_html(&[
            (Kind::Code("c"), "a<b\nc".into()),
            (Kind::Code(""), "x".into()),
            (Kind::Raw, "***".into()),
            (Kind::Paragraph, "a\nb".into()),
        ]);
        let want = "<pre><code class=\"language-c\">a&lt;b\nc\n</code></pre>\
                    <pre><code>x\n</code></pre><hr><p>a<br>b</p>";
        assert_eq!(got, want);
        // Where a line ended does not show.
        let (_, d) = File::open("**a\nb**".into());
        let says = d.get(0).says.clone();
        let got = to_html(&[(Kind::Paragraph, says)]);
        assert_eq!(got, "<p><strong>a b</strong></p>");
    }

    #[test]
    fn html_says_it_too() {
        let (kind, r) = line("## a **b & `<c>`** [d](http://x/?a=\"b\")");
        assert_eq!(
            to_html(&[(kind, r)]),
            "<h2>a <strong>b &amp; </strong><strong><code>&lt;c&gt;</code></strong> \
             <a href=\"http://x/?a=&quot;b&quot;\">d</a></h2>"
        );
    }
}
