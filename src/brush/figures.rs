//! Engines that draw figures rather than lay dabs: ruled lines, curves
//! that bow across the stroke, marks on a grid, threads drawn along behind
//! the pen, and the inside of what the stroke goes round.

use super::engines::{colour_shift, lock_alpha, shifted};
use super::path::Spacer;
use super::raster::{Combine, Dab, band_coverage, deposit, draw_capsule, draw_fibre, for_each_dab_px, raise};
use super::{Aim, Brush, Engine, PaintCtx, StrokePoint};
use crate::color::{PF_ZERO, Pf, Px, Rng, f_to_px, lerp_pf, px_to_f};
use crate::tiles::{IRect, tile_index};
use crate::vector::Edges;
use eframe::egui::{Vec2, vec2};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, TAU};

// ------------------------------------------------------------- hatching

/// How ruled lines cross.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Crossing {
    /// They do not.
    #[default]
    None,
    /// At right angles.
    Square,
    /// Three ways, half a right angle apart.
    Thrice,
    /// Each dab has lines of its own slant: moiré.
    Turning,
}

impl Crossing {
    pub const ALL: [Crossing; 4] = [Crossing::None, Crossing::Square, Crossing::Thrice, Crossing::Turning];

    pub fn name(self) -> &'static str {
        match self {
            Crossing::None => "One way",
            Crossing::Square => "Crossed",
            Crossing::Thrice => "Crossed twice",
            Crossing::Turning => "Turning",
        }
    }
}

/// Lines ruled over the whole image, of which a dab shows what lies under
/// it. They stay where they are, so dabs and strokes join up.
pub struct Ruled {
    /// Across the lines, for each of the ways they go.
    ways: [Vec2; 3],
    count: usize,
    gap: f32,
    half: f32,
}

impl Ruled {
    pub fn at(brush: &Brush, p: &StrokePoint) -> Ruled {
        let linked = |aim| brush.links.iter().any(|l| l.to == aim);
        let mut gap = brush.gap;
        if linked(Aim::Gap) && brush.divide > 1 {
            // By whole doublings, so that the lines still meet.
            let step = (brush.link(Aim::Gap, p) * brush.divide as f32).floor().min(brush.divide as f32 - 1.0);
            gap *= 2.0_f32.powf(((brush.divide - 1) / 2) as f32 - step);
        }
        let base = brush.angle_at(p);
        // The firmer, the more ways there are.
        let cross = brush.link(Aim::Cross, p);
        let mut turns = [base; 3];
        let count = match brush.crossing {
            Crossing::None => 1,
            Crossing::Square => {
                turns[1] = base + FRAC_PI_2;
                1 + usize::from(cross > 0.5)
            }
            Crossing::Thrice => {
                (turns[1], turns[2]) = (base - FRAC_PI_4, base + FRAC_PI_4);
                1 + usize::from(cross > 1.0 / 3.0) + usize::from(cross > 2.0 / 3.0)
            }
            Crossing::Turning if linked(Aim::Cross) => {
                turns[0] = base + cross * TAU;
                1
            }
            Crossing::Turning => {
                (turns[0], turns[1]) = (base - 0.175, base + 0.175);
                2
            }
        };
        let half = brush.fibre_width * brush.link(Aim::Line, p) * 0.5;
        Ruled { ways: turns.map(|a| vec2(-a.sin(), a.cos())), count, gap: gap.max(1.0), half }
    }

    /// How much of a pixel the lines cover.
    #[inline]
    pub fn cover(&self, x: i32, y: i32) -> f32 {
        let p = vec2(x as f32 + 0.5, y as f32 + 0.5);
        self.ways[..self.count].iter().fold(0.0, |m, n| {
            let d = (p.dot(*n) + self.gap * 0.5).rem_euclid(self.gap) - self.gap * 0.5;
            m.max(band_coverage(d.abs(), self.half))
        })
    }
}

// --------------------------------------------------------------- curves

