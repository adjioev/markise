//! ADR 0005 T3: painted glyphs agree with the shaped geometry (baseline, advance, synthesis,
//! coverage curve), and the atlas stays bounded (eviction, regeneration, trimming, uploads).

use egui::epaint::FontColorTransferFunction as Transfer;
use markise_text::testing::TestFont;
use markise_text::{Family, FontStore, GlyphRun, Slope, StyledText, TextEngine, TextStyle};

use super::atlas::{AtlasLimits, GlyphAtlas, PAGE_SIZE};
use super::raster::{GlyphBitmap, RasterLook, Rasterizer, is_color_face, is_color_glyph};

/// Rectangle glyphs: x from 50 to advance − 50 font units, y from 0 to 700 (em 1000).
fn rect_font() -> TestFont {
    TestFont::new("Atlas Rect").with_range('a', 'z', 1000)
}

/// Glyph runs of `text` in the rectangle font at `size` pixels (scale 1).
fn runs(text: &str, size: f32, weight: f32, slope: Slope) -> Vec<GlyphRun> {
    let font = rect_font();
    let mut store = FontStore::new();
    store.register_system_family(&font.family, font.build(), 100.0, 400.0);
    let style = TextStyle {
        families: vec![Family::named(&font.family)],
        size,
        weight,
        slope,
        ..TextStyle::default()
    };
    TextEngine::new(store)
        .layout(&StyledText::plain(text, style), None, 1.0)
        .glyph_runs()
}

fn single_run(text: &str, size: f32, weight: f32, slope: Slope) -> GlyphRun {
    let mut all = runs(text, size, weight, slope);
    assert_eq!(all.len(), 1, "{all:?}");
    all.remove(0)
}

fn raster(run: &GlyphRun, bin: u8, look: RasterLook) -> GlyphBitmap {
    let gid = run.glyphs[0].id;
    Rasterizer::default()
        .rasterize(run, gid, bin, false, look)
        .expect("ink")
}

fn plain_look() -> RasterLook {
    RasterLook {
        hinting: false,
        transfer: Transfer::Off,
        monochrome_color: false,
    }
}

/// First inked column of a bitmap row (alpha bitmap).
fn first_ink(b: &GlyphBitmap, row: usize) -> usize {
    let line = &b.pixels[row * b.width..(row + 1) * b.width];
    line.iter().position(|a| *a > 127).expect("ink in row")
}

#[test]
fn rect_glyph_sits_on_the_baseline_with_its_outline_size_t3() {
    let run = single_run("a", 100.0, 400.0, Slope::Normal);
    assert!(!run.embolden && run.skew.is_none());
    let b = raster(&run, 0, plain_look());
    // outline 50..950 × 0..700 units at 100 px / 1000 units
    assert!((b.left - 5.0).abs() <= 1.0, "left {}", b.left);
    assert!((b.width as f32 - 90.0).abs() <= 1.0, "width {}", b.width);
    assert!((b.top + 70.0).abs() <= 1.0, "top {}", b.top);
    assert!(
        (b.top + b.height as f32).abs() <= 1.0,
        "bottom {} must be the baseline",
        b.top + b.height as f32
    );
    // the same size the layout used: the advance is the shaped one
    assert!((run.glyphs[0].advance - 100.0).abs() < 0.01);
}

#[test]
fn synthetic_oblique_leans_right_t3() {
    let run = single_run("a", 100.0, 400.0, Slope::Italic);
    assert!(run.skew.is_some_and(|s| s > 0.0), "{:?}", run.skew);
    let b = raster(&run, 0, plain_look());
    let (top, bottom) = (first_ink(&b, 1), first_ink(&b, b.height - 2));
    assert!(top > bottom + 10, "top row starts at {top}, bottom row at {bottom}");
    assert!((b.top + b.height as f32).abs() <= 1.0, "still on the baseline");
}

