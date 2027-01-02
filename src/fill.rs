//! The fill bucket.

use crate::color::{PX_ZERO, Px, Rgba, f_to_px, over_pf, px_to_f, scale_pf};
use crate::composite::flatten_to_layer;
use crate::document::Document;
use crate::looks::nearest;
use crate::selection::Mask;
use crate::tiles::{IRect, TILE_SHIFT, TileData, TileLayer, tile_index};
use eframe::egui::Vec2;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct FillOptions {
    /// How different a pixel may be from the clicked one and still be
    /// filled, `0..=1`.
    pub tolerance: f32,
    /// Fill only the connected region under the cursor, rather than every
    /// similar pixel in the image.
    pub contiguous: bool,
    /// Decide the region from the whole image instead of the active layer.
    pub sample_merged: bool,
    pub opacity: f32,
    /// Openings in the lines up to this many pixels wide count as closed.
    pub gap: f32,
    /// Go this many pixels further, under the lines.
    pub grow: f32,
    /// Fill what a line drawn round it encircles, not what is touched.
    pub encircle: bool,
}

impl Default for FillOptions {
    fn default() -> Self {
        Self { tolerance: 0.15, contiguous: true, sample_merged: true, opacity: 1.0, gap: 0.0, grow: 0.0, encircle: false }
    }
}

impl FillOptions {
    pub fn reach(&self, around: [bool; 2]) -> Reach {
        Reach { tolerance: self.tolerance, contiguous: self.contiguous, gap: self.gap, grow: self.grow, around }
    }
}

/// How an area is found from a place in it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reach {
    pub tolerance: f32,
    pub contiguous: bool,
    pub gap: f32,
    pub grow: f32,
    /// Where the image repeats, across and down, what leaves it at one edge
    /// comes in again at the other.
    pub around: [bool; 2],
}

/// A place beside another, in an image of some size, or its other side.
#[inline]
pub fn round(x: i32, y: i32, size: [i32; 2], around: [bool; 2]) -> Option<(i32, i32)> {
    let one = |v: i32, n: i32, around: bool| if around { Some(v.rem_euclid(n)) } else { (0..n).contains(&v).then_some(v) };
    Some((one(x, size[0], around[0])?, one(y, size[1], around[1])?))
}

/// `area` made larger by some pixels, as far as an image goes: what goes
/// beyond an edge that is gone round may be anywhere along there.
fn larger(area: IRect, by: i32, size: [i32; 2], around: [bool; 2]) -> IRect {
    let one = |a: i32, b: i32, n: i32, around: bool| {
        let (a, b) = (a - by, b + by);
        if around && (a < 0 || b > n) { (0, n) } else { (a.max(0), b.min(n)) }
    };
    let (x0, x1) = one(area.x0, area.x1, size[0], around[0]);
    let (y0, y1) = one(area.y0, area.y1, size[1], around[1]);
    IRect::new(x0, y0, x1, y1)
}

/// Reads pixels with the last tile cached, as fills walk along rows.
struct Reader<'a> {
    layer: &'a TileLayer,
    key: (i32, i32),
    tile: Option<&'a TileData>,
}

impl<'a> Reader<'a> {
    fn new(layer: &'a TileLayer) -> Self {
        Self { layer, key: (i32::MIN, i32::MIN), tile: None }
    }

    #[inline]
    fn get(&mut self, x: i32, y: i32) -> Px {
        let key = (x >> TILE_SHIFT, y >> TILE_SHIFT);
        if key != self.key {
            self.key = key;
            self.tile = self.layer.tile(key.0, key.1);
        }
        self.tile.map_or(PX_ZERO, |t| t[tile_index(x, y)])
    }
}

/// Largest channel difference between two premultiplied pixels, `0..=1`.
#[inline]
fn difference(a: Px, b: Px) -> f32 {
    let d = |i: usize| (a[i] as i32 - b[i] as i32).unsigned_abs();
    d(0).max(d(1)).max(d(2)).max(d(3)) as f32 / 65535.0
}

