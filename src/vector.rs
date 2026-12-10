//! Shapes that stay shapes: paths with their fills and outlines, kept as
//! geometry on a layer and painted into its pixels afresh whenever they
//! change.
//!
//! A path is a run of nodes, each with a control point either side, joined
//! by cubic Bézier curves. Every object carries a matrix that takes its own
//! coordinates to the image's, so that moving, scaling, turning and
//! mirroring change the matrix and leave the nodes be.

use crate::color::{Pf, Rgba};
use crate::colorspace::ColorSpace;
use crate::tiles::{IRect, TileLayer};
use eframe::egui::{Vec2, vec2};
use serde::{Deserialize, Serialize};

/// How far, in pixels, a curve drawn as straight pieces may stray from
/// the curve it stands for.
const TOLERANCE: f32 = 0.1;

/// A point or offset as files hold it.
pub type Pt = [f32; 2];

fn v(p: Pt) -> Vec2 {
    vec2(p[0], p[1])
}

fn pt(v: Vec2) -> Pt {
    [v.x, v.y]
}

fn cross(a: Vec2, b: Vec2) -> f32 {
    a.x * b.y - a.y * b.x
}

// ---------------------------------------------------------------- matrices

/// A map of the plane that keeps straight lines straight and parallel ones
/// parallel: `x' = a·x + c·y + e`, `y' = b·x + d·y + f`, held as
/// `[a, b, c, d, e, f]`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Affine(pub [f32; 6]);

impl Default for Affine {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Affine {
    pub const IDENTITY: Affine = Affine([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    pub fn translate(by: Vec2) -> Affine {
        Affine([1.0, 0.0, 0.0, 1.0, by.x, by.y])
    }

    pub fn scale(x: f32, y: f32) -> Affine {
        Affine([x, 0.0, 0.0, y, 0.0, 0.0])
    }

    /// A turn by `angle` radians, from the x axis towards the y axis.
    pub fn rotate(angle: f32) -> Affine {
        let (s, c) = angle.sin_cos();
        Affine([c, s, -s, c, 0.0, 0.0])
    }

    /// `m` worked about a point other than the origin.
    pub fn about(pivot: Vec2, m: Affine) -> Affine {
        Affine::translate(-pivot).then(&m).then(&Affine::translate(pivot))
    }

    pub fn apply(&self, p: Vec2) -> Vec2 {
        let [a, b, c, d, e, f] = self.0;
        vec2(a * p.x + c * p.y + e, b * p.x + d * p.y + f)
    }

    /// What it does to a direction or an offset: all but the shift.
    pub fn apply_vector(&self, p: Vec2) -> Vec2 {
        let [a, b, c, d, ..] = self.0;
        vec2(a * p.x + c * p.y, b * p.x + d * p.y)
    }

    /// This map followed by another.
    pub fn then(&self, next: &Affine) -> Affine {
        let [a, b, c, d, e, f] = self.0;
        let [na, nb, nc, nd, ne, nf] = next.0;
        Affine([na * a + nc * b, nb * a + nd * b, na * c + nc * d, nb * c + nd * d, na * e + nc * f + ne, nb * e + nd * f + nf])
    }

    fn determinant(&self) -> f32 {
        self.0[0] * self.0[3] - self.0[1] * self.0[2]
    }

    /// The map that undoes this one, unless it flattens the plane.
    pub fn inverse(&self) -> Option<Affine> {
        let det = self.determinant();
        if det.abs() < 1e-12 || !det.is_finite() {
            return None;
        }
        let [a, b, c, d, e, f] = self.0;
        Some(Affine([d / det, -b / det, -c / det, a / det, (c * f - d * e) / det, (b * e - a * f) / det]))
    }

    /// How much it lengthens things, taking one direction with another.
    pub fn stretch(&self) -> f32 {
        self.determinant().abs().sqrt()
    }
}

// ------------------------------------------------------------------- paths

/// Which of a node's two control points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// Towards the node before.
    Before,
    /// Towards the node after.
    After,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub at: Pt,
    /// The control points either side, as offsets from the node. Zero
    /// makes that side leave the node straight for its neighbour.
    pub before: Pt,
    pub after: Pt,
    /// The two control points are kept in one line through the node, so
    /// that the path runs through it without a corner.
    pub smooth: bool,
}

impl Node {
    pub fn corner(at: Vec2) -> Node {
        Node { at: pt(at), ..Node::default() }
    }

    /// A node the path runs smoothly through, leaving along `after` and
    /// arriving from the opposite way.
    pub fn smooth(at: Vec2, after: Vec2) -> Node {
        Node { at: pt(at), before: pt(-after), after: pt(after), smooth: true }
    }

    pub fn handle(&self, side: Side) -> Vec2 {
        match side {
            Side::Before => v(self.before),
            Side::After => v(self.after),
        }
    }

    pub fn pos(&self) -> Vec2 {
        v(self.at)
    }

    pub fn set_pos(&mut self, at: Vec2) {
        self.at = pt(at);
    }

