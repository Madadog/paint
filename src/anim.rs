//! Frames: the same stack of layers, with other paint on them.
//!
//! An image is one frame until it is given more. Then every layer has a
//! [`Cel`] for each frame, holding its paint there; everything else about
//! the layer (its place, mask, opacity, blending) is the same in all of
//! them. A layer can also stay *still*: one picture for every frame, like a
//! background. Cels can be linked, so that several frames show one picture
//! and painting on it in any of them paints it in all.
//!
//! The current frame's paint is in the layers themselves, where every other
//! part of the program finds it. Its cel is out of date until the frame is
//! left, when [`Layer::store`] puts the paint back.

use crate::composite::{self, Source};
use crate::document::{DocState, Document, Layer};
use crate::tilemap::Tilemap;
use crate::tiles::TileLayer;
use crate::vector::Vector;
use std::ops::RangeInclusive;
use std::sync::Arc;

/// How long a frame can be shown for, in milliseconds.
pub const DURATIONS: RangeInclusive<u32> = 10..=60_000;

/// The most frames an image can have.
pub const MAX_FRAMES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    /// How long it is shown for, in milliseconds.
    pub duration: u32,
}

impl Default for Frame {
    fn default() -> Self {
        Self { duration: 100 }
    }
}

/// The order a stretch of frames is played in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    #[default]
    Forward,
    Reverse,
    /// There and back again.
    PingPong,
}

impl Direction {
    pub const ALL: [Direction; 3] = [Direction::Forward, Direction::Reverse, Direction::PingPong];

    pub fn name(self) -> &'static str {
        match self {
            Direction::Forward => "Forward",
            Direction::Reverse => "Backward",
            Direction::PingPong => "Back and forth",
        }
    }

    /// Every frame of one round, in the order they are shown.
    pub fn order(self, first: usize, last: usize) -> Vec<usize> {
        match self {
            Direction::Forward => (first..=last).collect(),
            Direction::Reverse => (first..=last).rev().collect(),
            // The ends are shown once to a round.
            Direction::PingPong => (first..=last).chain((first + 1..last).rev()).collect(),
        }
    }
}

/// A stretch of frames with a name: a walk, a jump.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Tag {
    pub name: String,
    pub from: usize,
    pub to: usize,
    #[serde(default)]
    pub direction: Direction,
}

/// A layer's paint in one frame, and what it is made from if the layer is
/// one of shapes or tiles.
#[derive(Clone)]
pub struct Cel {
    /// Cels of a layer with the same number are one picture.
    pub link: u32,
    pub pixels: TileLayer,
    pub vector: Option<Arc<Vector>>,
    pub map: Option<Arc<Tilemap>>,
}

impl Layer {
    /// The current frame's paint as a cel.
    fn current(&self, frame: usize) -> Cel {
        Cel {
            link: self.cels.get(frame).map_or(0, |c| c.link),
            pixels: self.pixels.clone(),
            vector: self.vector.clone(),
            map: self.map.clone(),
        }
    }

    fn put(&mut self, cel: Cel) {
        self.pixels = cel.pixels;
        self.vector = cel.vector;
        self.map = cel.map;
    }

    /// Put the current frame's paint into its cel, and those linked to it.
    pub fn store(&mut self, frame: usize) {
        let current = self.current(frame);
        for cel in self.cels.iter_mut().filter(|c| c.link == current.link) {
            *cel = current.clone();
        }
    }

    /// Change the layer's paint in every frame, the current one first.
    /// Linked cels are changed together, once.
    pub fn each_cel(&mut self, frame: usize, mut f: impl FnMut(&mut Cel)) {
        let mut current = self.current(frame);
        f(&mut current);
        let mut done = vec![current.clone()];
        for cel in &mut self.cels {
            match done.iter().find(|d| d.link == cel.link) {
                Some(d) => *cel = d.clone(),
                None => {
                    f(cel);
                    done.push(cel.clone());
                }
            }
        }
        self.put(current);
    }

    /// Look at the layer's paint in every frame, once for linked cels.
    pub fn for_each_cel(&self, frame: usize, mut f: impl FnMut(&Cel)) {
        let current = self.current(frame);
        f(&current);
        let mut seen = vec![current.link];
        for cel in &self.cels {
            if !seen.contains(&cel.link) {
                seen.push(cel.link);
                f(cel);
            }
        }
    }

