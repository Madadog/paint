//! Watercolour, worked out as what it is: a thin film of water on paper that
//! levels out, carries pigment along, dries, and leaves it behind.
//!
//! The water flows from where it stands high to where it stands low, the more
//! readily the deeper it is. Paper that is dry holds its edge where it is
//! until more water stands there than the edge can bear. At the edge it dries
//! the fastest, so that water flows there from within and brings pigment: that
//! is how the dark rim comes about, as round a drop of coffee. Pigment sinks,
//! sooner into the valleys of the paper, and some of it is lifted again by the
//! water. Water run into paint that is half dry pushes the pigment before it.
//!
//! What is left is a filter for the light: twice as much pigment lets through
//! the square of what one layer does, in each band of the spectrum, so a thin
//! wash is not only paler but of another hue.

use super::path::Spacer;
use super::sheet::Ground;
use super::{Brush, Engine, PaintCtx, StrokePoint};
use crate::color::{PF_ZERO, Pf, Px, f_to_px, px_to_f};
use crate::pigment::Paint;
use crate::tiles::IRect;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// The settings of watercolour.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Water {
    /// How much water is in the brush. With little of it only the high places
    /// of the paper are touched.
    pub water: f32,
    /// How much pigment there is in it: at 1 it dries to the colour in hand.
    pub pigment: f32,
    /// How damp the paper is before.
    pub damp: f32,
    /// How much faster it dries at the edge.
    pub rim: f32,
    /// How coarse the pigment is.
    pub grains: f32,
    /// How long it takes to dry, in seconds.
    pub dries: f32,
}

impl Default for Water {
    fn default() -> Self {
        Self { water: 0.7, pigment: 0.7, damp: 0.0, rim: 0.5, grains: 0.4, dries: 5.0 }
    }
}

impl Water {
    /// Whether it is what a brush has if nothing else is said.
    pub fn is_usual(&self) -> bool {
        *self == Self::default()
    }
}

/// Cells from side to side of a tile, and with those of its neighbours that
/// are next to it.
const SIDE: usize = 32;
const WIDE: usize = SIDE + 2;
const CELLS: usize = WIDE * WIDE;
/// In how many steps a full film dries.
const DRYING: f32 = 160.0;
/// How readily water flows: more would not be stable.
const FLOW: f32 = 0.22;
/// How deep the film is at most, for that to hold.
const DEEPEST: f32 = 1.45;

#[derive(Clone)]
struct Tile {
    at: (i32, i32),
    /// The depth of the water, as shares of what a full brush leaves.
    water: Vec<f32>,
    /// The pigment in it, and the pigment that lies on the paper.
    swims: Vec<f32>,
    lies: Vec<f32>,
    /// How far a cell is within what has been wet: a half at the edge.
    within: Vec<f32>,
    /// What share of the paper has been touched there.
    share: Vec<f32>,
    /// How much of the dry air from beyond the edge gets there.
    airy: Vec<f32>,
    /// How high the paper is.
    high: Vec<f32>,
    /// Whether there is water that flows.
    wet: bool,
    fresh: bool,
    /// What was last put into the stroke there.
    put: Vec<Px>,
}

#[derive(Default)]
pub struct WaterEngine {
    spacer: Spacer,
    pts: Vec<StrokePoint>,
    tiles: Vec<Tile>,
    of: HashMap<(i32, i32), usize>,
    /// How many pixels a cell is from side to side.
    cell: i32,
    /// What is left of the light for so many 64ths of a layer of pigment.
    light: Vec<[f32; 3]>,
    /// The time that the water has got to, in seconds.
    now: f32,
    damp: f32,
    /// How much of that is left where nothing has been painted.
    moist: f32,
    last: StrokePoint,
}

const THICKEST: usize = 64 * 6;

#[inline]
fn index(x: usize, y: usize) -> usize {
    y * WIDE + x
}

impl WaterEngine {
    /// The tile at a place, made if there is none.
    fn tile(&mut self, ground: &Ground<'_>, at: (i32, i32)) -> usize {
        if let Some(i) = self.of.get(&at) {
            return *i;
        }
        let cell = self.cell;
        let high = (0..CELLS)
            .map(|i| {
                let middle = |t: i32, i: usize| ((t * SIDE as i32 + i as i32 - 1) * cell) as f32 + (cell - 1) as f32 * 0.5;
                0.5 + (ground.high(middle(at.0, i % WIDE), middle(at.1, i / WIDE)) - 0.5) * ground.rough()
            })
            .collect();
        let none = vec![0.0f32; CELLS];
        self.tiles.push(Tile {
            at,
            water: vec![self.moist; CELLS],
            swims: none.clone(),
            lies: none.clone(),
            within: if self.moist > 0.0 { vec![1.0; CELLS] } else { none.clone() },
            share: if self.moist > 0.0 { vec![1.0; CELLS] } else { none.clone() },
            airy: none,
            high,
            wet: self.moist > 0.0,
            fresh: false,
            put: Vec::new(),
        });
        self.of.insert(at, self.tiles.len() - 1);
        self.tiles.len() - 1
    }

