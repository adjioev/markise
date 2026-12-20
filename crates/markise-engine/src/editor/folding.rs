//! Folding sections and code blocks (issue #291) from the editor: the view keeps the folds
//! ([`markise_layout::View::toggle_fold`] and friends); here the caret is kept out of what they
//! hide, and the source pane folds away the same lines.

use std::ops::Range;

use markise_doc::Selection;
use markise_layout::{FoldKind, ViewFolds};

use super::surface::EditorView;

impl EditorView {
    /// Folds or unfolds what item `idx` heads. A caret the fold now hides moves to the end of
    /// what it shows, so nothing is typed out of sight. No edit, no undo entry.
    pub fn toggle_fold(&mut self, idx: usize) -> bool {
        let changed = self.view.toggle_fold(idx);
        self.caret_out_of_folds();
        changed
    }

    /// Folds or unfolds the fold of `kind` starting at source offset `start` (Source mode's
    /// gutter), keeping the caret out of what it hides.
    pub fn toggle_fold_starting(&mut self, start: usize, kind: FoldKind) -> bool {
        let changed = self.view.toggle_fold_starting(start, kind);
        self.caret_out_of_folds();
        changed
    }

    /// Folds the innermost thing around the caret: the code block holding it, else its section.
    pub fn fold_at_caret(&mut self) -> bool {
        let at = self.caret_offset();
        let folded = self.view.fold_at(at).is_some();
        self.caret_out_of_folds();
        folded
    }

    /// Unfolds what holds the caret.
    pub fn unfold_at_caret(&mut self) -> bool {
        let at = self.caret_offset();
        self.view.unfold_at(at)
    }

    /// Folds every section of the document.
    pub fn fold_all(&mut self) -> usize {
        let n = self.view.fold_all_sections();
        self.caret_out_of_folds();
        n
    }

    /// Unfolds everything.
    pub fn unfold_all(&mut self) -> bool {
        self.view.unfold_all()
    }

    /// The caret of the pane in use: the source pane's in Source mode.
    fn caret_offset(&self) -> usize {
        match &self.source {
            Some(p) => p.sel.primary().focus.offset,
            None => self.session.selection().primary().focus.offset,
        }
    }

    /// A caret a fold hides goes to the end of what the fold shows.
    fn caret_out_of_folds(&mut self) {
        let at = self.session.selection().primary().focus.offset;
        if let Some(to) = self.view.caret_out_of_folds(at) {
            self.set_selection(Selection::caret(to));
            self.refresh_focus();
        }
        let source_at = self.source.as_ref().map(|p| p.sel.primary().focus.offset);
        if let Some(to) = source_at.and_then(|at| self.view.caret_out_of_folds(at)) {
            self.source_set_selection(Selection::caret(to));
        }
    }

    /// Before the source pane draws: a source caret moved into a fold opens it (arrow keys
    /// across a line break, Page Down, a find hit), and the pane folds away the lines the folds
    /// hide.
    pub fn source_follow_folds(&mut self) {
        let Some(at) = self.source.as_ref().map(|p| p.sel.primary().focus.offset) else {
            return;
        };
        self.view.unfold_hiding(at);
        let seen = (self.view.model().cross.view_folds().generation(), self.changes());
        if self.source.as_ref().is_some_and(|p| p.folds_seen == Some(seen)) {
            return;
        }
        let ranges = hidden_lines(self.session.text(), self.view.model().cross.view_folds());
        if let Some(p) = self.source.as_mut() {
            p.view.set_hidden(ranges);
            p.folds_seen = Some(seen);
        }
    }
}

/// The whole lines the folds hide in `text`: from the line after what a fold shows to its end
/// (a section's end is the next heading's start; a code block's last line goes with it).
pub fn hidden_lines(text: &str, folds: &ViewFolds) -> Vec<Range<usize>> {
    folds
        .iter()
        .filter_map(|f| {
            let from = line_after(text, f.start + f.keep);
            let to = match f.kind {
                FoldKind::Section => f.end,
                FoldKind::Code => line_after(text, f.end),
            };
            (from < to).then_some(from..to.min(text.len()))
        })
        .collect()
}

/// The start of the line after the one holding `at` (the end of the text when there is none).
fn line_after(text: &str, at: usize) -> usize {
    let at = at.min(text.len());
    text[at..].find('\n').map_or(text.len(), |k| at + k + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_after_the_kept_part_up_to_the_end() {
        assert_eq!(line_after("ab\ncd\n", 1), 3);
        assert_eq!(line_after("ab", 1), 2);
    }
}
