//! Shapes in Photoshop's files: lines through knots, and what they are
//! filled and outlined with.

use crate::adobe::made::{self, obj};
use crate::adobe::{Bytes, Object, Value};
use crate::color::Rgba;
use crate::colorspace::ColorSpace;
use crate::gradient::{Mix, Repeat, Shape, Stop};
use crate::looks::{Look, LookKind, Place};
use crate::psd_adjust;
use crate::ramps::fitting;
use crate::svg::make_holes;
use crate::vector::{Affine, Combine, Corners, Dash, Ends, Kind, Node, Paint, Path, Style, Vector, Wash, rgba};
use crate::veil::course;
use eframe::egui::{Vec2, vec2};

/// A shape taken from a file.
pub struct Taken {
    pub vector: Vector,
    /// An outline that runs inside or outside of its edge, which here is an
    /// effect of its layer.
    pub outline: Option<Look>,
    /// It is not painted: only its layer's effects are to be seen.
    pub unpainted: bool,
    /// There is something about it that is not quite the same here.
    pub near: bool,
}

/// What of a layer makes it a shape.
pub struct Parts<'a> {
    pub path: Bytes<'a>,
    /// What it is filled with, without the name of what kind that is.
    pub fill: Bytes<'a>,
    pub stroke: Option<Bytes<'a>>,
}

/// Lines that are one piece, and how it goes together with those before.
struct Piece {
    how: i16,
    paths: Vec<Path>,
    even_odd: bool,
}

/// Read a layer's shape in an image of some size. None if it is of a kind
/// there is not here.
pub fn read(parts: Parts, size: Vec2, space: &ColorSpace) -> Result<Option<Taken>, String> {
    let Parts { path, mut fill, stroke } = parts;
    let Some(pieces) = pieces(path, size)? else { return Ok(None) };
    let fill = Object::read(&mut fill)?;
    let mut near = false;
    let Some(mut vector) = put_together(pieces, &mut near) else { return Ok(None) };
    let id = vector.objects[0].id;
    let Some(frame) = vector.objects[0].frame() else { return Ok(None) };
    let Some(fill) = paint_of(&fill, frame.own, size, space, &mut near) else { return Ok(None) };
    let mut style = Style { fill: Some(fill), stroke: None, ..Style::default() };
    let (mut outline, mut unpainted) = (None, false);
    if let Some(mut stroke) = stroke {
        let all = Object::read(&mut stroke)?;
        if all.is("strokeEnabled") {
            let Some(mut paint) = all.object("strokeStyleContent").and_then(|o| paint_of(o, frame.own, size, space, &mut near)) else {
                return Ok(None);
            };
            let much = all.number("strokeStyleOpacity").map_or(1.0, |v| (v / 100.0).clamp(0.0, 1.0));
            near |= all.text("strokeStyleBlendMode").is_some_and(|m| m != "Nrml");
            let per_point = match all.get("strokeStyleLineWidth") {
                Some(Value::Unit(b"#Pnt", _)) => all.number("strokeStyleResolution").unwrap_or(72.0) / 72.0,
                _ => 1.0,
            };
            let width = (all.number("strokeStyleLineWidth").unwrap_or(1.0) * per_point).clamp(0.0, 10_000.0);
            let dash = match all.get("strokeStyleLineDashSet") {
                Some(Value::List(v)) => v.iter().filter_map(Value::number).collect::<Vec<_>>(),
                _ => Vec::new(),
            };
            let line = &mut style.line;
            line.dash = Dash::new(&dash);
            line.shift = all.number("strokeStyleLineDashOffset").unwrap_or(0.0) * per_point / width.max(0.01);
            line.ends = match all.text("strokeStyleLineCapType") {
                Some("strokeStyleRoundCap") => Ends::Round,
                Some("strokeStyleSquareCap") => Ends::Square,
                _ => Ends::Flat,
            };
            line.corners = match all.text("strokeStyleLineJoinType") {
                Some("strokeStyleRoundJoin") => Corners::Round,
                Some("strokeStyleBevelJoin") => Corners::Cut,
                _ => Corners::Sharp,
            };
            let place = match all.text("strokeStyleLineAlignment") {
                Some("strokeStyleAlignInside") => Place::Inside,
                Some("strokeStyleAlignOutside") => Place::Outside,
                _ => Place::Centre,
            };
            let closed = vector.objects[0].paths().iter().all(|p| p.closed);
            match paint {
                Paint::Flat([r, g, b, _]) if place != Place::Centre && closed && line.dash.is_whole() => {
                    let colour = Rgba::rgb(r, g, b);
                    outline = Some(Look { size: width, place, colour, opacity: much, ..Look::new(LookKind::Outline) });
                    unpainted = !all.is("fillEnabled");
                }
                _ => {
                    near |= place != Place::Centre;
                    paint.each_colour(|c| c[3] *= much);
                    (style.stroke, style.width) = (Some(paint), width);
                    if !all.is("fillEnabled") {
                        style.fill = None;
                    }
                }
            }
        } else {
            unpainted = !all.is("fillEnabled");
        }
    }
    vector.get_mut(id).unwrap().style = style;
    Ok(Some(Taken { vector, outline, unpainted, near }))
}

