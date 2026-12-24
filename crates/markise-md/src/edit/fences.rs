//! Code Block and Math Block (Paragraph menu, issue #308): the caret's paragraph, or the
//! selected lines (whole lines), go into one fenced code block or `$$` math block inside the
//! containers they are in; on an empty paragraph (the virtual one, a blank line, an empty list
//! item) an empty block is written with the caret on its empty line. The same command in a
//! block of its kind turns the block back into paragraphs (its fence lines go, the content
//! keeps its bytes). One patch set, so one undo step; bytes outside the edited lines stay.
//!
//! - A code fence is three backticks unless a content line starts with backticks, then tildes,
//!   longer than any fence-like content line (R3.5.3, [`crate::write::new_fence`]).
//! - Math needs the dialect's math blocks; content with a `$$` line would end the block early
//!   and is refused.
//! - Not applicable: in a heading, table, HTML block, front matter or other leaf that is not a
//!   paragraph; with a selection end in such a block or in a block of the other kind; on a
//!   literal (hinted) line; on a callout's tag line alone.
//! - Enablement ([`PlanRequest::probe`]) looks only at the selection's ends and the block tree:
//!   reasons that need the content (a `$$` line) are found when the command runs.

use std::ops::Range;

use markise_doc::{Affinity, LeafKind, PatchSet, Plan, PlanError, PlanRequest, PlanStep, Selection, Span};

use super::Edits;
use crate::block::BlockKind;
use crate::text::line_end;
use crate::{Document, line_start};

/// Which block the command makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FenceKind {
    Code,
    Math,
}

impl FenceKind {
    fn label(self) -> &'static str {
        match self {
            FenceKind::Code => "Code Block",
            FenceKind::Math => "Math Block",
        }
    }
}

/// Where a new paragraph's text goes: `range` is replaced by `head`, the text and `tail`;
/// `prefix` is the container prefix of the paragraph's lines.
#[derive(Clone, Debug)]
pub(crate) struct Slot {
    pub range: Range<usize>,
    pub head: String,
    pub prefix: String,
    pub tail: String,
}

impl Slot {
    /// The patch writing `body` into the slot.
    pub(crate) fn patch(&self, body: &str) -> PatchSet {
        let ins = format!("{}{body}{}", self.head, self.tail);
        PatchSet::single_verbatim(self.range.clone(), ins)
    }
}

/// A fenced code or math block found at a position (absolute offsets).
struct FencedBlock {
    kind: FenceKind,
    /// Block path in the tree (siblings are found from it).
    path: Vec<usize>,
    opener: Span,
    closer: Option<Span>,
    /// First and last content lines (`None`: no content line).
    content: Option<(Span, Span)>,
}

/// How a selected line starts relative to the fence's container prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LineStart {
    /// The prefix is there; the content starts at this offset.
    Prefixed(usize),
    /// Only whitespace after a partial prefix: kept as it is.
    Blank(usize),
    /// A lazy continuation line without the prefix: its leading `[> \t]` run (ending at this
    /// offset) is replaced by the prefix.
    Lazy(usize),
}

/// One selected line: its start, content end and how it starts.
#[derive(Clone, Copy, Debug)]
struct SelLine {
    ls: usize,
    le: usize,
    start: LineStart,
}

impl SelLine {
    fn content<'a>(&self, text: &'a str) -> &'a str {
        let from = match self.start {
            LineStart::Prefixed(c) | LineStart::Blank(c) | LineStart::Lazy(c) => c,
        };
        &text[from.min(self.le)..self.le]
    }
}

