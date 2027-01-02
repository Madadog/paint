//! Shapes made of other shapes: added together, cut out of one another,
//! joined end to end, and cut in two.
//!
//! Adding and cutting keep the curves curves. Every outline is split where
//! it meets another, and where it crosses itself; then each piece is asked
//! whether the new shape is on one side of it and not on the other. Those
//! that have it on one side only are its outline, and are put together end
//! to end. Pieces that lie on top of one another (boxes that share a side)
//! count as one.

use super::{Affine, Kind, Node, Object, Path, Vector, pt};
use eframe::egui::{Vec2, vec2};
use std::collections::HashMap;

/// What comes of several shapes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combine {
    /// All that any of them covers.
    Add,
    /// The lowest without what the others cover.
    Cut,
    /// What every one of them covers.
    Overlap,
    /// What an odd number of them cover: of two, all but the overlap.
    LeaveOut,
}

impl Combine {
    pub const ALL: [Combine; 4] = [Combine::Add, Combine::Cut, Combine::Overlap, Combine::LeaveOut];

    pub fn name(self) -> &'static str {
        match self {
            Combine::Add => "Add together",
            Combine::Cut => "Cut out of the lowest",
            Combine::Overlap => "Keep the overlap",
            Combine::LeaveOut => "Leave out the overlap",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Combine::Add => "One shape of all that they cover",
            Combine::Cut => "The lowest shape, less whatever the others cover",
            Combine::Overlap => "Only what all of them cover",
            Combine::LeaveOut => "What one covers and the other does not",
        }
    }

    /// Whether a place is inside the new shape, from which of the old ones
    /// it is inside.
    fn inside(self, turns: &[i32]) -> bool {
        let mut within = turns.iter().map(|t| *t != 0);
        match self {
            Combine::Add => within.any(|w| w),
            Combine::Cut => within.next() == Some(true) && !within.any(|w| w),
            Combine::Overlap => within.all(|w| w),
            Combine::LeaveOut => within.filter(|w| *w).count() % 2 == 1,
        }
    }
}

/// Places nearer than this, in pixels, are one place.
const NEAR: f64 = 2e-3;
/// The most curves that are worked on at once: the work grows as the
/// square of them.
const MOST: usize = 12_000;

type P = [f64; 2];
type Cubic = [P; 4];

fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1]]
}

