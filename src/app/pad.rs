//! The mixing pad: a small surface beside the picture to lay colours on and
//! mix them, as on a painter's palette, and to take them up from.

use super::dialogs::ABOVE_IMAGES;
use super::{App, colors::Look};
use crate::brush::{Brush, EngineKind, RawSample, Stroke, StrokeParams};
use crate::color::{Pf, Rgba};
use crate::colorspace::{ColorSpace, Standard};
use crate::composite::flatten_to_layer;
use crate::document::Document;
use crate::tiles::IRect;
use eframe::egui::{self, Color32, PointerButton, Pos2, Rect, Sense, Slider, TextureHandle, Vec2, vec2};
use std::path::{Path, PathBuf};

const SIZE: [i32; 2] = [480, 320];
/// The pad itself, where there is no paint.
const BARE: [f32; 3] = [0.9, 0.885, 0.86];

#[derive(Clone, Copy, PartialEq)]
enum Does {
    Lay,
    Mix,
    Take,
    Clean,
}

impl Does {
    const ALL: [(Does, &'static str, &'static str); 4] = [
        (Does::Lay, "Paint", "Lay the colour in hand on the pad. It mixes with what it goes over."),
        (Does::Mix, "Mix", "Work the colours that lie there into each other"),
        (Does::Take, "Take Up", "Paint with the colour that is clicked. The other tools do this with Alt or the right button."),
        (Does::Clean, "Clean", "Wipe paint off the pad"),
    ];
}

pub struct Pad {
    pub open: bool,
    does: Does,
    size: f32,
    doc: Option<Document>,
    stroke: Option<Stroke>,
    texture: Option<(TextureHandle, ColorSpace)>,
    /// What of it the texture does not show yet.
    stale: IRect,
    /// Differs from what its file holds.
    unsaved: bool,
}

impl Default for Pad {
    fn default() -> Self {
        Self { open: false, does: Does::Lay, size: 36.0, doc: None, stroke: None, texture: None, stale: IRect::EMPTY, unsaved: false }
    }
}

fn fresh() -> Document {
    Document::new_in(0, "Mixing pad", SIZE[0], SIZE[1], None, ColorSpace::standard(Standard::DisplayP3))
}

impl Pad {
    fn everything() -> IRect {
        IRect::new(0, 0, SIZE[0], SIZE[1])
    }

    /// Have the pad there, as it was left if `file` has it.
    fn lay_out(&mut self, file: Option<&Path>) {
        if self.doc.is_some() {
            return;
        }
        let kept = file.filter(|f| f.exists()).and_then(|f| match crate::io::load(f, 0) {
            Ok(doc) if [doc.width(), doc.height()] == SIZE && doc.active_layer().has_paint() => Some(doc),
            Ok(_) => None,
            Err(e) => {
                log::warn!("cannot read {}: {e}", f.display());
                None
            }
        });
        self.doc = Some(kept.unwrap_or_else(fresh));
        self.stale = Self::everything();
    }

    /// Put the pad by for the next time.
    pub(super) fn keep(&mut self, file: Option<&Path>) {
        if let (true, Some(doc), Some(file)) = (self.unsaved, &self.doc, file) {
            if let Err(e) = crate::io::save(doc, file) {
                log::warn!("cannot write {}: {e}", file.display());
            }
            self.unsaved = false;
        }
    }

    fn brush(&self) -> Brush {
        let base = Brush { size: self.size, size_pressure: 0.3, spacing: 0.07, smoothing: 0.0, pigment: true, ..Brush::default() };
        match self.does {
            Does::Mix => Brush { engine: EngineKind::Smudge, hardness: 0.6, strength: 0.85, flow_pressure: 0.3, ..base },
            Does::Clean => Brush { engine: EngineKind::Stamp, hardness: 0.8, erase: true, ..base },
            _ => Brush { engine: EngineKind::Mixer, hardness: 0.7, flow: 0.7, flow_pressure: 0.6, wetness: 0.35, pickup: 0.3, ..base },
        }
    }

    /// The colour that lies at a place, in sRGB.
    fn colour_at(&self, at: Vec2) -> Option<Rgba> {
        let doc = self.doc.as_ref()?;
        let [r, g, b, a] = doc.active_layer().pixels.get(at.x.floor() as i32, at.y.floor() as i32).map(|v| v as f32 / 65535.0);
        (a > 0.1).then(|| doc.state.space.color_to_srgb(Rgba::rgb(r / a, g / a, b / a)))
    }

    fn press(&mut self, color: Rgba, first: RawSample, eraser: bool) {
        let brush = self.brush();
        let Some(doc) = &mut self.doc else { return };
        let params =
            StrokeParams { brush, color, zoom: 1.0, seed: doc.revision(), erase: eraser, clone_source: None, symmetry: Vec::new() };
        self.stroke = Some(Stroke::begin(doc, params, first));
    }