#[test]
fn synthetic_bold_widens_the_outline_t3() {
    let regular = raster(&single_run("a", 100.0, 400.0, Slope::Normal), 0, plain_look());
    let run = single_run("a", 100.0, 700.0, Slope::Normal);
    assert!(run.embolden, "a regular-only face asked for 700 is emboldened");
    let bold = raster(&run, 0, plain_look());
    // 1/48 em per side; one more pixel each side for the partly covered edge
    let expected = regular.width as f32 + 2.0 * (100.0 / 48.0);
    assert!(
        (bold.width as f32 - expected).abs() <= 2.0,
        "bold {} vs {expected}",
        bold.width
    );
    assert!(
        (bold.top + bold.height as f32).abs() <= 3.0,
        "grows around the outline, not off the baseline"
    );
}

#[test]
fn coverage_curve_follows_the_text_options_t3() {
    let run = single_run("a", 20.0, 400.0, Slope::Normal);
    // bin 2: the vertical edges fall between pixels, so there is partial coverage
    let off = raster(&run, 2, plain_look());
    let dark = raster(
        &run,
        2,
        RasterLook {
            hinting: false,
            transfer: Transfer::TwoCoverageMinusCoverageSq,
            monochrome_color: false,
        },
    );
    let ink = |b: &GlyphBitmap| b.pixels.iter().map(|a| *a as u32).sum::<u32>();
    assert_eq!((off.width, off.height), (dark.width, dark.height));
    assert!(ink(&dark) > ink(&off), "dark {} off {}", ink(&dark), ink(&off));
    assert_eq!(off.pixels.iter().max(), Some(&255));
    assert_eq!(dark.pixels.iter().max(), Some(&255));
}

/// One page holds six 180×140 glyphs (200 px rectangles): 2 per shelf, 3 shelves.
fn big_runs() -> Vec<GlyphRun> {
    runs("abcdefghijkl", 200.0, 400.0, Slope::Normal)
}

/// Draws the glyphs of `chars` (indices into the run) in pass `pass`.
fn draw(atlas: &mut GlyphAtlas, run: &GlyphRun, pass: u64, chars: std::ops::Range<usize>) {
    atlas.begin(pass, plain_look());
    for g in &run.glyphs[chars] {
        assert!(atlas.glyph(run, g.id, g.x).is_some());
    }
}

fn one_page() -> GlyphAtlas {
    GlyphAtlas::with_limits(AtlasLimits {
        mono_pages: 1,
        color_pages: 1,
    })
}

#[test]
fn full_atlas_reuses_the_least_recently_used_page_and_regenerates_t3() {
    let runs = big_runs();
    let run = &runs[0];
    let mut atlas = one_page();
    draw(&mut atlas, run, 1, 0..6);
    let first = atlas.glyph(run, run.glyphs[0].id, run.glyphs[0].x).unwrap();
    let first_pixels = atlas.entry_pixels(&first);
    assert_eq!(atlas.stats().mono_pages, 1);
    assert_eq!(atlas.stats().rasterised, 6);
    // pass 2 needs a seventh glyph: the page (not drawn from in pass 2) is cleared and reused
    draw(&mut atlas, run, 2, 6..7);
    let s = atlas.stats();
    assert_eq!((s.mono_pages, s.evicted_pages, s.glyphs), (1, 1, 1), "{s:?}");
    // pass 3: the evicted glyph comes back, rasterised again, with identical pixels
    draw(&mut atlas, run, 3, 0..1);
    let again = atlas.glyph(run, run.glyphs[0].id, run.glyphs[0].x).unwrap();
    assert_eq!(atlas.stats().rasterised, 8);
    assert_eq!(atlas.entry_pixels(&again), first_pixels);
}

#[test]
fn atlas_grows_past_the_limit_within_a_pass_and_trims_afterwards_t3() {
    let runs = big_runs();
    let run = &runs[0];
    let mut atlas = one_page();
    // one pass draws twelve glyphs: every page is in use, so a second page is added
    draw(&mut atlas, run, 1, 0..12);
    assert_eq!(atlas.stats().mono_pages, 2);
    // pass 2 draws from the first page only; pass 3 drops the page pass 2 did not use
    draw(&mut atlas, run, 2, 0..1);
    assert_eq!(
        atlas.stats().mono_pages,
        2,
        "kept while the previous pass may still use it"
    );
    draw(&mut atlas, run, 3, 0..1);
    let s = atlas.stats();
    assert_eq!((s.mono_pages, s.glyphs, s.evicted_pages), (1, 6, 1), "{s:?}");
    assert_eq!(s.cpu_bytes, PAGE_SIZE * PAGE_SIZE, "one alpha page");
}

