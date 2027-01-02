//! Paths with fewer nodes that run nearly as they did.

use super::{Affine, Kind, Node, Path, Vector, cubic, pt};
use crate::trace::fit;
use eframe::egui::Vec2;

/// A bend that is sharper than this, in radians, over a little of the line
/// either way is a corner.
const SHARP: f32 = 0.6;

impl Path {
    /// The path with as few nodes as it takes to be no further than `near`
    /// from what it was. Corners stay, but for those of bumps smaller than that.
    pub fn simpler(&self, near: f32) -> Path {
        let n = self.nodes.len();
        if n < 3 || near <= 0.0 {
            return self.clone();
        }
        // Points along it, and how far along each is.
        let mut points: Vec<Vec2> = Vec::new();
        let mut nodes: Vec<usize> = Vec::new();
        for i in 0..self.segments() {
            let c = self.curve(i);
            let long = (c[1] - c[0]).length() + (c[2] - c[1]).length() + (c[3] - c[2]).length();
            let steps = ((long / (near * 2.0)).ceil() as usize).clamp(6, 60);
            nodes.push(points.len());
            points.extend((0..steps).map(|k| cubic(c, k as f32 / steps as f32)));
        }
        if !self.closed {
            nodes.push(points.len());
            points.push(self.nodes[n - 1].pos());
        }
        let all = points.len();
        let mut along = vec![0.0f32; all + 1];
        (0..all).for_each(|i| along[i + 1] = along[i] + (points[(i + 1) % all] - points[i]).length());
        let whole = if self.closed { along[all] } else { along[all - 1] };
        if whole < near {
            return self.clone();
        }
        // The point so far along, round and round if it is closed.
        let at = |s: f32| {
            let s = if self.closed { s.rem_euclid(whole) } else { s.clamp(0.0, whole) };
            let i = along.partition_point(|a| *a <= s).clamp(1, along.len() - 1) - 1;
            let (from, to) = (points[i], points[(i + 1) % all]);
            from + (to - from) * ((s - along[i]) / (along[i + 1] - along[i]).max(1e-9)).clamp(0.0, 1.0)
        };
        // Which way it goes from a point, one way or the other: as far along
        // as its bumps are of no account.
        let reach = (near * 3.0).min(whole / 6.0);
        let way = |s: f32, by: f32| {
            let (p, q, r) = (at(s), at(s + by), at(s + by * 2.0));
            ((q - p) * 2.0 - (r - p) * 0.5).normalized()
        };
        let turn = |s: f32| {
            let (a, b) = (at(s) - at(s - reach), at(s + reach) - at(s));
            super::cross(a, b).atan2(a.dot(b)).abs()
        };
        let turns: Vec<(usize, f32)> = nodes.iter().map(|i| (*i, turn(along[*i]))).collect();
        let apart = |i: usize, k: usize| {
            let d = (along[i] - along[k]).abs();
            if self.closed { d.min(whole - d) } else { d }
        };
        let is_corner = |(i, sharp): &(usize, f32)| {
            let sharpest = turns.iter().all(|(k, other)| k == i || apart(*i, *k) > reach || other < sharp || (other == sharp && k > i));
            *sharp > SHARP && sharpest && (self.closed || (*i > 0 && *i < all - 1))
        };
        let corners: Vec<usize> = turns.iter().filter(|t| is_corner(t)).map(|t| t.0).collect();

        // From one corner to the next, or from end to end.
        let mut knots = corners.clone();
        if !self.closed {
            knots.insert(0, 0);
            knots.push(all - 1);
        } else if knots.is_empty() {
            knots.push(0);
        }
        let runs = if self.closed { knots.len() } else { knots.len() - 1 };
        let mut curves: Vec<[Vec2; 4]> = Vec::new();
        let mut starts = Vec::new();
        for k in 0..runs {
            let (from, to) = (knots[k], knots[(k + 1) % knots.len()]);
            let steps = if to > from { to - from } else { to + all - from };
            let run: Vec<Vec2> = (0..=steps).map(|i| points[(from + i) % all]).collect();
            let step = reach.min((along[from + steps.min(all - from)] - along[from]).max(near) / 4.0) / 2.0;
            let (out, back) = if corners.is_empty() && self.closed {
                let along = (at(step) - at(-step)).normalized();
                (along, -along)
            } else {
                (way(along[from], step), way(along[to], -step))
            };
            starts.push(curves.len());
            curves.extend(fit(&run, out, back, (near, 2)));
        }
        let m = curves.len();
        let straight: Vec<bool> = curves.iter().map(|c| super::bend::is_straight(*c)).collect();
        let handle = |i: usize, v: Vec2| if straight[i] { Vec2::ZERO } else { v };
        let smooth = |i: usize, b: Vec2, a: Vec2| (corners.is_empty() || !starts.contains(&i)) && a != Vec2::ZERO && b != Vec2::ZERO;
        let mut made: Vec<Node> = (0..m)
            .map(|i| {
                let before = if i > 0 || self.closed { Some((i + m - 1) % m) } else { None };
                let b = before.map_or(Vec2::ZERO, |k| handle(k, curves[k][2] - curves[k][3]));
                let a = handle(i, curves[i][1] - curves[i][0]);
                Node { at: pt(curves[i][0]), before: pt(b), after: pt(a), smooth: smooth(i, b, a) }
            })
            .collect();
        if !self.closed {
            let c = curves[m - 1];
            made.push(Node { at: pt(c[3]), before: pt(handle(m - 1, c[2] - c[3])), after: [0.0; 2], smooth: false });
        }
        if made.len() < n && made.len() > 1 { Path { nodes: made, closed: self.closed } } else { self.clone() }
    }
}

