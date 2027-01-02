//! Gradient fills: colours running into one another along a line, outwards
//! from a point, or round it.

use crate::blend::BlendMode;
use crate::color::{PX_ZERO, Pf, Rgba, f_to_px, lerp_pf, oklch_to_rgb, rgb_to_oklch};
use crate::colorspace::ColorSpace;
use crate::tiles::{IRect, TILE_AREA, TILE_SHIFT, TileData, TileLayer, tile_index, tile_rect};
use eframe::egui::Vec2;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// The way a gradient spreads from where the drag began.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Shape {
    /// In bands across the line that was dragged.
    Linear,
    /// In rings round the point the drag began at.
    Radial,
    /// Sweeping round that point like the hand of a clock, starting from
    /// the line that was dragged.
    Conical,
    /// In bands like linear, and the same again on the other side of the
    /// starting point.
    Reflected,
}

impl Shape {
    pub const ALL: [Shape; 4] = [Shape::Linear, Shape::Radial, Shape::Conical, Shape::Reflected];

    pub fn name(self) -> &'static str {
        match self {
            Shape::Linear => "Linear",
            Shape::Radial => "Radial",
            Shape::Conical => "Conical",
            Shape::Reflected => "Mirrored",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Shape::Linear => "Bands across the line you drag",
            Shape::Radial => "Rings round the point where the drag begins",
            Shape::Conical => "Sweeps round the point where the drag begins, starting along the line you drag",
            Shape::Reflected => "Bands across the line you drag, and the same again behind its start",
        }
    }
}

/// Which colours a gradient is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Fade {
    ToBackground,
    ToTransparent,
    /// One of the saved gradients, with as many colours as it likes.
    Saved,
}

impl Fade {
    pub fn name(self) -> &'static str {
        match self {
            Fade::ToBackground => "Foreground to background",
            Fade::ToTransparent => "Foreground to transparent",
            Fade::Saved => "Saved gradient",
        }
    }
}

/// What happens past the end of the line that was dragged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Repeat {
    /// The end colours carry on.
    #[default]
    Once,
    /// It starts again from the beginning.
    Again,
    /// It runs back the way it came, and so on.
    BackAndForth,
}

impl Repeat {
    pub const ALL: [Repeat; 3] = [Repeat::Once, Repeat::Again, Repeat::BackAndForth];

    pub fn name(self) -> &'static str {
        match self {
            Repeat::Once => "Once",
            Repeat::Again => "Repeat",
            Repeat::BackAndForth => "Back and forth",
        }
    }

    /// Where on the gradient a point that is `t` along lies.
    #[inline]
    fn wrap(self, t: f32) -> f32 {
        match self {
            Repeat::Once => t,
            Repeat::Again => t.rem_euclid(1.0),
            Repeat::BackAndForth => {
                let u = t.rem_euclid(2.0);
                if u > 1.0 { 2.0 - u } else { u }
            }
        }
    }
}

/// One colour of a gradient and where along it that colour is reached.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stop {
    /// `0..=1`.
    pub at: f32,
    /// As the colour pickers give it (sRGB); may be see-through.
    pub colour: Rgba,
}

/// The most colours one gradient may have.
pub const MAX_STOPS: usize = 128;

/// A gradient's colours: a named list of stops, kept to be used again.
#[derive(Clone, Debug, PartialEq)]
pub struct Stops {
    pub name: String,
    pub stops: Vec<Stop>,
}

impl Stops {
    pub fn new(name: &str, colours: &[(f32, u32)]) -> Stops {
        let stops = colours
            .iter()
            .map(|&(at, rgba)| {
                let [r, g, b, a] = rgba.to_be_bytes().map(|c| c as f32 / 255.0);
                Stop { at, colour: Rgba { r, g, b, a } }
            })
            .collect();
        Stops { name: name.to_owned(), stops }
    }