    fn release(&mut self) {
        if let (Some(stroke), Some(doc)) = (self.stroke.take(), &mut self.doc) {
            stroke.end(doc);
            self.unsaved = true;
        }
    }

    /// Bring the texture up to date with what has been painted.
    fn texture(&mut self, ctx: &egui::Context, screen: &ColorSpace) -> Option<egui::TextureId> {
        let doc = self.doc.as_mut()?;
        let mut stale = self.stale.union(doc.take_damage().rect);
        if self.texture.as_ref().is_none_or(|(_, s)| s != screen) {
            stale = Self::everything();
        }
        let stale = stale.intersect(Self::everything());
        self.stale = IRect::EMPTY;
        if !stale.is_empty() {
            // While it is being wiped, as the stroke will leave it.
            let wiping = self.stroke.is_some() && self.does == Does::Clean;
            let pixels = if wiping { flatten_to_layer(doc.source()) } else { doc.active_layer().pixels.clone() };
            let mut paint: Vec<Pf> = Vec::new();
            pixels.read_rect(stale, &mut paint);
            let look = Look { space: doc.state.space.clone(), screen: screen.clone() };
            let picture = egui::ColorImage::new(
                [stale.width() as usize, stale.height() as usize],
                paint.iter().map(|p| look.c32([0, 1, 2].map(|k| p[k] + BARE[k] * (1.0 - p[3])))).collect(),
            );
            match &mut self.texture {
                Some((texture, s)) if s == screen => {
                    texture.set_partial([stale.x0 as usize, stale.y0 as usize], picture, egui::TextureOptions::LINEAR)
                }
                texture => *texture = Some((ctx.load_texture("specks-pad", picture, egui::TextureOptions::LINEAR), screen.clone())),
            }
        }
        self.texture.as_ref().map(|(t, _)| t.id())
    }
}

impl App {
    /// Where the pad is kept between times.
    fn pad_file(&self) -> Option<PathBuf> {
        Some(self.settings_path.as_ref()?.parent()?.join("mixing-pad.ora"))
    }

    pub(super) fn keep_pad(&mut self) {
        let file = self.pad_file();
        self.dialogs.pad.keep(file.as_deref());
    }

    pub(super) fn pad_window(&mut self, ctx: &egui::Context) {
        if !self.dialogs.pad.open {
            if self.dialogs.pad.unsaved {
                self.dialogs.pad.release();
                self.keep_pad();
            }
            return;
        }
        let mut pad = std::mem::take(&mut self.dialogs.pad);
        pad.lay_out(self.pad_file().as_deref());
        let mut open = true;
        let at = self.mdi_rect.left_bottom() + vec2(16.0, -340.0);
        let frame = egui::Window::new("Mixing Pad").order(ABOVE_IMAGES).open(&mut open).collapsible(false);
        frame.default_pos(at).default_width(360.0).min_width(300.0).resizable([true, false]).show(ctx, |ui| self.pad(ui, &mut pad));
        pad.open = open;
        self.dialogs.pad = pad;
    }

