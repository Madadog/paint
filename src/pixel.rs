//! Drawing by the pixel: every pixel is either painted or it is not.
//!
//! The brushes in `brush/` work with soft edges and places between pixels.
//! What is here works on the grid. A stroke, a shape or a fill is a set of
//! whole pixels, each given one colour exactly, so that the image keeps to
//! the colours it was drawn with.

use crate::blend::BlendMode;
use crate::color::{PX_ZERO, Px, Rgba, oklch_to_rgb, rgb_to_oklch};
use crate::colorspace::ColorSpace;
use crate::composite::flatten_to_layer;
use crate::document::{Document, StrokeMode};
use crate::fill::{Reach, fill_mask};
use crate::selection::Selection;
use crate::tiles::{IRect, TileLayer, px_to_rgba8, tile_index};
use eframe::egui::{Vec2, vec2};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;
use std::sync::Arc;

/// How wide a pixel pencil can be.
pub const SIZES: RangeInclusive<i32> = 1..=128;

/// The most colours a shading ramp or a reduced palette can have.
pub const MAX_RAMP: usize = 32;

/// Which pixels of an area get painted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Pattern {
    #[default]
    Solid,
    /// Three pixels in four.
    Dense,
    /// Every other pixel, like a chessboard.
    Checker,
    /// One pixel in four.
    Sparse,
    /// One pixel in eight.
    Dots,
    Rows,
    Columns,
    Diagonal,
}

impl Pattern {
    pub const ALL: [Pattern; 8] = [
        Pattern::Solid,
        Pattern::Dense,
        Pattern::Checker,
        Pattern::Sparse,
        Pattern::Dots,
        Pattern::Rows,
        Pattern::Columns,
        Pattern::Diagonal,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Pattern::Solid => "Solid",
            Pattern::Dense => "Dither 75%",
            Pattern::Checker => "Dither 50%",
            Pattern::Sparse => "Dither 25%",
            Pattern::Dots => "Dots",
            Pattern::Rows => "Rows",
            Pattern::Columns => "Columns",
            Pattern::Diagonal => "Diagonal",
        }
    }

    /// Whether the pattern paints a pixel. It is fixed to the canvas, so
    /// that strokes beside each other join up.
    #[inline]
    pub fn on(self, x: i32, y: i32) -> bool {
        match self {
            Pattern::Solid => true,
            Pattern::Dense => x & 1 == 1 || y & 1 == 1,
            Pattern::Checker => (x + y) & 1 == 0,
            Pattern::Sparse => x & 1 == 0 && y & 1 == 0,
            Pattern::Dots => (y & 3 == 0 && x & 3 == 0) || (y & 3 == 2 && x & 3 == 2),
            Pattern::Rows => y & 1 == 0,
            Pattern::Columns => x & 1 == 0,
            Pattern::Diagonal => (x + y).rem_euclid(4) == 0,
        }
    }
}

/// The colours a dithered gradient of these settings has, start to end.
pub fn gradient_colours(opt: &PixelOptions, space: &ColorSpace, fg: Rgba, bg: Rgba) -> Vec<Px> {
    match opt.through {
        Through::Colours => vec![ink(space, fg), ink(space, bg)],
        Through::Transparent => vec![ink(space, fg), PX_ZERO],
        Through::Ramp => {
            let ramp: Vec<Px> = opt.ramp_colours().into_iter().map(|c| ink(space, c)).collect();
            if ramp.is_empty() { vec![ink(space, fg)] } else { ramp }
        }
    }
}

/// What of a box or an oval is painted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Body {
    #[default]
    Outline,
    Filled,
    /// An outline in the foreground colour round a body in the background
    /// colour.
    Both,
}

impl Body {
    pub const ALL: [Body; 3] = [Body::Outline, Body::Filled, Body::Both];

    pub fn name(self) -> &'static str {
        match self {
            Body::Outline => "Outline",
            Body::Filled => "Filled",
            Body::Both => "Both",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Body::Outline => "Only the edge, in the foreground colour",
            Body::Filled => "All of it, in the foreground colour",
            Body::Both => "An edge in the foreground colour round a body in the background colour",
        }
    }
}

/// How the shading pencil finds the next colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ShadeBy {
    /// The next colour of the ramp; colours not on it are left alone.
    #[default]
    Ramp,
    /// The same colour, a step lighter or darker.
    Lightness,
}

/// How a dithered gradient breaks up the steps between its colours.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Dither {
    /// Not at all: bands.
    None,
    Bayer2,
    #[default]
    Bayer4,
    Bayer8,
}

impl Dither {
    pub const ALL: [Dither; 4] = [Dither::None, Dither::Bayer2, Dither::Bayer4, Dither::Bayer8];

    pub fn name(self) -> &'static str {
        match self {
            Dither::None => "Bands",
            Dither::Bayer2 => "2×2",
            Dither::Bayer4 => "4×4",
            Dither::Bayer8 => "8×8",
        }
    }

    /// How far between two colours a pixel has to be to get the second,
    /// more than 0 and less than 1.
    #[inline]
    pub fn threshold(self, x: i32, y: i32) -> f32 {
        let bits = match self {
            Dither::None => return 0.5,
            Dither::Bayer2 => 1,
            Dither::Bayer4 => 2,
            Dither::Bayer8 => 3,
        };
        // The bits of x^y and y, interleaved from the lowest up.
        let (mut value, both) = (0, x ^ y);
        for bit in 0..bits {
            value = value << 2 | ((both >> bit) & 1) << 1 | (y >> bit) & 1;
        }
        (value as f32 + 0.5) / (1 << (2 * bits)) as f32
    }
}

/// What a dithered gradient runs through.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Through {
    /// From the foreground colour to the background colour.
    #[default]
    Colours,
    /// From the foreground colour to nothing.
    Transparent,
    /// All the colours of the shading ramp.
    Ramp,
}

/// The settings of the pixel tools.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct PixelOptions {
    pub size: i32,
    pub round: bool,
    /// A line one pixel wide does not turn corners with an extra pixel.
    pub perfect: bool,
    pub pattern: Pattern,
    /// The pixels the pattern leaves out get the background colour.
    pub pattern_back: bool,
    pub body: Body,
    /// Fill: how different a pixel may be from the clicked one, `0..=1`.
    pub tolerance: f32,
    pub contiguous: bool,
    pub sample_merged: bool,
    /// Fill: openings up to this many pixels wide count as closed.
    pub gap: f32,
    pub shade: ShadeBy,
    /// Lighten rather than darken.
    pub lighten: bool,
    /// How big a step of lightness is, `0..=1`.
    pub step: f32,
    /// The ramp's colours, dark to light, as `#rrggbb`.
    pub ramp: Vec<String>,
    pub dither: Dither,
    pub through: Through,
    pub radial: bool,
}

impl Default for PixelOptions {
    fn default() -> Self {
        Self {
            size: 1,
            round: false,
            perfect: true,
            pattern: Pattern::Solid,
            pattern_back: false,
            body: Body::Outline,
            tolerance: 0.0,
            contiguous: true,
            sample_merged: false,
            gap: 0.0,
            shade: ShadeBy::Ramp,
            lighten: true,
            step: 0.06,
            ramp: ["#1f1f2b", "#454a5e", "#7a8399", "#b4bfca", "#eef3f2"].map(str::to_owned).to_vec(),
            dither: Dither::Bayer4,
            through: Through::Colours,
            radial: false,
        }
    }
}