fn mix(a: P, b: P, t: f64) -> P {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

fn far(a: P, b: P) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn cross(a: P, b: P) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn at(c: &Cubic, t: f64) -> P {
    let u = 1.0 - t;
    let k = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
    [0, 1].map(|i| (0..4).map(|j| c[j][i] * k[j]).sum())
}

/// The part of a curve between two places along it.
fn part(c: &Cubic, from: f64, to: f64) -> Cubic {
    // By blossoming: each control point takes some `from` and some `to`.
    let blossom = |ts: [f64; 3]| {
        let mut p = *c;
        for (level, t) in ts.into_iter().enumerate() {
            for i in 0..3 - level {
                p[i] = mix(p[i], p[i + 1], t);
            }
        }
        p[0]
    };
    [blossom([from; 3]), blossom([from, from, to]), blossom([from, to, to]), blossom([to; 3])]
}

/// How far its control points are off the straight line between its ends.
fn bend(c: &Cubic) -> f64 {
    far(c[1], mix(c[0], c[3], 1.0 / 3.0)).max(far(c[2], mix(c[0], c[3], 2.0 / 3.0)))
}

/// Where along a curve it turns back, left to right or up and down.
fn turns_back(c: &Cubic) -> Vec<f64> {
    let mut out = Vec::new();
    for i in 0..2 {
        let d = [c[1][i] - c[0][i], c[2][i] - c[1][i], c[3][i] - c[2][i]];
        let (a, b, k) = (d[0] - 2.0 * d[1] + d[2], 2.0 * (d[1] - d[0]), d[0]);
        let size = d.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
        if size == 0.0 {
            continue;
        }
        if a.abs() < 1e-9 * size {
            out.push(-k / b);
        } else {
            let under = b * b - 4.0 * a * k;
            if under > 0.0 {
                // The steadier way to work out both roots.
                let q = -0.5 * (b + under.sqrt().copysign(b));
                out.extend([q / a, k / q]);
            }
        }
    }
    out.retain(|t| *t > 1e-6 && *t < 1.0 - 1e-6);
    out.sort_by(f64::total_cmp);
    out.dedup_by(|a, b| *a - *b < 1e-6);
    out
}

/// Part of an outline that only ever goes one way across and one way down.
struct Piece {
    /// The shape it belongs to, and which of all the curves it is part of.
    shape: usize,
    curve: usize,
    /// The part of that curve it is.
    from: f64,
    to: f64,
    c: Cubic,
    /// Where it is to be split.
    splits: Vec<f64>,
}

impl Piece {
    fn is_by(&self, p: P, reach: f64) -> bool {
        let (a, b) = (self.c[0], self.c[3]);
        (0..2).all(|i| p[i] >= a[i].min(b[i]) - reach && p[i] <= a[i].max(b[i]) + reach)
    }
}

/// The place on a curve nearest a point, and how far off it is.
fn nearest(c: &Cubic, p: P) -> (f64, f64) {
    let off = |t: f64| far(at(c, t), p);
    let mut best = (0..=12).map(|k| k as f64 / 12.0).min_by(|a, b| off(*a).total_cmp(&off(*b))).unwrap_or(0.0);
    let mut step = 1.0 / 12.0;
    while step > 1e-9 {
        step *= 0.5;
        for t in [best - step, best + step] {
            let t = t.clamp(0.0, 1.0);
            if off(t) < off(best) {
                best = t;
            }
        }
    }
    (best, off(best))
}

/// Find where two curves that do not turn back cross.
fn crossings(a: &Cubic, sa: [f64; 2], b: &Cubic, sb: [f64; 2], depth: u32, out: &mut Vec<[f64; 2]>) {
    let apart = (0..2).any(|i| {
        let (a0, a1, b0, b1) = (a[0][i].min(a[3][i]), a[0][i].max(a[3][i]), b[0][i].min(b[3][i]), b[0][i].max(b[3][i]));
        a1 < b0 - 1e-9 || b1 < a0 - 1e-9
    });
    if apart || out.len() > 32 {
        return;
    }
    let (ba, bb) = (bend(a), bend(b));
    if (ba < 1e-5 && bb < 1e-5) || depth == 0 {
        let (d, e) = (sub(a[3], a[0]), sub(b[3], b[0]));
        let det = cross(d, e);
        if det.abs() <= 1e-12 * (far(a[0], a[3]) * far(b[0], b[3])).max(1e-30) {
            return;
        }
        let w = sub(b[0], a[0]);
        let (t, u) = (cross(w, e) / det, cross(w, d) / det);
        // A little over the ends, so that nothing falls between two halves.
        if (-1e-6..=1.0 + 1e-6).contains(&t) && (-1e-6..=1.0 + 1e-6).contains(&u) {
            out.push([sa[0] + (sa[1] - sa[0]) * t, sb[0] + (sb[1] - sb[0]) * u]);
        }
        return;
    }
    let halves = |c: &Cubic, s: [f64; 2], split: bool| {
        if !split {
            return vec![(*c, s)];
        }
        let mid = 0.5 * (s[0] + s[1]);
        vec![(part(c, 0.0, 0.5), [s[0], mid]), (part(c, 0.5, 1.0), [mid, s[1]])]
    };
    for (a, sa) in halves(a, sa, ba >= bb || ba >= 1e-5) {
        for (b, sb) in halves(b, sb, bb > ba || bb >= 1e-5) {
            crossings(&a, sa, &b, sb, depth - 1, out);
        }
    }
}

/// Note on two pieces where each has to be split for the other.
fn meet(a: &mut Piece, b: &mut Piece) {
    let clear = (0..2).any(|i| {
        let (a, b) = ([a.c[0][i], a.c[3][i]], [b.c[0][i], b.c[3][i]]);
        a[0].max(a[1]) < b[0].min(b[1]) - NEAR || b[0].max(b[1]) < a[0].min(a[1]) - NEAR
    });
    if clear {
        return;
    }
    // Where an end of one lies on the other.
    let mut touch: Vec<[f64; 2]> = Vec::new();
    for (end, t) in [(0, 0.0), (3, 1.0)] {
        for (one, other, swap) in [(&*a, &*b, false), (&*b, &*a, true)] {
            if other.is_by(one.c[end], NEAR) {
                let (u, off) = nearest(&other.c, one.c[end]);
                if off < NEAR {
                    touch.push(if swap { [u, t] } else { [t, u] });
                }
            }
        }
    }
    let (first, last) = touch.iter().fold((2.0_f64, -1.0_f64), |m, t| (m.0.min(t[0]), m.1.max(t[0])));
    // Two that run along each other do not cross.
    let same = last > first
        && far(at(&a.c, first), at(&a.c, last)) > 4.0 * NEAR
        && [0.25, 0.5, 0.75].iter().all(|k| nearest(&b.c, at(&a.c, first + (last - first) * k)).1 < NEAR);
    if !same {
        crossings(&a.c, [0.0, 1.0], &b.c, [0.0, 1.0], 40, &mut touch);
    }
    for [t, u] in touch {
        a.splits.push(t.clamp(0.0, 1.0));
        b.splits.push(u.clamp(0.0, 1.0));
    }
}

/// The places outlines meet at: those next to each other are one.
#[derive(Default)]
struct Places {
    at: Vec<P>,
    grid: HashMap<[i64; 2], Vec<usize>>,
}

impl Places {
    fn place(&mut self, p: P) -> usize {
        let cell = p.map(|v| (v / (2.0 * NEAR)).floor() as i64);
        for dy in -1..=1 {
            for dx in -1..=1 {
                let near = self.grid.get(&[cell[0] + dx, cell[1] + dy]);
                if let Some(i) = near.into_iter().flatten().find(|i| far(self.at[**i], p) < 1.5 * NEAR) {
                    return *i;
                }
            }
        }
        self.at.push(p);
        self.grid.entry(cell).or_default().push(self.at.len() - 1);
        self.at.len() - 1
    }
}

/// A piece of outline between two places.
#[derive(Clone)]
struct Edge {
    shape: usize,
    curve: usize,
    from: f64,
    to: f64,
    ends: [usize; 2],
    c: Cubic,
}

impl Edge {
    /// Its turns round a point that lies next to it on the side that a
    /// line from the point towards larger `i` would cross it, or none.
    /// `i` is 0 for across and 1 for down.
    fn way(&self, i: usize) -> i32 {
        let j = 1 - i;
        if self.c[3][j] > self.c[0][j] { 1 } else { -1 }
    }

    /// Whether a line from `p` towards larger `i` crosses it.
    fn is_past(&self, p: P, i: usize) -> bool {
        let j = 1 - i;
        let (a, b) = (self.c[0], self.c[3]);
        if (a[j] <= p[j]) == (b[j] <= p[j]) || a[i].max(b[i]) < p[i] {
            return false;
        }
        if a[i].min(b[i]) > p[i] {
            return true;
        }
        let rises = b[j] > a[j];
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..50 {
            let mid = 0.5 * (lo + hi);
            if (at(&self.c, mid)[j] <= p[j]) == rises { lo = mid } else { hi = mid }
        }
        at(&self.c, lo)[i] > p[i]
    }

    fn reversed(&self) -> Edge {
        let [a, b, c, d] = self.c;
        Edge { from: self.to, to: self.from, ends: [self.ends[1], self.ends[0]], c: [d, c, b, a], ..*self }
    }

    /// The way it sets off.
    fn heading(&self) -> P {
        let away = self.c[1..].iter().map(|p| sub(*p, self.c[0])).find(|d| d[0].hypot(d[1]) > NEAR);
        away.unwrap_or(sub(self.c[3], self.c[0]))
    }
}

/// An outline to work on: its curves in the image's coordinates.
type Ring = Vec<Cubic>;

fn rings(paths: &[Path], m: &Affine) -> Vec<Ring> {
    let m = m.0.map(|v| v as f64);
    let put = |p: Vec2| {
        let (x, y) = (p.x as f64, p.y as f64);
        [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]]
    };
    paths
        .iter()
        .filter(|p| p.nodes.len() > 1)
        .map(|path| {
            let mut ring: Ring = (0..path.segments()).map(|i| path.curve(i).map(put)).collect();
            if let (false, Some(first), Some(last)) = (path.closed, ring.first(), ring.last()) {
                // Filling closes what is open.
                let (a, b) = (last[3], first[0]);
                ring.push([a, a, b, b]);
            }
            ring.retain(|c| c.iter().any(|p| far(*p, c[0]) > 1e-9));
            ring
        })
        .collect()
}

