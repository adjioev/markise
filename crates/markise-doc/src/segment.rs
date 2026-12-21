//! Segments of large blocks (ADR 0002): a leaf with many content lines or bytes is drawn as
//! several items, each holding a group of *units* — its lines, over-long lines cut into
//! [`pieces`]. The rule lives here, below the formats and the layout, because both use it:
//! the layout cuts its items with it, and a format scopes inline parsing of a huge paragraph
//! to the segments around a position ([`segment_window`]), so that per-keystroke work stays
//! proportional to the edit (issue #302). Inline markup spanning a segment border is not
//! matched — the documented approximation of ADR 0002, now shared by drawing and editing.

pub mod pieces;

use std::ops::Range;

use crate::Span;

/// Units (lines / rows / TOC entries) per segment of a large block.
pub const SEG_UNITS: usize = 64;
/// Bytes per segment (soft cap: a segment ends after the unit that crosses it).
pub const SEG_BYTES: usize = 16 * 1024;
/// Lines longer than this are split into pieces (each piece renders on its own row; cut
/// positions: [`pieces`], ADR 0005 §4.2).
pub const MAX_UNIT_BYTES: usize = 4 * 1024;
/// Blocks with more units or bytes than this are split into segments.
pub const SEG_MIN_UNITS: usize = 2 * SEG_UNITS;
pub const SEG_MIN_BYTES: usize = 2 * SEG_BYTES;

/// Whether a block of `units` units and `bytes` bytes is split into segments.
pub fn is_segmented(units: usize, bytes: usize) -> bool {
    units > SEG_MIN_UNITS || bytes > SEG_MIN_BYTES
}

/// Content units of a leaf: its lines, over-long lines split into pieces of at most
/// [`MAX_UNIT_BYTES`] (at char boundaries, preferring a space).
pub fn split_units(text: &str, lines: &[Span]) -> Vec<Span> {
    let mut out = Vec::with_capacity(lines.len());
    for l in lines {
        pieces::line_pieces(text, *l, &mut out);
    }
    out
}

/// Where segments end, unit by unit: a segment ends after [`SEG_UNITS`] units or after the
/// unit that reaches [`SEG_BYTES`].
#[derive(Default)]
struct Grouper {
    units: usize,
    bytes: usize,
}

impl Grouper {
    /// Adds a unit of `len` bytes; `true`: the current segment ends after it.
    fn push(&mut self, len: usize) -> bool {
        self.units += 1;
        self.bytes += len;
        let ends = self.units >= SEG_UNITS || self.bytes >= SEG_BYTES;
        if ends {
            *self = Grouper::default();
        }
        ends
    }
}

/// Groups consecutive units into segments of at most [`SEG_UNITS`] units / ~[`SEG_BYTES`].
pub fn group_units<T>(units: &[T], len: impl Fn(&T) -> usize) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut g = Grouper::default();
    for (i, u) in units.iter().enumerate() {
        if g.push(len(u)) {
            out.push(start..i + 1);
            start = i + 1;
        }
    }
    if start < units.len() {
        out.push(start..units.len());
    }
    out
}

/// The units of the segments of a leaf (content `lines` of `text`) that hold positions
/// `a..=b`: from the segment of the first unit ending at or after `a` to the segment of the
/// last unit starting at or before `b`, whole segments, in order. `None` when the leaf is not
/// segmented (its whole content is one inline scope). Reads the units up to the window and at
/// most a segment threshold past it; no unit is allocated for the lines before the window.
pub fn segment_window(text: &str, lines: &[Span], a: usize, b: usize) -> Option<Vec<Span>> {
    let mut w = Window::new(a, b);
    let mut buf = Vec::new();
    for l in lines {
        buf.clear();
        pieces::line_pieces(text, *l, &mut buf);
        for u in &buf {
            w.push(*u);
        }
        if w.settled() {
            break;
        }
    }
    w.finish()
}

/// The state of [`segment_window`]'s single pass over the units.
struct Window {
    a: usize,
    b: usize,
    group: Grouper,
    /// Units of the open segment (only while it may belong to the window).
    open: Vec<Span>,
    /// The last segment dropped before the window (it holds an `a` past the leaf's end).
    last: Vec<Span>,
    out: Vec<Span>,
    /// The segment after the window has started: nothing more is collected.
    past: bool,
    units: usize,
    bytes: usize,
}

