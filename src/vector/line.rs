//! How plain outlines are drawn: whole or in dashes, and what their ends
//! and corners look like.

use super::Lines;
use eframe::egui::Vec2;
use serde::{Deserialize, Serialize};

/// The most lengths a row of dashes can have.
const MOST: usize = 8;
/// The most dashes that are worth drawing on one line.
const ENOUGH: f32 = 20_000.0;

/// The ends of a line, and of each of its dashes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ends {
    #[default]
    Round,
    /// Cut off where the line ends.
    Flat,
    /// Square, and half the width further.
    Square,
}

impl Ends {
    pub const ALL: [Ends; 3] = [Ends::Round, Ends::Flat, Ends::Square];

    pub fn name(self) -> &'static str {
        match self {
            Ends::Round => "Round ends",
            Ends::Flat => "Flat ends",
            Ends::Square => "Square ends",
        }
    }
}

/// Where a line turns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Corners {
    #[default]
    Round,
    /// The sides go on until they meet, unless that is very far.
    Sharp,
    /// Cut off straight.
    Cut,
}

impl Corners {
    pub const ALL: [Corners; 3] = [Corners::Round, Corners::Sharp, Corners::Cut];

    pub fn name(self) -> &'static str {
        match self {
            Corners::Round => "Round corners",
            Corners::Sharp => "Sharp corners",
            Corners::Cut => "Cut corners",
        }
    }
}

/// How long the line is drawn and left out by turns, in widths of the
/// line. Empty for a line that is whole.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "Vec<f32>", into = "Vec<f32>")]
pub struct Dash {
    n: usize,
    lengths: [f32; MOST],
}

impl From<Vec<f32>> for Dash {
    fn from(v: Vec<f32>) -> Dash {
        Dash::new(&v)
    }
}

impl From<Dash> for Vec<f32> {
    fn from(d: Dash) -> Vec<f32> {
        d.lengths().to_vec()
    }
}

impl Dash {
    pub const WHOLE: Dash = Dash { n: 0, lengths: [0.0; MOST] };

    /// An odd number of lengths goes round twice before it is back where
    /// it was. With nothing between the dashes, the line is whole.
    pub fn new(lengths: &[f32]) -> Dash {
        let mut all: Vec<f32> = lengths.iter().map(|v| if v.is_finite() { v.clamp(0.0, 1000.0) } else { 0.0 }).collect();
        if all.len() % 2 == 1 {
            all.extend_from_within(..);
        }
        all.truncate(MOST);
        if all.iter().skip(1).step_by(2).sum::<f32>() <= 1e-3 {
            return Dash::WHOLE;
        }
        let mut out = Dash { n: all.len(), lengths: [0.0; MOST] };
        out.lengths[..all.len()].copy_from_slice(&all);
        out
    }

    pub fn lengths(&self) -> &[f32] {
        &self.lengths[..self.n]
    }

    pub fn is_whole(&self) -> bool {
        self.n == 0
    }

    /// The usual ones, as they look best with these ends.
    pub fn usual(ends: Ends) -> [(&'static str, Dash); 5] {
        // Round and square ones reach half a width past each end.
        let past = if ends == Ends::Flat { 0.0 } else { 1.0 };
        let of =
            |v: &[f32]| Dash::new(&v.iter().enumerate().map(|(i, v)| if i % 2 == 0 { v - past } else { v + past }).collect::<Vec<_>>());
        [
            ("Whole", Dash::WHOLE),
            ("Dashes", of(&[4.0, 2.0])),
            ("Long dashes", of(&[8.0, 3.0])),
            ("Dots", of(&[1.0, 1.0])),
            ("Dashes and dots", of(&[4.0, 2.0, 1.0, 2.0])),
        ]
    }
}

/// How an outline is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Line {
    #[serde(skip_serializing_if = "Dash::is_whole")]
    pub dash: Dash,
    /// How far into its dashes the line begins, in widths.
    pub shift: f32,
    pub ends: Ends,
    pub corners: Corners,
}

impl Line {
    /// Round all over and in one piece: as lines are unless they say
    /// otherwise.
    pub fn is_usual(&self) -> bool {
        *self == Line::default()
    }