/// The lines, by pieces. None if they say what is not to be seen.
fn pieces(mut b: Bytes, size: Vec2) -> Result<Option<Vec<Piece>>, String> {
    b.u32()?;
    // Turned inside out, or switched off.
    if b.u32()? & 5 != 0 {
        return Ok(None);
    }
    let mut out: Vec<Piece> = Vec::new();
    while b.0.len() >= 26 {
        let mut r = Bytes(b.take(26)?);
        match r.u16()? {
            what @ (0 | 3) => {
                r.u16()?;
                let (how, rule) = (r.u16()? as i16, r.u16()?);
                if how >= 0 || out.is_empty() {
                    out.push(Piece { how, paths: Vec::new(), even_odd: rule != 2 });
                }
                out.last_mut().unwrap().paths.push(Path { nodes: Vec::new(), closed: what == 0 });
            }
            what @ (1 | 2 | 4 | 5) => {
                let mut point = || -> Result<Vec2, String> {
                    let (y, x) = (r.i32()?, r.i32()?);
                    Ok(vec2(x as f32, y as f32) / 16_777_216.0 * size)
                };
                let (before, at, after) = (point()?, point()?, point()?);
                let (before, after) = (before - at, after - at);
                let Some(path) = out.last_mut().and_then(|p| p.paths.last_mut()) else {
                    return Err("its lines make no sense".to_owned());
                };
                let smooth = matches!(what, 1 | 4) && before.length() > 0.01 && after.length() > 0.01;
                path.nodes.push(Node { at: at.into(), before: before.into(), after: after.into(), smooth });
            }
            // All of the image is filled, and the lines cut out of it.
            8 if r.u16()? != 0 => return Ok(None),
            _ => {}
        }
    }
    for p in &mut out {
        p.paths.retain(|p| p.nodes.len() > 1);
    }
    out.retain(|p| !p.paths.is_empty());
    Ok((!out.is_empty()).then_some(out))
}

/// One shape of all the pieces.
fn put_together(pieces: Vec<Piece>, near: &mut bool) -> Option<Vector> {
    let mut out = Vector::default();
    let kind = |mut paths: Vec<Path>, even_odd: bool| {
        if paths.len() == 1 {
            return Kind::Path(paths.remove(0));
        }
        if even_odd {
            make_holes(&mut paths);
        }
        Kind::Joined(paths)
    };
    if pieces.len() > 1 && pieces.iter().flat_map(|p| &p.paths).any(|p| !p.closed) {
        // Open lines cover nothing that could be added or cut out.
        *near |= pieces.iter().any(|p| !matches!(p.how, -1 | 1));
        let all = pieces.into_iter().flat_map(|p| p.paths).collect();
        out.add(kind(all, false), Style::default(), Affine::IDENTITY);
        return Some(out);
    }
    for (i, p) in pieces.into_iter().enumerate() {
        let how = match p.how {
            0 => Combine::LeaveOut,
            2 => Combine::Cut,
            3 => Combine::Overlap,
            _ => Combine::Add,
        };
        if i == 0 && how == Combine::Cut {
            return None;
        }
        out.add(kind(p.paths, p.even_odd), Style::default(), Affine::IDENTITY);
        if i > 0 {
            let both = [out.objects[0].id, out.objects[1].id];
            out.combine(&both, how).ok()?;
        }
    }
    Some(out)
}

