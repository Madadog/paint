//! The warp engine: pushes the picture about under the brush.
//!
//! Nothing is smeared. A stroke keeps, for every pixel it has reached, how
//! far away that pixel's paint came from, and each dab bends that map a
//! little more. The pixels are then read once from the layer as it was when
//! the stroke began, so going over a place many times does not blur it.

use super::engines::{FALLOFF, lock_alpha};
use super::path::Spacer;
use super::raster::{Dab, Outline, Profile, dab_mask};
use super::{Aim, Brush, Engine, PaintCtx, StrokePoint};
use crate::color::{PF_ZERO, PX_ZERO, Pf, f_to_px, lerp_pf, px_to_f};
use crate::tiles::{IRect, TILE, TILE_AREA, TILE_SHIFT, TileData, TileLayer, tile_index, tile_rect, tiles_over};
use eframe::egui::{Vec2, vec2};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

/// What the warp engine does to the picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Push {
    /// Takes it along with the pen.
    #[default]
    Along,
    /// Swells it out from the middle of the brush.
    Grow,
    /// Draws it in towards the middle.
    Shrink,
    TwirlRight,
    TwirlLeft,
}

impl Push {
    pub const ALL: [Push; 5] = [Push::Along, Push::Grow, Push::Shrink, Push::TwirlRight, Push::TwirlLeft];

    pub fn name(self) -> &'static str {
        match self {
            Push::Along => "Push along",
            Push::Grow => "Grow",
            Push::Shrink => "Shrink",
            Push::TwirlRight => "Twirl clockwise",
            Push::TwirlLeft => "Twirl anticlockwise",
        }
    }
}

type Shifts = [Vec2; TILE_AREA];

/// For every pixel a stroke has reached, where its paint came from, as the
/// way there. Shared by all the copies of a stroke that symmetry makes, so
/// that they bend one picture between them.
#[derive(Default)]
pub struct Bent {
    tiles: HashMap<(i32, i32), Box<Shifts>>,
}

impl Bent {
    /// `of` is the layer it is the map of, and may go round its edges.
    fn read(&self, of: &TileLayer, rect: IRect, out: &mut Vec<Vec2>) {
        out.clear();
        out.resize(rect.area().max(0) as usize, Vec2::ZERO);
        for (piece, [dx, dy]) in of.pieces(rect) {
            for (tx, ty) in tiles_over(piece.translate(-dx, -dy)) {
                let Some(tile) = self.tiles.get(&(tx, ty)) else { continue };
                let part = tile_rect(tx, ty).intersect(piece.translate(-dx, -dy));
                for y in part.y0..part.y1 {
                    let to = ((y + dy - rect.y0) * rect.width() + part.x0 + dx - rect.x0) as usize;
                    let (from, n) = (tile_index(part.x0, y), part.width() as usize);
                    out[to..to + n].copy_from_slice(&tile[from..from + n]);
                }
            }
        }
    }

    fn write(&mut self, of: &TileLayer, rect: IRect, data: &[Vec2]) {
        for (piece, [dx, dy]) in of.pieces(rect) {
            for (tx, ty) in tiles_over(piece.translate(-dx, -dy)) {
                let tile = self.tiles.entry((tx, ty)).or_insert_with(|| Box::new([Vec2::ZERO; TILE_AREA]));
                let part = tile_rect(tx, ty).intersect(piece.translate(-dx, -dy));
                for y in part.y0..part.y1 {
                    let from = ((y + dy - rect.y0) * rect.width() + part.x0 + dx - rect.x0) as usize;
                    let (to, n) = (tile_index(part.x0, y), part.width() as usize);
                    tile[to..to + n].copy_from_slice(&data[from..from + n]);
                }
            }
        }
    }

    /// Bring `layer` up to date with the map inside `rect`.
    fn show(&self, layer: &mut TileLayer, was: &TileLayer, rect: IRect, keep_alpha: bool) {
        let tiles: Vec<_> = tiles_over(rect)
            .into_par_iter()
            .filter_map(|(tx, ty)| {
                let shifts = self.tiles.get(&(tx, ty))?;
                let part = tile_rect(tx, ty).intersect(rect);
                let mut tile = Box::new(layer.tile(tx, ty).copied().unwrap_or([PX_ZERO; TILE_AREA]));
                for y in part.y0..part.y1 {
                    for x in part.x0..part.x1 {
                        let i = tile_index(x, y);
                        let by = shifts[i];
                        // Left alone, a pixel is what it was to the last bit.
                        tile[i] = if by == Vec2::ZERO {
                            was.get(x, y)
                        } else {
                            let c = gather(was, x, y, by, stretch(shifts, x, y, [x + 1 < was.width(), y + 1 < was.height()]));
                            f_to_px(if keep_alpha { lock_alpha(c, was.get_f(x, y)) } else { c })
                        };
                    }
                }
                Some(((tx, ty), tile.iter().any(|p| p[3] != 0).then(|| Arc::<TileData>::from(tile))))
            })
            .collect();
        for ((tx, ty), tile) in tiles {
            layer.set_tile(tx, ty, tile);
        }
    }
}

