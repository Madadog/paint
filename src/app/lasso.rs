//! The lasso that is laid point by point: with straight lines between the
//! points, or with lines that keep to the edges in the picture.

use super::{App, ViewId};
use crate::composite::flatten_to_layer;
use crate::document::DocId;
use crate::livewire::{Wire, eased};
use crate::selection::SelectOp;
use crate::tiles::TileLayer;
use crate::tools::{Lassoing, Tool, constrain_shape, select_area};
use crate::view::{ViewTransform, paint_outline};
use eframe::egui::{self, Color32, Key, Modifiers, Vec2};

/// How many points of the screen away an edge draws a line to it.
const NEAR: f32 = 7.0;
/// How many steps a line along edges looks around for its way.
const REACH: i32 = 260;

/// A lasso that is being laid.
pub struct LassoPath {
    doc: DocId,
    /// The image as the lasso began: any change to it ends that.
    revision: u64,
    op: SelectOp,
    how: Lassoing,
    /// The line so far, and where each of its parts ends in it.
    line: Vec<Vec2>,
    knots: Vec<usize>,
    /// On from there to the pointer.
    live: Vec<Vec2>,
    /// What edges are looked for in, and the ways from the last point.
    picture: Option<TileLayer>,
    wire: Option<Wire>,
}

impl LassoPath {
    fn last(&self) -> Vec2 {
        self.line[self.line.len() - 1]
    }

    /// The line on to a place. What is far off is got to by way of points that
    /// are put down without being asked for.
    fn reach_for(&mut self, at: Vec2, zoom: f32) {
        let Some(picture) = &self.picture else {
            self.live = vec![at];
            return;
        };
        // A step is never more than a point or so of the screen.
        let step = (1.0 / zoom.max(1e-3)).floor().max(1.0) as i32;
        for _ in 0..16 {
            let last = self.line[self.line.len() - 1];
            let wire = self.wire.get_or_insert_with(|| {
                let mut wire = Wire::new(picture, last, step, REACH);
                wire.avoid(&self.line);
                wire
            });
            if wire.reaches(at) {
                self.live = eased(&wire.to(wire.snap(at, NEAR / zoom)));
                return;
            }
            // As far as it goes that way, and a little less: it may have to
            // turn off before.
            let far = (at - last).abs().max_elem().max(1.0);
            let part = wire.to(last + (at - last) * (REACH * step) as f32 * 0.9 / far);
            let kept = (part.len() * 2 / 3).max(1);
            self.line.extend_from_slice(&eased(&part[..kept]));
            self.wire = None;
        }
        self.live = vec![at];
    }

    /// Keep what goes to the pointer.
    fn fix(&mut self) {
        self.knots.push(self.line.len());
        self.line.append(&mut self.live);
        self.wire = None;
    }
}

impl App {
    /// The tool went down on an image: begin a lasso, go on with it, or close
    /// it. Gives false if it is one to be drawn by hand.
    pub(super) fn lasso_press(&mut self, di: usize, at: Vec2, t: &ViewTransform, modifiers: Modifiers, double: bool) -> bool {
        let how = self.tools.select.lasso;
        if how == Lassoing::Free {
            return false;
        }
        if self.lasso.as_ref().is_some_and(|l| l.doc != self.docs[di].doc.id || l.how != how) {
            self.lasso = None;
        }
        if self.lasso.is_none() {
            let d = &self.docs[di].doc;
            let whole = self.tools.select.sample_merged;
            let picture = (how == Lassoing::Edges).then(|| if whole { flatten_to_layer(d.source()) } else { d.target().clone() });
            let step = (1.0 / t.zoom.max(1e-3)).floor().max(1.0) as i32;
            let near = (NEAR / t.zoom / step as f32).ceil() as i32 + 2;
            let first = match &picture {
                Some(picture) => Wire::new(picture, at, step, near).snap(at, NEAR / t.zoom),
                None => self.joined(di, at, t.zoom),
            };
            self.lasso = Some(LassoPath {
                doc: d.id,
                revision: d.revision(),
                op: self.tools.select.op_for(modifiers),
                how,
                line: vec![first],
                knots: Vec::new(),
                live: Vec::new(),
                picture,
                wire: None,
            });
            return true;
        }
        self.lasso_follow(di, at, t.zoom, modifiers);
        let Some(l) = &mut self.lasso else { return true };
        let closes = l.knots.len() > 1 && (at - l.line[0]).length() * t.zoom < NEAR;
        if double || closes {
            self.lasso_finish();
        } else {
            l.fix();
        }
        true
    }