impl Document {
    /// Code Block / Math Block at the request's selection.
    pub(crate) fn plan_fence(&self, kind: FenceKind, req: &PlanRequest) -> Result<Plan, PlanError> {
        if kind == FenceKind::Math && !self.options().math_blocks {
            return Err(PlanError::NotApplicable("math blocks are off in this dialect"));
        }
        let sel = req.selection.primary();
        if sel.is_caret() && sel.focus.virt > 0 {
            let slot = self.virtual_slot(sel.focus.offset, sel.focus.virt);
            return Ok(self.empty_fence_plan(kind, &slot));
        }
        let r = sel.range();
        if let Some(block) = self.fenced_block_around(kind, &r)? {
            return self.plan_unfence(&block, req.probe);
        }
        if !sel.is_caret() {
            return self.plan_wrap_lines(kind, r, req);
        }
        let leaf = self.leaf(r.start);
        match leaf.as_deref() {
            None => {
                let slot = self
                    .empty_slot(r.start)
                    .ok_or(PlanError::NotApplicable("no paragraph"))?;
                Ok(self.empty_fence_plan(kind, &slot))
            }
            Some(l) if l.kind == LeafKind::Paragraph && !l.lines.is_empty() => {
                if l.hinted {
                    return Err(PlanError::NotApplicable("literal line"));
                }
                let content = l.content();
                self.plan_wrap_lines(kind, content.start..content.end, req)
            }
            Some(_) => Err(PlanError::NotApplicable("not a paragraph")),
        }
    }

    /// The command's check state: the caret is in a block of its kind.
    pub(crate) fn fence_checked(&self, kind: FenceKind, at: usize) -> bool {
        self.fenced_block(at).is_some_and(|b| b.kind == kind)
    }

    /// The fenced block of `kind` holding the whole selection `r` (the command then unfences
    /// it); an error when an end is in a block no paragraph can be made of or wrapped from.
    fn fenced_block_around(&self, kind: FenceKind, r: &Range<usize>) -> Result<Option<FencedBlock>, PlanError> {
        let end = last_selected(self.text(), r);
        if ![r.start, end]
            .iter()
            .any(|&at| self.leaf_kind_cheap(at).is_some_and(|k| opaque(&k)))
        {
            return Ok(None);
        }
        let (Some(a), Some(b)) = (self.fenced_block(r.start), self.fenced_block(end)) else {
            return Err(PlanError::NotApplicable("not in a paragraph"));
        };
        if a.opener != b.opener || a.kind != kind {
            return Err(PlanError::NotApplicable("in another kind of block"));
        }
        Ok(Some(a))
    }

    /// The kind of the leaf at `at` from the block tree: its lines are not copied (issue #302:
    /// enablement asks at both selection ends, which may be two huge leaves).
    fn leaf_kind_cheap(&self, at: usize) -> Option<LeafKind> {
        let (_, b, o) = self.leaf_head_at(at)?;
        Some(crate::format::leaf_kind_at(self.text(), b, o))
    }

    /// The fenced code block (not indented code) or math block at `at`, read from the tree
    /// without copying its lines.
    fn fenced_block(&self, at: usize) -> Option<FencedBlock> {
        let path = self.block_path_at(at);
        let depth = (1..=path.len()).find(|&d| {
            self.block_at_path_rel(&path[..d])
                .is_some_and(|(b, _)| !b.is_container())
        })?;
        let (b, o) = self.block_at_path_rel(&path[..depth])?;
        let abs = |s: &Span| Span::new(s.start + o, s.end + o);
        let (kind, opener, closer) = match &b.kind {
            BlockKind::FencedCode { opener, closer, .. } => (FenceKind::Code, abs(opener), closer.as_ref().map(abs)),
            BlockKind::MathBlock { opener, closer, .. } => (FenceKind::Math, abs(opener), Some(abs(closer))),
            _ => return None,
        };
        let content = b.lines.first().zip(b.lines.last()).map(|(f, l)| (abs(f), abs(l)));
        Some(FencedBlock {
            kind,
            path: path[..depth].to_vec(),
            opener,
            closer,
            content,
        })
    }

    // ------------------------------------------------------------------ unfence

