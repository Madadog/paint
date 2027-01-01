//! Brushes that change what is already there: lighter, darker, more or less
//! colourful, and healed over.
//!
//! A stroke of the first kind lays down how much each place is to change,
//! like paint, and [`Tone`] does it when stroke and layer are put together:
//! so going over a place twice in one stroke changes it no more than once.
//!
//! Healing copies from elsewhere as the clone brush does. When the stroke is
//! done, [`mend`] keeps the texture of the copy and bends its colours so that
//! they meet those round the stroke.

use crate::blend::{clip_color, lum};
use crate::color::{PF_ZERO, Pf, Rng, f_to_px, px_to_f};
use crate::tiles::{IRect, TileLayer};
use serde::{Deserialize, Serialize};

/// What a retouching brush does to the picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Touch {
    #[default]
    Lighten,
    Darken,
    Enrich,
    Dull,
}

impl Touch {
    pub const ALL: [Touch; 4] = [Touch::Lighten, Touch::Darken, Touch::Enrich, Touch::Dull];

    pub fn name(self) -> &'static str {
        match self {
            Touch::Lighten => "Lighten (dodge)",
            Touch::Darken => "Darken (burn)",
            Touch::Enrich => "More colour",
            Touch::Dull => "Less colour",
        }
    }
}

/// Which tones lightening and darkening work on most.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Tones {
    Shadows,
    #[default]
    Middle,
    Lights,
}

impl Tones {
    pub const ALL: [Tones; 3] = [Tones::Shadows, Tones::Middle, Tones::Lights];

    pub fn name(self) -> &'static str {
        match self {
            Tones::Shadows => "Shadows",
            Tones::Middle => "Middle tones",
            Tones::Lights => "Lights",
        }
    }
}

/// How a stroke changes what it goes over.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Tone {
    pub touch: Touch,
    pub tones: Tones,
}

impl Tone {
    /// A premultiplied pixel changed by `by`, from 0 to 1. What is clear
    /// stays as clear as it is.
    pub fn apply(self, p: Pf, by: f32) -> Pf {
        let a = p[3];
        if a <= 0.0 || by <= 0.0 {
            return p;
        }
        let c = [p[0], p[1], p[2]].map(|v| (v / a).clamp(0.0, 1.0));
        // Reaching this far in from the end that is worked on.
        let part = by / 3.0;
        let out = match (self.touch, self.tones) {
            (Touch::Lighten, Tones::Shadows) => c.map(|v| part + v - part * v),
            (Touch::Lighten, Tones::Middle) => c.map(|v| v.powf(1.0 / (1.0 + by))),
            (Touch::Lighten, Tones::Lights) => c.map(|v| (v * (1.0 + part)).min(1.0)),
            (Touch::Darken, Tones::Shadows) => c.map(|v| ((v - part) / (1.0 - part)).max(0.0)),
            (Touch::Darken, Tones::Middle) => c.map(|v| v.powf(1.0 + by)),
            (Touch::Darken, Tones::Lights) => c.map(|v| v * (1.0 - part)),
            (Touch::Enrich, _) => away(c, 1.0 + by),
            (Touch::Dull, _) => away(c, 1.0 - by),
        };
        [out[0] * a, out[1] * a, out[2] * a, a]
    }
}

/// A colour so many times as far from the grey that is as light.
fn away(c: [f32; 3], times: f32) -> [f32; 3] {
    let l = lum(c);
    clip_color(c.map(|v| l + (v - l) * times)).map(|v| v.clamp(0.0, 1.0))
}

/// Less paint than this is the brush's edge petering out.
const LEAST: f32 = 0.02;
/// The most pixels that colours are bent at; larger places are done coarser,
/// which for something so smooth makes no difference.
const MOST: i64 = 1 << 21;
/// The side of the squares that what hangs together is found by.
const CELL: i32 = 8;

/// The colour a picture has somewhere, without how clear it is, unless there
/// is next to nothing there.
pub fn solid(of: &TileLayer, x: i32, y: i32) -> Option<Pf> {
    let p = of.get_f(x, y);
    (p[3] >= LEAST).then(|| [p[0] / p[3], p[1] / p[3], p[2] / p[3], 1.0])
}

