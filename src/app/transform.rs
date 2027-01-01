//! The transform tool: the selected pixels, or all of a layer, moved,
//! scaled and turned by a frame with handles, or pulled out of shape by
//! their corners, or bent by a mesh laid over them.
//!
//! The first press takes the pixels up out of their layer; from then
//! until Enter or Esc a *session* holds them, and the layer shows them
//! wherever the frame currently puts them. The session ends by itself,
//! keeping what is there, when anything else is about to change the image.

use super::App;
use super::canvas::Drag;
use super::rulers::Moving;
use crate::document::{DocId, Document, Target};
use crate::mesh::{self, Mesh};
use crate::resample::{Dense, Placement, Projection, Pyramid, Warp, proper_quad};
use crate::selection::{self, Selection};
use crate::tiles::{IRect, TileLayer};
use crate::tools::{Reshape, Tool};
use crate::view::{ViewTransform, paint_outline, wrap_angle};
use eframe::egui::{self, Color32, CursorIcon, Modifiers, Pos2, Rect, RichText, Vec2, vec2};
use std::sync::Arc;

/// How near a handle the pointer has to be, in screen points.
const GRIP: f32 = 9.0;

/// What a press on or around the frame takes hold of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Handle {
    Move,
    Rotate,
    /// A corner, or the middle of an edge: which side on each of the
    /// block's own axes (-1, 0 or 1).
    Scale {
        x: i8,
        y: i8,
    },
    /// The same places, taken hold of to pull the block out of shape:
    /// a corner by itself, or a side with both of its corners.
    Pin {
        x: i8,
        y: i8,
    },
    /// One of a mesh's points.
    Knot(usize),
    /// The sheet between them, held at a place of the block.
    Sheet(Vec2),
}

const CORNERS: [(i8, i8); 4] = [(-1, -1), (1, -1), (1, 1), (-1, 1)];
const EDGES: [(i8, i8); 4] = [(0, -1), (1, 0), (0, 1), (-1, 0)];

/// The size of a block's frame, in its own pixels.
fn size_of(rect: IRect) -> Vec2 {
    vec2(rect.width().max(1) as f32, rect.height().max(1) as f32)
}

/// The corners of a block as it was, in the order of [`CORNERS`].
fn corners_of(rect: IRect) -> [Vec2; 4] {
    let (x0, y0, x1, y1) = (rect.x0 as f32, rect.y0 as f32, rect.x1 as f32, rect.y1 as f32);
    [vec2(x0, y0), vec2(x1, y0), vec2(x1, y1), vec2(x0, y1)]
}

/// The box round four points: its middle and its size.
fn box_round(q: &[Vec2; 4]) -> (Vec2, Vec2) {
    let (min, max) = q.iter().fold((q[0], q[0]), |(lo, hi), p| (lo.min(*p), hi.max(*p)));
    ((min + max) * 0.5, (max - min).max(Vec2::splat(1.0)))
}

/// Where a handle of a frame of `size`, centred on the pivot, is in the document.
fn handle_point(p: &Placement, size: Vec2, x: i8, y: i8) -> Vec2 {
    p.to_doc(p.pivot + vec2(x as f32 * size.x, y as f32 * size.y) * 0.5)
}

/// Where the handle that pulls a block out of shape is: a corner, or the
/// middle of a side. `quad` is in the block's own coordinates.
fn pin_point(p: &Placement, quad: &[Vec2; 4], x: i8, y: i8) -> Vec2 {
    let held: Vec<Vec2> = CORNERS.iter().zip(quad).filter(|(c, _)| (x == 0 || c.0 == x) && (y == 0 || c.1 == y)).map(|(_, q)| *q).collect();
    p.to_doc(held.iter().fold(Vec2::ZERO, |sum, q| sum + *q) / held.len().max(1) as f32)
}

fn inside(quad: &[Pos2; 4], p: Pos2) -> bool {
    let mut side = 0.0f32;
    for i in 0..4 {
        let (a, b) = (quad[i], quad[(i + 1) % 4]);
        let cross = (b - a).x * (p - a).y - (b - a).y * (p - a).x;
        if cross.abs() < 1e-6 {
            continue;
        }
        if side == 0.0 {
            side = cross.signum();
        } else if cross.signum() != side {
            return false;
        }
    }
    true
}

/// Which edge handles a frame of this size on screen has room for.
fn edge_shown(side: (i8, i8), across: f32, down: f32) -> bool {
    (if side.0 == 0 { across } else { down }) >= GRIP * 4.0
}

/// What a press at `at` on the screen takes hold of, for a block that
/// has kept its shape.
#[cfg(test)]
pub fn hit(p: &Placement, rect: IRect, t: &ViewTransform, at: Pos2) -> Handle {
    hit_frame(p, size_of(rect), None, t, at)
}

/// What a press at `at` on the screen takes hold of. The frame is `size`
/// in the block's own pixels; with `pins`, the block's corners in its own
/// coordinates, it is those that the handles are on and move.
pub(super) fn hit_frame(p: &Placement, size: Vec2, pins: Option<&[Vec2; 4]>, t: &ViewTransform, at: Pos2) -> Handle {
    let screen = |(x, y): (i8, i8)| {
        t.doc_to_screen(match pins {
            Some(quad) => pin_point(p, quad, x, y),
            None => handle_point(p, size, x, y),
        })
    };
    let handle = |(x, y): (i8, i8)| if pins.is_some() { Handle::Pin { x, y } } else { Handle::Scale { x, y } };
    let quad = CORNERS.map(screen);
    let (across, down) =
        ((quad[1] - quad[0]).length().max((quad[2] - quad[3]).length()), (quad[3] - quad[0]).length().max((quad[2] - quad[1]).length()));
    let within = inside(&quad, at);
    // A frame too small to hold its handles is simply moved; zooming in
    // brings them back.
    if within && across.max(down) < GRIP * 2.5 {
        return Handle::Move;
    }
    let near = |point: Pos2| (point - at).length() <= GRIP;
    for side in CORNERS {
        if near(screen(side)) {
            return handle(side);
        }
    }
    for side in EDGES {
        if edge_shown(side, across, down) && near(screen(side)) {
            return handle(side);
        }
    }
    if within { Handle::Move } else { Handle::Rotate }
}

/// The corners that dragging a pin from `from` to `to` (places in the
/// document) makes of the ones it started with; all in the block's own
/// coordinates. With Shift a corner keeps to one side of the block and
/// the corner at that side's other end comes to meet it, as things do
/// that recede into the distance; a side keeps to one direction.
pub fn pinned(x: i8, y: i8, start: &[Vec2; 4], placement: &Placement, from: Vec2, to: Vec2, modifiers: Modifiers) -> [Vec2; 4] {
    let mut d = placement.to_source(to) - placement.to_source(from);
    let along_x = d.x.abs() >= d.y.abs();
    if modifiers.shift {
        d = if along_x { vec2(d.x, 0.0) } else { vec2(0.0, d.y) };
    }
    let mut quad = *start;
    for (corner, q) in CORNERS.iter().zip(quad.iter_mut()) {
        if (x == 0 || corner.0 == x) && (y == 0 || corner.1 == y) {
            *q += d;
        } else if modifiers.shift && x != 0 && y != 0 && *corner == if along_x { (-x, y) } else { (x, -y) } {
            *q -= d;
        }
    }
    quad
}

/// The placement that dragging `handle` from `from` to `to` (places in
/// the document) makes of the one it started with, for a block that has
/// kept its shape.
#[cfg(test)]
pub fn dragged(handle: Handle, start: &Placement, rect: IRect, from: Vec2, to: Vec2, modifiers: Modifiers) -> Placement {
    dragged_frame(handle, start, size_of(rect), Some(rect), from, to, modifiers)
}

