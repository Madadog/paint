//! Pencils, charcoal, chalk and crayons, worked out from what happens where
//! they touch the paper.
//!
//! The worn end of the stick is a surface of its own, with its grit, and lies
//! on the relief of the paper. It sinks in until what it touches carries the
//! force of the hand; each place carries the more the further it is pushed in,
//! as on a bed of springs. Where the two touch and slide, the stick wears by
//! Archard's law: so much is rubbed off as there is load and way, whatever the
//! speed. What is rubbed off stays on the paper as a layer, which hides what is
//! below it the more the thicker it is, and a layer that is there takes on
//! less of the next. What the stick loses changes its surface.
//!
//! Lengths are in millimetres and forces in newtons. A pixel is a tenth of a
//! millimetre, as at 254 pixels per inch; a coarser paper is the same paper
//! seen from closer.

use super::links::lot;
use super::path::Spacer;
use super::raster::{deposit, length};
use super::sheet::{Ground, grit};
use super::{Brush, Engine, PaintCtx, StrokePoint};
use crate::tiles::{IRect, tile_index};
use eframe::egui::{Vec2, vec2};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Medium {
    #[default]
    Graphite,
    Charcoal,
    Pressed,
    Pastel,
    Crayon,
}

/// What a medium is made of.
struct Stuff {
    /// How much is rubbed off, in mm³ for each newton and millimetre. That of
    /// graphite is from a pencil that writes some fifty kilometres with half a
    /// cubic centimetre of lead.
    wear: f32,
    /// How thick a layer hides all but a third of what is below it, in mm.
    /// Light is gone after some 30 nm of graphite, and goes through twice.
    veil: f32,
    /// How many times that the paper takes.
    most: f32,
    /// How rough its end is, in mm.
    grit: f32,
    /// How much of what comes off is loose, and falls between the teeth of the
    /// paper.
    dust: f32,
    /// How much load it bears before it crushes, in N/mm².
    yields: f32,
    /// How far the fibrils of the paper, which are finer than a pixel, reach
    /// into it, in mm.
    fibres: f32,
    /// After how many mm the end has worn to a new way of being held.
    fits: f32,
}

impl Medium {
    pub const ALL: [Medium; 5] = [Medium::Graphite, Medium::Charcoal, Medium::Pressed, Medium::Pastel, Medium::Crayon];

    pub fn name(self) -> &'static str {
        match self {
            Medium::Graphite => "Graphite",
            Medium::Charcoal => "Charcoal",
            Medium::Pressed => "Pressed charcoal",
            Medium::Pastel => "Pastel, chalk",
            Medium::Crayon => "Wax crayon",
        }
    }

    fn stuff(self) -> Stuff {
        match self {
            Medium::Graphite => {
                Stuff { wear: 1.1e-5, veil: 16e-6, most: 1.9, grit: 0.003, dust: 0.0, yields: 14.0, fibres: 0.008, fits: 40.0 }
            }
            Medium::Charcoal => Stuff { wear: 2e-3, veil: 1e-3, most: 3.5, grit: 0.03, dust: 0.05, yields: 0.34, fibres: 0.022, fits: 6.0 },
            Medium::Pressed => Stuff { wear: 3e-3, veil: 1e-3, most: 4.5, grit: 0.012, dust: 0.03, yields: 1.2, fibres: 0.012, fits: 10.0 },
            Medium::Pastel => Stuff { wear: 6e-3, veil: 2.5e-3, most: 5.0, grit: 0.02, dust: 0.08, yields: 0.13, fibres: 0.03, fits: 4.0 },
            Medium::Crayon => Stuff { wear: 3e-3, veil: 4e-3, most: 2.5, grit: 0.008, dust: 0.0, yields: 1.0, fibres: 0.015, fits: 15.0 },
        }
    }
}

/// The settings of a stick.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stick {
    pub medium: Medium,
    /// From −9, which is 9H, over HB to 9, which is 9B.
    pub grade: f32,
    /// How hard the hand presses at full pressure, in newtons.
    pub force: f32,
    /// Half the angle of the point, in degrees.
    pub point: f32,
}

impl Default for Stick {
    fn default() -> Self {
        Self { medium: Medium::Graphite, grade: 0.0, force: 2.5, point: 12.0 }
    }
}

