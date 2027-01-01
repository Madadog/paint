//! Resampling: scaling whole layers, and putting a block of pixels
//! somewhere else at another size and angle, or in another shape.

use crate::color::{PF_ZERO, PX_ZERO, Pf, Px, f_to_px, over_pf, px_to_f};
use crate::mesh::{Mesh, Sheet};
use crate::selection::Selection;
use crate::stairs;
use crate::tiles::{IRect, TILE, TILE_AREA, TILE_SHIFT, TileData, TileLayer, tile_index, tile_rect};
use eframe::egui::{Vec2, vec2};
use rayon::prelude::*;
use std::collections::HashMap;
use std::sync::Arc;

/// How new pixels are worked out from old ones when an image is scaled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Filter {
    Nearest,
    Linear,
    Cubic,
    Lanczos,
    /// Pixel art: see `stairs.rs`.
    Shapes,
}

impl Filter {
    pub const ALL: [Filter; 5] = [Filter::Cubic, Filter::Lanczos, Filter::Linear, Filter::Nearest, Filter::Shapes];

    pub fn name(self) -> &'static str {
        match self {
            Filter::Nearest => "Nearest (hard pixels)",
            Filter::Linear => "Linear",
            Filter::Cubic => "Smooth (bicubic)",
            Filter::Lanczos => "Sharper (Lanczos)",
            Filter::Shapes => "Pixel art, by its shapes",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Filter::Nearest => "Copies the nearest pixel. Keeps pixel art crisp; anything else comes out jagged.",
            Filter::Linear => "Blends neighbouring pixels. Soft, and never rings.",
            Filter::Cubic => "The usual choice for paintings and photographs.",
            Filter::Lanczos => "Keeps the most detail, at the price of faint halos along hard edges.",
            Filter::Shapes => "Makes pixel art larger with its slopes and curves drawn finer, in the same colours. Smaller, as Nearest.",
        }
    }

    /// How far the kernel reaches either side, in pixels of whichever
    /// image is the coarser.
    fn radius(self) -> f64 {
        match self {
            Filter::Nearest | Filter::Shapes => 0.0,
            Filter::Linear => 1.0,
            Filter::Cubic => 2.0,
            Filter::Lanczos => 3.0,
        }
    }

    /// The kernel's weight at a distance of `x` pixels.
    fn weight(self, x: f64) -> f64 {
        let x = x.abs();
        match self {
            Filter::Nearest | Filter::Shapes => 1.0,
            Filter::Linear => (1.0 - x).max(0.0),
            // Catmull-Rom.
            Filter::Cubic if x < 1.0 => (1.5 * x - 2.5) * x * x + 1.0,
            Filter::Cubic if x < 2.0 => ((-0.5 * x + 2.5) * x - 4.0) * x + 2.0,
            Filter::Cubic => 0.0,
            Filter::Lanczos if x < 1e-9 => 1.0,
            Filter::Lanczos if x < 3.0 => {
                let px = std::f64::consts::PI * x;
                3.0 * px.sin() * (px / 3.0).sin() / (px * px)
            }
            Filter::Lanczos => 0.0,
        }
    }
}

/// For each pixel along one side of a scaled image: which pixels of the
/// old one it is made from, and how much of each.
struct Taps {
    /// The old length of the side.
    src: i32,
    /// The first old pixel, and how many, for each new one.
    spans: Vec<(u32, u32)>,
    /// `most` weights for each new pixel, of which the span uses the first few.
    weights: Vec<f32>,
    most: usize,
}

impl Taps {
    fn new(src: i32, dst: i32, filter: Filter) -> Taps {
        let ratio = src as f64 / dst as f64;
        // When shrinking, the kernel widens to take in everything that
        // lands on a pixel.
        let stretch = ratio.max(1.0);
        let radius = filter.radius() * stretch;
        let most = if filter == Filter::Nearest { 1 } else { (2.0 * radius).ceil() as usize + 1 };
        let mut spans = Vec::with_capacity(dst as usize);
        let mut weights = vec![0.0f32; dst as usize * most];
        for i in 0..dst {
            let centre = (i as f64 + 0.5) * ratio;
            let out = &mut weights[i as usize * most..][..most];
            let nearest = (centre.floor() as i32).clamp(0, src - 1);
            if filter == Filter::Nearest {
                out[0] = 1.0;
                spans.push((nearest as u32, 1));
                continue;
            }
            // Past the edges there is nothing to take: what is inside
            // shares the weight out.
            let lo = ((centre - radius - 0.5).ceil() as i32).clamp(0, src - 1);
            let hi = ((centre + radius + 0.5).floor() as i32 + 1).clamp(lo + 1, src).min(lo + most as i32);
            let raw: Vec<f64> = (lo..hi).map(|j| filter.weight((j as f64 + 0.5 - centre) / stretch)).collect();
            let sum: f64 = raw.iter().sum();
            if sum.abs() < 1e-6 {
                out[0] = 1.0;
                spans.push((nearest as u32, 1));
                continue;
            }
            for (o, w) in out.iter_mut().zip(&raw) {
                *o = (w / sum) as f32;
            }
            spans.push((lo as u32, (hi - lo) as u32));
        }
        Taps { src, spans, weights, most }
    }

    /// The new length of the side.
    fn len(&self) -> usize {
        self.spans.len()
    }

    #[inline]
    fn at(&self, i: usize) -> (usize, &[f32]) {
        let (lo, n) = self.spans[i];
        (lo as usize, &self.weights[i * self.most..][..n as usize])
    }
}

/// Some rows of a scaled image, `rows` of them from the top, worked out
/// from as much of the old image as they need, which `fetch` hands over.
/// Nothing if they come out empty.
fn scaled_rows(across: &Taps, down: &Taps, rows: std::ops::Range<usize>, fetch: impl Fn(IRect) -> Dense) -> Option<Vec<Px>> {
    let nw = across.len();
    let (mut first, mut last) = (usize::MAX, 0);
    for y in rows.clone() {
        let (lo, w) = down.at(y);
        first = first.min(lo);
        last = last.max(lo + w.len());
    }
    let old = fetch(IRect::new(0, first as i32, across.src, last as i32));
    if old.px.iter().all(|p| p[3] == 0) {
        return None;
    }
    // Across first: every old row becomes a row of the new width.
    let mut mid = vec![PF_ZERO; nw * (last - first)];
    for (row, out) in old.px.chunks_exact(old.w as usize).zip(mid.chunks_exact_mut(nw)) {
        for (x, o) in out.iter_mut().enumerate() {
            let (lo, weights) = across.at(x);
            let mut sum = PF_ZERO;
            for (p, w) in row[lo..lo + weights.len()].iter().zip(weights) {
                for c in 0..4 {
                    sum[c] += p[c] as f32 * w;
                }
            }
            *o = sum;
        }
    }
    drop(old);
    // Then down.
    let mut out = Vec::with_capacity(nw * rows.len());
    let mut acc = vec![PF_ZERO; nw];
    for y in rows {
        let (lo, weights) = down.at(y);
        acc.fill(PF_ZERO);
        for (k, w) in weights.iter().enumerate() {
            let row = &mid[(lo - first + k) * nw..][..nw];
            for (a, p) in acc.iter_mut().zip(row) {
                for c in 0..4 {
                    a[c] += p[c] * w;
                }
            }
        }
        // Kernels that overshoot can leave values out of range, or more
        // colour than alpha.
        out.extend(acc.iter().map(|p| {
            let a = p[3].clamp(0.0, 65535.0);
            [(p[0].clamp(0.0, a) + 0.5) as u16, (p[1].clamp(0.0, a) + 0.5) as u16, (p[2].clamp(0.0, a) + 0.5) as u16, (a + 0.5) as u16]
        }));
    }
    Some(out)
}

/// A rectangle of pixels held as one block, for work that tiles get in
/// the way of.
#[derive(Clone)]
pub struct Dense {
    pub w: i32,
    pub h: i32,
    pub px: Vec<Px>,
}

