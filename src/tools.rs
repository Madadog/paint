//! The tool set and the state the tools share.

use crate::brush::{Brush, RawSample, presets};
use crate::color::Rgba;
use crate::composite::flatten_to_layer;
use crate::document::{DocId, Document};
use crate::fill::{FillOptions, fill_mask};
use crate::gradient::GradientOptions;
use crate::resample::Filter;
use crate::selection::{Mask, SelectOp, Selection};
use crate::text::TextOptions;
use crate::tiles::IRect;
use eframe::egui::{Key, Modifiers, Vec2, vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Tool {
    Brush,
    Eraser,
    Eyedropper,
    Fill,
    Gradient,
    Line,
    Rectangle,
    Ellipse,
    Move,
    Transform,
    SelectRect,
    SelectEllipse,
    Lasso,
    Wand,
    Text,
    Pan,
}

impl Tool {
    pub const ALL: [Tool; 16] = [
        Tool::Brush,
        Tool::Eraser,
        Tool::Eyedropper,
        Tool::Fill,
        Tool::Gradient,
        Tool::Line,
        Tool::Rectangle,
        Tool::Ellipse,
        Tool::Move,
        Tool::Transform,
        Tool::SelectRect,
        Tool::SelectEllipse,
        Tool::Lasso,
        Tool::Wand,
        Tool::Text,
        Tool::Pan,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Tool::Brush => "Brush",
            Tool::Eraser => "Eraser",
            Tool::Eyedropper => "Colour picker",
            Tool::Fill => "Fill",
            Tool::Gradient => "Gradient",
            Tool::Line => "Line",
            Tool::Rectangle => "Rectangle",
            Tool::Ellipse => "Ellipse",
            Tool::Move => "Move",
            Tool::Transform => "Transform",
            Tool::SelectRect => "Select box",
            Tool::SelectEllipse => "Select oval",
            Tool::Lasso => "Lasso",
            Tool::Wand => "Magic wand",
            Tool::Text => "Text",
            Tool::Pan => "Pan",
        }
    }

    pub fn key(self) -> Key {
        match self {
            Tool::Brush => Key::B,
            Tool::Eraser => Key::E,
            Tool::Eyedropper => Key::I,
            Tool::Fill => Key::G,
            Tool::Gradient => Key::N,
            Tool::Line => Key::L,
            Tool::Rectangle => Key::R,
            Tool::Ellipse => Key::O,
            Tool::Move => Key::V,
            Tool::Transform => Key::T,
            Tool::SelectRect => Key::S,
            Tool::SelectEllipse => Key::C,
            Tool::Lasso => Key::F,
            Tool::Wand => Key::W,
            Tool::Text => Key::A,
            Tool::Pan => Key::H,
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Tool::Brush => "Paint with the current brush. Alt picks a colour; Shift+click draws a straight line from the last point.",
            Tool::Eraser => "Erase with the eraser's own brush. Turning a pen over does this automatically.",
            Tool::Eyedropper => "Click or drag to pick the foreground colour from the image.",
            Tool::Fill => "Fill the area under the cursor with the foreground colour.",
            Tool::Gradient => "Drag from where the gradient should start to where it should have run its course. Shift snaps to 15° steps.",
            Tool::Line => "Drag to draw a line with the current brush. Shift snaps to 15° steps.",
            Tool::Rectangle => "Drag to draw a rectangle with the current brush. Shift makes it square.",
            Tool::Ellipse => "Drag to draw an ellipse with the current brush. Shift makes it a circle.",
            Tool::Move => "Drag to move the selected pixels, or the whole layer if nothing is selected.",
            Tool::Transform => {
                "Drag inside the frame to move, a handle to scale, outside to turn. Shift keeps the shape or snaps; Alt scales about the middle. Enter applies, Esc cancels."
            }
            Tool::SelectRect => {
                "Drag to select a rectangle. Start with Shift to add, Alt to subtract, both to intersect. A click deselects."
            }
            Tool::SelectEllipse => {
                "Drag to select an ellipse. Start with Shift to add, Alt to subtract, both to intersect. A click deselects."
            }
            Tool::Lasso => "Draw round an area to select it. Start with Shift to add, Alt to subtract, both to intersect.",
            Tool::Wand => "Click to select the area of similar colour. Shift adds, Alt subtracts, both intersect.",
            Tool::Text => {
                "Click where the text should start and type it in the box. Drag on the image to move it. Ctrl+Enter keeps it, Esc gives it up."
            }
            Tool::Pan => "Drag to scroll the view. Space or the middle button does this with any tool.",
        }
    }

    /// Tools that lay down paint with a brush.
    pub fn uses_brush(self) -> bool {
        matches!(self, Tool::Brush | Tool::Eraser | Tool::Line | Tool::Rectangle | Tool::Ellipse)
    }

    pub fn is_shape(self) -> bool {
        matches!(self, Tool::Line | Tool::Rectangle | Tool::Ellipse)
    }

    /// Tools that change the selection rather than the image.
    pub fn is_select(self) -> bool {
        matches!(self, Tool::SelectRect | Tool::SelectEllipse | Tool::Lasso | Tool::Wand)
    }
}

