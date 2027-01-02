//! Paper and canvas as surfaces: how high they are at each place, and how
//! deep they go in millimetres. Simulated brushes are pressed on them.

use super::tips::fbm;
use super::{Brush, EngineKind, own::Paper};
use crate::color::Rng;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

/// How many mm a pixel is, as at 254 pixels per inch.
pub const PIXEL: f32 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Sheet {
    Smooth,
    #[default]
    Cartridge,
    Rough,
    Laid,
    Canvas,
}

const SIDE: usize = 512;

/// A surface that repeats, from 0 for the deepest to 1 for the highest.
struct Relief(Vec<f32>);

impl Sheet {
    pub const ALL: [Sheet; 5] = [Sheet::Smooth, Sheet::Cartridge, Sheet::Rough, Sheet::Laid, Sheet::Canvas];

    pub fn name(self) -> &'static str {
        match self {
            Sheet::Smooth => "Smooth paper",
            Sheet::Cartridge => "Drawing paper",
            Sheet::Rough => "Rough watercolour paper",
            Sheet::Laid => "Laid paper",
            Sheet::Canvas => "Canvas",
        }
    }

    /// From the highest to the deepest, in mm.
    fn depth(self) -> f32 {
        match self {
            Sheet::Smooth => 0.03,
            Sheet::Cartridge => 0.07,
            Sheet::Rough => 0.22,
            Sheet::Laid => 0.08,
            Sheet::Canvas => 0.18,
        }
    }

    fn relief(self) -> &'static Relief {
        static ALL: [OnceLock<Relief>; 5] = [const { OnceLock::new() }; 5];
        ALL[self as usize].get_or_init(|| self.build())
    }

    /// Have the surfaces that a brush will need built aside, so that its first
    /// stroke does not wait for them.
    pub fn warm(brush: &Brush) {
        static BEGUN: AtomicU32 = AtomicU32::new(0);
        let wants = match brush.engine {
            EngineKind::Stick => vec![brush.sheet, Sheet::Cartridge],
            EngineKind::Hairs | EngineKind::Water | EngineKind::Nib => vec![brush.sheet],
            _ => return,
        };
        for sheet in wants {
            let bit = 1 << sheet as u32;
            if BEGUN.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
                std::thread::spawn(move || sheet.relief());
            }
        }
    }

    /// By one thread: in a slot that is filled once no work may be shared out,
    /// as a thread that waits for it might be given work that waits for the slot.
    fn build(self) -> Relief {
        let seed = 1200 + self as u32 * 77;
        let fibres = fibres(u64::from(seed), if self == Sheet::Canvas { 0 } else { 5200 });
        // So many lumps from side to side, and how much they count.
        let (coarse, fine, strands) = match self {
            Sheet::Smooth => ([(40, 0.25), (110, 0.45)], 0.6, 0.3),
            Sheet::Cartridge => ([(60, 0.45), (130, 0.85)], 0.6, 0.2),
            Sheet::Rough => ([(26, 1.0), (60, 0.6)], 0.35, 0.12),
            Sheet::Laid => ([(60, 0.3), (130, 0.55)], 0.5, 0.2),
            Sheet::Canvas => ([(30, 0.12), (130, 0.15)], 0.25, 0.0),
        };
        let mut data: Vec<f32> = (0..SIDE * SIDE)
            .map(|i| {
                let (x, y) = ((i % SIDE) as f32, (i / SIDE) as f32);
                let (u, v) = (x / SIDE as f32, y / SIDE as f32);
                let mut high = fine * (fbm(u, v, 250, 1, seed + 9) - 0.5) + strands * fibres[i];
                for (k, (lumps, much)) in coarse.into_iter().enumerate() {
                    high += much * (fbm(u, v, lumps, 2, seed + k as u32) - 0.5);
                }
                let wave = |t: f32, n: f32| (t * n * std::f32::consts::TAU).cos();
                high + match self {
                    // The wires of the mould, and those that hold them.
                    Sheet::Laid => 0.22 * wave(v, 46.0) - 0.5 * (wave(u, 2.0) * 0.5 + 0.5).powi(60),
                    Sheet::Canvas => {
                        // Threads go over and under each other in turn.
                        const THREADS: f32 = 76.0;
                        let bend = 0.10 * (fbm(u, v, 9, 1, seed + 21) - 0.5);
                        let (a, b) = (u * THREADS + bend * 6.0, v * THREADS - bend * 6.0);
                        let over = (a.floor() as i32 + b.floor() as i32).rem_euclid(2) == 0;
                        let round = |t: f32| (t.fract() * std::f32::consts::PI).sin().max(0.0);
                        if over { 0.35 + 0.65 * round(a).sqrt() * round(b) } else { 0.35 + 0.65 * round(b).sqrt() * round(a) }
                    }
                    _ => 0.0,
                }
            })
            .collect();
        // As much of the paper is high as is low: what share of it is up to so
        // high then says itself.
        let mut order: Vec<u32> = (0..data.len() as u32).collect();
        order.sort_unstable_by(|a, b| data[*a as usize].total_cmp(&data[*b as usize]));
        let whole = order.len() as f32;
        for (rank, i) in order.into_iter().enumerate() {
            let t = (rank as f32 + 0.5) / whole;
            // Most of it is of middling height.
            data[i as usize] = 0.5 + 0.5 * ((2.0 * t - 1.0) * 0.6 + 0.4 * (2.0 * t - 1.0).powi(3));
        }
        Relief(data)
    }
}

