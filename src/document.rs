//! The document model: a stack of layers, the stroke currently being drawn,
//! and undo history.
//!
//! Undo works by snapshotting the whole [`DocState`]. Because layers are
//! copy-on-write tile grids, a snapshot costs one pointer per tile and shares
//! all pixel data that the following edit leaves alone.

use crate::blend::{BlendMode, blend};
use crate::color::{PX_ZERO, Rgba, f_to_px, px_to_f, scale_pf};
use crate::colorspace::ColorSpace;
use crate::composite::{self, Source, merge_stroke_tile};
use crate::filters::Effect;
use crate::resample::{self, Filter};
use crate::selection::{self, MaskTile, Reshape, SelectOp, Selection};
use crate::symmetry::{Arm, Symmetry};
use crate::tiles::{IRect, TILE_AREA, TileLayer, tile_rect};
use std::path::PathBuf;
use std::sync::Arc;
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
    /// Where edits may land; `None` means anywhere.
    pub selection: Option<Arc<Selection>>,
    /// What the numbers in the pixels mean.
    pub space: ColorSpace,
}

impl DocState {
    pub fn bounds(&self) -> IRect {
        IRect::from_size(self.width, self.height)
    }
}

/// Pixels lifted out of an image, where their top-left corner was, and
/// the colour space they are in.
#[derive(Clone)]
pub struct Clip {
    pub pixels: TileLayer,
    pub origin: [i32; 2],
    pub space: ColorSpace,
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
///
/// Until then the stroke is provisional: nothing is recorded for undo, and
/// [`Document::cancel_stroke`] leaves the document exactly as it was. Shape
/// previews rely on that — they are strokes that are redrawn as the pointer
/// moves and only ended when the button comes up.
pub struct StrokeOverlay {
    pub layer: usize,
    pub buf: TileLayer,
    pub opacity: f32,
    pub mode: StrokeMode,
    pub alpha_lock: bool,
    /// Paint lands only where this allows: the selection when the stroke began.
    pub mask: Option<Arc<Selection>>,
    /// The layer as it was before the stroke. Direct brushes edit the layer
    /// itself, so this is what cancelling restores and undo goes back to.
    original: TileLayer,
    label: String,
    serial: u64,
}

impl StrokeOverlay {
    /// Identifies this stroke among all the document has had.
    pub fn serial(&self) -> u64 {
        self.serial
    }
}

struct UndoEntry {
    label: String,
    state: DocState,
    /// The step changed only the selection, which is not saved in files.
    quiet: bool,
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
    /// How painting is repeated across the canvas. A setting of the
    /// window rather than part of the picture: undo leaves it alone.
    pub symmetry: Symmetry,
    undo: Vec<UndoEntry>,
    redo: Vec<UndoEntry>,
    /// What could be redone before the latest step was taken, kept in
    /// case that step is withdrawn.
    withdrawn: Vec<UndoEntry>,
    pub undo_limit: usize,
    damage: IRect,
    resized: bool,
    change_counter: u64,
    saved_counter: u64,
    /// Counts every step taken, undone, redone or withdrawn.
    revision: u64,
    /// Steps dropped off the far end of the undo history.
    forgotten: usize,
    next_layer_id: u64,
    next_stroke: u64,
    coalesce: Option<(u64, Instant)>,
}

impl Document {
    /// A new sRGB document with an optional filled background layer and an
    /// empty paint layer on top.
    pub fn new(id: DocId, name: impl Into<String>, width: i32, height: i32, background: Option<Rgba>) -> Self {
        Self::new_in(id, name, width, height, background, ColorSpace::srgb())
    }