    /// Look at every map the layer is made from.
    pub fn each_map(&self, frame: usize, mut f: impl FnMut(&Tilemap)) {
        if self.map.is_some() {
            self.for_each_cel(frame, |cel| cel.map.iter().for_each(|m| f(m)));
        }
    }

    fn free_link(&self) -> u32 {
        self.cels.iter().map(|c| c.link + 1).max().unwrap_or(1)
    }

    /// A cel with nothing on it, of the kind the layer has.
    fn empty_cel(&self, link: u32) -> Cel {
        Cel {
            link,
            pixels: TileLayer::new(self.pixels.width(), self.pixels.height()),
            vector: self.vector.as_ref().map(|_| Arc::default()),
            map: self.map.as_ref().map(|m| Arc::new(Tilemap { cells: vec![Default::default(); m.cells.len()], ..(**m).clone() })),
        }
    }

    /// The picture the layer shows in a frame.
    pub fn cel_pixels(&self, frame: usize, current: usize) -> &TileLayer {
        match (self.cels.get(frame), self.cels.get(current)) {
            (Some(cel), Some(now)) if cel.link != now.link => &cel.pixels,
            _ => &self.pixels,
        }
    }

    /// Which picture of the layer's a frame shows: the same number for the
    /// same picture.
    pub fn link(&self, frame: usize) -> u32 {
        self.cels.get(frame).map_or(0, |c| c.link)
    }
}

impl DocState {
    pub fn animated(&self) -> bool {
        self.frames.len() > 1
    }

    /// Whether the image has what only pixel art has: frames, tiles, or a
    /// palette it keeps to.
    pub fn is_pixel_art(&self) -> bool {
        self.animated() || self.indexed.is_some() || !self.tilesets.is_empty()
    }

    /// Whether a flat picture would leave something of the image out.
    pub fn needs_layers(&self) -> bool {
        self.layers.len() > 1 || self.animated() || !self.sounds.is_empty() || self.layers.iter().any(|l| l.map.is_some())
    }

    /// Whether a layer has paint of its own in every frame.
    fn wants_cels(&self, layer: &Layer) -> bool {
        self.animated() && !layer.still && layer.has_paint()
    }

    /// Give every layer the cels it should have. A layer that had none is
    /// new, or was still: its paint is the current frame's alone.
    pub fn fit_cels(&mut self) {
        let count = self.frames.len();
        self.frame = self.frame.min(count - 1);
        for i in 0..self.layers.len() {
            let wants = self.wants_cels(&self.layers[i]);
            let layer = &mut self.layers[i];
            if !wants {
                layer.cels.clear();
            } else if layer.cels.len() != count {
                layer.cels = (0..count).map(|n| layer.empty_cel(n as u32 + 1)).collect();
                layer.store(self.frame);
            }
        }
    }

    /// Put in a frame after `now`: a copy of it or one with nothing on it.
    /// The cels have to be up to date. Gives its place.
    fn insert_frame(&mut self, now: usize, copy: bool) -> usize {
        let at = now + 1;
        self.frames.insert(at, self.frames[now]);
        self.shift_tags(at, 1);
        for i in 0..self.layers.len() {
            let wants = self.wants_cels(&self.layers[i]);
            let layer = &mut self.layers[i];
            if !wants {
                continue;
            }
            if layer.cels.is_empty() {
                let mut only = layer.current(now);
                only.link = 1;
                layer.cels.push(only);
            }
            let link = layer.free_link();
            let cel = if copy { Cel { link, ..layer.cels[now].clone() } } else { layer.empty_cel(link) };
            layer.cels.insert(at, cel);
        }
        at
    }

    /// Put another frame's paint in the layers.
    pub fn show_frame(&mut self, frame: usize) {
        let (old, new) = (self.frame, frame.min(self.frames.len() - 1));
        if old == new {
            return;
        }
        for layer in &mut self.layers {
            layer.store(old);
            if let Some(cel) = layer.cels.get(new).cloned() {
                layer.put(cel);
            }
        }
        self.frame = new;
    }