impl Dense {
    pub fn from_layer(layer: &TileLayer, rect: IRect) -> Dense {
        let (w, h) = (rect.width().max(0), rect.height().max(0));
        let mut px = vec![PX_ZERO; (w as usize) * (h as usize)];
        layer.for_each_tile(rect, |t, r| {
            for y in r.y0..r.y1 {
                let row = ((y - rect.y0) * w - rect.x0) as isize;
                for x in r.x0..r.x1 {
                    px[(row + x as isize) as usize] = t[tile_index(x, y)];
                }
            }
        });
        Dense { w, h, px }
    }

    /// The coverage of a selection over `rect`, as pixels of that opacity.
    pub fn from_selection(sel: &Selection, rect: IRect) -> Dense {
        let (w, h) = (rect.width().max(0), rect.height().max(0));
        let mut px = Vec::with_capacity((w as usize) * (h as usize));
        for y in rect.y0..rect.y1 {
            for x in rect.x0..rect.x1 {
                px.push([sel.get(x, y) as u16 * 257; 4]);
            }
        }
        Dense { w, h, px }
    }

    /// Transparent outside.
    #[inline(always)]
    fn at(&self, x: i32, y: i32) -> Pf {
        if x < 0 || y < 0 || x >= self.w || y >= self.h { PF_ZERO } else { px_to_f(self.px[(y * self.w + x) as usize]) }
    }

    /// Three times the size, by the shapes on it.
    fn tripled(&self) -> Dense {
        let (w, h) = (self.w * 3, self.h * 3);
        let at = |x: i32, y: i32| if x < 0 || y < 0 || x >= self.w || y >= self.h { PX_ZERO } else { self.px[(y * self.w + x) as usize] };
        let px = (0..h).into_par_iter().flat_map_iter(|y| (0..w).map(move |x| stairs::enlarged(3, x, y, at))).collect();
        Dense { w, h, px }
    }

    /// Half the size, each pixel the mean of the four it covers.
    fn halved(&self) -> Dense {
        let (w, h) = ((self.w + 1) / 2, (self.h + 1) / 2);
        let px = (0..h)
            .into_par_iter()
            .flat_map_iter(|y| {
                (0..w).map(move |x| {
                    let mut sum = PF_ZERO;
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        let p = self.at(x * 2 + dx, y * 2 + dy);
                        for c in 0..4 {
                            sum[c] += p[c];
                        }
                    }
                    f_to_px([sum[0] * 0.25, sum[1] * 0.25, sum[2] * 0.25, sum[3] * 0.25])
                })
            })
            .collect();
        Dense { w, h, px }
    }
}

/// A layer put together from rows of tiles. Blank tiles are not kept,
/// and tiles of one flat colour are kept once and shared.
fn assemble(w: i32, h: i32, rows: Vec<Vec<Option<Box<TileData>>>>) -> TileLayer {
    let mut out = TileLayer::new(w, h);
    let mut flat: HashMap<Px, Arc<TileData>> = HashMap::new();
    for (ty, row) in rows.into_iter().enumerate() {
        for (tx, tile) in row.into_iter().enumerate() {
            let Some(tile) = tile else { continue };
            let first = tile[0];
            if tile.iter().all(|p| *p == first) {
                if first != PX_ZERO {
                    out.set_tile(tx as i32, ty as i32, Some(flat.entry(first).or_insert_with(|| Arc::from(tile)).clone()));
                }
            } else {
                out.set_tile(tx as i32, ty as i32, Some(Arc::from(tile)));
            }
        }
    }
    out
}

/// The one colour every pixel of a layer has, if that is so.
fn flat_colour(layer: &TileLayer) -> Option<Px> {
    let colour = layer.get(0, 0);
    let b = layer.bounds();
    for ty in 0..layer.tiles_high() {
        for tx in 0..layer.tiles_wide() {
            let part = tile_rect(tx, ty).intersect(b);
            match layer.tile(tx, ty) {
                None if colour == PX_ZERO => {}
                None => return None,
                Some(t) => {
                    for y in part.y0..part.y1 {
                        for x in part.x0..part.x1 {
                            if t[tile_index(x, y)] != colour {
                                return None;
                            }
                        }
                    }
                }
            }
        }
    }
    Some(colour)
}

/// A layer scaled to a new size.
pub fn scale_layer(layer: &TileLayer, nw: i32, nh: i32, filter: Filter) -> TileLayer {
    let (nw, nh) = (nw.max(1), nh.max(1));
    // A flat fill (a background, an empty layer) needs no arithmetic.
    if let Some(colour) = flat_colour(layer) {
        let mut out = TileLayer::new(nw, nh);
        out.fill(colour);
        return out;
    }
    if filter == Filter::Shapes {
        let times = (nw as f64 / layer.width() as f64).max(nh as f64 / layer.height() as f64);
        let mut large = layer.clone();
        for k in stairs::steps(times) {
            large = enlarged(&large, k);
        }
        let there = (large.width(), large.height()) == (nw, nh);
        return if there { large } else { scale_layer(&large, nw, nh, Filter::Nearest) };
    }
    let (across, down) = (Taps::new(layer.width(), nw, filter), Taps::new(layer.height(), nh, filter));
    let (wide, high) = ((nw + TILE - 1) >> TILE_SHIFT, (nh + TILE - 1) >> TILE_SHIFT);
    // A row of tiles at a time, so that only a strip of the image is ever
    // held as loose numbers.
    let rows = (0..high)
        .into_par_iter()
        .map(|ty| {
            let (y0, y1) = (ty * TILE, ((ty + 1) * TILE).min(nh));
            let Some(strip) = scaled_rows(&across, &down, y0 as usize..y1 as usize, |r| Dense::from_layer(layer, r)) else {
                return Vec::new();
            };
            (0..wide)
                .map(|tx| {
                    let part = tile_rect(tx, ty).intersect(IRect::from_size(nw, nh));
                    let mut tile = Box::new([PX_ZERO; TILE_AREA]);
                    let mut any = false;
                    for y in part.y0..part.y1 {
                        for x in part.x0..part.x1 {
                            let p = strip[((y - y0) * nw + x) as usize];
                            tile[tile_index(x, y)] = p;
                            any |= p[3] != 0;
                        }
                    }
                    any.then_some(tile)
                })
                .collect()
        })
        .collect();
    assemble(nw, nh, rows)
}

/// A layer `k` times as large, by the shapes on it.
fn enlarged(layer: &TileLayer, k: i32) -> TileLayer {
    let (w, h) = (layer.width(), layer.height());
    let (nw, nh) = (w * k, h * k);
    let rows = (0..(nh + TILE - 1) >> TILE_SHIFT)
        .into_par_iter()
        .map(|ty| {
            let tile = |tx: i32| {
                let part = tile_rect(tx, ty).intersect(IRect::from_size(nw, nh));
                let from = IRect::new(part.x0 / k - 1, part.y0 / k - 1, part.x1 / k + 2, part.y1 / k + 2);
                let block = Dense::from_layer(layer, from);
                if block.px.iter().all(|p| *p == PX_ZERO) {
                    return None;
                }
                // Past the edge is what is at the edge.
                let at = |x: i32, y: i32| {
                    let (x, y) = (x.clamp(0, w - 1) - from.x0, y.clamp(0, h - 1) - from.y0);
                    block.px[(y * block.w + x) as usize]
                };
                let mut tile = Box::new([PX_ZERO; TILE_AREA]);
                for (x, y) in (part.y0..part.y1).flat_map(|y| (part.x0..part.x1).map(move |x| (x, y))) {
                    tile[tile_index(x, y)] = stairs::enlarged(k, x, y, at);
                }
                (!tile.iter().all(|p| *p == PX_ZERO)).then_some(tile)
            };
            (0..(nw + TILE - 1) >> TILE_SHIFT).map(tile).collect()
        })
        .collect();
    assemble(nw, nh, rows)
}

