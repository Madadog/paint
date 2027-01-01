//! Filling a hole in a picture from what is around it.
//!
//! Every small square that reaches into the hole should look like one that
//! is somewhere in the picture. So for each the most similar is looked up,
//! the hole is painted with what those show, and both again until little
//! changes: first on a small copy of the picture, where a hole is a few
//! pixels wide and only the large forms count, then on larger and larger
//! ones. The looking up is after Barnes and others (PatchMatch), the rest
//! after Wexler and others and Newson and others, whose idea it is to
//! compare how rough places are too: what is smooth is never very unlike
//! anything, and would spread over gravel and grass.

use crate::color::f_to_px;
use crate::even;
use crate::looks::nearest;
use crate::selection::Selection;
use crate::tiles::{IRect, TILE_SHIFT, TileLayer, tile_index};
use rayon::prelude::*;

/// Squares reach this far from their middle.
const REACH: usize = 3;
const SIDE: usize = 2 * REACH + 1;
/// Fewer places to copy from than this are too few.
const FEW: usize = 40;
/// A copy of the picture so small that it has fewer is no use to begin on.
const ENOUGH: usize = 300;
/// The hole is about this deep on the smallest copy.
const DEEP: f32 = 5.0;
/// A step in tone larger than this is an edge.
const FAINT: f32 = 0.12;

/// A picture with a hole in it.
pub struct Picture {
    pub w: usize,
    pub h: usize,
    /// Red, green and blue.
    pub colours: Vec<[f32; 3]>,
    pub kinds: Vec<Kind>,
}

/// What is known of a pixel: its colour, and how rough it is round it, across
/// and down.
type Traits = [f32; 5];

/// The same picture at some size.
struct Plane {
    w: usize,
    h: usize,
    traits: Vec<Traits>,
    kinds: Vec<Kind>,
}

impl Plane {
    fn new(p: &Picture) -> Plane {
        let (w, h) = (p.w, p.h);
        let known = |i: usize| p.kinds[i] == Kind::Known;
        let light = |i: usize| p.colours[i].iter().sum::<f32>() / 3.0;
        // Steps from pixel to pixel, where both are known.
        let steps: Vec<[f32; 3]> = (0..w * h)
            .map(|i| {
                let step = |n: usize| (light(i) - light(n)).abs();
                let (right, down) = (i % w + 1 < w && known(i + 1), i + w < w * h && known(i + w));
                if known(i) && right && down { [step(i + 1), step(i + w), 1.0] } else { [0.0; 3] }
            })
            .collect();
        // Their average over a square, by sums along rows and then columns.
        let run = |of: &[[f32; 3]], n: usize, step: usize, out: &mut dyn FnMut(usize, [f32; 3])| {
            let mut sum = [0.0f32; 3];
            for k in 0..n + ROUGH {
                if k < n {
                    (0..3).for_each(|c| sum[c] += of[k * step][c]);
                }
                if k > 2 * ROUGH {
                    (0..3).for_each(|c| sum[c] -= of[(k - 2 * ROUGH - 1) * step][c]);
                }
                if k >= ROUGH {
                    out((k - ROUGH) * step, sum);
                }
            }
        };
        let mut rows = vec![[0.0; 3]; w * h];
        for y in 0..h {
            run(&steps[y * w..(y + 1) * w], w, 1, &mut |x, v| rows[y * w + x] = v);
        }
        let mut traits = vec![[0.0; 5]; w * h];
        for x in 0..w {
            run(&rows[x..], h, w, &mut |i, [across, down, n]| {
                let [r, g, b] = p.colours[x + i];
                let by = WEIGH_ROUGH / n.max(1.0);
                traits[x + i] = [r, g, b, across * by, down * by];
            });
        }
        Plane { w, h, traits, kinds: p.kinds.clone() }
    }
}

/// Roughness is taken over squares that reach this far.
const ROUGH: usize = 8;
/// How much it counts.
const WEIGH_ROUGH: f32 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Something to copy from.
    Known,
    /// To be filled.
    Hole,
    /// Neither: nothing is there, or it is not to be used.
    Void,
}

