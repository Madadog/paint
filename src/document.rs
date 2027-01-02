//! The document model: a stack of layers, the stroke currently being drawn,
//! and undo history.
//!
//! Undo works by snapshotting the whole [`DocState`]. Because layers are
//! copy-on-write tile grids, a snapshot costs one pointer per tile and shares
//! all pixel data that the following edit leaves alone.

use crate::anim::{Cel, Frame, Tag};
use crate::blend::{BlendMode, blend, blend_at};
use crate::brush::retouch::Tone;
use crate::brush::ridges::{Patch, Ridges};
use crate::brush::wet::Wet;
use crate::color::{PX_ZERO, Rgba, f_to_px, px_to_f, scale_pf};
use crate::colorspace::ColorSpace;
use crate::composite::{self, Source, Work, merge_stroke_tile};
use crate::filters::{Effect, place_in};
use crate::haste::Ground;
use crate::indexed::Indexed;
use crate::kept::Kept;
use crate::layers::Picks;
use crate::likeness::Cast;
use crate::live::{self, Live, LiveFilter};
use crate::looks::{self, Style};
use crate::paper;
use crate::resample::{self, Filter};
use crate::rulers::Ruler;
use crate::selection::{self, MaskTile, Reshape, SelectOp, Selection};
use crate::sound::Sound;
use crate::symmetry::{Arm, Symmetry};
use crate::tilemap::{Reframe, TileEditing, Tilemap, Tileset};
use crate::tiles::{IRect, TILE, TILE_AREA, TileLayer, tile_rect};
use crate::timelapse::Recording;
use crate::vector::{Affine, Vector};
use eframe::egui::{Vec2, vec2};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

pub type DocId = u64;

/// The deepest a layer can sit inside groups.
pub const MAX_DEPTH: u8 = 8;

/// A picture that says how much of its layer shows: all of it where the
/// picture is white or has nothing on it, none of it where it is black.
/// Being a picture, every tool that paints can work on it.
#[derive(Clone)]
pub struct LayerMask {
    pub pixels: TileLayer,
    /// Switched off, the layer shows as if it had no mask.
    pub on: bool,
}

/// What makes a row of the layer list a group.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Group {
    /// The group's layers blend among themselves only. Otherwise they
    /// blend with what lies below the group as if they were not in one,
    /// unless the group needs a picture of its own to work on: because
    /// it is partly transparent, blended other than normally, masked, or
    /// shown through filters.
    pub isolate: bool,
    /// Its layers are hidden in the layer list.
    pub folded: bool,
}

#[derive(Clone)]
pub struct Layer {
    pub id: u64,
    pub name: String,
    pub visible: bool,
    pub opacity: f32,
    pub blend: BlendMode,
    /// Painting keeps the layer's existing transparency.
    pub alpha_lock: bool,
    /// Nothing about the row's picture can be changed, nor about what it
    /// holds if it is a group.
    pub locked: bool,
    /// A colour to know the row by: see [`crate::layers::LABELS`]. 0 is none.
    pub label: u8,
    /// The layer's paint. A group has none of its own.
    pub pixels: TileLayer,
    pub mask: Option<LayerMask>,
    /// A group holds the rows below it that are one deeper than it is.
    pub group: Option<Group>,
    /// How many groups the row is inside.
    pub depth: u8,
    /// Shapes the layer's paint is made from. While it has them, the
    /// paint is theirs: it is painted afresh whenever they change, and
    /// nothing else may paint on it.
    pub vector: Option<Arc<Vector>>,
    /// What the row does to the colours of all that is below it. Such a row
    /// has no paint, and no more than a mask to say where it works.
    pub adjust: Option<Effect>,
    /// The layer shows only where the layer it is clipped to has paint: see
    /// [`DocState::clip_base`].
    pub clip: bool,
    /// Tiles the layer's paint is put together from. They can be painted
    /// on: see [`Document::absorb_tiles`].
    pub map: Option<Arc<Tilemap>>,
    /// The layer shows the same picture in every frame.
    pub still: bool,
    /// The layer's picture in each frame, if there is more than one frame
    /// and it is not still. The current frame's is out of date: see `anim.rs`.
    pub cels: Vec<Cel>,
    /// Shadows, outlines and the like, made from what the row shows.
    pub style: Option<Arc<Style>>,
    /// What the layer's paint is shown through.
    pub live: Option<Arc<Live>>,
    /// The row is the selection being painted, and the row to go back to
    /// after has this id: see `quickmask.rs`.
    pub quick: Option<u64>,
}

impl Layer {
    /// Whether the row has paint of its own: a group and an adjustment
    /// have none.
    pub fn has_paint(&self) -> bool {
        self.group.is_none() && self.adjust.is_none() && self.quick.is_none()
    }

    /// Whether layers above the row can be clipped to it.
    pub fn can_be_clip_base(&self) -> bool {
        !self.clip && self.adjust.is_none() && self.quick.is_none()
    }

    /// The mask, if it is there and switched on.
    pub fn mask_on(&self) -> Option<&TileLayer> {
        self.mask.as_ref().filter(|m| m.on).map(|m| &m.pixels)
    }

    /// Whether a group is laid down as one picture.
    pub fn isolated(&self) -> bool {
        self.group.is_some_and(|g| g.isolate)
            || self.opacity < 1.0
            || self.blend != BlendMode::Normal
            || self.mask_on().is_some()
            || self.live_on().is_some()
    }

    /// Whether the row has the same settings as another: everything but the
    /// two pictures.
    pub fn set_alike(&self, b: &Layer) -> bool {
        self.id == b.id
            && self.visible == b.visible
            && self.opacity == b.opacity
            && self.blend == b.blend
            && self.depth == b.depth
            && self.clip == b.clip
            && self.adjust == b.adjust
            && self.style == b.style
            && self.live == b.live
            && self.mask.as_ref().map(|m| m.on) == b.mask.as_ref().map(|m| m.on)
            && self.group.map(|g| g.isolate) == b.group.map(|g| g.isolate)
    }

    /// One of the layer's two pictures: its paint, or its mask.
    pub fn picture(&self, mask: bool) -> Option<&TileLayer> {
        match mask {
            true => self.mask.as_ref().map(|m| &m.pixels),
            false => self.has_paint().then_some(&self.pixels),
        }
    }

    pub fn picture_mut(&mut self, mask: bool) -> Option<&mut TileLayer> {
        match mask {
            true => self.mask.as_mut().map(|m| &mut m.pixels),
            false => self.has_paint().then_some(&mut self.pixels),
        }
    }
}

/// A step of the active row up or down the layer list.
struct LayerMove {
    /// The rows to turn round, and by how much.
    rows: std::ops::RangeInclusive<usize>,
    turn: usize,
    /// The change of depth for the row and all it holds.
    deeper: i8,
    /// A group to unfold: the one the row goes into.
    unfold: Option<usize>,
    /// Where the row ends up.
    active: usize,
}

/// One of a document's pictures, by the id of its layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Target {
    pub layer: u64,
    pub mask: bool,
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
    /// Files of the image keep all 16 bits of each channel, where their
    /// type can hold them, instead of 8.
    pub deep: bool,
    /// How many pixels go to an inch on paper, if that is known.
    pub ppi: Option<f32>,
    /// The frames of an animation. An image that is none has one.
    pub frames: Vec<Frame>,
    /// The frame whose paint is in the layers.
    pub frame: usize,
    pub tags: Vec<Tag>,
    /// What is heard while the frames play.
    pub sounds: Vec<Sound>,
    /// The tiles that layers are made from.
    pub tilesets: Vec<Arc<Tileset>>,
    /// The palette that all paint keeps to, if the image has one.
    pub indexed: Option<Arc<Indexed>>,
    /// The lines to draw by.
    pub rulers: Vec<Ruler>,
    /// Selections put by.
    pub kept: Vec<Kept>,
}

impl DocState {
    /// Some layers flattened as if they were all there is.
    pub(crate) fn flattened(&self, layers: Vec<Layer>) -> TileLayer {
        composite::flatten_to_layer(Source { state: &DocState { layers, active: 0, ..self.clone() }, overlay: None })
    }

    pub fn bounds(&self) -> IRect {
        IRect::from_size(self.width, self.height)
    }

    /// The lowest row that belongs to the one at `index`: itself, or the
    /// bottom of what a group holds.
    pub fn unit_start(&self, index: usize) -> usize {
        let depth = self.layers[index].depth;
        let mut start = index;
        if self.layers[index].group.is_some() {
            while start > 0 && self.layers[start - 1].depth > depth {
                start -= 1;
            }
        }
        start
    }

    /// The groups a row is in, the innermost first.
    pub fn groups_over(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(self.parent(index), |g| self.parent(*g))
    }

    /// The group a row is in.
    pub fn parent(&self, index: usize) -> Option<usize> {
        let depth = self.layers[index].depth;
        (index + 1..self.layers.len()).find(|&i| self.layers[i].depth < depth).filter(|_| depth > 0)
    }

    /// The next row below at the same depth in the same group, if any.
    pub fn sibling_below(&self, index: usize) -> Option<usize> {
        let depth = self.layers[index].depth;
        self.unit_start(index).checked_sub(1).filter(|&i| self.layers[i].depth == depth)
    }

    /// The row that this one is clipped to: the nearest below it in its
    /// group that is not clipped itself. A row marked as clipped that has
    /// none shows as if it were not.
    pub fn clip_base(&self, index: usize) -> Option<usize> {
        if !self.layers[index].clip {
            return None;
        }
        let mut at = self.sibling_below(index)?;
        while self.layers[at].clip {
            at = self.sibling_below(at)?;
        }
        self.layers[at].can_be_clip_base().then_some(at)
    }

    /// Whether a row shows in the image: it, what it is clipped to, and
    /// every group round it.
    pub fn shown(&self, index: usize) -> bool {
        self.layers[index].visible
            && self.clip_base(index).is_none_or(|b| self.layers[b].visible)
            && self.parent(index).is_none_or(|p| self.shown(p))
    }

    /// Make the depths ones a tree of groups can have: a row is at most
    /// one deeper than the row above it, and then only below a group.
    pub fn tidy(&mut self) {
        let mut most = 0;
        for layer in self.layers.iter_mut().rev() {
            layer.depth = layer.depth.min(most).min(MAX_DEPTH);
            most = layer.depth + layer.group.is_some() as u8;
        }
        self.active = self.active.min(self.layers.len().saturating_sub(1));
    }
}

/// How much of a layer a pixel of its mask lets through: the pixel's
/// lightness as it would be on white paper.
#[inline(always)]
pub fn mask_cover(m: crate::color::Px) -> f32 {
    if m[3] == 0 {
        return 1.0;
    }
    let p = px_to_f(m);
    (0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2] + (1.0 - p[3])).clamp(0.0, 1.0)
}

/// A mask's picture with white wherever it had nothing: the same mask,
/// in a form that adjustments can work on.
pub fn mask_on_white(mask: &TileLayer) -> TileLayer {
    let mut out = mask.clone();
    let white = Arc::new([[65535u16; 4]; TILE_AREA]);
    for ty in 0..mask.tiles_high() {
        for tx in 0..mask.tiles_wide() {
            match mask.tile(tx, ty) {
                None => out.set_tile(tx, ty, Some(white.clone())),
                Some(tile) if tile.iter().all(|p| p[3] == 65535) => {}
                Some(_) => {
                    for p in out.tile_mut(tx, ty).iter_mut() {
                        let rest = 65535 - p[3];
                        *p = [p[0] + rest, p[1] + rest, p[2] + rest, 65535];
                    }
                }
            }
        }
    }
    out
}

/// A layer's paint as its mask lets it show.
fn masked(pixels: &TileLayer, mask: &TileLayer) -> TileLayer {
    let mut out = pixels.clone();
    for ty in 0..pixels.tiles_high() {
        for tx in 0..pixels.tiles_wide() {
            let (Some(_), Some(cover)) = (pixels.tile(tx, ty), mask.tile(tx, ty)) else { continue };
            if cover.iter().all(|m| mask_cover(*m) >= 1.0) {
                continue;
            }
            for (p, m) in out.tile_mut(tx, ty).iter_mut().zip(cover.iter()) {
                if p[3] != 0 {
                    *p = f_to_px(scale_pf(px_to_f(*p), mask_cover(*m)));
                }
            }
        }
    }
    let all = out.bounds();
    out.compact(all);
    out
}