    /// The gradients a new set-up starts with.
    pub fn builtin() -> Vec<Stops> {
        vec![
            Stops::new(
                "Rainbow",
                &[
                    (0.0, 0xe5_3b_3b_ff),
                    (0.2, 0xf2_a1_2e_ff),
                    (0.4, 0xf4_e0_4d_ff),
                    (0.6, 0x4c_b8_5c_ff),
                    (0.8, 0x3a_7b_d5_ff),
                    (1.0, 0x8e_4f_c6_ff),
                ],
            ),
            Stops::new("Sunset", &[(0.0, 0x1b_14_3f_ff), (0.35, 0x8a_2b_6b_ff), (0.65, 0xf0_6a_3c_ff), (1.0, 0xff_e0_8a_ff)]),
            Stops::new(
                "Fire",
                &[(0.0, 0x00_00_00_ff), (0.3, 0xb0_1a_0a_ff), (0.6, 0xf5_8a_1f_ff), (0.85, 0xff_e8_6b_ff), (1.0, 0xff_ff_ff_ff)],
            ),
            Stops::new("Sea", &[(0.0, 0x05_1c_3b_ff), (0.5, 0x1a_8f_a8_ff), (1.0, 0xd8_f6_e4_ff)]),
            Stops::new(
                "Steel",
                &[(0.0, 0x2c_30_36_ff), (0.3, 0xc9_cf_d6_ff), (0.5, 0x6a_72_7c_ff), (0.75, 0xf2_f4_f6_ff), (1.0, 0x55_5c_66_ff)],
            ),
            Stops::new("Glow", &[(0.0, 0xff_ff_ff_ff), (0.4, 0xff_f0_a0_b0), (1.0, 0xff_c0_40_00)]),
        ]
    }

    /// The stops in the order they come along the gradient, and at least
    /// two of them.
    pub fn in_order(&self) -> Vec<Stop> {
        let mut stops: Vec<Stop> = self
            .stops
            .iter()
            .take(MAX_STOPS)
            .map(|s| Stop { at: if s.at.is_finite() { s.at.clamp(0.0, 1.0) } else { 0.0 }, ..*s })
            .collect();
        stops.sort_by(|a, b| a.at.total_cmp(&b.at));
        match stops.len() {
            0 => vec![Stop { at: 0.0, colour: Rgba::BLACK }, Stop { at: 1.0, colour: Rgba::WHITE }],
            1 => vec![Stop { at: 0.0, ..stops[0] }, Stop { at: 1.0, ..stops[0] }],
            _ => stops,
        }
    }

    /// The colour a share `t` of the way along, as a colour picker would
    /// show it: what a new stop put there starts out as.
    pub fn colour_at(&self, t: f32, mix: Mix) -> Rgba {
        let [r, g, b, a] = Ramp::from_stops(&self.in_order(), mix, &ColorSpace::srgb()).at(t);
        if a <= 0.0 { Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 } } else { Rgba { r: r / a, g: g / a, b: b / a, a } }
    }
}

/// How the colours in between are found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Mix {
    Plain,
    Perceptual,
}

impl Mix {
    pub const ALL: [Mix; 2] = [Mix::Perceptual, Mix::Plain];

    pub fn name(self) -> &'static str {
        match self {
            Mix::Plain => "Plain",
            Mix::Perceptual => "Perceptual",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Mix::Plain => "Mixes the image's own numbers, as layers and brushes do. Opposite colours pass through grey.",
            Mix::Perceptual => "Mixes in OKLab, where equal steps look equal: even in lightness, and livelier in between.",
        }
    }
}

/// How the gradient tool is set up.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GradientOptions {
    pub shape: Shape,
    pub fade: Fade,
    pub mix: Mix,
    pub opacity: f32,
    /// Start with what the gradient would otherwise end in.
    pub reverse: bool,
    pub blend: BlendMode,
    pub repeat: Repeat,
}

impl Default for GradientOptions {
    fn default() -> Self {
        Self {
            shape: Shape::Linear,
            fade: Fade::ToBackground,
            mix: Mix::Perceptual,
            opacity: 1.0,
            reverse: false,
            blend: BlendMode::Normal,
            repeat: Repeat::Once,
        }
    }
}

impl GradientOptions {
    /// The colours a gradient made of the tool colours runs between.
    pub fn ends(&self, fg: Rgba, bg: Rgba) -> (Rgba, Rgba) {
        let (from, to) = match self.fade {
            Fade::ToBackground | Fade::Saved => (Rgba { a: 1.0, ..fg }, Rgba { a: 1.0, ..bg }),
            Fade::ToTransparent => (Rgba { a: 1.0, ..fg }, Rgba { a: 0.0, ..fg }),
        };
        if self.reverse { (to, from) } else { (from, to) }
    }

    /// The gradient's colours in order: the saved gradient's if that is
    /// what is asked for and there is one, otherwise from the tool colours.
    pub fn stops(&self, fg: Rgba, bg: Rgba, saved: Option<&Stops>) -> Vec<Stop> {
        match saved.filter(|_| self.fade == Fade::Saved) {
            Some(saved) => {
                let mut stops = saved.in_order();
                if self.reverse {
                    stops.reverse();
                    stops.iter_mut().for_each(|s| s.at = 1.0 - s.at);
                }
                stops
            }
            None => {
                let (from, to) = self.ends(fg, bg);
                vec![Stop { at: 0.0, colour: from }, Stop { at: 1.0, colour: to }]
            }
        }
    }
}

