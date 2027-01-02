//! Filters that stay on a layer: the paint is kept as it is, and shown as
//! the filters make it. They can be set differently or taken off at any time,
//! and whatever is painted goes through them.
//!
//! What they make of the paint is kept until it changes, and then made anew
//! only where the change can be seen.
//!
//! On a group they work on all that is in it, laid together.

use crate::color::PX_ZERO;
use crate::colorspace::ColorSpace;
use crate::composite::{Source, Work, merge_stroke_tile};
use crate::document::{DocState, Layer, StrokeMode, StrokeOverlay};
use crate::filters::{Effect, EffectKind};
use crate::looks::{self, Style};
use crate::selection::{MaskTile, Selection};
use crate::tiles::{IRect, TILE, TILE_AREA, TILE_SHIFT, TileData, TileLayer};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::ops::Range;
use std::sync::{Arc, Mutex};

/// The most of them there can be on a layer.
pub const MOST: usize = 12;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiveFilter {
    pub effect: Effect,
    #[serde(default = "yes")]
    pub on: bool,
    /// How much of what it does shows, from 0 to 1.
    #[serde(default = "all")]
    pub much: f32,
}

fn yes() -> bool {
    true
}

fn all() -> f32 {
    1.0
}

impl LiveFilter {
    pub fn new(effect: Effect) -> Self {
        Self { effect, on: true, much: 1.0 }
    }

    fn shown(&self) -> bool {
        self.on && self.much > 0.0
    }
}

/// The filters of a layer, in the order they are worked.
#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub struct Live {
    pub list: Vec<LiveFilter>,
    #[serde(skip)]
    made: Mutex<Option<Made>>,
    /// Of a group: what is in it as one picture.
    #[serde(skip)]
    gathered: Mutex<Option<Gathered>>,
}

impl PartialEq for Live {
    fn eq(&self, other: &Self) -> bool {
        self.list == other.list
    }
}

impl std::fmt::Debug for Live {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.list.fmt(f)
    }
}

/// What came out, and all that it came from.
struct Made {
    paint: TileLayer,
    stroke: Option<Stroke>,
    space: ColorSpace,
    /// The paint with the stroke on it.
    whole: TileLayer,
    out: TileLayer,
    /// Where a stroke ran, filters that look at all of the picture are still
    /// to be worked.
    rough: bool,
    /// It was made in haste, to be looked at for a moment and no more: see
    /// `haste.rs`.
    draft: bool,
}

/// A stroke that is being painted.
struct Stroke {
    buf: TileLayer,
    opacity: f32,
    mode: StrokeMode,
    alpha_lock: bool,
    within: Option<Arc<Selection>>,
}

impl Stroke {
    fn of(ov: &StrokeOverlay) -> Self {
        Self { buf: ov.buf.clone(), opacity: ov.opacity, mode: ov.mode, alpha_lock: ov.alpha_lock, within: ov.mask.clone() }
    }

    /// Whether a tile of the two goes onto paint in the same way.
    fn alike(&self, other: &Stroke) -> bool {
        self.opacity == other.opacity
            && self.mode == other.mode
            && self.alpha_lock == other.alpha_lock
            && self.within.as_ref().map(Arc::as_ptr) == other.within.as_ref().map(Arc::as_ptr)
    }
}

/// What is in a group as one picture, and all that it came from.
struct Gathered {
    /// The rows in the group, each with its paint as it shows.
    rows: Vec<Layer>,
    /// A stroke, and the row it is on or on whose mask it is.
    stroke: Option<(usize, bool, Stroke)>,
    boxes: Vec<(u64, IRect)>,
    space: ColorSpace,
    whole: TileLayer,
}

/// Whether the strokes in two pictures may differ in what they do to a tile.
fn strokes_differ(a: Option<&Stroke>, b: Option<&Stroke>, tx: i32, ty: i32) -> bool {
    let tile = |s: Option<&Stroke>| s.and_then(|s| s.buf.tile_arc(tx, ty).cloned());
    let (now, before) = (tile(a), tile(b));
    if now.is_none() && before.is_none() {
        return false;
    }
    !a.zip(b).is_some_and(|(a, b)| a.alike(b)) || !same(now.as_ref(), before.as_ref())
}

