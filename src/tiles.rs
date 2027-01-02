//! Sparse, copy-on-write tile storage for layers.
//!
//! A layer is a grid of 64×64 tiles, each behind an `Arc`. Untouched areas
//! cost nothing, and cloning a layer only bumps reference counts — which is
//! what makes whole-document undo snapshots cheap: a snapshot shares every
//! tile the next edit does not touch.

use crate::color::{PF_ZERO, PX_ZERO, Pf, Px, f_to_px, px_to_f};
use rayon::prelude::*;
use std::sync::Arc;

pub const TILE: i32 = 64;
pub const TILE_SHIFT: u32 = 6;
pub const TILE_MASK: i32 = TILE - 1;
pub const TILE_AREA: usize = (TILE * TILE) as usize;

/// From how many pixels on it pays to share work on them out.
pub const MANY: i64 = 16_000;

pub type TileData = [Px; TILE_AREA];

/// Index of a pixel inside its tile, from absolute coordinates.
#[inline(always)]
pub fn tile_index(x: i32, y: i32) -> usize {
    (((y & TILE_MASK) << TILE_SHIFT) | (x & TILE_MASK)) as usize
}

/// A half-open integer rectangle: `x0 <= x < x1`, `y0 <= y < y1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl IRect {
    pub const EMPTY: IRect = IRect { x0: 0, y0: 0, x1: 0, y1: 0 };

    pub const fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self { x0, y0, x1, y1 }
    }

    pub const fn from_size(w: i32, h: i32) -> Self {
        Self::new(0, 0, w, h)
    }

    /// The smallest pixel rectangle covering a disc (plus antialiasing fringe).
    pub fn around(cx: f32, cy: f32, radius: f32) -> Self {
        let r = radius.max(0.0) + 1.0;
        Self::new((cx - r).floor() as i32, (cy - r).floor() as i32, (cx + r).ceil() as i32 + 1, (cy + r).ceil() as i32 + 1)
    }

    /// The smallest pixel rectangle covering float bounds.
    pub fn covering(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self::new(x0.floor() as i32, y0.floor() as i32, x1.ceil() as i32, y1.ceil() as i32)
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    #[inline]
    pub fn width(&self) -> i32 {
        (self.x1 - self.x0).max(0)
    }

    #[inline]
    pub fn height(&self) -> i32 {
        (self.y1 - self.y0).max(0)
    }

    pub fn area(&self) -> i64 {
        self.width() as i64 * self.height() as i64
    }

    #[inline]
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
    }

    #[must_use]
    pub fn intersect(&self, o: IRect) -> IRect {
        let r = IRect::new(self.x0.max(o.x0), self.y0.max(o.y0), self.x1.min(o.x1), self.y1.min(o.y1));
        if r.is_empty() { IRect::EMPTY } else { r }
    }

    #[must_use]
    pub fn union(&self, o: IRect) -> IRect {
        if self.is_empty() {
            return o;
        }
        if o.is_empty() {
            return *self;
        }
        IRect::new(self.x0.min(o.x0), self.y0.min(o.y0), self.x1.max(o.x1), self.y1.max(o.y1))
    }

    pub fn add(&mut self, o: IRect) {
        *self = self.union(o);
    }

    #[must_use]
    pub fn expand(&self, by: i32) -> IRect {
        if self.is_empty() {
            return *self;
        }
        IRect::new(self.x0 - by, self.y0 - by, self.x1 + by, self.y1 + by)
    }

    #[must_use]
    pub fn translate(&self, dx: i32, dy: i32) -> IRect {
        IRect::new(self.x0 + dx, self.y0 + dy, self.x1 + dx, self.y1 + dy)
    }
}

/// The tiles that a rectangle reaches, by column and row.
pub fn tiles_over(r: IRect) -> Vec<(i32, i32)> {
    if r.is_empty() {
        return Vec::new();
    }
    ((r.y0 >> TILE_SHIFT)..=((r.y1 - 1) >> TILE_SHIFT))
        .flat_map(|ty| ((r.x0 >> TILE_SHIFT)..=((r.x1 - 1) >> TILE_SHIFT)).map(move |tx| (tx, ty)))
        .collect()
}

fn blank_tile() -> Arc<TileData> {
    Arc::new([PX_ZERO; TILE_AREA])
}

