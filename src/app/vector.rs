//! The tools of the toolbox's Vector tab: picking shapes to move, scale
//! and turn them, reshaping paths node by node, and drawing new paths,
//! boxes and ovals. (Text that stays text is a shape too: the text tool
//! writes it, these tools arrange it.)
//!
//! A shape being dragged is worked out afresh each frame from how the
//! layer stood when the pointer went down, so nothing drifts and giving
//! the drag up leaves no trace. A drag is one undo step, begun when the
//! pointer first really moves; a path drawn with the pen is one step
//! however many nodes it has.

use super::canvas::Drag;
use super::transform::resize_icon;
use super::{App, ViewId};
use crate::color::Rgba;
use crate::document::{DocId, Document};
use crate::tools::{OUTLINE_WIDTHS, Tool, constrain_shape};
use crate::vector::{Affine, Along, Frame, HANDLES, Kind, Node, Object, Path, Side, Vector, numbers};
use crate::view::ViewTransform;
use eframe::egui::{self, Color32, CursorIcon, Key, Modifiers, PointerButton, Pos2, Rect, RichText, Sense, Vec2, vec2};
use std::sync::Arc;

/// How near the pointer must come to a node or a handle to take hold of
/// it, in screen points.
const REACH: f32 = 7.0;
/// How far the knob that turns a shape stands off its frame.
const KNOB: f32 = 24.0;
/// The colour of frames, nodes and control points.
pub(super) const ACCENT: Color32 = Color32::from_rgb(64, 156, 255);

/// The shape the vector tools are working on, and the node of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Picked {
    pub doc: DocId,
    pub layer: u64,
    pub object: u64,
    pub node: Option<usize>,
}

/// A path the pen is in the middle of drawing.
pub struct PenPath {
    pub doc: DocId,
    layer: u64,
    object: u64,
    /// The document's revision as the pen left it: anything else changing
    /// the image shows as a different one.
    revision: u64,
}

impl PenPath {
    /// Nothing but the pen has changed the image since the path was begun.
    fn is_live(&self, d: &Document) -> bool {
        d.revision() == self.revision && d.vector_of(self.layer).is_some_and(|v| v.get(self.object).is_some())
    }
}

/// What of a shape the pointer has hold of.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Grip {
    /// The shape itself, to move it.
    Move,
    /// One of the eight handles of its frame.
    Scale(usize),
    /// The knob that turns it.
    Turn,
    Node(usize),
    /// A control point of a node.
    Handle(usize, Side),
    /// A new box or oval being dragged out.
    Shape(Tool),
    /// The node the pen has just put down: dragging pulls its control
    /// points out.
    Pen,
}

pub struct VectorDrag {
    pub view: ViewId,
    pub doc: DocId,
    pub button: PointerButton,
    layer: u64,
    object: u64,
    grip: Grip,
    /// Where on the image the pointer went down, and where it is now.
    from: Vec2,
    at: Vec2,
    /// The layer's shapes as they were when it went down.
    before: Arc<Vector>,
    /// The undo step the drag makes has been begun.
    stepped: bool,
    /// The pointer has gone far enough to be dragging.
    moved: bool,
}

impl VectorDrag {
    /// The pointer has moved to a place on the image.
    pub fn pointer(&mut self, at: Vec2, zoom: f32) {
        self.at = at;
        // A hand that only trembles is clicking, not dragging.
        self.moved |= (at - self.from).length() * zoom > 3.0;
    }
}

/// What the buttons of the option bar ask for.
#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Raise,
    Lower,
    Duplicate,
    Delete,
    /// Take the picked text up with the text tool.
    EditText,
    /// Set a text that runs along a path in straight lines again.
    OffPath,
    ToggleSmooth,
    DeleteNode,
    ToggleClosed,
    /// Run the picked path the other way.
    Reverse,
    /// Make a shape of each line of the picked one.
    TakeApart,
}

/// The picked shape, if it is in this image and still there.
fn picked_object(picked: Option<Picked>, d: &Document) -> Option<(Picked, &Vector, &Object)> {
    let p = picked.filter(|p| p.doc == d.id)?;
    let vector: &Vector = d.vector_of(p.layer)?;
    Some((p, vector, vector.get(p.object)?))
}

/// The shape at a point of the image: one on the active layer if there is
/// one there, else on the topmost layer that has one. Gives the layer's
/// place in the stack and the shape.
pub(super) fn shape_at(d: &Document, at: Vec2, slack: f32) -> Option<(usize, u64)> {
    on_shown_shapes(d, |vector| vector.hit(at, slack))
}

/// The path whose line runs by a point of the image, and how far along it
/// that is: looked for as `shape_at` looks.
pub(super) fn path_at(d: &Document, at: Vec2, slack: f32) -> Option<(usize, Along)> {
    on_shown_shapes(d, |vector| vector.path_near(at, slack).map(|(path, offset)| Along { path, offset }))
}

/// Look for something on the layers of shapes that show: on the active
/// one first, then from the top down.
fn on_shown_shapes<T>(d: &Document, find: impl Fn(&Vector) -> Option<T>) -> Option<(usize, T)> {
    let layers = &d.state.layers;
    let on = |index: usize| {
        let vector = layers[index].vector.as_ref()?;
        if !d.state.shown(index) {
            return None;
        }
        Some((index, find(vector)?))
    };
    on(d.state.active.min(layers.len() - 1)).or_else(|| (0..layers.len()).rev().find_map(on))
}

/// Make the layer a shape is on the one that is worked on.
pub(super) fn activate(d: &mut Document, index: usize) {
    if d.state.active != index || d.edit_mask {
        d.cancel_stroke();
        d.state.active = index;
        d.edit_mask = false;
    }
}

/// The layer new shapes go on: the active one if it is a layer of shapes,
/// else a new one, made as part of the step already begun.
fn shape_layer(d: &mut Document) -> u64 {
    if d.active_vector().is_some() { d.active_layer().id } else { d.add_vector_layer_in_step("Shapes") }
}

/// Where the knob that turns a shape is on the screen, and the middle of
/// the frame's top side that it stands off.
fn knob(frame: &Frame, t: &ViewTransform) -> (Pos2, Pos2) {
    let top = t.doc_to_screen(frame.point(0.5, 0.0));
    let away = top - t.doc_to_screen(frame.centre());
    let dir = if away.length() > 0.5 { away.normalized() } else { vec2(0.0, -1.0) };
    (top, top + dir * KNOB)
}

