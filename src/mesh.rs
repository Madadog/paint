//! Bending a block of pixels by a mesh: points laid over it in rows and
//! columns, each of which can be pulled somewhere else.
//!
//! The block follows smoothly, as a sheet of rubber would: curves through
//! the points carry everything between them along. To draw it, the sheet
//! is cut up into triangles too small for the bend to show in, and each
//! pixel takes its paint from the place in the block its triangle says.

use crate::color::{Px, f_to_px, over_pf, px_to_f};
use crate::resample::{Pyramid, Warp, clean};
use crate::tiles::{IRect, TILE_SHIFT, TileData, tile_index, tile_rect};
use eframe::egui::{Vec2, vec2};
use std::collections::HashMap;
use std::sync::Arc;

/// The most parts a mesh has either way.
pub const MOST: usize = 10;

/// Points over a block of pixels, and where they have been pulled to, both
/// in the block's own coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct Mesh {
    from: Vec2,
    size: Vec2,
    /// How many parts it has across and down; there is one more point.
    parts: [usize; 2],
    points: Vec<Vec2>,
}

/// How much each of four points in a row counts at `t` between the middle
/// two: a smooth curve through them all.
fn weights(t: f32) -> [f32; 4] {
    let (t2, t3) = (t * t, t * t * t);
    [-0.5 * t + t2 - 0.5 * t3, 1.0 - 2.5 * t2 + 1.5 * t3, 0.5 * t + 2.0 * t2 - 1.5 * t3, -0.5 * t2 + 0.5 * t3]
}

/// Which points count at a place `u` parts along a row of `n` parts, and
/// how much. Past either end the row goes on as its last part does.
fn along(u: f32, n: usize) -> [(usize, f32); 4] {
    let cell = (u.floor() as i32).clamp(0, n as i32 - 1);
    let t = u - cell as f32;
    // Outside the block, straight on.
    let w = if t < 0.0 {
        let (a, b) = (weights(0.0), slope(0.0));
        std::array::from_fn(|i| a[i] + b[i] * t)
    } else if t > 1.0 {
        let (a, b) = (weights(1.0), slope(1.0));
        std::array::from_fn(|i| a[i] + b[i] * (t - 1.0))
    } else {
        weights(t)
    };
    let mut out = [(0, 0.0); 4];
    for (i, o) in out.iter_mut().enumerate() {
        *o = ((cell + i as i32 - 1).clamp(0, n as i32) as usize, w[i]);
    }
    // There is no point before the first or after the last: one is made up
    // as far off as its neighbour is on the other side.
    if cell == 0 {
        out[0] = (0, 0.0);
        out[1].1 += 2.0 * w[0];
        out[2].1 -= w[0];
    }
    if cell == n as i32 - 1 {
        out[3] = (n, 0.0);
        out[2].1 += 2.0 * w[3];
        out[1].1 -= w[3];
    }
    out
}

/// How fast [`weights`] change.
fn slope(t: f32) -> [f32; 4] {
    let t2 = t * t;
    [-0.5 + 2.0 * t - 1.5 * t2, -5.0 * t + 4.5 * t2, 0.5 + 4.0 * t - 4.5 * t2, -t + 1.5 * t2]
}

impl Mesh {
    /// The block it was laid over.
    pub fn rect(&self) -> IRect {
        let to = self.from + self.size;
        IRect::new(self.from.x.round() as i32, self.from.y.round() as i32, to.x.round() as i32, to.y.round() as i32)
    }

    /// One that leaves a block as it is.
    pub fn flat(rect: IRect, across: usize, down: usize) -> Mesh {
        let parts = [across.clamp(1, MOST), down.clamp(1, MOST)];
        let (from, size) = (vec2(rect.x0 as f32, rect.y0 as f32), vec2(rect.width() as f32, rect.height() as f32));
        let mut mesh = Mesh { from, size, parts, points: Vec::new() };
        mesh.points = (0..(parts[0] + 1) * (parts[1] + 1)).map(|i| mesh.home(i)).collect();
        mesh
    }