/// From each place of the stroke a curve goes back to where it was a while
/// before, bowing towards the places in between.
#[derive(Default)]
pub struct CurveEngine {
    spacer: Spacer,
    pts: Vec<StrokePoint>,
    history: std::collections::VecDeque<Vec2>,
}

/// The most places a curve may go back.
const FURTHEST: usize = 400;

impl CurveEngine {
    fn bow(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        let many = ((brush.reach / brush.gap.max(1.0)).round() as usize).clamp(3, FURTHEST);
        self.history.push_back(p.pos);
        while self.history.len() > many {
            self.history.pop_front();
        }
        if self.history.len() < many {
            return;
        }
        let h = &self.history;
        let (from, to) = (h[0], h[many - 1]);
        let (a, b) = if brush.taut {
            // One pull towards the middle, as the same curve with two.
            let mid = h[many / 2];
            (from + (mid - from) * (2.0 / 3.0), to + (mid - to) * (2.0 / 3.0))
        } else {
            (h[many / 3], h[many / 3 * 2])
        };
        let length = (a - from).length() + (b - a).length() + (to - b).length();
        let pieces = (length / 4.0).ceil().clamp(1.0, 64.0) as usize;
        let color = shifted(cx.color, colour_shift(brush, p, cx.rng)).premul(1.0);
        let alpha = brush.flow_at(p) * (brush.strength * brush.link(Aim::Strength, p)).clamp(0.0, 1.0);
        let half = brush.radius_at(p).max(0.3);
        let mut last = from;
        for i in 1..=pieces {
            let t = i as f32 / pieces as f32;
            let u = 1.0 - t;
            let q = from * (u * u * u) + a * (3.0 * u * u * t) + b * (3.0 * u * t * t) + to * (t * t * t);
            cx.dirty.add(draw_fibre(cx.buf, cx.clip, last, q, half, color, alpha, Combine::Over));
            last = q;
        }
    }
}

impl Engine for CurveEngine {
    fn begin(&mut self, _cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        self.history.clear();
        self.history.push_back(p.pos);
        self.spacer = Spacer::new(brush.gap);
    }

    fn segment(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, a: &StrokePoint, b: &StrokePoint) {
        if brush.spine {
            let (color, flow) = (cx.color.premul(1.0), brush.flow_at(b));
            let (ra, rb) = (brush.radius_at(a).max(0.3), brush.radius_at(b).max(0.3));
            cx.dirty.add(draw_capsule(cx.buf, cx.clip, a.pos, ra, b.pos, rb, color, flow, Combine::Max));
        }
        let mut pts = std::mem::take(&mut self.pts);
        pts.clear();
        self.spacer.walk(a, b, |_| brush.gap, &mut pts);
        for p in &pts {
            self.bow(cx, brush, p);
        }
        self.pts = pts;
    }
}

// ----------------------------------------------------------------- grid

/// What is put into the cells of a grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Mark {
    #[default]
    Round,
    Square,
    /// From one corner to the other.
    Line,
}

impl Mark {
    pub const ALL: [Mark; 3] = [Mark::Round, Mark::Square, Mark::Line];

    pub fn name(self) -> &'static str {
        match self {
            Mark::Round => "Round",
            Mark::Square => "Square",
            Mark::Line => "Line",
        }
    }
}

/// Fills the cells of a grid that the stroke passes through.
#[derive(Default)]
pub struct GridEngine {
    /// The cells done, and how large their marks were.
    done: HashMap<[i32; 2], f32>,
}