/// The part of a picked shape's frame at a place on the screen.
fn grip_at(frame: &Frame, t: &ViewTransform, pos: Pos2) -> Option<Grip> {
    if (knob(frame, t).1 - pos).length() <= REACH {
        return Some(Grip::Turn);
    }
    // Corners come before sides: on a small frame they crowd together.
    (0..8).find(|&i| (t.doc_to_screen(frame.point(HANDLES[i][0], HANDLES[i][1])) - pos).length() <= REACH).map(Grip::Scale)
}

/// What of a picked path is at a place on the screen.
enum NodeHit {
    Handle(usize, Side),
    Node(usize),
    /// On the line: which curve, and how far along it.
    Line(usize, f32),
}

fn node_at(object: &Object, picked: Option<usize>, t: &ViewTransform, pos: Pos2) -> Option<NodeHit> {
    let path = object.path()?;
    let on_screen = |own: Vec2| t.doc_to_screen(object.matrix.apply(own));
    let near = |own: Vec2| (on_screen(own) - pos).length() <= REACH;
    // The control points of the picked node lie over everything else.
    if let Some(i) = picked
        && let Some(node) = path.nodes.get(i)
    {
        for side in [Side::After, Side::Before] {
            let handle = node.handle(side);
            if handle != Vec2::ZERO && near(node.pos() + handle) {
                return Some(NodeHit::Handle(i, side));
            }
        }
    }
    // The nearest node within reach.
    let far = |node: &Node| (on_screen(node.pos()) - pos).length();
    if let Some((i, node)) = path.nodes.iter().enumerate().min_by(|a, b| far(a.1).total_cmp(&far(b.1)))
        && far(node) <= REACH
    {
        return Some(NodeHit::Node(i));
    }
    let own = object.matrix.inverse()?.apply(t.screen_to_doc(pos));
    let (segment, along, _) = path.nearest(own)?;
    let c = path.curve(segment);
    let u = 1.0 - along;
    let on_line = c[0] * (u * u * u) + c[1] * (3.0 * u * u * along) + c[2] * (3.0 * u * along * along) + c[3] * (along * along * along);
    near(on_line).then_some(NodeHit::Line(segment, along))
}

fn square(painter: &egui::Painter, at: Pos2, half: f32, fill: Color32) {
    let rect = Rect::from_center_size(at, Vec2::splat(half * 2.0));
    painter.rect_filled(rect.expand(1.0), 0.0, Color32::from_black_alpha(190));
    painter.rect_filled(rect, 0.0, fill);
}

pub(super) fn dot(painter: &egui::Painter, at: Pos2, radius: f32, fill: Color32) {
    painter.circle_filled(at, radius + 1.0, Color32::from_black_alpha(190));
    painter.circle_filled(at, radius, fill);
}

/// A line that shows on anything: light on a dark edge.
pub(super) fn line(painter: &egui::Painter, points: Vec<Pos2>, closed: bool, color: Color32) {
    for (width, color) in [(3.0, Color32::from_black_alpha(110)), (1.0, color)] {
        let stroke = egui::Stroke::new(width, color);
        painter.add(if closed { egui::Shape::closed_line(points.clone(), stroke) } else { egui::Shape::line(points.clone(), stroke) });
    }
}

/// Draw an object's lines as they lie on the image.
pub(super) fn outline(painter: &egui::Painter, t: &ViewTransform, vector: &Vector, object: &Object, color: Color32) {
    for (points, closed) in vector.lines(object) {
        line(painter, points.iter().map(|q| t.doc_to_screen(*q)).collect(), closed, color);
    }
}

/// Show the paths that are not painted, having neither fill nor outline,
/// on a canvas: as dashed lines, to be found and worked on.
pub(super) fn guides(painter: &egui::Painter, t: &ViewTransform, d: &Document) {
    for (index, layer) in d.state.layers.iter().enumerate() {
        let Some(vector) = layer.vector.as_ref().filter(|_| d.state.shown(index)) else { continue };
        for object in &vector.objects {
            if object.path().is_none() || object.style.fill().is_some() || object.style.stroke().is_some() {
                continue;
            }
            for (points, closed) in vector.lines(object) {
                let mut points: Vec<Pos2> = points.iter().map(|q| t.doc_to_screen(*q)).collect();
                points.extend(points.first().copied().filter(|_| closed));
                for (width, color) in [(3.0, Color32::from_black_alpha(60)), (1.0, ACCENT.gamma_multiply(0.85))] {
                    painter.extend(egui::Shape::dashed_line(&points, egui::Stroke::new(width, color), 5.0, 4.0));
                }
            }
        }
    }
}

/// Mark a text that runs along a path: the path, and the place on it the
/// text is set from.
pub(super) fn path_marks(painter: &egui::Painter, t: &ViewTransform, vector: &Vector, text: &Object) {
    let Some((host, ..)) = vector.host(text) else { return };
    outline(painter, t, vector, host, ACCENT);
    if let Some((rail, matrix, offset)) = vector.rail(text)
        && let Some((at, _)) = rail.at(offset)
    {
        dot(painter, t.doc_to_screen(matrix.apply(at)), 3.5, Color32::WHITE);
    }
}

/// The box an outline's width is set in.
fn width_box(value: &mut f32) -> egui::DragValue<'_> {
    egui::DragValue::new(value).range(OUTLINE_WIDTHS).speed(0.1).max_decimals(1).suffix(" px")
}

impl App {
    /// Twice a frame, before anything reads the image: the pick is of a
    /// shape on the active layer, and the pen's path belongs to the pen
    /// and to the image as the pen left it.
    pub(super) fn vector_guard(&mut self) {
        if let Some(p) = self.picked {
            let object = self
                .docs
                .iter()
                .map(|e| &e.doc)
                .find(|d| d.id == p.doc)
                .filter(|d| d.active_layer().id == p.layer)
                .and_then(|d| d.vector_of(p.layer)?.get(p.object));
            match object {
                None => self.picked = None,
                Some(o) if p.node.is_some_and(|i| o.path().is_none_or(|path| i >= path.nodes.len())) => {
                    self.picked = Some(Picked { node: None, ..p });
                }
                Some(_) => {}
            }
        }
        if let Some(pen) = &self.pen {
            let live = self.docs.iter().map(|e| &e.doc).find(|d| d.id == pen.doc).is_some_and(|d| pen.is_live(d));
            if !live {
                // The image changed under it, or is gone.
                self.pen = None;
                if matches!(&self.drag, Drag::Vector(g) if g.grip == Grip::Pen) {
                    self.drag = Drag::None;
                }
            } else if self.tools.tool != Tool::Pen {
                self.pen_finish();
            }
        }
    }

    /// Whether shapes can be drawn on the active image as it stands: say
    /// so if they would not show.
    fn can_draw_shapes(&mut self, di: usize) -> bool {
        let d = &self.docs[di].doc;
        if d.active_vector().is_some() && !d.target_shown() {
            self.notify("The active layer is hidden. Show it or pick another layer to work on.");
            return false;
        }
        true
    }

