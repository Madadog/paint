//! The dialog that makes shapes of a layer's pixels, with the image showing
//! what comes of it.

use super::App;
use super::dialogs::confirm_row;
use crate::brush::{StrokeParams, paint_along};
use crate::color::Rgba;
use crate::document::{DocId, Document};
use crate::haste;
use crate::routine::Step;
use crate::tiles::TileLayer;
use crate::tools::Tool;
use crate::trace::{self, COLOURS, Of, Trace};
use crate::vector::{Vector, walk};
use eframe::egui::{self, Color32, RichText, vec2};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

/// The shapes that were made, and what they look like.
type Made = (Vector, TileLayer);

pub struct TraceDialog {
    pub doc: DocId,
    layer: u64,
    want: Trace,
    hide: bool,
    preview: bool,
    /// The layer as it is.
    was: TileLayer,
    /// What the layer shows at the moment, if not itself, and how many shapes
    /// and nodes that is.
    shown: Option<(Trace, [usize; 2], Vector)>,
    /// What is being made, and what to set for that to be left off.
    work: Option<(Trace, Arc<AtomicBool>, JoinHandle<Option<Made>>)>,
}

/// What the dialog was last left at.
#[derive(Clone, Copy)]
pub struct Last(Option<Trace>, bool);

impl Default for Last {
    fn default() -> Self {
        Last(None, true)
    }
}

impl TraceDialog {
    /// Nothing for a layer that has no pixels of its own.
    fn new(doc: &Document, Last(want, hide): Last) -> Option<Self> {
        let layer = doc.active_layer();
        let (traced, want) = (trace::can_trace(doc), want.unwrap_or_else(|| Trace::for_size(doc.width(), doc.height())));
        traced.then(|| Self { doc: doc.id, layer: layer.id, want, hide, preview: true, was: layer.pixels.clone(), shown: None, work: None })
    }

    fn lay(&self, doc: &mut Document, picture: &TileLayer) {
        if let Some(layer) = doc.state.layers.iter_mut().find(|l| l.id == self.layer) {
            layer.pixels = picture.clone();
            doc.damage_all();
        }
    }

    fn restore(&mut self, doc: &mut Document) {
        if self.shown.take().is_some() {
            self.lay(doc, &self.was);
        }
    }

    /// Have the image show what is wanted, as soon as that is made.
    fn follow(&mut self, ctx: &egui::Context, doc: &mut Document) {
        if let Some((_, stop, _)) = self.work.as_ref().filter(|w| !self.preview || w.0 != self.want) {
            stop.store(true, Ordering::Relaxed);
        }
        if let Some((of, _, work)) = self.work.take_if(|w| w.2.is_finished())
            && let Ok(Some((shapes, picture))) = work.join()
        {
            if self.preview {
                self.lay(doc, &picture);
                self.shown = Some((of, [shapes.objects.len(), trace::nodes(&shapes)], shapes));
            }
            ctx.request_repaint();
        }
        if !self.preview {
            self.restore(doc);
            return;
        }
        if self.work.is_some() || self.shown.as_ref().is_some_and(|s| s.0 == self.want) {
            return;
        }
        let (want, was, sel, space, wake) = (self.want, self.was.clone(), doc.selection().cloned(), doc.state.space.clone(), ctx.clone());
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let work = std::thread::spawn(move || {
            let made = haste::aside(&stopped, false, || {
                let shapes = want.layer(&was, sel.as_deref(), &space);
                let wanted = !haste::unwanted();
                wanted.then(|| (shapes.render(was.width(), was.height(), &space), shapes)).map(|(picture, shapes)| (shapes, picture))
            });
            wake.request_repaint();
            made
        });
        self.work = Some((self.want, stop, work));
    }
}

impl App {
    pub(super) fn open_trace(&mut self) {
        let last = self.dialogs.last_trace;
        self.dialogs.trace = self.active_doc().and_then(|d| TraceDialog::new(d, last));
        if self.dialogs.trace.is_none() && self.active_doc().is_some() {
            self.notify("There are no pixels on this layer to make shapes of. Pick a layer that is painted on.");
        }
    }

