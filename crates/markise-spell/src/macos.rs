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
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use super::*;
    use crate::{Lookup, Speller};

    /// One smoke test at a time: they share the process's `NSSpellChecker`.
    static SMOKE: Mutex<()> = Mutex::new(());

    fn smoke_lock() -> std::sync::MutexGuard<'static, ()> {
        SMOKE.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Smoke test of the system checker, on the spell thread's terms (not the main thread).
    #[test]
    fn system_english_smoke() {
        let _one = smoke_lock();
        let r = std::thread::spawn(|| {
            let mut m = MacSpell::new();
            let Some(lang) = m.resolve("en-US") else {
                crate::smoke::skipped("system_english_smoke", "no English dictionary", true);
                return;
            };
            assert!(m.check(&lang, "spelling"));
            assert!(!m.check(&lang, "speling"));
            assert!(m.suggest(&lang, "speling").iter().any(|s| s == "spelling"));
        })
        .join();
        assert!(r.is_ok());
    }

    /// The system checker with fixed preferred languages, so the smoke test does not depend on
    /// the machine's language settings.
    struct Preferring(MacSpell, Vec<String>);

    impl Backend for Preferring {
        fn resolve(&mut self, tag: &str) -> Option<String> {
            self.0.resolve(tag)
        }
        fn check(&mut self, lang: &str, word: &str) -> bool {
            self.0.check(lang, word)
        }
        fn suggest(&mut self, lang: &str, word: &str) -> Vec<String> {
            self.0.suggest(lang, word)
        }
        fn preferred_languages(&mut self) -> Vec<String> {
            self.1.clone()
        }
    }

    /// Smoke test of a Russian word next to English ones, each in its own dictionary, through
    /// the spell thread, for a user who prefers `en-US` only (Cyrillic: Russian by default).
    #[test]
    fn system_mixed_russian_and_english_smoke() {
        let _one = smoke_lock();
        let has_both = std::thread::spawn(|| {
            let mut m = MacSpell::new();
            m.resolve("en-US").is_some() && m.resolve("ru").is_some()
        })
        .join()
        .unwrap();
        if !has_both {
            let why = "no English or no Russian dictionary";
            crate::smoke::skipped("system_mixed_russian_and_english_smoke", why, false);
            return;
        }
        let factory: crate::BackendFactory =
            Arc::new(|| Box::new(Preferring(MacSpell::new(), vec!["en-US".to_string()])));
        let s = Speller::spawn(factory, Arc::new(|| {}), None);
        let text = "The speling of this sentence, и праверка этого предложения.";
        s.request(1, "", text.to_string(), vec![0..text.len()]);
        assert_eq!(ready_words(&s, 1), ["speling", "праверка"]);
        let v = suggestions(&s, "праверка");
        assert!(v.iter().any(|w| w == "проверка"), "Russian suggestions: {v:?}");
    }

    fn suggestions(s: &Speller, word: &str) -> Vec<String> {
        let t = Instant::now();
        loop {
            if let Some(v) = s.suggestions("", word) {
                return v;
            }
            assert!(t.elapsed() < Duration::from_secs(10), "no suggestions");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn ready_words(s: &Speller, key: u64) -> Vec<String> {
        let t = Instant::now();
        loop {
            if let Lookup::Ready(m) = s.lookup(key) {
                return m.iter().map(|m| m.word.clone()).collect();
            }
            assert!(t.elapsed() < Duration::from_secs(10), "no result");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
