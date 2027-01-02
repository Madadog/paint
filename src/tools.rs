//! The tool set and the state the tools share.

use crate::brush::{Brush, RawSample, presets};
use crate::color::Rgba;
use crate::composite::flatten_to_layer;
use crate::document::{DocId, Document};
use crate::fill::{FillOptions, Reach, fill_mask, round};
use crate::gradient::GradientOptions;
use crate::pixel::{Nib, PixelOptions, Stamp};
use crate::resample::Filter;
use crate::selection::{Mask, SelectOp, Selection};
use crate::text::TextOptions;
use crate::tilemap::{Block, TileEditing};
use crate::tiles::IRect;
use crate::vector::{Line, LineBrush, Style};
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
    /// Pick shapes and move, scale and turn them.
    Arrange,
    /// Reshape a path node by node.
    Nodes,
    /// Draw a path node by node.
    Pen,
    ShapeBox,
    ShapeOval,
    /// A polygon or a star.
    ShapeStar,
    /// Part shapes along a line, as panels of a comic.
    Divide,
    /// The pixel tools: every pixel is painted whole or not at all.
    Pencil,
    PixelEraser,
    PixelFill,
    PixelLine,
    PixelBox,
    PixelOval,
    /// A gradient of a few colours, broken up into patterns.
    Dither,
    /// Make what is there lighter or darker, colour by colour.
    Shade,
    /// Change one colour into another.
    Recolour,
    /// Lay the tiles of a tilemap.
    Tiles,
    /// Put down the lines that other tools go by.
    Rulers,
    /// Cut the image down to a frame.
    Crop,
}

/// The toolbox keeps painting, drawing with shapes and drawing by the pixel
/// apart, a tab each. With the pixel tab showing, Specks is in pixel mode:
/// selections, transforms and text keep to whole pixels too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ToolTab {
    #[default]
    Paint,
    Vector,
    Pixel,
}

impl Tool {
    /// Whether paint may stay wet while it is in hand: others work on the
    /// picture as it is, which must not change under them.
    pub fn leaves_wet(self) -> bool {
        matches!(self, Tool::Brush | Tool::Eraser | Tool::Eyedropper | Tool::Pan | Tool::Line | Tool::Rectangle | Tool::Ellipse)
    }
}

impl ToolTab {
    pub const ALL: [ToolTab; 3] = [ToolTab::Paint, ToolTab::Vector, ToolTab::Pixel];

    pub fn name(self) -> &'static str {
        match self {
            ToolTab::Paint => "Paint",
            ToolTab::Vector => "Vector",
            ToolTab::Pixel => "Pixel",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            ToolTab::Paint => "Tools that work on pixels: brushes, fills, selections",
            ToolTab::Vector => "Tools that work on shapes: paths, boxes, ovals and text that can be changed afterwards",
            ToolTab::Pixel => "Pixel mode: tools that paint whole pixels, for pixel art, sprites and tilemaps",
        }
    }

    /// The tools on the tab, in the order they are laid out.
    pub fn tools(self) -> &'static [Tool] {
        match self {
            ToolTab::Paint => &[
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
                Tool::Rulers,
                Tool::Crop,
                Tool::Pan,
            ],
            ToolTab::Vector => &[
                Tool::Arrange,
                Tool::Nodes,
                Tool::Pen,
                Tool::ShapeBox,
                Tool::ShapeOval,
                Tool::ShapeStar,
                Tool::Divide,
                Tool::Text,
                Tool::Rulers,
                Tool::Pan,
            ],
            ToolTab::Pixel => &[
                Tool::Pencil,
                Tool::PixelEraser,
                Tool::Eyedropper,
                Tool::PixelFill,
                Tool::PixelLine,
                Tool::Dither,
                Tool::PixelBox,
                Tool::PixelOval,
                Tool::Shade,
                Tool::Recolour,
                Tool::Tiles,
                Tool::Move,
                Tool::Transform,
                Tool::SelectRect,
                Tool::SelectEllipse,
                Tool::Lasso,
                Tool::Wand,
                Tool::Text,
                Tool::Rulers,
                Tool::Crop,
                Tool::Pan,
            ],
        }
    }
}

