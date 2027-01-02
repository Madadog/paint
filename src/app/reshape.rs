//! The dialog that grows, shrinks, feathers or borders the selection, with
//! the image showing what of it would be selected.

use super::dialogs::confirm_row;
use super::{App, DocId};
use crate::routine::Step;
use crate::selection::{Reshape, Selection};
use crate::tiles::IRect;
use crate::view::{ViewId, ViewTransform};
use eframe::egui::{self, Color32, Pos2, Rect, RichText, Slider, Vec2, pos2, vec2};
use rayon::prelude::*;
use std::sync::Arc;
use std::thread::JoinHandle;

/// The ways the Select menu can change the selection's outline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReshapeKind {
    Grow,
    Shrink,
    Feather,
    Border,
}

/// The amounts last used for each kind of change, in pixels.
pub struct ReshapeAmounts {
    grow: i32,
    shrink: i32,
    feather: f32,
    border: i32,
    from_edges: bool,
}

impl Default for ReshapeAmounts {
    fn default() -> Self {
        Self { grow: 4, shrink: 4, feather: 8.0, border: 4, from_edges: false }
    }
}

impl ReshapeAmounts {
    fn of(&self, kind: ReshapeKind) -> Reshape {
        match kind {
            ReshapeKind::Grow => Reshape::Grow(self.grow),
            ReshapeKind::Shrink => Reshape::Shrink { by: self.shrink, from_edges: self.from_edges },
            ReshapeKind::Feather => Reshape::Feather(self.feather),
            ReshapeKind::Border => Reshape::Border(self.border),
        }
    }
}

/// Asking by how much to change the selection's outline.
pub struct ReshapeDialog {
    doc: DocId,
    kind: ReshapeKind,
    preview: bool,
    /// What would be selected, and after which change.
    shown: Option<(Reshape, Arc<Selection>)>,
    work: Option<(Reshape, JoinHandle<Selection>)>,
    /// What was last laid over each view, and for what.
    veils: Vec<(ViewId, Veiled, egui::TextureHandle)>,
}

/// What a veil was drawn for: of which selection, where three places of the
/// image were on the screen, and what part of that there was.
type Veiled = (usize, [Pos2; 3], Rect);

impl ReshapeDialog {
    pub fn new(doc: DocId, kind: ReshapeKind) -> Self {
        Self { doc, kind, preview: true, shown: None, work: None, veils: Vec::new() }
    }

    /// What an image is to show as its selection, if not its own.
    pub fn instead(&self, doc: DocId) -> Option<&Arc<Selection>> {
        self.shown.as_ref().map(|s| &s.1).filter(|_| self.preview && doc == self.doc)
    }

    /// Find out what `want` makes of the selection, aside. Where that takes
    /// longer than the hand, what was wanted last comes next.
    fn follow(&mut self, ctx: &egui::Context, of: &Arc<Selection>, want: Reshape) {
        if let Some((change, work)) = self.work.take_if(|w| w.1.is_finished())
            && let Ok(made) = work.join()
        {
            self.shown = Some((change, Arc::new(made)));
            ctx.request_repaint();
        }
        if self.preview && self.work.is_none() && self.shown.as_ref().is_none_or(|s| s.0 != want) {
            let (of, wake) = (of.clone(), ctx.clone());
            let work = std::thread::spawn(move || {
                let made = of.reshaped(want);
                wake.request_repaint();
                made
            });
            self.work = Some((want, work));
        }
    }

    /// Lay red over what would not be selected, the more the less it is.
    pub fn veil(&mut self, painter: &egui::Painter, view: ViewId, t: &ViewTransform, canvas: Rect, bounds: IRect) {
        let Some((_, sel)) = self.shown.as_ref().filter(|_| self.preview) else { return };
        let key = (Arc::as_ptr(sel) as usize, [Vec2::ZERO, vec2(100.0, 0.0), vec2(0.0, 100.0)].map(|p| t.doc_to_screen(p)), canvas);
        if !self.veils.iter().any(|v| v.0 == view && v.1 == key) {
            self.veils.retain(|v| v.0 != view);
            let size = [canvas.width().ceil().max(1.0) as usize, canvas.height().ceil().max(1.0) as usize];
            let image = egui::ColorImage::new(size, veiled(sel, t, canvas.min, size, bounds));
            let texture = painter.ctx().load_texture("specks-veil", image, egui::TextureOptions::LINEAR);
            self.veils.push((view, key, texture));
        }
        if let Some((.., texture)) = self.veils.iter().find(|v| v.0 == view) {
            let at = Rect::from_min_size(canvas.min, texture.resolution_vec2());
            painter.image(texture.id(), at, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
    }
}

fn veiled(sel: &Selection, t: &ViewTransform, from: Pos2, [w, h]: [usize; 2], bounds: IRect) -> Vec<Color32> {
    const MOST: f32 = 130.0;
    let mut out = vec![Color32::TRANSPARENT; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, c) in row.iter_mut().enumerate() {
            let p = t.screen_to_doc(from + vec2(x as f32 + 0.5, y as f32 + 0.5));
            let (x, y) = (p.x.floor() as i32, p.y.floor() as i32);
            if bounds.contains(x, y) {
                let a = MOST * (1.0 - f32::from(sel.get(x, y)) / 255.0);
                *c = Color32::from_rgba_unmultiplied(230, 26, 26, a as u8);
            }
        }
    });
    out
}

