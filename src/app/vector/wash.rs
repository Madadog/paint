//! The gradient tool on a layer of shapes: dragged over a shape, it paints
//! the shape with a gradient that belongs to it from then on; dragged by
//! one of its ends, a gradient that is there is laid differently.

use super::*;
use crate::gradient::Shape;
use crate::vector::{Paint, Style};

/// Whether a shape's gradient goes on its outline rather than inside it:
/// it has an outline and is not filled.
pub(super) fn on_line(style: &Style) -> bool {
    style.fill.is_none() && style.stroke.is_some()
}

/// The gradient or repeating picture a shape is painted with, if it is:
/// inside or, if that has none, on its outline.
pub(super) fn laid_paint(style: &Style) -> Option<(bool, &Paint)> {
    let laid = |p: &&Paint| !matches!(p, Paint::Flat(_));
    let inside = style.fill.as_ref().filter(laid).map(|p| (false, p));
    inside.or_else(|| style.stroke.as_ref().filter(laid).map(|p| (true, p)))
}

/// A shape whose repeating picture, if it has one, has its first piece
/// within the shape, where it can be taken hold of.
fn at_hand(object: &Object) -> Option<Object> {
    let (line, Paint::Pattern(pattern)) = laid_paint(&object.style)? else { return None };
    let frame = object.frame()?;
    let [x0, y0, x1, y1] = frame.own;
    let corner = pattern.map.apply(Vec2::ZERO);
    if (x0..=x1).contains(&corner.x) && (y0..=y1).contains(&corner.y) {
        return None;
    }
    let near = Some(Paint::Pattern(pattern.counted_from(frame.own_point(0.5, 0.5))));
    let mut moved = object.clone();
    *if line { &mut moved.style.stroke } else { &mut moved.style.fill } = near;
    Some(moved)
}

/// Where a shape's gradient or picture can be taken hold of, on the image.
fn ends_of(vector: &Vector, object: &Object) -> Option<(bool, Vec<Vec2>)> {
    let (line, paint) = laid_paint(&object.style)?;
    let matrix = vector.host(object).map_or(object.matrix, |(host, ..)| host.matrix);
    Some((line, paint.ends().iter().map(|p| matrix.apply(*p)).collect()))
}

impl App {
    /// The gradient tool has shapes to work on.
    pub(super) fn washes(&self, d: &Document) -> bool {
        self.tools.tool == Tool::Gradient && d.active_vector().is_some()
    }

    /// The gradient the tool is set to, from one place to another.
    fn new_wash(&self, from: Vec2, to: Vec2) -> Wash {
        let o = &self.tools.gradient;
        let mut stops = o.stops(self.tools.fg, self.tools.bg, self.ui.gradients.get(self.ui.gradient));
        stops.iter_mut().for_each(|s| s.colour.a *= o.opacity);
        Wash::new(o.shape, o.repeat, o.mix, &stops, from, to)
    }

    /// A press with the gradient tool on a layer of shapes.
    pub(in crate::app) fn wash_press(
        &mut self,
        view: ViewId,
        di: usize,
        t: &ViewTransform,
        pos: Pos2,
        button: PointerButton,
        modifiers: Modifiers,
    ) {
        let at = t.screen_to_doc(pos);
        let d = &self.docs[di].doc;
        let (doc, layer) = (d.id, d.active_layer().id);
        let mut before = d.vector_of(layer).cloned().unwrap_or_default();
        if let Some(near) = picked_object(self.picked, d).and_then(|(_, _, o)| at_hand(o))
            && let Some(o) = Arc::make_mut(&mut before).get_mut(near.id)
        {
            *o = near;
        }
        let hold = |object: u64, group: Vec<u64>, grip: Grip, wash: Option<Wash>| {
            let before = before.clone();
            let drag =
                VectorDrag { view, doc, button, layer, object, group, grip, from: at, at, before, stepped: false, moved: false, wash };
            Drag::Vector(Box::new(drag))
        };
        if let Some((p, v, o)) = picked_object(self.picked, d)
            && let Some((line, ends)) = ends_of(v, before.get(o.id).unwrap_or(o))
            // The end comes before the start: on a short one they crowd together.
            && let Some(end) = [1, 2, 0].into_iter().find(|i| ends.get(*i).is_some_and(|e| (t.doc_to_screen(*e) - pos).length() <= REACH))
        {
            self.drag = hold(p.object, vec![p.object], Grip::Pull { line, end }, None);
            return;
        }
        // The shape under the pointer, or those that are picked.
        let hit = before.hit(at, 4.0 / t.zoom);
        let mut group = self.picks();
        if let Some(hit) = hit.filter(|hit| !group.contains(hit)) {
            group = vec![hit];
            self.pick_all(doc, layer, group.clone());
        }
        let Some(first) = group.first().copied() else {
            return self.notify("This layer holds shapes: drag over one of them to paint it with a gradient.");
        };
        let line = modifiers.alt || before.get(first).is_some_and(|o| on_line(&o.style));
        self.drag = hold(first, group, Grip::Lay { line }, Some(self.new_wash(at, at)));
    }

