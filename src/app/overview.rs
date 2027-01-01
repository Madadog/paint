//! The whole image in a small window, to see it at a glance and to go about
//! in it.

use super::App;
use super::dialogs::ABOVE_IMAGES;
use crate::projection::Projection;
use crate::seen::Seen;
use crate::view::{CanvasStyle, View, paint_canvas};
use eframe::egui::{self, Color32, PointerButton, Sense, Slider, Stroke, Vec2, vec2};
use std::time::Instant;

/// How high the picture is at most, for its width.
const TALL: f32 = 1.2;

#[derive(Default)]
pub struct Overview {
    pub open: bool,
    seen: Seen,
    mirror: bool,
}

impl App {
    pub(super) fn overview_window(&mut self, ctx: &egui::Context, deadline: Instant) {
        let mut open = self.dialogs.overview.open;
        if open {
            let at = self.mdi_rect.right_top() + vec2(-276.0, 16.0);
            let window = egui::Window::new("Overview").order(ABOVE_IMAGES).open(&mut open).default_pos(at);
            window.default_width(250.0).min_width(150.0).resizable([true, false]).show(ctx, |ui| self.overview(ui, deadline));
        }
        self.dialogs.overview.open = open;
        // The image shows itself as it is by other means.
        for entry in &mut self.docs {
            if !open || Some(entry.doc.id) != self.active.and_then(|id| self.views.iter().find(|v| v.id == id)).map(|v| v.doc) {
                entry.small = None;
            }
        }
    }

    fn overview(&mut self, ui: &mut egui::Ui, deadline: Instant) {
        let width = ui.available_width();
        let Some(vi) = self.active_view_index() else {
            ui.weak("No image is open.");
            return;
        };
        let Some(di) = self.doc_index(self.views[vi].doc) else { return };
        let entry = &mut self.docs[di];
        let size = vec2(entry.doc.width() as f32, entry.doc.height() as f32);
        let high = (width * size.y / size.x).clamp(40.0, width * TALL).round();
        let (rect, resp) = ui.allocate_exact_size(vec2(width, high), Sense::click_and_drag());

        // A view of its own, just large enough.
        let mut whole = View::new(0, entry.doc.id, size, 0);
        whole.mirror = self.dialogs.overview.mirror;
        whole.set_zoom((width / size.x).min(high / size.y));
        let small = entry.small.get_or_insert_with(|| {
            let (w, h) = (entry.doc.width(), entry.doc.height());
            Projection::new(format!("small{}", entry.doc.id), w, h)
        });
        small.set_screen(&self.screen, self.proof.as_ref(), self.dialogs.overview.seen);
        let style = CanvasStyle {
            backdrop: ui.visuals().extreme_bg_color,
            checker: self.checker.as_ref().map(|t| t.id()).unwrap_or_default(),
            checker_size: 4.0,
            pixel_grid: false,
            wrap: [false; 2],
        };
        let painter = ui.painter_at(rect);
        if !paint_canvas(&painter, rect, &whole, &entry.doc, small, &style, self.frame, deadline, &mut self.quads) {
            ui.ctx().request_repaint();
        }

        // What can be seen of it in its window.
        let view = &mut self.views[vi];
        let (t, there) = (whole.transform(rect), view.transform(view.canvas_rect));
        let c = view.canvas_rect;
        let corners = [c.left_top(), c.right_top(), c.right_bottom(), c.left_bottom()].map(|p| t.doc_to_screen(there.screen_to_doc(p)));
        for (width, colour) in [(3.0, Color32::from_black_alpha(140)), (1.5, Color32::WHITE)] {
            painter.add(egui::Shape::closed_line(corners.to_vec(), Stroke::new(width, colour)));
        }
        if resp.is_pointer_button_down_on()
            && ui.input(|i| i.pointer.button_down(PointerButton::Primary))
            && let Some(p) = resp.interact_pointer_pos()
        {
            view.center = t.screen_to_doc(p).clamp(Vec2::ZERO, size);
            view.auto_fit = false;
        }
        let turned = if resp.hovered() { ui.input(|i| i.smooth_scroll_delta().y) } else { 0.0 };
        if turned != 0.0 {
            view.zoom_about(c, c.center(), (turned * 0.005).exp());
        }

        ui.horizontal(|ui| {
            ui.spacing_mut().slider_width = (width - 120.0).max(40.0);
            let ppp = ui.ctx().pixels_per_point();
            let mut zoom = view.zoom * ppp * 100.0;
            let slider = Slider::new(&mut zoom, 2.0..=3200.0).logarithmic(true).suffix("%").max_decimals(0);
            if ui.add(slider).on_hover_text("How large the image is in its window").changed() {
                view.zoom_about(c, c.center(), zoom / 100.0 / ppp / view.zoom);
            }
        });
        let set = &mut self.dialogs.overview;
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("specks-overview-seen").selected_text(set.seen.name()).show_ui(ui, |ui| {
                for seen in Seen::ALL {
                    ui.selectable_value(&mut set.seen, seen, seen.name()).on_hover_text(seen.hint());
                }
            });
            ui.checkbox(&mut set.mirror, "Mirrored").on_hover_text("What is amiss in a drawing shows when it is the other way round");
        });
    }
}
