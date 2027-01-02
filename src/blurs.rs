//! Filters that take more than a plain blur: smears along a line, round a
//! point or out of it, a lens out of focus, medians, high pass, and clouds.
//!
//! Each works on a dense block of premultiplied pixels, whose edge pixels
//! stand for everything beyond them.

use crate::color::{PX_ZERO, Px};
use crate::filters::{gaussian, luma, premultiplied, transposed};
use crate::haste;
use crate::resample::Dense;
use rayon::prelude::*;
use std::f32::consts::{PI, TAU};

// ---------------------------------------------------------- along a line

/// Mean of each pixel and those before and after it along a line of so many
/// pixels, at an angle in radians, anticlockwise from the right.
pub fn motion(block: &mut Dense, origin: [i32; 2], length: f32, angle: f32) {
    let (w, h) = (block.w as usize, block.h as usize);
    let (dx, dy) = (angle.cos(), -angle.sin());
    if w == 0 || h == 0 || length <= 1.0 {
        return;
    }
    if dx.abs() >= dy.abs() {
        smear(&mut block.px, w, h, origin[0], dy / dx, length * dx.abs());
    } else {
        let mut turned = transposed(&block.px, w, h);
        smear(&mut turned, h, w, origin[1], dx / dy, length * dy.abs());
        block.px = transposed(&turned, h, w);
    }
}

/// Along lines that go one to the right and `slope` down, over `wide` columns.
/// The columns are counted `from` where they are in the image, so that all its
/// parts have the same lines.
fn smear(px: &mut [Px], w: usize, h: usize, from: i32, slope: f32, wide: f32) {
    // How far down a line is at each column, in whole pixels and a part.
    let fall: Vec<(i32, f32)> = (0..w).map(|x| (from as f32 + x as f32) * slope).map(|y| (y.floor() as i32, y - y.floor())).collect();
    let (least, most) = (fall[0].0.min(fall[w - 1].0), fall[0].0.max(fall[w - 1].0));
    // Every line that crosses the block, as a row: they start so much above
    // or below it, one pixel apart.
    let first = -most - 1;
    let lines = h + (most - least) as usize + 2;
    let mix = |a: Px, b: Px, t: f32| -> [f32; 4] { std::array::from_fn(|c| a[c] as f32 + (b[c] as f32 - a[c] as f32) * t) };
    let mut rows = vec![PX_ZERO; lines * w];
    let half = (wide - 1.0) / 2.0;
    let (n, part) = (half.floor() as isize, half.fract());
    rows.par_chunks_mut(w).enumerate().for_each_init(Vec::new, |line: &mut Vec<Px>, (l, out)| {
        let row = |y: i32| y.clamp(0, h as i32 - 1) as usize * w;
        line.clear();
        line.extend(fall.iter().enumerate().map(|(x, (down, t))| {
            let y = first + l as i32 + down;
            if *t == 0.0 { px[row(y) + x] } else { mix(px[row(y) + x], px[row(y + 1) + x], *t).map(|v| (v + 0.5) as u16) }
        }));
        let get = |x: isize| line[x.clamp(0, w as isize - 1) as usize];
        let mut sum = [0i64; 4];
        (-n..=n).for_each(|x| (0..4).for_each(|c| sum[c] += get(x)[c] as i64));
        for (x, o) in out.iter_mut().enumerate() {
            let x = x as isize;
            let (a, b, gone) = (get(x - n - 1), get(x + n + 1), get(x - n));
            *o = std::array::from_fn(|c| ((sum[c] as f32 + part * (a[c] as f32 + b[c] as f32)) / wide + 0.5) as u16);
            (0..4).for_each(|c| sum[c] += b[c] as i64 - gone[c] as i64);
        }
    });
    px.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, p) in row.iter_mut().enumerate() {
            let (down, t) = fall[x];
            let at = (y as i32 - down - first) as usize * w + x;
            *p = if t == 0.0 { rows[at] } else { mix(rows[at], rows[at - w], t).map(|v| (v + 0.5) as u16) };
        }
    });
}

