//! Blend modes, following the W3C Compositing and Blending formulas, adapted
//! to premultiplied pixels.

use crate::brush::tips::hash2;
use crate::color::Pf;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum BlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Add,
    Subtract,
    Hue,
    Saturation,
    Color,
    Luminosity,
    LinearBurn,
    DarkerColor,
    LighterColor,
    VividLight,
    LinearLight,
    PinLight,
    HardMix,
    Divide,
    Dissolve,
    GrainExtract,
    GrainMerge,
}

impl BlendMode {
    /// In the order they are listed: those that darken, those that lighten,
    /// those that do both, those that compare, and those of colour.
    pub const ALL: [BlendMode; 29] = [
        BlendMode::Normal,
        BlendMode::Dissolve,
        BlendMode::Darken,
        BlendMode::Multiply,
        BlendMode::ColorBurn,
        BlendMode::LinearBurn,
        BlendMode::DarkerColor,
        BlendMode::Lighten,
        BlendMode::Screen,
        BlendMode::ColorDodge,
        BlendMode::Add,
        BlendMode::LighterColor,
        BlendMode::Overlay,
        BlendMode::SoftLight,
        BlendMode::HardLight,
        BlendMode::VividLight,
        BlendMode::LinearLight,
        BlendMode::PinLight,
        BlendMode::HardMix,
        BlendMode::Difference,
        BlendMode::Exclusion,
        BlendMode::Subtract,
        BlendMode::Divide,
        BlendMode::GrainExtract,
        BlendMode::GrainMerge,
        BlendMode::Hue,
        BlendMode::Saturation,
        BlendMode::Color,
        BlendMode::Luminosity,
    ];

    /// Whether a list of them has a line before this one.
    pub fn begins_a_kind(self) -> bool {
        matches!(self, BlendMode::Darken | BlendMode::Lighten | BlendMode::Overlay | BlendMode::Difference | BlendMode::Hue)
    }

    pub fn name(self) -> &'static str {
        match self {
            BlendMode::Normal => "Normal",
            BlendMode::Multiply => "Multiply",
            BlendMode::Screen => "Screen",
            BlendMode::Overlay => "Overlay",
            BlendMode::Darken => "Darken",
            BlendMode::Lighten => "Lighten",
            BlendMode::ColorDodge => "Colour Dodge",
            BlendMode::ColorBurn => "Colour Burn",
            BlendMode::HardLight => "Hard Light",
            BlendMode::SoftLight => "Soft Light",
            BlendMode::Difference => "Difference",
            BlendMode::Exclusion => "Exclusion",
            BlendMode::Add => "Add",
            BlendMode::Subtract => "Subtract",
            BlendMode::Hue => "Hue",
            BlendMode::Saturation => "Saturation",
            BlendMode::Color => "Colour",
            BlendMode::Luminosity => "Luminosity",
            BlendMode::LinearBurn => "Linear Burn",
            BlendMode::DarkerColor => "Darker Colour",
            BlendMode::LighterColor => "Lighter Colour",
            BlendMode::VividLight => "Vivid Light",
            BlendMode::LinearLight => "Linear Light",
            BlendMode::PinLight => "Pin Light",
            BlendMode::HardMix => "Hard Mix",
            BlendMode::Divide => "Divide",
            BlendMode::Dissolve => "Dissolve",
            BlendMode::GrainExtract => "Grain Extract",
            BlendMode::GrainMerge => "Grain Merge",
        }
    }

    /// The `composite-op` name used by OpenRaster.
    pub fn svg_name(self) -> &'static str {
        match self {
            BlendMode::Normal => "svg:src-over",
            BlendMode::Multiply => "svg:multiply",
            BlendMode::Screen => "svg:screen",
            BlendMode::Overlay => "svg:overlay",
            BlendMode::Darken => "svg:darken",
            BlendMode::Lighten => "svg:lighten",
            BlendMode::ColorDodge => "svg:color-dodge",
            BlendMode::ColorBurn => "svg:color-burn",
            BlendMode::HardLight => "svg:hard-light",
            BlendMode::SoftLight => "svg:soft-light",
            BlendMode::Difference => "svg:difference",
            BlendMode::Exclusion => "svg:exclusion",
            BlendMode::Add => "svg:plus",
            BlendMode::Subtract => "specks:subtract",
            BlendMode::Hue => "svg:hue",
            BlendMode::Saturation => "svg:saturation",
            BlendMode::Color => "svg:color",
            BlendMode::Luminosity => "svg:luminosity",
            BlendMode::LinearBurn => "specks:linear-burn",
            BlendMode::DarkerColor => "specks:darker-color",
            BlendMode::LighterColor => "specks:lighter-color",
            BlendMode::VividLight => "specks:vivid-light",
            BlendMode::LinearLight => "specks:linear-light",
            BlendMode::PinLight => "specks:pin-light",
            BlendMode::HardMix => "specks:hard-mix",
            BlendMode::Divide => "specks:divide",
            BlendMode::Dissolve => "specks:dissolve",
            BlendMode::GrainExtract => "specks:grain-extract",
            BlendMode::GrainMerge => "specks:grain-merge",
        }
    }

    pub fn from_svg_name(s: &str) -> BlendMode {
        // What files called it when the program was called Daub.
        let s = if s == "daub:subtract" { BlendMode::Subtract.svg_name() } else { s };
        // And what Krita calls those that the standard has not.
        if let Some(own) = s.strip_prefix("krita:") {
            return crate::krita::blend_of(own);
        }
        BlendMode::ALL.into_iter().find(|m| m.svg_name() == s).unwrap_or(BlendMode::Normal)
    }
}