/// The tiles that an area touches, in an image of so many.
fn tiles_of(area: IRect, tw: i32, th: i32) -> Vec<(i32, i32)> {
    if area.is_empty() {
        return Vec::new();
    }
    let (across, down) = ((area.x0 >> TILE_SHIFT, (area.x1 - 1) >> TILE_SHIFT), (area.y0 >> TILE_SHIFT, (area.y1 - 1) >> TILE_SHIFT));
    (down.0.max(0)..=down.1.min(th - 1)).flat_map(|ty| (across.0.max(0)..=across.1.min(tw - 1)).map(move |tx| (tx, ty))).collect()
}

fn area_of(tx: i32, ty: i32) -> IRect {
    IRect::new(tx << TILE_SHIFT, ty << TILE_SHIFT, (tx + 1) << TILE_SHIFT, (ty + 1) << TILE_SHIFT)
}

fn same(a: Option<&Arc<TileData>>, b: Option<&Arc<TileData>>) -> bool {
    a.map(Arc::as_ptr) == b.map(Arc::as_ptr)
}

/// How far around it a change of paint can be seen after these filters, if
/// that is not everywhere.
pub(crate) fn reach<'a>(list: impl Iterator<Item = &'a LiveFilter>) -> Option<i32> {
    list.filter(|f| f.shown()).map(|f| f.effect.reach()).sum()
}

impl Live {
    pub fn new(list: Vec<LiveFilter>) -> Self {
        Self { list, made: Mutex::new(None), gathered: Mutex::new(None) }
    }

    /// As it may come from a file: with nothing in it that cannot be.
    pub fn checked(mut self) -> Self {
        self.list.truncate(MOST);
        for f in &mut self.list {
            f.much = if f.much.is_finite() { f.much.clamp(0.0, 1.0) } else { 1.0 };
        }
        self
    }

    pub fn is_on(&self) -> bool {
        self.list.iter().any(LiveFilter::shown)
    }

    /// How far a change of paint can be seen, in an image of this size.
    pub fn reach(&self, w: i32, h: i32) -> i32 {
        let most = w.max(h);
        reach(self.list.iter()).map_or(most, |r| r.min(most))
    }

    /// The same while a stroke is being painted, when those that look at all of
    /// the picture wait.
    pub fn reach_in_haste(&self) -> i32 {
        reach(self.list.iter().filter(|f| f.effect.reach().is_some())).unwrap_or(0)
    }

    /// The same for an image scaled by so much.
    pub fn scaled(&self, by: f32) -> Self {
        Self::new(self.list.iter().map(|f| LiveFilter { effect: f.effect.scaled(by), ..f.clone() }).collect())
    }

    /// The paint as the filters make it, with a stroke on it if one is being
    /// painted there.
    pub fn of(&self, paint: &TileLayer, overlay: Option<&StrokeOverlay>, space: &ColorSpace) -> TileLayer {
        self.worked(paint, overlay.map(Stroke::of), overlay.is_some(), space)
    }

    /// What is in the group at `index` as the filters make it. The rows in it
    /// that have filters themselves are seen to already.
    pub fn of_group(&self, work: &Work, index: usize) -> TileLayer {
        let st = work.state;
        let held = st.unit_start(index)..index;
        let painting = work.overlay.is_some_and(|ov| held.contains(&ov.layer));
        let whole = self.gather(work, held);
        self.worked(&whole, None, painting, &st.space)
    }