/// How many pixels of the picture as it was go into one here, along the
/// longer side.
fn stretch(shifts: &Shifts, x: i32, y: i32, more: [bool; 2]) -> i32 {
    let i = tile_index(x, y);
    let (lx, ly) = (i as i32 % TILE, i as i32 / TILE);
    let next = |on: bool, by: usize| if on { shifts[i + by] - shifts[i] } else { shifts[i] - shifts[i - by] };
    let across = vec2(1.0, 0.0) + next(lx == 0 || lx + 1 < TILE && more[0], 1);
    let down = vec2(0.0, 1.0) + next(ly == 0 || ly + 1 < TILE && more[1], TILE as usize);
    (across.length_sq().max(down.length_sq()).sqrt() - 0.25).ceil().clamp(1.0, 4.0) as i32
}

/// The paint for the pixel at `x`, `y`, whose own came from `by` away: a
/// mean of several places where the picture has been drawn together.
fn gather(was: &TileLayer, x: i32, y: i32, by: Vec2, n: i32) -> Pf {
    let at = vec2(x as f32, y as f32) + by;
    if n == 1 {
        return sample(was, at);
    }
    let mut sum = PF_ZERO;
    for j in 0..n {
        for i in 0..n {
            let c = blend(was, at + vec2(i as f32 + 0.5, j as f32 + 0.5) - Vec2::splat(n as f32 * 0.5));
            (0..4).for_each(|k| sum[k] += c[k]);
        }
    }
    sum.map(|v| v / (n * n) as f32)
}

/// The `N` by `N` pixels from `x`, `y` on. Beyond the edge of the canvas the
/// pixels at the edge go on.
#[inline]
fn patch<const N: usize>(was: &TileLayer, x: i32, y: i32) -> [[Pf; N]; N] {
    let (tx, ty, n) = (x >> TILE_SHIFT, y >> TILE_SHIFT, N as i32 - 1);
    let edge = was.bounds();
    let inside = x >= 0 && y >= 0 && x + n < edge.x1 && y + n < edge.y1;
    if inside && (x + n) >> TILE_SHIFT == tx && (y + n) >> TILE_SHIFT == ty {
        let Some(tile) = was.tile(tx, ty) else { return [[PF_ZERO; N]; N] };
        let first = tile_index(x, y);
        return std::array::from_fn(|j| std::array::from_fn(|i| px_to_f(tile[first + j * TILE as usize + i])));
    }
    if was.goes_round() {
        return std::array::from_fn(|j| std::array::from_fn(|i| was.get_f(x + i as i32, y + j as i32)));
    }
    let at = |i: usize, j: usize| was.get_f((x + i as i32).clamp(0, edge.x1 - 1), (y + j as i32).clamp(0, edge.y1 - 1));
    std::array::from_fn(|j| std::array::from_fn(|i| at(i, j)))
}

/// A blend of the nearest four pixels, counted from their middles.
#[inline]
fn blend(was: &TileLayer, at: Vec2) -> Pf {
    let (x0, y0) = (at.x.floor(), at.y.floor());
    let [top, bottom] = patch::<2>(was, x0 as i32, y0 as i32);
    let row = |[a, b]: [Pf; 2]| lerp_pf(a, b, at.x - x0);
    lerp_pf(row(top), row(bottom), at.y - y0)
}

