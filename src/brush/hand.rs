//! Help for the hand: a brush that hangs behind the pen on a string, strokes
//! evened out once they are drawn, and ends that run to a point.

use super::path::{PathBuilder, StrokePoint};
use super::{EngineKind, RawSample};
use eframe::egui::Vec2;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hand {
    /// How far the brush hangs behind the pen, in points on the screen.
    pub string: f32,
    /// How much the stroke is evened out once it is drawn, from 0 to 1.
    pub after: f32,
    /// Over how many pixels it grows to its full width where it begins, and
    /// comes to a point where it ends.
    pub taper: [f32; 2],
}

impl Hand {
    pub fn is_none(&self) -> bool {
        *self == Hand::default()
    }

    /// Whether a stroke can only be finished once all of it is known.
    pub fn waits(&self) -> bool {
        self.after > 0.0 || self.taper.iter().any(|t| *t > 0.0)
    }
}

/// How much of a stroke's width is taken off at a place so far along it, if
/// it is so long in all.
pub fn taken_off(taper: [f32; 2], dist: f32, total: Option<f32>) -> f32 {
    let [mut from, mut to] = taper.map(|t| t.max(0.0));
    if let Some(total) = total {
        // A dot has no ends to speak of.
        if total < 1.0 {
            return 0.0;
        }
        let fit = (total / (from + to).max(1e-3)).min(1.0);
        (from, to) = (from * fit, to * fit);
    }
    let rise = |along: f32, over: f32| {
        let t = if over > 0.0 { (along / over).clamp(0.0, 1.0) } else { 1.0 };
        t * (2.0 - t)
    };
    1.0 - rise(dist, from) * total.map_or(1.0, |total| rise(total - dist, to))
}

/// The string a brush hangs on: it goes nowhere until that is tight.
#[derive(Clone, Copy, Debug)]
pub struct Leash {
    long: f32,
    at: Vec2,
}

impl Leash {
    pub fn new(long: f32, at: Vec2) -> Leash {
        Leash { long, at }
    }

    pub fn at(&self) -> Vec2 {
        self.at
    }

    /// The pen has gone somewhere: where that takes the brush.
    pub fn pull(&mut self, mut s: RawSample) -> RawSample {
        let way = s.pos - self.at;
        let far = way.length();
        if far > self.long {
            self.at += way * ((far - self.long) / far);
        }
        s.pos = self.at;
        s
    }
}

/// What a finished stroke is drawn again from.
pub struct Again {
    pub samples: Vec<RawSample>,
    pub total: f32,
}

/// Work out the stroke that these samples make, evened out.
pub fn again(samples: &[RawSample], hand: &Hand, smoothing: f32, zoom: f32) -> Option<Again> {
    let (first, rest) = samples.split_first()?;
    let mut path = PathBuilder::new(smoothing, zoom);
    let mut points = vec![path.begin(*first)];
    for s in rest {
        path.push(*s, &mut points);
    }
    path.finish(&mut points);
    even_out(&mut points, hand.after.clamp(0.0, 1.0).powi(2) * 80.0 / zoom.max(1e-3));
    let samples =
        points.iter().map(|p| RawSample { pos: p.pos, pressure: p.pressure, tilt: p.tilt, time: first.time + f64::from(p.time) }).collect();
    Some(Again { samples, total: points.last()?.dist })
}

/// Take the wobbles out of a path that are shorter than about so many
/// pixels. Its ends and its corners stay where they are.
fn even_out(points: &mut [StrokePoint], wide: f32) {
    if wide < 0.1 || points.len() < 3 {
        return;
    }
    let corners = corners(points, (wide * 0.5).clamp(3.0, 40.0));
    for w in corners.windows(2) {
        let part = &mut points[w[0]..=w[1]];
        let (begin, end) = (part[0].dist, part[part.len() - 1].dist);
        let width: Vec<f32> = part.iter().map(|p| wide.min((p.dist - begin) / 2.5).min((end - p.dist) / 2.5)).collect();
        let at: Vec<f32> = part.iter().map(|p| p.dist).collect();
        let was: Vec<[f32; 3]> = part.iter().map(|p| [p.pos.x, p.pos.y, p.pressure]).collect();
        let soft = blurred(&was, &at, &width);
        // A plain mean would pull every bend inwards: what it took away is
        // evened out as well, and put back.
        let lost: Vec<[f32; 3]> = was.iter().zip(&soft).map(|(a, b)| std::array::from_fn(|c| a[c] - b[c])).collect();
        let back = blurred(&lost, &at, &width);
        for ((p, a), b) in part.iter_mut().zip(&soft).zip(&back) {
            p.pos = Vec2::new(a[0] + b[0], a[1] + b[1]);
            p.pressure = (a[2] + b[2]).clamp(0.0, 1.0);
        }
    }
    let mut dist = 0.0;
    for i in 1..points.len() {
        dist += (points[i].pos - points[i - 1].pos).length();
        points[i].dist = dist;
    }
}

