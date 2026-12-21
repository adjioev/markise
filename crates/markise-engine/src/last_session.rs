//! The last session (issue #290): what was open when Markise quit — the folder and the
//! documents with their caret, scroll position and view mode — so the next start can reopen
//! it (setting `files.restoreSession`, on by default).
//!
//! Stored as `session.json` in the app's state folder (the `recovery` folder next to the
//! settings file, which also holds `recent.json`). It names files only and never holds document
//! text: an unsaved draft is never reopened from here, that stays with crash recovery.
//!
//! ```json
//! {
//!   "version": 1,
//!   "folder": "/Users/me/notes",
//!   "documents": [
//!     { "path": "/Users/me/notes/todo.md", "caret": 120, "view": "source",
//!       "scroll": { "offset": 96, "nth": 0, "dy": 12.5 } }
//!   ],
//!   "active": 0
//! }
//! ```
//!
//! Offsets are byte offsets into the file's text. `scroll` is the position at the top of the
//! view by source position (the item starting at `offset`, the `nth` of the items starting
//! there, `dy` points into it), so it survives a different window size. Paths that are not
//! valid Unicode are not recorded. A malformed or newer file reads as no session.

use std::path::{Path, PathBuf};

use markise_layout::FoldKind;
use serde_json::{Map, Value};

/// The file name in the state folder.
pub const FILE_NAME: &str = "session.json";

/// The format version this build writes and reads.
const VERSION: u64 = 1;
/// Folds kept per document at most.
const MAX_FOLDS: usize = 100_000;

/// A larger file is not read (it is not one Markise wrote).
const MAX_BYTES: u64 = 1 << 20;

/// At most this many documents are kept.
const MAX_DOCUMENTS: usize = 64;

/// The view mode a document was shown in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionView {
    #[default]
    Rendered,
    Source,
    SideBySide,
}

impl SessionView {
    pub fn as_str(self) -> &'static str {
        match self {
            SessionView::Rendered => "rendered",
            SessionView::Source => "source",
            SessionView::SideBySide => "sideBySide",
        }
    }

    pub fn parse(s: &str) -> Option<SessionView> {
        match s {
            "rendered" => Some(SessionView::Rendered),
            "source" => Some(SessionView::Source),
            "sideBySide" => Some(SessionView::SideBySide),
            _ => None,
        }
    }
}

/// The scroll position by source position (see the module docs).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollPos {
    pub offset: usize,
    pub nth: usize,
    pub dy: f32,
}

/// One open document.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionDoc {
    pub path: PathBuf,
    /// The caret (byte offset).
    pub caret: usize,
    pub scroll: ScrollPos,
    pub view: SessionView,
    /// The sections and code blocks the reader folded (issue #291): start and kind. Read back
    /// against the file as it is then; one that is not found again is dropped.
    pub folds: Vec<(usize, FoldKind)>,
}

/// What was open.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LastSession {
    /// The folder shown in the sidebar.
    pub folder: Option<PathBuf>,
    pub documents: Vec<SessionDoc>,
    /// Index of the document that was in front.
    pub active: usize,
}

impl LastSession {
    /// Nothing to reopen.
    pub fn is_empty(&self) -> bool {
        self.folder.is_none() && self.documents.is_empty()
    }

    /// The document that was in front.
    pub fn active_document(&self) -> Option<&SessionDoc> {
        self.documents.get(self.active).or(self.documents.first())
    }

    pub fn to_json(&self) -> String {
        let mut m = Map::new();
        m.insert("version".into(), Value::from(VERSION));
        if let Some(f) = self.folder.as_deref().and_then(Path::to_str) {
            m.insert("folder".into(), Value::from(f));
        }
        let docs: Vec<Value> = self.documents.iter().filter_map(doc_to_json).collect();
        m.insert("documents".into(), Value::Array(docs));
        m.insert("active".into(), Value::from(self.active));
        let mut out = serde_json::to_string_pretty(&Value::Object(m)).unwrap_or_else(|_| "{}".into());
        out.push('\n');
        out
    }

    /// Parses a session file; `None` when it is malformed or from a newer version.
    pub fn from_json(text: &str) -> Option<LastSession> {
        let Value::Object(m) = serde_json::from_str::<Value>(text).ok()? else {
            return None;
        };
        let version = m.get("version").and_then(Value::as_u64)?;
        if version > VERSION {
            return None;
        }
        let documents: Vec<SessionDoc> = match m.get("documents") {
            Some(Value::Array(v)) => v.iter().filter_map(doc_from_json).take(MAX_DOCUMENTS).collect(),
            _ => Vec::new(),
        };
        let active = m.get("active").and_then(Value::as_u64).unwrap_or(0) as usize;
        Some(LastSession {
            folder: m.get("folder").and_then(path_from_json),
            active: active.min(documents.len().saturating_sub(1)),
            documents,
        })
    }

