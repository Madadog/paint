//! From outlines to pixels: lines given their width, and the insides of
//! shapes found a row at a time.

use super::line::{Corners, Ends, Line};
use super::paint::Ink;
use super::{Affine, TOLERANCE, cross};
use crate::color::Pf;
use crate::tiles::{IRect, TileLayer};
use eframe::egui::{Vec2, vec2};

/// Whether a point is inside a closed line, or that near to it.
pub(super) fn within(line: &[Vec2], p: Vec2, near: f32) -> bool {
    let mut odd = false;
    for (i, a) in line.iter().enumerate() {
        let b = line[(i + 1) % line.len()];
        if super::distance_to_segment(p, *a, b) <= near {
            return true;
        }
        odd ^= (a.y <= p.y) != (b.y <= p.y) && a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x) > p.x;
    }
    odd
}

// ------------------------------------------------------------ outlines

/// How far past a corner its sides may meet, in widths of the line.
pub(super) const REACH: f32 = 4.0;

/// The outline of a line drawn `2 × half` wide, its corners and ends as
/// asked, as polygons that all wind the same way so that filling them fills
/// their union. Worked out in the object's own coordinates and then put
/// through its matrix, so a squashed object has a squashed outline.
pub(super) fn stroke(line: &[Vec2], closed: bool, half: f32, how: &Line, matrix: &Affine, out: &mut Edges) {
    // Runs of one point twice over have no direction.
    let mut points: Vec<Vec2> = Vec::with_capacity(line.len());
    for p in line {
        if points.last().is_none_or(|q| (*p - *q).length_sq() > 1e-10) {
            points.push(*p);
        }
    }
    if closed && points.len() > 1 && (points[0] - points[points.len() - 1]).length_sq() <= 1e-10 {
        points.pop();
    }
    let tolerance = TOLERANCE / matrix.stretch().max(1e-3);
    // The angle a piece of arc may span and stay within the tolerance.
    let step = 2.0 * (1.0 - (tolerance / half.max(tolerance)).min(1.0)).acos().max(0.05);
    let mut emit = |polygon: &[Vec2]| {
        let mapped: Vec<Vec2> = polygon.iter().map(|p| matrix.apply(*p)).collect();
        out.polygon_wound(&mapped);
    };
    // Part of a disc about `c`, from the direction of `from` round by `sweep`.
    let fan = |c: Vec2, from: Vec2, sweep: f32, emit: &mut dyn FnMut(&[Vec2])| {
        let pieces = ((sweep.abs() / step).ceil() as usize).max(1);
        let mut polygon = vec![c];
        for k in 0..=pieces {
            let (s, co) = (sweep * k as f32 / pieces as f32).sin_cos();
            polygon.push(c + vec2(from.x * co - from.y * s, from.x * s + from.y * co));
        }
        emit(&polygon);
    };
    let n = points.len();
    if n == 0 {
        return;
    }
    if n == 1 {
        let p = points[0];
        return match how.ends {
            Ends::Round => fan(p, vec2(half, 0.0), std::f32::consts::TAU, &mut emit),
            Ends::Square => emit(&[vec2(-half, -half), vec2(half, -half), vec2(half, half), vec2(-half, half)].map(|d| p + d)),
            Ends::Flat => {}
        };
    }
    let pieces = if closed { n } else { n - 1 };
    let side = |i: usize| {
        let d = (points[(i + 1) % n] - points[i]).normalized();
        vec2(-d.y, d.x) * half
    };
    for i in 0..pieces {
        let (p, q, s) = (points[i], points[(i + 1) % n], side(i));
        emit(&[p + s, q + s, q - s, p - s]);
    }
    // Where two pieces meet, the wedge between them on the outer side.
    let joins = if closed { 0..n } else { 1..n - 1 };
    for i in joins {
        let (s0, s1) = (side((i + n - 1) % n), side(i));
        let turn = cross(s0, s1).atan2(s0.dot(s1));
        if turn.abs() < 1e-3 {
            continue;
        }
        // Turning one way leaves the gap on the other side.
        let from = if turn > 0.0 { -s0 } else { s0 };
        let (p, a) = (points[i], from);
        let b = if turn > 0.0 { -s1 } else { s1 };
        match how.corners {
            Corners::Round => fan(p, from, turn, &mut emit),
            // The corner lies as many half widths off as one over the
            // cosine of half the turn.
            Corners::Sharp if (turn * 0.5).cos() > 1.0 / REACH => {
                let tip = (a + b) * (half * half / (half * half + a.dot(b)));
                emit(&[p, p + a, p + tip, p + b]);
            }
            _ => emit(&[p, p + a, p + b]),
        }
    }
    if !closed {
        let half_turn = std::f32::consts::PI;
        for (p, s) in [(points[0], side(0)), (points[n - 1], -side(n - 2))] {
            match how.ends {
                Ends::Round => fan(p, s, half_turn, &mut emit),
                Ends::Square => {
                    let on = vec2(-s.y, s.x);
                    emit(&[p + s, p + s + on, p - s + on, p - s]);
                }
                Ends::Flat => {}
            }
        }
    }
}