    /// Whether the path leaves the node in a corner: nothing keeps its
    /// two sides in line.
    pub fn is_corner(&self) -> bool {
        !self.smooth
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Path {
    pub nodes: Vec<Node>,
    /// The last node is joined to the first.
    pub closed: bool,
}

/// A point on the cubic curve with these four control points.
fn cubic(c: [Vec2; 4], t: f32) -> Vec2 {
    let u = 1.0 - t;
    c[0] * (u * u * u) + c[1] * (3.0 * u * u * t) + c[2] * (3.0 * u * t * t) + c[3] * (t * t * t)
}

impl Path {
    /// A straight-sided path through these points.
    pub fn polygon(points: &[Vec2], closed: bool) -> Path {
        Path { nodes: points.iter().map(|p| Node::corner(*p)).collect(), closed }
    }

    /// The box with `a` and `b` at opposite corners.
    pub fn rect(a: Vec2, b: Vec2) -> Path {
        let (min, max) = (a.min(b), a.max(b));
        Path::polygon(&[min, vec2(max.x, min.y), max, vec2(min.x, max.y)], true)
    }

    /// The oval that fits the box with `a` and `b` at opposite corners.
    pub fn ellipse(a: Vec2, b: Vec2) -> Path {
        // How far out the control points of a quarter circle sit.
        const K: f32 = 0.552_284_8;
        let (c, r) = ((a + b) * 0.5, ((b - a) * 0.5).abs());
        let nodes = vec![
            Node::smooth(c - vec2(0.0, r.y), vec2(r.x * K, 0.0)),
            Node::smooth(c + vec2(r.x, 0.0), vec2(0.0, r.y * K)),
            Node::smooth(c + vec2(0.0, r.y), vec2(-r.x * K, 0.0)),
            Node::smooth(c - vec2(r.x, 0.0), vec2(0.0, -r.y * K)),
        ];
        Path { nodes, closed: true }
    }

    /// How many curves join the nodes.
    pub fn segments(&self) -> usize {
        match self.nodes.len() {
            0 | 1 => 0,
            n if self.closed => n,
            n => n - 1,
        }
    }

    /// The control points of the curve from node `i` to the next.
    pub fn curve(&self, i: usize) -> [Vec2; 4] {
        let (a, b) = (self.nodes[i], self.nodes[(i + 1) % self.nodes.len()]);
        [v(a.at), v(a.at) + v(a.after), v(b.at) + v(b.before), v(b.at)]
    }

    /// The path as straight pieces, none further than `tolerance` from
    /// the curve. A closed path does not repeat its first point.
    pub fn flatten(&self, tolerance: f32) -> Vec<Vec2> {
        let mut out = Vec::new();
        let Some(first) = self.nodes.first() else { return out };
        out.push(v(first.at));
        for i in 0..self.segments() {
            let c = self.curve(i);
            // A side with no control points pulled out is one straight
            // piece. Otherwise how far the curve bends away from its
            // chord decides how many it takes.
            let straight = c[0] == c[1] && c[2] == c[3];
            let bend = (c[0] - c[1] * 2.0 + c[2]).length().max((c[1] - c[2] * 2.0 + c[3]).length());
            let steps = if straight { 1 } else { ((0.75 * bend / tolerance.max(1e-4)).sqrt().ceil() as usize).clamp(1, 400) };
            for k in 1..=steps {
                out.push(if k == steps { c[3] } else { cubic(c, k as f32 / steps as f32) });
            }
        }
        if self.closed && out.len() > 1 {
            out.pop();
        }
        out
    }

    /// The place on the path nearest a point: which curve, how far along
    /// it (0 to 1), and how far away.
    pub fn nearest(&self, p: Vec2) -> Option<(usize, f32, f32)> {
        let mut best: Option<(usize, f32, f32)> = None;
        for i in 0..self.segments() {
            let c = self.curve(i);
            let far = |t: f32| (cubic(c, t) - p).length();
            // A coarse look along the curve, then a closer one about the best of it.
            let mut t = (0..=32).map(|k| k as f32 / 32.0).min_by(|a, b| far(*a).total_cmp(&far(*b))).unwrap_or(0.0);
            let mut step = 1.0 / 32.0;
            for _ in 0..16 {
                step *= 0.5;
                for cand in [t - step, t + step] {
                    let cand = cand.clamp(0.0, 1.0);
                    if far(cand) < far(t) {
                        t = cand;
                    }
                }
            }
            if best.is_none_or(|b| far(t) < b.2) {
                best = Some((i, t, far(t)));
            }
        }
        best
    }

    /// Put a node on curve `segment` at `t` along it without changing the
    /// path's shape. Gives the new node's index.
    pub fn insert(&mut self, segment: usize, t: f32) -> usize {
        let n = self.nodes.len();
        let (i, j) = (segment, (segment + 1) % n);
        let c = self.curve(segment);
        let t = t.clamp(0.02, 0.98);
        let mix = |a: Vec2, b: Vec2| a + (b - a) * t;
        let (ab, bc, cd) = (mix(c[0], c[1]), mix(c[1], c[2]), mix(c[2], c[3]));
        let (abc, bcd) = (mix(ab, bc), mix(bc, cd));
        let at = mix(abc, bcd);
        let straight = self.nodes[i].after == [0.0; 2] && self.nodes[j].before == [0.0; 2];
        self.nodes[i].after = pt(ab - c[0]);
        self.nodes[j].before = pt(cd - c[3]);
        let node = if straight { Node::corner(at) } else { Node { at: pt(at), before: pt(abc - at), after: pt(bcd - at), smooth: true } };
        if straight {
            self.nodes[i].after = [0.0; 2];
            self.nodes[j].before = [0.0; 2];
        }
        self.nodes.insert(i + 1, node);
        i + 1
    }

    /// Take a node out. A path needs two to be anything.
    pub fn remove(&mut self, i: usize) -> bool {
        if self.nodes.len() <= 2 || i >= self.nodes.len() {
            return false;
        }
        self.nodes.remove(i);
        true
    }

    /// Move one of a node's control points. On a smooth node the other
    /// turns to stay in line with it, keeping its own length, or takes
    /// the same length too if `mirror` is asked for.
    pub fn set_handle(&mut self, i: usize, side: Side, to: Vec2, mirror: bool) {
        let node = &mut self.nodes[i];
        let (moved, other) = match side {
            Side::Before => (&mut node.before, &mut node.after),
            Side::After => (&mut node.after, &mut node.before),
        };
        *moved = pt(to);
        if node.smooth && to.length() > 1e-6 {
            let length = if mirror { to.length() } else { v(*other).length() };
            *other = pt(-to.normalized() * length);
        }
    }

    /// Make a corner of a smooth node, or run the path smoothly through
    /// a corner: its control points then lie along the line between its
    /// neighbours, a third of the way to each.
    pub fn toggle_smooth(&mut self, i: usize) {
        let n = self.nodes.len();
        if self.nodes[i].smooth || self.nodes[i].before != [0.0; 2] || self.nodes[i].after != [0.0; 2] {
            self.nodes[i] = Node::corner(v(self.nodes[i].at));
            return;
        }
        let at = v(self.nodes[i].at);
        let ends = !self.closed && (i == 0 || i + 1 == n);
        let before = if i == 0 && !self.closed { at } else { v(self.nodes[(i + n - 1) % n].at) };
        let after = if i + 1 == n && !self.closed { at } else { v(self.nodes[(i + 1) % n].at) };
        let along = after - before;
        if along.length() < 1e-6 || (ends && n < 2) {
            return;
        }
        let dir = along.normalized();
        self.nodes[i].before = pt(-dir * (before - at).length() / 3.0);
        self.nodes[i].after = pt(dir * (after - at).length() / 3.0);
        self.nodes[i].smooth = true;
    }
}

// ----------------------------------------------------------------- objects

/// How a shape is painted. Colours are held as the pickers give them:
/// sRGB numbers that may run past 0 and 1 for colours sRGB has not got.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Style {
    pub fill: Option<[f32; 4]>,
    pub stroke: Option<[f32; 4]>,
    /// The outline's width, in the object's own units.
    pub width: f32,
}

impl Default for Style {
    fn default() -> Self {
        Self { fill: Some([0.0, 0.0, 0.0, 1.0]), stroke: None, width: 4.0 }
    }
}

/// A colour from the numbers a style holds it as.
pub fn rgba(c: [f32; 4]) -> Rgba {
    Rgba { r: c[0], g: c[1], b: c[2], a: c[3] }
}

/// The numbers a style holds a colour as.
pub fn numbers(c: Rgba) -> [f32; 4] {
    [c.r, c.g, c.b, c.a]
}

impl Style {
    pub fn new(fill: Option<Rgba>, stroke: Option<Rgba>, width: f32) -> Style {
        Style { fill: fill.map(numbers), stroke: stroke.map(numbers), width }
    }

