//! The on-screen image of a document: a level-of-detail pyramid of GPU
//! texture tiles, refreshed incrementally.
//!
//! Each level stores the flattened document downsampled by a power of two,
//! cut into 256-texel tiles. Views pick the level that matches their zoom,
//! so a zoomed-out view of a large canvas is filtered properly instead of
//! shimmering, and several views of one document at different zooms share
//! the same cache. Tiles are created lazily, updated only where the document
//! was damaged, and dropped when no view has used them for a while.

use crate::colorspace::ColorSpace;
use crate::composite::{MAX_LOD, Source, render_cells};
use crate::proof::{Proof, Way};
use crate::seen::Seen;
use crate::tiles::{IRect, TILE, TILE_SHIFT};
use eframe::egui::{self, ColorImage, TextureHandle, TextureId, TextureOptions};
use std::time::Instant;

/// Texels along one side of a full projection tile.
const TILE_TEXELS: i32 = 256;
/// Frames a tile may go unused before its texture is released.
const EVICT_AFTER: u64 = 240;

/// Which rendition of the document a view wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lod {
    /// Downsampling exponent: one texel covers `2^level` document pixels.
    pub level: u8,
    /// Nearest-neighbour sampling, for crisp pixels when magnified.
    pub nearest: bool,
}

impl Lod {
    /// Choose for a scale in screen pixels per document pixel.
    pub fn for_scale(scale: f32) -> Lod {
        if scale >= 2.0 {
            return Lod { level: 0, nearest: true };
        }
        let level = ((1.0 / scale.max(1e-6)).log2() + 0.3).floor().clamp(0.0, MAX_LOD as f32) as u8;
        Lod { level, nearest: false }
    }

    fn index(self) -> usize {
        if self.nearest { 0 } else { 1 + self.level as usize }
    }
}

/// A rectangle of 64-pixel cells, half-open.
type CellRect = (i32, i32, i32, i32);

fn union_cells(a: Option<CellRect>, b: CellRect) -> CellRect {
    match a {
        None => b,
        Some(a) => (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)),
    }
}

#[derive(Default)]
struct ProjTile {
    tex: Option<TextureHandle>,
    /// Cells whose content changed since the texture was last written.
    dirty: Option<CellRect>,
    /// Which change it was that made it so.
    since: u64,
    last_used: u64,
}

struct Level {
    /// Cells along one side of a full tile at this level.
    cells_per_tile: i32,
    nx: i32,
    ny: i32,
    tiles: Vec<ProjTile>,
}

/// A textured quad to draw: where it sits in the document and its UVs.
pub struct Quad {
    pub texture: TextureId,
    /// Document-space rectangle `[x0, y0, x1, y1]`.
    pub doc: [f32; 4],
    pub uv: [f32; 4],
}

pub struct Projection {
    width: i32,
    height: i32,
    cells_w: i32,
    cells_h: i32,
    levels: Vec<Level>,
    /// How many changes there have been.
    changes: u64,
    name: String,
    /// The space the screen shows.
    screen: ColorSpace,
    /// The way there from the space the image was last drawn from.
    to_screen: Option<(ColorSpace, Option<Way>)>,
    /// What it is shown as, if not as itself.
    proof: Option<Proof>,
    seen: Seen,
}

impl Projection {
    pub fn new(name: impl Into<String>, width: i32, height: i32) -> Self {
        let mut p = Self {
            width: 0,
            height: 0,
            cells_w: 0,
            cells_h: 0,
            levels: Vec::new(),
            changes: 0,
            name: name.into(),
            screen: ColorSpace::srgb(),
            to_screen: None,
            proof: None,
            seen: Seen::Plain,
        };
        p.resize(width, height);
        p
    }

    /// Say what space the screen shows, and what the image is to be shown
    /// as. Everything is drawn anew if that is news.
    pub fn set_screen(&mut self, screen: &ColorSpace, proof: Option<&Proof>, seen: Seen) {
        if self.screen != *screen || self.proof.as_ref() != proof || self.seen != seen {
            self.screen = screen.clone();
            self.proof = proof.cloned();
            self.seen = seen;
            self.to_screen = None;
            self.resize(self.width, self.height);
        }
    }

