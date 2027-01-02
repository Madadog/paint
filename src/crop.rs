//! The frame that an image is cropped to: a box anywhere on the canvas,
//! turned if what is in it should be set straight.

use crate::document::Document;
use crate::resample::{Placement, Projection, Pyramid, Warp, proper_quad};
use crate::selection::Selection;
use crate::tilemap::Reframe;
use crate::tiles::{IRect, TileLayer};
use crate::vector::Affine;
use eframe::egui::{Vec2, vec2};
use serde::{Deserialize, Serialize};
use std::f32::consts::FRAC_PI_2;

/// The longest side a crop can have.
pub const LIMIT: f32 = 16384.0;

/// The corners of a box, by the side they are on across and down.
pub const CORNERS: [Vec2; 4] = [vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(1.0, 1.0), vec2(-1.0, 1.0)];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame {
    pub center: Vec2,
    pub size: Vec2,
    /// Radians, clockwise as seen on the canvas: its own top side runs
    /// that way.
    pub angle: f32,
}

impl Frame {
    pub fn of(rect: IRect) -> Frame {
        Frame::between(vec2(rect.x0 as f32, rect.y0 as f32), vec2(rect.x1 as f32, rect.y1 as f32))
    }

    pub fn between(a: Vec2, b: Vec2) -> Frame {
        Frame { center: (a + b) / 2.0, size: (b - a).abs(), angle: 0.0 }
    }

    /// As the transform tool's handles see it.
    pub fn placement(&self) -> Placement {
        Placement { pivot: Vec2::ZERO, center: self.center, scale: Vec2::splat(1.0), angle: self.angle }
    }

    /// A place on it, by how far across and down: a side is at -1 or 1.
    pub fn point(&self, at: Vec2) -> Vec2 {
        self.placement().to_doc(at * self.size / 2.0)
    }

    pub fn corners(&self) -> [Vec2; 4] {
        CORNERS.map(|c| self.point(c))
    }

    /// The size of the image it makes.
    pub fn pixels(&self) -> [i32; 2] {
        [self.size.x, self.size.y].map(|n| (n.round() as i32).max(1))
    }

    /// The same box with its sides on whole pixels, if it is not turned.
    pub fn whole(self) -> Frame {
        if self.angle != 0.0 {
            return self;
        }
        let (a, b) = (self.point(vec2(-1.0, -1.0)).round(), self.point(vec2(1.0, 1.0)).round());
        Frame::between(a, b.max(a + Vec2::splat(1.0)))
    }

    /// Made smaller about its middle until it is all on the canvas.
    pub fn shrunk(self, canvas: Vec2) -> Frame {
        let center = self.center.clamp(Vec2::ZERO, canvas);
        let corners = self.corners().map(|c| (center, c - self.center));
        Frame { center, size: self.size * most(&corners, canvas), ..self }
    }

    /// Moved until it is all on the canvas, or as well as can be.
    pub fn pushed_in(self, canvas: Vec2) -> Frame {
        let (mut by, corners) = (Vec2::ZERO, self.corners());
        for side in 0..2 {
            let low = corners.iter().map(|c| c[side]).fold(f32::INFINITY, f32::min);
            let high = corners.iter().map(|c| c[side]).fold(f32::NEG_INFINITY, f32::max);
            by[side] = if low < 0.0 { -low } else { (canvas[side] - high).min(0.0) };
        }
        Frame { center: self.center + by, ..self }.shrunk(canvas)
    }

    /// The largest box of some shape (so many times as wide as high) in it.
    pub fn shaped(self, ratio: f32) -> Frame {
        let wide = self.size.x.min(self.size.y * ratio);
        Frame { size: vec2(wide, wide / ratio), ..self }
    }