    /// Where a point was to begin with.
    fn home(&self, i: usize) -> Vec2 {
        let (x, y) = (i % (self.parts[0] + 1), i / (self.parts[0] + 1));
        self.from + self.size * vec2(x as f32 / self.parts[0] as f32, y as f32 / self.parts[1] as f32)
    }

    pub fn is_flat(&self) -> bool {
        self.points.iter().enumerate().all(|(i, p)| (*p - self.home(i)).length() < 1e-3)
    }

    pub fn parts(&self) -> [usize; 2] {
        self.parts
    }

    pub fn points(&self) -> &[Vec2] {
        &self.points
    }

    pub fn put(&mut self, i: usize, to: Vec2) {
        if let Some(p) = self.points.get_mut(i) {
            *p = to;
        }
    }

    /// The points that count at a place of the block, and how much.
    fn counts(&self, p: Vec2) -> [(usize, f32); 16] {
        let at = (p - self.from) / self.size.max(Vec2::splat(1e-3)) * vec2(self.parts[0] as f32, self.parts[1] as f32);
        let (xs, ys) = (along(at.x, self.parts[0]), along(at.y, self.parts[1]));
        std::array::from_fn(|i| {
            let ((x, wx), (y, wy)) = (xs[i % 4], ys[i / 4]);
            (y * (self.parts[0] + 1) + x, wx * wy)
        })
    }

    /// Where a place of the block is pulled to.
    pub fn at(&self, p: Vec2) -> Vec2 {
        self.counts(p).iter().fold(Vec2::ZERO, |sum, (i, w)| sum + self.points[*i] * *w)
    }

    /// Pull the sheet itself, held at a place of the block: the points
    /// round it share the way, those nearest taking the most of it.
    pub fn pull(&mut self, p: Vec2, by: Vec2) {
        let mut sums: HashMap<usize, f32> = HashMap::new();
        for (i, w) in self.counts(p) {
            *sums.entry(i).or_default() += w;
        }
        let whole: f32 = sums.values().map(|w| w * w).sum();
        if whole > 1e-6 {
            for (i, w) in sums {
                self.points[i] += by * (w / whole);
            }
        }
    }

    /// The same bend, as near as can be, with another number of points.
    pub fn divided(&self, across: usize, down: usize) -> Mesh {
        let rect =
            IRect::new(self.from.x as i32, self.from.y as i32, (self.from.x + self.size.x) as i32, (self.from.y + self.size.y) as i32);
        let mut mesh = Mesh::flat(rect, across, down);
        mesh.points = mesh.points.iter().map(|p| self.at(*p)).collect();
        mesh
    }

    /// The place of the block that lies over `p`, if the sheet covers it:
    /// the topmost, where it is folded.
    pub fn back(&self, p: Vec2) -> Option<Vec2> {
        const FINE: usize = 8;
        let (nx, ny) = (self.parts[0] * FINE, self.parts[1] * FINE);
        let place = |x: usize, y: usize| self.from + self.size * vec2(x as f32 / nx as f32, y as f32 / ny as f32);
        let mut found = None;
        for y in 0..ny {
            for x in 0..nx {
                let s = [place(x, y), place(x + 1, y), place(x + 1, y + 1), place(x, y + 1)];
                let d = s.map(|s| self.at(s));
                for [a, b, c] in [[0, 1, 2], [0, 2, 3]] {
                    let t = Facet::new([d[a], d[b], d[c]], [s[a], s[b], s[c]]);
                    if let Some(t) = t.filter(|t| t.covers(p)) {
                        found = Some(t.source(p));
                    }
                }
            }
        }
        found
    }
}

/// A small triangle of the sheet: where it lies, and what part of the block
/// it shows.
struct Facet {
    at: [Vec2; 3],
    from: Vec2,
    /// How the place in the block changes, a pixel to the right and a
    /// pixel down.
    right: Vec2,
    down: Vec2,
}

/// Twice the area of a triangle, by which way round it goes.
fn twice(a: Vec2, b: Vec2, c: Vec2) -> f32 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