pub fn shape_of(name: &str, near: &mut bool) -> Shape {
    match name {
        "Lnr" => Shape::Linear,
        "Rflc" => Shape::Reflected,
        "Angl" => Shape::Conical,
        other => {
            *near |= other != "Rdl";
            Shape::Radial
        }
    }
}

/// A colour or a gradient, for a shape in a box.
fn paint_of(o: &Object, of: [f32; 4], size: Vec2, space: &ColorSpace, near: &mut bool) -> Option<Paint> {
    if let Some(c) = o.object("Clr") {
        return Some(space.color_to_srgb(psd_adjust::colour(c, space)?).into());
    }
    let stops = fitting(stops_of(o.object("Grad")?, o.is("Rvrs"), space)?);
    let shape = shape_of(o.text("Type")?, near);
    let box_of = if o.get("Algn") == Some(&Value::Bool(false)) { [0.0, 0.0, size.x, size.y] } else { of };
    let share = |o: &Object, name: &str| o.number(name).unwrap_or(0.0) / 100.0;
    let offset = o.object("Ofst").map_or(Vec2::ZERO, |o| vec2(share(o, "Hrzn"), share(o, "Vrtc")));
    let angle = o.number("Angl").unwrap_or(0.0).to_radians();
    let scale = o.number("Scl").unwrap_or(100.0) / 100.0;
    let (centre, half) = course(box_of, angle);
    let centre = centre + offset * vec2(box_of[2] - box_of[0], box_of[3] - box_of[1]);
    let half = half * scale.clamp(0.001, 100.0);
    let from = if shape == Shape::Linear { centre - half } else { centre };
    let mix = if o.text("gradientsInterpolationMethod") == Some("Perc") { Mix::Perceptual } else { Mix::Plain };
    Some(Paint::Wash(Wash::new(shape, Repeat::Once, mix, &stops, from, centre + half)))
}

/// The stops of a gradient in their order. Each says where between it and the
/// next half the way is done, and where that is not halfway there is one more.
pub fn with_middles<T: Copy>(mut stops: Vec<(f32, f32, T)>, mix: impl Fn(T, T, f32) -> T) -> Vec<(f32, T)> {
    stops.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut all = Vec::with_capacity(stops.len());
    for (i, &(at, middle, what)) in stops.iter().enumerate() {
        all.push((at, what));
        if let Some(&(next, _, other)) = stops.get(i + 1)
            && (middle - 0.5).abs() > 0.01
            && next - at > 1e-4
        {
            all.push((at + (next - at) * middle.clamp(0.0, 1.0), mix(what, other, 0.5)));
        }
    }
    all
}

/// Colours and how much shows through them are two rows in the file.
pub fn stops_of(o: &Object, turned: bool, space: &ColorSpace) -> Option<Vec<Stop>> {
    if o.text("GrdF") == Some("ClNs") {
        return None;
    }
    let at = |s: &Object| (s.number("Lctn").unwrap_or(0.0) / 4096.0).clamp(0.0, 1.0);
    let middle = |s: &Object| s.number("Mdpn").unwrap_or(50.0) / 100.0;
    let colours: Option<Vec<(f32, f32, Rgba)>> = o
        .objects("Clrs")
        .map(|s| {
            // Without one it is that of the brush, or the one behind it.
            let otherwise = if s.text("Type") == Some("BckC") { Rgba::WHITE } else { Rgba::BLACK };
            let colour = s.object("Clr").map_or(Some(otherwise), |c| psd_adjust::colour(c, space))?;
            Some((at(s), middle(s), space.color_to_srgb(colour)))
        })
        .collect();
    let plain = |c: f32, d: f32, t: f32| c + (d - c) * t;
    let mixed = |c: Rgba, d: Rgba, t: f32| Rgba::rgb(plain(c.r, d.r, t), plain(c.g, d.g, t), plain(c.b, d.b, t));
    let colours = with_middles(colours.filter(|c| !c.is_empty())?, mixed);
    let shown = o.objects("Trns").map(|s| (at(s), middle(s), s.number("Opct").unwrap_or(100.0) / 100.0)).collect();
    let shown = with_middles(shown, plain);
    let mut all = both_rows(&colours, &shown)?;
    if turned {
        all.iter_mut().for_each(|s| s.at = 1.0 - s.at);
        // Of two at one place, the other is first now.
        all.reverse();
    }
    all.sort_by(|a, b| a.at.total_cmp(&b.at));
    Some(all)
}

