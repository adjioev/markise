//! `NSSpellChecker` (ADR 0028 §1): the system's dictionaries, used from the spell thread only.
//!
//! Thread: AppKit's headers mark the spelling and substitutions panels (and their accessory
//! views) main-thread only and leave the checking calls used here (`checkSpellingOfString…`,
//! `guessesForWordRange…`, `availableLanguages`, `uniqueSpellDocumentTag`) unmarked; the
//! bindings follow those annotations (the panel accessors take a `MainThreadMarker`, these do
//! not). They are called from one thread, never concurrently, and never touch a panel.
//!
//! The spell thread is long-lived and has no run loop: every call runs in its own
//! autorelease pool, so objects AppKit autoreleases are freed right away.

use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::NSSpellChecker;
use objc2_foundation::{NSInteger, NSRange, NSString};

use crate::backend::Backend;

/// The most suggestions kept.
const MAX_SUGGESTIONS: usize = 6;

pub struct MacSpell {
    checker: Retained<NSSpellChecker>,
    /// A spell document of our own, so ignored words of other documents never apply.
    tag: NSInteger,
    languages: Option<Vec<String>>,
}

impl MacSpell {
    pub fn new() -> Self {
        autoreleasepool(|_| MacSpell {
            checker: NSSpellChecker::sharedSpellChecker(),
            tag: NSSpellChecker::uniqueSpellDocumentTag(),
            languages: None,
        })
    }

    fn languages(&mut self) -> &[String] {
        let checker = &self.checker;
        self.languages.get_or_insert_with(|| {
            autoreleasepool(|_| checker.availableLanguages().iter().map(|s| s.to_string()).collect())
        })
    }
}

impl Backend for MacSpell {
    fn resolve(&mut self, tag: &str) -> Option<String> {
        crate::lang::best_match(tag, self.languages())
    }

    fn check(&mut self, lang: &str, word: &str) -> bool {
        autoreleasepool(|_| self.check_now(lang, word))
    }

    fn suggest(&mut self, lang: &str, word: &str) -> Vec<String> {
        autoreleasepool(|_| self.suggest_now(lang, word))
    }
}

impl MacSpell {
    fn check_now(&self, lang: &str, word: &str) -> bool {
        let s = NSString::from_str(word);
        let l = NSString::from_str(lang);
        // SAFETY: `word_count` may be null (documented); the strings outlive the call.
        let r = unsafe {
            self.checker
                .checkSpellingOfString_startingAt_language_wrap_inSpellDocumentWithTag_wordCount(
                    &s,
                    0,
                    Some(&l),
                    false,
                    self.tag,
                    std::ptr::null_mut(),
                )
        };
        r.length == 0
    }

    fn suggest_now(&self, lang: &str, word: &str) -> Vec<String> {
        let s = NSString::from_str(word);
        let l = NSString::from_str(lang);
        let range = NSRange::new(0, s.length());
        let guesses = self
            .checker
            .guessesForWordRange_inString_language_inSpellDocumentWithTag(range, &s, Some(&l), self.tag);
        let mut out: Vec<String> = guesses.map_or_else(Vec::new, |g| g.iter().map(|s| s.to_string()).collect());
        out.truncate(MAX_SUGGESTIONS);
        out
    }
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)] // one prose range is the common case
mod tests {
    use super::*;

    /// Smoke test of the system checker, on the spell thread's terms (not the main thread).
    #[test]
    fn system_english_smoke() {
        let r = std::thread::spawn(|| {
            let mut m = MacSpell::new();
            let Some(lang) = m.resolve("en-US") else {
                eprintln!("skipped: the system has no English dictionary");
                return;
            };
            assert!(m.check(&lang, "spelling"));
            assert!(!m.check(&lang, "speling"));
            assert!(m.suggest(&lang, "speling").iter().any(|s| s == "spelling"));
        })
        .join();
        assert!(r.is_ok());
    }

    /// Smoke test of a Russian word next to English ones, each in its own dictionary, through
    /// the spell thread (no document language: English and Russian are the defaults).
    #[test]
    fn system_mixed_russian_and_english_smoke() {
        let has_ru = std::thread::spawn(|| MacSpell::new().resolve("ru").is_some())
            .join()
            .unwrap();
        if !has_ru {
            eprintln!("skipped: the system has no Russian dictionary");
            return;
        }
        let s = crate::Speller::spawn(crate::system_backend(), std::sync::Arc::new(|| {}), None);
        let text = "The speling of this sentence, и праверка этого предложения.";
        s.request(1, "", text.to_string(), vec![0..text.len()]);
        let got = ready_words(&s, 1);
        assert_eq!(got, ["speling", "праверка"]);
        let t = std::time::Instant::now();
        let v = loop {
            if let Some(v) = s.suggestions("", "праверка") {
                break v;
            }
            assert!(t.elapsed() < std::time::Duration::from_secs(10), "no suggestions");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert!(v.iter().any(|w| w == "проверка"), "Russian suggestions: {v:?}");
    }

    fn ready_words(s: &crate::Speller, key: u64) -> Vec<String> {
        let t = std::time::Instant::now();
        loop {
            if let crate::Lookup::Ready(m) = s.lookup(key) {
                return m.iter().map(|m| m.word.clone()).collect();
            }
            assert!(t.elapsed() < std::time::Duration::from_secs(10), "no result");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}
