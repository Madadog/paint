//! Procedurally generated brush tips and paper grain. Everything is built
//! once at start-up from deterministic noise, so no image assets are needed.

use crate::color::Rng;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// A greyscale brush tip with a mip chain for clean minification.
pub struct TipMask {
    /// `levels[0]` is `size`×`size`; each further level halves it.
    levels: Vec<Vec<f32>>,
    size: usize,
}

impl TipMask {
    pub fn from_fn(size: usize, f: impl Fn(f32, f32) -> f32) -> Self {
        assert!(size.is_power_of_two());
        // 2×2 supersampling tames the hard edges of procedural shapes.
        let mut base = vec![0.0f32; size * size];
        let step = 2.0 / size as f32;
        for y in 0..size {
            for x in 0..size {
                let mut acc = 0.0;
                for (sx, sy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                    acc += f(-1.0 + (x as f32 + sx) * step, -1.0 + (y as f32 + sy) * step).clamp(0.0, 1.0);
                }
                base[y * size + x] = acc * 0.25;
            }
        }
        Self::from_pixels(size, base)
    }

    pub fn from_pixels(size: usize, base: Vec<f32>) -> Self {
        assert_eq!(base.len(), size * size);
        let mut levels = vec![base];
        let mut n = size;
        while n > 4 {
            let prev = levels.last().unwrap();
            let h = n / 2;
            let mut next = vec![0.0f32; h * h];
            for y in 0..h {
                for x in 0..h {
                    let i = y * 2 * n + x * 2;
                    next[y * h + x] = (prev[i] + prev[i + 1] + prev[i + n] + prev[i + n + 1]) * 0.25;
                }
            }
            levels.push(next);
            n = h;
        }
        Self { levels, size }
    }

    /// The mip level whose texels are about one pixel for a dab this wide.
    pub fn level_for(&self, diameter_px: f32) -> usize {
        let ratio = self.size as f32 / diameter_px.max(1.0);
        (ratio.log2().floor().max(0.0) as usize).min(self.levels.len() - 1)
    }

    /// Bilinear sample; `u` and `v` in `-1..=1` span the tip, zero outside.
    #[inline]
    pub fn sample(&self, u: f32, v: f32, level: usize) -> f32 {
        if u.abs() >= 1.0 || v.abs() >= 1.0 {
            return 0.0;
        }
        let n = self.size >> level;
        let data = &self.levels[level];
        let fx = (u + 1.0) * 0.5 * n as f32 - 0.5;
        let fy = (v + 1.0) * 0.5 * n as f32 - 0.5;
        let (x0, y0) = (fx.floor(), fy.floor());
        let (tx, ty) = (fx - x0, fy - y0);
        let fetch = |x: i32, y: i32| -> f32 {
            if x < 0 || y < 0 || x >= n as i32 || y >= n as i32 { 0.0 } else { data[y as usize * n + x as usize] }
        };
        let (x0, y0) = (x0 as i32, y0 as i32);
        let top = fetch(x0, y0) + (fetch(x0 + 1, y0) - fetch(x0, y0)) * tx;
        let bot = fetch(x0, y0 + 1) + (fetch(x0 + 1, y0 + 1) - fetch(x0, y0 + 1)) * tx;
        top + (bot - top) * ty
    }
}

/// The tip shapes a stamp brush can use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Tip {
    Round,
    Square,
    Chalk,
    Sponge,
    Splatter,
    DryBristle,
    Leaf,
    Star,
    /// Made from a picture: the brush has it.
    Own,
}

impl Tip {
    /// Those that are always there.
    pub const ALL: [Tip; 8] = [Tip::Round, Tip::Square, Tip::Chalk, Tip::Sponge, Tip::Splatter, Tip::DryBristle, Tip::Leaf, Tip::Star];

    pub fn name(self) -> &'static str {
        match self {
            Tip::Round => "Round",
            Tip::Square => "Square",
            Tip::Chalk => "Chalk",
            Tip::Sponge => "Sponge",
            Tip::Splatter => "Splatter",
            Tip::DryBristle => "Dry bristle",
            Tip::Leaf => "Leaf",
            Tip::Star => "Star",
            Tip::Own => "From a picture",
        }
    }

    /// The sampled mask, or `None` for the analytic round and square tips.
    pub fn mask(self) -> Option<&'static TipMask> {
        let lib = library();
        match self {
            Tip::Round | Tip::Square | Tip::Own => None,
            Tip::Chalk => Some(&lib.chalk),
            Tip::Sponge => Some(&lib.sponge),
            Tip::Splatter => Some(&lib.splatter),
            Tip::DryBristle => Some(&lib.dry_bristle),
            Tip::Leaf => Some(&lib.leaf),
            Tip::Star => Some(&lib.star),
        }
    }
}

pub struct Library {
    chalk: TipMask,
    sponge: TipMask,
    splatter: TipMask,
    dry_bristle: TipMask,
    leaf: TipMask,
    star: TipMask,
    pub grain: Grain,
}

