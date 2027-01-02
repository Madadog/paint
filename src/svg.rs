//! SVG, the drawings of the web and of Inkscape: read into layers of shapes,
//! and written from them.
//!
//! What has no counterpart here comes as near as it can (a round gradient
//! that sets off from beside its middle; a pattern, which becomes a picture)
//! or is left out (filters), and the person is told.
//! Layers go as the groups that Inkscape takes for layers; those that hold
//! paint go as pictures inside the file.

use crate::base64;
use crate::blend::BlendMode;
use crate::brush::own::Picture;
use crate::color::{PX_ZERO, Pf, Rgba, f_to_px, px_to_f};
use crate::colorspace::ColorSpace;
use crate::document::{DocId, Document, Group, LayerMask, MAX_DEPTH, mask_cover};
use crate::gradient::{self, Mix, Ramp, Repeat, Stop};
use crate::text::words as letters;
use crate::text::{Align, BUILT_IN, SIZES, TextOptions, Words, with_fonts};
use crate::tiles::{IRect, TileLayer};
use crate::vector::{
    Affine, Corners, Dash, Ends, Kind, Line, Node, Object, Paint, Path, Pattern, Side, Style, Swatch, TextObject, Vector, Wash, numbers,
};
use eframe::egui::{Vec2, vec2};
use roxmltree::Node as Xml;
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write;
use std::sync::Arc;

/// Makes a picture of a picture file's bytes, and says its size.
type Decode<'a> = &'a dyn Fn(&[u8]) -> Option<(TileLayer, i32, i32)>;
/// Makes a picture file of part of a layer.
type Encode<'a> = &'a dyn Fn(&TileLayer, IRect) -> Result<Vec<u8>, String>;

const SVG: &str = "http://www.w3.org/2000/svg";
const XLINK: &str = "http://www.w3.org/1999/xlink";
const INKSCAPE: &str = "http://www.inkscape.org/namespaces/inkscape";

/// The longest side an image made of a drawing may have.
const LONGEST: f32 = 16_384.0;
/// And one that is only as large as it is for being printed finely.
const MOST_FINE: f32 = 6000.0;
/// How many shapes are read before the rest is left out, and how deep
/// things may lie in one another.
const MOST: usize = 50_000;
const DEEPEST: usize = 100;

// ---------------------------------------------------------------- numbers

/// Reads numbers off the front of a text, as paths and lists have them: a
/// sign or a second point begins the next one.
struct Scan<'a>(&'a str);

impl Scan<'_> {
    fn skip(&mut self) {
        self.0 = self.0.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
    }

    fn number(&mut self) -> Option<f32> {
        self.skip();
        let b = self.0.as_bytes();
        let digits = |mut i: usize| {
            while b.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            i
        };
        let start = matches!(b.first(), Some(b'+' | b'-')) as usize;
        let mut end = digits(start);
        if b.get(end) == Some(&b'.') {
            end = digits(end + 1);
        }
        if matches!(b.get(end), Some(b'e' | b'E')) {
            let sign = end + 1 + matches!(b.get(end + 1), Some(b'+' | b'-')) as usize;
            if digits(sign) > sign {
                end = digits(sign);
            }
        }
        let value = self.0[..end].parse::<f32>().ok().filter(|v| v.is_finite())?;
        self.0 = &self.0[end..];
        Some(value)
    }

    fn point(&mut self) -> Option<Vec2> {
        Some(vec2(self.number()?, self.number()?))
    }

    /// One of the two switches of an arc, which may stand without a space.
    fn flag(&mut self) -> Option<bool> {
        self.skip();
        let c = self.0.chars().next().filter(|c| matches!(c, '0' | '1'))?;
        self.0 = &self.0[1..];
        Some(c == '1')
    }
}

fn all_numbers(s: &str) -> Vec<f32> {
    let mut scan = Scan(s);
    std::iter::from_fn(|| scan.number()).collect()
}

/// A length in pixels. Of `whole`, if it is a share of something.
fn length(s: &str, whole: f32) -> Option<f32> {
    let mut scan = Scan(s);
    let v = scan.number()?;
    let unit = match scan.0.trim() {
        "pt" => 4.0 / 3.0,
        "pc" => 16.0,
        "in" => 96.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        "em" | "rem" => 16.0,
        "%" => whole / 100.0,
        _ => 1.0,
    };
    Some(v * unit)
}

fn matrix(s: &str) -> Affine {
    let mut all = Affine::IDENTITY;
    for part in s.split(')') {
        let Some((name, rest)) = part.split_once('(') else { continue };
        let v = all_numbers(rest);
        let at = |i: usize| v.get(i).copied().unwrap_or(0.0);
        let one = match name.trim_matches(|c: char| c.is_whitespace() || c == ',') {
            "matrix" if v.len() >= 6 => Affine([at(0), at(1), at(2), at(3), at(4), at(5)]),
            "translate" => Affine::translate(vec2(at(0), at(1))),
            "scale" => Affine::scale(at(0), v.get(1).copied().unwrap_or(at(0))),
            "rotate" => Affine::about(vec2(at(1), at(2)), Affine::rotate(at(0).to_radians())),
            "skewX" => Affine([1.0, 0.0, at(0).to_radians().tan(), 1.0, 0.0, 0.0]),
            "skewY" => Affine([1.0, at(0).to_radians().tan(), 0.0, 1.0, 0.0, 0.0]),
            _ => continue,
        };
        // The last of them is the first to work.
        all = one.then(&all);
    }
    all
}

// ---------------------------------------------------------------- colours

const NAMES: &str = "aliceblue f0f8ff antiquewhite faebd7 aqua 00ffff aquamarine 7fffd4 azure f0ffff beige f5f5dc bisque ffe4c4 black 000000 \
    blanchedalmond ffebcd blue 0000ff blueviolet 8a2be2 brown a52a2a burlywood deb887 cadetblue 5f9ea0 chartreuse 7fff00 \
    chocolate d2691e coral ff7f50 cornflowerblue 6495ed cornsilk fff8dc crimson dc143c cyan 00ffff darkblue 00008b \
    darkcyan 008b8b darkgoldenrod b8860b darkgray a9a9a9 darkgreen 006400 darkgrey a9a9a9 darkkhaki bdb76b darkmagenta 8b008b \
    darkolivegreen 556b2f darkorange ff8c00 darkorchid 9932cc darkred 8b0000 darksalmon e9967a darkseagreen 8fbc8f \
    darkslateblue 483d8b darkslategray 2f4f4f darkslategrey 2f4f4f darkturquoise 00ced1 darkviolet 9400d3 deeppink ff1493 \
    deepskyblue 00bfff dimgray 696969 dimgrey 696969 dodgerblue 1e90ff firebrick b22222 floralwhite fffaf0 forestgreen 228b22 \
    fuchsia ff00ff gainsboro dcdcdc ghostwhite f8f8ff gold ffd700 goldenrod daa520 gray 808080 green 008000 greenyellow adff2f \
    grey 808080 honeydew f0fff0 hotpink ff69b4 indianred cd5c5c indigo 4b0082 ivory fffff0 khaki f0e68c lavender e6e6fa \
    lavenderblush fff0f5 lawngreen 7cfc00 lemonchiffon fffacd lightblue add8e6 lightcoral f08080 lightcyan e0ffff \
    lightgoldenrodyellow fafad2 lightgray d3d3d3 lightgreen 90ee90 lightgrey d3d3d3 lightpink ffb6c1 lightsalmon ffa07a \
    lightseagreen 20b2aa lightskyblue 87cefa lightslategray 778899 lightslategrey 778899 lightsteelblue b0c4de \
    lightyellow ffffe0 lime 00ff00 limegreen 32cd32 linen faf0e6 magenta ff00ff maroon 800000 mediumaquamarine 66cdaa \
    mediumblue 0000cd mediumorchid ba55d3 mediumpurple 9370db mediumseagreen 3cb371 mediumslateblue 7b68ee \
    mediumspringgreen 00fa9a mediumturquoise 48d1cc mediumvioletred c71585 midnightblue 191970 mintcream f5fffa mistyrose ffe4e1 \
    moccasin ffe4b5 navajowhite ffdead navy 000080 oldlace fdf5e6 olive 808000 olivedrab 6b8e23 orange ffa500 orangered ff4500 \
    orchid da70d6 palegoldenrod eee8aa palegreen 98fb98 paleturquoise afeeee palevioletred db7093 papayawhip ffefd5 \
    peachpuff ffdab9 peru cd853f pink ffc0cb plum dda0dd powderblue b0e0e6 purple 800080 rebeccapurple 663399 red ff0000 \
    rosybrown bc8f8f royalblue 4169e1 saddlebrown 8b4513 salmon fa8072 sandybrown f4a460 seagreen 2e8b57 seashell fff5ee \
    sienna a0522d silver c0c0c0 skyblue 87ceeb slateblue 6a5acd slategray 708090 slategrey 708090 snow fffafa springgreen 00ff7f \
    steelblue 4682b4 tan d2b48c teal 008080 thistle d8bfd8 tomato ff6347 turquoise 40e0d0 violet ee82ee wheat f5deb3 \
    white ffffff whitesmoke f5f5f5 yellow ffff00 yellowgreen 9acd32";

fn colour(s: &str) -> Option<Rgba> {
    let s = s.trim().to_ascii_lowercase();
    if let Some(hex) = s.strip_prefix('#') {
        // With four or eight digits the last are how solid it is.
        let (rgb, a) = match hex.len() {
            4 if hex.is_ascii() => (&hex[..3], u8::from_str_radix(&hex[3..], 16).ok()? * 17),
            8 if hex.is_ascii() => (&hex[..6], u8::from_str_radix(&hex[6..], 16).ok()?),
            _ => (hex, 255),
        };
        return Some(Rgba { a: a as f32 / 255.0, ..Rgba::parse_hex(rgb)? });
    }
    if let Some((name, rest)) = s.split_once('(') {
        let parts: Vec<(f32, bool)> = rest
            .split([',', ' ', '/', ')'])
            .filter(|p| !p.is_empty())
            .filter_map(|p| Some((Scan(p).number()?, p.ends_with('%'))))
            .collect();
        let [a, b, c, ..] = parts[..] else { return None };
        let alpha = parts.get(3).map_or(1.0, |(v, share)| if *share { v / 100.0 } else { *v }).clamp(0.0, 1.0);
        return match name {
            "rgb" | "rgba" => {
                let v = |(v, share): (f32, bool)| (v / if share { 100.0 } else { 255.0 }).clamp(0.0, 1.0);
                Some(Rgba { r: v(a), g: v(b), b: v(c), a: alpha })
            }
            "hsl" | "hsla" => {
                let (h, s, l) = (a.0.rem_euclid(360.0) / 30.0, (b.0 / 100.0).clamp(0.0, 1.0), (c.0 / 100.0).clamp(0.0, 1.0));
                let v = |n: f32| {
                    let k = (n + h) % 12.0;
                    l - s * l.min(1.0 - l) * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
                };
                Some(Rgba { r: v(0.0), g: v(8.0), b: v(4.0), a: alpha })
            }
            _ => None,
        };
    }
    if s == "transparent" {
        return Some(Rgba { a: 0.0, ..Rgba::BLACK });
    }
    let words: Vec<&str> = NAMES.split(' ').collect();
    words.chunks_exact(2).find(|w| w[0] == s).and_then(|w| Rgba::parse_hex(w[1]))
}

// ------------------------------------------------------------------ paths

/// Puts the pieces of one path together, each of its lines apart.
#[derive(Default)]
struct Pen {
    done: Vec<Path>,
    now: Path,
}

impl Pen {
    fn finish(&mut self, closed: bool) {
        let mut path = std::mem::take(&mut self.now);
        path.closed = closed;
        if path.nodes.len() > 1 {
            let (first, last) = (path.nodes[0], path.nodes[path.nodes.len() - 1]);
            // A line that comes back to where it began has one node there.
            if closed && path.nodes.len() > 2 && (first.pos() - last.pos()).length() < 1e-3 {
                path.nodes[0].before = last.before;
                path.nodes.pop();
            }
            for node in &mut path.nodes {
                let (a, b) = (node.handle(Side::Before), node.handle(Side::After));
                let (la, lb) = (a.length(), b.length());
                node.smooth = la > 1e-3 && lb > 1e-3 && a.dot(b) < -0.9999 * la * lb;
            }
            self.done.push(path);
        }
    }

    fn start(&mut self, at: Vec2) {
        self.finish(false);
        self.now.nodes.push(Node::corner(at));
    }

    fn line(&mut self, to: Vec2) {
        self.now.nodes.push(Node::corner(to));
    }

    fn curve(&mut self, c1: Vec2, c2: Vec2, to: Vec2) {
        let Some(last) = self.now.nodes.last_mut() else { return };
        let out = c1 - last.pos();
        last.after = [out.x, out.y];
        let back = c2 - to;
        self.now.nodes.push(Node { at: [to.x, to.y], before: [back.x, back.y], ..Node::default() });
    }

