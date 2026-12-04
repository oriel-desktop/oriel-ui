use super::read::blocks;
use super::*;
use crate::doc::{Pos, Selection, fit, lang};

/// As it would be in a document.
fn made(kind: Kind, says: Rich) -> (Kind, Rich) {
    let b = fit(Rc::new(Block { id: 0, kind, says }));
    (kind, b.says.clone())
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn up_to(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    fn of<T: Clone>(&mut self, all: &[T]) -> T {
        all[self.up_to(all.len())].clone()
    }
}

/// What others read of it, which is what there is to say.
fn others(s: &str) -> Vec<(Kind, Rich)> {
    read::file(s).0.blocks
}

/// As it is read again: without what is not said, and which table is which.
fn kept(blocks: &[(Kind, Rich)]) -> Vec<(Kind, Rich)> {
    let mut depths = Depths::default();
    let mut table = (None, 0);
    let mut out = Vec::new();
    for (kind, says) in blocks {
        let kind = match depths.next(*kind) {
            Kind::Cell {
                table: t,
                cols,
                align,
            } => {
                if table.0 != Some(t) {
                    table = (Some(t), table.1 + 1);
                }
                let table = table.1;
                Kind::Cell { table, cols, align }
            }
            kind => {
                table.0 = None;
                kind
            }
        };
        let says = match kind {
            Kind::Raw | Kind::Code(_) => says.clone(),
            _ => says.slice(0..says.text().trim_end_matches(unsaid).len()),
        };
        // (What was about a file is that no more where it is not its first.)
        let about = kind == Kind::Raw && says.text().starts_with("---\n") && !out.is_empty();
        let kind = if about {
            Kind::Code(lang("yaml"))
        } else {
            kind
        };
        let comment = kind == Kind::Raw && says.text() == "<!-- -->";
        if !comment && !(kind == Kind::Paragraph && says.is_empty()) {
            out.push((kind, unwrapped(&says)));
        }
    }
    out
}

fn of(d: &Doc) -> Vec<(Kind, Rich)> {
    let blocks = (0..d.len()).map(|i| d.get(i));
    blocks.map(|b| (b.kind, b.says.clone())).collect()
}

fn edit(text: &str, f: impl FnOnce(&mut Doc)) -> String {
    let (file, mut doc) = File::open(text.into());
    f(&mut doc);
    file.write(&doc)
}

fn at(d: &Doc, says: &str) -> Pos {
    let mut all = (0..d.len()).map(|i| d.get(i));
    let b = all.find(|b| b.text().contains(says)).expect(says);
    Pos {
        block: b.id,
        at: b.text().find(says).unwrap() + says.len(),
    }
}

/// Types after what is said somewhere.
fn typed(text: &str, after: &str, more: &str) -> String {
    edit(text, |d| {
        d.select(Selection::at(at(d, after)));
        d.insert(more);
    })
}

const ODD: &str = "\
---
title: x
---

Title
=====
Some *text* with __bold__, `code` and a <https://auto.link/>.
Over two lines [by name][n].

* a
* b

  more of b

+ one
+ two

3) three
4) four

1) first
2) second
   on
   - [ ] under
   - [X] done

 a | b
---|:-:
1 | 2
| 3 | 4 |

> quote
> > more

    code

```rust
* a
1) b
```
Text ![image](x.png) and <b>HTML</b>.\x20\x20
[n]: http://n.org/ 'title'

[n]: http://n.org/

***
#### Four ####
Last line, with \\* &amp; &copy; signs.  \t
";

#[test]
fn what_is_not_changed_is_as_it_was() {
    let many = [
        ODD,
        "",
        "\n",
        "\n\n  \n",
        "a",
        "\n\na\n\n\n",
        "# h\ntext\n",
        "\u{feff}# h\n\ntext",
        "- a\n\n\n- b\n* c\n",
        "\ta\n",
        "```\nnever ended",
        "a\\\nb\n",
        "a\rb\r\r# h\r",
        "a\0b\n",
        "> - a\n>\n>   b\n",
        "- - a\n",
        "-\n\n  foo\n",
        "[a]: b\n",
        "[a]: b\ntext\n",
        "[^1]: note\n\n    more\n\ntext[^1]\n",
    ];
    for s in many {
        for s in [s.to_owned(), s.replace('\n', "\r\n")] {
            assert_eq!(edit(&s, |_| ()), s);
            // Nor what is done and undone.
            let undone = edit(&s, |d| {
                d.select(Selection::at(d.end()));
                d.insert("x");
                d.split();
                while d.undo() {}
            });
            assert_eq!(undone, s);
            // Nor what is made what it was.
            let back = edit(&s, |d| {
                d.select(Selection::at(d.start()));
                if !d.fixed() {
                    d.insert("x");
                    d.delete_back();
                }
            });
            assert_eq!(back, s);
        }
    }
}