/// The traits, and how much they count.
type Px = (Traits, f32);

/// One size of the picture, with a rim of nothing round it.
struct Level {
    w: usize,
    h: usize,
    /// Colours, and how much each counts when squares are compared.
    px: Vec<Px>,
    kinds: Vec<Kind>,
    /// Where the middle of a square to copy from can be.
    usable: Vec<bool>,
    places: Vec<u32>,
    /// The middles of the squares that reach into the hole.
    targets: Vec<u32>,
    /// Which of those a place is, or none.
    index: Vec<u32>,
}

const NONE: u32 = u32::MAX;

impl Level {
    fn new(p: &Plane) -> Level {
        let (w, h) = (p.w + 2 * REACH, p.h + 2 * REACH);
        let mut kinds = vec![Kind::Void; w * h];
        let mut px = vec![([0.0; 5], 0.0); w * h];
        for y in 0..p.h {
            for x in 0..p.w {
                let (from, to) = (y * p.w + x, (y + REACH) * w + x + REACH);
                kinds[to] = p.kinds[from];
                px[to] = (p.traits[from], if p.kinds[from] == Kind::Void { 0.0 } else { 1.0 });
            }
        }
        // What is guessed counts less the deeper in the hole it is.
        let edge = nearest(w, h, |i| kinds[i] == Kind::Known);
        for i in 0..w * h {
            if kinds[i] == Kind::Hole && edge[i] != u32::MAX {
                let j = edge[i] as usize;
                let far = (((i % w).abs_diff(j % w).pow(2) + (i / w).abs_diff(j / w).pow(2)) as f32).sqrt();
                px[i].1 = 1.25f32.powf(-far).max(0.05);
            }
        }
        // How many of each kind are in the square round a place.
        let count = |is: fn(Kind) -> bool| {
            let mut along = vec![0u8; w * h];
            let mut out = vec![0u8; w * h];
            for y in 0..h {
                for x in REACH..w - REACH {
                    along[y * w + x] = (x - REACH..=x + REACH).filter(|x| is(kinds[y * w + x])).count() as u8;
                }
            }
            for y in REACH..h - REACH {
                for x in 0..w {
                    out[y * w + x] = (y - REACH..=y + REACH).map(|y| along[y * w + x]).sum();
                }
            }
            out
        };
        let usable: Vec<bool> = count(|k| k == Kind::Known).into_iter().map(|n| n as usize == SIDE * SIDE).collect();
        let places = (0..(w * h) as u32).filter(|i| usable[*i as usize]).collect();
        let holes = count(|k| k == Kind::Hole);
        let targets: Vec<u32> = (0..(w * h) as u32).filter(|i| holes[*i as usize] > 0).collect();
        let mut index = vec![NONE; w * h];
        for (k, i) in targets.iter().enumerate() {
            index[*i as usize] = k as u32;
        }
        Level { w, h, px, kinds, usable, places, targets, index }
    }

    /// How unlike two squares are, unless it is more than `least`.
    fn apart(&self, target: usize, source: usize, least: f32) -> f32 {
        let (a, b) = (target - REACH * self.w - REACH, source - REACH * self.w - REACH);
        let mut sum = 0.0;
        for row in 0..SIDE {
            let (p, q) = (&self.px[a + row * self.w..][..SIDE], &self.px[b + row * self.w..][..SIDE]);
            let mut line = 0.0;
            for (p, q) in p.iter().zip(q) {
                let d: f32 = p.0.iter().zip(&q.0).map(|(p, q)| (p - q) * (p - q)).sum();
                line += d * p.1;
            }
            sum += line;
            if sum >= least {
                return f32::INFINITY;
            }
        }
        sum
    }

