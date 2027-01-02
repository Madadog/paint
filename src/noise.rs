//! Taking away what is no part of the picture: the grain of a photograph,
//! and the paper of a scanned page.
//!
//! Both work on a dense block of premultiplied pixels, whose edge pixels
//! stand for everything beyond them.

use crate::color::{Px, linear_to_srgb, srgb_to_linear};
use crate::filters::{luma, premultiplied};
use crate::haste;
use crate::resample::Dense;
use rayon::prelude::*;

/// Patches this far to each side are compared, with those round about up to
/// so many pixels away.
const PATCH: usize = 2;
const SEARCH: i32 = 6;
const PAD: usize = PATCH + SEARCH as usize;
/// How far off anything can be that counts for a pixel.
pub const REACH: i32 = PAD as i32;
/// Rows done at a time.
const BAND: usize = 32;

/// Have `f` see numbers that go by how light things look, also those of an
/// image whose numbers are amounts of light.
pub fn as_seen(block: &mut Dense, linear: bool, f: impl FnOnce(&mut Dense)) {
    if !linear {
        return f(block);
    }
    let change = |block: &mut Dense, by: fn(f32) -> f32| {
        block.px.par_iter_mut().filter(|p| p[3] > 0).for_each(|p| *p = premultiplied(straight(p).map(by), p[3]));
    };
    change(block, linear_to_srgb);
    f(block);
    change(block, srgb_to_linear);
}

fn straight(p: &Px) -> [f32; 3] {
    let a = p[3].max(1) as f32;
    [p[0] as f32 / a, p[1] as f32 / a, p[2] as f32 / a]
}

/// A plane of numbers with its edges carried on outwards.
struct Plane {
    wide: usize,
    v: Vec<f32>,
}

impl Plane {
    fn new(block: &Dense, f: impl Fn(&Px) -> f32 + Sync) -> Plane {
        let (w, h) = (block.w as usize, block.h as usize);
        let wide = w + 2 * PAD;
        let mut v = vec![0.0; wide * (h + 2 * PAD)];
        v.par_chunks_mut(wide).enumerate().for_each(|(y, row)| {
            let y = y.saturating_sub(PAD).min(h - 1);
            let from = &block.px[y * w..(y + 1) * w];
            for (x, v) in row.iter_mut().enumerate() {
                *v = f(&from[x.saturating_sub(PAD).min(w - 1)]);
            }
        });
        Plane { wide, v }
    }

    /// A row from so far left of the picture, both counted from its padding.
    fn row(&self, x: usize, y: usize, len: usize) -> &[f32] {
        &self.v[y * self.wide + x..][..len]
    }

    /// How strong the grain is: how much there is in the calmer squares of
    /// the picture once whatever changes evenly over them is taken away.
    /// That also tells of grain that saving has smeared.
    fn grain(&self, alpha: &Plane, w: usize, h: usize) -> f32 {
        const SIDE: usize = 8;
        let (across, down) = (w / SIDE, h / SIDE);
        let step = (across * down / 20_000).max(1);
        // How far each place in a square is from its middle, and the sum of
        // that squared.
        let from_middle = |i: usize| i as f32 - (SIDE - 1) as f32 / 2.0;
        let spread: f32 = (0..SIDE).map(|i| from_middle(i).powi(2)).sum::<f32>() * SIDE as f32;
        let mut all: Vec<f32> = (0..across * down)
            .into_par_iter()
            .step_by(step)
            .filter_map(|i| {
                let (x0, y0) = (i % across * SIDE + PAD, i / across * SIDE + PAD);
                let (mut sum, mut squares, mut right, mut low) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
                for y in 0..SIDE {
                    if alpha.row(x0, y0 + y, SIDE).iter().any(|a| *a <= 0.0) {
                        return None;
                    }
                    for (x, v) in self.row(x0, y0 + y, SIDE).iter().enumerate() {
                        sum += v;
                        squares += v * v;
                        right += v * from_middle(x);
                        low += v * from_middle(y);
                    }
                }
                let n = (SIDE * SIDE) as f32;
                let left = squares - sum * sum / n - (right * right + low * low) / spread;
                Some((left.max(0.0) / (n - 3.0)).sqrt())
            })
            .collect();
        if all.is_empty() {
            return 0.0;
        }
        let calmer = all.len() / 4;
        *all.select_nth_unstable_by(calmer, f32::total_cmp).1
    }
}

