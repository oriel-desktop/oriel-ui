//! Which language the session is in, as its environment says.

use std::sync::OnceLock;

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// What the messages are in, of the variables that say so the first set.
fn messages(get: &impl Fn(&str) -> Option<String>) -> Option<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().find_map(get)
}

/// A locale without what the characters are written in: `zh_CN`.
fn plain(locale: &str) -> &str {
    locale.split(['.', '@']).next().unwrap_or_default()
}

/// Whether words are shown in Chinese: of the languages asked for, the
/// ones of `LANGUAGE` in their order and then the locale's, the first that
/// is Chinese or English is. `LANGUAGE` says nothing in the C locale, as
/// gettext has it.
/// Taken once.
pub fn chinese() -> bool {
    static CHINESE: OnceLock<bool> = OnceLock::new();
    *CHINESE.get_or_init(|| is_chinese(variable))
}

fn is_chinese(get: impl Fn(&str) -> Option<String>) -> bool {
    let locale = messages(&get).unwrap_or_default();
    if matches!(plain(&locale), "C" | "POSIX") {
        return false;
    }
    let list = get("LANGUAGE").unwrap_or_default();
    list.split(':')
        .chain([locale.as_str()])
        .map(|l| plain(l).split('_').next().unwrap_or_default())
        .find(|l| matches!(*l, "zh" | "en"))
        == Some("zh")
}

/// The session's locale without what the characters are written in:
/// `zh_CN`, for the keys of desktop entries.
pub fn locale() -> String {
    plain(&messages(&variable).unwrap_or_default()).to_owned()
}

/// The session's language as desktop entries name it (`zh_CN`), and the
/// language alone (`zh`).
pub fn entry_languages() -> Vec<String> {
    let locale = locale();
    let language = locale.split('_').next().unwrap_or_default().to_owned();
    let mut out = vec![locale, language];
    out.dedup();
    out.retain(|l| !l.is_empty() && l != "C" && l != "POSIX");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chosen(set: &[(&str, &str)]) -> bool {
        is_chinese(|name| {
            let found = set.iter().find(|(n, _)| *n == name);
            found.map(|(_, v)| (*v).to_owned())
        })
    }

    #[test]
    fn the_first_language_it_has_is_taken() {
        assert!(chosen(&[("LANG", "zh_CN.UTF-8")]));
        assert!(chosen(&[("LANG", "zh_TW"), ("LC_TIME", "en_US")]));
        assert!(!chosen(&[
            ("LANG", "zh_CN.UTF-8"),
            ("LC_ALL", "en_US.UTF-8")
        ]));
        assert!(chosen(&[("LANGUAGE", "de:zh_CN:en"), ("LANG", "de_DE")]));
        assert!(!chosen(&[("LANGUAGE", "en_US:zh"), ("LANG", "zh_CN")]));
        assert!(chosen(&[("LANGUAGE", "de"), ("LANG", "zh_CN")]));
        assert!(chosen(&[("LANGUAGE", "zh_CN")]));
    }

    #[test]
    fn otherwise_it_is_english() {
        assert!(!chosen(&[]));
        assert!(!chosen(&[("LANG", "de_DE.UTF-8")]));
        assert!(!chosen(&[("LANGUAGE", "zh_CN"), ("LANG", "C.UTF-8")]));
        assert!(!chosen(&[("LC_ALL", "POSIX"), ("LANG", "zh_CN")]));
        // Not Chinese, for all that it begins like it.
        assert!(!chosen(&[("LANG", "zha_CN")]));
    }
}
