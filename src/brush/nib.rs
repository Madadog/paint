//! Pen and ink, worked out from the springs of the nib and the way of the ink.
//!
//! A pointed nib is two tines side by side. Each is a strip held at one end,
//! so they go apart by as much as they are pressed: that they do when the pen
//! is pulled along the slit, and less when it is pushed. The line is as wide as
//! the two are apart across the way they go. Between them the ink spans a
//! bridge, fed through the slit, which lets through only so much in a second.
//! Drawn slowly the line gets all the ink it can hold and dries dark; drawn
//! fast and wide it gets less, and when the film is too thin to hold the
//! bridge breaks, and each tine draws a line of its own.
//!
//! In the paper the ink creeps along the fibres, the further the more of it
//! there is, and under a pen that rests the blot grows with the root of the
//! time, as Washburn found for all that is soaked up.

use super::raster::raise;
use super::sheet::Ground;
use super::{Brush, Engine, PaintCtx, StrokePoint};
use crate::tiles::{IRect, TILE};
use eframe::egui::{Vec2, vec2};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Cut {
    #[default]
    Pointed,
    Broad,
    Ball,
}

impl Cut {
    pub const ALL: [Cut; 3] = [Cut::Pointed, Cut::Broad, Cut::Ball];

    pub fn name(self) -> &'static str {
        match self {
            Cut::Pointed => "Pointed, flexible",
            Cut::Broad => "Broad edge",
            Cut::Ball => "Round point",
        }
    }
}

/// The settings of a nib and its ink.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Nib {
    pub cut: Cut,
    /// How wide the finest line is, as a share of the widest.
    pub fine: f32,
    /// How much force it takes before the tines part, as a share of all.
    pub stiff: f32,
    /// How much ink the slit lets through, in mm³ a second.
    pub feed: f32,
    /// How much ink it holds, in mm³. None: it never runs out.
    pub holds: f32,
    /// How dark the ink is where it lies thick.
    pub dark: f32,
    /// How much the paper soaks up.
    pub soaks: f32,
}

impl Default for Nib {
    fn default() -> Self {
        Self { cut: Cut::Pointed, fine: 0.1, stiff: 0.12, feed: 1.6, holds: 0.0, dark: 0.7, soaks: 0.06 }
    }
}

impl Nib {
    /// Whether it is what a brush has if nothing else is said.
    pub fn is_usual(&self) -> bool {
        *self == Self::default()
    }
}

/// The thickest film that the line holds, in mm.
const FILM: f32 = 0.014;
/// How thick it has to be for a bridge over each mm between the tines.
const BRIDGE: f32 = 0.005;
/// How far ink creeps into paper that soaks up all it can, in mm.
const CREEP: f32 = 0.45;
/// How fast a blot grows, in mm for the root of a second.
const BLOT: f32 = 0.5;
const FAR: f32 = 1e6;

/// Where the ink has got to.
struct Tile {
    /// How far a pixel is beyond where the nib has been, in pixels.
    beyond: Vec<f32>,
    /// How thick the ink is there, in mm.
    film: Vec<f32>,
    fresh: bool,
}

/// How the nib stands at a moment.
#[derive(Clone, Copy, Default)]
struct Stand {
    /// Where the two tines are.
    tines: [Vec2; 2],
    /// Half as wide as each of them is.
    half: f32,
    film: f32,
    bridged: bool,
}

#[derive(Default)]
pub struct NibEngine {
    tiles: HashMap<(i32, i32), Tile>,
    last: Option<Stand>,
    /// How fast it goes, in mm a second, evened out.
    speed: f32,
    /// How much ink is gone, in mm³.
    gone: f32,
    /// Since when it has been at rest.
    rests: f32,
    /// How far apart the tines are, evened out as they spring.
    apart: f32,
}

