//! ADR 0005 T3: kittest screenshots of the real app. A document (headings, a wrapped paragraph
//! with emphasis, lists and a quote) is drawn through the glyph atlas, rasterised in software
//! and checked row by row: every text line is drawn, in order, with ink. (Until T9 the lines
//! were also compared with the epaint path's.) The PNGs are written to
//! `<target>/tmp/text_shots/` for a look by eye.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use egui::TextureId;
use egui_kittest::{Harness, TestRenderer};
use markise_ui_egui::{AppOptions, MarkiseApp};

use crate::common;

#[path = "../../examples/support/raster.rs"]
pub(crate) mod raster;
use raster::{Raster, Tex, apply_all, rasterize, save_png};

const DOC: &str = "\
# Lighthouse keeping

A paragraph with **strong words**, *emphasis* and `inline code`, long enough to wrap onto a
second row in this window, then a little more.

## Duties

- Trim the wick
- Wind the clockwork
  - every four hours

1. Light the lamp
2. Write the log

> The lamp was trimmed at dusk.
";

const SIZE: (f32, f32) = (640.0, 560.0);
const PPP: f32 = 2.0;

/// Textures of the frames, kept by the harness's renderer hook.
type Textures = Arc<Mutex<HashMap<TextureId, Tex>>>;

/// A kittest renderer that only collects texture updates; frames are rasterised in software.
struct SoftRenderer(Textures);

impl TestRenderer for SoftRenderer {
    fn handle_delta(&mut self, delta: &mut egui::TexturesDelta) {
        apply_all(&mut self.0.lock().unwrap(), delta);
    }
}

/// How a screenshot is taken: whether the app may use system fonts (off: egui's bundled fonts
/// only, the same on every platform).
#[derive(Clone, Copy, Debug)]
pub(crate) struct ShotSetup {
    pub system_fonts: bool,
}

/// The app with `doc` open, drawn as `setup` says, settled (the folder holds the document).
fn app(setup: ShotSetup, doc: &str, textures: &Textures, dir: &tempfile::TempDir) -> Harness<'static, MarkiseApp> {
    let path = dir.path().join("shots.md");
    std::fs::write(&path, doc).unwrap();
    let app = MarkiseApp::new(AppOptions {
        open: vec![path],
        system_fonts: setup.system_fonts,
        ..common::no_watch()
    });
    let mut h = Harness::builder()
        .with_size(egui::vec2(SIZE.0, SIZE.1))
        .with_pixels_per_point(PPP)
        .renderer(SoftRenderer(textures.clone()))
        .build_ui_state(|ui, app: &mut MarkiseApp| app.ui(ui), app);
    common::wait_until(&mut h, "load", |a| a.model().is_some() && !a.is_loading());
    common::settle(&mut h);
    for _ in 0..3 {
        h.step();
    }
    h
}

/// The last frame of `h`, rasterised.
fn shot(h: &Harness<'static, MarkiseApp>, textures: &Textures) -> Raster {
    let output = h.output().clone();
    let prims = h.ctx.tessellate(output.shapes, output.pixels_per_point);
    let (w, hgt) = ((SIZE.0 * PPP) as usize, (SIZE.1 * PPP) as usize);
    rasterize(&prims, &textures.lock().unwrap(), PPP, w, hgt)
}

/// The document column in device pixels (x0, y0, x1, y1): right of the sidebar, below the
/// floating toolbar, above the status bar.
pub(crate) fn document_area(r: &Raster) -> (usize, usize, usize, usize) {
    let (w, h) = r.size();
    (w / 2, 170, w - 40, h - 70)
}

/// Ink of each pixel row of the document column: distance of every pixel's brightness from the
/// row's median (the page background, light or dark theme alike).
fn row_ink(r: &Raster) -> Vec<f32> {
    let (x0, y0, x1, y1) = document_area(r);
    let luma = |p: [f32; 4]| 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2];
    (y0..y1)
        .map(|y| {
            let mut row: Vec<f32> = (x0..x1).map(|x| luma(r.pixel(x, y))).collect();
            let line = row.clone();
            row.sort_by(f32::total_cmp);
            let paper = row[row.len() / 2];
            line.iter().map(|l| (l - paper).abs()).sum()
        })
        .collect()
}

/// A run of inked rows: a line of text (or a rule).
#[derive(Clone, Copy, Debug)]
struct Band {
    top: usize,
    bottom: usize,
    ink: f32,
}

/// Bands of rows whose ink exceeds a pixel's worth, merging gaps of up to two rows.
fn bands(ink: &[f32]) -> Vec<Band> {
    let mut out: Vec<Band> = Vec::new();
    for (y, v) in ink.iter().enumerate() {
        if *v < 1.0 {
            continue;
        }
        match out.last_mut() {
            Some(b) if y <= b.bottom + 3 => {
                b.bottom = y + 1;
                b.ink += v;
            }
            _ => out.push(Band {
                top: y,
                bottom: y + 1,
                ink: *v,
            }),
        }
    }
    out
}

pub(crate) fn out_dir() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("text_shots");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// `doc` drawn as `setup` says, saved as `name` in [`out_dir`].
pub(crate) fn render_doc(setup: ShotSetup, doc: &str, name: &str) -> (Raster, Harness<'static, MarkiseApp>) {
    let textures = Textures::default();
    let dir = tempfile::tempdir().unwrap();
    let h = app(setup, doc, &textures, &dir);
    let r = shot(&h, &textures);
    save_png(&r, &out_dir().join(name));
    (r, h)
}

#[test]
fn document_lines_are_drawn_through_the_glyph_atlas_t3() {
    let setup = ShotSetup { system_fonts: false };
    let (shot, h) = render_doc(setup, DOC, "document.png");
    let stats = h.state().glyph_atlas_stats();
    assert!(stats.glyphs > 20 && stats.mono_pages >= 1, "{stats:?}");
    let lines = bands(&row_ink(&shot));
    let report = format!("{lines:?}");
    // the fixture in the measured strip (right half of the column, bundled fonts, 2×): the
    // title's two rows, its rule, five rows of the wrapped paragraph, the "Duties" heading,
    // its rule, then the first three list rows (the rest is below the strip)
    assert_eq!(lines.len(), 13, "lines drawn:\n{report}");
    let rules: Vec<usize> = (0..lines.len())
        .filter(|&i| lines[i].bottom - lines[i].top <= 3)
        .collect();
    assert_eq!(rules, [2, 9], "rules under the headings:\n{report}");
    // the paragraph's rows follow the theme's line pitch: their mean distance within a pixel
    // of `line_px` (a row may sit a few pixels off by its ink: ascenders, descenders)
    let pitch = h.state().theme().line_px() * PPP;
    let centre = |b: &Band| (b.top + b.bottom) as f32 * 0.5;
    let para = &lines[3..8];
    let mean = (centre(&para[4]) - centre(&para[0])) / 4.0;
    assert!(
        (mean - pitch).abs() <= PPP,
        "paragraph pitch {mean} vs {pitch}:\n{report}"
    );
    for w in para.windows(2) {
        let d = centre(&w[1]) - centre(&w[0]);
        assert!((d - pitch).abs() <= 4.0 * PPP, "row pitch {d} vs {pitch}:\n{report}");
    }
    // text lines have ink; a band two or three pixels high is a rule (under a heading)
    for l in lines.iter().filter(|l| l.bottom - l.top > 3) {
        assert!(l.ink > 20.0, "a line with hardly any ink {l:?}:\n{report}");
    }
}
