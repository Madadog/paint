//! The dialog that writes a flattened copy, showing what becomes of it.

use super::dialogs::{ExportKind, confirm_row};
use super::{App, Cmd};
use crate::colorspace::ColorSpace;
use crate::composite::flatten_to_layer;
use crate::copy::{self, Copy, CopySettings, Format};
use crate::pixel::Reduce;
use crate::routine::Size;
use crate::tiles::TileLayer;
use eframe::egui::{self, Color32, DragValue, Rect, RichText, Sense, Slider, Vec2, pos2, vec2};
use std::sync::Arc;
use std::thread::JoinHandle;

/// How much of the copy is seen at once.
const PANE: Vec2 = vec2(560.0, 420.0);

pub struct CopyDialog {
    flat: Arc<TileLayer>,
    space: ColorSpace,
    ppi: Option<f32>,
    what: CopySettings,
    work: Option<(CopySettings, JoinHandle<Result<Copy, String>>)>,
    /// What was last made, and by which settings.
    made: Option<(CopySettings, Result<Shown, String>)>,
    /// The part in view, from the middle of the copy.
    at: Vec2,
    /// Show it as it was before the format had its way with it.
    before: bool,
}

struct Shown {
    copy: Copy,
    look: egui::TextureHandle,
    before: Option<egui::TextureHandle>,
}

impl App {
    pub(super) fn open_copy(&mut self) {
        let Some(d) = self.active_doc() else { return };
        let mut what = self.copy_choice.clone();
        // The very sides of the last image seldom fit this one.
        if let Size::Exactly(..) = what.size {
            what.size = Size::Percent(100.0);
        }
        let dialog = CopyDialog {
            flat: Arc::new(flatten_to_layer(d.source())),
            space: d.state.space.clone(),
            ppi: d.state.ppi,
            what,
            work: None,
            made: None,
            at: Vec2::ZERO,
            before: false,
        };
        self.dialogs.copy = Some(dialog);
    }

    pub(super) fn copy_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialogs.copy.take() else { return };
        if self.pending_close.is_some() {
            return;
        }
        if let Some((what, work)) = d.work.take_if(|(_, w)| w.is_finished()) {
            let made = work.join().unwrap_or_else(|_| Err("it could not be made".to_owned()));
            let shown = made.map(|copy| {
                let load = |name: &str, pixels: &[u8]| {
                    let image = egui::ColorImage::from_rgba_unmultiplied(copy.size, pixels);
                    let fine = egui::TextureOptions { magnification: egui::TextureFilter::Nearest, ..Default::default() };
                    ctx.load_texture(name, image, fine)
                };
                let most = ctx.input(|i| i.max_texture_side);
                let fits = copy.size.iter().all(|s| *s <= most);
                let (look, before) = if fits {
                    (load("copy", &copy.look), copy.before.as_ref().map(|b| load("copy-before", b)))
                } else {
                    (ctx.load_texture("copy", egui::ColorImage::filled([1, 1], Color32::GRAY), Default::default()), None)
                };
                Shown { copy, look, before }
            });
            d.made = Some((what, shown));
        }
        let stale = d.made.as_ref().is_none_or(|(what, _)| *what != d.what);
        if stale && d.work.is_none() {
            let (flat, space, what) = (d.flat.clone(), d.space.clone(), d.what.clone());
            let again = ctx.clone();
            let work = std::thread::spawn(move || {
                let made = copy::make(&flat, &space, &what);
                again.request_repaint();
                made
            });
            d.work = Some((d.what.clone(), work));
        }
        if d.work.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        let mut result = None;
        egui::Modal::new(egui::Id::unique("specks-copy")).show(ctx, |ui| {
            ui.set_width(PANE.x + 280.0);
            ui.heading("Export a Copy");
            ui.label(
                RichText::new(
                    "Writes the flattened image in a size and a format to send or to put on a page. The image itself stays as it is.",
                )
                .weak(),
            );
            ui.add_space(6.0);
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| d.pane(ui));
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.set_width(250.0);
                    d.fields(ui);
                });
            });
            let ready = !stale && matches!(d.made, Some((_, Ok(_))));
            result = confirm_row(ui, "Export…").filter(|go| ready || !go);
        });
        match result {
            Some(go) => {
                self.copy_choice = d.what.clone();
                if let (true, Some((_, Ok(made)))) = (go, d.made) {
                    // It is as large on paper as the image, with other pixels.
                    let ppi = d.ppi.map(|v| v * made.copy.size[0] as f32 / d.flat.width() as f32);
                    let bytes = made.copy.bytes;
                    self.copy_bytes = Arc::new(match ppi.filter(|v| *v >= 10.0) {
                        Some(ppi) => crate::paper::stamp(bytes, ppi),
                        None => bytes,
                    });
                    self.cmds.push(Cmd::Export(ExportKind::Copy(d.what.format)));
                }
            }
            None => self.dialogs.copy = Some(d),
        }
    }
}

impl App {
    /// What to ask before each layer goes to a file of its own.
    pub(super) fn apart_dialog(&mut self, ctx: &egui::Context) {
        if !self.dialogs.apart || self.pending_close.is_some() {
            return;
        }
        let what = &mut self.dialogs.layers;
        let mut result = None;
        egui::Modal::new(egui::Id::unique("specks-apart")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.heading("Export Each Layer");
            ui.label(RichText::new("Writes a PNG of every layer, with its opacity, mask, filters and effects.").weak());
            ui.add_space(6.0);
            ui.checkbox(&mut what.groups, "Groups as one picture");
            ui.checkbox(&mut what.trimmed, "Cut each down to what is painted")
                .on_hover_text("Otherwise all are as large as the image, and lie where they did when put on one another");
            ui.checkbox(&mut what.hidden, "Hidden layers too");
            result = confirm_row(ui, "Export…");
        });
        if let Some(go) = result {
            self.dialogs.apart = false;
            if go {
                self.cmds.push(Cmd::Export(ExportKind::Layers(self.dialogs.layers)));
            }
        }
    }
}