// ------------------------------------------------------- round a point

/// The most places that are looked at for one pixel at a time.
const TAPS: usize = 40;

/// Add what is between pixels, counted from the corner of the first.
#[inline]
fn add_between(sum: &mut [f32; 4], px: &[Px], w: i32, h: i32, x: f32, y: f32) {
    let (x, y) = ((x - 0.5).clamp(0.0, (w - 1) as f32), (y - 0.5).clamp(0.0, (h - 1) as f32));
    let (x0, y0) = (x as i32, y as i32);
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let right = (x0 + 1 < w) as usize;
    let at = (y0 * w + x0) as usize;
    let below = at + if y0 + 1 < h { w as usize } else { 0 };
    let (top, low) = (&px[at..=at + right], &px[below..=below + right]);
    let (a, b, c, d) = (top[0], top[right], low[0], low[right]);
    let parts = [(1.0 - fx) * (1.0 - fy), fx * (1.0 - fy), (1.0 - fx) * fy, fx * fy];
    for i in 0..4 {
        sum[i] += a[i] as f32 * parts[0] + b[i] as f32 * parts[1] + c[i] as f32 * parts[2] + d[i] as f32 * parts[3];
    }
}

/// Where a row of places begins, and how far it is from each to the next.
#[derive(Clone, Copy)]
struct Way {
    from: [f32; 2],
    by: [f32; 2],
}

/// [`add_between`] for as many places in a row.
fn add_along(sums: &mut [[f32; 4]], px: &[Px], w: i32, h: i32, way: Way) {
    let at = |i: usize| [way.from[0] + way.by[0] * i as f32, way.from[1] + way.by[1] * i as f32];
    let inside = |p: [f32; 2]| p[0] >= 0.6 && p[1] >= 0.6 && p[0] <= w as f32 - 1.6 && p[1] <= h as f32 - 1.6;
    if !inside(at(0)) || !inside(at(sums.len() - 1)) {
        for (i, sum) in sums.iter_mut().enumerate() {
            let [x, y] = at(i);
            add_between(sum, px, w, h, x, y);
        }
        return;
    }
    let wide = w as usize;
    for (i, sum) in sums.iter_mut().enumerate() {
        let [x, y] = at(i).map(|v| v - 0.5);
        let (x0, y0) = (x as i32, y as i32);
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let k = y0 as usize * wide + x0 as usize;
        let (top, low) = (&px[k..k + 2], &px[k + wide..k + wide + 2]);
        let (a, b, c, d) = (top[0], top[1], low[0], low[1]);
        for i in 0..4 {
            let (a, b, c, d) = (a[i] as f32, b[i] as f32, c[i] as f32, d[i] as f32);
            let (top, low) = (a + (b - a) * fx, c + (d - c) * fx);
            sum[i] += top + (low - top) * fy;
        }
    }
}

