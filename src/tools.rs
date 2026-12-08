//! The tool set and the state the tools share.

use crate::brush::{Brush, RawSample, presets};
use crate::color::Rgba;
use crate::document::DocId;
use crate::fill::FillOptions;
use eframe::egui::{Key, Vec2, vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tool {
    Brush,
    Eraser,
    Eyedropper,
    Fill,
    Line,
    Rectangle,
    Ellipse,
    Move,
    Pan,
}

impl Tool {
    pub const ALL: [Tool; 9] =
        [Tool::Brush, Tool::Eraser, Tool::Eyedropper, Tool::Fill, Tool::Line, Tool::Rectangle, Tool::Ellipse, Tool::Move, Tool::Pan];

    pub fn name(self) -> &'static str {
        match self {
            Tool::Brush => "Brush",
            Tool::Eraser => "Eraser",
            Tool::Eyedropper => "Colour picker",
            Tool::Fill => "Fill",
            Tool::Line => "Line",
            Tool::Rectangle => "Rectangle",
            Tool::Ellipse => "Ellipse",
            Tool::Move => "Move layer",
            Tool::Pan => "Pan",
        }
    }

    pub fn key(self) -> Key {
        match self {
            Tool::Brush => Key::B,
            Tool::Eraser => Key::E,
            Tool::Eyedropper => Key::I,
            Tool::Fill => Key::G,
            Tool::Line => Key::L,
            Tool::Rectangle => Key::R,
            Tool::Ellipse => Key::O,
            Tool::Move => Key::V,
            Tool::Pan => Key::H,
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Tool::Brush => "Paint with the current brush. Alt picks a colour; Shift+click draws a straight line from the last point.",
            Tool::Eraser => "Erase with the eraser's own brush. Turning a pen over does this automatically.",
            Tool::Eyedropper => "Click or drag to pick the foreground colour from the image.",
            Tool::Fill => "Fill the area under the cursor with the foreground colour.",
            Tool::Line => "Drag to draw a line with the current brush. Shift snaps to 15° steps.",
            Tool::Rectangle => "Drag to draw a rectangle with the current brush. Shift makes it square.",
            Tool::Ellipse => "Drag to draw an ellipse with the current brush. Shift makes it a circle.",
            Tool::Move => "Drag to move the contents of the active layer.",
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
    /// Colour picker: read the whole image rather than the active layer.
    pub pick_merged: bool,
    /// Shapes grow from the press point outwards.
    pub shape_from_center: bool,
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
            pick_merged: true,
            shape_from_center: false,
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

#[cfg(test)]
mod tests {
    use super::*;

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