    /// Look for squares more like each target than those found so far: next
    /// to where its neighbours found theirs, and here and there by chance.
    fn search(&self, found: &mut Vec<(u32, f32)>, rounds: usize, seed: u32) {
        // The picture has changed since these were measured.
        found.par_iter_mut().zip(&self.targets).for_each(|(f, t)| f.1 = self.apart(*t as usize, f.0 as usize, f32::INFINITY));
        for round in 0..rounds {
            let was = &*found;
            let now = self.targets.par_iter().enumerate().map(|(k, t)| {
                let t = *t as usize;
                let (mut best, mut least) = was[k];
                let mut offer = |place: isize| {
                    if place >= 0 && (place as usize) < self.usable.len() && self.usable[place as usize] && place as u32 != best {
                        let d = self.apart(t, place as usize, least);
                        if d < least {
                            (best, least) = (place as u32, d);
                        }
                    }
                };
                for step in [1isize, 4, 16] {
                    for by in [step, -step, step * self.w as isize, -step * self.w as isize] {
                        let n = t as isize + by;
                        if n >= 0
                            && let Some(&k) = self.index.get(n as usize).filter(|k| **k != NONE)
                        {
                            offer(was[k as usize].0 as isize - by);
                        }
                    }
                }
                let mut rng = (k as u32 ^ seed.wrapping_mul(0x9E37_79B9) ^ (round as u32) << 24).wrapping_mul(0x85EB_CA6B) | 1;
                let mut next = move |n: isize| {
                    rng ^= rng << 13;
                    rng ^= rng >> 17;
                    rng ^= rng << 5;
                    ((rng as u64 * n as u64) >> 32) as isize
                };
                let (w, h) = (self.w as isize, self.h as isize);
                let mut wide = w.max(h);
                let from = was[k].0 as isize;
                while wide >= 1 {
                    let x = from % w + next(2 * wide + 1) - wide;
                    let y = from / w + next(2 * wide + 1) - wide;
                    if x >= 0 && y >= 0 && x < w && y < h {
                        offer(y * w + x);
                    }
                    wide /= 2;
                }
                (best, least)
            });
            *found = now.collect();
        }
    }

    /// Paint the hole with what the squares found show there: a mixture, or
    /// for the last time only that of the square that fits best.
    /// Says then where each came from.
    fn paint(&mut self, found: &[(u32, f32)], last: bool) -> Vec<(usize, usize)> {
        let w = self.w;
        // By how much a square counts that is so much unlike its own.
        let weight: Vec<f32> = self
            .targets
            .par_iter()
            .map(|t| {
                let start = *t as usize - REACH * w - REACH;
                (0..SIDE).flat_map(|row| &self.px[start + row * w..][..SIDE]).map(|p| p.1).sum::<f32>().max(1e-3)
            })
            .collect();
        let holes: Vec<usize> = (0..self.px.len()).filter(|i| self.kinds[*i] == Kind::Hole).collect();
        let painted: Vec<(Traits, usize)> = holes
            .par_iter()
            .map(|&i| {
                let mut votes = [([0f32; 5], 0f32, 0f32, 0usize); SIDE * SIDE];
                let mut n = 0;
                let start = i - REACH * w - REACH;
                for row in 0..SIDE {
                    for t in start + row * w..start + row * w + SIDE {
                        let Some(&k) = self.index.get(t).filter(|k| **k != NONE) else { continue };
                        let (source, d) = found[k as usize];
                        let of = source as usize + i - t;
                        votes[n] = (self.px[of].0, d / weight[k as usize], self.px[t].1.max(0.05), of);
                        n += 1;
                    }
                }
                let votes = &mut votes[..n];
                if last {
                    return votes.iter().min_by(|a, b| a.1.total_cmp(&b.1)).map_or(([0.0; 5], i), |v| (v.0, v.3));
                }
                let (_, middling, _) = votes.select_nth_unstable_by(n * 3 / 4, |a, b| a.1.total_cmp(&b.1));
                let spread = middling.1.max(1e-6);
                let (mut sum, mut all) = ([0.0; 5], 0.0);
                for (c, d, sure, _) in votes.iter() {
                    let by = (-d / (2.0 * spread)).exp() * sure;
                    all += by;
                    (0..5).for_each(|i| sum[i] += c[i] * by);
                }
                (sum.map(|v| v / all.max(1e-9)), i)
            })
            .collect();
        for (i, (traits, _)) in holes.iter().zip(&painted) {
            self.px[*i].0 = *traits;
        }
        holes.into_iter().zip(painted).map(|(i, (_, of))| (i, of)).collect()
    }

