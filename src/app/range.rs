//! The dialog that selects by colour, with a small picture of the image to
//! pick colours from and to see what would be selected.

use super::dialogs::confirm_row;
use super::panels::percent;
use super::{App, DocId};
use crate::color::{Pf, Rgba};
use crate::composite::flatten_to_layer;
use crate::range::{ColourRange, Wanted};
use crate::selection::SelectOp;
use crate::tiles::TileLayer;
use eframe::egui::{self, Color32, RichText, pos2, vec2};

/// The longer side of the small picture.
const SIDE: f32 = 380.0;

pub struct ColoursDialog {
    doc: DocId,
    /// What colours are looked for in: the image, or the active layer.
    image: TileLayer,
    layer: Option<TileLayer>,
    from_layer: bool,
    range: ColourRange,
    op: SelectOp,
    /// Show the image and not what would be selected.
    plain: bool,
    /// A small picture: its size, and its pixels in the image's numbers and
    /// as they look.
    small: ([usize; 2], Vec<Pf>, Vec<Color32>),
    /// That picture as it was last drawn, and for what.
    texture: Option<egui::TextureHandle>,
    drawn: Option<(ColourRange, bool, bool)>,
}

impl ColoursDialog {
    fn source(&self) -> &TileLayer {
        self.layer.as_ref().filter(|_| self.from_layer).unwrap_or(&self.image)
    }

    fn shrink(&mut self, space: &crate::colorspace::ColorSpace) {
        let of = self.source();
        let (w, h) = (of.width() as f32, of.height() as f32);
        let k = (SIDE / w.max(h)).min(1.0);
        let size = [(w * k).round().max(1.0), (h * k).round().max(1.0)];
        let at = |i: f32, n: f32, of: f32| ((i + 0.5) * of / n) as i32;
        let rows = (0..size[1] as i32).flat_map(|y| (0..size[0] as i32).map(move |x| (x as f32, y as f32)));
        let pixels: Vec<Pf> = rows.map(|(x, y)| of.get_f(at(x, size[0], w), at(y, size[1], h))).collect();
        let looks = pixels
            .iter()
            .map(|p| {
                let [r, g, b] = space.color_to_srgb(Rgba::from_premul(*p)).to_rgb8();
                Color32::from_rgba_unmultiplied(r, g, b, (p[3] * 255.0 + 0.5) as u8)
            })
            .collect();
        self.small = (size.map(|v| v as usize), pixels, looks);
    }

    fn picture(&self) -> egui::ColorImage {
        let (size, pixels, looks) = &self.small;
        if self.plain {
            return egui::ColorImage::new(*size, looks.clone());
        }
        // What is not selected is there faintly, to find one's way by.
        let parts = self.range.parts(pixels);
        let mix = |(part, c): (&f32, &Color32)| {
            let [r, g, b, a] = c.to_array();
            let grey = (0.2 * r as f32 + 0.7 * g as f32 + 0.1 * b as f32) * 0.25 + 8.0;
            let show = |v: u8| (v as f32 * part + (grey * a as f32 / 255.0 + 12.0) * (1.0 - part)) as u8;
            let red = show(r).saturating_add(((1.0 - part) * 26.0) as u8);
            Color32::from_rgb(red, show(g), show(b))
        };
        egui::ColorImage::new(*size, parts.iter().zip(looks).map(mix).collect())
    }
}

impl App {
    pub(super) fn open_colours(&mut self) {
        let fg = self.tools.fg;
        let Some(d) = self.active_doc() else { return };
        let c = d.state.space.color_from_srgb(fg);
        let mut dialog = ColoursDialog {
            doc: d.id,
            image: flatten_to_layer(d.source()),
            layer: d.has_picture().then(|| d.target().clone()),
            from_layer: false,
            range: ColourRange { has: vec![[c.r, c.g, c.b]], ..Default::default() },
            op: SelectOp::Replace,
            plain: false,
            small: Default::default(),
            texture: None,
            drawn: None,
        };
        dialog.shrink(&d.state.space);
        self.dialogs.colours = Some(dialog);
    }