/// A layer's colour between its pixels, counted from their middles. Sharper
/// than a blend of the nearest four, but never outside what those four hold.
fn sample(was: &TileLayer, at: Vec2) -> Pf {
    let (x0, y0) = (at.x.floor(), at.y.floor());
    let weights = |t: f32| {
        let (t2, t3) = (t * t, t * t * t);
        [-0.5 * t + t2 - 0.5 * t3, 1.0 - 2.5 * t2 + 1.5 * t3, 0.5 * t + 2.0 * t2 - 1.5 * t3, -0.5 * t2 + 0.5 * t3]
    };
    let (wx, wy) = (weights(at.x - x0), weights(at.y - y0));
    let p = patch::<4>(was, x0 as i32 - 1, y0 as i32 - 1);
    let mut out = PF_ZERO;
    for (row, wy) in p.iter().zip(wy) {
        for (c, wx) in row.iter().zip(wx) {
            (0..4).for_each(|k| out[k] += c[k] * (wx * wy));
        }
    }
    for (k, out) in out.iter_mut().enumerate() {
        let near = [p[1][1][k], p[1][2][k], p[2][1][k], p[2][2][k]];
        *out = out.clamp(near.iter().copied().fold(f32::MAX, f32::min), near.iter().copied().fold(f32::MIN, f32::max));
    }
    // No colour can be stronger than the paint is solid.
    (0..3).for_each(|k| out[k] = out[k].min(out[3]));
    out
}

/// How much a resting brush does in a second, next to what it does while it
/// travels its own width.
const RESTING: f32 = 1.5;

pub struct WarpEngine {
    spacer: Spacer,
    pts: Vec<StrokePoint>,
    last: Option<Vec2>,
    last_time: f32,
    mask: Vec<f32>,
    before: Vec<Vec2>,
    after: Vec<Vec2>,
    /// Where the map has been bent since it was last shown.
    changed: IRect,
}

impl Default for WarpEngine {
    fn default() -> Self {
        Self {
            spacer: Spacer::default(),
            pts: Vec::new(),
            last: None,
            last_time: 0.0,
            mask: Vec::new(),
            before: Vec::new(),
            after: Vec::new(),
            changed: IRect::EMPTY,
        }
    }
}

impl WarpEngine {
    fn step(brush: &Brush) -> f32 {
        (brush.size * brush.spacing.min(0.15)).max(1.0)
    }

    /// Bend the map under the brush. `travel` is how far the pen has come
    /// since the last dab, as a fraction of the brush's size. Gives what
    /// has to be shown afresh.
    fn dab(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint, travel: f32) -> IRect {
        let from = self.last.replace(p.pos).unwrap_or(p.pos);
        let by = p.pos - from;
        let strength = brush.strength * (1.0 - brush.flow_pressure * (1.0 - p.pressure));
        let strength = (strength * brush.link(Aim::Strength, p) * brush.link(Aim::Opacity, p)).clamp(0.0, 1.0);
        let amount = if brush.push == Push::Along { strength } else { (strength * travel).min(0.5) };
        if amount <= 0.0 || (brush.push == Push::Along && by == Vec2::ZERO) {
            return IRect::EMPTY;
        }
        let falloff = brush.falloff.as_ref().map(|c| c.table(FALLOFF));
        let shape = Dab {
            roundness: brush.roundness_at(p),
            angle: brush.angle_at(p),
            outline: Outline::Round,
            profile: falloff.as_deref().map_or(Profile::Smooth, Profile::Drawn),
            ..Dab::round(p.pos.x, p.pos.y, brush.radius_at(p), brush.hardness_at(p))
        };
        let rect = shape.bounds().intersect(cx.clip);
        if rect.is_empty() {
            return rect;
        }
        dab_mask(&shape, rect, &mut self.mask);

        // Where a pixel now takes its paint from, as the way there, before
        // what earlier dabs did is counted.
        let turn = if brush.push == Push::TwirlLeft { amount * 2.0 } else { -amount * 2.0 };
        let way = |at: Vec2, m: f32| {
            let out = at - p.pos;
            match brush.push {
                Push::Along => -by * (m * amount),
                Push::Grow => -out * (m * amount),
                Push::Shrink => out * (m * amount),
                Push::TwirlRight | Push::TwirlLeft => {
                    let (sin, cos) = (turn * m).sin_cos();
                    vec2(out.x * cos - out.y * sin, out.x * sin + out.y * cos) - out
                }
            }
        };
        let reach = match brush.push {
            Push::Along => by.length(),
            _ => brush.size * amount,
        };
        let reach = reach.ceil() as i32 + 2;
        let wide = IRect::new(rect.x0 - reach, rect.y0 - reach, rect.x1 + reach, rect.y1 + reach);
        cx.bent.read(cx.snapshot, wide, &mut self.before);
        let (w, before) = (wide.width(), &self.before);
        let was = |at: Vec2| {
            let (x, y) = (at.x - 0.5 - wide.x0 as f32, at.y - 0.5 - wide.y0 as f32);
            let (x0, y0) = ((x.floor() as i32).clamp(0, w - 2), (y.floor() as i32).clamp(0, wide.height() - 2));
            let (fx, fy) = (x - x0 as f32, y - y0 as f32);
            let i = (y0 * w + x0) as usize;
            let row = |i: usize| before[i] * (1.0 - fx) + before[i + 1] * fx;
            row(i) * (1.0 - fy) + row(i + w as usize) * fy
        };
        let across = rect.width() as usize;
        self.after.resize(self.mask.len(), Vec2::ZERO);
        self.after.par_chunks_mut(across).zip(self.mask.par_chunks(across)).enumerate().for_each(|(j, (after, mask))| {
            for (i, (to, m)) in after.iter_mut().zip(mask).enumerate() {
                let at = vec2(rect.x0 as f32 + i as f32 + 0.5, rect.y0 as f32 + j as f32 + 0.5);
                *to = if *m > 0.0 {
                    let d = way(at, *m);
                    d + was(at + d)
                } else {
                    before[(j + (rect.y0 - wide.y0) as usize) * w as usize + i + (rect.x0 - wide.x0) as usize]
                };
            }
        });
        cx.bent.write(cx.snapshot, rect, &self.after);
        rect
    }

