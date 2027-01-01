//! A window of colours that go with the one in hand, and of those an image
//! is made of.

use super::App;
use super::dialogs::ABOVE_IMAGES;
use super::panels::{color32, swatch};
use crate::color::Rgba;
use crate::document::DocId;
use crate::harmony::{self, Rule};
use crate::palette::Palette;
use crate::pixel;
use eframe::egui::{self, Color32, Sense, Stroke, Vec2, vec2};
use std::f32::consts::TAU;

/// How many colours there are in a row.
const ROW: usize = 9;
const SQUARE: f32 = 33.0;

pub struct Harmony {
    pub open: bool,
    rule: Rule,
    /// On the wheel painters use.
    paints: bool,
    /// The colour the others go with, and the one that was last taken from
    /// here: taking one does not change what they go with.
    of: Rgba,
    taken: Rgba,
    /// The main colours of an image, and how many are wanted.
    image: Option<(DocId, Vec<Rgba>)>,
    count: usize,
}

impl Default for Harmony {
    fn default() -> Self {
        Self { open: false, rule: Rule::default(), paints: false, of: Rgba::BLACK, taken: Rgba::BLACK, image: None, count: 9 }
    }
}

impl App {
    pub(super) fn harmony_window(&mut self, ctx: &egui::Context) {
        if !self.dialogs.harmony.open {
            return;
        }
        let mut set = std::mem::take(&mut self.dialogs.harmony);
        if self.tools.fg != set.taken {
            (set.of, set.taken) = (self.tools.fg, self.tools.fg);
        }
        let mut open = true;
        let at = self.mdi_rect.left_top() + vec2(16.0, 16.0);
        let window = egui::Window::new("Colours That Go Together").order(ABOVE_IMAGES).open(&mut open).collapsible(false);
        window.default_pos(at).resizable(false).show(ctx, |ui| self.harmony(ui, &mut set));
        set.open = open;
        self.dialogs.harmony = set;
    }

