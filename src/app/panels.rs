//! Menus, tool options, the toolbox and colour panel, brush presets and
//! settings, layers, and the status bar.

use super::{App, Cmd};
use crate::blend::BlendMode;
use crate::brush::{EngineKind, MAX_BRUSH_SIZE, MIN_BRUSH_SIZE};
use crate::color::Rgba;
use crate::colorspace::ColorSpace;
use crate::document::{Document, LayerMask, mask_cover};
use crate::filters::EffectKind;
use crate::gradient::{self, Fade, Mix, Ramp, Stop};
use crate::keymap::Action;
use crate::layers::{LABELS, Place};
use crate::palette::Palette;
use crate::resample::Turn;
use crate::seen::Seen;
use crate::selection::SelectOp;
use crate::symmetry::{MAX_COUNT, SymmetryKind};
use crate::tools::{Lassoing, Tool, ToolTab};
use eframe::egui::{self, Color32, Rect, RichText, Sense, Slider, Stroke, Vec2, vec2};

/// What the upper part of the right-hand panel shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RightTab {
    #[default]
    Brushes,
    Settings,
    Tiles,
    History,
}

pub(super) fn percent(ui: &mut egui::Ui, value: &mut f32, label: &str) -> egui::Response {
    ui.add(
        Slider::new(value, 0.0..=1.0)
            .text(label)
            .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
            .custom_parser(|s| s.trim().trim_end_matches('%').parse::<f64>().ok().map(|v| v / 100.0)),
    )
}

/// A slider running from −100% to 100%.
pub(super) fn signed_percent(ui: &mut egui::Ui, value: &mut f32, label: &str) -> egui::Response {
    ui.add(
        Slider::new(value, -1.0..=1.0)
            .text(label)
            .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
            .custom_parser(|s| s.trim().trim_end_matches('%').parse::<f64>().ok().map(|v| v / 100.0)),
    )
}

pub(super) fn size_slider(ui: &mut egui::Ui, value: &mut f32) -> egui::Response {
    ui.add(Slider::new(value, MIN_BRUSH_SIZE..=MAX_BRUSH_SIZE).logarithmic(true).text("Size").suffix(" px").max_decimals(1))
}

