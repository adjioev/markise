//! System fonts from font folders, without fontconfig (ADR 0005 §4.6, T6; review round 1 of
//! PR #279): the Linux/FreeBSD discovery of [`crate::FontStore`].
//!
//! Discovery walks the folders itself ([`crate::names`]: font extensions only, regular files and
//! links to them, no FIFOs or devices, depth ≤ 5, linked folders not descended into) and opens
//! each font file once with [`crate::face::open_file`] — mapped only in the OS-protected
//! system font folder, an owned copy everywhere else — to read its family names and cmap
//! coverage. The bytes are dropped after that. A family is loaded into the fontique collection
//! (again through `open_file`) only when a layout needs it: a named family of a style, a
//! generic family, or a fallback for characters of a script ([`FolderFonts::prepare`]).
//!
//! Script fallback: the families of the explicit tables ([`crate::script_fallback`]) are tried
//! first; characters they do not cover go to the discovered family that covers most of them
//! (cmap coverage recorded during discovery, so no font is loaded to decide).
//!
//! The `fontconfig` crate feature replaces this on Linux/FreeBSD with fontique's fontconfig
//! backend. On other platforms it is used by tests only
//! ([`crate::FontStore::start_folder_discovery_in`]).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use icu_properties::props::Script as IcuScript;
use icu_properties::{CodePointMapData, PropertyNamesShort};
use parley::fontique::{Blob, Collection, FallbackKey, FamilyId, GenericFamily, Script};
use skrifa::raw::FileRef;
use skrifa::string::StringId;
use skrifa::{FontRef, MetadataProvider};

use crate::face::{open_file, validate};
use crate::names::{FaceNameIndex, MAX_FONT_FILE, font_files};
use crate::script_fallback::{self, LINUX_EMOJI, LINUX_MATH, LINUX_MONO, LINUX_SANS, LINUX_SERIF};

/// Sorted, disjoint, non-adjacent code point ranges (inclusive) a family has glyphs for.
#[derive(Clone, Debug, Default)]
struct Coverage(Vec<(u32, u32)>);

impl Coverage {
    fn from_sorted(cps: &[u32]) -> Self {
        let mut v: Vec<(u32, u32)> = Vec::new();
        for &c in cps {
            match v.last_mut() {
                Some((_, hi)) if c <= hi.saturating_add(1) => *hi = (*hi).max(c),
                _ => v.push((c, c)),
            }
        }
        Coverage(v)
    }

    fn union(&mut self, other: &Coverage) {
        let mut all: Vec<(u32, u32)> = self.0.iter().chain(&other.0).copied().collect();
        all.sort_unstable();
        let mut v: Vec<(u32, u32)> = Vec::with_capacity(all.len());
        for (lo, hi) in all {
            match v.last_mut() {
                Some((_, h)) if lo <= h.saturating_add(1) => *h = (*h).max(hi),
                _ => v.push((lo, hi)),
            }
        }
        self.0 = v;
    }

    fn contains(&self, c: char) -> bool {
        let c = c as u32;
        let i = self.0.partition_point(|&(_, hi)| hi < c);
        self.0.get(i).is_some_and(|&(lo, _)| lo <= c)
    }
}

