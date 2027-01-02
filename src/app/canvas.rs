//! Document windows: drawing the canvas, and turning pointer, pen and touch
//! input into painting and navigation.

use super::crop::CropDrag;
use super::pixel::{PixelDrag, TileDrag};
use super::rulers::Moving;
use super::rulers::RulerDrag;
use super::transform::takes_rows;
use super::vector::VectorDrag;
use super::{App, Cmd};
use crate::brush::{Brush, EngineKind, RawSample, Rotation, Stroke, StrokeParams, lay_paths};
use crate::color::Rgba;
use crate::composite::sample_merged;
use crate::document::{DocId, Document, Layer, StrokeMode, Target};
use crate::fill::Pour;
use crate::gradient::{Gradient, GradientOptions, Ramp};
use crate::rulers::Ruled;
use crate::selection::{self, SelectOp, Selection};
use crate::symmetry::{Symmetry, clip_line};
use crate::tablet::PenSample;
use crate::tilemap::Tilemap;
use crate::tiles::{IRect, TileLayer};
use crate::tools::{SelectOptions, Tool, constrain_shape, select_area, select_outline, shape_outline, shape_samples, wand_area};
use crate::view::{CanvasStyle, ViewId, ViewTransform, paint_ants, paint_canvas, paint_outline};
use eframe::egui::{self, Color32, CursorIcon, Event, Key, Modifiers, PointerButton, Pos2, Rect, Sense, Vec2, vec2};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Height of the strip of view controls under each canvas.
const STRIP: f32 = 26.0;

pub struct StrokeDrag {
    pub view: ViewId,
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
    /// The rulers it goes along.
    pub ruled: Option<Ruled>,
}

/// Everything that decides how a provisional shape comes out. While this
/// stays the same, the preview on screen is still right.
#[derive(Clone, PartialEq)]
pub struct PreviewKey {
    doc: DocId,
    target: Target,
    tool: Tool,
    a: Vec2,
    b: Vec2,
    brush: Brush,
    color: Rgba,
    erase: bool,
    zoom: f32,
    clone_source: Option<Vec2>,
    symmetry: Symmetry,
}

/// A shape painted into the image provisionally: on screen exactly as it
/// will come out, but an unfinished stroke that can still be withdrawn.
pub struct Preview {
    key: PreviewKey,
    stroke: Stroke,
}

pub struct ShapeDrag {
    view: ViewId,
    doc: DocId,
    button: PointerButton,
    tool: Tool,
    start: Vec2,
    end: Vec2,
    /// The same for every redraw, so that a brush with random scatter does
    /// not shimmer as the shape is dragged.
    seed: u64,
    /// When the pointer last moved.
    moved_at: f64,
    preview: Option<Preview>,
}

pub struct SelectDrag {
    view: ViewId,
    doc: DocId,
    button: PointerButton,
    tool: Tool,
    op: SelectOp,
    start: Vec2,
    end: Vec2,
    /// The path of a lasso.
    points: Vec<Vec2>,
    /// Shift and Alt as held when the drag began chose `op`. Only once let
    /// go and pressed again do they constrain the shape instead.
    shift_latched: bool,
    alt_latched: bool,
}

/// Everything that decides how a gradient comes out.
#[derive(Clone, Copy, PartialEq)]
struct GradientKey {
    target: Target,
    from: Vec2,
    to: Vec2,
    options: GradientOptions,
    fg: Rgba,
    bg: Rgba,
}

pub struct GradientDrag {
    view: ViewId,
    doc: DocId,
    button: PointerButton,
    start: Vec2,
    end: Vec2,
    /// When the pointer last moved.
    moved_at: f64,
    /// The gradient as it is painted now, provisionally: the stroke it is,
    /// and what it was made from.
    shown: Option<(u64, GradientKey)>,
}

/// The selected pixels being moved apart from the rest of their layer.
struct Lifted {
    pixels: TileLayer,
    rest: TileLayer,
    selection: Arc<Selection>,
}

/// Whether the Move tool takes whole layers: when several are picked, or one
/// that has no paint, or whose paint is that of its shapes, or that has a
/// mask to go along.
fn moves_rows(d: &Document) -> bool {
    let layer = d.active_layer();
    d.selection().is_none()
        && !(d.editing_mask() && d.edit_mask)
        && (d.several() || layer.group.is_some() || layer.vector.is_some() || layer.mask.is_some())
}

pub struct MoveDrag {
    view: ViewId,
    doc: DocId,
    button: PointerButton,
    start: Vec2,
    original: TileLayer,
    offset: [i32; 2],
    /// Set when a selection is moved rather than the whole layer.
    lifted: Option<Lifted>,
    /// The tiles of a tilemap that is moved whole.
    map: Option<Arc<Tilemap>>,
    /// Several layers, or a group, that are moved together: all of them as
    /// they were.
    rows: Vec<(usize, Layer)>,
    /// The corners of what is moved.
    extent: Option<[Vec2; 2]>,
}

/// What the pointer is doing on a canvas between press and release.
/// The fill tool, going from area to area or round some.
pub struct FillDrag {
    view: ViewId,
    doc: DocId,
    button: PointerButton,
    pour: Pour,
    /// Where it has been; only the last place, unless it goes round.
    line: Vec<Vec2>,
}

pub enum Drag {
    None,
    Stroke(Box<StrokeDrag>),
    Shape(Box<ShapeDrag>),
    Select(Box<SelectDrag>),
    Pan {
        view: ViewId,
        button: PointerButton,
        last: Pos2,
    },
    Rotate {
        view: ViewId,
        button: PointerButton,
        last: f32,
    },
    Zoom {
        view: ViewId,
        button: PointerButton,
        anchor: Pos2,
        last: Pos2,
    },
    Pick {
        view: ViewId,
        button: PointerButton,
    },
    Move(Box<MoveDrag>),
    Gradient(Box<GradientDrag>),
    Fill(Box<FillDrag>),
    /// One of the tools that paint whole pixels.
    Pixel(Box<PixelDrag>),
    /// A ruler, or an end of one.
    Ruler(Box<RulerDrag>),
    /// The crop tool's frame.
    Crop(Box<CropDrag>),
    /// Tiles being laid.
    Tiles(Box<TileDrag>),
    /// A handle of the transform tool's frame; the tool's session knows which.
    Transform {
        view: ViewId,
        button: PointerButton,
    },
    /// A shape, or a part of one, in the hands of a vector tool.
    Vector(Box<VectorDrag>),
    /// The text being written, in hand.
    Text {
        view: ViewId,
        button: PointerButton,
        /// Where the pointer went down, and where the text was then.
        from: Vec2,
        start: super::text::Place,
        /// What dragging does to it.
        hold: super::text::Hold,
        /// The pointer has gone far enough to be dragging.
        moved: bool,
    },
}

