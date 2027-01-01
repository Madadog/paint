//! Looking at an image as it is not: in greys, to judge its lights and
//! darks, or as people see it who lack one of the three kinds of cone. Only
//! what is shown changes.

use crate::color::Pf;
use crate::colorspace::{ColorSpace, Standard};
use crate::proof::{Table, Way};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Seen {
    #[default]
    Plain,
    Greys,
    NoRed,
    NoGreen,
    NoBlue,
}

impl Seen {
    pub const ALL: [Seen; 5] = [Seen::Plain, Seen::Greys, Seen::NoRed, Seen::NoGreen, Seen::NoBlue];

    pub fn name(self) -> &'static str {
        match self {
            Seen::Plain => "As it is",
            Seen::Greys => "In greys",
            Seen::NoRed => "Red-blind",
            Seen::NoGreen => "Green-blind",
            Seen::NoBlue => "Blue-blind",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Seen::Plain => "With its own colours",
            Seen::Greys => "How light everything is, without its colour",
            Seen::NoRed => "As the one man in a hundred sees it who has no red cones (protanopia)",
            Seen::NoGreen => "As the one man in a hundred sees it who has no green cones (deuteranopia)",
            Seen::NoBlue => "As the few see it who have no blue cones (tritanopia)",
        }
    }

    /// What it makes of amounts of light in sRGB's primaries. Those for the
    /// colour-blind are from Machado, Oliveira and Fernandes, 2009.
    fn matrix(self) -> Option<[[f32; 3]; 3]> {
        Some(match self {
            Seen::Plain => return None,
            Seen::Greys => [[0.2126, 0.7152, 0.0722]; 3],
            Seen::NoRed => [[0.152286, 1.052583, -0.204868], [0.114503, 0.786281, 0.099216], [-0.003882, -0.048116, 1.051998]],
            Seen::NoGreen => [[0.367322, 0.860646, -0.227968], [0.280085, 0.672501, 0.047413], [-0.011820, 0.042940, 0.968881]],
            Seen::NoBlue => [[1.255528, -0.076749, -0.178779], [-0.078411, 0.930809, 0.147602], [0.004733, 0.691367, 0.303900]],
        })
    }

    /// The way to the screen for an image in `space`, by way of this. `way`
    /// is the one it takes otherwise, which ends in what `screen` shows.
    pub fn through(self, way: Option<Way>, space: &ColorSpace, screen: &ColorSpace) -> Option<Way> {
        let Some(matrix) = self.matrix() else { return way };
        let light = ColorSpace::standard(Standard::LinearSrgb);
        let (there, back) = (screen.converter_to(&light), light.converter_to(screen));
        let table = Table::of(space.is_linear(), |px: &mut Vec<Pf>| {
            if let Some(way) = &way {
                way.floats(px);
            }
            if let Some(there) = &there {
                there.floats(px);
            }
            for p in px.iter_mut() {
                let [r, g, b, a] = *p;
                let [r, g, b] = matrix.map(|m| (m[0] * r + m[1] * g + m[2] * b).clamp(0.0, 1.0));
                *p = [r, g, b, a];
            }
            if let Some(back) = &back {
                back.floats(px);
            }
        });
        Some(Way::Proof(Arc::new(table)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(seen: Seen, space: Standard, screen: Standard, rgb: [f32; 3]) -> [f32; 3] {
        let (space, screen) = (ColorSpace::standard(space), ColorSpace::standard(screen));
        let way = Way::find(&space, &screen, None);
        let mut px = vec![[rgb[0], rgb[1], rgb[2], 1.0]];
        if let Some(way) = seen.through(way, &space, &screen) {
            way.floats(&mut px);
        }
        [px[0][0], px[0][1], px[0][2]]
    }

    #[test]
    fn greys_are_as_light_as_the_colours_were() {
        for (space, screen) in
            [(Standard::Srgb, Standard::Srgb), (Standard::LinearSrgb, Standard::Srgb), (Standard::Srgb, Standard::DisplayP3)]
        {
            for (rgb, grey) in [([0.0; 3], 0.0), ([1.0; 3], 1.0), ([0.5; 3], 0.5), ([1.0, 0.0, 0.0], 0.498), ([0.0, 1.0, 0.0], 0.862)] {
                let c = ColorSpace::standard(space).color_from_srgb(crate::color::Rgba::rgb(rgb[0], rgb[1], rgb[2]));
                let got = look(Seen::Greys, space, screen, [c.r, c.g, c.b]);
                assert!(got.iter().all(|v| (v - grey).abs() < 0.015), "{space:?} {screen:?} {rgb:?} {got:?}");
            }
        }
    }

    #[test]
    fn red_and_green_are_hard_to_tell_apart_without_either_cone() {
        let s = Standard::Srgb;
        let hue = |c: [f32; 3]| (c[0] - c[1]).abs();
        for seen in [Seen::NoRed, Seen::NoGreen] {
            // Two colours that differ in red against green alone.
            let (a, b) = (look(seen, s, s, [0.8, 0.4, 0.2]), look(seen, s, s, [0.45, 0.6, 0.2]));
            assert!(hue(a) < 0.25 && hue(b) < 0.25, "{seen:?} {a:?} {b:?}");
            let white = look(seen, s, s, [1.0; 3]);
            assert!(white.iter().all(|v| *v > 0.985), "{white:?}");
        }
        assert_eq!(look(Seen::Plain, s, s, [0.8, 0.4, 0.2]), [0.8, 0.4, 0.2]);
    }
}