// ----------------------------------------------------------- rasteriser

/// The edges of shapes to fill: directed straight pieces, in pixels.
/// Where edges wind round a point more one way than the other, it is
/// inside.
#[derive(Default)]
pub struct Edges {
    edges: Vec<[Vec2; 2]>,
}

/// Rows worked at a time, to keep the working memory small.
const BAND: i32 = 64;

impl Edges {
    /// Add a closed outline, wound as it is given.
    pub fn polygon(&mut self, points: &[Vec2]) {
        let n = points.len();
        if n < 3 {
            return;
        }
        for i in 0..n {
            self.edges.push([points[i], points[(i + 1) % n]]);
        }
    }

    /// Add a closed outline wound one way whatever way it is given, so
    /// that overlapping ones add up instead of cancelling.
    pub fn polygon_wound(&mut self, points: &[Vec2]) {
        let n = points.len();
        let area: f32 = (0..n).map(|i| cross(points[i], points[(i + 1) % n])).sum();
        if area >= 0.0 {
            self.polygon(points);
        } else {
            let reversed: Vec<Vec2> = points.iter().rev().copied().collect();
            self.polygon(&reversed);
        }
    }

    /// The whole pixels the shapes touch.
    fn bounds(&self) -> IRect {
        let mut b = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        for p in self.edges.iter().flatten() {
            if p.x.is_finite() && p.y.is_finite() {
                b = [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)];
            }
        }
        if b[0] > b[2] { IRect::EMPTY } else { IRect::covering(b[0], b[1], b[2], b[3]) }
    }

    /// How much of each pixel of `area` is inside, a row at a time:
    /// `row(y, cover)` gets the row's pixels from left to right.
    pub fn cover(&self, area: IRect, mut row: impl FnMut(i32, &[f32])) {
        if area.is_empty() {
            return;
        }
        let w = area.width() as usize;
        let stride = w + 2;
        let bands = ((area.height() + BAND - 1) / BAND) as usize;
        // Which edges cross which band.
        let mut crossing: Vec<Vec<u32>> = vec![Vec::new(); bands];
        for (i, [a, b]) in self.edges.iter().enumerate() {
            if !(a.x.is_finite() && a.y.is_finite() && b.x.is_finite() && b.y.is_finite()) || a.y == b.y {
                continue;
            }
            let (top, bottom) = (a.y.min(b.y) - area.y0 as f32, a.y.max(b.y) - area.y0 as f32);
            if bottom <= 0.0 || top >= area.height() as f32 {
                continue;
            }
            let first = (top.max(0.0) as i32 / BAND) as usize;
            let last = (((bottom.ceil() as i32 - 1).max(0)) / BAND) as usize;
            for band in crossing.iter_mut().take(last.min(bands - 1) + 1).skip(first) {
                band.push(i as u32);
            }
        }
        let mut acc = vec![0.0_f32; stride * BAND as usize];
        let mut cover = vec![0.0_f32; w];
        for (band, edges) in crossing.iter().enumerate() {
            let y0 = area.y0 + band as i32 * BAND;
            let rows = (area.y1 - y0).min(BAND) as usize;
            if edges.is_empty() {
                continue;
            }
            acc[..stride * rows].fill(0.0);
            let origin = vec2(area.x0 as f32, y0 as f32);
            for &i in edges {
                let [a, b] = self.edges[i as usize];
                accumulate(&mut acc, stride, rows, a - origin, b - origin);
            }
            for r in 0..rows {
                let mut sum = 0.0;
                for (c, a) in cover.iter_mut().zip(&acc[r * stride..]) {
                    sum += a;
                    *c = sum.abs().min(1.0);
                }
                row(y0 + r as i32, &cover);
            }
        }
    }

    /// Lay paint over a layer wherever the shapes are, and say where
    /// that was.
    pub(super) fn paint(&self, out: &mut TileLayer, ink: &Ink, hard: bool) -> IRect {
        let area = self.bounds().intersect(out.bounds());
        if area.is_empty() || ink.is_clear() {
            return IRect::EMPTY;
        }
        let mut pixels: Vec<Pf> = Vec::new();
        self.cover(area, |y, cover| {
            let Some(first) = cover.iter().position(|c| *c > 0.0) else { return };
            let last = cover.iter().rposition(|c| *c > 0.0).unwrap_or(first);
            let rect = IRect::new(area.x0 + first as i32, y, area.x0 + last as i32 + 1, y + 1);
            out.read_rect(rect, &mut pixels);
            for ((p, c), x) in pixels.iter_mut().zip(&cover[first..=last]).zip(rect.x0..) {
                let mut color = ink.at(x, y);
                // So is a picture, where it is clear in part.
                if hard && matches!(ink, Ink::Pattern(_)) {
                    let whole = if color[3] >= 0.5 { 1.0 / color[3] } else { 0.0 };
                    color = color.map(|v| v * whole);
                }
                let c = if hard { (*c >= 0.5) as u8 as f32 } else { *c };
                let keep = 1.0 - color[3] * c;
                *p = [color[0] * c + p[0] * keep, color[1] * c + p[1] * keep, color[2] * c + p[2] * keep, color[3] * c + p[3] * keep];
            }
            out.write_rect(rect, &pixels, rect);
        });
        out.compact(area);
        area
    }
}

