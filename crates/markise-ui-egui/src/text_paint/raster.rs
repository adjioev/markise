//! Rasterisation of one glyph for the atlas (ADR 0005 §3 option b) with vello_cpu.
//!
//! The painted glyph must agree with the geometry parley measured, so everything that shapes the
//! outline comes from the glyph run: the font blob and its collection index, the size in pixels
//! (layout scale included), the normalised variation coordinates and the synthesis (embolden and
//! skew). How coverage becomes alpha, and whether outlines are hinted, follows egui's
//! [`TextOptions`] of the current theme, so both text paths render with the same look
//! (`text_look.rs`, issue #172).
//!
//! Colour glyphs (COLRv0/v1, sbix, CBDT; ADR 0005 §3 and T5) are drawn by vello_cpu in colour.
//! When that draws nothing (a paint graph vello_cpu cannot draw, a malformed table) the glyph's
//! plain outline is drawn instead, if it has one. With `monocolorEmoji`
//! ([`RasterLook::monochrome_color`]) colour glyphs become monochrome: the plain outline when
//! the glyph has one, else the coverage of its colour image, both tinted in the text colour.

use egui::epaint::FontColorTransferFunction as Transfer;
use egui::epaint::text::TextOptions;
use markise_text::GlyphRun;
use skrifa::MetadataProvider;
use skrifa::raw::TableProvider;
use vello_cpu::kurbo::{Affine, BezPath, Diagonal2};
use vello_cpu::{Pixmap, RenderContext, Resources};

/// Horizontal subpixel positions a glyph is rasterised at.
pub const SUBPIXEL_BINS: u32 = 4;

/// Synthetic bold widens each side of an outline by this fraction of the em (one 24th of an em in
/// total, a common choice for faux bold).
const EMBOLDEN_PER_SIDE_EM: f64 = 1.0 / 48.0;

/// Largest font size drawn (pixels): its em box fills an atlas page; larger glyphs would not fit
/// one and are skipped.
pub const MAX_GLYPH_PX: f32 = super::atlas::PAGE_SIZE as f32;

/// How outlines become pixels: taken from egui's text options of the current theme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RasterLook {
    pub hinting: bool,
    pub transfer: Transfer,
    /// Draw colour glyphs as monochrome glyphs in the text colour (setting `monocolorEmoji`).
    pub monochrome_color: bool,
}

impl RasterLook {
    pub fn from_text_options(options: &TextOptions) -> Self {
        RasterLook {
            hinting: options.font_hinting,
            transfer: options.color_transfer_function,
            monochrome_color: false,
        }
    }
}

impl Default for RasterLook {
    fn default() -> Self {
        Self::from_text_options(&TextOptions::default())
    }
}

/// A rasterised glyph, cropped to its ink.
#[derive(Clone, Debug, PartialEq)]
pub struct GlyphBitmap {
    pub width: usize,
    pub height: usize,
    /// Offset of the bitmap's top-left pixel from the glyph origin on the baseline (pixels).
    pub left: f32,
    pub top: f32,
    pub color: bool,
    /// Colour glyphs: premultiplied RGBA. Monochrome glyphs: one alpha byte per pixel.
    pub pixels: Vec<u8>,
}

/// The subpixel bin of a glyph origin at pixel x `x`.
pub fn subpixel_bin(x: f32) -> u8 {
    let fraction = (x.fract() + 1.0).fract();
    (fraction * SUBPIXEL_BINS as f32) as u8 % SUBPIXEL_BINS as u8
}

/// Whether glyph `gid` of the run's face is drawn in colour (COLR, sbix or CBDT).
pub fn is_color_glyph(run: &GlyphRun, gid: u32) -> bool {
    let Ok(font) = skrifa::FontRef::from_index(run.font.data(), run.font.index()) else {
        return false;
    };
    let glyph = skrifa::GlyphId::new(gid);
    let size = skrifa::instance::Size::new(run.size);
    font.color_glyphs().get(glyph).is_some() || font.bitmap_strikes().glyph_for_size(size, glyph).is_some()
}

/// Whether the run's face has colour tables at all (cheap pre-check per face).
pub fn is_color_face(run: &GlyphRun) -> bool {
    skrifa::FontRef::from_index(run.font.data(), run.font.index())
        .is_ok_and(|f| f.colr().is_ok() || f.sbix().is_ok() || f.cbdt().is_ok())
}

/// The skew a synthetic oblique applies in y-down pixel space: points above the baseline
/// (negative y) move right.
pub fn synthetic_skew(degrees: f32) -> Affine {
    Affine::skew(-(degrees as f64).to_radians().tan(), 0.0)
}