#[inline(always)]
fn separable(mode: BlendMode, cb: f32, cs: f32) -> f32 {
    match mode {
        // Which pixels show is settled before it gets here.
        BlendMode::Normal | BlendMode::Dissolve => cs,
        BlendMode::GrainExtract => (cb - cs + 0.5).clamp(0.0, 1.0),
        BlendMode::GrainMerge => (cb + cs - 0.5).clamp(0.0, 1.0),
        BlendMode::Multiply => cb * cs,
        BlendMode::Screen => cb + cs - cb * cs,
        BlendMode::Overlay => hard_light(cs, cb),
        BlendMode::Darken => cb.min(cs),
        BlendMode::Lighten => cb.max(cs),
        BlendMode::ColorDodge => dodge(cb, cs),
        BlendMode::ColorBurn => burn(cb, cs),
        BlendMode::LinearBurn => (cb + cs - 1.0).max(0.0),
        BlendMode::VividLight => {
            if cs <= 0.5 {
                burn(cb, 2.0 * cs)
            } else {
                dodge(cb, 2.0 * cs - 1.0)
            }
        }
        BlendMode::LinearLight => (cb + 2.0 * cs - 1.0).clamp(0.0, 1.0),
        BlendMode::PinLight => cb.clamp(2.0 * cs - 1.0, 2.0 * cs),
        BlendMode::HardMix => {
            if cb + cs >= 1.0 {
                1.0
            } else {
                0.0
            }
        }
        BlendMode::Divide => {
            if cs <= 0.0 {
                if cb > 0.0 { 1.0 } else { 0.0 }
            } else {
                (cb / cs).min(1.0)
            }
        }
        BlendMode::HardLight => hard_light(cb, cs),
        BlendMode::SoftLight => {
            if cs <= 0.5 {
                cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb)
            } else {
                let d = if cb <= 0.25 { ((16.0 * cb - 12.0) * cb + 4.0) * cb } else { cb.sqrt() };
                cb + (2.0 * cs - 1.0) * (d - cb)
            }
        }
        BlendMode::Difference => (cb - cs).abs(),
        BlendMode::Exclusion => cb + cs - 2.0 * cb * cs,
        BlendMode::Add => (cb + cs).min(1.0),
        BlendMode::Subtract => (cb - cs).max(0.0),
        // Non-separable modes are handled elsewhere.
        BlendMode::Hue
        | BlendMode::Saturation
        | BlendMode::Color
        | BlendMode::Luminosity
        | BlendMode::DarkerColor
        | BlendMode::LighterColor => cs,
    }
}

#[inline(always)]
fn dodge(cb: f32, cs: f32) -> f32 {
    if cb <= 0.0 {
        0.0
    } else if cs >= 1.0 {
        1.0
    } else {
        (cb / (1.0 - cs)).min(1.0)
    }
}

#[inline(always)]
fn burn(cb: f32, cs: f32) -> f32 {
    if cb >= 1.0 {
        1.0
    } else if cs <= 0.0 {
        0.0
    } else {
        1.0 - ((1.0 - cb) / cs).min(1.0)
    }
}

#[inline(always)]
fn hard_light(cb: f32, cs: f32) -> f32 {
    // Multiply with 2·cs below mid grey, screen with 2·cs − 1 above it.
    if cs <= 0.5 { cb * 2.0 * cs } else { 1.0 - (1.0 - cb) * (2.0 - 2.0 * cs) }
}

#[inline]
pub fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

pub fn clip_color(mut c: [f32; 3]) -> [f32; 3] {
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    if n < 0.0 {
        let d = l - n;
        if d > 1e-9 {
            for v in &mut c {
                *v = l + (*v - l) * l / d;
            }
        }
    }
    if x > 1.0 {
        let d = x - l;
        if d > 1e-9 {
            for v in &mut c {
                *v = l + (*v - l) * (1.0 - l) / d;
            }
        }
    }
    c
}

fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    clip_color([c[0] + d, c[1] + d, c[2] + d])
}

fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let mut idx = [0usize, 1, 2];
    idx.sort_by(|&a, &b| c[a].total_cmp(&c[b]));
    let [lo, mid, hi] = idx;
    let mut out = [0.0; 3];
    if c[hi] > c[lo] {
        out[mid] = (c[mid] - c[lo]) * s / (c[hi] - c[lo]);
        out[hi] = s;
    }
    out
}

fn non_separable(mode: BlendMode, cb: [f32; 3], cs: [f32; 3]) -> [f32; 3] {
    match mode {
        BlendMode::Hue => set_lum(set_sat(cs, sat(cb)), lum(cb)),
        BlendMode::Saturation => set_lum(set_sat(cb, sat(cs)), lum(cb)),
        BlendMode::Color => set_lum(cs, lum(cb)),
        BlendMode::Luminosity => set_lum(cb, lum(cs)),
        BlendMode::DarkerColor if lum(cb) < lum(cs) => cb,
        BlendMode::LighterColor if lum(cb) > lum(cs) => cb,
        _ => cs,
    }
}

/// The same as [`blend`] at a place of the image, which one mode goes by: in
/// Dissolve a pixel shows whole or not at all, by a chance as great as it is
/// opaque, and always the same one at the same place.
#[inline(always)]
pub fn blend_at(dst: Pf, src: Pf, mode: BlendMode, atop: bool, at: impl FnOnce() -> [i32; 2]) -> Pf {
    if mode != BlendMode::Dissolve {
        return blend(dst, src, mode, atop);
    }
    let [x, y] = at();
    if src[3] <= hash2(x, y, 0x5eed) {
        return dst;
    }
    blend(dst, src.map(|v| v / src[3]), BlendMode::Normal, atop)
}