impl Drag {
    pub fn is_none(&self) -> bool {
        matches!(self, Drag::None)
    }

    pub fn view(&self) -> Option<ViewId> {
        match self {
            Drag::None => None,
            Drag::Stroke(s) => Some(s.view),
            Drag::Shape(s) => Some(s.view),
            Drag::Select(s) => Some(s.view),
            Drag::Move(m) => Some(m.view),
            Drag::Gradient(g) => Some(g.view),
            Drag::Fill(f) => Some(f.view),
            Drag::Vector(g) => Some(g.view),
            Drag::Pixel(p) => Some(p.view),
            Drag::Ruler(g) => Some(g.view),
            Drag::Crop(g) => Some(g.view),
            Drag::Tiles(p) => Some(p.view),
            Drag::Pan { view, .. }
            | Drag::Rotate { view, .. }
            | Drag::Zoom { view, .. }
            | Drag::Pick { view, .. }
            | Drag::Transform { view, .. }
            | Drag::Text { view, .. } => Some(*view),
        }
    }

    /// The document being edited, for drags that edit one.
    pub fn doc(&self) -> Option<DocId> {
        match self {
            Drag::Stroke(s) => Some(s.doc),
            Drag::Shape(s) => Some(s.doc),
            Drag::Select(s) => Some(s.doc),
            Drag::Move(m) => Some(m.doc),
            Drag::Gradient(g) => Some(g.doc),
            Drag::Fill(f) => Some(f.doc),
            Drag::Vector(g) => Some(g.doc),
            Drag::Pixel(p) => Some(p.doc),
            Drag::Ruler(g) => Some(g.doc),
            Drag::Crop(g) => Some(g.doc),
            Drag::Tiles(p) => Some(p.doc),
            _ => None,
        }
    }

    fn button(&self) -> Option<PointerButton> {
        match self {
            Drag::None => None,
            Drag::Stroke(s) => Some(s.button),
            Drag::Shape(s) => Some(s.button),
            Drag::Select(s) => Some(s.button),
            Drag::Move(m) => Some(m.button),
            Drag::Gradient(g) => Some(g.button),
            Drag::Fill(f) => Some(f.button),
            Drag::Vector(g) => Some(g.button),
            Drag::Pixel(p) => Some(p.button),
            Drag::Ruler(g) => Some(g.button),
            Drag::Crop(g) => Some(g.button),
            Drag::Tiles(p) => Some(p.button),
            Drag::Pan { button, .. }
            | Drag::Rotate { button, .. }
            | Drag::Zoom { button, .. }
            | Drag::Pick { button, .. }
            | Drag::Transform { button, .. }
            | Drag::Text { button, .. } => Some(*button),
        }
    }
}

impl StrokeDrag {
    /// The pointer has been to some more places.
    fn go(&mut self, doc: &mut Document, samples: &[RawSample]) {
        let Some(last) = samples.last() else { return };
        self.last_time = last.time;
        match &mut self.ruled {
            Some(ruled) => {
                self.stroke.add(doc, &ruled.follow(samples));
                self.last_doc = ruled.at();
            }
            None => {
                self.stroke.add(doc, samples);
                self.last_doc = last.pos;
            }
        }
    }
}

