//! Flattening the layer stack: for display (with level-of-detail
//! downsampling), for export, and for baking a finished stroke into a layer.

use crate::blend::{BlendMode, blend_at};
use crate::color::{PF_ZERO, PX_ZERO, Pf, f_to_px, px_to_f, scale_pf};
use crate::document::{DocState, StrokeMode, StrokeOverlay, mask_cover};
use crate::filters::{Change, place_in};
use crate::looks::{self, Memo};
use crate::proof::Way;
use crate::quickmask;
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

/// A [`Source`] being flattened, with what has been found out on the way.
pub struct Work<'a> {
    pub state: &'a DocState,
    pub overlay: Option<&'a StrokeOverlay>,
    pub memo: Memo,
    /// The paint of layers that have filters, as those make it, with the
    /// stroke on it, and the same of groups. Nothing at all if none has any.
    live: Vec<Option<TileLayer>>,
}

impl<'a> Work<'a> {
    pub fn new(src: Source<'a>) -> Self {
        let st = src.state;
        let mut work = Self { state: st, overlay: src.overlay, memo: Memo::default(), live: Vec::new() };
        // What is in a group comes before it, and is ready when it is needed.
        for (i, l) in st.layers.iter().enumerate() {
            let Some(live) = l.live_on().filter(|_| l.visible) else { continue };
            let made = match l.group {
                Some(_) => live.of_group(&work, i),
                None => live.of(&l.pixels, src.overlay.filter(|ov| ov.layer == i && !ov.on_mask), &st.space),
            };
            work.live.resize(st.layers.len(), None);
            work.live[i] = Some(made);
        }
        work
    }

    /// What a row shows after its filters, if it has any.
    pub fn as_filtered(&self, index: usize) -> Option<&TileLayer> {
        self.live.get(index)?.as_ref()
    }

    /// A tile of all that some rows come to, which are those a group holds.
    pub fn rows_tile(&self, rows: std::ops::Range<usize>, depth: u8, tx: i32, ty: i32) -> Option<Box<TileData>> {
        let mut acc = Box::new([PF_ZERO; TILE_AREA]);
        if !composite_rows(self, rows.start, rows.end, depth, tx, ty, &mut acc, false, false) {
            return None;
        }
        let mut tile = Box::new([PX_ZERO; TILE_AREA]);
        let mut used = false;
        for (o, p) in tile.iter_mut().zip(acc.iter()) {
            *o = f_to_px(*p);
            used |= o[3] != 0;
        }
        used.then_some(tile)
    }

    /// A tile of a row's paint, or of its mask, with the stroke on it if there
    /// is one. `merged` is where the two go to become one.
    fn tile<'b>(&'b self, index: usize, mask: bool, tx: i32, ty: i32, merged: &'b mut Option<Box<TileData>>) -> Option<&'b TileData> {
        if let Some(live) = self.as_filtered(index).filter(|_| !mask) {
            return live.tile(tx, ty);
        }
        let layer = &self.state.layers[index];
        let picture = if mask { layer.mask_on()? } else { &layer.pixels };
        let tile = picture.tile(tx, ty);
        let Some(ov) = self.overlay.filter(|ov| ov.layer == index && ov.on_mask == mask) else { return tile };
        let Some(stroke) = ov.buf.tile(tx, ty) else { return tile };
        let within = ov.mask.as_ref().map_or(MaskTile::Full, |m| m.tile(tx, ty));
        if matches!(within, MaskTile::Empty) {
            return tile;
        }
        let out = merged.insert(Box::new([PX_ZERO; TILE_AREA]));
        merge_stroke_tile([tx, ty], tile, stroke, ov.opacity, ov.mode, ov.alpha_lock, within, out);
        Some(out)
    }
}