/// A selection scaled to a new canvas size.
pub fn scale_selection(sel: &Selection, nw: i32, nh: i32, filter: Filter) -> Selection {
    let (nw, nh) = (nw.max(1), nh.max(1));
    if filter == Filter::Shapes {
        let mut cover = TileLayer::new(sel.width(), sel.height());
        crate::selection::fill(&mut cover, sel, crate::color::Rgba::WHITE, false);
        let cover = scale_layer(&cover, nw, nh, filter);
        return Selection::from_fn(nw, nh, IRect::from_size(nw, nh), |x, y| ((cover.get(x, y)[3] as u32 * 255 + 32767) / 65535) as u8);
    }
    // Hard pixels keep a hard selection; anything else gets a clean soft edge.
    let filter = if filter == Filter::Nearest { Filter::Nearest } else { Filter::Linear };
    let (across, down) = (Taps::new(sel.width(), nw, filter), Taps::new(sel.height(), nh, filter));
    let strips: Vec<Option<Vec<Px>>> = (0..(nh + TILE - 1) >> TILE_SHIFT)
        .into_par_iter()
        .map(|ty| scaled_rows(&across, &down, (ty * TILE) as usize..((ty + 1) * TILE).min(nh) as usize, |r| Dense::from_selection(sel, r)))
        .collect();
    Selection::from_fn(nw, nh, IRect::from_size(nw, nh), |x, y| match &strips[(y >> TILE_SHIFT) as usize] {
        Some(strip) => ((strip[((y & (TILE - 1)) * nw + x) as usize][3] as u32 * 255 + 32767) / 65535) as u8,
        None => 0,
    })
}

// ------------------------------------------------------------- placing

/// Where a block of pixels is put: scaled and turned about a point of its
/// own, the pivot, which is then moved to `center`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// The point of the block, in the document as it was, that the rest
    /// turns and scales about.
    pub pivot: Vec2,
    /// Where that point goes.
    pub center: Vec2,
    /// Negative sizes flip.
    pub scale: Vec2,
    /// Radians, clockwise as seen on the canvas.
    pub angle: f32,
}

/// The smallest a scale may be: enough to keep the arithmetic finite.
const MIN_SCALE: f32 = 1e-3;

impl Placement {
    /// A block left exactly where it is.
    pub fn identity(rect: IRect) -> Placement {
        let pivot = vec2((rect.x0 + rect.x1) as f32 * 0.5, (rect.y0 + rect.y1) as f32 * 0.5);
        Placement { pivot, center: pivot, scale: Vec2::splat(1.0), angle: 0.0 }
    }

    pub fn is_identity(&self) -> bool {
        self.center == self.pivot && self.scale == Vec2::splat(1.0) && self.quarter_turns() == Some(0)
    }

    /// How many quarter turns the angle is, if it is a whole number of them.
    pub fn quarter_turns(&self) -> Option<i32> {
        let q = self.angle / std::f32::consts::FRAC_PI_2;
        ((q - q.round()).abs() < 1e-4).then(|| (q.round() as i32).rem_euclid(4))
    }

    /// The directions the block's own x and y axes point in the document.
    /// Exact at right angles, so that a quarter turn moves pixels whole.
    pub fn axes(&self) -> (Vec2, Vec2) {
        let (sin, cos) = match self.quarter_turns() {
            Some(0) => (0.0, 1.0),
            Some(1) => (1.0, 0.0),
            Some(2) => (0.0, -1.0),
            Some(_) => (-1.0, 0.0),
            None => self.angle.sin_cos(),
        };
        (vec2(cos, sin), vec2(-sin, cos))
    }

    fn safe_scale(&self) -> Vec2 {
        let keep = |s: f32| if s.abs() < MIN_SCALE { MIN_SCALE.copysign(if s == 0.0 { 1.0 } else { s }) } else { s };
        vec2(keep(self.scale.x), keep(self.scale.y))
    }

    /// Where a point of the block as it was ends up.
    pub fn to_doc(self, p: Vec2) -> Vec2 {
        let (ex, ey) = self.axes();
        let s = self.safe_scale();
        let d = p - self.pivot;
        self.center + ex * (d.x * s.x) + ey * (d.y * s.y)
    }

    /// Where the pixel now at `p` came from.
    pub fn to_source(self, p: Vec2) -> Vec2 {
        let (ex, ey) = self.axes();
        let s = self.safe_scale();
        let d = p - self.center;
        self.pivot + vec2(d.dot(ex) / s.x, d.dot(ey) / s.y)
    }

    /// The corners of `rect` as placed: top left, top right, bottom right,
    /// bottom left of the block as it was.
    pub fn corners(&self, rect: IRect) -> [Vec2; 4] {
        let (x0, y0, x1, y1) = (rect.x0 as f32, rect.y0 as f32, rect.x1 as f32, rect.y1 as f32);
        [vec2(x0, y0), vec2(x1, y0), vec2(x1, y1), vec2(x0, y1)].map(|p| self.to_doc(p))
    }

    /// The pixels `rect` can touch once placed.
    pub fn bounds(&self, rect: IRect) -> IRect {
        let c = self.corners(rect);
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for p in c {
            x0 = x0.min(p.x);
            y0 = y0.min(p.y);
            x1 = x1.max(p.x);
            y1 = y1.max(p.y);
        }
        // Smooth sampling reaches half a pixel past the edge.
        IRect::new((x0 - 0.5).floor() as i32, (y0 - 0.5).floor() as i32, (x1 + 0.5).ceil() as i32, (y1 + 0.5).ceil() as i32)
    }

    /// The same placement, nudged by less than a pixel where that lets
    /// pixels land whole: a block that is only moved or turned by quarter
    /// turns, and keeps its size, is put on the pixel grid so that nothing
    /// is blurred.
    pub fn snapped(mut self, rect: IRect) -> Placement {
        let whole = |s: f32| (s.abs() - 1.0).abs() < 1e-4;
        let Some(turns) = self.quarter_turns() else { return self };
        if !whole(self.scale.x) || !whole(self.scale.y) {
            return self;
        }
        self.scale = vec2(self.scale.x.signum(), self.scale.y.signum());
        let (w, h) = if turns % 2 == 0 { (rect.width(), rect.height()) } else { (rect.height(), rect.width()) };
        // The pivot sits where the rectangle's middle is; put the turned
        // rectangle's corner on a whole pixel.
        let corner = self.center - vec2(w as f32, h as f32) * 0.5 + (self.pivot - Placement::identity(rect).pivot);
        let nudge = vec2(corner.x.round() - corner.x, corner.y.round() - corner.y);
        self.center += nudge;
        self
    }
}

impl Placement {
    /// The same placement, described about another point of the block.
    pub fn about(self, pivot: Vec2) -> Placement {
        Placement { pivot, center: self.to_doc(pivot), ..self }
    }
}

/// Whether four points, taken in order, make a proper four-sided shape:
/// one with no corner pushed inwards or folded over, and some area.
pub fn proper_quad(c: &[Vec2; 4]) -> bool {
    let turn = |i: usize| {
        let (a, b, d) = (c[i], c[(i + 1) % 4], c[(i + 3) % 4]);
        (b.x - a.x) as f64 * (d.y - a.y) as f64 - (b.y - a.y) as f64 * (d.x - a.x) as f64
    };
    let turns = [turn(0), turn(1), turn(2), turn(3)];
    turns.iter().all(|t| *t >= 0.5) || turns.iter().all(|t| *t <= -0.5)
}

/// A flat sheet seen at an angle: the one way of carrying points over that
/// takes the corners of a rectangle to four given places and keeps
/// straight lines straight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Projection {
    /// From the block as it was to the document, and back; each a 3×3
    /// matrix in rows, working on (x, y, 1).
    forward: [f64; 9],
    back: [f64; 9],
}