/// The placement that dragging `handle` from `from` to `to` makes of the
/// one it started with. The frame is `size` in the block's own pixels;
/// `snap` is the block's rectangle if it should land on whole pixels
/// where it can.
fn dragged_frame(
    handle: Handle,
    start: &Placement,
    size: Vec2,
    snap: Option<IRect>,
    from: Vec2,
    to: Vec2,
    modifiers: Modifiers,
) -> Placement {
    let mut p = *start;
    let (w, h) = (size.x, size.y);
    match handle {
        Handle::Move => {
            let mut d = to - from;
            if modifiers.shift {
                // Straight along one axis.
                if d.x.abs() >= d.y.abs() {
                    d.y = 0.0;
                } else {
                    d.x = 0.0;
                }
            }
            p.center = start.center + d;
        }
        Handle::Rotate => {
            let (a, b) = (from - start.center, to - start.center);
            if a.length() > 1e-3 && b.length() > 1e-3 {
                p.angle = wrap_angle(start.angle + b.angle() - a.angle());
                if modifiers.shift {
                    let step = 15f32.to_radians();
                    p.angle = (p.angle / step).round() * step;
                }
            }
        }
        Handle::Scale { x, y } => {
            let (ex, ey) = start.axes();
            let s0 = start.scale;
            let wanted = handle_point(start, size, x, y) + (to - from);
            // The far side stays where it is; with Alt the middle does.
            let (fixed, reach) = if modifiers.alt { (start.center, 0.5) } else { (handle_point(start, size, -x, -y), 1.0) };
            let d = wanted - fixed;
            let mut s = s0;
            if x != 0 {
                s.x = d.dot(ex) / (x as f32 * w * reach);
            }
            if y != 0 {
                s.y = d.dot(ey) / (y as f32 * h * reach);
            }
            if modifiers.shift {
                // Keep the shape: both sides by whichever changed more.
                let (fx, fy) = (s.x / s0.x, s.y / s0.y);
                let f = if y == 0 || (x != 0 && fx.abs() >= fy.abs()) { fx } else { fy };
                s = s0 * f;
            }
            // Never thinner than a pixel, and whole pixels when square to
            // the grid.
            let whole = start.quarter_turns().is_some();
            let fit = |s: f32, side: f32| {
                let size = (s.abs() * side).max(1.0);
                let size = if whole { size.round() } else { size };
                (size / side).copysign(if s == 0.0 { 1.0 } else { s })
            };
            if x != 0 || modifiers.shift {
                s.x = fit(s.x, w);
            }
            if y != 0 || modifiers.shift {
                s.y = fit(s.y, h);
            }
            p.scale = s;
            if !modifiers.alt {
                p.center = fixed + ex * (x as f32 * w * s.x * 0.5) + ey * (y as f32 * h * s.y * 0.5);
            }
        }
        // Pins change the block's shape, not where it is put.
        Handle::Pin { .. } | Handle::Knot(_) | Handle::Sheet(_) => {}
    }
    match snap {
        Some(rect) => p.snapped(rect),
        None => p,
    }
}

/// The cursor for a handle that pulls in direction `dir` on the screen.
pub(super) fn resize_icon(dir: Vec2) -> CursorIcon {
    // Screen y runs downwards.
    let a = dir.y.atan2(dir.x).to_degrees().rem_euclid(180.0);
    if !(22.5..157.5).contains(&a) {
        CursorIcon::ResizeHorizontal
    } else if a < 67.5 {
        CursorIcon::ResizeNwSe
    } else if a < 112.5 {
        CursorIcon::ResizeVertical
    } else {
        CursorIcon::ResizeNeSw
    }
}

/// Mark the pointer as one that turns things: there is no turning cursor to
/// ask the system for. Gives the one to have with it.
pub(super) fn turn_icon(painter: &egui::Painter, pointer: Pos2) -> CursorIcon {
    let at = pointer + vec2(14.0, 16.0);
    let font = egui::FontId::proportional(17.0);
    painter.text(at + vec2(1.0, 1.0), egui::Align2::CENTER_CENTER, "⟳", font.clone(), Color32::from_black_alpha(200));
    painter.text(at, egui::Align2::CENTER_CENTER, "⟳", font, Color32::WHITE);
    CursorIcon::Crosshair
}

/// The pixels a transform would take up from a document, and the box
/// round them.
fn lift(doc: &Document) -> Option<(TileLayer, IRect)> {
    let layer = doc.target();
    let pixels = match doc.selection() {
        Some(sel) => selection::extract(layer, sel),
        None => layer.clone(),
    };
    let rect = pixels.content_bounds();
    (!rect.is_empty()).then_some((pixels, rect))
}

/// What a press takes hold of when the handles are a mesh's points. Beside
/// the sheet, it moves as a whole.
fn hit_mesh(mesh: &Mesh, warp: &Warp, t: &ViewTransform, at: Pos2) -> Handle {
    let far = |p: &Vec2| warp.to_doc(*p).map_or(f32::MAX, |p| t.doc_to_screen(p).distance(at));
    let nearest = mesh.points().iter().map(far).enumerate().min_by(|a, b| a.1.total_cmp(&b.1));
    match nearest {
        Some((i, d)) if d <= GRIP => Handle::Knot(i),
        _ => warp.to_flat(t.screen_to_doc(at)).and_then(|p| mesh.back(p)).map_or(Handle::Move, Handle::Sheet),
    }
}

/// The lines of a mesh, as they lie in the document: those round it, and
/// those across it if asked.
fn mesh_lines(mesh: &Mesh, rect: IRect, warp: &Warp, all: bool) -> Vec<Vec<Vec2>> {
    const FINE: usize = 8;
    let (from, size, [across, down]) = (vec2(rect.x0 as f32, rect.y0 as f32), size_of(rect), mesh.parts());
    let mut lines = Vec::new();
    for (n, other, upright) in [(across, down, true), (down, across, false)] {
        for i in (0..=n).filter(|i| all || *i == 0 || *i == n) {
            let (u, steps) = (i as f32 / n as f32, other * FINE);
            let place = |k: usize| {
                let v = k as f32 / steps as f32;
                from + size * if upright { vec2(u, v) } else { vec2(v, u) }
            };
            lines.push((0..=steps).filter_map(|k| warp.to_doc(mesh.at(place(k)))).collect());
        }
    }
    lines
}

/// A handle being dragged.
struct Grab {
    handle: Handle,
    /// The placement and the shape when the handle was taken: what the
    /// drag works from, and goes back to if it is given up.
    start: Placement,
    start_quad: Option<[Vec2; 4]>,
    start_mesh: Option<Arc<Mesh>>,
    from: Vec2,
    to: Vec2,
    zoom: f32,
    /// The press that took the handle also began the session.
    fresh: bool,
}

/// Whether pixels are moved whole, and if so, which.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Whole {
    /// They are blended.
    No,
    Nearest,
    ByShapes,
}

/// Pixels taken up by the transform tool and not yet put down for good.
pub struct Session {
    pub doc: DocId,
    /// The picture they came from: a layer's paint, or its mask.
    target: Target,
    /// The document's revision as the session left it: anything else
    /// changing the image shows as a different one.
    revision: u64,
    /// The layer as it was.
    original: TileLayer,
    /// What stays put: the layer without what was taken up.
    rest: TileLayer,
    pixels: Pyramid,
    /// The selection that was taken up with them, if it was one.
    mask: Option<Arc<Selection>>,
    /// Where the block is put. Its pivot is the middle of the frame.
    placement: Placement,
    /// The block's corners, in its own coordinates, once they have been
    /// pulled out of square; the placement then puts that shape somewhere.
    quad: Option<[Vec2; 4]>,
    /// The mesh that bends it, before any of that, once it does.
    mesh: Option<Arc<Mesh>>,
    /// What the layer shows now: how the block is put, whether in whole
    /// pixels, and the area it touched.
    shown: Option<(Warp, Whole, IRect)>,
    grab: Option<Grab>,
}

impl Session {
    /// Take up what is selected on a document's active layer, or all of
    /// the layer. Nothing if there is nothing there to take.
    fn begin(d: &mut Document) -> Option<Session> {
        let (lifted, rect) = lift(d)?;
        let mask = d.selection().cloned();
        d.checkpoint(if mask.is_some() { "Transform selection" } else { "Transform layer" });
        let original = d.target().clone();
        let rest = match &mask {
            Some(sel) => {
                let mut rest = original.clone();
                selection::erase(&mut rest, sel);
                rest
            }
            None => TileLayer::new(d.width(), d.height()),
        };
        Some(Session {
            doc: d.id,
            target: d.active_target(),
            revision: d.revision(),
            original,
            rest,
            pixels: Pyramid::new(rect, Dense::from_layer(&lifted, rect)),
            mask,
            placement: Placement::identity(rect),
            quad: None,
            mesh: None,
            shown: None,
            grab: None,
        })
    }

    /// The block is exactly where and as it was.
    fn untouched(&self) -> bool {
        self.quad.is_none() && self.mesh.is_none() && self.placement.is_identity()
    }

    /// The block's corners in its own coordinates.
    fn corners(&self) -> [Vec2; 4] {
        self.quad.unwrap_or_else(|| corners_of(self.rect()))
    }