/// Work out which pixels a fill starting at `seed` covers.
///
/// Returns the bounding rectangle and one coverage byte per pixel of the
/// whole layer (row-major). Fully matching pixels get 255; the fringe of
/// near-matches around them gets partial coverage so that fills meet
/// anti-aliased outlines without leaving a halo.
pub fn fill_mask(reference: &TileLayer, seed: (i32, i32), reach: &Reach) -> Option<(IRect, Vec<u8>)> {
    let (w, h) = (reference.width(), reference.height());
    let (sx, sy) = seed;
    if sx < 0 || sy < 0 || sx >= w || sy >= h {
        return None;
    }
    let contiguous = reach.contiguous;
    let tolerance = reach.tolerance.clamp(0.0, 1.0);
    let mut reader = Reader::new(reference);
    let target = reader.get(sx, sy);
    let mut mask = vec![0u8; w as usize * h as usize];
    let idx = |x: i32, y: i32| (y * w + x) as usize;
    let mut bounds = IRect::EMPTY;

    if contiguous {
        let mut matches = |x: i32, y: i32| difference(reader.get(x, y), target) <= tolerance;
        let mut stack = vec![(sx, sy)];
        while let Some((x, y)) = stack.pop() {
            if mask[idx(x, y)] != 0 || !matches(x, y) {
                continue;
            }
            let (mut l, mut r) = (x, x);
            while l > 0 && mask[idx(l - 1, y)] == 0 && matches(l - 1, y) {
                l -= 1;
            }
            while r + 1 < w && mask[idx(r + 1, y)] == 0 && matches(r + 1, y) {
                r += 1;
            }
            mask[idx(l, y)..=idx(r, y)].fill(255);
            bounds.add(IRect::new(l, y, r + 1, y + 1));
            if reach.around[0] {
                // On from the other edge.
                if l == 0 && mask[idx(w - 1, y)] == 0 {
                    stack.push((w - 1, y));
                }
                if r == w - 1 && mask[idx(0, y)] == 0 {
                    stack.push((0, y));
                }
            }
            for ny in [y - 1, y + 1] {
                let Some((_, ny)) = round(l, ny, [w, h], reach.around) else { continue };
                // One seed per run of matching pixels in the neighbouring row.
                let mut i = l;
                while i <= r {
                    if mask[idx(i, ny)] == 0 && matches(i, ny) {
                        stack.push((i, ny));
                        while i <= r && mask[idx(i, ny)] == 0 && matches(i, ny) {
                            i += 1;
                        }
                    } else {
                        i += 1;
                    }
                }
            }
        }
    } else {
        for y in 0..h {
            let row = idx(0, y);
            let (mut x0, mut x1) = (w, 0);
            for x in 0..w {
                if difference(reader.get(x, y), target) <= tolerance {
                    mask[row + x as usize] = 255;
                    x0 = x0.min(x);
                    x1 = x1.max(x + 1);
                }
            }
            if x0 < x1 {
                bounds.add(IRect::new(x0, y, x1, y + 1));
            }
        }
    }
    if bounds.is_empty() {
        return None;
    }

    if contiguous && reach.gap > 0.0 {
        bounds = keep_part(&mut mask, [w, h], bounds, seed, reach);
    }
    let ring = finish_edge(&mut mask, reference, target, bounds, reach);
    Some((ring, mask))
}

/// Give an area its edge: pixels that touch it are covered by how nearly
/// they matched, and it grows under the lines round it if it is to. Gives
/// how far it goes then.
fn finish_edge(mask: &mut [u8], reference: &TileLayer, target: Px, bounds: IRect, reach: &Reach) -> IRect {
    let (w, h) = (reference.width(), reference.height());
    let idx = |x: i32, y: i32| (y * w + x) as usize;
    let tolerance = reach.tolerance.clamp(0.0, 1.0);
    let mut reader = Reader::new(reference);
    let (size, around) = ([w, h], reach.around);
    let ring = larger(bounds, 1, size, around);
    let soft = (1.0 - tolerance).max(1e-3);
    let mut rim = Vec::new();
    for y in ring.y0..ring.y1 {
        for x in ring.x0..ring.x1 {
            if mask[idx(x, y)] != 0 {
                continue;
            }
            let near = [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)];
            let inside = |&(x, y): &(i32, i32)| round(x, y, size, around).is_some_and(|(x, y)| mask[idx(x, y)] == 255);
            let Some(from) = near.into_iter().find(inside) else { continue };
            let d = difference(reader.get(x, y), target);
            // What matches and was left out is another area.
            if d <= tolerance {
                continue;
            }
            let cover = (1.0 - (d - tolerance) / soft).clamp(0.0, 1.0);
            // Stay below 255 so feathered pixels never count as region.
            mask[idx(x, y)] = (cover * 254.0) as u8;
            rim.push((x, y, d, from));
        }
    }
    if reach.grow <= 0.0 {
        return ring;
    }
    // Into the line, as long as it gets no fainter: that is its other side.
    let out = larger(bounds, reach.grow.ceil() as i32 + 1, size, around);
    let mut seen = vec![false; mask.len()];
    let mut queue: std::collections::VecDeque<_> = rim.into();
    for (x, y, ..) in &queue {
        seen[idx(*x, *y)] = true;
    }
    while let Some((x, y, d, from)) = queue.pop_front() {
        let apart = |a: i32, b: i32, n: i32, around: bool| {
            let d = (a - b).abs();
            if around { d.min((n - d).abs()) } else { d }
        };
        let far = ((apart(x, from.0, w, around[0]).pow(2) + apart(y, from.1, h, around[1]).pow(2)) as f32).sqrt();
        let cover = (reach.grow + 1.0 - far).clamp(0.0, 1.0);
        if cover <= 0.0 {
            continue;
        }
        let m = &mut mask[idx(x, y)];
        *m = (*m).max((cover * 254.0) as u8);
        for (x, y) in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)].into_iter().filter_map(|(x, y)| round(x, y, size, around)) {
            if mask[idx(x, y)] == 255 || seen[idx(x, y)] {
                continue;
            }
            let next = difference(reader.get(x, y), target);
            if next > tolerance && next >= d - 0.02 {
                seen[idx(x, y)] = true;
                queue.push_back((x, y, next, from));
            }
        }
    }
    out
}