impl Projection {
    /// The projection taking the corners of the rectangle from `from` to
    /// `to` — top left, top right, bottom right, bottom left — to
    /// `corners`. None unless those make a [`proper_quad`].
    pub fn pin(from: Vec2, to: Vec2, corners: [Vec2; 4]) -> Option<Projection> {
        let (w, h) = ((to.x - from.x) as f64, (to.y - from.y) as f64);
        if !proper_quad(&corners) || w.abs() < 1e-6 || h.abs() < 1e-6 {
            return None;
        }
        let [p0, p1, p2, p3] = corners.map(|c| (c.x as f64, c.y as f64));
        // From the unit square (Heckbert's construction).
        let (sx, sy) = (p0.0 - p1.0 + p2.0 - p3.0, p0.1 - p1.1 + p2.1 - p3.1);
        let (dx1, dy1, dx2, dy2) = (p1.0 - p2.0, p1.1 - p2.1, p3.0 - p2.0, p3.1 - p2.1);
        let det = dx1 * dy2 - dx2 * dy1;
        let (g, k) =
            if sx.abs() < 1e-9 && sy.abs() < 1e-9 { (0.0, 0.0) } else { ((sx * dy2 - dx2 * sy) / det, (dx1 * sy - sx * dy1) / det) };
        if !g.is_finite() || !k.is_finite() {
            return None;
        }
        let square =
            [p1.0 - p0.0 + g * p1.0, p3.0 - p0.0 + k * p3.0, p0.0, p1.1 - p0.1 + g * p1.1, p3.1 - p0.1 + k * p3.1, p0.1, g, k, 1.0];
        // The rectangle to the unit square first.
        let (x0, y0) = (from.x as f64, from.y as f64);
        let m = square;
        let forward = [
            m[0] / w,
            m[1] / h,
            m[2] - m[0] * x0 / w - m[1] * y0 / h,
            m[3] / w,
            m[4] / h,
            m[5] - m[3] * x0 / w - m[4] * y0 / h,
            m[6] / w,
            m[7] / h,
            m[8] - m[6] * x0 / w - m[7] * y0 / h,
        ];
        let f = forward;
        let mut back = [
            f[4] * f[8] - f[5] * f[7],
            f[2] * f[7] - f[1] * f[8],
            f[1] * f[5] - f[2] * f[4],
            f[5] * f[6] - f[3] * f[8],
            f[0] * f[8] - f[2] * f[6],
            f[2] * f[3] - f[0] * f[5],
            f[3] * f[7] - f[4] * f[6],
            f[1] * f[6] - f[0] * f[7],
            f[0] * f[4] - f[1] * f[3],
        ];
        // Scaled to keep the numbers moderate, and signed so that the
        // depth of every point of the shape comes out positive.
        let middle = ((p0.0 + p1.0 + p2.0 + p3.0) / 4.0, (p0.1 + p1.1 + p2.1 + p3.1) / 4.0);
        let depth = back[6] * middle.0 + back[7] * middle.1 + back[8];
        if !depth.is_finite() || depth.abs() < 1e-300 {
            return None;
        }
        back.iter_mut().for_each(|v| *v /= depth);
        Some(Projection { forward, back })
    }

    /// The other way about: what is in four corners spread over a sheet
    /// of this size.
    pub fn flatten(corners: [Vec2; 4], size: Vec2) -> Option<Projection> {
        let Projection { forward, back } = Projection::pin(Vec2::ZERO, size, corners)?;
        let depth = forward[6] * size.x as f64 / 2.0 + forward[7] * size.y as f64 / 2.0 + forward[8];
        (depth.abs() > 1e-300).then(|| Projection { forward: back, back: forward.map(|v| v / depth) })
    }

    /// Where a point of the block as it was ends up. None for a point so
    /// far outside the block that it lies beyond the horizon.
    pub fn to_doc(self, p: Vec2) -> Option<Vec2> {
        let f = &self.forward;
        let (x, y) = (p.x as f64, p.y as f64);
        let depth = f[6] * x + f[7] * y + f[8];
        (depth > 1e-9).then(|| vec2(((f[0] * x + f[1] * y + f[2]) / depth) as f32, ((f[3] * x + f[4] * y + f[5]) / depth) as f32))
    }

    /// The three numbers a place in the document makes: the place it came
    /// from, times its depth, and the depth.
    #[inline]
    fn back(&self, x: f64, y: f64) -> [f64; 3] {
        let b = &self.back;
        [b[0] * x + b[1] * y + b[2], b[3] * x + b[4] * y + b[5], b[6] * x + b[7] * y + b[8]]
    }

    /// One step across the document changes those three numbers by this.
    fn step(&self) -> [f64; 3] {
        [self.back[0], self.back[3], self.back[6]]
    }

    fn scale(&self) -> f64 {
        let b = &self.back;
        (b[0] * (b[4] * b[8] - b[5] * b[7]) - b[1] * (b[3] * b[8] - b[5] * b[6]) + b[2] * (b[3] * b[7] - b[4] * b[6])).abs()
    }

    /// Where the pixel now at `p` came from, and how many pixels of the
    /// block (measured along a side) one pixel covers there. None beyond
    /// the horizon.
    pub fn to_source(self, p: Vec2) -> Option<(Vec2, f32)> {
        resolve(self.back(p.x as f64, p.y as f64), self.scale())
    }
}

/// The place and the reduction that [`Projection::back`]'s numbers stand for.
#[inline]
fn resolve([x, y, depth]: [f64; 3], scale: f64) -> Option<(Vec2, f32)> {
    (depth > 1e-9).then(|| (vec2((x / depth) as f32, (y / depth) as f32), (scale / (depth * depth * depth)).sqrt() as f32))
}

/// How a block of pixels is put somewhere: scaled and turned, or with its
/// corners each pinned to a place of its own; and before that, perhaps,
/// bent by a mesh.
#[derive(Clone, Debug, PartialEq)]
pub enum Warp {
    Placed(Placement),
    Projected(Projection),
    Bent(Arc<Mesh>, Box<Warp>),
}

impl From<&Placement> for Warp {
    fn from(p: &Placement) -> Warp {
        Warp::Placed(*p)
    }
}

impl From<&Warp> for Warp {
    fn from(w: &Warp) -> Warp {
        w.clone()
    }
}

impl Warp {
    /// Where a point of the block goes. `None` for one beyond the horizon.
    pub fn to_doc(&self, p: Vec2) -> Option<Vec2> {
        match self {
            Warp::Placed(w) => Some(w.to_doc(p)),
            Warp::Projected(w) => w.to_doc(p),
            Warp::Bent(mesh, then) => then.to_doc(mesh.at(p)),
        }
    }

    /// Where a point of the document comes from, leaving out the mesh.
    pub fn to_flat(&self, p: Vec2) -> Option<Vec2> {
        match self {
            Warp::Placed(w) => Some(w.to_source(p)),
            Warp::Projected(w) => w.to_source(p).map(|(p, _)| p),
            Warp::Bent(_, then) => then.to_flat(p),
        }
    }

    /// The pixels `rect` can touch once it is put where this says; all of
    /// `canvas` if part of it would lie beyond the horizon.
    fn bounds(&self, rect: IRect, canvas: IRect) -> IRect {
        match self {
            Warp::Placed(p) => p.bounds(rect).intersect(canvas),
            Warp::Projected(p) => {
                let (x0, y0, x1, y1) = (rect.x0 as f32, rect.y0 as f32, rect.x1 as f32, rect.y1 as f32);
                let mut area = IRect::EMPTY;
                for corner in [vec2(x0, y0), vec2(x1, y0), vec2(x1, y1), vec2(x0, y1)] {
                    let Some(c) = p.to_doc(corner) else { return canvas };
                    area.add(IRect::new(
                        (c.x - 0.5).floor() as i32,
                        (c.y - 0.5).floor() as i32,
                        (c.x + 0.5).ceil() as i32,
                        (c.y + 0.5).ceil() as i32,
                    ));
                }
                area.intersect(canvas)
            }
            // What is bent knows its own.
            Warp::Bent(..) => canvas,
        }
    }
}

/// A block of pixels with smaller copies of itself, so that it can be
/// shown reduced without the shimmer of skipped pixels.
pub struct Pyramid {
    /// Where the block was in its document.
    rect: IRect,
    levels: Vec<Dense>,
    /// The block made so many times as large by its shapes, to take whole
    /// pixels from.
    large: Option<(i32, Dense)>,
}

