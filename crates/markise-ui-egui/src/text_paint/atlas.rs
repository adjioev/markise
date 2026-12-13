//! The glyph atlas of the parley text path (ADR 0005 §3 option b, §3.1 memory budget).
//!
//! Glyphs are rasterised once per key (face, glyph, size, subpixel bin, variation, synthesis)
//! and packed into 512² pages with a shelf packer. Monochrome pages keep one alpha byte per pixel
//! on the CPU and are expanded to RGBA only for the region uploaded to egui; colour pages keep
//! premultiplied RGBA.
//!
//! The atlas is bounded: at most [`AtlasLimits`] pages per kind. When a glyph does not fit, the
//! least recently used page that the current pass has not drawn from is cleared and reused
//! (its glyphs are rasterised again when they come back). Only if every page was drawn from in
//! this pass does the atlas grow past the limit for that pass; the surplus is dropped at the next
//! pass. A change of the raster look (theme brightness, density) or of the fonts empties it.

use std::collections::HashMap;

use egui::{ColorImage, TextureHandle, TextureOptions};
use markise_text::GlyphRun;

use super::raster::{GlyphBitmap, RasterLook, Rasterizer, is_color_face, is_color_glyph, subpixel_bin};

/// Side of an atlas page (§7.1 T0: 512² initial page).
pub const PAGE_SIZE: usize = 512;

/// Pages kept per kind before the least recently used one is reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasLimits {
    pub mono_pages: usize,
    pub color_pages: usize,
}

impl Default for AtlasLimits {
    /// 4 monochrome pages (1 MiB CPU, 4 MiB GPU) and 2 colour pages (2 MiB CPU, 2 MiB GPU):
    /// inside the 10 MB text budget of ADR 0005 §3.1 with room for the rest of the parley path.
    fn default() -> Self {
        AtlasLimits {
            mono_pages: 4,
            color_pages: 2,
        }
    }
}

/// Counters for tests, benches and the memory report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AtlasStats {
    pub mono_pages: usize,
    pub color_pages: usize,
    /// Glyphs currently in the atlas.
    pub glyphs: usize,
    /// Glyphs rasterised since the atlas was created (re-rasterisation after eviction included).
    pub rasterised: u64,
    /// Pages cleared for reuse or dropped since the atlas was created.
    pub evicted_pages: u64,
    /// Times the atlas emptied itself because the look changed.
    pub resets: u64,
    /// RGBA bytes handed to egui for upload since the atlas was created.
    pub uploaded_bytes: u64,
    /// Bytes of page pixels held on the CPU now.
    pub cpu_bytes: usize,
    /// Bytes of the page textures (RGBA) on the GPU now.
    pub gpu_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct GlyphKey {
    font: u64,
    index: u32,
    glyph: u32,
    size_bits: u32,
    bin: u8,
    embolden: bool,
    skew_bits: u32,
    coords_hash: u64,
}

impl GlyphKey {
    fn new(run: &GlyphRun, glyph: u32, bin: u8) -> Self {
        GlyphKey {
            font: run.font.id(),
            index: run.font.index(),
            glyph,
            size_bits: run.size.to_bits(),
            bin,
            embolden: run.embolden,
            skew_bits: run.skew.unwrap_or(0.0).to_bits(),
            coords_hash: hash_coords(&run.coords),
        }
    }
}

fn hash_coords(coords: &[i16]) -> u64 {
    let mut h: u64 = 1_469_598_103_934_665_603;
    for v in coords {
        h = (h ^ (*v as u16 as u64)).wrapping_mul(1_099_511_628_211);
    }
    h
}

/// Where a glyph sits in the atlas.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Entry {
    pub page: usize,
    pub color: bool,
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    /// Offset of the bitmap's top-left from the glyph origin (pixels).
    pub left: f32,
    pub top: f32,
}

/// A rectangle of a page (min x, min y, max x, max y).
type Region = (usize, usize, usize, usize);

fn union(a: Option<Region>, b: Region) -> Region {
    match a {
        None => b,
        Some(a) => (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)),
    }
}

/// Shelf packer of one page.
#[derive(Default)]
struct Shelves {
    y: usize,
    height: usize,
    cursor_x: usize,
}

