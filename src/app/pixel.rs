//! The pixel tools at work: pencils, shapes, dithered gradients and tiles
//! on a canvas, their options, and the commands of the Pixel menu.

use super::{App, Cmd, dialogs};
use crate::brush::RawSample;
use crate::color::Rgba;
use crate::document::{DocId, Document};
use crate::pixel::{self, Body, Dither, Ink, MAX_RAMP, Nib, Pattern, PixelStroke, SIZES, ShadeBy, Stamp, Through};
use crate::rulers::Ruled;
use crate::tilemap::{Block, Cell};
use crate::tiles::IRect;
use crate::tools::{Tool, ToolTab, constrain_shape};
use crate::view::{View, ViewId, ViewTransform, paint_outline};
use eframe::egui::{self, Color32, Modifiers, PointerButton, RichText, Sense, Slider, Vec2, vec2};

/// A pixel tool between press and release.
pub struct PixelDrag {
    pub view: ViewId,
    pub doc: DocId,
    pub button: PointerButton,
    tool: Tool,
    start: Vec2,
    end: Vec2,
    stroke: PixelStroke,
    /// What the shape on screen was drawn from.
    shown: Option<(Vec2, Vec2, Modifiers)>,
    /// Where the pointer itself went down.
    pressed: Vec2,
    /// The rulers a tip goes along.
    pub ruled: Option<Ruled>,
}

impl PixelDrag {
    /// Where the gradient being dragged out starts and ends.
    pub fn gradient_line(&self, modifiers: Modifiers) -> Option<(Vec2, Vec2)> {
        (self.tool == Tool::Dither).then(|| constrain_shape(Tool::Line, self.start, self.end, modifiers.shift, false))
    }
}

/// The tile tool between press and release.
pub struct TileDrag {
    pub view: ViewId,
    pub doc: DocId,
    pub button: PointerButton,
    what: Laying,
    /// The cell the drag began in, and the one it has got to.
    start: (i32, i32),
    last: (i32, i32),
    changed: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Laying {
    Tiles,
    Nothing,
    Box {
        erase: bool,
    },
    /// A terrain by its place in the set, or none of any.
    Terrain(Option<usize>),
    /// A kind of a ground, or with 0 the end of it.
    Ground(usize, u8),
    /// Take up tiles from the map instead.
    Pick,
}

/// The pixel a place on the canvas is in.
pub fn pixel_at(p: Vec2) -> (i32, i32) {
    (p.x.floor() as i32, p.y.floor() as i32)
}

/// The two opposite corners of the box a drag describes: whole pixels, both
/// inside it.
fn box_corners(start: Vec2, end: Vec2, square: bool, from_centre: bool) -> ((i32, i32), (i32, i32)) {
    let (a, mut b) = (pixel_at(start), pixel_at(end));
    if square {
        let side = (b.0 - a.0).abs().max((b.1 - a.1).abs());
        let toward = |d: i32| if d < 0 { -side } else { side };
        b = (a.0 + toward(b.0 - a.0), a.1 + toward(b.1 - a.1));
    }
    if from_centre { ((2 * a.0 - b.0, 2 * a.1 - b.1), b) } else { (a, b) }
}

/// Where on the grid a block goes when it is dragged along from `start`:
/// always whole blocks away from there, so that they join up.
fn block_corner(block: &Block, start: (i32, i32), at: (i32, i32)) -> (i32, i32) {
    let snap = |s: i32, v: i32, side: i32| s + (v - s).div_euclid(side.max(1)) * side.max(1);
    (snap(start.0, at.0, block.w), snap(start.1, at.1, block.h))
}

/// The cells from one to another, both among them.
fn cells_between(a: (i32, i32), b: (i32, i32)) -> IRect {
    pixel::span(a, b)
}

/// Paint whole pixels of the document straight onto the screen.
fn paint_pixels(painter: &egui::Painter, t: &ViewTransform, pixels: impl Iterator<Item = (i32, i32)>, colour: Color32) {
    let mut mesh = egui::Mesh::default();
    for (x, y) in pixels {
        let (x, y) = (x as f32, y as f32);
        let base = mesh.vertices.len() as u32;
        for corner in [vec2(x, y), vec2(x + 1.0, y), vec2(x + 1.0, y + 1.0), vec2(x, y + 1.0)] {
            mesh.colored_vertex(t.doc_to_screen(corner), colour);
        }
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base, base + 2, base + 3);
    }
    painter.add(egui::Shape::mesh(mesh));
}

fn box_outline(r: IRect) -> [Vec2; 5] {
    let (x0, y0, x1, y1) = (r.x0 as f32, r.y0 as f32, r.x1 as f32, r.y1 as f32);
    [vec2(x0, y0), vec2(x1, y0), vec2(x1, y1), vec2(x0, y1), vec2(x0, y0)]
}

impl App {
    /// Whether the pixel tools are out, and everything else keeps to whole
    /// pixels.
    pub(super) fn pixel_mode(&self) -> bool {
        self.ui.tool_tab == ToolTab::Pixel
    }

    /// Go in or out of pixel mode, with the tool that does the same job.
    pub(super) fn set_pixel_mode(&mut self, on: bool) {
        if self.pixel_mode() == on {
            return;
        }
        let tab = if on { ToolTab::Pixel } else { ToolTab::Paint };
        let tool = self.tools.tool.in_mode(on);
        self.tools.tool = if tab.tools().contains(&tool) { tool } else { tab.tools()[0] };
        self.ui.tool_tab = tab;
        self.notify(if on { "Pixel mode: every pixel is painted whole or not at all" } else { "Pixel mode off" });
    }

