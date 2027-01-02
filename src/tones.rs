//! The two adjustments that are made of more than a few sliders: curves, and
//! colours given by brightness.

use crate::color::{Rgba, hsl_to_rgb, linear_to_srgb, srgb_to_linear};
use crate::colorspace::ColorSpace;
use crate::curve::Curve;
use crate::filters::Effect;
use crate::gradient::{Mix, Ramp, Stop, Stops};
use crate::settings::SavedGradient;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, OnceLock};

/// How finely a curve is worked out; in between it is a straight line.
const STEPS: usize = 1024;

/// What is looked up instead of worked out for every pixel.
type Tables = Arc<[Vec<f32>; 3]>;

/// A curve for each of red, green and blue, and one for all three, which
/// comes after them.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Curves {
    all: Curve,
    red: Curve,
    green: Curve,
    blue: Curve,
    #[serde(skip)]
    ready: OnceLock<Tables>,
}

impl PartialEq for Curves {
    fn eq(&self, other: &Self) -> bool {
        (0..4).all(|i| self.channel(i) == other.channel(i))
    }
}

impl Curves {
    pub const NAMES: [&str; 4] = ["All", "Red", "Green", "Blue"];

    /// The same curve for every channel.
    pub fn of(all: Curve) -> Self {
        Self { all, ..Self::default() }
    }

    /// The one for all channels, then red, green and blue.
    pub fn from_channels([all, red, green, blue]: [Curve; 4]) -> Self {
        Self { all, red, green, blue, ready: OnceLock::new() }
    }

    /// The curves that do what other changes of tone do, one for each channel.
    pub fn doing(each: [Option<Effect>; 4]) -> Self {
        Self::from_channels(each.map(|effect| {
            let Some(does) = effect.as_ref().and_then(|e| e.recolour(&ColorSpace::srgb())) else { return Curve::default() };
            Curve::through(&(0..=255).map(|v| does([v as f32 / 255.0; 3])[0]).collect::<Vec<_>>())
        }))
    }

    /// By number, in the order of [`Curves::NAMES`].
    pub fn channel(&self, i: usize) -> &Curve {
        [&self.all, &self.red, &self.green, &self.blue][i.min(3)]
    }

    pub fn set_channel(&mut self, i: usize, curve: Curve) {
        *[&mut self.all, &mut self.red, &mut self.green, &mut self.blue][i.min(3)] = curve;
        self.ready = OnceLock::new();
    }

    pub fn recolour(&self) -> impl Fn([f32; 3]) -> [f32; 3] + Sync + use<> {
        let tables = self.ready.get_or_init(|| {
            let own = |c: &Curve| c.table(STEPS + 1).into_iter().map(|v| self.all.at(v)).collect();
            Arc::new([own(&self.red), own(&self.green), own(&self.blue)])
        });
        let tables = tables.clone();
        move |rgb| std::array::from_fn(|c| look_up(&tables[c], rgb[c]))
    }
}

fn look_up(table: &[f32], v: f32) -> f32 {
    let at = v.clamp(0.0, 1.0) * STEPS as f32;
    let i = (at as usize).min(STEPS - 1);
    table[i] + (table[i + 1] - table[i]) * (at - i as f32)
}

/// A gradient worked out for an image's colours.
type Ready = Mutex<Option<(ColorSpace, Arc<Ramp>)>>;

/// Gives each colour the one a gradient has at its brightness: its start
/// for black, its end for white. Where the gradient is clear, the colour
/// stays as it was.
#[derive(Debug, Serialize, Deserialize)]
#[serde(from = "SavedMap", into = "SavedMap")]
pub struct GradientMap {
    gradient: Stops,
    mix: Mix,
    ready: Ready,
}

/// A gradient map as it is kept in files.
#[derive(Serialize, Deserialize)]
struct SavedMap {
    gradient: SavedGradient,
    mix: Mix,
}

impl From<SavedMap> for GradientMap {
    fn from(s: SavedMap) -> Self {
        GradientMap::new(s.gradient.gradient(), s.mix)
    }
}

impl From<GradientMap> for SavedMap {
    fn from(m: GradientMap) -> Self {
        SavedMap { gradient: SavedGradient::of(&m.gradient), mix: m.mix }
    }
}

impl Clone for GradientMap {
    fn clone(&self) -> Self {
        let ready = self.ready.lock().map(|r| r.clone()).unwrap_or_default();
        Self { gradient: self.gradient.clone(), mix: self.mix, ready: Mutex::new(ready) }
    }
}

impl PartialEq for GradientMap {
    fn eq(&self, other: &Self) -> bool {
        self.gradient == other.gradient && self.mix == other.mix
    }
}

impl Default for GradientMap {
    fn default() -> Self {
        let stops = vec![Stop { at: 0.0, colour: Rgba::BLACK }, Stop { at: 1.0, colour: Rgba::WHITE }];
        GradientMap::new(Stops { name: "Black to white".to_owned(), stops }, Mix::Plain)
    }
}

impl GradientMap {
    pub fn new(gradient: Stops, mix: Mix) -> Self {
        Self { gradient, mix, ready: Mutex::default() }
    }

