//! The colours of an image that keeps to a palette of its own: shown where
//! palettes are, with its variants and the means to change them.

use super::{App, panels::swatch};
use crate::color::Rgba;
use crate::indexed::MOST;
use crate::palette::Palette;
use eframe::egui::{self, Vec2};

enum Change {
    Show(usize),
    Copy,
    FromPalette(Palette),
    Rename,
    Delete,
    Keep,
    Free,
    Add,
    Remove(usize),
    Set(usize),
}

impl App {
    /// The palette of the active image. Returns a colour that was clicked,
    /// and whether it was asked for as the background.
    pub(super) fn indexed_panel(&mut self, ui: &mut egui::Ui, di: usize) -> Option<(Rgba, bool)> {
        let state = &self.docs[di].doc.state;
        let indexed = state.indexed.clone()?;
        let exact = indexed.exact(&state.space);
        let (mut change, mut chosen, mut clicked) = (None, None, None);
        ui.horizontal(|ui| {
            let now = &indexed.variants[indexed.current].name;
            egui::ComboBox::from_id_salt("specks-variant")
                .selected_text(now)
                .width(128.0)
                .show_ui(ui, |ui| {
                    for (i, v) in indexed.variants.iter().enumerate() {
                        if ui.selectable_label(i == indexed.current, &v.name).clicked() {
                            change = Some(Change::Show(i));
                        }
                    }
                })
                .response
                .on_hover_text(
                    "The image's own palette, which all its paint keeps to. Its variants show the same picture in other colours.",
                );
            ui.menu_button("Edit", |ui| {
                let mut add = |ui: &mut egui::Ui, enabled: bool, text: &str, what: Change| {
                    if ui.add_enabled(enabled, egui::Button::new(text)).clicked() {
                        change = Some(what);
                        ui.close();
                    }
                };
                add(ui, true, "Add a Variant", Change::Copy);
                ui.menu_button("Add a Variant From", |ui| {
                    for p in std::iter::once(&Palette::builtin()).chain(&self.ui.palettes) {
                        add(ui, !p.colors.is_empty(), &p.name, Change::FromPalette(p.clone()));
                    }
                });
                add(ui, true, "Rename…", Change::Rename);
                add(ui, indexed.variants.len() > 1, "Delete This Variant", Change::Delete);
                ui.separator();
                add(ui, true, "Copy to My Palettes", Change::Keep);
                add(ui, true, "Back to Full Colour", Change::Free);
            });
        });
        if let Some((text, focus)) = &mut self.ui.palette_rename {
            let resp = ui.add(egui::TextEdit::singleline(text).desired_width(f32::INFINITY).hint_text("Name"));
            if std::mem::take(focus) {
                resp.request_focus();
            }
            if resp.lost_focus() {
                let name = std::mem::take(text);
                self.ui.palette_rename = None;
                if !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.docs[di].doc.rename_variant(&name);
                }
            }
        }
        let count = exact.len();
        let pick = self.ui.palette_pick.filter(|i| *i < count);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(1.0);
            for (i, &c) in exact.iter().enumerate() {
                let r = swatch(ui, &self.screen, c, 14.0, pick == Some(i)).on_hover_text(format!("{}, colour {i}", c.hex()));
                if r.clicked() || r.secondary_clicked() {
                    chosen = Some((c, r.secondary_clicked()));
                    clicked = Some(i);
                }
            }
        });
        ui.horizontal(|ui| {
            if ui
                .add_enabled(count < MOST, egui::Button::new("+").small())
                .on_hover_text("Add the foreground colour to this palette")
                .clicked()
            {
                change = Some(Change::Add);
            }
            let can = pick.filter(|_| count > 1);
            let minus = ui.add_enabled(can.is_some(), egui::Button::new("−").small());
            if minus.on_hover_text("Remove the swatch last clicked. What is painted in it gets the nearest colour left.").clicked() {
                change = can.map(Change::Remove);
            }
            let mut on = self.ui.recolouring.is_some();
            ui.add_enabled(pick.is_some() || on, egui::Checkbox::new(&mut on, "Recolour")).on_hover_text(
                "While this is ticked, changing the foreground colour changes the swatch last clicked, and everything painted in it",
            );
            self.ui.recolouring = on.then(|| self.ui.recolouring.unwrap_or(self.tools.fg));
        });
        let fg = self.tools.fg;
        if let Some(i) = clicked {
            self.ui.palette_pick = Some(i);
        } else if let Some(i) = pick
            && self.ui.recolouring.is_some_and(|seen| seen != fg)
            && change.is_none()
        {
            change = Some(Change::Set(i));
        }
        // A swatch that is clicked gives its colour, and takes none.
        if let Some(seen) = &mut self.ui.recolouring {
            *seen = chosen.filter(|(_, back)| !back).map_or(fg, |(c, _)| c);
        }
        let Some(change) = change else { return chosen };
        // Whatever the transform or text tool holds is settled first.
        if !matches!(change, Change::Keep | Change::Rename) {
            self.apply_transform();
            self.apply_text();
        }
        let d = &mut self.docs[di].doc;
        if d.stroke_serial().is_some() {
            return chosen;
        }
        match change {
            Change::Show(i) => {
                d.show_variant(i);
                // The colour in hand changes with the palette.
                let now = d.state.indexed.as_ref().map(|now| now.exact(&d.state.space));
                if let Some(c) = pick.and_then(|p| now?.get(p).copied()) {
                    chosen = Some((c, false));
                    self.ui.recolouring = self.ui.recolouring.map(|_| c);
                }
            }
            Change::Copy => {
                let name = indexed.variants[indexed.current].name.clone();
                d.add_variant(&name, None);
            }
            Change::FromPalette(p) => {
                d.add_variant(&p.name, Some(&p.colors));
            }
            Change::Rename => self.ui.palette_rename = Some((indexed.variants[indexed.current].name.clone(), true)),
            Change::Delete => {
                d.delete_variant();
            }
            Change::Keep => {
                self.add_palette(indexed.variants[indexed.current].clone());
                self.notify("Copied. Other images can use it too.");
            }
            Change::Free => {
                d.free_colours();
                self.ui.recolouring = None;
            }
            Change::Add => self.ui.palette_pick = d.add_palette_colour(fg),
            Change::Remove(i) => {
                d.remove_palette_colour(i);
                self.ui.palette_pick = None;
            }
            Change::Set(i) => {
                d.set_palette_colour(i, fg);
            }
        }
        chosen
    }
}
