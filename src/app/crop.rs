//! The crop tool: a frame over the image, pulled by its sides and corners,
//! and turned to set what leans straight.

use super::canvas::Drag;
use super::rulers::Moving;
use super::transform::{Handle, hit_frame, resize_icon};
use super::{App, ViewId};
use crate::crop::{Frame, off_straight};
use crate::document::DocId;
use crate::tools::Tool;
use crate::view::{ViewTransform, paint_outline};
use eframe::egui::{self, Color32, CursorIcon, Modifiers, PointerButton, Pos2, Vec2, vec2};

/// The shapes a frame can keep to: a name, and how wide and high.
const SHAPES: [(&str, [f32; 2]); 9] = [
    ("Any shape", [0.0, 0.0]),
    ("As the image", [0.0, 0.0]),
    ("1 : 1", [1.0, 1.0]),
    ("5 : 4", [5.0, 4.0]),
    ("4 : 3", [4.0, 3.0]),
    ("√2 : 1 (A4)", [std::f32::consts::SQRT_2, 1.0]),
    ("3 : 2", [3.0, 2.0]),
    ("16 : 9", [16.0, 9.0]),
    ("2 : 1", [2.0, 1.0]),
];
const LIMIT: f32 = 16384.0;

/// The crop tool's settings, and the frame it is at work on.
pub struct CropTool {
    shape: usize,
    upright: bool,
    /// The frame stays on the canvas.
    inside: bool,
    /// The next drag marks what should be level or upright.
    levelling: bool,
    at: Option<Cropping>,
}

