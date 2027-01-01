//! Painting the selection.
//!
//! While it is being painted, the selection is the mask of a row of its own
//! at the top of the layers, so that every tool, filter and gradient works on
//! it as on any mask. The row has no paint and is no part of the image: on
//! the screen it tints what is not selected, and whatever else looks at the
//! image passes it over. Files get the selection as it was painted, which is
//! to say none.

use crate::color::{PX_ZERO, Pf, Rgba, lerp_pf};
use crate::document::{DocState, Document, LayerMask, mask_cover};
use crate::selection::{self, Selection};
use crate::tiles::{TILE_AREA, TileData, TileLayer};
use std::sync::Arc;

/// What lies over what is not selected, in the image's own numbers.
const TINT: [f32; 3] = [0.9, 0.1, 0.1];

/// Tint a flattened tile by how little of it is selected.
pub fn tint(acc: &mut [Pf; TILE_AREA], mask: Option<&TileData>, strength: f32) {
    for (i, p) in acc.iter_mut().enumerate() {
        let hidden = strength * (1.0 - mask_cover(mask.map_or(PX_ZERO, |m| m[i])));
        if hidden > 0.0 {
            *p = lerp_pf(*p, [TINT[0], TINT[1], TINT[2], 1.0], hidden);
        }
    }
}

/// A mask's picture of a selection: white where it is selected.
fn picture_of(sel: Option<&Selection>, w: i32, h: i32) -> TileLayer {
    let mut pixels = TileLayer::new(w, h);
    match sel {
        Some(sel) => {
            pixels.fill(Rgba::BLACK.to_px());
            selection::fill(&mut pixels, sel, Rgba::WHITE, false);
        }
        None => pixels.fill(Rgba::WHITE.to_px()),
    }
    pixels
}

impl DocState {
    /// The row that the selection is being painted on.
    pub fn quick_mask(&self) -> Option<usize> {
        self.layers.iter().position(|l| l.quick.is_some())
    }

    /// Make a selection of what was painted, and take the row away. False if
    /// there is none.
    pub fn settle_quick_mask(&mut self) -> bool {
        let Some(at) = self.quick_mask() else { return false };
        let row = self.layers.remove(at);
        let here = self.active == at;
        if here {
            let back = self.layers.iter().position(|l| Some(l.id) == row.quick);
            self.active = back.unwrap_or(self.layers.len().saturating_sub(1));
        } else if self.active > at {
            self.active -= 1;
        }
        if let Some(mask) = &row.mask {
            let (w, h) = (self.width, self.height);
            let sel = Selection::from_fn(w, h, self.bounds(), |x, y| (mask_cover(mask.pixels.get(x, y)) * 255.0 + 0.5) as u8);
            // All of it is the same as no selection.
            let some = !sel.is_empty() && !sel.inverted().is_empty();
            self.selection = some.then(|| Arc::new(sel));
        }
        self.settle_quick_mask();
        true
    }
}

impl Document {
    /// Start painting the selection, or make one of what was painted.
    pub fn paint_selection(&mut self, on: bool) -> bool {
        if on == self.state.quick_mask().is_some() {
            return false;
        }
        self.checkpoint_selection(if on { "Paint the selection" } else { "Selection painted" });
        if on {
            let (w, h) = (self.state.width, self.state.height);
            let back = self.active_layer().id;
            let pixels = picture_of(self.state.selection.take().as_deref(), w, h);
            let mut row = self.fresh_layer("Selection".to_owned());
            row.quick = Some(back);
            row.opacity = 0.5;
            row.still = true;
            row.mask = Some(LayerMask { pixels, on: true });
            self.state.layers.push(row);
            self.state.active = self.state.layers.len() - 1;
        } else {
            self.state.settle_quick_mask();
            self.edit_mask = false;
        }
        self.damage_all();
        true
    }

    /// Swap what is painted as selected and what is not. False if the
    /// selection is not being painted.
    pub fn invert_quick_mask(&mut self) -> bool {
        let Some(at) = self.state.quick_mask() else { return false };
        self.checkpoint("Invert selection");
        let all = self.state.bounds();
        if let Some(mask) = &mut self.state.layers[at].mask {
            mask.pixels.for_each_tile_mut(all, |tile, _| {
                for p in tile.iter_mut() {
                    let v = ((1.0 - mask_cover(*p)) * 65535.0 + 0.5) as u16;
                    *p = [v, v, v, 65535];
                }
            });
        }
        self.damage_all();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::PF_ZERO;
    use crate::composite::{flatten_to_layer, sample_merged};
    use crate::selection::SelectOp;
    use crate::tiles::IRect;

    #[test]
    fn a_selection_can_be_painted() {
        let mut d = Document::new(1, "t", 200, 100, Some(Rgba::WHITE));
        let (rows, base) = (d.state.layers.len(), d.active_layer().id);
        let flat = flatten_to_layer(d.source());
        d.select(Selection::from_rect(200, 100, IRect::new(20, 20, 80, 80)), SelectOp::Replace, "s");
        assert!(d.paint_selection(true) && !d.paint_selection(true));
        assert!(d.editing_mask() && d.selection().is_none() && d.paintable());
        // The image is the same to all but the screen.
        assert_eq!(flatten_to_layer(d.source()).to_rgba8(), flat.to_rgba8());
        assert_eq!(sample_merged(d.source(), 5, 5), [1.0; 4]);
        // Painted black it goes, painted white it comes.
        d.target_mut().fill_rect(IRect::new(20, 20, 40, 80), Rgba::BLACK.to_px());
        d.target_mut().fill_rect(IRect::new(100, 20, 120, 80), Rgba::WHITE.to_px());
        // A file written now has neither the row nor a tint.
        let copy = d.snapshot();
        assert!(copy.state.layers.len() == rows && copy.state.quick_mask().is_none());

        assert!(d.paint_selection(false));
        assert_eq!((d.state.layers.len(), d.active_layer().id), (rows, base));
        let sel = d.selection().unwrap().clone();
        assert_eq!([30, 60, 110, 150].map(|x| sel.get(x, 50)), [0, 255, 255, 0]);
        d.undo();
        assert!(d.state.quick_mask().is_some());
        assert!(d.invert_quick_mask());
        d.paint_selection(false);
        let sel = d.selection().unwrap().clone();
        assert_eq!([30, 60, 110, 150].map(|x| sel.get(x, 50)), [255, 0, 0, 255]);
    }

    #[test]
    fn all_painted_or_none_is_no_selection() {
        for colour in [Rgba::WHITE, Rgba::BLACK] {
            let mut d = Document::new(1, "t", 50, 50, Some(Rgba::WHITE));
            d.paint_selection(true);
            d.target_mut().fill(colour.to_px());
            d.paint_selection(false);
            assert!(d.selection().is_none());
        }
        assert!({
            let mut acc = Box::new([PF_ZERO; TILE_AREA]);
            tint(&mut acc, None, 0.5);
            acc[0] == PF_ZERO
        });
    }
}