    pub fn fill(&self) -> Option<Rgba> {
        self.fill.map(rgba)
    }

    pub fn stroke(&self) -> Option<Rgba> {
        self.stroke.filter(|_| self.width > 0.05).map(rgba)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    Path(Path),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Object {
    pub id: u64,
    /// From the object's own coordinates to the image's.
    pub matrix: Affine,
    pub style: Style,
    pub kind: Kind,
}

/// Lines in the image's coordinates, each closed or open.
pub type Lines = Vec<(Vec<Vec2>, bool)>;

/// The box round an object in its own coordinates, as it lies on the
/// image: a parallelogram once the object has been turned or sheared.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// Left, top, right and bottom, in the object's own coordinates.
    pub own: [f32; 4],
    pub matrix: Affine,
}

/// Where the eight handles of a frame sit on its box: the corners, clockwise
/// from the top left, then the middles of the sides, clockwise from the top.
pub const HANDLES: [[f32; 2]; 8] = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.5, 0.0], [1.0, 0.5], [0.5, 1.0], [0.0, 0.5]];

impl Frame {
    /// A place on the box in the object's own coordinates: `(0, 0)` is
    /// its top left corner and `(1, 1)` its bottom right.
    pub fn own_point(&self, u: f32, v: f32) -> Vec2 {
        let [x0, y0, x1, y1] = self.own;
        vec2(x0 + (x1 - x0) * u, y0 + (y1 - y0) * v)
    }

    /// The same place on the image.
    pub fn point(&self, u: f32, v: f32) -> Vec2 {
        self.matrix.apply(self.own_point(u, v))
    }

    /// The corners on the image, clockwise from the top left.
    pub fn corners(&self) -> [Vec2; 4] {
        [self.point(0.0, 0.0), self.point(1.0, 0.0), self.point(1.0, 1.0), self.point(0.0, 1.0)]
    }

    pub fn centre(&self) -> Vec2 {
        self.point(0.5, 0.5)
    }

    /// The matrix of the object once handle `handle` has been pulled from
    /// where the pointer took hold of it, `from`, to `to` (both on the
    /// image). The opposite handle stays put, or the middle if `centred`;
    /// `even` scales both ways alike.
    pub fn pulled(&self, handle: usize, from: Vec2, to: Vec2, even: bool, centred: bool) -> Affine {
        let Some(back) = self.matrix.inverse() else { return self.matrix };
        let [u, v] = HANDLES[handle % 8];
        let grip = self.own_point(u, v);
        let pivot = if centred { self.own_point(0.5, 0.5) } else { self.own_point(1.0 - u, 1.0 - v) };
        let now = grip + back.apply(to) - back.apply(from);
        // How much longer the way from the pivot has become, each way.
        let factor = |grip: f32, pivot: f32, now: f32, free: bool| {
            if !free || (grip - pivot).abs() < 1e-6 {
                return None;
            }
            let k = (now - pivot) / (grip - pivot);
            // Never quite flat: there would be no way back.
            Some(if k.abs() < 1e-3 { 1e-3_f32.copysign(k) } else { k })
        };
        let (mut kx, mut ky) = (factor(grip.x, pivot.x, now.x, u != 0.5), factor(grip.y, pivot.y, now.y, v != 0.5));
        if even {
            let k = match (kx, ky) {
                (Some(a), Some(b)) => Some(if a.abs() >= b.abs() { a.abs() } else { b.abs() }),
                (a, b) => a.or(b).map(f32::abs),
            };
            if let Some(k) = k {
                (kx, ky) = (Some(k.copysign(kx.unwrap_or(1.0))), Some(k.copysign(ky.unwrap_or(1.0))));
            }
        }
        Affine::about(pivot, Affine::scale(kx.unwrap_or(1.0), ky.unwrap_or(1.0))).then(&self.matrix)
    }
}

impl Object {
    pub fn path(&self) -> Option<&Path> {
        match &self.kind {
            Kind::Path(path) => Some(path),
        }
    }

    pub fn path_mut(&mut self) -> Option<&mut Path> {
        match &mut self.kind {
            Kind::Path(path) => Some(path),
        }
    }

    /// The object's lines in its own coordinates, fine enough for the
    /// size the matrix shows them at.
    fn own_lines(&self) -> Lines {
        let tolerance = TOLERANCE / self.matrix.stretch().max(1e-3);
        match &self.kind {
            Kind::Path(path) => vec![(path.flatten(tolerance), path.closed)],
        }
    }

    /// The box round the object's lines in its own coordinates, and the
    /// matrix that puts it on the image. `None` if there is nothing of it.
    pub fn frame(&self) -> Option<Frame> {
        let mut b = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        for p in self.own_lines().iter().flat_map(|(line, _)| line) {
            b = [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)];
        }
        (b[0] <= b[2]).then_some(Frame { own: b, matrix: self.matrix })
    }

    /// The object's lines as they lie on the image.
    pub fn lines(&self) -> Lines {
        let mut lines = self.own_lines();
        for (line, _) in &mut lines {
            for p in line {
                *p = self.matrix.apply(*p);
            }
        }
        lines
    }