impl Facet {
    fn new(mut at: [Vec2; 3], mut source: [Vec2; 3]) -> Option<Facet> {
        let mut area = twice(at[0], at[1], at[2]);
        if area < 0.0 {
            at.swap(1, 2);
            source.swap(1, 2);
            area = -area;
        }
        if area < 1e-6 || !area.is_finite() {
            return None;
        }
        let (e1, e2) = (at[1] - at[0], at[2] - at[0]);
        let (s1, s2) = (source[1] - source[0], source[2] - source[0]);
        Some(Facet { at, from: source[0], right: (s1 * e2.y - s2 * e1.y) / area, down: (s2 * e1.x - s1 * e2.x) / area })
    }

    /// Whether a point is in it. One on an edge two of them share is in
    /// exactly one.
    fn covers(&self, p: Vec2) -> bool {
        (0..3).all(|i| {
            let (a, b) = (self.at[i], self.at[(i + 1) % 3]);
            // Worked out from the same end for both, so they agree.
            let forward = (a.x, a.y) < (b.x, b.y);
            let side = if forward { twice(a, b, p) } else { -twice(b, a, p) };
            side > 0.0 || (side == 0.0 && forward)
        })
    }

    /// How many pixels of the block, along a side, one of these covers.
    fn reduction(&self) -> f32 {
        (self.right.x * self.down.y - self.right.y * self.down.x).abs().sqrt()
    }

    fn source(&self, p: Vec2) -> Vec2 {
        let d = p - self.at[0];
        self.from + self.right * d.x + self.down * d.y
    }
}

/// A bent block ready to be drawn: its triangles, and which of them each
/// tile shows.
pub struct Sheet {
    facets: Vec<Facet>,
    tiles: HashMap<(i32, i32), Vec<u32>>,
    bounds: IRect,
}

impl Sheet {
    /// Cut for pixels taken `step` at a time each way.
    pub fn new(mesh: &Mesh, then: &Warp, rect: IRect, canvas: IRect, step: i32) -> Sheet {
        // One pixel more all round, for the edges to fade out into.
        let (from, size) = (vec2(rect.x0 as f32 - 1.0, rect.y0 as f32 - 1.0), vec2(rect.width() as f32 + 2.0, rect.height() as f32 + 2.0));
        // How big it comes out, going by its points.
        let rows = mesh.parts[0] + 1;
        let out: Vec<Option<Vec2>> = mesh.points.iter().map(|p| then.to_doc(*p)).collect();
        let far = |a: usize, b: usize| out[a].zip(out[b]).map_or(0.0, |(a, b)| (a - b).length());
        let wide = (0..=mesh.parts[1]).map(|y| (0..mesh.parts[0]).map(|x| far(y * rows + x, y * rows + x + 1)).sum::<f32>());
        let high = (0..rows).map(|x| (0..mesh.parts[1]).map(|y| far(y * rows + x, (y + 1) * rows + x)).sum::<f32>());
        let cuts = |long: f32, parts: usize| ((long / (8 * step) as f32).ceil() as usize).clamp(parts * 8, 400);
        let (nx, ny) = (cuts(wide.fold(0.0, f32::max), mesh.parts[0]), cuts(high.fold(0.0, f32::max), mesh.parts[1]));

        let corner = |x: usize, y: usize| {
            let s = from + size * vec2(x as f32 / nx as f32, y as f32 / ny as f32);
            (s, then.to_doc(mesh.at(s)))
        };
        let corners: Vec<(Vec2, Option<Vec2>)> = (0..=ny).flat_map(|y| (0..=nx).map(move |x| corner(x, y))).collect();
        let mut sheet = Sheet { facets: Vec::new(), tiles: HashMap::new(), bounds: IRect::EMPTY };
        for y in 0..ny {
            for x in 0..nx {
                let i = y * (nx + 1) + x;
                let quad = [i, i + 1, i + nx + 2, i + nx + 1].map(|i| corners[i]);
                for [a, b, c] in [[0, 1, 2], [0, 2, 3]] {
                    let t = [quad[a], quad[b], quad[c]];
                    let [Some(p), Some(q), Some(r)] = t.map(|(_, d)| d) else { continue };
                    let Some(facet) = Facet::new([p, q, r], t.map(|(s, _)| s)) else { continue };
                    let (low, high) = (p.min(q).min(r), p.max(q).max(r));
                    let area = IRect::new(low.x.floor() as i32, low.y.floor() as i32, high.x.ceil() as i32, high.y.ceil() as i32);
                    let area = area.intersect(canvas);
                    if area.is_empty() {
                        continue;
                    }
                    sheet.bounds.add(area);
                    for ty in (area.y0 >> TILE_SHIFT)..=((area.y1 - 1) >> TILE_SHIFT) {
                        for tx in (area.x0 >> TILE_SHIFT)..=((area.x1 - 1) >> TILE_SHIFT) {
                            sheet.tiles.entry((tx, ty)).or_default().push(sheet.facets.len() as u32);
                        }
                    }
                    sheet.facets.push(facet);
                }
            }
        }
        sheet
    }