impl Tool {
    pub const ALL: [Tool; 35] = [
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
        Tool::Arrange,
        Tool::Nodes,
        Tool::Pen,
        Tool::ShapeBox,
        Tool::ShapeOval,
        Tool::ShapeStar,
        Tool::Divide,
        Tool::Pencil,
        Tool::PixelEraser,
        Tool::PixelFill,
        Tool::PixelLine,
        Tool::PixelBox,
        Tool::PixelOval,
        Tool::Dither,
        Tool::Shade,
        Tool::Recolour,
        Tool::Tiles,
        Tool::Rulers,
        Tool::Crop,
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
            Tool::Arrange => "Arrange",
            Tool::Nodes => "Nodes",
            Tool::Pen => "Pen",
            Tool::ShapeBox => "Shape box",
            Tool::ShapeOval => "Shape oval",
            Tool::ShapeStar => "Shape star",
            Tool::Divide => "Divide",
            Tool::Pencil => "Pencil",
            Tool::PixelEraser => "Pixel eraser",
            Tool::PixelFill => "Pixel fill",
            Tool::PixelLine => "Pixel line",
            Tool::PixelBox => "Pixel box",
            Tool::PixelOval => "Pixel oval",
            Tool::Dither => "Dither",
            Tool::Shade => "Shade",
            Tool::Recolour => "Recolour",
            Tool::Tiles => "Place tiles",
            Tool::Rulers => "Rulers",
            Tool::Crop => "Crop",
        }
    }

    /// The key the tool starts out on. The pixel tools that take the place of
    /// another tool answer to that one's: see [`Self::in_mode`].
    pub fn key(self) -> Option<Key> {
        Some(match self {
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
            Tool::Arrange => Key::Q,
            Tool::Nodes => Key::K,
            Tool::Pen => Key::P,
            Tool::ShapeBox => Key::U,
            Tool::ShapeOval => Key::Y,
            Tool::Shade => Key::J,
            Tool::Tiles => Key::Z,
            _ => return None,
        })
    }

    /// The tools that do the same job by the brush and by the pixel.
    const TWINS: [(Tool, Tool); 7] = [
        (Tool::Brush, Tool::Pencil),
        (Tool::Eraser, Tool::PixelEraser),
        (Tool::Fill, Tool::PixelFill),
        (Tool::Gradient, Tool::Dither),
        (Tool::Line, Tool::PixelLine),
        (Tool::Rectangle, Tool::PixelBox),
        (Tool::Ellipse, Tool::PixelOval),
    ];

    /// The tool that does this one's job in pixel mode, or out of it.
    pub fn in_mode(self, pixel: bool) -> Tool {
        let twin = Self::TWINS
            .iter()
            .find_map(|&(brush, by_pixel)| if pixel { (brush == self).then_some(by_pixel) } else { (by_pixel == self).then_some(brush) });
        twin.unwrap_or(self)
    }

    pub fn hint(self) -> &'static str {
        match self {
            Tool::Brush => "Paint with the current brush. Alt picks a colour; Shift+click draws a straight line from the last point.",
            Tool::Eraser => "Erase with the eraser's own brush. Turning a pen over does this automatically.",
            Tool::Eyedropper => "Click or drag to pick the foreground colour from the image.",
            Tool::Fill => "Fill an area with the foreground colour; hold and go over others like it to fill them too.",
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
            Tool::Lasso => {
                "Draw round an area to select it, or click from point to point. Start with Shift to add, Alt to subtract, both to intersect."
            }
            Tool::Wand => "Click to select the area of similar colour. Shift adds, Alt subtracts, both intersect.",
            Tool::Text => {
                "Click and type, or drag a box for the lines to wrap in. Click a text to change it, or by a path to set text along it. Hold the frame or Ctrl to move it. Ctrl+Enter or a click elsewhere keeps it, Esc gives it up."
            }
            Tool::Pan => "Drag to scroll the view. Space or the middle button does this with any tool.",
            Tool::Arrange => {
                "Click a shape to pick it and drag to move it. Pull a handle of its frame to scale it, the knob above it to turn it. Shift keeps the proportions, or snaps; Alt scales about the middle. Del removes it."
            }
            Tool::Nodes => {
                "Click a path to pick it, then drag its nodes and their control points. Double-click the line to add a node, a node to make it smooth or a corner. Del removes the node."
            }
            Tool::Pen => {
                "Click to place the corners of a path; press and drag for a curve. Click the first node to close it, the last or Enter to finish. Backspace takes a node back, Esc the whole path."
            }
            Tool::ShapeBox => "Drag to draw a box that stays a shape. Shift makes it square; Alt draws from the middle.",
            Tool::ShapeOval => "Drag to draw an oval that stays a shape. Shift makes it a circle; Alt draws from the middle.",
            Tool::ShapeStar => {
                "Drag to draw a star or a polygon that stays a shape. Shift makes its sides alike; Alt draws from the middle."
            }
            Tool::Divide => {
                "Drag a line through shapes to part them, such as a panel of a comic into two. Shift keeps it level or upright. Picked shapes are parted alone."
            }
            Tool::Pencil => "Paint whole pixels. Alt picks a colour; Shift+click draws a straight line from the last point.",
            Tool::PixelEraser => "Clear whole pixels. Shift+click clears a straight line from the last point.",
            Tool::PixelFill => "Fill the area under the cursor with the foreground colour, every pixel of it and no other.",
            Tool::PixelLine => "Drag to draw a line one pixel at a time. Shift makes all its steps the same length.",
            Tool::PixelBox => "Drag to draw a box. Shift makes it square; Alt draws from the middle.",
            Tool::PixelOval => "Drag to draw an oval. Shift makes it a circle; Alt draws from the middle.",
            Tool::Dither => "Drag to lay a gradient of whole colours, broken up into a pattern. Shift snaps to 15° steps.",
            Tool::Shade => "Paint over colours of the ramp to move each one step along it. Shift goes the other way.",
            Tool::Recolour => "Press on a colour and paint: only pixels of that colour change, to the foreground colour.",
            Tool::Tiles => "Lay tiles on a tilemap layer. Pick them in the Tiles panel, or with Alt (drag for several) from the image.",
            Tool::Crop => {
                "Draw a frame round what to keep. Pull its sides and corners, drag inside to move it, outside to turn it. Ctrl+drag along what should be level. Enter crops, Esc starts again."
            }
            Tool::Rulers => {
                "Drag to put down a ruler for strokes to keep to, or drag one that is there, by its line or its ends. Shift snaps to 15° steps, or makes a circle. Del removes it."
            }
        }
    }

    /// The tab of the toolbox the tool is on: the one already showing, if
    /// it is on that.
    pub fn tab(self, showing: ToolTab) -> ToolTab {
        if showing.tools().contains(&self) {
            return showing;
        }
        ToolTab::ALL.into_iter().find(|tab| tab.tools().contains(&self)).unwrap_or(showing)
    }

    /// Tools that make and change shapes rather than paint.
    pub fn is_vector(self) -> bool {
        matches!(self, Tool::Arrange | Tool::Nodes | Tool::Pen | Tool::ShapeBox | Tool::ShapeOval | Tool::ShapeStar | Tool::Divide)
    }

    /// Tools that draw a new shape.
    pub fn draws_shape(self) -> bool {
        matches!(self, Tool::Pen | Tool::ShapeBox | Tool::ShapeOval | Tool::ShapeStar)
    }

    /// Tools that paint whole pixels.
    pub fn by_pixel(self) -> bool {
        use Tool::*;
        matches!(self, Pencil | PixelEraser | PixelFill | PixelLine | PixelBox | PixelOval | Dither | Shade | Recolour)
    }

    /// Pixel tools with a tip that follows the pointer.
    pub fn has_nib(self) -> bool {
        matches!(self, Tool::Pencil | Tool::PixelEraser | Tool::Shade | Tool::Recolour)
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
    /// Those go by the shapes they make.
    pub by_shapes: bool,
    /// Width and height typed in the option bar change together.
    pub linked: bool,
    /// What the handles do.
    pub reshape: Reshape,
    /// How many parts a new mesh has across and down.
    pub parts: [usize; 2],
}

