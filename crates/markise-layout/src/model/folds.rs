//! Folds the reader makes (issue #291): a section folded under its heading, a code block folded to
//! its first line.
//!
//! View state, as a closed callout's is (ADR 0025): by source position, in memory, never in the
//! file, with no dirty state and no undo entry. Only closed folds are kept: unfolding forgets one,
//! so a document nobody folded pays nothing here.
//!
//! A fold covers `start..end` and shows its first `keep` bytes: a heading's own lines, or a code
//! block's opening and its first line of code. A section ends where the next heading of the same
//! or a higher level starts, else at the end of the text. Only the document's own headings count,
//! top-level ones outside any named block (ADR 0018): a heading in a card is part of a section,
//! never the start or the end of one.
//!
//! Format-neutral: headings are read through [`FormatDoc::top_heading_level`], code blocks
//! through [`FormatDoc::leaf`].

use std::ops::Range;

use markise_doc::{EditSummary, FormatDoc, LeafKind, LeafOutline};

/// What a fold folds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FoldKind {
    /// A heading and everything up to the next heading of the same or a higher level.
    Section,
    /// A code block, down to its first line.
    Code,
}

/// A closed fold, by source position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewFold {
    pub kind: FoldKind,
    /// Start of the heading's or the code block's leaf.
    pub start: usize,
    /// Bytes from `start` that stay shown.
    pub keep: usize,
    /// Where what it hides ends: the next section's start, or the code block's end.
    pub end: usize,
    /// The heading's level (0 for code).
    pub level: u8,
    /// A section running to the end of the text: its end is out of sight too (no heading
    /// stands there).
    pub to_end: bool,
}

impl ViewFold {
    /// The bytes it hides.
    pub fn hidden(&self) -> Range<usize> {
        (self.start + self.keep).min(self.end)..self.end
    }

    /// Whether source offset `at` is out of sight. The end of the kept part is not; the next
    /// section's start is not, a code block's own end is.
    pub fn hides(&self, at: usize) -> bool {
        let h = self.hidden();
        let past_end = match self.kind {
            FoldKind::Section => at < h.end || (self.to_end && at == h.end),
            FoldKind::Code => at <= h.end,
        };
        h.start < at && past_end
    }
}

/// The closed folds of a document, by their starts.
#[derive(Clone, Debug, Default)]
pub struct ViewFolds {
    folds: Vec<ViewFold>,
    /// Bumped whenever what is hidden changes (the source view follows it).
    generation: u64,
}

impl ViewFolds {
    pub fn is_empty(&self) -> bool {
        self.folds.is_empty()
    }

    pub fn len(&self) -> usize {
        self.folds.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = &ViewFold> + '_ {
        self.folds.iter()
    }

