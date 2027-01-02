//! Procreate's brushes: single ones (`.brush`) and sets (`.brushset`). Both
//! are zip files with a folder or the like for each brush: a picture of its
//! tip, one of its grain, and its settings as an archive of an Apple
//! program, which is a table of objects that refer to each other.
//!
//! What the settings are called and how far they go is not written down
//! anywhere. Those whose names say what they do are taken over, as shares
//! from nothing to all; the rest is left.

use crate::brush::own::{Cover, OwnTip, Paper, Picture};
use crate::brush::sets::Found;
use crate::brush::{Brush, GrainMode, Meld, Rotation, Tip};
use std::io::{Cursor, Read};
use std::sync::Arc;

type Zip<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;

/// No picture within a file is read beyond this, and no settings.
const LARGEST_PICTURE: u64 = 64 << 20;
const LARGEST_SETTINGS: u64 = 1 << 20;
/// More brushes than this are not in any set.
const MOST: usize = 2000;

fn part(zip: &mut Zip<'_>, name: &str, most: u64) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    zip.by_name(name).ok()?.take(most + 1).read_to_end(&mut out).ok()?;
    (out.len() as u64 <= most).then_some(out)
}

/// Read a brush or a set, whichever the file is.
pub fn read(bytes: &[u8], fallback: &str) -> Result<Found, String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let (name, folders) = if zip.index_for_name("Brush.archive").is_some() {
        ("Procreate".to_owned(), vec![String::new()])
    } else {
        let said = part(&mut zip, "brushset.plist", LARGEST_SETTINGS).and_then(|b| listed(&b));
        let (name, mut order) = said.unwrap_or_default();
        // What the list leaves out is still there.
        let all = zip.file_names().flatten().filter_map(|n| n.strip_suffix("/Brush.archive").map(str::to_owned));
        let mut all: Vec<String> = all.filter(|n| !n.is_empty() && !n.contains('/')).collect();
        order.retain(|n| all.contains(n));
        all.retain(|n| !order.contains(n));
        all.sort();
        order.append(&mut all);
        let name = name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| fallback.to_owned());
        (name, order.into_iter().take(MOST).map(|n| n + "/").collect())
    };
    let mut found = Found { name, ..Found::default() };
    for folder in &folders {
        let called = if folder.is_empty() { fallback.to_owned() } else { format!("{} {}", found.name, found.brushes.len() + 1) };
        match brush(&mut zip, folder, &called) {
            Ok((brush, notes)) => {
                found.notes.extend(notes.iter().map(|n| format!("{}: {n}", brush.name)));
                found.brushes.push(brush);
            }
            Err(e) => found.notes.push(format!("Left out: {called} ({e})")),
        }
    }
    if found.brushes.is_empty() {
        return Err(found.notes.pop().unwrap_or_else(|| "there are no brushes in it".to_owned()));
    }
    Ok(found)
}

