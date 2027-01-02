//! The brushes to choose from, in their sets, and the settings of the one
//! in hand.

use super::curves::curve_edit;
use super::panels::{blend_combo, color32, percent, signed_percent, size_slider};
use super::{App, Cmd, dialogs};
use crate::brush::preview::render_preview;
use crate::brush::sets::{self, Found, Kind, Library};
use crate::brush::{
    Aim, Brush, Crossing, Cut, EngineKind, Ferrule, GrainMode, Link, Mark, Medium, Meld, Paints, Paper, Push, Rotation, ScatterWay, Second,
    Sensor, Sheet, SketchMode, Spread, Stick, Tip, TipColour, Tones, Touch, own,
};
use crate::color::Rgba;
use crate::composite::flatten_rgba8;
use crate::curve::Curve;
use crate::tools::Tool;
use eframe::egui::{self, Color32, Rect, RichText, Sense, Slider, Vec2, vec2};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Size of a brush's sample stroke in points.
const THUMB: Vec2 = vec2(124.0, 44.0);
const PAPER: Rgba = Rgba::rgb(0.93, 0.92, 0.9);
const PIGMENT: &str = "Mix like paint";
const PIGMENT_HINT: &str = "Blue and yellow make green, as they do with real paint; otherwise colours mix as light does";
const INK: Rgba = Rgba::rgb(0.12, 0.12, 0.14);

/// What came of reading files of brushes: each with its name.
pub(super) type Read = Vec<(PathBuf, Result<Vec<Found>, String>)>;

/// A choice of a few, with what it is for beside it.
fn choice<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    salt: &str,
    label: &str,
    value: &mut T,
    all: &[T],
    name: fn(T) -> &'static str,
) -> egui::Response {
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt(salt).selected_text(name(*value)).width(130.0).show_ui(ui, |ui| {
            for v in all {
                ui.selectable_value(value, *v, name(*v));
            }
        });
        ui.label(label);
    })
    .response
}

fn links_ui(ui: &mut egui::Ui, links: &mut Vec<Link>) {
    let mut gone = None;
    for (i, link) in links.iter_mut().enumerate() {
        ui.push_id(i, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let combo = |salt: &str, text: &str, width: f32| egui::ComboBox::from_id_salt(salt).selected_text(text).width(width);
                combo("from", link.from.name(), 88.0).show_ui(ui, |ui| {
                    for s in Sensor::ALL {
                        ui.selectable_value(&mut link.from, s, s.name());
                    }
                });
                ui.label("→");
                combo("to", link.to.name(), 88.0).height(420.0).show_ui(ui, |ui| {
                    for a in Aim::ALL {
                        ui.selectable_value(&mut link.to, a, a.name());
                    }
                });
                if ui.small_button("✕").on_hover_text("Take this away").clicked() {
                    gone = Some(i);
                }
            });
            let color = ui.visuals().text_color();
            let tip = "Click the line to put a point in, double-click a point to take it out, Ctrl+click it for a corner";
            curve_edit(ui, "curve", &mut link.curve, vec2(190.0, 84.0), color, |_, _| {}).on_hover_text(tip);
            percent(ui, &mut link.amount, "Amount");
            if let Some(unit) = link.from.unit() {
                let all = if link.from == Sensor::Time { 0.05..=30.0 } else { 1.0..=5000.0 };
                ui.add(Slider::new(&mut link.span, all).logarithmic(true).text("Lasts").suffix(unit));
                ui.checkbox(&mut link.again, "Again and again");
            }
            ui.add_space(4.0);
        });
    }
    if let Some(i) = gone {
        links.remove(i);
    }
    if links.len() < 32 && ui.button("Add").on_hover_text("Let something about the pen change something about the brush").clicked() {
        links.push(Link::default());
    }
}

fn grain_ui(ui: &mut egui::Ui, mode: &mut GrainMode) {
    let meld = match *mode {
        GrainMode::Tooth => None,
        GrainMode::Meld(m) | GrainMode::Press(m) => Some(m),
    };
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt("grain-mode").selected_text(meld.map_or("Tooth", Meld::name)).width(130.0).height(420.0).show_ui(
            ui,
            |ui| {
                if ui.selectable_label(meld.is_none(), "Tooth").clicked() {
                    *mode = GrainMode::Tooth;
                }
                for m in Meld::ALL {
                    if ui.selectable_label(meld == Some(m), m.name()).clicked() {
                        *mode = if matches!(mode, GrainMode::Press(_)) { GrainMode::Press(m) } else { GrainMode::Meld(m) };
                    }
                }
            },
        );
        ui.label("Meets the paint by");
    });
    if let Some(m) = meld {
        let mut press = matches!(mode, GrainMode::Press(_));
        if ui.checkbox(&mut press, "A light touch leaves less").changed() {
            *mode = if press { GrainMode::Press(m) } else { GrainMode::Meld(m) };
        }
    }
}