    /// The pixels it can touch.
    pub fn bounds(&self) -> IRect {
        self.bounds
    }

    /// One tile of it, or nothing if that stays empty; worked out for one
    /// pixel in `step` each way.
    pub fn tile(
        &self,
        pixels: &Pyramid,
        (tx, ty): (i32, i32),
        hard: bool,
        step: i32,
        used: &mut Option<Arc<TileData>>,
    ) -> Option<Arc<TileData>> {
        let mut made = None;
        let part = tile_rect(tx, ty).intersect(self.bounds);
        let facets = self.tiles.get(&(tx, ty))?;
        let (mut from, mut to) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN));
        let (mut least, mut most) = (f32::MAX, 0f32);
        for f in facets.iter().map(|i| &self.facets[*i as usize]) {
            for p in f.at {
                let p = f.source(p);
                (from, to) = (from.min(p), to.max(p));
            }
            (least, most) = (least.min(f.reduction()), most.max(f.reduction()));
        }
        // A cell's middle can lie a little way out of what it is taken for.
        let near = pixels.near(from - Vec2::splat(1.0), to + Vec2::splat(1.0), [least, most].map(|r| r * step as f32), hard)?;
        for i in facets {
            let f = &self.facets[*i as usize];
            let (low, high) = (f.at[0].min(f.at[1]).min(f.at[2]), f.at[0].max(f.at[1]).max(f.at[2]));
            let area = IRect::new(low.x.floor() as i32, low.y.floor() as i32, high.x.ceil() as i32, high.y.ceil() as i32);
            let area = area.intersect(part);
            let reduction = f.reduction() * step as f32;
            // The cells, each of `step` pixels across and down, whose middles
            // it may hold.
            let (left, top) = (area.x0 & !(step - 1), area.y0 & !(step - 1));
            for y in (top..area.y1).step_by(step as usize) {
                for x in (left..area.x1).step_by(step as usize) {
                    let p = vec2(x as f32, y as f32) + Vec2::splat(step as f32 * 0.5);
                    if !f.covers(p) {
                        continue;
                    }
                    let px = f_to_px(near.sample(whole(f.source(p)), reduction));
                    if px[3] == 0 {
                        continue;
                    }
                    let Some(tile) = Arc::get_mut(made.get_or_insert_with(|| clean(used))) else { continue };
                    // Folded over, it lies on top of itself.
                    let lay = |under: &mut Px| {
                        *under = if px[3] == 65535 || under[3] == 0 { px } else { f_to_px(over_pf(px_to_f(*under), px_to_f(px))) };
                    };
                    let cell = IRect::new(x, y, x + step, y + step).intersect(part);
                    for y in cell.y0..cell.y1 {
                        let i = tile_index(cell.x0, y);
                        tile[i..i + cell.width() as usize].iter_mut().for_each(lay);
                    }
                }
            }
        }
        made
    }
}