    /// One colour for all, a part of the whole circle and so strong, in the
    /// lightness that is there: from black through the colour to white. That
    /// can be lifted towards white, or lowered. By `light` its parts are
    /// amounts of light, not how they look.
    pub fn colouring(hue: f32, strength: f32, lift: f32, light: bool) -> Self {
        let lifted = |v: f32| if lift < 0.0 { v * (1.0 + lift) } else { v + lift * (1.0 - v) };
        let colour = |at: f32| {
            let [r, g, b] = if light {
                hsl_to_rgb([hue.rem_euclid(1.0), strength, lifted(srgb_to_linear(at))]).map(linear_to_srgb)
            } else {
                hsl_to_rgb([hue.rem_euclid(1.0), strength, lifted(at)])
            };
            Stop { at, colour: Rgba::rgb(r, g, b) }
        };
        let stops = if light {
            (0..=16).map(|i| colour(i as f32 / 16.0)).collect()
        } else {
            // It is straight from both ends to where the colour is fullest.
            let middle = if lift < 0.0 { 0.5 / (1.0 + lift) } else { (0.5 - lift) / (1.0 - lift) };
            let middle = (0.01..0.99).contains(&middle).then(|| colour(middle));
            [Some(colour(0.0)), middle, Some(colour(1.0))].into_iter().flatten().collect()
        };
        Self::new(Stops { name: "Colour".to_owned(), stops }, Mix::Plain)
    }

    pub fn gradient(&self) -> &Stops {
        &self.gradient
    }

    pub fn mix(&self) -> Mix {
        self.mix
    }

    pub fn recolour(&self, space: &ColorSpace) -> impl Fn([f32; 3]) -> [f32; 3] + Sync + use<> {
        let mut ready = self.ready.lock().unwrap_or_else(|e| e.into_inner());
        let ramp = match &*ready {
            Some((of, ramp)) if of == space => ramp.clone(),
            _ => {
                let ramp = Arc::new(Ramp::from_stops(&self.gradient.in_order(), self.mix, space));
                *ready = Some((space.clone(), ramp.clone()));
                ramp
            }
        };
        move |rgb| {
            let [r, g, b, a] = ramp.at(crate::filters::luma(rgb).clamp(0.0, 1.0));
            let under = 1.0 - a;
            [r + rgb[0] * under, g + rgb[1] * under, b + rgb[2] * under]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 2e-3)
    }

    #[test]
    fn a_curve_of_one_channel_leaves_the_others() {
        let mut c = Curves::default();
        assert!(near(c.recolour()([0.1, 0.5, 0.93]), [0.1, 0.5, 0.93]));
        c.set_channel(1, Curve::new(vec![[0.0, 1.0], [1.0, 0.0]]));
        assert!(near(c.recolour()([0.1, 0.5, 0.93]), [0.9, 0.5, 0.93]));
        // The one for all of them comes after.
        c.set_channel(0, Curve::new(vec![[0.0, 0.0], [1.0, 0.5]]));
        assert!(near(c.recolour()([0.1, 0.5, 0.93]), [0.45, 0.25, 0.465]));
    }

    #[test]
    fn a_gradient_map_goes_by_brightness() {
        let stop = |at, hex: &str, a| Stop { at, colour: Rgba { a, ..Rgba::parse_hex(hex).unwrap() } };
        let stops = vec![stop(1.0, "#ffff00", 1.0), stop(0.0, "#000080", 1.0)];
        let map = GradientMap::new(Stops { name: String::new(), stops }, Mix::Plain);
        let f = map.recolour(&ColorSpace::srgb());
        assert!(near(f([0.0; 3]), [0.0, 0.0, 128.0 / 255.0]) && near(f([1.0; 3]), [1.0, 1.0, 0.0]));
        assert!(near(f([0.5; 3]), [0.5, 0.5, 64.0 / 255.0]));
        // In another colour space the same colours have other numbers.
        let wide = ColorSpace::standard(crate::colorspace::Standard::DisplayP3);
        let yellow = wide.color_from_srgb(Rgba::parse_hex("#ffff00").unwrap());
        assert!(near(map.recolour(&wide)([1.0; 3]), [yellow.r, yellow.g, yellow.b]));
        assert!(near(map.recolour(&ColorSpace::srgb())([1.0; 3]), [1.0, 1.0, 0.0]));
        // Clear stretches leave the colour.
        let half = GradientMap::new(Stops { name: String::new(), stops: vec![stop(0.0, "#ff0000", 0.5)] }, Mix::Plain);
        assert!(near(
            half.recolour(&wide.clone())([0.2, 0.4, 0.6])[1..2].repeat(3).try_into().unwrap(),
            [0.2 + 0.5 * wide_red_green(&wide); 3]
        ));
    }

    fn wide_red_green(space: &ColorSpace) -> f32 {
        space.color_from_srgb(Rgba::rgb(1.0, 0.0, 0.0)).g
    }

    #[test]
    fn they_come_back_from_text() {
        let mut c = Curves::default();
        c.set_channel(3, Curve::new(vec![[0.0, 0.1], [0.5, 0.75], [1.0, 1.0]]));
        assert_eq!(serde_json::from_str::<Curves>(&serde_json::to_string(&c).unwrap()).unwrap(), c);
        let m = GradientMap::new(Stops::builtin().remove(0), Mix::Perceptual);
        let back: GradientMap = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(
            (back.mix(), &back.gradient().name, back.gradient().stops.len()),
            (m.mix(), &m.gradient().name, m.gradient().stops.len())
        );
    }
}