    /// Discard everything and start over for a new canvas size.
    pub fn resize(&mut self, width: i32, height: i32) {
        self.width = width;
        self.height = height;
        self.cells_w = (width + TILE - 1) >> TILE_SHIFT;
        self.cells_h = (height + TILE - 1) >> TILE_SHIFT;
        let mut lods = vec![Lod { level: 0, nearest: true }];
        lods.extend((0..=MAX_LOD).map(|level| Lod { level, nearest: false }));
        self.levels = lods
            .into_iter()
            .map(|lod| {
                let cells_per_tile = (TILE_TEXELS / TILE) << lod.level;
                let nx = (self.cells_w + cells_per_tile - 1) / cells_per_tile;
                let ny = (self.cells_h + cells_per_tile - 1) / cells_per_tile;
                Level { cells_per_tile, nx, ny, tiles: (0..nx * ny).map(|_| ProjTile::default()).collect() }
            })
            .collect();
    }

    fn cells_of(&self, rect: IRect) -> Option<CellRect> {
        let r = rect.intersect(IRect::from_size(self.width, self.height));
        (!r.is_empty()).then(|| (r.x0 >> TILE_SHIFT, r.y0 >> TILE_SHIFT, ((r.x1 - 1) >> TILE_SHIFT) + 1, ((r.y1 - 1) >> TILE_SHIFT) + 1))
    }

    /// Note that part of the document changed.
    pub fn invalidate(&mut self, rect: IRect) {
        let Some((cx0, cy0, cx1, cy1)) = self.cells_of(rect) else { return };
        self.changes += 1;
        for level in &mut self.levels {
            let cpt = level.cells_per_tile;
            for ty in (cy0 / cpt)..=((cy1 - 1) / cpt).min(level.ny - 1) {
                for tx in (cx0 / cpt)..=((cx1 - 1) / cpt).min(level.nx - 1) {
                    let tile = &mut level.tiles[(ty * level.nx + tx) as usize];
                    // Tiles without a texture are rebuilt whole when next needed.
                    if tile.tex.is_some() {
                        let within = (cx0.max(tx * cpt), cy0.max(ty * cpt), cx1.min((tx + 1) * cpt), cy1.min((ty + 1) * cpt));
                        if tile.dirty.is_none() {
                            tile.since = self.changes;
                        }
                        tile.dirty = Some(union_cells(tile.dirty, within));
                    }
                }
            }
        }
    }

    /// Bring the tiles a view is about to draw up to date, stopping when
    /// `deadline` passes. Returns false if work remains (ask for another frame).
    pub fn prepare(&mut self, ctx: &egui::Context, src: Source<'_>, lod: Lod, visible: IRect, frame: u64, deadline: Instant) -> bool {
        let Some((cx0, cy0, cx1, cy1)) = self.cells_of(visible) else { return true };
        let space = &src.state.space;
        if self.to_screen.as_ref().is_none_or(|(from, _)| from != space) {
            let way = Way::find(space, &self.screen, self.proof.as_ref());
            self.to_screen = Some((space.clone(), self.seen.through(way, space, &self.screen)));
        }
        let to_screen = self.to_screen.as_ref().and_then(|(_, convert)| convert.clone());
        let (cells_w, cells_h) = (self.cells_w, self.cells_h);
        let name = &self.name;
        let level = &mut self.levels[lod.index()];
        let cpt = level.cells_per_tile;
        let texels_per_cell = (TILE >> lod.level) as usize;
        let options = if lod.nearest { TextureOptions::NEAREST } else { TextureOptions::LINEAR };
        let tiles_x = (cx0 / cpt)..=((cx1 - 1) / cpt).min(level.nx - 1);
        let tiles_y = (cy0 / cpt)..=((cy1 - 1) / cpt).min(level.ny - 1);
        let mut complete = true;

        // Those that have waited longest come first: else a brush that goes
        // on changing all it has painted would keep the last ones waiting.
        let mut turns: Vec<(u64, i32, i32)> = tiles_y.flat_map(|ty| tiles_x.clone().map(move |tx| (0, tx, ty))).collect();
        for (since, tx, ty) in &mut turns {
            *since = level.tiles[(*ty * level.nx + *tx) as usize].since;
        }
        turns.sort_by_key(|(since, ..)| *since);

        // Pass 1: refresh damaged parts of existing tiles — this is what
        // makes a stroke appear under the pen, so it goes first.
        // Pass 2: build tiles that do not exist yet.
        for pass in 0..2 {
            let mut did_work = false;
            for &(_, tx, ty) in &turns {
                let tile = &mut level.tiles[(ty * level.nx + tx) as usize];
                tile.last_used = frame;
                let work = match (pass, &tile.tex, tile.dirty) {
                    (0, Some(_), Some(dirty)) => Some(dirty),
                    (1, None, _) => Some((tx * cpt, ty * cpt, ((tx + 1) * cpt).min(cells_w), ((ty + 1) * cpt).min(cells_h))),
                    _ => None,
                };
                let Some((x0, y0, x1, y1)) = work else { continue };
                // Always make some progress, then respect the budget.
                if did_work && Instant::now() >= deadline {
                    complete = false;
                    continue;
                }
                did_work = true;
                let (pixels, size) = render_cells(src, x0, y0, x1, y1, lod.level, to_screen.as_ref());
                let image = ColorImage::new(size, pixels);
                match &mut tile.tex {
                    Some(tex) => {
                        let pos = [(x0 - tx * cpt) as usize * texels_per_cell, (y0 - ty * cpt) as usize * texels_per_cell];
                        tex.set_partial(pos, image, options);
                    }
                    None => {
                        let label = format!("{name}/{}{}/{tx},{ty}", lod.level, if lod.nearest { "n" } else { "" });
                        tile.tex = Some(ctx.load_texture(label, image, options));
                    }
                }
                tile.dirty = None;
            }
        }
        complete
    }