/// Finish a healing stroke. `laid` holds what it copied, `was` the picture it
/// was copied from and goes onto. With `find`, what was copied is of no
/// account: for each place the stroke covers, a similar one is looked for.
pub fn mend(laid: &mut TileLayer, was: &TileLayer, find: bool, rng: &mut Rng) {
    if was.goes_round() {
        // Turned so that the stroke is in one piece, if it can be, it is as
        // on any other picture.
        let (w, h) = (laid.width(), laid.height());
        let [dx, dy] = [cut(laid, true), cut(laid, false)];
        let turn = |of: &TileLayer, dx: i32, dy: i32| of.remapped(w, h, |x, y| ((x + dx).rem_euclid(w), (y + dy).rem_euclid(h)));
        let mut turned = turn(laid, dx, dy);
        mend(&mut turned, &turn(was, dx, dy), find, rng);
        *laid = turn(&turned, -dx, -dy);
        return;
    }
    let area = laid.content_bounds();
    if area.is_empty() {
        return;
    }
    if find {
        for place in places(laid, area) {
            place.fill(laid, was, rng);
        }
    }
    bend(laid, was, area);
}

/// The column, or row, to cut a picture that goes round its edges open at:
/// in the middle of the widest stretch with nothing on it.
fn cut(of: &TileLayer, across: bool) -> i32 {
    let n = if across { of.width() } else { of.height() };
    let mut taken = vec![false; n as usize];
    of.for_each_tile(of.bounds(), |tile, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                taken[if across { x } else { y } as usize] |= tile[crate::tiles::tile_index(x, y)][3] != 0;
            }
        }
    });
    let (mut best, mut run) = ((0, 0), 0);
    for i in 0..2 * n {
        run = if taken[(i % n) as usize] { 0 } else { run + 1 };
        if run > best.0 {
            best = (run, i);
        }
    }
    if best.0 == 0 || best.0 >= n { 0 } else { (best.1 - best.0 / 2 + 1).rem_euclid(n) }
}

/// Change the colours laid down so that they meet those round them: by what
/// they are off by at the edge of the stroke, and inside by what lies evenly
/// between.
fn bend(laid: &mut TileLayer, was: &TileLayer, area: IRect) {
    let mut by = 1;
    while area.area() / i64::from(by * by) > MOST {
        by += 1;
    }
    let (w, h) = ((area.width() + by - 1) / by, (area.height() + by - 1) / by);
    let canvas = laid.bounds();
    let covered = |x: i32, y: i32| f32::from(laid.get(x, y)[3]) / 65535.0 >= LEAST;
    let mut field = Field::new(w as usize, h as usize);
    for cy in 0..h {
        for cx in 0..w {
            let (mut sum, mut n, mut inside) = (PF_ZERO, 0.0, false);
            for y in area.y0 + cy * by..(area.y0 + (cy + 1) * by).min(area.y1) {
                for x in area.x0 + cx * by..(area.x0 + (cx + 1) * by).min(area.x1) {
                    if !covered(x, y) {
                        continue;
                    }
                    inside = true;
                    let edge = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                        .iter()
                        .any(|&(dx, dy)| canvas.contains(x + dx, y + dy) && !covered(x + dx, y + dy));
                    if edge && let Some(d) = solid(was, x, y) {
                        let s = laid.get_f(x, y);
                        for (i, v) in sum.iter_mut().enumerate() {
                            *v += d[i] - s[i] / s[3];
                        }
                        n += 1.0;
                    }
                }
            }
            let i = (cy * w + cx) as usize;
            if n > 0.0 {
                field.at[i] = sum.map(|v| v / n);
                field.kind[i] = Kind::Edge;
            } else if inside {
                field.kind[i] = Kind::Inside;
            }
        }
    }
    field.settle();
    laid.for_each_tile_mut(area, |tile, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let px = &mut tile[crate::tiles::tile_index(x, y)];
                if px[3] == 0 {
                    continue;
                }
                let s = px_to_f(*px);
                let cover = s[3];
                let off = if by == 1 {
                    field.at[((y - area.y0) * w + x - area.x0) as usize]
                } else {
                    field.sample((x - area.x0) as f32 / by as f32, (y - area.y0) as f32 / by as f32)
                };
                *px = f_to_px(std::array::from_fn(|i| if i == 3 { cover } else { (s[i] / cover + off[i]).clamp(0.0, 1.0) * cover }));
            }
        }
    });
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Outside,
    /// Its value is given.
    Edge,
    /// Its value is to come out as the mean of those beside it.
    Inside,
}

/// Values over a rectangle, some of them given.
struct Field {
    w: usize,
    h: usize,
    at: Vec<Pf>,
    kind: Vec<Kind>,
}

