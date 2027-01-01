//! What a font's shapes look like: their outlines, and the pictures that
//! fonts of emoji have in their place.

use crate::blend::{BlendMode, blend};
use crate::brush::own::Picture;
use crate::color::{PF_ZERO, Pf};
use crate::tiles::IRect;
use crate::vector::{Affine, Edges};
use eframe::egui::{Vec2, vec2};
use harfrust::font::glyph::bitmap::Pixels;
use harfrust::font::glyph::color::{Brush, Color, ColorStop, CompositeMode, Extend, PaintSink};
use harfrust::font::glyph::outline::{DrawMemory, DrawOptions, PathSink};
use harfrust::{Font, GlyphId};
use read_fonts::types::{BoundingBox, Matrix};

/// The largest side of a picture made for a letter.
const LARGEST: f32 = 1024.0;

/// Takes the lines and curves of an outline and makes straight pieces of
/// them, `unit` times as large as the font has them.
struct Flat {
    unit: f32,
    tolerance: f32,
    at: Vec2,
    contour: Vec<Vec2>,
    contours: Vec<Vec<Vec2>>,
}

impl Flat {
    // Fonts measure upwards from the baseline, images downwards.
    fn place(&self, x: f32, y: f32) -> Vec2 {
        vec2(x * self.unit, -y * self.unit)
    }

    fn end(&mut self) {
        let mut contour = std::mem::take(&mut self.contour);
        // An outline ends where it began: once is enough.
        if contour.len() > 1 && (contour[0] - contour[contour.len() - 1]).length_sq() <= 1e-6 {
            contour.pop();
        }
        if contour.len() > 2 {
            self.contours.push(contour);
        }
    }

    fn bend(&mut self, b: Vec2, c: Vec2, to: Vec2, bend: f32) {
        let from = self.at;
        let steps = ((0.75 * bend / self.tolerance).sqrt().ceil() as usize).clamp(1, 64);
        for k in 1..steps {
            let t = k as f32 / steps as f32;
            let u = 1.0 - t;
            self.contour.push(from * (u * u * u) + b * (3.0 * u * u * t) + c * (3.0 * u * t * t) + to * (t * t * t));
        }
        self.contour.push(to);
        self.at = to;
    }
}

impl PathSink for Flat {
    fn move_to(&mut self, x: f32, y: f32) {
        self.end();
        self.at = self.place(x, y);
        self.contour.push(self.at);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.at = self.place(x, y);
        self.contour.push(self.at);
    }

    fn quad_to(&mut self, bx: f32, by: f32, x: f32, y: f32) {
        let (a, b, c) = (self.at, self.place(bx, by), self.place(x, y));
        // The same curve with two control points.
        self.bend(a + (b - a) * (2.0 / 3.0), c + (b - c) * (2.0 / 3.0), c, (a - b * 2.0 + c).length() * 2.0 / 3.0);
    }

    fn curve_to(&mut self, bx: f32, by: f32, cx: f32, cy: f32, x: f32, y: f32) {
        let (a, b, c, d) = (self.at, self.place(bx, by), self.place(cx, cy), self.place(x, y));
        self.bend(b, c, d, (a - b * 2.0 + c).length().max((b - c * 2.0 + d).length()));
    }

    fn close(&mut self) {
        self.end();
    }
}

/// The outlines of one of a font's shapes, from where it starts, `unit`
/// pixels to one of the font's units, and no piece further than `tolerance`
/// from the curve it stands for.
pub fn outline(font: &Font, glyph: GlyphId, unit: f32, tolerance: f32) -> Vec<Vec<Vec2>> {
    let mut flat = Flat { unit, tolerance, at: Vec2::ZERO, contour: Vec::new(), contours: Vec::new() };
    if let Some(shape) = font.outline_glyphs().get(glyph)
        && let Err(e) = shape.draw(&DrawOptions::new(), DrawMemory::Scratch, &mut flat)
    {
        log::warn!("a letter cannot be drawn: {e:?}");
        return Vec::new();
    }
    flat.end();
    let mut contours = flat.contours;
    // Fonts of one kind draw their letters clockwise and of another
    // anticlockwise. Turned all one way, letters that overlap add
    // up instead of cutting holes in each other.
    let area = |c: &Vec<Vec2>| (0..c.len()).map(|i| c[i].x * c[(i + 1) % c.len()].y - c[(i + 1) % c.len()].x * c[i].y).sum::<f32>();
    if contours.iter().map(area).sum::<f32>() < 0.0 {
        contours.iter_mut().for_each(|c| c.reverse());
    }
    contours
}