/// A family found in the folders.
#[derive(Debug)]
struct FolderFamily {
    /// The name fontique registers the family under (typographic family, else legacy family).
    name: String,
    /// Indices into [`FolderFonts::files`].
    files: Vec<usize>,
    coverage: Coverage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileState {
    Unloaded,
    Loaded,
    Failed,
}

/// The font-folder index of one discovery, and what of it the collection holds.
#[derive(Debug, Default)]
pub(crate) struct FolderFonts {
    files: Vec<PathBuf>,
    states: Vec<FileState>,
    families: Vec<FolderFamily>,
    /// Case-folded family names (typographic and legacy) → index into `families`.
    by_name: HashMap<String, usize>,
    /// Files discovery opened (tests: nothing else was opened or mapped).
    opened: Vec<PathBuf>,
    /// Named families already looked up (as written in the styles).
    checked_names: HashSet<String>,
    /// (fallback script, character) pairs decided: served by a fallback of the script, or
    /// covered by no discovered family that can still be loaded. A character left over by the
    /// per-layout budget is not decided and is looked at again by the next layout.
    checked_chars: HashSet<([u8; 4], char)>,
    /// Bit per ASCII character decided ([`FolderFonts::checked_chars`] for ASCII, under
    /// Latin), so ASCII text costs no hashing once its characters are decided.
    ascii_checked: u128,
    /// The generic families set at discovery (indices into `families`).
    generics: Vec<usize>,
    /// Fallback families per script, as set in the collection (indices into `families`).
    fallbacks: HashMap<[u8; 4], Vec<usize>>,
}

/// Bound of [`FolderFonts::checked_chars`]; cleared when full (deciding again is cheap).
const CHECKED_CAP: usize = 64 * 1024;

/// Fallback families appended per script and layout at most (each one is a font load).
const MAX_NEW_PER_SCRIPT: usize = 4;

/// Families considered per script and layout at most (fallbacks included).
const MAX_TRIED: usize = 64;

/// Which generic family a fallback for it should look like, by family name.
#[derive(Clone, Copy, Debug)]
enum NameHint {
    Sans,
    Serif,
    Mono,
}

impl NameHint {
    fn fits(self, name: &str) -> bool {
        let n = name.to_lowercase();
        let mono = n.contains("mono") || n.contains("code") || n.contains("courier");
        let serif = n.contains("serif") && !n.contains("sans");
        match self {
            NameHint::Mono => mono,
            NameHint::Serif => serif && !mono,
            NameHint::Sans => !serif && !mono,
        }
    }
}

fn key(s: &str) -> String {
    s.trim().to_lowercase()
}

/// The fontique family name of `f` (typographic family, else legacy family) and the legacy
/// family name.
fn family_names(f: &FontRef) -> (Option<String>, Option<String>) {
    let get = |id| {
        f.localized_strings(id)
            .english_or_first()
            .map(|s| s.chars().collect::<String>())
            .filter(|s| !s.trim().is_empty())
    };
    let legacy = get(StringId::FAMILY_NAME);
    (
        get(StringId::TYPOGRAPHIC_FAMILY_NAME).or_else(|| legacy.clone()),
        legacy,
    )
}

fn coverage_of(f: &FontRef) -> Coverage {
    let mut cps: Vec<u32> = f
        .charmap()
        .mappings()
        .filter(|(_, g)| g.to_u32() != 0)
        .map(|(c, _)| c)
        .collect();
    cps.sort_unstable();
    cps.dedup();
    Coverage::from_sorted(&cps)
}

impl FolderFonts {
    /// Scans `dirs`: the folder index and the `local()` face-name index, from one read of each
    /// font file. Run on the discovery worker.
    pub(crate) fn scan(dirs: &[PathBuf]) -> (FolderFonts, FaceNameIndex) {
        let mut this = FolderFonts::default();
        let mut names = FaceNameIndex::default();
        for path in font_files(dirs) {
            this.opened.push(path.clone());
            let Ok(bytes) = open_file(&path, MAX_FONT_FILE) else {
                continue;
            };
            names.add_data(&path, bytes.as_ref());
            this.add_file(path, bytes.as_ref());
        }
        (this, names)
    }

    fn add_file(&mut self, path: PathBuf, data: &[u8]) {
        let faces: Vec<FontRef> = match FileRef::new(data) {
            Ok(FileRef::Font(f)) => vec![f],
            Ok(FileRef::Collection(c)) => c.iter().filter_map(Result::ok).collect(),
            Err(_) => return,
        };
        let file = self.files.len();
        let mut used = false;
        for f in &faces {
            let (Some(name), legacy) = family_names(f) else {
                continue;
            };
            let fam = match self.by_name.get(&key(&name)) {
                Some(&i) => i,
                None => {
                    self.families.push(FolderFamily {
                        name: name.clone(),
                        files: Vec::new(),
                        coverage: Coverage::default(),
                    });
                    let i = self.families.len() - 1;
                    self.by_name.insert(key(&name), i);
                    i
                }
            };
            if let Some(legacy) = legacy {
                self.by_name.entry(key(&legacy)).or_insert(fam);
            }
            let family = &mut self.families[fam];
            if !family.files.contains(&file) {
                family.files.push(file);
            }
            family.coverage.union(&coverage_of(f));
            used = true;
        }
        if used {
            self.files.push(path);
            self.states.push(FileState::Unloaded);
        }
    }

