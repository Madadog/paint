//! The crop tool: a frame over the image, pulled by its sides and corners,
//! and turned to set what leans straight.

use super::canvas::Drag;
use super::rulers::Moving;
use super::transform::{Handle, hit_frame, resize_icon};
use super::{App, ViewId};
use crate::crop::{Cut, Frame, LIMIT, Piece, Quad, flat_size, off_straight, sound, true_ratio};
use crate::document::DocId;
use crate::resample::Projection;
use crate::routine::Step;
use crate::tools::Tool;
use crate::view::{CanvasStyle, View, ViewTransform, paint_canvas, paint_outline};
use eframe::egui::{self, Color32, CursorIcon, Modifiers, PointerButton, Pos2, Vec2, vec2};
use std::time::{Duration, Instant};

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

/// The crop tool's settings, and the frame it is at work on.
pub struct CropTool {
    shape: usize,
    upright: bool,
    /// The frame stays on the canvas.
    inside: bool,
    /// The next drag marks what should be level or upright.
    levelling: bool,
    /// Four free corners take the place of the frame.
    aslant: bool,
    at: Option<Cropping>,
}

impl Default for CropTool {
    fn default() -> Self {
        CropTool { shape: 0, upright: false, inside: true, levelling: false, aslant: false, at: None }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Cropping {
    doc: DocId,
    canvas: [i32; 2],
    /// The frame as asked for; turned, it may have to be smaller.
    asked: Frame,
    /// The four corners instead of it, and the size wanted of what is in
    /// them, if that has been said.
    quad: Quad,
    size: Option<Vec2>,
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
    /// One of four free corners, or the side from one to the next.
    Corner(usize),
    Side(usize),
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

/// The middles of its four sides, each from the corner of its number.
fn sides(quad: &Quad) -> [Vec2; 4] {
    std::array::from_fn(|i| (quad[i] + quad[(i + 1) % 4]) / 2.0)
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
        let new = Cropping { doc: d.id, canvas, asked, quad: asked.corners(), size: None, fresh: selected.is_none() };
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
            let fresh = c.fresh && (self.crop.aslant || asked == c.asked);
            self.crop.at = Some(Cropping { asked, size: None, fresh, ..c });
        }
    }

    /// The size of what is in the four corners, flat.
    fn crop_flat_size(&self, c: &Cropping) -> Vec2 {
        let ratio = || self.crop_shape(*c).unwrap_or_else(|| true_ratio(&c.quad, canvas_size(c.canvas)));
        c.size.unwrap_or_else(|| flat_size(&c.quad, ratio(), LIMIT))
    }

    /// What a press there would take hold of, of four free corners.
    fn hit_quad(&self, c: &Cropping, t: &ViewTransform, pos: Pos2) -> Hold {
        let far = |p: Vec2| (t.doc_to_screen(p) - pos).length();
        let nearest = |at: [Vec2; 4]| (0..4).map(|i| (i, far(at[i]))).min_by(|a, b| a.1.total_cmp(&b.1)).filter(|(_, far)| *far < 12.0);
        if let Some((i, _)) = nearest(c.quad) {
            return Hold::Corner(i);
        }
        if let Some((i, _)) = nearest(sides(&c.quad)) {
            return Hold::Side(i);
        }
        if c.fresh { Hold::New } else { Hold::Move }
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
        if self.crop.aslant {
            let hold = self.hit_quad(&c, t, pos);
            if double && hold == Hold::Move && !c.fresh {
                return self.apply_crop();
            }
            self.drag = Drag::Crop(Box::new(CropDrag { view, doc: c.doc, button, hold, from: at, at, zoom: t.zoom, before: Some(c) }));
            return;
        }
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
        if let (true, Hold::Corner(_) | Hold::Side(_) | Hold::Move) = (self.crop.aslant, g.hold) {
            let goes = |i: usize| match g.hold {
                Hold::Corner(n) => i == n,
                Hold::Side(n) => i == n || i == (n + 1) % 4,
                _ => true,
            };
            let mut by = g.at - g.from;
            if self.crop.inside {
                // All that goes stops when the first of it is at an edge.
                for corner in (0..4).filter(|i| goes(*i)).map(|i| c.quad[i]) {
                    by = by.clamp((-corner).min(Vec2::ZERO), (canvas - corner).max(Vec2::ZERO));
                }
            }
            let quad: Quad = std::array::from_fn(|i| if goes(i) { c.quad[i] + by } else { c.quad[i] });
            // It stays as it last was where it would fold over.
            if sound(&quad) {
                self.crop.at = Some(Cropping { quad, size: None, fresh: false, ..c });
            }
            return;
        }
        let within = self.crop.inside.then_some(canvas);
        let start = self.crop_frame(&c);
        let shape = self.crop_shape(c).filter(|_| !self.crop.aslant);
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
            Hold::Level | Hold::Corner(_) | Hold::Side(_) => return,
        };
        self.crop.at = Some(Cropping { asked, quad: asked.corners(), size: None, fresh: false, ..c });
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

    /// What to do with four free corners, while there are some.
    pub(super) fn crop_hint(&self) -> Option<&'static str> {
        let hint = "Put the four rings on the corners of what is to be made square. Enter crops, Esc starts again.";
        (self.tools.tool == Tool::Crop && self.crop.aslant).then_some(hint)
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
        let cut = |what| Cut { what, of: c.canvas, pixels: false, shape: self.crop_shape(c).filter(|_| self.crop.shape > 1), hard };
        if self.crop.aslant {
            let size = self.crop_flat_size(&c);
            let cut = cut(Piece::Aslant { quad: c.quad.map(Into::into), size: c.size.map(Into::into) });
            self.crop_reset();
            let Some(di) = self.doc_index(c.doc) else { return };
            match self.docs[di].doc.crop_flat(&c.quad, size, hard) {
                Some(true) => self.notify("Shapes, text and tilemaps have become paint"),
                Some(false) => {}
                None => return self.notify("The four corners make no shape a rectangle could look like"),
            }
            self.record(c.doc, Step::Crop(cut));
            self.refit_active_doc();
            return;
        }
        // As it came out: to the image it was done to, just that is done again.
        let Frame { center, size, angle } = frame;
        let cut = cut(Piece::Frame { center: center.into(), size: size.into(), angle, inside: self.crop.inside });
        self.crop_reset();
        if let Some(di) = self.doc_index(c.doc)
            && self.docs[di].doc.crop_to(&frame, hard)
        {
            self.record(c.doc, Step::Crop(cut));
            self.refit_active_doc();
        }
    }