/// How solid what a row shows is, tile by tile: its paint, or what is in the
/// group, as far as its mask lets it show. None if there is nothing.
pub fn shape_tile(work: &Work, index: usize, tx: i32, ty: i32) -> Option<Box<[f32]>> {
    let layer = &work.state.layers[index];
    let (mut merged, mut merged_mask) = (None, None);
    let mut out: Box<[f32]> = if layer.group.is_some() && work.as_filtered(index).is_none() {
        let start = work.state.unit_start(index);
        let mut inner = Box::new([PF_ZERO; TILE_AREA]);
        if !composite_rows(work, start, index, layer.depth + 1, tx, ty, &mut inner, false, false) {
            return None;
        }
        inner.iter().map(|p| p[3].min(1.0)).collect()
    } else {
        work.tile(index, false, tx, ty, &mut merged)?.iter().map(|p| p[3] as f32 / 65535.0).collect()
    };
    if let Some(cover) = work.tile(index, true, tx, ty, &mut merged_mask) {
        out.iter_mut().zip(cover).for_each(|(v, m)| *v *= mask_cover(*m));
    }
    Some(out)
}

/// Combine one layer tile with the in-progress stroke over it. The stroke
/// shows only as far as `mask`, the selection, lets it.
#[allow(clippy::too_many_arguments)]
pub fn merge_stroke_tile(
    [tx, ty]: [i32; 2],
    layer: Option<&TileData>,
    stroke: &TileData,
    opacity: f32,
    mode: StrokeMode,
    alpha_lock: bool,
    mask: MaskTile<'_>,
    out: &mut TileData,
) {
    // What nearly every stroke is, with no need to ask at each pixel.
    if mode == StrokeMode::Paint(BlendMode::Normal) && !alpha_lock {
        return merge_with(layer, stroke, opacity, mask, out, |p, s, _| {
            let k = 1.0 - s[3];
            [s[0] + p[0] * k, s[1] + p[1] * k, s[2] + p[2] * k, s[3] + p[3] * k]
        });
    }
    merge_with(layer, stroke, opacity, mask, out, |p, s, i| stroked(p, s, mode, alpha_lock, || place_in(tx, ty, i)));
}

#[inline(always)]
fn merge_with(
    layer: Option<&TileData>,
    stroke: &TileData,
    opacity: f32,
    mask: MaskTile<'_>,
    out: &mut TileData,
    over: impl Fn(Pf, Pf, usize) -> Pf,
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
        out[i] = f_to_px(over(px_to_f(l), s, i));
    }
}

/// A pixel with a stroke over it.
#[inline(always)]
fn stroked(p: Pf, s: Pf, mode: StrokeMode, alpha_lock: bool, at: impl FnOnce() -> [i32; 2]) -> Pf {
    match mode {
        StrokeMode::Paint(m) => blend_at(p, s, m, alpha_lock, at),
        StrokeMode::Erase => scale_pf(p, 1.0 - s[3]),
        StrokeMode::Touch(tone) => tone.apply(p, s[3]),
    }
}

/// Lay one picture's tile onto what has been flattened so far, at an
/// opacity, through a mask's tile if there is one. `source` gives the
/// pixels, or nothing where the picture is clear; `first` says that
/// nothing has been laid down yet, and `atop` that the picture shows only
/// on what has.
#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn lay(
    [tx, ty]: [i32; 2],
    acc: &mut [Pf; TILE_AREA],
    first: bool,
    opacity: f32,
    mode: BlendMode,
    cover: Option<&TileData>,
    atop: bool,
    source: impl Fn(usize) -> Option<Pf>,
) {
    let through = |i: usize| match cover {
        Some(mask) => opacity * mask_cover(mask[i]),
        None => opacity,
    };
    if mode != BlendMode::Normal || atop {
        for (i, a) in acc.iter_mut().enumerate() {
            if let Some(p) = source(i) {
                *a = blend_at(*a, scale_pf(p, through(i)), mode, atop, || place_in(tx, ty, i));
            }
        }
    } else if first && opacity >= 1.0 && cover.is_none() {
        // The first to contribute, at full opacity: a straight copy.
        for (i, a) in acc.iter_mut().enumerate() {
            *a = source(i).unwrap_or(PF_ZERO);
        }
    } else {
        for (i, a) in acc.iter_mut().enumerate() {
            if let Some(p) = source(i) {
                let s = scale_pf(p, through(i));
                let k = 1.0 - s[3];
                *a = [s[0] + a[0] * k, s[1] + a[1] * k, s[2] + a[2] * k, s[3] + a[3] * k];
            }
        }
    }
}