    /// One of its sides (`at` has them as [`Self::point`] does) or corners
    /// taken to a place, the opposite one staying or, `about` its middle,
    /// that. It keeps a `ratio` if it is to, and to a canvas.
    pub fn pulled(self, at: Vec2, to: Vec2, about: bool, ratio: Option<f32>, canvas: Option<Vec2>) -> Frame {
        let place = self.placement();
        let (fixed, reach) = if about { (self.center, 2.0) } else { (self.point(-at), 1.0) };
        let (ex, ey) = place.axes();
        let way = to - fixed;
        let mut size = self.size;
        if at.x != 0.0 {
            size.x = (way.dot(ex) * at.x * reach).max(1.0);
        }
        if at.y != 0.0 {
            size.y = (way.dot(ey) * at.y * reach).max(1.0);
        }
        if let Some(ratio) = ratio {
            // By a corner, by whichever side has been pulled further.
            let wide = match (at.x != 0.0, at.y != 0.0) {
                (true, false) => size.x,
                (false, true) => size.y * ratio,
                _ => size.x.max(size.y * ratio),
            };
            size = vec2(wide, wide / ratio);
        }
        // Its corners from what stays: the side pulled, and the other.
        let from = |size: Vec2| {
            let middle = if about { Vec2::ZERO } else { at / 2.0 };
            CORNERS.map(|c| (ex * ((middle.x + c.x / 2.0) * size.x), ey * ((middle.y + c.y / 2.0) * size.y)))
        };
        if let Some(canvas) = canvas {
            if ratio.is_some() {
                size *= most(&from(size).map(|(x, y)| (fixed, x + y)), canvas);
            } else {
                // One side after the other, from where it was.
                if at.x != 0.0 {
                    size.x *= most(&from(vec2(size.x, self.size.y)).map(|(x, y)| (fixed + y, x)), canvas);
                }
                if at.y != 0.0 {
                    size.y *= most(&from(size).map(|(x, y)| (fixed + x, y)), canvas);
                }
            }
        }
        size = size.max(Vec2::splat(1.0));
        let center = if about { fixed } else { fixed + ex * (at.x * size.x / 2.0) + ey * (at.y * size.y / 2.0) };
        Frame { center, size, ..self }
    }
}

/// How much of the ways that some places go can be gone, at most all, with
/// each still on a canvas.
fn most(ways: &[(Vec2, Vec2)], canvas: Vec2) -> f32 {
    let mut part = 1.0f32;
    for (from, way) in ways {
        for side in 0..2 {
            let room = if way[side] > 0.0 { canvas[side] - from[side] } else { -from[side] };
            if way[side].abs() > 1e-6 {
                part = part.min((room / way[side]).max(0.0));
            }
        }
    }
    part
}

/// How far a line is from being upright or level, whichever it is nearer.
pub fn off_straight(way: Vec2) -> f32 {
    let angle = way.angle();
    angle - (angle / FRAC_PI_2).round() * FRAC_PI_2
}

/// Four corners of something flat and rectangular as a picture shows it, in
/// the order of [`CORNERS`].
pub type Quad = [Vec2; 4];

/// Whether they are in that order, and make a shape that a rectangle can
/// look like.
pub fn sound(quad: &Quad) -> bool {
    let (a, b) = (quad[1] - quad[0], quad[3] - quad[0]);
    proper_quad(quad) && a.x * b.y > a.y * b.x
}

/// How far a lens is from the picture, for its diagonal, where that cannot
/// be told from the picture itself: as in a telephone or an ordinary camera.
const USUAL_LENS: f64 = 0.75;