    /// The upright box round the block, were it put somewhere.
    fn extent(&self, placement: &Placement) -> Option<(Vec2, Vec2)> {
        let corners = self.corners().map(|c| placement.to_doc(c));
        let round = |f: fn(Vec2, Vec2) -> Vec2| corners.into_iter().reduce(f);
        round(Vec2::min).zip(round(Vec2::max)).filter(|(a, b)| (*b - *a).is_finite())
    }

    /// The size of the frame the scaling handles sit on.
    fn frame(&self) -> Vec2 {
        self.quad.map_or_else(|| size_of(self.rect()), |q| box_round(&q).1)
    }

    /// How the block is put into the document.
    fn warp(&self) -> Warp {
        match &self.mesh {
            Some(mesh) => Warp::Bent(mesh.clone(), Box::new(self.flat())),
            None => self.flat(),
        }
    }

    /// The same without what bends it.
    fn flat(&self) -> Warp {
        let rect = corners_of(self.rect());
        self.quad
            .and_then(|q| Projection::pin(rect[0], rect[2], q.map(|c| self.placement.to_doc(c))))
            .map_or(Warp::Placed(self.placement), Warp::Projected)
    }

    /// Give the block a new shape, if it is one a flat sheet can take.
    /// The placement is then described about the new shape's middle,
    /// which is where the frame's handles expect it.
    fn reshape(&mut self, from: &Placement, quad: [Vec2; 4]) {
        let rect = corners_of(self.rect());
        if proper_quad(&quad) && Projection::pin(rect[0], rect[2], quad.map(|c| from.to_doc(c))).is_some() {
            self.quad = Some(quad);
            self.placement = from.about(box_round(&quad).0);
        }
    }

    /// The mesh that bends it, or one that could.
    fn mesh_or(&self, parts: [usize; 2]) -> Arc<Mesh> {
        self.mesh.clone().unwrap_or_else(|| Arc::new(Mesh::flat(self.rect(), parts[0], parts[1])))
    }

    /// Bend the block by one of its mesh's points, or by the sheet between
    /// them, from how it was bent when that was taken hold of.
    fn bend(&mut self, by: Handle, start: Option<Arc<Mesh>>, parts: [usize; 2], from: Vec2, to: Vec2, modifiers: Modifiers) {
        let d = to - from;
        // With Shift, straight across or straight down.
        let to = match modifiers.shift {
            true if d.x.abs() > d.y.abs() => vec2(to.x, from.y),
            true => vec2(from.x, to.y),
            false => to,
        };
        let (bent, flat) = (start.is_some(), self.flat());
        self.mesh = start;
        let (Some(from), Some(to)) = (flat.to_flat(from), flat.to_flat(to)) else { return };
        let mut mesh = (*self.mesh_or(parts)).clone();
        match by {
            Handle::Knot(i) => mesh.put(i, mesh.points().get(i).copied().unwrap_or_default() + to - from),
            Handle::Sheet(at) => mesh.pull(at, to - from),
            _ => {}
        }
        // A press that moves nothing bends nothing.
        if bent || !mesh.is_flat() {
            self.mesh = Some(Arc::new(mesh));
        }
    }

    /// Put the pixels down for good where the placement has them.
    fn apply(mut self, d: &mut Document, how: Whole) {
        // Changed by other means since: what is there now stays as it is.
        if !self.is_live(d) {
            return;
        }
        if self.untouched() {
            return self.cancel(d);
        }
        self.show(d, how);
        // On a tilemap, what was laid down becomes tiles.
        d.absorb_target();
        // The selection goes where its pixels went.
        if let Some(mask) = &self.mask {
            let b = mask.bounds();
            let mut moved = Pyramid::new(b, Dense::from_selection(mask, b));
            moved.go_by_shapes(how == Whole::ByShapes);
            let moved = moved.place_selection(self.warp(), d.width(), d.height(), how != Whole::No);
            d.state.selection = (!moved.is_empty()).then(|| Arc::new(moved));
        }
    }

    /// Give everything back, as if the tool had never been used.
    fn cancel(self, d: &mut Document) {
        if self.is_live(d) {
            self.put_back(d);
            d.discard_checkpoint();
        }
    }

    fn rect(&self) -> IRect {
        self.pixels.rect()
    }

    /// Nothing but the session has changed the image since it began.
    fn is_live(&self, doc: &Document) -> bool {
        doc.revision() == self.revision && doc.picture(self.target).is_some()
    }

    /// Bring the layer up to date with the placement.
    fn show(&mut self, doc: &mut Document, how: Whole) {
        let warp = self.warp();
        if self.shown.as_ref().is_some_and(|(w, h, _)| *w == warp && *h == how) {
            return;
        }
        let Some(picture) = doc.picture_mut(self.target) else { return };
        self.pixels.go_by_shapes(how == Whole::ByShapes);
        // Left where it was, the block is the layer as it was. (Lifting a
        // soft-edged selection and laying it back would thin its edge.)
        let (pixels, touched) =
            if self.untouched() { (self.original.clone(), self.rect()) } else { self.pixels.place(&warp, &self.rest, how != Whole::No) };
        *picture = pixels;
        let mut area = touched;
        area.add(self.rect());
        if let Some((_, _, before)) = &self.shown {
            area.add(*before);
        }
        self.shown = Some((warp, how, touched));
        doc.damage(area);
    }

    /// Give the layer back as it was.
    fn put_back(&self, doc: &mut Document) {
        let Some((_, _, touched)) = self.shown.as_ref().map(|(w, h, t)| (w, h, *t)) else { return };
        let Some(picture) = doc.picture_mut(self.target) else { return };
        *picture = self.original.clone();
        let mut area = touched;
        area.add(self.rect());
        doc.damage(area);
    }
}

impl App {
    pub(super) fn transforming(&self, doc: DocId) -> bool {
        self.transform.as_ref().is_some_and(|s| s.doc == doc)
    }

    /// The frame the tool would start from in a document: the box round
    /// what is selected on the active layer, or round all that is on it.
    pub(super) fn transform_frame(&mut self, di: usize) -> Option<IRect> {
        let d = &self.docs[di].doc;
        // While its pixels are taken up, the layer is not what to go by.
        if self.transforming(d.id) {
            return None;
        }
        let key = (d.revision(), d.active_target());
        if let Some((k, rect)) = self.transform_frames.get(&d.id)
            && *k == key
        {
            return *rect;
        }
        let rect = lift(d).map(|(_, rect)| rect);
        self.transform_frames.insert(d.id, (key, rect));
        rect
    }

    /// Take up what is selected in a document. False if there is nothing
    /// there to take.
    fn begin_transform(&mut self, di: usize) -> bool {
        // One thing at a time: what was being transformed elsewhere is kept.
        self.apply_transform();
        let d = &mut self.docs[di].doc;
        if !d.target_shown() {
            self.notify("The active layer is hidden. Show it or pick another layer to work on.");
            return false;
        }
        if !d.paintable() {
            return false;
        }
        let Some(session) = Session::begin(d) else {
            let selected = d.selection().is_some();
            self.notify(if selected {
                "Nothing on this layer is selected, so there is nothing to transform."
            } else {
                "This layer is empty, so there is nothing to transform."
            });
            return false;
        };
        self.transform = Some(Box::new(session));
        true
    }

    /// A press with the tool on a canvas. True if it took hold of something.
    pub(super) fn transform_press(&mut self, vi: usize, di: usize, canvas: Rect, pos: Pos2) -> bool {
        let fresh = !self.transforming(self.docs[di].doc.id);
        if fresh && !self.begin_transform(di) {
            return false;
        }
        let t = self.views[vi].transform(canvas);
        let options = self.tools.transform;
        let Some(s) = self.transform.as_mut() else { return false };
        let at = t.screen_to_doc(pos);
        let corners = s.corners();
        let handle = match options.reshape {
            Reshape::Mesh => hit_mesh(&s.mesh_or(options.parts), &s.flat(), &t, pos),
            kind => hit_frame(&s.placement, s.frame(), (kind == Reshape::Corners).then_some(&corners), &t, pos),
        };
        s.grab = Some(Grab {
            handle,
            start: s.placement,
            start_quad: s.quad,
            start_mesh: s.mesh.clone(),
            from: at,
            to: at,
            zoom: t.zoom,
            fresh,
        });
        true
    }

