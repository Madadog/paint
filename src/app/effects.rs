//! The window where a layer's effects are set.

use super::App;
use super::dialogs::ABOVE_IMAGES;
use super::panels::{blend_combo, percent};
use crate::color::Rgba;
use crate::looks::{FURTHEST, LARGEST, Look, LookKind, MOST, Place, Style};
use eframe::egui::{self, RichText, Slider, vec2};

#[derive(Default)]
pub struct EffectsWindow {
    pub open: bool,
    /// Which of the effects is being set.
    at: usize,
    /// Those copied from a layer.
    copied: Option<Style>,
}

impl App {
    /// It stays up while other things are done, and shows the layer that is
    /// worked on.
    pub(super) fn effects_window(&mut self, ctx: &egui::Context) {
        let mut window = std::mem::take(&mut self.dialogs.effects);
        if !window.open {
            self.dialogs.effects = window;
            return;
        }
        let busy = !self.drag.is_none();
        let mut open = true;
        let mut note = None;
        let at = self.mdi_rect.right_top() + vec2(-330.0, 40.0);
        let frame = egui::Window::new("Layer Effects").order(ABOVE_IMAGES).open(&mut open).resizable(false).collapsible(false);
        frame.default_pos(at).default_width(290.0).show(ctx, |ui| {
            ui.set_width(290.0);
            ui.add_enabled_ui(!busy, |ui| note = self.effects(ui, &mut window));
        });
        window.open = open;
        self.dialogs.effects = window;
        if let Some(note) = note {
            self.notify(note);
        }
    }

    fn effects(&mut self, ui: &mut egui::Ui, window: &mut EffectsWindow) -> Option<&'static str> {
        let Some(di) = self.active_doc_index() else {
            ui.weak("No image is open.");
            return None;
        };
        let doc = &mut self.docs[di].doc;
        let layer = doc.active_layer();
        if layer.adjust.is_some() {
            ui.weak("An adjustment has nothing on it that could have effects. Pick another layer, or a group.");
            return None;
        }
        let mut style = layer.style.as_deref().cloned().unwrap_or_default();
        let paint = layer.has_paint();
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(RichText::new(&layer.name).strong()).truncate());
            if doc.several() {
                ui.weak("and the others picked");
            }
        });
        ui.add_space(4.0);
        list(ui, &mut style, &mut window.at);
        ui.separator();
        ui.spacing_mut().slider_width = 130.0;
        match style.looks.get_mut(window.at) {
            Some(look) => controls(ui, look),
            None => {
                ui.weak("Shadows, glows and outlines follow the paint as it changes. Add one to begin.");
            }
        }
        ui.separator();
        percent(ui, &mut style.fill, "Paint").on_hover_text("How much of the paint itself shows. The effects are not touched by it.");
        let mut note = None;
        let has = !style.looks.is_empty();
        let mut bake = false;
        ui.horizontal(|ui| {
            if ui.add_enabled(has, egui::Button::new("Copy")).on_hover_text("Keep these effects for other layers").clicked() {
                window.copied = Some(style.clone());
                note = Some("The effects can be pasted onto any layer");
            }
            if ui
                .add_enabled(window.copied.is_some(), egui::Button::new("Paste"))
                .on_hover_text("Put the ones copied in place of these")
                .clicked()
                && let Some(copied) = &window.copied
            {
                style.clone_from(copied);
                window.at = 0;
            }
            if ui.add_enabled(has || style.fill < 1.0, egui::Button::new("Clear")).on_hover_text("Take all effects off the layer").clicked()
            {
                style = Style::default();
            }
            let text = "Make them part of the layer's paint, where they no longer follow it";
            bake = ui.add_enabled(has && paint && !doc.several(), egui::Button::new("To Paint")).on_hover_text(text).clicked();
        });
        if doc.active_layer().style.as_deref().map_or_else(|| !style.is_nothing(), |s| *s != style) {
            doc.set_style(style);
        }
        if bake && doc.bake_style() {
            note = Some("The effects are paint now");
        }
        note
    }
}

/// The effects by name, to pick one from, and what adds and removes them.
fn list(ui: &mut egui::Ui, style: &mut Style, at: &mut usize) {
    *at = (*at).min(style.looks.len().saturating_sub(1));
    ui.horizontal(|ui| {
        let full = style.looks.len() >= MOST;
        ui.add_enabled_ui(!full, |ui| {
            ui.menu_button("Add", |ui| {
                for kind in LookKind::ALL {
                    if ui.button(kind.name()).on_hover_text(kind.hint()).clicked() {
                        let mut look = Look::new(kind);
                        // There is one light, until it is said that there are more.
                        if let Some(other) = style.looks.iter().find(|l| l.kind.has_direction()) {
                            look.angle = other.angle;
                        }
                        // Among those of its kind the new one is on top.
                        let to = style.looks.iter().position(|l| l.kind == kind).unwrap_or(style.looks.len());
                        style.looks.insert(to, look);
                        *at = to;
                        ui.close();
                    }
                }
            });
        });
        if ui.add_enabled(!style.looks.is_empty(), egui::Button::new("Del")).on_hover_text("Delete the picked effect").clicked() {
            style.looks.remove(*at);
            *at = (*at).min(style.looks.len().saturating_sub(1));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.checkbox(&mut style.on, "Shown").on_hover_text("Show the layer with its effects, or without");
        });
    });
    for (i, look) in style.looks.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.checkbox(&mut look.on, "");
            if ui.add(egui::Button::selectable(i == *at, look.kind.name()).min_size(vec2(130.0, 0.0))).clicked() {
                *at = i;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| colour(ui, &mut look.colour));
        });
    }
}

fn colour(ui: &mut egui::Ui, c: &mut Rgba) {
    let before = c.to_rgb8();
    let mut rgb = before;
    ui.color_edit_button_srgb(&mut rgb);
    if rgb != before {
        *c = Rgba::from_u8(rgb[0], rgb[1], rgb[2]);
    }
}

fn controls(ui: &mut egui::Ui, look: &mut Look) {
    ui.horizontal(|ui| {
        blend_combo(ui, "effect-blend", &mut look.blend);
        if look.kind == LookKind::Outline {
            for place in Place::ALL {
                ui.selectable_value(&mut look.place, place, place.name());
            }
        }
    });
    percent(ui, &mut look.opacity, "Opacity");
    if look.kind.has_size() {
        let (name, hint) = match look.kind {
            LookKind::Outline => ("Width", "How wide the line is"),
            _ => ("Size", "How softly it fades, and how far it goes"),
        };
        ui.add(Slider::new(&mut look.size, 0.0..=LARGEST).logarithmic(true).max_decimals(1).suffix(" px").text(name)).on_hover_text(hint);
    }
    if look.kind.has_spread() {
        percent(ui, &mut look.spread, "Solid").on_hover_text("How much of its size is solid before it fades");
    }
    if look.kind.has_direction() {
        ui.add(Slider::new(&mut look.distance, 0.0..=FURTHEST).logarithmic(true).max_decimals(0).suffix(" px").text("Distance"))
            .on_hover_text("How far the layer is above what the shadow falls on");
        ui.add(Slider::new(&mut look.angle, -180.0..=180.0).max_decimals(0).suffix("°").text("Light from"))
            .on_hover_text("0° is the right, 90° above");
    }
}
