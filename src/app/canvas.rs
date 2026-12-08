//! Document windows: drawing the canvas, and turning pointer, pen and touch
//! input into painting and navigation.

use super::{App, Cmd};
use crate::brush::{EngineKind, RawSample, Rotation, Stroke, StrokeParams, paint_paths};
use crate::color::Rgba;
use crate::composite::sample_merged;
use crate::document::DocId;
use crate::fill::bucket_fill;
use crate::tablet::PenSample;
use crate::tiles::TileLayer;
use crate::tools::{Tool, constrain_shape, shape_outline, shape_samples};
use crate::view::{CanvasStyle, ViewId, ViewTransform, paint_canvas, paint_outline};
use eframe::egui::{self, Color32, CursorIcon, Event, Key, Modifiers, PointerButton, Pos2, Rect, Sense, Vec2, vec2};
use std::time::{Duration, Instant};

/// Height of the strip of view controls under each canvas.
const STRIP: f32 = 26.0;

pub struct StrokeDrag {
    view: ViewId,
    doc: DocId,
    button: PointerButton,
    stroke: Stroke,
    /// Input comes from the tablet back-end rather than pointer events.
    from_pen: bool,
    /// Which touch of the pen the stroke follows.
    contact: Option<u32>,
    /// When the pointer button came up, if the pen itself has not lifted yet.
    released_at: Option<f64>,
    last_doc: Vec2,
    last_time: f64,
    erase: bool,
}

/// What the pointer is doing on a canvas between press and release.
pub enum Drag {
    None,
    Stroke(Box<StrokeDrag>),
    Shape { view: ViewId, doc: DocId, button: PointerButton, tool: Tool, start: Vec2, end: Vec2 },
    Pan { view: ViewId, button: PointerButton, last: Pos2 },
    Rotate { view: ViewId, button: PointerButton, last: f32 },
    Zoom { view: ViewId, button: PointerButton, anchor: Pos2, last: Pos2 },
    Pick { view: ViewId, button: PointerButton },
    Move { view: ViewId, doc: DocId, button: PointerButton, start: Vec2, original: TileLayer, offset: [i32; 2] },
}

impl Drag {
    pub fn is_none(&self) -> bool {
        matches!(self, Drag::None)
    }

    pub fn view(&self) -> Option<ViewId> {
        match self {
            Drag::None => None,
            Drag::Stroke(s) => Some(s.view),
            Drag::Shape { view, .. }
            | Drag::Pan { view, .. }
            | Drag::Rotate { view, .. }
            | Drag::Zoom { view, .. }
            | Drag::Pick { view, .. }
            | Drag::Move { view, .. } => Some(*view),
        }
    }

    /// The document being edited, for drags that edit one.
    pub fn doc(&self) -> Option<DocId> {
        match self {
            Drag::Stroke(s) => Some(s.doc),
            Drag::Shape { doc, .. } | Drag::Move { doc, .. } => Some(*doc),
            _ => None,
        }
    }

    fn button(&self) -> Option<PointerButton> {
        match self {
            Drag::None => None,
            Drag::Stroke(s) => Some(s.button),
            Drag::Shape { button, .. }
            | Drag::Pan { button, .. }
            | Drag::Rotate { button, .. }
            | Drag::Zoom { button, .. }
            | Drag::Pick { button, .. }
            | Drag::Move { button, .. } => Some(*button),
        }
    }
}

/// What one frame's input looked like, gathered in a single lock of the
/// input state.
struct FrameInput {
    events: Vec<Event>,
    now: f64,
    dt: f64,
    modifiers: Modifiers,
    space: bool,
    touch: Option<egui::MultiTouchInfo>,
    any_down: bool,
}

fn pen_to_raw(s: &PenSample, t: &ViewTransform) -> RawSample {
    RawSample { pos: t.screen_to_doc(s.pos), pressure: s.pressure, tilt: t.screen_dir_to_doc(s.tilt), time: s.time }
}

impl App {
    // ------------------------------------------------------------ windows