/// The picture a font has for a shape, if it has one, good for letters of
/// `ppem` pixels, and the matrix that takes its pixels to where they belong
/// about the start of the letter, as parts of its size.
pub fn picture(font: &Font, glyph: GlyphId, ppem: f32) -> Option<(Picture, Affine)> {
    let em = font.units_per_em().max(1) as f32;
    painted(font, glyph, ppem, em).or_else(|| stored(font, glyph, ppem, em))
}

/// One kept as a picture.
fn stored(font: &Font, glyph: GlyphId, ppem: f32, em: f32) -> Option<(Picture, Affine)> {
    let found = font.bitmap_strikes().select_bitmap(glyph, Some(ppem))?;
    let (w, h, px) = match found.pixels() {
        Pixels::Png(bytes) => {
            let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).ok()?.to_rgba8();
            (image.width(), image.height(), image.pixels().map(|p| p.0).collect::<Vec<_>>())
        }
        Pixels::Bgra(data) => {
            let whole = |p: [u8; 4]| {
                let back = |c: u8| (c as u32 * 255 / (p[3] as u32).max(1)).min(255) as u8;
                [back(p[2]), back(p[1]), back(p[0]), p[3]]
            };
            let all = (0..data.height()).flat_map(|y| (0..data.width()).map(move |x| (x, y)));
            (data.width(), data.height(), all.map(|(x, y)| data.pixel(x, y).map_or([0; 4], whole)).collect())
        }
        // Letters in black and white, which their outlines do better.
        Pixels::Mask(_) => return None,
    };
    if w == 0 || h == 0 || w as f32 > LARGEST * 2.0 || h as f32 > LARGEST * 2.0 {
        return None;
    }
    let room = found.extents();
    let fit = vec2(room.width / w as f32, room.height / h as f32) / em;
    let map = Affine::scale(fit.x, fit.y).then(&Affine::translate(vec2(room.x_bearing, -room.y_bearing) / em));
    Some(with_edge(Picture { w: w as usize, h: h as usize, px }, map))
}

/// The same with clear pixels round it, so that what is beyond its edge is
/// never its other side.
fn with_edge(picture: Picture, map: Affine) -> (Picture, Affine) {
    let edge = (picture.w.max(picture.h) / 24).max(2);
    let (w, h) = (picture.w + 2 * edge, picture.h + 2 * edge);
    let mut px = vec![[0; 4]; w * h];
    for (y, row) in picture.px.chunks_exact(picture.w).enumerate() {
        let from = (y + edge) * w + edge;
        px[from..from + picture.w].copy_from_slice(row);
    }
    (Picture { w, h, px }, Affine::translate(Vec2::splat(-(edge as f32))).then(&map))
}

/// One made of outlines filled with colours and gradients.
fn painted(font: &Font, glyph: GlyphId, ppem: f32, em: f32) -> Option<(Picture, Affine)> {
    let found = font.color_glyphs();
    let found = found.get(glyph)?;
    let room = found.extents().ok().filter(|r| r.width > 0.0 && r.height > 0.0)?;
    let long = room.width.max(room.height);
    let k = (ppem / em).min(LARGEST / long);
    let (w, h) = ((room.width * k).ceil().max(1.0) as usize, (room.height * k).ceil().max(1.0) as usize);
    let palettes = font.palettes();
    let mut canvas = Canvas {
        font,
        colours: palettes.get(0).map_or(&[][..], |p| p.colors()),
        w,
        h,
        // From the font's units to pixels.
        maps: vec![Affine([k, 0.0, 0.0, -k, -room.x_bearing * k, room.y_bearing * k])],
        clips: Vec::new(),
        layers: vec![vec![PF_ZERO; w * h]],
    };
    if let Err(e) = found.paint(&mut canvas) {
        log::warn!("a letter in colour cannot be drawn: {e:?}");
        return None;
    }
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let whole = |p: &Pf| if p[3] > 0.0 { [byte(p[0] / p[3]), byte(p[1] / p[3]), byte(p[2] / p[3]), byte(p[3])] } else { [0; 4] };
    let px = canvas.layers.first()?.iter().map(whole).collect();
    let map = Affine::translate(vec2(room.x_bearing, -room.y_bearing) * k).then(&Affine::scale(1.0 / (k * em), 1.0 / (k * em)));
    Some(with_edge(Picture { w, h, px }, map))
}

