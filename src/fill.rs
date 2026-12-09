//! The fill bucket.

use crate::color::{PX_ZERO, Px, Rgba, f_to_px, over_pf, px_to_f, scale_pf};
use crate::composite::flatten_to_layer;
use crate::document::Document;
use crate::tiles::{IRect, TILE_SHIFT, TileData, TileLayer, tile_index};

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct FillOptions {
    /// How different a pixel may be from the clicked one and still be
    /// filled, `0..=1`.
    pub tolerance: f32,
    /// Fill only the connected region under the cursor, rather than every
    /// similar pixel in the image.
    pub contiguous: bool,
    /// Decide the region from the whole image instead of the active layer.
    pub sample_merged: bool,
    pub opacity: f32,
}

impl Default for FillOptions {
    fn default() -> Self {
        Self { tolerance: 0.15, contiguous: true, sample_merged: true, opacity: 1.0 }
    }
}

/// Reads pixels with the last tile cached, as fills walk along rows.
struct Reader<'a> {
    layer: &'a TileLayer,
    key: (i32, i32),
    tile: Option<&'a TileData>,
}

impl<'a> Reader<'a> {
    fn new(layer: &'a TileLayer) -> Self {
        Self { layer, key: (i32::MIN, i32::MIN), tile: None }
    }

    #[inline]
    fn get(&mut self, x: i32, y: i32) -> Px {
        let key = (x >> TILE_SHIFT, y >> TILE_SHIFT);
        if key != self.key {
            self.key = key;
            self.tile = self.layer.tile(key.0, key.1);
        }
        self.tile.map_or(PX_ZERO, |t| t[tile_index(x, y)])
    }
}

/// Largest channel difference between two premultiplied pixels, `0..=1`.
#[inline]
fn difference(a: Px, b: Px) -> f32 {
    let d = |i: usize| (a[i] as i32 - b[i] as i32).unsigned_abs();
    d(0).max(d(1)).max(d(2)).max(d(3)) as f32 / 65535.0
}

/// Work out which pixels a fill starting at `seed` covers.
///
/// Returns the bounding rectangle and one coverage byte per pixel of the
/// whole layer (row-major). Fully matching pixels get 255; the fringe of
/// near-matches around them gets partial coverage so that fills meet
/// anti-aliased outlines without leaving a halo.
pub fn fill_mask(reference: &TileLayer, seed: (i32, i32), tolerance: f32, contiguous: bool) -> Option<(IRect, Vec<u8>)> {
    let (w, h) = (reference.width(), reference.height());
    let (sx, sy) = seed;
    if sx < 0 || sy < 0 || sx >= w || sy >= h {
        return None;
    }
    let tolerance = tolerance.clamp(0.0, 1.0);
    let mut reader = Reader::new(reference);
    let target = reader.get(sx, sy);
    let mut mask = vec![0u8; w as usize * h as usize];
    let idx = |x: i32, y: i32| (y * w + x) as usize;
    let mut bounds = IRect::EMPTY;

    if contiguous {
        let mut matches = |x: i32, y: i32| difference(reader.get(x, y), target) <= tolerance;
        let mut stack = vec![(sx, sy)];
        while let Some((x, y)) = stack.pop() {
            if mask[idx(x, y)] != 0 || !matches(x, y) {
                continue;
            }
            let (mut l, mut r) = (x, x);
            while l > 0 && mask[idx(l - 1, y)] == 0 && matches(l - 1, y) {
                l -= 1;
            }
            while r + 1 < w && mask[idx(r + 1, y)] == 0 && matches(r + 1, y) {
                r += 1;
            }
            mask[idx(l, y)..=idx(r, y)].fill(255);
            bounds.add(IRect::new(l, y, r + 1, y + 1));
            for ny in [y - 1, y + 1] {
                if ny < 0 || ny >= h {
                    continue;
                }
                // One seed per run of matching pixels in the neighbouring row.
                let mut i = l;
                while i <= r {
                    if mask[idx(i, ny)] == 0 && matches(i, ny) {
                        stack.push((i, ny));
                        while i <= r && mask[idx(i, ny)] == 0 && matches(i, ny) {
                            i += 1;
                        }
                    } else {
                        i += 1;
                    }
                }
            }
        }
    } else {
        for y in 0..h {
            let row = idx(0, y);
            let (mut x0, mut x1) = (w, 0);
            for x in 0..w {
                if difference(reader.get(x, y), target) <= tolerance {
                    mask[row + x as usize] = 255;
                    x0 = x0.min(x);
                    x1 = x1.max(x + 1);
                }
            }
            if x0 < x1 {
                bounds.add(IRect::new(x0, y, x1, y + 1));
            }
        }
    }
    if bounds.is_empty() {
        return None;
    }

    // Feather: unfilled pixels touching the region get coverage according to
    // how nearly they matched.
    let ring = bounds.expand(1).intersect(reference.bounds());
    let soft = (1.0 - tolerance).max(1e-3);
    for y in ring.y0..ring.y1 {
        for x in ring.x0..ring.x1 {
            if mask[idx(x, y)] != 0 {
                continue;
            }
            let touches = (x > 0 && mask[idx(x - 1, y)] == 255)
                || (x + 1 < w && mask[idx(x + 1, y)] == 255)
                || (y > 0 && mask[idx(x, y - 1)] == 255)
                || (y + 1 < h && mask[idx(x, y + 1)] == 255);
            if !touches {
                continue;
            }
            let d = difference(reader.get(x, y), target);
            let cover = (1.0 - (d - tolerance) / soft).clamp(0.0, 1.0);
            // Stay below 255 so feathered pixels never count as region.
            mask[idx(x, y)] = (cover * 254.0) as u8;
        }
    }
    Some((ring, mask))
}

