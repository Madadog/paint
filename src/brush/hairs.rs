//! A brush of hairs with wet paint, worked out from how hairs bend and from
//! where the paint goes.
//!
//! Each tuft is a rod held in the ferrule. Pressed down it bends, and its tip
//! stays where friction holds it until the rod pulls harder than that: for a
//! rod about to buckle that is at a set share of its length, whatever it is
//! made of. So the tips trail behind the hand, and swing round when it turns.
//!
//! Paint is a layer of so many millimetres on the canvas, and so much in each
//! tuft. Where they touch they trade: the tuft fills the canvas up to the film
//! it can lay, or takes paint off what is thicker, and the two mix. What is
//! shoved aside piles up in ridges. Nothing is made or lost: what the brush
//! loses lies on the canvas. Paint hides what is below it by how thick it is.
//!
//! Colours mix as pigments do, in the bands of `pigment.rs`.

use super::engines::lock_alpha;
use super::path::Spacer;
use super::ridges::Patch;
use super::sheet::Ground;
use super::{Brush, Engine, PaintCtx, Rotation, StrokePoint};
use crate::color::Pf;
use crate::pigment::Paint;
use crate::tiles::IRect;
use eframe::egui::{Vec2, vec2};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Ferrule {
    #[default]
    Round,
    Flat,
    Filbert,
    Fan,
}

impl Ferrule {
    pub const ALL: [Ferrule; 4] = [Ferrule::Round, Ferrule::Flat, Ferrule::Filbert, Ferrule::Fan];

    pub fn name(self) -> &'static str {
        match self {
            Ferrule::Round => "Round",
            Ferrule::Flat => "Flat",
            Ferrule::Filbert => "Filbert",
            Ferrule::Fan => "Fan",
        }
    }

    /// Where a tuft sits, from two numbers from 0 to 1, in halves of the
    /// brush's width.
    fn seat(self, a: f32, b: f32) -> Vec2 {
        match self {
            Ferrule::Round => Vec2::angled(a * std::f32::consts::TAU) * b.sqrt(),
            Ferrule::Flat | Ferrule::Filbert => vec2(a * 2.0 - 1.0, (b * 2.0 - 1.0) * 0.16),
            Ferrule::Fan => vec2(a * 2.0 - 1.0, (b * 2.0 - 1.0) * 0.05),
        }
    }

    /// How much shorter the tufts are there, in lengths of the longest.
    fn cut(self, seat: Vec2) -> f32 {
        match self {
            Ferrule::Round => 0.30 * seat.length_sq(),
            Ferrule::Flat => 0.0,
            Ferrule::Filbert => 0.22 * seat.x * seat.x,
            Ferrule::Fan => 0.05 * seat.x * seat.x,
        }
    }
}

/// The settings of a brush of hairs.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hairs {
    pub shape: Ferrule,
    /// How long the hairs are, in widths of the brush.
    pub length: f32,
    /// How many tufts.
    pub count: u32,
    /// How hard the tips hold on to the canvas: the coefficient of friction.
    pub friction: f32,
    /// How much paint it takes up, from none to dripping.
    pub load: f32,
    /// From ink, over gouache, to paint straight from the tube.
    pub body: f32,
    /// How wet the paint is that is on the canvas already.
    pub wet: f32,
    /// How strongly the light shows the ridges.
    pub relief: f32,
}

impl Default for Hairs {
    fn default() -> Self {
        Self { shape: Ferrule::Flat, length: 1.3, count: 70, friction: 0.35, load: 0.5, body: 0.7, wet: 0.3, relief: 0.4 }
    }
}

impl Hairs {
    /// Whether it is what a brush has if nothing else is said.
    pub fn is_usual(&self) -> bool {
        *self == Self::default()
    }

    /// The film a full tuft lays, in mm: a hundredth for ink, a third for
    /// paint from the tube.
    fn film(&self) -> f32 {
        0.01 * 33.0f32.powf(self.body.clamp(0.0, 1.0))
    }

    /// How thick paint hides all but a third of what is below it, in mm.
    fn veil(&self) -> f32 {
        0.003 * 8.0f32.powf(self.body.clamp(0.0, 1.0))
    }
}

