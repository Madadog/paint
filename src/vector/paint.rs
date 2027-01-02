//! What shapes are painted with: a colour, a gradient or a picture that
//! repeats inside them, and a plain line or a brush round them.

use super::line::Line;
use super::swatch::{Laid, Pattern};
use super::{Affine, Lines};
use crate::blend::BlendMode;
use crate::brush::hand::Hand;
use crate::brush::{Brush, RawSample, StrokeParams, lay_paths};
use crate::color::{Pf, Rgba, over_pf, px_to_f, scale_pf};
use crate::colorspace::ColorSpace;
use crate::document::Document;
use crate::gradient::{Gradient, Mix, Ramp, Repeat, Shape, Stop};
use crate::tiles::{TileLayer, tile_index};
use eframe::egui::{Vec2, vec2};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// A colour from the numbers a style holds it as.
pub fn rgba(c: [f32; 4]) -> Rgba {
    Rgba { r: c[0], g: c[1], b: c[2], a: c[3] }
}

/// The numbers a style holds a colour as.
pub fn numbers(c: Rgba) -> [f32; 4] {
    [c.r, c.g, c.b, c.a]
}

/// A gradient that belongs to a shape, and moves, scales and turns with it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Wash {
    pub shape: Shape,
    #[serde(default)]
    pub repeat: Repeat,
    pub mix: Mix,
    /// Where along it each colour is reached, and the colour.
    pub stops: Vec<(f32, [f32; 4])>,
    /// From the gradient's own plane, where it starts at the origin and
    /// has run its course at `(1, 0)`, to the shape's coordinates. A round
    /// gradient reaches `(0, 1)` as well: the map can make it an oval.
    pub map: Affine,
}

impl Wash {
    /// A gradient from one place to another, as the gradient tool lays it.
    pub fn new(shape: Shape, repeat: Repeat, mix: Mix, stops: &[Stop], from: Vec2, to: Vec2) -> Wash {
        let stops = stops.iter().map(|s| (s.at, numbers(s.colour))).collect();
        let mut out = Wash { shape, repeat, mix, stops, map: Affine::IDENTITY };
        out.lay(from, to);
        out
    }

    /// Lay it afresh from one place to another, as wide as it is long.
    pub fn lay(&mut self, from: Vec2, to: Vec2) {
        let d = to - from;
        self.map = Affine([d.x, d.y, -d.y, d.x, from.x, from.y]);
    }

    /// Where it starts, where it ends, and how far a round one reaches to
    /// the side.
    pub fn ends(&self) -> [Vec2; 3] {
        [vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0)].map(|p| self.map.apply(p))
    }

    /// Move one of its ends. Moving the start of a round one takes all of it
    /// along; moving the end turns and stretches it; the side widens or
    /// narrows a round one.
    pub fn pull(&mut self, end: usize, to: Vec2) {
        let one_way = matches!(self.shape, Shape::Linear | Shape::Reflected);
        self.map = pulled(&self.map, one_way, end, to);
    }

    pub fn stops(&self) -> Vec<Stop> {
        let mut stops: Vec<Stop> =
            self.stops.iter().map(|(at, c)| Stop { at: if at.is_finite() { at.clamp(0.0, 1.0) } else { 0.0 }, colour: rgba(*c) }).collect();
        stops.sort_by(|a, b| a.at.total_cmp(&b.at));
        stops
    }

    /// The one colour it comes to, for where there is only room for one.
    pub fn mean(&self) -> Rgba {
        let n = self.stops.len().max(1) as f32;
        rgba([0, 1, 2, 3].map(|k| self.stops.iter().map(|s| s.1[k]).sum::<f32>() / n))
    }
}

/// The map that takes the unit square to where it lies once one of its
/// corners is moved: 0 is where it begins, 1 the end along and 2 the end
/// across. Where it runs one way alone, its end stays when the start moves.
fn pulled(map: &Affine, one_way: bool, end: usize, to: Vec2) -> Affine {
    let [from, tip, side] = [vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0)].map(|p| map.apply(p));
    let (along, across) = (tip - from, side - from);
    // Never nothing: there would be no way back.
    let least = |v: Vec2| if v.length() < 1e-3 { vec2(1e-3, 0.0) } else { v };
    let (a, b) = match end {
        // The far end of one that runs in a line stays where it is.
        0 if one_way => {
            let new = least(tip - to);
            (new, vec2(-new.y, new.x) * (across.length() / along.length().max(1e-6)))
        }
        0 => (along, across),
        1 => {
            let new = least(to - from);
            // The side turns along, and keeps its proportion.
            let k = 1.0 / along.length_sq().max(1e-12);
            let (co, si) = (along.dot(new) * k, super::cross(along, new) * k);
            (new, vec2(across.x * co - across.y * si, across.x * si + across.y * co))
        }
        _ => (along, least(to - from)),
    };
    let from = if end == 0 { to } else { from };
    Affine([a.x, a.y, b.x, b.y, from.x, from.y])
}