/// Fibres lying about, the later ones over the earlier.
fn fibres(seed: u64, count: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; SIDE * SIDE];
    let mut rng = Rng::new(seed);
    for _ in 0..count {
        let (mut x, mut y) = (rng.f32() * SIDE as f32, rng.f32() * SIDE as f32);
        let mut way = rng.f32() * std::f32::consts::TAU;
        let (bend, long, high) = (rng.signed() * 0.06, 15.0 + 45.0 * rng.f32(), 0.25 + 0.5 * rng.f32());
        for _ in 0..long as usize {
            (x, y) = (x + way.cos(), y + way.sin());
            way += bend + rng.signed() * 0.05;
            let (x0, y0) = (x.floor(), y.floor());
            for (i, j) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let near = (1.0 - (x - x0 - i as f32).abs()) * (1.0 - (y - y0 - j as f32).abs());
                let at = (y0 as i32 + j).rem_euclid(SIDE as i32) as usize * SIDE + (x0 as i32 + i).rem_euclid(SIDE as i32) as usize;
                out[at] += (high - out[at]).max(0.0) * near;
            }
        }
    }
    out
}

impl Relief {
    #[inline]
    fn at(&self, x: f32, y: f32) -> f32 {
        let (x0, y0) = (x.floor(), y.floor());
        let (tx, ty) = (x - x0, y - y0);
        const MASK: i32 = SIDE as i32 - 1;
        let get = |i: i32, j: i32| self.0[((y0 as i32 + j) & MASK) as usize * SIDE + ((x0 as i32 + i) & MASK) as usize];
        let top = get(0, 0) + (get(1, 0) - get(0, 0)) * tx;
        let low = get(0, 1) + (get(1, 1) - get(0, 1)) * tx;
        top + (low - top) * ty
    }
}

/// What a brush is pressed on.
#[derive(Clone, Copy)]
pub struct Ground<'a> {
    relief: &'static Relief,
    own: Option<&'a Paper>,
    scale: f32,
    /// How many mm a pixel is: a coarser paper is the same seen from closer.
    pub mm: f32,
    /// From the highest to the deepest, in mm.
    pub depth: f32,
}

impl<'a> Ground<'a> {
    pub fn of(brush: &'a Brush) -> Self {
        let scale = brush.grain_scale.max(0.05);
        let depth = brush.sheet.depth() * brush.grain.clamp(0.0, 1.0) * 2.0;
        Self { relief: brush.sheet.relief(), own: brush.paper.as_deref(), scale, mm: PIXEL / scale, depth }
    }

    /// How much there is to be seen of its relief, from none to all.
    pub fn rough(&self) -> f32 {
        (self.depth * 8.0).min(1.0)
    }

    /// How high it is at a place of the image, from 0 to 1.
    #[inline]
    pub fn high(&self, x: f32, y: f32) -> f32 {
        match self.own {
            Some(paper) => paper.sample(x, y, self.scale),
            None => self.relief.at(x / self.scale, y / self.scale),
        }
    }
}

/// The grain of a thing that is broken or cut, from 0 to 1.
#[inline]
pub fn grit(x: f32, y: f32) -> f32 {
    Sheet::Cartridge.relief().at(x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sheets_repeat_without_a_seam_and_use_their_depth() {
        for sheet in Sheet::ALL {
            let r = sheet.relief();
            let mean = r.0.iter().sum::<f32>() / r.0.len() as f32;
            assert!((mean - 0.5).abs() < 0.01, "{sheet:?}: {mean}");
            let (low, high) = r.0.iter().fold((1.0f32, 0.0f32), |(l, h), v| (l.min(*v), h.max(*v)));
            assert!(low < 0.01 && high > 0.99, "{sheet:?}: {low} {high}");
            // As much changes from one row to the next within as at the seam.
            let row = |a: usize, b: usize| (0..SIDE).map(|x| (r.0[a * SIDE + x] - r.0[b * SIDE + x]).abs()).sum::<f32>() / SIDE as f32;
            let within = (0..SIDE - 1).map(|y| row(y, y + 1)).sum::<f32>() / (SIDE - 1) as f32;
            assert!(row(SIDE - 1, 0) < within * 2.0, "{sheet:?}: {} {within}", row(SIDE - 1, 0));
            assert!((r.at(3.3, 7.8) - r.at(3.3 + 512.0, 7.8 - 1024.0)).abs() < 1e-3);
        }
    }
}