    /// Take away the faint steps in tone between pieces from different
    /// places, and to what is round them. Steps that are not faint may well
    /// be meant.
    fn even(&mut self, came: &[(usize, usize)]) {
        if came.is_empty() {
            return;
        }
        let w = self.w;
        let mut from = vec![NONE; self.kinds.len()];
        came.iter().for_each(|(i, of)| from[*i] = *of as u32);
        let light = |i: usize, c: usize| self.px[i].0[c];
        let step = |i: usize, by: usize| -> Option<[f32; 3]> {
            let to = i + by;
            if from[i] == NONE && from[to] == NONE || self.kinds[i] == Kind::Void || self.kinds[to] == Kind::Void {
                return None;
            }
            // How it goes on where each of the two came from.
            let there = [(from[i], true), (from[to], false)].into_iter().filter(|(of, _)| *of != NONE).filter_map(|(of, first)| {
                let of = of as usize;
                let (a, b) = if first { (of, of + by) } else { (of.checked_sub(by)?, of) };
                let known = |i: usize| self.kinds.get(i) == Some(&Kind::Known);
                (known(a) && known(b)).then(|| [0, 1, 2].map(|c| light(b, c) - light(a, c)))
            });
            let (sum, n) = there.fold(([0.0; 3], 0.0), |(s, n), d: [f32; 3]| ([0, 1, 2].map(|c| s[c] + d[c]), n + 1.0));
            if n == 0.0 {
                return Some([0.0; 3]);
            }
            let off = [0, 1, 2].map(|c| sum[c] / n - (light(to, c) - light(i, c)));
            let most = off.iter().fold(0.0f32, |m, v| m.max(v.abs())) / FAINT;
            let by = (1.0 - most * most).max(0.0).powi(2);
            Some(off.map(|v| v * by))
        };
        // No more than the hole and a rim round it has to be gone through.
        let over = |of: fn(usize, usize) -> usize| {
            let all = came.iter().map(|(i, _)| of(*i, w));
            (all.clone().min().unwrap_or(0) - 1, all.max().unwrap_or(0) + 2)
        };
        let ((x0, x1), (y0, y1)) = (over(|i, w| i % w), over(|i, w| i / w));
        let (bw, bh) = (x1 - x0, y1 - y0);
        let place = |i: usize| (y0 + i / bw) * w + x0 + i % bw;
        let steps = even::Steps {
            w: bw,
            h: bh,
            free: (0..bw * bh).map(|i| self.kinds[place(i)] == Kind::Hole).collect(),
            right: (0..bw * bh).into_par_iter().map(|i| if i % bw + 1 < bw { step(place(i), 1) } else { None }).collect(),
            down: (0..bw * bh).into_par_iter().map(|i| if i + bw < bw * bh { step(place(i), w) } else { None }).collect(),
        };
        let change = even::solve(&steps);
        for (i, _) in came {
            let by = change[(i / w - y0) * bw + i % w - x0];
            (0..3).for_each(|c| self.px[*i].0[c] = (self.px[*i].0[c] + by[c]).clamp(0.0, 1.0));
        }
    }

    /// Something to begin with: from the edge inwards, ring by ring, what
    /// the square most like what is there already shows.
    fn begin(&mut self) {
        let w = self.w;
        let mut left: Vec<usize> = (0..self.px.len()).filter(|i| self.kinds[*i] == Kind::Hole).collect();
        let sure: Vec<f32> = left.iter().map(|i| std::mem::take(&mut self.px[*i].1)).collect();
        let holes = left.clone();
        // On so small a copy every place can be looked at, or near enough.
        let step = (self.places.len() / 20_000).max(1);
        while !left.is_empty() {
            let (ring, rest): (Vec<usize>, Vec<usize>) =
                left.iter().partition(|i| [*i - 1, *i + 1, *i - w, *i + w].iter().any(|n| self.px[*n].1 > 0.0));
            if ring.is_empty() {
                break;
            }
            let painted: Vec<Traits> = ring
                .par_iter()
                .map(|i| {
                    let mut best = (self.places[0], f32::INFINITY);
                    for place in self.places.iter().step_by(step) {
                        let d = self.apart(*i, *place as usize, best.1);
                        if d < best.1 {
                            best = (*place, d);
                        }
                    }
                    self.px[best.0 as usize].0
                })
                .collect();
            for (i, traits) in ring.into_iter().zip(painted) {
                self.px[i] = (traits, 0.5);
            }
            left = rest;
        }
        for (i, sure) in holes.into_iter().zip(sure) {
            self.px[i].1 = sure;
        }
    }
}

