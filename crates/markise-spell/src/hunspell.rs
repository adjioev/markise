//! Hunspell dictionaries (`*.aff` + `*.dic`) read by `spellbook` (ADR 0028 §1): the backend on
//! Linux and other Unix systems, the fallback on Windows, and the backend the shared logic is
//! tested with everywhere. A dictionary is read when a word of its language's script first
//! needs it; its file encoding (`SET`) may be UTF-8 or a legacy one (`KOI8-R`, `ISO8859-5`…).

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
    let flags = flag_type_of(&aff);
    let aff = decode(&aff, &enc)?;
    let dic = decode(&dic, &enc)?;
    let aff = keep_flags_distinct(aff, &enc, &flags, e)?;
    Dictionary::new(&aff, &dic).ok()
}

/// The value of the first `name` line of an affix file, upper case.
fn directive(aff: &[u8], name: &str) -> Option<String> {
    aff.split(|&b| b == b'\n').find_map(|line| {
        let line = String::from_utf8_lossy(line);
        let mut it = line.split_whitespace();
        (it.next() == Some(name)).then(|| it.next().unwrap_or("").to_ascii_uppercase())
    })
}

/// The `SET` encoding of an affix file, upper case (`UTF-8` when absent).
fn encoding_of(aff: &[u8]) -> String {
    directive(aff, "SET").unwrap_or_else(|| "UTF-8".to_string())
}

/// The `FLAG` type of an affix file, upper case (empty: one-byte flags).
fn flag_type_of(aff: &[u8]) -> String {
    directive(aff, "FLAG").unwrap_or_default()
}

/// The decoded affix file of a dictionary whose flags keep their meaning in UTF-8.
///
/// One-byte flags of a legacy encoding (`А` is 0xE1 in KOI8-R) become several bytes in UTF-8,
/// and `spellbook` reads one-byte flags bytewise: distinct flags would collapse. Declaring
/// `FLAG UTF-8` makes every flag one character, and a single-byte encoding maps distinct bytes
/// to distinct characters. Two-byte (`long`) flags of a legacy dictionary cannot be kept: such
/// a dictionary is skipped (`None`). Numeric flags are digits in any encoding.
fn keep_flags_distinct(aff: String, enc: &str, flags: &str, e: &Entry) -> Option<String> {
    if is_utf8(enc) {
        return Some(aff);
    }
    match flags {
        "" => Some(format!("FLAG UTF-8\n{aff}")),
        "LONG" => {
            eprintln!("markise-spell: skipped {}: two-byte flags in {enc}", e.aff.display());
            None
        }
        _ => Some(aff),
    }
}

fn is_utf8(enc: &str) -> bool {
    matches!(enc, "UTF-8" | "UTF8")
}

/// Text in the dictionary's encoding `enc` (a Hunspell `SET` name: `UTF-8`, `ISO8859-1`,
/// `KOI8-R`, `microsoft-cp1251`, `TIS620-2533`…) to a string; `None` for an unknown encoding or
/// bytes that are not valid in it.
fn decode(bytes: &[u8], enc: &str) -> Option<String> {
    let encoding = encoding_rs::Encoding::for_label(encoding_label(enc).as_bytes())?;
    let bytes = strip_utf8_bom(bytes, encoding);
    let text = encoding.decode_without_bom_handling_and_without_replacement(bytes)?;
    Some(text.into_owned())
}

/// A Hunspell encoding name as a WHATWG encoding label.
fn encoding_label(enc: &str) -> String {
    let lower = enc.to_ascii_lowercase();
    match lower.as_str() {
        "utf8" => "utf-8".to_string(),
        "tis620-2533" => "tis-620".to_string(),
        _ => lower.strip_prefix("microsoft-").unwrap_or(&lower).to_string(),
    }
}