/// How far down the hand goes at full pressure, in lengths of the hairs.
const DOWN: f32 = 0.45;
/// By what share of its length a tip can trail, for each unit of friction: a
/// rod of stiffness EI and length l buckles under π²EI/4l², and its end
/// is pushed aside with 3EI/l³ for each mm.
const TRAIL: f32 = 0.82;
/// Cells from side to side of a tile of the film.
const SIDE: i32 = 64;

/// Wet paint at a pixel.
#[derive(Clone, Copy)]
struct Cell {
    /// How thick, in mm.
    thick: f32,
    /// How thick it was before the brush came.
    before: f32,
    /// How far the ground is there below its highest, with dry paint on it.
    floor: f32,
    paint: Paint,
    touched: bool,
}

struct Tile {
    at: (i32, i32),
    cells: Vec<Cell>,
    /// How high dry paint stands there, if it does.
    ridges: Vec<f32>,
    /// What is under the wet paint, pixel by pixel.
    base: Vec<Pf>,
    /// How each cell looks: its colour by how much it hides, and that.
    looks: Vec<Pf>,
    fresh: bool,
    /// Whether one beside it has changed up to its edge.
    next: bool,
}

/// The wet paint about the stroke.
struct Film {
    tiles: Vec<Tile>,
    /// Which of them is where.
    at: HashMap<(i32, i32), usize>,
    /// The ones asked for last, as the next is mostly one of them: one each for
    /// even and uneven columns and rows, so that those round a corner all have
    /// a place.
    last: [Option<((i32, i32), usize)>; 4],
    /// How thick paint on the canvas is taken to be where it is opaque.
    lies: f32,
    /// How many pixels wide a cell is: more than one under thick tufts.
    cell: i32,
}

impl Default for Film {
    fn default() -> Self {
        Self { tiles: Vec::new(), at: HashMap::new(), last: [None; 4], lies: 0.0, cell: 1 }
    }
}

impl Film {
    fn rect(&self, at: (i32, i32)) -> IRect {
        let wide = SIDE * self.cell;
        IRect::new(at.0 * wide, at.1 * wide, (at.0 + 1) * wide, (at.1 + 1) * wide)
    }

    /// The tile of a cell, which takes what is on the canvas for paint.
    #[inline]
    fn tile(&mut self, cx: &PaintCtx<'_>, ground: &Ground<'_>, at: (i32, i32)) -> usize {
        let slot = (at.0 & 1 | (at.1 & 1) << 1) as usize;
        if let Some((_, i)) = self.last[slot].filter(|l| l.0 == at) {
            return i;
        }
        let i = self.at.get(&at).copied().unwrap_or_else(|| {
            let mut base = Vec::new();
            cx.layer.read_rect(self.rect(at), &mut base);
            let (none, lies, size) = (Paint::of([0.0; 3]), self.lies, self.cell as usize);
            let wide = SIDE as usize * size;
            let cell = |i: usize| {
                let first = i / SIDE as usize * size * wide + i % SIDE as usize * size;
                let all = (0..size * size).map(|k| base[first + k / size * wide + k % size]);
                let p = all.fold([0.0; 4], |a, b| [0, 1, 2, 3].map(|c| a[c] + b[c])).map(|v| v / (size * size) as f32);
                let paint = if p[3] > 0.0 && lies > 0.0 { Paint::of([p[0], p[1], p[2]].map(|v| v / p[3])) } else { none };
                Cell { thick: lies * p[3], before: lies * p[3], floor: 0.0, paint, touched: false }
            };
            let mut cells: Vec<Cell> = (0..(SIDE * SIDE) as usize).map(cell).collect();
            let ridges = cx.ridges.read(cx.snapshot, self.rect(at), self.cell);
            let middle = |t: i32, i: i32| ((t * SIDE + i) * self.cell) as f32 + (self.cell - 1) as f32 * 0.5;
            for (i, c) in cells.iter_mut().enumerate() {
                let high = ground.high(middle(at.0, i as i32 % SIDE), middle(at.1, i as i32 / SIDE));
                c.floor = (1.0 - high) * ground.depth - ridges.get(i).copied().unwrap_or(0.0);
            }
            self.tiles.push(Tile { at, cells, ridges, base, looks: vec![[0.0; 4]; (SIDE * SIDE) as usize], fresh: false, next: false });
            self.at.insert(at, self.tiles.len() - 1);
            self.tiles.len() - 1
        });
        self.last[slot] = Some((at, i));
        i
    }