    /// Changes so far of what the folds hide.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn index(&self, start: usize) -> Result<usize, usize> {
        self.folds.binary_search_by_key(&start, |f| f.start)
    }

    /// The fold starting at `start`.
    pub fn get(&self, start: usize) -> Option<&ViewFold> {
        self.index(start).ok().map(|k| &self.folds[k])
    }

    /// Adds `fold` (replacing one at the same start); `false` when it was there as it is.
    pub(crate) fn insert(&mut self, fold: ViewFold) -> bool {
        match self.index(fold.start) {
            Ok(k) if self.folds[k] == fold => return false,
            Ok(k) => self.folds[k] = fold,
            Err(k) => self.folds.insert(k, fold),
        }
        self.generation += 1;
        true
    }

    /// Forgets the fold starting at `start`; `false` when there was none.
    pub(crate) fn remove(&mut self, start: usize) -> bool {
        let Ok(k) = self.index(start) else { return false };
        self.folds.remove(k);
        self.generation += 1;
        true
    }

    /// Replaces every fold; `false` when nothing changed.
    pub(crate) fn set_all(&mut self, mut folds: Vec<ViewFold>) -> bool {
        folds.sort_by_key(|f| f.start);
        folds.dedup_by_key(|f| f.start);
        if folds == self.folds {
            return false;
        }
        self.folds = folds;
        self.generation += 1;
        true
    }

    /// The starts of the folds hiding source offset `at`. O(folds starting before it).
    pub fn hiding(&self, at: usize) -> Vec<usize> {
        let hi = self.folds.partition_point(|f| f.start < at);
        self.folds[..hi]
            .iter()
            .filter(|f| f.hides(at))
            .map(|f| f.start)
            .collect()
    }

    /// Whether any fold hides part of `lo..hi`.
    pub fn meets(&self, lo: usize, hi: usize) -> bool {
        let below = self.folds.partition_point(|f| f.start < hi);
        self.folds[..below].iter().any(|f| {
            let h = f.hidden();
            h.start < hi && h.end > lo
        })
    }

    /// Bytes of `lo..hi` some fold hides (overlaps counted once).
    pub fn hidden_bytes(&self, lo: usize, hi: usize) -> usize {
        let below = self.folds.partition_point(|f| f.start < hi);
        let mut ranges: Vec<Range<usize>> = self.folds[..below]
            .iter()
            .map(|f| f.hidden())
            .map(|h| h.start.max(lo)..h.end.min(hi))
            .filter(|r| r.start < r.end)
            .collect();
        ranges.sort_by_key(|r| r.start);
        let (mut total, mut reach) = (0, lo);
        for r in ranges {
            let from = r.start.max(reach);
            if r.end > from {
                total += r.end - from;
                reach = r.end;
            }
        }
        total
    }

    /// The levels of the folded headings in `lo..hi` that are shown (not inside another fold).
    /// One sweep: O(folds starting before `hi`).
    pub fn shown_heads(&self, lo: usize, hi: usize) -> Vec<u8> {
        let a = self.folds.partition_point(|f| f.start < lo);
        let b = self.folds.partition_point(|f| f.start < hi);
        let mut reach = self.folds[..a].iter().map(|f| f.end).max().unwrap_or(0);
        let mut out = Vec::new();
        for f in &self.folds[a..b] {
            if f.kind == FoldKind::Section && f.start >= reach {
                out.push(f.level);
            }
            reach = reach.max(f.end);
        }
        out
    }

    /// The folds at their positions after `steps` (the patches of a composed edit such as
    /// Replace All, each `(start, end, delta)` in the text as the earlier ones left it): each
    /// patch moves them on its own, so one between two patches only moves. One whose start a
    /// patch rewrote goes.
    pub fn through(&self, steps: &[(usize, usize, isize)]) -> Vec<(usize, FoldKind)> {
        self.folds
            .iter()
            .filter_map(|f| Some((map_through(steps, f.start)?, f.kind)))
            .collect()
    }

    /// Follows edit `e`, after which the text is `doc`'s. Starts and ends move with the text; a
    /// fold whose start was rewritten goes; those the re-parsed blocks reach are read again from
    /// the document, so a heading inserted or removed in a section moves its end. `true` when
    /// what a fold hides changed other than by moving with the text.
    pub(crate) fn follow(&mut self, doc: &dyn FormatDoc, e: &EditSummary) -> bool {
        if self.folds.is_empty() {
            return false;
        }
        let mut changed = false;
        let mut out = Vec::with_capacity(self.folds.len());
        for f in &self.folds {
            let Some(moved) = moved_with(f, e) else {
                changed = true;
                continue;
            };
            if !reaches(&moved, &e.reparsed) {
                out.push(moved);
                continue;
            }
            match refresh(doc, &moved, e) {
                Some(fresh) => {
                    changed |= fresh != moved;
                    out.push(fresh);
                }
                None => changed = true,
            }
        }
        // a fold's start can move onto another's when the text between them goes
        out.dedup_by_key(|f| f.start);
        self.folds = out;
        if changed {
            self.generation += 1;
        }
        changed
    }

    /// The folds read again from `doc` after their starts moved through `keep` (a model rebuilt
    /// from scratch, a document that continues this one): the ones still found stay.
    pub(crate) fn rebuilt(&mut self, doc: &dyn FormatDoc, keep: impl Fn(usize) -> Option<usize>) {
        let wanted: Vec<(usize, FoldKind)> = self
            .folds
            .iter()
            .filter_map(|f| Some((keep(f.start)?, f.kind)))
            .collect();
        let folds = find_folds(doc, &wanted);
        if folds != self.folds {
            self.folds = folds;
            self.generation += 1;
        }
    }
}

