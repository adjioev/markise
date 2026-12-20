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

/// A fixed word list for one language (tests, tools): a word is correct when it is in the
/// list, as written or in small letters; suggestions are the listed words of the same length.
#[derive(Clone, Debug)]
pub struct WordList {
    lang: String,
    words: HashSet<String>,
}

impl WordList {
    pub fn new(lang: &str, words: &[&str]) -> Self {
        WordList {
            lang: lang.to_string(),
            words: words.iter().map(|w| w.to_string()).collect(),
        }
    }

    /// A factory making this list on the spell thread.
    pub fn factory(self) -> BackendFactory {
        Arc::new(move || Box::new(self.clone()))
    }
}

impl Backend for WordList {
    fn resolve(&mut self, tag: &str) -> Option<String> {
        crate::lang::best_match(tag, std::slice::from_ref(&self.lang))
    }

    fn check(&mut self, _lang: &str, word: &str) -> bool {
        self.words.contains(word) || self.words.contains(&word.to_lowercase())
    }

    fn suggest(&mut self, _lang: &str, word: &str) -> Vec<String> {
        let n = word.chars().count();
        let mut v: Vec<String> = self.words.iter().filter(|w| w.chars().count() == n).cloned().collect();
        v.sort();
        v
    }
}