    #[inline]
    fn cell(&mut self, cx: &PaintCtx<'_>, ground: &Ground<'_>, x: i32, y: i32) -> &mut Cell {
        let i = self.tile(cx, ground, (x.div_euclid(SIDE), y.div_euclid(SIDE)));
        let tile = &mut self.tiles[i];
        tile.fresh = true;
        let i = (y.rem_euclid(SIDE) * SIDE + x.rem_euclid(SIDE)) as usize;
        &mut tile.cells[i]
    }

    fn thick(&self, x: i32, y: i32) -> Option<f32> {
        let tile = &self.tiles[*self.at.get(&(x.div_euclid(SIDE), y.div_euclid(SIDE)))?];
        let i = (y.rem_euclid(SIDE) * SIDE + x.rem_euclid(SIDE)) as usize;
        let c = &tile.cells[i];
        Some(c.thick - c.before + tile.ridges.get(i).copied().unwrap_or(0.0))
    }

    fn looks(&self, x: i32, y: i32) -> Pf {
        let tile = self.at.get(&(x.div_euclid(SIDE), y.div_euclid(SIDE))).map(|i| &self.tiles[*i]);
        tile.map_or([0.0; 4], |t| t.looks[(y.rem_euclid(SIDE) * SIDE + x.rem_euclid(SIDE)) as usize])
    }

    /// How high the paint stands now wherever it has been.
    fn heights(&self) -> Vec<Patch> {
        let of = |t: &Tile| {
            let dry = |i: usize| t.ridges.get(i).copied().unwrap_or(0.0);
            let all: Vec<f32> = t.cells.iter().enumerate().map(|(i, c)| c.thick - c.before + dry(i)).collect();
            // Paint as thin as ink stands nowhere.
            all.iter().any(|h| *h > 0.01).then(|| (self.rect(t.at), self.cell, all))
        };
        self.tiles.iter().filter_map(of).collect()
    }

    /// How the cells of a tile look in the light.
    fn light(&self, n: usize, brush: &Brush) -> Vec<Pf> {
        let hairs = &brush.hairs;
        let (veil, mm) = (hairs.veil(), Ground::of(brush).mm * self.cell as f32);
        const WIDE: usize = SIDE as usize + 2;
        let mut high = vec![0.0f32; WIDE * WIDE];
        let Tile { at, cells, looks, ridges, .. } = &self.tiles[n];
        for (i, c) in cells.iter().enumerate() {
            high[(i / SIDE as usize + 1) * WIDE + i % SIDE as usize + 1] = c.thick - c.before + ridges.get(i).copied().unwrap_or(0.0);
        }
        let rim = (0..WIDE).flat_map(|i| [i, i + WIDE * (WIDE - 1), i * WIDE, i * WIDE + WIDE - 1]);
        for i in rim {
            let h = &mut high[i];
            let (i, j) = ((i % WIDE) as i32 - 1, (i / WIDE) as i32 - 1);
            let near = |x: i32, y: i32| self.thick(at.0 * SIDE + x, at.1 * SIDE + y);
            *h = near(i, j).or_else(|| near(i.clamp(0, SIDE - 1), j.clamp(0, SIDE - 1))).unwrap_or(0.0);
        }
        let mut looks = looks.clone();
        for ((i, cell), look) in cells.iter().enumerate().zip(&mut looks).filter(|((_, c), _)| c.touched) {
            let hides = (1.0 - (-cell.thick / veil).exp()) * brush.opacity;
            let mut rgb = cell.paint.look();
            if hairs.relief > 0.0 {
                let k = (i / SIDE as usize + 1) * WIDE + i % SIDE as usize + 1;
                let across =
                    high[k + 1] - high[k - 1] + 0.5 * (high[k + 1 + WIDE] - high[k - 1 + WIDE] + high[k + 1 - WIDE] - high[k - 1 - WIDE]);
                let down = high[k + WIDE] - high[k - WIDE]
                    + 0.5 * (high[k + WIDE + 1] - high[k - WIDE + 1] + high[k + WIDE - 1] - high[k - WIDE - 1]);
                // From the upper left, as pictures are lit.
                let slope = vec2(across, down) / (4.0 * mm);
                let facing = (slope.x * 0.5 + slope.y * 0.866) / (1.0 + slope.length_sq()).sqrt();
                let lit = facing * hairs.relief;
                let shine = (lit - 0.12).max(0.0) * 0.6;
                rgb = rgb.map(|v| (v * (1.0 + lit * 0.9).max(0.3) + shine).clamp(0.0, 1.0));
            }
            *look = [rgb[0] * hides, rgb[1] * hides, rgb[2] * hides, hides];
        }
        looks
    }