    /// The tool bar of the crop tool.
    pub(super) fn crop_options(&mut self, ui: &mut egui::Ui) {
        let Some(di) = self.active_doc_index() else { return };
        let c = self.cropping(di);
        let was = self.crop.aslant;
        let tip = "Four corners that each go where you like: put them on those of a page or a painting seen aslant, and it is made square";
        ui.toggle_value(&mut self.crop.aslant, "Perspective").on_hover_text(tip);
        if was != self.crop.aslant {
            self.crop.levelling = false;
            let (asked, quad) = if was { (c.asked, c.asked.corners()) } else { (c.asked, self.crop_frame(&c).corners()) };
            self.crop.at = Some(Cropping { asked, quad, size: None, ..c });
        }
        ui.separator();
        let mut shape = self.crop.shape;
        egui::ComboBox::from_id_salt("specks-crop-shape")
            .selected_text(if shape == 0 && self.crop.aslant { "As it really is" } else { SHAPES[shape].0 })
            .width(100.0)
            .show_ui(ui, |ui| {
                for (i, (name, _)) in SHAPES.iter().enumerate() {
                    let name = if i == 0 && self.crop.aslant { "As it really is" } else { name };
                    let tip = "Wide and high as it must be to look like that";
                    let item = ui.selectable_value(&mut shape, i, name);
                    if i == 0 && self.crop.aslant {
                        item.on_hover_text(tip);
                    }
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
        if self.crop.aslant {
            self.flat_options(ui, c);
            return;
        }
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
        self.crop_buttons(ui);
    }

    /// The rest of the tool bar where there are four free corners.
    fn flat_options(&mut self, ui: &mut egui::Ui, c: Cropping) {
        ui.label("Size");
        let size = self.crop_flat_size(&c);
        let mut next = size;
        let across = ui.add(egui::DragValue::new(&mut next.x).range(1.0..=LIMIT).max_decimals(0)).changed();
        ui.label("×");
        let down = ui.add(egui::DragValue::new(&mut next.y).range(1.0..=LIMIT).max_decimals(0)).changed();
        if (across || down) && next != size {
            if let Some(r) = self.crop_shape(c) {
                next = if across { vec2(next.x, next.x / r) } else { vec2(next.y * r, next.y) };
            }
            self.crop.at = Some(Cropping { size: Some(next.round().max(Vec2::splat(1.0))), fresh: false, ..c });
        }
        ui.separator();
        ui.checkbox(&mut self.crop.inside, "Keep to the image").on_hover_text("Otherwise the corners can lie beyond it");
        self.crop_buttons(ui);
    }

    fn crop_buttons(&mut self, ui: &mut egui::Ui) {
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
        if self.crop.aslant {
            let icon = self.flat_overlay(painter, t, &c, pointer);
            if let Drag::Crop(g) = &self.drag
                && let Hold::Corner(i) = g.hold
                && g.doc == c.doc
            {
                let view = g.view;
                self.loupe(painter, t, di, view, &c, i);
            }
            return icon;
        }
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
            Hold::New | Hold::Level | Hold::Corner(_) | Hold::Side(_) => CursorIcon::Crosshair,
            Hold::Move => CursorIcon::Move,
            Hold::Turn => super::transform::turn_icon(painter, pointer),
            Hold::Pull(at) => resize_icon(t.doc_to_screen(frame.point(at)) - t.doc_to_screen(frame.center)),
        })
    }

    /// What is round a corner, large, beside it while it is dragged.
    fn loupe(&mut self, painter: &egui::Painter, t: &ViewTransform, di: usize, view: ViewId, c: &Cropping, corner: usize) {
        const SIDE: f32 = 150.0;
        let at = t.doc_to_screen(c.quad[corner]);
        let room = painter.clip_rect().shrink(4.0);
        // Away from the middle of the frame, where nothing is to be seen to.
        let middle = c.quad.iter().fold(Vec2::ZERO, |sum, p| sum + t.doc_to_screen(*p).to_vec2()) / 4.0;
        let way = at.to_vec2() - middle;
        let mut place = at + vec2(if way.x < 0.0 { -1.0 } else { 1.0 }, if way.y < 0.0 { -1.0 } else { 1.0 }) * (SIDE * 0.5 + 24.0);
        for side in 0..2 {
            let fits = |v: f32| v - SIDE / 2.0 >= room.min[side] && v + SIDE / 2.0 <= room.max[side];
            if !fits(place[side]) {
                place[side] = at[side] * 2.0 - place[side];
            }
        }
        let rect = egui::Rect::from_center_size(place, Vec2::splat(SIDE));
        let Some((rotation, mirror)) = self.views.iter().find(|v| v.id == view).map(|v| (v.rotation, v.mirror)) else { return };
        let deadline = Instant::now() + Duration::from_millis(6);
        let entry = &mut self.docs[di];
        let mut near = View::new(0, c.doc, canvas_size(c.canvas), 0);
        (near.center, near.rotation, near.mirror) = (c.quad[corner], rotation, mirror);
        near.set_zoom((t.zoom * 4.0).clamp(1.0, 16.0).max(t.zoom));
        let style = CanvasStyle {
            backdrop: Color32::from_gray(40),
            checker: self.checker.as_ref().map(|t| t.id()).unwrap_or_default(),
            checker_size: 8.0,
            pixel_grid: false,
            wrap: [false; 2],
        };
        let painter = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
        if !paint_canvas(&painter, rect, &near, &entry.doc, &mut entry.proj, &style, self.frame, deadline, &mut self.quads) {
            painter.ctx().request_repaint();
        }
        let t = near.transform(rect);
        for other in [(corner + 1) % 4, (corner + 3) % 4] {
            paint_outline(&painter, &t, &[c.quad[corner], c.quad[other]]);
        }
        painter.circle_stroke(rect.center(), 3.5, egui::Stroke::new(3.0, Color32::from_black_alpha(160)));
        painter.circle_stroke(rect.center(), 3.5, egui::Stroke::new(1.5, Color32::WHITE));
        painter.rect_stroke(rect, 0.0, egui::Stroke::new(2.0, Color32::WHITE), egui::StrokeKind::Inside);
    }

    /// The same where there are four free corners.
    fn flat_overlay(&self, painter: &egui::Painter, t: &ViewTransform, c: &Cropping, pointer: Option<Pos2>) -> Option<CursorIcon> {
        let on = c.quad.map(|p| t.doc_to_screen(p));
        let middle = on.iter().fold(Vec2::ZERO, |sum, p| sum + p.to_vec2()) / 4.0;
        let mut dark = egui::Mesh::default();
        for p in on {
            dark.colored_vertex(p, Color32::from_black_alpha(150));
            dark.colored_vertex(p + (p.to_vec2() - middle).normalized() * 1e5, Color32::from_black_alpha(150));
        }
        for i in 0..4u32 {
            let (a, b) = (i * 2, (i + 1) % 4 * 2);
            dark.add_triangle(a, a + 1, b + 1);
            dark.add_triangle(a, b + 1, b);
        }
        painter.add(egui::Shape::mesh(dark));
        // Lines that run with the sides, as they do on the page: they should
        // lie along what is on it.
        if let Some(sheet) = Projection::pin(Vec2::ZERO, Vec2::splat(1.0), c.quad) {
            for i in 1..6 {
                let at = i as f32 / 6.0;
                for ends in [[vec2(at, 0.0), vec2(at, 1.0)], [vec2(0.0, at), vec2(1.0, at)]] {
                    if let [Some(a), Some(b)] = ends.map(|p| sheet.to_doc(p)) {
                        let ends = [t.doc_to_screen(a), t.doc_to_screen(b)];
                        painter.line_segment(ends, egui::Stroke::new(2.0, Color32::from_black_alpha(40)));
                        painter.line_segment(ends, egui::Stroke::new(1.0, Color32::from_white_alpha(90)));
                    }
                }
            }
        }
        paint_outline(painter, t, &[c.quad[0], c.quad[1], c.quad[2], c.quad[3], c.quad[0]]);
        let edge = egui::Stroke::new(1.0, Color32::from_black_alpha(220));
        for p in sides(&c.quad) {
            let at = egui::Rect::from_center_size(t.doc_to_screen(p), Vec2::splat(7.0));
            painter.rect(at, 1.0, Color32::WHITE, edge, egui::StrokeKind::Outside);
        }
        // Rings, which leave what they are put on to be seen.
        for p in on {
            painter.circle_stroke(p, 7.0, egui::Stroke::new(3.5, Color32::from_black_alpha(160)));
            painter.circle_stroke(p, 7.0, egui::Stroke::new(1.5, Color32::WHITE));
        }
        let hold = match &self.drag {
            Drag::Crop(g) if g.doc == c.doc => g.hold,
            _ => self.hit_quad(c, t, pointer?),
        };
        Some(if hold == Hold::Move { CursorIcon::Move } else { CursorIcon::Crosshair })
    }
}
