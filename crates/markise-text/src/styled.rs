//! Styled paragraph input (ADR 0005 §4.1 `styled.rs`).

use std::ops::Range;

use crate::style::TextStyle;

/// Index into [`StyledText::styles`].
pub type StyleId = u16;

/// Paragraph base direction (UAX #9 P2/P3 or explicit).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BaseDir {
    /// First strong character decides (UAX #9 P2–P3); LTR when there is none.
    #[default]
    Auto,
    Ltr,
    Rtl,
}

/// An inline object (image, widget) occupying a box in the line, anchored at a byte offset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InlineObject {
    pub id: u64,
    /// Byte offset in the text before which the box is placed.
    pub index: usize,
    pub width: f32,
    pub height: f32,
}

/// Text plus style runs. Runs need not be sorted or complete: bytes not covered by a run use
/// style 0, later runs override earlier ones.
///
/// Malformed input is normalised, never rejected or panicked on: reversed run ranges are
/// swapped, ends clamped to the text and floored to `char` boundaries, runs naming a missing
/// style ignored; an empty `styles` list means one default [`TextStyle`]; non-finite or
/// non-positive sizes become 16, non-finite spacing 0, non-finite line heights "normal",
/// non-finite weight/stretch/angles their CSS initial values (see `matching::Request::normalized`);
/// inline objects get indices clamped to a char boundary and non-finite/negative sizes 0.
#[derive(Clone, Debug, PartialEq)]
pub struct StyledText {
    pub text: String,
    pub styles: Vec<TextStyle>,
    pub runs: Vec<(Range<usize>, StyleId)>,
    pub base_dir: BaseDir,
    pub inline_objects: Vec<InlineObject>,
}

impl StyledText {
    /// One style for the whole text.
    pub fn plain(text: impl Into<String>, style: TextStyle) -> Self {
        StyledText {
            text: text.into(),
            styles: vec![style],
            runs: Vec::new(),
            base_dir: BaseDir::Auto,
            inline_objects: Vec::new(),
        }
    }

    pub fn with_base_dir(mut self, dir: BaseDir) -> Self {
        self.base_dir = dir;
        self
    }

    /// Adds a style and applies it to `range`.
    pub fn push_run(&mut self, range: Range<usize>, style: TextStyle) -> StyleId {
        let id = self.styles.len() as StyleId;
        self.styles.push(style);
        self.runs.push((range, id));
        id
    }

    /// The style id of byte `at` (later runs override earlier ones; style 0 where no run
    /// applies), by a backwards scan of the runs: the reference for
    /// [`StyledText::tab_style_ids`] in tests.
    #[cfg(test)]
    pub(crate) fn style_id_at(&self, at: usize) -> usize {
        self.runs
            .iter()
            .rev()
            .find(|(r, id)| r.start.min(r.end) <= at && at < r.start.max(r.end) && (*id as usize) < self.styles.len())
            .map_or(0, |(_, id)| *id as usize)
    }

    /// Each tab's byte offset and style id (later runs override earlier ones; style 0 where no
    /// run applies), in text order. One pass over the resolved runs with a forward-only
    /// cursor, so a line with many tabs and style runs (highlighted tab-separated code) costs
    /// O(text + runs), not O(tabs × runs) as a lookup per tab would (PR #278 review).
    pub(crate) fn tab_style_ids(&self) -> Vec<(usize, usize)> {
        let runs = self.resolved_runs();
        let mut run = 0;
        let mut out = Vec::new();
        for (byte, _) in self.text.match_indices('\t') {
            while runs.get(run).is_some_and(|(r, _)| r.end <= byte) {
                run += 1;
            }
            // the resolved runs cover the text, so the run at `run` holds `byte`
            let id = runs.get(run).map_or(0, |(_, id)| *id as usize);
            out.push((byte, id));
        }
        out
    }

    /// Per-byte style ids resolved into sorted, non-overlapping runs covering the text.
    pub(crate) fn resolved_runs(&self) -> Vec<(Range<usize>, StyleId)> {
        let len = self.text.len();
        let mut ids = vec![0 as StyleId; len];
        for (r, id) in &self.runs {
            // reversed ranges are swapped, ends clamped to the text and floored to char
            // boundaries (documented normalisation; never panics)
            let (a, b) = (r.start.min(r.end), r.start.max(r.end));
            let s = floor_char(&self.text, a.min(len));
            let e = floor_char(&self.text, b.min(len));
            if (*id as usize) < self.styles.len() {
                ids[s..e].iter_mut().for_each(|x| *x = *id);
            }
        }
        let mut out: Vec<(Range<usize>, StyleId)> = Vec::new();
        for (i, id) in ids.into_iter().enumerate() {
            match out.last_mut() {
                Some((r, last)) if *last == id => r.end = i + 1,
                _ => out.push((i..i + 1, id)),
            }
        }
        out
    }
}

