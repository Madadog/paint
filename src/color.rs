//! Pixel formats and colour helpers.
//!
//! Layers store **premultiplied, sRGB-encoded RGBA at 16 bits per channel**.
//! Sixteen bits keep low-flow build-up, smudging and blurring free of the
//! banding and "stalling" that 8-bit storage suffers from, at half the memory
//! of float. Blending is done in `f32` on the encoded values (the convention
//! most paint programs use, so colours mix the way artists expect).

/// One stored pixel: premultiplied RGBA, `0..=65535`.
pub type Px = [u16; 4];

/// A working pixel: premultiplied RGBA, nominally `0.0..=1.0`.
pub type Pf = [f32; 4];

pub const PX_ZERO: Px = [0; 4];
pub const PF_ZERO: Pf = [0.0; 4];

const U16_MAX_F: f32 = 65535.0;
const INV_U16: f32 = 1.0 / 65535.0;

#[inline(always)]
pub fn px_to_f(p: Px) -> Pf {
    [p[0] as f32 * INV_U16, p[1] as f32 * INV_U16, p[2] as f32 * INV_U16, p[3] as f32 * INV_U16]
}

#[inline(always)]
fn chan(v: f32) -> u16 {
    // `as` saturates, so out-of-range values clamp and NaN becomes 0.
    (v * U16_MAX_F + 0.5) as u16
}

/// Convert back to storage, keeping the premultiplied invariant (`c <= a`).
#[inline(always)]
pub fn f_to_px(p: Pf) -> Px {
    let a = chan(p[3]);
    [chan(p[0]).min(a), chan(p[1]).min(a), chan(p[2]).min(a), a]
}

#[inline(always)]
pub fn lerp_pf(a: Pf, b: Pf, t: f32) -> Pf {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t, a[3] + (b[3] - a[3]) * t]
}

#[inline(always)]
pub fn scale_pf(a: Pf, s: f32) -> Pf {
    [a[0] * s, a[1] * s, a[2] * s, a[3] * s]
}

/// Source-over for premultiplied pixels.
#[inline(always)]
pub fn over_pf(dst: Pf, src: Pf) -> Pf {
    let k = 1.0 - src[3];
    [src[0] + dst[0] * k, src[1] + dst[1] * k, src[2] + dst[2] * k, src[3] + dst[3] * k]
}

/// A straight-alpha (non-premultiplied) sRGB-encoded colour, `0.0..=1.0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const BLACK: Rgba = Rgba::rgb(0.0, 0.0, 0.0);
    pub const WHITE: Rgba = Rgba::rgb(1.0, 1.0, 1.0);
    pub const TRANSPARENT: Rgba = Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };

    pub const fn rgb(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    pub fn from_u8(r: u8, g: u8, b: u8) -> Self {
        Self::rgb(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0)
    }

    /// Premultiply, additionally scaled by `alpha`.
    #[inline]
    pub fn premul(self, alpha: f32) -> Pf {
        let a = self.a * alpha;
        [self.r * a, self.g * a, self.b * a, a]
    }

    pub fn from_premul(p: Pf) -> Self {
        if p[3] <= 1e-6 {
            return Self::TRANSPARENT;
        }
        let inv = 1.0 / p[3];
        Self { r: (p[0] * inv).clamp(0.0, 1.0), g: (p[1] * inv).clamp(0.0, 1.0), b: (p[2] * inv).clamp(0.0, 1.0), a: p[3].clamp(0.0, 1.0) }
    }

    pub fn to_px(self) -> Px {
        f_to_px(self.premul(1.0))
    }

    pub fn to_rgb8(self) -> [u8; 3] {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        [q(self.r), q(self.g), q(self.b)]
    }

    pub fn to_hsv(self) -> [f32; 3] {
        rgb_to_hsv([self.r, self.g, self.b])
    }

    pub fn from_hsv(hsv: [f32; 3]) -> Self {
        let [r, g, b] = hsv_to_rgb(hsv);
        Self::rgb(r, g, b)
    }

    pub fn hex(self) -> String {
        let [r, g, b] = self.to_rgb8();
        format!("#{r:02x}{g:02x}{b:02x}")
    }

    pub fn parse_hex(s: &str) -> Option<Self> {
        let s = s.trim().trim_start_matches('#');
        let expand = |c: u8| -> Option<u8> {
            let v = (c as char).to_digit(16)? as u8;
            Some(v * 17)
        };
        let b = s.as_bytes();
        match b.len() {
            3 => Some(Self::from_u8(expand(b[0])?, expand(b[1])?, expand(b[2])?)),
            6 => {
                let v = u32::from_str_radix(s, 16).ok()?;
                Some(Self::from_u8((v >> 16) as u8, (v >> 8) as u8, v as u8))
            }
            _ => None,
        }
    }
}