    /// What the pencil and its like put on the image.
    fn pencil_ink(&self, doc: &Document) -> Ink {
        let opt = &self.tools.pixel;
        let ink = |c| pixel::ink(&doc.state.space, c);
        Ink::Paint { front: ink(self.tools.fg), back: opt.pattern_back.then(|| ink(self.tools.bg)), pattern: opt.pattern }
    }

    /// A press with one of the pixel tools.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn pixel_press(
        &mut self,
        view: ViewId,
        di: usize,
        at: Vec2,
        zoom: f32,
        button: PointerButton,
        modifiers: Modifiers,
        pen_eraser: bool,
    ) {
        let tool = self.tools.tool;
        let doc = &self.docs[di].doc;
        let id = doc.id;
        let (x, y) = pixel_at(at);
        let opt = &self.tools.pixel;
        let erase = tool == Tool::PixelEraser || (pen_eraser && tool != Tool::PixelFill);
        let ink = match tool {
            _ if erase => Ink::Erase { pattern: opt.pattern },
            Tool::Shade => {
                let up = opt.lighten != modifiers.shift;
                match opt.shade {
                    ShadeBy::Lightness => Ink::Lighten { by: if up { opt.step } else { -opt.step } },
                    ShadeBy::Ramp => {
                        let ramp: Vec<_> = opt.ramp_colours().into_iter().map(|c| pixel::ink(&doc.state.space, c)).collect();
                        if ramp.len() < 2 {
                            self.notify("The ramp needs at least two colours to go from one to the next.");
                            return;
                        }
                        Ink::Shade { ramp, up }
                    }
                }
            }
            Tool::Recolour => {
                let from = doc.target().get(x, y);
                if from[3] == 0 {
                    self.notify("Press on the colour that should change.");
                    return;
                }
                Ink::Replace { from, to: pixel::ink(&doc.state.space, self.tools.fg) }
            }
            _ => self.pencil_ink(doc),
        };
        if tool == Tool::PixelFill {
            let (x, y) = self.wrapped(di, x, y);
            if pixel::fill(&mut self.docs[di].doc, x, y, &ink, &self.tools.pixel) {
                self.tools.remember_color(self.tools.fg);
            }
            return;
        }
        // Boxes, lines and gradients are drawn with the plain tip.
        let nib = if tool.has_nib() || matches!(tool, Tool::PixelLine | Tool::PixelBox | Tool::PixelOval) {
            self.tools.nib()
        } else {
            Nib::new(1, false)
        };
        let from = self.last_stroke_end.filter(|(d, _)| *d == id && modifiers.shift && matches!(tool, Tool::Pencil | Tool::PixelEraser));
        let label = if erase { "Erase" } else { tool.name() };
        let pressed = at;
        let (mut at, mut ruled) = (at, None);
        if tool.has_nib() && from.is_none() {
            let mut first = RawSample::new(at.x, at.y, 1.0, 0.0);
            ruled = self.ruled(di, &mut first, zoom);
            at = first.pos;
        } else if let Some((_, from)) = from {
            at = self.joined_end(di, Tool::PixelLine, from, at, zoom);
        } else {
            at = self.joined(di, at, zoom);
        }
        let mut stroke = PixelStroke::begin(&mut self.docs[di].doc, ink, nib, opt.perfect, label);
        if tool.has_nib() {
            if let Some((_, from)) = from {
                stroke.to(&mut self.docs[di].doc, from);
            }
            stroke.to(&mut self.docs[di].doc, at);
        }
        let drag = PixelDrag { view, doc: id, button, tool, start: at, end: at, stroke, shown: None, pressed, ruled };
        self.drag = super::canvas::Drag::Pixel(Box::new(drag));
    }

    /// A pixel's place on a canvas that repeats.
    fn wrapped(&self, di: usize, x: i32, y: i32) -> (i32, i32) {
        let d = &self.docs[di].doc;
        (if d.wrap[0] { x.rem_euclid(d.width()) } else { x }, if d.wrap[1] { y.rem_euclid(d.height()) } else { y })
    }

    pub(super) fn pixel_moved(&mut self, drag: &mut PixelDrag, di: usize, at: Vec2, zoom: f32) {
        if drag.tool.has_nib() {
            let to: Vec<Vec2> = match &mut drag.ruled {
                Some(ruled) => ruled.follow(&[RawSample::new(at.x, at.y, 1.0, 0.0)]).iter().map(|s| s.pos).collect(),
                None => vec![at],
            };
            for at in to {
                drag.stroke.to(&mut self.docs[di].doc, at);
                drag.end = at;
            }
            return;
        }
        drag.start = self.joined(di, drag.pressed, zoom);
        drag.end = self.joined_end(di, drag.tool, drag.start, at, zoom);
        if matches!(drag.tool, Tool::PixelBox | Tool::PixelOval) {
            // A guide runs between pixels: a side to the right of a box that
            // has joined one is made of those on its left.
            let (from, to) = (drag.pressed, at);
            let (start, end) = (&mut drag.start, &mut drag.end);
            for side in 0..2 {
                if start[side] > end[side] && start[side] != from[side] {
                    start[side] -= 0.5;
                } else if end[side] > start[side] && end[side] != to[side] {
                    end[side] -= 0.5;
                }
            }
        }
    }

    /// Draw the shape being dragged out as it now stands.
    pub(super) fn pixel_frame(&mut self, drag: &mut PixelDrag, di: usize, modifiers: Modifiers) {
        let key = (drag.start, drag.end, Modifiers { shift: modifiers.shift, alt: modifiers.alt, ..Default::default() });
        if drag.tool.has_nib() || drag.shown == Some(key) || !drag.stroke.is_live(&self.docs[di].doc) {
            return;
        }
        drag.shown = Some(key);
        let front = self.pencil_ink(&self.docs[di].doc);
        let doc = &mut self.docs[di].doc;
        let opt = &self.tools.pixel;
        let (a, b) = (pixel_at(drag.start), pixel_at(drag.end));
        if let Some((from, to)) = drag.gradient_line(modifiers) {
            let colours = pixel::gradient_colours(opt, &doc.state.space, self.tools.fg, self.tools.bg);
            drag.stroke.gradient(doc, from, to, &colours, opt);
            return;
        }
        drag.stroke.wipe(doc);
        if drag.tool == Tool::PixelLine {
            let line = if modifiers.shift { pixel::even_line(a, b) } else { pixel::line(a, b) };
            drag.stroke.trace(doc, &line);
            return;
        }
        let (a, b) = box_corners(drag.start, drag.end, modifiers.shift, modifiers.alt != self.tools.shape_from_center);
        // Off the canvas there is nothing to paint, however far it goes.
        let area = pixel::span(a, b);
        let oval = drag.tool == Tool::PixelOval;
        if opt.body != Body::Outline {
            let rows = if oval { pixel::oval_rows(area) } else { (area.y0..area.y1).map(|y| (y, area.x0, area.x1)).collect() };
            let ink = match (opt.body, front) {
                (Body::Both, Ink::Paint { .. }) => {
                    Ink::Paint { front: pixel::ink(&doc.state.space, self.tools.bg), back: None, pattern: Pattern::Solid }
                }
                (_, ink) => ink,
            };
            drag.stroke.flood(doc, &rows, ink);
        }
        if opt.body != Body::Filled {
            let edge = if oval { pixel::oval_edge(area) } else { pixel::box_edge(area) };
            drag.stroke.trace(doc, &edge);
        }
    }

    pub(super) fn pixel_release(&mut self, mut drag: PixelDrag, di: usize, modifiers: Modifiers) {
        // Pressing a gradient tool without dragging is no gradient.
        if drag.tool == Tool::Dither && pixel_at(drag.start) == pixel_at(drag.end) {
            drag.stroke.cancel(&mut self.docs[di].doc);
            self.notify("Drag to say where the gradient starts and ends.");
            return;
        }
        self.pixel_frame(&mut drag, di, modifiers);
        let (doc, tool, end) = (drag.doc, drag.tool, drag.end);
        if drag.stroke.end(&mut self.docs[di].doc) && !matches!(tool, Tool::PixelEraser | Tool::Shade) {
            self.tools.remember_color(self.tools.fg);
        }
        self.last_stroke_end = Some((doc, end));
    }

    pub(super) fn pixel_cancel(&mut self, drag: PixelDrag) {
        if let Some(di) = self.doc_index(drag.doc) {
            drag.stroke.cancel(&mut self.docs[di].doc);
        }
    }

    // -------------------------------------------------------------- tiles

    pub(super) fn tiles_press(&mut self, view: ViewId, di: usize, at: Vec2, button: PointerButton, modifiers: Modifiers, pen_eraser: bool) {
        let doc = &self.docs[di].doc;
        let id = doc.id;
        let Some((map, _)) = doc.active_map() else {
            self.notify("Tiles go on a tilemap layer. Make one in the Tiles panel, or with Pixel ▸ New Tilemap Layer.");
            return;
        };
        let (x, y) = pixel_at(at);
        let cell = map.cell_of(x, y);
        let mode = self.tools.tile_mode;
        use crate::tools::{Joining, TileMode};
        let what = match mode {
            _ if modifiers.alt => Laying::Pick,
            TileMode::Box => Laying::Box { erase: pen_eraser },
            TileMode::Erase => Laying::Nothing,
            TileMode::Terrain => match self.tools.terrain.filter(|(set, _)| *set == map.tileset).map(|t| t.1) {
                Some(Joining::Ground(n, _)) if pen_eraser || modifiers.shift => Laying::Ground(n, 0),
                _ if pen_eraser || modifiers.shift => Laying::Terrain(None),
                Some(Joining::Terrain(n)) => Laying::Terrain(Some(n)),
                Some(Joining::Ground(n, kind)) => Laying::Ground(n, kind),
                None => {
                    self.notify("Pick a terrain in the Tiles panel, or make one there first.");
                    return;
                }
            },
            _ if pen_eraser => Laying::Nothing,
            TileMode::Stamp | TileMode::Fill => Laying::Tiles,
        };
        let block = &self.tools.block;
        if matches!(what, Laying::Tiles | Laying::Box { erase: false }) && (block.is_empty() || block.tileset != map.tileset) {
            self.notify("Pick a tile to place in the Tiles panel, or Alt+click one on the image.");
            return;
        }
        if mode == TileMode::Fill && what == Laying::Tiles {
            let cells: Vec<_> = map
                .alike(cell.0, cell.1, self.tools.pixel.contiguous)
                .into_iter()
                .map(|(c, r)| (c, r, block.spread(map, cell, (c, r))))
                .collect();
            self.set_cells(di, "Fill with tiles", &cells);
            return;
        }
        let label = match what {
            Laying::Tiles => Some("Place tiles"),
            Laying::Nothing | Laying::Terrain(None) => Some("Remove tiles"),
            Laying::Terrain(_) => Some("Lay terrain"),
            Laying::Ground(..) => Some("Lay ground"),
            _ => None,
        };
        if let Some(label) = label {
            self.docs[di].doc.checkpoint(label);
        }
        let mut drag = TileDrag { view, doc: id, button, what, start: cell, last: cell, changed: false };
        self.lay_tiles(&mut drag, di, cell);
        self.drag = super::canvas::Drag::Tiles(Box::new(drag));
    }

    /// Change cells as a step of its own, if it changes anything.
    fn set_cells(&mut self, di: usize, label: &str, cells: &[(i32, i32, Cell)]) {
        let d = &mut self.docs[di].doc;
        d.checkpoint(label);
        if !d.set_cells(cells) {
            d.discard_checkpoint();
        }
    }

    /// Put tiles down in the cell the pointer is over.
    fn lay_tiles(&mut self, drag: &mut TileDrag, di: usize, at: (i32, i32)) {
        let cells: Vec<_> = match drag.what {
            Laying::Tiles => {
                let (c, r) = block_corner(&self.tools.block, drag.start, at);
                let Some((map, _)) = self.docs[di].doc.active_map() else { return };
                self.tools.block.at(map, c, r).collect()
            }
            Laying::Nothing => vec![(at.0, at.1, Cell::EMPTY)],
            Laying::Terrain(terrain) => {
                drag.changed |= self.docs[di].doc.lay_terrain(&[at], terrain);
                return;
            }
            Laying::Ground(ground, kind) => {
                drag.changed |= self.docs[di].doc.lay_ground(&[at], ground, kind);
                return;
            }
            _ => return,
        };
        drag.changed |= self.docs[di].doc.set_cells(&cells);
    }

    pub(super) fn tiles_moved(&mut self, drag: &mut TileDrag, di: usize, at: Vec2) {
        let (x, y) = pixel_at(at);
        let Some(cell) = self.docs[di].doc.active_map().map(|(m, _)| m.cell_of(x, y)) else { return };
        if cell == drag.last {
            return;
        }
        // Far outside the canvas there is no need to visit every cell.
        if (cell.0 - drag.last.0).abs().max((cell.1 - drag.last.1).abs()) < 10_000 {
            for step in pixel::line(drag.last, cell).into_iter().skip(1) {
                self.lay_tiles(drag, di, step);
            }
        }
        drag.last = cell;
    }

    pub(super) fn tiles_release(&mut self, drag: TileDrag, di: usize) {
        let d = &mut self.docs[di].doc;
        let area = cells_between(drag.start, drag.last);
        match drag.what {
            Laying::Tiles | Laying::Nothing | Laying::Terrain(_) | Laying::Ground(..) => {
                if !drag.changed {
                    d.discard_checkpoint();
                }
            }
            Laying::Box { erase } => {
                let Some(map) = d.active_map().map(|(m, _)| m.laid) else { return };
                let inside = area.intersect(IRect::from_size(map.cols, map.rows));
                let first = (area.x0, area.y0);
                let cell = |c, r| if erase { Cell::EMPTY } else { self.tools.block.spread(&map, first, (c, r)) };
                let cells: Vec<_> = (inside.y0..inside.y1)
                    .flat_map(|r| (inside.x0..inside.x1).map(move |c| (c, r)))
                    .map(|(c, r)| (c, r, cell(c, r)))
                    .collect();
                self.set_cells(di, if erase { "Remove tiles" } else { "Place tiles" }, &cells);
            }
            Laying::Pick => {
                let Some((map, _)) = d.active_map() else { return };
                let block = Block::from_map(map, area.intersect(IRect::from_size(map.cols, map.rows)));
                if block.is_empty() {
                    self.notify("There are no tiles there to pick up");
                } else {
                    self.tools.block = block;
                }
            }
        }
    }

    pub(super) fn tiles_cancel(&mut self, drag: TileDrag) {
        if let Some(di) = self.doc_index(drag.doc)
            && matches!(drag.what, Laying::Tiles | Laying::Nothing | Laying::Terrain(_) | Laying::Ground(..))
        {
            self.docs[di].doc.revert_checkpoint();
        }
    }

    // ----------------------------------------------------------- overlays

    /// What the tool in hand would touch, drawn over the canvas.
    pub(super) fn pixel_overlay(&self, painter: &egui::Painter, view: &View, t: &ViewTransform, di: usize, pointer: Vec2) {
        let tool = self.tools.tool;
        let doc = &self.docs[di].doc;
        if tool == Tool::Tiles {
            self.tiles_overlay(painter, t, doc, pointer);
            return;
        }
        if !tool.by_pixel() || tool == Tool::Dither {
            return;
        }
        let nib = if tool == Tool::PixelFill { Nib::new(1, false) } else { self.tools.nib() };
        let (cx, cy) = nib.corner(pointer);
        // The line that a Shift+click would draw.
        if self.drag.is_none()
            && matches!(tool, Tool::Pencil | Tool::PixelEraser)
            && painter.ctx().input(|i| i.modifiers.shift)
            && let Some((d, from)) = self.last_stroke_end
            && d == doc.id
        {
            let line = pixel::line(nib.corner(from), (cx, cy));
            if line.len() * (nib.w * nib.h) as usize <= 200_000 {
                let colour = if tool == Tool::Pencil { self.on_screen(self.tools.fg) } else { Color32::from_white_alpha(90) };
                let covered: Vec<_> = nib.covered().collect();
                let pixels: std::collections::HashSet<_> =
                    line.iter().flat_map(|(x, y)| covered.iter().map(move |(nx, ny)| (x + nx, y + ny))).collect();
                paint_pixels(painter, t, pixels.into_iter(), colour);
            }
        }
        // Too small to see, the outline would only hide the pixel.
        if view.zoom * nib.w.max(nib.h) as f32 <= 4.0 {
            return;
        }
        let corner = vec2(cx as f32, cy as f32);
        let edge = nib.edge();
        for (width, colour) in [(2.5, Color32::from_black_alpha(150)), (1.0, Color32::WHITE)] {
            for [a, b] in &edge {
                painter.line_segment([t.doc_to_screen(corner + *a), t.doc_to_screen(corner + *b)], egui::Stroke::new(width, colour));
            }
        }
    }

    fn tiles_overlay(&self, painter: &egui::Painter, t: &ViewTransform, doc: &Document, pointer: Vec2) {
        let Some((map, set)) = doc.active_map() else { return };
        let (x, y) = pixel_at(pointer);
        let at = map.cell_of(x, y);
        // The lines round some cells: of one box for all, or else each its own.
        let around = |cells: &[(i32, i32)]| {
            let (Some(first), Some(last)) = (cells.first(), cells.last()) else { return };
            if map.grid.is_square() {
                paint_outline(painter, t, &box_outline(map.cell_rect(first.0, first.1).union(map.cell_rect(last.0, last.1))));
                return;
            }
            let outline = map.grid.outline();
            for (c, r) in cells.iter().take(2000) {
                let b = map.cell_rect(*c, *r);
                let at = vec2(b.x0 as f32, b.y0 as f32);
                let line: Vec<Vec2> = outline.iter().chain(outline.first()).map(|p| at + *p).collect();
                paint_outline(painter, t, &line);
            }
        };
        let of = |area: IRect| -> Vec<(i32, i32)> { (area.y0..area.y1).flat_map(|r| (area.x0..area.x1).map(move |c| (c, r))).collect() };
        let laying = match &self.drag {
            super::canvas::Drag::Tiles(drag) => Some((drag.what, drag.start, drag.last)),
            _ => None,
        };
        if let Some((Laying::Box { .. } | Laying::Pick, start, last)) = laying {
            around(&of(cells_between(start, last)));
            return;
        }
        let picking = painter.ctx().input(|i| i.modifiers.alt);
        let block = &self.tools.block;
        let stamps = self.tools.tile_mode == crate::tools::TileMode::Stamp && !picking;
        if !stamps || block.is_empty() || block.tileset != map.tileset {
            around(&[at]);
            return;
        }
        let (c, r) = match laying {
            Some((_, start, _)) => block_corner(block, start, at),
            None => at,
        };
        // The tiles as they would lie, faintly until they do.
        if laying.is_none()
            && let Some(sheet) = self.tile_sheet(doc.id, set)
        {
            for (c, r, cell) in block.at(map, c, r) {
                sheet.paint(painter, cell, box_corners_on_screen(t, map.tile_rect(set, c, r)), Color32::from_white_alpha(190));
            }
        }
        let cells: Vec<_> = of(IRect::from_size(block.w, block.h)).into_iter().map(|d| map.moved((c, r), d, block.pushed)).collect();
        around(&cells);
    }

    /// The lines between the tiles of the active layer.
    pub(super) fn tile_grid(&self, painter: &egui::Painter, view: &View, t: &ViewTransform, rect: egui::Rect, di: usize) {
        let doc = &self.docs[di].doc;
        let Some((map, _)) = doc.active_map().filter(|_| self.ui.tile_grid) else { return };
        let least = if map.grid.is_square() { 6.0 } else { 10.0 };
        if map.grid.cell[0].min(map.grid.cell[1]) as f32 * view.zoom < least {
            return;
        }
        let seen = view.visible_doc_rect(rect, doc.bounds());
        if seen.is_empty() {
            return;
        }
        let cells = map.cells_near(seen);
        let line = egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(90, 200, 255, 90));
        if !map.grid.is_square() {
            // Half of each cell's lines: its neighbours draw the others.
            let outline = map.grid.outline();
            let half = &outline[..=outline.len() / 2];
            for (c, r) in (cells.y0..cells.y1).flat_map(|r| (cells.x0..cells.x1).map(move |c| (c, r))) {
                let b = map.cell_rect(c, r);
                let at = vec2(b.x0 as f32, b.y0 as f32);
                for ends in half.windows(2) {
                    if let Some([a, b]) = within(seen, at + ends[0], at + ends[1]) {
                        painter.line_segment([t.doc_to_screen(a), t.doc_to_screen(b)], line);
                    }
                }
            }
            return;
        }
        let (y0, y1) = (seen.y0 as f32, seen.y1 as f32);
        for c in cells.x0 + 1..cells.x1 {
            let x = map.cell_rect(c, 0).x0 as f32;
            painter.line_segment([t.doc_to_screen(vec2(x, y0)), t.doc_to_screen(vec2(x, y1))], line);
        }
        let (x0, x1) = (seen.x0 as f32, seen.x1 as f32);
        for r in cells.y0 + 1..cells.y1 {
            let y = map.cell_rect(0, r).y0 as f32;
            painter.line_segment([t.doc_to_screen(vec2(x0, y)), t.doc_to_screen(vec2(x1, y))], line);
        }
    }

    // ------------------------------------------------------------ options

    /// The options of the pixel tools, along the top.
    pub(super) fn pixel_options(&mut self, ui: &mut egui::Ui) {
        let tool = self.tools.tool;
        if tool == Tool::Tiles {
            self.tile_options(ui);
            return;
        }
        let stamped = self.tools.stamp.is_some() && tool == Tool::Pencil;
        if stamped {
            let stamp = self.tools.stamp.as_ref().unwrap();
            ui.label(format!("Tip from the image, {} × {}", stamp.w, stamp.h));
            if ui.button("Plain tip").on_hover_text("Paint with the foreground colour again").clicked() {
                self.tools.stamp = None;
            }
        }
        let opt = &mut self.tools.pixel;
        if !stamped && (tool.has_nib() || matches!(tool, Tool::PixelLine | Tool::PixelBox | Tool::PixelOval)) {
            ui.label("Size");
            ui.add(Slider::new(&mut opt.size, SIZES).logarithmic(true).suffix(" px"));
            ui.checkbox(&mut opt.round, "Round");
        }
        match tool {
            Tool::Pencil => {
                ui.add_enabled(opt.size == 1 && !stamped, egui::Checkbox::new(&mut opt.perfect, "Pixel-perfect"))
                    .on_hover_text("Leave out the extra pixel where a line one pixel wide turns a corner");
            }
            Tool::PixelBox | Tool::PixelOval => {
                ui.separator();
                for body in Body::ALL {
                    ui.selectable_value(&mut opt.body, body, body.name()).on_hover_text(body.hint());
                }
                ui.checkbox(&mut self.tools.shape_from_center, "From centre");
            }
            Tool::PixelFill => {
                super::panels::bar_percent(ui, "Tolerance", &mut opt.tolerance);
                if opt.contiguous {
                    super::panels::bar_gap(ui, &mut opt.gap);
                }
                ui.checkbox(&mut opt.contiguous, "Contiguous")
                    .on_hover_text("Fill only the connected area, not every similar pixel in the image");
                ui.checkbox(&mut opt.sample_merged, "All layers")
                    .on_hover_text("Find the area's edges in the whole image rather than in the active layer alone");
            }
            Tool::Dither => {
                ui.label("Pattern");
                egui::ComboBox::from_id_salt("specks-dither").selected_text(opt.dither.name()).width(70.0).show_ui(ui, |ui| {
                    for dither in Dither::ALL {
                        ui.selectable_value(&mut opt.dither, dither, dither.name());
                    }
                });
                for (through, name, tip) in [
                    (Through::Colours, "To background", "From the foreground colour to the background colour"),
                    (Through::Transparent, "To nothing", "From the foreground colour to what is there already"),
                    (Through::Ramp, "Ramp", "Through all the colours of the shading ramp"),
                ] {
                    ui.selectable_value(&mut opt.through, through, name).on_hover_text(tip);
                }
                ui.checkbox(&mut opt.radial, "Round").on_hover_text("Rings round the start instead of bands across the line");
            }
            Tool::Shade => {
                ui.separator();
                ui.selectable_value(&mut opt.lighten, true, "Lighter");
                ui.selectable_value(&mut opt.lighten, false, "Darker");
                ui.separator();
                ui.selectable_value(&mut opt.shade, ShadeBy::Ramp, "Along the ramp")
                    .on_hover_text("Each colour of the ramp becomes the next one; other colours are left alone");
                ui.selectable_value(&mut opt.shade, ShadeBy::Lightness, "By lightness")
                    .on_hover_text("Any colour becomes a step lighter or darker");
                if opt.shade == ShadeBy::Lightness {
                    ui.add(
                        Slider::new(&mut opt.step, 0.01..=0.3)
                            .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
                            .custom_parser(|s| s.trim().trim_end_matches('%').parse::<f64>().ok().map(|v| v / 100.0)),
                    );
                }
            }
            _ => {}
        }
        if (tool == Tool::Shade && self.tools.pixel.shade == ShadeBy::Ramp)
            || (tool == Tool::Dither && self.tools.pixel.through == Through::Ramp)
        {
            self.ramp_menu(ui);
        }
        let opt = &mut self.tools.pixel;
        if !stamped
            && matches!(tool, Tool::Pencil | Tool::PixelEraser | Tool::PixelLine | Tool::PixelBox | Tool::PixelOval | Tool::PixelFill)
        {
            egui::ComboBox::from_id_salt("specks-pattern").selected_text(opt.pattern.name()).width(92.0).show_ui(ui, |ui| {
                for pattern in Pattern::ALL {
                    ui.horizontal(|ui| {
                        pattern_chip(ui, pattern);
                        ui.selectable_value(&mut opt.pattern, pattern, pattern.name());
                    });
                }
            });
            if opt.pattern != Pattern::Solid && tool != Tool::PixelEraser {
                ui.checkbox(&mut opt.pattern_back, "Background between")
                    .on_hover_text("Give the pixels the pattern leaves out the background colour");
            }
        }
        if tool != Tool::PixelFill && tool != Tool::Dither {
            ui.separator();
            self.symmetry_menu(ui);
        }
    }

    /// The shading ramp, and the menu to change it with.
    fn ramp_menu(&mut self, ui: &mut egui::Ui) {
        let mut ramp = self.tools.pixel.ramp_colours();
        let before = ramp.clone();
        let fg = self.tools.fg;
        let palette = self.current_palette().colors.clone();
        let config = egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let screen = self.screen.clone();
        let strip = |ui: &mut egui::Ui, ramp: &[Rgba]| {
            let mut clicked = None;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(1.0);
                for (i, c) in ramp.iter().enumerate() {
                    if super::panels::swatch(ui, &screen, *c, 16.0, false).on_hover_text(c.hex()).clicked() {
                        clicked = Some(i);
                    }
                }
            });
            clicked
        };
        if let Some(i) = strip(ui, &ramp) {
            self.set_fg(ramp[i]);
        }
        egui::containers::menu::MenuButton::new("Ramp…").config(config).ui(ui, |ui| {
            ui.set_min_width(230.0);
            ui.label(RichText::new("From dark to light. Click a colour to take it out.").weak());
            if let Some(i) = strip(ui, &ramp) {
                ramp.remove(i);
            }
            if ui.add_enabled(ramp.len() < MAX_RAMP, egui::Button::new("Add the foreground colour")).clicked() {
                ramp.push(fg);
                ramp.sort_by(|a, b| a.luma().total_cmp(&b.luma()));
                ramp.dedup_by_key(|c| c.to_rgb8());
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut self.ui.ramp_steps).range(2..=16));
                if ui.button("shades of the foreground colour").clicked() {
                    ramp = pixel::shades(fg, self.ui.ramp_steps);
                }
            });
            if ui
                .add_enabled((2..=MAX_RAMP).contains(&palette.len()), egui::Button::new("The palette, dark to light"))
                .on_disabled_hover_text(format!("Only for palettes of up to {MAX_RAMP} colours"))
                .clicked()
            {
                ramp = palette;
                ramp.sort_by(|a, b| a.luma().total_cmp(&b.luma()));
            }
            if ui.button("Back to front").clicked() {
                ramp.reverse();
            }
        });
        if ramp != before {
            self.tools.pixel.set_ramp(&ramp);
        }
    }

    // ----------------------------------------------------------- commands

    /// Draw a line round what is on the layer, in the foreground colour.
    pub(super) fn outline_layer(&mut self, inside: bool) {
        if !self.can_edit() {
            return;
        }
        let fg = self.tools.fg;
        let Some(d) = self.active_doc_mut() else { return };
        let colour = pixel::ink(&d.state.space, fg);
        let out = pixel::outline(d.target(), d.selection().map(|s| &**s), colour, inside, false);
        let target = d.active_target();
        if !d.replace_pixels_of(target, "Outline", out) {
            self.notify("There is nothing on the layer to draw an outline round");
        }
    }

    /// Have the pencil paint with what is selected of the layer.
    pub(super) fn take_stamp(&mut self) {
        let Some(d) = self.active_doc() else { return };
        let Some(clip) = d.copy() else {
            self.notify("Select a painted part of the layer first: that becomes the pencil's tip.");
            return;
        };
        let area = clip.pixels.content_bounds();
        let (w, h) = (area.width(), area.height());
        if w <= 0 || w.max(h) > *SIZES.end() {
            self.notify(format!("A pencil's tip can be up to {0} × {0} pixels.", SIZES.end()));
            return;
        }
        let pixels = match clip.space.converter_to(&d.state.space) {
            Some(convert) => convert.layer(&clip.pixels),
            None => clip.pixels,
        };
        let pixels = (0..w * h).map(|i| pixels.get(area.x0 + i % w, area.y0 + i / w)).collect();
        self.tools.stamp = Some(Stamp { w, h, pixels });
        self.ui.tool_tab = ToolTab::Pixel;
        self.tools.tool = Tool::Pencil;
        self.notify(format!("The pencil now paints with this {w} × {h} piece"));
    }

    /// Make a palette of the colours an image has: all frames of it, up to
    /// as many colours as say something.
    pub(super) fn palette_from_image(&mut self) {
        const MOST: usize = 64;
        let Some(d) = self.active_doc() else { return };
        let frames = d.state.flat_frames();
        let converted: Vec<_> = match d.state.space.to_srgb() {
            Some(convert) => frames.iter().map(|f| std::sync::Arc::new(convert.layer(f))).collect(),
            None => frames,
        };
        let counts = pixel::colours_in(converted.iter().map(|f| &**f));
        if counts.is_empty() {
            self.notify("The image is empty");
            return;
        }
        let name = std::path::Path::new(&d.name).file_stem().and_then(|n| n.to_str()).unwrap_or("Image").to_owned();
        let colors = pixel::best_colours(&counts, MOST);
        self.notify(if counts.len() > MOST {
            format!("Made a palette of {} colours that stand for the image's {}", colors.len(), counts.len())
        } else {
            format!("Made a palette of the image's {} colours", colors.len())
        });
        self.add_palette(crate::palette::Palette { name, colors });
    }

    /// The entries of the Pixel menu.
    pub(super) fn pixel_menu(&mut self, ui: &mut egui::Ui, key: &dyn Fn(crate::keymap::Action) -> String) {
        use super::panels::item;
        use crate::keymap::Action;
        let mode = self.pixel_mode();
        let has_doc = self.active_doc().is_some();
        let mut on = mode;
        if ui.checkbox(&mut on, "Pixel Mode").on_hover_text(ToolTab::Pixel.hint()).clicked() {
            self.set_pixel_mode(on);
            ui.close();
        }
        ui.separator();
        if let Some(d) = self.active_doc_mut() {
            repeat_items(ui, d);
            ui.separator();
        }
        let selected = self.active_doc().is_some_and(|d| d.selection().is_some());
        for (enabled, text, action) in [
            (selected, "Pencil Tip From Selection", Action::BrushFromSelection),
            (has_doc, "Outline Round Contents", Action::OutlineOutside),
            (has_doc, "Outline Inside Contents", Action::OutlineInside),
        ] {
            if item(ui, enabled, text, &key(action)) {
                self.act(action);
            }
        }
        ui.separator();
        for (text, action) in [("Palette From Image", Action::PaletteFromImage), ("Reduce Colours…", Action::ReduceColours)] {
            if item(ui, has_doc, text, &key(action)) {
                self.act(action);
            }
        }
        let indexed = self.active_doc().is_some_and(|d| d.state.indexed.is_some());
        if !indexed && item(ui, has_doc, "Keep to a Palette…", &key(Action::KeepToPalette)) {
            self.cmds.push(Cmd::ReduceDialog { keep: true });
        }
        if indexed
            && item(ui, true, "Back to Full Colour", "")
            && let Some(di) = self.active_doc_index()
        {
            self.docs[di].doc.free_colours();
        }
        ui.separator();
        for (text, action) in [("New Tilemap Layer…", Action::TilemapNew), ("Make Tilemap of Layer…", Action::TilesFromLayer)] {
            if item(ui, has_doc, text, &key(action)) {
                self.act(action);
            }
        }
        ui.checkbox(&mut self.ui.tile_grid, "Tile Grid");
        ui.separator();
        if item(ui, has_doc, "Export Tilemap for Tiled…", &key(Action::ExportTiled)) {
            self.cmds.push(Cmd::Export(dialogs::ExportKind::Tiled));
        }
    }
}