    /// Whether a point of the image is on the object: inside it if it is
    /// filled, or within `slack` of its outline.
    pub fn hit(&self, p: Vec2, slack: f32) -> bool {
        let reach = slack + if self.style.stroke().is_some() { self.style.width * 0.5 * self.matrix.stretch() } else { 0.0 };
        let mut turns = 0;
        for (line, closed) in self.lines() {
            let n = line.len();
            for i in 0..n {
                let last = i + 1 == n;
                let (a, b) = (line[i], line[(i + 1) % n]);
                if !(last && !closed) && distance_to_segment(p, a, b) <= reach {
                    return true;
                }
                // Filling closes what is open.
                if (a.y <= p.y) != (b.y <= p.y) {
                    let x = a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x);
                    if x > p.x {
                        turns += if b.y > a.y { 1 } else { -1 };
                    }
                }
            }
        }
        self.style.fill.is_some() && turns != 0
    }
}

fn distance_to_segment(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let t = if ab.length_sq() < 1e-12 { 0.0 } else { ((p - a).dot(ab) / ab.length_sq()).clamp(0.0, 1.0) };
    (p - (a + ab * t)).length()
}

/// What a vector layer holds: its objects, bottom first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Vector {
    pub objects: Vec<Object>,
    next_id: u64,
}

impl Vector {
    /// Put an object on top, and say what it is known by.
    pub fn add(&mut self, kind: Kind, style: Style, matrix: Affine) -> u64 {
        self.next_id += 1;
        self.objects.push(Object { id: self.next_id, matrix, style, kind });
        self.next_id
    }