    /// The image as it is in some frame.
    pub fn at_frame(&self, frame: usize) -> DocState {
        let mut state = self.clone();
        state.show_frame(frame);
        state
    }

    /// Which pictures some layers show in a frame.
    fn links(&self, rows: &std::ops::Range<usize>, frame: usize) -> Vec<u32> {
        self.layers[rows.clone()].iter().map(|l| l.link(frame)).collect()
    }

    /// Make one picture of some rows of the layer list for every frame:
    /// the paint and the cels of a layer that can take their place. Frames
    /// in which the rows show the same pictures come out linked.
    pub fn compose_frames(&self, rows: std::ops::Range<usize>, f: impl Fn(&DocState) -> TileLayer) -> (TileLayer, Vec<Cel>) {
        if self.layers[rows.clone()].iter().all(|l| l.cels.is_empty()) {
            return (f(self), Vec::new());
        }
        let mut made: Vec<(Vec<u32>, TileLayer)> = Vec::new();
        let mut cels = Vec::new();
        for n in 0..self.frames.len() {
            let key = self.links(&rows, n);
            let at = made.iter().position(|(k, _)| *k == key).unwrap_or_else(|| {
                made.push((key, f(&self.at_frame(n))));
                made.len() - 1
            });
            cels.push(Cel { link: at as u32 + 1, pixels: made[at].1.clone(), vector: None, map: None });
        }
        (cels[self.frame].pixels.clone(), cels)
    }

    /// The whole image flattened, a picture for each frame. Frames that
    /// look the same share one.
    pub fn flat_frames(&self) -> Vec<Arc<TileLayer>> {
        let rows = 0..self.layers.len();
        let mut made: Vec<(Vec<u32>, Arc<TileLayer>)> = Vec::new();
        (0..self.frames.len())
            .map(|n| {
                let key = self.links(&rows, n);
                if let Some((_, done)) = made.iter().find(|(k, _)| *k == key) {
                    return done.clone();
                }
                let state = self.at_frame(n);
                let flat = Arc::new(composite::flatten_to_layer(Source { state: &state, overlay: None }));
                made.push((key, flat.clone()));
                flat
            })
            .collect()
    }

    /// The frames one round of playing goes through: a tag's, or all.
    pub fn play_order(&self, tag: Option<usize>) -> Vec<usize> {
        let last = self.frames.len() - 1;
        match tag.and_then(|t| self.tags.get(t)) {
            Some(tag) => tag.direction.order(tag.from.min(last), tag.to.min(last)),
            None => Direction::Forward.order(0, last),
        }
    }

    /// Keep the tags on their frames when those in `gone` are taken out and
    /// `new` are put in at `at`.
    fn shift_tags(&mut self, at: usize, new: usize) {
        for tag in &mut self.tags {
            // A frame put in inside a tag, or straight after its first
            // ones, is part of it.
            if tag.from >= at {
                tag.from += new;
                tag.to += new;
            } else if tag.to + 1 >= at {
                tag.to += new;
            }
        }
        for sound in self.sounds.iter_mut().filter(|s| s.from >= at) {
            sound.from += new;
        }
    }
}

impl Document {
    /// Turn to another frame. This is not a step that can be undone.
    /// False if it is the one showing.
    pub fn go_to_frame(&mut self, frame: usize) -> bool {
        if frame == self.state.frame || frame >= self.state.frames.len() {
            return false;
        }
        self.cancel_stroke();
        let before = self.state.clone();
        self.dry();
        self.state.show_frame(frame);
        self.damage_between(&before);
        self.touched();
        true
    }

    /// A step that changes frames: `change` works on a state whose cels
    /// are all up to date, and says which frame to show.
    fn frame_step(&mut self, label: &str, change: impl FnOnce(&mut DocState) -> usize) {
        self.checkpoint(label);
        let before = self.state.clone();
        let state = &mut self.state;
        for layer in &mut state.layers {
            layer.store(state.frame);
        }
        let show = change(state).min(state.frames.len() - 1);
        state.frame = show;
        for layer in &mut state.layers {
            if let Some(cel) = layer.cels.get(show).cloned() {
                layer.put(cel);
            }
        }
        state.fit_cels();
        self.damage_between(&before);
    }