impl Field {
    fn new(w: usize, h: usize) -> Field {
        Field { w, h, at: vec![PF_ZERO; w * h], kind: vec![Kind::Outside; w * h] }
    }

    /// Work out what is inside from the edges: on a coarse copy first, and
    /// then ever finer.
    fn settle(&mut self) {
        if self.w > 2 || self.h > 2 {
            let (w, h) = (self.w.div_ceil(2), self.h.div_ceil(2));
            let mut small = Field::new(w, h);
            for y in 0..h {
                for x in 0..w {
                    let (mut sum, mut n, mut inside) = (PF_ZERO, 0.0, false);
                    for j in (y * 2..y * 2 + 2).filter(|j| *j < self.h) {
                        for i in (x * 2..x * 2 + 2).filter(|i| *i < self.w) {
                            match self.kind[j * self.w + i] {
                                Kind::Outside => {}
                                Kind::Inside => inside = true,
                                Kind::Edge => {
                                    let v = self.at[j * self.w + i];
                                    sum.iter_mut().zip(v).for_each(|(s, v)| *s += v);
                                    n += 1.0;
                                }
                            }
                        }
                    }
                    let i = y * w + x;
                    if n > 0.0 {
                        (small.at[i], small.kind[i]) = (sum.map(|v| v / n), Kind::Edge);
                    } else if inside {
                        small.kind[i] = Kind::Inside;
                    }
                }
            }
            small.settle();
            for y in 0..self.h {
                for x in 0..self.w {
                    if self.kind[y * self.w + x] == Kind::Inside {
                        self.at[y * self.w + x] = small.at[y / 2 * w + x / 2];
                    }
                }
            }
        }
        let rounds = if self.w.max(self.h) <= 16 { 40 } else { 12 };
        for round in 0..rounds * 2 {
            for y in 0..self.h {
                for x in ((y + round) % 2..self.w).step_by(2) {
                    let i = y * self.w + x;
                    if self.kind[i] != Kind::Inside {
                        continue;
                    }
                    let (mut sum, mut n) = (PF_ZERO, 0.0);
                    let beside = [
                        (x > 0, i.wrapping_sub(1)),
                        (x + 1 < self.w, i + 1),
                        (y > 0, i.wrapping_sub(self.w)),
                        (y + 1 < self.h, i + self.w),
                    ];
                    for (there, j) in beside {
                        if there && self.kind[j] != Kind::Outside {
                            sum.iter_mut().zip(self.at[j]).for_each(|(s, v)| *s += v);
                            n += 1.0;
                        }
                    }
                    if n > 0.0 {
                        self.at[i] = sum.map(|v| v / n);
                    }
                }
            }
        }
    }

    /// Between the values, leaving out what is outside.
    fn sample(&self, x: f32, y: f32) -> Pf {
        let (x, y) = ((x - 0.5).max(0.0), (y - 0.5).max(0.0));
        let (fx, fy) = (x.fract(), y.fract());
        let (mut sum, mut n) = (PF_ZERO, 0.0);
        for (dx, dy, k) in [(0, 0, (1.0 - fx) * (1.0 - fy)), (1, 0, fx * (1.0 - fy)), (0, 1, (1.0 - fx) * fy), (1, 1, fx * fy)] {
            let (i, j) = ((x as usize + dx).min(self.w - 1), (y as usize + dy).min(self.h - 1));
            if self.kind[j * self.w + i] != Kind::Outside {
                let k = k + 1e-4;
                sum.iter_mut().zip(self.at[j * self.w + i]).for_each(|(s, v)| *s += v * k);
                n += k;
            }
        }
        if n > 0.0 { sum.map(|v| v / n) } else { PF_ZERO }
    }
}

/// A part of a stroke that hangs together.
struct Place {
    bounds: IRect,
    /// Its squares, by column and row.
    cells: Vec<(i32, i32)>,
}

