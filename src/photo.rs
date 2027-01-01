//! Adjustments that a photographer would know: a coloured glass before the
//! lens, more or less light, livelier colours, and black and white.

use crate::blend::{clip_color, lum};
use crate::color::{linear_to_srgb, srgb_to_linear};
use serde::{Deserialize, Serialize};

/// A coloured glass held before the lens.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Glass {
    /// In the image's own colours.
    pub colour: [f32; 3],
    /// How much of its colour there is, from 0 to 1.
    pub density: f32,
    /// Each colour stays as light as it was.
    pub keep_light: bool,
}

impl Default for Glass {
    fn default() -> Self {
        Self { colour: Self::SORTS[0].1.map(|v| v as f32 / 255.0), density: 0.25, keep_light: true }
    }
}

impl Glass {
    /// The usual ones, by what they do.
    pub const SORTS: [(&str, [u8; 3]); 8] = [
        ("Warm", [236, 138, 0]),
        ("Amber", [235, 177, 19]),
        ("Cool", [0, 109, 255]),
        ("Sky", [0, 181, 255]),
        ("Sepia", [172, 122, 51]),
        ("Rose", [227, 24, 120]),
        ("Green", [25, 201, 25]),
        ("Under water", [0, 194, 177]),
    ];

    pub fn of(&self, rgb: [f32; 3]) -> [f32; 3] {
        let out = std::array::from_fn(|c| rgb[c] * (1.0 - (1.0 - self.colour[c]) * self.density));
        if self.keep_light { lit(out, lum(rgb)) } else { out }
    }
}

/// A colour made as light as is asked, as far as there is such a colour.
fn lit(c: [f32; 3], light: f32) -> [f32; 3] {
    let by = light - lum(c);
    clip_color(c.map(|v| v + by)).map(|v| v.clamp(0.0, 1.0))
}

/// More or less light, as if the picture had been taken so.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Exposure {
    /// In stops: each is twice the light.
    pub stops: f32,
    /// Light added everywhere, which shows most in the darks.
    pub offset: f32,
    /// Above 1 lightens the middle.
    pub gamma: f32,
}

impl Default for Exposure {
    fn default() -> Self {
        Self { stops: 0.0, offset: 0.0, gamma: 1.0 }
    }
}

impl Exposure {
    /// `linear` says that the image's numbers are themselves light.
    pub fn of(&self, rgb: [f32; 3], linear: bool) -> [f32; 3] {
        rgb.map(|v| {
            let light = if linear { v } else { srgb_to_linear(v) };
            let light = (light * self.stops.exp2() + self.offset).clamp(0.0, 1.0).powf(1.0 / self.gamma.clamp(0.01, 10.0));
            if linear { light } else { linear_to_srgb(light).clamp(0.0, 1.0) }
        })
    }
}

/// How strong the colours are. Both from −1 to 1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Vibrance {
    /// The weak ones above all, and skin less than others.
    pub vibrance: f32,
    /// All of them alike.
    pub saturation: f32,
}

impl Vibrance {
    pub fn of(&self, rgb: [f32; 3]) -> [f32; 3] {
        let [r, g, b] = rgb;
        let (most, least) = (r.max(g).max(b), r.min(g).min(b));
        if most - least < 1e-6 {
            return rgb;
        }
        let strength = (most - least) / most;
        // Skin is orange: red, then green about midway, then blue.
        let skin = if r >= g && g >= b { 1.0 - (((g - b) / (r - b) - 0.45).abs() / 0.35).min(1.0) } else { 0.0 };
        let weak = if self.vibrance > 0.0 {
            1.0 + self.vibrance * 1.5 * (1.0 - strength) * (1.0 - 0.6 * skin)
        } else {
            1.0 + self.vibrance * (1.0 - 0.6 * strength)
        };
        let all = 1.0 + self.saturation;
        let light = lum(rgb);
        clip_color(rgb.map(|v| light + (v - light) * weak * all)).map(|v| v.clamp(0.0, 1.0))
    }
}

/// A picture in greys, with a say in how light each colour comes out.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Greys {
    /// How light the full colours of [`Greys::NAMES`] become; 1 is white.
    pub parts: [f32; 6],
    /// The colour that the greys are given, in the image's own colours.
    pub tint: Option<[f32; 3]>,
}

impl Default for Greys {
    fn default() -> Self {
        Self { parts: [0.4, 0.6, 0.4, 0.6, 0.2, 0.8], tint: None }
    }
}

impl Greys {
    pub const NAMES: [&str; 6] = ["Reds", "Yellows", "Greens", "Cyans", "Blues", "Magentas"];
    /// The colour of old photographs.
    pub const TINT: [f32; 3] = [225.0 / 255.0, 211.0 / 255.0, 179.0 / 255.0];