impl NibEngine {
    /// How the nib stands at `p`, going `way`.
    fn stand(&mut self, brush: &Brush, p: &StrokePoint, way: Vec2, mm: f32) -> Stand {
        let nib = &brush.nib;
        let wide = brush.radius_at(p) * 2.0;
        let fine = (wide * nib.fine.clamp(0.01, 1.0)).max(0.6);
        // The slit points to where the top of the pen leans.
        let slit = if p.tilt.length() > 0.1 && nib.cut == Cut::Pointed { p.tilt.normalized() } else { Vec2::angled(brush.angle_at(p)) };
        let across = vec2(-slit.y, slit.x);
        let force = ((p.pressure - nib.stiff) / (1.0 - nib.stiff).max(0.05)).clamp(0.0, 1.0);
        let wanted = match nib.cut {
            // Pulled towards the hand they part, pushed they close.
            Cut::Pointed => (wide - fine) * force * (0.55 + 0.45 * way.dot(slit)).clamp(0.1, 1.0),
            Cut::Broad => wide - fine,
            Cut::Ball => 0.0,
        };
        self.apart += (wanted - self.apart) * 0.5;
        let apart = self.apart;
        let half = if nib.cut == Cut::Ball { wide * (0.4 + 0.1 * p.pressure) } else { fine * 0.5 };
        // So much is asked for in a second, and so much comes.
        let line = (apart * way.dot(slit).abs().max(0.15) + half * 2.0) * mm;
        let left = if nib.holds > 0.0 { ((nib.holds - self.gone) / (nib.holds * 0.2)).clamp(0.0, 1.0) } else { 1.0 };
        let comes = nib.feed * left * brush.flow_at(p) * (0.6 + 0.4 * force);
        let film = (comes / (line * self.speed.max(1.0))).min(FILM);
        let gap = (apart * mm - 0.05).max(0.0);
        Stand {
            tines: [p.pos - across * apart * 0.5, p.pos + across * apart * 0.5],
            half,
            film,
            bridged: nib.cut == Cut::Broad || film > BRIDGE * gap,
        }
    }

    /// Ink on all that is not further than `half` from a shape, of which
    /// `away` tells the distance.
    fn lay(&mut self, clip: IRect, around: [Vec2; 4], half: f32, film: f32, brush: &Brush, away: impl Fn(Vec2) -> f32) {
        if film < 2e-4 {
            return;
        }
        let most = half + CREEP * brush.nib.soaks * 2.0 / Ground::of(brush).mm + 1.5;
        let (mut low, mut high) = (around[0], around[0]);
        for p in around {
            (low, high) = (low.min(p), high.max(p));
        }
        let rect = IRect::covering(low.x - most, low.y - most, high.x + most, high.y + most).intersect(clip);
        for (x, y) in (rect.y0..rect.y1).flat_map(|y| (rect.x0..rect.x1).map(move |x| (x, y))) {
            let beyond = away(vec2(x as f32 + 0.5, y as f32 + 0.5)) - half;
            if beyond > most - half {
                continue;
            }
            let tile = self.tiles.entry((x.div_euclid(TILE), y.div_euclid(TILE))).or_insert_with(|| {
                let area = (TILE * TILE) as usize;
                Tile { beyond: vec![FAR; area], film: vec![0.0; area], fresh: true }
            });
            tile.fresh = true;
            let i = (y.rem_euclid(TILE) * TILE + x.rem_euclid(TILE)) as usize;
            tile.beyond[i] = tile.beyond[i].min(beyond);
            tile.film[i] = tile.film[i].max(film);
        }
    }

    fn go(&mut self, cx: &PaintCtx<'_>, brush: &Brush, p: &StrokePoint, way: Vec2, long: f32) {
        let mm = Ground::of(brush).mm;
        let now = self.stand(brush, p, way, mm);
        let before = self.last.unwrap_or(now);
        let film = (now.film + before.film) * 0.5;
        let half = (now.half + before.half) * 0.5;
        let corners = [before.tines[0], before.tines[1], now.tines[1], now.tines[0]];
        if now.bridged && before.bridged {
            self.lay(cx.clip, corners, half, film, brush, |at| to_quad(at, corners));
        } else {
            for i in 0..2 {
                let (a, b) = (before.tines[i], now.tines[i]);
                self.lay(cx.clip, [a, b, a, b], half, film.max(0.002), brush, |at| to_line(at, a, b));
            }
        }
        let wide = if now.bridged { (now.tines[1] - now.tines[0]).length() } else { now.half * 2.0 } + now.half * 2.0;
        self.gone += film * wide * mm * long * mm;
        self.last = Some(now);
    }

    /// The pen has been where it is for so long.
    fn blot(&mut self, cx: &PaintCtx<'_>, brush: &Brush, p: &StrokePoint, time: f32) {
        let Some(s) = self.last else { return };
        let mm = Ground::of(brush).mm;
        let nib = &brush.nib;
        let left = if nib.holds > 0.0 { (1.0 - self.gone / nib.holds).clamp(0.0, 1.0) } else { 1.0 };
        let grows = BLOT * (0.15 + nib.soaks) * (nib.feed * left * p.pressure.min(1.0)).sqrt() * time.max(0.0).sqrt() / mm;
        let [a, b] = s.tines;
        self.lay(cx.clip, [a, b, a, b], s.half + grows, FILM * (1.0 + time).min(1.5), brush, |at| to_line(at, a, b));
    }

