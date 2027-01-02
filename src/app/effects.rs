//! The window where a layer's effects are set.

use super::curves::curve_edit;
use super::dialogs::{ABOVE_IMAGES, ramp_controls};
use super::panels::{blend_combo, paint_gradient, percent};
use super::{App, Cmd};
use crate::brush::own::Picture;
use crate::color::Rgba;
use crate::curve::{CONTOURS, Curve};
use crate::gradient::{Shape, Stop, Stops};
use crate::looks::{FURTHEST, LARGEST, Look, LookKind, MOST, Place, Style};
use crate::relief::{DEEPEST, Relief, SOFTEST, Slope};
use crate::vector::{SMALL, Swatch};
use crate::veil::{SCALES, Veil, Weave};
use eframe::egui::{self, Color32, Rect, RichText, Slider, Vec2, vec2};
use std::sync::Arc;

#[derive(Default)]
pub struct EffectsWindow {
    pub open: bool,
    /// Which of the effects is being set.
    at: usize,
    /// Those copied from a layer.
    copied: Option<Style>,
    /// The layer, and which of its effects, that a picture is being looked
    /// for to repeat on.
    pub awaits: Option<(u64, usize)>,
}

/// Where a picture that repeats is to come from.
#[derive(Clone, Copy)]
enum From {
    Copied,
    Selected,
    File,
}

/// What the controls of an effect need to know.
struct Aids<'a> {
    gradients: &'a [Stops],
    copied: bool,
    selected: bool,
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
        let copied = self.clipboard.is_some();
        let doc = &mut self.docs[di].doc;
        let aids = Aids { gradients: &self.ui.gradients, copied, selected: doc.selection().is_some() };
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
        let mut from = None;
        match style.looks.get_mut(window.at) {
            Some(look) => from = controls(ui, look, &aids),
            None => {
                ui.weak("Shadows, glows, outlines, bevels and the like follow the paint as it changes. Add one to begin.");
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
            bake = ui
                .add_enabled(has && paint && !doc.several() && !doc.locked(), egui::Button::new("To Paint"))
                .on_hover_text(text)
                .clicked();
        });
        if doc.active_layer().style.as_deref().map_or_else(|| !style.is_nothing(), |s| *s != style) {
            doc.set_style(style);
        }
        if bake && doc.bake_style() {
            note = Some("The effects are paint now");
        }
        let awaits = (doc.active_layer().id, window.at);
        let picture = match from {
            Some(From::File) => {
                window.awaits = Some(awaits);
                self.cmds.push(Cmd::PatternFile);
                None
            }
            Some(From::Copied) => self.picture_copied(),
            Some(From::Selected) => self.picture_selected(),
            None => None,
        };
        if let Some(picture) = picture {
            note = self.lay_pattern(awaits, &picture).or(note);
        }
        note
    }

    /// Give the effect that is waiting for one a picture to repeat.
    pub(super) fn effect_pattern(&mut self, picture: Picture) {
        let note = self.dialogs.effects.awaits.take().and_then(|to| self.lay_pattern(to, &picture));
        if let Some(note) = note {
            self.notify(note);
        }
    }

    fn lay_pattern(&mut self, (layer, at): (u64, usize), picture: &Picture) -> Option<&'static str> {
        let Ok(swatch) = Swatch::of(picture) else { return Some("There is nothing in that picture to repeat") };
        let gone = Some("The effect that the picture was for is no longer there");
        let Some(doc) = self.active_doc_mut().filter(|d| d.active_layer().id == layer) else { return gone };
        let Some(mut style) = doc.active_layer().style.as_deref().cloned() else { return gone };
        let Some(weave) = style.looks.get_mut(at).and_then(|l| l.weave.as_mut()) else { return gone };
        weave.picture = Arc::new(swatch);
        doc.set_style(style);
        None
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
                        if let Some(other) = style.looks.iter().find(|l| l.kind.is_lit() && kind.is_lit()) {
                            look.angle = other.angle;
                        }
                        // The list is as they lie on one another, and among
                        // those of its kind the new one is on top.
                        let to = style.looks.iter().position(|l| l.kind <= kind).unwrap_or(style.looks.len());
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
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if look.relief.is_some() {
                    colour(ui, &mut look.colour);
                } else if let Some(veil) = &look.veil {
                    let (rect, _) = ui.allocate_exact_size(vec2(40.0, 18.0), egui::Sense::hover());
                    paint_gradient(ui.painter(), rect, &veil.stops(), veil.mix);
                } else if let Some(weave) = &look.weave {
                    chip(ui, &weave.picture);
                } else {
                    colour(ui, &mut look.colour);
                }
            });
        });
    }
}

