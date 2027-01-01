//! Menus, tool options, the toolbox and colour panel, brush presets and
//! settings, layers, and the status bar.

use super::{App, Cmd};
use crate::blend::BlendMode;
use crate::brush::presets::Preset;
use crate::brush::preview::render_preview;
use crate::brush::{Brush, EngineKind, MAX_BRUSH_SIZE, MIN_BRUSH_SIZE, Rotation, SketchMode, Tip};
use crate::color::Rgba;
use crate::colorspace::ColorSpace;
use crate::composite::flatten_rgba8;
use crate::document::{Document, LayerMask, mask_cover};
use crate::filters::EffectKind;
use crate::gradient::{self, Fade, Mix, Ramp, Stop};
use crate::keymap::Action;
use crate::layers::Place;
use crate::palette::Palette;
use crate::selection::SelectOp;
use crate::symmetry::{MAX_COUNT, SymmetryKind};
use crate::tools::{Tool, ToolTab};
use eframe::egui::{self, Color32, Rect, RichText, Sense, Slider, Stroke, Vec2, vec2};

/// Size of a preset thumbnail in points.
const THUMB: Vec2 = vec2(124.0, 44.0);
/// The heading saved brushes are listed under.
pub(super) const MY_BRUSHES: &str = "My brushes";
/// What the upper part of the right-hand panel shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RightTab {
    #[default]
    Brushes,
    Settings,
    Tiles,
    History,
}

const PAPER: Rgba = Rgba::rgb(0.93, 0.92, 0.9);
const INK: Rgba = Rgba::rgb(0.12, 0.12, 0.14);

fn percent(ui: &mut egui::Ui, value: &mut f32, label: &str) -> egui::Response {
    ui.add(
        Slider::new(value, 0.0..=1.0)
            .text(label)
            .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
            .custom_parser(|s| s.trim().trim_end_matches('%').parse::<f64>().ok().map(|v| v / 100.0)),
    )
}

/// A slider running from −100% to 100%.
fn signed_percent(ui: &mut egui::Ui, value: &mut f32, label: &str) -> egui::Response {
    ui.add(
        Slider::new(value, -1.0..=1.0)
            .text(label)
            .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
            .custom_parser(|s| s.trim().trim_end_matches('%').parse::<f64>().ok().map(|v| v / 100.0)),
    )
}

fn size_slider(ui: &mut egui::Ui, value: &mut f32) -> egui::Response {
    ui.add(Slider::new(value, MIN_BRUSH_SIZE..=MAX_BRUSH_SIZE).logarithmic(true).text("Size").suffix(" px").max_decimals(1))
}

fn blend_combo(ui: &mut egui::Ui, salt: &str, mode: &mut BlendMode) -> bool {
    let mut changed = false;
    egui::ComboBox::from_id_salt(salt).selected_text(mode.name()).width(108.0).height(420.0).show_ui(ui, |ui| {
        for m in BlendMode::ALL {
            changed |= ui.selectable_value(mode, m, m.name()).changed();
        }
    });
    changed
}

/// A slider for the options bar, with its name in front.
pub(super) fn bar_percent(ui: &mut egui::Ui, label: &str, value: &mut f32) {
    ui.label(label);
    ui.add(
        Slider::new(value, 0.0..=1.0)
            .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
            .custom_parser(|s| s.trim().trim_end_matches('%').parse::<f64>().ok().map(|v| v / 100.0)),
    );
}

fn color32(c: Rgba) -> Color32 {
    let [r, g, b] = c.to_rgb8();
    Color32::from_rgb(r, g, b)
}

/// Paint a gradient's colours across a rectangle, over a chequered ground
/// where they can be seen through.
pub(super) fn paint_gradient(painter: &egui::Painter, rect: Rect, stops: &[Stop], mix: Mix) {
    let painter = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
    if stops.iter().any(|s| s.colour.a < 1.0) {
        painter.rect_filled(rect, 0.0, Color32::from_gray(200));
        let cell = (rect.height() / 2.0).clamp(4.0, 8.0);
        let columns = (rect.width() / cell).ceil() as usize;
        for i in 0..columns {
            for j in 0..(rect.height() / cell).ceil() as usize {
                if (i + j) % 2 == 1 {
                    let corner = rect.min + vec2(i as f32 * cell, j as f32 * cell);
                    painter.rect_filled(Rect::from_min_size(corner, Vec2::splat(cell)), 0.0, Color32::from_gray(140));
                }
            }
        }
    }
    let ramp = Ramp::from_stops(stops, mix, &ColorSpace::srgb());
    let columns = (rect.width() / 2.0).ceil().max(2.0) as u32;
    let mut mesh = egui::Mesh::default();
    for i in 0..=columns {
        let t = i as f32 / columns as f32;
        let [r, g, b, a] = ramp.at(t).map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
        let colour = Color32::from_rgba_premultiplied(r, g, b, a);
        let x = rect.left() + rect.width() * t;
        mesh.colored_vertex(egui::pos2(x, rect.top()), colour);
        mesh.colored_vertex(egui::pos2(x, rect.bottom()), colour);
        if i > 0 {
            let k = i * 2;
            mesh.add_triangle(k - 2, k - 1, k);
            mesh.add_triangle(k - 1, k, k + 1);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// A small picture of a gradient.
pub(super) fn gradient_strip(ui: &mut egui::Ui, stops: &[Stop], mix: Mix, size: Vec2) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    paint_gradient(ui.painter(), rect, stops, mix);
    ui.painter().rect_stroke(rect, 0.0, egui::Stroke::new(1.0, Color32::from_black_alpha(120)), egui::StrokeKind::Inside);
    response
}

/// What can be done with a document's active row of the layer list.
#[derive(Clone, Copy, Default)]
struct LayerRow {
    group: bool,
    /// It is a group or in one: there is something to ungroup.
    grouped: bool,
    can_delete: bool,
    can_merge: bool,
    can_up: bool,
    can_down: bool,
    mask: bool,
    mask_on: bool,
    editing_mask: bool,
    can_apply_mask: bool,
    /// It holds shapes rather than paint.
    shapes: bool,
    /// More than one row is picked.
    several: bool,
    clip: bool,
    can_clip: bool,
}

impl LayerRow {
    fn of(doc: &Document) -> Self {
        let layer = doc.active_layer();
        Self {
            group: layer.group.is_some(),
            grouped: doc.group_to_dissolve().is_some(),
            can_delete: doc.can_delete_layer(),
            can_merge: doc.can_merge_down(),
            can_up: doc.can_move_layer(1),
            can_down: doc.can_move_layer(-1),
            mask: layer.mask.is_some(),
            mask_on: layer.mask.as_ref().is_some_and(|m| m.on),
            editing_mask: doc.editing_mask(),
            can_apply_mask: doc.can_apply_mask(),
            shapes: layer.vector.is_some(),
            several: doc.several(),
            clip: layer.clip,
            can_clip: doc.can_clip(),
        }
    }
}

impl LayerRow {
    fn merge_text(self) -> &'static str {
        match (self.several, self.group) {
            (true, _) => "Merge Picked Layers",
            (_, true) => "Merge Group",
            _ => "Merge Down",
        }
    }
}

/// The kinds of adjustment there can be a layer of.
fn adjustment_items(ui: &mut egui::Ui, has_doc: bool, cmds: &mut Vec<Cmd>) {
    for kind in EffectKind::ADJUSTMENTS {
        if item(ui, has_doc, kind.name(), "") {
            cmds.push(Cmd::LayerAdjust(kind));
        }
    }
}

/// The menu entries about the active layer's mask.
fn mask_items<'a>(ui: &mut egui::Ui, row: LayerRow, has_doc: bool, key: &dyn Fn(Action) -> &'a str, cmds: &mut Vec<Cmd>) {
    if item(ui, has_doc && !row.mask, "Add Mask", key(Action::MaskAdd)) {
        cmds.push(Cmd::MaskAdd);
    }
    if item(ui, row.mask && !row.group, if row.editing_mask { "Paint on the Layer" } else { "Paint on the Mask" }, key(Action::MaskEdit)) {
        cmds.push(Cmd::MaskEdit(!row.editing_mask));
    }
    if item(ui, row.mask, if row.mask_on || !row.mask { "Switch Mask Off" } else { "Switch Mask On" }, key(Action::MaskToggle)) {
        cmds.push(Cmd::MaskToggle);
    }
    if item(ui, row.mask, "Select From Mask", "") {
        cmds.push(Cmd::MaskSelect);
    }
    if item(ui, row.can_apply_mask, "Apply Mask", "") {
        cmds.push(Cmd::MaskApply);
    }
    if item(ui, row.mask, "Delete Mask", "") {
        cmds.push(Cmd::MaskDelete);
    }
}

pub(super) fn item(ui: &mut egui::Ui, enabled: bool, text: &str, shortcut: &str) -> bool {
    let button = egui::Button::new(text).shortcut_text(shortcut);
    let clicked = ui.add_enabled(enabled, button).clicked();
    if clicked {
        ui.close();
    }
    clicked
}

/// A colour swatch `size` points square.
pub(super) fn swatch(ui: &mut egui::Ui, screen: &ColorSpace, c: Rgba, size: f32, picked: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    ui.painter().rect_filled(rect, 2.0, color32(screen.color_from_srgb(c)));
    if picked {
        ui.painter().rect_stroke(rect, 2.0, egui::Stroke::new(2.0, Color32::WHITE), egui::StrokeKind::Inside);
        ui.painter().rect_stroke(rect.shrink(2.0), 1.0, egui::Stroke::new(1.0, Color32::BLACK), egui::StrokeKind::Inside);
    } else if resp.hovered() {
        ui.painter().rect_stroke(rect, 2.0, egui::Stroke::new(1.0, Color32::WHITE), egui::StrokeKind::Inside);
    }
    resp
}

/// What the palette's own menu and buttons can ask for.
enum PaletteChange {
    Choose(usize),
    New,
    Duplicate,
    Rename,
    Delete,
    Import,
    Export,
    AddForeground,
    RemovePicked,
    SetPicked,
}

impl App {
    // -------------------------------------------------------------- menus

