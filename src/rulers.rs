//! Lines to draw by: guides, directions, vanishing points and ovals laid
//! over an image, which strokes keep to and shapes join up with.
//!
//! A stroke goes by the ruler that best fits the way it sets out: of two
//! vanishing points and the upright, say, the one it first heads for.

use crate::brush::RawSample;
use crate::vector::{Affine, Pt};
use eframe::egui::{Vec2, vec2};
use serde::{Deserialize, Serialize};
use std::f32::consts::{PI, TAU};

/// The most that one image can have.
pub const MOST: usize = 100;
/// How far a stroke goes before it is settled which ruler it is by, in
/// points on the screen.
const SETTLE: f32 = 5.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RulerKind {
    /// A line: what begins near it stays on it.
    #[default]
    Guide,
    /// Every stroke goes along lines in parallel to it.
    Parallel,
    /// Every stroke goes towards it, or away.
    Vanishing,
    /// Every stroke goes round its middle, in ovals of the same shape.
    Oval,
}

impl RulerKind {
    pub const ALL: [RulerKind; 4] = [RulerKind::Guide, RulerKind::Parallel, RulerKind::Vanishing, RulerKind::Oval];

    pub fn name(self) -> &'static str {
        match self {
            RulerKind::Guide => "Guide",
            RulerKind::Parallel => "Parallel",
            RulerKind::Vanishing => "Vanishing point",
            RulerKind::Oval => "Oval",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            RulerKind::Guide => "A line. Strokes that begin near it run along it, and boxes, selections and what is moved join up with it",
            RulerKind::Parallel => "A direction. Strokes run that way wherever they begin",
            RulerKind::Vanishing => "A point that strokes head for, or come from, wherever they begin",
            RulerKind::Oval => "Strokes run round its middle, in ovals of its shape",
        }
    }

    /// How many points make one.
    fn count(self) -> usize {
        match self {
            RulerKind::Vanishing => 1,
            RulerKind::Guide | RulerKind::Parallel => 2,
            RulerKind::Oval => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Ruler {
    pub kind: RulerKind,
    /// On the canvas: two places on a line; the one place; or the middle of
    /// an oval and the ends of two half-axes. The rest stay unused.
    points: [Pt; 3],
}

fn pt(v: Vec2) -> Pt {
    [v.x, v.y]
}

fn cross(a: Vec2, b: Vec2) -> f32 {
    a.x * b.y - a.y * b.x
}

impl Ruler {
    pub fn new(kind: RulerKind, points: &[Vec2]) -> Ruler {
        let mut out = Ruler { kind, points: [[0.0; 2]; 3] };
        out.points.iter_mut().zip(points).for_each(|(p, v)| *p = pt(*v));
        out
    }

    /// An oval in a box.
    pub fn oval(a: Vec2, b: Vec2) -> Ruler {
        let (middle, half) = ((a + b) / 2.0, (b - a).abs() / 2.0);
        Ruler::new(RulerKind::Oval, &[middle, middle + vec2(half.x, 0.0), middle - vec2(0.0, half.y)])
    }

    /// The places to take hold of it by.
    pub fn points(&self) -> impl ExactSizeIterator<Item = Vec2> {
        self.points[..self.kind.count()].iter().map(|p| vec2(p[0], p[1]))
    }

    pub fn point(&self, i: usize) -> Vec2 {
        vec2(self.points[i][0], self.points[i][1])
    }

    /// Take one of its points somewhere. The middle of an oval takes the
    /// rest along.
    pub fn set_point(&mut self, i: usize, to: Vec2) {
        if self.kind == RulerKind::Oval && i == 0 {
            *self = self.moved(to - self.point(0));
        } else {
            self.points[i] = pt(to);
        }
    }

    pub fn moved(&self, by: Vec2) -> Ruler {
        self.transformed(&Affine::translate(by))
    }

    pub fn transformed(&self, m: &Affine) -> Ruler {
        let mut out = *self;
        let n = self.kind.count();
        out.points[..n].iter_mut().for_each(|p| *p = pt(m.apply(vec2(p[0], p[1]))));
        out
    }

    /// Whether it is as good as nothing: a line between two places that are
    /// one, or numbers that are none.
    pub fn is_sound(&self) -> bool {
        let far = self.points().all(|p| p.x.abs() < 1e6 && p.y.abs() < 1e6);
        let a = self.point(0);
        far && match self.kind {
            RulerKind::Vanishing => true,
            RulerKind::Guide | RulerKind::Parallel => (self.point(1) - a).length() > 1e-2,
            RulerKind::Oval => cross(self.point(1) - a, self.point(2) - a).abs() > 1e-2,
        }
    }

    /// The way a line goes, one pixel of it.
    pub fn way(&self) -> Vec2 {
        (self.point(1) - self.point(0)).normalized()
    }

    /// For a guide that is upright or level, which of the two (0 for
    /// upright), and where.
    pub fn straight(&self) -> Option<(usize, f32)> {
        let (a, b) = (self.point(0), self.point(1));
        match self.kind {
            RulerKind::Guide if (a.x - b.x).abs() < 1e-3 => Some((0, a.x)),
            RulerKind::Guide if (a.y - b.y).abs() < 1e-3 => Some((1, a.y)),
            _ => None,
        }
    }

    /// The square round the middle of the canvas that an oval is made from.
    fn square(&self) -> Affine {
        let (o, a, b) = (self.point(0), self.point(1) - self.point(0), self.point(2) - self.point(0));
        Affine([a.x, a.y, b.x, b.y, o.x, o.y])
    }

    /// An oval's line.
    pub fn outline(&self, steps: usize) -> Vec<Vec2> {
        let m = self.square();
        (0..=steps).map(|i| m.apply(Vec2::angled(i as f32 / steps as f32 * TAU))).collect()
    }

    /// The line through a place that a stroke goes along by this ruler.
    pub fn track(&self, at: Vec2) -> Option<Track> {
        match self.kind {
            RulerKind::Guide => Some(Track::Line { through: self.point(0), way: self.way() }),
            RulerKind::Parallel => Some(Track::Line { through: at, way: self.way() }),
            RulerKind::Vanishing => {
                let off = at - self.point(0);
                (off.length() > 0.5).then(|| Track::Line { through: at, way: off.normalized() })
            }
            RulerKind::Oval => {
                let back = self.square().inverse()?;
                let size = back.apply(at).length();
                (size > 1e-3).then(|| Track::Round { square: self.square(), back, size })
            }
        }
    }
}

/// Rulers for the middle, for thirds, and for perspectives of one, two and
/// three points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Middle,
    Thirds,
    OnePoint,
    TwoPoints,
    ThreePoints,
}

impl Layout {
    pub const ALL: [Layout; 5] = [Layout::Middle, Layout::Thirds, Layout::OnePoint, Layout::TwoPoints, Layout::ThreePoints];

    pub fn name(self) -> &'static str {
        match self {
            Layout::Middle => "Middle Lines",
            Layout::Thirds => "Thirds",
            Layout::OnePoint => "One-Point Perspective",
            Layout::TwoPoints => "Two-Point Perspective",
            Layout::ThreePoints => "Three-Point Perspective",
        }
    }

    pub fn rulers(self, width: i32, height: i32) -> Vec<Ruler> {
        let (w, h) = (width as f32, height as f32);
        let upright = |x: f32| Ruler::new(RulerKind::Guide, &[vec2(x, 0.0), vec2(x, h)]);
        let level = |y: f32| Ruler::new(RulerKind::Guide, &[vec2(0.0, y), vec2(w, y)]);
        let point = |x: f32, y: f32| Ruler::new(RulerKind::Vanishing, &[vec2(x * w, y * h)]);
        let (x, y, size) = (w * 0.1, h * 0.9, w.min(h) * 0.12);
        let up = Ruler::new(RulerKind::Parallel, &[vec2(x, y), vec2(x, y - size)]);
        let along = Ruler::new(RulerKind::Parallel, &[vec2(x, y), vec2(x + size, y)]);
        match self {
            Layout::Middle => vec![upright(w / 2.0), level(h / 2.0)],
            Layout::Thirds => vec![upright(w / 3.0), upright(w * 2.0 / 3.0), level(h / 3.0), level(h * 2.0 / 3.0)],
            Layout::OnePoint => vec![point(0.5, 0.45), along, up],
            Layout::TwoPoints => vec![point(-0.15, 0.45), point(1.15, 0.45), up],
            Layout::ThreePoints => vec![point(-0.15, 0.3), point(1.15, 0.3), point(0.5, 1.9)],
        }
    }
}