    /// The line goes on to where the pointer is.
    pub(super) fn lasso_follow(&mut self, di: usize, at: Vec2, zoom: f32, modifiers: Modifiers) {
        let joined = self.joined(di, at, zoom);
        let Some(l) = self.lasso.as_mut().filter(|l| l.doc == self.docs[di].doc.id) else { return };
        let at = match l.how {
            Lassoing::Edges => at,
            _ if modifiers.shift => constrain_shape(Tool::Line, l.last(), at, true, false).1,
            _ => joined,
        };
        l.reach_for(at, zoom);
    }

    /// Close the line and select what is inside.
    pub(super) fn lasso_finish(&mut self) {
        let Some(mut l) = self.lasso.take() else { return };
        let Some(di) = self.doc_index(l.doc) else { return };
        if l.picture.is_some() {
            // Home along the edges, if that is not far.
            let first = l.line[0];
            l.live.clear();
            if let Some(wire) = l.wire.as_mut().filter(|w| w.reaches(first)) {
                let home = eased(&wire.to(first));
                l.line.extend(home);
            }
        }
        let look = self.select_look();
        let d = &mut self.docs[di].doc;
        if l.line.len() > 2 {
            let area = select_area(Tool::Lasso, Vec2::ZERO, Vec2::ZERO, &l.line, &look, d.width(), d.height());
            d.select(area, l.op, Tool::Lasso.name());
        } else if l.op == SelectOp::Replace {
            d.deselect();
        }
    }

    /// Take the last point back.
    pub(super) fn lasso_back(&mut self) {
        let Some(l) = &mut self.lasso else { return };
        l.live.clear();
        l.wire = None;
        match l.knots.pop() {
            Some(from) => l.line.truncate(from),
            None => self.lasso = None,
        }
    }

    /// A lasso belongs to its tool, and to the image as it was.
    pub(super) fn lasso_guard(&mut self) {
        let Some(l) = &self.lasso else { return };
        let live = self.doc_index(l.doc).is_some_and(|di| self.docs[di].doc.revision() == l.revision);
        if !live || self.tools.tool != Tool::Lasso || self.tools.select.lasso != l.how {
            self.lasso = None;
        }
    }

    /// Enter closes the line, Backspace takes the last point back.
    pub(super) fn lasso_keys(&mut self, ctx: &egui::Context) {
        if self.lasso.is_none() || self.popup_open {
            return;
        }
        let key = |key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        if key(Key::Enter) {
            self.lasso_finish();
        } else if key(Key::Backspace) {
            self.lasso_back();
        }
    }

    pub(super) fn lasso_overlay(&self, painter: &egui::Painter, t: &ViewTransform, doc: DocId, active: bool, view: ViewId) {
        let Some(l) = self.lasso.as_ref().filter(|l| l.doc == doc) else { return };
        let here = active || self.active == Some(view);
        paint_outline(painter, t, &[&l.line[..], if here { &l.live[..] } else { &[] }].concat());
        let places =
            [0].into_iter().chain(l.knots.iter().skip(1).copied().map(|i| i - 1)).chain((!l.knots.is_empty()).then(|| l.line.len() - 1));
        for at in places.map(|i| t.doc_to_screen(l.line[i])) {
            let spot = egui::Rect::from_center_size(at, Vec2::splat(5.0));
            painter.rect(spot, 0.0, Color32::WHITE, egui::Stroke::new(1.0, Color32::BLACK), egui::StrokeKind::Outside);
        }
    }
}