    /// The brush leaves water and pigment at `p`.
    fn wet(&mut self, brush: &Brush, p: &StrokePoint) {
        let set = brush.water;
        let ground = Ground::of(brush);
        let cell = self.cell as f32;
        let (x, y, r) = (p.pos.x / cell, p.pos.y / cell, (brush.radius_at(p) / cell).max(0.5));
        let full = set.water.clamp(0.0, 1.0);
        let flow = brush.flow_at(p);
        // With little water it skips over the valleys, the more so the
        // lighter and the quicker it goes.
        let share = (full * 1.5 + 0.55 * p.pressure - 0.35 * p.speed + 0.1).clamp(0.05, 1.1);
        let (x0, x1) = ((x - r - 1.0).floor() as i32, (x + r + 1.0).ceil() as i32);
        let (y0, y1) = ((y - r - 1.0).floor() as i32, (y + r + 1.0).ceil() as i32);
        const SPAN: i32 = SIDE as i32;
        for ty in y0.div_euclid(SPAN)..=y1.div_euclid(SPAN) {
            for tx in x0.div_euclid(SPAN)..=x1.div_euclid(SPAN) {
                let i = self.tile(&ground, (tx, ty));
                let t = &mut self.tiles[i];
                for cy in y0.max(ty * SPAN)..=y1.min(ty * SPAN + SPAN - 1) {
                    for cx in x0.max(tx * SPAN)..=x1.min(tx * SPAN + SPAN - 1) {
                        let far = ((cx as f32 + 0.5 - x).powi(2) + (cy as f32 + 0.5 - y).powi(2)).sqrt();
                        let within = (r - far + 0.5).clamp(0.0, 1.0);
                        if within <= 0.0 {
                            continue;
                        }
                        let k = index((cx - tx * SPAN + 1) as usize, (cy - ty * SPAN + 1) as usize);
                        t.within[k] = t.within[k].max(within);
                        t.fresh = true;
                        if within < sill(self.cell) {
                            continue;
                        }
                        t.share[k] = t.share[k].max(share);
                        // It gives what the film there lacks.
                        let deep = (0.35 + 0.75 * full) * (0.7 + 0.3 * p.pressure);
                        let more = (deep + self.damp - t.water[k]).max(0.0) * 0.4 * flow;
                        t.water[k] += more;
                        t.swims[k] += more * set.pigment.max(0.0) / deep;
                        t.wet = true;
                    }
                }
            }
        }
    }