    pub fn get(&self, id: u64) -> Option<&Object> {
        self.objects.iter().find(|o| o.id == id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut Object> {
        self.objects.iter_mut().find(|o| o.id == id)
    }

    pub fn remove(&mut self, id: u64) -> Option<Object> {
        let at = self.objects.iter().position(|o| o.id == id)?;
        Some(self.objects.remove(at))
    }

    /// Another of the same, on top of the rest.
    pub fn duplicate(&mut self, id: u64) -> Option<u64> {
        let mut copy = self.get(id)?.clone();
        self.next_id += 1;
        copy.id = self.next_id;
        self.objects.push(copy);
        Some(self.next_id)
    }

    /// Move an object one place up or down the pile. False at the end of it.
    pub fn reorder(&mut self, id: u64, up: bool) -> bool {
        let Some(at) = self.objects.iter().position(|o| o.id == id) else { return false };
        let to = if up { at + 1 } else { at.wrapping_sub(1) };
        if to >= self.objects.len() {
            return false;
        }
        self.objects.swap(at, to);
        true
    }

    /// The topmost object at a point of the image.
    pub fn hit(&self, p: Vec2, slack: f32) -> Option<u64> {
        self.objects.iter().rev().find(|o| o.hit(p, slack)).map(|o| o.id)
    }

    /// Move everything as the image itself is moved, scaled or turned.
    pub fn transform(&mut self, m: &Affine) {
        for object in &mut self.objects {
            object.matrix = object.matrix.then(m);
        }
    }

    /// The objects as pixels on an image of this size, in its colours.
    pub fn render(&self, width: i32, height: i32, space: &ColorSpace) -> TileLayer {
        let mut out = TileLayer::new(width, height);
        for object in &self.objects {
            let lines = object.lines();
            if let Some(color) = object.style.fill() {
                let mut edges = Edges::default();
                for (line, _) in &lines {
                    edges.polygon(line);
                }
                edges.paint(&mut out, paint_of(color, space));
            }
            if let Some(color) = object.style.stroke() {
                let mut edges = Edges::default();
                for (line, closed) in object.own_lines() {
                    stroke(&line, closed, object.style.width * 0.5, &object.matrix, &mut edges);
                }
                edges.paint(&mut out, paint_of(color, space));
            }
        }
        out
    }
}

/// A picker's colour as paint for an image: premultiplied, in its numbers.
fn paint_of(color: Rgba, space: &ColorSpace) -> Pf {
    let alpha = color.a.clamp(0.0, 1.0);
    space.color_from_srgb(Rgba { a: 1.0, ..color }).premul(alpha)
}

// ------------------------------------------------------------ outlines

/// The outline of a line drawn `2 × half` wide with round joins and ends,
/// as polygons that all wind the same way so that filling them fills
/// their union. Worked out in the object's own coordinates and then put
/// through its matrix, so a squashed object has a squashed outline.
fn stroke(line: &[Vec2], closed: bool, half: f32, matrix: &Affine, out: &mut Edges) {
    // Runs of one point twice over have no direction.
    let mut points: Vec<Vec2> = Vec::with_capacity(line.len());
    for p in line {
        if points.last().is_none_or(|q| (*p - *q).length_sq() > 1e-10) {
            points.push(*p);
        }
    }
    if closed && points.len() > 1 && (points[0] - points[points.len() - 1]).length_sq() <= 1e-10 {
        points.pop();
    }
    let tolerance = TOLERANCE / matrix.stretch().max(1e-3);
    // The angle a piece of arc may span and stay within the tolerance.
    let step = 2.0 * (1.0 - (tolerance / half.max(tolerance)).min(1.0)).acos().max(0.05);
    let mut emit = |polygon: &[Vec2]| {
        let mapped: Vec<Vec2> = polygon.iter().map(|p| matrix.apply(*p)).collect();
        out.polygon_wound(&mapped);
    };
    // Part of a disc about `c`, from the direction of `from` round by `sweep`.
    let fan = |c: Vec2, from: Vec2, sweep: f32, emit: &mut dyn FnMut(&[Vec2])| {
        let pieces = ((sweep.abs() / step).ceil() as usize).max(1);
        let mut polygon = vec![c];
        for k in 0..=pieces {
            let (s, co) = (sweep * k as f32 / pieces as f32).sin_cos();
            polygon.push(c + vec2(from.x * co - from.y * s, from.x * s + from.y * co));
        }
        emit(&polygon);
    };
    let n = points.len();
    if n == 0 {
        return;
    }
    if n == 1 {
        return fan(points[0], vec2(half, 0.0), std::f32::consts::TAU, &mut emit);
    }
    let pieces = if closed { n } else { n - 1 };
    let side = |i: usize| {
        let d = (points[(i + 1) % n] - points[i]).normalized();
        vec2(-d.y, d.x) * half
    };
    for i in 0..pieces {
        let (p, q, s) = (points[i], points[(i + 1) % n], side(i));
        emit(&[p + s, q + s, q - s, p - s]);
    }
    // Where two pieces meet, the wedge between them on the outer side.
    let joins = if closed { 0..n } else { 1..n - 1 };
    for i in joins {
        let (s0, s1) = (side((i + n - 1) % n), side(i));
        let turn = cross(s0, s1).atan2(s0.dot(s1));
        if turn.abs() < 1e-3 {
            continue;
        }
        // Turning one way leaves the gap on the other side.
        let from = if turn > 0.0 { -s0 } else { s0 };
        fan(points[i], from, turn, &mut emit);
    }
    if !closed {
        let half_turn = std::f32::consts::PI;
        fan(points[0], side(0), half_turn, &mut emit);
        fan(points[n - 1], -side(n - 2), half_turn, &mut emit);
    }
}

// ----------------------------------------------------------- rasteriser

/// The edges of shapes to fill: directed straight pieces, in pixels.
/// Where edges wind round a point more one way than the other, it is
/// inside.
#[derive(Default)]
pub struct Edges {
    edges: Vec<[Vec2; 2]>,
}

/// Rows worked at a time, to keep the working memory small.
const BAND: i32 = 64;

impl Edges {
    /// Add a closed outline, wound as it is given.
    pub fn polygon(&mut self, points: &[Vec2]) {
        let n = points.len();
        if n < 3 {
            return;
        }
        for i in 0..n {
            self.edges.push([points[i], points[(i + 1) % n]]);
        }
    }

    /// Add a closed outline wound one way whatever way it is given, so
    /// that overlapping ones add up instead of cancelling.
    fn polygon_wound(&mut self, points: &[Vec2]) {
        let n = points.len();
        let area: f32 = (0..n).map(|i| cross(points[i], points[(i + 1) % n])).sum();
        if area >= 0.0 {
            self.polygon(points);
        } else {
            let reversed: Vec<Vec2> = points.iter().rev().copied().collect();
            self.polygon(&reversed);
        }
    }

    /// The whole pixels the shapes touch.
    fn bounds(&self) -> IRect {
        let mut b = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        for p in self.edges.iter().flatten() {
            if p.x.is_finite() && p.y.is_finite() {
                b = [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)];
            }
        }
        if b[0] > b[2] { IRect::EMPTY } else { IRect::covering(b[0], b[1], b[2], b[3]) }
    }

    /// How much of each pixel of `area` is inside, a row at a time:
    /// `row(y, cover)` gets the row's pixels from left to right.
    pub fn cover(&self, area: IRect, mut row: impl FnMut(i32, &[f32])) {
        if area.is_empty() {
            return;
        }
        let w = area.width() as usize;
        let stride = w + 2;
        let bands = ((area.height() + BAND - 1) / BAND) as usize;
        // Which edges cross which band.
        let mut crossing: Vec<Vec<u32>> = vec![Vec::new(); bands];
        for (i, [a, b]) in self.edges.iter().enumerate() {
            if !(a.x.is_finite() && a.y.is_finite() && b.x.is_finite() && b.y.is_finite()) || a.y == b.y {
                continue;
            }
            let (top, bottom) = (a.y.min(b.y) - area.y0 as f32, a.y.max(b.y) - area.y0 as f32);
            if bottom <= 0.0 || top >= area.height() as f32 {
                continue;
            }
            let first = (top.max(0.0) as i32 / BAND) as usize;
            let last = (((bottom.ceil() as i32 - 1).max(0)) / BAND) as usize;
            for band in crossing.iter_mut().take(last.min(bands - 1) + 1).skip(first) {
                band.push(i as u32);
            }
        }
        let mut acc = vec![0.0_f32; stride * BAND as usize];
        let mut cover = vec![0.0_f32; w];
        for (band, edges) in crossing.iter().enumerate() {
            let y0 = area.y0 + band as i32 * BAND;
            let rows = (area.y1 - y0).min(BAND) as usize;
            if edges.is_empty() {
                continue;
            }
            acc[..stride * rows].fill(0.0);
            let origin = vec2(area.x0 as f32, y0 as f32);
            for &i in edges {
                let [a, b] = self.edges[i as usize];
                accumulate(&mut acc, stride, rows, a - origin, b - origin);
            }
            for r in 0..rows {
                let mut sum = 0.0;
                for (c, a) in cover.iter_mut().zip(&acc[r * stride..]) {
                    sum += a;
                    *c = sum.abs().min(1.0);
                }
                row(y0 + r as i32, &cover);
            }
        }
    }

    /// Lay a colour over a layer wherever the shapes are, and say where
    /// that was.
    pub fn paint(&self, out: &mut TileLayer, color: Pf) -> IRect {
        let area = self.bounds().intersect(out.bounds());
        if area.is_empty() || color[3] <= 0.0 {
            return IRect::EMPTY;
        }
        let mut pixels: Vec<Pf> = Vec::new();
        self.cover(area, |y, cover| {
            let Some(first) = cover.iter().position(|c| *c > 0.0) else { return };
            let last = cover.iter().rposition(|c| *c > 0.0).unwrap_or(first);
            let rect = IRect::new(area.x0 + first as i32, y, area.x0 + last as i32 + 1, y + 1);
            out.read_rect(rect, &mut pixels);
            for (p, c) in pixels.iter_mut().zip(&cover[first..=last]) {
                let keep = 1.0 - color[3] * c;
                *p = [color[0] * c + p[0] * keep, color[1] * c + p[1] * keep, color[2] * c + p[2] * keep, color[3] * c + p[3] * keep];
            }
            out.write_rect(rect, &pixels, rect);
        });
        out.compact(area);
        area
    }
}

/// Add one edge's share to the running sums of a band of rows. Each row
/// of `acc` holds, pixel by pixel, the change in how much is inside from
/// the pixel before: summing along a row gives the cover. `a` and `b` are
/// in pixels from the band's top left; a row is `stride - 2` pixels wide.
fn accumulate(acc: &mut [f32], stride: usize, rows: usize, a: Vec2, b: Vec2) {
    let (dir, a, b) = if a.y < b.y { (1.0, a, b) } else { (-1.0, b, a) };
    let (top, bottom) = (a.y.max(0.0), b.y.min(rows as f32));
    if top >= bottom {
        return;
    }
    let w = (stride - 2) as f32;
    let slope = (b.x - a.x) / (b.y - a.y);
    let mut x = a.x + (top - a.y) * slope;
    for r in (top as usize)..(bottom.ceil() as usize).min(rows) {
        let dy = ((r + 1) as f32).min(bottom) - (r as f32).max(top);
        let next = x + slope * dy;
        let row = &mut acc[r * stride..(r + 1) * stride];
        let (mut left, mut right) = if x < next { (x, next) } else { (next, x) };
        let mut d = dy * dir;
        x = next;
        // What lies left of the row counts for every pixel of it; what
        // lies right of it for none.
        if right <= 0.0 {
            row[0] += d;
            continue;
        }
        if left >= w {
            continue;
        }
        let span = right - left;
        if left < 0.0 {
            let part = d * (-left / span);
            row[0] += part;
            d -= part;
            left = 0.0;
        }
        if right > w {
            d -= d * ((right - w) / span);
            right = w;
        }
        let (first, last) = (left.floor(), right.ceil());
        let (i, j) = (first as usize, last as usize);
        if j <= i + 1 {
            // Within one pixel: it is inside to the right of the edge.
            let mid = 0.5 * (left + right) - first;
            row[i] += d - d * mid;
            row[i + 1] += d * mid;
        } else {
            let s = 1.0 / (right - left);
            let from = left - first;
            let a0 = 0.5 * s * (1.0 - from) * (1.0 - from);
            let to = right - last + 1.0;
            let am = 0.5 * s * to * to;
            row[i] += d * a0;
            if j == i + 2 {
                row[i + 1] += d * (1.0 - a0 - am);
            } else {
                let a1 = s * (1.5 - from);
                row[i + 1] += d * (a1 - a0);
                for cell in &mut row[i + 2..j - 1] {
                    *cell += d * s;
                }
                let a2 = a1 + (j - i - 3) as f32 * s;
                row[j - 1] += d * (1.0 - a2 - am);
            }
            row[j] += d * am;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(layer: &TileLayer, x: i32, y: i32) -> f32 {
        layer.get(x, y)[3] as f32 / 65535.0
    }

    fn one(kind: Kind, style: Style, matrix: Affine) -> Vector {
        let mut vector = Vector::default();
        vector.add(kind, style, matrix);
        vector
    }

    fn filled() -> Style {
        Style::new(Some(Rgba::BLACK), None, 0.0)
    }

    fn outlined(width: f32) -> Style {
        Style::new(None, Some(Rgba::BLACK), width)
    }

    #[test]
    fn matrices_compose_and_invert() {
        let m = Affine::scale(2.0, 3.0).then(&Affine::rotate(0.5)).then(&Affine::translate(vec2(10.0, -4.0)));
        let p = vec2(3.0, 7.0);
        let by_hand = Affine::translate(vec2(10.0, -4.0)).apply(Affine::rotate(0.5).apply(Affine::scale(2.0, 3.0).apply(p)));
        assert!((m.apply(p) - by_hand).length() < 1e-4);
        assert!((m.inverse().unwrap().apply(m.apply(p)) - p).length() < 1e-4);
        assert!((m.stretch() - 6f32.sqrt()).abs() < 1e-4);
        assert!(Affine::scale(0.0, 1.0).inverse().is_none());
        // A quarter turn about a point leaves the point where it is.
        let turn = Affine::about(vec2(5.0, 5.0), Affine::rotate(std::f32::consts::FRAC_PI_2));
        assert!((turn.apply(vec2(5.0, 5.0)) - vec2(5.0, 5.0)).length() < 1e-5);
        assert!((turn.apply(vec2(6.0, 5.0)) - vec2(5.0, 6.0)).length() < 1e-5);
    }

    #[test]
    fn a_box_is_filled_to_its_edges_and_no_further() {
        let vector = one(Kind::Path(Path::rect(vec2(10.0, 20.0), vec2(50.5, 40.0))), filled(), Affine::IDENTITY);
        let layer = vector.render(100, 80, &ColorSpace::srgb());
        assert_eq!((alpha(&layer, 10, 20), alpha(&layer, 49, 39), alpha(&layer, 30, 30)), (1.0, 1.0, 1.0));
        assert_eq!((alpha(&layer, 9, 30), alpha(&layer, 30, 19), alpha(&layer, 30, 40), alpha(&layer, 51, 30)), (0.0, 0.0, 0.0, 0.0));
        // The right edge is half way across a pixel.
        assert!((alpha(&layer, 50, 30) - 0.5).abs() < 0.01);
        assert_eq!(layer.content_bounds(), IRect::new(10, 20, 51, 40));
    }

    #[test]
    fn an_oval_has_the_area_of_an_oval() {
        let vector = one(Kind::Path(Path::ellipse(vec2(20.0, 30.0), vec2(180.0, 130.0))), filled(), Affine::IDENTITY);
        let layer = vector.render(200, 160, &ColorSpace::srgb());
        let area: f32 = (0..160).flat_map(|y| (0..200).map(move |x| (x, y))).map(|(x, y)| alpha(&layer, x, y)).sum();
        let exact = std::f32::consts::PI * 80.0 * 50.0;
        assert!((area - exact).abs() / exact < 0.002, "{area} against {exact}");
        assert_eq!((alpha(&layer, 100, 80), alpha(&layer, 22, 32)), (1.0, 0.0));
    }

    #[test]
    fn shapes_that_run_off_the_image_are_cut_at_its_edge() {
        // A box over the left, top, right and bottom edges alike.
        let vector = one(Kind::Path(Path::rect(vec2(-500.0, -30.0), vec2(700.0, 300.0))), filled(), Affine::IDENTITY);
        let layer = vector.render(130, 90, &ColorSpace::srgb());
        assert!((0..90).all(|y| (0..130).all(|x| alpha(&layer, x, y) == 1.0)));
        // A slanted edge that crosses the left side part of the way down.
        let wedge = Path::polygon(&[vec2(-40.0, 0.0), vec2(40.0, 80.0), vec2(-40.0, 80.0)], true);
        let layer = one(Kind::Path(wedge), filled(), Affine::IDENTITY).render(100, 100, &ColorSpace::srgb());
        assert_eq!((alpha(&layer, 0, 20), alpha(&layer, 0, 60), alpha(&layer, 30, 60), alpha(&layer, 30, 75)), (0.0, 1.0, 0.0, 1.0));
        // One wholly off the image leaves nothing, and nothing goes wrong.
        let away = one(Kind::Path(Path::rect(vec2(300.0, 10.0), vec2(400.0, 50.0))), filled(), Affine::IDENTITY);
        assert!(away.render(100, 100, &ColorSpace::srgb()).is_blank());
    }

    #[test]
    fn outlines_are_as_wide_as_asked_with_round_joins_and_ends() {
        let line = Path::polygon(&[vec2(30.0, 50.0), vec2(100.0, 50.0), vec2(100.0, 120.0)], false);
        let layer = one(Kind::Path(line), outlined(10.0), Affine::IDENTITY).render(160, 160, &ColorSpace::srgb());
        // Five pixels either side of the line, and nothing beyond.
        assert_eq!((alpha(&layer, 60, 46), alpha(&layer, 60, 54), alpha(&layer, 60, 44), alpha(&layer, 60, 56)), (1.0, 1.0, 0.0, 0.0));
        // The pieces overlap at the corner without cancelling, and the
        // outer side of it is rounded off.
        assert_eq!((alpha(&layer, 100, 50), alpha(&layer, 102, 48)), (1.0, 1.0));
        assert_eq!(alpha(&layer, 104, 45), 0.0);
        // Round ends reach half the width past the end points.
        assert_eq!((alpha(&layer, 27, 50), alpha(&layer, 100, 123), alpha(&layer, 24, 50)), (1.0, 1.0, 0.0));
        assert_eq!(alpha(&layer, 25, 46), 0.0);
        // A closed one has no ends, and a hole in the middle.
        let ring = one(Kind::Path(Path::ellipse(vec2(20.0, 20.0), vec2(120.0, 120.0))), outlined(6.0), Affine::IDENTITY);
        let layer = ring.render(140, 140, &ColorSpace::srgb());
        assert_eq!((alpha(&layer, 70, 20), alpha(&layer, 70, 70), alpha(&layer, 70, 15)), (1.0, 0.0, 0.0));
        let area: f32 = (0..140).flat_map(|y| (0..140).map(move |x| (x, y))).map(|(x, y)| alpha(&layer, x, y)).sum();
        let exact = std::f32::consts::PI * (53.0 * 53.0 - 47.0 * 47.0);
        assert!((area - exact).abs() / exact < 0.01, "{area} against {exact}");
    }

    #[test]
    fn the_matrix_places_scales_and_mirrors() {
        let shape = Kind::Path(Path::rect(vec2(0.0, 0.0), vec2(10.0, 10.0)));
        let m = Affine::scale(-3.0, 2.0).then(&Affine::translate(vec2(60.0, 20.0)));
        let vector = one(shape.clone(), Style::new(Some(Rgba::BLACK), Some(Rgba::BLACK), 2.0), m);
        let layer = vector.render(100, 80, &ColorSpace::srgb());
        // The box runs from 30 to 60 across and 20 to 40 down; its outline,
        // squashed with it, is 3 wide at the sides and 2 above and below.
        assert_eq!(layer.content_bounds(), IRect::new(27, 18, 63, 42));
        // Its frame is the box itself, without the outline.
        let frame = vector.objects[0].frame().unwrap();
        assert_eq!((frame.point(0.0, 0.0), frame.point(1.0, 1.0)), (vec2(60.0, 20.0), vec2(30.0, 40.0)));
        // Transforming the layer moves what is on it.
        let mut moved = vector.clone();
        moved.transform(&Affine::translate(vec2(5.0, 30.0)));
        assert_eq!(moved.render(100, 80, &ColorSpace::srgb()).content_bounds(), IRect::new(32, 48, 68, 72));
    }

    #[test]
    fn a_frames_handles_scale_from_the_far_side() {
        // A box 40 by 20, turned a quarter and put down at (100, 50).
        let shape = Kind::Path(Path::rect(vec2(0.0, 0.0), vec2(40.0, 20.0)));
        let m = Affine::rotate(std::f32::consts::FRAC_PI_2).then(&Affine::translate(vec2(100.0, 50.0)));
        let vector = one(shape, filled(), m);
        let frame = vector.objects[0].frame().unwrap();
        assert_eq!(frame.own, [0.0, 0.0, 40.0, 20.0]);
        let near = |a: Vec2, b: Vec2| (a - b).length() < 1e-3;
        // Its own x axis points down the image, its y axis to the left.
        assert!(near(frame.point(0.0, 0.0), vec2(100.0, 50.0)) && near(frame.point(1.0, 0.0), vec2(100.0, 90.0)));
        assert!(near(frame.point(1.0, 1.0), vec2(80.0, 90.0)) && near(frame.centre(), vec2(90.0, 70.0)));

        // Pulling the bottom right handle away doubles the box; the top left stays.
        let grip = frame.point(1.0, 1.0);
        let pulled = Frame { matrix: frame.pulled(2, grip, vec2(60.0, 130.0), false, false), ..frame };
        assert!(near(pulled.point(0.0, 0.0), vec2(100.0, 50.0)) && near(pulled.point(1.0, 1.0), vec2(60.0, 130.0)));
        // Taking hold a little off the handle does not make it jump.
        let off = grip + vec2(3.0, -2.0);
        assert!(near(Frame { matrix: frame.pulled(2, off, off, false, false), ..frame }.point(1.0, 1.0), grip));
        // A side handle changes one way only, however the pointer wanders.
        let side = Frame { matrix: frame.pulled(5, frame.point(1.0, 0.5), vec2(70.0, 110.0), false, false), ..frame };
        assert!(near(side.point(0.0, 0.0), vec2(100.0, 50.0)) && near(side.point(1.0, 1.0), vec2(80.0, 110.0)));
        // About the middle, both sides move; evenly, both ways grow alike.
        let both = Frame { matrix: frame.pulled(5, frame.point(1.0, 0.5), vec2(90.0, 110.0), false, true), ..frame };
        assert!(near(both.point(0.0, 0.0), vec2(100.0, 30.0)) && near(both.point(1.0, 1.0), vec2(80.0, 110.0)));
        let even = Frame { matrix: frame.pulled(2, grip, vec2(75.0, 130.0), true, false), ..frame };
        assert!(near(even.point(1.0, 1.0), vec2(60.0, 130.0)));
        // Past the far side the box is mirrored, and never quite flat.
        let over = frame.pulled(5, frame.point(1.0, 0.5), vec2(90.0, 30.0), false, false);
        assert!(near(Frame { matrix: over, ..frame }.point(1.0, 0.0), vec2(100.0, 30.0)));
        let flat = frame.pulled(5, frame.point(1.0, 0.5), vec2(90.0, 50.0), false, false);
        assert!(flat.inverse().is_some());
    }

    #[test]
    fn colours_go_on_in_the_images_own_numbers_one_over_another() {
        let mut vector = Vector::default();
        let red = Rgba::rgb(1.0, 0.0, 0.0);
        vector.add(Kind::Path(Path::rect(vec2(0.0, 0.0), vec2(40.0, 40.0))), Style::new(Some(red), None, 0.0), Affine::IDENTITY);
        let half_white = Rgba { a: 0.5, ..Rgba::WHITE };
        let top = vector.add(
            Kind::Path(Path::rect(vec2(20.0, 0.0), vec2(60.0, 40.0))),
            Style::new(Some(half_white), None, 0.0),
            Affine::IDENTITY,
        );
        let layer = vector.render(80, 40, &ColorSpace::srgb());
        assert_eq!(layer.get(10, 10), [65535, 0, 0, 65535]);
        let mixed = layer.get(30, 10);
        assert!(mixed[3] == 65535 && mixed[0] == 65535 && (mixed[1] as i32 - 32768).abs() < 3, "{mixed:?}");
        assert!((alpha(&layer, 50, 10) - 0.5).abs() < 0.001);
        // sRGB's red is not Display P3's.
        let p3 = vector.render(80, 40, &ColorSpace::standard(crate::colorspace::Standard::DisplayP3));
        assert!(p3.get(10, 10)[1] > 10_000);
        // The pile can be reordered, added to and taken from.
        assert!(vector.reorder(top, false) && !vector.reorder(top, false));
        assert_eq!(vector.render(80, 40, &ColorSpace::srgb()).get(30, 10), [65535, 0, 0, 65535]);
        let copy = vector.duplicate(top).unwrap();
        assert_eq!((vector.objects.len(), vector.objects[2].id), (3, copy));
        assert!(vector.remove(copy).is_some() && vector.get(copy).is_none() && vector.remove(copy).is_none());
    }

    #[test]
    fn objects_are_found_under_the_pointer() {
        let mut vector = Vector::default();
        let disc = vector.add(Kind::Path(Path::ellipse(vec2(10.0, 10.0), vec2(90.0, 90.0))), filled(), Affine::IDENTITY);
        let line = vector.add(Kind::Path(Path::polygon(&[vec2(0.0, 50.0), vec2(200.0, 50.0)], false)), outlined(6.0), Affine::IDENTITY);
        assert_eq!(vector.hit(vec2(50.0, 30.0), 2.0), Some(disc));
        // The line lies over the disc, and reaches three pixels either side.
        assert_eq!(vector.hit(vec2(50.0, 52.5), 0.0), Some(line));
        assert_eq!(vector.hit(vec2(150.0, 55.5), 0.0), None);
        assert_eq!(vector.hit(vec2(150.0, 55.5), 3.0), Some(line));
        assert_eq!(vector.hit(vec2(95.0, 95.0), 2.0), None);
        // An outline alone is hollow.
        let mut ring = Vector::default();
        let id = ring.add(Kind::Path(Path::rect(vec2(10.0, 10.0), vec2(90.0, 90.0))), outlined(4.0), Affine::IDENTITY);
        assert_eq!((ring.hit(vec2(50.0, 50.0), 2.0), ring.hit(vec2(50.0, 11.0), 2.0)), (None, Some(id)));
    }

    #[test]
    fn paths_can_be_reshaped_node_by_node() {
        let mut path = Path::rect(vec2(0.0, 0.0), vec2(90.0, 60.0));
        // A node put on a straight side leaves it straight.
        let at = path.insert(0, 0.5);
        assert_eq!((at, path.nodes.len(), path.nodes[1].at, path.nodes[1].smooth), (1, 5, [45.0, 0.0], false));
        assert_eq!(path.flatten(0.1).len(), 5);
        // Smoothing it bends the sides either side of it, in line.
        path.nodes[1].at = [45.0, -20.0];
        path.toggle_smooth(1);
        let node = path.nodes[1];
        assert!(node.smooth && node.after[0] > 0.0 && node.before[0] < 0.0);
        assert!(cross(v(node.before), v(node.after)).abs() < 1e-4);
        assert!(path.flatten(0.1).len() > 12);
        // Pulling one control point turns the other to face it.
        path.set_handle(1, Side::After, vec2(0.0, 12.0), false);
        let node = path.nodes[1];
        assert!(node.before[0].abs() < 1e-4 && node.before[1] < 0.0);
        // Back to a corner, and out again.
        path.toggle_smooth(1);
        assert_eq!((path.nodes[1].before, path.nodes[1].after, path.nodes[1].smooth), ([0.0; 2], [0.0; 2], false));
        assert!(path.remove(1) && path.nodes.len() == 4);
        assert_eq!(path, Path::rect(vec2(0.0, 0.0), vec2(90.0, 60.0)));
        // A curve is cut in two without changing where it runs.
        let mut oval = Path::ellipse(vec2(0.0, 0.0), vec2(200.0, 100.0));
        let before = oval.flatten(0.01);
        let (segment, t, away) = oval.nearest(vec2(180.0, 10.0)).unwrap();
        assert!(segment == 0 && away < 12.0);
        oval.insert(segment, t);
        let after = oval.flatten(0.01);
        let to_old = |p: Vec2| {
            (0..before.len()).map(|i| distance_to_segment(p, before[i], before[(i + 1) % before.len()])).fold(f32::INFINITY, f32::min)
        };
        let stray = after.iter().map(|p| to_old(*p)).fold(0.0, f32::max);
        assert!(stray < 0.05, "{stray}");
        // Two nodes are the least a path can have.
        let mut line = Path::polygon(&[vec2(0.0, 0.0), vec2(5.0, 5.0)], false);
        assert!(!line.remove(0));
    }

    #[test]
    fn what_a_layer_holds_survives_being_written_down() {
        let mut vector = Vector::default();
        vector.add(
            Kind::Path(Path::ellipse(vec2(1.0, 2.0), vec2(30.0, 40.0))),
            Style::new(None, Some(Rgba::rgb(1.2, -0.1, 0.3)), 2.5),
            Affine::rotate(0.3),
        );
        let text = serde_json::to_string(&vector).unwrap();
        let back: Vector = serde_json::from_str(&text).unwrap();
        assert_eq!(back, vector);
        // And goes on numbering from where it was.
        let mut back = back;
        assert_eq!(back.add(Kind::Path(Path::default()), Style::default(), Affine::IDENTITY), 2);
    }
}