/// Smear round a place, by an angle in radians, or with `zoom` away from it,
/// by a share of how far off it is.
pub fn radial(block: &mut Dense, centre: [f32; 2], amount: f32, zoom: bool) {
    let (w, h) = (block.w, block.h);
    if w <= 0 || h <= 0 || amount <= 0.0 {
        return;
    }
    let corners = [(0.0, 0.0), (w as f32, 0.0), (0.0, h as f32), (w as f32, h as f32)];
    let far = corners.iter().map(|(x, y)| (x - centre[0]).hypot(y - centre[1])).fold(0.0, f32::max);
    let all = if zoom { (1.0 + amount).ln() } else { amount };
    // Two places for every three pixels of the way at the far end. Many are looked
    // at in two goes: close together first, and then that further apart.
    let places = ((far * all / 1.5).ceil() as usize).max(2);
    let goes = if places <= TAPS { vec![places] } else { vec![TAPS.min((places as f32).sqrt().ceil() as usize); 2] };
    let count: usize = goes.iter().product();
    let mut step = all / count as f32;
    for taps in goes {
        let moves: Vec<[f32; 2]> = (0..taps)
            .map(|i| {
                let t = (i as f32 - (taps - 1) as f32 / 2.0) * step;
                if zoom { [t.exp(), 0.0] } else { [t.cos(), t.sin()] }
            })
            .collect();
        step *= taps as f32;
        let from = std::mem::take(&mut block.px);
        let mut out = vec![PX_ZERO; from.len()];
        // Near the middle there are not so many pixels on the way.
        let long = (if zoom { moves[0][0] - moves[taps - 1][0] } else { step }).abs();
        let skip_at = |far2: f32| {
            let skip = ((taps as f32 / (far2.sqrt() * long * 1.5).max(1.0)) as usize).clamp(1, taps);
            if taps % skip == 0 { skip } else { 1 }
        };
        // In small squares, whose pixels look at much the same places.
        const SIDE: usize = 32;
        let wide = w as usize;
        out.par_chunks_mut(wide * SIDE).enumerate().for_each(|(band, rows)| {
            if haste::unwanted() {
                return;
            }
            for left in (0..wide).step_by(SIDE) {
                for (i, row) in rows.chunks_mut(wide).enumerate() {
                    let dy = (band * SIDE + i) as f32 + 0.5 - centre[1];
                    let right = (left + SIDE).min(wide);
                    let ends = [left, right - 1].map(|x| x as f32 + 0.5 - centre[0]);
                    let nearest = if ends[0] <= 0.0 && ends[1] >= 0.0 { 0.0 } else { ends[0].abs().min(ends[1].abs()) };
                    if skip_at(nearest * nearest + dy * dy) == 1 {
                        let mut sums = [[0.0f32; 4]; SIDE];
                        for [c, s] in &moves {
                            let way = Way { from: [centre[0] + ends[0] * c - dy * s, centre[1] + ends[0] * s + dy * c], by: [*c, *s] };
                            add_along(&mut sums[..right - left], &from, w, h, way);
                        }
                        let n = taps as f32;
                        row[left..right].iter_mut().zip(&sums).for_each(|(o, sum)| *o = sum.map(|v| (v / n + 0.5) as u16));
                        continue;
                    }
                    for (x, o) in row.iter_mut().enumerate().take(right).skip(left) {
                        let dx = x as f32 + 0.5 - centre[0];
                        let skip = skip_at(dx * dx + dy * dy);
                        let mut sum = [0.0f32; 4];
                        let mut n = 0.0;
                        let mut i = skip / 2;
                        while i < taps {
                            let [c, s] = moves[i];
                            add_between(&mut sum, &from, w, h, centre[0] + dx * c - dy * s, centre[1] + dx * s + dy * c);
                            n += 1.0;
                            i += skip;
                        }
                        *o = sum.map(|v| (v / n + 0.5) as u16);
                    }
                }
            }
        });
        block.px = out;
    }
}

// --------------------------------------------------------- out of focus

/// The opening of a lens, for [`lens`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Opening {
    /// In pixels.
    pub radius: f32,
    /// How many straight sides, or fewer than three for a round one.
    pub blades: u32,
    /// In radians.
    pub turn: f32,
}

impl Opening {
    /// Where it begins and ends `dy` below its middle.
    fn span(&self, dy: f32) -> Option<(f32, f32)> {
        let (mut from, mut to) = (-self.radius, self.radius);
        if self.blades < 3 {
            let half = (self.radius * self.radius - dy * dy).max(0.0).sqrt();
            (from, to) = (-half, half);
        } else {
            let n = self.blades as f32;
            let side = self.radius * (PI / n).cos();
            for i in 0..self.blades {
                let (s, c) = (self.turn + (i as f32 + 0.5) * TAU / n).sin_cos();
                let room = side - dy * s;
                if c.abs() < 1e-5 {
                    if room < 0.0 {
                        return None;
                    }
                } else if c > 0.0 {
                    to = to.min(room / c);
                } else {
                    from = from.max(room / c);
                }
            }
        }
        (to > from).then_some((from, to))
    }
}

