//! Drives one brush stroke: feeds input through the path builder into an
//! engine, and manages the document's stroke overlay and undo step.

use super::hand::{self, Leash};
use super::path::PathBuilder;
use super::retouch::{Tone, mend};
use super::wet::Wet;
use super::{Brush, Engine, EngineKind, Meld, PaintCtx, RawSample, StrokePoint, make_engine};
use crate::blend::BlendMode;
use crate::color::{Rgba, Rng, f_to_px, px_to_f};
use crate::composite::flatten_to_layer;
use crate::document::{Document, StrokeMode};
use crate::selection;
use crate::symmetry::Arm;
use crate::tiles::{IRect, TILE, TILE_AREA, TileLayer};
use eframe::egui::Vec2;

#[derive(Clone)]
pub struct StrokeParams {
    pub brush: Brush,
    /// As the colour pickers give it, in sRGB.
    pub color: Rgba,
    /// Screen points per document pixel, for speed-sensitive dynamics.
    pub zoom: f32,
    pub seed: u64,
    /// Erase instead of paint (the eraser toggle or a pen's eraser end).
    pub erase: bool,
    /// Clone engine: the document position to copy from at the stroke start.
    pub clone_source: Option<Vec2>,
    /// Every place the stroke is painted, when the image repeats what is
    /// drawn on it. Empty means just where it is drawn.
    pub symmetry: Vec<Arm>,
}

/// One of the copies a symmetric stroke is painted as: a brush of its own
/// following the input as its [`Arm`] carries it over.
struct Limb {
    map: Arm,
    brush: Brush,
    engine: Box<dyn Engine>,
    /// The brush that takes away from what the first lays down.
    second: Option<(Brush, Box<dyn Engine>)>,
    path: PathBuilder,
    last: StrokePoint,
    scratch: Vec<StrokePoint>,
    clone_offset: [i32; 2],
}

/// Where a copy of the stroke has got to, and where it goes next.
#[derive(Clone, Copy)]
struct Going<'a> {
    last: &'a StrokePoint,
    next: &'a [StrokePoint],
}

/// What the brushes have laid down before it is worked into what shows.
struct Apart {
    first: TileLayer,
    /// What the second brush has, and how it takes away from the first.
    second: Option<(TileLayer, Meld, f32)>,
    wet_edge: f32,
}

/// How much wet paint there is where a brush has laid down so much: most
/// of it has run to where the stroke is thin.
fn run_out(a: f32, wet: f32) -> f32 {
    const RIM: f32 = 0.45;
    let t = ((a - RIM) / (1.0 - RIM)).clamp(0.0, 1.0);
    let run = (a / RIM).min(1.0) * 0.9 * (1.0 - 0.5 * t * t * (3.0 - 2.0 * t));
    a + (run - a) * wet
}

fn put_together(out: &mut TileLayer, apart: &Apart, dirty: IRect) {
    out.for_each_tile_mut(dirty, |tile, r| {
        let (tx, ty) = (r.x0.div_euclid(TILE), r.y0.div_euclid(TILE));
        let Some(a) = apart.first.tile(tx, ty) else { return };
        let second = apart.second.as_ref().map(|(layer, meld, opacity)| (layer.tile(tx, ty), *meld, *opacity));
        for i in 0..TILE_AREA {
            let paint = px_to_f(a[i]);
            let mut left = paint[3];
            if let Some((other, meld, opacity)) = second {
                left = meld.apply(left, other.map_or(0.0, |o| o[i][3] as f32 / 65535.0 * opacity));
            }
            if apart.wet_edge > 0.0 {
                left = run_out(left, apart.wet_edge);
            }
            let k = if paint[3] > 0.0 { left / paint[3] } else { 0.0 };
            tile[i] = f_to_px(paint.map(|v| v * k));
        }
    });
}

/// What is left to do when a healing stroke ends.
#[derive(Clone, Copy)]
struct Heal {
    find: bool,
    opacity: f32,
}

pub struct Stroke {
    /// Which of the document's strokes this is. Should the document drop
    /// the stroke behind our back (an edit elsewhere abandons it), nothing
    /// further is painted and ending or cancelling does nothing.
    id: u64,
    /// The stroke as drawn first, then its mirror images and turned copies.
    limbs: Vec<Limb>,
    direct: bool,
    smoothing: f32,
    color: Rgba,
    rng: Rng,
    snapshot: TileLayer,
    bent: super::warp::Bent,
    outlines: Vec<Vec<Vec2>>,
    apart: Option<Box<Apart>>,
    heal: Option<Heal>,
    dirty: IRect,
    t0: f64,
    zoom: f32,
    leash: Option<Leash>,
    /// What it takes to draw it again when all of it is known: how it was
    /// begun, and where it has been.
    again: Option<Box<(StrokeParams, Vec<RawSample>)>>,
    /// The water it was begun in, as it was then.
    was_wet: Option<Box<Wet>>,
}

impl Stroke {
    /// Begin a stroke on the document's active layer.
    pub fn begin(doc: &mut Document, params: StrokeParams, first: RawSample) -> Stroke {
        let hand = params.brush.hand;
        let again = hand.waits().then(|| Box::new((params.clone(), vec![first])));
        let mut stroke = Stroke::begin_known(doc, params, first, None);
        stroke.leash = (hand.string > 0.0).then(|| Leash::new(hand.string / stroke.zoom.max(1e-3), first.pos));
        stroke.again = again;
        stroke
    }

