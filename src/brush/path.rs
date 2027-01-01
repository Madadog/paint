//! Turning raw pointer samples into a smooth stroke path.
//!
//! Samples are stabilised (time-based smoothing that still catches up to the
//! pen when the stroke ends), then joined with a Hermite spline so fast
//! strokes curve rather than showing the polygon of input events, and finally
//! cut into short straight pieces for the engines.

use super::hand::taken_off;
use eframe::egui::{Vec2, vec2};

/// One input event, in document pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RawSample {
    pub pos: Vec2,
    /// `0..=1`.
    pub pressure: f32,
    /// Pen lean as a vector in the canvas plane, length `0..=1`
    /// (0 = upright), pointing the way the pen's top leans.
    pub tilt: Vec2,
    /// Seconds, on any monotonic clock.
    pub time: f64,
}

impl RawSample {
    pub fn new(x: f32, y: f32, pressure: f32, time: f64) -> Self {
        Self { pos: vec2(x, y), pressure, tilt: Vec2::ZERO, time }
    }
}

/// A point on the processed path.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StrokePoint {
    pub pos: Vec2,
    pub pressure: f32,
    pub tilt: Vec2,
    /// On-screen speed, normalised to `0..=1`.
    pub speed: f32,
    /// Direction of travel, radians.
    pub dir: f32,
    /// Seconds since the stroke began.
    pub time: f32,
    /// Path length so far, in document pixels.
    pub dist: f32,
    /// A number of the stroke's own, for what is left to chance.
    pub seed: u32,
    /// How much of its width is taken off, as at its ends.
    pub less: f32,
}