/// Take what lies beyond gaps out of an area: what is left is the part round
/// `seed`. Gives its bounds.
fn keep_part(mask: &mut [u8], [w, h]: [i32; 2], bounds: IRect, seed: (i32, i32), reach: &Reach) -> IRect {
    let (gap, around) = (reach.gap, reach.around);
    // Where the image repeats, with a strip of what comes next all round.
    let strip = gap.ceil() as i32 * 3 + 4;
    let more = [0, 1].map(|i| if around[i] { strip } else { 0 });
    let area = if around == [false; 2] {
        bounds
    } else {
        let whole = |a: i32, b: i32, n: i32, i: usize| if around[i] { (-more[i], n + more[i]) } else { (a, b) };
        let ((x0, x1), (y0, y1)) = (whole(bounds.x0, bounds.x1, w, 0), whole(bounds.y0, bounds.y1, h, 1));
        IRect::new(x0, y0, x1, y1)
    };
    let places = || (area.y0..area.y1).flat_map(|y| (area.x0..area.x1).map(move |x| (x, y)));
    let at = |x: i32, y: i32| (y.rem_euclid(h) * w + x.rem_euclid(w)) as usize;
    let open: Vec<bool> = places().map(|(x, y)| mask[at(x, y)] == 255).collect();
    let bw = area.width() as usize;
    let parts = parts(&open, bw, gap);
    let of = |x: i32, y: i32| parts[(y - area.y0) as usize * bw + (x - area.x0) as usize];
    let mut own = HashSet::from([of(seed.0, seed.1)]);
    if around != [false; 2] {
        // What is in the strip is the same as on the other side, but for the
        // outermost of it, where the strip's own edge closes gaps.
        let sure = gap.ceil() as i32 + 2;
        let inner =
            IRect::new(area.x0 + more[0].min(sure), area.y0 + more[1].min(sure), area.x1 - more[0].min(sure), area.y1 - more[1].min(sure));
        let twice = places().filter(|(x, y)| inner.contains(*x, *y) && !(0..w).contains(x) | !(0..h).contains(y));
        let same: HashSet<(u32, u32)> = twice
            .map(|(x, y)| (of(x, y), of(x.rem_euclid(w), y.rem_euclid(h))))
            .filter(|(a, b)| a != b && *a != WALL && *b != WALL)
            .collect();
        loop {
            let before = own.len();
            for (a, b) in &same {
                if own.contains(a) || own.contains(b) {
                    own.extend([*a, *b]);
                }
            }
            if own.len() == before {
                break;
            }
        }
    }
    let mut kept = IRect::EMPTY;
    for (x, y) in places().filter(|(x, y)| (0..w).contains(x) && (0..h).contains(y)) {
        if own.contains(&of(x, y)) {
            kept.add(IRect::new(x, y, x + 1, y + 1));
        } else {
            mask[(y * w + x) as usize] = 0;
        }
    }
    kept
}

const WALL: u32 = u32::MAX;