/// What a stroke keeps to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Track {
    Line {
        through: Vec2,
        way: Vec2,
    },
    /// Round an oval so many times as large as the ruler.
    Round {
        square: Affine,
        back: Affine,
        size: f32,
    },
}

impl Track {
    /// The place on it that stands for one beside it.
    pub fn keep(&self, p: Vec2) -> Vec2 {
        match self {
            Track::Line { through, way } => *through + *way * (p - *through).dot(*way),
            Track::Round { square, back, size } => {
                let v = back.apply(p);
                square.apply(if v.length() > 1e-6 { v.normalized() * *size } else { vec2(*size, 0.0) })
            }
        }
    }

    /// Which way it goes there.
    fn way(&self, p: Vec2) -> Vec2 {
        match self {
            Track::Line { way, .. } => *way,
            Track::Round { square, back, .. } => {
                let v = back.apply(p);
                (square.apply(vec2(-v.y, v.x)) - square.apply(Vec2::ZERO)).normalized()
            }
        }
    }

    /// Its line, as far as `far` from the place on it nearest to `near`.
    pub fn sketch(&self, near: Vec2, far: f32) -> Vec<Vec2> {
        match self {
            Track::Line { way, .. } => [-far, far].map(|by| self.keep(near) + *way * by).to_vec(),
            Track::Round { square, size, .. } => (0..=128).map(|i| square.apply(Vec2::angled(i as f32 / 128.0 * TAU) * *size)).collect(),
        }
    }