    /// Like [`Self::new`], in a colour space of choice. The background is
    /// given as the colour pickers give colours, in sRGB.
    pub fn new_in(id: DocId, name: impl Into<String>, width: i32, height: i32, background: Option<Rgba>, space: ColorSpace) -> Self {
        let (width, height) = (width.max(1), height.max(1));
        let mut doc = Self::empty(id, name, width, height);
        doc.state.space = space;
        if let Some(bg) = background {
            let mut pixels = TileLayer::new(width, height);
            pixels.fill(doc.state.space.color_from_srgb(bg).to_px());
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
            state: DocState {
                width: width.max(1),
                height: height.max(1),
                layers: Vec::new(),
                active: 0,
                selection: None,
                space: ColorSpace::srgb(),
            },
            overlay: None,
            symmetry: Symmetry::default(),
            undo: Vec::new(),
            redo: Vec::new(),
            withdrawn: Vec::new(),
            undo_limit: 100,
            damage: IRect::EMPTY,
            resized: true,
            change_counter: 0,
            saved_counter: 0,
            revision: 0,
            forgotten: 0,
            next_layer_id: 1,
            next_stroke: 1,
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
    /// A stroke still in progress is abandoned first: it was drawn on the
    /// state this step replaces.
    pub fn checkpoint(&mut self, label: impl Into<String>) {
        self.cancel_stroke();
        self.coalesce = None;
        let state = self.state.clone();
        self.push_undo(label.into(), state, false);
    }

    /// A checkpoint for a step that changes only the selection. Such steps
    /// can be undone like any other but do not make the image count as
    /// changed, since files do not hold the selection.
    pub fn checkpoint_selection(&mut self, label: impl Into<String>) {
        self.cancel_stroke();
        self.coalesce = None;
        let state = self.state.clone();
        self.push_undo(label.into(), state, true);
    }

    /// Like [`Self::checkpoint`], but repeated calls with the same `key` in
    /// quick succession (a slider being dragged) collapse into one undo step.
    pub fn checkpoint_coalesced(&mut self, label: &str, key: u64) {
        self.cancel_stroke();
        let now = Instant::now();
        if let Some((k, at)) = self.coalesce
            && k == key
            && now.duration_since(at).as_secs_f32() < 1.0
        {
            self.coalesce = Some((key, now));
            self.change_counter += 1;
            self.revision += 1;
            return;
        }
        let state = self.state.clone();
        self.push_undo(label.to_owned(), state, false);
        self.coalesce = Some((key, now));
    }

    /// Step the change counter, taking the saved mark along if the step is
    /// one that files do not record and the image was unchanged before it.
    fn count_change(&mut self, forward: bool, quiet: bool) {
        let clean = !self.is_modified();
        self.revision += 1;
        self.change_counter = if forward { self.change_counter.wrapping_add(1) } else { self.change_counter.wrapping_sub(1) };
        if quiet && clean {
            self.saved_counter = self.change_counter;
        }
    }

    fn push_undo(&mut self, label: String, state: DocState, quiet: bool) {
        self.undo.push(UndoEntry { label, state, quiet });
        if self.undo.len() > self.undo_limit.max(1) {
            let extra = self.undo.len() - self.undo_limit.max(1);
            self.undo.drain(..extra);
            self.forgotten += extra;
        }
        self.withdrawn = std::mem::take(&mut self.redo);
        self.count_change(true, quiet);
    }

    /// Drop the most recent checkpoint without restoring it (the edit it
    /// guarded turned out to change nothing). What could be redone before
    /// it was taken can be redone again.
    pub fn discard_checkpoint(&mut self) {
        if let Some(entry) = self.undo.pop() {
            self.count_change(false, entry.quiet);
            self.redo = std::mem::take(&mut self.withdrawn);
        }
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|e| e.label.as_str())
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|e| e.label.as_str())
    }

    /// How many steps can be undone.
    pub fn undo_depth(&self) -> usize {
        self.undo.len()
    }

    /// The steps that can be undone, oldest first.
    pub fn undo_labels(&self) -> impl ExactSizeIterator<Item = &str> {
        self.undo.iter().map(|e| e.label.as_str())
    }

    /// The steps that can be redone, the next one first.
    pub fn redo_labels(&self) -> impl ExactSizeIterator<Item = &str> {
        self.redo.iter().rev().map(|e| e.label.as_str())
    }

    /// True if the history no longer reaches back to where the image started.
    pub fn history_trimmed(&self) -> bool {
        self.forgotten > 0
    }

    /// Undo or redo until `depth` steps can be undone, as far as that goes.
    /// Returns how many steps that was: negative for undone ones.
    pub fn go_to(&mut self, depth: usize) -> i32 {
        let mut moved = 0;
        while self.undo.len() > depth && self.undo() {
            moved -= 1;
        }
        while self.undo.len() < depth && self.redo() {
            moved += 1;
        }
        moved
    }

    pub fn undo(&mut self) -> bool {
        self.cancel_stroke();
        let Some(entry) = self.undo.pop() else { return false };
        self.withdrawn.clear();
        let previous = std::mem::replace(&mut self.state, entry.state);
        self.damage_between(&previous);
        self.redo.push(UndoEntry { label: entry.label, state: previous, quiet: entry.quiet });
        self.count_change(false, entry.quiet);
        self.coalesce = None;
        true
    }