    /// The rows that a group holds as one picture, made anew where something
    /// changed since the last time.
    fn gather(&self, work: &Work, held: Range<usize>) -> TileLayer {
        let st = work.state;
        let depth = st.layers[held.end].depth + 1;
        let rows: Vec<Layer> = held
            .clone()
            .map(|i| {
                let layer = &st.layers[i];
                let pixels = work.as_filtered(i).unwrap_or(&layer.pixels).clone();
                Layer { pixels, cels: Vec::new(), vector: None, map: None, ..layer.clone() }
            })
            .collect();
        let of_row = |ov: &StrokeOverlay| {
            let within = held.contains(&ov.layer) && (ov.on_mask || work.as_filtered(ov.layer).is_none());
            within.then(|| (ov.layer - held.start, ov.on_mask, Stroke::of(ov)))
        };
        let stroke = work.overlay.and_then(of_row);
        let boxes: Vec<_> = looks::boxes(st, work.overlay).into_iter().filter(|(id, _)| rows.iter().any(|r| r.id == *id)).collect();
        let (tw, th) = (TileLayer::new(st.width, st.height).tiles_wide(), TileLayer::new(st.width, st.height).tiles_high());
        let old = self.gathered.lock().ok().and_then(|mut g| g.take()).filter(|old| {
            (old.whole.width(), old.whole.height()) == (st.width, st.height)
                && old.space == st.space
                && old.boxes == boxes
                && old.rows.len() == rows.len()
                && old.rows.iter().zip(&rows).all(|(a, b)| a.set_alike(b))
        });
        let mut dirty = st.bounds();
        let mut whole = TileLayer::new(st.width, st.height);
        if let Some(old) = old {
            dirty = IRect::EMPTY;
            let on = |s: &'_ Option<(usize, bool, Stroke)>| s.as_ref().map(|(row, mask, _)| (*row, *mask));
            let moved = on(&stroke).is_some() && on(&old.stroke).is_some() && on(&stroke) != on(&old.stroke);
            for (tx, ty) in tiles_of(st.bounds(), tw, th) {
                let painted = match moved {
                    true => [&stroke, &old.stroke].into_iter().flatten().any(|(.., s)| s.buf.tile(tx, ty).is_some()),
                    false => strokes_differ(stroke.as_ref().map(|s| &s.2), old.stroke.as_ref().map(|s| &s.2), tx, ty),
                };
                let mask = |l: &'_ Layer| l.mask.as_ref().and_then(|m| m.pixels.tile_arc(tx, ty).cloned());
                let differ = |(a, b): (&Layer, &Layer)| {
                    !same(a.pixels.tile_arc(tx, ty), b.pixels.tile_arc(tx, ty)) || !same(mask(a).as_ref(), mask(b).as_ref())
                };
                if painted || rows.iter().zip(&old.rows).any(differ) {
                    dirty.add(area_of(tx, ty));
                }
            }
            if !dirty.is_empty() {
                // Shadows and the like of what changed.
                let around = |i: usize| {
                    st.groups_over(i)
                        .take_while(|g| *g < held.end)
                        .chain([i])
                        .map(|r| st.layers[r].style_on().map_or(0, Style::reach))
                        .sum()
                };
                dirty = dirty.expand(held.clone().map(around).max().unwrap_or(0)).intersect(st.bounds());
            }
            whole = old.whole;
        }
        let made: Vec<_> =
            tiles_of(dirty, tw, th).into_par_iter().map(|(tx, ty)| ((tx, ty), work.rows_tile(held.clone(), depth, tx, ty))).collect();
        for ((tx, ty), tile) in made {
            if tile.as_deref() != whole.tile(tx, ty) {
                whole.set_tile(tx, ty, tile.map(Arc::<TileData>::from));
            }
        }
        if let Ok(mut gathered) = self.gathered.lock() {
            *gathered = Some(Gathered { rows, stroke, boxes, space: st.space.clone(), whole: whole.clone() });
        }
        whole
    }

    /// What is in the group at `index` as one picture, to work filters on.
    pub fn ground(&self, work: &Work, index: usize) -> TileLayer {
        self.gather(work, work.state.unit_start(index)..index)
    }

    /// Other filters in the place of these, with what they come to if that is
    /// known: of which paint, what it is, and whether that is but a draft.
    pub fn instead(&self, list: Vec<LiveFilter>, known: Option<(TileLayer, TileLayer, bool)>, space: &ColorSpace) -> Live {
        let gathered = self.gathered.lock().ok().and_then(|mut g| g.take());
        let made = known.map(|(paint, out, draft)| {
            let mut whole = paint.clone();
            whole.set_around([false; 2]);
            Made { paint, stroke: None, space: space.clone(), whole, out, rough: false, draft }
        });
        Self { list, made: Mutex::new(made), gathered: Mutex::new(gathered) }
    }

    /// Whether what is shown of it is not what it comes to in the end.
    pub fn is_draft(&self) -> bool {
        self.made.lock().is_ok_and(|m| m.as_ref().is_some_and(|m| m.draft))
    }

