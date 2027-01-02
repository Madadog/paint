//! Edges that look raised or sunk: a layer as a low relief with a light on it.

use crate::blend::BlendMode;
use crate::color::Rgba;
use crate::curve::Curve;
use serde::{Deserialize, Serialize};

/// Where the slope lies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Slope {
    /// On the layer, along its edge.
    #[default]
    Inside,
    /// On what is round it.
    Outside,
    /// On both sides, as if the layer stood out.
    Across,
    /// On both sides, as if the edge were pressed in.
    Pressed,
}

impl Slope {
    pub const ALL: [Slope; 4] = [Slope::Inside, Slope::Outside, Slope::Across, Slope::Pressed];

    pub fn name(self) -> &'static str {
        match self {
            Slope::Inside => "Inside",
            Slope::Outside => "Outside",
            Slope::Across => "Both",
            Slope::Pressed => "Pressed in",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Slope::Inside => "The layer's edge slopes down",
            Slope::Outside => "What is round the layer slopes up to it",
            Slope::Across => "The slope runs across the edge, as if the layer stood out",
            Slope::Pressed => "As if the edge were sewn down",
        }
    }
}

/// What a bevel is besides what every effect is. The colour, opacity and
/// blending of the effect are those of the side in the light.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Relief {
    pub slope: Slope,
    /// Flat like something cut, and not rounded.
    pub cut: bool,
    /// How steep it looks: 1 is as it is.
    pub depth: f32,
    /// How far its shading is smoothed, in pixels.
    pub soften: f32,
    /// How high the light stands, in degrees.
    pub height: f32,
    /// The side away from the light.
    #[serde(with = "crate::looks::hex")]
    pub dark: Rgba,
    pub dark_opacity: f32,
    pub dark_blend: BlendMode,
    /// How high what is light in the picture of its surface stands, if it
    /// has one; below zero, what is dark.
    #[serde(skip_serializing_if = "is_one")]
    pub rough: f32,
}

fn is_one(v: &f32) -> bool {
    *v == 1.0
}

pub const DEEPEST: f32 = 10.0;
pub const SOFTEST: f32 = 50.0;

impl Default for Relief {
    fn default() -> Self {
        Self {
            slope: Slope::Inside,
            cut: false,
            depth: 1.0,
            soften: 0.0,
            height: 30.0,
            dark: Rgba::BLACK,
            dark_opacity: 0.6,
            dark_blend: BlendMode::Multiply,
            rough: 1.0,
        }
    }
}

impl Relief {
    pub fn checked(mut self) -> Self {
        let new = Relief::default();
        let fix = |v: &mut f32, least: f32, most: f32, otherwise: f32| *v = if v.is_finite() { v.clamp(least, most) } else { otherwise };
        fix(&mut self.depth, 0.0, DEEPEST, new.depth);
        fix(&mut self.rough, -DEEPEST, DEEPEST, new.rough);
        fix(&mut self.soften, 0.0, SOFTEST, new.soften);
        fix(&mut self.height, 0.0, 90.0, new.height);
        fix(&mut self.dark_opacity, 0.0, 1.0, new.dark_opacity);
        if ![self.dark.r, self.dark.g, self.dark.b].iter().all(|v| v.is_finite()) {
            self.dark = new.dark;
        }
        self
    }

    /// How high the relief is somewhere, by how far that is from the edge:
    /// above zero outside of it and below inside.
    /// It is as high as it gets at a share `range` of the slope, and
    /// `contour` is the shape of the slope, if it is not straight.
    pub fn rise(&self, d: f32, size: f32, range: f32, contour: Option<&Curve>) -> f32 {
        // As a share of the way up, and the same share on a rounded slope.
        let quarter = std::f32::consts::FRAC_PI_2;
        let (share, round): (f32, fn(f32) -> f32) = match self.slope {
            Slope::Inside => (-d / size, |t| (t * std::f32::consts::FRAC_PI_2).sin()),
            Slope::Outside => (1.0 - d / size, |t| 1.0 - (t * std::f32::consts::FRAC_PI_2).cos()),
            Slope::Across => (0.5 - d / size, |t| t * t * (3.0 - 2.0 * t)),
            Slope::Pressed => (d.abs() / size * 2.0, |t| (t * std::f32::consts::FRAC_PI_2).sin()),
        };
        let share = share.clamp(0.0, 1.0);
        let most = if self.slope == Slope::Pressed { size / 2.0 } else { size };
        // No steeper on the whole than what is cut straight.
        let most = if self.cut { most } else { most / quarter };
        let share = (if self.cut { share } else { round(share) } / range).min(1.0);
        contour.map_or(share, |c| c.at(share)) * most
    }

    /// How much of a place `d` from the edge belongs to the relief: what is
    /// beyond a slope outside of the layer does not.
    pub fn on(&self, d: f32, size: f32) -> f32 {
        let far = match self.slope {
            Slope::Inside => 0.0,
            Slope::Outside => size,
            Slope::Across | Slope::Pressed => size / 2.0,
        };
        (far - d + 1.0).clamp(0.0, 1.0)
    }

    /// How much lighter (above zero) or darker each place is than what lies
    /// flat. `angle` is where the light comes from, in degrees, and `bumps`
    /// what makes the surface uneven.
    pub fn lit(&self, rise: &[f32], bumps: Option<&[f32]>, w: usize, h: usize, angle: f32, sunk: bool) -> Vec<f32> {
        let ((sin, cos), (up, along)) = (angle.to_radians().sin_cos(), self.height.to_radians().sin_cos());
        let (lx, ly) = (cos * along, -sin * along);
        let steep = if sunk { -self.depth } else { self.depth } / 2.0;
        // How many pixels high what is white in the picture is.
        const HIGH: f32 = 4.0;
        let uneven = self.rough * HIGH / 2.0;
        let mut out = vec![0.0; w * h];
        for y in 1..h.saturating_sub(1) {
            for x in 1..w.saturating_sub(1) {
                let i = y * w + x;
                let (mut nx, mut ny) = ((rise[i - 1] - rise[i + 1]) * steep, (rise[i - w] - rise[i + w]) * steep);
                if let Some(bumps) = bumps {
                    nx += (bumps[i - 1] - bumps[i + 1]) * uneven;
                    ny += (bumps[i - w] - bumps[i + w]) * uneven;
                }
                if nx == 0.0 && ny == 0.0 {
                    continue;
                }
                let light = (nx * lx + ny * ly + up) / (nx * nx + ny * ny + 1.0).sqrt();
                let room = if light > up { 1.0 - up } else { up };
                out[i] = ((light - up) / room.max(0.05)).clamp(-1.0, 1.0);
            }
        }
        out
    }
}
