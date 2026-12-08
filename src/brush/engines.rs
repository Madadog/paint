//! The brush engines.

use super::path::Spacer;
use super::raster::{Combine, Dab, Outline, Profile, dab_mask, deposit, draw_capsule, draw_fibre, draw_swept_nib, for_each_dab_px, raise};
use super::tips::{Tip, library};
use super::{Brush, Engine, PaintCtx, SketchMode, StrokePoint};
use crate::color::{PF_ZERO, Pf, Rgba, Rng, f_to_px, lerp_pf, px_to_f};
use crate::tiles::{IRect, tile_index};
use eframe::egui::{Vec2, vec2};
use std::f32::consts::PI;

fn jitter_color(color: Rgba, brush: &Brush, rng: &mut Rng) -> Rgba {
    if brush.jitter_hue <= 0.0 && brush.jitter_sat <= 0.0 && brush.jitter_val <= 0.0 {
        return color;
    }
    let [h, s, v] = color.to_hsv();
    let mut out = Rgba::from_hsv([
        h + rng.signed() * brush.jitter_hue * 0.5,
        (s + rng.signed() * brush.jitter_sat).clamp(0.0, 1.0),
        (v + rng.signed() * brush.jitter_val).clamp(0.0, 1.0),
    ]);
    out.a = color.a;
    out
}

/// How much pigment the paper takes at a given tooth height: light pressure
/// only catches the peaks, heavy pressure fills the valleys.
#[inline]
fn grain_gate(height: f32, depth: f32, pressure: f32) -> f32 {
    let threshold = 0.15 + 0.75 * (1.0 - pressure);
    let t = ((height - (threshold - 0.25)) / 0.5).clamp(0.0, 1.0);
    1.0 - depth * (1.0 - t * t * (3.0 - 2.0 * t))
}

/// Keep `old`'s alpha on a freshly computed pixel (for alpha-locked layers).
#[inline]
fn lock_alpha(new: Pf, old: Pf) -> Pf {
    if old[3] <= 0.0 || new[3] <= 1e-6 {
        return old;
    }
    let k = old[3] / new[3];
    [new[0] * k, new[1] * k, new[2] * k, old[3]]
}

fn rotate(v: Vec2, angle: f32) -> Vec2 {
    let (s, c) = angle.sin_cos();
    vec2(v.x * c - v.y * s, v.x * s + v.y * c)
}

// ---------------------------------------------------------------- stamp

/// Stamps the brush tip at regular intervals along the stroke.
#[derive(Default)]
pub struct StampEngine {
    spacer: Spacer,
    pts: Vec<StrokePoint>,
}

fn stamp_dab(cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
    let mut radius = brush.radius_at(p);
    if brush.jitter_size > 0.0 {
        radius *= 1.0 - brush.jitter_size * cx.rng.f32();
    }
    let mut pos = p.pos;
    if brush.scatter > 0.0 {
        let [x, y] = cx.rng.in_disc();
        pos += vec2(x, y) * brush.scatter * brush.size;
    }
    let mut angle = brush.angle_at(p);
    if brush.jitter_angle > 0.0 {
        angle += cx.rng.signed() * brush.jitter_angle * PI;
    }
    let mut flow = brush.flow_at(p);
    if brush.jitter_flow > 0.0 {
        flow *= 1.0 - brush.jitter_flow * cx.rng.f32();
    }
    if flow <= 0.0 || radius < 0.05 {
        return;
    }
    let color = jitter_color(cx.color, brush, cx.rng).premul(1.0);
    let dab = Dab {
        cx: pos.x,
        cy: pos.y,
        radius,
        hardness: brush.hardness,
        roundness: brush.roundness_at(p),
        angle,
        outline: if brush.tip == Tip::Square { Outline::Square } else { Outline::Round },
        profile: Profile::Smooth,
        tip: brush.tip.mask(),
    };
    let (depth, scale, pressure) = (brush.grain, brush.grain_scale.max(0.1), p.pressure);
    let dirty = if depth > 0.0 {
        let grain = &library().grain;
        for_each_dab_px(cx.buf, cx.clip, &dab, |px, m, x, y| {
            let gate = grain_gate(grain.sample(x as f32, y as f32, scale), depth, pressure);
            deposit(px, color, m * flow * gate);
        })
    } else {
        for_each_dab_px(cx.buf, cx.clip, &dab, |px, m, _, _| deposit(px, color, m * flow))
    };
    cx.dirty.add(dirty);
}

