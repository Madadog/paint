//! The document model: a stack of layers, the stroke currently being drawn,
//! and undo history.
//!
//! Undo works by snapshotting the whole [`DocState`]. Because layers are
//! copy-on-write tile grids, a snapshot costs one pointer per tile and shares
//! all pixel data that the following edit leaves alone.

use crate::blend::{BlendMode, blend};
use crate::color::{PX_ZERO, Rgba, f_to_px, px_to_f, scale_pf};
use crate::composite::{self, Source, merge_stroke_tile};
use crate::tiles::{IRect, TILE_AREA, TileLayer, tile_rect};
use std::path::PathBuf;
use std::time::Instant;

pub type DocId = u64;

#[derive(Clone)]
pub struct Layer {
    pub id: u64,
    pub name: String,
    pub visible: bool,
    pub opacity: f32,
    pub blend: BlendMode,
    /// Painting keeps the layer's existing transparency.
    pub alpha_lock: bool,
    pub pixels: TileLayer,
}

/// Everything undo needs to restore.
#[derive(Clone)]
pub struct DocState {
    pub width: i32,
    pub height: i32,
    /// Bottom to top.
    pub layers: Vec<Layer>,
    pub active: usize,
}

impl DocState {
    pub fn bounds(&self) -> IRect {
        IRect::from_size(self.width, self.height)
    }
}

/// How the stroke buffer combines with its layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StrokeMode {
    Paint(BlendMode),
    Erase,
}

/// A stroke in progress. Paint is accumulated in `buf` and composited onto
/// the layer at `opacity`, so overlapping dabs within one stroke never exceed
/// the stroke opacity. It is baked into the layer when the stroke ends.
pub struct StrokeOverlay {
    pub layer: usize,
    pub buf: TileLayer,
    pub opacity: f32,
    pub mode: StrokeMode,
    pub alpha_lock: bool,
}

struct UndoEntry {
    label: String,
    state: DocState,
}

/// What changed on screen since the last [`Document::take_damage`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Damage {
    pub rect: IRect,
    /// The canvas size changed; cached display tiles must be rebuilt.
    pub resized: bool,
}

pub struct Document {
    pub id: DocId,
    pub name: String,
    pub path: Option<PathBuf>,
    pub state: DocState,
    pub overlay: Option<StrokeOverlay>,
    undo: Vec<UndoEntry>,
    redo: Vec<UndoEntry>,
    pub undo_limit: usize,
    damage: IRect,
    resized: bool,
    change_counter: u64,
    saved_counter: u64,
    next_layer_id: u64,
    coalesce: Option<(u64, Instant)>,
}

impl Document {
    /// A new document with an optional filled background layer and an empty
    /// paint layer on top.
    pub fn new(id: DocId, name: impl Into<String>, width: i32, height: i32, background: Option<Rgba>) -> Self {
        let (width, height) = (width.max(1), height.max(1));
        let mut doc = Self::empty(id, name, width, height);
        if let Some(bg) = background {
            let mut pixels = TileLayer::new(width, height);
            pixels.fill(bg.to_px());
            doc.push_layer("Background", pixels);
        }
        doc.push_layer("Layer 1", TileLayer::new(width, height));
        doc.state.active = doc.state.layers.len() - 1;
        doc
    }

    /// A document with no layers yet; callers add them with [`Self::push_layer`].
    pub fn empty(id: DocId, name: impl Into<String>, width: i32, height: i32) -> Self {
        Self {
            id,
            name: name.into(),
            path: None,
            state: DocState { width: width.max(1), height: height.max(1), layers: Vec::new(), active: 0 },
            overlay: None,
            undo: Vec::new(),
            redo: Vec::new(),
            undo_limit: 100,
            damage: IRect::EMPTY,
            resized: true,
            change_counter: 0,
            saved_counter: 0,
            next_layer_id: 1,
            coalesce: None,
        }
    }

