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

/// The largest side of a tip made from a picture.
const LARGEST: usize = 512;

/// A tip made from a picture: how much paint each place of it lays down.
pub struct OwnTip {
    pub name: String,
    /// As it is kept: `side` × `side`.
    cover: Vec<u8>,
    side: usize,
    mask: TipMask,
}

impl PartialEq for OwnTip {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.cover == other.cover
    }
}

/// So that two that are the same one need not be looked through.
impl Eq for OwnTip {}

impl std::fmt::Debug for OwnTip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "OwnTip({:?}, {})", self.name, self.side)
    }
}

impl OwnTip {
    /// From a picture of `w` × `h` pixels, given as grey (0 to 1, as the
    /// eye sees it) and how solid it is. If any of it is clear, what is
    /// solid is the tip; if not, what is dark is, on light paper. The
    /// second number is how large the tip was in the picture.
    pub fn from_picture(name: &str, w: usize, h: usize, pixels: &[[f32; 2]]) -> Result<(OwnTip, f32), String> {
        let clear = pixels.iter().any(|p| p[1] < 0.98);
        let mut cover: Vec<f32> = pixels.iter().map(|p| if clear { p[1] } else { 1.0 - p[0] }).collect();
        // The paper comes to nothing and the darkest to all there is.
        let (low, high) = cover.iter().fold((1.0f32, 0.0f32), |(a, b), v| (a.min(*v), b.max(*v)));
        let low = if clear { 0.0 } else { low };
        if w * h == 0 || high - low < 0.02 {
            return Err("it is the same all over, and makes no tip".to_owned());
        }
        cover.iter_mut().for_each(|v| *v = (*v - low) / (high - low));
        // Only what there is something in, in the middle of a square.
        let there = |x: usize, y: usize| cover[y * w + x] > 0.04;
        let columns: Vec<usize> = (0..w).filter(|x| (0..h).any(|y| there(*x, y))).collect();
        let rows: Vec<usize> = (0..h).filter(|y| (0..w).any(|x| there(x, *y))).collect();
        let (x0, x1, y0, y1) = (columns[0], columns[columns.len() - 1] + 1, rows[0], rows[rows.len() - 1] + 1);
        let long = (x1 - x0).max(y1 - y0);
        let side = long.next_power_of_two().clamp(32, LARGEST);
        let scale = long as f32 / side as f32;
        let (left, top) = ((x0 + x1) as f32 / 2.0 - long as f32 / 2.0, (y0 + y1) as f32 / 2.0 - long as f32 / 2.0);
        let get = |x: i32, y: i32| {
            let inside = x >= x0 as i32 && y >= y0 as i32 && x < x1 as i32 && y < y1 as i32;
            if inside { cover[y as usize * w + x as usize] } else { 0.0 }
        };
        // Looked at in several places each where it is made smaller.
        let n = (scale.ceil() as i32).clamp(1, 16);
        let mut out = vec![0u8; side * side];
        for (i, v) in out.iter_mut().enumerate() {
            let mut sum = 0.0;
            for (sx, sy) in (0..n).flat_map(|sy| (0..n).map(move |sx| (sx, sy))) {
                let place = |p: usize, s: i32, from: f32| from + (p as f32 + (s as f32 + 0.5) / n as f32) * scale - 0.5;
                let (x, y) = (place(i % side, sx, left), place(i / side, sy, top));
                let (fx, fy) = (x.floor(), y.floor());
                let (tx, ty, px, py) = (x - fx, y - fy, fx as i32, fy as i32);
                let row = |y: i32| get(px, y) + (get(px + 1, y) - get(px, y)) * tx;
                sum += row(py) + (row(py + 1) - row(py)) * ty;
            }
            *v = (sum / (n * n) as f32 * 255.0 + 0.5) as u8;
        }
        Ok((OwnTip::new(name.to_owned(), side, out), long as f32))
    }

    fn new(name: String, side: usize, cover: Vec<u8>) -> OwnTip {
        let mask = TipMask::from_pixels(side, cover.iter().map(|v| *v as f32 / 255.0).collect());
        OwnTip { name, cover, side, mask }
    }

    pub fn mask(&self) -> &TipMask {
        &self.mask
    }
}

/// How files hold one: a small grey picture.
#[derive(Serialize, Deserialize)]
struct KeptTip {
    name: String,
    png: String,
}

impl Serialize for OwnTip {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut png = std::io::Cursor::new(Vec::new());
        let side = self.side as u32;
        image::write_buffer_with_format(&mut png, &self.cover, side, side, image::ExtendedColorType::L8, image::ImageFormat::Png)
            .map_err(serde::ser::Error::custom)?;
        KeptTip { name: self.name.clone(), png: crate::base64::encode(&png.into_inner()) }.serialize(s)
    }
}