/// The rows `from..to` hold the rows at `depth` and all that their
/// groups hold. Starting at `at`, find the next row at that depth: the
/// rows before it, if any, are what it holds.
fn next_row(state: &DocState, at: usize, to: usize, depth: u8) -> usize {
    (at..to).find(|&i| state.layers[i].depth <= depth).unwrap_or(to - 1)
}

/// What an adjustment makes of a colour, as far as it goes `through`, in a
/// blend mode. Clear stays clear.
#[inline]
pub fn adjust(p: Pf, at: [i32; 2], change: &Change, through: f32, mode: BlendMode) -> Pf {
    if p[3] <= 0.0 {
        return p;
    }
    let [r, g, b] = change.of([p[0] / p[3], p[1] / p[3], p[2] / p[3]], at).map(|v| v.clamp(0.0, 1.0));
    blend_at(p, scale_pf([r, g, b, 1.0], through), mode, true, || at)
}

/// The end of the run of rows, from `at` on, that are clipped to the row at
/// `index` just below them.
fn clipped_end(state: &DocState, index: usize, mut at: usize, to: usize, depth: u8) -> usize {
    if state.layers[index].can_be_clip_base() {
        while at < to {
            let next = next_row(state, at, to, depth);
            if !state.layers[next].clip {
                break;
            }
            at = next + 1;
        }
    }
    at
}

/// Flatten the rows `from..to` of one 64×64 cell onto `acc`. `any` says
/// whether anything is there already; returns whether anything is now. With
/// `atop` the rows are ones clipped to what is there.
#[allow(clippy::too_many_arguments)]
fn composite_rows(
    src: &Work<'_>,
    from: usize,
    to: usize,
    depth: u8,
    tx: i32,
    ty: i32,
    acc: &mut [Pf; TILE_AREA],
    mut any: bool,
    atop: bool,
) -> bool {
    let (mut merged, mut merged_mask) = (None, None);
    let mut at = from;
    while at < to {
        let index = next_row(src.state, at, to, depth);
        let held = at..index;
        at = index + 1;
        let layer = &src.state.layers[index];
        // The rows clipped to this one come and go with it.
        let clipped = at..if atop { at } else { clipped_end(src.state, index, at, to, depth) };
        at = clipped.end;
        if !layer.visible || layer.opacity <= 0.0 || layer.quick.is_some() {
            continue;
        }
        // How much shows: the mask, with a stroke on it if there is one.
        let cover = src.tile(index, true, tx, ty, &mut merged_mask);
        let op = layer.opacity.min(1.0);
        if let Some(effect) = &layer.adjust {
            if any && let Some(change) = effect.change(&src.state.space) {
                for (i, a) in acc.iter_mut().enumerate() {
                    let through = cover.map_or(op, |m| op * mask_cover(m[i]));
                    *a = adjust(*a, place_in(tx, ty, i), &change, through, layer.blend);
                }
            }
            continue;
        }
        if layer.group.is_some() && src.as_filtered(index).is_none() {
            if !layer.isolated() && !atop && clipped.is_empty() && layer.style_on().is_none() {
                any = composite_rows(src, held.start, held.end, depth + 1, tx, ty, acc, any, false);
                continue;
            }
            let mut inner = Box::new([PF_ZERO; TILE_AREA]);
            if !composite_rows(src, held.start, held.end, depth + 1, tx, ty, &mut inner, false, false) && layer.style_on().is_none() {
                continue;
            }
            lay_with(src, acc, &mut any, index, op, cover, atop, clipped, tx, ty, |i| (inner[i][3] != 0.0).then_some(inner[i]));
            continue;
        }
        match src.tile(index, false, tx, ty, &mut merged) {
            Some(tile) => {
                let source = |i: usize| (tile[i][3] != 0).then(|| px_to_f(tile[i]));
                lay_with(src, acc, &mut any, index, op, cover, atop, clipped, tx, ty, source);
            }
            // There may be a shadow even so.
            None if layer.style_on().is_some() => lay_with(src, acc, &mut any, index, op, cover, atop, clipped, tx, ty, |_| None),
            None => {}
        }
    }
    any
}