    /// Give every tile what its neighbours have next to it.
    fn share_edges(&mut self, all: bool) {
        // Which of their cells to which of its own.
        const LAST: usize = SIDE;
        for i in 0..self.tiles.len() {
            if !(all && self.tiles[i].fresh || self.tiles[i].wet) {
                continue;
            }
            let at = self.tiles[i].at;
            for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)] {
                let range = |d: i32| match d {
                    -1 => (0..1, LAST),
                    1 => (LAST + 1..LAST + 2, 1),
                    _ => (1..LAST + 1, 1),
                };
                let ((xs, fx), (ys, fy)) = (range(dx), range(dy));
                let other = self.of.get(&(at.0 + dx, at.1 + dy)).copied();
                for (j, y) in ys.enumerate() {
                    for (k, x) in xs.clone().enumerate() {
                        let (to, from) = (index(x, y), index(fx + k, fy + j));
                        let none = if self.moist > 0.0 { 1.0 } else { 0.0 };
                        let (w, s, l, n, h, a) = other.map_or((self.moist, 0.0, 0.0, none, none, 0.0), |o| {
                            let o = &self.tiles[o];
                            (o.water[from], o.swims[from], o.lies[from], o.within[from], o.share[from], o.airy[from])
                        });
                        let t = &mut self.tiles[i];
                        (t.water[to], t.swims[to], t.lies[to], t.within[to], t.share[to], t.airy[to]) = (w, s, l, n, h, a);
                    }
                }
            }
        }
    }

    /// One step of the water. Says whether there is still any.
    fn flow(&mut self, brush: &Brush) -> bool {
        let ground = Ground::of(brush);
        // Where it comes to the edge of a tile there has to be another.
        let mut more = Vec::new();
        for t in self.tiles.iter().filter(|t| t.wet) {
            let near = |x: usize, y: usize| {
                let k = index(x, y);
                if self.damp > 0.0 { t.swims[k] > 2e-3 } else { t.water[k] > 0.7 }
            };
            for (d, side) in [((-1, 0), 0), ((1, 0), 1), ((0, -1), 2), ((0, 1), 3)] {
                let at = (t.at.0 + d.0, t.at.1 + d.1);
                let reaches = (1..=SIDE).any(|i| match side {
                    0 => near(1, i),
                    1 => near(SIDE, i),
                    2 => near(i, 1),
                    _ => near(i, SIDE),
                });
                if reaches && !self.of.contains_key(&at) {
                    more.push(at);
                }
            }
        }
        for at in more {
            self.tile(&ground, at);
        }
        self.share_edges(false);
        let set = brush.water;
        // A tile that is dry may still be run into.
        let wet: HashMap<(i32, i32), ()> = self.tiles.iter().filter(|t| t.wet).map(|t| (t.at, ())).collect();
        let near_wet =
            |at: (i32, i32)| [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1)].iter().any(|d| wet.contains_key(&(at.0 + d.0, at.1 + d.1)));
        let work: Vec<&mut Tile> = self.tiles.iter_mut().filter(|t| near_wet(t.at)).collect();
        if work.is_empty() {
            return false;
        }
        work.into_par_iter().for_each(|t| t.step(&set));
        self.moist = (self.moist - evaporation(self.moist)).max(0.0);
        true
    }

    /// Let it flow until `time`, in seconds since the stroke began.
    fn until(&mut self, brush: &Brush, time: f32) {
        let step = brush.water.dries.clamp(0.2, 60.0) / DRYING;
        // Should the machine not keep up, it dries later.
        let mut most = 12;
        while self.now + step <= time && most > 0 {
            self.flow(brush);
            self.now += step;
            most -= 1;
        }
        self.now = self.now.max(time - step);
    }

    /// Put it into the stroke as it looks now.
    fn show(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush) {
        self.share_edges(true);
        let (ground, set, cell) = (Ground::of(brush), brush.water, self.cell);
        let light = &self.light;
        let painted: Vec<(IRect, Vec<Pf>)> = self
            .tiles
            .par_iter()
            .filter(|t| t.fresh)
            .map(|t| {
                let wide = SIDE as i32 * cell;
                let rect = IRect::new(t.at.0 * wide, t.at.1 * wide, (t.at.0 + 1) * wide, (t.at.1 + 1) * wide);
                let mut out = vec![PF_ZERO; (wide * wide) as usize];
                for (i, px) in out.iter_mut().enumerate() {
                    let (x, y) = (i as i32 % wide, i as i32 / wide);
                    *px = t.look(light, &ground, &set, cell, (x, y), (rect.x0 + x, rect.y0 + y));
                }
                (rect, out)
            })
            .collect();
        let mut there = Vec::new();
        for (t, (rect, mut new)) in self.tiles.iter_mut().filter(|t| t.fresh).zip(painted) {
            t.fresh = false;
            let before = std::mem::replace(&mut t.put, new.iter().map(|p| f_to_px(*p)).collect());
            // Another brush of a symmetry may have painted there too: then
            // the light goes through both.
            cx.buf.read_rect(rect, &mut there);
            for (i, (new, there)) in new.iter_mut().zip(&there).enumerate() {
                let mine = before.get(i).copied().unwrap_or([0; 4]);
                if f_to_px(*there) != mine {
                    let (both, mine) = (through(*there), through(px_to_f(mine)));
                    let own = through(*new);
                    *new = filter([0, 1, 2].map(|c| (both[c] / mine[c].max(1e-3) * own[c]).min(1.0)));
                }
            }
            cx.buf.write_rect(rect, &new, cx.clip);
            cx.dirty.add(rect.intersect(cx.clip));
        }
    }
}

/// How much light goes through a pixel of the stroke, of each colour.
fn through(p: Pf) -> [f32; 3] {
    [p[0], p[1], p[2]].map(|v| (v + 1.0 - p[3]).clamp(0.0, 1.0))
}