    /// Files discovery opened, in order.
    pub(crate) fn opened(&self) -> &[PathBuf] {
        &self.opened
    }

    /// Discovered family names.
    pub(crate) fn family_names(&self) -> impl Iterator<Item = &str> {
        self.families.iter().map(|f| f.name.as_str())
    }

    fn family(&self, name: &str) -> Option<usize> {
        self.by_name.get(&key(name)).copied()
    }

    /// Loads the files of family `fam` that are not loaded yet into `collection` (through
    /// [`open_file`]; a file changed since discovery is validated again and skipped when it is
    /// no longer a usable font). Returns the family's id when the collection has it.
    fn load(&mut self, fam: usize, collection: &mut Collection) -> Option<FamilyId> {
        for i in 0..self.families[fam].files.len() {
            let file = self.families[fam].files[i];
            if self.states[file] != FileState::Unloaded {
                continue;
            }
            self.states[file] = match load_file(&self.files[file], collection) {
                true => FileState::Loaded,
                false => FileState::Failed,
            };
        }
        collection.family_id(&self.families[fam].name)
    }

    /// The first family of `names` that the folders have, loaded.
    fn first_installed(&mut self, names: &[&str], collection: &mut Collection) -> Option<(usize, FamilyId)> {
        names.iter().find_map(|n| {
            let fam = self.family(n)?;
            Some((fam, self.load(fam, collection)?))
        })
    }

    /// Sets the generic families (CSS `sans-serif`, `serif`, …) from the tables: the first
    /// installed family of each list is loaded. When no family of the `sans-serif`, `serif` or
    /// `monospace` list is installed, the discovered family with the best basic Latin coverage
    /// serves it (a family whose name fits the generic first). Run on the discovery worker.
    pub(crate) fn set_generic_families(&mut self, collection: &mut Collection) {
        let lists: [(&[GenericFamily], &[&str], Option<NameHint>); 5] = [
            (
                &[
                    GenericFamily::SansSerif,
                    GenericFamily::SystemUi,
                    GenericFamily::UiSansSerif,
                ],
                LINUX_SANS,
                Some(NameHint::Sans),
            ),
            (
                &[GenericFamily::Serif, GenericFamily::UiSerif],
                LINUX_SERIF,
                Some(NameHint::Serif),
            ),
            (
                &[GenericFamily::Monospace, GenericFamily::UiMonospace],
                LINUX_MONO,
                Some(NameHint::Mono),
            ),
            (&[GenericFamily::Emoji], LINUX_EMOJI, None),
            (&[GenericFamily::Math], LINUX_MATH, None),
        ];
        for (generics, names, hint) in lists {
            let found = self
                .first_installed(names, collection)
                .or_else(|| hint.and_then(|h| self.best_latin(h, collection)));
            if let Some((fam, id)) = found {
                self.generics.push(fam);
                for &g in generics {
                    collection.set_generic_families(g, std::iter::once(id));
                }
            }
        }
    }