/// Sums over a patch for a row of `len`, from rows that begin a patch's
/// reach further left.
fn across(from: &[f32], to: &mut [f32]) {
    let n = to.len();
    let [a, b, c, d, e] = [0, 1, 2, 3, 4].map(|k| &from[k..][..n]);
    for (x, t) in to.iter_mut().enumerate() {
        *t = a[x] + b[x] + c[x] + d[x] + e[x];
    }
}

/// Take the grain out: each pixel becomes the mean of those round it whose
/// surroundings look the same but for grain as strong as is there, or so
/// many times that: for how light it is, and for its colour, where grain is
/// seen less and can go further.
pub fn calm(block: &mut Dense, light: f32, colour: f32) {
    let (w, h) = (block.w.max(0) as usize, block.h.max(0) as usize);
    if w == 0 || h == 0 {
        return;
    }
    let alpha = Plane::new(block, |p| p[3] as f32 / 65535.0);
    let y = Plane::new(block, |p| luma(straight(p)));
    let b = Plane::new(block, |p| straight(p)[2] - luma(straight(p)));
    let r = Plane::new(block, |p| straight(p)[0] - luma(straight(p)));
    // Half a step of a file of 8 bits is there in any case.
    let floor = 0.002f32;
    let grain_light = y.grain(&alpha, w, h).max(floor);
    let grain_colour = b.grain(&alpha, w, h).hypot(r.grain(&alpha, w, h)).max(floor);
    // What two patches that are the same differ by, summed.
    const PIXELS: f32 = ((2 * PATCH + 1) * (2 * PATCH + 1)) as f32;
    let alike = |grain: f32, times: f32| 2.0 * PIXELS * (grain * times.max(0.0)).powi(2);
    let (of_light, of_colour) = (alike(grain_light, light), alike(grain_colour, colour));
    let offsets: Vec<(i32, i32)> = (-SEARCH..=SEARCH)
        .flat_map(|dy| (-SEARCH..=SEARCH).map(move |dx| (dx, dy)))
        .filter(|(dx, dy)| (*dx, *dy) != (0, 0) && dx * dx + dy * dy <= SEARCH * SEARCH + 2)
        .collect();
    block.px.par_chunks_mut(w * BAND).enumerate().for_each(|(band, out)| {
        if haste::unwanted() {
            return;
        }
        let (top, rows) = (band * BAND + PAD, out.len() / w);
        let (reach, tall) = (w + 2 * PATCH, rows + 2 * PATCH);
        let mut diff = [vec![0.0f32; reach], vec![0.0f32; reach]];
        let mut sums = [vec![0.0f32; w * tall], vec![0.0f32; w * tall]];
        // Of the light and its weight, and the two of colour and theirs.
        let mut mean = [(); 5].map(|_| vec![0.0f32; w * rows]);
        for (dx, dy) in &offsets {
            let (left, over) = ((PAD as i32 + dx) as usize, |y: usize| (y as i32 + dy) as usize);
            for row in 0..tall {
                let at = top + row - PATCH;
                let here = [&y, &b, &r, &alpha].map(|p| p.row(PAD - PATCH, at, reach));
                let there = [&y, &b, &r, &alpha].map(|p| p.row(left - PATCH, over(at), reach));
                // Each as a slice of its own, and all as long: then several
                // are worked out at a time.
                let ([y0, b0, r0, a0], [y1, b1, r1, a1]) = (here.map(|s| &s[..reach]), there.map(|s| &s[..reach]));
                let [light, colour] = &mut diff;
                let (to_light, to_colour) = (&mut light[..reach], &mut colour[..reach]);
                for x in 0..reach {
                    let both = a0[x] * a1[x];
                    let (y, b, r) = (y0[x] - y1[x], b0[x] - b1[x], r0[x] - r1[x]);
                    to_light[x] = y * y * both;
                    to_colour[x] = (b * b + r * r) * both;
                }
                let [a, c] = &mut sums;
                across(light, &mut a[row * w..][..w]);
                across(colour, &mut c[row * w..][..w]);
            }
            for row in 0..rows {
                let [there_y, there_b, there_r, there_a] = [&y, &b, &r, &alpha].map(|p| &p.row(left, over(top + row), w)[..w]);
                let [[a0, a1, a2, a3, a4], [c0, c1, c2, c3, c4]] =
                    [&sums[0], &sums[1]].map(|s| [0, 1, 2, 3, 4].map(|k| &s[(row + k) * w..][..w]));
                let [l, lw, cb, cr, cw] = &mut mean;
                let [l, lw, cb, cr, cw] = [l, lw, cb, cr, cw].map(|m| &mut m[row * w..][..w]);
                for x in 0..w {
                    let by_light = a0[x] + a1[x] + a2[x] + a3[x] + a4[x];
                    let by_colour = c0[x] + c1[x] + c2[x] + c3[x] + c4[x];
                    // All of it up to what grain makes, none past twice that.
                    let weight = |off: f32| (2.0 - off).clamp(0.0, 1.0) * there_a[x];
                    let (off_light, off_colour) = (by_light / (of_light + 1e-12), by_colour / (of_colour + 1e-12));
                    let by = weight(off_light + 0.5 * (by_colour / (of_colour + of_light + 1e-12)));
                    l[x] += there_y[x] * by;
                    lw[x] += by;
                    let by = weight(off_colour + 0.25 * (by_light / (of_colour + of_light + 1e-12)));
                    cb[x] += there_b[x] * by;
                    cr[x] += there_r[x] * by;
                    cw[x] += by;
                }
            }
        }
        for (i, p) in out.iter_mut().enumerate().filter(|(_, p)| p[3] > 0) {
            let (row, x) = (top + i / w, i % w + PAD);
            let own = [&y, &b, &r].map(|p| p.v[row * p.wide + x]);
            let light = (own[0] + mean[0][i]) / (1.0 + mean[1][i]);
            let (b, r) = ((own[1] + mean[2][i]) / (1.0 + mean[4][i]), (own[2] + mean[3][i]) / (1.0 + mean[4][i]));
            let (red, blue) = (light + r, light + b);
            // Green from what luma leaves for it.
            let green = (light - luma([red, 0.0, blue])) / luma([0.0, 1.0, 0.0]);
            *p = premultiplied([red, green, blue], p[3]);
        }
    });
}