/// Where a letter in colour is painted.
struct Canvas<'a> {
    font: &'a Font,
    colours: &'a [Color],
    w: usize,
    h: usize,
    maps: Vec<Affine>,
    /// How much of each pixel may be painted; the last one counts.
    clips: Vec<Vec<f32>>,
    layers: Vec<Vec<Pf>>,
}

impl Canvas<'_> {
    fn map(&self) -> Affine {
        self.maps.last().copied().unwrap_or(Affine::IDENTITY)
    }

    /// Nothing is painted outside these lines from now on.
    fn clip(&mut self, lines: &[Vec<Vec2>]) {
        let map = self.map();
        let mut edges = Edges::default();
        for line in lines {
            edges.polygon(&line.iter().map(|p| map.apply(*p)).collect::<Vec<_>>());
        }
        let mut cover = vec![0.0; self.w * self.h];
        let (w, before) = (self.w, self.clips.last());
        edges.cover(IRect::new(0, 0, self.w as i32, self.h as i32), |y, row| {
            let from = y as usize * w;
            for (i, c) in row.iter().enumerate() {
                cover[from + i] = c * before.map_or(1.0, |b| b[from + i]);
            }
        });
        self.clips.push(cover);
    }

    /// A colour of the font's palette, premultiplied. The last number there
    /// is stands for the colour of the text: here it is black.
    fn colour(&self, index: u16, alpha: f32) -> Pf {
        let Some(c) = self.colours.get(index as usize) else { return [0.0, 0.0, 0.0, if index == u16::MAX { alpha } else { 0.0 }] };
        let a = c.alpha as f32 / 255.0 * alpha.clamp(0.0, 1.0);
        [c.red, c.green, c.blue].map(|v| v as f32 / 255.0 * a).into_iter().chain([a]).enumerate().fold(PF_ZERO, |mut out, (i, v)| {
            out[i] = v;
            out
        })
    }

    /// Colours along a line, 256 from one end to the other.
    fn ramp(&self, stops: &[ColorStop]) -> Vec<Pf> {
        let mut stops: Vec<(f32, Pf)> = stops.iter().map(|s| (s.offset, self.colour(s.palette_index, s.alpha))).collect();
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (Some(first), Some(last)) = (stops.first().copied(), stops.last().copied()) else { return vec![PF_ZERO] };
        let at = |t: f32| {
            let next = stops.partition_point(|s| s.0 <= t);
            match next {
                0 => first.1,
                n if n == stops.len() => last.1,
                n => {
                    let ((a, from), (b, to)) = (stops[n - 1], stops[n]);
                    let k = (t - a) / (b - a).max(1e-6);
                    [0, 1, 2, 3].map(|c| from[c] + (to[c] - from[c]) * k)
                }
            }
        };
        (0..256).map(|i| at(i as f32 / 255.0)).collect()
    }

    /// Paint all that may be painted, each place as `colour` says.
    fn lay(&mut self, colour: impl Fn(Vec2) -> Pf) {
        let Some(back) = self.map().inverse() else { return };
        let (w, clip) = (self.w, self.clips.last());
        let Some(layer) = self.layers.last_mut() else { return };
        for (i, p) in layer.iter_mut().enumerate() {
            let cover = clip.map_or(1.0, |c| c[i]);
            if cover <= 0.0 {
                continue;
            }
            let place = vec2((i % w) as f32 + 0.5, (i / w) as f32 + 0.5);
            *p = blend(*p, colour(back.apply(place)).map(|v| v * cover), BlendMode::Normal, false);
        }
    }
}

