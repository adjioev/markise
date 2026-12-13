//! ADR 0005 §4.2 boundary tests (T5) for the pieces of over-long lines, in the documented
//! degraded mode (each piece analysed alone, with the whole block's base direction):
//! - normal cuts follow a space outside isolates and bracket pairs, so a combining sequence,
//!   a ZWJ emoji, a flag, an Arabic word, nested isolates and bracket pairs near 4 KiB are not
//!   split;
//! - a line without such a cut is cut at 64 KiB on a grapheme boundary (forced cut): graphemes
//!   stay whole, an Arabic joining word is split (the documented shaping-context loss);
//! - an RTL block's later pieces keep the RTL base direction even when they start with digits;
//!   an edit that flips the block's first strong character re-keys every segment;
//! - inline markup spanning a cut is matched per piece (ADR 0002 approximation): no panic,
//!   every piece laid out.

use std::sync::Arc;

use markise_doc::{FormatDoc, PatchSet, Span};
use markise_layout::block::{NoImages, Prim};
use markise_layout::model::MAX_UNIT_BYTES;
use markise_layout::model::Segment;
use markise_layout::model::pieces::{MAX_PIECE_BYTES, good_cuts};
use markise_layout::text::ParleyBlock;
use markise_layout::{DocModel, Paging, TextBlock, testing};
use markise_theme::Theme;
use unicode_segmentation::UnicodeSegmentation;

fn model(doc: &dyn FormatDoc) -> DocModel {
    DocModel::build_with(doc, None, Paging::Full)
}

/// Every piece boundary (absolute byte offsets) of the segmented items of `m`.
fn piece_ends(m: &DocModel, doc: &dyn FormatDoc) -> Vec<usize> {
    (0..m.items.len())
        .filter(|&i| m.items[i].segment.is_some())
        .flat_map(|i| m.item_lines(doc, i))
        .map(|s| s.end)
        .collect()
}

/// The cuts inside one long line (piece ends that are not the line end).
fn cuts_in(m: &DocModel, doc: &dyn FormatDoc, line: Span) -> Vec<usize> {
    piece_ends(m, doc)
        .into_iter()
        .filter(|&e| e > line.start && e < line.end)
        .collect()
}

/// A paragraph of one long line (over 32 KiB: the block is segmented).
fn doc_with_line(line: &str) -> (markise_md::Document, Span) {
    let src = format!("{line}\n");
    let doc = markise_md::parse(&src);
    (doc, Span::new(0, line.len()))
}

fn is_grapheme_boundary(s: &str, at: usize) -> bool {
    s.grapheme_indices(true).any(|(i, _)| i == at) || at == s.len()
}

/// Words of `n` bytes in total with `sample` placed so it straddles byte 4096.
fn words_around_4k(sample: &str, n: usize) -> String {
    let mut s = String::new();
    while s.len() + 5 < MAX_UNIT_BYTES - sample.len() / 2 {
        s.push_str("word ");
    }
    s.push_str(sample);
    while s.len() < n {
        s.push_str(" word");
    }
    s
}

#[test]
fn normal_cuts_never_split_clusters_words_isolates_or_brackets_t5() {
    let samples = [
        "e\u{301}e\u{301}e\u{301}",
        "👨\u{200d}👩\u{200d}👧",
        "🇺🇦🇺🇦",
        "مرحبابالعالم",
        "\u{2067}אב \u{2066}cd ef\u{2069} גד\u{2069}",
        "(open words inside the brackets)",
    ];
    for sample in samples {
        let line = words_around_4k(sample, 40_000);
        let (doc, span) = doc_with_line(&line);
        let m = model(&doc);
        let cuts = cuts_in(&m, &doc, span);
        assert!(!cuts.is_empty(), "{sample:?}: the line is cut");
        let at = line.find(sample).unwrap();
        for c in &cuts {
            assert!(
                *c <= at || *c >= at + sample.len(),
                "{sample:?} split at {c} (sample at {at})"
            );
            assert!(line[..*c].ends_with(' '), "{sample:?}: cut {c} not after a space");
        }
    }
}

#[test]
fn good_cuts_skip_isolates_and_bracket_pairs_t5() {
    let line = "a \u{2067}b \u{2066}c d\u{2069} e\u{2069} f (g h) i";
    let cuts = good_cuts(line);
    let iso = (line.find('\u{2067}').unwrap(), line.rfind('\u{2069}').unwrap());
    let br = (line.find('(').unwrap(), line.find(')').unwrap());
    for c in cuts {
        assert!(c <= iso.0 || c > iso.1, "cut {c} inside the isolates");
        assert!(c <= br.0 || c > br.1, "cut {c} inside the brackets");
    }
}

/// Graphemes repeated without spaces: the only cut is the forced one at 64 KiB.
#[test]
fn the_forced_cut_keeps_graphemes_whole_t5() {
    for unit in ["e\u{301}", "👨\u{200d}👩\u{200d}👧", "🇺🇦"] {
        let line = unit.repeat(MAX_PIECE_BYTES / unit.len() + 50);
        let (doc, span) = doc_with_line(&line);
        let m = model(&doc);
        let cuts = cuts_in(&m, &doc, span);
        assert_eq!(cuts.len(), 1, "{unit:?}: one forced cut");
        assert!(cuts[0] <= MAX_PIECE_BYTES && cuts[0] > MAX_PIECE_BYTES - 32, "{cuts:?}");
        assert!(is_grapheme_boundary(&line, cuts[0]), "{unit:?} split at {}", cuts[0]);
    }
}