/// How a scanned page is cleaned.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Scan {
    /// From 0 to 1: how far up from black all is black, and how far down
    /// from the paper all is white.
    pub lines: f32,
    pub paper: f32,
    /// The paper is taken away, and what is on it stays.
    pub clear: bool,
}

impl Default for Scan {
    fn default() -> Self {
        Self { lines: 0.2, paper: 0.15, clear: false }
    }
}

/// The colour of the paper all over a page, which shadows and a fold make
/// uneven: for a grid of cells of so many pixels each way.
struct Paper {
    cell: usize,
    across: usize,
    down: usize,
    colours: Vec<[f32; 3]>,
}

impl Paper {
    fn of(block: &Dense) -> Option<Paper> {
        let (w, h) = (block.w.max(0) as usize, block.h.max(0) as usize);
        let cell = (w.max(h) / 64).max(8);
        let (across, down) = (w.div_ceil(cell), h.div_ceil(cell));
        // In each cell, the mean of the lightest third but for the very
        // lightest.
        let lightest = |i: usize| {
            let (x0, y0) = (i % across * cell, i / across * cell);
            let mut px: Vec<[f32; 3]> = (y0..(y0 + cell).min(h))
                .flat_map(|y| block.px[y * w + x0..y * w + (x0 + cell).min(w)].iter())
                .filter(|p| p[3] > 32768)
                .map(straight)
                .collect();
            if px.is_empty() {
                return None;
            }
            px.sort_unstable_by(|a, b| luma(*b).total_cmp(&luma(*a)));
            let part = &px[px.len() / 50..(px.len() / 3).max(px.len() / 50 + 1)];
            let sum = part.iter().fold([0.0; 3], |s, p| [s[0] + p[0], s[1] + p[1], s[2] + p[2]]);
            Some(sum.map(|v| v / part.len() as f32))
        };
        let cells: Vec<Option<[f32; 3]>> = (0..across * down).into_par_iter().map(lightest).collect();
        let mut lights: Vec<[f32; 3]> = cells.iter().flatten().copied().collect();
        if lights.is_empty() {
            return None;
        }
        lights.sort_unstable_by(|a, b| luma(*a).total_cmp(&luma(*b)));
        // What most of the page is like, for where it is all drawn over.
        let usual = lights[lights.len() * 3 / 4];
        let near = |x: usize, y: usize, by: usize| {
            let (xs, ys) = (x.saturating_sub(by)..(x + by + 1).min(across), y.saturating_sub(by)..(y + by + 1).min(down));
            ys.flat_map(move |y| xs.clone().map(move |x| y * across + x))
        };
        let places = || (0..across * down).map(|i| (i % across, i / across));
        // The lightest near by, as a cell may hold mostly ink; then evened.
        let found: Vec<[f32; 3]> = places()
            .map(|(x, y)| {
                let best = near(x, y, 2).filter_map(|i| cells[i]).max_by(|a, b| luma(*a).total_cmp(&luma(*b)));
                best.filter(|c| luma(*c) > luma(usual) * 0.5).unwrap_or(usual).map(|v| v.max(0.05))
            })
            .collect();
        let colours = places()
            .map(|(x, y)| {
                let (sum, n) = near(x, y, 2).fold(([0.0; 3], 0.0), |(s, n), i| {
                    let c = found[i];
                    ([s[0] + c[0], s[1] + c[1], s[2] + c[2]], n + 1.0)
                });
                sum.map(|v| v / n)
            })
            .collect();
        Some(Paper { cell, across, down, colours })
    }