impl Pyramid {
    pub fn new(rect: IRect, pixels: Dense) -> Pyramid {
        debug_assert_eq!((rect.width(), rect.height()), (pixels.w, pixels.h));
        let mut levels = vec![pixels];
        while levels.last().is_some_and(|l| l.w > 1 || l.h > 1) && levels.len() < 12 {
            let next = levels[levels.len() - 1].halved();
            levels.push(next);
        }
        Pyramid { rect, levels, large: None }
    }

    /// Whole pixels taken from the block are to go by its shapes, or not.
    /// Left unscaled and upright, or turned by quarters, it stays just as it
    /// is either way.
    pub fn go_by_shapes(&mut self, on: bool) {
        if !on {
            self.large = None;
        } else if self.large.is_none() {
            let mut times = 1;
            let mut large = self.levels[0].clone();
            // Each time by three, which leaves the middle of a pixel alone.
            while times < 9 && large.px.len() * 9 <= 16_000_000 {
                large = large.tripled();
                times *= 3;
            }
            self.large = (times > 1).then_some((times, large));
        }
    }

    pub fn rect(&self) -> IRect {
        self.rect
    }

    /// The pixel nearest a point of the document as it was.
    #[inline]
    fn nearest(&self, p: Vec2) -> Pf {
        if let Some((k, large)) = &self.large {
            let k = *k as f32;
            return large.at(((p.x - self.rect.x0 as f32) * k).floor() as i32, ((p.y - self.rect.y0 as f32) * k).floor() as i32);
        }
        self.levels[0].at((p.x - self.rect.x0 as f32).floor() as i32, (p.y - self.rect.y0 as f32).floor() as i32)
    }

    /// A blend of the four pixels round a point, in one level.
    #[inline]
    fn bilinear(&self, level: usize, p: Vec2) -> Pf {
        let l = &self.levels[level];
        let k = 1.0 / (1u32 << level) as f32;
        let x = (p.x - self.rect.x0 as f32) * k - 0.5;
        let y = (p.y - self.rect.y0 as f32) * k - 0.5;
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let (x0, y0) = (x0 as i32, y0 as i32);
        // Whole pixels are passed on untouched.
        if fx == 0.0 && fy == 0.0 {
            return l.at(x0, y0);
        }
        let (a, b, c, d) = (l.at(x0, y0), l.at(x0 + 1, y0), l.at(x0, y0 + 1), l.at(x0 + 1, y0 + 1));
        let mut out = PF_ZERO;
        for i in 0..4 {
            let top = a[i] + (b[i] - a[i]) * fx;
            let bottom = c[i] + (d[i] - c[i]) * fx;
            out[i] = top + (bottom - top) * fy;
        }
        out
    }

    /// The colour at a point of the block, for showing it `reduction`
    /// times smaller than it is (1 or less: at full size or enlarged).
    #[inline]
    pub fn sample(&self, p: Vec2, reduction: f32, hard: bool) -> Pf {
        if hard {
            return self.nearest(p);
        }
        let top = (self.levels.len() - 1) as f32;
        let level = reduction.max(1.0).log2().min(top);
        let lower = level.floor();
        let t = level - lower;
        let a = self.bilinear(lower as usize, p);
        if t < 0.02 {
            return a;
        }
        let b = self.bilinear((lower as usize + 1).min(self.levels.len() - 1), p);
        [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t, a[3] + (b[3] - a[3]) * t]
    }

    /// One tile of the block as placed, or nothing if it leaves the tile empty.
    fn tile(&self, warp: &Warp, tx: i32, ty: i32, within: IRect, hard: bool) -> Option<Box<TileData>> {
        let part = tile_rect(tx, ty).intersect(within);
        if part.is_empty() {
            return None;
        }
        let (x0, y0, x1, y1) = (self.rect.x0 as f32 - 1.0, self.rect.y0 as f32 - 1.0, self.rect.x1 as f32 + 1.0, self.rect.y1 as f32 + 1.0);
        let placement = match warp {
            Warp::Placed(placement) => placement,
            Warp::Projected(projection) => {
                let (step, scale) = (projection.step(), projection.scale());
                let mut tile = Box::new([PX_ZERO; TILE_AREA]);
                let mut any = false;
                for y in part.y0..part.y1 {
                    let mut at = projection.back(part.x0 as f64 + 0.5, y as f64 + 0.5);
                    for x in part.x0..part.x1 {
                        let here = resolve(at, scale);
                        at = [at[0] + step[0], at[1] + step[1], at[2] + step[2]];
                        let Some((p, reduction)) = here else { continue };
                        if p.x <= x0 || p.y <= y0 || p.x >= x1 || p.y >= y1 {
                            continue;
                        }
                        let px = f_to_px(self.sample(p, reduction, hard));
                        if px[3] != 0 {
                            tile[tile_index(x, y)] = px;
                            any = true;
                        }
                    }
                }
                return any.then_some(tile);
            }
            Warp::Bent(..) => return None,
        };
        let s = placement.safe_scale();
        let reduction = 1.0 / (s.x.abs() * s.y.abs()).sqrt();
        // Stepping one pixel across or down the document moves this far
        // in the block.
        let origin = placement.to_source(vec2(part.x0 as f32 + 0.5, part.y0 as f32 + 0.5));
        let dx = placement.to_source(vec2(part.x0 as f32 + 1.5, part.y0 as f32 + 0.5)) - origin;
        let dy = placement.to_source(vec2(part.x0 as f32 + 0.5, part.y0 as f32 + 1.5)) - origin;
        let mut tile = Box::new([PX_ZERO; TILE_AREA]);
        let mut any = false;
        for y in part.y0..part.y1 {
            let row = origin + dy * (y - part.y0) as f32;
            for x in part.x0..part.x1 {
                let p = row + dx * (x - part.x0) as f32;
                if p.x <= x0 || p.y <= y0 || p.x >= x1 || p.y >= y1 {
                    continue;
                }
                let px = f_to_px(self.sample(p, reduction, hard));
                if px[3] != 0 {
                    tile[tile_index(x, y)] = px;
                    any = true;
                }
            }
        }
        any.then_some(tile)
    }

    /// The block as placed, laid over `rest`. Returns the new layer and
    /// the rectangle the block can have touched.
    pub fn place(&self, warp: impl Into<Warp>, rest: &TileLayer, hard: bool) -> (TileLayer, IRect) {
        let warp = &warp.into();
        let sheet = match warp {
            Warp::Bent(mesh, then) => Some(Sheet::new(mesh, then, self.rect, rest.bounds())),
            _ => None,
        };
        let within = sheet.as_ref().map_or_else(|| warp.bounds(self.rect, rest.bounds()), Sheet::bounds);
        let mut out = rest.clone();
        if within.is_empty() {
            return (out, within);
        }
        let coords: Vec<(i32, i32)> = ((within.y0 >> TILE_SHIFT)..=((within.y1 - 1) >> TILE_SHIFT))
            .flat_map(|ty| ((within.x0 >> TILE_SHIFT)..=((within.x1 - 1) >> TILE_SHIFT)).map(move |tx| (tx, ty)))
            .collect();
        let tiles: Vec<Option<Box<TileData>>> = coords
            .par_iter()
            .map(|&(tx, ty)| {
                let mut tile = match &sheet {
                    Some(sheet) => sheet.tile(self, tx, ty, hard),
                    None => self.tile(warp, tx, ty, within, hard),
                }?;
                // Over whatever the layer keeps underneath.
                if let Some(under) = rest.tile(tx, ty) {
                    for (t, u) in tile.iter_mut().zip(under.iter()) {
                        if t[3] == 0 {
                            *t = *u;
                        } else if t[3] != 65535 && u[3] != 0 {
                            *t = f_to_px(over_pf(px_to_f(*u), px_to_f(*t)));
                        }
                    }
                }
                Some(tile)
            })
            .collect();
        for (&(tx, ty), tile) in coords.iter().zip(tiles) {
            if let Some(tile) = tile {
                out.set_tile(tx, ty, Some(Arc::from(tile)));
            }
        }
        (out, within)
    }

