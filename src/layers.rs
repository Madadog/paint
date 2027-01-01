//! Working on several rows of the layer list at once: picking them, moving
//! them to another place in it, and what else can be done to all of them.

use crate::composite::{self, Source};
use crate::document::{DocState, Document, Group, Layer, MAX_DEPTH};
use crate::tilemap::Reframe;
use crate::tiles::TileLayer;
use crate::vector::Affine;
use eframe::egui::vec2;
use rayon::prelude::*;
use std::sync::Arc;

/// Rows picked beside the active one, by the ids of their layers. They stay
/// picked only for as long as the same row is the active one: whatever turns
/// to another row, lets go of the rest.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Picks {
    active: u64,
    ids: Vec<u64>,
}

/// A place in the layer list: in front of which row, counted from the
/// bottom, and inside how many groups.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub at: usize,
    pub depth: u8,
}

/// The colours a row can be known by, as they are in Photoshop, from 1.
pub const LABELS: [(&str, [u8; 3]); 7] = [
    ("Red", [214, 76, 70]),
    ("Orange", [226, 140, 58]),
    ("Yellow", [218, 190, 62]),
    ("Green", [104, 172, 84]),
    ("Blue", [76, 132, 214]),
    ("Violet", [152, 100, 200]),
    ("Grey", [140, 140, 140]),
];

impl DocState {
    /// Whether a row is locked, by itself or with a group it is in.
    pub fn locked_at(&self, index: usize) -> bool {
        self.layers[index].locked || self.parent(index).is_some_and(|p| self.locked_at(p))
    }
}

impl Document {
    /// Whether the active row is locked.
    pub fn locked(&self) -> bool {
        self.state.locked_at(self.top())
    }

    pub fn layer_locked(&self, id: u64) -> bool {
        self.state.layers.iter().position(|l| l.id == id).is_some_and(|i| self.state.locked_at(i))
    }

    /// Whether any row that is picked, or that is in one, is locked.
    pub fn picks_locked(&self) -> bool {
        self.picked_rows().into_iter().any(|r| (self.state.unit_start(r)..=r).any(|i| self.state.locked_at(i)))
    }

    /// Lock the picked rows, or unlock them if the active one is.
    pub fn toggle_lock(&mut self) {
        let lock = !self.active_layer().locked;
        self.checkpoint(if lock { "Lock layer" } else { "Unlock layer" });
        self.for_picked(|l| l.locked = lock);
    }

    /// Give the picked rows a colour to know them by.
    pub fn set_label(&mut self, label: u8) {
        self.checkpoint("Layer colour label");
        self.for_picked(|l| l.label = label);
    }

    fn top(&self) -> usize {
        self.state.active.min(self.state.layers.len() - 1)
    }

    pub fn is_picked(&self, index: usize) -> bool {
        let id = self.state.layers[index].id;
        index == self.top() || (self.picks.active == self.active_layer().id && self.picks.ids.contains(&id))
    }

    /// The rows that are picked, from the bottom up, the active one among
    /// them. What is inside a picked group goes with the group and is not
    /// named itself.
    pub fn picked_rows(&self) -> Vec<usize> {
        let mut rows: Vec<usize> = (0..self.state.layers.len()).filter(|&i| self.is_picked(i)).collect();
        let all = rows.clone();
        rows.retain(|&i| {
            let mut round = self.state.parent(i);
            while let Some(p) = round {
                if all.contains(&p) {
                    return false;
                }
                round = self.state.parent(p);
            }
            true
        });
        rows
    }

    /// Whether more than one row is picked.
    pub fn several(&self) -> bool {
        self.picked_rows().len() > 1
    }

    /// Make a row the active one, and the only one picked.
    pub fn pick(&mut self, index: usize) {
        self.state.active = index;
        self.edit_mask = false;
        self.picks = Picks::default();
    }

    fn pick_also(&mut self, active: usize, mut ids: Vec<u64>) {
        let id = self.state.layers[active].id;
        ids.push(id);
        self.state.active = active;
        self.edit_mask = false;
        self.picks = Picks { active: id, ids };
    }

    fn picked_ids(&self) -> Vec<u64> {
        (0..self.state.layers.len()).filter(|&i| self.is_picked(i)).map(|i| self.state.layers[i].id).collect()
    }

    /// Pick a row beside those that are, or let go of it if it is one.
    pub fn pick_toggle(&mut self, index: usize) {
        let mut ids = self.picked_ids();
        if !self.is_picked(index) {
            return self.pick_also(index, ids);
        }
        let id = self.state.layers[index].id;
        ids.retain(|i| *i != id);
        // Something stays picked.
        let Some(last) = self.state.layers.iter().rposition(|l| ids.contains(&l.id)) else { return };
        let active = if index == self.top() { last } else { self.top() };
        self.pick_also(active, ids);
    }

