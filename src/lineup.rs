//! Lining things up as they are moved and scaled: with guides, with the
//! sides and the middle of the canvas, and with what else is on it.

use crate::rulers::Ruler;
use eframe::egui::{Vec2, vec2};

/// Something to line up with: a place across the canvas, or down it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Mark {
    at: f32,
    /// The middle of something, which only another middle lines up with.
    middle: bool,
    /// From where to where that something goes the other way. A guide has no
    /// end.
    along: Option<[f32; 2]>,
}

/// All there is to line up with, across and down.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Marks([Vec<Mark>; 2]);

/// A line that something has come to lie on: across the canvas at 0, or down
/// it at 1, at what place, and from where to where to show it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub side: usize,
    pub at: f32,
    pub along: Option<[f32; 2]>,
}

impl Line {
    /// Its two ends, if it has them.
    pub fn ends(&self) -> Option<[Vec2; 2]> {
        let place = |along: f32| if self.side == 0 { vec2(self.at, along) } else { vec2(along, self.at) };
        self.along.map(|a| a.map(place))
    }
}

impl Marks {
    pub fn add_guides(&mut self, rulers: &[Ruler]) {
        for (side, at) in rulers.iter().filter_map(Ruler::straight) {
            self.0[side].push(Mark { at, middle: false, along: None });
        }
    }

    pub fn add_box(&mut self, min: Vec2, max: Vec2) {
        for side in 0..2 {
            let along = Some([min[1 - side], max[1 - side]]);
            let middle = (min[side] + max[side]) / 2.0;
            for (at, middle) in [(min[side], false), (max[side], false), (middle, true)] {
                self.0[side].push(Mark { at, middle, along });
            }
        }
    }

    /// How far to move a box more for it to line up with something within
    /// reach, and the lines it is on then.
    pub fn catch_box(&self, min: Vec2, max: Vec2, reach: f32) -> (Vec2, Vec<Line>) {
        let middle = (min + max) / 2.0;
        let own = |side: usize| vec![(min[side], false), (max[side], false), (middle[side], true)];
        self.catch([own(0), own(1)], min, max, reach)
    }

    /// The same for a point that is one of a box's sides or corners: `sides`
    /// says whether it can go across, and down.
    pub fn catch_point(&self, p: Vec2, sides: [bool; 2], reach: f32) -> (Vec2, Vec<Line>) {
        self.catch([0, 1].map(|s| if sides[s] { vec![(p[s], false)] } else { Vec::new() }), p, p, reach)
    }

    fn catch(&self, own: [Vec<(f32, bool)>; 2], min: Vec2, max: Vec2, reach: f32) -> (Vec2, Vec<Line>) {
        let meets = |m: &Mark, middle: bool| m.along.is_none() || m.middle == middle;
        let mut by = Vec2::ZERO;
        for side in 0..2 {
            let off = self.0[side].iter().flat_map(|m| own[side].iter().filter(|o| meets(m, o.1)).map(|o| m.at - o.0));
            by[side] = off.min_by(|a, b| a.abs().total_cmp(&b.abs())).filter(|o| o.abs() <= reach).unwrap_or(0.0);
        }
        let mut lines: Vec<Line> = Vec::new();
        for side in 0..2 {
            let other = 1 - side;
            for m in &self.0[side] {
                if !own[side].iter().any(|o| meets(m, o.1) && (m.at - o.0 - by[side]).abs() < 0.01) {
                    continue;
                }
                // From the one to the other, whichever way that is.
                let along = m.along.map(|[a, b]| [a.min(min[other] + by[other]), b.max(max[other] + by[other])]);
                match lines.iter_mut().find(|l| l.side == side && (l.at - m.at).abs() < 0.01) {
                    Some(l) => l.along = l.along.zip(along).map(|(a, b)| [a[0].min(b[0]), a[1].max(b[1])]).or(l.along).or(along),
                    None => lines.push(Line { side, at: m.at, along }),
                }
            }
        }
        (by, lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rulers::RulerKind;

    fn marks() -> Marks {
        let mut marks = Marks::default();
        marks.add_box(Vec2::ZERO, vec2(1000.0, 600.0));
        marks.add_box(vec2(100.0, 50.0), vec2(200.0, 90.0));
        marks
    }

    #[test]
    fn boxes_line_up_side_to_side_and_middle_to_middle() {
        // Its left side is near the other's right, and its top near the top.
        let (by, lines) = marks().catch_box(vec2(203.0, 48.0), vec2(300.0, 148.0), 5.0);
        assert_eq!(by, vec2(-3.0, 2.0));
        assert!(lines.contains(&Line { side: 0, at: 200.0, along: Some([50.0, 150.0]) }));
        assert!(lines.contains(&Line { side: 1, at: 50.0, along: Some([100.0, 297.0]) }));
        // In the middle of the canvas both ways.
        let (by, lines) = marks().catch_box(vec2(452.0, 255.0), vec2(552.0, 343.0), 5.0);
        assert_eq!(by, vec2(-2.0, 1.0));
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].ends(), Some([vec2(500.0, 0.0), vec2(500.0, 600.0)]));
        // A side does not go to a middle, and nothing goes far.
        let (by, lines) = marks().catch_box(vec2(498.0, 320.0), vec2(730.0, 420.0), 5.0);
        assert_eq!((by, lines.len()), (Vec2::ZERO, 0));
    }

    #[test]
    fn guides_take_sides_and_middles() {
        let mut marks = marks();
        marks.add_guides(&[Ruler::new(RulerKind::Guide, &[vec2(400.0, 0.0), vec2(400.0, 10.0)])]);
        for (min, max) in [(403.0, 480.0), (300.0, 403.0), (353.0, 453.0)] {
            let (by, lines) = marks.catch_box(vec2(min, 300.0), vec2(max, 350.0), 5.0);
            assert_eq!(by, vec2(-3.0, 0.0), "{min} {max}");
            assert_eq!(lines, [Line { side: 0, at: 400.0, along: None }]);
        }
    }

    #[test]
    fn a_point_goes_only_the_ways_it_can() {
        let p = vec2(198.0, 92.0);
        assert_eq!(marks().catch_point(p, [true, true], 4.0).0, vec2(2.0, -2.0));
        assert_eq!(marks().catch_point(p, [true, false], 4.0).0, vec2(2.0, 0.0));
        assert_eq!(marks().catch_point(p, [false, true], 1.0), (Vec2::ZERO, Vec::new()));
    }
}