    fn show(cx: &mut PaintCtx<'_>, area: IRect) {
        if area.is_empty() {
            return;
        }
        // How far the picture is drawn together is judged by the pixel
        // next door, so those round the dabs are looked at again too.
        let area = IRect::new(area.x0 - 1, area.y0 - 1, area.x1 + 1, area.y1 + 1).intersect(cx.clip);
        for (piece, [dx, dy]) in cx.snapshot.pieces(area) {
            cx.bent.show(cx.layer, cx.snapshot, piece.translate(-dx, -dy), cx.alpha_lock);
        }
        cx.dirty.add(area);
    }
}

impl Engine for WarpEngine {
    fn begin(&mut self, _cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        self.last = Some(p.pos);
        self.last_time = p.time;
        self.spacer = Spacer::new(Self::step(brush));
    }

    fn segment(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, a: &StrokePoint, b: &StrokePoint) {
        let mut pts = std::mem::take(&mut self.pts);
        pts.clear();
        self.spacer.walk(a, b, |_| Self::step(brush), &mut pts);
        let mut area = IRect::EMPTY;
        for p in &pts {
            area.add(self.dab(cx, brush, p, Self::step(brush) / brush.size.max(1.0)));
            self.last_time = self.last_time.max(p.time);
        }
        self.pts = pts;
        self.changed.add(area);
    }

    fn settle(&mut self, cx: &mut PaintCtx<'_>, _brush: &Brush) {
        Self::show(cx, std::mem::replace(&mut self.changed, IRect::EMPTY));
    }

