//! The outline of a shape as a shape of its own, with nodes along both of
//! its sides.

use super::{Corners, Ends, Kind, Line, Lines, Object, Path, Style, TOLERANCE, Vector, combine, cross};
use eframe::egui::{Vec2, vec2};
use std::f32::consts::PI;

/// The most points a line can have for the places where its outline runs over
/// itself to be tidied away: the work grows as the square of them.
const TIDY: usize = 1500;

/// The line round all that a pen of some width covers as it goes along
/// another.
struct Ribbon<'a> {
    half: f32,
    how: &'a Line,
    /// The angle that a piece of an arc may span.
    step: f32,
}

impl Ribbon<'_> {
    /// Part of a circle about `c`, from `from` round by `sweep`.
    fn arc(&self, c: Vec2, from: Vec2, sweep: f32, out: &mut Vec<Vec2>) {
        let pieces = ((sweep.abs() / self.step).ceil() as usize).max(1);
        out.extend((0..=pieces).map(|k| {
            let (s, co) = (sweep * k as f32 / pieces as f32).sin_cos();
            c + vec2(from.x * co - from.y * s, from.x * s + from.y * co)
        }));
    }

    /// The left side of a line, as one goes along it.
    fn side(&self, p: &[Vec2], closed: bool, out: &mut Vec<Vec2>) {
        let n = p.len();
        let way = |i: usize| (p[(i + 1) % n] - p[i % n]).normalized();
        let left = |d: Vec2| vec2(-d.y, d.x) * self.half;
        if !closed {
            out.push(p[0] + left(way(0)));
        }
        for i in if closed { 0..n } else { 1..n - 1 } {
            let (d0, d1) = (way(i + n - 1), way(i));
            let (a, b) = (left(d0), left(d1));
            let turn = cross(d0, d1).atan2(d0.dot(d1));
            let near = (p[i] - p[(i + n - 1) % n]).length().min((p[(i + 1) % n] - p[i]).length());
            let bend = a + b;
            let tip = bend * (self.half * self.half / (self.half * self.half + a.dot(b)).max(1e-6));
            if turn.abs() < 1e-3 {
                out.push(p[i] + a);
            } else if turn > 0.0 {
                // The inner side of the bend. If that is too tight for the
                // pen, it is best told by going by way of the line itself.
                let room = near / (turn * 0.5).tan().abs().max(1e-6) * 0.5;
                if turn < 2.5 && room > self.half * 1.05 {
                    out.push(p[i] + tip);
                } else {
                    out.extend([p[i] + a, p[i], p[i] + b]);
                }
            } else if turn > -0.35 {
                // A piece of a curve.
                out.push(p[i] + tip);
            } else {
                match self.how.corners {
                    Corners::Round => self.arc(p[i], a, turn, out),
                    Corners::Sharp if (turn * 0.5).cos() > 1.0 / super::edges::REACH => out.push(p[i] + tip),
                    _ => out.extend([p[i] + a, p[i] + b]),
                }
            }
        }
        if !closed {
            out.push(p[n - 1] + left(way(n - 2)));
        }
    }

    /// From the left side of the end of a line round to its right.
    fn end(&self, at: Vec2, way: Vec2, out: &mut Vec<Vec2>) {
        let side = vec2(-way.y, way.x) * self.half;
        match self.how.ends {
            Ends::Round => self.arc(at, side, -PI, out),
            Ends::Square => out.extend([at + side + way * self.half, at - side + way * self.half]),
            Ends::Flat => {}
        }
    }

    fn round(&self, line: &[Vec2], closed: bool) -> Vec<Vec<Vec2>> {
        let mut p: Vec<Vec2> = line.to_vec();
        p.dedup_by(|a, b| (*a - *b).length_sq() <= 1e-10);
        if closed && p.len() > 1 && (p[0] - p[p.len() - 1]).length_sq() <= 1e-10 {
            p.pop();
        }
        let closed = closed && p.len() > 2;
        let mut out = Vec::new();
        match p[..] {
            [] => return Vec::new(),
            [at] => {
                if self.how.ends != Ends::Flat {
                    self.end(at, vec2(1.0, 0.0), &mut out);
                    self.end(at, vec2(-1.0, 0.0), &mut out);
                }
                return vec![out];
            }
            _ => {}
        }
        let back: Vec<Vec2> = p.iter().rev().copied().collect();
        self.side(&p, closed, &mut out);
        let mut other = Vec::new();
        if !closed {
            let n = p.len();
            self.end(p[n - 1], (p[n - 1] - p[n - 2]).normalized(), &mut out);
            self.side(&back, false, &mut out);
            self.end(p[0], (p[0] - p[1]).normalized(), &mut out);
        } else {
            self.side(&back, true, &mut other);
        }
        [out, other].into_iter().filter(|o| o.len() > 2).collect()
    }
}