#[test]
fn a_new_look_empties_the_atlas_t3() {
    let runs = big_runs();
    let mut atlas = GlyphAtlas::default();
    draw(&mut atlas, &runs[0], 1, 0..3);
    let resets = atlas.stats().resets;
    let dark = RasterLook {
        hinting: false,
        transfer: Transfer::TwoCoverageMinusCoverageSq,
        monochrome_color: false,
    };
    atlas.begin(2, dark);
    let s = atlas.stats();
    assert_eq!((s.glyphs, s.mono_pages, s.resets), (0, 0, resets + 1), "{s:?}");
}

#[test]
fn uploads_send_the_page_once_then_dirty_regions_t3() {
    let ctx = egui::Context::default();
    let runs = big_runs();
    let run = &runs[0];
    let mut atlas = GlyphAtlas::default();
    draw(&mut atlas, run, 1, 0..2);
    let textures = atlas.upload(&ctx);
    assert_eq!(textures.iter().flatten().count(), 1);
    let whole = (PAGE_SIZE * PAGE_SIZE * 4) as u64;
    assert_eq!(atlas.stats().uploaded_bytes, whole);
    // nothing new: nothing sent
    atlas.upload(&ctx);
    assert_eq!(atlas.stats().uploaded_bytes, whole);
    // one more glyph: only its cell
    draw(&mut atlas, run, 2, 2..3);
    atlas.upload(&ctx);
    let delta = atlas.stats().uploaded_bytes - whole;
    assert!(delta > 0 && delta <= 181 * 141 * 4, "{delta}");
    assert_eq!(atlas.stats().gpu_bytes, PAGE_SIZE * PAGE_SIZE * 4);
}

#[test]
fn a_glyph_larger_than_a_page_evicts_nothing_t3() {
    let runs = big_runs();
    let mut atlas = one_page();
    draw(&mut atlas, &runs[0], 1, 0..6);
    // 600 px: beyond the largest drawn size (a 512 px page)
    let huge = single_run("a", 600.0, 400.0, Slope::Normal);
    atlas.begin(2, plain_look());
    assert!(atlas.glyph(&huge, huge.glyphs[0].id, 0.0).is_none());
    let s = atlas.stats();
    assert_eq!((s.glyphs, s.evicted_pages), (6, 0), "{s:?}");
}

#[test]
fn large_glyphs_are_not_clipped_t3() {
    let run = single_run("a", 400.0, 400.0, Slope::Normal);
    let b = raster(&run, 0, plain_look());
    // outline 50..950 × 0..700 units at 400 px
    assert!((b.width as f32 - 360.0).abs() <= 1.0, "width {}", b.width);
    assert!((b.height as f32 - 280.0).abs() <= 1.0, "height {}", b.height);
}

/// Glyph runs of 😀 in a synthetic face whose glyph is a rectangle painted by a COLRv1
/// red → blue gradient (`broken`: a malformed paint graph), at 64 px.
fn colr_runs(broken: bool) -> Vec<GlyphRun> {
    let font = TestFont::new("Colr One")
        .with_chars("\u{1F600}", 1000)
        .with_colr_v1('\u{1F600}', broken);
    let mut store = FontStore::new();
    store.register_system_family(&font.family, font.build(), 100.0, 400.0);
    let style = TextStyle {
        families: vec![Family::named(&font.family)],
        size: 64.0,
        ..TextStyle::default()
    };
    TextEngine::new(store)
        .layout(&StyledText::plain("\u{1F600}", style), None, 1.0)
        .glyph_runs()
}