/// Several shapes made into one: each is given by its outlines, and the
/// new one is given by its own, holes running the other way round.
/// `None` if it cannot be done.
fn combined(shapes: &[Vec<Ring>], how: Combine) -> Option<Vec<Vec<Cubic>>> {
    let curves: Vec<&Cubic> = shapes.iter().flatten().flatten().collect();
    if curves.len() > MOST || curves.iter().any(|c| c.iter().flatten().any(|v| !v.is_finite() || v.abs() > 1e7)) {
        return None;
    }
    let mut pieces: Vec<Piece> = Vec::new();
    let owners = shapes.iter().enumerate().flat_map(|(i, s)| std::iter::repeat_n(i, s.iter().map(Vec::len).sum()));
    for ((curve, c), shape) in curves.iter().enumerate().zip(owners) {
        let mut from = 0.0;
        for to in turns_back(c).into_iter().chain([1.0]) {
            pieces.push(Piece { shape, curve, from, to, c: part(c, from, to), splits: vec![0.0, 1.0] });
            from = to;
        }
    }
    for i in 1..pieces.len() {
        let (before, rest) = pieces.split_at_mut(i);
        for other in before {
            meet(other, &mut rest[0]);
        }
    }

    // Split them, and bring ends that are next to each other together.
    let mut places = Places::default();
    let mut groups: Vec<Vec<Edge>> = Vec::new();
    let mut known: HashMap<[usize; 2], Vec<usize>> = HashMap::new();
    for piece in &mut pieces {
        piece.splits.sort_by(f64::total_cmp);
        let along = |t: f64| piece.from + (piece.to - piece.from) * t;
        let mut last = (0.0, places.place(piece.c[0]));
        for &t in &piece.splits[1..] {
            let end = places.place(at(&piece.c, t));
            if end == last.1 {
                continue;
            }
            let mut c = part(&piece.c, last.0, t);
            let ends = [last.1, end];
            (c[0], c[3]) = (places.at[ends[0]], places.at[ends[1]]);
            let edge = Edge { shape: piece.shape, curve: piece.curve, from: along(last.0), to: along(t), ends, c };
            last = (t, end);
            // One that lies on another counts with it.
            let between = known.entry([ends[0].min(ends[1]), ends[0].max(ends[1])]).or_default();
            let mid = at(&edge.c, 0.5);
            match between.iter().find(|g| nearest(&groups[**g][0].c, mid).1 < 2.0 * NEAR) {
                Some(g) => groups[*g].push(edge),
                None => {
                    between.push(groups.len());
                    groups.push(vec![edge]);
                }
            }
        }
    }

    // Keep those with the new shape on one side, which is made the right.
    let mut outline: Vec<Edge> = Vec::new();
    for (g, group) in groups.iter().enumerate() {
        let edge = &group[0];
        let mid = at(&edge.c, 0.5);
        let d = sub(edge.c[3], edge.c[0]);
        // Look from it across or down, whichever it is less along.
        let i = if d[1].abs() >= d[0].abs() { 0 } else { 1 };
        let mut turns = vec![0_i32; shapes.len()];
        for (_, other) in groups.iter().enumerate().filter(|(k, _)| *k != g) {
            if other[0].is_past(mid, i) {
                other.iter().for_each(|e| turns[e.shape] += e.way(i));
            }
        }
        let beyond = how.inside(&turns);
        group.iter().for_each(|e| turns[e.shape] += e.way(i));
        let before = how.inside(&turns);
        if before != beyond {
            // Going down, the right is towards smaller x; going across
            // rightwards, it is towards larger y.
            let forward = (edge.way(i) > 0) == (before == (i == 0));
            outline.push(if forward { edge.clone() } else { edge.reversed() });
        }
    }

    // End to end, turning as far right as can be where there is a choice,
    // so that outlines that touch at a point stay apart.
    let mut leaving: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, e) in outline.iter().enumerate() {
        leaving.entry(e.ends[0]).or_default().push(i);
    }
    let mut used = vec![false; outline.len()];
    let mut out = Vec::new();
    for start in 0..outline.len() {
        if used[start] {
            continue;
        }
        let mut ring: Vec<&Edge> = Vec::new();
        let mut now = start;
        loop {
            used[now] = true;
            let edge = &outline[now];
            ring.push(edge);
            if edge.ends[1] == outline[start].ends[0] {
                break;
            }
            let back = edge.reversed().heading();
            // The angle from the way back round to the way on, anticlockwise
            // as the screen shows it: the least is the sharpest right.
            let turn = |i: usize| {
                let on = outline[i].heading();
                (-cross(back, on)).atan2(back[0] * on[0] + back[1] * on[1]).rem_euclid(std::f64::consts::TAU)
            };
            let ways = leaving.get(&edge.ends[1]).into_iter().flatten().copied().filter(|i| !used[*i]);
            now = ways.min_by(|a, b| turn(*a).total_cmp(&turn(*b)))?;
        }
        let ring = tidied(&ring, &curves);
        let area: f64 = ring.iter().map(|c| (0..8).map(|k| cross(at(c, k as f64 / 8.0), at(c, (k + 1) as f64 / 8.0))).sum::<f64>()).sum();
        if area.abs() > 1e-3 {
            out.push(ring);
        }
    }
    Some(out)
}

