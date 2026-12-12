//! Painting of parley text blocks (ADR 0005 §3 option b, T3): glyph runs from `markise-text`
//! are rasterised with vello_cpu into a bounded glyph atlas ([`atlas`]) and drawn as textured
//! quads, one mesh per atlas page and text block.
//!
//! Only used behind the developer switch (`MARKISE_TEXT=parley`, [`TextBackend::Parley`]); the
//! default epaint path never touches this module. Still open (ADR 0005 §5): quad batching
//! across blocks. Theme fonts (T4) arrive as a [`ParleyFontPlan`] built on the theme worker;
//! colour emoji (T5) are drawn in colour unless the `monocolorEmoji` setting is on.

pub mod atlas;
pub mod raster;
#[cfg(test)]
mod tests;

use egui::{Color32, Mesh, Pos2, Rect, Shape, TextureId, pos2};
use markise_layout::ParleyShaper;
use markise_layout::text::{ParleyBlock, ParleyFontPlan};

pub use atlas::{AtlasLimits, AtlasStats, Entry, GlyphAtlas, PAGE_SIZE};
pub use raster::RasterLook;

/// Which text backend lays out and paints document text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextBackend {
    /// epaint galleys (default; M1 rendering).
    #[default]
    Epaint,
    /// parley via `markise-text`, painted through the glyph atlas (developer switch).
    Parley,
}

impl TextBackend {
    /// `MARKISE_TEXT=parley` selects parley; anything else epaint.
    pub fn from_env() -> Self {
        match std::env::var("MARKISE_TEXT").as_deref() {
            Ok("parley") => TextBackend::Parley,
            _ => TextBackend::Epaint,
        }
    }
}

/// One glyph to draw: atlas page, screen rectangle and atlas rectangle (both pixels), tint.
#[derive(Clone, Copy, Debug)]
struct Quad {
    page: usize,
    screen: [f32; 4],
    uv: [u16; 4],
    tint: Color32,
}

impl Quad {
    /// The quad of an atlas entry whose glyph origin is at pixel (`x`, `y`).
    fn new(e: &Entry, x: f32, y: f32, text_color: Color32) -> Self {
        let x0 = x.floor() + e.left;
        let y0 = y + e.top;
        Quad {
            page: e.page,
            screen: [x0, y0, x0 + e.w as f32, y0 + e.h as f32],
            uv: [e.x, e.y, e.x + e.w, e.y + e.h],
            tint: if e.color { Color32::WHITE } else { text_color },
        }
    }

    /// Adds the quad to `mesh` (points, normalised texture coordinates).
    fn add_to(&self, mesh: &mut Mesh, ppp: f32) {
        let [x0, y0, x1, y1] = self.screen;
        let rect = Rect::from_min_max(pos2(x0 / ppp, y0 / ppp), pos2(x1 / ppp, y1 / ppp));
        let size = PAGE_SIZE as f32;
        let [u0, v0, u1, v1] = self.uv.map(|c| c as f32 / size);
        mesh.add_rect_with_uv(rect, Rect::from_min_max(pos2(u0, v0), pos2(u1, v1)), self.tint);
    }
}

/// The quads of `block` with its anchor at device pixel (`ox`, `oy`); rasterises misses.
fn block_quads(atlas: &mut GlyphAtlas, block: &ParleyBlock, ox: f32, oy: f32) -> Vec<Quad> {
    let mut quads = Vec::new();
    for run in block.glyph_runs() {
        let color = block.color(run.style);
        let dx = block.line_dx_px(run.line);
        let dy = block.run_dy_px(run);
        for g in &run.glyphs {
            let x = ox + dx + g.x;
            let y = (oy + dy + g.y).round();
            if let Some(e) = atlas.glyph(run, g.id, x) {
                quads.push(Quad::new(&e, x, y, color));
            }
        }
    }
    quads
}

/// One mesh per atlas page used by `quads`.
fn page_meshes(quads: &[Quad], textures: &[Option<TextureId>], ppp: f32) -> Vec<Mesh> {
    let mut meshes: Vec<Option<Mesh>> = vec![None; textures.len()];
    for q in quads {
        let Some(Some(texture)) = textures.get(q.page) else {
            continue;
        };
        let mesh = meshes[q.page].get_or_insert_with(|| Mesh::with_texture(*texture));
        q.add_to(mesh, ppp);
    }
    meshes.into_iter().flatten().collect()
}

/// Paints `block` with its anchor at `origin` (points) through `atlas`.
pub fn paint_block(
    atlas: &mut GlyphAtlas,
    ctx: &egui::Context,
    painter: &egui::Painter,
    block: &ParleyBlock,
    origin: Pos2,
    monocolor_emoji: bool,
) {
    let mut look = RasterLook::from_text_options(&ctx.global_style().visuals.text_options);
    look.monochrome_color = monocolor_emoji;
    atlas.begin(ctx.cumulative_pass_nr(), look);
    let ppp = block.scale();
    let (ox, oy) = ((origin.x * ppp).round(), (origin.y * ppp).round());
    let quads = block_quads(atlas, block, ox, oy);
    let textures = atlas.upload(ctx);
    for mesh in page_meshes(&quads, &textures, ppp) {
        painter.add(Shape::mesh(mesh));
    }
}

/// The parley backend of the viewer: shaper plus glyph atlas.
pub struct ParleyText {
    pub shaper: ParleyShaper,
    pub atlas: GlyphAtlas,
    /// Setting `monocolorEmoji`: emoji in the text colour (see [`crate::fonts::for_parley`]).
    pub monocolor_emoji: bool,
}

impl ParleyText {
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
}
