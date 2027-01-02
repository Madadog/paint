//! Corners made round.

use super::{Kind, Node, Path, Vector, cross, cubic, pt};
use eframe::egui::Vec2;

/// A curve from one place on it to another.
fn part(c: [Vec2; 4], from: f32, to: f32) -> [Vec2; 4] {
    let cut = |c: [Vec2; 4], t: f32| {
        let mix = |a: Vec2, b: Vec2| a + (b - a) * t;
        let (ab, bc, cd) = (mix(c[0], c[1]), mix(c[1], c[2]), mix(c[2], c[3]));
        let (abc, bcd) = (mix(ab, bc), mix(bc, cd));
        ([c[0], ab, abc, mix(abc, bcd)], [mix(abc, bcd), bcd, cd, c[3]])
    };
    let first = cut(c, to).0;
    cut(first, if to > 0.0 { from / to } else { 0.0 }).1
}

/// A piece of a path: what it runs along, how long it is, and how much of
/// either end a round corner takes.
struct Side {
    c: [Vec2; 4],
    straight: bool,
    /// How far along it each of some places is.
    gone: Vec<f32>,
    less: [f32; 2],
}

const PLACES: usize = 48;

impl Side {
    fn new(c: [Vec2; 4]) -> Side {
        let straight = c[0] == c[1] && c[2] == c[3];
        let mut gone = vec![0.0];
        for i in 1..=PLACES {
            let at = |i: usize| cubic(c, i as f32 / PLACES as f32);
            gone.push(gone[i - 1] + (at(i) - at(i - 1)).length());
        }
        Side { c, straight, gone, less: [0.0; 2] }
    }

    fn length(&self) -> f32 {
        self.gone[PLACES]
    }

    /// Where on the curve it is so far along.
    fn place(&self, long: f32) -> f32 {
        let i = self.gone.partition_point(|g| *g < long).clamp(1, PLACES);
        let (a, b) = (self.gone[i - 1], self.gone[i]);
        (i as f32 - 1.0 + ((long - a) / (b - a).max(1e-9)).clamp(0.0, 1.0)) / PLACES as f32
    }

    /// What is left of it, and which way it goes at both ends.
    fn rest(&self) -> ([Vec2; 4], [Vec2; 2]) {
        let c = self.c;
        if self.straight {
            let along = (c[3] - c[0]).normalized();
            let (a, b) = (c[0] + along * self.less[0], c[3] - along * self.less[1]);
            return ([a, a, b, b], [along; 2]);
        }
        let c = part(c, self.place(self.less[0]), self.place(self.length() - self.less[1]));
        (c, ways(&c))
    }
}

/// Which way a curve goes where it begins and where it ends.
fn ways(c: &[Vec2; 4]) -> [Vec2; 2] {
    let first = |p: [Vec2; 3]| p.into_iter().find(|d| d.length() > 1e-4).unwrap_or_default().normalized();
    [first([c[1] - c[0], c[2] - c[0], c[3] - c[0]]), first([c[3] - c[2], c[3] - c[1], c[3] - c[0]])]
}

impl Path {
    /// The path with each of its corners made an arc of this radius, or of
    /// as much as there is room for.
    pub fn rounded(&self, radius: f32) -> Path {
        let (n, m) = (self.nodes.len(), self.segments());
        if radius <= 0.0 || n < 3 && !(n == 2 && self.closed) {
            return self.clone();
        }
        let mut sides: Vec<Side> = (0..m).map(|i| Side::new(self.curve(i))).collect();
        // How sharply it turns at each node, and how much of the sides an arc
        // takes that touches both.
        let turn = |i: usize| {
            if !self.closed && (i == 0 || i == n - 1) {
                return 0.0;
            }
            let (a, b) = (ways(&sides[(i + m - 1) % m].c)[1], ways(&sides[i].c)[0]);
            cross(a, b).atan2(a.dot(b)).abs()
        };
        let turns: Vec<f32> = (0..n).map(turn).collect();
        let wants: Vec<f32> = turns.iter().map(|t| if *t < 0.05 { 0.0 } else { radius * (t * 0.5).min(1.55).tan() }).collect();
        // Two that share a side share it out.
        let room = |side: usize| {
            let (long, both) = (sides[side].length(), wants[side] + wants[(side + 1) % n]);
            if both > long { long / both } else { 1.0 }
        };
        let before = |i: usize| if i > 0 || self.closed { room((i + m - 1) % m) } else { 1.0 };
        let less: Vec<f32> = (0..n).map(|i| wants[i] * before(i).min(if i < m { room(i) } else { 1.0 })).collect();
        for i in 0..m {
            sides[i].less = [less[i], less[(i + 1) % n]];
        }
        let mut nodes: Vec<Node> = Vec::new();
        for i in 0..n {
            let before = (i > 0 || self.closed).then(|| sides[(i + m - 1) % m].rest());
            let after = (i < m).then(|| sides[i].rest());
            let (Some((c, [_, into])), Some((d, [out, _]))) = (before, after) else {
                nodes.push(self.nodes[i]);
                continue;
            };
            let plain = |v: Vec2| if v.length() < 1e-5 { Vec2::ZERO } else { v };
            if less[i] <= 1e-4 {
                let (b, a) = (plain(c[2] - c[3]), plain(d[1] - d[0]));
                nodes.push(Node { at: self.nodes[i].at, before: pt(b), after: pt(a), smooth: self.nodes[i].smooth });
                continue;
            }
            // A round piece from one side to the other.
            let (from, to) = (c[3], d[0]);
            let angle = cross(into, out).atan2(into.dot(out)).abs();
            let r = (to - from).length() / (2.0 * (angle * 0.5).sin()).max(1e-3);
            let reach = 4.0 / 3.0 * (angle * 0.25).tan() * r;
            let (b, a) = (plain(c[2] - c[3]), plain(d[1] - d[0]));
            nodes.push(Node { at: pt(from), before: pt(b), after: pt(into * reach), smooth: b != Vec2::ZERO });
            nodes.push(Node { at: pt(to), before: pt(out * -reach), after: pt(a), smooth: a != Vec2::ZERO });
        }
        // Where two arcs meet there is nothing of a side left.
        let mut i = 0;
        while i < nodes.len() && nodes.len() > 2 {
            let k = (i + 1) % nodes.len();
            let (a, b) = (nodes[i], nodes[k]);
            if (a.pos() - b.pos()).length() < 1e-3 && a.after == [0.0; 2] && b.before == [0.0; 2] && (k > 0 || self.closed) {
                nodes[i] = Node { after: b.after, smooth: a.before != [0.0; 2] && b.after != [0.0; 2], ..a };
                nodes.remove(k);
            } else {
                i += 1;
            }
        }
        Path { nodes, closed: self.closed }
    }
}