impl PixelOptions {
    pub fn ramp_colours(&self) -> Vec<Rgba> {
        self.ramp.iter().filter_map(|c| Rgba::parse_hex(c)).take(MAX_RAMP).collect()
    }

    pub fn set_ramp(&mut self, colours: &[Rgba]) {
        self.ramp = colours.iter().take(MAX_RAMP).map(|c| c.hex()).collect();
    }
}

/// A pixel of a colour given in sRGB, as an image writes it.
pub fn ink(space: &ColorSpace, c: Rgba) -> Px {
    space.color_from_srgb(c).to_px()
}

/// Colours of one thing from dark to light. Shadows lean towards blue and
/// lights towards yellow, as they do outdoors.
pub fn shades(base: Rgba, count: usize) -> Vec<Rgba> {
    let count = count.clamp(2, MAX_RAMP);
    let [l, c, h] = rgb_to_oklch([base.r, base.g, base.b]);
    let (dark, light) = ((l - 0.35).max(0.12), (l + 0.35).min(0.97));
    // The shorter way round to a hue, by a share of it.
    let lean = |to: f32, by: f32| {
        let turn = (to - h + 0.5).rem_euclid(1.0) - 0.5;
        (h + turn * by).rem_euclid(1.0)
    };
    (0..count)
        .map(|i| {
            let t = i as f32 / (count - 1) as f32;
            let away = (t - 0.5) * 2.0;
            let hue = if away < 0.0 { lean(0.74, -away * 0.25) } else { lean(0.28, away * 0.25) };
            // Extremes hold less colour than the middle.
            let [r, g, b] = oklch_to_rgb([dark + (light - dark) * t, c * (1.0 - 0.45 * away * away), hue]);
            Rgba::rgb(r, g, b)
        })
        .collect()
}

// ------------------------------------------------------------------- nibs

/// A picture used as a pencil's tip.
#[derive(Clone, PartialEq)]
pub struct Stamp {
    pub w: i32,
    pub h: i32,
    pub pixels: Arc<[Px]>,
}

/// The pixels a pencil covers at once.
#[derive(Clone, PartialEq)]
pub struct Nib {
    pub w: i32,
    pub h: i32,
    cover: Vec<bool>,
    picture: Option<Arc<[Px]>>,
}

impl Nib {
    pub fn new(size: i32, round: bool) -> Nib {
        let n = size.clamp(*SIZES.start(), *SIZES.end());
        let mid = n as f32 / 2.0;
        // A little less than the full radius: corners that only just
        // touch the circle look like bumps.
        let reach = mid * mid - 0.3;
        let inside = |i: i32| {
            let (x, y) = ((i % n) as f32 + 0.5 - mid, (i / n) as f32 + 0.5 - mid);
            !round || n < 3 || x * x + y * y <= reach
        };
        Nib { w: n, h: n, cover: (0..n * n).map(inside).collect(), picture: None }
    }

    pub fn stamp(stamp: &Stamp) -> Nib {
        let cover = stamp.pixels.iter().map(|p| p[3] != 0).collect();
        Nib { w: stamp.w, h: stamp.h, cover, picture: Some(stamp.pixels.clone()) }
    }

    /// The top-left pixel of the nib when the pointer is at a place.
    pub fn corner(&self, at: Vec2) -> (i32, i32) {
        ((at.x - (self.w - 1) as f32 / 2.0).floor() as i32, (at.y - (self.h - 1) as f32 / 2.0).floor() as i32)
    }

    /// The line round the covered pixels, in pieces, counted from the corner.
    pub fn edge(&self) -> Vec<[Vec2; 2]> {
        let on = |x: i32, y: i32| (0..self.w).contains(&x) && (0..self.h).contains(&y) && self.cover[(y * self.w + x) as usize];
        let mut out = Vec::new();
        for y in 0..=self.h {
            for x in 0..=self.w {
                let (a, right, below) = (vec2(x as f32, y as f32), vec2(1.0, 0.0), vec2(0.0, 1.0));
                if on(x, y) != on(x, y - 1) {
                    out.push([a, a + right]);
                }
                if on(x, y) != on(x - 1, y) {
                    out.push([a, a + below]);
                }
            }
        }
        out
    }

    /// The covered pixels, counted from the corner.
    pub fn covered(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.cover.iter().enumerate().filter(|(_, on)| **on).map(|(i, _)| (i as i32 % self.w, i as i32 / self.w))
    }
}

// ----------------------------------------------------------------- shapes

/// Every pixel of a line between two, both included, in order.
pub fn line(a: (i32, i32), b: (i32, i32)) -> Vec<(i32, i32)> {
    let (dx, dy) = ((b.0 - a.0).abs(), -(b.1 - a.1).abs());
    let (sx, sy) = ((b.0 - a.0).signum(), (b.1 - a.1).signum());
    let (mut x, mut y, mut e) = (a.0, a.1, dx + dy);
    let mut out = Vec::with_capacity(dx.max(-dy) as usize + 1);
    loop {
        out.push((x, y));
        if (x, y) == b {
            return out;
        }
        let e2 = 2 * e;
        if e2 >= dy {
            e += dy;
            x += sx;
        }
        if e2 <= dx {
            e += dx;
            y += sy;
        }
    }
}

/// A line whose steps are all of one length: level, upright, or going
/// down one pixel for every one, two, three or four across. The one nearest
/// to the line asked for.
pub fn even_line(a: (i32, i32), b: (i32, i32)) -> Vec<(i32, i32)> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (along, across) = (dx.abs().max(dy.abs()), dx.abs().min(dy.abs()));
    let slope = across as f32 / along.max(1) as f32;
    let angle = |run: i32| if run == 0 { 0.0 } else { (1.0 / run as f32).atan() };
    let run = [0, 4, 3, 2, 1].into_iter().min_by(|p, q| (angle(*p) - slope.atan()).abs().total_cmp(&(angle(*q) - slope.atan()).abs()));
    let run = run.unwrap_or(1);
    // Whole steps only, so that the last is as long as the others.
    let count = if run == 0 { along + 1 } else { ((along + 1 + run / 2) / run).max(1) * run };
    (0..count)
        .map(|i| {
            let j = if run == 0 { 0 } else { i / run };
            let (x, y) = if dx.abs() >= dy.abs() { (i, j) } else { (j, i) };
            (a.0 + x * if dx < 0 { -1 } else { 1 }, a.1 + y * if dy < 0 { -1 } else { 1 })
        })
        .collect()
}

/// The box with two pixels at its corners, both inside.
pub fn span(a: (i32, i32), b: (i32, i32)) -> IRect {
    IRect::new(a.0.min(b.0), a.1.min(b.1), a.0.max(b.0) + 1, a.1.max(b.1) + 1)
}

/// The pixels round the edge of a box.
pub fn box_edge(r: IRect) -> Vec<(i32, i32)> {
    let mut out = Vec::new();
    for x in r.x0..r.x1 {
        out.push((x, r.y0));
        if r.height() > 1 {
            out.push((x, r.y1 - 1));
        }
    }
    for y in r.y0 + 1..r.y1 - 1 {
        out.push((r.x0, y));
        if r.width() > 1 {
            out.push((r.x1 - 1, y));
        }
    }
    out
}

