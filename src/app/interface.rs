//! How Specks itself looks: light or dark, and how large.

use super::App;
use super::dialogs::ABOVE_IMAGES;
use crate::settings::{InterfaceSettings, Shade};
use eframe::egui::{self, Color32, RichText, Slider, Stroke, Theme, ThemePreference, Visuals, vec2};

/// The sizes there are to choose from, in percent.
const SIZES: [u32; 9] = [75, 90, 100, 110, 125, 140, 160, 180, 200];

/// Panels of a middle grey, beside which colours look neither lighter nor
/// darker than they are.
fn grey() -> Visuals {
    let mut v = Visuals::dark();
    let ground = |c: Color32| Color32::from_gray(58 + (c.r() as f32 * 0.75) as u8);
    let mark = |c: Color32| Color32::from_gray(255 - ((255 - c.r()) as f32 * 0.35) as u8);
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.bg_fill = ground(w.bg_fill);
        w.weak_bg_fill = ground(w.weak_bg_fill);
        w.fg_stroke.color = mark(w.fg_stroke.color);
        w.bg_stroke.color = if w.bg_stroke.width > 0.0 { ground(w.bg_stroke.color) } else { w.bg_stroke.color };
    }
    v.window_fill = ground(v.window_fill);
    v.panel_fill = ground(v.panel_fill);
    v.extreme_bg_color = Color32::from_gray(54);
    v.window_stroke = Stroke::new(1.0, Color32::from_gray(122));
    v.weak_text_alpha = 0.75;
    v.warn_fg_color = Color32::from_rgb(255, 190, 90);
    v
}

/// How light it is round the images, and behind one in its window.
pub(super) fn around(of: &InterfaceSettings, visuals: &Visuals) -> [Color32; 2] {
    let light = match of.around {
        Some(light) => light,
        None if !visuals.dark_mode => 200,
        None if of.shade == Shade::Grey => 100,
        None => 38,
    };
    [light - light / 8 - light.min(10), light].map(Color32::from_gray)
}

impl InterfaceSettings {
    fn apply(&self, ctx: &egui::Context) {
        ctx.set_visuals_of(Theme::Dark, if self.shade == Shade::Grey { grey() } else { Visuals::dark() });
        ctx.set_theme(match self.shade {
            Shade::System => ThemePreference::System,
            Shade::Light => ThemePreference::Light,
            Shade::Grey | Shade::Dark => ThemePreference::Dark,
        });
        ctx.set_zoom_factor(self.size.clamp(SIZES[0], SIZES[SIZES.len() - 1]) as f32 / 100.0);
    }
}

impl App {
    /// Look as is set, from the next frame on.
    pub(super) fn show_interface(&mut self, ctx: &egui::Context) {
        if self.interface_shown.as_ref() != Some(&self.interface) {
            self.interface.apply(ctx);
            self.interface_shown = Some(self.interface.clone());
        }
    }

    pub(super) fn interface_window(&mut self, ctx: &egui::Context) {
        let mut open = self.dialogs.interface;
        let at = self.mdi_rect.left_top() + vec2(30.0, 30.0);
        let window = egui::Window::new("Interface").order(ABOVE_IMAGES).open(&mut open).resizable(false).default_pos(at);
        let set = &mut self.interface;
        window.show(ctx, |ui| {
            ui.label("Panels and menus are");
            ui.horizontal(|ui| {
                for shade in Shade::ALL {
                    ui.selectable_value(&mut set.shade, shade, shade.name());
                }
            });
            ui.add_space(6.0);
            ui.label("Everything in them is this large:");
            ui.horizontal(|ui| {
                for size in SIZES {
                    ui.selectable_value(&mut set.size, size, format!("{size}%"));
                }
            });
            ui.weak("Images keep their size.");
            ui.add_space(6.0);
            let mut own = set.around.is_some();
            let [_, now] = around(set, ui.visuals());
            if ui.checkbox(&mut own, "A grey of its own round the images").changed() {
                set.around = own.then_some(now.r());
            }
            if let Some(light) = &mut set.around {
                let mut part = *light as f32 / 2.55;
                if ui.add(Slider::new(&mut part, 0.0..=100.0).text("How light").suffix("%").max_decimals(0)).changed() {
                    *light = (part * 2.55).round() as u8;
                }
                ui.label(RichText::new("What is round a picture changes how light it looks").weak().small());
            }
        });
        self.dialogs.interface = open;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_can_be_read_on_every_ground() {
        for v in [Visuals::dark(), grey(), Visuals::light()] {
            let far = |a: Color32, b: Color32| (a.r() as i32 - b.r() as i32).abs();
            assert!(far(v.text_color(), v.panel_fill) > 90);
            for w in [&v.widgets.inactive, &v.widgets.hovered, &v.widgets.active] {
                assert!(far(w.fg_stroke.color, w.weak_bg_fill) > 90, "{w:?}");
            }
        }
    }

    #[test]
    fn it_is_darker_between_the_windows_than_in_them() {
        for light in [0, 5, 38, 128, 255] {
            let set = InterfaceSettings { around: Some(light), ..Default::default() };
            let [outside, inside] = around(&set, &Visuals::dark());
            assert!(outside.r() <= inside.r() && inside.r() == light);
        }
    }
}