/// Which lines of `a` are others in `b`.
fn changed<'a>(a: &'a str, b: &str) -> Vec<&'a str> {
    let (a, b): (Vec<_>, Vec<_>) = (a.split('\n').collect(), b.split('\n').collect());
    let front = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let most = a.len().min(b.len()) - front;
    let ends = a.iter().rev().zip(b.iter().rev());
    let back = ends.take(most).take_while(|(x, y)| x == y).count();
    a[front..a.len() - back].to_vec()
}

#[test]
fn only_what_is_changed_is_another() {
    for (after, line) in [
        ("Title", 2),
        ("lines", 1),
        ("one", 1),
        ("first", 1),
        ("on", 1),
        ("under", 1),
        ("done", 1),
        ("2", 1),
        ("3", 1),
        ("Four", 1),
        ("signs.", 1),
    ] {
        for text in [ODD.to_owned(), ODD.replace('\n', "\r\n")] {
            let got = typed(&text, after, "X");
            let what = changed(&text, &got);
            assert!(what.len() <= line.max(2), "{after}: {what:#?} of\n{got}");
            assert_eq!(got.contains('\r'), text.contains('\r'));
            let mut want = others(&text);
            let (_, mut d) = File::open(text.clone());
            d.select(Selection::at(at(&d, after)));
            d.insert("X");
            want = if want.is_empty() { want } else { of(&d) };
            assert_eq!(kept(&others(&got)), kept(&want), "{after}");
        }
    }
    // How it was written stays.
    assert_eq!(typed("* a\n* b\n", "a", "x"), "* ax\n* b\n");
    assert_eq!(typed("1) a\n1) b\n", "b", "x"), "1) a\n1) bx\n");
    assert_eq!(typed("-   a\n\n    - b\n", "b", "x"), "-   a\n\n    - bx\n");
    assert_eq!(typed("a\nb *c*\n", "c", "x"), "a\nb *cx*\n");
    assert_eq!(typed("- a\n  b\n", "b", "x"), "- a\n  bx\n");
    assert_eq!(typed("# h\ntext\n", "text", "x"), "# h\ntextx\n");
    assert_eq!(typed("text:\n- a\n", "text:", "x"), "text:x\n- a\n");
    assert_eq!(
        typed("a|b\n-|-\n1|2\n3|4", "1", "x"),
        "a|b\n-|-\n| 1x | 2 |\n3|4"
    );
    assert_eq!(typed("a|b\n-|-\n", "a", "x"), "| ax | b |\n-|-\n");
    assert_eq!(typed("a", "a", "x"), "ax");
    assert_eq!(typed("a\n\n\n\nb\n", "b", "x"), "a\n\n\n\nbx\n");
    let split = edit("* a\n* b\n", |d| {
        d.select(Selection::at(at(d, "a")));
        d.split();
        d.insert("n");
    });
    assert_eq!(split, "* a\n* n\n* b\n");
    assert_eq!(typed("- a\n\n b\n", "a", "x"), "- ax\n\n b\n");
    assert_eq!(typed("---\ntext\n", "text", "x"), "---\ntextx\n");
    let split = edit("a\r\n\r\nb\r\n", |d| {
        d.select(Selection::at(at(d, "a")));
        d.split();
        d.insert("n");
    });
    assert_eq!(split, "a\r\n\r\nn\r\n\r\nb\r\n");
    let done = edit("*  [ ] a\n*  b\n", |d| {
        d.turn_done(0);
    });
    assert_eq!(done, "*  [x] a\n*  b\n");
}

