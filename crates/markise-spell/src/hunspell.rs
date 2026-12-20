//! Hunspell dictionaries (`*.aff` + `*.dic`) read by `spellbook` (ADR 0028 §1): the backend on
//! Linux and other Unix systems, the fallback on Windows, and the backend the shared logic is
//! tested with everywhere.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use spellbook::Dictionary;

use crate::backend::Backend;

/// The most suggestions asked for.
const MAX_SUGGESTIONS: usize = 6;

/// One dictionary on disk: its name (the file stem, `en_US`) and its two files.
#[derive(Clone, Debug)]
struct Entry {
    name: String,
    aff: PathBuf,
    dic: PathBuf,
}

/// Hunspell dictionaries found in a list of folders, loaded on first use.
pub struct Hunspell {
    dirs: Vec<PathBuf>,
    index: Option<Vec<Entry>>,
    loaded: HashMap<String, Option<Dictionary>>,
}

impl Hunspell {
    /// The dictionaries of the usual system and user folders (and `$DICPATH`).
    pub fn system() -> Self {
        Hunspell::with_dirs(system_dirs())
    }

    /// The dictionaries of `dirs` (earlier folders win for the same name).
    pub fn with_dirs(dirs: Vec<PathBuf>) -> Self {
        Hunspell {
            dirs,
            index: None,
            loaded: HashMap::new(),
        }
    }

    /// Names of the dictionaries found.
    pub fn available(&mut self) -> Vec<String> {
        self.entries().iter().map(|e| e.name.clone()).collect()
    }

    fn entries(&mut self) -> &[Entry] {
        let dirs = &self.dirs;
        self.index.get_or_insert_with(|| scan(dirs))
    }

    fn dictionary(&mut self, name: &str) -> Option<&Dictionary> {
        if !self.loaded.contains_key(name) {
            let entry = self.entries().iter().find(|e| e.name == name).cloned();
            let dict = entry.and_then(|e| load(&e));
            self.loaded.insert(name.to_string(), dict);
        }
        self.loaded.get(name).and_then(Option::as_ref)
    }
}

impl Backend for Hunspell {
    fn resolve(&mut self, tag: &str) -> Option<String> {
        let names = self.available();
        let name = crate::lang::best_match(tag, &names)?;
        self.dictionary(&name).map(|_| name)
    }

    fn check(&mut self, lang: &str, word: &str) -> bool {
        let Some(d) = self.dictionary(lang) else { return true };
        d.check(word) || (word.contains('\u{2019}') && d.check(&word.replace('\u{2019}', "'")))
    }

    fn suggest(&mut self, lang: &str, word: &str) -> Vec<String> {
        let Some(d) = self.dictionary(lang) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        d.suggest(word, &mut out);
        out.truncate(MAX_SUGGESTIONS);
        out
    }
}

/// `$DICPATH`, the user's folder and the system folders, in that order.
fn system_dirs() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::env::var_os("DICPATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        v.push(home.join(".local/share/hunspell"));
        v.push(home.join("Library/Spelling"));
    }
    for d in [
        "/usr/share/hunspell",
        "/usr/share/myspell",
        "/usr/share/myspell/dicts",
        "/usr/local/share/hunspell",
        "/usr/local/share/myspell",
        "/opt/homebrew/share/hunspell",
        "/usr/share/hunspell-dictionaries",
    ] {
        v.push(PathBuf::from(d));
    }
    v
}

