//! Selections: the part of the image that edits may touch.
//!
//! A selection holds one coverage byte per pixel — 0 for untouched, 255 for
//! fully selected, values in between along soft or anti-aliased edges. Like
//! the layers it is stored in 64×64 tiles, and tiles that are all 0 or all
//! 255 take no memory. It is never changed in place: a new selection replaces
//! the old one, so undo snapshots simply share it.
//!
//! Shapes are first drawn into a dense [`Mask`] covering just their bounding
//! box, which is where feathering happens, and then turned into tiles.

use crate::blend::{BlendMode, blend};
use crate::color::{PX_ZERO, Rgba, f_to_px, lerp_pf, over_pf, px_to_f, scale_pf};
use crate::tiles::{IRect, TILE, TILE_AREA, TILE_SHIFT, TileData, TileLayer, tile_index, tile_rect, tiles_over};
use eframe::egui::Vec2;
use rayon::prelude::*;
use std::sync::{Arc, OnceLock};

pub type MaskData = [u8; TILE_AREA];

/// One tile's worth of a selection.
#[derive(Clone, Copy)]
pub enum MaskTile<'a> {
    Empty,
    Full,
    Partial(&'a MaskData),
}

impl MaskTile<'_> {
    /// Coverage of the pixel at a tile index.
    #[inline(always)]
    pub fn at(&self, i: usize) -> u8 {
        match self {
            MaskTile::Empty => 0,
            MaskTile::Full => 255,
            MaskTile::Partial(d) => d[i],
        }
    }
}

#[derive(Clone)]
enum Slot {
    Empty,
    Full,
    Partial(Arc<MaskData>),
}

/// How a newly drawn area combines with the selection already there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SelectOp {
    Replace,
    Add,
    Subtract,
    Intersect,
}

impl SelectOp {
    pub const ALL: [SelectOp; 4] = [SelectOp::Replace, SelectOp::Add, SelectOp::Subtract, SelectOp::Intersect];

    pub fn name(self) -> &'static str {
        match self {
            SelectOp::Replace => "Replace",
            SelectOp::Add => "Add",
            SelectOp::Subtract => "Subtract",
            SelectOp::Intersect => "Intersect",
        }
    }
}

/// A change to the outline of what is selected.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Reshape {
    /// Take in everything within so many pixels of the selection.
    Grow(i32),
    /// Give up everything within so many pixels of the selection's edge —
    /// the image's own edges too, if `from_edges`.
    Shrink { by: i32, from_edges: bool },
    /// Soften the edge over roughly so many pixels either side of it.
    Feather(f32),
    /// Keep only a band of this width along the edge.
    Border(i32),
}

impl Reshape {
    pub fn label(self) -> &'static str {
        match self {
            Reshape::Grow(_) => "Grow selection",
            Reshape::Shrink { .. } => "Shrink selection",
            Reshape::Feather(_) => "Feather selection",
            Reshape::Border(_) => "Border selection",
        }
    }
}

// ------------------------------------------------------------------ mask

/// A dense coverage buffer over a rectangle of the image, row by row.
pub struct Mask {
    pub rect: IRect,
    pub data: Vec<u8>,
}

/// Add `weight` times the length of `[x0, x1)` falling in each pixel of
/// `acc`, whose first pixel is at `left`.
fn add_span(acc: &mut [f32], left: i32, x0: f32, x1: f32, weight: f32) {
    let x0 = (x0 - left as f32).max(0.0);
    let x1 = (x1 - left as f32).min(acc.len() as f32);
    if x1 <= x0 {
        return;
    }
    let (i0, i1) = (x0.floor() as usize, (x1.ceil() as usize).min(acc.len()));
    if i1 - i0 <= 1 {
        acc[i0] += (x1 - x0) * weight;
        return;
    }
    acc[i0] += (i0 as f32 + 1.0 - x0) * weight;
    for a in &mut acc[i0 + 1..i1 - 1] {
        *a += weight;
    }
    acc[i1 - 1] += (x1 - (i1 - 1) as f32) * weight;
}

/// One pass of a box blur along a line, repeating the end values beyond the
/// ends.
fn blur_line(line: &mut [u8], k: usize, tmp: &mut Vec<u8>) {
    tmp.clear();
    tmp.extend_from_slice(line);
    let window = 2 * k as u32 + 1;
    let last = line.len() as isize - 1;
    let at = |i: isize| tmp[i.clamp(0, last) as usize] as u32;
    let k = k as isize;
    let mut sum: u32 = (-k..=k).map(at).sum();
    for (i, v) in line.iter_mut().enumerate() {
        *v = ((sum + window / 2) / window) as u8;
        sum = sum + at(i as isize + k + 1) - at(i as isize - k);
    }
}

/// Rows `w` long as columns, and columns as rows.
fn on_its_side(data: &[u8], w: usize) -> Vec<u8> {
    let h = data.len() / w;
    let mut out = vec![0u8; data.len()];
    // So many rows at a time that what they are made from stays at hand.
    const SIDE: usize = 64;
    out.par_chunks_mut(h * SIDE).enumerate().for_each(|(band, rows)| {
        for top in (0..h).step_by(SIDE) {
            for (i, row) in rows.chunks_mut(h).enumerate() {
                let x = band * SIDE + i;
                row.iter_mut().enumerate().skip(top).take(SIDE).for_each(|(y, v)| *v = data[y * w + x]);
            }
        }
    });
    out
}

/// Raise each of `to` to what `from` has there, if that is more.
fn raise(to: &mut [u8], from: &[u8]) {
    to.iter_mut().zip(from).for_each(|(a, b)| *a = (*a).max(*b));
}

/// Have each take the largest within `k` places of it. What lies beyond the
/// ends counts as nothing.
fn widen(line: &mut [u8], k: usize, tmp: &mut Vec<u8>) {
    for _ in 0..k {
        tmp.clear();
        tmp.extend_from_slice(line);
        let n = line.len();
        raise(&mut line[1..], &tmp[..n - 1]);
        raise(&mut line[..n - 1], &tmp[1..]);
    }
}