    pub(super) fn trace_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut t) = self.dialogs.trace.take() else { return };
        let Some(di) = self.doc_index(t.doc) else { return };
        let ink = self.tools.fg;
        let mut result = None;
        if self.pending_close.is_some() {
            result = Some(false);
        } else {
            let id = egui::Id::unique("specks-trace");
            let area = egui::Modal::default_area(id).anchor(egui::Align2::RIGHT_TOP, vec2(-8.0, 62.0));
            egui::Modal::new(id).area(area).backdrop_color(Color32::TRANSPARENT).show(ctx, |ui| {
                ui.set_width(300.0);
                ui.heading("Make Shapes of the Layer");
                let hint = "On a layer of their own, where they stay sharp at any size and can be worked on node by node.";
                ui.label(RichText::new(hint).weak());
                ui.add_space(6.0);
                let mut dark = matches!(t.want.of, Of::Dark { .. });
                let was = dark;
                ui.radio_value(&mut dark, false, "Areas of colour")
                    .on_hover_text("One shape for each of a few colours, lying on each other");
                ui.radio_value(&mut dark, true, "Dark lines")
                    .on_hover_text("What is dark, as one shape of the foreground colour: ink on paper");
                if dark != was {
                    t.want.of = if dark { Of::Dark { than: 0.5, colour: [ink.r, ink.g, ink.b, 1.0] } } else { Trace::default().of };
                }
                ui.add_space(6.0);
                egui::Grid::new("trace").num_columns(2).show(ui, |ui| {
                    match &mut t.want.of {
                        Of::Colours(n) => {
                            ui.label("Colours");
                            ui.add(egui::Slider::new(n, COLOURS).logarithmic(true));
                        }
                        Of::Dark { than, .. } => {
                            ui.label("Darker than");
                            ui.add(egui::Slider::new(than, 0.02..=0.98).custom_formatter(|v, _| format!("{:.0} %", v * 100.0)))
                                .on_hover_text("How light a grey may be and still be a part of it");
                        }
                    }
                    ui.end_row();
                    ui.label("Smooth");
                    ui.add(egui::Slider::new(&mut t.want.smooth, 0.0..=10.0).fixed_decimals(1))
                        .on_hover_text("How far an outline may leave out what is small in it. The more, the fewer nodes.");
                    ui.end_row();
                    ui.label("Corners");
                    ui.add(egui::Slider::new(&mut t.want.corners, 0.0..=1.0).custom_formatter(|v, _| format!("{:.0} %", v * 100.0)))
                        .on_hover_text("How readily a bend is a corner: none at 0");
                    ui.end_row();
                    ui.label("Leave out");
                    ui.add(egui::Slider::new(&mut t.want.specks, 0..=5000).logarithmic(true).suffix(" px"))
                        .on_hover_text("Areas of fewer pixels than this go to what is round them");
                    ui.end_row();
                });
                ui.add_space(6.0);
                ui.checkbox(&mut t.hide, "Hide the layer they are made from");
                ui.horizontal(|ui| {
                    ui.checkbox(&mut t.preview, "Preview");
                    if t.work.is_some() {
                        ui.spinner();
                    } else if let Some((_, [shapes, nodes], _)) = t.shown {
                        let s = if shapes == 1 { "" } else { "s" };
                        ui.label(RichText::new(format!("{shapes} shape{s}, {nodes} nodes")).weak());
                    }
                });
                result = confirm_row(ui, "Make Shapes");
            });
        }
        let d = &mut self.docs[di].doc;
        match result {
            Some(true) => {
                let made = t.shown.as_mut().filter(|s| s.0 == t.want).map(|s| std::mem::take(&mut s.2));
                t.restore(d);
                self.dialogs.last_trace = Last(Some(t.want), t.hide);
                let done = match made {
                    Some(shapes) => d.lay_traced(&t.want, shapes, t.hide),
                    None => d.trace_layer(&t.want, t.hide),
                };
                if done {
                    self.record(t.doc, Step::Trace { how: t.want, hide: t.hide });
                } else {
                    self.notify("Nothing there is large enough to make a shape of");
                }
            }
            Some(false) => {
                if let Some((_, stop, _)) = &t.work {
                    stop.store(true, Ordering::Relaxed);
                }
                t.restore(d);
            }
            None => {
                t.follow(ctx, d);
                self.dialogs.trace = Some(t);
            }
        }
    }

    /// Make a shape of what is selected.
    /// Go along the edge of the selection with the brush, or with the eraser
    /// if that is in hand.
    pub(super) fn paint_along_selection(&mut self) {
        let Some(vi) = self.active_view_index() else { return };
        let Some(di) = self.doc_index(self.views[vi].doc) else { return };
        let d = &self.docs[di].doc;
        let Some(way) = d.selection().and_then(|s| Trace { specks: 0, ..Trace::default() }.selection(s)) else {
            return self.notify("Nothing is selected to paint along the edge of");
        };
        if !d.target_shown() {
            return self.notify("The active layer is hidden. Show it or pick another layer to work on.");
        }
        if !self.can_edit() {
            return;
        }
        let erase = self.tools.tool == Tool::Eraser;
        let mut brush = if erase { self.tools.eraser.clone() } else { self.tools.brush.clone() };
        brush.smoothing = 0.0;
        let (seed, d) = (self.next_seed(), &self.docs[di].doc);
        let clone_source = self.tools.clone_source.filter(|(doc, _)| *doc == d.id && !erase).map(|(_, p)| p);
        if brush.is_cloning() && !erase && clone_source.is_none() {
            return self.notify("Ctrl+click where the brush should copy from, then paint.");
        }
        let (size, reach) = (vec2(d.state.width as f32, d.state.height as f32), brush.size * 2.0 + 64.0);
        let mut paths = Vec::new();
        for line in way.lines(0.1) {
            walk(line, true, false, size, reach, &mut paths);
        }
        let (color, zoom, symmetry) = (self.tools.fg, self.views[vi].zoom, d.symmetry_arms());
        let params = StrokeParams { brush, color, zoom, seed, erase, clone_source, symmetry };
        if paint_along(&mut self.docs[di].doc, params, &paths) {
            if !erase {
                self.tools.remember_color(color);
            }
        } else {
            self.notify("There was nothing for the brush to do there");
        }
    }

    pub(super) fn shape_of_selection(&mut self) {
        let ink @ Rgba { r, g, b, a } = self.tools.fg;
        let Some(d) = self.active_doc_mut() else { return };
        let id = d.id;
        if d.selection().is_none() {
            self.notify("Nothing is selected to make a shape of");
        } else if d.shape_of_selection(ink) {
            self.record(id, Step::Shape([r, g, b, a]));
            self.notify("A shape of what was selected: the Vector tab's tools work on it");
        } else {
            self.notify("No shape could be made of that here");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_shows_is_what_comes_of_it_and_goes_again() {
        let mut d = Document::new(1, "t", 120, 90, Some(Rgba::WHITE));
        for (x, y) in (20..70).flat_map(|x| (30..60).map(move |y| (x, y))) {
            d.target_mut().put(x, y, Rgba::rgb(0.8, 0.1, 0.1).to_px());
        }
        let (was, from) = (d.target().clone(), d.state.active);
        let ctx = egui::Context::default();
        let mut t = TraceDialog::new(&d, Last::default()).unwrap();
        t.want.smooth = 1.0;
        while t.shown.as_ref().is_none_or(|s| s.0 != t.want) {
            t.follow(&ctx, &mut d);
            std::thread::yield_now();
        }
        assert_eq!(t.shown.as_ref().unwrap().1, [1, 4]);
        let shown = d.target().clone();
        t.restore(&mut d);
        assert!(d.target().same_as(&was));
        // On a layer of their own, above it.
        assert!(d.trace_layer(&t.want, true));
        assert!(d.active_layer().vector.is_some() && d.active_layer().pixels.same_as(&shown));
        assert!(!d.state.layers[from].visible && d.state.layers[from].pixels.same_as(&was));
        assert!(TraceDialog::new(&d, Last::default()).is_none(), "shapes are shapes already");
        d.undo();
        assert!(d.state.layers[from].visible);
    }
}
