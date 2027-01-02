//! The layers of another program's file while they are being read: rows
//! within rows, before they become the flat list that a document has, and
//! what has to happen to them for that.

use crate::color::Px;
use crate::document::{Document, Group, Layer, MAX_DEPTH};
use crate::tiles::{IRect, TILE, TileLayer, tile_index};

/// A row with all that is in it, while it is not yet known where it goes.
#[derive(Clone)]
pub struct Row<T> {
    pub layer: Layer,
    /// Bottom to top.
    pub inside: Vec<Row<T>>,
    /// It is seen only where there is something below it in its group.
    pub inherits: bool,
    /// What else the reader has to know of it.
    pub about: T,
}

impl<T: Default> Row<T> {
    pub fn new(layer: Layer, inside: Vec<Row<T>>) -> Self {
        Self { layer, inside, inherits: false, about: T::default() }
    }
}

/// Put the rows in the document, each group above what is in it.
pub fn lay<T>(doc: &mut Document, rows: Vec<Row<T>>, depth: u8) {
    for row in rows {
        lay(doc, row.inside, depth + 1);
        doc.state.layers.push(Layer { depth, ..row.layer });
    }
}

/// Rows in a flat list, each as deep as it says, as rows within rows.
pub fn nested<T: Clone + Default>(rows: Vec<Layer>) -> Vec<Row<T>> {
    let mut levels: Vec<Vec<Row<T>>> = vec![Vec::new()];
    for layer in rows {
        let depth = layer.depth as usize;
        let inside = if layer.group.is_some() && levels.len() > depth + 1 { levels.split_off(depth + 1).concat() } else { Vec::new() };
        levels.resize(levels.len().max(depth + 1), Vec::new());
        levels[depth].push(Row::new(layer, inside));
    }
    levels.concat()
}

/// Let through only what both masks do.
pub fn both(mask: &mut TileLayer, other: &TileLayer) {
    let all = mask.bounds();
    mask.for_each_tile_mut(all, |t, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let i = tile_index(x, y);
                let v = (t[i][0] as u32 * other.get(x, y)[0] as u32 / 65535) as u16;
                t[i] = [v, v, v, 65535];
            }
        }
    });
}

/// The rows one after another, as a document has them.
pub fn flat<T>(rows: &[Row<T>], depth: u8, out: &mut Vec<Layer>) {
    for row in rows {
        flat(&row.inside, depth + 1, out);
        out.push(Layer { depth, ..row.layer.clone() });
    }
}

/// What is seen only where there is something below it, as rows that are
/// clipped to one. Where there are several below they are put in a group.
pub fn clipped<T: Default>(rows: Vec<Row<T>>, depth: u8, doc: &mut Document) -> Vec<Row<T>> {
    let mut out: Vec<Row<T>> = Vec::new();
    for mut row in rows {
        row.inside = clipped(std::mem::take(&mut row.inside), depth + 1, doc);
        if row.inherits {
            let solid = |u: &Row<T>| {
                let l = &u.layer;
                let plain = l.visible && l.opacity >= 1.0 && l.mask.is_none() && l.has_paint() && !l.clip;
                plain && is_all(&l.pixels, |p| p[3] == 65535)
            };
            let bases = out.iter().filter(|u| !u.layer.clip && u.layer.adjust.is_none()).count();
            let base = out.iter().rposition(|u| !u.layer.clip).filter(|i| out[*i].layer.can_be_clip_base());
            if out.is_empty() {
                // With nothing below it nothing of it is seen.
                row.layer.visible = false;
            } else if !out.iter().any(solid) {
                if (bases > 1 || base.is_none()) && depth < MAX_DEPTH {
                    doc.push_layer("Below", TileLayer::new(doc.width(), doc.height()));
                    let mut layer = doc.state.layers.pop().expect("one was put there");
                    layer.group = Some(Group { isolate: true, folded: false });
                    out = vec![Row::new(layer, out)];
                }
                row.layer.clip = true;
            }
        }
        out.push(row);
    }
    out
}

/// Whether every pixel is as `it` says.
pub fn is_all(pixels: &TileLayer, it: impl Fn(&Px) -> bool) -> bool {
    (0..pixels.tiles_high()).all(|ty| {
        (0..pixels.tiles_wide()).all(|tx| {
            let Some(tile) = pixels.tile(tx, ty) else { return false };
            let (x, y) = (tx * TILE, ty * TILE);
            let r = IRect::new(x, y, x + TILE, y + TILE).intersect(pixels.bounds());
            (r.y0..r.y1).all(|y| (r.x0..r.x1).all(|x| it(&tile[tile_index(x, y)])))
        })
    })
}
