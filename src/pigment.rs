//! Mixing colours as paint does: each pigment takes its own part of the
//! light, and what is left is what they both leave. Blue and yellow make
//! green this way, where mixing light makes grey of them.
//!
//! A colour is taken apart into how much of ten bands of the spectrum it
//! sends back, and the bands of two colours are mixed by their logarithms.
//! What the bands cannot hold of a colour is carried beside them, so that one
//! mixed with itself, or with none of another, stays just as it was.

use crate::color::{Pf, lerp_pf};

/// From 380 to 720 nm.
const BANDS: usize = 10;
type Bands = [f32; BANDS];

// What plain colours send back, after Smits's “An RGB-to-Spectrum Conversion
// for Reflectances”, with a blue that sends back some green, as blue pigments do.
const WHITE: Bands = [1.0000, 1.0000, 0.9999, 0.9993, 0.9992, 0.9998, 1.0000, 1.0000, 1.0000, 1.0000];
const CYAN: Bands = [0.9710, 0.9426, 1.0007, 1.0007, 1.0007, 1.0007, 0.1564, 0.0, 0.0, 0.0];
const MAGENTA: Bands = [1.0000, 1.0000, 0.9685, 0.2229, 0.0, 0.0458, 0.8369, 1.0000, 1.0000, 0.9959];
const YELLOW: Bands = [0.0001, 0.0, 0.1088, 0.6651, 1.0000, 1.0000, 0.9996, 0.9586, 0.9685, 0.9840];
const RED: Bands = [0.1012, 0.0515, 0.0, 0.0, 0.0, 0.0, 0.8325, 1.0149, 1.0149, 1.0149];
const GREEN: Bands = [0.0, 0.0, 0.0273, 0.7937, 1.0000, 0.9418, 0.1719, 0.0, 0.0, 0.0025];
const BLUE: Bands = [1.0000, 1.0000, 1.0000, 0.8000, 0.2500, 0.0400, 0.0100, 0.0200, 0.0400, 0.0500];

/// How much each band adds to red, green and blue.
const SEEN: [Bands; 3] = [
    [0.0036, 0.0493, -0.0196, -0.1615, -0.1808, 0.2282, 0.6169, 0.3888, 0.0715, 0.0036],
    [-0.0036, -0.0583, -0.0066, 0.2104, 0.4785, 0.3632, 0.0606, -0.0388, -0.0060, 0.0007],
    [0.0300, 0.4764, 0.5223, 0.0976, -0.0423, -0.0529, -0.0245, -0.0053, -0.0011, -0.0002],
];

/// As little as a band sends back: nothing would be black with any other paint.
const LEAST: f32 = 0.01;

/// The logarithm to base 2, near enough: what it is out by is made good in
/// [`Paint::of`]. For numbers above nothing.
#[inline(always)]
fn log2(x: f32) -> f32 {
    let bits = x.to_bits();
    let m = f32::from_bits((bits & 0x007f_ffff) | 0x3f80_0000);
    let whole = (bits >> 23) as i32 - 127;
    whole as f32 + (m - 1.0) * (1.424_9 + (m - 1.0) * (-0.598_4 + (m - 1.0) * 0.173_5))
}

/// 2 to the power `x`, for `x` from -30 to 30.
#[inline(always)]
fn exp2(x: f32) -> f32 {
    let whole = x.floor();
    let f = x - whole;
    let m = 1.0 + f * (0.695_6 + f * (0.226_1 + f * 0.078_3));
    f32::from_bits((((whole as i32) + 127) << 23) as u32) * m
}

#[inline(always)]
fn seen(log: &Bands) -> [f32; 3] {
    let back = log.map(exp2);
    SEEN.map(|row| {
        let mut sum = 0.0;
        for i in 0..BANDS {
            sum += row[i] * back[i];
        }
        sum
    })
}

/// A colour taken apart for mixing.
#[derive(Clone, Copy)]
pub struct Paint {
    /// The logarithms of the bands, then what the bands do not hold, and as
    /// many noughts as make it a number of four at a time.
    all: [f32; 16],
}

