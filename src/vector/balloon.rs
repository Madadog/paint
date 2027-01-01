//! Balloons for what is said in comics: an outline that goes round a text
//! and grows with it, with a tail to whoever says it.

use super::{Affine, Kind, Lines, Object, TextObject, rgba};
use eframe::egui::{Vec2, vec2};
use serde::{Deserialize, Serialize};
use std::f32::consts::{PI, TAU};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Form {
    /// For what is said.
    Oval,
    /// For what is told.
    Box,
    /// For what is thought: its tail is a row of bubbles.
    Cloud,
    /// For what is shouted.
    Burst,
}

impl Form {
    pub const ALL: [Form; 4] = [Form::Oval, Form::Box, Form::Cloud, Form::Burst];

    pub fn name(self) -> &'static str {
        match self {
            Form::Oval => "Speech",
            Form::Box => "Caption",
            Form::Cloud => "Thought",
            Form::Burst => "Shout",
        }
    }
}

/// The tail.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Tail {
    /// As it comes: which way it goes from the middle, in radians clockwise
    /// from the right, and how far past the edge, in heights of the letters.
    Loose { angle: f32, reach: f32 },
    /// It ends at a place, in the text's own coordinates, however much the
    /// balloon grows. If that is inside the balloon, none is seen.
    At([f32; 2]),
}

impl Tail {
    pub const USUAL: Tail = Tail::Loose { angle: 2.1, reach: 1.4 };
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Balloon {
    pub form: Form,
    /// Room between the letters and the edge, in heights of the letters.
    pub room: f32,
    pub fill: [f32; 4],
    pub line: [f32; 4],
    /// How wide the line is, in pixels.
    pub width: f32,
    pub tail: Option<Tail>,
}

impl Default for Balloon {
    fn default() -> Self {
        Self { form: Form::Oval, room: 0.5, fill: [1.0; 4], line: [0.0, 0.0, 0.0, 1.0], width: 3.0, tail: None }
    }
}

/// Where the edge is, seen from the middle.
struct Edge {
    form: Form,
    half: Vec2,
}

impl Edge {
    fn at(&self, angle: f32) -> f32 {
        let (s, c) = (angle.sin().abs(), angle.cos().abs());
        if self.form == Form::Box {
            return (self.half.x / c.max(1e-6)).min(self.half.y / s.max(1e-6));
        }
        // Between an oval and a box, which leaves the least empty.
        const N: f32 = 2.5;
        ((c / self.half.x).powf(N) + (s / self.half.y).powf(N)).powf(-1.0 / N)
    }

    fn point(&self, angle: f32) -> Vec2 {
        vec2(angle.cos(), angle.sin()) * self.at(angle)
    }

    /// Angles at even distances along the edge, about `step` apart.
    fn even(&self, step: f32, least: usize) -> Vec<f32> {
        const FINE: usize = 720;
        let mut marks = vec![0.0];
        for i in 0..FINE {
            let turn = |i: usize| self.point(i as f32 / FINE as f32 * TAU);
            marks.push(marks[i] + (turn(i + 1) - turn(i)).length());
        }
        let all = marks[FINE];
        let n = ((all / step).round() as usize).clamp(least, 200);
        (0..n)
            .map(|k| {
                let want = all * k as f32 / n as f32;
                let i = marks.partition_point(|m| *m <= want).clamp(1, FINE);
                let part = (want - marks[i - 1]) / (marks[i] - marks[i - 1]).max(1e-9);
                (i as f32 - 1.0 + part) / FINE as f32 * TAU
            })
            .collect()
    }

    /// The line round it without a tail, by angle.
    fn line(&self, size: f32) -> Vec<(f32, Vec2)> {
        let out = |angle: f32, by: f32| (angle, self.point(angle) + vec2(angle.cos(), angle.sin()) * by);
        match self.form {
            Form::Oval => (0..180).map(|i| out(i as f32 / 180.0 * TAU, 0.0)).collect(),
            Form::Box => {
                let corner = self.half.y.atan2(self.half.x);
                [corner, PI - corner, PI + corner, TAU - corner].map(|a| out(a, 0.0)).to_vec()
            }
            Form::Cloud => {
                let starts = self.even(size * 1.5, 7);
                let n = starts.len();
                let pieces = |i: usize| {
                    let from = starts[i];
                    let to = if i + 1 == n { TAU + starts[0] } else { starts[i + 1] };
                    (0..14).map(move |k| {
                        let f = k as f32 / 14.0;
                        let high = (1.0 - (2.0 * f - 1.0).powi(2)).max(0.0).sqrt();
                        (from + (to - from) * f, high)
                    })
                };
                (0..n).flat_map(pieces).map(|(a, high)| out(a % TAU, high * size * 0.42)).collect()
            }
            Form::Burst => {
                let all = self.even(size * 0.55, 20);
                // An even number, so that each spike has a notch on both sides.
                let n = all.len() / 2 * 2;
                let spike = |i: usize| {
                    // No two alike, and the same each time.
                    let luck = (i as f32 * 12.9898).sin().abs() * 43758.547 % 1.0;
                    if i % 2 == 1 { size * (0.45 + 0.55 * luck) } else { 0.0 }
                };
                all[..n].iter().enumerate().map(|(i, a)| out(*a, spike(i))).collect()
            }
        }
    }
}

fn curve(from: Vec2, by: Vec2, to: Vec2) -> impl Iterator<Item = Vec2> {
    (1..=12).map(move |i| {
        let t = i as f32 / 12.0;
        from * ((1.0 - t) * (1.0 - t)) + by * (2.0 * t * (1.0 - t)) + to * (t * t)
    })
}

impl Balloon {
    /// As it is for another text: its tail points at nothing yet.
    pub fn for_another(&self) -> Balloon {
        Balloon { tail: self.tail.map(|_| Tail::USUAL), ..self.clone() }
    }

