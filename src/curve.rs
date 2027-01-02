//! Curves drawn through points, from `0..=1` to `0..=1`: how a brush
//! answers the pen, and how an adjustment changes tones.

use serde::{Deserialize, Serialize};

/// A smooth line through its points, which are in order of where they are
/// along. Level before the first of them and after the last.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "Vec<Knot>", into = "Vec<Knot>")]
pub struct Curve {
    points: Vec<[f32; 2]>,
    /// The points where it turns a corner, a bit for each.
    corners: u32,
    /// How fast the slope changes at each point: what makes it smooth.
    bend: Vec<f32>,
}

/// A point as it is in files: one that is a corner has a third number.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Knot {
    Corner([f32; 3]),
    Plain([f32; 2]),
}

/// The most points a curve can have, and the least room between two.
pub const MOST_POINTS: usize = 32;
const ROOM: f32 = 0.004;

/// Ways for an effect to fade, or a slope to rise, to begin with.
pub const CONTOURS: [(&str, &[Knot]); 10] = {
    const fn p(x: f32, y: f32) -> Knot {
        Knot::Plain([x, y])
    }
    const fn c(x: f32, y: f32) -> Knot {
        Knot::Corner([x, y, 1.0])
    }
    [
        ("Straight", &[p(0.0, 0.0), p(1.0, 1.0)]),
        ("Dome", &[p(0.0, 0.0), p(0.1, 0.44), p(0.3, 0.71), p(0.6, 0.92), p(1.0, 1.0)]),
        ("Bowl", &[p(0.0, 0.0), p(0.4, 0.08), p(0.7, 0.29), p(0.9, 0.56), p(1.0, 1.0)]),
        ("Bell", &[p(0.0, 0.0), p(0.15, 0.04), p(0.5, 0.5), p(0.85, 0.96), p(1.0, 1.0)]),
        ("Roof", &[p(0.0, 0.0), c(0.5, 1.0), p(1.0, 0.0)]),
        ("Valley", &[p(0.0, 1.0), c(0.5, 0.0), p(1.0, 1.0)]),
        ("Ring", &[p(0.0, 0.0), p(0.25, 0.5), p(0.5, 1.0), p(0.75, 0.5), p(1.0, 0.0)]),
        ("Two rings", &[p(0.0, 0.0), p(0.25, 1.0), p(0.5, 0.0), p(0.75, 1.0), p(1.0, 0.0)]),
        ("Steps", &[p(0.0, 0.0), c(0.3, 0.05), c(0.36, 0.33), c(0.62, 0.38), c(0.68, 0.66), c(0.94, 0.71), p(1.0, 1.0)]),
        ("Saw", &[p(0.0, 0.0), c(0.33, 1.0), c(0.34, 0.0), c(0.66, 1.0), c(0.67, 0.0), p(1.0, 1.0)]),
    ]
};

impl Default for Curve {
    fn default() -> Self {
        Curve::new(vec![[0.0, 0.0], [1.0, 1.0]])
    }
}

impl From<Vec<Knot>> for Curve {
    fn from(knots: Vec<Knot>) -> Self {
        Curve::bent(knots.into_iter().map(|k| match k {
            Knot::Corner([x, y, corner]) => ([x, y], corner != 0.0),
            Knot::Plain(p) => (p, false),
        }))
    }
}

impl From<Curve> for Vec<Knot> {
    fn from(c: Curve) -> Self {
        let knot = |(i, p): (usize, &[f32; 2])| if c.is_corner(i) { Knot::Corner([p[0], p[1], 1.0]) } else { Knot::Plain(*p) };
        c.points.iter().enumerate().map(knot).collect()
    }
}

impl Curve {
    /// Points out of place, or too close to the one before, are put right
    /// or left out. One point makes a level line, none a straight one.
    pub fn new(points: Vec<[f32; 2]>) -> Self {
        Curve::bent(points.into_iter().map(|p| (p, false)))
    }

