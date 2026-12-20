//! Accessible text of a laid-out item (ADR 0005 §4.5, milestone T8).
//!
//! A screen reader sees custom-painted text only as text runs: one run per visual line (split at
//! links and every [`MAX_RUN_CHARS`] characters), each with its value, character lengths,
//! character positions and widths, word starts and bounds. [`ItemAccess::describe`] builds them
//! from the [`TextBlock`](crate::text::TextBlock) geometry of a [`BlockLayout`] — lines and
//! clusters, which the shaper answers (backend-neutral). Caret and selection map to (run, character) through the fragment source maps
//! ([`crate::caret::text_pos`]) and back ([`crate::caret::rendered_pos`]).
//!
//! A *character* is a cluster of the shaper (epaint: one `char`; parley: a grapheme cluster),
//! the smallest unit the caret steps over. A fragment's last line and every line ending in a hard
//! break end with a `\n` character (zero width), so assistive technologies see paragraph ends.
//! Generated text without source (list markers, labels) is not exposed as text.

use std::ops::Range;

use epaint::{Pos2, Rect, pos2};
use markise_text::Affinity;
use unicode_segmentation::UnicodeSegmentation;

use crate::block::{BlockLayout, LinkHit, Prim};
use crate::caret::{ItemPos, preedit_start, rendered_pos, text_pos};
use crate::links::TAG_LINK_PREFIX;
use crate::text::{Cluster, FragmentId, LineInfo, TextBlock};

/// Most characters in one run (AccessKit stores word starts as `u8`).
pub const MAX_RUN_CHARS: usize = 255;

/// What a run shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RunSource {
    /// A line (or part of one) of the [`Prim::Text`] at this index of the layout's prims.
    Text { prim: u32 },
    /// The caret anchor of an empty paragraph or heading ([`BlockLayout::empty_anchor`]).
    Empty,
    /// The editor-only empty paragraph after the item ([`BlockLayout::virtual_caret`]).
    Virtual,
}

/// One accessible text run (item-local geometry).
#[derive(Clone, Debug, PartialEq)]
pub struct AccessRun {
    pub source: RunSource,
    pub frag: FragmentId,
    /// Line of the fragment and part of the line: with `frag` and `source`, a stable id.
    pub line: u32,
    pub part: u32,
    /// Rendered bytes of the fragment the run's characters start at (the `\n` character of a
    /// line break or a fragment end starts at `bytes.end`).
    pub bytes: Range<usize>,
    pub value: String,
    pub char_lens: Vec<u8>,
    /// Character positions in the run's direction, from the run's leading edge, and widths.
    pub char_x: Vec<f32>,
    pub char_w: Vec<f32>,
    pub word_starts: Vec<u8>,
    pub rect: Rect,
    pub rtl: bool,
    /// Index into [`BlockLayout::links`] when the run is link text.
    pub link: Option<u32>,
    /// The next run continues the same visual line.
    pub next_on_line: bool,
    /// The value ends with a `\n` character.
    pub line_break: bool,
}

impl AccessRun {
    fn chars(&self) -> usize {
        self.char_lens.len()
    }

    /// Rendered byte where character `k` starts (`bytes.end` past the text).
    fn char_start(&self, k: usize) -> usize {
        let text_chars = self.chars() - usize::from(self.line_break);
        if k >= text_chars {
            return self.bytes.end;
        }
        self.bytes.start + self.char_lens[..k].iter().map(|&n| n as usize).sum::<usize>()
    }

    /// Character index of rendered byte `b` (inside a character: that character; at
    /// `bytes.end`: the `\n` character, or past the last one).
    fn char_index(&self, b: usize) -> usize {
        let text_chars = self.chars() - usize::from(self.line_break);
        let mut at = self.bytes.start;
        for (k, &n) in self.char_lens[..text_chars].iter().enumerate() {
            at += n as usize;
            if b < at {
                return k;
            }
        }
        text_chars
    }
}

/// The accessible text of one laid-out item, in reading order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemAccess {
    pub runs: Vec<AccessRun>,
}

/// An IME preedit shown in an item (ADR 0005 §4.4): its item-relative anchor and text.
#[derive(Clone, Copy, Debug)]
pub struct Preedit<'a> {
    pub anchor: u32,
    pub text: &'a str,
}