impl App {
    pub(super) fn reshape_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialogs.reshape.take() else { return };
        let Some(di) = self.doc_index(d.doc) else { return };
        let Some(was) = self.docs[di].doc.selection().cloned() else { return };
        let a = &mut self.dialogs.reshape_amounts;
        let mut result = None;
        // Off to the side, as the image is what there is to look at.
        let id = egui::Id::unique("specks-reshape");
        let area = egui::Modal::default_area(id).anchor(egui::Align2::RIGHT_TOP, vec2(-8.0, 62.0));
        egui::Modal::new(id).area(area).backdrop_color(Color32::TRANSPARENT).show(ctx, |ui| {
            ui.set_width(300.0);
            let (heading, about, ok) = match d.kind {
                ReshapeKind::Grow => ("Grow Selection", "Take in everything this close to the selection.", "Grow"),
                ReshapeKind::Shrink => ("Shrink Selection", "Give up everything this close to the selection's edge.", "Shrink"),
                ReshapeKind::Feather => ("Feather Selection", "Soften the edge over about this distance either side of it.", "Feather"),
                ReshapeKind::Border => ("Border Selection", "Keep only a band of this width along the selection's edge.", "Border"),
            };
            ui.heading(heading);
            ui.label(RichText::new(about).weak());
            ui.add_space(6.0);
            ui.spacing_mut().slider_width = 180.0;
            let whole = |ui: &mut egui::Ui, v: &mut i32, name: &str| {
                ui.add(Slider::new(v, 1..=250).logarithmic(true).suffix(" px").text(name));
            };
            match d.kind {
                ReshapeKind::Grow => whole(ui, &mut a.grow, "By"),
                ReshapeKind::Shrink => whole(ui, &mut a.shrink, "By"),
                ReshapeKind::Border => whole(ui, &mut a.border, "Width"),
                ReshapeKind::Feather => {
                    ui.add(Slider::new(&mut a.feather, 0.5..=250.0).logarithmic(true).suffix(" px").max_decimals(1).text("By"));
                }
            }
            if d.kind == ReshapeKind::Shrink {
                ui.checkbox(&mut a.from_edges, "Away from the image's edges too")
                    .on_hover_text("Otherwise a selection that runs along an edge of the image stays there");
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.checkbox(&mut d.preview, "Preview").on_hover_text("What would not be selected is red");
                if d.work.is_some() {
                    ui.spinner();
                }
            });
            result = confirm_row(ui, ok);
        });
        if self.pending_close.is_some() {
            result = Some(false);
        }
        let change = self.dialogs.reshape_amounts.of(d.kind);
        match result {
            Some(true) => {
                let doc = &mut self.docs[di].doc;
                let done = doc.reshape_selection(change);
                if done && doc.selection().is_none() {
                    self.notify("Nothing is left selected");
                }
                if done {
                    self.record(d.doc, Step::Reshape(change));
                }
            }
            Some(false) => {}
            None => {
                d.follow(ctx, &was, change);
                self.dialogs.reshape = Some(d);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::selection::Mask;
    use crate::view::View;

    #[test]
    fn what_shows_is_what_would_be_selected() {
        let (w, h) = (200, 150);
        let was = Arc::new(Selection::from_mask(w, h, &Mask::filled(IRect::new(60, 40, 120, 100))));
        let mut d = ReshapeDialog::new(1, ReshapeKind::Grow);
        let ctx = egui::Context::default();
        for change in [Reshape::Grow(7), Reshape::Feather(12.0), Reshape::Shrink { by: 40, from_edges: false }] {
            while d.shown.as_ref().is_none_or(|s| s.0 != change) {
                d.follow(&ctx, &was, change);
                std::thread::yield_now();
            }
            let (shown, want) = (d.instead(1).unwrap(), was.reshaped(change));
            assert!((0..h).all(|y| (0..w).all(|x| shown.get(x, y) == want.get(x, y))), "{change:?}");
            assert!(d.instead(2).is_none());
        }
        d.preview = false;
        assert!(d.instead(1).is_none());
    }

    #[test]
    fn red_lies_over_what_is_not_selected_and_nowhere_else() {
        let (w, h) = (100, 80);
        let sel = Selection::from_mask(w, h, &Mask::filled(IRect::new(20, 20, 60, 60)));
        let canvas = Rect::from_min_size(pos2(10.0, 10.0), vec2(300.0, 200.0));
        let mut view = View::new(1, 1, vec2(w as f32, h as f32), 1);
        (view.zoom, view.center) = (2.0, vec2(50.0, 40.0));
        let t = view.transform(canvas);
        let px = veiled(&sel, &t, canvas.min, [300, 200], IRect::from_size(w, h));
        let at = |x: f32, y: f32| {
            let p = t.doc_to_screen(vec2(x, y)) - canvas.min;
            px[p.y as usize * 300 + p.x as usize].a()
        };
        assert_eq!((at(40.0, 40.0), at(-5.0, 40.0), at(105.0, 40.0)), (0, 0, 0));
        assert!(at(10.0, 40.0) > 100 && at(61.0, 61.0) > 100 && at(59.0, 59.0) == 0);
    }
}