impl Window {
    fn new(a: usize, b: usize) -> Self {
        Window {
            a,
            b,
            group: Grouper::default(),
            open: Vec::new(),
            last: Vec::new(),
            out: Vec::new(),
            past: false,
            units: 0,
            bytes: 0,
        }
    }

    fn push(&mut self, u: Span) {
        self.units += 1;
        self.bytes += u.len();
        let first_of_segment = self.group.units == 0;
        if first_of_segment && u.start > self.b && !self.out.is_empty() {
            self.past = true;
        }
        if !self.past {
            self.open.push(u);
        }
        if self.group.push(u.len()) {
            self.close_segment();
        }
    }

    /// The open segment ended: kept when it reaches `a`, dropped otherwise.
    fn close_segment(&mut self) {
        if self.open.last().is_some_and(|u| u.end >= self.a) {
            self.out.append(&mut self.open);
        } else if !self.open.is_empty() {
            std::mem::swap(&mut self.last, &mut self.open);
        }
        self.open.clear();
    }

    /// The window is complete and the leaf is known to be segmented.
    fn settled(&self) -> bool {
        self.past && is_segmented(self.units, self.bytes)
    }

    fn finish(mut self) -> Option<Vec<Span>> {
        if !is_segmented(self.units, self.bytes) {
            return None;
        }
        if !self.past {
            self.close_segment();
        }
        if self.out.is_empty() {
            // `a` lies after the last unit: the last segment holds it
            return Some(self.last);
        }
        Some(self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `n` lines of `len` bytes each (`x…x\n`).
    fn lines_doc(n: usize, len: usize) -> (String, Vec<Span>) {
        let mut text = String::new();
        let mut lines = Vec::new();
        for _ in 0..n {
            let s = text.len();
            text.push_str(&"x".repeat(len));
            lines.push(Span::new(s, text.len()));
            text.push('\n');
        }
        (text, lines)
    }

    /// The segments [`group_units`] cuts, as unit spans.
    fn segments(text: &str, lines: &[Span]) -> Vec<Vec<Span>> {
        let units = split_units(text, lines);
        group_units(&units, |u| u.len())
            .into_iter()
            .map(|g| units[g].to_vec())
            .collect()
    }

    #[test]
    fn a_small_leaf_is_one_scope() {
        let (text, lines) = lines_doc(SEG_MIN_UNITS, 10);
        assert_eq!(segment_window(&text, &lines, 5, 5), None);
    }

    #[test]
    fn the_window_is_the_segment_holding_the_position() {
        let (text, lines) = lines_doc(1000, 20);
        let segs = segments(&text, &lines);
        for (k, seg) in segs.iter().enumerate() {
            for at in [seg[0].start, seg[3].start + 2, seg.last().unwrap().end] {
                assert_eq!(
                    segment_window(&text, &lines, at, at).as_ref(),
                    Some(seg),
                    "segment {k} at {at}"
                );
            }
        }
    }

    #[test]
    fn a_range_takes_every_segment_it_touches() {
        let (text, lines) = lines_doc(1000, 20);
        let segs = segments(&text, &lines);
        let (a, b) = (segs[2][10].start, segs[4][1].end);
        let want: Vec<Span> = segs[2..=4].concat();
        assert_eq!(segment_window(&text, &lines, a, b), Some(want));
    }

    #[test]
    fn over_long_lines_are_cut_into_pieces_like_the_layout() {
        let words = "word ".repeat(20_000);
        let text = format!("{words}\n{words}");
        let lines = [Span::new(0, words.len()), Span::new(words.len() + 1, text.len())];
        let segs = segments(&text, &lines);
        assert!(segs.len() > 2);
        let at = words.len() + 1 + 50_000;
        let seg = segs
            .iter()
            .find(|s| s[0].start <= at && at < s.last().unwrap().end)
            .unwrap();
        assert_eq!(segment_window(&text, &lines, at, at).as_ref(), Some(seg));
    }
}
