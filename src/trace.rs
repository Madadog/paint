//! Shapes made of pixels: the outlines of what is selected, of dark lines, or
//! of areas of one colour, as few and as smooth curves as will do.
//!
//! An outline is first followed between the pixels, to a part of a pixel where
//! their colours say how far it covers them. Its corners are then looked for,
//! and what lies between two of them is fitted with cubic curves, by least
//! squares, in two wherever one will not do.

use crate::color::Rgba;
use crate::colorspace::ColorSpace;
use crate::document::{Document, Layer};
use crate::haste;
use crate::pixel;
use crate::selection::Selection;
use crate::tiles::{IRect, TileLayer, px_to_rgba8};
use crate::vector::{Affine, Kind, Node, Path, Style, Vector};
use eframe::egui::{Vec2, vec2};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// What is made shapes of.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Of {
    /// Areas of so many colours.
    Colours(u32),
    /// What is darker than so much, all in one colour.
    Dark { than: f32, colour: [f32; 4] },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Trace {
    pub of: Of,
    /// How far, from 0 to 10, an outline may leave out what is small in it.
    pub smooth: f32,
    /// From 0, where everything is round, to 1, where much is a corner.
    pub corners: f32,
    /// Areas of fewer pixels than this go to what is round them.
    pub specks: u32,
}

impl Trace {
    /// What to start with for a picture of so many pixels: the larger it is,
    /// the more there is in it that is of no account.
    pub fn for_size(w: i32, h: i32) -> Trace {
        let specks = (w as i64 * h as i64 / 80_000).clamp(8, 1000) as u32;
        Trace { specks, ..Trace::default() }
    }
}

impl Default for Trace {
    fn default() -> Self {
        Self { of: Of::Colours(8), smooth: 2.0, corners: 0.6, specks: 8 }
    }
}

/// Between how many colours there is a choice.
pub const COLOURS: std::ops::RangeInclusive<u32> = 2..=64;

// ------------------------------------------------------------- outlines

/// The lines round all places that are `inside`, closed, holes the other way
/// round. `cover` says how much of a pixel is, from 0 to 1, for those next to
/// others that are not.
fn outlines(area: IRect, inside: impl Fn(i32, i32) -> bool + Sync, cover: impl Fn(i32, i32) -> f32 + Sync) -> Vec<Vec<Vec2>> {
    let wide = area.width() as u64 + 2;
    // What crosses the line between two pixels, by the left or upper of them.
    let name = |x: i32, y: i32, down: bool| ((y - area.y0 + 1) as u64 * wide + (x - area.x0 + 1) as u64) * 2 + u64::from(down);
    let within = |x: i32, y: i32| area.contains(x, y) && inside(x, y);
    let how_much = |x: i32, y: i32| match within(x, y) {
        true => cover(x, y).clamp(0.505, 1.0),
        false if area.contains(x, y) => cover(x, y).clamp(0.0, 0.495),
        false => 0.0,
    };
    // Each goes from one such crossing to the next, with the inside on one side.
    let pieces: Vec<(u64, u64, Vec2)> = (area.y0 - 1..area.y1)
        .into_par_iter()
        .flat_map_iter(|y| {
            let mut found = Vec::new();
            let mut left = [within(area.x0 - 1, y), within(area.x0 - 1, y + 1)];
            for x in area.x0 - 1..area.x1 {
                let right = [within(x + 1, y), within(x + 1, y + 1)];
                let was = std::mem::replace(&mut left, right);
                // Clockwise from the upper left.
                let corners = [was[0], right[0], right[1], was[1]];
                if corners == [true; 4] || corners == [false; 4] {
                    continue;
                }
                let places = [(x, y), (x + 1, y), (x + 1, y + 1), (x, y + 1)];
                let sides = [name(x, y, false), name(x + 1, y, true), name(x, y + 1, false), name(x, y, true)];
                let crossed = corners[0] == corners[2] && corners[1] == corners[3];
                // Where two meet at a corner, they are one if there is enough
                // of them.
                let joined = crossed && places.iter().map(|p| how_much(p.0, p.1)).sum::<f32>() > 2.0;
                for i in 0..4 {
                    if !(corners[i] && !corners[(i + 1) % 4]) {
                        continue;
                    }
                    let mut next = (i + 1) % 4;
                    if crossed && !joined {
                        next = (i + 3) % 4;
                    } else {
                        while corners[next] || !corners[(next + 1) % 4] {
                            next = (next + 1) % 4;
                        }
                    }
                    let (a, b) = (places[i], places[(i + 1) % 4]);
                    let (va, vb) = (how_much(a.0, a.1), how_much(b.0, b.1));
                    let middle = |p: (i32, i32)| vec2(p.0 as f32 + 0.5, p.1 as f32 + 0.5);
                    let at = middle(a) + (middle(b) - middle(a)) * ((va - 0.5) / (va - vb));
                    found.push((sides[i], sides[next], at));
                }
            }
            found
        })
        .collect();
    let by_start: HashMap<u64, usize> = pieces.iter().enumerate().map(|(i, p)| (p.0, i)).collect();
    let mut used = vec![false; pieces.len()];
    let mut lines = Vec::new();
    for first in 0..pieces.len() {
        let mut line = Vec::new();
        let mut at = first;
        while !std::mem::replace(&mut used[at], true) {
            line.push(pieces[at].2);
            let Some(next) = by_start.get(&pieces[at].1) else { break };
            at = *next;
        }
        if line.len() > 2 {
            lines.push(line);
        }
    }
    lines
}

/// The area inside a closed line, less than nothing for one that runs the
/// other way.
fn area_of(line: &[Vec2]) -> f32 {
    let Some(o) = line.first() else { return 0.0 };
    let cross = |a: Vec2, b: Vec2| a.x * b.y - a.y * b.x;
    (0..line.len()).map(|i| cross(line[i] - *o, line[(i + 1) % line.len()] - *o)).sum::<f32>() * 0.5
}

// -------------------------------------------------------------- fitting

/// The curve at `t`, and how it goes on from there.
fn curve(c: &[Vec2; 4], t: f32) -> [Vec2; 3] {
    let u = 1.0 - t;
    [
        c[0] * (u * u * u) + c[1] * (3.0 * u * u * t) + c[2] * (3.0 * u * t * t) + c[3] * (t * t * t),
        ((c[1] - c[0]) * (u * u) + (c[2] - c[1]) * (2.0 * u * t) + (c[3] - c[2]) * (t * t)) * 3.0,
        ((c[2] - c[1] * 2.0 + c[0]) * u + (c[3] - c[2] * 2.0 + c[1]) * t) * 6.0,
    ]
}

