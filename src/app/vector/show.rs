//! What the vector tools show on a canvas over the image: frames, nodes,
//! control points, guides, and the ends of gradients.

use super::super::canvas::Drag;
use super::super::transform::resize_icon;
use super::*;

fn square(painter: &egui::Painter, at: Pos2, half: f32, fill: Color32) {
    let rect = Rect::from_center_size(at, Vec2::splat(half * 2.0));
    painter.rect_filled(rect.expand(1.0), 0.0, Color32::from_black_alpha(190));
    painter.rect_filled(rect, 0.0, fill);
}

pub(in crate::app) fn dot(painter: &egui::Painter, at: Pos2, radius: f32, fill: Color32) {
    painter.circle_filled(at, radius + 1.0, Color32::from_black_alpha(190));
    painter.circle_filled(at, radius, fill);
}

/// A line that shows on anything: light on a dark edge.
pub(in crate::app) fn line(painter: &egui::Painter, points: Vec<Pos2>, closed: bool, color: Color32) {
    for (width, color) in [(3.0, Color32::from_black_alpha(110)), (1.0, color)] {
        let stroke = egui::Stroke::new(width, color);
        painter.add(if closed { egui::Shape::closed_line(points.clone(), stroke) } else { egui::Shape::line(points.clone(), stroke) });
    }
}

/// Draw an object's lines as they lie on the image.
pub(in crate::app) fn outline(painter: &egui::Painter, t: &ViewTransform, vector: &Vector, object: &Object, color: Color32) {
    for (points, closed) in vector.lines(object) {
        line(painter, points.iter().map(|q| t.doc_to_screen(*q)).collect(), closed, color);
    }
}

/// Show the paths that are not painted, having neither fill nor outline,
/// on a canvas: as dashed lines, to be found and worked on.
pub(in crate::app) fn guides(painter: &egui::Painter, t: &ViewTransform, d: &Document) {
    for (index, layer) in d.state.layers.iter().enumerate() {
        let Some(vector) = layer.vector.as_ref().filter(|_| d.state.shown(index)) else { continue };
        for object in &vector.objects {
            if object.path().is_none() || object.style.fill.is_some() || object.style.stroke().is_some() {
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
pub(in crate::app) fn path_marks(painter: &egui::Painter, t: &ViewTransform, vector: &Vector, text: &Object) {
    let Some((host, ..)) = vector.host(text) else { return };
    outline(painter, t, vector, host, ACCENT);
    if let Some((rail, matrix, offset)) = vector.rail(text)
        && let Some((at, _)) = rail.at(offset)
    {
        dot(painter, t.doc_to_screen(matrix.apply(at)), 3.5, Color32::WHITE);
    }
}

/// The box an outline's width is set in.
impl App {
    /// Draw what the vector tools have in hand on a canvas showing `doc`:
    /// the picked shape's frame or its nodes, and the path the pen is on.
    /// Gives the cursor for where the pointer is, if a vector tool is in use.
    pub(in crate::app) fn vector_overlay(
        &self,
        painter: &egui::Painter,
        t: &ViewTransform,
        doc: DocId,
        pointer: Option<Pos2>,
    ) -> Option<CursorIcon> {
        let tool = self.tools.tool;
        let d = &self.docs[self.doc_index(doc)?].doc;
        if self.washes(d) {
            guides(painter, t, d);
            return Some(self.wash_overlay(painter, t, d, pointer));
        }
        if !tool.is_vector() {
            return None;
        }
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
                let picks = self.picks();
                if picks.len() > 1
                    && let Some((_, v, _)) = picked
                {
                    // Which they are: a frame round all does not say.
                    for o in picks.iter().filter_map(|id| v.get(*id)) {
                        outline(painter, t, v, o, ACCENT.gamma_multiply(0.8));
                    }
                }
                if let Drag::Vector(g) = &self.drag
                    && g.doc == doc
                    && g.moved
                    && matches!(g.grip, Grip::Around { .. })
                {
                    let corners = [g.from, vec2(g.at.x, g.from.y), g.at, vec2(g.from.x, g.at.y)];
                    line(painter, corners.map(|c| t.doc_to_screen(c)).to_vec(), true, Color32::WHITE);
                }
                if let Some((_, v, o)) = picked
                    && let Some(frame) = v.frame_of(&picks)
                {
                    line(painter, frame.corners().map(|c| t.doc_to_screen(c)).to_vec(), true, ACCENT);
                    let (top, knob) = knob(&frame, t);
                    line(painter, vec![top, knob], false, ACCENT);
                    dot(painter, knob, 4.0, Color32::WHITE);
                    for [u, v] in HANDLES {
                        square(painter, t.doc_to_screen(frame.point(u, v)), 3.5, Color32::WHITE);
                    }
                    if let Some(tip) = tail_tip(o, &picks, t) {
                        dot(painter, tip, 5.0, ACCENT);
                    }
                    let held = match &self.drag {
                        Drag::Vector(g) if g.doc == doc => Some(g.grip),
                        _ => None,
                    };
                    icon = match held.or_else(|| pointer.and_then(|pos| tail_at(o, &picks, t, pos).or_else(|| grip_at(&frame, t, pos)))) {
                        Some(Grip::Turn) => Some(CursorIcon::Alias),
                        Some(Grip::Tail) => Some(CursorIcon::Grab),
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
            Tool::Divide => {
                if let Drag::Vector(g) = &self.drag
                    && g.doc == doc
                    && g.moved
                {
                    // Both edges of the gap.
                    let by = one_way(g.at - g.from, painter.ctx().input(|i| i.modifiers.shift));
                    let side = vec2(-by.y, by.x).normalized() * self.tools.vector.gap * 0.5;
                    for off in [side, -side] {
                        line(painter, [g.from + off, g.from + by + off].map(|p| t.doc_to_screen(p)).to_vec(), false, ACCENT);
                    }
                }
                Some(CursorIcon::Crosshair)
            }
            _ => Some(CursorIcon::Crosshair),
        }
    }
}