/// How far in from the left each row of the oval that fills a box begins.
fn oval_insets(w: i32, h: i32) -> Vec<i32> {
    let mut insets = vec![i32::MAX; h.max(0) as usize];
    let mut mark = |x: i32, y: i32| {
        for y in [y, h - 1 - y] {
            if let Some(i) = insets.get_mut(y as usize) {
                *i = (*i).min(x.min(w - 1 - x)).max(0);
            }
        }
    };
    // Zingl's walk round an ellipse given by its box.
    let (mut a, b, mut b1) = ((w - 1) as i64, (h - 1) as i64, ((h - 1) & 1) as i64);
    let (mut x0, mut x1) = (0i64, a);
    let (mut dx, mut dy) = (4 * (1 - a) * b * b, 4 * (b1 + 1) * a * a);
    let mut err = dx + dy + b1 * a * a;
    let mut y0 = (b + 1) / 2;
    let mut y1 = y0 - b1;
    a = 8 * a * a;
    b1 = 8 * b * b;
    while x0 <= x1 {
        mark(x0 as i32, y0 as i32);
        mark(x0 as i32, y1 as i32);
        let e2 = 2 * err;
        if e2 <= dy {
            y0 += 1;
            y1 -= 1;
            dy += a;
            err += dy;
        }
        if e2 >= dx || 2 * err > dy {
            x0 += 1;
            x1 -= 1;
            dx += b1;
            err += dx;
        }
    }
    // The tips of a flat oval are cut off by the walk.
    while y0 - y1 <= b {
        mark((x0 - 1) as i32, y0 as i32);
        y0 += 1;
        mark((x0 - 1) as i32, y1 as i32);
        y1 -= 1;
    }
    insets.iter().map(|&i| if i == i32::MAX { 0 } else { i }).collect()
}

/// The oval that fills a box, as a run of pixels for each row.
pub fn oval_rows(r: IRect) -> Vec<(i32, i32, i32)> {
    let insets = oval_insets(r.width(), r.height());
    insets.iter().enumerate().map(|(i, inset)| (r.y0 + i as i32, r.x0 + inset, r.x1 - inset)).collect()
}

/// The pixels round the edge of the oval that fills a box.
pub fn oval_edge(r: IRect) -> Vec<(i32, i32)> {
    let rows = oval_rows(r);
    let mut out = Vec::new();
    for (i, &(y, x0, x1)) in rows.iter().enumerate() {
        // On each side, as far in as the row above or below begins.
        let beyond = |j: Option<usize>| j.and_then(|j| rows.get(j)).map_or(x1, |r| r.1);
        let inner = beyond(i.checked_sub(1)).max(beyond(Some(i + 1))).max(x0 + 1);
        for x in x0..x1 {
            if x < inner || x >= x0 + x1 - inner {
                out.push((x, y));
            }
        }
    }
    out
}

// ---------------------------------------------------------------- strokes

/// What a stroke does to the pixels it covers.
#[derive(Clone)]
pub enum Ink {
    /// Paint: the pattern's pixels in the first colour, the others in the
    /// second, if there is one.
    Paint {
        front: Px,
        back: Option<Px>,
        pattern: Pattern,
    },
    Erase {
        pattern: Pattern,
    },
    /// Move each pixel to the next of these colours, or the one before.
    Shade {
        ramp: Vec<Px>,
        up: bool,
    },
    /// Make each pixel lighter or darker.
    Lighten {
        by: f32,
    },
    /// Change one colour to another and leave the rest.
    Replace {
        from: Px,
        to: Px,
    },
}

impl Ink {
    /// Whether the ink depends on what is under it.
    fn direct(&self) -> bool {
        matches!(self, Ink::Shade { .. } | Ink::Lighten { .. } | Ink::Replace { .. })
    }

    /// What becomes of a pixel, for inks that depend on it.
    fn change(&self, p: Px, space: &ColorSpace) -> Px {
        if p[3] == 0 {
            return p;
        }
        // At a pixel's own strength.
        let tint = |c: Px| c.map(|v| ((v as u32 * p[3] as u32 + 32767) / 65535) as u16);
        match self {
            Ink::Shade { ramp, up } => {
                let look = px_to_rgba8(p);
                let Some(i) = ramp.iter().position(|c| px_to_rgba8(*c)[..3] == look[..3]) else { return p };
                let next = if *up { (i + 1).min(ramp.len() - 1) } else { i.saturating_sub(1) };
                tint(ramp[next])
            }
            Ink::Lighten { by } => {
                let c = space.color_to_srgb(Rgba::from_premul(crate::color::px_to_f(p)));
                let [l, chroma, hue] = rgb_to_oklch([c.r, c.g, c.b]);
                let [r, g, b] = oklch_to_rgb([l + by, chroma, hue]);
                tint(ink(space, Rgba::rgb(r, g, b)))
            }
            Ink::Replace { from, to } if px_to_rgba8(p)[..3] == px_to_rgba8(*from)[..3] => tint(*to),
            _ => p,
        }
    }
}

/// One of a symmetric stroke's lines.
#[derive(Clone, Default)]
struct Trail {
    /// Where the nib is, and where it was before.
    at: Option<(i32, i32)>,
    before: Option<(i32, i32)>,
    /// What the pixel at `at` was before the nib came there.
    under: Px,
}

/// A pixel tool's stroke, or a shape being dragged out.
pub struct PixelStroke {
    serial: u64,
    ink: Ink,
    nib: Nib,
    perfect: bool,
    /// The canvas repeats: what leaves on one side comes in on the other.
    wrap: [bool; 2],
    arms: Vec<crate::symmetry::Arm>,
    trails: Vec<Trail>,
    /// Pixels a direct ink has been over, which it does once a stroke.
    done: HashSet<(i32, i32)>,
    dirty: IRect,
}

impl PixelStroke {
    pub fn begin(doc: &mut Document, ink: Ink, nib: Nib, perfect: bool, label: &str) -> PixelStroke {
        let mode = if matches!(ink, Ink::Erase { .. }) { StrokeMode::Erase } else { StrokeMode::Paint(BlendMode::Normal) };
        let serial = doc.begin_stroke(mode, 1.0, label);
        let arms = doc.symmetry_arms();
        PixelStroke {
            serial,
            perfect: perfect && (nib.w, nib.h) == (1, 1) && !ink.direct(),
            ink,
            nib,
            wrap: doc.wrap,
            trails: vec![Trail::default(); arms.len()],
            arms,
            done: HashSet::new(),
            dirty: IRect::EMPTY,
        }
    }

    /// Whether the document is still in the middle of this stroke.
    pub fn is_live(&self, doc: &Document) -> bool {
        doc.stroke_serial() == Some(self.serial)
    }

    /// Where a pixel goes on a canvas that repeats, if it is on it at all.
    fn place(&self, doc: &Document, x: i32, y: i32) -> Option<(i32, i32)> {
        let (w, h) = (doc.width(), doc.height());
        let x = if self.wrap[0] { x.rem_euclid(w) } else { x };
        let y = if self.wrap[1] { y.rem_euclid(h) } else { y };
        ((0..w).contains(&x) && (0..h).contains(&y)).then_some((x, y))
    }

