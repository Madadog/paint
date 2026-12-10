//! Dialogs: new image, image and canvas size, colour space, unsaved
//! changes, tablet settings, help.

use super::App;
use crate::color::Rgba;
use crate::colorspace::{ColorSpace, Standard};
use crate::document::{DocId, Layer};
use crate::filters::{self, Effect};
use crate::keymap::{self, Action};
use crate::resample::Filter;
use crate::selection::Reshape;
use crate::tablet::PenButtonAction;
use crate::tiles::TileLayer;
use eframe::egui::{self, Color32, Key, RichText, Sense, Slider, pos2, vec2};
use std::path::PathBuf;

const MAX_SIDE: i32 = 16384;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Background {
    White,
    Transparent,
    ToolColor,
    Black,
}

pub struct NewImage {
    width: i32,
    height: i32,
    background: Background,
    space: Standard,
}

impl Default for NewImage {
    fn default() -> Self {
        Self { width: 1920, height: 1080, background: Background::White, space: Standard::Srgb }
    }
}

/// Changing an image's colour space.
pub struct SpaceDialog {
    doc: DocId,
    /// The standard space to move to, unless a profile from a file is chosen.
    standard: Standard,
    /// A space read from an ICC profile file, and whether it is the choice.
    loaded: Option<ColorSpace>,
    use_loaded: bool,
    file: String,
    message: String,
    /// Change the numbers to keep the look, rather than the other way round.
    convert: bool,
}

impl SpaceDialog {
    pub fn new(doc: DocId, current: &ColorSpace) -> Self {
        // Offer the likeliest move: out of sRGB to Display P3, else back to sRGB.
        let standard = if current.is_srgb() { Standard::DisplayP3 } else { Standard::Srgb };
        Self { doc, standard, loaded: None, use_loaded: false, file: String::new(), message: String::new(), convert: true }
    }

    /// Read an ICC profile file and make it the choice.
    pub fn load(&mut self, path: &std::path::Path) {
        self.file = path.display().to_string();
        let read = std::fs::read(path).map_err(|e| e.to_string()).and_then(|bytes| ColorSpace::from_icc(&bytes));
        match read {
            Ok(space) => {
                self.message = format!("Read “{}”.", space.name());
                self.loaded = Some(space);
                self.use_loaded = true;
            }
            Err(e) => {
                self.message = format!("That file cannot be used: {e}.");
                self.loaded = None;
                self.use_loaded = false;
            }
        }
    }

    fn target(&self) -> ColorSpace {
        match &self.loaded {
            Some(space) if self.use_loaded => space.clone(),
            _ => ColorSpace::standard(self.standard),
        }
    }
}

pub struct CanvasSize {
    doc: DocId,
    width: i32,
    height: i32,
    old: (i32, i32),
    /// Which part of the old image stays put: 0 = start, 1 = middle, 2 = end.
    anchor: (i32, i32),
}

impl CanvasSize {
    pub fn new(doc: DocId, w: i32, h: i32) -> Self {
        Self { doc, width: w, height: h, old: (w, h), anchor: (1, 1) }
    }
}

/// Scaling the whole image.
pub struct ScaleImage {
    doc: DocId,
    width: i32,
    height: i32,
    old: (i32, i32),
    /// Width and height change together.
    linked: bool,
}

impl ScaleImage {
    pub fn new(doc: DocId, w: i32, h: i32) -> Self {
        Self { doc, width: w, height: h, old: (w, h), linked: true }
    }

    /// Both sides at `factor` times the old size, as near as the limits allow.
    fn set_factor(&mut self, factor: f64) {
        let (w, h) = (self.old.0 as f64, self.old.1 as f64);
        let factor = factor.min(MAX_SIDE as f64 / w.max(h)).max(1.0 / w.min(h));
        self.width = ((w * factor).round() as i32).clamp(1, MAX_SIDE);
        self.height = ((h * factor).round() as i32).clamp(1, MAX_SIDE);
    }
}

/// The ways the Select menu can change the selection's outline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReshapeKind {
    Grow,
    Shrink,
    Feather,
    Border,
}

/// Asking by how much to change the selection's outline.
pub struct ReshapeDialog {
    pub doc: DocId,
    pub kind: ReshapeKind,
}

/// The amounts last used for each kind of change, in pixels.
pub struct ReshapeAmounts {
    grow: i32,
    shrink: i32,
    feather: f32,
    border: i32,
    from_edges: bool,
}

impl Default for ReshapeAmounts {
    fn default() -> Self {
        Self { grow: 4, shrink: 4, feather: 8.0, border: 4, from_edges: false }
    }
}

/// An adjustment or filter being set up, with the image showing what it
/// would do.
pub struct EffectDialog {
    doc: DocId,
    /// The layer's id.
    layer: u64,
    effect: Effect,
    /// The layer as it was, which is what cancelling goes back to.
    original: TileLayer,
    /// Whether the layer's transparency is locked.
    lock: bool,
    /// The effect the layer shows at the moment, if any.
    shown: Option<Effect>,
    preview: bool,
    /// How long working it out took last time, in seconds.
    cost: f64,
    /// How much of the layer is at each brightness, for Levels.
    histogram: Option<Vec<f32>>,
}

impl EffectDialog {
    pub fn new(doc: DocId, layer: &Layer, effect: Effect) -> Self {
        let histogram = matches!(effect, Effect::Levels { .. }).then(|| filters::histogram(&layer.pixels));
        Self {
            doc,
            layer: layer.id,
            effect,
            original: layer.pixels.clone(),
            lock: layer.alpha_lock,
            shown: None,
            preview: true,
            cost: 0.0,
            histogram,
        }
    }
}

/// A slider from −100% to 100%.
fn swing(ui: &mut egui::Ui, value: &mut f32, label: &str) {
    ui.add(
        Slider::new(value, -1.0..=1.0)
            .text(label)
            .custom_formatter(|v, _| format!("{:+.0}", v * 100.0))
            .custom_parser(|s| s.trim().trim_end_matches('%').parse::<f64>().ok().map(|v| v / 100.0)),
    );
}

