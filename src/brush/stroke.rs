//! Drives one brush stroke: feeds input through the path builder into an
//! engine, and manages the document's stroke overlay and undo step.

use super::path::PathBuilder;
use super::{Brush, Engine, PaintCtx, RawSample, StrokePoint, make_engine};
use crate::color::{Rgba, Rng};
use crate::document::{Document, StrokeMode};
use crate::tiles::{IRect, TileLayer};
use eframe::egui::Vec2;

pub struct StrokeParams {
    pub brush: Brush,
    pub color: Rgba,
    /// Screen points per document pixel, for speed-sensitive dynamics.
    pub zoom: f32,
    pub seed: u64,
    /// Erase instead of paint (the eraser toggle or a pen's eraser end).
    pub erase: bool,
    /// Clone engine: the document position to copy from at the stroke start.
    pub clone_source: Option<Vec2>,
}

pub struct Stroke {
    brush: Brush,
    color: Rgba,
    engine: Box<dyn Engine>,
    path: PathBuilder,
    rng: Rng,
    snapshot: TileLayer,
    last: StrokePoint,
    dirty: IRect,
    scratch: Vec<StrokePoint>,
    clone_offset: [i32; 2],
    t0: f64,
    zoom: f32,
}

impl Stroke {
    /// Begin a stroke on the document's active layer.
    pub fn begin(doc: &mut Document, params: StrokeParams, first: RawSample) -> Stroke {
        let StrokeParams { brush, color, zoom, seed, erase, clone_source } = params;
        let direct = brush.engine.is_direct();
        let erase = (erase || brush.erase) && !direct;
        let mode = if erase { StrokeMode::Erase } else { StrokeMode::Paint(brush.blend) };
        let label = if erase { "Erase" } else { brush.engine.name() };
        doc.begin_stroke(mode, if direct { 1.0 } else { brush.opacity }, label);
        let snapshot = doc.active_layer().pixels.clone();
        let clone_offset = clone_source.map_or([0, 0], |src| {
            let d = src - first.pos;
            [d.x.round() as i32, d.y.round() as i32]
        });
        let mut path = PathBuilder::new(brush.smoothing, zoom);
        let p0 = path.begin(first);
        let mut stroke = Stroke {
            engine: make_engine(brush.engine),
            brush,
            color,
            path,
            rng: Rng::new(seed),
            snapshot,
            last: p0,
            dirty: IRect::EMPTY,
            scratch: Vec::new(),
            clone_offset,
            t0: first.time,
            zoom,
        };
        stroke.with_ctx(doc, |engine, cx, brush| engine.begin(cx, brush, &p0));
        stroke
    }

    fn with_ctx(&mut self, doc: &mut Document, f: impl FnOnce(&mut dyn Engine, &mut PaintCtx<'_>, &Brush)) {
        let clip = doc.state.bounds();
        let Some(overlay) = doc.overlay.as_mut() else { return };
        let Some(layer) = doc.state.layers.get_mut(overlay.layer) else { return };
        let mut cx = PaintCtx {
            layer: &mut layer.pixels,
            buf: &mut overlay.buf,
            snapshot: &self.snapshot,
            clip,
            dirty: IRect::EMPTY,
            rng: &mut self.rng,
            color: self.color,
            alpha_lock: overlay.alpha_lock,
            clone_offset: self.clone_offset,
        };
        f(&mut *self.engine, &mut cx, &self.brush);
        let dirty = cx.dirty;
        self.dirty.add(dirty);
        doc.damage(dirty);
    }

    fn run_scratch(&mut self, doc: &mut Document) {
        if self.scratch.is_empty() {
            return;
        }
        let points = std::mem::take(&mut self.scratch);
        let mut last = self.last;
        self.with_ctx(doc, |engine, cx, brush| {
            for p in &points {
                engine.segment(cx, brush, &last, p);
                last = *p;
            }
        });
        self.last = last;
        self.scratch = points;
        self.scratch.clear();
    }

    /// Feed newly arrived input.
    pub fn add(&mut self, doc: &mut Document, samples: &[RawSample]) {
        for s in samples {
            self.path.push(*s, &mut self.scratch);
        }
        self.run_scratch(doc);
    }

    /// Lift the brush and set it down again at `first` without ending the
    /// stroke: the same overlay and undo step, but no line in between and a
    /// sharp corner if the positions coincide. Shapes are drawn this way.
    pub fn jump(&mut self, doc: &mut Document, first: RawSample) {
        self.path.finish(&mut self.scratch);
        self.run_scratch(doc);
        let at = self.last;
        self.with_ctx(doc, |engine, cx, brush| engine.end(cx, brush, &at));
        self.path = PathBuilder::new(self.brush.smoothing, self.zoom);
        let p0 = self.path.begin(first);
        self.last = p0;
        self.with_ctx(doc, |engine, cx, brush| engine.begin(cx, brush, &p0));
    }

    /// Let time-based engines keep depositing while the pen rests.
    /// `now` is on the same clock as the samples' timestamps.
    pub fn tick(&mut self, doc: &mut Document, now: f64) {
        let time = (now - self.t0) as f32;
        let at = self.last;
        self.with_ctx(doc, |engine, cx, brush| engine.tick(cx, brush, &at, time));
    }

    /// Finish the stroke and bake it into the layer.
    pub fn end(mut self, doc: &mut Document) {
        self.path.finish(&mut self.scratch);
        self.run_scratch(doc);
        let at = self.last;
        self.with_ctx(doc, |engine, cx, brush| engine.end(cx, brush, &at));
        doc.end_stroke(self.dirty);
    }

    /// Abandon the stroke, leaving the document as it was.
    pub fn cancel(self, doc: &mut Document) {
        doc.cancel_stroke();
    }
}

/// Draw a complete stroke through the given samples (shape tools, previews, tests).
pub fn paint_path(doc: &mut Document, params: StrokeParams, samples: &[RawSample]) {
    let Some((first, rest)) = samples.split_first() else { return };
    let mut stroke = Stroke::begin(doc, params, *first);
    stroke.add(doc, rest);
    stroke.end(doc);
}

/// Draw several disconnected (or sharply joined) paths as one stroke.
pub fn paint_paths(doc: &mut Document, params: StrokeParams, paths: &[Vec<RawSample>]) {
    let mut paths = paths.iter().filter(|p| !p.is_empty());
    let Some(first) = paths.next() else { return };
    let mut stroke = Stroke::begin(doc, params, first[0]);
    stroke.add(doc, &first[1..]);
    for path in paths {
        stroke.jump(doc, path[0]);
        stroke.add(doc, &path[1..]);
    }
    stroke.end(doc);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush::presets;
    use crate::brush::{EngineKind, Tip};
    use crate::composite::sample_merged;

    fn params(brush: Brush) -> StrokeParams {
        StrokeParams { brush, color: Rgba::BLACK, zoom: 1.0, seed: 1, erase: false, clone_source: None }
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
}