    /// Put in a frame after the current one and turn to it: a copy of the
    /// current one, or one with nothing on it but the layers that are still.
    pub fn add_frame(&mut self, copy: bool) -> bool {
        if self.state.frames.len() >= MAX_FRAMES {
            return false;
        }
        self.frame_step(if copy { "New frame" } else { "New empty frame" }, |state| state.insert_frame(state.frame, copy));
        true
    }

    /// Put frames with nothing on them at the end, as long as the last one.
    pub fn add_empty_frames(&mut self, count: usize) -> bool {
        let count = count.min(MAX_FRAMES - self.state.frames.len());
        if count == 0 {
            return false;
        }
        self.frame_step("Add frames", |state| {
            for _ in 0..count {
                state.insert_frame(state.frames.len() - 1, false);
            }
            state.frame
        });
        true
    }

    /// Put pictures on the active layer, one to a frame, each shown for so
    /// many milliseconds. They go in after the current frame, or start on
    /// it if the layer is empty there. Says how many found room.
    pub fn add_pictures(&mut self, mut pictures: Vec<(TileLayer, u32)>) -> usize {
        let layer = self.active_layer();
        if !layer.has_paint() || layer.still || layer.vector.is_some() || layer.map.is_some() {
            return 0;
        }
        let here = layer.pixels.is_blank();
        pictures.truncate(MAX_FRAMES - self.state.frames.len() + here as usize);
        if pictures.is_empty() {
            return 0;
        }
        let count = pictures.len();
        self.frame_step("Images as frames", |state| {
            let (active, first) = (state.active, state.frame);
            let mut at = first;
            for (n, (picture, duration)) in pictures.into_iter().enumerate() {
                if n > 0 || !here {
                    at = state.insert_frame(at, false);
                }
                state.frames[at].duration = duration.clamp(*DURATIONS.start(), *DURATIONS.end());
                let layer = &mut state.layers[active];
                match layer.cels.get(at).map(|c| c.link) {
                    Some(link) => layer.cels.iter_mut().filter(|c| c.link == link).for_each(|c| c.pixels = picture.clone()),
                    None => layer.pixels = picture,
                }
            }
            if here { first } else { first + 1 }
        });
        count
    }

    /// Take frames out. The last one left cannot go.
    pub fn delete_frames(&mut self, range: RangeInclusive<usize>) -> bool {
        let (from, to) = (*range.start(), (*range.end()).min(self.state.frames.len() - 1));
        if from > to || to - from + 1 >= self.state.frames.len() {
            return false;
        }
        self.frame_step(if from == to { "Delete frame" } else { "Delete frames" }, |state| {
            state.frames.drain(from..=to);
            for layer in state.layers.iter_mut().filter(|l| !l.cels.is_empty()) {
                layer.cels.drain(from..=to);
            }
            // A tag goes with the last of its frames.
            state.tags.retain(|t| t.from < from || t.to > to);
            for tag in &mut state.tags {
                let place = |n: usize| if n > to { n - (to - from + 1) } else { n.min(from) };
                (tag.from, tag.to) = (place(tag.from), if (from..=to).contains(&tag.to) { from - 1 } else { place(tag.to) });
            }
            let last = state.frames.len() - 1;
            for sound in &mut state.sounds {
                let n = sound.from;
                sound.from = if n > to { n - (to - from + 1) } else { n.min(from) }.min(last);
            }
            let now = state.frame;
            if now > to { now - (to - from + 1) } else { now.min(from) }
        });
        true
    }

    /// Put the frames in another order: `order` lists where each comes from.
    fn reorder_frames(&mut self, label: &str, order: &[usize]) {
        self.frame_step(label, |state| {
            state.frames = order.iter().map(|&n| state.frames[n]).collect();
            for layer in state.layers.iter_mut().filter(|l| !l.cels.is_empty()) {
                layer.cels = order.iter().map(|&n| layer.cels[n].clone()).collect();
            }
            order.iter().position(|&n| n == state.frame).unwrap_or(0)
        });
    }