impl Engine for StampEngine {
    fn begin(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        stamp_dab(cx, brush, p);
        self.spacer = Spacer::new(brush.step_for(brush.radius_at(p)));
    }

    fn segment(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, a: &StrokePoint, b: &StrokePoint) {
        self.pts.clear();
        self.spacer.walk(a, b, |p| brush.step_for(brush.radius_at(p)), &mut self.pts);
        for p in &self.pts {
            stamp_dab(cx, brush, p);
        }
    }
}

// ------------------------------------------------------------- airbrush

/// Deposits at a rate per second rather than per distance, so paint builds
/// up where the pen dwells and thins out where it moves quickly.
#[derive(Default)]
pub struct AirbrushEngine {
    spacer: Spacer,
    pts: Vec<StrokePoint>,
    last_time: f32,
}

fn airbrush_puff(cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint, amount: f32) {
    let alpha = brush.flow_at(p) * amount.min(1.0);
    if alpha <= 0.0 {
        return;
    }
    let color = jitter_color(cx.color, brush, cx.rng).premul(1.0);
    let dab = Dab {
        roundness: brush.roundness_at(p),
        angle: brush.angle_at(p),
        profile: Profile::Gaussian,
        ..Dab::round(p.pos.x, p.pos.y, brush.radius_at(p), 0.0)
    };
    let dirty = for_each_dab_px(cx.buf, cx.clip, &dab, |px, m, _, _| deposit(px, color, m * alpha));
    cx.dirty.add(dirty);
}

impl AirbrushEngine {
    fn step(brush: &Brush, p: &StrokePoint) -> f32 {
        (brush.radius_at(p) * 0.15).max(0.75)
    }
}

impl Engine for AirbrushEngine {
    fn begin(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        // A quick tap still leaves a faint puff.
        airbrush_puff(cx, brush, p, brush.rate / 60.0);
        self.spacer = Spacer::new(Self::step(brush, p));
        self.last_time = p.time;
    }

    fn segment(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, a: &StrokePoint, b: &StrokePoint) {
        self.pts.clear();
        self.spacer.walk(a, b, |p| Self::step(brush, p), &mut self.pts);
        for p in &self.pts {
            // Never less than the time a fast stroke would take to get here,
            // so replayed or instantaneous segments still deposit something.
            let dt = (p.time - self.last_time).max(Self::step(brush, p) / 4000.0);
            self.last_time = self.last_time.max(p.time);
            airbrush_puff(cx, brush, p, brush.rate * dt);
        }
    }

    fn tick(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint, time: f32) {
        let dt = time - self.last_time;
        if dt > 0.0 {
            self.last_time = time;
            airbrush_puff(cx, brush, p, brush.rate * dt.min(0.1));
        }
    }
}

// ------------------------------------------------------------------ ink

/// A continuous variable-width line. Pieces are combined by maximum, so the
/// stroke has uniform opacity no matter how it overlaps itself.
pub struct InkEngine;

impl Engine for InkEngine {
    fn begin(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        let r = brush.radius_at(p);
        let color = cx.color.premul(1.0);
        let d = draw_capsule(cx.buf, cx.clip, p.pos, r, p.pos, r, color, brush.flow_at(p), Combine::Max);
        cx.dirty.add(d);
    }

    fn segment(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, a: &StrokePoint, b: &StrokePoint) {
        let color = cx.color.premul(1.0);
        let d = draw_capsule(cx.buf, cx.clip, a.pos, brush.radius_at(a), b.pos, brush.radius_at(b), color, brush.flow_at(b), Combine::Max);
        cx.dirty.add(d);
    }
}

// ---------------------------------------------------------- calligraphy