impl Mask {
    /// Every pixel of `out` takes the strongest coverage found within `r`
    /// pixels of it. Beyond this mask's rectangle there is none to find.
    pub fn dilated(&self, r: i32, out: IRect) -> Mask {
        let mut result = Mask::new(out);
        if out.is_empty() || self.rect.is_empty() {
            return result;
        }
        let r = r.max(0);
        let (w, sw) = (out.width() as usize, self.rect.width() as usize);
        // Half the width of a disc of that radius, row by row from its middle.
        let half: Vec<usize> = (0..=r).map(|dy| ((r * r + r - dy * dy) as f32).sqrt() as usize).collect();
        let most = half[0];
        // The rows as they lie over those that are made, with room for the
        // disc either side, and which there is anything on.
        let wide = w + 2 * most;
        let first = out.x0 - most as i32;
        let (a, b) = (self.rect.x0.max(first), self.rect.x1.min(first + wide as i32));
        if a >= b {
            return result;
        }
        let live: Vec<bool> = self.data.par_chunks(sw).map(|row| row.iter().any(|v| *v != 0)).collect();
        let lay = |line: &mut [u8], y: i32| {
            if y >= self.rect.y0 && y < self.rect.y1 && live[(y - self.rect.y0) as usize] {
                let row = &self.data[(y - self.rect.y0) as usize * sw..][..sw];
                raise(
                    &mut line[(a - first) as usize..(b - first) as usize],
                    &row[(a - self.rect.x0) as usize..(b - self.rect.x0) as usize],
                );
            }
        };
        // From the middle row of the disc outwards: what the rows before made
        // is widened by as much as they are wider than the next.
        result.data.par_chunks_mut(w).enumerate().for_each_init(
            || (Vec::new(), Vec::new()),
            |(line, tmp), (row, dst)| {
                let y = out.y0 + row as i32;
                line.clear();
                line.resize(wide, 0u8);
                lay(line, y);
                for dy in 1..=r as usize {
                    widen(line, half[dy - 1] - half[dy], tmp);
                    lay(line, y - dy as i32);
                    lay(line, y + dy as i32);
                }
                widen(line, half[r as usize], tmp);
                dst.copy_from_slice(&line[most..most + w]);
            },
        );
        result
    }

    /// Nothing selected, over `rect`.
    pub fn new(rect: IRect) -> Self {
        Self { rect, data: vec![0; rect.area().max(0) as usize] }
    }

    /// A rectangle, fully selected.
    pub fn filled(rect: IRect) -> Self {
        Self { rect, data: vec![255; rect.area().max(0) as usize] }
    }

    /// Coverage at a pixel; zero outside the mask's rectangle.
    #[inline]
    pub fn get(&self, x: i32, y: i32) -> u8 {
        let r = self.rect;
        if x < r.x0 || y < r.y0 || x >= r.x1 || y >= r.y1 {
            return 0;
        }
        self.data[((y - r.y0) * r.width() + (x - r.x0)) as usize]
    }

    /// The ellipse inscribed in the box with corners `a` and `b`.
    pub fn ellipse(a: Vec2, b: Vec2, clip: IRect, antialias: bool) -> Self {
        let (min, max) = (a.min(b), a.max(b));
        let mut mask = Mask::new(IRect::covering(min.x, min.y, max.x, max.y).intersect(clip));
        let (c, r) = ((min + max) * 0.5, (max - min) * 0.5);
        if r.x > 0.0 && r.y > 0.0 {
            mask.scan(antialias, |y, spans| {
                let d = (y - c.y) / r.y;
                if d.abs() < 1.0 {
                    let half = r.x * (1.0 - d * d).sqrt();
                    spans.push((c.x - half, c.x + half));
                }
            });
        }
        mask
    }

    /// The inside of a closed outline. Where the outline crosses itself,
    /// everything it encloses counts as inside.
    pub fn polygon(points: &[Vec2], clip: IRect, antialias: bool) -> Self {
        let (mut min, mut max) = (Vec2::splat(f32::INFINITY), Vec2::splat(f32::NEG_INFINITY));
        for p in points {
            min = min.min(*p);
            max = max.max(*p);
        }
        if points.len() < 3 {
            return Mask::new(IRect::EMPTY);
        }
        let mut mask = Mask::new(IRect::covering(min.x, min.y, max.x, max.y).intersect(clip));
        // Each edge from its upper to its lower end, and which way it ran.
        let edges: Vec<(Vec2, Vec2, i32)> = (0..points.len())
            .filter_map(|i| {
                let (p, q) = (points[i], points[(i + 1) % points.len()]);
                if p.y == q.y {
                    None
                } else if p.y < q.y {
                    Some((p, q, 1))
                } else {
                    Some((q, p, -1))
                }
            })
            .collect();
        let mut crossings: Vec<(f32, i32)> = Vec::new();
        mask.scan(antialias, |y, spans| {
            crossings.clear();
            for &(lo, hi, dir) in &edges {
                if y >= lo.y && y < hi.y {
                    let t = (y - lo.y) / (hi.y - lo.y);
                    crossings.push((lo.x + (hi.x - lo.x) * t, dir));
                }
            }
            crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
            let (mut winding, mut start) = (0, 0.0);
            for &(x, dir) in &crossings {
                if winding == 0 {
                    start = x;
                }
                winding += dir;
                if winding == 0 {
                    spans.push((start, x));
                }
            }
        });
        mask
    }