    fn harmony(&mut self, ui: &mut egui::Ui, set: &mut Harmony) {
        let mut chosen = None;
        let own = harmony::lch(set.of);
        let hues = harmony::hues(own[2], set.rule, set.paints);
        // By how much the lighter and the darker ones differ.
        let shades: Vec<[Rgba; 3]> = hues
            .iter()
            .enumerate()
            .map(|(i, hue)| {
                let at = |by: f32| harmony::from_lch([(own[0] + by).clamp(0.05, 0.98), own[1], *hue]);
                [at(0.16), if i == 0 { set.of } else { at(0.0) }, at(-0.16)]
            })
            .collect();
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        ui.horizontal(|ui| {
            for rule in Rule::ALL {
                ui.selectable_value(&mut set.rule, rule, rule.name()).on_hover_text(rule.hint());
            }
        });
        ui.horizontal(|ui| {
            self.wheel_of(ui, own, &hues, set);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(2.0);
                for tone in 0..3 {
                    ui.horizontal(|ui| {
                        for column in &shades {
                            self.offer(ui, column[tone], 36.0, &mut chosen);
                        }
                    });
                }
            });
        });
        ui.checkbox(&mut set.paints, "On the painters' wheel").on_hover_text(
            "Red across from green, yellow from violet, blue from orange. Otherwise equal steps round the wheel look equally large.",
        );
        ui.separator();
        let rows = [
            ("Darker and lighter", harmony::tones(set.of, ROW)),
            ("Greyer and more vivid", harmony::strengths(set.of, ROW)),
            ("Into the background colour", harmony::between(set.of, self.tools.bg, ROW)),
        ];
        for (name, row) in &rows {
            self.row_of(ui, name, row, &mut chosen);
        }
        if ui.button("Make a Palette of These").clicked() {
            let all = shades.iter().flatten().chain(rows.iter().flat_map(|(_, row)| row));
            self.palette_of("Together", all.copied());
        }
        ui.separator();
        let id = self.active_doc().map(|d| d.id);
        if set.image.as_ref().is_some_and(|(of, _)| !self.docs.iter().any(|e| e.doc.id == *of)) {
            set.image = None;
        }
        ui.horizontal(|ui| {
            let look = ui.add_enabled(id.is_some(), egui::Button::new("Colours of the Image"));
            let asked = look.on_hover_text("The ones that stand for all of it best, as it is now").clicked();
            ui.spacing_mut().slider_width = 70.0;
            let changed = ui.add(egui::Slider::new(&mut set.count, 3..=36).text("of them")).changed();
            if asked || (changed && set.image.is_some()) {
                set.image = self.main_colours(set.count);
            }
        });
        if let Some((_, colours)) = &set.image {
            for row in colours.chunks(ROW) {
                self.row_of(ui, "", row, &mut chosen);
            }
            if ui.button("Make a Palette of Them").clicked() {
                let name = self.active_doc().map(|d| d.name.clone()).unwrap_or_default();
                let name = std::path::Path::new(&name).file_stem().and_then(|n| n.to_str()).unwrap_or("Image").to_owned();
                self.palette_of(&name, colours.iter().copied());
            }
        }
        match chosen {
            Some((c, true)) => self.set_bg(c),
            Some((c, false)) => {
                set.taken = c;
                self.set_fg(c);
                // As it is kept, which may not be to the last digit.
                set.taken = self.tools.fg;
            }
            None => {}
        }
    }

    /// A colour to click: with the right button, for the background.
    fn offer(&self, ui: &mut egui::Ui, c: Rgba, size: f32, chosen: &mut Option<(Rgba, bool)>) {
        let r = swatch(ui, &self.screen, c, size, false).on_hover_text(c.hex());
        if r.clicked() || r.secondary_clicked() {
            *chosen = Some((c, r.secondary_clicked()));
        }
    }

    fn row_of(&self, ui: &mut egui::Ui, name: &str, row: &[Rgba], chosen: &mut Option<(Rgba, bool)>) {
        if !name.is_empty() {
            ui.label(egui::RichText::new(name).weak().small());
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            row.iter().for_each(|c| self.offer(ui, *c, SQUARE, chosen));
        });
    }

    /// The ring of hues, as light and as vivid as the colour, with a mark for
    /// each that goes with it. Dragging on it turns them all.
    fn wheel_of(&mut self, ui: &mut egui::Ui, own: [f32; 3], hues: &[f32], set: &mut Harmony) {
        const PARTS: usize = 72;
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(116.0), Sense::click_and_drag());
        let (outer, inner) = (56.0, 40.0);
        let way = |hue: f32| Vec2::angled((hue - 0.25) * TAU);
        // A grey would leave nothing to see.
        let light = own[0].clamp(0.35, 0.85);
        let mut ring = egui::Mesh::default();
        for i in 0..=PARTS {
            let hue = i as f32 / PARTS as f32;
            let c = color32(self.screen.color_from_srgb(harmony::from_lch([light, own[1].max(0.1), hue])));
            ring.colored_vertex(rect.center() + way(hue) * inner, c);
            ring.colored_vertex(rect.center() + way(hue) * outer, c);
            if i < PARTS {
                let n = i as u32 * 2;
                ring.add_triangle(n, n + 1, n + 2);
                ring.add_triangle(n + 1, n + 3, n + 2);
            }
        }
        let painter = ui.painter();
        painter.add(egui::Shape::mesh(ring));
        for (i, hue) in hues.iter().enumerate().rev() {
            let at = rect.center() + way(*hue) * ((outer + inner) / 2.0);
            painter.line_segment([rect.center(), rect.center() + way(*hue) * inner], Stroke::new(1.0, ui.visuals().weak_text_color()));
            let size = if i == 0 { 8.0 } else { 5.5 };
            painter.circle(
                at,
                size,
                color32(self.screen.color_from_srgb(harmony::from_lch([own[0], own[1], *hue]))),
                Stroke::new(3.0, Color32::BLACK),
            );
            painter.circle_stroke(at, size, Stroke::new(1.5, Color32::WHITE));
        }
        if let Some(p) = resp.interact_pointer_pos().filter(|p| p.distance(rect.center()) > 4.0) {
            let hue = ((p - rect.center()).angle() / TAU + 0.25).rem_euclid(1.0);
            // Of a black, a white or a grey no hue would show.
            let [light, chroma] = if own[1] < 0.03 { [0.65, 0.15] } else { [own[0], own[1]] };
            let c = harmony::from_lch([light, chroma, hue]);
            self.set_fg(c);
            (set.of, set.taken) = (self.tools.fg, self.tools.fg);
        }
    }

    /// The colours that stand best for the image in front.
    fn main_colours(&self, count: usize) -> Option<(DocId, Vec<Rgba>)> {
        let d = self.active_doc()?;
        let mut flat = crate::composite::flatten_to_layer(d.source());
        if let Some(convert) = d.state.space.to_srgb() {
            flat = convert.layer(&flat);
        }
        let counts = pixel::colours_in(std::iter::once(&flat));
        Some((d.id, harmony::telling(&counts, count)))
    }

    /// Keep colours as a palette, each once.
    fn palette_of(&mut self, name: &str, colours: impl Iterator<Item = Rgba>) {
        let mut colors: Vec<Rgba> = Vec::new();
        for c in colours {
            if !colors.iter().any(|o| o.to_rgb8() == c.to_rgb8()) {
                colors.push(c);
            }
        }
        self.notify(format!("Made a palette of {} colours", colors.len()));
        self.add_palette(Palette { name: name.to_owned(), colors });
    }
}