/// How the transform tool works.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TransformOptions {
    /// Copy whole pixels instead of blending between them.
    pub hard: bool,
    /// Width and height typed in the option bar change together.
    pub linked: bool,
    /// The handles move the corners one by one instead of scaling.
    pub distort: bool,
}

impl Default for TransformOptions {
    fn default() -> Self {
        Self { hard: false, linked: true, distort: false }
    }
}

/// How the selection tools work.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SelectOptions {
    /// What a new area does to the selection when no modifier key says.
    pub op: SelectOp,
    /// Soften the edge over this many pixels.
    pub feather: f32,
    /// Smooth the edges of ellipses and lassos.
    pub antialias: bool,
    /// Magic wand: how different a pixel may be from the clicked one, `0..=1`.
    pub tolerance: f32,
    /// Magic wand: only the connected area, not every similar pixel.
    pub contiguous: bool,
    /// Magic wand: judge by the whole image instead of the active layer.
    pub sample_merged: bool,
}

impl Default for SelectOptions {
    fn default() -> Self {
        Self { op: SelectOp::Replace, feather: 0.0, antialias: true, tolerance: 0.15, contiguous: true, sample_merged: true }
    }
}

impl SelectOptions {
    /// What a drag begun with these modifier keys does: Shift adds, Alt
    /// subtracts, both together intersect; otherwise the tool's own setting.
    pub fn op_for(&self, modifiers: Modifiers) -> SelectOp {
        match (modifiers.shift, modifiers.alt) {
            (true, true) => SelectOp::Intersect,
            (true, false) => SelectOp::Add,
            (false, true) => SelectOp::Subtract,
            (false, false) => self.op,
        }
    }
}

pub struct ToolState {
    pub tool: Tool,
    pub fg: Rgba,
    pub bg: Rgba,
    /// The painting brush.
    pub brush: Brush,
    /// The eraser tool keeps its own brush, so switching does not lose either.
    pub eraser: Brush,
    pub fill: FillOptions,
    pub gradient: GradientOptions,
    /// Colour picker: read the whole image rather than the active layer.
    pub pick_merged: bool,
    pub select: SelectOptions,
    /// Shapes grow from the press point outwards.
    pub shape_from_center: bool,
    pub transform: TransformOptions,
    /// How the text tool sets its text.
    pub text: TextOptions,
    /// How Scale Image works out the new pixels.
    pub scale_filter: Filter,
    /// Where the clone brush copies from: set with Ctrl+click.
    pub clone_source: Option<(DocId, Vec2)>,
    /// Recently used colours, newest first.
    pub recent: Vec<Rgba>,
}

impl Default for ToolState {
    fn default() -> Self {
        Self {
            tool: Tool::Brush,
            fg: Rgba::BLACK,
            bg: Rgba::WHITE,
            brush: presets::by_name("Hard round").unwrap_or_default(),
            eraser: presets::by_name("Hard eraser").unwrap_or_default(),
            fill: FillOptions::default(),
            gradient: GradientOptions::default(),
            pick_merged: true,
            select: SelectOptions::default(),
            shape_from_center: false,
            transform: TransformOptions::default(),
            text: TextOptions::default(),
            scale_filter: Filter::Cubic,
            clone_source: None,
            recent: Vec::new(),
        }
    }
}

