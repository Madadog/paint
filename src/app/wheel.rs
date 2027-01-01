//! The pop-up at the pen: the colours, those last used, and a ring of
//! brushes, where the hand is already.

use super::brushes::{Ask, thumb_key};
use super::{App, Cmd};
use crate::brush::sets::BrushSet;
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Slider, Stroke, UiBuilder, Vec2, pos2, vec2};
use std::f32::consts::TAU;

/// How many brushes stand round it.
pub const BRUSHES: usize = 12;
const OUTER: f32 = 182.0;
/// From the middle to the brushes, and how large they are.
const ROUND: f32 = 149.0;
const BRUSH: f32 = 29.0;
/// From the middle to the colours last used, and how large they are.
const NEAR: f32 = 104.0;
const COLOUR: f32 = 9.0;
const PICKER: f32 = 86.0;
/// The bar under it.
const BAR: Vec2 = vec2(300.0, 62.0);

/// Brushes to begin with, until others have been used.
const FIRST: [&str; BRUSHES] = [
    "Pencil",
    "Ink pen",
    "Brush pen",
    "Hard round",
    "Soft round",
    "Airbrush",
    "Flat bristle",
    "Oil paint",
    "Watercolour",
    "Smudge",
    "Blender",
    "Hard eraser",
];

/// The brushes for the ring, by their places in the sets: those chosen for
/// it, those used last, and some to begin with.
pub fn ring(sets: &[BrushSet], chosen: &[String], used: &[String]) -> Vec<(usize, usize)> {
    let find = |key: &String| {
        let (set, name) = key.split_once('\n')?;
        let si = sets.iter().position(|s| s.name == set)?;
        Some((si, sets[si].brushes.iter().position(|b| b.name == name)?))
    };
    let first = |name: &&str| sets.iter().enumerate().find_map(|(si, s)| Some((si, s.brushes.iter().position(|b| b.name == *name)?)));
    let mut out: Vec<(usize, usize)> = Vec::new();
    for at in chosen.iter().filter_map(find).chain(used.iter().filter_map(find)).chain(FIRST.iter().filter_map(first)) {
        if !out.contains(&at) && out.len() < BRUSHES {
            out.push(at);
        }
    }
    // They stay where they are as others are used.
    let fixed = chosen.iter().filter_map(find).count().min(out.len());
    out[fixed..].sort_unstable();
    out
}

fn spot(middle: Pos2, radius: f32, i: usize, n: usize) -> Pos2 {
    let turn = i as f32 / n as f32 * TAU - TAU / 4.0;
    middle + vec2(turn.cos(), turn.sin()) * radius
}

impl App {
    /// Open it where the pointer is, or close it.
    pub(super) fn toggle_wheel(&mut self, ctx: &egui::Context) {
        self.ui.wheel = match self.ui.wheel {
            Some(_) => None,
            None => {
                let screen = ctx.content_rect();
                let at = ctx.input(|i| i.pointer.latest_pos()).unwrap_or(screen.center());
                let room = Rect::from_min_max(screen.min + Vec2::splat(OUTER + 4.0), screen.max - vec2(OUTER + 4.0, OUTER + BAR.y + 12.0));
                // In a small window the middle is as good as it gets.
                Some(if room.is_positive() { room.clamp(at) } else { screen.center() })
            }
        };
    }

    /// Note that a brush has been taken up, for the ring.
    pub(super) fn brush_used(&mut self, set: &str, brush: &str) {
        let key = thumb_key(set, brush);
        self.ui.used_brushes.retain(|k| *k != key);
        self.ui.used_brushes.insert(0, key);
        self.ui.used_brushes.truncate(BRUSHES);
    }