/// How many times as wide as high the rectangle is that a picture shows with
/// its corners there, told by how it recedes (Zhang and He, 2006). The lens
/// is taken to have looked at the middle of the canvas.
pub fn true_ratio(quad: &Quad, canvas: Vec2) -> f32 {
    let size = canvas.length() as f64;
    let [m1, m2, m4, m3] = quad.map(|c| [(c.x - canvas.x / 2.0) as f64 / size, (c.y - canvas.y / 2.0) as f64 / size, 1.0]);
    let cross = |a: [f64; 3], b: [f64; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    // How much further off the other ends of the top and the left side are,
    // which gives the ways those sides run in space.
    let across = dot(cross(m1, m4), m3) / dot(cross(m2, m4), m3);
    let down = dot(cross(m1, m4), m2) / dot(cross(m3, m4), m2);
    let along = |k: f64, m: [f64; 3]| [k * m[0] - m1[0], k * m[1] - m1[1], k * m[2] - m1[2]];
    let (n2, n3) = (along(across, m2), along(down, m3));
    // They are at right angles for one lens only, unless one of them does
    // not recede at all.
    let lens = -(n2[0] * n3[0] + n2[1] * n3[1]) / (n2[2] * n3[2]);
    let told = n2[2].abs() > 0.02 && n3[2].abs() > 0.02 && (0.09..25.0).contains(&lens);
    let lens = if told { lens } else { USUAL_LENS * USUAL_LENS };
    let long = |n: [f64; 3]| ((n[0] * n[0] + n[1] * n[1]) / lens + n[2] * n[2]).sqrt();
    let ratio = (long(n2) / long(n3)) as f32;
    if ratio.is_finite() { ratio.clamp(0.02, 50.0) } else { 1.0 }
}

/// The size of the image they make with these proportions: none of what the
/// picture shows gets smaller.
pub fn flat_size(quad: &Quad, ratio: f32, most: f32) -> Vec2 {
    let long = |a: usize, b: usize| (quad[a] - quad[b]).length();
    let (wide, high) = (long(0, 1).max(long(3, 2)), long(0, 3).max(long(1, 2)));
    let size = if wide < high * ratio { vec2(high * ratio, high) } else { vec2(wide, wide / ratio) };
    (size * (most / size.max_elem()).min(1.0)).round().max(Vec2::splat(1.0))
}

/// A crop as it was done to one image, to be done to others.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cut {
    pub what: Piece,
    /// The size of the image that it was done to.
    pub of: [i32; 2],
    /// It is as many pixels from the corner in every image, and as many
    /// large. Otherwise it is the same part of each.
    pub pixels: bool,
    /// How many times as wide as high it is to be, whatever the image is.
    pub shape: Option<f32>,
    /// Pixels stay whole.
    pub hard: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Piece {
    Frame {
        center: [f32; 2],
        size: [f32; 2],
        angle: f32,
        /// It is moved, and made smaller if need be, to be all on the image.
        inside: bool,
    },
    /// Four corners seen aslant, and the size of what is in them, if it is
    /// not to be told from them.
    Aslant { quad: [[f32; 2]; 4], size: Option<[f32; 2]> },
}

impl Cut {
    /// Do it. Says why not if it cannot be done to this image.
    pub fn make(&self, doc: &mut Document) -> Result<(), &'static str> {
        const NOTHING: &str = "nothing would be left of the image";
        const LARGE: &str = "the image would be too large";
        let canvas = vec2(doc.width() as f32, doc.height() as f32);
        if self.of[0] < 1 || self.of[1] < 1 {
            return Err(NOTHING);
        }
        let share = if self.pixels { Vec2::splat(1.0) } else { canvas / vec2(self.of[0] as f32, self.of[1] as f32) };
        let shape = self.shape.filter(|r| (0.001..1000.0).contains(r));
        // What is this far off is nowhere near the image.
        let near = |p: Vec2| p.is_finite() && (p - canvas / 2.0).abs().max_elem() <= LIMIT + canvas.max_elem();
        let fits = |s: Vec2| s.min_elem() > 0.0 && s.max_elem() <= LIMIT;
        match &self.what {
            Piece::Frame { center, size, angle, inside } => {
                let frame = Frame { center: Vec2::from(*center) * share, size: Vec2::from(*size) * share, angle: *angle };
                if !near(frame.center) || !fits(frame.size) || !angle.is_finite() {
                    return Err(LARGE);
                }
                // It may have that shape but for its sides being whole pixels.
                let off = |r: &f32| (frame.size.x - frame.size.y * r).abs() > 1.0 + r;
                let frame = shape.filter(off).map_or(frame, |r| frame.shaped(r));
                let frame = if *inside { frame.pushed_in(canvas) } else { frame }.whole();
                let corners = frame.corners();
                let (low, high) = corners.iter().fold((corners[0], corners[0]), |(a, b), c| (a.min(*c), b.max(*c)));
                if high.x <= 0.0 || high.y <= 0.0 || low.x >= canvas.x || low.y >= canvas.y {
                    return Err(NOTHING);
                }
                doc.crop_to(&frame, self.hard);
                Ok(())
            }
            Piece::Aslant { quad, size } => {
                let quad = quad.map(|c| Vec2::from(c) * share);
                if !quad.iter().all(|c| near(*c)) || !sound(&quad) {
                    return Err("the four corners make no shape a rectangle could look like");
                }
                let size =
                    size.map(Vec2::from).unwrap_or_else(|| flat_size(&quad, shape.unwrap_or_else(|| true_ratio(&quad, canvas)), LIMIT));
                if !fits(size) {
                    return Err(LARGE);
                }
                doc.crop_flat(&quad, size, self.hard).map(|_| ()).ok_or(NOTHING)
            }
        }
    }
}