    /// The pointer moved, a handle in hand.
    pub(super) fn transform_moved(&mut self, at: Vec2) {
        if let Some(grab) = self.transform.as_mut().and_then(|s| s.grab.as_mut()) {
            grab.to = at;
        }
    }

    /// How much further the pointer should be for what it drags to line up.
    fn lined_up(&self, di: usize, modifiers: Modifiers) -> Vec2 {
        let Some((s, g)) = self.transform.as_ref().and_then(|s| Some((s, s.grab.as_ref()?))) else { return Vec2::ZERO };
        // A press that has not moved is to change nothing.
        if s.doc != self.docs[di].doc.id || (g.to - g.from).length() * g.zoom < 3.0 {
            return Vec2::ZERO;
        }
        match g.handle {
            Handle::Move => {
                let put = dragged_frame(g.handle, &g.start, s.frame(), None, g.from, g.to, modifiers);
                let Some((min, max)) = s.extent(&put) else { return Vec2::ZERO };
                self.line_up_box(di, Moving::Layers, min, max, g.zoom)
            }
            Handle::Scale { x, y } if g.start.quarter_turns().is_some() => {
                let at = handle_point(&g.start, s.frame(), x, y) + g.to - g.from;
                let way = (g.start.axes().0 * f32::from(x) + g.start.axes().1 * f32::from(y)).abs();
                self.line_up_point(di, Moving::Layers, at, [way.x > 0.5, way.y > 0.5], g.zoom)
            }
            Handle::Pin { x, y } => {
                let quad = g.start_quad.unwrap_or_else(|| corners_of(s.rect()));
                let at = pin_point(&g.start, &quad, x, y) + g.to - g.from;
                self.line_up_point(di, Moving::Layers, at, [true, true], g.zoom)
            }
            _ => Vec2::ZERO,
        }
    }

    /// Once a frame while a handle is held: follow the pointer and the
    /// keys that change what the drag means.
    pub(super) fn transform_drag(&mut self, di: usize, modifiers: Modifiers) {
        let hard = self.hard_pixels();
        let parts = self.tools.transform.parts;
        let by = self.lined_up(di, modifiers);
        let Some(s) = self.transform.as_mut() else { return };
        if let Some(g) = &s.grab {
            let (start, start_quad, from, to) = (g.start, g.start_quad, g.from, g.to + by);
            match g.handle {
                Handle::Pin { x, y } => {
                    let before = start_quad.unwrap_or_else(|| corners_of(s.rect()));
                    let quad = pinned(x, y, &before, &start, from, to, modifiers);
                    // A press that moves nothing leaves a square block square.
                    if quad != before || start_quad.is_some() {
                        s.reshape(&start, quad);
                    }
                }
                Handle::Knot(_) | Handle::Sheet(_) => {
                    let (handle, start) = (g.handle, g.start_mesh.clone());
                    s.bend(handle, start, parts, from, to, modifiers);
                }
                handle => {
                    // Out of square, landing on whole pixels means nothing.
                    let snap = s.quad.is_none().then(|| s.rect());
                    s.placement = dragged_frame(handle, &start, s.frame(), snap, from, to, modifiers);
                }
            }
        }
        if s.doc == self.docs[di].doc.id {
            s.show(&mut self.docs[di].doc, hard);
        }
    }

    /// The handle was let go.
    pub(super) fn transform_release(&mut self, di: usize, modifiers: Modifiers) {
        self.transform_drag(di, modifiers);
        let Some(s) = self.transform.as_mut() else { return };
        let fresh = s.grab.take().is_some_and(|g| g.fresh);
        // A click that moved nothing leaves nothing behind.
        if fresh && s.untouched() {
            self.cancel_transform();
        }
    }

    /// The drag was given up: back to how things stood when it began.
    pub(super) fn transform_drag_cancel(&mut self) {
        let Some(s) = self.transform.as_mut() else { return };
        let Some(grab) = s.grab.take() else { return };
        s.placement = grab.start;
        s.quad = grab.start_quad;
        s.mesh = grab.start_mesh;
        if grab.fresh {
            self.cancel_transform();
        }
    }

    /// Put back what the tool took up, as if it had never been used.
    pub(super) fn cancel_transform(&mut self) {
        let Some(s) = self.transform_end() else { return };
        if let Some(di) = self.doc_index(s.doc) {
            s.cancel(&mut self.docs[di].doc);
        }
    }

    /// Take the session away, whatever is to become of its pixels.
    fn transform_end(&mut self) -> Option<Box<Session>> {
        let s = self.transform.take()?;
        if matches!(self.drag, Drag::Transform { .. }) {
            self.drag = Drag::None;
        }
        // Where the frame starts next time has to be worked out afresh.
        self.transform_frames.remove(&s.doc);
        Some(s)
    }

    /// Whether pixels are moved whole, never blended.
    fn hard_pixels(&self) -> Whole {
        let options = &self.tools.transform;
        match options.hard || self.pixel_mode() {
            false => Whole::No,
            true if options.by_shapes => Whole::ByShapes,
            true => Whole::Nearest,
        }
    }

    /// Keep what the tool has made of its pixels.
    pub(super) fn apply_transform(&mut self) {
        let hard = self.hard_pixels();
        let Some(s) = self.transform_end() else { return };
        if let Some(di) = self.doc_index(s.doc) {
            s.apply(&mut self.docs[di].doc, hard);
        }
    }

    /// Twice a frame, before anything reads the image: a session belongs
    /// to the tool, and to the image as the tool left it.
    pub(super) fn transform_guard(&mut self) {
        if self.tools.tool != Tool::Transform {
            self.transform_frames.clear();
        }
        let hard = self.hard_pixels();
        let Some(s) = self.transform.as_mut() else { return };
        let doc = self.docs.iter_mut().map(|e| &mut e.doc).find(|d| d.id == s.doc);
        match doc {
            Some(d) if s.is_live(d) => {
                if self.tools.tool == Tool::Transform || s.grab.is_some() {
                    s.show(d, hard);
                } else {
                    self.apply_transform();
                }
            }
            // The image changed under it, or is gone.
            _ => {
                self.transform_end();
            }
        }
    }

    /// True while pixels are taken up and Enter or Esc would settle them.
    pub(super) fn transform_pending(&self) -> bool {
        self.transform.is_some()
    }

    // --------------------------------------------------------- interface