    /// Part of an oval, as curves of no more than a quarter turn each.
    fn arc(&mut self, from: Vec2, r: Vec2, turn: f32, large: bool, sweep: bool, to: Vec2) {
        let mut r = r.abs();
        if r.x < 1e-6 || r.y < 1e-6 {
            return self.line(to);
        }
        // Worked out as the appendix of the standard has it: first as if
        // the oval were a circle of radius 1 about the origin.
        let (sin, cos) = turn.to_radians().sin_cos();
        let half = (from - to) * 0.5;
        let p = vec2(cos * half.x + sin * half.y, -sin * half.x + cos * half.y);
        let reach = (p.x / r.x).powi(2) + (p.y / r.y).powi(2);
        if reach < 1e-12 {
            return;
        }
        if reach > 1.0 {
            r *= reach.sqrt();
        }
        let p = vec2(p.x / r.x, p.y / r.y);
        let k = (1.0 / p.length_sq() - 1.0).max(0.0).sqrt() * if large == sweep { -1.0 } else { 1.0 };
        let c = vec2(p.y, -p.x) * k;
        let angle = |v: Vec2| v.y.atan2(v.x);
        let (a0, a1) = (angle(p - c), angle(-p - c));
        let mut span = a1 - a0;
        if sweep && span < 0.0 {
            span += std::f32::consts::TAU;
        } else if !sweep && span > 0.0 {
            span -= std::f32::consts::TAU;
        }
        let middle = (from + to) * 0.5;
        let place = |v: Vec2| {
            let v = vec2((v.x + c.x) * r.x, (v.y + c.y) * r.y);
            middle + vec2(cos * v.x - sin * v.y, sin * v.x + cos * v.y)
        };
        let pieces = (span.abs() / std::f32::consts::FRAC_PI_2 - 1e-3).ceil().max(1.0);
        let step = span / pieces;
        let pull = 4.0 / 3.0 * (step / 4.0).tan();
        for i in 0..pieces as usize {
            let (s0, c0) = (a0 + step * i as f32).sin_cos();
            let (s1, c1) = (a0 + step * (i + 1) as f32).sin_cos();
            let end = if i + 1 == pieces as usize { to } else { place(vec2(c1, s1)) };
            self.curve(place(vec2(c0 - pull * s0, s0 + pull * c0)), place(vec2(c1 + pull * s1, s1 - pull * c1)), end);
        }
    }
}

/// The lines of a path's `d`. As the standard asks, what comes before a
/// mistake is kept.
fn paths(d: &str) -> Vec<Path> {
    let mut pen = Pen::default();
    let mut scan = Scan(d);
    let (mut at, mut start) = (Vec2::ZERO, Vec2::ZERO);
    let mut command = None;
    // The control point a smooth curve carries on from.
    let (mut cubic, mut quad) = (None, None);
    let mut step = || -> Option<()> {
        scan.skip();
        let next = scan.0.chars().next()?;
        if next.is_ascii_alphabetic() {
            scan.0 = &scan.0[1..];
            command = Some(next);
        } else if matches!(command, Some('z' | 'Z')) {
            return None;
        }
        let c = command?;
        let from = if c.is_ascii_lowercase() { at } else { Vec2::ZERO };
        let c = c.to_ascii_uppercase();
        if c != 'M' && c != 'Z' && pen.now.nodes.is_empty() {
            pen.start(at);
        }
        let (was_cubic, was_quad) = (cubic.take(), quad.take());
        match c {
            'M' => {
                at = from + scan.point()?;
                start = at;
                pen.start(at);
                // More points after it are lines.
                command = Some(if from == Vec2::ZERO && command == Some('M') { 'L' } else { 'l' });
            }
            'L' => {
                at = from + scan.point()?;
                pen.line(at);
            }
            'H' => {
                at.x = from.x + scan.number()?;
                pen.line(at);
            }
            'V' => {
                at.y = from.y + scan.number()?;
                pen.line(at);
            }
            'C' | 'S' => {
                let c1 = if c == 'C' { from + scan.point()? } else { was_cubic.map_or(at, |q: Vec2| at * 2.0 - q) };
                let (c2, to) = (from + scan.point()?, from + scan.point()?);
                pen.curve(c1, c2, to);
                (at, cubic) = (to, Some(c2));
            }
            'Q' | 'T' => {
                let q = if c == 'Q' { from + scan.point()? } else { was_quad.map_or(at, |q: Vec2| at * 2.0 - q) };
                let to = from + scan.point()?;
                pen.curve(at + (q - at) * (2.0 / 3.0), to + (q - to) * (2.0 / 3.0), to);
                (at, quad) = (to, Some(q));
            }
            'A' => {
                let (r, turn) = (scan.point()?, scan.number()?);
                let (large, sweep) = (scan.flag()?, scan.flag()?);
                let to = from + scan.point()?;
                pen.arc(at, r, turn, large, sweep, to);
                at = to;
            }
            'Z' => {
                pen.finish(true);
                at = start;
            }
            _ => return None,
        }
        Some(())
    };
    while step().is_some() {}
    pen.finish(false);
    pen.done
}

/// Whether a point is inside a closed line, and which way round it runs.
fn inside(line: &[Vec2], p: Vec2) -> bool {
    let n = line.len();
    let crossed = |i: usize| {
        let (a, b) = (line[i], line[(i + 1) % n]);
        (a.y <= p.y) != (b.y <= p.y) && a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x) > p.x
    };
    (0..n).filter(|i| crossed(*i)).count() % 2 == 1
}

fn runs_round(line: &[Vec2]) -> bool {
    let n = line.len();
    (0..n).map(|i| line[i].x * line[(i + 1) % n].y - line[i].y * line[(i + 1) % n].x).sum::<f32>() >= 0.0
}

/// Shapes here are filled wherever their lines wind round a place. Where
/// every other line is to be a hole, run them so that it comes to that.
pub fn make_holes(paths: &mut [Path]) {
    let size = paths.iter().flat_map(|p| &p.nodes).map(|n| n.pos().x.abs().max(n.pos().y.abs())).fold(1.0, f32::max);
    let lines: Vec<Vec<Vec2>> = paths.iter().map(|p| p.flatten(size * 1e-3)).collect();
    if lines.len() > 2000 {
        return;
    }
    for (i, path) in paths.iter_mut().enumerate() {
        let depth = lines.iter().enumerate().filter(|(j, line)| *j != i && inside(line, lines[i][0])).count();
        if runs_round(&lines[i]) == (depth % 2 == 1) {
            path.reverse();
        }
    }
}

// ----------------------------------------------------------------- styles

/// How things are painted, handed down from what they lie in.
/// What a thing is painted with.
#[derive(Clone, PartialEq)]
enum Ink {
    Flat(Rgba),
    /// A gradient, and whether it is laid out by the box round the thing:
    /// the box is then one unit wide and one high.
    Wash(Wash, bool),
    /// A pattern, by the name it has in the file.
    Pattern(String),
}

#[derive(Clone)]
struct Look {
    fill: Option<Ink>,
    stroke: Option<Ink>,
    fill_opacity: f32,
    stroke_opacity: f32,
    opacity: f32,
    width: f32,
    dash: Vec<f32>,
    shift: f32,
    ends: Ends,
    corners: Corners,
    even_odd: bool,
    hidden: bool,
    /// What `currentColor` is.
    colour: Rgba,
    family: String,
    size: f32,
    bold: bool,
    sloped: bool,
    spacing: f32,
    underline: bool,
    strike: bool,
    align: Align,
    /// Its text runs down.
    down: bool,
}

/// Part of a text that says where it goes.
struct Run {
    at: Vec2,
    pieces: Vec<(Look, String)>,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            fill: Some(Ink::Flat(Rgba::BLACK)),
            stroke: None,
            fill_opacity: 1.0,
            stroke_opacity: 1.0,
            opacity: 1.0,
            width: 1.0,
            dash: Vec::new(),
            shift: 0.0,
            ends: Ends::Flat,
            corners: Corners::Sharp,
            even_odd: false,
            hidden: false,
            colour: Rgba::BLACK,
            family: BUILT_IN[0].to_owned(),
            size: 16.0,
            bold: false,
            sloped: false,
            spacing: 0.0,
            underline: false,
            strike: false,
            align: Align::Left,
            down: false,
        }
    }
}

/// A style sheet's rule: what it is for, and what it sets.
struct Rule {
    tag: Option<String>,
    class: Option<String>,
    id: Option<String>,
    sets: Vec<(String, String)>,
}

fn declarations(s: &str) -> Vec<(String, String)> {
    let one = |d: &str| {
        let (name, value) = d.split_once(':')?;
        Some((name.trim().to_ascii_lowercase(), value.trim().trim_end_matches("!important").trim().to_owned()))
    };
    s.split(';').filter_map(one).collect()
}

/// The rules of a style sheet that are for a tag, a class, a name, or a
/// tag and one of those.
fn rules(css: &str) -> Vec<Rule> {
    let mut plain = String::new();
    for (i, part) in css.split("/*").enumerate() {
        plain.push_str(if i == 0 { part } else { part.split_once("*/").map_or("", |p| p.1) });
    }
    let mut out = Vec::new();
    for block in plain.split('}') {
        let Some((selectors, body)) = block.split_once('{') else { continue };
        for selector in selectors.split(',').map(str::trim) {
            let tag_end = selector.find(['.', '#']).unwrap_or(selector.len());
            let (tag, rest) = selector.split_at(tag_end);
            if selector.is_empty()
                || selector.contains([' ', '>', ':', '[', '+', '~', '@'])
                || rest.get(1..).is_some_and(|r| r.contains(['.', '#']))
            {
                continue;
            }
            out.push(Rule {
                tag: Some(tag.to_owned()).filter(|t| !t.is_empty() && t != "*"),
                class: rest.strip_prefix('.').map(str::to_owned),
                id: rest.strip_prefix('#').map(str::to_owned),
                sets: declarations(body),
            });
        }
    }
    // The more exact a rule is, the later it has its say.
    out.sort_by_key(|r| (r.id.is_some(), r.class.is_some(), r.tag.is_some()));
    out
}

// ------------------------------------------------------------------- read

enum What {
    Shapes(Vector),
    Paint(TileLayer),
    Group,
}

/// A layer to be.
struct Row {
    name: String,
    what: What,
    opacity: f32,
    blend: BlendMode,
    hidden: bool,
    depth: u8,
}

struct Reader<'a, 'i> {
    ids: HashMap<&'a str, Xml<'a, 'i>>,
    rules: Vec<Rule>,
    size: (i32, i32),
    /// The size of the drawing's own plane, for lengths that are a share of it.
    plane: Vec2,
    rows: Vec<Row>,
    shapes: usize,
    /// The groups that what is being read lies in, and how many there were.
    groups: Vec<u64>,
    named: u64,
    /// Patterns made into pictures, by their names and the boxes they were
    /// laid out by, and how deep in one another they are being made.
    swatches: HashMap<(String, [u32; 4]), Option<Pattern>>,
    within: u32,
    lost: BTreeSet<&'static str>,
    decode: Decode<'a>,
}

/// Read a drawing. With the image comes what there is to say about what
/// could not be taken over. `decode` makes a picture of a picture file.
pub fn read(text: &str, name: &str, id: DocId, decode: Decode) -> Result<(Document, Option<String>), String> {
    read_sized(text, name, id, decode, None)
}