/// Each point of light becomes the shape of the opening. Above 0, `glow`
/// makes the brightest count for more, so that they show as that shape.
pub fn lens(block: &mut Dense, opening: Opening, glow: f32) {
    let (w, h) = (block.w as usize, block.h as usize);
    if w == 0 || h == 0 || opening.radius <= 0.3 {
        return;
    }
    let reach = opening.radius.ceil() as isize;
    // Beside the middle of a pixel, where the opening begins and ends.
    let spans: Vec<(isize, f32, f32)> =
        (-reach..=reach).filter_map(|dy| opening.span(dy as f32).map(|(a, b)| (dy, a + 0.5, b + 0.5))).collect();
    let size: f32 = spans.iter().map(|(_, a, b)| b - a).sum();
    let side = reach as usize + 2;
    // Light and the alpha it counts with, and the alpha alone.
    let counted = |p: &Px| -> [u32; 5] {
        let a = p[3] as f32;
        let light = if p[3] == 0 { 0.0 } else { luma([0, 1, 2].map(|c| p[c] as f32 / a)) };
        let more = 1.0 + glow * 30.0 * ((light - 0.6) / 0.4).clamp(0.0, 1.0).powi(3);
        std::array::from_fn(|c| if c == 4 { p[3] as u32 } else { (p[c] as f32 * more + 0.5) as u32 })
    };
    const BAND: usize = 64;
    let from = std::mem::take(&mut block.px);
    let mut out = vec![PX_ZERO; from.len()];
    let long = w + 2 * side;
    out.par_chunks_mut(w * BAND).enumerate().for_each(|(band, out)| {
        if haste::unwanted() {
            return;
        }
        let top = (band * BAND) as isize - reach;
        let rows = out.len() / w + 2 * reach as usize;
        // For each row, what is before each place. Sums run over and begin
        // again, which does not matter to what is between two of them.
        let mut sums = vec![[0u32; 5]; rows * (long + 1)];
        for (r, sums) in sums.chunks_mut(long + 1).enumerate() {
            let y = (top + r as isize).clamp(0, h as isize - 1) as usize;
            let row: Vec<[u32; 5]> = from[y * w..(y + 1) * w].iter().map(counted).collect();
            let mut sum = [0u32; 5];
            for x in 0..long {
                let v = row[x.saturating_sub(side).min(w - 1)];
                (0..5).for_each(|c| sum[c] = sum[c].wrapping_add(v[c]));
                sums[x + 1] = sum;
            }
        }
        let mut all = vec![[0.0f32; 5]; w];
        for (r, out) in out.chunks_mut(w).enumerate() {
            all.fill([0.0; 5]);
            for (dy, a, b) in &spans {
                let row = &sums[(r as isize + reach + dy) as usize * (long + 1)..][..long + 1];
                let whole = |v: f32| ((side as f32 + v).floor() as usize, v - v.floor());
                let ((i, fa), (j, fb)) = (whole(*a), whole(*b));
                let (starts, ends) = (&row[i..i + w + 1], &row[j..j + w + 1]);
                for (x, all) in all.iter_mut().enumerate() {
                    for c in 0..5 {
                        let (s, e) = (starts[x][c], ends[x][c]);
                        let before = starts[x + 1][c].wrapping_sub(s) as f32;
                        let after = ends[x + 1][c].wrapping_sub(e) as f32;
                        all[c] += e.wrapping_sub(s) as f32 + after * fb - before * fa;
                    }
                }
            }
            for (o, v) in out.iter_mut().zip(&all) {
                let alpha = (v[4] / size).clamp(0.0, 65535.0);
                let share = if v[3] > 0.0 { alpha / v[3] } else { 0.0 };
                let c = |i: usize| (v[i] * share).clamp(0.0, alpha) + 0.5;
                *o = [c(0) as u16, c(1) as u16, c(2) as u16, (alpha + 0.5) as u16];
                o[3] = o[3].max(o[0]).max(o[1]).max(o[2]);
            }
        }
    });
    block.px = out;
}

// -------------------------------------------------------------- medians