/// A place all but in the middle of a pixel, put there: where the sheet is
/// not bent, pixels come through as they are.
fn whole(p: Vec2) -> Vec2 {
    let middle = vec2(p.x.floor() + 0.5, p.y.floor() + 0.5);
    if (p - middle).abs().max_elem() < 4e-3 { middle } else { p }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;
    use crate::resample::Placement;
    use crate::tiles::TileLayer;

    fn chequers() -> (TileLayer, Pyramid, IRect) {
        let mut layer = TileLayer::new(300, 200);
        let rect = IRect::new(40, 30, 240, 150);
        for y in 0..12 {
            for x in 0..20 {
                let c = if (x + y) % 2 == 0 { Rgba::rgb(0.9, 0.2, 0.1) } else { Rgba::rgb(0.2, 0.6, 0.9) };
                let (x, y) = (40 + x * 10, 30 + y * 10);
                layer.fill_rect(IRect::new(x, y, x + 10, y + 10), c.to_px());
            }
        }
        let pixels = Pyramid::new(&layer, rect);
        (layer, pixels, rect)
    }

    fn lay(pixels: &Pyramid, mesh: Mesh) -> TileLayer {
        let place = Warp::Placed(Placement::identity(pixels.rect()));
        pixels.place(Warp::Bent(Arc::new(mesh), Box::new(place)), &TileLayer::new(300, 200), false).0
    }

    #[test]
    fn a_flat_mesh_changes_nothing() {
        let (layer, pixels, rect) = chequers();
        for (a, b) in [(1, 1), (3, 2), (10, 10)] {
            let mesh = Mesh::flat(rect, a, b);
            assert!(mesh.is_flat());
            for p in [vec2(40.0, 30.0), vec2(77.7, 101.3), vec2(38.0, 155.0)] {
                assert!((mesh.at(p) - p).length() < 1e-2, "{p:?} {:?}", mesh.at(p));
            }
            let out = lay(&pixels, mesh);
            let (a, b) = (layer.to_rgba8(), out.to_rgba8());
            assert!(a == b, "{} bytes differ", a.iter().zip(&b).filter(|(a, b)| a != b).count());
        }
    }

    #[test]
    fn points_take_the_picture_with_them_and_leave_the_rest() {
        let (layer, pixels, rect) = chequers();
        let mut mesh = Mesh::flat(rect, 8, 8);
        // The point in the middle, over the corner of four squares.
        mesh.put(40, mesh.points()[40] + vec2(9.0, 5.0));
        assert!((mesh.at(vec2(140.0, 90.0)) - vec2(149.0, 95.0)).length() < 1e-3);
        let back = mesh.back(vec2(149.0, 95.0)).unwrap();
        assert!((back - vec2(140.0, 90.0)).length() < 0.5, "{back:?}");
        assert_eq!(mesh.back(vec2(10.0, 10.0)), None);
        let out = lay(&pixels, mesh);
        // No holes, and what is two parts away is as it was.
        for y in 30..150 {
            for x in 40..240 {
                assert_eq!(out.get(x, y)[3], 65535, "{x},{y}");
            }
        }
        assert!((30..150).all(|y| (40..85).all(|x| out.get(x, y) == layer.get(x, y))));
        assert!(out.get(145, 85) != layer.get(145, 85));
    }

    #[test]
    fn the_sheet_can_be_pulled_anywhere_and_divided_afresh() {
        let (_, _, rect) = chequers();
        let mut mesh = Mesh::flat(rect, 3, 3);
        for (at, by) in [(vec2(100.0, 77.0), vec2(9.0, -4.0)), (vec2(40.0, 30.0), vec2(-5.0, 2.0)), (vec2(239.0, 90.0), vec2(6.0, 6.0))] {
            let before = mesh.at(at);
            mesh.pull(at, by);
            assert!((mesh.at(at) - before - by).length() < 1e-2);
        }
        let finer = mesh.divided(6, 6);
        assert_eq!(finer.parts(), [6, 6]);
        for p in [vec2(60.0, 50.0), vec2(140.0, 90.0), vec2(200.0, 140.0)] {
            assert!((finer.at(p) - mesh.at(p)).length() < 1.0);
        }
    }
}