impl Shelves {
    /// Top-left of a `w`×`h` cell (one pixel of padding right and below), if it fits.
    fn alloc(&mut self, w: usize, h: usize) -> Option<(usize, usize)> {
        if w > PAGE_SIZE || h > PAGE_SIZE {
            return None;
        }
        if self.cursor_x + w > PAGE_SIZE {
            self.y += self.height + 1;
            self.height = 0;
            self.cursor_x = 0;
        }
        if self.y + h > PAGE_SIZE {
            return None;
        }
        let pos = (self.cursor_x, self.y);
        self.cursor_x += w + 1;
        self.height = self.height.max(h);
        Some(pos)
    }
}

struct Page {
    color: bool,
    /// Colour: premultiplied RGBA. Monochrome: alpha.
    pixels: Vec<u8>,
    shelves: Shelves,
    dirty: Option<Region>,
    texture: Option<TextureHandle>,
    /// Pass in which a glyph of this page was last drawn.
    last_used: u64,
}

impl Page {
    fn new(color: bool) -> Self {
        Page {
            color,
            pixels: vec![0; PAGE_SIZE * PAGE_SIZE * Self::bytes_per_pixel(color)],
            shelves: Shelves::default(),
            dirty: None,
            texture: None,
            last_used: 0,
        }
    }

    fn bytes_per_pixel(color: bool) -> usize {
        if color { 4 } else { 1 }
    }

    /// Empties the page for reuse (the texture stays; its stale pixels are never sampled).
    fn clear(&mut self) {
        self.shelves = Shelves::default();
        self.dirty = None;
    }

    /// Copies a bitmap to (x, y) and marks it for upload.
    fn blit(&mut self, bitmap: &GlyphBitmap, x: usize, y: usize) {
        let bpp = Self::bytes_per_pixel(self.color);
        let row_bytes = bitmap.width * bpp;
        for row in 0..bitmap.height {
            let src = &bitmap.pixels[row * row_bytes..(row + 1) * row_bytes];
            let dst = ((y + row) * PAGE_SIZE + x) * bpp;
            self.pixels[dst..dst + row_bytes].copy_from_slice(src);
        }
        self.dirty = Some(union(self.dirty, (x, y, x + bitmap.width, y + bitmap.height)));
    }

    /// The region as premultiplied RGBA (white plus alpha for monochrome pages).
    fn rgba(&self, region: Region) -> ColorImage {
        let (x0, y0, x1, y1) = region;
        let bpp = Self::bytes_per_pixel(self.color);
        let mut out = Vec::with_capacity((x1 - x0) * (y1 - y0) * 4);
        for y in y0..y1 {
            let row = &self.pixels[(y * PAGE_SIZE + x0) * bpp..(y * PAGE_SIZE + x1) * bpp];
            if self.color {
                out.extend_from_slice(row);
            } else {
                out.extend(row.iter().flat_map(|&a| [a, a, a, a]));
            }
        }
        ColorImage::from_rgba_premultiplied([x1 - x0, y1 - y0], &out)
    }

    /// Hands new pixels to egui: the whole page the first time, then the dirty region.
    fn upload(&mut self, ctx: &egui::Context, name: String) -> u64 {
        match &mut self.texture {
            None => {
                let image = self.rgba((0, 0, PAGE_SIZE, PAGE_SIZE));
                self.texture = Some(ctx.load_texture(name, image, TextureOptions::NEAREST));
                self.dirty = None;
                (PAGE_SIZE * PAGE_SIZE * 4) as u64
            }
            Some(_) => {
                let Some(region) = self.dirty.take() else {
                    return 0;
                };
                let image = self.rgba(region);
                let bytes = (image.width() * image.height() * 4) as u64;
                if let Some(texture) = &mut self.texture {
                    texture.set_partial([region.0, region.1], image, TextureOptions::NEAREST);
                }
                bytes
            }
        }
    }
}

/// The glyph atlas.
pub struct GlyphAtlas {
    /// Page slots; `None` is a dropped page whose slot can be reused.
    pages: Vec<Option<Page>>,
    /// `None`: a glyph without ink (or too big for a page): nothing to draw.
    map: HashMap<GlyphKey, Option<Entry>>,
    color_faces: HashMap<(u64, u32), bool>,
    rasterizer: Rasterizer,
    look: RasterLook,
    limits: AtlasLimits,
    pass: u64,
    stats: AtlasStats,
}