impl Stick {
    /// Whether it is what a brush has if nothing else is said.
    pub fn is_usual(&self) -> bool {
        *self == Self::default()
    }

    /// As it stands on a pencil.
    pub fn grade_name(grade: f32) -> String {
        match grade.round() as i32 {
            0 => "HB".to_owned(),
            -1 => "H".to_owned(),
            1 => "B".to_owned(),
            g if g < 0 => format!("{}H", -g),
            g => format!("{g}B"),
        }
    }

    fn stuff(&self) -> Stuff {
        let g = self.grade.clamp(-9.0, 9.0);
        let mut of = self.medium.stuff();
        of.wear *= (g / 2.5).exp2();
        of.yields *= (-g / 4.0).exp2();
        if self.medium == Medium::Graphite {
            // Hard leads are half clay, soft ones all but none: clay takes the
            // place of graphite, and polishes off what is there.
            of.most = (of.most + 0.18 * g).max(0.35);
        }
        of
    }
}

/// How much load paper and what is under it carry for each mm they are pushed
/// in, in N/mm³.
const BED: f32 = 170.0;
/// Steps of depth that are told apart in looking for how far it sinks in.
const STEPS: usize = 200;
const STEP: f32 = 0.0015;
/// Cells from side to side of the end, at most.
const CELLS: usize = 96;

/// One place where the stick can touch the paper.
struct Touch {
    /// Which pixel of those about.
    at: usize,
    /// Which cells of the end it is between, and how near to each.
    cell: [u16; 4],
    share: [f32; 4],
    /// How far it is above the lowest that the two can come together.
    gap: f32,
    low: f32,
}

/// Some rows of the paper under the end.
#[derive(Default)]
struct Part {
    touches: Vec<Touch>,
    lowest: f32,
    steps: Vec<f32>,
    /// How much is left on each pixel, and goes off each cell.
    laid: Vec<f32>,
    worn: Vec<f32>,
}

/// How many rows a part has.
const ROWS: i32 = 24;

/// Do something for all parts, at once if there is much to do.
fn each(parts: &mut [Part], many: bool, f: impl Fn(usize, &mut Part) + Sync) {
    if many {
        parts.par_iter_mut().enumerate().for_each(|(n, part)| f(n, part));
    } else {
        parts.iter_mut().enumerate().for_each(|(n, part)| f(n, part));
    }
}

impl Stuff {
    /// The load where the two are pushed `d` mm into each other, in N/mm².
    fn load(&self, d: f32) -> f32 {
        let f = self.fibres;
        let spring = if d >= f {
            d
        } else if d > -f {
            (d + f) * (d + f) / (4.0 * f)
        } else {
            0.0
        };
        // What is crushed packs, and bears a little more.
        let load = spring * BED;
        load.min(self.yields) + (load - self.yields).max(0.0) * 0.04
    }
}

/// The four cells round a place of the end, which is 1 from its middle to
/// its rim, and how near each is.
fn corners(u: Vec2, side: usize) -> ([u16; 4], [f32; 4]) {
    let most = side as f32 - 1.001;
    let [x, y] = [u.x, u.y].map(|v| ((v * 0.39 + 0.5) * most).clamp(0.0, most));
    let (cx, cy) = (x as usize, y as usize);
    let (tx, ty) = (x.fract(), y.fract());
    let at = (cy * side + cx) as u16;
    let down = side as u16;
    ([at, at + 1, at + down, at + down + 1], [(1.0 - tx) * (1.0 - ty), tx * (1.0 - ty), (1.0 - tx) * ty, tx * ty])
}

#[derive(Default)]
pub struct StickEngine {
    spacer: Spacer,
    pts: Vec<StrokePoint>,
    /// What is missing of the end, in mm, cell by cell.
    worn: Vec<f32>,
    side: usize,
    /// Where the end was cut from a larger piece, for its grit.
    from: Vec2,
    /// How it was held when its end wore flat.
    flat: Vec2,
    parts: Vec<Part>,
}

impl StickEngine {
    fn step(brush: &Brush, p: &StrokePoint) -> f32 {
        let radius = brush.radius_at(p);
        (radius * 0.2).clamp(0.5, (radius * 0.08).max(6.0))
    }