#[test]
fn others_read_what_is_written() {
    let p = |s: &str| (Kind::Paragraph, Rich::from(s));
    let i = |s: &str, list, depth| (Kind::Item { list, depth }, Rich::from(s));
    let c = |s: &str| {
        let kind = Kind::Cell {
            table: 1,
            cols: 1,
            align: Align::Start,
        };
        (kind, Rich::from(s))
    };
    use List::*;
    for (says, want) in [
        (vec![p("first"), p("second")], "first\n\nsecond"),
        (vec![i("a", Bullet, 0), p("after")], "- a\n\nafter"),
        (
            vec![c("a"), c("b"), p("after")],
            "| a |\n| --- |\n| b |\n\nafter",
        ),
        (vec![p("text"), p("---")], "text\n\n\\---"),
        (vec![p("> no quote")], "\\> no quote"),
        (vec![p("####### seven")], "####### seven"),
        (vec![p("#### x")], "\\#### x"),
        (vec![p("1986. a year")], "1986\\. a year"),
        (vec![p("<b>x</b> &amp; y")], "\\<b>x\\</b> \\&amp; y"),
        (
            vec![p("a_b_c 3 * 4 [x] #1 -- 100%")],
            "a_b_c 3 * 4 [x] #1 -- 100%",
        ),
        (vec![p("    far in")], "&#32;   far in"),
        (vec![p("a  "), p("b")], "a\n\nb"),
        (vec![p("a"), p(""), p("b")], "a\n\nb"),
        (vec![(Kind::Heading(1), "C #".into())], "# C \\#"),
        (vec![(Kind::Heading(1), "C\t#".into())], "# C\t\\#"),
        (vec![(Kind::Heading(2), "".into())], "##"),
        (vec![p("\u{3000}\u{3000}段")], "\u{3000}\u{3000}段"),
        (
            vec![
                i("a", Bullet, 0),
                i("b", Number, 1),
                i("c", Number, 2),
                i("d", Todo(true), 0),
            ],
            "- a\n  1. b\n     1. c\n- [x] d",
        ),
        (vec![i("a", Bullet, 0), i("", Bullet, 1)], "- a\n\n  -"),
        (vec![i("", Bullet, 0), i("", Bullet, 1)], "-\n  -"),
        (
            vec![i("", Todo(false), 0), i("b", Todo(true), 0)],
            "- [ ]\n- [x] b",
        ),
        (vec![i("[ ]", Bullet, 0)], "- \\[ \\]"),
        (vec![i("[ ]", Todo(false), 0)], "- [ ] [ ]"),
        (vec![i("[ ] x", Bullet, 0)], "- \\[ ] x"),
        (
            vec![i("a", Bullet, 0), p(""), i("b", Bullet, 0)],
            "- a\n\n* b",
        ),
        (
            vec![i("a", Number, 0), p(""), i("b", Number, 0)],
            "1. a\n\n1) b",
        ),
        (vec![p("[^1] x")], "\\[^1\\] x"),
    ] {
        let got = text(&says);
        assert_eq!(got, want);
        assert_eq!(kept(&others(&got)), kept(&says), "{got}");
    }
    let bold = |before: &str, says: &str, after: &str| {
        let mut r = Rich::from(before);
        let bold = true;
        r.push(
            says,
            &Marks {
                bold,
                ..Marks::default()
            },
        );
        r.push(after, &Marks::default());
        to_markdown(Kind::Paragraph, &r)
    };
    assert_eq!(bold("a", "b", "c"), "a**b**c");
    assert_eq!(bold("a", " b ", "c"), "a **b** c");
    assert_eq!(bold("", "重点：", "后文"), "**重点**：后文");
    assert_eq!(bold("他说", "“好”", "了"), "他说“**好**”了");
    assert_eq!(bold("", "重点：", " 后文"), "**重点：** 后文");
    assert_eq!(others("- [ ] [ ]"), [i("[ ]", Todo(false), 0)]);
    let mail = others("<a@b.c>").swap_remove(0).1;
    assert_eq!(mail.at(0).unwrap().link.as_deref(), Some("mailto:a@b.c"));
    // A link is one whatever of it is bold.
    let mut r = Rich::default();
    let linked = |bold, link: bool| Marks {
        bold,
        link: link.then(|| "u".into()),
        ..Marks::default()
    };
    r.push("a ", &linked(true, false));
    r.push("b", &linked(true, true));
    r.push(" c", &linked(false, true));
    assert_eq!(to_markdown(Kind::Paragraph, &r), "**a** [**b** c](u)");
    for s in [
        "`` `a ``",
        "***a** b*",
        "***a* b**",
        "**a *b***",
        "~~a **b**~~",
        "[a **b**](u)",
        "**a [b](u) c**",
        "**`x`**",
        "``a`b``",
        "<https://x.y/?a=b&c>",
        "[a](<b c>)",
        "a*b*c",
    ] {
        let was = blocks(s);
        let got = text(&was);
        assert!(alike(&others(&got)[0].1, &was[0].1), "{s}: {got}");
        assert_eq!(got.len(), s.len(), "{s}: {got}");
    }
}