    pub(super) fn menu_bar(&mut self, ui: &mut egui::Ui) {
        let has_doc = self.active_doc().is_some();
        let (undo, redo) = match self.active_doc() {
            Some(d) => (d.undo_label().map(str::to_owned), d.redo_label().map(str::to_owned)),
            None => (None, None),
        };
        let layers = self.active_doc().map_or(0, |d| d.state.layers.len());
        let row = self.active_doc().map(LayerRow::of).unwrap_or_default();
        let selected = self.active_doc().is_some_and(|d| d.selection().is_some());
        let view_list: Vec<(u64, String, bool)> = self
            .views
            .iter()
            .map(|v| {
                let name = self.doc_index(v.doc).map_or(String::new(), |di| self.docs[di].doc.name.clone());
                let several = self.views.iter().filter(|o| o.doc == v.doc).count() > 1;
                let label = if several { format!("{name} : {}", v.ordinal) } else { name };
                (v.id, label, self.active == Some(v.id))
            })
            .collect();
        let maximized = self.active_view_index().is_some_and(|vi| self.views[vi].maximized);
        let mut cmds = Vec::new();
        let keys = self.keymap.labels();
        let key = |a: Action| keys.get(&a).map_or("", String::as_str);
        let recent = self.recent_files.clone();
        let mut forget_recent = false;

        egui::Panel::top("specks-menu").show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if item(ui, true, "New…", key(Action::New)) {
                        cmds.push(Cmd::NewDialog);
                    }
                    if item(ui, true, "Open…", key(Action::Open)) {
                        cmds.push(Cmd::Open);
                    }
                    ui.menu_button("Open Recent", |ui| {
                        if recent.is_empty() {
                            ui.weak("Nothing opened or saved yet");
                        }
                        for path in &recent {
                            let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
                            if ui.button(name).on_hover_text(path.display().to_string()).clicked() {
                                cmds.push(Cmd::OpenPaths(vec![path.clone()]));
                                ui.close();
                            }
                        }
                        if !recent.is_empty() {
                            ui.separator();
                            if ui.button("Forget These").clicked() {
                                forget_recent = true;
                                ui.close();
                            }
                        }
                    });
                    ui.separator();
                    if item(ui, has_doc, "Save", key(Action::Save)) {
                        cmds.push(Cmd::Save);
                    }
                    if item(ui, has_doc, "Save As…", key(Action::SaveAs)) {
                        cmds.push(Cmd::SaveAs);
                    }
                    ui.menu_button("Recovery Copies", |ui| {
                        ui.weak("Unsaved work is put aside this often,\nto get it back after a crash.");
                        for (minutes, text) in
                            [(1, "Every Minute"), (2, "Every 2 Minutes"), (5, "Every 5 Minutes"), (15, "Every 15 Minutes"), (0, "Never")]
                        {
                            if ui.radio_value(&mut self.copies.every, minutes, text).clicked() {
                                ui.close();
                            }
                        }
                        ui.separator();
                        let left = self.copies.found.len();
                        if item(ui, left > 0, "Open What Was Left Behind…", "") {
                            self.dialogs.recover = Some(super::saving::RecoverDialog);
                        }
                    });
                    ui.separator();
                    if item(ui, has_doc, "Close", key(Action::Close)) {
                        cmds.push(Cmd::CloseActive);
                    }
                    if item(ui, has_doc, "Close All", key(Action::CloseAll)) {
                        cmds.push(Cmd::CloseAll);
                    }
                    ui.separator();
                    if item(ui, true, "Quit", key(Action::Quit)) {
                        cmds.push(Cmd::Quit);
                    }
                });
                ui.menu_button("Edit", |ui| {
                    let label = undo.as_ref().map_or("Undo".to_owned(), |l| format!("Undo {l}"));
                    if item(ui, undo.is_some(), &label, key(Action::Undo)) {
                        cmds.push(Cmd::Undo);
                    }
                    let label = redo.as_ref().map_or("Redo".to_owned(), |l| format!("Redo {l}"));
                    if item(ui, redo.is_some(), &label, key(Action::Redo)) {
                        cmds.push(Cmd::Redo);
                    }
                    ui.separator();
                    if item(ui, has_doc, "Cut", key(Action::Cut)) {
                        cmds.push(Cmd::Cut);
                    }
                    if item(ui, has_doc, "Copy", key(Action::Copy)) {
                        cmds.push(Cmd::Copy);
                    }
                    if item(ui, true, "Paste as New Layer", key(Action::Paste)) {
                        cmds.push(Cmd::Paste);
                    }
                    ui.separator();
                    if item(ui, has_doc, if selected { "Clear Selection" } else { "Clear Layer" }, key(Action::Clear)) {
                        cmds.push(Cmd::LayerClear);
                    }
                    let fill = if selected { "Fill Selection with Foreground" } else { "Fill Layer with Foreground" };
                    if item(ui, has_doc, fill, key(Action::Fill)) {
                        cmds.push(Cmd::LayerFill);
                    }
                    ui.separator();
                    if item(ui, true, "Swap Colours", key(Action::SwapColors)) {
                        cmds.push(Cmd::SwapColors);
                    }
                    if item(ui, true, "Black and White", key(Action::DefaultColors)) {
                        cmds.push(Cmd::DefaultColors);
                    }
                    ui.separator();
                    if item(ui, true, "Keyboard Shortcuts…", key(Action::Shortcuts)) {
                        self.dialogs.shortcuts = true;
                    }
                    if item(ui, true, "Names of New Images…", key(Action::FileNames)) {
                        self.dialogs.names = Some(super::dialogs::NamesDialog::new(&self.name_pattern));
                    }
                    if item(ui, true, "Tablet Settings…", key(Action::TabletSettings)) {
                        self.dialogs.tablet = true;
                    }
                });
                ui.menu_button("Image", |ui| {
                    if item(ui, has_doc, "Scale Image…", key(Action::ScaleImage)) {
                        cmds.push(Cmd::ScaleImageDialog);
                    }
                    if item(ui, has_doc, "Canvas Size…", key(Action::CanvasSize)) {
                        cmds.push(Cmd::CanvasSizeDialog);
                    }
                    if item(ui, selected, "Crop to Selection", key(Action::Crop)) {
                        cmds.push(Cmd::Crop);
                    }
                    if item(ui, has_doc, "Trim to Content", key(Action::Trim)) {
                        cmds.push(Cmd::Trim);
                    }
                    if item(ui, has_doc, "Colour Space…", key(Action::ColorSpace)) {
                        cmds.push(Cmd::ColorSpaceDialog);
                    }
                    // Outside sRGB files keep 16 bits whatever is ticked.
                    let (mut deep, free) = self.active_doc().map_or((false, false), |d| (d.saves_deep(), d.state.space.is_srgb()));
                    let depth = ui
                        .add_enabled(free, egui::Checkbox::new(&mut deep, "16 Bits per Channel in Files"))
                        .on_hover_text(super::dialogs::DEEP_HINT)
                        .on_disabled_hover_text(if has_doc {
                            "Outside sRGB, files that can hold 16 bits per channel always get them: 8 are too coarse there."
                        } else {
                            super::dialogs::DEEP_HINT
                        });
                    if depth.changed() {
                        cmds.push(Cmd::SetDeep(deep));
                        ui.close();
                    }
                    ui.separator();
                    if item(ui, has_doc, "Flip Horizontally", key(Action::FlipH)) {
                        cmds.push(Cmd::FlipH);
                    }
                    if item(ui, has_doc, "Flip Vertically", key(Action::FlipV)) {
                        cmds.push(Cmd::FlipV);
                    }
                    if item(ui, has_doc, "Rotate 90° Clockwise", key(Action::RotateCw)) {
                        cmds.push(Cmd::Rotate90(true));
                    }
                    if item(ui, has_doc, "Rotate 90° Anticlockwise", key(Action::RotateCcw)) {
                        cmds.push(Cmd::Rotate90(false));
                    }
                    ui.separator();
                    if item(ui, layers > 1, "Flatten Image", key(Action::Flatten)) {
                        cmds.push(Cmd::Flatten);
                    }
                });
                ui.menu_button("Layer", |ui| {
                    if item(ui, has_doc, "New Layer", key(Action::LayerNew)) {
                        cmds.push(Cmd::LayerAdd);
                    }
                    if item(ui, has_doc, "New Vector Layer", key(Action::LayerNewVector)) {
                        cmds.push(Cmd::LayerAddVector);
                    }
                    if item(ui, has_doc, "New Tilemap Layer…", key(Action::TilemapNew)) {
                        self.act(Action::TilemapNew);
                    }
                    ui.menu_button("New Adjustment Layer", |ui| adjustment_items(ui, has_doc, &mut cmds));
                    if item(ui, has_doc, "Duplicate Layer", key(Action::LayerDuplicate)) {
                        cmds.push(Cmd::LayerDuplicate);
                    }
                    if item(ui, row.can_delete, "Delete Layer", key(Action::LayerDelete)) {
                        cmds.push(Cmd::LayerDelete);
                    }
                    ui.separator();
                    if item(ui, has_doc, "Group", key(Action::LayerGroup)) {
                        cmds.push(Cmd::LayerGroup);
                    }
                    if item(ui, row.grouped, "Ungroup", key(Action::LayerUngroup)) {
                        cmds.push(Cmd::LayerUngroup);
                    }
                    ui.separator();
                    if item(ui, row.can_merge, row.merge_text(), key(Action::LayerMergeDown)) {
                        cmds.push(Cmd::LayerMergeDown);
                    }
                    if item(ui, row.can_up, "Move Up", key(Action::LayerUp)) {
                        cmds.push(Cmd::LayerMove(1));
                    }
                    if item(ui, row.can_down, "Move Down", key(Action::LayerDown)) {
                        cmds.push(Cmd::LayerMove(-1));
                    }
                    if item(ui, row.shapes, "Rasterise Layer", key(Action::LayerRasterise)) {
                        cmds.push(Cmd::LayerRasterise);
                    }
                    let clip = if row.clip { "Release From Layer Below" } else { "Clip to Layer Below" };
                    if item(ui, row.clip || row.can_clip, clip, key(Action::LayerClip)) {
                        cmds.push(Cmd::LayerClip);
                    }
                    ui.separator();
                    mask_items(ui, row, has_doc, &key, &mut cmds);
                });
                ui.menu_button("Select", |ui| {
                    if item(ui, has_doc, "All", key(Action::SelectAll)) {
                        cmds.push(Cmd::SelectAll);
                    }
                    if item(ui, selected, "Deselect", key(Action::Deselect)) {
                        cmds.push(Cmd::Deselect);
                    }
                    if item(ui, has_doc, "Invert", key(Action::InvertSelection)) {
                        cmds.push(Cmd::InvertSelection);
                    }
                    ui.separator();
                    if item(ui, has_doc, "Layer Contents", key(Action::SelectLayer)) {
                        cmds.push(Cmd::SelectLayer);
                    }
                    ui.separator();
                    use super::dialogs::ReshapeKind;
                    for (text, action, kind) in [
                        ("Grow…", Action::SelectGrow, ReshapeKind::Grow),
                        ("Shrink…", Action::SelectShrink, ReshapeKind::Shrink),
                        ("Feather…", Action::SelectFeather, ReshapeKind::Feather),
                        ("Border…", Action::SelectBorder, ReshapeKind::Border),
                    ] {
                        if item(ui, selected, text, key(action)) {
                            cmds.push(Cmd::ReshapeDialog(kind));
                        }
                    }
                });
                ui.menu_button("Animation", |ui| self.animation_menu(ui, &|a| key(a).to_owned()));
                ui.menu_button("Pixel", |ui| self.pixel_menu(ui, &|a| key(a).to_owned()));
                ui.menu_button("Filter", |ui| {
                    let repeat = self.last_effect.map_or("Repeat Last".to_owned(), |e| format!("Repeat {}", e.name()));
                    if item(ui, has_doc && self.last_effect.is_some(), &repeat, key(Action::RepeatEffect)) {
                        cmds.push(Cmd::RepeatEffect);
                    }
                    ui.separator();
                    for kind in EffectKind::ALL {
                        if kind == EffectKind::Blur {
                            ui.separator();
                        }
                        let text = if kind.has_options() { format!("{}…", kind.name()) } else { kind.name().to_owned() };
                        if item(ui, has_doc, &text, key(Action::Effect(kind))) {
                            cmds.push(Cmd::EffectDialog(kind));
                        }
                    }
                });
                ui.menu_button("View", |ui| {
                    self.reference_menu(ui);
                    ui.separator();
                    if item(ui, has_doc, "Zoom In", key(Action::ZoomIn)) {
                        cmds.push(Cmd::ZoomIn);
                    }
                    if item(ui, has_doc, "Zoom Out", key(Action::ZoomOut)) {
                        cmds.push(Cmd::ZoomOut);
                    }
                    if item(ui, has_doc, "Actual Pixels", key(Action::ZoomActual)) {
                        cmds.push(Cmd::ZoomActual);
                    }
                    if item(ui, has_doc, "Fit in Window", key(Action::ZoomFit)) {
                        cmds.push(Cmd::ZoomFit);
                    }
                    ui.separator();
                    if item(ui, has_doc, "Rotate View Anticlockwise", key(Action::RotateViewLeft)) {
                        cmds.push(Cmd::RotateView(-15f32.to_radians()));
                    }
                    if item(ui, has_doc, "Rotate View Clockwise", key(Action::RotateViewRight)) {
                        cmds.push(Cmd::RotateView(15f32.to_radians()));
                    }
                    if item(ui, has_doc, "Reset Rotation", key(Action::ResetRotation)) {
                        cmds.push(Cmd::ResetRotation);
                    }
                    if item(ui, has_doc, "Mirror View", key(Action::MirrorView)) {
                        cmds.push(Cmd::MirrorView);
                    }
                    ui.separator();
                    if ui.checkbox(&mut self.ui.pixel_grid, "Pixel Grid When Zoomed In").clicked() {
                        ui.close();
                    }
                    if ui.checkbox(&mut self.ui.tile_grid, "Tile Grid on Tilemap Layers").clicked() {
                        ui.close();
                    }
                    if ui
                        .checkbox(&mut self.ui.timeline, "Timeline")
                        .on_hover_text("Shown in pixel mode, and for images with frames")
                        .clicked()
                    {
                        ui.close();
                    }
                    if item(ui, true, "Screen Colours…", key(Action::ScreenColors)) {
                        self.act(Action::ScreenColors);
                    }
                    if ui
                        .add(
                            egui::Button::new(if self.ui.show_panels { "Hide Panels" } else { "Show Panels" })
                                .shortcut_text(key(Action::TogglePanels)),
                        )
                        .clicked()
                    {
                        self.ui.show_panels = !self.ui.show_panels;
                        ui.close();
                    }
                });
                ui.menu_button("Window", |ui| {
                    if item(ui, has_doc, "New View of This Image", key(Action::NewView)) {
                        cmds.push(Cmd::NewView);
                    }
                    ui.separator();
                    if item(ui, has_doc, "Tile", key(Action::Tile)) {
                        cmds.push(Cmd::Tile);
                    }
                    if item(ui, has_doc, "Cascade", key(Action::Cascade)) {
                        cmds.push(Cmd::Cascade);
                    }
                    if item(ui, has_doc, if maximized { "Restore" } else { "Maximise" }, key(Action::Maximize)) {
                        cmds.push(Cmd::ToggleMaximize);
                    }
                    if !view_list.is_empty() {
                        ui.separator();
                    }
                    for (id, label, active) in &view_list {
                        if ui.radio(*active, label).clicked() {
                            cmds.push(Cmd::Activate(*id));
                            ui.close();
                        }
                    }
                });
                ui.menu_button("Help", |ui| {
                    if item(ui, true, "Keyboard Shortcuts…", key(Action::Shortcuts)) {
                        self.dialogs.shortcuts = true;
                    }
                    if item(ui, true, "About Specks", "") {
                        self.dialogs.about = true;
                    }
                });
            });
        });
        self.cmds.extend(cmds);
        if forget_recent {
            self.recent_files.clear();
        }
    }

    /// The tool bar's button for how painting repeats across the image,
    /// and the menu behind it.
    pub(super) fn symmetry_menu(&mut self, ui: &mut egui::Ui) {
        let Some(doc) = self.active_doc_mut() else { return };
        let (w, h) = (doc.state.width as f32, doc.state.height as f32);
        let sym = &mut doc.symmetry;
        let label = if sym.on { format!("Symmetry: {}", sym.kind.name().to_lowercase()) } else { "Symmetry".to_owned() };
        let config = egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let button = egui::containers::menu::MenuButton::new(label).config(config);
        let (response, _) = button.ui(ui, |ui| {
            ui.set_min_width(200.0);
            ui.checkbox(&mut sym.on, "Repeat what is painted");
            ui.separator();
            for kind in SymmetryKind::ALL {
                if ui.radio_value(&mut sym.kind, kind, kind.name()).clicked() {
                    sym.on = true;
                }
            }
            ui.add_enabled_ui(sym.kind.counted(), |ui| {
                ui.horizontal(|ui| {
                    ui.add(Slider::new(&mut sym.count, 2..=MAX_COUNT));
                    ui.label("Copies");
                });
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.label("Centre");
                for (part, size) in sym.centre.iter_mut().zip([w, h]) {
                    let mut px = *part * size;
                    if ui.add(egui::DragValue::new(&mut px).range(0.0..=size).max_decimals(0).suffix(" px")).changed() {
                        *part = px / size;
                    }
                }
                if ui.button("Middle").clicked() {
                    sym.centre = [0.5, 0.5];
                }
            });
        });
        response.on_hover_text("Paint in several places at once: across a mirror line, or turned round a centre");
    }

    // ------------------------------------------------------- tool options

    pub(super) fn tool_options(&mut self, ui: &mut egui::Ui) {
        let tool = self.tools.tool;
        egui::Panel::top("specks-tool-options").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(26.0);
                ui.spacing_mut().slider_width = 110.0;
                ui.label(RichText::new(tool.name()).strong());
                ui.separator();
                if tool.uses_brush() {
                    let brush = self.tools.active_brush_mut();
                    ui.label(RichText::new(&brush.name).italics());
                    ui.label("Size");
                    ui.add(Slider::new(&mut brush.size, MIN_BRUSH_SIZE..=MAX_BRUSH_SIZE).logarithmic(true).suffix(" px").max_decimals(1));
                    bar_percent(ui, "Opacity", &mut brush.opacity);
                    if !brush.engine.is_direct() {
                        bar_percent(ui, "Flow", &mut brush.flow);
                    }
                    if tool != Tool::Eraser && !brush.engine.is_direct() {
                        ui.label("Mode");
                        blend_combo(ui, "brush-blend-top", &mut brush.blend);
                    }
                    if tool.is_shape() {
                        ui.separator();
                        ui.checkbox(&mut self.tools.shape_from_center, "From centre");
                    }
                    ui.separator();
                    self.symmetry_menu(ui);
                } else if tool.by_pixel() || tool == Tool::Tiles {
                    self.pixel_options(ui);
                } else if tool.is_select() {
                    let whole = self.pixel_mode();
                    let opt = &mut self.tools.select;
                    for op in SelectOp::ALL {
                        ui.selectable_value(&mut opt.op, op, op.name());
                    }
                    ui.separator();
                    // In pixel mode a pixel is selected or it is not.
                    if !whole {
                        ui.label("Feather");
                        ui.add(Slider::new(&mut opt.feather, 0.0..=100.0).suffix(" px").max_decimals(0))
                            .on_hover_text("Soften the edge of the selection over this distance");
                    }
                    if !whole && matches!(tool, Tool::SelectEllipse | Tool::Lasso) {
                        ui.checkbox(&mut opt.antialias, "Smooth edge")
                            .on_hover_text("Anti-alias the edge instead of following whole pixels");
                    }
                    if tool == Tool::Wand {
                        bar_percent(ui, "Tolerance", &mut opt.tolerance);
                        ui.checkbox(&mut opt.contiguous, "Contiguous")
                            .on_hover_text("Select only the connected area, not every similar pixel in the image");
                        ui.checkbox(&mut opt.sample_merged, "All layers")
                            .on_hover_text("Judge by the whole image rather than the active layer alone");
                    }
                } else {
                    match tool {
                        Tool::Fill => {
                            bar_percent(ui, "Tolerance", &mut self.tools.fill.tolerance);
                            bar_percent(ui, "Opacity", &mut self.tools.fill.opacity);
                            ui.checkbox(&mut self.tools.fill.contiguous, "Contiguous")
                                .on_hover_text("Fill only the connected area, not every similar pixel in the image");
                            ui.checkbox(&mut self.tools.fill.sample_merged, "All layers")
                                .on_hover_text("Find the area's edges in the whole image rather than in the active layer alone");
                        }
                        Tool::Eyedropper => {
                            ui.checkbox(&mut self.tools.pick_merged, "All layers")
                                .on_hover_text("Pick the colour you see rather than what is on the active layer");
                        }
                        Tool::Transform => self.transform_options(ui),
                        Tool::Text => self.text_options(ui),
                        Tool::Arrange | Tool::Nodes | Tool::Pen | Tool::ShapeBox | Tool::ShapeOval => self.vector_options(ui),
                        Tool::Gradient => {
                            let o = &mut self.tools.gradient;
                            egui::ComboBox::from_id_salt("specks-gradient-shape").selected_text(o.shape.name()).width(84.0).show_ui(
                                ui,
                                |ui| {
                                    for shape in gradient::Shape::ALL {
                                        ui.selectable_value(&mut o.shape, shape, shape.name()).on_hover_text(shape.description());
                                    }
                                },
                            );
                            ui.separator();
                            if o.fade == Fade::Saved && self.ui.gradient >= self.ui.gradients.len() {
                                o.fade = Fade::ToBackground;
                            }
                            let name = match o.fade {
                                Fade::Saved => self.ui.gradients[self.ui.gradient].name.as_str(),
                                fade => fade.name(),
                            };
                            egui::ComboBox::from_id_salt("specks-gradient-fade").selected_text(name).width(170.0).show_ui(ui, |ui| {
                                for fade in [Fade::ToBackground, Fade::ToTransparent] {
                                    ui.selectable_value(&mut o.fade, fade, fade.name());
                                }
                                if !self.ui.gradients.is_empty() {
                                    ui.separator();
                                }
                                for (i, saved) in self.ui.gradients.iter().enumerate() {
                                    ui.horizontal(|ui| {
                                        gradient_strip(ui, &saved.in_order(), o.mix, vec2(44.0, 12.0));
                                        if ui.selectable_label(o.fade == Fade::Saved && self.ui.gradient == i, &saved.name).clicked() {
                                            o.fade = Fade::Saved;
                                            self.ui.gradient = i;
                                        }
                                    });
                                }
                            });
                            let stops = o.stops(self.tools.fg, self.tools.bg, self.ui.gradients.get(self.ui.gradient));
                            gradient_strip(ui, &stops, o.mix, vec2(64.0, 16.0))
                                .on_hover_text("The gradient as it will be laid, start to end");
                            if ui.button("Edit…").on_hover_text("Make and change gradients of several colours").clicked() {
                                self.dialogs.gradients.open = true;
                                if !self.ui.gradients.is_empty() {
                                    o.fade = Fade::Saved;
                                }
                            }
                            ui.checkbox(&mut o.reverse, "Reverse").on_hover_text("Start with what the gradient would otherwise end in");
                            egui::ComboBox::from_id_salt("specks-gradient-repeat").selected_text(o.repeat.name()).width(96.0).show_ui(
                                ui,
                                |ui| {
                                    for repeat in gradient::Repeat::ALL {
                                        ui.selectable_value(&mut o.repeat, repeat, repeat.name());
                                    }
                                },
                            );
                            ui.separator();
                            ui.label("Blend");
                            egui::ComboBox::from_id_salt("specks-gradient-mix").selected_text(o.mix.name()).show_ui(ui, |ui| {
                                for mix in gradient::Mix::ALL {
                                    ui.selectable_value(&mut o.mix, mix, mix.name()).on_hover_text(mix.description());
                                }
                            });
                            bar_percent(ui, "Opacity", &mut o.opacity);
                            ui.label("Mode");
                            blend_combo(ui, "gradient-blend-top", &mut o.blend);
                        }
                        _ => {}
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(tool.hint()).weak()).truncate());
                });
            });
        });
    }

    // ------------------------------------------------------------- status

    pub(super) fn status_bar(&mut self, ui: &mut egui::Ui) {
        let ppp = ui.ctx().pixels_per_point();
        egui::Panel::bottom("specks-status").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(20.0);
                if let Some(vi) = self.active_view_index() {
                    let v = &self.views[vi];
                    if let Some(di) = self.doc_index(v.doc) {
                        let d = &self.docs[di].doc;
                        ui.label(format!("{} × {} px", d.width(), d.height()));
                        ui.separator();
                        ui.label(format!("{:.0}%", v.zoom * ppp * 100.0));
                        ui.separator();
                        let hover = self.views.iter().find_map(|o| if o.doc == v.doc { o.hover } else { None });
                        match hover {
                            Some(p) => ui.label(format!("{:.0}, {:.0}", p.x.floor(), p.y.floor())),
                            None => ui.label("–"),
                        };
                        ui.separator();
                        if let Some(sel) = d.selection() {
                            let b = sel.bounds();
                            ui.label(format!("Selected {} × {}", b.width(), b.height()))
                                .on_hover_text(format!("From {}, {} to {}, {}", b.x0, b.y0, b.x1, b.y1));
                            ui.separator();
                        }
                        let layer = d.active_layer();
                        let note = match (d.editing_mask(), layer.alpha_lock) {
                            (true, _) => "  (its mask)",
                            (false, true) => "  (alpha locked)",
                            (false, false) => "",
                        };
                        ui.label(format!("{}{note}", layer.name));
                        ui.separator();
                        let space = ui
                            .add(egui::Label::new(d.state.space.name()).sense(Sense::click()))
                            .on_hover_text("The colour space this image is in. Click to change it.");
                        if space.clicked() {
                            self.cmds.push(Cmd::ColorSpaceDialog);
                        }
                        if d.saves_deep() {
                            ui.label("16-bit").on_hover_text("PNG, TIFF and OpenRaster files of this image keep 16 bits per channel");
                        }
                        ui.separator();
                        ui.label(format!("{:.0} MB", d.memory_bytes() as f64 / (1024.0 * 1024.0)))
                            .on_hover_text("Memory used by this image's layers");
                    }
                }
                // Small images are written before anyone could read this.
                if self.active_doc().and_then(|d| self.writer.saving(d.id)).is_some_and(|since| self.now > since + 0.25) {
                    ui.separator();
                    ui.label("Saving…");
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let pen = &self.tablet.pen;
                    let text = match self.tablet.backend_name() {
                        Some(name) if self.tablet.pen_in_use(self.now) => {
                            let mut s = format!("{}  {}", if pen.eraser { "Eraser" } else { "Pen" }, name);
                            if pen.has_pressure {
                                s.push_str(&format!("  pressure {:.0}%", pen.raw_pressure * 100.0));
                            }
                            if pen.has_tilt {
                                s.push_str(&format!("  tilt {:.0}°", pen.tilt.length().min(1.0).asin().to_degrees()));
                            }
                            s
                        }
                        Some(name) => format!("Tablet: {name}"),
                        None => "Tablet: not available".to_owned(),
                    };
                    if ui.add(egui::Label::new(text).sense(Sense::click())).on_hover_text("Tablet settings").clicked() {
                        self.dialogs.tablet = true;
                    }
                    // A notice takes what room is left between the two ends,
                    // and is cut short rather than run over either.
                    if let Some((text, _)) = &self.notice {
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.separator();
                            let notice = RichText::new(text).color(ui.visuals().warn_fg_color);
                            ui.add(egui::Label::new(notice).truncate()).on_hover_text(text);
                        });
                    }
                });
            });
        });
    }

    // --------------------------------------------------------------- left

    pub(super) fn left_panel(&mut self, ui: &mut egui::Ui) {
        let keys = self.keymap.labels();
        // The scroll bar goes in the margin, or it would cover the last
        // column of the palette.
        let mut frame = egui::Frame::side_top_panel(ui.style());
        frame.inner_margin.right = 1;
        egui::Panel::left("specks-tools").resizable(false).exact_size(196.0).frame(frame).show(ui, |ui| {
            ui.spacing_mut().scroll.bar_width = 6.0;
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.set_max_width(180.0);
                ui.add_space(4.0);
                // The tab follows the tool, however it was chosen.
                self.ui.tool_tab = self.tools.tool.tab(self.ui.tool_tab);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for tab in ToolTab::ALL {
                        let button = egui::Button::new(tab.name()).selected(self.ui.tool_tab == tab).min_size(vec2(57.0, 22.0));
                        if ui.add(button).on_hover_text(tab.hint()).clicked() && self.ui.tool_tab != tab {
                            self.ui.tool_tab = tab;
                            // A tab opens on its first tool, unless the one in hand is on it too.
                            if !tab.tools().contains(&self.tools.tool) {
                                self.tools.tool = tab.tools()[0];
                            }
                        }
                    }
                });
                ui.separator();
                egui::Grid::new(("specks-toolbox", self.ui.tool_tab)).num_columns(2).spacing(vec2(4.0, 4.0)).show(ui, |ui| {
                    // The longest names must not push the columns apart.
                    ui.spacing_mut().button_padding.x = 2.0;
                    for (i, tool) in self.ui.tool_tab.tools().iter().copied().enumerate() {
                        let button = egui::Button::new(tool.name()).selected(self.tools.tool == tool).min_size(vec2(88.0, 24.0));
                        // A pixel tool answers to the key of the one it stands in for.
                        let named = |t| keys.get(&Action::Tool(t)).filter(|k| !k.is_empty());
                        let tip = match named(tool).or_else(|| named(tool.in_mode(false))) {
                            Some(k) => format!("{}  ({k})\n{}", tool.name(), tool.hint()),
                            None => format!("{}\n{}", tool.name(), tool.hint()),
                        };
                        if ui.add(button).on_hover_text(tip).clicked() {
                            self.tools.tool = tool;
                        }
                        if i % 2 == 1 {
                            ui.end_row();
                        }
                    }
                });
                ui.add_space(6.0);
                ui.separator();
                self.color_panel(ui);
            });
        });
    }

    fn color_panel(&mut self, ui: &mut egui::Ui) {
        // Foreground over background, the way paint programs show them.
        ui.horizontal(|ui| {
            let (rect, resp) = ui.allocate_exact_size(vec2(58.0, 50.0), Sense::click());
            let fg = Rect::from_min_size(rect.min, vec2(36.0, 32.0));
            let bg = Rect::from_min_size(rect.min + vec2(22.0, 18.0), vec2(36.0, 32.0));
            let painter = ui.painter();
            let outline = |selected: bool| {
                if selected { egui::Stroke::new(2.0, Color32::WHITE) } else { egui::Stroke::new(1.0, Color32::from_gray(20)) }
            };
            painter.rect(bg, 3.0, self.on_screen(self.tools.bg), outline(self.ui.edit_bg), egui::StrokeKind::Inside);
            painter.rect(fg, 3.0, self.on_screen(self.tools.fg), outline(!self.ui.edit_bg), egui::StrokeKind::Inside);
            if resp.clicked()
                && let Some(p) = resp.interact_pointer_pos()
            {
                // The foreground chip is on top where they overlap.
                self.ui.edit_bg = !fg.contains(p) && bg.contains(p);
                self.ui.hex = self.picked(if self.ui.edit_bg { self.tools.bg } else { self.tools.fg }).hex();
            }
            resp.on_hover_text("Foreground and background colours. Click one to edit it.");
            ui.vertical(|ui| {
                if ui.small_button("Swap").on_hover_text("Swap foreground and background  (X)").clicked() {
                    self.cmds.push(Cmd::SwapColors);
                }
                if ui.small_button("Reset").on_hover_text("Black on white  (D)").clicked() {
                    self.cmds.push(Cmd::DefaultColors);
                }
            });
        });

        ui.add_space(4.0);
        let mut chosen: Option<(Rgba, bool)> = None;
        // Pixel art is made with the palette first of all, so there it is
        // within reach however tall the toolbox is.
        let palette_first = self.pixel_mode() || self.active_doc().is_some_and(|d| d.state.indexed.is_some());
        if palette_first {
            chosen = self.palette_panel(ui);
            ui.add_space(6.0);
        }
        let look = self.look();
        let state = if self.ui.edit_bg { &mut self.ui.bg } else { &mut self.ui.fg };
        if self.ui.picker.show(ui, state, &look) {
            // The picker's numbers are the image's; the tools keep the
            // colour in terms that hold for every image.
            let own = state.rgba();
            let c = look.space.color_to_srgb(own);
            if self.ui.edit_bg {
                self.tools.bg = c;
            } else {
                self.tools.fg = c;
            }
            self.ui.hex = own.hex();
        }
        if !look.space.is_srgb() {
            ui.label(RichText::new(format!("in {}", look.space.name())).weak().small()).on_hover_text(
                "The pickers, their numbers and the hex code are in the colour space of the image in front, so every colour it can hold can be picked.",
            );
        }
        ui.add_space(4.0);

        ui.horizontal(|ui| {
            ui.label("Hex");
            let resp = ui.add(egui::TextEdit::singleline(&mut self.ui.hex).desired_width(72.0).font(egui::TextStyle::Monospace));
            if resp.lost_focus() {
                // The code is in the pickers' numbers, like the sliders.
                match Rgba::parse_hex(&self.ui.hex).map(|own| self.ui.picker_space.color_to_srgb(own)) {
                    Some(c) if self.ui.edit_bg => self.set_bg(c),
                    Some(c) => self.set_fg(c),
                    None => self.ui.hex = self.picked(if self.ui.edit_bg { self.tools.bg } else { self.tools.fg }).hex(),
                }
            }
        });

        if !self.tools.recent.is_empty() {
            ui.add_space(4.0);
            ui.label(RichText::new("Recent").weak().small());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(2.0);
                for &c in &self.tools.recent {
                    let r = swatch(ui, &self.screen, c, 20.0, false);
                    if r.clicked() {
                        chosen = Some((c, false));
                    } else if r.secondary_clicked() {
                        chosen = Some((c, true));
                    }
                }
            });
        }
        ui.add_space(4.0);
        if !palette_first && let Some(c) = self.palette_panel(ui) {
            chosen = Some(c);
        }
        match chosen {
            Some((c, true)) => self.set_bg(c),
            Some((c, false)) => self.set_fg(c),
            None => {}
        }
    }

    /// The palette in use, the list to choose another from, and the means
    /// to change one's own. Returns a colour that was clicked, and whether
    /// it was asked for as the background.
    fn palette_panel(&mut self, ui: &mut egui::Ui) -> Option<(Rgba, bool)> {
        if let Some(di) = self.active_doc_index().filter(|di| self.docs[*di].doc.state.indexed.is_some()) {
            return self.indexed_panel(ui, di);
        }
        let ctx = ui.ctx().clone();
        let builtin = Palette::builtin();
        let index = if self.ui.palette <= self.ui.palettes.len() { self.ui.palette } else { 0 };
        let own = index > 0;
        let mut change = None;
        let mut chosen = None;
        ui.horizontal(|ui| {
            let name = if own { self.ui.palettes[index - 1].name.as_str() } else { builtin.name.as_str() };
            egui::ComboBox::from_id_salt("specks-palette").selected_text(name).width(128.0).show_ui(ui, |ui| {
                if ui.selectable_label(!own, &builtin.name).clicked() {
                    change = Some(PaletteChange::Choose(0));
                }
                for (i, p) in self.ui.palettes.iter().enumerate() {
                    if ui.selectable_label(index == i + 1, &p.name).clicked() {
                        change = Some(PaletteChange::Choose(i + 1));
                    }
                }
            });
            ui.menu_button("Edit", |ui| {
                for (enabled, text, what) in [
                    (true, "New Palette", PaletteChange::New),
                    (true, "Duplicate", PaletteChange::Duplicate),
                    (own, "Rename…", PaletteChange::Rename),
                    (own, "Delete", PaletteChange::Delete),
                    (true, "Import…", PaletteChange::Import),
                    (true, "Export…", PaletteChange::Export),
                ] {
                    if matches!(what, PaletteChange::Import) {
                        ui.separator();
                    }
                    if ui.add_enabled(enabled, egui::Button::new(text)).clicked() {
                        change = Some(what);
                        ui.close();
                    }
                }
            })
            .response
            .on_hover_text("Make palettes of your own, or bring them in from files");
        });
        if let Some((text, focus)) = &mut self.ui.palette_rename {
            let resp = ui.add(egui::TextEdit::singleline(text).desired_width(f32::INFINITY).hint_text("Palette name"));
            if std::mem::take(focus) {
                resp.request_focus();
            }
            if resp.lost_focus() {
                let name = text.trim().to_owned();
                let taken = name == builtin.name || self.ui.palettes.iter().enumerate().any(|(i, p)| i + 1 != index && p.name == name);
                if own && !name.is_empty() && !taken && !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.ui.palettes[index - 1].name = name;
                } else if taken {
                    self.notify("Another palette already has that name");
                }
                self.ui.palette_rename = None;
            }
        }
        let colors = if own { &self.ui.palettes[index - 1].colors } else { &builtin.colors };
        let pick = self.ui.palette_pick.filter(|i| own && *i < colors.len());
        let mut clicked = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(1.0);
            for (i, &c) in colors.iter().enumerate() {
                let r = swatch(ui, &self.screen, c, 14.0, pick == Some(i)).on_hover_text(c.hex());
                if r.clicked() {
                    chosen = Some((c, false));
                    clicked = Some(i);
                } else if r.secondary_clicked() {
                    chosen = Some((c, true));
                    clicked = Some(i);
                }
            }
        });
        if colors.is_empty() {
            ui.weak("Nothing in it yet. + adds the foreground colour.");
        }
        if own {
            ui.horizontal(|ui| {
                if ui.small_button("+").on_hover_text("Add the foreground colour to this palette").clicked() {
                    change = Some(PaletteChange::AddForeground);
                }
                if ui.add_enabled(pick.is_some(), egui::Button::new("−").small()).on_hover_text("Remove the swatch last clicked").clicked()
                {
                    change = Some(PaletteChange::RemovePicked);
                }
                let set = ui.add_enabled(pick.is_some(), egui::Button::new("Set").small());
                if set.on_hover_text("Change the swatch last clicked to the foreground colour").clicked() {
                    change = Some(PaletteChange::SetPicked);
                }
            });
        }
        if clicked.is_some() {
            self.ui.palette_pick = clicked;
        }
        let fg = self.tools.fg;
        match change {
            None => {}
            Some(PaletteChange::Choose(i)) => {
                self.ui.palette = i;
                self.ui.palette_pick = None;
                self.ui.palette_rename = None;
            }
            Some(PaletteChange::New) => {
                self.add_palette(Palette { name: "My palette".to_owned(), colors: Vec::new() });
                self.ui.palette_rename = Some((self.current_palette().name.clone(), true));
            }
            Some(PaletteChange::Duplicate) => {
                let mut copy = self.current_palette().into_owned();
                copy.name.push_str(" copy");
                self.add_palette(copy);
            }
            Some(PaletteChange::Rename) => self.ui.palette_rename = Some((self.current_palette().name.clone(), true)),
            Some(PaletteChange::Delete) => {
                self.ui.palettes.remove(index - 1);
                self.ui.palette = 0;
                self.ui.palette_pick = None;
                self.ui.palette_rename = None;
            }
            Some(PaletteChange::Import) => self.ask_palette_file(&ctx, false),
            Some(PaletteChange::Export) => self.ask_palette_file(&ctx, true),
            Some(PaletteChange::AddForeground) => {
                let colors = &mut self.ui.palettes[index - 1].colors;
                match colors.iter().position(|c| c.to_rgb8() == fg.to_rgb8()) {
                    Some(i) => self.ui.palette_pick = Some(i),
                    None if colors.len() < crate::palette::MAX_COLORS => {
                        colors.push(fg);
                        self.ui.palette_pick = Some(colors.len() - 1);
                    }
                    None => self.notify("The palette is full"),
                }
            }
            Some(PaletteChange::RemovePicked) => {
                if let Some(i) = pick {
                    self.ui.palettes[index - 1].colors.remove(i);
                    self.ui.palette_pick = None;
                }
            }
            Some(PaletteChange::SetPicked) => {
                if let Some(i) = pick {
                    self.ui.palettes[index - 1].colors[i] = fg;
                }
            }
        }
        chosen
    }

    // -------------------------------------------------------------- right

    pub(super) fn right_panel(&mut self, ui: &mut egui::Ui) {
        egui::Panel::right("specks-right").resizable(false).exact_size(292.0).show(ui, |ui| {
            // Layers take the lower part; brushes get the rest.
            let wanted = self.ui.layers_height;
            let layers = egui::Panel::bottom("specks-layers").resizable(true).default_size(wanted).min_size(150.0).show(ui, |ui| {
                self.layers_panel(ui);
            });
            self.ui.layers_height = layers.response.rect.height();
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.ui.right_tab, RightTab::Brushes, "Brushes");
                ui.selectable_value(&mut self.ui.right_tab, RightTab::Settings, "Brush settings");
                ui.selectable_value(&mut self.ui.right_tab, RightTab::Tiles, "Tiles");
                ui.selectable_value(&mut self.ui.right_tab, RightTab::History, "History");
            });
            ui.separator();
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| match self.ui.right_tab {
                RightTab::Brushes => self.brush_presets(ui),
                RightTab::Settings => self.brush_settings(ui),
                RightTab::Tiles => self.tiles_panel(ui),
                RightTab::History => self.history_panel(ui),
            });
        });
    }

    /// The steps taken on the active image. Clicking one goes back (or
    /// forward again) to how the image was after it.
    fn history_panel(&mut self, ui: &mut egui::Ui) {
        let Some(d) = self.active_doc() else {
            ui.weak("No image is open.");
            return;
        };
        let depth = d.undo_depth();
        let start = if d.history_trimmed() { "(earlier steps forgotten)" } else { "(start)" };
        let steps: Vec<String> = std::iter::once(start).chain(d.undo_labels()).chain(d.redo_labels()).map(str::to_owned).collect();
        let key = (d.id, d.revision());
        let moved = std::mem::replace(&mut self.ui.history_seen, key) != key;
        let mut goto = None;
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
            for (i, label) in steps.iter().enumerate() {
                // Steps that have been undone wait below the current one, greyed.
                let text = if i > depth { RichText::new(label).weak().italics() } else { RichText::new(label) };
                let row = ui.add(egui::Button::selectable(i == depth, text).truncate());
                if i == depth && moved {
                    row.scroll_to_me(None);
                }
                if row.clicked() && i != depth {
                    goto = Some(i);
                }
            }
        });
        if steps.len() == 1 {
            ui.add_space(6.0);
            ui.weak("Each change to the image is listed here. Click a step to go back to it.");
        }
        if let Some(i) = goto {
            self.cmds.push(Cmd::HistoryGoto(i));
        }
    }

    fn brush_presets(&mut self, ui: &mut egui::Ui) {
        let current = self.tools.active_brush().name.clone();
        let mut chosen: Option<Brush> = None;
        let mut category = "";
        let mut index = 0;
        while index < self.ui.presets.len() {
            let cat = self.ui.presets[index].category;
            let end = self.ui.presets[index..].iter().position(|p| p.category != cat).map_or(self.ui.presets.len(), |n| index + n);
            if cat != category {
                category = cat;
                ui.add_space(2.0);
                ui.label(RichText::new(cat).strong());
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(4.0);
                for preset in &self.ui.presets[index..end] {
                    let brush = &preset.brush;
                    let (rect, resp) = ui.allocate_exact_size(THUMB, Sense::click());
                    let painter = ui.painter_at(rect);
                    match self.ui.thumbs.get(&brush.name) {
                        Some(tex) => {
                            let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                            painter.image(tex.id(), rect, uv, Color32::WHITE);
                        }
                        None => {
                            painter.rect_filled(rect, 0.0, color32(PAPER));
                        }
                    }
                    // The name sits on a scrim so it reads over any stroke.
                    let font = egui::FontId::proportional(11.0);
                    let galley = painter.layout_no_wrap(brush.name.clone(), font, Color32::from_gray(20));
                    let pad = vec2(3.0, 1.0);
                    let label =
                        Rect::from_min_size(rect.left_bottom() - vec2(0.0, galley.size().y + pad.y * 2.0), galley.size() + pad * 2.0);
                    painter.rect_filled(label, 0.0, Color32::from_rgba_unmultiplied(238, 236, 230, 215));
                    painter.galley(label.min + pad, galley, Color32::from_gray(20));
                    let selected = brush.name == current;
                    if selected {
                        painter.rect_stroke(rect, 2.0, egui::Stroke::new(2.0, ui.visuals().selection.bg_fill), egui::StrokeKind::Inside);
                    } else if resp.hovered() {
                        painter.rect_stroke(rect, 2.0, egui::Stroke::new(1.0, Color32::WHITE), egui::StrokeKind::Inside);
                    }
                    if resp
                        .on_hover_text(format!("{}\n{} engine: {}", brush.name, brush.engine.name(), brush.engine.description()))
                        .clicked()
                    {
                        chosen = Some(brush.clone());
                    }
                }
            });
            index = end;
        }
        if let Some(brush) = chosen {
            self.select_brush(brush);
        }
    }

    /// Load a preset into the slot it belongs to and pick the matching tool.
    fn select_brush(&mut self, brush: Brush) {
        if brush.erase {
            self.tools.eraser = brush;
            self.tools.tool = Tool::Eraser;
        } else {
            self.tools.brush = brush;
            // Shape tools keep going with the new brush.
            if !self.tools.tool.uses_brush() || self.tools.tool == Tool::Eraser {
                self.tools.tool = Tool::Brush;
            }
        }
    }

    fn brush_settings(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let erasing = self.tools.tool == Tool::Eraser;
        let ink = if erasing { INK } else { self.tools.fg };

        // A live sample of the brush as it is set right now.
        let brush = self.tools.active_brush().clone();
        let stale = self.ui.preview.as_ref().is_none_or(|(b, c, _)| *b != brush || c.to_rgb8() != ink.to_rgb8());
        if stale {
            let (w, h) = (544, 150);
            let doc = render_preview(&brush, w, h, ink, PAPER, false);
            let image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &flatten_rgba8(doc.source()));
            let tex = match self.ui.preview.take() {
                Some((_, _, mut tex)) => {
                    tex.set(image, egui::TextureOptions::LINEAR);
                    tex
                }
                None => ctx.load_texture("specks-brush-preview", image, egui::TextureOptions::LINEAR),
            };
            self.ui.preview = Some((brush, ink, tex));
        }
        if let Some((_, _, tex)) = &self.ui.preview {
            let width = ui.available_width().min(272.0);
            ui.add(egui::Image::new((tex.id(), vec2(width, width * 150.0 / 544.0))));
        }

        ui.spacing_mut().slider_width = 100.0;
        let mut save_preset = false;
        let mut reset = false;
        let has_doc = self.active_doc().is_some();
        let mut make_tip = None;
        let brush = self.tools.active_brush_mut();
        ui.horizontal(|ui| {
            ui.label("Name");
            ui.add(egui::TextEdit::singleline(&mut brush.name).desired_width(120.0));
            save_preset = ui.button("Save").on_hover_text("Add these settings to the brush list as a new preset").clicked();
            reset = ui.button("Reset").on_hover_text("Go back to the preset of this name").clicked();
        });
        ui.horizontal(|ui| {
            ui.label("Engine");
            egui::ComboBox::from_id_salt("brush-engine").selected_text(brush.engine.name()).width(150.0).height(400.0).show_ui(ui, |ui| {
                for kind in EngineKind::ALL {
                    ui.selectable_value(&mut brush.engine, kind, kind.name()).on_hover_text(kind.description());
                }
            });
        });
        ui.label(RichText::new(brush.engine.description()).weak().small());
        ui.add_space(4.0);

        let engine = brush.engine;
        let direct = engine.is_direct();
        // Engines that stamp a tip shape.
        let dabs = matches!(
            engine,
            EngineKind::Stamp | EngineKind::Airbrush | EngineKind::Smudge | EngineKind::Mixer | EngineKind::Blur | EngineKind::Clone
        );
        let section = |ui: &mut egui::Ui, title: &str, open: bool, body: &mut dyn FnMut(&mut egui::Ui)| {
            egui::CollapsingHeader::new(title).default_open(open).show(ui, |ui| body(ui));
        };

        section(ui, "Basics", true, &mut |ui| {
            size_slider(ui, &mut brush.size);
            percent(ui, &mut brush.opacity, "Opacity").on_hover_text("The most a single stroke can cover, however much it overlaps itself");
            if !matches!(engine, EngineKind::Smudge | EngineKind::Blur) {
                percent(ui, &mut brush.flow, "Flow").on_hover_text("Paint laid down by each dab; low values build up gradually");
            }
            percent(ui, &mut brush.smoothing, "Smoothing").on_hover_text("Steadies the line; higher values lag further behind the pen");
            if !direct {
                ui.horizontal(|ui| {
                    blend_combo(ui, "brush-blend", &mut brush.blend);
                    ui.label("Blend mode");
                });
                ui.checkbox(&mut brush.erase, "Erase").on_hover_text("Remove paint instead of adding it");
            }
        });

        match engine {
            EngineKind::Airbrush => section(ui, "Airbrush", true, &mut |ui| {
                ui.add(Slider::new(&mut brush.rate, 1.0..=120.0).text("Rate").suffix("/s"))
                    .on_hover_text("How fast paint builds while the pen rests");
            }),
            EngineKind::Bristle => section(ui, "Bristles", true, &mut |ui| {
                ui.add(Slider::new(&mut brush.bristles, 4..=400).logarithmic(true).text("Hairs"));
                ui.add(Slider::new(&mut brush.fibre_width, 0.5..=8.0).text("Hair width").suffix(" px"));
            }),
            EngineKind::Spray => section(ui, "Spray", true, &mut |ui| {
                ui.add(Slider::new(&mut brush.density, 0.5..=100.0).logarithmic(true).text("Density"));
                ui.add(Slider::new(&mut brush.particle_size, 0.005..=0.3).logarithmic(true).text("Drop size"));
                ui.add(Slider::new(&mut brush.rate, 1.0..=120.0).text("Rate").suffix("/s"));
            }),
            EngineKind::Sketch => section(ui, "Sketch", true, &mut |ui| {
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("sketch-mode").selected_text(brush.sketch.name()).show_ui(ui, |ui| {
                        for mode in SketchMode::ALL {
                            ui.selectable_value(&mut brush.sketch, mode, mode.name());
                        }
                    });
                    ui.label("Style");
                });
                ui.add(Slider::new(&mut brush.density, 1.0..=200.0).logarithmic(true).text("Density"));
                ui.add(Slider::new(&mut brush.fibre_width, 0.5..=6.0).text("Line width").suffix(" px"));
            }),
            EngineKind::Smudge | EngineKind::Blur => section(ui, engine.name(), true, &mut |ui| {
                percent(ui, &mut brush.strength, "Strength");
            }),
            EngineKind::Mixer => section(ui, "Wet paint", true, &mut |ui| {
                percent(ui, &mut brush.wetness, "Wetness").on_hover_text("How much the brush drags the paint already on the canvas");
                percent(ui, &mut brush.pickup, "Pick-up").on_hover_text("How fast the brush takes on the colours it passes over");
                percent(ui, &mut brush.strength, "Strength");
            }),
            _ => {}
        }

        if dabs || matches!(engine, EngineKind::Calligraphy | EngineKind::Bristle | EngineKind::Spray | EngineKind::Pixel) {
            section(ui, "Tip", true, &mut |ui| {
                if dabs || engine == EngineKind::Spray {
                    percent(ui, &mut brush.hardness, "Hardness");
                }
                if !matches!(engine, EngineKind::Calligraphy | EngineKind::Bristle) {
                    ui.add(Slider::new(&mut brush.spacing, 0.01..=2.0).logarithmic(true).text("Spacing"))
                        .on_hover_text("Distance between dabs, as a fraction of the brush size");
                }
                if engine != EngineKind::Pixel && engine != EngineKind::Spray {
                    ui.add(Slider::new(&mut brush.angle, -180.0..=180.0).text("Angle").suffix("°"));
                    ui.add(Slider::new(&mut brush.roundness, 0.03..=1.0).text("Roundness"));
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("brush-rotation").selected_text(brush.rotation.name()).show_ui(ui, |ui| {
                            for r in Rotation::ALL {
                                ui.selectable_value(&mut brush.rotation, r, r.name());
                            }
                        });
                        ui.label("Turns with");
                    });
                }
                if matches!(engine, EngineKind::Stamp | EngineKind::Smudge) {
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("brush-tip").selected_text(brush.tip.name()).show_ui(ui, |ui| {
                            for tip in Tip::ALL {
                                ui.selectable_value(&mut brush.tip, tip, tip.name());
                            }
                            if let Some(own) = &brush.own_tip {
                                ui.selectable_value(&mut brush.tip, Tip::Own, &own.name);
                            }
                        });
                        ui.label("Shape");
                    });
                    ui.horizontal(|ui| {
                        let tip = "Make a tip of a picture: of its dark parts, or of what is solid if some of it is clear. \
                                   GIMP brushes (.gbr) can be read too.";
                        if ui.button("From File…").on_hover_text(tip).clicked() {
                            make_tip = Some(true);
                        }
                        let tip = "Make a tip of what the selection holds of the image in front, or of all of it";
                        if ui.add_enabled(has_doc, egui::Button::new("From Image")).on_hover_text(tip).clicked() {
                            make_tip = Some(false);
                        }
                    });
                }
            });
        }

        section(ui, "Pen dynamics", true, &mut |ui| {
            if engine != EngineKind::Pixel {
                percent(ui, &mut brush.size_pressure, "Pressure → size");
            }
            percent(ui, &mut brush.flow_pressure, "Pressure → flow");
            if !direct {
                signed_percent(ui, &mut brush.size_speed, "Speed → size")
                    .on_hover_text("Positive: fast strokes get thinner. Negative: slow strokes get thinner.");
                signed_percent(ui, &mut brush.flow_speed, "Speed → flow");
            }
            if dabs {
                percent(ui, &mut brush.tilt_stretch, "Tilt → stretch")
                    .on_hover_text("Leaning the pen elongates the tip, like the side of a pencil");
            }
        });

        if matches!(engine, EngineKind::Stamp | EngineKind::Bristle | EngineKind::Spray) {
            section(ui, "Randomness", false, &mut |ui| {
                if engine == EngineKind::Stamp {
                    percent(ui, &mut brush.jitter_size, "Size");
                    percent(ui, &mut brush.jitter_angle, "Angle");
                    ui.add(Slider::new(&mut brush.scatter, 0.0..=2.0).text("Scatter"));
                    percent(ui, &mut brush.jitter_flow, "Flow");
                }
                percent(ui, &mut brush.jitter_hue, "Hue");
                percent(ui, &mut brush.jitter_sat, "Saturation");
                percent(ui, &mut brush.jitter_val, "Brightness");
            });
        }
        if engine == EngineKind::Stamp {
            section(ui, "Paper texture", false, &mut |ui| {
                percent(ui, &mut brush.grain, "Depth").on_hover_text("How strongly the paper's tooth shows through light strokes");
                ui.add(Slider::new(&mut brush.grain_scale, 0.25..=8.0).logarithmic(true).text("Scale"));
            });
        }
        brush.clamp_size();

        if let Some(file) = make_tip {
            self.cmds.push(Cmd::BrushTip { file });
        }
        if reset {
            let name = self.tools.active_brush().name.clone();
            match self.ui.presets.iter().find(|p| p.brush.name == name) {
                Some(p) => *self.tools.active_brush_mut() = p.brush.clone(),
                None => self.notify("No preset has this name."),
            }
        }
        if save_preset {
            let mut brush = self.tools.active_brush().clone();
            brush.erase |= erasing;
            if self.ui.presets.iter().any(|p| p.brush.name == brush.name) {
                // Never silently replace a preset: give the copy its own name.
                self.ui.custom_count += 1;
                brush.name = format!("{} {}", brush.name, self.ui.custom_count + 1);
                self.tools.active_brush_mut().name = brush.name.clone();
            }
            self.notify(format!("Added “{}” to the brush list", brush.name));
            self.ui.presets.push(Preset { category: MY_BRUSHES, brush });
        }
    }

    /// Render a couple of missing preset thumbnails per frame.
    pub(super) fn make_thumbnails(&mut self, ctx: &egui::Context) {
        let mut budget = 2;
        for preset in &self.ui.presets {
            let brush = &preset.brush;
            if self.ui.thumbs.contains_key(&brush.name) {
                continue;
            }
            if budget == 0 {
                ctx.request_repaint();
                break;
            }
            budget -= 1;
            // Twice the point size, so it stays sharp on dense screens.
            let (w, h) = ((THUMB.x * 2.0) as i32, (THUMB.y * 2.0) as i32);
            let doc = render_preview(brush, w, h, INK, PAPER, true);
            let image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &flatten_rgba8(doc.source()));
            let tex = ctx.load_texture(format!("specks-thumb-{}", brush.name), image, egui::TextureOptions::LINEAR);
            self.ui.thumbs.insert(brush.name.clone(), tex);
        }
    }

    // ------------------------------------------------------------- layers

    fn layers_panel(&mut self, ui: &mut egui::Ui) {
        let busy = !self.drag.is_none();
        let Some(di) = self.active_doc_index() else {
            ui.add_space(6.0);
            ui.label(RichText::new("Layers").strong());
            ui.label(RichText::new("No image open").weak());
            return;
        };
        let mut cmds = Vec::new();
        let keys = self.keymap.labels();
        let shortcut = |a: Action| keys.get(&a).map_or("", String::as_str);
        let doc = &mut self.docs[di].doc;
        let key = doc.id.wrapping_mul(1000).wrapping_add(doc.state.active as u64);
        let row = LayerRow::of(doc);

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Layers").strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add_enabled_ui(!busy, |ui| {
                    if ui.add_enabled(row.can_delete, egui::Button::new("Del")).on_hover_text("Delete the layer").clicked() {
                        cmds.push(Cmd::LayerDelete);
                    }
                    if ui.button("Dup").on_hover_text("Duplicate the layer  (Ctrl+J)").clicked() {
                        cmds.push(Cmd::LayerDuplicate);
                    }
                    if row.group && !row.several {
                        if ui.button("Ungroup").on_hover_text("Take the group apart, leaving its layers  (Ctrl+Shift+G)").clicked() {
                            cmds.push(Cmd::LayerUngroup);
                        }
                    } else if ui.button("Group").on_hover_text("Put the picked layers in a group  (Ctrl+G)").clicked() {
                        cmds.push(Cmd::LayerGroup);
                    }
                    if ui.button("New").on_hover_text("New layer above this one  (Ctrl+Shift+N)").clicked() {
                        cmds.push(Cmd::LayerAdd);
                    }
                });
            });
        });

        // Properties of the active layer. Edits become undo steps; a
        // slider being dragged collapses into one.
        ui.add_enabled_ui(!busy, |ui| {
            ui.spacing_mut().slider_width = 120.0;
            let layer = doc.active_layer();
            let (mut blend, mut opacity, mut lock, group) = (layer.blend, layer.opacity, layer.alpha_lock, layer.group);
            let adjust = layer.adjust;
            ui.horizontal(|ui| {
                if blend_combo(ui, "layer-blend", &mut blend) {
                    doc.checkpoint("Layer blend mode");
                    doc.for_picked(|l| l.blend = blend);
                }
                match group {
                    None if adjust.is_some() => {}
                    None => {
                        if ui.checkbox(&mut lock, "Lock alpha").on_hover_text("Paint only where the layer already has paint").clicked() {
                            doc.checkpoint("Lock alpha");
                            doc.for_picked(|l| l.alpha_lock = lock);
                        }
                    }
                    Some(mut g) => {
                        let hint = "Blend the group's layers among themselves only, not with what is below the group. \
                                    A group that is partly transparent, blended other than normally or masked always is.";
                        if ui.checkbox(&mut g.isolate, "Isolate").on_hover_text(hint).clicked() {
                            doc.checkpoint(if g.isolate { "Isolate group" } else { "Group not isolated" });
                            doc.active_layer_mut().group = Some(g);
                            doc.damage_all();
                        }
                    }
                }
                let mut clip = row.clip;
                let hint = "Show the layer only where the one below it has paint; several in a row can share one below them";
                if ui.add_enabled(row.clip || row.can_clip, egui::Checkbox::new(&mut clip, "Clip")).on_hover_text(hint).clicked() {
                    cmds.push(Cmd::LayerClip);
                }
            });
            if percent(ui, &mut opacity, "Opacity").changed() {
                doc.checkpoint_coalesced("Layer opacity", key);
                doc.for_picked(|l| l.opacity = opacity);
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if ui.add_enabled(row.can_up, egui::Button::new("▲")).on_hover_text("Move up, into and out of groups").clicked() {
                    cmds.push(Cmd::LayerMove(1));
                }
                if ui.add_enabled(row.can_down, egui::Button::new("▼")).on_hover_text("Move down, into and out of groups").clicked() {
                    cmds.push(Cmd::LayerMove(-1));
                }
                let merge = match (row.several, row.group) {
                    (true, _) => "Make the picked layers one  (Ctrl+E)",
                    (_, true) => "Make the group one layer  (Ctrl+E)",
                    _ => "Merge into the layer below  (Ctrl+E)",
                };
                if ui.add_enabled(row.can_merge, egui::Button::new("Merge")).on_hover_text(merge).clicked() {
                    cmds.push(Cmd::LayerMergeDown);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.menu_button("Mask", |ui| mask_items(ui, row, true, &shortcut, &mut cmds)).response.on_hover_text(
                        "A mask hides part of a layer without removing it: paint on the mask in black to hide, in white to show",
                    );
                    ui.menu_button("Adjust", |ui| adjustment_items(ui, true, &mut cmds)).response.on_hover_text(
                        "A new layer that changes the colours of everything below it, and can be set differently at any time",
                    );
                });
            });
            if row.mask {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label("Paint on");
                    // A group has no paint: its mask is all there is to paint on.
                    if !row.group && adjust.is_none() && ui.selectable_label(!row.editing_mask, "Layer").clicked() {
                        cmds.push(Cmd::MaskEdit(false));
                    }
                    if ui
                        .selectable_label(row.editing_mask, "Mask")
                        .on_hover_text("Black hides the layer, white shows it, greys in between")
                        .clicked()
                    {
                        cmds.push(Cmd::MaskEdit(true));
                    }
                    if !row.mask_on {
                        ui.label(RichText::new("· switched off").weak());
                    }
                });
            }
        });
        ui.separator();

        // Below the list, which so stays where it is as rows are picked.
        if let Some(mut effect) = doc.active_layer().adjust.filter(|e| e.kind().has_options() && !row.several) {
            egui::Panel::bottom("specks-adjust").show_separator_line(true).resizable(false).show(ui, |ui| {
                ui.add_space(4.0);
                ui.add_enabled_ui(!busy, |ui| {
                    ui.spacing_mut().slider_width = 110.0;
                    super::dialogs::effect_controls(ui, &mut effect, None);
                });
                ui.add_space(2.0);
            });
            doc.set_adjustment(effect);
        }

        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            // Rows inside a folded group are left out: this is how deep
            // the folded group is while its rows go by.
            let mut folded: Option<u8> = None;
            let modifiers = ui.input(|i| i.modifiers);
            // A click on a row picks it; with Ctrl or Shift, others stay picked.
            let click = |doc: &mut Document, index: usize| match (modifiers.command, modifiers.shift) {
                (true, _) => doc.pick_toggle(index),
                (_, true) => doc.pick_range(index),
                _ => doc.pick(index),
            };
            // Where each row is, to tell where one dragged would go.
            let mut places: Vec<(usize, Rect)> = Vec::new();
            // Top of the stack first, as it appears in the image.
            for index in (0..doc.state.layers.len()).rev() {
                let active = index == doc.state.active;
                let picked = doc.is_picked(index);
                let (id, visible, lock, opacity, blend, depth, group) = {
                    let l = &doc.state.layers[index];
                    (l.id, l.visible, l.alpha_lock, l.opacity, l.blend, l.depth, l.group)
                };
                if folded.is_some_and(|d| depth > d) {
                    continue;
                }
                folded = group.filter(|g| g.folded).map(|_| depth);
                let shown = doc.state.shown(index);
                let fill = match (active, picked) {
                    (true, _) => ui.visuals().selection.bg_fill.gamma_multiply(0.55),
                    (_, true) => ui.visuals().selection.bg_fill.gamma_multiply(0.3),
                    _ => Color32::TRANSPARENT,
                };
                let mut taken_hold = false;
                let frame = egui::Frame::NONE.fill(fill).corner_radius(3.0).inner_margin(egui::Margin::symmetric(4, 2));
                let whole = frame.show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.set_min_width(ui.available_width());
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let eye = egui::Button::new(if visible { "👁" } else { "–" }).min_size(vec2(24.0, 20.0)).frame(false);
                        if ui.add_enabled(!busy, eye).on_hover_text("Show or hide the layer").clicked() {
                            doc.checkpoint("Layer visibility");
                            if picked && row.several {
                                doc.for_picked(|l| l.visible = !visible);
                            } else {
                                doc.state.layers[index].visible = !visible;
                                doc.damage_all();
                            }
                        }
                        ui.add_space(depth as f32 * 14.0);
                        if doc.state.clip_base(index).is_some() {
                            ui.label(RichText::new("↳").weak()).on_hover_text("Clipped: shows only where the layer below has paint");
                        }
                        if let Some(g) = group {
                            let fold = egui::Button::new(if g.folded { "▶" } else { "▼" }).small().frame(false);
                            if ui.add(fold).on_hover_text("Show or hide what is in the group").clicked() {
                                if let Some(g) = &mut doc.state.layers[index].group {
                                    g.folded = !g.folded;
                                }
                                // A row that is folded away cannot stay the one worked on.
                                if !g.folded && !busy && (doc.state.unit_start(index)..index).contains(&doc.state.active) {
                                    doc.state.active = index;
                                    doc.edit_mask = false;
                                }
                            }
                        }
                        let renaming = self.ui.rename.as_ref().is_some_and(|(rid, _, _)| *rid == id);
                        if renaming {
                            let (_, text, focus) = self.ui.rename.as_mut().unwrap();
                            let resp = ui.add(egui::TextEdit::singleline(text).desired_width(150.0));
                            if *focus {
                                resp.request_focus();
                                *focus = false;
                            }
                            if resp.lost_focus() {
                                let (_, text, _) = self.ui.rename.take().unwrap();
                                let text = text.trim();
                                let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
                                if !cancelled && !text.is_empty() && text != doc.state.layers[index].name {
                                    doc.checkpoint("Rename layer");
                                    doc.state.layers[index].name = text.to_owned();
                                }
                            }
                        } else {
                            let name = doc.state.layers[index].name.clone();
                            let mut text = RichText::new(&name);
                            if group.is_some() {
                                text = text.strong();
                            }
                            if !shown {
                                text = text.weak();
                            }
                            let resp = ui.add(egui::Label::new(text).truncate().selectable(false).sense(Sense::click_and_drag()));
                            taken_hold |= resp.drag_started();
                            if resp.double_clicked() && !busy {
                                self.ui.rename = Some((id, name, true));
                            } else if resp.clicked() && !busy {
                                click(doc, index);
                            }
                            resp.on_hover_text(
                                "Click to select, double-click to rename, drag to put it elsewhere. Ctrl+click and Shift+click select several.",
                            );
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if doc.state.layers[index].vector.is_some() {
                                ui.label(RichText::new("shapes").small().weak())
                                    .on_hover_text("A layer of shapes: the Vector tab's tools draw and change them");
                            }
                            if let Some(effect) = &doc.state.layers[index].adjust {
                                ui.label(RichText::new("adjusts").small().weak())
                                    .on_hover_text(format!("{}: changes the colours of what is below it", effect.name()));
                            }
                            if doc.state.layers[index].map.is_some() {
                                ui.label(RichText::new("tiles").small().weak())
                                    .on_hover_text("A tilemap layer: built from the tiles in the Tiles panel");
                            }
                            if doc.state.layers[index].still && doc.state.animated() {
                                ui.label(RichText::new("still").small().weak()).on_hover_text("The same picture in every frame");
                            }
                            if let Some(mask) = &doc.state.layers[index].mask {
                                let edited = active && doc.editing_mask();
                                let resp = mask_chip(ui, mask, edited);
                                if resp.clicked() && !busy {
                                    doc.state.active = index;
                                    if ui.input(|i| i.modifiers.shift) {
                                        cmds.push(Cmd::MaskToggle);
                                    } else {
                                        doc.edit_mask = true;
                                    }
                                }
                                resp.on_hover_text("The layer's mask. Click to paint on it, Shift+click to switch it off or on.");
                            }
                            let mut notes = Vec::new();
                            if lock {
                                notes.push("α-lock".to_owned());
                            }
                            if group.is_some_and(|g| g.isolate) {
                                notes.push("isolated".to_owned());
                            }
                            if blend != BlendMode::Normal {
                                notes.push(blend.name().to_owned());
                            }
                            if opacity < 0.995 {
                                notes.push(format!("{:.0}%", opacity * 100.0));
                            }
                            if !notes.is_empty() {
                                ui.label(RichText::new(notes.join(" · ")).weak().small());
                            }
                            // Clicking the empty part of the row selects it too.
                            let rest = ui.available_size();
                            if rest.x > 4.0 {
                                let (_, resp) = ui.allocate_exact_size(rest, Sense::click_and_drag());
                                taken_hold |= resp.drag_started();
                                if resp.clicked() && !busy {
                                    click(doc, index);
                                }
                            }
                        });
                    });
                });
                places.push((index, whole.response.rect));
                if taken_hold && !busy {
                    if !doc.is_picked(index) {
                        doc.pick(index);
                    }
                    self.ui.layer_drag = true;
                }
            }
            if self.ui.layer_drag {
                self.ui.layer_drag = drag_rows(ui, doc, &places) && !busy;
            }
        });
        self.cmds.extend(cmds);
    }
}

