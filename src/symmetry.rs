//! Painting in several places at once: across mirror lines, or turned
//! round a centre.

use crate::brush::{RawSample, Rotation};
use eframe::egui::{Vec2, vec2};
use serde::{Deserialize, Serialize};
use std::f32::consts::{PI, TAU};

pub const MAX_COUNT: u32 = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SymmetryKind {
    /// A mirror standing upright: left and right match.
    #[default]
    LeftRight,
    /// A mirror lying flat: top and bottom match.
    TopBottom,
    /// Both mirrors, which makes four of everything.
    Both,
    /// So many copies, each turned a step further round the centre.
    Turn,
    /// The turned copies and the mirror image of each.
    Kaleidoscope,
}

impl SymmetryKind {
    pub const ALL: [SymmetryKind; 5] =
        [SymmetryKind::LeftRight, SymmetryKind::TopBottom, SymmetryKind::Both, SymmetryKind::Turn, SymmetryKind::Kaleidoscope];

    pub fn name(self) -> &'static str {
        match self {
            SymmetryKind::LeftRight => "Left and right",
            SymmetryKind::TopBottom => "Top and bottom",
            SymmetryKind::Both => "Four ways",
            SymmetryKind::Turn => "Turned",
            SymmetryKind::Kaleidoscope => "Kaleidoscope",
        }
    }

    /// Whether the number of copies is for the user to choose.
    pub fn counted(self) -> bool {
        matches!(self, SymmetryKind::Turn | SymmetryKind::Kaleidoscope)
    }
}

/// How an image repeats what is painted on it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Symmetry {
    pub on: bool,
    pub kind: SymmetryKind,
    /// How many times round, for the kinds that turn.
    pub count: u32,
    /// Where the lines cross, as a part of the canvas's width and height:
    /// `[0.5, 0.5]` is the middle.
    pub centre: [f32; 2],
}

impl Default for Symmetry {
    fn default() -> Self {
        Self { on: false, kind: SymmetryKind::LeftRight, count: 6, centre: [0.5, 0.5] }
    }
}

/// Where one of a symmetric stroke's copies goes: flipped top to bottom or
/// not, then turned about the centre.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Arm {
    flip: bool,
    turn: f32,
    sin: f32,
    cos: f32,
    centre: Vec2,
}

impl Arm {
    /// The stroke as it was drawn.
    pub const SAME: Arm = Arm { flip: false, turn: 0.0, sin: 0.0, cos: 1.0, centre: Vec2::ZERO };

    fn new(flip: bool, turn: f32, centre: Vec2) -> Arm {
        let (sin, cos) = turn.sin_cos();
        Arm { flip, turn, sin, cos, centre }
    }

    /// A direction or distance, carried over.
    pub fn direction(&self, v: Vec2) -> Vec2 {
        let y = if self.flip { -v.y } else { v.y };
        vec2(v.x * self.cos - y * self.sin, v.x * self.sin + y * self.cos)
    }

    /// A place on the canvas, carried over.
    pub fn point(&self, p: Vec2) -> Vec2 {
        self.centre + self.direction(p - self.centre)
    }

    pub fn sample(&self, s: RawSample) -> RawSample {
        RawSample { pos: self.point(s.pos), tilt: self.direction(s.tilt), ..s }
    }

    /// The angle to set a brush's tip at so that this copy's marks are the
    /// image of the original's. A tip that follows the stroke or the pen
    /// is turned by them already, and needs only its own lean reversed.
    pub fn brush_angle(&self, degrees: f32, rotation: Rotation) -> f32 {
        let own = if self.flip { -degrees } else { degrees };
        match rotation {
            Rotation::Fixed => own + self.turn.to_degrees(),
            Rotation::Direction | Rotation::Tilt => own,
        }
    }
}

impl Symmetry {
    pub fn centre_px(&self, width: i32, height: i32) -> Vec2 {
        vec2(self.centre[0] * width as f32, self.centre[1] * height as f32)
    }