fn second_ui(ui: &mut egui::Ui, second: &mut Option<Box<Second>>, library: &Library) {
    let text = second.as_ref().map_or("None", |s| &s.brush.name).to_owned();
    ui.horizontal(|ui| {
        ui.menu_button(format!("{text} ⏷"), |ui| {
            if ui.button("None").clicked() {
                *second = None;
            }
            ui.separator();
            for set in &library.sets {
                let all: Vec<&Brush> = set.brushes.iter().filter(|b| b.engine == EngineKind::Stamp && !b.erase).collect();
                if all.is_empty() {
                    continue;
                }
                ui.menu_button(&set.name, |ui| {
                    egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                        for b in all {
                            if ui.button(&b.name).clicked() {
                                let brush = Brush { second: None, ..b.clone() };
                                let (meld, scale) = second.as_ref().map_or((Meld::Multiply, 1.0), |s| (s.meld, s.scale));
                                *second = Some(Box::new(Second { brush, meld, scale }));
                                ui.close();
                            }
                        }
                    });
                });
            }
        })
        .response
        .on_hover_text("A brush that paints along with this one and leaves only what both do");
    });
    if let Some(s) = second {
        choice(ui, "second-meld", "Meets the first by", &mut s.meld, &Meld::ALL, Meld::name);
        ui.add(Slider::new(&mut s.scale, 0.05..=10.0).logarithmic(true).text("Size beside it").suffix("×"));
        ui.add(Slider::new(&mut s.brush.spacing, 0.01..=10.0).logarithmic(true).text("Spacing"));
        ui.add(Slider::new(&mut s.brush.scatter, 0.0..=10.0).logarithmic(true).smallest_positive(0.01).text("Scatter"));
    }
}

/// What the list was asked to do.
pub(super) enum Ask {
    Use(usize, usize),
    Copy(usize, usize),
    Drop(usize, usize),
    Export(usize),
    Rename(usize, String),
    Remove(usize),
}