/// The curve that leaves `p` and arrives in the given directions and passes
/// nearest to all of it, were each point where `t` says.
fn nearest_curve(p: &[Vec2], t: &[f32], out: Vec2, back: Vec2) -> [Vec2; 4] {
    let (a, b) = (p[0], p[p.len() - 1]);
    let (mut c, mut x) = ([[0.0f64; 2]; 2], [0.0f64; 2]);
    for (p, t) in p.iter().zip(t) {
        let u = 1.0 - t;
        let (b1, b2) = (3.0 * u * u * t, 3.0 * u * t * t);
        let (d, e) = (out * b1, back * b2);
        let left = *p - a * (u * u * u + b1) - b * (b2 + t * t * t);
        c[0][0] += d.dot(d) as f64;
        c[0][1] += d.dot(e) as f64;
        c[1][1] += e.dot(e) as f64;
        x[0] += d.dot(left) as f64;
        x[1] += e.dot(left) as f64;
    }
    let whole = c[0][0] * c[1][1] - c[0][1] * c[0][1];
    let length = (b - a).length();
    let (mut first, mut last) = (length / 3.0, length / 3.0);
    if whole.abs() > 1e-9 {
        let (f, l) = ((x[0] * c[1][1] - x[1] * c[0][1]) / whole, (c[0][0] * x[1] - c[0][1] * x[0]) / whole);
        let fair = (length as f64 * 0.01)..(length as f64 * 3.0);
        if fair.contains(&f) && fair.contains(&l) {
            (first, last) = (f as f32, l as f32);
        }
    }
    [a, a + out * first, b + back * last, b]
}

/// The one curve that goes near all of these points, leaving the first along
/// `out` and arriving at the last against `back`, or else which point is too
/// far off.
fn one_curve(p: &[Vec2], (out, back): (Vec2, Vec2), near: f32) -> Result<[Vec2; 4], usize> {
    let n = p.len();
    let (a, b) = (p[0], p[n - 1]);
    if n < 3 {
        let third = (b - a).length() / 3.0;
        return Ok([a, a + out * third, b + back * third, b]);
    }
    let mut t = vec![0.0f32; n];
    (1..n).for_each(|i| t[i] = t[i - 1] + (p[i] - p[i - 1]).length());
    let length = t[n - 1].max(1e-6);
    t.iter_mut().for_each(|t| *t /= length);
    let mut worst = (0.0, n / 2);
    for _ in 0..30 {
        let before = if worst.0 > 0.0 { worst.0 } else { f32::MAX };
        let c = nearest_curve(p, &t, out, back);
        worst = (1..n - 1).map(|i| ((curve(&c, t[i])[0] - p[i]).length(), i)).fold((0.0, n / 2), |a, b| if b.0 > a.0 { b } else { a });
        if worst.0 <= near {
            return Ok(c);
        }
        // It gets nearer each time, if slowly. Is it worth going on?
        if worst.0 > before * if worst.0 > near * 4.0 { 0.75 } else { 0.95 } {
            break;
        }
        // Where on the curve each point is nearest to.
        for (t, p) in t.iter_mut().zip(p).skip(1).take(n - 2) {
            let [at, d, dd] = curve(&c, *t);
            let (off, below) = ((at - *p).dot(d), d.dot(d) + (at - *p).dot(dd));
            if below.abs() > 1e-9 {
                *t = (*t - off / below).clamp(0.0, 1.0);
            }
        }
    }
    Err(worst.1.clamp(1, n - 2))
}

/// Fit curves to points, the first leaving along `out`, the last arriving
/// against `back`, none further than `near` from a point. `sight` is how many
/// points to either side, at least, say which way the line goes at one.
pub fn fit(p: &[Vec2], out: Vec2, back: Vec2, (near, sight): (f32, usize)) -> Vec<[Vec2; 4]> {
    let mut p = p.to_vec();
    let mut made: Vec<(std::ops::Range<usize>, [Vec2; 4])> = Vec::new();
    // What is still to be done, the next of it last.
    let mut left = vec![(0..p.len(), out, back)];
    while let Some((part, out, back)) = left.pop() {
        match one_curve(&p[part.clone()], (out, back), near) {
            Ok(c) => made.push((part, c)),
            Err(i) => {
                // In two where it is furthest off. Which way the line goes is
                // seen from as far to both sides, for a bend not to lean it
                // over, and from further along what is long.
                let reach = sight.max(part.len() / 12);
                let i = part.start + i;
                let reach = i.min(p.len() - 1 - i).min(reach);
                // And where it is: the place that is furthest off is the last that
                // all else should have to keep to.
                let (mut way, mut sums, mut all) = (Vec2::ZERO, [Vec2::ZERO; 2], [1.0f32, 0.0, 0.0]);
                for k in 1..=reach {
                    let (k2, both) = ((k * k) as f32, p[i + k] + p[i - k] - p[i] * 2.0);
                    way += (p[i + k] - p[i - k]) * k as f32;
                    sums = [sums[0] + both, sums[1] + both * k2];
                    all = [all[0] + 2.0, all[1] + 2.0 * k2, all[2] + 2.0 * k2 * k2];
                }
                let way = way.normalized();
                if reach > 2 {
                    let off = (sums[0] * all[2] - sums[1] * all[1]) / (all[0] * all[2] - all[1] * all[1]);
                    p[i] += off * (near / off.length().max(near));
                }
                let way = if way == Vec2::ZERO { (p[part.end - 1] - p[part.start]).normalized() } else { way };
                left.push((i..part.end, way, back));
                left.push((part.start..i + 1, out, -way));
            }
        }
    }
    // Where it was furthest off is not always where it is best parted: see
    // which two can be one after all, and not by using up all there is to spare.
    let mut i = 0;
    while i + 1 < made.len() {
        let (a, b) = (&made[i], &made[i + 1]);
        let part = a.0.start..b.0.end;
        let ways = ((a.1[1] - a.1[0]).normalized(), (b.1[2] - b.1[3]).normalized());
        if let Ok(c) = one_curve(&p[part.clone()], ways, near * 0.7) {
            made[i] = (part, c);
            made.remove(i + 1);
            i = i.saturating_sub(1);
        } else {
            i += 1;
        }
    }
    made.into_iter().map(|m| m.1).collect()
}

/// Whether nothing of a curve is as far as `near` from the straight line
/// between its ends.
fn is_straight(c: &[Vec2; 4], near: f32) -> bool {
    let along = (c[3] - c[0]).normalized();
    let off = |p: Vec2| ((p - c[0]).x * along.y - (p - c[0]).y * along.x).abs();
    // A curve keeps to three quarters of the way to its control points.
    off(c[1]).max(off(c[2])) * 0.75 < near
}

/// The path of closed curves one after the other. `corner` says at the start
/// of which the path has a corner.
fn path_of(curves: &[([Vec2; 4], bool)], near: f32) -> Path {
    let n = curves.len();
    // Between corners what is nearly straight is so. Elsewhere that would
    // make corners of its ends.
    let plain = |i: usize| is_straight(&curves[i].0, if curves[i].1 && curves[(i + 1) % n].1 { near } else { 0.02_f32.min(near) });
    let straight: Vec<bool> = (0..n).map(plain).collect();
    let node = |i: usize| {
        let (c, corner) = &curves[i];
        let before = &curves[(i + n - 1) % n].0;
        let (b, a) = (before[2] - before[3], c[1] - c[0]);
        let b = if straight[(i + n - 1) % n] { Vec2::ZERO } else { b };
        let a = if straight[i] { Vec2::ZERO } else { a };
        Node { at: c[0].into(), before: b.into(), after: a.into(), smooth: !corner && a != Vec2::ZERO && b != Vec2::ZERO }
    };
    Path { nodes: (0..n).map(node).collect(), closed: true }
}