/// How many of each number there are in a window, and the one in the middle.
struct Counts {
    each: Vec<u16>,
    by_256: [u32; 256],
    all: u32,
}

impl Counts {
    fn new() -> Counts {
        Counts { each: vec![0; 65536], by_256: [0; 256], all: 0 }
    }

    fn clear(&mut self) {
        self.each.fill(0);
        self.by_256 = [0; 256];
        self.all = 0;
    }

    #[inline]
    fn add(&mut self, v: u16) {
        self.each[v as usize] += 1;
        self.by_256[(v >> 8) as usize] += 1;
        self.all += 1;
    }

    #[inline]
    fn drop(&mut self, v: u16) {
        self.each[v as usize] -= 1;
        self.by_256[(v >> 8) as usize] -= 1;
        self.all -= 1;
    }

    /// The middle one, or the lower of two.
    fn middle(&self) -> u16 {
        let mut left = self.all.saturating_sub(1) / 2;
        let mut block = 0;
        while block < 255 && left >= self.by_256[block] {
            left -= self.by_256[block];
            block += 1;
        }
        let base = block << 8;
        for (i, n) in self.each[base..base + 256].iter().enumerate() {
            if left < *n as u32 {
                return (base + i) as u16;
            }
            left -= *n as u32;
        }
        0
    }
}

/// Each channel's middle value within so many pixels. Clear pixels have no
/// say about the colour.
pub fn median(block: &mut Dense, radius: i32) {
    let (w, h) = (block.w, block.h);
    if w <= 0 || h <= 0 || radius < 1 {
        return;
    }
    let from = std::mem::take(&mut block.px);
    let straight: Vec<Px> = from
        .par_iter()
        .map(|p| match p[3] {
            0 | 65535 => *p,
            a => std::array::from_fn(|c| if c == 3 { a } else { ((p[c] as u32 * 65535 + a as u32 / 2) / a as u32).min(65535) as u16 }),
        })
        .collect();
    let spread = |dy: i32| (((radius as f32 + 0.5).powi(2) - (dy * dy) as f32).max(0.0).sqrt()) as i32;
    let spans: Vec<(i32, i32)> = (-radius..=radius).map(|dy| (dy, spread(dy))).collect();
    let mut out = vec![PX_ZERO; from.len()];
    let fresh = || [(); 4].map(|_| Counts::new());
    out.par_chunks_mut(w as usize).enumerate().for_each_init(fresh, |counts, (y, row)| {
        if haste::unwanted() {
            return;
        }
        counts.iter_mut().for_each(|c| c.clear());
        let at = |x: i32, dy: i32| straight[((y as i32 + dy).clamp(0, h - 1) * w + x.clamp(0, w - 1)) as usize];
        let add = |counts: &mut [Counts; 4], p: Px| {
            counts[3].add(p[3]);
            if p[3] > 0 {
                (0..3).for_each(|c| counts[c].add(p[c]));
            }
        };
        for (dy, wide) in &spans {
            (-wide..=*wide).for_each(|x| add(counts, at(x, *dy)));
        }
        for (x, o) in row.iter_mut().enumerate() {
            let alpha = counts[3].middle();
            if alpha > 0 {
                *o = premultiplied([0, 1, 2].map(|c| counts[c].middle() as f32 / 65535.0), alpha);
            }
            for (dy, wide) in &spans {
                let gone = at(x as i32 - wide, *dy);
                counts[3].drop(gone[3]);
                if gone[3] > 0 {
                    (0..3).for_each(|c| counts[c].drop(gone[c]));
                }
                add(counts, at(x as i32 + wide + 1, *dy));
            }
        }
    });
    block.px = out;
}

// ------------------------------------------------------------ high pass

/// How each colour differs from those round it, about a middle grey.
pub fn high_pass(block: &mut Dense, radius: f32) {
    let mut soft = block.px.clone();
    gaussian(&mut soft, block.w as usize, block.h as usize, radius);
    block.px.par_iter_mut().zip(&soft).filter(|(p, _)| p[3] > 0).for_each(|(p, b)| {
        let of = |p: &Px, c: usize| p[c] as f32 / p[3].max(1) as f32;
        *p = premultiplied([0, 1, 2].map(|c| 0.5 + of(p, c) - of(b, c)), p[3]);
    });
}