fn brush(zip: &mut Zip<'_>, folder: &str, fallback: &str) -> Result<(Brush, Vec<String>), String> {
    let bytes = part(zip, &format!("{folder}Brush.archive"), LARGEST_SETTINGS).ok_or("its settings cannot be read")?;
    let table = Table::read(&bytes).ok_or("its settings are not of a kind that is known")?;
    let said = Settings::of(&table).ok_or("its settings are not of a kind that is known")?;
    let mut notes = Vec::new();
    let mut b = Brush { spacing: 0.05, hardness: 0.8, ..Brush::default() };
    b.name = said.text("name").map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| fallback.to_owned());

    match part(zip, &format!("{folder}Shape.png"), LARGEST_PICTURE) {
        Some(png) => {
            let mut p = Picture::read(&png)?;
            // White is paint there.
            let over = said.yes("shapeInverted");
            for px in &mut p.px {
                let grey = (0.299 * f32::from(px[0]) + 0.587 * f32::from(px[1]) + 0.114 * f32::from(px[2])) as u8;
                let v = if over { grey } else { 255 - grey };
                *px = [v, v, v, px[3]];
            }
            b.own_tip = Some(Arc::new(OwnTip::from_frames(&b.name, &[p], Cover::Dark, Vec::new())?));
            b.tip = Tip::Own;
        }
        None => notes.push(missing("tip", said.text("bundledShapePath"))),
    }
    let depth = said.share("grainDepth").unwrap_or(1.0);
    if depth > 0.0 {
        match part(zip, &format!("{folder}Grain.png"), LARGEST_PICTURE) {
            Some(png) => {
                let p = Picture::read(&png)?;
                let over = said.yes("textureInverted");
                let paper = Paper::from_picture(&format!("{} grain", b.name), &p, |v| if over { 1.0 - v } else { v })?;
                b.paper = Some(Arc::new(paper));
                (b.grain, b.grain_mode) = (depth, GrainMode::Meld(Meld::Multiply));
                // How large it is at the same number there is not known.
                b.grain_scale = said.number("textureScale").filter(|s| *s > 0.0).map_or(1.0, |s| s.clamp(0.25, 4.0));
            }
            None => {
                if let Some(path) = said.text("bundledGrainPath").filter(|p| !p.to_lowercase().contains("blank")) {
                    notes.push(missing("grain", Some(path)));
                }
            }
        }
    }

    if let Some(s) = said.share("plotSpacing") {
        b.spacing = s.max(0.02);
    }
    if let Some(s) = said.number("maxSize").filter(|s| *s > 0.0) {
        b.size = (240.0 * s).clamp(4.0, 400.0);
    }
    b.scatter = said.share("plotJitter").unwrap_or(0.0);
    b.jitter_angle = if said.yes("shapeRandomise") { 1.0 } else { said.share("shapeScatter").unwrap_or(0.0) };
    if said.number("shapeRotation").is_some_and(|r| r.abs() > 0.5) {
        b.rotation = Rotation::Direction;
    }
    if let Some(n) = said.number("shapeCount").filter(|n| *n >= 1.0) {
        b.count = n.min(16.0) as u32;
    }
    if let Some(r) = said.share("shapeRoundness").filter(|r| *r > 0.02) {
        b.roundness = r;
    }
    if let Some(o) = said.share("maxOpacity").filter(|o| *o > 0.02) {
        b.opacity = o;
    }
    b.size_pressure = said.share("dynamicsPressureSize").unwrap_or(0.0);
    b.flow_pressure = said.share("dynamicsPressureOpacity").unwrap_or(0.0);
    b.jitter_size = said.share("dynamicsJitterSize").unwrap_or(0.0);
    b.jitter_flow = said.share("dynamicsJitterOpacity").unwrap_or(0.0);
    if said.number("blendMode").is_some_and(|m| m != 0.0) {
        notes.push("its blend mode is left out".to_owned());
    }
    if zip.file_names().flatten().any(|n| n.strip_prefix(folder).is_some_and(|n| n.starts_with("Sub") && n.ends_with("/Brush.archive"))) {
        notes.push("the second brush in it is left out".to_owned());
    }
    b.clamp_size();
    Ok((b, notes))
}

fn missing(what: &str, path: Option<String>) -> String {
    let file = path.as_deref().and_then(|p| p.rsplit('/').next()).filter(|p| !p.is_empty());
    match file {
        Some(file) => format!("its {what}, {file}, is Procreate's own and not in the file"),
        None => format!("there is no {what} in the file"),
    }
}

/// The name of a set and the folders of its brushes, in order.
fn listed(bytes: &[u8]) -> Option<(Option<String>, Vec<String>)> {
    if let Some(table) = Table::read(bytes) {
        let Value::Dict(root) = table.get(table.root)? else { return None };
        let of = |key: &str| root.iter().find(|(k, _)| k == key).and_then(|(_, v)| table.get(*v));
        let name = of("name").and_then(Value::text);
        let Some(Value::List(all)) = of("brushes") else { return Some((name, Vec::new())) };
        return Some((name, all.iter().take(MOST).filter_map(|i| table.get(*i)?.text()).collect()));
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let options = roxmltree::ParsingOptions { allow_dtd: true, nodes_limit: 100_000, ..Default::default() };
    let doc = roxmltree::Document::parse_with_options(text, options).ok()?;
    let value = |key: &str| {
        let k = doc.descendants().find(|n| n.has_tag_name("key") && n.text() == Some(key))?;
        k.next_sibling_element()
    };
    let name = value("name").and_then(|n| n.text()).map(str::to_owned);
    let all =
        value("brushes").map(|n| n.children().filter_map(|c| c.text()).map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()).collect());
    Some((name, all.unwrap_or_default()))
}

// ------------------------------------------------- Apple's binary lists

