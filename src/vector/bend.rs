//! Shapes pulled out of shape: every line goes where a map of the plane takes
//! it, whether or not that keeps straight lines straight.

use super::{Affine, Kind, Node, Object, Path, Vector, cubic, pt};
use eframe::egui::{Vec2, vec2};

/// How far, in pixels, a line may stray from where it should go.
const NEAR: f32 = 0.1;
/// How often a curve is halved at the most to get that near.
const DEEP: u32 = 5;

/// Where each point of the image goes, if anywhere.
pub type Map<'a> = &'a dyn Fn(Vec2) -> Option<Vec2>;

/// What a map does to directions at a point: to one across and one down.
fn slopes(map: Map, p: Vec2) -> Option<[Vec2; 2]> {
    const E: f32 = 0.5;
    let along = |d: Vec2| Some((map(p + d)? - map(p - d)?) / (2.0 * E));
    Some([along(vec2(E, 0.0))?, along(vec2(0.0, E))?])
}

/// A curve as the map leaves it, in as many pieces as it takes.
fn bent(c: [Vec2; 4], map: Map, deep: u32, out: &mut Vec<[Vec2; 4]>) -> Option<()> {
    let (from, to) = (map(c[0])?, map(c[3])?);
    let (a, b) = (slopes(map, c[0])?, slopes(map, c[3])?);
    let (d, e) = (c[1] - c[0], c[2] - c[3]);
    let made = [from, from + a[0] * d.x + a[1] * d.y, to + b[0] * e.x + b[1] * e.y, to];
    let near = |t: f32| Some((map(cubic(c, t))? - cubic(made, t)).length() < NEAR);
    if deep == 0 || (near(0.25)? && near(0.5)? && near(0.75)?) {
        out.push(made);
        return Some(());
    }
    let mid = |a: Vec2, b: Vec2| (a + b) * 0.5;
    let (ab, bc, cd) = (mid(c[0], c[1]), mid(c[1], c[2]), mid(c[2], c[3]));
    let (abc, bcd) = (mid(ab, bc), mid(bc, cd));
    let middle = mid(abc, bcd);
    bent([c[0], ab, abc, middle], map, deep - 1, out)?;
    bent([middle, bcd, cd, c[3]], map, deep - 1, out)
}

/// Whether a curve is as good as a straight line.
pub(super) fn is_straight(c: [Vec2; 4]) -> bool {
    let along = c[3] - c[0];
    let length = along.length();
    if length < 1e-3 {
        return (c[1] - c[0]).length() < 1e-2 && (c[2] - c[0]).length() < 1e-2;
    }
    let off = |p: Vec2| (super::cross(along, p - c[0]) / length).abs();
    let within = |p: Vec2| (-0.01..=1.01).contains(&((p - c[0]).dot(along) / (length * length)));
    off(c[1]) < 0.02 && off(c[2]) < 0.02 && within(c[1]) && within(c[2])
}

impl Path {
    /// The path as a map of its own coordinates leaves it. With `straight`,
    /// straight lines are known to stay so.
    fn bent(&self, map: Map, straight: bool) -> Option<Path> {
        if self.nodes.len() < 2 {
            let node = |n: &Node| Some(Node::corner(map(n.pos())?));
            return Some(Path { nodes: self.nodes.iter().map(node).collect::<Option<_>>()?, closed: self.closed });
        }
        // Each node, with what is between it and the next.
        let mut nodes: Vec<Node> = Vec::with_capacity(self.nodes.len());
        let mut last = Vec2::ZERO;
        for i in 0..self.segments() {
            let c = self.curve(i);
            let plain = c[0] == c[1] && c[2] == c[3];
            let mut pieces = Vec::new();
            if plain && straight {
                let (a, b) = (map(c[0])?, map(c[3])?);
                pieces.push([a, a, b, b]);
            } else if plain {
                let third = (c[3] - c[0]) / 3.0;
                bent([c[0], c[0] + third, c[3] - third, c[3]], map, DEEP, &mut pieces)?;
            } else {
                bent(c, map, DEEP, &mut pieces)?;
            }
            for (k, mut c) in pieces.into_iter().enumerate() {
                // What came out straight needs no control points.
                if plain && is_straight(c) {
                    (c[1], c[2]) = (c[0], c[3]);
                }
                let (before, after) = (last, c[1] - c[0]);
                let smooth = if k == 0 { self.nodes[i].smooth } else { before != Vec2::ZERO && after != Vec2::ZERO };
                nodes.push(Node { at: pt(c[0]), before: pt(before), after: pt(after), smooth });
                last = c[2] - c[3];
            }
        }
        if self.closed {
            nodes[0].before = pt(last);
        } else {
            let end = self.nodes[self.nodes.len() - 1];
            nodes.push(Node { at: pt(map(end.pos())?), before: pt(last), after: [0.0; 2], smooth: end.smooth });
            nodes[0].before = [0.0; 2];
        }
        Some(Path { nodes, closed: self.closed })
    }
}

