//! Gradient fills: one colour running into another along a line, or
//! outwards from a point.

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
}

impl Shape {
    pub const ALL: [Shape; 2] = [Shape::Linear, Shape::Radial];

    pub fn name(self) -> &'static str {
        match self {
            Shape::Linear => "Linear",
            Shape::Radial => "Radial",
        }
    }
}

/// What the foreground colour runs into.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Fade {
    ToBackground,
    ToTransparent,
}

impl Fade {
    pub const ALL: [Fade; 2] = [Fade::ToBackground, Fade::ToTransparent];

    pub fn name(self) -> &'static str {
        match self {
            Fade::ToBackground => "Foreground to background",
            Fade::ToTransparent => "Foreground to transparent",
        }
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
        }
    }
}

impl GradientOptions {
    /// The colours a gradient runs between, given the tool colours.
    pub fn ends(&self, fg: Rgba, bg: Rgba) -> (Rgba, Rgba) {
        let (from, to) = match self.fade {
            Fade::ToBackground => (Rgba { a: 1.0, ..fg }, Rgba { a: 1.0, ..bg }),
            Fade::ToTransparent => (Rgba { a: 1.0, ..fg }, Rgba { a: 0.0, ..fg }),
        };
        if self.reverse { (to, from) } else { (from, to) }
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
pub struct Ramp {
    colours: Vec<Pf>,
}

impl Ramp {
    /// From one colour to another, both as the colour pickers give them
    /// (sRGB); either may be transparent.
    pub fn new(from: Rgba, to: Rgba, mix: Mix, space: &ColorSpace) -> Ramp {
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let solid = |c: Rgba| Rgba { a: 1.0, ..c };
        let (lab_from, lab_to) = (oklab(from), oklab(to));
        let (own_from, own_to) = (space.color_from_srgb(solid(from)), space.color_from_srgb(solid(to)));
        let colours = (0..=STEPS)
            .map(|i| {
                let t = i as f32 / STEPS as f32;
                let colour = match mix {
                    Mix::Plain => Rgba::rgb(lerp(own_from.r, own_to.r, t), lerp(own_from.g, own_to.g, t), lerp(own_from.b, own_to.b, t)),
                    // The ends are the colours exactly, not what a trip
                    // through OKLab makes of them.
                    Mix::Perceptual if i == 0 => own_from,
                    Mix::Perceptual if i == STEPS => own_to,
                    Mix::Perceptual => {
                        let [r, g, b] = from_oklab([0, 1, 2].map(|k| lerp(lab_from[k], lab_to[k], t)));
                        space.color_from_srgb(Rgba::rgb(r, g, b))
                    }
                };
                colour.premul(lerp(from.a, to.a, t))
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
        }
    }

    /// The least and most that [`Self::along`] can be within a rectangle.
    fn range(&self, r: IRect) -> (f32, f32) {
        let (x0, y0, x1, y1) = (r.x0 as f32, r.y0 as f32, r.x1 as f32, r.y1 as f32);
        let corners = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| self.along(x, y));
        let most = corners.into_iter().fold(f32::MIN, f32::max);
        let least = match self.shape {
            Shape::Linear => corners.into_iter().fold(f32::MAX, f32::min),
            // Nearest the middle is the nearest point of the rectangle.
            Shape::Radial => self.along(self.from.x.clamp(x0, x1), self.from.y.clamp(y0, y1)),
        };
        (least, most)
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
                if part == whole {
                    let (least, most) = self.range(whole);
                    if most <= 0.0 {
                        return before.clone();
                    }
                    if least >= 1.0 {
                        return after.clone();
                    }
                }
                // What a tile holds outside the rectangle stays as it is.
                let mut tile = match old.tile(tx, ty) {
                    Some(tile) if part != whole => Box::new(*tile),
                    _ => Box::new([PX_ZERO; TILE_AREA]),
                };
                for y in part.y0..part.y1 {
                    for x in part.x0..part.x1 {
                        tile[tile_index(x, y)] = f_to_px(self.ramp.at(self.along(x as f32 + 0.5, y as f32 + 0.5)));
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
        let g = Gradient { shape: Shape::Linear, from: vec2(100.0, 0.0), to: vec2(300.0, 0.0), ramp: ramp() };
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
        let g = Gradient { shape: Shape::Linear, from: vec2(100.0, 100.0), to: vec2(200.0, 200.0), ramp: ramp() };
        let mut buf = TileLayer::new(400, 300);
        let all = buf.bounds();
        g.render(&mut buf, all);
        assert_eq!(buf.get(120, 180), buf.get(180, 120));
        assert_eq!((buf.get(10, 10), buf.get(250, 250)), (black, white));

        // Radial: rings round the start, the full colour from the end outwards.
        let g = Gradient { shape: Shape::Radial, from: vec2(200.0, 150.0), to: vec2(200.0, 250.0), ramp: ramp() };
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
        let g = Gradient { shape: Shape::Linear, from: vec2(5.0, 5.0), to: vec2(5.0, 5.0), ramp: ramp() };
        let mut buf = TileLayer::new(100, 100);
        let all = buf.bounds();
        g.render(&mut buf, all);
        assert_eq!((buf.get(0, 0), buf.get(99, 99)), (white, white));
    }
}
