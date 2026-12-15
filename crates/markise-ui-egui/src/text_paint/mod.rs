//! Painting of parley text blocks (ADR 0005 §3 option b, T3): glyph runs from `markise-text`
//! are rasterised with vello_cpu into a bounded glyph atlas ([`atlas`]) and drawn as textured
//! quads, one mesh per atlas page and text block.
//!
//! All document text is painted here since ADR 0005 T9 (window chrome keeps egui's own text).
//! Run backgrounds, underlines and strikethroughs of a block ([`ParleyBlock::decorations`]) are
//! painted with its glyphs. Still open (ADR 0005 §5): quad batching across blocks. Theme fonts
//! (T4) arrive as a [`ParleyFontPlan`] built on the theme worker; colour emoji (T5) are drawn in
//! colour unless the `monocolorEmoji` setting is on.

pub mod atlas;
pub mod paint;
pub mod raster;
#[cfg(test)]
mod tests;

use egui::Pos2;
use markise_layout::ParleyShaper;
use markise_layout::text::{ParleyBlock, ParleyFontPlan};

pub use atlas::{AtlasLimits, AtlasStats, Entry, GlyphAtlas, PAGE_SIZE};
pub use paint::{paint_backgrounds, paint_block, paint_foreground};
pub use raster::RasterLook;

/// The document text of the viewer: parley shaper plus glyph atlas.
pub struct ParleyText {
    pub shaper: ParleyShaper,
    pub atlas: GlyphAtlas,
    /// Setting `monocolorEmoji`: emoji in the text colour (see [`crate::fonts::for_parley`]).
    pub monocolor_emoji: bool,
}

impl ParleyText {
    /// Bundled fonts only (no file access): the shaper until the first fonts are installed.
    pub fn bundled() -> Self {
        Self::new(&crate::fonts::definitions(false), &ParleyFontPlan::default(), false)
    }

    /// The theme's fonts (`plan`) in front of the faces of `defs`.
    pub fn new(defs: &egui::FontDefinitions, plan: &ParleyFontPlan, monocolor_emoji: bool) -> Self {
        let defs = crate::fonts::for_parley(defs, monocolor_emoji);
        ParleyText {
            shaper: ParleyShaper::with_fonts(&defs, plan),
            atlas: GlyphAtlas::default(),
            monocolor_emoji,
        }
    }

    /// Fonts changed (theme, or the emoji setting): new font store; old atlas entries are keyed
    /// by blob ids that will no longer occur, so the atlas is emptied too.
    pub fn set_fonts(&mut self, defs: &egui::FontDefinitions, plan: &ParleyFontPlan, monocolor_emoji: bool) {
        self.monocolor_emoji = monocolor_emoji;
        self.shaper
            .set_fonts(&crate::fonts::for_parley(defs, monocolor_emoji), plan);
        self.atlas.reset();
    }

    /// Paints `block` with its anchor at `origin` (points).
    pub fn paint(&mut self, ctx: &egui::Context, painter: &egui::Painter, block: &ParleyBlock, origin: Pos2) {
        paint_block(&mut self.atlas, ctx, painter, block, origin, self.monocolor_emoji);
    }

    /// [`ParleyText::paint`] without the run backgrounds (painted before with
    /// [`paint_backgrounds`], under the caller's highlights).
    pub fn paint_foreground(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        block: &ParleyBlock,
        origin: Pos2,
    ) {
        paint_foreground(&mut self.atlas, ctx, painter, block, origin, self.monocolor_emoji);
    }
}
