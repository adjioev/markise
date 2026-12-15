//! Painting one shaped parley block through the glyph atlas: atlas entries become textured
//! quads, one mesh per atlas page.
//!
//! This file, `atlas.rs` and `raster.rs` use no other module of this crate: the wasm smoke
//! (`apps/markise-wasm-smoke`, ADR 0005 T6) compiles these three files unchanged for the browser,
//! where this crate does not build.

use egui::{Color32, Mesh, Pos2, Rect, Shape, Stroke, TextureId, pos2, vec2};
use markise_layout::text::{Decoration, ParleyBlock};

use super::atlas::{Entry, GlyphAtlas, PAGE_SIZE};
use super::raster::RasterLook;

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

/// Paints `block` with its anchor at `origin` (points) through `atlas`: run backgrounds, then
/// glyphs, then underlines and strikethroughs.
pub fn paint_block(
    atlas: &mut GlyphAtlas,
    ctx: &egui::Context,
    painter: &egui::Painter,
    block: &ParleyBlock,
    origin: Pos2,
    monocolor_emoji: bool,
) {
    paint_backgrounds(painter, block, origin);
    paint_foreground(atlas, ctx, painter, block, origin, monocolor_emoji);
}

/// Only the run backgrounds of `block` (inline code and mark tokens): for a caller that paints
/// highlights (selection, find matches) between them and the glyphs.
pub fn paint_backgrounds(painter: &egui::Painter, block: &ParleyBlock, origin: Pos2) {
    paint_decorations(painter, block.decorations(), snapped(block, origin), true);
}

/// The glyphs of `block`, then its underlines and strikethroughs (no backgrounds).
pub fn paint_foreground(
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
    let anchor = pos2(ox / ppp, oy / ppp);
    let textures = atlas.upload(ctx);
    for mesh in page_meshes(&quads, &textures, ppp) {
        painter.add(Shape::mesh(mesh));
    }
    paint_decorations(painter, block.decorations(), anchor, false);
}

/// `origin` on the device pixel grid of `block`'s scale (points).
fn snapped(block: &ParleyBlock, origin: Pos2) -> Pos2 {
    let ppp = block.scale();
    // as `paint_foreground` places the glyphs
    pos2((origin.x * ppp).round() / ppp, (origin.y * ppp).round() / ppp)
}

/// The backgrounds (`fills`) or the lines of a block's run decorations, anchored at `anchor`.
fn paint_decorations(painter: &egui::Painter, decorations: &[Decoration], anchor: Pos2, fills: bool) {
    let off = anchor.to_vec2();
    for d in decorations.iter().filter(|d| d.is_fill() == fills) {
        match *d {
            Decoration::Fill { rect, color } => {
                painter.rect_filled(rect.translate(off), 0.0, color);
            }
            Decoration::Line {
                x0,
                x1,
                y,
                width,
                color,
            } => {
                let (a, b) = (anchor + vec2(x0, y), anchor + vec2(x1, y));
                painter.line_segment([a, b], Stroke::new(width, color));
            }
        }
    }
}