/// The same, made to fill an image of a given size.
pub fn read_sized(
    text: &str,
    name: &str,
    id: DocId,
    decode: Decode,
    size: Option<(i32, i32)>,
) -> Result<(Document, Option<String>), String> {
    let options = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
    let tree = roxmltree::Document::parse_with_options(text, options).map_err(|e| format!("it is not sound XML: {e}"))?;
    let root = tree.root_element();
    if root.tag_name().name() != "svg" {
        return Err("it is not an SVG drawing".to_owned());
    }
    let view = root.attribute("viewBox").map(all_numbers).filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0);
    let side = |name: &str, i: usize| {
        let share = root.attribute(name).is_none_or(|s| s.trim().ends_with('%'));
        let given = root.attribute(name).filter(|_| !share).and_then(|s| length(s, 0.0)).filter(|v| *v > 0.0);
        given.or(view.as_ref().map(|v| v[i]))
    };
    let (w, h) = match (side("width", 2), side("height", 3)) {
        (Some(w), Some(h)) => (w, h),
        // What a browser makes of a drawing that says nothing of its size.
        _ => (300.0, 150.0),
    };
    // One that says how large it is on paper comes as fine as that is
    // printed, or as its own numbers are if they are pixels fine enough.
    let on_paper = |name: &str| root.attribute(name).is_some_and(|s| ["mm", "cm", "in", "pt", "pc"].iter().any(|u| s.trim().ends_with(u)));
    let mut ppi = None;
    let (w, h) = match size {
        Some((w, h)) => (w as f32, h as f32),
        None if on_paper("width") && on_paper("height") => {
            let own = view.as_ref().map_or(0.0, |v| v[2] / w * 96.0);
            let fine = if (90.0..=1200.0).contains(&own) { own } else { (MOST_FINE * 96.0 / w.max(h)).min(300.0) };
            // Such numbers were rounded on the way.
            let fine = if (fine - fine.round()).abs() < 0.02 { fine.round() } else { fine };
            ppi = Some(fine);
            // What comes to whole pixels but for that is whole.
            let whole = |v: f32| if (v - v.round()).abs() < 0.02 { v.round() } else { v };
            (whole(w * fine / 96.0), whole(h * fine / 96.0))
        }
        None => (w, h),
    };
    let fit = (LONGEST / w.max(h)).min(1.0);
    let (w, h) = (w * fit, h * fit);
    let size = ((w - 1e-3).ceil().max(1.0) as i32, (h - 1e-3).ceil().max(1.0) as i32);
    let mut reader = Reader {
        ids: tree.descendants().filter_map(|n| Some((n.attribute("id")?, n))).collect(),
        rules: tree.descendants().filter(|n| n.tag_name().name() == "style").flat_map(|n| rules(n.text().unwrap_or(""))).collect(),
        size,
        plane: view.as_ref().map_or(vec2(w, h) / fit * (96.0 / ppi.unwrap_or(96.0)), |v| vec2(v[2], v[3])),
        rows: Vec::new(),
        shapes: 0,
        groups: Vec::new(),
        named: 0,
        swatches: HashMap::new(),
        within: 0,
        lost: BTreeSet::new(),
        decode,
    };
    let matrix = match &view {
        Some(v) => fit_box(v, vec2(w, h), root.attribute("preserveAspectRatio")),
        None => {
            let k = fit * ppi.unwrap_or(96.0) / 96.0;
            Affine::scale(k, k)
        }
    };
    let look = reader.look(root, &Look::default());
    reader.children(root, &matrix, &look, 0, 0);
    let mut doc = made(std::mem::take(&mut reader.rows), size, name, id);
    doc.state.ppi = ppi.map(|ppi| ppi * fit).filter(|ppi| crate::paper::RANGE.contains(ppi));
    if doc.state.layers.iter().all(|l| !l.has_paint()) {
        return Err("there is nothing in it that can be read".to_owned());
    }
    doc.state.active = doc.state.layers.iter().rposition(|l| l.has_paint()).unwrap_or(0);
    doc.state.tidy();
    let lost: Vec<&str> = reader.lost.into_iter().collect();
    Ok((doc, (!lost.is_empty()).then(|| format!("Not all could be taken over: {}.", lost.join("; ")))))
}

/// An image of the layers that were read.
fn made(rows: Vec<Row>, size: (i32, i32), name: &str, id: DocId) -> Document {
    let mut doc = Document::empty(id, name, size.0, size.1);
    let space = doc.state.space.clone();
    for mut row in rows {
        if let What::Shapes(v) = &mut row.what {
            v.tidy_groups();
            // One round all there is says nothing.
            let all: Vec<u64> = v.objects.iter().map(|o| o.id).collect();
            while all.len() > 1 && v.company(all[0]).len() == all.len() {
                v.ungroup(&all);
            }
        }
        let blank = TileLayer::new(size.0, size.1);
        let name = if row.name.is_empty() { format!("Layer {}", doc.state.layers.len() + 1) } else { row.name };
        let (pixels, vector, group) = match row.what {
            What::Shapes(v) => (v.render(size.0, size.1, &space), Some(v.into()), None),
            What::Paint(p) => (p, None, None),
            What::Group => (blank, None, Some(Group::default())),
        };
        let layer = doc.push_layer(name, pixels);
        layer.vector = vector;
        layer.group = group;
        layer.opacity = row.opacity;
        layer.blend = row.blend;
        layer.visible = !row.hidden;
        layer.depth = row.depth;
    }
    doc
}

/// The map that fits a box of a drawing into a size, in the middle of it
/// unless it says otherwise.
fn fit_box(v: &[f32], size: Vec2, how: Option<&str>) -> Affine {
    let (mut kx, mut ky) = (size.x / v[2], size.y / v[3]);
    let how = how.unwrap_or("");
    if !how.contains("none") {
        let k = if how.contains("slice") { kx.max(ky) } else { kx.min(ky) };
        (kx, ky) = (k, k);
    }
    let side = |low: &str, high: &str| {
        if how.contains(low) {
            0.0
        } else if how.contains(high) {
            1.0
        } else {
            0.5
        }
    };
    let room = size - vec2(v[2] * kx, v[3] * ky);
    let at = vec2(room.x * side("xMin", "xMax"), room.y * side("YMin", "YMax"));
    Affine::translate(-vec2(v[0], v[1])).then(&Affine::scale(kx, ky)).then(&Affine::translate(at))
}

fn blend_named(name: &str) -> Option<BlendMode> {
    BLENDS.iter().find(|(n, _)| *n == name.trim()).map(|(_, m)| *m)
}

const BLENDS: [(&str, BlendMode); 17] = [
    ("normal", BlendMode::Normal),
    ("multiply", BlendMode::Multiply),
    ("screen", BlendMode::Screen),
    ("overlay", BlendMode::Overlay),
    ("darken", BlendMode::Darken),
    ("lighten", BlendMode::Lighten),
    ("color-dodge", BlendMode::ColorDodge),
    ("color-burn", BlendMode::ColorBurn),
    ("hard-light", BlendMode::HardLight),
    ("soft-light", BlendMode::SoftLight),
    ("difference", BlendMode::Difference),
    ("exclusion", BlendMode::Exclusion),
    ("hue", BlendMode::Hue),
    ("saturation", BlendMode::Saturation),
    ("color", BlendMode::Color),
    ("luminosity", BlendMode::Luminosity),
    ("plus-lighter", BlendMode::Add),
];

/// The thing a link inside the file is to.
fn link<'a>(node: Xml<'a, '_>) -> Option<&'a str> {
    node.attribute("href").or_else(|| node.attribute((XLINK, "href")))
}

impl<'a, 'i> Reader<'a, 'i> {
    /// All that is set about how a thing looks, the last word last.
    fn sets(&self, node: Xml<'a, 'i>) -> Vec<(String, String)> {
        let tag = node.tag_name().name();
        let classes: Vec<&str> = node.attribute("class").unwrap_or("").split_ascii_whitespace().collect();
        let mut out: Vec<(String, String)> =
            node.attributes().filter(|a| a.namespace().is_none()).map(|a| (a.name().to_owned(), a.value().to_owned())).collect();
        for rule in &self.rules {
            let fits = rule.tag.as_ref().is_none_or(|t| t == tag)
                && rule.class.as_ref().is_none_or(|c| classes.contains(&c.as_str()))
                && rule.id.as_ref().is_none_or(|i| node.attribute("id") == Some(i));
            if fits {
                out.extend(rule.sets.iter().cloned());
            }
        }
        out.extend(declarations(node.attribute("style").unwrap_or("")));
        out
    }

    /// The colours of a gradient, in order.
    fn stops(&self, node: Xml<'a, 'i>, look: &Look) -> Vec<Stop> {
        let mut stops: Vec<Stop> = Vec::new();
        for stop in node.children().filter(|c| c.tag_name().name() == "stop") {
            let (mut c, mut a, mut at) = (Rgba::BLACK, 1.0, 0.0);
            for (name, value) in self.sets(stop) {
                match name.as_str() {
                    "stop-color" => c = if value.trim() == "currentColor" { look.colour } else { colour(&value).unwrap_or(c) },
                    "stop-opacity" => a = length(&value, 1.0).unwrap_or(1.0),
                    "offset" => at = length(&value, 1.0).unwrap_or(0.0),
                    _ => {}
                }
            }
            // None comes before the one before it.
            let least = stops.last().map_or(0.0, |s| s.at);
            stops.push(Stop { at: at.clamp(0.0, 1.0).max(least), colour: Rgba { a: c.a * a, ..c } });
        }
        stops
    }

    /// A gradient from the element that describes it. What that does not
    /// say, the one it links to does, and so on.
    fn gradient(&mut self, node: Xml<'a, 'i>, look: &Look) -> Option<Ink> {
        let mut chain = vec![node];
        for _ in 0..8 {
            let next = link(chain[chain.len() - 1]).and_then(|l| self.ids.get(l.trim_start_matches('#')).copied());
            let Some(next) = next.filter(|n| n.tag_name().name().ends_with("Gradient")) else { break };
            chain.push(next);
        }
        let stops = chain.iter().map(|n| self.stops(*n, look)).find(|s| !s.is_empty())?;
        let last = stops[stops.len() - 1].colour;
        if stops.len() == 1 {
            return Some(Ink::Flat(last));
        }
        let set = |name: &str| chain.iter().find_map(|n| n.attribute(name));
        let by_box = set("gradientUnits") != Some("userSpaceOnUse");
        let whole = if by_box { vec2(1.0, 1.0) } else { self.plane };
        let far = |name: &str, whole: f32, or: f32| set(name).and_then(|v| length(v, whole)).unwrap_or(or * whole);
        let repeat = match set("spreadMethod") {
            Some("repeat") => Repeat::Again,
            Some("reflect") => Repeat::BackAndForth,
            _ => Repeat::Once,
        };
        let round = node.tag_name().name() == "radialGradient";
        let (from, to) = if round {
            let r = far("r", if by_box { 1.0 } else { self.plane.length() / 2f32.sqrt() }, 0.5);
            let from = vec2(far("cx", whole.x, 0.5), far("cy", whole.y, 0.5));
            let focus = vec2(far("fx", whole.x, from.x / whole.x), far("fy", whole.y, from.y / whole.y));
            if (focus - from).length() > r * 0.01 {
                self.lost.insert("a round gradient set off from beside its middle, and sets off from the middle now");
            }
            (from, from + vec2(r, 0.0))
        } else {
            (vec2(far("x1", whole.x, 0.0), far("y1", whole.y, 0.0)), vec2(far("x2", whole.x, 1.0), far("y2", whole.y, 0.0)))
        };
        if (to - from).length() < 1e-6 {
            return Some(Ink::Flat(last));
        }
        let shape = if round { gradient::Shape::Radial } else { gradient::Shape::Linear };
        let mut wash = Wash::new(shape, repeat, Mix::Plain, &stops, from, to);
        wash.map = wash.map.then(&set("gradientTransform").map_or(Affine::IDENTITY, matrix));
        Some(Ink::Wash(wash, by_box))
    }

    fn paint(&mut self, s: &str, look: &Look) -> Option<Ink> {
        let s = s.trim();
        if let Some(rest) = s.strip_prefix("url(") {
            let (name, other) = rest.split_once(')').unwrap_or((rest, ""));
            let name = name.trim_matches(['"', '\'', ' ']).trim_start_matches('#');
            let node = self.ids.get(name).copied();
            if let Some(node) = node.filter(|n| n.tag_name().name().ends_with("Gradient")) {
                // One with no colours paints nothing.
                return self.gradient(node, look);
            }
            if node.is_some_and(|n| n.tag_name().name() == "pattern") {
                return Some(Ink::Pattern(name.to_owned()));
            }
            return if other.trim().is_empty() { None } else { self.paint(other, look) };
        }
        match s {
            "none" => None,
            "currentColor" | "currentcolor" => Some(Ink::Flat(look.colour)),
            _ => colour(s).map(Ink::Flat),
        }
    }

