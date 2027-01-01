//! Curves drawn through points, from `0..=1` to `0..=1`: how a brush
//! answers the pen, and how an adjustment changes tones.

use serde::{Deserialize, Serialize};

/// A smooth line through its points, which are in order of where they are
/// along. Level before the first of them and after the last.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "Vec<[f32; 2]>", into = "Vec<[f32; 2]>")]
pub struct Curve {
    points: Vec<[f32; 2]>,
    /// How fast the slope changes at each point: what makes it smooth.
    bend: Vec<f32>,
}

/// The most points a curve can have, and the least room between two.
pub const MOST_POINTS: usize = 32;
const ROOM: f32 = 0.004;

impl Default for Curve {
    fn default() -> Self {
        Curve::new(vec![[0.0, 0.0], [1.0, 1.0]])
    }
}

impl From<Vec<[f32; 2]>> for Curve {
    fn from(points: Vec<[f32; 2]>) -> Self {
        Curve::new(points)
    }
}

impl From<Curve> for Vec<[f32; 2]> {
    fn from(c: Curve) -> Self {
        c.points
    }
}

impl Curve {
    /// Points out of place, or too close to the one before, are put right
    /// or left out. One point makes a level line, none a straight one.
    pub fn new(mut points: Vec<[f32; 2]>) -> Self {
        points.retain(|p| p[0].is_finite() && p[1].is_finite());
        points.iter_mut().for_each(|p| *p = p.map(|v| v.clamp(0.0, 1.0)));
        points.sort_by(|a, b| a[0].total_cmp(&b[0]));
        // Of two in one place, the later says where it goes on from there.
        points.dedup_by(|b, a| {
            let close = b[0] - a[0] < ROOM;
            if close {
                *a = *b;
            }
            close
        });
        points.truncate(MOST_POINTS);
        if points.is_empty() {
            points = vec![[0.0, 0.0], [1.0, 1.0]];
        }
        let bend = bends(&points);
        Self { points, bend }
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
        let mut points = self.points.clone();
        let i = points.partition_point(|p| p[0] < point[0]);
        points.insert(i, point);
        Some((Curve::new(points), i))
    }

    /// Move a point, no further than those beside it.
    pub fn moved(&self, i: usize, to: [f32; 2]) -> Curve {
        let mut points = self.points.clone();
        let low = if i == 0 { 0.0 } else { points[i - 1][0] + ROOM * 2.0 };
        let high = points.get(i + 1).map_or(1.0, |p| p[0] - ROOM * 2.0);
        points[i] = [to[0].clamp(low, high.max(low)), to[1].clamp(0.0, 1.0)];
        Curve::new(points)
    }

    /// Take a point out. The last two stay.
    pub fn without(&self, i: usize) -> Curve {
        let mut points = self.points.clone();
        if points.len() > 2 {
            points.remove(i);
        }
        Curve::new(points)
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
    fn files_hold_the_points_alone() {
        let c = Curve::new(vec![[0.0, 0.0], [0.5, 0.75], [1.0, 1.0]]);
        let text = serde_json::to_string(&c).unwrap();
        assert_eq!(text, "[[0.0,0.0],[0.5,0.75],[1.0,1.0]]");
        assert_eq!(serde_json::from_str::<Curve>(&text).unwrap(), c);
    }
}
