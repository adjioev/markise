//! The reader's folds in the view (issue #291): sections under their headings and code blocks
//! down to their first line. The state lives in the model's cross-block index
//! ([`crate::model::folds`]), by source position; the view derives what is hidden by item with the
//! disclosures ([`crate::disclosure`]), so heights, the caret's skipping of hidden items and the
//! paging of far-away items work as they do for a closed `<details>`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;

use crate::model::folds::{self, FoldKind, ViewFold};
use crate::model::{Item, ItemKind};

use super::View;

/// Code blocks' line counts, by the block's start, length and content: reading them copies every
/// line's span, so a warm frame must not read them again for the code blocks on screen.
#[derive(Default)]
pub(super) struct FoldLines {
    counts: RefCell<HashMap<(usize, usize, u64), usize>>,
    /// Blocks whose lines were read (tests).
    reads: Cell<u64>,
}

/// Entries kept before the counts are dropped.
const MAX_FOLD_LINES: usize = 4096;

impl View {
    /// Times a code block's lines were read for folding (tests: a warm frame reads none).
    pub fn fold_line_reads(&self) -> u64 {
        self.fold_lines.reads.get()
    }

    /// The content lines of the code block whose first item is `i`.
    fn code_lines(&self, i: usize, it: &Item) -> usize {
        let start = self.model.item_start(i);
        let key = (start, it.len, it.content_hash);
        if let Some(&n) = self.fold_lines.counts.borrow().get(&key) {
            return n;
        }
        self.fold_lines.reads.set(self.fold_lines.reads.get() + 1);
        let n = self.doc.leaf_outline(start).map_or(0, |l| l.line_count);
        let mut counts = self.fold_lines.counts.borrow_mut();
        if counts.len() >= MAX_FOLD_LINES {
            counts.clear();
        }
        counts.insert(key, n);
        n
    }

    /// What item `i` can fold: a heading of the document's own (top level, in no block) its
    /// section, the first item of a code block of more than one line the block.
    pub fn foldable(&self, i: usize) -> Option<FoldKind> {
        let it = self.model.items.get(i)?;
        let start = self.model.item_start(i);
        match it.kind {
            ItemKind::Heading { .. } if it.containers.is_empty() => Some(FoldKind::Section),
            ItemKind::Code { .. } if self.first_of_block(i, start) && self.code_lines(i, it) >= 2 => {
                Some(FoldKind::Code)
            }
            _ => None,
        }
    }

    /// Item `i` is the first item of its block (later segments share its start).
    fn first_of_block(&self, i: usize, start: usize) -> bool {
        i == 0 || self.model.item_start(i - 1) != start
    }

    /// Item `i` heads a fold the reader closed: its kind.
    pub fn folded(&self, i: usize) -> Option<FoldKind> {
        self.disclosures.folded.get(&i).copied()
    }

    /// Folds or unfolds what item `i` heads; `true` when something changed.
    pub fn toggle_fold(&mut self, i: usize) -> bool {
        if self.folded(i).is_some() {
            self.unfold_item(i)
        } else {
            self.fold_item(i)
        }
    }

    /// Folds what item `i` heads; `false` when it folds nothing or is folded.
    pub fn fold_item(&mut self, i: usize) -> bool {
        let Some(kind) = self.foldable(i) else { return false };
        let Some(fold) = folds::fold_of(&*self.doc, kind, self.model.item_start(i)) else {
            return false;
        };
        self.add_folds(vec![fold])
    }

    /// Folds or unfolds the fold of `kind` starting at source offset `start` (the Source mode's
    /// gutter, where items are not at hand); `true` when something changed.
    pub fn toggle_fold_starting(&mut self, start: usize, kind: FoldKind) -> bool {
        if self.model.cross.view_folds().get(start).is_some() {
            return self.remove_folds(&[start]);
        }
        let Some(fold) = folds::fold_of(&*self.doc, kind, start) else {
            return false;
        };
        self.add_folds(vec![fold])
    }

    /// Unfolds what item `i` heads; `false` when it was not folded.
    pub fn unfold_item(&mut self, i: usize) -> bool {
        let start = self.model.item_start(i);
        self.remove_folds(&[start])
    }

