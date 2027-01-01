//! Text in Photoshop's files. What a text says, and how it is set, is in the
//! notation of Adobe's text engine: names and values in angle brackets, a
//! little like PDF.

use crate::adobe::made::{self, obj};
use crate::adobe::{Bytes, Object, Value};
use crate::color::Rgba;
use crate::colorspace::ColorSpace;
use crate::psd_adjust;
use crate::text::{Align, Look, TextOptions, Words, with_fonts, words::Stretch};
use crate::vector::{self, Affine, Kind, Paint, Style, TextObject, Vector};
use eframe::egui::vec2;

// ---------------------------------------------------------------- notation

const DEEPEST: usize = 64;

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

fn senseless<T>() -> Result<T, String> {
    Err("its settings make no sense".to_owned())
}

impl Reader<'_> {
    fn peek(&mut self) -> Option<u8> {
        while let Some(b) = self.data.get(self.at) {
            if !b.is_ascii_whitespace() && *b != 0 {
                return Some(*b);
            }
            self.at += 1;
        }
        None
    }

    /// Letters up to the next space or bracket.
    fn word(&mut self) -> String {
        let rest = &self.data[self.at..];
        let n = rest.iter().position(|b| b.is_ascii_whitespace() || b"<>[]()/".contains(b)).unwrap_or(rest.len());
        self.at += n;
        String::from_utf8_lossy(&rest[..n]).into_owned()
    }

    fn string(&mut self) -> Result<String, String> {
        let mut bytes = Vec::new();
        self.at += 1;
        loop {
            match self.data.get(self.at) {
                Some(b')') => break,
                Some(b'\\') => {
                    self.at += 1;
                    bytes.extend(self.data.get(self.at));
                }
                Some(b) => bytes.push(*b),
                None => return senseless(),
            }
            self.at += 1;
        }
        self.at += 1;
        Ok(match bytes.strip_prefix(&[0xfe, 0xff]) {
            Some(wide) => String::from_utf16_lossy(&wide.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect::<Vec<_>>()),
            None => bytes.iter().map(|b| *b as char).collect(),
        })
    }

    fn value(&mut self, depth: usize) -> Result<Value, String> {
        if depth > DEEPEST {
            return senseless();
        }
        match self.peek() {
            Some(b'<') => {
                self.at += 2;
                let mut items = Vec::new();
                loop {
                    match self.peek() {
                        Some(b'/') => {
                            self.at += 1;
                            let name = self.word();
                            items.push((name, self.value(depth + 1)?));
                        }
                        Some(b'>') => break,
                        _ => return senseless(),
                    }
                }
                self.at += 2;
                Ok(Value::Object(Object { class: String::new(), items }))
            }
            Some(b'[') => {
                self.at += 1;
                let mut list = Vec::new();
                while self.peek() != Some(b']') {
                    list.push(self.value(depth + 1)?);
                }
                self.at += 1;
                Ok(Value::List(list))
            }
            Some(b'(') => self.string().map(Value::Text),
            Some(b'/') => {
                self.at += 1;
                Ok(Value::Choice(self.word()))
            }
            Some(_) => match self.word().as_str() {
                "true" => Ok(Value::Bool(true)),
                "false" => Ok(Value::Bool(false)),
                "null" => Ok(Value::Other),
                "" => senseless(),
                number => number.parse().map(Value::Number).or_else(|_| senseless()),
            },
            None => senseless(),
        }
    }
}

fn parse(data: &[u8]) -> Result<Object, String> {
    match (Reader { data, at: 0 }).value(0)? {
        Value::Object(o) => Ok(o),
        _ => senseless(),
    }
}

/// Numbers that are never written as whole ones.
const SLIDING: [&str; 27] = [
    "Axis",
    "XY",
    "Zone",
    "WordSpacing",
    "FirstLineIndent",
    "GlyphSpacing",
    "StartIndent",
    "EndIndent",
    "SpaceBefore",
    "SpaceAfter",
    "LetterSpacing",
    "Values",
    "GridSize",
    "GridLeading",
    "PointBase",
    "BoxBounds",
    "TransformPoint0",
    "TransformPoint1",
    "TransformPoint2",
    "FontSize",
    "Leading",
    "HorizontalScale",
    "VerticalScale",
    "BaselineShift",
    "Tsume",
    "OutlineWidth",
    "AutoLeading",
];