/// Tell apart the areas of a picture that are open, as if openings between
/// them up to `gap` pixels wide were closed: a number for each pixel, the
/// same throughout an area, and [`WALL`] where it is not open.
///
/// Water rises from the places furthest from any line. Where two pools meet
/// in a narrow place they stay apart, if both are a good deal wider than that
/// place: else it is not a gap but one of them coming to an end.
fn parts(open: &[bool], w: usize, gap: f32) -> Vec<u32> {
    let h = open.len() / w.max(1);
    // With a line all round, since the image's edge closes gaps too.
    let (pw, ph) = (w + 2, h + 2);
    let inside = |i: usize| (i % pw >= 1 && i % pw <= w && i / pw >= 1 && i / pw <= h).then(|| (i / pw - 1) * w + i % pw - 1);
    let is_open = |i: usize| inside(i).is_some_and(|k| open[k]);
    let wall = nearest(pw, ph, |i| !is_open(i));
    let far: Vec<u32> = (0..pw * ph)
        .map(|i| {
            let j = wall[i] as usize;
            ((i % pw).abs_diff(j % pw).pow(2) + (i / pw).abs_diff(j / pw).pow(2)) as u32
        })
        .collect();
    let mut up: Vec<u32> = vec![WALL; pw * ph];
    let mut peak = far.clone();
    fn root(up: &mut [u32], mut i: u32) -> u32 {
        while up[i as usize] != i {
            up[i as usize] = up[up[i as usize] as usize];
            i = up[i as usize];
        }
        i
    }
    let near = |i: usize| [i - 1, i + 1, i - pw, i + pw];
    let join = |up: &mut [u32], peak: &mut [u32], a: u32, b: u32| {
        let (a, b) = if peak[a as usize] >= peak[b as usize] { (a, b) } else { (b, a) };
        up[b as usize] = a;
    };
    // Where it is wide, all that touches is one.
    let most = ((gap.max(0.0) + 1.0) / 2.0).powi(2).floor() as u32;
    let mut narrow = vec![Vec::new(); most as usize + 1];
    for i in 0..pw * ph {
        match far[i] {
            0 => {}
            d if d <= most => narrow[d as usize].push(i as u32),
            _ => {
                up[i] = i as u32;
                for n in [i - 1, i - pw] {
                    if up[n] != WALL {
                        let (a, b) = (root(&mut up, n as u32), root(&mut up, i as u32));
                        if a != b {
                            join(&mut up, &mut peak, a, b);
                        }
                    }
                }
            }
        }
    }
    for (d, places) in narrow.iter().enumerate().rev() {
        let end = ((d as f32).sqrt() * 1.5 + 1.0).powi(2);
        for &i in places {
            up[i as usize] = i;
            let mut pools: Vec<u32> = near(i as usize).into_iter().filter(|n| up[*n] != WALL).map(|n| n as u32).collect();
            pools.sort_by_key(|p| std::cmp::Reverse(far[*p as usize]));
            pools.iter_mut().for_each(|p| *p = root(&mut up, *p));
            // It belongs where the ground rises to, straight away from the
            // wall: there is nothing in between, as the wall is no nearer.
            let (x, y) = ((i as usize % pw) as f32, (i as usize / pw) as f32);
            let from = wall[i as usize] as usize;
            let (wx, wy) = ((from % pw) as f32, (from / pw) as f32);
            let long = (d as f32).sqrt();
            let higher = [32.0, 16.0, 8.0, 4.0, 2.0, 1.0].into_iter().find_map(|by| {
                let (px, py) = ((x + (x - wx) / long * by).round(), (y + (y - wy) / long * by).round());
                if px < 0.0 || py < 0.0 || px >= pw as f32 || py >= ph as f32 {
                    return None;
                }
                let k = py as usize * pw + px as usize;
                let clear = ((px - wx).powi(2) + (py - wy).powi(2)).sqrt() - (far[k] as f32).sqrt() < 0.5;
                (clear && far[k] > d as u32 && up[k] != WALL).then_some(k as u32)
            });
            let Some(first) = higher.map(|k| root(&mut up, k)).or(pools.first().copied()) else { continue };
            join(&mut up, &mut peak, first, i);
            for p in pools {
                let (a, b) = (root(&mut up, first), root(&mut up, p));
                if a != b && peak[a as usize].min(peak[b as usize]) as f32 <= end {
                    join(&mut up, &mut peak, a, b);
                }
            }
        }
    }
    (0..w * h)
        .map(|k| {
            let i = ((k / w + 1) * pw + k % w + 1) as u32;
            if up[i as usize] == WALL { WALL } else { root(&mut up, i) }
        })
        .collect()
}

/// Work out which pixels are in areas that lie wholly within a line drawn
/// round them, as [`fill_mask`] does. The areas are of the colour that the
/// line runs over most.
pub fn ringed_mask(reference: &TileLayer, line: &[Vec2], reach: &Reach) -> Option<(IRect, Vec<u8>)> {
    let (w, all) = (reference.width(), reference.bounds());
    let ring = Mask::polygon(line, all, false);
    if ring.rect.is_empty() {
        return None;
    }
    let mut reader = Reader::new(reference);
    let mut met: HashMap<Px, usize> = HashMap::new();
    for pair in line.windows(2) {
        let steps = (pair[1] - pair[0]).length().ceil().max(1.0);
        for k in 0..steps as usize {
            let p = pair[0] + (pair[1] - pair[0]) * (k as f32 / steps);
            if all.contains(p.x.floor() as i32, p.y.floor() as i32) {
                *met.entry(reader.get(p.x.floor() as i32, p.y.floor() as i32)).or_default() += 1;
            }
        }
    }
    let target = met.into_iter().max_by_key(|(px, n)| (*n, *px))?.0;
    let area = ring.rect.expand(1 + reach.gap.ceil() as i32).intersect(all);
    let bw = area.width() as usize;
    let places = || (area.y0..area.y1).flat_map(|y| (area.x0..area.x1).map(move |x| (x, y)));
    let open: Vec<bool> = places().map(|(x, y)| difference(reader.get(x, y), target) <= reach.tolerance).collect();
    let parts = parts(&open, bw, reach.gap);
    let out: HashSet<u32> = places().zip(&parts).filter(|((x, y), _)| ring.get(*x, *y) == 0).map(|(_, part)| *part).collect();
    let mut mask = vec![0u8; w as usize * all.height() as usize];
    let mut bounds = IRect::EMPTY;
    for ((x, y), part) in places().zip(&parts) {
        if *part != WALL && !out.contains(part) {
            mask[(y * w + x) as usize] = 255;
            bounds.add(IRect::new(x, y, x + 1, y + 1));
        }
    }
    if bounds.is_empty() {
        return None;
    }
    let edge = finish_edge(&mut mask, reference, target, bounds, reach);
    Some((edge, mask))
}

