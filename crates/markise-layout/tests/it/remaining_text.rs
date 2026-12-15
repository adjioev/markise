//! ADR 0005 T5: the remaining kinds of document text on the parley path — tables, code blocks,
//! the table of contents, footnotes and front matter — laid out over egui's bundled fonts. Per
//! kind: every text primitive is a parley block without `.notdef`. (Until ADR 0005 T9 the items
//! were also compared with the epaint path, which is gone.)

use std::sync::Arc;

use epaint::Color32;
use markise_layout::block::{BlockLayout, NoImages, Prim};
use markise_layout::testing;
use markise_layout::text::{FontRole, LocalPos, ParleyBlock, StyledText, TextStyle};
use markise_layout::{TextBlock, TextShaper};
use markise_theme::Theme;

const DOC: &str = "\
---
title: Keeper's log
tags: [light, sea]
---

[TOC]

# Log

## Watches

| Day | Lamp | Notes |
|:---|:---:|---:|
| Monday | lit | wind from the **north** |
| Tuesday | trimmed | fog, see the note |

```rust
fn main() {
\tprintln!(\"tab-indented\");
}
```

Water is H~2~O and E = mc^2^, as the log says.[^fog]

[^fog]: The fog horn sounded twice.
";

const WIDTH: f32 = 520.0;

/// Every item of [`DOC`] laid out at `ppp`.
fn layouts(doc: &str, ppp: f32) -> Vec<Arc<BlockLayout>> {
    let shown = testing::Shown::full(Arc::new(markise_md::parse(doc)));
    let mut view = shown.view(Theme::light(), WIDTH, ppp);
    let mut parley = testing::parley_at(ppp);
    (0..view.len())
        .map(|i| view.layout(i, &mut parley, &NoImages))
        .collect()
}

fn texts(layout: &BlockLayout) -> Vec<&Arc<dyn TextBlock>> {
    layout
        .prims
        .iter()
        .filter_map(|p| match p {
            Prim::Text { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

/// Which kind of text an item shows, from its text (for messages).
fn label(layout: &BlockLayout) -> String {
    texts(layout).iter().map(|t| t.text()).collect::<Vec<_>>().join(" | ")
}

fn assert_parley_blocks(layout: &BlockLayout, shaper: &mut dyn TextShaper) {
    for t in texts(layout) {
        assert!(t.as_any().is::<ParleyBlock>(), "not a parley block: {:?}", t.text());
        assert!(!shaper.lacks_glyphs(t.as_ref()), ".notdef in {:?}", t.text());
    }
}

#[test]
fn tables_code_toc_footnotes_and_front_matter_on_parley_t5() {
    for ppp in [1.0, 2.0] {
        let items = layouts(DOC, ppp);
        let mut parley = testing::parley_at(ppp);
        let all: Vec<String> = items.iter().map(|l| label(l)).collect();
        for kind in [
            "Front matter",
            "Log\nWatches",
            "Tuesday",
            "tab-indented",
            "[FOG]",
            "fog horn",
        ] {
            assert!(
                all.iter().any(|l| l.contains(kind)),
                "no item shows {kind:?} at {ppp}×: {all:#?}"
            );
        }
        for item in &items {
            assert_parley_blocks(item, &mut parley);
        }
    }
}

/// A tab advances four spaces of its font (egui's `FontTweak::tab_size`), and the caret after it
/// is after its whole width.
#[test]
fn a_tab_advances_four_spaces_t5() {
    let mut sh = testing::parley();
    let style = mono_style();
    let tab = sh.shape(&StyledText::single("\tx", style.clone()), None);
    let spaces = sh.shape(&StyledText::single("    x", style.clone()), None);
    let after_tab = tab.caret_rect(LocalPos::down(1)).min.x;
    let after_spaces = spaces.caret_rect(LocalPos::down(4)).min.x;
    assert!((after_tab - after_spaces).abs() < 0.5, "{after_tab} vs {after_spaces}");
}

fn mono_style() -> TextStyle {
    TextStyle::new(14.0, 20.0, FontRole::Mono, Color32::BLACK)
}

/// Painted baseline (pixels, block-relative) of the glyph run holding byte `at`.
fn painted_baseline(block: &ParleyBlock, at: usize) -> f32 {
    let run = block
        .glyph_runs()
        .iter()
        .find(|r| r.text_range.contains(&at))
        .expect("a run at the byte");
    run.baseline + block.run_dy_px(run)
}

/// Superscript and footnote references are raised by a third of the paragraph's size and a
/// subscript lowered by a fifth (CSS `vertical-align: super` / `sub`), at 1× and 2×; all three
/// are drawn at five sixths of the paragraph's size (CSS `font-size: smaller`).
#[test]
fn superscript_subscript_and_footnote_refs_shift_the_baseline_t5() {
    let opts = markise_md::ParseOptions {
        subscript: true,
        superscript: true,
        ..Default::default()
    };
    let doc = "Water H~2~O and mc^2^ here.[^n]\n\n[^n]: Note.\n";
    let shown = testing::Shown::full(Arc::new(markise_md::Document::parse(doc, opts)));
    for ppp in [1.0f32, 2.0] {
        let mut view = shown.view(Theme::light(), WIDTH, ppp);
        let mut parley = testing::parley();
        parley.set_scale(ppp);
        let layout = view.layout(0, &mut parley, &NoImages);
        let block = texts(&layout)[0].as_any().downcast_ref::<ParleyBlock>().unwrap();
        let text = block.text().to_owned();
        let base = painted_baseline(block, text.find("Water").unwrap());
        let size = Theme::light().font_size * ppp;
        let raise = |needle: &str| base - painted_baseline(block, text.find(needle).unwrap());
        let tol = 1.0;
        assert!(
            (raise("2O") + (size / 5.0).round()).abs() <= tol,
            "sub at {ppp}×: {}",
            raise("2O")
        );
        assert!(
            (raise("2 here") - (size / 3.0).round()).abs() <= tol,
            "sup at {ppp}×: {}",
            raise("2 here")
        );
        assert!(
            (raise("[") - (size / 3.0).round()).abs() <= tol,
            "ref at {ppp}×: {}",
            raise("[")
        );
        // smaller, as a browser's `font-size: smaller` (issue #283)
        let run_size = |at: usize| {
            let runs = block.glyph_runs();
            runs.iter().find(|r| r.text_range.contains(&at)).unwrap().size
        };
        let script = (size * 5.0 / 6.0).round();
        for needle in ["2O", "2 here", "["] {
            let got = run_size(text.find(needle).unwrap());
            assert!((got - script).abs() <= tol, "{needle} at {ppp}×: {got} vs {script}");
        }
    }
}
