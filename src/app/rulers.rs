//! The rulers tool, what rulers look like on a canvas, and how the other
//! tools go by them.

use super::canvas::Drag;
use super::vector::dot;
use super::{App, ViewId};
use crate::brush::RawSample;
use crate::document::{DocId, Document};
use crate::lineup::{Line, Marks};
use crate::rulers::{self, Layout, Ruled, Ruler, RulerKind, Track};
use crate::tiles::IRect;
use crate::tools::{Tool, constrain_shape};
use crate::vector::Vector;
use crate::view::{View, ViewTransform};
use eframe::egui::{self, Color32, CursorIcon, Modifiers, PointerButton, Pos2, Rect, Vec2, vec2};

/// How near the pointer must come to a ruler to take hold of it, or to join
/// up with it, in screen points.
const REACH: f32 = 8.0;
const COLOR: Color32 = Color32::from_rgb(255, 96, 176);

/// What the rulers tool is set to, and the ruler it has picked.
#[derive(Clone, Copy, Debug, Default)]
pub struct RulerTool {
    kind: RulerKind,
    picked: Option<(DocId, usize)>,
}

/// What a drag lines up with, and what it has.
#[derive(Default)]
pub struct Lining {
    marks: Option<Marks>,
    lines: Vec<Line>,
    /// Ctrl is held: nothing lines up.
    pub free: bool,
}

impl Lining {
    /// The drag is over.
    pub fn end(&mut self) {
        (self.marks, self.lines) = (None, Vec::new());
    }
}

/// What is moved, and so does not count among what it lines up with.
#[derive(Clone, Copy)]
pub enum Moving<'a> {
    /// The picked layers, or something on the active one.
    Layers,
    /// Some shapes, of all those on a layer as they were.
    Shapes(u64, &'a Vector, &'a [u64]),
    /// Nothing of the image.
    Frame,
}

/// Line up with the canvas, and with everything on it that is not moved.
fn add_rest(marks: &mut Marks, d: &Document, moving: Moving) {
    let whole = |b: IRect| [vec2(b.x0 as f32, b.y0 as f32), vec2(b.x1 as f32, b.y1 as f32)];
    let mut boxes = vec![whole(d.bounds())];
    let moved: Vec<u64> = match moving {
        Moving::Layers => d.picked_layers().iter().map(|(_, l)| l.id).chain([d.active_layer().id]).collect(),
        Moving::Shapes(layer, shapes, ids) => {
            let rest = shapes.objects.iter().filter(|o| !ids.contains(&o.id)).filter_map(|o| shapes.bounds(o));
            boxes.extend(rest.map(|b| [vec2(b[0], b[1]), vec2(b[2], b[3])]));
            vec![layer]
        }
        Moving::Frame => Vec::new(),
    };
    for (i, layer) in d.state.layers.iter().enumerate() {
        if layer.has_paint() && !moved.contains(&layer.id) && d.state.shown(i) {
            let content = layer.pixels.content_bounds();
            if !content.is_empty() {
                boxes.push(whole(content));
            }
        }
    }
    for [min, max] in boxes {
        marks.add_box(min, max);
    }
}

pub struct RulerDrag {
    pub view: ViewId,
    pub doc: DocId,
    pub button: PointerButton,
    index: usize,
    /// Which of its points is held, or none for all of it.
    point: Option<usize>,
    /// It is being made.
    new: bool,
    /// Where the pointer went down and is now, and the ruler as it was.
    from: Vec2,
    pub at: Vec2,
    was: Ruler,
    /// The undo step has been begun.
    moved: bool,
}

/// A line's other end, where the keys held and a steady hand have it.
fn end(from: Vec2, to: Vec2, modifiers: Modifiers) -> Vec2 {
    if modifiers.shift {
        return constrain_shape(Tool::Line, from, to, true, false).1;
    }
    // Nearly upright is meant to be upright.
    let off = (to - from).abs();
    match off {
        _ if off.x < off.y * 0.03 => vec2(from.x, to.y),
        _ if off.y < off.x * 0.03 => vec2(to.x, from.y),
        _ => to,
    }
}