    fn look(&mut self, node: Xml<'a, 'i>, from: &Look) -> Look {
        let mut out = from.clone();
        let sets = self.sets(node);
        if let Some(c) = sets.iter().rev().find(|(n, _)| n == "color").and_then(|(_, v)| colour(v)) {
            out.colour = c;
        }
        let share = |v: &str| length(v, 1.0).map(|v| v.clamp(0.0, 1.0));
        let mut own = 1.0;
        for (name, value) in &sets {
            let v = value.trim();
            if v == "inherit" {
                continue;
            }
            match name.as_str() {
                "fill" => out.fill = self.paint(v, &out.clone()),
                "stroke" => out.stroke = self.paint(v, &out.clone()),
                "fill-opacity" => out.fill_opacity = share(v).unwrap_or(1.0),
                "stroke-opacity" => out.stroke_opacity = share(v).unwrap_or(1.0),
                "stroke-width" => out.width = length(v, self.plane.length() / 2f32.sqrt()).unwrap_or(out.width).max(0.0),
                "stroke-dasharray" => out.dash = all_numbers(v),
                "stroke-dashoffset" => out.shift = length(v, self.plane.length() / 2f32.sqrt()).unwrap_or(0.0),
                "stroke-linecap" => {
                    out.ends = match v {
                        "round" => Ends::Round,
                        "square" => Ends::Square,
                        _ => Ends::Flat,
                    }
                }
                "stroke-linejoin" => {
                    out.corners = match v {
                        "round" => Corners::Round,
                        "bevel" => Corners::Cut,
                        _ => Corners::Sharp,
                    }
                }
                "opacity" => own = share(v).unwrap_or(1.0),
                "fill-rule" => out.even_odd = v == "evenodd",
                "display" if v == "none" => out.hidden = true,
                "visibility" => out.hidden = v != "visible",
                "font-size" => {
                    let em = v.strip_suffix("em").filter(|v| !v.ends_with('r')).and_then(|v| v.trim().parse::<f32>().ok());
                    out.size = em.map(|k| k * from.size).or_else(|| length(v, from.size)).unwrap_or(out.size);
                }
                "font-family" => {
                    let first = v.split(',').next().unwrap_or("").trim().trim_matches(['"', '\'']);
                    out.family = match first {
                        "" | "sans-serif" | "serif" | "system-ui" => BUILT_IN[0].to_owned(),
                        "monospace" => BUILT_IN[1].to_owned(),
                        name => name.to_owned(),
                    };
                }
                "font-weight" => out.bold = v.starts_with("bold") || v.parse::<f32>().is_ok_and(|w| w >= 600.0),
                "font-style" => out.sloped = v != "normal",
                "letter-spacing" => out.spacing = length(v, 0.0).unwrap_or(0.0),
                "text-decoration" | "text-decoration-line" => {
                    (out.underline, out.strike) = (v.contains("underline"), v.contains("line-through"));
                }
                "text-anchor" => {
                    out.align = match v {
                        "middle" => Align::Centre,
                        "end" => Align::Right,
                        _ => Align::Left,
                    }
                }
                "writing-mode" => out.down = v.starts_with("vertical") || v.starts_with("tb"),
                "filter" if v != "none" => {
                    self.lost.insert("filters were left out");
                }
                "mask" | "clip-path" if v != "none" => {
                    self.lost.insert("masks and clipping were left out");
                }
                _ => {}
            }
        }
        out.opacity *= own;
        out
    }

    fn children(&mut self, node: Xml<'a, 'i>, m: &Affine, look: &Look, level: usize, depth: u8) {
        for child in node.children().filter(Xml::is_element) {
            self.element(child, m, look, level, depth);
        }
    }

    fn element(&mut self, node: Xml<'a, 'i>, m: &Affine, from: &Look, level: usize, depth: u8) {
        if level > DEEPEST || node.tag_name().namespace().is_some_and(|n| n != SVG) {
            return;
        }
        let tag = node.tag_name().name();
        if matches!(
            tag,
            "defs" | "symbol" | "style" | "title" | "desc" | "metadata" | "clipPath" | "mask" | "marker" | "pattern" | "filter" | "script"
        ) || tag.ends_with("Gradient")
        {
            return;
        }
        let own = node.attribute("transform").map_or(Affine::IDENTITY, matrix);
        let m = &own.then(m);
        let mut look = self.look(node, from);
        let number = |name: &str, whole: f32| node.attribute(name).and_then(|v| length(v, whole));
        let (x, y) = (number("x", self.plane.x).unwrap_or(0.0), number("y", self.plane.y).unwrap_or(0.0));
        match tag {
            "g" | "a" | "svg" => {
                let layer = node.attribute((INKSCAPE, "groupmode")) == Some("layer");
                let sets = self.sets(node);
                let mode = sets.iter().rev().find(|(n, _)| n == "mix-blend-mode").and_then(|(_, v)| blend_named(v)).unwrap_or_default();
                let m =
                    match node.attribute("viewBox").map(all_numbers).filter(|v| tag == "svg" && v.len() == 4 && v[2] > 0.0 && v[3] > 0.0) {
                        Some(v) => {
                            let size = vec2(number("width", self.plane.x).unwrap_or(v[2]), number("height", self.plane.y).unwrap_or(v[3]));
                            &fit_box(&v, size, node.attribute("preserveAspectRatio")).then(&Affine::translate(vec2(x, y))).then(m)
                        }
                        None => m,
                    };
                if !layer && mode == BlendMode::Normal {
                    if !look.hidden {
                        // What lies in it is a group of shapes.
                        self.named += 1;
                        self.groups.push(self.named);
                        self.children(node, m, &look, level + 1, depth);
                        self.groups.pop();
                    }
                    return;
                }
                // A layer of its own, or several in a group.
                let first = self.rows.len();
                let (opacity, hidden) = (look.opacity, look.hidden);
                (look.opacity, look.hidden) = (1.0, false);
                let inner = (depth + 1).min(MAX_DEPTH);
                // Something to end the layer before.
                self.rows.push(Row { name: String::new(), what: What::Group, opacity: 1.0, blend: mode, hidden: false, depth: inner });
                self.children(node, m, &look, level + 1, inner);
                self.rows.remove(first);
                let name = node.attribute((INKSCAPE, "label")).or_else(|| node.attribute("id")).unwrap_or("").to_owned();
                let group = node.attribute("data-specks") == Some("group");
                if self.rows.len() == first + 1 && !group {
                    let row = &mut self.rows[first];
                    (row.name, row.hidden) = (name, hidden);
                    (row.opacity, row.blend, row.depth) = (row.opacity * opacity, mode, depth);
                } else if self.rows.len() > first || group {
                    self.rows.push(Row { name, what: What::Group, opacity, blend: mode, hidden, depth });
                }
            }
            "use" => {
                let Some(to) = link(node).and_then(|l| self.ids.get(l.trim_start_matches('#')).copied()) else { return };
                let m = Affine::translate(vec2(x, y)).then(m);
                if look.hidden || level > 20 {
                    return;
                }
                if to.tag_name().name() == "symbol" {
                    let m = match to.attribute("viewBox").map(all_numbers).filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0) {
                        Some(v) => {
                            let size = vec2(number("width", self.plane.x).unwrap_or(v[2]), number("height", self.plane.y).unwrap_or(v[3]));
                            fit_box(&v, size, to.attribute("preserveAspectRatio")).then(&m)
                        }
                        None => m,
                    };
                    let look = self.look(to, &look);
                    self.children(to, &m, &look, level + 1, depth);
                } else {
                    self.element(to, &m, &look, level + 1, depth);
                }
            }
            "switch" => {
                if let Some(first) = node.children().find(Xml::is_element).filter(|_| !look.hidden) {
                    self.element(first, m, &look, level + 1, depth);
                }
            }
            "image" if !look.hidden => self.image(node, m, &look, depth),
            "text" if !look.hidden => self.text(node, m, &look, depth),
            _ if look.hidden => {}
            "path" => self.shape(paths(node.attribute("d").unwrap_or("")), m, &look, depth),
            "rect" => {
                let size = vec2(number("width", self.plane.x).unwrap_or(0.0), number("height", self.plane.y).unwrap_or(0.0));
                if size.x <= 0.0 || size.y <= 0.0 {
                    return;
                }
                let (rx, ry) = (number("rx", self.plane.x), number("ry", self.plane.y));
                let r = vec2(rx.or(ry).unwrap_or(0.0), ry.or(rx).unwrap_or(0.0)).min(size * 0.5).max(Vec2::ZERO);
                let path = if r.x < 1e-3 || r.y < 1e-3 { Path::rect(vec2(x, y), vec2(x, y) + size) } else { rounded(vec2(x, y), size, r) };
                self.shape(vec![path], m, &look, depth);
            }
            "circle" | "ellipse" => {
                let c = vec2(number("cx", self.plane.x).unwrap_or(0.0), number("cy", self.plane.y).unwrap_or(0.0));
                let r = match number("r", self.plane.length() / 2f32.sqrt()) {
                    Some(r) => vec2(r, r),
                    None => vec2(number("rx", self.plane.x).unwrap_or(0.0), number("ry", self.plane.y).unwrap_or(0.0)),
                };
                if r.x > 0.0 && r.y > 0.0 {
                    self.shape(vec![Path::ellipse(c - r, c + r)], m, &look, depth);
                }
            }
            "line" => {
                let at = |x: &str, y: &str| vec2(number(x, self.plane.x).unwrap_or(0.0), number(y, self.plane.y).unwrap_or(0.0));
                let points = [at("x1", "y1"), at("x2", "y2")];
                look.fill = None;
                self.shape(vec![Path::polygon(&points, false)], m, &look, depth);
            }
            "polyline" | "polygon" => {
                let v = all_numbers(node.attribute("points").unwrap_or(""));
                let points: Vec<Vec2> = v.chunks_exact(2).map(|p| vec2(p[0], p[1])).collect();
                if points.len() > 1 {
                    self.shape(vec![Path::polygon(&points, tag == "polygon")], m, &look, depth);
                }
            }
            _ => {
                self.lost.insert("some kinds of things were left out");
            }
        }
    }

    /// The layer of shapes to put things on: the one on top, or a new one.
    fn vector(&mut self, depth: u8) -> &mut Vector {
        if !self.rows.last().is_some_and(|r| r.depth == depth && matches!(r.what, What::Shapes(_))) {
            let what = What::Shapes(Vector::default());
            self.rows.push(Row { name: String::new(), what, opacity: 1.0, blend: BlendMode::Normal, hidden: false, depth });
        }
        match self.rows.last_mut().map(|r| &mut r.what) {
            Some(What::Shapes(v)) => v,
            _ => unreachable!("one was put there just now"),
        }
    }

    /// A pattern as a picture that repeats. What its element does not say,
    /// the one it links to does.
    fn pattern(&mut self, name: &str, frame: &impl Fn() -> Option<[f32; 4]>, own: &Affine) -> Option<Pattern> {
        let mut chain = vec![self.ids.get(name).copied()?];
        for _ in 0..8 {
            let next = link(chain[chain.len() - 1]).and_then(|l| self.ids.get(l.trim_start_matches('#')).copied());
            let Some(next) = next.filter(|n| n.tag_name().name() == "pattern") else { break };
            chain.push(next);
        }
        let set = |name: &str| chain.iter().find_map(|n| n.attribute(name));
        let by_box = set("patternUnits") != Some("userSpaceOnUse");
        let inner_by_box = set("patternContentUnits") == Some("objectBoundingBox") && set("viewBox").is_none();
        let around = if by_box || inner_by_box { frame()? } else { [0.0, 0.0, 1.0, 1.0] };
        let back = own.inverse()?;
        let key = (name.to_owned(), around.map(f32::to_bits));
        if let Some(known) = self.swatches.get(&key) {
            return known.clone().map(|p| Pattern { map: if by_box { p.map } else { p.map.then(&back) }, ..p });
        }
        let (corner, size) = (vec2(around[0], around[1]), vec2(around[2] - around[0], around[3] - around[1]));
        let whole = if by_box { vec2(1.0, 1.0) } else { self.plane };
        let far = |name: &str, whole: f32| set(name).and_then(|v| length(v, whole)).unwrap_or(0.0);
        let (mut at, mut cell) = (vec2(far("x", whole.x), far("y", whole.y)), vec2(far("width", whole.x), far("height", whole.y)));
        if by_box {
            (at, cell) = (corner + at * size, cell * size);
        }
        let source = chain.iter().find(|n| n.children().any(|c| c.is_element())).copied()?;
        if !(cell.x > 1e-3 && cell.y > 1e-3) || self.within > 3 {
            return None;
        }
        // A picture alone goes as it is; anything else is drawn finer than
        // it is likely to be shown.
        let picture = source.children().filter(Xml::is_element).all(|c| c.tag_name().name() == "image") && cell.round() == cell;
        let fine = if picture { 1.0 } else { 4.0 };
        let fine = fine * (1024.0 / (cell.x.max(cell.y) * fine)).min(1.0);
        let pixels = (cell * fine).round().max(vec2(1.0, 1.0));
        let scale = Affine::scale(pixels.x / cell.x, pixels.y / cell.y);
        let content = match set("viewBox").map(all_numbers).filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0) {
            Some(v) => fit_box(&v, cell, set("preserveAspectRatio")),
            None if inner_by_box => Affine::scale(size.x, size.y).then(&Affine::translate(corner - at)),
            None => Affine::translate(-at),
        };
        // Read by itself, as an image of one piece of it.
        let to = (pixels.x as i32, pixels.y as i32);
        let (rows, old) = (std::mem::take(&mut self.rows), std::mem::replace(&mut self.size, to));
        let groups = std::mem::take(&mut self.groups);
        self.within += 1;
        let look = self.look(source, &Look::default());
        self.children(source, &content.then(&scale), &look, 1, 0);
        self.within -= 1;
        self.groups = groups;
        self.size = old;
        let piece = made(std::mem::replace(&mut self.rows, rows), to, "", 0);
        let swatch = Swatch::of(&Picture::of(&piece)).ok();
        let turned = set("patternTransform").map_or(Affine::IDENTITY, matrix);
        let map = Affine::scale(cell.x / pixels.x, cell.y / pixels.y).then(&Affine::translate(at)).then(&turned);
        let pattern = swatch.filter(|_| map.inverse().is_some()).map(|s| Pattern::new(Arc::new(s), map));
        self.swatches.insert(key, pattern.clone());
        pattern.map(|p| Pattern { map: if by_box { p.map } else { p.map.then(&back) }, ..p })
    }

    /// How a thing is painted. `frame` is the box round it in its own
    /// coordinates, and `own` takes those to the ones its look is given in.
    fn style(&mut self, look: &Look, own: &Affine, frame: impl Fn() -> Option<[f32; 4]>) -> Option<Style> {
        let mut solid = |ink: &Option<Ink>, a: f32| -> Option<Paint> {
            let a = a * look.opacity;
            let paint = match ink.as_ref()? {
                Ink::Flat(c) => Paint::from(Rgba { a: c.a * a, ..*c }),
                Ink::Pattern(name) => {
                    let mut pattern = self.pattern(name, &frame, own)?;
                    pattern.opacity *= a;
                    Paint::Pattern(pattern)
                }
                Ink::Wash(wash, by_box) => {
                    let mut wash = wash.clone();
                    wash.stops.iter_mut().for_each(|s| s.1[3] *= a);
                    let boxed = |[x0, y0, x1, y1]: [f32; 4]| Affine([x1 - x0, 0.0, 0.0, y1 - y0, x0, y0]);
                    let map = if *by_box { frame().map(boxed) } else { own.inverse() };
                    match map.map(|m| wash.map.then(&m)).filter(|m| m.inverse().is_some()) {
                        Some(map) => Paint::Wash(Wash { map, ..wash }),
                        // A box with no breadth has no room for one.
                        None => Paint::from(wash.mean()),
                    }
                }
            };
            let seen = match &paint {
                Paint::Pattern(pattern) => pattern.opacity > 0.0,
                Paint::Flat(c) => c[3] > 0.0,
                Paint::Wash(wash) => wash.stops.iter().any(|s| s.1[3] > 0.0),
            };
            seen.then_some(paint)
        };
        let (fill, stroke) = (solid(&look.fill, look.fill_opacity), solid(&look.stroke, look.stroke_opacity).filter(|_| look.width > 0.0));
        let width = look.width.max(1e-3);
        let lengths: Vec<f32> = look.dash.iter().map(|v| v / width).collect();
        // Dashes may not add up to nothing.
        let dash = if look.dash.iter().sum::<f32>() > 0.0 { Dash::new(&lengths) } else { Dash::WHOLE };
        let line = Line { dash, shift: if dash.is_whole() { 0.0 } else { look.shift / width }, ends: look.ends, corners: look.corners };
        (fill.is_some() || stroke.is_some()).then(|| Style { fill, stroke, width: look.width, brush: None, line })
    }

    /// Put a thing on the image. `own` takes its coordinates to those its
    /// look is given in, and `m` takes those to the image's.
    fn add(&mut self, kind: Kind, own: &Affine, m: &Affine, look: &Look, depth: u8) {
        let object = Object { id: 0, matrix: Affine::IDENTITY, style: Style::default(), kind, groups: Vec::new() };
        let Some(mut style) = self.style(look, own, || object.frame().map(|f| f.own)) else { return };
        let (kind, m) = (object.kind, &own.then(m));
        if self.shapes >= MOST {
            self.lost.insert("there are more shapes than can be read");
            return;
        }
        self.shapes += 1;
        // Outlines thinner than a hair would not be painted at all.
        style.width = style.width.max(0.06);
        let groups = self.groups.clone();
        let vector = self.vector(depth);
        let id = vector.add(kind, style, *m);
        if let Some(object) = vector.get_mut(id) {
            object.groups = groups;
        }
    }

    fn shape(&mut self, mut paths: Vec<Path>, m: &Affine, look: &Look, depth: u8) {
        if paths.is_empty() || !m.0.iter().all(|v| v.is_finite()) {
            return;
        }
        if paths.len() == 1 {
            return self.add(Kind::Path(paths.remove(0)), &Affine::IDENTITY, m, look, depth);
        }
        if look.even_odd {
            make_holes(&mut paths);
        }
        self.add(Kind::Joined(paths), &Affine::IDENTITY, m, look, depth);
    }

    /// Gather what a text says, each stretch that says where it goes as a
    /// run of its own, in pieces of one look.
    fn runs(&mut self, node: Xml<'a, 'i>, look: &Look, at: &mut Vec2, runs: &mut Vec<Run>) {
        let first = |name: &str| node.attribute(name).and_then(|v| all_numbers(v).first().copied());
        let moved = vec2(first("dx").unwrap_or(0.0), length(node.attribute("dy").unwrap_or("0"), 0.0).unwrap_or(0.0));
        let (x, y) = (first("x"), first("y"));
        if runs.is_empty() || x.is_some() || y.is_some() || moved != Vec2::ZERO {
            *at = vec2(x.unwrap_or(at.x), y.unwrap_or(at.y)) + moved;
            runs.push(Run { at: *at, pieces: Vec::new() });
        }
        for child in node.children() {
            if child.is_element() {
                let look = self.look(child, look);
                self.runs(child, &look, at, runs);
            } else if child.is_text()
                && let Some(run) = runs.last_mut()
            {
                run.pieces.push((look.clone(), child.text().unwrap_or("").to_owned()));
            }
        }
    }

    /// The font on this computer that a look asks for.
    fn font(&mut self, look: &Look) -> (String, String) {
        let face = match (look.bold, look.sloped) {
            (true, true) => "Bold Italic",
            (true, false) => "Bold",
            (false, true) => "Italic",
            (false, false) => "Regular",
        };
        let (family, face) = with_fonts(|fonts| {
            let known = fonts.families().iter().find(|f| f.eq_ignore_ascii_case(&look.family)).cloned();
            let family = known.unwrap_or_else(|| BUILT_IN[0].to_owned());
            let face = fonts.nearest_face(&family, face);
            (family, face)
        });
        if !family.eq_ignore_ascii_case(&look.family) {
            self.lost.insert("a font is not on this computer, and another stands in for it");
        }
        (family, face)
    }

    fn text(&mut self, node: Xml<'a, 'i>, m: &Affine, look: &Look, depth: u8) {
        let (mut runs, mut at) = (Vec::new(), Vec2::ZERO);
        self.runs(node, look, &mut at, &mut runs);
        for Run { at, mut pieces } in runs {
            // Blanks and line breaks count as one blank, and as none at the ends.
            let mut blank = true;
            for (_, text) in &mut pieces {
                let mut kept = String::with_capacity(text.len());
                for c in text.chars() {
                    let is_blank = c.is_ascii_whitespace();
                    if !(is_blank && blank) {
                        kept.push(if is_blank { ' ' } else { c });
                    }
                    blank = is_blank;
                }
                *text = kept;
            }
            pieces.retain(|(_, text)| !text.is_empty());
            if let Some((_, text)) = pieces.last_mut()
                && text.ends_with(' ')
            {
                text.pop();
            }
            let Some((look, _)) = pieces.first().cloned() else { continue };
            // Letters have a least and a largest size: the matrix does the rest.
            let size = look.size.clamp(*SIZES.start(), *SIZES.end());
            let k = look.size / size;
            let (family, face) = self.font(&look);
            let Look { underline, strike, align, .. } = look;
            let spacing = look.spacing / k;
            let vertical = look.down;
            let options = TextOptions { family, face, size, align, spacing, underline, strike, vertical, ..TextOptions::default() };
            let (base, whole) = (options.look(), look.clone());
            let mut words = Words::default();
            for (look, text) in pieces {
                let (family, face) = self.font(&look);
                // Parts of a text have one colour each, where it is not the whole's.
                let same = look.fill == whole.fill && look.fill_opacity * look.opacity == whole.fill_opacity * whole.opacity;
                let color = self.style(&look, &Affine::IDENTITY, || None).filter(|_| !same).and_then(|s| Some(numbers(s.fill?.colour())));
                let Look { underline, strike, .. } = look;
                let own = letters::Look {
                    family,
                    face,
                    axes: Vec::new(),
                    size: look.size / k,
                    spacing: look.spacing / k,
                    underline,
                    strike,
                    color,
                };
                let from = words.text.len();
                words.text.push_str(&text);
                words.looks.push(letters::Stretch { from, to: words.text.len(), look: own });
            }
            words.tidy(&base);
            if words.text.is_empty() {
                continue;
            }
            let own = Affine::scale(k, k).then(&Affine::translate(at));
            self.add(Kind::Text(TextObject::new(words, options)), &own, m, &look, depth);
        }
    }

    fn image(&mut self, node: Xml<'a, 'i>, m: &Affine, look: &Look, depth: u8) {
        let data = link(node).filter(|l| l.starts_with("data:")).and_then(|l| l.split_once(";base64,"));
        let Some((picture, w, h)) = data.and_then(|(_, d)| base64::decode(d)).and_then(|bytes| (self.decode)(&bytes)) else {
            self.lost.insert("pictures that are files of their own were left out");
            return;
        };
        let number = |name: &str, whole: f32| node.attribute(name).and_then(|v| length(v, whole));
        let size = vec2(number("width", self.plane.x).unwrap_or(w as f32), number("height", self.plane.y).unwrap_or(h as f32));
        let at = vec2(number("x", self.plane.x).unwrap_or(0.0), number("y", self.plane.y).unwrap_or(0.0));
        let fit = fit_box(&[0.0, 0.0, w as f32, h as f32], size, node.attribute("preserveAspectRatio"));
        let m = fit.then(&Affine::translate(at)).then(m);
        let pixels = placed(&picture, w, h, &m, self.size, look.opacity);
        self.rows.push(Row {
            name: node.attribute("id").unwrap_or("Picture").to_owned(),
            what: What::Paint(pixels),
            opacity: 1.0,
            blend: BlendMode::Normal,
            hidden: false,
            depth,
        });
    }
}