    pub(super) fn show_views(&mut self, ctx: &egui::Context, area: Rect) {
        // The view whose window is in front is the one commands apply to.
        if let Some(top) = ctx.top_layer_id()
            && let Some(v) = self.views.iter().find(|v| v.layer_id() == top)
        {
            self.active = Some(v.id);
        }
        if self.active_view_index().is_none() {
            self.active = self.views.last().map(|v| v.id);
        }
        for v in &mut self.views {
            v.hover = None;
        }
        // All views share one time budget for bringing tiles up to date.
        let deadline = Instant::now() + Duration::from_millis(10);
        for vi in 0..self.views.len() {
            self.show_view(ctx, vi, area, deadline);
        }
        for v in &mut self.views {
            if !v.open {
                // Keep the window until the close has been confirmed.
                v.open = true;
                self.cmds.push(Cmd::CloseView(v.id));
            }
        }
    }

    fn show_view(&mut self, ctx: &egui::Context, vi: usize, area: Rect, deadline: Instant) {
        let Some(di) = self.doc_index(self.views[vi].doc) else { return };
        let v = &self.views[vi];
        let d = &self.docs[di].doc;
        let ppp = ctx.pixels_per_point();

        let mut title = d.name.clone();
        if d.is_modified() {
            title.push('*');
        }
        if self.views.iter().filter(|o| o.doc == v.doc).count() > 1 {
            title.push_str(&format!(" : {}", v.ordinal));
        }

        // First placement: room for the image at up to 1:1, staggered so
        // that new windows do not hide each other's title bars.
        let want = vec2(d.width() as f32, d.height() as f32) / ppp + vec2(40.0, 40.0 + STRIP + 28.0);
        let default_size = want.min(area.size() * 0.82).max(vec2(340.0, 280.0)).min(area.size());
        let n = (v.id % 7) as f32;
        let default_pos = area.min + vec2(20.0 + n * 30.0, 14.0 + n * 30.0);

        let mut frame = egui::Frame::window(&ctx.global_style());
        frame.inner_margin = egui::Margin::ZERO;
        if self.active == Some(v.id) {
            frame.stroke = egui::Stroke::new(1.0, ctx.global_style().visuals.selection.bg_fill);
        }
        let mut window = egui::Window::new(title)
            .id(v.window_id())
            .frame(frame)
            .constrain_to(area)
            .default_pos(default_pos)
            .default_size(default_size)
            .min_size(vec2(240.0, 180.0))
            .drag_area(egui::WindowDrag::TitleBar)
            .resizable(true);
        if v.maximized {
            window = window.fixed_rect(area);
        } else if let Some((rect, _)) = v.place {
            // Pin position and size for a frame or two to move the window.
            window = window.current_pos(rect.min).min_size(rect.size()).max_size(rect.size());
        }
        let mut open = true;
        let shown = window.open(&mut open).show(ctx, |ui| self.canvas_ui(ui, vi, di, deadline));

        let v = &mut self.views[vi];
        if let Some(shown) = shown {
            v.window_rect = shown.response.rect;
        }
        v.open = open;
        if let Some((_, frames)) = &mut v.place {
            *frames -= 1;
            if *frames == 0 {
                v.place = None;
            } else {
                ctx.request_repaint();
            }
        }
    }

