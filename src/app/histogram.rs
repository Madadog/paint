//! A window that shows how much of the image is how light, and how red,
//! green and blue, and keeps up with what is done to it.

use super::App;
use super::dialogs::ABOVE_IMAGES;
use crate::document::{DocId, Target};
use crate::tally::Tally;
use eframe::egui::{self, Align2, Color32, FontId, Sense, Stroke, pos2, vec2};
use std::time::{Duration, Instant};

/// What it was counted from, to tell whether that still holds.
type Key = (DocId, u64, bool, Option<Target>);

#[derive(Default)]
pub struct Histogram {
    pub open: bool,
    layer: bool,
    /// Only how light it is.
    light: bool,
    shown: Option<(Key, Tally)>,
    /// When it was last counted, and how long that took.
    at: f64,
    took: f64,
}

/// Added to what is under them, so that all three make white.
const INKS: [Color32; 3] =
    [Color32::from_rgb_additive(190, 45, 45), Color32::from_rgb_additive(40, 160, 50), Color32::from_rgb_additive(50, 75, 200)];

impl App {
    pub(super) fn histogram_window(&mut self, ctx: &egui::Context) {
        let mut open = self.dialogs.histogram.open;
        if open {
            let at = self.mdi_rect.right_bottom() + vec2(-310.0, -290.0);
            let window = egui::Window::new("Histogram").order(ABOVE_IMAGES).open(&mut open).default_pos(at);
            window.default_width(256.0).resizable(false).show(ctx, |ui| self.histogram(ui));
        } else {
            self.dialogs.histogram.shown = None;
        }
        self.dialogs.histogram.open = open;
    }

    fn histogram(&mut self, ui: &mut egui::Ui) {
        let doc = self.active_doc_index().map(|i| &self.docs[i].doc);
        let set = &mut self.dialogs.histogram;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut set.layer, false, "Image").on_hover_text("What all layers together show");
            ui.selectable_value(&mut set.layer, true, "Layer").on_hover_text("The layer's own paint");
            ui.separator();
            ui.selectable_value(&mut set.light, false, "Colours");
            ui.selectable_value(&mut set.light, true, "Light");
        });
        let Some(doc) = doc else {
            ui.weak("No image is open.");
            return;
        };
        let key = (doc.id, doc.revision(), set.layer, set.layer.then(|| doc.active_target()));
        if set.shown.as_ref().is_none_or(|(k, _)| *k != key) {
            // What goes on changing is not counted at every step.
            let now = ui.input(|i| i.time);
            let wait = set.at + (set.took * 4.0).max(0.1) - now;
            if wait <= 0.0 || set.shown.as_ref().is_none_or(|(k, _)| (k.0, k.2) != (key.0, key.2)) {
                let started = Instant::now();
                set.shown = Some((key, Tally::of(doc, set.layer)));
                (set.at, set.took) = (now, started.elapsed().as_secs_f64());
            } else {
                ui.ctx().request_repaint_after(Duration::from_secs_f64(wait));
            }
        }
        let Some((_, tally)) = &set.shown else { return };

        let (rect, resp) = ui.allocate_exact_size(vec2(256.0, 130.0), Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 2.0, Color32::from_gray(24));
        for i in 1..4 {
            let x = rect.left() + rect.width() * i as f32 / 4.0;
            painter.vline(x, rect.y_range(), Stroke::new(1.0, Color32::from_gray(44)));
        }
        let hills = if set.light {
            vec![(tally.heights([0])[0].clone(), Color32::from_gray(190))]
        } else {
            tally.heights([1, 2, 3]).into_iter().zip(INKS).collect()
        };
        for (heights, ink) in hills {
            let mut hill = egui::Mesh::default();
            for (i, high) in heights.into_iter().enumerate() {
                let x = rect.left() + i as f32;
                let bar = egui::Rect::from_min_max(pos2(x, rect.bottom() - high * (rect.height() - 4.0)), pos2(x + 1.0, rect.bottom()));
                hill.add_colored_rect(bar, ink);
            }
            painter.add(egui::Shape::mesh(hill));
        }
        if let Some(p) = resp.hover_pos() {
            let level = ((p.x - rect.left()) as usize).min(255);
            painter.vline(rect.left() + level as f32 + 0.5, rect.y_range(), Stroke::new(1.0, Color32::from_white_alpha(120)));
            let (has, darker) = (tally.share(0, level..level + 1) * 100.0, tally.share(0, 0..level) * 100.0);
            let text = format!("Level {level}: {has:.2}%, darker {darker:.0}%");
            let (at, align) = if level < 128 { (rect.right_top(), Align2::RIGHT_TOP) } else { (rect.left_top(), Align2::LEFT_TOP) };
            painter.text(at + vec2(if level < 128 { -5.0 } else { 5.0 }, 4.0), align, text, FontId::proportional(11.0), Color32::WHITE);
        }
        if tally.all <= 0.0 {
            painter.text(rect.center(), Align2::CENTER_CENTER, "Nothing is there", FontId::proportional(13.0), Color32::GRAY);
        }

        // What has run into either end, by the channel that has most there.
        let most = |levels: std::ops::Range<usize>| (1..4).map(|c| tally.share(c, levels.clone())).fold(0.0, f64::max) * 100.0;
        ui.horizontal(|ui| {
            ui.label(format!("Mean {:.0}", tally.mean(0))).on_hover_text("How light it is on average, from 0 to 255");
            ui.separator();
            ui.label(format!("Half below {}", tally.middle(0))).on_hover_text("Half of it is darker than this level");
        });
        ui.horizontal(|ui| {
            let hint = "How much has a colour that is down to nothing, and can show nothing darker";
            ui.label(format!("At 0: {:.1}%", most(0..1))).on_hover_text(hint);
            ui.separator();
            let hint = "How much has a colour that is at its fullest, and can show nothing lighter";
            ui.label(format!("At 255: {:.1}%", most(255..256))).on_hover_text(hint);
            if tally.part {
                ui.separator();
                ui.weak("By a sample").on_hover_text("An image this large is told by parts of it, spread all over");
            }
        });
    }
}