fn rounded(at: Vec2, size: Vec2, r: Vec2) -> Path {
    let mut pen = Pen::default();
    let end = at + size;
    let corners = [
        (vec2(end.x - r.x, at.y), vec2(end.x, at.y + r.y)),
        (vec2(end.x, end.y - r.y), vec2(end.x - r.x, end.y)),
        (vec2(at.x + r.x, end.y), vec2(at.x, end.y - r.y)),
        (vec2(at.x, at.y + r.y), vec2(at.x + r.x, at.y)),
    ];
    pen.start(vec2(at.x + r.x, at.y));
    for (from, to) in corners {
        pen.line(from);
        pen.arc(from, r, 0.0, false, true, to);
    }
    pen.finish(true);
    pen.done.pop().unwrap_or_default()
}

/// A picture as it lies under a matrix on an image of this size.
fn placed(picture: &TileLayer, w: i32, h: i32, m: &Affine, size: (i32, i32), opacity: f32) -> TileLayer {
    let mut out = TileLayer::new(size.0, size.1);
    let Some(back) = m.inverse() else { return out };
    let corners = [vec2(0.0, 0.0), vec2(w as f32, 0.0), vec2(0.0, h as f32), vec2(w as f32, h as f32)].map(|c| m.apply(c));
    let (min, max) = corners.iter().fold((corners[0], corners[0]), |(a, b), c| (a.min(*c), b.max(*c)));
    let rect = IRect::covering(min.x, min.y, max.x, max.y).intersect(IRect::from_size(size.0, size.1));
    let get = |x: i32, y: i32| if x < 0 || y < 0 || x >= w || y >= h { [0.0; 4] } else { px_to_f(picture.get(x, y)) };
    // Looked at in several places per pixel where it is made smaller.
    let n = (1.0 / m.stretch().max(1e-3)).ceil().clamp(1.0, 8.0) as i32;
    let plain = (m.0[0] - 1.0).abs() < 1e-4 && (m.0[3] - 1.0).abs() < 1e-4 && m.0[1].abs() < 1e-4 && m.0[2].abs() < 1e-4;
    for y in rect.y0..rect.y1 {
        for x in rect.x0..rect.x1 {
            let mut sum: Pf = [0.0; 4];
            for (i, j) in (0..n).flat_map(|j| (0..n).map(move |i| (i, j))) {
                let part = |p: i32, i: i32| p as f32 + (i as f32 + 0.5) / n as f32;
                let p = back.apply(vec2(part(x, i), part(y, j))) - vec2(0.5, 0.5);
                let p = if plain { p.round() } else { p };
                let (fx, fy) = (p.x.floor(), p.y.floor());
                let (tx, ty) = (p.x - fx, p.y - fy);
                let (px, py) = (fx as i32, fy as i32);
                for (c, part) in
                    [((0, 0), (1.0 - tx) * (1.0 - ty)), ((1, 0), tx * (1.0 - ty)), ((0, 1), (1.0 - tx) * ty), ((1, 1), tx * ty)]
                {
                    if part > 0.0 {
                        let v = get(px + c.0, py + c.1);
                        sum.iter_mut().zip(v).for_each(|(s, v)| *s += v * part);
                    }
                }
            }
            let p = f_to_px(sum.map(|v| v * opacity / (n * n) as f32));
            if p != PX_ZERO {
                out.put(x, y, p);
            }
        }
    }
    out
}