/// An object of the table. Those that hold others say only which.
enum Value {
    Number(f64),
    Yes(bool),
    Text(String),
    /// Which object of an archive is meant.
    Uid(usize),
    List(Vec<usize>),
    Dict(Vec<(String, usize)>),
}

impl Value {
    fn text(self) -> Option<String> {
        if let Value::Text(t) = self { Some(t) } else { None }
    }
}

/// A file of objects. They are read one at a time when they are asked for,
/// so one that refers to itself does no harm.
struct Table<'a> {
    bytes: &'a [u8],
    offsets: Vec<usize>,
    /// How many bytes a reference has.
    wide: usize,
    root: usize,
}

fn big(bytes: &[u8]) -> usize {
    bytes.iter().fold(0usize, |n, b| n << 8 | usize::from(*b))
}

impl<'a> Table<'a> {
    fn read(bytes: &'a [u8]) -> Option<Table<'a>> {
        bytes.starts_with(b"bplist0").then_some(())?;
        let end = bytes.len().checked_sub(32)?;
        let tail = &bytes[end..];
        let (step, wide) = (usize::from(tail[6]), usize::from(tail[7]));
        let (count, root, start) = (big(&tail[8..16]), big(&tail[16..24]), big(&tail[24..32]));
        if !(1..=8).contains(&step) || !(1..=8).contains(&wide) {
            return None;
        }
        let offsets = bytes.get(start..start.checked_add(count.checked_mul(step)?)?)?;
        Some(Table { bytes, offsets: offsets.chunks_exact(step).map(big).collect(), wide, root })
    }

    fn get(&self, i: usize) -> Option<Value> {
        let at = *self.offsets.get(i)?;
        let kind = *self.bytes.get(at)?;
        let (high, low) = (kind >> 4, usize::from(kind & 15));
        let rest = self.bytes.get(at + 1..)?;
        // Those of some length have it in the same byte, or after it.
        let sized = || {
            if low < 15 {
                return Some((low, rest));
            }
            let n = 1usize << (rest.first()? & 3);
            Some((big(rest.get(1..1 + n)?), rest.get(1 + n..)?))
        };
        let refs =
            |n: usize, from: &[u8]| Some(from.get(..n.checked_mul(self.wide)?)?.chunks_exact(self.wide).map(big).collect::<Vec<_>>());
        Some(match high {
            0 if low == 8 || low == 9 => Value::Yes(low == 9),
            1 if low <= 3 => {
                let b = rest.get(..1 << low)?;
                // Only the longest have a sign.
                Value::Number(if low == 3 { big(b) as i64 as f64 } else { big(b) as f64 })
            }
            2 if low == 2 => Value::Number(f64::from(f32::from_be_bytes(rest.get(..4)?.try_into().ok()?))),
            2 if low == 3 => Value::Number(f64::from_be_bytes(rest.get(..8)?.try_into().ok()?)),
            5 => {
                let (n, from) = sized()?;
                Value::Text(String::from_utf8_lossy(from.get(..n)?).into_owned())
            }
            6 => {
                let (n, from) = sized()?;
                let units: Vec<u16> = from.get(..n.checked_mul(2)?)?.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
                Value::Text(String::from_utf16_lossy(&units))
            }
            8 if low < 8 => Value::Uid(big(rest.get(..low + 1)?)),
            10 => {
                let (n, from) = sized()?;
                Value::List(refs(n, from)?)
            }
            13 => {
                let (n, from) = sized()?;
                let all = refs(n.checked_mul(2)?, from)?;
                let (keys, values) = all.split_at(n);
                let key = |i: &usize| self.get_text(*i).unwrap_or_default();
                Value::Dict(keys.iter().map(key).zip(values.iter().copied()).collect())
            }
            _ => return None,
        })
    }

    /// A text, and nothing else, so that keys cannot lead round in a circle.
    fn get_text(&self, i: usize) -> Option<String> {
        let kind = *self.bytes.get(*self.offsets.get(i)?)?;
        matches!(kind >> 4, 5 | 6).then(|| self.get(i))?.and_then(Value::text)
    }
}

/// The settings of a brush: the object an archive is about.
struct Settings<'a> {
    table: &'a Table<'a>,
    objects: Vec<usize>,
    main: Vec<(String, usize)>,
}