pub fn library() -> &'static Library {
    static LIB: OnceLock<Library> = OnceLock::new();
    LIB.get_or_init(Library::build)
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub(crate) fn hash2(x: i32, y: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x85EB_CA6B) ^ (y as u32).wrapping_mul(0xC2B2_AE35) ^ seed.wrapping_mul(0x27D4_EB2F);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    (h >> 8) as f32 * (1.0 / (1u32 << 24) as f32)
}

/// Smooth value noise that repeats every `period` lattice cells.
fn value_noise(x: f32, y: f32, period: i32, seed: u32) -> f32 {
    let (x0, y0) = (x.floor(), y.floor());
    let (tx, ty) = (x - x0, y - y0);
    let (sx, sy) = (tx * tx * (3.0 - 2.0 * tx), ty * ty * (3.0 - 2.0 * ty));
    let (xi, yi) = (x0 as i32, y0 as i32);
    let at = |dx: i32, dy: i32| hash2((xi + dx).rem_euclid(period), (yi + dy).rem_euclid(period), seed);
    let top = at(0, 0) + (at(1, 0) - at(0, 0)) * sx;
    let bot = at(0, 1) + (at(1, 1) - at(0, 1)) * sx;
    top + (bot - top) * sy
}

/// Fractal noise in `0..1`; `cells` lattice cells span the unit square, tiling.
pub(crate) fn fbm(u: f32, v: f32, cells: i32, octaves: u32, seed: u32) -> f32 {
    let (mut amp, mut sum, mut norm, mut c) = (1.0, 0.0, 0.0, cells);
    for o in 0..octaves {
        sum += amp * value_noise(u * c as f32, v * c as f32, c, seed + o * 131);
        norm += amp;
        amp *= 0.5;
        c *= 2;
    }
    sum / norm
}

impl Library {
    fn build() -> Self {
        const N: usize = 128;
        let unit = |u: f32, v: f32| ((u + 1.0) * 0.5, (v + 1.0) * 0.5);

        // Chalk: a rough-edged disc broken up by high-contrast speckle.
        let chalk = TipMask::from_fn(N, |u, v| {
            let (a, b) = unit(u, v);
            let r = (u * u + v * v).sqrt();
            let ragged = 0.88 + 0.24 * (fbm(a, b, 6, 3, 11) - 0.5);
            let body = (1.0 - smoothstep(ragged - 0.12, ragged, r)) * (1.0 - smoothstep(0.9, 0.97, r));
            let speck = smoothstep(0.38, 0.62, fbm(a, b, 24, 3, 23));
            body * (0.25 + 0.75 * speck)
        });

        // Sponge: blobby cells with holes.
        let sponge = TipMask::from_fn(N, |u, v| {
            let (a, b) = unit(u, v);
            let r = (u * u + v * v).sqrt();
            let body = (1.0 - smoothstep(0.7, 0.98, r + 0.25 * (fbm(a, b, 5, 2, 5) - 0.5))) * (1.0 - smoothstep(0.86, 0.96, r));
            let cells = smoothstep(0.42, 0.56, fbm(a, b, 9, 2, 71));
            body * cells
        });

        // Splatter: a scatter of droplets, denser and larger towards the centre.
        let mut rng = Rng::new(0xD0B);
        let drops: Vec<(f32, f32, f32)> = (0..46)
            .map(|i| {
                let [x, y] = rng.in_disc();
                let spread = if i < 6 { 0.25 } else { 0.86 };
                let radius = if i < 6 { 0.16 + 0.12 * rng.f32() } else { 0.02 + 0.07 * rng.f32() * rng.f32() };
                (x * spread, y * spread, radius)
            })
            .collect();
        let splatter = TipMask::from_fn(N, |u, v| {
            drops
                .iter()
                .map(|&(x, y, r)| {
                    let d = ((u - x).powi(2) + (v - y).powi(2)).sqrt();
                    1.0 - smoothstep(r - 0.015, r + 0.015, d)
                })
                .fold(0.0, f32::max)
        });

        // Dry bristle: a row of uneven bristle marks, for streaky drags.
        let mut rng = Rng::new(0xB215);
        let hairs: Vec<(f32, f32, f32)> = (0..26)
            .map(|i| {
                let v = -0.9 + 1.8 * (i as f32 + 0.5) / 26.0 + rng.signed() * 0.02;
                (v, 0.018 + 0.03 * rng.f32(), 0.35 + 0.65 * rng.f32())
            })
            .collect();
        let dry_bristle = TipMask::from_fn(N, |u, v| {
            let taper = 1.0 - smoothstep(0.25, 0.5, u.abs());
            hairs.iter().map(|&(hv, w, a)| (1.0 - smoothstep(w * 0.5, w, (v - hv).abs())) * a).fold(0.0, f32::max) * taper
        });

        // Leaf: a pointed ellipse with a hint of a midrib.
        let leaf = TipMask::from_fn(N, |u, v| {
            let half = 0.42 * (1.0 - u * u).max(0.0).powf(0.75);
            let body = 1.0 - smoothstep(half - 0.03, half + 0.01, v.abs());
            let rib = 0.25 * (1.0 - smoothstep(0.0, 0.035, v.abs()));
            if u.abs() >= 0.97 { 0.0 } else { body * (1.0 - rib) }
        });

        // Star: a five-pointed sparkle.
        let star = TipMask::from_fn(N, |u, v| {
            let r = (u * u + v * v).sqrt();
            let a = v.atan2(u);
            let k = (a * 2.5).cos().abs().powf(0.6);
            let edge = 0.34 + 0.6 * k * k;
            1.0 - smoothstep(edge - 0.04, edge, r)
        });

        Self { chalk, sponge, splatter, dry_bristle, leaf, star, grain: Grain::build() }
    }
}