// ------------------------------------------------------------------ write

pub fn escaped(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .map(|c| match c {
            '&' => "&amp;".to_owned(),
            '<' => "&lt;".to_owned(),
            '>' => "&gt;".to_owned(),
            '"' => "&quot;".to_owned(),
            c => c.to_string(),
        })
        .collect()
}

/// A number with no more digits than it takes.
fn short(v: f32) -> String {
    let s = format!("{:.3}", if v.is_finite() { v } else { 0.0 });
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".to_owned() } else { s.to_owned() }
}

fn path_data(path: &Path) -> String {
    let p = |v: Vec2| format!("{} {}", short(v.x), short(v.y));
    let Some(first) = path.nodes.first() else { return String::new() };
    let mut out = format!("M{}", p(first.pos()));
    for i in 0..path.segments() {
        let [a, b, c, d] = path.curve(i);
        let straight = a == b && c == d;
        let back = path.closed && i + 1 == path.segments();
        match straight {
            true if back => {}
            true => _ = write!(out, "L{}", p(d)),
            false => _ = write!(out, "C{} {} {}", p(b), p(c), p(d)),
        }
    }
    if path.closed {
        out.push('Z');
    }
    out
}

/// How a round gradient is measured.
#[derive(Clone, Copy, PartialEq)]
enum Measure {
    /// As the shape is.
    Shape,
    /// By the box round the shape, if that is known and not flat. Krita gets
    /// the others wrong if they are mapped as well.
    Box(Option<[f32; 4]>),
}

/// A gradient as an element of its own, for paint to name.
fn gradient_element(wash: &Wash, id: &str, measure: Measure) -> String {
    let mut stops = wash.stops();
    if wash.mix == Mix::Perceptual {
        // Drawings mix plainly: with enough colours on the way it comes to
        // the same.
        let ramp = Ramp::from_stops(&stops, wash.mix, &ColorSpace::srgb());
        const BETWEEN: usize = 8;
        let between = |p: &[Stop]| {
            let (a, b) = (p[0], p[1]);
            let at = move |k: usize| a.at + (b.at - a.at) * k as f32 / BETWEEN as f32;
            let none = if a.colour == b.colour || b.at - a.at < 1e-3 { 0 } else { BETWEEN };
            (1..none).map(at).collect::<Vec<f32>>()
        };
        let more: Vec<f32> = stops.windows(2).flat_map(between).collect();
        stops.extend(more.into_iter().map(|at| Stop { at, colour: Rgba::from_premul(ramp.at(at)) }));
        stops.sort_by(|a, b| a.at.total_cmp(&b.at));
    }
    let round = wash.shape == gradient::Shape::Radial;
    let mut x1 = 0.0;
    if wash.shape == gradient::Shape::Reflected {
        // The same again behind the start, which is then in the middle.
        x1 = -1.0;
        let behind: Vec<Stop> = stops.iter().rev().map(|s| Stop { at: 0.5 - s.at * 0.5, ..*s }).collect();
        stops.iter_mut().for_each(|s| s.at = 0.5 + s.at * 0.5);
        stops.splice(0..0, behind);
    }
    let (tag, places) = match round {
        // Krita takes the focus to be elsewhere if it is not said.
        true => ("radialGradient", "cx=\"0\" cy=\"0\" fx=\"0\" fy=\"0\" r=\"1\"".to_owned()),
        false => ("linearGradient", format!("x1=\"{x1}\" y1=\"0\" x2=\"1\" y2=\"0\"")),
    };
    let spread = match wash.repeat {
        Repeat::Once => "",
        Repeat::Again => " spreadMethod=\"repeat\"",
        Repeat::BackAndForth => " spreadMethod=\"reflect\"",
    };
    let map = match measure {
        Measure::Box(Some([x0, y0, x1, y1])) if round => Affine([x1 - x0, 0.0, 0.0, y1 - y0, x0, y0])
            .inverse()
            .map(|back| ("objectBoundingBox", wash.map.then(&back).0.map(|v| v.to_string()))),
        _ => None,
    };
    let (units, map) = map.unwrap_or_else(|| {
        let [a, b, c, d, e, f] = wash.map.0;
        ("userSpaceOnUse", [a.to_string(), b.to_string(), c.to_string(), d.to_string(), short(e), short(f)])
    });
    let map = map.join(" ");
    let mut out = format!("<defs><{tag} id=\"{id}\" gradientUnits=\"{units}\" {places}{spread} gradientTransform=\"matrix({map})\">");
    for Stop { at, colour } in stops {
        let solid = if colour.a < 0.9995 { format!(" stop-opacity=\"{}\"", short(colour.a)) } else { String::new() };
        _ = write!(out, "<stop offset=\"{}\" stop-color=\"{}\"{solid}/>", short(at), colour_name(colour));
    }
    _ = writeln!(out, "</{tag}></defs>");
    out
}

/// A repeating picture as an element of its own.
fn pattern_element(pattern: &Pattern, id: &str) -> String {
    let (w, h) = (pattern.picture.w, pattern.picture.h);
    let [a, b, c, d, e, f] = pattern.map.0;
    let data = base64::encode(pattern.picture.png());
    format!(
        "<defs><pattern id=\"{id}\" patternUnits=\"userSpaceOnUse\" width=\"{w}\" height=\"{h}\" \
         patternTransform=\"matrix({a} {b} {c} {d} {} {})\"><image width=\"{w}\" height=\"{h}\" \
         xlink:href=\"data:image/png;base64,{data}\"/></pattern></defs>\n",
        short(e),
        short(f)
    )
}

fn colour_name(c: Rgba) -> String {
    let [r, g, b] = [c.r, c.g, c.b].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// How a shape is painted, as attributes. Its gradients go into `out`.
fn paint_attributes(style: &Style, measure: Measure, out: &mut String, lost: &mut BTreeSet<&'static str>) -> String {
    let mut one = |name: &str, paint: Option<&Paint>| {
        if let Some(Paint::Wash(wash)) = paint {
            if wash.shape == gradient::Shape::Reflected && wash.repeat == Repeat::Again {
                lost.insert("a mirrored gradient that repeats runs back and forth instead");
            }
            // Krita lays those of outlines elsewhere.
            if matches!(measure, Measure::Box(known) if name == "stroke" || (known.is_none() && wash.shape == gradient::Shape::Radial)) {
                lost.insert("gradients of outlines and letters");
            }
            if wash.shape != gradient::Shape::Conical {
                // No two begin at the same place in the file.
                let id = format!("paint{}", out.len());
                out.push_str(&gradient_element(wash, &id, measure));
                return format!(" {name}=\"url(#{id})\"");
            }
            lost.insert("gradients that go round a point are one colour each, for drawings have none");
        }
        if let Some(Paint::Pattern(pattern)) = paint {
            let id = format!("paint{}", out.len());
            out.push_str(&pattern_element(pattern, &id));
            let solid = if pattern.opacity < 0.9995 { format!(" {name}-opacity=\"{}\"", short(pattern.opacity)) } else { String::new() };
            return format!(" {name}=\"url(#{id})\"{solid}");
        }
        let Some(c) = paint.map(Paint::colour) else { return format!(" {name}=\"none\"") };
        let solid = if c.a < 0.9995 { format!(" {name}-opacity=\"{}\"", short(c.a)) } else { String::new() };
        format!(" {name}=\"{}\"{solid}", colour_name(c))
    };
    let mut said = one("fill", style.fill.as_ref());
    if style.stroke().is_some() {
        said += &one("stroke", style.stroke());
        let ends = match style.line.ends {
            Ends::Round => "round",
            Ends::Flat => "butt",
            Ends::Square => "square",
        };
        let corners = match style.line.corners {
            Corners::Round => "round",
            Corners::Sharp => "miter",
            Corners::Cut => "bevel",
        };
        _ = write!(said, " stroke-width=\"{}\" stroke-linecap=\"{ends}\" stroke-linejoin=\"{corners}\"", short(style.width));
        if !style.line.dash.is_whole() {
            let lengths: Vec<String> = style.line.dash.lengths().iter().map(|v| short(v * style.width)).collect();
            _ = write!(said, " stroke-dasharray=\"{}\"", lengths.join(" "));
            if style.line.shift != 0.0 {
                _ = write!(said, " stroke-dashoffset=\"{}\"", short(style.line.shift * style.width));
            }
        }
        if style.brush.is_some() {
            lost.insert("outlines drawn with a brush went as plain ones");
        }
    }
    said
}

fn shapes(vector: &Vector, boxes: bool, out: &mut String, lost: &mut BTreeSet<&'static str>) {
    let mut open: Vec<u64> = Vec::new();
    for object in &vector.objects {
        let same = open.iter().zip(&object.groups).take_while(|(a, b)| a == b).count();
        out.push_str(&"</g>\n".repeat(open.len() - same));
        open.truncate(same);
        for group in &object.groups[same..] {
            out.push_str("<g>\n");
            open.push(*group);
        }
        let (mut d, mut m, mut label) = (String::new(), object.matrix, String::new());
        let parts = if boxes { Measure::Box(None) } else { Measure::Shape };
        let flat = |b: &[f32; 4]| b[2] - b[0] < 0.01 || b[3] - b[1] < 0.01;
        let whole = match parts {
            Measure::Box(_) if object.text().is_none() => Measure::Box(object.frame().map(|f| f.own).filter(|b| !flat(b))),
            _ => parts,
        };
        // Letters with colours of their own, each colour by itself.
        let mut coloured = Vec::new();
        match &object.kind {
            Kind::Path(path) => d = path_data(path),
            Kind::Joined(paths) => paths.iter().for_each(|p| d += &path_data(p)),
            Kind::Text(text) => {
                lost.insert("text went as outlines");
                label = format!(" aria-label=\"{}\"", escaped(&text.words.text));
                let (parts, matrix) = vector.parts(object, 0.02);
                let drawn = |lines: &[(Vec<Vec2>, bool)]| {
                    lines.iter().map(|(line, closed)| path_data(&Path::polygon(line, *closed))).collect::<String>()
                };
                coloured = parts.into_iter().map(|(own, lines)| (own, drawn(&lines))).filter(|p| !p.1.is_empty()).collect();
                d = coloured.iter().filter(|p| !matches!(p.0, Some(Paint::Pattern(_)))).map(|p| p.1.as_str()).collect();
                m = matrix;
            }
        }
        if let Some((balloon, lines)) = object.text().and_then(TextObject::balloon) {
            let d: String = lines.iter().map(|(line, _)| path_data(&Path::polygon(line, true))).collect();
            let [a, b, c, e, x, y] = object.matrix.0;
            let paint = paint_attributes(&balloon.style(), parts, out, lost);
            _ = writeln!(out, "<path{paint} d=\"{d}\" transform=\"matrix({a} {b} {c} {e} {} {})\"/>", short(x), short(y));
        }
        if d.is_empty() && coloured.is_empty() {
            continue;
        }
        let m = if m == Affine::IDENTITY {
            String::new()
        } else {
            // Turns and scales need more digits than places do.
            let [a, b, c, e, x, y] = m.0;
            format!(" transform=\"matrix({a} {b} {c} {e} {} {})\"", short(x), short(y))
        };
        let pictures = coloured.iter().any(|p| matches!(p.0, Some(Paint::Pattern(_))));
        if (object.style.fill.is_none() && !pictures) || coloured.iter().all(|p| p.0.is_none()) {
            let paint = paint_attributes(&object.style, whole, out, lost);
            _ = writeln!(out, "<path{label}{paint} d=\"{d}\"{m}/>");
            continue;
        }
        _ = writeln!(out, "<g{label}{m}>");
        for (own, d) in &coloured {
            let style = Style { fill: own.clone().or_else(|| object.style.fill.clone()), stroke: None, ..object.style.clone() };
            if object.style.fill.is_none() && !matches!(own, Some(Paint::Pattern(_))) {
                continue;
            }
            let paint = paint_attributes(&style, parts, out, lost);
            _ = writeln!(out, "<path{paint} d=\"{d}\"/>");
        }
        // The outlines go over all of them.
        if object.style.stroke().is_some() && !d.is_empty() {
            let paint = paint_attributes(&Style { fill: None, ..object.style.clone() }, parts, out, lost);
            _ = writeln!(out, "<path{paint} d=\"{d}\"/>");
        }
        out.push_str("</g>\n");
    }
    out.push_str(&"</g>\n".repeat(open.len()));
}

/// Shapes alone as a drawing, for the clipboard.
pub fn write_shapes(vector: &Vector, w: i32, h: i32) -> String {
    let mut out = format!("<svg xmlns=\"{SVG}\" xmlns:xlink=\"{XLINK}\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\">\n");
    shapes(vector, false, &mut out, &mut BTreeSet::new());
    out += "</svg>\n";
    out
}

/// The shapes of a layer as Krita has them, if it has all of them, and
/// whether they are letters no more.
pub fn write_for_krita(vector: &Vector, w: i32, h: i32, ppi: f32) -> Option<(String, bool)> {
    let (mut inside, mut lost) = (String::new(), BTreeSet::new());
    shapes(vector, true, &mut inside, &mut lost);
    let letters = lost.remove("text went as outlines");
    if !lost.is_empty() || inside.contains("<pattern") {
        return None;
    }
    let [wide, high] = [w, h].map(|v| v as f32 * 72.0 / ppi);
    let head = format!("<svg xmlns=\"{SVG}\" xmlns:xlink=\"{XLINK}\" width=\"{wide}pt\" height=\"{high}pt\" viewBox=\"0 0 {w} {h}\">");
    Some((format!("<?xml version=\"1.0\" standalone=\"no\"?>\n{head}\n{inside}</svg>\n"), letters))
}

/// The image as a drawing, and what there is to say about what it has not.
/// `encode` makes a picture file of part of a layer.
pub fn write(doc: &Document, encode: Encode) -> Result<(String, Option<String>), String> {
    let (st, had_filters) = &doc.state.without_live();
    let (w, h) = (st.width, st.height);
    let mut lost = BTreeSet::new();
    if *had_filters {
        lost.insert("filters on layers went as part of their paint");
    }
    let convert = st.space.to_srgb();
    let picture = |pixels: &TileLayer, rect: IRect| -> Result<String, String> {
        let converted = convert.as_ref().map(|c| c.layer(pixels));
        let data = base64::encode(&encode(converted.as_ref().unwrap_or(pixels), rect)?);
        let (x, y, w, h) = (rect.x0, rect.y0, rect.width(), rect.height());
        Ok(format!("<image x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" xlink:href=\"data:image/png;base64,{data}\"/>\n"))
    };
    // As large as it is on paper, if that has been said.
    let [wide, high] = [w, h].map(|v| st.ppi.map_or(v.to_string(), |ppi| format!("{:.4}mm", f64::from(v) * 25.4 / f64::from(ppi))));
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg xmlns=\"{SVG}\" xmlns:xlink=\"{XLINK}\" xmlns:inkscape=\"{INKSCAPE}\" \
         width=\"{wide}\" height=\"{high}\" viewBox=\"0 0 {w} {h}\">\n"
    );
    // A group's own row comes after what is in it; its tag comes before.
    let mut open: Vec<usize> = Vec::new();
    for i in 0..st.layers.len() {
        if st.layers[i].style_on().is_some() {
            lost.insert("layer effects were left out");
        }
        let depth = open.len();
        if (st.layers[i].depth as usize) + st.layers[i].group.is_some() as usize > depth {
            // The groups that begin with this row, outermost first.
            let mut starting: Vec<usize> =
                (i..st.layers.len()).filter(|&g| st.layers[g].group.is_some() && st.unit_start(g) == i).collect();
            starting.reverse();
            for g in starting {
                let group = st.layers[g].group.unwrap_or_default();
                tag(&mut out, st, g, if group.isolate { ";isolation:isolate" } else { "" }, &mut lost, 1.0, true)?;
                open.push(g);
            }
        }
        let layer = &st.layers[i];
        if layer.group.is_some() {
            out += "</g>\n";
            open.pop();
            continue;
        }
        if layer.adjust.is_some() {
            lost.insert("adjustment layers were left out");
            continue;
        }
        // One clipped to another is cut to its outline here and now.
        let base = st.clip_base(i);
        let base = base.filter(|b| {
            let plain = st.layers[*b].group.is_none();
            if !plain {
                lost.insert("clipping to a group was left out");
            }
            plain
        });
        if let Some(base) = base.map(|b| &st.layers[b]) {
            let mut pixels = layer.pixels.clone();
            let mask = base.mask.as_ref().filter(|m| m.on);
            pixels.for_each_tile_mut(layer.pixels.content_bounds(), |t, r| {
                for y in r.y0..r.y1 {
                    for x in r.x0..r.x1 {
                        let p = &mut t[crate::tiles::tile_index(x, y)];
                        let a = base.pixels.get(x, y)[3] as f32 / 65535.0 * mask.map_or(1.0, |m| mask_cover(m.pixels.get(x, y)));
                        *p = p.map(|v| (v as f32 * a + 0.5) as u16);
                    }
                }
            });
            if layer.vector.is_some() {
                lost.insert("clipped shapes went as paint");
            }
            tag(&mut out, st, i, "", &mut lost, base.opacity, base.visible)?;
            let rect = pixels.content_bounds();
            if !rect.is_empty() {
                out += &picture(&pixels, rect)?;
            }
        } else {
            tag(&mut out, st, i, "", &mut lost, 1.0, true)?;
            if let Some(vector) = &layer.vector {
                shapes(vector, false, &mut out, &mut lost);
            } else {
                let rect = layer.pixels.content_bounds();
                if !rect.is_empty() {
                    out += &picture(&layer.pixels, rect)?;
                }
            }
        }
        out += "</g>\n";
    }
    out += "</svg>\n";

    /// The start of a layer's group, and its mask before it.
    fn tag(
        out: &mut String,
        st: &crate::document::DocState,
        i: usize,
        more: &str,
        lost: &mut BTreeSet<&'static str>,
        opacity: f32,
        shown: bool,
    ) -> Result<(), String> {
        let layer = &st.layers[i];
        let mut style = format!("opacity:{}", short(layer.opacity * opacity));
        if !layer.visible || !shown {
            style += ";display:none";
        }
        match BLENDS.iter().find(|(_, m)| *m == layer.blend) {
            Some((_, BlendMode::Normal)) => {}
            Some((name, _)) => _ = write!(style, ";mix-blend-mode:{name}"),
            None => _ = lost.insert("a layer is blended in a way that drawings have not, and is normal there"),
        }
        let mut mask = String::new();
        if let Some(LayerMask { pixels, on: true }) = &layer.mask {
            mask = format!(" mask=\"url(#mask{i})\"");
            _ = write!(out, "{}", mask_picture(pixels, i, st.width, st.height)?);
        }
        let group = if layer.group.is_some() { " data-specks=\"group\"" } else { "" };
        _ = writeln!(
            out,
            "<g inkscape:groupmode=\"layer\" inkscape:label=\"{}\"{group} style=\"{style}{more}\"{mask}>",
            escaped(&layer.name)
        );
        Ok(())
    }
    Ok((out, (!lost.is_empty()).then(|| lost.into_iter().collect::<Vec<_>>().join("; "))))
}