    fn canvas_ui(&mut self, ui: &mut egui::Ui, vi: usize, di: usize, deadline: Instant) {
        let ctx = ui.ctx().clone();
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let avail = ui.available_size();
        let size = vec2(avail.x.max(120.0), (avail.y - STRIP).max(60.0));
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let (strip_rect, _) = ui.allocate_exact_size(vec2(size.x, STRIP), Sense::hover());

        let doc_size = vec2(self.docs[di].doc.width() as f32, self.docs[di].doc.height() as f32);
        {
            let v = &mut self.views[vi];
            v.canvas_rect = rect;
            if v.auto_fit {
                v.fit(rect, doc_size);
            }
        }

        // Input first, so that what it paints is on screen this very frame.
        self.canvas_input(&ctx, vi, di, rect, &resp);
        self.views[vi].keep_in_reach(doc_size);

        let entry = &mut self.docs[di];
        if entry.sync() {
            // Other views of this document need to catch up too.
            ctx.request_repaint();
        }
        let painter = ui.painter_at(rect);
        let style = CanvasStyle {
            backdrop: Color32::from_gray(38),
            checker: self.checker.as_ref().map(|t| t.id()).unwrap_or_default(),
            checker_size: 8.0,
            pixel_grid: self.ui.pixel_grid,
        };
        let complete =
            paint_canvas(&painter, rect, &self.views[vi], &entry.doc, &mut entry.proj, &style, self.frame, deadline, &mut self.quads);
        if !complete {
            ctx.request_repaint();
        }
        self.canvas_overlays(&ctx, &painter, vi, di, rect, &resp);

        let mut strip = ui.new_child(
            egui::UiBuilder::new().max_rect(strip_rect.shrink2(vec2(6.0, 2.0))).layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        strip.set_clip_rect(strip_rect.intersect(ui.clip_rect()));
        self.view_strip(&mut strip, vi, rect);
    }

    /// The row of view controls under a canvas.
    fn view_strip(&mut self, ui: &mut egui::Ui, vi: usize, canvas: Rect) {
        ui.spacing_mut().item_spacing = vec2(3.0, 0.0);
        ui.spacing_mut().button_padding = vec2(5.0, 1.0);
        let ppp = ui.ctx().pixels_per_point();
        let id = self.views[vi].id;
        let mut activate = false;
        let v = &mut self.views[vi];
        let centre = canvas.center();

        if ui.button("−").on_hover_text("Zoom out  (−)").clicked() {
            v.zoom_step(canvas, centre, false);
            activate = true;
        }
        let percent = v.zoom * ppp * 100.0;
        let label = if percent < 10.0 { format!("{percent:.1}%") } else { format!("{percent:.0}%") };
        if ui.add(egui::Button::new(label).min_size(vec2(48.0, 0.0))).on_hover_text("Actual pixels  (1)").clicked() {
            v.actual_size(canvas, ppp);
            activate = true;
        }
        if ui.button("+").on_hover_text("Zoom in  (+)").clicked() {
            v.zoom_step(canvas, centre, true);
            activate = true;
        }
        if ui.add(egui::Button::new("Fit").selected(v.auto_fit)).on_hover_text("Fit the image in the window  (0)").clicked() {
            v.fit_cap = f32::INFINITY;
            v.auto_fit = true;
            activate = true;
        }
        ui.separator();
        if ui.button("⟲").on_hover_text("Rotate the view anticlockwise  (4)").clicked() {
            v.rotate_about(canvas, centre, -15f32.to_radians());
            activate = true;
        }
        let degrees = v.rotation.to_degrees();
        let shown = if degrees.abs() < 0.05 { "0°".to_owned() } else { format!("{degrees:.0}°") };
        if ui.add(egui::Button::new(shown).min_size(vec2(36.0, 0.0))).on_hover_text("Reset rotation  (5)").clicked() {
            let back = -v.rotation;
            v.rotate_about(canvas, centre, back);
            v.rotation = 0.0;
            activate = true;
        }
        if ui.button("⟳").on_hover_text("Rotate the view clockwise  (6)").clicked() {
            v.rotate_about(canvas, centre, 15f32.to_radians());
            activate = true;
        }
        if ui.add(egui::Button::new("Mirror").selected(v.mirror)).on_hover_text("Mirror the view, not the image  (M)").clicked() {
            v.toggle_mirror();
            activate = true;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (text, tip) = if v.maximized { ("Restore", "Restore the window") } else { ("Maximise", "Fill the work area") };
            if ui.button(text).on_hover_text(tip).clicked() {
                if v.maximized {
                    v.maximized = false;
                    v.place = v.restore.take().map(|r| (r, 3));
                } else {
                    v.restore = v.window_rect.is_positive().then_some(v.window_rect);
                    v.maximized = true;
                }
                activate = true;
            }
        });
        if activate {
            self.active = Some(id);
        }
    }

    // -------------------------------------------------------------- input

