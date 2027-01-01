//! Recording how images are painted, and the window to show and save that.

use super::dialogs::{ABOVE_IMAGES, ExportKind};
use super::{App, Cmd};
use crate::app::canvas::Drag;
use crate::tiles::IRect;
use crate::timelapse::{Cut, EVERY, Player, Recording, SIZES, Shot};
use eframe::egui::{self, Color32, ColorImage, RichText, TextureHandle, TextureOptions, vec2};
use std::sync::Arc;
use std::time::Duration;

pub const RED: Color32 = Color32::from_rgb(225, 75, 65);

/// The window, and what it was last set to.
pub struct TimelapseWindow {
    pub open: bool,
    /// Keep to so many seconds.
    short: bool,
    seconds: u32,
    player: Option<Player>,
    /// The picture that is showing, and which recording it is of.
    screen: Option<(u64, TextureHandle)>,
    /// Asked to delete the recording, and not yet sure.
    deleting: bool,
}

impl Default for TimelapseWindow {
    fn default() -> Self {
        Self { open: false, short: true, seconds: 30, player: None, screen: None, deleting: false }
    }
}

impl App {
    /// Have pictures taken of the images that are being recorded, and put
    /// those that have been where they belong.
    pub(super) fn film(&mut self, ctx: &egui::Context) {
        while let Some((doc, id, packed)) = self.recorder.taken() {
            let Some(di) = self.doc_index(doc) else { continue };
            if let (Some(packed), Some(recording)) = (packed, &mut self.docs[di].doc.recording)
                && recording.id == id
            {
                Arc::make_mut(recording).film.frames.push(packed);
            }
        }
        for entry in &mut self.docs {
            let d = &entry.doc;
            let Some(recording) = d.recording.as_ref().filter(|r| r.on) else { continue };
            // An animation that plays is not being painted.
            if entry.unfilmed.is_empty() || self.recorder.is_busy(d.id) || self.playing.as_ref().is_some_and(|p| p.doc == d.id) {
                continue;
            }
            let wait = entry.filmed_at + EVERY - self.now;
            if wait > 0.0 {
                ctx.request_repaint_after(Duration::from_secs_f64(wait));
                continue;
            }
            // Strokes are seen as they are drawn. What is still being tried
            // out is not, until it is settled.
            let stroke = match &self.drag {
                Drag::None | Drag::Pan { .. } | Drag::Rotate { .. } | Drag::Zoom { .. } | Drag::Pick { .. } => None,
                Drag::Stroke(_) => d.overlay.clone(),
                _ => continue,
            };
            let rect = std::mem::replace(&mut entry.unfilmed, IRect::EMPTY);
            entry.filmed_at = self.now;
            let size = (recording.film.w, recording.film.h);
            self.recorder.take(Shot { doc: d.id, id: recording.id, size, state: d.state.clone(), stroke, rect });
        }
    }

    pub(super) fn timelapse_window(&mut self, ctx: &egui::Context) {
        let mut window = std::mem::take(&mut self.dialogs.timelapse);
        if window.open {
            let mut open = true;
            let at = self.mdi_rect.left_top() + vec2(40.0, 40.0);
            let frame = egui::Window::new("Time-lapse").order(ABOVE_IMAGES).open(&mut open).resizable(false).collapsible(false);
            frame.default_pos(at).default_width(340.0).show(ctx, |ui| {
                ui.set_width(340.0);
                self.timelapse(ui, &mut window);
            });
            window.open = open;
            if !open {
                (window.player, window.screen, window.deleting) = (None, None, false);
            }
        }
        self.dialogs.timelapse = window;
    }