/// One character on a line before it is cut into runs (item-local, logical order).
#[derive(Clone, Copy, Debug)]
struct Char {
    start: usize,
    len: usize,
    left: f32,
    right: f32,
}

/// A line of one fragment, ready to be cut into runs.
struct Line<'a> {
    prim: usize,
    frag: FragmentId,
    index: u32,
    text: &'a str,
    range: Range<usize>,
    chars: Vec<Char>,
    rtl: bool,
    line_break: bool,
    /// Left edge of the line box (item-local), for a line without characters.
    left: f32,
    top: f32,
    bottom: f32,
}

impl ItemAccess {
    /// The accessible runs of layout `l`. `ends_block`: the item ends its block (not a segment
    /// of a larger paragraph followed by more of it), so its text ends with a paragraph end.
    /// `preedit`: the composition shown in the item, whose fragment is exposed even when it
    /// maps no other source (the preedit replaces all of its text).
    pub fn describe(l: &BlockLayout, ends_block: bool, preedit: Option<Preedit<'_>>) -> Self {
        let mut runs = Vec::new();
        let frags = text_frags(l, preedit);
        for (k, &(prim, frag, pos, text)) in frags.iter().enumerate() {
            // the rows of a justified paragraph are shaped one by one: one paragraph end
            let continued = frags
                .get(k + 1)
                .is_some_and(|n| (n.1.block, n.1.kind) == (frag.block, frag.kind) && n.1.offset > frag.offset);
            let ends = !continued && (ends_block || k + 1 < frags.len());
            for line in lines(prim, frag, pos, text, ends) {
                push_line(&mut runs, &line, l);
            }
        }
        if let Some((r, _)) = l.empty_anchor {
            runs.push(anchor_run(RunSource::Empty, r));
        }
        if let Some(r) = l.virtual_caret {
            runs.push(anchor_run(RunSource::Virtual, r));
        }
        ItemAccess { runs }
    }

    /// Number of characters over all runs.
    pub fn chars(&self) -> usize {
        self.runs.iter().map(AccessRun::chars).sum()
    }

    /// The run and character of item position `p` in layout `l` (the layout described).
    pub fn position(&self, l: &BlockLayout, p: ItemPos) -> Option<(usize, usize)> {
        if p.virt {
            return self.anchor_position(RunSource::Virtual);
        }
        let Some((prim, byte)) = text_pos(l, p) else {
            return self.anchor_position(RunSource::Empty);
        };
        let run = self.run_at(prim, byte, p.affinity)?;
        Some((run, self.runs[run].char_index(byte)))
    }

    /// The run and character of byte `cursor` of the preedit `p` shown in layout `l`.
    pub fn preedit_position(&self, l: &BlockLayout, p: Preedit<'_>, cursor: usize) -> Option<(usize, usize)> {
        let (prim, at) = l.prims.iter().enumerate().find_map(|(i, prim)| match prim {
            Prim::Text { text, .. } => preedit_start(text.as_ref(), p.anchor, p.text).map(|at| (i, at)),
            _ => None,
        })?;
        let byte = at + cursor.min(p.text.len());
        let run = self.run_at(prim, byte, Affinity::Upstream)?;
        Some((run, self.runs[run].char_index(byte)))
    }

    /// Shows a preedit no fragment shows (an empty paragraph or cell, the virtual paragraph,
    /// drawn as an overlay by the view): the runs of `t` placed at item-local `at` replace the
    /// caret anchor run (`virt`: the virtual paragraph's), or are added.
    pub fn show_overlay(&mut self, t: &dyn TextBlock, at: Pos2, virt: bool) {
        let source = if virt { RunSource::Virtual } else { RunSource::Empty };
        let mut runs = Vec::new();
        for line in lines(usize::MAX, FragmentId::default(), at, t, true) {
            push_line(&mut runs, &line, &BlockLayout::default());
        }
        for r in &mut runs {
            r.source = source;
        }
        let slot = self.runs.iter().position(|r| r.source == source);
        let i = slot.unwrap_or(self.runs.len());
        self.runs.splice(i..i + usize::from(slot.is_some()), runs);
    }