#[test]
fn what_there_is_no_block_for_is_as_it_is_written() {
    let raw = |s: &str| {
        let got = others(s);
        assert!(got.iter().any(|b| b.0 == Kind::Raw), "{s}: {got:?}");
    };
    for s in [
        "> a",
        "***",
        "<div>",
        "a <b>b</b>",
        "![a](b)",
        "[a](b \"t\")",
        "a  \nb\n===",
        "- a\n\n  b",
        "- ```\n  b",
        "```\na\0b\n```",
        "- > a",
        "5. a",
        "[a]: b",
        "[^1]: note",
        "- - a",
        "- a\n  - b\n\n  * c",
        "[](u) a",
        "- 0\n  - 1\n    - 2\n      - 3\n        - 4\n          - 5\n            - 6\n              - 7\n                - 8",
        "| a |\n|---|\n| 1 | 2 |",
    ] {
        raw(s);
    }
    // It is not swallowed, nor does it swallow anything.
    let unended = edit("a\n\n```\nnever ended", |d| {
        d.select(Selection::at(d.end()));
        d.insert("after");
    });
    assert_eq!(unended, "a\n\n```\nnever ended\n```\n\nafter");
    let code = edit("- a\n\nb\n\n    code\n", |d| {
        d.select(Selection::at(at(d, "b")));
        d.delete_back();
        d.delete_back();
    });
    assert_eq!(code, "- a\n\n```\ncode\n```\n");
    // What is not at the beginning of a file is not what begins one.
    let moved = edit("a\n\n---\nb: c\n\n---\n", |d| {
        d.select(Selection {
            anchor: d.start(),
            head: at(d, "a"),
        });
        d.delete_back();
    });
    assert_eq!(others(&moved).len(), 3, "{moved}");
    let after = edit("---\na: b\n---\n\ntext\n", |d| {
        d.select(Selection::at(d.start()));
        d.split();
        d.insert("first");
    });
    assert_eq!(after, "first\n\n```yaml\n---\na: b\n---\n```\n\ntext\n");
    for s in [
        "---\n\na: b\n---\n",
        "x\n\n---\na: b\n\n---\n",
        "---\na: b\n",
    ] {
        let about = others(s).iter().any(|b| b.1.text().starts_with("---\n"));
        assert!(!about, "{s}");
    }
    let line = edit("a\n\nb\n\n---\n", |d| {
        d.select(Selection::at(d.start()));
        d.delete_on();
        d.insert("---");
        d.split();
    });
    assert_eq!(line, "\n---\n\nb\n\n---\n");
    let about = edit("", |d| d.paste(vec![(Kind::Raw, "---\na: b\n---".into())]));
    assert_eq!(about, "---\na: b\n---\n");
    let as_it_was = typed("---\n\nb\n\n---\n", "b", "x");
    assert_eq!(as_it_was, "---\n\nbx\n\n---\n");
    // Nor is a line what goes on from the name before it.
    let title = edit("[n]: u\ntext\n", |d| {
        let end = at(d, "text");
        d.select(Selection::at(Pos { at: 0, ..end }));
        d.insert("\"");
        d.select(Selection::at(at(d, "text")));
        d.insert("\"");
    });
    assert_eq!(title, "[n]: u\n\n\"text\"\n");
    // A name that is gone is no name.
    let (file, mut d) = File::open("[a][n] b\n\n[n]: u\n\nlast\n".into());
    let raw = (0..d.len()).find(|&i| d.get(i).kind == Kind::Raw).unwrap();
    let (anchor, head) = (d.start_of(raw), d.end_of(raw));
    d.select(Selection { anchor, head });
    d.delete_back();
    assert_eq!(file.write(&d), "[a](u) b\n\nlast\n");
}