/// Sweeps a flat nib along the stroke; line weight follows direction.
#[derive(Default)]
pub struct CalligraphyEngine {
    prev: Option<(Vec2, Vec2)>,
}

impl CalligraphyEngine {
    /// The nib's two ends and its edge radius at a path point.
    fn nib(brush: &Brush, p: &StrokePoint) -> (Vec2, Vec2, f32) {
        let half = brush.radius_at(p);
        let round = (half * brush.roundness_at(p)).clamp(0.5, half.max(0.5));
        let extent = (half - round).max(0.0);
        let dir = Vec2::angled(brush.angle_at(p));
        (p.pos - dir * extent, p.pos + dir * extent, round)
    }
}

impl Engine for CalligraphyEngine {
    fn begin(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        let (a0, a1, round) = Self::nib(brush, p);
        let d = draw_swept_nib(cx.buf, cx.clip, a0, a1, a0, a1, round, cx.color.premul(1.0), brush.flow_at(p));
        cx.dirty.add(d);
        self.prev = Some((a0, a1));
    }

    fn segment(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, _a: &StrokePoint, b: &StrokePoint) {
        let (b0, b1, round) = Self::nib(brush, b);
        let (a0, a1) = self.prev.unwrap_or((b0, b1));
        let d = draw_swept_nib(cx.buf, cx.clip, a0, a1, b0, b1, round, cx.color.premul(1.0), brush.flow_at(b));
        cx.dirty.add(d);
        self.prev = Some((b0, b1));
    }
}

// -------------------------------------------------------------- bristle

struct Hair {
    /// Position within the unit disc of the brush footprint.
    offset: Vec2,
    color: Pf,
    alpha: f32,
    /// Pressure needed before this hair touches the canvas.
    threshold: f32,
    half_width: f32,
    last: Vec2,
}

/// Simulates a brush as individual hairs, each drawing its own streak.
#[derive(Default)]
pub struct BristleEngine {
    hairs: Vec<Hair>,
}

impl BristleEngine {
    fn place(brush: &Brush, p: &StrokePoint, offset: Vec2) -> Vec2 {
        let r = brush.radius_at(p);
        p.pos + rotate(vec2(offset.x * r, offset.y * r * brush.roundness_at(p)), brush.angle_at(p))
    }
}

impl Engine for BristleEngine {
    fn begin(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        let count = brush.bristles.clamp(1, 400) as usize;
        let [h, s, v] = cx.color.to_hsv();
        // Hairs always differ a little in load and shade; the jitter
        // settings add to that.
        let val_spread = brush.jitter_val.max(0.05);
        self.hairs = (0..count)
            .map(|_| {
                let [x, y] = cx.rng.in_disc();
                let offset = vec2(x, y);
                let mut c = Rgba::from_hsv([
                    h + cx.rng.signed() * brush.jitter_hue * 0.5,
                    (s + cx.rng.signed() * brush.jitter_sat).clamp(0.0, 1.0),
                    (v + cx.rng.signed() * val_spread).clamp(0.0, 1.0),
                ]);
                c.a = cx.color.a;
                Hair {
                    offset,
                    color: c.premul(1.0),
                    alpha: 0.45 + 0.55 * cx.rng.f32(),
                    threshold: cx.rng.f32() * 0.65,
                    half_width: (brush.fibre_width * (0.6 + 0.8 * cx.rng.f32()) * 0.5).max(0.2),
                    last: Self::place(brush, p, offset),
                }
            })
            .collect();
        // Touching down leaves a mark of each engaged hair.
        let flow = brush.flow_at(p);
        for hair in &self.hairs {
            if p.pressure >= hair.threshold {
                let d = draw_capsule(
                    cx.buf,
                    cx.clip,
                    hair.last,
                    hair.half_width,
                    hair.last,
                    hair.half_width,
                    hair.color,
                    hair.alpha * flow,
                    Combine::Over,
                );
                cx.dirty.add(d);
            }
        }
    }