    /// Pick every row from the active one to this one.
    pub fn pick_range(&mut self, index: usize) {
        let from = self.top();
        let ids = self.state.layers[from.min(index)..=from.max(index)].iter().map(|l| l.id).collect();
        self.pick_also(from, ids);
    }

    /// Take the picked rows out of the list, with all they hold, bottom
    /// first and as if they were in no group. Says what is left, and how
    /// many of that come before `at`.
    fn split(&self, rows: &[usize], at: usize) -> (Vec<Layer>, Vec<Layer>, usize) {
        let state = &self.state;
        let (mut taken, mut left, mut before) = (Vec::new(), Vec::new(), 0);
        for (i, layer) in state.layers.iter().enumerate() {
            match rows.iter().find(|&&r| (state.unit_start(r)..=r).contains(&i)) {
                Some(&r) => taken.push(Layer { depth: layer.depth - state.layers[r].depth, ..layer.clone() }),
                None => {
                    before += (i < at) as usize;
                    left.push(layer.clone());
                }
            }
        }
        (taken, left, before)
    }

    /// Put the picked rows, with all they hold, somewhere else in the list.
    /// False, and no undo step, if they cannot go there or are there now.
    pub fn move_rows(&mut self, place: Place) -> bool {
        let rows = self.picked_rows();
        // Not into themselves.
        if rows.iter().any(|&r| self.state.unit_start(r) < place.at && place.at <= r) {
            return false;
        }
        let (mut taken, mut layers, at) = self.split(&rows, place.at);
        if taken.iter().any(|l| l.depth + place.depth + l.group.is_some() as u8 > MAX_DEPTH) {
            return false;
        }
        for layer in &mut taken {
            layer.depth += place.depth;
        }
        layers.splice(at..at, taken);
        let order = |layers: &[Layer]| layers.iter().map(|l| (l.id, l.depth)).collect::<Vec<_>>();
        if order(&layers) == order(&self.state.layers) {
            return false;
        }
        self.checkpoint(if rows.len() > 1 { "Reorder layers" } else { "Reorder layer" });
        self.set_rows(layers);
        true
    }

    /// Put up another list of rows. The active one stays so if it is there.
    fn set_rows(&mut self, layers: Vec<Layer>) {
        let id = self.active_layer().id;
        self.state.layers = layers;
        self.state.active = self.state.layers.iter().position(|l| l.id == id).unwrap_or(0);
        self.state.tidy();
        // The active row is not to vanish in a folded group.
        let mut round = self.state.parent(self.state.active);
        while let Some(p) = round {
            if let Some(group) = &mut self.state.layers[p].group {
                group.folded = false;
            }
            round = self.state.parent(p);
        }
        self.damage_all();
    }

    /// Copy each of the picked rows, right above itself. The copies are
    /// picked then.
    pub(crate) fn duplicate_rows(&mut self) {
        let rows = self.picked_rows();
        self.checkpoint("Duplicate layers");
        let (mut ids, mut active) = (Vec::new(), 0);
        for &row in rows.iter().rev() {
            let start = self.state.unit_start(row);
            let mut copies = self.state.layers[start..=row].to_vec();
            for copy in &mut copies {
                copy.id = self.next_layer_id;
                self.next_layer_id += 1;
            }
            let last = copies.last_mut().unwrap();
            last.name = format!("{} copy", last.name);
            ids.push(last.id);
            if row == self.state.active {
                active = last.id;
            }
            self.state.layers.splice(row + 1..row + 1, copies);
        }
        let at = self.state.layers.iter().position(|l| l.id == active).unwrap_or(0);
        self.pick_also(at, ids);
        self.damage_all();
    }

    /// Whether there is a row that is not picked, nor in a picked group.
    pub(crate) fn can_delete_rows(&self) -> bool {
        let gone: usize = self.picked_rows().iter().map(|&r| r - self.state.unit_start(r) + 1).sum();
        gone < self.state.layers.len() && !self.picks_locked()
    }

    pub(crate) fn delete_rows(&mut self) {
        if !self.can_delete_rows() {
            return;
        }
        let rows = self.picked_rows();
        self.checkpoint("Delete layers");
        let (_, layers, at) = self.split(&rows, rows[0]);
        self.state.layers = layers;
        self.pick(at.saturating_sub(1));
        self.state.tidy();
        self.damage_all();
    }