impl App {
    pub(super) fn brush_presets(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let filter = egui::TextEdit::singleline(&mut self.ui.brush_filter).hint_text("Find a brush").desired_width(120.0);
            ui.add(filter);
            if !self.ui.brush_filter.is_empty() && ui.small_button("✕").on_hover_text("Show all").clicked() {
                self.ui.brush_filter.clear();
            }
            let tip = "Add brushes from files: of Krita (.bundle, .kpp), Photoshop (.abr), Procreate (.brush, .brushset), GIMP (.gbr, .gih), or sets saved from here. \
                       Files can also be dropped on the window.";
            if ui.button("Import…").on_hover_text(tip).clicked() {
                self.cmds.push(Cmd::ImportBrushes);
            }
        });
        let filter = self.ui.brush_filter.trim().to_lowercase();
        let current = self.tools.active_brush().name.clone();
        // The set it came from, or the first that has it.
        let has = |set: &sets::BrushSet| set.brushes.iter().any(|b| b.name == current);
        let all = &self.ui.library.sets;
        let current_set = all.iter().position(|s| s.name == self.ui.brush_set && has(s)).or_else(|| all.iter().position(has));
        let mut ask = None;
        let mut nothing = true;
        for (si, set) in self.ui.library.sets.iter().enumerate() {
            let shown: Vec<(usize, &Brush)> =
                set.brushes.iter().enumerate().filter(|(_, b)| b.name.to_lowercase().contains(&filter)).collect();
            if shown.is_empty() {
                continue;
            }
            nothing = false;
            let fresh = self.ui.open_set.as_ref() == Some(&set.name);
            let mut title = RichText::new(&set.name).strong();
            if set.kind == Kind::Added {
                title = RichText::new(format!("{} ({})", set.name, shown.len())).strong();
            }
            let mut header = egui::CollapsingHeader::new(title)
                .id_salt(("brush-set", &set.name, filter.is_empty()))
                .default_open(!filter.is_empty() || set.kind != Kind::Added);
            if fresh {
                header = header.open(Some(true));
            }
            let response = header.show_unindented(ui, |ui| {
                if set.kind != Kind::BuiltIn && filter.is_empty() {
                    set_row(ui, si, set, &mut self.ui.set_rename, &mut self.ui.set_remove, &mut ask);
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::splat(4.0);
                    for (bi, brush) in shown {
                        let (rect, resp) = ui.allocate_exact_size(THUMB, Sense::click());
                        if !ui.is_rect_visible(rect) {
                            continue;
                        }
                        let painter = ui.painter_at(rect);
                        match self.ui.thumbs.get(&thumb_key(&set.name, &brush.name)) {
                            Some(tex) => {
                                let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                                painter.image(tex.id(), rect, uv, Color32::WHITE);
                            }
                            None => {
                                painter.rect_filled(rect, 0.0, color32(PAPER));
                                self.ui.thumbs_wanted.push((si, bi));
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
                        if brush.name == current && current_set == Some(si) {
                            let stroke = egui::Stroke::new(2.0, ui.visuals().selection.bg_fill);
                            painter.rect_stroke(rect, 2.0, stroke, egui::StrokeKind::Inside);
                        } else if resp.hovered() {
                            painter.rect_stroke(rect, 2.0, egui::Stroke::new(1.0, Color32::WHITE), egui::StrokeKind::Inside);
                        }
                        if resp.clicked() {
                            ask = Some(Ask::Use(si, bi));
                        }
                        resp.context_menu(|ui| {
                            if ui.button("Copy to My Brushes").clicked() {
                                ask = Some(Ask::Copy(si, bi));
                            }
                            let key = thumb_key(&set.name, &brush.name);
                            let mut on = self.ui.ring_brushes.contains(&key);
                            let hint = "It always has a place in the ring that Shift+W opens at the pen";
                            if ui.checkbox(&mut on, "In the Pop-up Ring").on_hover_text(hint).changed() {
                                self.ui.ring_brushes.retain(|k| *k != key);
                                if on {
                                    self.ui.ring_brushes.push(key);
                                }
                            }
                            if set.kind != Kind::BuiltIn && ui.button("Remove").clicked() {
                                ask = Some(Ask::Drop(si, bi));
                            }
                        });
                        resp.on_hover_text(format!("{}\n{} engine: {}", brush.name, brush.engine.name(), brush.engine.description()));
                    }
                });
            });
            if fresh {
                response.header_response.scroll_to_me(Some(egui::Align::TOP));
            }
        }
        self.ui.open_set = None;
        if nothing {
            ui.add_space(6.0);
            ui.weak("No brush has this in its name.");
        }
        if let Some(ask) = ask {
            self.brush_ask(ask);
        }
    }

    pub(super) fn brush_ask(&mut self, ask: Ask) {
        let library = &mut self.ui.library;
        let kept = match ask {
            Ask::Use(si, bi) => {
                self.ui.brush_set = library.sets[si].name.clone();
                let brush = library.sets[si].brushes[bi].clone();
                self.brush_used(&self.ui.brush_set.clone(), &brush.name);
                self.select_brush(brush);
                return;
            }
            Ask::Export(si) => {
                self.cmds.push(Cmd::ExportBrushes(si));
                return;
            }
            Ask::Copy(si, bi) => {
                let brush = library.sets[si].brushes[bi].clone();
                let (name, result) = library.add_mine([brush]);
                self.notify(format!("Added “{name}” to your brushes"));
                result
            }
            Ask::Drop(si, bi) => library.remove_brush(si, bi),
            Ask::Rename(si, name) => library.rename(si, &name),
            Ask::Remove(si) => library.remove(si),
        };
        self.ui.thumbs.clear();
        self.brushes_kept(kept);
    }

    /// Tell if a change to the sets could not be written.
    pub(super) fn brushes_kept(&mut self, result: Result<(), String>) {
        if let Err(e) = result {
            self.dialogs.error = Some(format!("The change to the brushes could not be saved:\n{e}."));
        }
    }

    /// Load a brush into the slot it belongs to and pick the matching tool.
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

    // ------------------------------------------------------------ files

    /// Read files of brushes, which can take a moment, and add what is in
    /// them when it is there.
    pub(super) fn import_brushes(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        self.notify(match &paths[..] {
            [one] => format!("Reading the brushes in {}…", one.file_name().unwrap_or_default().to_string_lossy()),
            all => format!("Reading {} files of brushes…", all.len()),
        });
        let (tx, ctx) = (self.brushes_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let read = paths.into_iter().map(|p| (sets::read(&p), p)).map(|(r, p)| (p, r)).collect();
            let _ = tx.send(read);
            ctx.request_repaint();
        });
    }

    pub(super) fn poll_brushes(&mut self) {
        while let Ok(read) = self.brushes_rx.try_recv() {
            self.add_brushes(read);
        }
    }

    fn add_brushes(&mut self, read: Read) {
        let mut notes = Vec::new();
        let mut sets: Vec<Found> = Vec::new();
        let mut single: Vec<Brush> = Vec::new();
        for (path, result) in read {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let alone = matches!(
                path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase().as_str(),
                "kpp" | "brush" | "gbr" | "gih"
            );
            match result {
                Ok(found) => {
                    for mut f in found {
                        notes.append(&mut f.notes);
                        // Files of one brush each go together.
                        if alone { single.append(&mut f.brushes) } else { sets.push(f) }
                    }
                }
                Err(e) => notes.push(format!("{name} could not be read: {e}")),
            }
        }
        let mut count = single.len();
        let several = sets.len() + usize::from(!single.is_empty());
        let mut kept = Ok(());
        let mut first = None;
        if !single.is_empty() {
            kept = self.ui.library.add_mine(single).1;
            first = Some(sets::MINE.to_owned());
        }
        for set in sets {
            count += set.brushes.len();
            let (i, result) = self.ui.library.add(&set.name, set.brushes);
            kept = kept.and(result);
            first.get_or_insert(self.ui.library.sets[i].name.clone());
        }
        if let Some(first) = first {
            let more = if several > 1 { " and others" } else { "" };
            self.notify(format!("Added {count} brush{} under “{first}”{more}", if count == 1 { "" } else { "es" }));
            self.ui.open_set = Some(first);
            self.ui.brush_filter.clear();
            self.ui.right_tab = super::panels::RightTab::Brushes;
            self.ui.show_panels = true;
        }
        self.ui.thumbs.clear();
        self.brushes_kept(kept);
        if !notes.is_empty() {
            let title = match count {
                0 => "No brushes were added".to_owned(),
                1 => "1 brush was added, but not all could be brought over".to_owned(),
                n => format!("{n} brushes were added, but not all could be brought over"),
            };
            self.dialogs.notes = Some(dialogs::Notes { title, lines: notes });
        }
    }

    pub(super) fn paper_from_file(&mut self, path: &Path) {
        let name = path.file_stem().and_then(|n| n.to_str()).unwrap_or("Paper");
        let read = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pat")) {
            std::fs::read(path).map_err(|e| e.to_string()).and_then(|b| crate::gimp::read_pat(&b))
        } else {
            crate::io::load_noted(path, 0).map(|(d, _)| (name.to_owned(), own::Picture::of(&d)))
        };
        match read.and_then(|(name, picture)| Paper::from_picture(&name, &picture, |v| v)) {
            Ok(paper) => {
                let brush = self.tools.active_brush_mut();
                brush.paper = Some(Arc::new(paper));
                if brush.grain == 0.0 {
                    brush.grain = 0.7;
                }
            }
            Err(e) => self.dialogs.error = Some(format!("Could not make paper from {}:\n{e}.", path.display())),
        }
    }

    // --------------------------------------------------------- settings

    pub(super) fn brush_settings(&mut self, ui: &mut egui::Ui) {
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
        let mut update = false;
        let mut reset = false;
        let mine = &self.ui.library.sets[self.ui.library.mine()];
        let own = self.ui.brush_set == mine.name && mine.brushes.iter().any(|b| b.name == self.tools.active_brush().name);
        let has_doc = self.active_doc().is_some();
        let mut make_tip = None;
        let mut make_paper = false;
        let library = &self.ui.library;
        let brush = self.tools.active_brush_mut();
        ui.horizontal(|ui| {
            ui.label("Name");
            ui.add(egui::TextEdit::singleline(&mut brush.name).desired_width(120.0));
            if own {
                update = ui.button("Save").on_hover_text("Change the brush of this name in the list").clicked();
                save_preset = ui.button("Copy").on_hover_text("Add these settings to the brush list as another brush").clicked();
            } else {
                save_preset = ui.button("Save").on_hover_text("Add these settings to your brushes in the list").clicked();
            }
            reset = ui.button("Reset").on_hover_text("Go back to the brush of this name in the list").clicked();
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
        let direct = brush.is_direct();
        // Engines that stamp a tip shape.
        let dabs = matches!(
            engine,
            EngineKind::Stamp
                | EngineKind::Airbrush
                | EngineKind::Smudge
                | EngineKind::Mixer
                | EngineKind::Blur
                | EngineKind::Sharpen
                | EngineKind::Hatch
                | EngineKind::Warp
                | EngineKind::Clone
                | EngineKind::Heal
                | EngineKind::Retouch
        );
        let section = |ui: &mut egui::Ui, title: &str, open: bool, body: &mut dyn FnMut(&mut egui::Ui)| {
            egui::CollapsingHeader::new(title).default_open(open).show(ui, |ui| body(ui));
        };

        section(ui, "Basics", true, &mut |ui| {
            size_slider(ui, &mut brush.size);
            // What pushes the picture about covers nothing.
            let covers = engine != EngineKind::Warp;
            if covers {
                percent(ui, &mut brush.opacity, "Opacity")
                    .on_hover_text("The most a single stroke can cover, however much it overlaps itself");
            }
            if !matches!(engine, EngineKind::Smudge | EngineKind::Blur | EngineKind::Sharpen | EngineKind::Warp) {
                percent(ui, &mut brush.flow, "Flow").on_hover_text("Paint laid down by each dab; low values build up gradually");
            }
            percent(ui, &mut brush.smoothing, "Smoothing").on_hover_text("Steadies the line; higher values lag further behind the pen");
            let hand = &mut brush.hand;
            ui.add(Slider::new(&mut hand.string, 0.0..=200.0).text("String").suffix(" px").max_decimals(0))
                .on_hover_text("The brush hangs behind the pen on a string this long on the screen: it only goes where it is pulled, so wobbles do nothing and corners can be sharp");
            percent(ui, &mut hand.after, "Even out after")
                .on_hover_text("Smooths the stroke once you lift the pen; its ends and corners stay");
            if !direct {
                if !matches!(engine, EngineKind::Retouch | EngineKind::Heal) {
                    ui.horizontal(|ui| {
                        blend_combo(ui, "brush-blend", &mut brush.blend);
                        ui.label("Blend mode");
                    });
                }
                ui.checkbox(&mut brush.erase, "Erase").on_hover_text("Remove paint instead of adding it");
                // Those that work out what paint does need no help with it.
                if !matches!(engine, EngineKind::Stick | EngineKind::Hairs | EngineKind::Water | EngineKind::Nib) {
                    percent(ui, &mut brush.wet_edge, "Wet edges").on_hover_text("Paint runs to the edges of the stroke and thins within");
                }
            }
            if covers {
                for (at, name) in ["Point at the start", "Point at the end"].into_iter().enumerate() {
                    let slider = Slider::new(&mut brush.hand.taper[at], 0.0..=1000.0).logarithmic(true).smallest_positive(1.0);
                    ui.add(slider.text(name).suffix(" px").max_decimals(0))
                        .on_hover_text("Over how much of it the stroke goes between nothing and its full width, whatever the pressure");
                }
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
            EngineKind::Hatch => section(ui, "Lines", true, &mut |ui| {
                ui.add(Slider::new(&mut brush.gap, 2.0..=100.0).logarithmic(true).text("Apart").suffix(" px"));
                ui.add(Slider::new(&mut brush.fibre_width, 0.5..=50.0).logarithmic(true).text("Line width").suffix(" px"));
                choice(ui, "crossing", "Lines", &mut brush.crossing, &Crossing::ALL, Crossing::name);
                if brush.links.iter().any(|l| l.to == Aim::Gap) {
                    ui.add(Slider::new(&mut brush.divide, 1..=7).text("Steps"))
                        .on_hover_text("How many steps there are from far apart to close, each half the one before");
                }
            }),
            EngineKind::Grid => section(ui, "Grid", true, &mut |ui| {
                choice(ui, "grid-mark", "Marks", &mut brush.mark, &Mark::ALL, Mark::name);
                ui.add(Slider::new(&mut brush.divide, 1..=16).text("Across a cell"))
                    .on_hover_text("How many marks there are across each cell");
                ui.add(Slider::new(&mut brush.roundness, 0.1..=1.0).text("Height")).on_hover_text("Of a cell, against its width");
                percent(ui, &mut brush.margin, "Bare").on_hover_text("How much of each cell is left round the mark");
                if brush.mark == Mark::Line {
                    ui.add(Slider::new(&mut brush.fibre_width, 0.5..=20.0).text("Line width").suffix(" px"));
                }
                ui.checkbox(&mut brush.from_image, "Colours from the image")
                    .on_hover_text("Each mark takes the colour the image has there, which makes the image coarse");
            }),
            EngineKind::Curve => section(ui, "Curves", true, &mut |ui| {
                ui.add(Slider::new(&mut brush.reach, 20.0..=1000.0).logarithmic(true).text("Go back").suffix(" px"));
                ui.add(Slider::new(&mut brush.gap, 2.0..=50.0).logarithmic(true).text("Apart").suffix(" px"));
                percent(ui, &mut brush.strength, "Curves").on_hover_text("How much they cover, beside the stroke itself");
                ui.checkbox(&mut brush.taut, "Taut").on_hover_text("They keep closer to the straight line");
                ui.checkbox(&mut brush.spine, "Draw the stroke too");
            }),
            EngineKind::Thread => section(ui, "Threads", true, &mut |ui| {
                ui.add(Slider::new(&mut brush.bristles, 1..=400).logarithmic(true).text("Threads"));
                ui.add(Slider::new(&mut brush.fibre_width, 0.5..=8.0).text("Line width").suffix(" px"));
                ui.add(Slider::new(&mut brush.pull, 0.05..=20.0).logarithmic(true).text("Pull"))
                    .on_hover_text("How firmly they follow the pen");
                ui.add(Slider::new(&mut brush.fan, 1.0..=20.0).logarithmic(true).text("Fan")).on_hover_text("How much they differ in that");
                percent(ui, &mut brush.swing, "Swing").on_hover_text("How far they go on past the pen and back");
            }),
            EngineKind::Smudge | EngineKind::Blur | EngineKind::Sharpen => section(ui, engine.name(), true, &mut |ui| {
                percent(ui, &mut brush.strength, "Strength");
                if engine == EngineKind::Smudge {
                    percent(ui, &mut brush.paint, "Own colour").on_hover_text("How much of the colour in hand the brush adds");
                    ui.checkbox(&mut brush.dull, "Drag one colour")
                        .on_hover_text("Take the colour under the middle of the brush along, not the paint as it lies");
                    ui.checkbox(&mut brush.pigment, PIGMENT).on_hover_text(PIGMENT_HINT);
                }
            }),
            EngineKind::Retouch => section(ui, "Retouch", true, &mut |ui| {
                choice(ui, "retouch-touch", "Does", &mut brush.touch, &Touch::ALL, Touch::name);
                if matches!(brush.touch, Touch::Lighten | Touch::Darken) {
                    choice(ui, "retouch-tones", "Mostly to", &mut brush.tones, &Tones::ALL, Tones::name);
                }
            }),
            EngineKind::Clone | EngineKind::Heal => section(ui, "Copies", true, &mut |ui| {
                if engine == EngineKind::Heal {
                    ui.checkbox(&mut brush.find, "Finds where to copy from")
                        .on_hover_text("Look for the place most like what is round the stroke. Otherwise Ctrl+click sets it.");
                }
                ui.checkbox(&mut brush.from_all, "From all layers")
                    .on_hover_text("Copy what the whole image shows, so that the stroke can go onto an empty layer of its own");
            }),
            EngineKind::Warp => section(ui, "Warp", true, &mut |ui| {
                choice(ui, "warp-push", "Does", &mut brush.push, &Push::ALL, Push::name);
                percent(ui, &mut brush.strength, "Strength")
                    .on_hover_text("Pushing along: how much of the pen's way the picture goes. Otherwise: how fast it happens");
            }),
            EngineKind::Stick => section(ui, "Stick", true, &mut |ui| {
                let stick = &mut brush.stick;
                choice(ui, "stick-medium", "Made of", &mut stick.medium, &Medium::ALL, Medium::name);
                let mut grade = Slider::new(&mut stick.grade, -9.0..=9.0).step_by(1.0).text("Softness");
                if stick.medium == Medium::Graphite {
                    grade = grade.custom_formatter(|v, _| Stick::grade_name(v as f32));
                }
                ui.add(grade).on_hover_text("Softer ones leave more behind and get darker; they also crush more easily and fill the paper");
                ui.add(Slider::new(&mut stick.force, 0.2..=12.0).logarithmic(true).text("Force").suffix(" N"))
                    .on_hover_text("How hard it is pressed down at full pen pressure, in newtons. A larger end spreads it out more.");
                ui.add(Slider::new(&mut stick.point, 5.0..=45.0).text("Point").suffix("°")).on_hover_text(
                    "Half the angle it is sharpened to. The size is how wide its end has worn; leaning it over makes that longer.",
                );
            }),
            EngineKind::Hairs => section(ui, "Hairs and paint", true, &mut |ui| {
                let hairs = &mut brush.hairs;
                choice(ui, "hairs-shape", "Shape", &mut hairs.shape, &Ferrule::ALL, Ferrule::name);
                percent(ui, &mut hairs.load, "Paint").on_hover_text("How much paint it takes up. With little it soon runs dry and catches only the high places; with none it only moves what is there");
                percent(ui, &mut hairs.body, "Body")
                    .on_hover_text("How thick the paint is: from ink, over gouache, to oil straight from the tube");
                percent(ui, &mut hairs.wet, "Wet canvas")
                    .on_hover_text("How wet the paint is that is on the layer already: the brush takes it up and mixes with it");
                percent(ui, &mut hairs.relief, "Ridges")
                    .on_hover_text("How strongly the light, from the upper left, shows how thick the paint lies");
                ui.add(Slider::new(&mut hairs.count, 8..=300).logarithmic(true).text("Tufts"));
                ui.add(Slider::new(&mut hairs.length, 0.3..=4.0).logarithmic(true).text("Length"))
                    .on_hover_text("How long the hairs are, in widths of the brush. Long ones trail further behind the hand");
                ui.add(Slider::new(&mut hairs.friction, 0.0..=1.0).text("Friction"))
                    .on_hover_text("How hard the tips hold on to the canvas before the hand pulls them along");
            }),
            EngineKind::Water => section(ui, "Water and pigment", true, &mut |ui| {
                let water = &mut brush.water;
                percent(ui, &mut water.water, "Water")
                    .on_hover_text("How full the brush is. With little water it skips over the valleys of the paper");
                ui.add(Slider::new(&mut water.pigment, 0.0..=3.0).logarithmic(true).smallest_positive(0.05).text("Pigment"))
                    .on_hover_text("How many layers of the colour one stroke leaves: at 1 it dries to the colour in hand. With none it is clear water, which pushes wet paint aside");
                percent(ui, &mut water.damp, "Damp paper")
                    .on_hover_text("How wet the paper is before: on damp paper the paint runs far and has soft edges");
                percent(ui, &mut water.rim, "Dark rim")
                    .on_hover_text("How much faster the edge dries. Water flows there to make up for it, and brings pigment");
                percent(ui, &mut water.grains, "Granulation")
                    .on_hover_text("How coarse the pigment is: coarse grains gather in the valleys of the paper");
                ui.add(Slider::new(&mut water.dries, 0.5..=60.0).logarithmic(true).text("Dries in").suffix(" s"))
                    .on_hover_text("How long it takes until all of it is dry");
                ui.checkbox(&mut water.stays, "Stays wet when the pen is lifted")
                    .on_hover_text("Strokes that are begun before the last ones are dry run into them. Else each dries at once");
            }),
            EngineKind::Nib => section(ui, "Nib and ink", true, &mut |ui| {
                let nib = &mut brush.nib;
                choice(ui, "nib-cut", "Nib", &mut nib.cut, &Cut::ALL, Cut::name);
                if nib.cut != Cut::Ball {
                    percent(ui, &mut nib.fine, "Finest line")
                        .on_hover_text("How wide the line is across its thin side, as a share of the size");
                }
                if nib.cut == Cut::Pointed {
                    percent(ui, &mut nib.stiff, "Stiffness").on_hover_text("How hard it has to be pressed before the tines part");
                }
                ui.add(Slider::new(&mut nib.feed, 0.05..=6.0).logarithmic(true).text("Ink flow").suffix(" mm³/s"))
                    .on_hover_text("How much ink comes through the slit. Where the line asks for more than that, by its width and speed, it gets pale, and at last the tines draw two lines");
                ui.add(Slider::new(&mut nib.holds, 0.0..=40.0).logarithmic(true).smallest_positive(0.5).text("Ink held").suffix(" mm³"))
                    .on_hover_text("How much ink there is for a stroke. At nothing it never runs out");
                percent(ui, &mut nib.dark, "Darkness").on_hover_text("How dark the ink is. Paler ink shows where it lies thick");
                percent(ui, &mut nib.soaks, "Paper soaks up")
                    .on_hover_text("How far the ink creeps along the fibres, and how fast a resting pen makes a blot");
            }),
            EngineKind::Mixer => section(ui, "Wet paint", true, &mut |ui| {
                percent(ui, &mut brush.wetness, "Wetness").on_hover_text("How much the brush drags the paint already on the canvas");
                percent(ui, &mut brush.pickup, "Pick-up").on_hover_text("How fast the brush takes on the colours it passes over");
                ui.checkbox(&mut brush.pigment, PIGMENT).on_hover_text(PIGMENT_HINT);
                percent(ui, &mut brush.strength, "Strength");
            }),
            _ => {}
        }

        // These have a shape of their own, and only an angle they are held at.
        let held = matches!(engine, EngineKind::Hairs | EngineKind::Nib);
        if dabs || held || matches!(engine, EngineKind::Calligraphy | EngineKind::Bristle | EngineKind::Spray | EngineKind::Pixel) {
            section(ui, "Tip", true, &mut |ui| {
                if dabs || engine == EngineKind::Spray {
                    percent(ui, &mut brush.hardness, "Hardness");
                    let mut own = brush.falloff.is_some();
                    let tip = "Draw how the paint thins out from the middle of the tip to its edge";
                    if ui.checkbox(&mut own, "Edge drawn as a curve").on_hover_text(tip).changed() {
                        brush.falloff = own.then(|| Curve::new(vec![[0.0, 1.0], [0.6, 0.8], [1.0, 0.0]]));
                    }
                    if let Some(curve) = &mut brush.falloff {
                        let color = ui.visuals().text_color();
                        curve_edit(ui, "falloff", curve, vec2(190.0, 90.0), color, |_, _| {});
                    }
                }
                if !held && !matches!(engine, EngineKind::Calligraphy | EngineKind::Bristle) {
                    ui.add(Slider::new(&mut brush.spacing, 0.01..=2.0).logarithmic(true).text("Spacing"))
                        .on_hover_text("Distance between dabs, as a fraction of the brush size");
                    if matches!(engine, EngineKind::Stamp | EngineKind::Smudge) {
                        choice(ui, "brush-spread", "Counted", &mut brush.spread, &Spread::ALL, Spread::name);
                    }
                }
                if engine != EngineKind::Pixel && engine != EngineKind::Spray {
                    ui.add(Slider::new(&mut brush.angle, -180.0..=180.0).text("Angle").suffix("°"));
                    if !held {
                        ui.add(Slider::new(&mut brush.roundness, 0.03..=1.0).text("Roundness"));
                    }
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("brush-rotation").selected_text(brush.rotation.name()).show_ui(ui, |ui| {
                            for r in Rotation::ALL {
                                ui.selectable_value(&mut brush.rotation, r, r.name());
                            }
                        });
                        ui.label("Turns with");
                    });
                }
                if matches!(engine, EngineKind::Stamp | EngineKind::Smudge | EngineKind::Hatch | EngineKind::Retouch) {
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
                                   GIMP brushes (.gbr, .gih) can be read too.";
                        if ui.button("From File…").on_hover_text(tip).clicked() {
                            make_tip = Some(true);
                        }
                        let tip = "Make a tip of what the selection holds of the image in front, or of all of it";
                        if ui.add_enabled(has_doc, egui::Button::new("From Image")).on_hover_text(tip).clicked() {
                            make_tip = Some(false);
                        }
                    });
                    if brush.tip == Tip::Own && brush.own_tip.as_ref().is_some_and(|t| t.is_coloured()) {
                        choice(ui, "tip-colour", "Paints with", &mut brush.tip_colour, &TipColour::ALL, TipColour::name);
                    }
                    ui.horizontal(|ui| {
                        ui.label("Turn over by chance");
                        ui.toggle_value(&mut brush.flip[0], "↔").on_hover_text("Left to right");
                        ui.toggle_value(&mut brush.flip[1], "↕").on_hover_text("Top to bottom");
                    });
                    percent(ui, &mut brush.cut, "Hard edge")
                        .on_hover_text("Paint each pixel whole or not at all: how much paint it takes for one to be whole. 0 is off.");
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

        let stamps = matches!(engine, EngineKind::Stamp | EngineKind::Hatch | EngineKind::Retouch);
        let figures = matches!(engine, EngineKind::Grid | EngineKind::Curve | EngineKind::Thread);
        if stamps || figures || matches!(engine, EngineKind::Bristle | EngineKind::Spray) {
            section(ui, "Randomness", false, &mut |ui| {
                if stamps {
                    percent(ui, &mut brush.jitter_size, "Size");
                    percent(ui, &mut brush.jitter_angle, "Angle");
                    ui.add(Slider::new(&mut brush.scatter, 0.0..=10.0).logarithmic(true).smallest_positive(0.01).text("Scatter"));
                    if brush.scatter > 0.0 {
                        choice(ui, "scatter-way", "Scattered", &mut brush.scatter_way, &ScatterWay::ALL, ScatterWay::name);
                    }
                    ui.add(Slider::new(&mut brush.count, 1..=16).text("Dabs")).on_hover_text("How many dabs there are at each place");
                    percent(ui, &mut brush.jitter_flow, "Flow");
                }
                percent(ui, &mut brush.jitter_hue, "Hue");
                percent(ui, &mut brush.jitter_sat, "Saturation");
                percent(ui, &mut brush.jitter_val, "Brightness");
                if stamps {
                    percent(ui, &mut brush.speckle, "Speckle").on_hover_text("How many of a dab's pixels are left out");
                    percent(ui, &mut brush.roughness, "Roughness").on_hover_text("How unevenly the others are painted");
                }
            });
        }
        if stamps || figures || engine == EngineKind::Smudge {
            section(ui, "Moved by the pen and chance", !brush.links.is_empty(), &mut |ui| links_ui(ui, &mut brush.links));
        }
        let simulated = matches!(engine, EngineKind::Stick | EngineKind::Hairs | EngineKind::Water | EngineKind::Nib);
        if simulated || stamps || engine == EngineKind::Smudge {
            section(ui, "Paper texture", simulated, &mut |ui| {
                percent(ui, &mut brush.grain, "Depth").on_hover_text(if simulated {
                    "How deep the paper is. At 50% it is as the real one"
                } else {
                    "How strongly the paper's tooth shows through light strokes"
                });
                ui.add(Slider::new(&mut brush.grain_scale, 0.1..=8.0).logarithmic(true).text("Scale")).on_hover_text(if simulated {
                    "At 1 a pixel is a tenth of a millimetre, as at 254 pixels per inch; at 2 you see everything twice as large"
                } else {
                    "How large the paper's tooth is"
                });
                if !simulated {
                    grain_ui(ui, &mut brush.grain_mode);
                } else if brush.paper.is_none() {
                    choice(ui, "brush-sheet", "Paper", &mut brush.sheet, &Sheet::ALL, Sheet::name);
                }
                if let Some(paper) = &brush.paper {
                    ui.add(egui::Label::new(RichText::new(&paper.name).weak()).truncate());
                }
                ui.horizontal(|ui| {
                    let tip = "Take a picture for the paper: light is high, dark is low. GIMP patterns (.pat) can be read too.";
                    make_paper |= ui.button("From File…").on_hover_text(tip).clicked();
                    if ui.add_enabled(brush.paper.is_some(), egui::Button::new("Built In")).clicked() {
                        brush.paper = None;
                    }
                });
            });
        }
        if engine == EngineKind::Stamp {
            choice(ui, "brush-paints", "Paints", &mut brush.paints, &Paints::ALL, Paints::name)
                .on_hover_text("A normal map says which way a surface faces, for the light in games. It faces as the pen leans, or the way the stroke goes if the tip turns with that.");
            section(ui, "Second brush", brush.second.is_some(), &mut |ui| second_ui(ui, &mut brush.second, library));
            ui.checkbox(&mut brush.hold, "Go on while held still").on_hover_text("Keep painting while the pen does not move");
            if brush.hold {
                ui.add(Slider::new(&mut brush.rate, 1.0..=120.0).text("Rate").suffix("/s"));
            }
        }
        brush.clamp_size();

        if let Some(file) = make_tip {
            self.cmds.push(Cmd::BrushTip { file });
        }
        if make_paper {
            self.cmds.push(Cmd::BrushPaper);
        }
        if reset {
            let name = self.tools.active_brush().name.clone();
            match self.ui.library.find(&self.ui.brush_set, &name) {
                Some(b) => *self.tools.active_brush_mut() = b.clone(),
                None => self.notify("No brush in the list has this name."),
            }
        }
        if save_preset || update {
            let mut brush = self.tools.active_brush().clone();
            brush.erase |= erasing;
            let kept = if update {
                self.notify(format!("Saved “{}”", brush.name));
                self.ui.library.update_mine(&brush).unwrap_or(Ok(()))
            } else {
                // Never silently replace one: a copy gets its own name.
                let (name, kept) = self.ui.library.add_mine([brush]);
                self.notify(format!("Added “{name}” to your brushes"));
                self.tools.active_brush_mut().name = name;
                self.ui.brush_set = sets::MINE.to_owned();
                kept
            };
            self.ui.thumbs.clear();
            self.brushes_kept(kept);
        }
    }

    /// Paint some of the sample strokes that were missing when the list was
    /// drawn, for as long as a frame can spare.
    pub(super) fn make_thumbnails(&mut self, ctx: &egui::Context) {
        let begun = std::time::Instant::now();
        let wanted = std::mem::take(&mut self.ui.thumbs_wanted);
        if !wanted.is_empty() {
            ctx.request_repaint();
        }
        for (si, bi) in wanted {
            let Some((set, brush)) = self.ui.library.sets.get(si).and_then(|s| Some((&s.name, s.brushes.get(bi)?))) else { continue };
            // Twice the point size, so it stays sharp on dense screens.
            let (w, h) = ((THUMB.x * 2.0) as i32, (THUMB.y * 2.0) as i32);
            let doc = render_preview(brush, w, h, INK, PAPER, true);
            let image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &flatten_rgba8(doc.source()));
            let key = thumb_key(set, &brush.name);
            let tex = ctx.load_texture(format!("specks-thumb-{key}"), image, egui::TextureOptions::LINEAR);
            self.ui.thumbs.insert(key, tex);
            if begun.elapsed().as_millis() > 12 {
                break;
            }
        }
    }
}

pub(super) fn thumb_key(set: &str, brush: &str) -> String {
    format!("{set}\n{brush}")
}

/// What can be done with a whole set.
fn set_row(
    ui: &mut egui::Ui,
    si: usize,
    set: &sets::BrushSet,
    rename: &mut Option<(String, String, bool)>,
    remove: &mut Option<String>,
    ask: &mut Option<Ask>,
) {
    ui.horizontal(|ui| {
        if let Some((_, text, focus)) = rename.as_mut().filter(|r| r.0 == set.name) {
            let edit = ui.add(egui::TextEdit::singleline(text).desired_width(150.0));
            if std::mem::take(focus) {
                edit.request_focus();
            } else if edit.lost_focus() {
                if !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    *ask = Some(Ask::Rename(si, text.clone()));
                }
                *rename = None;
            }
            return;
        }
        if remove.as_ref() == Some(&set.name) {
            ui.label("Remove the whole set?");
            if ui.small_button("Remove").clicked() {
                *ask = Some(Ask::Remove(si));
                *remove = None;
            }
            if ui.small_button("Keep").clicked() {
                *remove = None;
            }
            return;
        }
        if set.kind == Kind::Added && ui.small_button("Rename").clicked() {
            *rename = Some((set.name.clone(), set.name.clone(), true));
        }
        if ui.small_button("Export…").on_hover_text("Save the set to a file, for another computer or someone else").clicked() {
            *ask = Some(Ask::Export(si));
        }
        if set.kind == Kind::Added && ui.small_button("Remove").clicked() {
            *remove = Some(set.name.clone());
        }
    });
}