/// The stretch of a closed line from one of its points to another, or all the
/// way round to itself.
fn stretch(line: &[Vec2], from: usize, to: usize) -> Vec<Vec2> {
    let n = line.len();
    let steps = (to + n - from - 1) % n + 1;
    (0..=steps).map(|i| line[(from + i) % n]).collect()
}

/// A stretch of an outline that runs straight along rows or columns of pixels.
struct Run {
    /// How far along the outline its first and last points are.
    from: f32,
    to: f32,
    way: Vec2,
    /// How long what it goes over into is, of the same kind: steps of a curve
    /// get longer little by little.
    next: f32,
    /// The outline turns back on both sides of it: it is the top, or the
    /// bottom, or either side of something.
    is_end: bool,
}

/// How far along a closed line each of its points is.
fn lengths(line: &[Vec2]) -> Vec<f32> {
    let mut gone = vec![0.0];
    line.windows(2).for_each(|w| gone.push(gone[gone.len() - 1] + (w[1] - w[0]).length()));
    gone
}

/// All of them that are longer than a few pixels.
fn runs(line: &[Vec2]) -> Vec<Run> {
    let n = line.len();
    let gone = lengths(line);
    let mut out = Vec::new();
    for across in [false, true] {
        let c = |i: usize| if across { line[i % n].x } else { line[i % n].y };
        let Some(start) = (0..n).find(|i| (c(*i) - c(i + n - 1)).abs() > 0.01) else { continue };
        // Points in a row, by the first of them and how many there are.
        let mut rows: Vec<(usize, usize)> = Vec::new();
        for i in start..start + n {
            match rows.last_mut() {
                Some((first, count)) if (c(*first) - c(i)).abs() <= 0.01 => *count += 1,
                _ => rows.push((i, 1)),
            }
        }
        let m = rows.len();
        let long = |k: usize| (line[rows[k % m].0 % n] - line[(rows[k % m].0 + rows[k % m].1 - 1) % n]).length();
        for k in (0..m).filter(|k| long(*k) > 3.0) {
            let (first, count) = rows[k];
            let last = first + count - 1;
            // Between two steps is a point halfway.
            let next = [k + 1, k + 2, k + m - 1, k + 2 * m - 2].map(long).into_iter().fold(1.0, f32::max);
            let is_end = (c(first + n - 1) > c(first)) == (c(last + 1) > c(first));
            let way = (line[last % n] - line[first % n]).normalized();
            let from = gone[first % n];
            out.push(Run { from, to: from + long(k), way, next, is_end });
        }
    }
    out
}

/// Where the curves of an outline begin and end.
struct Knot {
    at: i64,
    corner: bool,
    /// Which way the outline goes there, if that is known.
    way: Option<Vec2>,
    /// From here to the next is a straight line.
    straight: bool,
}

impl Trace {
    /// How far a curve may be from the outline it stands for, and how many
    /// points of that say which way it goes at one. Where pixels
    /// are there wholly or not at all, that is in steps, and nothing but steps
    /// would be very near to it.
    fn near(&self, line: &[Vec2]) -> (f32, usize) {
        let between = |v: f32| (v * 2.0).fract() == 0.0;
        let steps = line.iter().filter(|p| between(p.x) && between(p.y)).count() * 2 > line.len();
        let smooth = self.smooth.clamp(0.0, 10.0);
        if steps { (0.1 + smooth * 0.28, 4 + (smooth * 6.0) as usize) } else { (0.1 + smooth * 0.08, 6) }
    }