    fn segment(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, _a: &StrokePoint, b: &StrokePoint) {
        let flow = brush.flow_at(b);
        for hair in &mut self.hairs {
            let next = Self::place(brush, b, hair.offset);
            if b.pressure >= hair.threshold {
                let d = draw_fibre(cx.buf, cx.clip, hair.last, next, hair.half_width, hair.color, hair.alpha * flow, Combine::Over);
                cx.dirty.add(d);
            }
            hair.last = next;
        }
    }
}

// ---------------------------------------------------------------- spray

/// Throws particles into the brush area.
#[derive(Default)]
pub struct SprayEngine {
    spacer: Spacer,
    pts: Vec<StrokePoint>,
    last_time: f32,
}

fn spray_burst(cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint, count: f32) {
    let whole = count.floor();
    let n = whole as usize + usize::from(cx.rng.f32() < count - whole);
    let radius = brush.radius_at(p);
    let flow = brush.flow_at(p);
    for _ in 0..n {
        let [x, y] = cx.rng.in_disc();
        let pos = p.pos + vec2(x, y) * radius;
        let pr = (brush.particle_size * brush.size * 0.5 * (0.35 + 0.65 * cx.rng.f32())).max(0.3);
        let alpha = flow * (0.4 + 0.6 * cx.rng.f32());
        let color = jitter_color(cx.color, brush, cx.rng).premul(1.0);
        let dab = Dab::round(pos.x, pos.y, pr, brush.hardness);
        let d = for_each_dab_px(cx.buf, cx.clip, &dab, |px, m, _, _| deposit(px, color, m * alpha));
        cx.dirty.add(d);
    }
}

impl Engine for SprayEngine {
    fn begin(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        spray_burst(cx, brush, p, brush.density);
        self.spacer = Spacer::new(brush.step_for(brush.radius_at(p)));
        self.last_time = p.time;
    }

    fn segment(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, a: &StrokePoint, b: &StrokePoint) {
        self.pts.clear();
        self.spacer.walk(a, b, |p| brush.step_for(brush.radius_at(p)), &mut self.pts);
        for p in &self.pts {
            spray_burst(cx, brush, p, brush.density);
            self.last_time = self.last_time.max(p.time);
        }
    }

    fn tick(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint, time: f32) {
        let dt = time - self.last_time;
        if dt > 0.0 {
            self.last_time = time;
            spray_burst(cx, brush, p, brush.density * brush.rate * dt.min(0.1));
        }
    }
}

// --------------------------------------------------------------- sketch

/// Draws the stroke and, from each new point, extra lines to nearby earlier
/// points — the "harmony" family of procedural sketch brushes.
#[derive(Default)]
pub struct SketchEngine {
    spacer: Spacer,
    pts: Vec<StrokePoint>,
    history: Vec<Vec2>,
    prev: Vec2,
}

const SKETCH_MEMORY: usize = 1500;

impl SketchEngine {
    fn step(brush: &Brush) -> f32 {
        (brush.size * brush.spacing).max(2.0)
    }

    fn connect(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        let color = cx.color.premul(1.0);
        let flow = brush.flow_at(p);
        let w = (brush.fibre_width * 0.5 * brush.size_factor(p)).max(0.2);
        let line = |cx: &mut PaintCtx<'_>, a: Vec2, b: Vec2, alpha: f32| {
            let d = draw_capsule(cx.buf, cx.clip, a, w, b, w, color, alpha, Combine::Over);
            cx.dirty.add(d);
        };
        line(cx, self.prev, p.pos, flow);

        let reach2 = brush.size * brush.size;
        let chance = (brush.density / 100.0).clamp(0.0, 1.0);
        let start = self.history.len().saturating_sub(SKETCH_MEMORY);
        for &e in &self.history[start..] {
            let d = e - p.pos;
            let d2 = d.length_sq();
            if d2 >= reach2 || d2 < 1.0 {
                continue;
            }
            match brush.sketch {
                SketchMode::Sketchy => {
                    if cx.rng.f32() < chance {
                        line(cx, p.pos + d * 0.3, e - d * 0.3, flow * 0.35);
                    }
                }
                SketchMode::Shaded => {
                    if cx.rng.f32() < chance {
                        line(cx, p.pos, e, flow * 0.3 * (1.0 - d2 / reach2));
                    }
                }
                SketchMode::Web => {
                    if cx.rng.f32() < chance * 0.25 {
                        line(cx, p.pos, e, flow * 0.35);
                    }
                }
                SketchMode::Fur => {
                    if cx.rng.f32() < chance {
                        line(cx, p.pos + d * 0.5, p.pos - d * 0.5, flow * 0.3);
                    }
                }
            }
        }
        self.history.push(p.pos);
        self.prev = p.pos;
    }
}