    fn turns(&self) -> u32 {
        self.count.clamp(2, MAX_COUNT)
    }

    /// Every place a stroke is painted, the stroke itself first.
    pub fn arms(&self, width: i32, height: i32) -> Vec<Arm> {
        if !self.on {
            return vec![Arm::SAME];
        }
        let c = self.centre_px(width, height);
        let n = self.turns();
        let step = TAU / n as f32;
        // Flipping top to bottom and then turning half way round is
        // flipping left to right.
        match self.kind {
            SymmetryKind::LeftRight => vec![Arm::SAME, Arm::new(true, PI, c)],
            SymmetryKind::TopBottom => vec![Arm::SAME, Arm::new(true, 0.0, c)],
            SymmetryKind::Both => vec![Arm::SAME, Arm::new(true, PI, c), Arm::new(true, 0.0, c), Arm::new(false, PI, c)],
            SymmetryKind::Turn => (0..n).map(|k| if k == 0 { Arm::SAME } else { Arm::new(false, k as f32 * step, c) }).collect(),
            SymmetryKind::Kaleidoscope => (0..n)
                .map(|k| if k == 0 { Arm::SAME } else { Arm::new(false, k as f32 * step, c) })
                .chain((0..n).map(|k| Arm::new(true, PI + k as f32 * step, c)))
                .collect(),
        }
    }

    /// The lines to show on the canvas: each a direction from the centre,
    /// and whether it runs both ways (a mirror) or only out (a division).
    pub fn lines(&self) -> Vec<(Vec2, bool)> {
        if !self.on {
            return Vec::new();
        }
        let n = self.turns();
        let up = -PI / 2.0;
        match self.kind {
            SymmetryKind::LeftRight => vec![(vec2(0.0, 1.0), true)],
            SymmetryKind::TopBottom => vec![(vec2(1.0, 0.0), true)],
            SymmetryKind::Both => vec![(vec2(0.0, 1.0), true), (vec2(1.0, 0.0), true)],
            SymmetryKind::Turn => (0..n).map(|k| (Vec2::angled(up + k as f32 * TAU / n as f32), false)).collect(),
            SymmetryKind::Kaleidoscope => (0..n).map(|k| (Vec2::angled(up + k as f32 * PI / n as f32), true)).collect(),
        }
    }
}