// --------------------------------------------------------------- clouds

/// A number from 0 to 1 for each place: lumps of `size` pixels, and in them
/// smaller ones, which count for the more the higher `detail` is.
pub fn cloud(x: f32, y: f32, size: f32, detail: f32, seed: u32) -> f32 {
    let (mut sum, mut most, mut weight) = (0.0, 0.0, 1.0);
    let mut size = size.max(1.0);
    for octave in 0..12 {
        sum += weight * slopes(x / size, y / size, seed.wrapping_add(octave * 7919));
        most += weight * weight;
        weight *= detail.clamp(0.0, 1.0);
        size /= 2.0;
        if size < 1.5 || weight < 0.01 {
            break;
        }
    }
    (0.5 + sum / most.sqrt() * 0.95).clamp(0.0, 1.0)
}

/// Perlin's noise: a slope of its own at each whole place, and smooth between.
fn slopes(x: f32, y: f32, seed: u32) -> f32 {
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let at = |i: i32, j: i32| {
        let mut n = (x0 as i32 + i) as u32;
        n = n.wrapping_mul(0x9E37_79B1) ^ ((y0 as i32 + j) as u32).wrapping_mul(0x85EB_CA77) ^ seed.wrapping_mul(0xC2B2_AE3D);
        n = (n ^ n >> 15).wrapping_mul(0x2C1B_3C6D);
        n = (n ^ n >> 12).wrapping_mul(0x297A_2D39);
        let (s, c) = ((n ^ n >> 15) as f32 / u32::MAX as f32 * TAU).sin_cos();
        c * (fx - i as f32) + s * (fy - j as f32)
    };
    let ease = |t: f32| t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
    let (u, v) = (ease(fx), ease(fy));
    let top = at(0, 0) * (1.0 - u) + at(1, 0) * u;
    let low = at(0, 1) * (1.0 - u) + at(1, 1) * u;
    top * (1.0 - v) + low * v
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: Px = [65535; 4];

    /// A block that is clear but for some white pixels.
    fn dots(w: i32, h: i32, at: &[(i32, i32)]) -> Dense {
        let mut px = vec![PX_ZERO; (w * h) as usize];
        at.iter().for_each(|(x, y)| px[(y * w + x) as usize] = WHITE);
        Dense { w, h, px }
    }

    fn total(d: &Dense) -> f32 {
        d.px.iter().map(|p| p[3] as f32).sum::<f32>() / 65535.0
    }

    fn sound(d: &Dense) -> bool {
        d.px.iter().all(|p| p[3] >= p[0] && p[3] >= p[1] && p[3] >= p[2])
    }

    #[test]
    fn a_dot_in_motion_is_a_line() {
        for (degrees, way) in [(0.0, (1, 0)), (90.0, (0, -1)), (45.0, (1, -1)), (-45.0, (1, 1)), (180.0, (1, 0))] {
            let mut d = dots(61, 61, &[(30, 30)]);
            motion(&mut d, [0; 2], 15.0, f32::to_radians(degrees));
            assert!((total(&d) - 1.0).abs() < 0.01, "{degrees} {}", total(&d));
            // As long as was asked for, and no further off than a pixel.
            let on = (0..61 * 61).filter(|i| d.px[*i as usize][3] > 0).map(|i| ((i % 61 - 30) as f32, (i / 61 - 30) as f32));
            for (x, y) in on {
                let (along, off) = ((x * way.0 as f32 + y * way.1 as f32), (x * way.1 as f32 - y * way.0 as f32).abs());
                assert!(along.abs() / (way.0 as f32).hypot(way.1 as f32) <= 8.8 && off <= 1.5, "{degrees} {x} {y}");
            }
            let at = |n: i32| d.px[((30 + way.1 * n) * 61 + 30 + way.0 * n) as usize][3];
            assert!(at(4) > 4000 && at(-4) > 4000 && at(4) == at(-4), "{degrees}");
        }
        // A flat block stays flat right to its edges, and a pixel or less is
        // nothing at all.
        let mut d = Dense { w: 40, h: 20, px: vec![[9000, 500, 77, 30000]; 800] };
        motion(&mut d, [0; 2], 31.0, 0.7);
        assert!(d.px.iter().all(|p| *p == [9000, 500, 77, 30000]));
        let mut d = dots(9, 9, &[(4, 4)]);
        motion(&mut d, [0; 2], 1.0, 0.7);
        assert_eq!(d.px[40], WHITE);
    }

    #[test]
    fn spinning_goes_round_and_zooming_goes_out() {
        for zoom in [false, true] {
            let mut d = dots(201, 201, &[(160, 100), (160, 101), (161, 100), (161, 101)]);
            radial(&mut d, [100.5, 100.5], 0.5, zoom);
            assert!(sound(&d));
            let (mut near, mut far, mut wide) = (f32::MAX, 0f32, 0f32);
            for i in (0..201 * 201).filter(|i| d.px[*i as usize][3] > 200) {
                let (x, y) = ((i % 201 - 100) as f32, (i / 201 - 100) as f32);
                (near, far) = (near.min(x.hypot(y)), far.max(x.hypot(y)));
                wide = wide.max(y.atan2(x).abs());
            }
            if zoom {
                assert!(near < 52.0 && far > 70.0 && wide < 0.06, "{near} {far} {wide}");
            } else {
                assert!(near > 57.0 && far < 64.0 && (wide - 0.25).abs() < 0.06, "{near} {far} {wide}");
            }
            // The middle itself stays as it was.
            let mut d = dots(201, 201, &[(100, 100)]);
            radial(&mut d, [100.5, 100.5], 0.5, zoom);
            assert!(d.px[100 * 201 + 100][3] > 30000, "{:?}", d.px[100 * 201 + 100]);
        }
        let mut d = Dense { w: 40, h: 20, px: vec![[9000, 500, 77, 30000]; 800] };
        radial(&mut d, [3.0, 50.0], 1.0, false);
        assert!(d.px.iter().all(|p| *p == [9000, 500, 77, 30000]));
    }

    #[test]
    fn a_lens_shows_its_opening() {
        for (blades, area) in [(0, PI * 100.0), (6, 259.8), (4, 200.0)] {
            let mut d = dots(41, 41, &[(20, 20)]);
            lens(&mut d, Opening { radius: 10.0, blades, turn: 0.0 }, 0.0);
            assert!((total(&d) - 1.0).abs() < 0.03 && sound(&d), "{blades} {}", total(&d));
            let on = d.px.iter().map(|p| p[3]).max().unwrap() as f32;
            assert!((65535.0 / on - area).abs() < area * 0.03, "{blades} {}", 65535.0 / on);
            // As wide as it is high, to within what the sides take.
            let at = |x: i32, y: i32| d.px[(y * 41 + x) as usize][3];
            assert!(at(20, 20) > 0 && at(20, 32) == 0 && at(32, 20) == 0 && at(28, 28) == 0);
            assert_eq!(at(12, 17), at(28, 17));
        }
        // Flat stays flat, and lights spread more with a glow.
        let flat = Dense { w: 50, h: 90, px: vec![[9000, 500, 77, 30000]; 4500] };
        let mut d = Dense { px: flat.px.clone(), ..flat };
        lens(&mut d, Opening { radius: 7.3, blades: 5, turn: 0.4 }, 0.5);
        assert!(d.px.iter().all(|p| p.iter().zip([9000u16, 500, 77, 30000]).all(|(a, b)| a.abs_diff(b) <= 1)));
        let shown = |glow: f32| {
            let mut d = Dense { w: 41, h: 41, px: vec![[3000, 3000, 3000, 65535]; 1681] };
            d.px[20 * 41 + 20] = WHITE;
            lens(&mut d, Opening { radius: 5.0, blades: 0, turn: 0.0 }, glow);
            assert!(d.px.iter().all(|p| p[3] == 65535));
            d.px[20 * 41 + 23][0]
        };
        assert!(shown(1.0) > shown(0.0) * 3, "{} {}", shown(1.0), shown(0.0));
    }

    #[test]
    fn medians_take_out_specks_and_keep_edges() {
        let (w, h) = (60, 40);
        let side = |x: i32| if x < 30 { [60000, 10000, 20000, 65535] } else { [500, 40000, 7000, 65535] };
        let plain: Vec<Px> = (0..w * h).map(|i| side(i % w)).collect();
        let mut d = Dense { w, h, px: plain.clone() };
        for (x, y) in [(5, 5), (20, 30), (40, 12), (0, 0), (59, 39), (29, 20)] {
            d.px[(y * w + x) as usize] = WHITE;
        }
        median(&mut d, 3);
        assert!(d.px == plain);
        // As the plain way of doing it says, see-through pixels and all.
        let mut seed = 5u32;
        let mut any = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as u16
        };
        let px: Vec<Px> = (0..w * h)
            .map(|i| {
                let a = if i % 7 == 0 { 0 } else { 65535 };
                [any().min(a), any().min(a), any().min(a), a]
            })
            .collect();
        let mut d = Dense { w, h, px: px.clone() };
        median(&mut d, 4);
        for (x, y) in [(0, 0), (30, 20), (59, 7), (12, 39)] {
            let mut near = Vec::new();
            for dy in -4..=4i32 {
                for dx in -4..=4i32 {
                    if ((dx * dx + dy * dy) as f32) <= 4.5 * 4.5 {
                        near.push(px[((y + dy).clamp(0, h - 1) * w + (x + dx).clamp(0, w - 1)) as usize]);
                    }
                }
            }
            near.retain(|p| p[3] > 0);
            for c in 0..3 {
                let mut all: Vec<u16> = near.iter().map(|p| p[c]).collect();
                all.sort_unstable();
                assert!(d.px[(y * w + x) as usize][c].abs_diff(all[(all.len() - 1) / 2]) <= 1, "{x} {y} {c}");
            }
        }
    }

    #[test]
    fn high_pass_is_grey_where_nothing_changes() {
        let mut d = Dense { w: 80, h: 20, px: (0..1600).map(|i| if i % 80 < 40 { [20000, 20000, 20000, 65535] } else { WHITE }).collect() };
        d.px[0] = PX_ZERO;
        high_pass(&mut d, 3.0);
        let at = |x: usize| d.px[10 * 80 + x];
        assert!(at(5)[0].abs_diff(32768) < 20 && at(75)[0].abs_diff(32768) < 20);
        assert!(at(39)[0] < 25000 && at(40)[0] > 40000);
        assert_eq!(d.px[0], PX_ZERO);
    }

    #[test]
    fn clouds_reach_both_ends_and_change_slowly() {
        for (size, detail) in [(20.0, 0.5), (100.0, 0.7), (40.0, 0.0)] {
            let all: Vec<f32> = (0..400 * 400).map(|i| cloud((i % 400) as f32, (i / 400) as f32, size, detail, 3)).collect();
            let mean = all.iter().sum::<f32>() / all.len() as f32;
            let (low, high) = all.iter().fold((1f32, 0f32), |(a, b), v| (a.min(*v), b.max(*v)));
            assert!((mean - 0.5).abs() < 0.08 && low < 0.15 && high > 0.85, "{size} {detail}: {low} {mean} {high}");
            let most = all.windows(2).enumerate().filter(|(i, _)| i % 400 != 399).map(|(_, v)| (v[0] - v[1]).abs()).fold(0.0, f32::max);
            assert!(most < 0.25, "{size} {detail}: {most}");
        }
        assert_ne!(cloud(5.5, 7.0, 30.0, 0.5, 1), cloud(5.5, 7.0, 30.0, 0.5, 2));
    }
}