    /// Put what has changed on the layer.
    fn show(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush) {
        let size = self.cell;
        if size > 1 {
            // Wide cells go over into each other, into the next tile too.
            for n in 0..self.tiles.len() {
                let tile = &self.tiles[n];
                if !tile.fresh {
                    continue;
                }
                let at = tile.at;
                let side = |i: i32, j: i32| {
                    let run = |d: i32| {
                        if d < 0 {
                            0..1
                        } else if d > 0 {
                            SIDE - 1..SIDE
                        } else {
                            0..SIDE
                        }
                    };
                    run(j).any(|y| run(i).any(|x| tile.cells[(y * SIDE + x) as usize].touched))
                };
                let next: Vec<(i32, i32)> = (0..9).map(|k| (k % 3 - 1, k / 3 - 1)).filter(|d| *d != (0, 0) && side(d.0, d.1)).collect();
                for (i, j) in next {
                    let other = self.tile(cx, &Ground::of(brush), (at.0 + i, at.1 + j));
                    self.tiles[other].next = true;
                }
            }
        }
        let fresh: Vec<usize> = (0..self.tiles.len()).filter(|n| self.tiles[*n].fresh).collect();
        let lit: Vec<_> = fresh.into_par_iter().map(|n| (n, self.light(n, brush))).collect();
        lit.into_iter().for_each(|(n, looks)| self.tiles[n].looks = looks);
        let changed: Vec<usize> = (0..self.tiles.len()).filter(|n| self.tiles[*n].fresh || self.tiles[*n].next).collect();
        let (layer, alpha_lock) = (&*cx.layer, cx.alpha_lock);
        let of_tile = |n: usize| {
            let tile = &self.tiles[n];
            let at = tile.at;
            let rect = self.rect(at);
            // The layer may hold what another brush of a symmetry painted.
            let mut out = Vec::new();
            layer.read_rect(rect, &mut out);
            let wide = SIDE * size;
            for (i, out) in out.iter_mut().enumerate() {
                let (x, y) = (i as i32 % wide, i as i32 / wide);
                let look = if size == 1 {
                    if !tile.cells[i].touched {
                        continue;
                    }
                    tile.looks[i]
                } else {
                    let [(cx, tx), (cy, ty)] = [x, y].map(|v| {
                        let v = (v as f32 + 0.5) / size as f32 - 0.5;
                        (v.floor() as i32, v - v.floor())
                    });
                    let of = |x: i32, y: i32| {
                        let here = (0..SIDE).contains(&x) && (0..SIDE).contains(&y);
                        if here { tile.looks[(y * SIDE + x) as usize] } else { self.looks(at.0 * SIDE + x, at.1 * SIDE + y) }
                    };
                    let (a, b, c, d) = (of(cx, cy), of(cx + 1, cy), of(cx, cy + 1), of(cx + 1, cy + 1));
                    [0, 1, 2, 3].map(|k| (a[k] * (1.0 - tx) + b[k] * tx) * (1.0 - ty) + (c[k] * (1.0 - tx) + d[k] * tx) * ty)
                };
                if look[3] <= 0.0 {
                    continue;
                }
                let base = tile.base[i];
                let new = [0, 1, 2, 3].map(|k| look[k] + base[k] * (1.0 - look[3]));
                *out = if alpha_lock { lock_alpha(new, base) } else { new };
            }
            (n, rect, out)
        };
        let made: Vec<_> = changed.into_par_iter().map(of_tile).collect();
        for (n, rect, out) in made {
            (self.tiles[n].fresh, self.tiles[n].next) = (false, false);
            cx.layer.write_rect(rect, &out, cx.clip);
            cx.dirty.add(rect.intersect(cx.clip));
        }
    }
}