impl ToolState {
    /// The brush the current tool paints with.
    pub fn active_brush(&self) -> &Brush {
        if self.tool == Tool::Eraser { &self.eraser } else { &self.brush }
    }

    pub fn active_brush_mut(&mut self) -> &mut Brush {
        if self.tool == Tool::Eraser { &mut self.eraser } else { &mut self.brush }
    }

    /// Note that a colour was painted with.
    pub fn remember_color(&mut self, c: Rgba) {
        let same = |a: &Rgba| a.to_rgb8() == c.to_rgb8();
        if self.recent.first().is_some_and(same) {
            return;
        }
        self.recent.retain(|a| !same(a));
        self.recent.insert(0, c);
        self.recent.truncate(16);
    }
}

// ---------------------------------------------------------------- shapes

/// Apply the Shift (regular) and from-centre modifiers to a dragged shape.
/// Returns the two defining corners (or the line's end points).
pub fn constrain_shape(tool: Tool, start: Vec2, mut end: Vec2, regular: bool, from_center: bool) -> (Vec2, Vec2) {
    let d = end - start;
    if regular {
        if tool == Tool::Line {
            // Snap the direction to 15° steps.
            let step = std::f32::consts::PI / 12.0;
            let angle = (d.y.atan2(d.x) / step).round() * step;
            end = start + vec2(angle.cos(), angle.sin()) * d.length();
        } else {
            let side = d.x.abs().max(d.y.abs());
            end = start + vec2(side * d.x.signum(), side * d.y.signum());
        }
    }
    if from_center && tool != Tool::Line { (start - (end - start), end) } else { (start, end) }
}

/// The outline of a shape as closed or open polylines in document space.
pub fn shape_outline(tool: Tool, a: Vec2, b: Vec2) -> Vec<Vec<Vec2>> {
    match tool {
        Tool::Rectangle => {
            let corners = [a, vec2(b.x, a.y), b, vec2(a.x, b.y)];
            (0..4).map(|i| vec![corners[i], corners[(i + 1) % 4]]).collect()
        }
        Tool::Ellipse => {
            let c = (a + b) * 0.5;
            let r = (b - a) * 0.5;
            // Enough segments that the polygon is within a fraction of a pixel.
            let n = ((r.x.abs().max(r.y.abs()) * 0.6) as usize).clamp(24, 360);
            let ring = (0..=n)
                .map(|i| {
                    // Start at the top and close exactly.
                    let t = (i % n) as f32 / n as f32 * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
                    c + vec2(r.x * t.cos(), r.y * t.sin())
                })
                .collect();
            vec![ring]
        }
        _ => vec![vec![a, b]],
    }
}

/// Turn a shape into brush input: evenly spaced full-pressure samples,
/// timed as an unhurried hand would draw them at the given zoom.
pub fn shape_samples(tool: Tool, a: Vec2, b: Vec2, zoom: f32) -> Vec<Vec<RawSample>> {
    const SPEED: f32 = 500.0; // screen points per second
    let mut time = 0.0f64;
    shape_outline(tool, a, b)
        .into_iter()
        .map(|line| {
            let mut out = Vec::new();
            for pair in line.windows(2) {
                let (p, q) = (pair[0], pair[1]);
                let len = (q - p).length();
                let steps = (len / 4.0).ceil().max(1.0) as usize;
                let first = if out.is_empty() { 0 } else { 1 };
                for i in first..=steps {
                    let k = i as f32 / steps as f32;
                    let pos = p + (q - p) * k;
                    let t = time + (len * k * zoom / SPEED) as f64;
                    out.push(RawSample::new(pos.x, pos.y, 1.0, t));
                }
                time += (len * zoom / SPEED) as f64;
            }
            out
        })
        .collect()
}

// ------------------------------------------------------------- selecting