/// The part of a line that is in a box.
fn within(area: IRect, a: Vec2, b: Vec2) -> Option<[Vec2; 2]> {
    let d = b - a;
    let (mut from, mut to) = (0.0f32, 1.0f32);
    for (at, along, low, high) in [(a.x, d.x, area.x0, area.x1), (a.y, d.y, area.y0, area.y1)] {
        let (low, high) = (low as f32 - at, high as f32 - at);
        if along == 0.0 {
            if low > 0.0 || high < 0.0 {
                return None;
            }
        } else {
            let (p, q) = (low / along, high / along);
            (from, to) = (from.max(p.min(q)), to.min(p.max(q)));
        }
    }
    (from < to).then(|| [a + d * from, a + d * to])
}

/// The corners of a box on the screen, going round from the top left.
pub(super) fn box_corners_on_screen(t: &ViewTransform, b: IRect) -> [egui::Pos2; 4] {
    let b = box_outline(b);
    [0, 1, 2, 3].map(|i| t.doc_to_screen(b[i]))
}

/// A small sample of a pattern.
fn pattern_chip(ui: &mut egui::Ui, pattern: Pattern) {
    let (rect, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, Color32::from_gray(60));
    for i in 0..64 {
        if pattern.on(i % 8, i / 8) {
            let at = rect.min + vec2((i % 8) as f32, (i / 8) as f32) * 2.0;
            ui.painter().rect_filled(egui::Rect::from_min_size(at, Vec2::splat(2.0)), 0.0, Color32::from_gray(220));
        }
    }
}