    /// The quads covering `visible` at `lod`. Tiles not built yet are skipped.
    pub fn quads(&self, lod: Lod, visible: IRect, out: &mut Vec<Quad>) {
        let Some((cx0, cy0, cx1, cy1)) = self.cells_of(visible) else { return };
        let level = &self.levels[lod.index()];
        let cpt = level.cells_per_tile;
        for ty in (cy0 / cpt)..=((cy1 - 1) / cpt).min(level.ny - 1) {
            for tx in (cx0 / cpt)..=((cx1 - 1) / cpt).min(level.nx - 1) {
                let tile = &level.tiles[(ty * level.nx + tx) as usize];
                let Some(tex) = &tile.tex else { continue };
                // The texture covers whole cells; the canvas may end partway
                // through the last one, so trim the quad and its UVs to match.
                let (x0, y0) = ((tx * cpt) << TILE_SHIFT, (ty * cpt) << TILE_SHIFT);
                let tex_w = (((tx + 1) * cpt).min(self.cells_w) - tx * cpt) << TILE_SHIFT;
                let tex_h = (((ty + 1) * cpt).min(self.cells_h) - ty * cpt) << TILE_SHIFT;
                let x1 = (x0 + tex_w).min(self.width);
                let y1 = (y0 + tex_h).min(self.height);
                out.push(Quad {
                    texture: tex.id(),
                    doc: [x0 as f32, y0 as f32, x1 as f32, y1 as f32],
                    uv: [0.0, 0.0, (x1 - x0) as f32 / tex_w as f32, (y1 - y0) as f32 / tex_h as f32],
                });
            }
        }
    }

    /// Release textures that no view has drawn recently.
    pub fn evict(&mut self, frame: u64) {
        for level in &mut self.levels {
            for tile in &mut level.tiles {
                if tile.tex.is_some() && frame.saturating_sub(tile.last_used) > EVICT_AFTER {
                    tile.tex = None;
                    tile.dirty = None;
                }
            }
        }
    }

