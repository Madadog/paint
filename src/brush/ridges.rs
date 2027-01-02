//! How high thick paint stands on a layer.
//!
//! The picture holds only what paint looks like. So that a brush catches on
//! the ridges of earlier strokes, and the light shows them through what is
//! painted over them, their height is kept beside it, tile by tile. It holds
//! for a tile for as long as its pixels are the same ones: whatever else is
//! done there makes it flat, and undo brings the height back with the paint.
//! It is not kept in files.

use crate::tiles::{IRect, TILE, TILE_AREA, TileData, TileLayer};
use std::collections::HashMap;
use std::sync::{Arc, Weak};

/// The height of the paint on a tile, pixel by pixel, in shares of the
/// highest.
type Heights = Vec<u16>;

/// What there was at a place, the newest last, by the pixels it goes with.
type States = Vec<(Weak<TileData>, Heights)>;

/// How high the paint stands in a rectangle, in squares of so many pixels.
pub type Patch = (IRect, i32, Vec<f32>);

#[derive(Default)]
pub struct Ridges {
    tiles: HashMap<(i32, i32), States>,
}

/// How many states of a tile are kept, and how many tiles in all.
const STATES: usize = 12;
const TILES: usize = 10_000;
/// Paint does not stand higher than this, in mm.
const HIGHEST: f32 = 1.5;

/// Whether these are the pixels meant. They cannot be others at the same
/// place in memory, which is not given back while it is referred to.
fn same(meant: &Weak<TileData>, pixels: &Arc<TileData>) -> bool {
    std::ptr::eq(meant.as_ptr(), Arc::as_ptr(pixels))
}

impl Ridges {
    /// The heights that go with the tile of a layer.
    fn of(&self, layer: &TileLayer, at: (i32, i32)) -> Option<&Heights> {
        let (all, now) = (self.tiles.get(&at)?, layer.tile_arc(at.0, at.1)?);
        all.iter().rev().find(|(pixels, _)| same(pixels, now)).map(|(_, heights)| heights)
    }

    /// How high the paint stands in `rect`, in squares of `cell` pixels.
    /// Nothing if it is flat.
    pub fn read(&self, layer: &TileLayer, rect: IRect, cell: i32) -> Vec<f32> {
        let mut out = Vec::new();
        let (wide, high) = (rect.width() / cell, rect.height() / cell);
        let part = HIGHEST / f32::from(u16::MAX) / (cell * cell) as f32;
        let bounds = rect.intersect(layer.bounds());
        if self.tiles.is_empty() || bounds.is_empty() {
            return out;
        }
        for ty in bounds.y0 / TILE..=(bounds.y1 - 1) / TILE {
            for tx in bounds.x0 / TILE..=(bounds.x1 - 1) / TILE {
                let Some(heights) = self.of(layer, (tx, ty)) else { continue };
                out.resize((wide * high) as usize, 0.0);
                for (i, h) in heights.iter().enumerate() {
                    let (x, y) = (tx * TILE + i as i32 % TILE, ty * TILE + i as i32 / TILE);
                    if x >= rect.x0 && x < rect.x1 && y >= rect.y0 && y < rect.y1 {
                        out[((y - rect.y0) / cell * wide + (x - rect.x0) / cell) as usize] += f32::from(*h) * part;
                    }
                }
            }
        }
        out
    }