/// Add one edge's share to the running sums of a band of rows. Each row
/// of `acc` holds, pixel by pixel, the change in how much is inside from
/// the pixel before: summing along a row gives the cover. `a` and `b` are
/// in pixels from the band's top left; a row is `stride - 2` pixels wide.
fn accumulate(acc: &mut [f32], stride: usize, rows: usize, a: Vec2, b: Vec2) {
    let (dir, a, b) = if a.y < b.y { (1.0, a, b) } else { (-1.0, b, a) };
    let (top, bottom) = (a.y.max(0.0), b.y.min(rows as f32));
    if top >= bottom {
        return;
    }
    let w = (stride - 2) as f32;
    let slope = (b.x - a.x) / (b.y - a.y);
    let mut x = a.x + (top - a.y) * slope;
    for r in (top as usize)..(bottom.ceil() as usize).min(rows) {
        let dy = ((r + 1) as f32).min(bottom) - (r as f32).max(top);
        let next = x + slope * dy;
        let row = &mut acc[r * stride..(r + 1) * stride];
        let (mut left, mut right) = if x < next { (x, next) } else { (next, x) };
        let mut d = dy * dir;
        x = next;
        // What lies left of the row counts for every pixel of it; what
        // lies right of it for none.
        if right <= 0.0 {
            row[0] += d;
            continue;
        }
        if left >= w {
            continue;
        }
        let span = right - left;
        if left < 0.0 {
            let part = d * (-left / span);
            row[0] += part;
            d -= part;
            left = 0.0;
        }
        if right > w {
            d -= d * ((right - w) / span);
            right = w;
        }
        let (first, last) = (left.floor(), right.ceil());
        let (i, j) = (first as usize, last as usize);
        if j <= i + 1 {
            // Within one pixel: it is inside to the right of the edge.
            let mid = 0.5 * (left + right) - first;
            row[i] += d - d * mid;
            row[i + 1] += d * mid;
        } else {
            let s = 1.0 / (right - left);
            let from = left - first;
            let a0 = 0.5 * s * (1.0 - from) * (1.0 - from);
            let to = right - last + 1.0;
            let am = 0.5 * s * to * to;
            row[i] += d * a0;
            if j == i + 2 {
                row[i + 1] += d * (1.0 - a0 - am);
            } else {
                let a1 = s * (1.5 - from);
                row[i + 1] += d * (a1 - a0);
                for cell in &mut row[i + 2..j - 1] {
                    *cell += d * s;
                }
                let a2 = a1 + (j - i - 3) as f32 * s;
                row[j - 1] += d * (1.0 - a2 - am);
            }
            row[j] += d * am;
        }
    }
}