/// What a shape's inside or its line is painted with. Colours are held as
/// the pickers give them: sRGB numbers that may run past 0 and 1 for
/// colours sRGB has not got.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Paint {
    Flat([f32; 4]),
    Wash(Wash),
    Pattern(Pattern),
}

impl From<Rgba> for Paint {
    fn from(c: Rgba) -> Paint {
        Paint::Flat(numbers(c))
    }
}

impl Paint {
    /// Its colour, or what a gradient comes to on the whole.
    pub fn colour(&self) -> Rgba {
        match self {
            Paint::Flat(c) => rgba(*c),
            Paint::Wash(wash) => wash.mean(),
            Paint::Pattern(pattern) => pattern.mean(),
        }
    }

    pub fn each_colour(&mut self, mut change: impl FnMut(&mut [f32; 4])) {
        match self {
            Paint::Flat(c) => change(c),
            Paint::Wash(wash) => wash.stops.iter_mut().for_each(|s| change(&mut s.1)),
            Paint::Pattern(_) => {}
        }
    }

    /// The places it can be taken hold of by, in the shape's coordinates: a
    /// gradient's start and end and the side of a round one, or a repeating
    /// picture's corner and the ends of the sides that meet there.
    pub fn ends(&self) -> Vec<Vec2> {
        match self {
            Paint::Flat(_) => Vec::new(),
            Paint::Wash(wash) => wash.ends()[..if wash.shape == Shape::Radial { 3 } else { 2 }].to_vec(),
            Paint::Pattern(pattern) => {
                let map = pattern.square();
                [vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0)].map(|p| map.apply(p)).to_vec()
            }
        }
    }

    /// Move one of those places.
    pub fn pull(&mut self, end: usize, to: Vec2) {
        match self {
            Paint::Flat(_) => {}
            Paint::Wash(wash) => wash.pull(end, to),
            Paint::Pattern(pattern) => pattern.set_square(pulled(&pattern.square(), false, end, to)),
        }
    }

    /// The paint for an image in these colours, for a shape that `matrix`
    /// puts there.
    pub(super) fn ink(&self, matrix: &Affine, space: &ColorSpace) -> Ink {
        match self {
            Paint::Flat(c) => {
                let c = rgba(*c);
                Ink::Flat(space.color_from_srgb(Rgba { a: 1.0, ..c }).premul(c.a.clamp(0.0, 1.0)))
            }
            Paint::Wash(wash) => {
                let ramp = Ramp::from_stops(&wash.stops(), wash.mix, space);
                match wash.map.then(matrix).inverse() {
                    Some(back) => {
                        let gradient = Gradient { shape: wash.shape, from: Vec2::ZERO, to: vec2(1.0, 0.0), repeat: wash.repeat, ramp };
                        Ink::Wash(gradient, back)
                    }
                    // Squashed flat: all of it is past its end.
                    None => Ink::Flat(ramp.at(1.0)),
                }
            }
            Paint::Pattern(pattern) => match Laid::new(pattern, matrix, space) {
                Some(laid) => Ink::Pattern(laid),
                None => Ink::Flat([0.0; 4]),
            },
        }
    }
}

/// Paint for an image: premultiplied, in its numbers.
pub(super) enum Ink {
    Flat(Pf),
    /// A gradient, and the way from the image to its plane.
    Wash(Gradient, Affine),
    Pattern(Laid),
}

impl Ink {
    /// The paint for a pixel.
    #[inline]
    pub fn at(&self, x: i32, y: i32) -> Pf {
        match self {
            Ink::Flat(c) => *c,
            Ink::Wash(gradient, back) => {
                let p = back.apply(vec2(x as f32 + 0.5, y as f32 + 0.5));
                gradient.colour(p.x, p.y)
            }
            Ink::Pattern(laid) => laid.at(vec2(x as f32 + 0.5, y as f32 + 0.5)),
        }
    }