    /// Lines cut into their dashes, for an outline of this width.
    pub(super) fn dashed(&self, lines: Lines, width: f32) -> Lines {
        let lengths: Vec<f32> = self.dash.lengths().iter().map(|v| v * width).collect();
        let round: f32 = lengths.iter().sum();
        if lengths.is_empty() || round <= 1e-4 {
            return lines;
        }
        // A dot has to be a line, if a short one, to have a direction.
        let least = width * 1e-2;
        let mut out = Lines::new();
        for (mut points, closed) in lines {
            points.dedup_by(|a, b| (*a - *b).length_sq() < 1e-10);
            if closed && points.len() > 1 && points[0] != points[points.len() - 1] {
                points.push(points[0]);
            }
            let whole: f32 = points.windows(2).map(|p| (p[1] - p[0]).length()).sum();
            if points.len() < 2 || whole / round * lengths.len() as f32 > ENOUGH {
                out.push((points, closed));
                continue;
            }
            // Where in the dashes the line begins.
            let mut left = (self.shift * width).rem_euclid(round);
            let mut i = 0;
            while left >= lengths[i] && left > 0.0 {
                left -= lengths[i];
                i = (i + 1) % lengths.len();
            }
            let mut left = lengths[i] - left;
            let mut dash: Vec<Vec2> = if i % 2 == 0 { vec![points[0]] } else { Vec::new() };
            for pair in points.windows(2) {
                let (length, dir) = ((pair[1] - pair[0]).length(), (pair[1] - pair[0]).normalized());
                let mut gone = 0.0;
                while length - gone > left {
                    gone += left;
                    let at = pair[0] + dir * gone;
                    if i % 2 == 0 {
                        dash.push(at);
                        if dash.windows(2).all(|p| (p[1] - p[0]).length() < least) {
                            dash = vec![at - dir * least * 0.5, at + dir * least * 0.5];
                        }
                        out.push((std::mem::take(&mut dash), false));
                    } else {
                        dash = vec![at];
                    }
                    i = (i + 1) % lengths.len();
                    left = lengths[i];
                }
                left -= length - gone;
                if i % 2 == 0 {
                    dash.push(pair[1]);
                }
            }
            if dash.len() > 1 {
                out.push((dash, false));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;
    use crate::colorspace::ColorSpace;
    use crate::vector::{Affine, Kind, Path, Style, Vector};
    use eframe::egui::vec2;

    fn drawn(points: &[Vec2], line: Line) -> impl Fn(i32, i32) -> f32 + use<> {
        let mut v = Vector::default();
        let style = Style { line, ..Style::new(None, Some(Rgba::BLACK), 10.0) };
        v.add(Kind::Path(Path::polygon(points, false)), style, Affine::IDENTITY);
        let out = v.render(200, 120, &ColorSpace::srgb());
        // To the tenth: a round edge is not quite so.
        move |x, y| (out.get(x, y)[3] as f32 / 6553.5).round() / 10.0
    }

    #[test]
    fn a_line_is_cut_into_dashes_round_its_bends() {
        let line = Line { dash: Dash::new(&[2.0, 1.0]), ..Line::default() };
        let bent = vec![vec2(0.0, 0.0), vec2(25.0, 0.0), vec2(25.0, 25.0)];
        let out = line.dashed(vec![(bent.clone(), false)], 10.0);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].0, [vec2(0.0, 0.0), vec2(20.0, 0.0)]);
        assert_eq!(out[1].0, [vec2(25.0, 5.0), vec2(25.0, 25.0)]);
        // Begun further on, the dash goes round the corner.
        let out = Line { shift: 1.0, ..line }.dashed(vec![(bent, false)], 10.0);
        assert_eq!(out[1].0, [vec2(20.0, 0.0), vec2(25.0, 0.0), vec2(25.0, 15.0)]);
        // Nothing between them, or nothing at all, is a whole line.
        assert!(Dash::new(&[3.0, 0.0]).is_whole() && Dash::new(&[]).is_whole());
        assert_eq!(Dash::new(&[3.0]).lengths(), [3.0, 3.0]);
    }

    #[test]
    fn ends_and_corners_are_as_asked() {
        let bent = [vec2(30.0, 90.0), vec2(30.0, 30.0), vec2(150.0, 30.0)];
        for (ends, past, side) in [(Ends::Round, 1.0, 0.0), (Ends::Square, 1.0, 1.0), (Ends::Flat, 0.0, 0.0)] {
            let at = drawn(&bent, Line { ends, ..Line::default() });
            assert_eq!((at(152, 30), at(154, 26), at(148, 30)), (past, side, 1.0), "{ends:?}");
        }
        for (corners, out, mid) in [(Corners::Round, 0.0, 1.0), (Corners::Sharp, 1.0, 1.0), (Corners::Cut, 0.0, 0.0)] {
            let at = drawn(&bent, Line { corners, ..Line::default() });
            assert_eq!((at(25, 25), at(27, 26)), (out, mid), "{corners:?}");
        }
        // One that is too sharp is cut off.
        let spike = [vec2(20.0, 40.0), vec2(120.0, 50.0), vec2(20.0, 60.0)];
        let at = drawn(&spike, Line { corners: Corners::Sharp, ..Line::default() });
        assert_eq!((at(118, 50), at(128, 50)), (1.0, 0.0));
        // Dots.
        let at = drawn(&[vec2(20.0, 50.0), vec2(180.0, 50.0)], Line { dash: Dash::new(&[0.0, 2.0]), ..Line::default() });
        assert_eq!((at(20, 50), at(30, 50), at(40, 50), at(23, 47)), (1.0, 0.0, 1.0, at(17, 47)));
    }
}