/// Means along a path, each over its own width.
fn blurred(v: &[[f32; 3]], at: &[f32], width: &[f32]) -> Vec<[f32; 3]> {
    (0..v.len())
        .map(|i| {
            let wide = width[i];
            if wide < 0.05 {
                return v[i];
            }
            let (mut sum, mut all) = ([0.0f32; 3], 0.0f32);
            let mut add = |j: usize| -> bool {
                let off = (at[j] - at[i]) / wide;
                if off.abs() > 2.5 {
                    return false;
                }
                // As much as there is of the path about each.
                let room = (at[(j + 1).min(at.len() - 1)] - at[j.saturating_sub(1)]).max(1e-4);
                let by = (-0.5 * off * off).exp() * room;
                (0..3).for_each(|c| sum[c] += v[j][c] * by);
                all += by;
                true
            };
            let _ = (0..=i).rev().all(&mut add) | (i + 1..v.len()).all(&mut add);
            sum.map(|s| s / all)
        })
        .collect()
}

/// Where a path turns sharply, seen over so many pixels either way, with its
/// two ends.
fn corners(points: &[StrokePoint], over: f32) -> Vec<usize> {
    let last = points.len() - 1;
    let (mut from, mut to) = (0, 0);
    let mut turns = vec![1.0f32; points.len()];
    for i in 1..last {
        while points[i].dist - points[from].dist > over {
            from += 1;
        }
        while to < last && points[to].dist - points[i].dist < over {
            to += 1;
        }
        let (a, b) = (points[i].pos - points[from].pos, points[to].pos - points[i].pos);
        // Near the ends there is too little to tell by.
        if points[i].dist > over && points[last].dist - points[i].dist > over {
            turns[i] = a.normalized().dot(b.normalized());
        }
    }
    // By more than 75 degrees, at the sharpest place near by.
    let mut all = vec![0];
    for i in 1..last {
        let near = |j: usize| (points[i].dist - points[j].dist).abs() <= over;
        let sharpest = || {
            (0..i).rev().take_while(|j| near(*j)).all(|j| turns[j] > turns[i])
                && (i + 1..points.len()).take_while(|j| near(*j)).all(|j| turns[j] >= turns[i])
        };
        if turns[i] < 0.26 && sharpest() {
            all.push(i);
        }
    }
    all.push(last);
    all
}

/// Whether an engine goes on by itself while the pen rests.
pub fn flows(engine: EngineKind, hold: bool) -> bool {
    hold || matches!(engine, EngineKind::Airbrush | EngineKind::Spray | EngineKind::Warp | EngineKind::Water | EngineKind::Nib)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::vec2;

    fn points(of: impl Fn(f32) -> Vec2, n: usize) -> Vec<StrokePoint> {
        let mut dist = 0.0;
        let mut last = of(0.0);
        (0..n)
            .map(|i| {
                let pos = of(i as f32 / (n - 1) as f32);
                dist += (pos - last).length();
                last = pos;
                StrokePoint { pos, pressure: 0.5, dist, time: i as f32 * 0.002, ..Default::default() }
            })
            .collect()
    }

    #[test]
    fn a_string_keeps_still_until_it_is_tight() {
        let mut leash = Leash::new(10.0, vec2(0.0, 0.0));
        let mut to = |x: f32, y: f32| leash.pull(RawSample::new(x, y, 1.0, 0.0)).pos;
        assert_eq!(to(6.0, 7.0), vec2(0.0, 0.0));
        assert_eq!(to(30.0, 0.0), vec2(20.0, 0.0));
        // Back again within reach: nothing.
        assert_eq!(to(15.0, 3.0), vec2(20.0, 0.0));
    }

    #[test]
    fn wobbles_go_and_the_shape_stays() {
        // A wobbly arc: much nearer to the true one afterwards.
        let arc = |t: f32| vec2(200.0 * (t * 3.0).cos(), 200.0 * (t * 3.0).sin());
        let wobbly = |t: f32| arc(t) * (1.0 + 0.01 * (t * 300.0).sin());
        let mut p = points(wobbly, 400);
        let off = |p: &[StrokePoint]| p.iter().map(|p| (p.pos.length() - 200.0).abs()).fold(0.0, f32::max);
        let ends = [p[0].pos, p[399].pos];
        let before = off(&p);
        even_out(&mut p, 16.0);
        assert!(before > 1.9 && off(&p[20..380]) < 0.4, "{before} {}", off(&p[20..380]));
        assert_eq!([p[0].pos, p[399].pos], ends);
        // A corner stays one.
        let bent = |t: f32| if t < 0.5 { vec2(t * 400.0, 0.0) } else { vec2(200.0, (t - 0.5) * 400.0) };
        let mut p = points(bent, 401);
        even_out(&mut p, 20.0);
        let near = p.iter().map(|p| (p.pos - vec2(200.0, 0.0)).length()).fold(f32::MAX, f32::min);
        assert!(near < 1.0, "{near}");
    }

    #[test]
    fn ends_come_to_a_point() {
        let taper = [10.0, 20.0];
        let wide = |dist: f32, total: f32| 1.0 - taken_off(taper, dist, Some(total));
        assert_eq!((wide(0.0, 100.0), wide(50.0, 100.0), wide(100.0, 100.0)), (0.0, 1.0, 0.0));
        assert!(wide(5.0, 100.0) > 0.5 && wide(90.0, 100.0) > 0.5);
        // A short one still gets to its full width, and a dot has it.
        assert!(wide(5.0, 15.0) > 0.99);
        assert_eq!(taken_off(taper, 0.0, Some(0.0)), 0.0);
        // While it is drawn, only the beginning is known.
        assert_eq!(taken_off(taper, 50.0, None), 0.0);
    }
}