/// A slider over a channel's range, shown as 0 to 255.
fn level(ui: &mut egui::Ui, value: &mut f32, label: &str) {
    ui.add(
        Slider::new(value, 0.0..=1.0)
            .text(label)
            .custom_formatter(|v, _| format!("{:.0}", v * 255.0))
            .custom_parser(|s| s.trim().parse::<f64>().ok().map(|v| v / 255.0)),
    );
}

/// The sliders for an effect.
fn effect_controls(ui: &mut egui::Ui, effect: &mut Effect, histogram: Option<&[f32]>) {
    ui.spacing_mut().slider_width = 150.0;
    match effect {
        Effect::BrightnessContrast { brightness, contrast } => {
            swing(ui, brightness, "Brightness");
            swing(ui, contrast, "Contrast");
        }
        Effect::HueSaturation { hue, saturation, lightness } => {
            ui.add(Slider::new(hue, -180.0..=180.0).text("Hue").suffix("°").max_decimals(0));
            swing(ui, saturation, "Saturation");
            swing(ui, lightness, "Lightness");
        }
        Effect::Levels { black, white, gamma, out_black, out_white } => {
            if let Some(bins) = histogram {
                let (rect, _) = ui.allocate_exact_size(vec2(256.0, 56.0), Sense::hover());
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 2.0, Color32::from_gray(18));
                for (i, bin) in bins.iter().enumerate() {
                    // The square root keeps the small bins visible beside a big one.
                    let x = rect.left() + i as f32 + 0.5;
                    let top = rect.bottom() - bin.sqrt() * rect.height();
                    painter.line_segment([pos2(x, rect.bottom()), pos2(x, top)], egui::Stroke::new(1.0, Color32::from_gray(170)));
                }
                for (at, colour) in [(*black, Color32::from_rgb(90, 160, 255)), (*white, Color32::from_rgb(255, 200, 90))] {
                    let x = rect.left() + at * 255.0 + 0.5;
                    painter.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], egui::Stroke::new(1.0, colour));
                }
            }
            level(ui, black, "Black point");
            level(ui, white, "White point");
            ui.add(Slider::new(gamma, 0.1..=10.0).logarithmic(true).text("Midtones").max_decimals(2));
            ui.add_space(4.0);
            level(ui, out_black, "Darkest out");
            level(ui, out_white, "Lightest out");
            // The two points cannot cross.
            *white = white.max(*black + 1.0 / 255.0).min(1.0);
            *black = black.min(*white - 1.0 / 255.0).max(0.0);
        }
        Effect::Posterize { levels } => {
            ui.add(Slider::new(levels, 2..=32).text("Levels"));
        }
        Effect::Threshold { level: at } => level(ui, at, "Level"),
        Effect::Blur { radius } => {
            ui.add(Slider::new(radius, 0.2..=250.0).logarithmic(true).text("Radius").suffix(" px").max_decimals(1));
        }
        Effect::Sharpen { amount, radius } => {
            ui.add(
                Slider::new(amount, 0.0..=4.0)
                    .text("Amount")
                    .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
                    .custom_parser(|s| s.trim().trim_end_matches('%').parse::<f64>().ok().map(|v| v / 100.0)),
            );
            ui.add(Slider::new(radius, 0.3..=30.0).logarithmic(true).text("Radius").suffix(" px").max_decimals(1));
        }
        Effect::Pixelate { size } => {
            ui.add(Slider::new(size, 2..=256).logarithmic(true).text("Square").suffix(" px"));
        }
        Effect::Noise { amount, coloured, seed } => {
            ui.add(
                Slider::new(amount, 0.0..=1.0)
                    .text("Amount")
                    .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
                    .custom_parser(|s| s.trim().trim_end_matches('%').parse::<f64>().ok().map(|v| v / 100.0)),
            );
            ui.horizontal(|ui| {
                ui.checkbox(coloured, "Coloured");
                if ui.button("Different grain").clicked() {
                    *seed = seed.wrapping_add(1);
                }
            });
        }
        Effect::Invert | Effect::Desaturate => {}
    }
}

/// What a file is being asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathPurpose {
    Open,
    Save(DocId),
    ImportPalette,
    ExportPalette,
}

impl PathPurpose {
    fn saves(self) -> bool {
        matches!(self, PathPurpose::Save(_) | PathPurpose::ExportPalette)
    }
}

/// A plain text box for a file name, for systems without a file dialog.
pub struct PathDialog {
    pub purpose: PathPurpose,
    pub text: String,
    pub focus: bool,
}

/// The shortcut editor's own state.
#[derive(Default)]
pub struct KeyEditor {
    /// The action waiting for a key press, and which of its keys the press
    /// replaces (`None` adds one).
    pub capture: Option<(Action, Option<usize>)>,
    /// What the last change did.
    pub message: String,
    filter: String,
}

enum KeyChange {
    Remove(Action, usize),
    Reset(Action),
    ResetAll,
}

#[derive(Default)]
pub struct Dialogs {
    pub new_image: Option<NewImage>,
    pub canvas_size: Option<CanvasSize>,
    pub scale_image: Option<ScaleImage>,
    pub color_space: Option<SpaceDialog>,
    pub reshape: Option<ReshapeDialog>,
    pub effect: Option<EffectDialog>,
    pub reshape_amounts: ReshapeAmounts,
    pub path: Option<PathDialog>,
    pub error: Option<String>,
    pub tablet: bool,
    pub shortcuts: bool,
    pub keys: KeyEditor,
    pub about: bool,
}

impl Dialogs {
    /// True while a dialog that takes over the keyboard is up.
    pub fn any_open(&self) -> bool {
        self.new_image.is_some()
            || self.canvas_size.is_some()
            || self.scale_image.is_some()
            || self.color_space.is_some()
            || self.reshape.is_some()
            || self.effect.is_some()
            || self.path.is_some()
            || self.error.is_some()
    }
}