    pub fn is_clear(&self) -> bool {
        matches!(self, Ink::Flat(c) if c[3] <= 0.0)
    }
}

/// A brush that an outline is drawn with.
#[derive(Clone, Debug)]
pub struct LineBrush {
    pub brush: Arc<Brush>,
    /// Press lightly at both ends and hardest in the middle.
    pub taper: bool,
}

/// How files hold it.
#[derive(Serialize, Deserialize)]
struct Written {
    brush: Brush,
    #[serde(default)]
    taper: bool,
}

impl Serialize for LineBrush {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        Written { brush: (*self.brush).clone(), taper: self.taper }.serialize(s)
    }
}

impl<'de> Deserialize<'de> for LineBrush {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let Written { brush, taper } = Written::deserialize(d)?;
        Ok(LineBrush { brush: Arc::new(brush), taper })
    }
}

impl PartialEq for LineBrush {
    fn eq(&self, other: &Self) -> bool {
        // Shapes are compared with themselves all the time.
        self.taper == other.taper && (Arc::ptr_eq(&self.brush, &other.brush) || self.brush == other.brush)
    }
}

impl LineBrush {
    /// The brush as it draws lines, unless it is one that only works on
    /// what is there already.
    pub fn of(brush: &Brush, taper: bool) -> Option<LineBrush> {
        if brush.is_direct() {
            return None;
        }
        Some(LineBrush {
            brush: Arc::new(Brush { erase: false, blend: BlendMode::Normal, smoothing: 0.0, hand: Hand::default(), ..brush.clone() }),
            taper,
        })
    }
}

/// How a shape is painted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Style {
    pub fill: Option<Paint>,
    pub stroke: Option<Paint>,
    /// The outline's width, in the object's own units.
    pub width: f32,
    /// What the outline is drawn with, if not with a plain line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brush: Option<LineBrush>,
    /// Its dashes, ends and corners. A brush has ends of its own, and goes
    /// by the dashes alone.
    #[serde(skip_serializing_if = "Line::is_usual")]
    pub line: Line,
}

impl Default for Style {
    fn default() -> Self {
        Self { fill: Some(Paint::Flat([0.0, 0.0, 0.0, 1.0])), stroke: None, width: 4.0, brush: None, line: Line::default() }
    }
}

impl Style {
    pub fn new(fill: Option<Rgba>, stroke: Option<Rgba>, width: f32) -> Style {
        Style { fill: fill.map(Paint::from), stroke: stroke.map(Paint::from), width, brush: None, line: Line::default() }
    }

    /// What the outline is painted with, if it is wide enough to be seen.
    pub fn stroke(&self) -> Option<&Paint> {
        self.stroke.as_ref().filter(|_| self.width > 0.05)
    }
}

/// How sharply a line has to turn for it to be a corner, where the brush
/// stops and sets off again: the cosine of 30 degrees.
const CORNER: f32 = 0.866;

/// The way of a brush along a line, from one corner of it to the next. A line
/// that is further than `reach` from an image of this size is left out.
pub fn walk(mut points: Vec<Vec2>, closed: bool, taper: bool, size: Vec2, reach: f32, paths: &mut Vec<Vec<RawSample>>) {
    /// Pixels a second, for brushes that go by how fast they are moved.
    const SPEED: f32 = 500.0;
    let mut time = paths.last().and_then(|p| p.last()).map_or(0.0, |s| s.time);
    points.dedup_by(|a, b| (*a - *b).length_sq() < 1e-4);
    if closed && points.len() > 1 {
        points.push(points[0]);
    }
    // One that is nowhere near the image costs nothing.
    let near = points.windows(2).any(|p| {
        let (a, b) = (p[0].min(p[1]), p[0].max(p[1]));
        b.x > -reach && b.y > -reach && a.x < size.x + reach && a.y < size.y + reach
    });
    if !near || points.iter().any(|p| p.length() > 1e6) {
        return;
    }
    let whole: f32 = points.windows(2).map(|p| (p[1] - p[0]).length()).sum();
    let pressure = |gone: f32| if !taper { 1.0 } else { (std::f32::consts::PI * (gone / whole.max(1e-3)).clamp(0.0, 1.0)).sin().max(0.02) };
    let mut gone = 0.0_f32;
    let mut path: Vec<RawSample> = Vec::new();
    for (i, pair) in points.windows(2).enumerate() {
        let (p, q) = (pair[0], pair[1]);
        let (length, dir) = ((q - p).length(), (q - p).normalized());
        if i > 0 && dir.dot((p - points[i - 1]).normalized()) < CORNER {
            paths.push(std::mem::take(&mut path));
        }
        let steps = ((length / 4.0).ceil() as usize).max(1);
        for k in if path.is_empty() { 0 } else { 1 }..=steps {
            let at = length * k as f32 / steps as f32;
            let pos = p + dir * at;
            path.push(RawSample::new(pos.x, pos.y, pressure(gone + at), time + (at / SPEED) as f64));
        }
        gone += length;
        time += (length / SPEED) as f64;
    }
    paths.push(path);
}