/// A row of colours and one of how much they cover, each in order, as one.
pub fn both_rows(colours: &[(f32, Rgba)], shown: &[(f32, f32)]) -> Option<Vec<Stop>> {
    let plain = |c: f32, d: f32, t: f32| c + (d - c) * t;
    let mixed = |c: Rgba, d: Rgba, t: f32| Rgba::rgb(plain(c.r, d.r, t), plain(c.g, d.g, t), plain(c.b, d.b, t));
    let mut all: Vec<Stop> =
        colours.iter().map(|(at, c)| Stop { at: *at, colour: Rgba { a: along(shown, *at, plain).unwrap_or(1.0), ..*c } }).collect();
    for (at, a) in shown {
        if !colours.iter().any(|c| (c.0 - at).abs() < 1e-4) {
            let mixed = along(colours, *at, mixed)?;
            all.push(Stop { at: *at, colour: Rgba { a: *a, ..mixed } });
        }
    }
    all.sort_by(|a, b| a.at.total_cmp(&b.at));
    colours.first().map(|_| all)
}

/// What a row of values comes to at some place.
fn along<T: Copy>(row: &[(f32, T)], at: f32, mix: impl Fn(T, T, f32) -> T) -> Option<T> {
    let after = row.iter().position(|s| s.0 >= at);
    match after {
        Some(0) => Some(row[0].1),
        Some(i) => {
            let (a, b) = (row[i - 1], row[i]);
            Some(mix(a.1, b.1, (at - a.0) / (b.0 - a.0).max(1e-6)))
        }
        None => row.last().map(|s| s.1),
    }
}