    /// The same of points of which some are corners.
    pub fn bent(points: impl IntoIterator<Item = ([f32; 2], bool)>) -> Self {
        let known = |p: &([f32; 2], bool)| p.0[0].is_finite() && p.0[1].is_finite();
        let mut points: Vec<_> = points.into_iter().filter(known).map(|(p, corner)| (p.map(|v| v.clamp(0.0, 1.0)), corner)).collect();
        points.sort_by(|a, b| a.0[0].total_cmp(&b.0[0]));
        // Of two in one place, the later says where it goes on from there.
        points.dedup_by(|b, a| {
            let close = b.0[0] - a.0[0] < ROOM;
            if close {
                *a = *b;
            }
            close
        });
        points.truncate(MOST_POINTS);
        if points.is_empty() {
            points = vec![([0.0, 0.0], false), ([1.0, 1.0], false)];
        }
        let last = points.len() - 1;
        // The ends are none: nothing comes before or after them.
        let corners = (1..last).filter(|i| points[*i].1).fold(0, |all, i| all | 1 << i);
        let points: Vec<_> = points.into_iter().map(|p| p.0).collect();
        // From corner to corner it is a curve of its own, straight at its ends.
        let mut bend = vec![0.0; points.len()];
        let mut from = 0;
        for to in (1..=last).filter(|i| *i == last || corners >> i & 1 == 1) {
            bend[from..=to].copy_from_slice(&bends(&points[from..=to]));
            from = to;
        }
        Self { points, corners, bend }
    }

    /// One of those there are to begin with.
    pub fn contour(name: &str) -> Option<Curve> {
        CONTOURS.iter().find(|c| c.0 == name).map(|c| c.1.to_vec().into())
    }

    fn knots(&self) -> Vec<([f32; 2], bool)> {
        self.points.iter().enumerate().map(|(i, p)| (*p, self.is_corner(i))).collect()
    }

    /// Whether it turns a corner at a point, where it is smooth otherwise.
    pub fn is_corner(&self, i: usize) -> bool {
        i < MOST_POINTS && self.corners >> i & 1 == 1
    }

    /// Make a corner of a point, or a point of a corner.
    pub fn cornered(&self, i: usize) -> Curve {
        let mut knots = self.knots();
        if let Some(k) = knots.get_mut(i) {
            k.1 = !k.1;
        }
        Curve::bent(knots)
    }

    /// As near as it comes without corners, for where there are none.
    pub fn smooth(&self) -> Curve {
        if self.corners == 0 { self.clone() } else { Curve::through(&self.table(129)) }
    }

    /// The same from its end to its start.
    pub fn mirrored(&self) -> Curve {
        Curve::bent(self.knots().into_iter().map(|([x, y], corner)| ([1.0 - x, y], corner)))
    }

    /// The same value all along.
    pub fn level(v: f32) -> Self {
        Curve::new(vec![[0.0, v], [1.0, v]])
    }

    pub fn points(&self) -> &[[f32; 2]] {
        &self.points
    }

    /// Whether it leaves everything as it is.
    pub fn is_plain(&self) -> bool {
        self.points.len() == 2 && self.points[0] == [0.0, 0.0] && self.points[1] == [1.0, 1.0]
    }

    /// If it is one straight line from end to end, where it begins and ends.
    pub fn straight(&self) -> Option<[f32; 2]> {
        match self.points[..] {
            [[a, y0], [b, y1]] if a <= 0.0 && b >= 1.0 || y0 == y1 => Some([y0, y1]),
            [[_, y]] => Some([y, y]),
            _ => None,
        }
    }