    fn worked(&self, paint: &TileLayer, stroke: Option<Stroke>, painting: bool, space: &ColorSpace) -> TileLayer {
        // Nobody waits for another: whoever comes meanwhile starts afresh.
        let old = self.made.lock().ok().and_then(|mut m| m.take());
        if let Some(m) = old.as_ref().filter(|m| m.draft && stroke.is_none() && m.paint.is_same(paint)) {
            let out = m.out.clone();
            if let Ok(mut made) = self.made.lock() {
                *made = old;
            }
            return out;
        }
        let old = old
            .filter(|m| !m.draft)
            .filter(|m| (m.paint.width(), m.paint.height()) == (paint.width(), paint.height()) && m.space == *space);
        let (tw, th) = (paint.tiles_wide(), paint.tiles_high());
        let (mut whole, mut out, mut dirty) = match &old {
            Some(m) => (m.whole.clone(), Some(m.out.clone()), IRect::EMPTY),
            None => (paint.clone(), None, paint.bounds()),
        };
        whole.set_around([false; 2]);
        // All of the picture cannot be made anew at every move of the pen.
        let hasty = painting && old.is_some() && reach(self.list.iter()).is_none();
        let mut rough = old.as_ref().is_some_and(|m| m.rough);
        if rough && !hasty {
            (dirty, rough) = (paint.bounds(), false);
        }
        for (tx, ty) in (0..th).flat_map(|ty| (0..tw).map(move |tx| (tx, ty))) {
            if let Some(m) = &old
                && !strokes_differ(stroke.as_ref(), m.stroke.as_ref(), tx, ty)
                && same(paint.tile_arc(tx, ty), m.paint.tile_arc(tx, ty))
            {
                continue;
            }
            let new = stroke.as_ref().and_then(|s| s.buf.tile_arc(tx, ty).cloned());
            let own = paint.tile_arc(tx, ty);
            let tile = match (&stroke, new) {
                (Some(s), Some(new)) => {
                    let within = s.within.as_ref().map_or(MaskTile::Full, |m| m.tile(tx, ty));
                    let mut tile = Box::new([PX_ZERO; TILE_AREA]);
                    merge_stroke_tile([tx, ty], own.map(|t| &**t), &new, s.opacity, s.mode, s.alpha_lock, within, &mut tile);
                    (!tile.iter().all(|p| *p == PX_ZERO)).then(|| Arc::<TileData>::from(tile))
                }
                _ => own.cloned(),
            };
            // A stroke that has ended is paint like what was shown of it.
            if old.is_some() && tile.as_deref() == whole.tile(tx, ty) {
                continue;
            }
            dirty.add(area_of(tx, ty));
            whole.set_tile(tx, ty, tile);
        }
        if !dirty.is_empty() {
            rough |= hasty;
            out = Some(self.make(&whole, out, dirty, space, hasty));
        }
        let out = out.unwrap_or_else(|| whole.clone());
        if let Ok(mut made) = self.made.lock() {
            *made = Some(Made { paint: paint.clone(), stroke, space: space.clone(), whole, out: out.clone(), rough, draft: false });
        }
        out
    }

    /// Work the filters on `whole`, of which only `dirty` is not what `before`
    /// was made from: in haste, with only those filters that look no further
    /// than some way.
    fn make(&self, whole: &TileLayer, before: Option<TileLayer>, dirty: IRect, space: &ColorSpace, hasty: bool) -> TileLayer {
        let bounds = whole.bounds();
        let on: Vec<&LiveFilter> = self.list.iter().filter(|f| f.shown() && !(hasty && f.effect.reach().is_none())).collect();
        // All that changes, in whole tiles.
        let seen = reach(on.iter().copied()).map_or(bounds, |r| dirty.expand(r).intersect(bounds));
        let seen = IRect::new(
            seen.x0 & !(TILE - 1),
            seen.y0 & !(TILE - 1),
            ((seen.x1 + TILE - 1) & !(TILE - 1)).min(bounds.x1),
            ((seen.y1 + TILE - 1) & !(TILE - 1)).min(bounds.y1),
        );
        let part = before.filter(|_| seen.area() * 3 < bounds.area() * 2);
        let now = work_on(whole, &on, part.is_some().then_some(seen), space);
        let Some(mut out) = part else { return now };
        for ty in (seen.y0 >> TILE_SHIFT)..=((seen.y1 - 1) >> TILE_SHIFT) {
            for tx in (seen.x0 >> TILE_SHIFT)..=((seen.x1 - 1) >> TILE_SHIFT) {
                out.set_tile(tx, ty, now.tile_arc(tx, ty).cloned());
            }
        }
        out
    }
}

