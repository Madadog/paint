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
//!
//! When the pen is lifted the water stays and goes on drying, and a stroke
//! that is begun before it has dried runs into it, be it of another colour:
//! see [`super::wet`].

use super::path::Spacer;
use super::sheet::Ground;
use super::{Brush, Engine, PaintCtx, StrokePoint};
use crate::color::{PF_ZERO, Pf, Px, f_to_px, px_to_f};
use crate::pigment::Paint;
use crate::tiles::{IRect, TileLayer};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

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
    /// Whether it stays wet when the pen is lifted.
    pub stays: bool,
}

impl Default for Water {
    fn default() -> Self {
        Self { water: 0.7, pigment: 0.7, damp: 0.0, rim: 0.5, grains: 0.4, dries: 10.0, stays: true }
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
/// The share of the paper that is touched where its deepest valleys are too.
const ALL: f32 = 1.1;
/// How many pigments there can be in the water.
const MOST: usize = 8;
/// How deep the film is at most, for that to hold.
const DEEPEST: f32 = 1.45;

#[derive(Clone)]
struct Tile {
    at: (i32, i32),
    /// The depth of the water, as shares of what a full brush leaves.
    water: Vec<f32>,
    /// The pigments in it, and those that lie on the paper: all cells of the
    /// first, then all of the next.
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
    /// It looks otherwise than what was last put into the stroke.
    fresh: bool,
    /// The brush was there since then.
    brushed: bool,
    /// What was last put into the stroke there.
    put: Arc<Vec<Px>>,
}

/// A colour in the water.
#[derive(Clone)]
struct Pigment {
    rgb: [f32; 3],
    paint: Paint,
    /// What is left of the light for so many 64ths of a layer of it.
    light: Vec<[f32; 3]>,
}

#[derive(Clone, Default)]
pub struct WaterEngine {
    spacer: Spacer,
    pts: Vec<StrokePoint>,
    tiles: Vec<Tile>,
    of: HashMap<(i32, i32), usize>,
    /// How many pixels a cell is from side to side.
    cell: i32,
    pigments: Vec<Pigment>,
    /// Which of them is in the brush.
    now_in: usize,
    /// The brush that came first, which says what the paper is like.
    first: Option<Box<Brush>>,
    /// How many times it has been shown.
    times: usize,
    /// The time that the water has got to, in seconds.
    pub(super) now: f32,
    damp: f32,
    /// How damp the paper has been, from 0 to 1.
    soaked: f32,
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
        let pigment = vec![0.0f32; CELLS * self.pigments.len().max(1)];
        self.tiles.push(Tile {
            at,
            water: vec![self.moist; CELLS],
            swims: pigment.clone(),
            lies: pigment,
            within: if self.moist > 0.0 { vec![1.0; CELLS] } else { none.clone() },
            share: if self.moist > 0.0 { vec![ALL; CELLS] } else { none.clone() },
            airy: none,
            high,
            wet: self.moist > 0.0,
            fresh: false,
            brushed: false,
            put: Arc::default(),
        });
        self.of.insert(at, self.tiles.len() - 1);
        self.tiles.len() - 1
    }

    /// The brush leaves water and pigment at `p`.
    fn wet(&mut self, brush: &Brush, p: &StrokePoint) {
        let set = brush.water;
        let paper = self.first.take().unwrap_or_else(|| Box::new(brush.clone()));
        let ground = Ground::of(&paper);
        let which = self.now_in * CELLS;
        let cell = self.cell as f32;
        let (x, y, r) = (p.pos.x / cell, p.pos.y / cell, (brush.radius_at(p) / cell).max(0.5));
        let full = set.water.clamp(0.0, 1.0);
        let flow = brush.flow_at(p);
        // With little water it skips over the valleys, the more so the
        // lighter and the quicker it goes.
        let share = (full * 1.5 + 0.55 * p.pressure - 0.35 * p.speed + 0.1).clamp(0.05, ALL);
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
                        (t.fresh, t.brushed) = (true, true);
                        if within < sill(self.cell) {
                            continue;
                        }
                        t.share[k] = t.share[k].max(share);
                        // It gives what the film there lacks.
                        let deep = (0.35 + 0.75 * full) * (0.7 + 0.3 * p.pressure);
                        let more = (deep + self.damp - t.water[k]).max(0.0) * 0.4 * flow;
                        t.water[k] += more;
                        // And the two trade: some of what is there goes into
                        // the brush, and as much comes out of it.
                        let trade = 0.07 * flow;
                        for s in t.swims[k..].iter_mut().step_by(CELLS) {
                            *s *= 1.0 - trade;
                        }
                        let comes = more + trade * (t.water[k] - self.damp).clamp(0.0, deep);
                        t.swims[which + k] += comes * set.pigment.max(0.0) / deep;
                        t.wet = true;
                    }
                }
            }
        }
        self.first = Some(paper);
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
                        let (w, n, h, a) = other.map_or((self.moist, none, none * ALL, 0.0), |o| {
                            let o = &self.tiles[o];
                            (o.water[from], o.within[from], o.share[from], o.airy[from])
                        });
                        for p in (0..self.pigments.len()).map(|p| p * CELLS) {
                            let (s, l) = other.map_or((0.0, 0.0), |o| (self.tiles[o].swims[p + from], self.tiles[o].lies[p + from]));
                            let t = &mut self.tiles[i];
                            (t.swims[p + to], t.lies[p + to]) = (s, l);
                        }
                        let t = &mut self.tiles[i];
                        (t.water[to], t.within[to], t.share[to], t.airy[to]) = (w, n, h, a);
                    }
                }
            }
        }
    }

    /// One step of the water. Says whether there is still any.
    fn flow(&mut self, brush: &Brush) -> bool {
        let paper = self.first.take().unwrap_or_else(|| Box::new(brush.clone()));
        let ground = Ground::of(&paper);
        // Where it comes to the edge of a tile there has to be another.
        let mut more = Vec::new();
        for t in self.tiles.iter().filter(|t| t.wet) {
            let near = |x: usize, y: usize| {
                let k = index(x, y);
                self.moist < 0.3 && t.water[k] > 0.7 || self.soaked > 0.0 && t.swims.iter().skip(k).step_by(CELLS).any(|s| *s > 2e-3)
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
        self.first = Some(paper);
        self.share_edges(false);
        let (set, soaked) = (brush.water, self.soaked);
        // A tile that is dry may still be run into.
        let wet: HashMap<(i32, i32), ()> = self.tiles.iter().filter(|t| t.wet).map(|t| (t.at, ())).collect();
        let near_wet =
            |at: (i32, i32)| [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1)].iter().any(|d| wet.contains_key(&(at.0 + d.0, at.1 + d.1)));
        let work: Vec<&mut Tile> = self.tiles.iter_mut().filter(|t| near_wet(t.at)).collect();
        if work.is_empty() {
            return false;
        }
        work.into_par_iter().for_each(|t| t.step(&set, soaked));
        self.moist = (self.moist - evaporation(self.moist)).max(0.0);
        true
    }

    /// Let it flow until `time`, in seconds since the stroke began.
    pub(super) fn until(&mut self, brush: &Brush, time: f32) {
        let step = Self::step(brush);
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
        cx.dirty.add(self.show_in(cx.buf, cx.clip, brush));
    }

    /// The same, and says where it has changed. Where the brush is not, water
    /// goes slowly: that is seen to in turns.
    pub(super) fn show_in(&mut self, buf: &mut TileLayer, clip: IRect, brush: &Brush) -> IRect {
        self.share_edges(true);
        let paper = self.first.as_deref().unwrap_or(brush);
        let (ground, set, cell) = (Ground::of(paper), brush.water, self.cell);
        let pigments = &self.pigments;
        let mut dirty = IRect::EMPTY;
        self.times += 1;
        // Those that came one after another lie side by side.
        const TURNS: usize = 3;
        let (turn, count) = (self.times % TURNS, self.tiles.len());
        let now = |(i, t): &(usize, &Tile)| t.fresh && (t.brushed || !t.wet || i * TURNS / count == turn);
        let painted: Vec<(usize, IRect, Vec<Pf>)> = self
            .tiles
            .par_iter()
            .enumerate()
            .filter(now)
            .map(|(i, t)| {
                let wide = SIDE as i32 * cell;
                let rect = IRect::new(t.at.0 * wide, t.at.1 * wide, (t.at.0 + 1) * wide, (t.at.1 + 1) * wide);
                let mut out = vec![PF_ZERO; (wide * wide) as usize];
                for (k, px) in out.iter_mut().enumerate() {
                    let (x, y) = (k as i32 % wide, k as i32 / wide);
                    *px = t.look(pigments, &ground, &set, cell, (x, y), (rect.x0 + x, rect.y0 + y));
                }
                (i, rect, out)
            })
            .collect();
        let mut there = Vec::new();
        for (i, rect, mut new) in painted {
            let t = &mut self.tiles[i];
            (t.fresh, t.brushed) = (false, false);
            let before = std::mem::replace(&mut t.put, Arc::new(new.iter().map(|p| f_to_px(*p)).collect()));
            // Another brush of a symmetry may have painted there too: then
            // the light goes through both.
            buf.read_rect(rect, &mut there);
            for (i, (new, there)) in new.iter_mut().zip(&there).enumerate() {
                let mine = before.get(i).copied().unwrap_or([0; 4]);
                if f_to_px(*there) != mine {
                    let (both, mine) = (through(*there), through(px_to_f(mine)));
                    let own = through(*new);
                    *new = filter([0, 1, 2].map(|c| (both[c] / mine[c].max(1e-3) * own[c]).min(1.0)));
                }
            }
            buf.write_rect(rect, &new, clip);
            dirty.add(rect.intersect(clip));
        }
        dirty
    }

    /// Let it dry to the end, at once.
    pub(super) fn dry(&mut self, brush: &Brush) {
        for _ in 0..DRYING as i32 * 2 {
            if !self.flow(brush) {
                break;
            }
        }
        for t in &mut self.tiles {
            for (lies, swims) in t.lies.iter_mut().zip(&mut t.swims) {
                *lies += std::mem::take(swims);
            }
            (t.fresh, t.wet) = (true, false);
        }
    }

    /// How much room it takes, in bytes, but for what copies of it share.
    pub(super) fn room(&self) -> usize {
        self.tiles.len() * CELLS * size_of::<f32>() * (5 + 2 * self.pigments.len())
    }

    pub(super) fn is_wet(&self) -> bool {
        self.tiles.iter().any(|t| t.wet)
    }

    /// How long a step takes, in seconds.
    pub(super) fn step(brush: &Brush) -> f32 {
        brush.water.dries.clamp(0.2, 60.0) / DRYING
    }

    /// Whether a brush can go on in this water: not with one much finer or
    /// wider than the cells, nor with one colour too many.
    pub(super) fn takes(&self, brush: &Brush, rgb: [f32; 3]) -> bool {
        let across = brush.size / self.cell as f32;
        (5.0..=150.0).contains(&across) && (self.pigments.len() < MOST || self.pigments.iter().any(|p| p.rgb == rgb))
    }

    /// Have a colour in the brush.
    fn load(&mut self, rgb: [f32; 3]) {
        self.now_in = self.pigments.iter().position(|p| p.rgb == rgb).unwrap_or_else(|| {
            let paint = Paint::of(rgb);
            self.pigments.push(Pigment { rgb, paint, light: (0..=THICKEST).map(|i| paint.thick(i as f32 / 64.0)).collect() });
            for t in &mut self.tiles {
                t.swims.resize(self.pigments.len() * CELLS, 0.0);
                t.lies.resize(self.pigments.len() * CELLS, 0.0);
            }
            self.pigments.len() - 1
        });
    }

    /// Wet the paper round what has been painted once more.
    fn moisten(&mut self) {
        for t in &mut self.tiles {
            for k in 0..CELLS {
                let bare = (k..t.lies.len()).step_by(CELLS).all(|k| t.lies[k] + t.swims[k] < 1e-3);
                t.water[k] = t.water[k].max(self.moist);
                if bare {
                    (t.within[k], t.share[k]) = (1.0, ALL);
                }
            }
            t.wet = true;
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
    fn step(&mut self, set: &Water, soaked: f32) {
        let (w, s, airy) = (self.water.clone(), self.swims.clone(), self.airy.clone());
        // Those there are any of.
        let some = |v: &[f32]| v.iter().any(|v| *v > 0.0);
        let there_is: Vec<usize> =
            (0..s.len() / CELLS).map(|p| p * CELLS).filter(|p| some(&s[*p..p + CELLS]) || some(&self.lies[*p..p + CELLS])).collect();
        // Rough paper hinders the water, and lets it run in its valleys.
        const UNEVEN: f32 = 0.03;
        let rim = set.rim.clamp(0.0, 1.0) * 3.0 / DRYING;
        // In water that lies in the paper too pigment strays far.
        let strays = 0.012 + 0.12 * soaked;
        let sinks = 0.003 + 0.01 * set.grains;
        let mut any = false;
        for y in 1..=SIDE {
            for x in 1..=SIDE {
                let k = index(x, y);
                let here = w[k];
                let (mut water, mut dry) = (here, false);
                // What runs here from each side, and how readily pigment strays.
                let mut runs = [0.0f32; 4];
                let mut stray = [0.0f32; 4];
                let mut air = 0.0f32;
                let round = [k - 1, k + 1, k - WIDE, k + WIDE];
                for (i, n) in round.into_iter().enumerate() {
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
                    runs[i] = FLOW * ((here + there) * 2.5).min(1.0) * falls;
                    stray[i] = strays * (1.5 - self.high[k].max(self.high[n])) * here.min(there).min(1.0);
                    water += runs[i];
                }
                if here <= 0.0 && water > 0.0 {
                    self.within[k] = 1.0;
                    self.share[k] = ALL;
                }
                let swam = there_is.iter().any(|p| s[p + k] > 0.0);
                if water <= 0.0 && !swam {
                    continue;
                }
                // The edge stays where it is for as long as water comes to it.
                self.airy[k] = if dry { 1.0 } else { air * 0.72 };
                water = (water - evaporation(water) - rim * self.airy[k] * (water * 6.0).min(1.0)).min(DEEPEST);
                let dried = water <= 0.004;
                let low = 1.0 - self.high[k];
                for p in &there_is {
                    let own = s[p + k] / here.max(0.05);
                    let mut swims = s[p + k];
                    for (i, n) in round.into_iter().enumerate() {
                        // It is taken along from where the water comes from,
                        // and goes its own ways a little.
                        let other = s[p + n] / w[n].max(0.05);
                        swims += runs[i] * if runs[i] > 0.0 { other } else { own } + stray[i] * (other - own);
                    }
                    let (mut swims, lies) = (swims.max(0.0), &mut self.lies[p + k]);
                    if dried {
                        *lies += std::mem::take(&mut swims);
                    } else {
                        let down = swims * sinks * (0.5 + low);
                        let up = *lies * 0.012 * water.min(1.0);
                        *lies += down - up;
                        swims += up - down;
                    }
                    self.swims[p + k] = swims;
                }
                if dried {
                    water = 0.0;
                } else {
                    any = true;
                }
                self.water[k] = water;
            }
        }
        self.wet = any;
        self.fresh = true;
    }

    /// What a pixel looks like, at a place of the tile and of the image.
    fn look(&self, pigments: &[Pigment], ground: &Ground<'_>, set: &Water, cell: i32, at: (i32, i32), place: (i32, i32)) -> Pf {
        // Between which four cells it is.
        let split = |v: i32| {
            let v = (v as f32 + 0.5) / cell as f32 + 0.5;
            (v as usize, v.fract())
        };
        let ((x, tx), (y, ty)) = (split(at.0), split(at.1));
        let k = index(x, y);
        let parts = [(k, (1.0 - tx) * (1.0 - ty)), (k + 1, tx * (1.0 - ty)), (k + WIDE, (1.0 - tx) * ty), (k + WIDE + 1, tx * ty)];
        if parts.iter().all(|(k, _)| self.within[*k] <= 0.0) {
            return PF_ZERO;
        }
        let (mut within, mut whole, mut share) = (0.0, 0.0, 0.0);
        let (mut lies, mut swims) = ([0.0f32; MOST], [0.0f32; MOST]);
        for (k, part) in parts {
            within += self.within[k] * part;
            // What is beyond the edge has no say in how much there is.
            if self.within[k] >= sill(cell) {
                whole += part;
                share += self.share[k] * part;
                for p in 0..pigments.len() {
                    lies[p] += self.lies[p * CELLS + k] * part;
                    swims[p] += self.swims[p * CELLS + k] * part;
                }
            }
        }
        if whole <= 0.0 || lies.iter().chain(&swims).sum::<f32>() <= 1e-4 {
            return PF_ZERO;
        }
        let high = ground.high(place.0 as f32, place.1 as f32);
        let rough = ground.rough();
        // The edge follows the paper.
        let uneven = (high - 0.5) * 0.35 * rough;
        let edge = if cell == 1 { within } else { ((within - 0.5 + uneven) * cell as f32 * 1.1 + 0.5).clamp(0.0, 1.0) };
        let touched = ((share / whole - 1.0 + high.mul_add(rough, 1.0 - rough)) * 5.0 + 0.5).clamp(0.0, 1.0);
        let coarse = (1.0 + set.grains * rough * 1.3 * (0.5 - high)).max(0.1);
        let shows = edge * touched / whole;
        let depth = |p: usize| (lies[p] * coarse + swims[p]) * shows;
        let mut there = (0..pigments.len()).filter(|p| depth(*p) > 1e-4);
        let (Some(p), more) = (there.next(), there.next()) else { return PF_ZERO };
        if more.is_some() {
            return filter(Paint::together(pigments.iter().enumerate().map(|(p, of)| (&of.paint, depth(p).min(THICKEST as f32 / 64.0)))));
        }
        let (light, depth) = (&pigments[p].light, depth(p) * 64.0);
        let i = (depth as usize).min(THICKEST - 1);
        let t = (depth - i as f32).clamp(0.0, 1.0);
        filter([0, 1, 2].map(|c| light[i][c] + (light[i + 1][c] - light[i][c]) * t))
    }
}

impl Engine for WaterEngine {
    fn begin(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        if self.tiles.is_empty() {
            self.cell = if brush.size < 12.0 { 1 } else { ((brush.size / 30.0).round() as i32).clamp(2, 4) };
            self.now = p.time;
        }
        self.load([cx.color.r, cx.color.g, cx.color.b]);
        let damp = brush.water.damp.clamp(0.0, 1.0);
        self.soaked = self.soaked.max(damp);
        (self.damp, self.moist) = (self.moist.max(damp * 0.8), self.moist.max(damp * 0.8));
        if damp > 0.0 {
            self.moisten();
        }
        self.last = *p;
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
        self.dry(brush);
        self.show(cx, brush);
    }

    fn water(&mut self) -> Option<WaterEngine> {
        Some(std::mem::take(self))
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
        let mut e = WaterEngine { cell: 2, damp: water.damp * 0.8, moist: water.damp * 0.8, soaked: water.damp, ..WaterEngine::default() };
        e.load([0.1, 0.3, 0.8]);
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