/// Paint `color` over `layer` through a coverage mask from [`fill_mask`].
pub fn apply_mask(layer: &mut TileLayer, rect: IRect, mask: &[u8], color: Rgba, opacity: f32, alpha_lock: bool) {
    let w = layer.width();
    let src = color.premul(opacity.clamp(0.0, 1.0));
    layer.for_each_tile_mut(rect, |tile, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let m = mask[(y * w + x) as usize];
                if m == 0 {
                    continue;
                }
                let px = &mut tile[tile_index(x, y)];
                let old = px_to_f(*px);
                let s = scale_pf(src, m as f32 / 255.0);
                let new = if alpha_lock {
                    // Recolour what is there without adding coverage.
                    let k = old[3];
                    [s[0] * k + old[0] * (1.0 - s[3]), s[1] * k + old[1] * (1.0 - s[3]), s[2] * k + old[2] * (1.0 - s[3]), old[3]]
                } else {
                    over_pf(old, s)
                };
                *px = f_to_px(new);
            }
        }
    });
    layer.compact(rect);
}

/// Fill from a document position on the active layer with a colour given
/// in sRGB. Returns false if nothing was filled (and no undo step was
/// recorded).
pub fn bucket_fill(doc: &mut Document, x: i32, y: i32, color: Rgba, opt: FillOptions) -> bool {
    let color = doc.state.space.color_from_srgb(color);
    let merged;
    let reference = if opt.sample_merged {
        merged = flatten_to_layer(doc.source());
        &merged
    } else {
        &doc.active_layer().pixels
    };
    let Some((rect, mut mask)) = fill_mask(reference, (x, y), opt.tolerance, opt.contiguous) else {
        return false;
    };
    // The fill stays inside the selection, fading where its edge is soft.
    if let Some(sel) = doc.selection() {
        let w = doc.width();
        let mut any = false;
        for y in rect.y0..rect.y1 {
            for x in rect.x0..rect.x1 {
                let m = &mut mask[(y * w + x) as usize];
                if *m != 0 {
                    *m = ((*m as u32 * sel.get(x, y) as u32 + 127) / 255) as u8;
                    any |= *m != 0;
                }
            }
        }
        if !any {
            return false;
        }
    }
    doc.checkpoint("Fill");
    let layer = doc.active_layer_mut();
    let lock = layer.alpha_lock;
    apply_mask(&mut layer.pixels, rect, &mask, color, opt.opacity, lock);
    doc.damage(rect);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composite::sample_merged;

    /// A white canvas with a black 2-pixel ring (a square outline).
    fn boxed() -> Document {
        let mut doc = Document::new(1, "t", 200, 150, Some(Rgba::WHITE));
        let black = Rgba::BLACK.to_px();
        let px = &mut doc.active_layer_mut().pixels;
        px.fill_rect(IRect::new(50, 40, 150, 42), black);
        px.fill_rect(IRect::new(50, 108, 150, 110), black);
        px.fill_rect(IRect::new(50, 40, 52, 110), black);
        px.fill_rect(IRect::new(148, 40, 150, 110), black);
        doc
    }

    fn red() -> Rgba {
        Rgba::rgb(1.0, 0.0, 0.0)
    }

    fn is_red(doc: &Document, x: i32, y: i32) -> bool {
        let p = sample_merged(doc.source(), x, y);
        p[0] > 0.99 && p[1] < 0.01 && p[2] < 0.01
    }

    #[test]
    fn contiguous_fill_stops_at_outlines() {
        let mut doc = boxed();
        assert!(bucket_fill(&mut doc, 100, 75, red(), FillOptions::default()));
        assert!(is_red(&doc, 100, 75) && is_red(&doc, 53, 43) && is_red(&doc, 147, 107));
        // The outline and everything outside it are untouched.
        assert_eq!(sample_merged(doc.source(), 50, 75), [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(sample_merged(doc.source(), 10, 10), [1.0, 1.0, 1.0, 1.0]);
        // The paint went onto the active (upper) layer only, as one undo step.
        assert_eq!(doc.state.layers[0].pixels.get(100, 75), Rgba::WHITE.to_px());
        assert!(doc.undo());
        assert!(!is_red(&doc, 100, 75));
    }

    #[test]
    fn outside_fill_goes_around_the_box() {
        let mut doc = boxed();
        assert!(bucket_fill(&mut doc, 5, 5, red(), FillOptions::default()));
        assert!(is_red(&doc, 5, 5) && is_red(&doc, 199, 149) && is_red(&doc, 100, 120));
        assert!(!is_red(&doc, 100, 75));
    }

    #[test]
    fn non_contiguous_fill_takes_every_match() {
        let mut doc = boxed();
        let opt = FillOptions { contiguous: false, ..Default::default() };
        assert!(bucket_fill(&mut doc, 5, 5, red(), opt));
        assert!(is_red(&doc, 5, 5) && is_red(&doc, 100, 75));
        assert_eq!(sample_merged(doc.source(), 50, 75), [0.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn tolerance_and_layer_sampling() {
        // A grey patch on the paint layer over white.
        let mut doc = Document::new(1, "t", 64, 64, Some(Rgba::WHITE));
        let grey = Rgba::rgb(0.9, 0.9, 0.9).to_px();
        doc.active_layer_mut().pixels.fill_rect(IRect::new(20, 20, 40, 40), grey);
        // Low tolerance: the patch is a boundary. High tolerance: it is not.
        let strict = FillOptions { tolerance: 0.02, ..Default::default() };
        let (rect, _) = fill_mask(&flatten_to_layer(doc.source()), (5, 5), strict.tolerance, true).unwrap();
        assert_eq!(rect, IRect::new(0, 0, 64, 64));
        let mut d1 = Document::new(1, "t", 64, 64, Some(Rgba::WHITE));
        d1.active_layer_mut().pixels.fill_rect(IRect::new(20, 20, 40, 40), grey);
        assert!(bucket_fill(&mut d1, 5, 5, red(), strict));
        assert!(is_red(&d1, 5, 5) && !is_red(&d1, 30, 30));
        let loose = FillOptions { tolerance: 0.2, ..Default::default() };
        assert!(bucket_fill(&mut doc, 5, 5, red(), loose));
        assert!(is_red(&doc, 30, 30));

        // Sampling only the active layer: the patch is an island in transparency.
        let mut d2 = Document::new(1, "t", 64, 64, Some(Rgba::WHITE));
        d2.active_layer_mut().pixels.fill_rect(IRect::new(20, 20, 40, 40), grey);
        let own = FillOptions { sample_merged: false, tolerance: 0.02, ..Default::default() };
        assert!(bucket_fill(&mut d2, 30, 30, red(), own));
        assert!(is_red(&d2, 30, 30) && !is_red(&d2, 5, 5));
    }

    #[test]
    fn fringe_pixels_are_feathered_and_alpha_lock_is_respected() {
        // White, then a 50% grey column, then black: filling the white should
        // half-cover the grey column and leave the black alone.
        let mut layer = TileLayer::new(30, 10);
        layer.fill(Rgba::WHITE.to_px());
        layer.fill_rect(IRect::new(10, 0, 11, 10), Rgba::rgb(0.5, 0.5, 0.5).to_px());
        layer.fill_rect(IRect::new(11, 0, 30, 10), Rgba::BLACK.to_px());
        let (rect, mask) = fill_mask(&layer, (2, 5), 0.1, true).unwrap();
        assert_eq!(rect, IRect::new(0, 0, 11, 10));
        assert_eq!(mask[5 * 30 + 9], 255);
        let fringe = mask[5 * 30 + 10];
        assert!((100..160).contains(&fringe), "{fringe}");
        assert_eq!(mask[5 * 30 + 11], 0);

        // Alpha lock: filling a layer that is transparent adds nothing.
        let mut doc = Document::new(1, "t", 32, 32, None);
        doc.active_layer_mut().alpha_lock = true;
        doc.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 8, 8), Rgba::BLACK.to_px());
        let opt = FillOptions { contiguous: false, sample_merged: false, ..Default::default() };
        assert!(bucket_fill(&mut doc, 20, 20, red(), opt));
        assert_eq!(doc.active_layer().pixels.get(20, 20), PX_ZERO);
        assert!(bucket_fill(&mut doc, 2, 2, red(), opt));
        assert!(is_red(&doc, 2, 2));
        assert_eq!(doc.active_layer().pixels.get(20, 20), PX_ZERO);
    }

    #[test]
    fn clicks_outside_the_canvas_do_nothing() {
        let mut doc = boxed();
        let depth = doc.undo_depth();
        assert!(!bucket_fill(&mut doc, -3, 10, red(), FillOptions::default()));
        assert!(!bucket_fill(&mut doc, 10, 999, red(), FillOptions::default()));
        assert_eq!(doc.undo_depth(), depth);
    }
}