impl Document {
    /// Make the image what is in four corners, seen from straight above.
    /// Shapes, text and tilemaps become paint, and it says if there were any;
    /// none if the corners make no proper shape.
    pub fn crop_flat(&mut self, quad: &Quad, size: Vec2, hard: bool) -> Option<bool> {
        let size = size.round().max(Vec2::splat(1.0));
        let warp = Warp::Projected(Projection::flatten(*quad, size).filter(|_| sound(quad))?);
        let (w, h) = (size.x as i32, size.y as i32);
        self.checkpoint("Crop in perspective");
        let frame = self.state.frame;
        let mut drawn = false;
        for layer in &mut self.state.layers {
            layer.each_cel(frame, |cel| {
                drawn |= cel.vector.is_some() || cel.map.is_some();
                (cel.vector, cel.map) = (None, None);
            });
        }
        // Guides only go along with the whole of it.
        let (a, b) = ((quad[1] - quad[0] + quad[2] - quad[3]) / 2.0, (quad[3] - quad[0] + quad[2] - quad[1]) / 2.0);
        let det = a.x * b.y - a.y * b.x;
        let turn = Affine([b.y * size.x / det, -a.y * size.y / det, -b.x * size.x / det, a.x * size.y / det, 0.0, 0.0]);
        let middle = quad.iter().fold(Vec2::ZERO, |sum, c| sum + *c) / 4.0;
        let m = Affine::translate(-middle).then(&turn).then(&Affine::translate(size / 2.0));
        let layer = |p: &TileLayer| {
            let blank = TileLayer::new(w, h);
            Pyramid::of(p).map_or_else(|| blank.clone(), |block| block.place(&warp, &blank, hard).0)
        };
        let selected = |s: &Selection| Pyramid::of_selection(s).place_selection(&warp, w, h, hard);
        self.replace_pixels((w, h), Reframe::Lean, m, layer, selected);
        self.keep_all_to_palette();
        Some(drawn)
    }