/// A seamlessly tiling paper texture sampled in document pixels.
pub struct Grain {
    data: Vec<f32>,
}

const GRAIN_SIZE: usize = 256;

impl Grain {
    fn build() -> Self {
        let n = GRAIN_SIZE;
        let mut data = vec![0.0f32; n * n];
        for y in 0..n {
            for x in 0..n {
                let (u, v) = (x as f32 / n as f32, y as f32 / n as f32);
                // Fine tooth over a broader mottling, like cold-pressed paper.
                let fine = fbm(u, v, 96, 2, 301);
                let broad = fbm(u, v, 20, 2, 907);
                data[y * n + x] = (0.86 * fine + 0.14 * broad - 0.5) * 2.6 + 0.5;
            }
        }
        for v in &mut data {
            *v = v.clamp(0.0, 1.0);
        }
        Self { data }
    }

    /// Paper height in `0..=1` at a document position. `scale` > 1 coarsens it.
    #[inline]
    pub fn sample(&self, x: f32, y: f32, scale: f32) -> f32 {
        let n = GRAIN_SIZE as f32;
        let fx = (x / scale).rem_euclid(n);
        let fy = (y / scale).rem_euclid(n);
        let (x0, y0) = (fx.floor(), fy.floor());
        let (tx, ty) = (fx - x0, fy - y0);
        let (x0, y0) = (x0 as usize % GRAIN_SIZE, y0 as usize % GRAIN_SIZE);
        let (x1, y1) = ((x0 + 1) % GRAIN_SIZE, (y0 + 1) % GRAIN_SIZE);
        let d = &self.data;
        let top = d[y0 * GRAIN_SIZE + x0] + (d[y0 * GRAIN_SIZE + x1] - d[y0 * GRAIN_SIZE + x0]) * tx;
        let bot = d[y1 * GRAIN_SIZE + x0] + (d[y1 * GRAIN_SIZE + x1] - d[y1 * GRAIN_SIZE + x0]) * tx;
        top + (bot - top) * ty
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tips_are_in_range_and_not_degenerate() {
        for tip in Tip::ALL {
            let Some(mask) = tip.mask() else { continue };
            let base = &mask.levels[0];
            assert!(base.iter().all(|v| (0.0..=1.0).contains(v)), "{tip:?}");
            let mean = base.iter().sum::<f32>() / base.len() as f32;
            assert!(mean > 0.03 && mean < 0.9, "{tip:?} mean {mean}");
            // The outermost ring must be empty so dabs do not show their box.
            let n = mask.size;
            let border = (0..n).map(|i| base[i].max(base[(n - 1) * n + i]).max(base[i * n]).max(base[i * n + n - 1]));
            assert!(border.fold(0.0f32, f32::max) < 0.05, "{tip:?} touches its border");
        }
    }

    #[test]
    fn mip_levels_preserve_mean() {
        let mask = Tip::Chalk.mask().unwrap();
        let mean = |l: &Vec<f32>| l.iter().sum::<f32>() / l.len() as f32;
        let m0 = mean(&mask.levels[0]);
        for l in &mask.levels {
            assert!((mean(l) - m0).abs() < 1e-3);
        }
        assert_eq!(mask.level_for(128.0), 0);
        assert_eq!(mask.level_for(32.0), 2);
        assert_eq!(mask.level_for(1.0), mask.levels.len() - 1);
    }

    #[test]
    fn sampling_outside_is_zero() {
        let mask = Tip::Star.mask().unwrap();
        assert_eq!(mask.sample(1.2, 0.0, 0), 0.0);
        assert!(mask.sample(0.0, 0.0, 0) > 0.9);
    }

    #[test]
    fn grain_tiles_and_spans_range() {
        let g = &library().grain;
        let (mut lo, mut hi) = (1.0f32, 0.0f32);
        for i in 0..2000 {
            let (x, y) = (i as f32 * 1.37, i as f32 * 0.71);
            let v = g.sample(x, y, 1.0);
            lo = lo.min(v);
            hi = hi.max(v);
            assert!((v - g.sample(x + 256.0, y - 512.0, 1.0)).abs() < 1e-3);
        }
        assert!(lo < 0.2 && hi > 0.8, "{lo}..{hi}");
    }
}