/// Each part of a stroke that stands by itself.
fn places(laid: &TileLayer, area: IRect) -> Vec<Place> {
    let (x0, y0) = (area.x0.div_euclid(CELL), area.y0.div_euclid(CELL));
    let (w, h) = ((area.x1 - 1).div_euclid(CELL) - x0 + 1, (area.y1 - 1).div_euclid(CELL) - y0 + 1);
    let mut waiting = vec![false; (w * h) as usize];
    laid.for_each_tile(area, |tile, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                if tile[crate::tiles::tile_index(x, y)][3] != 0 {
                    waiting[((y.div_euclid(CELL) - y0) * w + x.div_euclid(CELL) - x0) as usize] = true;
                }
            }
        }
    });
    let mut out = Vec::new();
    for start in 0..waiting.len() {
        if !std::mem::take(&mut waiting[start]) {
            continue;
        }
        let mut place = Place { bounds: IRect::EMPTY, cells: Vec::new() };
        let mut next = vec![(start as i32 % w, start as i32 / w)];
        while let Some((x, y)) = next.pop() {
            let (cx, cy) = (x + x0, y + y0);
            place.cells.push((cx, cy));
            place.bounds.add(IRect::new(cx * CELL, cy * CELL, (cx + 1) * CELL, (cy + 1) * CELL));
            for (i, j) in (-1..=1).flat_map(|j| (-1..=1).map(move |i| (x + i, y + j))) {
                if (0..w).contains(&i) && (0..h).contains(&j) && std::mem::take(&mut waiting[(j * w + i) as usize]) {
                    next.push((i, j));
                }
            }
        }
        place.bounds = place.bounds.intersect(laid.bounds());
        out.push(place);
    }
    out
}

/// As many of a list as asked for, by chance.
fn some<T>(mut of: Vec<T>, n: usize, rng: &mut Rng) -> Vec<T> {
    for i in 0..n.min(of.len()) {
        let left = of.len() - i;
        let j = i + ((rng.f32() * left as f32) as usize).min(left - 1);
        of.swap(i, j);
    }
    of.truncate(n);
    of
}

fn apart(a: Pf, b: Pf) -> f32 {
    a.iter().zip(b).map(|(a, b)| (a - b) * (a - b)).sum()
}