    /// Folds the innermost thing around source offset `at`: the code block holding it, else the
    /// section it is in. Returns the fold's start when one was made.
    pub fn fold_at(&mut self, at: usize) -> Option<usize> {
        let fold = self.code_fold_at(at).or_else(|| self.section_fold_at(at))?;
        self.add_folds(vec![fold]).then_some(fold.start)
    }

    /// The fold of the code block holding `at`.
    fn code_fold_at(&self, at: usize) -> Option<ViewFold> {
        let leaf = self.doc.leaf(at)?;
        let fold = folds::code_fold(&*self.doc, leaf.span.start)?;
        (fold.start <= at && at <= fold.end).then_some(fold)
    }

    /// The fold of the section `at` is in: under the nearest heading of the document's own that
    /// starts at or before it.
    fn section_fold_at(&self, at: usize) -> Option<ViewFold> {
        let t = self.doc.top_at(at)?;
        (0..=t)
            .rev()
            .filter(|&k| self.doc.top_heading_level(k).is_some())
            .filter_map(|k| self.doc.top_span(k))
            .find_map(|span| {
                let leaf = self.doc.leaf(span.start)?;
                folds::section_fold(&*self.doc, leaf.span.start)
            })
            .filter(|f| f.start <= at && at <= f.end)
    }

    /// Unfolds what holds source offset `at`: the folds hiding it and the one it heads. `true`
    /// when one was unfolded.
    pub fn unfold_at(&mut self, at: usize) -> bool {
        let starts: Vec<usize> = self
            .model
            .cross
            .view_folds()
            .iter()
            .filter(|f| f.start <= at && (at <= f.start + f.keep || f.hides(at)))
            .map(|f| f.start)
            .collect();
        self.remove_folds(&starts)
    }

    /// Folds every section of the document; code blocks folded stay so. Returns how many
    /// sections are folded.
    pub fn fold_all_sections(&mut self) -> usize {
        let mut all = folds::all_sections(&*self.doc);
        let n = all.len();
        all.extend(
            (self.model.cross.view_folds().iter())
                .filter(|f| f.kind == FoldKind::Code)
                .copied(),
        );
        self.set_folds(all);
        n
    }

    /// Unfolds everything the reader folded; `false` when nothing was.
    pub fn unfold_all(&mut self) -> bool {
        self.set_folds(Vec::new())
    }

    /// The reader's folds, to put back later ([`View::restore_folds`]): by start and kind.
    pub fn fold_state(&self) -> Vec<(usize, FoldKind)> {
        (self.model.cross.view_folds().iter())
            .map(|f| (f.start, f.kind))
            .collect()
    }

    /// Puts back folds kept by [`View::fold_state`]; those the document no longer has go.
    pub fn restore_folds(&mut self, wanted: &[(usize, FoldKind)]) -> bool {
        let found = folds::restore(&*self.doc, wanted);
        self.set_folds(found)
    }

    /// Where a caret at `at` goes when a fold hides it: the end of what the outermost such fold
    /// shows. `None` when nothing hides it.
    pub fn caret_out_of_folds(&self, at: usize) -> Option<usize> {
        let folds = self.model.cross.view_folds();
        let outer = folds.hiding(at).into_iter().next()?;
        let f = folds.get(outer)?;
        Some(f.start + f.keep)
    }

    /// Unfolds the folds hiding source offset `at` (a caret moved there); `true` when one opened.
    pub fn unfold_hiding(&mut self, at: usize) -> bool {
        self.reveal_folds(None, Some(at))
    }

    /// Opens the reader's folds hiding item `i` or source offset `at`; `true` when one opened.
    pub(super) fn reveal_folds(&mut self, i: Option<usize>, at: Option<usize>) -> bool {
        let mut starts = i.map(|i| self.disclosures.folds_hiding(i)).unwrap_or_default();
        if let Some(at) = at {
            starts.extend(self.model.cross.view_folds().hiding(at));
        }
        !starts.is_empty() && self.remove_folds(&starts)
    }