    /// Keep what a stroke has left: squares of `cell` pixels that fill a
    /// `rect` of the layer as it is now. Where two brushes of a symmetry have
    /// been, the higher counts.
    pub fn keep(&mut self, layer: &TileLayer, rect: IRect, cell: i32, heights: &[f32]) {
        let wide = rect.width() / cell;
        let bounds = rect.intersect(layer.bounds());
        if bounds.is_empty() {
            return;
        }
        for ty in bounds.y0 / TILE..=(bounds.y1 - 1) / TILE {
            for tx in bounds.x0 / TILE..=(bounds.x1 - 1) / TILE {
                let Some(pixels) = layer.tile_arc(tx, ty) else { continue };
                let of = |i: i32| {
                    let (x, y) = (tx * TILE + i % TILE - rect.x0, ty * TILE + i / TILE - rect.y0);
                    if x < 0 || y < 0 || x >= rect.width() || y >= rect.height() {
                        return 0;
                    }
                    let h = heights[(y / cell * wide + x / cell) as usize] / HIGHEST;
                    (h.clamp(0.0, 1.0) * f32::from(u16::MAX)) as u16
                };
                let states = self.tiles.entry((tx, ty)).or_default();
                // What no step back leads to any more is not needed.
                states.retain(|(p, _)| p.strong_count() > 0);
                let mut new: Heights = (0..TILE_AREA as i32).map(of).collect();
                if let Some(i) = states.iter().position(|(p, _)| same(p, pixels)) {
                    let (_, old) = states.remove(i);
                    new.iter_mut().zip(old).for_each(|(n, o)| *n = o.max(*n));
                }
                states.push((Arc::downgrade(pixels), new));
                let extra = states.len().saturating_sub(STATES);
                states.drain(..extra);
            }
        }
        // Too many: those not worth a second look go first.
        if self.tiles.values().map(Vec::len).sum::<usize>() > TILES {
            self.tiles.values_mut().for_each(|states| {
                let extra = states.len() - 1;
                states.drain(..extra);
            });
        }
        if self.tiles.len() > TILES {
            self.tiles.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::brush::{Brush, RawSample, StrokeParams, presets, stroke::paint_path};
    use crate::color::Rgba;
    use crate::document::Document;
    use crate::tiles::IRect;

    fn stroke(doc: &mut Document, name: &str, color: Rgba, a: (f32, f32), b: (f32, f32)) {
        let brush = Brush { size: 40.0, ..presets::by_name(name).unwrap() };
        let all: Vec<RawSample> = (0..=40)
            .map(|i| i as f32 / 40.0)
            .map(|k| RawSample::new(a.0 + (b.0 - a.0) * k, a.1 + (b.1 - a.1) * k, 0.7, f64::from(k) * 0.5))
            .collect();
        let symmetry = doc.symmetry_arms();
        let params = StrokeParams { brush, color, zoom: 1.0, seed: 3, erase: false, clone_source: None, symmetry };
        paint_path(doc, params, &all);
    }

    fn canvas() -> Document {
        Document::new(1, "t", 400, 200, Some(Rgba::WHITE))
    }

    const ALL: IRect = IRect { x0: 0, y0: 0, x1: 448, y1: 256 };

    fn heights(doc: &Document) -> Vec<f32> {
        doc.ridges.read(&doc.active_layer().pixels, ALL, 1)
    }

    #[test]
    fn thick_paint_stands_until_something_else_is_done_there() {
        let mut doc = canvas();
        assert!(heights(&doc).is_empty());
        stroke(&mut doc, "Hog flat, oil", Rgba::BLACK, (60.0, 100.0), (340.0, 100.0));
        let first = heights(&doc);
        assert!(first.iter().fold(0.0f32, |a, h| a.max(*h)) > 0.05);
        // Another stroke elsewhere leaves it, and undo brings it back.
        stroke(&mut doc, "Hog flat, oil", Rgba::WHITE, (200.0, 20.0), (200.0, 180.0));
        let both = heights(&doc);
        assert!(both != first);
        doc.undo();
        assert!(heights(&doc) == first);
        doc.redo();
        assert!(heights(&doc) == both);
        // Painting over it with something flat does away with it.
        doc.fill_layer(Rgba::WHITE);
        assert!(heights(&doc).iter().all(|h| *h == 0.0));
        doc.undo();
        assert!(heights(&doc) == both);
    }

    #[test]
    fn ridges_show_through_what_is_painted_over_them() {
        // How much the light varies along a stroke across where one was.
        let rough = |under: bool| {
            let mut doc = canvas();
            if under {
                stroke(&mut doc, "Hog flat, oil", Rgba::WHITE, (60.0, 100.0), (340.0, 100.0));
            }
            let at = |doc: &Document, y: i32| doc.active_layer().pixels.get(200, y)[0];
            let before: Vec<u16> = (82..118).map(|y| at(&doc, y)).collect();
            stroke(&mut doc, "Hog flat, oil", Rgba::rgb(0.5, 0.5, 0.5), (200.0, 20.0), (200.0, 180.0));
            assert!((82..118).any(|y| at(&doc, y) != before[y as usize - 82]));
            (82..117).map(|y| u64::from(at(&doc, y).abs_diff(at(&doc, y + 1)))).sum::<u64>()
        };
        let (over, plain) = (rough(true), rough(false));
        assert!(over > plain * 5 / 4, "{over} {plain}");
    }

    #[test]
    fn both_sides_of_a_symmetry_stand() {
        let mut doc = canvas();
        doc.symmetry.on = true;
        // The two meet on the same tile in the middle.
        stroke(&mut doc, "Hog flat, oil", Rgba::BLACK, (80.0, 100.0), (190.0, 100.0));
        let h = heights(&doc);
        let sum = |x0: usize, x1: usize| (0..200).flat_map(|y| (x0..x1).map(move |x| y * 448 + x)).map(|i| h[i]).sum::<f32>();
        let (left, right) = (sum(0, 200), sum(200, 400));
        assert!(left > 1.0 && (left / right - 1.0).abs() < 0.3, "{left} {right}");
    }
}