    /// Fill the mask from spans: `spans_at` reports the stretches covered
    /// along a horizontal line at height `y`. Anti-aliasing samples four
    /// lines to the pixel and measures the spans' ends exactly; without it a
    /// pixel is in or out by its centre.
    fn scan(&mut self, antialias: bool, mut spans_at: impl FnMut(f32, &mut Vec<(f32, f32)>)) {
        let w = self.rect.width() as usize;
        if w == 0 {
            return;
        }
        let sub = if antialias { 4 } else { 1 };
        let mut acc = vec![0f32; w];
        let mut spans = Vec::new();
        for y in self.rect.y0..self.rect.y1 {
            acc.fill(0.0);
            for k in 0..sub {
                spans.clear();
                spans_at(y as f32 + (k as f32 + 0.5) / sub as f32, &mut spans);
                for &(x0, x1) in &spans {
                    if antialias {
                        add_span(&mut acc, self.rect.x0, x0, x1, 1.0 / sub as f32);
                    } else {
                        add_span(&mut acc, self.rect.x0, (x0 - 0.5).ceil(), (x1 - 0.5).ceil(), 1.0);
                    }
                }
            }
            let row = &mut self.data[(y - self.rect.y0) as usize * w..][..w];
            for (o, a) in row.iter_mut().zip(&acc) {
                *o = (a.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
        }
    }

    /// Soften the edge over roughly `radius` pixels either side of it. The
    /// mask grows to hold the blur, but never beyond `clip` — and the image
    /// edge itself stays hard, so feathering a selection that reaches it does
    /// not fade the border.
    pub fn feathered(self, radius: f32, clip: IRect) -> Mask {
        if radius < 0.5 || self.rect.is_empty() {
            return self;
        }
        // Three box blurs come close to a Gaussian of this deviation.
        let sigma = radius * 0.5;
        let k = ((((4.0 * sigma * sigma + 1.0).sqrt() - 1.0) * 0.5).round() as usize).max(1);
        let rect = self.rect.expand(3 * k as i32).intersect(clip);
        let (w, h) = (rect.width() as usize, rect.height() as usize);
        let mut out = Mask::new(rect);
        for y in self.rect.y0.max(rect.y0)..self.rect.y1.min(rect.y1) {
            for x in self.rect.x0.max(rect.x0)..self.rect.x1.min(rect.x1) {
                out.data[(y - rect.y0) as usize * w + (x - rect.x0) as usize] = self.get(x, y);
            }
        }
        if w == 0 || h == 0 {
            return out;
        }
        let blur = |data: &mut [u8], w: usize| {
            data.par_chunks_mut(w).for_each_init(Vec::new, |tmp, line| (0..3).for_each(|_| blur_line(line, k, tmp)));
        };
        blur(&mut out.data, w);
        let mut turned = on_its_side(&out.data, w);
        blur(&mut turned, h);
        out.data = on_its_side(&turned, h);
        out
    }
}

// ------------------------------------------------------------- selection

/// A straight piece of a selection's boundary, along pixel edges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seg {
    pub x: i32,
    pub y: i32,
    pub len: i32,
    pub vertical: bool,
}

/// The boundary, tile by tile so that only what is on screen need be drawn.
struct Outline {
    segs: Vec<Seg>,
    /// Where each tile's segments start in `segs`, plus a final end mark.
    start: Vec<u32>,
}

pub struct Selection {
    w: i32,
    h: i32,
    tw: i32,
    th: i32,
    tiles: Vec<Slot>,
    /// Bounding box of everything with any coverage.
    bounds: IRect,
    outline: OnceLock<Outline>,
}

/// Call `emit(start, end)` for each run of `0..n` over which `edge` holds.
fn runs(n: i32, edge: impl Fn(i32) -> bool, mut emit: impl FnMut(i32, i32)) {
    let mut i = 0;
    while i < n {
        if edge(i) {
            let start = i;
            while i < n && edge(i) {
                i += 1;
            }
            emit(start, i);
        } else {
            i += 1;
        }
    }
}

impl Selection {
    fn blank(w: i32, h: i32) -> Self {
        let (w, h) = (w.max(1), h.max(1));
        let (tw, th) = ((w + TILE - 1) >> TILE_SHIFT, (h + TILE - 1) >> TILE_SHIFT);
        Self { w, h, tw, th, tiles: vec![Slot::Empty; (tw * th) as usize], bounds: IRect::EMPTY, outline: OnceLock::new() }
    }

    /// Store one tile's coverage and note what it adds to the bounds.
    /// Coverage outside the image is dropped.
    fn put(&mut self, tx: i32, ty: i32, mut data: Box<MaskData>) {
        let (ox, oy) = (tx << TILE_SHIFT, ty << TILE_SHIFT);
        let (vw, vh) = ((self.w - ox).min(TILE), (self.h - oy).min(TILE));
        let (mut x0, mut y0, mut x1, mut y1) = (TILE, TILE, -1, -1);
        let mut full = vw == TILE && vh == TILE;
        for y in 0..TILE {
            for x in 0..TILE {
                let v = &mut data[(y * TILE + x) as usize];
                if x >= vw || y >= vh {
                    *v = 0;
                    continue;
                }
                if *v != 0 {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x);
                    y1 = y1.max(y);
                }
                full &= *v == 255;
            }
        }
        let slot = &mut self.tiles[(ty * self.tw + tx) as usize];
        if x1 < 0 {
            *slot = Slot::Empty;
            return;
        }
        self.bounds.add(IRect::new(ox + x0, oy + y0, ox + x1 + 1, oy + y1 + 1));
        *slot = if full { Slot::Full } else { Slot::Partial(Arc::from(data)) };
    }

    /// Reuse a tile of another selection of the same size as it is.
    fn keep(&mut self, tx: i32, ty: i32, slot: &Slot) {
        match slot {
            Slot::Empty => return,
            Slot::Full => self.bounds.add(tile_rect(tx, ty)),
            Slot::Partial(d) => {
                let (ox, oy) = (tx << TILE_SHIFT, ty << TILE_SHIFT);
                let (mut x0, mut y0, mut x1, mut y1) = (TILE, TILE, -1, -1);
                for y in 0..TILE {
                    for x in 0..TILE {
                        if d[(y * TILE + x) as usize] != 0 {
                            x0 = x0.min(x);
                            y0 = y0.min(y);
                            x1 = x1.max(x);
                            y1 = y1.max(y);
                        }
                    }
                }
                self.bounds.add(IRect::new(ox + x0, oy + y0, ox + x1 + 1, oy + y1 + 1));
            }
        }
        self.tiles[(ty * self.tw + tx) as usize] = slot.clone();
    }

    /// Build a selection by asking for the coverage of each pixel in `rect`.
    pub fn from_fn(w: i32, h: i32, rect: IRect, mut f: impl FnMut(i32, i32) -> u8) -> Self {
        let mut out = Self::blank(w, h);
        let r = rect.intersect(IRect::from_size(out.w, out.h));
        if r.is_empty() {
            return out;
        }
        for ty in (r.y0 >> TILE_SHIFT)..=((r.y1 - 1) >> TILE_SHIFT) {
            for tx in (r.x0 >> TILE_SHIFT)..=((r.x1 - 1) >> TILE_SHIFT) {
                let part = tile_rect(tx, ty).intersect(r);
                let mut data = Box::new([0u8; TILE_AREA]);
                for y in part.y0..part.y1 {
                    for x in part.x0..part.x1 {
                        data[tile_index(x, y)] = f(x, y);
                    }
                }
                out.put(tx, ty, data);
            }
        }
        out
    }

    pub fn from_mask(w: i32, h: i32, mask: &Mask) -> Self {
        let mut out = Self::blank(w, h);
        let r = mask.rect.intersect(IRect::from_size(out.w, out.h));
        let made: Vec<_> = tiles_over(r)
            .into_par_iter()
            .map(|(tx, ty)| {
                let part = tile_rect(tx, ty).intersect(r);
                let mut data = Box::new([0u8; TILE_AREA]);
                for y in part.y0..part.y1 {
                    let from = (y - mask.rect.y0) as usize * mask.rect.width() as usize + (part.x0 - mask.rect.x0) as usize;
                    data[tile_index(part.x0, y)..][..part.width() as usize].copy_from_slice(&mask.data[from..][..part.width() as usize]);
                }
                (tx, ty, data)
            })
            .collect();
        made.into_iter().for_each(|(tx, ty, data)| out.put(tx, ty, data));
        out
    }