/// Composite premultiplied `src` onto premultiplied backdrop `dst`.
///
/// With `atop`, the result keeps the backdrop's alpha (source-atop), which is
/// how alpha-locked layers are painted.
#[inline]
pub fn blend(dst: Pf, src: Pf, mode: BlendMode, atop: bool) -> Pf {
    let sa = src[3];
    if sa <= 0.0 {
        return dst;
    }
    let ba = dst[3];
    if mode == BlendMode::Normal {
        return if atop {
            let k = 1.0 - sa;
            [src[0] * ba + dst[0] * k, src[1] * ba + dst[1] * k, src[2] * ba + dst[2] * k, ba]
        } else {
            let k = 1.0 - sa;
            [src[0] + dst[0] * k, src[1] + dst[1] * k, src[2] + dst[2] * k, sa + ba * k]
        };
    }
    if ba <= 0.0 {
        return if atop { dst } else { src };
    }
    let cs = [src[0] / sa, src[1] / sa, src[2] / sa];
    let cb = [dst[0] / ba, dst[1] / ba, dst[2] / ba];
    let mixed = match mode {
        BlendMode::Hue
        | BlendMode::Saturation
        | BlendMode::Color
        | BlendMode::Luminosity
        | BlendMode::DarkerColor
        | BlendMode::LighterColor => non_separable(mode, cb, cs),
        _ => [separable(mode, cb[0], cs[0]), separable(mode, cb[1], cs[1]), separable(mode, cb[2], cs[2])],
    };
    let both = sa * ba;
    let keep_dst = 1.0 - sa;
    if atop {
        [both * mixed[0] + keep_dst * dst[0], both * mixed[1] + keep_dst * dst[1], both * mixed[2] + keep_dst * dst[2], ba]
    } else {
        let keep_src = 1.0 - ba;
        [
            both * mixed[0] + keep_src * src[0] + keep_dst * dst[0],
            both * mixed[1] + keep_src * src[1] + keep_dst * dst[1],
            both * mixed[2] + keep_src * src[2] + keep_dst * dst[2],
            sa + ba - both,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Pf, b: Pf) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5)
    }

    #[test]
    fn normal_over_opaque_and_half() {
        let white = [1.0, 1.0, 1.0, 1.0];
        let red = [1.0, 0.0, 0.0, 1.0];
        assert!(close(blend(white, red, BlendMode::Normal, false), red));
        let half_red = [0.5, 0.0, 0.0, 0.5];
        assert!(close(blend(white, half_red, BlendMode::Normal, false), [1.0, 0.5, 0.5, 1.0]));
        assert!(close(blend([0.0; 4], half_red, BlendMode::Normal, false), half_red));
    }

    #[test]
    fn atop_keeps_backdrop_alpha() {
        let dst = [0.2, 0.2, 0.2, 0.4];
        for mode in BlendMode::ALL {
            let out = blend(dst, [0.0, 0.6, 0.0, 0.6], mode, true);
            assert!((out[3] - 0.4).abs() < 1e-6, "{mode:?}");
        }
        // Painting on nothing stays nothing.
        assert_eq!(blend([0.0; 4], [1.0, 0.0, 0.0, 1.0], BlendMode::Normal, true), [0.0; 4]);
    }

    #[test]
    fn separable_modes_on_opaque_pixels() {
        let b = [0.5, 0.25, 1.0, 1.0];
        let s = [0.5, 0.5, 0.5, 1.0];
        assert!(close(blend(b, s, BlendMode::Multiply, false), [0.25, 0.125, 0.5, 1.0]));
        assert!(close(blend(b, s, BlendMode::Screen, false), [0.75, 0.625, 1.0, 1.0]));
        assert!(close(blend(b, s, BlendMode::Darken, false), [0.5, 0.25, 0.5, 1.0]));
        assert!(close(blend(b, s, BlendMode::Lighten, false), [0.5, 0.5, 1.0, 1.0]));
        assert!(close(blend(b, s, BlendMode::Difference, false), [0.0, 0.25, 0.5, 1.0]));
        assert!(close(blend(b, s, BlendMode::Add, false), [1.0, 0.75, 1.0, 1.0]));
        assert!(close(blend(b, s, BlendMode::LinearBurn, false), [0.0, 0.0, 0.5, 1.0]));
        assert!(close(blend(b, s, BlendMode::Divide, false), [1.0, 0.5, 1.0, 1.0]));
        assert!(close(blend(b, s, BlendMode::LinearLight, false), b) && close(blend(b, s, BlendMode::VividLight, false), b));
        assert!(close(blend(b, s, BlendMode::PinLight, false), b));
        assert!(close(blend(b, s, BlendMode::HardMix, false), [1.0, 0.0, 1.0, 1.0]));
        assert!(close(blend(b, s, BlendMode::GrainMerge, false), b) && close(blend(b, s, BlendMode::GrainExtract, false), b));
        // These take one colour or the other, whole.
        assert!(close(blend(b, s, BlendMode::DarkerColor, false), if lum([0.5, 0.25, 1.0]) < 0.5 { b } else { s }));
        assert!(close(blend(b, s, BlendMode::LighterColor, false), if lum([0.5, 0.25, 1.0]) > 0.5 { b } else { s }));
        // Hard light with mid grey is the identity; so is overlay of grey over grey.
        assert!(close(blend(b, s, BlendMode::HardLight, false), b));
    }

    #[test]
    fn blending_over_transparent_gives_source() {
        let s = [0.1, 0.2, 0.3, 0.5];
        for mode in BlendMode::ALL {
            assert!(close(blend([0.0; 4], s, mode, false), s), "{mode:?}");
        }
    }

    #[test]
    fn results_stay_premultiplied() {
        let b = [0.3, 0.1, 0.05, 0.35];
        let s = [0.2, 0.45, 0.0, 0.5];
        for mode in BlendMode::ALL {
            let o = blend(b, s, mode, false);
            for c in 0..3 {
                assert!(o[c] >= -1e-5 && o[c] <= o[3] + 1e-5, "{mode:?}: {o:?}");
            }
        }
    }

    #[test]
    fn luminosity_and_color_are_complementary() {
        let b = [0.8, 0.2, 0.1, 1.0];
        let s = [0.1, 0.3, 0.9, 1.0];
        let color = blend(b, s, BlendMode::Color, false);
        assert!((lum([color[0], color[1], color[2]]) - lum([b[0], b[1], b[2]])).abs() < 1e-4);
        let l = blend(b, s, BlendMode::Luminosity, false);
        assert!((lum([l[0], l[1], l[2]]) - lum([s[0], s[1], s[2]])).abs() < 1e-4);
    }

    #[test]
    fn what_dissolves_is_all_there_or_not_at_all() {
        let under = [0.2, 0.4, 0.6, 1.0];
        let one = |x: i32, a: f32| blend_at(under, [a, 0.0, 0.0, a], BlendMode::Dissolve, false, || [x % 100, x / 100]);
        let there = |a: f32| (0..10_000).filter(|x| close(one(*x, a), [1.0, 0.0, 0.0, 1.0])).count();
        assert!((2800..3200).contains(&there(0.3)) && there(1.0) == 10_000 && there(0.0) == 0);
        assert!((0..10_000).all(|x| one(x, 0.5) == under || close(one(x, 0.5), [1.0, 0.0, 0.0, 1.0])));
    }

    #[test]
    fn svg_names_roundtrip() {
        for m in BlendMode::ALL {
            assert_eq!(BlendMode::from_svg_name(m.svg_name()), m);
        }
        assert_eq!(BlendMode::from_svg_name("krita:linear_burn"), BlendMode::LinearBurn);
        assert_eq!(BlendMode::from_svg_name("something-else"), BlendMode::Normal);
    }
}
