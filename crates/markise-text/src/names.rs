//! Adapter-owned face-name index for `local()` (ADR 0005 §4.1 "FaceNameIndex"): fontique 0.12
//! looks up families, not faces by full or PostScript name. Built off the UI thread by scanning
//! font folders; faces are memory-mapped on use, not during the scan's lifetime.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use skrifa::raw::FileRef;
use skrifa::string::StringId;
use skrifa::{FontRef, MetadataProvider};

use crate::face::open_file;

/// Location of one face.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FaceLocation {
    pub path: PathBuf,
    pub index: u32,
}

/// Full name (name ID 4), PostScript name (ID 6) and typographic/legacy family + subfamily
/// ("Family Subfamily") → face location. Keys are case-folded (CSS matches `local()` names
/// case-insensitively in practice; the spec leaves it to the platform).
#[derive(Clone, Debug, Default)]
pub struct FaceNameIndex {
    map: HashMap<String, FaceLocation>,
    files: usize,
}

fn key(s: &str) -> String {
    s.trim().to_lowercase()
}

impl FaceNameIndex {
    /// The platform font folders (same set as ADR 0004's system index; on Linux/FreeBSD the
    /// XDG folders of [`xdg_font_dirs`] from the environment).
    pub fn platform_dirs() -> Vec<PathBuf> {
        #[allow(unused_mut)]
        let mut v = Vec::new();
        #[cfg(target_os = "macos")]
        {
            v.push(PathBuf::from("/System/Library/Fonts"));
            v.push(PathBuf::from("/Library/Fonts"));
            if let Some(h) = std::env::var_os("HOME") {
                v.push(PathBuf::from(h).join("Library/Fonts"));
            }
        }
        #[cfg(target_os = "windows")]
        {
            if let Some(w) = std::env::var_os("WINDIR") {
                v.push(PathBuf::from(w).join("Fonts"));
            }
            if let Some(l) = std::env::var_os("LOCALAPPDATA") {
                v.push(PathBuf::from(l).join("Microsoft\\Windows\\Fonts"));
            }
        }
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        {
            let var = |k: &str| std::env::var_os(k);
            v.extend(xdg_font_dirs(var("HOME"), var("XDG_DATA_HOME"), var("XDG_DATA_DIRS")));
        }
        v
    }

    /// Scans `dirs` recursively (depth ≤ 5, font files only, nothing but regular files opened). Unreadable files are skipped.
    pub fn scan(dirs: &[PathBuf]) -> FaceNameIndex {
        let mut idx = FaceNameIndex::default();
        for f in font_files(dirs) {
            idx.add_file(&f);
        }
        idx
    }

    /// Indexes every face of one font file.
    pub fn add_file(&mut self, path: &Path) {
        let Ok(bytes) = open_file(path, MAX_FONT_FILE) else {
            return;
        };
        self.add_data(path, bytes.as_ref());
    }

    /// Indexes every face of the font file `path` whose bytes the caller has read already.
    pub(crate) fn add_data(&mut self, path: &Path, data: &[u8]) {
        // (original collection index, face): malformed entries are skipped without shifting
        // the indices of the faces after them
        let fonts: Vec<(u32, FontRef)> = match FileRef::new(data) {
            Ok(FileRef::Font(f)) => vec![(0, f)],
            Ok(FileRef::Collection(c)) => c
                .iter()
                .enumerate()
                .filter_map(|(i, f)| f.ok().map(|f| (i as u32, f)))
                .collect(),
            Err(_) => return,
        };
        self.files += 1;
        for (i, f) in &fonts {
            let loc = FaceLocation {
                path: path.to_path_buf(),
                index: *i,
            };
            let get = |id| {
                f.localized_strings(id)
                    .english_or_first()
                    .map(|s| s.chars().collect::<String>())
            };
            for id in [StringId::FULL_NAME, StringId::POSTSCRIPT_NAME] {
                if let Some(n) = get(id) {
                    self.map.entry(key(&n)).or_insert_with(|| loc.clone());
                }
            }
            let fam = get(StringId::TYPOGRAPHIC_FAMILY_NAME).or_else(|| get(StringId::FAMILY_NAME));
            let sub = get(StringId::TYPOGRAPHIC_SUBFAMILY_NAME).or_else(|| get(StringId::SUBFAMILY_NAME));
            if let (Some(fam), Some(sub)) = (fam, sub) {
                self.map
                    .entry(key(&format!("{fam} {sub}")))
                    .or_insert_with(|| loc.clone());
            }
        }
    }

    /// Adds one name of a face found by another scan: ADR 0004's system font index feeds this
    /// index, so the platform folders are scanned once. The first location of a name wins.
    pub fn insert(&mut self, name: &str, loc: FaceLocation) {
        if !name.trim().is_empty() {
            self.map.entry(key(name)).or_insert(loc);
        }
    }

    /// Counts one indexed file (see [`FaceNameIndex::files`]) for a scan that uses
    /// [`FaceNameIndex::insert`].
    pub fn count_file(&mut self) {
        self.files += 1;
    }

    /// Looks up a `local()` name.
    pub fn find(&self, name: &str) -> Option<&FaceLocation> {
        self.map.get(&key(name))
    }

    /// Number of indexed names / files.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn files(&self) -> usize {
        self.files
    }
}

/// Size cap of one font file read by a folder scan.
pub(crate) const MAX_FONT_FILE: usize = 256 << 20;

/// Folder depth a scan descends to below each of its folders.
const MAX_DEPTH: usize = 5;

/// The font files below `dirs`, recursively (depth ≤ 5), without opening any of them: entries
/// named `.ttf`, `.otf`, `.ttc` or `.otc` (any case) that are regular files or symbolic links
/// (a link is followed when the file is opened, which accepts regular files only). FIFOs,
/// sockets and devices are skipped here, linked folders are not descended into.
pub(crate) fn font_files(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for d in dirs {
        collect(d, 0, &mut out);
    }
    out
}