    fn put(&mut self, doc: &mut Document, x: i32, y: i32, picture: Option<Px>) {
        let Some((x, y)) = self.place(doc, x, y) else { return };
        if self.ink.direct() {
            if !self.done.insert((x, y)) || doc.selection().is_some_and(|s| s.get(x, y) < 128) {
                return;
            }
            let old = doc.target().get(x, y);
            let new = self.ink.change(old, &doc.state.space);
            if new != old {
                doc.target_mut().put(x, y, new);
                self.dirty.add(IRect::new(x, y, x + 1, y + 1));
            }
            return;
        }
        let p = match (&self.ink, picture) {
            (Ink::Paint { .. }, Some(p)) => p,
            (Ink::Paint { front, back, pattern }, None) => match (pattern.on(x, y), back) {
                (true, _) => *front,
                (false, Some(back)) => *back,
                (false, None) => return,
            },
            (Ink::Erase { pattern }, _) if pattern.on(x, y) => [65535; 4],
            _ => return,
        };
        if let Some(ov) = &mut doc.overlay {
            ov.buf.put(x, y, p);
            self.dirty.add(IRect::new(x, y, x + 1, y + 1));
        }
    }

    /// Put the nib down with its corner on a pixel.
    fn press(&mut self, doc: &mut Document, (x, y): (i32, i32)) {
        let nib = std::mem::replace(&mut self.nib, Nib { w: 0, h: 0, cover: Vec::new(), picture: None });
        for (nx, ny) in nib.covered() {
            let picture = nib.picture.as_ref().map(|p| p[(ny * nib.w + nx) as usize]);
            self.put(doc, x + nx, y + ny, picture);
        }
        self.nib = nib;
    }

    /// Draw on to a place, from wherever the stroke has got to.
    pub fn to(&mut self, doc: &mut Document, at: Vec2) {
        if !self.is_live(doc) {
            return;
        }
        let before = self.dirty;
        for i in 0..self.arms.len() {
            let goal = self.nib.corner(self.arms[i].point(at));
            let path = match self.trails[i].at {
                Some(from) if from == goal => continue,
                // Far enough off the canvas and back is a long way: go
                // only as far as makes sense.
                Some(from) if (goal.0 - from.0).abs().max((goal.1 - from.1).abs()) < 200_000 => line(from, goal)[1..].to_vec(),
                _ => vec![goal],
            };
            for p in path {
                self.step(doc, i, p);
            }
        }
        doc.damage(self.dirty.union(before));
    }

    fn step(&mut self, doc: &mut Document, arm: usize, p: (i32, i32)) {
        let trail = self.trails[arm].clone();
        let mut before = trail.at;
        if self.perfect
            && let (Some(a), Some(b)) = (trail.before, trail.at)
            && (p.0 - a.0).abs() == 1
            && (p.1 - a.1).abs() == 1
            && (b.0 == a.0 || b.1 == a.1)
            && (b.0 == p.0 || b.1 == p.1)
        {
            // The pixel in the corner is one too many.
            if let Some((x, y)) = self.place(doc, b.0, b.1)
                && let Some(ov) = &mut doc.overlay
            {
                ov.buf.put(x, y, trail.under);
            }
            before = Some(a);
        }
        let under = match (self.place(doc, p.0, p.1), &doc.overlay) {
            (Some((x, y)), Some(ov)) if self.perfect => ov.buf.get(x, y),
            _ => PX_ZERO,
        };
        self.press(doc, p);
        self.trails[arm] = Trail { at: Some(p), before, under };
    }

    /// Begin the drawing over: a shape that is dragged out is drawn anew
    /// each time the pointer moves. Not for inks that depend on what is
    /// under them.
    pub fn wipe(&mut self, doc: &mut Document) {
        if let Some(ov) = doc.overlay.as_mut().filter(|_| !self.ink.direct()) {
            ov.buf.clear();
        }
        doc.damage(self.dirty);
        self.dirty = IRect::EMPTY;
        self.trails.fill(Trail::default());
    }

    /// Paint a set of pixels, each with the nib's middle on it, in every
    /// place symmetry has one.
    pub fn trace(&mut self, doc: &mut Document, pixels: &[(i32, i32)]) {
        for arm in self.arms.clone() {
            for &(x, y) in pixels {
                let at = self.nib.corner(arm.point(vec2(x as f32 + 0.5, y as f32 + 0.5)));
                self.press(doc, at);
            }
        }
        doc.damage(self.dirty);
    }

    /// Paint whole runs of pixels: row, first, one past the last.
    pub fn flood(&mut self, doc: &mut Document, rows: &[(i32, i32, i32)], ink: Ink) {
        let own = std::mem::replace(&mut self.ink, ink);
        for arm in self.arms.clone() {
            for &(y, x0, x1) in rows {
                for x in x0..x1 {
                    let at = arm.point(vec2(x as f32 + 0.5, y as f32 + 0.5));
                    self.put(doc, at.x.floor() as i32, at.y.floor() as i32, None);
                }
            }
        }
        self.ink = own;
        doc.damage(self.dirty);
    }

    /// Lay a dithered gradient instead of what the stroke has so far.
    pub fn gradient(&mut self, doc: &mut Document, from: Vec2, to: Vec2, colours: &[Px], opt: &PixelOptions) {
        self.wipe(doc);
        let area = doc.selection().map_or(doc.bounds(), |s| s.bounds());
        if let Some(ov) = &mut doc.overlay {
            dither_gradient(&mut ov.buf, area, from, to, colours, opt);
        }
        self.dirty = area;
        doc.damage(area);
    }

    /// Make the stroke part of the image. False if nothing came of it.
    pub fn end(self, doc: &mut Document) -> bool {
        if !self.is_live(doc) {
            return false;
        }
        let some = !self.dirty.is_empty();
        doc.end_stroke(self.dirty);
        some
    }

    pub fn cancel(self, doc: &mut Document) {
        if self.is_live(doc) {
            doc.cancel_stroke();
        }
    }
}

/// Fill what is alike round a pixel, exactly. False if there was nothing to
/// fill.
pub fn fill(doc: &mut Document, x: i32, y: i32, ink: &Ink, opt: &PixelOptions) -> bool {
    let merged;
    let reference = if opt.sample_merged {
        merged = flatten_to_layer(doc.source());
        &merged
    } else {
        doc.target()
    };
    let reach = Reach { tolerance: opt.tolerance, contiguous: opt.contiguous, gap: opt.gap, grow: 0.0, around: doc.wrap };
    let Some((rect, mask)) = fill_mask(reference, (x, y), &reach) else { return false };
    let Ink::Paint { front, back, pattern } = ink else { return false };
    let (w, selection) = (doc.width(), doc.selection().cloned());
    doc.begin_stroke(StrokeMode::Paint(BlendMode::Normal), 1.0, "Fill");
    let mut dirty = IRect::EMPTY;
    if let Some(ov) = &mut doc.overlay {
        ov.buf.for_each_tile_mut(rect, |tile, r| {
            for y in r.y0..r.y1 {
                for x in r.x0..r.x1 {
                    // Less than all is the soft fringe other fills have.
                    if mask[(y * w + x) as usize] == 255
                        && selection.as_ref().is_none_or(|s| s.get(x, y) != 0)
                        && let Some(p) = if pattern.on(x, y) { Some(*front) } else { *back }
                    {
                        tile[tile_index(x, y)] = p;
                        dirty.add(IRect::new(x, y, x + 1, y + 1));
                    }
                }
            }
        });
    }
    let some = !dirty.is_empty();
    doc.end_stroke(dirty);
    some
}