fn oklab(c: Rgba) -> [f32; 3] {
    let [l, chroma, hue] = rgb_to_oklch([c.r, c.g, c.b]);
    let (sin, cos) = (hue * std::f32::consts::TAU).sin_cos();
    [l, chroma * cos, chroma * sin]
}

fn from_oklab([l, a, b]: [f32; 3]) -> [f32; 3] {
    let chroma = a.hypot(b);
    let hue = if chroma < 1e-6 { 0.0 } else { (b.atan2(a) / std::f32::consts::TAU).rem_euclid(1.0) };
    oklch_to_rgb([l, chroma, hue])
}

/// The steps a ramp is worked out at; in between it is a straight line.
const STEPS: usize = 1024;

/// The colours along a gradient, ready to look up: premultiplied, in the
/// colour space of the image they are for.
#[derive(Debug)]
pub struct Ramp {
    colours: Vec<Pf>,
}

impl Ramp {
    /// From one colour to another, both as the colour pickers give them
    /// (sRGB); either may be transparent.
    #[cfg(test)]
    pub fn new(from: Rgba, to: Rgba, mix: Mix, space: &ColorSpace) -> Ramp {
        Ramp::from_stops(&[Stop { at: 0.0, colour: from }, Stop { at: 1.0, colour: to }], mix, space)
    }

    /// Through any number of colours, each reached at its own place along
    /// the way. `stops` are in order; before the first and after the last
    /// the colour stays as it is there.
    pub fn from_stops(stops: &[Stop], mix: Mix, space: &ColorSpace) -> Ramp {
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let Some(first) = stops.first() else { return Ramp { colours: vec![[0.0; 4]; STEPS + 1] } };
        let lab: Vec<[f32; 3]> = stops.iter().map(|s| oklab(s.colour)).collect();
        let own: Vec<Rgba> = stops.iter().map(|s| space.color_from_srgb(Rgba { a: 1.0, ..s.colour })).collect();
        let mut next = 1;
        let colours = (0..=STEPS)
            .map(|i| {
                let t = i as f32 / STEPS as f32;
                // The stretch this step lies in runs from stop `next - 1` to
                // stop `next`; two stops at one place make a hard edge.
                while next < stops.len() - 1 && stops[next].at <= t {
                    next += 1;
                }
                let (a, b) = (next.min(stops.len()) - 1, next.min(stops.len() - 1));
                let span = stops[b].at - stops[a].at;
                let u = if t <= first.at || a == b {
                    0.0
                } else if span <= 1e-6 || t >= stops[b].at {
                    1.0
                } else {
                    (t - stops[a].at) / span
                };
                let colour = match mix {
                    Mix::Plain => Rgba::rgb(lerp(own[a].r, own[b].r, u), lerp(own[a].g, own[b].g, u), lerp(own[a].b, own[b].b, u)),
                    // At a stop, and between two stops of one colour, it is
                    // that colour exactly, not what a trip through OKLab
                    // makes of it.
                    Mix::Perceptual if u == 0.0 || stops[a].colour == stops[b].colour => own[a],
                    Mix::Perceptual if u == 1.0 => own[b],
                    Mix::Perceptual => {
                        let [r, g, b] = from_oklab([0, 1, 2].map(|k| lerp(lab[a][k], lab[b][k], u)));
                        space.color_from_srgb(Rgba::rgb(r, g, b))
                    }
                };
                colour.premul(lerp(stops[a].colour.a, stops[b].colour.a, u))
            })
            .collect();
        Ramp { colours }
    }

    /// The colour a share `t` of the way along.
    #[inline]
    pub fn at(&self, t: f32) -> Pf {
        let x = t.clamp(0.0, 1.0) * STEPS as f32;
        let i = (x as usize).min(STEPS - 1);
        lerp_pf(self.colours[i], self.colours[i + 1], x - i as f32)
    }
}

/// A gradient laid out on an image.
pub struct Gradient {
    pub shape: Shape,
    /// Where it starts, and where it has run its course.
    pub from: Vec2,
    pub to: Vec2,
    pub repeat: Repeat,
    pub ramp: Ramp,
}

impl Gradient {
    /// How far along the gradient a point is: 0 where it starts, 1 where
    /// it ends; less or more beyond those.
    #[inline]
    fn along(&self, x: f32, y: f32) -> f32 {
        let d = self.to - self.from;
        let length = d.length_sq();
        if length < 1e-9 {
            return 1.0;
        }
        let p = Vec2::new(x, y) - self.from;
        match self.shape {
            Shape::Linear => p.dot(d) / length,
            Shape::Radial => (p.length_sq() / length).sqrt(),
            Shape::Reflected => (p.dot(d) / length).abs(),
            // The turn from the line dragged to the point, as a share of
            // a full circle, clockwise as the screen shows it.
            Shape::Conical => ((d.x * p.y - d.y * p.x).atan2(p.dot(d)) / std::f32::consts::TAU).rem_euclid(1.0),
        }
    }

