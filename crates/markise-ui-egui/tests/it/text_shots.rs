//! ADR 0005 T3: kittest screenshots of the real app per shaper. The same document (headings, a
//! wrapped paragraph with emphasis, lists and a quote) is drawn once through epaint galleys and
//! once through the parley path's glyph atlas, rasterised in software, and compared row by row:
//! both must draw the same text lines, each at the same distance from the previous one (within
//! a point), with a similar amount of ink. The PNGs are written to `<target>/tmp/text_shots/`
//! for a look by eye.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use egui::TextureId;
use egui_kittest::{Harness, TestRenderer};
use markise_ui_egui::{AppOptions, MarkiseApp, TextBackend};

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

/// How a screenshot is taken: text backend and whether the app may use system fonts (off:
/// egui's bundled fonts only, the same on every platform).
#[derive(Clone, Copy, Debug)]
pub(crate) struct ShotSetup {
    pub backend: TextBackend,
    pub system_fonts: bool,
}

/// The app with `doc` open, drawn as `setup` says, settled (the folder holds the document).
fn app(setup: ShotSetup, doc: &str, textures: &Textures, dir: &tempfile::TempDir) -> Harness<'static, MarkiseApp> {
    let path = dir.path().join("shots.md");
    std::fs::write(&path, doc).unwrap();
    let app = MarkiseApp::new(AppOptions {
        open: vec![path],
        text_backend: setup.backend,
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

impl Band {
    fn center(&self) -> f32 {
        (self.top + self.bottom) as f32 * 0.5
    }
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

fn render(backend: TextBackend) -> (Raster, Harness<'static, MarkiseApp>) {
    let setup = ShotSetup {
        backend,
        system_fonts: false,
    };
    render_doc(setup, DOC, &format!("{backend:?}.png").to_lowercase())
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
fn both_shapers_draw_the_same_lines_with_similar_ink_t3() {
    let (epaint, _) = render(TextBackend::Epaint);
    let (parley, h) = render(TextBackend::Parley);
    let stats = h.state().glyph_atlas_stats().expect("parley path");
    assert!(stats.glyphs > 20 && stats.mono_pages >= 1, "{stats:?}");
    let (a, b) = (bands(&row_ink(&epaint)), bands(&row_ink(&parley)));
    let report = format!("epaint {a:?}\nparley {b:?}");
    assert!(a.len() >= 10, "too few lines drawn:\n{report}");
    assert_eq!(a.len(), b.len(), "line count differs:\n{report}");
    // the first line within a point; then every line pitch (distance to the previous line)
    // within a point: a row that mixes fonts may be a pixel or two taller on the parley path,
    // whose line box follows CSS (the tallest ascent plus the tallest descent), and that offset
    // must not fail every later line
    assert!(
        (a[0].center() - b[0].center()).abs() <= PPP,
        "first line moved:\n{report}"
    );
    for i in 1..a.len() {
        let pitch = |bands: &[Band]| bands[i].center() - bands[i - 1].center();
        assert!(
            (pitch(&a) - pitch(&b)).abs() <= PPP,
            "line {i} pitch differs:\n{report}"
        );
    }
    for (x, y) in a.iter().zip(&b) {
        // ink within a third of the other path's
        let ratio = y.ink / x.ink;
        assert!(
            (0.75..=1.33).contains(&ratio),
            "ink ratio {ratio:.2} at {x:?} / {y:?}:\n{report}"
        );
    }
}
