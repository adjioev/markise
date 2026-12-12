//! ADR 0005 T5 platform gate (§5): on the OS this runs on, the parley path finds the platform's
//! colour emoji face and CJK fallback face, shapes emoji sequences (ZWJ family, flag) as single
//! glyphs, draws them in colour — and in the text colour with `monocolorEmoji` — and the real app
//! paints a screenshot with colour emoji and CJK text.
//!
//! CI runs it on macOS (Apple Color Emoji, sbix; Hiragino Sans GB), Windows (Segoe UI Emoji,
//! COLR; Microsoft YaHei) and Linux (Noto Color Emoji, Noto Sans CJK, installed by the job) and
//! uploads the screenshots: `MARKISE_GATE_OUT=<dir>` copies them there. A platform font that is
//! not installed is reported and its checks are skipped, unless `MARKISE_GATE_REQUIRE=1`.

use std::path::PathBuf;

use markise_layout::block::FontSet;
use markise_layout::text::{FontRole, ParleyBlock, ParleyFontPlan, StyledText, TextStyle};
use markise_layout::{TextBlock, TextShaper};
use markise_text::GlyphRun;
use markise_ui_egui::TextBackend;
use markise_ui_egui::fonts::{DefaultFaces, definitions_with, load_defaults};
use markise_ui_egui::text_paint::ParleyText;
use markise_ui_egui::text_paint::raster::{RasterLook, Rasterizer, is_color_glyph};
use skrifa::raw::TableProvider;
use skrifa::{MetadataProvider, string::StringId};

use crate::text_shots::raster::Raster;
use crate::text_shots::{ShotSetup, document_area, out_dir, render_doc};

/// Emoji sequences: a face, a ZWJ family, a flag, and a newer emoji (Unicode 11) egui's bundled
/// emoji font lacks.
const EMOJI: [&str; 4] = ["😀", "👨‍👩‍👧", "🇺🇦", "🧪"];
const CJK: &str = "中文汉字 日本語のかな";
const GATE_DOC: &str = "# Emoji and CJK\n\nSmile 😀, family 👨‍👩‍👧, flag 🇺🇦, test tube 🧪.\n\n\
中文汉字 · 日本語のかな\n\n| Emoji | CJK |\n|---|---|\n| 🧪 | 汉字 |\n";
const PPP: f32 = 2.0;

/// What this OS should provide (family name prefixes, colour table kinds).
struct Expect {
    os: &'static str,
    emoji: &'static str,
    emoji_tables: &'static [&'static str],
    /// Sequences of [`EMOJI`] the platform face draws as one glyph (Segoe UI Emoji has no flag
    /// glyphs: Windows shows a flag as its two letters).
    one_glyph: &'static [&'static str],
    cjk: &'static [&'static str],
}

fn expected() -> Expect {
    if cfg!(target_os = "macos") {
        Expect {
            os: "macos",
            emoji: "Apple Color Emoji",
            emoji_tables: &["sbix"],
            one_glyph: &EMOJI,
            cjk: &["Hiragino Sans GB", "Heiti", "STHeiti"],
        }
    } else if cfg!(target_os = "windows") {
        Expect {
            os: "windows",
            emoji: "Segoe UI Emoji",
            emoji_tables: &["COLRv0", "COLRv1"],
            one_glyph: &["😀", "🧪"],
            cjk: &["Microsoft YaHei", "SimSun"],
        }
    } else {
        Expect {
            os: "linux",
            emoji: "Noto Color Emoji",
            emoji_tables: &["CBDT", "COLRv1"],
            one_glyph: &EMOJI,
            cjk: &["Noto Sans CJK"],
        }
    }
}

fn require() -> bool {
    std::env::var("MARKISE_GATE_REQUIRE").is_ok_and(|v| v == "1")
}