    fn canvas_input(&mut self, ctx: &egui::Context, vi: usize, di: usize, rect: Rect, resp: &egui::Response) {
        let view_id = self.views[vi].id;
        let owns = self.drag.view() == Some(view_id);
        let hovered = resp.contains_pointer();
        if hovered || owns {
            let t = self.views[vi].transform(rect);
            self.views[vi].hover = ctx.input(|i| i.pointer.latest_pos()).map(|p| t.screen_to_doc(p));
        }
        if !(owns || (hovered && self.drag.is_none())) {
            return;
        }
        // Only one canvas handles the pointer in any frame.
        if self.input_frame == self.frame {
            return;
        }
        self.input_frame = self.frame;

        let typing = ctx.text_edit_focused();
        let input = ctx.input(|i| FrameInput {
            events: i.events.clone(),
            now: i.time,
            dt: (i.stable_dt as f64).clamp(0.001, 0.1),
            modifiers: i.modifiers,
            space: i.key_down(Key::Space) && !typing,
            touch: i.multi_touch(),
            any_down: i.pointer.any_down(),
        });

        // Two fingers: move the paper, never paint.
        if let Some(touch) = input.touch {
            self.cancel_drag();
            self.suppress_pointer = true;
            let v = &mut self.views[vi];
            v.zoom_about(rect, touch.center_pos, touch.zoom_delta);
            v.rotate_about(rect, touch.center_pos, touch.rotation_delta);
            v.pan(rect, touch.translation_delta);
            return;
        }
        if self.suppress_pointer {
            if input.any_down {
                return;
            }
            self.suppress_pointer = false;
        }

        let popup_open = ctx.any_popup_open();
        let moves = input.events.iter().filter(|e| matches!(e, Event::PointerMoved(_))).count().max(1);
        let mut seen = 0;
        // Touch events carry the force for the pointer event that follows.
        let mut force: Option<f32> = None;
        let mut released = false;
        for event in &input.events {
            match *event {
                Event::Touch { force: f, .. } => force = f,
                Event::PointerMoved(pos) => {
                    seen += 1;
                    // Spread this frame's motion over the frame's duration.
                    let time = input.now - input.dt * (1.0 - seen as f64 / moves as f64);
                    self.drag_moved(vi, di, rect, pos, force.take(), time);
                }
                Event::PointerButton { pos, button, pressed: true, modifiers } => {
                    if self.drag.is_none() && hovered && rect.contains(pos) && !popup_open {
                        self.drag_begin(ctx, vi, di, rect, pos, button, modifiers, input.space, force.take(), input.now);
                    }
                }
                Event::PointerButton { button, pressed: false, .. } => {
                    if self.drag.view() == Some(view_id) && self.drag.button() == Some(button) {
                        self.drag_released(vi, di, input.now, input.modifiers);
                        released = true;
                    }
                }
                Event::MouseWheel { unit, delta, modifiers, .. } if hovered => {
                    let anchor = ctx.input(|i| i.pointer.latest_pos()).unwrap_or(rect.center());
                    let v = &mut self.views[vi];
                    match unit {
                        // Touchpad scrolling pans, unless Ctrl makes it a zoom.
                        egui::MouseWheelUnit::Point if modifiers.command || modifiers.ctrl => {
                            v.zoom_about(rect, anchor, (delta.y * 0.01).exp());
                        }
                        egui::MouseWheelUnit::Point => v.pan(rect, delta),
                        // A mouse wheel zooms; with Shift it scrolls sideways.
                        egui::MouseWheelUnit::Line if modifiers.shift => v.pan(rect, vec2(delta.y * 60.0, 0.0)),
                        egui::MouseWheelUnit::Line => v.zoom_about(rect, anchor, 1.2f32.powf(delta.y.clamp(-4.0, 4.0))),
                        egui::MouseWheelUnit::Page => v.zoom_about(rect, anchor, 2f32.powf(delta.y.clamp(-2.0, 2.0))),
                    }
                }
                Event::Zoom(factor) if hovered => {
                    let anchor = ctx.input(|i| i.pointer.latest_pos()).unwrap_or(rect.center());
                    self.views[vi].zoom_about(rect, anchor, factor);
                }
                _ => {}
            }
        }

        // The button went up without our seeing it (focus moved away, say).
        let waiting_for_pen = matches!(&self.drag, Drag::Stroke(s) if s.released_at.is_some());
        if !self.drag.is_none() && !input.any_down && !released && !waiting_for_pen {
            self.drag_released(vi, di, input.now, input.modifiers);
        }
        self.drag_frame(ctx, vi, di, rect, input.now);
    }

