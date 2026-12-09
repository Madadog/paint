//! Flattening the layer stack: for display (with level-of-detail
//! downsampling), for export, and for baking a finished stroke into a layer.

use crate::blend::{BlendMode, blend};
use crate::color::{PF_ZERO, PX_ZERO, Pf, f_to_px, px_to_f, scale_pf};
use crate::document::{DocState, StrokeMode, StrokeOverlay};
use crate::selection::MaskTile;
use crate::tiles::{TILE, TILE_AREA, TILE_SHIFT, TileData, TileLayer};
use eframe::egui::Color32;
use rayon::prelude::*;

/// Highest level of detail: a 64-pixel cell becomes a single texel.
pub const MAX_LOD: u8 = TILE_SHIFT as u8;

/// What to flatten: the committed layers plus the stroke being drawn, if any.
#[derive(Clone, Copy)]
pub struct Source<'a> {
    pub state: &'a DocState,
    pub overlay: Option<&'a StrokeOverlay>,
}

/// Combine one layer tile with the in-progress stroke over it. The stroke
/// shows only as far as `mask`, the selection, lets it.
pub fn merge_stroke_tile(
    layer: Option<&TileData>,
    stroke: &TileData,
    opacity: f32,
    mode: StrokeMode,
    alpha_lock: bool,
    mask: MaskTile<'_>,
    out: &mut TileData,
) {
    for i in 0..TILE_AREA {
        let l = layer.map_or(PX_ZERO, |t| t[i]);
        let s = stroke[i];
        let m = mask.at(i);
        if s[3] == 0 || m == 0 {
            out[i] = l;
            continue;
        }
        let s = scale_pf(px_to_f(s), if m == 255 { opacity } else { opacity * (m as f32 / 255.0) });
        let l = px_to_f(l);
        out[i] = f_to_px(match mode {
            StrokeMode::Paint(m) => blend(l, s, m, alpha_lock),
            StrokeMode::Erase => scale_pf(l, 1.0 - s[3]),
        });
    }
}

/// Flatten one 64×64 cell of the document. Returns false if it is empty.
pub fn composite_cell(src: Source<'_>, tx: i32, ty: i32, acc: &mut [Pf; TILE_AREA]) -> bool {
    acc.fill(PF_ZERO);
    let mut any = false;
    let mut merged: Box<TileData>;
    for (index, layer) in src.state.layers.iter().enumerate() {
        if !layer.visible || layer.opacity <= 0.0 {
            continue;
        }
        let mut tile = layer.pixels.tile(tx, ty);
        if let Some(ov) = src.overlay.filter(|ov| ov.layer == index)
            && let Some(stroke) = ov.buf.tile(tx, ty)
        {
            let mask = ov.mask.as_ref().map_or(MaskTile::Full, |m| m.tile(tx, ty));
            if !matches!(mask, MaskTile::Empty) {
                merged = Box::new([PX_ZERO; TILE_AREA]);
                merge_stroke_tile(tile, stroke, ov.opacity, ov.mode, ov.alpha_lock, mask, &mut merged);
                tile = Some(&*merged);
            }
        }
        let Some(tile) = tile else { continue };
        let op = layer.opacity.min(1.0);
        if layer.blend == BlendMode::Normal {
            if !any && op >= 1.0 {
                // First contributing layer at full opacity: a straight copy.
                for (a, p) in acc.iter_mut().zip(tile.iter()) {
                    *a = px_to_f(*p);
                }
            } else {
                for (a, p) in acc.iter_mut().zip(tile.iter()) {
                    if p[3] != 0 {
                        let s = scale_pf(px_to_f(*p), op);
                        let k = 1.0 - s[3];
                        *a = [s[0] + a[0] * k, s[1] + a[1] * k, s[2] + a[2] * k, s[3] + a[3] * k];
                    }
                }
            }
        } else {
            for (a, p) in acc.iter_mut().zip(tile.iter()) {
                if p[3] != 0 {
                    *a = blend(*a, scale_pf(px_to_f(*p), op), layer.blend, false);
                }
            }
        }
        any = true;
    }
    any
}