/// Outline expansion of synthetic bold, per side. glifo expands unhinted outlines in font units
/// (they are cached at units-per-em and scaled when drawn), so the amount is in font units too;
/// emboldened glyphs are therefore never hinted (see [`Rasterizer::draw`]).
pub fn embolden_amount(run: &GlyphRun) -> f64 {
    let upem = skrifa::FontRef::from_index(run.font.data(), run.font.index())
        .ok()
        .and_then(|f| f.head().ok())
        .map_or(1000.0, |head| head.units_per_em() as f64);
    upem * EMBOLDEN_PER_SIDE_EM
}

/// Hinting applies only to plain outlines: glifo cannot hint skewed glyphs, and synthetic bold
/// is expanded in font units, which only unhinted outlines use.
fn hinted(run: &GlyphRun, look: RasterLook) -> bool {
    look.hinting && run.skew.is_none() && !run.embolden
}

/// Draws glyphs one at a time on a reusable vello_cpu context.
pub struct Rasterizer {
    ctx: RenderContext,
    res: Resources,
}

impl Default for Rasterizer {
    fn default() -> Self {
        Rasterizer {
            ctx: RenderContext::new(64, 64),
            res: Resources::new(),
        }
    }
}

/// Canvas geometry of one glyph: a square around the origin, big enough for the em box plus
/// skew and embolden.
struct Canvas {
    side: u16,
    origin_x: f32,
    origin_y: f32,
}

impl Canvas {
    fn for_run(run: &GlyphRun, bin: u8) -> Self {
        let px = run.size.max(1.0);
        // one em on every side of the origin's em box: room for skew, embolden and overhang
        let side = (3.0 * px).ceil().max(4.0) as u16;
        Canvas {
            side,
            origin_x: px + bin as f32 / SUBPIXEL_BINS as f32,
            origin_y: 2.0 * px,
        }
    }
}

/// Ink bounds (x0, y0, x1, y1, exclusive) of a premultiplied RGBA canvas, if any pixel is set.
fn ink_bounds(rgba: &[u8], side: usize) -> Option<(usize, usize, usize, usize)> {
    let (mut x0, mut y0, mut x1, mut y1) = (side, side, 0, 0);
    for y in 0..side {
        for x in 0..side {
            if rgba[4 * (y * side + x) + 3] != 0 {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x + 1);
                y1 = y1.max(y + 1);
            }
        }
    }
    (x1 > x0).then_some((x0, y0, x1, y1))
}

/// Alpha of one coverage byte after egui's transfer curve (same arithmetic as epaint's atlas).
fn transfer_alpha(transfer: Transfer, coverage: u8) -> u8 {
    transfer.color_from_coverage(coverage as f32 / 255.0).a()
}

/// Copies the inked rectangle out of the canvas: RGBA for colour glyphs, alpha for the rest.
fn crop(rgba: &[u8], side: usize, bounds: (usize, usize, usize, usize), color: bool, look: RasterLook) -> Vec<u8> {
    let (x0, y0, x1, y1) = bounds;
    let bytes_per_pixel = if color { 4 } else { 1 };
    let mut out = Vec::with_capacity((x1 - x0) * (y1 - y0) * bytes_per_pixel);
    for y in y0..y1 {
        let row = &rgba[4 * (y * side + x0)..4 * (y * side + x1)];
        if color {
            out.extend_from_slice(row);
        } else {
            out.extend(
                row.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|px| transfer_alpha(look.transfer, px[3])),
            );
        }
    }
    out
}

/// The plain outline of glyph `gid` of the run's face on `canvas` (y down, origin at the
/// canvas origin), unhinted at the run's size and variation; `None` when the glyph has none.
fn plain_outline(run: &GlyphRun, gid: u32, canvas: &Canvas) -> Option<BezPath> {
    let font = skrifa::FontRef::from_index(run.font.data(), run.font.index()).ok()?;
    let glyph = font.outline_glyphs().get(skrifa::GlyphId::new(gid))?;
    let coords: Vec<skrifa::instance::NormalizedCoord> = run
        .coords
        .iter()
        .map(|c| skrifa::instance::NormalizedCoord::from_bits(*c))
        .collect();
    let size = skrifa::instance::Size::new(run.size.max(1.0));
    let settings = skrifa::outline::DrawSettings::unhinted(size, coords.as_slice());
    let mut pen = CanvasPen {
        path: BezPath::new(),
        x: canvas.origin_x as f64,
        y: canvas.origin_y as f64,
    };
    glyph.draw(settings, &mut pen).ok()?;
    (!pen.path.elements().is_empty()).then_some(pen.path)
}

/// Collects a skrifa outline as a kurbo path on a canvas: font y up becomes canvas y down.
struct CanvasPen {
    path: BezPath,
    x: f64,
    y: f64,
}