/// Degraded mode, documented: a forced cut inside an Arabic word splits the joining sequence
/// (the pieces are shaped alone; §4.2 option (c) would keep the context).
#[test]
fn a_forced_cut_splits_an_arabic_joining_word_t5() {
    let line = "ب".repeat(MAX_PIECE_BYTES / 2 + 100);
    let (doc, span) = doc_with_line(&line);
    let m = model(&doc);
    let cuts = cuts_in(&m, &doc, span);
    assert_eq!(cuts.len(), 1);
    let (before, after) = line.split_at(cuts[0]);
    assert!(
        before.ends_with('ب') && after.starts_with('ب'),
        "the cut is inside the word"
    );
}

/// The pieces of an RTL block keep its direction: a later segment starting with digits is
/// still laid out right to left on the parley path.
#[test]
fn later_pieces_keep_the_blocks_rtl_direction_t5() {
    let mut line = String::from("שלום ");
    while line.len() < 40_000 {
        line.push_str("123 456 789 ");
    }
    let (doc, _) = doc_with_line(&line);
    let shown = testing::Shown::full(Arc::new(doc));
    let segs: Vec<usize> = (0..shown.items.len())
        .filter(|&i| shown.items[i].segment.is_some())
        .collect();
    assert!(segs.len() >= 2, "segmented");
    for &i in &segs {
        assert!(matches!(shown.items[i].segment, Some(Segment::Lines { rtl: true, .. })));
    }
    let mut view = shown.view(Theme::light(), 600.0, 1.0);
    let mut parley = testing::parley();
    let last = *segs.last().unwrap();
    let layout = view.layout(last, &mut parley, &NoImages);
    let block = layout
        .prims
        .iter()
        .find_map(|p| match p {
            Prim::Text { text, .. } => text.as_any().downcast_ref::<ParleyBlock>(),
            _ => None,
        })
        .expect("a text block");
    assert!(block.text().starts_with(|c: char| c.is_ascii_digit() || c == ' '));
    assert!(block.layout().is_rtl(), "RTL base direction kept");
}

/// An edit that changes the block's first strong character flips the base direction of every
/// segment (and so re-keys them); the incremental model equals a full rebuild.
#[test]
fn an_edit_flipping_the_first_strong_character_rekeys_every_segment_t5() {
    let mut line = String::from("abc ");
    while line.len() < 40_000 {
        line.push_str("123 456 ");
    }
    let mut doc = markise_md::parse(&format!("{line}\n"));
    let mut m = model(&doc);
    let before: Vec<u64> = m.items.iter().map(|it| it.hash).collect();
    let e = doc.apply(&PatchSet::single_verbatim(0..3, "אבג"));
    m.apply(&doc, &e);
    m.diff(&model(&doc)).unwrap();
    let segs: Vec<_> = m.items.iter().filter(|it| it.segment.is_some()).collect();
    assert!(segs.len() >= 2);
    assert!(
        segs.iter()
            .all(|it| matches!(it.segment, Some(Segment::Lines { rtl: true, .. })))
    );
    let after: Vec<u64> = m.items.iter().map(|it| it.hash).collect();
    assert!(before.iter().zip(&after).all(|(a, b)| a != b), "every segment re-keyed");
}

/// Inline markup spanning a cut is matched per piece (ADR 0002 approximation): every piece
/// lays out on both backends.
#[test]
fn inline_markup_spanning_a_cut_lays_out_t5() {
    let mut line = String::from("**bold ");
    while line.len() < 40_000 {
        line.push_str("words ");
    }
    line.push_str("end**");
    let shown = testing::Shown::full(Arc::new(markise_md::parse(&format!("{line}\n"))));
    let mut parley = testing::parley();
    let mut fonts = testing::fonts();
    for i in 0..shown.items.len() {
        let mut view = shown.view(Theme::light(), 600.0, 1.0);
        assert!(view.layout(i, &mut parley, &NoImages).height > 0.0);
        let mut epaint = fonts.with_pixels_per_point(1.0);
        assert!(view.layout(i, &mut epaint, &NoImages).height > 0.0);
    }
}

/// PR #278 review: each piece rescanned the whole cut list, so segmenting one spaced line was
/// quadratic (13 / 144 / 817 ms for 1 / 4 / 10 MiB). It is linear: 16× the line, at most
/// [`markise_corpus::MAX_RATIO`]× the CPU work. Editing such a line re-segments it on every
/// backend, epaint included.
#[test]
#[ignore = "heavy: adversarial scaling; cargo xtask heavy"]
fn heavy_suite_segmenting_a_spaced_line_scales_linearly() {
    let generate = |n: usize| "lorem ipsum dolor ".repeat(n);
    markise_corpus::assert_scales_linearly("spaced line pieces", generate, &|line| {
        let mut out = Vec::new();
        markise_layout::model::pieces::line_pieces(line, Span::new(0, line.len()), &mut out);
        assert!(out.len() > 1);
    });
}