/// The outline of all that some closed paths wind round, with none of it
/// running over itself. `stretch` is how many pixels their units are.
pub(super) fn merged(paths: &[Path], stretch: f32) -> Option<Vec<Path>> {
    let m = Affine::scale(stretch, stretch);
    let back = m.inverse()?;
    let made = combined(&[rings(paths, &m)], Combine::Add)?;
    Some(made.iter().map(|ring| path_of(ring, &back)).collect())
}

fn is_straight(c: &Cubic) -> bool {
    bend(c) < 1e-3 || (c[0] == c[1] && c[2] == c[3])
}

/// The pieces of a ring with those put together again that were one before
/// and need not have been split.
fn tidied(ring: &[&Edge], curves: &[&Cubic]) -> Vec<Cubic> {
    let mut out: Vec<(Edge, bool)> = Vec::new();
    let join = |a: &(Edge, bool), b: &(Edge, bool)| -> Option<(Edge, bool)> {
        let (ends, same) = ([a.0.ends[0], b.0.ends[1]], a.0.curve == b.0.curve && (a.0.to - b.0.from).abs() < 1e-9);
        if ends[0] == ends[1] {
            return None;
        }
        let (from, to) = (a.0.c[0], b.0.c[3]);
        if a.1 && b.1 {
            let (d, k) = (sub(to, from), sub(a.0.c[3], from));
            let on = cross(d, k).abs() < NEAR * d[0].hypot(d[1]) && k[0] * d[0] + k[1] * d[1] > 0.0 && far(from, to) > far(from, a.0.c[3]);
            return on.then_some((Edge { to: b.0.to, ends, c: [from, from, to, to], ..a.0 }, true));
        }
        if !same || (a.0.to > a.0.from) != (b.0.to > b.0.from) {
            return None;
        }
        let mut c = part(curves[a.0.curve], a.0.from, b.0.to);
        (c[0], c[3]) = (from, to);
        Some((Edge { to: b.0.to, ends, c, ..a.0 }, false))
    };
    for edge in ring {
        let mut next = ((*edge).clone(), is_straight(&edge.c));
        if next.1 {
            let [a, _, _, b] = next.0.c;
            next.0.c = [a, a, b, b];
        }
        match out.last().and_then(|last| join(last, &next)) {
            Some(both) => *out.last_mut().expect("there is a last") = both,
            None => out.push(next),
        }
    }
    // The ring may have been begun in the middle of one.
    if out.len() > 2
        && let Some(both) = join(&out[out.len() - 1], &out[0])
    {
        out.pop();
        out[0] = both;
    }
    out.into_iter().map(|e| e.0.c).collect()
}