impl Engine for SketchEngine {
    fn begin(&mut self, _cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        self.history.clear();
        self.history.push(p.pos);
        self.prev = p.pos;
        self.spacer = Spacer::new(Self::step(brush));
    }

    fn segment(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, a: &StrokePoint, b: &StrokePoint) {
        let mut pts = std::mem::take(&mut self.pts);
        pts.clear();
        self.spacer.walk(a, b, |_| Self::step(brush), &mut pts);
        for p in &pts {
            self.connect(cx, brush, p);
        }
        self.pts = pts;
    }

    fn end(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        // Join up to the exact end of the stroke.
        if (p.pos - self.prev).length() > 0.5 {
            self.connect(cx, brush, p);
        }
    }
}

// ---------------------------------------------------------------- pixel

/// Hard-edged pixels along a Bresenham line.
#[derive(Default)]
pub struct PixelEngine {
    last: Option<(i32, i32)>,
}

fn pixel_plot(cx: &mut PaintCtx<'_>, brush: &Brush, x: i32, y: i32, p: &StrokePoint) {
    let size = ((brush.size * brush.size_factor(p)).round() as i32).max(1);
    let (x0, y0) = (x - size / 2, y - size / 2);
    let rect = IRect::new(x0, y0, x0 + size, y0 + size).intersect(cx.clip);
    if rect.is_empty() {
        return;
    }
    let color = cx.color.premul(1.0);
    let round = brush.tip != Tip::Square && size >= 3;
    let (c, r2) = ((size as f32 - 1.0) * 0.5, (size as f32 * 0.5).powi(2));
    cx.buf.for_each_tile_mut(rect, |tile, r| {
        for py in r.y0..r.y1 {
            for px in r.x0..r.x1 {
                if round {
                    let (dx, dy) = ((px - x0) as f32 - c, (py - y0) as f32 - c);
                    if dx * dx + dy * dy > r2 {
                        continue;
                    }
                }
                raise(&mut tile[tile_index(px, py)], color, 1.0);
            }
        }
    });
    cx.dirty.add(rect);
}

impl Engine for PixelEngine {
    fn begin(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        let cell = (p.pos.x.floor() as i32, p.pos.y.floor() as i32);
        pixel_plot(cx, brush, cell.0, cell.1, p);
        self.last = Some(cell);
    }

    fn segment(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, _a: &StrokePoint, b: &StrokePoint) {
        let target = (b.pos.x.floor() as i32, b.pos.y.floor() as i32);
        let Some((mut x, mut y)) = self.last else { return };
        if (x, y) == target {
            return;
        }
        let (dx, dy) = ((target.0 - x).abs(), -(target.1 - y).abs());
        let (sx, sy) = (if x < target.0 { 1 } else { -1 }, if y < target.1 { 1 } else { -1 });
        let mut err = dx + dy;
        while (x, y) != target {
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x += sx;
            }
            if e2 <= dx {
                err += dx;
                y += sy;
            }
            pixel_plot(cx, brush, x, y, b);
        }
        self.last = Some(target);
    }
}

// --------------------------------------------------------------- smudge

/// Carries a patch of paint along and blends it back into the layer, the way
/// a finger drags wet pigment.
#[derive(Default)]
pub struct SmudgeEngine {
    spacer: Spacer,
    pts: Vec<StrokePoint>,
    carried: Vec<Pf>,
    cur: Vec<Pf>,
    mask: Vec<f32>,
    loaded: bool,
}