    /// The block's fence lines go; its content lines become paragraph text. A blank line keeps
    /// the text apart from a block right before or after it (it would join a paragraph or a
    /// list item, or turn into a setext underline).
    fn plan_unfence(&self, f: &FencedBlock, probe: bool) -> Result<Plan, PlanError> {
        if probe {
            return Ok(Plan::default()); // enablement: nothing to build (issue #302)
        }
        if self.content_opens_block(f) || self.content_opens_front_matter(f) {
            return Err(PlanError::NotApplicable(UNFENCE_OPENS_BLOCK));
        }
        let text = self.text();
        let eol = self.line_ending().as_str();
        let prefix = self.container_prefix(f.opener.start, usize::MAX);
        let blank = prefix.trim_end();
        let ols = line_start(text, f.opener.start);
        let closer_end = f.closer.map(|c| line_end(text, c.start).0);
        let mut ed = Edits::new();
        let Some((first, last)) = f.content else {
            let end = closer_end.unwrap_or_else(|| line_end(text, f.opener.start).0);
            ed.delete(f.opener.start..end);
            return self.unfence_plan(ed, f);
        };
        if self.sibling_touches(&f.path, false, ols) {
            ed.insert(ols, format!("{blank}{eol}"));
        }
        ed.delete(f.opener.start..first.start);
        match closer_end {
            Some(end) => {
                let gap = if self.next_block_joins(&f.path, line_end(text, end).1) {
                    format!("{eol}{blank}")
                } else {
                    String::new()
                };
                ed.push(last.end..end, gap);
            }
            // an unclosed fence ends with its content: a blank line goes before the next line
            None => {
                let after = line_end(text, last.end).1;
                if after < text.len() && self.next_block_joins(&f.path, after) {
                    ed.insert(after, format!("{blank}{eol}"));
                }
            }
        }
        self.unfence_plan(ed, f)
    }

    /// A content line would start a block of its own once it is paragraph text (a fence, a
    /// math block, an HTML block, a directive marker): it could swallow the rest of the
    /// document, so the block is not unfenced. Read only when the command runs.
    fn content_opens_block(&self, f: &FencedBlock) -> bool {
        let Some((b, o)) = self.block_at_path_rel(&f.path) else {
            return false;
        };
        let text = self.text();
        b.lines
            .iter()
            .any(|l| opens_block(&text[l.start + o..l.end + o], self.options()))
    }

    /// The block starts the document and its first content line would open front matter there
    /// once the fence line is gone (a later `---` would close it).
    fn content_opens_front_matter(&self, f: &FencedBlock) -> bool {
        let opts = self.options();
        let Some((first, _)) = f.content else {
            return false;
        };
        let line = &self.text()[first.start..first.end];
        opts.front_matter
            && line_start(self.text(), f.opener.start) == 0
            && f.path.len() == 1
            && crate::scan::fm_open(line, opts.remap_unicode_punctuation)
    }

    /// After unfencing, the first block after the line `after` that would join the content's
    /// last paragraph: the block following the fence, or following one of its containers
    /// (`> x` then an unquoted line would read it as a lazy continuation), when it starts on
    /// that line. A new list item has its own marker and joins nothing.
    fn next_block_joins(&self, path: &[usize], after: usize) -> bool {
        for depth in (1..=path.len()).rev() {
            let Some(next) = self.next_sibling(&path[..depth]) else {
                continue;
            };
            let (b, o) = next;
            let starts_there = line_start(self.text(), b.span.start + o) == after;
            return starts_there && !matches!(b.kind, BlockKind::ListItem { .. });
        }
        false
    }

    fn next_sibling(&self, path: &[usize]) -> Option<(&crate::Block, usize)> {
        let (&idx, parent) = path.split_last()?;
        let mut p = parent.to_vec();
        p.push(idx.checked_add(1)?);
        self.block_at_path_rel(&p)
    }

    fn unfence_plan(&self, ed: Edits, f: &FencedBlock) -> Result<Plan, PlanError> {
        let ps = ed.build().ok_or(PlanError::NotApplicable("overlap"))?;
        Ok(Plan::single(PlanStep::patches(ps), None).labeled(f.kind.label()))
    }

    /// The sibling block before (`forward == false`) or after the block at `path` sits on the
    /// line next to it: it ends on the line before `line` / starts on line `line`. Before a
    /// fence that is not its container's first block only a sibling can join its text.
    fn sibling_touches(&self, path: &[usize], forward: bool, line: usize) -> bool {
        let Some((&idx, parent)) = path.split_last() else {
            return false;
        };
        let Some(i) = (if forward {
            idx.checked_add(1)
        } else {
            idx.checked_sub(1)
        }) else {
            return false;
        };
        let mut p = parent.to_vec();
        p.push(i);
        let Some((b, o)) = self.block_at_path_rel(&p) else {
            return false;
        };
        let text = self.text();
        if forward {
            line_start(text, b.span.start + o) == line
        } else {
            line_end(text, b.span.end + o).1 == line
        }
    }

    // ------------------------------------------------------------------ wrap lines