    fn at(&self, x: usize, y: usize) -> [f32; 3] {
        let place = |v: usize, most: usize| {
            let v = ((v as f32 + 0.5) / self.cell as f32 - 0.5).clamp(0.0, (most - 1) as f32);
            let i = (v as usize).min(most.saturating_sub(2));
            (i, (i + 1).min(most - 1), v - i as f32)
        };
        let ((x0, x1, tx), (y0, y1, ty)) = (place(x, self.across), place(y, self.down));
        let c = |x: usize, y: usize| self.colours[y * self.across + x];
        let (a, b, d, e) = (c(x0, y0), c(x1, y0), c(x0, y1), c(x1, y1));
        std::array::from_fn(|k| (a[k] + (b[k] - a[k]) * tx) * (1.0 - ty) + (d[k] + (e[k] - d[k]) * tx) * ty)
    }
}

/// Make the paper of a scanned or photographed page an even white, or take
/// it away, and what is drawn on it dark.
pub fn clean(block: &mut Dense, how: Scan) {
    let Some(paper) = Paper::of(block) else { return };
    let (black, white) = (how.lines.clamp(0.0, 0.9), 1.0 - how.paper.clamp(0.0, 0.9));
    let span = (white - black).max(0.02);
    block.px.par_chunks_mut(block.w as usize).enumerate().for_each(|(y, row)| {
        for (x, p) in row.iter_mut().enumerate().filter(|(_, p)| p[3] > 0) {
            let (own, blank) = (straight(p), paper.at(x, y));
            let rgb: [f32; 3] = std::array::from_fn(|c| ((own[c] / blank[c] - black) / span).clamp(0.0, 1.0));
            if !how.clear {
                *p = premultiplied(rgb, p[3]);
                continue;
            }
            // As much as it takes of some colour to look the same on white.
            let cover = 1.0 - rgb[0].min(rgb[1]).min(rgb[2]);
            let alpha = (p[3] as f32 * cover + 0.5) as u16;
            *p = premultiplied(rgb.map(|v| if cover > 0.0 { (v - 1.0 + cover) / cover } else { 0.0 }), alpha);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(w: i32, h: i32, f: impl Fn(i32, i32) -> ([f32; 3], f32)) -> Dense {
        let px = (0..w * h).map(|i| f(i % w, i / w)).map(|(rgb, a)| premultiplied(rgb, (a * 65535.0) as u16)).collect();
        Dense { w, h, px }
    }

    /// The same grain every time: about so strong, never more than twice.
    fn grain(x: i32, y: i32, c: i32) -> f32 {
        let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77) ^ (c as u32).wrapping_mul(0xC2B2_AE3D);
        h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
        h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
        h ^= h >> 15;
        let (a, b) = ((h & 0xFFFF) as f32 / 65535.0, (h >> 16) as f32 / 65535.0);
        (a + b - 1.0) * 2.45
    }

    /// The root of the mean square that one differs by from what it should be.
    fn off(b: &Dense, want: impl Fn(i32, i32) -> [f32; 3], within: impl Fn(i32, i32) -> bool) -> f32 {
        let places: Vec<(i32, i32)> = (0..b.w * b.h).map(|i| (i % b.w, i / b.w)).filter(|(x, y)| within(*x, *y)).collect();
        let sum: f32 = places
            .iter()
            .map(|(x, y)| {
                let (got, want) = (straight(&b.px[(y * b.w + x) as usize]), want(*x, *y));
                (0..3).map(|c| (got[c] - want[c]).powi(2)).sum::<f32>() / 3.0
            })
            .sum();
        (sum / places.len() as f32).sqrt()
    }

    #[test]
    fn grain_goes_and_edges_stay() {
        // Two flat colours with a sharp edge between, one of them clear below.
        let plain = |x: i32, _: i32| if x < 50 { [0.3, 0.4, 0.5] } else { [0.7, 0.5, 0.35] };
        let noisy = block(100, 80, |x, y| {
            let p = plain(x, y);
            ([0, 1, 2].map(|c| p[c] + 0.03 * grain(x, y, c as i32)), if y > 70 && x > 50 { 0.0 } else { 1.0 })
        });
        let seen = |x: i32, y: i32| !(y > 70 && x > 50);
        let before = off(&noisy, plain, seen);
        assert!((0.025..0.035).contains(&before), "{before}");
        let mut done = Dense { w: 100, h: 80, px: noisy.px.clone() };
        calm(&mut done, 1.0, 1.0);
        let after = off(&done, plain, seen);
        assert!(after < before * 0.4, "{before} {after}");
        let edge = off(&done, plain, |x, y| (48..52).contains(&x) && y < 70);
        assert!(edge < before * 0.7, "{before} {edge}");
        assert!(done.px.iter().zip(&noisy.px).all(|(a, b)| a[3] == b[3]));
        // Nothing asked, nothing done, but for rounding.
        let mut same = Dense { w: 100, h: 80, px: noisy.px.clone() };
        calm(&mut same, 0.0, 0.0);
        assert!(same.px.iter().zip(&noisy.px).all(|(a, b)| (0..3).all(|c| a[c].abs_diff(b[c]) < 40)));
        // A clean picture stays, lines one pixel wide included.
        let lines = |x: i32, y: i32| if x == 20 || y == 30 { [0.1; 3] } else { [0.9; 3] };
        let mut clean = block(60, 60, |x, y| (lines(x, y), 1.0));
        calm(&mut clean, 1.0, 1.0);
        assert!(off(&clean, lines, |_, _| true) < 0.004);
        calm(&mut Dense { w: 0, h: 0, px: Vec::new() }, 1.0, 1.0);
        calm(&mut block(1, 2, |_, _| ([0.5; 3], 1.0)), 1.0, 1.0);
    }

    #[test]
    fn a_page_comes_out_white_however_it_was_lit() {
        // Yellowish paper that gets darker to one side, a thick black bar,
        // thin lines and a red mark.
        let ink = |x: i32, y: i32| {
            if (100..140).contains(&x) && (100..160).contains(&y) || y % 40 == 20 {
                Some([0.05; 3])
            } else if (200..210).contains(&x) && (50..56).contains(&y) {
                Some([0.8, 0.1, 0.1])
            } else {
                None
            }
        };
        let page = |x: i32, y: i32| {
            let light = 1.0 - 0.5 * x as f32 / 300.0;
            (
                [0.95, 0.9, 0.75]
                    .iter()
                    .zip(ink(x, y).unwrap_or([1.0; 3]))
                    .map(|(p, i)| p * i * light)
                    .collect::<Vec<_>>()
                    .try_into()
                    .unwrap(),
                1.0,
            )
        };
        let mut b = block(300, 240, page);
        clean(&mut b, Scan::default());
        let at = |b: &Dense, x: i32, y: i32| b.px[(y * 300 + x) as usize];
        for (x, y) in [(5, 5), (150, 90), (290, 200), (290, 5), (96, 130)] {
            assert_eq!(at(&b, x, y), [65535; 4], "{x} {y}");
        }
        for (x, y) in [(5, 20), (290, 60), (120, 130)] {
            assert_eq!(at(&b, x, y), [0, 0, 0, 65535], "{x} {y}");
        }
        let red = at(&b, 205, 53);
        assert!(red[0] > 40000 && red[1] < 3000, "{red:?}");
        let mut b = block(300, 240, page);
        clean(&mut b, Scan { clear: true, ..Scan::default() });
        assert_eq!((at(&b, 5, 5)[3], at(&b, 5, 20)), (0, [0, 0, 0, 65535]));
        // And the same where the numbers are amounts of light.
        let (mut a, mut b) = (block(300, 240, page), block(300, 240, |x, y| (page(x, y).0.map(srgb_to_linear), 1.0)));
        clean(&mut a, Scan::default());
        as_seen(&mut b, true, |b| clean(b, Scan::default()));
        let same = |a: &Px, b: &Px| straight(a).iter().zip(straight(b)).all(|(a, b)| (a - linear_to_srgb(b)).abs() < 0.01);
        assert!(a.px.iter().zip(&b.px).all(|(a, b)| same(a, b)));
        clean(&mut Dense { w: 0, h: 0, px: Vec::new() }, Scan::default());
        clean(&mut block(3, 3, |_, _| ([0.5; 3], 0.0)), Scan::default());
    }
}