/// `h`, `s`, `v` all in `0.0..=1.0`.
pub fn rgb_to_hsv([r, g, b]: [f32; 3]) -> [f32; 3] {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d <= 1e-6 {
        0.0
    } else if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    } / 6.0;
    let s = if max <= 1e-6 { 0.0 } else { d / max };
    [h, s, max]
}

pub fn hsv_to_rgb([h, s, v]: [f32; 3]) -> [f32; 3] {
    let h = h.rem_euclid(1.0) * 6.0;
    let i = h.floor();
    let f = h - i;
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    match i as i32 % 6 {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        _ => [v, p, q],
    }
}

/// A tiny, fast, deterministic RNG (xorshift64*). Brush jitter does not need
/// more, and seeding it per stroke keeps strokes reproducible in tests.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in `0.0..1.0`.
    #[inline]
    pub fn f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 * (1.0 / (1u64 << 24) as f32)
    }

    /// Uniform in `-1.0..1.0`.
    #[inline]
    pub fn signed(&mut self) -> f32 {
        self.f32() * 2.0 - 1.0
    }

    /// A uniformly distributed point in the unit disc.
    pub fn in_disc(&mut self) -> [f32; 2] {
        let a = self.f32() * std::f32::consts::TAU;
        let r = self.f32().sqrt();
        [a.cos() * r, a.sin() * r]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn px_roundtrip_is_exact() {
        for v in [0u16, 1, 2, 255, 256, 32767, 32768, 65534, 65535] {
            let p = [v, v, v, 65535];
            assert_eq!(f_to_px(px_to_f(p)), p);
        }
    }

    #[test]
    fn f_to_px_keeps_premultiplied_invariant() {
        let p = f_to_px([0.9, 2.0, -1.0, 0.5]);
        assert!(p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]);
        assert_eq!(p[2], 0);
    }

    #[test]
    fn hsv_roundtrip() {
        for c in [[1.0, 0.0, 0.0], [0.2, 0.7, 0.4], [0.1, 0.1, 0.9], [0.5, 0.5, 0.5]] {
            let back = hsv_to_rgb(rgb_to_hsv(c));
            for i in 0..3 {
                assert!((back[i] - c[i]).abs() < 1e-5, "{c:?} -> {back:?}");
            }
        }
    }

    #[test]
    fn hex_parse_and_format() {
        let c = Rgba::parse_hex("#ff8000").unwrap();
        assert_eq!(c.to_rgb8(), [255, 128, 0]);
        assert_eq!(c.hex(), "#ff8000");
        assert_eq!(Rgba::parse_hex("f80").unwrap().to_rgb8(), [255, 136, 0]);
        assert!(Rgba::parse_hex("nope").is_none());
    }

    #[test]
    fn rng_is_in_range() {
        let mut r = Rng::new(7);
        for _ in 0..10_000 {
            let v = r.f32();
            assert!((0.0..1.0).contains(&v));
            let [x, y] = r.in_disc();
            assert!(x * x + y * y <= 1.0001);
        }
    }
}