    /// Which way the tail goes, and how far past the edge.
    fn way(&self, edge: &Edge, middle: Vec2, size: f32) -> Option<(f32, f32)> {
        match self.tail? {
            Tail::Loose { angle, reach } => Some((angle, reach * size)),
            Tail::At(to) => {
                let way = Vec2::from(to) - middle;
                let angle = way.angle();
                Some((angle, way.length() - edge.at(angle)))
            }
        }
    }

    /// The edge round a text of this size that fills a box.
    fn edge(&self, [left, top, right, bottom]: [f32; 4], size: f32) -> (Edge, Vec2) {
        let inside = vec2((right - left).max(size * 0.5), (bottom - top).max(size * 0.5)) / 2.0;
        let room = self.room * size;
        let half = match self.form {
            Form::Box => inside + Vec2::splat(room),
            // The corners of the box of letters lie within.
            _ => inside * 1.22 + Vec2::splat(room),
        };
        (Edge { form: self.form, half }, vec2(left + right, top + bottom) / 2.0)
    }

    /// Its lines, each closed: the body, and the bubbles of a thought.
    fn lines(&self, bounds: [f32; 4], size: f32) -> Lines {
        let (edge, middle) = self.edge(bounds, size);
        let mut line = edge.line(size);
        let mut out = Vec::new();
        if let Some((angle, reach)) = self.way(&edge, middle, size).filter(|t| t.1 > size * 0.05) {
            let dir = vec2(angle.cos(), angle.sin());
            let rim = edge.at(angle);
            if self.form == Form::Cloud {
                // From past the bumps to the tip.
                let bump = (size * 0.42).min(reach * 0.5);
                let circle = |far: f32, r: f32| {
                    let at = middle + dir * (rim + bump + (reach - bump) * far);
                    ((0..48).map(|i| at + vec2((i as f32 / 48.0 * TAU).cos(), (i as f32 / 48.0 * TAU).sin()) * r).collect(), true)
                };
                let r = size.min(reach);
                out.extend([(0.3, 0.22), (0.72, 0.14), (0.96, 0.08)].map(|(far, part)| circle(far, r * part)));
            } else {
                // The line is left out where the tail sets on.
                let open = (size * 0.32 / rim).atan().min(0.6);
                let from = |a: f32| (a - angle).rem_euclid(TAU);
                line.retain(|(a, _)| (open..=TAU - open).contains(&from(*a)));
                line.sort_by(|a, b| from(a.0).total_cmp(&from(b.0)));
                let (first, last) = (edge.point(angle + open), edge.point(angle - open));
                let tip = dir * (rim + reach);
                // It swings a little, downwards as a hand would draw it.
                let side = vec2(-dir.y, dir.x) * if dir.x < 0.0 { 1.0 } else { -1.0 };
                let swing = side * reach * 0.16;
                line.insert(0, (0.0, first));
                line.push((0.0, last));
                line.extend(curve(last, (last + tip) / 2.0 + swing, tip).map(|p| (0.0, p)));
                line.extend(curve(tip, (first + tip) / 2.0 + swing, first).map(|p| (0.0, p)));
                line.pop();
            }
        }
        out.insert(0, (line.into_iter().map(|(_, p)| p + middle).collect(), true));
        out
    }
}

impl TextObject {
    /// The balloon round it, if it has one, in its own coordinates. Text
    /// along a path has none.
    pub fn balloon(&self) -> Option<(&Balloon, Lines)> {
        let balloon = self.options.balloon.as_ref().filter(|_| self.along.is_none())?;
        Some((balloon, balloon.lines(self.bounds(), self.options.size)))
    }

