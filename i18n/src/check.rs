//! What is asked of a program's words in a test of its own, since the
//! compiler does not see it.

use std::collections::BTreeSet;
use std::path::Path;

use crate::{COMMON, Msg};

/// What is wrong with the words of a program whose source is in `dir`, one
/// line for each thing: words told twice, or common ones told again, whose
/// Chinese has other places than the English, or that nothing in the
/// source uses; and Chinese in the
/// source itself, outside its comments and tests, rather than in the table
/// (`lang.rs`).
pub fn check(words: &[Msg], dir: &Path) -> Vec<String> {
    let mut source = String::new();
    let mut wrong = Vec::new();
    read(dir, &mut source, &mut wrong);
    for (i, w) in words.iter().enumerate() {
        if words[..i]
            .iter()
            .any(|o| (o.about, o.english) == (w.about, w.english))
        {
            wrong.push(format!("{} is in the table twice", name(w)));
        }
        if COMMON
            .iter()
            .any(|o| (o.about, o.english) == (w.about, w.english))
        {
            wrong.push(format!("{} is among the common words", name(w)));
        }
        if places(w.english) != places(w.chinese) {
            wrong.push(format!("{} has other places in Chinese", name(w)));
        }
    }
    // Those told with what they are about are taken out as they are
    // found, so that they do not count as the same words told plainly.
    let (about, plain): (Vec<&Msg>, Vec<&Msg>) = words.iter().partition(|w| !w.about.is_empty());
    for w in about.into_iter().chain(plain) {
        let used = name(w);
        if !source.contains(&used) {
            wrong.push(format!("{used} is not used"));
        } else if !w.about.is_empty() {
            source = source.replace(&used, "");
        }
    }
    wrong
}

/// The words as they are written in the source.
fn name(w: &Msg) -> String {
    match w.about {
        "" => format!("{:?}", w.english),
        about => format!("{about:?} | {:?}", w.english),
    }
}

/// The places to put something in, however often each is there.
fn places(text: &str) -> BTreeSet<u8> {
    text.as_bytes()
        .windows(2)
        .filter(|w| w[0] == b'%' && w[1].is_ascii_digit())
        .map(|w| w[1])
        .collect()
}

/// Adds the source in `dir`, without comments, tests and the table, and
/// says where there is Chinese in it.
fn read(dir: &Path, source: &mut String, wrong: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        wrong.push(format!("{} cannot be read", dir.display()));
        return;
    };
    for path in entries.flatten().map(|e| e.path()) {
        if path.is_dir() {
            read(&path, source, wrong);
        } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("lang.rs") {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            for (n, line) in text.lines().enumerate() {
                if line == "#[cfg(test)]" {
                    break;
                }
                let line = line.trim();
                if line.starts_with("//") {
                    continue;
                }
                if line.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)) {
                    wrong.push(format!("{}:{}: {line}", path.display(), n + 1));
                }
                source.push_str(line);
                source.push('\n');
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORDS: &[Msg] = crate::words! {
        "Light" => "亮",
        "weight" | "Light" => "轻",
        "%1 of %2" => "%1 之",
        "Say \"it\"" => "说",
        "Say \"it\"" => "说",
        "Cancel" => "算了",
    };

    #[test]
    fn what_the_compiler_does_not_see_is_found() {
        let dir = std::env::temp_dir().join(format!("oriel-i18n-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("pages")).unwrap();
        std::fs::write(
            dir.join("main.rs"),
            "// 注释\nfn a() { tr!(\"weight\" | \"Light\"); tr!(\"Say \\\"it\\\"\"); tr!(\"Cancel\") }\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("pages/one.rs"),
            "fn b() { tr!(\"%1 of %2\", 1, 2) }\nfn c() { \"设置\" }\n\
             #[cfg(test)]\nmod tests { fn d() { \"测试\" } }\n",
        )
        .unwrap();
        std::fs::write(dir.join("lang.rs"), "\"Light\" => \"亮\"").unwrap();
        let mut wrong = check(WORDS, &dir);
        std::fs::remove_dir_all(&dir).unwrap();
        wrong.sort();
        let here = format!("{}/pages/one.rs:2: fn c() {{ \"设置\" }}", dir.display());
        let mut expected = vec![
            here.as_str(),
            r#""%1 of %2" has other places in Chinese"#,
            r#""Cancel" is among the common words"#,
            r#""Light" is not used"#,
            r#""Say \"it\"" is in the table twice"#,
        ];
        expected.sort();
        assert_eq!(wrong, expected);
    }

    #[test]
    fn the_common_words_are_told_once_and_alike() {
        for (i, w) in COMMON.iter().enumerate() {
            let again = |o: &Msg| (o.about, o.english) == (w.about, w.english);
            assert!(!COMMON[..i].iter().any(again), "{} twice", name(w));
            assert_eq!(places(w.english), places(w.chinese), "{}", name(w));
        }
    }
}
