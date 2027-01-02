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

    /// How light the colour looks, `0..=1`: for putting colours in order.
    pub fn luma(self) -> f32 {
        0.2126 * self.r + 0.7152 * self.g + 0.0722 * self.b
    }

    pub fn to_hsv(self) -> [f32; 3] {
        rgb_to_hsv([self.r, self.g, self.b])
    }

    pub fn from_hsv(hsv: [f32; 3]) -> Self {
        let [r, g, b] = hsv_to_rgb(hsv);
        Self::rgb(r, g, b)
    }

    /// With no part of it out of bounds, or no number at all.
    pub fn within(self) -> Self {
        let v = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        Self { r: v(self.r), g: v(self.g), b: v(self.b), a: v(self.a) }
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

/// `h`, `s`, `l` all in `0.0..=1.0`.
pub fn rgb_to_hsl(rgb: [f32; 3]) -> [f32; 3] {
    let max = rgb[0].max(rgb[1]).max(rgb[2]);
    let min = rgb[0].min(rgb[1]).min(rgb[2]);
    let l = (max + min) / 2.0;
    let d = max - min;
    let span = 1.0 - (2.0 * l - 1.0).abs();
    let s = if d <= 1e-6 || span <= 1e-6 { 0.0 } else { (d / span).min(1.0) };
    [rgb_to_hsv(rgb)[0], s, l]
}

pub fn hsl_to_rgb([h, s, l]: [f32; 3]) -> [f32; 3] {
    let chroma = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let v = l + chroma / 2.0;
    hsv_to_rgb([h, if v <= 1e-6 { 0.0 } else { chroma / v }, v])
}

/// The plain arithmetic CMYK (no ink profile): black is whatever all three
/// inks share.
pub fn rgb_to_cmyk([r, g, b]: [f32; 3]) -> [f32; 4] {
    let k = 1.0 - r.max(g).max(b);
    if k >= 1.0 - 1e-6 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let d = 1.0 - k;
    [(1.0 - r - k) / d, (1.0 - g - k) / d, (1.0 - b - k) / d, k]
}

pub fn cmyk_to_rgb([c, m, y, k]: [f32; 4]) -> [f32; 3] {
    [(1.0 - c) * (1.0 - k), (1.0 - m) * (1.0 - k), (1.0 - y) * (1.0 - k)]
}

pub fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

pub fn linear_to_srgb(v: f32) -> f32 {
    if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

/// The largest chroma the OKLCH controls offer. The most colourful sRGB
/// colour (a magenta) has a chroma of about 0.32.
pub const OKLCH_CHROMA_MAX: f32 = 0.33;

/// sRGB to OKLCH (Björn Ottosson's OKLab in polar form): lightness
/// `0.0..=1.0`, chroma from 0 to about 0.32, hue in turns (`0.0..1.0`).
/// Equal steps look about equally large, which HSV and HSL cannot claim.
pub fn rgb_to_oklch(rgb: [f32; 3]) -> [f32; 3] {
    let [lightness, a, b] = rgb_to_oklab(rgb);
    let chroma = a.hypot(b);
    let hue = if chroma < 1e-4 { 0.0 } else { (b.atan2(a) / std::f32::consts::TAU).rem_euclid(1.0) };
    [lightness, chroma, hue]
}

/// sRGB to OKLab: lightness, green to red, and blue to yellow.
pub fn rgb_to_oklab(rgb: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = rgb.map(srgb_to_linear);
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    let lightness = 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s;
    let a = 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s;
    let b = 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s;
    [lightness, a, b]
}

/// And back. What sRGB cannot show is cut off.
pub fn oklab_to_rgb(lab: [f32; 3]) -> [f32; 3] {
    oklab_to_linear(lab).map(|v| linear_to_srgb(v.clamp(0.0, 1.0)))
}

/// Linear-light sRGB for an OKLCH colour; outside `0.0..=1.0` where the
/// colour cannot be shown.
fn oklch_to_linear([lightness, chroma, hue]: [f32; 3]) -> [f32; 3] {
    let (sin, cos) = (hue * std::f32::consts::TAU).sin_cos();
    oklab_to_linear([lightness, chroma * cos, chroma * sin])
}

fn oklab_to_linear([lightness, a, b]: [f32; 3]) -> [f32; 3] {
    let l = (lightness + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m = (lightness - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s = (lightness - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    [
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_93 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    ]
}

fn displayable(linear: [f32; 3]) -> bool {
    linear.iter().all(|v| (-2e-4..=1.0002).contains(v))
}

/// Whether sRGB can show this OKLCH colour as it is.
#[cfg(test)]
pub fn oklch_in_gamut(lch: [f32; 3]) -> bool {
    (0.0..=1.0).contains(&lch[0]) && displayable(oklch_to_linear(lch))
}

/// The most chroma sRGB can show at this lightness and hue.
pub fn oklch_max_chroma(lightness: f32, hue: f32) -> f32 {
    let (mut lo, mut hi) = (0.0f32, 0.4f32);
    for _ in 0..14 {
        let mid = (lo + hi) / 2.0;
        if displayable(oklch_to_linear([lightness, mid, hue])) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// OKLCH to sRGB. A colour too vivid to show keeps its lightness and hue
/// and loses chroma until it fits.
pub fn oklch_to_rgb([lightness, chroma, hue]: [f32; 3]) -> [f32; 3] {
    let lightness = lightness.clamp(0.0, 1.0);
    let mut linear = oklch_to_linear([lightness, chroma.max(0.0), hue]);
    if !displayable(linear) {
        linear = oklch_to_linear([lightness, oklch_max_chroma(lightness, hue).min(chroma.max(0.0)), hue]);
    }
    linear.map(|v| linear_to_srgb(v.clamp(0.0, 1.0)))
}

/// A way of describing a colour with three or four numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Model {
    Rgb,
    Hsv,
    Hsl,
    Oklch,
    Cmyk,
}

/// One number of a colour model, as the interface shows it.
#[derive(Clone, Copy, Debug)]
pub struct Channel {
    pub label: &'static str,
    pub name: &'static str,
    /// The largest stored value; the smallest is always 0.
    pub max: f32,
    /// Stored value × `scale` is the number shown.
    pub scale: f32,
    pub decimals: usize,
    pub suffix: &'static str,
    /// The channel is a hue: its two ends are the same colour.
    pub hue: bool,
}

const fn channel(label: &'static str, name: &'static str, scale: f32, suffix: &'static str) -> Channel {
    Channel { label, name, max: 1.0, scale, decimals: 0, suffix, hue: false }
}

const HUE: Channel = Channel { hue: true, ..channel("H", "Hue", 360.0, "°") };

impl Model {
    pub const ALL: [Model; 5] = [Model::Rgb, Model::Hsv, Model::Hsl, Model::Oklch, Model::Cmyk];

    pub fn name(self) -> &'static str {
        match self {
            Model::Rgb => "RGB",
            Model::Hsv => "HSV",
            Model::Hsl => "HSL",
            Model::Oklch => "LCH",
            Model::Cmyk => "CMYK",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Model::Rgb => "Red, green, blue: the numbers the screen is given",
            Model::Hsv => "Hue, saturation, value: value is the brightest channel",
            Model::Hsl => "Hue, saturation, lightness: white at one end, black at the other",
            Model::Oklch => "OKLCH lightness, chroma, hue: even steps look even, and changing hue keeps the lightness",
            Model::Cmyk => "Cyan, magenta, yellow, black: plain ink arithmetic, not a print profile",
        }
    }

    pub fn channels(self) -> &'static [Channel] {
        const RGB: [Channel; 3] = [channel("R", "Red", 255.0, ""), channel("G", "Green", 255.0, ""), channel("B", "Blue", 255.0, "")];
        const HSV: [Channel; 3] = [HUE, channel("S", "Saturation", 100.0, "%"), channel("V", "Value", 100.0, "%")];
        const HSL: [Channel; 3] = [HUE, channel("S", "Saturation", 100.0, "%"), channel("L", "Lightness", 100.0, "%")];
        const LCH: [Channel; 3] =
            [channel("L", "Lightness", 100.0, "%"), Channel { max: OKLCH_CHROMA_MAX, decimals: 3, ..channel("C", "Chroma", 1.0, "") }, HUE];
        const CMYK: [Channel; 4] = [
            channel("C", "Cyan", 100.0, "%"),
            channel("M", "Magenta", 100.0, "%"),
            channel("Y", "Yellow", 100.0, "%"),
            channel("K", "Black", 100.0, "%"),
        ];
        match self {
            Model::Rgb => &RGB,
            Model::Hsv => &HSV,
            Model::Hsl => &HSL,
            Model::Oklch => &LCH,
            Model::Cmyk => &CMYK,
        }
    }

    /// The sRGB colour these numbers describe. Unused numbers are ignored.
    pub fn to_rgb(self, v: [f32; 4]) -> [f32; 3] {
        let three = [v[0], v[1], v[2]];
        match self {
            Model::Rgb => three,
            Model::Hsv => hsv_to_rgb(three),
            Model::Hsl => hsl_to_rgb(three),
            Model::Oklch => oklch_to_rgb(three),
            Model::Cmyk => cmyk_to_rgb(v),
        }
    }

    /// The numbers that describe an sRGB colour in this model; the fourth
    /// is 0 where the model has three.
    pub fn numbers(self, rgb: [f32; 3]) -> [f32; 4] {
        let four = |v: [f32; 3]| [v[0], v[1], v[2], 0.0];
        match self {
            Model::Rgb => four(rgb),
            Model::Hsv => four(rgb_to_hsv(rgb)),
            Model::Hsl => four(rgb_to_hsl(rgb)),
            Model::Oklch => four(rgb_to_oklch(rgb)),
            Model::Cmyk => rgb_to_cmyk(rgb),
        }
    }
}

/// One colour as every model describes it.
///
/// RGB alone forgets things the other models' controls need: a grey has no
/// hue, black has no saturation, and several CMYK mixes make the same
/// colour. So each model keeps its own numbers, and they are only replaced
/// when they stop describing the colour — and then only the ones the new
/// colour actually defines.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorState {
    rgb: [f32; 3],
    hsv: [f32; 4],
    hsl: [f32; 4],
    lch: [f32; 4],
    cmyk: [f32; 4],
}

impl ColorState {
    pub fn new(c: Rgba) -> Self {
        let rgb = [c.r, c.g, c.b];
        Self {
            rgb,
            hsv: Model::Hsv.numbers(rgb),
            hsl: Model::Hsl.numbers(rgb),
            lch: Model::Oklch.numbers(rgb),
            cmyk: Model::Cmyk.numbers(rgb),
        }
    }

    pub fn rgba(&self) -> Rgba {
        Rgba::rgb(self.rgb[0], self.rgb[1], self.rgb[2])
    }

    /// The colour's numbers in `model`; the fourth is 0 where unused.
    pub fn get(&self, model: Model) -> [f32; 4] {
        match model {
            Model::Rgb => [self.rgb[0], self.rgb[1], self.rgb[2], 0.0],
            Model::Hsv => self.hsv,
            Model::Hsl => self.hsl,
            Model::Oklch => self.lch,
            Model::Cmyk => self.cmyk,
        }
    }

    /// Set the colour by one model's numbers, which are kept exactly as
    /// given (within their ranges) even where they say more than the
    /// colour does.
    pub fn set(&mut self, model: Model, mut v: [f32; 4]) {
        for (x, ch) in v.iter_mut().zip(model.channels()) {
            *x = if x.is_finite() { x.clamp(0.0, ch.max) } else { 0.0 };
        }
        if model.channels().len() < 4 {
            v[3] = 0.0;
        }
        self.rgb = model.to_rgb(v).map(|x| x.clamp(0.0, 1.0));
        match model {
            Model::Rgb => {}
            Model::Hsv => self.hsv = v,
            Model::Hsl => self.hsl = v,
            Model::Oklch => self.lch = v,
            Model::Cmyk => self.cmyk = v,
        }
        self.follow(Some(model));
    }

    /// Set the colour from outside the picker (a swatch, the image…).
    pub fn set_rgb(&mut self, c: Rgba) {
        self.rgb = [c.r, c.g, c.b].map(|x| if x.is_finite() { x.clamp(0.0, 1.0) } else { 0.0 });
        self.follow(None);
    }

    /// Bring every model but `edited` up to date with `rgb`.
    fn follow(&mut self, edited: Option<Model>) {
        const EPS: f32 = 1e-4;
        let rgb = self.rgb;
        let stale = |model: Model, v: [f32; 4]| {
            let now = model.to_rgb(v);
            edited != Some(model) && (0..3).any(|i| (now[i] - rgb[i]).abs() > 1e-3)
        };
        if stale(Model::Hsv, self.hsv) {
            let [h, s, v] = rgb_to_hsv(rgb);
            if v > EPS {
                if s > EPS {
                    self.hsv[0] = h;
                }
                self.hsv[1] = s;
            }
            self.hsv[2] = v;
        }
        if stale(Model::Hsl, self.hsl) {
            let [h, s, l] = rgb_to_hsl(rgb);
            if l > EPS && l < 1.0 - EPS {
                if s > EPS {
                    self.hsl[0] = h;
                }
                self.hsl[1] = s;
            }
            self.hsl[2] = l;
        }
        if stale(Model::Oklch, self.lch) {
            let [l, c, h] = rgb_to_oklch(rgb);
            // Rounding leaves a grey with a trace of chroma and a random hue.
            if c > 2e-3 {
                self.lch[1] = c;
                self.lch[2] = h;
            } else {
                self.lch[1] = 0.0;
            }
            self.lch[0] = l;
        }
        if stale(Model::Cmyk, self.cmyk) {
            let [c, m, y, k] = rgb_to_cmyk(rgb);
            if k < 1.0 - EPS {
                self.cmyk = [c, m, y, k];
            } else {
                self.cmyk[3] = 1.0;
            }
        }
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

    const SAMPLES: [[f32; 3]; 9] = [
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 1.0],
        [0.2, 0.7, 0.4],
        [0.1, 0.1, 0.9],
        [0.5, 0.5, 0.5],
        [0.0, 0.0, 0.0],
        [1.0, 1.0, 1.0],
        [0.93, 0.31, 0.72],
    ];

    #[test]
    fn every_model_round_trips() {
        for model in Model::ALL {
            for c in SAMPLES {
                let back = model.to_rgb(model.numbers(c));
                for i in 0..3 {
                    assert!((back[i] - c[i]).abs() < 2e-3, "{model:?}: {c:?} -> {back:?}");
                }
            }
        }
    }

    #[test]
    fn hsl_agrees_with_known_values() {
        let near = |a: [f32; 3], b: [f32; 3]| (0..3).all(|i| (a[i] - b[i]).abs() < 1e-4);
        assert!(near(rgb_to_hsl([1.0, 0.0, 0.0]), [0.0, 1.0, 0.5]));
        assert!(near(rgb_to_hsl([0.75, 0.25, 0.25]), [0.0, 0.5, 0.5]));
        assert!(near(hsl_to_rgb([1.0 / 3.0, 1.0, 0.25]), [0.0, 0.5, 0.0]));
        assert!(near(hsl_to_rgb([0.6, 0.7, 1.0]), [1.0, 1.0, 1.0]));
        assert!(near(hsl_to_rgb([0.6, 0.7, 0.0]), [0.0, 0.0, 0.0]));
    }

    #[test]
    fn cmyk_takes_black_out_of_the_inks() {
        let [c, m, y, k] = rgb_to_cmyk([0.5, 0.25, 0.0]);
        assert!((c - 0.0).abs() < 1e-5 && (m - 0.5).abs() < 1e-5 && (y - 1.0).abs() < 1e-5 && (k - 0.5).abs() < 1e-5);
        assert_eq!(rgb_to_cmyk([0.0, 0.0, 0.0]), [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(cmyk_to_rgb([0.0, 0.0, 0.0, 0.0]), [1.0, 1.0, 1.0]);
    }

    #[test]
    fn oklch_agrees_with_published_values() {
        // The primaries as CSS Color 4 gives them in oklch(): L, C, hue°.
        for (rgb, l, c, h) in [
            ([1.0, 0.0, 0.0], 0.628, 0.2577, 29.23),
            ([0.0, 1.0, 0.0], 0.8664, 0.2948, 142.5),
            ([0.0, 0.0, 1.0], 0.452, 0.3132, 264.05),
            ([1.0, 0.0, 1.0], 0.7017, 0.3225, 328.36),
        ] {
            let got = rgb_to_oklch(rgb);
            assert!((got[0] - l).abs() < 2e-3 && (got[1] - c).abs() < 2e-3 && (got[2] * 360.0 - h).abs() < 0.3, "{rgb:?}: {got:?}");
        }
        let white = rgb_to_oklch([1.0, 1.0, 1.0]);
        assert!((white[0] - 1.0).abs() < 1e-3 && white[1] < 1e-3);
        let grey = rgb_to_oklch([0.5, 0.5, 0.5]);
        assert!(grey[1] < 1e-3, "a grey has no chroma: {grey:?}");
    }

    #[test]
    fn oklch_colours_too_vivid_to_show_lose_chroma_only() {
        for (l, h) in [(0.3, 0.1), (0.6, 0.4), (0.8, 0.75), (0.95, 0.3), (0.5, 0.73)] {
            let max = oklch_max_chroma(l, h);
            assert!(max > 0.01 && max < OKLCH_CHROMA_MAX, "{l} {h}: {max}");
            assert!(oklch_in_gamut([l, max, h]) && !oklch_in_gamut([l, max + 0.01, h]));
            // Asking for more gives the most there is, at the same lightness and hue.
            let rgb = oklch_to_rgb([l, 0.4, h]);
            assert!(rgb.iter().all(|v| (0.0..=1.0).contains(v)));
            let back = rgb_to_oklch(rgb);
            assert!((back[0] - l).abs() < 5e-3 && (back[1] - max).abs() < 5e-3 && (back[2] - h).abs() < 5e-3, "{l} {h}: {back:?}");
        }
        assert_eq!(oklch_to_rgb([1.0, 0.3, 0.2]).map(|v| (v * 255.0).round()), [255.0; 3]);
        assert_eq!(oklch_to_rgb([0.0, 0.3, 0.2]).map(|v| (v * 255.0).round()), [0.0; 3]);
    }

    #[test]
    fn a_colour_remembers_what_rgb_forgets() {
        let mut c = ColorState::new(Rgba::rgb(0.2, 0.6, 0.9));
        let hue = c.get(Model::Hsv)[0];
        let lch_hue = c.get(Model::Oklch)[2];
        // Down to black and back up: hue and saturation are still there.
        let mut hsv = c.get(Model::Hsv);
        hsv[2] = 0.0;
        c.set(Model::Hsv, hsv);
        assert_eq!(c.rgba().to_rgb8(), [0, 0, 0]);
        assert_eq!(c.get(Model::Hsv), hsv);
        assert!((c.get(Model::Hsl)[0] - hue).abs() < 1e-4, "HSL keeps its hue through black");
        assert!((c.get(Model::Oklch)[2] - lch_hue).abs() < 1e-4);
        hsv[2] = 0.9;
        c.set(Model::Hsv, hsv);
        assert_eq!(c.rgba().to_rgb8(), Rgba::rgb(0.2, 0.6, 0.9).to_rgb8());
        // A grey from elsewhere keeps the hue too.
        c.set_rgb(Rgba::rgb(0.5, 0.5, 0.5));
        assert!((c.get(Model::Hsv)[0] - hue).abs() < 1e-4 && c.get(Model::Hsv)[1] == 0.0);
        assert!((c.get(Model::Oklch)[2] - lch_hue).abs() < 1e-4 && c.get(Model::Oklch)[1] == 0.0);
    }

    #[test]
    fn numbers_typed_into_one_model_stay_as_typed() {
        let mut c = ColorState::new(Rgba::WHITE);
        // Three inks at half strength make a grey that plain conversion
        // would call 50% black.
        c.set(Model::Cmyk, [0.5, 0.5, 0.5, 0.0]);
        assert_eq!(c.rgba().to_rgb8(), [128, 128, 128]);
        assert_eq!(c.get(Model::Cmyk), [0.5, 0.5, 0.5, 0.0]);
        // Picking the same colour again changes nothing.
        c.set_rgb(Rgba::rgb(0.5, 0.5, 0.5));
        assert_eq!(c.get(Model::Cmyk), [0.5, 0.5, 0.5, 0.0]);
        // A different colour does.
        c.set_rgb(Rgba::rgb(1.0, 0.0, 0.0));
        assert_eq!(c.get(Model::Cmyk), [0.0, 1.0, 1.0, 0.0]);
        // More chroma than the screen has is remembered, shown clipped.
        c.set(Model::Oklch, [0.7, 0.33, 0.4, 0.0]);
        assert_eq!(c.get(Model::Oklch), [0.7, 0.33, 0.4, 0.0]);
        assert!(rgb_to_oklch([c.rgba().r, c.rgba().g, c.rgba().b])[1] < 0.3);
        // Out-of-range and broken numbers are brought into range.
        c.set(Model::Rgb, [2.0, -1.0, f32::NAN, 9.0]);
        assert_eq!(c.rgba().to_rgb8(), [255, 0, 0]);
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