    /// Make the image what is in a frame, turned to stand upright. What is
    /// `hard` keeps its pixels whole. False if that is what it is already.
    pub fn crop_to(&mut self, frame: &Frame, hard: bool) -> bool {
        let frame = frame.whole();
        let [w, h] = frame.pixels();
        if frame.angle == 0.0 {
            let from = frame.point(vec2(-1.0, -1.0)).round();
            let (dx, dy) = (-from.x as i32, -from.y as i32);
            if (w, h, dx, dy) == (self.width(), self.height(), 0, 0) {
                return false;
            }
            self.reframe("Crop", w, h, dx, dy);
            return true;
        }
        self.checkpoint("Crop and straighten");
        let middle = vec2(w as f32, h as f32) / 2.0;
        let turn = Placement { pivot: frame.center, center: middle, scale: Vec2::splat(1.0), angle: -frame.angle };
        let m = Affine::translate(-frame.center).then(&Affine::rotate(-frame.angle)).then(&Affine::translate(middle));
        let layer = |p: &TileLayer| {
            let blank = TileLayer::new(w, h);
            Pyramid::of(p).map_or_else(|| blank.clone(), |block| block.place(Warp::Placed(turn), &blank, hard).0)
        };
        let selected = |s: &Selection| Pyramid::of_selection(s).place_selection(Warp::Placed(turn), w, h, hard);
        self.replace_pixels((w, h), Reframe::Lean, m, layer, selected);
        self.keep_all_to_palette();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;

    const CANVAS: Vec2 = vec2(200.0, 100.0);

    fn on_canvas(f: &Frame) -> bool {
        f.corners().iter().all(|c| c.x > -0.01 && c.y > -0.01 && c.x < 200.01 && c.y < 100.01)
    }

    #[test]
    fn a_crop_is_done_again_to_other_images() {
        let image = |w, h| Document::new(1, "t", w, h, Some(Rgba::WHITE));
        let size = |d: &Document| (d.width(), d.height());
        let what = Piece::Frame { center: [50.0, 50.0], size: [100.0, 50.0], angle: 0.0, inside: true };
        let cut = Cut { what, of: [200, 100], pixels: false, shape: None, hard: false };
        let done = |cut: &Cut, w, h| {
            let mut d = image(w, h);
            cut.make(&mut d).map(|_| size(&d))
        };
        assert_eq!(done(&cut, 200, 100), Ok((100, 50)));
        // The same part of it, or as many pixels; or as large a square.
        assert_eq!(done(&cut, 400, 400), Ok((200, 200)));
        assert_eq!(done(&Cut { pixels: true, ..cut.clone() }, 400, 400), Ok((100, 50)));
        assert_eq!(done(&Cut { shape: Some(1.0), ..cut.clone() }, 400, 100), Ok((50, 50)));
        // Pixels that a small image does not have.
        assert!(done(&Cut { pixels: true, ..cut.clone() }, 20, 20).is_ok());
        let far = Piece::Frame { center: [500.0, 50.0], size: [100.0, 50.0], angle: 0.0, inside: false };
        assert!(done(&Cut { what: far, pixels: true, ..cut.clone() }, 200, 100).is_err());
        // Aslant: to a set size, or as large as it was.
        let quad = [[20.0, 10.0], [180.0, 20.0], [170.0, 90.0], [30.0, 80.0]];
        let flat = |size| Cut { what: Piece::Aslant { quad, size }, shape: Some(2.0), ..cut.clone() };
        assert_eq!(done(&flat(Some([60.0, 30.0])), 400, 200), Ok((60, 30)));
        let (one, two) = (done(&flat(None), 200, 100).unwrap(), done(&flat(None), 400, 200).unwrap());
        assert!((two.0 - one.0 * 2).abs() <= 1 && (two.1 - one.1 * 2).abs() <= 1, "{one:?} {two:?}");
    }

    #[test]
    fn pulling_keeps_the_other_side_and_to_the_canvas() {
        let f = Frame::between(vec2(50.0, 20.0), vec2(150.0, 80.0));
        let wider = f.pulled(vec2(1.0, 0.0), vec2(170.0, 3.0), false, None, Some(CANVAS));
        assert_eq!(wider, Frame::between(vec2(50.0, 20.0), vec2(170.0, 80.0)));
        let over = f.pulled(vec2(1.0, 1.0), vec2(290.0, 90.0), false, None, Some(CANVAS));
        assert_eq!(over, Frame::between(vec2(50.0, 20.0), vec2(200.0, 90.0)));
        // Without a canvas to keep to, beyond it.
        let over = f.pulled(vec2(1.0, 1.0), vec2(290.0, 90.0), false, None, None);
        assert_eq!(over, Frame::between(vec2(50.0, 20.0), vec2(290.0, 90.0)));
        // Square, by the corner; then by the top, about the middle.
        let square = f.pulled(vec2(-1.0, -1.0), vec2(80.0, 50.0), false, Some(1.0), Some(CANVAS));
        assert_eq!(square, Frame::between(vec2(80.0, 10.0), vec2(150.0, 80.0)));
        let up = f.pulled(vec2(0.0, -1.0), vec2(0.0, 10.0), true, Some(2.0), Some(CANVAS));
        assert_eq!(up, Frame::between(vec2(20.0, 10.0), vec2(180.0, 90.0)));
        // It does not turn inside out.
        assert_eq!(f.pulled(vec2(1.0, 0.0), vec2(10.0, 0.0), false, None, None).size, vec2(1.0, 60.0));
        // Turned, in every way.
        let turned = Frame { angle: 0.3, ..f }.shrunk(CANVAS);
        assert!(on_canvas(&turned) && turned.size.y > 40.0);
        for at in [vec2(1.0, 1.0), vec2(-1.0, 0.0), vec2(0.0, 1.0), vec2(1.0, -1.0)] {
            for (about, ratio) in [(false, None), (true, None), (false, Some(1.5)), (true, Some(0.5))] {
                let from = ratio.map_or(turned, |r| turned.shaped(r));
                let out = from.pulled(at, vec2(400.0 * at.x, 400.0 * at.y), about, ratio, Some(CANVAS));
                assert!(on_canvas(&out), "{at:?} {about} {ratio:?}: {:?}", out.corners());
                let still = if about { Vec2::ZERO } else { -at };
                assert!((out.point(still) - from.point(still)).length() < 0.01);
            }
        }
    }

    #[test]
    fn frames_fit_on_the_canvas() {
        let whole = Frame::between(Vec2::ZERO, CANVAS);
        assert_eq!(whole.shrunk(CANVAS), whole);
        let level = Frame { angle: 0.1, ..whole }.shrunk(CANVAS);
        assert!(on_canvas(&level) && (level.size.x / level.size.y - 2.0).abs() < 1e-3);
        // As large as it can be: a corner is on the edge.
        assert!(level.corners().iter().any(|c| c.y.abs() < 0.01));
        let f = Frame::between(vec2(-30.0, 60.0), vec2(20.0, 120.0)).pushed_in(CANVAS);
        assert_eq!(f, Frame::between(vec2(0.0, 40.0), vec2(50.0, 100.0)));
        assert_eq!(whole.shaped(1.0).size, vec2(100.0, 100.0));
        for (way, off) in [(vec2(10.0, 1.0), 0.0997), (vec2(-10.0, 1.0), -0.0997), (vec2(1.0, 10.0), -0.0997), (vec2(0.0, -3.0), 0.0)] {
            assert!((off_straight(way) - off).abs() < 1e-3, "{way:?}");
        }
    }

    #[test]
    fn a_leaning_box_is_set_straight() {
        // A red box that leans by 0.2, on white.
        let mut d = Document::new(1, "c", 200, 160, Some(Rgba::WHITE));
        let box_ = Frame { center: vec2(100.0, 80.0), size: vec2(80.0, 50.0), angle: 0.2 };
        let (ex, ey) = box_.placement().axes();
        for y in 0..160 {
            for x in 0..200 {
                let off = vec2(x as f32 + 0.5, y as f32 + 0.5) - box_.center;
                if off.dot(ex).abs() < 40.0 && off.dot(ey).abs() < 25.0 {
                    d.active_layer_mut().pixels.put(x, y, Rgba::rgb(1.0, 0.0, 0.0).to_px());
                }
            }
        }
        let ruler =
            crate::rulers::Ruler::new(crate::rulers::RulerKind::Guide, &[box_.point(vec2(-1.0, -1.0)), box_.point(vec2(1.0, -1.0))]);
        d.state.rulers.push(ruler);
        let around = Frame { size: vec2(100.0, 70.0), ..box_ };
        assert!(d.crop_to(&around, false));
        assert_eq!((d.width(), d.height()), (100, 70));
        // The box now stands 10 pixels in on every side.
        let p = &d.active_layer().pixels;
        for (x, y, on) in [(11, 11, true), (88, 58, true), (88, 11, true), (8, 35, false), (91, 35, false), (50, 8, false), (50, 61, false)]
        {
            assert_eq!(p.get(x, y)[3] > 60000, on, "{x}, {y}");
        }
        // White goes all the way to the edges, and the guide went along.
        assert_eq!(d.state.layers[0].pixels.get(0, 0), [65535; 4]);
        assert!((d.state.rulers[0].point(0) - vec2(10.0, 10.0)).length() < 0.01);
        assert!(d.undo() && d.width() == 200);

        // Without a turn, pixels are only moved; and the whole is no crop.
        assert!(!d.crop_to(&Frame::of(d.bounds()), false));
        let red = d.active_layer().pixels.get(100, 80);
        assert!(d.crop_to(&Frame::between(vec2(-10.0, 30.0), vec2(120.0, 100.0)), false));
        assert_eq!((d.width(), d.height(), d.active_layer().pixels.get(110, 50)), (130, 70, red));
    }

    /// A sheet as a lens so far from the picture (for its diagonal) sees it,
    /// turned about all three axes.
    fn seen(wide: f32, high: f32, turns: [f32; 3], lens: f32, canvas: Vec2) -> Quad {
        CORNERS.map(|c| {
            let (x, y) = (c.x * wide / 2.0, c.y * high / 2.0);
            let (s, k) = turns[0].sin_cos();
            let (x, y) = (x * k - y * s, x * s + y * k);
            let (s, k) = turns[1].sin_cos();
            let (x, z) = (x * k, x * s);
            let (s, k) = turns[2].sin_cos();
            let (y, z) = (y * k - z * s, y * s + z * k + 3.0);
            canvas / 2.0 + vec2(x + 0.2, y - 0.1) / z * lens * canvas.length()
        })
    }

    #[test]
    fn the_shape_of_a_page_is_told_from_how_it_recedes() {
        let canvas = vec2(1200.0, 900.0);
        for ratio in [0.5, 0.707, 1.0, 1.5, 3.0] {
            // From aslant, by any lens; level or head on, by the usual one.
            for (turns, lens) in
                [([0.1, 0.5, 0.4], 0.6), ([0.0, -0.6, 0.5], 1.4), ([0.0, 0.0, 0.7], 0.75), ([0.3, 0.0, 0.0], 0.75), ([0.0; 3], 2.0)]
            {
                let quad = seen(ratio, 1.0, turns, lens, canvas);
                let got = true_ratio(&quad, canvas);
                assert!((got / ratio - 1.0).abs() < 0.01, "{ratio} {turns:?} {lens}: {got}");
                assert!(sound(&quad));
            }
        }
        let quad = [vec2(0.0, 0.0), vec2(100.0, 0.0), vec2(100.0, 50.0), vec2(0.0, 50.0)];
        assert_eq!(flat_size(&quad, 2.0, 1e4), vec2(100.0, 50.0));
        assert_eq!(flat_size(&quad, 1.0, 1e4), vec2(100.0, 100.0));
        assert_eq!(flat_size(&quad, 4.0, 100.0), vec2(100.0, 25.0));
        assert!(!sound(&[quad[1], quad[0], quad[3], quad[2]]) && !sound(&[quad[0], quad[2], quad[1], quad[3]]));
    }

    #[test]
    fn a_page_seen_aslant_is_made_square() {
        let canvas = vec2(400.0, 300.0);
        let quad = seen(1.5, 1.0, [0.1, 0.5, 0.4], 0.75, canvas);
        // A page in quarters, each of its own colour, on black.
        let page = Projection::pin(Vec2::ZERO, vec2(60.0, 40.0), quad).unwrap();
        let colours = [Rgba::WHITE, Rgba::rgb(1.0, 0.0, 0.0), Rgba::rgb(0.0, 1.0, 0.0), Rgba::rgb(0.0, 0.0, 1.0)];
        let at = |p: Vec2| colours[(p.x > 30.0) as usize + 2 * (p.y > 20.0) as usize];
        let mut d = Document::new(1, "c", 400, 300, Some(Rgba::BLACK));
        for (x, y) in (0..300).flat_map(|y| (0..400).map(move |x| (x, y))) {
            if let Some((p, _)) = page.to_source(vec2(x as f32 + 0.5, y as f32 + 0.5))
                && (0.0..60.0).contains(&p.x)
                && (0.0..40.0).contains(&p.y)
            {
                d.active_layer_mut().pixels.put(x, y, at(p).to_px());
            }
        }
        d.add_vector_layer();
        let size = flat_size(&quad, true_ratio(&quad, canvas), 1e4);
        assert!((size.x / size.y - 1.5).abs() < 0.02, "{size:?}");
        assert_eq!(d.crop_flat(&quad, size, false), Some(true));
        assert_eq!((d.width(), d.height()), (size.x as i32, size.y as i32));
        let out = crate::composite::flatten_to_layer(d.source());
        for (x, y) in (1..30).flat_map(|y| (1..30).map(move |x| (x as f32 / 30.0, y as f32 / 30.0))) {
            if (x - 0.5).abs() < 0.03 || (y - 0.5).abs() < 0.03 {
                continue;
            }
            assert_eq!(out.get((x * size.x) as i32, (y * size.y) as i32), at(vec2(x * 60.0, y * 40.0)).to_px(), "{x} {y}");
        }
        d.undo();
        assert_eq!((d.width(), d.height()), (400, 300));
        assert!(d.crop_flat(&[quad[0], quad[2], quad[1], quad[3]], size, false).is_none());
    }
}