/// Paint `color` over `layer` through a coverage mask from [`fill_mask`].
pub fn apply_mask(layer: &mut TileLayer, rect: IRect, mask: &[u8], color: Rgba, opacity: f32, alpha_lock: bool) {
    let w = layer.width();
    let src = color.premul(opacity.clamp(0.0, 1.0));
    layer.for_each_tile_mut(rect, |tile, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let m = mask[(y * w + x) as usize];
                if m == 0 {
                    continue;
                }
                let px = &mut tile[tile_index(x, y)];
                let old = px_to_f(*px);
                let s = scale_pf(src, m as f32 / 255.0);
                let new = if alpha_lock {
                    // Recolour what is there without adding coverage.
                    let k = old[3];
                    [s[0] * k + old[0] * (1.0 - s[3]), s[1] * k + old[1] * (1.0 - s[3]), s[2] * k + old[2] * (1.0 - s[3]), old[3]]
                } else {
                    over_pf(old, s)
                };
                *px = f_to_px(new);
            }
        }
    });
    layer.compact(rect);
}

/// A fill under way: of each area that the pointer comes to, as one step.
pub struct Pour {
    /// What the areas are found in, as it was before any was filled.
    reference: TileLayer,
    /// The picture that is filled, as it was.
    was: TileLayer,
    /// The colour of the first area. Others like it can follow.
    like: Option<Px>,
    color: Rgba,
    opt: FillOptions,
    /// How much of each pixel is covered so far, and where.
    mask: Vec<u8>,
    rect: IRect,
}

impl Pour {
    /// Get ready to fill with a colour given in sRGB. Nothing is done yet.
    pub fn new(doc: &Document, color: Rgba, opt: FillOptions) -> Pour {
        let reference = if opt.sample_merged { flatten_to_layer(doc.source()) } else { doc.target().clone() };
        Pour {
            reference,
            was: doc.target().clone(),
            like: None,
            color: doc.state.space.color_from_srgb(color),
            opt,
            mask: vec![0; doc.width() as usize * doc.height() as usize],
            rect: IRect::EMPTY,
        }
    }

    /// Something has been filled, and an undo step been begun for it.
    pub fn some(&self) -> bool {
        !self.rect.is_empty()
    }

    /// Fill the area at a place, unless it is not like the first. False if
    /// there was nothing to fill.
    pub fn at(&mut self, doc: &mut Document, x: i32, y: i32) -> bool {
        // A place on one of the copies is meant as the same in the image.
        let Some((x, y)) = round(x, y, [doc.width(), doc.height()], doc.wrap) else { return false };
        if self.mask[(y * doc.width() + x) as usize] == 255 {
            return false;
        }
        let here = Reader::new(&self.reference).get(x, y);
        if self.like.is_some_and(|like| difference(here, like) > self.opt.tolerance) {
            return false;
        }
        let found = fill_mask(&self.reference, (x, y), &self.opt.reach(doc.wrap));
        let done = found.is_some_and(|(rect, mask)| self.add(doc, rect, mask));
        if done && self.like.is_none() {
            self.like = Some(here);
        }
        done
    }

    /// Fill the areas along the way from one place to another.
    pub fn along(&mut self, doc: &mut Document, from: Vec2, to: Vec2) {
        let steps = (to - from).length().ceil().max(1.0);
        for k in 1..=steps as usize {
            let p = from + (to - from) * (k as f32 / steps);
            self.at(doc, p.x.floor() as i32, p.y.floor() as i32);
        }
    }

    /// Fill the areas that lie within a line.
    pub fn within(&mut self, doc: &mut Document, line: &[Vec2]) -> bool {
        ringed_mask(&self.reference, line, &self.opt.reach(doc.wrap)).is_some_and(|(rect, mask)| self.add(doc, rect, mask))
    }

    /// Cover some more, as far as the selection goes.
    fn add(&mut self, doc: &mut Document, rect: IRect, mask: Vec<u8>) -> bool {
        let w = doc.width();
        let mut changed = IRect::EMPTY;
        for y in rect.y0..rect.y1 {
            for x in rect.x0..rect.x1 {
                let i = (y * w + x) as usize;
                let m = doc.selection().map_or(mask[i], |s| ((mask[i] as u32 * s.get(x, y) as u32 + 127) / 255) as u8);
                if m > self.mask[i] {
                    self.mask[i] = m;
                    changed.add(IRect::new(x, y, x + 1, y + 1));
                }
            }
        }
        if changed.is_empty() {
            return false;
        }
        if !self.some() {
            doc.checkpoint("Fill");
        }
        self.rect.add(changed);
        // From how it was, so that what is covered twice is no stronger.
        let tiles = IRect::new(
            changed.x0 >> TILE_SHIFT,
            changed.y0 >> TILE_SHIFT,
            ((changed.x1 - 1) >> TILE_SHIFT) + 1,
            ((changed.y1 - 1) >> TILE_SHIFT) + 1,
        );
        let whole = IRect::new(tiles.x0 << TILE_SHIFT, tiles.y0 << TILE_SHIFT, tiles.x1 << TILE_SHIFT, tiles.y1 << TILE_SHIFT);
        let (lock, layer) = (doc.target_lock(), doc.target_mut());
        for (x, y) in (tiles.y0..tiles.y1).flat_map(|y| (tiles.x0..tiles.x1).map(move |x| (x, y))) {
            layer.set_tile(x, y, self.was.tile_arc(x, y).cloned());
        }
        apply_mask(layer, whole.intersect(self.was.bounds()), &self.mask, self.color, self.opt.opacity, lock);
        doc.damage(changed);
        true
    }