    fn tick(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint, time: f32) {
        let dt = time - self.last_time;
        // Large ones take their time, and do as much at once then.
        let waits = (brush.size / 16000.0).min(0.03);
        if dt > waits && brush.push != Push::Along {
            self.last_time = time;
            let area = self.dab(cx, brush, p, RESTING * dt.min(0.1));
            Self::show(cx, area);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush::{EngineKind, RawSample, Stroke, StrokeParams, presets};
    use crate::color::{Rgba, Rng};
    use crate::document::Document;
    use crate::symmetry::Symmetry;

    fn brush(push: Push) -> Brush {
        let b = presets::by_name("Push").unwrap();
        assert_eq!(b.engine, EngineKind::Warp);
        Brush { push, size: 80.0, strength: 1.0, smoothing: 0.0, flow_pressure: 0.0, ..b }
    }

    /// A stroke along `path`, with a second's rest at its end if asked.
    fn stroke(doc: &mut Document, brush: Brush, symmetry: Vec<crate::symmetry::Arm>, path: &[(f32, f32)], rest: bool) {
        let params = StrokeParams { brush, color: Rgba::BLACK, zoom: 1.0, seed: 1, erase: false, clone_source: None, symmetry };
        let at = |i: usize| RawSample::new(path[i].0, path[i].1, 1.0, i as f64 * 0.01);
        let mut s = Stroke::begin(doc, params, at(0));
        (1..path.len()).for_each(|i| s.add(doc, &[at(i)]));
        if rest {
            (1..=60).for_each(|i| s.tick(doc, i as f64 / 60.0));
        }
        s.end(doc);
    }

    fn square() -> Document {
        let mut doc = Document::new(1, "t", 300, 200, None);
        doc.active_layer_mut().pixels.fill_rect(IRect::new(90, 90, 110, 110), Rgba::rgb(1.0, 0.0, 0.0).to_px());
        doc
    }

    fn solid(doc: &Document) -> f32 {
        let l = &doc.active_layer().pixels;
        (0..200).flat_map(|y| (0..300).map(move |x| (x, y))).map(|(x, y)| l.get_f(x, y)[3]).sum()
    }

    #[test]
    fn paint_goes_along_with_the_pen_and_keeps_its_edges() {
        let mut doc = square();
        let path: Vec<_> = (0..=50).map(|i| (100.0 + i as f32, 100.0)).collect();
        // A firm tip, so that all of the square goes along evenly.
        stroke(&mut doc, Brush { hardness: 0.7, ..brush(Push::Along) }, Vec::new(), &path, false);
        let l = &doc.active_layer().pixels;
        // What was under the middle of the brush still is.
        assert!(l.get(150, 100)[3] > 60000 && l.get(155, 100)[3] > 60000);
        assert_eq!(l.get(165, 100)[3], 0);
        // Its front edge is as sharp as one reading of the pixels leaves it.
        let soft = (140..170).filter(|x| (2000..63000).contains(&l.get(*x, 100)[3])).count();
        assert!(soft <= 2, "{soft} pixels wide");
        // Only what the brush went over is touched.
        assert!((0..300).all(|x| l.get(x, 30)[3] == 0));
        doc.undo();
        assert_eq!(doc.active_layer().pixels.to_rgba8(), square().active_layer().pixels.to_rgba8());
    }

    #[test]
    fn resting_grows_shrinks_and_twirls() {
        let was = solid(&square());
        for (push, more) in [(Push::Grow, 1.3..9.0), (Push::Shrink, 0.02..0.75), (Push::TwirlRight, 0.97..1.03)] {
            let mut doc = square();
            stroke(&mut doc, brush(push), Vec::new(), &[(100.0, 100.0)], true);
            assert!(more.contains(&(solid(&doc) / was)), "{push:?}: {}", solid(&doc) / was);
        }
        // Clockwise, and back: what is to the right goes down first.
        let bar = || {
            let mut doc = Document::new(1, "t", 300, 200, None);
            doc.active_layer_mut().pixels.fill_rect(IRect::new(100, 97, 115, 103), Rgba::BLACK.to_px());
            doc
        };
        let low = |doc: &Document| doc.active_layer().pixels.content_bounds();
        let (mut right, mut left) = (bar(), bar());
        let gentle = |push| Brush { strength: 0.3, ..brush(push) };
        stroke(&mut right, gentle(Push::TwirlRight), Vec::new(), &[(100.0, 100.0)], true);
        stroke(&mut left, gentle(Push::TwirlLeft), Vec::new(), &[(100.0, 100.0)], true);
        assert!(low(&right).y1 > 106 && low(&left).y0 < 94, "{:?} {:?}", low(&right), low(&left));
    }

    #[test]
    fn mirrored_strokes_bend_one_picture_between_them() {
        let mut doc = Document::new(1, "t", 300, 200, None);
        let mut rng = Rng::new(3);
        for y in 0..20 {
            for x in 0..15 {
                let px = Rgba::rgb(rng.f32(), 0.5, 0.5).to_px();
                for x0 in [x * 10, 290 - x * 10] {
                    doc.active_layer_mut().pixels.fill_rect(IRect::new(x0, y * 10, x0 + 10, y * 10 + 10), px);
                }
            }
        }
        let arms = Symmetry { on: true, ..Default::default() }.arms(300, 200);
        assert_eq!(arms.len(), 2);
        // The two reach into each other over the middle.
        let path: Vec<_> = (0..=35).map(|i| (100.0 + i as f32, 100.0 + i as f32 * 0.3)).collect();
        stroke(&mut doc, brush(Push::Along), arms, &path, false);
        let l = &doc.active_layer().pixels;
        assert!(l.get(60, 100) != [0; 4] && (0..200).all(|y| (0..300).all(|x| l.get(x, y)[3] == 65535)), "no holes");
        for y in 60..140 {
            for x in 0..110 {
                let (a, b) = (l.get(x, y)[0] as i32, l.get(299 - x, y)[0] as i32);
                assert!((a - b).abs() < 400, "{x},{y}: {a} {b}");
            }
        }
    }
}