    /// Begin one that will be so long in all, if that is known.
    fn begin_known(doc: &mut Document, params: StrokeParams, first: RawSample, total: Option<f32>) -> Stroke {
        let StrokeParams { brush, color, zoom, seed, erase, clone_source, mut symmetry } = params;
        let direct = brush.is_direct();
        let erase = (erase || brush.erase) && !direct;
        let heals = brush.engine == EngineKind::Heal && !erase;
        let mode = match brush.engine {
            _ if erase => StrokeMode::Erase,
            EngineKind::Retouch => StrokeMode::Touch(Tone { touch: brush.touch, tones: brush.tones }),
            EngineKind::Heal => StrokeMode::Paint(BlendMode::Normal),
            _ => StrokeMode::Paint(brush.blend),
        };
        let label = if erase { "Erase" } else { brush.engine.name() };
        // Paint goes down in the numbers of the document's colour space.
        let color = doc.state.space.color_from_srgb(color);
        // Into water that is still there, if it can be.
        let simple = symmetry.iter().all(|arm| *arm == Arm::SAME) && brush.stays_wet() && !brush.hand.waits();
        let goes_on = simple && doc.wet.as_ref().is_some_and(|w| w.takes(doc, &brush, [color.r, color.g, color.b], mode));
        let was_wet = if goes_on { doc.wet.take() } else { None };
        let id = doc.begin_stroke(mode, if direct { 1.0 } else { brush.opacity }, label);
        let copies = brush.engine == EngineKind::Clone || heals;
        let mut snapshot =
            if copies && brush.from_all && !doc.editing_mask() { flatten_to_layer(doc.source()) } else { doc.target().clone() };
        // An image that repeats takes strokes that go over its edges.
        let around = doc.wrap;
        snapshot.set_around(around);
        if let Some(overlay) = &mut doc.overlay {
            overlay.buf.set_around(around);
        }
        let heal = heals.then_some(Heal { find: brush.find, opacity: brush.opacity });
        if heals && let Some(overlay) = &mut doc.overlay {
            // How clear the layer is stays as it is, unless this is painted
            // on one of its own.
            overlay.alpha_lock |= !brush.from_all;
            if brush.find {
                overlay.opacity = 0.5;
            }
        }
        if symmetry.is_empty() {
            symmetry.push(Arm::SAME);
        }
        let blank = || {
            let mut layer = TileLayer::new(doc.state.width, doc.state.height);
            layer.set_around(around);
            layer
        };
        let second = brush.second.as_ref().filter(|_| !direct).map(|s| (blank(), s.meld, s.brush.opacity));
        let wet_edge = if direct { 0.0 } else { brush.wet_edge.clamp(0.0, 1.0) };
        let apart = (second.is_some() || wet_edge > 0.0).then(|| Box::new(Apart { first: blank(), second, wet_edge }));
        let limbs = symmetry
            .into_iter()
            .map(|map| {
                let clone_offset = clone_source.map_or([0, 0], |src| {
                    let d = map.direction(src - first.pos);
                    [d.x.round() as i32, d.y.round() as i32]
                });
                let mut path = PathBuilder::new(brush.smoothing, zoom).seeded(seed as u32).tapered(brush.hand.taper, total);
                let last = path.begin(map.sample(first));
                let mut brush = brush.clone();
                brush.angle = map.brush_angle(brush.angle, brush.rotation);
                let second = brush.second.take().filter(|_| !direct).map(|s| {
                    let mut second = Brush { size: brush.size * s.scale, ..s.brush };
                    second.angle = map.brush_angle(second.angle, second.rotation);
                    second.clamp_size();
                    let engine = make_engine(second.engine);
                    (second, engine)
                });
                Limb { map, engine: make_engine(brush.engine), second, brush, path, last, scratch: Vec::new(), clone_offset }
            })
            .collect();
        let mut stroke = Stroke {
            id,
            limbs,
            direct,
            smoothing: brush.smoothing,
            color,
            rng: Rng::new(seed),
            snapshot,
            bent: Default::default(),
            outlines: Vec::new(),
            apart,
            heal,
            dirty: IRect::EMPTY,
            t0: first.time,
            zoom,
            leash: None,
            again: None,
            was_wet,
        };
        if let Some(wet) = stroke.was_wet.clone() {
            let mut water = wet.water;
            // Its time goes on from where it was left.
            water.now = wet.began.map_or(0.0, |began| (began + f64::from(water.now) - first.time) as f32);
            stroke.limbs[0].engine = Box::new(water);
            stroke.dirty = wet.overlay.buf.allocated_bounds();
            if let Some(overlay) = &mut doc.overlay {
                overlay.buf = wet.overlay.buf;
            }
            *doc.target_mut() = wet.base;
        }
        stroke.with_ctx(doc, |engine, cx, brush, limb| engine.begin(cx, brush, limb.last));
        stroke
    }

    /// Where it may paint: an image that repeats has no edges.
    fn clip(&self, doc: &Document) -> IRect {
        let (mut clip, around) = (doc.state.bounds(), doc.wrap);
        const FAR: i32 = 1 << 28;
        if around[0] {
            (clip.x0, clip.x1) = (-FAR, FAR);
        }
        if around[1] {
            (clip.y0, clip.y1) = (-FAR, FAR);
        }
        clip
    }

    /// Let each copy of the stroke paint in turn, with each of its brushes.
    fn with_ctx(&mut self, doc: &mut Document, mut f: impl FnMut(&mut dyn Engine, &mut PaintCtx<'_>, &Brush, Going<'_>)) {
        let (clip, around) = (self.clip(doc), doc.wrap);
        let Some(overlay) = doc.overlay.as_mut().filter(|o| o.serial() == self.id) else { return };
        let Some(layer) = doc.state.layers.get_mut(overlay.layer).and_then(|l| l.picture_mut(overlay.on_mask)) else { return };
        let mut damaged = Vec::new();
        let (first, mut other) = match &mut self.apart {
            Some(apart) => {
                let Apart { first, second, .. } = &mut **apart;
                (first, second.as_mut().map(|s| &mut s.0))
            }
            None => (&mut overlay.buf, None),
        };
        layer.set_around(around);
        let mut cx = PaintCtx {
            layer: &mut *layer,
            buf: first,
            snapshot: &self.snapshot,
            ridges: &doc.ridges,
            bent: &mut self.bent,
            outlines: &mut self.outlines,
            clip,
            dirty: IRect::EMPTY,
            rng: &mut self.rng,
            color: self.color,
            space: &doc.state.space,
            alpha_lock: overlay.alpha_lock,
            clone_offset: [0, 0],
        };
        for limb in &mut self.limbs {
            cx.clone_offset = limb.clone_offset;
            let going = Going { last: &limb.last, next: &limb.scratch };
            f(&mut *limb.engine, &mut cx, &limb.brush, going);
            if let (Some((brush, engine)), Some(buf)) = (&mut limb.second, &mut other) {
                std::mem::swap(&mut cx.buf, buf);
                f(&mut **engine, &mut cx, brush, going);
                std::mem::swap(&mut cx.buf, buf);
            }
            if let Some(last) = limb.scratch.last() {
                limb.last = *last;
            }
            limb.scratch.clear();
        }
        let dirty = cx.dirty;
        layer.set_around([false; 2]);
        for (piece, [dx, dy]) in overlay.buf.pieces(dirty) {
            let dirty = piece.translate(-dx, -dy);
            if let Some(apart) = &self.apart {
                put_together(&mut overlay.buf, apart, dirty);
            }
            // Indirect brushes are held to the selection when their buffer is
            // merged; direct ones have just edited the layer and are held here.
            if self.direct
                && let Some(mask) = &overlay.mask
            {
                selection::restrict(layer, &self.snapshot, mask, dirty);
            }
            self.dirty.add(dirty);
            damaged.push(dirty);
        }
        damaged.into_iter().for_each(|r| doc.damage(r));
    }

    /// True while the document still holds this stroke as its stroke in
    /// progress.
    pub fn is_live(&self, doc: &Document) -> bool {
        doc.stroke_serial() == Some(self.id)
    }

    fn run_scratch(&mut self, doc: &mut Document) {
        if self.limbs.iter().all(|l| l.scratch.is_empty()) {
            return;
        }
        self.with_ctx(doc, |engine, cx, brush, going| {
            let mut last = going.last;
            for p in going.next {
                engine.segment(cx, brush, last, p);
                last = p;
            }
            engine.settle(cx, brush);
        });
    }