    /// Move frames so that the first of them ends up at `to`.
    pub fn move_frames(&mut self, range: RangeInclusive<usize>, to: usize) -> bool {
        let count = self.state.frames.len();
        let (from, end) = (*range.start(), *range.end());
        if from > end || end >= count {
            return false;
        }
        let to = to.min(count - (end - from + 1));
        if to == from {
            return false;
        }
        let mut order: Vec<usize> = (0..count).collect();
        let moved: Vec<usize> = order.drain(from..=end).collect();
        order.splice(to..to, moved);
        self.reorder_frames("Move frames", &order);
        true
    }

    /// Turn a stretch of frames back to front.
    pub fn reverse_frames(&mut self, range: RangeInclusive<usize>) -> bool {
        if range.end() <= range.start() || *range.end() >= self.state.frames.len() {
            return false;
        }
        let mut order: Vec<usize> = (0..self.state.frames.len()).collect();
        order[range].reverse();
        self.reorder_frames("Reverse frames", &order);
        true
    }

    /// Show frames for this many milliseconds each.
    pub fn set_duration(&mut self, range: RangeInclusive<usize>, duration: u32) -> bool {
        let duration = duration.clamp(*DURATIONS.start(), *DURATIONS.end());
        let last = self.state.frames.len() - 1;
        let range = (*range.start()).min(last)..=(*range.end()).min(last);
        if self.state.frames[range.clone()].iter().all(|f| f.duration == duration) {
            return false;
        }
        self.checkpoint_coalesced("Frame duration", 0xF4A3_0000 + *range.start() as u64);
        self.state.frames[range].iter_mut().for_each(|f| f.duration = duration);
        true
    }

    /// Have a layer show one picture in every frame, that of the current
    /// one; or give each frame a copy of its own.
    pub fn set_still(&mut self, index: usize, still: bool) -> bool {
        if self.state.layers.get(index).is_none_or(|l| l.still == still || !l.has_paint()) {
            return false;
        }
        self.checkpoint(if still { "Same in every frame" } else { "Different in each frame" });
        let (count, frame) = (self.state.frames.len(), self.state.frame);
        let layer = &mut self.state.layers[index];
        layer.still = still;
        layer.cels.clear();
        if !still && count > 1 {
            layer.cels = (0..count).map(|n| Cel { link: n as u32 + 1, ..layer.current(frame) }).collect();
        }
        true
    }

    /// Make one picture of a layer's cels in a stretch of frames: that of
    /// the current frame if it is among them, or else of the first.
    pub fn link_cels(&mut self, index: usize, range: RangeInclusive<usize>) -> bool {
        let from = if range.contains(&self.state.frame) { self.state.frame } else { *range.start() };
        let cels = self.state.layers.get(index).map_or(&[][..], |l| &l.cels);
        let Some(first) = cels.get(from).map(|c| c.link) else { return false };
        if *range.end() >= cels.len() || cels[range.clone()].iter().all(|c| c.link == first) {
            return false;
        }
        self.frame_step("Link cels", |state| {
            let layer = &mut state.layers[index];
            let cel = layer.cels[from].clone();
            layer.cels[range].iter_mut().for_each(|c| *c = cel.clone());
            state.frame
        });
        true
    }

    /// Give each cel in a stretch of frames a picture of its own again.
    pub fn unlink_cels(&mut self, index: usize, range: RangeInclusive<usize>) -> bool {
        let Some(layer) = self.state.layers.get(index) else { return false };
        let linked = |n: usize| layer.cels.iter().filter(|c| c.link == layer.link(n)).count() > 1;
        if *range.end() >= layer.cels.len() || !range.clone().any(linked) {
            return false;
        }
        self.frame_step("Unlink cels", |state| {
            let layer = &mut state.layers[index];
            for n in range {
                layer.cels[n].link = layer.free_link();
            }
            state.frame
        });
        true
    }

    /// Copy a layer's picture from one frame to another.
    pub fn copy_cel(&mut self, index: usize, from: usize, to: usize) -> bool {
        let Some(layer) = self.state.layers.get(index) else { return false };
        if from.max(to) >= layer.cels.len() || layer.link(from) == layer.link(to) {
            return false;
        }
        self.frame_step("Copy cel", |state| {
            let layer = &mut state.layers[index];
            layer.cels[to] = Cel { link: layer.free_link(), ..layer.cels[from].clone() };
            to
        });
        true
    }