    /// Places between two on it, for where it bends.
    fn between(&self, a: Vec2, b: Vec2) -> Vec<(f32, Vec2)> {
        let Track::Round { square, back, size } = self else { return Vec::new() };
        let from = back.apply(a).angle();
        let turn = (back.apply(b).angle() - from + PI).rem_euclid(TAU) - PI;
        let n = ((turn.abs() / 0.06).ceil() as usize).clamp(1, 200);
        (1..n).map(|i| i as f32 / n as f32).map(|t| (t, square.apply(Vec2::angled(from + turn * t) * *size))).collect()
    }
}

/// Where two guides cross.
fn crossing(a: &Ruler, b: &Ruler) -> Option<Vec2> {
    let (way, other) = (a.way(), b.way());
    let by = cross(way, other);
    (by.abs() > 0.05).then(|| a.point(0) + way * (cross(b.point(0) - a.point(0), other) / by))
}

/// The guides near a place, the nearest first.
fn near<'a>(rulers: &'a [Ruler], at: Vec2, reach: f32) -> Vec<&'a Ruler> {
    let off = |r: &Ruler| cross(at - r.point(0), r.way()).abs();
    let mut out: Vec<&'a Ruler> = rulers.iter().filter(|r| r.kind == RulerKind::Guide && off(r) <= reach).collect();
    out.sort_by(|a, b| off(a).total_cmp(&off(b)));
    out
}

/// A place put on a guide that it is near to, or where two of them cross.
pub fn join(rulers: &[Ruler], at: Vec2, reach: f32) -> Vec2 {
    let near = near(rulers, at, reach);
    let Some(first) = near.first() else { return at };
    let cross = near[1..].iter().find_map(|r| crossing(first, r).filter(|c| (*c - at).length() <= reach * 1.5));
    cross.unwrap_or_else(|| first.point(0) + first.way() * (at - first.point(0)).dot(first.way()))
}