/// A ring as a path in the coordinates that `back` takes the image's to.
fn path_of(ring: &[Cubic], back: &Affine) -> Path {
    let put = |p: P| back.apply(vec2(p[0] as f32, p[1] as f32));
    let n = ring.len();
    let node = |i: usize| {
        let (before, after) = (&ring[(i + n - 1) % n], &ring[i]);
        let pos = put(after[0]);
        // Straight sides have no control points.
        let handle = |p: P, straight: bool| if straight { Vec2::ZERO } else { put(p) - pos };
        let (b, a) = (handle(before[2], before[2] == before[3]), handle(after[1], after[1] == after[0]));
        let smooth = a.length() > 1e-4 && b.length() > 1e-4 && (-a).normalized().dot(b.normalized()) > 0.9999;
        Node { at: pt(pos), before: pt(b), after: pt(a), smooth }
    };
    Path { nodes: (0..n).map(node).collect(), closed: true }
}

impl Path {
    /// The path as a matrix leaves it.
    pub fn mapped(&self, m: &Affine) -> Path {
        let node = |n: &Node| Node {
            at: pt(m.apply(super::v(n.at))),
            before: pt(m.apply_vector(super::v(n.before))),
            after: pt(m.apply_vector(super::v(n.after))),
            smooth: n.smooth,
        };
        Path { nodes: self.nodes.iter().map(node).collect(), closed: self.closed }
    }
}