    /// A press with one of the vector tools on a canvas.
    pub(super) fn vector_press(&mut self, view: ViewId, di: usize, t: &ViewTransform, pos: Pos2, button: PointerButton, double: bool) {
        let tool = self.tools.tool;
        let at = t.screen_to_doc(pos);
        let doc = self.docs[di].doc.id;
        let hold = |layer: u64, object: u64, grip: Grip, before: Arc<Vector>, stepped: bool| {
            Drag::Vector(Box::new(VectorDrag { view, doc, button, layer, object, grip, from: at, at, before, stepped, moved: false }))
        };
        match tool {
            Tool::ShapeBox | Tool::ShapeOval => {
                if self.can_draw_shapes(di) {
                    self.drag = hold(0, 0, Grip::Shape(tool), Arc::default(), false);
                }
            }
            Tool::Pen => {
                if self.pen.as_ref().is_some_and(|pen| pen.doc != doc) {
                    self.pen_finish();
                }
                let Some((layer, object)) = self.pen.as_ref().map(|pen| (pen.layer, pen.object)) else {
                    // The first node of a new path.
                    if !self.can_draw_shapes(di) {
                        return;
                    }
                    let style = self.tools.vector.style(self.tools.fg, self.tools.bg);
                    let d = &mut self.docs[di].doc;
                    d.checkpoint("Draw path");
                    let layer = shape_layer(d);
                    let mut vector = d.vector_of(layer).map(|v| (**v).clone()).unwrap_or_default();
                    let object = vector.add(Kind::Path(Path { nodes: vec![Node::corner(at)], closed: false }), style, Affine::IDENTITY);
                    let before = Arc::new(vector.clone());
                    d.set_vector(layer, vector);
                    self.pen = Some(PenPath { doc, layer, object, revision: d.revision() });
                    self.picked = Some(Picked { doc, layer, object, node: Some(0) });
                    self.drag = hold(layer, object, Grip::Pen, before, true);
                    return;
                };
                let d = &mut self.docs[di].doc;
                let Some(mut vector) = d.vector_of(layer).map(|v| (**v).clone()) else { return };
                let Some(o) = vector.get_mut(object) else { return };
                let matrix = o.matrix;
                let Some(path) = o.path_mut() else { return };
                let near = |node: &Node| (t.doc_to_screen(matrix.apply(node.pos())) - pos).length() <= REACH;
                let count = path.nodes.len();
                if count >= 2 && near(&path.nodes[0]) {
                    // Back at the start: the path is closed, and done.
                    path.closed = true;
                    d.set_vector(layer, vector);
                    return self.pen_finish();
                }
                if near(&path.nodes[count - 1]) {
                    // A second click on the node last put down ends the path.
                    if count >= 2 {
                        self.pen_finish();
                    }
                    return;
                }
                let own = matrix.inverse().map_or(at, |back| back.apply(at));
                path.nodes.push(Node::corner(own));
                let before = Arc::new(vector.clone());
                d.set_vector(layer, vector);
                self.picked = Some(Picked { doc, layer, object, node: Some(count) });
                self.drag = hold(layer, object, Grip::Pen, before, true);
            }
            Tool::Arrange => {
                let d = &self.docs[di].doc;
                // The handles of the picked shape's frame lie over other shapes.
                if let Some((p, v, o)) = picked_object(self.picked, d)
                    && let Some(grip) = v.frame(o).and_then(|frame| grip_at(&frame, t, pos))
                {
                    let before = d.vector_of(p.layer).cloned().unwrap_or_default();
                    self.drag = hold(p.layer, p.object, grip, before, false);
                    return;
                }
                match shape_at(d, at, 4.0 / t.zoom) {
                    Some((index, object)) => {
                        let layer = d.state.layers[index].id;
                        let before = d.state.layers[index].vector.clone().unwrap_or_default();
                        let text = before.get(object).is_some_and(|o| o.text().is_some());
                        activate(&mut self.docs[di].doc, index);
                        self.picked = Some(Picked { doc, layer, object, node: None });
                        if double && text {
                            // Twice on a text is to change what it says.
                            self.vector_ask(Ask::EditText);
                        } else {
                            self.drag = hold(layer, object, Grip::Move, before, false);
                        }
                    }
                    None => self.picked = None,
                }
            }
            Tool::Nodes => {
                let d = &self.docs[di].doc;
                if let Some((p, _, o)) = picked_object(self.picked, d)
                    && let Some(hit) = node_at(o, p.node, t, pos)
                {
                    let before = d.vector_of(p.layer).cloned().unwrap_or_default();
                    match hit {
                        NodeHit::Handle(i, side) => self.drag = hold(p.layer, p.object, Grip::Handle(i, side), before, false),
                        NodeHit::Node(i) if double => {
                            self.picked = Some(Picked { node: Some(i), ..p });
                            self.vector_ask(Ask::ToggleSmooth);
                        }
                        NodeHit::Node(i) => {
                            self.picked = Some(Picked { node: Some(i), ..p });
                            self.drag = hold(p.layer, p.object, Grip::Node(i), before, false);
                        }
                        NodeHit::Line(segment, along) if double => {
                            let mut added = None;
                            self.docs[di].doc.edit_vector(p.layer, "Add node", |v| {
                                added = v.get_mut(p.object).and_then(Object::path_mut).map(|path| path.insert(segment, along));
                            });
                            self.picked = Some(Picked { node: added, ..p });
                        }
                        // A click on the line keeps the path picked.
                        NodeHit::Line(..) => self.picked = Some(Picked { node: None, ..p }),
                    }
                    return;
                }
                match shape_at(d, at, 4.0 / t.zoom) {
                    Some((index, object)) => {
                        let layer = d.state.layers[index].id;
                        activate(&mut self.docs[di].doc, index);
                        self.picked = Some(Picked { doc, layer, object, node: None });
                    }
                    None => self.picked = None,
                }
            }
            _ => {}
        }
    }

