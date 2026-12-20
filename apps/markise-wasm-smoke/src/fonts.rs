//! Fonts from bytes and parley shaping as the app does it (ADR 0005 §4.6 "wasm"): no system
//! fonts and no files, only egui's bundled faces (compiled into the binary) and `@font-face`
//! faces handed over as bytes.

use std::sync::Arc;

use egui::{Color32, FontDefinitions};
use markise_layout::block::{FontSet, register_families};
use markise_layout::text::{
    FontRole, ParleyBlock, ParleyFontPlan, ParleyShaper, PlanEntry, StyledText, TextBlock, TextShaper, TextStyle,
};
use markise_text::{FaceRule, FaceSource, LoadPolicy, LoadedFace};

/// Body text size and line height in points.
const BODY_SIZE: f32 = 16.0;
const BODY_LINE: f32 = 22.0;

/// egui's bundled faces as the Markise font families (the app's chain without system fonts).
pub fn bundled_definitions() -> FontDefinitions {
    let mut defs = FontDefinitions::default();
    register_families(&mut defs, &FontSet::default());
    defs
}

/// A theme plan whose body and monospace stacks are one `@font-face` family loaded from `bytes`
/// (sfnt, WOFF or WOFF2), as a theme's font files arrive in the browser.
pub fn plan_from_bytes(family: &str, bytes: Vec<u8>) -> Result<ParleyFontPlan, String> {
    let rule = FaceRule::new(family, vec![FaceSource::Bytes(Arc::new(bytes))]);
    let face = LoadedFace::load(&rule, &LoadPolicy::default(), None).map_err(|e| e.to_string())?;
    let stack = vec![PlanEntry::Theme(family.to_owned())];
    Ok(ParleyFontPlan {
        faces: vec![face],
        body: stack.clone(),
        mono: stack,
        ..ParleyFontPlan::default()
    })
}

/// The parley shaper over the bundled faces with `plan` in front, at `scale` pixels per point.
pub fn shaper(plan: &ParleyFontPlan, scale: f32) -> ParleyShaper {
    let mut shaper = ParleyShaper::with_fonts(&bundled_definitions(), plan);
    shaper.set_scale(scale);
    shaper
}

/// Shapes `text` as one body paragraph, wrapped at `width` points (`None` = not wrapped).
pub fn shape_body(shaper: &mut ParleyShaper, text: &str, width: Option<f32>) -> Arc<dyn TextBlock> {
    let style = TextStyle::new(BODY_SIZE, BODY_LINE, FontRole::Body, Color32::BLACK);
    shaper.shape(&StyledText::single(text, style), width)
}

/// The parley block behind a block shaped by [`ParleyShaper`].
pub fn parley_block(block: &dyn TextBlock) -> &ParleyBlock {
    block
        .as_any()
        .downcast_ref::<ParleyBlock>()
        .expect("shaped by the parley shaper")
}

/// Number of glyphs of a parley block.
pub fn glyph_count(block: &ParleyBlock) -> usize {
    block.glyph_runs().iter().map(|r| r.glyphs.len()).sum()
}