/// The pixel that lets so much light through: what it covers is as little as
/// can be, so that it does as well over nothing as it does multiplied.
fn filter(light: [f32; 3]) -> Pf {
    let least = light[0].min(light[1]).min(light[2]);
    [light[0] - least, light[1] - least, light[2] - least, 1.0 - least]
}

/// How much of a cell has to be covered for it to be wet.
fn sill(cell: i32) -> f32 {
    if cell == 1 { 0.1 } else { 0.5 }
}

/// How much dries in a step. The last of it is held by the paper.
fn evaporation(water: f32) -> f32 {
    (0.4 + 0.6 * (water * 6.0).min(1.0)) / DRYING
}

impl Tile {
    fn step(&mut self, set: &Water) {
        let (w, s, airy) = (self.water.clone(), self.swims.clone(), self.airy.clone());
        // Rough paper hinders the water, and lets it run in its valleys.
        const UNEVEN: f32 = 0.03;
        let rim = set.rim.clamp(0.0, 1.0) * 3.0 / DRYING;
        // In water that lies in the paper too pigment strays far.
        let strays = 0.012 + 0.12 * set.damp.clamp(0.0, 1.0);
        let sinks = 0.003 + 0.01 * set.grains;
        let mut any = false;
        for y in 1..=SIDE {
            for x in 1..=SIDE {
                let k = index(x, y);
                let here = w[k];
                let (mut water, mut swims, mut dry) = (here, s[k], false);
                let mut air = 0.0f32;
                for n in [k - 1, k + 1, k - WIDE, k + WIDE] {
                    let there = w[n];
                    air = air.max(airy[n]);
                    if here <= 0.0 && there <= 0.0 {
                        continue;
                    }
                    // The edge holds unless more stands there than it bears,
                    // and it bears less where the paper lies low.
                    let bears = |low: usize| 0.85 + 0.5 * self.high[low];
                    if here <= 0.0 && there < bears(k) || there <= 0.0 && here < bears(n) {
                        dry |= here > 0.0;
                        continue;
                    }
                    let falls = (there - here) + UNEVEN * (self.high[n] - self.high[k]) * there.min(here).min(1.0);
                    // The skin of the water pulls it level, also where it is thin.
                    let runs = FLOW * ((here + there) * 2.5).min(1.0) * falls;
                    water += runs;
                    // It takes along the pigment of where it comes from.
                    swims += runs * if runs > 0.0 { s[n] / there.max(0.05) } else { s[k] / here.max(0.05) };
                    // And pigment goes its own ways a little.
                    swims += strays
                        * (1.5 - self.high[k].max(self.high[n]))
                        * here.min(there).min(1.0)
                        * (s[n] / there.max(0.05) - s[k] / here.max(0.05));
                }
                if here <= 0.0 && water > 0.0 {
                    self.within[k] = 1.0;
                    self.share[k] = 1.1;
                }
                if water <= 0.0 && swims <= 0.0 {
                    continue;
                }
                // The edge stays where it is for as long as water comes to it.
                self.airy[k] = if dry { 1.0 } else { air * 0.72 };
                water = (water - evaporation(water) - rim * self.airy[k] * (water * 6.0).min(1.0)).min(DEEPEST);
                swims = swims.max(0.0);
                if water <= 0.004 {
                    self.lies[k] += swims;
                    (water, swims) = (0.0, 0.0);
                    // Damp paper that nothing came to is as if untouched.
                    if self.lies[k] < 1e-3 {
                        (self.within[k], self.share[k]) = (0.0, 0.0);
                    }
                } else {
                    let low = 1.0 - self.high[k];
                    let down = swims * sinks * (0.5 + low);
                    let up = self.lies[k] * 0.012 * water.min(1.0);
                    self.lies[k] += down - up;
                    swims += up - down;
                    any = true;
                }
                (self.water[k], self.swims[k]) = (water, swims);
            }
        }
        self.wet = any;
        self.fresh = true;
    }