/// Lay a row's picture onto `acc`, with the rows `clipped` to it on it.
#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn lay_with(
    src: &Work<'_>,
    acc: &mut [Pf; TILE_AREA],
    any: &mut bool,
    index: usize,
    opacity: f32,
    cover: Option<&TileData>,
    atop: bool,
    clipped: std::ops::Range<usize>,
    tx: i32,
    ty: i32,
    source: impl Fn(usize) -> Option<Pf>,
) {
    let layer = &src.state.layers[index];
    if layer.style_on().is_some() {
        let mut own = Box::new([PF_ZERO; TILE_AREA]);
        lay([tx, ty], &mut own, true, 1.0, BlendMode::Normal, cover, false, source);
        composite_rows(src, clipped.start, clipped.end, layer.depth, tx, ty, &mut own, true, true);
        looks::lay_styled(src, index, tx, ty, acc, &own, atop);
    } else if clipped.is_empty() {
        lay([tx, ty], acc, !*any, opacity, layer.blend, cover, atop, source);
    } else {
        // The layer and what is clipped to it make one picture, and its
        // opacity and way of blending are that picture's.
        let mut own = Box::new([PF_ZERO; TILE_AREA]);
        lay([tx, ty], &mut own, true, 1.0, BlendMode::Normal, cover, false, source);
        composite_rows(src, clipped.start, clipped.end, layer.depth, tx, ty, &mut own, true, true);
        lay([tx, ty], acc, !*any, opacity, layer.blend, None, atop, |i| (own[i][3] != 0.0).then_some(own[i]));
    }
    *any = true;
}

/// Flatten one 64×64 cell of the document. Returns false if it is empty.
pub fn flat_tile(src: &Work<'_>, tx: i32, ty: i32, acc: &mut [Pf; TILE_AREA]) -> bool {
    composite_cell(src, tx, ty, acc)
}