/// Position `p` after `steps` (see [`ViewFolds::through`]); `None` when a step rewrote it.
fn map_through(steps: &[(usize, usize, isize)], mut p: usize) -> Option<usize> {
    for &(s, e, delta) in steps {
        if p >= e {
            p = (p as isize + delta) as usize;
        } else if p >= s {
            return None;
        }
    }
    Some(p)
}

/// `f` after edit `e` moved the text: `None` when its start was rewritten.
fn moved_with(f: &ViewFold, e: &EditSummary) -> Option<ViewFold> {
    let (c, delta) = (&e.changed, e.delta);
    let shift = |p: usize| (p as isize + delta).max(0) as usize;
    let start = if f.start < c.start {
        f.start
    } else if f.start >= c.end {
        shift(f.start)
    } else {
        return None;
    };
    let end = if f.end <= c.start {
        f.end
    } else if f.end >= c.end {
        shift(f.end)
    } else {
        // read again below: the edit reaches it
        shift(c.end).max(start)
    };
    let keep_end = f.start + f.keep;
    let keep = if keep_end <= c.start {
        f.keep
    } else {
        shift(keep_end.max(c.end)).saturating_sub(start)
    };
    Some(ViewFold { start, keep, end, ..*f })
}

/// Whether `f` (after the edit) reaches the re-parsed bytes: its extent may have changed.
fn reaches(f: &ViewFold, reparsed: &Range<usize>) -> bool {
    f.start <= reparsed.end && f.end >= reparsed.start
}

/// `f` read again from `doc` after edit `e`; `None` when nothing folds there any more. An edit
/// inside the heading's own block that keeps its level keeps the section's end, read from the
/// text so far: no other heading changed.
fn refresh(doc: &dyn FormatDoc, f: &ViewFold, e: &EditSummary) -> Option<ViewFold> {
    match f.kind {
        FoldKind::Code => code_fold(doc, f.start),
        FoldKind::Section => {
            let within_head = e.new_top.len() == 1 && e.replaced_top.len() == 1 && e.reparsed.start >= f.start;
            let t = doc.top_at(f.start)?;
            if within_head && doc.top_heading_level(t) == Some(f.level) && e.reparsed.end <= f.start + f.keep {
                let leaf = doc.leaf_outline(f.start)?;
                return (leaf.span.start == f.start).then(|| ViewFold {
                    keep: leaf.span.end - f.start,
                    ..*f
                });
            }
            section_fold(doc, f.start)
        }
    }
}

/// Top-level block `t` is a heading of the document's own: its level.
fn own_heading(doc: &dyn FormatDoc, t: usize) -> Option<u8> {
    let level = doc.top_heading_level(t)?;
    let span = doc.top_span(t)?;
    doc.named_containers_at(span.start).is_empty().then_some(level)
}

/// Where the section of the heading in top-level block `t` (level `level`) ends: the start of the
/// next own heading of that level or a higher one, else the end of the text. O(blocks in it).
fn section_end(doc: &dyn FormatDoc, t: usize, level: u8) -> usize {
    for k in t + 1..doc.top_count() {
        if own_heading(doc, k).is_some_and(|l| l <= level) {
            return doc.top_span(k).map_or(doc.text().len(), |s| s.start);
        }
    }
    doc.text().len()
}

/// The fold of the section under the heading starting at `start`, if one starts there.
pub fn section_fold(doc: &dyn FormatDoc, start: usize) -> Option<ViewFold> {
    let t = doc.top_at(start)?;
    let level = own_heading(doc, t)?;
    let leaf = doc.leaf_outline(start)?;
    if leaf.span.start != start {
        return None;
    }
    let end = section_end(doc, t, level);
    Some(ViewFold {
        kind: FoldKind::Section,
        start,
        keep: leaf.span.end - start,
        end,
        level,
        to_end: end == doc.text().len(),
    })
}

