//! ADR 0005 T3: glyph-run snapshots of the parley path for paragraphs, headings, lists and
//! quotes. The runs are what the glyph atlas paints (face, size, synthesis, baseline, glyph ids
//! and positions in device pixels), laid out with egui's bundled fonts at 2× so the snapshot is
//! the same on every platform.
//!
//! The expected text is `snapshots/glyph_runs_t3.txt`. After an intended change, rewrite it with
//! `MARKISE_UPDATE_SNAPSHOTS=1 cargo test -p markise-layout --test it glyph_runs::` and review
//! the diff.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use markise_layout::block::{NoImages, Prim};
use markise_layout::testing;
use markise_layout::text::ParleyBlock;
use markise_text::GlyphRun;
use markise_theme::Theme;

const DOC: &str = "\
# Lighthouse keeping

A paragraph with **strong words**, *emphasis* and a ***strong emphasis***, long enough to wrap
onto a second row at this width.

## Duties

- Trim the wick
- Wind the clockwork
  - every four hours
1. Light the lamp
2. Write the log

> The lamp was trimmed at dusk.
> — a keeper's diary
";

const WIDTH: f32 = 420.0;
const PPP: f32 = 2.0;

fn snapshot_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/it/snapshots/glyph_runs_t3.txt")
}

/// Names of egui's bundled faces by their byte length (the parley backend shares the bytes).
fn face_names() -> HashMap<usize, String> {
    let defs = testing::font_definitions();
    defs.font_data
        .iter()
        .map(|(name, data)| ((*data.font).as_ref().len(), name.clone()))
        .collect()
}

fn face_name(run: &GlyphRun, names: &HashMap<usize, String>) -> String {
    let name = names.get(&run.font.data().len()).map_or("?", String::as_str);
    format!("{name}#{}", run.font.index())
}

/// One line per glyph run: face, size, synthesis, baseline, then `glyph@x` per glyph.
fn describe_run(out: &mut String, run: &GlyphRun, names: &HashMap<usize, String>) {
    let skew = run.skew.map_or("-".to_owned(), |s| format!("{s:.1}"));
    let _ = write!(
        out,
        "  run line {} face {} size {:.2} bold {} skew {} baseline {:.1} |",
        run.line,
        face_name(run, names),
        run.size,
        run.embolden,
        skew,
        run.baseline
    );
    for g in &run.glyphs {
        let _ = write!(out, " {}@{:.1}", g.id, g.x);
    }
    out.push('\n');
}

/// The glyph runs of every text primitive of every item, in layout order.
fn snapshot() -> String {
    let names = face_names();
    let shown = testing::Shown::full(Arc::new(markise_md::parse(DOC)));
    let mut view = shown.view(Theme::light(), WIDTH, PPP);
    let mut shaper = testing::parley();
    shaper.set_scale(PPP);
    let mut out = String::new();
    for i in 0..view.len() {
        let layout = view.layout(i, &mut shaper, &NoImages);
        for prim in &layout.prims {
            let Prim::Text { pos, text, .. } = prim else {
                continue;
            };
            let block = text.as_any().downcast_ref::<ParleyBlock>().expect("parley block");
            let _ = writeln!(out, "item {i} text {:?} at ({:.1}, {:.1})", text.text(), pos.x, pos.y);
            for run in block.glyph_runs() {
                describe_run(&mut out, run, &names);
            }
        }
    }
    out
}

#[test]
fn glyph_runs_of_paragraphs_headings_lists_and_quotes_t3() {
    let actual = snapshot();
    let path = snapshot_path();
    if std::env::var_os("MARKISE_UPDATE_SNAPSHOTS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_default();
    if actual != expected {
        let first = actual
            .lines()
            .zip(expected.lines())
            .position(|(a, e)| a != e)
            .unwrap_or(actual.lines().count().min(expected.lines().count()));
        panic!(
            "glyph runs differ from {} at line {}:\n  actual:   {:?}\n  expected: {:?}\n\
             (MARKISE_UPDATE_SNAPSHOTS=1 rewrites the snapshot)",
            path.display(),
            first + 1,
            actual.lines().nth(first),
            expected.lines().nth(first)
        );
    }
}

/// Every kind of text in the snapshot has glyphs from a bundled face, none of them `.notdef`.
#[test]
fn snapshot_runs_have_known_faces_and_no_missing_glyphs_t3() {
    let text = snapshot();
    assert!(text.contains("Lighthouse keeping") && text.contains("Wind the clockwork"));
    assert!(text.contains("The lamp was trimmed"));
    assert!(
        !text.contains("face ?#"),
        "a run whose face is not a bundled one:\n{text}"
    );
    assert!(!text.contains(" 0@"), ".notdef in:\n{text}");
}