    fn timelapse(&mut self, ui: &mut egui::Ui, window: &mut TimelapseWindow) {
        let Some(di) = self.active_doc_index() else {
            ui.weak("No image is open.");
            return;
        };
        let d = &mut self.docs[di].doc;
        let count = d.recording.as_ref().map_or(0, |r| r.film.frames.len());
        let mut on = d.recording.as_ref().is_some_and(|r| r.on);
        ui.horizontal(|ui| {
            let hint = "Takes a small picture of the image whenever it has changed, twice a second at most. Kept in its .ora file.";
            if ui.checkbox(&mut on, "Record this image").on_hover_text(hint).changed() {
                let (w, h) = (d.width(), d.height());
                match &mut d.recording {
                    Some(recording) => Arc::make_mut(recording).on = on,
                    none => *none = Some(Arc::new(Recording::new(w, h, self.film_side))),
                }
                // Something may have been missed while it was off.
                d.damage_all();
            }
            if on {
                ui.label(RichText::new("⏺").color(RED));
            }
        });
        ui.checkbox(&mut self.record_new, "Record new images");
        ui.add_enabled_ui(count == 0, |ui| {
            ui.horizontal(|ui| {
                let side = self.film_side;
                let name =
                    |side: i32| SIZES.iter().find(|s| s.0 == side).map_or_else(|| format!("{side} px"), |s| format!("{} ({side} px)", s.1));
                let response = egui::ComboBox::from_id_salt("timelapse-size").selected_text(name(side)).show_ui(ui, |ui| {
                    for (side, _) in SIZES {
                        ui.selectable_value(&mut self.film_side, side, name(side));
                    }
                });
                response.response.on_disabled_hover_text("A recording keeps the size it was begun with");
                ui.label("Size");
                if self.film_side != side
                    && let Some(recording) = d.recording.as_mut().filter(|_| count == 0)
                {
                    let on = recording.on;
                    *recording = Arc::new(Recording { on, ..Recording::new(d.state.width, d.state.height, self.film_side) });
                    d.damage_all();
                }
            });
        });
        ui.separator();
        let Some(recording) = d.recording.clone().filter(|_| count > 0) else {
            ui.weak("Nothing has been recorded yet.");
            return;
        };

        let cut = Cut { gif: false, seconds: window.short.then_some(window.seconds) };
        show(ui, window, &recording, cut, self.now);
        ui.horizontal(|ui| {
            let playing = window.player.is_some();
            if ui.button(if playing { "Stop" } else { "Play" }).clicked() {
                window.player = (!playing).then(|| Player::new(&recording, self.now));
            }
            let size = recording.film.bytes() as f64 / (1024.0 * 1024.0);
            ui.weak(format!("{count} pictures, {size:.1} MB"));
        });
        ui.add_space(4.0);
        let whole = Cut { gif: false, seconds: None };
        let length = |cut: Cut| {
            let seconds = cut.lasts(count).round() as u32;
            format!("{}:{:02}", seconds / 60, seconds % 60)
        };
        ui.radio_value(&mut window.short, false, format!("All of it: {}", length(whole)));
        ui.horizontal(|ui| {
            ui.radio_value(&mut window.short, true, "No longer than");
            if ui.add(egui::DragValue::new(&mut window.seconds).range(1..=600).suffix(" s")).changed() {
                window.short = true;
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            for (gif, text, hint) in [
                (false, "Save as WebM…", "Video that browsers and most players show"),
                (true, "Save as GIF…", "Goes anywhere, but is smaller, coarser and takes more room"),
            ] {
                if ui.button(text).on_hover_text(hint).clicked() {
                    self.cmds.push(Cmd::Export(ExportKind::Timelapse(Cut { gif, ..cut })));
                }
            }
            if !window.deleting && ui.button("Delete…").clicked() {
                window.deleting = true;
            }
        });
        if window.deleting {
            ui.horizontal(|ui| {
                ui.label("Delete the recording for good?");
                if ui.button("Delete").clicked() {
                    d.recording = on.then(|| Arc::new(Recording::new(d.state.width, d.state.height, self.film_side)));
                    d.damage_all();
                    d.mark_unsaved();
                    (window.player, window.screen, window.deleting) = (None, None, false);
                }
                if ui.button("Keep").clicked() {
                    window.deleting = false;
                }
            });
        }
    }
}

/// The picture of the film that is to be seen now.
fn show(ui: &mut egui::Ui, window: &mut TimelapseWindow, recording: &Recording, cut: Cut, now: f64) {
    let Some(player) = &mut window.player else {
        window.screen = None;
        return;
    };
    let (w, h) = (recording.film.w as usize, recording.film.h as usize);
    match player.show(recording, cut, now) {
        None => window.player = None,
        Some(picture) => {
            if let Some(rgb) = picture {
                let image = ColorImage::from_rgb([w, h], rgb.as_flattened());
                match &mut window.screen {
                    Some((id, texture)) if *id == recording.id => texture.set(image, TextureOptions::LINEAR),
                    screen => *screen = Some((recording.id, ui.ctx().load_texture("timelapse", image, TextureOptions::LINEAR))),
                }
            }
            ui.ctx().request_repaint();
        }
    }
    if let Some((_, texture)) = &window.screen {
        let scale = (ui.available_width() / w as f32).min(260.0 / h as f32);
        ui.vertical_centered(|ui| ui.image((texture.id(), vec2(w as f32, h as f32) * scale)));
    }
}