    /// Bring the image up to date with a drag, as the keys held now have it.
    fn vector_apply(&mut self, g: &mut VectorDrag, di: usize, modifiers: Modifiers) {
        if !g.moved {
            return;
        }
        let style = self.tools.vector.style(self.tools.fg, self.tools.bg);
        let from_centre = self.tools.shape_from_center || modifiers.alt;
        let d = &mut self.docs[di].doc;
        if let Grip::Shape(tool) = g.grip
            && !g.stepped
        {
            d.checkpoint(tool.name());
            g.layer = shape_layer(d);
            g.before = d.vector_of(g.layer).cloned().unwrap_or_default();
            g.stepped = true;
        }
        let mut next = (*g.before).clone();
        let delta = g.at - g.from;
        // A text on a path goes along the path: how far along it would be.
        let slid = g.before.get(g.object).filter(|_| g.grip == Grip::Move).and_then(|o| {
            let (rail, matrix, offset) = g.before.rail(o)?;
            let back = matrix.inverse()?;
            Some(offset + rail.nearest(back.apply(g.at))?.0 - rail.nearest(back.apply(g.from))?.0)
        });
        let label = if let Grip::Shape(tool) = g.grip {
            let (a, b) = constrain_shape(Tool::Rectangle, g.from, g.at, modifiers.shift, from_centre);
            let path = if tool == Tool::ShapeOval { Path::ellipse(a, b) } else { Path::rect(a, b) };
            g.object = next.add(Kind::Path(path), style, Affine::IDENTITY);
            tool.name()
        } else {
            let Some(object) = next.get_mut(g.object) else { return };
            // The way the pointer has gone, in the shape's own coordinates.
            let own = object.matrix.inverse().map_or(delta, |back| back.apply_vector(delta));
            match g.grip {
                Grip::Move if slid.is_some() => {
                    if let Some(along) = object.text_mut().and_then(|text| text.along.as_mut()) {
                        along.offset = slid.unwrap_or(along.offset);
                    }
                    "Move text along path"
                }
                Grip::Move => {
                    // Shift keeps to the way it has gone further: across, or up and down.
                    let by = match modifiers.shift {
                        true if delta.x.abs() >= delta.y.abs() => vec2(delta.x, 0.0),
                        true => vec2(0.0, delta.y),
                        false => delta,
                    };
                    object.matrix = object.matrix.then(&Affine::translate(by));
                    "Move shape"
                }
                Grip::Scale(handle) => {
                    if let Some(frame) = object.frame() {
                        object.matrix = frame.pulled(handle, g.from, g.at, modifiers.shift, modifiers.alt);
                    }
                    "Scale shape"
                }
                Grip::Turn => {
                    if let Some(frame) = object.frame() {
                        let centre = frame.centre();
                        let mut angle = (g.at - centre).angle() - (g.from - centre).angle();
                        if modifiers.shift {
                            let step = std::f32::consts::PI / 12.0;
                            angle = (angle / step).round() * step;
                        }
                        object.matrix = object.matrix.then(&Affine::about(centre, Affine::rotate(angle)));
                    }
                    "Turn shape"
                }
                Grip::Node(i) => {
                    if let Some(node) = object.path_mut().and_then(|path| path.nodes.get_mut(i)) {
                        node.set_pos(node.pos() + own);
                    }
                    "Move node"
                }
                Grip::Handle(i, side) => {
                    if let Some(path) = object.path_mut()
                        && i < path.nodes.len()
                    {
                        // Alt moves the one side alone, which makes a corner of the node.
                        if modifiers.alt {
                            path.nodes[i].smooth = false;
                        }
                        let to = path.nodes[i].handle(side) + own;
                        path.set_handle(i, side, to, modifiers.shift);
                    }
                    "Bend path"
                }
                Grip::Pen => {
                    if let Some(node) = object.path_mut().and_then(|path| path.nodes.last_mut()) {
                        *node = Node::smooth(node.pos(), own);
                    }
                    "Draw path"
                }
                Grip::Shape(tool) => tool.name(),
            }
        };
        if !g.stepped {
            d.checkpoint(label);
            g.stepped = true;
        }
        if d.vector_of(g.layer).is_none_or(|now| **now != next) {
            d.set_vector(g.layer, next);
        }
    }

    /// Each frame of a drag: the keys held may have changed what it means.
    pub(super) fn vector_frame(&mut self, di: usize, modifiers: Modifiers) {
        let Drag::Vector(mut g) = std::mem::replace(&mut self.drag, Drag::None) else { return };
        self.vector_apply(&mut g, di, modifiers);
        self.drag = Drag::Vector(g);
    }

    pub(super) fn vector_release(&mut self, mut g: VectorDrag, di: usize, modifiers: Modifiers) {
        self.vector_apply(&mut g, di, modifiers);
        let Grip::Shape(_) = g.grip else { return };
        if !g.stepped {
            return self.notify("Drag to draw the shape.");
        }
        let d = &mut self.docs[di].doc;
        let size = (g.at - g.from).abs();
        if size.x < 0.5 && size.y < 0.5 {
            // Dragged out and back to nothing.
            return d.revert_checkpoint();
        }
        self.picked = Some(Picked { doc: g.doc, layer: g.layer, object: g.object, node: None });
        let color = self.tools.fg;
        self.tools.remember_color(color);
    }

    /// The drag was given up: the shapes are as they were when it began.
    pub(super) fn vector_drag_cancel(&mut self, g: VectorDrag) {
        let Some(di) = self.doc_index(g.doc) else { return };
        let d = &mut self.docs[di].doc;
        if g.grip == Grip::Pen {
            // The node stays, without the control points pulled out of it;
            // the path is the pen's to give up.
            if d.vector_of(g.layer).is_some_and(|now| *now != g.before) {
                d.set_vector(g.layer, (*g.before).clone());
            }
        } else if g.stepped {
            d.revert_checkpoint();
        }
    }

    // ------------------------------------------------------------ the pen

    /// Take the pen's path away from it, whatever is to become of it.
    fn pen_end(&mut self) -> Option<(PenPath, usize)> {
        let pen = self.pen.take()?;
        if matches!(&self.drag, Drag::Vector(g) if g.grip == Grip::Pen) {
            self.drag = Drag::None;
        }
        let di = self.doc_index(pen.doc)?;
        pen.is_live(&self.docs[di].doc).then_some((pen, di))
    }

    /// How many nodes the pen has put down.
    fn pen_nodes(&self) -> usize {
        let Some(pen) = &self.pen else { return 0 };
        let doc = self.docs.iter().map(|e| &e.doc).find(|d| d.id == pen.doc);
        doc.and_then(|d| d.vector_of(pen.layer)?.get(pen.object)?.path()).map_or(0, |path| path.nodes.len())
    }

    /// The path is done. One of a single node is nothing, and goes.
    pub(super) fn pen_finish(&mut self) {
        let nodes = self.pen_nodes();
        let Some((pen, di)) = self.pen_end() else { return };
        if nodes < 2 {
            self.docs[di].doc.revert_checkpoint();
            self.picked = None;
            return;
        }
        self.picked = Some(Picked { doc: pen.doc, layer: pen.layer, object: pen.object, node: None });
        let color = self.tools.fg;
        self.tools.remember_color(color);
    }

