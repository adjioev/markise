//! Dictionaries behind one trait (ADR 0028 §1).

use std::collections::HashSet;
use std::sync::Arc;

/// A spell checker. It lives on the spell thread only (it need not be `Send`: the platform
/// checkers are thread-bound objects), and is created there by a [`BackendFactory`].
pub trait Backend {
    /// The backend's own name of the dictionary that suits the language `tag` (BCP 47 or
    /// POSIX), `None` when it has none.
    fn resolve(&mut self, tag: &str) -> Option<String>;
    /// Whether `word` is spelled correctly in dictionary `lang` (a name from [`Backend::resolve`]).
    fn check(&mut self, lang: &str, word: &str) -> bool;
    /// Corrections for `word`, best first.
    fn suggest(&mut self, lang: &str, word: &str) -> Vec<String>;
    /// The user's preferred languages, most preferred first, that pick the dictionary of a
    /// script (ADR 0028 §2). The system's by default; fixed for test backends.
    fn preferred_languages(&mut self) -> Vec<String> {
        crate::lang::preferred_languages()
    }
}

/// Creates the backend on the spell thread.
pub type BackendFactory = Arc<dyn Fn() -> Box<dyn Backend> + Send + Sync>;

/// The system's spell checker: `NSSpellChecker` on macOS, `ISpellChecker` on Windows (Hunspell
/// dictionaries where it is unavailable), Hunspell dictionaries elsewhere.
pub fn system_backend() -> BackendFactory {
    Arc::new(platform_backend)
}

#[cfg(target_os = "macos")]
fn platform_backend() -> Box<dyn Backend> {
    Box::new(crate::macos::MacSpell::new())
}

#[cfg(windows)]
fn platform_backend() -> Box<dyn Backend> {
    match crate::win_spell::WinSpell::new() {
        Some(b) => Box::new(b),
        None => Box::new(crate::hunspell::Hunspell::system()),
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn platform_backend() -> Box<dyn Backend> {
    Box::new(crate::hunspell::Hunspell::system())
}

/// Fixed word lists, one per language (tests, tools): a word is correct when it is in its
/// language's list, as written or in small letters; suggestions are the listed words of the
/// same length. Its preferred languages are fixed too (none unless [`WordList::preferring`]),
/// so results never depend on the machine.
#[derive(Clone, Debug)]
pub struct WordList {
    langs: Vec<(String, HashSet<String>)>,
    preferred: Vec<String>,
}

impl WordList {
    /// A list for language `lang`.
    pub fn new(lang: &str, words: &[&str]) -> Self {
        WordList {
            langs: Vec::new(),
            preferred: Vec::new(),
        }
        .and(lang, words)
    }

    /// Sets the preferred languages the lists stand in for the system's with.
    pub fn preferring(mut self, tags: &[&str]) -> Self {
        self.preferred = tags.iter().map(|t| t.to_string()).collect();
        self
    }

    /// Adds a list for another language.
    pub fn and(mut self, lang: &str, words: &[&str]) -> Self {
        let set = words.iter().map(|w| w.to_string()).collect();
        self.langs.push((lang.to_string(), set));
        self
    }

    /// A factory making these lists on the spell thread.
    pub fn factory(self) -> BackendFactory {
        Arc::new(move || Box::new(self.clone()))
    }

    fn list(&self, lang: &str) -> Option<&HashSet<String>> {
        self.langs.iter().find(|(l, _)| l == lang).map(|(_, w)| w)
    }
}

impl Backend for WordList {
    fn resolve(&mut self, tag: &str) -> Option<String> {
        let names: Vec<String> = self.langs.iter().map(|(l, _)| l.clone()).collect();
        crate::lang::best_match(tag, &names)
    }

    fn check(&mut self, lang: &str, word: &str) -> bool {
        let Some(words) = self.list(lang) else { return true };
        words.contains(word) || words.contains(&word.to_lowercase())
    }

    fn suggest(&mut self, lang: &str, word: &str) -> Vec<String> {
        let n = word.chars().count();
        let Some(words) = self.list(lang) else {
            return Vec::new();
        };
        let mut v: Vec<String> = words.iter().filter(|w| w.chars().count() == n).cloned().collect();
        v.sort();
        v
    }

    fn preferred_languages(&mut self) -> Vec<String> {
        self.preferred.clone()
    }
}