/// How far a place is from a ruler's line, on the screen.
fn distance(r: &Ruler, t: &ViewTransform, pos: Pos2) -> f32 {
    let at = t.screen_to_doc(pos);
    let to_points = |points: Vec<Vec2>| {
        let near = |w: &[Vec2]| {
            let along = w[1] - w[0];
            let part = ((at - w[0]).dot(along) / along.length_sq().max(1e-9)).clamp(0.0, 1.0);
            (w[0] + along * part - at).length()
        };
        points.windows(2).map(near).fold(f32::INFINITY, f32::min) * t.zoom
    };
    match r.kind {
        RulerKind::Guide => r.track(at).map_or(f32::INFINITY, |track| (track.keep(at) - at).length() * t.zoom),
        RulerKind::Parallel => to_points(r.points().collect()),
        RulerKind::Vanishing => f32::INFINITY,
        RulerKind::Oval => to_points(r.outline(96)),
    }
}

/// The ruler at a place on the screen, and which point of it. What was last
/// picked comes first, then the latest.
fn ruler_at(list: &[Ruler], picked: Option<usize>, t: &ViewTransform, pos: Pos2) -> Option<(usize, Option<usize>)> {
    let order = || picked.into_iter().chain((0..list.len()).rev()).filter_map(|i| Some((i, list.get(i)?)));
    let point = order().find_map(|(i, r)| {
        let held = r.points().position(|p| (t.doc_to_screen(p) - pos).length() <= REACH)?;
        Some((i, Some(held)))
    });
    point.or_else(|| order().find(|(_, r)| distance(r, t, pos) <= REACH * 0.75).map(|(i, _)| (i, None)))
}

/// A thin line, with just enough of a dark edge to show on what is light.
fn line(painter: &egui::Painter, points: Vec<Pos2>, color: Color32) {
    for (width, color) in [(3.0, Color32::from_black_alpha(color.a() / 6)), (1.0, color)] {
        painter.add(egui::Shape::line(points.clone(), egui::Stroke::new(width, color)));
    }
}

/// Draw the part of a track that shows in a window, as a thin line.
fn sketch(painter: &egui::Painter, t: &ViewTransform, rect: Rect, track: &Track, color: Color32) {
    let far = rect.size().length() / t.zoom;
    let points = track.sketch(t.screen_to_doc(rect.center()), far).into_iter().map(|p| t.doc_to_screen(p)).collect();
    line(painter, points, color);
}

impl App {
    /// The rulers that tools are to keep to on an image.
    pub(super) fn holding(&self, di: usize) -> &[Ruler] {
        if self.ui.rulers && self.ui.rulers_hold { &self.docs[di].doc.state.rulers } else { &[] }
    }

    /// A place put on a guide it is near to, in a view of some zoom.
    pub(super) fn joined(&self, di: usize, at: Vec2, zoom: f32) -> Vec2 {
        rulers::join(self.holding(di), at, REACH / zoom)
    }

    /// The same for the far end of something begun at `from`: a line also
    /// runs by the other rulers if it nearly does.
    pub(super) fn joined_end(&self, di: usize, tool: Tool, from: Vec2, at: Vec2, zoom: f32) -> Vec2 {
        let to = self.joined(di, at, zoom);
        if to == at && matches!(tool, Tool::Line | Tool::PixelLine) { rulers::aim(self.holding(di), from, at) } else { to }
    }

    /// How far to move a box more, for it to line up with guides, the canvas
    /// and what stays where it is.
    pub(super) fn line_up_box(&self, di: usize, moving: Moving, min: Vec2, max: Vec2, zoom: f32) -> Vec2 {
        self.line_up(di, moving, |marks| marks.catch_box(min, max, REACH / zoom))
    }

    /// The same for a side or a corner of an upright box that is pulled at a
    /// place: `sides` says whether that goes across, and down.
    pub(super) fn line_up_point(&self, di: usize, moving: Moving, at: Vec2, sides: [bool; 2], zoom: f32) -> Vec2 {
        self.line_up(di, moving, |marks| marks.catch_point(at, sides, REACH / zoom))
    }

