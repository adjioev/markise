//! `ISpellChecker` (Windows 8 and later; ADR 0028 §1): the system's language packs, used from
//! the spell thread, which joins the multithreaded COM apartment.

use std::collections::HashMap;

use windows::Win32::Globalization::{ISpellChecker, ISpellCheckerFactory, SpellCheckerFactory};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, IEnumString,
};
use windows::core::{HSTRING, PWSTR};

use crate::backend::Backend;

/// The most suggestions kept.
const MAX_SUGGESTIONS: usize = 6;

pub struct WinSpell {
    factory: ISpellCheckerFactory,
    languages: Vec<String>,
    checkers: HashMap<String, ISpellChecker>,
}

impl WinSpell {
    /// `None` when the spell checking API is unavailable.
    pub fn new() -> Option<Self> {
        // SAFETY: plain COM initialisation and instantiation on the calling (spell) thread; an
        // apartment already initialised is fine (S_FALSE / RPC_E_CHANGED_MODE are not fatal
        // for an in-process free-threaded server).
        let factory: ISpellCheckerFactory = unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER).ok()?
        };
        // SAFETY: a valid factory.
        let languages = unsafe { factory.SupportedLanguages() }
            .map(|e| strings(&e))
            .unwrap_or_default();
        Some(WinSpell {
            factory,
            languages,
            checkers: HashMap::new(),
        })
    }

    fn checker(&mut self, lang: &str) -> Option<&ISpellChecker> {
        if !self.checkers.contains_key(lang) {
            // SAFETY: a valid factory and a nul-terminated tag.
            let c = unsafe { self.factory.CreateSpellChecker(&HSTRING::from(lang)) }.ok()?;
            self.checkers.insert(lang.to_string(), c);
        }
        self.checkers.get(lang)
    }
}

/// Every string of a COM string enumeration (each freed after copying).
fn strings(e: &IEnumString) -> Vec<String> {
    let mut out = Vec::new();
    loop {
        let mut item = [PWSTR::null()];
        let mut fetched = 0u32;
        // SAFETY: one slot, `fetched` receives the count; the string is ours to free.
        let hr = unsafe { e.Next(&mut item, Some(&mut fetched)) };
        if hr.is_err() || fetched == 0 || item[0].is_null() {
            break;
        }
        // SAFETY: a valid nul-terminated string from the enumeration, freed once.
        unsafe {
            if let Ok(s) = item[0].to_string() {
                out.push(s);
            }
            CoTaskMemFree(Some(item[0].0 as _));
        }
    }
    out
}

impl Backend for WinSpell {
    fn resolve(&mut self, tag: &str) -> Option<String> {
        let name = crate::lang::best_match(tag, &self.languages)?;
        self.checker(&name).map(|_| name)
    }

    fn check(&mut self, lang: &str, word: &str) -> bool {
        let Some(c) = self.checker(lang) else { return true };
        // SAFETY: a valid checker and a nul-terminated word; `Next` fills one slot.
        unsafe {
            let Ok(errors) = c.Check(&HSTRING::from(word)) else {
                return true;
            };
            let mut first = None;
            let hr = errors.Next(&mut first);
            !(hr.is_ok() && first.is_some())
        }
    }

    fn suggest(&mut self, lang: &str, word: &str) -> Vec<String> {
        let Some(c) = self.checker(lang) else { return Vec::new() };
        // SAFETY: a valid checker and a nul-terminated word.
        let mut out = unsafe { c.Suggest(&HSTRING::from(word)) }
            .map(|e| strings(&e))
            .unwrap_or_default();
        out.truncate(MAX_SUGGESTIONS);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Smoke test of the system checker on a background thread, as the spell thread uses it.
    #[test]
    fn system_english_smoke() {
        let r = std::thread::spawn(|| {
            let Some(mut w) = WinSpell::new() else {
                eprintln!("skipped: the spell checking API is unavailable");
                return;
            };
            let Some(lang) = w.resolve("en-US") else {
                eprintln!("skipped: the system has no English dictionary");
                return;
            };
            assert!(w.check(&lang, "spelling"));
            assert!(!w.check(&lang, "speling"));
            assert!(w.suggest(&lang, "speling").iter().any(|s| s == "spelling"));
        })
        .join();
        assert!(r.is_ok());
    }
}