    /// An outline that was followed along pixels, as a path.
    fn path(&self, line: &[Vec2]) -> Path {
        let (off, sight) = self.near(line);
        let runs = runs(line);
        // Points as far apart as half a pixel, or nearly so.
        let n = line.len();
        let whole: f32 = (0..n).map(|i| (line[(i + 1) % n] - line[i]).length()).sum();
        let count = ((whole * 2.0) as usize).max(8);
        let step = whole / count as f32;
        let mut even = Vec::with_capacity(count);
        let (mut i, mut gone) = (0, 0.0);
        for k in 0..count {
            let want = k as f32 * step;
            loop {
                let (a, b) = (line[i % n], line[(i + 1) % n]);
                let long = (b - a).length();
                if want <= gone + long || i + 1 >= n {
                    even.push(a + (b - a) * ((want - gone) / long.max(1e-6)).clamp(0.0, 1.0));
                    break;
                }
                gone += long;
                i += 1;
            }
        }
        let (line, n) = (even, count as i64);
        let at = |i: i64| line[i.rem_euclid(n) as usize];

        // A corner is where the line goes another way after than before, a
        // little way off on both sides. Seen from nearer, which shows the
        // corners of what is thin, it has to be a sharper one, as lines along
        // pixels are never quite straight.
        let far = ((whole / 10.0).clamp(1.5, 4.0) / step).round() as i64;
        let (near, close) = ((1.5 / step).round().max(1.0) as i64, (0.75 / step).round().max(1.0) as i64);
        let turn = |i: i64, far: i64| {
            let (before, after) = (at(i - close) - at(i - close - far), at(i + close + far) - at(i + close));
            (before.x * after.y - before.y * after.x).atan2(before.dot(after)).abs()
        };
        let turns: Vec<[f32; 2]> = (0..n).map(|i| [turn(i, far), turn(i, near)]).collect();
        let sharp = (100.0 - 70.0 * self.corners.clamp(0.0, 1.0)).to_radians();
        let is_sharp = |i: i64| turns[i as usize][0] > sharp || turns[i as usize][1] > sharp + 0.35;
        let most = |i: i64| {
            let at = |i: i64| turns[i.rem_euclid(n) as usize].iter().sum::<f32>();
            (1..=close + near).all(|d| at(i + d) <= at(i) && at(i - d) < at(i))
        };
        let corners: Vec<i64> = if self.corners <= 0.0 { Vec::new() } else { (0..n).filter(|i| is_sharp(*i) && most(*i)).collect() };

        // What is far longer than the steps next to it is a straight line, but
        // for as much of its ends as the curves that it goes over into would
        // have. One that ends next to a corner goes there.
        let mut knots: Vec<Knot> = corners.iter().map(|c| Knot { at: *c, corner: true, way: None, straight: false }).collect();
        let apart = |a: i64, b: i64| (b - a).rem_euclid(n);
        for run in runs.iter().filter(|r| r.to - r.from > r.next * 10.0) {
            let (first, last) = ((run.from / step).ceil() as i64, (run.to / step).floor() as i64);
            let less = (run.next * 1.4 / step).ceil() as i64;
            let corner = |from: i64, to: i64| corners.iter().find(|c| apart(from, **c) <= to - from).copied();
            let (a, b) = (corner(first - close * 2, first + less), corner(last - less, last + close * 2));
            let (from, to) = (a.unwrap_or(first + less), b.unwrap_or(last - less));
            let within = |k: &Knot| apart(from, k.at) > 0 && apart(from, k.at) < apart(from, to);
            if to - from < 8 && a.is_none() && b.is_none() || knots.iter().any(within) {
                continue;
            }
            match knots.iter_mut().find(|k| Some(k.at) == a) {
                Some(k) => k.straight = true,
                None => knots.push(Knot { at: from.rem_euclid(n), corner: false, way: Some(run.way), straight: true }),
            }
            if b.is_none() {
                knots.push(Knot { at: to.rem_euclid(n), corner: false, way: Some(run.way), straight: false });
            }
        }
        if knots.is_empty() {
            // It can begin anywhere. Best at the top of something, or the like,
            // where it is known to go along the pixels, and again at the other end.
            let middle = |r: &Run| (((r.from + r.to) * 0.5 / step).round() as i64).rem_euclid(n);
            let longest = |from: i64, between: std::ops::Range<i64>| {
                let there = runs.iter().filter(|r| r.is_end && between.contains(&apart(from, middle(r))));
                there.max_by(|a, b| (a.to - a.from).total_cmp(&(b.to - b.from))).map(|r| (middle(r), r.way))
            };
            let begin = |(at, way): (i64, Vec2)| Knot { at, corner: false, way: Some(way), straight: false };
            if let Some(first) = longest(0, 0..n) {
                let other = longest(first.0, n / 4..n * 3 / 4);
                knots.push(begin(first));
                knots.extend(other.map(begin));
            }
        }
        knots.sort_by_key(|k| k.at);

        // What is small is smoothed away, but for the corners. Each pass takes
        // a little off the outside of a bend, and the next puts it back.
        let mut soft = line.clone();
        let mut fixed = vec![false; line.len()];
        corners.iter().flat_map(|c| c - close..=c + close).for_each(|i| fixed[i.rem_euclid(n) as usize] = true);
        for (k, knot) in knots.iter().enumerate().filter(|(_, k)| k.straight) {
            let long = apart(knot.at, knots[(k + 1) % knots.len()].at);
            (0..=long).for_each(|i| fixed[(knot.at + i).rem_euclid(n) as usize] = true);
        }
        let mut from = soft.clone();
        for pass in 0..(self.smooth.clamp(0.0, 10.0) * 4.0).round() as usize * 2 {
            let by = if pass % 2 == 0 { 0.5 } else { -0.53 };
            from.copy_from_slice(&soft);
            let n = from.len();
            for i in (0..n).filter(|i| !fixed[*i]) {
                let (a, b) = (from[if i == 0 { n - 1 } else { i - 1 }], from[if i + 1 == n { 0 } else { i + 1 }]);
                soft[i] += ((a + b) * 0.5 - from[i]) * by;
            }
        }
        // Between pixels a corner is cut off. It is where the two sides of it
        // would meet.
        for (k, &c) in corners.iter().enumerate() {
            let side = |way: i64| {
                let next = corners[(k as i64 + way).rem_euclid(corners.len() as i64) as usize];
                let gap = ((next - c) * way - 1).rem_euclid(n) + 1;
                let first = (close + 1).min(gap / 2 - 1).max(1);
                let last = (close + far).min(gap - close - 1).max(first + 2);
                let (a, b) = (at(c + way * last), at(c + way * first));
                (b, (b - a).normalized())
            };
            let ((p, d), (q, e)) = (side(-1), side(1));
            let cross = d.x * e.y - d.y * e.x;
            let old = soft[c as usize];
            if cross.abs() > 0.2 {
                let new = p + d * (((q - p).x * e.y - (q - p).y * e.x) / cross);
                if (new - old).length() < 1.5 {
                    soft[c as usize] = new;
                }
            }
        }

        let mut curves: Vec<([Vec2; 4], bool)> = Vec::new();
        let mut add = |points: &[Vec2], out: Vec2, back: Vec2, corner: bool| {
            let made = fit(points, out, back, (off, sight));
            curves.extend(made.into_iter().enumerate().map(|(i, c)| (c, corner && i == 0)));
        };
        if knots.is_empty() {
            // Nothing is known of where it would best begin: anywhere.
            let half = soft.len() / 2;
            let reach = sight.max(half / 12).min(half / 2);
            let way = (soft[reach] - soft[soft.len() - reach]).normalized();
            let other = (soft[half + reach] - soft[half - reach]).normalized();
            add(&stretch(&soft, 0, half), way, -other, false);
            add(&stretch(&soft, half, 0), other, -way, false);
        }
        for (k, knot) in knots.iter().enumerate() {
            let next = &knots[(k + 1) % knots.len()];
            let all = stretch(&soft, knot.at as usize, next.at as usize);
            let m = all.len();
            let along = (all[m - 1] - all[0]).normalized();
            if knot.straight {
                add(&[all[0], all[m - 1]], along, -along, knot.corner);
                continue;
            }
            // What was cut off says nothing of where the sides go.
            let most = m.saturating_sub(3) / 2;
            let skip = |k: &Knot| if k.corner { (close as usize).min(most) } else { 0 };
            let mut points = vec![all[0]];
            points.extend_from_slice(&all[1 + skip(knot)..m - 1 - skip(next)]);
            points.push(all[m - 1]);
            let m = points.len();
            let a = points[0];
            let straight = knot.corner && next.corner && points.iter().all(|p| ((*p - a).x * along.y - (*p - a).y * along.x).abs() < off);
            if straight {
                add(&[a, points[m - 1]], along, -along, true);
                continue;
            }
            let reach = sight.min((m - 1) / 2);
            let way = |from: Vec2, to: Vec2| if from == to { along } else { (to - from).normalized() };
            let out = knot.way.unwrap_or_else(|| way(points[1.min(reach)], points[1 + reach]));
            let back = next.way.map_or_else(|| way(points[m - 1 - 1.min(reach)], points[m - 2 - reach]), |w| -w);
            add(&points, out, back, knot.corner);
        }
        path_of(&curves, off.min(0.2))
    }
}

/// A closed line of straight pieces that stands for curves and lines, such as
/// the outline of a letter, as the path that it is near to: no further than
/// `near`.
pub fn curved(line: &[Vec2], near: f32) -> Path {
    let n = line.len();
    if n < 3 {
        return Path::polygon(line, true);
    }
    let side = |i: usize| line[(i + 1) % n] - line[i % n];
    // The line is known to be fine enough for a curve never to turn by much
    // from one piece to the next. What is far longer than what is next to it
    // is a line of its own.
    let turn = |i: usize| {
        let (a, b) = (side(i + n - 1), side(i));
        (a.x * b.y - a.y * b.x).atan2(a.dot(b)).abs()
    };
    let long = |i: usize| {
        let (here, before, after) = (side(i).length(), side(i + n - 1).length(), side(i + 1).length());
        here > 3.0 * before.min(after) || (turn(i) > 0.35 && turn((i + 1) % n) > 0.35)
    };
    let corner = |i: usize| turn(i) > 0.35;
    let knots: Vec<usize> = (0..n).filter(|i| corner(*i) || long(*i) || long((*i + n - 1) % n)).collect();
    let knots = if knots.is_empty() { vec![0, n / 2] } else { knots };
    // Which way the line goes at a point, on the side of it that is asked for:
    // along what is straight, or as the curve would.
    let way = |i: usize, after: bool| {
        let (before_it, after_it) = ((i + n - 1) % n, i);
        let own = if after { after_it } else { before_it };
        if corner(i) || long(own) {
            let next = if after { side(own + 1) } else { side(own + n - 1) };
            let (a, b) = (side(own).normalized(), next.normalized());
            // A curve starts out a little less bent than its first piece.
            let bends = !long(own) && turn(if after { (i + 1) % n } else { (i + n - 1) % n }) < 0.35;
            return if bends { (a * 1.5 - b * 0.5).normalized() } else { a };
        }
        if long(before_it) {
            return side(before_it).normalized();
        }
        if long(after_it) {
            return side(after_it).normalized();
        }
        (side(before_it).normalized() + side(after_it).normalized()).normalized()
    };
    let mut curves = Vec::new();
    for (k, &from) in knots.iter().enumerate() {
        let to = knots[(k + 1) % knots.len()];
        let made = fit(&stretch(line, from, to), way(from, true), -way(to, false), (near, 2));
        curves.extend(made.into_iter().enumerate().map(|(i, c)| (c, i == 0 && corner(from))));
    }
    path_of(&curves, near * 0.5)
}