impl Default for GlyphAtlas {
    fn default() -> Self {
        Self::with_limits(AtlasLimits::default())
    }
}

impl GlyphAtlas {
    pub fn with_limits(limits: AtlasLimits) -> Self {
        GlyphAtlas {
            pages: Vec::new(),
            map: HashMap::new(),
            color_faces: HashMap::new(),
            rasterizer: Rasterizer::default(),
            look: RasterLook::default(),
            limits,
            pass: 0,
            stats: AtlasStats::default(),
        }
    }

    pub fn stats(&self) -> AtlasStats {
        let live = || self.pages.iter().flatten();
        let mono_pages = live().filter(|p| !p.color).count();
        let color_pages = live().filter(|p| p.color).count();
        AtlasStats {
            mono_pages,
            color_pages,
            glyphs: self.map.values().filter(|e| e.is_some()).count(),
            cpu_bytes: live().map(|p| p.pixels.len()).sum(),
            gpu_bytes: live().filter(|p| p.texture.is_some()).count() * PAGE_SIZE * PAGE_SIZE * 4,
            ..self.stats
        }
    }

    /// Starts drawing for egui pass `pass` with raster look `look`: a new look empties the atlas,
    /// a new pass drops pages above the limits that the previous pass did not draw from.
    pub fn begin(&mut self, pass: u64, look: RasterLook) {
        if look != self.look {
            self.reset();
            self.look = look;
        }
        if pass != self.pass {
            self.pass = pass;
            self.trim(false);
            self.trim(true);
        }
    }

    /// Empties the atlas (fonts or look changed); textures are freed with their pages.
    pub fn reset(&mut self) {
        self.pages.clear();
        self.map.clear();
        self.color_faces.clear();
        self.stats.resets += 1;
    }

    /// The atlas entry of one glyph whose origin is at pixel x `x`, rasterised on a miss.
    pub fn glyph(&mut self, run: &GlyphRun, gid: u32, x: f32) -> Option<Entry> {
        let bin = subpixel_bin(x);
        let key = GlyphKey::new(run, gid, bin);
        let entry = match self.map.get(&key) {
            Some(entry) => *entry,
            None => self.insert(key, run, gid, bin),
        };
        if let Some(e) = entry
            && let Some(page) = self.pages[e.page].as_mut()
        {
            page.last_used = self.pass;
        }
        entry
    }

    /// The stored pixels of an entry's cell (tests).
    #[cfg(test)]
    pub fn entry_pixels(&self, e: &Entry) -> Vec<u8> {
        let page = self.pages[e.page].as_ref().expect("live page");
        let bpp = Page::bytes_per_pixel(page.color);
        let (x, w) = (e.x as usize, e.w as usize);
        (e.y as usize..(e.y + e.h) as usize)
            .flat_map(|y| page.pixels[(y * PAGE_SIZE + x) * bpp..(y * PAGE_SIZE + x + w) * bpp].to_vec())
            .collect()
    }

    /// Uploads new pages and dirty regions; returns the texture of each page slot.
    pub fn upload(&mut self, ctx: &egui::Context) -> Vec<Option<egui::TextureId>> {
        let mut uploaded = 0;
        for (i, slot) in self.pages.iter_mut().enumerate() {
            if let Some(page) = slot {
                uploaded += page.upload(ctx, format!("markise-glyphs-{i}"));
            }
        }
        self.stats.uploaded_bytes += uploaded;
        self.pages
            .iter()
            .map(|p| p.as_ref().and_then(|p| p.texture.as_ref()).map(TextureHandle::id))
            .collect()
    }

    fn is_color(&mut self, run: &GlyphRun, gid: u32) -> bool {
        let face = (run.font.id(), run.font.index());
        let face_has_color = *self.color_faces.entry(face).or_insert_with(|| is_color_face(run));
        face_has_color && is_color_glyph(run, gid)
    }

    fn insert(&mut self, key: GlyphKey, run: &GlyphRun, gid: u32, bin: u8) -> Option<Entry> {
        let color = self.is_color(run, gid);
        let bitmap = self.rasterizer.rasterize(run, gid, bin, color, self.look);
        self.stats.rasterised += 1;
        let entry = bitmap.and_then(|b| self.place(&b));
        self.map.insert(key, entry);
        entry
    }