/// The outline a selection tool's drag describes, for drawing while it is
/// dragged: `a` and `b` are the corners of a box or oval, `points` the path
/// of a lasso.
pub fn select_outline(tool: Tool, a: Vec2, b: Vec2, points: &[Vec2]) -> Vec<Vec<Vec2>> {
    match tool {
        Tool::SelectEllipse => shape_outline(Tool::Ellipse, a, b),
        Tool::Lasso => {
            let mut ring = points.to_vec();
            ring.extend(points.first());
            vec![ring]
        }
        _ => shape_outline(Tool::Rectangle, a, b),
    }
}

/// The area a selection tool's drag marks out on a `w`×`h` image.
pub fn select_area(tool: Tool, a: Vec2, b: Vec2, points: &[Vec2], opt: &SelectOptions, w: i32, h: i32) -> Selection {
    let clip = IRect::from_size(w, h);
    let mask = match tool {
        Tool::SelectEllipse => Mask::ellipse(a, b, clip, opt.antialias),
        Tool::Lasso => Mask::polygon(points, clip, opt.antialias),
        _ => {
            // Boxes snap to whole pixels.
            let (min, max) = (a.min(b), a.max(b));
            let rect = IRect::new(min.x.round() as i32, min.y.round() as i32, max.x.round() as i32, max.y.round() as i32).intersect(clip);
            if opt.feather < 0.5 {
                return Selection::from_rect(w, h, rect);
            }
            Mask::filled(rect)
        }
    };
    Selection::from_mask(w, h, &mask.feathered(opt.feather, clip))
}