    /// The end slides on by so many pixels and ends up at `p`.
    fn slide(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint, by: f32) {
        let (stick, ground) = (&brush.stick, Ground::of(brush));
        let of = stick.stuff();
        let (mm, radius) = (ground.mm, brush.radius_at(p));
        let force = stick.force.max(0.0) * p.pressure;
        let flow = brush.flow_at(p);
        if force <= 0.0 || flow <= 0.0 || radius < 0.05 {
            return;
        }
        let way = by * mm;
        // A cone cut off by the plane of the paper: the more it leans, the
        // longer the cut.
        let lean = p.tilt.length().min(0.995);
        let reach = (lean / stick.point.clamp(2.0, 60.0).to_radians().cos()).min(0.985);
        let long = 1.0 / (1.0 - reach * reach).sqrt();
        let along = if lean > 1e-3 { p.tilt / p.tilt.length() } else { vec2(1.0, 0.0) };
        let middle = p.pos + along * radius * (long - 1.0);
        let steep = 1.0 / stick.point.clamp(2.0, 60.0).to_radians().tan();
        // Held otherwise than it was worn, it stands on one edge. Paper and
        // fingers give, so that little of that comes to bear.
        let tipped = (p.tilt - self.flat) * 0.25;
        self.flat += (p.tilt - self.flat) * (1.0 - (-way / of.fits).exp());

        let size = radius * 2.0;
        let sub = if size < 10.0 {
            3
        } else if size < 24.0 {
            2
        } else {
            1
        };
        let out = radius * long + 1.0;
        // What is beyond the image bears its share of the force too.
        let rect = IRect::around(middle.x + 0.137, middle.y + 0.137, out);
        let inside = rect.intersect(cx.clip);
        if inside.is_empty() {
            return;
        }
        let (go, moment) = (Vec2::angled(p.dir) * by, cx.rng.next_u64() as u32);
        // Large ends are worked out by several threads, some rows each.
        let wide = rect.width();
        let rows = |n: usize| (rect.y0 + n as i32 * ROWS)..(rect.y0 + (n as i32 + 1) * ROWS).min(rect.y1);
        self.parts.resize_with((rect.height() as usize).div_ceil(ROWS as usize), Part::default);
        let furthest = 1.25 * radius * long + by * 0.5 + 0.75;
        let (side, all_worn, from) = (self.side, &self.worn, self.from);
        let parts = &mut self.parts;
        let many = rect.area() > 6000;
        each(parts, many, |n, part| {
            part.touches.clear();
            for (x, y) in rows(n).flat_map(|y| (rect.x0..rect.x1).map(move |x| (x, y))) {
                // Most of a small square is nowhere near.
                if (vec2(x as f32 + 0.5, y as f32 + 0.5) - middle).length_sq() > furthest * furthest {
                    continue;
                }
                for i in 0..sub * sub {
                    let at = vec2(x as f32 + ((i % sub) as f32 + 0.5) / sub as f32, y as f32 + ((i / sub) as f32 + 0.5) / sub as f32);
                    // Each touches at some moment of this step of the way.
                    let here = ((y - rect.y0) * wide + x - rect.x0) as usize;
                    let d = at - middle + go * (lot(moment, (here * 9) as u32 + i as u32) - 0.5);
                    let u = vec2(d.dot(along) / (radius * long), (d.y * along.x - d.x * along.y) / radius);
                    let r = length(u);
                    if r > 1.25 {
                        continue;
                    }
                    let (cell, share) = corners(u, side);
                    let worn = cell.iter().zip(share).map(|(c, s)| all_worn[*c as usize] * s).sum::<f32>();
                    let beyond = (r - 1.0).max(0.0) * radius * mm * steep;
                    let round = 0.02 * r.powi(6).min(1.0);
                    let rough = of.grit * (1.0 - grit(from.x + u.x * radius * long, from.y + u.y * radius));
                    let edge = (tipped.dot(d) * mm).max(-0.5);
                    let low = 1.0 - ground.high(at.x - 0.5, at.y - 0.5);
                    part.touches.push(Touch { at: here, cell, share, gap: beyond + round + rough + edge + worn + low * ground.depth, low });
                }
            }
            part.lowest = part.touches.iter().map(|t| t.gap).fold(f32::INFINITY, f32::min);
        });
        let count = parts.iter().map(|p| p.touches.len()).sum::<usize>();
        if count == 0 {
            return;
        }
        let area = (mm / sub as f32).powi(2);
        // It sinks in until what touches carries the force.
        let lowest = parts.iter().map(|p| p.lowest).fold(f32::INFINITY, f32::min);
        each(parts, many, |_, part| {
            part.steps.clear();
            part.steps.resize(STEPS + 1, 0.0);
            for t in &part.touches {
                let at = (t.gap - lowest) / STEP;
                if at < STEPS as f32 {
                    let (i, share) = (at as usize, at.fract());
                    part.steps[i] += 1.0 - share;
                    part.steps[i + 1] += share;
                }
            }
        });
        let mut steps: Vec<f32> = (0..=STEPS).map(|i| parts.iter().map(|p| p.steps[i]).sum()).collect();
        let last = steps.iter().rposition(|n| *n > 0.0).unwrap_or(0);
        steps.truncate(last + 1);
        let carried = |sunk: f32| -> f32 {
            let of_step = |(i, n): (usize, &f32)| of.load(sunk - lowest - i as f32 * STEP) * n;
            steps.iter().enumerate().map(of_step).sum::<f32>() * area
        };
        let (mut least, mut sunk) = (lowest - of.fibres, lowest + STEPS as f32 * STEP);
        for _ in 0..14 {
            let middle = (least + sunk) * 0.5;
            if carried(middle) < force { least = middle } else { sunk = middle }
        }

        let color = cx.color.premul(1.0);
        let rate = of.wear * way * flow;
        let share = 1.0 / (sub * sub) as f32;
        let loose = of.dust * rate * force / (count as f32 * area);
        // Grains of dust are few and large, and roll down.
        let seed = cx.rng.next_u64() as u32;
        let fall = |t: &Touch| {
            if of.dust > 0.0 {
                12.0 * (lot(seed, t.at as u32) - 0.5).max(0.0).powi(2) * (0.5 + (t.low - 0.5) * (brush.grain * 2.0).min(1.0))
            } else {
                0.0
            }
        };
        each(parts, many, |n, part| {
            let first = n * (ROWS * wide) as usize;
            part.laid.clear();
            part.laid.resize((ROWS * wide) as usize, 0.0);
            part.worn.clear();
            part.worn.resize(side * side, 0.0);
            for t in &part.touches {
                let off = rate * of.load(sunk - t.gap);
                part.laid[t.at - first] += (off * (1.0 - of.dust) + loose * fall(t)) * share;
                for (c, s) in t.cell.iter().zip(t.share) {
                    part.worn[*c as usize] += off * share * s;
                }
            }
        });
        for part in &self.parts {
            self.worn.iter_mut().zip(&part.worn).for_each(|(all, more)| *all += more);
        }
        let parts = &self.parts;
        cx.buf.each_tile_mut(inside, |tile, r| {
            for (x, y) in (r.y0..r.y1).flat_map(|y| (r.x0..r.x1).map(move |x| (x, y))) {
                let (n, row) = ((y - rect.y0) / ROWS, (y - rect.y0) % ROWS);
                let laid = parts[n as usize].laid[(row * wide + x - rect.x0) as usize];
                if laid <= 0.0 {
                    continue;
                }
                let px = &mut tile[tile_index(x, y)];
                // How thick the layer is can be told from how much it hides.
                let there = -(1.0 - (px[3] as f32 / 65535.0).min(0.9999)).ln() / of.most;
                let more = laid / of.veil * (1.0 - there).max(0.0);
                if more > 1e-4 {
                    deposit(px, color, 1.0 - (-more).exp());
                }
            }
        });
        cx.dirty.add(inside);
    }
}