impl Vector {
    /// Make one shape of several. It lies where the lowest of them lay,
    /// and is painted as that was. Gives the new shape, or why not.
    pub fn combine(&mut self, ids: &[u64], how: Combine) -> Result<u64, &'static str> {
        let picked: Vec<&Object> = self.objects.iter().filter(|o| ids.contains(&o.id)).collect();
        let [first, _, ..] = picked[..] else { return Err("Pick two shapes or more to combine them.") };
        let mut matrix = first.matrix;
        let shapes: Vec<Vec<Ring>> = picked
            .iter()
            .map(|o| match &o.kind {
                Kind::Path(path) => rings(std::slice::from_ref(path), &o.matrix),
                Kind::Joined(paths) => rings(paths, &o.matrix),
                Kind::Text(_) => {
                    let (lines, m) = self.outlines(o, 0.03);
                    if o.id == first.id {
                        matrix = m;
                    }
                    let paths: Vec<Path> = lines.iter().map(|(line, closed)| Path::polygon(line, *closed)).collect();
                    rings(&paths, &m)
                }
            })
            .collect();
        let back = matrix.inverse().ok_or("The lowest shape is squashed flat.")?;
        // Where outlines all but touch, it can come out that one is not
        // closed. Moved aside by less than can be seen, they no longer do.
        let aside = |by: f64| -> Vec<Vec<Ring>> {
            let moved = |(i, shape): (usize, &Vec<Ring>)| {
                let (dx, dy) = (by * i as f64, by * 0.7 * i as f64);
                shape.iter().map(|ring| ring.iter().map(|c| c.map(|p| [p[0] + dx, p[1] - dy])).collect()).collect()
            };
            shapes.iter().enumerate().map(moved).collect()
        };
        let made = combined(&shapes, how)
            .or_else(|| combined(&aside(0.005), how))
            .or_else(|| combined(&aside(-0.0083), how))
            .ok_or("These shapes could not be combined.")?;
        let mut paths: Vec<Path> = made.iter().map(|ring| path_of(ring, &back)).collect();
        let kind = match paths.len() {
            0 => return Err("Nothing would be left of them."),
            1 => Kind::Path(paths.remove(0)),
            _ => Kind::Joined(paths),
        };
        let id = first.id;
        let others: Vec<u64> = picked[1..].iter().map(|o| o.id).collect();
        if let Some(object) = self.get_mut(id) {
            (object.kind, object.matrix) = (kind, matrix);
        }
        for other in others {
            self.remove(other);
        }
        Ok(id)
    }

    /// Join open paths end to end into one, each to the next by the ends
    /// that are nearest, or close one that is alone. Ends that lie on each
    /// other become one node; others are joined by a straight line.
    pub fn join_ends(&mut self, ids: &[u64]) -> Result<u64, &'static str> {
        const WHY: &str = "Pick paths with open ends to join them.";
        let picked: Vec<&Object> = self.objects.iter().filter(|o| ids.contains(&o.id)).collect();
        let first = *picked.first().ok_or(WHY)?;
        let open = |o: &&Object| o.path().is_some_and(|p| !p.closed && p.nodes.len() > 1);
        if !picked.iter().all(open) {
            return Err(WHY);
        }
        let matrix = first.matrix;
        let back = matrix.inverse().ok_or("The lowest path is squashed flat.")?;
        // Places nearer than this are one node, in the path's own units.
        let same = 0.5 / matrix.stretch().max(1e-3);
        let mut rest: Vec<Path> = picked.iter().filter_map(|o| Some(o.path()?.mapped(&o.matrix.then(&back)))).collect();
        let mut path = rest.remove(0);
        let end = |p: &Path, last: bool| if last { p.nodes[p.nodes.len() - 1].pos() } else { p.nodes[0].pos() };
        let alone = rest.is_empty();
        while !rest.is_empty() {
            let gap = |(i, ours, theirs): &(usize, bool, bool)| (end(&path, *ours) - end(&rest[*i], *theirs)).length();
            let ways = (0..rest.len()).flat_map(|i| [(i, true, false), (i, true, true), (i, false, true), (i, false, false)]);
            let Some((i, ours, theirs)) = ways.min_by(|a, b| gap(a).total_cmp(&gap(b))) else { break };
            let mut next = rest.remove(i);
            // Our end to their start, whatever that takes.
            if !ours {
                path.reverse();
            }
            if theirs {
                next.reverse();
            }
            if (end(&path, true) - end(&next, false)).length() <= same {
                let join = next.nodes.remove(0);
                let last = path.nodes.len() - 1;
                path.nodes[last].after = join.after;
                path.nodes[last].smooth = in_line(&path.nodes[last]);
            }
            path.nodes.append(&mut next.nodes);
        }
        // Back where it began, it is closed.
        if alone || (end(&path, true) - end(&path, false)).length() <= same {
            if path.nodes.len() > 2 && (end(&path, true) - end(&path, false)).length() <= same {
                let last = path.nodes.pop().expect("there are more than two");
                path.nodes[0].before = last.before;
                path.nodes[0].smooth = in_line(&path.nodes[0]);
            }
            path.closed = true;
        }
        let id = first.id;
        let others: Vec<u64> = picked[1..].iter().map(|o| o.id).collect();
        if let Some(object) = self.get_mut(id) {
            object.kind = Kind::Path(path);
        }
        for other in others {
            self.remove(other);
        }
        Ok(id)
    }

    /// Cut a path at a node: one that is closed is opened there, one that
    /// is open becomes two. Gives the shapes there are now, or `None` if
    /// there is nothing to cut at the end of a path.
    pub fn cut(&mut self, id: u64, node: usize) -> Option<Vec<u64>> {
        let place = self.objects.iter().position(|o| o.id == id)?;
        let path = self.objects[place].path_mut()?;
        let n = path.nodes.len();
        if node >= n {
            return None;
        }
        let here = path.nodes[node];
        let (first, last) = (Node { before: [0.0; 2], smooth: false, ..here }, Node { after: [0.0; 2], smooth: false, ..here });
        if path.closed {
            path.nodes.rotate_left(node);
            path.nodes[0] = first;
            path.nodes.push(last);
            path.closed = false;
            return Some(vec![id]);
        }
        if node == 0 || node + 1 == n {
            return None;
        }
        let mut rest = path.nodes.split_off(node);
        path.nodes.push(last);
        rest[0] = first;
        let old = self.objects[place].clone();
        self.next_id += 1;
        let new = Object { id: self.next_id, kind: Kind::Path(Path { nodes: rest, closed: false }), ..old };
        self.objects.insert(place + 1, new);
        Some(vec![id, self.next_id])
    }
}