/// The paint of two layers as one: each as its mask lets it show, the
/// upper laid on the lower, or its adjustment worked on it.
fn merged(upper: &Layer, lower: &Layer, space: &ColorSpace) -> TileLayer {
    let seen = |layer: &Layer| match layer.mask_on() {
        Some(mask) => masked(&layer.pixels, mask),
        None => layer.pixels.clone(),
    };
    let mut out = seen(lower);
    let op = upper.opacity.min(1.0);
    if let Some(change) = upper.adjust.as_ref().and_then(|e| e.change(space)) {
        for ty in 0..out.tiles_high() {
            for tx in 0..out.tiles_wide() {
                if out.tile(tx, ty).is_none() {
                    continue;
                }
                let cover = upper.mask_on().and_then(|m| m.tile(tx, ty));
                for (i, p) in out.tile_mut(tx, ty).iter_mut().enumerate() {
                    if p[3] != 0 {
                        let through = op * cover.map_or(1.0, |m| mask_cover(m[i]));
                        *p = f_to_px(composite::adjust(px_to_f(*p), place_in(tx, ty, i), &change, through, upper.blend));
                    }
                }
            }
        }
        return out;
    }
    let from = seen(upper);
    for ty in 0..from.tiles_high() {
        for tx in 0..from.tiles_wide() {
            let Some(src) = from.tile(tx, ty) else { continue };
            // Clipped to the lower layer, the upper one adds nothing to
            // where that has paint.
            let atop = upper.clip && !lower.clip;
            if atop && out.tile(tx, ty).is_none() {
                continue;
            }
            let dst = out.tile_mut(tx, ty);
            for (i, (d, s)) in dst.iter_mut().zip(src.iter()).enumerate() {
                if s[3] != 0 {
                    let over = scale_pf(px_to_f(*s), op);
                    *d = f_to_px(blend_at(px_to_f(*d), over, upper.blend, atop, || place_in(tx, ty, i)));
                }
            }
        }
    }
    out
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
    /// Nothing is laid down: what is there is made lighter, darker…
    Touch(Tone),
}

/// A stroke in progress. Paint is accumulated in `buf` and composited onto
/// the layer at `opacity`, so overlapping dabs within one stroke never exceed
/// the stroke opacity. It is baked into the layer when the stroke ends.
///
/// Until then the stroke is provisional: nothing is recorded for undo, and
/// [`Document::cancel_stroke`] leaves the document exactly as it was. Shape
/// previews rely on that — they are strokes that are redrawn as the pointer
/// moves and only ended when the button comes up.
#[derive(Clone)]
pub struct StrokeOverlay {
    pub layer: usize,
    /// The stroke is on the layer's mask, not on its paint.
    pub on_mask: bool,
    pub buf: TileLayer,
    pub opacity: f32,
    pub mode: StrokeMode,
    pub alpha_lock: bool,
    /// Paint lands only where this allows: the selection when the stroke began.
    pub mask: Option<Arc<Selection>>,
    /// The picture as it was before the stroke. Direct brushes edit the
    /// picture itself, so this is what cancelling restores and undo goes
    /// back to.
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
    /// The number of that state: see [`Document::version`].
    version: u64,
    /// What was wet then.
    wet: Option<Box<Wet>>,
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
    /// Edits go to the active layer's mask, if it has one, and not to
    /// its paint.
    pub edit_mask: bool,
    /// What painting on a layer of tiles does to them: also a setting.
    pub tile_editing: TileEditing,
    /// The canvas repeats across and down, for patterns that join up with
    /// themselves: pixel tools that leave on one side come in on the other.
    pub wrap: [bool; 2],
    /// The colours of the palette that the image's file came with.
    pub file_palette: Option<Vec<Rgba>>,
    /// How it came to be, if that is being recorded.
    pub recording: Option<Arc<Recording>>,
    undo: Vec<UndoEntry>,
    redo: Vec<UndoEntry>,
    /// What could be redone before the latest step was taken, kept in
    /// case that step is withdrawn.
    withdrawn: Vec<UndoEntry>,
    pub undo_limit: usize,
    damage: IRect,
    /// Those that layer effects went by when it was last shown.
    boxes: Vec<(u64, IRect)>,
    resized: bool,
    /// Which state the image is in. Every step leads to a state never
    /// numbered before, and undo goes back to the number along with the
    /// state; a step that files do not record keeps the number it finds.
    version: u64,
    next_version: u64,
    /// The state the image's file holds.
    saved_version: u64,
    /// Counts every step taken, undone, redone or withdrawn.
    revision: u64,
    /// Steps dropped off the far end of the undo history.
    forgotten: usize,
    pub(crate) next_layer_id: u64,
    /// The rows of the layer list picked beside the active one.
    pub(crate) picks: Picks,
    next_stroke: u64,
    coalesce: Option<(u64, Instant)>,
    /// How high thick paint stands on the layers.
    pub(crate) ridges: Ridges,
    /// Paint that is still wet.
    pub(crate) wet: Option<Box<Wet>>,
}

