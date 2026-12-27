//! Spell checking for Markise (ADR 0028).
//!
//! - [`words`]: the words of a text's prose ranges worth checking (UAX #29 segments minus
//!   numbers, addresses, acronyms, identifiers and words in another script than the dictionary's);
//! - [`lang`]: language tags, their scripts, the system language;
//! - [`Backend`]: a dictionary — the system's checker ([`system_backend`]: `NSSpellChecker` on
//!   macOS, `ISpellChecker` on Windows, Hunspell dictionaries elsewhere) or a word list (tests);
//! - [`Speller`]: the spell thread with its caches; the UI asks it for the misspelled words of a
//!   block of text and never waits for it.
//!
//! The crate knows nothing of Markdown: callers pass the text and its prose ranges.

mod backend;
pub mod hunspell;
pub mod lang;
#[cfg(target_os = "macos")]
mod macos;
mod service;
#[cfg(windows)]
mod win_spell;
pub mod words;

pub use backend::{Backend, BackendFactory, WordList, system_backend};
pub use service::{Lookup, Miss, Misses, Speller, Wake};

#[cfg(test)]
mod smoke;