impl CanvasPen {
    fn at(&self, x: f32, y: f32) -> (f64, f64) {
        (self.x + x as f64, self.y - y as f64)
    }
}

impl skrifa::outline::OutlinePen for CanvasPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.path.move_to(self.at(x, y));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.path.line_to(self.at(x, y));
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.path.quad_to(self.at(cx0, cy0), self.at(x, y));
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.path.curve_to(self.at(cx0, cy0), self.at(cx1, cy1), self.at(x, y));
    }

    fn close(&mut self) {
        self.path.close_path();
    }
}

/// How a glyph is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Draw {
    /// vello_cpu's glyph run: outline, or the colour image of a colour glyph.
    Glyph,
    /// The plain outline only, even for a colour glyph.
    Outline,
}

impl Rasterizer {
    /// Rasterises glyph `gid` of `run` at subpixel bin `bin`; `color` says the glyph has a
    /// colour image. `None` for a glyph without ink or one larger than [`MAX_GLYPH_PX`].
    pub fn rasterize(
        &mut self,
        run: &GlyphRun,
        gid: u32,
        bin: u8,
        color: bool,
        look: RasterLook,
    ) -> Option<GlyphBitmap> {
        if run.size > MAX_GLYPH_PX {
            return None;
        }
        if !color {
            return self.render(run, gid, bin, Draw::Glyph, false, look);
        }
        if look.monochrome_color {
            // monocolorEmoji: the plain outline, else the colour image's coverage
            return self
                .render(run, gid, bin, Draw::Outline, false, look)
                .or_else(|| self.render(run, gid, bin, Draw::Glyph, false, look));
        }
        // colour; the plain outline when vello_cpu draws nothing (unsupported or malformed paint)
        self.render(run, gid, bin, Draw::Glyph, true, look)
            .or_else(|| self.render(run, gid, bin, Draw::Outline, false, look))
    }

    /// Draws the glyph one way and crops it: RGBA when `keep_color`, else coverage.
    fn render(
        &mut self,
        run: &GlyphRun,
        gid: u32,
        bin: u8,
        how: Draw,
        keep_color: bool,
        look: RasterLook,
    ) -> Option<GlyphBitmap> {
        let canvas = Canvas::for_run(run, bin);
        match how {
            Draw::Glyph => self.draw(run, gid, &canvas, look),
            Draw::Outline => self.draw_outline(run, gid, &canvas)?,
        }
        let side = canvas.side as usize;
        let mut pixmap = Pixmap::new(canvas.side, canvas.side);
        self.ctx.render(&mut pixmap, &mut self.res);
        let rgba = pixmap.data_as_u8_slice();
        let bounds = ink_bounds(rgba, side)?;
        let (x0, y0, x1, y1) = bounds;
        Some(GlyphBitmap {
            width: x1 - x0,
            height: y1 - y0,
            left: x0 as f32 - canvas.origin_x + bin as f32 / SUBPIXEL_BINS as f32,
            top: y0 as f32 - canvas.origin_y,
            color: keep_color,
            pixels: crop(rgba, side, bounds, keep_color, look),
        })
    }

    /// Records the glyph's plain outline on the render context (white); `None` when it has none.
    fn draw_outline(&mut self, run: &GlyphRun, gid: u32, canvas: &Canvas) -> Option<()> {
        let path = plain_outline(run, gid, canvas)?;
        self.ctx.reset_and_resize(canvas.side, canvas.side);
        self.ctx
            .set_paint(vello_cpu::color::OpaqueColor::<vello_cpu::color::Srgb>::WHITE);
        self.ctx.fill_path(&path);
        Some(())
    }

    /// Records the glyph's fill on the render context (white; colour glyphs keep their paint).
    fn draw(&mut self, run: &GlyphRun, gid: u32, canvas: &Canvas, look: RasterLook) {
        self.ctx.reset_and_resize(canvas.side, canvas.side);
        self.ctx
            .set_paint(vello_cpu::color::OpaqueColor::<vello_cpu::color::Srgb>::WHITE);
        let coords = &run.coords;
        let mut builder = self
            .ctx
            .glyph_run(&mut self.res, run.font.shared())
            .font_size(run.size.max(1.0))
            .hint(hinted(run, look))
            .normalized_coords(coords);
        if let Some(degrees) = run.skew {
            builder = builder.glyph_transform(synthetic_skew(degrees));
        }
        if run.embolden {
            let amount = embolden_amount(run);
            builder = builder.font_embolden(glifo::FontEmbolden::new(Diagonal2::new(amount, amount)));
        }
        let glyph = vello_cpu::Glyph {
            id: gid,
            x: canvas.origin_x,
            y: canvas.origin_y,
        };
        builder.fill_glyphs(std::iter::once(glyph));
    }
}
