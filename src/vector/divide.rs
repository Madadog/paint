//! Shapes parted along a straight line, with room between the parts: how a
//! panel of a comic becomes two.

use super::{Affine, Combine, Kind, Object, Path, Style, Vector};
use eframe::egui::{Vec2, vec2};

/// How much of a line lies inside closed outlines: all of it, and the part
/// between its ends as they were drawn.
fn within(lines: &super::Lines, a: Vec2, b: Vec2) -> (f32, f32) {
    let long = (b - a).length();
    let dir = (b - a) / long;
    let side = vec2(-dir.y, dir.x);
    let mut marks: Vec<f32> = Vec::new();
    for (line, _) in lines {
        for (i, p) in line.iter().enumerate() {
            let q = line[(i + 1) % line.len()];
            let (u, v) = ((*p - a).dot(side), (q - a).dot(side));
            if (u <= 0.0) != (v <= 0.0) {
                marks.push((*p + (q - *p) * (u / (u - v)) - a).dot(dir));
            }
        }
    }
    marks.sort_by(f32::total_cmp);
    let pairs = marks.as_chunks::<2>().0;
    let all = pairs.iter().map(|[x, y]| y - x).sum();
    (all, pairs.iter().map(|[x, y]| (y.min(long) - x.max(0.0)).max(0.0)).sum())
}

impl Vector {
    /// Part every closed shape that a line drawn from `a` to `b` goes most
    /// of the way through, leaving a `gap` between the parts. Only `among`
    /// these, if it is not empty. Gives the parts, those above or to the
    /// left first.
    pub fn divide(&mut self, a: Vec2, b: Vec2, gap: f32, among: &[u64]) -> Vec<u64> {
        let mut made = Vec::new();
        if (b - a).length() < 1.0 {
            return made;
        }
        let dir = (b - a).normalized();
        // To the side that is further up, or further left.
        let mut side = vec2(-dir.y, dir.x);
        let towards = if side.x.abs() > side.y.abs() { side.x } else { side.y };
        if towards > 0.0 {
            side = -side;
        }
        let mut i = 0;
        while i < self.objects.len() {
            let object = self.objects[i].clone();
            i += 1;
            let closed = match &object.kind {
                Kind::Path(path) => path.closed,
                Kind::Joined(paths) => paths.iter().all(|p| p.closed),
                Kind::Text(_) => false,
            };
            if !closed || !among.is_empty() && !among.contains(&object.id) {
                continue;
            }
            let lines = self.lines(&object);
            let (all, drawn) = within(&lines, a, b);
            if all < 1e-3 || drawn < all * 0.5 {
                continue;
            }
            let far = lines.iter().flat_map(|l| &l.0).fold(0.0_f32, |far, p| far.max((*p - a).length())) * 2.0 + gap + 10.0;
            let part = |way: Vec2| -> Option<(Kind, Affine)> {
                let near = a + way * gap * 0.5;
                let corners = [near - dir * far, near + dir * far, near + dir * far + way * far, near - dir * far + way * far];
                let half = Object {
                    id: object.id + 1,
                    matrix: Affine::IDENTITY,
                    style: Style::default(),
                    kind: Kind::Path(Path::polygon(&corners, true)),
                    groups: Vec::new(),
                };
                let mut both = Vector { objects: vec![object.clone(), half], next_id: object.id + 1 };
                both.combine(&[object.id, object.id + 1], Combine::Overlap).ok()?;
                both.objects.pop().map(|o| (o.kind, o.matrix))
            };
            let (Some(first), Some(second)) = (part(side), part(-side)) else { continue };
            (self.objects[i - 1].kind, self.objects[i - 1].matrix) = first;
            self.next_id += 1;
            self.objects.insert(i, Object { id: self.next_id, kind: second.0, matrix: second.1, ..object.clone() });
            made.extend([object.id, self.next_id]);
            i += 1;
        }
        made
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(v: &Vector, id: u64) -> [f32; 4] {
        let lines = v.lines(v.get(id).unwrap());
        lines
            .iter()
            .flat_map(|l| &l.0)
            .fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |[a, b, c, d], p| [a.min(p.x), b.min(p.y), c.max(p.x), d.max(p.y)])
    }