    fn line_up(&self, di: usize, moving: Moving, catch: impl FnOnce(&Marks) -> (Vec2, Vec<Line>)) -> Vec2 {
        let lining = &mut *self.lining.borrow_mut();
        if lining.free {
            lining.lines.clear();
            return Vec2::ZERO;
        }
        // What stays where it is does so for as long as a drag goes on.
        let marks = lining.marks.get_or_insert_with(|| {
            let mut marks = Marks::default();
            marks.add_guides(self.holding(di));
            if self.ui.line_up {
                add_rest(&mut marks, &self.docs[di].doc, moving);
            }
            marks
        });
        let by;
        (by, lining.lines) = catch(marks);
        by
    }

    /// Show what the thing being moved has lined up with.
    pub(super) fn lining_overlay(&self, painter: &egui::Painter, t: &ViewTransform, di: usize) {
        let doc = self.drag.view().and_then(|v| self.view_index(v)).map(|i| self.views[i].doc);
        if doc != Some(self.docs[di].doc.id) {
            return;
        }
        for [a, b] in self.lining.borrow().lines.iter().filter_map(Line::ends) {
            let ends = [t.doc_to_screen(a), t.doc_to_screen(b)];
            painter.line_segment(ends, egui::Stroke::new(3.0, Color32::from_white_alpha(110)));
            painter.line_segment(ends, egui::Stroke::new(1.5, COLOR));
        }
    }

    /// Set a stroke out along the rulers, if there are any for it.
    pub(super) fn ruled(&self, di: usize, first: &mut RawSample, zoom: f32) -> Option<Ruled> {
        Ruled::begin(self.holding(di), first, REACH / zoom, zoom)
    }

    /// The picked ruler's place in the list of an image.
    fn picked_ruler(&self, d: &Document) -> Option<usize> {
        self.ruler.picked.filter(|(doc, i)| *doc == d.id && *i < d.state.rulers.len()).map(|(_, i)| i)
    }

    pub(super) fn ruler_press(&mut self, view: ViewId, di: usize, t: &ViewTransform, pos: Pos2, button: PointerButton) {
        let d = &self.docs[di].doc;
        let (doc, at) = (d.id, t.screen_to_doc(pos));
        // What is put down should be seen.
        self.ui.rulers = true;
        let list = &d.state.rulers;
        let hit = ruler_at(list, self.picked_ruler(d), t, pos);
        let (index, point, was) = match hit {
            Some((i, point)) => (i, point, list[i]),
            None if list.len() >= rulers::MOST => {
                self.notify(format!("An image can have {} rulers.", rulers::MOST));
                return;
            }
            None => (list.len(), None, Ruler::new(self.ruler.kind, &[at; 3])),
        };
        let new = hit.is_none();
        self.ruler.picked = (!new).then_some((doc, index));
        self.drag = Drag::Ruler(Box::new(RulerDrag { view, doc, button, index, point, new, from: at, at, was, moved: false }));
    }

    /// Bring the image up to date with a drag, as the keys held now have it.
    pub(super) fn ruler_frame(&mut self, g: &mut RulerDrag, di: usize, zoom: f32, modifiers: Modifiers) {
        let at = g.at;
        // A hand that only trembles is clicking, not dragging.
        if !g.moved && (at - g.from).length() * zoom < 3.0 {
            return;
        }
        let mut next = g.was;
        match (g.point, g.was.kind) {
            _ if g.new => match g.was.kind {
                RulerKind::Vanishing => next.set_point(0, at),
                RulerKind::Oval => {
                    let (a, b) = constrain_shape(Tool::Ellipse, g.from, at, modifiers.shift, modifiers.alt);
                    next = Ruler::oval(a, b);
                }
                _ => next.set_point(1, end(g.from, at, modifiers)),
            },
            (Some(i), RulerKind::Guide | RulerKind::Parallel) => next.set_point(i, end(next.point(1 - i), at, modifiers)),
            (Some(i), _) => next.set_point(i, next.point(i) + at - g.from),
            (None, _) => next = next.moved(at - g.from),
        }
        // Upright and level guides go to whole pixels.
        if let Some((side, place)) = next.straight() {
            let mut by = Vec2::ZERO;
            by[side] = place.round() - place;
            next = next.moved(by);
        }
        if !next.is_sound() {
            return;
        }
        let d = &mut self.docs[di].doc;
        if !g.moved {
            d.checkpoint(if g.new { "Add ruler" } else { "Move ruler" });
            g.moved = true;
            if g.new {
                d.state.rulers.push(next);
                self.ruler.picked = Some((d.id, g.index));
            }
        }
        if let Some(r) = d.state.rulers.get_mut(g.index) {
            *r = next;
        }
    }