/// Paint a gradient of a few whole colours, broken up between them. A
/// colour of nothing leaves its pixels alone.
pub fn dither_gradient(buf: &mut TileLayer, rect: IRect, from: Vec2, to: Vec2, colours: &[Px], opt: &PixelOptions) {
    let (d, last) = (to - from, colours.len() as f32 - 1.0);
    let length = d.length_sq().max(1e-6);
    buf.for_each_tile_mut(rect, |tile, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let p = vec2(x as f32 + 0.5, y as f32 + 0.5) - from;
                let along = if opt.radial { (p.length_sq() / length).sqrt() } else { p.dot(d) / length };
                let t = along.clamp(0.0, 1.0) * last;
                let i = t.floor() + (t.fract() > opt.dither.threshold(x, y)) as i32 as f32;
                tile[tile_index(x, y)] = colours[(i as usize).min(colours.len() - 1)];
            }
        }
    });
    buf.compact(rect);
}

// ------------------------------------------------------- the whole picture

/// Paint a line one pixel wide round everything on a layer: outside it, or
/// on its own outermost pixels. `corners` joins pixels that touch only at
/// theirs.
pub fn outline(layer: &TileLayer, sel: Option<&Selection>, colour: Px, inside: bool, corners: bool) -> TileLayer {
    let mut out = layer.clone();
    let near: &[(i32, i32)] = &[(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)];
    let near = if corners { near } else { &near[..4] };
    let area = layer.content_bounds().expand(1).intersect(layer.bounds());
    let allowed = |x: i32, y: i32| sel.is_none_or(|s| s.get(x, y) >= 128);
    for y in area.y0..area.y1 {
        for x in area.x0..area.x1 {
            let painted = layer.get(x, y)[3] != 0;
            if painted == inside && allowed(x, y) && near.iter().any(|(dx, dy)| (layer.get(x + dx, y + dy)[3] != 0) != inside) {
                out.put(x, y, colour);
            }
        }
    }
    out
}

/// Every colour in some pictures and how many pixels have it, most used
/// first. Transparency does not count.
pub fn colours_in<'a>(pictures: impl Iterator<Item = &'a TileLayer>) -> Vec<([u8; 3], usize)> {
    let mut seen: HashMap<[u8; 3], usize> = HashMap::new();
    for picture in pictures {
        picture.for_each_tile(picture.bounds(), |tile, r| {
            for y in r.y0..r.y1 {
                for x in r.x0..r.x1 {
                    let p = tile[tile_index(x, y)];
                    if p[3] >= 32768 {
                        let [r, g, b, _] = px_to_rgba8(p);
                        *seen.entry([r, g, b]).or_default() += 1;
                    }
                }
            }
        });
    }
    let mut out: Vec<_> = seen.into_iter().collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    out
}

/// A colour where equal distances look equal.
pub(crate) fn lab(rgb: [f32; 3]) -> [f32; 3] {
    let [l, c, h] = rgb_to_oklch(rgb);
    let (sin, cos) = (h * std::f32::consts::TAU).sin_cos();
    [l, c * cos, c * sin]
}

fn unlab([l, a, b]: [f32; 3]) -> [f32; 3] {
    oklch_to_rgb([l, a.hypot(b), (b.atan2(a) / std::f32::consts::TAU).rem_euclid(1.0)])
}

fn apart(a: [f32; 3], b: [f32; 3]) -> f32 {
    (0..3).map(|i| (a[i] - b[i]) * (a[i] - b[i])).sum()
}

/// Which of some colours looks most like one given in sRGB.
pub fn nearest_of(among: &[Rgba]) -> impl Fn([f32; 3]) -> usize + use<> {
    let labs: Vec<[f32; 3]> = among.iter().map(|c| lab([c.r, c.g, c.b])).collect();
    move |c| nearest(lab(c), &labs)
}

fn nearest(to: [f32; 3], among: &[[f32; 3]]) -> usize {
    (0..among.len()).min_by(|&a, &b| apart(among[a], to).total_cmp(&apart(among[b], to))).unwrap_or(0)
}

/// The few colours that stand best for many: the image's own if there are
/// no more than `most`. From dark to light.
pub fn best_colours(counts: &[([u8; 3], usize)], most: usize) -> Vec<Rgba> {
    let rgb = |c: [u8; 3]| c.map(|v| v as f32 / 255.0);
    let most = most.clamp(1, 256);
    let mut chosen: Vec<[f32; 3]> = if counts.len() <= most {
        counts.iter().map(|(c, _)| rgb(*c)).collect()
    } else {
        // A photograph has too many to weigh each: near ones count as one.
        let mut rough: HashMap<[u8; 3], (f64, [f64; 3])> = HashMap::new();
        for (c, n) in counts {
            let at = rough.entry(c.map(|v| v >> 3)).or_default();
            at.0 += *n as f64;
            (0..3).for_each(|i| at.1[i] += c[i] as f64 * *n as f64);
        }
        let mut points: Vec<([f32; 3], f32)> =
            rough.values().map(|(n, sum)| (lab([0, 1, 2].map(|i| (sum[i] / n / 255.0) as f32)), *n as f32)).collect();
        points.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal)));
        // Start from the commonest, then always the one worst served.
        let mut middles = vec![points[0].0];
        let mut far: Vec<f32> = points.iter().map(|p| apart(p.0, middles[0])).collect();
        while middles.len() < most.min(points.len()) {
            let worst = (0..points.len()).max_by(|&a, &b| (far[a] * points[a].1.sqrt()).total_cmp(&(far[b] * points[b].1.sqrt())));
            let next = points[worst.unwrap_or(0)].0;
            far.iter_mut().zip(&points).for_each(|(f, p)| *f = f.min(apart(p.0, next)));
            middles.push(next);
        }
        for _ in 0..12 {
            let mut sums = vec![([0.0f32; 3], 0.0f32); middles.len()];
            let nearby: Vec<usize> = points.par_iter().map(|p| nearest(p.0, &middles)).collect();
            for (p, i) in points.iter().zip(nearby) {
                (0..3).for_each(|k| sums[i].0[k] += p.0[k] * p.1);
                sums[i].1 += p.1;
            }
            for (m, (sum, n)) in middles.iter_mut().zip(&sums) {
                if *n > 0.0 {
                    *m = sum.map(|v| v / n);
                }
            }
        }
        middles.into_iter().map(unlab).collect()
    };
    chosen.sort_by(|a, b| rgb_to_oklch(*a)[0].total_cmp(&rgb_to_oklch(*b)[0]));
    let mut out: Vec<Rgba> = Vec::new();
    for [r, g, b] in chosen {
        let [r, g, b] = Rgba::rgb(r, g, b).to_rgb8();
        let c = Rgba::from_u8(r, g, b);
        if !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

/// How a picture is brought down to a few colours.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Reduce {
    /// Each pixel gets the nearest colour.
    #[default]
    Nearest,
    /// A regular pattern of two colours stands for one between them.
    Ordered,
    /// What each pixel is off by is passed on to those after it.
    Diffuse,
}

impl Reduce {
    pub const ALL: [Reduce; 3] = [Reduce::Nearest, Reduce::Ordered, Reduce::Diffuse];

    pub fn name(self) -> &'static str {
        match self {
            Reduce::Nearest => "No dithering",
            Reduce::Ordered => "Patterned",
            Reduce::Diffuse => "Scattered",
        }
    }
}