    /// The block's opacity as placed, as a selection of a `w`×`h` canvas.
    pub fn place_selection(&self, warp: impl Into<Warp>, w: i32, h: i32, hard: bool) -> Selection {
        let warp = warp.into();
        if let Warp::Bent(..) = warp {
            let (placed, within) = self.place(warp, &TileLayer::new(w, h), hard);
            return Selection::from_fn(w, h, within, |x, y| (placed.get_f(x, y)[3] * 255.0 + 0.5) as u8);
        }
        let within = warp.bounds(self.rect, IRect::from_size(w, h));
        let (x0, y0, x1, y1) = (self.rect.x0 as f32 - 1.0, self.rect.y0 as f32 - 1.0, self.rect.x1 as f32 + 1.0, self.rect.y1 as f32 + 1.0);
        let cover = |p: Vec2, reduction: f32| {
            if p.x <= x0 || p.y <= y0 || p.x >= x1 || p.y >= y1 {
                return 0;
            }
            (self.sample(p, reduction, hard)[3] * 255.0 + 0.5) as u8
        };
        match warp {
            Warp::Placed(placement) => {
                let s = placement.safe_scale();
                let reduction = 1.0 / (s.x.abs() * s.y.abs()).sqrt();
                Selection::from_fn(w, h, within, |x, y| cover(placement.to_source(vec2(x as f32 + 0.5, y as f32 + 0.5)), reduction))
            }
            Warp::Projected(projection) => Selection::from_fn(w, h, within, |x, y| {
                projection.to_source(vec2(x as f32 + 0.5, y as f32 + 0.5)).map_or(0, |(p, reduction)| cover(p, reduction))
            }),
            Warp::Bent(..) => unreachable!("put down as paint above"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;

    fn red() -> Px {
        Rgba::rgb(1.0, 0.0, 0.0).to_px()
    }

    fn block(layer: &TileLayer, rect: IRect) -> Pyramid {
        Pyramid::new(rect, Dense::from_layer(layer, rect))
    }

    #[test]
    fn scaling_keeps_flat_layers_cheap_and_shapes_in_place() {
        // A filled background stays one shared tile.
        let mut bg = TileLayer::new(640, 384);
        bg.fill(Rgba::WHITE.to_px());
        let big = scale_layer(&bg, 1280, 768, Filter::Cubic);
        assert_eq!((big.width(), big.height()), (1280, 768));
        assert_eq!(big.get(1279, 767), Rgba::WHITE.to_px());
        let distinct: std::collections::HashSet<_> =
            (0..12).flat_map(|ty| (0..20).map(move |tx| (tx, ty))).filter_map(|(tx, ty)| big.tile_arc(tx, ty).map(Arc::as_ptr)).collect();
        assert_eq!(distinct.len(), 1);
        assert!(scale_layer(&TileLayer::new(100, 100), 37, 911, Filter::Linear).is_blank());

        // A rectangle doubles and halves with its edges where they belong.
        let mut layer = TileLayer::new(200, 100);
        layer.fill_rect(IRect::new(40, 20, 100, 60), red());
        for filter in Filter::ALL {
            let up = scale_layer(&layer, 400, 200, filter);
            // Exactly for hard pixels; the others soften or ring a little way out.
            let (exact, b) = (IRect::new(80, 40, 200, 120), up.content_bounds());
            let reach = if filter == Filter::Nearest { 0 } else { 6 };
            assert!(b.intersect(exact) == exact && b.intersect(exact.expand(reach)) == b, "{filter:?}: {b:?}");
            assert_eq!(up.get(140, 80), red(), "{filter:?}");
            assert_eq!(up.get(40, 80), PX_ZERO, "{filter:?}");
            let down = scale_layer(&layer, 100, 50, filter);
            assert_eq!(down.get(35, 20), red(), "{filter:?}");
            assert_eq!(down.get(10, 20), PX_ZERO, "{filter:?}");
            // Never more colour than alpha, whatever the kernel does at edges.
            for y in 0..200 {
                for x in 0..400 {
                    let p = up.get(x, y);
                    assert!(p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3], "{filter:?} at {x},{y}: {p:?}");
                }
            }
        }
        // Nearest never invents a colour.
        let up = scale_layer(&layer, 317, 171, Filter::Nearest);
        for y in 0..171 {
            for x in 0..317 {
                let p = up.get(x, y);
                assert!(p == red() || p == PX_ZERO);
            }
        }
        // Untouched tiles of the result take no memory.
        assert!(scale_layer(&layer, 2000, 1000, Filter::Linear).allocated_tiles() < 16 * 32 / 2);
    }

    #[test]
    fn selections_scale_with_the_canvas() {
        let sel = Selection::from_rect(200, 100, IRect::new(40, 20, 100, 60));
        let big = scale_selection(&sel, 400, 200, Filter::Cubic);
        assert_eq!((big.width(), big.height()), (400, 200));
        assert_eq!((big.get(140, 80), big.get(40, 80)), (255, 0));
        assert!(big.bounds().x0 >= 78 && big.bounds().x1 <= 202, "{:?}", big.bounds());
        let hard = scale_selection(&sel, 100, 50, Filter::Nearest);
        assert_eq!(hard.bounds(), IRect::new(20, 10, 50, 30));
    }

    #[test]
    fn placements_map_points_there_and_back() {
        let rect = IRect::new(10, 20, 110, 60);
        let id = Placement::identity(rect);
        assert!(id.is_identity());
        assert_eq!(id.pivot, vec2(60.0, 40.0));
        assert_eq!(id.corners(rect), [vec2(10.0, 20.0), vec2(110.0, 20.0), vec2(110.0, 60.0), vec2(10.0, 60.0)]);
        let p = Placement { center: vec2(200.0, 100.0), scale: vec2(2.0, 0.5), angle: 0.6, ..id };
        assert!(!p.is_identity());
        for q in [vec2(10.0, 20.0), vec2(60.0, 40.0), vec2(93.5, 21.25)] {
            let back = p.to_source(p.to_doc(q));
            assert!((back - q).length() < 1e-3, "{q:?} came back as {back:?}");
        }
        assert_eq!(p.to_doc(p.pivot), p.center);
        // A quarter turn clockwise sends the block's right to the bottom.
        let turn = Placement { angle: std::f32::consts::FRAC_PI_2, ..id };
        assert_eq!(turn.quarter_turns(), Some(1));
        assert_eq!(turn.to_doc(vec2(110.0, 40.0)), vec2(60.0, 90.0));
        assert_eq!(turn.bounds(rect), IRect::new(39, -11, 81, 91));
        assert_eq!(Placement { angle: -std::f32::consts::FRAC_PI_2, ..id }.quarter_turns(), Some(3));
        assert_eq!(Placement { angle: 1.0, ..id }.quarter_turns(), None);
        // A scale of nothing is kept from dividing by zero.
        let flat = Placement { scale: vec2(0.0, 1.0), ..id };
        assert!(flat.to_source(vec2(70.0, 40.0)).x.is_finite());
    }

    #[test]
    fn moves_and_quarter_turns_lose_nothing() {
        let mut layer = TileLayer::new(300, 200);
        // Something with no symmetry, of odd width and even height.
        layer.fill_rect(IRect::new(40, 30, 71, 50), red());
        layer.fill_rect(IRect::new(40, 30, 50, 34), Rgba::rgb(0.0, 0.0, 1.0).to_px());
        layer.put(70, 49, Rgba { r: 0.0, g: 1.0, b: 0.0, a: 0.3 }.to_px());
        let rect = layer.content_bounds();
        assert_eq!(rect, IRect::new(40, 30, 71, 50));
        let pyramid = block(&layer, rect);
        let blank = TileLayer::new(300, 200);
        let id = Placement::identity(rect);

        // Left where it is, it is the same layer.
        let (same, touched) = pyramid.place(&id, &blank, false);
        assert!(same.diff_rect(&layer).is_empty() || (0..200).all(|y| (0..300).all(|x| same.get(x, y) == layer.get(x, y))));
        assert!(touched.contains(40, 30) && touched.contains(70, 49));

        // Moved by whole pixels, every pixel is as it was.
        let moved = Placement { center: id.pivot + vec2(57.0, -12.0), ..id }.snapped(rect);
        let (out, _) = pyramid.place(&moved, &blank, false);
        for y in 0..200 {
            for x in 0..300 {
                assert_eq!(out.get(x, y), layer.get(x - 57, y + 12), "at {x},{y}");
            }
        }
        // A move by a fraction is put on the grid rather than blurred.
        let nudged = Placement { center: id.pivot + vec2(10.3, 4.6), ..id }.snapped(rect);
        assert_eq!(nudged.center - id.pivot, vec2(10.0, 5.0));

        // A quarter turn of an odd-by-even block still lands on whole pixels.
        let turned = Placement { angle: std::f32::consts::FRAC_PI_2, ..id }.snapped(rect);
        let (out, _) = pyramid.place(&turned, &blank, false);
        let b = out.content_bounds();
        assert_eq!((b.width(), b.height()), (20, 31));
        let mut colours = std::collections::HashMap::new();
        for y in b.y0..b.y1 {
            for x in b.x0..b.x1 {
                *colours.entry(out.get(x, y)).or_insert(0) += 1;
            }
        }
        // The same pixels, counted: nothing blended into anything else.
        assert_eq!(colours.len(), 3);
        assert_eq!(colours[&Rgba::rgb(0.0, 0.0, 1.0).to_px()], 40);
        assert_eq!(colours[&Rgba { r: 0.0, g: 1.0, b: 0.0, a: 0.3 }.to_px()], 1);
        // Top left of the block (blue) is now at the top right.
        assert_eq!(out.get(b.x1 - 1, b.y0), Rgba::rgb(0.0, 0.0, 1.0).to_px());
        // Four of them bring it home.
        let home = Placement { angle: std::f32::consts::TAU, ..id }.snapped(rect);
        let (out, _) = pyramid.place(&home, &blank, false);
        assert!((0..200).all(|y| (0..300).all(|x| out.get(x, y) == layer.get(x, y))));
        // A flip is exact too.
        let flipped = Placement { scale: vec2(-1.0, 1.0), ..id }.snapped(rect);
        let (out, _) = pyramid.place(&flipped, &blank, false);
        assert_eq!(out.get(70, 30), Rgba::rgb(0.0, 0.0, 1.0).to_px());
        assert_eq!(out.get(40, 49), Rgba { r: 0.0, g: 1.0, b: 0.0, a: 0.3 }.to_px());
    }

    #[test]
    fn scaled_and_turned_blocks_cover_what_they_should() {
        let mut layer = TileLayer::new(400, 300);
        layer.fill_rect(IRect::new(100, 100, 200, 140), red());
        let rect = layer.content_bounds();
        let pyramid = block(&layer, rect);
        let blank = TileLayer::new(400, 300);
        let id = Placement::identity(rect);
        let area = |l: &TileLayer| {
            let mut sum = 0.0;
            l.for_each_tile(l.bounds(), |t, _| sum += t.iter().map(|p| p[3] as f64 / 65535.0).sum::<f64>());
            sum
        };
        assert_eq!(area(&layer), 4000.0);

        // Twice as wide, half as high: the same area, in the right place.
        let p = Placement { scale: vec2(2.0, 0.5), ..id };
        let (out, touched) = pyramid.place(&p, &blank, false);
        assert!((area(&out) - 4000.0).abs() < 40.0, "{}", area(&out));
        assert_eq!(out.get(60, 120), red());
        assert_eq!(out.get(240, 115), red());
        assert_eq!(out.get(240, 105), PX_ZERO);
        assert!(touched.width() >= 200 && touched.height() <= 24);

        // Turned 30°, the area is kept and the edges are soft, not stepped.
        let p = Placement { angle: 30f32.to_radians(), ..id };
        let (out, _) = pyramid.place(&p, &blank, false);
        assert!((area(&out) - 4000.0).abs() < 40.0, "{}", area(&out));
        assert_eq!(out.get(150, 120), red());
        let soft = (0..300).flat_map(|y| (0..400).map(move |x| (x, y))).filter(|&(x, y)| !matches!(out.get(x, y)[3], 0 | 65535)).count();
        assert!(soft > 100, "{soft} partly covered pixels");
        // With hard pixels there are none.
        let (out, _) = pyramid.place(&p, &blank, true);
        assert!((0..300).all(|y| (0..400).all(|x| matches!(out.get(x, y)[3], 0 | 65535))));
        assert!((area(&out) - 4000.0).abs() < 80.0);

        // Reduced to a tenth, a fine checker averages out instead of
        // coming through as noise.
        let mut checks = TileLayer::new(400, 300);
        for y in 0..200 {
            for x in 0..200 {
                if (x + y) % 2 == 0 {
                    checks.put(x, y, Rgba::WHITE.to_px());
                } else {
                    checks.put(x, y, Rgba::BLACK.to_px());
                }
            }
        }
        let rect = IRect::new(0, 0, 200, 200);
        let small = Placement { scale: vec2(0.1, 0.1), ..Placement::identity(rect) };
        let (out, _) = block(&checks, rect).place(&small, &blank, false);
        let p = out.get(100, 100);
        assert!(p[3] == 65535 && (30000..35600).contains(&p[0]), "{p:?}");

        // What the layer keeps shows through and round the block.
        let mut rest = TileLayer::new(400, 300);
        rest.fill(Rgba::WHITE.to_px());
        let half = Rgba { r: 1.0, g: 0.0, b: 0.0, a: 0.5 }.to_px();
        let mut glass = TileLayer::new(400, 300);
        glass.fill_rect(IRect::new(100, 100, 200, 140), half);
        let (out, _) =
            block(&glass, IRect::new(100, 100, 200, 140)).place(&Placement::identity(IRect::new(100, 100, 200, 140)), &rest, false);
        let p = out.get(150, 120);
        assert!(p[3] == 65535 && p[0] == 65535 && (32000..33600).contains(&p[1]), "{p:?}");
        assert_eq!(out.get(10, 10), Rgba::WHITE.to_px());

        // The selection goes where the pixels go.
        let sel = Selection::from_rect(400, 300, IRect::new(100, 100, 200, 140));
        let mask = Pyramid::new(sel.bounds(), Dense::from_selection(&sel, sel.bounds()));
        let p = Placement { center: vec2(250.0, 200.0), scale: vec2(0.5, 2.0), ..Placement::identity(sel.bounds()) };
        let placed = mask.place_selection(&p, 400, 300, false);
        assert_eq!((placed.get(250, 200), placed.get(250, 150), placed.get(215, 200)), (255, 0, 0));
        // Stretched edges are soft for half an old pixel either side.
        assert_eq!(placed.bounds(), IRect::new(225, 159, 275, 241));
        assert_eq!((placed.get(250, 159), placed.get(250, 160)), (64, 191));
    }
    #[test]
    fn a_projection_takes_corners_to_corners_and_keeps_lines_straight() {
        let near = |a: Vec2, b: Vec2| (a - b).length() < 0.01;
        let (from, to) = (vec2(100.0, 100.0), vec2(200.0, 140.0));
        let c = [vec2(50.0, 40.0), vec2(300.0, 60.0), vec2(280.0, 200.0), vec2(80.0, 180.0)];
        let p = Projection::pin(from, to, c).unwrap();
        let block = [vec2(100.0, 100.0), vec2(200.0, 100.0), vec2(200.0, 140.0), vec2(100.0, 140.0)];
        for (src, want) in block.into_iter().zip(c) {
            assert!(near(p.to_doc(src).unwrap(), want), "{src:?} goes to {:?}", p.to_doc(src));
            assert!(near(p.to_source(want).unwrap().0, src), "{want:?} came from {:?}", p.to_source(want));
        }
        // The middle of the top edge is still on the top edge, and the
        // middle of the block is where the diagonals cross.
        let cross = |a: Vec2, b: Vec2| a.x * b.y - a.y * b.x;
        let top = p.to_doc(vec2(150.0, 100.0)).unwrap();
        assert!(cross(c[1] - c[0], top - c[0]).abs() < 0.5);
        let middle = p.to_doc(vec2(150.0, 120.0)).unwrap();
        assert!(cross(c[2] - c[0], middle - c[0]).abs() < 0.5 && cross(c[3] - c[1], middle - c[1]).abs() < 0.5, "{middle:?}");
        // There and back again, anywhere inside.
        let inside = vec2(131.0, 127.5);
        assert!(near(p.to_source(p.to_doc(inside).unwrap()).unwrap().0, inside));

        // Pinned to a rectangle half the size it is plain scaling: every
        // pixel stands for two of the block's each way.
        let plain = Projection::pin(from, to, [vec2(0.0, 0.0), vec2(50.0, 0.0), vec2(50.0, 20.0), vec2(0.0, 20.0)]).unwrap();
        let (src, reduction) = plain.to_source(vec2(25.0, 10.0)).unwrap();
        assert!(near(src, vec2(150.0, 120.0)) && (reduction - 2.0).abs() < 1e-3, "{src:?} {reduction}");
        // Seen receding, the far end is reduced more than the near end.
        let receding = Projection::pin(from, to, [vec2(40.0, 0.0), vec2(60.0, 0.0), vec2(100.0, 40.0), vec2(0.0, 40.0)]).unwrap();
        let (far, near_by) = (receding.to_source(vec2(50.0, 2.0)).unwrap().1, receding.to_source(vec2(50.0, 38.0)).unwrap().1);
        assert!(far > near_by * 2.0, "{far} against {near_by}");

        // Mirrored is a shape like any other; crossed over, dented or flat is none.
        assert!(Projection::pin(from, to, [c[1], c[0], c[3], c[2]]).is_some());
        assert!(Projection::pin(from, to, [c[0], c[2], c[1], c[3]]).is_none());
        assert!(Projection::pin(from, to, [vec2(0.0, 0.0), vec2(100.0, 0.0), vec2(30.0, 30.0), vec2(0.0, 100.0)]).is_none());
        assert!(Projection::pin(from, to, [vec2(0.0, 0.0), vec2(10.0, 0.0), vec2(20.0, 0.0), vec2(30.0, 0.0)]).is_none());
        assert!(proper_quad(&c) && !proper_quad(&[c[0], c[0], c[2], c[3]]));
    }

    #[test]
    fn pinned_pixels_fill_the_shape_they_are_given() {
        let rect = IRect::new(100, 100, 200, 140);
        let blue = Rgba::rgb(0.0, 0.0, 1.0).to_px();
        let mut layer = TileLayer::new(400, 300);
        layer.fill_rect(rect, red());
        layer.fill_rect(IRect::new(180, 104, 190, 114), blue);
        let pyramid = block(&layer, rect);
        let blank = TileLayer::new(400, 300);
        // Wide at the top, narrow at the bottom.
        let corners = [vec2(60.0, 50.0), vec2(340.0, 50.0), vec2(260.0, 250.0), vec2(140.0, 250.0)];
        let projection = Projection::pin(vec2(100.0, 100.0), vec2(200.0, 140.0), corners).unwrap();
        let warp = Warp::Projected(projection);
        for hard in [false, true] {
            let (out, touched) = pyramid.place(&warp, &blank, hard);
            assert_eq!(touched, IRect::new(59, 49, 341, 251));
            assert_eq!((out.get(200, 150), out.get(100, 60), out.get(255, 245)), (red(), red(), red()), "hard: {hard}");
            assert_eq!((out.get(120, 240), out.get(50, 60), out.get(200, 252), out.get(290, 200)), (PX_ZERO, PX_ZERO, PX_ZERO, PX_ZERO));
            // The mark in the block is where the projection puts it.
            let mark = projection.to_doc(vec2(185.0, 109.0)).unwrap();
            assert_eq!(out.get(mark.x as i32, mark.y as i32), blue, "hard: {hard}, at {mark:?}");
            assert_eq!(out.content_bounds().intersect(touched), out.content_bounds());
        }
        // Smoothly placed, the slanted sides are softened rather than stepped.
        let (out, _) = pyramid.place(&warp, &blank, false);
        let soft = (60..140).filter(|x| !matches!(out.get(*x, 150)[3], 0 | 65535)).count();
        assert!((1..=3).contains(&soft), "{soft}");
        // Over what the layer keeps, and only inside the canvas.
        let mut rest = TileLayer::new(400, 300);
        rest.fill(blue);
        let (out, _) = pyramid.place(&warp, &rest, false);
        assert_eq!((out.get(200, 150), out.get(120, 240), out.get(399, 299)), (red(), blue, blue));
        let off = Projection::pin(vec2(100.0, 100.0), vec2(200.0, 140.0), corners.map(|c| c + vec2(250.0, 200.0))).unwrap();
        let (out, touched) = pyramid.place(Warp::Projected(off), &blank, false);
        assert_eq!(touched, IRect::new(309, 249, 400, 300));
        assert_eq!(out.get(399, 299), red());

        // A selection taken along ends up the same shape.
        let sel = Selection::from_rect(400, 300, rect);
        let placed = Pyramid::new(rect, Dense::from_selection(&sel, rect)).place_selection(&warp, 400, 300, false);
        assert_eq!((placed.get(200, 150), placed.get(100, 60), placed.get(120, 240), placed.get(50, 60)), (255, 255, 0, 0));
        assert_eq!(placed.bounds().intersect(IRect::new(59, 49, 341, 251)), placed.bounds());
        // One that reached further than the pixels did is carried by the same projection.
        let wide = IRect::new(80, 90, 220, 150);
        let sel = Selection::from_rect(400, 300, wide);
        let placed = Pyramid::new(wide, Dense::from_selection(&sel, wide)).place_selection(&warp, 400, 300, false);
        assert_eq!((placed.get(200, 150), placed.get(30, 20), placed.get(45, 10)), (255, 255, 255));
    }

    #[test]
    fn pixel_art_goes_by_its_shapes() {
        // A thick slope, its colours and nothing else.
        let mut art = TileLayer::new(40, 30);
        for (x, y) in (0..30).flat_map(|y| (0..40).map(move |x| (x, y))).filter(|(x, y): &(i32, i32)| (x - y).abs() < 4) {
            art.put(x, y, red());
        }
        for (w, h) in [(80, 60), (120, 90), (160, 120), (200, 150), (61, 47), (20, 15)] {
            let big = scale_layer(&art, w, h, Filter::Shapes);
            assert_eq!((big.width(), big.height()), (w, h));
            let only = |x, y| [red(), PX_ZERO].contains(&big.get(x, y));
            assert!((0..h).all(|y| (0..w).all(|x| only(x, y))));
        }
        // The steps of an edge are as short as the pixels are now.
        let big = scale_layer(&art, 160, 120, Filter::Shapes);
        let starts: Vec<i32> = (40..80).map(|y| (0..160).find(|x| big.get(*x, y)[3] != 0).unwrap()).collect();
        assert!(starts.windows(2).all(|w| (w[1] - w[0]).abs() <= 2), "{starts:?}");

        let rect = IRect::from_size(40, 30);
        let mut by = block(&art, rect);
        by.go_by_shapes(true);
        let none = TileLayer::new(40, 30);
        for quarter in 0..4 {
            let turn = Placement { angle: quarter as f32 * std::f32::consts::FRAC_PI_2, ..Placement::identity(rect) }.snapped(rect);
            assert!(by.place(&turn, &none, true).0.same_as(&block(&art, rect).place(&turn, &none, true).0), "{quarter}");
        }
    }
}
