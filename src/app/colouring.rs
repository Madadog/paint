//! The window for colouring line art: it makes a layer for the dabs and one
//! for the colours, and keeps the colours up with the dabs while it is open.

use super::dialogs::ABOVE_IMAGES;
use super::{App, DocId};
use crate::blend::BlendMode;
use crate::colouring::{self, Colouring};
use crate::document::Document;
use crate::tiles::TileLayer;
use eframe::egui::{self, RichText, Slider, vec2};
use std::thread::JoinHandle;

#[derive(Default)]
pub struct ColouringWindow {
    pub open: bool,
    pub how: Colouring,
    /// The layers in use, by image.
    sets: Vec<(DocId, Set)>,
    /// The layer with the lines, to begin with.
    lines: Option<u64>,
    work: Option<(Seen, JoinHandle<TileLayer>)>,
    /// What the colours were last made from.
    done: Option<Seen>,
}

/// The rows, by what they are known by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Set {
    pub lines: u64,
    pub dabs: u64,
    pub colours: u64,
}

#[derive(Clone, Copy, PartialEq)]
struct Seen {
    doc: DocId,
    revision: u64,
    set: Set,
    how: Colouring,
}

const DABS: &str = "Dabs";
const COLOURS: &str = "Colours";

impl Document {
    fn row(&self, id: u64) -> Option<usize> {
        self.state.layers.iter().position(|l| l.id == id && l.has_paint())
    }

    /// Put a layer for dabs and one for colours under the lines, as one step,
    /// with the dabs to be painted on next.
    pub(super) fn begin_colouring(&mut self, lines: u64) -> Option<Set> {
        let row = self.row(lines)?;
        self.checkpoint("Colour line art");
        if colouring::is_paper(&self.state.layers[row].pixels) && self.state.layers[row].blend == BlendMode::Normal {
            // Paper would hide them.
            self.state.layers[row].blend = BlendMode::Multiply;
        }
        // Not between a layer and what it is clipped to.
        let at = self.state.clip_base(row).unwrap_or(row);
        let depth = self.state.layers[at].depth;
        let mut add = |name: &str| {
            let mut layer = self.fresh_layer(name.to_owned());
            layer.depth = depth;
            let id = layer.id;
            self.state.layers.insert(at, layer);
            id
        };
        let (dabs, colours) = (add(DABS), add(COLOURS));
        self.state.fit_cels();
        self.pick_row(dabs);
        self.damage_all();
        Some(Set { lines, dabs, colours })
    }

    fn pick_row(&mut self, id: u64) {
        if let Some(row) = self.state.layers.iter().position(|l| l.id == id) {
            self.state.active = row;
            self.edit_mask = false;
        }
    }

    /// The layers of a colouring begun earlier, by their names.
    fn colouring_set(&self) -> Option<Set> {
        let rows = &self.state.layers;
        let dabs = rows.iter().position(|l| l.name == DABS && l.has_paint())?;
        let colours = rows[..dabs].iter().rev().find(|l| l.name == COLOURS && l.has_paint())?;
        let lines = rows[dabs + 1..].iter().find(|l| l.has_paint())?;
        Some(Set { lines: lines.id, dabs: rows[dabs].id, colours: colours.id })
    }

    /// Put the colours in, as part of the step that made them change.
    pub(super) fn lay_colours(&mut self, id: u64, pixels: TileLayer) {
        let Some(row) = self.row(id) else { return };
        let changed = pixels.diff_rect(&self.state.layers[row].pixels);
        if changed.is_empty() || self.layer_locked(id) || (pixels.width(), pixels.height()) != (self.width(), self.height()) {
            return;
        }
        self.state.layers[row].pixels = pixels;
        self.damage(changed);
        self.touched();
    }
}