/// What the transform tool's handles do to the block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Reshape {
    /// Scale and turn it as a whole.
    #[default]
    Frame,
    /// Move its corners one by one.
    Corners,
    /// Bend it by points laid over it.
    Mesh,
}

impl Default for TransformOptions {
    fn default() -> Self {
        Self { hard: false, by_shapes: false, linked: true, reshape: Reshape::Frame, parts: [3, 3] }
    }
}

/// How new shapes are painted.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct VectorOptions {
    pub fill: bool,
    pub outline: bool,
    /// The outline's width, in pixels.
    pub width: f32,
    /// Draw the outline with the brush in hand rather than as a plain line.
    pub brush: bool,
    /// Let that brush press lightly at both ends.
    pub taper: bool,
    /// Dashes, ends and corners.
    pub line: Line,
    /// The room left between the parts of a shape that is divided.
    pub gap: f32,
    /// How far the corners of new boxes and stars are rounded, in pixels.
    pub round: f32,
    /// How many corners or points a star has, and how deep it goes in between
    /// them, from 0 for a polygon.
    pub points: u32,
    pub depth: f32,
}

impl Default for VectorOptions {
    fn default() -> Self {
        Self {
            fill: true,
            outline: false,
            width: 4.0,
            brush: false,
            taper: false,
            line: Line::default(),
            gap: 12.0,
            round: 0.0,
            points: 5,
            depth: 0.5,
        }
    }
}