/// Whether the path runs through a node without a corner.
fn in_line(node: &Node) -> bool {
    let (b, a) = (super::v(node.before), super::v(node.after));
    a.length() > 1e-4 && b.length() > 1e-4 && (-a).normalized().dot(b.normalized()) > 0.9999
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiles::IRect;
    use crate::vector::{Edges, Style};

    const SIDE: i32 = 64;

    /// How much of each pixel a shape covers.
    fn cover(v: &Vector, object: &Object) -> Vec<f32> {
        let mut out = vec![0.0; (SIDE * SIDE) as usize];
        let mut edges = Edges::default();
        v.lines(object).iter().for_each(|(line, _)| edges.polygon(line));
        edges.cover(IRect::from_size(SIDE, SIDE), |y, row| {
            let from = (y * SIDE) as usize;
            out[from..from + row.len()].copy_from_slice(row);
        });
        out
    }

    /// Combine shapes in every way there is, and hold what comes of it
    /// against what it should cover, pixel by pixel.
    fn check(v: &Vector, what: &str) {
        let ids: Vec<u64> = v.objects.iter().map(|o| o.id).collect();
        let covers: Vec<Vec<f32>> = v.objects.iter().map(|o| cover(v, o)).collect();
        for how in Combine::ALL {
            let mut now = v.clone();
            let made = now.combine(&ids, how);
            let got = match made {
                Ok(id) => {
                    assert_eq!(now.objects.len(), 1);
                    cover(&now, now.get(id).unwrap())
                }
                Err(why) => {
                    assert!(why.starts_with("Nothing"), "{what}, {how:?}: {why}");
                    vec![0.0; (SIDE * SIDE) as usize]
                }
            };
            for (i, got) in got.iter().enumerate() {
                // Only pixels well inside or outside of each can be told:
                // at an edge, parts covered twice and not at all even out.
                let (x, y) = (i as i32 % SIDE, i as i32 / SIDE);
                let about = |c: &Vec<f32>| {
                    let near = (-1..=1).flat_map(|dy| (-1..=1).map(move |dx| (x + dx, y + dy)));
                    let near = near.filter(|(x, y)| (0..SIDE).contains(x) && (0..SIDE).contains(y));
                    near.map(|(x, y)| c[(y * SIDE + x) as usize]).fold((1.0_f32, 0.0_f32), |m, v| (m.0.min(v), m.1.max(v)))
                };
                let each: Vec<(f32, f32)> = covers.iter().map(about).collect();
                if each.iter().all(|c| c.1 < 0.001 || c.0 > 0.999) {
                    let turns: Vec<i32> = each.iter().map(|c| (c.0 > 0.5) as i32).collect();
                    let want = how.inside(&turns) as i32 as f32;
                    assert!((got - want).abs() < 0.02, "{what}, {how:?}: {got} for {want} at {x}, {y}");
                }
            }
        }
    }

    fn of(shapes: Vec<(Kind, Affine)>) -> Vector {
        let mut v = Vector::default();
        for (kind, m) in shapes {
            v.add(kind, Style::default(), m);
        }
        v
    }

    fn boxed(a: f32, b: f32, c: f32, d: f32) -> Kind {
        Kind::Path(Path::rect(vec2(a, b), vec2(c, d)))
    }

    fn oval(a: f32, b: f32, c: f32, d: f32) -> Kind {
        Kind::Path(Path::ellipse(vec2(a, b), vec2(c, d)))
    }

    fn nodes(o: &Object) -> Vec<usize> {
        match &o.kind {
            Kind::Path(p) => vec![p.nodes.len()],
            Kind::Joined(ps) => ps.iter().map(|p| p.nodes.len()).collect(),
            Kind::Text(_) => Vec::new(),
        }
    }

    #[test]
    fn boxes_add_up_and_come_apart() {
        const I: Affine = Affine::IDENTITY;
        let two = of(vec![(boxed(10.0, 10.0, 30.0, 30.0), I), (boxed(20.0, 20.0, 40.0, 40.0), I)]);
        check(&two, "corners over each other");
        let made = |v: &Vector, how| {
            let mut v = v.clone();
            let id = v.combine(&[1, 2], how).unwrap();
            nodes(v.get(id).unwrap())
        };
        assert_eq!(made(&two, Combine::Add), [8]);
        assert_eq!(made(&two, Combine::Cut), [6]);
        assert_eq!(made(&two, Combine::Overlap), [4]);
        assert_eq!(made(&two, Combine::LeaveOut), [6, 6]);
        // Sides that lie on one another, wholly and in part.
        let beside = of(vec![(boxed(10.0, 10.0, 30.0, 30.0), I), (boxed(30.0, 10.0, 50.0, 30.0), I)]);
        check(&beside, "side by side");
        assert_eq!(made(&beside, Combine::Add), [4], "one box, with no nodes along its sides");
        let part = of(vec![(boxed(10.0, 10.0, 30.0, 30.0), I), (boxed(30.0, 20.0, 50.0, 40.0), I)]);
        check(&part, "part of a side");
        check(&of(vec![(boxed(10.0, 10.0, 30.0, 30.0), I), (boxed(10.0, 10.0, 30.0, 30.0), I)]), "one on the other");
        let inside = of(vec![(boxed(10.0, 10.0, 50.0, 50.0), I), (boxed(20.0, 20.0, 30.0, 30.0), I)]);
        check(&inside, "a hole");
        assert_eq!(made(&inside, Combine::Cut), [4, 4]);
        check(&of(vec![(boxed(0.0, 0.0, 9.0, 9.0), I), (boxed(20.0, 20.0, 30.0, 30.0), I)]), "apart");
        check(&of(vec![(boxed(10.0, 10.0, 30.0, 30.0), I), (boxed(30.0, 30.0, 50.0, 50.0), I)]), "corner to corner");
    }

    #[test]
    fn curves_stay_curves() {
        const I: Affine = Affine::IDENTITY;
        let v = of(vec![(oval(10.0, 10.0, 40.0, 40.0), I), (oval(25.0, 15.0, 55.0, 45.0), I)]);
        check(&v, "two ovals");
        let mut both = v.clone();
        let id = both.combine(&[1, 2], Combine::Add).unwrap();
        // Four nodes each, less the one of each that lies in the other, and
        // the two where they cross.
        let n = nodes(both.get(id).unwrap());
        assert!(n.len() == 1 && n[0] <= 9, "{n:?}");
        // The same oval over again, and turned on the spot.
        check(&of(vec![(oval(10.0, 10.0, 40.0, 40.0), I), (oval(10.0, 10.0, 40.0, 40.0), I)]), "one oval twice");
        let turn = Affine::about(vec2(25.0, 25.0), Affine::rotate(0.7));
        check(&of(vec![(oval(10.0, 10.0, 40.0, 40.0), I), (oval(10.0, 10.0, 40.0, 40.0), turn)]), "a circle turned");
        // One that crosses itself.
        let eight = Path::polygon(&[vec2(10.0, 10.0), vec2(50.0, 50.0), vec2(50.0, 10.0), vec2(10.0, 50.0)], true);
        check(&of(vec![(Kind::Path(eight), I), (oval(5.0, 20.0, 60.0, 40.0), I)]), "an eight");
    }

    #[test]
    fn whatever_is_combined_covers_what_it_should() {
        let mut seed = 1_u32;
        let mut roll = move |n: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) % n
        };
        for round in 0..400 {
            // On whole places more often than not, where things line up.
            let count = 2 + roll(3) as usize;
            let loose = round % 4 == 3;
            let shapes = (0..count)
                .map(|_| {
                    let mut place = || if loose { roll(6000) as f32 / 100.0 } else { (roll(13) * 5) as f32 };
                    let (a, b, c, d) = (place(), place(), place(), place());
                    let more: Vec<Vec2> = (0..5).map(|_| vec2(place(), place())).collect();
                    let (c, d) = (if a == c { c + 5.0 } else { c }, if b == d { d + 5.0 } else { d });
                    let kind = match roll(5) {
                        0 | 1 => boxed(a, b, c, d),
                        2 => oval(a, b, c, d),
                        3 => Kind::Path(Path::polygon(&more, roll(2) == 0)),
                        _ => {
                            let mut p = Path::polygon(&more, true);
                            (0..5).filter(|i| i % 2 == 0).for_each(|i| p.toggle_smooth(i));
                            Kind::Joined(vec![p, Path::rect(vec2(a, b), vec2(c, d))])
                        }
                    };
                    let turn = Affine::about(vec2(30.0, 30.0), Affine::rotate(roll(24) as f32 * std::f32::consts::PI / 12.0));
                    (kind, if roll(3) == 0 { turn } else { Affine::IDENTITY })
                })
                .collect();
            check(&of(shapes), &format!("round {round}"));
        }
    }

    #[test]
    fn letters_can_be_cut_out() {
        let text = super::super::TextObject::new("Ag", crate::text::TextOptions { size: 40.0, ..Default::default() });
        check(
            &of(vec![(boxed(2.0, 2.0, 60.0, 60.0), Affine::IDENTITY), (Kind::Text(text), Affine::translate(vec2(5.0, 42.0)))]),
            "letters",
        );
    }

    #[test]
    fn paths_join_and_come_apart() {
        let line = |points: &[[f32; 2]]| Kind::Path(Path::polygon(&points.iter().map(|p| vec2(p[0], p[1])).collect::<Vec<_>>(), false));
        let up = Affine::translate(vec2(0.0, -10.0));
        let mut v = of(vec![
            (line(&[[0.0, 0.0], [10.0, 0.0]]), Affine::IDENTITY),
            (line(&[[20.0, 20.0], [10.0, 10.0]]), up),
            (line(&[[20.0, 12.0], [0.0, 30.0]]), Affine::IDENTITY),
        ]);
        let points = |v: &Vector, id| v.get(id).unwrap().path().unwrap().nodes.iter().map(|n| n.at).collect::<Vec<_>>();
        let id = v.join_ends(&[1, 2, 3]).unwrap();
        // The second is turned about and meets the first; the third is a step away.
        assert_eq!(points(&v, id), [[0.0, 0.0], [10.0, 0.0], [20.0, 10.0], [20.0, 12.0], [0.0, 30.0]]);
        assert_eq!(v.objects.len(), 1);
        assert_eq!(v.cut(id, 0), None);
        let parts = v.cut(id, 2).unwrap();
        assert_eq!(points(&v, parts[0]), [[0.0, 0.0], [10.0, 0.0], [20.0, 10.0]]);
        assert_eq!(points(&v, parts[1]), [[20.0, 10.0], [20.0, 12.0], [0.0, 30.0]]);
        let whole = v.join_ends(&[parts[0]]).unwrap();
        assert!(v.get(whole).unwrap().path().unwrap().closed);
        assert!(v.join_ends(&[whole, parts[1]]).is_err(), "one of them has no ends");
        assert_eq!(v.cut(whole, 1).unwrap(), [whole]);
        assert_eq!(points(&v, whole), [[10.0, 0.0], [20.0, 10.0], [0.0, 0.0], [10.0, 0.0]]);
    }
}
