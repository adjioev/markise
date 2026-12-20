//! ADR 0005 §4.5 (T8): the accessible runs of laid-out items, from the `TextBlock` geometry —
//! checked on the parley backend.

use std::sync::Arc;

use markise_layout::access::{ItemAccess, MAX_RUN_CHARS, RunSource, char_rect};
use markise_layout::block::{NoImages, Prim};
use markise_layout::text::LocalPos;
use markise_layout::view::Visible;
use markise_layout::{TextShaper, testing};
use markise_theme::Theme;

const DOC: &str = "# Title\n\nSee [the docs](https://example.com) and **bold** `code`.\n\n\
| a | b |\n|---|---|\n| 1 | 2 |\n\n```\nfn main() {}\nlet x = 1;\n```\n\n\
A long paragraph that wraps over several lines in a narrow column, so that soft line ends \
and the caret affinity at them are exercised by the accessible runs.\n";

fn frame(src: &str, sh: &mut dyn TextShaper, width: f32) -> Vec<Visible> {
    let shown = testing::Shown::new(Arc::new(markise_md::parse(src)));
    let mut v = shown.view(Theme::light(), width, 1.0);
    v.frame(4000.0, 0.0, sh, &NoImages)
}

/// Runs `check` with a parley shaper over the bundled fonts.
fn on_parley(check: impl Fn(&mut dyn TextShaper, &str)) {
    let mut p = testing::parley();
    check(&mut p, "parley");
}

fn text_of(a: &ItemAccess) -> String {
    a.runs.iter().map(|r| r.value.as_str()).collect()
}

#[test]
fn runs_are_well_formed_and_spell_the_rendered_text_t8() {
    on_parley(|sh, what| {
        let vis = frame(DOC, sh, 320.0);
        let texts: Vec<String> = vis
            .iter()
            .map(|v| text_of(&ItemAccess::describe(&v.layout, true, None)))
            .collect();
        assert_eq!(texts[0], "Title\n", "{what}");
        assert_eq!(texts[1], "See the docs and bold code.\n", "{what}");
        assert_eq!(texts[2], "a\nb\n1\n2\n", "{what}: one paragraph per cell");
        assert_eq!(
            texts[3], "fn main() {}\nlet x = 1;\n",
            "{what}: code lines end with a break"
        );
        for v in &vis {
            for r in &ItemAccess::describe(&v.layout, true, None).runs {
                let n = r.char_lens.len();
                assert_eq!(
                    r.char_lens.iter().map(|&l| l as usize).sum::<usize>(),
                    r.value.len(),
                    "{what}"
                );
                assert_eq!((r.char_x.len(), r.char_w.len()), (n, n), "{what}");
                assert!(n <= MAX_RUN_CHARS + 1, "{what}");
                assert!(r.word_starts.windows(2).all(|w| w[0] < w[1]), "{what}");
                assert!(r.rect.is_finite() && r.rect.height() > 5.0, "{what}: {:?}", r.rect);
            }
        }
    });
}

#[test]
fn links_are_their_own_runs_on_the_line_t8() {
    on_parley(|sh, what| {
        let vis = frame(DOC, sh, 600.0);
        let a = ItemAccess::describe(&vis[1].layout, true, None);
        let link: Vec<_> = a.runs.iter().filter(|r| r.link.is_some()).collect();
        assert_eq!(link.len(), 1, "{what}");
        assert_eq!(link[0].value, "the docs", "{what}");
        assert!(
            a.runs[0].next_on_line && a.runs[0].value == "See ",
            "{what}: {:?}",
            a.runs[0].value
        );
        assert!(a.runs.last().unwrap().line_break, "{what}");
    });
}

/// ADR 0027: a tag stays clickable (its hit target opens the Tags view) but reads as plain text,
/// not as a link with an internal address.
#[test]
fn a_tag_reads_as_its_text() {
    on_parley(|sh, what| {
        let vis = frame("Filed under #idea today.\n", sh, 600.0);
        let l = &vis[0].layout;
        let targets: Vec<&str> = l.links.iter().map(|k| k.target.as_str()).collect();
        assert_eq!(targets, [format!("{}idea", markise_layout::TAG_LINK_PREFIX)], "{what}");
        let a = ItemAccess::describe(l, true, None);
        assert_eq!(text_of(&a), "Filed under #idea today.\n", "{what}");
        assert!(a.runs.iter().all(|r| r.link.is_none()), "{what}: no link runs");
    });
}