// --------------------------------------------------------------- pixels

/// No colour.
const NONE: u8 = 255;
/// How many steps of each channel are told apart when colours are put to the
/// few there are to be.
const FINE: u32 = 6;

/// The pixels of a layer that are to be traced, in sRGB.
struct Seen {
    area: IRect,
    px: Vec<[u8; 4]>,
}

impl Seen {
    fn new(layer: &TileLayer, sel: Option<&Selection>, space: &ColorSpace) -> Option<Seen> {
        let area = layer.content_bounds().intersect(sel.map_or(layer.bounds(), |s| s.bounds()));
        if area.is_empty() {
            return None;
        }
        let other = space.to_srgb().map(|convert| convert.layer(layer));
        let layer = other.as_ref().unwrap_or(layer);
        let at = |x: i32, y: i32| {
            let [r, g, b, a] = px_to_rgba8(layer.get(x, y));
            [r, g, b, sel.map_or(a, |s| (a as u32 * s.get(x, y) as u32 / 255) as u8)]
        };
        let px = (area.y0..area.y1).into_par_iter().flat_map_iter(|y| (area.x0..area.x1).map(move |x| at(x, y))).collect();
        Some(Seen { area, px })
    }

    fn index(&self, x: i32, y: i32) -> usize {
        ((y - self.area.y0) * self.area.width() + x - self.area.x0) as usize
    }
}

/// Where in the table of all colours one is.
fn rough(c: [u8; 4]) -> usize {
    let cut = 8 - FINE;
    (((c[0] as u32 >> cut) << (2 * FINE)) | ((c[1] as u32 >> cut) << FINE) | (c[2] as u32 >> cut)) as usize
}

/// The pairs of neighbours on opposite sides.
const ACROSS: [(i32, i32); 4] = [(1, 0), (0, 1), (1, 1), (1, -1)];

/// Areas of a few colours.
struct Areas<'a> {
    seen: &'a Seen,
    colours: Vec<Rgba>,
    /// Which colour each pixel has.
    of: Vec<u8>,
}

impl Areas<'_> {
    fn new(seen: &Seen, most: usize) -> Areas<'_> {
        // How often each is there, near ones as one.
        let count = |part: &[[u8; 4]]| {
            let mut sums: HashMap<usize, [u64; 4]> = HashMap::new();
            for c in part.iter().filter(|c| c[3] >= 128) {
                let sum = sums.entry(rough(*c)).or_default();
                (0..3).for_each(|i| sum[i] += c[i] as u64);
                sum[3] += 1;
            }
            sums
        };
        let mut sums: HashMap<usize, [u64; 4]> = HashMap::new();
        for part in seen.px.par_chunks(1 << 18).map(count).collect::<Vec<_>>() {
            for (c, n) in part {
                let sum = sums.entry(c).or_default();
                (0..4).for_each(|i| sum[i] += n[i]);
            }
        }
        let mut counts: Vec<([u8; 3], usize)> =
            sums.values().map(|s| ([0, 1, 2].map(|i| ((s[i] + s[3] / 2) / s[3]) as u8), s[3] as usize)).collect();
        counts.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let colours = pixel::best_colours(&counts, most.min(NONE as usize - 1));
        let (side, nearest) = (1u32 << FINE, pixel::nearest_of(&colours));
        let middle = |v: u32| (v as f32 + 0.5) / side as f32;
        let table: Vec<u8> = (0..side * side * side)
            .into_par_iter()
            .map(|i| nearest([i >> (2 * FINE), (i >> FINE) % side, i % side].map(middle)) as u8)
            .collect();
        let of = seen.px.par_iter().map(|c| if c[3] < 128 { NONE } else { table[rough(*c)] }).collect();
        Areas { seen, colours, of }
    }

    fn at(&self, x: i32, y: i32) -> u8 {
        if self.seen.area.contains(x, y) { self.of[self.seen.index(x, y)] } else { NONE }
    }

    fn colour(&self, of: u8) -> [f32; 3] {
        self.colours.get(of as usize).map_or([0.0; 3], |c| [c.r, c.g, c.b])
    }

    /// How far a pixel's colour is on the way from one area's to another's,
    /// and how far off that way it is.
    fn between(&self, c: [u8; 4], from: u8, to: u8) -> (f32, f32) {
        match (from, to) {
            (NONE, _) => return (c[3] as f32 / 255.0, 0.0),
            (_, NONE) => return (1.0 - c[3] as f32 / 255.0, 0.0),
            _ => {}
        }
        let (a, b) = (self.colour(from), self.colour(to));
        let d = [0, 1, 2].map(|i| b[i] - a[i]);
        let p = [0, 1, 2].map(|i| c[i] as f32 / 255.0 - a[i]);
        let whole: f32 = d.iter().map(|v| v * v).sum();
        let t = ((0..3).map(|i| d[i] * p[i]).sum::<f32>() / whole.max(1e-6)).clamp(0.0, 1.0);
        (t, (0..3).map(|i| (p[i] - d[i] * t).powi(2)).sum::<f32>().sqrt())
    }

    /// Where two colours run into each other at a smooth edge, what is between
    /// them is no area of its own: give it to the nearer one.
    fn join_edges(&mut self) {
        let area = self.seen.area;
        let joined = (area.y0..area.y1)
            .into_par_iter()
            .flat_map_iter(|y| {
                let this = &*self;
                (area.x0..area.x1).map(move |x| {
                    let here = this.at(x, y);
                    let c = this.seen.px[this.seen.index(x, y)];
                    let to = ACROSS.iter().find_map(|(dx, dy)| {
                        let (a, b) = (this.at(x - dx, y - dy), this.at(x + dx, y + dy));
                        if here == NONE || a == here || b == here || a == b || a == NONE || b == NONE {
                            return None;
                        }
                        let (t, off) = this.between(c, a, b);
                        (off < 0.12).then_some(if t < 0.5 { a } else { b })
                    });
                    to.unwrap_or(here)
                })
            })
            .collect();
        self.of = joined;
    }

    /// Give areas of fewer pixels than `least` to what is round them.
    fn join_specks(&mut self, least: usize) {
        let (w, h) = (self.seen.area.width(), self.seen.area.height());
        let mut known = vec![false; self.of.len()];
        let mut specks: Vec<Vec<usize>> = Vec::new();
        for start in 0..self.of.len() {
            if haste::unwanted() {
                return;
            }
            if known[start] {
                continue;
            }
            known[start] = true;
            let mut all = vec![start];
            let mut next = 0;
            while let Some(&i) = all.get(next) {
                next += 1;
                let (x, y) = (i as i32 % w, i as i32 / w);
                for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx >= 0 && ny >= 0 && nx < w && ny < h {
                        let j = (ny * w + nx) as usize;
                        if !known[j] && self.of[j] == self.of[start] {
                            known[j] = true;
                            all.push(j);
                        }
                    }
                }
            }
            if all.len() < least {
                specks.push(all);
            }
        }
        // The smallest first: what is round one may be another.
        specks.sort_by_key(Vec::len);
        for speck in specks {
            let own = self.of[speck[0]];
            let mut round: HashMap<u8, u32> = HashMap::new();
            for i in &speck {
                let (x, y) = (*i as i32 % w, *i as i32 / w);
                for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let (nx, ny) = (x + dx, y + dy);
                    let of = if nx >= 0 && ny >= 0 && nx < w && ny < h { self.of[(ny * w + nx) as usize] } else { NONE };
                    if of != own {
                        *round.entry(of).or_default() += 1;
                    }
                }
            }
            if let Some((to, _)) = round.into_iter().max_by_key(|(of, n)| (*n, std::cmp::Reverse(*of))) {
                speck.iter().for_each(|i| self.of[*i] = to);
            }
        }
    }

    /// How much of a pixel belongs to the colours that are at least so high in
    /// the pile.
    fn cover(&self, x: i32, y: i32, in_it: impl Fn(u8) -> bool) -> f32 {
        let own = if in_it(self.at(x, y)) { 1.0 } else { 0.0 };
        if !self.seen.area.contains(x, y) {
            return own;
        }
        let c = self.seen.px[self.seen.index(x, y)];
        let sides = ACROSS.iter().filter_map(|(dx, dy)| {
            let (a, b) = (self.at(x - dx, y - dy), self.at(x + dx, y + dy));
            let (out, inside) = match (in_it(a), in_it(b)) {
                (false, true) => (a, b),
                (true, false) => (b, a),
                _ => return None,
            };
            let (t, off) = self.between(c, out, inside);
            (off < 0.12).then_some(t)
        });
        // The one that says most, which is that across the edge.
        sides.min_by(|a, b| (a - 0.5).abs().total_cmp(&(b - 0.5).abs())).unwrap_or(own)
    }
}