    /// Where the tail of its balloon ends, if it has one.
    pub fn tail_tip(&self) -> Option<Vec2> {
        let balloon = self.options.balloon.as_ref().filter(|_| self.along.is_none())?;
        if let Some(Tail::At(to)) = balloon.tail {
            return Some(to.into());
        }
        let size = self.options.size;
        let (edge, middle) = balloon.edge(self.bounds(), size);
        let (angle, reach) = balloon.way(&edge, middle, size)?;
        Some(middle + vec2(angle.cos(), angle.sin()) * (edge.at(angle) + reach))
    }
}

impl Object {
    /// The balloon of a text, as it lies on the image, with its own line.
    pub(super) fn balloon(&self) -> Option<(&Balloon, Lines, &Affine)> {
        let Kind::Text(text) = &self.kind else { return None };
        let (balloon, lines) = text.balloon()?;
        Some((balloon, lines, &self.matrix))
    }
}

impl Balloon {
    /// How it is filled and outlined, as a shape would be.
    pub fn style(&self) -> super::Style {
        let some = |c: [f32; 4]| (c[3] > 0.0).then(|| rgba(c));
        super::Style::new(some(self.fill), some(self.line).filter(|_| self.width > 0.0), self.width)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::colorspace::ColorSpace;
    use crate::text::TextOptions;
    use crate::vector::{Style, Vector};

    fn text(words: &str, balloon: Balloon) -> TextObject {
        TextObject::new(words, TextOptions { size: 20.0, balloon: Some(Box::new(balloon)), ..Default::default() })
    }

    fn inside(line: &[Vec2], p: Vec2) -> bool {
        let n = line.len();
        (0..n)
            .filter(|&i| {
                let (a, b) = (line[i], line[(i + 1) % n]);
                (a.y <= p.y) != (b.y <= p.y) && a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x) > p.x
            })
            .count()
            % 2
            == 1
    }

    #[test]
    fn every_balloon_goes_round_its_letters_however_many() {
        for form in Form::ALL {
            for words in
                ["a", "Good morning,\nhow are you?", "one\ntwo\nthree\nfour\nfive\nsix", "a very long line of words that goes on and on"]
            {
                for tail in [None, Some(Tail::USUAL), Some(Tail::At([-90.0, 170.0])), Some(Tail::At([4.0, 4.0]))] {
                    let t = text(words, Balloon { form, tail, ..Default::default() });
                    let [x0, y0, x1, y1] = t.bounds();
                    let (_, lines) = t.balloon().unwrap();
                    for p in [vec2(x0, y0), vec2(x1, y0), vec2(x1, y1), vec2(x0, y1)] {
                        assert!(inside(&lines[0].0, p), "{form:?} {words:?} {p:?}");
                    }
                    assert!(lines.iter().flat_map(|l| &l.0).all(|p| p.x.is_finite() && p.y.is_finite()));
                }
            }
        }
    }

    #[test]
    fn a_tail_ends_where_it_is_put_however_much_is_said() {
        let to = vec2(-30.0, 160.0);
        for words in ["Hello", "Hello there,\nwho are you?\nAnd who is this?"] {
            let t = text(words, Balloon { tail: Some(Tail::At(to.into())), ..Default::default() });
            assert_eq!(t.tail_tip(), Some(to));
            let (_, lines) = t.balloon().unwrap();
            assert!(lines[0].0.iter().any(|p| (*p - to).length() < 0.01));
        }
        // One that nobody has pulled yet goes along as the balloon grows.
        let tip = |words| text(words, Balloon { tail: Some(Tail::USUAL), ..Default::default() }).tail_tip().unwrap();
        assert!(tip("a\nb\nc").y > tip("a").y + 30.0);
        // Inside the balloon there is none to see.
        let plain = text("Hello", Balloon::default());
        let hidden = text("Hello", Balloon { tail: Some(Tail::At([10.0, -5.0])), ..Default::default() });
        assert_eq!(plain.balloon().unwrap().1, hidden.balloon().unwrap().1);
    }

    #[test]
    fn it_is_drawn_under_its_letters() {
        let t = text("M", Balloon { form: Form::Box, width: 2.0, ..Default::default() });
        let [x0, y0, x1, y1] = t.bounds();
        let mut vector = Vector::default();
        let black = Style::new(Some(crate::color::Rgba::BLACK), None, 0.0);
        vector.add(Kind::Text(t), black, Affine::translate(vec2(50.0, 50.0)));
        let out = vector.render(120, 120, &ColorSpace::srgb());
        let at = |x: f32, y: f32| out.get((x + 50.0) as i32, (y + 50.0) as i32);
        // Paper beside the letter, a line at the edge, and nothing outside.
        assert_eq!(at(x0 - 5.0, (y0 + y1) / 2.0), [65535; 4]);
        assert_eq!(at(x1 + 10.0, (y0 + y1) / 2.0)[0], 0);
        assert_eq!(at(x1 + 14.0, (y0 + y1) / 2.0)[3], 0);
        let inked = (0..120 * 120).filter(|i| out.get(i % 120, i / 120) == [0, 0, 0, 65535]).count();
        assert!(inked > 60);
    }
}