/// The picture at half the size. What is partly hole is hole.
fn halved(p: &Plane) -> Plane {
    let (w, h) = (p.w.div_ceil(2), p.h.div_ceil(2));
    let mut out = Plane { w, h, traits: vec![[0.0; 5]; w * h], kinds: vec![Kind::Void; w * h] };
    for y in 0..h {
        for x in 0..w {
            let (mut sum, mut n, mut hole, mut void) = ([0.0; 5], 0.0, false, false);
            for (x, y) in [(2 * x, 2 * y), (2 * x + 1, 2 * y), (2 * x, 2 * y + 1), (2 * x + 1, 2 * y + 1)] {
                if x >= p.w || y >= p.h {
                    continue;
                }
                match p.kinds[y * p.w + x] {
                    Kind::Known => {
                        (0..5).for_each(|i| sum[i] += p.traits[y * p.w + x][i]);
                        n += 1.0;
                    }
                    Kind::Hole => hole = true,
                    Kind::Void => void = true,
                }
            }
            let i = y * w + x;
            out.kinds[i] = if hole {
                Kind::Hole
            } else if void {
                Kind::Void
            } else {
                Kind::Known
            };
            if n > 0.0 {
                out.traits[i] = sum.map(|v| v / n);
            }
        }
    }
    out
}

/// How far from the hole may be copied from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Near {
    Close,
    #[default]
    Around,
    Anywhere,
}

impl Near {
    pub const ALL: [Near; 3] = [Near::Close, Near::Around, Near::Anywhere];

    pub fn name(self) -> &'static str {
        match self {
            Near::Close => "Close by",
            Near::Around => "Round about",
            Near::Anywhere => "The whole image",
        }
    }
}

/// What to put where `sel` is so that `from` goes on there, as paint to lay
/// over it. Nothing if there is too little to copy from, or `tell`, which is
/// told how far it has come, says to stop.
pub fn patch(from: &TileLayer, sel: &Selection, near: Near, tell: &dyn Fn(f32) -> bool) -> Option<TileLayer> {
    let canvas = from.bounds();
    let hole = sel.bounds().intersect(canvas);
    if hole.is_empty() {
        return None;
    }
    let size = hole.width().max(hole.height());
    let round = match near {
        Near::Close => size / 4 + 24,
        Near::Around => size + 64,
        Near::Anywhere => canvas.width().max(canvas.height()),
    };
    let around = IRect { x0: hole.x0 - round, y0: hole.y0 - round, x1: hole.x1 + round, y1: hole.y1 + round }.intersect(canvas);
    let (w, h) = (around.width() as usize, around.height() as usize);
    let place = |i: usize| (around.x0 + (i % w) as i32, around.y0 + (i / w) as i32);
    let (colours, kinds) = (0..w * h)
        .into_par_iter()
        .map(|i| {
            let (x, y) = place(i);
            let p = from.get_f(x, y);
            match (sel.get(x, y), p[3]) {
                (1.., _) => ([0.0; 3], Kind::Hole),
                (0, a) if a > 0.98 => ([p[0] / a, p[1] / a, p[2] / a], Kind::Known),
                _ => ([0.0; 3], Kind::Void),
            }
        })
        .unzip();
    let mut picture = Picture { w, h, colours, kinds };
    if !mend(&mut picture, tell) {
        return None;
    }
    let mut out = TileLayer::new(canvas.width(), canvas.height());
    for (i, [r, g, b]) in picture.colours.iter().enumerate().filter(|(i, _)| picture.kinds[*i] == Kind::Hole) {
        let (x, y) = place(i);
        let a = f32::from(sel.get(x, y)) / 255.0;
        out.tile_mut(x >> TILE_SHIFT, y >> TILE_SHIFT)[tile_index(x, y)] = f_to_px([r * a, g * a, b * a, a]);
    }
    Some(out)
}