    fn show(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush) {
        let ground = Ground::of(brush);
        let nib = &brush.nib;
        let color = cx.color.premul(1.0);
        let creep = CREEP * nib.soaks / ground.mm;
        let dark = 420.0 * nib.dark.clamp(0.02, 1.0).powi(2);
        for (at, tile) in self.tiles.iter_mut().filter(|(_, t)| t.fresh) {
            tile.fresh = false;
            let (x0, y0) = (at.0 * TILE, at.1 * TILE);
            let rect = IRect::new(x0, y0, x0 + TILE, y0 + TILE).intersect(cx.clip);
            let mut done = vec![0.0f32; (TILE * TILE) as usize];
            for (i, a) in done.iter_mut().enumerate() {
                let (beyond, film) = (tile.beyond[i], tile.film[i]);
                if beyond >= FAR {
                    continue;
                }
                // It follows the fibres, and goes the further the more there is.
                let fibre = ground.high((x0 + i as i32 % TILE) as f32, (y0 + i as i32 / TILE) as f32);
                let fibre = 0.5 + (fibre - 0.5) * (ground.depth * 40.0).min(1.0);
                let reach = creep * (film / FILM).sqrt() * (0.2 + 1.8 * fibre * fibre);
                let covers = (reach - beyond + 0.5).clamp(0.0, 1.0);
                // What has crept there is thinner.
                let thin = if beyond > 0.0 { 1.0 - 0.45 * (beyond / (reach + 0.5)).min(1.0) } else { 1.0 };
                *a = covers * (1.0 - (-film * thin * dark).exp());
            }
            let wide = TILE;
            cx.buf.for_each_tile_mut(rect, |px, r| {
                for (x, y) in (r.y0..r.y1).flat_map(|y| (r.x0..r.x1).map(move |x| (x, y))) {
                    let a = done[((y - y0) * wide + x - x0) as usize];
                    if a > 0.0 {
                        raise(&mut px[crate::tiles::tile_index(x, y)], color, a);
                    }
                }
            });
            cx.dirty.add(rect);
        }
    }
}

fn to_line(at: Vec2, a: Vec2, b: Vec2) -> f32 {
    let (d, v) = (b - a, at - a);
    let t = if d.length_sq() > 1e-9 { (v.dot(d) / d.length_sq()).clamp(0.0, 1.0) } else { 0.0 };
    (v - d * t).length()
}

/// How far a place is from four corners and what is between them.
fn to_quad(at: Vec2, c: [Vec2; 4]) -> f32 {
    let side = |a: Vec2, b: Vec2| (b.x - a.x) * (at.y - a.y) - (b.y - a.y) * (at.x - a.x);
    let within = |a: Vec2, b: Vec2, c: Vec2| {
        let (p, q, r) = (side(a, b), side(b, c), side(c, a));
        (p >= 0.0 && q >= 0.0 && r >= 0.0 || p <= 0.0 && q <= 0.0 && r <= 0.0) && (p + q + r).abs() > 1e-6
    };
    if within(c[0], c[1], c[2]) || within(c[0], c[2], c[3]) {
        return 0.0;
    }
    (0..4).map(|i| to_line(at, c[i], c[(i + 1) % 4])).fold(FAR, f32::min)
}

impl Engine for NibEngine {
    fn begin(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        (self.speed, self.rests) = (20.0, p.time);
        // Which way it goes is not known yet: the tines are together.
        let p = StrokePoint { pressure: p.pressure.min(brush.nib.stiff), ..*p };
        if brush.nib.cut == Cut::Broad {
            self.apart = brush.radius_at(&p) * 2.0;
        }
        self.go(cx, brush, &p, Vec2::ZERO, 0.0);
        self.show(cx, brush);
    }

    fn segment(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, a: &StrokePoint, b: &StrokePoint) {
        let way = b.pos - a.pos;
        let long = way.length();
        if long < 1e-4 {
            return;
        }
        let time = b.time - a.time;
        if time > 1e-6 {
            let speed = (long / time * Ground::of(brush).mm).min(2000.0);
            self.speed += (speed - self.speed) * (1.0 - (-long / 12.0).exp());
        }
        self.go(cx, brush, b, way / long, long);
        self.rests = b.time;
    }

    fn settle(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush) {
        self.show(cx, brush);
    }

    fn tick(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint, time: f32) {
        // A hand that only slows down leaves no blot.
        let rests = time - self.rests - 0.12;
        if rests > 0.0 {
            self.blot(cx, brush, p, rests);
            self.show(cx, brush);
        }
    }