fn put(out: &mut Vec<u8>, v: &Value, name: &str, depth: usize) {
    let tabs = |out: &mut Vec<u8>, n: usize| out.extend(std::iter::repeat_n(b'\t', n));
    match v {
        Value::Bool(v) => out.extend(v.to_string().bytes()),
        Value::Number(v) if v.fract() == 0.0 && !SLIDING.contains(&name) => out.extend((*v as i64).to_string().bytes()),
        Value::Number(v) => {
            let text = format!("{v:.5}");
            let text = text.trim_end_matches('0');
            let text = if text.ends_with('.') { format!("{text}0") } else { text.to_owned() };
            let short = match text.strip_prefix("0.") {
                Some(rest) if !rest.starts_with('0') => format!(".{rest}"),
                _ => text,
            };
            out.extend(short.bytes());
        }
        Value::Text(v) => {
            out.extend(b"(\xfe\xff");
            for b in v.encode_utf16().flat_map(u16::to_be_bytes) {
                if b"()\\".contains(&b) {
                    out.push(b'\\');
                }
                out.push(b);
            }
            out.push(b')');
        }
        Value::List(all) if all.iter().all(|v| matches!(v, Value::Number(_))) => {
            out.push(b'[');
            for v in all {
                out.push(b' ');
                put(out, v, name, depth);
            }
            out.extend(b" ]");
        }
        Value::List(all) => {
            out.extend(b"[\n");
            for v in all {
                if !matches!(v, Value::Object(_)) {
                    tabs(out, depth + 1);
                }
                put(out, v, name, depth);
                out.push(b'\n');
            }
            tabs(out, depth);
            out.push(b']');
        }
        Value::Object(o) => {
            tabs(out, depth);
            out.extend(b"<<\n");
            for (name, v) in &o.items {
                tabs(out, depth + 1);
                out.push(b'/');
                out.extend(name.bytes());
                out.push(if matches!(v, Value::Object(_)) { b'\n' } else { b' ' });
                put(out, v, name, depth + 1);
                out.push(b'\n');
            }
            tabs(out, depth);
            out.extend(b">>");
        }
        _ => out.extend(b"null"),
    }
}

// ----------------------------------------------------------------- reading

/// A text taken from a file.
pub struct Taken {
    pub vector: Vector,
    /// There is something about it that is not quite the same here.
    pub near: bool,
    /// Its fonts that are not there.
    pub missing: Vec<String>,
}

/// How the letters of a stretch look, as the file has it.
struct Seen {
    look: Look,
    colour: Rgba,
    leading: f32,
    caps: bool,
    /// How wide and how high, as shares of what the font has.
    scale: (f32, f32),
}

/// Read a layer's text. None if it is bent, runs along a path, or says
/// nothing: then there is only its picture.
pub fn read(mut b: Bytes, space: &ColorSpace) -> Result<Option<Taken>, String> {
    b.u16()?;
    let mut m = [0.0f64; 6];
    for v in &mut m {
        *v = f64::from_be_bytes(b.take(8)?.try_into().unwrap());
    }
    if !m.iter().all(|v| v.is_finite()) {
        return senseless();
    }
    let matrix = Affine(m.map(|v| v as f32));
    b.u16()?;
    let about = Object::read(&mut b)?;
    b.u16()?;
    let warp = Object::read(&mut b)?;
    if warp.text("warpStyle").is_some_and(|w| w != "warpNone") {
        return Ok(None);
    }
    let Some(Value::Raw(engine)) = about.get("EngineData") else { return senseless() };
    take(&parse(engine)?, matrix, about.text("Ornt") == Some("Vrtc"), space)
}

fn numbers(o: &Object, name: &str) -> Vec<f32> {
    let Some(Value::List(all)) = o.get(name) else { return Vec::new() };
    all.iter().filter_map(|v| if let Value::Number(v) = v { Some(*v as f32) } else { None }).collect()
}

fn inside<'a>(o: &'a Object, path: &[&str]) -> Option<&'a Object> {
    path.iter().try_fold(o, |o, name| o.object(name))
}