    pub fn at(&self, x: f32) -> f32 {
        let p = &self.points;
        let last = p.len() - 1;
        if x <= p[0][0] || last == 0 {
            return p[0][1];
        }
        if x >= p[last][0] {
            return p[last][1];
        }
        let i = p.partition_point(|q| q[0] <= x) - 1;
        let h = p[i + 1][0] - p[i][0];
        let (b, a) = ((x - p[i][0]) / h, (p[i + 1][0] - x) / h);
        let curved = ((a * a * a - a) * self.bend[i] + (b * b * b - b) * self.bend[i + 1]) * h * h / 6.0;
        (a * p[i][1] + b * p[i + 1][1] + curved).clamp(0.0, 1.0)
    }

    /// Its value at `n` places, evenly from one end to the other.
    pub fn table(&self, n: usize) -> Vec<f32> {
        (0..n).map(|i| self.at(i as f32 / (n.max(2) - 1) as f32)).collect()
    }

    /// The curve that comes near values given evenly from one end to the
    /// other, with no more points than that takes.
    pub fn through(values: &[f32]) -> Curve {
        let last = values.len().max(2) - 1;
        let place = |i: usize| [i as f32 / last as f32, values.get(i).copied().unwrap_or(1.0)];
        let mut out = Curve::new(vec![place(0), place(last)]);
        loop {
            let off = |i: usize| (out.at(place(i)[0]) - place(i)[1]).abs();
            let free = |i: &usize| out.points.iter().all(|p| (p[0] - place(*i)[0]).abs() >= ROOM * 2.0);
            let worst = (0..=last).filter(free).max_by(|a, b| off(*a).total_cmp(&off(*b)));
            let Some((next, _)) = worst.filter(|i| off(*i) > 0.003).and_then(|i| out.with(place(i))) else { return out };
            out = next;
        }
    }

    /// Put a point in, or `None` if there is no room for one there.
    pub fn with(&self, point: [f32; 2]) -> Option<(Curve, usize)> {
        if self.points.len() >= MOST_POINTS || self.points.iter().any(|p| (p[0] - point[0]).abs() < ROOM * 2.0) {
            return None;
        }
        let mut knots = self.knots();
        let i = knots.partition_point(|k| k.0[0] < point[0]);
        knots.insert(i, (point, false));
        Some((Curve::bent(knots), i))
    }

    /// Move a point, no further than those beside it.
    pub fn moved(&self, i: usize, to: [f32; 2]) -> Curve {
        let mut knots = self.knots();
        let points = &self.points;
        let low = if i == 0 { 0.0 } else { points[i - 1][0] + ROOM * 2.0 };
        let high = points.get(i + 1).map_or(1.0, |p| p[0] - ROOM * 2.0);
        knots[i].0 = [to[0].clamp(low, high.max(low)), to[1].clamp(0.0, 1.0)];
        Curve::bent(knots)
    }

    /// Take a point out. The last two stay.
    pub fn without(&self, i: usize) -> Curve {
        let mut knots = self.knots();
        if knots.len() > 2 {
            knots.remove(i);
        }
        Curve::bent(knots)
    }
}