/// The fold of the code block starting at `start`: shown down to its first line. `None` when
/// there is none, or it has a line or less.
pub fn code_fold(doc: &dyn FormatDoc, start: usize) -> Option<ViewFold> {
    let leaf = doc.leaf_outline(start)?;
    if leaf.span.start != start || !folds_as_code(&leaf) {
        return None;
    }
    Some(ViewFold {
        kind: FoldKind::Code,
        start,
        keep: leaf.first_line?.end - start,
        end: leaf.span.end,
        level: 0,
        to_end: false,
    })
}

/// Whether a leaf folds as code: a code block of more than one line that shows as code, not as
/// math or a diagram (the rendered view's rule, [`super::item_kind`]), so both views agree.
pub fn folds_as_code(leaf: &LeafOutline) -> bool {
    leaf.line_count >= 2 && matches!(super::item_kind(&leaf.kind), super::ItemKind::Code { .. })
}

/// What a fold starting on the source line `line` would fold (the Source mode's gutter): a
/// heading of the document's own, or a code block of more than one line, starting there. Also
/// where the leaf read for it ends: no other fold starts on a line before that, so a caller going
/// down the lines skips them without reading the leaf again.
pub fn fold_on_line(doc: &dyn FormatDoc, line: Range<usize>) -> (Option<(usize, FoldKind)>, usize) {
    let Some(leaf) = doc.leaf_outline(line.end) else {
        return (None, line.end);
    };
    let (start, end) = (leaf.span.start, leaf.span.end.max(line.end));
    if !(line.start..=line.end).contains(&start) {
        return (None, end);
    }
    let fold = match leaf.kind {
        LeafKind::Heading { .. } if leaf.at_root => doc
            .top_at(start)
            .and_then(|t| own_heading(doc, t))
            .map(|_| (start, FoldKind::Section)),
        _ if folds_as_code(&leaf) => Some((start, FoldKind::Code)),
        _ => None,
    };
    (fold, end)
}

/// The fold of `kind` starting at `start`, if one can.
pub fn fold_of(doc: &dyn FormatDoc, kind: FoldKind, start: usize) -> Option<ViewFold> {
    match kind {
        FoldKind::Section => section_fold(doc, start),
        FoldKind::Code => code_fold(doc, start),
    }
}

/// Every section of the document, folded: one pass over the top-level blocks.
pub fn all_sections(doc: &dyn FormatDoc) -> Vec<ViewFold> {
    let mut out: Vec<ViewFold> = Vec::new();
    // indices into `out` of the sections still open, levels rising
    let mut open: Vec<usize> = Vec::new();
    for t in 0..doc.top_count() {
        let Some(level) = own_heading(doc, t) else { continue };
        let Some(span) = doc.top_span(t) else { continue };
        while let Some(&k) = open.last().filter(|&&k| out[k].level >= level) {
            out[k].end = span.start;
            out[k].to_end = false;
            open.pop();
        }
        let Some(leaf) = doc
            .leaf(span.start)
            .filter(|l| l.span.start < span.end.max(span.start + 1))
        else {
            continue;
        };
        open.push(out.len());
        out.push(ViewFold {
            kind: FoldKind::Section,
            start: leaf.span.start,
            keep: leaf.span.end - leaf.span.start,
            end: doc.text().len(),
            level,
            to_end: true,
        });
    }
    out
}

/// The folds of `wanted` that `doc` has: the sections from one pass, the code blocks one by one.
fn find_folds(doc: &dyn FormatDoc, wanted: &[(usize, FoldKind)]) -> Vec<ViewFold> {
    let sections: Vec<ViewFold> = if wanted.iter().any(|w| w.1 == FoldKind::Section) {
        all_sections(doc)
    } else {
        Vec::new()
    };
    let mut out: Vec<ViewFold> = wanted
        .iter()
        .filter_map(|&(start, kind)| match kind {
            FoldKind::Section => sections
                .binary_search_by_key(&start, |f| f.start)
                .ok()
                .map(|k| sections[k]),
            FoldKind::Code => code_fold(doc, start),
        })
        .collect();
    out.sort_by_key(|f| f.start);
    out.dedup_by_key(|f| f.start);
    out
}

/// The folds of `wanted` that `doc` has (a remembered fold state put back).
pub fn restore(doc: &dyn FormatDoc, wanted: &[(usize, FoldKind)]) -> Vec<ViewFold> {
    find_folds(doc, wanted)
}
