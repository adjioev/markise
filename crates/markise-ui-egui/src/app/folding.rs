//! Folding (issue #291) at the application's level: the View → Folding commands, and the folds
//! of each document kept for the session, so a document opened again shows them as it did. They
//! are view state: never written to the file. The restored session (issue #290) keeps those of
//! the document in front with its caret and scroll position, so they come back after a restart.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use markise_layout::FoldKind;

use super::MarkiseApp;

/// The reader's folds of a document: where each starts, and what it folds.
pub type FoldState = Vec<(usize, FoldKind)>;

/// The folds of the documents opened in this session, by path.
#[derive(Default)]
pub struct FoldMemory {
    by_path: HashMap<PathBuf, FoldState>,
    /// The folds kept for a document shown in part (progressive open), by its id: put back
    /// when the whole of it is in, as most of them lie past the part.
    pending: Option<(u64, FoldState)>,
}

impl FoldMemory {
    /// The folds kept for `path`.
    pub fn of(&self, path: &Path) -> Option<&FoldState> {
        self.by_path.get(path)
    }

    /// Keeps `folds` for `path` (none: forgets it).
    pub fn keep(&mut self, path: &Path, folds: FoldState) {
        if folds.is_empty() {
            self.by_path.remove(path);
        } else {
            self.by_path.insert(path.to_path_buf(), folds);
        }
    }
}

impl MarkiseApp {
    /// View → Folding: `view.fold`, `view.unfold`, `view.foldAll` or `view.unfoldAll`.
    pub(super) fn fold_command(&mut self, id: &str) -> bool {
        let Some(d) = &mut self.doc else { return false };
        let ed = &mut d.viewer.ed;
        let changed = match id {
            "view.fold" => ed.fold_at_caret(),
            "view.unfold" => ed.unfold_at_caret(),
            "view.foldAll" => ed.fold_all() > 0,
            _ => ed.unfold_all(),
        };
        self.remember_folds();
        changed
    }

    /// The document's folds, kept for the session.
    pub fn fold_memory(&self) -> &FoldMemory {
        &self.folds
    }

    /// Keeps the open document's folds for the session; a document still in part keeps those
    /// waiting for the rest too.
    pub(super) fn remember_folds(&mut self) {
        let Some(d) = self.doc.as_ref().filter(|d| !d.untitled) else {
            return;
        };
        let mut folds = d.viewer.ed.view.fold_state();
        if let Some((_, waiting)) = self.folds.pending.as_ref().filter(|(id, _)| *id == d.id) {
            folds = merged(folds, waiting);
        }
        self.folds.keep(&d.path, folds);
    }

    /// What was kept for this document, in its new viewer. Shown in part, it gets those in the
    /// part now and all of them when the rest is in ([`MarkiseApp::complete_folds`]).
    pub(super) fn bring_back_folds(&mut self) {
        let Some(d) = &mut self.doc else { return };
        self.folds.pending = None;
        let Some(folds) = self.folds.of(&d.path) else { return };
        d.viewer.ed.view.restore_folds(folds);
        if d.partial {
            self.folds.pending = Some((d.id, folds.clone()));
        }
    }

    /// The folds a restored session kept for the open document: put back, and kept for the
    /// session as the reader's own.
    pub(super) fn restore_session_folds(&mut self, s: &markise_engine::last_session::SessionDoc) {
        if s.folds.is_empty() {
            return;
        }
        let Some(d) = self.doc.as_mut() else { return };
        d.viewer.ed.view.restore_folds(&s.folds);
        self.remember_folds();
    }

    /// The whole of document `id` is in: the folds kept for it are put back with those made
    /// meanwhile.
    pub(super) fn complete_folds(&mut self, id: u64) {
        let Some((_, waiting)) = self.folds.pending.take_if(|(p, _)| *p == id) else {
            return;
        };
        let Some(d) = self.doc.as_mut().filter(|d| d.id == id) else {
            return;
        };
        let all = merged(d.viewer.ed.view.fold_state(), &waiting);
        d.viewer.ed.view.restore_folds(&all);
    }
}

/// `a` and the folds of `b` at other starts.
fn merged(mut a: FoldState, b: &FoldState) -> FoldState {
    for &(start, kind) in b {
        if !a.iter().any(|f| f.0 == start) {
            a.push((start, kind));
        }
    }
    a.sort_by_key(|f| f.0);
    a
}