#[test]
fn lines_of_code_are_written() {
    let code = |name: &str, s: &str| (Kind::Code(lang(name)), Rich::from(s));
    for (name, says, want) in [
        ("", "", "```\n```"),
        ("rust", "a\n  b", "```rust\na\n  b\n```"),
        ("", "a\n", "```\na\n\n```"),
        ("", "```\nx", "````\n```\nx\n````"),
        ("a`b", "x", "~~~a`b\nx\n~~~"),
        ("c\\*", "x", "```c\\\\\\*\nx\n```"),
        ("", "*a* &amp;", "```\n*a* &amp;\n```"),
    ] {
        let one = [code(name, says)];
        assert_eq!(text(&one), want);
        assert_eq!(others(want), one);
    }
    assert_eq!(others("    a\n\n      b\n\n"), [code("", "a\n\n  b")]);
    // As it was written, and only the lines that changed.
    for (was, after, want) in [
        ("~~~~ sh x\na\nb\n~~~~~\n", "b", "~~~~ sh x\na\nbX\n~~~~~\n"),
        ("    a\n\n      b\n", "a", "    aX\n\n      b\n"),
        ("\ta\n\tb\n", "a", "\taX\n\tb\n"),
        ("t\n```\na\n```\nu\n", "a", "t\n```\naX\n```\nu\n"),
        ("t\n```\na\n```\nu\n", "t", "tX\n```\na\n```\nu\n"),
        ("t\n```\na\n```\nu\n", "u", "t\n```\na\n```\nuX\n"),
        ("- t\n```\na\n```\n- u", "t", "- tX\n```\na\n```\n- u"),
        ("```\r\na\r\nb\r\n```\r\n", "a", "```\r\naX\r\nb\r\n```\r\n"),
    ] {
        assert_eq!(typed(was, after, "X"), want);
    }
    let ended = typed("```\na\n```", "a", "\n```\n");
    assert_eq!(ended, "````\na\n```\n\n````");
    let named = edit("```c\na\n```\n", |d| {
        let was = d.copied();
        assert!(was.is_empty());
        d.select(Selection::at(d.end_of(0)));
        d.leave_code();
        d.insert("x");
    });
    assert_eq!(named, "```c\na\n```\n\nx\n");
    // Blank lines of it are as they were, where they can be.
    let blank = typed("\ta\n\t\n\n    b\n", "a", "X");
    assert_eq!(blank, "\taX\n\t\n\n    b\n");
    // What others may take for where it ends is not in it.
    assert_eq!(
        typed("```\na\n```\n", "a", "\n```\t"),
        "````\na\n```\t\n````\n"
    );
    let within = typed("  ```c\n  a\n    b\n c\n  ```\n", "a", "X");
    assert_eq!(within, "  ```c\n  aX\n    b\n c\n  ```\n");
    // What was something else says nothing of how code is written.
    let code = edit("- a\n- b\n    - c\n\nd\n", |d| {
        d.select(Selection::at(at(d, "c")));
        d.delete_back();
        (0..2).for_each(|_| d.split());
        d.insert("```");
        d.split();
        d.insert("x\ny");
    });
    assert_eq!(code, "- a\n- b\n```\nx\ny\n```\n\nd\n");
    // Far in, after a list of which what was before it is now.
    let list = edit("- a\n\nb\n\n    c\n\nd\n", |d| {
        d.select(Selection::at(at(d, "b")));
        d.turn_list(List::Bullet);
        d.delete_back();
        d.select(Selection::at(at(d, "d")));
        d.insert("X");
    });
    assert_eq!(list, "- a\n\n-\n\n```\nc\n```\n\ndX\n");
    // What is far in is of what it comes after.
    for (s, want) in [
        ("    a\n\nb\n\n    c\n", "    a\n\n```\nc\n```\n"),
        ("[^1]: n\n\nb\n\n    c\n", "[^1]: n\n\n```\nc\n```\n"),
    ] {
        let gone = edit(s, |d| {
            d.select(Selection::at(at(d, "b")));
            d.delete_back();
            d.delete_back();
        });
        assert_eq!(gone, want);
    }
    assert_eq!(typed("\ta\n\t\n\n    b\n", "b", "X"), "\ta\n\t\n\n\tbX\n");
    assert_eq!(typed("    a\n", "a", "\n\nb"), "    a\n\n    b\n");
    // What is far in is not where it would be of something else.
    let item = edit("x\n\n    code\n", |d| d.turn_list(List::Bullet));
    assert_eq!(item, "- x\n\n```\ncode\n```\n");
}

