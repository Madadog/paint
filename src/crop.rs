//! The frame that an image is cropped to: a box anywhere on the canvas,
//! turned if what is in it should be set straight.

use crate::document::Document;
use crate::resample::{Dense, Placement, Pyramid, Warp};
use crate::selection::Selection;
use crate::tilemap::Reframe;
use crate::tiles::{IRect, TileLayer};
use crate::vector::Affine;
use eframe::egui::{Vec2, vec2};
use std::f32::consts::FRAC_PI_2;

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

impl Document {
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
            let from = p.content_bounds();
            let blank = TileLayer::new(w, h);
            if from.is_empty() { blank } else { Pyramid::new(from, Dense::from_layer(p, from)).place(Warp::Placed(turn), &blank, hard).0 }
        };
        let selected = |s: &Selection| {
            let from = s.bounds();
            Pyramid::new(from, Dense::from_selection(s, from)).place_selection(Warp::Placed(turn), w, h, hard)
        };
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
}