/// The end of a straight line, turned to run by a ruler if it nearly does.
pub fn aim(rulers: &[Ruler], from: Vec2, to: Vec2) -> Vec2 {
    let way = (to - from).normalized();
    let straight = rulers.iter().filter(|r| matches!(r.kind, RulerKind::Parallel | RulerKind::Vanishing));
    let off = |t: &Track| cross(t.way(from), way).abs();
    let best = straight.filter_map(|r| r.track(from)).min_by(|a, b| off(a).total_cmp(&off(b)));
    best.filter(|t| off(t) < 0.14).map_or(to, |t| t.keep(to))
}

/// How far to move something so that one of its sides or its middle joins
/// up with an upright guide, and another with a level one.
pub fn join_box(rulers: &[Ruler], from: Vec2, to: Vec2, reach: f32) -> Vec2 {
    let mut by = Vec2::ZERO;
    for side in 0..2 {
        let own = [from[side], to[side], (from[side] + to[side]) / 2.0];
        let guides = rulers.iter().filter_map(|r| r.straight()).filter(|(s, _)| *s == side);
        let off = guides.flat_map(|(_, at)| own.map(|o| at - o)).min_by(|a, b| a.abs().total_cmp(&b.abs()));
        by[side] = off.filter(|o| o.abs() <= reach).unwrap_or(0.0);
    }
    by
}

/// The ways a stroke can go from a place: along the guides that it is on or
/// near to, else by all the other rulers.
pub fn ways(rulers: &[Ruler], at: Vec2, reach: f32) -> Vec<Track> {
    let guides = near(rulers, at, reach);
    if guides.is_empty() {
        return rulers.iter().filter(|r| r.kind != RulerKind::Guide).filter_map(|r| r.track(at)).collect();
    }
    // A guide that does not go through where it will begin is not meant.
    let on = join(rulers, at, reach);
    guides.iter().filter(|g| cross(on - g.point(0), g.way()).abs() < 0.01).filter_map(|g| g.track(on)).collect()
}

/// A stroke on its way along the rulers.
pub struct Ruled {
    /// What it can go by. Once there is but one, that is it.
    tracks: Vec<Track>,
    from: Vec2,
    settle: f32,
    /// What came before it was settled.
    waiting: Vec<RawSample>,
    last: RawSample,
}

impl Ruled {
    /// For a stroke that sets out from `first`, which is put on a guide if it
    /// is within `reach` of one. None if there is nothing to go by.
    pub fn begin(rulers: &[Ruler], first: &mut RawSample, reach: f32, zoom: f32) -> Option<Ruled> {
        let tracks = ways(rulers, first.pos, reach);
        if !tracks.is_empty() {
            first.pos = join(rulers, first.pos, reach);
        }
        (!tracks.is_empty()).then(|| Ruled { tracks, from: first.pos, settle: SETTLE / zoom.max(1e-3), waiting: Vec::new(), last: *first })
    }

    /// Where the stroke goes as the pointer moves: nowhere yet, until it is
    /// plain which ruler it is by.
    pub fn follow(&mut self, samples: &[RawSample]) -> Vec<RawSample> {
        self.waiting.extend_from_slice(samples);
        if self.tracks.len() > 1 {
            let Some(s) = self.waiting.iter().find(|s| (s.pos - self.from).length() >= self.settle) else { return Vec::new() };
            let way = (s.pos - self.from).normalized();
            let off = |t: &Track| cross(t.way(self.from), way).abs();
            let best = self.tracks.iter().copied().min_by(|a, b| off(a).total_cmp(&off(b)));
            self.tracks = best.into_iter().collect();
        }
        let track = self.tracks[0];
        let mut out = Vec::new();
        for s in std::mem::take(&mut self.waiting) {
            let to = RawSample { pos: track.keep(s.pos), ..s };
            let was = self.last;
            out.extend(track.between(was.pos, to.pos).into_iter().map(|(t, pos)| RawSample {
                pos,
                pressure: was.pressure + (to.pressure - was.pressure) * t,
                tilt: was.tilt + (to.tilt - was.tilt) * t,
                time: was.time + (to.time - was.time) * t as f64,
            }));
            out.push(to);
            self.last = to;
        }
        out
    }