impl SelectDrag {
    /// The corners of the box or oval as the keys held now constrain it.
    fn corners(&self, modifiers: Modifiers) -> (Vec2, Vec2) {
        let regular = modifiers.shift && !self.shift_latched;
        let from_center = modifiers.alt && !self.alt_latched;
        constrain_shape(Tool::Rectangle, self.start, self.end, regular, from_center)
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
        self.overview_window(ctx, deadline);
        // The Shift+click line is shown only while a canvas asks for it.
        if self.hover.is_some() && self.hover_frame != self.frame {
            self.clear_hover();
            ctx.request_repaint();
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
        let mut want = vec2(d.width() as f32, d.height() as f32) / ppp + vec2(40.0, 40.0 + STRIP + 28.0);
        if v.whole {
            // A small image that is shown large.
            want = want.max(area.size() * 0.7);
        }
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
            backdrop: super::interface::around(&self.interface, ui.visuals())[1],
            checker: self.checker.as_ref().map(|t| t.id()).unwrap_or_default(),
            checker_size: 8.0,
            pixel_grid: self.ui.pixel_grid,
            wrap: entry.doc.wrap,
        };
        entry.proj.set_screen(&self.screen, self.proof.as_ref(), self.ui.seen);
        let complete =
            paint_canvas(&painter, rect, &self.views[vi], &entry.doc, &mut entry.proj, &style, self.frame, deadline, &mut self.quads);
        if !complete {
            ctx.request_repaint();
        }
        if self.tools.tool == Tool::Transform {
            self.transform_frame(di);
        }
        let (view, t) = (&self.views[vi], self.views[vi].transform(rect));
        self.tile_grid(&painter, view, &t, rect, di);
        self.make_skins(&ctx, di);
        self.paint_skins(&painter, &self.views[vi], &t, di);
        if self.tools.tool == Tool::Tiles {
            self.make_tile_sheets(&ctx, di);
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
        self.taps.on_image = true;

        let typing = ctx.text_edit_focused() || self.text_typing(ctx);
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
        self.drag_frame(ctx, vi, di, rect, input.now, input.modifiers);
        self.hover_line(vi, di, hovered && !popup_open && !input.space, input.modifiers, input.now);
        if self.lasso.is_some()
            && self.drag.is_none()
            && hovered
            && let Some(pos) = ctx.input(|i| i.pointer.latest_pos())
        {
            let t = self.views[vi].transform(rect);
            self.lasso_follow(di, t.screen_to_doc(pos), t.zoom, input.modifiers);
        }
    }

    // ----------------------------------------------------------- previews

    /// What a shape drawn now with `tool` from `a` to `b` depends on.
    fn preview_key(&self, vi: usize, di: usize, tool: Tool, a: Vec2, b: Vec2, erase: bool) -> PreviewKey {
        let doc = &self.docs[di].doc;
        let mut brush = if erase { self.tools.eraser.clone() } else { self.tools.brush.clone() };
        // A stabiliser would round the corners off.
        brush.smoothing = 0.0;
        let clone_source = match self.tools.clone_source {
            Some((d, p)) if d == doc.id && brush.is_cloning() && !erase => Some(p),
            _ => None,
        };
        PreviewKey {
            doc: doc.id,
            target: doc.active_target(),
            tool,
            a,
            b,
            brush,
            color: self.tools.fg,
            erase,
            zoom: self.views[vi].zoom,
            clone_source,
            symmetry: doc.symmetry,
        }
    }

    /// Paint the shape a key describes as an unfinished stroke.
    fn lay_preview(&mut self, di: usize, key: PreviewKey, seed: u64) -> Option<Preview> {
        let started = Instant::now();
        let params = StrokeParams {
            brush: key.brush.clone(),
            color: key.color,
            zoom: key.zoom,
            seed,
            erase: key.erase,
            clone_source: key.clone_source,
            symmetry: key.symmetry.arms(self.docs[di].doc.state.width, self.docs[di].doc.state.height),
        };
        let paths = shape_samples(key.tool, key.a, key.b, key.zoom);
        let stroke = lay_paths(&mut self.docs[di].doc, params, &paths)?;
        self.preview_cost = started.elapsed().as_secs_f64();
        Some(Preview { key, stroke })
    }

    fn drop_preview(&mut self, preview: Option<Preview>) {
        if let Some(p) = preview
            && let Some(di) = self.doc_index(p.key.doc)
        {
            p.stroke.cancel(&mut self.docs[di].doc);
        }
    }

    /// Withdraw the previewed Shift+click line, if one is showing.
    pub(super) fn clear_hover(&mut self) {
        let hover = self.hover.take();
        self.drop_preview(hover);
    }

    /// While Shift is held over a canvas with a brush, show the straight
    /// line that a click would draw from where the last stroke ended.
    fn hover_line(&mut self, vi: usize, di: usize, hovered: bool, modifiers: Modifiers, now: f64) {
        let doc = &self.docs[di].doc;
        let tool = self.tools.tool;
        let wanted = hovered
            && self.drag.is_none()
            && matches!(tool, Tool::Brush | Tool::Eraser)
            && modifiers.shift
            && !(modifiers.alt || modifiers.ctrl || modifiers.command)
            && doc.target_shown()
            && doc.paintable();
        let from = self.last_stroke_end.filter(|(d, _)| *d == doc.id).map(|(_, p)| p);
        let (Some(from), Some(to), true) = (from, self.views[vi].hover, wanted) else {
            self.clear_hover();
            return;
        };
        let to = self.joined_end(di, Tool::Line, from, to, self.views[vi].zoom);
        let erase = tool == Tool::Eraser || (self.tablet.pen_in_use(now) && self.tablet.pen.eraser);
        let key = self.preview_key(vi, di, Tool::Line, from, to, erase);
        if key.brush.is_cloning() && !erase && key.clone_source.is_none() {
            self.clear_hover();
            return;
        }
        self.hover_frame = self.frame;
        if self.hover.as_ref().is_some_and(|p| p.key == key && p.stroke.is_live(&self.docs[di].doc)) {
            return;
        }
        self.clear_hover();
        let seed = self.hover_seed;
        self.hover = self.lay_preview(di, key, seed);
    }

    /// Keep the shape being dragged out painted as it currently stands.
    fn shape_frame(&mut self, ctx: &egui::Context, vi: usize, di: usize, now: f64, modifiers: Modifiers) {
        let Drag::Shape(mut s) = std::mem::replace(&mut self.drag, Drag::None) else { return };
        let (a, b) = constrain_shape(s.tool, s.start, s.end, modifiers.shift, self.tools.shape_from_center);
        let key = self.preview_key(vi, di, s.tool, a, b, false);
        let current = s.preview.as_ref().is_some_and(|p| p.key == key && p.stroke.is_live(&self.docs[di].doc));
        if !current {
            self.drop_preview(s.preview.take());
            // A shape that is slow to paint (a huge brush) waits for the
            // pointer to rest; the plain outline stands in until then.
            if self.preview_cost > 0.03 && now - s.moved_at < 0.08 {
                ctx.request_repaint_after(Duration::from_millis(40));
            } else {
                s.preview = self.lay_preview(di, key, s.seed);
            }
        }
        self.drag = Drag::Shape(s);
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
        // A previewed line is withdrawn before anything reads or changes the
        // image; the click that wants it draws it afresh, from the same seed.
        self.clear_hover();
        // Pixels another tool left taken up are put down first.
        if tool != Tool::Transform {
            self.apply_transform();
        }
        if tool != Tool::Text {
            self.apply_text();
        }
        if tool != Tool::Pen {
            self.pen_finish();
        }
        // Two presses close together in time and place are a double click.
        let double =
            button == PointerButton::Primary && self.last_press.is_some_and(|(when, at)| now - when < 0.4 && (pos - at).length() < 5.0);
        self.last_press = (button == PointerButton::Primary && !double).then_some((now, pos));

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

        if !tool.leaves_wet() {
            self.docs[di].doc.dry();
        }
        let pen_eraser = self.tablet.pen_in_use(now) && self.tablet.pen.eraser;
        // Alt takes up the colour under the pencil, or the fill.
        if modifiers.alt && (tool.has_nib() || tool == Tool::PixelFill) {
            self.pick(di, at);
            self.drag = Drag::Pick { view, button };
            return;
        }
        // Drawing on an animation that is playing stops it, on the frame it
        // was started from.
        self.stop_playing();
        let paints = matches!(
            tool,
            Tool::Brush
                | Tool::Eraser
                | Tool::Fill
                | Tool::Gradient
                | Tool::Line
                | Tool::Rectangle
                | Tool::Ellipse
                | Tool::Move
                | Tool::Transform
                | Tool::Tiles
        ) || tool.by_pixel();
        if paints && !(tool == Tool::Brush && modifiers.alt) {
            if !self.docs[di].doc.target_shown() {
                self.notify("The active layer is hidden. Show it or pick another layer to work on.");
                return;
            }
            // Layers can be moved whatever they are made of.
            let d = &self.docs[di].doc;
            let whole = match tool {
                Tool::Move => moves_rows(d),
                Tool::Transform => takes_rows(d),
                Tool::Gradient => d.active_vector().is_some(),
                _ => false,
            };
            if whole && d.picks_locked() {
                self.notify(super::LOCKED);
                return;
            }
            if !whole && !self.can_edit() {
                return;
            }
        }

        if (tool == Tool::Text || tool.is_vector()) && self.docs[di].doc.active_vector().is_some() && self.docs[di].doc.locked() {
            self.notify(super::LOCKED);
            return;
        }

        match tool {
            Tool::Brush | Tool::Eraser => {
                let pen = self.tablet.pen_in_use(now);
                let erase = tool == Tool::Eraser || pen_eraser;
                let brush = if erase { self.tools.eraser.clone() } else { self.tools.brush.clone() };
                let cloning = brush.is_cloning() && !erase;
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
                    self.notify("Ctrl+click where the brush should copy from, then paint.");
                    return;
                }
                let zoom = self.views[vi].zoom;
                let color = self.tools.fg;
                let seed = self.next_seed();
                let symmetry = self.docs[di].doc.symmetry_arms();
                let params = StrokeParams { brush, color, zoom, seed, erase, clone_source, symmetry };

                // Shift+click joins the previous stroke's end with a straight
                // line: the one that was being previewed while Shift was held.
                if modifiers.shift
                    && let Some((d, from)) = self.last_stroke_end
                    && d == doc
                {
                    let at = self.joined_end(di, Tool::Line, from, at, zoom);
                    let key = self.preview_key(vi, di, Tool::Line, from, at, erase);
                    let seed = self.hover_seed;
                    if let Some(line) = self.lay_preview(di, key, seed) {
                        line.stroke.rest(&mut self.docs[di].doc);
                    }
                    self.hover_seed = self.next_seed();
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
                let ruled = self.ruled(di, &mut first, zoom);
                let d = &mut self.docs[di].doc;
                let stroke = Stroke::begin(d, params, first);
                let mut drag = StrokeDrag {
                    view,
                    doc,
                    button,
                    stroke,
                    from_pen: pen,
                    contact,
                    released_at: None,
                    last_doc: first.pos,
                    last_time: first.time,
                    erase,
                    ruled,
                };
                drag.go(d, &rest);
                self.drag = Drag::Stroke(Box::new(drag));
            }
            Tool::Eyedropper => {
                self.pick(di, at);
                self.drag = Drag::Pick { view, button };
            }
            Tool::Fill => {
                let d = &mut self.docs[di].doc;
                let mut pour = Pour::new(d, self.tools.fg, self.tools.fill);
                if !self.tools.fill.encircle {
                    pour.at(d, at.x.floor() as i32, at.y.floor() as i32);
                }
                self.drag = Drag::Fill(Box::new(FillDrag { view, doc, button, pour, line: vec![at] }));
            }
            Tool::Line | Tool::Rectangle | Tool::Ellipse => {
                if matches!(self.tools.brush.engine, EngineKind::Clone | EngineKind::Heal) {
                    self.notify("Brushes that copy from elsewhere cannot draw shapes.");
                    return;
                }
                let seed = self.next_seed();
                let at = self.joined(di, at, t.zoom);
                self.drag =
                    Drag::Shape(Box::new(ShapeDrag { view, doc, button, tool, start: at, end: at, seed, moved_at: now, preview: None }));
            }
            Tool::Move => {
                let d = &mut self.docs[di].doc;
                let corners = |b: IRect| (!b.is_empty()).then(|| [vec2(b.x0 as f32, b.y0 as f32), vec2(b.x1 as f32, b.y1 as f32)]);
                if moves_rows(d) {
                    let rows = d.picked_layers();
                    let extent = corners(rows.iter().fold(IRect::EMPTY, |b, (_, l)| b.union(l.pixels.content_bounds())));
                    d.checkpoint(if d.several() { "Move layers" } else { "Move layer" });
                    let original = TileLayer::new(1, 1);
                    let drag = MoveDrag { view, doc, button, start: at, original, offset: [0, 0], lifted: None, map: None, rows, extent };
                    self.drag = Drag::Move(Box::new(drag));
                    return;
                }
                let selection = d.selection().cloned();
                d.checkpoint(if selection.is_some() { "Move selection" } else { "Move layer" });
                let original = d.target().clone();
                let extent = match &selection {
                    Some(s) => corners(s.bounds()),
                    None => corners(original.content_bounds()),
                };
                let map = d.active_map().map(|(map, _)| map.clone()).filter(|_| selection.is_none() && !d.editing_mask());
                let lifted = selection.map(|selection| {
                    let mut rest = original.clone();
                    selection::erase(&mut rest, &selection);
                    Lifted { pixels: selection::extract(&original, &selection), rest, selection }
                });
                self.drag = Drag::Move(Box::new(MoveDrag {
                    view,
                    doc,
                    button,
                    start: at,
                    original,
                    offset: [0, 0],
                    lifted,
                    map,
                    rows: Vec::new(),
                    extent,
                }));
            }
            Tool::Transform => {
                if self.transform_press(vi, di, rect, pos) {
                    self.drag = Drag::Transform { view, button };
                }
            }
            Tool::Gradient if self.docs[di].doc.active_vector().is_some() => self.wash_press(view, di, &t, pos, button, modifiers),
            Tool::Gradient => {
                let at = self.joined(di, at, t.zoom);
                self.drag = Drag::Gradient(Box::new(GradientDrag { view, doc, button, start: at, end: at, moved_at: now, shown: None }));
            }
            Tool::Lasso if self.lasso_press(di, at, &t, modifiers, double) => {}
            Tool::SelectRect | Tool::SelectEllipse | Tool::Lasso => {
                let at = if tool == Tool::Lasso { at } else { self.joined(di, at, t.zoom) };
                self.drag = Drag::Select(Box::new(SelectDrag {
                    view,
                    doc,
                    button,
                    tool,
                    op: self.tools.select.op_for(modifiers),
                    start: at,
                    end: at,
                    points: vec![at],
                    shift_latched: modifiers.shift,
                    alt_latched: modifiers.alt,
                }));
            }
            Tool::Wand => {
                let op = self.tools.select.op_for(modifiers);
                let look = self.select_look();
                let d = &mut self.docs[di].doc;
                match wand_area(d, at.x.floor() as i32, at.y.floor() as i32, &look) {
                    Some(area) => {
                        d.select(area, op, "Magic wand");
                    }
                    // A click off the image, like one with the other
                    // selection tools, lets the selection go.
                    None if op == SelectOp::Replace => {
                        d.deselect();
                    }
                    None => {}
                }
            }
            Tool::Text => self.text_press(view, di, &t, pos, button, modifiers),
            Tool::Arrange | Tool::Nodes | Tool::Pen | Tool::ShapeBox | Tool::ShapeOval | Tool::ShapeStar | Tool::Divide => {
                self.vector_press(view, di, &t, pos, button, double, modifiers);
            }
            Tool::Tiles => self.tiles_press(view, di, at, button, modifiers, pen_eraser),
            Tool::Rulers => self.ruler_press(view, di, &t, pos, button),
            Tool::Crop => self.crop_press(view, di, &t, pos, button, double, modifiers.command || modifiers.ctrl),
            Tool::Pencil
            | Tool::PixelEraser
            | Tool::PixelFill
            | Tool::PixelLine
            | Tool::PixelBox
            | Tool::PixelOval
            | Tool::Dither
            | Tool::Shade
            | Tool::Recolour => self.pixel_press(view, di, at, t.zoom, button, modifiers, pen_eraser),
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
                    s.go(&mut self.docs[di].doc, &[RawSample::new(at.x, at.y, pressure, time)]);
                }
            }
            Drag::Shape(s) => {
                s.end = self.joined_end(di, s.tool, s.start, at, t.zoom);
                s.moved_at = time;
            }
            Drag::Fill(f) => {
                let last = f.line[f.line.len() - 1];
                if !self.tools.fill.encircle {
                    f.pour.along(&mut self.docs[di].doc, last, at);
                    f.line = vec![at];
                } else if (at - last).length() * t.zoom >= 1.5 {
                    f.line.push(at);
                }
            }
            Drag::Select(s) => {
                s.end = if s.tool == Tool::Lasso { at } else { self.joined(di, at, t.zoom) };
                // Points closer together than a screen point or so add nothing.
                if s.tool == Tool::Lasso && s.points.last().is_none_or(|p| (at - *p).length() * t.zoom >= 1.5) {
                    s.points.push(at);
                }
            }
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
            Drag::Transform { .. } => self.transform_moved(at),
            held @ Drag::Text { .. } => self.text_moved(held, di, at, t.zoom),
            Drag::Gradient(g) => {
                g.end = self.joined_end(di, Tool::Line, g.start, at, t.zoom);
                g.moved_at = time;
            }
            Drag::Vector(g) => self.vector_moved(g, di, at, t.zoom),
            Drag::Pixel(p) => self.pixel_moved(p, di, at, t.zoom),
            Drag::Ruler(g) => g.at = at,
            Drag::Crop(g) => g.at = at,
            Drag::Tiles(p) => self.tiles_moved(p, di, at),
            Drag::Move(m) => {
                let mut d = at - m.start;
                if let Some([min, max]) = m.extent {
                    d += self.line_up_box(di, Moving::Layers, min + d, max + d, t.zoom);
                }
                let new = [d.x.round() as i32, d.y.round() as i32];
                if new != m.offset {
                    let old = std::mem::replace(&mut m.offset, new);
                    let doc = &mut self.docs[di].doc;
                    let (w, h) = (doc.width(), doc.height());
                    match &m.lifted {
                        _ if !m.rows.is_empty() => doc.shift_layers(&m.rows, new[0], new[1], false),
                        Some(lifted) => {
                            let mut pixels = lifted.rest.clone();
                            selection::compose_over(&mut pixels, &lifted.pixels.shifted(w, h, new[0], new[1]));
                            *doc.target_mut() = pixels;
                            let b = lifted.selection.bounds();
                            doc.damage(b.translate(old[0], old[1]).union(b.translate(new[0], new[1])));
                        }
                        None if m.map.is_some() => doc.shift_map(m.map.as_ref().unwrap(), new[0], new[1]),
                        None => {
                            *doc.target_mut() = m.original.shifted(w, h, new[0], new[1]);
                            doc.damage_all();
                        }
                    }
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
            Drag::Shape(s) => {
                let ShapeDrag { tool, start, end, doc, seed, preview, .. } = *s;
                let (a, b) = constrain_shape(tool, start, end, modifiers.shift, self.tools.shape_from_center);
                let key = self.preview_key(vi, di, tool, a, b, false);
                // What is on screen is the shape, if it is up to date.
                let shape = match preview {
                    Some(p) if p.key == key && p.stroke.is_live(&self.docs[di].doc) => Some(p),
                    stale => {
                        self.drop_preview(stale);
                        self.lay_preview(di, key, seed)
                    }
                };
                if let Some(shape) = shape {
                    shape.stroke.end(&mut self.docs[di].doc);
                }
                let color = self.tools.fg;
                self.tools.remember_color(color);
                self.last_stroke_end = Some((doc, if tool == Tool::Line { b } else { a }));
            }
            Drag::Fill(mut f) => {
                let d = &mut self.docs[di].doc;
                if self.tools.fill.encircle {
                    f.line.push(f.line[0]);
                    if !f.pour.within(d, &f.line) && f.line.len() > 3 {
                        self.notify("Nothing is closed within that line. Draw round whole areas, or close wider gaps.");
                    }
                }
                if f.pour.finish(&mut self.docs[di].doc) {
                    self.tools.remember_color(self.tools.fg);
                }
            }
            Drag::Select(s) => {
                let zoom = self.views[vi].zoom;
                let (a, b) = s.corners(modifiers);
                let look = self.select_look();
                let d = &mut self.docs[di].doc;
                // Barely moving is a click, not a tiny selection.
                let reach = if s.tool == Tool::Lasso {
                    s.points.iter().map(|p| (*p - s.start).length()).fold(0.0, f32::max)
                } else {
                    (b - a).abs().max_elem()
                };
                if reach * zoom < 3.0 || (s.tool == Tool::Lasso && s.points.len() < 3) {
                    if s.op == SelectOp::Replace {
                        d.deselect();
                    }
                    return;
                }
                let area = select_area(s.tool, a, b, &s.points, &look, d.width(), d.height());
                d.select(area, s.op, s.tool.name());
            }
            Drag::Move(m) => {
                let d = &mut self.docs[di].doc;
                if m.offset == [0, 0] {
                    d.revert_checkpoint();
                } else if !m.rows.is_empty() {
                    d.shift_layers(&m.rows, m.offset[0], m.offset[1], true);
                } else if let Some(lifted) = &m.lifted {
                    // The selection travels with its pixels.
                    let moved = lifted.selection.shifted(d.width(), d.height(), m.offset[0], m.offset[1]);
                    d.state.selection = (!moved.is_empty()).then(|| Arc::new(moved));
                    // On a tilemap, what was put down becomes tiles.
                    d.absorb_target();
                }
            }
            Drag::Pixel(p) => self.pixel_release(*p, di, modifiers),
            Drag::Ruler(mut g) => {
                self.ruler_frame(&mut g, di, self.views[vi].zoom, modifiers);
                self.ruler_released(&g, di);
            }
            Drag::Crop(g) => self.crop_released(&g, di, modifiers),
            Drag::Tiles(p) => self.tiles_release(*p, di),
            Drag::Transform { .. } => self.transform_release(di, modifiers),
            Drag::Vector(g) => self.vector_release(*g, di, modifiers),
            held @ Drag::Text { .. } => self.text_release(held),
            Drag::Gradient(mut g) => {
                // What is on screen is the gradient, once it is up to date.
                self.gradient_update(vi, di, &mut g, modifiers, true);
                let d = &mut self.docs[di].doc;
                if let Some((serial, _)) = g.shown
                    && d.stroke_serial() == Some(serial)
                {
                    let all = d.bounds();
                    d.end_stroke(d.selection().map_or(all, |s| s.bounds()));
                    let color = self.tools.fg;
                    self.tools.remember_color(color);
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
            s.go(&mut self.docs[di].doc, &rest);
        }
        if let Some(ruled) = &mut s.ruled {
            s.stroke.add(&mut self.docs[di].doc, &ruled.finish());
        }
        s.stroke.rest(&mut self.docs[di].doc);
        self.last_stroke_end = Some((s.doc, s.last_doc));
        if !s.erase {
            let c = self.tools.fg;
            self.tools.remember_color(c);
        }
    }

    /// Work a drag needs every frame, whether or not the pointer moved.
    fn drag_frame(&mut self, ctx: &egui::Context, vi: usize, di: usize, rect: Rect, now: f64, modifiers: Modifiers) {
        if self.drag.view() != Some(self.views[vi].id) {
            return;
        }
        match &mut self.drag {
            Drag::Stroke(_) => {}
            Drag::Shape(_) => return self.shape_frame(ctx, vi, di, now, modifiers),
            Drag::Select(s) => {
                s.shift_latched &= modifiers.shift;
                s.alt_latched &= modifiers.alt;
                return;
            }
            Drag::Transform { .. } => return self.transform_drag(di, modifiers),
            Drag::Vector(_) => return self.vector_frame(di, modifiers),
            Drag::Crop(_) => {
                let Drag::Crop(g) = std::mem::replace(&mut self.drag, Drag::None) else { return };
                self.crop_drag(&g, di, modifiers);
                self.drag = Drag::Crop(g);
                return;
            }
            Drag::Ruler(_) => {
                let Drag::Ruler(mut g) = std::mem::replace(&mut self.drag, Drag::None) else { return };
                self.ruler_frame(&mut g, di, self.views[vi].zoom, modifiers);
                self.drag = Drag::Ruler(g);
                return;
            }
            Drag::Pixel(_) => {
                let Drag::Pixel(mut p) = std::mem::replace(&mut self.drag, Drag::None) else { return };
                self.pixel_frame(&mut p, di, modifiers);
                self.drag = Drag::Pixel(p);
                return;
            }
            Drag::Gradient(_) => {
                let Drag::Gradient(mut g) = std::mem::replace(&mut self.drag, Drag::None) else { return };
                // A gradient that is slow to paint (a huge image) waits for
                // the pointer to rest; the line stands in until then.
                if self.gradient_cost > 0.03 && now - g.moved_at < 0.08 {
                    ctx.request_repaint_after(Duration::from_millis(40));
                } else {
                    self.gradient_update(vi, di, &mut g, modifiers, false);
                }
                self.drag = Drag::Gradient(g);
                return;
            }
            _ => return,
        }
        let Drag::Stroke(s) = &mut self.drag else { return };
        let doc = &mut self.docs[di].doc;
        if s.from_pen {
            let t = self.views[vi].transform(rect);
            if s.contact.is_none() {
                s.contact = self.pen_backlog.last().map(|p| p.contact);
            }
            let contact = s.contact;
            let samples: Vec<RawSample> =
                self.pen_backlog.drain(..).filter(|p| Some(p.contact) == contact).map(|p| pen_to_raw(&p, &t)).collect();
            s.go(doc, &samples);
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

    /// The line a gradient drag stands for, as the keys held constrain it.
    fn gradient_line(g: &GradientDrag, modifiers: Modifiers) -> (Vec2, Vec2) {
        constrain_shape(Tool::Line, g.start, g.end, modifiers.shift, false)
    }

    /// Take a provisionally painted gradient off the image again.
    fn gradient_withdraw(&mut self, di: usize, g: &GradientDrag) {
        let d = &mut self.docs[di].doc;
        if let Some((serial, _)) = g.shown
            && d.stroke_serial() == Some(serial)
        {
            d.cancel_stroke();
        }
    }

    /// Paint the gradient a drag describes, provisionally, unless that is
    /// what is there already. A drag that has hardly left its starting
    /// point paints nothing: a click is not a gradient.
    fn gradient_update(&mut self, vi: usize, di: usize, g: &mut GradientDrag, modifiers: Modifiers, last: bool) {
        let (from, to) = Self::gradient_line(g, modifiers);
        let d = &self.docs[di].doc;
        let key = GradientKey { target: d.active_target(), from, to, options: self.tools.gradient, fg: self.tools.fg, bg: self.tools.bg };
        if g.shown.is_some_and(|(serial, k)| k == key && d.stroke_serial() == Some(serial)) {
            return;
        }
        self.gradient_withdraw(di, g);
        g.shown = None;
        if (to - from).length() * self.views[vi].zoom < 3.0 {
            if last {
                self.notify("Drag to say where the gradient starts and ends.");
            }
            return;
        }
        let started = Instant::now();
        let d = &mut self.docs[di].doc;
        let options = key.options;
        let stops = options.stops(key.fg, key.bg, self.ui.gradients.get(self.ui.gradient));
        let ramp = Ramp::from_stops(&stops, options.mix, &d.state.space);
        let gradient = Gradient { shape: options.shape, from, to, repeat: options.repeat, ramp };
        // An unfinished stroke: it keeps to the selection, blends as the
        // tool says, and can be withdrawn without a trace.
        let serial = d.begin_stroke(StrokeMode::Paint(options.blend), options.opacity, "Gradient");
        let all = d.bounds();
        let area = d.selection().map_or(all, |s| s.bounds());
        if let Some(overlay) = d.overlay.as_mut() {
            gradient.render(&mut overlay.buf, area);
        }
        d.damage(area);
        g.shown = Some((serial, key));
        self.gradient_cost = started.elapsed().as_secs_f64();
    }

    /// Abandon whatever the pointer was in the middle of.
    pub(super) fn cancel_drag(&mut self) {
        match std::mem::replace(&mut self.drag, Drag::None) {
            Drag::Stroke(s) => {
                if let Some(di) = self.doc_index(s.doc) {
                    s.stroke.cancel(&mut self.docs[di].doc);
                }
            }
            Drag::Shape(s) => self.drop_preview(s.preview),
            Drag::Fill(f) => {
                if let Some(di) = self.doc_index(f.doc).filter(|_| f.pour.some()) {
                    self.docs[di].doc.revert_checkpoint();
                }
            }
            Drag::Transform { .. } => self.transform_drag_cancel(),
            Drag::Vector(g) => self.vector_drag_cancel(*g),
            Drag::Pixel(p) => self.pixel_cancel(*p),
            Drag::Ruler(g) => self.ruler_cancel(&g),
            Drag::Crop(g) => self.crop_cancel(&g),
            Drag::Tiles(p) => self.tiles_cancel(*p),
            held @ Drag::Text { .. } => self.text_drag_cancel(held),
            Drag::Gradient(g) => {
                if let Some(di) = self.doc_index(g.doc) {
                    self.gradient_withdraw(di, &g);
                }
            }
            Drag::Move(m) => {
                if let Some(di) = self.doc_index(m.doc) {
                    let d = &mut self.docs[di].doc;
                    if m.map.is_some() || !m.rows.is_empty() {
                        d.revert_checkpoint();
                        return;
                    }
                    if m.offset != [0, 0] {
                        *d.target_mut() = m.original;
                        d.damage_all();
                    }
                    d.discard_checkpoint();
                }
            }
            _ => {}
        }
    }

    /// How areas are selected: as the options say, but in pixel mode every
    /// pixel is wholly in or out.
    pub(super) fn select_look(&self) -> SelectOptions {
        let mut look = self.tools.select;
        if self.pixel_mode() {
            (look.antialias, look.feather, look.grow) = (false, 0.0, 0.0);
        }
        look
    }

    /// Take the foreground colour from the image.
    fn pick(&mut self, di: usize, at: Vec2) {
        let doc = &self.docs[di].doc;
        let (x, y) = (at.x.floor() as i32, at.y.floor() as i32);
        let px = if self.tools.pick_merged { sample_merged(doc.source(), x, y) } else { doc.target().get_f(x, y) };
        if px[3] > 0.0 {
            // The pickers work in sRGB; a colour beyond it comes as near as it can.
            let mut c = doc.state.space.color_to_srgb(Rgba::from_premul(px));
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

        // The selection, as marching ants. While it is being moved they
        // go along with the pixels; while it is being transformed, the
        // tool's frame stands in for them.
        let transforming = self.transforming(doc_id);
        // One that is being changed is shown as it would be.
        let instead = self.dialogs.reshape.as_ref().and_then(|r| r.instead(doc_id)).cloned();
        if instead.is_some()
            && let Some(reshape) = &mut self.dialogs.reshape
        {
            reshape.veil(painter, v.id, &t, rect, self.docs[di].doc.bounds());
        }
        if let Some(sel) = instead.as_ref().or(self.docs[di].doc.selection())
            && !transforming
        {
            let offset = match &self.drag {
                Drag::Move(m) if m.doc == doc_id && m.lifted.is_some() => vec2(m.offset[0] as f32, m.offset[1] as f32),
                _ => Vec2::ZERO,
            };
            let bounds = self.docs[di].doc.bounds();
            let shift = IRect::covering(-offset.x, -offset.y, -offset.x, -offset.y);
            let visible = v.visible_doc_rect(rect, bounds.expand(1)).translate(shift.x0, shift.y0).expand(1);
            if let Some(texture) = &self.ants {
                paint_ants(painter, v, rect, sel, visible, offset, texture.id(), self.now);
            }
            ctx.request_repaint_after(Duration::from_millis(100));
        }

        // The lines painting is repeated across, while a painting tool is held.
        let symmetry = self.docs[di].doc.symmetry;
        if symmetry.on && (tool.uses_brush() || (tool.by_pixel() && !matches!(tool, Tool::PixelFill | Tool::Dither))) {
            let (w, h) = (self.docs[di].doc.state.width, self.docs[di].doc.state.height);
            let centre = symmetry.centre_px(w, h);
            let line = egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(70, 200, 255, 210));
            let shade = egui::Stroke::new(3.0, Color32::from_black_alpha(70));
            for (dir, both) in symmetry.lines() {
                if let Some([a, b]) = clip_line(centre, dir, both, w, h) {
                    let ends = [t.doc_to_screen(a), t.doc_to_screen(b)];
                    painter.line_segment(ends, shade);
                    painter.line_segment(ends, line);
                }
            }
            if centre.x >= 0.0 && centre.y >= 0.0 && centre.x <= w as f32 && centre.y <= h as f32 {
                let c = t.doc_to_screen(centre);
                painter.circle_stroke(c, 4.0, shade);
                painter.circle_stroke(c, 4.0, line);
            }
        }

        // The lines to draw by.
        let aimed = pointer.filter(|_| hovered || owns);
        let ruler_icon = self.ruler_overlay(painter, v, &t, rect, di, aimed);
        let crop_icon = self.crop_overlay(painter, &t, di, aimed);
        self.lining_overlay(painter, &t, di);
        let v = &self.views[vi];

        // The shape being dragged out, in outline until it has been painted
        // (which is at once, unless the brush is a slow one).
        if let Drag::Shape(s) = &self.drag
            && s.view == v.id
            && s.preview.is_none()
        {
            let (a, b) = constrain_shape(s.tool, s.start, s.end, modifiers.shift, self.tools.shape_from_center);
            for line in shape_outline(s.tool, a, b) {
                paint_outline(painter, &t, &line);
            }
        }
        // The line a gradient runs along, from its start (the ring) to its end.
        if let Drag::Gradient(g) = &self.drag
            && g.view == v.id
        {
            let (from, to) = Self::gradient_line(g, modifiers);
            paint_outline(painter, &t, &[from, to]);
            for (width, color) in [(3.0, Color32::from_black_alpha(160)), (1.0, Color32::WHITE)] {
                let stroke = egui::Stroke::new(width, color);
                painter.circle_stroke(t.doc_to_screen(from), 4.5, stroke);
                let end = t.doc_to_screen(to);
                painter.line_segment([end - vec2(4.0, 4.0), end + vec2(4.0, 4.0)], stroke);
                painter.line_segment([end - vec2(4.0, -4.0), end + vec2(4.0, -4.0)], stroke);
            }
        }
        // The line a pattern gradient runs along.
        if let Drag::Pixel(p) = &self.drag
            && p.view == v.id
            && let Some((from, to)) = p.gradient_line(modifiers)
        {
            paint_outline(painter, &t, &[from, to]);
        }
        // The area a selection tool is marking out.
        if let Drag::Select(s) = &self.drag
            && s.view == v.id
        {
            let (a, b) = s.corners(modifiers);
            for line in select_outline(s.tool, a, b, &s.points) {
                paint_outline(painter, &t, &line);
            }
        }

        self.lasso_overlay(painter, &t, doc_id, hovered, v.id);

        // The line being drawn round what is to be filled.
        if let Drag::Fill(f) = &self.drag
            && f.view == v.id
            && f.line.len() > 1
        {
            paint_outline(painter, &t, &[&f.line[..], &f.line[..1]].concat());
        }

        // Where the clone brush reads from.
        if tool == Tool::Brush
            && self.tools.brush.is_cloning()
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

        // The transform tool's frame, in every window that shows the image.
        let transform_icon = if transforming || tool == Tool::Transform {
            let aimed = (hovered || owns) && tool == Tool::Transform;
            self.transform_overlay(painter, &t, doc_id, pointer.filter(|_| aimed))
        } else {
            None
        };

        // Where the text being written sits.
        self.text_overlay(painter, &t, doc_id, pointer.filter(|_| hovered || owns));

        // The picked shape's frame or nodes, and the path the pen is on.
        let vector_icon = self.vector_overlay(painter, &t, doc_id, pointer.filter(|_| hovered || owns));

        if !(hovered || owns) {
            return;
        }
        let Some(pointer) = pointer else { return };
        let navigating = matches!(self.drag, Drag::Pan { .. } | Drag::Rotate { .. } | Drag::Zoom { .. });
        let picking = matches!(self.drag, Drag::Pick { .. })
            || tool == Tool::Eyedropper
            || ((tool == Tool::Brush || tool.has_nib() || tool == Tool::PixelFill) && modifiers.alt);
        let pen_eraser = self.tablet.pen_in_use(self.now) && self.tablet.pen.eraser;

        if !navigating && !picking && !space && self.drag.view().is_none_or(|id| id == v.id) {
            self.pixel_overlay(painter, v, &t, di, t.screen_to_doc(pointer));
        }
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
            let hangs = match &self.drag {
                Drag::Stroke(s) => s.stroke.hangs_at(),
                _ => None,
            };
            let pen = t.screen_to_doc(pointer);
            let centre = hangs.unwrap_or(pen);
            if hangs.is_some() {
                paint_outline(painter, &t, &[centre, pen]);
            }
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
            if tool.is_shape() || radius < 6.0 || hangs.is_some() { CursorIcon::Crosshair } else { CursorIcon::None }
        } else if tool == Tool::Move || matches!(self.drag, Drag::Move(_)) {
            CursorIcon::Move
        } else if let Some(icon) = transform_icon {
            icon
        } else if let Some(icon) = vector_icon.or(ruler_icon).or(crop_icon) {
            icon
        } else if tool == Tool::Text {
            self.text_cursor(di, t.screen_to_doc(pointer), t.zoom, ctx.input(|i| i.modifiers))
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
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("specks-pen-cursor")));
        let p = self.tablet.pen.pos;
        painter.circle_stroke(p, 3.0, egui::Stroke::new(3.0, Color32::from_black_alpha(170)));
        painter.circle_stroke(p, 3.0, egui::Stroke::new(1.2, Color32::WHITE));
    }
}