impl Place {
    fn pixels(&self, within: IRect) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.cells.iter().flat_map(move |&(cx, cy)| {
            let r = IRect::new(cx * CELL, cy * CELL, (cx + 1) * CELL, (cy + 1) * CELL).intersect(within);
            (r.y0..r.y1).flat_map(move |y| (r.x0..r.x1).map(move |x| (x, y)))
        })
    }

    /// Cover it with what lies where its surroundings look most like its own.
    fn fill(&self, laid: &mut TileLayer, was: &TileLayer, rng: &mut Rng) {
        let canvas = laid.bounds();
        let covered = |x: i32, y: i32| laid.get(x, y)[3] != 0;
        let inside: Vec<(i32, i32)> = self.pixels(canvas).filter(|&(x, y)| covered(x, y)).collect();
        let (bw, bh) = (self.bounds.width() as f32, self.bounds.height() as f32);
        // How thick the stroke is, more or less, and how far round it to look.
        let thick = (inside.len() as f32 / bw.hypot(bh) * 1.4).max(3.0);
        let rim = ((thick * 0.25) as i32).clamp(2, 12);
        // What is just round it: from each pixel of its edge a few steps out.
        let mut ring = Vec::new();
        for &(x, y) in &inside {
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                if canvas.contains(x + dx, y + dy) && !covered(x + dx, y + dy) {
                    let far = 1 + (rng.f32() * rim as f32) as i32;
                    for far in [1, far] {
                        let at = (x + dx * far, y + dy * far);
                        if !covered(at.0, at.1)
                            && let Some(c) = solid(was, at.0, at.1)
                        {
                            ring.push((at, c));
                        }
                    }
                }
            }
        }
        let ring = some(ring, 240, rng);
        let middle = some(inside.clone(), 240, rng);
        let n = ring.len().max(1) as f32;
        let mean = ring.iter().fold(PF_ZERO, |m, (_, c)| std::array::from_fn(|i| m[i] + c[i] / n));
        let varied = ring.iter().map(|(_, c)| apart(*c, mean)).sum::<f32>() / n;
        let reach = (thick * 4.0).max(bw.max(bh) * 1.5);
        // How unlike it is there; nothing if it cannot be copied from.
        let unlike = |dx: i32, dy: i32, best: f32| -> Option<f32> {
            // Something in the middle that stands out from what is round
            // the stroke is most likely not wanted.
            let mut odd = 0.0;
            for &(x, y) in &middle {
                let c = solid(was, x + dx, y + dy).filter(|_| !covered(x + dx, y + dy))?;
                odd += (apart(c, mean) - varied * 4.0).max(0.0) / middle.len() as f32;
            }
            let (mut sum, mut met) = (0.0, 0.0);
            for &((x, y), here) in &ring {
                if let Some(c) = solid(was, x + dx, y + dy).filter(|_| !covered(x + dx, y + dy)) {
                    sum += apart(here, c);
                    met += 1.0;
                }
            }
            if met < n * 0.5 || sum / met > best {
                return None;
            }
            let far = (dx as f32).hypot(dy as f32) / reach;
            Some(sum / met + odd + 1e-5 * far)
        };
        let mut best: Option<((i32, i32), f32)> = None;
        let consider = |dx: i32, dy: i32, best: &mut Option<((i32, i32), f32)>| {
            if let Some(u) = unlike(dx, dy, best.map_or(f32::MAX, |b| b.1))
                && best.is_none_or(|b| u < b.1)
            {
                *best = Some(((dx, dy), u));
            }
        };
        let steps = ((reach / thick).log2() * 4.0).ceil().clamp(4.0, 24.0) as i32;
        for step in 0..=steps {
            let far = thick * 1.1 * (reach / thick).powf(step as f32 / steps as f32);
            for turn in 0..32 {
                let (s, c) = (((turn * 2 + step % 2) as f32) * std::f32::consts::PI / 32.0).sin_cos();
                consider((c * far).round() as i32, (s * far).round() as i32, &mut best);
            }
        }
        // Nearer and nearer to the best.
        let mut by = (thick * 0.3).ceil() as i32;
        while by >= 1 && best.is_some() {
            let Some(((x, y), _)) = best else { break };
            for (i, j) in (-1..=1).flat_map(|j| (-1..=1).map(move |i| (i * by, j * by))) {
                consider(x + i, y + j, &mut best);
            }
            if best.is_some_and(|b| b.0 == (x, y)) {
                by /= 2;
            }
        }
        for (x, y) in inside {
            let cover = f32::from(laid.get(x, y)[3]) / 65535.0;
            // With nowhere to copy from, there is at least an even colour.
            let c = best.and_then(|((dx, dy), _)| solid(was, x + dx, y + dy)).unwrap_or(mean);
            laid.put(x, y, f_to_px([c[0] * cover, c[1] * cover, c[2] * cover, cover]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush::{Brush, EngineKind, RawSample, StrokeParams, stroke::paint_path};
    use crate::color::Rgba;
    use crate::document::Document;
    use eframe::egui::vec2;

    fn params(brush: Brush) -> StrokeParams {
        StrokeParams { brush, color: Rgba::BLACK, zoom: 1.0, seed: 3, erase: false, clone_source: None, symmetry: Vec::new() }
    }

    fn line(a: [f32; 2], b: [f32; 2]) -> Vec<RawSample> {
        (0..20)
            .map(|i| {
                let t = i as f32 / 19.0;
                RawSample::new(a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, 1.0, f64::from(i) * 0.01)
            })
            .collect()
    }

    /// Stripes that get lighter to the right.
    fn ground(x: i32, y: i32) -> Rgba {
        let v = 0.3 + x as f32 / 600.0 + if (x + y).rem_euclid(8) < 4 { 0.08 } else { 0.0 };
        Rgba::rgb(v, v * 0.8, v * 0.5)
    }

    fn striped() -> Document {
        let mut doc = Document::new(1, "t", 240, 160, None);
        for y in 0..160 {
            for x in 0..240 {
                doc.active_layer_mut().pixels.put(x, y, ground(x, y).to_px());
            }
        }
        doc
    }

    #[test]
    fn tones_are_worked_on_where_they_are() {
        let grey = |v: f32| [v, v, v, 1.0];
        let changed = |touch, tones, v: f32| Tone { touch, tones }.apply(grey(v), 1.0)[0] - v;
        for (touch, way) in [(Touch::Lighten, 1.0), (Touch::Darken, -1.0)] {
            let by = |tones| [0.1, 0.5, 0.9].map(|v| changed(touch, tones, v) * way);
            let (low, mid, high) = (by(Tones::Shadows), by(Tones::Middle), by(Tones::Lights));
            assert!(low[0] > low[2] && mid[1] > mid[2] && high[1] > high[0], "{low:?} {mid:?} {high:?}");
            assert!([low, mid, high].iter().flatten().all(|v| *v >= 0.0));
        }
        // Colour comes and goes while the light stays.
        let p = [0.3, 0.15, 0.05, 0.5];
        let dull = Tone { touch: Touch::Dull, ..Default::default() }.apply(p, 1.0);
        assert!((dull[0] - dull[2]).abs() < 1e-5 && dull[3] == 0.5);
        let rich = Tone { touch: Touch::Enrich, ..Default::default() }.apply(p, 0.5);
        assert!(rich[0] > p[0] && rich[2] < p[2]);
        assert_eq!(Tone::default().apply(PF_ZERO, 1.0), PF_ZERO);
    }

    #[test]
    fn going_over_a_place_twice_darkens_it_once() {
        let brush = Brush {
            engine: EngineKind::Retouch,
            touch: Touch::Darken,
            size: 30.0,
            hardness: 1.0,
            opacity: 0.5,
            size_pressure: 0.0,
            flow_pressure: 0.0,
            ..Brush::default()
        };
        let mut doc = Document::new(1, "t", 200, 100, None);
        doc.active_layer_mut().pixels.fill(Rgba::rgb(0.5, 0.5, 0.5).to_px());
        let mut there_and_back = line([40.0, 50.0], [160.0, 50.0]);
        there_and_back.extend(line([160.0, 50.0], [40.0, 50.0]));
        paint_path(&mut doc, params(brush), &there_and_back);
        let got = doc.active_layer().pixels.get_f(100, 50)[0];
        assert!((got - 0.5f32.powf(1.5)).abs() < 0.01, "{got}");
        assert_eq!(doc.active_layer().pixels.get_f(100, 90)[3], 1.0);
    }

    fn healed(find: bool, from: Option<[f32; 2]>) {
        let mut doc = striped();
        doc.active_layer_mut().pixels.fill_rect(IRect::new(110, 70, 124, 84), Rgba::rgb(0.02, 0.3, 0.02).to_px());
        let brush =
            Brush { engine: EngineKind::Heal, find, size: 30.0, hardness: 0.8, size_pressure: 0.0, flow_pressure: 0.0, ..Brush::default() };
        let p = StrokeParams { clone_source: from.map(|[x, y]| vec2(x, y)), ..params(brush) };
        paint_path(&mut doc, p, &line([114.0, 77.0], [120.0, 77.0]));
        let (mut off, mut lights) = (0.0, 0.0);
        for (x, y) in (72..82).flat_map(|y| (112..122).map(move |x| (x, y))) {
            let (got, want) = (doc.active_layer().pixels.get_f(x, y), ground(x, y).premul(1.0));
            off += apart(got, want).sqrt() / 100.0;
            lights += (got[0] - want[0]) / 100.0;
            assert!(got[3] == 1.0);
        }
        // The stripes go on through it, and it is no lighter or darker.
        assert!(off < 0.03 && lights.abs() < 0.01, "find {find}: {off} {lights}");
    }

    #[test]
    fn blemishes_heal_by_themselves() {
        healed(true, None);
    }

    #[test]
    fn healing_from_a_lighter_place_takes_on_the_light_here() {
        // From where it is a good deal lighter, a whole number of stripes on.
        healed(false, Some([194.0, 77.0]));
    }

    #[test]
    fn healing_goes_onto_a_layer_of_its_own() {
        let mut doc = striped();
        doc.active_layer_mut().pixels.fill_rect(IRect::new(110, 70, 124, 84), Rgba::rgb(0.02, 0.3, 0.02).to_px());
        let before = doc.active_layer().pixels.clone();
        doc.add_layer();
        let brush = Brush {
            engine: EngineKind::Heal,
            from_all: true,
            size: 30.0,
            hardness: 0.9,
            size_pressure: 0.0,
            flow_pressure: 0.0,
            ..Brush::default()
        };
        paint_path(&mut doc, params(brush), &line([114.0, 77.0], [120.0, 77.0]));
        assert!(doc.state.layers[0].pixels.diff_rect(&before).is_empty());
        let got = doc.active_layer().pixels.get_f(117, 77);
        assert!(got[3] > 0.99 && got[0] > 0.4, "{got:?}");
    }

    #[test]
    fn large_strokes_bend_evenly_too() {
        // What is copied is darker by the same everywhere.
        let (w, h) = (2000, 1500);
        let mut was = TileLayer::new(w, h);
        was.fill(Rgba::rgb(0.6, 0.5, 0.4).to_px());
        let mut laid = TileLayer::new(w, h);
        laid.fill_rect(IRect::new(20, 20, w - 20, h - 20), Rgba::rgb(0.3, 0.2, 0.1).to_px());
        mend(&mut laid, &was, false, &mut Rng::new(1));
        for (x, y) in [(21, 21), (1000, 750), (1979, 300)] {
            let got = laid.get_f(x, y);
            assert!(apart(got, [0.6, 0.5, 0.4, 1.0]) < 1e-5, "{x},{y}: {got:?}");
        }
    }
}
