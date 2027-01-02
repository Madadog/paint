//! Water that is still on the paper when the pen has been lifted.
//!
//! The picture holds the stroke as it looked when the pen was lifted, and is
//! changed from then on as the water flows and dries. A stroke begun before
//! that is over goes on in the same water: for that the layer is put back to
//! what it was before any of it was wet, and all of it is laid on as one.
//! Undo still goes back stroke by stroke, to water as wet as it was then.
//!
//! Anything else that is done to the image has it dry first. Should the layer
//! be changed all the same, the water is forgotten, and what it looks like
//! stays.

use super::Brush;
use super::water::WaterEngine;
use crate::document::{Document, StrokeMode, StrokeOverlay};
use crate::tiles::{IRect, TileLayer};

#[derive(Clone)]
pub struct Wet {
    pub(super) water: WaterEngine,
    /// The brush that was last in it, whose settings say how it dries.
    pub(super) brush: Brush,
    /// What has been laid on the layer, and how.
    pub(crate) overlay: StrokeOverlay,
    /// The layer without it, and with it as it was left.
    pub(crate) base: TileLayer,
    pub(crate) result: TileLayer,
    /// The layer's number.
    pub(crate) layer: u64,
    pub(super) clip: IRect,
    /// When the time of the water began, on the clock of the strokes. Not
    /// known after an undo: then it goes on from where it was.
    pub(super) began: Option<f64>,
}

