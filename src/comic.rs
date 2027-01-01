//! Pages of comics: how a page is laid out in panels, and a folder of
//! layers for each that shows only inside it.

use crate::color::Rgba;
use crate::document::{Document, Group, LayerMask, MAX_DEPTH};
use crate::tiles::{TILE_AREA, TileLayer, tiles_over};
use crate::vector::{Affine, Kind, Path, Style, Vector};
use eframe::egui::{Vec2, vec2};
use std::sync::Arc;

/// The most rows of a page, and panels of a row.
pub const MOST: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Row {
    pub panels: usize,
    /// How tall it is beside the others.
    pub height: f32,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Page {
    pub rows: Vec<Row>,
    /// Room round all of them, in pixels.
    pub margin: f32,
    /// Room between one row and the next, and between panels of a row.
    pub between: [f32; 2],
    /// How wide the panels' lines are.
    pub line: f32,
    /// Read from right to left.
    pub leftward: bool,
    /// A folder for each panel.
    pub folders: bool,
}

impl Page {
    /// Three rows, with room and lines that suit an image of this size.
    pub fn for_image(w: i32, h: i32) -> Page {
        let size = w.min(h) as f32;
        let part = |p: f32| (size * p).round().max(1.0);
        let row = |panels| Row { panels, height: 1.0 };
        Page {
            rows: vec![row(2), row(1), row(3)],
            margin: part(0.05),
            between: [part(0.025), part(0.015)],
            line: part(0.004),
            leftward: false,
            folders: true,
        }
    }

    /// The corners of each panel, in the order they are read. None, if
    /// there is no room for them.
    pub fn panels(&self, w: i32, h: i32) -> Vec<[Vec2; 2]> {
        let room = vec2(w as f32, h as f32) - Vec2::splat(self.margin * 2.0);
        let high = room.y - self.between[0] * (self.rows.len().max(1) - 1) as f32;
        let all: f32 = self.rows.iter().map(|r| r.height).sum();
        let mut out = Vec::new();
        let mut y = self.margin;
        for row in &self.rows {
            let tall = high * row.height / all.max(1e-3);
            let wide = (room.x - self.between[1] * (row.panels.max(1) - 1) as f32) / row.panels.max(1) as f32;
            if tall < 2.0 || wide < 2.0 {
                return Vec::new();
            }
            for i in 0..row.panels {
                let i = if self.leftward { row.panels - 1 - i } else { i };
                let x = self.margin + (wide + self.between[1]) * i as f32;
                out.push([vec2(x, y).round(), vec2(x + wide, y + tall).round()]);
            }
            y += tall + self.between[0];
        }
        out
    }
}

/// A mask that shows what is inside a shape: white there, black outside.
fn cover(path: &Kind, matrix: Affine, d: &Document) -> TileLayer {
    let (w, h) = (d.width(), d.height());
    let white = Style::new(Some(Rgba::WHITE), None, 0.0);
    let mut alone = Vector::default();
    alone.add(path.clone(), white, matrix);
    let inside = alone.render(w, h, &crate::colorspace::ColorSpace::srgb());
    let mut out = TileLayer::new(w, h);
    out.fill(Rgba::BLACK.to_px());
    // All that is wholly inside is one block of memory, as is all outside.
    let full = Arc::new([Rgba::WHITE.to_px(); TILE_AREA]);
    for (tx, ty) in tiles_over(inside.allocated_bounds()) {
        let Some(tile) = inside.tile(tx, ty) else { continue };
        let whole = tile.iter().all(|p| p[3] == u16::MAX);
        let grey = || Arc::new(tile.map(|[.., a]| [a, a, a, u16::MAX]));
        out.set_tile(tx, ty, Some(if whole { full.clone() } else { grey() }));
    }
    out
}

impl Document {
    /// Lay the page out in panels: a layer with their outlines, and folders
    /// under it if asked for. False if there is no room for them.
    pub fn add_panels(&mut self, page: &Page) -> bool {
        let style = Style::new(None, (page.line > 0.0).then_some(Rgba::BLACK), page.line);
        let panels = page.panels(self.width(), self.height());
        if panels.is_empty() {
            return false;
        }
        self.checkpoint("Comic panels");
        let layer = self.add_vector_layer_in_step("Panels");
        let mut vector = Vector::default();
        for [a, b] in panels {
            vector.add(Kind::Path(Path::rect(a, b)), style.clone(), Affine::IDENTITY);
        }
        self.set_vector(layer, vector);
        if page.folders {
            self.folders_in_step(layer);
        }
        true
    }

    /// Make a folder for each closed shape of a layer that has none yet: a
    /// group under the layer that is masked to the shape, with a layer in
    /// it to draw on. Gives how many, and that is one step if there are any.
    pub fn add_panel_folders(&mut self, layer: u64) -> usize {
        self.checkpoint("Folders for panels");
        let made = self.folders_in_step(layer);
        if made == 0 {
            self.revert_checkpoint();
        }
        made
    }

    fn folders_in_step(&mut self, layer: u64) -> usize {
        let Some(at) = self.state.layers.iter().position(|l| l.id == layer) else { return 0 };
        let depth = self.state.layers[at].depth;
        let Some(vector) = self.vector_of(layer).cloned().filter(|_| depth < MAX_DEPTH) else { return 0 };
        let mut made = Vec::new();
        for object in &vector.objects {
            let closed = match &object.kind {
                Kind::Path(path) => path.closed,
                Kind::Joined(paths) => paths.iter().all(|p| p.closed),
                Kind::Text(_) => false,
            };
            if !closed {
                continue;
            }
            let pixels = cover(&object.kind, object.matrix, self);
            let same = |m: &LayerMask| m.pixels.same_as(&pixels);
            if self.state.layers.iter().any(|l| l.group.is_some() && l.mask.as_ref().is_some_and(same)) {
                continue;
            }
            let name = (1..).map(|n| format!("Panel {n}")).find(|name| {
                self.state.layers.iter().chain(made.iter().map(|m: &[crate::document::Layer; 2]| &m[1])).all(|l| l.name != *name)
            });
            let mut group = self.fresh_layer(name.unwrap_or_default());
            (group.group, group.mask, group.depth) = (Some(Group::default()), Some(LayerMask { pixels, on: true }), depth);
            let mut inner = self.fresh_layer(format!("{} drawing", group.name));
            inner.depth = depth + 1;
            made.push([inner, group]);
        }
        let count = made.len();
        // The first of them is uppermost in the list, and drawn on first.
        let rows = made.into_iter().rev().flatten();
        self.state.layers.splice(at..at, rows);
        self.state.fit_cels();
        if count > 0 {
            self.state.active = at + count * 2 - 2;
            self.edit_mask = false;
            self.damage_all();
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(rows: &[(usize, f32)]) -> Page {
        Page {
            rows: rows.iter().map(|&(panels, height)| Row { panels, height }).collect(),
            margin: 10.0,
            between: [8.0, 4.0],
            line: 2.0,
            leftward: false,
            folders: true,
        }
    }

    #[test]
    fn panels_fill_the_page_but_for_the_room_between() {
        let p = page(&[(2, 1.0), (1, 2.0)]);
        let panels = p.panels(104, 148);
        let want = [[[10.0, 10.0], [50.0, 50.0]], [[54.0, 10.0], [94.0, 50.0]], [[10.0, 58.0], [94.0, 138.0]]];
        assert_eq!(panels, want.map(|two| two.map(Vec2::from)));
        // Read the other way, the right one is first.
        let back = Page { leftward: true, ..p.clone() }.panels(104, 148);
        assert_eq!(back, [panels[1], panels[0], panels[2]]);
        assert!(p.panels(24, 24).is_empty());
        for (w, h) in [(800, 600), (3000, 4000), (64, 64)] {
            assert_eq!(Page::for_image(w, h).panels(w, h).len(), 6);
        }
    }

    #[test]
    fn what_is_drawn_in_a_folder_stays_in_its_panel() {
        let mut d = Document::new(1, "x", 104, 148, Some(Rgba::WHITE));
        assert!(d.add_panels(&page(&[(2, 1.0), (1, 2.0)])));
        let names: Vec<&str> = d.state.layers.iter().rev().map(|l| l.name.as_str()).collect();
        assert_eq!(names[..4], ["Panels 1", "Panel 1", "Panel 1 drawing", "Panel 2"]);
        let rows = names.len();
        assert_eq!(d.active_layer().name, "Panel 1 drawing");
        d.active_layer_mut().pixels.fill(Rgba::rgb(1.0, 0.0, 0.0).to_px());
        d.damage_all();
        let flat = crate::composite::flatten_to_layer(d.source());
        let red = |x, y| flat.get(x, y) == Rgba::rgb(1.0, 0.0, 0.0).to_px();
        assert!(red(30, 30) && red(13, 13) && !red(52, 30) && !red(70, 30) && !red(5, 5) && !red(30, 90));
        // What is said elsewhere goes on top, not into this folder.
        let depths = |d: &mut Document, x: f32| {
            d.add_vector_layer_at("Text", vec2(x, 30.0));
            let out = (d.state.active + 1 == d.state.layers.len(), d.active_layer().depth);
            d.state.layers.remove(d.state.active);
            d.state.active = d.state.layers.iter().position(|l| l.name == "Panel 1 drawing").unwrap();
            out
        };
        assert_eq!((depths(&mut d, 30.0), depths(&mut d, 70.0)), ((false, 1), (true, 0)));
        // All have one. Once one is parted, its parts have none.
        let panels = d.state.layers.iter().find(|l| l.vector.is_some()).unwrap().id;
        assert_eq!(d.add_panel_folders(panels), 0);
        d.edit_vector(panels, "Divide", |v| {
            v.divide(vec2(0.0, 100.0), vec2(104.0, 100.0), 4.0, &[]);
        });
        assert_eq!(d.add_panel_folders(panels), 2);
        assert!(d.undo());
        assert_eq!(d.state.layers.len(), rows);
        // All of the page is one step.
        assert!(d.undo() && d.undo());
        assert_eq!(d.state.layers.len(), rows - 7);
    }
}