    /// The lines of `r` (whole lines; a range ending at a line start leaves that line out) in
    /// one block inside the innermost container holding both ends.
    fn plan_wrap_lines(&self, kind: FenceKind, r: Range<usize>, req: &PlanRequest) -> Result<Plan, PlanError> {
        let text = self.text();
        let end = last_selected(text, &r);
        let last_ls = line_start(text, end);
        let (depth, container) = self.common_container(r.start, end);
        let mut ls0 = line_start(text, r.start);
        if container
            .as_ref()
            .is_some_and(|c| c.callout && line_start(text, c.start) == ls0)
        {
            // a callout's tag line stays its tag: the block starts on the next line
            if ls0 == last_ls {
                return Err(PlanError::NotApplicable("callout title"));
            }
            ls0 = line_end(text, ls0).1;
        }
        if req.probe {
            return Ok(Plan::default()); // enablement: the lines are not read (issue #302)
        }
        let prefix = self.container_prefix(r.start, depth);
        let lines = self.selected_lines(ls0, last_ls, &prefix, container.as_ref());
        let fence = fence_for(kind, &lines, text)?;
        let ps = self.wrap_edits(&lines, &prefix, &fence)?;
        let sel = map_selection(&req.selection, &ps, lines[0].ls, lines[lines.len() - 1].le);
        let step = PlanStep {
            hints_after: self.hints_without(&ps, ls0, lines[lines.len() - 1].le),
            patches: ps,
        };
        Ok(Plan::single(step, Some(sel)).labeled(kind.label()))
    }

    /// The innermost container (quote, list item, footnote) holding `a` and `b` that a block
    /// can go into: its depth in the block path (0: the document) and facts about it.
    fn common_container(&self, a: usize, b: usize) -> (usize, Option<Container>) {
        let (pa, pb) = (self.block_path_at(a), self.block_path_at(b));
        let mut depth = pa.iter().zip(&pb).take_while(|(x, y)| x == y).count();
        while depth > 0 {
            let Some((blk, o)) = self.block_at_path_rel(&pa[..depth]) else {
                break;
            };
            let holds_blocks = matches!(
                blk.kind,
                BlockKind::BlockQuote { .. } | BlockKind::ListItem { .. } | BlockKind::FootnoteDef { .. }
            );
            if holds_blocks {
                let first = blk.children.first().map(|c| c.span.start + o);
                let callout = matches!(&blk.kind, BlockKind::BlockQuote { callout: Some(_) });
                let start = blk.span.start + o;
                return (depth, Some(Container { start, first, callout }));
            }
            depth -= 1;
        }
        (0, None)
    }

    /// The lines from `ls0` to `last_ls` and how each starts against `prefix`.
    fn selected_lines(&self, ls0: usize, last_ls: usize, prefix: &str, c: Option<&Container>) -> Vec<SelLine> {
        let text = self.text();
        let mut out = Vec::new();
        let mut ls = ls0;
        loop {
            let (le, next) = line_end(text, ls);
            let own_line = c.is_some_and(|c| line_start(text, c.start) == ls);
            let start = match c.and_then(|c| c.first) {
                // the container's first line holds its marker: the content is its first block
                Some(first) if own_line && first <= le => LineStart::Prefixed(first),
                _ => line_start_against(text, ls, le, prefix),
            };
            out.push(SelLine { ls, le, start });
            if ls >= last_ls || next >= text.len() || next == ls {
                break;
            }
            ls = next;
        }
        out
    }

    /// The opener before the first line, the closer after the last, the prefix put back on
    /// lazy lines.
    fn wrap_edits(&self, lines: &[SelLine], prefix: &str, fence: &str) -> Result<PatchSet, PlanError> {
        let eol = self.line_ending().as_str();
        let blank = prefix.trim_end();
        let mut ed = Edits::new();
        for (k, l) in lines.iter().enumerate() {
            match (k, l.start) {
                (0, LineStart::Prefixed(c)) => ed.insert(c, format!("{fence}{eol}{prefix}")),
                (0, LineStart::Lazy(c)) => ed.push(l.ls..c, format!("{prefix}{fence}{eol}{prefix}")),
                (0, LineStart::Blank(_)) => ed.push(l.ls..l.le, format!("{prefix}{fence}{eol}{blank}")),
                (_, LineStart::Lazy(c)) => ed.push(l.ls..c, prefix.to_string()),
                _ => {}
            }
        }
        let last = lines.last().ok_or(PlanError::NotApplicable("no lines"))?;
        ed.insert(last.le, format!("{eol}{prefix}{fence}"));
        ed.build().ok_or(PlanError::NotApplicable("overlap"))
    }