    /// Append a layer on top without recording undo (used while building a document).
    pub fn push_layer(&mut self, name: impl Into<String>, pixels: TileLayer) -> &mut Layer {
        debug_assert_eq!((pixels.width(), pixels.height()), (self.state.width, self.state.height));
        let id = self.next_layer_id;
        self.next_layer_id += 1;
        self.state.layers.push(Layer {
            id,
            name: name.into(),
            visible: true,
            opacity: 1.0,
            blend: BlendMode::Normal,
            alpha_lock: false,
            pixels,
        });
        self.state.active = self.state.layers.len() - 1;
        self.damage_all();
        self.state.layers.last_mut().unwrap()
    }

    pub fn width(&self) -> i32 {
        self.state.width
    }

    pub fn height(&self) -> i32 {
        self.state.height
    }

    pub fn bounds(&self) -> IRect {
        self.state.bounds()
    }

    pub fn source(&self) -> Source<'_> {
        Source { state: &self.state, overlay: self.overlay.as_ref() }
    }

    pub fn active_layer(&self) -> &Layer {
        &self.state.layers[self.state.active.min(self.state.layers.len() - 1)]
    }

    pub fn active_layer_mut(&mut self) -> &mut Layer {
        let i = self.state.active.min(self.state.layers.len() - 1);
        &mut self.state.layers[i]
    }

    // ----- damage -------------------------------------------------------

    pub fn damage(&mut self, rect: IRect) {
        self.damage.add(rect.intersect(self.bounds()));
    }

    pub fn damage_all(&mut self) {
        self.damage = self.bounds();
    }

    /// Fetch and reset the region that needs redisplay.
    pub fn take_damage(&mut self) -> Damage {
        let d = Damage { rect: self.damage, resized: self.resized };
        self.damage = IRect::EMPTY;
        self.resized = false;
        d
    }

    // ----- undo ---------------------------------------------------------

    /// Record the current state as an undo step. Call *before* modifying.
    pub fn checkpoint(&mut self, label: impl Into<String>) {
        self.coalesce = None;
        self.push_undo(label.into());
    }

    /// Like [`Self::checkpoint`], but repeated calls with the same `key` in
    /// quick succession (a slider being dragged) collapse into one undo step.
    pub fn checkpoint_coalesced(&mut self, label: &str, key: u64) {
        let now = Instant::now();
        if let Some((k, at)) = self.coalesce
            && k == key
            && now.duration_since(at).as_secs_f32() < 1.0
        {
            self.coalesce = Some((key, now));
            self.change_counter += 1;
            return;
        }
        self.push_undo(label.to_owned());
        self.coalesce = Some((key, now));
    }

    fn push_undo(&mut self, label: String) {
        self.undo.push(UndoEntry { label, state: self.state.clone() });
        if self.undo.len() > self.undo_limit.max(1) {
            let extra = self.undo.len() - self.undo_limit.max(1);
            self.undo.drain(..extra);
        }
        self.redo.clear();
        self.change_counter += 1;
    }

    /// Drop the most recent checkpoint without restoring it (the edit it
    /// guarded turned out to change nothing).
    pub fn discard_checkpoint(&mut self) {
        if self.undo.pop().is_some() {
            self.change_counter -= 1;
        }
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|e| e.label.as_str())
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|e| e.label.as_str())
    }

    #[cfg(test)]
    pub fn undo_depth(&self) -> usize {
        self.undo.len()
    }

    pub fn undo(&mut self) -> bool {
        self.cancel_stroke();
        let Some(entry) = self.undo.pop() else { return false };
        let previous = std::mem::replace(&mut self.state, entry.state);
        self.damage_between(&previous);
        self.redo.push(UndoEntry { label: entry.label, state: previous });
        self.change_counter = self.change_counter.wrapping_sub(1);
        self.coalesce = None;
        true
    }

    pub fn redo(&mut self) -> bool {
        self.cancel_stroke();
        let Some(entry) = self.redo.pop() else { return false };
        let previous = std::mem::replace(&mut self.state, entry.state);
        self.damage_between(&previous);
        self.undo.push(UndoEntry { label: entry.label, state: previous });
        self.change_counter += 1;
        self.coalesce = None;
        true
    }

    /// Damage whatever differs between `self.state` and `old`.
    fn damage_between(&mut self, old: &DocState) {
        let new = &self.state;
        if new.width != old.width || new.height != old.height {
            self.resized = true;
            self.damage = self.bounds();
            return;
        }
        if new.layers.len() != old.layers.len() {
            self.damage_all();
            return;
        }
        let mut rect = IRect::EMPTY;
        for (a, b) in new.layers.iter().zip(&old.layers) {
            if a.id != b.id || a.visible != b.visible || a.opacity != b.opacity || a.blend != b.blend {
                self.damage_all();
                return;
            }
            rect.add(a.pixels.diff_rect(&b.pixels));
        }
        self.damage(rect);
    }

    pub fn is_modified(&self) -> bool {
        self.change_counter != self.saved_counter
    }

    pub fn mark_saved(&mut self) {
        self.saved_counter = self.change_counter;
    }

    // ----- strokes ------------------------------------------------------

    /// Start a stroke on the active layer. Indirect brushes draw into the
    /// overlay buffer; direct brushes (smudge, blur…) edit the layer itself.
    pub fn begin_stroke(&mut self, mode: StrokeMode, opacity: f32, label: &str) {
        self.cancel_stroke();
        self.checkpoint(label);
        let layer = self.state.active;
        self.overlay = Some(StrokeOverlay {
            layer,
            buf: TileLayer::new(self.state.width, self.state.height),
            opacity: opacity.clamp(0.0, 1.0),
            mode,
            alpha_lock: self.state.layers[layer].alpha_lock,
        });
    }

    /// Bake the overlay into its layer. `dirty` is everything the stroke
    /// touched; if empty, the undo step taken by `begin_stroke` is dropped.
    pub fn end_stroke(&mut self, dirty: IRect) {
        let Some(ov) = self.overlay.take() else { return };
        if dirty.is_empty() {
            self.discard_checkpoint();
            return;
        }
        let Some(layer) = self.state.layers.get_mut(ov.layer) else { return };
        let (tw, th) = (ov.buf.tiles_wide(), ov.buf.tiles_high());
        let mut merged = Box::new([PX_ZERO; TILE_AREA]);
        let mut touched = IRect::EMPTY;
        for ty in 0..th {
            for tx in 0..tw {
                let Some(stroke) = ov.buf.tile(tx, ty) else { continue };
                merge_stroke_tile(layer.pixels.tile(tx, ty), stroke, ov.opacity, ov.mode, ov.alpha_lock, &mut merged);
                *layer.pixels.tile_mut(tx, ty) = *merged;
                touched.add(tile_rect(tx, ty));
            }
        }
        layer.pixels.compact(touched);
        self.damage(dirty.union(touched));
    }

    /// Abandon the stroke in progress and restore the layer.
    pub fn cancel_stroke(&mut self) {
        if self.overlay.take().is_some() {
            // `begin_stroke` took a checkpoint; direct brushes may already
            // have edited the layer, so restore rather than just dropping it.
            if let Some(entry) = self.undo.pop() {
                let current = std::mem::replace(&mut self.state, entry.state);
                self.damage_between(&current);
                self.change_counter -= 1;
            }
            self.damage_all();
        }
    }

    // ----- layer operations --------------------------------------------

    fn fresh_layer(&mut self, name: String) -> Layer {
        let id = self.next_layer_id;
        self.next_layer_id += 1;
        Layer {
            id,
            name,
            visible: true,
            opacity: 1.0,
            blend: BlendMode::Normal,
            alpha_lock: false,
            pixels: TileLayer::new(self.state.width, self.state.height),
        }
    }

    pub fn add_layer(&mut self) {
        self.checkpoint("Add layer");
        // The first "Layer N" not already taken.
        let name = (1..).map(|n| format!("Layer {n}")).find(|name| self.state.layers.iter().all(|l| l.name != *name)).unwrap();
        let layer = self.fresh_layer(name);
        let at = (self.state.active + 1).min(self.state.layers.len());
        self.state.layers.insert(at, layer);
        self.state.active = at;
    }

    pub fn duplicate_layer(&mut self) {
        self.checkpoint("Duplicate layer");
        let mut copy = self.active_layer().clone();
        copy.id = self.next_layer_id;
        self.next_layer_id += 1;
        copy.name = format!("{} copy", copy.name);
        let at = self.state.active + 1;
        self.state.layers.insert(at, copy);
        self.state.active = at;
        self.damage_all();
    }

    pub fn delete_layer(&mut self) {
        if self.state.layers.len() <= 1 {
            return;
        }
        self.checkpoint("Delete layer");
        self.state.layers.remove(self.state.active);
        self.state.active = self.state.active.saturating_sub(1).min(self.state.layers.len() - 1);
        self.damage_all();
    }

    /// Move the active layer up (`+1`) or down (`-1`) the stack.
    pub fn move_layer(&mut self, delta: i32) {
        let from = self.state.active as i32;
        let to = from + delta;
        if to < 0 || to >= self.state.layers.len() as i32 {
            return;
        }
        self.checkpoint("Reorder layer");
        self.state.layers.swap(from as usize, to as usize);
        self.state.active = to as usize;
        self.damage_all();
    }

    pub fn merge_down(&mut self) {
        let top = self.state.active;
        if top == 0 {
            return;
        }
        self.checkpoint("Merge down");
        let upper = self.state.layers.remove(top);
        let lower = &mut self.state.layers[top - 1];
        let op = upper.opacity.min(1.0);
        for ty in 0..upper.pixels.tiles_high() {
            for tx in 0..upper.pixels.tiles_wide() {
                let Some(src) = upper.pixels.tile(tx, ty) else { continue };
                let dst = lower.pixels.tile_mut(tx, ty);
                for (d, s) in dst.iter_mut().zip(src.iter()) {
                    if s[3] != 0 {
                        *d = f_to_px(blend(px_to_f(*d), scale_pf(px_to_f(*s), op), upper.blend, false));
                    }
                }
            }
        }
        self.state.active = top - 1;
        self.damage_all();
    }

    pub fn clear_layer(&mut self) {
        self.checkpoint("Clear layer");
        self.active_layer_mut().pixels.clear();
        self.damage_all();
    }

    pub fn fill_layer(&mut self, color: Rgba) {
        self.checkpoint("Fill layer");
        let lock = self.active_layer().alpha_lock;
        let layer = self.active_layer_mut();
        if lock {
            let src = color.premul(1.0);
            let b = layer.pixels.bounds();
            layer.pixels.for_each_tile_mut(b, |t, _| {
                for p in t.iter_mut() {
                    if p[3] != 0 {
                        *p = f_to_px(blend(px_to_f(*p), src, BlendMode::Normal, true));
                    }
                }
            });
        } else {
            layer.pixels.fill(color.to_px());
        }
        self.damage_all();
    }

    pub fn flatten(&mut self) {
        self.checkpoint("Flatten image");
        let pixels = composite::flatten_to_layer(Source { state: &self.state, overlay: None });
        let mut layer = self.fresh_layer("Flattened".to_owned());
        layer.pixels = pixels;
        self.state.layers = vec![layer];
        self.state.active = 0;
        self.damage_all();
    }

    // ----- whole-canvas operations -------------------------------------

    fn replace_pixels(&mut self, w: i32, h: i32, f: impl Fn(&TileLayer) -> TileLayer) {
        for layer in &mut self.state.layers {
            layer.pixels = f(&layer.pixels);
        }
        if (w, h) != (self.state.width, self.state.height) {
            self.state.width = w;
            self.state.height = h;
            self.resized = true;
        }
        self.damage_all();
    }

    /// Change the canvas size, placing the old content at `(dx, dy)`.
    pub fn resize_canvas(&mut self, w: i32, h: i32, dx: i32, dy: i32) {
        let (w, h) = (w.max(1), h.max(1));
        self.checkpoint("Canvas size");
        self.replace_pixels(w, h, |p| p.shifted(w, h, dx, dy));
    }

    pub fn flip_horizontal(&mut self) {
        self.checkpoint("Flip horizontal");
        let (w, h) = (self.state.width, self.state.height);
        self.replace_pixels(w, h, |p| p.remapped(w, h, |x, y| (w - 1 - x, y)));
    }

    pub fn flip_vertical(&mut self) {
        self.checkpoint("Flip vertical");
        let (w, h) = (self.state.width, self.state.height);
        self.replace_pixels(w, h, |p| p.remapped(w, h, |x, y| (x, h - 1 - y)));
    }

    /// Rotate a quarter turn, clockwise or anticlockwise.
    pub fn rotate_quarter(&mut self, clockwise: bool) {
        self.checkpoint(if clockwise { "Rotate 90° clockwise" } else { "Rotate 90° anticlockwise" });
        let (w, h) = (self.state.width, self.state.height);
        self.replace_pixels(h, w, |p| {
            if clockwise { p.remapped(h, w, |x, y| (y, h - 1 - x)) } else { p.remapped(h, w, |x, y| (w - 1 - y, x)) }
        });
    }

    /// Crop the canvas to the bounding box of everything drawn.
    pub fn trim_to_content(&mut self) -> bool {
        let mut b = IRect::EMPTY;
        for l in &self.state.layers {
            b.add(l.pixels.content_bounds());
        }
        if b.is_empty() || b == self.bounds() {
            return false;
        }
        self.resize_canvas(b.width(), b.height(), -b.x0, -b.y0);
        true
    }

    /// Approximate pixel memory held by the current state, in bytes.
    pub fn memory_bytes(&self) -> usize {
        // Tiles shared between layers (or within a filled one) count once.
        let mut seen = std::collections::HashSet::new();
        for l in &self.state.layers {
            for ty in 0..l.pixels.tiles_high() {
                for tx in 0..l.pixels.tiles_wide() {
                    if let Some(tile) = l.pixels.tile_arc(tx, ty) {
                        seen.insert(std::sync::Arc::as_ptr(tile));
                    }
                }
            }
        }
        seen.len() * TILE_AREA * 8
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composite::sample_merged;

    fn red() -> Rgba {
        Rgba::rgb(1.0, 0.0, 0.0)
    }

    #[test]
    fn new_document_has_background_and_paint_layer() {
        let d = Document::new(1, "x", 300, 200, Some(Rgba::WHITE));
        assert_eq!(d.state.layers.len(), 2);
        assert_eq!(d.state.active, 1);
        assert!(d.active_layer().pixels.is_blank());
        assert!(!d.is_modified());
    }

    #[test]
    fn undo_redo_restores_pixels_and_reports_damage() {
        let mut d = Document::new(1, "x", 200, 200, Some(Rgba::WHITE));
        d.take_damage();
        d.checkpoint("paint");
        d.active_layer_mut().pixels.fill_rect(IRect::new(70, 70, 80, 80), red().to_px());
        assert!(d.is_modified());
        assert!(d.undo());
        assert!(d.active_layer().pixels.is_blank());
        let dmg = d.take_damage();
        assert_eq!(dmg.rect, IRect::new(64, 64, 128, 128), "only the touched tile is damaged");
        assert!(!dmg.resized);
        assert!(!d.is_modified());
        assert!(d.redo());
        assert_eq!(d.active_layer().pixels.get(75, 75), red().to_px());
        assert!(!d.redo());
    }

    #[test]
    fn undo_limit_is_enforced() {
        let mut d = Document::new(1, "x", 64, 64, None);
        d.undo_limit = 3;
        for i in 0..10 {
            d.checkpoint(format!("step {i}"));
        }
        assert_eq!(d.undo_depth(), 3);
        assert_eq!(d.undo_label(), Some("step 9"));
    }

    #[test]
    fn coalesced_checkpoints_collapse() {
        let mut d = Document::new(1, "x", 64, 64, None);
        for _ in 0..5 {
            d.checkpoint_coalesced("Layer opacity", 42);
            d.active_layer_mut().opacity -= 0.1;
        }
        assert_eq!(d.undo_depth(), 1);
        d.checkpoint_coalesced("Layer opacity", 43);
        assert_eq!(d.undo_depth(), 2);
        d.undo();
        d.undo();
        assert_eq!(d.active_layer().opacity, 1.0);
    }

    #[test]
    fn empty_stroke_leaves_no_undo_step() {
        let mut d = Document::new(1, "x", 64, 64, None);
        d.begin_stroke(StrokeMode::Paint(BlendMode::Normal), 1.0, "s");
        d.end_stroke(IRect::EMPTY);
        assert_eq!(d.undo_depth(), 0);
        assert!(!d.is_modified());
    }

    #[test]
    fn cancel_stroke_restores_direct_edits() {
        let mut d = Document::new(1, "x", 64, 64, None);
        d.begin_stroke(StrokeMode::Paint(BlendMode::Normal), 1.0, "s");
        d.active_layer_mut().pixels.put(1, 1, red().to_px());
        d.cancel_stroke();
        assert!(d.active_layer().pixels.is_blank());
        assert_eq!(d.undo_depth(), 0);
    }

    #[test]
    fn alpha_lock_stroke_keeps_transparency() {
        let mut d = Document::new(1, "x", 64, 64, None);
        d.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 10, 10), Rgba::BLACK.to_px());
        d.active_layer_mut().alpha_lock = true;
        d.begin_stroke(StrokeMode::Paint(BlendMode::Normal), 1.0, "s");
        d.overlay.as_mut().unwrap().buf.fill_rect(IRect::new(5, 5, 20, 20), red().to_px());
        d.end_stroke(IRect::new(5, 5, 20, 20));
        assert_eq!(d.active_layer().pixels.get(7, 7), red().to_px());
        assert_eq!(d.active_layer().pixels.get(15, 15), PX_ZERO);
    }

    #[test]
    fn layer_stack_operations() {
        let mut d = Document::new(1, "x", 64, 64, Some(Rgba::WHITE));
        d.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 8, 8), red().to_px());
        d.add_layer();
        assert_eq!(d.state.layers.len(), 3);
        assert_eq!(d.state.active, 2);
        d.move_layer(-1);
        assert_eq!(d.state.active, 1);
        d.move_layer(-5); // out of range: ignored
        assert_eq!(d.state.active, 1);
        d.state.active = 2;
        d.merge_down();
        assert_eq!(d.state.layers.len(), 2);
        assert_eq!(d.active_layer().pixels.get(3, 3), red().to_px());
        d.duplicate_layer();
        assert_eq!(d.state.layers.len(), 3);
        d.delete_layer();
        d.delete_layer();
        d.delete_layer(); // last layer cannot be deleted
        assert_eq!(d.state.layers.len(), 1);
        d.flatten();
        assert_eq!(d.state.layers.len(), 1);
    }

    #[test]
    fn flatten_matches_composite() {
        let mut d = Document::new(1, "x", 100, 100, Some(Rgba::WHITE));
        d.active_layer_mut().pixels.fill_rect(IRect::new(10, 10, 50, 50), red().to_px());
        d.active_layer_mut().opacity = 0.25;
        d.active_layer_mut().blend = BlendMode::Multiply;
        let before = sample_merged(d.source(), 20, 20);
        d.flatten();
        let after = sample_merged(d.source(), 20, 20);
        for c in 0..4 {
            assert!((before[c] - after[c]).abs() < 1e-4);
        }
    }

    #[test]
    fn canvas_transforms() {
        let mut d = Document::new(1, "x", 100, 60, None);
        d.active_layer_mut().pixels.put(10, 20, red().to_px());
        d.take_damage();
        d.flip_horizontal();
        assert_eq!(d.active_layer().pixels.get(89, 20), red().to_px());
        d.flip_horizontal();
        d.flip_vertical();
        assert_eq!(d.active_layer().pixels.get(10, 39), red().to_px());
        d.flip_vertical();
        d.rotate_quarter(true);
        assert_eq!((d.width(), d.height()), (60, 100));
        // (x, y) -> (h - 1 - y, x) for a clockwise turn.
        assert_eq!(d.active_layer().pixels.get(60 - 1 - 20, 10), red().to_px());
        assert!(d.take_damage().resized);
        d.rotate_quarter(false);
        assert_eq!((d.width(), d.height()), (100, 60));
        assert_eq!(d.active_layer().pixels.get(10, 20), red().to_px());
        d.resize_canvas(200, 200, 50, 50);
        assert_eq!(d.active_layer().pixels.get(60, 70), red().to_px());
        assert!(d.trim_to_content());
        assert_eq!((d.width(), d.height()), (1, 1));
        // Undo all the way back.
        while d.undo() {}
        assert_eq!((d.width(), d.height()), (100, 60));
        assert_eq!(d.active_layer().pixels.get(10, 20), red().to_px());
    }
}