fn size_fields(ui: &mut egui::Ui, width: &mut i32, height: &mut i32) {
    egui::Grid::new("size-fields").num_columns(2).show(ui, |ui| {
        ui.label("Width");
        ui.add(egui::DragValue::new(width).range(1..=MAX_SIDE).suffix(" px").speed(4.0));
        ui.end_row();
        ui.label("Height");
        ui.add(egui::DragValue::new(height).range(1..=MAX_SIDE).suffix(" px").speed(4.0));
        ui.end_row();
    });
}

/// OK / Cancel row. Returns `Some(true)` for OK, `Some(false)` for Cancel.
fn confirm_row(ui: &mut egui::Ui, ok: &str) -> Option<bool> {
    let mut out = None;
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.button(ok).clicked() {
            out = Some(true);
        }
        if ui.button("Cancel").clicked() {
            out = Some(false);
        }
    });
    // Enter confirms unless a text box is using it; Escape always cancels.
    // The keys are swallowed so they cannot also answer a dialog this one opens.
    let typing = ui.ctx().text_edit_focused();
    let none = egui::Modifiers::NONE;
    let (enter, escape) = ui.input_mut(|i| (!typing && i.consume_key(none, Key::Enter), i.consume_key(none, Key::Escape)));
    if escape {
        out = Some(false);
    } else if enter {
        out = Some(true);
    }
    out
}

impl App {
    pub(super) fn show_dialogs(&mut self, ctx: &egui::Context) {
        self.new_image_dialog(ctx);
        self.canvas_size_dialog(ctx);
        self.scale_image_dialog(ctx);
        self.color_space_dialog(ctx);
        self.reshape_dialog(ctx);
        self.effect_dialog(ctx);
        self.path_dialog(ctx);
        self.unsaved_dialog(ctx);
        self.error_dialog(ctx);
        self.tablet_window(ctx);
        self.shortcuts_window(ctx);
        self.about_window(ctx);
        self.paint_pen_cursor(ctx);
    }