    /// Bring the gradients up to date with a drag.
    pub(super) fn wash_apply(&mut self, g: &mut VectorDrag, di: usize, modifiers: Modifiers) {
        let mut next = (*g.before).clone();
        let (line, label) = match g.grip {
            Grip::Lay { line } => (line, "Gradient"),
            Grip::Pull { line, .. } => (line, "Move gradient"),
            _ => return,
        };
        if let Some(wash) = g.wash.as_mut() {
            let (from, to) = constrain_shape(Tool::Line, g.from, g.at, modifiers.shift, false);
            if (to - from).length() < 0.5 {
                return;
            }
            wash.lay(from, to);
        }
        for id in &g.group {
            let Some(object) = g.before.get(*id) else { continue };
            let matrix = g.before.host(object).map_or(object.matrix, |(host, ..)| host.matrix);
            let (Some(back), Some(now)) = (matrix.inverse(), next.get_mut(*id)) else { continue };
            let slot = if line { &mut now.style.stroke } else { &mut now.style.fill };
            match g.grip {
                Grip::Pull { end, .. } => {
                    if let Some((paint, was)) = slot.as_mut().and_then(|p| p.ends().get(end).copied().map(|was| (p, was))) {
                        // By as much as the pointer has gone, from where it was.
                        paint.pull(end, was + back.apply(g.at) - back.apply(g.from));
                    }
                }
                _ => {
                    if let Some(wash) = &g.wash {
                        *slot = Some(Paint::Wash(Wash { map: wash.map.then(&back), ..wash.clone() }));
                    }
                }
            }
        }
        let d = &mut self.docs[di].doc;
        if !g.stepped {
            d.checkpoint(label);
            g.stepped = true;
        }
        if d.vector_of(g.layer).is_none_or(|now| **now != next) {
            d.set_vector(g.layer, next);
        }
    }

    /// Paint the picked shapes with the gradient the tool is set to, each
    /// across its own frame.
    pub(super) fn wash_picked(&mut self, line: bool) {
        let (Some(p), ids) = (self.picked, self.picks()) else { return };
        let Some(di) = self.doc_index(p.doc) else { return };
        let wash = self.new_wash(Vec2::ZERO, vec2(1.0, 0.0));
        self.docs[di].doc.edit_vector(p.layer, "Gradient", |v| {
            for id in &ids {
                let Some(o) = v.get_mut(*id) else { continue };
                let Some(frame) = o.frame() else { continue };
                let mut wash = wash.clone();
                // Round ones set off from the middle, the others from the left.
                let [x0, y0, x1, y1] = frame.own;
                let (half, mid) = (vec2(x1 - x0, y1 - y0) * 0.5, frame.own_point(0.5, 0.5));
                let (half, middle) = (half.max(Vec2::splat(0.5)), !matches!(wash.shape, Shape::Linear));
                let start = if middle { mid } else { vec2(x0, mid.y) };
                wash.map = Affine([if middle { half.x } else { half.x * 2.0 }, 0.0, 0.0, half.y, start.x, start.y]);
                let slot = if line { &mut o.style.stroke } else { &mut o.style.fill };
                *slot = Some(Paint::Wash(wash));
            }
        });
    }

    /// Show where the picked shape's gradient runs. Gives the cursor for
    /// where the pointer is.
    pub(super) fn wash_overlay(&self, painter: &egui::Painter, t: &ViewTransform, d: &Document, pointer: Option<Pos2>) -> CursorIcon {
        let mut icon = CursorIcon::Crosshair;
        let Some((_, v, o)) = picked_object(self.picked, d) else { return icon };
        outline(painter, t, v, o, ACCENT.gamma_multiply(0.7));
        // While it is pulled it stays where the pointer has it.
        let near = if matches!(self.drag, Drag::Vector(_)) { None } else { at_hand(o) };
        let Some((_, ends)) = ends_of(v, near.as_ref().unwrap_or(o)) else { return icon };
        let ends: Vec<Pos2> = ends.iter().map(|p| t.doc_to_screen(*p)).collect();
        for end in &ends[1..] {
            line(painter, vec![ends[0], *end], false, Color32::WHITE);
        }
        for (i, end) in ends.iter().enumerate() {
            dot(painter, *end, if i == 0 { 5.0 } else { 4.0 }, if i == 0 { Color32::WHITE } else { ACCENT });
        }
        if pointer.is_some_and(|pos| ends.iter().any(|e| (*e - pos).length() <= REACH)) {
            icon = CursorIcon::Move;
        }
        icon
    }
}