    /// What a pixel looks like, at a place of the tile and of the image.
    fn look(&self, light: &[[f32; 3]], ground: &Ground<'_>, set: &Water, cell: i32, at: (i32, i32), place: (i32, i32)) -> Pf {
        // Between which four cells it is.
        let split = |v: i32| {
            let v = (v as f32 + 0.5) / cell as f32 + 0.5;
            (v as usize, v.fract())
        };
        let ((x, tx), (y, ty)) = (split(at.0), split(at.1));
        let k = index(x, y);
        let parts = [(k, (1.0 - tx) * (1.0 - ty)), (k + 1, tx * (1.0 - ty)), (k + WIDE, (1.0 - tx) * ty), (k + WIDE + 1, tx * ty)];
        let (mut within, mut whole, mut lies, mut swims, mut share) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for (k, part) in parts {
            within += self.within[k] * part;
            // What is beyond the edge has no say in how much there is.
            if self.within[k] >= sill(cell) {
                whole += part;
                lies += self.lies[k] * part;
                swims += self.swims[k] * part;
                share += self.share[k] * part;
            }
        }
        if whole <= 0.0 || lies + swims <= 1e-4 {
            return PF_ZERO;
        }
        let high = ground.high(place.0 as f32, place.1 as f32);
        let rough = ground.rough();
        // The edge follows the paper.
        let uneven = (high - 0.5) * 0.35 * rough;
        let edge = if cell == 1 { within } else { ((within - 0.5 + uneven) * cell as f32 * 1.1 + 0.5).clamp(0.0, 1.0) };
        let touched = ((share / whole - 1.0 + high.mul_add(rough, 1.0 - rough)) * 5.0 + 0.5).clamp(0.0, 1.0);
        let coarse = (1.0 + set.grains * rough * 1.3 * (0.5 - high)).max(0.1);
        let depth = (lies * coarse + swims) / whole * edge * touched * 64.0;
        let i = (depth as usize).min(THICKEST - 1);
        let t = (depth - i as f32).clamp(0.0, 1.0);
        filter([0, 1, 2].map(|c| light[i][c] + (light[i + 1][c] - light[i][c]) * t))
    }
}

impl Engine for WaterEngine {
    fn begin(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        let color = Paint::of([cx.color.r, cx.color.g, cx.color.b]);
        self.light = (0..=THICKEST).map(|i| color.thick(i as f32 / 64.0)).collect();
        self.cell = if brush.size < 12.0 { 1 } else { ((brush.size / 30.0).round() as i32).clamp(2, 4) };
        self.damp = brush.water.damp.clamp(0.0, 1.0) * 0.8;
        self.moist = self.damp;
        (self.now, self.last) = (p.time, *p);
        self.wet(brush, p);
        self.spacer = Spacer::new(brush.radius_at(p).max(1.0) * 0.25);
    }

    fn segment(&mut self, _cx: &mut PaintCtx<'_>, brush: &Brush, a: &StrokePoint, b: &StrokePoint) {
        let mut pts = std::mem::take(&mut self.pts);
        pts.clear();
        self.spacer.walk(a, b, |p| (brush.radius_at(p) * 0.2).max(0.6), &mut pts);
        for p in &pts {
            self.wet(brush, p);
            self.until(brush, p.time);
        }
        self.pts = pts;
        self.last = *b;
    }

    fn settle(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush) {
        self.show(cx, brush);
    }

    fn tick(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint, time: f32) {
        self.wet(brush, p);
        let before = self.now;
        self.until(brush, time);
        if self.now != before {
            self.show(cx, brush);
        }
    }