    /// Put the picked rows in one new group, where the uppermost of them is.
    pub(crate) fn group_rows(&mut self) -> bool {
        let rows = self.picked_rows();
        let top = rows[rows.len() - 1];
        let depth = self.state.layers[top].depth;
        let (mut taken, mut layers, at) = self.split(&rows, top + 1);
        if taken.iter().any(|l| l.depth + depth + 1 + l.group.is_some() as u8 > MAX_DEPTH) {
            return false;
        }
        self.checkpoint("Group layers");
        let mut group = self.fresh_layer(self.free_name("Group"));
        (group.group, group.depth) = (Some(Group::default()), depth);
        for layer in &mut taken {
            layer.depth += depth + 1;
        }
        let id = group.id;
        taken.push(group);
        layers.splice(at..at, taken);
        self.set_rows(layers);
        let at = self.state.layers.iter().position(|l| l.id == id).unwrap_or(0);
        self.pick(at);
        true
    }

    /// Make one layer of the picked rows, where the uppermost of them is.
    /// It looks the way they do by themselves.
    pub(crate) fn merge_rows(&mut self) {
        let rows = self.picked_rows();
        let top = rows[rows.len() - 1];
        let (taken, mut layers, at) = self.split(&rows, top + 1);
        self.checkpoint("Merge layers");
        let still = if self.state.animated() { None } else { Some(taken.iter().all(|l| l.still)) };
        let (clip, count) = (taken[0].clip, taken.len());
        let alone = DocState { layers: taken, active: 0, ..self.state.clone() };
        let (pixels, cels) =
            alone.compose_frames(0..count, |st| composite::flatten_rows(Source { state: st, overlay: None }, 0, st.layers.len()));
        let mut layer = self.fresh_layer(self.state.layers[top].name.clone());
        (layer.depth, layer.clip) = (self.state.layers[top].depth, clip);
        layer.still = still.unwrap_or(cels.is_empty());
        (layer.pixels, layer.cels) = (pixels, cels);
        let id = layer.id;
        layers.insert(at, layer);
        self.set_rows(layers);
        let at = self.state.layers.iter().position(|l| l.id == id).unwrap_or(0);
        self.pick(at);
        self.keep_all_to_palette();
    }

    /// Change something about every picked row, as part of a step begun.
    pub fn for_picked(&mut self, f: impl Fn(&mut Layer)) {
        for row in self.picked_rows() {
            f(&mut self.state.layers[row]);
        }
        self.damage_all();
    }

    /// The picked rows and all they hold, as they are, for
    /// [`Self::shift_layers`].
    pub fn picked_layers(&self) -> Vec<(usize, Layer)> {
        let within = |r: usize| self.state.unit_start(r)..=r;
        self.picked_rows().into_iter().flat_map(within).map(|i| (i, self.state.layers[i].clone())).collect()
    }

    /// Have layers show what they did in `from`, but moved, as part of a
    /// step begun: paint, shapes, tiles and masks. `done` says that this is
    /// where they stay.
    pub fn shift_layers(&mut self, from: &[(usize, Layer)], dx: i32, dy: i32, done: bool) {
        let (w, h) = (self.state.width, self.state.height);
        let (space, sets) = (&self.state.space, &self.state.tilesets);
        let moved: Vec<(usize, Layer)> = from
            .par_iter()
            .map(|(index, layer)| {
                let mut layer = layer.clone();
                if let Some(mask) = &mut layer.mask {
                    mask.pixels = if done { shifted_mask(&mask.pixels, dx, dy) } else { mask.pixels.shifted(w, h, dx, dy) };
                }
                if let Some(vector) = &mut layer.vector {
                    Arc::make_mut(vector).transform(&Affine::translate(vec2(dx as f32, dy as f32)));
                    layer.pixels = vector.render(w, h, space);
                    return (*index, layer);
                }
                if let Some(map) = &layer.map
                    && let Some(set) = sets.iter().find(|s| s.id == map.tileset)
                    && let Some(map) = Reframe::Shift(dx, dy).map(map, set, [w, h], [w, h])
                {
                    layer.pixels = map.render(set, w, h);
                    layer.map = Some(Arc::new(map));
                    return (*index, layer);
                }
                layer.pixels = layer.pixels.shifted(w, h, dx, dy);
                (*index, layer)
            })
            .collect();
        for (index, layer) in moved {
            self.state.layers[index] = layer;
        }
        self.damage_all();
    }
}

