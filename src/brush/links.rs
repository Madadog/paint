//! What the pen and chance do to a brush while it paints: each link leads
//! from something that changes along the stroke, through a curve, to
//! something about the brush.

use super::path::StrokePoint;
use crate::curve::Curve;
use serde::{Deserialize, Serialize};
use std::f32::consts::TAU;

/// What changes along a stroke. All of them go from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Sensor {
    Pressure,
    Speed,
    /// How far the pen leans over.
    Tilt,
    /// Which way the stroke goes, once round.
    Direction,
    /// Something else for each dab.
    Chance,
    /// Something else for each stroke.
    StrokeChance,
    /// How far the stroke has come.
    Distance,
    /// How long it has taken.
    Time,
}

impl Sensor {
    pub const ALL: [Sensor; 8] = [
        Sensor::Pressure,
        Sensor::Speed,
        Sensor::Tilt,
        Sensor::Direction,
        Sensor::Chance,
        Sensor::StrokeChance,
        Sensor::Distance,
        Sensor::Time,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Sensor::Pressure => "Pressure",
            Sensor::Speed => "Speed",
            Sensor::Tilt => "Pen tilt",
            Sensor::Direction => "Direction",
            Sensor::Chance => "Chance, each dab",
            Sensor::StrokeChance => "Chance, each stroke",
            Sensor::Distance => "Distance",
            Sensor::Time => "Time",
        }
    }

    /// What `span` is counted in, for those that have one.
    pub fn unit(self) -> Option<&'static str> {
        match self {
            Sensor::Distance => Some(" px"),
            Sensor::Time => Some(" s"),
            _ => None,
        }
    }
}

/// What of a brush is changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Aim {
    Size,
    /// The most a dab may cover, however many lie on one another.
    Opacity,
    Flow,
    Hardness,
    Roundness,
    Angle,
    Spacing,
    Scatter,
    /// How strongly the paper shows.
    Grain,
    Hue,
    Saturation,
    Brightness,
    /// How much paint is dragged along, or how wet the brush is.
    Strength,
    /// How much of its own colour a smudging brush adds.
    Paint,
    /// How readily a pixel is painted whole, for brushes with a hard edge.
    Edge,
    /// How thick ruled lines are,
    Line,
    /// how close, in steps of twice and half as far,
    Gap,
    /// and how many ways they go, or how far round they turn.
    Cross,
}

impl Aim {
    pub const ALL: [Aim; 18] = [
        Aim::Size,
        Aim::Opacity,
        Aim::Flow,
        Aim::Hardness,
        Aim::Roundness,
        Aim::Angle,
        Aim::Spacing,
        Aim::Scatter,
        Aim::Grain,
        Aim::Hue,
        Aim::Saturation,
        Aim::Brightness,
        Aim::Strength,
        Aim::Paint,
        Aim::Edge,
        Aim::Line,
        Aim::Gap,
        Aim::Cross,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Aim::Size => "Size",
            Aim::Opacity => "Opacity",
            Aim::Flow => "Flow",
            Aim::Hardness => "Hardness",
            Aim::Roundness => "Roundness",
            Aim::Angle => "Angle",
            Aim::Spacing => "Spacing",
            Aim::Scatter => "Scatter",
            Aim::Grain => "Paper texture",
            Aim::Hue => "Hue",
            Aim::Saturation => "Saturation",
            Aim::Brightness => "Brightness",
            Aim::Strength => "Smudging",
            Aim::Paint => "Own colour",
            Aim::Edge => "Hard edge",
            Aim::Line => "Line width",
            Aim::Gap => "Closeness of lines",
            Aim::Cross => "Crossing of lines",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Link {
    pub from: Sensor,
    pub to: Aim,
    pub curve: Curve,
    /// How much of it there is, 0 to 1.
    pub amount: f32,
    /// How far, or how long, distance and time take to run their course.
    pub span: f32,
    /// Whether they then begin again.
    pub again: bool,
}

impl Default for Link {
    fn default() -> Self {
        Self { from: Sensor::Pressure, to: Aim::Size, curve: Curve::default(), amount: 1.0, span: 200.0, again: false }
    }
}

/// A number from 0 to 1 that seems to come from nowhere but is the same
/// each time the same is asked.
pub(super) fn lot(a: u32, b: u32) -> f32 {
    let mut h = a.wrapping_mul(0x85EB_CA6B) ^ b.wrapping_mul(0xC2B2_AE35).rotate_left(13);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    (h >> 8) as f32 * (1.0 / (1u32 << 24) as f32)
}

impl Link {
    fn sensed(&self, p: &StrokePoint) -> f32 {
        let along = |v: f32| {
            let v = v / self.span.max(1e-3);
            if self.again { v.fract() } else { v.min(1.0) }
        };
        match self.from {
            Sensor::Pressure => p.pressure,
            Sensor::Speed => p.speed,
            Sensor::Tilt => p.tilt.length().min(1.0),
            Sensor::Direction => (p.dir / TAU).rem_euclid(1.0),
            // Size and angle do not go together unless they are the same.
            Sensor::Chance => lot(p.dist.to_bits() ^ p.seed, self.to as u32 + 1),
            Sensor::StrokeChance => lot(p.seed, self.to as u32 + 101),
            Sensor::Distance => along(p.dist),
            Sensor::Time => along(p.time),
        }
    }
}

/// What the links to an aim come to: what it is multiplied by, 0 to 1.
pub fn scale(links: &[Link], to: Aim, p: &StrokePoint) -> f32 {
    links.iter().filter(|l| l.to == to).map(|l| 1.0 - l.amount * (1.0 - l.curve.at(l.sensed(p)))).product()
}

/// What the links to an aim come to: how far it is moved, −1 to 1 each.
pub fn shift(links: &[Link], to: Aim, p: &StrokePoint) -> f32 {
    links.iter().filter(|l| l.to == to).map(|l| l.amount * (2.0 * l.curve.at(l.sensed(p)) - 1.0)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_multiply_and_shift() {
        let p = StrokePoint { pressure: 0.25, time: 3.0, ..Default::default() };
        let size = Link::default();
        assert_eq!(scale(std::slice::from_ref(&size), Aim::Size, &p), 0.25);
        let half = Link { amount: 0.5, ..size.clone() };
        assert_eq!(scale(&[size.clone(), half], Aim::Size, &p), 0.25 * 0.625);
        assert_eq!(scale(&[size], Aim::Flow, &p), 1.0);
        let time = |again| Link { from: Sensor::Time, to: Aim::Angle, span: 2.0, again, ..Default::default() };
        assert_eq!(shift(&[time(false)], Aim::Angle, &p), 1.0);
        assert_eq!(shift(&[time(true)], Aim::Angle, &p), 0.0);
    }

    #[test]
    fn chance_is_even_and_keeps_to_its_dab() {
        let link = Link { from: Sensor::Chance, ..Default::default() };
        let p = |i: usize| StrokePoint { dist: i as f32 * 1.7, seed: 9, ..Default::default() };
        let mean = (0..2000).map(|i| link.sensed(&p(i))).sum::<f32>() / 2000.0;
        assert!((mean - 0.5).abs() < 0.03, "{mean}");
        assert_eq!(link.sensed(&p(5)), link.sensed(&p(5)));
        let stroke = Link { from: Sensor::StrokeChance, ..Default::default() };
        assert_eq!(stroke.sensed(&p(5)), stroke.sensed(&p(6)));
    }
}