/// Fill the hole. False if there is too little round it to copy from, or it
/// was told to stop.
pub fn mend(picture: &mut Picture, tell: &dyn Fn(f32) -> bool) -> bool {
    let plane = Plane::new(picture);
    let first = Level::new(&plane);
    if first.places.len() < FEW {
        return false;
    }
    if first.targets.is_empty() {
        return true;
    }
    // How deep the hole is says how small the smallest copy has to be.
    let (w, h) = (picture.w, picture.h);
    let edge = nearest(w, h, |i| picture.kinds[i] != Kind::Hole);
    let deep = (0..w * h).filter(|i| edge[*i] != u32::MAX).map(|i| {
        let j = edge[i] as usize;
        (i % w).abs_diff(j % w).pow(2) + (i / w).abs_diff(j / w).pow(2)
    });
    let mut deep = (deep.max().unwrap_or(0) as f32).sqrt();
    let mut levels = vec![first];
    let mut small = halved(&plane);
    while deep > DEEP {
        let level = Level::new(&small);
        if level.places.len() < ENOUGH {
            break;
        }
        levels.push(level);
        deep /= 2.0;
        small = halved(&small);
    }
    let mut found: Vec<(u32, f32)> = Vec::new();
    let mut before: Option<Level> = None;
    let steps = levels.len();
    for (at, mut level) in levels.into_iter().enumerate().rev() {
        let chance = |k: usize| level.places[(k as u32).wrapping_mul(0x9E37_79B9) as usize % level.places.len()];
        match &before {
            None => {
                found = (0..level.targets.len()).map(|k| (chance(k), 0.0)).collect();
                level.begin();
            }
            Some(half) => {
                // Twice as far in the same direction.
                let (w, hw) = (level.w as isize, half.w as isize);
                let r = REACH as isize;
                let of = |(k, t): (usize, &u32)| {
                    let (x, y) = (*t as isize % w - r, *t as isize / w - r);
                    let small = (y.max(0) / 2 + r) * hw + x.max(0) / 2 + r;
                    let near = half.index.get(small as usize).filter(|k| **k != NONE)?;
                    let from = found[*near as usize].0 as isize;
                    let (dx, dy) = ((from % hw - small % hw) * 2, (from / hw - small / hw) * 2);
                    let (sx, sy) = (x + r + dx, y + r + dy);
                    let place = sy * w + sx;
                    (sx >= 0 && sy >= 0 && sx < w && level.usable.get(place as usize) == Some(&true)).then_some((place as u32, k))
                };
                found = level.targets.iter().enumerate().map(|t| (of(t).map_or_else(|| chance(t.0), |f| f.0), 0.0)).collect();
                level.paint(&found, false);
            }
        }
        // Most of the work is done where it is cheap.
        let small = level.targets.len() < 30_000;
        let (turns, rounds) = match steps - 1 - at {
            0 => (12, 4),
            _ if small => (5, 3),
            _ if level.targets.len() < 300_000 => (2, 2),
            _ => (1, 1),
        };
        for turn in 0..turns {
            // Each size takes some four times as long as the one before.
            let share = |left: usize| 0.25f32.powi(left as i32);
            if !tell(share(at) * (0.25 + 0.75 * turn as f32 / turns as f32)) {
                return false;
            }
            level.search(&mut found, rounds, (at * 100 + turn) as u32);
            let last = at == 0 && turn + 1 == turns;
            let came = level.paint(&found, last);
            if last {
                level.even(&came);
            }
        }
        before = Some(level);
    }
    let Some(level) = before else { return false };
    for y in 0..h {
        for x in 0..w {
            if picture.kinds[y * w + x] == Kind::Hole {
                let [r, g, b, ..] = level.px[(y + REACH) * level.w + x + REACH].0;
                picture.colours[y * w + x] = [r, g, b];
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(w: usize, h: usize, of: impl Fn(usize, usize) -> [f32; 3], hole: impl Fn(usize, usize) -> bool) -> Picture {
        let places = || (0..h).flat_map(|y| (0..w).map(move |x| (x, y)));
        Picture {
            w,
            h,
            colours: places().map(|(x, y)| if hole(x, y) { [1.0, 0.0, 1.0] } else { of(x, y) }).collect(),
            kinds: places().map(|(x, y)| if hole(x, y) { Kind::Hole } else { Kind::Known }).collect(),
        }
    }

    /// How far off the hole is on average from what should be there.
    fn off(p: &Picture, of: impl Fn(usize, usize) -> [f32; 3]) -> f32 {
        let holes: Vec<usize> = (0..p.w * p.h).filter(|i| p.kinds[*i] == Kind::Hole).collect();
        let d = |i: &usize| (0..3).map(|c| (p.colours[*i][c] - of(i % p.w, i / p.w)[c]).abs()).sum::<f32>() / 3.0;
        holes.iter().map(d).sum::<f32>() / holes.len() as f32
    }

    #[test]
    fn what_repeats_goes_on_through_a_hole() {
        let hole = |x: usize, y: usize| x.abs_diff(80) < 20 && y.abs_diff(60) < 16;
        let grey = |v: f32| [v, v * 0.8, 0.3];
        let stripes = |x: usize, y: usize| grey(if (x + y) % 12 < 6 { 0.9 } else { 0.1 });
        let mut p = picture(160, 120, stripes, hole);
        assert!(mend(&mut p, &|_| true));
        assert!(off(&p, stripes) < 0.06, "{}", off(&p, stripes));
        // A horizon, with a slope of light above it.
        let land = |x: usize, y: usize| if y < 62 { [0.5, 0.6 + x as f32 / 800.0, 0.9] } else { [0.3, 0.5, 0.1] };
        let mut p = picture(160, 120, land, hole);
        assert!(mend(&mut p, &|_| true));
        assert!(off(&p, land) < 0.03, "{}", off(&p, land));
    }

    #[test]
    fn a_patch_keeps_to_the_selection_and_its_softness() {
        let mut from = TileLayer::new(200, 150);
        for (x, y) in (0..150).flat_map(|y| (0..200).map(move |x| (x, y))) {
            from.put(x, y, if y < 75 { [60000, 30000, 0, 65535] } else { [0, 20000, 50000, 65535] });
        }
        let round = IRect { x0: 80, y0: 50, x1: 120, y1: 100 };
        let sel = Selection::from_rect(200, 150, round);
        let out = patch(&from, &sel, Near::Close, &|_| true).expect("there is plenty round it");
        assert_eq!(out.content_bounds(), round);
        for (x, y) in [(90, 55), (100, 72), (100, 78), (110, 95)] {
            let (a, b) = (out.get(x, y), from.get(x, y));
            assert!((0..4).all(|c| a[c].abs_diff(b[c]) < 700), "{x},{y}: {a:?} {b:?}");
        }
        assert!(patch(&from, &sel, Near::Close, &|_| false).is_none(), "told to stop");
    }

    #[test]
    fn nothing_is_copied_from_what_is_not_to_be() {
        let hole = |x: usize, y: usize| x.abs_diff(40) < 9 && y.abs_diff(40) < 9;
        let mut p = picture(80, 80, |x, _| if x < 60 { [0.2; 3] } else { [1.0; 3] }, hole);
        p.kinds.iter_mut().enumerate().filter(|(i, _)| i % 80 >= 60).for_each(|(_, k)| *k = Kind::Void);
        assert!(mend(&mut p, &|_| true));
        assert!(off(&p, |_, _| [0.2; 3]) < 1e-3);
        // With next to nothing round it there is no filling it.
        let mut p = picture(40, 40, |_, _| [0.5; 3], |x, y| x > 2 && y > 2);
        assert!(!mend(&mut p, &|_| true));
    }
}
