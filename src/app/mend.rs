//! The dialog that fills what is selected from what is around it, and the
//! work it has going.

use super::dialogs::confirm_row;
use super::{App, DocId};
use crate::composite::flatten_to_layer;
use crate::mend::{self, Near};
use crate::tiles::TileLayer;
use eframe::egui::{self, RichText};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::JoinHandle;

/// What was chosen last.
#[derive(Clone, Copy, Default)]
pub struct Choice {
    near: Near,
    /// Copy from the whole image as it looks, not from the layer alone.
    all: bool,
    /// Put it on a layer of its own.
    fresh: bool,
}

#[derive(Default)]
pub struct MendDialog {
    doc: DocId,
    work: Option<Work>,
}

struct Work {
    thread: JoinHandle<Option<TileLayer>>,
    /// How far it has come, in thousandths.
    done: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
}

impl App {
    pub(super) fn open_mend(&mut self) {
        let Some(d) = self.active_doc() else { return };
        if d.selection().is_none() {
            self.notify("Select what is to be filled first, with a little of what is round it");
            return;
        }
        let id = d.id;
        self.dialogs.mend = Some(MendDialog { doc: id, work: None });
    }

    pub(super) fn mend_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialogs.mend.take() else { return };
        let Some(di) = self.doc_index(d.doc) else { return };
        if let Some(work) = d.work.take_if(|w| w.thread.is_finished()) {
            match work.thread.join() {
                Ok(Some(patch)) => {
                    let Choice { near, all, fresh } = self.dialogs.mend_choice;
                    if self.docs[di].doc.lay_patch(&patch, fresh) {
                        self.record(d.doc, crate::routine::Step::Mend { near, all, fresh });
                    } else {
                        self.notify("That changed nothing");
                    }
                }
                _ => self.notify("There is too little round the selection to copy from"),
            }
            return;
        }
        let paintable = self.docs[di].doc.paintable();
        let choice = &mut self.dialogs.mend_choice;
        let mut result = None;
        egui::Modal::new(egui::Id::unique("specks-mend")).show(ctx, |ui| {
            ui.set_width(330.0);
            ui.heading("Fill From Around It");
            ui.label(RichText::new("Put there what could be there, pieced together from what is round the selection.").weak());
            ui.add_space(6.0);
            ui.add_enabled_ui(d.work.is_none(), |ui| {
                ui.horizontal(|ui| {
                    ui.label("Copy from");
                    egui::ComboBox::from_id_salt("mend-near")
                        .selected_text(choice.near.name())
                        .show_ui(ui, |ui| {
                            for near in Near::ALL {
                                ui.selectable_value(&mut choice.near, near, near.name());
                            }
                        })
                        .response
                        .on_hover_text("If something turns up in it that does not belong, keep closer by");
                });
                ui.checkbox(&mut choice.all, "From all layers").on_hover_text("From the image as it looks, and not from this layer alone");
                ui.checkbox(&mut choice.fresh, "On a layer of its own").on_hover_text("And leave this one as it is");
            });
            if let Some(work) = &d.work {
                ui.add_space(8.0);
                ui.add(egui::ProgressBar::new(work.done.load(Ordering::Relaxed) as f32 / 1000.0));
                let escape = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                if ui.button("Cancel").clicked() || escape {
                    result = Some(false);
                }
            } else {
                result = confirm_row(ui, "Fill");
            }
        });
        if self.pending_close.is_some() {
            result = Some(false);
        }
        match result {
            Some(false) => {
                if let Some(work) = d.work {
                    work.stop.store(true, Ordering::Relaxed);
                }
                return;
            }
            Some(true) => {
                let choice = *choice;
                if !paintable && !(choice.fresh && choice.all) {
                    self.notify("This layer has no paint of its own. Copy from all layers, and onto a layer of its own.");
                    self.dialogs.mend = Some(d);
                    return;
                }
                let doc = &self.docs[di].doc;
                let from = if choice.all { Some(flatten_to_layer(doc.source())) } else { doc.effect_source(doc.active_target()) };
                let (Some(from), Some(sel)) = (from, doc.selection().cloned()) else { return };
                let (done, stop) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicBool::new(false)));
                let (tell, halt) = (done.clone(), stop.clone());
                let thread = std::thread::spawn(move || {
                    mend::patch(&from, &sel, choice.near, &|part| {
                        tell.store((part * 1000.0) as u32, Ordering::Relaxed);
                        !halt.load(Ordering::Relaxed)
                    })
                });
                d.work = Some(Work { thread, done, stop });
            }
            None => {}
        }
        if d.work.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(40));
        }
        self.dialogs.mend = Some(d);
    }
}