    /// The hints after `ps` without those of the wrapped lines (a literal hint on the
    /// opener's line would read the fence as text); `None` when no hint is there.
    fn hints_without(&self, ps: &PatchSet, from: usize, to: usize) -> Option<markise_doc::HintSet> {
        let hints = self.hints();
        if !hints.iter().any(|h| (from..=to).contains(&h.line)) {
            return None;
        }
        let kept = markise_doc::HintSet::from_hints(hints.iter().filter(|h| !(from..=to).contains(&h.line)).copied());
        Some(kept.transform(ps, |_| true))
    }

    // ------------------------------------------------------------------ empty blocks

    /// An empty block in `slot`, the caret on its empty line.
    fn empty_fence_plan(&self, kind: FenceKind, slot: &Slot) -> Plan {
        let eol = self.line_ending().as_str();
        let fence = match kind {
            FenceKind::Code => "```",
            FenceKind::Math => "$$",
        };
        // the empty line keeps the whole prefix: text typed there stays in the block and in
        // its containers (a list item's indentation, Codex review of #309)
        let prefix = &slot.prefix;
        let body = format!("{fence}{eol}{prefix}{eol}{prefix}{fence}");
        let caret = slot.range.start + slot.head.len() + fence.len() + eol.len() + prefix.len();
        Plan::single(PlanStep::patches(slot.patch(&body)), Some(Selection::caret(caret))).labeled(kind.label())
    }

    /// The empty paragraph at `at` outside any leaf: an empty list item's marker line, or a
    /// blank line (an empty document); `None` on any other line.
    fn empty_slot(&self, at: usize) -> Option<Slot> {
        let text = self.text();
        let ls = line_start(text, at);
        let (le, next) = line_end(text, ls);
        if let Some(it) = self.item_at(at).filter(|it| it.empty && it.ls == ls) {
            let space = if text[..it.content].ends_with([' ', '\t']) {
                ""
            } else {
                " "
            };
            return Some(Slot {
                range: it.content..le,
                head: space.to_string(),
                prefix: format!("{}{space}", super::blocks::cont_prefix(text, ls, it.content)),
                tail: String::new(),
            });
        }
        if !is_blank(&text[ls..le]) {
            return None;
        }
        let prefix = self.container_prefix(at, usize::MAX);
        let blank = prefix.trim_end().to_string();
        let eol = self.line_ending().as_str();
        let before_text = ls > 0 && !is_blank(&text[line_start(text, ls - 1)..ls]);
        let after_text = next > le && next < text.len() && !is_blank(&text[next..line_end(text, next).0]);
        Some(Slot {
            range: ls..le,
            head: if before_text {
                format!("{blank}{eol}{prefix}")
            } else {
                prefix.clone()
            },
            tail: if after_text {
                format!("{eol}{blank}")
            } else {
                String::new()
            },
            prefix,
        })
    }
}

/// The container a wrapped block goes into (absolute offsets).
struct Container {
    start: usize,
    /// Start of its first child block.
    first: Option<usize>,
    /// A quote read as a callout (its first line is the tag).
    callout: bool,
}

/// The selection's last selected position: a range ending at a line start leaves that line out.
fn last_selected(text: &str, r: &Range<usize>) -> usize {
    if r.end > r.start && line_start(text, r.end) == r.end {
        // the previous line's content end, before its whole terminator (CRLF counts once)
        crate::text::prev_line_content_end(text, r.end).max(r.start)
    } else {
        r.end
    }
}

/// Why a block is not unfenced ([`Document::content_opens_block`]).
pub(crate) const UNFENCE_OPENS_BLOCK: &str = "a line of the block would start another block as text";