fn colour_of(o: &Object, space: &ColorSpace) -> Option<Rgba> {
    let v = numbers(o, "Values");
    let own = match (o.number("Type")? as i32, &v[..]) {
        (0, [_, grey]) => Rgba::rgb(*grey, *grey, *grey),
        (1, [_, r, g, b]) => Rgba::rgb(*r, *g, *b),
        (2, [_, inks @ ..]) if inks.len() == 4 => psd_adjust::inks([inks[0], inks[1], inks[2], inks[3]], space)?,
        _ => return None,
    };
    let sane = [own.r, own.g, own.b].iter().all(|v| v.is_finite());
    sane.then(|| space.color_to_srgb(Rgba { a: v[0].clamp(0.0, 1.0), ..own }))
}

fn take(all: &Object, matrix: Affine, vertical: bool, space: &ColorSpace) -> Result<Option<Taken>, String> {
    let engine = all.object("EngineDict").ok_or("there is no text in it")?;
    let resources = all.object("ResourceDict").or(all.object("DocumentResources")).ok_or("there are no fonts in it")?;
    let text = inside(engine, &["Editor"]).and_then(|e| e.text("Text")).unwrap_or_default();
    if text.trim().is_empty() {
        return Ok(None);
    }
    // Where it goes: from a point, in a box, or along a path.
    let shapes = inside(engine, &["Rendered", "Shapes"]);
    let shape = shapes.and_then(|s| s.objects("Children").next());
    let place = shape.and_then(|s| inside(s, &["Cookie", "Photoshop"]));
    let kind = place.or(shape).and_then(|s| s.number("ShapeType")).unwrap_or(0.0) as i32;
    if kind > 1 {
        return Ok(None);
    }
    let bounds = place.map(|p| numbers(p, "BoxBounds")).filter(|b| kind == 1 && b.len() == 4 && b[2] > b[0]);

    // What the letters are like, by stretches.
    let fonts: Vec<&str> = resources.objects("FontSet").map(|f| f.text("Name").unwrap_or_default()).collect();
    let usual = resources.objects("StyleSheetSet").nth(resources.number("TheNormalStyleSheet").unwrap_or(0.0).max(0.0) as usize);
    let usual = usual.and_then(|s| s.object("StyleSheetData"));
    let none = Object::default();
    // Sizes are in the text's own units: here they are pixels.
    let unit = matrix.stretch();
    if !(1e-4..1e5).contains(&unit) {
        return Ok(None);
    }
    let (mut near, mut missing) = (false, Vec::new());
    let runs = engine.object("StyleRun").unwrap_or(&none);
    let mut seen: Vec<Seen> = Vec::new();
    for run in runs.objects("RunArray") {
        let own = inside(run, &["StyleSheet", "StyleSheetData"]).unwrap_or(&none);
        seen.push(letters(own, usual.unwrap_or(&none), &fonts, unit, space, &mut near, &mut missing));
    }
    if seen.is_empty() {
        seen.push(letters(&none, usual.unwrap_or(&none), &fonts, unit, space, &mut near, &mut missing));
    }
    // Letters made wider or higher are text that is, if all of them are.
    let (wide, high) = seen[0].scale;
    near |= seen.iter().any(|s| s.scale != (wide, high));
    for s in &mut seen {
        s.look.size *= high;
        s.look.spacing *= high;
    }
    let squeeze = if vertical { 1.0 } else { wide / high };
    near |= vertical && wide != high;

    // What they say, in letters as they are counted here.
    let lengths = numbers(runs, "RunLengthArray");
    let mut words = Words::default();
    let (mut run, mut left) = (0, lengths.first().map_or(usize::MAX, |n| *n as usize));
    let mut ends = Vec::new();
    for c in text.strip_suffix('\r').unwrap_or(text).chars() {
        while left == 0 && run + 1 < seen.len() {
            run += 1;
            left = lengths.get(run).map_or(usize::MAX, |n| *n as usize);
        }
        left = left.saturating_sub(c.len_utf16());
        let from = words.text.len();
        match c {
            '\r' | '\u{3}' | '\u{2028}' => words.text.push('\n'),
            c if seen[run].caps => words.text.extend(c.to_uppercase()),
            c => words.text.push(c),
        }
        ends.push((from, words.text.len(), run));
    }
    for (from, to, run) in ends {
        let Seen { look, colour, .. } = &seen[run];
        let c = [colour.r, colour.g, colour.b, colour.a];
        let look = Look { color: (*colour != seen[0].colour).then_some(c), ..look.clone() };
        match words.looks.last_mut() {
            Some(last) if last.look == look => last.to = to,
            _ => words.looks.push(Stretch { from, to, look }),
        }
    }

    // How they are set.
    let paragraphs = engine.object("ParagraphRun").unwrap_or(&none);
    let sheet = |run: &Object, name: &str| inside(run, &["ParagraphSheet", "Properties"]).and_then(|p| p.number(name));
    let sides: Vec<i32> = paragraphs.objects("RunArray").map(|p| sheet(p, "Justification").unwrap_or(0.0) as i32).collect();
    let first = paragraphs.objects("RunArray").next().unwrap_or(&none);
    near |= sides.iter().any(|s| *s != sides[0]);
    for name in ["FirstLineIndent", "StartIndent", "EndIndent", "SpaceBefore", "SpaceAfter"] {
        near |= paragraphs.objects("RunArray").any(|p| sheet(p, name).is_some_and(|v| v.abs() > 0.01));
    }
    let align = match sides.first() {
        Some(1) => Align::Right,
        Some(2) => Align::Centre,
        Some(3..) if bounds.is_some() => Align::Justified,
        _ => Align::Left,
    };
    let hyphens = inside(first, &["ParagraphSheet", "Properties"]).is_some_and(|p| p.is("AutoHyphenate"));
    let auto = sheet(first, "AutoLeading").unwrap_or(1.2);
    let base = seen[0].look.clone();
    let leading = if seen[0].leading > 0.0 { seen[0].leading } else { auto * base.size };
    let natural = with_fonts(|l| l.line_of(&base));
    let mut options = TextOptions {
        align,
        line_height: (leading / natural.advance.max(0.01)).clamp(0.1, 10.0),
        antialias: engine.number("AntiAlias") != Some(0.0),
        vertical,
        hyphens: (hyphens && bounds.is_some()).then(|| "en".to_owned()),
        ..TextOptions::default()
    };
    options.set_look(&base);
    words.tidy(&base);

    let [a, b, c, d, e, f] = matrix.0;
    let mut map = Affine([a / unit, b / unit, c / unit, d / unit, e, f]);
    map = Affine::scale(squeeze, 1.0).then(&map);
    let mut object = TextObject::new(words, options);
    if let Some(b) = &bounds {
        // A box has its top left corner where here the first line begins.
        let [x0, y0, x1, y1] = [b[0] * unit, b[1] * unit, b[2] * unit, b[3] * unit];
        let corner = if vertical { vec2(x1, y0) } else { vec2(x0 / squeeze, y0) };
        object.width = Some(if vertical { y1 - y0 } else { (x1 - x0) / squeeze });
        let top = object.setting().frame()[1];
        let by = if vertical { vec2(top, 0.0) } else { vec2(0.0, -top) };
        map = Affine::translate(corner + by).then(&map);
    }
    let Rgba { r, g, b, a } = seen[0].colour;
    let mut vector = Vector::default();
    vector.add(Kind::Text(object), Style { fill: Some(Paint::Flat([r, g, b, a])), ..Style::default() }, map);
    missing.sort();
    missing.dedup();
    Ok(Some(Taken { vector, near, missing }))
}