#[test]
fn lines_end_within_a_block() {
    let p = |s: &str| (Kind::Paragraph, Rich::from(s));
    let i = |s: &str| {
        let list = List::Bullet;
        (Kind::Item { list, depth: 0 }, Rich::from(s))
    };
    for (says, want) in [
        (p("a\nb"), "a\\\nb"),
        (p("a\n\nb"), "a\\\n\\\nb"),
        (p("\na"), "\\\na"),
        (p("a\n  b"), "a\\\n&#32; b"),
        (p("a \nb"), "a \\\nb"),
        (p("a\n- b"), "a\\\n\\- b"),
        (p("a\n# b"), "a\\\n\\# b"),
        (p("a\n1. b"), "a\\\n1\\. b"),
        (p("a\\\nb"), "a\\\\\\\nb"),
        (p("a\n---"), "a\\\n\\---"),
        (i("a\nb"), "- a\\\n  b"),
    ] {
        assert_eq!(text(std::slice::from_ref(&says)), want);
        assert_eq!(kept(&others(want)), [says]);
    }
    let wrap = true;
    let mut r = Rich::from("a");
    r.push(
        " ",
        &Marks {
            wrap,
            ..Marks::default()
        },
    );
    r.push("|-", &Marks::default());
    assert_eq!(to_markdown(Kind::Paragraph, &r), "a\n\\|-");
    assert_eq!(text(&[p("a\nb\u{b}")]), "a\\\nb&#11;");
    // At the end of one there is none.
    assert_eq!(text(&[p("a\n\n")]), "a");
    assert_eq!(text(&[p("\n"), p("a")]), "a");
    // As it was written.
    assert_eq!(typed("a  \nb\\\nc\n", "c", "x"), "a  \nb\\\ncx\n");
    assert_eq!(typed("* a  \n  b\n", "a", "x"), "* ax  \n  b\n");
    let broken = edit("a b\n", |d| {
        d.select(Selection::at(at(d, "a")));
        d.break_line();
    });
    assert_eq!(broken, "a\\\n&#32;b\n");
}

/// Lists that come together, or nearly so, when what was between goes.
#[test]
fn lists_are_one_or_apart() {
    let gone = |s: &str, times: usize| {
        edit(s, |d| {
            d.select(Selection::at(at(d, "x")));
            (0..times).for_each(|_| d.delete_back());
        })
    };
    let i = |s: &str, list, depth| (Kind::Item { list, depth }, Rich::from(s));
    use List::*;
    let apart = gone("- a\n\nx\n\n- c\n", 1);
    assert_eq!(apart, "- a\n\n* c\n");
    let apart = gone("1. a\n\nx\n\n1. c\n", 1);
    assert_eq!(apart, "1. a\n\n1) c\n");
    // Not under it, however far in it was.
    let apart = gone("1. a\n\nx\n\n   - c\n", 1);
    assert_eq!(
        kept(&others(&apart)),
        [i("a", Number, 0), i("c", Bullet, 0)]
    );
    // With nothing between they are one, as they look.
    let one = gone("- a\n\nx\n\n* c\n", 2);
    assert_eq!(one, "- a\n- c\n");
}

const PIECES: [&str; 48] = [
    "a",
    "中",
    "，",
    "。",
    " ",
    " ",
    "*",
    "**",
    "`",
    "``",
    "~~",
    "[",
    "]",
    "(",
    ")",
    "](",
    "\\",
    "#",
    "# ",
    "word",
    "- ",
    "1. ",
    "[ ] ",
    "+ ",
    "\t",
    "|",
    "| ",
    "<",
    ">",
    "&",
    "_",
    "é",
    "👩‍👩‍👧",
    "!",
    "---",
    "```",
    "=",
    "&amp;",
    "<b>",
    "http://x",
    "[^1]",
    ":",
    "“",
    "”",
    "\u{3000}",
    "\u{a0}",
    "2",
    "\n",
];

fn any(rng: &mut Rng) -> Rich {
    let mut r = Rich::default();
    for _ in 0..rng.up_to(8) {
        let marks = Marks {
            bold: rng.up_to(3) == 0,
            italic: rng.up_to(3) == 0,
            strike: rng.up_to(5) == 0,
            code: rng.up_to(6) == 0,
            link: (rng.up_to(6) == 0)
                .then(|| rng.of(&["u", "a b", "x(y)", "<&>", "http://x"]).into()),
            wrap: rng.up_to(4) == 0,
        };
        for _ in 0..1 + rng.up_to(3) {
            r.push(rng.of(&PIECES), &marks);
        }
    }
    r
}