    /// Where the brush is, if it hangs behind the pen.
    pub fn hangs_at(&self) -> Option<Vec2> {
        self.leash.map(|l| l.at())
    }

    /// Feed newly arrived input.
    pub fn add(&mut self, doc: &mut Document, samples: &[RawSample]) {
        let pulled: Vec<RawSample>;
        let samples = match &mut self.leash {
            Some(leash) => {
                pulled = samples.iter().map(|s| leash.pull(*s)).collect();
                &pulled
            }
            None => samples,
        };
        if let Some(again) = &mut self.again {
            again.1.extend_from_slice(samples);
        }
        for limb in &mut self.limbs {
            for s in samples {
                limb.path.push(limb.map.sample(*s), &mut limb.scratch);
            }
        }
        self.run_scratch(doc);
    }

    fn finish_paths(&mut self, doc: &mut Document) {
        for limb in &mut self.limbs {
            limb.path.finish(&mut limb.scratch);
        }
        self.run_scratch(doc);
        self.with_ctx(doc, |engine, cx, brush, limb| engine.end(cx, brush, limb.last));
    }

    /// Lift the brush and set it down again at `first` without ending the
    /// stroke: the same overlay and undo step, but no line in between and a
    /// sharp corner if the positions coincide. Shapes are drawn this way.
    pub fn jump(&mut self, doc: &mut Document, first: RawSample) {
        self.finish_paths(doc);
        for limb in &mut self.limbs {
            limb.path = PathBuilder::new(self.smoothing, self.zoom).seeded(limb.last.seed);
            limb.last = limb.path.begin(limb.map.sample(first));
        }
        self.with_ctx(doc, |engine, cx, brush, limb| engine.begin(cx, brush, limb.last));
    }

    /// Let time-based engines keep depositing while the pen rests.
    /// `now` is on the same clock as the samples' timestamps.
    pub fn tick(&mut self, doc: &mut Document, now: f64) {
        let time = (now - self.t0) as f32;
        self.with_ctx(doc, |engine, cx, brush, limb| engine.tick(cx, brush, limb.last, time));
    }

    /// Draw it once more from the beginning, now that all of it is known.
    fn redrawn(doc: &mut Document, mut params: StrokeParams, samples: &[RawSample]) -> Option<Stroke> {
        let brush = &mut params.brush;
        let hand::Again { samples, total } = hand::again(samples, &brush.hand, brush.smoothing, params.zoom)?;
        brush.smoothing = 0.0;
        let flows = hand::flows(brush.engine, brush.hold);
        let mut stroke = Stroke::begin_known(doc, params, samples[0], Some(total));
        if !flows {
            stroke.add(doc, &samples[1..]);
            return Some(stroke);
        }
        for w in samples.windows(2) {
            // What goes on by itself does so for as long as it did.
            const STEP: f64 = 1.0 / 60.0;
            let steps = ((w[1].time - w[0].time) / STEP).clamp(0.0, 600.0) as u32;
            (1..=steps).for_each(|i| stroke.tick(doc, w[0].time + f64::from(i) * STEP));
            stroke.add(doc, &w[1..]);
            stroke.tick(doc, w[1].time);
        }
        Some(stroke)
    }

    /// Finish the stroke and bake it into the layer.
    pub fn end(self, doc: &mut Document) {
        self.lift(doc, false);
    }

    /// Lift the pen. The same, but that watercolour stays wet: then
    /// [`Document::dry_on`] has to be called now and again.
    pub fn rest(self, doc: &mut Document) {
        self.lift(doc, true);
    }

    fn lift(mut self, doc: &mut Document, stays: bool) {
        if !self.is_live(doc) {
            return;
        }
        if let Some((params, samples)) = self.again.take().map(|a| *a)
            && let Some(again) = Stroke::redrawn(doc, params, &samples)
        {
            self = again;
        }
        if stays && self.stay_wet(doc) {
            return;
        }
        self.finish_paths(doc);
        if let (Some(heal), Some(overlay)) = (self.heal, &mut doc.overlay) {
            mend(&mut overlay.buf, &self.snapshot, heal.find, &mut self.rng);
            overlay.opacity = heal.opacity.clamp(0.0, 1.0);
        }
        let depth = doc.undo_depth();
        let heights: Vec<_> = self.limbs.iter().flat_map(|l| l.engine.heights()).collect();
        doc.end_stroke(self.dirty);
        doc.keep_heights(heights);
        if doc.undo_depth() != depth {
            doc.was_wet(self.was_wet);
        }
    }

    /// Lay it on the layer and leave its water there, if there is any.
    fn stay_wet(&mut self, doc: &mut Document) -> bool {
        let plain = doc.state.indexed.is_none() && doc.active_layer().map.is_none();
        let [limb] = &mut self.limbs[..] else { return false };
        if !plain || !limb.brush.stays_wet() {
            return false;
        }
        limb.path.finish(&mut limb.scratch);
        self.run_scratch(doc);
        let clip = self.clip(doc);
        let limb = &mut self.limbs[0];
        let (Some(water), Some(overlay)) = (limb.engine.water(), doc.overlay.clone()) else { return false };
        let base = doc.target().clone();
        doc.end_stroke(self.dirty);
        doc.was_wet(self.was_wet.take());
        let (result, layer) = (doc.target().clone(), doc.active_layer().id);
        let brush = limb.brush.clone();
        doc.wet = Some(Box::new(Wet { water, brush, overlay, base, result, layer, clip, began: Some(self.t0) }));
        true
    }

    /// Abandon the stroke, leaving the document as it was.
    pub fn cancel(self, doc: &mut Document) {
        if self.is_live(doc) {
            doc.cancel_stroke();
            doc.wet = self.was_wet;
        }
    }
}

/// Draw a complete stroke through the given samples (shape tools, previews, tests).
pub fn paint_path(doc: &mut Document, params: StrokeParams, samples: &[RawSample]) {
    let Some((first, rest)) = samples.split_first() else { return };
    let mut stroke = Stroke::begin(doc, params, *first);
    stroke.add(doc, rest);
    stroke.end(doc);
}

/// Lay several disconnected (or sharply joined) paths down as one stroke and
/// leave it unfinished: it shows in the image, and the caller decides
/// whether to end it or to cancel it. Shape previews are made this way.
pub fn lay_paths(doc: &mut Document, mut params: StrokeParams, paths: &[Vec<RawSample>]) -> Option<Stroke> {
    // Nothing here is drawn by hand, but a line has ends.
    let line = match paths {
        [line] => line.first().zip(line.last()).filter(|(a, b)| (a.pos - b.pos).length() > 1.0).map(|_| line),
        _ => None,
    };
    let long = line.map(|l| l.windows(2).map(|w| (w[1].pos - w[0].pos).length()).sum());
    let taper = if line.is_some() { params.brush.hand.taper } else { [0.0; 2] };
    params.brush.hand = hand::Hand { taper, ..Default::default() };
    let mut paths = paths.iter().filter(|p| !p.is_empty());
    let first = paths.next()?;
    let mut stroke = Stroke::begin_known(doc, params, first[0], long);
    stroke.add(doc, &first[1..]);
    for path in paths {
        stroke.jump(doc, path[0]);
        stroke.add(doc, &path[1..]);
    }
    Some(stroke)
}