fn letters(
    own: &Object,
    usual: &Object,
    fonts: &[&str],
    unit: f32,
    space: &ColorSpace,
    near: &mut bool,
    missing: &mut Vec<String>,
) -> Seen {
    let number = |name: &str, otherwise: f32| own.number(name).or(usual.number(name)).unwrap_or(otherwise);
    let is = |name: &str| if own.get(name).is_some() { own.is(name) } else { usual.is(name) };
    let font = fonts.get(number("Font", 0.0).max(0.0) as usize).copied().unwrap_or_default();
    let (family, mut face) = with_fonts(|l| l.by_postscript(font)).unwrap_or_else(|| {
        missing.push(font.to_owned());
        // Its name is kept, for when it is written again.
        (font.to_owned(), "Regular".to_owned())
    });
    for (name, bold) in [("FauxBold", true), ("FauxItalic", false)] {
        if is(name) {
            let other = with_fonts(|l| l.other_face(&family, &face, bold));
            *near |= other == face;
            face = other;
        }
    }
    let size = (number("FontSize", 12.0) * unit).clamp(0.1, 20_000.0);
    *near |= number("BaselineShift", 0.0) != 0.0 || number("FontBaseline", 0.0) != 0.0 || is("StrokeFlag");
    *near |= number("FontCaps", 0.0) == 1.0;
    let colour = own.object("FillColor").or(usual.object("FillColor")).and_then(|c| colour_of(c, space));
    let share = |name: &str| number(name, 1.0).clamp(0.01, 100.0);
    Seen {
        look: Look {
            family,
            face,
            size,
            spacing: number("Tracking", 0.0) / 1000.0 * size,
            underline: is("Underline"),
            strike: is("Strikethrough"),
            ..Look::default()
        },
        colour: colour.unwrap_or(Rgba::BLACK),
        leading: if is("AutoLeading") { 0.0 } else { number("Leading", 0.0) * unit },
        caps: number("FontCaps", 0.0) == 2.0,
        scale: (share("HorizontalScale"), share("VerticalScale")),
    }
}