    /// The end of it: if it never got far enough to settle, what it did
    /// where it began, such as pressing harder.
    pub fn finish(&mut self) -> Vec<RawSample> {
        let from = self.from;
        std::mem::take(&mut self.waiting).into_iter().map(|s| RawSample { pos: from, ..s }).collect()
    }

    /// What it can still go by, or does.
    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    /// Where it has come to.
    pub fn at(&self) -> Vec2 {
        self.last.pos
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Vec2, b: Vec2) -> bool {
        (a - b).length() < 0.02
    }

    fn sample(x: f32, y: f32) -> RawSample {
        RawSample::new(x, y, 1.0, 0.0)
    }

    /// Where a stroke through these places goes.
    fn drawn(rulers: &[Ruler], path: &[(f32, f32)]) -> Option<Vec<Vec2>> {
        let mut first = sample(path[0].0, path[0].1);
        let mut ruled = Ruled::begin(rulers, &mut first, 8.0, 1.0)?;
        let rest: Vec<RawSample> = path[1..].iter().map(|(x, y)| sample(*x, *y)).collect();
        let mut out = vec![first.pos];
        rest.chunks(1).for_each(|s| out.extend(ruled.follow(s).iter().map(|s| s.pos)));
        assert_eq!(ruled.at(), *out.last().unwrap());
        Some(out)
    }

    #[test]
    fn strokes_go_by_the_ruler_they_set_out_along() {
        let rulers = Layout::TwoPoints.rulers(1000, 1000);
        let (left, right) = (rulers[0].point(0), rulers[1].point(0));
        // Towards one point, towards the other, and up.
        for (to, along) in
            [((200.0, 620.0), left - vec2(400.0, 700.0)), ((600.0, 650.0), right - vec2(400.0, 700.0)), ((410.0, 300.0), vec2(0.0, 1.0))]
        {
            let step = |t: f32| (400.0 + (to.0 - 400.0) * t, 700.0 + (to.1 - 700.0) * t);
            let path: Vec<(f32, f32)> = (0..=50).map(|i| step(i as f32 / 50.0)).collect();
            let out = drawn(&rulers, &path).unwrap();
            assert_eq!(out[0], vec2(400.0, 700.0));
            assert!(out.len() > 40 && (*out.last().unwrap() - out[0]).length() > 150.0);
            assert!(out[1..].iter().all(|p| cross((*p - out[0]).normalized(), along.normalized()).abs() < 1e-3), "{to:?}");
        }
        // Hardly moving settles nothing.
        assert_eq!(drawn(&rulers, &[(400.0, 700.0), (401.0, 701.0)]).unwrap().len(), 1);
        assert!(drawn(&[], &[(0.0, 0.0), (9.0, 9.0)]).is_none());
        // But pressing harder does count, where the pen is.
        let mut first = RawSample::new(400.0, 700.0, 0.1, 0.0);
        let mut ruled = Ruled::begin(&rulers, &mut first, 8.0, 1.0).unwrap();
        assert!(ruled.follow(&[RawSample::new(401.0, 700.0, 0.8, 0.1)]).is_empty());
        assert_eq!(ruled.finish(), [RawSample::new(400.0, 700.0, 0.8, 0.1)]);
    }