    pub(super) fn ruler_released(&mut self, g: &RulerDrag, di: usize) {
        // A vanishing point needs no dragging.
        if g.new && !g.moved && g.was.kind == RulerKind::Vanishing {
            self.add_rulers(di, "Add ruler", &[g.was]);
        }
    }

    pub(super) fn ruler_cancel(&mut self, g: &RulerDrag) {
        if g.moved
            && let Some(di) = self.doc_index(g.doc)
        {
            self.docs[di].doc.revert_checkpoint();
        }
    }

    fn add_rulers(&mut self, di: usize, label: &str, more: &[Ruler]) {
        self.ui.rulers = true;
        let d = &mut self.docs[di].doc;
        d.checkpoint(label);
        d.state.rulers.extend(more);
        d.state.rulers.truncate(rulers::MOST);
        self.ruler.picked = Some((d.id, d.state.rulers.len() - 1));
    }

    /// Delete the picked ruler, if the rulers tool is in hand.
    pub(super) fn ruler_delete(&mut self) -> bool {
        if self.tools.tool != Tool::Rulers {
            return false;
        }
        if let Some(d) = self.active_doc()
            && let Some(i) = self.picked_ruler(d)
            && let Some(d) = self.active_doc_mut()
        {
            d.checkpoint("Delete ruler");
            d.state.rulers.remove(i);
            self.ruler.picked = None;
        }
        true
    }

    /// The tool bar of the rulers tool.
    pub(super) fn ruler_options(&mut self, ui: &mut egui::Ui) {
        for kind in RulerKind::ALL {
            ui.selectable_value(&mut self.ruler.kind, kind, kind.name()).on_hover_text(kind.description());
        }
        let Some(di) = self.active_view_index().and_then(|vi| self.doc_index(self.views[vi].doc)) else { return };
        ui.separator();
        ui.menu_button("Lay out", |ui| {
            let (w, h) = (self.docs[di].doc.width(), self.docs[di].doc.height());
            for layout in Layout::ALL {
                if ui.button(layout.name()).clicked() {
                    self.add_rulers(di, layout.name(), &layout.rulers(w, h));
                    ui.close();
                }
            }
            ui.separator();
            if ui.add_enabled(!self.docs[di].doc.state.rulers.is_empty(), egui::Button::new("Remove All")).clicked() {
                let d = &mut self.docs[di].doc;
                d.checkpoint("Remove rulers");
                d.state.rulers.clear();
                ui.close();
            }
        })
        .response
        .on_hover_text("Guides for the middle and thirds, and whole perspectives");
        ui.separator();
        ui.checkbox(&mut self.ui.rulers, "Show");
        ui.add_enabled(self.ui.rulers, egui::Checkbox::new(&mut self.ui.rulers_hold, "Keep to them"))
            .on_hover_text("Strokes run along the rulers, and shapes, selections and what is moved join up with the guides");
        let Some(i) = self.picked_ruler(&self.docs[di].doc) else { return };
        ui.separator();
        let d = &mut self.docs[di].doc;
        let was = d.state.rulers[i];
        let mut next = was;
        let number = |ui: &mut egui::Ui, n: &mut f32, name: &str| {
            ui.label(name);
            ui.add(egui::DragValue::new(n).speed(1.0).max_decimals(1).range(-1e5..=1e5)).changed()
        };
        let mut changed = false;
        if let Some((side, mut at)) = was.straight() {
            changed = number(ui, &mut at, if side == 0 { "Across" } else { "Down" });
            let mut by = Vec2::ZERO;
            by[side] = at - was.point(0)[side];
            next = was.moved(by);
        } else {
            let mut at = was.point(0);
            changed |= number(ui, &mut at.x, "X");
            changed |= number(ui, &mut at.y, "Y");
            next = next.moved(at - was.point(0));
            if matches!(was.kind, RulerKind::Guide | RulerKind::Parallel) {
                let way = was.point(1) - was.point(0);
                // Counted up from level, as on a protractor.
                let mut degrees = (-way.angle()).to_degrees().rem_euclid(180.0);
                if number(ui, &mut degrees, "Angle") {
                    next.set_point(1, next.point(0) + Vec2::angled(-degrees.to_radians()) * way.length());
                    changed = true;
                }
            }
        }
        if changed && next != was && next.is_sound() {
            d.checkpoint_coalesced("Move ruler", i as u64);
            d.state.rulers[i] = next;
        }
        if ui.button("Delete").clicked() {
            self.ruler_delete();
        }
    }