/// Whatever a text says, others read that of it, whatever it is in.
#[test]
fn what_it_says_is_never_lost() {
    let n = if std::env::var_os("LONG").is_some() {
        200_000
    } else {
        2500
    };
    let mut marked = (0, 0);
    for seed in 1..n {
        let rng = &mut Rng::new(seed);
        let plain = seed % 2 == 0;
        let r = match plain {
            false => any(rng),
            true => {
                let mut r = Rich::default();
                for _ in 0..1 + rng.up_to(6) {
                    let mut m = Marks::default();
                    for f in FLAGS {
                        m.set(f, rng.up_to(3) == 0);
                    }
                    r.push(rng.of(&["word ", "two words ", "字 "]), &m);
                }
                r
            }
        };
        let cell = Kind::Cell {
            table: 1,
            cols: 1,
            align: Align::Start,
        };
        let list = rng.of(&[List::Bullet, List::Number, List::Todo(true)]);
        let item = Kind::Item { list, depth: 0 };
        for kind in [Kind::Paragraph, Kind::Heading(2), cell, item] {
            let one = [made(kind, r.clone())];
            let s = text(&one);
            let got = kept(&others(&s));
            let want = kept(&one);
            let texts = |b: &[(Kind, Rich)]| -> Vec<_> {
                b.iter().map(|b| (b.0, b.1.text().to_owned())).collect()
            };
            assert_eq!(texts(&got), texts(&want), "{seed}: {s:?}");
            if plain {
                marked.1 += 1;
                marked.0 += usize::from(alike(&got[0].1, &want[0].1));
            }
        }
    }
    assert!(
        marked.0 * 100 > marked.1 * 97,
        "{marked:?} as they were marked"
    );
}

/// Blocks of all sorts, as they come, are what others read.
#[test]
fn blocks_are_kept_apart() {
    let n = if std::env::var_os("LONG").is_some() {
        100_000
    } else {
        2500
    };
    for seed in 1..n {
        let rng = &mut Rng::new(seed);
        let mut all = Vec::new();
        for table in 0..1 + rng.up_to(8) as u64 {
            let mut r = match rng.up_to(5) {
                0 => any(rng),
                1 => Rich::default(),
                _ => Rich::from(rng.of(&["a", "b c", "- x", "1. y", "---", "字"])),
            };
            r = r.slice(0..r.text().trim_end().len());
            match rng.up_to(9) {
                0 | 1 => all.push((Kind::Paragraph, r)),
                2 => all.push((Kind::Heading(1 + rng.up_to(6) as u8), r)),
                3 => {
                    let cols = 1 + rng.up_to(2);
                    let align = rng.of(&[Align::Start, Align::Center, Align::End]);
                    let kind = Kind::Cell { table, cols, align };
                    all.extend(vec![(kind, r); cols * (1 + rng.up_to(2))]);
                }
                4 if rng.up_to(2) == 0 => {
                    let says = Rich::from(rng.of(&CODES));
                    let name = rng.of(&["", "rust", "a b", "c++", "`", "~~~", "&amp;"]);
                    all.push((Kind::Code(lang(name)), says));
                }
                4 => {
                    let raw = rng.of(&RAWS);
                    all.push((Kind::Raw, raw.into()));
                }
                _ => {
                    let list = rng.of(&[
                        List::Bullet,
                        List::Number,
                        List::Todo(false),
                        List::Todo(true),
                    ]);
                    let depth = rng.up_to(4);
                    all.push((Kind::Item { list, depth }, r));
                }
            }
        }
        let all: Vec<_> = all.into_iter().map(|(k, r)| made(k, r)).collect();
        let s = text(&all);
        let texts = |b: Vec<(Kind, Rich)>| -> Vec<_> {
            b.into_iter()
                .map(|b| (b.0, b.1.text().to_owned()))
                .collect()
        };
        let (got, want) = (texts(kept(&others(&s))), texts(kept(&all)));
        assert_eq!(got, want, "{seed}: {s}\n{s:?}");
        // It is written so again.
        assert_eq!(edit(&s, |_| ()), s);
    }
}

const CODES: [&str; 12] = [
    "",
    "a",
    "\na\n\n  b\n",
    "\n\n",
    "```",
    "~~~~\n```\nx",
    "    far",
    "\ttab\n ",
    "- x\n1. y\n> z",
    "---\na: b\n---",
    "<div>\n\n</div>",
    "[n]: u",
];