#[inline(always)]
fn to_color32(p: Pf) -> Color32 {
    let q = |v: f32| (v * 255.0 + 0.5) as u8;
    let a = q(p[3]);
    Color32::from_rgba_premultiplied(q(p[0]).min(a), q(p[1]).min(a), q(p[2]).min(a), a)
}

/// Box-filter a flattened cell down by `2^lod` where it lies. The result
/// (`64 >> lod` square) is left at the front of `acc`; returns its length.
fn downsample_cell(acc: &mut [Pf; TILE_AREA], lod: u8) -> usize {
    let n = (TILE >> lod) as usize;
    if lod == 0 {
        return n * n;
    }
    let block = 1usize << lod;
    let norm = 1.0 / (block * block) as f32;
    for oy in 0..n {
        for ox in 0..n {
            let mut sum = PF_ZERO;
            for by in 0..block {
                let row = (oy * block + by) * TILE as usize + ox * block;
                for p in &acc[row..row + block] {
                    sum[0] += p[0];
                    sum[1] += p[1];
                    sum[2] += p[2];
                    sum[3] += p[3];
                }
            }
            // Never ahead of what is still to be read: a block starts at or
            // after the place its average goes.
            acc[oy * n + ox] = scale_pf(sum, norm);
        }
    }
    n * n
}

/// Render a block of cells `[cx0, cx1) × [cy0, cy1)` at the given level of
/// detail, for the screen: in sRGB, whatever space the document works in.
/// Returns premultiplied pixels and the image size.
pub fn render_cells(src: Source<'_>, cx0: i32, cy0: i32, cx1: i32, cy1: i32, lod: u8) -> (Vec<Color32>, [usize; 2]) {
    let n = (TILE >> lod) as usize;
    let (cw, ch) = ((cx1 - cx0).max(0) as usize, (cy1 - cy0).max(0) as usize);
    let (w, h) = (cw * n, ch * n);
    let mut out = vec![Color32::TRANSPARENT; w * h];
    if w == 0 || h == 0 {
        return (out, [w, h]);
    }
    let cells: Vec<(i32, i32)> = (cy0..cy1).flat_map(|cy| (cx0..cx1).map(move |cx| (cx, cy))).collect();
    let to_screen = src.state.space.to_srgb();
    let render_one = |&(cx, cy): &(i32, i32)| -> Option<Vec<Color32>> {
        let mut acc = Box::new([PF_ZERO; TILE_AREA]);
        if !composite_cell(src, cx, cy, &mut acc) {
            return None;
        }
        let len = downsample_cell(&mut acc, lod);
        if let Some(convert) = to_screen {
            convert.floats(&mut acc[..len]);
        }
        Some(acc[..len].iter().map(|p| to_color32(*p)).collect())
    };
    // Small updates (the common case while painting) are not worth a thread hop.
    let rendered: Vec<Option<Vec<Color32>>> =
        if cells.len() >= 4 { cells.par_iter().map(render_one).collect() } else { cells.iter().map(render_one).collect() };
    for (&(cx, cy), px) in cells.iter().zip(&rendered) {
        let Some(px) = px else { continue };
        let (ox, oy) = ((cx - cx0) as usize * n, (cy - cy0) as usize * n);
        for row in 0..n {
            let d = (oy + row) * w + ox;
            out[d..d + n].copy_from_slice(&px[row * n..(row + 1) * n]);
        }
    }
    (out, [w, h])
}