    fn end(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, _p: &StrokePoint) {
        // The rest of the time goes by at once.
        for _ in 0..DRYING as i32 * 2 {
            if !self.flow(brush) {
                break;
            }
        }
        for t in &mut self.tiles {
            for (lies, swims) in t.lies.iter_mut().zip(&mut t.swims) {
                *lies += std::mem::take(swims);
            }
            t.fresh = true;
        }
        self.show(cx, brush);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blend::BlendMode;
    use crate::brush::stroke::paint_path;
    use crate::brush::{EngineKind, RawSample, StrokeParams};
    use crate::color::Rgba;
    use crate::document::Document;
    use eframe::egui::vec2;

    fn brush(water: Water) -> Brush {
        Brush { engine: EngineKind::Water, size: 40.0, grain: 0.0, smoothing: 0.0, blend: BlendMode::Multiply, water, ..Brush::default() }
    }

    /// How deep the pigment lies across the middle of a line, from its edge on.
    fn across(water: Water) -> (WaterEngine, Vec<f32>) {
        let brush = brush(water);
        let mut e = WaterEngine { cell: 2, damp: water.damp * 0.8, moist: water.damp * 0.8, ..WaterEngine::default() };
        for x in 0..100 {
            e.wet(&brush, &StrokePoint { pos: vec2(x as f32 * 2.0, 64.0), pressure: 0.7, ..StrokePoint::default() });
        }
        let all = |e: &WaterEngine| {
            let inside = |v: &Vec<f32>| (1..=SIDE).flat_map(|y| (1..=SIDE).map(move |x| index(x, y))).map(|k| v[k]).sum::<f32>();
            e.tiles.iter().map(|t| inside(&t.swims) + inside(&t.lies)).sum::<f32>()
        };
        let before = all(&e);
        while e.flow(&brush) {}
        let after = all(&e);
        assert!((after - before).abs() < before * 2e-3, "pigment: {before} {after}");
        let column = |ty: i32| e.of.get(&(1, ty)).map_or(vec![0.0; SIDE], |i| (1..=SIDE).map(|y| e.tiles[*i].lies[index(16, y)]).collect());
        let depths = [column(0), column(1)].concat();
        (e, depths)
    }

    #[test]
    fn pigment_gathers_at_the_rim_and_none_is_lost() {
        let of = |rim| {
            let all: Vec<f32> = across(Water { rim, ..Water::default() }).1.into_iter().filter(|d| *d > 0.0).collect();
            (all[0].max(all[1]), all[all.len() / 2], all.len())
        };
        let (edge, middle, wide) = of(1.0);
        assert!(edge > middle * 1.6, "{edge} {middle}");
        assert!((18..=22).contains(&wide), "{wide}");
        let (flat, _, _) = of(0.0);
        assert!(flat < edge * 0.75, "{flat} {edge}");
    }

    #[test]
    fn on_damp_paper_it_runs_far_and_softly() {
        let wide = |damp| across(Water { damp, ..Water::default() }).1.iter().filter(|d| **d > 0.01).count();
        assert!(wide(1.0) > wide(0.0) + 8, "{} {}", wide(1.0), wide(0.0));
    }

    fn painted(doc: &mut Document, color: Rgba) {
        let samples: Vec<RawSample> = (0..=40).map(|i| RawSample::new(40.0 + i as f32 * 4.0, 60.0, 0.7, f64::from(i) * 0.01)).collect();
        let brush = brush(Water { pigment: 1.0, rim: 0.0, grains: 0.0, ..Water::default() });
        let params = StrokeParams { brush, color, zoom: 1.0, seed: 3, erase: false, clone_source: None, symmetry: Vec::new() };
        paint_path(doc, params, &samples);
    }

    #[test]
    fn one_layer_is_the_colour_in_hand_and_two_are_deeper() {
        let color = Rgba::rgb(0.2, 0.5, 0.8);
        let mut white = Document::new(1, "t", 240, 120, Some(Rgba::WHITE));
        painted(&mut white, color);
        let of = |doc: &Document| through(px_to_f(doc.active_layer().pixels.get(120, 60)));
        let light = of(&white);
        for (a, b) in light.iter().zip([0.2, 0.5, 0.8]) {
            assert!((a - b).abs() < 0.06, "{light:?}");
        }
        let mut twice = Document::new(1, "t", 240, 120, Some(Rgba::WHITE));
        painted(&mut twice, color);
        let once = of(&twice);
        painted(&mut twice, color);
        let two = of(&twice);
        assert!((0..3).all(|c| two[c] < once[c] && (once[c] - light[c]).abs() < 0.01), "{once:?} {two:?}");
        assert!((two[1] - once[1] * once[1]).abs() < 0.02, "{once:?} {two:?}");
    }

    #[test]
    fn where_two_brushes_of_a_mirror_meet_the_light_goes_through_both() {
        use crate::symmetry::{Symmetry, SymmetryKind};
        let color = Rgba::rgb(0.3, 0.5, 0.7);
        let at = |mirrored: bool| {
            let mut doc = Document::new(1, "t", 240, 120, Some(Rgba::WHITE));
            doc.symmetry = Symmetry { on: mirrored, kind: SymmetryKind::LeftRight, ..Symmetry::default() };
            let symmetry = if mirrored { doc.symmetry_arms() } else { Vec::new() };
            let brush = brush(Water { pigment: 1.0, rim: 0.0, grains: 0.0, ..Water::default() });
            let samples: Vec<RawSample> =
                (0..=40).map(|i| RawSample::new(110.0, 20.0 + i as f32 * 2.0, 0.7, f64::from(i) * 0.01)).collect();
            let params = StrokeParams { brush, color, zoom: 1.0, seed: 3, erase: false, clone_source: None, symmetry };
            paint_path(&mut doc, params, &samples);
            through(px_to_f(doc.active_layer().pixels.get(120, 60)))
        };
        let (one, both) = (at(false), at(true));
        assert!((0..3).all(|c| (both[c] - one[c] * one[c]).abs() < 0.03), "{one:?} {both:?}");
    }
}
