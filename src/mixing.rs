//! Adjustments that shift colours about: a balance between opposites, inks
//! added to some colours only, and channels mixed from one another.

use crate::color::{hsl_to_rgb, rgb_to_hsl};
use serde::{Deserialize, Serialize};

/// More or less red, green and blue in the dark, the middling and the light
/// parts. All from −1 to 1; below nothing it is the opposite colour that
/// comes in: cyan, magenta and yellow.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Balance {
    pub darks: [f32; 3],
    pub middles: [f32; 3],
    pub lights: [f32; 3],
    /// Each colour stays as light as it was.
    pub keep_light: bool,
}

impl Default for Balance {
    fn default() -> Self {
        Self { darks: [0.0; 3], middles: [0.0; 3], lights: [0.0; 3], keep_light: true }
    }
}

impl Balance {
    pub const NAMES: [&str; 3] = ["Darks", "Middles", "Lights"];

    pub fn part(&mut self, i: usize) -> &mut [f32; 3] {
        [&mut self.darks, &mut self.middles, &mut self.lights][i.min(2)]
    }

    pub fn of(&self, rgb: [f32; 3]) -> [f32; 3] {
        let [h, s, light] = rgb_to_hsl(rgb);
        // How dark, middling and light it is: each goes over into the next
        // about a third from its end of the range.
        let dark = (0.5 - (light - 1.0 / 3.0) * 4.0).clamp(0.0, 1.0);
        let bright = (0.5 + (light - 2.0 / 3.0) * 4.0).clamp(0.0, 1.0);
        let middling = (1.0 - dark) * (1.0 - bright);
        let out: [f32; 3] = std::array::from_fn(|c| {
            (rgb[c] + 0.7 * (self.darks[c] * dark + self.middles[c] * middling + self.lights[c] * bright)).clamp(0.0, 1.0)
        });
        if !self.keep_light || out == rgb {
            return out;
        }
        let [hue, strength, now] = rgb_to_hsl(out);
        // Black and white have no hue to give back.
        if now <= 0.0 || now >= 1.0 { hsl_to_rgb([h, s, light]) } else { hsl_to_rgb([hue, strength, light]) }
    }
}

/// Ink added to or taken from some colours and not from others, as it is
/// done for print.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Inks {
    /// Cyan, magenta, yellow and black, each from −1 to 1, for the colours
    /// of [`Inks::NAMES`].
    pub inks: [[f32; 4]; 9],
    /// The shares are of all the ink there could be, not of what is there.
    pub absolute: bool,
}

impl Inks {
    pub const NAMES: [&str; 9] = ["Reds", "Yellows", "Greens", "Cyans", "Blues", "Magentas", "Whites", "Greys", "Blacks"];

    pub fn of(&self, rgb: [f32; 3]) -> [f32; 3] {
        let [r, g, b] = rgb;
        let (most, least) = (r.max(g).max(b), r.min(g).min(b));
        let middle = r + g + b - most - least;
        // How far it is one of the first three colours of light, and how far
        // one of the mixtures of two of them.
        let (one, two) = (most - middle, middle - least);
        let part = |is: bool, by: f32| if is { by } else { 0.0 };
        let parts = [
            part(r == most, one),
            part(b == least, two),
            part(g == most, one),
            part(r == least, two),
            part(b == most, one),
            part(g == least, two),
            (least - 0.5).max(0.0) * 2.0,
            (1.0 - (most - 0.5).abs() - (least - 0.5).abs()).max(0.0),
            (0.5 - most).max(0.0) * 2.0,
        ];
        std::array::from_fn(|c| {
            let v = rgb[c];
            let by = parts.iter().zip(&self.inks).filter(|(part, _)| **part > 0.0).map(|(part, ink)| {
                let (own, black) = (ink[c], ink[3]);
                let change = (-1.0 - own) * black - own;
                let change = if self.absolute { change } else { change * (1.0 - v) };
                change.clamp(-v, 1.0 - v) * part
            });
            (v + by.sum::<f32>()).clamp(0.0, 1.0)
        })
    }
}

/// Each channel made anew of so much red, green and blue, and a fourth
/// number that is added whatever the colour: 1 is all of it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mixer {
    pub channels: [[f32; 4]; 3],
    /// What the one channel of a picture in greys is made of.
    pub grey: [f32; 4],
    /// Make a picture in greys.
    pub in_greys: bool,
}