    /// Give the path up: the image is as it was before it was begun.
    pub(super) fn pen_cancel(&mut self) {
        if let Some((_, di)) = self.pen_end() {
            self.docs[di].doc.revert_checkpoint();
            self.picked = None;
        }
    }

    /// Take back the node last put down, and the path with it if that
    /// was its only one.
    pub(super) fn pen_back(&mut self) {
        if self.pen_nodes() < 2 {
            return self.pen_cancel();
        }
        if matches!(&self.drag, Drag::Vector(g) if g.grip == Grip::Pen) {
            self.drag = Drag::None;
        }
        let Some(pen) = &self.pen else { return };
        let (layer, object) = (pen.layer, pen.object);
        let Some(di) = self.doc_index(pen.doc) else { return };
        let d = &mut self.docs[di].doc;
        let Some(mut vector) = d.vector_of(layer).map(|v| (**v).clone()) else { return };
        let Some(path) = vector.get_mut(object).and_then(Object::path_mut) else { return };
        path.nodes.pop();
        let last = path.nodes.len() - 1;
        d.set_vector(layer, vector);
        if let Some(p) = self.picked.as_mut() {
            p.node = Some(last);
        }
    }

    // --------------------------------------------------------------- keys

    /// Keys the vector tools take for themselves while nothing is typed.
    pub(super) fn vector_keys(&mut self, ctx: &egui::Context) {
        if self.pen.is_some() {
            let (finish, back) =
                ctx.input_mut(|i| (i.consume_key(Modifiers::NONE, Key::Enter), i.consume_key(Modifiers::NONE, Key::Backspace)));
            if finish {
                self.pen_finish();
            } else if back {
                self.pen_back();
            }
            return;
        }
        let tool = self.tools.tool;
        let Some(p) = self.picked.filter(|_| matches!(tool, Tool::Arrange | Tool::Nodes) && !self.popup_open) else { return };
        // The arrow keys nudge by a pixel, or by ten with Shift.
        let mut by = Vec2::ZERO;
        ctx.input_mut(|i| {
            let steps = [
                (Key::ArrowLeft, vec2(-1.0, 0.0)),
                (Key::ArrowRight, vec2(1.0, 0.0)),
                (Key::ArrowUp, vec2(0.0, -1.0)),
                (Key::ArrowDown, vec2(0.0, 1.0)),
            ];
            for (key, step) in steps {
                if i.consume_key(Modifiers::SHIFT, key) {
                    by += step * 10.0;
                } else if i.consume_key(Modifiers::NONE, key) {
                    by += step;
                }
            }
        });
        if by == Vec2::ZERO {
            return;
        }
        let Some(di) = self.doc_index(p.doc) else { return };
        let node = p.node.filter(|_| tool == Tool::Nodes);
        let label = if node.is_some() { "Move node" } else { "Move shape" };
        let key = 0x6e75_6467_0000_0000 ^ (p.object << 8) ^ node.map_or(0, |i| i as u64 + 1);
        self.docs[di].doc.edit_vector_coalesced(p.layer, label, key, |v| {
            let Some(o) = v.get_mut(p.object) else { return };
            match node {
                Some(i) => {
                    let own = o.matrix.inverse().map_or(by, |back| back.apply_vector(by));
                    if let Some(node) = o.path_mut().and_then(|path| path.nodes.get_mut(i)) {
                        node.set_pos(node.pos() + own);
                    }
                }
                // A text on a path goes along it; anything else, where the keys say.
                None => match o.text_mut().and_then(|text| text.along.as_mut()) {
                    Some(along) => along.offset += by.x + by.y,
                    None => o.matrix = o.matrix.then(&Affine::translate(by)),
                },
            }
        });
    }

    /// Del: take the last node back from the pen, or the picked node off
    /// its path, or the picked shape off its layer. False if there is
    /// nothing of the kind to take.
    pub(super) fn vector_delete(&mut self) -> bool {
        if self.pen.is_some() {
            self.pen_back();
            return true;
        }
        let tool = self.tools.tool;
        if !matches!(tool, Tool::Arrange | Tool::Nodes) || self.picked.is_none() {
            return false;
        }
        let node = self.picked.and_then(|p| p.node).filter(|_| tool == Tool::Nodes);
        self.vector_ask(if node.is_some() { Ask::DeleteNode } else { Ask::Delete });
        true
    }

    /// Do one of the things the option bar's buttons ask of the picked shape.
    fn vector_ask(&mut self, ask: Ask) {
        let Some(p) = self.picked else { return };
        let Some(di) = self.doc_index(p.doc) else { return };
        let d = &mut self.docs[di].doc;
        let id = p.object;
        match ask {
            Ask::Raise | Ask::Lower => {
                let up = ask == Ask::Raise;
                d.edit_vector(p.layer, if up { "Raise shape" } else { "Lower shape" }, |v| {
                    v.reorder(id, up);
                });
            }
            Ask::TakeApart => {
                let mut top = None;
                d.edit_vector(p.layer, "Take apart", |v| top = v.take_apart(id));
                self.picked = top.map(|object| Picked { object, node: None, ..p });
            }
            Ask::Duplicate => {
                let mut copy = None;
                d.edit_vector(p.layer, "Duplicate shape", |v| {
                    copy = v.duplicate(id);
                    // A little aside, so that it can be seen to be there:
                    // further along its path, if it is a text on one.
                    let on_path = copy.and_then(|copy| v.get(copy)).is_some_and(|o| v.host(o).is_some());
                    if let Some(o) = copy.and_then(|copy| v.get_mut(copy)) {
                        o.matrix = o.matrix.then(&Affine::translate(vec2(12.0, 12.0)));
                        if let Some(along) = o.text_mut().and_then(|text| text.along.as_mut()).filter(|_| on_path) {
                            along.offset += 24.0;
                        }
                    }
                });
                if let Some(object) = copy {
                    self.picked = Some(Picked { object, node: None, ..p });
                }
            }
            Ask::Delete => {
                d.edit_vector(p.layer, "Delete shape", |v| {
                    v.remove(id);
                });
                self.picked = None;
            }
            Ask::EditText => {
                self.tools.tool = Tool::Text;
                self.text_edit(di, p.layer, id);
            }
            Ask::OffPath => {
                d.edit_vector(p.layer, "Take text off path", |v| {
                    // It is set down where it started on the path.
                    let start = v.get(id).and_then(|o| v.rail(o)).and_then(|(rail, matrix, offset)| Some(matrix.apply(rail.at(offset)?.0)));
                    if let Some(o) = v.get_mut(id) {
                        if let Some(start) = start {
                            o.matrix = o.matrix.then(&Affine::translate((start - o.matrix.apply(Vec2::ZERO)).round()));
                        }
                        if let Some(text) = o.text_mut() {
                            text.along = None;
                        }
                    }
                });
            }
            Ask::DeleteNode => {
                let Some(i) = p.node else { return };
                // A path of two nodes cannot lose one and be a path: it goes whole.
                let mut whole = false;
                d.edit_vector(p.layer, "Delete node", |v| {
                    whole = !v.get_mut(id).and_then(Object::path_mut).is_some_and(|path| path.remove(i));
                    if whole {
                        v.remove(id);
                    }
                });
                self.picked = (!whole).then_some(Picked { node: None, ..p });
            }
            Ask::ToggleSmooth => {
                let Some(i) = p.node else { return };
                let smooth = d.vector_of(p.layer).and_then(|v| v.get(id)?.path()?.nodes.get(i).map(|n| n.is_corner())).unwrap_or(false);
                d.edit_vector(p.layer, if smooth { "Smooth node" } else { "Corner node" }, |v| {
                    if let Some(path) = v.get_mut(id).and_then(Object::path_mut).filter(|path| i < path.nodes.len()) {
                        path.toggle_smooth(i);
                    }
                });
            }
            Ask::ToggleClosed => {
                let closed = d.vector_of(p.layer).and_then(|v| Some(v.get(id)?.path()?.closed)).unwrap_or(false);
                d.edit_vector(p.layer, if closed { "Open path" } else { "Close path" }, |v| {
                    if let Some(path) = v.get_mut(id).and_then(Object::path_mut) {
                        path.closed = !closed;
                    }
                });
            }
            Ask::Reverse => {
                d.edit_vector(p.layer, "Reverse path", |v| {
                    v.reverse(id);
                });
                // The nodes are numbered from the other end now.
                self.picked = Some(Picked { node: None, ..p });
            }
        }
    }