/// Dictionaries with both files in `dirs`, sorted by name; the first folder wins.
fn scan(dirs: &[PathBuf]) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(dir) else { continue };
        for e in rd.flatten() {
            let aff = e.path();
            if let Some(entry) = entry_of(&aff)
                && !out.iter().any(|o| o.name == entry.name)
            {
                out.push(entry);
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// The dictionary whose affix file is `aff`, when its word list is next to it.
fn entry_of(aff: &Path) -> Option<Entry> {
    if aff.extension()? != "aff" {
        return None;
    }
    let dic = aff.with_extension("dic");
    let name = aff.file_stem()?.to_str()?.to_string();
    dic.is_file().then_some(Entry {
        name,
        aff: aff.to_path_buf(),
        dic,
    })
}

/// Reads and parses a dictionary; `None` when unreadable or in an unsupported encoding.
fn load(e: &Entry) -> Option<Dictionary> {
    let aff = std::fs::read(&e.aff).ok()?;
    let dic = std::fs::read(&e.dic).ok()?;
    let enc = encoding_of(&aff);
    let aff = decode(&aff, &enc)?;
    let dic = decode(&dic, &enc)?;
    Dictionary::new(&aff, &dic).ok()
}

/// The `SET` encoding of an affix file, upper case (`UTF-8` when absent).
fn encoding_of(aff: &[u8]) -> String {
    for line in aff.split(|&b| b == b'\n') {
        let line = String::from_utf8_lossy(line);
        let mut it = line.split_whitespace();
        if it.next() == Some("SET") {
            return it.next().unwrap_or("UTF-8").to_ascii_uppercase();
        }
    }
    "UTF-8".to_string()
}

/// Text in UTF-8, ISO 8859-1 or ISO 8859-15 to a string (a UTF-8 byte order mark dropped).
fn decode(bytes: &[u8], enc: &str) -> Option<String> {
    match enc {
        "UTF-8" | "UTF8" => {
            let b = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
            String::from_utf8(b.to_vec()).ok()
        }
        "ISO8859-1" | "ISO-8859-1" | "LATIN1" => Some(bytes.iter().map(|&b| b as char).collect()),
        "ISO8859-15" | "ISO-8859-15" => Some(bytes.iter().map(|&b| latin9(b)).collect()),
        _ => None,
    }
}

/// An ISO 8859-15 byte: ISO 8859-1 except eight positions.
fn latin9(b: u8) -> char {
    match b {
        0xA4 => '€',
        0xA6 => 'Š',
        0xA8 => 'š',
        0xB4 => 'Ž',
        0xB8 => 'ž',
        0xBC => 'Œ',
        0xBD => 'œ',
        0xBE => 'Ÿ',
        _ => b as char,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data")
    }

    #[test]
    fn test_dictionary_checks_and_suggests() {
        let mut h = Hunspell::with_dirs(vec![test_dir()]);
        assert_eq!(h.available(), ["en_TEST"]);
        let lang = h.resolve("en-US").expect("the test dictionary matches English");
        assert!(h.check(&lang, "hello"));
        assert!(h.check(&lang, "Hello"), "capitalised form of a listed word");
        assert!(h.check(&lang, "worlds"), "suffix rule");
        assert!(h.check(&lang, "don\u{2019}t"), "typographic apostrophe");
        assert!(!h.check(&lang, "wrold"));
        assert!(h.suggest(&lang, "wrold").contains(&"world".to_string()));
        assert_eq!(h.resolve("ru"), None);
    }

    #[test]
    fn legacy_encodings_are_decoded() {
        assert_eq!(encoding_of(b"# x\nSET ISO8859-15\nTRY a"), "ISO8859-15");
        assert_eq!(decode(b"caf\xE9", "ISO8859-1").as_deref(), Some("café"));
        assert_eq!(decode(b"\xBDuvre", "ISO8859-15").as_deref(), Some("œuvre"));
        assert_eq!(decode(b"x", "KOI8-R"), None);
    }

    /// Smoke test of the system's dictionaries (ADR 0028: Linux CI installs `hunspell-en-us`).
    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn system_english_dictionary_smoke() {
        let mut h = Hunspell::system();
        let Some(lang) = h.resolve("en-US") else {
            eprintln!("skipped: no English Hunspell dictionary on this system");
            return;
        };
        assert!(h.check(&lang, "spelling"));
        assert!(!h.check(&lang, "speling"));
        assert!(h.suggest(&lang, "speling").iter().any(|s| s == "spelling"));
    }
}