    /// The tool's part of the option bar.
    pub(super) fn transform_options(&mut self, ui: &mut egui::Ui) {
        let Some(di) = self.active_doc_index() else { return };
        let active = self.transforming(self.docs[di].doc.id);
        let rect = match self.transform.as_ref() {
            Some(s) if active => Some(s.rect()),
            _ => self.transform_frame(di),
        };
        let Some(rect) = rect else {
            ui.label(RichText::new("Nothing here to transform: the layer, or what is selected of it, is empty.").weak());
            return;
        };
        let before = match self.transform.as_ref() {
            Some(s) if active => s.placement,
            _ => Placement::identity(rect),
        };
        let bend = self.transform.as_ref().filter(|_| active).and_then(|s| s.mesh.clone());
        let mut p = before;
        let (w, h) = (rect.width().max(1) as f32, rect.height().max(1) as f32);
        let whole = self.pixel_mode();
        let options = &mut self.tools.transform;
        fn field<'a>(value: &'a mut f32, speed: f64, prefix: &str, suffix: &str) -> egui::DragValue<'a> {
            egui::DragValue::new(value).speed(speed).max_decimals(1).prefix(prefix.to_owned()).suffix(suffix.to_owned())
        }

        ui.label("Move");
        let mut by = p.center - p.pivot;
        let moved = ui.add(field(&mut by.x, 1.0, "x ", " px")).changed() | ui.add(field(&mut by.y, 1.0, "y ", " px")).changed();
        if moved {
            p.center = p.pivot + by;
        }
        ui.separator();
        ui.label("Size");
        let mut percent = p.scale * 100.0;
        let wide = ui.add(field(&mut percent.x, 0.5, "w ", " %")).on_hover_text("Negative sizes flip").changed();
        let high = ui.add(field(&mut percent.y, 0.5, "h ", " %")).on_hover_text("Negative sizes flip").changed();
        ui.checkbox(&mut options.linked, "Keep shape").on_hover_text("Width and height typed here change together");
        if wide || high {
            // At least a pixel, either way round.
            let keep = |s: f32, side: f32| s.abs().clamp(1.0 / side, 100.0).copysign(if s == 0.0 { 1.0 } else { s });
            let mut s = vec2(keep(percent.x / 100.0, w), keep(percent.y / 100.0, h));
            if options.linked && wide {
                s.y = keep(p.scale.y * (s.x / p.scale.x).abs(), h);
            } else if options.linked {
                s.x = keep(p.scale.x * (s.y / p.scale.y).abs(), w);
            }
            p.scale = s;
        }
        ui.separator();
        ui.label("Angle");
        let mut degrees = p.angle.to_degrees();
        if ui.add(field(&mut degrees, 0.5, "", "°")).changed() {
            p.angle = wrap_angle(degrees.to_radians());
        }
        let quarter = std::f32::consts::FRAC_PI_2;
        if ui.button("⟲").on_hover_text("A quarter turn anticlockwise").clicked() {
            p.angle = wrap_angle(p.angle - quarter);
        }
        if ui.button("⟳").on_hover_text("A quarter turn clockwise").clicked() {
            p.angle = wrap_angle(p.angle + quarter);
        }
        // Mirrored as seen on the canvas, whichever way the block is turned.
        if ui.button("Flip ↔").on_hover_text("Mirror left to right").clicked() {
            p.angle = -p.angle;
            p.scale.x = -p.scale.x;
        }
        if ui.button("Flip ↕").on_hover_text("Mirror top to bottom").clicked() {
            p.angle = -p.angle;
            p.scale.y = -p.scale.y;
        }
        ui.separator();
        let kinds = [
            (Reshape::Frame, "Frame", "The handles scale and turn the block as a whole"),
            (
                Reshape::Corners,
                "Distort",
                "The handles move the block's corners one at a time, to lean it, taper it or fit it to a shape seen at an angle. \
                 With Shift a corner keeps to one side and its neighbour comes to meet it.",
            ),
            (
                Reshape::Mesh,
                "Mesh",
                "Bend the block by points laid over it, or by pulling the picture between them. With Shift, straight across or down.",
            ),
        ];
        for (kind, name, tip) in kinds {
            ui.selectable_value(&mut options.reshape, kind, name).on_hover_text(tip);
        }
        let mut divide = None;
        let mut straighten = false;
        if options.reshape == Reshape::Mesh {
            let mut parts = bend.as_ref().map_or(options.parts, |m| m.parts());
            fn part(n: &mut usize) -> egui::DragValue<'_> {
                egui::DragValue::new(n).range(1..=mesh::MOST).speed(0.05)
            }
            let across = ui.add(part(&mut parts[0]).suffix(" ×")).on_hover_text("Parts across").changed();
            if across | ui.add(part(&mut parts[1])).on_hover_text("Parts down").changed() {
                options.parts = parts;
                divide = Some(parts);
            }
            straighten = ui.add_enabled(bend.is_some(), egui::Button::new("Straighten")).on_hover_text("Take the bend out again").clicked();
        }
        let mut always = true;
        let hard = if whole { &mut always } else { &mut options.hard };
        ui.add_enabled(!whole, egui::Checkbox::new(hard, "Hard pixels"))
            .on_disabled_hover_text("In pixel mode pixels are always moved whole")
            .on_hover_text("Copy whole pixels instead of blending between them: for pixel art, and for edges that must stay crisp");
        if options.hard || whole {
            ui.checkbox(&mut options.by_shapes, "By shapes")
                .on_hover_text("Pixel art that is turned or made larger keeps its slopes and curves smooth, without a colour it had not");
        }
        ui.separator();
        let apply = ui.add_enabled(active, egui::Button::new("Apply")).on_hover_text("Keep the result  (Enter)").clicked();
        let cancel = ui.add_enabled(active, egui::Button::new("Cancel")).on_hover_text("Put everything back  (Esc)").clicked();

        if p != before {
            if !active && !self.begin_transform(di) {
                return;
            }
            if let Some(s) = self.transform.as_mut() {
                s.placement = if s.quad.is_some() { p } else { p.snapped(rect) };
            }
        } else if let (Some(s), true) = (self.transform.as_mut(), straighten || (divide.is_some() && bend.is_some())) {
            s.mesh = bend.zip(divide).map(|(m, [across, down])| Arc::new(m.divided(across, down)));
        } else if apply {
            self.apply_transform();
        } else if cancel {
            self.cancel_transform();
        }
    }

    /// Draw the frame and its handles over a canvas showing `doc`. Given
    /// where the pointer is, also say which cursor suits what is under it.
    pub(super) fn transform_overlay(
        &self,
        painter: &egui::Painter,
        t: &ViewTransform,
        doc: DocId,
        pointer: Option<Pos2>,
    ) -> Option<CursorIcon> {
        let options = &self.tools.transform;
        let (mut mesh, mut flat) = (None, None);
        let (placement, corners, size, bent, held) = match self.transform.as_deref() {
            Some(s) if s.doc == doc => {
                let held = s.grab.as_ref().map(|g| g.handle);
                mesh = s.mesh.clone().map(|m| (m, s.rect()));
                if options.reshape == Reshape::Mesh {
                    mesh = Some((s.mesh_or(options.parts), s.rect()));
                }
                flat = Some(s.flat());
                (s.placement, s.corners(), s.frame(), s.quad.is_some() || s.mesh.is_some(), held)
            }
            _ if self.tools.tool == Tool::Transform => {
                let rect = self.transform_frames.get(&doc)?.1?;
                if options.reshape == Reshape::Mesh {
                    mesh = Some((Arc::new(Mesh::flat(rect, options.parts[0], options.parts[1])), rect));
                }
                (Placement::identity(rect), corners_of(rect), size_of(rect), false, None)
            }
            _ => return None,
        };
        let flat = flat.unwrap_or(Warp::Placed(placement));
        if let Some((mesh, rect)) = &mesh {
            let meshed = options.reshape == Reshape::Mesh;
            for line in mesh_lines(mesh, *rect, &flat, meshed) {
                paint_outline(painter, t, &line);
            }
            if meshed {
                for p in mesh.points().iter().filter_map(|p| flat.to_doc(*p)) {
                    painter.circle(t.doc_to_screen(p), 4.0, Color32::WHITE, egui::Stroke::new(1.0, Color32::from_black_alpha(220)));
                }
                let pointer = pointer?;
                return Some(match held.unwrap_or_else(|| hit_mesh(mesh, &flat, t, pointer)) {
                    Handle::Knot(_) | Handle::Sheet(_) => CursorIcon::Grab,
                    _ => CursorIcon::Move,
                });
            }
        }
        // The handles are on the block's own corners while they are what
        // is being moved, and otherwise on the frame round it.
        let pins = (options.reshape == Reshape::Corners || matches!(held, Some(Handle::Pin { .. }))).then_some(&corners);
        let c = corners.map(|c| placement.to_doc(c));
        if mesh.is_none() {
            paint_outline(painter, t, &[c[0], c[1], c[2], c[3], c[0]]);
        }
        let screen = |(x, y): (i8, i8)| {
            t.doc_to_screen(match pins {
                Some(quad) => pin_point(&placement, quad, x, y),
                None => handle_point(&placement, size, x, y),
            })
        };
        let quad = CORNERS.map(screen);
        if bent && pins.is_none() {
            // The frame is the box round a block that is no longer square.
            for stroke in [egui::Stroke::new(2.0, Color32::from_black_alpha(70)), egui::Stroke::new(1.0, Color32::from_white_alpha(170))] {
                for i in 0..4 {
                    painter.line_segment([quad[i], quad[(i + 1) % 4]], stroke);
                }
            }
        }
        let (across, down) = (
            (quad[1] - quad[0]).length().max((quad[2] - quad[3]).length()),
            (quad[3] - quad[0]).length().max((quad[2] - quad[1]).length()),
        );
        let dark = egui::Stroke::new(1.0, Color32::from_black_alpha(220));
        let roomy = across.max(down) >= GRIP * 2.5;
        for side in CORNERS.into_iter().chain(EDGES.into_iter().filter(|s| edge_shown(*s, across, down))) {
            if !roomy {
                continue;
            }
            if pins.is_some() {
                painter.circle(screen(side), 4.5, Color32::WHITE, dark);
            } else {
                painter.rect(Rect::from_center_size(screen(side), Vec2::splat(7.0)), 1.0, Color32::WHITE, dark, egui::StrokeKind::Outside);
            }
        }
        // The point everything turns about.
        let middle = t.doc_to_screen(placement.center);
        for (width, color) in [(3.0, Color32::from_black_alpha(160)), (1.0, Color32::WHITE)] {
            let stroke = egui::Stroke::new(width, color);
            painter.line_segment([middle - vec2(5.0, 0.0), middle + vec2(5.0, 0.0)], stroke);
            painter.line_segment([middle - vec2(0.0, 5.0), middle + vec2(0.0, 5.0)], stroke);
        }

        let pointer = pointer?;
        Some(match held.unwrap_or_else(|| hit_frame(&placement, size, pins, t, pointer)) {
            Handle::Move => CursorIcon::Move,
            Handle::Pin { .. } | Handle::Knot(_) | Handle::Sheet(_) => CursorIcon::Grab,
            Handle::Rotate => turn_icon(painter, pointer),
            Handle::Scale { x, y } => resize_icon(screen((x, y)) - middle),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;
    use crate::view::View;
    use eframe::egui::pos2;

    const NONE: Modifiers = Modifiers::NONE;
    const SHIFT: Modifiers = Modifiers::SHIFT;
    const ALT: Modifiers = Modifiers::ALT;

    fn close(a: Vec2, b: Vec2) -> bool {
        (a - b).length() < 1e-3
    }

    #[test]
    fn presses_find_the_right_handle() {
        // A view at 2× with the document's origin at (100, 100) on screen.
        let canvas = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let mut view = View::new(1, 1, vec2(300.0, 200.0), 1);
        view.zoom = 2.0;
        view.center = vec2(150.0, 100.0);
        let t = view.transform(canvas);
        assert_eq!(t.doc_to_screen(vec2(0.0, 0.0)), pos2(100.0, 100.0));
        let rect = IRect::new(50, 50, 150, 100);
        let p = Placement::identity(rect);
        // On screen the frame runs from (200, 200) to (400, 300).
        assert_eq!(hit(&p, rect, &t, pos2(300.0, 250.0)), Handle::Move);
        assert_eq!(hit(&p, rect, &t, pos2(203.0, 197.0)), Handle::Scale { x: -1, y: -1 });
        assert_eq!(hit(&p, rect, &t, pos2(398.0, 304.0)), Handle::Scale { x: 1, y: 1 });
        assert_eq!(hit(&p, rect, &t, pos2(300.0, 202.0)), Handle::Scale { x: 0, y: -1 });
        assert_eq!(hit(&p, rect, &t, pos2(396.0, 250.0)), Handle::Scale { x: 1, y: 0 });
        assert_eq!(hit(&p, rect, &t, pos2(300.0, 330.0)), Handle::Rotate);
        assert_eq!(hit(&p, rect, &t, pos2(150.0, 150.0)), Handle::Rotate);
        // Turned a quarter, the handles go round with it.
        let turned = Placement { angle: std::f32::consts::FRAC_PI_2, ..p };
        assert_eq!(hit(&turned, rect, &t, pos2(300.0, 250.0)), Handle::Move);
        // The block's top left is now at the frame's top right: (350, 150).
        assert_eq!(hit(&turned, rect, &t, pos2(350.0, 150.0)), Handle::Scale { x: -1, y: -1 });
        assert_eq!(hit(&turned, rect, &t, pos2(210.0, 250.0)), Handle::Rotate);
        // Too small on screen for handles, it is all for moving.
        view.zoom = 0.1;
        let t = view.transform(canvas);
        let middle = t.doc_to_screen(p.center);
        assert_eq!(hit(&p, rect, &t, middle + vec2(3.0, 1.0)), Handle::Move);
    }

    #[test]
    fn dragging_handles_moves_scales_and_turns() {
        let rect = IRect::new(50, 50, 150, 100);
        let p = Placement::identity(rect);
        let corner = |p: &Placement, x, y| handle_point(p, size_of(rect), x, y);

        // Moving follows the pointer on whole pixels; Shift keeps to one axis.
        let moved = dragged(Handle::Move, &p, rect, vec2(60.0, 60.0), vec2(75.4, 51.2), NONE);
        assert_eq!(moved.center - p.center, vec2(15.0, -9.0));
        let moved = dragged(Handle::Move, &p, rect, vec2(60.0, 60.0), vec2(75.4, 51.2), SHIFT);
        assert_eq!(moved.center - p.center, vec2(15.0, 0.0));

        // The bottom right corner pulled out: the top left stays where it is.
        let br = Handle::Scale { x: 1, y: 1 };
        let big = dragged(br, &p, rect, vec2(150.0, 100.0), vec2(250.0, 125.0), NONE);
        assert_eq!(big.scale, vec2(2.0, 1.5));
        assert!(close(corner(&big, -1, -1), vec2(50.0, 50.0)) && close(corner(&big, 1, 1), vec2(250.0, 125.0)));
        // With Shift the shape is kept, by whichever side changed more.
        let big = dragged(br, &p, rect, vec2(150.0, 100.0), vec2(250.0, 125.0), SHIFT);
        assert_eq!(big.scale, vec2(2.0, 2.0));
        assert!(close(corner(&big, -1, -1), vec2(50.0, 50.0)) && close(corner(&big, 1, 1), vec2(250.0, 150.0)));
        // With Alt the middle stays, and both sides move.
        let big = dragged(br, &p, rect, vec2(150.0, 100.0), vec2(170.0, 110.0), ALT);
        assert_eq!(big.scale, vec2(1.4, 1.4));
        assert_eq!(big.center, p.center);
        // An edge changes one side only.
        let wide = dragged(Handle::Scale { x: -1, y: 0 }, &p, rect, vec2(50.0, 75.0), vec2(0.0, 90.0), NONE);
        assert_eq!(wide.scale, vec2(1.5, 1.0));
        assert!(close(corner(&wide, 1, 1), vec2(150.0, 100.0)) && close(corner(&wide, -1, -1), vec2(0.0, 50.0)));
        // Pulled through the far side, the block flips.
        let flipped = dragged(Handle::Scale { x: 1, y: 0 }, &p, rect, vec2(150.0, 75.0), vec2(0.0, 75.0), NONE);
        assert_eq!(flipped.scale, vec2(-0.5, 1.0));
        assert!(close(corner(&flipped, 1, 0), vec2(0.0, 75.0)) && close(corner(&flipped, -1, 0), vec2(50.0, 75.0)));
        // It never gets thinner than a pixel.
        let thin = dragged(Handle::Scale { x: 1, y: 0 }, &p, rect, vec2(150.0, 75.0), vec2(50.2, 75.0), NONE);
        assert_eq!(thin.scale.x * 100.0, 1.0);
        // Sizes come out in whole pixels while the block is square to the grid.
        let odd = dragged(br, &p, rect, vec2(150.0, 100.0), vec2(183.3, 111.7), NONE);
        assert_eq!((odd.scale.x * 100.0, odd.scale.y * 50.0), (133.0, 62.0));

        // Turning goes by the angle the pointer sweeps round the middle.
        let from = p.center + vec2(100.0, 0.0);
        let turned = dragged(Handle::Rotate, &p, rect, from, p.center + vec2(0.0, 100.0), NONE);
        assert_eq!(turned.quarter_turns(), Some(1));
        assert_eq!(turned.center, p.center);
        let turned = dragged(Handle::Rotate, &p, rect, from, p.center + vec2(100.0, 40.0), SHIFT);
        assert!((turned.angle.to_degrees() - 15.0).abs() < 1e-3, "{}", turned.angle.to_degrees());
        let turned = dragged(Handle::Rotate, &p, rect, from, p.center + vec2(100.0, 40.0), NONE);
        assert!((turned.angle.to_degrees() - 21.801).abs() < 1e-2);

        // A turned block scales along its own axes.
        let quarter = Placement { angle: std::f32::consts::FRAC_PI_2, ..p };
        // Its right-hand side now faces down the screen.
        let at = corner(&quarter, 1, 0);
        assert!(close(at, p.center + vec2(0.0, 50.0)));
        let longer = dragged(Handle::Scale { x: 1, y: 0 }, &quarter, rect, at, at + vec2(0.0, 50.0), NONE);
        assert_eq!(longer.scale, vec2(1.5, 1.0));
        assert!(close(corner(&longer, -1, 0), corner(&quarter, -1, 0)));
    }

    #[test]
    fn cursors_follow_the_handles() {
        assert_eq!(resize_icon(vec2(1.0, 0.0)), CursorIcon::ResizeHorizontal);
        assert_eq!(resize_icon(vec2(-1.0, 0.05)), CursorIcon::ResizeHorizontal);
        assert_eq!(resize_icon(vec2(0.0, -1.0)), CursorIcon::ResizeVertical);
        assert_eq!(resize_icon(vec2(1.0, 1.0)), CursorIcon::ResizeNwSe);
        assert_eq!(resize_icon(vec2(-1.0, -1.0)), CursorIcon::ResizeNwSe);
        assert_eq!(resize_icon(vec2(1.0, -1.0)), CursorIcon::ResizeNeSw);
    }

    #[test]
    fn a_session_moves_pixels_and_ends_as_one_undo_step() {
        let red = Rgba::rgb(1.0, 0.0, 0.0).to_px();
        let blue = Rgba::rgb(0.0, 0.0, 1.0).to_px();
        let clear = crate::color::PX_ZERO;
        let mut d = Document::new(1, "x", 300, 200, None);
        d.active_layer_mut().pixels.fill_rect(IRect::new(20, 20, 120, 60), red);
        d.active_layer_mut().pixels.fill_rect(IRect::new(230, 140, 250, 160), blue);
        d.set_selection(Some(Selection::from_rect(300, 200, IRect::new(70, 0, 300, 80))), "Select");
        d.mark_saved();
        d.take_damage();
        let (depth, before) = (d.undo_depth(), d.active_layer().pixels.clone());

        // Taken up, nothing looks different yet.
        let mut s = Session::begin(&mut d).unwrap();
        assert_eq!(s.rect(), IRect::new(70, 20, 120, 60));
        assert_eq!((d.undo_depth(), d.undo_label()), (depth + 1, Some("Transform selection")));
        s.show(&mut d, Whole::No);
        assert!(d.active_layer().pixels.diff_rect(&before).is_empty());

        // Moved: the selected half goes, the rest of the layer stays.
        s.placement = dragged(Handle::Move, &s.placement, s.rect(), vec2(80.0, 30.0), vec2(180.0, 90.0), NONE);
        s.show(&mut d, Whole::No);
        let px = |d: &Document, x, y| d.active_layer().pixels.get(x, y);
        assert_eq!((px(&d, 30, 30), px(&d, 100, 30), px(&d, 200, 90), px(&d, 240, 150)), (red, clear, red, blue));
        assert!(d.take_damage().rect.contains(100, 30));
        // Moved again, it is laid out afresh from what was taken up.
        s.placement = dragged(Handle::Move, &s.placement, s.rect(), vec2(0.0, 0.0), vec2(-50.0, 0.0), NONE);
        s.show(&mut d, Whole::No);
        assert_eq!((px(&d, 200, 90), px(&d, 150, 90), px(&d, 100, 30)), (clear, red, clear));
        // Over what the layer keeps, it lies on top.
        s.placement = dragged(Handle::Move, &s.placement, s.rect(), vec2(0.0, 0.0), vec2(80.0, 40.0), NONE);
        s.show(&mut d, Whole::No);
        assert_eq!((px(&d, 240, 150), px(&d, 249, 159), px(&d, 205, 125), px(&d, 195, 125)), (red, red, red, clear));
        let placement = s.placement;
        s.apply(&mut d, Whole::No);
        // The selection went with its pixels, clipped to the image as it was.
        assert_eq!(d.selection().unwrap().bounds(), IRect::new(200, 100, 300, 180));
        assert_eq!(placement.center - placement.pivot, vec2(130.0, 100.0));
        assert_eq!(d.undo_depth(), depth + 1);
        assert!(d.is_modified());
        // One step back is the image as it was, selection and all.
        assert!(d.undo());
        assert!(d.active_layer().pixels.diff_rect(&before).is_empty());
        assert_eq!(d.selection().unwrap().bounds(), IRect::new(70, 0, 300, 80));
        assert!(!d.is_modified());
        assert_eq!(px(&d, 240, 150), blue);
        assert!(d.redo());
        assert_eq!(px(&d, 240, 150), red);

        // Given up, a session leaves no trace, and what could be redone still can.
        assert!(d.undo());
        let mut s = Session::begin(&mut d).unwrap();
        s.placement = dragged(Handle::Rotate, &s.placement, s.rect(), vec2(200.0, 40.0), vec2(95.0, 150.0), NONE);
        s.show(&mut d, Whole::No);
        assert!(!d.active_layer().pixels.diff_rect(&before).is_empty());
        s.cancel(&mut d);
        assert!(d.active_layer().pixels.diff_rect(&before).is_empty());
        assert_eq!((d.undo_depth(), d.redo_label(), d.is_modified()), (depth, Some("Transform selection"), false));
        // So does one that ends where it began.
        let mut s = Session::begin(&mut d).unwrap();
        s.placement = dragged(Handle::Move, &s.placement, s.rect(), vec2(0.0, 0.0), vec2(40.0, 0.0), NONE);
        s.show(&mut d, Whole::No);
        s.placement = dragged(Handle::Move, &s.placement, s.rect(), vec2(0.0, 0.0), vec2(-40.0, 0.0), NONE);
        s.apply(&mut d, Whole::No);
        assert!(d.active_layer().pixels.diff_rect(&before).is_empty());
        assert_eq!((d.undo_depth(), d.redo_label()), (depth, Some("Transform selection")));

        // If the image changes by other means meanwhile, the session lets go
        // of it rather than undo someone else's work.
        let mut s = Session::begin(&mut d).unwrap();
        s.placement = dragged(Handle::Move, &s.placement, s.rect(), vec2(0.0, 0.0), vec2(40.0, 0.0), NONE);
        s.show(&mut d, Whole::No);
        d.clear_layer();
        let cleared = d.active_layer().pixels.clone();
        assert!(!s.is_live(&d));
        let depth = d.undo_depth();
        s.cancel(&mut d);
        assert!(d.active_layer().pixels.diff_rect(&cleared).is_empty());
        assert_eq!(d.undo_depth(), depth);

        // With nothing selected the whole layer turns, and nothing stays behind.
        let mut d = Document::new(1, "x", 300, 200, None);
        d.active_layer_mut().pixels.fill_rect(IRect::new(100, 80, 200, 100), red);
        let mut s = Session::begin(&mut d).unwrap();
        assert_eq!(d.undo_label(), Some("Transform layer"));
        s.placement = Placement { angle: std::f32::consts::FRAC_PI_2, ..s.placement }.snapped(s.rect());
        s.apply(&mut d, Whole::No);
        assert_eq!(d.active_layer().pixels.content_bounds(), IRect::new(140, 40, 160, 140));
        assert!(d.selection().is_none());
        // An empty layer gives the tool nothing to hold.
        d.clear_layer();
        assert!(Session::begin(&mut d).is_none());
    }

    #[test]
    fn what_is_taken_up_is_what_is_selected() {
        let mut d = Document::new(1, "x", 200, 100, None);
        assert!(lift(&d).is_none());
        d.active_layer_mut().pixels.fill_rect(IRect::new(20, 30, 120, 70), Rgba::BLACK.to_px());
        assert_eq!(lift(&d).unwrap().1, IRect::new(20, 30, 120, 70));
        d.set_selection(Some(Selection::from_rect(200, 100, IRect::new(100, 0, 200, 50))), "Select");
        let (pixels, rect) = lift(&d).unwrap();
        assert_eq!(rect, IRect::new(100, 30, 120, 50));
        assert_eq!((pixels.get(110, 40), pixels.get(90, 40)), (Rgba::BLACK.to_px(), crate::color::PX_ZERO));
        d.set_selection(Some(Selection::from_rect(200, 100, IRect::new(150, 0, 200, 20))), "Select");
        assert!(lift(&d).is_none());
    }
    #[test]
    fn pins_move_corners_and_sides() {
        let rect = IRect::new(100, 100, 200, 160);
        let p = Placement::identity(rect);
        let start = corners_of(rect);
        // A corner goes with the pointer and the others stay.
        let q = pinned(1, -1, &start, &p, vec2(200.0, 100.0), vec2(230.0, 80.0), NONE);
        assert_eq!(q, [start[0], vec2(230.0, 80.0), start[2], start[3]]);
        // With Shift it keeps to the side it moved along, and the corner at
        // that side's other end comes the other way.
        let q = pinned(1, -1, &start, &p, vec2(200.0, 100.0), vec2(230.0, 95.0), SHIFT);
        assert_eq!(q, [vec2(70.0, 100.0), vec2(230.0, 100.0), start[2], start[3]]);
        let q = pinned(1, -1, &start, &p, vec2(200.0, 100.0), vec2(205.0, 60.0), SHIFT);
        assert_eq!(q, [start[0], vec2(200.0, 60.0), vec2(200.0, 200.0), start[3]]);
        // A side takes both of its corners along.
        let q = pinned(0, 1, &start, &p, vec2(150.0, 160.0), vec2(170.0, 190.0), NONE);
        assert_eq!(q, [start[0], start[1], vec2(220.0, 190.0), vec2(120.0, 190.0)]);
        let q = pinned(-1, 0, &start, &p, vec2(100.0, 130.0), vec2(90.0, 150.0), SHIFT);
        assert_eq!(q, [vec2(100.0, 120.0), start[1], start[2], vec2(100.0, 180.0)]);
        // In a block that is turned and enlarged, the drag is as the block sees it.
        let turned = Placement { angle: std::f32::consts::FRAC_PI_2, scale: vec2(2.0, 2.0), ..p };
        let q = pinned(-1, -1, &start, &turned, vec2(0.0, 0.0), vec2(0.0, 20.0), NONE);
        assert!(close(q[0], start[0] + vec2(10.0, 0.0)), "{:?}", q[0]);

        // With pins, presses find pins: on the corners as they now are.
        let canvas = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let mut view = View::new(1, 1, vec2(300.0, 200.0), 1);
        view.center = vec2(150.0, 100.0);
        let t = view.transform(canvas);
        let quad = [start[0], vec2(260.0, 70.0), start[2], start[3]];
        let at = |x: f32, y: f32| hit_frame(&p, size_of(rect), Some(&quad), &t, t.doc_to_screen(vec2(x, y)));
        assert_eq!(at(260.0, 70.0), Handle::Pin { x: 1, y: -1 });
        assert_eq!(at(200.0, 100.0), Handle::Move, "the corner is no longer here");
        assert_eq!(at(180.0, 85.0), Handle::Pin { x: 0, y: -1 }, "the middle of the top side as it now runs");
        assert_eq!(at(150.0, 130.0), Handle::Move);
        assert_eq!(at(40.0, 40.0), Handle::Rotate);
        assert_eq!(hit_frame(&p, size_of(rect), None, &t, t.doc_to_screen(vec2(200.0, 100.0))), Handle::Scale { x: 1, y: -1 });
    }

    #[test]
    fn a_session_pulls_pixels_out_of_shape_and_puts_the_shape_elsewhere() {
        let red = Rgba::rgb(1.0, 0.0, 0.0).to_px();
        let clear = crate::color::PX_ZERO;
        let mut d = Document::new(1, "x", 400, 300, None);
        d.active_layer_mut().pixels.fill_rect(IRect::new(100, 100, 200, 160), red);
        d.set_selection(Some(Selection::from_rect(400, 300, IRect::new(100, 100, 200, 160))), "Select");
        let (depth, before) = (d.undo_depth(), d.active_layer().pixels.clone());
        let px = |d: &Document, x, y| d.active_layer().pixels.get(x, y);

        let mut s = Session::begin(&mut d).unwrap();
        let start = s.placement;
        // The bottom corners are pulled apart: narrow at the top, wide below.
        let quad = pinned(1, 1, &s.corners(), &start, vec2(200.0, 160.0), vec2(260.0, 160.0), SHIFT);
        assert_eq!(quad, [vec2(100.0, 100.0), vec2(200.0, 100.0), vec2(260.0, 160.0), vec2(40.0, 160.0)]);
        s.reshape(&start, quad);
        assert!(!s.untouched() && s.frame() == vec2(220.0, 60.0));
        s.show(&mut d, Whole::No);
        assert_eq!((px(&d, 150, 130), px(&d, 60, 155), px(&d, 240, 155)), (red, red, red));
        assert_eq!((px(&d, 60, 105), px(&d, 240, 105), px(&d, 150, 165)), (clear, clear, clear));
        // A shape no flat sheet can take is refused, and the last good one kept.
        s.reshape(&start, [quad[0], quad[2], quad[1], quad[3]]);
        assert_eq!(s.quad, Some(quad));

        // The frame's handles now work on the shape as a whole: moved...
        s.placement = dragged_frame(Handle::Move, &s.placement, s.frame(), None, vec2(0.0, 0.0), vec2(100.0, 50.0), NONE);
        s.show(&mut d, Whole::No);
        assert_eq!((px(&d, 250, 180), px(&d, 160, 205), px(&d, 150, 130)), (red, red, clear));
        // ...and made half as wide about its middle.
        let frame = s.frame();
        let grip = handle_point(&s.placement, frame, 1, 0);
        assert!(close(grip, vec2(360.0, 180.0)), "{grip:?}");
        s.placement = dragged_frame(Handle::Scale { x: 1, y: 0 }, &s.placement, frame, None, grip, grip - vec2(55.0, 0.0), ALT);
        s.show(&mut d, Whole::No);
        assert_eq!((px(&d, 250, 180), px(&d, 200, 205), px(&d, 300, 205)), (red, red, red));
        assert_eq!((px(&d, 160, 205), px(&d, 340, 205)), (clear, clear));

        // Kept, it is one step, and the selection has the same shape.
        s.apply(&mut d, Whole::No);
        assert_eq!(d.undo_depth(), depth + 1);
        let sel = d.selection().unwrap();
        assert_eq!((sel.get(250, 180), sel.get(200, 205), sel.get(160, 205), sel.get(150, 130)), (255, 255, 0, 0));
        assert!(d.undo());
        assert!(d.active_layer().pixels.diff_rect(&before).is_empty());

        // A pin pressed and let go where it was changes nothing.
        let s = Session::begin(&mut d).unwrap();
        let same = pinned(1, 1, &s.corners(), &s.placement, vec2(200.0, 160.0), vec2(200.0, 160.0), NONE);
        assert_eq!(same, s.corners());
        assert!(s.untouched());
        s.cancel(&mut d);
        assert_eq!(d.undo_depth(), depth);
    }

    #[test]
    fn a_mesh_bends_what_is_taken_up_and_ends_as_one_undo_step() {
        let red = Rgba::rgb(1.0, 0.0, 0.0).to_px();
        let mut d = Document::new(1, "x", 400, 300, None);
        d.active_layer_mut().pixels.fill_rect(IRect::new(100, 100, 200, 160), red);
        d.set_selection(Some(Selection::from_rect(400, 300, IRect::new(100, 100, 200, 160))), "Select");
        let (depth, before) = (d.undo_depth(), d.active_layer().pixels.clone());
        let solid = |d: &Document, x, y| d.active_layer().pixels.get(x, y)[3] > 32000;

        let mut s = Session::begin(&mut d).unwrap();
        let t = View::new(1, 1, vec2(400.0, 300.0), 1).transform(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0)));
        let on = |s: &Session, p: Vec2| hit_mesh(&s.mesh_or([2, 2]), &s.flat(), &t, t.doc_to_screen(p));
        // Points in rows of three: this is the middle of the top side.
        assert_eq!(on(&s, vec2(150.0, 100.0)), Handle::Knot(1));
        assert!(matches!(on(&s, vec2(125.0, 115.0)), Handle::Sheet(p) if (p - vec2(125.0, 115.0)).length() < 0.1));
        assert_eq!(on(&s, vec2(20.0, 20.0)), Handle::Move);

        // Taken hold of and let go, it is as it was.
        s.bend(Handle::Knot(1), None, [2, 2], vec2(150.0, 100.0), vec2(150.0, 100.0), NONE);
        assert!(s.untouched());
        // Pulled up, straight for Shift, it makes a hill of the top side.
        s.bend(Handle::Knot(1), None, [2, 2], vec2(150.0, 100.0), vec2(160.0, 60.0), SHIFT);
        s.show(&mut d, Whole::No);
        assert!(solid(&d, 150, 65) && !solid(&d, 105, 90) && !solid(&d, 195, 90) && solid(&d, 105, 155));
        // The whole is then moved by its frame, bend and all.
        s.placement = dragged_frame(Handle::Move, &s.placement, s.frame(), None, Vec2::ZERO, vec2(100.0, 50.0), NONE);
        assert_eq!(on(&s, vec2(250.0, 110.0)), Handle::Knot(1));
        s.apply(&mut d, Whole::No);
        assert!(solid(&d, 250, 115) && !solid(&d, 205, 140) && !solid(&d, 150, 130));
        assert_eq!(d.undo_depth(), depth + 1);
        let sel = d.selection().unwrap();
        assert_eq!((sel.get(250, 115), sel.get(205, 140), sel.get(150, 130)), (255, 0, 0));
        assert!(d.undo());
        assert!(d.active_layer().pixels.diff_rect(&before).is_empty());
    }
}