impl Default for CropTool {
    fn default() -> Self {
        CropTool { shape: 0, upright: false, inside: true, levelling: false, at: None }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Cropping {
    doc: DocId,
    canvas: [i32; 2],
    /// The frame as asked for; turned, it may have to be smaller.
    asked: Frame,
    /// Nothing has been done with it yet.
    fresh: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Hold {
    /// A new frame is being drawn.
    New,
    Move,
    Turn,
    Pull(Vec2),
    /// A line that should be level or upright.
    Level,
}

pub struct CropDrag {
    pub view: ViewId,
    pub doc: DocId,
    pub button: PointerButton,
    hold: Hold,
    from: Vec2,
    pub at: Vec2,
    zoom: f32,
    /// How things stood when it began.
    before: Option<Cropping>,
}

fn canvas_size(canvas: [i32; 2]) -> Vec2 {
    vec2(canvas[0] as f32, canvas[1] as f32)
}

impl App {
    /// The frame over an image, as it was asked for: to begin with, round
    /// what is selected or else round everything.
    fn cropping(&mut self, di: usize) -> Cropping {
        let d = &self.docs[di].doc;
        let canvas = [d.width(), d.height()];
        if let Some(c) = self.crop.at.filter(|c| c.doc == d.id && c.canvas == canvas) {
            return c;
        }
        let selected = d.selection().map(|s| s.bounds()).filter(|b| !b.is_empty());
        let asked = Frame::of(selected.unwrap_or(d.bounds()));
        let new = Cropping { doc: d.id, canvas, asked, fresh: selected.is_none() };
        self.crop.at = Some(new);
        if self.crop_shape(new).is_some() {
            self.crop_reshape();
        }
        self.crop.at.unwrap_or(new)
    }

    /// The same frame as it will be cut.
    fn crop_frame(&self, c: &Cropping) -> Frame {
        if self.crop.inside { c.asked.shrunk(canvas_size(c.canvas)) } else { c.asked }.whole()
    }

    /// What the frame's width is to its height, if that is set.
    fn crop_shape(&self, c: Cropping) -> Option<f32> {
        let [w, h] = match self.crop.shape {
            0 => return None,
            1 => return Some(c.canvas[0] as f32 / c.canvas[1] as f32),
            n => SHAPES[n].1,
        };
        Some(if self.crop.upright { h / w } else { w / h })
    }

    /// Give the frame the shape that is set.
    fn crop_reshape(&mut self) {
        let Some(c) = self.crop.at else { return };
        if let Some(ratio) = self.crop_shape(c) {
            let asked = self.crop_frame(&c).shaped(ratio);
            let fresh = c.fresh && asked == c.asked;
            self.crop.at = Some(Cropping { asked, fresh, ..c });
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn crop_press(
        &mut self,
        view: ViewId,
        di: usize,
        t: &ViewTransform,
        pos: Pos2,
        button: PointerButton,
        double: bool,
        ctrl: bool,
    ) {
        let at = t.screen_to_doc(pos);
        let c = self.cropping(di);
        let frame = self.crop_frame(&c);
        let handle = hit_frame(&frame.placement(), frame.size, None, t, pos);
        if double && handle == Handle::Move && !c.fresh {
            return self.apply_crop();
        }
        let hold = match handle {
            _ if self.crop.levelling || ctrl => Hold::Level,
            Handle::Scale { x, y } => Hold::Pull(vec2(x as f32, y as f32)),
            // There is nothing yet to move or turn.
            _ if c.fresh => Hold::New,
            Handle::Rotate => Hold::Turn,
            _ => Hold::Move,
        };
        self.drag = Drag::Crop(Box::new(CropDrag { view, doc: c.doc, button, hold, from: at, at, zoom: t.zoom, before: Some(c) }));
    }

    /// Follow the pointer, as the keys held now have it.
    pub(super) fn crop_drag(&mut self, g: &CropDrag, di: usize, modifiers: Modifiers) {
        let Some(c) = g.before else { return };
        if g.hold == Hold::Level || (g.at - g.from).length() * g.zoom < 3.0 {
            self.crop.at = Some(c);
            return;
        }
        let canvas = canvas_size(c.canvas);
        let within = self.crop.inside.then_some(canvas);
        let start = self.crop_frame(&c);
        let shape = self.crop_shape(c);
        let asked = match g.hold {
            Hold::New => {
                let (from, to) = (self.joined(di, g.from, g.zoom), self.joined(di, g.at, g.zoom));
                let hold = |p: Vec2| if self.crop.inside { p.clamp(Vec2::ZERO, canvas) } else { p };
                let (from, to) = (hold(from), hold(to));
                let way = to - from;
                let corner = vec2(if way.x < 0.0 { -1.0 } else { 1.0 }, if way.y < 0.0 { -1.0 } else { 1.0 });
                // A frame of no size, pulled out by a corner.
                let seed = Frame { center: from, size: Vec2::ZERO, angle: 0.0 };
                seed.pulled(corner, to, modifiers.alt, shape.or(modifiers.shift.then_some(1.0)), within)
            }
            Hold::Move => {
                let moved = Frame { center: start.center + g.at - g.from, ..start };
                let joined = if start.angle == 0.0 {
                    let (min, max) = (moved.point(vec2(-1.0, -1.0)), moved.point(vec2(1.0, 1.0)));
                    Frame { center: moved.center + self.line_up_box(di, Moving::Frame, min, max, g.zoom), ..moved }
                } else {
                    moved
                };
                if self.crop.inside { joined.pushed_in(canvas) } else { joined }
            }
            Hold::Turn => {
                let (a, b) = (g.from - start.center, g.at - start.center);
                let mut angle = crate::view::wrap_angle(c.asked.angle + b.angle() - a.angle());
                if modifiers.shift {
                    let step = 15f32.to_radians();
                    angle = (angle / step).round() * step;
                }
                Frame { angle, ..c.asked }
            }
            Hold::Pull(at) => {
                let to = start.point(at) + g.at - g.from;
                let sides = [at.x != 0.0, at.y != 0.0];
                let to = if start.angle == 0.0 { to + self.line_up_point(di, Moving::Frame, to, sides, g.zoom) } else { to };
                start.pulled(at, to, modifiers.alt, shape.or(modifiers.shift.then_some(start.size.x / start.size.y)), within)
            }
            Hold::Level => return,
        };
        self.crop.at = Some(Cropping { asked, fresh: false, ..c });
    }

    pub(super) fn crop_released(&mut self, g: &CropDrag, di: usize, modifiers: Modifiers) {
        self.crop_drag(g, di, modifiers);
        let way = g.at - g.from;
        if let Some(c) = g.before.filter(|_| g.hold == Hold::Level && way.length() * g.zoom >= 3.0) {
            self.crop.at = Some(Cropping { asked: Frame { angle: off_straight(way), ..c.asked }, fresh: false, ..c });
            self.crop.levelling = false;
        }
    }

    pub(super) fn crop_cancel(&mut self, g: &CropDrag) {
        self.crop.at = g.before;
    }

    /// Whether Enter and Esc have a frame to settle.
    pub(super) fn crop_pending(&self) -> bool {
        self.tools.tool == Tool::Crop && self.crop.at.is_some_and(|c| !c.fresh)
    }

    /// Forget the frame: the next one starts from everything.
    pub(super) fn crop_reset(&mut self) {
        self.crop.at = None;
        self.crop.levelling = false;
    }

    pub(super) fn apply_crop(&mut self) {
        let Some(c) = self.crop.at.filter(|c| !c.fresh) else { return };
        let (frame, hard) = (self.crop_frame(&c), self.pixel_mode());
        self.crop_reset();
        if let Some(di) = self.doc_index(c.doc)
            && self.docs[di].doc.crop_to(&frame, hard)
        {
            self.refit_active_doc();
        }
    }

    /// The tool bar of the crop tool.
    pub(super) fn crop_options(&mut self, ui: &mut egui::Ui) {
        let Some(di) = self.active_doc_index() else { return };
        let c = self.cropping(di);
        let mut shape = self.crop.shape;
        egui::ComboBox::from_id_salt("specks-crop-shape").selected_text(SHAPES[shape].0).width(100.0).show_ui(ui, |ui| {
            for (i, (name, _)) in SHAPES.iter().enumerate() {
                ui.selectable_value(&mut shape, i, *name);
            }
        });
        let turned = ui
            .add_enabled(shape > 2, egui::Button::new("⇄").selected(self.crop.upright))
            .on_hover_text("Higher than wide instead of wider than high")
            .clicked();
        if turned || shape != self.crop.shape {
            self.crop.shape = shape;
            self.crop.upright ^= turned;
            self.crop_reshape();
        }
        ui.separator();
        let c = self.crop.at.unwrap_or(c);
        let frame = self.crop_frame(&c);
        let mut next = None;
        ui.label("Size");
        let mut size = frame.size.round();
        let ratio = self.crop_shape(c);
        let across = ui.add(egui::DragValue::new(&mut size.x).range(1.0..=LIMIT).max_decimals(0)).changed();
        ui.label("×");
        let down = ui.add(egui::DragValue::new(&mut size.y).range(1.0..=LIMIT).max_decimals(0)).changed();
        if across || down {
            if let Some(r) = ratio {
                size = if across { vec2(size.x, size.x / r) } else { vec2(size.y * r, size.y) };
            }
            // The corner at the top left stays, if there is room.
            let center = frame.point((size / frame.size) - Vec2::splat(1.0));
            let asked = Frame { center, size, ..frame };
            next = Some(if self.crop.inside { asked.pushed_in(canvas_size(c.canvas)) } else { asked });
        }
        ui.separator();
        ui.label("Turn");
        let mut degrees = 0.0 - c.asked.angle.to_degrees();
        let turn = egui::DragValue::new(&mut degrees).speed(0.05).range(-180.0..=180.0).max_decimals(2).suffix("°");
        if ui.add(turn).on_hover_text("How far the image is turned, clockwise").changed() {
            next = Some(Frame { angle: -degrees.to_radians(), ..c.asked });
        }
        ui.toggle_value(&mut self.crop.levelling, "Straighten")
            .on_hover_text("Drag along something that should be level or upright. Ctrl does the same without this");
        if let Some(asked) = next.filter(|f| *f != c.asked) {
            self.crop.at = Some(Cropping { asked, fresh: false, ..c });
        }
        ui.checkbox(&mut self.crop.inside, "Keep to the image")
            .on_hover_text("Otherwise the frame can reach beyond it, and adds empty canvas");
        ui.separator();
        let pending = self.crop_pending();
        if ui.add_enabled(pending, egui::Button::new("Crop")).on_hover_text("Enter, or a double click in the frame").clicked() {
            self.apply_crop();
        }
        if ui.add_enabled(pending, egui::Button::new("Reset")).on_hover_text("Esc").clicked() {
            self.crop_reset();
        }
    }

    /// Show the frame on a canvas. Gives the cursor for where the pointer is.
    pub(super) fn crop_overlay(
        &mut self,
        painter: &egui::Painter,
        t: &ViewTransform,
        di: usize,
        pointer: Option<Pos2>,
    ) -> Option<CursorIcon> {
        if self.tools.tool != Tool::Crop {
            return None;
        }
        let active = self.active_doc_index() == Some(di);
        if !active && self.crop.at.is_none_or(|c| c.doc != self.docs[di].doc.id) {
            return Some(CursorIcon::Crosshair);
        }
        let c = self.cropping(di);
        let frame = self.crop_frame(&c);
        // What goes is darkened: all round the frame, as far as can be seen.
        let far = (painter.clip_rect().size().length() + (t.doc_to_screen(frame.center) - painter.clip_rect().center()).length()) / t.zoom;
        let (half, place) = (frame.size / 2.0, frame.placement());
        let boxes = [
            (vec2(-far, -far), vec2(far, -half.y)),
            (vec2(-far, half.y), vec2(far, far)),
            (vec2(-far, -half.y), vec2(-half.x, half.y)),
            (vec2(half.x, -half.y), vec2(far, half.y)),
        ];
        let mut dark = egui::Mesh::default();
        for (i, (a, b)) in boxes.iter().enumerate() {
            for p in [*a, vec2(b.x, a.y), *b, vec2(a.x, b.y)] {
                dark.colored_vertex(t.doc_to_screen(place.to_doc(p)), Color32::from_black_alpha(150));
            }
            let n = i as u32 * 4;
            dark.add_triangle(n, n + 1, n + 2);
            dark.add_triangle(n, n + 2, n + 3);
        }
        painter.add(egui::Shape::mesh(dark));
        let held = match &self.drag {
            Drag::Crop(g) if g.doc == c.doc => Some(g.hold),
            _ => None,
        };
        // Lines at the thirds, and close together while it is turned.
        let parts = if held == Some(Hold::Turn) { 9 } else { 3 };
        for i in 1..parts {
            let at = i as f32 / parts as f32 * 2.0 - 1.0;
            for ends in [[vec2(at, -1.0), vec2(at, 1.0)], [vec2(-1.0, at), vec2(1.0, at)]] {
                let ends = ends.map(|p| t.doc_to_screen(frame.point(p)));
                painter.line_segment(ends, egui::Stroke::new(2.0, Color32::from_black_alpha(40)));
                painter.line_segment(ends, egui::Stroke::new(1.0, Color32::from_white_alpha(90)));
            }
        }
        let corners = frame.corners();
        paint_outline(painter, t, &[corners[0], corners[1], corners[2], corners[3], corners[0]]);
        let edge = egui::Stroke::new(1.0, Color32::from_black_alpha(220));
        for (x, y) in [(-1, -1), (0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0)] {
            let at = egui::Rect::from_center_size(t.doc_to_screen(frame.point(vec2(x as f32, y as f32))), Vec2::splat(7.0));
            painter.rect(at, 1.0, Color32::WHITE, edge, egui::StrokeKind::Outside);
        }
        if let Drag::Crop(g) = &self.drag
            && g.hold == Hold::Level
            && g.doc == c.doc
        {
            paint_outline(painter, t, &[g.from, g.at]);
        }
        let pointer = pointer?;
        let hold = held.unwrap_or_else(|| match hit_frame(&place, frame.size, None, t, pointer) {
            _ if self.crop.levelling => Hold::Level,
            Handle::Scale { x, y } => Hold::Pull(vec2(x as f32, y as f32)),
            _ if c.fresh => Hold::New,
            Handle::Rotate => Hold::Turn,
            _ => Hold::Move,
        });
        Some(match hold {
            Hold::New | Hold::Level => CursorIcon::Crosshair,
            Hold::Move => CursorIcon::Move,
            Hold::Turn => super::transform::turn_icon(painter, pointer),
            Hold::Pull(at) => resize_icon(t.doc_to_screen(frame.point(at)) - t.doc_to_screen(frame.center)),
        })
    }
}