    /// The run and character of byte `cursor` of an overlay shown with [`Self::show_overlay`].
    pub fn overlay_position(&self, virt: bool, cursor: usize) -> Option<(usize, usize)> {
        let source = if virt { RunSource::Virtual } else { RunSource::Empty };
        let run = self.runs.iter().position(|r| r.source == source)?;
        Some((run, self.runs[run].char_index(cursor)))
    }

    fn anchor_position(&self, source: RunSource) -> Option<(usize, usize)> {
        self.runs.iter().position(|r| r.source == source).map(|i| (i, 0))
    }

    /// The run of fragment `prim` holding rendered byte `byte`: where a line wraps, `Upstream`
    /// keeps the end of the earlier line; a run boundary inside a line goes to the later run.
    fn run_at(&self, prim: usize, byte: usize, affinity: Affinity) -> Option<usize> {
        let source = RunSource::Text { prim: prim as u32 };
        let mut found = None;
        for (i, r) in self.runs.iter().enumerate() {
            if r.source != source || byte < r.bytes.start || byte > r.bytes.end {
                continue;
            }
            let Some(prev) = found else {
                found = Some(i);
                continue;
            };
            let p: &AccessRun = &self.runs[prev];
            let at_end = byte == p.bytes.end && !p.line_break;
            if at_end && (p.next_on_line || affinity == Affinity::Downstream) {
                found = Some(i);
            }
        }
        found
    }

    /// The item position of character `k` of run `run` in layout `l`.
    pub fn item_pos(&self, l: &BlockLayout, run: usize, k: usize) -> Option<ItemPos> {
        let r = self.runs.get(run)?;
        match r.source {
            RunSource::Virtual => Some(ItemPos {
                rel: 0,
                affinity: Affinity::Downstream,
                virt: true,
            }),
            RunSource::Empty => l.empty_anchor.map(|(_, rel)| ItemPos::new(rel, Affinity::Downstream)),
            RunSource::Text { prim } => {
                let k = k.min(r.chars());
                let wrapped_end = k == r.chars() && !r.line_break && !r.next_on_line;
                let affinity = if wrapped_end {
                    Affinity::Upstream
                } else {
                    Affinity::Downstream
                };
                rendered_pos(l, prim as usize, r.char_start(k), affinity)
            }
        }
    }
}

/// The text fragments of `l` that map to source or show `preedit`: (prim index, fragment,
/// anchor, text).
fn text_frags<'a>(
    l: &'a BlockLayout,
    preedit: Option<Preedit<'_>>,
) -> Vec<(usize, FragmentId, Pos2, &'a dyn TextBlock)> {
    let shows = |t: &dyn TextBlock| preedit.is_some_and(|p| preedit_start(t, p.anchor, p.text).is_some());
    let mut out = Vec::new();
    for (prim, p) in l.prims.iter().enumerate() {
        if let Prim::Text { pos, frag, text } = p
            && (maps_source(text.as_ref()) || shows(text.as_ref()))
        {
            out.push((prim, *frag, *pos, text.as_ref()));
        }
    }
    out
}

/// A fragment that maps to source (not generated text only).
fn maps_source(t: &dyn TextBlock) -> bool {
    t.source_map()
        .is_some_and(|m| m.pieces.iter().any(|p| p.kind != crate::text::PieceKind::Synthetic))
}

/// The run of a caret anchor without text: one `\n` character at the caret.
fn anchor_run(source: RunSource, r: Rect) -> AccessRun {
    AccessRun {
        source,
        frag: FragmentId::default(),
        line: 0,
        part: 0,
        bytes: 0..0,
        value: "\n".into(),
        char_lens: vec![1],
        char_x: vec![0.0],
        char_w: vec![0.0],
        word_starts: Vec::new(),
        rect: r,
        rtl: false,
        link: None,
        next_on_line: false,
        line_break: true,
    }
}