    /// A hard-edged rectangle. However large, it costs only its border tiles.
    pub fn from_rect(w: i32, h: i32, rect: IRect) -> Self {
        let mut out = Self::blank(w, h);
        let r = rect.intersect(IRect::from_size(out.w, out.h));
        if r.is_empty() {
            return out;
        }
        for ty in (r.y0 >> TILE_SHIFT)..=((r.y1 - 1) >> TILE_SHIFT) {
            for tx in (r.x0 >> TILE_SHIFT)..=((r.x1 - 1) >> TILE_SHIFT) {
                let whole = tile_rect(tx, ty);
                let part = whole.intersect(r);
                if part == whole {
                    out.keep(tx, ty, &Slot::Full);
                    continue;
                }
                let mut data = Box::new([0u8; TILE_AREA]);
                for y in part.y0..part.y1 {
                    for x in part.x0..part.x1 {
                        data[tile_index(x, y)] = 255;
                    }
                }
                out.put(tx, ty, data);
            }
        }
        out
    }

    /// The whole image.
    pub fn all(w: i32, h: i32) -> Self {
        Self::from_rect(w, h, IRect::from_size(w, h))
    }

    pub fn width(&self) -> i32 {
        self.w
    }

    pub fn height(&self) -> i32 {
        self.h
    }

    /// The smallest rectangle holding everything selected.
    pub fn bounds(&self) -> IRect {
        self.bounds
    }

    /// True if not a single pixel has any coverage.
    pub fn is_empty(&self) -> bool {
        self.bounds.is_empty()
    }

    #[inline]
    pub fn tile(&self, tx: i32, ty: i32) -> MaskTile<'_> {
        if tx < 0 || ty < 0 || tx >= self.tw || ty >= self.th {
            return MaskTile::Empty;
        }
        match &self.tiles[(ty * self.tw + tx) as usize] {
            Slot::Empty => MaskTile::Empty,
            Slot::Full => MaskTile::Full,
            Slot::Partial(d) => MaskTile::Partial(d),
        }
    }

    /// Coverage of one pixel; zero outside the image.
    #[inline]
    pub fn get(&self, x: i32, y: i32) -> u8 {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return 0;
        }
        self.tile(x >> TILE_SHIFT, y >> TILE_SHIFT).at(tile_index(x, y))
    }

    /// This selection with `other` added to it, taken from it, and so on.
    pub fn combined(&self, other: &Selection, op: SelectOp) -> Selection {
        debug_assert_eq!((self.w, self.h), (other.w, other.h));
        let mut out = Self::blank(self.w, self.h);
        for ty in 0..self.th {
            for tx in 0..self.tw {
                let i = (ty * self.tw + tx) as usize;
                let (a, b) = (&self.tiles[i], &other.tiles[i]);
                // Wherever one side is all or nothing the answer is a whole
                // tile of one of them, which is shared rather than computed.
                let whole = match (op, a, b) {
                    (SelectOp::Replace, _, b) => Some(b),
                    (SelectOp::Add, Slot::Full, _) | (SelectOp::Add, _, Slot::Empty) => Some(a),
                    (SelectOp::Add, Slot::Empty, _) | (SelectOp::Add, _, Slot::Full) => Some(b),
                    (SelectOp::Subtract, Slot::Empty, _) | (SelectOp::Subtract, _, Slot::Empty) => Some(a),
                    (SelectOp::Subtract, _, Slot::Full) => Some(&Slot::Empty),
                    (SelectOp::Intersect, Slot::Empty, _) | (SelectOp::Intersect, _, Slot::Full) => Some(a),
                    (SelectOp::Intersect, _, Slot::Empty) | (SelectOp::Intersect, Slot::Full, _) => Some(b),
                    _ => None,
                };
                if let Some(slot) = whole {
                    out.keep(tx, ty, slot);
                    continue;
                }
                let (ta, tb) = (self.tile(tx, ty), other.tile(tx, ty));
                let mut data = Box::new([0u8; TILE_AREA]);
                for (k, d) in data.iter_mut().enumerate() {
                    let (x, y) = (ta.at(k), tb.at(k));
                    *d = match op {
                        SelectOp::Replace => y,
                        SelectOp::Add => x.max(y),
                        SelectOp::Subtract => x.min(255 - y),
                        SelectOp::Intersect => x.min(y),
                    };
                }
                out.put(tx, ty, data);
            }
        }
        out
    }

    /// Everything that was not selected, and nothing that was.
    pub fn inverted(&self) -> Selection {
        let mut out = Self::blank(self.w, self.h);
        let canvas = IRect::from_size(self.w, self.h);
        for ty in 0..self.th {
            for tx in 0..self.tw {
                let whole = tile_rect(tx, ty);
                match self.tile(tx, ty) {
                    MaskTile::Full => {}
                    MaskTile::Empty if whole.intersect(canvas) == whole => out.keep(tx, ty, &Slot::Full),
                    // `put` drops what falls outside the image.
                    MaskTile::Empty => out.put(tx, ty, Box::new([255u8; TILE_AREA])),
                    MaskTile::Partial(d) => {
                        let mut data = Box::new([0u8; TILE_AREA]);
                        for (o, v) in data.iter_mut().zip(d.iter()) {
                            *o = 255 - v;
                        }
                        out.put(tx, ty, data);
                    }
                }
            }
        }
        out
    }

    /// The selection moved by `(dx, dy)` on a canvas of `nw`×`nh`.
    pub fn shifted(&self, nw: i32, nh: i32, dx: i32, dy: i32) -> Selection {
        Self::from_fn(nw, nh, self.bounds.translate(dx, dy), |x, y| self.get(x - dx, y - dy))
    }

    /// A selection for a canvas of `nw`×`nh` whose every pixel is taken from
    /// the pixel of this one that `src_of` names (flips and quarter turns).
    pub fn remapped(&self, nw: i32, nh: i32, src_of: impl Fn(i32, i32) -> (i32, i32)) -> Selection {
        Self::from_fn(nw, nh, IRect::from_size(nw, nh), |x, y| {
            let (sx, sy) = src_of(x, y);
            self.get(sx, sy)
        })
    }

    // ----- reshaping ----------------------------------------------------

    /// A dense copy of the coverage over `rect`, with `outside` standing
    /// for what lies beyond the image.
    fn mask_of(&self, rect: IRect, outside: u8) -> Mask {
        let mut m = Mask::new(rect);
        let rows = m.data.par_chunks_mut(rect.width().max(1) as usize).enumerate();
        rows.for_each(|(i, row)| {
            let y = rect.y0 + i as i32;
            for (x, v) in (rect.x0..rect.x1).zip(row) {
                *v = if x < 0 || y < 0 || x >= self.w || y >= self.h { outside } else { self.get(x, y) };
            }
        });
        m
    }

    /// The selection with everything within `r` pixels of it taken in.
    pub fn grown(&self, r: i32) -> Selection {
        let reach = self.bounds.expand(r.max(0)).intersect(IRect::from_size(self.w, self.h));
        Self::from_mask(self.w, self.h, &self.mask_of(self.bounds, 0).dilated(r, reach))
    }

    /// The selection less everything within `r` pixels of its edge. Where it
    /// runs along an edge of the image it stays there, unless `from_edges`.
    pub fn shrunk(&self, r: i32, from_edges: bool) -> Selection {
        // What is left is what the unselected part cannot reach.
        let mut hole = self.mask_of(self.bounds.expand(r.max(0)), if from_edges { 0 } else { 255 });
        hole.data.iter_mut().for_each(|v| *v = 255 - *v);
        let mut kept = hole.dilated(r, self.bounds);
        kept.data.iter_mut().for_each(|v| *v = 255 - *v);
        Self::from_mask(self.w, self.h, &kept)
    }

    /// The selection with its edge softened over about `radius` pixels.
    pub fn feathered(&self, radius: f32) -> Selection {
        let mask = self.mask_of(self.bounds, 0).feathered(radius, IRect::from_size(self.w, self.h));
        Self::from_mask(self.w, self.h, &mask)
    }

    /// A band `width` pixels wide along the selection's edge, half of it
    /// either side (the odd pixel goes outside).
    pub fn border(&self, width: i32) -> Selection {
        let width = width.max(1);
        self.grown(width - width / 2).combined(&self.shrunk(width / 2, true), SelectOp::Subtract)
    }

    pub fn reshaped(&self, change: Reshape) -> Selection {
        // Steps come from files too, and may say anything.
        const MOST: i32 = 4096;
        // From any place in the image so far is beyond all of it.
        let all = self.w.saturating_add(self.h).min(MOST);
        match change {
            Reshape::Grow(r) => self.grown(r.min(all)),
            Reshape::Shrink { by, from_edges } => self.shrunk(by.min(all), from_edges),
            Reshape::Feather(radius) => self.feathered(radius.min(MOST as f32)),
            Reshape::Border(width) => self.border(width.min(2 * all)),
        }
    }

    // ----- outline ------------------------------------------------------

    /// Visit the pieces of the boundary lying in tiles that touch `rect`.
    /// The boundary runs between pixels that are at least half selected and
    /// those that are not.
    pub fn outline_in(&self, rect: IRect, mut f: impl FnMut(&Seg)) {
        let outline = self.outline.get_or_init(|| self.trace());
        let r = rect.intersect(IRect::from_size(self.tw * TILE, self.th * TILE));
        if r.is_empty() {
            return;
        }
        for ty in (r.y0 >> TILE_SHIFT)..=((r.y1 - 1) >> TILE_SHIFT) {
            for tx in (r.x0 >> TILE_SHIFT)..=((r.x1 - 1) >> TILE_SHIFT) {
                let i = (ty * self.tw + tx) as usize;
                outline.segs[outline.start[i] as usize..outline.start[i + 1] as usize].iter().for_each(&mut f);
            }
        }
    }

    fn trace(&self) -> Outline {
        const G: i32 = TILE + 1;
        let mut segs = Vec::new();
        let mut start = Vec::with_capacity(self.tiles.len() + 1);
        // The tile's pixels with the neighbouring column and row before them.
        let mut grid = vec![false; (G * G) as usize];
        for ty in 0..self.th {
            for tx in 0..self.tw {
                start.push(segs.len() as u32);
                let (own, left, top) = (self.tile(tx, ty), self.tile(tx - 1, ty), self.tile(tx, ty - 1));
                let (last_col, last_row) = (tx == self.tw - 1, ty == self.th - 1);
                // Each tile owns the edges on its top and left sides, and
                // those on the image's far edges if it lies there.
                let plain = match (own, left, top) {
                    (MaskTile::Empty, MaskTile::Empty, MaskTile::Empty) => true,
                    (MaskTile::Full, MaskTile::Full, MaskTile::Full) => !last_col && !last_row,
                    _ => false,
                };
                if plain {
                    continue;
                }
                let inside = |t: &MaskTile<'_>, x: i32, y: i32| t.at((y * TILE + x) as usize) >= 128;
                for x in 0..TILE {
                    grid[(x + 1) as usize] = inside(&top, x, TILE - 1);
                }
                for y in 0..TILE {
                    grid[((y + 1) * G) as usize] = inside(&left, TILE - 1, y);
                    for x in 0..TILE {
                        grid[((y + 1) * G + x + 1) as usize] = inside(&own, x, y);
                    }
                }
                let at = |x: i32, y: i32| grid[((y + 1) * G + x + 1) as usize];
                let (ox, oy) = (tx << TILE_SHIFT, ty << TILE_SHIFT);
                let (vw, vh) = ((self.w - ox).min(TILE), (self.h - oy).min(TILE));
                for y in 0..vh {
                    runs(vw, |x| at(x, y) != at(x, y - 1), |a, b| segs.push(Seg { x: ox + a, y: oy + y, len: b - a, vertical: false }));
                }
                if last_row {
                    runs(vw, |x| at(x, vh - 1), |a, b| segs.push(Seg { x: ox + a, y: oy + vh, len: b - a, vertical: false }));
                }
                for x in 0..vw {
                    runs(vh, |y| at(x, y) != at(x - 1, y), |a, b| segs.push(Seg { x: ox + x, y: oy + a, len: b - a, vertical: true }));
                }
                if last_col {
                    runs(vh, |y| at(vw - 1, y), |a, b| segs.push(Seg { x: ox + vw, y: oy + a, len: b - a, vertical: true }));
                }
            }
        }
        start.push(segs.len() as u32);
        Outline { segs, start }
    }
}