    #[allow(clippy::too_many_arguments)]
    fn drag_begin(
        &mut self,
        ctx: &egui::Context,
        vi: usize,
        di: usize,
        rect: Rect,
        pos: Pos2,
        button: PointerButton,
        modifiers: Modifiers,
        space: bool,
        force: Option<f32>,
        now: f64,
    ) {
        let view = self.views[vi].id;
        let doc = self.docs[di].doc.id;
        let t = self.views[vi].transform(rect);
        let at = t.screen_to_doc(pos);
        let tool = self.tools.tool;
        self.active = Some(view);

        // Navigation works the same whatever the tool.
        if space || button == PointerButton::Middle || (tool == Tool::Pan && button == PointerButton::Primary) {
            self.drag = if modifiers.shift {
                Drag::Rotate { view, button, last: (pos - rect.center()).angle() }
            } else if modifiers.command || modifiers.ctrl {
                Drag::Zoom { view, button, anchor: pos, last: pos }
            } else {
                Drag::Pan { view, button, last: pos }
            };
            return;
        }
        if button == PointerButton::Secondary {
            self.pick(di, at);
            self.drag = Drag::Pick { view, button };
            return;
        }
        if button != PointerButton::Primary {
            return;
        }

        let paints = matches!(tool, Tool::Brush | Tool::Eraser | Tool::Fill | Tool::Line | Tool::Rectangle | Tool::Ellipse | Tool::Move);
        if paints && !self.docs[di].doc.active_layer().visible && !(tool == Tool::Brush && modifiers.alt) {
            self.notify("The active layer is hidden. Show it or pick another layer to work on.");
            return;
        }

        match tool {
            Tool::Brush | Tool::Eraser => {
                let pen = self.tablet.pen_in_use(now);
                let erase = tool == Tool::Eraser || (pen && self.tablet.pen.eraser);
                let brush = if erase { self.tools.eraser.clone() } else { self.tools.brush.clone() };
                let cloning = brush.engine == EngineKind::Clone && !erase;
                if tool == Tool::Brush && modifiers.alt {
                    self.pick(di, at);
                    self.drag = Drag::Pick { view, button };
                    return;
                }
                if cloning && (modifiers.command || modifiers.ctrl) {
                    self.tools.clone_source = Some((doc, at));
                    self.notify("Clone source set");
                    return;
                }
                let clone_source = match self.tools.clone_source {
                    Some((d, p)) if d == doc => Some(p),
                    _ => None,
                };
                if cloning && clone_source.is_none() {
                    self.notify("Ctrl+click where the clone brush should copy from, then paint.");
                    return;
                }
                let zoom = self.views[vi].zoom;
                let color = self.tools.fg;
                let seed = self.next_seed();
                let params = StrokeParams { brush, color, zoom, seed, erase, clone_source };

                // Shift+click joins the previous stroke's end with a straight line.
                if modifiers.shift
                    && let Some((d, from)) = self.last_stroke_end
                    && d == doc
                {
                    let mut params = params;
                    params.brush.smoothing = 0.0;
                    let paths = shape_samples(Tool::Line, from, at, zoom);
                    paint_paths(&mut self.docs[di].doc, params, &paths);
                    self.last_stroke_end = Some((doc, at));
                    if !erase {
                        self.tools.remember_color(color);
                    }
                    return;
                }

                // Where the stroke starts, and with what: the pen's own
                // samples if it is the pen that touched down.
                let mut first = RawSample::new(at.x, at.y, 1.0, now);
                let mut rest = Vec::new();
                let mut contact = None;
                if pen {
                    contact = self.pen_backlog.last().map(|s| s.contact);
                    let mut samples = self.pen_backlog.drain(..).filter(|s| Some(s.contact) == contact).map(|s| pen_to_raw(&s, &t));
                    match samples.next() {
                        Some(s) => {
                            first = s;
                            rest.extend(samples);
                        }
                        None => {
                            drop(samples);
                            // The pointer press overtook the pen's report.
                            let p = &self.tablet.pen;
                            first.pressure = if p.has_pressure { self.tablet.curve.apply(p.raw_pressure) } else { 1.0 };
                            first.tilt = t.screen_dir_to_doc(p.tilt);
                        }
                    }
                } else if let Some(f) = force {
                    first.pressure = self.tablet.curve.apply(f);
                }
                let d = &mut self.docs[di].doc;
                let mut stroke = Stroke::begin(d, params, first);
                stroke.add(d, &rest);
                let last = rest.last().copied().unwrap_or(first);
                self.drag = Drag::Stroke(Box::new(StrokeDrag {
                    view,
                    doc,
                    button,
                    stroke,
                    from_pen: pen,
                    contact,
                    released_at: None,
                    last_doc: last.pos,
                    last_time: last.time,
                    erase,
                }));
            }
            Tool::Eyedropper => {
                self.pick(di, at);
                self.drag = Drag::Pick { view, button };
            }
            Tool::Fill => {
                let (x, y) = (at.x.floor() as i32, at.y.floor() as i32);
                let color = self.tools.fg;
                if bucket_fill(&mut self.docs[di].doc, x, y, color, self.tools.fill) {
                    self.tools.remember_color(color);
                }
            }
            Tool::Line | Tool::Rectangle | Tool::Ellipse => {
                self.drag = Drag::Shape { view, doc, button, tool, start: at, end: at };
            }
            Tool::Move => {
                let d = &mut self.docs[di].doc;
                d.checkpoint("Move layer");
                self.drag = Drag::Move { view, doc, button, start: at, original: d.active_layer().pixels.clone(), offset: [0, 0] };
            }
            Tool::Pan => {}
        }
        let _ = ctx;
    }