/// The widest and narrowest outlines.
pub const OUTLINE_WIDTHS: std::ops::RangeInclusive<f32> = 0.5..=500.0;

impl VectorOptions {
    /// The colours a new shape gets. The foreground colour is the
    /// shape's own: its fill, or its outline if it has no fill. An outline
    /// round a fill takes the background colour, to stand out from it.
    /// A shape with neither would be nothing, so it is given an outline.
    pub fn style(&self, fg: Rgba, bg: Rgba) -> Style {
        let outline = self.outline || !self.fill;
        let width = self.width.clamp(*OUTLINE_WIDTHS.start(), *OUTLINE_WIDTHS.end());
        let style = Style::new(self.fill.then_some(fg), outline.then_some(if self.fill { bg } else { fg }), width);
        Style { line: self.line, ..style }
    }
}

/// How the lasso is laid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Lassoing {
    /// Drawn by hand in one go.
    #[default]
    Free,
    /// From point to point, straight.
    Straight,
    /// From point to point, along the edges in the picture.
    Edges,
}

impl Lassoing {
    pub const ALL: [Lassoing; 3] = [Lassoing::Free, Lassoing::Straight, Lassoing::Edges];

    pub fn name(self) -> &'static str {
        match self {
            Lassoing::Free => "Freehand",
            Lassoing::Straight => "Straight",
            Lassoing::Edges => "Along edges",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Lassoing::Free => "Hold and draw round the area",
            Lassoing::Straight => "Click from corner to corner. Shift keeps to steps of 15°.",
            Lassoing::Edges => "Click here and there along something: the line finds the way along its edge by itself",
        }
    }
}

/// How the selection tools work.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SelectOptions {
    /// What a new area does to the selection when no modifier key says.
    pub op: SelectOp,
    pub lasso: Lassoing,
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
    /// Magic wand: openings up to this wide count as closed.
    pub gap: f32,
    /// Magic wand: this much further, under the lines.
    pub grow: f32,
}

impl Default for SelectOptions {
    fn default() -> Self {
        Self {
            op: SelectOp::Replace,
            lasso: Lassoing::Free,
            feather: 0.0,
            antialias: true,
            tolerance: 0.15,
            contiguous: true,
            sample_merged: true,
            gap: 0.0,
            grow: 0.0,
        }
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

/// What chooses its tiles by itself: a terrain by its place in the set, or
/// one kind of a ground, the first of which is 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Joining {
    Terrain(usize),
    Ground(usize, u8),
}

/// What the tile tool does with a press.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TileMode {
    /// Put the picked tiles down along the pointer's way.
    #[default]
    Stamp,
    Erase,
    /// Cover a box with the picked tiles, over and over.
    Box,
    /// Cover all cells that are alike and touch.
    Fill,
    /// Lay a terrain, whose tiles choose themselves.
    Terrain,
}

impl TileMode {
    pub const ALL: [TileMode; 5] = [TileMode::Stamp, TileMode::Erase, TileMode::Box, TileMode::Fill, TileMode::Terrain];

