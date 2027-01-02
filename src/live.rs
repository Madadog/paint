//! Filters that stay on a layer: the paint is kept as it is, and shown as
//! the filters make it. They can be set differently or taken off at any time,
//! and whatever is painted goes through them.
//!
//! What they make of the paint is kept until it changes, and then made anew
//! only where the change can be seen.

use crate::color::PX_ZERO;
use crate::colorspace::ColorSpace;
use crate::composite::merge_stroke_tile;
use crate::document::{DocState, Layer, StrokeMode, StrokeOverlay};
use crate::filters::{Effect, EffectKind};
use crate::selection::{MaskTile, Selection};
use crate::tiles::{IRect, TILE, TILE_AREA, TILE_SHIFT, TileData, TileLayer};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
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

fn same(a: Option<&Arc<TileData>>, b: Option<&Arc<TileData>>) -> bool {
    a.map(Arc::as_ptr) == b.map(Arc::as_ptr)
}

/// How far around it a change of paint can be seen after these filters, if
/// that is not everywhere.
fn reach<'a>(list: impl Iterator<Item = &'a LiveFilter>) -> Option<i32> {
    list.filter(|f| f.shown()).map(|f| f.effect.reach()).sum()
}

impl Live {
    pub fn new(list: Vec<LiveFilter>) -> Self {
        Self { list, made: Mutex::new(None) }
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
        // Nobody waits for another: whoever comes meanwhile starts afresh.
        let old = self.made.lock().ok().and_then(|mut m| m.take());
        let old = old.filter(|m| (m.paint.width(), m.paint.height()) == (paint.width(), paint.height()) && m.space == *space);
        let stroke = overlay.map(Stroke::of);
        let (tw, th) = (paint.tiles_wide(), paint.tiles_high());
        let (mut whole, mut out, mut dirty) = match &old {
            Some(m) => (m.whole.clone(), Some(m.out.clone()), IRect::EMPTY),
            None => (paint.clone(), None, paint.bounds()),
        };
        whole.set_around([false; 2]);
        // All of the picture cannot be made anew at every move of the pen.
        let hasty = stroke.is_some() && old.is_some() && reach(self.list.iter()).is_none();
        let mut rough = old.as_ref().is_some_and(|m| m.rough);
        if rough && !hasty {
            (dirty, rough) = (paint.bounds(), false);
        }
        for (tx, ty) in (0..th).flat_map(|ty| (0..tw).map(move |tx| (tx, ty))) {
            let over = |s: &'_ Option<Stroke>| s.as_ref().and_then(|s| s.buf.tile_arc(tx, ty).cloned());
            let new = over(&stroke);
            if let Some(m) = &old {
                let before = over(&m.stroke);
                let alike = match (&stroke, &m.stroke) {
                    (Some(a), Some(b)) => a.alike(b) || new.is_none() && before.is_none(),
                    _ => new.is_none() && before.is_none(),
                };
                if alike && same(new.as_ref(), before.as_ref()) && same(paint.tile_arc(tx, ty), m.paint.tile_arc(tx, ty)) {
                    continue;
                }
            }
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
            dirty.add(IRect::new(tx << TILE_SHIFT, ty << TILE_SHIFT, (tx + 1) << TILE_SHIFT, (ty + 1) << TILE_SHIFT));
            whole.set_tile(tx, ty, tile);
        }
        if !dirty.is_empty() {
            rough |= hasty;
            out = Some(self.make(&whole, out, dirty, space, hasty));
        }
        let out = out.unwrap_or_else(|| whole.clone());
        if let Ok(mut made) = self.made.lock() {
            *made = Some(Made { paint: paint.clone(), stroke, space: space.clone(), whole, out: out.clone(), rough });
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
        let mut now = whole.clone();
        for (i, f) in on.iter().enumerate() {
            // Those to come look further.
            let needs = reach(on[i + 1..].iter().copied()).map_or(bounds, |r| seen.expand(r).intersect(bounds));
            let sel = part.is_some().then(|| Selection::from_rect(bounds.x1, bounds.y1, needs));
            let next = f.effect.apply(&now, space, sel.as_ref());
            now = if f.much < 1.0 { between(&now, &next, f.much) } else { next };
        }
        let Some(mut out) = part else { return now };
        for ty in (seen.y0 >> TILE_SHIFT)..=((seen.y1 - 1) >> TILE_SHIFT) {
            for tx in (seen.x0 >> TILE_SHIFT)..=((seen.x1 - 1) >> TILE_SHIFT) {
                out.set_tile(tx, ty, now.tile_arc(tx, ty).cloned());
            }
        }
        out
    }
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
        self.live.as_deref().filter(|l| self.has_paint() && l.is_on())
    }

    /// The paint as it shows.
    pub fn filtered(&self, space: &ColorSpace) -> TileLayer {
        self.live_on().map_or_else(|| self.pixels.clone(), |l| l.of(&self.pixels, None, space))
    }
}

impl DocState {
    /// The same image with all filters made part of the paint, for files
    /// that know of none. Whether there were any is told too.
    pub fn without_live(&self) -> (DocState, bool) {
        let mut out = self.clone();
        let mut any = false;
        for layer in &mut out.layers {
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