    fn add_folds(&mut self, add: Vec<ViewFold>) -> bool {
        let cross = &mut Arc::make_mut(&mut self.model).cross;
        let mut changed = false;
        for f in add {
            changed |= cross.add_view_fold(f);
        }
        self.folds_changed(changed)
    }

    fn remove_folds(&mut self, starts: &[usize]) -> bool {
        if starts.is_empty() {
            return false;
        }
        let cross = &mut Arc::make_mut(&mut self.model).cross;
        let mut changed = false;
        for &s in starts {
            changed |= cross.remove_view_fold(s);
        }
        self.folds_changed(changed)
    }

    fn set_folds(&mut self, folds: Vec<ViewFold>) -> bool {
        let changed = Arc::make_mut(&mut self.model).cross.set_view_folds(folds);
        self.folds_changed(changed)
    }

    /// What is hidden changed: derived again, heights again; the caret's item, if now hidden,
    /// loses its editing state.
    fn folds_changed(&mut self, changed: bool) -> bool {
        if !changed {
            return false;
        }
        self.disclosures.update(&self.model);
        if self.focus.as_ref().is_some_and(|(i, _, _)| self.disclosures.hidden(*i)) {
            self.focus = None;
        }
        self.reset_heights();
        true
    }

    /// A folded code block's first item: the bytes and lines it hides (layout key, the note).
    pub(super) fn code_fold_of(&self, i: usize) -> Option<ViewFold> {
        if self.folded(i)? != FoldKind::Code {
            return None;
        }
        self.model.cross.view_folds().get(self.model.item_start(i)).copied()
    }

    /// What item `i` of a folded code block shows: its first line, with the note on the last item
    /// showing it.
    pub(super) fn code_fold_params(&self, i: usize) -> Option<crate::block::CodeFold> {
        self.code_fold_of(i)?;
        let start = self.model.item_start(i);
        let first = (0..=i)
            .rev()
            .find(|&k| k == 0 || self.model.item_start(k - 1) != start)?;
        let it = self.model.items.get(first)?;
        let next_shows = self.folded(i + 1).is_some() && self.model.item_start(i + 1) == start;
        Some(crate::block::CodeFold {
            hidden_lines: self.code_lines(first, it).saturating_sub(1).max(1),
            last: !next_shows,
        })
    }

    /// The estimate of a folded code block's first item: its first line and the note.
    pub(super) fn folded_code_estimate(&self, i: usize, it: &Item) -> Option<f32> {
        if !matches!(it.kind, ItemKind::Code { .. }) || self.folded(i) != Some(FoldKind::Code) {
            return None;
        }
        let t = &self.theme;
        let line = (t.code_block_size() * 1.5).round();
        let note = match self.code_fold_params(i) {
            Some(cf) if cf.last => crate::block::code_fold_note_height(t),
            _ => 0.0,
        };
        Some(t.block_spacing + line + 2.0 * t.code_block.padding + note)
    }

    /// A page's estimate where the reader's folds hide part of it: what is shown of it, by the
    /// share of its bytes, and the folded headings standing in it. `None` when no fold reaches it.
    pub(super) fn folded_page_estimate(&self, shown: f32, source: std::ops::Range<usize>) -> Option<f32> {
        let folds = self.model.cross.view_folds();
        if !folds.meets(source.start, source.end) {
            return None;
        }
        let total = source.len().max(1) as f32;
        let hidden = folds.hidden_bytes(source.start, source.end) as f32;
        let mut h = shown * (1.0 - hidden / total).clamp(0.0, 1.0);
        for level in folds.shown_heads(source.start, source.end) {
            h += self.heading_estimate(level);
        }
        Some(h)
    }

    /// The estimated height of a heading of `level`, as a page's statistics count one.
    pub(super) fn heading_estimate(&self, level: u8) -> f32 {
        let t = &self.theme;
        let li = (level as usize).clamp(1, 6) - 1;
        let hs = &t.headings[li];
        let pad = 2.0 * t.heading_decor[li].padding[1];
        let extra = (hs.margin_top - t.block_spacing).max(0.0);
        t.block_spacing + extra + hs.size * 1.3 + hs.margin_bottom + pad
    }
}
