//! Shapes that stay shapes: paths with their fills and outlines, kept as
//! geometry on a layer and painted into its pixels afresh whenever they
//! change.
//!
//! A path is a run of nodes, each with a control point either side, joined
//! by cubic Bézier curves. Every object carries a matrix that takes its own
//! coordinates to the image's, so that moving, scaling, turning and
//! mirroring change the matrix and leave the nodes be.
//!
//! Text is an object too: what it says and how it is set, painted from
//! the outlines of its letters. It runs in straight lines from the origin
//! of its own coordinates, or along a path of the same layer, each letter
//! turned to the way the path runs under it.

use crate::color::{Pf, Rgba};
use crate::colorspace::ColorSpace;
use crate::text::{Letter, Setting, TextOptions, Words, with_fonts};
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

    /// Run the path the other way: the same line, drawn from its other
    /// end. One that is closed still starts at the node it started at.
    pub fn reverse(&mut self) {
        let kept = if self.closed { self.nodes.len().min(1) } else { 0 };
        self.nodes[kept..].reverse();
        for node in &mut self.nodes {
            std::mem::swap(&mut node.before, &mut node.after);
        }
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

// -------------------------------------------------------------------- text

/// Where on a path a text is set.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Along {
    /// The path: an object of the same layer.
    pub path: u64,
    /// How far along it the text starts, or has its middle or its end,
    /// as its lines are aligned: in the path's own units.
    pub offset: f32,
}

/// Text that stays text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextObject {
    /// What it says, and where it looks different from the rest.
    #[serde(flatten)]
    pub words: Words,
    /// How it is set, and how it looks where nothing else is said.
    pub options: TextOptions,
    /// The path the text runs along, if it is not set in straight lines.
    #[serde(default)]
    pub along: Option<Along>,
    /// How wide the box is that its lines are wrapped in, if they are.
    /// Its left edge is at the origin. Text along a path has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
}

impl TextObject {
    pub fn new(words: impl Into<Words>, options: TextOptions) -> TextObject {
        TextObject { words: words.into(), options, along: None, width: None }
    }

    /// The letters, set in lines from the origin.
    pub fn setting(&self) -> Setting {
        let width = self.width.filter(|_| self.along.is_none());
        with_fonts(|library| crate::text::set(library, &self.words, &self.options, Vec2::ZERO, width))
    }

    /// The box round the lines: left, top, right, bottom.
    fn bounds(&self) -> [f32; 4] {
        let [left, top, right, bottom] = self.setting().frame();
        match self.width.filter(|_| self.along.is_none()) {
            Some(width) => [0.0, top, width.max(1.0), bottom],
            None => [left, top, right, bottom],
        }
    }
}

/// A path as a line to measure along.
pub struct Rail {
    points: Vec<Vec2>,
    /// How far along the line each point is.
    marks: Vec<f32>,
    closed: bool,
}

impl Rail {
    pub fn new(path: &Path, tolerance: f32) -> Rail {
        let mut points: Vec<Vec2> = Vec::new();
        for p in path.flatten(tolerance) {
            if points.last().is_none_or(|q| (p - *q).length_sq() > 1e-10) {
                points.push(p);
            }
        }
        if path.closed && points.len() > 1 {
            points.push(points[0]);
        }
        let mut marks = vec![0.0_f32; points.len().min(1)];
        for pair in points.windows(2) {
            marks.push(marks[marks.len() - 1] + (pair[1] - pair[0]).length());
        }
        Rail { points, marks, closed: path.closed }
    }

    pub fn length(&self) -> f32 {
        self.marks.last().copied().unwrap_or(0.0)
    }

    /// The place a distance along the line, and the way the line runs
    /// there. A closed line goes round and round; an open one has nothing
    /// past its ends.
    pub fn at(&self, along: f32) -> Option<(Vec2, Vec2)> {
        let length = self.length();
        if length <= 0.0 {
            return None;
        }
        let along = if self.closed { along.rem_euclid(length) } else { along };
        if !(0.0..=length).contains(&along) {
            return None;
        }
        let i = self.marks.partition_point(|mark| *mark <= along).clamp(1, self.points.len() - 1);
        let (a, b) = (self.points[i - 1], self.points[i]);
        let dir = (b - a).normalized();
        Some((a + dir * (along - self.marks[i - 1]), dir))
    }