/// The part of the line through `c` along `dir` that lies on a canvas of
/// the given size; from `c` outward only if not `both`.
pub fn clip_line(c: Vec2, dir: Vec2, both: bool, width: i32, height: i32) -> Option<[Vec2; 2]> {
    let (mut t0, mut t1) = (if both { f32::NEG_INFINITY } else { 0.0 }, f32::INFINITY);
    for (p, d, max) in [(c.x, dir.x, width as f32), (c.y, dir.y, height as f32)] {
        if d.abs() < 1e-6 {
            if p < 0.0 || p > max {
                return None;
            }
            continue;
        }
        let (a, b) = ((0.0 - p) / d, (max - p) / d);
        t0 = t0.max(a.min(b));
        t1 = t1.min(a.max(b));
    }
    (t0 < t1).then(|| [c + dir * t0, c + dir * t1])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: Vec2, b: Vec2) -> bool {
        (a - b).length() < 1e-3
    }

    fn sym(kind: SymmetryKind, count: u32) -> Symmetry {
        Symmetry { on: true, kind, count, ..Default::default() }
    }

    #[test]
    fn mirrors_and_turns_put_points_where_they_belong() {
        let p = vec2(30.0, 20.0);
        assert_eq!(Symmetry::default().arms(200, 100), vec![Arm::SAME]);
        let places = |s: Symmetry| s.arms(200, 100).iter().map(|a| a.point(p)).collect::<Vec<_>>();

        let lr = places(sym(SymmetryKind::LeftRight, 6));
        assert!(lr.len() == 2 && near(lr[0], p) && near(lr[1], vec2(170.0, 20.0)), "{lr:?}");
        let tb = places(sym(SymmetryKind::TopBottom, 6));
        assert!(tb.len() == 2 && near(tb[1], vec2(30.0, 80.0)), "{tb:?}");
        let four = places(sym(SymmetryKind::Both, 6));
        for want in [p, vec2(170.0, 20.0), vec2(30.0, 80.0), vec2(170.0, 80.0)] {
            assert!(four.iter().any(|q| near(*q, want)), "{want:?} in {four:?}");
        }

        // A quarter turn about the middle, with y pointing down the screen.
        let quarter = places(sym(SymmetryKind::Turn, 4));
        assert_eq!(quarter.len(), 4);
        assert!(near(quarter[1], vec2(100.0 + 30.0, 50.0 - 70.0)), "{quarter:?}");
        assert!(near(quarter[2], vec2(170.0, 80.0)));

        // A kaleidoscope is left-right symmetric whatever the count.
        for n in [2, 3, 5, 8] {
            let all = places(sym(SymmetryKind::Kaleidoscope, n));
            assert_eq!(all.len(), 2 * n as usize);
            assert!(all.iter().any(|q| near(*q, vec2(170.0, 20.0))), "{n}: {all:?}");
            // Every copy is as far from the centre as the original.
            assert!(all.iter().all(|q| ((*q - vec2(100.0, 50.0)).length() - (p - vec2(100.0, 50.0)).length()).abs() < 1e-3));
        }

        let off = Symmetry { centre: [0.25, 0.5], ..sym(SymmetryKind::LeftRight, 6) };
        assert!(near(off.arms(200, 100)[1].point(p), vec2(70.0, 20.0)));
    }

    #[test]
    fn directions_and_brush_angles_follow_the_copy() {
        let lr = sym(SymmetryKind::LeftRight, 6).arms(200, 100)[1];
        assert!(near(lr.direction(vec2(1.0, 0.5)), vec2(-1.0, 0.5)));
        // A nib leaning 30° one way leans 30° the other way in the mirror.
        let mirrored = lr.brush_angle(30.0, Rotation::Fixed).to_radians();
        assert!(near(Vec2::angled(mirrored), lr.direction(Vec2::angled(30f32.to_radians()))), "{mirrored}");
        assert_eq!(lr.brush_angle(30.0, Rotation::Direction), -30.0);
        let turned = sym(SymmetryKind::Turn, 4).arms(200, 100)[1];
        assert!((turned.brush_angle(30.0, Rotation::Fixed) - 120.0).abs() < 1e-3);
        assert_eq!(turned.brush_angle(30.0, Rotation::Tilt), 30.0);
        let s = turned.sample(RawSample { tilt: vec2(0.5, 0.0), ..RawSample::new(110.0, 50.0, 0.7, 2.0) });
        assert!(near(s.pos, vec2(100.0, 60.0)) && near(s.tilt, vec2(0.0, 0.5)) && s.pressure == 0.7 && s.time == 2.0);
    }

    #[test]
    fn guide_lines_are_cut_to_the_canvas() {
        let c = vec2(100.0, 50.0);
        assert_eq!(clip_line(c, vec2(0.0, 1.0), true, 200, 100), Some([vec2(100.0, 0.0), vec2(100.0, 100.0)]));
        assert_eq!(clip_line(c, vec2(0.0, -1.0), false, 200, 100), Some([c, vec2(100.0, 0.0)]));
        let [a, b] = clip_line(c, vec2(1.0, 1.0), true, 200, 100).unwrap();
        assert!(near(a, vec2(50.0, 0.0)) && near(b, vec2(150.0, 100.0)));
        assert_eq!(clip_line(vec2(-10.0, 50.0), vec2(0.0, 1.0), true, 200, 100), None);
        assert_eq!(sym(SymmetryKind::Kaleidoscope, 5).lines().len(), 5);
        assert_eq!(sym(SymmetryKind::Turn, 5).lines().len(), 5);
        assert!(Symmetry::default().lines().is_empty());
    }
}
