//! Work on several shapes at once: a frame round them all, moving them
//! together, lining them up, and keeping their order in the pile.

use super::{Affine, Frame, Kind, Object, Vector};
use eframe::egui::{Vec2, vec2};

/// How shapes are lined up with one another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Centre,
    Right,
    Top,
    Middle,
    Bottom,
    /// The same gap between each and the next, from left to right.
    SpreadAcross,
    /// The same, from top to bottom.
    SpreadDown,
}

impl Align {
    pub const ALL: [Align; 8] =
        [Align::Left, Align::Centre, Align::Right, Align::Top, Align::Middle, Align::Bottom, Align::SpreadAcross, Align::SpreadDown];

    pub fn name(self) -> &'static str {
        match self {
            Align::Left => "Left edges",
            Align::Centre => "Centres, across",
            Align::Right => "Right edges",
            Align::Top => "Top edges",
            Align::Middle => "Middles, up and down",
            Align::Bottom => "Bottom edges",
            Align::SpreadAcross => "Even gaps, across",
            Align::SpreadDown => "Even gaps, up and down",
        }
    }

    pub fn spreads(self) -> bool {
        matches!(self, Align::SpreadAcross | Align::SpreadDown)
    }
}

/// A box as left, top, right and bottom.
type Bounds = [f32; 4];

fn grown(a: Option<Bounds>, b: Bounds) -> Option<Bounds> {
    Some(a.map_or(b, |a| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]))
}

impl Vector {
    /// The upright box on the image round what an object's lines cover.
    pub fn bounds(&self, object: &Object) -> Option<Bounds> {
        self.lines(object).iter().flat_map(|(line, _)| line).fold(None, |b, p| grown(b, [p.x, p.y, p.x, p.y]))
    }

    /// The frame to take hold of some objects by: one's own, or an upright
    /// box round several. Texts that run along a path go where that goes,
    /// and do not count.
    pub fn frame_of(&self, ids: &[u64]) -> Option<Frame> {
        if let [one] = ids {
            return self.frame(self.get(*one)?);
        }
        let free = ids.iter().filter_map(|id| self.get(*id)).filter(|o| self.host(o).is_none());
        let own = free.filter_map(|o| self.bounds(o)).fold(None, grown)?;
        Some(Frame { own, matrix: Affine::IDENTITY })
    }

    /// Put some objects through a map of the image: the texts among them
    /// that run along a path go where the path goes.
    pub fn apply(&mut self, ids: &[u64], m: &Affine) {
        let hosted: Vec<u64> = self.objects.iter().filter(|o| self.host(o).is_some()).map(|o| o.id).collect();
        for o in self.objects.iter_mut().filter(|o| ids.contains(&o.id) && !hosted.contains(&o.id)) {
            o.matrix = o.matrix.then(m);
        }
    }

    /// The objects that lie wholly within a box on the image, lowest first.
    pub fn within(&self, a: Vec2, b: Vec2) -> Vec<u64> {
        let (min, max) = (a.min(b), a.max(b));
        let inside = |b: Bounds| b[0] >= min.x && b[1] >= min.y && b[2] <= max.x && b[3] <= max.y;
        self.objects.iter().filter(|o| self.bounds(o).is_some_and(inside)).map(|o| o.id).collect()
    }

    /// Move some objects one place up or down the pile, as they lie to one
    /// another. False if none of them could go further.
    pub fn reorder_all(&mut self, ids: &[u64], up: bool) -> bool {
        let n = self.objects.len();
        let mut moved = false;
        for k in 1..n {
            // From the end they move towards, so that none is in the way.
            let (at, to) = if up { (n - 1 - k, n - k) } else { (k, k - 1) };
            if ids.contains(&self.objects[at].id) && !ids.contains(&self.objects[to].id) {
                self.objects.swap(at, to);
                moved = true;
            }
        }
        moved
    }

    /// Another of each, on top of the rest. A text along a path that is
    /// copied too runs along the copy.
    pub fn duplicate_all(&mut self, ids: &[u64]) -> Vec<u64> {
        let old: Vec<u64> = self.objects.iter().map(|o| o.id).filter(|id| ids.contains(id)).collect();
        let new: Vec<u64> = old.iter().filter_map(|id| self.duplicate(*id)).collect();
        for id in &new {
            if let Some(along) = self.get_mut(*id).and_then(Object::text_mut).and_then(|t| t.along.as_mut())
                && let Some(i) = old.iter().position(|o| *o == along.path)
            {
                along.path = new[i];
            }
        }
        new
    }