pub(super) fn blend_combo(ui: &mut egui::Ui, salt: &str, mode: &mut BlendMode) -> bool {
    let mut changed = false;
    egui::ComboBox::from_id_salt(salt).selected_text(mode.name()).width(108.0).height(760.0).show_ui(ui, |ui| {
        for m in BlendMode::ALL {
            if m.begins_a_kind() {
                ui.separator();
            }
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

/// How wide an opening in a line may be and still count as closed.
pub(super) fn bar_gap(ui: &mut egui::Ui, gap: &mut f32) {
    ui.label("Close gaps");
    ui.add(Slider::new(gap, 0.0..=100.0).logarithmic(true).smallest_positive(1.0).suffix(" px").max_decimals(0))
        .on_hover_text("Openings in the lines up to this wide count as closed");
}

fn bar_grow(ui: &mut egui::Ui, grow: &mut f32) {
    ui.label("Grow");
    ui.add(Slider::new(grow, 0.0..=50.0).logarithmic(true).smallest_positive(1.0).suffix(" px").max_decimals(0))
        .on_hover_text("Go this much further, under the lines, but not out on their other side");
}

pub(super) fn color32(c: Rgba) -> Color32 {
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
        let wet = self.docs.iter().any(|d| d.doc.is_wet());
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
                    if item(ui, has_doc, "Export a Copy…", key(Action::ExportCopy)) {
                        self.open_copy();
                    }
                    if item(ui, has_doc, "Export Each Layer…", key(Action::ExportLayers)) {
                        self.dialogs.apart = true;
                    }
                    if item(ui, has_doc, "Save for Print…", key(Action::SaveForPrint)) {
                        self.open_print();
                    }
                    if item(ui, has_doc, "Time-lapse…", key(Action::Timelapse)) {
                        self.dialogs.timelapse.open = true;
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
                    if item(ui, has_doc, "Copy What Is Seen", key(Action::CopyMerged)) {
                        cmds.push(Cmd::CopyMerged);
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
                    if item(ui, wet, "Dry Wet Paint", "") {
                        cmds.push(Cmd::Dry);
                    }
                    if item(ui, selected, "Fill From Around It…", key(Action::Mend)) {
                        cmds.push(Cmd::Mend);
                    }
                    ui.separator();
                    let recording = self.recording.is_some();
                    if item(ui, true, "Recorded Steps…", key(Action::Steps)) {
                        self.dialogs.steps.open = true;
                    }
                    if item(ui, recording || has_doc, if recording { "Stop Recording" } else { "Record Steps" }, key(Action::StepsRecord)) {
                        self.toggle_recording();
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
                    if item(ui, true, "Interface…", key(Action::Interface)) {
                        self.dialogs.interface = true;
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
                    if item(ui, has_doc && !row.shapes, "Make Shapes of Layer…", key(Action::LayerTrace)) {
                        cmds.push(Cmd::TraceDialog);
                    }
                    let clip = if row.clip { "Release From Layer Below" } else { "Clip to Layer Below" };
                    if item(ui, row.clip || row.can_clip, clip, key(Action::LayerClip)) {
                        cmds.push(Cmd::LayerClip);
                    }
                    ui.menu_button("Flip and Turn", |ui| {
                        for (how, name, action) in [
                            (Turn::Across, "Flip Horizontally", Action::LayerFlipH),
                            (Turn::Over, "Flip Vertically", Action::LayerFlipV),
                            (Turn::Right, "Turn 90° Clockwise", Action::LayerTurnCw),
                            (Turn::Left, "Turn 90° Anticlockwise", Action::LayerTurnCcw),
                        ] {
                            if item(ui, has_doc, name, key(action)) {
                                cmds.push(Cmd::LayerTurn(how));
                            }
                        }
                    });
                    if item(ui, has_doc, "Layer Effects…", key(Action::LayerEffects)) {
                        self.act(Action::LayerEffects);
                    }
                    if item(ui, has_doc, "Filters on the Layer…", key(Action::LayerFilters)) {
                        self.act(Action::LayerFilters);
                    }
                    ui.separator();
                    mask_items(ui, row, has_doc, &key, &mut cmds);
                    ui.separator();
                    let locked = self.active_doc().is_some_and(|d| d.active_layer().locked);
                    if item(ui, has_doc, if locked { "Unlock" } else { "Lock" }, key(Action::LayerLock))
                        && let Some(d) = self.active_doc_mut()
                    {
                        d.toggle_lock();
                    }
                    if item(ui, has_doc, "Colour Line Art…", key(Action::ColourLines)) {
                        self.dialogs.colouring.open = true;
                    }
                    ui.separator();
                    if item(ui, has_doc, "Comic Panels…", key(Action::ComicPanels)) {
                        self.open_panels();
                    }
                    let shapes = self.active_doc().is_some_and(|d| d.active_vector().is_some());
                    if item(ui, shapes, "Folders for Panels", key(Action::PanelFolders)) {
                        self.panel_folders();
                    }
                });
                let painting = self.active_doc().is_some_and(|d| d.state.quick_mask().is_some());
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
                    if item(ui, has_doc, "Colours…", key(Action::SelectColours)) {
                        cmds.push(Cmd::ColoursDialog);
                    }
                    if item(ui, has_doc, if painting { "Done Painting" } else { "Paint the Selection" }, key(Action::SelectPaint)) {
                        cmds.push(Cmd::PaintSelection);
                    }
                    ui.separator();
                    use super::reshape::ReshapeKind;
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
                    ui.separator();
                    let along = item(ui, selected, "Paint Along Its Edge", key(Action::SelectStroke));
                    if along {
                        cmds.push(Cmd::SelectStroke);
                    }
                    if item(ui, selected, "Make a Shape of It", key(Action::SelectToShape)) {
                        cmds.push(Cmd::SelectToShape);
                    }
                    if item(ui, selected, "Keep Selection…", key(Action::SelectKeep)) {
                        self.open_keep();
                    }
                    self.kept_menu(ui);
                });
                ui.menu_button("Animation", |ui| self.animation_menu(ui, &|a| key(a).to_owned()));
                ui.menu_button("Pixel", |ui| self.pixel_menu(ui, &|a| key(a).to_owned()));
                ui.menu_button("Filter", |ui| {
                    let repeat = self.last_effect.as_ref().map_or("Repeat Last".to_owned(), |e| format!("Repeat {}", e.name()));
                    if item(ui, has_doc && self.last_effect.is_some(), &repeat, key(Action::RepeatEffect)) {
                        cmds.push(Cmd::RepeatEffect);
                    }
                    ui.separator();
                    for kind in EffectKind::ALL {
                        if matches!(kind, EffectKind::Blur | EffectKind::Sharpen | EffectKind::Pixelate) {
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
                    if let Some(d) = self.active_doc_mut() {
                        super::pixel::repeat_items(ui, d);
                        ui.separator();
                    }
                    if ui.checkbox(&mut self.ui.pixel_grid, "Pixel Grid When Zoomed In").clicked() {
                        ui.close();
                    }
                    if ui.checkbox(&mut self.ui.tile_grid, "Tile Grid on Tilemap Layers").clicked() {
                        ui.close();
                    }
                    let held = [
                        (&mut self.ui.rulers, "Rulers", Action::Rulers),
                        (&mut self.ui.rulers_hold, "Keep to the Rulers", Action::RulersHold),
                    ];
                    for (on, name, action) in held {
                        if ui.add(egui::Checkbox::new(on, (name, egui::Atom::grow(), key(action)))).clicked() {
                            ui.close();
                        }
                    }
                    if ui
                        .checkbox(&mut self.ui.line_up, "Line Up What Is Moved")
                        .on_hover_text(
                            "Sides and middles join up with those of the canvas and of what else is on it. Hold Ctrl to move freely.",
                        )
                        .clicked()
                    {
                        ui.close();
                    }
                    if ui
                        .checkbox(&mut self.ui.timeline, "Timeline")
                        .on_hover_text("Shown in pixel mode, and for images with frames")
                        .clicked()
                    {
                        ui.close();
                    }
                    ui.menu_button("See Images", |ui| {
                        for seen in Seen::ALL {
                            if ui.radio(self.ui.seen == seen, seen.name()).on_hover_text(seen.hint()).clicked() {
                                self.ui.seen = seen;
                                ui.close();
                            }
                        }
                    });
                    let mut proofing = self.proof.is_some();
                    if ui
                        .checkbox(&mut proofing, "Proof Colours")
                        .on_hover_text("Show images as a printer or another screen would")
                        .clicked()
                    {
                        self.act(Action::ProofColors);
                        ui.close();
                    }
                    if item(ui, true, "Proof Setup…", key(Action::ProofSetup)) {
                        self.act(Action::ProofSetup);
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
                    ui.separator();
                    if item(ui, true, "Overview", key(Action::Overview)) {
                        self.dialogs.overview.open = true;
                    }
                    if item(ui, true, "Histogram", key(Action::Histogram)) {
                        self.dialogs.histogram.open = true;
                    }
                    if item(ui, true, "Colours That Go Together", key(Action::Harmony)) {
                        self.dialogs.harmony.open = true;
                    }
                    if item(ui, true, "Gradients", key(Action::Gradients)) {
                        self.dialogs.gradients.open = true;
                    }
                    if item(ui, true, "Mixing Pad", key(Action::MixingPad)) {
                        self.dialogs.pad.open = true;
                    }
                    if item(ui, true, "Brushes and Colours at the Pointer", key(Action::Wheel)) {
                        self.ui.wheel_asked = true;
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
                    if item(ui, true, "Find a Command…", key(Action::Find)) {
                        self.dialogs.finder.begin();
                    }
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
                    if brush.engine == EngineKind::Warp {
                        bar_percent(ui, "Strength", &mut brush.strength);
                    } else {
                        bar_percent(ui, "Opacity", &mut brush.opacity);
                    }
                    if !brush.is_direct() {
                        bar_percent(ui, "Flow", &mut brush.flow);
                    }
                    if tool != Tool::Eraser && !brush.is_direct() && !matches!(brush.engine, EngineKind::Retouch | EngineKind::Heal) {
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
                    if tool == Tool::Lasso {
                        for how in Lassoing::ALL {
                            ui.selectable_value(&mut opt.lasso, how, how.name()).on_hover_text(how.hint());
                        }
                        if opt.lasso == Lassoing::Edges {
                            ui.checkbox(&mut opt.sample_merged, "All layers")
                                .on_hover_text("Look for edges in the whole image rather than in the active layer alone");
                        }
                        ui.separator();
                    }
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
                        if opt.contiguous {
                            bar_gap(ui, &mut opt.gap);
                        }
                        if !whole {
                            bar_grow(ui, &mut opt.grow);
                        }
                        ui.checkbox(&mut opt.contiguous, "Contiguous")
                            .on_hover_text("Select only the connected area, not every similar pixel in the image");
                        ui.checkbox(&mut opt.sample_merged, "All layers")
                            .on_hover_text("Judge by the whole image rather than the active layer alone");
                    }
                    if self.lasso.is_some() {
                        ui.separator();
                        if ui.button("Finish").on_hover_text("Close the line and select what is inside  (Enter, or double-click)").clicked()
                        {
                            self.lasso_finish();
                        } else if ui.button("Cancel").on_hover_text("Give the line up  (Esc)").clicked() {
                            self.lasso = None;
                        }
                    }
                } else {
                    match tool {
                        Tool::Fill => {
                            let fill = &mut self.tools.fill;
                            ui.selectable_value(&mut fill.encircle, false, "Touch")
                                .on_hover_text("Fill the area that is clicked, and those like it that the pointer then goes over");
                            ui.selectable_value(&mut fill.encircle, true, "Encircle")
                                .on_hover_text("Draw round some areas to fill all that are closed within the line");
                            bar_percent(ui, "Opacity", &mut fill.opacity);
                            bar_percent(ui, "Tolerance", &mut fill.tolerance);
                            if fill.contiguous || fill.encircle {
                                bar_gap(ui, &mut fill.gap);
                            }
                            bar_grow(ui, &mut fill.grow);
                            if !fill.encircle {
                                ui.checkbox(&mut fill.contiguous, "Contiguous")
                                    .on_hover_text("Fill only the connected area, not every similar pixel in the image");
                            }
                            ui.checkbox(&mut self.tools.fill.sample_merged, "All layers")
                                .on_hover_text("Find the area's edges in the whole image rather than in the active layer alone");
                        }
                        Tool::Eyedropper => {
                            ui.checkbox(&mut self.tools.pick_merged, "All layers")
                                .on_hover_text("Pick the colour you see rather than what is on the active layer");
                        }
                        Tool::Transform => self.transform_options(ui),
                        Tool::Rulers => self.ruler_options(ui),
                        Tool::Crop => self.crop_options(ui),
                        Tool::Text => self.text_options(ui),
                        Tool::Arrange | Tool::Nodes | Tool::Pen | Tool::ShapeBox | Tool::ShapeOval | Tool::ShapeStar | Tool::Divide => {
                            self.vector_options(ui)
                        }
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
                    let hint = self.crop_hint().unwrap_or(tool.hint());
                    ui.add(egui::Label::new(RichText::new(hint).weak()).truncate());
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
                        let size = ui.label(format!("{} × {} px", d.width(), d.height()));
                        if let Some(ppi) = d.state.ppi {
                            size.on_hover_text(format!(
                                "{} on paper, at {ppi:.0} pixels to an inch",
                                crate::paper::told(d.width(), d.height(), ppi)
                            ));
                        }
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
                        if self.recording.is_some() {
                            let text = RichText::new("● Recording").color(Color32::from_rgb(255, 110, 100));
                            let label = egui::Label::new(text).sense(Sense::click());
                            if ui.add(label).on_hover_text("What you do is kept as steps. Click to see them.").clicked() {
                                self.dialogs.steps.open = true;
                            }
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
                        let deep = d.saves_deep();
                        let memory = d.memory_bytes();
                        let filming = d.recording.as_ref().is_some_and(|r| r.on);
                        self.proof_note(ui);
                        if self.ui.seen != Seen::Plain {
                            let note = RichText::new(self.ui.seen.name()).color(ui.visuals().warn_fg_color);
                            let tip = "Images are only shown like this. Click to see them as they are.";
                            if ui.add(egui::Label::new(note).sense(Sense::click())).on_hover_text(tip).clicked() {
                                self.ui.seen = Seen::Plain;
                            }
                        }
                        if deep {
                            ui.label("16-bit").on_hover_text("PNG, TIFF and OpenRaster files of this image keep 16 bits per channel");
                        }
                        ui.separator();
                        ui.label(format!("{:.0} MB", memory as f64 / (1024.0 * 1024.0)))
                            .on_hover_text("Memory used by this image's layers");
                        if filming {
                            ui.separator();
                            let rec = egui::Label::new(RichText::new("⏺ Rec").color(super::timelapse::RED)).sense(Sense::click());
                            if ui.add(rec).on_hover_text("How this image is painted is being recorded").clicked() {
                                self.dialogs.timelapse.open = true;
                            }
                        }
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
            Some(PaletteChange::Import) => self.ask_file(&ctx, super::dialogs::PathPurpose::ImportPalette),
            Some(PaletteChange::Export) => self.ask_file(&ctx, super::dialogs::PathPurpose::ExportPalette),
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
            // An adjustment with much to set needs the room, and gives it
            // back: each of these remembers a height of its own.
            let kind = self.active_doc().and_then(|d| d.active_layer().adjust.as_ref()).map(|e| e.kind());
            let (name, least) = match kind {
                Some(EffectKind::Curves | EffectKind::Inks | EffectKind::Mixer | EffectKind::Greys) => ("specks-layers-tall", 430.0),
                Some(EffectKind::Levels | EffectKind::GradientMap | EffectKind::Balance) => ("specks-layers-adjust", 340.0),
                _ => ("specks-layers", 150.0),
            };
            let layers = egui::Panel::bottom(name).resizable(true).default_size(wanted.max(least)).min_size(least).show(ui, |ui| {
                self.layers_panel(ui);
            });
            if name == "specks-layers" {
                self.ui.layers_height = layers.response.rect.height();
            }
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
        let pictures: Vec<String> = self.pictures().into_iter().map(|(_, name)| name).collect();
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
            let adjust = layer.adjust.is_some();
            ui.horizontal(|ui| {
                if blend_combo(ui, "layer-blend", &mut blend) {
                    doc.checkpoint("Layer blend mode");
                    doc.for_picked(|l| l.blend = blend);
                }
                match group {
                    None if adjust => {}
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
                    if !adjust
                        && ui
                            .button("fx")
                            .on_hover_text("Effects that follow what is on the layer: shadows, glows, outlines, bevels, gradients…")
                            .clicked()
                    {
                        self.dialogs.effects.open = !self.dialogs.effects.open;
                    }
                });
            });
            if row.mask && doc.active_layer().quick.is_none() {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label("Paint on");
                    // A group has no paint: its mask is all there is to paint on.
                    if !row.group && !adjust && ui.selectable_label(!row.editing_mask, "Layer").clicked() {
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

        let picked = std::cell::Cell::new(None);
        let aids = super::dialogs::Aids { histograms: None, gradients: &self.ui.gradients, pictures: Some((&pictures, &picked)) };
        // Below the list, which so stays where it is as rows are picked.
        if let Some(mut effect) = doc.active_layer().adjust.clone().filter(|e| e.kind().has_options() && !row.several) {
            egui::Panel::bottom("specks-adjust").show_separator_line(true).resizable(false).show(ui, |ui| {
                ui.add_space(4.0);
                ui.add_enabled_ui(!busy && !doc.locked(), |ui| {
                    ui.spacing_mut().slider_width = 98.0;
                    super::dialogs::effect_controls(ui, &mut effect, aids);
                });
                ui.add_space(2.0);
            });
            doc.set_adjustment(effect);
            if let Some(i) = picked.get() {
                cmds.push(Cmd::TakeColours(i));
            }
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
                let (id, visible, lock, opacity, blend, depth, group, label) = {
                    let l = &doc.state.layers[index];
                    (l.id, l.visible, l.alpha_lock, l.opacity, l.blend, l.depth, l.group, l.label)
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
                        if let Some((_, [r, g, b])) = (label as usize).checked_sub(1).and_then(|n| LABELS.get(n)) {
                            let (mark, _) = ui.allocate_exact_size(vec2(5.0, 16.0), Sense::hover());
                            ui.painter().rect_filled(mark, 2.0, Color32::from_rgb(*r, *g, *b));
                        }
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
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if doc.state.locked_at(index) {
                                let own = doc.state.layers[index].locked;
                                let text = RichText::new("🔒");
                                let padlock = egui::Label::new(if own { text } else { text.weak() }).selectable(false).sense(Sense::click());
                                let resp = ui.add(padlock).on_hover_text(if own { "Locked. Click to unlock." } else { "Locked with its group" });
                                if resp.clicked() && own && !busy {
                                    doc.checkpoint("Unlock layer");
                                    doc.state.layers[index].locked = false;
                                }
                            }
                            if doc.state.layers[index].vector.is_some() {
                                ui.label(RichText::new("shapes").small().weak())
                                    .on_hover_text("A layer of shapes: the Vector tab's tools draw and change them");
                            }
                            if let Some(effect) = &doc.state.layers[index].adjust {
                                ui.label(RichText::new("adjusts").small().weak())
                                    .on_hover_text(format!("{}: changes the colours of what is below it", effect.name()));
                            }
                            if let Some(style) = &doc.state.layers[index].style {
                                let text = RichText::new("fx").small();
                                let text = if style.on { text.strong() } else { text.weak().strikethrough() };
                                let names: Vec<&str> = style.looks.iter().filter(|l| l.on).map(|l| l.kind.name()).collect();
                                let hint = format!("Its effects: {}. Click to set them.", names.join(", "));
                                let resp = ui.add(egui::Label::new(text).selectable(false).sense(Sense::click())).on_hover_text(hint);
                                if resp.clicked() && !busy {
                                    click(doc, index);
                                    self.dialogs.effects.open = true;
                                }
                            }
                            if let Some(live) = &doc.state.layers[index].live {
                                let text = RichText::new("filters").small();
                                let text = if live.is_on() { text.strong() } else { text.weak().strikethrough() };
                                let names: Vec<&str> = live.list.iter().filter(|f| f.on).map(|f| f.effect.name()).collect();
                                let hint = format!("Shown through: {}. Click to set them.", names.join(", "));
                                let resp = ui.add(egui::Label::new(text).selectable(false).sense(Sense::click())).on_hover_text(hint);
                                if resp.clicked() && !busy {
                                    click(doc, index);
                                    self.dialogs.filters.open = true;
                                }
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
                            // The name has what room is left.
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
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
                                    let resp = resp.on_hover_text(
                                        "Click to select, double-click to rename, drag to put it elsewhere. Ctrl+click and Shift+click select several. \
                                         Right-click for more.",
                                    );
                                    if !busy {
                                        resp.context_menu(|ui| {
                                            // What is done goes for all that are picked, if it is one.
                                            if !doc.is_picked(index) {
                                                doc.pick(index);
                                            }
                                            row_menu(ui, doc);
                                        });
                                    }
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

/// What a right click on a row of the layer list offers.
fn row_menu(ui: &mut egui::Ui, doc: &mut Document) {
    let (locked, label) = (doc.active_layer().locked, doc.active_layer().label);
    if ui.button(if locked { "Unlock" } else { "Lock" }).clicked() {
        doc.toggle_lock();
        ui.close();
    }
    ui.separator();
    ui.label(RichText::new("Colour label").weak().small());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        for n in 0..=LABELS.len() {
            let (rect, resp) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
            let inner = rect.shrink(2.0);
            let name = match n.checked_sub(1).map(|n| LABELS[n]) {
                Some((name, [r, g, b])) => {
                    ui.painter().rect_filled(inner, 3.0, Color32::from_rgb(r, g, b));
                    name
                }
                None => {
                    let line = Stroke::new(1.0, ui.visuals().weak_text_color());
                    ui.painter().rect_stroke(inner, 3.0, line, egui::StrokeKind::Inside);
                    ui.painter().line_segment([inner.left_bottom(), inner.right_top()], line);
                    "None"
                }
            };
            if n == label as usize || resp.hovered() {
                ui.painter().rect_stroke(rect, 4.0, Stroke::new(1.5, ui.visuals().strong_text_color()), egui::StrokeKind::Inside);
            }
            if resp.on_hover_text(name).clicked() {
                doc.set_label(n as u8);
                ui.close();
            }
        }
    });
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