/// A mask moved along with its layer: what comes in at the sides goes on as
/// the mask does at its edge.
fn shifted_mask(mask: &TileLayer, dx: i32, dy: i32) -> TileLayer {
    let (w, h) = (mask.width(), mask.height());
    mask.remapped(w, h, |x, y| ((x - dx).clamp(0, w - 1), (y - dy).clamp(0, h - 1)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;
    use crate::filters::Effect;
    use crate::tiles::IRect;

    /// Background, A, B, and a group G that holds C and D.
    fn doc() -> Document {
        let mut d = Document::new(1, "t", 64, 64, Some(Rgba::WHITE));
        d.state.layers[1].name = "A".to_owned();
        for name in ["B", "C"] {
            d.add_layer();
            d.active_layer_mut().name = name.to_owned();
        }
        d.group_layer();
        d.active_layer_mut().name = "C".to_owned();
        d.add_layer();
        d.active_layer_mut().name = "D".to_owned();
        d.state.layers[5].name = "G".to_owned();
        assert_eq!(list(&d), "Background A B  C  D G");
        d
    }

    /// The names from the bottom up, with a space for each group round one.
    fn list(d: &Document) -> String {
        let names: Vec<String> = d.state.layers.iter().map(|l| format!("{}{}", " ".repeat(l.depth as usize), l.name)).collect();
        names.join(" ")
    }

    #[test]
    fn rows_are_picked_and_let_go() {
        let mut d = doc();
        d.pick(1);
        assert!(!d.several());
        d.pick_toggle(2);
        assert_eq!((d.picked_rows(), d.state.active), (vec![1, 2], 2));
        d.pick_toggle(2);
        assert_eq!((d.picked_rows(), d.state.active), (vec![1], 1));
        d.pick_toggle(1);
        assert_eq!(d.picked_rows(), [1], "one always is");
        d.pick_range(5);
        assert_eq!((d.picked_rows(), d.state.active), (vec![1, 2, 5], 1), "what a picked group holds goes with it");
        // Turning to another row in any other way lets go of the rest.
        d.state.active = 0;
        assert_eq!(d.picked_rows(), [0]);
    }

    #[test]
    fn rows_move_with_all_they_hold() {
        let mut d = doc();
        // A and B to the top of the group.
        d.pick(1);
        d.pick_toggle(2);
        assert!(d.move_rows(Place { at: 5, depth: 1 }));
        assert_eq!(list(&d), "Background  C  D  A  B G");
        assert_eq!(d.picked_rows(), [3, 4]);
        d.undo();
        assert_eq!(list(&d), "Background A B  C  D G");
        // The group to the bottom.
        d.pick(5);
        assert!(!d.move_rows(Place { at: 4, depth: 1 }), "not into itself");
        assert!(!d.move_rows(Place { at: 6, depth: 0 }) && !d.move_rows(Place { at: 3, depth: 0 }), "it is there");
        assert!(d.move_rows(Place { at: 0, depth: 0 }));
        assert_eq!((list(&d).as_str(), d.state.active), (" C  D G Background A B", 2));
        // And into another group.
        d.pick(5);
        d.group_layer();
        d.pick(2);
        assert!(d.move_rows(Place { at: 5, depth: 1 }));
        assert_eq!(list(&d), "Background A   C   D  G  B Group 1");
        // Out again, keeping its place.
        d.pick(4);
        assert!(d.move_rows(Place { at: 2, depth: 0 }));
        assert_eq!(list(&d), "Background A  C  D G  B Group 1");
    }

    #[test]
    fn several_rows_are_copied_grouped_and_deleted() {
        let mut d = doc();
        d.pick(1);
        d.pick_toggle(5);
        d.duplicate_layer();
        assert_eq!(list(&d), "Background A A copy B  C  D G  C  D G copy");
        assert_eq!((d.picked_rows(), d.state.active), (vec![2, 9], 9));
        d.delete_layer();
        assert_eq!(list(&d), "Background A B  C  D G");
        d.pick(0);
        d.pick_toggle(2);
        assert!(d.group_layer());
        assert_eq!(list(&d), "A  Background  B Group 1  C  D G");
        assert_eq!(d.state.active, 3);
        d.undo();
        d.pick(0);
        d.pick_range(5);
        assert!(!d.can_delete_layer(), "something has to stay");
        d.for_picked(|l| l.visible = false);
        assert_eq!(d.state.layers.iter().filter(|l| l.visible).map(|l| l.name.as_str()).collect::<Vec<_>>(), ["C", "D"]);
    }

    #[test]
    fn several_rows_merge_into_what_they_look_like() {
        let mut d = doc();
        d.state.layers[1].pixels.fill_rect(IRect::new(0, 0, 32, 64), Rgba::BLACK.to_px());
        d.state.layers[3].pixels.fill_rect(IRect::new(0, 0, 64, 32), Rgba::rgb(1.0, 0.0, 0.0).to_px());
        d.pick(4);
        d.add_adjustment(Effect::Invert);
        // B, which is not among them, stays below.
        d.state.layers[2].pixels.fill_rect(IRect::new(0, 32, 64, 64), Rgba::rgb(0.0, 0.0, 1.0).to_px());
        d.pick(1);
        d.pick_toggle(6);
        d.merge_down();
        assert_eq!(list(&d), "Background B G");
        let (pixels, at) = (&d.active_layer().pixels, |x: i32, y: i32| d.active_layer().pixels.get_f(x, y));
        assert!(!pixels.is_blank());
        assert_eq!((at(5, 5), at(40, 5)), ([0.0, 1.0, 1.0, 1.0], [0.0, 1.0, 1.0, 1.0]));
        assert_eq!((at(5, 40), at(40, 40)), ([1.0, 1.0, 1.0, 1.0], [0.0; 4]));
    }

    #[test]
    fn layers_move_together_with_their_masks() {
        let mut d = doc();
        d.state.layers[3].pixels.fill_rect(IRect::new(0, 0, 10, 10), Rgba::BLACK.to_px());
        d.pick(3);
        d.add_mask();
        d.target_mut().fill(Rgba::BLACK.to_px());
        d.pick(5);
        d.checkpoint("Move");
        let from = d.picked_layers();
        assert_eq!(from.len(), 3);
        d.shift_layers(&from, 20, 5, true);
        assert_eq!(d.state.layers[3].pixels.content_bounds(), IRect::new(20, 5, 30, 15));
        assert_eq!(d.state.layers[3].mask.as_ref().unwrap().pixels.get(0, 0), Rgba::BLACK.to_px(), "no gap at the edge");
        d.undo();
        assert_eq!(d.state.layers[3].pixels.content_bounds(), IRect::new(0, 0, 10, 10));
    }

    #[test]
    fn a_locked_layer_keeps_its_picture() {
        let mut d = Document::new(1, "t", 20, 20, Some(crate::color::Rgba::WHITE));
        d.add_layer();
        d.fill_layer(crate::color::Rgba::BLACK);
        d.toggle_lock();
        let before = d.active_layer().pixels.clone();
        assert!(!d.paintable() && d.locked() && !d.can_delete_layer() && !d.can_merge_down());
        d.clear_layer();
        d.fill_layer(crate::color::Rgba::WHITE);
        assert!(!d.apply_effect(&crate::filters::Effect::Invert));
        d.delete_layer();
        assert!(d.active_layer().pixels.diff_rect(&before).is_empty());
        // A group that is locked locks what is in it, and can be told from it.
        d.toggle_lock();
        assert!(d.paintable() && d.group_layer());
        let inside = d.state.active;
        let group = d.state.parent(inside).unwrap();
        d.pick(group);
        d.toggle_lock();
        d.pick(inside);
        assert!(d.locked() && !d.active_layer().locked && !d.paintable());
    }

    #[test]
    fn nothing_gets_at_what_is_locked() {
        use crate::filters::Effect;
        use crate::routine::{Plain, Step};
        let mut d = Document::new(1, "t", 30, 30, Some(crate::color::Rgba::WHITE));
        d.add_layer();
        d.set_selection(Some(crate::selection::Selection::from_rect(30, 30, crate::tiles::IRect::new(5, 5, 20, 20))), "Select");
        d.fill_layer(crate::color::Rgba::BLACK);
        let looks = vec![crate::looks::Look::new(crate::looks::LookKind::Shadow)];
        d.set_style(crate::looks::Style { looks, ..Default::default() });
        d.add_mask();
        d.edit_mask = false;
        d.toggle_lock();
        let (rows, steps) = (d.state.layers.len(), d.steps_taken());
        assert!(d.cut().is_none() && !d.bake_style() && !d.apply_mask() && !d.rasterise_layer());
        assert!(!d.tiles_from_layer(8, 8, None) && !d.reduce_colours(&[crate::color::Rgba::WHITE], Default::default(), false));
        let plain = [Plain::DeleteLayer, Plain::MergeDown, Plain::Rasterise, Plain::ApplyMask, Plain::Clear].map(Step::Plain);
        for step in plain.into_iter().chain([Step::Fill([1.0; 4]), Step::Effect(Effect::Invert)]) {
            assert_eq!(step.play(&mut d), Err("the layer is locked"), "{}", step.name());
        }
        assert_eq!((d.state.layers.len(), d.steps_taken()), (rows, steps));
        // Nor does the layer above go into it.
        d.add_layer();
        d.merge_down();
        assert_eq!(d.state.layers.len(), rows + 1);
    }
}