impl Trace {
    /// The outlines that are worth having, as one shape.
    fn shape(&self, lines: Vec<Vec<Vec2>>) -> Option<Kind> {
        let least = (self.specks as f32).max(0.6);
        let wanted = lines.par_iter().filter(|l| area_of(l).abs() >= least && !haste::unwanted());
        let mut paths: Vec<Path> = wanted.map(|l| self.path(l)).collect();
        match paths.len() {
            0 => None,
            1 => Some(Kind::Path(paths.remove(0))),
            _ => Some(Kind::Joined(paths)),
        }
    }

    /// What is selected, as a shape.
    pub fn selection(&self, sel: &Selection) -> Option<Kind> {
        let cover = |x: i32, y: i32| sel.get(x, y) as f32 / 255.0;
        self.shape(outlines(sel.bounds(), |x, y| sel.get(x, y) >= 128, cover))
    }

    /// What is on a layer, and selected if anything is, as shapes: one for
    /// each colour, the largest at the bottom and going on beneath the others,
    /// for no gap to show between them.
    pub fn layer(&self, layer: &TileLayer, sel: Option<&Selection>, space: &ColorSpace) -> Vector {
        let mut out = Vector::default();
        let Some(seen) = Seen::new(layer, sel, space) else { return out };
        let filled = |colour: Rgba| Style::new(Some(colour), None, 0.0);
        let most = match self.of {
            Of::Colours(most) => most.clamp(*COLOURS.start(), *COLOURS.end()),
            Of::Dark { than, colour: [r, g, b, a] } => {
                let dark = |x: i32, y: i32| {
                    let [r, g, b, a] = seen.px[seen.index(x, y)].map(|v| v as f32 / 255.0);
                    (1.0 - (r * 0.299 + g * 0.587 + b * 0.114)) * a + 0.5 - (1.0 - than.clamp(0.02, 0.98))
                };
                if let Some(kind) = self.shape(outlines(seen.area, |x, y| dark(x, y) >= 0.5, dark)) {
                    out.add(kind, filled(Rgba { r, g, b, a }), Affine::IDENTITY);
                }
                return out;
            }
        };
        let mut areas = Areas::new(&seen, most as usize);
        areas.join_edges();
        if self.specks > 1 {
            areas.join_specks(self.specks as usize);
        }
        let mut sizes = vec![(0usize, 0u8); areas.colours.len()];
        sizes.iter_mut().zip(0..).for_each(|(s, i)| s.1 = i);
        areas.of.iter().filter(|i| **i != NONE).for_each(|i| sizes[*i as usize].0 += 1);
        sizes.retain(|s| s.0 > 0);
        sizes.sort_by_key(|s| (std::cmp::Reverse(s.0), s.1));
        // How high each colour is in the pile. What is clear is below all.
        let mut height = [0u8; 256];
        sizes.iter().zip(1..).for_each(|((_, of), h)| height[*of as usize] = h);
        let shapes: Vec<(Kind, Rgba)> = sizes
            .par_iter()
            .filter_map(|(_, of)| {
                if haste::unwanted() {
                    return None;
                }
                let least = height[*of as usize];
                let in_it = |of: u8| height[of as usize] >= least;
                let lines = outlines(seen.area, |x, y| in_it(areas.at(x, y)), |x, y| areas.cover(x, y, in_it));
                Some((self.shape(lines)?, areas.colours[*of as usize]))
            })
            .collect();
        for (kind, colour) in shapes {
            out.add(kind, filled(colour), Affine::IDENTITY);
        }
        out
    }
}

/// Whether the active layer has pixels that shapes could be made of.
pub fn can_trace(doc: &Document) -> bool {
    let layer = doc.active_layer();
    layer.has_paint() && layer.vector.is_none() && !doc.editing_mask()
}

impl Document {
    /// Make shapes of what is on the active layer, and selected if anything
    /// is, on a layer of their own above it. False if nothing came of it.
    pub fn trace_layer(&mut self, how: &Trace, hide: bool) -> bool {
        can_trace(self) && {
            let shapes = how.layer(self.target(), self.selection().map(|s| &**s), &self.state.space);
            self.lay_traced(how, shapes, hide)
        }
    }

    /// The same where what the current frame shows has been made into shapes
    /// already. The layer they come on is in all else like the one they were
    /// made from: masked and blended as that is, and with shapes of their own
    /// in each frame in which that has a picture of its own.
    pub fn lay_traced(&mut self, how: &Trace, shapes: Vector, hide: bool) -> bool {
        if shapes.objects.is_empty() {
            return false;
        }
        self.checkpoint("Make shapes of layer");
        let (w, h, frame) = (self.state.width, self.state.height, self.state.frame);
        let (space, sel) = (self.state.space.clone(), self.selection().cloned());
        let from = self.active_layer().clone();
        let fresh = self.fresh_layer(format!("{} as shapes", from.name));
        let mut new = Layer { id: fresh.id, name: fresh.name, visible: true, locked: false, alpha_lock: false, ..from.clone() };
        let mut first = Some(shapes);
        new.each_cel(frame, |cel| {
            let shapes = first.take().unwrap_or_else(|| how.layer(&cel.pixels, sel.as_deref(), &space));
            cel.pixels = shapes.render(w, h, &space);
            (cel.vector, cel.map) = (Some(std::sync::Arc::new(shapes)), None);
        });
        self.insert_layer(new);
        if hide && let Some(layer) = self.state.layers.iter_mut().find(|l| l.id == from.id) {
            layer.visible = false;
        }
        self.damage_all();
        true
    }