/// Flatten the whole document into a single layer.
pub fn flatten_to_layer(src: Source<'_>) -> TileLayer {
    let st = src.state;
    let mut out = TileLayer::new(st.width, st.height);
    let (tw, th) = (out.tiles_wide(), out.tiles_high());
    let cells: Vec<(i32, i32)> = (0..th).flat_map(|ty| (0..tw).map(move |tx| (tx, ty))).collect();
    let tiles: Vec<Option<Box<TileData>>> = cells
        .par_iter()
        .map(|&(tx, ty)| {
            let mut acc = Box::new([PF_ZERO; TILE_AREA]);
            if !composite_cell(src, tx, ty, &mut acc) {
                return None;
            }
            let mut t = Box::new([PX_ZERO; TILE_AREA]);
            let mut used = false;
            for (o, p) in t.iter_mut().zip(acc.iter()) {
                *o = f_to_px(*p);
                used |= o[3] != 0;
            }
            used.then_some(t)
        })
        .collect();
    for (&(tx, ty), t) in cells.iter().zip(tiles) {
        if let Some(t) = t {
            *out.tile_mut(tx, ty) = *t;
        }
    }
    out
}

/// Flatten the whole document to 8-bit straight-alpha RGBA for export.
pub fn flatten_rgba8(src: Source<'_>) -> Vec<u8> {
    flatten_to_layer(src).to_rgba8()
}