/// The magic wand: the area of colour like that at `(x, y)`.
pub fn wand_area(doc: &Document, x: i32, y: i32, opt: &SelectOptions) -> Option<Selection> {
    let merged;
    let reference = if opt.sample_merged {
        merged = flatten_to_layer(doc.source());
        &merged
    } else {
        doc.target()
    };
    let (rect, cover) = fill_mask(reference, (x, y), opt.tolerance, opt.contiguous)?;
    let w = doc.width();
    let mut mask = Mask::new(rect);
    for (row, y) in mask.data.chunks_exact_mut(rect.width() as usize).zip(rect.y0..) {
        let from = (y * w + rect.x0) as usize;
        row.copy_from_slice(&cover[from..from + row.len()]);
    }
    Some(Selection::from_mask(w, doc.height(), &mask.feathered(opt.feather, doc.bounds())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_tools_mark_out_their_areas() {
        let opt = SelectOptions::default();
        let (a, b) = (vec2(20.4, 30.2), vec2(120.6, 90.7));
        let boxed = select_area(Tool::SelectRect, a, b, &[], &opt, 200, 150);
        assert_eq!(boxed.bounds(), IRect::new(20, 30, 121, 91));
        let oval = select_area(Tool::SelectEllipse, a, b, &[], &opt, 200, 150);
        assert_eq!((oval.get(70, 60), oval.get(22, 32)), (255, 0));
        let lasso = select_area(Tool::Lasso, a, b, &[vec2(10.0, 10.0), vec2(100.0, 10.0), vec2(10.0, 100.0)], &opt, 200, 150);
        assert_eq!((lasso.get(20, 20), lasso.get(90, 90)), (255, 0));
        // Feathering reaches outside the box and softens it.
        let soft = select_area(Tool::SelectRect, a, b, &[], &SelectOptions { feather: 8.0, ..opt }, 200, 150);
        assert!(soft.bounds().x0 < 20 && soft.get(20, 60) > 60 && soft.get(20, 60) < 200);
        // Modifier keys override the tool's mode.
        let m = |shift, alt| Modifiers { shift, alt, ..Modifiers::NONE };
        assert_eq!(opt.op_for(m(false, false)), SelectOp::Replace);
        assert_eq!(opt.op_for(m(true, false)), SelectOp::Add);
        assert_eq!(opt.op_for(m(false, true)), SelectOp::Subtract);
        assert_eq!(opt.op_for(m(true, true)), SelectOp::Intersect);
    }

    #[test]
    fn wand_selects_the_clicked_colour() {
        let mut doc = Document::new(1, "t", 200, 100, Some(Rgba::WHITE));
        doc.active_layer_mut().pixels.fill_rect(IRect::new(50, 20, 120, 80), Rgba::rgb(1.0, 0.0, 0.0).to_px());
        let opt = SelectOptions::default();
        let red = wand_area(&doc, 60, 30, &opt).unwrap();
        assert_eq!((red.get(60, 30), red.get(119, 79), red.get(10, 10)), (255, 255, 0));
        assert_eq!(red.bounds().intersect(IRect::new(50, 20, 120, 80)), IRect::new(50, 20, 120, 80));
        // On the active layer alone, the transparent surround is one area.
        let around = wand_area(&doc, 10, 10, &SelectOptions { sample_merged: false, ..opt }).unwrap();
        assert_eq!((around.get(10, 10), around.get(60, 30)), (255, 0));
        assert!(wand_area(&doc, -5, 10, &opt).is_none());
    }

    #[test]
    fn tool_keys_are_distinct() {
        let mut keys: Vec<_> = Tool::ALL.iter().map(|t| t.key()).collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), Tool::ALL.len());
    }

    #[test]
    fn constraints() {
        let o = vec2(10.0, 10.0);
        // Square: the longer side wins, signs are kept.
        let (a, b) = constrain_shape(Tool::Rectangle, o, vec2(40.0, -10.0), true, false);
        assert_eq!((a, b), (o, vec2(40.0, -20.0)));
        // From centre mirrors the drag about the start.
        let (a, b) = constrain_shape(Tool::Ellipse, o, vec2(30.0, 20.0), false, true);
        assert_eq!((a, b), (vec2(-10.0, 0.0), vec2(30.0, 20.0)));
        // Lines snap to 15° and keep their length; from-centre does not apply.
        let (a, b) = constrain_shape(Tool::Line, o, vec2(110.0, 13.0), true, true);
        assert_eq!(a, o);
        assert!((b.y - 10.0).abs() < 1e-3 && (b.x - (10.0 + vec2(100.0, 3.0).length())).abs() < 1e-3);
    }

    #[test]
    fn shape_samples_follow_the_outline_with_increasing_time() {
        let paths = shape_samples(Tool::Rectangle, vec2(0.0, 0.0), vec2(100.0, 50.0), 1.0);
        assert_eq!(paths.len(), 4);
        assert_eq!(paths[0].first().unwrap().pos, vec2(0.0, 0.0));
        assert_eq!(paths[0].last().unwrap().pos, vec2(100.0, 0.0));
        assert_eq!(paths[3].last().unwrap().pos, vec2(0.0, 0.0));
        let times: Vec<f64> = paths.iter().flatten().map(|s| s.time).collect();
        assert!(times.windows(2).all(|w| w[1] >= w[0]));
        // 300 px of outline at 500 pt/s.
        assert!((times.last().unwrap() - 0.6).abs() < 1e-3);

        let ring = &shape_samples(Tool::Ellipse, vec2(0.0, 0.0), vec2(200.0, 100.0), 2.0)[0];
        assert!((ring.first().unwrap().pos - ring.last().unwrap().pos).length() < 1e-3);
        for s in ring {
            let (x, y) = ((s.pos.x - 100.0) / 100.0, (s.pos.y - 50.0) / 50.0);
            assert!((x * x + y * y - 1.0).abs() < 0.02, "{:?}", s.pos);
        }

        let line = &shape_samples(Tool::Line, vec2(5.0, 5.0), vec2(5.0, 5.0), 1.0)[0];
        assert!(line.len() >= 2, "a click still makes a dot");
    }

    #[test]
    fn recent_colours_are_unique_and_newest_first() {
        let mut t = ToolState::default();
        let (r, g) = (Rgba::rgb(1.0, 0.0, 0.0), Rgba::rgb(0.0, 1.0, 0.0));
        t.remember_color(r);
        t.remember_color(g);
        t.remember_color(g);
        t.remember_color(r);
        assert_eq!(t.recent.len(), 2);
        assert_eq!(t.recent[0].to_rgb8(), [255, 0, 0]);
        for i in 0..40 {
            t.remember_color(Rgba::from_u8(i, 0, 0));
        }
        assert_eq!(t.recent.len(), 16);
    }
}