/// The second derivatives of the natural cubic spline through the points.
fn bends(p: &[[f32; 2]]) -> Vec<f32> {
    let n = p.len();
    let mut bend = vec![0.0f32; n];
    if n < 3 {
        return bend;
    }
    let mut u = vec![0.0f32; n];
    for i in 1..n - 1 {
        let (before, after) = (p[i][0] - p[i - 1][0], p[i + 1][0] - p[i][0]);
        let share = before / (before + after);
        let k = share * bend[i - 1] + 2.0;
        bend[i] = (share - 1.0) / k;
        let turn = (p[i + 1][1] - p[i][1]) / after - (p[i][1] - p[i - 1][1]) / before;
        u[i] = (6.0 * turn / (before + after) - share * u[i - 1]) / k;
    }
    bend[n - 1] = 0.0;
    for i in (0..n - 1).rev() {
        bend[i] = bend[i] * bend[i + 1] + u[i];
    }
    bend
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_goes_through_its_points_and_stays_within_bounds() {
        let c = Curve::new(vec![[0.1, 0.2], [0.4, 0.9], [0.6, 0.95], [0.9, 0.3]]);
        for p in c.points() {
            assert!((c.at(p[0]) - p[1]).abs() < 1e-5);
        }
        assert_eq!((c.at(0.0), c.at(1.0)), (0.2, 0.3));
        assert!(c.table(500).iter().all(|v| (0.0..=1.0).contains(v)));
        // No corner at a point.
        let slope = |x: f32| (c.at(x + 1e-3) - c.at(x)) / 1e-3;
        assert!((slope(0.399) - slope(0.401)).abs() < 0.15, "{} {}", slope(0.399), slope(0.401));
    }

    #[test]
    fn two_points_make_a_straight_line() {
        let c = Curve::default();
        assert!(c.is_plain() && c.straight() == Some([0.0, 1.0]));
        assert!((0..=10).all(|i| (c.at(i as f32 / 10.0) - i as f32 / 10.0).abs() < 1e-6));
        assert_eq!(Curve::level(0.3).straight(), Some([0.3, 0.3]));
        assert_eq!(Curve::new(vec![[0.0, 0.0], [0.5, 1.0]]).straight(), None);
    }

    #[test]
    fn points_keep_their_order_and_their_room() {
        let c = Curve::default();
        let (c, i) = c.with([0.5, 0.8]).unwrap();
        assert_eq!((i, c.points().len()), (1, 3));
        assert!(c.with([0.501, 0.1]).is_none());
        let c = c.moved(1, [7.0, -1.0]);
        assert!(c.points()[1][0] < 1.0 && c.points()[1][1] == 0.0);
        assert!(c.without(1).is_plain() && c.without(1).without(0).is_plain());
        assert!(Curve::new(vec![[f32::NAN, 0.0]]).is_plain());
        assert_eq!(Curve::new(vec![[0.0, 0.0], [1e-9, 1.0]]).at(0.5), 1.0);
    }

    #[test]
    fn corners_part_what_is_smooth() {
        let roof = Curve::bent([([0.0, 0.0], false), ([0.5, 1.0], true), ([1.0, 0.0], false)]);
        assert!((0..=20).map(|i| i as f32 / 20.0).all(|x| (roof.at(x) - (1.0 - (2.0 * x - 1.0).abs())).abs() < 1e-5));
        let text = serde_json::to_string(&roof).unwrap();
        assert_eq!(text, "[[0.0,0.0],[0.5,1.0,1.0],[1.0,0.0]]");
        assert_eq!(serde_json::from_str::<Curve>(&text).unwrap(), roof);
        // It stays one when points come and go round it.
        let (more, i) = roof.with([0.25, 0.8]).unwrap();
        assert!(i == 1 && !more.is_corner(1) && more.is_corner(2));
        let moved = more.moved(2, [0.6, 0.9]).without(1);
        assert!(moved.is_corner(1) && moved.mirrored().is_corner(1) && (moved.mirrored().points()[1][0] - 0.4).abs() < 1e-6);
        assert!(!moved.cornered(1).is_corner(1) && moved.cornered(1).cornered(1) == moved);
        assert!(CONTOURS.iter().all(|c| Curve::contour(c.0).is_some_and(|k| k.points().len() == c.1.len())));
        // An end is none.
        assert_eq!(roof.cornered(0), roof);
        let smooth = more.smooth();
        assert!((0..=100).map(|i| i as f32 / 100.0).all(|x| (smooth.at(x) - more.at(x)).abs() < 0.02));
    }

    #[test]
    fn files_hold_the_points_alone() {
        let c = Curve::new(vec![[0.0, 0.0], [0.5, 0.75], [1.0, 1.0]]);
        let text = serde_json::to_string(&c).unwrap();
        assert_eq!(text, "[[0.0,0.0],[0.5,0.75],[1.0,1.0]]");
        assert_eq!(serde_json::from_str::<Curve>(&text).unwrap(), c);
    }
}
