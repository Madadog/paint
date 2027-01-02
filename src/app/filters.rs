//! The window where the filters that stay on a layer are set.

use super::App;
use super::dialogs::{ABOVE_IMAGES, Aids, effect_controls};
use super::panels::percent;
use crate::color::Rgba;
use crate::document::{DocId, Document};
use crate::filters::{Effect, EffectKind};
use crate::haste::{Task, Want, Worker};
use crate::live::{self, LiveFilter, MOST};
use crate::tiles::{IRect, TileLayer};
use eframe::egui::{self, RichText, vec2};

#[derive(Default)]
pub struct FiltersWindow {
    pub open: bool,
    /// Which of them is being set.
    pub at: usize,
    copied: Option<Vec<LiveFilter>>,
    /// What the layer with this id is to have as soon as it has been made.
    waits: Option<(u64, Vec<LiveFilter>)>,
    worker: Worker,
    /// What the worker last made for it.
    shown: Option<Task>,
    /// What the worker has to work on, and of which layers that is.
    grounds: Vec<(u64, TileLayer)>,
    serial: u64,
    /// The filters as they were set a moment ago.
    before: Vec<LiveFilter>,
    /// The image and the layer whose filters may be shown as a draft.
    drafted: Option<(DocId, u64)>,
}

impl App {
    /// It stays up while other things are done, and shows the layer that is
    /// worked on.
    pub(super) fn filters_window(&mut self, ctx: &egui::Context) {
        let now = self.active_doc().map(|d| (d.id, d.active_layer().id)).filter(|_| self.dialogs.filters.open);
        if let Some((doc, layer)) = self.dialogs.filters.drafted.filter(|of| Some(*of) != now) {
            // Nobody sees to it any more that it comes to more than a draft.
            let window = &mut self.dialogs.filters;
            window.drafted = None;
            window.worker.rest();
            let wanted = window.waits.take().filter(|(of, _)| *of == layer);
            if let Some(di) = self.doc_index(doc) {
                let doc = &mut self.docs[di].doc;
                match wanted.filter(|_| doc.active_layer().id == layer) {
                    Some((_, list)) => drop(doc.set_live(list)),
                    None => doc.dry(),
                }
            }
        }
        if !self.dialogs.filters.open {
            return;
        }
        let mut window = std::mem::take(&mut self.dialogs.filters);
        let busy = !self.drag.is_none();
        let mut open = true;
        let mut note = None;
        let at = self.mdi_rect.right_top() + vec2(-330.0, 60.0);
        let frame = egui::Window::new("Filters on the Layer").order(ABOVE_IMAGES).open(&mut open).resizable(false).collapsible(false);
        frame.default_pos(at).default_width(290.0).show(ctx, |ui| {
            ui.set_width(290.0);
            ui.add_enabled_ui(!busy, |ui| note = self.filters(ui, &mut window, busy));
        });
        window.open = open;
        self.dialogs.filters = window;
        if let Some(note) = note {
            self.notify(note);
        }
    }

    fn filters(&mut self, ui: &mut egui::Ui, window: &mut FiltersWindow, busy: bool) -> Option<&'static str> {
        let Some(di) = self.active_doc_index() else {
            ui.weak("No image is open.");
            return None;
        };
        let hands = [self.tools.fg, self.tools.bg];
        let seen = self.seen_of(self.docs[di].doc.id);
        let doc = &mut self.docs[di].doc;
        let layer = doc.active_layer();
        if !layer.can_have_live() {
            ui.weak("Only a group, or a layer with paint, shapes, text or tiles on it, can have filters. Pick one.");
            return None;
        }
        let was = layer.live.as_ref().map_or_else(Vec::new, |l| l.list.clone());
        let (id, group) = (layer.id, layer.group.is_some());
        let mut list = window.waits.take().filter(|(of, _)| *of == id).map_or_else(|| was.clone(), |(_, list)| list);
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(RichText::new(&layer.name).strong()).truncate());
            if doc.several() {
                ui.weak("and the others picked");
            }
        });
        ui.add_space(4.0);
        let at = &mut window.at;
        rows(ui, &mut list, at, hands);
        ui.separator();
        ui.spacing_mut().slider_width = 130.0;
        match list.get_mut(*at) {
            Some(filter) => {
                egui::ScrollArea::vertical().max_height(330.0).show(ui, |ui| {
                    effect_controls(ui, &mut filter.effect, Aids { histograms: None, gradients: &self.ui.gradients, pictures: None });
                });
                percent(ui, &mut filter.much, "Strength").on_hover_text("How much of what it does shows");
            }
            None if group => {
                ui.weak("All that is in the group is laid together and then shown as the filters make it. The layers stay as they are and can be painted on. Add one to begin.");
            }
            None => {
                ui.weak("The paint stays as it is, and is shown as the filters make it. They can be set differently or taken off at any time, and go on working while you paint. Add one to begin.");
            }
        }
        ui.separator();
        let mut note = None;
        let mut bake = false;
        ui.horizontal(|ui| {
            let has = !list.is_empty();
            if ui.add_enabled(has, egui::Button::new("Copy")).on_hover_text("Keep these filters for other layers").clicked() {
                window.copied = Some(list.clone());
                note = Some("The filters can be pasted onto any layer");
            }
            let paste =
                ui.add_enabled(window.copied.is_some(), egui::Button::new("Paste")).on_hover_text("Put the ones copied in place of these");
            if paste.clicked()
                && let Some(copied) = &window.copied
            {
                list.clone_from(copied);
                *at = 0;
            }
            if ui.add_enabled(has, egui::Button::new("Clear")).on_hover_text("Take all filters off").clicked() {
                list.clear();
            }
            bake = ui
                .add_enabled(has && !group && !doc.several() && !doc.locked(), egui::Button::new("To Paint"))
                .on_hover_text("Make what they do part of the layer's paint. Shapes, text and tiles become paint.")
                .on_disabled_hover_text("A single layer that is not locked can take them into its paint. Merge a group first.")
                .clicked();
            if window.worker.is_busy() && !ui.input(|i| i.pointer.any_down()) {
                ui.spinner().on_hover_text("What shows is a draft, until all of it is made");
            }
        });
        // What is made in no time is made where it is shown.
        let small = doc.bounds().area() < 300_000 && list.iter().all(|f| f.effect.reach().is_some_and(|r| r < 40));
        if busy {
            window.waits = (list != was).then_some((id, list));
        } else if list != was && (small || list.is_empty()) {
            doc.set_live(list);
        } else if list != was || doc.active_layer().live.as_ref().is_some_and(|l| l.is_draft()) {
            window.drafted = Some((doc.id, id));
            make(ui.ctx(), window, doc, id, list, seen);
        } else {
            window.worker.rest();
        }
        if bake && doc.bake_live() {
            note = Some("The filters are part of the paint now");
        }
        note
    }
}