    /// Line some objects up with each other, or one with the image, whose
    /// size is given.
    pub fn align(&mut self, ids: &[u64], how: Align, image: Vec2) {
        let mut boxes: Vec<(u64, Bounds)> = self
            .objects
            .iter()
            .filter(|o| ids.contains(&o.id) && self.host(o).is_none())
            .filter_map(|o| Some((o.id, self.bounds(o)?)))
            .collect();
        let whole = match &boxes[..] {
            [] => return,
            [_] => [0.0, 0.0, image.x, image.y],
            many => many.iter().map(|b| b.1).fold(None, grown).unwrap_or_default(),
        };
        // 0 is across and 1 is down; a box's near side is `i`, its far side `i + 2`.
        let i = match how {
            Align::Left | Align::Centre | Align::Right | Align::SpreadAcross => 0,
            _ => 1,
        };
        let mut moves: Vec<(u64, f32)> = Vec::new();
        if how.spreads() {
            boxes.sort_by(|a, b| (a.1[i] + a.1[i + 2]).total_cmp(&(b.1[i] + b.1[i + 2])));
            let filled: f32 = boxes.iter().map(|b| b.1[i + 2] - b.1[i]).sum();
            let gap = (whole[i + 2] - whole[i] - filled) / (boxes.len() as f32 - 1.0).max(1.0);
            let mut at = whole[i];
            for (id, b) in &boxes {
                // One alone is put in the middle.
                let to = if boxes.len() == 1 { at + gap * 0.5 } else { at };
                moves.push((*id, to - b[i]));
                at += b[i + 2] - b[i] + gap;
            }
        } else {
            for (id, b) in &boxes {
                let by = match how {
                    Align::Left | Align::Top => whole[i] - b[i],
                    Align::Right | Align::Bottom => whole[i + 2] - b[i + 2],
                    _ => (whole[i] + whole[i + 2] - b[i] - b[i + 2]) * 0.5,
                };
                moves.push((*id, by));
            }
        }
        for (id, by) in moves {
            self.apply(&[id], &Affine::translate(if i == 0 { vec2(by, 0.0) } else { vec2(0.0, by) }));
        }
    }

    /// Whether all of these are open paths, whose ends can be joined.
    pub fn are_open(&self, ids: &[u64]) -> bool {
        !ids.is_empty()
            && ids.iter().all(|id| self.get(*id).is_some_and(|o| matches!(&o.kind, Kind::Path(p) if !p.closed && p.nodes.len() > 1)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vector::{Along, Path, Style, TextObject};

    fn boxes(places: &[[f32; 4]]) -> Vector {
        let mut v = Vector::default();
        for b in places {
            v.add(Kind::Path(Path::rect(vec2(b[0], b[1]), vec2(b[2], b[3]))), Style::default(), Affine::IDENTITY);
        }
        v
    }

    fn lefts(v: &Vector) -> Vec<f32> {
        v.objects.iter().map(|o| v.bounds(o).unwrap()[0]).collect()
    }

    #[test]
    fn several_are_framed_moved_and_lined_up() {
        let mut v = boxes(&[[0.0, 0.0, 10.0, 10.0], [20.0, 5.0, 50.0, 25.0], [90.0, 0.0, 100.0, 40.0]]);
        assert_eq!(v.frame_of(&[1, 2]).unwrap().own, [0.0, 0.0, 50.0, 25.0]);
        v.apply(&[1, 3], &Affine::translate(vec2(1.0, 0.0)));
        assert_eq!(lefts(&v), [1.0, 20.0, 91.0]);
        v.align(&[1, 2, 3], Align::SpreadAcross, vec2(200.0, 100.0));
        // 100 wide in all, 50 of it boxes: two gaps of 25.
        assert_eq!(lefts(&v), [1.0, 36.0, 91.0]);
        v.align(&[1, 2, 3], Align::Left, vec2(200.0, 100.0));
        assert_eq!(lefts(&v), [1.0; 3]);
        v.align(&[2], Align::Right, vec2(200.0, 100.0));
        assert_eq!(lefts(&v)[1], 170.0);
        assert_eq!(v.within(vec2(300.0, 300.0), vec2(160.0, 0.0)), [2]);
    }

    #[test]
    fn the_pile_keeps_its_order() {
        let mut v = boxes(&[[0.0, 0.0, 1.0, 1.0]; 5]);
        let order = |v: &Vector| v.objects.iter().map(|o| o.id).collect::<Vec<_>>();
        assert!(v.reorder_all(&[1, 2, 4], true));
        assert_eq!(order(&v), [3, 1, 2, 5, 4]);
        assert!(v.reorder_all(&[1, 2, 4], true));
        assert_eq!(order(&v), [3, 5, 1, 2, 4]);
        assert!(!v.reorder_all(&[1, 2, 4], true));
        assert!(v.reorder_all(&[5, 1], false));
        assert_eq!(order(&v), [5, 1, 3, 2, 4]);
    }

    #[test]
    fn a_text_on_a_path_follows_the_copy_of_its_path() {
        let mut v = boxes(&[[0.0, 0.0, 100.0, 50.0]]);
        let mut text = TextObject::new("round", Default::default());
        text.along = Some(Along { path: 1, offset: 0.0 });
        v.add(Kind::Text(text), Style::default(), Affine::IDENTITY);
        let new = v.duplicate_all(&[2, 1]);
        assert_eq!(new, [3, 4]);
        assert_eq!(v.get(4).unwrap().text().unwrap().along.unwrap().path, 3);
        let before = v.get(4).unwrap().matrix;
        v.apply(&new, &Affine::translate(vec2(5.0, 5.0)));
        assert_eq!(v.get(4).unwrap().matrix, before, "it goes where its path goes");
    }
}