/// A pen's way along some lines as the lines round what it covers, in curves.
fn outlined(lines: Lines, style: &Style, stretch: f32) -> Vec<Path> {
    let near = TOLERANCE * 0.3 / stretch.max(1e-3);
    let half = style.width * 0.5;
    let step = (2.0 * (1.0 - (near / half.max(near)).min(1.0)).acos()).clamp(0.05, 0.3);
    let ribbon = Ribbon { half, how: &style.line, step };
    let mut out = Vec::new();
    for (line, closed) in style.line.dashed(lines, style.width) {
        let rings = ribbon.round(&line, closed);
        let rough: Vec<Path> = rings.iter().map(|r| Path::polygon(r, true)).collect();
        let tidy = (rings.iter().map(Vec::len).sum::<usize>() <= TIDY).then(|| combine::merged(&rough, stretch)).flatten();
        let lines = tidy.map_or(rings, |tidy| tidy.iter().map(|p| p.nodes.iter().map(|n| n.pos()).collect()).collect());
        out.extend(lines.iter().filter(|l: &&Vec<Vec2>| l.len() > 2).map(|l| crate::trace::curved(l, near)));
    }
    out
}

impl Vector {
    /// Make shapes of outlines: each lies over what it was the outline of, if
    /// that is filled, and otherwise in its place. Gives those there are then,
    /// or why there are none.
    pub fn outlines_to_shapes(&mut self, ids: &[u64]) -> Result<Vec<u64>, &'static str> {
        let mut made = Vec::new();
        let mut brushed = false;
        for id in ids {
            let Some(at) = self.objects.iter().position(|o| o.id == *id) else { continue };
            let object = &self.objects[at];
            let Some(ink) = object.style.stroke().cloned() else {
                made.push(*id);
                continue;
            };
            if object.style.brush.is_some() {
                brushed = true;
                made.push(*id);
                continue;
            }
            let (lines, matrix) = self.outlines(object, TOLERANCE * 0.3);
            let mut paths = outlined(lines, &object.style, matrix.stretch());
            let kind = match paths.len() {
                0 => continue,
                1 => Kind::Path(paths.remove(0)),
                _ => Kind::Joined(paths),
            };
            let style = Style { fill: Some(ink), stroke: None, ..Style::default() };
            if object.style.fill.is_some() {
                let new = Object { id: self.next_id + 1, matrix, style, kind, groups: object.groups.clone() };
                self.next_id += 1;
                made.extend([*id, new.id]);
                self.objects[at].style.stroke = None;
                self.objects.insert(at + 1, new);
            } else {
                made.push(*id);
                let object = &mut self.objects[at];
                (object.kind, object.matrix, object.style) = (kind, matrix, style);
            }
        }
        match (made.len() > ids.len() || !brushed, ids.len()) {
            (false, 1) => Err("An outline that is drawn with a brush has no sides to make a shape of. Give it a plain line first."),
            _ => Ok(made),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;
    use crate::colorspace::ColorSpace;
    use crate::vector::{Affine, Dash};

    /// How much of each pixel is covered, told from sixteen parts of it: where
    /// pieces of a line overlap at an edge, some of it is counted twice.
    fn cover(v: &Vector) -> Vec<f32> {
        let mut large = v.clone();
        large.transform(&Affine::scale(4.0, 4.0));
        let made = large.render(640, 640, &ColorSpace::srgb());
        let part = |x: i32, y: i32| (0..16).map(|i| made.get(x * 4 + i % 4, y * 4 + i / 4)[3] as f32).sum::<f32>() / (16.0 * 65535.0);
        (0..160 * 160).map(|i| part(i % 160, i / 160)).collect()
    }

    fn off(a: &[f32], b: &[f32]) -> (f32, f32) {
        a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold((0.0, 0.0), |(sum, most), d| (sum + d, d.max(most)))
    }

    #[test]
    fn outlines_as_shapes_look_the_same() {
        let zigzag =
            |closed| Path::polygon(&[vec2(20.0, 30.0), vec2(90.0, 50.0), vec2(40.0, 70.0), vec2(120.0, 130.0), vec2(30.0, 120.0)], closed);
        let mut wave = Path::polygon(&[vec2(20.0, 80.0), vec2(80.0, 80.0), vec2(140.0, 80.0)], false);
        wave.nodes[0].after = [10.0, -70.0];
        wave.nodes[1].before = [-10.0, 70.0];
        wave.nodes[1].after = [10.0, -70.0];
        wave.nodes[2].before = [-10.0, 70.0];
        let shapes = [
            ("box", Path::rect(vec2(30.0, 40.0), vec2(120.0, 100.0)), 12),
            ("oval", Path::ellipse(vec2(30.0, 40.0), vec2(120.0, 100.0)), 24),
            ("dot", Path::ellipse(vec2(78.0, 78.0), vec2(82.0, 82.0)), 60),
            ("open", zigzag(false), 60),
            ("star", zigzag(true), 60),
            ("wave", wave, 60),
        ];
        for (name, path, most) in shapes {
            for (ends, corners) in [(Ends::Round, Corners::Round), (Ends::Flat, Corners::Sharp), (Ends::Square, Corners::Cut)] {
                for dash in [Dash::WHOLE, Dash::new(&[3.0, 2.0])] {
                    for (width, matrix) in [(3.0, Affine::IDENTITY), (12.0, Affine([0.9, 0.2, -0.1, 0.8, 10.0, -5.0]))] {
                        let style = Style { line: Line { dash, shift: 0.0, ends, corners }, ..Style::new(None, Some(Rgba::BLACK), width) };
                        let mut v = Vector::default();
                        let id = v.add(Kind::Path(path.clone()), style, matrix);
                        let was = cover(&v);
                        assert_eq!(v.outlines_to_shapes(&[id]), Ok(vec![id]));
                        assert!(v.objects[0].style.stroke.is_none());
                        let (sum, worst) = off(&was, &cover(&v));
                        assert!(sum < 12.0 && worst < 0.2, "{name} {ends:?} {width} {dash:?}: {sum} {worst}");
                        let nodes = crate::trace::nodes(&v);
                        assert!(!dash.is_whole() || nodes <= most, "{name} {ends:?} {width}: {nodes} nodes");
                    }
                }
            }
        }
    }

    #[test]
    fn what_is_filled_stays_under_its_outline() {
        let mut v = Vector::default();
        let path = Kind::Path(Path::rect(vec2(30.0, 40.0), vec2(120.0, 100.0)));
        let id = v.add(path, Style::new(Some(Rgba::WHITE), Some(Rgba::BLACK), 6.0), Affine::IDENTITY);
        let was = v.render(160, 160, &ColorSpace::srgb());
        let made = v.outlines_to_shapes(&[id]).unwrap();
        assert!(made.len() == 2 && made[0] == id && v.objects[1].id == made[1]);
        let now = v.render(160, 160, &ColorSpace::srgb());
        assert!(now.get(60, 70) == was.get(60, 70) && now.get(30, 70) == was.get(30, 70));
        assert_eq!(v.outlines_to_shapes(&made), Ok(made.clone()), "nothing is left to do");
    }
}