/// `bytes` without a leading UTF-8 byte order mark when the encoding is UTF-8.
fn strip_utf8_bom<'a>(bytes: &'a [u8], encoding: &encoding_rs::Encoding) -> &'a [u8] {
    if encoding == encoding_rs::UTF_8 {
        return bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    }
    bytes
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
        assert_eq!(h.available(), ["en_TEST", "ru_TEST"]);
        let lang = h.resolve("en-US").expect("the test dictionary matches English");
        assert!(h.check(&lang, "hello"));
        assert!(h.check(&lang, "Hello"), "capitalised form of a listed word");
        assert!(h.check(&lang, "worlds"), "suffix rule");
        assert!(h.check(&lang, "don\u{2019}t"), "typographic apostrophe");
        assert!(!h.check(&lang, "wrold"));
        assert!(h.suggest(&lang, "wrold").contains(&"world".to_string()));
        assert_eq!(h.resolve("de"), None);
    }

    #[test]
    fn dictionaries_are_read_when_first_needed() {
        let mut h = Hunspell::with_dirs(vec![test_dir()]);
        assert!(h.loaded.is_empty(), "nothing is read up front");
        let en = h.resolve("en").unwrap();
        assert!(h.check(&en, "hello"));
        assert_eq!(h.loaded.keys().collect::<Vec<_>>(), ["en_TEST"], "Russian not read");
        let ru = h.resolve("ru-RU").expect("the KOI8-R dictionary is read");
        assert!(h.check(&ru, "привет"));
        assert!(h.check(&ru, "Мир"), "capitalised form of a listed word");
        assert!(!h.check(&ru, "превет"));
        assert!(h.suggest(&ru, "превет").contains(&"привет".to_string()));
    }

    /// Short flags of a legacy dictionary are single bytes: `А` and `Б` (KOI8-R 0xE1, 0xE2) stay
    /// two flags once the files are UTF-8, so each word takes only its own suffix.
    #[test]
    fn non_ascii_flags_of_a_legacy_dictionary_stay_distinct() {
        let mut h = Hunspell::with_dirs(vec![test_dir()]);
        let ru = h.resolve("ru").unwrap();
        assert!(h.check(&ru, "миры"), "мир/А takes -ы");
        assert!(h.check(&ru, "стола"), "стол/Б takes -а");
        assert!(!h.check(&ru, "мира"), "not the suffix of flag Б");
        assert!(!h.check(&ru, "столы"), "not the suffix of flag А");
    }

    #[test]
    fn a_legacy_dictionary_with_two_byte_flags_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ru_LONG.aff"), b"SET KOI8-R\nFLAG long\n").unwrap();
        std::fs::write(dir.path().join("ru_LONG.dic"), b"1\n\xCD\xC9\xD2\n").unwrap();
        std::fs::write(dir.path().join("en_LONG.aff"), b"SET UTF-8\nFLAG long\n").unwrap();
        std::fs::write(dir.path().join("en_LONG.dic"), b"1\nword\n").unwrap();
        let mut h = Hunspell::with_dirs(vec![dir.path().to_path_buf()]);
        assert_eq!(h.resolve("ru"), None);
        assert_eq!(
            h.resolve("en").as_deref(),
            Some("en_LONG"),
            "UTF-8 two-byte flags are fine"
        );
    }

    #[test]
    fn legacy_encodings_are_decoded() {
        assert_eq!(encoding_of(b"# x\nSET ISO8859-15\nTRY a"), "ISO8859-15");
        assert_eq!(decode(b"caf\xE9", "ISO8859-1").as_deref(), Some("café"));
        assert_eq!(decode(b"\xBDuvre", "ISO8859-15").as_deref(), Some("œuvre"));
        assert_eq!(decode(b"\xF0\xD2\xC9", "KOI8-R").as_deref(), Some("При"));
        assert_eq!(decode(b"\xCF\xF0", "microsoft-cp1251").as_deref(), Some("Пр"));
        assert_eq!(decode(b"\xBF\xE0", "ISO8859-5").as_deref(), Some("Пр"));
        assert_eq!(decode(b"\xEF\xBB\xBFok", "UTF-8").as_deref(), Some("ok"));
        assert_eq!(decode(b"\xFF", "UTF-8"), None);
        assert_eq!(decode(b"x", "ISCII-DEVANAGARI"), None, "unknown encoding");
    }

    /// Smoke test of the system's dictionaries (ADR 0028: Linux CI installs `hunspell-en-us`).
    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn system_english_dictionary_smoke() {
        let mut h = Hunspell::system();
        let Some(lang) = h.resolve("en-US") else {
            crate::smoke::skipped(
                "system_english_dictionary_smoke",
                "no English Hunspell dictionary",
                true,
            );
            return;
        };
        assert!(h.check(&lang, "spelling"));
        assert!(!h.check(&lang, "speling"));
        assert!(h.suggest(&lang, "speling").iter().any(|s| s == "spelling"));
    }
}