    /// The colour at a point.
    #[inline]
    pub fn colour(&self, x: f32, y: f32) -> Pf {
        self.ramp.at(self.repeat.wrap(self.along(x, y)))
    }

    /// Whether a rectangle lies wholly before the gradient's start
    /// (`Some(false)`) or wholly past its end (`Some(true)`), and so is
    /// all one colour.
    fn flat(&self, r: IRect) -> Option<bool> {
        if self.repeat != Repeat::Once || self.shape == Shape::Conical {
            return None;
        }
        let (x0, y0, x1, y1) = (r.x0 as f32, r.y0 as f32, r.x1 as f32, r.y1 as f32);
        let corners = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| self.along(x, y));
        let most = corners.into_iter().fold(f32::MIN, f32::max);
        let least = match self.shape {
            Shape::Linear => corners.into_iter().fold(f32::MAX, f32::min),
            // Nearest the middle is the nearest point of the rectangle.
            Shape::Radial => self.along(self.from.x.clamp(x0, x1), self.from.y.clamp(y0, y1)),
            // Nearest the line through the start is a corner, unless that
            // line crosses the rectangle.
            Shape::Reflected => {
                let d = self.to - self.from;
                let side = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| (Vec2::new(x, y) - self.from).dot(d));
                let crossed = side.iter().any(|s| *s <= 0.0) && side.iter().any(|s| *s >= 0.0);
                if crossed { 0.0 } else { corners.into_iter().fold(f32::MAX, f32::min) }
            }
            Shape::Conical => return None,
        };
        if most <= 0.0 {
            Some(false)
        } else if least >= 1.0 {
            Some(true)
        } else {
            None
        }
    }

    /// Paint the gradient into `rect` of a buffer. Tiles that lie wholly
    /// before its start or past its end are one colour, and share one tile.
    pub fn render(&self, buf: &mut TileLayer, rect: IRect) {
        let rect = rect.intersect(buf.bounds());
        if rect.is_empty() {
            return;
        }
        let flat = |c: Pf| {
            let px = f_to_px(c);
            (px[3] != 0).then(|| Arc::new([px; TILE_AREA]))
        };
        let (before, after) = (flat(self.ramp.at(0.0)), flat(self.ramp.at(1.0)));
        let coords: Vec<(i32, i32)> = ((rect.y0 >> TILE_SHIFT)..=((rect.y1 - 1) >> TILE_SHIFT))
            .flat_map(|ty| ((rect.x0 >> TILE_SHIFT)..=((rect.x1 - 1) >> TILE_SHIFT)).map(move |tx| (tx, ty)))
            .collect();
        let old = &*buf;
        let tiles: Vec<Option<Arc<TileData>>> = coords
            .par_iter()
            .map(|&(tx, ty)| {
                let whole = tile_rect(tx, ty);
                let part = whole.intersect(rect);
                if part == whole
                    && let Some(past) = self.flat(whole)
                {
                    return if past { after.clone() } else { before.clone() };
                }
                // What a tile holds outside the rectangle stays as it is.
                let mut tile = match old.tile(tx, ty) {
                    Some(tile) if part != whole => Box::new(*tile),
                    _ => Box::new([PX_ZERO; TILE_AREA]),
                };
                for y in part.y0..part.y1 {
                    for x in part.x0..part.x1 {
                        tile[tile_index(x, y)] = f_to_px(self.colour(x as f32 + 0.5, y as f32 + 0.5));
                    }
                }
                tile.iter().any(|p| p[3] != 0).then(|| Arc::from(tile))
            })
            .collect();
        for (&(tx, ty), tile) in coords.iter().zip(tiles) {
            buf.set_tile(tx, ty, tile);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::colorspace::Standard;
    use eframe::egui::vec2;

    const RED: Rgba = Rgba::rgb(1.0, 0.0, 0.0);
    const BLUE: Rgba = Rgba::rgb(0.0, 0.0, 1.0);

    fn close(a: Pf, b: Pf, by: f32) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() <= by)
    }

    #[test]
    fn ramps_start_and_end_on_the_colours_given() {
        let srgb = ColorSpace::srgb();
        for mix in Mix::ALL {
            let ramp = Ramp::new(RED, BLUE, mix, &srgb);
            assert_eq!(ramp.at(0.0), [1.0, 0.0, 0.0, 1.0], "{mix:?}");
            assert_eq!(ramp.at(1.0), [0.0, 0.0, 1.0, 1.0], "{mix:?}");
            assert_eq!(ramp.at(-3.0), ramp.at(0.0));
            assert_eq!(ramp.at(7.0), ramp.at(1.0));
            // Smooth all the way: no step is more than a sliver.
            let mut last = ramp.at(0.0);
            for i in 1..=4000 {
                let c = ramp.at(i as f32 / 4000.0);
                assert!(close(c, last, 0.002), "{mix:?} jumps at {i}: {last:?} to {c:?}");
                last = c;
            }
        }
        // Plain is half of each in the middle; perceptual keeps it brighter
        // and more of a colour than that muddy purple.
        let plain = Ramp::new(RED, BLUE, Mix::Plain, &srgb).at(0.5);
        assert!(close(plain, [0.5, 0.0, 0.5, 1.0], 1e-3), "{plain:?}");
        let nice = Ramp::new(RED, BLUE, Mix::Perceptual, &srgb).at(0.5);
        assert!(nice[0] > 0.5 && nice[2] > 0.5 && nice[3] == 1.0, "{nice:?}");
        // Black to white is even in lightness, which plain mixing is not.
        let grey = Ramp::new(Rgba::BLACK, Rgba::WHITE, Mix::Perceptual, &srgb).at(0.5);
        assert!((grey[0] - grey[1]).abs() < 2e-3 && (grey[1] - grey[2]).abs() < 2e-3, "{grey:?}");
        assert!((0.36..0.42).contains(&grey[0]), "{grey:?}");

        // Fading out keeps the colour and loses only its strength.
        let options = GradientOptions { fade: Fade::ToTransparent, ..Default::default() };
        let (from, to) = options.ends(RED, BLUE);
        for mix in Mix::ALL {
            let ramp = Ramp::new(from, to, mix, &srgb);
            assert_eq!((ramp.at(0.0), ramp.at(1.0)), ([1.0, 0.0, 0.0, 1.0], [0.0; 4]));
            assert!(close(ramp.at(0.25), [0.75, 0.0, 0.0, 0.75], 1e-3), "{mix:?}: {:?}", ramp.at(0.25));
        }
        let reversed = GradientOptions { reverse: true, ..options }.ends(RED, BLUE);
        assert_eq!(reversed, (to, from));
        assert_eq!(GradientOptions::default().ends(RED, Rgba { a: 0.3, ..BLUE }), (RED, BLUE));

        // In another colour space the ends are those colours in that space.
        let p3 = ColorSpace::standard(Standard::DisplayP3);
        let ramp = Ramp::new(RED, BLUE, Mix::Perceptual, &p3);
        let red = p3.color_from_srgb(RED);
        assert!(close(ramp.at(0.0), [red.r, red.g, red.b, 1.0], 1e-6));
        assert!((ramp.at(0.0)[0] - 0.9175).abs() < 2e-3);
    }

    #[test]
    fn ramps_pass_through_every_stop() {
        let srgb = ColorSpace::srgb();
        let (black, white) = ([0.0, 0.0, 0.0, 1.0], [1.0; 4]);
        let stops = Stops::new("t", &[(0.0, 0xff0000ff), (0.25, 0x00ff00ff), (1.0, 0x0000ffff)]);
        for mix in Mix::ALL {
            let ramp = Ramp::from_stops(&stops.in_order(), mix, &srgb);
            assert_eq!(ramp.at(0.0), [1.0, 0.0, 0.0, 1.0], "{mix:?}");
            assert_eq!(ramp.at(0.25), [0.0, 1.0, 0.0, 1.0], "{mix:?}");
            assert_eq!(ramp.at(1.0), [0.0, 0.0, 1.0, 1.0], "{mix:?}");
        }
        let plain = Ramp::from_stops(&stops.in_order(), Mix::Plain, &srgb);
        assert!(close(plain.at(0.125), [0.5, 0.5, 0.0, 1.0], 1e-3), "{:?}", plain.at(0.125));
        assert!(close(plain.at(0.625), [0.0, 0.5, 0.5, 1.0], 1e-3), "{:?}", plain.at(0.625));
        let green = stops.colour_at(0.25, Mix::Perceptual);
        assert_eq!((green.r, green.g, green.b, green.a), (0.0, 1.0, 0.0, 1.0));

        // Given out of order they are put in order, and outside the first
        // and last the colour stays what it is there.
        let inner = Stops::new("t", &[(0.75, 0xffffffff), (0.25, 0x000000ff)]);
        let ramp = Ramp::from_stops(&inner.in_order(), Mix::Plain, &srgb);
        assert_eq!((ramp.at(0.0), ramp.at(0.2), ramp.at(0.8), ramp.at(1.0)), (black, black, white, white));
        assert!(close(ramp.at(0.5), [0.5, 0.5, 0.5, 1.0], 2e-3));

        // Two stops at one place are a hard edge.
        let hard = Stops::new("t", &[(0.0, 0x000000ff), (0.5, 0x000000ff), (0.5, 0xffffffff), (1.0, 0xffffffff)]);
        for mix in Mix::ALL {
            let ramp = Ramp::from_stops(&hard.in_order(), mix, &srgb);
            assert_eq!((ramp.at(0.25), ramp.at(0.499), ramp.at(0.501), ramp.at(0.75)), (black, black, white, white), "{mix:?}");
        }

        // See-through stops fade the colour out without muddying it.
        let glow = Stops::new("t", &[(0.0, 0xff0000ff), (1.0, 0xff000000)]);
        assert!(close(Ramp::from_stops(&glow.in_order(), Mix::Perceptual, &srgb).at(0.5), [0.5, 0.0, 0.0, 0.5], 1e-3));
        let clear = glow.colour_at(1.0, Mix::Plain);
        assert_eq!(clear.a, 0.0);

        // Too few stops still make a gradient, and odd numbers are tamed.
        assert_eq!(Stops { name: String::new(), stops: Vec::new() }.in_order().len(), 2);
        let one = Stops::new("t", &[(0.3, 0x336699ff)]).in_order();
        assert!(one.len() == 2 && one[0].colour == one[1].colour && (one[0].at, one[1].at) == (0.0, 1.0));
        let wild =
            Stops { name: String::new(), stops: vec![Stop { at: f32::NAN, colour: RED }, Stop { at: 7.0, colour: BLUE }] }.in_order();
        assert_eq!((wild[0].at, wild[1].at), (0.0, 1.0));
        for g in Stops::builtin() {
            assert!(g.stops.len() >= 2 && g.in_order() == g.stops && !g.name.is_empty(), "{}", g.name);
        }

        // The tool uses a saved gradient only when set to, and can turn it round.
        let tool = GradientOptions::default();
        assert_eq!(tool.stops(RED, BLUE, Some(&stops)), vec![Stop { at: 0.0, colour: RED }, Stop { at: 1.0, colour: BLUE }]);
        let saved = GradientOptions { fade: Fade::Saved, ..tool };
        assert_eq!(saved.stops(RED, BLUE, Some(&stops)), stops.stops);
        assert_eq!(saved.stops(RED, BLUE, None).len(), 2);
        let turned = GradientOptions { reverse: true, ..saved }.stops(RED, BLUE, Some(&stops));
        assert_eq!(turned.iter().map(|s| s.at).collect::<Vec<_>>(), [0.0, 0.75, 1.0]);
        assert_eq!((turned[0].colour, turned[2].colour), (stops.stops[2].colour, stops.stops[0].colour));
    }

    #[test]
    fn gradients_sweep_mirror_and_repeat() {
        let ramp = || Ramp::new(Rgba::BLACK, Rgba::WHITE, Mix::Plain, &ColorSpace::srgb());
        let white = Rgba::WHITE.to_px();
        let lay = |g: &Gradient| {
            let mut buf = TileLayer::new(400, 300);
            let all = buf.bounds();
            g.render(&mut buf, all);
            buf
        };
        let grey = |buf: &TileLayer, x, y| buf.get(x, y)[0] as i32;

        // Conical: round the start like a clock hand, from the line dragged.
        let g = Gradient { shape: Shape::Conical, from: vec2(200.0, 150.0), to: vec2(300.0, 150.0), repeat: Repeat::Once, ramp: ramp() };
        let buf = lay(&g);
        assert!(grey(&buf, 300, 152) < 1000 && grey(&buf, 300, 147) > 64000);
        for ((x, y), want) in [((200, 250), 16384), ((100, 150), 32768), ((200, 50), 49152)] {
            assert!((grey(&buf, x, y) - want).abs() < 400, "{x},{y}: {}", grey(&buf, x, y));
        }
        // How far it was dragged makes no difference, only which way.
        let far = lay(&Gradient { to: vec2(390.0, 150.0), ..Gradient { ramp: ramp(), ..g } });
        assert_eq!(far.get(120, 40), buf.get(120, 40));

        // Mirrored: the same on both sides of the start, flat beyond the ends.
        let g = Gradient { shape: Shape::Reflected, from: vec2(200.0, 0.0), to: vec2(300.0, 0.0), repeat: Repeat::Once, ramp: ramp() };
        let buf = lay(&g);
        assert_eq!(buf.get(250, 10), buf.get(149, 10));
        assert!(grey(&buf, 200, 10) < 700 && (grey(&buf, 250, 10) - 33100).abs() < 300);
        assert_eq!((buf.get(320, 10), buf.get(80, 10), buf.get(0, 299)), (white, white, white));
        assert!(Arc::ptr_eq(buf.tile_arc(0, 0).unwrap(), buf.tile_arc(0, 3).unwrap()));
        assert!(!Arc::ptr_eq(buf.tile_arc(3, 0).unwrap(), buf.tile_arc(3, 1).unwrap()));

        // Repeating starts again; back and forth turns round instead.
        let g = Gradient { shape: Shape::Linear, from: vec2(0.0, 0.0), to: vec2(100.0, 0.0), repeat: Repeat::Again, ramp: ramp() };
        let buf = lay(&g);
        assert_eq!((buf.get(50, 5), buf.get(50, 5)), (buf.get(150, 5), buf.get(350, 290)));
        assert!(grey(&buf, 99, 5) > 64000 && grey(&buf, 100, 5) < 1000 && grey(&buf, 399, 5) > 64000);
        let buf = lay(&Gradient { repeat: Repeat::BackAndForth, ..g });
        assert_eq!((buf.get(150, 5), buf.get(250, 5)), (buf.get(49, 5), buf.get(50, 5)));
        assert!(grey(&buf, 99, 5) > 64000 && grey(&buf, 100, 5) > 64000 && grey(&buf, 199, 5) < 1000 && grey(&buf, 200, 5) < 1000);
        // Rings repeat too.
        let rings =
            lay(&Gradient { shape: Shape::Radial, from: vec2(200.0, 150.0), to: vec2(240.0, 150.0), repeat: Repeat::Again, ramp: ramp() });
        assert!((grey(&rings, 220, 150) - grey(&rings, 260, 150)).abs() < 300 && (grey(&rings, 220, 150) - 33600).abs() < 900);
    }

    #[test]
    fn a_gradient_goes_down_as_one_stroke_inside_the_selection() {
        use crate::composite::sample_merged;
        use crate::document::{Document, StrokeMode};
        use crate::selection::Selection;

        let mut d = Document::new(1, "x", 200, 100, Some(Rgba::WHITE));
        d.set_selection(Some(Selection::from_rect(200, 100, IRect::new(50, 20, 150, 80))), "Select");
        let depth = d.undo_depth();
        let lay = |d: &mut Document, opacity: f32| {
            let options = GradientOptions::default();
            let (from, to) = options.ends(Rgba::BLACK, Rgba::BLACK);
            let gradient = Gradient {
                shape: Shape::Linear,
                from: vec2(0.0, 0.0),
                to: vec2(200.0, 0.0),
                repeat: Repeat::Once,
                ramp: Ramp::new(from, to, options.mix, &d.state.space),
            };
            d.begin_stroke(StrokeMode::Paint(options.blend), opacity, "Gradient");
            let area = d.selection().unwrap().bounds();
            gradient.render(&mut d.overlay.as_mut().unwrap().buf, area);
            d.damage(area);
            area
        };
        // While it is being dragged out it shows, but is not yet part of the image.
        lay(&mut d, 1.0);
        assert_eq!(sample_merged(d.source(), 100, 50), [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(sample_merged(d.source(), 20, 50), [1.0; 4]);
        assert_eq!((d.undo_depth(), d.active_layer().pixels.is_blank()), (depth, true));
        d.cancel_stroke();
        assert_eq!(sample_merged(d.source(), 100, 50), [1.0; 4]);
        assert_eq!(d.undo_depth(), depth);

        // Let go, it is one step, at the tool's opacity, and only where selected.
        let area = lay(&mut d, 0.5);
        d.end_stroke(area);
        assert_eq!((d.undo_depth(), d.undo_label()), (depth + 1, Some("Gradient")));
        let layer = &d.active_layer().pixels;
        assert_eq!(layer.content_bounds(), IRect::new(50, 20, 150, 80));
        let px = layer.get(100, 50);
        assert!(px[0] == 0 && (px[3] as i32 - 32768).abs() < 3, "{px:?}");
        let seen = sample_merged(d.source(), 100, 50);
        assert!((seen[0] - 0.5).abs() < 1e-3 && seen[3] == 1.0, "{seen:?}");
        assert!(d.undo());
        assert!(d.active_layer().pixels.is_blank());
    }

    #[test]
    fn gradients_cover_what_they_are_asked_to() {
        let ramp = || Ramp::new(Rgba::BLACK, Rgba::WHITE, Mix::Plain, &ColorSpace::srgb());
        let mut buf = TileLayer::new(400, 300);
        let g = Gradient { shape: Shape::Linear, from: vec2(100.0, 0.0), to: vec2(300.0, 0.0), repeat: Repeat::Once, ramp: ramp() };
        let all = buf.bounds();
        g.render(&mut buf, all);
        let black = Rgba::BLACK.to_px();
        let white = Rgba::WHITE.to_px();
        assert_eq!((buf.get(0, 0), buf.get(99, 299), buf.get(300, 150), buf.get(399, 0)), (black, black, white, white));
        // Halfway along it is halfway between, whatever the row.
        for y in [0, 137, 299] {
            let mid = buf.get(200, y);
            assert!((mid[0] as i32 - 32850).abs() < 200 && mid[3] == 65535, "{mid:?}");
        }
        // It only ever gets lighter along the way.
        assert!((1..400).all(|x| buf.get(x, 20)[0] >= buf.get(x - 1, 20)[0]));
        // The flat parts before and after share a tile each.
        let shared = |a: (i32, i32), b: (i32, i32)| Arc::ptr_eq(buf.tile_arc(a.0, a.1).unwrap(), buf.tile_arc(b.0, b.1).unwrap());
        assert!(shared((0, 0), (0, 3)) && shared((5, 0), (5, 3)) && !shared((0, 0), (5, 0)) && !shared((2, 0), (2, 1)));

        // At an angle, the bands lie square to the line dragged.
        let g = Gradient { shape: Shape::Linear, from: vec2(100.0, 100.0), to: vec2(200.0, 200.0), repeat: Repeat::Once, ramp: ramp() };
        let mut buf = TileLayer::new(400, 300);
        let all = buf.bounds();
        g.render(&mut buf, all);
        assert_eq!(buf.get(120, 180), buf.get(180, 120));
        assert_eq!((buf.get(10, 10), buf.get(250, 250)), (black, white));

        // Radial: rings round the start, the full colour from the end outwards.
        let g = Gradient { shape: Shape::Radial, from: vec2(200.0, 150.0), to: vec2(200.0, 250.0), repeat: Repeat::Once, ramp: ramp() };
        let mut buf = TileLayer::new(400, 300);
        let all = buf.bounds();
        g.render(&mut buf, all);
        assert_eq!((buf.get(10, 10), buf.get(350, 150), buf.get(200, 260)), (white, white, white));
        assert!(buf.get(200, 150)[0] < 600);
        // The same distance from the middle is the same grey, in any direction.
        assert_eq!((buf.get(250, 150), buf.get(250, 150)), (buf.get(149, 150), buf.get(200, 200)));
        let half = buf.get(250, 150)[0] as i32;
        assert!((half - 33100).abs() < 300, "{half}");

        // Only the rectangle asked for is touched, and a fade leaves the
        // far side empty.
        let options = GradientOptions { fade: Fade::ToTransparent, ..Default::default() };
        let (from, to) = options.ends(RED, BLUE);
        let g = Gradient {
            shape: Shape::Linear,
            from: vec2(0.0, 0.0),
            to: vec2(128.0, 0.0),
            repeat: Repeat::Once,
            ramp: Ramp::new(from, to, Mix::Plain, &ColorSpace::srgb()),
        };
        let mut buf = TileLayer::new(400, 300);
        buf.put(399, 299, white);
        g.render(&mut buf, IRect::new(10, 10, 390, 290));
        assert_eq!((buf.get(5, 100), buf.get(395, 100), buf.get(399, 299)), (PX_ZERO, PX_ZERO, white));
        assert!(buf.get(10, 100)[3] > 60000 && buf.get(127, 100)[3] < 400);
        assert_eq!(buf.get(200, 100), PX_ZERO);
        assert!(buf.tile(3, 1).is_none() && buf.tile(1, 1).is_some());
        // Painted again somewhere else, what was there before is replaced.
        let g = Gradient { from: vec2(390.0, 0.0), to: vec2(262.0, 0.0), ..g };
        g.render(&mut buf, IRect::new(10, 10, 390, 290));
        assert_eq!(buf.get(20, 100), PX_ZERO);
        assert!(buf.get(389, 100)[3] > 60000);
        // A drag that went nowhere has no direction: it is all the end colour.
        let g = Gradient { shape: Shape::Linear, from: vec2(5.0, 5.0), to: vec2(5.0, 5.0), repeat: Repeat::Once, ramp: ramp() };
        let mut buf = TileLayer::new(100, 100);
        let all = buf.bounds();
        g.render(&mut buf, all);
        assert_eq!((buf.get(0, 0), buf.get(99, 99)), (white, white));
    }
}