impl Vector {
    /// Make the corners of some paths arcs of this radius, in pixels of the
    /// image.
    pub fn round(&mut self, ids: &[u64], radius: f32) {
        for object in self.objects.iter_mut().filter(|o| ids.contains(&o.id)) {
            let radius = radius / object.matrix.stretch().max(1e-3);
            match &mut object.kind {
                Kind::Path(path) => *path = path.rounded(radius),
                Kind::Joined(paths) => paths.iter_mut().for_each(|p| *p = p.rounded(radius)),
                Kind::Text(_) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::vec2;

    #[test]
    fn a_box_gets_round_corners_as_far_as_there_is_room() {
        let plain = Path::rect(vec2(10.0, 20.0), vec2(110.0, 80.0));
        assert_eq!(plain.rounded(0.0), plain);
        for (radius, real, nodes) in [(12.0, 12.0, 8), (500.0, 30.0, 6)] {
            let made = plain.rounded(radius);
            assert_eq!(made.nodes.len(), nodes);
            let (low, high) = (vec2(10.0 + real, 20.0 + real), vec2(110.0 - real, 80.0 - real));
            for p in made.flatten(0.01) {
                let off = (p - p.clamp(low, high)).length() - real;
                assert!(off.abs() < 0.05, "{radius}: {off} at {p:?}");
            }
        }
    }

    #[test]
    fn stars_and_open_and_curved_lines_are_rounded_too() {
        let star = Path::star(vec2(0.0, 0.0), vec2(100.0, 100.0), 5, 0.5);
        assert!(star.nodes.len() == 10 && star.nodes[0].pos() == vec2(50.0, 0.0));
        let made = star.rounded(4.0);
        assert!(made.nodes.len() == 20 && made.flatten(0.1).iter().all(|p| p.y > 3.0));
        assert_eq!(Path::star(vec2(0.0, 0.0), vec2(100.0, 100.0), 6, 0.0).nodes.len(), 6);
        let open = Path::polygon(&[vec2(0.0, 0.0), vec2(50.0, 0.0), vec2(50.0, 50.0)], false).rounded(10.0);
        assert!(open.nodes.len() == 4 && open.nodes[0].pos() == vec2(0.0, 0.0) && open.nodes[3].pos() == vec2(50.0, 50.0));
        assert!((open.nodes[1].pos() - vec2(40.0, 0.0)).length() < 0.01);
        // What has no corners stays, and a half circle's two go.
        let oval = Path::ellipse(vec2(0.0, 0.0), vec2(60.0, 60.0));
        let same = oval.rounded(5.0);
        assert!(same.nodes.iter().zip(&oval.nodes).all(|(a, b)| (a.pos() - b.pos()).length() < 0.01 && a.smooth));
        let mut half = oval.clone();
        half.nodes.truncate(3);
        half.nodes[0].before = [0.0; 2];
        half.nodes[2].after = [0.0; 2];
        let made = half.rounded(5.0);
        assert!(made.nodes.len() == 5, "{}", made.nodes.len());
        let sharpest = made.flatten(0.05);
        let turns = (0..sharpest.len()).map(|i| {
            let n = sharpest.len();
            let (a, b) = (sharpest[(i + 1) % n] - sharpest[i], sharpest[(i + 2) % n] - sharpest[(i + 1) % n]);
            cross(a, b).atan2(a.dot(b)).abs()
        });
        assert!(turns.fold(0.0, f32::max) < 0.5);
    }
}