/// The flattened colour of a single document pixel.
pub fn sample_merged(src: Source<'_>, x: i32, y: i32) -> Pf {
    let st = src.state;
    let mut acc = PF_ZERO;
    if x < 0 || y < 0 || x >= st.width || y >= st.height {
        return acc;
    }
    for (index, layer) in st.layers.iter().enumerate() {
        if !layer.visible || layer.opacity <= 0.0 {
            continue;
        }
        let mut p = layer.pixels.get_f(x, y);
        if let Some(ov) = src.overlay.filter(|ov| ov.layer == index) {
            let cover = ov.mask.as_ref().map_or(1.0, |m| m.get(x, y) as f32 / 255.0);
            let s = scale_pf(ov.buf.get_f(x, y), ov.opacity * cover);
            if s[3] > 0.0 {
                p = match ov.mode {
                    StrokeMode::Paint(m) => blend(p, s, m, ov.alpha_lock),
                    StrokeMode::Erase => scale_pf(p, 1.0 - s[3]),
                };
            }
        }
        acc = blend(acc, scale_pf(p, layer.opacity.min(1.0)), layer.blend, false);
    }
    acc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;
    use crate::document::Document;
    use crate::tiles::IRect;

    fn doc() -> Document {
        Document::new(1, "t", 100, 80, Some(Rgba::WHITE))
    }

    #[test]
    fn white_background_flattens_to_white() {
        let d = doc();
        let px = flatten_rgba8(d.source());
        assert_eq!(px.len(), 100 * 80 * 4);
        assert!(px.chunks_exact(4).all(|p| p == [255, 255, 255, 255]));
    }

    #[test]
    fn layer_opacity_and_visibility() {
        let mut d = doc();
        let top = d.state.active;
        d.state.layers[top].pixels.fill_rect(IRect::new(0, 0, 10, 10), Rgba::BLACK.to_px());
        d.state.layers[top].opacity = 0.5;
        let p = sample_merged(d.source(), 5, 5);
        assert!((p[0] - 0.5).abs() < 1e-3 && (p[3] - 1.0).abs() < 1e-3, "{p:?}");
        d.state.layers[top].visible = false;
        assert!((sample_merged(d.source(), 5, 5)[0] - 1.0).abs() < 1e-4);
        assert_eq!(sample_merged(d.source(), -1, 5), PF_ZERO);
    }

    #[test]
    fn render_cells_matches_per_pixel_sampling() {
        let mut d = doc();
        let top = d.state.active;
        d.state.layers[top].pixels.fill_rect(IRect::new(10, 10, 90, 30), Rgba::rgb(1.0, 0.0, 0.0).to_px());
        d.state.layers[top].blend = BlendMode::Multiply;
        let (px, [w, h]) = render_cells(d.source(), 0, 0, 2, 2, 0);
        assert_eq!([w, h], [128, 128]);
        for (x, y) in [(0, 0), (20, 20), (89, 29), (90, 29), (99, 79)] {
            let want = to_color32(sample_merged(d.source(), x, y));
            assert_eq!(px[(y * 128 + x) as usize], want, "at {x},{y}");
        }
        // Outside the canvas is transparent.
        assert_eq!(px[(10 * 128 + 110) as usize], Color32::TRANSPARENT);
    }

    #[test]
    fn other_colour_spaces_are_shown_in_srgb() {
        use crate::colorspace::{ColorSpace, Standard};
        // The same orange, written in the numbers of three spaces, looks the same.
        let orange = Rgba::rgb(1.0, 0.5, 0.0);
        for standard in [Standard::DisplayP3, Standard::ProPhoto, Standard::LinearSrgb] {
            let d = Document::new_in(1, "t", 64, 64, Some(orange), ColorSpace::standard(standard));
            assert_ne!(d.state.layers[0].pixels.get(0, 0), orange.to_px(), "{standard:?}");
            for lod in [0, 3] {
                let (px, _) = render_cells(d.source(), 0, 0, 1, 1, lod);
                let [r, g, b, a] = px[0].to_array();
                assert!(r >= 254 && (127..=129).contains(&g) && b <= 1 && a == 255, "{standard:?} at {lod}: {:?}", px[0]);
            }
        }
        // A colour outside sRGB is shown as the nearest one inside.
        let mut d = Document::new_in(1, "t", 64, 64, None, ColorSpace::standard(Standard::DisplayP3));
        d.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 32, 64), Rgba { r: 0.0, g: 1.0, b: 0.0, a: 0.5 }.to_px());
        let (px, _) = render_cells(d.source(), 0, 0, 1, 1, 0);
        assert_eq!(px[0].to_array(), [0, 128, 0, 128], "premultiplied, clipped to sRGB green");
        assert_eq!(px[40], Color32::TRANSPARENT);
    }

    #[test]
    fn lod_downsampling_averages() {
        let mut d = Document::new(1, "t", 64, 64, None);
        let top = d.state.active;
        // Left half opaque black, right half transparent.
        d.state.layers[top].pixels.fill_rect(IRect::new(0, 0, 32, 64), Rgba::BLACK.to_px());
        let (px, size) = render_cells(d.source(), 0, 0, 1, 1, MAX_LOD);
        assert_eq!(size, [1, 1]);
        assert_eq!(px[0].a(), 128);
        let (px, size) = render_cells(d.source(), 0, 0, 1, 1, 1);
        assert_eq!(size, [32, 32]);
        assert_eq!(px[0].a(), 255);
        assert_eq!(px[31].a(), 0);
    }

    #[test]
    fn stroke_overlay_is_composited_live_and_bakes_identically() {
        let mut d = doc();
        d.begin_stroke(StrokeMode::Paint(BlendMode::Normal), 0.5, "stroke");
        let ov = d.overlay.as_mut().unwrap();
        ov.buf.fill_rect(IRect::new(0, 0, 20, 20), Rgba::BLACK.to_px());
        let live = sample_merged(d.source(), 5, 5);
        assert!((live[0] - 0.5).abs() < 1e-3, "{live:?}");
        d.end_stroke(IRect::new(0, 0, 20, 20));
        assert!(d.overlay.is_none());
        let baked = sample_merged(d.source(), 5, 5);
        assert!((live[0] - baked[0]).abs() < 1e-4);
        // Erasing through the background-less top layer.
        d.begin_stroke(StrokeMode::Erase, 1.0, "erase");
        d.overlay.as_mut().unwrap().buf.fill_rect(IRect::new(0, 0, 20, 20), Rgba::BLACK.to_px());
        d.end_stroke(IRect::new(0, 0, 20, 20));
        assert!((sample_merged(d.source(), 5, 5)[0] - 1.0).abs() < 1e-4, "erased back to white");
    }
}