impl SmudgeEngine {
    fn step(brush: &Brush) -> f32 {
        (brush.size * brush.spacing.min(0.2)).max(1.0)
    }

    fn dab(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        // The patch has a fixed size and sits on whole pixels so that carried
        // paint lines up with the canvas from one dab to the next.
        let reach = (brush.size * 0.5).ceil() as i32 + 1;
        let (cxi, cyi) = (p.pos.x.round() as i32, p.pos.y.round() as i32);
        let rect = IRect::new(cxi - reach, cyi - reach, cxi + reach + 1, cyi + reach + 1);
        cx.layer.read_rect(rect, &mut self.cur);
        if !self.loaded {
            self.carried.clone_from(&self.cur);
            self.loaded = true;
            return;
        }
        let shape = Dab {
            roundness: brush.roundness_at(p),
            angle: brush.angle_at(p),
            ..Dab::round(p.pos.x, p.pos.y, brush.radius_at(p), brush.hardness)
        };
        dab_mask(&shape, rect, &mut self.mask);
        let strength = (brush.strength * (1.0 - brush.flow_pressure * (1.0 - p.pressure))).clamp(0.0, 1.0);
        for ((cur, carried), m) in self.cur.iter_mut().zip(&self.carried).zip(&self.mask) {
            let t = m * strength;
            if t > 0.0 {
                let mixed = lerp_pf(*cur, *carried, t);
                *cur = if cx.alpha_lock { lock_alpha(mixed, *cur) } else { mixed };
            }
        }
        // What is now on the canvas is what the brush carries onward.
        self.carried.clone_from(&self.cur);
        cx.layer.write_rect(rect, &self.cur, cx.clip);
        cx.dirty.add(rect.intersect(cx.clip));
    }
}

impl Engine for SmudgeEngine {
    fn begin(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        self.loaded = false;
        self.dab(cx, brush, p);
        self.spacer = Spacer::new(Self::step(brush));
    }

    fn segment(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, a: &StrokePoint, b: &StrokePoint) {
        let mut pts = std::mem::take(&mut self.pts);
        pts.clear();
        self.spacer.walk(a, b, |_| Self::step(brush), &mut pts);
        for p in &pts {
            self.dab(cx, brush, p);
        }
        self.pts = pts;
    }
}

// ---------------------------------------------------------------- mixer

/// A loaded wet brush: it keeps picking up the colour beneath it and paints
/// with a mixture of that and its own colour.
#[derive(Default)]
pub struct MixerEngine {
    spacer: Spacer,
    pts: Vec<StrokePoint>,
    carried: Pf,
    loaded: bool,
    cur: Vec<Pf>,
    mask: Vec<f32>,
}

impl MixerEngine {
    fn dab(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        let radius = brush.radius_at(p);
        let shape = Dab {
            roundness: brush.roundness_at(p),
            angle: brush.angle_at(p),
            outline: if brush.tip == Tip::Square { Outline::Square } else { Outline::Round },
            tip: brush.tip.mask(),
            ..Dab::round(p.pos.x, p.pos.y, radius, brush.hardness)
        };
        let rect = shape.bounds();
        cx.layer.read_rect(rect, &mut self.cur);
        dab_mask(&shape, rect, &mut self.mask);

        // Mask-weighted average of what is under the brush.
        let (mut sum, mut weight) = (PF_ZERO, 0.0f32);
        for (c, m) in self.cur.iter().zip(&self.mask) {
            if *m > 0.0 {
                for k in 0..4 {
                    sum[k] += c[k] * m;
                }
                weight += m;
            }
        }
        if weight <= 0.0 {
            return;
        }
        let under = sum.map(|v| v / weight);
        if self.loaded {
            self.carried = lerp_pf(self.carried, under, (brush.pickup * 0.5).clamp(0.0, 1.0));
        } else {
            self.carried = under;
            self.loaded = true;
        }
        let paint = lerp_pf(cx.color.premul(1.0), self.carried, brush.wetness.clamp(0.0, 1.0));
        let flow = brush.flow_at(p);
        for (cur, m) in self.cur.iter_mut().zip(&self.mask) {
            let t = m * flow;
            if t > 0.0 {
                let mixed = lerp_pf(*cur, paint, t);
                *cur = if cx.alpha_lock { lock_alpha(mixed, *cur) } else { mixed };
            }
        }
        cx.layer.write_rect(rect, &self.cur, cx.clip);
        cx.dirty.add(rect.intersect(cx.clip));
    }
}