impl GridEngine {
    fn cell(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        let cell = vec2(brush.size, brush.size * brush.roundness).max(vec2(1.0, 1.0));
        let at = [(p.pos.x / cell.x).floor() as i32, (p.pos.y / cell.y).floor() as i32];
        let large = brush.size_factor(p);
        if self.done.get(&at).is_some_and(|d| large < d + 0.04) {
            return;
        }
        self.done.insert(at, large);
        let divide = brush.divide.clamp(1, 32);
        let part = cell / divide as f32;
        let corner = vec2(at[0] as f32 * cell.x, at[1] as f32 * cell.y);
        let all = IRect::covering(corner.x, corner.y, corner.x + cell.x, corner.y + cell.y);
        if all.intersect(cx.clip).is_empty() {
            return;
        }
        // The same throw of the dice should the cell be done again.
        let mut rng = Rng::new((at[0] as u32 as u64) << 32 | at[1] as u32 as u64 ^ (p.seed as u64) << 16);
        let half = part * 0.5 * (1.0 - brush.margin.clamp(0.0, 0.95)) * large;
        for i in 0..divide * divide {
            let (i, j) = (i % divide, i / divide);
            let middle = corner + vec2((i as f32 + 0.5) * part.x, (j as f32 + 0.5) * part.y);
            let mut flow = brush.flow_at(p);
            if brush.jitter_flow > 0.0 {
                flow *= 1.0 - brush.jitter_flow * rng.f32();
            }
            let color = if brush.from_image {
                mean(
                    cx.snapshot,
                    IRect::covering(middle.x - part.x * 0.5, middle.y - part.y * 0.5, middle.x + part.x * 0.5, middle.y + part.y * 0.5),
                )
            } else {
                shifted(cx.color, colour_shift(brush, p, &mut rng)).premul(1.0)
            };
            if color[3] <= 0.0 && !brush.from_image || half.x <= 0.05 || half.y <= 0.05 {
                continue;
            }
            // What comes from the image takes its place there.
            let (from_image, lock) = (brush.from_image, cx.alpha_lock);
            let over = move |px: &mut Px, m: f32| {
                if from_image {
                    let was = px_to_f(*px);
                    let now = lerp_pf(was, color, m * flow);
                    *px = f_to_px(if lock { lock_alpha(now, was) } else { now });
                } else if m >= 1.0 {
                    raise(px, color, flow);
                } else {
                    deposit(px, color, m * flow);
                }
            };
            let out = if from_image { &mut *cx.layer } else { &mut *cx.buf };
            let dirty = match brush.mark {
                Mark::Round => {
                    let (radius, roundness, angle) =
                        if half.x >= half.y { (half.x, half.y / half.x, 0.0) } else { (half.y, half.x / half.y, FRAC_PI_2) };
                    let dab = Dab { roundness, angle, ..Dab::round(middle.x, middle.y, radius, brush.hardness) };
                    for_each_dab_px(out, cx.clip, &dab, |px, m, _, _| if from_image { over(px, m) } else { raise(px, color, m * flow) })
                }
                Mark::Square => {
                    let (a, b) = (middle - half, middle + half);
                    let rect = IRect::covering(a.x, a.y, b.x, b.y).intersect(cx.clip);
                    let part = |v: i32, a: f32, b: f32| ((v as f32 + 1.0).min(b) - (v as f32).max(a)).clamp(0.0, 1.0);
                    out.for_each_tile_mut(rect, |tile, r| {
                        for y in r.y0..r.y1 {
                            for x in r.x0..r.x1 {
                                // Neighbours share the pixels on their border.
                                over(&mut tile[tile_index(x, y)], part(x, a.x, b.x) * part(y, a.y, b.y));
                            }
                        }
                    });
                    rect
                }
                Mark::Line => {
                    let w = (brush.fibre_width * 0.5).max(0.3);
                    draw_capsule(out, cx.clip, middle - half, w, middle + half, w, color, flow, Combine::Max)
                }
            };
            cx.dirty.add(dirty);
        }
    }
}

/// The colour a part of a picture has on the whole.
fn mean(layer: &crate::tiles::TileLayer, rect: IRect) -> Pf {
    let rect = if layer.goes_round() { rect } else { rect.intersect(layer.bounds()) };
    let mut sum = PF_ZERO;
    layer.for_each_tile(rect, |tile, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let p = px_to_f(tile[tile_index(x, y)]);
                for c in 0..4 {
                    sum[c] += p[c];
                }
            }
        }
    });
    sum.map(|v| v / rect.area().max(1) as f32)
}

