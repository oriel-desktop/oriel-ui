//! The words a program shows, in English and Chinese.
//!
//! They are written in English where they are used, `tr!("Wallpaper")`,
//! and in Chinese in one table of the program's, by the English: a
//! `pub const WORDS` in its module `lang`, which is where the macros here
//! look, and then among the words every program has ([`COMMON`]), so that
//! they say them alike. They look while compiling, so words the table lacks, or that are
//! given more or less to put in than they have places for, do not compile.
//! Where one English is two things in Chinese, what it is about stands
//! before it, in the table and where it is used alike: `"wifi" | "Open"`.
//!
//! ```
//! mod lang {
//!     pub use oriel_ui_i18n::{Msg, count, msg, tr};
//!
//!     pub const WORDS: &[Msg] = oriel_ui_i18n::words! {
//!         "Open" => "打开",
//!         "wifi" | "Open" => "开放",
//!         "%1 of %2" => "%2 中的 %1",
//!         "%1 hour" => "%1 小时",
//!         "%1 hours" => "%1 小时",
//!     };
//! }
//! use lang::{Msg, count, msg, tr};
//!
//! # fn main() {
//! let plain: &'static str = tr!("Open");
//! let about: &'static str = tr!("wifi" | "Open");
//! let filled: String = tr!("%1 of %2", 3, "seven");
//! let many: String = count!(2, "%1 hour", "%1 hours");
//! // Words for a table or an argument, turned into text where they show.
//! const LATER: Msg = msg!("Open");
//! assert_eq!(LATER.text(), plain);
//! # let _ = (about, filled, many);
//! # }
//! ```
//!
//! Words that are not there do not compile, nor do those given too little:
//!
//! ```compile_fail,E0080
//! # mod lang { pub const WORDS: &[oriel_ui_i18n::Msg] = oriel_ui_i18n::words! { "Open" => "打开" }; }
//! # fn main() {
//! oriel_ui_i18n::tr!("Opne");
//! # }
//! ```
//!
//! ```compile_fail,E0080
//! # mod lang { pub const WORDS: &[oriel_ui_i18n::Msg] = oriel_ui_i18n::words! { "%1 of %2" => "%2 中的 %1" }; }
//! # fn main() {
//! oriel_ui_i18n::tr!("%1 of %2", 1);
//! # }
//! ```
//!
//! What cannot be seen while compiling, such as words in the table that
//! nothing uses, is for a test of the program's to ask of [`check`].

use std::fmt::{Display, Write};

mod check;
pub mod date;
mod language;

pub use check::check;
pub use common::COMMON;
pub use language::{chinese, entry_languages, locale};

/// Words in both languages. Made by `words!` and found by `msg!`, so that
/// something that takes a `Msg` is never given words that have no Chinese.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Msg {
    /// What it is about, where the English alone does not tell; else empty.
    about: &'static str,
    english: &'static str,
    chinese: &'static str,
}

impl Msg {
    #[doc(hidden)]
    pub const fn new(about: &'static str, english: &'static str, chinese: &'static str) -> Msg {
        Msg {
            about,
            english,
            chinese,
        }
    }

    /// The words in English, by which a program of the desktop's that is
    /// told them in the session's language knows them.
    pub const fn english(self) -> &'static str {
        self.english
    }

    /// The words in the session's language.
    pub fn text(self) -> &'static str {
        match chinese() {
            true => self.chinese,
            false => self.english,
        }
    }

    /// The words in the session's language with the first of `args` in
    /// place of `%1`, the second of `%2`, and so on. What is put in is left
    /// as it is, a `%1` in it included.
    pub fn with(self, args: &[&dyn Display]) -> String {
        fill(self.text(), args)
    }

    /// How many places there are to put something in: the highest number
    /// after a `%`.
    #[doc(hidden)]
    pub const fn places(self) -> usize {
        let text = self.english.as_bytes();
        let (mut most, mut i) = (0, 1);
        while i < text.len() {
            if text[i - 1] == b'%' && text[i].is_ascii_digit() {
                let n = (text[i] - b'0') as usize;
                if n > most {
                    most = n;
                }
            }
            i += 1;
        }
        most
    }
}

fn fill(text: &str, args: &[&dyn Display]) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let place = rest
            .bytes()
            .next()
            .filter(u8::is_ascii_digit)
            .and_then(|d| args.get(usize::from(d - b'0').checked_sub(1)?));
        match place {
            Some(arg) => {
                let _ = write!(out, "{arg}");
                rest = &rest[1..];
            }
            None => out.push('%'),
        }
    }
    out + rest
}