/// A sparse raster of premultiplied 16-bit RGBA pixels.
#[derive(Clone)]
pub struct TileLayer {
    w: i32,
    h: i32,
    tw: i32,
    th: i32,
    tiles: Vec<Option<Arc<TileData>>>,
    /// The layer goes on past its edges with what is at the far side, across
    /// and down: a stroke that runs out on one side comes in on the other.
    around: [bool; 2],
}

impl TileLayer {
    pub fn new(w: i32, h: i32) -> Self {
        let w = w.max(1);
        let h = h.max(1);
        let tw = (w + TILE_MASK) >> TILE_SHIFT;
        let th = (h + TILE_MASK) >> TILE_SHIFT;
        Self { w, h, tw, th, tiles: vec![None; (tw * th) as usize], around: [false; 2] }
    }

    /// The same layer going round its edges, or not.
    pub fn set_around(&mut self, around: [bool; 2]) {
        self.around = around;
    }

    pub fn around(&self) -> [bool; 2] {
        self.around
    }

    /// Whether the other is a copy of this that has not been changed since.
    /// Two that only look the same are not.
    pub fn is_same(&self, other: &TileLayer) -> bool {
        let same = |(a, b): (&Option<Arc<TileData>>, &Option<Arc<TileData>>)| match (a, b) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        (self.w, self.h) == (other.w, other.h) && self.tiles.iter().zip(&other.tiles).all(same)
    }

    pub fn goes_round(&self) -> bool {
        self.around != [false; 2]
    }

    /// A rectangle cut up where it runs over an edge that the layer goes
    /// round: each piece where it lies, and how far that is from the same
    /// place on the layer. What is beyond other edges is left out.
    pub fn pieces(&self, rect: IRect) -> Vec<(IRect, [i32; 2])> {
        if rect.is_empty() {
            return Vec::new();
        }
        let times = |on: bool, from: i32, to: i32, n: i32| if on { from.div_euclid(n)..=(to - 1).div_euclid(n) } else { 0..=0 };
        let mut out = Vec::new();
        for j in times(self.around[1], rect.y0, rect.y1, self.h) {
            for i in times(self.around[0], rect.x0, rect.x1, self.w) {
                let by = [i * self.w, j * self.h];
                let piece = rect.intersect(self.bounds().translate(by[0], by[1]));
                if !piece.is_empty() {
                    out.push((piece, by));
                }
            }
        }
        out
    }

    /// Where a place past an edge that the layer goes round is on it.
    #[inline]
    fn home(&self, x: i32, y: i32) -> (i32, i32) {
        (if self.around[0] { x.rem_euclid(self.w) } else { x }, if self.around[1] { y.rem_euclid(self.h) } else { y })
    }

    pub fn width(&self) -> i32 {
        self.w
    }

    pub fn height(&self) -> i32 {
        self.h
    }

    pub fn bounds(&self) -> IRect {
        IRect::from_size(self.w, self.h)
    }

    pub fn tiles_wide(&self) -> i32 {
        self.tw
    }

    pub fn tiles_high(&self) -> i32 {
        self.th
    }

    #[inline]
    fn slot(&self, tx: i32, ty: i32) -> Option<usize> {
        (tx >= 0 && ty >= 0 && tx < self.tw && ty < self.th).then(|| (ty * self.tw + tx) as usize)
    }

    #[inline]
    pub fn tile(&self, tx: i32, ty: i32) -> Option<&TileData> {
        self.slot(tx, ty).and_then(|i| self.tiles[i].as_deref())
    }

    pub fn tile_arc(&self, tx: i32, ty: i32) -> Option<&Arc<TileData>> {
        self.slot(tx, ty).and_then(|i| self.tiles[i].as_ref())
    }

    /// Mutable access, allocating the tile and un-sharing it if needed.
    /// Panics if the tile coordinate is outside the layer.
    pub fn tile_mut(&mut self, tx: i32, ty: i32) -> &mut TileData {
        let i = self.slot(tx, ty).expect("tile coordinate out of range");
        Arc::make_mut(self.tiles[i].get_or_insert_with(blank_tile))
    }

    pub fn take_tile(&mut self, tx: i32, ty: i32) -> Option<Arc<TileData>> {
        self.slot(tx, ty).and_then(|i| self.tiles[i].take())
    }

    pub fn set_tile(&mut self, tx: i32, ty: i32, tile: Option<Arc<TileData>>) {
        if let Some(i) = self.slot(tx, ty) {
            self.tiles[i] = tile;
        }
    }