impl Engine for GridEngine {
    fn begin(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        self.cell(cx, brush, p);
    }

    fn segment(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, a: &StrokePoint, b: &StrokePoint) {
        let step = (brush.size * brush.roundness * 0.25).max(0.5);
        let steps = ((b.pos - a.pos).length() / step).ceil().clamp(1.0, 4096.0) as usize;
        for i in 1..=steps {
            self.cell(cx, brush, &StrokePoint::lerp(a, b, i as f32 / steps as f32));
        }
    }
}

// -------------------------------------------------------------- threads

/// Points drawn along behind the pen as if on springs, each of its own
/// stiffness, leaving threads.
#[derive(Default)]
pub struct ThreadEngine {
    spacer: Spacer,
    pts: Vec<StrokePoint>,
    /// Where each is and how fast it goes.
    threads: Vec<[Vec2; 2]>,
}

/// How far the pen goes between one time the springs are worked out and the
/// next, and in how many steps that is done.
const THREAD_STEP: f32 = 6.0;
const THREAD_TURNS: usize = 16;

impl Engine for ThreadEngine {
    fn begin(&mut self, _cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        self.threads = vec![[p.pos, Vec2::ZERO]; brush.bristles.clamp(1, 400) as usize];
        self.spacer = Spacer::new(THREAD_STEP);
    }

    fn segment(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, a: &StrokePoint, b: &StrokePoint) {
        self.pts.clear();
        self.spacer.walk(a, b, |_| THREAD_STEP, &mut self.pts);
        let n = self.threads.len();
        for p in &self.pts {
            let color = shifted(cx.color, colour_shift(brush, p, cx.rng)).premul(1.0);
            let (flow, half) = (brush.flow_at(p), (brush.fibre_width * brush.size_factor(p) * 0.5).max(0.2));
            // What does not swing stops between one turn and the next.
            let keep = 0.75 + 0.25 * brush.swing.clamp(0.0, 1.0);
            for (i, [at, speed]) in self.threads.iter_mut().enumerate() {
                let stiff = 1.0 + (brush.fan.max(1.0) - 1.0) * i as f32 / (n - 1).max(1) as f32;
                let pull = (2.4e-4 * brush.pull * stiff).min(0.5);
                let mut from = *at;
                for turn in 1..=THREAD_TURNS {
                    *speed = (*speed + (p.pos - *at) * pull) * keep;
                    *at += *speed;
                    if turn % 4 == 0 {
                        cx.dirty.add(draw_fibre(cx.buf, cx.clip, from, *at, half, color, flow, Combine::Over));
                        from = *at;
                    }
                }
            }
        }
    }
}

// -------------------------------------------------------------- outline

/// Fills what the stroke goes round, closing it with a straight line.
#[derive(Default)]
pub struct FillEngine {
    /// Which of the outlines is this one's.
    mine: usize,
    /// How many of its places have been filled.
    done: usize,
}

impl Engine for FillEngine {
    fn begin(&mut self, cx: &mut PaintCtx<'_>, _brush: &Brush, p: &StrokePoint) {
        (self.mine, self.done) = (cx.outlines.len(), 1);
        cx.outlines.push(vec![p.pos]);
    }

    fn segment(&mut self, cx: &mut PaintCtx<'_>, _brush: &Brush, _a: &StrokePoint, b: &StrokePoint) {
        if let Some(line) = cx.outlines.get_mut(self.mine)
            && line.last().is_none_or(|l| (*l - b.pos).length_sq() > 0.1)
        {
            line.push(b.pos);
        }
    }

