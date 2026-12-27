//! `ISpellChecker` (Windows 8 and later; ADR 0028 §1): the system's language packs, used from
//! the spell thread, which joins the multithreaded COM apartment.

use std::collections::HashMap;

use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::Globalization::{ISpellChecker, ISpellCheckerFactory, SpellCheckerFactory};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    IEnumString,
};
use windows::core::{HSTRING, PWSTR};

use crate::backend::Backend;

/// The most suggestions kept.
const MAX_SUGGESTIONS: usize = 6;

/// This thread's membership of a COM apartment, ended when dropped (after the interfaces:
/// it is the last field of [`WinSpell`]).
struct Apartment {
    /// `CoInitializeEx` succeeded (`S_OK` or `S_FALSE`): pair it with `CoUninitialize`.
    joined: bool,
}

impl Apartment {
    /// Joins the multithreaded apartment; a thread already in a single-threaded one
    /// (`RPC_E_CHANGED_MODE`) stays there (the checker is free-threaded and in-process, so it
    /// works from either); any other failure means no COM.
    fn join() -> Option<Self> {
        // SAFETY: COM initialisation of the calling thread, undone in `Drop` when it succeeded.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Some(Apartment { joined: true })
        } else if hr == RPC_E_CHANGED_MODE {
            Some(Apartment { joined: false })
        } else {
            None
        }
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.joined {
            // SAFETY: pairs the successful `CoInitializeEx` of `join` on this thread; every
            // interface of the owning `WinSpell` was released before (field order).
            unsafe { CoUninitialize() };
        }
    }
}

pub struct WinSpell {
    factory: ISpellCheckerFactory,
    languages: Vec<String>,
    checkers: HashMap<String, ISpellChecker>,
    /// Last: dropped after the interfaces above.
    _com: Apartment,
}

impl WinSpell {
    /// `None` when COM or the spell checking API is unavailable.
    pub fn new() -> Option<Self> {
        let com = Apartment::join()?;
        // SAFETY: instantiation on a thread in a COM apartment (`com`).
        let factory: ISpellCheckerFactory =
            unsafe { CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER) }.ok()?;
        // SAFETY: a valid factory.
        let languages = unsafe { factory.SupportedLanguages() }
            .map(|e| strings(&e))
            .unwrap_or_default();
        Some(WinSpell {
            factory,
            languages,
            checkers: HashMap::new(),
            _com: com,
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
                crate::smoke::skipped("system_english_smoke", "the spell checking API is unavailable", true);
                return;
            };
            let Some(lang) = w.resolve("en-US") else {
                crate::smoke::skipped("system_english_smoke", "no English dictionary", true);
                return;
            };
            assert!(w.check(&lang, "spelling"));
            assert!(!w.check(&lang, "speling"));
            assert!(w.suggest(&lang, "speling").iter().any(|s| s == "spelling"));
            // a second language next to the first, as for a mixed note
            let Some(ru) = w.resolve("ru") else {
                crate::smoke::skipped("system_english_smoke (Russian part)", "no Russian dictionary", false);
                return;
            };
            assert!(w.check(&ru, "проверка"));
            assert!(!w.check(&ru, "праверка"));
            assert!(w.check(&lang, "spelling"), "the English checker stays usable");
        })
        .join();
        assert!(r.is_ok());
    }
}