#[test]
fn caret_positions_round_trip_and_wrap_by_affinity_t8() {
    on_parley(|sh, what| {
        let vis = frame(DOC, sh, 320.0);
        let l = &vis.last().unwrap().layout;
        let a = ItemAccess::describe(l, true, None);
        let lines = a.runs.iter().filter(|r| !r.next_on_line).count();
        assert!(lines >= 3, "{what}: the paragraph wraps ({lines} lines)");
        for (i, r) in a.runs.iter().enumerate() {
            for k in 0..r.char_lens.len() {
                let p = a.item_pos(l, i, k).expect("position");
                assert_eq!(a.position(l, p), Some((i, k)), "{what}: run {i} char {k}");
            }
        }
        // the end of a wrapped line (Upstream) stays on it
        let first = &a.runs[0];
        let end = a.item_pos(l, 0, first.char_lens.len()).unwrap();
        assert_eq!(a.position(l, end), Some((0, first.char_lens.len())), "{what}");
    });
}

#[test]
fn character_boxes_match_the_caret_geometry_t8() {
    on_parley(|sh, what| {
        let vis = frame("Hello world, and more words\n", sh, 600.0);
        let l = &vis[0].layout;
        let a = ItemAccess::describe(l, true, None);
        let Some(Prim::Text { pos, text, .. }) = l.prims.iter().find(|p| matches!(p, Prim::Text { .. })) else {
            panic!("{what}: no text")
        };
        for k in [0, 6, 12] {
            let caret = text.caret_rect(LocalPos::down(k)).translate(pos.to_vec2());
            let ch = char_rect(&a.runs[0], k).unwrap();
            assert!(
                (ch.min.x - caret.min.x).abs() < 0.5,
                "{what}: char {k} {ch:?} vs caret {caret:?}"
            );
        }
    });
}

#[test]
fn long_lines_are_cut_into_linked_runs_t8() {
    on_parley(|sh, what| {
        let src = format!("{}\n", "x".repeat(700));
        let vis = frame(&src, sh, 100_000.0);
        let a = ItemAccess::describe(&vis[0].layout, true, None);
        let parts: Vec<_> = a.runs.iter().filter(|r| r.line == 0).collect();
        assert!(parts.len() >= 3, "{what}: {} runs", parts.len());
        assert!(parts[..parts.len() - 1].iter().all(|r| r.next_on_line), "{what}");
        assert_eq!(text_of(&a), src, "{what}");
    });
}

#[test]
fn empty_paragraphs_and_segments_t8() {
    on_parley(|sh, what| {
        let vis = frame("Some text\n", sh, 600.0);
        let a = ItemAccess::describe(&vis[0].layout, false, None);
        assert_eq!(
            text_of(&a),
            "Some text",
            "{what}: a segment followed by more has no paragraph end"
        );
        let mut l = (*vis[0].layout).clone();
        l.prims.clear();
        l.empty_anchor = Some((
            epaint::Rect::from_min_size(epaint::pos2(0.0, 0.0), epaint::vec2(0.0, 20.0)),
            0,
        ));
        let a = ItemAccess::describe(&l, true, None);
        assert_eq!(a.runs.len(), 1, "{what}");
        assert_eq!(a.runs[0].source, RunSource::Empty, "{what}");
        let p = a.item_pos(&l, 0, 0).unwrap();
        assert_eq!(a.position(&l, p), Some((0, 0)), "{what}");
    });
}

/// Codex review of #281 (P1): a cluster longer than 255 bytes is cut into AccessKit
/// characters only at UTF-8 boundaries (the consumer slices the value with the lengths).
#[test]
fn long_clusters_are_cut_at_char_boundaries_t8_r1() {
    on_parley(|sh, what| {
        let src = format!("x e{} y\n", "\u{20d0}".repeat(150));
        let vis = frame(&src, sh, 100_000.0);
        let a = ItemAccess::describe(&vis[0].layout, true, None);
        for r in &a.runs {
            let mut at = 0;
            for &n in &r.char_lens {
                at += n as usize;
                assert!(
                    r.value.is_char_boundary(at),
                    "{what}: a character ends inside a code point at {at}"
                );
            }
        }
        assert_eq!(text_of(&a), src, "{what}");
    });
}