// ------------------------------------------------------- pixels and masks

/// The tiles a rectangle of a layer touches.
fn tiles_in(layer: &TileLayer, rect: IRect) -> impl Iterator<Item = (i32, i32)> + use<> {
    let r = rect.intersect(layer.bounds());
    let (ty0, ty1, tx0, tx1) = if r.is_empty() {
        (0, -1, 0, -1)
    } else {
        (r.y0 >> TILE_SHIFT, (r.y1 - 1) >> TILE_SHIFT, r.x0 >> TILE_SHIFT, (r.x1 - 1) >> TILE_SHIFT)
    };
    (ty0..=ty1).flat_map(move |ty| (tx0..=tx1).map(move |tx| (tx, ty)))
}

/// Inside `rect`, put `layer` back to `original` to the extent that the
/// selection does not cover it. Brushes that edit the layer directly are
/// held to the selection this way.
pub fn restrict(layer: &mut TileLayer, original: &TileLayer, sel: &Selection, rect: IRect) {
    let r = rect.intersect(layer.bounds());
    for (tx, ty) in tiles_in(layer, r) {
        let mask = sel.tile(tx, ty);
        if matches!(mask, MaskTile::Full) {
            continue;
        }
        let part = tile_rect(tx, ty).intersect(r);
        let before = original.tile_arc(tx, ty);
        if matches!(mask, MaskTile::Empty) && part == tile_rect(tx, ty).intersect(layer.bounds()) {
            layer.set_tile(tx, ty, before.cloned());
            continue;
        }
        if before.is_none() && layer.tile(tx, ty).is_none() {
            continue;
        }
        let tile = layer.tile_mut(tx, ty);
        for y in part.y0..part.y1 {
            for x in part.x0..part.x1 {
                let i = tile_index(x, y);
                let m = mask.at(i);
                if m == 255 {
                    continue;
                }
                let old = before.map_or(PX_ZERO, |t| t[i]);
                tile[i] = if m == 0 { old } else { f_to_px(lerp_pf(px_to_f(old), px_to_f(tile[i]), m as f32 / 255.0)) };
            }
        }
    }
}

