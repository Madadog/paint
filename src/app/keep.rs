//! Keeping selections by name: the dialog that asks for the name, and the
//! menu of those that are kept.

use super::App;
use super::dialogs::confirm_row;
use crate::document::DocId;
use crate::routine::Step;
use crate::selection::SelectOp;
use eframe::egui::{self, RichText};

pub struct KeepDialog {
    doc: DocId,
    name: String,
    fresh: bool,
}

impl App {
    pub(super) fn open_keep(&mut self) {
        let Some(d) = self.active_doc() else { return };
        if d.selection().is_none() {
            self.notify("Nothing is selected");
            return;
        }
        if d.state.kept.len() >= crate::kept::MOST {
            self.notify(format!("An image keeps no more than {} selections", crate::kept::MOST));
            return;
        }
        self.dialogs.keep = Some(KeepDialog { doc: d.id, name: d.kept_name(), fresh: true });
    }

    pub(super) fn keep_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut k) = self.dialogs.keep.take() else { return };
        let Some(di) = self.doc_index(k.doc) else { return };
        let taken = self.docs[di].doc.state.kept.iter().any(|s| s.name == k.name.trim());
        let mut result = None;
        egui::Modal::new(egui::Id::unique("specks-keep")).show(ctx, |ui| {
            ui.set_width(300.0);
            ui.heading("Keep the Selection");
            ui.label(RichText::new("It stays in the image, and goes along into .ora, .psd, .kra and .xcf files.").weak());
            ui.add_space(6.0);
            let end = egui::text::CCursor::new(k.name.chars().count());
            let mut field = egui::TextEdit::singleline(&mut k.name).desired_width(f32::INFINITY).hint_text("Name").show(ui);
            if std::mem::take(&mut k.fresh) {
                field.state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), end)));
                field.state.store(ui.ctx(), field.response.id);
                field.response.request_focus();
            }
            let enter = field.response.lost_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            if taken {
                ui.label(RichText::new("There is one of that name, whose place it takes.").weak().small());
            }
            result = confirm_row(ui, "Keep");
            if enter {
                result = Some(true);
            }
        });
        match result {
            Some(true) if !k.name.trim().is_empty() => {
                let name = k.name.trim().to_owned();
                if self.docs[di].doc.keep_selection(&name) {
                    self.record(k.doc, Step::Keep(name));
                }
            }
            Some(false) => {}
            _ => self.dialogs.keep = Some(k),
        }
    }

    /// The selections that are kept, in the Select menu.
    pub(super) fn kept_menu(&mut self, ui: &mut egui::Ui) {
        let Some(d) = self.active_doc_mut().filter(|d| !d.state.kept.is_empty()) else {
            ui.add_enabled_ui(false, |ui| ui.menu_button("Kept Selections", |_| {}));
            return;
        };
        let (doc, mut done) = (d.id, None);
        ui.menu_button("Kept Selections", |ui| {
            let selected = d.selection().is_some();
            for at in 0..d.state.kept.len() {
                let name = d.state.kept[at].name.clone();
                let mut drop = false;
                ui.menu_button(&name, |ui| {
                    for (text, op, needs) in [
                        ("Select", SelectOp::Replace, false),
                        ("Add to the Selection", SelectOp::Add, true),
                        ("Take from the Selection", SelectOp::Subtract, true),
                        ("Keep What Is in Both", SelectOp::Intersect, true),
                    ] {
                        if ui.add_enabled(selected || !needs, egui::Button::new(text)).clicked() {
                            if d.select_kept(at, op) {
                                done = Some(Step::Kept { name: name.clone(), op });
                            }
                            ui.close();
                        }
                    }
                    ui.separator();
                    if ui.add_enabled(selected, egui::Button::new("Put the Selection in Its Place")).clicked() {
                        d.keep_selection(&name);
                        done = Some(Step::Keep(name.clone()));
                        ui.close();
                    }
                    if ui.button("Delete").clicked() {
                        drop = true;
                        ui.close();
                    }
                });
                if drop {
                    d.drop_kept(at);
                    break;
                }
            }
        });
        if let Some(step) = done {
            self.record(doc, step);
        }
    }
}