    pub(super) fn colours_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialogs.colours.take() else { return };
        let Some(di) = self.doc_index(d.doc) else { return };
        let space = self.docs[di].doc.state.space.clone();
        let selected = self.docs[di].doc.selection().is_some();
        let mut result = None;
        egui::Modal::new(egui::Id::unique("specks-colours")).show(ctx, |ui| {
            ui.set_width(SIDE + 8.0);
            ui.heading("Select Colours");
            let was_from = d.from_layer;
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("colours-wanted").selected_text(d.range.wanted.name()).show_ui(ui, |ui| {
                    for wanted in Wanted::ALL {
                        ui.selectable_value(&mut d.range.wanted, wanted, wanted.name());
                    }
                });
                if d.range.wanted == Wanted::Picked {
                    let swatches = |ui: &mut egui::Ui, of: &mut Vec<[f32; 3]>, hint: &str| {
                        let mut gone = None;
                        for (i, [r, g, b]) in of.iter().enumerate() {
                            let [r, g, b] = space.color_to_srgb(Rgba::rgb(*r, *g, *b)).to_rgb8();
                            let swatch = egui::Button::new("").fill(Color32::from_rgb(r, g, b)).min_size(vec2(18.0, 18.0));
                            if ui.add(swatch).on_hover_text(hint).clicked() {
                                gone = Some(i);
                            }
                        }
                        gone.map(|i| of.remove(i));
                    };
                    ui.scope(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        swatches(ui, &mut d.range.has, "Selected. Click to forget it");
                        if !d.range.not.is_empty() {
                            ui.label("but not");
                            swatches(ui, &mut d.range.not, "Not selected. Click to forget it");
                        }
                    });
                }
            });
            let now = Some((d.range.clone(), d.plain, d.from_layer));
            if d.drawn != now {
                d.texture = Some(ctx.load_texture("specks-colours", d.picture(), Default::default()));
                d.drawn = now;
            }
            let id = d.texture.as_ref().map(|t| t.id()).unwrap_or_default();
            let size = vec2(d.small.0[0] as f32, d.small.0[1] as f32);
            let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
            let uv = egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            ui.painter().rect_filled(rect, 0.0, Color32::from_gray(90));
            ui.painter().image(id, rect, uv, Color32::WHITE);
            let picks = d.range.wanted == Wanted::Picked;
            let response = if picks { response.on_hover_cursor(egui::CursorIcon::Crosshair) } else { response };
            if picks
                && (response.clicked() || response.dragged())
                && let Some(at) = response.interact_pointer_pos().filter(|p| rect.contains(*p))
            {
                let (x, y) = ((at.x - rect.min.x) as usize, (at.y - rect.min.y) as usize);
                let p = d.small.1[y.min(d.small.0[1] - 1) * d.small.0[0] + x.min(d.small.0[0] - 1)];
                if p[3] > 0.01 {
                    let c = [p[0] / p[3], p[1] / p[3], p[2] / p[3]];
                    let (add, less) = ui.input(|i| (i.modifiers.shift, i.modifiers.alt));
                    let list = if less { &mut d.range.not } else { &mut d.range.has };
                    // Dragging goes on with the colour it began with.
                    if !add && !less {
                        list.clear();
                        d.range.not.clear();
                        d.range.has = vec![c];
                    } else {
                        if response.dragged() && !response.drag_started() {
                            list.pop();
                        }
                        if list.len() < 8 {
                            list.push(c);
                        }
                    }
                }
            }
            if picks {
                ui.label(RichText::new("Click a colour to select it; with Shift one more, with Alt one to leave out.").weak());
            }
            percent(ui, &mut d.range.reach, "Reach").on_hover_text("How unlike the colours may be and still be selected");
            ui.horizontal(|ui| {
                ui.checkbox(&mut d.range.invert, "All the others");
                if d.layer.is_some() {
                    ui.checkbox(&mut d.from_layer, "Of this layer only");
                }
                ui.checkbox(&mut d.plain, "Show the image");
            });
            if selected {
                ui.horizontal(|ui| {
                    ui.label("What is selected now");
                    for (op, name) in [
                        (SelectOp::Replace, "goes"),
                        (SelectOp::Add, "stays"),
                        (SelectOp::Intersect, "is narrowed"),
                        (SelectOp::Subtract, "loses these"),
                    ] {
                        ui.selectable_value(&mut d.op, op, name);
                    }
                });
            }
            if d.from_layer != was_from {
                d.shrink(&space);
            }
            if d.drawn != Some((d.range.clone(), d.plain, d.from_layer)) {
                ctx.request_repaint();
            }
            result = confirm_row(ui, "Select");
        });
        match result {
            Some(true) => {
                let area = d.range.select(d.source());
                let op = if selected { d.op } else { SelectOp::Replace };
                let doc = &mut self.docs[di].doc;
                if doc.select(area, op, "Select colours") {
                    let range = d.range.with_colours(|c| doc.state.space.color_to_srgb(c));
                    self.record(d.doc, crate::routine::Step::Colours { range, op, layer: d.from_layer });
                }
                if self.docs[di].doc.selection().is_none() {
                    self.notify("Nothing is selected");
                }
            }
            Some(false) => {}
            None => self.dialogs.colours = Some(d),
        }
    }
}