impl Engine for MixerEngine {
    fn begin(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        self.loaded = false;
        self.dab(cx, brush, p);
        self.spacer = Spacer::new(brush.step_for(brush.radius_at(p)));
    }

    fn segment(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, a: &StrokePoint, b: &StrokePoint) {
        let mut pts = std::mem::take(&mut self.pts);
        pts.clear();
        self.spacer.walk(a, b, |p| brush.step_for(brush.radius_at(p)), &mut pts);
        for p in &pts {
            self.dab(cx, brush, p);
        }
        self.pts = pts;
    }
}

// ----------------------------------------------------------------- blur

/// Blends the layer towards a box-blurred copy of itself under the brush.
#[derive(Default)]
pub struct BlurEngine {
    spacer: Spacer,
    pts: Vec<StrokePoint>,
    cur: Vec<Pf>,
    tmp: Vec<Pf>,
    blurred: Vec<Pf>,
    mask: Vec<f32>,
}

/// One separable box-blur pass of radius `k` over a `w`×`h` buffer.
fn box_blur(src: &[Pf], tmp: &mut Vec<Pf>, dst: &mut Vec<Pf>, w: usize, h: usize, k: usize) {
    tmp.clear();
    tmp.resize(w * h, PF_ZERO);
    dst.clear();
    dst.resize(w * h, PF_ZERO);
    let norm = 1.0 / (2 * k + 1) as f32;
    // Edges are extended by clamping, which keeps flat colour flat.
    let pass = |input: &[Pf], output: &mut [Pf], len: usize, lines: usize, stride: usize, line_stride: usize| {
        for line in 0..lines {
            let base = line * line_stride;
            let at = |i: isize| input[base + (i.clamp(0, len as isize - 1) as usize) * stride];
            let mut acc = PF_ZERO;
            for i in -(k as isize)..=(k as isize) {
                let p = at(i);
                for c in 0..4 {
                    acc[c] += p[c];
                }
            }
            for i in 0..len {
                output[base + i * stride] = acc.map(|v| v * norm);
                let (add, sub) = (at(i as isize + k as isize + 1), at(i as isize - k as isize));
                for c in 0..4 {
                    acc[c] += add[c] - sub[c];
                }
            }
        }
    };
    pass(src, tmp, w, h, 1, w);
    pass(tmp, dst, h, w, w, 1);
}

impl BlurEngine {
    fn dab(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        let radius = brush.radius_at(p);
        let k = ((radius * 0.25).round() as i32).clamp(1, 16);
        let shape = Dab::round(p.pos.x, p.pos.y, radius, brush.hardness.min(0.6));
        let rect = shape.bounds();
        let padded = rect.expand(k);
        cx.layer.read_rect(padded, &mut self.cur);
        let (w, h) = (padded.width() as usize, padded.height() as usize);
        box_blur(&self.cur, &mut self.tmp, &mut self.blurred, w, h, k as usize);
        dab_mask(&shape, padded, &mut self.mask);
        let strength = (brush.strength * (1.0 - brush.flow_pressure * (1.0 - p.pressure))).clamp(0.0, 1.0);
        for ((cur, blurred), m) in self.cur.iter_mut().zip(&self.blurred).zip(&self.mask) {
            let t = m * strength;
            if t > 0.0 {
                let mixed = lerp_pf(*cur, *blurred, t);
                *cur = if cx.alpha_lock { lock_alpha(mixed, *cur) } else { mixed };
            }
        }
        cx.layer.write_rect(padded, &self.cur, rect.intersect(cx.clip));
        cx.dirty.add(rect.intersect(cx.clip));
    }

    fn step(brush: &Brush, p: &StrokePoint) -> f32 {
        (brush.radius_at(p) * 0.5).max(1.0)
    }
}