    /// That was all. False if it was nothing.
    pub fn finish(self, doc: &mut Document) -> bool {
        if self.some() {
            doc.absorb_target();
        }
        self.some()
    }
}

/// Fill from a document position on the active layer with a colour given
/// in sRGB. Returns false if nothing was filled (and no undo step was
/// recorded).
#[cfg(test)]
pub fn bucket_fill(doc: &mut Document, x: i32, y: i32, color: Rgba, opt: FillOptions) -> bool {
    let mut pour = Pour::new(doc, color, opt);
    pour.at(doc, x, y);
    pour.finish(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composite::sample_merged;

    /// A white canvas with a black 2-pixel ring (a square outline).
    fn boxed() -> Document {
        let mut doc = Document::new(1, "t", 200, 150, Some(Rgba::WHITE));
        let black = Rgba::BLACK.to_px();
        let px = &mut doc.active_layer_mut().pixels;
        px.fill_rect(IRect::new(50, 40, 150, 42), black);
        px.fill_rect(IRect::new(50, 108, 150, 110), black);
        px.fill_rect(IRect::new(50, 40, 52, 110), black);
        px.fill_rect(IRect::new(148, 40, 150, 110), black);
        doc
    }

    fn red() -> Rgba {
        Rgba::rgb(1.0, 0.0, 0.0)
    }

    fn is_red(doc: &Document, x: i32, y: i32) -> bool {
        let p = sample_merged(doc.source(), x, y);
        p[0] > 0.99 && p[1] < 0.01 && p[2] < 0.01
    }

    #[test]
    fn contiguous_fill_stops_at_outlines() {
        let mut doc = boxed();
        assert!(bucket_fill(&mut doc, 100, 75, red(), FillOptions::default()));
        assert!(is_red(&doc, 100, 75) && is_red(&doc, 53, 43) && is_red(&doc, 147, 107));
        // The outline and everything outside it are untouched.
        assert_eq!(sample_merged(doc.source(), 50, 75), [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(sample_merged(doc.source(), 10, 10), [1.0, 1.0, 1.0, 1.0]);
        // The paint went onto the active (upper) layer only, as one undo step.
        assert_eq!(doc.state.layers[0].pixels.get(100, 75), Rgba::WHITE.to_px());
        assert!(doc.undo());
        assert!(!is_red(&doc, 100, 75));
    }

    #[test]
    fn outside_fill_goes_around_the_box() {
        let mut doc = boxed();
        assert!(bucket_fill(&mut doc, 5, 5, red(), FillOptions::default()));
        assert!(is_red(&doc, 5, 5) && is_red(&doc, 199, 149) && is_red(&doc, 100, 120));
        assert!(!is_red(&doc, 100, 75));
    }

    #[test]
    fn non_contiguous_fill_takes_every_match() {
        let mut doc = boxed();
        let opt = FillOptions { contiguous: false, ..Default::default() };
        assert!(bucket_fill(&mut doc, 5, 5, red(), opt));
        assert!(is_red(&doc, 5, 5) && is_red(&doc, 100, 75));
        assert_eq!(sample_merged(doc.source(), 50, 75), [0.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn tolerance_and_layer_sampling() {
        // A grey patch on the paint layer over white.
        let mut doc = Document::new(1, "t", 64, 64, Some(Rgba::WHITE));
        let grey = Rgba::rgb(0.9, 0.9, 0.9).to_px();
        doc.active_layer_mut().pixels.fill_rect(IRect::new(20, 20, 40, 40), grey);
        // Low tolerance: the patch is a boundary. High tolerance: it is not.
        let strict = FillOptions { tolerance: 0.02, ..Default::default() };
        let (rect, _) = fill_mask(&flatten_to_layer(doc.source()), (5, 5), &strict.reach([false; 2])).unwrap();
        assert_eq!(rect, IRect::new(0, 0, 64, 64));
        let mut d1 = Document::new(1, "t", 64, 64, Some(Rgba::WHITE));
        d1.active_layer_mut().pixels.fill_rect(IRect::new(20, 20, 40, 40), grey);
        assert!(bucket_fill(&mut d1, 5, 5, red(), strict));
        assert!(is_red(&d1, 5, 5) && !is_red(&d1, 30, 30));
        let loose = FillOptions { tolerance: 0.2, ..Default::default() };
        assert!(bucket_fill(&mut doc, 5, 5, red(), loose));
        assert!(is_red(&doc, 30, 30));

        // Sampling only the active layer: the patch is an island in transparency.
        let mut d2 = Document::new(1, "t", 64, 64, Some(Rgba::WHITE));
        d2.active_layer_mut().pixels.fill_rect(IRect::new(20, 20, 40, 40), grey);
        let own = FillOptions { sample_merged: false, tolerance: 0.02, ..Default::default() };
        assert!(bucket_fill(&mut d2, 30, 30, red(), own));
        assert!(is_red(&d2, 30, 30) && !is_red(&d2, 5, 5));
    }

    #[test]
    fn fringe_pixels_are_feathered_and_alpha_lock_is_respected() {
        // White, then a 50% grey column, then black: filling the white should
        // half-cover the grey column and leave the black alone.
        let mut layer = TileLayer::new(30, 10);
        layer.fill(Rgba::WHITE.to_px());
        layer.fill_rect(IRect::new(10, 0, 11, 10), Rgba::rgb(0.5, 0.5, 0.5).to_px());
        layer.fill_rect(IRect::new(11, 0, 30, 10), Rgba::BLACK.to_px());
        let (rect, mask) = fill_mask(&layer, (2, 5), &Reach { tolerance: 0.1, contiguous: true, ..Reach::default() }).unwrap();
        assert_eq!(rect, IRect::new(0, 0, 11, 10));
        assert_eq!(mask[5 * 30 + 9], 255);
        let fringe = mask[5 * 30 + 10];
        assert!((100..160).contains(&fringe), "{fringe}");
        assert_eq!(mask[5 * 30 + 11], 0);

        // Alpha lock: filling a layer that is transparent adds nothing.
        let mut doc = Document::new(1, "t", 32, 32, None);
        doc.active_layer_mut().alpha_lock = true;
        doc.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 8, 8), Rgba::BLACK.to_px());
        let opt = FillOptions { contiguous: false, sample_merged: false, ..Default::default() };
        assert!(bucket_fill(&mut doc, 20, 20, red(), opt));
        assert_eq!(doc.active_layer().pixels.get(20, 20), PX_ZERO);
        assert!(bucket_fill(&mut doc, 2, 2, red(), opt));
        assert!(is_red(&doc, 2, 2));
        assert_eq!(doc.active_layer().pixels.get(20, 20), PX_ZERO);
    }

    #[test]
    fn clicks_outside_the_canvas_do_nothing() {
        let mut doc = boxed();
        let depth = doc.undo_depth();
        assert!(!bucket_fill(&mut doc, -3, 10, red(), FillOptions::default()));
        assert!(!bucket_fill(&mut doc, 10, 999, red(), FillOptions::default()));
        assert_eq!(doc.undo_depth(), depth);
    }

    /// White, with two rooms side by side and an opening of some pixels in
    /// the wall between them.
    fn rooms(opening: i32) -> Document {
        let mut doc = Document::new(1, "t", 120, 60, Some(Rgba::WHITE));
        let black = f_to_px([0.0, 0.0, 0.0, 1.0]);
        let (top, bottom) = (30 - opening / 2, 30 - opening / 2 + opening);
        for r in [[10, 10, 110, 12], [10, 48, 110, 50], [10, 10, 12, 50], [108, 10, 110, 50], [59, 10, 61, top], [59, bottom, 61, 50]] {
            doc.target_mut().fill_rect(IRect::new(r[0], r[1], r[2], r[3]), black);
        }
        doc
    }

    #[test]
    fn gaps_are_closed_up_to_their_width() {
        for (opening, gap, through) in
            [(6, 0.0, true), (6, 4.0, true), (6, 6.0, false), (6, 20.0, false), (16, 10.0, true), (16, 17.0, false)]
        {
            let mut doc = rooms(opening);
            assert!(bucket_fill(&mut doc, 30, 30, red(), FillOptions { gap, ..Default::default() }));
            assert_eq!(is_red(&doc, 90, 30), through, "{opening} {gap}");
            // Into every corner of its own room, and up to the gap.
            for (x, y) in [(12, 12), (12, 47), (58, 12), (58, 47), (57, 30)] {
                assert!(is_red(&doc, x, y), "{x} {y}, {opening} {gap}");
            }
            assert!(through || !is_red(&doc, 63, 30));
            assert!(!is_red(&doc, 5, 5));
        }
    }

    #[test]
    fn a_shape_that_narrows_is_filled_to_its_tip() {
        // A wedge, closing from 40 pixels to none, and then a long strip.
        let mut doc = Document::new(1, "t", 220, 60, Some(Rgba::BLACK));
        let white = f_to_px([1.0; 4]);
        for x in 0..100 {
            let half = 20 - x / 6;
            doc.target_mut().fill_rect(IRect::new(x, 30 - half, x + 1, 30 + half), white);
        }
        doc.target_mut().fill_rect(IRect::new(100, 28, 210, 31), white);
        assert!(bucket_fill(&mut doc, 5, 30, red(), FillOptions { gap: 24.0, ..Default::default() }));
        assert!(is_red(&doc, 97, 30) && is_red(&doc, 205, 29));
        // And as well from the narrow end.
        doc.undo();
        assert!(bucket_fill(&mut doc, 205, 29, red(), FillOptions { gap: 24.0, ..Default::default() }));
        assert!(is_red(&doc, 5, 30));
    }

    #[test]
    fn growing_goes_under_the_line_and_not_beyond() {
        let mut doc = rooms(0);
        let opt = FillOptions { grow: 1.0, ..Default::default() };
        assert!(bucket_fill(&mut doc, 30, 30, red(), opt));
        assert!(is_red(&doc, 11, 30) && !is_red(&doc, 10, 30) && !is_red(&doc, 9, 30));
        doc.undo();
        assert!(bucket_fill(&mut doc, 30, 30, red(), FillOptions { grow: 9.0, ..opt }));
        assert!(is_red(&doc, 10, 30) && !is_red(&doc, 9, 30) && !is_red(&doc, 61, 30));
    }

    #[test]
    fn one_pour_fills_all_that_is_like_the_first() {
        let mut doc = rooms(0);
        let mut pour = Pour::new(&doc, red(), FillOptions { opacity: 0.5, grow: 2.0, ..Default::default() });
        assert!(pour.at(&mut doc, 30, 30) && !pour.at(&mut doc, 31, 30));
        pour.along(&mut doc, Vec2::new(30.0, 30.0), Vec2::new(90.0, 30.0));
        assert!(pour.finish(&mut doc));
        let half = |x: i32| (sample_merged(doc.source(), x, 30)[1] - 0.5).abs() < 0.01;
        assert!(half(30) && half(90));
        // The wall was grown under from both sides, but covered once.
        let wall = sample_merged(doc.source(), 60, 30);
        assert!((wall[0] - 0.5).abs() < 0.01 && wall[1] < 0.01);
        assert!(doc.undo() && !doc.undo());
    }

    #[test]
    fn where_the_image_repeats_it_goes_round_the_edges() {
        let black = Rgba::BLACK.to_px();
        // A wall down the middle and one across: one room, over the edges.
        let room = |gate: i32| {
            let mut doc = Document::new(1, "t", 120, 80, Some(Rgba::WHITE));
            doc.target_mut().fill_rect(IRect::new(58, 0, 62, 80), black);
            doc.target_mut().fill_rect(IRect::new(0, 38, 120, 42), black);
            // One at the edge, with an opening.
            doc.target_mut().fill_rect(IRect::new(0, 0, 3, 20 - gate / 2), black);
            doc.target_mut().fill_rect(IRect::new(0, 20 + gate / 2, 3, 80), black);
            doc
        };
        let filled = |doc: &Document| [(30, 20), (90, 20), (30, 60), (90, 60)].map(|(x, y)| is_red(doc, x, y));
        for (wrap, gap, expected) in [
            ([false; 2], 0.0, [true, false, false, false]),
            ([true, false], 0.0, [true, true, false, false]),
            ([false, true], 0.0, [true, false, true, false]),
            ([true; 2], 0.0, [true; 4]),
            // The opening is closed, and it stays on its side of it.
            ([true, false], 12.0, [true, false, false, false]),
            ([true; 2], 12.0, [true, false, true, false]),
            ([true; 2], 6.0, [true; 4]),
        ] {
            let mut doc = room(8);
            doc.wrap = wrap;
            assert!(bucket_fill(&mut doc, 30, 20, red(), FillOptions { gap, ..Default::default() }));
            assert_eq!(filled(&doc), expected, "{wrap:?} {gap}");
        }
        // A click on a copy beside the image is one on the image.
        let mut doc = room(8);
        doc.wrap = [true, false];
        assert!(bucket_fill(&mut doc, 30 - 120, 20, red(), FillOptions::default()) && is_red(&doc, 30, 20));
        assert!(!bucket_fill(&mut doc, 30, 20 - 80, red(), FillOptions::default()));
        // It goes under a line that is on the other side of the edge.
        let mut doc = Document::new(1, "t", 120, 80, Some(Rgba::WHITE));
        doc.target_mut().fill_rect(IRect::new(0, 0, 3, 80), black);
        doc.target_mut().fill_rect(IRect::new(40, 0, 43, 80), black);
        doc.wrap = [true, false];
        assert!(bucket_fill(&mut doc, 100, 20, red(), FillOptions { grow: 1.0, ..Default::default() }));
        assert!(is_red(&doc, 119, 20) && is_red(&doc, 0, 20) && !is_red(&doc, 2, 20) && !is_red(&doc, 20, 20) && is_red(&doc, 42, 20));
    }

    #[test]
    fn what_is_encircled_is_filled() {
        let mut doc = rooms(4);
        // Round both rooms, with the outside white inside the line too.
        let line = [Vec2::new(4.0, 4.0), Vec2::new(116.0, 4.0), Vec2::new(116.0, 56.0), Vec2::new(4.0, 56.0), Vec2::new(4.0, 4.0)];
        let mut pour = Pour::new(&doc, red(), FillOptions::default());
        assert!(pour.within(&mut doc, &line) && pour.finish(&mut doc));
        assert!(is_red(&doc, 30, 30) && is_red(&doc, 90, 30) && !is_red(&doc, 7, 7) && !is_red(&doc, 2, 2));
        // Round one of them: only if the gap is closed is it within.
        let line = line.map(|p| Vec2::new(p.x.min(70.0), p.y));
        for (gap, filled) in [(0.0, false), (8.0, true)] {
            let mut doc = rooms(4);
            let mut pour = Pour::new(&doc, red(), FillOptions { gap, ..Default::default() });
            assert_eq!(pour.within(&mut doc, &line), filled);
            assert_eq!((is_red(&doc, 30, 30), is_red(&doc, 90, 30)), (filled, false));
        }
    }
}