    /// The discovered family with the most printable ASCII characters, loaded; among equals
    /// one whose name fits `hint` (ties after that: the first discovered).
    fn best_latin(&mut self, hint: NameHint, collection: &mut Collection) -> Option<(usize, FamilyId)> {
        let score = |f: &FolderFamily| {
            let n = ('!'..='~').filter(|&c| f.coverage.contains(c)).count();
            (n, hint.fits(&f.name))
        };
        let mut ranked: Vec<(usize, bool, usize)> = self
            .families
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let (n, fits) = score(f);
                (n, fits, i)
            })
            .filter(|&(n, _, _)| n > 0)
            .collect();
        // most coverage, then name fit, then discovery order
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
        ranked
            .into_iter()
            .take(MAX_TRIED)
            .find_map(|(_, _, fam)| Some((fam, self.load(fam, collection)?)))
    }

    /// Makes the collection ready for a layout of `text` with the named families `names`:
    /// loads the named families the folders have, and the fallback families of the scripts
    /// in `text` whose characters the current fallbacks do not cover. Returns true when the
    /// collection changed.
    pub(crate) fn prepare<'a>(
        &mut self,
        text: &str,
        names: impl Iterator<Item = &'a str>,
        collection: &mut Collection,
    ) -> bool {
        let mut changed = false;
        for name in names {
            if self.checked_names.contains(name) {
                continue;
            }
            self.checked_names.insert(name.to_owned());
            if let Some(fam) = self.family(name) {
                changed |= self.load(fam, collection).is_some();
            }
        }
        let by_script = self.unchecked_chars(text);
        for (script, chars) in by_script {
            changed |= self.add_fallbacks(script, &chars, collection);
        }
        changed
    }

    /// The characters of `text` not decided yet, by the script whose fallbacks serve them.
    /// ASCII is decided under Latin and counts as covered when a generic family has it. A
    /// non-ASCII character of no real script (Common, Inherited, Unknown) takes the script of
    /// its run in parley, so it is decided for every real script of `text` and for Latin.
    fn unchecked_chars(&mut self, text: &str) -> Vec<([u8; 4], Vec<char>)> {
        let mut real: Vec<([u8; 4], Vec<char>)> = Vec::new();
        let mut ascii: Vec<char> = Vec::new();
        for b in text.bytes().filter(|b| b.is_ascii() && !b.is_ascii_control()) {
            if self.ascii_checked & (1u128 << b) == 0 {
                ascii.push(char::from(b));
            }
        }
        if !ascii.is_empty() {
            ascii.sort_unstable();
            ascii.dedup();
            let (generic, rest): (Vec<char>, Vec<char>) = ascii.iter().partition(|&&c| self.by_generic(c));
            for c in generic {
                self.mark_checked(*b"Latn", c);
            }
            ascii = rest;
            if !ascii.is_empty() {
                real.push((*b"Latn", ascii));
            }
        }
        if text.is_ascii() {
            return real;
        }
        let mut common: Vec<char> = Vec::new();
        for c in text.chars().filter(|c| !c.is_ascii() && !c.is_control()) {
            match script_of(c) {
                Some(s) => match real.iter_mut().find(|(k, _)| *k == s) {
                    Some((_, v)) => v.push(c),
                    None => real.push((s, vec![c])),
                },
                None => common.push(c),
            }
        }
        if !common.is_empty() {
            // parley gives a run of such characters alone the script Latin
            let mut keys: Vec<[u8; 4]> = real.iter().map(|(k, _)| *k).collect();
            keys.push(*b"Latn");
            for k in keys {
                match real.iter_mut().find(|(s, _)| *s == k) {
                    Some((_, v)) => v.extend(&common),
                    None => real.push((k, common.clone())),
                }
            }
        }
        for (s, chars) in &mut real {
            chars.sort_unstable();
            chars.dedup();
            chars.retain(|&c| !self.is_checked(*s, c));
        }
        real.retain(|(_, v)| !v.is_empty());
        real
    }

    fn is_checked(&self, script: [u8; 4], c: char) -> bool {
        if c.is_ascii() {
            return self.ascii_checked & (1u128 << c as u32) != 0;
        }
        self.checked_chars.contains(&(script, c))
    }

    /// Records `c` of `script` as decided.
    fn mark_checked(&mut self, script: [u8; 4], c: char) {
        if c.is_ascii() {
            self.ascii_checked |= 1u128 << c as u32;
            return;
        }
        if self.checked_chars.len() >= CHECKED_CAP {
            self.checked_chars.clear();
        }
        self.checked_chars.insert((script, c));
    }

    /// Does a generic family set at discovery have `c`?
    fn by_generic(&self, c: char) -> bool {
        self.generics.iter().any(|&f| self.families[f].coverage.contains(c))
    }

    fn covered(&self, script: [u8; 4], c: char) -> bool {
        self.fallbacks
            .get(&script)
            .is_some_and(|fams| fams.iter().any(|&f| self.families[f].coverage.contains(c)))
    }

    /// Adds fallback families for `chars` of `script`: the table's families first (the first
    /// installed one of the script's row, once), then for characters still uncovered the
    /// discovered families by coverage.
    fn add_fallbacks(&mut self, script: [u8; 4], chars: &[char], collection: &mut Collection) -> bool {
        let mut missing: Vec<char> = Vec::new();
        for &c in chars {
            if self.covered(script, c) {
                self.mark_checked(script, c);
            } else {
                missing.push(c);
            }
        }
        if missing.is_empty() {
            return false;
        }
        let mut added = Vec::new();
        // the table's row, until one of its families is a fallback of the script
        if !self.fallbacks.contains_key(&script) {
            let row = script_fallback::linux_table().iter().find(|r| r.script == script);
            if let Some((fam, id)) = row.and_then(|r| self.first_installed(r.families, collection)) {
                added.push((fam, id));
                self.resolve(script, fam, &mut missing);
            }
        }
        // families tried for this script: its fallbacks, and those that did not load
        let mut tried: Vec<usize> = self.fallbacks.get(&script).cloned().unwrap_or_default();
        tried.extend(added.iter().map(|(f, _)| *f));
        let mut exhausted = false;
        while !missing.is_empty() && added.len() < MAX_NEW_PER_SCRIPT && tried.len() < MAX_TRIED {
            let Some(fam) = self.best_cover(&missing, &tried) else {
                exhausted = true;
                break;
            };
            tried.push(fam);
            if let Some(id) = self.load(fam, collection) {
                added.push((fam, id));
                self.resolve(script, fam, &mut missing);
            }
        }
        // no loadable family has the rest: decided (characters left by the budget are not)
        if exhausted {
            for c in std::mem::take(&mut missing) {
                self.mark_checked(script, c);
            }
        }
        if added.is_empty() {
            return false;
        }
        let list = self.fallbacks.entry(script).or_default();
        list.extend(added.iter().map(|(f, _)| *f));
        let key = FallbackKey::from(Script::from_bytes(script));
        collection.append_fallbacks(key, added.iter().map(|(_, id)| *id));
        true
    }

    /// Marks the characters of `missing` that family `fam` has as decided and removes them.
    fn resolve(&mut self, script: [u8; 4], fam: usize, missing: &mut Vec<char>) {
        let (done, rest): (Vec<char>, Vec<char>) =
            missing.iter().partition(|&&c| self.families[fam].coverage.contains(c));
        for c in done {
            self.mark_checked(script, c);
        }
        *missing = rest;
    }

    /// The family covering most of `chars` that is not in `exclude` (ties: the first
    /// discovered). Families whose files all failed to load are skipped.
    fn best_cover(&self, chars: &[char], exclude: &[usize]) -> Option<usize> {
        let mut best: Option<(usize, usize)> = None;
        for (i, fam) in self.families.iter().enumerate() {
            let failed = fam.files.iter().all(|&f| self.states[f] == FileState::Failed);
            if failed || exclude.contains(&i) {
                continue;
            }
            let n = chars.iter().filter(|&&c| fam.coverage.contains(c)).count();
            if n > 0 && best.is_none_or(|(b, _)| n > b) {
                best = Some((n, i));
            }
        }
        best.map(|(_, i)| i)
    }
}

/// Reads a font file through [`open_file`] and registers its faces. False when it cannot be
/// read or any face is not a usable font any more.
fn load_file(path: &Path, collection: &mut Collection) -> bool {
    let Ok(bytes) = open_file(path, MAX_FONT_FILE) else {
        return false;
    };
    let data = bytes.as_ref();
    let n = crate::face::face_count(data);
    if n == 0 || (0..n).any(|i| validate(data, i).is_err()) {
        return false;
    }
    !collection.register_fonts(Blob::new(Arc::new(bytes)), None).is_empty()
}

/// The ISO 15924 code of the script of `c`; `None` for Common, Inherited and Unknown.
fn script_of(c: char) -> Option<[u8; 4]> {
    let s = CodePointMapData::<IcuScript>::new().get(c);
    if matches!(s, IcuScript::Common | IcuScript::Inherited | IcuScript::Unknown) {
        return None;
    }
    let name = PropertyNamesShort::<IcuScript>::new().get(s)?;
    name.as_bytes().try_into().ok()
}