fn composite_cell(src: &Work<'_>, tx: i32, ty: i32, acc: &mut [Pf; TILE_AREA]) -> bool {
    acc.fill(PF_ZERO);
    composite_rows(src, 0, src.state.layers.len(), 0, tx, ty, acc, false, false)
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
/// detail, for the screen: `to_screen` takes the document's colours to the
/// screen's space, if they are not the same. Returns premultiplied pixels
/// and the image size.
pub fn render_cells(
    src: Source<'_>,
    cx0: i32,
    cy0: i32,
    cx1: i32,
    cy1: i32,
    lod: u8,
    to_screen: Option<&Way>,
) -> (Vec<Color32>, [usize; 2]) {
    let n = (TILE >> lod) as usize;
    let (cw, ch) = ((cx1 - cx0).max(0) as usize, (cy1 - cy0).max(0) as usize);
    let (w, h) = (cw * n, ch * n);
    let mut out = vec![Color32::TRANSPARENT; w * h];
    if w == 0 || h == 0 {
        return (out, [w, h]);
    }
    let work = Work::new(src);
    let cells: Vec<(i32, i32)> = (cy0..cy1).flat_map(|cy| (cx0..cx1).map(move |cx| (cx, cy))).collect();
    // The selection being painted shows here and nowhere else.
    let veil = src.state.quick_mask().map(|i| (i, src.state.layers[i].opacity)).filter(|(i, _)| src.state.layers[*i].visible);
    let render_one = |&(cx, cy): &(i32, i32)| -> Option<Vec<Color32>> {
        let mut acc = Box::new([PF_ZERO; TILE_AREA]);
        let any = composite_cell(&work, cx, cy, &mut acc);
        match veil {
            Some((row, strength)) => quickmask::tint(&mut acc, work.tile(row, true, cx, cy, &mut None), strength),
            None if !any => return None,
            None => {}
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
    flatten_rows(src, 0, src.state.layers.len())
}

/// Flatten some rows of the layer list, which must be all that one
/// group holds, or every row there is, into a single layer.
pub fn flatten_rows(src: Source<'_>, from: usize, to: usize) -> TileLayer {
    let st = src.state;
    let work = Work::new(src);
    let mut out = TileLayer::new(st.width, st.height);
    let depth = st.layers[from..to].iter().map(|l| l.depth).min().unwrap_or(0);
    let (tw, th) = (out.tiles_wide(), out.tiles_high());
    let cells: Vec<(i32, i32)> = (0..th).flat_map(|ty| (0..tw).map(move |tx| (tx, ty))).collect();
    let tiles: Vec<Option<Box<TileData>>> = cells.par_iter().map(|&(tx, ty)| work.rows_tile(from..to, depth, tx, ty)).collect();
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
    if x < 0 || y < 0 || x >= st.width || y >= st.height {
        return PF_ZERO;
    }
    if st.layers.iter().any(|l| l.visible && (l.style_on().is_some() || l.live_on().is_some())) {
        // Effects and filters look at more than one pixel.
        let mut acc = Box::new([PF_ZERO; TILE_AREA]);
        composite_cell(&Work::new(src), x >> TILE_SHIFT, y >> TILE_SHIFT, &mut acc);
        return acc[crate::tiles::tile_index(x, y)];
    }
    sample_rows(src, 0, st.layers.len(), 0, x, y, PF_ZERO, false)
}

/// One pixel of the rows `from..to`, laid onto `acc`, or only on what it
/// has if `atop`.
#[allow(clippy::too_many_arguments)]
fn sample_rows(src: Source<'_>, from: usize, to: usize, depth: u8, x: i32, y: i32, mut acc: Pf, atop: bool) -> Pf {
    let mut at = from;
    while at < to {
        let index = next_row(src.state, at, to, depth);
        let held = at..index;
        at = index + 1;
        let layer = &src.state.layers[index];
        let clipped = at..if atop { at } else { clipped_end(src.state, index, at, to, depth) };
        at = clipped.end;
        if !layer.visible || layer.opacity <= 0.0 || layer.quick.is_some() {
            continue;
        }
        // A stroke in progress goes onto the paint or onto the mask.
        let under_stroke = |p: Pf, on_mask: bool| {
            let Some(ov) = src.overlay.filter(|ov| ov.layer == index && ov.on_mask == on_mask) else { return p };
            let cover = ov.mask.as_ref().map_or(1.0, |m| m.get(x, y) as f32 / 255.0);
            let s = scale_pf(ov.buf.get_f(x, y), ov.opacity * cover);
            if s[3] <= 0.0 {
                return p;
            }
            stroked(p, s, ov.mode, ov.alpha_lock, || [x, y])
        };
        let cover = layer.mask_on().map_or(1.0, |m| mask_cover(f_to_px(under_stroke(m.get_f(x, y), true))));
        let op = layer.opacity.min(1.0);
        if let Some(effect) = &layer.adjust {
            if let Some(change) = effect.change(&src.state.space) {
                acc = adjust(acc, [x, y], &change, op * cover, layer.blend);
            }
            continue;
        }
        let p = if layer.group.is_some() {
            if !layer.isolated() && !atop && clipped.is_empty() {
                acc = sample_rows(src, held.start, held.end, depth + 1, x, y, acc, false);
                continue;
            }
            sample_rows(src, held.start, held.end, depth + 1, x, y, PF_ZERO, false)
        } else {
            under_stroke(layer.pixels.get_f(x, y), false)
        };
        let own = sample_rows(src, clipped.start, clipped.end, depth, x, y, scale_pf(p, cover), true);
        acc = blend_at(acc, scale_pf(own, op), layer.blend, atop, || [x, y]);
    }
    acc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;
    use crate::colorspace::ColorSpace;
    use crate::document::Document;
    use crate::tiles::IRect;

    fn way(d: &Document, screen: &ColorSpace) -> Option<Way> {
        Way::find(&d.state.space, screen, None)
    }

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
        let (px, [w, h]) = render_cells(d.source(), 0, 0, 2, 2, 0, way(&d, &ColorSpace::srgb()).as_ref());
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
                let (px, _) = render_cells(d.source(), 0, 0, 1, 1, lod, way(&d, &ColorSpace::srgb()).as_ref());
                let [r, g, b, a] = px[0].to_array();
                assert!(r >= 254 && (127..=129).contains(&g) && b <= 1 && a == 255, "{standard:?} at {lod}: {:?}", px[0]);
            }
        }
        // A colour outside sRGB is shown as the nearest one inside.
        let mut d = Document::new_in(1, "t", 64, 64, None, ColorSpace::standard(Standard::DisplayP3));
        d.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 32, 64), Rgba { r: 0.0, g: 1.0, b: 0.0, a: 0.5 }.to_px());
        let (px, _) = render_cells(d.source(), 0, 0, 1, 1, 0, way(&d, &ColorSpace::srgb()).as_ref());
        assert_eq!(px[0].to_array(), [0, 128, 0, 128], "premultiplied, clipped to sRGB green");
        assert_eq!(px[40], Color32::TRANSPARENT);
    }

    #[test]
    fn a_wider_screen_is_sent_its_own_numbers() {
        use crate::colorspace::{ColorSpace, Standard};
        let p3 = ColorSpace::standard(Standard::DisplayP3);
        let red = Rgba::rgb(1.0, 0.0, 0.0);
        let shown = |d: &Document, screen: &ColorSpace| {
            let (px, _) = render_cells(d.source(), 0, 0, 1, 1, 0, way(d, screen).as_ref());
            px[0].to_array()
        };
        // sRGB's red is not the reddest such a screen has: it gets less.
        let plain = Document::new(1, "t", 64, 64, Some(red));
        assert_eq!(shown(&plain, &ColorSpace::srgb()), [255, 0, 0, 255]);
        assert_eq!(shown(&plain, &p3), [234, 51, 35, 255]);
        // An image in the screen's own space goes to it as it is, and so
        // its reddest red is shown, which an sRGB screen could only clip.
        let mut wide = Document::new_in(2, "t", 64, 64, None, p3.clone());
        wide.active_layer_mut().pixels.fill(red.to_px());
        assert_eq!(shown(&wide, &p3), [255, 0, 0, 255]);
        assert_eq!(shown(&wide, &ColorSpace::srgb()), [255, 0, 0, 255]);
        let duller = p3.color_from_srgb(red);
        wide.active_layer_mut().pixels.fill(duller.to_px());
        assert_eq!(shown(&wide, &p3), [234, 51, 35, 255]);
        assert_eq!(shown(&wide, &ColorSpace::srgb()), [255, 0, 0, 255]);
    }

    #[test]
    fn lod_downsampling_averages() {
        let mut d = Document::new(1, "t", 64, 64, None);
        let top = d.state.active;
        // Left half opaque black, right half transparent.
        d.state.layers[top].pixels.fill_rect(IRect::new(0, 0, 32, 64), Rgba::BLACK.to_px());
        let (px, size) = render_cells(d.source(), 0, 0, 1, 1, MAX_LOD, way(&d, &ColorSpace::srgb()).as_ref());
        assert_eq!(size, [1, 1]);
        assert_eq!(px[0].a(), 128);
        let (px, size) = render_cells(d.source(), 0, 0, 1, 1, 1, way(&d, &ColorSpace::srgb()).as_ref());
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