struct Tuft {
    /// Where it sits in the ferrule.
    seat: Vec2,
    /// Where its tip is pulled to by those round it, if wet.
    with: Vec2,
    tip: Vec2,
    cut: f32,
    /// How much better than others it holds on.
    holds: f32,
    down: bool,
    /// What it has of paint, in mm over a pixel, and how much at most.
    has: f32,
    full: f32,
    paint: Paint,
}

#[derive(Default)]
pub struct HairsEngine {
    spacer: Spacer,
    pts: Vec<StrokePoint>,
    tufts: Vec<Tuft>,
    /// Half as thick as a tuft is, in pixels.
    half: f32,
    film: Film,
    /// How far wet tufts draw together.
    pull: f32,
    /// Which way it is turned.
    turn: Option<f32>,
    /// Not on the canvas yet, as it cannot be told which way it will go.
    waits: bool,
}

impl HairsEngine {
    fn step(&self) -> f32 {
        (self.half * 0.9).clamp(0.6, (self.half * 0.35).max(3.0))
    }

    fn fill(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush) {
        let hairs = &brush.hairs;
        let count = hairs.count.clamp(3, 400) as usize;
        let across = match hairs.shape {
            Ferrule::Round => (count as f32).sqrt() * 1.1,
            Ferrule::Flat | Ferrule::Filbert => count as f32 * 0.5,
            Ferrule::Fan => count as f32 * 1.9,
        };
        self.half = (brush.size / across * 0.62).max(0.7);
        self.film.cell = ((self.half / 8.0) as i32).clamp(1, 3);
        // How far it paints before it runs dry, in pixels.
        self.pull = if hairs.shape == Ferrule::Round { 0.45 } else { 0.2 };
        let load = hairs.load.clamp(0.0, 1.0);
        let far = brush.size * 60.0 * load * load;
        let share = hairs.film() * brush.size / count as f32;
        let most = share * brush.size * 5.0;
        let color = Paint::of([cx.color.r, cx.color.g, cx.color.b]);
        let turn = cx.rng.f32();
        let knots: Vec<Vec2> = (0..count.div_ceil(5)).map(|_| hairs.shape.seat(cx.rng.f32(), cx.rng.f32())).collect();
        self.tufts = (0..count)
            .map(|i| {
                // Spread evenly, and yet without order.
                let a = (i as f32 * 0.618_034 + turn).fract();
                let b = (i as f32 + cx.rng.f32()) / count as f32;
                let seat = hairs.shape.seat(a, if hairs.shape == Ferrule::Round { b } else { cx.rng.f32() });
                let near = knots.iter().copied().min_by(|p, q| (*p - seat).length_sq().total_cmp(&(*q - seat).length_sq()));
                let has = share * far * (0.45 + 1.1 * cx.rng.f32());
                Tuft {
                    seat,
                    with: near.unwrap_or(seat),
                    tip: Vec2::ZERO,
                    cut: hairs.shape.cut(seat) + 0.05 * cx.rng.f32(),
                    holds: 0.75 + 0.5 * cx.rng.f32(),
                    down: false,
                    has,
                    full: has.max(most),
                    paint: color,
                }
            })
            .collect();
        self.film.lies = hairs.wet.clamp(0.0, 1.0) * hairs.film() * 0.7;
    }