    /// GPU memory currently held, in bytes.
    #[cfg(test)]
    pub fn texture_bytes(&self) -> usize {
        self.levels.iter().flat_map(|l| &l.tiles).filter_map(|t| t.tex.as_ref()).map(|t| t.byte_size()).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;
    use crate::document::Document;
    use std::time::Duration;

    #[test]
    fn lod_selection() {
        assert_eq!(Lod::for_scale(4.0), Lod { level: 0, nearest: true });
        assert_eq!(Lod::for_scale(2.0), Lod { level: 0, nearest: true });
        assert_eq!(Lod::for_scale(1.0), Lod { level: 0, nearest: false });
        assert_eq!(Lod::for_scale(0.5), Lod { level: 1, nearest: false });
        assert_eq!(Lod::for_scale(0.25), Lod { level: 2, nearest: false });
        assert_eq!(Lod::for_scale(0.0001), Lod { level: MAX_LOD, nearest: false });
        // Slightly below 1:1 still uses full resolution.
        assert_eq!(Lod::for_scale(0.9), Lod { level: 0, nearest: false });
    }

    fn far() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    #[test]
    fn tiles_build_lazily_cover_the_canvas_and_refresh_on_damage() {
        let ctx = egui::Context::default();
        let mut doc = Document::new(1, "t", 700, 300, Some(Rgba::WHITE));
        let mut proj = Projection::new("t", 700, 300);
        let lod = Lod { level: 0, nearest: false };
        let all = doc.bounds();

        let mut quads = Vec::new();
        proj.quads(lod, all, &mut quads);
        assert!(quads.is_empty(), "nothing is built until a view asks");

        // Only the visible corner is built.
        assert!(proj.prepare(&ctx, doc.source(), lod, IRect::new(0, 0, 100, 100), 1, far()));
        proj.quads(lod, all, &mut quads);
        assert_eq!(quads.len(), 1);

        assert!(proj.prepare(&ctx, doc.source(), lod, all, 2, far()));
        quads.clear();
        proj.quads(lod, all, &mut quads);
        // 700×300 → 3×2 tiles of 256.
        assert_eq!(quads.len(), 6);
        // Quads tile the canvas exactly, edge tiles trimmed with matching UVs.
        let area: f32 = quads.iter().map(|q| (q.doc[2] - q.doc[0]) * (q.doc[3] - q.doc[1])).sum();
        assert_eq!(area, 700.0 * 300.0);
        let last = quads.iter().find(|q| q.doc[2] == 700.0 && q.doc[3] == 300.0).unwrap();
        // The corner tile holds 3×1 cells (192×64 texels) for a 188×44 canvas remainder.
        assert!((last.uv[2] - 188.0 / 192.0).abs() < 1e-6 && (last.uv[3] - 44.0 / 64.0).abs() < 1e-6, "{:?}", last.uv);

        // Damage marks only built tiles of each level, and prepare clears it.
        doc.active_layer_mut().pixels.fill_rect(IRect::new(10, 10, 20, 20), Rgba::BLACK.to_px());
        proj.invalidate(IRect::new(10, 10, 20, 20));
        let dirty = |p: &Projection| p.levels.iter().flat_map(|l| &l.tiles).filter(|t| t.dirty.is_some()).count();
        assert_eq!(dirty(&proj), 1);
        assert!(proj.prepare(&ctx, doc.source(), lod, all, 3, far()));
        assert_eq!(dirty(&proj), 0);

        // An unused level is evicted; a recently used one is kept.
        let coarse = Lod { level: 2, nearest: false };
        assert!(proj.prepare(&ctx, doc.source(), coarse, all, 4, far()));
        assert!(proj.texture_bytes() > 0);
        proj.prepare(&ctx, doc.source(), lod, all, 4 + EVICT_AFTER + 1, far());
        proj.evict(4 + EVICT_AFTER + 1);
        quads.clear();
        proj.quads(coarse, all, &mut quads);
        assert!(quads.is_empty());
        proj.quads(lod, all, &mut quads);
        assert_eq!(quads.len(), 6);
    }

    #[test]
    fn prepare_respects_the_deadline_but_always_progresses() {
        let ctx = egui::Context::default();
        let doc = Document::new(1, "t", 1024, 1024, Some(Rgba::WHITE));
        let mut proj = Projection::new("t", 1024, 1024);
        let lod = Lod { level: 0, nearest: true };
        let past = Instant::now() - Duration::from_millis(1);
        let mut rounds = 0;
        while !proj.prepare(&ctx, doc.source(), lod, doc.bounds(), rounds, past) {
            rounds += 1;
            assert!(rounds < 100);
        }
        // 16 tiles, one per call when the budget is already spent.
        assert_eq!(rounds, 15);
    }

    #[test]
    fn what_changes_all_the_time_does_not_keep_the_rest_waiting() {
        let ctx = egui::Context::default();
        let doc = Document::new(1, "t", 1024, 1024, Some(Rgba::WHITE));
        let mut proj = Projection::new("t", 1024, 1024);
        let lod = Lod { level: 0, nearest: true };
        proj.prepare(&ctx, doc.source(), lod, doc.bounds(), 0, Instant::now() + Duration::from_secs(60));
        let past = Instant::now() - Duration::from_millis(1);
        proj.invalidate(IRect::new(900, 900, 910, 910));
        for frame in 1..4 {
            proj.invalidate(IRect::new(0, 0, 600, 300));
            proj.prepare(&ctx, doc.source(), lod, doc.bounds(), frame, past);
        }
        assert!(proj.levels[lod.index()].tiles[15].dirty.is_none());
    }
}