    pub fn of(&self, rgb: [f32; 3]) -> [f32; 3] {
        let [r, g, b] = rgb;
        let (most, least) = (r.max(g).max(b), r.min(g).min(b));
        let middle = r + g + b - most - least;
        // So much grey, so much of one light, and so much of two together.
        let one = self.parts[if r == most {
            0
        } else if g == most {
            2
        } else {
            4
        }];
        let two = self.parts[if b == least {
            1
        } else if r == least {
            3
        } else {
            5
        }];
        let grey = (least + (most - middle) * one + (middle - least) * two).clamp(0.0, 1.0);
        self.tint.map_or([grey; 3], |tint| lit(tint, grey))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every_colour() -> impl Iterator<Item = [f32; 3]> {
        (0..9 * 9 * 9).map(|i| [i % 9, i / 9 % 9, i / 81].map(|v| v as f32 / 8.0))
    }

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3)
    }

    #[test]
    fn a_glass_colours_and_keeps_light_if_told_to() {
        let mut glass = Glass { density: 0.5, ..Glass::default() };
        for c in every_colour() {
            let out = glass.of(c);
            assert!((lum(out) - lum(c)).abs() < 2e-3 && out.iter().all(|v| (0.0..=1.0).contains(v)), "{c:?} {out:?}");
            assert!(close(Glass { density: 0.0, ..glass }.of(c), c));
        }
        let [r, _, b] = glass.of([0.5; 3]);
        assert!(r > 0.55 && b < 0.4);
        glass.keep_light = false;
        assert!(close(Glass { density: 1.0, ..glass }.of([1.0; 3]), glass.colour));
        assert!(close(glass.of([0.8, 0.8, 0.0]), [0.8 * (1.0 + glass.colour[0]) / 2.0, 0.8 * (1.0 + glass.colour[1]) / 2.0, 0.0]));
    }

    #[test]
    fn a_stop_is_twice_the_light() {
        let up = Exposure { stops: 1.0, ..Exposure::default() };
        for c in every_colour() {
            assert!(close(Exposure::default().of(c, false), c));
        }
        assert!((srgb_to_linear(up.of([0.5; 3], false)[0]) - 2.0 * srgb_to_linear(0.5)).abs() < 1e-3);
        assert!(close(up.of([0.2, 0.4, 0.9], true), [0.4, 0.8, 1.0]));
        let lifted = Exposure { offset: 0.01, ..Exposure::default() };
        assert!(lifted.of([0.0; 3], false)[0] > 0.05 && lifted.of([0.9; 3], false)[0] < 0.91);
    }

    #[test]
    fn vibrance_is_for_the_weak_colours() {
        let spread = |c: [f32; 3]| c.into_iter().fold(0.0, f32::max) - c.into_iter().fold(1.0, f32::min);
        let more = Vibrance { vibrance: 1.0, saturation: 0.0 };
        let gain = |c: [f32; 3]| spread(more.of(c)) / spread(c);
        assert!(gain([0.4, 0.45, 0.5]) > 2.0 && gain([0.1, 0.2, 0.6]) < 1.3);
        // Skin gains less than a sky as pale.
        assert!(gain([0.7, 0.58, 0.5]) < gain([0.5, 0.58, 0.7]) - 0.2);
        for c in every_colour() {
            assert!(close(Vibrance::default().of(c), c));
            let grey = Vibrance { vibrance: 0.3, saturation: -1.0 }.of(c);
            assert!(spread(grey) < 1e-3 && (lum(grey) - lum(c)).abs() < 1e-3);
            for v in [1.0, -1.0] {
                let out = Vibrance { vibrance: v, saturation: 0.5 }.of(c);
                assert!((lum(out) - lum(c)).abs() < 2e-3, "{c:?}");
            }
        }
    }

    #[test]
    fn greys_by_colour() {
        let greys = Greys { parts: [0.1, 0.2, 0.3, 0.4, 0.5, 0.6], tint: None };
        let full = [[1, 0, 0], [1, 1, 0], [0, 1, 0], [0, 1, 1], [0, 0, 1], [1, 0, 1]];
        for (c, part) in full.into_iter().zip(greys.parts) {
            assert!(close(greys.of(c.map(|v| v as f32)), [part; 3]), "{c:?}");
        }
        assert!(close(greys.of([0.3; 3]), [0.3; 3]) && close(greys.of([0.5, 0.25, 0.0]), [0.025 + 0.05; 3]));
        let old = Greys { tint: Some(Greys::TINT), ..greys };
        let [r, g, b] = old.of([0.5; 3]);
        assert!(r > g && g > b && (lum([r, g, b]) - 0.5).abs() < 1e-3 && close(old.of([1.0; 3]), [1.0; 3]));
    }
}