    /// Make a shape of what is selected, on the active layer if that is one
    /// of shapes, or else on one of its own.
    pub fn shape_of_selection(&mut self, colour: Rgba) -> bool {
        let Some(kind) = self.selection().and_then(|s| Trace { specks: 0, ..Trace::default() }.selection(s)) else { return false };
        let on = self.active_vector().is_some().then(|| self.active_layer().id);
        if on.is_some_and(|id| self.layer_locked(id)) {
            return false;
        }
        self.checkpoint("Make shape of selection");
        let id = on.unwrap_or_else(|| self.add_vector_layer_in_step("Shapes"));
        let mut shapes = self.vector_of(id).map(|v| (**v).clone()).unwrap_or_default();
        shapes.add(kind, Style::new(Some(colour), None, 0.0), Affine::IDENTITY);
        self.set_vector(id, shapes)
    }
}

/// How many nodes there are in all.
pub fn nodes(vector: &Vector) -> usize {
    vector.objects.iter().flat_map(|o| o.paths()).map(|p| p.nodes.len()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Px;

    fn paths(kind: Kind) -> Vec<Path> {
        match kind {
            Kind::Path(p) => vec![p],
            Kind::Joined(all) => all,
            Kind::Text(_) => Vec::new(),
        }
    }

    #[test]
    fn a_box_has_four_corners_where_they_were() {
        let sel = Selection::from_rect(100, 80, IRect::new(10, 20, 70, 61));
        let all = paths(Trace::default().selection(&sel).unwrap());
        assert_eq!((all.len(), all[0].nodes.len()), (1, 4), "{all:?}");
        for node in &all[0].nodes {
            let p = node.pos();
            let off = (p.x - 10.0).abs().min((p.x - 70.0).abs()).max((p.y - 20.0).abs().min((p.y - 61.0).abs()));
            assert!(off < 0.1 && node.is_corner() && node.before == [0.0; 2] && node.after == [0.0; 2], "{node:?}");
        }
        // Up to the edge of the image as well.
        let all = paths(Trace::default().selection(&Selection::all(50, 30)).unwrap());
        assert!(all[0].nodes.len() == 4 && all[0].nodes.iter().any(|n| (n.pos() - vec2(50.0, 30.0)).length() < 0.1), "{all:?}");
    }

    #[test]
    fn the_layer_of_shapes_is_like_the_one_they_come_from() {
        let mut d = Document::new(1, "t", 80, 60, None);
        let spot = |d: &mut Document, x: i32| {
            let red = Rgba::rgb(0.8, 0.1, 0.1).to_px();
            (x..x + 20).flat_map(|x| (20..40).map(move |y| (x, y))).for_each(|(x, y)| d.target_mut().put(x, y, red));
        };
        spot(&mut d, 10);
        d.add_frame(false);
        spot(&mut d, 40);
        let at = d.state.active;
        d.state.layers[at].opacity = 0.5;
        d.state.layers[at].blend = crate::blend::BlendMode::Multiply;
        let was = [0, 1].map(|f| d.state.layers[at].cel_pixels(f, d.state.frame).clone());
        assert!(d.trace_layer(&Trace::default(), true));
        let (old, new) = (&d.state.layers[at], d.active_layer());
        assert!(!old.visible && new.visible && new.opacity == 0.5 && new.blend == old.blend && new.id != old.id);
        for (f, was) in was.iter().enumerate() {
            assert_eq!(new.cel_pixels(f, d.state.frame).content_bounds(), was.content_bounds(), "frame {f}");
        }
        d.go_to_frame(0);
        assert!(
            d.active_layer().vector.as_ref().is_some_and(|v| v.objects.len() == 1)
                && d.target().content_bounds() == was[0].content_bounds()
        );
    }

    #[test]
    fn an_oval_takes_few_nodes() {
        let mask = crate::selection::Mask::ellipse(vec2(40.0, 30.0), vec2(600.0, 300.0), IRect::new(0, 0, 700, 400), true);
        let all = paths(Trace::default().selection(&Selection::from_mask(700, 400, &mask)).unwrap());
        assert!(all.len() == 1 && all[0].nodes.len() <= 10, "{} nodes", all[0].nodes.len());
        let whole = std::f32::consts::PI * 280.0 * 135.0;
        assert!((area_of(&all[0].flatten(0.02)).abs() - whole).abs() < whole * 0.001);
    }

    #[test]
    fn a_ring_is_round_and_has_a_hole() {
        for smooth_edge in [true, false] {
            let far = |x: i32, y: i32| (vec2(x as f32 + 0.5, y as f32 + 0.5) - vec2(60.0, 55.0)).length();
            let of = |x: i32, y: i32| {
                let v = (40.0 - far(x, y) + 0.5).clamp(0.0, 1.0).min((far(x, y) - 20.0 + 0.5).clamp(0.0, 1.0));
                if smooth_edge { (v * 255.0) as u8 } else { u8::from(v >= 0.5) * 255 }
            };
            let sel = Selection::from_fn(120, 110, IRect::new(0, 0, 120, 110), of);
            let all = paths(Trace::default().selection(&sel).unwrap());
            assert_eq!(all.len(), 2);
            for path in &all {
                assert!(path.nodes.len() <= 12 && path.nodes.iter().all(|n| n.smooth), "{} nodes", path.nodes.len());
                let line = path.flatten(0.05);
                let radius = if area_of(&line).abs() > 3000.0 { 40.0 } else { 20.0 };
                let off = line.iter().map(|p| ((*p - vec2(60.0, 55.0)).length() - radius).abs()).fold(0.0, f32::max);
                assert!(off < if smooth_edge { 0.3 } else { 0.6 }, "{off} from a circle of {radius}");
            }
            assert!(area_of(&all[0].flatten(0.1)) * area_of(&all[1].flatten(0.1)) < 0.0, "the hole runs the other way");
        }
    }

    /// A disc on a square on a ground, with smooth edges, and a speck.
    fn picture() -> TileLayer {
        let mut layer = TileLayer::new(150, 120);
        let mix = |a: [f32; 3], b: [f32; 3], t: f32| [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t);
        for y in 0..120 {
            for x in 0..150 {
                let p = vec2(x as f32 + 0.5, y as f32 + 0.5);
                let disc = (30.0 - (p - vec2(70.0, 60.0)).length() + 0.5).clamp(0.0, 1.0);
                let square = if (50..120).contains(&x) && (20..90).contains(&y) { 1.0 } else { 0.0 };
                let c = mix(mix([0.9, 0.85, 0.7], [0.1, 0.3, 0.6], square), [0.9, 0.2, 0.1], disc);
                let c = if (10..12).contains(&x) && y == 100 { [0.0; 3] } else { c };
                layer.put(x, y, Rgba::rgb(c[0], c[1], c[2]).to_px());
            }
        }
        layer
    }

    #[test]
    fn areas_become_shapes_that_look_like_the_picture() {
        let layer = picture();
        let made = Trace { of: Of::Colours(4), ..Default::default() }.layer(&layer, None, &ColorSpace::srgb());
        // The speck is gone, and what is between two colours is no third.
        assert_eq!(made.objects.len(), 3, "{made:?}");
        assert!(nodes(&made) < 40, "{} nodes", nodes(&made));
        let shown = made.render(150, 120, &ColorSpace::srgb());
        let far = |a: Px, b: Px| (0..4).map(|c| a[c].abs_diff(b[c])).max().unwrap();
        let off =
            (0..120).flat_map(|y| (0..150).map(move |x| (x, y))).filter(|(x, y)| far(shown.get(*x, *y), layer.get(*x, *y)) > 20000).count();
        assert!(off < 30, "{off} pixels are another colour");
        assert!((0..120).all(|y| (0..150).all(|x| shown.get(x, y)[3] > 65000)), "there is a gap");
        // Only what is selected.
        let sel = Selection::from_rect(150, 120, IRect::new(60, 50, 75, 65));
        let made = Trace::default().layer(&layer, Some(&sel), &ColorSpace::srgb());
        assert!(made.objects.len() == 1 && made.render(150, 120, &ColorSpace::srgb()).content_bounds() == IRect::new(60, 50, 75, 65));
        assert!(Trace::default().layer(&TileLayer::new(40, 40), None, &ColorSpace::srgb()).objects.is_empty());
    }

    #[test]
    fn dark_lines_become_shapes_of_one_colour() {
        let mut layer = TileLayer::new(100, 60);
        layer.fill(Rgba::WHITE.to_px());
        for x in 10..90 {
            // Three pixels thick, slanting, with a soft edge above and below.
            let middle = 20.0 + x as f32 * 0.3;
            for y in 0..60 {
                let v = 1.0 - (2.0 - (y as f32 + 0.5 - middle).abs()).clamp(0.0, 1.0);
                layer.put(x, y, Rgba::rgb(v, v, v).to_px());
            }
        }
        let trace = Trace { of: Of::Dark { than: 0.5, colour: [0.2, 0.0, 0.4, 1.0] }, ..Default::default() };
        let made = trace.layer(&layer, None, &ColorSpace::srgb());
        assert_eq!(made.objects.len(), 1);
        let paths = made.objects[0].paths();
        assert!(paths.len() == 1 && paths[0].nodes.len() <= 15, "{paths:?}");
        assert!((area_of(&paths[0].flatten(0.1)).abs() - 240.0).abs() < 8.0, "{}", area_of(&paths[0].flatten(0.1)));
    }

    #[test]
    fn fine_lines_become_the_curves_they_stand_for() {
        // A stadium: two straight sides and two round ends; and a box.
        let mut was = Path::rect(vec2(0.0, 0.0), vec2(300.0, 100.0));
        let oval = Path::ellipse(vec2(0.0, 0.0), vec2(100.0, 100.0));
        let line: Vec<Vec2> = oval.flatten(0.02).iter().map(|p| if p.x > 50.0 { *p + vec2(200.0, 0.0) } else { *p }).collect();
        let made = curved(&line, 0.05);
        assert!(made.nodes.len() <= 10, "{} nodes of {}", made.nodes.len(), line.len());
        assert!((area_of(&made.flatten(0.01)) - area_of(&line)).abs() < 12.0);
        let made = curved(&was.flatten(0.02), 0.05);
        assert!(made.nodes.len() == 4 && made.nodes.iter().all(|n| n.is_corner()));
        was.nodes[1].at = [250.0, 50.0];
        assert_eq!(curved(&was.flatten(0.02), 0.05).nodes.len(), 4);
    }

    #[test]
    fn a_brush_goes_along_the_edge_of_what_is_selected() {
        use crate::brush::{StrokeParams, paint_along, presets};
        let mut d = Document::new(1, "t", 120, 90, None);
        let mask = Selection::from_rect(120, 90, crate::tiles::IRect::new(30, 20, 90, 70));
        d.set_selection(Some(mask), "select");
        let mut brush = presets::by_name("Hard round").unwrap();
        (brush.size, brush.opacity) = (8.0, 1.0);
        let mut paths = Vec::new();
        for line in Trace::default().selection(d.selection().unwrap()).unwrap().lines(0.1) {
            crate::vector::walk(line, true, false, Vec2::new(120.0, 90.0), 80.0, &mut paths);
        }
        assert_eq!(paths.len(), 4, "a side each");
        let params = StrokeParams { brush, color: Rgba::BLACK, zoom: 1.0, seed: 1, erase: false, clone_source: None, symmetry: Vec::new() };
        assert!(paint_along(&mut d, params.clone(), &paths));
        let solid = |d: &Document, x, y| d.target().get(x, y)[3] > 60_000;
        // As much outside of it as inside.
        assert!([(60, 17), (60, 22), (27, 40), (32, 40), (87, 40), (92, 40)].iter().all(|(x, y)| solid(&d, *x, *y)));
        assert!(!solid(&d, 60, 45) && !solid(&d, 60, 10) && d.selection().is_some());
        d.undo();
        assert!(!solid(&d, 60, 22) && d.selection().is_some(), "only the paint goes");
        assert!(!paint_along(&mut d, params, &[]) && d.selection().is_some());
    }

    /// How far the lines of a shape are at most from where they should be.
    fn worst(kind: &Kind, off: impl Fn(Vec2) -> f32) -> f32 {
        kind.lines(0.02).iter().flatten().map(|p| off(*p).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn straight_sides_and_round_ones_come_out_of_hard_edges() {
        for radius in [12.0, 30.0, 61.5] {
            // A box with rounded corners, every pixel in it or not.
            let (low, high) = (vec2(20.0, 30.0), vec2(290.0, 190.0));
            let off = |p: Vec2| (p - p.clamp(low + Vec2::splat(radius), high - Vec2::splat(radius))).length() - radius;
            let middle = |x: i32, y: i32| vec2(x as f32 + 0.5, y as f32 + 0.5);
            let hard = |off: &dyn Fn(Vec2) -> f32| {
                let all = IRect::new(0, 0, 320, 220);
                Trace::default()
                    .selection(&Selection::from_fn(320, 220, all, |x, y| if off(middle(x, y)) <= 0.0 { 255 } else { 0 }))
                    .unwrap()
            };
            let made = hard(&off);
            let straight =
                |p: &Path| (0..p.segments()).filter(|i| p.curve(*i)[0] == p.curve(*i)[1] && p.curve(*i)[2] == p.curve(*i)[3]).count();
            let p = paths(made.clone()).remove(0);
            assert!(
                straight(&p) == 4 && p.nodes.len() <= 12,
                "{radius}: {} straight of {}, {}",
                straight(&p),
                p.nodes.len(),
                worst(&made, off)
            );
            assert!(worst(&made, off) < 0.75, "{radius}: {}", worst(&made, off));
            let round = |p: Vec2| (p - vec2(150.3, 110.2)).length() - radius * 1.5;
            let made = hard(&round);
            let nodes = paths(made.clone())[0].nodes.len();
            assert!(worst(&made, round) < 0.6 && nodes <= 9, "{radius}: {} with {nodes}", worst(&made, round));
        }
    }
}