impl Vector {
    /// Whether any of it is text.
    pub fn has_text(&self) -> bool {
        self.objects.iter().any(|o| o.text().is_some())
    }

    /// The same with the letters of texts, and the balloons round them, as
    /// shapes like any other. The parts of one text are a group. Only those
    /// that are in `which`, if that is given.
    pub fn with_letters_as_shapes(&self, which: Option<&[u64]>) -> Vector {
        let mut out = Vector { objects: Vec::new(), next_id: self.next_id };
        let mut group = self.objects.iter().flat_map(|o| &o.groups).max().map_or(1, |g| g + 1);
        for object in &self.objects {
            if object.text().is_none() || which.is_some_and(|ids| !ids.contains(&object.id)) {
                out.objects.push(object.clone());
                continue;
            }
            let first = out.objects.len();
            let mut put = |lines: super::Lines, style, matrix: Affine| {
                let near = super::TOLERANCE * 0.3 / matrix.stretch().max(1e-3);
                let mut paths: Vec<Path> =
                    lines.iter().filter(|l| l.0.len() > 2).map(|(line, _)| crate::trace::curved(line, near)).collect();
                let kind = match paths.len() {
                    0 => return,
                    1 => Kind::Path(paths.remove(0)),
                    _ => Kind::Joined(paths),
                };
                // The first of them is what the text was known by.
                let id = if out.objects.len() == first { object.id } else { out.next_id + 1 };
                out.next_id = out.next_id.max(id);
                out.objects.push(Object { id, matrix, style, kind, groups: object.groups.clone() });
            };
            if let Some((balloon, lines, matrix)) = object.balloon() {
                put(lines, balloon.style(), *matrix);
            }
            let (parts, matrix) = self.parts(object, super::TOLERANCE * 0.3);
            for (own, lines) in parts {
                let mut style = object.style.clone();
                if let Some(own) = own {
                    if matches!(own, super::Paint::Pattern(_)) {
                        style.stroke = None;
                    }
                    style.fill = Some(own);
                }
                put(lines, style, matrix);
            }
            if out.objects.len() > first + 1 {
                out.objects[first..].iter_mut().for_each(|o| o.groups.push(group));
                group += 1;
            }
        }
        out
    }

