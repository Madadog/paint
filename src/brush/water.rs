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
use crate::color::{PX_ZERO, Pf, Px, f_to_px, px_to_f};
use crate::pigment::Paint;
use crate::tiles::{IRect, TileLayer, tile_index};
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
        let rect_of = |t: &Tile| {
            let wide = SIDE as i32 * cell;
            IRect::new(t.at.0 * wide, t.at.1 * wide, (t.at.0 + 1) * wide, (t.at.1 + 1) * wide)
        };
        let painted: Vec<(usize, Vec<Px>)> =
            self.tiles.par_iter().enumerate().filter(now).map(|(i, t)| (i, t.look(pigments, &ground, &set, cell, rect_of(t)))).collect();
        // Another brush of a symmetry may have painted there too: then the
        // light goes through both.
        let with_others = |buf: &TileLayer, t: &Tile, new: &[Px]| {
            let (rect, mut out) = (rect_of(t), new.to_vec());
            let wide = rect.width() as usize;
            buf.for_each_tile(rect, |tile, r| {
                for y in r.y0..r.y1 {
                    let row = (y - rect.y0) as usize * wide + (r.x0 - rect.x0) as usize;
                    let there = &tile[tile_index(r.x0, y)..][..r.width() as usize];
                    for (i, there) in (row..).zip(there) {
                        let mine = t.put.get(i).copied().unwrap_or(PX_ZERO);
                        if *there != mine {
                            let (both, mine, own) = (through(px_to_f(*there)), through(px_to_f(mine)), through(px_to_f(new[i])));
                            out[i] = f_to_px(filter([0, 1, 2].map(|c| (both[c] / mine[c].max(1e-3) * own[c]).min(1.0))));
                        }
                    }
                }
            });
            out
        };
        // Where the image goes round, two may lie on the same pixels, and the
        // later has to see what the earlier did.
        let apart = !buf.goes_round();
        let ready: Vec<Option<Vec<Px>>> =
            painted.par_iter().map(|(i, new)| apart.then(|| with_others(buf, &self.tiles[*i], new))).collect();
        for ((i, new), ready) in painted.into_iter().zip(ready) {
            let t = &mut self.tiles[i];
            let rect = rect_of(t);
            let out = ready.unwrap_or_else(|| with_others(buf, t, &new));
            (t.fresh, t.brushed, t.put) = (false, false, Arc::new(new));
            let wide = rect.width() as usize;
            buf.for_each_tile_mut(rect.intersect(clip), |tile, r| {
                for y in r.y0..r.y1 {
                    let row = (y - rect.y0) as usize * wide + (r.x0 - rect.x0) as usize;
                    let many = r.width() as usize;
                    tile[tile_index(r.x0, y)..][..many].copy_from_slice(&out[row..row + many]);
                }
            });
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

/// The cells of a row from `at` on.
#[inline(always)]
fn row_of(all: &[f32], at: usize) -> [f32; SIDE] {
    all[at..at + SIDE].try_into().expect("as many as it asks for")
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
        // A row at a time, and in each all of its cells at once.
        type Row = [f32; SIDE];
        for y in 1..=SIDE {
            let k = index(1, y);
            let round = [k - 1, k + 1, k - WIDE, k + WIDE];
            let swam_any = there_is.iter().any(|p| some(&s[p + k..][..SIDE]));
            if !swam_any && !some(&w[k - 1..][..WIDE]) && !some(&w[k - WIDE..][..SIDE]) && !some(&w[k + WIDE..][..SIDE]) {
                continue;
            }
            let here: Row = row_of(&w, k);
            let high: Row = row_of(&self.high, k);
            let (mut water, mut dry, mut air) = (here, [false; SIDE], [0.0f32; SIDE]);
            // What runs here from each side, and how readily pigment strays.
            let (mut runs, mut stray) = ([[0.0f32; SIDE]; 4], [[0.0f32; SIDE]; 4]);
            for (i, n) in round.into_iter().enumerate() {
                let (there, high_there, airy): (Row, Row, Row) = (row_of(&w, n), row_of(&self.high, n), row_of(&airy, n));
                for x in 0..SIDE {
                    let (here, there) = (here[x], there[x]);
                    air[x] = air[x].max(airy[x]);
                    // The edge holds unless more stands there than it bears,
                    // and it bears less where the paper lies low.
                    let bears = |high: f32| 0.85 + 0.5 * high;
                    let holds = (here <= 0.0) & (there < bears(high[x])) | (there <= 0.0) & (here < bears(high_there[x]));
                    dry[x] |= holds & (here > 0.0);
                    let falls = (there - here) + UNEVEN * (high_there[x] - high[x]) * there.min(here).min(1.0);
                    // The skin of the water pulls it level, also where it is thin.
                    let run = FLOW * ((here + there) * 2.5).min(1.0) * falls;
                    let strays = strays * (1.5 - high[x].max(high_there[x])) * here.min(there).min(1.0);
                    runs[i][x] = if holds { 0.0 } else { run };
                    stray[i][x] = if holds { 0.0 } else { strays };
                    water[x] += runs[i][x];
                }
            }
            // Where there is anything to be done.
            let mut live = [false; SIDE];
            (0..SIDE).for_each(|x| live[x] = water[x] > 0.0);
            for p in &there_is {
                let s: Row = row_of(&s, p + k);
                (0..SIDE).for_each(|x| live[x] |= s[x] > 0.0);
            }
            let mut dried = [false; SIDE];
            for x in 0..SIDE {
                if here[x] <= 0.0 && water[x] > 0.0 {
                    self.within[k + x] = 1.0;
                    self.share[k + x] = ALL;
                }
                // The edge stays where it is for as long as water comes to it.
                let airy = if dry[x] { 1.0 } else { air[x] * 0.72 };
                let left = (water[x] - evaporation(water[x]) - rim * airy * (water[x] * 6.0).min(1.0)).min(DEEPEST);
                dried[x] = left <= 0.004;
                water[x] = if live[x] { left } else { self.water[k + x] };
                self.water[k + x] = if live[x] & dried[x] { 0.0 } else { water[x] };
                self.airy[k + x] = if live[x] { airy } else { self.airy[k + x] };
                any |= live[x] & !dried[x];
            }
            for p in &there_is {
                let was: Row = row_of(&s, p + k);
                let mut own = [0.0f32; SIDE];
                (0..SIDE).for_each(|x| own[x] = was[x] / here[x].max(0.05));
                let mut swims = was;
                for (i, n) in round.into_iter().enumerate() {
                    // It is taken along from where the water comes from, and
                    // goes its own ways a little.
                    let (there, other): (Row, Row) = (row_of(&w, n), row_of(&s, p + n));
                    for x in 0..SIDE {
                        let other = other[x] / there[x].max(0.05);
                        swims[x] += runs[i][x] * if runs[i][x] > 0.0 { other } else { own[x] } + stray[i][x] * (other - own[x]);
                    }
                }
                let (to, lie) = (&mut self.swims[p + k..][..SIDE], &mut self.lies[p + k..][..SIDE]);
                for x in 0..SIDE {
                    let (swims, lies) = (swims[x].max(0.0), lie[x]);
                    let down = swims * sinks * (0.5 + (1.0 - high[x]));
                    let up = lies * 0.012 * water[x].min(1.0);
                    let (swims_on, lies_on) = if dried[x] { (0.0, lies + swims) } else { (swims + (up - down), lies + (down - up)) };
                    to[x] = if live[x] { swims_on } else { to[x] };
                    lie[x] = if live[x] { lies_on } else { lies };
                }
            }
        }
        self.wet = any;
        self.fresh = true;
    }

    /// What its part of the image looks like.
    fn look(&self, pigments: &[Pigment], ground: &Ground<'_>, set: &Water, cell: i32, rect: IRect) -> Vec<Px> {
        let wide = rect.width() as usize;
        let mut out = vec![PX_ZERO; wide * wide];
        // Those there are any of.
        let some = |v: &[f32]| v.iter().any(|v| *v > 0.0);
        let there_is = |p: &usize| some(&self.lies[p * CELLS..][..CELLS]) || some(&self.swims[p * CELLS..][..CELLS]);
        let all: Vec<usize> = (0..pigments.len()).filter(there_is).collect();
        if all.is_empty() {
            return out;
        }
        let rough = ground.rough();
        // Between which cells each pixel is, along a side.
        let split: Vec<(usize, f32)> = (0..wide).map(|v| (v as f32 + 0.5) / cell as f32 + 0.5).map(|v| (v as usize, v.fract())).collect();
        // What is beyond the edge has no say in how much there is.
        let counts: Vec<f32> = self.within.iter().map(|w| if *w >= sill(cell) { 1.0 } else { 0.0 }).collect();
        // The rows of cells above and below a pixel made one: how far within,
        // what counts of it, what was touched, and two for each pigment.
        let mut rows = vec![[0.0f32; WIDE]; 3 + 2 * all.len()];
        let one = |row: &mut [f32; WIDE], from: &[f32], y: usize, t: f32, counted: bool| {
            let (a, b) = (y * WIDE, (y + 1) * WIDE);
            let (from_a, from_b) = (&from[a..a + WIDE], &from[b..b + WIDE]);
            if !counted {
                return (0..WIDE).for_each(|x| row[x] = from_a[x] * (1.0 - t) + from_b[x] * t);
            }
            let (counts_a, counts_b) = (&counts[a..a + WIDE], &counts[b..b + WIDE]);
            (0..WIDE).for_each(|x| row[x] = from_a[x] * counts_a[x] * (1.0 - t) + from_b[x] * counts_b[x] * t);
        };
        for (down, line) in out.chunks_mut(wide).enumerate() {
            let (y, t) = split[down];
            one(&mut rows[0], &self.within, y, t, false);
            if !some(&rows[0]) {
                continue;
            }
            one(&mut rows[1], &counts, y, t, false);
            one(&mut rows[2], &self.share, y, t, true);
            for (i, p) in all.iter().enumerate() {
                one(&mut rows[3 + 2 * i], &self.lies[p * CELLS..][..CELLS], y, t, true);
                one(&mut rows[4 + 2 * i], &self.swims[p * CELLS..][..CELLS], y, t, true);
            }
            let level = (rect.y0 + down as i32) as f32;
            for (right, px) in line.iter_mut().enumerate() {
                let (x, t) = split[right];
                let at = |row: &[f32; WIDE]| row[x] * (1.0 - t) + row[x + 1] * t;
                let whole = at(&rows[1]);
                if whole <= 0.0 || rows[3..].iter().map(at).sum::<f32>() <= 1e-4 {
                    continue;
                }
                let (within, share) = (at(&rows[0]), at(&rows[2]));
                let high = ground.high((rect.x0 + right as i32) as f32, level);
                // The edge follows the paper.
                let uneven = (high - 0.5) * 0.35 * rough;
                let edge = if cell == 1 { within } else { ((within - 0.5 + uneven) * cell as f32 * 1.1 + 0.5).clamp(0.0, 1.0) };
                let touched = ((share / whole - 1.0 + high * rough + (1.0 - rough)) * 5.0 + 0.5).clamp(0.0, 1.0);
                let coarse = (1.0 + set.grains * rough * 1.3 * (0.5 - high)).max(0.1);
                let shows = edge * touched / whole;
                let depth = |i: usize| (at(&rows[3 + 2 * i]) * coarse + at(&rows[4 + 2 * i])) * shows;
                let mut there = (0..all.len()).filter(|i| depth(*i) > 1e-4);
                let (Some(i), more) = (there.next(), there.next()) else { continue };
                let light = if more.is_some() {
                    let layers = |i: usize| depth(i).min(THICKEST as f32 / 64.0);
                    Paint::together(all.iter().enumerate().map(|(i, p)| (&pigments[*p].paint, layers(i))))
                } else {
                    let (light, depth) = (&pigments[all[i]].light, depth(i) * 64.0);
                    let i = (depth as usize).min(THICKEST - 1);
                    let t = (depth - i as f32).clamp(0.0, 1.0);
                    let (a, b) = (light[i], light[i + 1]);
                    [0, 1, 2].map(|c| a[c] + (b[c] - a[c]) * t)
                };
                *px = f_to_px(filter(light));
            }
        }
        out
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