/// What some filters make of a picture, or of a part of it: what is outside of
/// that is then of no use.
pub fn work(whole: &TileLayer, list: &[LiveFilter], area: Option<IRect>, space: &ColorSpace) -> TileLayer {
    work_on(whole, &list.iter().filter(|f| f.shown()).collect::<Vec<_>>(), area, space)
}

fn work_on(whole: &TileLayer, on: &[&LiveFilter], area: Option<IRect>, space: &ColorSpace) -> TileLayer {
    let bounds = whole.bounds();
    let mut now = whole.clone();
    for (i, f) in on.iter().enumerate() {
        // Those to come look further.
        let sel = area.map(|area| {
            let needs = reach(on[i + 1..].iter().copied()).map_or(bounds, |r| area.expand(r).intersect(bounds));
            Selection::from_rect(bounds.x1, bounds.y1, needs)
        });
        let next = f.effect.apply(&now, space, sel.as_ref());
        now = if f.much < 1.0 { between(&now, &next, f.much) } else { next };
    }
    now
}

/// So much of the way from one picture to another.
fn between(a: &TileLayer, b: &TileLayer, much: f32) -> TileLayer {
    let mut out = b.clone();
    let places = (0..a.tiles_high()).flat_map(|ty| (0..a.tiles_wide()).map(move |tx| (tx, ty)));
    let differ: Vec<(i32, i32)> = places.filter(|&(tx, ty)| !same(a.tile_arc(tx, ty), b.tile_arc(tx, ty))).collect();
    let share = (much * 65536.0) as i64;
    let done: Vec<_> = differ
        .into_par_iter()
        .map(|(tx, ty)| {
            let (a, b) = (a.tile(tx, ty), b.tile(tx, ty));
            let mut tile = Box::new([PX_ZERO; TILE_AREA]);
            for (i, p) in tile.iter_mut().enumerate() {
                let (a, b) = (a.map_or(PX_ZERO, |t| t[i]), b.map_or(PX_ZERO, |t| t[i]));
                *p = std::array::from_fn(|c| {
                    let (a, b) = (i64::from(a[c]), i64::from(b[c]));
                    (a + (((b - a) * share + 32768) >> 16)) as u16
                });
            }
            ((tx, ty), (!tile.iter().all(|p| *p == PX_ZERO)).then(|| Arc::<TileData>::from(tile)))
        })
        .collect();
    done.into_iter().for_each(|((tx, ty), tile)| out.set_tile(tx, ty, tile));
    out
}

impl Layer {
    /// Its filters, if there are any to be shown.
    pub fn live_on(&self) -> Option<&Live> {
        self.live.as_deref().filter(|l| self.can_have_live() && l.is_on())
    }

    /// Whether it can have any: what changes the colours below it cannot.
    pub fn can_have_live(&self) -> bool {
        self.adjust.is_none() && self.quick.is_none()
    }

    /// The paint as it shows.
    pub fn filtered(&self, space: &ColorSpace) -> TileLayer {
        self.live_on().map_or_else(|| self.pixels.clone(), |l| l.of(&self.pixels, None, space))
    }
}

impl DocState {
    /// Filters of which there is only a draft are worked when they are next
    /// needed.
    pub fn settle_live(&mut self) {
        for l in &mut self.layers {
            if let Some(live) = l.live.as_ref().filter(|f| f.is_draft()) {
                l.live = Some(Arc::new(live.instead(live.list.clone(), None, &self.space)));
            }
        }
    }

    /// The same image with all filters made part of the paint, for files
    /// that know of none. Groups that have some become one layer. Whether there
    /// were any is told too.
    pub fn without_live(&self) -> (DocState, bool) {
        self.without_live_but(|_| false)
    }