/// Have filters made of the picked layers beside everything else, in haste
/// while a slider is pulled, and show what has been made so far.
fn make(ctx: &egui::Context, window: &mut FiltersWindow, doc: &mut Document, id: u64, list: Vec<LiveFilter>, seen: IRect) {
    let bounds = doc.bounds();
    // The pictures may have been painted on since.
    let grounds = doc.live_grounds();
    let same =
        grounds.len() == window.grounds.len() && grounds.iter().zip(&window.grounds).all(|(a, b)| a.0 == b.0 && a.1.picture.is_same(&b.1));
    if !same {
        window.serial += 1;
        window.shown = None;
        window.grounds = grounds.iter().map(|(id, g)| (*id, g.picture.clone())).collect();
    }
    if let Some(done) = window.worker.done(window.serial) {
        let made = window.grounds.iter().cloned().zip(done.made).map(|((id, paint), out)| (id, paint, out)).collect();
        doc.set_live_made(&done.task.filters, made, !done.task.is_whole(bounds));
        window.shown = Some(done.task);
        ctx.request_repaint();
    }
    let still = window.before == list;
    if !still {
        window.before.clone_from(&list);
        ctx.request_repaint();
    }
    let want = Want {
        filters: &list,
        shown: window.shown.as_ref(),
        seen,
        bounds,
        rests: still && !ctx.input(|i| i.pointer.any_down()),
        serial: window.serial,
    };
    let wake = ctx.clone();
    window.worker.ask(want, || grounds.into_iter().map(|(_, g)| g).collect(), move || wake.request_repaint());
    if doc.active_layer().live.as_ref().is_none_or(|l| l.list != list) {
        window.waits = Some((id, list));
    }
}

/// The filters in the order they are worked, to pick one from, and what adds
/// and removes them.
fn rows(ui: &mut egui::Ui, list: &mut Vec<LiveFilter>, at: &mut usize, hands: [Rgba; 2]) {
    *at = (*at).min(list.len().saturating_sub(1));
    ui.horizontal(|ui| {
        ui.add_enabled_ui(list.len() < MOST, |ui| {
            ui.menu_button("Add", |ui| {
                egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                    let (colours, others): (Vec<_>, Vec<_>) = live::kinds().partition(|k| EffectKind::ADJUSTMENTS.contains(k));
                    for (i, kinds) in [others, colours].into_iter().enumerate() {
                        if i > 0 {
                            ui.separator();
                        }
                        for kind in kinds {
                            if ui.button(kind.name()).clicked() {
                                let mut effect = kind.start();
                                if let Effect::Clouds { colours, .. } = &mut effect {
                                    *colours = hands.map(|c| [c.r, c.g, c.b, c.a]);
                                }
                                list.push(LiveFilter::new(effect));
                                *at = list.len() - 1;
                                ui.close();
                            }
                        }
                    }
                });
            });
        });
        if ui.add_enabled(!list.is_empty(), egui::Button::new("Del")).on_hover_text("Delete the picked filter").clicked() {
            list.remove(*at);
            *at = (*at).min(list.len().saturating_sub(1));
        }
        let up = ui.add_enabled(*at > 0 && *at < list.len(), egui::Button::new("⏶")).on_hover_text("Work it sooner");
        if up.clicked() {
            list.swap(*at, *at - 1);
            *at -= 1;
        }
        let down = ui.add_enabled(*at + 1 < list.len(), egui::Button::new("⏷")).on_hover_text("Work it later");
        if down.clicked() {
            list.swap(*at, *at + 1);
            *at += 1;
        }
    });
    for (i, filter) in list.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.checkbox(&mut filter.on, "");
            if ui.add(egui::Button::selectable(i == *at, filter.effect.name()).min_size(vec2(170.0, 0.0))).clicked() {
                *at = i;
            }
            if filter.much < 1.0 {
                ui.weak(format!("{:.0}%", filter.much * 100.0));
            }
        });
    }
}
