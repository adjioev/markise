//! The words of a text worth checking (ADR 0028 §2): UAX #29 word segments of the prose ranges,
//! without numbers, identifiers, addresses, acronyms and words in another script than the
//! dictionary's.

use std::ops::Range;

use icu_properties::props::Script;
use unicode_segmentation::UnicodeSegmentation;

use crate::lang::word_script;

/// Byte ranges (into `text`) of the words in `prose` (sorted byte ranges of `text`) that a
/// dictionary written in `script` should be asked about.
pub fn words(text: &str, prose: &[Range<usize>], script: Script) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    for r in prose {
        let Some(part) = text.get(r.clone()) else { continue };
        for (i, seg) in part.split_word_bound_indices() {
            let range = r.start + i..r.start + i + seg.len();
            if checkable(text, &range, script) {
                out.push(range);
            }
        }
    }
    out
}

/// Whether the segment at `range` is a word to check.
fn checkable(text: &str, range: &Range<usize>, script: Script) -> bool {
    let w = &text[range.clone()];
    w.chars().nth(1).is_some()
        && w.chars().any(char::is_alphabetic)
        && !has_non_word_char(w)
        && !next_to_at(text, range)
        && !is_acronym(w)
        && !has_inner_capital(w)
        && word_script(w) == Some(script)
}

/// Digits, `_`, `.` and `:` (numbers, identifiers, file and host names, `a:b`).
fn has_non_word_char(w: &str) -> bool {
    w.chars().any(|c| c.is_numeric() || matches!(c, '_' | '.' | ':'))
}

/// A word touching `@` is part of a mail address or a handle.
fn next_to_at(text: &str, range: &Range<usize>) -> bool {
    let before = text[..range.start].chars().next_back();
    let after = text[range.end..].chars().next();
    before == Some('@') || after == Some('@')
}

/// Capitals only (`HTML`, `NASA`). A word of a script without letter case (Arabic, Hebrew,
/// Devanagari, Hangul…) has no capitals and is no acronym.
fn is_acronym(w: &str) -> bool {
    w.chars().any(char::is_uppercase) && !w.chars().any(char::is_lowercase)
}

/// A capital after a small letter (`iPhone`, `camelCase`).
fn has_inner_capital(w: &str) -> bool {
    let mut lower = false;
    for c in w.chars() {
        if c.is_uppercase() && lower {
            return true;
        }
        lower = c.is_lowercase();
    }
    false
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)] // one prose range is the common case
mod tests {
    use super::*;

    fn found(text: &str, script: Script) -> Vec<&str> {
        words(text, &[0..text.len()], script)
            .into_iter()
            .map(|r| &text[r])
            .collect()
    }

    #[test]
    fn plain_words_are_found() {
        assert_eq!(
            found("Hello, wrld! It's fine.", Script::Latin),
            ["Hello", "wrld", "It's", "fine"]
        );
    }

    #[test]
    fn numbers_names_and_acronyms_are_skipped() {
        let t = "a 42 x86 snake_case example.com mail@host.org NASA iPhone camelCase ok";
        assert_eq!(found(t, Script::Latin), ["ok"]);
    }

    #[test]
    fn other_scripts_are_skipped() {
        assert_eq!(found("hello привет γεια", Script::Latin), ["hello"]);
        assert_eq!(found("hello привет", Script::Cyrillic), ["привет"]);
    }

    #[test]
    fn words_of_caseless_scripts_are_checked() {
        assert_eq!(found("مرحبا NASA", Script::Arabic), ["مرحبا"]);
        assert_eq!(found("שלום", Script::Hebrew), ["שלום"]);
        assert_eq!(found("नमस्ते", Script::Devanagari), ["नमस्ते"]);
        assert_eq!(found("안녕하세요", Script::Hangul), ["안녕하세요"]);
    }

    #[test]
    fn only_prose_ranges_are_read() {
        let t = "one `two` three";
        let r: Vec<&str> = words(t, &[0..4, 9..15], Script::Latin)
            .into_iter()
            .map(|r| &t[r])
            .collect();
        assert_eq!(r, ["one", "three"]);
    }
}