    /// How far along the line the place nearest a point is, and how far
    /// from the point.
    pub fn nearest(&self, p: Vec2) -> Option<(f32, f32)> {
        let mut best: Option<(f32, f32)> = None;
        for (i, pair) in self.points.windows(2).enumerate() {
            let (a, ab) = (pair[0], pair[1] - pair[0]);
            let t = ((p - a).dot(ab) / ab.length_sq()).clamp(0.0, 1.0);
            let far = (p - (a + ab * t)).length();
            if best.is_none_or(|b| far < b.1) {
                best = Some((self.marks[i] + ab.length() * t, far));
            }
        }
        best
    }
}

/// A letter set along a line: it stands where its middle falls, turned to
/// the way the line runs there. Further lines of text run alongside,
/// below the first. Letters that fall off the end of an open line are
/// left out.
fn bent(letter: &Letter, rail: &Rail, offset: f32) -> Lines {
    let half = letter.advance * 0.5;
    let Some((at, dir)) = rail.at(offset + letter.at.x + half) else { return Lines::new() };
    let down = vec2(-dir.y, dir.x);
    let bent = |c: &Vec<Vec2>| (c.iter().map(|q| at + dir * (q.x - half) + down * (q.y + letter.at.y)).collect(), true);
    letter.contours.iter().map(bent).collect()
}