/// Remove what is selected from `layer`. Returns the area that may have changed.
pub fn erase(layer: &mut TileLayer, sel: &Selection) -> IRect {
    let r = sel.bounds().intersect(layer.bounds());
    for (tx, ty) in tiles_in(layer, r) {
        if layer.tile(tx, ty).is_none() {
            continue;
        }
        match sel.tile(tx, ty) {
            MaskTile::Empty => {}
            MaskTile::Full => layer.set_tile(tx, ty, None),
            MaskTile::Partial(m) => {
                for (p, m) in layer.tile_mut(tx, ty).iter_mut().zip(m.iter()) {
                    if *m != 0 {
                        *p = f_to_px(scale_pf(px_to_f(*p), 1.0 - *m as f32 / 255.0));
                    }
                }
            }
        }
    }
    layer.compact(r);
    r
}

/// Paint `color` over the selected part of `layer`. Returns the area changed.
pub fn fill(layer: &mut TileLayer, sel: &Selection, color: Rgba, alpha_lock: bool) -> IRect {
    let r = sel.bounds().intersect(layer.bounds());
    let src = color.premul(1.0);
    // Fully covered tiles of an opaque fill are all alike: share one.
    let mut solid: Option<Arc<TileData>> = None;
    for (tx, ty) in tiles_in(layer, r) {
        let mask = sel.tile(tx, ty);
        match mask {
            MaskTile::Empty => continue,
            MaskTile::Full if !alpha_lock && src[3] >= 1.0 => {
                let tile = solid.get_or_insert_with(|| Arc::new([f_to_px(src); TILE_AREA])).clone();
                layer.set_tile(tx, ty, Some(tile));
                continue;
            }
            _ => {}
        }
        if alpha_lock && layer.tile(tx, ty).is_none() {
            continue;
        }
        for (i, p) in layer.tile_mut(tx, ty).iter_mut().enumerate() {
            let m = mask.at(i);
            if m == 0 || (alpha_lock && p[3] == 0) {
                continue;
            }
            let s = scale_pf(src, m as f32 / 255.0);
            *p = f_to_px(if alpha_lock { blend(px_to_f(*p), s, BlendMode::Normal, true) } else { over_pf(px_to_f(*p), s) });
        }
    }
    r
}

/// The selected part of `layer`, as a layer of the same size.
pub fn extract(layer: &TileLayer, sel: &Selection) -> TileLayer {
    let mut out = TileLayer::new(layer.width(), layer.height());
    let r = sel.bounds().intersect(layer.bounds());
    for (tx, ty) in tiles_in(layer, r) {
        let Some(src) = layer.tile_arc(tx, ty) else { continue };
        match sel.tile(tx, ty) {
            MaskTile::Empty => {}
            MaskTile::Full => out.set_tile(tx, ty, Some(src.clone())),
            MaskTile::Partial(m) => {
                let tile = out.tile_mut(tx, ty);
                for i in 0..TILE_AREA {
                    if m[i] != 0 {
                        tile[i] = f_to_px(scale_pf(px_to_f(src[i]), m[i] as f32 / 255.0));
                    }
                }
            }
        }
    }
    out.compact(r);
    out
}