/// Show where the rows being dragged would go, and put them there when the
/// button comes up. False once it has.
fn drag_rows(ui: &mut egui::Ui, doc: &mut Document, places: &[(usize, Rect)]) -> bool {
    let Some(at) = ui.input(|i| i.pointer.latest_pos()) else { return false };
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        return false;
    }
    let (Some((_, first)), Some((_, last))) = (places.first(), places.last()) else { return false };
    let line = |y: f32, depth: u8| {
        let x = first.left() + 28.0 + depth as f32 * 14.0;
        Rect::from_min_max(egui::pos2(x, y - 1.0), egui::pos2(first.right(), y + 1.0))
    };
    let (place, mark) = if at.y < first.top() {
        (Place { at: doc.state.layers.len(), depth: 0 }, line(first.top(), 0))
    } else if at.y > last.bottom() {
        (Place { at: 0, depth: 0 }, line(last.bottom() + 3.0, 0))
    } else {
        // Rows are a little apart: the gap belongs to the one above it.
        let &(index, rect) = places.iter().rev().find(|(_, r)| at.y >= r.top()).unwrap_or(&places[0]);
        let layer = &doc.state.layers[index];
        let down = (at.y - rect.top()) / rect.height();
        match layer.group {
            // Onto a group, or right under one that is open: into it.
            Some(g) if down > 0.3 && (down < 0.7 || !g.folded) => (Place { at: index, depth: layer.depth + 1 }, rect),
            _ if down < 0.5 => (Place { at: index + 1, depth: layer.depth }, line(rect.top() - 1.0, layer.depth)),
            _ => (Place { at: doc.state.unit_start(index), depth: layer.depth }, line(rect.bottom() + 1.0, layer.depth)),
        }
    };
    let colour = ui.visuals().selection.stroke.color;
    if mark.height() > 4.0 {
        ui.painter().rect_stroke(mark, 3.0, Stroke::new(2.0, colour), egui::StrokeKind::Inside);
    } else {
        ui.painter().rect_filled(mark, 1.0, colour);
    }
    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    // Near the edge of what shows of a long list, the rest comes past.
    let view = ui.clip_rect();
    let pull = if at.y < view.top() + 16.0 {
        4.0
    } else if at.y > view.bottom() - 16.0 {
        -4.0
    } else {
        0.0
    };
    if pull != 0.0 {
        ui.scroll_with_delta(vec2(0.0, pull));
        ui.ctx().request_repaint();
    }
    if ui.input(|i| i.pointer.any_down()) {
        return true;
    }
    doc.move_rows(place);
    false
}

