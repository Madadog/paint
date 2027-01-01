//! Work on several shapes at once: a frame round them all, moving them
//! together, lining them up, keeping their order in the pile, groups of
//! them, and taking them from one image to another.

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

    // ------------------------------------------------------------- groups

    /// All that is picked with an object: its outermost group, or itself.
    pub fn company(&self, id: u64) -> Vec<u64> {
        let Some(group) = self.get(id).and_then(|o| o.groups.first().copied()) else { return vec![id] };
        self.objects.iter().filter(|o| o.groups.first() == Some(&group)).map(|o| o.id).collect()
    }

    /// The groups that some objects are in together and that hold others
    /// besides: what is done to them is done within the innermost of those.
    fn around(&self, ids: &[u64]) -> Vec<u64> {
        let mut picked = self.objects.iter().filter(|o| ids.contains(&o.id));
        let mut common = picked.next().map_or(Vec::new(), |o| o.groups.clone());
        for o in picked {
            let same = common.iter().zip(&o.groups).take_while(|(a, b)| a == b).count();
            common.truncate(same);
        }
        while common.last().is_some_and(|g| self.is_whole(*g, ids)) {
            common.pop();
        }
        common
    }

    /// Whether all of a group is among these.
    fn is_whole(&self, group: u64, ids: &[u64]) -> bool {
        self.objects.iter().filter(|o| o.groups.contains(&group)).all(|o| ids.contains(&o.id))
    }

    fn new_group(&self) -> u64 {
        self.objects.iter().flat_map(|o| &o.groups).max().map_or(1, |g| g + 1)
    }

    /// Whether these can be made a group: there are several, and they are
    /// not one already.
    pub fn can_group(&self, ids: &[u64]) -> bool {
        let level = self.around(ids).len();
        let units: Vec<Option<u64>> = self.objects.iter().filter(|o| ids.contains(&o.id)).map(|o| o.groups.get(level).copied()).collect();
        units.len() > 1 && (units[0].is_none() || units.iter().any(|u| *u != units[0]))
    }

    /// Whether any of these is a group that can be undone.
    pub fn can_ungroup(&self, ids: &[u64]) -> bool {
        let level = self.around(ids).len();
        self.objects.iter().any(|o| ids.contains(&o.id) && o.groups.get(level).is_some_and(|g| self.is_whole(*g, ids)))
    }

    /// Make a group of some objects. Groups among them stay, as parts of
    /// it; one that is only partly among them is left by those that are.
    pub fn group(&mut self, ids: &[u64]) {
        if !self.can_group(ids) {
            return;
        }
        let (around, new) = (self.around(ids), self.new_group());
        let broken: Vec<u64> = {
            let mut all: Vec<u64> =
                self.objects.iter().filter(|o| ids.contains(&o.id)).flat_map(|o| o.groups[around.len()..].to_vec()).collect();
            all.retain(|g| !self.is_whole(*g, ids));
            all
        };
        for o in self.objects.iter_mut().filter(|o| ids.contains(&o.id)) {
            o.groups.retain(|g| !broken.contains(g));
            o.groups.insert(around.len(), new);
        }
        self.tidy_groups();
    }

    /// Undo the outermost of the groups these make up.
    pub fn ungroup(&mut self, ids: &[u64]) {
        let level = self.around(ids).len();
        let gone: Vec<u64> = self
            .objects
            .iter()
            .filter(|o| ids.contains(&o.id))
            .filter_map(|o| o.groups.get(level).copied())
            .filter(|g| self.is_whole(*g, ids))
            .collect();
        for o in &mut self.objects {
            o.groups.retain(|g| !gone.contains(g));
        }
    }

    /// Those of a group lie together where the topmost of them lies, and
    /// one alone is no group.
    pub fn tidy_groups(&mut self) {
        /// Those that are together at this depth, next to each other.
        fn gathered(objects: Vec<Object>, level: usize) -> Vec<Object> {
            let mut units: Vec<(Option<u64>, Vec<Object>)> = Vec::new();
            for o in objects {
                let group = o.groups.get(level).copied();
                let at = units.iter().position(|u| group.is_some() && u.0 == group);
                let mut unit = at.map_or((group, Vec::new()), |at| units.remove(at));
                unit.1.push(o);
                units.push(unit);
            }
            units.into_iter().flat_map(|(group, all)| if group.is_some() { gathered(all, level + 1) } else { all }).collect()
        }
        if self.objects.iter().all(|o| o.groups.is_empty()) {
            return;
        }
        let mut count = std::collections::HashMap::new();
        self.objects.iter().flat_map(|o| &o.groups).for_each(|g| *count.entry(*g).or_insert(0) += 1);
        // A group of the same ones as the one around it is that one.
        for o in &mut self.objects {
            o.groups.retain(|g| count[g] > 1);
            let all = std::mem::take(&mut o.groups);
            for g in all {
                if o.groups.last().is_none_or(|last| count[last] != count[&g]) {
                    o.groups.push(g);
                }
            }
        }
        self.objects = gathered(std::mem::take(&mut self.objects), 0);
    }

    /// Give groups that were copied whole names of their own; copies of
    /// part of a group are not in it.
    fn regroup(&mut self, copies: &[u64], whole: impl Fn(u64) -> bool) {
        let mut names = std::collections::HashMap::new();
        let mut next = self.new_group();
        for o in self.objects.iter_mut().filter(|o| copies.contains(&o.id)) {
            o.groups.retain(|g| whole(*g));
            for g in &mut o.groups {
                *g = *names.entry(*g).or_insert_with(|| {
                    next += 1;
                    next - 1
                });
            }
        }
    }

    // ---------------------------------------------- from image to image

    /// Some of the objects by themselves.
    pub fn only(&self, ids: &[u64]) -> Vector {
        let mut out = self.clone();
        for id in self.objects.iter().map(|o| o.id).filter(|id| !ids.contains(id)) {
            out.remove(id);
        }
        out.tidy_groups();
        out
    }

    /// Put the objects of another on top of these, through a map of the
    /// image. Says what they are known by here.
    pub fn take_in(&mut self, other: &Vector, map: &Affine) -> Vec<u64> {
        let first = self.next_id;
        let place = |id: u64| other.objects.iter().position(|o| o.id == id).map(|i| first + 1 + i as u64);
        for (i, o) in other.objects.iter().enumerate() {
            let mut o = Object { id: first + 1 + i as u64, ..o.clone() };
            // One along a path goes where the path goes.
            if other.host(&other.objects[i]).is_none() {
                o.matrix = o.matrix.then(map);
            }
            if let Some(text) = o.text_mut() {
                text.along = text.along.and_then(|a| Some(super::Along { path: place(a.path)?, ..a }));
            }
            self.objects.push(o);
        }
        self.next_id += other.objects.len() as u64;
        let ids: Vec<u64> = (first + 1..=self.next_id).collect();
        self.regroup(&ids, |_| true);
        ids
    }

    /// The objects that lie wholly within a box on the image, lowest first:
    /// a group only if all of it does.
    pub fn within(&self, a: Vec2, b: Vec2) -> Vec<u64> {
        let (min, max) = (a.min(b), a.max(b));
        let inside = |b: Bounds| b[0] >= min.x && b[1] >= min.y && b[2] <= max.x && b[3] <= max.y;
        let found: Vec<u64> = self.objects.iter().filter(|o| self.bounds(o).is_some_and(inside)).map(|o| o.id).collect();
        found.iter().copied().filter(|id| self.company(*id).iter().all(|o| found.contains(o))).collect()
    }

    /// Move some objects one place up or down the pile, as they lie to one
    /// another. Groups move as one and are passed as one; part of a group
    /// stays within it. False if none of them could go further.
    pub fn reorder_all(&mut self, ids: &[u64], up: bool) -> bool {
        let around = self.around(ids);
        let inside = |o: &Object| o.groups.starts_with(&around);
        let Some(start) = self.objects.iter().position(inside) else { return false };
        let count = self.objects[start..].iter().take_while(|o| inside(o)).count();
        let mut units: Vec<Vec<Object>> = Vec::new();
        for o in self.objects.splice(start..start + count, []) {
            let group = |o: &Object| o.groups.get(around.len()).copied();
            match units.last_mut().filter(|u| group(&o).is_some() && group(&u[0]) == group(&o)) {
                Some(unit) => unit.push(o),
                None => units.push(vec![o]),
            }
        }
        let picked = |unit: &[Object]| unit.iter().any(|o| ids.contains(&o.id));
        let n = units.len();
        let mut moved = false;
        for k in 1..n {
            // From the end they move towards, so that none is in the way.
            let (at, to) = if up { (n - 1 - k, n - k) } else { (k, k - 1) };
            if picked(&units[at]) && !picked(&units[to]) {
                units.swap(at, to);
                moved = true;
            }
        }
        self.objects.splice(start..start, units.into_iter().flatten());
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
        let broken: Vec<u64> = self
            .objects
            .iter()
            .flat_map(|o| o.groups.clone())
            .filter(|g| self.objects.iter().any(|o| o.groups.contains(g) && !old.contains(&o.id) && !new.contains(&o.id)))
            .collect();
        self.regroup(&new, |g| !broken.contains(&g));
        new
    }

    /// Line some objects up with each other, or one with the image, whose
    /// size is given.
    pub fn align(&mut self, ids: &[u64], how: Align, image: Vec2) {
        // A group is lined up as one.
        let level = self.around(ids).len();
        let mut boxes: Vec<(Vec<u64>, Bounds)> = Vec::new();
        let mut groups: Vec<Option<u64>> = Vec::new();
        for o in self.objects.iter().filter(|o| ids.contains(&o.id) && self.host(o).is_none()) {
            let Some(b) = self.bounds(o) else { continue };
            let group = o.groups.get(level).copied();
            match groups.iter().position(|g| group.is_some() && *g == group) {
                Some(i) => {
                    boxes[i].0.push(o.id);
                    boxes[i].1 = grown(Some(b), boxes[i].1).unwrap_or(b);
                }
                None => {
                    boxes.push((vec![o.id], b));
                    groups.push(group);
                }
            }
        }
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
        let mut moves: Vec<(Vec<u64>, f32)> = Vec::new();
        if how.spreads() {
            boxes.sort_by(|a, b| (a.1[i] + a.1[i + 2]).total_cmp(&(b.1[i] + b.1[i + 2])));
            let filled: f32 = boxes.iter().map(|b| b.1[i + 2] - b.1[i]).sum();
            let gap = (whole[i + 2] - whole[i] - filled) / (boxes.len() as f32 - 1.0).max(1.0);
            let mut at = whole[i];
            for (id, b) in &boxes {
                // One alone is put in the middle.
                let to = if boxes.len() == 1 { at + gap * 0.5 } else { at };
                moves.push((id.clone(), to - b[i]));
                at += b[i + 2] - b[i] + gap;
            }
        } else {
            for (id, b) in &boxes {
                let by = match how {
                    Align::Left | Align::Top => whole[i] - b[i],
                    Align::Right | Align::Bottom => whole[i + 2] - b[i + 2],
                    _ => (whole[i] + whole[i + 2] - b[i] - b[i + 2]) * 0.5,
                };
                moves.push((id.clone(), by));
            }
        }
        for (id, by) in moves {
            self.apply(&id, &Affine::translate(if i == 0 { vec2(by, 0.0) } else { vec2(0.0, by) }));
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

    #[test]
    fn groups_stay_together() {
        let order = |v: &Vector| v.objects.iter().map(|o| o.id).collect::<Vec<_>>();
        let mut v = boxes(&[[0.0, 0.0, 10.0, 10.0], [20.0, 0.0, 30.0, 10.0], [40.0, 0.0, 50.0, 10.0], [60.0, 0.0, 70.0, 10.0]]);
        v.group(&[1, 3]);
        // They lie where the topmost did.
        assert_eq!((order(&v), v.company(1), v.company(4)), (vec![2, 1, 3, 4], vec![1, 3], vec![4]));
        assert!(!v.can_group(&[1, 3]) && v.can_group(&[1, 3, 4]) && v.can_ungroup(&[1, 3]) && !v.can_ungroup(&[1]));
        // Others pass all of it at once, and its parts move within it.
        assert!(v.reorder_all(&[2], true));
        assert_eq!(order(&v), [1, 3, 2, 4]);
        assert!(v.reorder_all(&[1], true) && !v.reorder_all(&[1], true));
        assert_eq!(order(&v), [3, 1, 2, 4]);
        // It is lined up as one, and picked by a box only if all of it is in.
        v.align(&[1, 3, 4], Align::Right, vec2(100.0, 100.0));
        assert_eq!([1, 3, 4].map(|id| v.bounds(v.get(id).unwrap()).unwrap()[0]), [20.0, 60.0, 60.0]);
        assert_eq!(v.within(vec2(0.0, 0.0), vec2(35.0, 20.0)), [2]);
        // Groups in groups, and a copy that is a group of its own.
        v.group(&[1, 3, 4]);
        assert_eq!((v.company(4).len(), v.get(1).unwrap().groups.len(), v.get(4).unwrap().groups.len()), (3, 2, 1));
        let copies = v.duplicate_all(&[1, 3, 4]);
        assert_eq!(v.company(copies[0]), copies);
        assert_ne!(v.get(copies[0]).unwrap().groups, v.get(3).unwrap().groups);
        v.ungroup(&copies);
        assert_eq!(copies.iter().map(|id| v.company(*id).len()).collect::<Vec<_>>(), [2, 2, 1]);
        // What is left alone is no group.
        v.remove(copies[0]);
        v.tidy_groups();
        assert_eq!(v.company(copies[1]), [copies[1]]);
    }

    #[test]
    fn shapes_go_to_another_image() {
        let mut v = boxes(&[[0.0, 0.0, 100.0, 50.0], [5.0, 5.0, 10.0, 10.0]]);
        let mut text = TextObject::new("round", Default::default());
        text.along = Some(Along { path: 1, offset: 3.0 });
        v.add(Kind::Text(text), Style::default(), Affine::IDENTITY);
        v.group(&[1, 3]);
        let mut other = boxes(&[[0.0, 0.0, 1.0, 1.0]; 2]);
        let new = other.take_in(&v.only(&[1, 3]), &Affine::translate(vec2(7.0, 0.0)));
        assert_eq!((new.clone(), other.company(new[0])), (vec![3, 4], vec![3, 4]));
        assert_eq!(other.get(4).unwrap().text().unwrap().along.unwrap().path, 3);
        assert_eq!(other.bounds(other.get(3).unwrap()).unwrap()[0], 7.0);
        // Without its path it stands straight.
        assert!(v.only(&[3]).objects[0].text().unwrap().along.is_none());
    }
}