/// A mask as a grey picture over the whole image: white shows.
fn mask_picture(pixels: &TileLayer, i: usize, w: i32, h: i32) -> Result<String, String> {
    let grey: Vec<u8> =
        (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| (mask_cover(pixels.get(x, y)) * 255.0 + 0.5) as u8).collect();
    let mut png = std::io::Cursor::new(Vec::new());
    image::write_buffer_with_format(&mut png, &grey, w as u32, h as u32, image::ExtendedColorType::L8, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    let data = base64::encode(&png.into_inner());
    Ok(format!(
        "<mask id=\"mask{i}\" maskUnits=\"userSpaceOnUse\" x=\"0\" y=\"0\" width=\"{w}\" height=\"{h}\">\
         <image width=\"{w}\" height=\"{h}\" xlink:href=\"data:image/png;base64,{data}\"/></mask>\n"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composite::flatten_to_layer;
    use crate::tiles::px_to_rgba8;

    fn open(text: &str) -> (Document, Option<String>) {
        read(text, "t", 1, &crate::io::decode_picture).unwrap()
    }

    fn at(d: &Document, x: i32, y: i32) -> [u8; 4] {
        px_to_rgba8(flatten_to_layer(d.source()).get(x, y))
    }

    const RED: [u8; 4] = [255, 0, 0, 255];

    #[test]
    fn numbers_run_together_as_paths_have_them() {
        assert_eq!(all_numbers("1-2.5.5,3e1 +4"), [1.0, -2.5, 0.5, 30.0, 4.0]);
        assert_eq!(length("25.4mm", 0.0), Some(96.0));
        assert_eq!(matrix("translate(10) scale(2)").apply(vec2(1.0, 1.0)), vec2(12.0, 2.0));
        let turned = matrix("rotate(90, 5, 5)").apply(vec2(10.0, 5.0));
        assert!((turned - vec2(5.0, 10.0)).length() < 1e-4);
        for (s, c) in [("#f00", RED), ("rgb(100%, 0, 0)", RED), ("hsl(0 100% 50%)", RED), ("Red", RED), ("#ff000080", [255, 0, 0, 128])] {
            assert_eq!(px_to_rgba8(colour(s).unwrap().to_px()), c, "{s}");
        }
    }

    #[test]
    fn an_arc_is_round() {
        // Flags and numbers with nothing between them, as some programs write.
        let p = &paths("M10 50a40 40 0 1180 0a40 40 0 11-80 0z")[0];
        assert!(p.closed && p.nodes.len() == 4);
        for q in p.flatten(0.01) {
            assert!(((q - vec2(50.0, 50.0)).length() - 40.0).abs() < 0.05, "{q:?}");
        }
        assert!(p.nodes.iter().all(|n| n.smooth));
        // Curves that carry on, and a mistake that ends the path.
        let p = &paths("M0 0Q10 0 10 10T20 20 L 30 x 5 5")[0];
        assert_eq!(p.nodes.len(), 3);
        assert!(p.nodes[1].smooth);
    }

    #[test]
    fn shapes_styles_and_holes() {
        let (d, note) = open(
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="200" height="100" viewBox="0 0 100 50">
            <style>.a { fill: #f00 } rect.b, #c { fill: blue; stroke: none }</style>
            <rect class="a" width="10" height="10"/>
            <g fill="lime" transform="translate(20 0)"><rect width="10" height="10"/><rect id="c" x="10" width="10" height="10"/></g>
            <path fill-rule="evenodd" class="a" d="M50 0H70V20H50Z M55 5H65V15H55Z"/>
            <defs><circle id="dot" r="5"/></defs>
            <use xlink:href="#dot" x="80" y="10" style="fill:red;opacity:.5"/>
            <text x="5" y="40" font-size="12">Hello
                <tspan fill="red" font-size="1.5em" text-decoration="underline">there<tspan fill="blue">!</tspan></tspan></text>
            </svg>"##,
        );
        assert_eq!(note, None);
        assert_eq!((d.width(), d.height(), d.state.layers.len()), (200, 100, 1));
        assert_eq!((at(&d, 10, 10), at(&d, 50, 10), at(&d, 70, 10)), (RED, [0, 255, 0, 255], [0, 0, 255, 255]));
        assert_eq!((at(&d, 105, 20), at(&d, 120, 20)), (RED, [0; 4]));
        assert_eq!(at(&d, 160, 20), [255, 0, 0, 128]);
        let v = d.state.layers[0].vector.as_ref().unwrap();
        assert_eq!(v.objects.last().unwrap().text().unwrap().words.text, "Hello there!");
        // Parts that look different keep their look.
        let text = v.objects.last().unwrap().text().unwrap();
        let seen = |s: &letters::Stretch| (&text.words.text[s.from..s.to], s.look.size, s.look.underline, s.look.color);
        let looks: Vec<_> = text.words.looks.iter().map(seen).collect();
        assert_eq!(looks, [("there", 18.0, true, Some([1.0, 0.0, 0.0, 1.0])), ("!", 18.0, true, Some([0.0, 0.0, 1.0, 1.0]))]);
    }

    #[test]
    fn text_that_runs_down() {
        let (d, _) = open(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="200">
            <text x="50" y="20" font-size="20" style="writing-mode: vertical-rl">downwards</text></svg>"##,
        );
        assert!(d.state.layers[0].vector.as_ref().unwrap().objects[0].text().unwrap().options.vertical);
        // It begins at the place and has its middle over it.
        let b = d.state.layers[0].pixels.content_bounds();
        assert!((19..23).contains(&b.y0) && b.height() > 70 && b.width() <= 24, "{b:?}");
        assert!((b.x0 + b.x1 - 100).abs() <= 8, "{b:?}");
    }

    #[test]
    fn a_balloon_goes_out_as_a_path_under_its_text() {
        let mut v = Vector::default();
        let options = TextOptions { size: 20.0, balloon: Some(Box::default()), ..Default::default() };
        let ink = Style::new(Some(Rgba::from_u8(200, 0, 0)), None, 0.0);
        v.add(Kind::Text(TextObject::new("Oh", options)), ink, Affine::translate(vec2(40.0, 50.0)));
        let (d, _) = open(&write_shapes(&v, 100, 80));
        let back = &d.state.layers[0].vector.as_ref().unwrap().objects;
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].style.fill, Some(Rgba::WHITE.into()));
        let (mine, theirs) = (v.render(100, 80, &ColorSpace::srgb()), &d.state.layers[0].pixels);
        let far = (0..8000).map(|i| mine.get(i % 100, i / 100)[3].abs_diff(theirs.get(i % 100, i / 100)[3])).max();
        assert!(far < Some(2500), "{far:?}");
    }

    #[test]
    fn what_goes_out_comes_back() {
        let mut d = Document::new(1, "t", 80, 60, Some(Rgba::WHITE));
        d.target_mut().fill_rect(IRect::new(4, 4, 30, 30), Rgba::from_u8(200, 30, 90).to_px());
        d.add_vector_layer();
        let id = d.active_layer().id;
        let style = Style::new(Some(Rgba::from_u8(20, 120, 220)), Some(Rgba::BLACK), 3.0);
        d.edit_vector(id, "s", |v| {
            v.add(Kind::Path(Path::ellipse(vec2(10.0, 10.0), vec2(50.0, 40.0))), style.clone(), Affine::rotate(0.2));
            v.add(
                Kind::Joined(vec![Path::rect(vec2(50.0, 30.0), vec2(75.0, 55.0)), {
                    let mut hole = Path::rect(vec2(55.0, 35.0), vec2(70.0, 50.0));
                    hole.reverse();
                    hole
                }]),
                style.clone(),
                Affine::IDENTITY,
            );
            v.add(
                Kind::Text(TextObject::new("a & b", TextOptions { size: 20.0, ..Default::default() })),
                style,
                Affine::translate(vec2(5.0, 50.0)),
            );
        });
        d.active_layer_mut().name = "Shapes <&>".to_owned();
        d.active_layer_mut().opacity = 0.5;
        d.group_layer();
        d.active_layer_mut().blend = BlendMode::Multiply;
        let (text, note) = write(&d, &crate::io::encode_picture).unwrap();
        assert!(note.unwrap().contains("outlines"));
        let (back, _) = open(&text);
        let rows = |d: &Document| {
            d.state.layers.iter().map(|l| (l.name.clone(), l.depth, l.group.is_some(), l.vector.is_some(), l.blend)).collect::<Vec<_>>()
        };
        assert_eq!(rows(&d), rows(&back));
        for (x, y) in (0..60).flat_map(|y| (0..80).map(move |x| (x, y))) {
            assert!(
                at(&d, x, y).iter().zip(at(&back, x, y)).all(|(a, b)| a.abs_diff(b) <= 8),
                "{x}, {y}: {:?} {:?}",
                at(&d, x, y),
                at(&back, x, y)
            );
        }
    }

    #[test]
    fn gradients_come_and_go() {
        let text = format!(
            "<svg xmlns='{SVG}' xmlns:xlink='{XLINK}' width='100' height='100'>\
             <linearGradient id='c'><stop stop-color='red'/><stop offset='100%' stop-color='blue' stop-opacity='.5'/></linearGradient>\
             <linearGradient id='a' xlink:href='#c'/>\
             <radialGradient id='b' href='#c' gradientUnits='userSpaceOnUse' cx='75' cy='50' r='20' gradientTransform='matrix(1 0 0 2 0 -50)'/>\
             <linearGradient id='one'><stop stop-color='lime'/></linearGradient>\
             <rect fill='url(#a)' width='40' height='50'/>\
             <rect fill='url(#b)' x='50' width='50' height='100'/>\
             <rect fill='url(#one)' y='60' width='40' height='40' opacity='.5'/>\
             </svg>"
        );
        let (d, note) = open(&text);
        assert_eq!(note, None);
        let near = |p: [u8; 4], q: [u8; 4]| assert!(p.iter().zip(q).all(|(a, b)| a.abs_diff(b) <= 5), "{p:?} {q:?}");
        // Across the box from side to side, and the same all the way down.
        near(at(&d, 0, 5), [252, 0, 3, 253]);
        near(at(&d, 20, 45), [126, 0, 129, 191]);
        near(at(&d, 39, 30), [3, 0, 252, 129]);
        // Round one middle, twice as far down as across.
        near(at(&d, 75, 50), [251, 0, 4, 252]);
        near(at(&d, 85, 50), at(&d, 75, 70));
        near(at(&d, 97, 50), [0, 0, 255, 128]);
        near(at(&d, 20, 80), [0, 255, 0, 128]);

        // All that gradients can be goes out, and looks the same on its way back.
        let mut d = Document::new(1, "t", 120, 90, None);
        d.add_vector_layer();
        let id = d.active_layer().id;
        use crate::gradient::Shape;
        let all = [
            (Shape::Linear, Repeat::Once, Mix::Plain),
            (Shape::Linear, Repeat::BackAndForth, Mix::Perceptual),
            (Shape::Radial, Repeat::Again, Mix::Perceptual),
            (Shape::Radial, Repeat::Once, Mix::Plain),
            (Shape::Reflected, Repeat::Once, Mix::Perceptual),
            (Shape::Reflected, Repeat::BackAndForth, Mix::Plain),
        ];
        d.edit_vector(id, "s", |v| {
            for (i, (shape, repeat, mix)) in all.into_iter().enumerate() {
                let (x, y) = ((i % 3) as f32 * 40.0, (i / 3) as f32 * 45.0);
                let stops = [(0.0, 0xf0_40_20_ff), (0.3, 0x20_a0_f0_ff), (1.0, 0xf8_f0_60_80)].map(|(at, c): (f32, u32)| {
                    let [r, g, b, a] = c.to_be_bytes().map(|v| v as f32 / 255.0);
                    Stop { at, colour: Rgba { r, g, b, a } }
                });
                let wash = Wash::new(shape, repeat, mix, &stops, vec2(x + 18.0, y + 20.0), vec2(x + 30.0, y + 26.0));
                let style = Style { fill: Some(Paint::Wash(wash)), ..Style::default() };
                v.add(Kind::Path(Path::rect(vec2(x + 2.0, y + 2.0), vec2(x + 36.0, y + 40.0))), style, Affine::IDENTITY);
            }
        });
        let (text, note) = write(&d, &crate::io::encode_picture).unwrap();
        assert_eq!(note, None);
        let (back, _) = open(&text);
        let (mut worst, mut sum) = (0, 0);
        for (x, y) in (0..90).flat_map(|y| (0..120).map(move |x| (x, y))) {
            for (a, b) in at(&d, x, y).iter().zip(at(&back, x, y)) {
                worst = worst.max(a.abs_diff(b));
                sum += a.abs_diff(b) as u32;
            }
        }
        // Where one starts again there is an edge, that may fall a hair aside.
        assert!(sum < 120 * 90 * 4 / 2, "{worst} at worst, {sum} in all");
    }

    #[test]
    fn bad_drawings_do_no_harm() {
        let nested = format!("<svg>{}<rect width='5' height='5'/>{}</svg>", "<g>".repeat(300), "</g>".repeat(300));
        for text in [
            "<svg",
            "<html/>",
            "<svg/>",
            "<svg width='1e30' height='5'><rect width='5' height='5'/></svg>",
            "<svg><g id='a'><use href='#a'/><use href='#a'/></g></svg>",
            "<svg><image href='data:image/png;base64,AAAA'/><path d='M1e38 0L-1e38 1e38Z'/></svg>",
            "<svg viewBox='0 0 1 0'><path d='M0 0A0 0 0 0 0 0 0A1 1 0 0 0 0 0'/></svg>",
            &nested,
        ] {
            let _ = read(text, "t", 1, &crate::io::decode_picture);
        }
    }

    #[test]
    fn dashes_ends_and_groups_come_and_go() {
        let (d, note) = open(
            "<svg xmlns='http://www.w3.org/2000/svg' width='100' height='100' stroke='black' stroke-width='4'>\
             <rect x='80' y='80' width='9' height='9'/>\
             <g><path d='M10 10H90' stroke-dasharray='8 4' stroke-dashoffset='2' stroke-linecap='square'/>\
             <g stroke-linejoin='bevel'><path d='M10 30H90' stroke-linecap='round'/><path d='M10 50H90V70'/></g></g></svg>",
        );
        assert_eq!(note, None);
        let v = d.state.layers[0].vector.clone().unwrap();
        let line = |i: usize| v.objects[i].style.line;
        assert_eq!(line(1), Line { dash: Dash::new(&[2.0, 1.0]), shift: 0.5, ends: Ends::Square, corners: Corners::Sharp });
        assert_eq!((line(2).ends, line(3).ends, line(3).corners), (Ends::Round, Ends::Flat, Corners::Cut));
        assert_eq!(v.objects.iter().map(|o| o.groups.len()).collect::<Vec<_>>(), [0, 1, 2, 2]);
        let (back, _) = open(&write(&d, &crate::io::encode_picture).unwrap().0);
        let w = back.state.layers[0].vector.clone().unwrap();
        for (a, b) in v.objects.iter().zip(&w.objects) {
            assert_eq!((a.style.line, v.company(a.id), a.groups.len()), (b.style.line, w.company(b.id), b.groups.len()));
        }
        let (alone, _) = open(&write_shapes(&v, 100, 100));
        assert_eq!(alone.state.layers[0].vector.as_ref().unwrap().objects.len(), 4);
    }

    #[test]
    fn patterns_become_pictures_that_repeat() {
        let (d, note) = open(
            "<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink' width='100' height='100'>\
             <pattern id='a' width='20' height='20' patternUnits='userSpaceOnUse' x='5'><rect width='10' height='20' fill='red'/></pattern>\
             <pattern id='b' xlink:href='#a' patternTransform='translate(0 50) rotate(90)'/>\
             <pattern id='c' width='.5' height='1' patternContentUnits='objectBoundingBox'><rect width='.25' height='1' fill='lime'/></pattern>\
             <pattern id='d' width='9' height='9' patternUnits='userSpaceOnUse'><rect width='9' height='9' fill='url(#d)'/></pattern>\
             <rect width='45' height='45' fill='url(#a)'/><rect y='50' width='45' height='45' fill='url(#b)' opacity='.5'/>\
             <rect x='50' width='40' height='40' fill='url(#c)'/><rect x='50' y='50' width='40' height='40' fill='url(#d) blue'/></svg>",
        );
        assert_eq!(note, None);
        let clear = [0; 4];
        // Of the first, ten wide from five on. Ten further back it is empty.
        assert_eq!([2, 8, 18, 28].map(|x| at(&d, x, 20)), [clear, RED, clear, RED]);
        // The second runs down instead, from five up from the edge of its turn.
        let half = |y| at(&d, 20, y)[3];
        assert_eq!([52, 58, 68, 78].map(half), [0, 128, 0, 128]);
        // The third fits its box.
        assert_eq!([52, 62, 72, 82].map(|x| at(&d, x, 20)[1]), [255, 0, 255, 0]);
        // Out and in again it looks the same.
        let (back, _) = open(&write(&d, &crate::io::encode_picture).unwrap().0);
        for (x, y) in (0..100).flat_map(|y| (0..100).map(move |x| (x, y))) {
            assert!(at(&d, x, y).iter().zip(at(&back, x, y)).all(|(a, b)| a.abs_diff(b) <= 4), "{x}, {y}");
        }
    }

    #[test]
    fn a_drawing_of_some_size_on_paper_is_as_large_as_that() {
        let told = |text: &str| {
            let doc = open(text).0;
            (doc.width(), doc.height(), doc.state.ppi)
        };
        let inside = "<rect width='50%' height='50%' fill='red'/></svg>";
        let svg = |head: &str| format!("<svg xmlns='{SVG}' {head}>{inside}");
        // A page whose numbers are millimetres, as Inkscape's are.
        let page = svg("width='210mm' height='297mm' viewBox='0 0 210 297'");
        assert_eq!(told(&page), (2481, 3508, Some(300.0)));
        let doc = open(&page).0;
        let px = |x, y| px_to_rgba8(flatten_to_layer(doc.source()).get(x, y));
        assert_eq!((px(1200, 1700), px(1300, 1700)[3]), ([255, 0, 0, 255], 0));
        // Without a box of its own it is in pixels of a screen, and as large.
        assert_eq!(told(&svg("width='2in' height='1in'")), (600, 300, Some(300.0)));
        assert_eq!(told(&svg("width='2in' height='1in' viewBox='0 0 1200 600'")), (1200, 600, Some(600.0)));
        // A poster is not made as large as it could be.
        let (w, _, ppi) = told(&svg("width='2000mm' height='1000mm'"));
        assert!(w == 6000 && ppi.is_some_and(|p| (p - 76.2).abs() < 0.1), "{w} {ppi:?}");
        // One in pixels says nothing of paper.
        assert_eq!(told(&svg("width='200' height='100px'")), (200, 100, None));
        // And it comes back as it went.
        for ppi in [None, Some(300.0), Some(118.11), Some(600.0)] {
            let mut doc = open(&svg("width='333' height='777'")).0;
            doc.state.ppi = ppi;
            let (text, _) = write(&doc, &|_, _| Ok(Vec::new())).unwrap();
            let (w, h, back) = told(&text);
            assert_eq!((w, h, back.is_some()), (333, 777, ppi.is_some()), "{ppi:?}");
            assert!(ppi.is_none_or(|p| (back.unwrap() - p).abs() < 0.02), "{ppi:?} {back:?}");
        }
    }
}