impl<'de> Deserialize<'de> for OwnTip {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let kept = KeptTip::deserialize(d)?;
        let png = crate::base64::decode(&kept.png).ok_or_else(|| D::Error::custom("a brush tip is damaged"))?;
        let picture = image::load_from_memory_with_format(&png, image::ImageFormat::Png).map_err(D::Error::custom)?.into_luma8();
        let side = picture.width() as usize;
        if picture.height() as usize != side || !side.is_power_of_two() || !(4..=LARGEST).contains(&side) {
            return Err(D::Error::custom("a brush tip is not of a size that can be"));
        }
        Ok(OwnTip::new(kept.name, side, picture.into_raw()))
    }
}

/// The name and the picture (grey and how solid, with its size) of a brush
/// of GIMP's, a `.gbr` file.
#[allow(clippy::type_complexity)]
pub fn read_gbr(bytes: &[u8]) -> Result<(String, usize, usize, Vec<[f32; 2]>), String> {
    let number = |i: usize| bytes.get(i * 4..i * 4 + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let (Some(head), Some(version), Some(w), Some(h), Some(depth)) = (number(0), number(1), number(2), number(3), number(4)) else {
        return Err("the file ends too soon".to_owned());
    };
    let named = if version == 1 { 20 } else { 28 };
    if !(1..=3).contains(&version) || head < named || !(1..=16384).contains(&w) || !(1..=16384).contains(&h) || !matches!(depth, 1 | 4) {
        return Err("it is not a brush of GIMP's that can be read".to_owned());
    }
    let data = bytes.get(head..head + w * h * depth).ok_or("the file ends too soon")?;
    let name = String::from_utf8_lossy(&bytes[named..head]).trim_end_matches('\0').to_owned();
    // A grey one has how much paint there is; the other is a picture.
    let pixels = data.chunks_exact(depth).map(|p| [0.0, p[depth - 1] as f32 / 255.0]).collect();
    Ok((name, w, h, pixels))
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

fn hash2(x: i32, y: i32, seed: u32) -> f32 {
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
fn fbm(u: f32, v: f32, cells: i32, octaves: u32, seed: u32) -> f32 {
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

    /// A dark bar, 40 × 10, on paper that is not quite white.
    fn bar() -> Vec<[f32; 2]> {
        (0..100 * 80)
            .map(|i| (i % 100, i / 100))
            .map(|(x, y)| [if (30..70).contains(&x) && (20..30).contains(&y) { 0.1 } else { 0.95 }, 1.0])
            .collect()
    }

    #[test]
    fn a_tip_is_what_is_dark_or_what_is_solid() {
        let (tip, size) = OwnTip::from_picture("bar", 100, 80, &bar()).unwrap();
        assert_eq!((size, tip.side), (40.0, 64));
        let at = |u: f32, v: f32| tip.mask().sample(u, v, 0);
        assert!(at(0.0, 0.0) > 0.99 && at(0.9, 0.0) > 0.99 && at(0.0, 0.5) < 0.01);
        // Of a picture with clear parts the colours do not matter.
        let clear: Vec<[f32; 2]> = bar().iter().map(|p| [0.95, if p[0] < 0.5 { 1.0 } else { 0.0 }]).collect();
        assert!(OwnTip::from_picture("bar", 100, 80, &clear).unwrap().0 == tip);
        assert!(OwnTip::from_picture("blank", 10, 8, &[[1.0, 1.0]; 80]).is_err());
    }

    #[test]
    fn tips_are_kept_with_their_brush() {
        let (tip, _) = OwnTip::from_picture("bar", 100, 80, &bar()).unwrap();
        let brush = crate::brush::Brush { tip: Tip::Own, own_tip: Some(tip.into()), ..Default::default() };
        let text = serde_json::to_string(&brush).unwrap();
        assert!(serde_json::from_str::<crate::brush::Brush>(&text).unwrap() == brush);
        assert!(brush.tip_mask().is_some());
        // Brushes without one say nothing of it.
        assert!(!serde_json::to_string(&crate::brush::Brush::default()).unwrap().contains("own_tip"));
    }

    #[test]
    fn a_brush_of_gimps_is_read() {
        let mut file = [32u32, 2, 3, 2, 1].map(u32::to_be_bytes).concat();
        file.extend(b"GIMP\0\0\0\x19Dot\0");
        file.extend([0, 255, 0, 0, 128, 0]);
        let (name, w, h, pixels) = read_gbr(&file).unwrap();
        assert_eq!((name.as_str(), w, h, pixels[1]), ("Dot", 3, 2, [0.0, 1.0]));
        assert!(read_gbr(&file[..35]).is_err() && read_gbr(b"GIMP").is_err());
    }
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