/// Draw paths as one stroke that goes over the edge of the selection, which it
/// may well run along. False if that changed nothing.
pub fn paint_along(doc: &mut Document, params: StrokeParams, paths: &[Vec<RawSample>]) -> bool {
    let steps = doc.steps_taken();
    let selection = doc.state.selection.take();
    let stroke = lay_paths(doc, params, paths);
    doc.state.selection = selection;
    if let Some(stroke) = stroke {
        stroke.end(doc);
    }
    doc.steps_taken() > steps
}

/// Draw several disconnected (or sharply joined) paths as one stroke.
#[cfg(test)]
pub fn paint_paths(doc: &mut Document, params: StrokeParams, paths: &[Vec<RawSample>]) {
    if let Some(stroke) = lay_paths(doc, params, paths) {
        stroke.end(doc);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush::Tip;
    use crate::brush::presets;
    use crate::composite::sample_merged;

    fn params(brush: Brush) -> StrokeParams {
        StrokeParams { brush, color: Rgba::BLACK, zoom: 1.0, seed: 1, erase: false, clone_source: None, symmetry: Vec::new() }
    }

    fn wave(n: usize) -> Vec<RawSample> {
        (0..n)
            .map(|i| {
                let t = i as f32 / (n - 1) as f32;
                let pressure = (t * std::f32::consts::PI).sin().max(0.05);
                RawSample::new(30.0 + t * 240.0, 100.0 + (t * 6.0).sin() * 40.0, pressure, i as f64 * 0.008)
            })
            .collect()
    }

    #[test]
    fn every_preset_paints_and_undoes_cleanly() {
        for brush in presets::all() {
            let mut doc = Document::new(1, "t", 300, 200, Some(Rgba::WHITE));
            // Direct engines need something to work on.
            doc.active_layer_mut().pixels.fill_rect(IRect::new(100, 60, 200, 140), Rgba::rgb(0.8, 0.1, 0.1).to_px());
            let before = doc.active_layer().pixels.clone();
            let mut p = params(brush.clone());
            p.clone_source = Some(Vec2::new(150.0, 100.0));
            paint_path(&mut doc, p, &wave(80));
            assert!(doc.overlay.is_none());
            let changed = !doc.active_layer().pixels.diff_rect(&before).is_empty();
            assert!(changed, "preset {:?} left no mark", brush.name);
            assert_eq!(doc.undo_depth(), 1, "{}", brush.name);
            doc.undo();
            // After undo every tile is the original again.
            assert!(doc.active_layer().pixels.diff_rect(&before).is_empty(), "{}", brush.name);
        }
    }

    #[test]
    fn paint_and_fill_go_down_in_the_images_colour_space() {
        use crate::colorspace::{ColorSpace, Standard};
        let p3 = ColorSpace::standard(Standard::DisplayP3);
        let red = Rgba::rgb(1.0, 0.0, 0.0);
        let mut doc = Document::new_in(1, "t", 300, 200, Some(Rgba::WHITE), p3.clone());
        let hard = presets::all().into_iter().find(|b| b.name == "Hard round").unwrap();
        let line: Vec<RawSample> = (0..40).map(|i| RawSample::new(40.0 + i as f32 * 5.0, 100.0, 1.0, i as f64 * 0.01)).collect();
        paint_path(&mut doc, StrokeParams { color: red, ..params(hard) }, &line);
        // The picker's sRGB red is written as Display P3 writes that red...
        let stored = doc.active_layer().pixels.get(150, 100);
        assert_eq!(stored, p3.color_from_srgb(red).to_px());
        // ...and reads back as the red that was picked.
        let seen = p3.color_to_srgb(Rgba::from_premul(sample_merged(doc.source(), 150, 100)));
        assert!((seen.r - 1.0).abs() < 1e-3 && seen.g < 1e-3 && seen.b < 1e-3, "{seen:?}");
        // The bucket does the same.
        assert!(crate::fill::bucket_fill(&mut doc, 5, 5, red, crate::fill::FillOptions::default()));
        assert_eq!(doc.active_layer().pixels.get(5, 5), stored);
    }

    #[test]
    fn strokes_never_leave_the_canvas_or_break_premultiplication() {
        for brush in presets::all() {
            let mut doc = Document::new(1, "t", 120, 90, None);
            doc.active_layer_mut().pixels.fill_rect(IRect::new(20, 20, 100, 70), Rgba::rgb(0.2, 0.6, 0.9).to_px());
            // A stroke that starts and ends well outside the canvas.
            let samples: Vec<RawSample> =
                (0..60).map(|i| RawSample::new(-80.0 + i as f32 * 5.0, -40.0 + i as f32 * 3.0, 0.8, i as f64 * 0.01)).collect();
            let mut p = params(brush.clone());
            p.clone_source = Some(Vec2::new(-60.0, -30.0));
            paint_path(&mut doc, p, &samples);
            let l = &doc.active_layer().pixels;
            for ty in 0..l.tiles_high() {
                for tx in 0..l.tiles_wide() {
                    let Some(t) = l.tile(tx, ty) else { continue };
                    for (i, px) in t.iter().enumerate() {
                        let (x, y) = (tx * 64 + (i as i32 & 63), ty * 64 + (i as i32 >> 6));
                        assert!(px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3], "{}: {px:?}", brush.name);
                        if x >= 120 || y >= 90 {
                            assert_eq!(*px, [0; 4], "{} drew outside the canvas at {x},{y}", brush.name);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn stroke_opacity_caps_buildup() {
        let mut brush = presets::by_name("Hard round").unwrap();
        brush.opacity = 0.4;
        brush.flow = 1.0;
        brush.size = 30.0;
        brush.size_pressure = 0.0;
        let mut doc = Document::new(1, "t", 200, 200, Some(Rgba::WHITE));
        // Scribble back and forth over the same spot within one stroke.
        let samples: Vec<RawSample> =
            (0..200).map(|i| RawSample::new(100.0 + ((i as f32) * 0.3).sin() * 40.0, 100.0, 1.0, i as f64 * 0.005)).collect();
        paint_path(&mut doc, params(brush.clone()), &samples);
        let v = sample_merged(doc.source(), 100, 100)[0];
        assert!((v - 0.6).abs() < 0.01, "one stroke at 40% over white should read 0.6, got {v}");
        // A second stroke does build on the first.
        paint_path(&mut doc, params(brush), &samples);
        let v2 = sample_merged(doc.source(), 100, 100)[0];
        assert!((v2 - 0.36).abs() < 0.01, "{v2}");
    }

    #[test]
    fn eraser_removes_paint() {
        let mut doc = Document::new(1, "t", 200, 200, None);
        doc.active_layer_mut().pixels.fill(Rgba::BLACK.to_px());
        let mut p = params(presets::by_name("Hard round").unwrap());
        p.brush.size = 40.0;
        p.brush.size_pressure = 0.0;
        p.erase = true;
        let samples: Vec<RawSample> = (0..30).map(|i| RawSample::new(20.0 + i as f32 * 5.0, 100.0, 1.0, i as f64 * 0.01)).collect();
        paint_path(&mut doc, p, &samples);
        assert_eq!(doc.active_layer().pixels.get(100, 100), [0; 4]);
        assert_eq!(doc.active_layer().pixels.get(100, 30)[3], 65535);
    }

    #[test]
    fn pressure_controls_size() {
        let mut brush = presets::by_name("Ink pen").unwrap();
        brush.size = 20.0;
        brush.size_pressure = 1.0;
        brush.smoothing = 0.0;
        let width_at = |pressure: f32| {
            let mut doc = Document::new(1, "t", 200, 100, None);
            let samples: Vec<RawSample> = (0..40).map(|i| RawSample::new(20.0 + i as f32 * 4.0, 50.0, pressure, i as f64 * 0.01)).collect();
            paint_path(&mut doc, params(brush.clone()), &samples);
            (0..100).map(|y| doc.active_layer().pixels.get(100, y)[3] as f32 / 65535.0).sum::<f32>()
        };
        let (light, full) = (width_at(0.25), width_at(1.0));
        assert!((full - 20.0).abs() < 0.6, "{full}");
        assert!((light - 5.0).abs() < 0.6, "{light}");
    }

    #[test]
    fn ink_does_not_darken_on_self_overlap() {
        let mut brush = presets::by_name("Ink pen").unwrap();
        brush.flow = 0.5;
        brush.opacity = 1.0;
        brush.size_pressure = 0.0;
        brush.size = 12.0;
        let mut doc = Document::new(1, "t", 200, 200, None);
        // A plus sign drawn as one stroke crosses itself at the centre.
        let mut s = Vec::new();
        for i in 0..40 {
            s.push(RawSample::new(40.0 + i as f32 * 3.0, 100.0, 1.0, i as f64 * 0.01));
        }
        for i in 0..40 {
            s.push(RawSample::new(100.0, 40.0 + i as f32 * 3.0, 1.0, (40 + i) as f64 * 0.01));
        }
        paint_path(&mut doc, params(brush), &s);
        let centre = doc.active_layer().pixels.get(100, 100)[3] as f32 / 65535.0;
        let arm = doc.active_layer().pixels.get(60, 100)[3] as f32 / 65535.0;
        assert!((centre - 0.5).abs() < 0.01 && (arm - 0.5).abs() < 0.01, "{centre} {arm}");
    }

    #[test]
    fn airbrush_builds_up_while_resting() {
        let brush = presets::by_name("Airbrush").unwrap();
        let mut doc = Document::new(1, "t", 200, 200, None);
        let mut stroke = Stroke::begin(&mut doc, params(brush), RawSample::new(100.0, 100.0, 1.0, 0.0));
        let read = |doc: &Document| sample_merged(doc.source(), 100, 100)[3];
        let after_tap = read(&doc);
        for i in 1..=30 {
            stroke.tick(&mut doc, i as f64 / 60.0);
        }
        let after_half_second = read(&doc);
        stroke.end(&mut doc);
        assert!(after_half_second > after_tap * 3.0 && after_half_second > 0.2, "{after_tap} -> {after_half_second}");
    }

    #[test]
    fn smudge_drags_colour_into_empty_area() {
        let mut doc = Document::new(1, "t", 300, 100, None);
        doc.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 100, 100), Rgba::rgb(1.0, 0.0, 0.0).to_px());
        let mut brush = presets::by_name("Smudge").unwrap();
        brush.size = 40.0;
        brush.strength = 0.9;
        brush.smoothing = 0.0;
        let samples: Vec<RawSample> = (0..60).map(|i| RawSample::new(60.0 + i as f32 * 2.0, 50.0, 1.0, i as f64 * 0.01)).collect();
        assert_eq!(doc.active_layer().pixels.get(120, 50)[3], 0);
        paint_path(&mut doc, params(brush), &samples);
        let dragged = doc.active_layer().pixels.get(120, 50);
        assert!(dragged[3] > 10000 && dragged[0] > 10000 && dragged[1] == 0, "{dragged:?}");
    }

    #[test]
    fn wet_mix_picks_up_canvas_colour() {
        let mut doc = Document::new(1, "t", 300, 100, None);
        doc.active_layer_mut().pixels.fill(Rgba::WHITE.to_px());
        doc.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 100, 100), Rgba::rgb(0.0, 0.0, 1.0).to_px());
        let mut brush = presets::by_name("Wet oil").unwrap();
        brush.size = 40.0;
        brush.wetness = 1.0;
        brush.flow = 1.0;
        brush.flow_pressure = 0.0;
        brush.smoothing = 0.0;
        let mut p = params(brush);
        p.color = Rgba::rgb(1.0, 0.0, 0.0);
        // Start in the blue, drag into the white.
        let samples: Vec<RawSample> = (0..60).map(|i| RawSample::new(50.0 + i as f32 * 2.0, 50.0, 1.0, i as f64 * 0.01)).collect();
        paint_path(&mut doc, p, &samples);
        let px = px_f(&doc, 125, 50);
        // Fully wet: no brush red at all, and blue has been carried out of its area.
        assert!(px[2] > px[0] + 0.05 && px[0] < 0.99, "{px:?}");
    }

    fn px_f(doc: &Document, x: i32, y: i32) -> [f32; 4] {
        doc.active_layer().pixels.get_f(x, y)
    }

    #[test]
    fn clone_copies_from_offset() {
        let mut doc = Document::new(1, "t", 300, 100, None);
        doc.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 100, 100), Rgba::rgb(0.0, 1.0, 0.0).to_px());
        let mut brush = presets::by_name("Clone stamp").unwrap();
        brush.size = 30.0;
        brush.hardness = 1.0;
        let mut p = params(brush);
        p.clone_source = Some(Vec2::new(50.0, 50.0));
        let samples: Vec<RawSample> = (0..10).map(|i| RawSample::new(200.0 + i as f32, 50.0, 1.0, i as f64 * 0.01)).collect();
        paint_path(&mut doc, p, &samples);
        assert_eq!(doc.active_layer().pixels.get(200, 50), Rgba::rgb(0.0, 1.0, 0.0).to_px());
    }

    #[test]
    fn blur_softens_an_edge() {
        let mut doc = Document::new(1, "t", 200, 100, None);
        doc.active_layer_mut().pixels.fill(Rgba::WHITE.to_px());
        doc.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 100, 100), Rgba::BLACK.to_px());
        let mut brush = presets::by_name("Blur").unwrap();
        brush.size = 60.0;
        brush.strength = 1.0;
        let samples: Vec<RawSample> = (0..40).map(|i| RawSample::new(100.0, 20.0 + i as f32 * 1.5, 1.0, i as f64 * 0.01)).collect();
        paint_path(&mut doc, params(brush), &samples);
        let just_inside = px_f(&doc, 97, 50)[0];
        let just_outside = px_f(&doc, 102, 50)[0];
        assert!(just_inside > 0.05 && just_outside < 0.95, "{just_inside} {just_outside}");
        assert!((px_f(&doc, 97, 50)[3] - 1.0).abs() < 1e-3, "opaque stays opaque");
    }

    #[test]
    fn pixel_engine_is_aliased_and_connected() {
        let mut brush = presets::by_name("Pixel").unwrap();
        brush.size = 1.0;
        let mut doc = Document::new(1, "t", 100, 100, None);
        let samples = [RawSample::new(10.5, 10.5, 1.0, 0.0), RawSample::new(60.5, 35.5, 1.0, 0.1)];
        paint_path(&mut doc, params(brush), &samples);
        let l = &doc.active_layer().pixels;
        let mut per_column = vec![0; 100];
        l.for_each_tile(l.bounds(), |t, r| {
            for y in r.y0..r.y1 {
                for x in r.x0..r.x1 {
                    let a = t[crate::tiles::tile_index(x, y)][3];
                    assert!(a == 0 || a == 65535, "partial coverage {a}");
                    if a != 0 {
                        per_column[x as usize] += 1;
                    }
                }
            }
        });
        assert!((10..=60).all(|x| per_column[x] == 1), "{per_column:?}");
    }

    #[test]
    fn textured_tip_and_engine_kinds_cover_presets() {
        let all = presets::all();
        for kind in EngineKind::ALL {
            assert!(all.iter().any(|b| b.engine == kind), "no preset uses {kind:?}");
        }
        assert!(all.iter().any(|b| b.tip != Tip::Round));
    }

    fn line(x0: f32, y0: f32, x1: f32, y1: f32) -> Vec<RawSample> {
        (0..=40)
            .map(|i| {
                let k = i as f32 / 40.0;
                RawSample::new(x0 + (x1 - x0) * k, y0 + (y1 - y0) * k, 1.0, k as f64 * 0.2)
            })
            .collect()
    }

    #[test]
    fn a_laid_stroke_shows_but_is_provisional() {
        for name in ["Hard round", "Smudge"] {
            let mut doc = Document::new(1, "t", 300, 200, Some(Rgba::WHITE));
            doc.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 150, 200), Rgba::rgb(1.0, 0.0, 0.0).to_px());
            doc.checkpoint("something to redo");
            doc.undo();
            doc.mark_saved();
            doc.take_damage();
            let before = doc.active_layer().pixels.clone();
            let shown = |doc: &Document| sample_merged(doc.source(), 160, 100);
            let untouched = shown(&doc);

            let mut brush = presets::by_name(name).unwrap();
            brush.size = 30.0;
            let stroke = lay_paths(&mut doc, params(brush.clone()), &[line(100.0, 100.0, 220.0, 100.0)]).unwrap();
            // On screen, yet nothing is recorded: no undo step, redo intact,
            // and the image does not count as changed.
            assert!(stroke.is_live(&doc));
            assert_ne!(shown(&doc), untouched, "{name}");
            assert_eq!((doc.undo_depth(), doc.redo_label().is_some(), doc.is_modified()), (0, true, false), "{name}");
            assert!(!doc.take_damage().rect.is_empty());

            // Withdrawn, it leaves no trace and repaints only where it was.
            stroke.cancel(&mut doc);
            assert_eq!(shown(&doc), untouched, "{name}");
            assert!(doc.active_layer().pixels.diff_rect(&before).is_empty(), "{name}");
            let damage = doc.take_damage().rect;
            assert!(!damage.is_empty() && damage.y0 >= 64 && damage.y1 <= 128, "{name}: {damage:?}");
            assert!(doc.redo_label().is_some());

            // Laid again and ended, it is one ordinary undo step.
            let stroke = lay_paths(&mut doc, params(brush), &[line(100.0, 100.0, 220.0, 100.0)]).unwrap();
            let live = shown(&doc);
            stroke.end(&mut doc);
            assert_eq!(shown(&doc), live, "{name}");
            assert_eq!((doc.undo_depth(), doc.redo_label().is_some(), doc.is_modified()), (1, false, true), "{name}");
            doc.undo();
            assert!(doc.active_layer().pixels.diff_rect(&before).is_empty(), "{name}");
        }
    }

    #[test]
    fn the_same_seed_lays_the_same_stroke() {
        let brush = presets::by_name("Spray can").or_else(|| presets::all().into_iter().find(|b| b.engine == EngineKind::Spray)).unwrap();
        let paint = |seed: u64| {
            let mut doc = Document::new(1, "t", 300, 200, None);
            let mut p = params(brush.clone());
            p.seed = seed;
            paint_path(&mut doc, p, &line(40.0, 100.0, 260.0, 100.0));
            doc.active_layer().pixels.to_rgba8()
        };
        assert!(paint(7) == paint(7), "a preview and the stroke that replaces it must agree");
        assert!(paint(7) != paint(8));
    }

    #[test]
    fn an_edit_elsewhere_abandons_the_stroke_and_the_stroke_knows() {
        let mut doc = Document::new(1, "t", 200, 200, None);
        let mut brush = presets::by_name("Hard round").unwrap();
        brush.size = 20.0;
        let first = lay_paths(&mut doc, params(brush.clone()), &[line(20.0, 50.0, 180.0, 50.0)]).unwrap();
        // Any recorded edit drops the provisional stroke first.
        doc.add_layer();
        assert!(doc.overlay.is_none() && !first.is_live(&doc));
        // A later stroke is not touched by the stale one.
        let second = lay_paths(&mut doc, params(brush), &[line(20.0, 150.0, 180.0, 150.0)]).unwrap();
        first.cancel(&mut doc);
        assert!(second.is_live(&doc));
        second.end(&mut doc);
        assert!(doc.active_layer().pixels.get(100, 150)[3] > 60000);
        assert_eq!(doc.active_layer().pixels.get(100, 50)[3], 0);
        assert_eq!(doc.undo_depth(), 2);
    }

    #[test]
    fn strokes_stay_inside_the_selection() {
        use crate::selection::Selection;
        for name in ["Hard round", "Hard eraser", "Smudge", "Blur", "Wet oil", "Push"] {
            let mut doc = Document::new(1, "t", 300, 200, None);
            doc.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 300, 100), Rgba::rgb(0.0, 0.5, 1.0).to_px());
            doc.set_selection(Some(Selection::from_rect(300, 200, IRect::new(100, 40, 200, 160))), "select");
            let before = doc.active_layer().pixels.clone();
            let mut brush = presets::by_name(name).unwrap();
            brush.size = 40.0;
            // Diagonally across the selection, starting and ending outside it.
            let stroke = lay_paths(&mut doc, params(brush), &[line(20.0, 60.0, 280.0, 140.0)]).unwrap();
            // Held to the selection while still provisional…
            assert_eq!(sample_merged(doc.source(), 40, 66), px_f(&doc, 40, 66), "{name}");
            stroke.end(&mut doc);
            // …and once baked.
            let after = &doc.active_layer().pixels;
            let mut changed_inside = false;
            for y in 0..200 {
                for x in 0..300 {
                    let inside = (100..200).contains(&x) && (40..160).contains(&y);
                    let same = after.get(x, y) == before.get(x, y);
                    assert!(inside || same, "{name} changed {x},{y} outside the selection");
                    changed_inside |= inside && !same;
                }
            }
            assert!(changed_inside, "{name} did nothing inside the selection");
        }
    }

    #[test]
    fn multi_part_strokes_are_one_undo_step_with_sharp_corners() {
        let mut doc = Document::new(1, "t", 200, 200, None);
        let mut brush = presets::by_name("Hard round").unwrap();
        brush.size = 6.0;
        brush.size_pressure = 0.0;
        brush.smoothing = 0.0;
        let line = |x0: f32, y0: f32, x1: f32, y1: f32, t: f64| -> Vec<RawSample> {
            (0..=10)
                .map(|i| {
                    let k = i as f32 / 10.0;
                    RawSample::new(x0 + (x1 - x0) * k, y0 + (y1 - y0) * k, 1.0, t + k as f64 * 0.1)
                })
                .collect()
        };
        let before = doc.undo_depth();
        paint_paths(&mut doc, params(brush), &[line(40.0, 40.0, 160.0, 40.0, 0.0), line(160.0, 40.0, 160.0, 160.0, 0.1)]);
        assert_eq!(doc.undo_depth(), before + 1);
        let a = |doc: &Document, x, y| sample_merged(doc.source(), x, y)[3];
        // Both legs are drawn and the corner is not cut.
        assert!(a(&doc, 100, 40) > 0.9 && a(&doc, 160, 100) > 0.9 && a(&doc, 160, 40) > 0.9);
        // Nothing is drawn across the diagonal between the legs.
        assert_eq!(a(&doc, 110, 90), 0.0);
        assert!(doc.undo());
        assert_eq!(a(&doc, 100, 40), 0.0);
    }
    #[test]
    fn symmetric_strokes_paint_every_copy_in_one_step() {
        use crate::symmetry::{Symmetry, SymmetryKind};
        let mut brush = presets::by_name("Hard round").unwrap();
        brush.size = 8.0;
        brush.smoothing = 0.0;
        let a = |doc: &Document, x, y| sample_merged(doc.source(), x, y)[3];

        // A mirror: every pixel matches the one across the middle.
        let mut doc = Document::new(1, "t", 200, 120, None);
        doc.symmetry = Symmetry { on: true, kind: SymmetryKind::LeftRight, ..Default::default() };
        let before = doc.undo_depth();
        let symmetry = doc.symmetry_arms();
        paint_path(&mut doc, StrokeParams { symmetry, ..params(brush.clone()) }, &line(20.0, 30.0, 80.0, 90.0));
        assert_eq!(doc.undo_depth(), before + 1);
        assert!(a(&doc, 50, 60) > 0.9 && a(&doc, 149, 60) > 0.9);
        for y in (0..120).step_by(3) {
            for x in 0..100 {
                let (l, r) = (a(&doc, x, y), a(&doc, 199 - x, y));
                assert!((l - r).abs() < 0.02, "{x},{y}: {l} against {r}");
            }
        }
        assert!(doc.undo());
        assert_eq!(a(&doc, 149, 60), 0.0);

        // Quarter turns about a centre that has been moved.
        let mut doc = Document::new(1, "t", 200, 200, None);
        doc.symmetry = Symmetry { on: true, kind: SymmetryKind::Turn, count: 4, centre: [0.4, 0.5] };
        let symmetry = doc.symmetry_arms();
        paint_path(&mut doc, StrokeParams { symmetry, ..params(brush.clone()) }, &line(120.0, 100.0, 130.0, 100.0));
        for (x, y) in [(125, 100), (80, 145), (35, 100), (80, 55)] {
            assert!(a(&doc, x, y) > 0.9, "{x},{y}");
        }
        assert_eq!(a(&doc, 125, 145), 0.0);

        // Turned off, the same call paints once.
        doc.symmetry.on = false;
        let mut plain = Document::new(1, "t", 200, 200, None);
        plain.symmetry = doc.symmetry;
        let symmetry = plain.symmetry_arms();
        paint_path(&mut plain, StrokeParams { symmetry, ..params(brush) }, &line(120.0, 100.0, 130.0, 100.0));
        assert!(a(&plain, 125, 100) > 0.9 && a(&plain, 80, 145) == 0.0);
    }

    #[test]
    fn wet_paint_runs_to_the_edges() {
        let mut brush = presets::by_name("Soft round").unwrap();
        (brush.size, brush.flow, brush.wet_edge, brush.smoothing) = (60.0, 1.0, 1.0, 0.0);
        (brush.size_pressure, brush.flow_pressure, brush.opacity) = (0.0, 0.0, 1.0);
        let mut doc = Document::new(1, "t", 200, 100, None);
        let samples: Vec<RawSample> = (0..40).map(|i| RawSample::new(20.0 + i as f32 * 4.0, 50.0, 1.0, i as f64 * 0.01)).collect();
        paint_path(&mut doc, params(brush), &samples);
        let down: Vec<f32> = (20..50).map(|y| px_f(&doc, 100, y)[3]).collect();
        let rim = down.iter().copied().fold(0.0, f32::max);
        assert!(rim > 0.8 && down[29] < 0.55 && down[0] < 0.2, "{down:?}");
    }

    /// A stroke over the right edge of an image that repeats is the same as
    /// one in the middle of it, moved.
    #[test]
    fn strokes_go_round_the_edges_of_an_image_that_repeats() {
        let (w, h) = (230, 150);
        let ground = |x: i32, y: i32| {
            let (x, y) = (x.rem_euclid(w), y.rem_euclid(h));
            Rgba::rgb((x * 7 % 50) as f32 / 50.0, y as f32 / h as f32, if (x + y) % 30 < 15 { 0.2 } else { 0.8 }).to_px()
        };
        for mut brush in presets::all() {
            // What looks at a place's own number is not the same elsewhere.
            brush.grain = 0.0;
            brush.second = None;
            if matches!(brush.engine, EngineKind::Hatch | EngineKind::Grid) || brush.erase {
                continue;
            }
            let name = brush.name.clone();
            let paint = |by: i32| {
                let mut doc = Document::new(1, "t", w, h, None);
                doc.wrap = [true, true];
                for (x, y) in (0..h).flat_map(|y| (0..w).map(move |x| (x, y))) {
                    doc.active_layer_mut().pixels.put(x, y, ground(x - by, y));
                }
                let mut p = params(Brush { size: brush.size.min(60.0), ..brush.clone() });
                p.clone_source = Some(Vec2::new(40.0 + by as f32, 30.0));
                let line: Vec<RawSample> = (0..40)
                    .map(|i| RawSample::new(80.0 + by as f32 + i as f32 * 2.0, 75.0 + (i as f32 * 0.3).sin() * 20.0, 0.8, i as f64 * 0.01))
                    .collect();
                paint_path(&mut doc, p, &line);
                assert_eq!(doc.active_layer().pixels.around(), [false; 2]);
                doc
            };
            // By whole tiles, so that nothing but the edge is different.
            let (middle, moved) = (paint(0), paint(128));
            let (mut off, mut most) = (0, 0);
            for (x, y) in (0..h).flat_map(|y| (0..w).map(move |x| (x, y))) {
                let (a, b) = (middle.active_layer().pixels.get(x, y), moved.active_layer().pixels.get((x + 128) % w, y));
                let d = (0..4).map(|c| a[c].abs_diff(b[c])).max().unwrap();
                off += i32::from(d > 1300);
                most = most.max(d);
            }
            assert!(off < 12, "{name}: {off} pixels differ, by up to {most}");
        }
    }

    /// How many pixels are painted in a column of the image.
    fn painted(doc: &Document, x: i32) -> usize {
        (0..200).filter(|y| sample_merged(doc.source(), x, *y)[3] > 0.5).count()
    }

    #[test]
    fn strokes_come_to_a_point_and_hang_on_strings() {
        use crate::brush::hand::Hand;
        let plain =
            Brush { size: 20.0, size_pressure: 0.0, smoothing: 0.0, flow: 1.0, hardness: 1.0, ..presets::by_name("Ink pen").unwrap() };
        let line: Vec<RawSample> = (0..=50).map(|i| RawSample::new(50.0 + i as f32 * 4.0, 100.0, 1.0, i as f64 * 0.01)).collect();
        let draw = |hand: Hand| {
            let mut doc = Document::new(1, "t", 300, 200, None);
            paint_path(&mut doc, params(Brush { hand, ..plain.clone() }), &line);
            assert_eq!(doc.undo_depth(), 1);
            doc
        };
        let at = |doc: &Document| [55, 100, 150, 240, 248].map(|x| painted(doc, x));
        let full = at(&draw(Hand::default()));
        assert!(full.iter().all(|n| (18..=21).contains(n)), "{full:?}");
        let pointed = at(&draw(Hand { taper: [40.0, 40.0], ..Hand::default() }));
        assert!(pointed[0] < 8 && pointed[4] < 8 && pointed[3] > pointed[4] && pointed[2] == full[2], "{pointed:?}");
        // On a string of 30 it stops 30 short, and there it is round.
        let hung = at(&draw(Hand { string: 30.0, ..Hand::default() }));
        assert!(hung[2] == full[2] && hung[3] == 0, "{hung:?}");
        // A line tool's line, and a box, which has no ends.
        let mut doc = Document::new(1, "t", 300, 200, None);
        let brush = Brush { hand: Hand { taper: [40.0, 40.0], string: 50.0, after: 1.0 }, ..plain.clone() };
        paint_paths(&mut doc, params(brush.clone()), &[vec![line[0], line[50]]]);
        assert!(painted(&doc, 55) < 8 && painted(&doc, 248) < 8 && painted(&doc, 150) == full[2]);
        let (a, b) = (line[0], line[50]);
        let c = RawSample::new(250.0, 160.0, 1.0, 0.0);
        let mut doc = Document::new(1, "t", 300, 200, None);
        paint_paths(&mut doc, params(brush), &[vec![a, b], vec![b, c], vec![c, a]]);
        assert!(painted(&doc, 55) >= 18);
    }

    #[test]
    fn every_brush_can_be_helped() {
        use crate::brush::hand::Hand;
        for brush in presets::all() {
            let hand = Hand { string: 6.0, after: 0.6, taper: [20.0, 30.0] };
            let mut doc = Document::new(1, "t", 300, 200, Some(Rgba::WHITE));
            doc.active_layer_mut().pixels.fill_rect(IRect::new(100, 60, 200, 140), Rgba::rgb(0.8, 0.1, 0.1).to_px());
            let before = doc.active_layer().pixels.clone();
            let mut p = params(Brush { hand, ..brush.clone() });
            p.clone_source = Some(Vec2::new(150.0, 100.0));
            paint_path(&mut doc, p, &wave(80));
            assert!(!doc.active_layer().pixels.diff_rect(&before).is_empty(), "{}", brush.name);
            assert_eq!(doc.undo_depth(), 1, "{}", brush.name);
            doc.undo();
            assert!(doc.active_layer().pixels.diff_rect(&before).is_empty(), "{}", brush.name);
        }
    }

    #[test]
    fn simulated_brushes_stand_up_to_odd_sizes_and_pens() {
        let all = presets::catalog().into_iter().filter(|p| p.category == "Simulated").map(|p| p.brush);
        for brush in all {
            for size in [0.5, 2.0, 120.0] {
                let mut doc = Document::new(1, "t", 700, 300, Some(Rgba::WHITE));
                let mut stroke = Stroke::begin(&mut doc, params(Brush { size, ..brush.clone() }), RawSample::new(-50.0, 100.0, 0.0, 5.0));
                // Time that stands still or goes back, leaps, and a pen held flat.
                let odd = [
                    RawSample::new(100.0, 100.0, 1.0, 5.0),
                    RawSample::new(101.0, 100.0, 0.5, 4.0),
                    RawSample { tilt: Vec2::new(0.0, 1.57), ..RawSample::new(500.0, 200.0, 0.7, 5.1) },
                    RawSample { tilt: Vec2::new(-1.2, 1.2), ..RawSample::new(500.0, 200.0, 0.7, 5.1) },
                    RawSample::new(900.0, 150.0, 1.0, 90.0),
                ];
                stroke.add(&mut doc, &odd);
                (0..5).for_each(|i| stroke.tick(&mut doc, 90.0 + f64::from(i)));
                stroke.end(&mut doc);
                for y in (0..300).step_by(7) {
                    for x in (0..700).step_by(7) {
                        let p = doc.active_layer().pixels.get(x, y);
                        assert!(p[..3].iter().all(|c| *c <= p[3]), "{} at {size}: {p:?}", brush.name);
                    }
                }
            }
        }
    }
}