/// Draw lines over a layer with a brush. They are given in the
/// coordinates that `matrix` takes to the image.
#[allow(clippy::too_many_arguments)]
pub(super) fn brushed(
    out: &mut TileLayer,
    lines: &Lines,
    matrix: &Affine,
    width: f32,
    line: &LineBrush,
    paint: &Paint,
    space: &ColorSpace,
    seed: u64,
) {
    let mut brush = (*line.brush).clone();
    brush.size = width * matrix.stretch();
    brush.clamp_size();
    let reach = brush.size * 2.0 + 64.0;
    let (w, h) = (out.width() as f32, out.height() as f32);
    let mut paths: Vec<Vec<RawSample>> = Vec::new();
    for (points, closed) in lines {
        let points = points.iter().map(|p| matrix.apply(*p)).filter(|p| p.x.is_finite() && p.y.is_finite()).collect();
        walk(points, *closed, line.taper, vec2(w, h), reach, &mut paths);
    }
    // The brush works on an image of its own, which is then laid over.
    let mut d = Document::new_in(0, "line", out.width(), out.height(), None, space.clone());
    let (color, ink) = (paint.colour(), paint.ink(matrix, space));
    let params =
        StrokeParams { brush, color: Rgba { a: 1.0, ..color }, zoom: 1.0, seed, erase: false, clone_source: None, symmetry: Vec::new() };
    let Some(stroke) = lay_paths(&mut d, params, &paths) else { return };
    stroke.end(&mut d);
    let laid = d.target();
    let alpha = color.a.clamp(0.0, 1.0);
    let mut pixels: Vec<Pf> = Vec::new();
    laid.for_each_tile(laid.content_bounds(), |tile, rect| {
        out.read_rect(rect, &mut pixels);
        let places = (rect.y0..rect.y1).flat_map(|y| (rect.x0..rect.x1).map(move |x| (x, y)));
        for (under, (x, y)) in pixels.iter_mut().zip(places) {
            let p = px_to_f(tile[tile_index(x, y)]);
            let p = match &ink {
                Ink::Flat(_) => scale_pf(p, alpha),
                // A gradient or a picture takes the place of the colours the brush left.
                _ => scale_pf(ink.at(x, y), p[3]),
            };
            *under = over_pf(*under, p);
        }
        out.write_rect(rect, &pixels, rect);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush::presets;
    use crate::tiles::IRect;
    use crate::vector::{Kind, Path, Vector};

    fn white_to_red(shape: Shape) -> Wash {
        let stops = [Stop { at: 0.0, colour: Rgba::WHITE }, Stop { at: 1.0, colour: Rgba::rgb(1.0, 0.0, 0.0) }];
        Wash::new(shape, Repeat::Once, Mix::Plain, &stops, vec2(10.0, 10.0), vec2(50.0, 10.0))
    }

    #[test]
    fn a_gradient_goes_where_its_shape_goes() {
        let style = Style { fill: Some(Paint::Wash(white_to_red(Shape::Linear))), ..Style::default() };
        let mut v = Vector::default();
        let id = v.add(Kind::Path(Path::rect(vec2(10.0, 10.0), vec2(50.0, 30.0))), style, Affine::IDENTITY);
        let green = |v: &Vector, x, y| v.render(100, 100, &ColorSpace::srgb()).get_f(x, y)[1];
        assert!(green(&v, 11, 20) > 0.95 && (green(&v, 30, 12) - 0.5).abs() < 0.02 && green(&v, 48, 28) < 0.05);
        // Turned a quarter about its corner, and moved across: it runs down.
        v.get_mut(id).unwrap().matrix =
            Affine::about(vec2(10.0, 10.0), Affine::rotate(std::f32::consts::FRAC_PI_2)).then(&Affine::translate(vec2(40.0, 0.0)));
        assert!(green(&v, 40, 11) > 0.95 && (green(&v, 32, 30) - 0.5).abs() < 0.02 && green(&v, 40, 48) < 0.05);
        // And what is written down is the same again.
        let back: Vector = serde_json::from_str(&serde_json::to_string(&v).unwrap()).unwrap();
        assert_eq!(back, v);
        // One colour is read as it always was.
        let old: Style = serde_json::from_str("{\"fill\":[1.0,0.5,0.0,1.0],\"stroke\":null,\"width\":2.0}").unwrap();
        assert_eq!(old, Style::new(Some(Rgba::rgb(1.0, 0.5, 0.0)), None, 2.0));
    }

    #[test]
    fn the_ends_of_a_gradient_are_pulled() {
        let near = |a: Vec2, b: Vec2| assert!((a - b).length() < 1e-3, "{a:?} {b:?}");
        let mut w = white_to_red(Shape::Radial);
        w.pull(2, vec2(10.0, 30.0));
        w.pull(1, vec2(10.0, 90.0));
        // Turned a quarter and made twice as long, and half as wide as long still.
        let [from, to, side] = w.ends();
        near(from, vec2(10.0, 10.0));
        near(to, vec2(10.0, 90.0));
        near(side, vec2(-30.0, 10.0));
        w.pull(0, vec2(0.0, 0.0));
        near(w.ends()[1], vec2(0.0, 80.0));
        w.pull(1, vec2(0.0, 0.0));
        assert!(w.map.inverse().is_some(), "never squashed flat");
        let mut w = white_to_red(Shape::Linear);
        w.pull(0, vec2(50.0, 50.0));
        near(w.ends()[0], vec2(50.0, 50.0));
        near(w.ends()[1], vec2(50.0, 10.0));
    }

    #[test]
    fn outlines_are_drawn_with_a_brush() {
        let brush = presets::by_name("Hard round").unwrap();
        assert!(LineBrush::of(&presets::by_name("Smudge").unwrap(), false).is_none());
        let mut v = Vector::default();
        let line = Path::polygon(&[vec2(20.0, 20.0), vec2(80.0, 20.0), vec2(80.0, 80.0)], false);
        let mut style = Style {
            fill: None,
            stroke: Some(Rgba::rgb(0.0, 0.0, 1.0).into()),
            width: 10.0,
            brush: LineBrush::of(&brush, false),
            line: Line::default(),
        };
        let id = v.add(Kind::Path(line), style.clone(), Affine::IDENTITY);
        let space = ColorSpace::srgb();
        let out = v.render(100, 100, &space);
        assert!(out.get_f(50, 20)[2] > 0.95 && out.get_f(50, 20)[0] < 0.01 && out.get_f(80, 50)[3] > 0.95, "{:?}", out.get_f(50, 20));
        // The corner is a corner, and nothing is where the line is not.
        assert!(out.get_f(83, 17)[3] > 0.5 && out.get_f(40, 40)[3] == 0.0);
        assert_eq!(out.content_bounds().intersect(IRect::new(0, 0, 100, 10)), IRect::new(0, 0, 0, 0).intersect(IRect::EMPTY));
        // The same again every time it is painted.
        assert_eq!(v.render(100, 100, &space).to_rgba8(), out.to_rgba8());

        // Lighter at the ends, and in the colours of a gradient.
        style.brush = LineBrush::of(&crate::brush::Brush { size_pressure: 1.0, ..brush }, true);
        style.stroke = Some(Paint::Wash(white_to_red(Shape::Linear)));
        v.get_mut(id).unwrap().style = style;
        let out = v.render(100, 100, &space);
        let wide = |x: i32| (0..40).filter(|y| out.get_f(x, *y)[3] > 0.5).count();
        assert!(wide(23) < wide(65), "{} {}", wide(23), wide(65));
        let p = out.get_f(40, 20);
        assert!(p[3] > 0.95 && (p[1] - 0.25).abs() < 0.05 && p[0] > 0.95, "{p:?}");
    }
}