    /// Name a stretch of frames.
    pub fn add_tag(&mut self, range: RangeInclusive<usize>) -> usize {
        self.checkpoint("Add tag");
        let tags = &self.state.tags;
        let name = (1..).map(|n| format!("Tag {n}")).find(|name| tags.iter().all(|t| t.name != *name)).unwrap();
        let last = self.state.frames.len() - 1;
        let tag = Tag { name, from: (*range.start()).min(last), to: (*range.end()).min(last), direction: Direction::Forward };
        self.state.tags.push(tag);
        self.state.tags.len() - 1
    }

    pub fn set_tag(&mut self, index: usize, mut tag: Tag) -> bool {
        let last = self.state.frames.len() - 1;
        tag.to = tag.to.min(last);
        tag.from = tag.from.min(tag.to);
        if self.state.tags.get(index).is_none_or(|t| *t == tag) {
            return false;
        }
        self.checkpoint_coalesced("Change tag", 0x7A60_0000 + index as u64);
        self.state.tags[index] = tag;
        true
    }

    pub fn delete_tag(&mut self, index: usize) -> bool {
        if index >= self.state.tags.len() {
            return false;
        }
        self.checkpoint("Delete tag");
        self.state.tags.remove(index);
        true
    }

    /// Make a frame of each cell of a grid laid over the image: a sheet of
    /// drawings becomes an animation. `count` leaves out cells at the end.
    pub fn sheet_to_frames(&mut self, w: i32, h: i32, count: usize) -> bool {
        let (columns, rows) = (self.width() / w.max(1), self.height() / h.max(1));
        let count = count.min((columns * rows).max(0) as usize).min(MAX_FRAMES);
        if self.state.animated() || count < 2 {
            return false;
        }
        self.checkpoint("Sheet to frames");
        for layer in &mut self.state.layers {
            let cut = |pixels: &TileLayer, n: usize| pixels.shifted(w, h, -(n as i32 % columns) * w, -(n as i32 / columns) * h);
            if let Some(mask) = &mut layer.mask {
                mask.pixels = cut(&mask.pixels, 0);
            }
            // Shapes and tiles are drawn over the whole sheet: what is cut
            // up is their paint.
            (layer.vector, layer.map, layer.still) = (None, None, false);
            if !layer.has_paint() {
                layer.pixels = TileLayer::new(w, h);
                continue;
            }
            layer.cels = (0..count).map(|n| Cel { link: n as u32 + 1, pixels: cut(&layer.pixels, n), vector: None, map: None }).collect();
            layer.pixels = layer.cels[0].pixels.clone();
        }
        self.state.frames = vec![Frame::default(); count];
        self.state.frame = 0;
        self.state.selection = None;
        self.set_size(w, h);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::{PX_ZERO, Px, Rgba};

    const A: Px = [65535, 0, 0, 65535];
    const B: Px = [0, 65535, 0, 65535];

    fn dot(d: &mut Document, p: Px) {
        d.checkpoint("dot");
        d.active_layer_mut().pixels.put(3, 3, p);
    }

    fn at(d: &Document) -> Px {
        d.active_layer().pixels.get(3, 3)
    }

    /// The dot in each frame.
    fn dots(d: &Document) -> Vec<Px> {
        (0..d.state.frames.len()).map(|n| d.active_layer().cel_pixels(n, d.state.frame).get(3, 3)).collect()
    }

    fn sound(d: &Document) {
        let count = d.state.frames.len();
        assert!(d.state.frame < count);
        for l in &d.state.layers {
            assert_eq!(l.cels.len(), if count > 1 && !l.still && l.group.is_none() { count } else { 0 }, "{}", l.name);
        }
        assert!(d.state.tags.iter().all(|t| t.from <= t.to && t.to < count));
    }

    /// Three frames: A, B, nothing. The second is showing.
    fn three() -> Document {
        let mut d = Document::new(1, "a", 100, 80, Some(Rgba::WHITE));
        dot(&mut d, A);
        d.add_frame(true);
        dot(&mut d, B);
        d.add_frame(false);
        d.go_to_frame(1);
        sound(&d);
        d
    }

    #[test]
    fn frames_tiles_and_palettes_tell_pixel_art() {
        let plain = || Document::new(1, "t", 16, 16, None);
        assert!(!plain().state.is_pixel_art());
        let mut frames = plain();
        frames.add_frame(true);
        assert!(frames.state.is_pixel_art());
        let mut tiles = plain();
        tiles.active_layer_mut().pixels.put(1, 1, [u16::MAX; 4]);
        assert!(tiles.tiles_from_layer(8, 8, None) && tiles.state.is_pixel_art());
    }

    #[test]
    fn frames_have_paint_of_their_own() {
        let mut d = three();
        assert_eq!(dots(&d), [A, B, PX_ZERO]);
        // The background is the same in all of them, and has no cels.
        assert!(d.state.layers[0].still && d.state.layers[0].cels.is_empty());
        let steps = d.undo_depth();
        d.take_damage();
        assert!(d.go_to_frame(0) && !d.go_to_frame(0) && !d.go_to_frame(9));
        assert_eq!((at(&d), d.undo_depth()), (A, steps));
        assert!(!d.take_damage().rect.is_empty(), "what differs has to be shown");
        // Undo goes back to the frame it happened in.
        d.go_to_frame(2);
        dot(&mut d, A);
        d.go_to_frame(0);
        d.undo();
        assert_eq!((d.state.frame, at(&d)), (2, PX_ZERO));
        assert_eq!(dots(&d), [A, B, PX_ZERO]);
        d.go_to(0);
        sound(&d);
        assert_eq!((d.state.frames.len(), at(&d)), (1, PX_ZERO));
    }

    #[test]
    fn frames_can_be_deleted_moved_and_reversed() {
        let mut d = three();
        assert!(d.move_frames(0..=0, 2));
        assert_eq!((dots(&d), d.state.frame, at(&d)), (vec![B, PX_ZERO, A], 0, B));
        assert!(d.reverse_frames(0..=2));
        assert_eq!((dots(&d), d.state.frame), (vec![A, PX_ZERO, B], 2));
        assert!(!d.delete_frames(0..=2), "one has to stay");
        assert!(d.delete_frames(1..=2));
        sound(&d);
        assert_eq!((at(&d), d.state.frames.len()), (A, 1));
        d.undo();
        assert_eq!((dots(&d), d.state.frame), (vec![A, PX_ZERO, B], 2));
        assert!(d.delete_frames(0..=0));
        assert_eq!((dots(&d), d.state.frame, at(&d)), (vec![PX_ZERO, B], 1, B));
        sound(&d);
    }

    #[test]
    fn linked_cels_are_one_picture() {
        let mut d = three();
        assert!(d.link_cels(1, 1..=2));
        assert_eq!(dots(&d), [A, B, B]);
        dot(&mut d, A);
        d.go_to_frame(2);
        assert_eq!(at(&d), A);
        assert!(d.unlink_cels(1, 2..=2) && !d.unlink_cels(1, 2..=2));
        dot(&mut d, B);
        assert_eq!(dots(&d), [A, A, B]);
        assert!(d.copy_cel(1, 2, 0));
        assert_eq!((dots(&d), d.state.frame), (vec![B, A, B], 0));
        // Still, a layer is the picture of the frame showing.
        assert!(d.set_still(1, true) && !d.set_still(1, true));
        assert_eq!(dots(&d), [B, B, B]);
        sound(&d);
        assert!(d.set_still(1, false));
        dot(&mut d, A);
        assert_eq!(dots(&d), [A, B, B]);
        sound(&d);
    }

    #[test]
    fn changes_to_the_whole_image_reach_every_frame() {
        let mut d = three();
        d.flip_horizontal();
        d.rotate_quarter(true);
        d.resize_canvas(200, 90, 5, 6);
        sound(&d);
        assert!(d.state.layers[1].cels.iter().all(|c| (c.pixels.width(), c.pixels.height()) == (200, 90)));
        // (3, 3) mirrored is (96, 3); turned, (76, 96) lies outside the
        // canvas's 90 rows, unless it is made room for first.
        d.undo();
        let find = |d: &Document, n| d.active_layer().cel_pixels(n, d.state.frame).get(76, 96);
        assert_eq!([find(&d, 0), find(&d, 1), find(&d, 2)], [A, B, PX_ZERO]);
        // New layers join in.
        d.add_layer();
        sound(&d);
        d.duplicate_layer();
        d.group_layer();
        sound(&d);
    }

    #[test]
    fn merging_and_flattening_go_frame_by_frame() {
        let mut d = three();
        d.add_layer();
        d.active_layer_mut().pixels.put(5, 5, A);
        d.go_to_frame(0);
        d.merge_down();
        sound(&d);
        assert_eq!(dots(&d), [A, B, PX_ZERO]);
        assert_eq!(d.active_layer().cel_pixels(1, 0).get(5, 5), A);
        assert_eq!(d.active_layer().cel_pixels(0, 0).get(5, 5), PX_ZERO);
        d.flatten();
        sound(&d);
        assert_eq!(dots(&d), [A, B, [65535; 4]]);
        let flat = d.state.flat_frames();
        assert_eq!((flat.len(), flat[1].get(5, 5)), (3, A));
    }

    #[test]
    fn tags_stay_with_their_frames() {
        let mut d = three();
        let t = d.add_tag(1..=2);
        let tag = |d: &Document| (d.state.tags[0].from, d.state.tags[0].to);
        d.go_to_frame(0);
        d.add_frame(true);
        assert_eq!(tag(&d), (2, 3));
        d.go_to_frame(3);
        d.add_frame(true);
        assert_eq!(tag(&d), (2, 4));
        d.delete_frames(0..=0);
        assert_eq!(tag(&d), (1, 3));
        d.delete_frames(3..=3);
        assert_eq!(tag(&d), (1, 2));
        assert!(d.set_tag(t, Tag { direction: Direction::PingPong, ..d.state.tags[0].clone() }));
        assert_eq!(d.state.play_order(Some(0)), [1, 2]);
        assert_eq!(Direction::PingPong.order(0, 3), [0, 1, 2, 3, 2, 1]);
        assert_eq!(Direction::PingPong.order(2, 2), [2]);
        assert_eq!(Direction::Reverse.order(1, 3), [3, 2, 1]);
        assert_eq!(d.state.play_order(None), [0, 1, 2]);
        d.delete_frames(1..=2);
        assert!(d.state.tags.is_empty(), "a tag goes with its frames");
        assert!(d.set_duration(0..=0, 3));
        assert_eq!(d.state.frames[0].duration, *DURATIONS.start());
    }

    #[test]
    fn pictures_go_in_as_frames() {
        let picture = |v: u16| {
            let mut p = TileLayer::new(16, 16);
            p.put(0, 0, [v, 0, 0, 65535]);
            p
        };
        let mut d = Document::new(1, "p", 16, 16, None);
        // An empty image starts with the first of them.
        assert_eq!(d.add_pictures(vec![(picture(1), 50), (picture(2), 70)]), 2);
        assert_eq!((d.state.frames.len(), d.state.frame), (2, 0));
        assert_eq!(d.state.frames.iter().map(|f| f.duration).collect::<Vec<_>>(), [50, 70]);
        // Later ones go in after the one showing.
        assert_eq!(d.add_pictures(vec![(picture(3), 90)]), 1);
        let reds: Vec<u16> = d.state.flat_frames().iter().map(|f| f.get(0, 0)[0]).collect();
        assert_eq!((reds, d.state.frame), (vec![1, 3, 2], 1));
        sound(&d);
        d.undo();
        d.undo();
        assert!(!d.state.animated() && d.active_layer().pixels.is_blank());
    }

    #[test]
    fn a_sheet_becomes_frames() {
        let mut d = Document::new(1, "s", 40, 20, None);
        for (n, p) in [A, B, A].into_iter().enumerate() {
            d.active_layer_mut().pixels.put(3 + 10 * n as i32, 3, p);
        }
        assert!(d.sheet_to_frames(10, 10, 3));
        sound(&d);
        assert_eq!((d.width(), d.height(), dots(&d)), (10, 10, vec![A, B, A]));
        d.undo();
        assert_eq!((d.width(), d.state.frames.len()), (40, 1));
        assert!(!d.sheet_to_frames(100, 10, 3));
    }
}