    // ---------------------------------------------------------- interface

    /// A little square of a colour, or of none.
    fn color_chip(&self, ui: &mut egui::Ui, color: Option<Rgba>, sense: Sense) -> egui::Response {
        let (rect, response) = ui.allocate_exact_size(Vec2::splat(16.0), sense);
        let painter = ui.painter();
        match color {
            Some(c) => {
                painter.rect_filled(rect, 2.0, self.on_screen(c));
            }
            None => {
                // Nothing there: a box with a stroke through it.
                painter.rect_filled(rect, 2.0, Color32::from_gray(60));
                painter.line_segment([rect.left_bottom(), rect.right_top()], egui::Stroke::new(1.5, Color32::from_rgb(220, 70, 70)));
            }
        }
        let edge = if response.hovered() && sense.senses_click() { Color32::WHITE } else { Color32::from_black_alpha(160) };
        painter.rect_stroke(rect, 2.0, egui::Stroke::new(1.0, edge), egui::StrokeKind::Inside);
        response
    }

    /// The vector tools' part of the option bar.
    pub(super) fn vector_options(&mut self, ui: &mut egui::Ui) {
        let tool = self.tools.tool;
        let (fg, bg) = (self.tools.fg, self.tools.bg);
        if tool.draws_shape() {
            // How the next shape will be painted.
            let was = self.tools.vector;
            let mut o = was;
            let style = o.style(fg, bg);
            ui.checkbox(&mut o.fill, "Fill").on_hover_text("Fill new shapes with the foreground colour");
            self.color_chip(ui, style.fill(), Sense::hover());
            ui.checkbox(&mut o.outline, "Outline").on_hover_text(
                "Draw a line round new shapes: in the foreground colour, or in the background colour if the shape is filled as well",
            );
            self.color_chip(ui, style.stroke(), Sense::hover());
            ui.add_enabled(style.stroke().is_some(), width_box(&mut o.width)).on_hover_text("How wide the outline is");
            // A shape is filled or outlined or both: taking one away leaves the other.
            if !o.fill && !o.outline {
                if was.fill {
                    o.outline = true;
                } else {
                    o.fill = true;
                }
            }
            self.tools.vector = o;
            ui.separator();
            if tool == Tool::Pen {
                let drawing = self.pen.is_some();
                let finish = ui.add_enabled(drawing, egui::Button::new("Finish")).on_hover_text("End the path here  (Enter)").clicked();
                let cancel = ui.add_enabled(drawing, egui::Button::new("Cancel")).on_hover_text("Give the path up  (Esc)").clicked();
                if finish {
                    self.pen_finish();
                } else if cancel {
                    self.pen_cancel();
                }
            } else {
                ui.checkbox(&mut self.tools.shape_from_center, "From centre")
                    .on_hover_text("Draw shapes outwards from where the drag began  (Alt)");
            }
            return;
        }

        // The shape that is picked, and what can be done with it.
        let picked = self.active_doc_index().and_then(|di| picked_object(self.picked, &self.docs[di].doc).map(|(p, v, o)| (di, p, v, o)));
        let Some((di, p, v, o)) = picked else {
            let hint = if tool == Tool::Nodes { "Click a path to work on its nodes" } else { "Click a shape to pick it" };
            ui.label(RichText::new(hint).weak());
            return;
        };
        let was = o.style;
        let text = o.text().map(|_| v.host(o).is_some());
        let path = o.path().map(|path| (path.closed, path.nodes.len()));
        let joined = matches!(o.kind, Kind::Joined(_));
        let node = p.node.and_then(|i| o.path()?.nodes.get(i).copied());
        let mut style = was;
        let mut ask = None;

        let mut fill = was.fill.is_some();
        ui.checkbox(&mut fill, "Fill");
        let chip = self.color_chip(ui, was.fill(), Sense::click());
        if chip.on_hover_text("Click to fill the shape with the foreground colour").clicked() {
            style.fill = Some(numbers(fg));
        } else if fill != was.fill.is_some() {
            style.fill = fill.then(|| numbers(fg));
        }
        let mut outline = was.stroke.is_some();
        ui.checkbox(&mut outline, "Outline");
        let chip = self.color_chip(ui, was.stroke.map(crate::vector::rgba), Sense::click());
        if chip.on_hover_text("Click to outline the shape in the foreground colour").clicked() {
            style.stroke = Some(numbers(fg));
        } else if outline != was.stroke.is_some() {
            style.stroke = outline.then(|| numbers(fg));
        }
        ui.add_enabled(style.stroke.is_some(), width_box(&mut style.width)).on_hover_text("How wide the outline is");
        if style.fill.is_none() && style.stroke.is_none() {
            if text.is_some() {
                // Letters are filled or outlined: taking the one away leaves
                // the other, in the colour they had.
                if was.fill.is_some() {
                    style.stroke = was.fill;
                } else {
                    style.fill = was.stroke;
                }
            } else {
                ui.label(RichText::new("not painted").weak()).on_hover_text(
                    "With neither, the path is not painted. It shows as a dashed line while these tools or the text tool are in use: \
                     a guide, or a line for text to run along.",
                );
            }
        }
        ui.separator();
        if ui.button("Raise").on_hover_text("Put the shape over the one above it").clicked() {
            ask = Some(Ask::Raise);
        }
        if ui.button("Lower").on_hover_text("Put the shape under the one below it").clicked() {
            ask = Some(Ask::Lower);
        }
        if ui.button("Duplicate").on_hover_text("Another of the same, a little aside").clicked() {
            ask = Some(Ask::Duplicate);
        }
        if ui.button("Delete").on_hover_text("Take the shape away  (Del)").clicked() {
            ask = Some(Ask::Delete);
        }
        if joined {
            ui.separator();
            let tip = "Make a shape of each of its lines, whose nodes can be worked on. Holes are filled then.";
            if ui.button("Take apart").on_hover_text(tip).clicked() {
                ask = Some(Ask::TakeApart);
            }
        }
        if let Some(on_path) = text {
            ui.separator();
            if ui.button("Edit text").on_hover_text("Change what the text says and how it is set  (double-click it)").clicked() {
                ask = Some(Ask::EditText);
            }
            if on_path && ui.button("Off the path").on_hover_text("Set the text in straight lines again").clicked() {
                ask = Some(Ask::OffPath);
            }
        }
        if tool == Tool::Nodes
            && let Some((closed, count)) = path
        {
            ui.separator();
            if let Some(node) = node {
                let plain = node.is_corner() && node.before == [0.0; 2] && node.after == [0.0; 2];
                let (text, tip) = if plain {
                    ("Make smooth", "Run the path through the node in a curve  (double-click the node)")
                } else {
                    ("Make corner", "Let the path turn a corner at the node  (double-click the node)")
                };
                if ui.button(text).on_hover_text(tip).clicked() {
                    ask = Some(Ask::ToggleSmooth);
                }
                if ui.button("Delete node").on_hover_text("Take the node off the path  (Del)").clicked() {
                    ask = Some(Ask::DeleteNode);
                }
            } else {
                ui.label(RichText::new(format!("{count} nodes")).weak());
            }
            let (text, tip) = if closed {
                ("Open path", "Take away the side that joins the last node to the first")
            } else {
                ("Close path", "Join the last node to the first")
            };
            if ui.button(text).on_hover_text(tip).clicked() {
                ask = Some(Ask::ToggleClosed);
            }
            if ui.button("Reverse").on_hover_text("Run the path the other way: text set along it changes sides").clicked() {
                ask = Some(Ask::Reverse);
            }
        }

        if style != was {
            // One step for a number dragged, another for each thing changed.
            let what =
                (style.fill != was.fill) as u64 | ((style.stroke != was.stroke) as u64) << 1 | ((style.width != was.width) as u64) << 2;
            let key = 0x7374_796c_0000_0000 ^ (p.object << 8) ^ what;
            self.docs[di].doc.edit_vector_coalesced(p.layer, "Shape style", key, |v| {
                if let Some(o) = v.get_mut(p.object) {
                    o.style = style;
                }
            });
        }
        if let Some(ask) = ask {
            self.vector_ask(ask);
        }
    }