/// What a mask lets show, as a selection.
fn covered(mask: &TileLayer) -> Selection {
    Selection::from_fn(mask.width(), mask.height(), mask.bounds(), |x, y| (mask_cover(mask.get(x, y)) * 255.0 + 0.5) as u8)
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
            // Should the image become an animation, this stays put.
            doc.push_layer("Background", pixels).still = true;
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
                deep: false,
                ppi: None,
                frames: vec![Frame::default()],
                frame: 0,
                tags: Vec::new(),
                sounds: Vec::new(),
                tilesets: Vec::new(),
                indexed: None,
                rulers: Vec::new(),
                kept: Vec::new(),
            },
            overlay: None,
            symmetry: Symmetry::default(),
            edit_mask: false,
            tile_editing: TileEditing::default(),
            wrap: [false; 2],
            file_palette: None,
            recording: None,
            undo: Vec::new(),
            redo: Vec::new(),
            withdrawn: Vec::new(),
            undo_limit: 100,
            damage: IRect::EMPTY,
            boxes: Vec::new(),
            resized: true,
            version: 0,
            next_version: 1,
            saved_version: 0,
            revision: 0,
            forgotten: 0,
            next_layer_id: 1,
            picks: Picks::default(),
            next_stroke: 1,
            coalesce: None,
            ridges: Ridges::default(),
            wet: None,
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
            locked: false,
            label: 0,
            pixels,
            mask: None,
            group: None,
            depth: 0,
            vector: None,
            adjust: None,
            clip: false,
            map: None,
            still: false,
            cels: Vec::new(),
            style: None,
            live: None,
            quick: None,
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

    // ----- what edits go to ---------------------------------------------

    /// Edits are going to the active layer's mask: because that is what
    /// was asked for, or because the layer is a group or an adjustment,
    /// which has nothing else to edit.
    pub fn editing_mask(&self) -> bool {
        let layer = self.active_layer();
        layer.mask.is_some() && (self.edit_mask || !layer.has_paint())
    }

    /// Whether there is a picture to paint on: a group has only its
    /// mask, and so has a layer of shapes, whose paint is theirs.
    pub fn paintable(&self) -> bool {
        let layer = self.active_layer();
        ((layer.has_paint() && layer.vector.is_none()) || self.editing_mask()) && !self.locked()
    }

    /// Whether there is a picture to read from: a group has only its mask.
    pub fn has_picture(&self) -> bool {
        self.active_layer().has_paint() || self.editing_mask()
    }

    /// The shapes of the active layer, if it is one of shapes and they
    /// are what is being worked on.
    pub fn active_vector(&self) -> Option<&Arc<Vector>> {
        self.active_layer().vector.as_ref().filter(|_| !self.editing_mask())
    }

    /// Whether what is edited shows in the image.
    pub fn target_shown(&self) -> bool {
        self.state.shown(self.state.active.min(self.state.layers.len() - 1))
    }

    /// The picture edits go to: the active layer's paint, or its mask.
    pub fn target(&self) -> &TileLayer {
        let layer = self.active_layer();
        match &layer.mask {
            Some(mask) if self.editing_mask() => &mask.pixels,
            _ => &layer.pixels,
        }
    }

    pub fn target_mut(&mut self) -> &mut TileLayer {
        let mask = self.editing_mask();
        let layer = self.active_layer_mut();
        match &mut layer.mask {
            Some(m) if mask => &mut m.pixels,
            _ => &mut layer.pixels,
        }
    }

    /// Whether painting has to keep the transparency of what it lands on.
    pub fn target_lock(&self) -> bool {
        !self.editing_mask() && self.active_layer().alpha_lock
    }

    /// The picture edits go to, in a form that outlives a change of
    /// active layer.
    pub fn active_target(&self) -> Target {
        Target { layer: self.active_layer().id, mask: self.editing_mask() }
    }

    pub fn picture(&self, target: Target) -> Option<&TileLayer> {
        self.state.layers.iter().find(|l| l.id == target.layer)?.picture(target.mask)
    }

    pub fn picture_mut(&mut self, target: Target) -> Option<&mut TileLayer> {
        self.state.layers.iter_mut().find(|l| l.id == target.layer)?.picture_mut(target.mask)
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
        let mut rect = self.damage;
        // A stroke changes one layer, and other things may change any.
        let reach = self.overlay.as_ref().map_or_else(|| self.state.reach(), |ov| self.state.reach_of(ov.layer, true));
        if !rect.is_empty() {
            let boxes = looks::boxes(&self.state, self.overlay.as_ref());
            if boxes != self.boxes {
                rect = self.bounds();
                self.boxes = boxes;
            }
        }
        if reach > 0 && !rect.is_empty() {
            rect = IRect::new(rect.x0 - reach, rect.y0 - reach, rect.x1 + reach, rect.y1 + reach).intersect(self.bounds());
        }
        let d = Damage { rect, resized: self.resized };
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
        self.dry();
        self.coalesce = None;
        let state = self.state.clone();
        self.push_undo(label.into(), state, false);
    }

    /// A checkpoint for a step that changes only the selection. Such steps
    /// can be undone like any other but do not make the image count as
    /// changed, since files do not hold the selection.
    pub fn checkpoint_selection(&mut self, label: impl Into<String>) {
        self.cancel_stroke();
        self.dry();
        self.coalesce = None;
        let state = self.state.clone();
        self.push_undo(label.into(), state, true);
    }

    /// Like [`Self::checkpoint`], but repeated calls with the same `key` in
    /// quick succession (a slider being dragged) collapse into one undo step.
    pub fn checkpoint_coalesced(&mut self, label: &str, key: u64) {
        self.cancel_stroke();
        self.dry();
        let now = Instant::now();
        if let Some((k, at)) = self.coalesce
            && k == key
            && now.duration_since(at).as_secs_f32() < 1.0
        {
            self.coalesce = Some((key, now));
            self.new_version();
            self.revision += 1;
            return;
        }
        let state = self.state.clone();
        self.push_undo(label.to_owned(), state, false);
        self.coalesce = Some((key, now));
    }

    fn new_version(&mut self) {
        self.version = self.next_version;
        self.next_version += 1;
    }

    fn push_undo(&mut self, label: String, state: DocState, quiet: bool) {
        self.undo.push(UndoEntry { label, state, version: self.version, wet: None });
        if self.undo.len() > self.undo_limit.max(1) {
            let extra = self.undo.len() - self.undo_limit.max(1);
            self.undo.drain(..extra);
            self.forgotten += extra;
        }
        self.withdrawn = std::mem::take(&mut self.redo);
        self.revision += 1;
        if !quiet {
            self.new_version();
        }
    }

    /// Do several things as one step that can be undone.
    pub fn as_one_step(&mut self, label: &str, work: impl FnOnce(&mut Document)) {
        let depth = self.undo.len();
        let limit = std::mem::replace(&mut self.undo_limit, usize::MAX);
        work(self);
        self.undo_limit = limit;
        self.coalesce = None;
        if self.undo.len() > depth {
            self.undo.truncate(depth + 1);
            self.undo[depth].label = label.to_owned();
            if self.undo.len() > limit.max(1) {
                self.undo.remove(0);
                self.forgotten += 1;
            }
        }
    }

    /// How many steps were ever taken that have not been undone.
    pub fn steps_taken(&self) -> usize {
        self.forgotten + self.undo.len()
    }

    /// Drop the most recent checkpoint without restoring it (the edit it
    /// guarded turned out to change nothing). What could be redone before
    /// it was taken can be redone again.
    pub fn discard_checkpoint(&mut self) {
        if let Some(entry) = self.undo.pop() {
            self.version = entry.version;
            self.revision += 1;
            self.redo = std::mem::take(&mut self.withdrawn);
        }
    }

    /// Take the most recent step back as if it had never been taken: the
    /// image is as it was before, and the step cannot be redone. What
    /// could be redone before it was taken can be redone again.
    pub fn revert_checkpoint(&mut self) {
        self.cancel_stroke();
        let Some(entry) = self.undo.pop() else { return };
        let previous = std::mem::replace(&mut self.state, entry.state);
        self.keep_target(&previous);
        self.damage_between(&previous);
        self.version = entry.version;
        self.revision += 1;
        self.redo = std::mem::take(&mut self.withdrawn);
        self.coalesce = None;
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
        self.dry();
        let Some(entry) = self.undo.pop() else { return false };
        self.withdrawn.clear();
        let previous = std::mem::replace(&mut self.state, entry.state);
        self.keep_target(&previous);
        self.damage_between(&previous);
        let version = std::mem::replace(&mut self.version, entry.version);
        self.redo.push(UndoEntry { label: entry.label, state: previous, version, wet: None });
        self.revision += 1;
        self.wet = entry.wet.map(|mut wet| {
            wet.stop_clock();
            wet
        });
        self.coalesce = None;
        true
    }

    pub fn redo(&mut self) -> bool {
        self.cancel_stroke();
        self.dry();
        let Some(entry) = self.redo.pop() else { return false };
        self.withdrawn.clear();
        let previous = std::mem::replace(&mut self.state, entry.state);
        self.keep_target(&previous);
        self.damage_between(&previous);
        let version = std::mem::replace(&mut self.version, entry.version);
        self.undo.push(UndoEntry { label: entry.label, state: previous, version, wet: None });
        self.revision += 1;
        self.coalesce = None;
        true
    }

    /// After a step back or forward, edits stay with a mask only if the
    /// layer worked on is still the same one.
    fn keep_target(&mut self, previous: &DocState) {
        let active = |state: &DocState| state.layers.get(state.active).map(|l| l.id);
        self.edit_mask &= active(&self.state) == active(previous);
    }

    /// Damage whatever differs between `self.state` and `old`.
    pub(crate) fn damage_between(&mut self, old: &DocState) {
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
            if !a.set_alike(b) {
                self.damage_all();
                return;
            }
            rect.add(a.pixels.diff_rect(&b.pixels));
            if let (Some(a), Some(b)) = (&a.mask, &b.mask) {
                rect.add(a.pixels.diff_rect(&b.pixels));
            }
        }
        self.damage(rect);
    }

    /// Say that the image changed other than by a step.
    pub(crate) fn touched(&mut self) {
        self.revision += 1;
        self.coalesce = None;
    }

    /// Set the size of the canvas. The caller has seen to the layers.
    pub(crate) fn set_size(&mut self, w: i32, h: i32) {
        self.state.width = w;
        self.state.height = h;
        self.resized = true;
        self.damage_all();
    }

    /// A number that is different after every step taken, undone, redone
    /// or withdrawn, and never comes round again: for noticing that the
    /// image changed behind one's back.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_modified(&self) -> bool {
        self.version != self.saved_version
    }

    /// The number of the state the image is in, to compare with later.
    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn mark_saved(&mut self) {
        self.saved_version = self.version;
    }

    /// The image's file now holds the state of that number, which may not be
    /// the one it is in any more.
    pub fn mark_saved_at(&mut self, version: u64) {
        self.saved_version = version;
    }

    /// No file holds the image as it is.
    pub fn mark_unsaved(&mut self) {
        self.saved_version = u64::MAX;
    }

    /// The image as it is now, to be written to a file by another thread
    /// while this one goes on being painted on. Costs next to nothing: the
    /// pixels are shared until one of the two changes them.
    pub fn snapshot(&self) -> Document {
        let mut copy = Document::empty(self.id, self.name.clone(), self.state.width, self.state.height);
        copy.path = self.path.clone();
        copy.recording = self.recording.clone();
        copy.state = self.state.clone();
        copy.state.settle_quick_mask();
        copy.state.settle_live();
        copy
    }

    // ----- strokes ------------------------------------------------------

    /// Start a stroke on the picture being edited. Indirect brushes draw
    /// into the overlay buffer; direct brushes (smudge, blur…) edit the
    /// picture itself. Returns the stroke's serial number.
    pub fn begin_stroke(&mut self, mode: StrokeMode, opacity: f32, label: &str) -> u64 {
        self.cancel_stroke();
        self.dry();
        let layer = self.state.active.min(self.state.layers.len() - 1);
        let serial = self.next_stroke;
        self.next_stroke += 1;
        self.overlay = Some(StrokeOverlay {
            layer,
            on_mask: self.editing_mask(),
            buf: TileLayer::new(self.state.width, self.state.height),
            opacity: opacity.clamp(0.0, 1.0),
            mode,
            alpha_lock: self.target_lock(),
            mask: self.state.selection.clone(),
            original: self.target().clone(),
            label: label.to_owned(),
            serial,
        });
        serial
    }

    /// The serial number of the stroke in progress, if there is one.
    pub fn stroke_serial(&self) -> Option<u64> {
        self.overlay.as_ref().map(|o| o.serial)
    }

    /// Bake the overlay into its picture and record the stroke as an undo
    /// step. `dirty` is everything the stroke touched; if it is empty the
    /// stroke leaves no trace at all.
    /// Lay on a layer what is wet on it, anew within `rect`.
    pub(crate) fn lay_wet(&mut self, wet: &mut Wet, rect: IRect) {
        let ov = &wet.overlay;
        let Some(picture) = self.state.layers.get_mut(ov.layer).and_then(|l| l.picture_mut(ov.on_mask)) else { return };
        let mut merged = Box::new([PX_ZERO; TILE_AREA]);
        let mut touched = IRect::EMPTY;
        let r = rect.intersect(picture.bounds());
        let across = r.x0.div_euclid(TILE)..(r.x1 + TILE - 1).div_euclid(TILE);
        for (tx, ty) in (r.y0.div_euclid(TILE)..(r.y1 + TILE - 1).div_euclid(TILE)).flat_map(|ty| across.clone().map(move |tx| (tx, ty))) {
            let Some(stroke) = ov.buf.tile(tx, ty) else { continue };
            let mask = ov.mask.as_ref().map_or(MaskTile::Full, |m| m.tile(tx, ty));
            if matches!(mask, MaskTile::Empty) {
                continue;
            }
            merge_stroke_tile([tx, ty], wet.base.tile(tx, ty), stroke, ov.opacity, ov.mode, ov.alpha_lock, mask, &mut merged);
            *picture.tile_mut(tx, ty) = *merged;
            touched.add(tile_rect(tx, ty));
        }
        picture.compact(touched);
        wet.result = picture.clone();
        self.damage(r);
    }

    /// Keep how high the paint stands that a stroke has left.
    pub(crate) fn keep_heights(&mut self, heights: Vec<Patch>) {
        if self.wrap != [false; 2] {
            return;
        }
        let mut ridges = std::mem::take(&mut self.ridges);
        for (rect, cell, heights) in heights {
            ridges.keep(self.target(), rect, cell, &heights);
        }
        self.ridges = ridges;
    }

    /// Remember for the step just taken what was wet before it. Only the
    /// last few do, as it takes room.
    pub(crate) fn was_wet(&mut self, wet: Option<Box<Wet>>) {
        const KEPT: usize = 8;
        const ROOM: usize = 150 << 20;
        if let Some(entry) = self.undo.last_mut() {
            entry.wet = wet;
        }
        let (mut n, mut room) = (0, 0);
        for entry in self.undo.iter_mut().rev() {
            let Some(wet) = &entry.wet else { continue };
            (n, room) = (n + 1, room + wet.room());
            if n > KEPT || room > ROOM {
                entry.wet = None;
            }
        }
    }

    pub fn end_stroke(&mut self, dirty: IRect) {
        let Some(ov) = self.overlay.take() else { return };
        if dirty.is_empty() || self.state.layers.get(ov.layer).is_none_or(|l| l.picture(ov.on_mask).is_none()) {
            return;
        }
        // Undo goes back to the picture as the stroke found it.
        let mut before = self.state.clone();
        if let Some(picture) = before.layers[ov.layer].picture_mut(ov.on_mask) {
            *picture = ov.original;
        }
        self.coalesce = None;
        self.push_undo(ov.label, before, false);

        let Some(picture) = self.state.layers[ov.layer].picture_mut(ov.on_mask) else { return };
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
                merge_stroke_tile([tx, ty], picture.tile(tx, ty), stroke, ov.opacity, ov.mode, ov.alpha_lock, mask, &mut merged);
                *picture.tile_mut(tx, ty) = *merged;
                touched.add(tile_rect(tx, ty));
            }
        }
        picture.compact(touched);
        self.damage(dirty.union(touched));
        if !ov.on_mask {
            self.absorb_tiles(ov.layer, dirty.union(touched));
        }
    }

    /// Abandon the stroke in progress, leaving the document as it was.
    pub fn cancel_stroke(&mut self) {
        let Some(ov) = self.overlay.take() else { return };
        let mut rect = ov.buf.allocated_bounds();
        if let Some(picture) = self.state.layers.get_mut(ov.layer).and_then(|l| l.picture_mut(ov.on_mask))
            && (picture.width(), picture.height()) == (ov.original.width(), ov.original.height())
        {
            // Direct brushes have been editing the picture itself.
            rect.add(picture.diff_rect(&ov.original));
            *picture = ov.original;
        }
        self.damage(rect);
    }

    // ----- layer operations --------------------------------------------

    pub(crate) fn fresh_layer(&mut self, name: String) -> Layer {
        let id = self.next_layer_id;
        self.next_layer_id += 1;
        Layer {
            id,
            name,
            visible: true,
            opacity: 1.0,
            blend: BlendMode::Normal,
            alpha_lock: false,
            locked: false,
            label: 0,
            pixels: TileLayer::new(self.state.width, self.state.height),
            mask: None,
            group: None,
            depth: 0,
            vector: None,
            adjust: None,
            clip: false,
            map: None,
            still: false,
            cels: Vec::new(),
            style: None,
            live: None,
            quick: None,
        }
    }

    /// The first of "Layer 1", "Layer 2"… that no row has yet.
    pub(crate) fn free_name(&self, stem: &str) -> String {
        (1..).map(|n| format!("{stem} {n}")).find(|name| self.state.layers.iter().all(|l| l.name != *name)).unwrap()
    }

    /// Where a new layer goes, and how deep: above the active one, or
    /// at the top of the active group.
    fn place_above(&mut self) -> (usize, u8) {
        let at = self.state.active.min(self.state.layers.len().saturating_sub(1));
        match self.state.layers.get_mut(at) {
            Some(Layer { group: Some(group), depth, .. }) if *depth < MAX_DEPTH => {
                group.folded = false;
                (at, *depth + 1)
            }
            Some(layer) => (at + 1, layer.depth),
            None => (0, 0),
        }
    }

    /// Put a new layer in, above the active one. In an animation its paint
    /// is the current frame's, unless it has cels already.
    pub(crate) fn insert_layer(&mut self, mut layer: Layer) {
        let (at, depth) = self.place_above();
        layer.depth = depth;
        self.state.layers.insert(at, layer);
        self.state.fit_cels();
        self.state.active = at;
        self.edit_mask = false;
    }

    pub fn add_layer(&mut self) {
        self.checkpoint("Add layer");
        let layer = self.fresh_layer(self.free_name("Layer"));
        self.insert_layer(layer);
    }

    /// Add a layer for shapes as part of a step already begun (the caller
    /// has made the checkpoint), and say what it is known by.
    pub fn add_vector_layer_in_step(&mut self, name: &str) -> u64 {
        let mut layer = self.fresh_layer(self.free_name(name));
        layer.vector = Some(Arc::default());
        let id = layer.id;
        self.insert_layer(layer);
        id
    }

    /// A layer for a shape that is begun at a place. Where that is hidden by
    /// the mask of the group the layer would go in, such as the folder of
    /// another panel of a comic, it goes on top of everything.
    pub fn add_vector_layer_at(&mut self, name: &str, at: Vec2) -> u64 {
        let layers = &self.state.layers;
        let active = self.state.active.min(layers.len().saturating_sub(1));
        let mut up = Some(active).filter(|i| layers[*i].group.is_some()).or_else(|| self.state.parent(active));
        let mut hidden = false;
        while let Some(i) = up {
            let covered = |m: &LayerMask| m.on && mask_cover(m.pixels.get(at.x.floor() as i32, at.y.floor() as i32)) < 0.5;
            hidden |= layers[i].mask.as_ref().is_some_and(covered);
            up = self.state.parent(i);
        }
        let id = self.add_vector_layer_in_step(name);
        if hidden {
            let mut layer = self.state.layers.remove(self.state.active);
            layer.depth = 0;
            self.state.layers.push(layer);
            self.state.active = self.state.layers.len() - 1;
        }
        id
    }

    pub fn add_vector_layer(&mut self) {
        self.checkpoint("Add vector layer");
        self.add_vector_layer_in_step("Shapes");
    }

    /// Add a row that adjusts the colours of everything below it: only where
    /// something is selected, if anything is.
    pub fn add_adjustment(&mut self, effect: Effect) {
        self.checkpoint("Add adjustment");
        let name = effect.name();
        let taken = self.state.layers.iter().any(|l| l.name == name);
        let mut layer = self.fresh_layer(if taken { self.free_name(name) } else { name.to_owned() });
        layer.adjust = Some(effect);
        let sets = matches!(&layer.adjust, Some(Effect::Likeness(like)) if like.to.is_some());
        if let Some(sel) = &self.state.selection {
            let mut pixels = TileLayer::new(self.state.width, self.state.height);
            pixels.fill(Rgba::BLACK.to_px());
            selection::fill(&mut pixels, sel, Rgba::WHITE, false);
            layer.mask = Some(LayerMask { pixels, on: true });
        }
        self.insert_layer(layer);
        if sets {
            let below = self.cast_below();
            if let Some(Effect::Likeness(like)) = &mut self.active_layer_mut().adjust {
                like.from = below;
            }
        }
        self.damage_all();
    }

    /// How the colours lie that the active adjustment is there to change.
    pub fn cast_below(&self) -> Option<Cast> {
        let mut state = self.state.clone();
        let (at, mask) = (state.active, state.layers[state.active].mask.clone());
        let mut depth = state.layers[at].depth;
        state.layers[at].visible = false;
        for layer in &mut state.layers[at + 1..] {
            // The groups it is in stay, as does nothing else above.
            let holds = layer.depth < depth;
            depth = depth.min(layer.depth);
            layer.visible &= holds;
        }
        let picture = composite::flatten_to_layer(Source { state: &state, overlay: None });
        let sel = mask.filter(|m| m.on).map(|m| covered(&m.pixels));
        Cast::of(&picture, sel.as_ref(), &state.space, &state.space)
    }

    /// Set the active adjustment differently. Calls in quick succession are
    /// one undo step.
    pub fn set_adjustment(&mut self, effect: Effect) {
        if self.active_layer().adjust.as_ref().is_none_or(|e| *e == effect) {
            return;
        }
        let key = self.active_layer().id ^ 0xAD_0000_0000;
        self.checkpoint_coalesced("Adjustment settings", key);
        self.active_layer_mut().adjust = Some(effect);
        self.damage_all();
    }

    /// Give the picked layers other effects; with nothing in them, none. Calls
    /// in quick succession are one undo step.
    pub fn set_style(&mut self, style: Style) {
        let style = (!style.is_nothing()).then(|| Arc::new(style.checked()));
        let layer = self.active_layer();
        if layer.adjust.is_some() || layer.style == style {
            return;
        }
        let key = layer.id ^ 0xFE_0000_0000;
        self.checkpoint_coalesced("Layer effects", key);
        self.for_picked(|l| {
            if l.adjust.is_none() {
                l.style.clone_from(&style);
            }
        });
    }

    /// Give the picked layers other filters to be shown through; with nothing
    /// in the list, none. Calls in quick succession are one undo step.
    pub fn set_live(&mut self, list: Vec<LiveFilter>) -> bool {
        let live = (!list.is_empty()).then(|| Arc::new(Live::new(list).checked()));
        let layer = self.active_layer();
        if !layer.can_have_live() || layer.live == live {
            return false;
        }
        let key = layer.id ^ 0xF1_0000_0000;
        self.checkpoint_coalesced("Filters on the layer", key);
        self.for_picked(|l| {
            if l.can_have_live() {
                // Each keeps what it has made for itself.
                l.live = live.as_ref().map(|f| Arc::new(Live::new(f.list.clone())));
            }
        });
        true
    }

    /// What the filters of the picked layers are to work on, layer by layer.
    pub fn live_grounds(&self) -> Vec<(u64, Ground)> {
        let rows: Vec<usize> = self.picked_rows().into_iter().filter(|r| self.state.layers[*r].can_have_live()).collect();
        let held = rows.iter().any(|r| self.state.layers[*r].group.is_some());
        let work = held.then(|| Work::new(self.source()));
        let ground = |row: usize| {
            let layer = &self.state.layers[row];
            let picture = match &work {
                Some(work) if layer.group.is_some() => match &layer.live {
                    Some(live) => live.ground(work, row),
                    None => Live::new(Vec::new()).ground(work, row),
                },
                _ => layer.pixels.clone(),
            };
            (layer.id, Ground { picture, space: self.state.space.clone(), within: None, lock: false })
        };
        rows.into_iter().map(ground).collect()
    }

    /// As [`Self::set_live`], where it is known already what comes of it:
    /// for layers by their ids, of which paint and what. With `draft` that is
    /// only for the moment.
    pub fn set_live_made(&mut self, list: &[LiveFilter], made: Vec<(u64, TileLayer, TileLayer)>, draft: bool) {
        let layer = self.active_layer();
        if layer.live.as_ref().is_none_or(|l| l.list != list) {
            let key = layer.id ^ 0xF1_0000_0000;
            self.checkpoint_coalesced("Filters on the layer", key);
        }
        let space = self.state.space.clone();
        for row in self.picked_rows() {
            let layer = &mut self.state.layers[row];
            if layer.can_have_live() {
                let known = made.iter().find(|(id, ..)| *id == layer.id).map(|(_, paint, out)| (paint.clone(), out.clone(), draft));
                let old = layer.live.take().unwrap_or_else(|| Arc::new(Live::new(Vec::new())));
                layer.live = Some(Arc::new(old.instead(list.to_vec(), known, &space)));
            }
        }
        self.damage_all();
        self.revision += 1;
    }

    /// Show the picked layers through one filter more.
    pub fn add_live(&mut self, filter: LiveFilter) -> bool {
        let layer = self.active_layer();
        if !layer.can_have_live() || layer.live.as_ref().is_some_and(|l| l.list.len() >= live::MOST) {
            return false;
        }
        self.checkpoint(filter.effect.name());
        self.for_picked(|l| {
            if l.can_have_live() {
                let mut list = l.live.as_ref().map_or_else(Vec::new, |f| f.list.clone());
                list.push(filter.clone());
                l.live = Some(Arc::new(Live::new(list).checked()));
            }
        });
        true
    }

    /// Make what the active layer's filters do part of its paint.
    pub fn bake_live(&mut self) -> bool {
        let row = self.state.active.min(self.state.layers.len() - 1);
        let layer = &self.state.layers[row];
        if layer.live.is_none() || !layer.has_paint() || self.locked() {
            return false;
        }
        self.checkpoint("Filters to paint");
        self.bake_live_of(row);
        self.damage_all();
        self.keep_all_to_palette();
        true
    }

    fn bake_live_of(&mut self, row: usize) {
        if self.state.layers[row].live_on().is_some() {
            let made = self.state.compose_frames(row..row + 1, |st| st.layers[row].filtered(&st.space));
            let layer = &mut self.state.layers[row];
            (layer.vector, layer.map) = (None, None);
            (layer.pixels, layer.cels) = made;
        }
        self.state.layers[row].live = None;
    }

    /// Make the active layer's effects part of its paint.
    pub fn bake_style(&mut self) -> bool {
        let row = self.state.active.min(self.state.layers.len() - 1);
        let layer = &self.state.layers[row];
        if layer.style.is_none() || !layer.has_paint() || self.locked() {
            return false;
        }
        self.checkpoint("Layer effects to paint");
        let (pixels, cels) = self.state.compose_frames(row..row + 1, |st| {
            let alone = Layer { opacity: 1.0, blend: BlendMode::Normal, clip: false, visible: true, depth: 0, ..st.layers[row].clone() };
            st.flattened(vec![alone])
        });
        let layer = &mut self.state.layers[row];
        (layer.vector, layer.map, layer.mask, layer.style, layer.live) = (None, None, None, None, None);
        (layer.pixels, layer.cels) = (pixels, cels);
        self.edit_mask = false;
        self.damage_all();
        self.keep_all_to_palette();
        true
    }

    /// Whether clipping the active layer would have anything to clip it to.
    pub fn can_clip(&self) -> bool {
        let state = &self.state;
        let mut at = state.sibling_below(state.active.min(state.layers.len() - 1));
        while let Some(i) = at.filter(|&i| state.layers[i].clip) {
            at = state.sibling_below(i);
        }
        at.is_some_and(|i| state.layers[i].can_be_clip_base())
    }

    /// Clip the active layer to the one below it, or stop doing so.
    pub fn toggle_clip(&mut self) -> bool {
        let on = self.active_layer().clip;
        if !on && !self.can_clip() {
            return false;
        }
        self.checkpoint(if on { "Release from layer below" } else { "Clip to layer below" });
        self.active_layer_mut().clip = !on;
        self.damage_all();
        true
    }

    /// The shapes of a layer, if it has any to its name.
    pub fn vector_of(&self, layer: u64) -> Option<&Arc<Vector>> {
        self.state.layers.iter().find(|l| l.id == layer)?.vector.as_ref()
    }

    /// Give a layer of shapes new ones and paint it afresh, as part of a
    /// step already begun. False if it is no layer of shapes.
    pub fn set_vector(&mut self, layer: u64, vector: Vector) -> bool {
        let (w, h) = (self.state.width, self.state.height);
        let pixels = vector.render(w, h, &self.state.space);
        let Some(layer) = self.state.layers.iter_mut().find(|l| l.id == layer && l.vector.is_some()) else { return false };
        let changed = pixels.diff_rect(&layer.pixels);
        layer.pixels = pixels;
        layer.vector = Some(Arc::new(vector));
        self.damage(changed);
        true
    }

    /// Change a layer's shapes as one undo step. False, and no step, if
    /// nothing came of it.
    pub fn edit_vector(&mut self, layer: u64, label: &str, change: impl FnOnce(&mut Vector)) -> bool {
        if self.layer_locked(layer) {
            return false;
        }
        let Some(mut vector) = self.vector_of(layer).map(|v| (**v).clone()) else { return false };
        let before = vector.clone();
        change(&mut vector);
        vector.tidy_groups();
        if vector == before {
            return false;
        }
        self.checkpoint(label);
        self.set_vector(layer, vector)
    }

    /// The same, but changes made one after another with the same `key`
    /// (a number being dragged) are one step between them.
    pub fn edit_vector_coalesced(&mut self, layer: u64, label: &str, key: u64, change: impl FnOnce(&mut Vector)) -> bool {
        if self.layer_locked(layer) {
            return false;
        }
        let Some(mut vector) = self.vector_of(layer).map(|v| (**v).clone()) else { return false };
        let before = vector.clone();
        change(&mut vector);
        vector.tidy_groups();
        if vector == before {
            return false;
        }
        self.checkpoint_coalesced(label, key);
        self.set_vector(layer, vector)
    }

    /// Make plain paint of the active layer's shapes: they can then be
    /// painted on, and no longer reshaped.
    /// Tiles become paint in the same way.
    pub fn rasterise_layer(&mut self) -> bool {
        if self.active_layer().vector.is_none() && self.active_layer().map.is_none() || self.locked() {
            return false;
        }
        self.checkpoint("Rasterise layer");
        let frame = self.state.frame;
        self.active_layer_mut().each_cel(frame, |cel| (cel.vector, cel.map) = (None, None));
        self.keep_all_to_palette();
        true
    }

    /// Put the active layer, or group, in a new group of its own.
    pub fn group_layer(&mut self) -> bool {
        if self.several() {
            return self.group_rows();
        }
        let top = self.state.active.min(self.state.layers.len() - 1);
        let start = self.state.unit_start(top);
        if self.state.layers[start..=top].iter().any(|l| l.depth >= MAX_DEPTH) {
            return false;
        }
        self.checkpoint("Group");
        let mut group = self.fresh_layer(self.free_name("Group"));
        group.group = Some(Group::default());
        group.depth = self.state.layers[top].depth;
        for layer in &mut self.state.layers[start..=top] {
            layer.depth += 1;
        }
        self.state.layers.insert(top + 1, group);
        self.damage_all();
        true
    }

    /// The group that ungrouping would take apart: the active one, or
    /// the one the active layer is in.
    pub fn group_to_dissolve(&self) -> Option<usize> {
        let at = self.state.active.min(self.state.layers.len() - 1);
        if self.state.layers[at].group.is_some() { Some(at) } else { self.state.parent(at) }
    }

    /// Take a group apart, leaving its layers where they are.
    pub fn ungroup(&mut self) -> bool {
        let Some(group) = self.group_to_dissolve() else { return false };
        self.checkpoint("Ungroup");
        let start = self.state.unit_start(group);
        for layer in &mut self.state.layers[start..group] {
            layer.depth -= 1;
        }
        self.state.layers.remove(group);
        if self.state.layers.is_empty() {
            let layer = self.fresh_layer("Layer 1".to_owned());
            self.state.layers.push(layer);
        }
        if self.state.active >= group {
            self.state.active = self.state.active.saturating_sub(1);
        }
        self.state.tidy();
        self.edit_mask = false;
        self.damage_all();
        true
    }

    /// Copy the active layer, or the active group with all that is in it.
    pub fn duplicate_layer(&mut self) {
        if self.several() {
            return self.duplicate_rows();
        }
        self.checkpoint("Duplicate layer");
        let top = self.state.active.min(self.state.layers.len() - 1);
        let start = self.state.unit_start(top);
        let mut copies = self.state.layers[start..=top].to_vec();
        for copy in &mut copies {
            copy.id = self.next_layer_id;
            self.next_layer_id += 1;
        }
        let last = copies.len() - 1;
        copies[last].name = format!("{} copy", copies[last].name);
        self.state.layers.splice(top + 1..top + 1, copies);
        self.state.active = top + 1 + last;
        self.damage_all();
    }

    /// Whether the active row can go without taking every row with it.
    pub fn can_delete_layer(&self) -> bool {
        self.can_delete_rows()
    }

    /// Remove the active layer, or the active group and all that is in it.
    pub fn delete_layer(&mut self) {
        if !self.can_delete_layer() {
            return;
        }
        if self.several() {
            return self.delete_rows();
        }
        self.checkpoint("Delete layer");
        let top = self.state.active.min(self.state.layers.len() - 1);
        let start = self.state.unit_start(top);
        self.state.layers.drain(start..=top);
        self.state.active = start.saturating_sub(1).min(self.state.layers.len() - 1);
        self.edit_mask = false;
        self.damage_all();
    }

    /// What moving the active row one place up (`+1`) or down (`-1`)
    /// comes to. Rows move with all they hold, and go into and out of
    /// groups on the way.
    fn layer_move(&self, delta: i32) -> Option<LayerMove> {
        // Several have no one place to step from: they are dragged.
        if self.several() {
            return None;
        }
        let layers = &self.state.layers;
        let top = self.state.active.min(layers.len() - 1);
        let start = self.state.unit_start(top);
        let depth = layers[top].depth;
        let size = top - start + 1;
        let room = layers[start..=top].iter().all(|l| l.depth < MAX_DEPTH);
        let step = |rows, turn, deeper, unfold, active| Some(LayerMove { rows, turn, deeper, unfold, active });
        if delta > 0 {
            // The row above that is no deeper: the group this one is in,
            // or the next row at its own depth.
            let above = (top + 1..layers.len()).find(|&i| layers[i].depth <= depth)?;
            if layers[above].depth < depth {
                // Out through the top of its group.
                step(start..=above, size, -1, None, above)
            } else if layers[above].group.is_some() {
                // In at the bottom of the group above.
                room.then_some(())?;
                step(start..=top, 0, 1, Some(above), top)
            } else {
                step(start..=above, size, 0, None, above)
            }
        } else {
            match start.checked_sub(1).filter(|&i| layers[i].depth >= depth) {
                // Out through the bottom of its group.
                None if depth > 0 => step(start..=top, 0, -1, None, top),
                None => None,
                // In at the top of the group below.
                Some(below) if layers[below].group.is_some() => {
                    room.then_some(())?;
                    step(below..=top, 1, 1, Some(top), top - 1)
                }
                Some(below) => step(below..=top, 1, 0, None, top - 1),
            }
        }
    }

    pub fn can_move_layer(&self, delta: i32) -> bool {
        self.layer_move(delta).is_some()
    }

    /// Move the active layer up (`+1`) or down (`-1`) the stack.
    pub fn move_layer(&mut self, delta: i32) {
        let Some(step) = self.layer_move(delta) else { return };
        self.checkpoint("Reorder layer");
        let top = self.state.active.min(self.state.layers.len() - 1);
        let start = self.state.unit_start(top);
        for layer in &mut self.state.layers[start..=top] {
            layer.depth = layer.depth.saturating_add_signed(step.deeper);
        }
        self.state.layers[step.rows].rotate_left(step.turn);
        self.state.active = step.active;
        if let Some(group) = step.unfold.and_then(|g| self.state.layers[g].group.as_mut()) {
            group.folded = false;
        }
        self.state.tidy();
        self.damage_all();
    }

    /// What Merge Down would do with the active row, if anything: make
    /// one layer of a group, or of all that is picked, or put a layer into
    /// the one below it.
    pub fn can_merge_down(&self) -> bool {
        if self.picks_locked() {
            return false;
        }
        if self.several() {
            return true;
        }
        let layers = &self.state.layers;
        let top = self.state.active.min(layers.len() - 1);
        if layers[top].group.is_none() && top > 0 && self.state.locked_at(top - 1) {
            return false;
        }
        layers[top].group.is_some()
            || (top > 0
                && layers[top - 1].has_paint()
                && layers[top - 1].depth == layers[top].depth
                // What shows everywhere cannot become part of what does not.
                && (layers[top].clip || self.state.clip_base(top - 1).is_none()))
    }

    /// Whether the layer that takes the place of some rows is still: if
    /// they came to one picture for every frame, or were all to be so once
    /// there are frames.
    fn stays_still(&self, rows: std::ops::Range<usize>, cels: &[Cel]) -> bool {
        if self.state.animated() { cels.is_empty() } else { self.state.layers[rows].iter().all(|l| l.still) }
    }

    pub fn merge_down(&mut self) {
        if !self.can_merge_down() {
            return;
        }
        if self.several() {
            return self.merge_rows();
        }
        let top = self.state.active.min(self.state.layers.len() - 1);
        self.edit_mask = false;
        if self.state.layers[top].group.is_some() {
            // The group's layers become one, which keeps what the group had.
            self.checkpoint("Merge group");
            let start = self.state.unit_start(top);
            let (pixels, cels) =
                self.state.compose_frames(start..top, |st| composite::flatten_rows(Source { state: st, overlay: None }, start, top));
            let still = self.stays_still(start..top, &cels);
            let group = &mut self.state.layers[top];
            group.group = None;
            (group.pixels, group.cels, group.still) = (pixels, cels, still);
            self.state.layers.drain(start..top);
            self.state.active = start;
            self.damage_all();
            self.keep_all_to_palette();
            return;
        }
        self.checkpoint("Merge down");
        let (pixels, cels) = self.state.compose_frames(top - 1..top + 1, |st| {
            let (upper, lower) = (&st.layers[top], &st.layers[top - 1]);
            if [upper, lower].iter().all(|l| l.style.is_none() && l.live.is_none()) {
                return merged(upper, lower, &st.space);
            }
            let lower = Layer { opacity: 1.0, blend: BlendMode::Normal, clip: false, visible: true, depth: 0, ..lower.clone() };
            let clip = upper.clip && !st.layers[top - 1].clip;
            st.flattened(vec![lower, Layer { clip, visible: true, depth: 0, ..upper.clone() }])
        });
        let still = self.stays_still(top - 1..top + 1, &cels);
        self.state.layers.remove(top);
        let lower = &mut self.state.layers[top - 1];
        // Paint from another layer cannot become part of a shape or a tile.
        (lower.vector, lower.map) = (None, None);
        // Masks are worked into the paint: the two layers' paint becomes
        // one, which neither mask would suit.
        (lower.mask, lower.style, lower.live) = (None, None, None);
        lower.still = still;
        (lower.pixels, lower.cels) = (pixels, cels);
        self.state.active = top - 1;
        self.damage_all();
        self.keep_all_to_palette();
    }

    // ----- masks --------------------------------------------------------

    /// Give the active layer a mask: one that shows only what is selected,
    /// or all of the layer when nothing is. Edits then go to the mask.
    pub fn add_mask(&mut self) -> bool {
        if self.active_layer().mask.is_some() {
            return false;
        }
        self.checkpoint("Add mask");
        let (w, h) = (self.state.width, self.state.height);
        let mut pixels = TileLayer::new(w, h);
        match &self.state.selection {
            Some(sel) => {
                pixels.fill(Rgba::BLACK.to_px());
                selection::fill(&mut pixels, sel, Rgba::WHITE, false);
            }
            None => pixels.fill(Rgba::WHITE.to_px()),
        }
        self.active_layer_mut().mask = Some(LayerMask { pixels, on: true });
        self.edit_mask = true;
        self.damage_all();
        true
    }

    /// Throw the active layer's mask away: all of the layer shows again.
    pub fn delete_mask(&mut self) -> bool {
        if self.active_layer().mask.is_none() {
            return false;
        }
        self.checkpoint("Delete mask");
        self.active_layer_mut().mask = None;
        self.edit_mask = false;
        self.damage_all();
        true
    }

    /// Whether the active layer's mask can be worked into its paint: a
    /// group has no paint of its own.
    pub fn can_apply_mask(&self) -> bool {
        self.active_layer().mask.is_some() && self.active_layer().has_paint()
    }

    /// Remove from the active layer what its mask hides, and the mask.
    pub fn apply_mask(&mut self) -> bool {
        if !self.can_apply_mask() || self.locked() {
            return false;
        }
        self.checkpoint("Apply mask");
        let frame = self.state.frame;
        // The mask hides what the filters have made.
        if self.active_layer().has_paint() {
            self.bake_live_of(self.state.active);
        }
        let layer = self.active_layer_mut();
        if let Some(mask) = layer.mask.take() {
            layer.each_cel(frame, |cel| {
                cel.pixels = masked(&cel.pixels, &mask.pixels);
                // What is left of a shape or a tile with a piece hidden is
                // paint.
                (cel.vector, cel.map) = (None, None);
            });
        }
        self.edit_mask = false;
        self.damage_all();
        self.keep_all_to_palette();
        true
    }

    /// Switch the active layer's mask off, or on again.
    pub fn toggle_mask(&mut self) -> bool {
        if self.active_layer().mask.is_none() {
            return false;
        }
        let on = self.active_layer().mask.as_ref().is_some_and(|m| m.on);
        self.checkpoint(if on { "Mask off" } else { "Mask on" });
        if let Some(mask) = &mut self.active_layer_mut().mask {
            mask.on = !on;
        }
        self.damage_all();
        true
    }

    /// Select what the active layer's mask lets show.
    pub fn select_mask(&mut self) -> bool {
        let Some(mask) = &self.active_layer().mask else { return false };
        let area = covered(&mask.pixels);
        self.set_selection(Some(area), "Select from mask")
    }

    /// Empty the picture being edited, or just the selected part of it.
    /// Take what was just done to all of the picture being edited into its
    /// tiles, if it is made of any.
    pub fn absorb_target(&mut self) {
        if !self.editing_mask() {
            let (index, all) = (self.state.active.min(self.state.layers.len() - 1), self.bounds());
            self.absorb_tiles(index, all);
        }
    }

    pub fn clear_layer(&mut self) {
        if !self.paintable() {
            return;
        }
        self.checkpoint(if self.state.selection.is_some() { "Clear selection" } else { "Clear layer" });
        match self.state.selection.clone() {
            Some(sel) => {
                let changed = selection::erase(self.target_mut(), &sel);
                self.damage(changed);
            }
            None => {
                self.target_mut().clear();
                self.damage_all();
            }
        }
        self.absorb_target();
    }

    /// Fill the picture being edited, or just the selected part of it,
    /// with a colour given in sRGB.
    pub fn fill_layer(&mut self, color: Rgba) {
        if !self.paintable() {
            return;
        }
        self.checkpoint(if self.state.selection.is_some() { "Fill selection" } else { "Fill layer" });
        let color = self.state.space.color_from_srgb(color);
        let lock = self.target_lock();
        if let Some(sel) = self.state.selection.clone() {
            let changed = selection::fill(self.target_mut(), &sel, color, lock);
            self.damage(changed);
            self.absorb_target();
            return;
        }
        let pixels = self.target_mut();
        if lock {
            let src = color.premul(1.0);
            let b = pixels.bounds();
            pixels.for_each_tile_mut(b, |t, _| {
                for p in t.iter_mut() {
                    if p[3] != 0 {
                        *p = f_to_px(blend(px_to_f(*p), src, BlendMode::Normal, true));
                    }
                }
            });
        } else {
            pixels.fill(color.to_px());
        }
        self.damage_all();
        self.absorb_target();
    }

    /// Give a picture new pixels as one undo step. False, and no step, if
    /// they are the ones it has.
    pub fn replace_pixels_of(&mut self, target: Target, label: &str, pixels: TileLayer) -> bool {
        if self.layer_locked(target.layer) {
            return false;
        }
        let Some(picture) = self.picture(target) else { return false };
        let changed = pixels.diff_rect(picture);
        if changed.is_empty() {
            return false;
        }
        self.checkpoint(label);
        if let Some(picture) = self.picture_mut(target) {
            *picture = pixels;
        }
        self.damage(changed);
        if !target.mask
            && let Some(index) = self.state.layers.iter().position(|l| l.id == target.layer)
        {
            self.absorb_tiles(index, changed);
        }
        true
    }

    /// Lay paint over the picture being edited, or on a layer of its own
    /// above it, as one undo step.
    pub fn lay_patch(&mut self, patch: &TileLayer, fresh: bool) -> bool {
        const LABEL: &str = "Fill from around it";
        if fresh {
            self.checkpoint(LABEL);
            let mut layer = self.fresh_layer(self.free_name("Filled"));
            layer.pixels = patch.clone();
            self.insert_layer(layer);
            self.damage(patch.content_bounds());
            return true;
        }
        let target = self.active_target();
        let Some(mut pixels) = self.picture(target).filter(|_| self.paintable()).cloned() else { return false };
        let lock = self.target_lock();
        for (tx, ty) in crate::tiles::tiles_over(patch.content_bounds()) {
            let Some(top) = patch.tile(tx, ty) else { continue };
            let tile = pixels.tile_mut(tx, ty);
            for (p, s) in tile.iter_mut().zip(top.iter()).filter(|(_, s)| s[3] != 0) {
                let (d, s) = (px_to_f(*p), px_to_f(*s));
                *p = f_to_px(if lock { blend(d, s, BlendMode::Normal, true) } else { crate::color::over_pf(d, s) });
            }
        }
        self.replace_pixels_of(target, LABEL, pixels)
    }

    /// What an adjustment or filter starts from when it works on a
    /// picture: a mask counts as white where nothing is painted on it.
    pub fn effect_source(&self, target: Target) -> Option<TileLayer> {
        let picture = self.picture(target)?;
        let mut source = if target.mask { mask_on_white(picture) } else { picture.clone() };
        // In an image that repeats, they look over its edges.
        source.set_around(self.wrap);
        Some(source)
    }

    /// Every place a stroke painted on this image goes.
    pub fn symmetry_arms(&self) -> Vec<Arm> {
        self.symmetry.arms(self.state.width, self.state.height)
    }

    /// Work an adjustment or filter on the picture being edited, or the
    /// selected part of it. False if there was nothing there to change.
    pub fn apply_effect(&mut self, effect: &Effect) -> bool {
        if !self.paintable() {
            return false;
        }
        let target = self.active_target();
        let Some(source) = self.effect_source(target) else { return false };
        let mut effect = effect.clone();
        if let Effect::Likeness(like) = &mut effect {
            // It goes by what is there, which may not be what was there.
            like.from = Cast::of(&source, self.state.selection.as_deref(), &self.state.space, &self.state.space);
        }
        let pixels = effect.apply_for(&source, &self.state.space, self.state.selection.as_deref(), self.target_lock());
        self.replace_pixels_of(target, effect.name(), pixels)
    }

    pub fn flatten(&mut self) {
        self.checkpoint("Flatten image");
        let rows = 0..self.state.layers.len();
        let (pixels, cels) = self.state.compose_frames(rows, |st| composite::flatten_to_layer(Source { state: st, overlay: None }));
        let mut layer = self.fresh_layer("Flattened".to_owned());
        layer.still = cels.is_empty() && self.state.animated();
        (layer.pixels, layer.cels) = (pixels, cels);
        self.state.layers = vec![layer];
        self.state.active = 0;
        self.edit_mask = false;
        self.damage_all();
        self.keep_all_to_palette();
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
        if self.state.selection.is_none() && self.invert_quick_mask() {
            return;
        }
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

    /// The selected pixels of the picture being edited (all of it without
    /// a selection), cut down to what is actually painted.
    pub fn copy(&self) -> Option<Clip> {
        if !self.has_picture() {
            return None;
        }
        let layer = self.target();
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

    /// The same of all that is seen, rather than of one picture.
    pub fn copy_merged(&self) -> Option<Clip> {
        let flat = composite::flatten_to_layer(self.source());
        let lifted = self.state.selection.as_ref().map(|sel| selection::extract(&flat, sel)).unwrap_or(flat);
        let b = lifted.content_bounds();
        let pixels = lifted.shifted(b.width(), b.height(), -b.x0, -b.y0);
        (!b.is_empty()).then(|| Clip { pixels, origin: [b.x0, b.y0], space: self.state.space.clone() })
    }

    /// Like [`Self::copy`], and remove the pixels from the picture.
    pub fn cut(&mut self) -> Option<Clip> {
        if !self.paintable() {
            return None;
        }
        let clip = self.copy()?;
        self.checkpoint("Cut");
        match self.state.selection.clone() {
            Some(sel) => {
                let changed = selection::erase(self.target_mut(), &sel);
                self.damage(changed);
            }
            None => {
                self.target_mut().clear();
                self.damage_all();
            }
        }
        self.absorb_target();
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
        self.insert_layer(layer);
        // The new layer is what gets moved next, all of it.
        self.state.selection = None;
        self.damage(IRect::new(x, y, x + cw, y + ch));
        self.absorb_target();
    }

    // ----- whole-canvas operations -------------------------------------

    /// Rebuild every layer, and the selection with them, for a canvas of
    /// `w`×`h`.
    /// `m` is what the change does to places on the image: shapes are
    /// moved by it and painted afresh, not resampled.
    /// `how` is the same change, for maps: they are put together afresh.
    pub(crate) fn replace_pixels(
        &mut self,
        (w, h): (i32, i32),
        how: Reframe,
        m: Affine,
        f: impl Fn(&TileLayer) -> TileLayer,
        g: impl Fn(&Selection) -> Selection,
    ) {
        let (old, new) = ([self.state.width, self.state.height], [w, h]);
        for set in &mut self.state.tilesets {
            how.tileset(set, old, new);
        }
        let (space, sets, frame) = (&self.state.space, &self.state.tilesets, self.state.frame);
        for layer in &mut self.state.layers {
            let mut torn = false;
            layer.each_cel(frame, |cel| {
                if let Some(vector) = &mut cel.vector {
                    Arc::make_mut(vector).transform(&m);
                    cel.pixels = vector.render(w, h, space);
                    return;
                }
                if let Some(map) = &cel.map {
                    let set = sets.iter().find(|t| t.id == map.tileset);
                    if let Some((map, set)) = set.and_then(|set| Some((how.map(map, set, old, new)?, set))) {
                        cel.pixels = map.render(set, w, h);
                        cel.map = Some(Arc::new(map));
                        return;
                    }
                    torn = true;
                }
                cel.pixels = f(&cel.pixels);
            });
            if torn {
                // A map in one frame and paint in another would not do.
                layer.each_cel(frame, |cel| cel.map = None);
            }
            if let Some(mask) = &mut layer.mask {
                mask.pixels = f(&mask.pixels);
            }
            if let (Reframe::Shift(dx, dy), Some(style)) = (&how, &mut layer.style) {
                *style = Arc::new(style.moved(*dx as f32, *dy as f32));
            }
        }
        self.state.selection = self.state.selection.take().map(|s| g(&s)).filter(|s| !s.is_empty()).map(Arc::new);
        self.state.kept.iter_mut().for_each(|k| k.area = Arc::new(g(&k.area)));
        self.state.kept.retain(|k| !k.area.is_empty());
        self.state.rulers.iter_mut().for_each(|r| *r = r.transformed(&m));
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

    pub(crate) fn reframe(&mut self, label: &str, w: i32, h: i32, dx: i32, dy: i32) {
        let (w, h) = (w.max(1), h.max(1));
        self.checkpoint(label);
        let m = Affine::translate(vec2(dx as f32, dy as f32));
        self.replace_pixels((w, h), Reframe::Shift(dx, dy), m, |p| p.shifted(w, h, dx, dy), |s| s.shifted(w, h, dx, dy));
    }

    pub fn flip_horizontal(&mut self) {
        self.checkpoint("Flip horizontal");
        let (w, h) = (self.state.width, self.state.height);
        let m = Affine([-1.0, 0.0, 0.0, 1.0, w as f32, 0.0]);
        let how = Reframe::Flip { upright: false };
        self.replace_pixels((w, h), how, m, |p| p.remapped(w, h, |x, y| (w - 1 - x, y)), |s| s.remapped(w, h, |x, y| (w - 1 - x, y)));
    }

    pub fn flip_vertical(&mut self) {
        self.checkpoint("Flip vertical");
        let (w, h) = (self.state.width, self.state.height);
        let m = Affine([1.0, 0.0, 0.0, -1.0, 0.0, h as f32]);
        let how = Reframe::Flip { upright: true };
        self.replace_pixels((w, h), how, m, |p| p.remapped(w, h, |x, y| (x, h - 1 - y)), |s| s.remapped(w, h, |x, y| (x, h - 1 - y)));
    }

    /// Rotate a quarter turn, clockwise or anticlockwise.
    pub fn rotate_quarter(&mut self, clockwise: bool) {
        self.checkpoint(if clockwise { "Rotate 90° clockwise" } else { "Rotate 90° anticlockwise" });
        let (w, h) = (self.state.width, self.state.height);
        let from = move |x: i32, y: i32| if clockwise { (y, h - 1 - x) } else { (w - 1 - y, x) };
        let m = if clockwise { Affine([0.0, 1.0, -1.0, 0.0, h as f32, 0.0]) } else { Affine([0.0, -1.0, 1.0, 0.0, 0.0, w as f32]) };
        self.replace_pixels((h, w), Reframe::Turn { clockwise }, m, |p| p.remapped(h, w, from), |s| s.remapped(h, w, from));
    }

    /// Stretch or shrink the whole image, every layer and the selection
    /// with it, to a new size.
    pub fn scale_image(&mut self, w: i32, h: i32, filter: Filter) -> bool {
        let (w, h) = (w.max(1), h.max(1));
        if (w, h) == (self.state.width, self.state.height) {
            return false;
        }
        self.checkpoint("Scale image");
        let (across, down) = (w as f32 / self.state.width as f32, h as f32 / self.state.height as f32);
        let m = Affine::scale(across, down);
        self.replace_pixels(
            (w, h),
            Reframe::Scale(filter),
            m,
            |p| resample::scale_layer(p, w, h, filter),
            |s| resample::scale_selection(s, w, h, filter),
        );
        for layer in &mut self.state.layers {
            let by = (across * down).sqrt();
            layer.style = layer.style.take().map(|s| Arc::new(s.scaled(by)));
            layer.live = layer.live.take().map(|l| Arc::new(l.scaled(by)));
        }
        self.keep_all_to_palette();
        true
    }

    /// Crop the canvas to the bounding box of everything drawn.
    pub fn trim_to_content(&mut self) -> bool {
        let mut b = IRect::EMPTY;
        for (i, l) in self.state.layers.iter().enumerate() {
            let around = self.state.reach_of(i, true);
            l.for_each_cel(self.state.frame, |cel| {
                let c = cel.pixels.content_bounds();
                if !c.is_empty() {
                    b.add(IRect::new(c.x0 - around, c.y0 - around, c.x1 + around, c.y1 + around).intersect(self.state.bounds()));
                }
            });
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
        // Shapes hold colours, not numbers: theirs are changed to the
        // colours their numbers now stand for, as the paint's are.
        let old = self.state.space.clone();
        let reread = |c: &mut [f32; 4]| {
            let [r, g, b, a] = *c;
            let now = space.color_to_srgb(old.color_from_srgb(Rgba { r, g, b, a }));
            *c = [now.r, now.g, now.b, a];
        };
        let frame = self.state.frame;
        for layer in self.state.layers.iter_mut().filter(|l| l.vector.is_some()) {
            layer.each_cel(frame, |cel| {
                for object in cel.vector.iter_mut().flat_map(|v| &mut Arc::make_mut(v).objects) {
                    for paint in [&mut object.style.fill, &mut object.style.stroke].into_iter().flatten() {
                        paint.each_colour(reread);
                    }
                    let looks = object.text_mut().map(|t| &mut t.words.looks);
                    looks.into_iter().flatten().filter_map(|s| s.look.color.as_mut()).for_each(reread);
                }
            });
        }
        if let Some(indexed) = &mut self.state.indexed {
            for c in Arc::make_mut(indexed).variants.iter_mut().flat_map(|v| &mut v.colors) {
                *c = space.color_to_srgb(old.color_from_srgb(*c));
            }
        }
        self.state.space = space;
        self.damage_all();
        self.keep_all_to_palette();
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
        let (w, h, frame) = (self.state.width, self.state.height, self.state.frame);
        self.convert_tilesets(&convert);
        for layer in &mut self.state.layers {
            layer.each_cel(frame, |cel| {
                let set = cel.map.as_ref().and_then(|m| self.state.tilesets.iter().find(|t| t.id == m.tileset));
                cel.pixels = match (&cel.vector, &cel.map, set) {
                    (Some(vector), ..) => vector.render(w, h, &space),
                    (_, Some(map), Some(set)) => map.render(set, w, h),
                    _ => convert.layer(&cel.pixels),
                };
            });
        }
        self.state.space = space;
        self.damage_all();
        self.keep_all_to_palette();
        true
    }

    /// Say how large the image is on paper, which changes no pixel of it.
    pub fn set_ppi(&mut self, ppi: f32) -> bool {
        let ppi = Some(ppi.clamp(*paper::RANGE.start(), *paper::RANGE.end()));
        if ppi == self.state.ppi {
            return false;
        }
        self.checkpoint("Size on paper");
        self.state.ppi = ppi;
        true
    }

    /// Have files of the image keep 16 bits per channel, or only 8.
    pub fn set_deep(&mut self, deep: bool) -> bool {
        if deep == self.state.deep {
            return false;
        }
        self.checkpoint(if deep { "16 bits per channel in files" } else { "8 bits per channel in files" });
        self.state.deep = deep;
        true
    }

    /// Files of the image are written at 16 bits per channel where they
    /// can be: because that was asked for, or because the colour space is
    /// one that 8 bits are too coarse for.
    pub fn saves_deep(&self) -> bool {
        self.state.deep || !self.state.space.is_srgb() || self.state.has_twin_colours()
    }

    /// Approximate pixel memory held by the current state, in bytes.
    pub fn memory_bytes(&self) -> usize {
        // Tiles shared between layers (or within a filled one) count once.
        let mut seen = std::collections::HashSet::new();
        let pictures = |l: &'_ Layer| -> Vec<TileLayer> {
            let mut all: Vec<TileLayer> = l.mask.iter().map(|m| m.pixels.clone()).collect();
            l.for_each_cel(self.state.frame, |cel| all.push(cel.pixels.clone()));
            all
        };
        for pixels in self.state.layers.iter().flat_map(pictures) {
            for ty in 0..pixels.tiles_high() {
                for tx in 0..pixels.tiles_wide() {
                    if let Some(tile) = pixels.tile_arc(tx, ty) {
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
    fn adjustments_work_on_what_is_below_them() {
        let grey = Rgba::rgb(0.25, 0.25, 0.25);
        let mut d = Document::new(1, "t", 100, 80, Some(grey));
        d.add_adjustment(Effect::Invert);
        let shade = |d: &Document, x: i32| composite::sample_merged(d.source(), x, 5)[0];
        let near = |a: f32, b: f32| (a - b).abs() < 2e-3;
        assert!(near(shade(&d, 5), 0.75));
        assert!(!d.paintable() && !d.has_picture() && !d.editing_mask());
        // Half as much of it, and only on the left.
        d.active_layer_mut().opacity = 0.5;
        assert!(near(shade(&d, 5), 0.5));
        d.set_selection(Some(Selection::from_rect(100, 80, IRect::new(0, 0, 50, 80))), "select");
        d.add_mask();
        assert!(d.editing_mask() && d.paintable());
        assert!(near(shade(&d, 5), 0.5) && near(shade(&d, 80), 0.25), "{} {}", shade(&d, 5), shade(&d, 80));
        // A flat image, cell by cell, is the same as pixel by pixel.
        let flat = composite::flatten_to_layer(d.source());
        for x in [5, 49, 50, 80] {
            assert!(near(flat.get_f(x, 5)[0], shade(&d, x)));
        }
        // What is above is left alone; merged down it looks the same.
        d.state.active = 1;
        assert!(d.can_merge_down());
        let before = flat;
        d.state.active = 2;
        d.move_layer(-1);
        d.merge_down();
        assert_eq!(d.state.layers.len(), 2);
        assert!(d.state.layers[0].adjust.is_none());
        let after = composite::flatten_to_layer(d.source());
        for x in [5, 49, 50, 80] {
            assert!(near(after.get_f(x, 5)[0], before.get_f(x, 5)[0]));
        }
        d.undo();
        d.undo();
        d.set_adjustment(Effect::Threshold { level: 0.5 });
        d.set_adjustment(Effect::Threshold { level: 0.1 });
        assert_eq!(d.undo_label(), Some("Adjustment settings"));
        d.undo();
        assert_eq!(d.active_layer().adjust, Some(Effect::Invert));
    }

    #[test]
    fn clipped_layers_show_only_on_their_base() {
        let red = Rgba::rgb(1.0, 0.0, 0.0);
        let mut d = Document::new(1, "t", 64, 64, Some(Rgba::WHITE));
        // A half clear black box, with red and then an adjustment clipped to it.
        d.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 32, 64), Rgba::BLACK.to_px());
        d.active_layer_mut().opacity = 0.5;
        d.add_layer();
        d.active_layer_mut().pixels.fill_rect(IRect::new(16, 0, 64, 64), red.to_px());
        assert!(d.toggle_clip());
        let at = |d: &Document, x: i32| composite::sample_merged(d.source(), x, 5).map(|v| (v * 100.0).round() as i32);
        assert_eq!((at(&d, 5), at(&d, 20), at(&d, 50)), ([50, 50, 50, 100], [100, 50, 50, 100], [100, 100, 100, 100]));
        let flat = |d: &Document, x: i32| composite::flatten_to_layer(d.source()).get_f(x, 5).map(|v| (v * 100.0).round() as i32);
        assert_eq!((flat(&d, 5), flat(&d, 20), flat(&d, 50)), (at(&d, 5), at(&d, 20), at(&d, 50)));
        // An adjustment clipped as well changes the box and not the paper.
        d.add_adjustment(Effect::Invert);
        assert!(d.can_clip() && d.toggle_clip());
        assert_eq!(d.state.clip_base(3), Some(1));
        assert_eq!((at(&d, 5), at(&d, 20), at(&d, 50)), ([100, 100, 100, 100], [50, 100, 100, 100], [100, 100, 100, 100]));
        assert_eq!((flat(&d, 5), flat(&d, 20), flat(&d, 50)), (at(&d, 5), at(&d, 20), at(&d, 50)));
        // What is clipped goes with its base.
        d.state.layers[1].visible = false;
        assert!(!d.state.shown(2));
        assert_eq!((at(&d, 20), flat(&d, 20)), ([100; 4], [100; 4]));
        d.state.layers[1].visible = true;
        // Merged, all three look as they did.
        let before = (at(&d, 5), at(&d, 20), at(&d, 50));
        d.pick(1);
        d.pick_range(3);
        d.merge_down();
        assert_eq!(d.state.layers.len(), 2);
        assert_eq!((at(&d, 5), at(&d, 20), at(&d, 50)), before);
        // Nothing can be clipped to what is not there, or to an adjustment.
        d.state.active = 0;
        assert!(!d.can_clip() && !d.toggle_clip());
    }

    #[test]
    fn a_group_holds_what_is_clipped_to_it() {
        let mut d = Document::new(1, "t", 64, 64, Some(Rgba::WHITE));
        d.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 32, 64), Rgba::BLACK.to_px());
        d.group_layer();
        d.state.active = 2;
        // Above the group, not in it.
        let mut layer = d.fresh_layer("Glaze".to_owned());
        layer.pixels.fill(Rgba::rgb(0.0, 1.0, 0.0).to_px());
        layer.clip = true;
        d.state.layers.push(layer);
        assert_eq!(d.state.clip_base(3), Some(2));
        let flat = composite::flatten_to_layer(d.source());
        for (x, want) in [(5, [0.0, 1.0, 0.0, 1.0]), (50, [1.0; 4])] {
            assert_eq!(composite::sample_merged(d.source(), x, 5), want);
            assert_eq!(flat.get_f(x, 5), want);
        }
    }

    #[test]
    fn another_edit_after_undoing_a_saved_one_is_unsaved() {
        let mut d = Document::new(1, "t", 8, 8, None);
        d.add_layer();
        d.mark_saved();
        d.undo();
        assert!(d.is_modified());
        d.redo();
        assert!(!d.is_modified());
        d.undo();
        d.fill_layer(Rgba::BLACK);
        assert!(d.is_modified(), "as many steps as were saved, but not the same ones");
        // A file written in the meantime holds what there was then.
        let (version, copy) = (d.version(), d.snapshot());
        d.clear_layer();
        d.mark_saved_at(version);
        assert!(d.is_modified());
        assert!(!copy.state.layers[0].pixels.is_blank() && d.state.layers[0].pixels.is_blank());
        d.undo();
        assert!(!d.is_modified());
        d.mark_unsaved();
        assert!(d.is_modified());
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
        // Pixels and single colours go by different sums: they agree to a step.
        let painted = p3.color_from_srgb(red()).to_px();
        assert!(stored.iter().zip(painted).all(|(a, b)| a.abs_diff(b) <= 2), "{stored:?} and {painted:?}");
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
        assert_eq!(wide.state.layers[0].pixels.get(1, 1), painted);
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
        d.move_layer(-1);
        d.move_layer(-1); // nowhere further down to go: ignored
        assert_eq!((d.state.active, d.can_move_layer(-1), d.can_move_layer(1)), (0, false, true));
        d.move_layer(1);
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

    /// The rows of the layer list, bottom first, as "name" and depth.
    fn rows(d: &Document) -> Vec<(String, u8)> {
        d.state.layers.iter().map(|l| (l.name.clone(), l.depth)).collect()
    }

    fn row(name: &str, depth: u8) -> (String, u8) {
        (name.to_owned(), depth)
    }

    #[test]
    fn groups_hold_layers_which_go_in_and_out() {
        let mut d = Document::new(1, "x", 64, 64, Some(Rgba::WHITE));
        d.add_layer();
        d.state.active = 1;
        assert!(d.group_layer());
        assert_eq!(rows(&d), [row("Background", 0), row("Layer 1", 1), row("Group 1", 0), row("Layer 2", 0)]);
        assert_eq!((d.state.active, d.state.parent(1), d.state.unit_start(2)), (1, Some(2), 1));
        // Down and out of the group, and back in at the bottom of it.
        d.move_layer(-1);
        assert_eq!((rows(&d)[1].clone(), d.state.active), (row("Layer 1", 0), 1));
        d.move_layer(-1);
        assert_eq!(rows(&d), [row("Layer 1", 0), row("Background", 0), row("Group 1", 0), row("Layer 2", 0)]);
        d.move_layer(1);
        d.move_layer(1);
        assert_eq!(rows(&d), [row("Background", 0), row("Layer 1", 1), row("Group 1", 0), row("Layer 2", 0)]);
        // Up and out through the top, on over the layer above, and back.
        d.move_layer(1);
        assert_eq!((rows(&d), d.state.active), (vec![row("Background", 0), row("Group 1", 0), row("Layer 1", 0), row("Layer 2", 0)], 2));
        d.move_layer(1);
        assert_eq!((d.state.active, d.can_move_layer(1)), (3, false));
        d.move_layer(-1);
        d.move_layer(-1);
        assert_eq!((rows(&d), d.state.active), (vec![row("Background", 0), row("Layer 1", 1), row("Group 1", 0), row("Layer 2", 0)], 1));
        // The layer above comes down into the group, on top.
        d.state.active = 3;
        d.move_layer(-1);
        assert_eq!((rows(&d), d.state.active), (vec![row("Background", 0), row("Layer 1", 1), row("Layer 2", 1), row("Group 1", 0)], 2));
        // A new layer made on the group goes into it; one made on a layer goes above that.
        d.state.active = 3;
        d.add_layer();
        assert_eq!((rows(&d)[3].clone(), d.state.active), (row("Layer 3", 1), 3));
        // A group moves, is copied and goes with all it holds.
        d.state.active = 4;
        d.move_layer(-1);
        assert_eq!(rows(&d).last(), Some(&row("Background", 0)));
        assert_eq!((d.state.active, d.state.unit_start(3)), (3, 0));
        d.duplicate_layer();
        assert_eq!(d.state.layers.len(), 9);
        assert_eq!((rows(&d)[7].clone(), d.state.unit_start(7), d.state.active), (row("Group 1 copy", 0), 4, 7));
        let ids: std::collections::HashSet<u64> = d.state.layers.iter().map(|l| l.id).collect();
        assert_eq!(ids.len(), 9, "every copy is a layer of its own");
        // A group within a group, as deep as groups go and no deeper.
        d.state.active = 5;
        let mut made = 0;
        while d.group_layer() {
            made += 1;
        }
        assert_eq!((d.state.layers[5].depth, made), (MAX_DEPTH, MAX_DEPTH - 1));
        for _ in 0..made {
            assert!(d.ungroup());
        }
        assert_eq!((d.state.layers.len(), d.state.layers.iter().map(|l| l.depth).max()), (9, Some(1)));
        d.state.active = 3;
        d.delete_layer();
        assert_eq!(rows(&d), [row("Layer 1", 1), row("Layer 2", 1), row("Layer 3", 1), row("Group 1 copy", 0), row("Background", 0)]);
        // Taking a group apart leaves its layers; every step undoes.
        d.state.active = 3;
        assert!(d.ungroup());
        assert!(d.state.layers.iter().all(|l| l.depth == 0 && l.group.is_none()));
        assert!(!d.ungroup());
        while d.undo() {}
        assert_eq!(rows(&d), [row("Background", 0), row("Layer 1", 0)]);
    }

    #[test]
    fn groups_show_as_their_layers_would() {
        let mut d = Document::new(1, "x", 64, 64, Some(Rgba::rgb(0.5, 0.5, 0.5)));
        d.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 32, 64), red().to_px());
        d.active_layer_mut().blend = BlendMode::Multiply;
        d.add_layer();
        d.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 64, 32), Rgba::rgb(0.0, 0.0, 1.0).to_px());
        let look =
            |d: &Document| [(8, 8), (8, 48), (48, 8), (48, 48)].map(|(x, y)| sample_merged(d.source(), x, y).map(|v| (v * 1000.0).round()));
        let loose = look(&d);
        assert_eq!(loose[1], [500.0, 0.0, 0.0, 1000.0], "red multiplied onto grey");
        // Grouping changes nothing to see: the layers still meet what is below.
        d.state.active = 1;
        assert!(d.group_layer());
        d.state.active = 3;
        d.move_layer(-1);
        assert_eq!(rows(&d), [row("Background", 0), row("Layer 1", 1), row("Layer 2", 1), row("Group 1", 0)]);
        assert_eq!(look(&d), loose);
        // Isolated, the red has nothing to multiply with and is plain red.
        d.state.active = 3;
        d.active_layer_mut().group = Some(Group { isolate: true, folded: false });
        assert_eq!(look(&d)[1], [1000.0, 0.0, 0.0, 1000.0]);
        // At half strength the group fades as one picture: blue over red
        // stays blue, where two half-clear layers would let red through.
        d.active_layer_mut().group = Some(Group::default());
        d.active_layer_mut().opacity = 0.5;
        assert_eq!(look(&d)[0], [250.0, 250.0, 750.0, 1000.0]);
        assert_eq!(look(&d)[3], [500.0, 500.0, 500.0, 1000.0], "nothing of the group here");
        // Hidden, none of it shows, whatever its layers say.
        d.active_layer_mut().visible = false;
        assert!(d.state.layers[1].visible && !d.state.shown(1));
        assert_eq!(look(&d)[0], [500.0, 500.0, 500.0, 1000.0]);
        d.active_layer_mut().visible = true;
        // Flattening, and making the group one layer, keep the look.
        let before = look(&d);
        d.merge_down();
        assert_eq!((rows(&d), d.state.active), (vec![row("Background", 0), row("Group 1", 0)], 1));
        assert!(d.active_layer().group.is_none() && d.active_layer().opacity == 0.5);
        assert_eq!(look(&d), before);
        d.flatten();
        assert_eq!(look(&d), before);
    }

    #[test]
    fn masks_hide_without_removing() {
        let mut d = Document::new(1, "x", 128, 64, Some(Rgba::WHITE));
        d.active_layer_mut().pixels.fill(red().to_px());
        let look = |d: &Document, x, y| sample_merged(d.source(), x, y).map(|v| (v * 1000.0).round());
        let (white, pink, full) = ([1000.0; 4], [1000.0, 500.0, 500.0, 1000.0], [1000.0, 0.0, 0.0, 1000.0]);
        assert!(d.add_mask() && d.editing_mask() && !d.add_mask());
        assert_eq!(look(&d, 10, 10), full, "a new mask shows everything");
        // A stroke on the mask: black hides, and shows before it is finished.
        d.begin_stroke(StrokeMode::Paint(BlendMode::Normal), 1.0, "paint");
        d.overlay.as_mut().unwrap().buf.fill_rect(IRect::new(0, 0, 64, 64), Rgba::BLACK.to_px());
        assert_eq!((look(&d, 10, 10), look(&d, 100, 10)), (white, full));
        d.end_stroke(IRect::new(0, 0, 64, 64));
        assert_eq!((look(&d, 10, 10), look(&d, 100, 10)), (white, full));
        assert_eq!(d.active_layer().pixels.get(10, 10), red().to_px(), "the paint is still there");
        // Grey hides half; rubbing the mask out shows the layer again.
        d.begin_stroke(StrokeMode::Paint(BlendMode::Normal), 1.0, "paint");
        d.overlay.as_mut().unwrap().buf.fill_rect(IRect::new(64, 0, 128, 64), Rgba::rgb(0.5, 0.5, 0.5).to_px());
        d.end_stroke(IRect::new(64, 0, 128, 64));
        assert_eq!(look(&d, 100, 10), pink);
        d.begin_stroke(StrokeMode::Erase, 1.0, "erase");
        d.overlay.as_mut().unwrap().buf.fill_rect(IRect::new(0, 0, 32, 64), Rgba::BLACK.to_px());
        d.end_stroke(IRect::new(0, 0, 32, 64));
        assert_eq!((look(&d, 10, 10), look(&d, 40, 10)), (full, white));
        // The whole image, flattened, agrees with a pixel looked up.
        let flat = composite::flatten_to_layer(d.source());
        for x in [10, 40, 100] {
            assert_eq!(flat.get_f(x, 10).map(|v| (v * 1000.0).round()), look(&d, x, 10));
        }
        // Inverting a mask turns it round even where nothing was painted on it.
        assert!(d.apply_effect(&Effect::Invert));
        assert_eq!((look(&d, 10, 10), look(&d, 40, 10), look(&d, 100, 10)), (white, full, pink));
        assert!(d.undo());
        // Selecting from the mask gives what shows; switched off, the mask does nothing.
        assert!(d.select_mask());
        assert_eq!([10, 40, 100].map(|x| d.selection().unwrap().get(x, 10)), [255, 0, 128]);
        d.deselect();
        assert!(d.toggle_mask());
        assert_eq!(look(&d, 40, 10), full);
        assert!(d.toggle_mask());
        // Edits go to the paint again once the layer is what is edited.
        d.edit_mask = false;
        d.fill_layer(Rgba::rgb(0.0, 0.0, 1.0));
        assert_eq!((look(&d, 10, 10), look(&d, 40, 10)), ([0.0, 0.0, 1000.0, 1000.0], white));
        // The canvas turned on its side takes the mask along.
        d.rotate_quarter(true);
        assert_eq!(
            (look(&d, 10, 10), look(&d, 10, 40), look(&d, 10, 100)),
            ([0.0, 0.0, 1000.0, 1000.0], white, [500.0, 500.0, 1000.0, 1000.0])
        );
        d.rotate_quarter(false);
        // Applied, the mask is gone and so is the paint it hid.
        assert!(d.apply_mask() && d.active_layer().mask.is_none());
        assert_eq!((d.active_layer().pixels.get(40, 10), look(&d, 40, 10)), (PX_ZERO, white));
        assert_eq!(d.active_layer().pixels.get(100, 10)[3], 32768);
        assert!(!d.apply_mask() && !d.delete_mask() && !d.toggle_mask() && !d.select_mask());
        // A mask made with something selected shows just that.
        d.select(Selection::from_rect(128, 64, IRect::new(0, 0, 16, 64)), SelectOp::Replace, "select");
        assert!(d.add_mask());
        d.deselect();
        assert_eq!((look(&d, 10, 10), look(&d, 20, 10)), ([0.0, 0.0, 1000.0, 1000.0], white));
        assert!(d.delete_mask());
        assert_eq!(look(&d, 20, 10), [0.0, 0.0, 1000.0, 1000.0]);
    }

    #[test]
    fn groups_take_masks_and_merging_works_masks_in() {
        let mut d = Document::new(1, "x", 64, 64, Some(Rgba::WHITE));
        d.active_layer_mut().pixels.fill(red().to_px());
        d.add_layer();
        d.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 64, 32), Rgba::BLACK.to_px());
        let look = |d: &Document, x, y| sample_merged(d.source(), x, y).map(|v| (v * 1000.0).round());
        // A group cannot be painted on, but its mask can: it hides all the group holds.
        d.state.active = 1;
        d.group_layer();
        d.state.active = 3;
        d.move_layer(-1);
        d.state.active = 3;
        assert!(d.active_layer().group.is_some() && !d.paintable());
        let depth = d.undo_depth();
        d.fill_layer(Rgba::BLACK);
        d.clear_layer();
        assert!(d.copy().is_none() && !d.apply_effect(&Effect::Invert));
        assert_eq!(d.undo_depth(), depth, "nothing happens to a group that has no picture");
        d.select(Selection::from_rect(64, 64, IRect::new(0, 0, 32, 64)), SelectOp::Replace, "select");
        assert!(d.add_mask() && d.paintable() && !d.can_apply_mask());
        d.deselect();
        assert_eq!([(8, 8), (8, 48), (48, 8), (48, 48)].map(|(x, y)| look(&d, x, y)[1]), [0.0, 0.0, 1000.0, 1000.0]);
        assert_eq!(look(&d, 8, 48), [1000.0, 0.0, 0.0, 1000.0]);
        // One layer made of the group keeps the mask.
        d.merge_down();
        assert!(d.active_layer().mask.is_some() && d.active_layer().group.is_none());
        assert_eq!(
            [(8, 8), (8, 48), (48, 8)].map(|(x, y)| look(&d, x, y)),
            [[0.0, 0.0, 0.0, 1000.0], [1000.0, 0.0, 0.0, 1000.0], [1000.0; 4]]
        );
        // Merged into the layer below, what the mask hid is gone for good.
        assert!(d.can_merge_down());
        d.merge_down();
        assert_eq!((d.state.layers.len(), d.active_layer().mask.is_none()), (1, true));
        assert_eq!(
            [(8, 8), (8, 48), (48, 8)].map(|(x, y)| look(&d, x, y)),
            [[0.0, 0.0, 0.0, 1000.0], [1000.0, 0.0, 0.0, 1000.0], [1000.0; 4]]
        );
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
    fn a_layer_of_shapes_keeps_its_shapes_and_its_paint_in_step() {
        use crate::colorspace::Standard;
        use crate::vector::{Kind, Path, Style};
        let mut d = Document::new(1, "t", 200, 100, Some(Rgba::WHITE));
        d.checkpoint("Shape");
        let id = d.add_vector_layer_in_step("Shapes");
        let mut vector = Vector::default();
        let shape =
            vector.add(Kind::Path(Path::rect(vec2(20.0, 10.0), vec2(60.0, 40.0))), Style::new(Some(red()), None, 0.0), Affine::IDENTITY);
        assert!(d.set_vector(id, vector));
        assert_eq!((d.state.layers.len(), d.active_layer().name.as_str(), d.undo_depth()), (3, "Shapes 1", 1));
        assert_eq!(d.active_layer().pixels.content_bounds(), IRect::new(20, 10, 60, 40));
        assert_eq!(d.active_layer().pixels.get(30, 20), red().to_px());
        // Nothing paints on it but its shapes; it can still be read.
        assert!(!d.paintable() && d.has_picture() && d.active_vector().is_some());
        d.clear_layer();
        d.fill_layer(Rgba::BLACK);
        assert!(d.cut().is_none() && d.copy().is_some() && d.undo_depth() == 1);
        assert_eq!(d.active_layer().pixels.get(30, 20), red().to_px());
        // A change to the shapes is a step, and one that changes nothing is none.
        assert!(d.edit_vector(id, "Move object", |v| v.get_mut(shape).unwrap().matrix = Affine::translate(vec2(100.0, 50.0))));
        assert!(!d.edit_vector(id, "Nothing", |_| {}));
        assert_eq!((d.undo_depth(), d.active_layer().pixels.content_bounds()), (2, IRect::new(120, 60, 160, 90)));
        d.undo();
        assert_eq!(d.active_layer().pixels.content_bounds(), IRect::new(20, 10, 60, 40));
        assert_eq!(d.vector_of(id).unwrap().objects[0].matrix, Affine::IDENTITY);

        // The canvas turned, mirrored, cropped and scaled takes the shapes
        // with it: they are painted afresh where they now are.
        d.flip_horizontal();
        assert_eq!(d.active_layer().pixels.content_bounds(), IRect::new(140, 10, 180, 40));
        d.flip_vertical();
        assert_eq!(d.active_layer().pixels.content_bounds(), IRect::new(140, 60, 180, 90));
        d.rotate_quarter(true);
        assert_eq!((d.width(), d.height()), (100, 200));
        assert_eq!(d.active_layer().pixels.content_bounds(), IRect::new(10, 140, 40, 180));
        d.rotate_quarter(false);
        assert_eq!(d.active_layer().pixels.content_bounds(), IRect::new(140, 60, 180, 90));
        d.resize_canvas(100, 60, -100, -40);
        assert_eq!(d.active_layer().pixels.content_bounds(), IRect::new(40, 20, 80, 50));
        assert!(d.scale_image(300, 180, Filter::Cubic));
        // Scaled paint would have soft edges; scaled shapes have crisp ones.
        assert_eq!(d.active_layer().pixels.content_bounds(), IRect::new(120, 60, 240, 150));
        assert_eq!((d.active_layer().pixels.get(120, 60), d.active_layer().pixels.get(239, 149)), (red().to_px(), red().to_px()));

        // Another colour space keeps the colour, in its own numbers.
        assert!(d.convert_space(ColorSpace::standard(Standard::DisplayP3)));
        let p3 = d.active_layer().pixels.get(130, 70);
        assert!(p3[1] > 10_000 && p3[0] < 65_000, "{p3:?}");
        assert!(d.assign_space(ColorSpace::srgb()));
        // Told the numbers mean sRGB after all, the shape is the colour they are there.
        let now = d.vector_of(id).unwrap().objects[0].style.fill.as_ref().unwrap().colour();
        assert!(now.r > 0.9 && now.g > 0.15, "{now:?}");
        d.undo();
        d.undo();
        assert_eq!(d.active_layer().pixels.get(130, 70), red().to_px());

        // A copy has shapes of its own; made paint of, it can be painted on.
        d.duplicate_layer();
        assert!(d.active_layer().vector.is_some() && d.active_layer().name == "Shapes 1 copy");
        assert!(d.rasterise_layer() && !d.rasterise_layer() && d.paintable());
        assert_eq!(d.active_layer().pixels.get(130, 70), red().to_px());
        // Paint merged into shapes makes paint of the two.
        assert!(d.can_merge_down());
        d.merge_down();
        assert!(d.active_layer().vector.is_none() && d.active_layer().name == "Shapes 1");
        d.undo();
        d.state.active = d.state.layers.len() - 2;
        assert!(d.active_layer().vector.is_some());
        // So does working a mask into them.
        assert!(d.add_mask() && d.paintable());
        assert!(d.apply_mask() && d.active_layer().vector.is_none());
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