/// The ticks that have an image shown next to itself.
pub(super) fn repeat_items(ui: &mut egui::Ui, d: &mut crate::document::Document) {
    for (i, text) in ["Repeat Canvas Across", "Repeat Canvas Down"].into_iter().enumerate() {
        ui.checkbox(&mut d.wrap[i], text).on_hover_text(
            "Show the image next to itself, and let what is painted over its edge come in on the other side: for textures and tiles that repeat",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_are_held_square_and_grow_from_the_middle() {
        let (s, e) = (vec2(10.5, 10.5), vec2(14.2, 12.9));
        assert_eq!(box_corners(s, e, false, false), ((10, 10), (14, 12)));
        assert_eq!(box_corners(s, e, true, false), ((10, 10), (14, 14)));
        assert_eq!(box_corners(s, e, false, true), ((6, 8), (14, 12)));
        assert_eq!(box_corners(s, vec2(7.0, 9.0), true, false), ((10, 10), (7, 7)));
    }

    #[test]
    fn dragged_blocks_join_up() {
        let block = Block { tileset: 1, w: 3, h: 2, cells: vec![Cell::of(0); 6], pushed: false };
        assert_eq!(block_corner(&block, (5, 5), (7, 6)), (5, 5));
        assert_eq!(block_corner(&block, (5, 5), (8, 7)), (8, 7));
        assert_eq!(block_corner(&block, (5, 5), (4, 4)), (2, 3));
    }

    #[test]
    fn lines_are_cut_at_the_edges_of_a_box() {
        let area = IRect::new(0, 0, 10, 10);
        assert_eq!(within(area, vec2(-5.0, 5.0), vec2(5.0, 5.0)), Some([vec2(0.0, 5.0), vec2(5.0, 5.0)]));
        assert_eq!(within(area, vec2(-2.0, 2.0), vec2(2.0, -2.0)), None);
        assert_eq!(within(area, vec2(3.0, -4.0), vec2(3.0, 14.0)), Some([vec2(3.0, 0.0), vec2(3.0, 10.0)]));
        assert_eq!(within(area, vec2(12.0, 0.0), vec2(12.0, 9.0)), None);
    }
}