    fn near(a: [f32; 4], b: [f32; 4]) {
        assert!(a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.05), "{a:?} against {b:?}");
    }

    #[test]
    fn a_line_parts_the_panels_it_goes_through_and_no_others() {
        let mut v = Vector::default();
        let one = v.add(Kind::Path(Path::rect(vec2(10.0, 10.0), vec2(110.0, 90.0))), Style::default(), Affine::IDENTITY);
        let two = v.add(Kind::Path(Path::rect(vec2(120.0, 10.0), vec2(220.0, 90.0))), Style::default(), Affine::IDENTITY);
        // Across the first and only a little into the second.
        let made = v.divide(vec2(5.0, 50.0), vec2(130.0, 50.0), 10.0, &[]);
        assert_eq!(made.len(), 2);
        assert_eq!(made[0], one);
        near(bounds(&v, made[0]), [10.0, 10.0, 110.0, 45.0]);
        near(bounds(&v, made[1]), [10.0, 55.0, 110.0, 90.0]);
        near(bounds(&v, two), [120.0, 10.0, 220.0, 90.0]);
        // They follow each other as they are read.
        assert_eq!(v.objects.iter().map(|o| o.id).collect::<Vec<_>>(), [made[0], made[1], two]);
        // Downwards, whichever way it is drawn, the left one comes first.
        for (a, b) in [(0.0, 100.0), (100.0, 0.0)] {
            let mut v = v.clone();
            let made = v.divide(vec2(160.0, a), vec2(160.0, b), 4.0, &[]);
            assert_eq!(made[0], two);
            near(bounds(&v, made[0]), [120.0, 10.0, 158.0, 90.0]);
            near(bounds(&v, made[1]), [162.0, 10.0, 220.0, 90.0]);
        }
        for (from, to) in [(vec2(150.0, 0.0), vec2(170.0, 100.0)), (vec2(170.0, 0.0), vec2(150.0, 100.0))] {
            let mut v = v.clone();
            let made = v.divide(from, to, 4.0, &[]);
            assert_eq!((bounds(&v, made[0])[0], bounds(&v, made[1])[2]), (120.0, 220.0));
        }
        // Of two that are crossed, the one that is picked.
        assert_eq!(v.divide(vec2(0.0, 20.0), vec2(230.0, 20.0), 4.0, &[two]).len(), 2);
        assert!(v.divide(vec2(0.0, 200.0), vec2(230.0, 200.0), 4.0, &[]).is_empty());
        assert!(v.divide(vec2(50.0, 20.0), vec2(50.0, 20.0), 4.0, &[]).is_empty());
    }

    #[test]
    fn a_slanting_line_keeps_the_gap_even_and_a_turned_shape_its_place() {
        let mut v = Vector::default();
        let turned = Affine::about(vec2(50.0, 50.0), Affine::rotate(0.3));
        v.add(Kind::Path(Path::ellipse(vec2(0.0, 20.0), vec2(100.0, 80.0))), Style::default(), turned);
        let (a, b) = (vec2(20.0, 0.0), vec2(80.0, 100.0));
        let made = v.divide(a, b, 8.0, &[]);
        assert_eq!(made.len(), 2);
        let side = vec2(-(b - a).y, (b - a).x).normalized();
        for id in made {
            let off: Vec<f32> = v.lines(v.get(id).unwrap()).iter().flat_map(|l| &l.0).map(|p| (*p - a).dot(side).abs()).collect();
            let nearest = off.iter().copied().fold(f32::MAX, f32::min);
            assert!((nearest - 4.0).abs() < 0.05, "{nearest}");
        }
    }
}