/// The lines of fragment `t` placed at `pos`, with their characters; `ends`: its last line
/// ends a paragraph.
fn lines<'a>(prim: usize, frag: FragmentId, pos: Pos2, t: &'a dyn TextBlock, ends: bool) -> Vec<Line<'a>> {
    let infos = t.lines();
    let mut clusters = t.clusters();
    clusters.sort_by_key(|c| (c.line, c.byte));
    let last = infos.len().saturating_sub(1);
    let mut out = Vec::with_capacity(infos.len());
    for (index, info) in infos.iter().enumerate() {
        let on_line = clusters_of(&clusters, index);
        let chars = line_chars(t.text(), info, on_line, pos);
        out.push(Line {
            prim,
            frag,
            index: index as u32,
            text: t.text(),
            range: info.range.clone(),
            rtl: is_rtl(&chars),
            chars,
            line_break: info.ends_with_newline || (index == last && ends),
            left: pos.x + info.origin.x,
            top: pos.y + info.origin.y,
            bottom: pos.y + info.origin.y + info.size.y,
        });
    }
    out
}

/// The clusters of line `index` (`clusters` sorted by line, then byte).
fn clusters_of(clusters: &[Cluster], index: usize) -> &[Cluster] {
    let a = clusters.partition_point(|c| c.line < index);
    let b = clusters.partition_point(|c| c.line <= index);
    &clusters[a..b]
}

/// The characters of one line in logical order, item-local.
fn line_chars(text: &str, info: &LineInfo, clusters: &[Cluster], pos: Pos2) -> Vec<Char> {
    let r = &info.range;
    let mut starts: Vec<&Cluster> = clusters.iter().filter(|c| r.contains(&c.byte)).collect();
    starts.dedup_by_key(|c| c.byte);
    let mut out: Vec<Char> = Vec::with_capacity(starts.len());
    for (k, c) in starts.iter().enumerate() {
        let start = if k == 0 { r.start } else { c.byte };
        let end = starts.get(k + 1).map_or(r.end, |n| n.byte);
        let left = pos.x + c.x;
        push_char(&mut out, text, start..end, left, left + c.advance);
    }
    if out.is_empty() && !r.is_empty() {
        let left = pos.x + info.origin.x;
        push_char(&mut out, text, r.clone(), left, left + info.size.x);
    }
    out
}

/// Pushes the character `bytes` of `text`, cut at code point boundaries into pieces of at most
/// 255 bytes (AccessKit's character lengths are `u8` and its consumer slices the value with
/// them; the extra pieces have no width).
fn push_char(out: &mut Vec<Char>, text: &str, bytes: Range<usize>, left: f32, right: f32) {
    let (start, end) = (bytes.start, bytes.end);
    let mut at = start;
    loop {
        let piece = piece_end(text, at, end);
        let first = at == start;
        out.push(Char {
            start: at,
            len: piece - at,
            left: if first { left } else { right },
            right,
        });
        if piece >= end {
            break;
        }
        at = piece;
    }
}

/// The end of the piece starting at `at`: at most 255 bytes on, on a code point boundary.
fn piece_end(text: &str, at: usize, end: usize) -> usize {
    let mut cut = end.min(at + 255);
    while cut > at && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    cut.max(end.min(at + 1))
}

/// A line reads right to left when its logical first character is right of its last.
fn is_rtl(chars: &[Char]) -> bool {
    match (chars.first(), chars.last()) {
        (Some(a), Some(b)) if chars.len() > 1 => a.left > b.left,
        _ => false,
    }
}

/// Whether a hit target is exposed as a link. A tag (`tag:#name`, ADR 0027) is read as its
/// plain text: its target only opens the Tags view and is no address to announce.
fn is_exposed_link(k: &LinkHit) -> bool {
    !k.target.starts_with(TAG_LINK_PREFIX)
}

/// Cuts `line` into runs (at links and every [`MAX_RUN_CHARS`] characters) and appends them.
fn push_line(runs: &mut Vec<AccessRun>, line: &Line<'_>, l: &BlockLayout) {
    let links: Vec<(usize, &Range<usize>)> = l
        .links
        .iter()
        .enumerate()
        .filter(|(_, k)| k.prim == line.prim && is_exposed_link(k))
        .map(|(i, k)| (i, &k.range))
        .collect();
    let link_of = |c: &Char| links.iter().find(|(_, r)| r.contains(&c.start)).map(|(i, _)| *i as u32);
    let first = runs.len();
    let mut part = 0;
    let mut k = 0;
    while k < line.chars.len() || (k == 0 && line.chars.is_empty()) {
        let link = line.chars.get(k).and_then(link_of);
        let mut end = k + 1;
        while end < line.chars.len() && end - k < MAX_RUN_CHARS && link_of(&line.chars[end]) == link {
            end += 1;
        }
        let end = end.min(line.chars.len());
        runs.push(run(line, k..end, part, link));
        part += 1;
        k = end.max(k + 1);
    }
    finish_line(&mut runs[first..], line);
}

