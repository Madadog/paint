//! Gradients and pictures that repeat, laid over a layer as an effect of it.

use crate::brush::own::Picture;
use crate::brush::tips::fbm;
use crate::color::Pf;
use crate::colorspace::ColorSpace;
use crate::gradient::{Gradient, MAX_STOPS, Mix, Ramp, Repeat, Shape, Stop};
use crate::tiles::IRect;
use crate::vector::{Affine, Laid, Pattern, Swatch, numbers, read_swatch, rgba, write_swatch};
use eframe::egui::{Vec2, vec2};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, LazyLock};

/// How much larger or smaller than they are they can be laid.
pub const SCALES: std::ops::RangeInclusive<f32> = 0.01..=10.0;

/// A gradient over a layer. It runs from edge to edge of a box: that of what
/// is on the layer, or the canvas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Veil {
    pub shape: Shape,
    pub mix: Mix,
    /// Where along it each colour is reached, and the colour.
    pub stops: Vec<(f32, [f32; 4])>,
    /// How long it is, next to the box.
    pub scale: f32,
    /// How far its middle is from that of the box, in sides of it.
    pub at: [f32; 2],
    /// The box is that of the layer.
    pub fitted: bool,
}

impl Default for Veil {
    fn default() -> Self {
        let stops = vec![(0.0, [0.0, 0.0, 0.0, 1.0]), (1.0, [1.0; 4])];
        Self { shape: Shape::Linear, mix: Mix::Perceptual, stops, scale: 1.0, at: [0.0; 2], fitted: true }
    }
}

impl Veil {
    pub fn stops(&self) -> Vec<Stop> {
        let mut stops: Vec<Stop> = self.stops.iter().map(|(at, c)| Stop { at: *at, colour: rgba(*c) }).collect();
        stops.sort_by(|a, b| a.at.total_cmp(&b.at));
        stops
    }

    pub fn set_stops(&mut self, stops: &[Stop]) {
        self.stops = stops.iter().map(|s| (s.at, numbers(s.colour))).collect();
    }

    pub fn checked(mut self) -> Self {
        self.stops.retain(|(at, c)| at.is_finite() && c.iter().all(|v| v.is_finite()));
        self.stops.truncate(MAX_STOPS);
        for (at, c) in &mut self.stops {
            *at = at.clamp(0.0, 1.0);
            c[3] = c[3].clamp(0.0, 1.0);
        }
        if self.stops.is_empty() {
            self.stops = Veil::default().stops;
        }
        self.scale = sane(self.scale, 1.0).clamp(*SCALES.start(), *SCALES.end());
        self.at = self.at.map(|v| sane(v, 0.0).clamp(-100.0, 100.0));
        self
    }

    /// Laid out on a box, at an angle in degrees, the other way round if
    /// `turned`.
    fn gradient(&self, of: IRect, angle: f32, turned: bool, space: &ColorSpace) -> Gradient {
        let mut stops = self.stops();
        if turned {
            stops.reverse();
            stops.iter_mut().for_each(|s| s.at = 1.0 - s.at);
        }
        let of = [of.x0 as f32, of.y0 as f32, of.x1 as f32, of.y1 as f32];
        let (middle, half) = course(of, angle.to_radians());
        let (middle, half) = (middle + Vec2::from(self.at) * vec2(of[2] - of[0], of[3] - of[1]), half * self.scale);
        let from = if self.shape == Shape::Linear { middle - half } else { middle };
        let ramp = Ramp::from_stops(&stops, self.mix, space);
        Gradient { shape: self.shape, from, to: middle + half, repeat: Repeat::Once, ramp }
    }
}

/// The middle of a box, and the way from there to its edge at an angle.
pub fn course(of: [f32; 4], angle: f32) -> (Vec2, Vec2) {
    let size = vec2((of[2] - of[0]).max(1e-3), (of[3] - of[1]).max(1e-3));
    let way = vec2(angle.cos(), -angle.sin());
    let far = (size.x / way.x.abs().max(1e-6)).min(size.y / way.y.abs().max(1e-6));
    (vec2(of[0], of[1]) + size / 2.0, way * far / 2.0)
}

fn sane(v: f32, otherwise: f32) -> f32 {
    if v.is_finite() { v } else { otherwise }
}