/// A small picture of a layer's mask, for its row of the layer list:
/// framed when the mask is what is being painted on, struck through
/// when it is switched off.
fn mask_chip(ui: &mut egui::Ui, mask: &LayerMask, edited: bool) -> egui::Response {
    const CELLS: (i32, i32) = (8, 6);
    let (rect, resp) = ui.allocate_exact_size(vec2(26.0, 18.0), Sense::click());
    let inner = rect.shrink(2.0);
    let painter = ui.painter();
    let (w, h) = (mask.pixels.width(), mask.pixels.height());
    let cell = vec2(inner.width() / CELLS.0 as f32, inner.height() / CELLS.1 as f32);
    for j in 0..CELLS.1 {
        for i in 0..CELLS.0 {
            let (x, y) = ((2 * i + 1) * w / (2 * CELLS.0), (2 * j + 1) * h / (2 * CELLS.1));
            let grey = (mask_cover(mask.pixels.get(x, y)) * 255.0) as u8;
            let at = inner.min + vec2(i as f32 * cell.x, j as f32 * cell.y);
            painter.rect_filled(Rect::from_min_size(at, cell).expand(0.25), 0.0, Color32::from_gray(grey));
        }
    }
    let frame =
        if edited { Stroke::new(2.0, ui.visuals().selection.stroke.color) } else { Stroke::new(1.0, ui.visuals().weak_text_color()) };
    painter.rect_stroke(inner, 1.0, frame, egui::StrokeKind::Outside);
    if !mask.on {
        painter.line_segment([inner.left_bottom(), inner.right_top()], Stroke::new(2.0, Color32::from_rgb(220, 60, 50)));
    }
    resp
}