// ----------------------------------------------------------------- writing

/// The one text that a layer is, if it is no more than that and can be said
/// in such a file.
pub fn only_text(vector: &Vector) -> Option<(&vector::Object, &TextObject, Rgba)> {
    let [object] = &vector.objects[..] else { return None };
    let text = object.text().filter(|t| t.along.is_none() && t.options.balloon.is_none() && !t.words.text.is_empty())?;
    let Some(Paint::Flat([r, g, b, a])) = object.style.fill else { return None };
    object.style.stroke().is_none().then_some((object, text, Rgba { r, g, b, a }))
}

fn n(v: f32) -> Value {
    Value::Number(v as f64)
}

fn list(v: &[f32]) -> Value {
    Value::List(v.iter().map(|v| n(*v)).collect())
}

fn dict<const N: usize>(items: [(&str, Value); N]) -> Value {
    Value::Object(obj("", items))
}

fn colour(c: Rgba, space: &ColorSpace) -> Value {
    let own = space.color_from_srgb(c);
    dict([("Type", n(1.0)), ("Values", list(&[c.a, own.r.clamp(0.0, 1.0), own.g.clamp(0.0, 1.0), own.b.clamp(0.0, 1.0)]))])
}

/// The part of a layer that says what text it is.
pub fn write(vector: &Vector, space: &ColorSpace) -> Option<Vec<u8>> {
    let (object, text, fill) = only_text(vector)?;
    let options = &text.options;
    let base = options.look();
    let size = text.setting().frame();

    // In the file every line ends, the last one too.
    let said = text.words.text.replace('\n', "\r") + "\r";
    let mut fonts: Vec<String> = vec!["AdobeInvisFont".to_owned()];
    let mut sheet = |look: &Look| {
        let name = with_fonts(|l| l.postscript(look));
        let font = fonts.iter().position(|f| *f == name).unwrap_or_else(|| {
            fonts.push(name);
            fonts.len() - 1
        });
        let leading = with_fonts(|l| l.line_of(look)).advance * options.line_height;
        let own = look.color.map_or(fill, |[r, g, b, a]| Rgba { r, g, b, a });
        let tracking = (look.spacing / look.size.max(0.1) * 1000.0).round();
        dict([
            ("Font", n(font as f32)),
            ("FontSize", n(look.size)),
            ("FauxBold", Value::Bool(false)),
            ("FauxItalic", Value::Bool(false)),
            ("AutoLeading", Value::Bool(false)),
            ("Leading", n(leading)),
            ("HorizontalScale", n(1.0)),
            ("VerticalScale", n(1.0)),
            ("Tracking", n(tracking)),
            ("AutoKerning", Value::Bool(true)),
            ("Kerning", n(0.0)),
            ("BaselineShift", n(0.0)),
            ("FontCaps", n(0.0)),
            ("FontBaseline", n(0.0)),
            ("Underline", Value::Bool(look.underline)),
            ("Strikethrough", Value::Bool(look.strike)),
            ("Ligatures", Value::Bool(true)),
            ("DLigatures", Value::Bool(false)),
            ("BaselineDirection", n(2.0)),
            ("Tsume", n(0.0)),
            ("StyleRunAlignment", n(2.0)),
            ("Language", n(0.0)),
            ("NoBreak", Value::Bool(false)),
            ("FillColor", colour(own, space)),
            ("StrokeColor", colour(Rgba::BLACK, space)),
            ("FillFlag", Value::Bool(true)),
            ("StrokeFlag", Value::Bool(false)),
            ("FillFirst", Value::Bool(true)),
            ("YUnderline", n(1.0)),
            ("OutlineWidth", n(1.0)),
            ("CharacterDirection", n(0.0)),
            ("HindiNumbers", Value::Bool(false)),
            ("Kashida", n(1.0)),
            ("DiacriticPos", n(2.0)),
        ])
    };
    let usual = sheet(&base);
    let stretches = text.words.stretches(&base);
    let many = |from: usize, to: usize| text.words.text[from..to].encode_utf16().count() as f32;
    let mut lengths: Vec<f32> = stretches.iter().map(|s| many(s.from, s.to)).collect();
    *lengths.last_mut()? += 1.0;
    let styles: Vec<Value> = stretches.iter().map(|s| dict([("StyleSheet", dict([("StyleSheetData", sheet(&s.look))]))])).collect();

    let side = match options.align {
        Align::Left => 0.0,
        Align::Right => 1.0,
        Align::Centre => 2.0,
        Align::Justified => 3.0,
    };
    let properties = || {
        dict([
            ("Justification", n(side)),
            ("FirstLineIndent", n(0.0)),
            ("StartIndent", n(0.0)),
            ("EndIndent", n(0.0)),
            ("SpaceBefore", n(0.0)),
            ("SpaceAfter", n(0.0)),
            ("AutoHyphenate", Value::Bool(options.hyphens.is_some())),
            ("HyphenatedWordSize", n(6.0)),
            ("PreHyphen", n(2.0)),
            ("PostHyphen", n(2.0)),
            ("ConsecutiveHyphens", n(8.0)),
            ("Zone", n(36.0)),
            ("WordSpacing", list(&[0.8, 1.0, 1.33])),
            ("LetterSpacing", list(&[0.0, 0.0, 0.0])),
            ("GlyphSpacing", list(&[1.0, 1.0, 1.0])),
            ("AutoLeading", n(1.2)),
            ("LeadingType", n(0.0)),
            ("Hanging", Value::Bool(false)),
            ("Burasagari", Value::Bool(false)),
            ("KinsokuOrder", n(0.0)),
            ("EveryLineComposer", Value::Bool(false)),
        ])
    };
    let adjustments = || dict([("Axis", list(&[1.0, 0.0, 1.0])), ("XY", list(&[0.0, 0.0]))]);
    let paragraph =
        || dict([("ParagraphSheet", dict([("DefaultStyleSheet", n(0.0)), ("Properties", properties())])), ("Adjustments", adjustments())]);
    let parts: Vec<f32> = said.split_inclusive('\r').map(|p| p.encode_utf16().count() as f32).collect();
    let running = |all: Vec<Value>, lengths: &[f32], empty: Value, joined: f32| {
        dict([("DefaultRunData", empty), ("RunArray", Value::List(all)), ("RunLengthArray", list(lengths)), ("IsJoinable", n(joined))])
    };
    let blank_paragraph =
        dict([("ParagraphSheet", dict([("DefaultStyleSheet", n(0.0)), ("Properties", dict([]))])), ("Adjustments", adjustments())]);
    let blank_style = dict([("StyleSheet", dict([("StyleSheetData", dict([]))]))]);
    let grid_colour = || dict([("Type", n(1.0)), ("Values", list(&[0.0, 0.0, 0.0, 1.0]))]);

    // A box has its corner at the origin, and lines that begin below it.
    let boxed = text.width.map(|w| if options.vertical { [0.0, 0.0, size[3] - size[1], w] } else { [0.0, 0.0, w, size[3] - size[1]] });
    let kind = boxed.is_some() as u8 as f32;
    let point = match &boxed {
        Some(b) => ("BoxBounds", list(b)),
        None => ("PointBase", list(&[0.0, 0.0])),
    };
    let base_shape = dict([
        ("ShapeType", n(kind)),
        ("TransformPoint0", list(&[1.0, 0.0])),
        ("TransformPoint1", list(&[0.0, 1.0])),
        ("TransformPoint2", list(&[0.0, 0.0])),
    ]);
    let (way, across) = if options.vertical { (2.0, 1.0) } else { (0.0, 0.0) };
    let child = dict([
        ("ShapeType", n(kind)),
        ("Procession", n(across)),
        ("Lines", dict([("WritingDirection", n(way)), ("Children", Value::List(Vec::new()))])),
        ("Cookie", dict([("Photoshop", dict([("ShapeType", n(kind)), point, ("Base", base_shape)]))])),
    ]);
    let engine = dict([
        ("Editor", dict([("Text", Value::Text(said.clone()))])),
        ("ParagraphRun", running(parts.iter().map(|_| paragraph()).collect(), &parts, blank_paragraph, 1.0)),
        ("StyleRun", running(styles, &lengths, blank_style, 2.0)),
        (
            "GridInfo",
            dict([
                ("GridIsOn", Value::Bool(false)),
                ("ShowGrid", Value::Bool(false)),
                ("GridSize", n(18.0)),
                ("GridLeading", n(22.0)),
                ("GridColor", grid_colour()),
                ("GridLeadingFillColor", grid_colour()),
                ("AlignLineHeightToGridFlags", Value::Bool(false)),
            ]),
        ),
        ("AntiAlias", n(if options.antialias { 4.0 } else { 0.0 })),
        ("UseFractionalGlyphWidths", Value::Bool(true)),
        ("Rendered", dict([("Version", n(1.0)), ("Shapes", dict([("WritingDirection", n(way)), ("Children", Value::List(vec![child]))]))])),
    ]);
    let font = |name: &String| dict([("Name", Value::Text(name.clone())), ("Script", n(0.0)), ("FontType", n(0.0)), ("Synthetic", n(0.0))]);
    let plain = || Value::Text("Normal RGB".to_owned());
    let resources = dict([
        ("KinsokuSet", Value::List(Vec::new())),
        ("MojiKumiSet", Value::List(Vec::new())),
        ("TheNormalStyleSheet", n(0.0)),
        ("TheNormalParagraphSheet", n(0.0)),
        ("ParagraphSheetSet", Value::List(vec![dict([("Name", plain()), ("DefaultStyleSheet", n(0.0)), ("Properties", properties())])])),
        ("StyleSheetSet", Value::List(vec![dict([("Name", plain()), ("StyleSheetData", usual)])])),
        ("FontSet", Value::List(fonts.iter().map(font).collect())),
        ("SuperscriptSize", n(0.583)),
        ("SuperscriptPosition", n(0.333)),
        ("SubscriptSize", n(0.583)),
        ("SubscriptPosition", n(0.333)),
        ("SmallCapSize", n(0.7)),
    ]);
    let mut notation = b"\n\n".to_vec();
    put(&mut notation, &dict([("EngineDict", engine), ("ResourceDict", resources.clone()), ("DocumentResources", resources)]), "", 0);

    let mut matrix = object.matrix;
    if boxed.is_some() {
        let corner = if options.vertical { vec2(-size[3], 0.0) } else { vec2(0.0, size[1]) };
        matrix = Affine::translate(corner).then(&matrix);
    }
    let mut out = 1u16.to_be_bytes().to_vec();
    matrix.0.iter().for_each(|v| out.extend((*v as f64).to_be_bytes()));
    out.extend(50u16.to_be_bytes());
    out.extend(16u32.to_be_bytes());
    let orientation = if options.vertical { "Vrtc" } else { "Hrzn" };
    let about = obj(
        "TxLr",
        [
            ("Txt", Value::Text(said)),
            ("textGridding", Value::Of("textGridding", "None")),
            ("Ornt", Value::Of("Ornt", orientation)),
            ("AntA", Value::Of("Annt", if options.antialias { "antiAliasSharp" } else { "Anno" })),
            ("TextIndex", Value::Number(0.0)),
            ("EngineData", Value::Raw(notation)),
        ],
    );
    made::object(&mut out, &about);
    out.extend(1u16.to_be_bytes());
    out.extend(16u32.to_be_bytes());
    let warp = obj(
        "warp",
        [
            ("warpStyle", Value::Of("warpStyle", "warpNone")),
            ("warpValue", Value::Number(0.0)),
            ("warpPerspective", Value::Number(0.0)),
            ("warpPerspectiveOther", Value::Number(0.0)),
            ("warpRotate", Value::Of("Ornt", "Hrzn")),
        ],
    );
    made::object(&mut out, &warp);
    out.extend([0; 16]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(text: TextObject, matrix: Affine) -> Vector {
        let mut v = Vector::default();
        v.add(Kind::Text(text), Style { fill: Some(Paint::Flat([0.5, 0.25, 0.0, 1.0])), ..Style::default() }, matrix);
        v
    }

    fn close(a: &Vector, b: &Vector) {
        let (a, b) = (&a.objects[0], &b.objects[0]);
        let (s, t) = (a.text().unwrap(), b.text().unwrap());
        assert!(a.matrix.0.iter().zip(b.matrix.0).all(|(x, y)| (x - y).abs() < 0.02), "{:?} {:?}", a.matrix, b.matrix);
        assert_eq!(s.words.text, t.words.text);
        let (ours, theirs) = (s.words.stretches(&s.options.look()), t.words.stretches(&t.options.look()));
        assert_eq!(ours.len(), theirs.len());
        for (p, q) in ours.iter().zip(&theirs) {
            assert_eq!(
                (p.from, p.to, &p.look.family, p.look.underline, p.look.strike),
                (q.from, q.to, &q.look.family, q.look.underline, q.look.strike)
            );
            assert!((p.look.size - q.look.size).abs() < 0.01 && (p.look.spacing - q.look.spacing).abs() < 0.03);
            let c = |l: &Look| l.color.unwrap_or([0.5, 0.25, 0.0, 1.0]);
            assert!(c(&p.look).iter().zip(c(&q.look)).all(|(x, y)| (x - y).abs() < 1e-3));
        }
        let of = |t: &TextObject| (t.options.align, t.options.vertical, t.options.antialias, t.options.hyphens.clone());
        assert_eq!(of(s), of(t));
        assert!((s.options.line_height - t.options.line_height).abs() < 1e-3);
        assert_eq!(s.width.is_some(), t.width.is_some());
        assert!((s.width.unwrap_or(0.0) - t.width.unwrap_or(0.0)).abs() < 0.01);
    }

    #[test]
    fn a_text_is_read_as_it_was_written() {
        let space = ColorSpace::default();
        let options = TextOptions { size: 30.0, line_height: 1.25, align: Align::Centre, spacing: 1.5, ..TextOptions::default() };
        let base = options.look();
        let mut words = Words::from("Grüße (an) 𝄞 dich\\\nzwei");
        words.restyle(0..6, &base, |l| (l.size, l.underline) = (44.0, true));
        words.restyle(8..12, &base, |l| (l.family, l.color) = ("Hack".to_owned(), Some([0.0, 0.5, 1.0, 1.0])));
        let turned = Affine::rotate(0.3).then(&Affine::translate(vec2(100.0, 50.0)));
        let mut all = vec![one(TextObject::new(words.clone(), options.clone()), turned)];
        for (vertical, align) in [(false, Align::Justified), (true, Align::Left)] {
            let options = TextOptions { align, vertical, hyphens: Some("en".to_owned()), antialias: false, ..options.clone() };
            all.push(one(TextObject { width: Some(140.0), ..TextObject::new(words.clone(), options) }, turned));
        }
        for v in &all {
            let data = write(v, &space).unwrap();
            let back = read(Bytes(&data), &space).unwrap().unwrap();
            assert!(!back.near && back.missing.is_empty());
            close(v, &back.vector);
            assert!((0..data.len() - 16).step_by(31).all(|n| read(Bytes(&data[..n]), &space).is_err()));
        }
        // What is more than a text in one colour is not to be said this way.
        let mut more = all.remove(0);
        more.objects[0].style.stroke = Some(Paint::Flat([0.0, 0.0, 0.0, 1.0]));
        assert!(write(&more, &space).is_none());
    }

    #[test]
    fn a_font_that_is_not_there_keeps_its_name() {
        let options = TextOptions { family: "NoSuchThing-BoldItalic".to_owned(), ..TextOptions::default() };
        let v = one(TextObject::new("here", options), Affine::IDENTITY);
        let data = write(&v, &ColorSpace::default()).unwrap();
        let back = read(Bytes(&data), &ColorSpace::default()).unwrap().unwrap();
        assert_eq!(back.missing, ["NoSuchThing-BoldItalic"]);
        close(&v, &back.vector);
    }

    #[test]
    fn sizes_in_the_matrix_are_the_same_as_sizes_of_letters() {
        let small = TextOptions { size: 10.0, ..TextOptions::default() };
        let v = one(TextObject { width: Some(50.0), ..TextObject::new("a b", small) }, Affine::scale(4.0, 4.0));
        let back = read(Bytes(&write(&v, &ColorSpace::default()).unwrap()), &ColorSpace::default()).unwrap().unwrap();
        let text = back.vector.objects[0].text().unwrap();
        assert!((text.options.size - 40.0).abs() < 1e-3 && (text.width.unwrap() - 200.0).abs() < 1e-2);
        assert!((back.vector.objects[0].matrix.0[0] - 1.0).abs() < 1e-4);
    }
}