    fn end(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, _p: &StrokePoint) {
        // The last of the ink gathers where the pen is lifted.
        if let Some(s) = self.last.filter(|s| s.bridged) {
            let [a, b] = s.tines;
            self.lay(cx.clip, [a, b, a, b], s.half, (s.film * 1.5).min(FILM), brush, |at| to_line(at, a, b));
        }
        self.show(cx, brush);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush::{EngineKind, RawSample, Stroke, StrokeParams};
    use crate::color::Rgba;
    use crate::document::Document;

    /// A line from one place to another in so many seconds, and the pen
    /// resting at its end for so many more.
    fn line(nib: Nib, a: Vec2, b: Vec2, pressure: f32, seconds: f64, rests: f64) -> Document {
        let brush = Brush { engine: EngineKind::Nib, size: 20.0, grain: 0.5, smoothing: 0.0, nib, ..Brush::default() };
        let mut doc = Document::new(1, "t", 400, 400, None);
        // The top of the pen leans towards the bottom of the sheet.
        let at = |t: f32| RawSample {
            tilt: vec2(0.0, 0.5),
            ..RawSample::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t, pressure, f64::from(t) * seconds)
        };
        let all: Vec<RawSample> = (0..=80).map(|i| at(i as f32 / 80.0)).collect();
        let params = StrokeParams { brush, color: Rgba::BLACK, zoom: 1.0, seed: 3, erase: false, clone_source: None, symmetry: Vec::new() };
        let mut stroke = Stroke::begin(&mut doc, params, all[0]);
        stroke.add(&mut doc, &all[1..]);
        (1..=(rests * 60.0) as i32).for_each(|i| stroke.tick(&mut doc, seconds + f64::from(i) / 60.0));
        stroke.end(&mut doc);
        doc
    }

    fn row(doc: &Document, y: i32) -> Vec<f32> {
        (100..300).map(|x| doc.active_layer().pixels.get(x, y)[3] as f32 / 65535.0).collect()
    }

    fn wide(doc: &Document, y: i32) -> f32 {
        row(doc, y).iter().filter(|a| **a > 0.3).count() as f32
    }

    #[test]
    fn pulled_it_swells_with_the_force_and_pushed_it_does_not() {
        let (top, low) = (vec2(200.0, 60.0), vec2(200.0, 340.0));
        let of = |a, b, p| wide(&line(Nib::default(), a, b, p, 4.0, 0.0), 200);
        let pulled = [0.1, 0.5, 1.0].map(|p| of(top, low, p));
        assert!(pulled[0] < 5.0 && pulled[1] > pulled[0] + 5.0 && pulled[2] > pulled[1] + 6.0, "{pulled:?}");
        assert!(of(low, top, 1.0) < pulled[2] * 0.5);
    }

    #[test]
    fn drawn_too_fast_the_line_breaks_in_two() {
        let (a, b) = (vec2(200.0, 60.0), vec2(200.0, 340.0));
        let of = |seconds| {
            let r = row(&line(Nib::default(), a, b, 1.0, seconds, 0.0), 300);
            (r[100], r[88..97].iter().copied().fold(0.0, f32::max).min(r[103..112].iter().copied().fold(0.0, f32::max)))
        };
        let (slow, fast) = (of(3.0), of(0.12));
        assert!(slow.0 > 0.9 && fast.0 < 0.05 && fast.1 > 0.2, "{slow:?} {fast:?}");
    }

    #[test]
    fn a_resting_pen_makes_a_blot_that_grows_ever_slower() {
        let nib = Nib { soaks: 0.6, ..Nib::default() };
        let of = |rests| wide(&line(nib, vec2(200.0, 100.0), vec2(200.0, 200.0), 0.5, 1.0, rests), 203);
        let sizes = [0.0, 1.0, 2.0, 3.0].map(of);
        assert!(sizes[1] > sizes[0] + 2.0 && sizes[2] > sizes[1] && sizes[3] >= sizes[2], "{sizes:?}");
        assert!(sizes[3] - sizes[2] <= sizes[1] - sizes[0], "{sizes:?}");
    }

    #[test]
    fn what_it_holds_runs_out() {
        let of = |holds| {
            let doc = line(Nib { holds, ..Nib::default() }, vec2(200.0, 40.0), vec2(200.0, 360.0), 1.0, 2.0, 0.0);
            (row(&doc, 80).iter().sum::<f32>(), row(&doc, 340).iter().sum::<f32>())
        };
        let (start, end) = of(0.0);
        assert!(end > start * 0.9);
        let (start, end) = of(0.35);
        assert!(end < start * 0.5, "{start} {end}");
    }
}