    /// The hand is at `p`, pressing so far down.
    fn go(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint, pressure: f32) {
        let hairs = &brush.hairs;
        let ground = Ground::of(brush);
        let (film, flow) = (hairs.film(), brush.flow_at(p));
        let (length, size) = (hairs.length.max(0.1) * brush.size, brush.size * (1.0 - p.less));
        // A flat brush is the same the other way round, so it turns by the
        // shorter way, and no faster than a wrist does.
        let wanted = brush.angle_at(p);
        let angle = self.turn.map_or(wanted, |turn| {
            let half = std::f32::consts::PI;
            let off = (wanted - turn + half * 0.5).rem_euclid(half) - half * 0.5;
            turn + off * (1.0 - (-self.step() / (brush.size * 0.35)).exp())
        });
        self.turn = Some(angle);
        let (sin, cos) = angle.sin_cos();
        let turned = |v: Vec2| vec2(v.x * cos - v.y * sin, v.x * sin + v.y * cos);
        let deep = DOWN * pressure;
        // The harder it is pressed the more it splays.
        let splay = if hairs.shape == Ferrule::Round { 0.35 + 0.65 * pressure } else { 0.85 + 0.15 * pressure };
        let half = self.half;
        let step = self.step();
        let trades = 1.0 - (-step / (half * 1.6)).exp();
        for i in 0..self.tufts.len() {
            let t = &mut self.tufts[i];
            let wet = (t.has / (t.full * 0.15 + 1e-9)).min(1.0);
            let seat = turned(t.seat + (t.with - t.seat) * self.pull * wet);
            let bend = deep - t.cut + seat.dot(p.tilt) * 0.12;
            let free = p.pos + seat * size * 0.5 * splay;
            if bend <= 0.0 {
                t.down = false;
                continue;
            }
            if !t.down {
                (t.down, t.tip) = (true, free);
            }
            // The rod pulls the tip along once it pulls harder than it is held.
            let slack = TRAIL * hairs.friction * t.holds * length * (bend / DOWN).min(1.0).sqrt();
            let back = t.tip - free;
            if back.length() > slack {
                t.tip = free + back * (slack / back.length());
            }
            let back = t.tip - free;
            // It lies down on the canvas for some of its length.
            let lies = (bend * length * 0.5).min(back.length().max(half));
            let way = if back.length() > 1e-3 { -back.normalized() } else { Vec2::angled(p.dir) };
            let places = ((lies / (half * 1.8)).ceil() as i32).clamp(1, 4);
            let press = bend / DOWN * 0.1;
            for k in 0..places {
                let at = self.tufts[i].tip + way * (k as f32 * half * 1.8);
                self.touch(cx, i, at, way, &ground, film, press, trades * flow, hairs.body);
            }
        }
    }

    /// A tuft touches the canvas at a place, and trades paint with it.
    #[expect(clippy::too_many_arguments)]
    fn touch(
        &mut self,
        cx: &mut PaintCtx<'_>,
        i: usize,
        at: Vec2,
        way: Vec2,
        ground: &Ground<'_>,
        film: f32,
        press: f32,
        trades: f32,
        body: f32,
    ) {
        // All here is in cells. A tuft counts what it has by the pixel.
        let size = self.film.cell;
        let (half, at, pixels) = (self.half / size as f32, at / size as f32, (size * size) as f32);
        let side = vec2(-way.y, way.x);
        let c = cx.clip;
        let whole = |v: i32| (v + size - 1).div_euclid(size);
        let clip = IRect::new(c.x0.div_euclid(size), c.y0.div_euclid(size), whole(c.x1), whole(c.y1));
        let rect = IRect::around(at.x, at.y, half).intersect(clip);
        let t = &mut self.tufts[i];
        for y in rect.y0..rect.y1 {
            for x in rect.x0..rect.x1 {
                let d = vec2(x as f32 + 0.5, y as f32 + 0.5) - at;
                let far = d.length_sq();
                if far >= (half + 0.5) * (half + 0.5) {
                    continue;
                }
                let near = (half + 0.5 - far.sqrt()).min(1.0);
                let full = (t.has / t.full * 4.0).min(1.0);
                // The film its paint could make there.
                let lays = film * full.sqrt() * (1.0 - 0.35 * (far / (half * half)).min(1.0));
                let cell = self.film.cell(cx, ground, x, y);
                // It reaches down as far as it is pressed and as it is wet.
                let low = cell.floor - cell.thick;
                let reach = ((press * (0.3 + 0.7 * full) + lays - low) / (0.008 + film * 0.1)).clamp(0.0, 1.0);
                let k = trades * near * reach;
                if k <= 0.0 {
                    continue;
                }
                cell.touched = true;
                // The two go over into each other, and so much more goes to
                // where there is less.
                let take = cell.thick * k * 0.5;
                let give = (take + (lays - cell.thick) * k).clamp(0.0, t.has / pixels);
                let of_tuft = t.paint;
                let has = t.has / pixels - give;
                if has + take > 1e-9 {
                    t.paint = t.paint.with(&cell.paint, take / (has + take));
                }
                t.has = (has + take) * pixels;
                let left = cell.thick - take;
                if left + give > 1e-9 {
                    cell.paint = cell.paint.with(&of_tuft, give / (left + give));
                }
                cell.thick = left + give;
                // What is in the way is shoved aside, and piles up.
                let shoved = cell.thick * k * 0.3 * body;
                if shoved > 1e-6 {
                    let out = d.dot(side);
                    let to = at + side * (half + 0.7) * if out < 0.0 { -1.0 } else { 1.0 } + way * d.dot(way).max(0.0) + way * half * 0.3;
                    let (tx, ty) = (to.x.floor() as i32, to.y.floor() as i32);
                    if (tx, ty) != (x, y) && clip.contains(tx, ty) {
                        let paint = cell.paint;
                        cell.thick -= shoved;
                        let other = self.film.cell(cx, ground, tx, ty);
                        other.touched = true;
                        other.paint = other.paint.with(&paint, shoved / (other.thick + shoved));
                        other.thick += shoved;
                    }
                }
            }
        }
    }
}