/// A little square of a picture.
fn chip(ui: &mut egui::Ui, picture: &Swatch) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(18.0), egui::Sense::hover());
    let side = rect.width() / SMALL as f32;
    for (i, [r, g, b, a]) in picture.small.iter().enumerate() {
        let at = rect.min + vec2((i % SMALL) as f32, (i / SMALL) as f32) * side;
        let all = Rect::from_min_size(at, Vec2::splat(side));
        ui.painter().rect_filled(all, 0.0, Color32::from_gray(200));
        ui.painter().rect_filled(all, 0.0, Color32::from_rgba_unmultiplied(*r, *g, *b, *a));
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

/// The settings of one effect. Gives where a picture is wanted from.
fn controls(ui: &mut egui::Ui, look: &mut Look, aids: &Aids) -> Option<From> {
    ui.horizontal(|ui| {
        blend_combo(ui, "effect-blend", &mut look.blend);
        if look.kind == LookKind::Outline {
            for place in Place::ALL {
                ui.selectable_value(&mut look.place, place, place.name());
            }
        }
    });
    if look.kind == LookKind::Outline {
        ui.horizontal(|ui| {
            let made = usize::from(look.veil.is_some()) + 2 * usize::from(look.weave.is_some());
            for (i, (name, hint)) in
                [("Colour", "A line of one colour"), ("Gradient", "A line of a gradient"), ("Pattern", "A line of a picture that repeats")]
                    .into_iter()
                    .enumerate()
            {
                if ui.selectable_label(made == i, name).on_hover_text(hint).clicked() && made != i {
                    look.veil = (i == 1).then(|| Veil { fitted: true, ..Veil::default() });
                    look.weave = (i == 2).then(Weave::default);
                    look.angle = if i == 1 { 90.0 } else { 0.0 };
                }
            }
        });
    }
    if look.kind.glows() {
        ui.horizontal(|ui| {
            if ui.selectable_label(look.veil.is_none(), "Colour").on_hover_text("A glow of one colour").clicked() {
                look.veil = None;
            }
            let hint = "A glow that goes through a gradient, from where it begins to where it has faded";
            if ui.selectable_label(look.veil.is_some(), "Gradient").on_hover_text(hint).clicked() && look.veil.is_none() {
                let mut veil = Veil { fitted: false, ..Veil::default() };
                let colour = look.colour;
                veil.set_stops(&[Stop { at: 0.0, colour }, Stop { at: 1.0, colour: Rgba { a: 0.0, ..colour } }]);
                look.veil = Some(veil);
            }
        });
    }
    let name = if look.kind == LookKind::Bevel { "Light side" } else { "Opacity" };
    percent(ui, &mut look.opacity, name);
    let mut from = None;
    let bevel = look.kind == LookKind::Bevel;
    if let Some(veil) = &mut look.veil {
        ramp(ui, veil, aids.gradients);
        if !look.kind.glows() {
            veil_controls(ui, veil, &mut look.turned);
        }
    }
    if let Some(weave) = look.weave.as_mut().filter(|_| !bevel) {
        from = weave_controls(ui, weave, aids);
    }
    if look.veil.is_some() && !look.kind.glows() || look.weave.is_some() && !bevel {
        angle(ui, &mut look.angle, "Angle", "Which way it runs: 0° is to the right, 90° upwards");
    }
    if let Some(relief) = &mut look.relief {
        relief_controls(ui, relief, &mut look.turned);
    }
    if look.kind.has_size() {
        let (name, hint) = match look.kind {
            LookKind::Outline => ("Width", "How wide the line is"),
            LookKind::Bevel => ("Width", "How far the slope goes"),
            LookKind::Satin => ("Size", "How soft the folds are"),
            _ => ("Size", "How softly it fades, and how far it goes"),
        };
        ui.add(Slider::new(&mut look.size, 0.0..=LARGEST).logarithmic(true).max_decimals(1).suffix(" px").text(name)).on_hover_text(hint);
    }
    if look.kind.has_spread() {
        percent(ui, &mut look.spread, "Solid").on_hover_text("How much of its size is solid before it fades");
        percent(ui, &mut look.noise, "Noise").on_hover_text("How much of it fades in specks, and not evenly");
    }
    if look.kind.has_distance() {
        let hint = match look.kind {
            LookKind::Satin => "How far apart the folds are",
            _ => "How far the layer is above what the shadow falls on",
        };
        ui.add(Slider::new(&mut look.distance, 0.0..=FURTHEST).logarithmic(true).max_decimals(0).suffix(" px").text("Distance"))
            .on_hover_text(hint);
    }
    if look.kind.is_lit() {
        angle(ui, &mut look.angle, "Light from", "0° is the right, 90° above");
    }
    if let Some(relief) = &mut look.relief {
        ui.add(Slider::new(&mut relief.height, 0.0..=90.0).max_decimals(0).suffix("°").text("Height"))
            .on_hover_text("How high the light stands: 90° is straight above, where nothing is lighter than what lies flat");
    }
    if look.kind == LookKind::InnerGlow {
        ui.checkbox(&mut look.turned, "From the middle").on_hover_text("Glow in the middle and fade towards the edges");
    }
    if look.kind == LookKind::Satin {
        angle(ui, &mut look.angle, "Angle", "Which way the folds are apart");
        ui.checkbox(&mut look.turned, "Inverted").on_hover_text("Shade what lies between the folds");
    }
    if look.kind.has_range() {
        let mut range = look.range * 100.0;
        let hint = "How much of the way up it takes to be there in full: with less it is stronger and ends sooner";
        if ui.add(Slider::new(&mut range, 1.0..=100.0).max_decimals(0).suffix("%").text("Range")).on_hover_text(hint).changed() {
            look.range = range / 100.0;
        }
    }
    if look.kind.has_contour() {
        let (name, hint) = match look.kind {
            LookKind::Bevel => ("Shape of the slope", "How it rises, from its foot on the left to its top on the right"),
            _ => ("Shape", "How it fades, from where there is none of it on the left to where there is most on the right"),
        };
        contour(ui, "effect-contour", name, hint, &mut look.contour);
    }
    if look.kind == LookKind::Bevel {
        let hint = "What becomes of the light: shade on the left, light on the right, and what lies flat in the middle";
        contour(ui, "effect-gloss", "Shine", hint, &mut look.gloss);
        let mut uneven = look.weave.is_some();
        let hint = "Make the surface uneven by a picture that repeats, as of stone, cloth or leather";
        if ui.checkbox(&mut uneven, "Texture").on_hover_text(hint).changed() {
            look.weave = uneven.then(Weave::stone);
        }
        if let (Some(weave), Some(relief)) = (&mut look.weave, &mut look.relief) {
            from = weave_controls(ui, weave, aids);
            let hint = "How high what is light in the picture stands. Below nothing, what is dark stands out.";
            let rough = Slider::new(&mut relief.rough, -DEEPEST..=DEEPEST).logarithmic(true).smallest_positive(0.01);
            ui.add(rough.max_decimals(2).text("Roughness")).on_hover_text(hint);
        }
    }
    from
}

/// A shape to choose from those there are, and to draw further on.
fn contour(ui: &mut egui::Ui, salt: &str, name: &str, hint: &str, of: &mut Option<Curve>) {
    const DRAWN: &str = "Drawn by hand";
    let ready = |name: &str| Curve::contour(name).filter(|c| !c.is_plain());
    let now = CONTOURS.iter().map(|c| c.0).find(|n| ready(n) == *of).unwrap_or(DRAWN);
    ui.horizontal(|ui| {
        ui.menu_button(now, |ui| {
            for (name, _) in CONTOURS {
                let picked = ui
                    .horizontal(|ui| {
                        outline(ui, &Curve::contour(name).unwrap_or_default());
                        ui.selectable_label(name == now, name).clicked()
                    })
                    .inner;
                if picked {
                    *of = ready(name);
                    ui.close();
                }
            }
            if ui.selectable_label(now == DRAWN, DRAWN).on_hover_text("Begin with a straight line, and pull it about").clicked() {
                if of.is_none() {
                    *of = Some(Curve::new(vec![[0.0, 0.0], [0.5, 0.5], [1.0, 1.0]]));
                }
                ui.close();
            }
        });
        ui.label(name).on_hover_text(hint);
    });
    if let Some(curve) = of {
        let tip = "Click the line to put a point in, double-click a point to take it out, Ctrl+click it for a corner";
        let size = vec2(ui.available_width(), 90.0);
        let colour = if ui.visuals().dark_mode { ui.visuals().text_color() } else { Color32::from_gray(225) };
        curve_edit(ui, salt, curve, size, colour, |_, _| {}).on_hover_text(tip);
    }
}

/// A small drawing of a curve.
fn outline(ui: &mut egui::Ui, curve: &Curve) {
    let (rect, _) = ui.allocate_exact_size(vec2(26.0, 18.0), egui::Sense::hover());
    let inner = rect.shrink(3.0);
    let line = curve.table(40).into_iter().enumerate();
    let place = |(x, y): (usize, f32)| inner.left_bottom() + vec2(x as f32 / 39.0 * inner.width(), -y * inner.height());
    ui.painter().rect_filled(rect, 2.0, ui.visuals().extreme_bg_color);
    ui.painter().add(egui::Shape::line(line.map(place).collect(), egui::Stroke::new(1.0, ui.visuals().text_color())));
}

fn angle(ui: &mut egui::Ui, angle: &mut f32, name: &str, hint: &str) {
    ui.add(Slider::new(angle, -180.0..=180.0).max_decimals(0).suffix("°").text(name)).on_hover_text(hint);
}

/// How large something is laid over a layer, and what it goes by.
fn laid(ui: &mut egui::Ui, scale: &mut f32, fitted: &mut bool, hint: &str) {
    let mut size = *scale * 100.0;
    let range = SCALES.start() * 100.0..=SCALES.end() * 100.0;
    if ui.add(Slider::new(&mut size, range).logarithmic(true).max_decimals(0).suffix("%").text("Scale")).changed() {
        *scale = size / 100.0;
    }
    ui.checkbox(fitted, "Goes by the layer").on_hover_text(hint);
}

/// The colours of a gradient.
fn ramp(ui: &mut egui::Ui, veil: &mut Veil, saved: &[Stops]) {
    let mut gradient = Stops { name: String::new(), stops: veil.stops() };
    let before = gradient.clone();
    ramp_controls(
        ui,
        &mut gradient,
        &mut veil.mix,
        saved,
        ["How far along the gradient this colour is", "Put the colours in the opposite order"],
    );
    if gradient.stops != before.stops {
        veil.set_stops(&gradient.stops);
    }
}

/// How it is laid over a layer.
fn veil_controls(ui: &mut egui::Ui, veil: &mut Veil, turned: &mut bool) {
    ui.horizontal(|ui| {
        for shape in Shape::ALL {
            ui.selectable_value(&mut veil.shape, shape, shape.name());
        }
    });
    ui.checkbox(turned, "Reversed").on_hover_text("Run it from its end to its start");
    laid(ui, &mut veil.scale, &mut veil.fitted, "Run it from edge to edge of what is on the layer, and not of the canvas");
}

fn weave_controls(ui: &mut egui::Ui, weave: &mut Weave, aids: &Aids) -> Option<From> {
    let mut from = None;
    ui.horizontal(|ui| {
        chip(ui, &weave.picture);
        ui.menu_button("Picture", |ui| {
            let choices = [
                (From::Copied, aids.copied, "What was copied", "Copy part of an image first, here or in another one"),
                (From::Selected, aids.selected, "What is selected", "Select the part of the image that is to repeat first"),
                (From::File, true, "A picture…", "From a file. GIMP's patterns (.pat) will do too."),
            ];
            for (choice, can, text, hint) in choices {
                if ui.add_enabled(can, egui::Button::new(text)).on_hover_text(hint).on_disabled_hover_text(hint).clicked() {
                    from = Some(choice);
                    ui.close();
                }
            }
        });
        ui.label("from");
        for v in &mut weave.at {
            ui.add(egui::DragValue::new(v).speed(0.5).max_decimals(1)).on_hover_text("Where its corner is, in pixels");
        }
    });
    laid(ui, &mut weave.scale, &mut weave.fitted, "Count from the corner of what is on the layer, and not from that of the canvas");
    from
}

fn relief_controls(ui: &mut egui::Ui, relief: &mut Relief, sunk: &mut bool) {
    percent(ui, &mut relief.dark_opacity, "Dark side");
    ui.horizontal(|ui| {
        blend_combo(ui, "effect-dark", &mut relief.dark_blend);
        colour(ui, &mut relief.dark);
    });
    ui.horizontal(|ui| {
        for slope in Slope::ALL {
            ui.selectable_value(&mut relief.slope, slope, slope.name()).on_hover_text(slope.hint());
        }
    });
    ui.horizontal(|ui| {
        ui.checkbox(&mut relief.cut, "Cut").on_hover_text("A flat slope with a sharp edge, and not a rounded one");
        ui.checkbox(sunk, "Sunk").on_hover_text("As if it lay lower, and not higher, than what is round it");
    });
    ui.add(Slider::new(&mut relief.depth, 0.0..=DEEPEST).logarithmic(true).max_decimals(2).text("Depth"))
        .on_hover_text("How steep the slope looks");
    ui.add(Slider::new(&mut relief.soften, 0.0..=SOFTEST).logarithmic(true).max_decimals(1).suffix(" px").text("Soften"))
        .on_hover_text("How far the light and the shade are smoothed");
}