    pub(super) fn wheel(&mut self, ctx: &egui::Context) {
        let Some(middle) = self.ui.wheel else { return };
        let disc = Rect::from_center_size(middle, Vec2::splat(OUTER * 2.0));
        let bar = Rect::from_center_size(pos2(middle.x, disc.bottom() + 6.0 + BAR.y / 2.0), BAR);
        // A press beside it is meant for what is there.
        let beside = ctx.input(|i| {
            i.pointer.any_pressed()
                && i.pointer.interact_pos().is_some_and(|p| (p - middle).length() > OUTER && !bar.expand(4.0).contains(p))
        });
        if beside || self.dialogs.any_open() {
            self.ui.wheel = None;
            return;
        }
        let (mut ask, mut colour) = (None, None);
        let area = egui::Area::new(egui::Id::unique("specks-wheel")).order(egui::Order::Tooltip).fixed_pos(disc.min).constrain(false);
        area.show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(disc.size(), Sense::click_and_drag());
            let painter = ui.painter().clone();
            let (fill, line) = (ui.visuals().window_fill, ui.visuals().window_stroke);
            painter.circle(rect.center(), OUTER, fill, line);

            let sets = &self.ui.library.sets;
            let brushes = ring(sets, &self.ui.ring_brushes, &self.ui.used_brushes);
            let current = &self.tools.active_brush().name;
            let mut hovered = None;
            for (i, &(si, bi)) in brushes.iter().enumerate() {
                let (set, brush) = (&sets[si], &sets[si].brushes[bi]);
                let at = spot(middle, ROUND, i, brushes.len());
                let place = Rect::from_center_size(at, Vec2::splat(BRUSH * 2.0));
                let resp = ui.interact(place, ui.scope_id().with(("brush", i)), Sense::click());
                match self.ui.thumbs.get(&thumb_key(&set.name, &brush.name)) {
                    Some(tex) => {
                        // The middle of the sample stroke.
                        let uv = Rect::from_min_max(pos2(0.32, 0.0), pos2(0.68, 1.0));
                        egui::Image::new((tex.id(), place.size())).uv(uv).corner_radius(BRUSH).paint_at(ui, place);
                    }
                    None => {
                        painter.circle_filled(at, BRUSH, Color32::from_gray(235));
                        self.ui.thumbs_wanted.push((si, bi));
                    }
                }
                let ring = if brush.name == *current {
                    Stroke::new(3.0, ui.visuals().selection.bg_fill)
                } else if resp.hovered() {
                    Stroke::new(2.0, Color32::WHITE)
                } else {
                    Stroke::new(1.0, line.color)
                };
                painter.circle_stroke(at, BRUSH, ring);
                if resp.hovered() {
                    hovered = Some((at, brush.name.clone()));
                }
                if resp.clicked() {
                    ask = Some(Ask::Use(si, bi));
                }
            }
            let recent = self.tools.recent.len();
            for (i, c) in self.tools.recent.iter().enumerate() {
                let at = spot(middle, NEAR, i, recent.max(16));
                let place = Rect::from_center_size(at, Vec2::splat(COLOUR * 2.0));
                let resp = ui.interact(place, ui.scope_id().with(("colour", i)), Sense::click());
                let own = self.screen.color_from_srgb(*c).to_rgb8();
                painter.circle_filled(at, COLOUR, Color32::from_rgb(own[0], own[1], own[2]));
                let edge = if resp.hovered() { Color32::WHITE } else { line.color };
                painter.circle_stroke(at, COLOUR, Stroke::new(1.0, edge));
                if resp.clicked() {
                    colour = Some(*c);
                }
            }
            let inner = Rect::from_center_size(middle, Vec2::splat(PICKER * 2.0));
            let look = self.look();
            let mut inside = ui.new_child(UiBuilder::new().max_rect(inner));
            if self.ui.picker.triangle(&mut inside, &mut self.ui.fg, &look) {
                let own = self.ui.fg.rgba();
                self.tools.fg = look.space.color_to_srgb(own);
                if !self.ui.edit_bg {
                    self.ui.hex = own.hex();
                }
            }
            if let Some((at, name)) = hovered {
                let font = egui::FontId::proportional(12.0);
                let galley = painter.layout_no_wrap(name, font, ui.visuals().strong_text_color());
                let out = (at - middle).normalized();
                let place = Rect::from_center_size(at - out * (BRUSH + 12.0), galley.size() + vec2(10.0, 4.0));
                painter.rect(place, 3.0, fill, line, egui::StrokeKind::Inside);
                painter.galley(place.min + vec2(5.0, 2.0), galley, Color32::WHITE);
            }
        });
        let under = egui::Area::new(egui::Id::unique("specks-wheel-bar")).order(egui::Order::Tooltip).fixed_pos(bar.min).constrain(false);
        under.show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(BAR.x - 16.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().slider_width = 62.0;
                    let brush = self.tools.active_brush_mut();
                    ui.add(Slider::new(&mut brush.size, 1.0..=500.0).logarithmic(true).fixed_decimals(0).text("Size"));
                    let mut opacity = brush.opacity * 100.0;
                    if ui.add(Slider::new(&mut opacity, 1.0..=100.0).fixed_decimals(0).text("Opacity")).changed() {
                        brush.opacity = opacity / 100.0;
                    }
                });
                ui.horizontal(|ui| {
                    for (text, cmd) in [("Undo", Cmd::Undo), ("Redo", Cmd::Redo), ("Mirror View", Cmd::MirrorView), ("Fit", Cmd::ZoomFit)] {
                        if ui.button(text).clicked() {
                            self.cmds.push(cmd);
                        }
                    }
                });
            });
        });
        if let Some(c) = colour {
            self.set_fg(c);
        }
        if let Some(ask) = ask {
            // Done: the next thing is to paint with it.
            self.brush_ask(ask);
            self.ui.wheel = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush::sets::Library;

    #[test]
    fn the_ring_has_the_chosen_then_the_used_and_is_never_short() {
        let library = Library::new();
        let sets = &library.sets;
        let name = |(si, bi): &(usize, usize)| sets[*si].brushes[*bi].name.clone();
        let plain = ring(sets, &[], &[]);
        assert_eq!(plain.len(), BRUSHES);
        let key = |want: &str| {
            let set = sets.iter().find(|s| s.brushes.iter().any(|b| b.name == want)).unwrap();
            thumb_key(&set.name, want)
        };
        let some = ring(sets, &[key("Fur"), "gone\nbrush".to_owned()], &[key("Web"), key("Fur")]);
        assert_eq!(some.len(), BRUSHES);
        assert_eq!(name(&some[0]), "Fur");
        assert!(some.iter().any(|b| name(b) == "Web"));
        assert_eq!(some.iter().filter(|b| name(b) == "Fur").count(), 1);
    }
}