impl App {
    /// Keep the colours up with the dabs.
    fn follow_dabs(&mut self, ctx: &egui::Context, window: &mut ColouringWindow) {
        if let Some((seen, work)) = window.work.take_if(|(_, w)| w.is_finished())
            && let Ok(pixels) = work.join()
            && let Some(di) = self.doc_index(seen.doc)
        {
            let doc = &mut self.docs[di].doc;
            // If it has changed since, that is for the next round.
            if doc.revision() == seen.revision && doc.stroke_serial().is_none() {
                doc.lay_colours(seen.set.colours, pixels);
                window.done = Some(Seen { revision: doc.revision(), ..seen });
            }
        }
        if window.work.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(30));
            return;
        }
        let Some(d) = self.active_doc() else { return };
        let Some(set) = window.set_of(d) else { return };
        let now = Seen { doc: d.id, revision: d.revision(), set, how: window.how };
        if window.done == Some(now) || d.stroke_serial().is_some() {
            return;
        }
        let pixels = |id: u64| d.row(id).map(|r| d.state.layers[r].pixels.clone());
        let (Some(lines), Some(dabs)) = (pixels(set.lines), pixels(set.dabs)) else { return };
        let again = ctx.clone();
        let work = std::thread::spawn(move || {
            let out = colouring::colour(&colouring::lines_of(&lines), &dabs, &now.how);
            again.request_repaint();
            out
        });
        window.work = Some((now, work));
    }

    pub(super) fn colouring_window(&mut self, ctx: &egui::Context) {
        let mut window = std::mem::take(&mut self.dialogs.colouring);
        if window.open {
            self.follow_dabs(ctx, &mut window);
            let mut open = true;
            let at = self.mdi_rect.left_top() + vec2(30.0, 40.0);
            let frame = egui::Window::new("Colour Line Art").order(ABOVE_IMAGES).open(&mut open).resizable(false).collapsible(false);
            frame.default_pos(at).default_width(300.0).show(ctx, |ui| {
                ui.set_width(300.0);
                self.colouring(ui, &mut window);
            });
            window.open &= open;
        }
        self.dialogs.colouring = window;
    }

    fn colouring(&mut self, ui: &mut egui::Ui, window: &mut ColouringWindow) {
        let Some(di) = self.active_doc_index() else {
            ui.weak("No image is open.");
            return;
        };
        let d = &mut self.docs[di].doc;
        let Some(set) = window.set_of(d) else {
            ui.label(RichText::new("Dab colours roughly on the areas between lines, and each is filled from its dab.").weak());
            ui.add_space(6.0);
            let rows: Vec<(u64, String)> = d.state.layers.iter().rev().filter(|l| l.has_paint()).map(|l| (l.id, l.name.clone())).collect();
            let active = d.active_layer().id;
            let pick = [window.lines, Some(active), rows.first().map(|r| r.0)].into_iter().flatten();
            let mut lines = pick.into_iter().find(|id| rows.iter().any(|r| r.0 == *id));
            let name = |id: Option<u64>| rows.iter().find(|r| Some(r.0) == id).map_or("None", |r| &r.1).to_owned();
            ui.horizontal(|ui| {
                ui.label("The lines are on");
                egui::ComboBox::from_id_salt("colouring-lines").selected_text(name(lines)).show_ui(ui, |ui| {
                    for (id, name) in &rows {
                        if ui.selectable_value(&mut lines, Some(*id), name).clicked() {
                            window.lines = Some(*id);
                        }
                    }
                });
            });
            ui.add_space(4.0);
            let hint = "Puts two layers under the lines: one to dab on, and one for the colours. Lines on white paper are set to multiply.";
            if ui.add_enabled(lines.is_some(), egui::Button::new("Begin")).on_hover_text(hint).clicked()
                && let Some(set) = lines.and_then(|l| d.begin_colouring(l))
            {
                window.sets.retain(|(doc, _)| *doc != d.id);
                window.sets.push((d.id, set));
                window.lines = None;
            }
            return;
        };
        ui.label(
            RichText::new(
                "Paint on “Dabs” with a hard brush. Areas with no dab stay clear, and one colour over a line counts where most of it is.",
            )
            .weak(),
        );
        ui.add_space(6.0);
        ui.add(Slider::new(&mut window.how.gap, 0..=80).text("Close gaps").suffix(" px"))
            .on_hover_text("Gaps in the lines up to this wide let no colour through");
        let mut dark = window.how.dark * 100.0;
        if ui
            .add(Slider::new(&mut dark, 3.0..=95.0).fixed_decimals(0).text("Lines from").suffix("%"))
            .on_hover_text("How dark a line is at least. Lower it for faint pencil, raise it if the paper is dirty")
            .changed()
        {
            window.how.dark = dark / 100.0;
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if let Some(row) = d.row(set.dabs) {
                let mut shown = d.state.layers[row].visible;
                if ui.checkbox(&mut shown, "Show the dabs").changed() {
                    d.state.layers[row].visible = shown;
                    d.damage_all();
                }
            }
            if d.active_layer().id != set.dabs && ui.button("Go on dabbing").on_hover_text("Pick the layer with the dabs").clicked() {
                d.pick_row(set.dabs);
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button("Done").on_hover_text("Hides the dabs. To change them later, come back here").clicked() {
                if let Some(row) = d.row(set.dabs) {
                    d.state.layers[row].visible = false;
                    d.damage_all();
                }
                d.pick_row(set.colours);
                window.open = false;
            }
            if window.work.is_some() {
                ui.spinner();
            }
        });
    }
}

impl ColouringWindow {
    /// The layers in use in an image, if they are all still there.
    fn set_of(&mut self, d: &Document) -> Option<Set> {
        let whole = |s: &Set| [s.lines, s.dabs, s.colours].iter().all(|id| d.row(*id).is_some());
        let known = self.sets.iter().find(|(doc, _)| *doc == d.id).map(|(_, s)| *s);
        known.filter(whole).or_else(|| d.colouring_set())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiles::IRect;

    #[test]
    fn colours_come_with_the_step_that_made_them() {
        let mut d = Document::new(1, "t", 60, 40, Some(crate::color::Rgba::WHITE));
        let lines = d.active_layer().id;
        d.active_layer_mut().pixels.fill([65535; 4]);
        d.active_layer_mut().pixels.fill_rect(IRect { x0: 30, y0: 0, x1: 32, y1: 40 }, [0, 0, 0, 65535]);
        let set = d.begin_colouring(lines).unwrap();
        assert_eq!(d.colouring_set(), Some(set));
        assert_eq!(d.active_layer().id, set.dabs);
        assert_eq!(d.state.layers[d.row(lines).unwrap()].blend, BlendMode::Multiply);
        d.checkpoint("Brush");
        d.target_mut().fill_rect(IRect { x0: 5, y0: 5, x1: 12, y1: 9 }, [65535, 0, 0, 65535]);
        let made = |d: &Document| {
            let of = |id| &d.state.layers[d.row(id).unwrap()].pixels;
            colouring::colour(&colouring::lines_of(of(set.lines)), of(set.dabs), &Colouring::default())
        };
        let pixels = made(&d);
        d.lay_colours(set.colours, pixels);
        let at = |d: &Document, x| d.state.layers[d.row(set.colours).unwrap()].pixels.get(x, 20);
        assert_eq!([at(&d, 20), at(&d, 50)], [[65535, 0, 0, 65535], [0; 4]]);
        d.undo();
        assert_eq!(at(&d, 20), [0; 4]);
        d.redo();
        assert_eq!(at(&d, 20), [65535, 0, 0, 65535]);
    }
}