const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// The words that are these, of the program's table or else of the common
/// one, where they have to be; asked while compiling, by the macros.
#[doc(hidden)]
pub const fn find(words: &[Msg], about: &str, english: &str) -> Msg {
    if let Some(msg) = among(words, about, english) {
        return msg;
    }
    if let Some(msg) = among(COMMON, about, english) {
        return msg;
    }
    panic!("these words are neither in the table (WORDS, in lang.rs) nor among the common ones")
}

const fn among(words: &[Msg], about: &str, english: &str) -> Option<Msg> {
    let mut i = 0;
    while i < words.len() {
        if same(words[i].english, english) && same(words[i].about, about) {
            return Some(words[i]);
        }
        i += 1;
    }
    None
}

/// A table of words: `"English" => "Chinese"`, or `"about" | "English" =>
/// "Chinese"` where what it is about has to be told.
#[macro_export]
macro_rules! words {
    ($($a:literal $(| $b:literal)? => $chinese:literal),* $(,)?) => {
        &[$($crate::entry!($a $(| $b)? => $chinese)),*]
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! entry {
    ($english:literal => $chinese:literal) => {
        $crate::Msg::new("", $english, $chinese)
    };
    ($about:literal | $english:literal => $chinese:literal) => {
        $crate::Msg::new($about, $english, $chinese)
    };
}

// After the macro it is made with.
mod common;

/// Words of the program's table, as a [`Msg`].
// A const of its own rather than a `const { }`, which is not looked at
// when the program is only checked.
#[allow(clippy::crate_in_macro_def)] // the table is the program's
#[macro_export]
macro_rules! msg {
    ($english:literal) => {{
        const MSG: $crate::Msg = $crate::find(crate::lang::WORDS, "", $english);
        MSG
    }};
    ($about:literal | $english:literal) => {{
        const MSG: $crate::Msg = $crate::find(crate::lang::WORDS, $about, $english);
        MSG
    }};
}

/// Words of the program's table as text in the session's language: a
/// `&'static str`, or with what goes in their places a `String`.
#[macro_export]
macro_rules! tr {
    ($a:literal $(| $b:literal)? $(,)?) => {{
        const _: () = assert!(
            $crate::msg!($a $(| $b)?).places() == 0,
            "these words have places that are given nothing"
        );
        $crate::msg!($a $(| $b)?).text()
    }};
    ($a:literal $(| $b:literal)?, $($arg:expr),+ $(,)?) => {{
        const GIVEN: &[&str] = &[$(stringify!($arg)),+];
        const _: () = assert!(
            $crate::msg!($a $(| $b)?).places() == GIVEN.len(),
            "these words have more or fewer places than are given something"
        );
        $crate::msg!($a $(| $b)?).with(&[$(&$arg),+])
    }};
}

/// One of two words by how many there are, with the number in their place.
#[macro_export]
macro_rules! count {
    ($n:expr, $one:literal, $many:literal $(,)?) => {{
        let n = $n;
        if n == 1 {
            $crate::tr!($one, n)
        } else {
            $crate::tr!($many, n)
        }
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORDS: &[Msg] = words! {
        "Open" => "打开",
        "wifi" | "Open" => "开放",
        "%1 of %2" => "%2 中的 %1",
        "Battery %1%" => "电量 %1%",
    };

    #[test]
    fn one_english_is_two_things() {
        assert_eq!(find(WORDS, "", "Open").chinese, "打开");
        assert_eq!(find(WORDS, "wifi", "Open").chinese, "开放");
    }

    #[test]
    fn places_are_counted() {
        let places = |english| find(WORDS, "", english).places();
        assert_eq!(places("Open"), 0);
        assert_eq!(places("%1 of %2"), 2);
        assert_eq!(places("Battery %1%"), 1);
    }

    #[test]
    fn what_is_put_in_is_left_as_it_is() {
        assert_eq!(fill("%2 中的 %1", &[&"%2", &7]), "7 中的 %2");
        assert_eq!(fill("电量 %1%", &[&80]), "电量 80%");
        assert_eq!(fill("100% of %3", &[&1]), "100% of %3");
        assert_eq!(fill("%0 %", &[&1]), "%0 %");
    }
}