/// A picture that repeats, over a layer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Weave {
    #[serde(serialize_with = "write_swatch", deserialize_with = "read_swatch")]
    pub picture: Arc<Swatch>,
    #[serde(default = "one")]
    pub scale: f32,
    /// Where its corner is: from that of the canvas, or of what is on the
    /// layer.
    #[serde(default)]
    pub at: [f32; 2],
    #[serde(default)]
    pub fitted: bool,
}

fn one() -> f32 {
    1.0
}

impl Default for Weave {
    /// Slanting lines, until there is something better.
    fn default() -> Self {
        static LINES: LazyLock<Option<Arc<Swatch>>> = LazyLock::new(|| {
            let px = (0..64).map(|i| [0, 0, 0, if (i % 8 + i / 8) % 8 < 4 { 255 } else { 0 }]).collect();
            Swatch::of(&Picture { w: 8, h: 8, px }).ok().map(Arc::new)
        });
        let picture = LINES.clone().expect("the lines are a picture");
        Self { picture, scale: 1.0, at: [0.0; 2], fitted: false }
    }
}

impl Weave {
    /// Lumps large and small, as of stone: to make a surface uneven by.
    pub fn stone() -> Self {
        static STONE: LazyLock<Option<Arc<Swatch>>> = LazyLock::new(|| {
            const SIDE: usize = 192;
            let high = |i: usize| fbm((i % SIDE) as f32 / SIDE as f32, (i / SIDE) as f32 / SIDE as f32, 14, 3, 77);
            let grey = |i: usize| ((high(i) - 0.5) * 1.6 + 0.5).clamp(0.0, 1.0) * 255.0;
            let px = (0..SIDE * SIDE).map(grey).map(|v| [v as u8, v as u8, v as u8, 255]).collect();
            Swatch::of(&Picture { w: SIDE, h: SIDE, px }).ok().map(Arc::new)
        });
        let plain = Self::default();
        Self { picture: STONE.clone().unwrap_or_else(|| plain.picture.clone()), ..plain }
    }

    pub fn checked(mut self) -> Self {
        self.scale = sane(self.scale, 1.0).clamp(*SCALES.start(), *SCALES.end());
        self.at = self.at.map(|v| sane(v, 0.0).clamp(-1e6, 1e6));
        self
    }

    fn laid(&self, of: IRect, angle: f32, space: &ColorSpace) -> Option<Laid> {
        let corner = if self.fitted { vec2(of.x0 as f32, of.y0 as f32) } else { Vec2::ZERO };
        let mut map = Affine::scale(self.scale, self.scale);
        if angle != 0.0 {
            map = map.then(&Affine::rotate(-angle.to_radians()));
        }
        let map = map.then(&Affine::translate(corner + Vec2::from(self.at)));
        Laid::new(&Pattern::new(self.picture.clone(), map), &Affine::IDENTITY, space)
    }
}

/// What an effect that covers all of a layer does so with, ready to be
/// looked up.
pub enum Cover {
    Gradient(Gradient),
    Picture(Laid),
    /// What goes by how much there is of an effect, and not by the place.
    Along(Ramp),
}

impl Cover {
    pub fn gradient(veil: &Veil, of: IRect, angle: f32, turned: bool, space: &ColorSpace) -> Cover {
        Cover::Gradient(veil.gradient(of, angle, turned, space))
    }

    pub fn along(veil: &Veil, space: &ColorSpace) -> Cover {
        Cover::Along(Ramp::from_stops(&veil.stops(), veil.mix, space))
    }

    pub fn picture(weave: &Weave, of: IRect, angle: f32, space: &ColorSpace) -> Option<Cover> {
        weave.laid(of, angle, space).map(Cover::Picture)
    }

    /// What is on a pixel.
    pub fn at(&self, x: i32, y: i32) -> Pf {
        let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
        match self {
            Cover::Gradient(g) => g.colour(x, y),
            Cover::Picture(p) => p.at(vec2(x, y)),
            Cover::Along(ramp) => ramp.at(0.0),
        }
    }

    /// How light a pixel is, from 0 to 1, on white.
    pub fn light(&self, x: i32, y: i32) -> f32 {
        let p = self.at(x, y);
        (0.3 * p[0] + 0.59 * p[1] + 0.11 * p[2] + 1.0 - p[3]).clamp(0.0, 1.0)
    }
}