    fn settle(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush) {
        let Some(line) = cx.outlines.get(self.mine).filter(|l| l.len() > self.done) else { return };
        // It changes only between the start and what is new.
        let new = std::iter::once(&line[0]).chain(&line[self.done - 1..]);
        let (low, high) = new.fold((line[0], line[0]), |(l, h), p| (l.min(*p), h.max(*p)));
        let area = IRect::covering(low.x - 1.0, low.y - 1.0, high.x + 1.0, high.y + 1.0).intersect(cx.clip);
        self.done = line.len();
        if area.is_empty() {
            return;
        }
        let w = area.width() as usize;
        let mut whole = vec![0.0_f32; w * area.height() as usize];
        for line in cx.outlines.iter().filter(|l| l.len() > 2) {
            let mut edges = Edges::default();
            edges.polygon(line);
            edges.cover(area, |y, cover| {
                let row = (y - area.y0) as usize * w;
                whole[row..row + w].iter_mut().zip(cover).for_each(|(a, b)| *a = a.max(*b));
            });
        }
        let (color, flow) = (cx.color.premul(1.0), brush.flow.clamp(0.0, 1.0));
        cx.buf.for_each_tile_mut(area, |tile, r| {
            for y in r.y0..r.y1 {
                for x in r.x0..r.x1 {
                    let mut m = whole[(y - area.y0) as usize * w + (x - area.x0) as usize];
                    if brush.cut > 0.0 {
                        m = f32::from(m >= brush.cut);
                    }
                    tile[tile_index(x, y)] = f_to_px(lerp_pf(PF_ZERO, color, m * flow));
                }
            }
        });
        cx.dirty.add(area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush::stroke::{Stroke, StrokeParams, paint_path};
    use crate::brush::{EngineKind, Link, RawSample, presets};
    use crate::color::Rgba;
    use crate::document::Document;

    fn params(brush: Brush) -> StrokeParams {
        StrokeParams { brush, color: Rgba::BLACK, zoom: 1.0, seed: 3, erase: false, clone_source: None, symmetry: Vec::new() }
    }

    fn line(from: [f32; 2], to: [f32; 2], pressure: f32) -> Vec<RawSample> {
        (0..40)
            .map(|i| {
                let t = i as f32 / 39.0;
                RawSample::new(from[0] + (to[0] - from[0]) * t, from[1] + (to[1] - from[1]) * t, pressure, i as f64 * 0.01)
            })
            .collect()
    }

    fn cover(d: &Document, x: i32, y: i32) -> f32 {
        d.active_layer().pixels.get_f(x, y)[3]
    }

    #[test]
    fn ruled_lines_stay_put_from_stroke_to_stroke() {
        let brush = Brush {
            engine: EngineKind::Hatch,
            size: 40.0,
            hardness: 1.0,
            gap: 10.0,
            fibre_width: 4.0,
            smoothing: 0.0,
            ..Default::default()
        };
        let mut d = Document::new(1, "t", 200, 200, None);
        paint_path(&mut d, params(brush.clone()), &line([40.0, 47.0], [160.0, 47.0], 1.0));
        // Level lines, of four pixels in ten, wherever the stroke went.
        let column = |d: &Document, x| (30..62).map(|y| cover(d, x, y)).collect::<Vec<_>>();
        let first = column(&d, 100);
        assert_eq!(first[30 - 30], 1.0);
        assert_eq!(first[35 - 30], 0.0);
        assert!((first[10..20].iter().sum::<f32>() - 4.0).abs() < 0.01);
        paint_path(&mut d, params(brush.clone()), &line([40.0, 53.0], [160.0, 53.0], 1.0));
        assert_eq!(column(&d, 100), first);
        // Crossed, they also go up and down.
        let crossed = Brush { crossing: Crossing::Square, ..brush };
        paint_path(&mut d, params(crossed.clone()), &line([40.0, 50.0], [160.0, 50.0], 1.0));
        assert_eq!((cover(&d, 100, 45), cover(&d, 105, 45)), (1.0, 0.0));
        // But not for a light hand, if it is that which crosses them.
        let light = Link { to: Aim::Cross, ..Default::default() };
        let p = StrokePoint { pressure: 0.3, ..Default::default() };
        assert_eq!(Ruled::at(&Brush { links: vec![light], ..crossed }, &p).count, 1);
    }

    #[test]
    fn grid_marks_fill_their_cells_once() {
        let brush =
            Brush { engine: EngineKind::Grid, size: 20.0, divide: 2, mark: Mark::Square, flow: 0.5, smoothing: 0.0, ..Default::default() };
        let mut d = Document::new(1, "t", 200, 100, None);
        let mut there_and_back = line([25.0, 50.0], [115.0, 50.0], 1.0);
        there_and_back.extend(line([115.0, 51.0], [25.0, 51.0], 1.0));
        paint_path(&mut d, params(brush), &there_and_back);
        for (x, y, want) in [(20, 40, 0.5), (119, 59, 0.5), (30, 50, 0.5), (19, 50, 0.0), (120, 50, 0.0), (60, 39, 0.0), (60, 60, 0.0)] {
            assert!((cover(&d, x, y) - want).abs() < 0.01, "{x},{y}: {}", cover(&d, x, y));
        }
    }

    #[test]
    fn a_grid_can_take_its_colours_from_the_image() {
        let mut d = Document::new(1, "t", 64, 64, None);
        d.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 8, 64), Rgba::BLACK.to_px());
        let brush =
            Brush { engine: EngineKind::Grid, size: 16.0, mark: Mark::Square, from_image: true, smoothing: 0.0, ..Default::default() };
        paint_path(&mut d, params(brush), &line([4.0, 8.0], [6.0, 8.0], 1.0));
        // Half of the cell was clear: all of it is half clear now.
        let at = |x, y| cover(&d, x, y);
        assert!((at(2, 2) - 0.5).abs() < 0.01 && (at(14, 14) - 0.5).abs() < 0.01, "{}", at(2, 2));
        assert_eq!((at(2, 20), at(20, 2)), (1.0, 0.0));
    }