    /// Resolves every path as opening it would (symbolic links and `..` resolved: the real
    /// file) and drops what is gone on disk or lies in the app's state folder `state_dir` (crash
    /// drafts: never reopened from here, also not through a link); returns what was dropped.
    /// The document in front stays in front when it is still there.
    pub fn checked(mut self, state_dir: &Path) -> (LastSession, Vec<PathBuf>) {
        let state = std::fs::canonicalize(state_dir).unwrap_or_else(|_| state_dir.to_path_buf());
        let mut missing = Vec::new();
        if let Some(f) = self.folder.take() {
            match resolve(&f, &state) {
                Some(real) if real.is_dir() => self.folder = Some(real),
                _ => missing.push(f),
            }
        }
        let mut kept = Vec::new();
        let mut active = 0;
        for (i, mut d) in self.documents.into_iter().enumerate() {
            match resolve(&d.path, &state) {
                Some(real) if real.is_file() => {
                    if i == self.active {
                        active = kept.len();
                    }
                    d.path = real;
                    kept.push(d);
                }
                _ => missing.push(d.path),
            }
        }
        self.active = active;
        self.documents = kept;
        (self, missing)
    }
}

/// The real path of `p` (as [`std::fs::canonicalize`]); `None` when it does not exist or lies
/// inside `state` (an already canonical folder).
fn resolve(p: &Path, state: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(p).ok()?;
    (!real.starts_with(state)).then_some(real)
}

fn doc_to_json(d: &SessionDoc) -> Option<Value> {
    let path = d.path.to_str()?;
    let mut v = serde_json::json!({
        "path": path,
        "caret": d.caret,
        "view": d.view.as_str(),
        "scroll": {
            "offset": d.scroll.offset,
            "nth": d.scroll.nth,
            "dy": (d.scroll.dy as f64 * 10.0).round() / 10.0,
        },
    });
    if !d.folds.is_empty()
        && let Some(m) = v.as_object_mut()
    {
        m.insert("folds".into(), folds_to_json(&d.folds));
    }
    Some(v)
}

/// `[[start, "section" | "code"], …]`.
fn folds_to_json(folds: &[(usize, FoldKind)]) -> Value {
    let item = |&(at, kind): &(usize, FoldKind)| serde_json::json!([at, fold_kind_name(kind)]);
    Value::Array(folds.iter().map(item).collect())
}

fn fold_kind_name(kind: FoldKind) -> &'static str {
    match kind {
        FoldKind::Section => "section",
        FoldKind::Code => "code",
    }
}

/// The folds written by [`folds_to_json`]; what is not understood is left out.
fn folds_from_json(v: Option<&Value>) -> Vec<(usize, FoldKind)> {
    let Some(Value::Array(items)) = v else {
        return Vec::new();
    };
    let fold = |item: &Value| {
        let pair = item.as_array()?;
        let at = pair.first()?.as_u64()? as usize;
        let kind = match pair.get(1)?.as_str()? {
            "section" => FoldKind::Section,
            "code" => FoldKind::Code,
            _ => return None,
        };
        Some((at, kind))
    };
    items.iter().filter_map(fold).take(MAX_FOLDS).collect()
}

fn doc_from_json(v: &Value) -> Option<SessionDoc> {
    let m = v.as_object()?;
    let num = |o: &Map<String, Value>, k: &str| o.get(k).and_then(Value::as_u64).unwrap_or(0) as usize;
    let scroll = match m.get("scroll") {
        Some(Value::Object(s)) => ScrollPos {
            offset: num(s, "offset"),
            nth: num(s, "nth"),
            dy: s
                .get("dy")
                .and_then(Value::as_f64)
                .filter(|d| d.is_finite())
                .unwrap_or(0.0) as f32,
        },
        _ => ScrollPos::default(),
    };
    Some(SessionDoc {
        path: m.get("path").and_then(path_from_json)?,
        caret: num(m, "caret"),
        scroll,
        view: m
            .get("view")
            .and_then(Value::as_str)
            .and_then(SessionView::parse)
            .unwrap_or_default(),
        folds: folds_from_json(m.get("folds")),
    })
}

/// An absolute path (a relative one would depend on the working folder of the next start).
fn path_from_json(v: &Value) -> Option<PathBuf> {
    let p = PathBuf::from(v.as_str()?);
    p.is_absolute().then_some(p)
}

/// `<state dir>/session.json`.
pub fn session_path(state_dir: &Path) -> PathBuf {
    state_dir.join(FILE_NAME)
}

/// Reads the session file; `None` when it is missing, too large or malformed.
pub fn load(path: &Path) -> Option<LastSession> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    LastSession::from_json(&std::fs::read_to_string(path).ok()?)
}