    /// Draw the rulers of an image on a canvas that shows it. Gives the
    /// cursor for where the pointer is, if the rulers tool is in use.
    pub(super) fn ruler_overlay(
        &self,
        painter: &egui::Painter,
        v: &View,
        t: &ViewTransform,
        rect: Rect,
        di: usize,
        pointer: Option<Pos2>,
    ) -> Option<CursorIcon> {
        let d = &self.docs[di].doc;
        let tool = self.tools.tool;
        let in_hand = tool == Tool::Rulers;
        if !self.ui.rulers || (d.state.rulers.is_empty() && !in_hand) {
            return in_hand.then_some(CursorIcon::Crosshair);
        }
        let held = match &self.drag {
            Drag::Ruler(g) if g.doc == d.id => Some((g.index, g.point)),
            Drag::None if in_hand => pointer.and_then(|pos| ruler_at(&d.state.rulers, self.picked_ruler(d), t, pos)),
            _ => None,
        };
        let picked = self.picked_ruler(d).filter(|_| in_hand);
        let faint = COLOR.gamma_multiply(0.3);
        for (i, r) in d.state.rulers.iter().enumerate() {
            let foremost = picked == Some(i) || held.is_some_and(|h| h.0 == i);
            let color = COLOR.gamma_multiply(if foremost {
                1.0
            } else if in_hand {
                0.7
            } else {
                0.5
            });
            let places: Vec<Pos2> = r.points().map(|p| t.doc_to_screen(p)).collect();
            match r.kind {
                RulerKind::Guide => {
                    if let Some(track) = r.track(r.point(0)) {
                        sketch(painter, t, rect, &track, color);
                    }
                }
                RulerKind::Parallel if in_hand => {
                    if let Some(track) = r.track(r.point(0)) {
                        sketch(painter, t, rect, &track, faint);
                    }
                    line(painter, places.clone(), color);
                }
                RulerKind::Parallel => {}
                RulerKind::Vanishing => {
                    if in_hand {
                        for step in 0..12 {
                            let way = Vec2::angled(step as f32 * std::f32::consts::PI / 12.0);
                            sketch(painter, t, rect, &Track::Line { through: r.point(0), way }, faint);
                        }
                    }
                    for way in [vec2(6.0, 6.0), vec2(6.0, -6.0)] {
                        line(painter, vec![places[0] - way, places[0] + way], color);
                    }
                }
                RulerKind::Oval => {
                    let points = r.outline(128).into_iter().map(|p| t.doc_to_screen(p)).collect();
                    line(painter, points, color);
                }
            }
            if in_hand {
                for p in places {
                    dot(painter, p, if foremost { 4.0 } else { 3.0 }, if foremost { Color32::WHITE } else { COLOR });
                }
            }
        }
        if in_hand {
            return Some(match held {
                Some((_, Some(_))) => CursorIcon::Move,
                Some((_, None)) => CursorIcon::Grab,
                None => CursorIcon::Crosshair,
            });
        }
        // The ways a stroke could go from here, or the way it is going.
        if self.ui.rulers_hold
            && matches!(tool, Tool::Brush | Tool::Eraser | Tool::Line | Tool::Pencil | Tool::PixelEraser | Tool::PixelLine)
        {
            let tracks = match &self.drag {
                Drag::None => pointer.map(|pos| rulers::ways(&d.state.rulers, t.screen_to_doc(pos), REACH / t.zoom)).unwrap_or_default(),
                Drag::Stroke(s) if s.view == v.id => s.ruled.as_ref().map(|r| r.tracks().to_vec()).unwrap_or_default(),
                Drag::Pixel(p) if p.view == v.id => p.ruled.as_ref().map(|r| r.tracks().to_vec()).unwrap_or_default(),
                _ => Vec::new(),
            };
            for track in &tracks {
                sketch(painter, t, rect, track, COLOR.gamma_multiply(0.45));
            }
        }
        None
    }
}