    #[test]
    fn guides_take_what_begins_near_them() {
        let rulers = Layout::Middle.rulers(200, 100);
        let out = drawn(&rulers, &[(20.0, 53.0), (60.0, 70.0), (90.0, 20.0)]).unwrap();
        assert_eq!(out, [vec2(20.0, 50.0), vec2(60.0, 50.0), vec2(90.0, 50.0)]);
        assert!(drawn(&rulers, &[(20.0, 70.0), (60.0, 50.0)]).is_none());
        // Where two cross, either will do.
        let out = drawn(&rulers, &[(103.0, 54.0), (104.0, 80.0), (110.0, 90.0)]).unwrap();
        assert_eq!(out, [vec2(100.0, 50.0), vec2(100.0, 80.0), vec2(100.0, 90.0)]);

        assert_eq!(join(&rulers, vec2(97.0, 12.0), 5.0), vec2(100.0, 12.0));
        assert_eq!(join(&rulers, vec2(97.0, 47.0), 5.0), vec2(100.0, 50.0));
        assert_eq!(join(&rulers, vec2(80.0, 12.0), 5.0), vec2(80.0, 12.0));
        // A box goes to what is nearest: a side or its middle.
        assert_eq!(join_box(&rulers, vec2(10.0, 30.0), vec2(97.0, 74.0), 5.0), vec2(3.0, -2.0));
        assert_eq!(join_box(&rulers, vec2(10.0, 30.0), vec2(50.0, 40.0), 5.0), Vec2::ZERO);
    }

    #[test]
    fn ovals_lead_round() {
        let ruler = Ruler::oval(vec2(0.0, 20.0), vec2(100.0, 60.0));
        assert_eq!(ruler.point(0), vec2(50.0, 40.0));
        // From half way out, and round by few and ragged steps.
        let out = drawn(&[ruler], &[(75.0, 40.0), (55.0, 90.0), (10.0, 42.0), (50.0, 0.0), (90.0, 40.0)]).unwrap();
        assert!(out.len() > 60);
        assert!(out.iter().all(|p| (((p.x - 50.0) / 50.0).powi(2) + ((p.y - 40.0) / 20.0).powi(2) - 0.25).abs() < 1e-3));
        assert!(out.windows(2).all(|w| (w[0] - w[1]).length() < 2.0) && close(*out.last().unwrap(), vec2(75.0, 40.0)));
    }

    #[test]
    fn lines_are_aimed_only_if_nearly_right() {
        let rulers = [Ruler::new(RulerKind::Vanishing, &[vec2(500.0, 0.0)])];
        let on = aim(&rulers, vec2(0.0, 0.0), vec2(100.0, 6.0));
        assert_eq!(on, vec2(100.0, 0.0));
        assert_eq!(aim(&rulers, vec2(0.0, 0.0), vec2(100.0, 60.0)), vec2(100.0, 60.0));
        assert_eq!(aim(&rulers, vec2(0.0, 0.0), vec2(-100.0, 6.0)), vec2(-100.0, 0.0));
    }

    #[test]
    fn rulers_go_along_when_the_image_is_turned() {
        let oval = Ruler::oval(vec2(0.0, 0.0), vec2(40.0, 20.0));
        let turned = oval.transformed(&Affine([0.0, 1.0, -1.0, 0.0, 100.0, 0.0]));
        assert!(turned.outline(40).iter().all(|p| (((p.x - 90.0) / 10.0).powi(2) + ((p.y - 20.0) / 20.0).powi(2) - 1.0).abs() < 1e-3));
        let mut moved = oval;
        moved.set_point(0, vec2(30.0, 10.0));
        assert_eq!((moved.point(1), moved.point(2)), (vec2(50.0, 10.0), vec2(30.0, 0.0)));
        assert!(oval.is_sound() && !Ruler::new(RulerKind::Guide, &[vec2(3.0, 3.0), vec2(3.0, 3.0)]).is_sound());
        assert!(!Ruler::new(RulerKind::Vanishing, &[vec2(f32::NAN, 0.0)]).is_sound());
        assert_eq!(Ruler::new(RulerKind::Guide, &[vec2(3.0, 0.0), vec2(3.0, 9.0)]).straight(), Some((0, 3.0)));
    }
}