    /// Transparent outside the layer.
    #[inline]
    pub fn get(&self, x: i32, y: i32) -> Px {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            let home = self.home(x, y);
            return if home == (x, y) { PX_ZERO } else { self.get(home.0, home.1) };
        }
        match self.tile(x >> TILE_SHIFT, y >> TILE_SHIFT) {
            Some(t) => t[tile_index(x, y)],
            None => PX_ZERO,
        }
    }

    #[inline]
    pub fn get_f(&self, x: i32, y: i32) -> Pf {
        px_to_f(self.get(x, y))
    }

    /// Ignored outside the layer.
    pub fn put(&mut self, x: i32, y: i32, p: Px) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return;
        }
        self.tile_mut(x >> TILE_SHIFT, y >> TILE_SHIFT)[tile_index(x, y)] = p;
    }

    pub fn clear(&mut self) {
        self.tiles.iter_mut().for_each(|t| *t = None);
    }

    /// True if no pixel has any coverage.
    pub fn is_blank(&self) -> bool {
        self.tiles.iter().flatten().all(|t| t.iter().all(|p| p[3] == 0))
    }

    /// Number of allocated tiles (shared or not).
    #[cfg(test)]
    pub fn allocated_tiles(&self) -> usize {
        self.tiles.iter().flatten().count()
    }

    /// Visit every tile overlapping `rect` (clipped to the layer) for writing.
    /// The callback gets the tile and the part of `rect` inside it, in layer
    /// coordinates; index pixels with [`tile_index`].
    ///
    /// A layer that goes round its edges is visited past them too: a copy of
    /// what is there is lent out, as a tile where `rect` has it, and put back.
    pub fn for_each_tile_mut(&mut self, rect: IRect, mut f: impl FnMut(&mut TileData, IRect)) {
        let r = rect.intersect(self.bounds());
        if self.goes_round() && r != rect {
            for (piece, [dx, dy]) in self.pieces(rect) {
                if (dx, dy) == (0, 0) {
                    self.visit_mut(piece, &mut f);
                    continue;
                }
                for (tx, ty) in tiles_over(piece) {
                    let part = tile_rect(tx, ty).intersect(piece);
                    let mut lent = self.borrowed(part, [dx, dy]);
                    f(&mut lent, part);
                    for y in part.y0..part.y1 {
                        for x in part.x0..part.x1 {
                            self.put(x - dx, y - dy, lent[tile_index(x, y)]);
                        }
                    }
                }
            }
            return;
        }
        self.visit_mut(r, &mut f);
    }

    /// The same, several tiles at once if the part is large: for work that
    /// needs nothing of what was done to the tiles before.
    pub fn each_tile_mut(&mut self, rect: IRect, f: impl Fn(&mut TileData, IRect) + Sync) {
        let r = rect.intersect(self.bounds());
        if r.area() < MANY || self.goes_round() && r != rect {
            return self.for_each_tile_mut(rect, f);
        }
        let places = tiles_over(r).into_iter().filter_map(|(tx, ty)| Some((self.slot(tx, ty)?, tile_rect(tx, ty).intersect(r))));
        let places: Vec<_> = places.collect();
        let mut lent: Vec<_> = places.into_iter().map(|(i, r)| (i, r, self.tiles[i].take())).collect();
        lent.par_iter_mut().for_each(|(_, r, tile)| f(Arc::make_mut(tile.get_or_insert_with(blank_tile)), *r));
        lent.into_iter().for_each(|(i, _, tile)| self.tiles[i] = tile);
    }

    /// What is at a part of a tile past the edge, laid out as in that tile.
    fn borrowed(&self, part: IRect, [dx, dy]: [i32; 2]) -> Box<TileData> {
        let mut lent = Box::new([PX_ZERO; TILE_AREA]);
        for y in part.y0..part.y1 {
            for x in part.x0..part.x1 {
                lent[tile_index(x, y)] = self.get(x - dx, y - dy);
            }
        }
        lent
    }

    fn visit_mut(&mut self, r: IRect, f: &mut impl FnMut(&mut TileData, IRect)) {
        if r.is_empty() {
            return;
        }
        for ty in (r.y0 >> TILE_SHIFT)..=((r.y1 - 1) >> TILE_SHIFT) {
            for tx in (r.x0 >> TILE_SHIFT)..=((r.x1 - 1) >> TILE_SHIFT) {
                let tr = tile_rect(tx, ty).intersect(r);
                f(self.tile_mut(tx, ty), tr);
            }
        }
    }

    /// Like [`Self::for_each_tile_mut`] but read-only; unallocated tiles are skipped.
    pub fn for_each_tile(&self, rect: IRect, mut f: impl FnMut(&TileData, IRect)) {
        let r = rect.intersect(self.bounds());
        if self.goes_round() && r != rect {
            for (piece, by) in self.pieces(rect) {
                if by == [0, 0] {
                    self.visit(piece, &mut f);
                    continue;
                }
                for (tx, ty) in tiles_over(piece) {
                    let part = tile_rect(tx, ty).intersect(piece);
                    f(&self.borrowed(part, by), part);
                }
            }
            return;
        }
        self.visit(r, &mut f);
    }

    fn visit(&self, r: IRect, f: &mut impl FnMut(&TileData, IRect)) {
        if r.is_empty() {
            return;
        }
        for ty in (r.y0 >> TILE_SHIFT)..=((r.y1 - 1) >> TILE_SHIFT) {
            for tx in (r.x0 >> TILE_SHIFT)..=((r.x1 - 1) >> TILE_SHIFT) {
                if let Some(t) = self.tile(tx, ty) {
                    f(t, tile_rect(tx, ty).intersect(r));
                }
            }
        }
    }

    /// Copy a rectangle into a float buffer (row-major, `rect.width()` wide).
    /// Anything outside the layer reads as transparent.
    pub fn read_rect(&self, rect: IRect, out: &mut Vec<Pf>) {
        out.clear();
        out.resize(rect.area().max(0) as usize, PF_ZERO);
        let w = rect.width();
        self.for_each_tile(rect, |t, r| {
            for y in r.y0..r.y1 {
                let row = ((y - rect.y0) * w) as usize;
                for x in r.x0..r.x1 {
                    out[row + (x - rect.x0) as usize] = px_to_f(t[tile_index(x, y)]);
                }
            }
        });
    }

    /// Write a float buffer produced by [`Self::read_rect`] back, clipped to `clip`.
    pub fn write_rect(&mut self, rect: IRect, data: &[Pf], clip: IRect) {
        let w = rect.width();
        self.for_each_tile_mut(rect.intersect(clip), |t, r| {
            for y in r.y0..r.y1 {
                let row = ((y - rect.y0) * w) as usize;
                for x in r.x0..r.x1 {
                    t[tile_index(x, y)] = f_to_px(data[row + (x - rect.x0) as usize]);
                }
            }
        });
    }

    pub fn fill_rect(&mut self, rect: IRect, p: Px) {
        let r = rect.intersect(self.bounds());
        if r.is_empty() {
            return;
        }
        // Tiles covered completely all point at one block of memory, so a
        // filled background costs next to nothing until it is painted on.
        let mut solid: Option<Arc<TileData>> = None;
        for ty in (r.y0 >> TILE_SHIFT)..=((r.y1 - 1) >> TILE_SHIFT) {
            for tx in (r.x0 >> TILE_SHIFT)..=((r.x1 - 1) >> TILE_SHIFT) {
                let whole = tile_rect(tx, ty);
                let part = whole.intersect(r);
                if part == whole {
                    let tile = if p == PX_ZERO { None } else { Some(solid.get_or_insert_with(|| Arc::new([p; TILE_AREA])).clone()) };
                    self.set_tile(tx, ty, tile);
                    continue;
                }
                let t = self.tile_mut(tx, ty);
                for y in part.y0..part.y1 {
                    for x in part.x0..part.x1 {
                        t[tile_index(x, y)] = p;
                    }
                }
            }
        }
    }

    pub fn fill(&mut self, p: Px) {
        self.fill_rect(self.bounds(), p);
    }

    /// Release tiles in `rect` that have become fully transparent.
    pub fn compact(&mut self, rect: IRect) {
        let r = rect.intersect(self.bounds());
        if r.is_empty() {
            return;
        }
        for ty in (r.y0 >> TILE_SHIFT)..=((r.y1 - 1) >> TILE_SHIFT) {
            for tx in (r.x0 >> TILE_SHIFT)..=((r.x1 - 1) >> TILE_SHIFT) {
                let i = (ty * self.tw + tx) as usize;
                if let Some(t) = &self.tiles[i]
                    && t.iter().all(|p| *p == PX_ZERO)
                {
                    self.tiles[i] = None;
                }
            }
        }
    }

    /// Bounding rectangle of the tiles that are not shared with `other`.
    /// Returns the full bounds if the two layers differ in size.
    pub fn diff_rect(&self, other: &TileLayer) -> IRect {
        if self.w != other.w || self.h != other.h {
            return self.bounds().union(other.bounds());
        }
        let mut out = IRect::EMPTY;
        for ty in 0..self.th {
            for tx in 0..self.tw {
                let i = (ty * self.tw + tx) as usize;
                let same = match (&self.tiles[i], &other.tiles[i]) {
                    (None, None) => true,
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    _ => false,
                };
                if !same {
                    out.add(tile_rect(tx, ty));
                }
            }
        }
        out.intersect(self.bounds())
    }

    /// Whether it holds the same picture, pixel for pixel.
    pub fn same_as(&self, other: &TileLayer) -> bool {
        (self.w, self.h) == (other.w, other.h)
            && self.tiles.iter().zip(&other.tiles).all(|two| match two {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
                (Some(one), None) | (None, Some(one)) => one.iter().all(|p| *p == PX_ZERO),
                (None, None) => true,
            })
    }

    /// Bounding rectangle of the tiles that hold anything at all.
    pub fn allocated_bounds(&self) -> IRect {
        let mut out = IRect::EMPTY;
        for ty in 0..self.th {
            for tx in 0..self.tw {
                if self.tiles[(ty * self.tw + tx) as usize].is_some() {
                    out.add(tile_rect(tx, ty));
                }
            }
        }
        out.intersect(self.bounds())
    }

    /// Bounding box of all pixels with coverage, if any.
    pub fn content_bounds(&self) -> IRect {
        // From each side in, as far as the first tiles with something in
        // them: what lies between them need not be looked at.
        let first = |mut lines: Box<dyn Iterator<Item = i32>>, upright: bool, back: bool| {
            lines.find_map(|line| {
                let along = if upright { 0..self.th } else { 0..self.tw };
                let tiles = along.filter_map(|i| if upright { self.tile(line, i) } else { self.tile(i, line) });
                let edge = |t: &TileData| {
                    (0..TILE).find(|i| {
                        let i = if back { TILE_MASK - i } else { *i };
                        (0..TILE).any(|j| t[if upright { j * TILE + i } else { i * TILE + j } as usize][3] != 0)
                    })
                };
                let near = tiles.filter_map(edge).min()?;
                Some((line << TILE_SHIFT) + if back { TILE - near } else { near })
            })
        };
        let Some(y0) = first(Box::new(0..self.th), false, false) else { return IRect::EMPTY };
        let y1 = first(Box::new((0..self.th).rev()), false, true).unwrap_or(y0);
        let x0 = first(Box::new(0..self.tw), true, false).unwrap_or(0);
        let x1 = first(Box::new((0..self.tw).rev()), true, true).unwrap_or(x0);
        IRect::new(x0, y0, x1, y1)
    }

    /// A new layer of size `nw`×`nh` whose pixel `(x, y)` is this layer's
    /// pixel `(x - dx, y - dy)`. Used for moving content and resizing the canvas.
    pub fn shifted(&self, nw: i32, nh: i32, dx: i32, dy: i32) -> TileLayer {
        let mut out = TileLayer::new(nw, nh);
        if dx & TILE_MASK == 0 && dy & TILE_MASK == 0 {
            // Tile-aligned: move whole tiles without copying pixels. Tiles on
            // the right/bottom edge may carry pixels past the new bounds, so
            // those are trimmed below.
            let (tdx, tdy) = (dx >> TILE_SHIFT, dy >> TILE_SHIFT);
            for ty in 0..self.th {
                for tx in 0..self.tw {
                    if let Some(t) = self.tile_arc(tx, ty) {
                        out.set_tile(tx + tdx, ty + tdy, Some(t.clone()));
                    }
                }
            }
            out.trim_outside();
            return out;
        }
        let dst = out.bounds().intersect(self.bounds().translate(dx, dy));
        let coords = tiles_over(dst);
        let tiles: Vec<Option<Arc<TileData>>> = coords
            .par_iter()
            .map(|&(tx, ty)| {
                // What comes together in a tile lies in up to four.
                let part = tile_rect(tx, ty).intersect(dst).translate(-dx, -dy);
                let from = tiles_over(part);
                let first = self.tile_arc(from[0].0, from[0].1);
                if first.is_none() && from.iter().all(|t| self.tile(t.0, t.1).is_none()) {
                    return None;
                }
                // The same flat one all over, as of a plain background.
                if let Some(one) = first
                    && part.area() == TILE_AREA as i64
                    && from[1..].iter().all(|t| self.tile_arc(t.0, t.1).is_some_and(|a| Arc::ptr_eq(a, one)))
                    && one.iter().all(|p| *p == one[0])
                {
                    return Some(one.clone());
                }
                let mut tile = blank_tile();
                let out = Arc::make_mut(&mut tile);
                let mut any = false;
                for (sx, sy) in from {
                    let Some(src) = self.tile(sx, sy) else { continue };
                    let r = tile_rect(sx, sy).intersect(part);
                    for y in r.y0..r.y1 {
                        let (i, to) = (tile_index(r.x0, y), tile_index(r.x0 + dx, y + dy));
                        let row = &src[i..i + r.width() as usize];
                        any |= row.iter().any(|p| p[3] != 0);
                        out[to..to + row.len()].copy_from_slice(row);
                    }
                }
                any.then_some(tile)
            })
            .collect();
        for ((tx, ty), tile) in coords.into_iter().zip(tiles) {
            out.set_tile(tx, ty, tile);
        }
        out
    }

    /// Zero any pixels in edge tiles that lie outside the layer bounds.
    fn trim_outside(&mut self) {
        let (w, h) = (self.w, self.h);
        if w & TILE_MASK == 0 && h & TILE_MASK == 0 {
            return;
        }
        for ty in 0..self.th {
            for tx in 0..self.tw {
                if (tx < self.tw - 1 || w & TILE_MASK == 0) && (ty < self.th - 1 || h & TILE_MASK == 0) {
                    continue;
                }
                let i = (ty * self.tw + tx) as usize;
                let Some(arc) = &mut self.tiles[i] else { continue };
                let (ox, oy) = (tx << TILE_SHIFT, ty << TILE_SHIFT);
                let dirty = (0..TILE_AREA).any(|k| {
                    let (x, y) = (ox + (k as i32 & TILE_MASK), oy + (k as i32 >> TILE_SHIFT));
                    (x >= w || y >= h) && arc[k] != PX_ZERO
                });
                if dirty {
                    let t = Arc::make_mut(arc);
                    for (k, p) in t.iter_mut().enumerate() {
                        let (x, y) = (ox + (k as i32 & TILE_MASK), oy + (k as i32 >> TILE_SHIFT));
                        if x >= w || y >= h {
                            *p = PX_ZERO;
                        }
                    }
                }
            }
        }
    }

    /// Build a new layer by pulling each destination pixel from a source
    /// coordinate (used for flips and quarter-turn rotations).
    pub fn remapped(&self, nw: i32, nh: i32, src_of: impl Fn(i32, i32) -> (i32, i32) + Sync) -> TileLayer {
        let mut out = TileLayer::new(nw, nh);
        let src = self;
        let b = out.bounds();
        out.each_tile_mut(b, |t, r| {
            for y in r.y0..r.y1 {
                for x in r.x0..r.x1 {
                    let (sx, sy) = src_of(x, y);
                    t[tile_index(x, y)] = src.get(sx, sy);
                }
            }
        });
        out.compact(b);
        out
    }

    /// From 8-bit straight-alpha RGBA (as the system clipboard provides).
    pub fn from_rgba8(w: i32, h: i32, data: &[u8]) -> TileLayer {
        assert_eq!(data.len(), (w as usize) * (h as usize) * 4);
        let mut out = TileLayer::new(w, h);
        let b = out.bounds();
        out.for_each_tile_mut(b, |t, r| {
            for y in r.y0..r.y1 {
                for x in r.x0..r.x1 {
                    let i = (y as usize * w as usize + x as usize) * 4;
                    let a = data[i + 3] as u32;
                    // 8-bit -> 16-bit is ×257; premultiply with rounding.
                    let ch = |c: u8| ((c as u32 * 257 * a + 127) / 255) as u16;
                    t[tile_index(x, y)] = [ch(data[i]), ch(data[i + 1]), ch(data[i + 2]), (a * 257) as u16];
                }
            }
        });
        out.compact(b);
        out
    }

    /// To 8-bit straight-alpha RGBA.
    pub fn to_rgba8(&self) -> Vec<u8> {
        let mut out = vec![0u8; (self.w as usize) * (self.h as usize) * 4];
        let w = self.w;
        self.for_each_tile(self.bounds(), |t, r| {
            for y in r.y0..r.y1 {
                for x in r.x0..r.x1 {
                    let p = t[tile_index(x, y)];
                    let i = (y as usize * w as usize + x as usize) * 4;
                    out[i..i + 4].copy_from_slice(&px_to_rgba8(p));
                }
            }
        });
        out
    }
}