fn collect(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            collect(&p, depth + 1, out);
        } else if (ft.is_file() || ft.is_symlink()) && has_font_extension(&p) {
            out.push(p);
        }
    }
}

fn has_font_extension(p: &Path) -> bool {
    let ext = p.extension().and_then(|x| x.to_str()).map(str::to_ascii_lowercase);
    matches!(ext.as_deref(), Some("ttf" | "otf" | "ttc" | "otc"))
}

/// The Linux/FreeBSD font folders, from the environment values given (fontconfig's default
/// configuration plus the XDG data folders): the system folders `$XDG_DATA_DIRS/*/fonts`
/// (default `/usr/local/share:/usr/share`) and fontconfig's built-in `/usr/share/fonts` and
/// `/usr/local/share/fonts`, then the user's `$XDG_DATA_HOME/fonts` (default
/// `~/.local/share/fonts`) and `~/.fonts`. Relative paths are ignored, as the XDG Base
/// Directory specification requires; duplicates are dropped. Meant for Unix values (paths
/// absolute from `/`, lists split with the platform's separator).
pub fn xdg_font_dirs(
    home: Option<OsString>,
    xdg_data_home: Option<OsString>,
    xdg_data_dirs: Option<OsString>,
) -> Vec<PathBuf> {
    let absolute = |p: PathBuf| p.is_absolute().then_some(p);
    let set = |v: Option<OsString>| v.filter(|s| !s.is_empty());
    let home = set(home).map(PathBuf::from).and_then(absolute);
    let data_dirs: Vec<PathBuf> = match set(xdg_data_dirs) {
        Some(s) => std::env::split_paths(&s).filter_map(absolute).collect(),
        None => vec![PathBuf::from("/usr/local/share"), PathBuf::from("/usr/share")],
    };
    let data_home = match set(xdg_data_home).map(PathBuf::from).and_then(absolute) {
        Some(p) => Some(p),
        None => home.as_ref().map(|h| h.join(".local/share")),
    };
    let mut v: Vec<PathBuf> = data_dirs.iter().map(|d| d.join("fonts")).collect();
    v.push(PathBuf::from("/usr/share/fonts"));
    v.push(PathBuf::from("/usr/local/share/fonts"));
    v.extend(data_home.map(|d| d.join("fonts")));
    v.extend(home.map(|h| h.join(".fonts")));
    let mut seen = std::collections::HashSet::new();
    v.retain(|p| seen.insert(p.clone()));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(s: &str) -> Option<OsString> {
        Some(OsString::from(s))
    }

    fn paths(v: &[&str]) -> Vec<PathBuf> {
        v.iter().map(PathBuf::from).collect()
    }

    /// Review round 1 of PR #279 (P2): the XDG data folders, with fontconfig's defaults. Unix
    /// only: the values are Unix paths (absolute from `/`, lists split at `:`).
    #[cfg(unix)]
    #[test]
    fn xdg_font_dirs_follow_the_environment_t6_r1() {
        let defaults = xdg_font_dirs(os("/home/u"), None, None);
        let want = [
            "/usr/local/share/fonts",
            "/usr/share/fonts",
            "/home/u/.local/share/fonts",
            "/home/u/.fonts",
        ];
        assert_eq!(defaults, paths(&want));
        // empty values count as unset
        assert_eq!(xdg_font_dirs(os("/home/u"), os(""), os("")), paths(&want));
        let custom = xdg_font_dirs(os("/home/u"), os("/data/u"), os("/opt/share:/usr/share:rel/share"));
        let want = [
            "/opt/share/fonts",
            "/usr/share/fonts",
            "/usr/local/share/fonts",
            "/data/u/fonts",
            "/home/u/.fonts",
        ];
        assert_eq!(custom, paths(&want));
        // a relative XDG_DATA_HOME is ignored; no HOME, no user folders
        let rel = xdg_font_dirs(os("/home/u"), os("rel"), None);
        assert!(rel.contains(&PathBuf::from("/home/u/.local/share/fonts")), "{rel:?}");
        let no_home = xdg_font_dirs(None, None, None);
        assert_eq!(no_home, paths(&["/usr/local/share/fonts", "/usr/share/fonts"]));
    }

    /// `platform_dirs` reads the XDG variables (the only test of this binary that touches the
    /// environment; the lock serialises any later one).
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    #[test]
    fn platform_dirs_read_xdg_variables_t6_r1() {
        static ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let keys = ["HOME", "XDG_DATA_HOME", "XDG_DATA_DIRS"];
        let saved: Vec<_> = keys.iter().map(std::env::var_os).collect();
        let set = |k: &str, v: Option<&OsString>| {
            // SAFETY: serialised by ENV; no other test of this binary reads these variables
            unsafe {
                match v {
                    Some(v) => std::env::set_var(k, v),
                    None => std::env::remove_var(k),
                }
            }
        };
        set("HOME", Some(&OsString::from("/home/t")));
        set("XDG_DATA_HOME", Some(&OsString::from("/xdg/home")));
        set("XDG_DATA_DIRS", Some(&OsString::from("/xdg/a:/xdg/b")));
        let dirs = FaceNameIndex::platform_dirs();
        for (k, v) in keys.iter().zip(&saved) {
            set(k, v.as_ref());
        }
        let want = [
            "/xdg/a/fonts",
            "/xdg/b/fonts",
            "/usr/share/fonts",
            "/usr/local/share/fonts",
            "/xdg/home/fonts",
            "/home/t/.fonts",
        ];
        assert_eq!(dirs, paths(&want));
    }
}