    fn pad(&mut self, ui: &mut egui::Ui, pad: &mut Pad) {
        ui.horizontal(|ui| {
            for (does, name, hint) in Does::ALL {
                ui.selectable_value(&mut pad.does, does, name).on_hover_text(hint);
            }
            ui.spacing_mut().slider_width = 70.0;
            ui.add(Slider::new(&mut pad.size, 6.0..=120.0).logarithmic(true).fixed_decimals(0).show_value(false)).on_hover_text("Size");
        });
        let width = ui.available_width().max(200.0);
        let size = vec2(width, width * SIZE[1] as f32 / SIZE[0] as f32);
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let scale = SIZE[0] as f32 / rect.width();
        let place = |p: Pos2| (p - rect.min) * scale;

        let pen = self.tablet.pen_in_use(self.now);
        let (alt, moved) = ui.input(|i| {
            let moved: Vec<Pos2> =
                i.events.iter().filter_map(|e| if let egui::Event::PointerMoved(p) = e { Some(*p) } else { None }).collect();
            (i.modifiers.alt, moved)
        });
        let pressure = if pen { self.tablet.frame_samples.last().map_or(0.2, |s| s.pressure) } else { 1.0 };
        let now = self.now;
        let sample = |p: Pos2, pressure: f32, time: f64| RawSample { pos: place(p), pressure, tilt: Vec2::ZERO, time };
        let take = pad.does == Does::Take || alt;
        let held = resp.is_pointer_button_down_on();
        if let Some(p) = resp.interact_pointer_pos().filter(|_| held) {
            let main = ui.input(|i| i.pointer.button_down(PointerButton::Primary));
            if pad.stroke.is_none() && (take || !main) {
                if let Some(c) = pad.colour_at(place(p)) {
                    self.set_fg(c);
                }
            } else if let (Some(stroke), Some(doc)) = (&mut pad.stroke, &mut pad.doc) {
                let samples: Vec<RawSample> = if pen && !self.tablet.frame_samples.is_empty() {
                    self.tablet.frame_samples.iter().map(|s| sample(s.pos, s.pressure, s.time)).collect()
                } else {
                    moved.iter().map(|p| sample(*p, pressure, now)).collect()
                };
                stroke.add(doc, &samples);
            } else {
                let first = ui.input(|i| i.pointer.press_origin()).unwrap_or(p);
                pad.press(self.tools.fg, sample(first, pressure, now), pen && self.tablet.pen.eraser);
            }
            ui.ctx().request_repaint();
        } else {
            pad.release();
        }

        if let Some(id) = pad.texture(ui.ctx(), &self.screen) {
            let whole = Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0));
            ui.painter().image(id, rect, whole, Color32::WHITE);
        }
        if let Some(p) = resp.hover_pos() {
            if take {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
            } else {
                let r = pad.size / scale / 2.0;
                ui.painter().with_clip_rect(rect).circle_stroke(p, r, egui::Stroke::new(1.0, Color32::from_black_alpha(140)));
                ui.painter().with_clip_rect(rect).circle_stroke(p, r + 1.0, egui::Stroke::new(1.0, Color32::from_white_alpha(140)));
            }
        }
        ui.horizontal(|ui| {
            let Some(doc) = &mut pad.doc else { return };
            if ui.add_enabled(doc.undo_depth() > 0, egui::Button::new("Undo")).clicked() {
                doc.undo();
                pad.unsaved = true;
            }
            if ui.button("Clear").on_hover_text("Wipe the whole pad. Undo brings it back.").clicked() {
                doc.clear_layer();
                pad.unsaved = true;
            }
            ui.weak("Alt or the right button takes up a colour");
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_are_laid_mixed_taken_up_and_kept() {
        let folder = std::env::temp_dir().join(format!("specks-pad-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("mixing-pad.ora");
        let mut pad = Pad::default();
        pad.lay_out(Some(&file));
        let sample = |x: f32, y: f32, time: f64| RawSample { pos: vec2(x, y), pressure: 1.0, tilt: Vec2::ZERO, time };
        let stroke = |pad: &mut Pad, does: Does, color: Rgba, (x0, x1): (f32, f32)| {
            pad.does = does;
            pad.press(color, sample(x0, 100.0, 0.0), false);
            let way: Vec<RawSample> = (1..=40).map(|i| sample(x0 + (x1 - x0) * i as f32 / 40.0, 100.0, i as f64 * 0.01)).collect();
            pad.stroke.as_mut().unwrap().add(pad.doc.as_mut().unwrap(), &way);
            pad.release();
        };
        let (blue, yellow) = (Rgba::rgb(0.08, 0.35, 0.75), Rgba::rgb(0.98, 0.88, 0.15));
        stroke(&mut pad, Does::Lay, blue, (50.0, 150.0));
        let laid = pad.colour_at(vec2(100.0, 100.0)).unwrap();
        assert!((laid.r - blue.r).abs() < 0.05 && (laid.b - blue.b).abs() < 0.05, "{laid:?}");
        stroke(&mut pad, Does::Lay, yellow, (150.0, 260.0));
        for _ in 0..3 {
            stroke(&mut pad, Does::Mix, blue, (110.0, 200.0));
            stroke(&mut pad, Does::Mix, blue, (200.0, 110.0));
        }
        let mixed = (110..200).filter_map(|x| pad.colour_at(vec2(x as f32, 100.0)));
        assert!(mixed.into_iter().any(|c| c.g > c.r + 0.08 && c.g > c.b + 0.05), "blue and yellow make green");
        assert!(pad.colour_at(vec2(400.0, 300.0)).is_none());
        stroke(&mut pad, Does::Clean, blue, (230.0, 250.0));
        assert!(pad.colour_at(vec2(240.0, 100.0)).is_none());
        // It is there again the next time.
        pad.keep(Some(&file));
        let mut again = Pad::default();
        again.lay_out(Some(&file));
        let (a, b) = (pad.colour_at(vec2(60.0, 100.0)).unwrap(), again.colour_at(vec2(60.0, 100.0)).unwrap());
        assert!((a.r - b.r).abs() < 0.01 && (a.b - b.b).abs() < 0.01);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