impl CopyDialog {
    fn pane(&mut self, ui: &mut egui::Ui) {
        let (rect, response) = ui.allocate_exact_size(PANE, Sense::drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, Color32::from_gray(40));
        let Some((_, made)) = &self.made else {
            return;
        };
        let shown = match made {
            Ok(shown) => shown,
            Err(e) => {
                ui.label(format!("It cannot be made: {e}"));
                return;
            }
        };
        // One pixel of the copy to one of the screen.
        let ppp = ui.ctx().pixels_per_point();
        let size = vec2(shown.copy.size[0] as f32, shown.copy.size[1] as f32) / ppp;
        let room = ((size - rect.size()) / 2.0).max(Vec2::ZERO);
        self.at = (self.at - response.drag_delta()).clamp(-room, room);
        let min = rect.center() - size / 2.0 - self.at;
        let place = Rect::from_min_size(pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp), size);
        // A chequered ground where it is clear.
        let seen = place.intersect(rect);
        if seen.is_positive() && shown.copy.look.chunks_exact(4).any(|p| p[3] < 255) {
            painter.rect_filled(seen, 0.0, Color32::from_gray(150));
            let side = 8.0;
            for j in 0..=(seen.height() / side) as i32 {
                for i in (0..=(seen.width() / side) as i32).filter(|i| (i + j) % 2 == 0) {
                    let cell = Rect::from_min_size(seen.min + vec2(i as f32, j as f32) * side, Vec2::splat(side));
                    painter.rect_filled(cell.intersect(seen), 0.0, Color32::from_gray(190));
                }
            }
        }
        let look = shown.before.as_ref().filter(|_| self.before).unwrap_or(&shown.look);
        painter.image(look.id(), place, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        ui.horizontal(|ui| {
            let [w, h] = shown.copy.size;
            ui.label(RichText::new(bytes(shown.copy.bytes.len())).strong());
            ui.weak(format!("{w} × {h} px"));
            if self.what.format == Format::Jpeg && shown.copy.quality < self.what.quality {
                ui.weak(format!("quality {}", shown.copy.quality));
            }
            if self.work.is_some() {
                ui.spinner();
            }
        });
        let over = self.what.most.filter(|most| self.what.format == Format::Jpeg && shown.copy.bytes.len() > *most as usize * 1000);
        if let Some(most) = over {
            ui.label(RichText::new(format!("No quality brings it under {most} kB: make it smaller")).color(ui.visuals().warn_fg_color));
        }
        if shown.before.is_some() {
            ui.checkbox(&mut self.before, "As it was").on_hover_text("Before the format had its way with it, to compare");
        }
    }

    fn fields(&mut self, ui: &mut egui::Ui) {
        let what = &mut self.what;
        ui.spacing_mut().slider_width = 130.0;
        for format in Format::ALL {
            ui.radio_value(&mut what.format, format, format.name()).on_hover_text(format.hint());
        }
        ui.label(RichText::new(what.format.hint()).weak().small());
        ui.add_space(6.0);
        match what.format {
            Format::Jpeg => {
                ui.add(Slider::new(&mut what.quality, 1..=100).text("Quality"));
                ui.horizontal(|ui| {
                    let mut on = what.most.is_some();
                    ui.checkbox(&mut on, "No more than").on_hover_text("With the best quality that gives");
                    let mut most = what.most.unwrap_or(500);
                    ui.add_enabled(on, DragValue::new(&mut most).range(5..=100_000).suffix(" kB"));
                    what.most = on.then_some(most);
                });
                ui.checkbox(&mut what.full_colour, "Sharp colour edges").on_hover_text(
                    "For red lettering and the like. Otherwise colour is kept at half the size, which is rarely seen and saves much",
                );
                ui.horizontal(|ui| {
                    ui.color_edit_button_srgb(&mut what.behind);
                    ui.label("Behind what is clear");
                });
            }
            Format::FewColours => {
                ui.add(Slider::new(&mut what.colours, 2..=255).logarithmic(true).text("Colours"));
                ui.label("Dithering");
                ui.horizontal(|ui| {
                    for how in Reduce::ALL {
                        ui.selectable_value(&mut what.dither, how, how.name());
                    }
                });
            }
            Format::Png | Format::WebP => {}
        }
        ui.add_space(6.0);
        super::steps::size_settings(ui, &mut what.size, &mut what.filter);
        if !self.space.is_srgb() && what.format != Format::FewColours {
            ui.add_space(6.0);
            ui.checkbox(&mut what.srgb, "In sRGB").on_hover_text("Every program shows it rightly. Otherwise the profile goes along");
        }
    }
}

/// A file's size, as people read it.
fn bytes(n: usize) -> String {
    match n {
        0..1000 => format!("{n} bytes"),
        1000..100_000 => format!("{:.1} kB", n as f64 / 1e3),
        100_000..1_000_000 => format!("{:.0} kB", n as f64 / 1e3),
        _ => format!("{:.2} MB", n as f64 / 1e6),
    }
}