/// Writes the session file (temp file + rename); an empty session removes it.
pub fn save(path: &Path, s: &LastSession) -> std::io::Result<()> {
    if s.is_empty() {
        return forget(path);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    crate::recovery::atomic_write(path, s.to_json().as_bytes())
}

/// Removes the session file (restoring was turned off, or nothing was open).
pub fn forget(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(path: &Path, view: SessionView) -> SessionDoc {
        SessionDoc {
            path: path.to_path_buf(),
            caret: 7,
            scroll: ScrollPos {
                offset: 3,
                nth: 1,
                dy: 12.5,
            },
            view,
            folds: vec![(0, FoldKind::Section), (9, FoldKind::Code)],
        }
    }

    #[test]
    fn round_trips_folder_documents_caret_scroll_and_view() {
        let dir = tempfile::tempdir().unwrap();
        let s = LastSession {
            folder: Some(dir.path().to_path_buf()),
            documents: vec![
                doc(&dir.path().join("a.md"), SessionView::Source),
                doc(&dir.path().join("b.md"), SessionView::SideBySide),
            ],
            active: 1,
        };
        assert_eq!(LastSession::from_json(&s.to_json()), Some(s.clone()));
        let file = session_path(dir.path());
        save(&file, &s).unwrap();
        assert_eq!(load(&file), Some(s));
    }

    #[test]
    fn malformed_newer_or_relative_entries_are_not_restored() {
        assert_eq!(LastSession::from_json("not json"), None);
        assert_eq!(LastSession::from_json(r#"{"version":2,"documents":[]}"#), None);
        assert_eq!(LastSession::from_json(r#"{"documents":[]}"#), None, "no version");
        let s = LastSession::from_json(r#"{"version":1,"folder":"rel","documents":[{"path":"x.md"},{"caret":3}]}"#)
            .unwrap();
        assert!(s.is_empty(), "{s:?}");
        // unknown view and odd numbers fall back to defaults
        // (an absolute path on every platform)
        let abs = std::env::temp_dir().join("a.md");
        let doc =
            serde_json::json!({"path": abs.to_str().unwrap(), "view": "weird", "caret": -1, "scroll": {"dy": "x"}});
        let s = LastSession::from_json(&serde_json::json!({"version": 1, "active": 9, "documents": [doc]}).to_string())
            .unwrap();
        let d = &s.documents[0];
        assert_eq!(
            (d.caret, d.view, d.scroll, s.active),
            (0, SessionView::Rendered, ScrollPos::default(), 0)
        );
    }

    #[test]
    fn missing_files_and_folders_are_dropped_and_reported() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let state = root.join("state");
        std::fs::create_dir_all(&state).unwrap();
        let kept = root.join("kept.md");
        std::fs::write(&kept, "x").unwrap();
        let gone = root.join("gone.md");
        let s = LastSession {
            folder: Some(root.join("no-such-folder")),
            documents: vec![doc(&gone, SessionView::Rendered), doc(&kept, SessionView::Source)],
            active: 1,
        };
        let (s, missing) = s.checked(&state);
        assert_eq!(missing, vec![root.join("no-such-folder"), gone]);
        assert_eq!(s.folder, None);
        assert_eq!(s.active_document().map(|d| d.path.clone()), Some(kept));
        assert_eq!(s.active, 0, "the front document is still in front");
    }

    /// Codex review of #290: a recorded note replaced by a link to a crash draft is not
    /// reopened as a document; paths come back resolved, as opening them would.
    #[cfg(unix)]
    #[test]
    fn links_are_resolved_and_drafts_in_the_state_folder_are_never_reopened() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let state = root.join("state");
        std::fs::create_dir_all(state.join("session-1")).unwrap();
        let draft = state.join("session-1").join("draft.md");
        std::fs::write(&draft, "unsaved").unwrap();
        let note = root.join("note.md");
        std::os::unix::fs::symlink(&draft, &note).unwrap();
        let real = root.join("real.md");
        std::fs::write(&real, "x").unwrap();
        let alias = root.join("alias.md");
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        let s = LastSession {
            folder: Some(root.join("state").join("..")),
            documents: vec![doc(&note, SessionView::Rendered), doc(&alias, SessionView::Rendered)],
            active: 1,
        };
        let (s, missing) = s.checked(&state);
        assert_eq!(missing, vec![note]);
        assert_eq!(s.folder, Some(root.clone()));
        assert_eq!(s.documents.len(), 1);
        assert_eq!(s.documents[0].path, real, "the real file, as Open would show it");
        // the state folder itself (or a draft named directly) is never restored
        let s = LastSession {
            folder: Some(state.clone()),
            documents: vec![doc(&draft, SessionView::Rendered)],
            active: 0,
        };
        let (s, missing) = s.checked(&state);
        assert!(s.is_empty() && missing.len() == 2, "{s:?}");
    }

    #[test]
    fn an_empty_session_removes_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = session_path(dir.path());
        let s = LastSession {
            folder: Some(dir.path().to_path_buf()),
            ..Default::default()
        };
        save(&file, &s).unwrap();
        assert!(file.is_file());
        save(&file, &LastSession::default()).unwrap();
        assert!(!file.exists());
        forget(&file).unwrap();
    }
}