impl Engine for BlurEngine {
    fn begin(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        self.dab(cx, brush, p);
        self.spacer = Spacer::new(Self::step(brush, p));
    }

    fn segment(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, a: &StrokePoint, b: &StrokePoint) {
        let mut pts = std::mem::take(&mut self.pts);
        pts.clear();
        self.spacer.walk(a, b, |p| Self::step(brush, p), &mut pts);
        for p in &pts {
            self.dab(cx, brush, p);
        }
        self.pts = pts;
    }
}

// ---------------------------------------------------------------- clone

/// Paints with pixels taken from the layer at a fixed offset, sampled from
/// the layer as it was before the stroke so the copy never feeds on itself.
#[derive(Default)]
pub struct CloneEngine {
    spacer: Spacer,
    pts: Vec<StrokePoint>,
}

fn clone_dab(cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
    let flow = brush.flow_at(p);
    if flow <= 0.0 {
        return;
    }
    let dab = Dab {
        roundness: brush.roundness_at(p),
        angle: brush.angle_at(p),
        ..Dab::round(p.pos.x, p.pos.y, brush.radius_at(p), brush.hardness)
    };
    let [ox, oy] = cx.clone_offset;
    let source = cx.snapshot;
    let d = for_each_dab_px(cx.buf, cx.clip, &dab, |px, m, x, y| {
        let src = source.get_f(x + ox, y + oy);
        *px = f_to_px(lerp_pf(px_to_f(*px), src, m * flow));
    });
    cx.dirty.add(d);
}

impl Engine for CloneEngine {
    fn begin(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        clone_dab(cx, brush, p);
        self.spacer = Spacer::new(brush.step_for(brush.radius_at(p)));
    }

    fn segment(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, a: &StrokePoint, b: &StrokePoint) {
        self.pts.clear();
        self.spacer.walk(a, b, |p| brush.step_for(brush.radius_at(p)), &mut self.pts);
        for p in &self.pts {
            clone_dab(cx, brush, p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_blur_preserves_flat_colour_and_total() {
        let (w, h) = (20, 12);
        let flat = vec![[0.25, 0.5, 0.75, 1.0]; w * h];
        let (mut tmp, mut out) = (Vec::new(), Vec::new());
        box_blur(&flat, &mut tmp, &mut out, w, h, 3);
        assert!(out.iter().all(|p| (p[0] - 0.25).abs() < 1e-5 && (p[3] - 1.0).abs() < 1e-5));

        // A single bright pixel in the middle spreads into a (2k+1)² box.
        let mut spot = vec![PF_ZERO; w * h];
        spot[6 * w + 10] = [1.0; 4];
        box_blur(&spot, &mut tmp, &mut out, w, h, 2);
        let total: f32 = out.iter().map(|p| p[3]).sum();
        assert!((total - 1.0).abs() < 1e-4, "{total}");
        assert!((out[6 * w + 10][3] - 1.0 / 25.0).abs() < 1e-5);
        assert!((out[4 * w + 8][3] - 1.0 / 25.0).abs() < 1e-5);
        assert_eq!(out[3 * w + 10][3], 0.0);
    }

    #[test]
    fn grain_gate_opens_with_pressure() {
        // On a mid-height bit of paper, more pressure deposits more.
        let light = grain_gate(0.5, 1.0, 0.1);
        let heavy = grain_gate(0.5, 1.0, 1.0);
        assert!(light < 0.2 && heavy > 0.9, "{light} {heavy}");
        // Zero depth disables it.
        assert_eq!(grain_gate(0.0, 0.0, 0.0), 1.0);
    }

    #[test]
    fn lock_alpha_restores_coverage() {
        let old = [0.2, 0.2, 0.2, 0.4];
        let out = lock_alpha([0.3, 0.0, 0.0, 0.6], old);
        assert!((out[3] - 0.4).abs() < 1e-6 && (out[0] - 0.2).abs() < 1e-6);
        assert_eq!(lock_alpha([0.5, 0.5, 0.5, 0.5], PF_ZERO), PF_ZERO);
    }
}