pub(crate) fn floor_char(s: &str, mut i: usize) -> usize {
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn finite(v: f32, d: f32) -> f32 {
    if v.is_finite() { v } else { d }
}

impl TextStyle {
    pub(crate) fn sanitized(&self) -> TextStyle {
        let mut s = self.clone();
        s.size = if self.size.is_finite() && self.size > 0.0 {
            self.size
        } else {
            16.0
        };
        s.letter_spacing = finite(self.letter_spacing, 0.0);
        s.word_spacing = finite(self.word_spacing, 0.0);
        s.line_height = self.line_height.filter(|h| h.is_finite() && *h > 0.0);
        let r = crate::matching::Request {
            weight: self.weight,
            slope: self.slope,
            stretch: self.stretch,
        }
        .normalized();
        (s.weight, s.slope, s.stretch) = (r.weight, r.slope, r.stretch);
        s
    }

    fn is_sane(&self) -> bool {
        self.sanitized() == *self
    }
}

impl StyledText {
    /// Does layout need a normalised copy (see the type docs)?
    pub(crate) fn needs_normalizing(&self) -> bool {
        self.styles.is_empty()
            || !self.styles.iter().all(TextStyle::is_sane)
            || self.inline_objects.iter().any(|o| {
                o.index > self.text.len()
                    || !self.text.is_char_boundary(o.index.min(self.text.len()))
                    || !(o.width.is_finite() && o.width >= 0.0 && o.height.is_finite() && o.height >= 0.0)
            })
    }

    /// Normalised copy (see the type docs).
    pub(crate) fn normalized(&self) -> StyledText {
        let mut t = self.clone();
        if t.styles.is_empty() {
            t.styles.push(TextStyle::default());
        }
        t.styles = t.styles.iter().map(TextStyle::sanitized).collect();
        for o in &mut t.inline_objects {
            o.index = floor_char(&t.text, o.index.min(t.text.len()));
            let ok = |v: f32| if v.is_finite() && v >= 0.0 { v } else { 0.0 };
            o.width = ok(o.width);
            o.height = ok(o.height);
        }
        t
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn style(size: f32) -> TextStyle {
        TextStyle {
            size,
            ..TextStyle::default()
        }
    }

    proptest! {
        /// The one-pass tab walk gives every tab the same style as the per-tab lookup it
        /// replaced, on overlapping, reversed, out-of-range and missing-style runs.
        #[test]
        fn tab_style_ids_match_style_id_at(
            text in "[a\tb\u{e9}]{0,40}",
            runs in prop::collection::vec((0usize..50, 0usize..50, 0u16..6), 0..12),
        ) {
            let t = StyledText {
                text,
                styles: (0..4).map(|i| style(10.0 + i as f32)).collect(),
                runs: runs.into_iter().map(|(a, b, id)| (a..b, id)).collect(),
                base_dir: BaseDir::Auto,
                inline_objects: Vec::new(),
            };
            let expected: Vec<(usize, usize)> = t
                .text
                .match_indices('\t')
                .map(|(b, _)| (b, t.style_id_at(b)))
                .collect();
            prop_assert_eq!(t.tab_style_ids(), expected);
        }
    }

    /// Highlighted tab-separated code: one style run per token and a tab after each. Finding
    /// the tabs' styles must stay linear (a 64 KiB piece holds thousands of tabs and runs; the
    /// per-tab lookup was O(tabs × runs); PR #278 review). Measured on the walk itself: one
    /// parley layout is capped at 64 Ki style spans, too few for the scaling input sizes.
    #[test]
    #[ignore = "heavy: adversarial scaling; cargo xtask heavy"]
    fn heavy_suite_tab_styles_scale_linearly_with_tabs_and_runs() {
        let generate = |n: usize| "ab\tcd\t".repeat(n);
        markise_corpus::assert_scales_linearly("tab styles among style runs", generate, &|line| {
            let t = StyledText {
                text: line.to_string(),
                styles: vec![style(10.0), style(12.0)],
                // one run per token "ab\t", alternating styles
                runs: (0..line.len() / 3)
                    .map(|i| (3 * i..3 * i + 3, (i % 2) as StyleId))
                    .collect(),
                base_dir: BaseDir::Auto,
                inline_objects: Vec::new(),
            };
            std::hint::black_box(t.tab_style_ids());
        });
    }
}