impl Document {
    /// Bring the image down to a few colours, given in sRGB: the picture
    /// being edited, or every layer of paint and every tile, in all frames.
    /// False if there was nothing to change.
    pub fn reduce_colours(&mut self, colours: &[Rgba], how: Reduce, everywhere: bool) -> bool {
        let space = self.state.space.clone();
        let sel = self.state.selection.clone();
        if !everywhere {
            let out = reduce(self.target(), sel.as_deref(), &space, colours, how);
            return self.replace_pixels_of(self.active_target(), "Reduce colours", out);
        }
        self.checkpoint("Reduce colours");
        if !self.reduce_every_picture(colours, how, sel.as_deref()) {
            self.revert_checkpoint();
            return false;
        }
        self.keep_all_to_palette();
        true
    }

    /// Bring every layer of paint and every tile, in all frames, down to a
    /// few colours, as part of a step begun. Says whether anything changed.
    pub(crate) fn reduce_every_picture(&mut self, colours: &[Rgba], how: Reduce, sel: Option<&Selection>) -> bool {
        let space = self.state.space.clone();
        let mut changed = self.change_tiles(|t| reduce(t, None, &space, colours, how));
        let frame = self.state.frame;
        for layer in self.state.layers.iter_mut().filter(|l| l.has_paint() && l.vector.is_none() && l.map.is_none()) {
            layer.each_cel(frame, |cel| {
                let out = reduce(&cel.pixels, sel, &space, colours, how);
                changed |= !out.diff_rect(&cel.pixels).is_empty();
                cel.pixels = out;
            });
        }
        if changed {
            self.damage_all();
        }
        changed
    }
}

