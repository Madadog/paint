//! Reference images: pictures to look at while painting, each in a small
//! window that stays in front of the images being worked on.

use super::{App, dialogs};
use crate::color::Rgba;
use crate::composite::flatten_to_layer;
use crate::document::Document;
use crate::io;
use crate::tiles::TileLayer;
use eframe::egui::{self, Color32, Rect, Sense, Vec2, pos2, vec2};
use std::path::PathBuf;

/// The longest side a picture is kept at: it is there to be looked at, and
/// graphics cards have their limits.
const LARGEST: u32 = 4096;

pub struct Reference {
    id: u64,
    name: String,
    /// The file it came from, to open it again next time.
    path: Option<PathBuf>,
    texture: egui::TextureHandle,
    /// The picture in sRGB, to pick colours from.
    pixels: image::RgbaImage,
    /// Points on the screen to a pixel, and the pixel in the middle of the
    /// window. No scale fits the picture to the window.
    scale: Option<f32>,
    centre: Vec2,
    mirror: bool,
    grey: bool,
}

impl Reference {
    pub(super) fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn layer(&self) -> TileLayer {
        TileLayer::from_rgba8(self.pixels.width() as i32, self.pixels.height() as i32, &self.pixels)
    }
}

impl App {
    fn add_reference(&mut self, ctx: &egui::Context, doc: &Document, path: Option<PathBuf>) {
        let mut flat = flatten_to_layer(doc.source());
        if let Some(convert) = doc.state.space.to_srgb() {
            flat = convert.layer(&flat);
        }
        let (w, h) = (flat.width() as u32, flat.height() as u32);
        let Some(mut pixels) = image::RgbaImage::from_raw(w, h, flat.to_rgba8()) else { return };
        if w.max(h) > LARGEST {
            let k = LARGEST as f64 / w.max(h) as f64;
            let side = |n: u32| ((n as f64 * k) as u32).max(1);
            pixels = image::imageops::thumbnail(&pixels, side(w), side(h));
        }
        let id = self.fresh_id();
        let texture = ctx.load_texture(format!("reference-{id}"), picture(&pixels, false), egui::TextureOptions::LINEAR);
        let centre = vec2(pixels.width() as f32, pixels.height() as f32) * 0.5;
        let name = doc.name.clone();
        self.references.push(Reference { id, name, path, texture, pixels, scale: None, centre, mirror: false, grey: false });
    }

    /// Open files as reference images. What cannot be read is told of, or
    /// with `quiet`, as at start-up, passed over.
    pub(super) fn open_references(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>, quiet: bool) {
        for path in paths {
            match io::load(&path, 0) {
                Ok(doc) => self.add_reference(ctx, &doc, Some(path)),
                Err(e) if quiet => log::info!("the reference image {} cannot be opened: {e}", path.display()),
                Err(e) => self.dialogs.error = Some(format!("Could not open {}:\n{e}", path.display())),
            }
        }
    }

    /// The files to open again next time.
    pub(super) fn reference_files(&self) -> Vec<PathBuf> {
        self.references.iter().filter_map(|r| r.path.clone()).collect()
    }

    pub(super) fn reference_menu(&mut self, ui: &mut egui::Ui) {
        use super::panels::item;
        ui.menu_button("Reference Images", |ui| {
            if item(ui, true, "Open…", "") {
                self.ask_file(&ui.ctx().clone(), dialogs::PathPurpose::Reference);
            }
            if item(ui, self.active_doc_index().is_some(), "Keep a Copy of This Image in View", "")
                && let Some(di) = self.active_doc_index()
            {
                let copy = self.docs[di].doc.snapshot();
                self.add_reference(&ui.ctx().clone(), &copy, None);
            }
            if item(ui, !self.references.is_empty(), "Close All", "") {
                self.references.clear();
            }
        });
    }