    /// Packs a bitmap into a page of its kind: an existing page, a new page within the limit,
    /// the least recently used page not drawn from in this pass, or a page past the limit.
    fn place(&mut self, bitmap: &GlyphBitmap) -> Option<Entry> {
        let (w, h) = (bitmap.width, bitmap.height);
        if w > PAGE_SIZE || h > PAGE_SIZE {
            // never drawn (a display size beyond a page); must not cost another page its glyphs
            return None;
        }
        let (page, x, y) = self
            .alloc_in_existing(bitmap.color, w, h)
            .or_else(|| self.alloc_in_new(bitmap.color, w, h, false))
            .or_else(|| self.alloc_in_evicted(bitmap.color, w, h))
            .or_else(|| self.alloc_in_new(bitmap.color, w, h, true))?;
        self.pages[page].as_mut()?.blit(bitmap, x, y);
        Some(Entry {
            page,
            color: bitmap.color,
            x: x as u16,
            y: y as u16,
            w: w as u16,
            h: h as u16,
            left: bitmap.left,
            top: bitmap.top,
        })
    }

    fn alloc_in_existing(&mut self, color: bool, w: usize, h: usize) -> Option<(usize, usize, usize)> {
        self.pages.iter_mut().enumerate().find_map(|(i, slot)| {
            let page = slot.as_mut().filter(|p| p.color == color)?;
            page.shelves.alloc(w, h).map(|(x, y)| (i, x, y))
        })
    }

    fn limit(&self, color: bool) -> usize {
        if color {
            self.limits.color_pages
        } else {
            self.limits.mono_pages
        }
    }

    fn page_count(&self, color: bool) -> usize {
        self.pages.iter().flatten().filter(|p| p.color == color).count()
    }

    /// A new page, within the limit unless `over_limit`.
    fn alloc_in_new(&mut self, color: bool, w: usize, h: usize, over_limit: bool) -> Option<(usize, usize, usize)> {
        if !over_limit && self.page_count(color) >= self.limit(color) {
            return None;
        }
        let mut page = Page::new(color);
        let (x, y) = page.shelves.alloc(w, h)?;
        let slot = match self.pages.iter().position(Option::is_none) {
            Some(free) => free,
            None => {
                self.pages.push(None);
                self.pages.len() - 1
            }
        };
        self.pages[slot] = Some(page);
        Some((slot, x, y))
    }

    /// Clears the least recently used page of this kind that the current pass has not drawn
    /// from, and allocates in it.
    fn alloc_in_evicted(&mut self, color: bool, w: usize, h: usize) -> Option<(usize, usize, usize)> {
        let victim = self.least_recently_used(color, self.pass)?;
        self.forget_page(victim);
        let page = self.pages[victim].as_mut()?;
        page.clear();
        let (x, y) = page.shelves.alloc(w, h)?;
        Some((victim, x, y))
    }

    /// The least recently used page of this kind last drawn from before pass `before`.
    fn least_recently_used(&self, color: bool, before: u64) -> Option<usize> {
        self.pages
            .iter()
            .enumerate()
            .filter_map(|(i, slot)| slot.as_ref().map(|p| (i, p)))
            .filter(|(_, p)| p.color == color && p.last_used < before)
            .min_by_key(|(_, p)| p.last_used)
            .map(|(i, _)| i)
    }

    /// Removes the glyphs of page `page` from the map (they are rasterised again on demand).
    fn forget_page(&mut self, page: usize) {
        self.map.retain(|_, e| e.is_none_or(|e| e.page != page));
        self.stats.evicted_pages += 1;
    }

    /// Drops pages of one kind above the limit that the previous pass did not draw from (a
    /// working set larger than the limit keeps its pages instead of thrashing).
    fn trim(&mut self, color: bool) {
        let previous = self.pass.saturating_sub(1);
        while self.page_count(color) > self.limit(color) {
            let Some(victim) = self.least_recently_used(color, previous) else {
                return;
            };
            self.forget_page(victim);
            self.pages[victim] = None;
        }
    }
}