/// Bring a picture down to the colours given (in sRGB), each pixel wholly
/// opaque or wholly clear.
pub fn reduce(layer: &TileLayer, sel: Option<&Selection>, space: &ColorSpace, colours: &[Rgba], how: Reduce) -> TileLayer {
    let mut out = layer.clone();
    if colours.is_empty() {
        return out;
    }
    let inks: Vec<Px> = colours.iter().map(|c| ink(space, Rgba { a: 1.0, ..*c })).collect();
    let labs: Vec<[f32; 3]> = colours.iter().map(|c| lab([c.r, c.g, c.b])).collect();
    let area = layer.content_bounds();
    let w = area.width().max(0) as usize;
    let look = |p: Px| {
        let c = space.color_to_srgb(Rgba::from_premul(crate::color::px_to_f(p)));
        lab([c.r.clamp(0.0, 1.0), c.g.clamp(0.0, 1.0), c.b.clamp(0.0, 1.0)])
    };
    let mut known: HashMap<Px, (usize, usize, f32)> = HashMap::new();
    // For patterns: the nearest colour, the best to mix with it, and how
    // much of that.
    let mut mixed = |p: Px| {
        *known.entry(p).or_insert_with(|| {
            let want = look(p);
            let first = nearest(want, &labs);
            let mut best = (first, first, 0.0, apart(labs[first], want));
            for (second, l) in labs.iter().enumerate() {
                let d: [f32; 3] = [0, 1, 2].map(|i| l[i] - labs[first][i]);
                let length: f32 = d.iter().map(|v| v * v).sum();
                if length < 1e-6 {
                    continue;
                }
                let t = ((0..3).map(|i| (want[i] - labs[first][i]) * d[i]).sum::<f32>() / length).clamp(0.0, 0.5);
                let at = [0, 1, 2].map(|i| labs[first][i] + d[i] * t);
                // Two colours far apart make a coarse pattern.
                let cost = apart(at, want) + length * t * 0.02;
                if cost < best.3 {
                    best = (first, second, t, cost);
                }
            }
            (best.0, best.1, best.2)
        })
    };
    // What is passed on to this row and the next.
    let mut owed = [vec![[0.0f32; 3]; w + 2], vec![[0.0f32; 3]; w + 2]];
    for y in area.y0..area.y1 {
        for x in area.x0..area.x1 {
            let p = layer.get(x, y);
            if p == PX_ZERO || sel.is_some_and(|s| s.get(x, y) < 128) {
                continue;
            }
            if p[3] < 32768 {
                out.put(x, y, PX_ZERO);
                continue;
            }
            let i = match how {
                Reduce::Nearest => mixed(p).0,
                Reduce::Ordered => {
                    let (first, second, share) = mixed(p);
                    if share > Dither::Bayer4.threshold(x, y) { second } else { first }
                }
                Reduce::Diffuse => {
                    let at = (x - area.x0) as usize + 1;
                    let base = look(p);
                    let want = [0, 1, 2].map(|k| base[k] + owed[0][at][k].clamp(-0.2, 0.2));
                    let i = nearest(want, &labs);
                    let off = [0, 1, 2].map(|k| want[k] - labs[i][k]);
                    for (row, to, share) in [(0, at + 1, 7.0), (1, at - 1, 3.0), (1, at, 5.0), (1, at + 1, 1.0)] {
                        if let Some(o) = owed[row].get_mut(to) {
                            (0..3).for_each(|k| o[k] += off[k] * share / 16.0);
                        }
                    }
                    i
                }
            };
            // Tiles in which nothing changes stay shared.
            if inks[i] != p {
                out.put(x, y, inks[i]);
            }
        }
        owed.swap(0, 1);
        owed[1].fill([0.0; 3]);
    }
    out.compact(area);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::symmetry::{Symmetry, SymmetryKind};

    const RED: Px = [65535, 0, 0, 65535];
    const BLUE: Px = [0, 0, 65535, 65535];

    fn paint(front: Px) -> Ink {
        Ink::Paint { front, back: None, pattern: Pattern::Solid }
    }

    fn doc(w: i32, h: i32) -> Document {
        Document::new(1, "p", w, h, None)
    }

    /// The painted pixels as rows of text.
    fn show(layer: &TileLayer) -> Vec<String> {
        (0..layer.height()).map(|y| (0..layer.width()).map(|x| if layer.get(x, y)[3] != 0 { '#' } else { '.' }).collect()).collect()
    }

    fn centre(x: i32, y: i32) -> Vec2 {
        vec2(x as f32 + 0.5, y as f32 + 0.5)
    }

    #[test]
    fn colours_are_reduced_in_every_frame_and_tile() {
        use crate::tilemap::{Cell, Tileset};
        let grey = Rgba::rgb(0.15, 0.15, 0.15).to_px();
        let mut d = Document::new(1, "r", 16, 16, None);
        d.active_layer_mut().pixels.put(0, 0, grey);
        d.add_frame(true);
        d.add_tilemap(Err(Tileset {
            id: 0,
            name: String::new(),
            w: 8,
            h: 8,
            grid: None,
            tiles: vec![vec![grey; 64].into()],
            terrains: Vec::new(),
            grounds: Vec::new(),
        }));
        d.checkpoint("cells");
        d.set_cells(&[(1, 1, Cell::of(0))]);
        d.go_to_frame(0);
        let steps = d.undo_label().map(str::to_owned);
        let two = [Rgba::BLACK, Rgba::WHITE];
        assert!(d.reduce_colours(&two, Reduce::Nearest, true));
        let black = Rgba::BLACK.to_px();
        assert_eq!(d.state.tilesets[0].tiles[0][5], black);
        let flat = d.state.flat_frames();
        assert_eq!((flat[0].get(0, 0), flat[1].get(0, 0), flat[1].get(9, 9)), (black, black, black));
        // Nothing left to do is no step.
        let label = d.undo_label().map(str::to_owned);
        assert!(!d.reduce_colours(&two, Reduce::Nearest, true));
        assert_eq!(d.undo_label().map(str::to_owned), label);
        d.undo();
        assert_eq!((d.undo_label().map(str::to_owned), d.state.flat_frames()[1].get(0, 0)), (steps, grey));
    }

    #[test]
    fn a_perfect_line_turns_corners_without_an_extra_pixel() {
        let steps = [(0, 0), (1, 0), (1, 1), (2, 1), (2, 2), (3, 2), (4, 2), (4, 3)];
        for (perfect, want) in [(false, ["##...", ".##..", "..###", "....#"]), (true, ["#....", ".#...", "..##.", "....#"])] {
            let mut d = doc(5, 4);
            let mut s = PixelStroke::begin(&mut d, paint(RED), Nib::new(1, false), perfect, "Pencil");
            for (x, y) in steps {
                s.to(&mut d, centre(x, y));
            }
            assert!(s.end(&mut d));
            assert_eq!(show(&d.active_layer().pixels), want, "perfect: {perfect}");
            assert_eq!(d.undo_depth(), 1);
        }
    }

    #[test]
    fn a_perfect_line_keeps_pixels_it_painted_before() {
        let mut d = doc(5, 5);
        let mut s = PixelStroke::begin(&mut d, paint(RED), Nib::new(1, false), true, "Pencil");
        // Across, back round, and over its own first pixels in a corner.
        for (x, y) in [(0, 1), (1, 1), (2, 1), (3, 1), (3, 2), (3, 3), (2, 3), (1, 3), (1, 2), (1, 1), (2, 1)] {
            s.to(&mut d, centre(x, y));
        }
        s.end(&mut d);
        assert_eq!(d.active_layer().pixels.get(1, 1), RED);
        assert_eq!(d.active_layer().pixels.get(3, 1), PX_ZERO);
    }

    #[test]
    fn nibs_sit_round_the_pointer() {
        assert_eq!(Nib::new(1, true).corner(vec2(3.9, 2.0)), (3, 2));
        assert_eq!(Nib::new(3, false).corner(centre(5, 5)), (4, 4));
        // An even nib has its middle on the nearest crossing of the grid.
        assert_eq!(Nib::new(2, false).corner(vec2(5.2, 5.8)), (4, 5));
        let count = |n: i32| Nib::new(n, true).covered().count();
        assert_eq!([count(1), count(2), count(3), count(4), count(5)], [1, 4, 5, 12, 21]);
    }

    #[test]
    fn strokes_wrap_and_mirror() {
        let mut d = doc(6, 4);
        d.wrap = [true, false];
        let mut s = PixelStroke::begin(&mut d, paint(RED), Nib::new(1, false), true, "Pencil");
        s.to(&mut d, centre(4, 1));
        s.to(&mut d, centre(7, 1));
        s.to(&mut d, centre(7, 9));
        s.end(&mut d);
        assert_eq!(show(&d.active_layer().pixels), ["......", "#...##", ".#....", ".#...."]);

        let mut d = doc(6, 3);
        d.symmetry = Symmetry { on: true, kind: SymmetryKind::LeftRight, ..Default::default() };
        let mut s = PixelStroke::begin(&mut d, paint(RED), Nib::new(1, false), true, "Pencil");
        s.to(&mut d, centre(0, 0));
        s.to(&mut d, centre(2, 2));
        s.end(&mut d);
        assert_eq!(show(&d.active_layer().pixels), ["#....#", ".#..#.", "..##.."]);
    }

    #[test]
    fn colours_come_out_exactly() {
        let mut d = doc(8, 4);
        let back = [0, 0, 0, 65535];
        let mut s = PixelStroke::begin(
            &mut d,
            Ink::Paint { front: RED, back: Some(back), pattern: Pattern::Checker },
            Nib::new(2, false),
            false,
            "Pencil",
        );
        s.to(&mut d, vec2(1.0, 1.0));
        s.to(&mut d, vec2(7.0, 1.0));
        s.end(&mut d);
        for x in 0..8 {
            assert_eq!(d.active_layer().pixels.get(x, 1), if x % 2 == 1 { RED } else { back });
        }
        let mut s = PixelStroke::begin(&mut d, Ink::Erase { pattern: Pattern::Solid }, Nib::new(1, false), false, "Eraser");
        s.to(&mut d, centre(3, 1));
        s.end(&mut d);
        assert_eq!(d.active_layer().pixels.get(3, 1), PX_ZERO);
        // Inside a selection only.
        d.set_selection(Some(Selection::from_rect(8, 4, IRect::new(0, 0, 2, 4))), "Select");
        let mut s = PixelStroke::begin(&mut d, Ink::Replace { from: back, to: BLUE }, Nib::new(3, false), false, "Replace");
        s.to(&mut d, centre(1, 1));
        assert!(s.end(&mut d));
        let row: Vec<Px> = (0..4).map(|x| d.active_layer().pixels.get(x, 1)).collect();
        assert_eq!(row, [BLUE, RED, back, PX_ZERO]);
        d.undo();
        assert_eq!(d.active_layer().pixels.get(0, 1), back);
    }

    #[test]
    fn shading_moves_along_the_ramp_once_a_stroke() {
        let ramp: Vec<Px> = [10u8, 90, 200].iter().map(|v| Rgba::from_u8(*v, *v, *v).to_px()).collect();
        let mut d = doc(4, 1);
        for (x, p) in [ramp[0], ramp[1], ramp[2], RED].into_iter().enumerate() {
            d.active_layer_mut().pixels.put(x as i32, 0, p);
        }
        let mut s = PixelStroke::begin(&mut d, Ink::Shade { ramp: ramp.clone(), up: true }, Nib::new(1, false), true, "Shade");
        s.to(&mut d, centre(0, 0));
        s.to(&mut d, centre(3, 0));
        s.to(&mut d, centre(0, 0));
        s.end(&mut d);
        let row = |d: &Document| (0..4).map(|x| d.active_layer().pixels.get(x, 0)).collect::<Vec<_>>();
        assert_eq!(row(&d), [ramp[1], ramp[2], ramp[2], RED]);
        let mut s = PixelStroke::begin(&mut d, Ink::Lighten { by: -0.1 }, Nib::new(1, false), true, "Shade");
        s.to(&mut d, centre(3, 0));
        s.end(&mut d);
        assert!(row(&d)[3][0] < RED[0]);
        // Giving up leaves no trace.
        let before = row(&d);
        let mut s = PixelStroke::begin(&mut d, Ink::Shade { ramp, up: false }, Nib::new(3, false), true, "Shade");
        s.to(&mut d, centre(1, 0));
        assert_ne!(row(&d), before);
        s.cancel(&mut d);
        assert_eq!(row(&d), before);
    }

    #[test]
    fn lines_with_shift_have_even_steps() {
        for (to, want) in [((10, 0), 0), ((11, 6), 2), ((12, 4), 3), ((-9, 9), 1), ((-3, 13), 4), ((2, -9), 4)] {
            let line = even_line((0, 0), to);
            let across: Vec<i32> = line.iter().map(|p| if i32::abs(to.0) >= i32::abs(to.1) { p.1 } else { p.0 }).collect();
            if want == 0 {
                assert!(across.iter().all(|v| *v == 0));
                continue;
            }
            assert_eq!(line.len() as i32 % want, 0, "{to:?}");
            for run in across.chunk_by(|a, b| a == b) {
                assert_eq!(run.len() as i32, want, "{to:?}");
            }
        }
        assert_eq!(line((0, 0), (0, 0)), [(0, 0)]);
        assert_eq!(line((3, 1), (0, 0)).len(), 4);
    }

    #[test]
    fn ovals_fill_their_box_and_are_even() {
        for w in 1..=24 {
            for h in 1..=24 {
                let r = IRect::new(5, 6, 5 + w, 6 + h);
                let rows = oval_rows(r);
                assert_eq!(rows.len() as i32, h);
                let widest = rows.iter().map(|r| r.2 - r.1).max().unwrap();
                assert_eq!(widest, w, "{w}×{h}");
                for (i, row) in rows.iter().enumerate() {
                    assert!(row.1 < row.2, "{w}×{h}: row {i} is empty");
                    assert_eq!((row.1, row.2), (rows[h as usize - 1 - i].1, rows[h as usize - 1 - i].2));
                }
                let edge = oval_edge(r);
                let unique: HashSet<_> = edge.iter().collect();
                assert_eq!(unique.len(), edge.len());
                assert!(edge.iter().all(|(x, y)| r.contains(*x, *y)));
            }
        }
        let mut layer = TileLayer::new(7, 7);
        oval_edge(IRect::new(0, 0, 7, 7)).iter().for_each(|(x, y)| layer.put(*x, *y, RED));
        assert_eq!(show(&layer), ["..###..", ".#...#.", "#.....#", "#.....#", "#.....#", ".#...#.", "..###.."]);
        assert_eq!(box_edge(IRect::new(0, 0, 4, 3)).len(), 10);
        assert_eq!(box_edge(IRect::new(0, 0, 1, 3)).len(), 3);
        assert_eq!(box_edge(IRect::new(0, 0, 3, 1)).len(), 3);
    }

    #[test]
    fn fills_are_exact() {
        let mut d = doc(9, 9);
        box_edge(IRect::new(1, 1, 8, 8)).iter().for_each(|(x, y)| d.active_layer_mut().pixels.put(*x, *y, RED));
        let ink = Ink::Paint { front: BLUE, back: None, pattern: Pattern::Solid };
        assert!(fill(&mut d, 4, 4, &ink, &PixelOptions::default()));
        let px = |d: &Document, x, y| d.active_layer().pixels.get(x, y);
        assert_eq!((px(&d, 2, 2), px(&d, 1, 1), px(&d, 0, 0)), (BLUE, RED, PX_ZERO));
        // Every pixel of the colour, touching or not.
        let all = PixelOptions { contiguous: false, ..Default::default() };
        d.active_layer_mut().pixels.put(0, 0, RED);
        assert!(fill(&mut d, 1, 1, &ink, &all));
        assert_eq!((px(&d, 0, 0), px(&d, 7, 7), px(&d, 8, 8)), (BLUE, BLUE, PX_ZERO));
        assert!(!fill(&mut d, -1, 3, &ink, &all));
    }

    #[test]
    fn dither_patterns_are_even() {
        for (dither, side) in [(Dither::Bayer2, 2), (Dither::Bayer4, 4), (Dither::Bayer8, 8)] {
            let mut all: Vec<f32> = (0..side * side).map(|i| dither.threshold(i % side, i / side)).collect();
            all.sort_by(f32::total_cmp);
            // Every step between nothing and everything comes once.
            for (i, t) in all.iter().enumerate() {
                assert!((t - (i as f32 + 0.5) / (side * side) as f32).abs() < 1e-6, "{dither:?}");
            }
        }
        let mut buf = TileLayer::new(64, 8);
        let opt = PixelOptions { dither: Dither::Bayer4, ..Default::default() };
        dither_gradient(&mut buf, IRect::new(0, 0, 64, 8), vec2(0.0, 0.0), vec2(64.0, 0.0), &[RED, BLUE], &opt);
        let blue = |x0: i32| (0..64).filter(|i| buf.get(x0 + i % 8, i / 8) == BLUE).count();
        let counts: Vec<usize> = (0..8).map(|i| blue(i * 8)).collect();
        assert!(counts.is_sorted() && counts[0] < 10 && counts[7] > 54, "{counts:?}");
        assert!((0..512).all(|i| [RED, BLUE].contains(&buf.get(i % 64, i / 64))));
    }

    #[test]
    fn outlines_go_round_or_inside() {
        let mut layer = TileLayer::new(7, 5);
        layer.fill_rect(IRect::new(2, 1, 5, 4), RED);
        let count = |l: &TileLayer| (0..35).filter(|i| l.get(i % 7, i / 7) == BLUE).count();
        assert_eq!(count(&outline(&layer, None, BLUE, false, false)), 12);
        assert_eq!(count(&outline(&layer, None, BLUE, false, true)), 16);
        assert_eq!(count(&outline(&layer, None, BLUE, true, false)), 8);
        let sel = Selection::from_rect(7, 5, IRect::new(0, 0, 3, 5));
        assert!(count(&outline(&layer, Some(&sel), BLUE, false, true)) < 16);
    }

    #[test]
    fn pictures_come_down_to_a_few_colours() {
        let mut layer = TileLayer::new(32, 32);
        for i in 0..32 * 32 {
            let v = (i % 32 * 8) as u8;
            layer.put(i % 32, i / 32, Rgba::from_u8(v, v, v).to_px());
        }
        let counts = colours_in([&layer].into_iter());
        assert_eq!((counts.len(), counts[0].1), (32, 32));
        assert_eq!(best_colours(&counts, 64).len(), 32, "all there are");
        let few = best_colours(&counts, 4);
        assert_eq!(few.len(), 4);
        assert!(few.is_sorted_by(|a, b| a.g <= b.g));
        let space = ColorSpace::srgb();
        let pair = [Rgba::BLACK, Rgba::WHITE];
        for how in Reduce::ALL {
            let out = reduce(&layer, None, &space, &pair, how);
            let white = |x0: i32| (0..8 * 32).filter(|i| out.get(x0 + i % 8, i / 8)[0] == 65535).count();
            assert_eq!(colours_in([&out].into_iter()).len(), 2);
            let (left, middle, right) = (white(0), white(14), white(24));
            assert!(left <= middle && middle <= right, "{how:?}: {left} {middle} {right}");
            if how != Reduce::Nearest {
                assert!((20..236).contains(&middle), "{how:?} mixes the two: {middle}");
            }
        }
        // Faint pixels go, and the rest are opaque.
        layer.put(0, 0, [100, 100, 100, 9000]);
        layer.put(1, 0, [100, 100, 100, 40000]);
        let out = reduce(&layer, None, &space, &pair, Reduce::Nearest);
        assert_eq!((out.get(0, 0), out.get(1, 0)[3]), (PX_ZERO, 65535));
    }

    #[test]
    fn shades_run_from_dark_to_light() {
        for base in [Rgba::rgb(0.8, 0.2, 0.1), Rgba::BLACK, Rgba::WHITE, Rgba::rgb(0.1, 0.6, 0.3)] {
            let ramp = shades(base, 5);
            let light: Vec<f32> = ramp.iter().map(|c| rgb_to_oklch([c.r, c.g, c.b])[0]).collect();
            assert!(ramp.len() == 5 && light.is_sorted(), "{light:?}");
        }
    }
}
