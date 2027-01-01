//! The dialog that lays out a page of a comic.

use super::App;
use super::dialogs::confirm_row;
use crate::comic::{MOST, Page, Row};
use crate::document::DocId;
use crate::routine::{Plain, Step};
use eframe::egui::{self, Color32, DragValue, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, vec2};

pub struct PanelsDialog {
    doc: DocId,
    page: Page,
}

fn room(value: &mut f32, most: f32) -> DragValue<'_> {
    DragValue::new(value).range(0.0..=most).speed(0.5).max_decimals(0).suffix(" px")
}

impl App {
    pub(super) fn open_panels(&mut self) {
        let Some(d) = self.active_doc() else { return };
        self.dialogs.panels = Some(PanelsDialog { doc: d.id, page: Page::for_image(d.width(), d.height()) });
    }

    /// Folders for the shapes of the active layer.
    pub(super) fn panel_folders(&mut self) {
        let Some(d) = self.active_doc_mut() else { return };
        if d.active_vector().is_none() {
            return self.notify("Pick the layer the panels are on first.");
        }
        let layer = d.active_layer().id;
        let (doc, made) = (d.id, d.add_panel_folders(layer));
        if made > 0 {
            self.record(doc, Step::Plain(Plain::PanelFolders));
        }
        match made {
            0 => self.notify("Every panel of this layer has a folder already, or there are none."),
            1 => self.notify("A folder for one panel"),
            n => self.notify(format!("Folders for {n} panels")),
        }
    }

    pub(super) fn panels_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut p) = self.dialogs.panels.take() else { return };
        let Some(di) = self.doc_index(p.doc) else { return };
        let (w, h) = (self.docs[di].doc.width(), self.docs[di].doc.height());
        let most = w.max(h) as f32 / 2.0;
        let page = &mut p.page;
        let mut result = None;
        egui::Modal::new(egui::Id::unique("specks-panels")).show(ctx, |ui| {
            ui.set_width(500.0);
            ui.heading("Comic Panels");
            ui.add_space(6.0);
            let room_for_all = ui
                .horizontal_top(|ui| {
                    let panels = preview(ui, page, w, h);
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        rows(ui, page);
                        ui.add_space(6.0);
                        egui::Grid::new("specks-panels-room").num_columns(2).show(ui, |ui| {
                            let [down, across] = &mut page.between;
                            for (name, value) in [("Margin", &mut page.margin), ("Between rows", down), ("Between panels", across)] {
                                ui.label(name);
                                ui.add(room(value, most));
                                ui.end_row();
                            }
                            ui.label("Line");
                            ui.add(room(&mut page.line, 200.0));
                            ui.end_row();
                        });
                        ui.add_space(6.0);
                        ui.checkbox(&mut page.leftward, "Read from right to left")
                            .on_hover_text("As manga is: the right panel of a row comes first");
                        ui.checkbox(&mut page.folders, "A folder for each panel")
                            .on_hover_text("A group of layers that shows only inside its panel, so that nothing drawn there spills over");
                    });
                    panels
                })
                .inner;
            ui.add_space(4.0);
            let hint = if room_for_all {
                "The panels are shapes. The Divide tool of the Vector tab parts them along any line, and Arrange and Nodes reshape them."
            } else {
                "There is no room for so many."
            };
            ui.label(RichText::new(hint).weak().small());
            result = confirm_row(ui, "Lay Out");
            if !room_for_all && result == Some(true) {
                result = None;
            }
        });
        match result {
            Some(true) => {
                if self.docs[di].doc.add_panels(&p.page) {
                    self.record(p.doc, Step::Panels(p.page.clone()));
                }
                self.picked = None;
                // Parting one of them leaves as much room as there is here.
                self.tools.vector.gap = p.page.between[1];
            }
            Some(false) => {}
            None => self.dialogs.panels = Some(p),
        }
    }
}

/// The page as it will be. False if there is no room for its panels.
fn preview(ui: &mut egui::Ui, page: &Page, w: i32, h: i32) -> bool {
    const SIDE: f32 = 230.0;
    let (all, _) = ui.allocate_exact_size(vec2(SIDE, SIDE), Sense::hover());
    let k = SIDE / w.max(h) as f32;
    let paper = Rect::from_center_size(all.center(), vec2(w as f32, h as f32) * k);
    let painter = ui.painter();
    painter.rect_filled(paper, 0.0, Color32::WHITE);
    let panels = page.panels(w, h);
    for (i, panel) in panels.iter().enumerate() {
        let [a, b] = panel.map(|p| -> Pos2 { paper.min + p * k });
        let rect = Rect::from_min_max(a, b);
        painter.rect_stroke(rect, 0.0, Stroke::new((page.line * k).max(0.5), Color32::BLACK), StrokeKind::Middle);
        let size = (rect.height().min(rect.width()) * 0.5).min(16.0);
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, i + 1, egui::FontId::proportional(size), Color32::from_gray(150));
    }
    !panels.is_empty()
}

fn rows(ui: &mut egui::Ui, page: &mut Page) {
    let several = page.rows.len() > 1;
    let mut gone = None;
    egui::Grid::new("specks-panels-rows").num_columns(4).show(ui, |ui| {
        for (i, row) in page.rows.iter_mut().enumerate() {
            ui.label(format!("Row {}", i + 1));
            let name = if row.panels == 1 { " panel" } else { " panels" };
            ui.add(DragValue::new(&mut row.panels).range(1..=MOST).speed(0.05).suffix(name));
            ui.add(DragValue::new(&mut row.height).range(0.2..=5.0).speed(0.01).max_decimals(2).suffix("× tall"))
                .on_hover_text("How tall this row is beside the others");
            if ui.add_enabled(several, egui::Button::new("×").small()).on_hover_text("Take the row away").clicked() {
                gone = Some(i);
            }
            ui.end_row();
        }
    });
    if let Some(i) = gone {
        page.rows.remove(i);
    }
    if ui.add_enabled(page.rows.len() < MOST, egui::Button::new("Add a Row")).clicked() {
        page.rows.push(Row { panels: 2, height: 1.0 });
    }
}