impl Vector {
    /// Give some paths as few nodes as it takes to be no further than `near`
    /// pixels of the image from where they were.
    pub fn simplify(&mut self, ids: &[u64], near: f32) {
        for object in self.objects.iter_mut().filter(|o| ids.contains(&o.id)) {
            let near = near / stretch(&object.matrix);
            match &mut object.kind {
                Kind::Path(path) => *path = path.simpler(near),
                Kind::Joined(paths) => paths.iter_mut().for_each(|p| *p = p.simpler(near)),
                Kind::Text(_) => {}
            }
        }
    }
}

fn stretch(m: &Affine) -> f32 {
    m.stretch().max(1e-3)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::vec2;

    /// How far the points of one line are at most from another.
    fn far(a: &Path, b: &Path) -> f32 {
        let (a, mut line) = (a.flatten(0.02), b.flatten(0.02));
        line.extend(b.closed.then(|| line[0]));
        let from = |p: Vec2| {
            let to = |w: &[Vec2]| {
                let d = w[1] - w[0];
                let t = ((p - w[0]).dot(d) / d.length_sq().max(1e-9)).clamp(0.0, 1.0);
                (w[0] + d * t - p).length()
            };
            line.windows(2).map(to).fold(f32::MAX, f32::min)
        };
        a.iter().map(|p| from(*p)).fold(0.0, f32::max)
    }

    #[test]
    fn fewer_nodes_run_nearly_the_same_way() {
        // An oval of many nodes, and a wave drawn by an unsteady hand.
        let oval = Path::polygon(&Path::ellipse(vec2(0.0, 0.0), vec2(200.0, 100.0)).flatten(0.05), true);
        let made = oval.simpler(0.5);
        assert!(oval.nodes.len() > 40 && made.nodes.len() <= 9 && made.closed, "{} of {}", made.nodes.len(), oval.nodes.len());
        assert!(far(&made, &oval) < 0.7, "{}", far(&made, &oval));
        let shaky = |i: i32| vec2(i as f32 * 3.0, (i as f32 * 0.1).sin() * 50.0 + if i % 2 == 0 { 0.4 } else { -0.4 });
        let wave = Path::polygon(&(0..100).map(shaky).collect::<Vec<_>>(), false);
        let made = wave.simpler(1.5);
        assert!(made.nodes.len() <= 12 && !made.closed, "{} nodes", made.nodes.len());
        assert!(far(&made, &wave) < 2.0, "{}", far(&made, &wave));
        assert!(made.nodes[0].pos() == shaky(0) && made.nodes[made.nodes.len() - 1].pos() == shaky(99));
        assert!(made.nodes[1..made.nodes.len() - 1].iter().all(|n| n.smooth));
    }

    #[test]
    fn corners_stay_and_nothing_gets_worse() {
        // A box with nodes along its sides.
        let mut points = Vec::new();
        for (a, b) in [((0.0, 0.0), (90.0, 0.0)), ((90.0, 0.0), (90.0, 60.0)), ((90.0, 60.0), (0.0, 60.0)), ((0.0, 60.0), (0.0, 0.0))] {
            let (a, b) = (Vec2::from(a), Vec2::from(b));
            points.extend((0..6).map(|k| a + (b - a) * k as f32 / 6.0));
        }
        let made = Path::polygon(&points, true).simpler(1.0);
        let corners: Vec<Vec2> = made.nodes.iter().map(|n| n.pos()).collect();
        assert_eq!(corners, [vec2(0.0, 0.0), vec2(90.0, 0.0), vec2(90.0, 60.0), vec2(0.0, 60.0)]);
        assert!(made.nodes.iter().all(|n| n.is_corner()));
        for path in [Path::rect(vec2(0.0, 0.0), vec2(9.0, 9.0)), Path::ellipse(vec2(0.0, 0.0), vec2(90.0, 50.0))] {
            assert!(path.simpler(0.1) == path && path.simpler(30.0).nodes.len() >= 2);
        }
        let none = Path::polygon(&[vec2(3.0, 3.0); 5], true);
        assert_eq!(none.simpler(1.0), none);
    }
}
