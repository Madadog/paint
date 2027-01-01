//! How much of a picture is how light, and how red, green and blue.

use crate::color::{PF_ZERO, Pf, Px, px_to_f};
use crate::composite::{Work, flat_tile};
use crate::document::Document;
use crate::filters::luma;
use crate::selection::{MaskTile, Selection};
use crate::tiles::{TILE, TILE_AREA};
use rayon::prelude::*;

/// Of a large picture so many of its tiles are looked at, spread all over.
const TILES: usize = 1200;

#[derive(Clone, Debug)]
pub struct Tally {
    /// How many pixels, counted by how opaque they are, have each of 256
    /// levels: of light, of red, of green and of blue.
    pub bins: [Vec<f64>; 4],
    pub all: f64,
    /// Not all of the picture was looked at.
    pub part: bool,
}

impl Tally {
    /// Of what the image shows, or of the layer's own paint, where the
    /// selection is.
    pub fn of(doc: &Document, layer: bool) -> Tally {
        let (tw, th) = ((doc.width() + TILE - 1) / TILE, (doc.height() + TILE - 1) / TILE);
        let sel = doc.selection().map(|s| &**s);
        let wanted = |tx: i32, ty: i32| {
            (!layer || doc.target().tile(tx, ty).is_some()) && sel.is_none_or(|s| !matches!(s.tile(tx, ty), MaskTile::Empty))
        };
        let mut tiles: Vec<(i32, i32)> =
            (0..th).flat_map(|ty| (0..tw).map(move |tx| (tx, ty))).filter(|(tx, ty)| wanted(*tx, *ty)).collect();
        let part = tiles.len() > TILES;
        if part {
            // Steps of the golden ratio never fall in with rows and columns.
            let count = tiles.len();
            let step = ((count as f64 * 0.618_034) as usize | 1).max(1);
            let mut picked: Vec<usize> = (0..TILES).map(|i| i * step % count).collect();
            picked.sort_unstable();
            picked.dedup();
            tiles = picked.into_iter().map(|i| tiles[i]).collect();
        }
        let work = (!layer).then(|| Work::new(doc.source()));
        let none = || ([(); 4].map(|_| vec![0f64; 256]), 0f64);
        let (bins, all) = tiles
            .into_par_iter()
            .fold(none, |mut sum, (tx, ty)| {
                let mut count = |i: usize, p: Pf| count(&mut sum, p, masked(sel, tx, ty, i));
                match &work {
                    Some(work) => {
                        let mut shown = Box::new([PF_ZERO; TILE_AREA]);
                        if flat_tile(work, tx, ty, &mut shown) {
                            shown.iter().enumerate().for_each(|(i, p)| count(i, *p));
                        }
                    }
                    None => {
                        let own = doc.target().tile(tx, ty).into_iter().flat_map(|t| t.iter());
                        own.enumerate().for_each(|(i, p): (usize, &Px)| count(i, px_to_f(*p)));
                    }
                }
                sum
            })
            .reduce(none, |mut a, b| {
                a.0.iter_mut().flatten().zip(b.0.iter().flatten()).for_each(|(a, b)| *a += b);
                (a.0, a.1 + b.1)
            });
        Tally { bins, all, part }
    }

    /// How much of it, from 0 to 1, has levels in a range.
    pub fn share(&self, channel: usize, levels: std::ops::Range<usize>) -> f64 {
        self.bins[channel][levels].iter().sum::<f64>() / self.all.max(1e-9)
    }

    pub fn mean(&self, channel: usize) -> f64 {
        self.bins[channel].iter().enumerate().map(|(i, n)| i as f64 * n).sum::<f64>() / self.all.max(1e-9)
    }

    /// The level that half of it is darker than.
    pub fn middle(&self, channel: usize) -> usize {
        let mut sum = 0.0;
        let past = |n: &f64| {
            sum += n;
            sum >= self.all / 2.0
        };
        self.bins[channel].iter().position(past).unwrap_or(0)
    }

    /// How high each level stands beside the others, in all of these
    /// channels: 1 is as high as there is room for. The few levels that a
    /// flat background has to itself go over that, or they would flatten the
    /// rest.
    pub fn heights<const N: usize>(&self, channels: [usize; N]) -> [Vec<f32>; N] {
        let full = channels.map(|c| {
            let mut sorted = self.bins[c].clone();
            sorted.sort_by(|a, b| b.total_cmp(a));
            sorted[0].min(sorted[8] * 1.4).max(sorted[0] / 12.0)
        });
        let most = full.into_iter().fold(1e-9, f64::max);
        channels.map(|c| self.bins[c].iter().map(|n| (n / most).min(1.0) as f32).collect())
    }
}

fn masked(sel: Option<&Selection>, tx: i32, ty: i32, i: usize) -> f32 {
    match sel.map(|s| s.tile(tx, ty)) {
        None | Some(MaskTile::Full) => 1.0,
        Some(MaskTile::Empty) => 0.0,
        Some(MaskTile::Partial(t)) => f32::from(t[i]) / 255.0,
    }
}

fn count((bins, all): &mut ([Vec<f64>; 4], f64), p: Pf, by: f32) {
    let much = f64::from(p[3] * by);
    if much <= 0.0 {
        return;
    }
    let [r, g, b] = [0, 1, 2].map(|c| p[c] / p[3]);
    for (bins, level) in bins.iter_mut().zip([luma([r, g, b]), r, g, b]) {
        bins[(level * 255.0 + 0.5).clamp(0.0, 255.0) as usize] += much;
    }
    *all += much;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;
    use crate::selection::{SelectOp, Selection};
    use crate::tiles::IRect;

    #[test]
    fn levels_are_counted_where_they_show() {
        let mut doc = Document::new(1, "a", 100, 80, Some(Rgba::WHITE));
        doc.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 50, 80), Rgba::rgb(1.0, 0.0, 0.0).to_px());
        let t = Tally::of(&doc, false);
        assert!((t.all - 8000.0).abs() < 0.1 && !t.part);
        assert!((t.share(1, 255..256) - 1.0).abs() < 1e-6 && (t.share(2, 0..1) - 0.5).abs() < 1e-6);
        assert!((t.mean(3) - 127.5).abs() < 0.1);
        // The layer alone is all red, and the selection only white.
        let own = Tally::of(&doc, true);
        assert!((own.all - 4000.0).abs() < 0.1 && own.middle(2) == 0 && own.middle(1) == 255);
        doc.select(Selection::from_rect(100, 80, IRect::new(60, 10, 70, 20)), SelectOp::Replace, "Select");
        let t = Tally::of(&doc, false);
        assert!((t.all - 100.0).abs() < 0.1 && t.middle(0) == 255);
        assert_eq!(Tally::of(&doc, true).all, 0.0);
        // A large one is told by part of it.
        let mut doc = Document::new(1, "a", 4000, 3000, Some(Rgba::BLACK));
        doc.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 4000, 900), Rgba::WHITE.to_px());
        let t = Tally::of(&doc, false);
        assert!(t.part && (t.share(0, 255..256) - 0.3).abs() < 0.03, "{}", t.share(0, 255..256));
    }
}