/// Sums of red and blue over the left and right quarters of a colour bitmap.
fn quarter_red_blue(b: &GlyphBitmap) -> ([u32; 2], [u32; 2]) {
    let (mut left, mut right) = ([0u32; 2], [0u32; 2]);
    for y in 0..b.height {
        for x in 0..b.width {
            let px = &b.pixels[4 * (y * b.width + x)..][..4];
            let side = if x < b.width / 4 {
                &mut left
            } else if x >= 3 * b.width / 4 {
                &mut right
            } else {
                continue;
            };
            side[0] += px[0] as u32;
            side[1] += px[2] as u32;
        }
    }
    (left, right)
}

fn alpha_ink(b: &GlyphBitmap) -> u32 {
    b.pixels.iter().map(|a| *a as u32).sum()
}

/// R11 / ADR 0005 T5: a COLRv1 paint graph is drawn in colour through vello_cpu.
#[test]
fn a_colrv1_glyph_is_drawn_in_colour_t5() {
    let runs = colr_runs(false);
    let (run, gid) = (&runs[0], runs[0].glyphs[0].id);
    assert!(is_color_face(run) && is_color_glyph(run, gid));
    let b = Rasterizer::default()
        .rasterize(run, gid, 0, true, plain_look())
        .expect("ink");
    assert!(b.color);
    let (left, right) = quarter_red_blue(&b);
    assert!(
        left[0] > left[1] && right[1] > right[0],
        "red → blue: {left:?} {right:?}"
    );
}

/// `monocolorEmoji`: a colour glyph with an outline is drawn as that outline, in coverage.
#[test]
fn monocolor_emoji_draws_the_plain_outline_t5() {
    let runs = colr_runs(false);
    let (run, gid) = (&runs[0], runs[0].glyphs[0].id);
    let look = RasterLook {
        monochrome_color: true,
        ..plain_look()
    };
    let mono = Rasterizer::default().rasterize(run, gid, 0, true, look).expect("ink");
    let colour = Rasterizer::default()
        .rasterize(run, gid, 0, true, plain_look())
        .expect("ink");
    assert!(!mono.color && alpha_ink(&mono) > 0);
    assert!(mono.width.abs_diff(colour.width) <= 1 && mono.height.abs_diff(colour.height) <= 1);
}

/// A paint graph vello_cpu cannot draw falls back to the glyph's plain outline (§3).
#[test]
fn an_undrawable_colour_glyph_falls_back_to_its_outline_t5() {
    let runs = colr_runs(true);
    let (run, gid) = (&runs[0], runs[0].glyphs[0].id);
    assert!(is_color_glyph(run, gid));
    let b = Rasterizer::default()
        .rasterize(run, gid, 0, true, plain_look())
        .expect("the outline");
    assert!(!b.color && alpha_ink(&b) > 0);
}

/// ADR 0005 T9: a block's run background goes under its glyphs and its underline over them
/// (Source mode tokens and IME preedits rely on these since the epaint path is gone).
#[test]
fn run_decorations_are_painted_around_the_glyph_meshes_t9() {
    use markise_layout::{FontRole, StyledText, TextShaper, TextStyle};
    let mut sh = markise_layout::testing::parley();
    let mut st = TextStyle::new(16.0, 24.0, FontRole::Mono, egui::Color32::BLACK);
    st.background = egui::Color32::YELLOW;
    st.underline = true;
    let block = sh.shape(&StyledText::single("marked", st), None);
    let block = markise_layout::testing::parley_block(block.as_ref());
    let ctx = egui::Context::default();
    let mut atlas = GlyphAtlas::default();
    let mut out = ctx.run_ui(Default::default(), |ui| {
        let painter = ui.painter().clone();
        super::paint_block(&mut atlas, ui.ctx(), &painter, block, egui::pos2(10.0, 10.0), false);
    });
    out.textures_delta.clear(); // headless: no renderer
    let kinds: Vec<&str> = out
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::Shape::Rect(r) if r.fill == egui::Color32::YELLOW => Some("fill"),
            egui::Shape::Mesh(_) => Some("glyphs"),
            egui::Shape::LineSegment { .. } => Some("line"),
            _ => None,
        })
        .collect();
    assert_eq!(kinds, ["fill", "glyphs", "line"], "{kinds:?}");
}