impl Default for Mixer {
    fn default() -> Self {
        let channels = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];
        Self { channels, grey: [0.4, 0.4, 0.2, 0.0], in_greys: false }
    }
}

impl Mixer {
    pub const NAMES: [&str; 3] = ["Red", "Green", "Blue"];

    pub fn of(&self, rgb: [f32; 3]) -> [f32; 3] {
        let mix = |m: &[f32; 4]| (rgb[0] * m[0] + rgb[1] * m[1] + rgb[2] * m[2] + m[3]).clamp(0.0, 1.0);
        if self.in_greys { [mix(&self.grey); 3] } else { [mix(&self.channels[0]), mix(&self.channels[1]), mix(&self.channels[2])] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.005)
    }

    fn every_colour() -> impl Iterator<Item = [f32; 3]> {
        (0..1331).map(|i| [i % 11, i / 11 % 11, i / 121].map(|v| v as f32 / 10.0))
    }

    #[test]
    fn nothing_set_changes_nothing() {
        for c in every_colour() {
            assert!(close(Balance::default().of(c), c) && close(Inks::default().of(c), c) && close(Mixer::default().of(c), c), "{c:?}");
        }
    }

    #[test]
    fn a_balance_shifts_the_part_it_is_for() {
        let warm = Balance { darks: [0.5, 0.0, 0.0], keep_light: false, ..Balance::default() };
        assert!(close(warm.of([0.1; 3]), [0.45, 0.1, 0.1]) && close(warm.of([0.9; 3]), [0.9; 3]));
        let middles = Balance { middles: [0.0, 0.0, -0.5], keep_light: false, ..Balance::default() };
        assert!(close(middles.of([0.5; 3]), [0.5, 0.5, 0.15]) && close(middles.of([0.0; 3]), [0.0; 3]));
        // As light as it was, if that is wanted, and never beyond.
        let all = Balance { darks: [1.0, -1.0, 0.3], middles: [-0.4, 0.2, 1.0], lights: [0.2, 0.9, -1.0], keep_light: true };
        let light = |c: [f32; 3]| rgb_to_hsl(c)[2];
        for c in every_colour() {
            let out = all.of(c);
            assert!((light(out) - light(c)).abs() < 0.005 && out.iter().all(|v| (-1e-4..=1.0001).contains(v)), "{c:?} {out:?}");
        }
    }

    #[test]
    fn inks_go_to_the_colours_they_are_for() {
        let mut inks = Inks { absolute: true, ..Inks::default() };
        // Cyan ink into what is red: less red there, and blue stays blue.
        inks.inks[0] = [0.5, 0.0, 0.0, 0.0];
        assert!(close(inks.of([1.0, 0.0, 0.0]), [0.5, 0.0, 0.0]) && close(inks.of([0.0, 0.0, 1.0]), [0.0, 0.0, 1.0]));
        assert!(close(inks.of([0.6; 3]), [0.6; 3]));
        // Orange is half red and half yellow.
        assert!(close(inks.of([1.0, 0.5, 0.0]), [0.75, 0.5, 0.0]));
        // As a share of what is there: red has no cyan ink to add to.
        inks.absolute = false;
        assert!(close(inks.of([1.0, 0.0, 0.0]), [1.0, 0.0, 0.0]) && close(inks.of([0.8, 0.0, 0.0]), [0.72, 0.0, 0.0]));
        // Black ink in the blacks darkens, in greys only them.
        let mut inks = Inks { absolute: true, ..Inks::default() };
        inks.inks[7] = [0.0, 0.0, 0.0, 1.0];
        assert!(close(inks.of([0.5; 3]), [0.0; 3]) && close(inks.of([1.0; 3]), [1.0; 3]) && close(inks.of([0.0; 3]), [0.0; 3]));
        inks.inks = [[1.0, -1.0, 1.0, -1.0]; 9];
        assert!(every_colour().flat_map(|c| inks.of(c)).all(|v| (0.0..=1.0).contains(&v)));
    }

    #[test]
    fn channels_are_mixed() {
        let mut m = Mixer::default();
        m.channels.swap(0, 2);
        m.channels[1][3] = 0.25;
        assert!(close(m.of([0.9, 0.5, 0.1]), [0.1, 0.75, 0.9]));
        m.in_greys = true;
        assert!(close(m.of([1.0, 0.0, 0.5]), [0.5; 3]));
    }
}