/// Reports a missing platform font; `true` when its checks must be skipped.
fn missing(what: &str, face: &Option<(String, std::sync::Arc<egui::FontData>)>) -> bool {
    if face.is_some() {
        return false;
    }
    assert!(
        !require(),
        "platform gate: no {what} face installed (MARKISE_GATE_REQUIRE=1)"
    );
    eprintln!(
        "platform gate [{}]: SKIP {what} checks — no {what} face installed",
        expected().os
    );
    true
}

/// The family name (name ID 1) of a glyph run's face.
fn family(run: &GlyphRun) -> String {
    let Ok(font) = skrifa::FontRef::from_index(run.font.data(), run.font.index()) else {
        return "?".into();
    };
    let name = font.localized_strings(StringId::FAMILY_NAME).english_or_first();
    name.map_or("?".into(), |n| n.chars().collect())
}

/// The colour tables of a run's face: `sbix`, `CBDT`, `COLRv0`/`COLRv1`.
fn colour_tables(run: &GlyphRun) -> Vec<String> {
    let Ok(font) = skrifa::FontRef::from_index(run.font.data(), run.font.index()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if font.sbix().is_ok() {
        out.push("sbix".to_owned());
    }
    if font.cbdt().is_ok() {
        out.push("CBDT".to_owned());
    }
    if let Ok(colr) = font.colr() {
        out.push(format!("COLRv{}", colr.version()));
    }
    out
}

/// The parley text path over the platform's default faces (all fallbacks loaded).
fn parley(defaults: &DefaultFaces, monocolor: bool) -> ParleyText {
    let defs = definitions_with(defaults, &FontSet::default());
    let mut text = ParleyText::new(&defs, &ParleyFontPlan::default(), monocolor);
    text.shaper.set_scale(PPP);
    text
}

fn shape(text: &mut ParleyText, s: &str) -> std::sync::Arc<dyn TextBlock> {
    let style = TextStyle::new(16.0, 24.0, FontRole::Body, egui::Color32::BLACK);
    let block = text.shaper.shape(&StyledText::single(s, style), None);
    assert!(!text.shaper.lacks_glyphs(&*block), "missing glyphs in {s:?}");
    block
}

fn runs(block: &dyn TextBlock) -> Vec<GlyphRun> {
    block
        .as_any()
        .downcast_ref::<ParleyBlock>()
        .expect("parley")
        .glyph_runs()
        .to_vec()
}

/// Emoji: every sequence from the platform face with its colour tables, the sequences of
/// [`Expect::one_glyph`] as one glyph; every inked glyph drawn in colour, and in the text colour
/// (coverage) with `monocolorEmoji`. Returns the report line.
fn check_emoji(defaults: &DefaultFaces, want: &Expect) -> String {
    let mut text = parley(defaults, false);
    let mut counts = Vec::new();
    let mut face = String::new();
    for seq in EMOJI {
        let runs = runs(&*shape(&mut text, seq));
        let glyphs: usize = runs.iter().map(|r| r.glyphs.len()).sum();
        if want.one_glyph.contains(&seq) {
            assert_eq!(glyphs, 1, "{seq}: one glyph: {runs:?}");
        }
        // a sequence the face does not ligate may fall back to plain glyphs (Windows: a
        // flag's two letters): only the face is checked then
        let colour = want.one_glyph.contains(&seq);
        for r in &runs {
            face = check_emoji_run(r, want, colour);
        }
        counts.push(format!("{seq} {glyphs}"));
    }
    format!(
        "emoji face {face}: glyphs per sequence [{}], colour and monocolorEmoji OK",
        counts.join(", ")
    )
}

/// One run of an emoji sequence: the platform face and its colour tables; with `colour`, colour
/// and monochrome ink of every glyph.
fn check_emoji_run(run: &GlyphRun, want: &Expect, colour: bool) -> String {
    let (name, tables) = (family(run), colour_tables(run));
    assert!(name.starts_with(want.emoji), "emoji face {name:?}, want {}", want.emoji);
    assert!(
        tables.iter().any(|t| want.emoji_tables.contains(&t.as_str())),
        "{name}: colour tables {tables:?}, want one of {:?}",
        want.emoji_tables
    );
    let mut raster = Rasterizer::default();
    let mono_look = RasterLook {
        monochrome_color: true,
        ..RasterLook::default()
    };
    // zero-advance glyphs (a joiner left over in a sequence the face does not ligate) have no ink
    for g in run.glyphs.iter().filter(|g| colour && g.advance > 0.0) {
        assert!(
            is_color_glyph(run, g.id),
            "{name}: glyph {} is not a colour glyph",
            g.id
        );
        let c = raster
            .rasterize(run, g.id, 0, true, RasterLook::default())
            .expect("colour ink");
        assert!(c.color, "{name}: glyph {} not drawn in colour", g.id);
        let m = raster.rasterize(run, g.id, 0, true, mono_look).expect("monochrome ink");
        assert!(!m.color && m.pixels.iter().any(|a| *a > 0), "{name}: monocolorEmoji");
    }
    format!("{name:?} {tables:?}")
}

/// CJK: every run from the platform's CJK face, no missing glyph.
fn check_cjk(defaults: &DefaultFaces, want: &Expect) -> String {
    let mut text = parley(defaults, false);
    let block = shape(&mut text, CJK);
    let names: Vec<String> = runs(&*block)
        .iter()
        .filter(|r| !block.text()[r.text_range.clone()].trim().is_empty())
        .map(family)
        .collect();
    let ok = |n: &String| want.cjk.iter().any(|p| n.starts_with(p));
    assert!(
        !names.is_empty() && names.iter().all(ok),
        "CJK faces {names:?}, want {:?}",
        want.cjk
    );
    format!("CJK faces {names:?} OK")
}

/// Fallback checks on the shaping path, platform fonts only (no app).
#[test]
fn platform_emoji_and_cjk_faces_on_the_parley_path_t5() {
    let want = expected();
    let defaults = load_defaults(true);
    let mut report = Vec::new();
    if !missing("colour emoji", &defaults.emoji) {
        report.push(check_emoji(&defaults, &want));
    }
    if !missing("CJK", &defaults.cjk) {
        report.push(check_cjk(&defaults, &want));
    }
    eprintln!("platform gate [{}]: {}", want.os, report.join("; "));
}

/// Pixels of the document column that are clearly coloured (not grey text on paper).
fn colourful_pixels(r: &Raster) -> usize {
    let (x0, y0, x1, y1) = document_area(r);
    let mut n = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            let [red, green, blue, _] = r.pixel(x, y);
            let spread = red.max(green).max(blue) - red.min(green).min(blue);
            n += usize::from(spread > 0.35);
        }
    }
    n
}

fn copy_out(name: &str) {
    let Some(dir) = std::env::var_os("MARKISE_GATE_OUT").map(PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(out_dir().join(name), dir.join(name)).unwrap();
}

/// The real app on the parley path: a screenshot of colour emoji and CJK text (written to
/// `<target>/tmp/text_shots/gate-<os>.png`), colour glyphs in the atlas and on screen.
#[test]
fn platform_gate_screenshot_t5() {
    let want = expected();
    let name = format!("gate-{}.png", want.os);
    let setup = ShotSetup {
        backend: TextBackend::Parley,
        system_fonts: true,
    };
    let (shot, h) = render_doc(setup, GATE_DOC, &name);
    copy_out(&name);
    let stats = h.state().glyph_atlas_stats().expect("parley path");
    let colourful = colourful_pixels(&shot);
    eprintln!(
        "platform gate [{}]: screenshot {name}: {stats:?}, {colourful} colour pixels",
        want.os
    );
    if missing("colour emoji", &load_defaults(false).emoji) {
        return;
    }
    assert!(stats.color_pages >= 1, "no colour glyph drawn: {stats:?}");
    assert!(colourful > 400, "too few colour pixels: {colourful}");
}