    pub(super) fn reference_windows(&mut self, ctx: &egui::Context) {
        let mut references = std::mem::take(&mut self.references);
        let mut picked = None;
        references.retain_mut(|r| {
            let mut open = true;
            let size = vec2(r.pixels.width() as f32, r.pixels.height() as f32);
            let first = size * (280.0 / size.max_elem()) + vec2(0.0, 30.0);
            let offset = (r.id % 8) as f32 * 24.0;
            egui::Window::new(&r.name)
                .id(egui::Id::unique(("specks-reference", r.id)))
                .order(dialogs::ABOVE_IMAGES)
                .open(&mut open)
                .collapsible(true)
                .resizable(true)
                .default_size(first.max(vec2(180.0, 120.0)))
                .min_size(vec2(120.0, 90.0))
                .default_pos(pos2(self.mdi_rect.right() - 320.0 - offset, self.mdi_rect.top() + 16.0 + offset))
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if ui.selectable_label(r.scale.is_none(), "Fit").clicked() {
                            r.scale = None;
                        }
                        ui.toggle_value(&mut r.mirror, "Mirror");
                        if ui.toggle_value(&mut r.grey, "Grey").on_hover_text("Show only how light each colour is").changed() {
                            r.texture.set(picture(&r.pixels, r.grey), egui::TextureOptions::LINEAR);
                        }
                    });
                    let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
                    let response =
                        response.on_hover_text("Click to take a colour. The wheel zooms, dragging moves the picture. Double-click to fit.");
                    if let Some(c) = r.canvas(ui, rect, &response) {
                        picked = Some(c);
                    }
                });
            open
        });
        self.references = references;
        if let Some(c) = picked {
            self.set_fg(c);
        }
    }
}

impl Reference {
    /// Draw the picture and do what the pointer asks. Gives a colour that
    /// was clicked on.
    fn canvas(&mut self, ui: &egui::Ui, rect: Rect, response: &egui::Response) -> Option<Rgba> {
        let size = vec2(self.pixels.width() as f32, self.pixels.height() as f32);
        let fit = (rect.width() / size.x).min(rect.height() / size.y).max(1e-3);
        if response.double_clicked() {
            self.scale = None;
        }
        let flip = if self.mirror { -1.0 } else { 1.0 };
        if response.dragged() {
            let k = *self.scale.get_or_insert(fit);
            let by = response.drag_delta() / k;
            self.centre -= vec2(by.x * flip, by.y);
        }
        if let Some(at) = response.hover_pos() {
            let (wheel, pinch) = ui.input(|i| (i.smooth_scroll_delta().y, i.zoom_delta()));
            let by = pinch * (wheel / 200.0).exp();
            if (by - 1.0).abs() > 1e-4 {
                let k = self.scale.unwrap_or(fit);
                let new = (k * by).clamp(fit.min(1.0) * 0.5, 32.0);
                // What is under the pointer stays there.
                let off = at - rect.center();
                let off = vec2(off.x * flip, off.y);
                self.centre += off / k - off / new;
                self.scale = Some(new);
            }
        }
        if self.scale.is_none() {
            self.centre = size * 0.5;
        }
        self.centre = self.centre.clamp(Vec2::ZERO, size);
        let k = self.scale.unwrap_or(fit);
        let corner = |p: Vec2| {
            let off = (p - self.centre) * k;
            rect.center() + vec2(off.x * flip, off.y)
        };
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, Color32::from_gray(40));
        let (a, b) = (corner(Vec2::ZERO), corner(size));
        // Mirrored, the corners trade places and the picture with them.
        let (u0, u1) = if self.mirror { (1.0, 0.0) } else { (0.0, 1.0) };
        let uv = Rect::from_min_max(pos2(u0, 0.0), pos2(u1, 1.0));
        painter.image(self.texture.id(), Rect::from_two_pos(a, b), uv, Color32::WHITE);
        let at = response.interact_pointer_pos().filter(|_| response.clicked())?;
        let off = (at - rect.center()) / k;
        let p = self.centre + vec2(off.x * flip, off.y);
        if p.x < 0.0 || p.y < 0.0 || p.x >= size.x || p.y >= size.y {
            return None;
        }
        let [r, g, b, a] = self.pixels.get_pixel(p.x as u32, p.y as u32).0;
        (a > 0).then(|| Rgba::rgb(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0))
    }
}

fn picture(pixels: &image::RgbaImage, grey: bool) -> egui::ColorImage {
    let size = [pixels.width() as usize, pixels.height() as usize];
    if !grey {
        return egui::ColorImage::from_rgba_unmultiplied(size, pixels.as_raw());
    }
    let mut flat = pixels.clone();
    for p in flat.pixels_mut() {
        let [r, g, b, _] = p.0;
        let y = (0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32 + 0.5) as u8;
        (p.0[0], p.0[1], p.0[2]) = (y, y, y);
    }
    egui::ColorImage::from_rgba_unmultiplied(size, flat.as_raw())
}