impl Wet {
    /// Whether a stroke may go on in this water.
    pub(super) fn takes(&self, doc: &Document, brush: &Brush, rgb: [f32; 3], mode: StrokeMode) -> bool {
        let o = &self.overlay;
        let same_mask = match (&o.mask, &doc.state.selection) {
            (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        self.is_on(doc)
            && doc.state.active == o.layer
            && doc.editing_mask() == o.on_mask
            && o.mode == mode
            && o.opacity == brush.opacity.clamp(0.0, 1.0)
            && o.alpha_lock == doc.target_lock()
            && o.buf.around() == doc.wrap
            && same_mask
            && self.water.takes(brush, rgb)
    }

    pub(crate) fn room(&self) -> usize {
        self.water.room()
    }

    /// Let its time go on from where it is, whatever the clock says.
    pub(crate) fn stop_clock(&mut self) {
        self.began = None;
    }

    /// Whether the layer is as the water left it.
    fn is_on(&self, doc: &Document) -> bool {
        let layer = doc.state.layers.get(self.overlay.layer).filter(|l| l.id == self.layer);
        layer.and_then(|l| l.picture(self.overlay.on_mask)).is_some_and(|p| p.is_same(&self.result))
    }

    /// Find its layer again, if the layers have been put in another order.
    fn follow(&mut self, doc: &Document) {
        if doc.state.layers.get(self.overlay.layer).is_none_or(|l| l.id != self.layer)
            && let Some(at) = doc.state.layers.iter().position(|l| l.id == self.layer)
        {
            self.overlay.layer = at;
        }
    }

    /// Put it on the layer as it looks now.
    fn show(&mut self, doc: &mut Document) {
        let dirty = self.water.show_in(&mut self.overlay.buf, self.clip, &self.brush);
        let mut all = IRect::EMPTY;
        for (piece, [dx, dy]) in self.overlay.buf.pieces(dirty) {
            all.add(piece.translate(-dx, -dy));
        }
        doc.lay_wet(self, all);
    }
}

impl Document {
    /// Let the paint that is wet dry on until `now`, on the clock of the
    /// strokes. Says after how many seconds there is more to see, if there
    /// is still any.
    pub fn dry_on(&mut self, now: f64) -> Option<f32> {
        let mut wet = self.wet.take()?;
        wet.follow(self);
        if !wet.is_on(self) || self.stroke_serial().is_some() {
            return None;
        }
        let before = wet.water.now;
        let began = *wet.began.get_or_insert(now - f64::from(before));
        wet.water.until(&wet.brush, (now - began) as f32);
        if !wet.water.is_wet() {
            wet.water.dry(&wet.brush);
            wet.show(self);
            self.touched();
            return None;
        }
        if wet.water.now != before {
            wet.show(self);
        }
        let step = WaterEngine::step(&wet.brush);
        self.wet = Some(wet);
        Some(step)
    }

    /// Have all that is there for the moment come to what it is in the end:
    /// wet paint, and filters that were worked in haste.
    pub fn dry(&mut self) {
        self.state.settle_live();
        self.dry_paint();
    }

    /// Have all paint dry at once.
    pub fn dry_paint(&mut self) {
        let Some(mut wet) = self.wet.take() else { return };
        wet.follow(self);
        if wet.is_on(self) {
            wet.water.dry(&wet.brush);
            wet.show(self);
            self.touched();
        }
    }

    pub fn is_wet(&self) -> bool {
        self.wet.is_some()
    }
}

#[cfg(test)]
mod tests {
    use crate::blend::BlendMode;
    use crate::brush::stroke::{Stroke, StrokeParams};
    use crate::brush::water::Water;
    use crate::brush::{Brush, EngineKind, RawSample};
    use crate::color::Rgba;
    use crate::document::Document;

    const BLUE: Rgba = Rgba { r: 0.1, g: 0.3, b: 0.8, a: 1.0 };
    const YELLOW: Rgba = Rgba { r: 0.95, g: 0.8, b: 0.1, a: 1.0 };

    fn brush() -> Brush {
        let water = Water { pigment: 1.0, grains: 0.0, ..Water::default() };
        Brush { engine: EngineKind::Water, size: 50.0, grain: 0.0, smoothing: 0.0, blend: BlendMode::Multiply, water, ..Brush::default() }
    }

    fn begun(doc: &mut Document, brush: Brush, color: Rgba, x: f32, at: f64) -> Stroke {
        let all: Vec<RawSample> = (0..=20).map(|i| RawSample::new(x, 40.0 + i as f32 * 6.0, 0.7, at + f64::from(i) * 0.01)).collect();
        let params = StrokeParams { brush, color, zoom: 1.0, seed: 3, erase: false, clone_source: None, symmetry: doc.symmetry_arms() };
        let mut stroke = Stroke::begin(doc, params, all[0]);
        stroke.add(doc, &all[1..]);
        stroke
    }

    fn line(doc: &mut Document, color: Rgba, x: f32, at: f64) {
        begun(doc, brush(), color, x, at).rest(doc);
    }

    fn blank() -> Document {
        Document::new(1, "t", 240, 200, Some(Rgba::WHITE))
    }

    /// How much light comes through there, of each colour.
    fn at(doc: &Document, x: i32) -> [u16; 3] {
        let p = doc.active_layer().pixels.get(x, 100);
        [0, 1, 2].map(|c| p[c] + (u16::MAX - p[3]))
    }

    /// Let it dry bit by bit, as on the screen.
    fn wait(doc: &mut Document, from: f64, seconds: f64) {
        (1..=(seconds * 30.0) as i32).for_each(|i| {
            doc.dry_on(from + f64::from(i) / 30.0);
        });
    }

    #[test]
    fn it_dries_on_when_the_pen_is_lifted_and_comes_to_the_same() {
        let mut doc = blank();
        line(&mut doc, BLUE, 100.0, 0.0);
        let wet = at(&doc, 78);
        assert!(doc.is_wet());
        wait(&mut doc, 0.2, 12.0);
        assert!(!doc.is_wet());
        let edge = at(&doc, 78);
        assert!(edge[1] + 1500 < wet[1], "the rim gets darker: {wet:?} {edge:?}");
        let mut other = blank();
        line(&mut other, BLUE, 100.0, 0.0);
        other.dry();
        assert!(!other.is_wet());
        let most = (0..240).map(|x| at(&doc, x)[0].abs_diff(at(&other, x)[0])).max();
        assert!(most < Some(400), "{most:?}");
        assert_eq!(doc.undo_depth(), 1);
    }

    #[test]
    fn colours_run_into_each_other_only_while_wet() {
        // How sharp the edge of the second is where it lies on the first.
        let edge = |pause: f64| {
            let mut doc = blank();
            line(&mut doc, BLUE, 100.0, 0.0);
            wait(&mut doc, 0.2, pause);
            line(&mut doc, YELLOW, 124.0, 0.3 + pause);
            doc.dry();
            (90..112).map(|x| at(&doc, x)[2].abs_diff(at(&doc, x + 3)[2])).max().unwrap()
        };
        let (wet, dry) = (edge(0.1), edge(13.0));
        assert!(wet < dry / 2, "{wet} {dry}");
    }

    #[test]
    fn undo_goes_back_by_strokes_to_water_that_is_still_wet() {
        let mut doc = blank();
        let white = doc.active_layer().pixels.clone();
        line(&mut doc, BLUE, 80.0, 0.0);
        wait(&mut doc, 0.2, 1.0);
        let first = doc.active_layer().pixels.clone();
        line(&mut doc, YELLOW, 120.0, 1.3);
        wait(&mut doc, 1.5, 1.0);
        assert_eq!(doc.undo_depth(), 2);
        doc.undo();
        assert!(doc.active_layer().pixels.is_same(&first));
        assert!(doc.is_wet());
        wait(&mut doc, 50.0, 1.0);
        assert!(doc.is_wet(), "its time stood still");
        wait(&mut doc, 51.0, 12.0);
        assert!(!doc.is_wet());
        doc.undo();
        assert!(doc.active_layer().pixels.is_same(&white));
        doc.redo();
        doc.redo();
        assert!(at(&doc, 130)[2] < 30000);
    }

    #[test]
    fn a_stroke_given_up_leaves_the_last_one_wet() {
        let mut doc = blank();
        line(&mut doc, BLUE, 80.0, 0.0);
        let before = doc.active_layer().pixels.clone();
        begun(&mut doc, brush(), YELLOW, 110.0, 0.5).cancel(&mut doc);
        assert!(doc.active_layer().pixels.is_same(&before));
        assert!(doc.is_wet());
    }

    #[test]
    fn what_cannot_go_on_in_it_has_it_dry_first() {
        let fresh = || {
            let mut doc = blank();
            line(&mut doc, BLUE, 80.0, 0.0);
            doc
        };
        let mut dried = fresh();
        dried.dry();
        let same = |doc: &mut Document| {
            doc.undo();
            (0..240).all(|x| at(doc, x) == at(&dried, x))
        };
        // Another way of laying it on, another tool, another layer.
        let mut doc = fresh();
        begun(&mut doc, Brush { opacity: 0.5, ..brush() }, YELLOW, 110.0, 0.5).rest(&mut doc);
        assert!(same(&mut doc));
        let mut doc = fresh();
        begun(&mut doc, Brush { engine: EngineKind::Ink, ..brush() }, YELLOW, 110.0, 0.5).rest(&mut doc);
        assert!(!doc.is_wet() && same(&mut doc));
        // The layer changed behind its back: the water is forgotten.
        let mut doc = fresh();
        doc.clear_layer();
        assert!(doc.dry_on(0.5).is_none());
        assert_eq!(at(&doc, 80), [u16::MAX; 3]);
    }

    #[test]
    fn clear_water_pushes_wet_paint_aside() {
        let clear = Brush { size: 30.0, water: Water { pigment: 0.0, water: 1.0, ..brush().water }, ..brush() };
        let middle = |with: bool| {
            let mut doc = blank();
            line(&mut doc, BLUE, 100.0, 0.0);
            wait(&mut doc, 0.2, 3.0);
            if with {
                begun(&mut doc, clear.clone(), YELLOW, 100.0, 3.3).rest(&mut doc);
            }
            doc.dry();
            at(&doc, 100)[0]
        };
        assert!(middle(true) > middle(false) + 1000, "{} {}", middle(true), middle(false));
    }

    #[test]
    fn whatever_else_is_done_finds_it_dry() {
        // How it looks if it dries by itself.
        let mut plain = blank();
        line(&mut plain, BLUE, 100.0, 0.0);
        plain.dry();
        let on = plain.state.active;
        let same = |doc: &Document, layer: usize| {
            let (a, b) = (&doc.state.layers[layer].pixels, &plain.state.layers[on].pixels);
            (70..130).all(|x| a.get(x, 100) == b.get(x, 100))
        };
        // A step of any kind: what undo goes back to is dry too.
        let mut doc = blank();
        line(&mut doc, BLUE, 100.0, 0.0);
        assert!(!same(&doc, on));
        doc.checkpoint("Something");
        assert!(!doc.is_wet() && same(&doc, on));
        doc.active_layer_mut().opacity = 0.5;
        assert!(doc.undo() && same(&doc, on));
        // Another frame.
        let mut doc = blank();
        doc.add_frame(false);
        line(&mut doc, BLUE, 100.0, 0.0);
        let frame = doc.state.frame;
        assert!(doc.go_to_frame(1 - frame) && !doc.is_wet() && doc.go_to_frame(frame) && same(&doc, on));
        // Its layer comes to lie elsewhere.
        let mut doc = blank();
        line(&mut doc, BLUE, 100.0, 0.0);
        let top = doc.state.layers.len() - 1;
        doc.state.layers.swap(0, top);
        doc.dry();
        assert!(same(&doc, top - on));
    }
}