    /// All of it where a map of the image takes it. What fills the shapes,
    /// and how thick their outlines are, goes by what the map does to the
    /// middle of each. Text has to be made shapes of first. With `straight`
    /// it is known that straight lines stay so. Nothing if some of it would be
    /// nowhere.
    pub fn bent(&self, map: Map, straight: bool) -> Option<Vector> {
        let mut out = self.clone();
        for object in &mut out.objects {
            let Some(frame) = object.frame() else { continue };
            let (matrix, middle) = (object.matrix, frame.centre());
            let (to, [right, down]) = (map(middle)?, slopes(map, middle)?);
            let here = Affine::translate(-middle).then(&Affine([right.x, right.y, down.x, down.y, to.x, to.y]));
            // Squashed flat or turned inside out, it stays as it was.
            let whole = matrix.then(&here);
            let (Some(back), true) = (whole.inverse(), whole.stretch() > 1e-3) else { continue };
            // The map, from the object's own coordinates to those it will have.
            // What is asked of it is as large as it is on the image, for what
            // is near to be that.
            let bend = |path: &Path| Some(path.mapped(&matrix).bent(map, straight)?.mapped(&back));
            match &mut object.kind {
                Kind::Path(path) => *path = bend(path)?,
                Kind::Joined(paths) => *paths = paths.iter().map(bend).collect::<Option<_>>()?,
                Kind::Text(_) => continue,
            }
            object.matrix = whole;
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;
    use crate::colorspace::ColorSpace;
    use crate::text::TextOptions;
    use crate::vector::{Style, TextObject};

    fn one(kind: Kind, matrix: Affine) -> Vector {
        let mut vector = Vector::default();
        vector.add(kind, Style::new(Some(Rgba::BLACK), None, 0.0), matrix);
        vector
    }

    /// Every line of it, near enough to the pixel.
    fn line(vector: &Vector) -> Vec<Vec2> {
        vector.lines(&vector.objects[0]).into_iter().flat_map(|l| l.0).collect()
    }

    #[test]
    fn lines_go_where_they_are_taken() {
        // A wave, which bends what is straight.
        let wave = |p: Vec2| Some(p + vec2(0.0, 12.0 * (p.x / 25.0).sin()));
        let turned = Affine::rotate(0.3).then(&Affine::scale(2.0, 1.5)).then(&Affine::translate(vec2(20.0, 30.0)));
        for kind in
            [Kind::Path(Path::rect(vec2(10.0, 10.0), vec2(90.0, 40.0))), Kind::Path(Path::ellipse(vec2(0.0, 0.0), vec2(60.0, 50.0)))]
        {
            let was = one(kind, turned);
            let made = was.bent(&wave, false).unwrap();
            // Every point of the old line is on the new one once it is taken
            // along.
            let new = line(&made);
            let far = |p: Vec2| {
                (0..new.len()).map(|i| super::super::distance_to_segment(p, new[i], new[(i + 1) % new.len()])).fold(f32::MAX, f32::min)
            };
            let old = line(&was);
            for i in 0..old.len() {
                for k in 0..8 {
                    let p = old[i] + (old[(i + 1) % old.len()] - old[i]) * (k as f32 / 8.0);
                    assert!(far(wave(p).unwrap()) < 0.4, "{p:?} is {} away", far(wave(p).unwrap()));
                }
            }
            assert!(made.objects[0].path().unwrap().nodes.len() < 80);
        }
    }

    #[test]
    fn what_keeps_straight_lines_straight_adds_no_nodes() {
        let was = one(Kind::Path(Path::rect(vec2(10.0, 10.0), vec2(90.0, 40.0))), Affine::IDENTITY);
        let lean = |p: Vec2| Some(p / (1.0 + p.x * 0.005));
        let made = was.bent(&lean, true).unwrap();
        let path = made.objects[0].path().unwrap();
        assert!(path.closed && path.nodes.len() == 4 && path.nodes.iter().all(|n| n.is_corner()));
        for (a, b) in line(&was).into_iter().zip(line(&made)) {
            assert!((lean(a).unwrap() - b).length() < 1e-2, "{a:?} {b:?}");
        }
        // Left alone, it stays as it was; beyond the horizon there is nothing.
        let same = was.bent(&Some, false).unwrap();
        assert!(same.objects[0].path().unwrap().nodes.len() == 4);
        assert!(was.bent(&|p| (p.x < 50.0).then_some(p), true).is_none());
        // An open line stays open, and its ends where they belong.
        let open = one(Kind::Path(Path::polygon(&[vec2(0.0, 0.0), vec2(50.0, 0.0), vec2(50.0, 50.0)], false)), Affine::IDENTITY);
        let made = open.bent(&lean, true).unwrap();
        let path = made.objects[0].path().unwrap();
        assert!(!path.closed && path.nodes.len() == 3);
        assert!((made.objects[0].matrix.apply(path.nodes[2].pos()) - lean(vec2(50.0, 50.0)).unwrap()).length() < 1e-2);
    }

    #[test]
    fn letters_as_shapes_look_the_same() {
        let text = TextObject::new("Specks", TextOptions { size: 48.0, ..Default::default() });
        let was = one(Kind::Text(text), Affine::translate(vec2(10.0, 60.0)));
        assert!(was.has_text());
        let made = was.with_letters_as_shapes(None);
        assert!(!made.has_text() && made.objects.len() == 1 && made.objects[0].id == was.objects[0].id);
        let (a, b) = (was.render(250, 90, &ColorSpace::srgb()), made.render(250, 90, &ColorSpace::srgb()));
        let off: i64 =
            (0..90).flat_map(|y| (0..250).map(move |x| (x, y))).map(|(x, y)| i64::from(a.get(x, y)[3].abs_diff(b.get(x, y)[3]))).sum();
        let all: i64 = (0..90).flat_map(|y| (0..250).map(move |x| (x, y))).map(|(x, y)| i64::from(a.get(x, y)[3])).sum();
        assert!(all > 1_000_000 && off < all / 70, "{off} of {all}");
    }
}