/// `line` starts a fence, a math block, an HTML block or a directive (after ≤ 3 spaces).
fn opens_block(line: &str, opts: &crate::ParseOptions) -> bool {
    let b = line.as_bytes();
    let p = b.iter().take_while(|&&c| c == b' ').count();
    if p > 3 {
        return false;
    }
    crate::scan::fence_open(b, p, b.len()).is_some()
        || (opts.math_blocks && crate::scan::math_opener(&line[p..], opts.latex_delimiters).is_some())
        || (opts.block_html && crate::scan::html_block_start(b, p, b.len()).is_some())
        || super::rules::is_directive_line(line, opts)
}

/// Blocks a paragraph is not made of and a selection end may not lie in.
fn opaque(kind: &LeafKind) -> bool {
    matches!(
        kind,
        LeafKind::CodeBlock { .. } | LeafKind::Math | LeafKind::RawBlock | LeafKind::Metadata | LeafKind::Table { .. }
    )
}

fn is_blank(s: &str) -> bool {
    s.bytes().all(|b| matches!(b, b'>' | b' ' | b'\t' | b'\n' | b'\r'))
}

/// How line `ls..le` starts against container prefix `prefix` (`> ` markers and spaces, as
/// [`Document::container_prefix`] writes it), by columns.
fn line_start_against(text: &str, ls: usize, le: usize, prefix: &str) -> LineStart {
    let b = &text.as_bytes()[ls..le];
    let (mut i, mut col, mut want) = (0usize, 0usize, 0usize);
    let pb = prefix.as_bytes();
    let mut j = 0;
    while j < pb.len() {
        if pb[j] == b'>' {
            while i < b.len() && matches!(b[i], b' ' | b'\t') {
                col = next_col(col, b[i]);
                i += 1;
            }
            if b.get(i) != Some(&b'>') {
                return short_line(text, ls, i, le);
            }
            i += 1;
            col += 1;
            want = col;
            j += 1;
            if pb.get(j) == Some(&b' ') {
                j += 1;
                want += 1;
                if matches!(b.get(i), Some(b' ' | b'\t')) {
                    col = next_col(col, b[i]);
                    i += 1;
                }
            }
            continue;
        }
        want += 1;
        j += 1;
        while col < want {
            match b.get(i) {
                Some(&c @ (b' ' | b'\t')) => {
                    col = next_col(col, c);
                    i += 1;
                }
                _ => return short_line(text, ls, i, le),
            }
        }
    }
    LineStart::Prefixed(ls + i)
}

/// A line that ends before the prefix does: blank, or lazy (its leading run is replaced).
fn short_line(text: &str, ls: usize, i: usize, le: usize) -> LineStart {
    if is_blank(&text[ls + i..le]) {
        return LineStart::Blank(le);
    }
    let lead = text[ls..le]
        .bytes()
        .take_while(|c| matches!(c, b'>' | b' ' | b'\t'))
        .count();
    LineStart::Lazy(ls + lead)
}

fn next_col(col: usize, c: u8) -> usize {
    if c == b'\t' { col + 4 - col % 4 } else { col + 1 }
}

/// The fence of the new block for `lines`: a code fence longer than any fence-like line, `$$`
/// for math unless a line would close it.
fn fence_for(kind: FenceKind, lines: &[SelLine], text: &str) -> Result<String, PlanError> {
    match kind {
        FenceKind::Code => {
            let content: Vec<&str> = lines.iter().map(|l| l.content(text)).collect();
            let (ch, len) = crate::write::new_fence(&content.join("\n"));
            Ok(std::iter::repeat_n(ch, len).collect())
        }
        FenceKind::Math => {
            let closes = lines
                .iter()
                .any(|l| crate::scan::math_closer(l.content(text), crate::MathDelim::Dollars));
            if closes {
                return Err(PlanError::NotApplicable("a `$$` line would end the math block"));
            }
            Ok("$$".to_string())
        }
    }
}

/// The selection after wrapping lines `from..to`: positions at the first line's start move
/// past the opener, positions at the last line's end stay before the closer.
fn map_selection(sel: &Selection, ps: &PatchSet, from: usize, to: usize) -> Selection {
    let map = |p: usize| {
        let aff = if p >= to && p > from {
            Affinity::Upstream
        } else {
            Affinity::Downstream
        };
        ps.map_offset(p, aff)
    };
    let s = sel.primary();
    Selection::range(map(s.anchor.offset), map(s.focus.offset))
}