    /// The same, but the filters of some layers stay.
    pub fn without_live_but(&self, stays: impl Fn(&Live) -> bool) -> (DocState, bool) {
        let mut out = self.clone();
        let mut any = false;
        let mut at = out.layers.len();
        while at > 0 {
            at -= 1;
            if out.layers[at].group.is_none() || out.layers[at].live_on().is_none_or(&stays) {
                continue;
            }
            let start = out.unit_start(at);
            let shown = std::mem::replace(&mut out.layers[at].visible, true);
            let made = Work::new(Source { state: &out, overlay: None }).as_filtered(at).cloned();
            let group = &mut out.layers[at];
            (group.visible, group.group, group.live) = (shown, None, None);
            group.pixels = made.unwrap_or_else(|| TileLayer::new(self.width, self.height));
            out.layers.drain(start..at);
            out.active = if out.active >= at { out.active - (at - start) } else { out.active.min(start) };
            (at, any) = (start, true);
        }
        for layer in &mut out.layers {
            if layer.live_on().is_some_and(&stays) {
                continue;
            }
            if layer.live_on().is_some() {
                let pixels = layer.filtered(&self.space);
                (layer.pixels, layer.vector, layer.map) = (pixels, None, None);
                any = true;
            }
            layer.live = None;
        }
        (out, any)
    }
}