    /// Draw what the vector tools have in hand on a canvas showing `doc`:
    /// the picked shape's frame or its nodes, and the path the pen is on.
    /// Gives the cursor for where the pointer is, if a vector tool is in use.
    pub(super) fn vector_overlay(
        &self,
        painter: &egui::Painter,
        t: &ViewTransform,
        doc: DocId,
        pointer: Option<Pos2>,
    ) -> Option<CursorIcon> {
        let tool = self.tools.tool;
        if !tool.is_vector() {
            return None;
        }
        let d = &self.docs[self.doc_index(doc)?].doc;
        guides(painter, t, d);
        let picked = picked_object(self.picked, d);
        let dragging = !self.drag.is_none();
        match tool {
            Tool::Arrange => {
                let mut icon = None;
                if let Some((_, v, o)) = picked
                    && v.host(o).is_some()
                {
                    // It has no frame: it goes where its path goes.
                    path_marks(painter, t, v, o);
                }
                if let Some((_, v, o)) = picked
                    && let Some(frame) = v.frame(o)
                {
                    line(painter, frame.corners().map(|c| t.doc_to_screen(c)).to_vec(), true, ACCENT);
                    let (top, knob) = knob(&frame, t);
                    line(painter, vec![top, knob], false, ACCENT);
                    dot(painter, knob, 4.0, Color32::WHITE);
                    for [u, v] in HANDLES {
                        square(painter, t.doc_to_screen(frame.point(u, v)), 3.5, Color32::WHITE);
                    }
                    let held = match &self.drag {
                        Drag::Vector(g) if g.doc == doc => Some(g.grip),
                        _ => None,
                    };
                    icon = match held.or_else(|| pointer.and_then(|pos| grip_at(&frame, t, pos))) {
                        Some(Grip::Turn) => Some(CursorIcon::Alias),
                        Some(Grip::Scale(i)) => {
                            let pull = t.doc_to_screen(frame.point(HANDLES[i][0], HANDLES[i][1])) - t.doc_to_screen(frame.centre());
                            Some(resize_icon(pull))
                        }
                        Some(Grip::Move) => Some(CursorIcon::Move),
                        _ => None,
                    };
                }
                if icon.is_none()
                    && !dragging
                    && let Some(pos) = pointer
                    && shape_at(d, t.screen_to_doc(pos), 4.0 / t.zoom).is_some()
                {
                    icon = Some(CursorIcon::Move);
                }
                icon.or(Some(CursorIcon::Default))
            }
            Tool::Nodes | Tool::Pen => {
                if let Some((p, v, o)) =
                    picked.filter(|(p, ..)| tool == Tool::Nodes || self.pen.as_ref().is_some_and(|pen| pen.object == p.object))
                    && let Some(path) = o.path()
                {
                    let on_screen = |own: Vec2| t.doc_to_screen(o.matrix.apply(own));
                    outline(painter, t, v, o, ACCENT);
                    // What a click would add: the curve from the last node to the pointer.
                    if tool == Tool::Pen
                        && !dragging
                        && let Some(pos) = pointer
                        && let Some(last) = path.nodes.last()
                    {
                        let (a, b, c) = (on_screen(last.pos()), on_screen(last.pos() + last.handle(Side::After)), pos);
                        let curve: Vec<Pos2> = (0..=24)
                            .map(|k| {
                                let s = k as f32 / 24.0;
                                let u = 1.0 - s;
                                (a.to_vec2() * (u * u * u) + b.to_vec2() * (3.0 * u * u * s) + c.to_vec2() * (3.0 * u * s * s + s * s * s))
                                    .to_pos2()
                            })
                            .collect();
                        painter.add(egui::Shape::line(curve, egui::Stroke::new(1.0, ACCENT.gamma_multiply(0.8))));
                    }
                    // The control points of the node in hand.
                    if let Some(node) = p.node.and_then(|i| path.nodes.get(i)) {
                        for side in [Side::Before, Side::After] {
                            let handle = node.handle(side);
                            if handle != Vec2::ZERO {
                                let (from, to) = (on_screen(node.pos()), on_screen(node.pos() + handle));
                                painter.line_segment([from, to], egui::Stroke::new(1.0, ACCENT));
                                dot(painter, to, 3.0, ACCENT);
                            }
                        }
                    }
                    for (i, node) in path.nodes.iter().enumerate() {
                        let fill = if p.node == Some(i) { ACCENT } else { Color32::WHITE };
                        let at = on_screen(node.pos());
                        if node.is_corner() { square(painter, at, 3.0, fill) } else { dot(painter, at, 3.5, fill) }
                    }
                }
                Some(if tool == Tool::Pen { CursorIcon::Crosshair } else { CursorIcon::Default })
            }
            _ => Some(CursorIcon::Crosshair),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vector::Style;
    use crate::view::View;

    /// A view that shows the image two screen points to the pixel, its
    /// top left corner at (100, 50) on the screen.
    fn view() -> ViewTransform {
        let mut view = View::new(1, 1, vec2(200.0, 100.0), 1);
        view.zoom = 2.0;
        view.transform(Rect::from_min_size(egui::pos2(100.0, 50.0), vec2(400.0, 200.0)))
    }

    fn shapes(d: &mut Document, style: Style, paths: &[Path]) -> u64 {
        d.add_vector_layer();
        let layer = d.active_layer().id;
        d.edit_vector(layer, "draw", |v| {
            for path in paths {
                v.add(Kind::Path(path.clone()), style, Affine::IDENTITY);
            }
        });
        layer
    }

    #[test]
    fn the_shape_under_the_pointer_is_the_active_layers_or_the_topmost() {
        let filled = Style::default();
        let mut d = Document::new(1, "t", 200, 100, Some(Rgba::WHITE));
        let low = shapes(&mut d, filled, &[Path::rect(vec2(10.0, 10.0), vec2(90.0, 90.0))]);
        let high =
            shapes(&mut d, filled, &[Path::rect(vec2(50.0, 10.0), vec2(150.0, 90.0)), Path::rect(vec2(120.0, 10.0), vec2(190.0, 90.0))]);
        let layer_of = |d: &Document, at: Vec2| shape_at(d, at, 1.0).map(|(index, object)| (d.state.layers[index].id, object));
        // Where both layers have something, the active one's is taken.
        assert_eq!(layer_of(&d, vec2(70.0, 50.0)), Some((high, 1)));
        d.state.active -= 1;
        assert_eq!(d.active_layer().id, low);
        assert_eq!(layer_of(&d, vec2(70.0, 50.0)), Some((low, 1)));
        // Elsewhere the topmost shape of the topmost layer; nothing where there is none.
        assert_eq!(layer_of(&d, vec2(130.0, 50.0)), Some((high, 2)));
        assert_eq!(layer_of(&d, vec2(100.0, 50.0)), Some((high, 1)));
        assert_eq!(layer_of(&d, vec2(100.0, 95.0)), None);
        // A hidden layer's shapes are not there to be picked.
        d.state.layers.iter_mut().find(|l| l.id == high).unwrap().visible = false;
        assert_eq!(layer_of(&d, vec2(130.0, 50.0)), None);
        assert_eq!(layer_of(&d, vec2(70.0, 50.0)), Some((low, 1)));
    }

    #[test]
    fn a_frames_handles_and_knob_are_found_on_the_screen() {
        let t = view();
        let object = Object {
            id: 1,
            matrix: Affine::IDENTITY,
            style: Style::default(),
            kind: Kind::Path(Path::rect(vec2(20.0, 20.0), vec2(80.0, 60.0))),
        };
        let frame = object.frame().unwrap();
        // The image's (20, 20) is at (140, 90) on the screen.
        assert_eq!(t.doc_to_screen(vec2(20.0, 20.0)), egui::pos2(140.0, 90.0));
        assert_eq!(grip_at(&frame, &t, egui::pos2(142.0, 88.0)), Some(Grip::Scale(0)));
        assert_eq!(grip_at(&frame, &t, egui::pos2(260.0, 170.0)), Some(Grip::Scale(2)));
        assert_eq!(grip_at(&frame, &t, egui::pos2(200.0, 93.0)), Some(Grip::Scale(4)));
        // The knob stands off the middle of the top side, away from the middle.
        assert_eq!(knob(&frame, &t), (egui::pos2(200.0, 90.0), egui::pos2(200.0, 90.0 - KNOB)));
        assert_eq!(grip_at(&frame, &t, egui::pos2(203.0, 68.0)), Some(Grip::Turn));
        assert_eq!(grip_at(&frame, &t, egui::pos2(200.0, 130.0)), None);
    }

    #[test]
    fn nodes_control_points_and_the_line_are_found_on_the_screen() {
        let t = view();
        let mut path = Path::rect(vec2(20.0, 20.0), vec2(80.0, 60.0));
        path.toggle_smooth(1);
        let object = Object { id: 1, matrix: Affine::translate(vec2(10.0, 0.0)), style: Style::default(), kind: Kind::Path(path) };
        let screen = |own: Vec2| t.doc_to_screen(object.matrix.apply(own));
        let node = object.path().unwrap().nodes[1];
        assert!(matches!(node_at(&object, None, &t, screen(node.pos()) + vec2(3.0, -3.0)), Some(NodeHit::Node(1))));
        // Control points count only on the node that is picked.
        let handle = screen(node.pos() + node.handle(Side::After));
        assert!(matches!(node_at(&object, Some(1), &t, handle), Some(NodeHit::Handle(1, Side::After))));
        assert!(!matches!(node_at(&object, Some(0), &t, handle), Some(NodeHit::Handle(..))));
        // Half way down the left side, which runs from the fourth node to the first.
        let Some(NodeHit::Line(segment, along)) = node_at(&object, None, &t, screen(vec2(20.0, 40.0)) + vec2(2.0, 0.0)) else {
            panic!("the side is not found")
        };
        assert_eq!(segment, 3);
        assert!((along - 0.5).abs() < 0.05, "{along}");
        assert!(node_at(&object, None, &t, screen(vec2(50.0, 40.0))).is_none());
    }
}