/// The colour a way along a ramp, beyond whose ends it goes on as told.
fn along(ramp: &[Pf], t: f32, extend: Extend) -> Pf {
    let t = match extend {
        Extend::Repeat => t.rem_euclid(1.0),
        Extend::Reflect => 1.0 - (t.rem_euclid(2.0) - 1.0).abs(),
        _ => t.clamp(0.0, 1.0),
    };
    ramp[((t * 255.0).round() as usize).min(ramp.len() - 1)]
}

/// How far between two circles a place is: of the circles in between that
/// run through it, the last that is there at all.
fn between_circles(p: Vec2, (c0, r0): (Vec2, f32), (c1, r1): (Vec2, f32)) -> Option<f32> {
    let (d, dr, p) = (c1 - c0, r1 - r0, p - c0);
    let (a, b, c) = (d.length_sq() - dr * dr, p.dot(d) + r0 * dr, p.length_sq() - r0 * r0);
    let there = |t: f32| (t.is_finite() && r0 + t * dr >= 0.0).then_some(t);
    if a.abs() < 1e-4 {
        return there(c / (2.0 * b));
    }
    let root = b * b - a * c;
    if root < 0.0 {
        return None;
    }
    let (one, other) = ((b + root.sqrt()) / a, (b - root.sqrt()) / a);
    there(one.max(other)).or_else(|| there(one.min(other)))
}

impl PaintSink for Canvas<'_> {
    fn push_transform(&mut self, m: Matrix<f32>) {
        let map = Affine([m.xx, m.yx, m.xy, m.yy, m.dx, m.dy]).then(&self.map());
        self.maps.push(map);
    }

    fn pop_transform(&mut self) {
        self.maps.pop();
    }

    fn push_clip_glyph(&mut self, glyph: GlyphId) {
        // In the font's own units, the right way up again.
        let fine = 0.1 / self.map().stretch().max(1e-6);
        let mut lines = outline(self.font, glyph, 1.0, fine);
        lines.iter_mut().flatten().for_each(|p| p.y = -p.y);
        self.clip(&lines);
    }

    fn push_clip_box(&mut self, b: BoundingBox<f32>) {
        self.clip(&[vec![vec2(b.x_min, b.y_min), vec2(b.x_max, b.y_min), vec2(b.x_max, b.y_max), vec2(b.x_min, b.y_max)]]);
    }

    fn pop_clip(&mut self) {
        self.clips.pop();
    }

    fn fill(&mut self, brush: Brush<'_>) {
        match brush {
            Brush::Solid { palette_index, alpha } => {
                let colour = self.colour(palette_index, alpha);
                self.lay(|_| colour);
            }
            Brush::LinearGradient { p0, p1, color_stops, extend } => {
                let ramp = self.ramp(color_stops);
                let (from, way) = (vec2(p0.x, p0.y), vec2(p1.x - p0.x, p1.y - p0.y));
                let k = 1.0 / way.length_sq().max(1e-12);
                self.lay(|p| along(&ramp, (p - from).dot(way) * k, extend));
            }
            Brush::RadialGradient { c0, r0, c1, r1, color_stops, extend } => {
                let ramp = self.ramp(color_stops);
                let (a, b) = ((vec2(c0.x, c0.y), r0), (vec2(c1.x, c1.y), r1));
                self.lay(|p| between_circles(p, a, b).map_or(PF_ZERO, |t| along(&ramp, t, extend)));
            }
            Brush::SweepGradient { c0, start_angle, end_angle, color_stops, extend } => {
                let ramp = self.ramp(color_stops);
                let k = 1.0 / (end_angle - start_angle).max(1e-3);
                self.lay(|p| {
                    // Clockwise as it is seen, from the right.
                    let angle = (c0.y - p.y).atan2(p.x - c0.x).to_degrees().rem_euclid(360.0);
                    along(&ramp, (angle - start_angle) * k, extend)
                });
            }
        }
    }

    fn push_layer(&mut self, _: CompositeMode) {
        self.layers.push(vec![PF_ZERO; self.w * self.h]);
    }

    fn pop_layer_with_mode(&mut self, mode: CompositeMode) {
        let Some(top) = self.layers.pop() else { return };
        let Some(under) = self.layers.last_mut() else { return };
        let clip = self.clips.last();
        for (i, (p, s)) in under.iter_mut().zip(top).enumerate() {
            let cover = clip.map_or(1.0, |c| c[i]);
            if cover > 0.0 {
                let new = composite(*p, s, mode);
                *p = [0, 1, 2, 3].map(|c| p[c] + (new[c] - p[c]) * cover);
            }
        }
    }
}