impl StrokePoint {
    pub fn lerp(a: &StrokePoint, b: &StrokePoint, t: f32) -> StrokePoint {
        let l = |x: f32, y: f32| x + (y - x) * t;
        StrokePoint {
            pos: a.pos + (b.pos - a.pos) * t,
            pressure: l(a.pressure, b.pressure),
            tilt: a.tilt + (b.tilt - a.tilt) * t,
            speed: l(a.speed, b.speed),
            dir: b.dir,
            time: l(a.time, b.time),
            dist: l(a.dist, b.dist),
            seed: b.seed,
            less: l(a.less, b.less),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Node {
    pos: Vec2,
    pressure: f32,
    tilt: Vec2,
    speed: f32,
    time: f32,
}

/// Screen-space speed (points per second) that counts as "fast".
const FAST_SPEED: f32 = 2400.0;
/// Longest straight piece handed to an engine, in document pixels.
const MAX_PIECE: f32 = 2.0;

pub struct PathBuilder {
    seed: u32,
    /// Over how far it grows and ends, and how long it will be if that is
    /// known.
    taper: [f32; 2],
    total: Option<f32>,
    smoothing: f32,
    zoom: f32,
    t0: f64,
    last_raw: Option<RawSample>,
    /// Smoothed pen state.
    cur: Option<Node>,
    /// Up to the last four accepted spline nodes.
    nodes: Vec<Node>,
    /// The last point emitted.
    tail: Option<StrokePoint>,
}

impl PathBuilder {
    /// `smoothing` in `0..=1`; `zoom` converts document pixels to screen
    /// points so that speed feels the same at any magnification.
    pub fn new(smoothing: f32, zoom: f32) -> Self {
        Self {
            seed: 0,
            taper: [0.0; 2],
            total: None,
            smoothing: smoothing.clamp(0.0, 1.0),
            zoom: zoom.max(1e-3),
            t0: 0.0,
            last_raw: None,
            cur: None,
            nodes: Vec::with_capacity(4),
            tail: None,
        }
    }

    /// Give every point a number that is the stroke's own.
    pub fn seeded(self, seed: u32) -> Self {
        Self { seed, ..self }
    }

    /// Have it come to a point at its ends.
    pub fn tapered(self, taper: [f32; 2], total: Option<f32>) -> Self {
        Self { taper, total, ..self }
    }

    /// Start the path. Returns its first point.
    pub fn begin(&mut self, s: RawSample) -> StrokePoint {
        self.t0 = s.time;
        self.last_raw = Some(s);
        let node = Node { pos: s.pos, pressure: s.pressure, tilt: s.tilt, speed: 0.0, time: 0.0 };
        self.cur = Some(node);
        self.nodes.clear();
        self.nodes.push(node);
        let less = taken_off(self.taper, 0.0, self.total);
        let p = StrokePoint { pos: s.pos, pressure: s.pressure, tilt: s.tilt, seed: self.seed, less, ..Default::default() };
        self.tail = Some(p);
        p
    }

    /// Feed one sample. Newly finished path points are appended to `out`;
    /// they continue the polyline from the previously emitted point.
    pub fn push(&mut self, s: RawSample, out: &mut Vec<StrokePoint>) {
        let (Some(last_raw), Some(mut cur)) = (self.last_raw, self.cur) else {
            return;
        };
        let dt = ((s.time - last_raw.time) as f32).clamp(1e-4, 0.25);
        self.last_raw = Some(s);

        // Position: an exponential approach with a time constant that grows
        // with the smoothing setting, so behaviour does not depend on the
        // device's report rate.
        let alpha = if self.smoothing <= 0.0 {
            1.0
        } else {
            let tau = 0.008 + self.smoothing * self.smoothing * 0.30;
            1.0 - (-dt / tau).exp()
        };
        let before = cur.pos;
        cur.pos += (s.pos - cur.pos) * alpha;
        // Pressure and tilt get a light, fixed de-noising.
        let alpha_p = alpha.min(1.0 - (-dt / 0.012).exp()).max(alpha * 0.5);
        cur.pressure += (s.pressure - cur.pressure) * alpha_p;
        cur.tilt += (s.tilt - cur.tilt) * alpha_p;
        let speed = ((cur.pos - before).length() * self.zoom / dt / FAST_SPEED).min(1.0);
        cur.speed += (speed - cur.speed) * (1.0 - (-dt / 0.05).exp());
        cur.time = (s.time - self.t0) as f32;
        self.cur = Some(cur);

        // Skip nodes that barely move: they add nothing but spline noise.
        let last = *self.nodes.last().unwrap();
        if (cur.pos - last.pos).length() < 0.35 {
            return;
        }
        self.add_node(cur, out);
    }

    /// Finish the path, drawing the part the smoothing was still lagging behind.
    pub fn finish(&mut self, out: &mut Vec<StrokePoint>) {
        let (Some(raw), Some(cur)) = (self.last_raw, self.cur) else { return };
        let last = *self.nodes.last().unwrap();
        // Catch up to where the pen actually lifted.
        let end = Node { pos: raw.pos, time: (raw.time - self.t0) as f32, ..cur };
        if (end.pos - last.pos).length() >= 0.05 {
            self.add_node(end, out);
        }
        // Emit the final span, which had been waiting for a following node.
        if self.nodes.len() >= 2 {
            let n = self.nodes.len();
            let (p1, p2) = (self.nodes[n - 2], self.nodes[n - 1]);
            let p0 = if n >= 3 { self.nodes[n - 3] } else { p1 };
            self.emit_span(p0, p1, p2, p2, out);
        }
        self.nodes.clear();
        self.cur = None;
    }

    fn add_node(&mut self, node: Node, out: &mut Vec<StrokePoint>) {
        if self.nodes.len() == 4 {
            self.nodes.remove(0);
        }
        self.nodes.push(node);
        // A span can be drawn once the node after it is known.
        let n = self.nodes.len();
        if n >= 3 {
            let (p1, p2, p3) = (self.nodes[n - 3], self.nodes[n - 2], self.nodes[n - 1]);
            let p0 = if n >= 4 { self.nodes[n - 4] } else { p1 };
            self.emit_span(p0, p1, p2, p3, out);
        }
    }

    /// Emit the curve from `p1` to `p2`; `p0` and `p3` shape its tangents.
    fn emit_span(&mut self, p0: Node, p1: Node, p2: Node, p3: Node, out: &mut Vec<StrokePoint>) {
        let chord = (p2.pos - p1.pos).length();
        if chord < 1e-4 {
            return;
        }
        // Chord-length-weighted tangents: well behaved when samples are
        // unevenly spaced, unlike uniform Catmull-Rom.
        let d0 = (p1.pos - p0.pos).length();
        let d2 = (p3.pos - p2.pos).length();
        let m1 = (p2.pos - p0.pos) * (chord / (chord + d0).max(1e-6));
        let m2 = (p3.pos - p1.pos) * (chord / (chord + d2).max(1e-6));
        let steps = ((chord / MAX_PIECE).ceil() as usize).clamp(1, 256);
        let mut prev = self.tail.unwrap_or_default();
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let (t2, t3) = (t * t, t * t * t);
            let pos = p1.pos * (2.0 * t3 - 3.0 * t2 + 1.0) + m1 * (t3 - 2.0 * t2 + t) + p2.pos * (-2.0 * t3 + 3.0 * t2) + m2 * (t3 - t2);
            let delta = pos - prev.pos;
            let len = delta.length();
            if len < 1e-5 {
                continue;
            }
            let l = |a: f32, b: f32| a + (b - a) * t;
            let point = StrokePoint {
                pos,
                pressure: l(p1.pressure, p2.pressure).clamp(0.0, 1.0),
                tilt: p1.tilt + (p2.tilt - p1.tilt) * t,
                speed: l(p1.speed, p2.speed),
                dir: delta.y.atan2(delta.x),
                time: l(p1.time, p2.time),
                dist: prev.dist + len,
                seed: self.seed,
                less: taken_off(self.taper, prev.dist + len, self.total),
            };
            out.push(point);
            prev = point;
        }
        self.tail = Some(prev);
    }
}

/// Steps along a path at a (possibly varying) spacing, for dab-based engines.
#[derive(Clone, Copy, Debug, Default)]
pub struct Spacer {
    until_next: f32,
}

impl Spacer {
    /// The first dab is placed by the engine at the stroke start; the next
    /// one follows after `first_step`.
    pub fn new(first_step: f32) -> Self {
        Self { until_next: first_step.max(0.1) }
    }

    /// Walk from `a` to `b`, appending a point wherever a dab is due.
    /// `step_at` gives the distance to the following dab.
    pub fn walk(&mut self, a: &StrokePoint, b: &StrokePoint, mut step_at: impl FnMut(&StrokePoint) -> f32, out: &mut Vec<StrokePoint>) {
        let len = (b.pos - a.pos).length();
        if len <= 0.0 {
            return;
        }
        let mut pos = 0.0;
        while self.until_next <= len - pos {
            pos += self.until_next;
            let p = StrokePoint::lerp(a, b, pos / len);
            self.until_next = step_at(&p).max(0.1);
            out.push(p);
        }
        self.until_next -= len - pos;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(smoothing: f32, samples: &[RawSample]) -> Vec<StrokePoint> {
        let mut pb = PathBuilder::new(smoothing, 1.0);
        let mut out = vec![pb.begin(samples[0])];
        for s in &samples[1..] {
            pb.push(*s, &mut out);
        }
        pb.finish(&mut out);
        out
    }

    fn line(n: usize, step: f32) -> Vec<RawSample> {
        (0..n).map(|i| RawSample::new(10.0 + i as f32 * step, 20.0, 0.5, i as f64 * 0.005)).collect()
    }

    #[test]
    fn straight_line_is_reproduced_end_to_end() {
        for smoothing in [0.0, 0.5, 1.0] {
            let pts = run(smoothing, &line(40, 5.0));
            let first = pts.first().unwrap();
            let last = pts.last().unwrap();
            assert!((first.pos - vec2(10.0, 20.0)).length() < 1e-3);
            assert!((last.pos - vec2(205.0, 20.0)).length() < 0.05, "smoothing {smoothing}: ends at {:?}", last.pos);
            assert!(pts.iter().all(|p| (p.pos.y - 20.0).abs() < 1e-3));
            assert!((last.dist - 195.0).abs() < 0.2, "{}", last.dist);
        }
    }

    #[test]
    fn pieces_are_short_and_monotonic() {
        let pts = run(0.0, &line(10, 40.0));
        for w in pts.windows(2) {
            let d = (w[1].pos - w[0].pos).length();
            assert!(d <= MAX_PIECE + 1e-3, "{d}");
            assert!(w[1].dist > w[0].dist);
            assert!(w[1].time >= w[0].time);
        }
    }

    #[test]
    fn single_click_yields_just_the_start_point() {
        let pts = run(0.3, &[RawSample::new(5.0, 5.0, 1.0, 0.0)]);
        assert_eq!(pts.len(), 1);
    }

    #[test]
    fn corner_is_rounded_but_stays_close() {
        let mut s = Vec::new();
        for i in 0..10 {
            s.push(RawSample::new(i as f32 * 10.0, 0.0, 1.0, i as f64 * 0.01));
        }
        for i in 1..10 {
            s.push(RawSample::new(90.0, i as f32 * 10.0, 1.0, (9 + i) as f64 * 0.01));
        }
        let pts = run(0.0, &s);
        // Every emitted point stays near the L-shaped input polyline.
        for p in &pts {
            let d = if p.pos.y < 0.5 { p.pos.y.abs() } else { (p.pos.x - 90.0).abs().min(p.pos.y.abs()) };
            assert!(d < 2.5, "{:?} strays {d}", p.pos);
        }
        // Without smoothing the path passes through every input sample.
        for q in &s {
            let near = pts.iter().map(|p| (p.pos - q.pos).length()).fold(f32::MAX, f32::min);
            assert!(near < 1.1, "sample {:?} missed by {near}", q.pos);
        }
    }

    #[test]
    fn smoothing_reduces_jitter() {
        let mut s = Vec::new();
        for i in 0..200 {
            let wobble = if i % 2 == 0 { 3.0 } else { -3.0 };
            s.push(RawSample::new(i as f32 * 2.0, 50.0 + wobble, 1.0, i as f64 * 0.004));
        }
        let rough =
            |pts: &[StrokePoint]| pts.iter().skip(pts.len() / 4).take(pts.len() / 2).map(|p| (p.pos.y - 50.0).abs()).fold(0.0f32, f32::max);
        let raw = rough(&run(0.0, &s));
        let smooth = rough(&run(0.6, &s));
        assert!(raw > 2.5, "{raw}");
        assert!(smooth < raw * 0.25, "smooth {smooth} vs raw {raw}");
    }

    #[test]
    fn speed_tracks_motion() {
        let slow = run(0.0, &(0..50).map(|i| RawSample::new(i as f32, 0.0, 1.0, i as f64 * 0.01)).collect::<Vec<_>>());
        let fast = run(0.0, &(0..50).map(|i| RawSample::new(i as f32 * 30.0, 0.0, 1.0, i as f64 * 0.01)).collect::<Vec<_>>());
        assert!(slow.last().unwrap().speed < 0.1);
        assert!(fast.last().unwrap().speed > 0.8);
    }

    #[test]
    fn spacer_places_evenly_across_pieces() {
        let pts = run(0.0, &line(40, 5.0));
        let mut spacer = Spacer::new(10.0);
        let mut dabs = Vec::new();
        for w in pts.windows(2) {
            spacer.walk(&w[0], &w[1], |_| 10.0, &mut dabs);
        }
        assert_eq!(dabs.len(), 19);
        for (i, d) in dabs.iter().enumerate() {
            assert!((d.pos.x - (20.0 + i as f32 * 10.0)).abs() < 0.05, "{i}: {}", d.pos.x);
        }
    }
}