/// Lay `src` over `dst`, which must be the same size.
pub fn compose_over(dst: &mut TileLayer, src: &TileLayer) {
    debug_assert_eq!((dst.width(), dst.height()), (src.width(), src.height()));
    for ty in 0..src.tiles_high() {
        for tx in 0..src.tiles_wide() {
            let Some(s) = src.tile_arc(tx, ty) else { continue };
            if dst.tile(tx, ty).is_none() {
                dst.set_tile(tx, ty, Some(s.clone()));
                continue;
            }
            for (d, s) in dst.tile_mut(tx, ty).iter_mut().zip(s.iter()) {
                if s[3] != 0 {
                    *d = f_to_px(over_pf(px_to_f(*d), px_to_f(*s)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::vec2;

    fn total(sel: &Selection) -> f64 {
        let b = sel.bounds();
        let mut sum = 0.0;
        for y in b.y0..b.y1 {
            for x in b.x0..b.x1 {
                sum += sel.get(x, y) as f64 / 255.0;
            }
        }
        sum
    }

    fn outline_length(sel: &Selection) -> i32 {
        let mut len = 0;
        sel.outline_in(IRect::from_size(sel.width() + 64, sel.height() + 64), |s| len += s.len);
        len
    }

    #[test]
    fn rectangles_are_exact_and_cheap() {
        let sel = Selection::from_rect(1000, 700, IRect::new(10, 20, 900, 650));
        assert_eq!(sel.bounds(), IRect::new(10, 20, 900, 650));
        assert_eq!((sel.get(10, 20), sel.get(9, 20), sel.get(899, 649), sel.get(900, 649)), (255, 0, 255, 0));
        // Only tiles the edge passes through hold any data.
        let partial = sel.tiles.iter().filter(|t| matches!(t, Slot::Partial(_))).count();
        let full = sel.tiles.iter().filter(|t| matches!(t, Slot::Full)).count();
        assert!(full > 90 && partial < 50, "{full} full, {partial} partial");
        assert_eq!(total(&sel) as i64, 890 * 630);
        // Beyond the image there is nothing, even inside a tile.
        let all = Selection::all(100, 70);
        assert_eq!(all.bounds(), IRect::from_size(100, 70));
        assert_eq!((all.get(99, 69), all.get(100, 69), all.get(99, 70)), (255, 0, 0));
    }

    #[test]
    fn ellipse_has_the_right_area_and_a_soft_or_hard_edge() {
        let clip = IRect::from_size(400, 300);
        let soft = Mask::ellipse(vec2(50.0, 40.0), vec2(350.0, 240.0), clip, true);
        let area: f64 = soft.data.iter().map(|v| *v as f64 / 255.0).sum();
        let want = std::f64::consts::PI * 150.0 * 100.0;
        assert!((area - want).abs() / want < 0.003, "{area} vs {want}");
        assert!(soft.data.iter().any(|v| *v > 0 && *v < 255));
        assert_eq!((soft.get(200, 140), soft.get(52, 42)), (255, 0));

        let hard = Mask::ellipse(vec2(50.0, 40.0), vec2(350.0, 240.0), clip, false);
        assert!(hard.data.iter().all(|v| *v == 0 || *v == 255));
        let area: f64 = hard.data.iter().map(|v| *v as f64 / 255.0).sum();
        assert!((area - want).abs() / want < 0.01, "{area} vs {want}");
        // Clipped by the image, it still lines up.
        let cut = Mask::ellipse(vec2(-100.0, -100.0), vec2(100.0, 100.0), clip, true);
        assert_eq!(cut.rect, IRect::new(0, 0, 100, 100));
        assert_eq!((cut.get(0, 0), cut.get(99, 99)), (255, 0));
    }

    #[test]
    fn polygons_fill_their_inside_whichever_way_they_wind() {
        let clip = IRect::from_size(200, 200);
        let tri = [vec2(10.0, 10.0), vec2(110.0, 10.0), vec2(10.0, 110.0)];
        for points in [tri.to_vec(), tri.iter().rev().copied().collect::<Vec<_>>()] {
            let m = Mask::polygon(&points, clip, true);
            let area: f64 = m.data.iter().map(|v| *v as f64 / 255.0).sum();
            assert!((area - 5000.0).abs() < 30.0, "{area}");
            assert_eq!((m.get(20, 20), m.get(100, 100)), (255, 0));
        }
        // A bow tie drawn as two loops over the same square: no hole.
        let square = [vec2(20.0, 20.0), vec2(80.0, 20.0), vec2(80.0, 80.0), vec2(20.0, 80.0)];
        let twice: Vec<Vec2> = square.iter().chain(square.iter()).copied().collect();
        assert_eq!(Mask::polygon(&twice, clip, false).get(50, 50), 255);
        assert!(Mask::polygon(&square[..2], clip, true).data.is_empty());
    }

    #[test]
    fn combining_selections() {
        let a = Selection::from_rect(300, 200, IRect::new(20, 20, 150, 150));
        let b = Selection::from_rect(300, 200, IRect::new(100, 100, 250, 180));
        let add = a.combined(&b, SelectOp::Add);
        assert_eq!(add.bounds(), IRect::new(20, 20, 250, 180));
        assert_eq!(total(&add) as i64, 130 * 130 + 150 * 80 - 50 * 50);
        let sub = a.combined(&b, SelectOp::Subtract);
        assert_eq!((sub.get(50, 50), sub.get(120, 120), sub.get(200, 150)), (255, 0, 0));
        assert_eq!(total(&sub) as i64, 130 * 130 - 50 * 50);
        let both = a.combined(&b, SelectOp::Intersect);
        assert_eq!(both.bounds(), IRect::new(100, 100, 150, 150));
        assert_eq!(a.combined(&b, SelectOp::Replace).bounds(), b.bounds());
        // Taking everything away leaves nothing.
        assert!(a.combined(&Selection::all(300, 200), SelectOp::Subtract).is_empty());
        // Soft edges combine sensibly too.
        let soft = Selection::from_mask(300, 200, &Mask::ellipse(vec2(20.0, 20.0), vec2(150.0, 150.0), IRect::from_size(300, 200), true));
        let ring = a.combined(&soft, SelectOp::Subtract);
        assert_eq!((ring.get(22, 22), ring.get(85, 85)), (255, 0));
        assert!((total(&ring) + total(&soft) - total(&a)).abs() < 1.0);
    }

    #[test]
    fn inverting_swaps_inside_and_outside() {
        let a = Selection::from_rect(200, 150, IRect::new(30, 30, 100, 100));
        let inv = a.inverted();
        assert_eq!(inv.bounds(), IRect::from_size(200, 150));
        assert_eq!((inv.get(50, 50), inv.get(10, 10), inv.get(199, 149), inv.get(200, 149)), (0, 255, 255, 0));
        assert_eq!(total(&inv) as i64, 200 * 150 - 70 * 70);
        assert_eq!(total(&inv.inverted()) as i64, 70 * 70);
        assert!(Selection::all(200, 150).inverted().is_empty());
    }

    #[test]
    fn feathering_softens_without_shifting_the_edge() {
        let clip = IRect::from_size(300, 300);
        let m = Mask::filled(IRect::new(100, 100, 200, 200)).feathered(10.0, clip);
        assert!(m.rect.x0 < 100 && m.rect.x1 > 200);
        assert_eq!(m.get(150, 150), 255);
        assert_eq!(m.get(m.rect.x0, 150), 0);
        // Half strength at the old edge, falling off on both sides.
        let at = |x: i32| m.get(x, 150) as i32;
        let (inside, edge, outside) = (at(104), (at(99) + at(100)) / 2, at(95));
        assert!((edge - 128).abs() < 8, "{edge}");
        assert!(inside > edge && edge > outside && outside > 0, "{inside} {edge} {outside}");
        // The image border stays hard.
        let whole = Mask::filled(clip).feathered(10.0, clip);
        assert_eq!(whole.rect, clip);
        assert!(whole.data.iter().all(|v| *v == 255));
        // Too small a radius to matter changes nothing.
        assert_eq!(Mask::filled(IRect::new(0, 0, 4, 4)).feathered(0.2, clip).rect, IRect::new(0, 0, 4, 4));
    }

    #[test]
    fn growing_and_shrinking_move_the_edge_by_whole_pixels() {
        let (w, h) = (200, 150);
        let sel = Selection::from_rect(w, h, IRect::new(50, 40, 120, 100));
        // Straight sides move out by the radius; corners are rounded off.
        let big = sel.grown(10);
        assert_eq!(big.bounds(), IRect::new(40, 30, 130, 110));
        assert_eq!((big.get(40, 70), big.get(39, 70), big.get(85, 30), big.get(85, 29)), (255, 0, 255, 0));
        assert_eq!((big.get(41, 31), big.get(43, 33)), (0, 255), "the corner is a quarter circle");
        // Shrinking undoes it but for the corners, which stay square.
        assert_eq!(total(&big.shrunk(10, true)), total(&sel));
        let small = sel.shrunk(10, true);
        assert_eq!(small.bounds(), IRect::new(60, 50, 110, 90));
        assert_eq!(total(&small), 50.0 * 40.0);
        assert!(sel.shrunk(40, true).is_empty());
        assert_eq!(total(&sel.grown(0)), total(&sel));

        // At the image's edge the selection stays put unless told to let go.
        let all = Selection::all(w, h);
        assert_eq!(all.shrunk(8, false).bounds(), IRect::new(0, 0, w, h));
        assert_eq!(all.shrunk(8, true).bounds(), IRect::new(8, 8, w - 8, h - 8));
        assert_eq!(all.grown(5).bounds(), IRect::new(0, 0, w, h));

        // Soft edges keep their softness and move with the rest.
        let soft = Selection::from_mask(w, h, &Mask::filled(IRect::new(60, 60, 100, 100)).feathered(6.0, IRect::from_size(w, h)));
        let grown = soft.grown(7);
        for x in 40..70 {
            assert_eq!(grown.get(x - 7, 80), soft.get(x, 80));
        }
    }

    #[test]
    fn growing_takes_the_most_within_a_disc() {
        let value = |x: i32, y: i32| ((x * 7919 + y * 104729) % 97 == 0) as u8 * (x * 13 + y * 5).rem_euclid(251) as u8;
        let rect = IRect::new(-9, 4, 50, 41);
        let mut m = Mask::new(rect);
        let places: Vec<_> = (rect.y0..rect.y1).flat_map(|y| (rect.x0..rect.x1).map(move |x| (x, y))).collect();
        m.data = places.iter().map(|(x, y)| value(*x, *y)).collect();
        for (r, out) in [(0, rect), (1, rect.expand(1)), (6, rect.expand(9)), (17, IRect::new(20, 30, 70, 35))] {
            let grown = m.dilated(r, out);
            for (x, y) in (out.y0..out.y1).flat_map(|y| (out.x0..out.x1).map(move |x| (x, y))) {
                let near = places.iter().filter(|(a, b)| (a - x).pow(2) + (b - y).pow(2) <= r * r + r);
                assert_eq!(grown.get(x, y), near.map(|(a, b)| m.get(*a, *b)).max().unwrap_or(0), "{r} at {x},{y}");
            }
        }
        assert!(m.dilated(3, IRect::new(200, 0, 210, 50)).data.iter().all(|v| *v == 0));
    }

    #[test]
    fn feathering_and_bordering_a_selection() {
        let (w, h) = (200, 150);
        let sel = Selection::from_rect(w, h, IRect::new(50, 40, 120, 100));
        let soft = sel.feathered(8.0);
        assert!(soft.bounds().union(sel.bounds()) == soft.bounds() && soft.bounds() != sel.bounds());
        let (outside, inside) = (soft.get(49, 70) as i32, soft.get(50, 70) as i32);
        assert!(outside < 128 && inside > 127 && (outside + inside - 255).abs() <= 2, "half way at the old edge: {outside} {inside}");
        assert_eq!(soft.get(85, 70), 255);
        assert!((total(&soft) / total(&sel) - 1.0).abs() < 0.01, "softening neither adds nor removes much");

        let band = sel.border(4);
        assert_eq!(band.bounds(), IRect::new(48, 38, 122, 102));
        assert_eq!((band.get(48, 70), band.get(51, 70), band.get(52, 70), band.get(85, 70)), (255, 255, 0, 0));
        assert_eq!(sel.border(1).bounds(), IRect::new(49, 39, 121, 101));
        assert_eq!(sel.border(1).get(50, 70), 0);
    }

    #[test]
    fn outline_runs_round_the_selection() {
        let sel = Selection::from_rect(300, 200, IRect::new(20, 30, 220, 130));
        assert_eq!(outline_length(&sel), 2 * (200 + 100));
        // A hole adds its own boundary.
        let holed = sel.combined(&Selection::from_rect(300, 200, IRect::new(60, 60, 70, 70)), SelectOp::Subtract);
        assert_eq!(outline_length(&holed), 600 + 40);
        // The far edges of the image count, whether or not tiles end there.
        assert_eq!(outline_length(&Selection::all(300, 200)), 1000);
        assert_eq!(outline_length(&Selection::all(128, 64)), 384);
        // Only tiles near the asked-for area are visited.
        let mut near = Vec::new();
        sel.outline_in(IRect::new(0, 0, 64, 64), |s| near.push(*s));
        assert_eq!(near, [Seg { x: 20, y: 30, len: 44, vertical: false }, Seg { x: 20, y: 30, len: 34, vertical: true }]);
    }

    #[test]
    fn moving_and_remapping() {
        let sel = Selection::from_rect(200, 100, IRect::new(10, 10, 60, 40));
        assert_eq!(sel.shifted(200, 100, 100, 50).bounds(), IRect::new(110, 60, 160, 90));
        assert_eq!(sel.shifted(200, 100, 170, 0).bounds(), IRect::new(180, 10, 200, 40), "cut off at the image edge");
        assert!(sel.shifted(200, 100, 500, 0).is_empty());
        let flipped = sel.remapped(200, 100, |x, y| (199 - x, y));
        assert_eq!(flipped.bounds(), IRect::new(140, 10, 190, 40));
    }

    #[test]
    fn pixel_helpers_respect_coverage() {
        let red = Rgba::rgb(1.0, 0.0, 0.0).to_px();
        let mut layer = TileLayer::new(200, 100);
        layer.fill(red);
        let sel = Selection::from_rect(200, 100, IRect::new(0, 0, 100, 100));

        let lifted = extract(&layer, &sel);
        assert_eq!((lifted.get(50, 50), lifted.get(150, 50)), (red, PX_ZERO));
        let mut rest = layer.clone();
        assert_eq!(erase(&mut rest, &sel), IRect::new(0, 0, 100, 100));
        assert_eq!((rest.get(50, 50), rest.get(150, 50)), (PX_ZERO, red));
        compose_over(&mut rest, &lifted);
        assert!((0..100).all(|y| (0..200).all(|x| rest.get(x, y) == red)));

        let blue = Rgba::rgb(0.0, 0.0, 1.0);
        let mut filled = rest.clone();
        fill(&mut filled, &sel, blue, false);
        assert_eq!((filled.get(99, 50), filled.get(100, 50)), (blue.to_px(), red));
        // With the alpha locked, empty pixels stay empty.
        let mut sparse = TileLayer::new(200, 100);
        sparse.fill_rect(IRect::new(0, 0, 10, 10), red);
        fill(&mut sparse, &sel, blue, true);
        assert_eq!((sparse.get(5, 5), sparse.get(50, 50)), (blue.to_px(), PX_ZERO));

        // `restrict` undoes an edit outside the selection and halves it
        // where the selection is half strength.
        let half = Selection::from_fn(200, 100, IRect::new(0, 0, 100, 100), |x, _| if x < 50 { 255 } else { 128 });
        let mut edited = layer.clone();
        edited.fill(blue.to_px());
        restrict(&mut edited, &layer, &half, IRect::from_size(200, 100));
        assert_eq!((edited.get(10, 10), edited.get(150, 50)), (blue.to_px(), red));
        let mid = edited.get_f(75, 50);
        assert!((mid[0] - 0.5).abs() < 0.01 && (mid[2] - 0.5).abs() < 0.01, "{mid:?}");
    }
}