impl Engine for HairsEngine {
    fn heights(&self) -> Vec<Patch> {
        self.film.heights()
    }

    fn begin(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        self.fill(cx, brush);
        self.waits = brush.rotation == Rotation::Direction;
        if !self.waits {
            self.go(cx, brush, p, p.pressure);
        }
        self.spacer = Spacer::new(self.step());
    }

    fn segment(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, a: &StrokePoint, b: &StrokePoint) {
        let mut pts = std::mem::take(&mut self.pts);
        pts.clear();
        let step = self.step();
        if std::mem::take(&mut self.waits) {
            pts.push(StrokePoint { dir: b.dir, ..*a });
        }
        self.spacer.walk(a, b, |_| step, &mut pts);
        for p in &pts {
            self.go(cx, brush, p, p.pressure);
        }
        self.pts = pts;
    }

    fn settle(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush) {
        self.film.show(cx, brush);
    }

    fn end(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        if std::mem::take(&mut self.waits) {
            self.go(cx, brush, p, p.pressure);
        }
        // As the hand lifts, the hairs spring back to under it.
        let trail = TRAIL * brush.hairs.friction * brush.hairs.length * brush.size;
        let steps = (trail / self.step()).ceil().clamp(1.0, 60.0) as i32;
        for i in 1..steps {
            self.go(cx, brush, p, p.pressure * (1.0 - i as f32 / steps as f32));
        }
        self.film.show(cx, brush);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush::stroke::paint_path;
    use crate::brush::{EngineKind, RawSample, StrokeParams};
    use crate::color::Rgba;
    use crate::document::Document;

    fn brush(hairs: Hairs) -> Brush {
        Brush { engine: EngineKind::Hairs, size: 24.0, grain: 0.5, smoothing: 0.0, hairs, ..Brush::default() }
    }

    fn line(doc: &mut Document, hairs: Hairs, color: Rgba, pressure: f32) {
        let samples: Vec<RawSample> =
            (0..=60).map(|i| RawSample::new(40.0 + i as f32 * 8.0, 60.0, pressure, f64::from(i) * 0.01)).collect();
        let params =
            StrokeParams { brush: brush(hairs), color, zoom: 1.0, seed: 3, erase: false, clone_source: None, symmetry: Vec::new() };
        paint_path(doc, params, &samples);
    }

    /// How much is covered between two places along the line.
    fn covered(doc: &Document, x0: i32, x1: i32) -> f32 {
        let p = &doc.active_layer().pixels;
        (x0..x1).flat_map(|x| (20..100).map(move |y| (x, y))).map(|(x, y)| p.get(x, y)[3] as f32 / 65535.0).sum::<f32>() / (x1 - x0) as f32
    }

    #[test]
    fn a_round_brush_widens_with_the_hand_and_runs_dry() {
        let of = |pressure, load| {
            let mut doc = Document::new(1, "t", 560, 120, None);
            line(&mut doc, Hairs { shape: Ferrule::Round, load, ..Hairs::default() }, Rgba::BLACK, pressure);
            (covered(&doc, 60, 140), covered(&doc, 420, 500))
        };
        let widths = [0.2, 0.5, 1.0].map(|p| of(p, 1.0).0);
        assert!(widths[0] * 1.3 < widths[1] && widths[1] * 1.2 < widths[2], "{widths:?}");
        let (start, end) = of(0.7, 1.0);
        assert!(end > start * 0.85, "{start} {end}");
        let (start, end) = of(0.7, 0.3);
        assert!(end < start * 0.6, "{start} {end}");
    }

    #[test]
    fn no_paint_is_made_or_lost() {
        let hairs = Hairs { wet: 0.0, load: 0.6, ..Hairs::default() };
        let brush = brush(hairs);
        let mut doc = Document::new(1, "t", 560, 120, None);
        let (mut engine, mut rng) = (HairsEngine::default(), crate::color::Rng::new(5));
        let (mut buf, snapshot) = (crate::tiles::TileLayer::new(560, 120), crate::tiles::TileLayer::new(560, 120));
        let (mut bent, mut outlines, space) = (Default::default(), Vec::new(), doc.state.space.clone());
        let clip = IRect::new(0, 0, 560, 120);
        let ridges = Default::default();
        let mut cx = PaintCtx {
            ridges: &ridges,
            layer: &mut doc.active_layer_mut().pixels,
            buf: &mut buf,
            snapshot: &snapshot,
            bent: &mut bent,
            outlines: &mut outlines,
            clip,
            dirty: IRect::EMPTY,
            rng: &mut rng,
            color: Rgba::BLACK,
            space: &space,
            alpha_lock: false,
            clone_offset: [0; 2],
        };
        let at = |x: f32| StrokePoint { pos: vec2(x, 60.0), pressure: 0.8, ..StrokePoint::default() };
        engine.fill(&mut cx, &brush);
        let held = |e: &HairsEngine| e.tufts.iter().map(|t| f64::from(t.has)).sum::<f64>();
        let before = held(&engine);
        for i in 0..380 {
            engine.go(&mut cx, &brush, &at(40.0 + i as f32), 0.8);
        }
        let lies: f64 = engine.film.tiles.iter().flat_map(|t| &t.cells).map(|c| f64::from(c.thick)).sum();
        let after = held(&engine);
        assert!(after < before * 0.8 && (after + lies - before).abs() < before * 1e-3, "{before} {after} {lies}");
    }

    #[test]
    fn wet_paint_is_taken_along_and_mixed() {
        let blue = Rgba::rgb(0.1, 0.35, 0.8);
        let yellow = Rgba::rgb(0.95, 0.85, 0.1);
        let of = |wet| {
            let mut doc = Document::new(1, "t", 560, 120, None);
            doc.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 200, 120), blue.to_px());
            line(&mut doc, Hairs { wet, relief: 0.0, load: 0.4, ..Hairs::default() }, yellow, 0.9);
            let p = &doc.active_layer().pixels;
            let row: Vec<[f32; 4]> = (52..68).map(|y| p.get(230, y).map(|v| v as f32 / 65535.0)).filter(|p| p[3] > 0.5).collect();
            [0, 1, 2].map(|c| row.iter().map(|p| p[c] / p[3]).sum::<f32>() / row.len() as f32)
        };
        let (dry, wet) = (of(0.0), of(1.0));
        assert!((dry[0] - 0.95).abs() < 0.03, "{dry:?}");
        // Beyond the blue it still paints greener.
        assert!(wet[0] < dry[0] - 0.1 && wet[0] - wet[1] < 0.03, "{wet:?}");
    }
}