    #[test]
    fn going_round_something_fills_it_while_it_is_drawn() {
        let brush = Brush { engine: EngineKind::Fill, flow: 1.0, smoothing: 0.0, ..Default::default() };
        let mut d = Document::new(1, "t", 200, 200, None);
        let corners = [[50.0, 50.0], [150.0, 50.0], [150.0, 150.0], [50.0, 150.0]];
        let mut s = Stroke::begin(&mut d, params(brush), RawSample::new(50.0, 50.0, 1.0, 0.0));
        s.add(&mut d, &line(corners[0], corners[1], 1.0));
        s.add(&mut d, &line(corners[1], corners[2], 1.0));
        let seen = |d: &Document, x, y| crate::composite::sample_merged(d.source(), x, y)[3];
        assert_eq!((seen(&d, 130, 70), seen(&d, 70, 130)), (1.0, 0.0));
        s.add(&mut d, &line(corners[2], corners[3], 1.0));
        s.end(&mut d);
        assert_eq!((cover(&d, 70, 130), cover(&d, 100, 100), cover(&d, 40, 100)), (1.0, 1.0, 0.0));
    }

    #[test]
    fn threads_lag_and_curves_cut_corners() {
        let mut corner = line([30.0, 30.0], [150.0, 30.0], 1.0);
        corner.extend(line([150.0, 33.0], [150.0, 150.0], 1.0));
        for name in ["Threads", "Ribbon"] {
            let brush = Brush { smoothing: 0.0, ..presets::by_name(name).unwrap() };
            let mut d = Document::new(1, "t", 200, 200, None);
            paint_path(&mut d, params(brush), &corner);
            let inside: f32 = (110..145).flat_map(|x| (35..70).map(move |y| (x, y))).map(|(x, y)| cover(&d, x, y)).sum();
            assert!(inside > 30.0, "{name} goes round the corner inside it: {inside}");
            let outside: f32 = (30..100).map(|x| cover(&d, x, 100)).sum();
            assert_eq!(outside, 0.0, "{name}");
        }
    }
}