impl Engine for StickEngine {
    fn begin(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint) {
        self.side = (brush.size.ceil() as usize + 2).clamp(6, CELLS);
        self.worn = vec![0.0; self.side * self.side];
        self.from = vec2(cx.rng.f32() * 256.0, cx.rng.f32() * 256.0);
        self.flat = p.tilt;
        // Set down, it slips a little.
        self.slide(cx, brush, p, 0.3);
        self.spacer = Spacer::new(Self::step(brush, p));
    }

    fn segment(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, a: &StrokePoint, b: &StrokePoint) {
        let mut pts = std::mem::take(&mut self.pts);
        pts.clear();
        self.spacer.walk(a, b, |p| Self::step(brush, p), &mut pts);
        for p in &pts {
            self.slide(cx, brush, p, Self::step(brush, p));
        }
        self.pts = pts;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush::stroke::paint_path;
    use crate::brush::{EngineKind, RawSample, StrokeParams};
    use crate::color::Rgba;
    use crate::document::Document;

    /// A line of this length is drawn so many times.
    fn drawn(stick: Stick, size: f32, pressure: f32, tilt: Vec2, times: usize) -> Document {
        let brush = Brush { engine: EngineKind::Stick, size, grain: 0.5, smoothing: 0.0, stick, ..Brush::default() };
        let mut doc = Document::new(1, "t", 260, 120, None);
        let samples: Vec<RawSample> =
            (0..=40).map(|i| RawSample { tilt, ..RawSample::new(30.0 + i as f32 * 5.0, 60.0, pressure, i as f64 * 0.02) }).collect();
        for seed in 0..times as u64 {
            let brush = brush.clone();
            let params =
                StrokeParams { brush, color: Rgba::BLACK, zoom: 1.0, seed, erase: false, clone_source: None, symmetry: Vec::new() };
            paint_path(&mut doc, params, &samples);
        }
        doc
    }

    /// How much of the middle of the line is covered on average, and by how
    /// many pixels to each side of it there is any at all.
    fn look(doc: &Document) -> (f32, i32) {
        let p = &doc.active_layer().pixels;
        let at = |x: i32, y: i32| p.get(x, y)[3] as f32 / 65535.0;
        let middle = (80..180).flat_map(|x| (59..62).map(move |y| (x, y))).map(|(x, y)| at(x, y)).sum::<f32>() / 300.0;
        let rows = (0..120).filter(|y| (80..180).map(|x| at(x, *y)).sum::<f32>() > 4.0).count() as i32;
        (middle, rows)
    }

    #[test]
    fn soft_leads_are_darker_and_force_fills_the_paper() {
        let of = |grade, pressure| look(&drawn(Stick { grade, ..Stick::default() }, 6.0, pressure, Vec2::ZERO, 1)).0;
        let all = [-6.0, -2.0, 0.0, 2.0, 6.0].map(|g| of(g, 0.5));
        assert!(all.windows(2).all(|w| w[0] < w[1]), "{all:?}");
        assert!(all[0] < 0.4 && all[4] > 0.6, "{all:?}");
        let force = [0.05, 0.2, 0.5, 1.0].map(|p| of(0.0, p));
        assert!(force.windows(2).all(|w| w[0] < w[1]), "{force:?}");
    }

    #[test]
    fn going_over_it_again_darkens_it_ever_less() {
        let of = |times| look(&drawn(Stick::default(), 6.0, 0.4, Vec2::ZERO, times)).0;
        let [one, two, three] = [of(1), of(2), of(3)];
        assert!(one < two && two < three && three - two < two - one, "{one} {two} {three}");
    }

    #[test]
    fn a_light_touch_catches_only_the_high_places() {
        let doc = drawn(Stick { medium: Medium::Charcoal, ..Stick::default() }, 30.0, 0.2, Vec2::ZERO, 1);
        let brush = Brush { grain: 0.5, ..Brush::default() };
        let ground = Ground::of(&brush);
        let (mut high, mut low) = ((0.0, 0), (0.0, 0));
        for (x, y) in (80..180).flat_map(|x| (52..68).map(move |y| (x, y))) {
            let h = ground.high(x as f32, y as f32);
            let a = doc.active_layer().pixels.get(x, y)[3] as f32 / 65535.0;
            let of = if h > 0.75 {
                &mut high
            } else if h < 0.4 {
                &mut low
            } else {
                continue;
            };
            *of = (of.0 + a, of.1 + 1);
        }
        let (high, low) = (high.0 / high.1 as f32, low.0 / low.1 as f32);
        assert!(high > 0.5 && low < 0.1, "{high} {low}");
    }

    #[test]
    fn leaning_it_over_makes_it_broad_and_light() {
        // Leaning across the line that it draws.
        let of = |lean: f32| look(&drawn(Stick { grade: 2.0, ..Stick::default() }, 8.0, 0.5, vec2(0.0, lean), 1));
        let (upright, over) = (of(0.0), of(0.95));
        assert!(over.1 > upright.1 * 2 && over.0 < upright.0, "{upright:?} {over:?}");
    }
}