    fn new_image_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialogs.new_image.take() else { return };
        let mut result = None;
        egui::Modal::new(egui::Id::unique("daub-new-image")).show(ctx, |ui| {
            ui.set_width(300.0);
            ui.heading("New Image");
            ui.add_space(6.0);
            size_fields(ui, &mut d.width, &mut d.height);
            ui.horizontal_wrapped(|ui| {
                for (label, w, h) in [
                    ("1280×720", 1280, 720),
                    ("1920×1080", 1920, 1080),
                    ("3840×2160", 3840, 2160),
                    ("1024²", 1024, 1024),
                    ("2048²", 2048, 2048),
                    ("4096²", 4096, 4096),
                    ("A4 300 dpi", 2480, 3508),
                ] {
                    if ui.small_button(label).clicked() {
                        (d.width, d.height) = (w, h);
                    }
                }
                if ui.small_button("Swap").on_hover_text("Swap width and height").clicked() {
                    std::mem::swap(&mut d.width, &mut d.height);
                }
            });
            ui.add_space(6.0);
            ui.label("Background");
            ui.horizontal_wrapped(|ui| {
                ui.radio_value(&mut d.background, Background::White, "White");
                ui.radio_value(&mut d.background, Background::Transparent, "Transparent");
                ui.radio_value(&mut d.background, Background::ToolColor, "Background colour");
                ui.radio_value(&mut d.background, Background::Black, "Black");
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Colour space");
                egui::ComboBox::from_id_salt("daub-new-space").selected_text(d.space.name()).show_ui(ui, |ui| {
                    for standard in Standard::ALL {
                        ui.selectable_value(&mut d.space, standard, standard.name()).on_hover_text(standard.description());
                    }
                });
            });
            if d.space != Standard::Srgb {
                ui.label(RichText::new(d.space.description()).weak().small());
            }
            result = confirm_row(ui, "Create");
        });
        match result {
            Some(true) => {
                let background = match d.background {
                    Background::White => Some(Rgba::WHITE),
                    Background::Transparent => None,
                    Background::ToolColor => Some(self.tools.bg),
                    Background::Black => Some(Rgba::BLACK),
                };
                self.new_document_in(d.width.clamp(1, MAX_SIDE), d.height.clamp(1, MAX_SIDE), background, ColorSpace::standard(d.space));
            }
            Some(false) => {}
            None => self.dialogs.new_image = Some(d),
        }
    }

    fn canvas_size_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialogs.canvas_size.take() else { return };
        let mut result = None;
        egui::Modal::new(egui::Id::unique("daub-canvas-size")).show(ctx, |ui| {
            ui.set_width(280.0);
            ui.heading("Canvas Size");
            ui.label(RichText::new(format!("Currently {} × {} px. The image is not scaled.", d.old.0, d.old.1)).weak());
            ui.add_space(6.0);
            size_fields(ui, &mut d.width, &mut d.height);
            ui.add_space(6.0);
            ui.label("Keep the image at");
            egui::Grid::new("anchor").spacing(vec2(2.0, 2.0)).show(ui, |ui| {
                for y in 0..3 {
                    for x in 0..3 {
                        let selected = d.anchor == (x, y);
                        let button = egui::Button::new(if selected { "●" } else { " " }).selected(selected).min_size(vec2(24.0, 24.0));
                        if ui.add(button).clicked() {
                            d.anchor = (x, y);
                        }
                    }
                    ui.end_row();
                }
            });
            result = confirm_row(ui, "Resize");
        });
        match result {
            Some(true) => {
                let (w, h) = (d.width.clamp(1, MAX_SIDE), d.height.clamp(1, MAX_SIDE));
                // Split the change in size according to the anchor.
                let dx = (w - d.old.0) * d.anchor.0 / 2;
                let dy = (h - d.old.1) * d.anchor.1 / 2;
                if let Some(di) = self.doc_index(d.doc)
                    && (w, h) != d.old
                {
                    self.docs[di].doc.resize_canvas(w, h, dx, dy);
                    let id = d.doc;
                    self.tools.clone_source = self.tools.clone_source.filter(|(doc, _)| *doc != id);
                    self.last_stroke_end = self.last_stroke_end.filter(|(doc, _)| *doc != id);
                    for v in self.views.iter_mut().filter(|v| v.doc == id) {
                        v.auto_fit = true;
                    }
                }
            }
            Some(false) => {}
            None => self.dialogs.canvas_size = Some(d),
        }
    }

    fn scale_image_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialogs.scale_image.take() else { return };
        let mut result = None;
        let mut filter = self.tools.scale_filter;
        egui::Modal::new(egui::Id::unique("daub-scale-image")).show(ctx, |ui| {
            ui.set_width(300.0);
            ui.heading("Scale Image");
            ui.label(
                RichText::new(format!("Currently {} × {} px. Everything in the image is stretched or shrunk to fit.", d.old.0, d.old.1))
                    .weak(),
            );
            ui.add_space(6.0);
            let (ow, oh) = (d.old.0 as f64, d.old.1 as f64);
            egui::Grid::new("scale-fields").num_columns(2).show(ui, |ui| {
                ui.label("Width");
                let w = ui.add(egui::DragValue::new(&mut d.width).range(1..=MAX_SIDE).suffix(" px").speed(4.0));
                ui.end_row();
                ui.label("Height");
                let h = ui.add(egui::DragValue::new(&mut d.height).range(1..=MAX_SIDE).suffix(" px").speed(4.0));
                ui.end_row();
                if d.linked && w.changed() {
                    d.height = ((d.width as f64 * oh / ow).round() as i32).clamp(1, MAX_SIDE);
                } else if d.linked && h.changed() {
                    d.width = ((d.height as f64 * ow / oh).round() as i32).clamp(1, MAX_SIDE);
                }
                ui.label("Scale");
                let mut percent = d.width as f64 / ow * 100.0;
                let field = egui::DragValue::new(&mut percent).range(0.1..=10000.0).suffix(" %").speed(0.5).max_decimals(1);
                if ui.add(field).on_hover_text("Both sides, as a share of the present size").changed() {
                    d.set_factor(percent / 100.0);
                }
                ui.end_row();
            });
            if ui.checkbox(&mut d.linked, "Keep the proportions").changed() && d.linked {
                d.height = ((d.width as f64 * oh / ow).round() as i32).clamp(1, MAX_SIDE);
            }
            ui.horizontal_wrapped(|ui| {
                for (label, factor) in [("25%", 0.25), ("50%", 0.5), ("100%", 1.0), ("200%", 2.0), ("400%", 4.0)] {
                    if ui.small_button(label).clicked() {
                        d.set_factor(factor);
                    }
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Method");
                egui::ComboBox::from_id_salt("daub-scale-method").selected_text(filter.name()).show_ui(ui, |ui| {
                    for f in Filter::ALL {
                        ui.selectable_value(&mut filter, f, f.name()).on_hover_text(f.description());
                    }
                });
            });
            ui.label(RichText::new(filter.description()).weak().small());
            result = confirm_row(ui, "Scale");
        });
        self.tools.scale_filter = filter;
        match result {
            Some(true) => {
                let (w, h) = (d.width.clamp(1, MAX_SIDE), d.height.clamp(1, MAX_SIDE));
                if let Some(di) = self.doc_index(d.doc)
                    && self.docs[di].doc.scale_image(w, h, filter)
                {
                    let id = d.doc;
                    self.tools.clone_source = self.tools.clone_source.filter(|(doc, _)| *doc != id);
                    self.last_stroke_end = self.last_stroke_end.filter(|(doc, _)| *doc != id);
                    for v in self.views.iter_mut().filter(|v| v.doc == id) {
                        v.auto_fit = true;
                    }
                    self.notify(format!("Scaled to {w} × {h} px"));
                }
            }
            Some(false) => {}
            None => self.dialogs.scale_image = Some(d),
        }
    }

    fn effect_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialogs.effect.take() else { return };
        let place = self.doc_index(d.doc).and_then(|di| Some((di, self.docs[di].doc.state.layers.iter().position(|l| l.id == d.layer)?)));
        let Some((di, li)) = place else { return };
        let mut result = None;
        // Closing the program takes precedence: the layer goes back as it was.
        if self.pending_close.is_some() {
            result = Some(false);
        } else {
            // Off to the side and without the usual dimming: the image is
            // what there is to look at.
            let id = egui::Id::unique("daub-effect");
            let area = egui::Modal::default_area(id).anchor(egui::Align2::RIGHT_TOP, vec2(-8.0, 62.0));
            egui::Modal::new(id).area(area).backdrop_color(Color32::TRANSPARENT).show(ctx, |ui| {
                ui.set_width(276.0);
                ui.heading(d.effect.name());
                ui.add_space(4.0);
                effect_controls(ui, &mut d.effect, d.histogram.as_deref());
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut d.preview, "Preview");
                    if ui.button("Reset").clicked() {
                        d.effect = d.effect.kind().start();
                    }
                });
                result = confirm_row(ui, "Apply");
            });
        }
        let doc = &mut self.docs[di].doc;
        let show = |doc: &mut crate::document::Document, pixels: TileLayer| {
            let rect = pixels.diff_rect(&doc.state.layers[li].pixels);
            doc.state.layers[li].pixels = pixels;
            doc.damage(rect);
        };
        match result {
            Some(true) => {
                // What is on show will do if it is what was asked for.
                let pixels = match d.shown {
                    Some(shown) if shown == d.effect => doc.state.layers[li].pixels.clone(),
                    _ => d.effect.apply_for(&d.original, doc.selection().map(|s| &**s), d.lock),
                };
                // Undo goes back to the layer as it was before any of this.
                show(doc, d.original);
                if !doc.replace_layer_pixels(li, d.effect.name(), pixels) {
                    self.notify("That changed nothing");
                }
                self.effects.insert(d.effect.kind(), d.effect);
                self.last_effect = Some(d.effect);
            }
            Some(false) => show(doc, d.original),
            None => {
                let want = d.preview.then_some(d.effect);
                if want != d.shown {
                    // A slow effect waits for the slider to be let go.
                    if d.cost < 0.08 || !ctx.input(|i| i.pointer.any_down()) {
                        match want {
                            Some(effect) => {
                                let started = std::time::Instant::now();
                                let pixels = effect.apply_for(&d.original, doc.selection().map(|s| &**s), d.lock);
                                show(doc, pixels);
                                d.cost = started.elapsed().as_secs_f64();
                            }
                            None => show(doc, d.original.clone()),
                        }
                        d.shown = want;
                    }
                    ctx.request_repaint();
                }
                self.dialogs.effect = Some(d);
            }
        }
    }

    fn reshape_dialog(&mut self, ctx: &egui::Context) {
        let Some(d) = self.dialogs.reshape.take() else { return };
        let a = &mut self.dialogs.reshape_amounts;
        let mut result = None;
        egui::Modal::new(egui::Id::unique("daub-reshape")).show(ctx, |ui| {
            ui.set_width(280.0);
            let (heading, about, ok) = match d.kind {
                ReshapeKind::Grow => ("Grow Selection", "Take in everything this close to the selection.", "Grow"),
                ReshapeKind::Shrink => ("Shrink Selection", "Give up everything this close to the selection's edge.", "Shrink"),
                ReshapeKind::Feather => ("Feather Selection", "Soften the edge over about this distance either side of it.", "Feather"),
                ReshapeKind::Border => ("Border Selection", "Keep only a band of this width along the selection's edge.", "Border"),
            };
            ui.heading(heading);
            ui.label(RichText::new(about).weak());
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(if d.kind == ReshapeKind::Border { "Width" } else { "By" });
                match d.kind {
                    ReshapeKind::Grow => ui.add(egui::DragValue::new(&mut a.grow).range(1..=250).suffix(" px").speed(0.2)),
                    ReshapeKind::Shrink => ui.add(egui::DragValue::new(&mut a.shrink).range(1..=250).suffix(" px").speed(0.2)),
                    ReshapeKind::Feather => {
                        ui.add(egui::DragValue::new(&mut a.feather).range(0.5..=250.0).suffix(" px").speed(0.2).max_decimals(1))
                    }
                    ReshapeKind::Border => ui.add(egui::DragValue::new(&mut a.border).range(1..=250).suffix(" px").speed(0.2)),
                };
            });
            if d.kind == ReshapeKind::Shrink {
                ui.checkbox(&mut a.from_edges, "Away from the image's edges too")
                    .on_hover_text("Otherwise a selection that runs along an edge of the image stays there");
            }
            result = confirm_row(ui, ok);
        });
        match result {
            Some(true) => {
                let change = match d.kind {
                    ReshapeKind::Grow => Reshape::Grow(a.grow),
                    ReshapeKind::Shrink => Reshape::Shrink { by: a.shrink, from_edges: a.from_edges },
                    ReshapeKind::Feather => Reshape::Feather(a.feather),
                    ReshapeKind::Border => Reshape::Border(a.border),
                };
                if let Some(di) = self.doc_index(d.doc) {
                    let doc = &mut self.docs[di].doc;
                    if doc.reshape_selection(change) && doc.selection().is_none() {
                        self.notify("Nothing is left selected");
                    }
                }
            }
            Some(false) => {}
            None => self.dialogs.reshape = Some(d),
        }
    }

    fn color_space_dialog(&mut self, ctx: &egui::Context) {
        // The file dialog for a profile takes over while it is up.
        if self.native_dialog_open {
            return;
        }
        let Some(mut d) = self.dialogs.color_space.take() else { return };
        let Some(di) = self.doc_index(d.doc) else { return };
        let current = self.docs[di].doc.state.space.clone();
        let native = !self.simple_dialogs;
        let mut result = None;
        let mut browse = false;
        egui::Modal::new(egui::Id::unique("daub-color-space")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading("Colour Space");
            ui.label(format!("This image is in {}.", current.name()));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.radio_value(&mut d.use_loaded, false, "Change to");
                egui::ComboBox::from_id_salt("daub-space").selected_text(d.standard.name()).show_ui(ui, |ui| {
                    for standard in Standard::ALL {
                        if ui.selectable_value(&mut d.standard, standard, standard.name()).on_hover_text(standard.description()).clicked() {
                            d.use_loaded = false;
                        }
                    }
                });
            });
            ui.horizontal(|ui| {
                let name = d.loaded.as_ref().map_or("A profile from a file", |s| s.name()).to_owned();
                ui.add_enabled(d.loaded.is_some(), egui::RadioButton::new(d.use_loaded, name)).clicked().then(|| d.use_loaded = true);
            });
            ui.horizontal(|ui| {
                let edit = egui::TextEdit::singleline(&mut d.file).desired_width(230.0).hint_text("/path/to/profile.icc");
                let entered = ui.add(edit).lost_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
                if (ui.button("Read").clicked() || entered) && !d.file.trim().is_empty() {
                    let path = PathBuf::from(d.file.trim());
                    d.load(&path);
                }
                if native && ui.button("Browse…").clicked() {
                    browse = true;
                }
            });
            if !d.message.is_empty() {
                ui.label(RichText::new(&d.message).weak().small());
            }
            let target = d.target();
            if let Some(standard) = target.as_standard().filter(|_| !d.use_loaded) {
                ui.label(RichText::new(standard.description()).weak().small());
            }
            ui.add_space(8.0);
            ui.radio_value(&mut d.convert, true, "Convert: keep how the image looks")
                .on_hover_text("The numbers in every layer are changed so that the colours stay the same, as far as the new space can hold them.");
            ui.radio_value(&mut d.convert, false, "Assign: keep the numbers")
                .on_hover_text("Nothing in the layers is changed; the same numbers are read as colours of the new space, so the image looks different. For an image that was given the wrong profile.");
            if target == current {
                ui.add_space(4.0);
                ui.label(RichText::new("The image is in that space already.").weak());
            } else if d.convert && target.is_srgb() {
                ui.add_space(4.0);
                ui.label(RichText::new("Colours that sRGB cannot hold become the nearest it can.").weak().small());
            }
            result = confirm_row(ui, if d.convert { "Convert" } else { "Assign" });
        });
        if browse {
            self.ask_profile(ctx);
        }
        match result {
            Some(true) => {
                let target = d.target();
                let doc = &mut self.docs[di].doc;
                let changed = if d.convert { doc.convert_space(target.clone()) } else { doc.assign_space(target.clone()) };
                if changed {
                    self.notify(format!("{} {}", if d.convert { "Converted to" } else { "Now read as" }, target.name()));
                }
            }
            Some(false) => {}
            None => self.dialogs.color_space = Some(d),
        }
    }

    fn path_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialogs.path.take() else { return };
        let mut result = None;
        egui::Modal::new(egui::Id::unique("daub-path")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading(match d.purpose {
                PathPurpose::Open => "Open Image",
                PathPurpose::Save(_) => "Save Image As",
                PathPurpose::ImportPalette => "Import Palette",
                PathPurpose::ExportPalette => "Export Palette",
            });
            ui.label(RichText::new("File path").weak());
            let mut edit = egui::TextEdit::singleline(&mut d.text).desired_width(f32::INFINITY).hint_text("/path/to/picture.png").show(ui);
            let resp = edit.response.clone();
            if d.focus {
                // Start with the suggestion selected, so typing replaces it;
                // when opening, carry on from the end of the folder instead.
                let end = egui::text::CCursor::new(d.text.chars().count());
                let start = if d.purpose.saves() { egui::text::CCursor::new(0) } else { end };
                edit.state.cursor.set_char_range(Some(egui::text::CCursorRange::two(start, end)));
                edit.state.store(ui.ctx(), resp.id);
                resp.request_focus();
                d.focus = false;
            }
            let hint = match d.purpose {
                PathPurpose::Open => "",
                PathPurpose::Save(_) => "The extension picks the format. “.ora” keeps layers; others save a flattened image.",
                PathPurpose::ImportPalette => "A GIMP palette (.gpl), or a text file with one hex colour to a line.",
                PathPurpose::ExportPalette => "Written as a GIMP palette (.gpl), which most paint programs read.",
            };
            if !hint.is_empty() {
                ui.label(RichText::new(hint).weak().small());
            }
            // Swallow the Enter that confirms, or it would also dismiss
            // whatever this leads to (an error message, say).
            let enter = resp.lost_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
            result = confirm_row(ui, if d.purpose.saves() { "Save" } else { "Open" });
            if enter {
                result = Some(true);
            }
        });
        match result {
            Some(true) if !d.text.trim().is_empty() => {
                let path = PathBuf::from(d.text.trim());
                let message = match d.purpose {
                    PathPurpose::Save(doc) => super::FileResult::SaveAs(doc, path),
                    PathPurpose::Open => super::FileResult::Open(vec![path]),
                    PathPurpose::ImportPalette => super::FileResult::ImportPalette(path),
                    PathPurpose::ExportPalette => super::FileResult::ExportPalette(path),
                };
                self.file_result(message);
            }
            Some(_) => {}
            None => self.dialogs.path = Some(d),
        }
    }

    /// Ask what to do with unsaved work before a document closes.
    fn unsaved_dialog(&mut self, ctx: &egui::Context) {
        // One question at a time: wait while a file dialog is up.
        if self.dialogs.path.is_some() || self.native_dialog_open {
            return;
        }
        let Some(doc) = self.pending_close.as_ref().and_then(|p| p.queue.first().copied()) else { return };
        let Some(di) = self.doc_index(doc) else {
            self.finish_pending_close(doc);
            return;
        };
        let name = self.docs[di].doc.name.clone();
        let remaining = self.pending_close.as_ref().map_or(0, |p| p.queue.len());
        #[derive(PartialEq)]
        enum Choice {
            Save,
            Discard,
            Cancel,
        }
        let mut choice = None;
        egui::Modal::new(egui::Id::unique("daub-unsaved")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.heading("Unsaved Changes");
            ui.label(format!("“{name}” has changes that have not been saved."));
            if remaining > 1 {
                let more = match remaining - 1 {
                    1 => "One more image also has unsaved changes.".to_owned(),
                    n => format!("{n} more images also have unsaved changes."),
                };
                ui.label(RichText::new(more).weak());
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    choice = Some(Choice::Save);
                }
                if ui.button("Discard Changes").clicked() {
                    choice = Some(Choice::Discard);
                }
                if ui.button("Cancel").clicked() {
                    choice = Some(Choice::Cancel);
                }
            });
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                choice = Some(Choice::Cancel);
            }
        });
        match choice {
            Some(Choice::Save) => {
                // With a file dialog the close resumes when the save lands.
                if self.save_doc(ctx, doc, false) {
                    self.finish_pending_close(doc);
                }
            }
            Some(Choice::Discard) => self.finish_pending_close(doc),
            Some(Choice::Cancel) => self.pending_close = None,
            None => {}
        }
    }

    fn error_dialog(&mut self, ctx: &egui::Context) {
        let Some(message) = self.dialogs.error.clone() else { return };
        let mut close = false;
        egui::Modal::new(egui::Id::unique("daub-error")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading("Something Went Wrong");
            ui.label(&message);
            ui.add_space(8.0);
            let none = egui::Modifiers::NONE;
            close = ui.button("OK").clicked() || ui.input_mut(|i| i.consume_key(none, Key::Enter) || i.consume_key(none, Key::Escape));
        });
        if close {
            self.dialogs.error = None;
        }
    }

    fn tablet_window(&mut self, ctx: &egui::Context) {
        let mut open = self.dialogs.tablet;
        if !open {
            return;
        }
        let at = self.mdi_rect.center() - vec2(170.0, 210.0);
        egui::Window::new("Tablet").open(&mut open).resizable(false).default_width(320.0).default_pos(at).show(ctx, |ui| {
            let tablet = &mut self.tablet;
            match tablet.backend_name() {
                Some(name) => {
                    ui.label(format!("Pen input: {name}"));
                }
                None => {
                    ui.label(RichText::new("No pen back-end is running.").strong());
                    if !tablet.status.is_empty() {
                        ui.label(RichText::new(&tablet.status).weak());
                    }
                    ui.label("A pen still works as a mouse, without pressure.");
                }
            }
            let devices = tablet.devices();
            if !devices.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new("Devices").strong());
                for d in devices {
                    ui.label(RichText::new(d).monospace().small());
                }
            } else if tablet.backend_name().is_some() {
                ui.label(RichText::new("No tablet detected yet. It will be picked up when plugged in.").weak());
            }

            ui.add_space(6.0);
            ui.label(RichText::new("Live").strong());
            let pen = &tablet.pen;
            let state = if !tablet.pen_in_use(self.now) {
                "pen away".to_owned()
            } else {
                format!(
                    "{}{}{}",
                    if pen.eraser { "eraser end" } else { "tip" },
                    if pen.down { ", touching" } else { ", hovering" },
                    if pen.tool.is_empty() { String::new() } else { format!(" ({})", pen.tool) }
                )
            };
            ui.label(state);
            let curve = tablet.curve;
            let shaped = curve.apply(pen.raw_pressure);
            ui.add(egui::ProgressBar::new(pen.raw_pressure).text(format!("raw pressure {:.0}%", pen.raw_pressure * 100.0)));
            ui.add(egui::ProgressBar::new(shaped).text(format!("after curve {:.0}%", shaped * 100.0)));
            if pen.has_tilt {
                ui.label(format!(
                    "tilt {:.0}° towards ({:+.2}, {:+.2})",
                    pen.tilt.length().min(1.0).asin().to_degrees(),
                    pen.tilt.x,
                    pen.tilt.y
                ));
            }

            // Recent pressure, so a scribble shows the pen's range.
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::hover());
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 3.0, Color32::from_gray(20));
            let n = tablet.history.len();
            if n > 1 {
                let points: Vec<egui::Pos2> = tablet
                    .history
                    .iter()
                    .enumerate()
                    .map(|(i, p)| {
                        pos2(rect.left() + rect.width() * i as f32 / (n - 1) as f32, rect.bottom() - 2.0 - (rect.height() - 4.0) * p)
                    })
                    .collect();
                painter.add(egui::Shape::line(points, egui::Stroke::new(1.5, ui.visuals().selection.bg_fill)));
            }

            ui.add_space(6.0);
            ui.label(RichText::new("Pressure curve").strong());
            ui.horizontal(|ui| {
                // The curve itself, with the pen's current reading on it.
                let (rect, _) = ui.allocate_exact_size(vec2(96.0, 96.0), Sense::hover());
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 3.0, Color32::from_gray(20));
                let at = |x: f32, y: f32| pos2(rect.left() + x * rect.width(), rect.bottom() - y * rect.height());
                let line: Vec<egui::Pos2> = (0..=48).map(|i| i as f32 / 48.0).map(|x| at(x, curve.apply(x))).collect();
                painter.add(egui::Shape::line(line, egui::Stroke::new(1.5, Color32::from_gray(210))));
                if pen.down {
                    painter.circle_filled(at(pen.raw_pressure, shaped), 3.5, ui.visuals().selection.bg_fill);
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().slider_width = 100.0;
                    let c = &mut tablet.curve;
                    ui.add(Slider::new(&mut c.gamma, 0.25..=4.0).logarithmic(true).text("Firmness"))
                        .on_hover_text("Below 1: light touches count for more. Above 1: press harder for the same result.");
                    ui.add(Slider::new(&mut c.min, 0.0..=0.5).text("Ignore below")).on_hover_text("Raw pressure treated as none");
                    ui.add(Slider::new(&mut c.max, 0.5..=1.0).text("Full at")).on_hover_text("Raw pressure treated as full");
                    if ui.small_button("Reset").clicked() {
                        *c = Default::default();
                    }
                });
            });

            if tablet.drives_pointer() {
                ui.add_space(6.0);
                ui.label(RichText::new("Pen buttons").strong());
                for (i, label) in ["Lower button", "Upper button"].into_iter().enumerate() {
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt(("pen-button", i)).selected_text(tablet.buttons[i].name()).width(170.0).show_ui(
                            ui,
                            |ui| {
                                for action in PenButtonAction::ALL {
                                    ui.selectable_value(&mut tablet.buttons[i], action, action.name());
                                }
                            },
                        );
                        ui.label(label);
                    });
                }
            }
            ui.add_space(4.0);
            ui.label(RichText::new(format!("{} pen events received", tablet.event_count)).weak().small());
        });
        self.dialogs.tablet = open;
    }

    /// The shortcut editor: every bindable action with its keys, which can
    /// be changed, added to and removed, followed by the fixed mouse and
    /// pen gestures for reference.
    fn shortcuts_window(&mut self, ctx: &egui::Context) {
        let mut open = self.dialogs.shortcuts;
        if !open {
            self.dialogs.keys.capture = None;
            return;
        }
        // A click anywhere ends a wait for a key (the click that starts one
        // lands afterwards, on release).
        if ctx.input(|i| i.pointer.any_pressed()) {
            self.dialogs.keys.capture = None;
        }
        const FIXED: &[(&str, &[(&str, &str)])] = &[
            (
                "On the canvas",
                &[
                    ("Alt+click", "Pick a colour while painting"),
                    ("Right-click", "Pick a colour with any tool"),
                    ("Shift+click", "Straight line from the last stroke, shown while Shift is held"),
                    ("Ctrl+click", "Set the clone brush's source"),
                    ("Shift (shapes, gradients)", "Square, circle, or 15° steps"),
                    ("Shift, Alt at the start of a selection", "Add to it, take from it; both intersect"),
                    ("Shift, Alt while dragging a selection", "Square or circle, from the centre"),
                    ("Shift, Alt with the transform tool", "Keep the shape or snap; scale about the middle"),
                    ("Enter with the transform tool", "Keep the result (the Cancel key puts everything back)"),
                ],
            ),
            (
                "Moving around",
                &[
                    ("Space+drag, middle-drag", "Pan"),
                    ("Wheel, Ctrl+Space+drag", "Zoom"),
                    ("Shift+Space+drag", "Rotate the view"),
                    ("Two fingers", "Pan, zoom and rotate"),
                ],
            ),
            (
                "Pen",
                &[
                    ("Pressure, tilt", "Drive size, flow and tip shape per brush"),
                    ("Eraser end", "Erases with the eraser's brush"),
                    ("Barrel buttons", "Pan and pick colour (Edit ▸ Tablet Settings)"),
                ],
            ),
        ];
        let at = self.mdi_rect.center() - vec2(270.0, 290.0);
        let mut change: Option<KeyChange> = None;
        let editor = &mut self.dialogs.keys;
        let keymap = &self.keymap;
        egui::Window::new("Keyboard Shortcuts").open(&mut open).resizable(false).default_width(540.0).default_pos(at).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("Find");
                ui.add(egui::TextEdit::singleline(&mut editor.filter).desired_width(180.0).hint_text("an action or a key"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(!keymap.all_default(), egui::Button::new("Reset All"))
                        .on_hover_text("Put every key back where it started")
                        .clicked()
                    {
                        change = Some(KeyChange::ResetAll);
                    }
                });
            });
            let help = "Click a key and press the new one. Right-click a key to remove it; + adds another.";
            let waiting = editor.capture.map(|(action, _)| format!("Press the key for “{}”…", action.name()));
            let line = waiting.as_deref().unwrap_or(if editor.message.is_empty() { help } else { &editor.message });
            ui.label(RichText::new(line).weak());
            ui.separator();

            let filter = editor.filter.trim().to_lowercase();
            let wanted = |action: Action| {
                filter.is_empty()
                    || action.name().to_lowercase().contains(&filter)
                    || action.group().to_lowercase().contains(&filter)
                    || keymap.keys(action).iter().any(|k| k.label().to_lowercase().contains(&filter))
            };
            let all = Action::all();
            egui::ScrollArea::vertical().max_height(520.0).min_scrolled_height(460.0).auto_shrink([false, true]).show(ui, |ui| {
                for group in keymap::GROUPS {
                    let actions: Vec<Action> = all.iter().copied().filter(|a| a.group() == group && wanted(*a)).collect();
                    if actions.is_empty() {
                        continue;
                    }
                    ui.label(RichText::new(group).strong());
                    egui::Grid::new(("keys", group)).num_columns(2).spacing(vec2(16.0, 3.0)).min_col_width(230.0).show(ui, |ui| {
                        for action in actions {
                            ui.label(action.name());
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                for (slot, key) in keymap.keys(action).into_iter().enumerate() {
                                    let capturing = editor.capture == Some((action, Some(slot)));
                                    let text = if capturing { "press a key…".to_owned() } else { key.label() };
                                    if action.fixed() == Some(key) {
                                        ui.add_enabled(false, egui::Button::new(RichText::new(text).monospace())).on_disabled_hover_text(
                                            "The system's own clipboard key: it cannot be moved, but others can be added",
                                        );
                                        continue;
                                    }
                                    let button = ui.add(egui::Button::new(RichText::new(text).monospace()).selected(capturing));
                                    if button.clicked() {
                                        editor.capture = Some((action, Some(slot)));
                                    }
                                    button.context_menu(|ui| {
                                        if ui.button("Remove this key").clicked() {
                                            change = Some(KeyChange::Remove(action, slot));
                                            ui.close();
                                        }
                                    });
                                }
                                let adding = editor.capture == Some((action, None));
                                let plus = if adding { "press a key…" } else { "+" };
                                if ui.add(egui::Button::new(plus).selected(adding)).on_hover_text("Add a key").clicked() {
                                    editor.capture = Some((action, None));
                                }
                                if !keymap.is_default(action) && ui.small_button("⟲").on_hover_text("Back to the default").clicked() {
                                    change = Some(KeyChange::Reset(action));
                                }
                            });
                            ui.end_row();
                        }
                    });
                    ui.add_space(6.0);
                }
                for (title, items) in FIXED {
                    let items: Vec<_> = items
                        .iter()
                        .filter(|(keys, what)| {
                            filter.is_empty() || keys.to_lowercase().contains(&filter) || what.to_lowercase().contains(&filter)
                        })
                        .collect();
                    if items.is_empty() {
                        continue;
                    }
                    ui.label(RichText::new(*title).strong()).on_hover_text("Mouse and pen gestures are fixed");
                    egui::Grid::new(*title).num_columns(2).spacing(vec2(16.0, 3.0)).min_col_width(230.0).show(ui, |ui| {
                        for (keys, what) in items {
                            ui.label(*what);
                            ui.label(RichText::new(*keys).monospace());
                            ui.end_row();
                        }
                    });
                    ui.add_space(6.0);
                }
            });
        });
        match change {
            Some(KeyChange::Remove(action, slot)) => {
                self.keymap.unbind(action, slot);
                self.dialogs.keys.message = format!("{} lost a key.", action.name());
            }
            Some(KeyChange::Reset(action)) => {
                let losers = self.keymap.reset(action);
                let names: Vec<&str> = losers.iter().map(|a| a.name()).collect();
                self.dialogs.keys.message = if names.is_empty() {
                    format!("{} is back on its default.", action.name())
                } else {
                    format!("{} is back on its default, which was taken from {}.", action.name(), names.join(", "))
                };
            }
            Some(KeyChange::ResetAll) => {
                self.keymap.reset_all();
                self.dialogs.keys.message = "Every key is back where it started.".to_owned();
            }
            None => {}
        }
        if change.is_some() {
            self.dialogs.keys.capture = None;
        }
        self.dialogs.shortcuts = open;
    }

    fn about_window(&mut self, ctx: &egui::Context) {
        let mut open = self.dialogs.about;
        if !open {
            return;
        }
        let at = self.mdi_rect.center() - vec2(180.0, 120.0);
        egui::Window::new("About Daub").open(&mut open).resizable(false).collapsible(false).default_width(340.0).default_pos(at).show(
            ctx,
            |ui| {
                ui.heading(format!("Daub {}", env!("CARGO_PKG_VERSION")));
                ui.label("A paint program for pens and tablets.");
                ui.add_space(6.0);
                ui.label(
                    "Twelve brush engines, layers with blend modes, 16-bit colour, and any number of images and views side by side. \
                 Layered images are saved as OpenRaster (.ora), which Krita, GIMP and MyPaint can open.",
                );
                ui.add_space(6.0);
                ui.label(RichText::new("Built with Rust and egui.").weak());
            },
        );
        self.dialogs.about = open;
    }
}