/// Put one pixel over another, both premultiplied, in one of the ways
/// fonts know.
fn composite(under: Pf, over: Pf, mode: CompositeMode) -> Pf {
    let (ua, oa) = (under[3], over[3]);
    let mix = |o: f32, u: f32| [0, 1, 2, 3].map(|c| (over[c] * o + under[c] * u).min(1.0));
    let mode = match mode {
        CompositeMode::Clear => return PF_ZERO,
        CompositeMode::Src => return over,
        CompositeMode::Dest => return under,
        CompositeMode::DestOver => return mix(1.0 - ua, 1.0),
        CompositeMode::SrcIn => return mix(ua, 0.0),
        CompositeMode::DestIn => return mix(0.0, oa),
        CompositeMode::SrcOut => return mix(1.0 - ua, 0.0),
        CompositeMode::DestOut => return mix(0.0, 1.0 - oa),
        CompositeMode::SrcAtop => return mix(ua, 1.0 - oa),
        CompositeMode::DestAtop => return mix(1.0 - ua, oa),
        CompositeMode::Xor => return mix(1.0 - ua, 1.0 - oa),
        CompositeMode::Plus => return mix(1.0, 1.0),
        CompositeMode::Screen => BlendMode::Screen,
        CompositeMode::Overlay => BlendMode::Overlay,
        CompositeMode::Darken => BlendMode::Darken,
        CompositeMode::Lighten => BlendMode::Lighten,
        CompositeMode::ColorDodge => BlendMode::ColorDodge,
        CompositeMode::ColorBurn => BlendMode::ColorBurn,
        CompositeMode::HardLight => BlendMode::HardLight,
        CompositeMode::SoftLight => BlendMode::SoftLight,
        CompositeMode::Difference => BlendMode::Difference,
        CompositeMode::Exclusion => BlendMode::Exclusion,
        CompositeMode::Multiply => BlendMode::Multiply,
        CompositeMode::HslHue => BlendMode::Hue,
        CompositeMode::HslSaturation => BlendMode::Saturation,
        CompositeMode::HslColor => BlendMode::Color,
        CompositeMode::HslLuminosity => BlendMode::Luminosity,
        _ => BlendMode::Normal,
    };
    blend(under, over, mode, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A canvas of 40 by 40 with two colours, whose units are pixels and
    /// run upwards from the lower left.
    fn canvas<'a>(font: &'a Font, colours: &'a [Color]) -> Canvas<'a> {
        let (w, h) = (40, 40);
        Canvas {
            font,
            colours,
            w,
            h,
            maps: vec![Affine([1.0, 0.0, 0.0, -1.0, 0.0, 40.0])],
            clips: Vec::new(),
            layers: vec![vec![PF_ZERO; w * h]],
        }
    }

    fn hack() -> Font {
        Font::new(epaint_default_fonts::HACK_REGULAR, 0).unwrap()
    }

    fn red_and_blue() -> [Color; 2] {
        [Color { red: 255, green: 0, blue: 0, alpha: 255 }, Color { red: 0, green: 0, blue: 255, alpha: 255 }]
    }

    #[test]
    fn colours_are_clipped_and_layered() {
        let (font, colours) = (hack(), red_and_blue());
        let mut c = canvas(&font, &colours);
        let at = |c: &Canvas, x: usize, y: usize| c.layers[0][y * 40 + x];
        // The lower left quarter, and of that the left half.
        c.push_clip_box(BoundingBox { x_min: 0.0, y_min: 0.0, x_max: 20.0, y_max: 20.0 });
        c.fill(Brush::Solid { palette_index: 0, alpha: 1.0 });
        c.push_clip_box(BoundingBox { x_min: -5.0, y_min: 0.0, x_max: 10.0, y_max: 40.0 });
        c.fill(Brush::Solid { palette_index: 1, alpha: 0.5 });
        assert_eq!((at(&c, 15, 30), at(&c, 5, 30)), ([1.0, 0.0, 0.0, 1.0], [0.5, 0.0, 0.5, 1.0]));
        assert_eq!((at(&c, 5, 10), at(&c, 25, 30)), (PF_ZERO, PF_ZERO));
        c.pop_clip();
        // What is laid in a layer may cut out what is below it.
        c.push_layer(CompositeMode::DestOut);
        c.push_transform(Matrix { xx: 1.0, yx: 0.0, xy: 0.0, yy: 1.0, dx: 10.0, dy: 0.0 });
        c.push_clip_box(BoundingBox { x_min: 0.0, y_min: 0.0, x_max: 5.0, y_max: 5.0 });
        c.fill(Brush::Solid { palette_index: u16::MAX, alpha: 1.0 });
        c.pop_clip();
        c.pop_transform();
        c.pop_layer_with_mode(CompositeMode::DestOut);
        assert_eq!((at(&c, 12, 37), at(&c, 16, 37), at(&c, 12, 33)), (PF_ZERO, [1.0, 0.0, 0.0, 1.0], [1.0, 0.0, 0.0, 1.0]));
    }

    #[test]
    fn gradients_go_where_they_are_told() {
        let (font, colours) = (hack(), red_and_blue());
        let stop = |offset: f32, palette_index: u16| ColorStop { offset, palette_index, alpha: 1.0 };
        let stops = [stop(0.0, 0), stop(1.0, 1)];
        let point = |x: f32, y: f32| read_fonts::types::Point { x, y };
        let painted = |brush: Brush<'_>| {
            let mut c = canvas(&font, &colours);
            c.fill(brush);
            c.layers.remove(0)
        };
        let blue = |px: &[Pf], x: usize, y: usize| px[y * 40 + x][2];
        // Upwards: red at the bottom.
        let px = painted(Brush::LinearGradient { p0: point(0.0, 0.0), p1: point(0.0, 40.0), color_stops: &stops, extend: Extend::Pad });
        assert!(blue(&px, 3, 38) < 0.1 && blue(&px, 30, 1) > 0.9 && (blue(&px, 3, 20) - 0.5).abs() < 0.03);
        // Outwards from the middle.
        let (c0, c1) = (point(20.0, 20.0), point(20.0, 20.0));
        let px = painted(Brush::RadialGradient { c0, r0: 0.0, c1, r1: 10.0, color_stops: &stops, extend: Extend::Pad });
        assert!(blue(&px, 20, 20) < 0.1 && (blue(&px, 25, 20) - 0.55).abs() < 0.06 && blue(&px, 20, 2) == 1.0);
        // Round it, clockwise from the right as it is seen: a quarter of the
        // way is at the bottom.
        let sweep = Brush::SweepGradient { c0, start_angle: 0.0, end_angle: 360.0, color_stops: &stops, extend: Extend::Pad };
        let px = painted(sweep);
        assert!((blue(&px, 20, 35) - 0.25).abs() < 0.02 && (blue(&px, 4, 20) - 0.5).abs() < 0.02 && (blue(&px, 20, 4) - 0.75).abs() < 0.02);
    }

    #[test]
    fn a_picture_gets_a_clear_edge() {
        let px = vec![[9, 8, 7, 255]; 6];
        let (p, map) = with_edge(Picture { w: 3, h: 2, px }, Affine::scale(0.5, 0.5));
        assert_eq!((p.w, p.h, p.px.iter().filter(|c| c[3] > 0).count()), (7, 6, 6));
        assert_eq!((p.px[0], p.px[2 * 7 + 2]), ([0; 4], [9, 8, 7, 255]));
        assert_eq!(map.apply(vec2(2.0, 2.0)), Vec2::ZERO);
        // Ordinary fonts have none.
        let font = hack();
        assert!(picture(&font, font.charmap().map_unicode('a').unwrap(), 64.0).is_none());
    }
}