    fn drag_moved(&mut self, vi: usize, di: usize, rect: Rect, pos: Pos2, force: Option<f32>, time: f64) {
        if self.drag.view() != Some(self.views[vi].id) {
            return;
        }
        let t = self.views[vi].transform(rect);
        let at = t.screen_to_doc(pos);
        let mut drag = std::mem::replace(&mut self.drag, Drag::None);
        match &mut drag {
            Drag::None => {}
            Drag::Stroke(s) => {
                // A pen stroke is fed from the tablet, in `drag_frame`.
                if !s.from_pen && s.released_at.is_none() {
                    let pressure = force.map_or(1.0, |f| self.tablet.curve.apply(f));
                    let time = time.max(s.last_time + 1e-4);
                    s.stroke.add(&mut self.docs[di].doc, &[RawSample::new(at.x, at.y, pressure, time)]);
                    s.last_doc = at;
                    s.last_time = time;
                }
            }
            Drag::Shape { end, .. } => *end = at,
            Drag::Pan { last, .. } => {
                self.views[vi].pan(rect, pos - *last);
                *last = pos;
            }
            Drag::Rotate { last, .. } => {
                let v = pos - rect.center();
                // Too close to the pivot the angle is meaningless.
                if v.length() > 8.0 {
                    let angle = v.angle();
                    self.views[vi].rotate_about(rect, rect.center(), crate::view::wrap_angle(angle - *last));
                    *last = angle;
                }
            }
            Drag::Zoom { anchor, last, .. } => {
                self.views[vi].zoom_about(rect, *anchor, ((last.y - pos.y) * 0.01).exp());
                *last = pos;
            }
            Drag::Pick { .. } => self.pick(di, at),
            Drag::Move { start, original, offset, .. } => {
                let d = at - *start;
                let new = [d.x.round() as i32, d.y.round() as i32];
                if new != *offset {
                    *offset = new;
                    let doc = &mut self.docs[di].doc;
                    let (w, h) = (doc.width(), doc.height());
                    doc.active_layer_mut().pixels = original.shifted(w, h, new[0], new[1]);
                    doc.damage_all();
                }
            }
        }
        self.drag = drag;
    }

    fn drag_released(&mut self, vi: usize, di: usize, now: f64, modifiers: Modifiers) {
        match std::mem::replace(&mut self.drag, Drag::None) {
            Drag::Stroke(mut s) => {
                if s.from_pen && self.tablet.pen.down {
                    // The pointer's release can overtake the pen's last
                    // reports; give the pen a moment to finish.
                    s.released_at = Some(now);
                    self.drag = Drag::Stroke(s);
                } else {
                    self.finish_stroke(*s, vi, di);
                }
            }
            Drag::Shape { tool, start, end, doc, .. } => {
                let (a, b) = constrain_shape(tool, start, end, modifiers.shift, self.tools.shape_from_center);
                let zoom = self.views[vi].zoom;
                let mut brush = self.tools.brush.clone();
                // A stabiliser would round the corners off.
                brush.smoothing = 0.0;
                if brush.engine == EngineKind::Clone {
                    self.notify("The clone brush cannot draw shapes.");
                    return;
                }
                let color = self.tools.fg;
                let seed = self.next_seed();
                let params = StrokeParams { brush, color, zoom, seed, erase: false, clone_source: None };
                paint_paths(&mut self.docs[di].doc, params, &shape_samples(tool, a, b, zoom));
                self.tools.remember_color(color);
                self.last_stroke_end = Some((doc, if tool == Tool::Line { b } else { a }));
            }
            Drag::Move { offset, .. } => {
                if offset == [0, 0] {
                    self.docs[di].doc.discard_checkpoint();
                }
            }
            Drag::None | Drag::Pan { .. } | Drag::Rotate { .. } | Drag::Zoom { .. } | Drag::Pick { .. } => {}
        }
    }