    pub fn name(self) -> &'static str {
        match self {
            TileMode::Stamp => "Place",
            TileMode::Erase => "Remove",
            TileMode::Box => "Box",
            TileMode::Fill => "Fill",
            TileMode::Terrain => "Terrain",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            TileMode::Stamp => "Put the picked tiles down where you press and drag",
            TileMode::Erase => "Empty the cells you press on or drag over",
            TileMode::Box => "Drag out a box to cover it with the picked tiles",
            TileMode::Fill => "Cover all cells that hold the same and touch the one you click",
            TileMode::Terrain => {
                "Paint with the terrain or ground picked in the Tiles panel: its tiles choose themselves to join up. Shift takes it away."
            }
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
    /// How new shapes are painted.
    pub vector: VectorOptions,
    pub pixel: PixelOptions,
    /// A piece of an image the pencil paints with, instead of its own tip.
    pub stamp: Option<Stamp>,
    pub tile_mode: TileMode,
    /// The terrain or ground to lay, and the tileset it is in.
    pub terrain: Option<(u64, Joining)>,
    /// The tiles the tile tool puts down.
    pub block: Block,
    pub tile_editing: TileEditing,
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
            vector: VectorOptions::default(),
            pixel: PixelOptions::default(),
            stamp: None,
            tile_mode: TileMode::Stamp,
            terrain: None,
            block: Block::default(),
            tile_editing: TileEditing::default(),
            scale_filter: Filter::Cubic,
            clone_source: None,
            recent: Vec::new(),
        }
    }
}

impl ToolState {
    /// How the next shape is painted.
    pub fn shape_style(&self) -> Style {
        let mut style = self.vector.style(self.fg, self.bg);
        if self.vector.brush && style.stroke.is_some() {
            style.brush = LineBrush::of(&self.brush, self.vector.taper);
        }
        style
    }

    /// The brush the current tool paints with.
    pub fn active_brush(&self) -> &Brush {
        if self.tool == Tool::Eraser { &self.eraser } else { &self.brush }
    }

    pub fn active_brush_mut(&mut self) -> &mut Brush {
        if self.tool == Tool::Eraser { &mut self.eraser } else { &mut self.brush }
    }

    /// The pixels the pixel tool in hand covers at once.
    pub fn nib(&self) -> Nib {
        match &self.stamp {
            Some(stamp) if self.tool == Tool::Pencil => Nib::stamp(stamp),
            _ => Nib::new(self.pixel.size, self.pixel.round),
        }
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
    let (x, y) = round(x, y, [doc.width(), doc.height()], doc.wrap)?;
    let merged;
    let reference = if opt.sample_merged {
        merged = flatten_to_layer(doc.source());
        &merged
    } else {
        doc.target()
    };
    let (rect, cover) = fill_mask(
        reference,
        (x, y),
        &Reach { tolerance: opt.tolerance, contiguous: opt.contiguous, gap: opt.gap, grow: opt.grow, around: doc.wrap },
    )?;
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
    use crate::vector::Paint;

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
        let mut keys: Vec<_> = Tool::ALL.iter().filter_map(|t| t.key()).collect();
        let count = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), count);
        // A tool without a key of its own stands in for one that has, all but
        // these. (The last four are on keys with Shift.)
        let other = [Tool::Recolour, Tool::Rulers, Tool::Crop, Tool::Divide, Tool::ShapeStar];
        for tool in Tool::ALL.into_iter().filter(|t| t.key().is_none() && !other.contains(t)) {
            assert_eq!(tool.in_mode(false).in_mode(true), tool);
            assert!(tool.in_mode(false).key().is_some(), "{tool:?}");
        }
    }

    #[test]
    fn every_tool_is_on_a_tab() {
        for tool in Tool::ALL {
            assert!(ToolTab::ALL.iter().any(|tab| tab.tools().contains(&tool)), "{tool:?}");
        }
        // The tab stays where it is for a tool that is on both.
        assert_eq!(Tool::Text.tab(ToolTab::Vector), ToolTab::Vector);
        assert_eq!(Tool::Text.tab(ToolTab::Paint), ToolTab::Paint);
        assert_eq!(Tool::Pen.tab(ToolTab::Paint), ToolTab::Vector);
        assert_eq!(Tool::Brush.tab(ToolTab::Vector), ToolTab::Paint);
        assert!(ToolTab::Paint.tools().iter().all(|t| !t.is_vector()));
    }

    #[test]
    fn a_new_shape_takes_the_foreground_colour() {
        let (fg, bg) = (Rgba::rgb(1.0, 0.0, 0.0), Rgba::WHITE);
        let style = |fill, outline| {
            let style = VectorOptions { fill, outline, width: 3.0, ..VectorOptions::default() }.style(fg, bg);
            (style.fill.as_ref().map(Paint::colour), style.stroke().map(Paint::colour))
        };
        assert_eq!(style(true, false), (Some(fg), None));
        assert_eq!(style(false, true), (None, Some(fg)));
        assert_eq!(style(true, true), (Some(fg), Some(bg)));
        // Neither would be nothing at all.
        assert_eq!(style(false, false), (None, Some(fg)));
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