impl Paint {
    #[inline(always)]
    fn new(log: &Bands, rest: [f32; 3]) -> Self {
        let mut all = [0.0; 16];
        all[..BANDS].copy_from_slice(log);
        all[BANDS..BANDS + 3].copy_from_slice(&rest);
        Self { all }
    }

    #[inline(always)]
    fn log(&self) -> Bands {
        std::array::from_fn(|i| self.all[i])
    }

    #[inline(always)]
    fn rest(&self) -> [f32; 3] {
        std::array::from_fn(|i| self.all[BANDS + i])
    }

    /// Of a colour's numbers, without its opacity.
    pub fn of(rgb: [f32; 3]) -> Self {
        // Near enough to how the numbers of a colour stand for light, and
        // quickly done and undone.
        let light = rgb.map(|v| v * v);
        let [r, g, b] = light;
        // White as far as it goes, then what two of them have beyond that,
        // and then the one.
        let (least, two, second, one, first) = if r <= g && r <= b {
            if g <= b { (r, CYAN, g - r, BLUE, b - g) } else { (r, CYAN, b - r, GREEN, g - b) }
        } else if g <= r && g <= b {
            if r <= b { (g, MAGENTA, r - g, BLUE, b - r) } else { (g, MAGENTA, b - g, RED, r - b) }
        } else if r <= g {
            (b, YELLOW, r - b, GREEN, g - r)
        } else {
            (b, YELLOW, g - b, RED, r - g)
        };
        let mut log = [0.0; BANDS];
        for i in 0..BANDS {
            log[i] = log2((WHITE[i] * least + two[i] * second + one[i] * first).clamp(LEAST, 1.0));
        }
        let held = seen(&log);
        Self::new(&log, [0, 1, 2].map(|k| light[k] - held[k]))
    }

    /// `t` of the other with what is left of this.
    #[inline(always)]
    pub fn with(&self, other: &Paint, t: f32) -> Paint {
        Paint { all: std::array::from_fn(|i| self.all[i] + (other.all[i] - self.all[i]) * t) }
    }

    /// The numbers of what light is left by so many layers of each of some
    /// paints together, on white.
    pub fn together<'a>(all: impl Iterator<Item = (&'a Paint, f32)>) -> [f32; 3] {
        let (mut sum, mut layers) = ([0.0; 16], 0.0);
        for (paint, n) in all {
            sum.iter_mut().zip(paint.all).for_each(|(a, b)| *a += b * n);
            layers += n;
        }
        let whole = layers.max(1e-6);
        Paint { all: sum.map(|v| v / whole) }.thick(layers)
    }

    /// The numbers of what light is left by so many layers of it, on white.
    pub fn thick(&self, layers: f32) -> [f32; 3] {
        let none = seen(&[0.0; BANDS]);
        let light = seen(&self.log().map(|l| (l * layers).max(-30.0)));
        // What white is out by goes as the layers come.
        let bare = (1.0 - layers).max(0.0);
        [0, 1, 2].map(|k| (light[k] + self.rest()[k] * layers.min(1.0) + (1.0 - none[k]) * bare).clamp(0.0, 1.0).sqrt())
    }

    /// The numbers of its colour.
    pub fn look(&self) -> [f32; 3] {
        let light = seen(&self.log());
        [0, 1, 2].map(|k| (light[k] + self.rest()[k]).clamp(0.0, 1.0).sqrt())
    }
}

/// Mix `t` of `b` into `a`, as [`lerp_pf`] does with light.
pub fn mix(a: Pf, b: Pf, t: f32) -> Pf {
    // Where there is paint of only one there is nothing to mix.
    if t <= 0.0 || t >= 1.0 || a[3] <= 0.0 || b[3] <= 0.0 || a == b {
        return lerp_pf(a, b, t);
    }
    let alpha = a[3] + (b[3] - a[3]) * t;
    let straight = |p: Pf| [p[0] / p[3], p[1] / p[3], p[2] / p[3]];
    let [r, g, b] = Paint::of(straight(a)).with(&Paint::of(straight(b)), b[3] * t / alpha).look();
    [r * alpha, g * alpha, b * alpha, alpha]
}