/// Un-premultiply a stored pixel to 8-bit straight alpha.
#[inline]
pub fn px_to_rgba8(p: Px) -> [u8; 4] {
    let a = p[3] as u32;
    if a == 0 {
        return [0; 4];
    }
    let ch = |c: u16| ((c as u32 * 255 + a / 2) / a).min(255) as u8;
    [ch(p[0]), ch(p[1]), ch(p[2]), ((a + 128) / 257) as u8]
}

#[inline]
pub fn tile_rect(tx: i32, ty: i32) -> IRect {
    IRect::new(tx << TILE_SHIFT, ty << TILE_SHIFT, (tx + 1) << TILE_SHIFT, (ty + 1) << TILE_SHIFT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_ops() {
        let a = IRect::new(0, 0, 10, 10);
        let b = IRect::new(5, 5, 20, 8);
        assert_eq!(a.intersect(b), IRect::new(5, 5, 10, 8));
        assert_eq!(a.union(b), IRect::new(0, 0, 20, 10));
        assert!(a.intersect(IRect::new(10, 0, 12, 4)).is_empty());
        assert_eq!(IRect::EMPTY.union(b), b);
        assert!(IRect::around(5.0, 5.0, 2.0).contains(3, 3));
    }

    #[test]
    fn get_put_and_sparse_allocation() {
        let mut l = TileLayer::new(200, 100);
        assert_eq!(l.tiles_wide(), 4);
        assert_eq!(l.tiles_high(), 2);
        assert_eq!(l.allocated_tiles(), 0);
        l.put(130, 70, [1, 2, 3, 4]);
        assert_eq!(l.get(130, 70), [1, 2, 3, 4]);
        assert_eq!(l.get(131, 70), PX_ZERO);
        assert_eq!(l.allocated_tiles(), 1);
        // Out of bounds is ignored / transparent.
        l.put(-1, 0, [9; 4]);
        l.put(200, 0, [9; 4]);
        assert_eq!(l.get(-1, 0), PX_ZERO);
        assert_eq!(l.allocated_tiles(), 1);
    }

    #[test]
    fn clone_is_copy_on_write() {
        let mut a = TileLayer::new(128, 128);
        a.put(1, 1, [10, 10, 10, 10]);
        let snapshot = a.clone();
        assert!(a.diff_rect(&snapshot).is_empty());
        a.put(100, 100, [5, 5, 5, 5]);
        assert_eq!(snapshot.get(100, 100), PX_ZERO, "snapshot must not see later edits");
        assert_eq!(a.diff_rect(&snapshot), IRect::new(64, 64, 128, 128));
        // The untouched tile is still physically shared.
        assert!(Arc::ptr_eq(a.tile_arc(0, 0).unwrap(), snapshot.tile_arc(0, 0).unwrap()));
    }

    #[test]
    fn read_write_rect_roundtrip_with_padding() {
        let mut l = TileLayer::new(100, 100);
        l.fill_rect(IRect::new(60, 60, 70, 70), [65535, 0, 0, 65535]);
        let r = IRect::new(55, 55, 110, 75);
        let mut buf = Vec::new();
        l.read_rect(r, &mut buf);
        assert_eq!(buf.len(), (55 * 20) as usize);
        assert_eq!(buf[0], PF_ZERO);
        assert_eq!(buf[(5 * 55 + 5) as usize], [1.0, 0.0, 0.0, 1.0]);
        let mut m = TileLayer::new(100, 100);
        m.write_rect(r, &buf, m.bounds());
        assert_eq!(m.get(65, 65), [65535, 0, 0, 65535]);
        assert_eq!(m.get(59, 65), PX_ZERO);
    }

    #[test]
    fn rgba8_roundtrip() {
        let (w, h) = (70, 9);
        let mut src = vec![0u8; (w * h * 4) as usize];
        for (i, p) in src.chunks_exact_mut(4).enumerate() {
            let a = [0u8, 1, 127, 128, 254, 255][i % 6];
            p.copy_from_slice(&[(i * 7) as u8, (i * 13) as u8, (i * 29) as u8, a]);
            if a == 0 {
                p[..3].fill(0);
            }
        }
        let l = TileLayer::from_rgba8(w, h, &src);
        assert_eq!(l.to_rgba8(), src, "8-bit data must survive the 16-bit premultiplied round trip");
    }

    #[test]
    fn shifted_moves_pixels_and_clips() {
        let mut l = TileLayer::new(100, 100);
        l.put(10, 10, [7, 7, 7, 7]);
        l.put(99, 99, [8, 8, 8, 8]);
        let s = l.shifted(100, 100, 5, -3);
        assert_eq!(s.get(15, 7), [7, 7, 7, 7]);
        assert_eq!(s.get(10, 10), PX_ZERO);
        assert_eq!(s.content_bounds(), IRect::new(15, 7, 16, 8));
        // Tile-aligned fast path must give the same answer as the slow path,
        // including trimming what falls outside the new bounds.
        let t = l.shifted(100, 100, 64, 0);
        assert_eq!(t.get(74, 10), [7, 7, 7, 7]);
        assert_eq!(t.content_bounds(), IRect::new(74, 10, 75, 11));
        let grown = l.shifted(164, 100, 64, 0);
        assert_eq!(grown.get(163, 99), [8, 8, 8, 8]);
        // Put together from up to four tiles, every pixel is where it should be.
        let mut full = TileLayer::new(200, 150);
        for (x, y) in (0..150).flat_map(|y| (0..200).map(move |x| (x, y))).filter(|(x, y)| x < &130 || y < &64) {
            full.put(x, y, [x as u16, y as u16, 1, 9]);
        }
        for (w, h, dx, dy) in [(200, 150, 5, -3), (90, 300, -70, 80), (260, 200, 1, 127), (200, 150, 300, 0)] {
            let s = full.shifted(w, h, dx, dy);
            assert!((0..h).all(|y| (0..w).all(|x| s.get(x, y) == full.get(x - dx, y - dy))), "{dx} {dy}");
        }
        // A plain background stays one tile.
        full.fill([5, 5, 5, 65535]);
        let s = full.shifted(200, 150, 7, 9);
        assert!(Arc::ptr_eq(s.tile_arc(1, 1).unwrap(), full.tile_arc(0, 0).unwrap()));
    }

    #[test]
    fn compact_releases_blank_tiles() {
        let mut l = TileLayer::new(64, 64);
        l.put(3, 3, [1, 1, 1, 1]);
        l.put(3, 3, PX_ZERO);
        assert_eq!(l.allocated_tiles(), 1);
        l.compact(l.bounds());
        assert_eq!(l.allocated_tiles(), 0);
    }

    #[test]
    fn fills_share_whole_tiles_and_stay_inside_the_layer() {
        // 200×150: three whole tiles across and two down fit inside.
        let mut l = TileLayer::new(200, 150);
        let white = [65535; 4];
        l.fill(white);
        let a = l.tile_arc(0, 0).unwrap();
        let b = l.tile_arc(2, 1).unwrap();
        assert!(Arc::ptr_eq(a, b), "whole tiles share storage");
        assert_eq!(l.get(199, 149), white);
        // Edge tiles are their own, with nothing outside the layer bounds.
        let edge = l.tile(3, 2).unwrap();
        assert_eq!(edge[tile_index(199, 149)], white);
        assert_eq!(edge[tile_index(200, 149)], PX_ZERO);
        assert_eq!(edge[tile_index(199, 150)], PX_ZERO);
        // Painting on a shared tile leaves the others alone.
        l.put(5, 5, [1, 2, 3, 4]);
        assert_eq!(l.get(5, 5), [1, 2, 3, 4]);
        assert_eq!(l.get(70, 5), white);
        // Filling with nothing releases whole tiles.
        l.fill_rect(IRect::new(0, 0, 128, 64), PX_ZERO);
        assert!(l.tile(0, 0).is_none() && l.tile(1, 0).is_none() && l.tile(2, 0).is_some());
        // A partial fill only touches its pixels.
        let mut m = TileLayer::new(200, 150);
        m.fill_rect(IRect::new(10, 10, 20, 20), white);
        assert_eq!(m.allocated_tiles(), 1);
        assert_eq!(m.get(9, 10), PX_ZERO);
        assert_eq!(m.get(10, 10), white);
        assert_eq!(m.content_bounds(), IRect::new(10, 10, 20, 20));
    }
}