/// A part of a layer: its name and what is in it.
pub type Part = (&'static [u8; 4], Vec<u8>);

/// The parts of a layer that make it this shape. None if it is no single
/// shape, or one that such a file has no words for.
pub fn write(vector: &Vector, size: Vec2, space: &ColorSpace) -> Option<Vec<Part>> {
    let [object] = &vector.objects[..] else { return None };
    let (style, matrix) = (&object.style, &object.matrix);
    if object.text().is_some() || style.fill.is_none() && style.stroke().is_none() {
        return None;
    }
    // Further out than this, places have no number.
    let paths: Vec<Path> = object.paths().iter().map(|p| p.mapped(matrix)).collect();
    let far = |v: Vec2| (v / size).abs().max_elem() < 100.0;
    if paths.iter().flat_map(|p| &p.nodes).any(|n| !far(n.pos()) || !far(Vec2::from(n.before)) || !far(Vec2::from(n.after))) {
        return None;
    }
    let mut placed = Vector::default();
    placed.add(Kind::Joined(paths.clone()), Style::default(), Affine::IDENTITY);
    let of = placed.objects[0].frame()?.own;

    let mut path = [0, 0, 0, 3, 0, 0, 0, 0].to_vec();
    for start in [6u8, 8] {
        path.extend([0, start]);
        path.extend([0; 24]);
    }
    for (i, p) in paths.iter().enumerate() {
        path.extend((if p.closed { 0u16 } else { 3 }).to_be_bytes());
        path.extend((p.nodes.len() as u16).to_be_bytes());
        // All of them are one piece, in which holes run the other way.
        path.extend((if i == 0 { 1i16 } else { -1 }).to_be_bytes());
        path.extend([0, if paths.len() > 1 { 2 } else { 1 }]);
        path.extend([0; 18]);
        for n in &p.nodes {
            path.extend([0, if p.closed { 1 } else { 4 } + !n.smooth as u8]);
            for v in [n.pos() + Vec2::from(n.before), n.pos(), n.pos() + Vec2::from(n.after)] {
                let v = v / size * 16_777_216.0;
                path.extend((v.y as i32).to_be_bytes());
                path.extend((v.x as i32).to_be_bytes());
            }
        }
    }
    // A fill that is not there is still said, and switched off.
    let fill = style.fill.clone().unwrap_or(Paint::Flat([0.0, 0.0, 0.0, 1.0]));
    let (fill_name, fill) = content(&fill, matrix, of, space)?;
    let mut said = 16u32.to_be_bytes().to_vec();
    made::object(&mut said, &Object { class: "null".to_owned(), ..fill });
    let Some(stroke) = style.stroke() else {
        return if style.fill.is_some() { Some(vec![(fill_name, said), (b"vmsk", path)]) } else { None };
    };
    // Lines are as wide everywhere in such a file.
    let [a, b, c, d, ..] = matrix.0;
    let (along, across) = (vec2(a, b), vec2(c, d));
    let even = (along.length() - across.length()).abs() < 1e-3 * along.length() && along.dot(across).abs() < 1e-3 * along.length_sq();
    if !even || style.brush.is_some() {
        return None;
    }
    let (stroke, much) = match stroke {
        Paint::Flat([r, g, b, a]) => {
            let (_, o) = content(&Paint::Flat([*r, *g, *b, 1.0]), matrix, of, space)?;
            (Object { class: "solidColorLayer".to_owned(), ..o }, *a)
        }
        other => {
            let (_, o) = content(other, matrix, of, space)?;
            (Object { class: "gradientLayer".to_owned(), ..o }, 1.0)
        }
    };
    let pixels = |v: f32| Value::Unit(b"#Pxl", v as f64);
    let width = style.width * along.length();
    let line = &style.line;
    let all = obj(
        "strokeStyle",
        [
            ("strokeStyleVersion", Value::Number(2.0)),
            ("strokeEnabled", Value::Bool(true)),
            ("fillEnabled", Value::Bool(style.fill.is_some())),
            ("strokeStyleLineWidth", pixels(width)),
            ("strokeStyleLineDashOffset", Value::Unit(b"#Pnt", (line.shift * width) as f64)),
            ("strokeStyleMiterLimit", Value::Real(100.0)),
            (
                "strokeStyleLineCapType",
                Value::Of(
                    "strokeStyleLineCapType",
                    match line.ends {
                        Ends::Round => "strokeStyleRoundCap",
                        Ends::Flat => "strokeStyleButtCap",
                        Ends::Square => "strokeStyleSquareCap",
                    },
                ),
            ),
            (
                "strokeStyleLineJoinType",
                Value::Of(
                    "strokeStyleLineJoinType",
                    match line.corners {
                        Corners::Round => "strokeStyleRoundJoin",
                        Corners::Sharp => "strokeStyleMiterJoin",
                        Corners::Cut => "strokeStyleBevelJoin",
                    },
                ),
            ),
            ("strokeStyleLineAlignment", Value::Of("strokeStyleLineAlignment", "strokeStyleAlignCenter")),
            ("strokeStyleScaleLock", Value::Bool(false)),
            ("strokeStyleStrokeAdjust", Value::Bool(false)),
            ("strokeStyleLineDashSet", Value::List(line.dash.lengths().iter().map(|v| Value::Unit(b"#Nne", *v as f64)).collect())),
            ("strokeStyleBlendMode", Value::Of("BlnM", "Nrml")),
            ("strokeStyleOpacity", Value::Unit(b"#Prc", much as f64 * 100.0)),
            ("strokeStyleContent", Value::Object(stroke)),
            ("strokeStyleResolution", Value::Real(72.0)),
        ],
    );
    let mut line = 16u32.to_be_bytes().to_vec();
    made::object(&mut line, &all);
    Some(vec![(b"vscg", [fill_name.as_slice(), &said].concat()), (b"vsms", path), (b"vstk", line)])
}

/// How a gradient spreads, in the words of the file.
pub fn shape_name(shape: Shape) -> Value {
    let kind = match shape {
        Shape::Linear => "Lnr",
        Shape::Radial => "Rdl",
        Shape::Conical => "Angl",
        Shape::Reflected => "Rflc",
    };
    Value::Of("GrdT", kind)
}

/// How its colours are mixed.
pub fn mix_name(mix: Mix) -> Value {
    Value::Of("gradientInterpolationMethodType", if mix == Mix::Perceptual { "Perc" } else { "Gcls" })
}

/// The colours of a gradient.
pub fn gradient_of(stops: &[Stop], space: &ColorSpace) -> Value {
    let percent = |v: f32| Value::Unit(b"#Prc", v as f64 * 100.0);
    let at = |s: &Stop| Value::Number((s.at * 4096.0).round() as f64);
    let middle = || ("Mdpn", Value::Number(50.0));
    let colour = |s: &Stop| ("Clr", psd_adjust::put_colour(s.colour, space));
    let colours =
        stops.iter().map(|s| Value::Object(obj("Clrt", [colour(s), ("Type", Value::Of("Clry", "UsrS")), ("Lctn", at(s)), middle()])));
    let shown = stops.iter().map(|s| Value::Object(obj("TrnS", [("Opct", percent(s.colour.a)), ("Lctn", at(s)), middle()])));
    Value::Object(obj(
        "Grdn",
        [
            ("Nm", Value::Text("Custom".to_owned())),
            ("GrdF", Value::Of("GrdF", "CstS")),
            ("Intr", Value::Real(0.0)),
            ("Clrs", Value::List(colours.collect())),
            ("Trns", Value::List(shown.collect())),
        ],
    ))
}

/// What something is painted with, and the name of that kind of paint.
fn content(p: &Paint, matrix: &Affine, of: [f32; 4], space: &ColorSpace) -> Option<(&'static [u8; 4], Object)> {
    let wash = match p {
        Paint::Flat(c) if c[3] > 0.999 => return Some((b"SoCo", obj("null", [("Clr", psd_adjust::put_colour(rgba(*c), space))]))),
        Paint::Wash(wash) if wash.repeat == Repeat::Once => wash,
        _ => return None,
    };
    let map = wash.map.then(matrix);
    let [from, mut to, side] = [vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0)].map(|p| map.apply(p));
    let one_way = matches!(wash.shape, Shape::Linear | Shape::Reflected);
    if one_way {
        // Its bands may lie aslant to the way it runs: then it runs
        // straight across them all the same.
        let band = side - from;
        let across = vec2(-band.y, band.x) / band.length().max(1e-6);
        to = from + across * across.dot(to - from);
    } else if (side - from - vec2(from.y - to.y, to.x - from.x)).length() > 0.01 * (to - from).length() {
        return None;
    }
    let whole = to - from;
    let angle = (-whole.y).atan2(whole.x);
    let (middle, half) = course(of, angle);
    let (centre, reach) = if wash.shape == Shape::Linear { ((from + to) / 2.0, whole.length() / 2.0) } else { (from, whole.length()) };
    let scale = reach / half.length().max(1e-6);
    // More than Photoshop would let one set.
    if !(0.01..=10.0).contains(&scale) {
        return None;
    }
    let offset = (centre - middle) / vec2((of[2] - of[0]).max(1e-3), (of[3] - of[1]).max(1e-3));
    let percent = |v: f32| Value::Unit(b"#Prc", v as f64 * 100.0);
    let items = [
        ("gradientsInterpolationMethod", mix_name(wash.mix)),
        ("Angl", Value::Unit(b"#Ang", angle.to_degrees() as f64)),
        ("Type", shape_name(wash.shape)),
        ("Scl", percent(scale)),
        ("Ofst", Value::Object(obj("Pnt", [("Hrzn", percent(offset.x)), ("Vrtc", percent(offset.y))]))),
        ("Grad", gradient_of(&wash.stops(), space)),
    ];
    Some((b"GdFl", obj("null", items)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;
    use crate::vector::Line;
    use std::sync::Arc;

    fn stop(at: f32, r: f32, g: f32, b: f32, a: f32) -> Stop {
        Stop { at, colour: Rgba { r, g, b, a } }
    }

    #[test]
    fn halfway_may_be_anywhere_between_two_stops() {
        let between = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let plain = with_middles(vec![(1.0, 0.25, 4.0), (0.0, 0.5, 2.0)], between);
        assert_eq!(plain, [(0.0, 2.0), (1.0, 4.0)]);
        // That of the last says nothing.
        let early = with_middles(vec![(0.2, 0.25, 2.0), (1.0, 0.75, 4.0)], between);
        assert_eq!(early, [(0.2, 2.0), (0.4, 3.0), (1.0, 4.0)]);
        assert_eq!(with_middles(vec![(0.5, 0.1, 1.0), (0.5, 0.5, 2.0)], between).len(), 2);
    }

    fn wash(shape: Shape, from: Vec2, to: Vec2) -> Paint {
        let stops = [stop(0.0, 1.0, 0.0, 0.0, 1.0), stop(0.25, 1.0, 1.0, 0.0, 0.5), stop(1.0, 0.0, 0.0, 1.0, 1.0)];
        Paint::Wash(Wash::new(shape, Repeat::Once, Mix::Plain, &stops, from, to))
    }

    fn of(kind: Kind, style: Style, matrix: Affine) -> Vector {
        let mut v = Vector::default();
        v.add(kind, style, matrix);
        v
    }

    fn all() -> Vec<(&'static str, Vector)> {
        let flat = |r, g, b| Some(Paint::Flat([r, g, b, 1.0]));
        let plain = Style { fill: flat(0.2, 0.6, 0.4), ..Style::default() };
        let turned = Affine::rotate(0.4).then(&Affine::scale(1.5, 1.5)).then(&Affine::translate(vec2(150.0, 90.0)));
        let line = Line { dash: Dash::new(&[3.0, 2.0]), shift: 0.5, ends: Ends::Square, corners: Corners::Cut };
        let round = Path::ellipse(vec2(10.0, 10.0), vec2(90.0, 60.0));
        let mut hole = Path::ellipse(vec2(30.0, 20.0), vec2(60.0, 50.0));
        hole.reverse();
        let open = Path::polygon(&[vec2(-60.0, 20.0), vec2(0.0, 40.0), vec2(60.0, -30.0)], false);
        let rect = Path::rect(vec2(0.0, 0.0), vec2(80.0, 40.0));
        let mut out = vec![
            ("turned", of(Kind::Path(rect.clone()), plain.clone(), turned)),
            ("ring", of(Kind::Joined(vec![round.clone(), hole]), plain.clone(), Affine::IDENTITY)),
            (
                "open",
                of(
                    Kind::Path(open),
                    Style { fill: None, stroke: Some(Paint::Flat([0.5, 0.0, 0.5, 0.5])), width: 7.0, line, ..plain.clone() },
                    turned,
                ),
            ),
        ];
        for (name, shape) in
            [("linear", Shape::Linear), ("radial", Shape::Radial), ("conical", Shape::Conical), ("mirrored", Shape::Reflected)]
        {
            let fill = Some(wash(shape, vec2(20.0, 10.0), vec2(60.0, 30.0)));
            let style = Style { fill, stroke: flat(0.0, 0.0, 0.0), width: 3.0, ..Style::default() };
            out.push((name, of(Kind::Path(rect.clone()), style, turned)));
        }
        out
    }

    fn differ(a: &Vector, b: &Vector) -> (u16, f64) {
        let space = ColorSpace::default();
        let (a, b) = (a.render(300, 200, &space), b.render(300, 200, &space));
        let (mut most, mut sum) = (0, 0.0);
        for y in 0..200 {
            for x in 0..300 {
                let d = a.get(x, y).iter().zip(b.get(x, y)).map(|(p, q)| p.abs_diff(q) / 257).max().unwrap();
                (most, sum) = (most.max(d), sum + d as f64);
            }
        }
        (most, sum / 60_000.0)
    }

    #[test]
    fn shapes_look_the_same_after_a_file() {
        let mut d = Document::new(1, "t", 300, 200, None);
        for (name, v) in all() {
            let at = d.state.layers.len();
            let pixels = v.render(300, 200, &d.state.space);
            d.push_layer(name.to_owned(), pixels);
            d.state.layers[at].vector = Some(Arc::new(v));
        }
        let (bytes, note) = crate::psd::write(&d).unwrap();
        assert_eq!(note, None);
        if let Ok(path) = std::env::var("SPECKS_KEEP_PSD") {
            std::fs::write(path, &bytes).unwrap();
        }
        let (back, note) = crate::psd::read(&bytes, "t", 2, |_| None).unwrap();
        assert_eq!(note, None);
        for (name, v) in all() {
            let l = back.state.layers.iter().find(|l| l.name == name).unwrap();
            assert!(!l.pixels.content_bounds().is_empty());
            let (most, mean) = differ(&v, l.vector.as_ref().unwrap());
            assert!(mean < 0.02 && (most < 12 || name == "conical"), "{name}: {most} {mean}");
            assert!(l.mask.is_none() && l.style.is_none());
        }
    }

    #[test]
    fn what_a_file_has_no_words_for_is_left_to_the_pixels() {
        let size = vec2(300.0, 200.0);
        let (_, v) = all().remove(3);
        let refused = |change: &dyn Fn(&mut Vector)| {
            let mut v = v.clone();
            change(&mut v);
            write(&v, size, &ColorSpace::default()).is_none()
        };
        assert!(!refused(&|_| {}));
        assert!(refused(&|v| v.objects[0].matrix = Affine::scale(2.0, 1.0)));
        assert!(refused(&|v| v.objects[0].style.fill = Some(Paint::Flat([1.0, 0.0, 0.0, 0.5]))));
        assert!(refused(&|v| assert!(v.duplicate(v.objects[0].id).is_some())));
        assert!(refused(&|v| (v.objects[0].style.fill, v.objects[0].style.stroke) = (None, None)));
    }

    /// The lines of boxes, each with how it goes with those before and
    /// whether each second line is a hole.
    fn boxes(all: &[(i16, u8, [f32; 4])], size: Vec2) -> Vec<u8> {
        let mut out = vec![0, 0, 0, 3, 0, 0, 0, 0];
        for (how, rule, [x0, y0, x1, y1]) in all {
            out.extend([0, 0, 0, 4]);
            out.extend(how.to_be_bytes());
            out.extend([0, *rule]);
            out.extend([0; 18]);
            for p in [vec2(*x0, *y0), vec2(*x1, *y0), vec2(*x1, *y1), vec2(*x0, *y1)] {
                out.extend([0, 2]);
                let p = p / size * 16_777_216.0;
                (0..3).for_each(|_| [p.y, p.x].iter().for_each(|v| out.extend((*v as i32).to_be_bytes())));
            }
        }
        out
    }

    #[test]
    fn pieces_are_added_and_cut_out_as_the_file_says() {
        let size = vec2(100.0, 100.0);
        let space = ColorSpace::default();
        let (_, fill) = content(&Paint::Flat([1.0, 0.0, 0.0, 1.0]), &Affine::IDENTITY, [0.0; 4], &space).unwrap();
        let mut said = 16u32.to_be_bytes().to_vec();
        made::object(&mut said, &fill);
        let (a, b) = ([10.0, 10.0, 60.0, 60.0], [40.0, 40.0, 90.0, 90.0]);
        let inner = [20.0, 20.0, 30.0, 30.0];
        // Whether the first alone, both, the second alone and the small one
        // within the first are covered.
        for (rows, want) in [
            (vec![(1, 1, a), (1, 1, b)], [true, true, true, true]),
            (vec![(1, 1, a), (2, 1, b)], [true, false, false, true]),
            (vec![(1, 1, a), (3, 1, b)], [false, true, false, false]),
            (vec![(1, 1, a), (0, 1, b)], [true, false, true, true]),
            (vec![(1, 1, a), (-1, 1, inner)], [true, true, false, false]),
            (vec![(1, 2, a), (-1, 2, inner)], [true, true, false, true]),
        ] {
            let path = boxes(&rows, size);
            let parts = Parts { path: Bytes(&path), fill: Bytes(&said), stroke: None };
            let v = read(parts, size, &space).unwrap().unwrap().vector;
            let drawn = v.render(100, 100, &space);
            let covered = [(15, 15), (50, 50), (80, 80), (25, 25)].map(|(x, y)| drawn.get(x, y)[3] > 32768);
            assert_eq!(covered, want, "{rows:?}");
        }
    }
}