/// One run of `line` over its characters `ks`.
fn run(line: &Line<'_>, ks: Range<usize>, part: u32, link: Option<u32>) -> AccessRun {
    let chars = &line.chars[ks.clone()];
    let start = chars.first().map_or(line.range.start, |c| c.start);
    let end = chars.last().map_or(line.range.end, |c| c.start + c.len);
    let end = if ks.end == line.chars.len() {
        line.range.end
    } else {
        end
    };
    let mut run = AccessRun {
        source: RunSource::Text { prim: line.prim as u32 },
        frag: line.frag,
        line: line.index,
        part,
        bytes: start..end,
        value: line.text.get(start..end).unwrap_or_default().to_owned(),
        char_lens: chars.iter().map(|c| c.len as u8).collect(),
        char_x: Vec::with_capacity(chars.len() + 1),
        char_w: Vec::with_capacity(chars.len() + 1),
        word_starts: word_starts(line, chars),
        rect: Rect::NOTHING,
        rtl: line.rtl,
        link,
        next_on_line: false,
        line_break: false,
    };
    let (x0, x1) = extent(chars).unwrap_or((line.left, line.left));
    run.rect = Rect::from_min_max(pos2(x0, line.top), pos2(x1, line.bottom));
    for c in chars {
        run.char_x.push(if line.rtl { x1 - c.right } else { c.left - x0 });
        run.char_w.push(c.right - c.left);
    }
    run
}

/// Leftmost and rightmost edge of `chars` (none without characters).
fn extent(chars: &[Char]) -> Option<(f32, f32)> {
    let x0 = chars.iter().map(|c| c.left).fold(f32::INFINITY, f32::min);
    let x1 = chars.iter().map(|c| c.right).fold(f32::NEG_INFINITY, f32::max);
    x0.is_finite().then_some((x0, x1))
}

/// Word starts (character indices in the run) of `chars`, from the Unicode word boundaries of
/// the line — the boundaries the caret's word steps use (`caret::step`).
fn word_starts(line: &Line<'_>, chars: &[Char]) -> Vec<u8> {
    let text = line.text.get(line.range.clone()).unwrap_or_default();
    let starts: Vec<usize> = text
        .split_word_bound_indices()
        .filter(|(_, w)| w.chars().next().is_some_and(char::is_alphanumeric))
        .map(|(b, _)| line.range.start + b)
        .collect();
    chars
        .iter()
        .enumerate()
        .filter(|(_, c)| starts.binary_search(&c.start).is_ok())
        .map(|(k, _)| k as u8)
        .collect()
}

/// Links the runs of one line and ends its last run with a `\n` character when the line ends
/// a fragment or with a hard break.
fn finish_line(runs: &mut [AccessRun], line: &Line<'_>) {
    let n = runs.len();
    for r in runs.iter_mut().take(n.saturating_sub(1)) {
        r.next_on_line = true;
    }
    let Some(last) = runs.last_mut() else { return };
    if !line.line_break {
        return;
    }
    let at = if last.rtl { 0.0 } else { last.rect.width() };
    last.value.push('\n');
    last.char_lens.push(1);
    last.char_x.push(at);
    last.char_w.push(0.0);
    last.line_break = true;
}

/// Item-local rectangle of character `k` of `run`, from the exposed positions and widths.
pub fn char_rect(run: &AccessRun, k: usize) -> Option<Rect> {
    let x = *run.char_x.get(k)?;
    let w = *run.char_w.get(k)?;
    let x0 = if run.rtl {
        run.rect.max.x - x - w
    } else {
        run.rect.min.x + x
    };
    Some(Rect::from_min_max(
        pos2(x0, run.rect.min.y),
        pos2(x0 + w, run.rect.max.y),
    ))
}