const RAWS: [&str; 8] = [
    "> quote\n> - x",
    "***",
    "<div>\nx\n</div>",
    "![a](b)",
    "<!-- x -->",
    "5. five",
    "- a\n\n  b",
    "a <b>b</b>",
];

/// Whatever is done to a file, others read what the document then is, and
/// what nothing was done to is in it as it was.
#[test]
fn files_are_what_they_are_made() {
    let n = if std::env::var_os("LONG").is_some() {
        40_000
    } else {
        400
    };
    let texts = [
        ODD,
        "- a\n  - b\n    1. c\n    2. d\n\n  - e\n- f\n\ntext\n- [ ] g\n",
        "1.  a\n2.  b\n    wrap\n\n    - c\n\n  text\n\n10. x\n",
        "* a\n\n\n+ b\n\n1. c\n\n1) d\n\n    code\n\n> q\n\nlast",
        "a|b\n-|-\n1|2\n\n| c |\n|---|\n| d |\n\n```\nnever\n",
        "[n]: u\ntext [n] and\nmore [t][n]\n\n# h\nx\n## i\ny\n",
        "- a\n- b\n\n    - c\n-\n- d\n\n***\n<div>\n\nx\n",
        "a\\\nb  \nc\n\n    code\n\n    more\n\n- d\\\n  e\n\n~~~ sh\nx\n~~~\ntext\n```\ny",
        "\u{feff}\n\n  a\n\n   # h\n   - x\n   - y\n\n   | t |\n   |---|\n   | u |\n",
    ];
    for seed in 1..n {
        let rng = &mut Rng::new(seed);
        let s = rng.of(&texts);
        let s = if rng.up_to(4) == 0 {
            s.replace('\n', "\r\n")
        } else {
            s.to_owned()
        };
        let (file, mut d) = File::open(s.clone());
        for step in 0..1 + rng.up_to(12) {
            let place = |d: &Doc, rng: &mut Rng| {
                let i = rng.up_to(d.len());
                let text = d.get(i).text();
                let at = text.floor_char_boundary(rng.up_to(text.len() + 1));
                Pos {
                    block: d.get(i).id,
                    at,
                }
            };
            let head = place(&d, rng);
            let anchor = if rng.up_to(3) == 0 {
                place(&d, rng)
            } else {
                head
            };
            d.select(Selection { anchor, head });
            match rng.up_to(23) {
                0 => d.insert(rng.of(&PIECES)),
                1 => d.insert("x"),
                2 | 3 => d.split(),
                4 => d.delete_on(),
                5 | 6 => d.delete_back(),
                7 => d.toggle(rng.of(&[Mark::Bold, Mark::Italic, Mark::Code])),
                8 => drop(d.indent(true)),
                9 => drop(d.indent(false)),
                10 => d.turn_list(rng.of(&[List::Bullet, List::Number, List::Todo(false)])),
                11 => drop(d.turn_all_done()),
                12 => drop(d.add_row(seed % 2 == 0)),
                13 => drop(d.undo()),
                14 => {
                    let copied = d.copied();
                    d.select(Selection::at(place(&d, rng)));
                    d.paste(copied);
                }
                15 => drop(d.turn_align()),
                16 => d.break_line(),
                17 => drop(d.indent_code(seed % 2 == 0)),
                18 => drop(d.leave_code()),
                19 => d.insert(rng.of(&["a\nb", "\n", "  x\n"])),
                20 => {
                    d.insert(rng.of(&["```", "~~~ rs", "---", "* * *"]));
                    d.split();
                }
                21 => d.paste(vec![(Kind::Code(lang("c")), rng.of(&CODES).into())]),
                _ => d.paste(blocks("x\ny\n\n```\nz\n```")),
            }
            d.check();
            let got = file.write(&d);
            let flat = |b: Vec<(Kind, Rich)>| -> Vec<_> {
                b.into_iter()
                    .map(|b| (b.0, b.1.text().to_owned()))
                    .collect()
            };
            let want = flat(kept(&of(&d)));
            let read = flat(kept(&others(got.trim_start_matches('\u{feff}'))));
            assert_eq!(read, want, "{seed}/{step}: {got}\n{got:?}\nof {s:?}");
        }
        while d.undo() {}
        assert_eq!(file.write(&d), s, "{seed}");
    }
}