    fn finish_stroke(&mut self, mut s: StrokeDrag, vi: usize, di: usize) {
        if s.from_pen {
            // Whatever the pen reported last still belongs to the stroke.
            let t = self.views[vi].transform(self.views[vi].canvas_rect);
            let rest: Vec<RawSample> =
                self.pen_backlog.drain(..).filter(|p| s.contact.is_none_or(|c| c == p.contact)).map(|p| pen_to_raw(&p, &t)).collect();
            if let Some(last) = rest.last() {
                s.last_doc = last.pos;
            }
            s.stroke.add(&mut self.docs[di].doc, &rest);
        }
        s.stroke.end(&mut self.docs[di].doc);
        self.last_stroke_end = Some((s.doc, s.last_doc));
        if !s.erase {
            let c = self.tools.fg;
            self.tools.remember_color(c);
        }
    }

    /// Work a drag needs every frame, whether or not the pointer moved.
    fn drag_frame(&mut self, ctx: &egui::Context, vi: usize, di: usize, rect: Rect, now: f64) {
        let Drag::Stroke(s) = &mut self.drag else { return };
        if s.view != self.views[vi].id {
            return;
        }
        let doc = &mut self.docs[di].doc;
        if s.from_pen {
            let t = self.views[vi].transform(rect);
            if s.contact.is_none() {
                s.contact = self.pen_backlog.last().map(|p| p.contact);
            }
            let contact = s.contact;
            let samples: Vec<RawSample> =
                self.pen_backlog.drain(..).filter(|p| Some(p.contact) == contact).map(|p| pen_to_raw(&p, &t)).collect();
            if let Some(last) = samples.last() {
                s.last_doc = last.pos;
                s.last_time = last.time;
            }
            s.stroke.add(doc, &samples);
        }
        // Airbrushes and sprays keep flowing while the pen rests.
        s.stroke.tick(doc, now);
        ctx.request_repaint();

        // A pen stroke ends when the pen itself lifts, or shortly after the
        // pointer says so if the tablet never does.
        let lifted = s.released_at.is_some_and(|at| !self.tablet.pen.down || now - at > 0.12);
        if lifted && let Drag::Stroke(s) = std::mem::replace(&mut self.drag, Drag::None) {
            self.finish_stroke(*s, vi, di);
        }
    }

    /// Abandon whatever the pointer was in the middle of.
    pub(super) fn cancel_drag(&mut self) {
        match std::mem::replace(&mut self.drag, Drag::None) {
            Drag::Stroke(s) => {
                if let Some(di) = self.doc_index(s.doc) {
                    s.stroke.cancel(&mut self.docs[di].doc);
                }
            }
            Drag::Move { doc, original, offset, .. } => {
                if let Some(di) = self.doc_index(doc) {
                    let d = &mut self.docs[di].doc;
                    if offset != [0, 0] {
                        d.active_layer_mut().pixels = original;
                        d.damage_all();
                    }
                    d.discard_checkpoint();
                }
            }
            _ => {}
        }
    }

    /// Take the foreground colour from the image.
    fn pick(&mut self, di: usize, at: Vec2) {
        let doc = &self.docs[di].doc;
        let (x, y) = (at.x.floor() as i32, at.y.floor() as i32);
        let px = if self.tools.pick_merged { sample_merged(doc.source(), x, y) } else { doc.active_layer().pixels.get_f(x, y) };
        if px[3] > 0.0 {
            let mut c = Rgba::from_premul(px);
            c.a = 1.0;
            self.set_fg(c);
        }
    }

    // ----------------------------------------------------------- overlays