    pub fn redo(&mut self) -> bool {
        self.cancel_stroke();
        let Some(entry) = self.redo.pop() else { return false };
        self.withdrawn.clear();
        let previous = std::mem::replace(&mut self.state, entry.state);
        self.damage_between(&previous);
        self.undo.push(UndoEntry { label: entry.label, state: previous, quiet: entry.quiet });
        self.count_change(true, entry.quiet);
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
        if new.layers.len() != old.layers.len() || new.space != old.space {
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

    /// A number that is different after every step taken, undone, redone
    /// or withdrawn, and never comes round again: for noticing that the
    /// image changed behind one's back.
    pub fn revision(&self) -> u64 {
        self.revision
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
    /// Returns the stroke's serial number.
    pub fn begin_stroke(&mut self, mode: StrokeMode, opacity: f32, label: &str) -> u64 {
        self.cancel_stroke();
        let layer = self.state.active.min(self.state.layers.len() - 1);
        let serial = self.next_stroke;
        self.next_stroke += 1;
        self.overlay = Some(StrokeOverlay {
            layer,
            buf: TileLayer::new(self.state.width, self.state.height),
            opacity: opacity.clamp(0.0, 1.0),
            mode,
            alpha_lock: self.state.layers[layer].alpha_lock,
            mask: self.state.selection.clone(),
            original: self.state.layers[layer].pixels.clone(),
            label: label.to_owned(),
            serial,
        });
        serial
    }

    /// The serial number of the stroke in progress, if there is one.
    pub fn stroke_serial(&self) -> Option<u64> {
        self.overlay.as_ref().map(|o| o.serial)
    }

    /// Bake the overlay into its layer and record the stroke as an undo
    /// step. `dirty` is everything the stroke touched; if it is empty the
    /// stroke leaves no trace at all.
    pub fn end_stroke(&mut self, dirty: IRect) {
        let Some(ov) = self.overlay.take() else { return };
        if dirty.is_empty() || ov.layer >= self.state.layers.len() {
            return;
        }
        // Undo goes back to the layer as the stroke found it.
        let mut before = self.state.clone();
        before.layers[ov.layer].pixels = ov.original;
        self.coalesce = None;
        self.push_undo(ov.label, before, false);

        let layer = &mut self.state.layers[ov.layer];
        let (tw, th) = (ov.buf.tiles_wide(), ov.buf.tiles_high());
        let mut merged = Box::new([PX_ZERO; TILE_AREA]);
        let mut touched = IRect::EMPTY;
        for ty in 0..th {
            for tx in 0..tw {
                let Some(stroke) = ov.buf.tile(tx, ty) else { continue };
                let mask = ov.mask.as_ref().map_or(MaskTile::Full, |m| m.tile(tx, ty));
                if matches!(mask, MaskTile::Empty) {
                    continue;
                }
                merge_stroke_tile(layer.pixels.tile(tx, ty), stroke, ov.opacity, ov.mode, ov.alpha_lock, mask, &mut merged);
                *layer.pixels.tile_mut(tx, ty) = *merged;
                touched.add(tile_rect(tx, ty));
            }
        }
        layer.pixels.compact(touched);
        self.damage(dirty.union(touched));
    }

    /// Abandon the stroke in progress, leaving the document as it was.
    pub fn cancel_stroke(&mut self) {
        let Some(ov) = self.overlay.take() else { return };
        let mut rect = ov.buf.allocated_bounds();
        if let Some(layer) = self.state.layers.get_mut(ov.layer)
            && (layer.pixels.width(), layer.pixels.height()) == (ov.original.width(), ov.original.height())
        {
            // Direct brushes have been editing the layer itself.
            rect.add(layer.pixels.diff_rect(&ov.original));
            layer.pixels = ov.original;
        }
        self.damage(rect);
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

    /// Empty the active layer, or just the selected part of it.
    pub fn clear_layer(&mut self) {
        self.checkpoint(if self.state.selection.is_some() { "Clear selection" } else { "Clear layer" });
        match self.state.selection.clone() {
            Some(sel) => {
                let changed = selection::erase(&mut self.active_layer_mut().pixels, &sel);
                self.damage(changed);
            }
            None => {
                self.active_layer_mut().pixels.clear();
                self.damage_all();
            }
        }
    }

    /// Fill the active layer, or just the selected part of it, with a
    /// colour given in sRGB.
    pub fn fill_layer(&mut self, color: Rgba) {
        self.checkpoint(if self.state.selection.is_some() { "Fill selection" } else { "Fill layer" });
        let color = self.state.space.color_from_srgb(color);
        let lock = self.active_layer().alpha_lock;
        if let Some(sel) = self.state.selection.clone() {
            let changed = selection::fill(&mut self.active_layer_mut().pixels, &sel, color, lock);
            self.damage(changed);
            return;
        }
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

    /// Give a layer new pixels as one undo step. False, and no step, if
    /// they are the ones it has.
    pub fn replace_layer_pixels(&mut self, index: usize, label: &str, pixels: TileLayer) -> bool {
        let Some(layer) = self.state.layers.get(index) else { return false };
        let changed = pixels.diff_rect(&layer.pixels);
        if changed.is_empty() {
            return false;
        }
        self.checkpoint(label);
        self.state.layers[index].pixels = pixels;
        self.damage(changed);
        true
    }

    /// Every place a stroke painted on this image goes.
    pub fn symmetry_arms(&self) -> Vec<Arm> {
        self.symmetry.arms(self.state.width, self.state.height)
    }

    /// Work an adjustment or filter on the active layer, or the selected
    /// part of it. False if there was nothing there to change.
    pub fn apply_effect(&mut self, effect: &Effect) -> bool {
        let index = self.state.active.min(self.state.layers.len() - 1);
        let layer = &self.state.layers[index];
        let pixels = effect.apply_for(&layer.pixels, self.state.selection.as_deref(), layer.alpha_lock);
        self.replace_layer_pixels(index, effect.name(), pixels)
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

    // ----- selection ---------------------------------------------------

    pub fn selection(&self) -> Option<&Arc<Selection>> {
        self.state.selection.as_ref()
    }

    /// Replace the selection as one undo step. An empty selection counts as
    /// none. Returns false if there was none before and is none now.
    pub fn set_selection(&mut self, selection: Option<Selection>, label: &str) -> bool {
        let selection = selection.filter(|s| !s.is_empty());
        if selection.is_none() && self.state.selection.is_none() {
            return false;
        }
        self.checkpoint_selection(label);
        self.state.selection = selection.map(Arc::new);
        true
    }

    /// Combine a newly drawn area with the selection.
    pub fn select(&mut self, area: Selection, op: SelectOp, label: &str) -> bool {
        let new = match (&self.state.selection, op) {
            (_, SelectOp::Replace) | (None, SelectOp::Add) => Some(area),
            (Some(old), op) => Some(old.combined(&area, op)),
            // Nothing selected: nothing to take from or to keep part of.
            (None, _) => None,
        };
        self.set_selection(new, label)
    }

    pub fn select_all(&mut self) {
        self.set_selection(Some(Selection::all(self.state.width, self.state.height)), "Select all");
    }

    pub fn deselect(&mut self) -> bool {
        self.set_selection(None, "Deselect")
    }

    /// Swap what is selected and what is not. With no selection, which lets
    /// edits land anywhere, there is nothing to exclude: everything becomes
    /// selected explicitly.
    pub fn invert_selection(&mut self) {
        let new = match &self.state.selection {
            Some(sel) => sel.inverted(),
            None => Selection::all(self.state.width, self.state.height),
        };
        self.set_selection(Some(new), "Invert selection");
    }

    /// Grow, shrink, feather or border the selection. False if there is none.
    pub fn reshape_selection(&mut self, change: Reshape) -> bool {
        let Some(sel) = self.state.selection.clone() else { return false };
        self.set_selection(Some(sel.reshaped(change)), change.label())
    }

    /// Select what is painted on the active layer, as strongly as it is opaque.
    pub fn select_layer_content(&mut self) -> bool {
        let pixels = &self.active_layer().pixels;
        let area =
            Selection::from_fn(self.state.width, self.state.height, pixels.content_bounds(), |x, y| (pixels.get(x, y)[3] >> 8) as u8);
        if area.is_empty() {
            return false;
        }
        self.set_selection(Some(area), "Select layer contents")
    }

    /// The selected pixels of the active layer (all of it without a
    /// selection), cut down to what is actually painted.
    pub fn copy(&self) -> Option<Clip> {
        let layer = &self.active_layer().pixels;
        let lifted = match &self.state.selection {
            Some(sel) => selection::extract(layer, sel),
            None => layer.clone(),
        };
        let b = lifted.content_bounds();
        if b.is_empty() {
            return None;
        }
        Some(Clip { pixels: lifted.shifted(b.width(), b.height(), -b.x0, -b.y0), origin: [b.x0, b.y0], space: self.state.space.clone() })
    }

    /// Like [`Self::copy`], and remove the pixels from the layer.
    pub fn cut(&mut self) -> Option<Clip> {
        let clip = self.copy()?;
        self.checkpoint("Cut");
        match self.state.selection.clone() {
            Some(sel) => {
                let changed = selection::erase(&mut self.active_layer_mut().pixels, &sel);
                self.damage(changed);
            }
            None => {
                self.active_layer_mut().pixels.clear();
                self.damage_all();
            }
        }
        Some(clip)
    }

    /// Put copied pixels on a new layer above the active one: where they
    /// came from if they fit there, otherwise in the middle of the image.
    pub fn paste(&mut self, clip: &Clip) {
        self.checkpoint("Paste");
        let (w, h) = (self.state.width, self.state.height);
        let (cw, ch) = (clip.pixels.width(), clip.pixels.height());
        let [mut x, mut y] = clip.origin;
        if x < 0 || y < 0 || x + cw > w || y + ch > h {
            (x, y) = ((w - cw) / 2, (h - ch) / 2);
        }
        let name = (1..)
            .map(|n| if n == 1 { "Pasted".to_owned() } else { format!("Pasted {n}") })
            .find(|name| self.state.layers.iter().all(|l| l.name != *name))
            .unwrap();
        let mut layer = self.fresh_layer(name);
        // Pixels from an image in another colour space keep their look.
        layer.pixels = match clip.space.converter_to(&self.state.space) {
            Some(convert) => convert.layer(&clip.pixels).shifted(w, h, x, y),
            None => clip.pixels.shifted(w, h, x, y),
        };
        let at = (self.state.active + 1).min(self.state.layers.len());
        self.state.layers.insert(at, layer);
        self.state.active = at;
        // The new layer is what gets moved next, all of it.
        self.state.selection = None;
        self.damage(IRect::new(x, y, x + cw, y + ch));
    }

    // ----- whole-canvas operations -------------------------------------

    /// Rebuild every layer, and the selection with them, for a canvas of
    /// `w`×`h`.
    fn replace_pixels(&mut self, w: i32, h: i32, f: impl Fn(&TileLayer) -> TileLayer, g: impl Fn(&Selection) -> Selection) {
        for layer in &mut self.state.layers {
            layer.pixels = f(&layer.pixels);
        }
        self.state.selection = self.state.selection.take().map(|s| g(&s)).filter(|s| !s.is_empty()).map(Arc::new);
        if (w, h) != (self.state.width, self.state.height) {
            self.state.width = w;
            self.state.height = h;
            self.resized = true;
        }
        self.damage_all();
    }

    /// Change the canvas size, placing the old content at `(dx, dy)`.
    pub fn resize_canvas(&mut self, w: i32, h: i32, dx: i32, dy: i32) {
        self.reframe("Canvas size", w, h, dx, dy);
    }

    fn reframe(&mut self, label: &str, w: i32, h: i32, dx: i32, dy: i32) {
        let (w, h) = (w.max(1), h.max(1));
        self.checkpoint(label);
        self.replace_pixels(w, h, |p| p.shifted(w, h, dx, dy), |s| s.shifted(w, h, dx, dy));
    }

    pub fn flip_horizontal(&mut self) {
        self.checkpoint("Flip horizontal");
        let (w, h) = (self.state.width, self.state.height);
        self.replace_pixels(w, h, |p| p.remapped(w, h, |x, y| (w - 1 - x, y)), |s| s.remapped(w, h, |x, y| (w - 1 - x, y)));
    }

    pub fn flip_vertical(&mut self) {
        self.checkpoint("Flip vertical");
        let (w, h) = (self.state.width, self.state.height);
        self.replace_pixels(w, h, |p| p.remapped(w, h, |x, y| (x, h - 1 - y)), |s| s.remapped(w, h, |x, y| (x, h - 1 - y)));
    }

    /// Rotate a quarter turn, clockwise or anticlockwise.
    pub fn rotate_quarter(&mut self, clockwise: bool) {
        self.checkpoint(if clockwise { "Rotate 90° clockwise" } else { "Rotate 90° anticlockwise" });
        let (w, h) = (self.state.width, self.state.height);
        let from = move |x: i32, y: i32| if clockwise { (y, h - 1 - x) } else { (w - 1 - y, x) };
        self.replace_pixels(h, w, |p| p.remapped(h, w, from), |s| s.remapped(h, w, from));
    }

    /// Stretch or shrink the whole image, every layer and the selection
    /// with it, to a new size.
    pub fn scale_image(&mut self, w: i32, h: i32, filter: Filter) -> bool {
        let (w, h) = (w.max(1), h.max(1));
        if (w, h) == (self.state.width, self.state.height) {
            return false;
        }
        self.checkpoint("Scale image");
        self.replace_pixels(w, h, |p| resample::scale_layer(p, w, h, filter), |s| resample::scale_selection(s, w, h, filter));
        true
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
        self.reframe("Trim to content", b.width(), b.height(), -b.x0, -b.y0);
        true
    }

    /// Crop the canvas to the bounding box of the selection.
    pub fn crop_to_selection(&mut self) -> bool {
        let Some(b) = self.state.selection.as_ref().map(|s| s.bounds()) else { return false };
        if b.is_empty() || b == self.bounds() {
            return false;
        }
        self.reframe("Crop to selection", b.width(), b.height(), -b.x0, -b.y0);
        true
    }

    // ----- colour space -------------------------------------------------

    /// Say the pixels are in another colour space than was thought. Their
    /// numbers stay as they are, so the image changes its look.
    pub fn assign_space(&mut self, space: ColorSpace) -> bool {
        if space == self.state.space {
            return false;
        }
        self.checkpoint(format!("Assign {}", space.name()));
        self.state.space = space;
        self.damage_all();
        true
    }

    /// Move the image into another colour space, changing the numbers so
    /// that it keeps its look as far as the new space can hold it. Each
    /// layer is converted on its own, so layers that are blended other than
    /// normally, or are partly transparent, can come out slightly different
    /// where they overlap.
    pub fn convert_space(&mut self, space: ColorSpace) -> bool {
        let Some(convert) = self.state.space.converter_to(&space) else { return false };
        self.checkpoint(format!("Convert to {}", space.name()));
        for layer in &mut self.state.layers {
            layer.pixels = convert.layer(&layer.pixels);
        }
        self.state.space = space;
        self.damage_all();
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
    fn a_withdrawn_step_gives_redo_back() {
        let mut d = Document::new(1, "x", 64, 64, None);
        d.checkpoint("one");
        d.active_layer_mut().pixels.put(1, 1, red().to_px());
        d.checkpoint("two");
        d.active_layer_mut().pixels.put(2, 2, red().to_px());
        assert!(d.undo());
        assert_eq!(d.redo_label(), Some("two"));
        // A step begun and given up (a click with the move tool, say).
        let before = d.revision();
        d.mark_saved();
        d.checkpoint("nothing");
        assert_eq!(d.redo_label(), None);
        assert!(d.is_modified());
        d.discard_checkpoint();
        assert_eq!((d.redo_label(), d.undo_label(), d.is_modified()), (Some("two"), Some("one"), false));
        // Even so, something happened.
        assert_ne!(d.revision(), before);
        assert!(d.redo());
        assert_eq!(d.active_layer().pixels.get(2, 2), red().to_px());
        // A step that stays takes redo away for good.
        assert!(d.undo());
        d.checkpoint("three");
        d.checkpoint("four");
        d.discard_checkpoint();
        assert_eq!((d.redo_label(), d.undo_label()), (None, Some("three")));
    }

    #[test]
    fn history_lists_the_steps_and_jumps_between_them() {
        let mut d = Document::new(1, "x", 64, 64, None);
        d.fill_layer(red());
        d.add_layer();
        d.select_all();
        d.clear_layer();
        assert_eq!(d.undo_labels().collect::<Vec<_>>(), ["Fill layer", "Add layer", "Select all", "Clear selection"]);
        assert_eq!(d.go_to(1), -3);
        assert_eq!((d.undo_depth(), d.state.layers.len(), d.selection().is_none()), (1, 1, true));
        assert_eq!(d.redo_labels().collect::<Vec<_>>(), ["Add layer", "Select all", "Clear selection"]);
        assert_eq!(d.go_to(3), 2);
        assert_eq!((d.state.layers.len(), d.selection().is_some()), (2, true));
        // Asking for more than there is goes as far as there is.
        assert_eq!(d.go_to(10), 1);
        assert_eq!(d.go_to(0), -4);
        assert!(d.active_layer().pixels.is_blank() && !d.history_trimmed());
        d.undo_limit = 2;
        d.go_to(4);
        d.add_layer();
        assert!(d.history_trimmed());
        assert_eq!(d.undo_labels().collect::<Vec<_>>(), ["Clear selection", "Add layer"]);
    }

    #[test]
    fn effects_are_one_undo_step_on_the_active_layer() {
        let mut d = Document::new(1, "x", 100, 80, Some(Rgba::WHITE));
        let depth = d.undo_depth();
        assert!(!d.apply_effect(&Effect::Invert), "the paint layer is empty");
        assert_eq!(d.undo_depth(), depth);
        d.state.active = 0;
        d.set_selection(Some(Selection::from_rect(100, 80, IRect::new(10, 10, 50, 40))), "Select");
        d.take_damage();
        assert!(d.apply_effect(&Effect::Invert));
        assert_eq!(d.undo_label(), Some("Invert colours"));
        assert_eq!((d.active_layer().pixels.get(20, 20), d.active_layer().pixels.get(60, 20)), (Rgba::BLACK.to_px(), Rgba::WHITE.to_px()));
        assert!(!d.take_damage().rect.is_empty());
        d.undo();
        assert_eq!(d.active_layer().pixels.get(20, 20), Rgba::WHITE.to_px());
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
    fn selection_steps_undo_without_marking_the_image_changed() {
        let mut d = Document::new(1, "x", 200, 100, None);
        d.select_all();
        assert!(d.selection().is_some() && !d.is_modified());
        d.invert_selection();
        assert!(d.selection().is_none(), "everything inverted is nothing, which is no selection");
        assert_eq!(d.undo_depth(), 2);
        assert!(!d.deselect() && d.undo_depth() == 2, "deselecting nothing is not a step");
        d.undo();
        d.undo();
        assert!(d.selection().is_none() && !d.is_modified());
        d.redo();
        assert!(d.selection().is_some() && !d.is_modified());

        // A real edit in between still counts, in both directions.
        d.checkpoint("paint");
        d.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 10, 10), red().to_px());
        assert!(d.is_modified());
        d.mark_saved();
        d.deselect();
        assert!(!d.is_modified());
        d.undo();
        assert!(!d.is_modified());
        d.undo();
        assert!(d.is_modified(), "the paint that was saved is gone");
        d.redo();
        assert!(!d.is_modified());

        // With no selection, inverting selects everything; areas combine.
        let mut d = Document::new(1, "x", 200, 100, None);
        d.invert_selection();
        assert_eq!(d.selection().unwrap().bounds(), d.bounds());
        d.select(Selection::from_rect(200, 100, IRect::new(0, 0, 150, 100)), SelectOp::Subtract, "s");
        assert_eq!(d.selection().unwrap().bounds(), IRect::new(150, 0, 200, 100));
        d.deselect();
        assert!(!d.select(Selection::from_rect(200, 100, IRect::new(0, 0, 9, 9)), SelectOp::Intersect, "s"));
        assert!(d.select(Selection::from_rect(200, 100, IRect::new(0, 0, 9, 9)), SelectOp::Add, "s"));
    }

    #[test]
    fn clear_fill_cut_and_paste_follow_the_selection() {
        let mut d = Document::new(1, "x", 200, 100, None);
        d.active_layer_mut().pixels.fill(red().to_px());
        d.set_selection(Some(Selection::from_rect(200, 100, IRect::new(20, 10, 80, 60))), "select");
        d.take_damage();
        d.clear_layer();
        assert_eq!((d.active_layer().pixels.get(30, 30), d.active_layer().pixels.get(100, 30)), (PX_ZERO, red().to_px()));
        assert_eq!(d.take_damage().rect, IRect::new(20, 10, 80, 60));
        let blue = Rgba::rgb(0.0, 0.0, 1.0);
        d.fill_layer(blue);
        assert_eq!((d.active_layer().pixels.get(30, 30), d.active_layer().pixels.get(100, 30)), (blue.to_px(), red().to_px()));

        // Cut takes the pixels and remembers where they were.
        let clip = d.cut().unwrap();
        assert_eq!((clip.pixels.width(), clip.pixels.height(), clip.origin), (60, 50, [20, 10]));
        assert_eq!(clip.pixels.get(0, 0), blue.to_px());
        assert_eq!(d.active_layer().pixels.get(30, 30), PX_ZERO);
        assert!(d.copy().is_none(), "nothing is left there to copy");

        // Pasting makes a layer with them in the same place, deselected.
        d.paste(&clip);
        assert_eq!(d.state.layers.len(), 2);
        assert_eq!((d.active_layer().name.as_str(), d.state.active), ("Pasted", 1));
        assert_eq!((d.active_layer().pixels.get(20, 10), d.active_layer().pixels.get(19, 10)), (blue.to_px(), PX_ZERO));
        assert!(d.selection().is_none());
        d.undo();
        assert!(d.state.layers.len() == 1 && d.selection().is_some());

        // In an image too small to hold them where they were, they are centred.
        let mut small = Document::new(2, "y", 70, 70, None);
        small.paste(&clip);
        assert_eq!(small.active_layer().pixels.content_bounds(), IRect::new(5, 10, 65, 60));
        // Without a selection the whole layer's contents are copied.
        assert_eq!(small.copy().unwrap().origin, [5, 10]);
    }

    #[test]
    fn the_selection_follows_the_canvas() {
        let mut d = Document::new(1, "x", 200, 100, None);
        d.active_layer_mut().pixels.fill(red().to_px());
        d.set_selection(Some(Selection::from_rect(200, 100, IRect::new(20, 10, 80, 60))), "select");
        d.flip_horizontal();
        assert_eq!(d.selection().unwrap().bounds(), IRect::new(120, 10, 180, 60));
        d.rotate_quarter(true);
        assert_eq!(d.selection().unwrap().bounds(), IRect::new(40, 120, 90, 180));
        d.rotate_quarter(false);
        d.resize_canvas(300, 200, 50, 50);
        assert_eq!(d.selection().unwrap().bounds(), IRect::new(170, 60, 230, 110));
        assert!(d.crop_to_selection());
        assert_eq!((d.width(), d.height()), (60, 50));
        assert_eq!(d.selection().unwrap().bounds(), d.bounds());
        assert_eq!(d.active_layer().pixels.get(0, 0), red().to_px());
        assert!(!d.crop_to_selection(), "already cropped");
        // Shrinking the canvas away from the selection drops it.
        d.undo();
        d.resize_canvas(100, 100, 0, 0);
        assert!(d.selection().is_none());
        // Select what is on a layer.
        let mut d = Document::new(1, "x", 200, 100, None);
        assert!(!d.select_layer_content());
        d.active_layer_mut().pixels.fill_rect(IRect::new(5, 5, 50, 20), red().to_px());
        assert!(d.select_layer_content());
        assert_eq!(d.selection().unwrap().bounds(), IRect::new(5, 5, 50, 20));
    }

    #[test]
    fn colour_spaces_convert_assign_and_undo() {
        use crate::colorspace::Standard;
        let p3 = ColorSpace::standard(Standard::DisplayP3);
        let mut d = Document::new(1, "x", 200, 100, Some(Rgba::WHITE));
        assert!(d.state.space.is_srgb());
        d.fill_layer(red());
        d.take_damage();
        assert!(!d.convert_space(ColorSpace::srgb()) && !d.assign_space(ColorSpace::srgb()), "nothing to do");

        // Converting changes the numbers and keeps the look.
        assert!(d.convert_space(p3.clone()));
        assert_eq!(d.undo_label(), Some("Convert to Display P3"));
        assert_eq!(d.take_damage().rect, d.bounds());
        let stored = d.active_layer().pixels.get(5, 5);
        assert_eq!(stored, p3.color_from_srgb(red()).to_px());
        assert_ne!(stored, red().to_px());
        assert_eq!(d.state.layers[0].pixels.get(5, 5), Rgba::WHITE.to_px(), "white is white in both");
        let shown = p3.color_to_srgb(Rgba::from_premul(sample_merged(d.source(), 5, 5)));
        assert!((shown.r - 1.0).abs() < 1e-3 && shown.g < 1e-3 && shown.b < 1e-3, "{shown:?}");

        // Colours given to the document are sRGB whatever space it is in.
        d.fill_layer(Rgba::rgb(0.0, 1.0, 0.0));
        assert_eq!(d.active_layer().pixels.get(5, 5), p3.color_from_srgb(Rgba::rgb(0.0, 1.0, 0.0)).to_px());
        d.undo();

        // Assigning keeps the numbers and changes the look.
        assert!(d.assign_space(ColorSpace::srgb()));
        assert_eq!(d.active_layer().pixels.get(5, 5), stored);
        d.undo();
        assert_eq!(d.state.space, p3);
        d.take_damage();
        d.undo();
        assert!(d.state.space.is_srgb());
        assert_eq!(d.active_layer().pixels.get(5, 5), red().to_px());
        assert_eq!(d.take_damage().rect, d.bounds(), "the whole image is shown anew");
        d.redo();
        assert_eq!(d.state.space, p3);

        // Copies remember their space and are converted where they land.
        let clip = d.copy().unwrap();
        assert_eq!(clip.space, p3);
        let mut plain = Document::new(2, "y", 200, 100, None);
        plain.paste(&clip);
        let pasted = plain.active_layer().pixels.get(5, 5);
        assert!(pasted[0] >= 65500 && pasted[1] <= 40 && pasted[2] <= 40, "{pasted:?}");
        d.paste(&clip);
        assert_eq!(d.active_layer().pixels.get(5, 5), stored, "untouched between images of one space");

        // New images are made in the space asked for.
        let wide = Document::new_in(3, "z", 64, 64, Some(red()), p3.clone());
        assert_eq!(wide.state.space, p3);
        assert_eq!(wide.state.layers[0].pixels.get(1, 1), stored);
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

    #[test]
    fn scaling_the_image_takes_layers_and_selection_along() {
        let mut d = Document::new(1, "x", 200, 100, Some(Rgba::WHITE));
        d.active_layer_mut().pixels.fill_rect(IRect::new(40, 20, 100, 60), red().to_px());
        d.set_selection(Some(Selection::from_rect(200, 100, IRect::new(40, 20, 100, 60))), "Select");
        d.take_damage();
        let before = d.revision();
        assert!(!d.scale_image(200, 100, Filter::Cubic));
        assert_eq!(d.revision(), before);
        assert!(d.scale_image(400, 300, Filter::Cubic));
        assert_ne!(d.revision(), before);
        assert_eq!((d.width(), d.height()), (400, 300));
        assert!(d.take_damage().resized);
        assert_eq!(d.undo_label(), Some("Scale image"));
        assert_eq!(d.state.layers[0].pixels.get(399, 299), Rgba::WHITE.to_px());
        assert_eq!(d.active_layer().pixels.get(140, 120), red().to_px());
        assert_eq!(d.active_layer().pixels.get(40, 120), PX_ZERO);
        let sel = d.selection().unwrap();
        assert_eq!((sel.width(), sel.height()), (400, 300));
        assert_eq!((sel.get(140, 120), sel.get(40, 120)), (255, 0));
        assert!(d.undo());
        assert_eq!((d.width(), d.height()), (200, 100));
        assert_eq!(d.active_layer().pixels.get(70, 40), red().to_px());
        assert_eq!(d.selection().unwrap().bounds(), IRect::new(40, 20, 100, 60));
    }
}