/// One paint to be mixed into many: takes it apart only once.
pub struct Mixer {
    flat: Pf,
    paint: Paint,
}

impl Mixer {
    pub fn new(flat: Pf) -> Self {
        let paint = Paint::of(if flat[3] > 0.0 { [flat[0] / flat[3], flat[1] / flat[3], flat[2] / flat[3]] } else { [0.0; 3] });
        Self { flat, paint }
    }

    /// As [`mix`], into `a`.
    pub fn over(&self, a: Pf, t: f32) -> Pf {
        if t <= 0.0 || t >= 1.0 || a[3] <= 0.0 || self.flat[3] <= 0.0 || a == self.flat {
            return lerp_pf(a, self.flat, t);
        }
        let alpha = a[3] + (self.flat[3] - a[3]) * t;
        let [r, g, b] = Paint::of([a[0] / a[3], a[1] / a[3], a[2] / a[3]]).with(&self.paint, self.flat[3] * t / alpha).look();
        [r * alpha, g * alpha, b * alpha, alpha]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn half(a: [u8; 3], b: [u8; 3]) -> [i32; 3] {
        let f = |c: [u8; 3]| [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0, 1.0];
        let m = mix(f(a), f(b), 0.5);
        [0, 1, 2].map(|k| (m[k] * 255.0).round() as i32)
    }

    #[test]
    fn paints_mix_as_painters_know_them() {
        let (red, yellow, blue, white) = ([220, 30, 30], [250, 225, 40], [20, 90, 190], [255; 3]);
        let [r, g, b] = half(blue, yellow);
        assert!(g > r + 30 && g > b + 20, "green: {r} {g} {b}");
        let [r, g, b] = half(red, yellow);
        assert!(r > g + 60 && g > b + 30, "orange: {r} {g} {b}");
        let [r, g, b] = half(red, blue);
        assert!(r < 160 && r > g + 30 && b > g + 30, "purple: {r} {g} {b}");
        let [r, g, b] = half(red, white);
        assert!(r > 220 && (80..190).contains(&g) && (b - g).abs() < 40, "pink: {r} {g} {b}");
        let [r, g, b] = half([0; 3], white);
        assert!((60..150).contains(&r) && (r - g).abs() < 4 && (g - b).abs() < 4, "grey: {r} {g} {b}");
    }

    #[test]
    fn a_colour_mixed_with_itself_or_nothing_stays() {
        let mut rng = crate::color::Rng::new(3);
        for _ in 0..500 {
            let alpha = 0.05 + 0.95 * rng.f32();
            let a: Pf = [rng.f32() * alpha, rng.f32() * alpha, rng.f32() * alpha, alpha];
            let b: Pf = [rng.f32(), rng.f32(), rng.f32(), 1.0];
            let near = |p: Pf, q: Pf| (0..4).all(|k| (p[k] - q[k]).abs() < 2e-3);
            // The same paint, if thinner.
            let thin = a.map(|v| v * 0.5);
            assert!(near(mix(a, thin, 0.5), a.map(|v| v * 0.75)), "{a:?}");
            assert!(near(mix(a, b, 1e-6), a) && near(mix(a, b, 1.0 - 1e-6), b), "{a:?} {b:?}");
            assert_eq!(mix(a, [0.0; 4], 0.3), lerp_pf(a, [0.0; 4], 0.3));
            assert!(near(Mixer::new(b).over(a, 0.3), mix(a, b, 0.3)));
            // And on the way from one to the other it makes no jumps.
            let steps: Vec<Pf> = (0..=100).map(|i| mix(a, b, i as f32 / 100.0)).collect();
            assert!(steps.windows(2).all(|w| (0..4).all(|k| (w[0][k] - w[1][k]).abs() < 0.12)), "{a:?} {b:?}");
        }
    }
}