    fn canvas_overlays(&mut self, ctx: &egui::Context, painter: &egui::Painter, vi: usize, di: usize, rect: Rect, resp: &egui::Response) {
        let v = &self.views[vi];
        let t = v.transform(rect);
        let doc_id = self.docs[di].doc.id;
        let owns = self.drag.view() == Some(v.id);
        let hovered = resp.contains_pointer();
        let (modifiers, space, pointer) = ctx.input(|i| (i.modifiers, i.key_down(Key::Space), i.pointer.latest_pos()));
        let tool = self.tools.tool;

        // The shape being dragged out.
        if let Drag::Shape { view, tool, start, end, .. } = &self.drag
            && *view == v.id
        {
            let (a, b) = constrain_shape(*tool, *start, *end, modifiers.shift, self.tools.shape_from_center);
            for line in shape_outline(*tool, a, b) {
                paint_outline(painter, &t, &line);
            }
        }

        // Where the clone brush reads from.
        if tool == Tool::Brush
            && self.tools.brush.engine == EngineKind::Clone
            && let Some((d, src)) = self.tools.clone_source
            && d == doc_id
        {
            let c = t.doc_to_screen(src);
            for (w, color) in [(3.0, Color32::from_black_alpha(160)), (1.0, Color32::WHITE)] {
                let stroke = egui::Stroke::new(w, color);
                painter.line_segment([c - vec2(7.0, 0.0), c + vec2(7.0, 0.0)], stroke);
                painter.line_segment([c - vec2(0.0, 7.0), c + vec2(0.0, 7.0)], stroke);
                painter.circle_stroke(c, 4.0, stroke);
            }
        }

        if !(hovered || owns) {
            return;
        }
        let Some(pointer) = pointer else { return };
        let navigating = matches!(self.drag, Drag::Pan { .. } | Drag::Rotate { .. } | Drag::Zoom { .. });
        let picking = matches!(self.drag, Drag::Pick { .. }) || tool == Tool::Eyedropper || (tool == Tool::Brush && modifiers.alt);
        let pen_eraser = self.tablet.pen_in_use(self.now) && self.tablet.pen.eraser;

        let icon = if navigating || tool == Tool::Pan {
            if self.drag.is_none() { CursorIcon::Grab } else { CursorIcon::Grabbing }
        } else if space && self.drag.is_none() {
            CursorIcon::Grab
        } else if picking {
            CursorIcon::Crosshair
        } else if tool.uses_brush() {
            let brush = if tool == Tool::Eraser || pen_eraser { &self.tools.eraser } else { &self.tools.brush };
            let radius = brush.size * 0.5 * v.zoom;
            // The outline of the brush, at the size it will paint.
            let fixed = brush.rotation == Rotation::Fixed;
            let roundness = if fixed { brush.roundness.clamp(0.03, 1.0) } else { 1.0 };
            let angle = if fixed { brush.angle.to_radians() } else { 0.0 };
            let centre = t.screen_to_doc(pointer);
            let r = brush.size * 0.5;
            let (sin, cos) = angle.sin_cos();
            let n = ((radius * 0.7) as usize).clamp(16, 96);
            let ring: Vec<Vec2> = (0..=n)
                .map(|i| {
                    let a = i as f32 / n as f32 * std::f32::consts::TAU;
                    let (x, y) = (a.cos() * r, a.sin() * r * roundness);
                    centre + vec2(x * cos - y * sin, x * sin + y * cos)
                })
                .collect();
            if radius >= 2.5 {
                paint_outline(painter, &t, &ring);
            }
            // Shapes want a precise point; big brushes need no arrow at all.
            if tool.is_shape() || radius < 6.0 { CursorIcon::Crosshair } else { CursorIcon::None }
        } else if tool == Tool::Move {
            CursorIcon::Move
        } else {
            CursorIcon::Crosshair
        };
        ctx.set_cursor_icon(icon);
    }

    /// On Wayland a pen has a cursor of its own, which the pen back-end
    /// hides (what compositors show for it by default differs); draw one.
    pub(super) fn paint_pen_cursor(&self, ctx: &egui::Context) {
        if !(self.tablet.drives_pointer() && self.tablet.pen.in_range) {
            return;
        }
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("daub-pen-cursor")));
        let p = self.tablet.pen.pos;
        painter.circle_stroke(p, 3.0, egui::Stroke::new(3.0, Color32::from_black_alpha(170)));
        painter.circle_stroke(p, 3.0, egui::Stroke::new(1.2, Color32::WHITE));
    }
}