/// A letter where it is set.
fn upright(letter: &Letter) -> Lines {
    letter.contours.iter().map(|c| (c.iter().map(|q| letter.at + *q).collect(), true)).collect()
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
    /// Several lines that are one shape: where one lies inside another
    /// and runs the other way round, it is a hole.
    Joined(Vec<Path>),
    Text(TextObject),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Object {
    pub id: u64,
    /// From the object's own coordinates to the image's.
    pub matrix: Affine,
    pub style: Style,
    pub kind: Kind,
}

/// Lines that are filled with one colour: the object's, or their own.
type Part = (Option<[f32; 4]>, Lines);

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
            _ => None,
        }
    }

    pub fn path_mut(&mut self) -> Option<&mut Path> {
        match &mut self.kind {
            Kind::Path(path) => Some(path),
            _ => None,
        }
    }

    pub fn text(&self) -> Option<&TextObject> {
        match &self.kind {
            Kind::Text(text) => Some(text),
            _ => None,
        }
    }

    pub fn text_mut(&mut self) -> Option<&mut TextObject> {
        match &mut self.kind {
            Kind::Text(text) => Some(text),
            _ => None,
        }
    }

    /// How fine lines in the object's own coordinates must be to look
    /// smooth at the size its matrix shows them.
    fn tolerance(&self) -> f32 {
        TOLERANCE / self.matrix.stretch().max(1e-3)
    }

    /// The object's lines in its own coordinates: a path's own line, or
    /// the outlines of a text's letters set straight.
    fn own_lines(&self, tolerance: f32) -> Lines {
        match &self.kind {
            Kind::Path(path) => vec![(path.flatten(tolerance), path.closed)],
            Kind::Joined(paths) => paths.iter().map(|path| (path.flatten(tolerance), path.closed)).collect(),
            Kind::Text(text) => {
                let letters = text.setting().letters(tolerance);
                letters.iter().flat_map(upright).collect()
            }
        }
    }

    /// The box round the object in its own coordinates, and the matrix
    /// that puts it on the image: round a path's line, or round a text's
    /// lines from the top of its tall letters to the bottom of its tails.
    /// `None` if there is nothing of it.
    pub fn frame(&self) -> Option<Frame> {
        let own = match &self.kind {
            Kind::Path(_) | Kind::Joined(_) => {
                let mut b = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
                for p in self.own_lines(self.tolerance()).iter().flat_map(|(line, _)| line) {
                    b = [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)];
                }
                b
            }
            Kind::Text(text) => text.bounds(),
        };
        (own[0] <= own[2]).then_some(Frame { own, matrix: self.matrix })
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

    /// Take an object away. A text that ran along it is set straight
    /// again, where it stood before it was put on the path.
    pub fn remove(&mut self, id: u64) -> Option<Object> {
        let at = self.objects.iter().position(|o| o.id == id)?;
        for text in self.objects.iter_mut().filter_map(Object::text_mut) {
            text.along = text.along.filter(|along| along.path != id);
        }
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

    /// Make of an object of several lines one for each, where it lay.
    /// Gives the topmost.
    pub fn take_apart(&mut self, id: u64) -> Option<u64> {
        let at = self.objects.iter().position(|o| o.id == id)?;
        let Kind::Joined(paths) = &self.objects[at].kind else { return None };
        let (paths, style, matrix) = (paths.clone(), self.objects[at].style, self.objects[at].matrix);
        let first = self.next_id + 1;
        self.next_id += paths.len() as u64;
        let parts = paths.into_iter().zip(first..).map(|(path, id)| Object { id, matrix, style, kind: Kind::Path(path) });
        self.objects.splice(at..=at, parts);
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

    /// Run a path the other way. Text set along it keeps its place on the
    /// line, and so runs the other way too, on the other side.
    pub fn reverse(&mut self, id: u64) -> bool {
        let Some((rail, _)) = self.rail_of(id) else { return false };
        let length = rail.length();
        if let Some(path) = self.get_mut(id).and_then(Object::path_mut) {
            path.reverse();
        }
        for text in self.objects.iter_mut().filter_map(Object::text_mut) {
            if let Some(along) = text.along.as_mut().filter(|along| along.path == id) {
                along.offset = length - along.offset;
            }
        }
        true
    }

    /// The path a text runs along, if it does and the path is still there.
    pub fn host(&self, object: &Object) -> Option<(&Object, &Path, Along)> {
        let along = object.text()?.along?;
        let host = self.get(along.path)?;
        Some((host, host.path()?, along))
    }

    /// A path as a line to measure along, in the path's own coordinates,
    /// and the matrix that puts it on the image.
    pub fn rail_of(&self, path: u64) -> Option<(Rail, Affine)> {
        let host = self.get(path)?;
        Some((Rail::new(host.path()?, host.tolerance()), host.matrix))
    }

    /// The line a text runs along, in the coordinates of the path it is,
    /// with that path's matrix and how far along it the text is set.
    pub fn rail(&self, object: &Object) -> Option<(Rail, Affine, f32)> {
        let along = object.text()?.along?;
        let (rail, matrix) = self.rail_of(along.path)?;
        Some((rail, matrix, along.offset))
    }

    /// An object's lines in the coordinates they are worked out in, and
    /// the matrix that puts those on the image: its own, or for a text on
    /// a path the path's.
    fn placed(&self, object: &Object) -> (Lines, Affine) {
        self.outlines(object, TOLERANCE)
    }

    /// The same, as fine as is asked: no piece further than `tolerance`
    /// pixels from the curve.
    pub fn outlines(&self, object: &Object, tolerance: f32) -> (Lines, Affine) {
        if let Some((rail, matrix, offset)) = self.rail(object)
            && let Some(text) = object.text()
        {
            let letters = text.setting().letters(tolerance / matrix.stretch().max(1e-3));
            return (letters.iter().flat_map(|l| bent(l, &rail, offset)).collect(), matrix);
        }
        (object.own_lines(tolerance / object.matrix.stretch().max(1e-3)), object.matrix)
    }

    /// The same in parts, each with the colour it is filled with if that
    /// is not the object's: a text's letters may have their own.
    pub fn parts(&self, object: &Object, tolerance: f32) -> (Vec<Part>, Affine) {
        let Some(text) = object.text().filter(|t| t.words.looks.iter().any(|s| s.look.color.is_some())) else {
            let (lines, matrix) = self.outlines(object, tolerance);
            return (vec![(None, lines)], matrix);
        };
        let rail = self.rail(object);
        let matrix = rail.as_ref().map_or(object.matrix, |r| r.1);
        let mut parts: Vec<Part> = Vec::new();
        for letter in text.setting().letters(tolerance / matrix.stretch().max(1e-3)) {
            let mut lines = match &rail {
                Some((rail, _, offset)) => bent(&letter, rail, *offset),
                None => upright(&letter),
            };
            match parts.iter_mut().find(|p| p.0 == letter.color) {
                Some(part) => part.1.append(&mut lines),
                None => parts.push((letter.color, lines)),
            }
        }
        (parts, matrix)
    }

    /// An object's lines as they lie on the image.
    pub fn lines(&self, object: &Object) -> Lines {
        let (mut lines, matrix) = self.placed(object);
        for (line, _) in &mut lines {
            for p in line {
                *p = matrix.apply(*p);
            }
        }
        lines
    }

    /// The frame to take hold of an object by. A text on a path has none:
    /// it goes where the path goes.
    pub fn frame(&self, object: &Object) -> Option<Frame> {
        if self.host(object).is_some() { None } else { object.frame() }
    }

    /// Whether a point of the image is on an object: inside it if it is
    /// filled, or within `slack` of its outline. Text set straight is
    /// taken by the box round its lines, which is easier to find than a
    /// thin letter.
    pub fn hits(&self, object: &Object, p: Vec2, slack: f32) -> bool {
        if object.text().is_some()
            && let Some(frame) = self.frame(object)
        {
            let Some(own) = frame.matrix.inverse().map(|back| back.apply(p)) else { return false };
            let reach = slack / frame.matrix.stretch().max(1e-3);
            return own.x >= frame.own[0] - reach
                && own.y >= frame.own[1] - reach
                && own.x <= frame.own[2] + reach
                && own.y <= frame.own[3] + reach;
        }
        let stretch = self.host(object).map_or(object.matrix, |(host, ..)| host.matrix).stretch();
        let reach = slack + if object.style.stroke().is_some() { object.style.width * 0.5 * stretch } else { 0.0 };
        let mut turns = 0;
        for (line, closed) in self.lines(object) {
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
        object.style.fill.is_some() && turns != 0
    }

    /// The topmost object at a point of the image.
    pub fn hit(&self, p: Vec2, slack: f32) -> Option<u64> {
        self.objects.iter().rev().find(|o| self.hits(o, p, slack)).map(|o| o.id)
    }

    /// The topmost path whose line passes within `slack` of a point of
    /// the image, and how far along it that is: where a text could be set
    /// on it.
    pub fn path_near(&self, p: Vec2, slack: f32) -> Option<(u64, f32)> {
        self.objects.iter().rev().find_map(|o| {
            let path = o.path()?;
            let own = o.matrix.inverse()?.apply(p);
            let (along, far) = Rail::new(path, o.tolerance()).nearest(own)?;
            (far * o.matrix.stretch() <= slack).then_some((o.id, along))
        })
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
            let (parts, matrix) = self.parts(object, TOLERANCE);
            // Text can ask for hard edges: every pixel inked or not.
            let hard = object.text().is_some_and(|text| !text.options.antialias);
            for (color, lines) in &parts {
                let Some(color) = object.style.fill().map(|all| color.map_or(all, rgba)) else { continue };
                let mut edges = Edges::default();
                for (line, _) in lines {
                    let mapped: Vec<Vec2> = line.iter().map(|p| matrix.apply(*p)).collect();
                    edges.polygon(&mapped);
                }
                edges.paint(&mut out, paint_of(color, space), hard);
            }
            if let Some(color) = object.style.stroke() {
                let mut edges = Edges::default();
                for (line, closed) in parts.iter().flat_map(|p| &p.1) {
                    stroke(line, *closed, object.style.width * 0.5, &matrix, &mut edges);
                }
                edges.paint(&mut out, paint_of(color, space), hard);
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
    pub fn paint(&self, out: &mut TileLayer, color: Pf, hard: bool) -> IRect {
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
                let c = if hard { (*c >= 0.5) as u8 as f32 } else { *c };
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
        vector.add(words("Round\nand round", 30.0, Some(Along { path: 1, offset: 12.5 })), filled(), Affine::translate(vec2(5.0, 6.0)));
        let text = serde_json::to_string(&vector).unwrap();
        let back: Vector = serde_json::from_str(&text).unwrap();
        assert_eq!(back, vector);
        // And goes on numbering from where it was.
        let mut back = back;
        assert_eq!(back.add(Kind::Path(Path::default()), Style::default(), Affine::IDENTITY), 3);
    }

    fn words(text: &str, size: f32, along: Option<Along>) -> Kind {
        Kind::Text(TextObject { along, ..TextObject::new(text, TextOptions { size, ..TextOptions::default() }) })
    }

    /// The box round all of an object's lines as they lie on the image,
    /// and how many lines there are.
    fn reach(vector: &Vector, id: u64) -> ([f32; 4], usize) {
        let lines = vector.lines(vector.get(id).unwrap());
        let mut b = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        for p in lines.iter().flat_map(|(line, _)| line) {
            b = [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)];
        }
        (b, lines.len())
    }

    #[test]
    fn text_is_drawn_and_framed() {
        let vector = one(words("Specks, g", 64.0, None), filled(), Affine::translate(vec2(12.0, 80.0)));
        let ink = |pixels: &[u8]| pixels.chunks_exact(4).map(|p| p[3] as f32 / 255.0).sum::<f32>();
        // Its frame is the box round its lines, not its ink: from the
        // origin to the end of the line, ascent above and descent below.
        let frame = vector.frame(&vector.objects[0]).unwrap();
        assert_eq!((frame.own[0], frame.matrix), (0.0, Affine::translate(vec2(12.0, 80.0))));
        assert!(frame.own[1] < -40.0 && frame.own[3] > 5.0 && frame.own[2] > 150.0, "{:?}", frame.own);
        // And it is taken hold of anywhere in that box, ink or none.
        assert_eq!(vector.hit(vec2(14.0, 40.0), 0.0), Some(1));
        assert_eq!(vector.hit(vec2(8.0, 40.0), 0.0), None);
        assert_eq!(vector.hit(vec2(8.0, 40.0), 5.0), Some(1));
        // Hard-edged, every pixel is inked or it is not.
        let hard = TextOptions { size: 64.0, antialias: false, ..TextOptions::default() };
        let vector = one(Kind::Text(TextObject::new("Specks", hard)), filled(), Affine::translate(vec2(12.0, 80.0)));
        let drawn = vector.render(260, 120, &ColorSpace::srgb()).to_rgba8();
        assert!(drawn.chunks_exact(4).all(|p| p[3] == 0 || p[3] == 255) && ink(&drawn) > 1000.0);
        // Scaled by its matrix, the same letters take the more room.
        let twice = one(words("Specks", 64.0, None), filled(), Affine::scale(2.0, 2.0));
        let once = one(words("Specks", 64.0, None), filled(), Affine::IDENTITY);
        let (big, small) = (reach(&twice, 1).0, reach(&once, 1).0);
        assert!(((big[2] - big[0]) - 2.0 * (small[2] - small[0])).abs() < 0.5, "{big:?} {small:?}");
    }

    #[test]
    fn a_text_has_looks_and_a_box() {
        let mut text = TextObject::new("red and not", TextOptions { size: 40.0, ..TextOptions::default() });
        let base = text.options.look();
        text.words.restyle(0..3, &base, |l| l.color = Some([1.0, 0.0, 0.0, 1.0]));
        let vector = one(Kind::Text(text.clone()), filled(), Affine::translate(vec2(10.0, 50.0)));
        let drawn = vector.render(300, 160, &ColorSpace::srgb()).to_rgba8();
        let sums = |x0: usize, x1: usize| {
            let px = drawn.chunks_exact(4).enumerate().filter(|(i, p)| p[3] > 0 && (x0..x1).contains(&(i % 300)));
            px.fold((0, 0), |(red, n), (_, p)| (red + (p[0] > 200) as usize, n + 1))
        };
        let end = 10 + text.setting().caret("red and not", 3).x.round() as usize;
        let ((a, n), (b, m)) = (sums(0, end + 2), sums(end + 2, 300));
        assert!(n > 300 && a == n && m > 300 && b == 0, "{a} of {n} are red, and {b} of {m}");
        // In a box its lines wrap, and the box is its frame.
        text.width = Some(100.0);
        let boxed = one(Kind::Text(text.clone()), filled(), Affine::translate(vec2(10.0, 50.0)));
        let frame = boxed.frame(&boxed.objects[0]).unwrap().own;
        assert!(frame[0] == 0.0 && frame[2] == 100.0 && frame[3] > 50.0, "{frame:?}");
        // Files keep all that; those from before there was any are read.
        let kept = serde_json::to_string(&boxed).unwrap();
        assert_eq!(serde_json::from_str::<Vector>(&kept).unwrap(), boxed);
        let old = r#"{"text":"Hi","options":{"family":"Hack","size":20.0},"along":null}"#;
        let old: TextObject = serde_json::from_str(old).unwrap();
        assert_eq!((old.words, old.width, old.options.family.as_str()), ("Hi".into(), None, "Hack"));
    }

    #[test]
    fn text_on_a_path_follows_it_and_stops_at_its_end() {
        let mut vector = Vector::default();
        let across =
            vector.add(Kind::Path(Path::polygon(&[vec2(50.0, 150.0), vec2(350.0, 150.0)], false)), outlined(1.0), Affine::IDENTITY);
        let straight = vector.add(words("Along", 40.0, None), filled(), Affine::translate(vec2(70.0, 150.0)));
        let bent =
            vector.add(words("Along", 40.0, Some(Along { path: across, offset: 20.0 })), filled(), Affine::translate(vec2(5.0, 5.0)));
        // On a line that runs straight across, it is where it would be set straight.
        let (free, on) = (reach(&vector, straight), reach(&vector, bent));
        assert!((0..4).all(|i| (free.0[i] - on.0[i]).abs() < 0.01) && free.1 == on.1, "{free:?} {on:?}");
        // It has no frame of its own: it is found by its letters, and
        // goes where its path goes.
        assert!(vector.frame(vector.get(bent).unwrap()).is_none() && vector.frame(vector.get(straight).unwrap()).is_some());
        assert!(vector.rail(vector.get(straight).unwrap()).is_none());
        let (rail, _, offset) = vector.rail(vector.get(bent).unwrap()).unwrap();
        assert_eq!((rail.length(), offset), (300.0, 20.0));
        vector.get_mut(across).unwrap().matrix = Affine::translate(vec2(0.0, 100.0));
        let lowered = reach(&vector, bent);
        assert!((lowered.0[1] - on.0[1] - 100.0).abs() < 0.01, "{lowered:?}");
        // Near the end of the line the letters whose middles would be past it are left out.
        vector.get_mut(bent).unwrap().text_mut().unwrap().along = Some(Along { path: across, offset: 250.0 });
        let cut = reach(&vector, bent);
        assert!(cut.1 > 0 && cut.1 < on.1 && cut.0[2] < 365.0, "{cut:?}");
        // Turn the path and the text turns with it: down the image, the
        // letters lie on their sides, their tops to the right.
        *vector.get_mut(across).unwrap() = Object {
            id: across,
            matrix: Affine::IDENTITY,
            style: outlined(1.0),
            kind: Kind::Path(Path::polygon(&[vec2(200.0, 20.0), vec2(200.0, 320.0)], false)),
        };
        vector.get_mut(bent).unwrap().text_mut().unwrap().along = Some(Along { path: across, offset: 20.0 });
        let down = reach(&vector, bent).0;
        assert!((down[3] - down[1] - (on.0[2] - on.0[0])).abs() < 0.5 && (down[2] - down[0] - (on.0[3] - on.0[1])).abs() < 0.5, "{down:?}");
        assert!(down[2] > 225.0 && down[0] > 185.0 && (down[1] - (on.0[0] - 30.0)).abs() < 0.5, "{down:?}");
        // Run the path the other way and the text hangs under it, back the way it came.
        vector.get_mut(bent).unwrap().text_mut().unwrap().along = Some(Along { path: across, offset: 150.0 });
        let upright = reach(&vector, bent).0;
        assert!(vector.reverse(across) && !vector.reverse(bent));
        assert_eq!(vector.get(bent).unwrap().text().unwrap().along, Some(Along { path: across, offset: 150.0 }));
        // Half way along is the same place from either end: the text is
        // turned about it.
        let hung = reach(&vector, bent).0;
        assert!((hung[0] - (400.0 - upright[2])).abs() < 0.01 && (hung[3] - (340.0 - upright[1])).abs() < 0.01, "{upright:?} {hung:?}");
        assert!(vector.reverse(across));
        assert_eq!(reach(&vector, bent).0.map(|n| n.round()), upright.map(|n| n.round()));
        // A closed path reversed is the same line, from the same node.
        let mut oval = Path::ellipse(vec2(0.0, 0.0), vec2(80.0, 40.0));
        let was = oval.flatten(0.01);
        oval.reverse();
        let now = oval.flatten(0.01);
        assert_eq!((now[0], now.len()), (was[0], was.len()));
        assert!((1..now.len()).all(|i| (now[i] - was[was.len() - i]).length() < 0.05));
        // Round a closed path it goes on past the join.
        let ring = vector.add(Kind::Path(Path::ellipse(vec2(100.0, 100.0), vec2(200.0, 200.0))), outlined(1.0), Affine::IDENTITY);
        let (round, _) = vector.rail_of(ring).unwrap();
        vector.get_mut(bent).unwrap().text_mut().unwrap().along = Some(Along { path: ring, offset: round.length() - 30.0 });
        assert_eq!(reach(&vector, bent).1, on.1);
        // A second line runs alongside, further in on the right of the way the path goes.
        vector.get_mut(bent).unwrap().text_mut().unwrap().words = "Along\nAlong".into();
        assert_eq!(reach(&vector, bent).1, on.1 * 2);
        // The path is found by its line, for a text to be set along it.
        assert_eq!(vector.path_near(vec2(203.0, 120.0), 4.0), Some((across, 100.0)));
        assert_eq!(vector.path_near(vec2(210.0, 120.0), 4.0), None);
        // When its path goes, the text is set straight again where it stood.
        vector.remove(ring);
        let o = vector.get(bent).unwrap();
        assert!(o.text().unwrap().along.is_none());
        assert_eq!(vector.frame(o).map(|f| f.matrix), Some(Affine::translate(vec2(5.0, 5.0))));
    }
}