impl<'a> Settings<'a> {
    fn of(table: &'a Table<'a>) -> Option<Settings<'a>> {
        let Value::Dict(root) = table.get(table.root)? else { return None };
        let of = |all: &[(String, usize)], key: &str| all.iter().find(|(k, _)| k == key).and_then(|(_, v)| table.get(*v));
        let Value::List(objects) = of(&root, "$objects")? else { return None };
        let first = match of(&root, "$top") {
            Some(Value::Dict(top)) => match of(&top, "root") {
                Some(Value::Uid(i)) => i,
                _ => 1,
            },
            _ => 1,
        };
        let Value::Dict(main) = table.get(*objects.get(first)?)? else { return None };
        Some(Settings { table, objects, main })
    }

    fn get(&self, key: &str) -> Option<Value> {
        let (_, v) = self.main.iter().find(|(k, _)| k == key)?;
        match self.table.get(*v)? {
            Value::Uid(i) => self.table.get(*self.objects.get(i)?),
            value => Some(value),
        }
    }

    fn text(&self, key: &str) -> Option<String> {
        self.get(key)?.text().filter(|t| t != "$null")
    }

    fn number(&self, key: &str) -> Option<f32> {
        match self.get(key)? {
            Value::Number(n) if n.is_finite() => Some(n as f32),
            Value::Yes(y) => Some(f32::from(u8::from(y))),
            _ => None,
        }
    }

    fn share(&self, key: &str) -> Option<f32> {
        self.number(key).map(|n| n.clamp(0.0, 1.0))
    }

    fn yes(&self, key: &str) -> bool {
        self.number(key).is_some_and(|n| n != 0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Just enough of a writer: objects one after the other.
    #[derive(Default)]
    struct Maker(Vec<Vec<u8>>);

    impl Maker {
        fn put(&mut self, b: Vec<u8>) -> u8 {
            self.0.push(b);
            self.0.len() as u8 - 1
        }
        fn head(kind: u8, n: usize) -> Vec<u8> {
            if n < 15 { vec![kind << 4 | n as u8] } else { vec![kind << 4 | 15, 0x10, n as u8] }
        }
        fn text(&mut self, t: &str) -> u8 {
            let mut b;
            if t.is_ascii() {
                b = Self::head(5, t.len());
                b.extend(t.bytes());
            } else {
                let units: Vec<u16> = t.encode_utf16().collect();
                b = Self::head(6, units.len());
                b.extend(units.iter().flat_map(|u| u.to_be_bytes()));
            }
            self.put(b)
        }
        fn real(&mut self, v: f32) -> u8 {
            self.put([&[0x22][..], &v.to_be_bytes()].concat())
        }
        fn list(&mut self, all: &[u8]) -> u8 {
            self.put([Self::head(10, all.len()), all.to_vec()].concat())
        }
        fn dict(&mut self, all: &[(&str, u8)]) -> u8 {
            let keys: Vec<u8> = all.iter().map(|(k, _)| self.text(k)).collect();
            self.put([Self::head(13, all.len()), keys, all.iter().map(|a| a.1).collect()].concat())
        }
        fn done(self, root: u8) -> Vec<u8> {
            let mut out = b"bplist00".to_vec();
            let mut offsets = Vec::new();
            for o in &self.0 {
                offsets.extend((out.len() as u16).to_be_bytes());
                out.extend(o);
            }
            let start = out.len() as u64;
            out.extend(&offsets);
            out.extend([0, 0, 0, 0, 0, 0, 2, 1]);
            for n in [self.0.len() as u64, u64::from(root), start] {
                out.extend(n.to_be_bytes());
            }
            out
        }
    }

    fn archive(name: &str, settings: &[(&str, f32)]) -> Vec<u8> {
        let mut m = Maker::default();
        let (null, name) = (m.text("$null"), m.text(name));
        let to_name = m.put(vec![0x80, 2]);
        let yes = m.put(vec![0x09]);
        let mut all = vec![("name", to_name), ("shapeRandomise", yes)];
        let numbers: Vec<u8> = settings.iter().map(|(_, v)| m.real(*v)).collect();
        all.extend(settings.iter().map(|(k, _)| *k).zip(numbers));
        let main = m.dict(&all);
        let objects = m.list(&[null, main, name]);
        let to_main = m.put(vec![0x80, 1]);
        let top = m.dict(&[("root", to_main)]);
        let root = m.dict(&[("$top", top), ("$objects", objects)]);
        m.done(root)
    }

    /// White in the left half, black in the right.
    fn half() -> Vec<u8> {
        let mut out = Vec::new();
        let p = image::GrayImage::from_fn(32, 32, |x, _| image::Luma([if x < 16 { 255 } else { 0 }]));
        p.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
        out
    }

    fn zipped(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in files {
            z.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap().into_inner()
    }

    #[test]
    fn a_brush_comes_in_with_its_tip_and_settings() {
        let settings =
            [("plotSpacing", 0.3), ("dynamicsPressureSize", 0.7), ("grainDepth", 0.4), ("maxSize", 0.25), ("plotJitter", f32::NAN)];
        let file = zipped(&[("Brush.archive", archive("Żuk 1", &settings)), ("Shape.png", half()), ("Grain.png", half())]);
        let found = read(&file, "file").unwrap();
        let b = &found.brushes[0];
        assert_eq!((found.brushes.len(), &*b.name, b.tip), (1, "Żuk 1", Tip::Own));
        assert!(found.notes.is_empty(), "{:?}", found.notes);
        assert_eq!((b.spacing, b.size_pressure, b.grain, b.scatter, b.jitter_angle), (0.3, 0.7, 0.4, 0.0, 1.0));
        // White stands high, and is paint.
        assert!(b.paper.as_ref().unwrap().sample(8.0, 8.0, 1.0) > 0.9);
        let mut dab = b.clone();
        (dab.size, dab.jitter_angle, dab.grain) = (60.0, 0.0, 0.0);
        let mut doc = crate::document::Document::new(1, "t", 100, 100, None);
        let params = crate::brush::StrokeParams {
            brush: Brush { size_pressure: 0.0, ..dab },
            color: crate::color::Rgba::BLACK,
            zoom: 1.0,
            seed: 1,
            erase: false,
            clone_source: None,
            symmetry: Vec::new(),
        };
        crate::brush::stroke::paint_path(&mut doc, params, &[crate::brush::RawSample::new(50.0, 50.0, 1.0, 0.0)]);
        let at = |x: i32| doc.active_layer().pixels.get(x, 50)[3];
        assert!(at(35) > 60_000 && at(65) < 1000, "{} {}", at(35), at(65));
    }

    #[test]
    fn a_set_keeps_its_name_and_order() {
        let xml = "<?xml version=\"1.0\"?><!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">
            <plist version=\"1.0\"><dict><key>name</key><string>Ink &amp; co</string>
            <key>brushes</key><array><string>B</string><string>gone</string><string>A</string></array></dict></plist>";
        let mut m = Maker::default();
        let (name, a, b) = (m.text("Ink & co"), m.text("A"), m.text("B"));
        let all = m.list(&[b, a]);
        let root = m.dict(&[("name", name), ("brushes", all)]);
        for list in [xml.as_bytes().to_vec(), m.done(root)] {
            let file = zipped(&[
                ("A/Brush.archive", archive("one", &[])),
                ("B/Brush.archive", archive("two", &[])),
                ("B/Sub01/Brush.archive", archive("under", &[])),
                ("C/Brush.archive", archive("three", &[])),
                ("D/Brush.archive", b"nothing".to_vec()),
                ("brushset.plist", list),
            ]);
            let found = read(&file, "file").unwrap();
            let names: Vec<&str> = found.brushes.iter().map(|b| &*b.name).collect();
            assert_eq!((&*found.name, names), ("Ink & co", vec!["two", "one", "three"]));
            // One has no tip, one a second brush, and one cannot be read.
            assert_eq!(found.notes.len(), 5, "{:?}", found.notes);
        }
    }

    #[test]
    fn broken_settings_are_refused() {
        let good = archive("x", &[("plotSpacing", 0.5)]);
        for n in 0..good.len() {
            let _ = Table::read(&good[..n]).and_then(|t| Settings::of(&t).and_then(|s| s.text("name")));
            for v in [0, 0x5f, 0xaf, 0xdf, 255] {
                let mut bad = good.clone();
                bad[n] = v;
                let _ = Table::read(&bad).and_then(|t| Settings::of(&t).and_then(|s| s.text("name")));
            }
        }
        assert!(read(b"PK", "x").is_err());
        assert!(read(&zipped(&[("other", Vec::new())]), "x").is_err());
    }
}
