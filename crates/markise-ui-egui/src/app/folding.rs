//! Folding (issue #291) at the application's level: the View → Folding commands, and the folds
//! of each document kept for the session, so a document opened again shows them as it did. They
//! are view state: never written to the file, and gone when the application quits (a session
//! restore can take [`FoldMemory::of`] and give it back through [`FoldMemory::keep`]).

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

    /// Keeps the open document's folds for the session.
    pub(super) fn remember_folds(&mut self) {
        if let Some(d) = &self.doc
            && !d.untitled
        {
            self.folds.keep(&d.path, d.viewer.ed.view.fold_state());
        }
    }

    /// What was kept for this document, in its new viewer.
    pub(super) fn bring_back_folds(&mut self) {
        let Some(d) = &mut self.doc else { return };
        if let Some(folds) = self.folds.of(&d.path) {
            d.viewer.ed.view.restore_folds(folds);
        }
    }
}
