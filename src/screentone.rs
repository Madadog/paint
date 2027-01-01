//! Screentones: a picture's tones as dots or lines of one size of cell, that
//! are the larger the darker it is there, as in comics and newspapers.

use crate::color::Rgba;
use crate::colorspace::ColorSpace;
use crate::filters::luma;
use serde::{Deserialize, Serialize};
use std::f32::consts::{PI, TAU};
use std::sync::LazyLock;

/// What the tones are made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Marks {
    Dots,
    Lines,
    Waves,
    /// Lines, and in the darks others across them.
    Crossed,
}

impl Marks {
    pub const ALL: [Marks; 4] = [Marks::Dots, Marks::Lines, Marks::Waves, Marks::Crossed];

    pub fn name(self) -> &'static str {
        match self {
            Marks::Dots => "Dots",
            Marks::Lines => "Lines",
            Marks::Waves => "Waves",
            Marks::Crossed => "Crossed lines",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Screentone {
    pub marks: Marks,
    /// From one mark to the next, in pixels.
    pub spacing: f32,
    /// In degrees, anticlockwise.
    pub angle: f32,
    /// So many tones, with plain paper as the lightest, or any for none.
    pub tones: Option<u32>,
    pub colours: Colours,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Colours {
    /// Ink and paper, in sRGB.
    Two([f32; 3], [f32; 3]),
    /// Cyan, magenta, yellow and black, each by itself and at its own angle.
    Printed,
}

impl Colours {
    pub const USUAL: Colours = Colours::Two([0.0; 3], [1.0; 3]);
}

impl Default for Screentone {
    fn default() -> Self {
        Self { marks: Marks::Dots, spacing: 8.0, angle: 45.0, tones: None, colours: Colours::USUAL }
    }
}

/// How finely the sizes of dots are known.
const SIZES: usize = 256;

/// How far from the middle of a dot its edge is, in cells, for each darkness
/// up to a half. It is squared, which goes evenly for small dots.
static EDGES: LazyLock<[f32; SIZES + 1]> = LazyLock::new(|| {
    const SIDE: usize = 192;
    let at = |i: usize| ((i as f32 + 0.5) / SIDE as f32 * TAU).cos();
    let mut all: Vec<f32> = (0..SIDE * SIDE).map(|i| from_middle((at(i % SIDE) + at(i / SIDE)) / 2.0).powi(2)).collect();
    all.sort_unstable_by(f32::total_cmp);
    std::array::from_fn(|i| if i == 0 { 0.0 } else { all[i * all.len() / 2 / SIZES - 1] })
});

/// How far it is from the middle of a dot to where the wave that makes the
/// dots is at a height from −1 to 1: nearly the distance near the middle.
fn from_middle(height: f32) -> f32 {
    (1.0 - height).max(0.0).sqrt() / PI
}

/// How much of a pixel `off` from the middle of a line is in it, both of
/// them in pixels.
fn line(off: f32, width: f32) -> f32 {
    let half = width / 2.0;
    ((off + 0.5).min(half) - (off - 0.5).max(-half)).clamp(0.0, 1.0)
}

/// As [`line()`], for one of many lines: `v` is in cells of `spacing` pixels.
/// They take up this `part` of it all.
fn lines(v: f32, part: f32, spacing: f32) -> f32 {
    let off = (v - v.round()).abs();
    // Past the half, the gaps are what is counted.
    if part <= 0.5 { line(off * spacing, part * spacing) } else { 1.0 - line((0.5 - off) * spacing, (1.0 - part) * spacing) }
}

/// The same for dots that take up a part of a square cell.
fn dots(u: f32, v: f32, part: f32, spacing: f32) -> f32 {
    let height = ((u * TAU).cos() + (v * TAU).cos()) / 2.0;
    let (height, part, light) = if part <= 0.5 { (height, part, false) } else { (-height, 1.0 - part, true) };
    let at = part.max(0.0) * 2.0 * SIZES as f32;
    let i = (at as usize).min(SIZES - 1);
    let edge = (EDGES[i] + (EDGES[i + 1] - EDGES[i]) * (at - i as f32)).sqrt();
    // A dot smaller than a pixel only shades it.
    let small = (part * spacing * spacing).min(1.0);
    let off = from_middle(height);
    // Further out the distance goes up more slowly than it should, which
    // would make the edge wide.
    let pace = ((u * TAU).sin().hypot((v * TAU).sin()) / (TAU * off).max(1e-3)).clamp(0.3, 1.0);
    let in_dot = ((edge - off) * spacing / pace + 0.5).clamp(0.0, 1.0) * small;
    if light { 1.0 - in_dot } else { in_dot }
}

impl Screentone {
    /// How much ink there is at a pixel for how dark it is, with the marks
    /// turned by so much from how they are set.
    fn ink(&self, dark: f32, [x, y]: [i32; 2], (sin, cos): (f32, f32)) -> f32 {
        let mut dark = dark.clamp(0.0, 1.0);
        if let Some(tones) = self.tones {
            let steps = (tones.clamp(2, 64) - 1) as f32;
            dark = (dark * steps).round() / steps;
        }
        // Those that are so are so to the last pixel.
        if dark < 0.002 || dark > 0.998 {
            return dark.round();
        }
        let spacing = self.spacing.clamp(2.0, 2000.0);
        let (x, y) = ((x as f32 + 0.5) / spacing, (y as f32 + 0.5) / spacing);
        let (u, v) = (x * cos - y * sin, x * sin + y * cos);
        match self.marks {
            Marks::Dots => dots(u, v, dark, spacing),
            Marks::Lines => lines(v, dark, spacing),
            Marks::Waves => {
                let turn = u * TAU / 4.0;
                // Across a slope a line looks thinner than it is.
                let slant = (0.3 * TAU / 4.0 * turn.cos()).hypot(1.0);
                lines(v + 0.3 * turn.sin(), dark, spacing / slant)
            }
            Marks::Crossed => {
                // The others begin where the first are wide enough.
                const FROM: f32 = 0.3;
                let much = ((dark - FROM) / (1.0 - FROM)).max(0.0);
                let second = (1.0 - (1.0 - dark).sqrt()) * much.sqrt();
                let first = 1.0 - (1.0 - dark) / (1.0 - second);
                1.0 - (1.0 - lines(v, first, spacing)) * (1.0 - lines(u, second, spacing))
            }
        }
    }

    /// What it makes of a colour of an image in `space`, and of where that is.
    pub fn recolour(&self, space: &ColorSpace) -> impl Fn([f32; 3], [i32; 2]) -> [f32; 3] + Sync + use<> {
        let tone = *self;
        let [ink, paper] = match self.colours {
            Colours::Two(ink, paper) => [ink, paper],
            Colours::Printed => [[0.0; 3], [1.0; 3]],
        }
        .map(|[r, g, b]| {
            let c = space.color_from_srgb(Rgba::rgb(r, g, b));
            [c.r, c.g, c.b]
        });
        // Black at the angle that is set, and the others about it.
        let turns = [0.0f32, -30.0, 30.0, -45.0].map(|off| (self.angle + off).to_radians().sin_cos());
        move |rgb, at| match tone.colours {
            Colours::Two(..) => {
                let part = tone.ink(1.0 - luma(rgb), at, turns[0]);
                std::array::from_fn(|c| paper[c] + (ink[c] - paper[c]) * part)
            }
            Colours::Printed => {
                let most = rgb[0].max(rgb[1]).max(rgb[2]).clamp(0.0, 1.0);
                let black = tone.ink(1.0 - most, at, turns[0]);
                std::array::from_fn(|c| {
                    let part = if most > 0.0 { 1.0 - rgb[c].max(0.0) / most } else { 0.0 };
                    (1.0 - tone.ink(part, at, turns[c + 1])) * (1.0 - black)
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mean(tone: Screentone, grey: f32) -> f32 {
        let f = tone.recolour(&ColorSpace::srgb());
        let side = 200;
        (0..side * side).map(|i| f([grey; 3], [i % side, i / side])[0]).sum::<f32>() / (side * side) as f32
    }

    #[test]
    fn there_is_as_much_ink_as_it_is_dark() {
        for marks in Marks::ALL {
            // The fewer pixels there are to a mark, the less exactly.
            for (spacing, off) in [(4.0, 0.07), (9.7, 0.025), (25.0, 0.025)] {
                for angle in [0.0, 45.0, 17.0] {
                    let tone = Screentone { marks, spacing, angle, ..Default::default() };
                    for i in 0..=20 {
                        let grey = i as f32 / 20.0;
                        let got = mean(tone, grey);
                        assert!((got - grey).abs() < off, "{tone:?} at {grey}: {got}");
                    }
                    assert_eq!((mean(tone, 0.0), mean(tone, 1.0)), (0.0, 1.0));
                }
            }
        }
    }

    #[test]
    fn marks_are_of_ink_on_paper() {
        let tone = Screentone { spacing: 20.0, colours: Colours::Two([0.0, 0.0, 1.0], [1.0, 1.0, 0.0]), ..Default::default() };
        let f = tone.recolour(&ColorSpace::srgb());
        let all: Vec<_> = (0..1600).map(|i| f([0.6; 3], [i % 40, i / 40])).collect();
        let of = |c: [f32; 3]| all.iter().filter(|p| **p == c).count();
        let (ink, paper) = (of([0.0, 0.0, 1.0]), of([1.0, 1.0, 0.0]));
        assert!(ink > 450 && paper > 700 && ink + paper > 1180, "{ink} {paper}");
    }

    #[test]
    fn few_tones_are_few_sizes_of_dot() {
        let tone = Screentone { tones: Some(3), ..Default::default() };
        assert_eq!(mean(tone, 0.9), 1.0);
        assert!((mean(tone, 0.7) - 0.5).abs() < 0.03 && mean(tone, 0.7) == mean(tone, 0.4));
    }

    #[test]
    fn printed_colours_come_out_much_as_they_were() {
        let tone = Screentone { colours: Colours::Printed, spacing: 6.0, ..Default::default() };
        let f = tone.recolour(&ColorSpace::srgb());
        for rgb in [[1.0, 0.0, 0.0], [1.0, 1.0, 1.0], [0.0; 3], [0.8, 0.5, 0.2]] {
            let side = 180;
            let mut sum = [0.0f32; 3];
            for i in 0..side * side {
                let p = f(rgb, [i % side, i / side]);
                (0..3).for_each(|c| sum[c] += p[c] / (side * side) as f32);
            }
            assert!(sum.iter().zip(rgb).all(|(a, b)| (a - b).abs() < 0.04), "{rgb:?} {sum:?}");
        }
    }
}