/// What can stay on a layer: all but what takes its colours from somewhere
/// each time it is begun.
pub fn kinds() -> impl Iterator<Item = EffectKind> {
    EffectKind::ALL.into_iter().filter(|k| !matches!(k, EffectKind::Likeness))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blend::BlendMode;
    use crate::color::Rgba;
    use crate::composite::{flatten_to_layer, sample_merged};
    use crate::document::Document;

    /// A picture with something everywhere, not all of it solid.
    fn doc() -> Document {
        let mut d = Document::new(1, "a", 420, 330, None);
        let px = &mut d.active_layer_mut().pixels;
        for (x, y) in (0..330).flat_map(|y| (0..420).map(move |x| (x, y))) {
            let v = ((x / 9 + y / 13) % 5) as f32 / 4.0;
            if (x / 40 + y / 50) % 3 != 0 {
                px.put(x, y, Rgba { r: v, g: 1.0 - v, b: (x % 64) as f32 / 64.0, a: 0.4 + 0.6 * v }.to_px());
            }
        }
        d
    }

    fn far(a: &TileLayer, b: &TileLayer) -> i32 {
        let places = (0..330).flat_map(|y| (0..420).map(move |x| (x, y)));
        places
            .flat_map(|(x, y)| (0..4).map(move |c| (x, y, c)))
            .map(|(x, y, c)| (a.get(x, y)[c] as i32 - b.get(x, y)[c] as i32).abs())
            .max()
            .unwrap()
    }

    #[test]
    fn paint_is_shown_filtered_and_stays_itself() {
        let mut d = doc();
        let paint = d.active_layer().pixels.clone();
        d.set_live(vec![LiveFilter::new(Effect::Invert)]);
        let was = Rgba::from_premul(paint.get_f(60, 20));
        let now = Rgba::from_premul(sample_merged(d.source(), 60, 20));
        assert!((was.r + now.r - 1.0).abs() < 0.01 && d.active_layer().pixels.same_as(&paint));
        d.set_live(vec![LiveFilter { much: 0.5, ..LiveFilter::new(Effect::Invert) }]);
        let now = Rgba::from_premul(sample_merged(d.source(), 60, 20));
        assert!((now.r - 0.5).abs() < 0.01);
        assert!(d.bake_live() && d.active_layer().live.is_none());
        let now = Rgba::from_premul(d.active_layer().pixels.get_f(60, 20));
        assert!((now.r - 0.5).abs() < 0.01);
    }

    #[test]
    fn what_is_made_anew_in_part_is_as_if_made_whole() {
        for kind in EffectKind::ALL {
            let mut d = doc();
            let filters = vec![LiveFilter::new(kind.start()), LiveFilter { much: 0.7, ..LiveFilter::new(Effect::Blur { radius: 3.0 }) }];
            d.set_live(filters.clone());
            flatten_to_layer(d.source());
            d.active_layer_mut().pixels.fill_rect(IRect::new(200, 100, 215, 104), Rgba::rgb(0.9, 0.1, 0.2).to_px());
            d.active_layer_mut().pixels.fill_rect(IRect::new(3, 3, 9, 30), PX_ZERO);
            let part = flatten_to_layer(d.source());
            let fresh = Live::new(filters).of(&d.active_layer().pixels, None, &d.state.space);
            assert!(far(&part, &fresh) <= 40, "{}: {}", kind.name(), far(&part, &fresh));
        }
    }

    #[test]
    fn what_is_slow_catches_up_when_the_pen_is_lifted() {
        let mut d = doc();
        d.set_live(vec![LiveFilter::new(EffectKind::RadialBlur.start()), LiveFilter::new(Effect::Invert)]);
        let before = flatten_to_layer(d.source());
        d.begin_stroke(StrokeMode::Paint(BlendMode::Normal), 1.0, "Brush");
        d.overlay.as_mut().unwrap().buf.fill_rect(IRect::new(100, 60, 120, 90), Rgba::WHITE.to_px());
        let during = flatten_to_layer(d.source());
        assert!(during.get(110, 75)[0] < 300 && during.get(400, 300) == before.get(400, 300));
        d.end_stroke(IRect::new(100, 60, 120, 90));
        let fresh = Live::new(d.active_layer().live.as_ref().unwrap().list.clone()).of(&d.active_layer().pixels, None, &d.state.space);
        assert!(far(&flatten_to_layer(d.source()), &fresh) <= 2);
    }

    /// A group of two layers over a third, with a shadow on one of them.
    fn grouped() -> Document {
        let mut d = doc();
        d.add_layer();
        d.active_layer_mut().pixels.fill_rect(IRect::new(150, 90, 260, 200), Rgba::rgb(0.2, 0.5, 0.9).to_px());
        d.add_layer();
        d.active_layer_mut().pixels.fill_rect(IRect::new(230, 150, 300, 260), Rgba::rgb(0.9, 0.6, 0.1).to_px());
        d.set_style(Style { looks: vec![looks::Look::new(looks::LookKind::Shadow)], ..Style::default() });
        d.state.layers[1].depth = 1;
        d.state.layers[2].depth = 1;
        let mut group = d.state.layers[2].clone();
        (group.id, group.depth, group.style) = (900, 0, None);
        group.group = Some(crate::document::Group { isolate: false, folded: false });
        group.pixels = TileLayer::new(420, 330);
        d.state.layers.push(group);
        d.state.active = 3;
        d
    }

    /// The image flattened with nothing kept from before.
    fn afresh(d: &Document) -> TileLayer {
        let mut st = d.state.clone();
        for l in &mut st.layers {
            l.live = l.live.as_ref().map(|f| Arc::new(Live::new(f.list.clone())));
        }
        flatten_to_layer(Source { state: &st, overlay: d.overlay.as_ref() })
    }

    #[test]
    fn filters_on_a_group_work_on_all_that_is_in_it() {
        let mut d = grouped();
        let plain = flatten_to_layer(d.source());
        assert!(d.set_live(vec![LiveFilter::new(Effect::Invert)]));
        let now = flatten_to_layer(d.source());
        // Only what is in the group is turned round, and the rest as it was.
        assert!(now.get(20, 300) == plain.get(20, 300) && now.get(160, 100)[0] as i32 - (0.8f32 * 65535.0) as i32 > -9000);
        let seen = Rgba::from_premul(now.get_f(160, 100));
        let same = Rgba { r: 0.8, g: 0.5, b: 0.1, a: 1.0 };
        assert!((seen.r - same.r).abs() < 0.01 && (seen.g - same.g).abs() < 0.01 && (seen.b - same.b).abs() < 0.01, "{seen:?}");
        // Files that know of no filters get the same picture.
        let (flat, any) = d.state.without_live();
        assert!(any && flat.layers.len() == 2);
        assert!(far(&flatten_to_layer(Source { state: &flat, overlay: None }), &now) <= 2);
        // Merged, the group keeps them.
        d.merge_down();
        assert!(d.state.layers.len() == 2 && d.active_layer().live.is_some() && far(&flatten_to_layer(d.source()), &now) <= 2);
    }

    #[test]
    fn a_group_is_gathered_anew_only_where_it_changed_and_rightly() {
        let mut d = grouped();
        d.set_live(vec![LiveFilter::new(Effect::Blur { radius: 4.0 }), LiveFilter::new(Effect::Invert)]);
        flatten_to_layer(d.source());
        let check = |d: &Document, what: &str| {
            let off = far(&flatten_to_layer(d.source()), &afresh(d));
            assert!(off <= 2, "{what}: {off}");
        };
        // A stroke on the layer with the shadow, and on a mask.
        for (row, masked) in [(2, false), (1, false), (1, true)] {
            d.state.active = row;
            if masked {
                d.add_mask();
                flatten_to_layer(d.source());
            }
            d.begin_stroke(StrokeMode::Paint(BlendMode::Normal), 0.8, "Brush");
            for x in [30, 60, 330] {
                d.overlay.as_mut().unwrap().buf.fill_rect(IRect::new(x, 60, x + 20, 190), Rgba::BLACK.to_px());
                check(&d, "painting");
            }
            d.end_stroke(IRect::new(30, 60, 350, 190));
            check(&d, "painted");
            d.undo();
            check(&d, "undone");
            d.redo();
            check(&d, "done again");
        }
        d.state.layers[1].opacity = 0.5;
        check(&d, "opacity");
        d.state.active = 1;
        d.set_live(vec![LiveFilter::new(Effect::Blur { radius: 9.0 })]);
        check(&d, "a filter on a layer in it");
        d.active_layer_mut().pixels.fill_rect(IRect::new(100, 200, 120, 220), Rgba::WHITE.to_px());
        check(&d, "paint under both");
        d.state.layers[1].visible = false;
        check(&d, "hidden");
    }

    #[test]
    fn what_is_told_of_changes_in_a_group_covers_all_that_is_seen_of_them() {
        let mut d = grouped();
        d.set_live(vec![LiveFilter::new(Effect::Blur { radius: 6.0 })]);
        let before = flatten_to_layer(d.source());
        d.take_damage();
        d.state.active = 1;
        d.begin_stroke(StrokeMode::Paint(BlendMode::Normal), 1.0, "Brush");
        let dab = IRect::new(200, 20, 230, 50);
        d.overlay.as_mut().unwrap().buf.fill_rect(dab, Rgba::BLACK.to_px());
        d.damage(dab);
        let told = d.take_damage().rect;
        let after = flatten_to_layer(d.source());
        assert!(told.width() < 200, "{told:?}");
        for (x, y) in (0..330).flat_map(|y| (0..420).map(move |x| (x, y))) {
            assert!(told.contains(x, y) || before.get(x, y) == after.get(x, y), "{x} {y}");
        }
    }

    #[test]
    fn a_stroke_is_shown_filtered_while_it_is_painted() {
        let mut d = doc();
        d.set_live(vec![LiveFilter::new(Effect::Blur { radius: 4.0 }), LiveFilter::new(Effect::Invert)]);
        flatten_to_layer(d.source());
        d.begin_stroke(StrokeMode::Paint(BlendMode::Normal), 0.8, "Brush");
        let mut during = None;
        for x in [100, 110, 300] {
            d.overlay.as_mut().unwrap().buf.fill_rect(IRect::new(x, 60, x + 20, 90), Rgba::WHITE.to_px());
            during = Some(flatten_to_layer(d.source()));
        }
        d.end_stroke(IRect::new(100, 60, 320, 90));
        let after = flatten_to_layer(d.source());
        let fresh = Live::new(d.active_layer().live.as_ref().unwrap().list.clone()).of(&d.active_layer().pixels, None, &d.state.space);
        assert!(far(&during.unwrap(), &after) <= 2 && far(&after, &fresh) <= 2);
        assert!(after.get(110, 75) != doc().active_layer().pixels.get(110, 75));
        // Taken back, all is as it was.
        d.undo();
        let fresh = Live::new(d.active_layer().live.as_ref().unwrap().list.clone()).of(&d.active_layer().pixels, None, &d.state.space);
        assert!(far(&flatten_to_layer(d.source()), &fresh) <= 2);
    }
}
