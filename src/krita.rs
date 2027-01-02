//! Krita's brushes: single presets (`.kpp`) and bundles of them. A preset
//! is a small picture that carries the settings of one of Krita's engines;
//! they are turned into the settings of ours that come closest.

use crate::brush::own::{Cover, OwnTip, Paper, Picture};
use crate::brush::sets::Found;
use crate::brush::{
    Aim, Brush, Crossing, EngineKind, GrainMode, Link, Mark, Meld, Paints, Push, Rotation, ScatterWay, Second, Sensor, SketchMode, Spread,
    Tip, TipColour, Tones, Touch,
};
use crate::curve::Curve;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// No file within a bundle is read beyond this.
const LARGEST_FILE: u64 = 64 << 20;

fn limited(r: impl Read) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    r.take(LARGEST_FILE).read_to_end(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

fn stem(path: &Path) -> String {
    path.file_stem().and_then(|n| n.to_str()).unwrap_or("Brushes").replace('_', " ")
}

/// Read a bundle or a single preset, whichever the file is.
pub fn read(path: &Path) -> Result<Found, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let mut stock = Stock::default();
    if bytes.starts_with(b"PK") {
        return read_bundle(&bytes, &stem(path), stock);
    }
    // What it needs may lie beside it, as in Krita's own folders.
    for folder in path.ancestors().skip(1).take(2) {
        stock.folders.push(folder.to_owned());
    }
    let (brush, notes) = read_preset(&bytes, &stem(path), &mut stock)?;
    Ok(Found { name: "Krita".to_owned(), brushes: vec![brush], notes })
}

pub fn read_bundle(bytes: &[u8], fallback: &str, mut stock: Stock) -> Result<Found, String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let mut presets: Vec<(String, Vec<u8>)> = Vec::new();
    let mut found = Found { name: fallback.to_owned(), ..Default::default() };
    for i in 0..zip.len() {
        let Ok(file) = zip.by_index(i) else { continue };
        let Ok(name) = file.name().map(|n| n.into_owned()) else { continue };
        let (folder, file_name) = name.rsplit_once('/').unwrap_or(("", &name));
        let kind = folder.rsplit('/').next().unwrap_or_default();
        if file_name.is_empty() {
            continue;
        }
        match kind {
            "paintoppresets" if file_name.ends_with(".kpp") => presets.push((file_name.to_owned(), limited(file)?)),
            "brushes" | "patterns" => {
                let data = limited(file)?;
                stock.files.insert(key(file_name), data);
            }
            "" if file_name == "meta.xml" => {
                let text = String::from_utf8_lossy(&limited(file)?).into_owned();
                let title = roxmltree::Document::parse(&text).ok().and_then(|d| {
                    let title = d.descendants().find(|n| n.tag_name().name() == "title")?;
                    Some(title.text()?.trim().to_owned())
                });
                found.name = title.filter(|t| !t.is_empty()).unwrap_or(found.name);
            }
            _ => {}
        }
    }
    if presets.is_empty() {
        return Err("there are no brushes in it".to_owned());
    }
    presets.sort();
    let mut left: Vec<(String, Vec<String>)> = Vec::new();
    for (file, bytes) in presets {
        let name = file.trim_end_matches(".kpp").replace('_', " ");
        match read_preset(&bytes, &name, &mut stock) {
            Ok((brush, notes)) => {
                found.notes.extend(notes.iter().map(|n| format!("{}: {n}", brush.name)));
                found.brushes.push(brush);
            }
            // Those that fail for the same reason are told of together.
            Err(why) => match left.iter_mut().find(|l| l.0 == why) {
                Some(l) => l.1.push(name),
                None => left.push((why, vec![name])),
            },
        }
    }
    found.notes.extend(left.into_iter().map(|(why, names)| format!("Left out: {} ({why})", names.join(", "))));
    Ok(found)
}

// -------------------------------------------------- tips and patterns

/// Where the tips and patterns that presets name are to be found.
#[derive(Default)]
pub struct Stock {
    files: HashMap<String, Vec<u8>>,
    folders: Vec<PathBuf>,
    /// Krita's own, if it is on this machine: read when first needed.
    elsewhere: Option<Vec<PathBuf>>,
    tips: HashMap<String, Result<Ready, String>>,
    papers: HashMap<String, Option<Arc<Paper>>>,
}

#[derive(Clone)]
struct Ready {
    tip: Arc<OwnTip>,
    size: f32,
    /// It has colours that the preset may or may not use.
    coloured: bool,
}

fn key(name: &str) -> String {
    name.rsplit(['/', '\\']).next().unwrap_or(name).to_lowercase()
}

/// The folders where Krita keeps what it came with and what was added.
fn krita_folders() -> Vec<PathBuf> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let mut out = Vec::new();
    let home = var("HOME");
    if cfg!(windows) {
        out.extend(var("APPDATA").map(|d| d.join("krita")));
        out.extend(var("ProgramFiles").map(|d| d.join("Krita (x64)/share/krita")));
    } else if cfg!(target_os = "macos") {
        out.extend(home.map(|d| d.join("Library/Application Support/krita")));
        out.push("/Applications/krita.app/Contents/Resources/krita".into());
    } else {
        out.extend(var("XDG_DATA_HOME").or(home.map(|d| d.join(".local/share"))).map(|d| d.join("krita")));
        out.push("/usr/share/krita".into());
    }
    out
}

impl Stock {
    /// The bytes of a tip or a pattern, by the name of its file.
    fn find(&mut self, name: &str) -> Option<Vec<u8>> {
        let wanted = key(name);
        if wanted.is_empty() {
            return None;
        }
        if let Some(data) = self.files.get(&wanted) {
            return Some(data.clone());
        }
        // Some presets have lost the end of the name.
        if wanted.ends_with('.')
            && let Some(data) = self.files.iter().filter(|(k, _)| k.starts_with(&wanted)).min_by_key(|(k, _)| (*k).clone())
        {
            return Some(data.1.clone());
        }
        let plain = Path::new(name).file_name()?;
        let inside = |folder: &PathBuf| {
            let places = [folder.join(plain), folder.join("brushes").join(plain), folder.join("patterns").join(plain)];
            places.into_iter().find_map(|p| limited(std::fs::File::open(p).ok()?).ok())
        };
        if let Some(data) = self.folders.iter().find_map(inside) {
            return Some(data);
        }
        let folders = self.elsewhere.get_or_insert_with(krita_folders).clone();
        if let Some(data) = folders.iter().find_map(inside) {
            return Some(data);
        }
        let mut bundles: Vec<PathBuf> = folders
            .iter()
            .flat_map(|f| [f.clone(), f.join("bundles")])
            .filter_map(|f| std::fs::read_dir(f).ok())
            .flat_map(|d| d.flatten().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "bundle"))
            .collect();
        bundles.sort();
        let data = bundles.into_iter().find_map(|path| {
            let mut zip = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(path).ok()?)).ok()?;
            let at = (0..zip.len()).find(|i| zip.name_for_index(*i).is_some_and(|n| n.is_ok_and(|n| key(&n) == wanted)))?;
            limited(zip.by_index(at).ok()?).ok()
        })?;
        self.files.insert(wanted, data.clone());
        Some(data)
    }

    /// A tip that is a picture. `way` is what its colours are for, and
    /// `look` how its greys are changed first.
    fn tip(&mut self, name: &str, way: TipColour, look: [f32; 3]) -> Result<Ready, String> {
        let cached = format!("{}/{way:?}/{look:?}", key(name));
        if let Some(tip) = self.tips.get(&cached) {
            return tip.clone();
        }
        let made =
            self.find(name).ok_or_else(|| format!("its tip “{name}” is not there")).and_then(|data| make_tip(&data, name, way, look));
        self.tips.insert(cached, made.clone());
        made
    }
}

fn make_tip(data: &[u8], name: &str, way: TipColour, look: [f32; 3]) -> Result<Ready, String> {
    let plain = name.rsplit_once('.').map_or(name, |n| n.0).replace('_', " ");
    let lower = name.to_lowercase();
    let (mut pictures, ranks, grey) = if lower.ends_with(".svg") {
        let doc = crate::io::read_drawing(&String::from_utf8_lossy(data), &plain)?;
        (vec![Picture::of(&doc)], Vec::new(), false)
    } else if data.starts_with(b"\x89PNG") {
        let p = Picture::read(data)?;
        let grey = p.is_grey();
        (vec![p], Vec::new(), grey)
    } else {
        let pipe = match crate::gimp::read_gbr(data) {
            Ok((brush, _)) => crate::gimp::Pipe { name: String::new(), brushes: vec![brush], ranks: Vec::new() },
            Err(e) => crate::gimp::read_gih(data).map_err(|_| e)?,
        };
        let grey = pipe.brushes[0].grey;
        (pipe.brushes.into_iter().map(|b| b.picture).collect(), pipe.ranks, grey)
    };
    let size = pictures.iter().map(|p| p.w.max(p.h)).max().unwrap_or(1) as f32;
    let coloured = !grey && way != TipColour::Paint;
    if coloured && way == TipColour::Light {
        pictures.iter_mut().for_each(|p| relight(p, look));
    }
    let cover = if coloured { Cover::Solid } else { Cover::Dark };
    Ok(Ready { tip: Arc::new(OwnTip::from_frames(&plain, &pictures, cover, ranks)?), size, coloured })
}

/// Change a picture's greys: what counts as the middle, then how bright
/// that is and how steeply it goes to either side.
fn relight(p: &mut Picture, [middle, brightness, contrast]: [f32; 3]) {
    if middle == 127.0 && brightness == 0.0 && contrast == 0.0 {
        return;
    }
    let to = if brightness > 0.0 { 127.0 + 128.0 * brightness } else { 127.0 * (1.0 + brightness) };
    let steep = if contrast > 0.0 { 1.0 / (1.0 - contrast.min(0.99)) } else { 1.0 + contrast };
    let (low, high) = (to * steep / middle.max(1.0), (255.0 - to) * steep / (255.0 - middle).max(1.0));
    for c in &mut p.px {
        let g = 0.299 * c[0] as f32 + 0.587 * c[1] as f32 + 0.114 * c[2] as f32;
        let g = (to + (g - middle) * if g >= middle { high } else { low }).clamp(0.0, 255.0) as u8;
        *c = [g, g, g, c[3]];
    }
}

// ------------------------------------------------------------ presets

/// The texts a PNG carries, by their names.
fn png_texts(bytes: &[u8]) -> Result<HashMap<String, Vec<u8>>, String> {
    let mut rest = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n").ok_or("it is not a preset of Krita's")?;
    let mut out = HashMap::new();
    let inflate = |data: &[u8]| limited(flate2::read::ZlibDecoder::new(data)).ok();
    while let Some((head, after)) = rest.split_first_chunk::<8>() {
        let size = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let Some(data) = after.get(..size) else { break };
        rest = after.get(size + 4..).unwrap_or_default();
        let Some(end) = data.iter().position(|b| *b == 0) else { continue };
        let (name, data) = (String::from_utf8_lossy(&data[..end]).into_owned(), &data[end + 1..]);
        let text = match &head[4..] {
            b"tEXt" => Some(data.to_vec()),
            b"zTXt" => data.get(1..).and_then(inflate),
            b"iTXt" => {
                // Whether it is packed, how, its language and its name there.
                let skip = data.get(2..).and_then(|d| {
                    let mut ends = d.iter().enumerate().filter(|(_, b)| **b == 0).map(|(i, _)| i);
                    d.get(ends.nth(1)? + 1..)
                });
                skip.and_then(|d| if data[0] == 1 { inflate(d) } else { Some(d.to_vec()) })
            }
            _ => None,
        };
        out.extend(text.map(|t| (name, t)));
    }
    Ok(out)
}

fn text_of(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| e.into_bytes().into_iter().map(char::from).collect())
}

fn parse(text: &str) -> Result<roxmltree::Document<'_>, String> {
    let options = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
    roxmltree::Document::parse_with_options(text, options).map_err(|e| e.to_string())
}

/// A brush, and what of it there was no way to have.
pub fn read_preset(bytes: &[u8], fallback: &str, stock: &mut Stock) -> Result<(Brush, Vec<String>), String> {
    let text = png_texts(bytes)?.remove("preset").ok_or("it is not a preset of Krita's")?;
    let text = text_of(text);
    let doc = parse(&text)?;
    let root = doc.root_element();
    let mut map = HashMap::new();
    for n in root.descendants().filter(|n| n.is_element()) {
        match n.tag_name().name() {
            "param" => {
                if let Some(name) = n.attribute("name") {
                    map.insert(name.to_owned(), n.text().unwrap_or_default().trim().to_owned());
                }
            }
            // Newer ones bring what they need along.
            "resource" => {
                let file = n.attribute("filename").map(key);
                let data = n.text().and_then(crate::base64::decode);
                if let (Some(file), Some(data)) = (file.filter(|f| !f.is_empty()), data.filter(|d| !d.is_empty())) {
                    stock.files.insert(file, data);
                }
            }
            _ => {}
        }
    }
    let name = root.attribute("name").filter(|n| !n.trim().is_empty()).unwrap_or(fallback);
    let p = Params { map: &map, prefix: "" };
    let engine = root.attribute("paintopid").or_else(|| p.get("paintop")).unwrap_or_default();
    let mut notes = Vec::new();
    let mut brush = match engine {
        "paintbrush" => stamp(p, stock, &mut notes),
        "colorsmudge" => smudge(p, stock, &mut notes),
        "sketchbrush" => sketch(p, stock, &mut notes),
        "hairybrush" => hairs(p, stock, &mut notes),
        "spraybrush" => spray(p, stock, &mut notes),
        "roundmarker" => marker(p),
        "duplicate" => Brush { engine: EngineKind::Clone, ..stamp(p, stock, &mut notes) },
        "filter" if p.get("Filter/id").is_some_and(|id| id.contains("blur")) => {
            Brush { engine: EngineKind::Blur, strength: 0.6, ..stamp(p, stock, &mut notes) }
        }
        "filter" if p.get("Filter/id").is_some_and(|id| id.contains("sharp")) => {
            Brush { engine: EngineKind::Sharpen, strength: 0.5, ..stamp(p, stock, &mut notes) }
        }
        "filter" if p.get("Filter/id").is_some_and(|id| matches!(id, "dodge" | "burn" | "desaturate")) => {
            let id = p.get("Filter/id").unwrap_or_default();
            let setting = |name: &str| {
                let text = p.get("Filter/configuration")?;
                let doc = roxmltree::Document::parse(text).ok()?;
                let node = doc.descendants().find(|n| n.attribute("name") == Some(name))?;
                node.text()?.trim().parse::<f32>().ok()
            };
            Brush {
                engine: EngineKind::Retouch,
                touch: match id {
                    "dodge" => Touch::Lighten,
                    "burn" => Touch::Darken,
                    _ => Touch::Dull,
                },
                tones: match setting("type").unwrap_or(1.0) as i32 {
                    0 => Tones::Shadows,
                    2 => Tones::Lights,
                    _ => Tones::Middle,
                },
                opacity: if id == "desaturate" { 1.0 } else { (setting("exposure").unwrap_or(50.0) / 100.0).clamp(0.0, 1.0) },
                ..stamp(p, stock, &mut notes)
            }
        }
        "filter" => return Err("brushes that paint with a filter other than blurring, sharpening, dodging and burning".to_owned()),
        "hatchingbrush" => hatching(p, stock, &mut notes),
        "curvebrush" => curves(p, stock, &mut notes),
        "deformbrush" => deform(p, &mut notes)?,
        "gridbrush" => grid(p),
        "particlebrush" => particles(p),
        "dynabrush" => return Err("dynamic brushes".to_owned()),
        "experimentbrush" => outline(p, &mut notes),
        "tangentnormal" => normals(p, stock, &mut notes),
        other => return Err(format!("an engine called “{other}”")),
    };
    brush.name = name.trim_end_matches(".kpp").replace('_', " ").trim().to_owned();
    brush.smoothing = Brush::default().smoothing;
    match p.get("CompositeOp").unwrap_or("normal") {
        "erase" => brush.erase = true,
        other => brush.blend = blend_of(other),
    }
    brush.erase |= p.yes("EraserMode").unwrap_or(false);
    brush.clamp_size();
    Ok((brush, notes))
}

/// What Krita calls a blend mode.
pub fn blend_of(name: &str) -> crate::blend::BlendMode {
    use crate::blend::BlendMode as B;
    match name {
        "dissolve" => B::Dissolve,
        "grain_extract" => B::GrainExtract,
        "grain_merge" => B::GrainMerge,
        "multiply" => B::Multiply,
        "screen" => B::Screen,
        "overlay" => B::Overlay,
        "darken" => B::Darken,
        "lighten" => B::Lighten,
        "dodge" | "color_dodge" => B::ColorDodge,
        "burn" | "color_burn" => B::ColorBurn,
        "hard_light" => B::HardLight,
        "soft_light" | "soft_light_svg" => B::SoftLight,
        "diff" | "difference" => B::Difference,
        "exclusion" => B::Exclusion,
        "add" | "linear_dodge" => B::Add,
        "subtract" => B::Subtract,
        "divide" => B::Divide,
        "linear_burn" => B::LinearBurn,
        "linear light" | "linear_light" => B::LinearLight,
        "vivid_light" => B::VividLight,
        "pin_light" => B::PinLight,
        "hard mix" | "hard_mix" | "hard_mix_photoshop" => B::HardMix,
        "darker color" => B::DarkerColor,
        "lighter color" => B::LighterColor,
        "hue" => B::Hue,
        "saturation" => B::Saturation,
        "color" => B::Color,
        "luminize" | "luminosity" => B::Luminosity,
        _ => B::Normal,
    }
}

fn meld_of(name: &str) -> Meld {
    match name {
        "darken" => Meld::Darken,
        "overlay" => Meld::Overlay,
        "dodge" => Meld::Dodge,
        "burn" => Meld::Burn,
        "linear_dodge" => Meld::LinearDodge,
        "linear_burn" => Meld::LinearBurn,
        "hard_mix_photoshop" | "hard_mix" => Meld::HardMix,
        "hard_mix_softer_photoshop" => Meld::SoftMix,
        "subtract" => Meld::Subtract,
        _ => Meld::Multiply,
    }
}

/// The settings of a preset, or of the second brush within one.
#[derive(Clone, Copy)]
struct Params<'a> {
    map: &'a HashMap<String, String>,
    prefix: &'static str,
}

/// One of Krita's settings that the pen can change.
struct Opt {
    strength: f32,
    sensors: Vec<Sensed>,
}

struct Sensed {
    /// `None` for which way the pen leans.
    from: Option<Sensor>,
    curve: Curve,
    span: f32,
    again: bool,
    /// Degrees that are added to a direction.
    offset: f32,
    /// What it is counted in, if that is dabs.
    dabs: bool,
}

impl<'a> Params<'a> {
    fn get(&self, name: &str) -> Option<&'a str> {
        let v = if self.prefix.is_empty() { self.map.get(name) } else { self.map.get(&format!("{}{name}", self.prefix)) };
        v.map(|v| &**v).filter(|v| !v.is_empty())
    }

    fn yes(&self, name: &str) -> Option<bool> {
        self.get(name).map(|v| v == "true" || v == "1")
    }

    fn num(&self, name: &str) -> Option<f32> {
        self.get(name).and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite())
    }

    /// A setting, if it is in use.
    fn opt(&self, name: &str) -> Option<Opt> {
        if self.yes(&format!("Pressure{name}")) != Some(true) { None } else { Some(self.always(name)) }
    }

    /// One that is always in use.
    fn always(&self, name: &str) -> Opt {
        let of = |what: &str| format!("{name}{what}");
        let strength = self.num(&of("Value")).unwrap_or(1.0);
        let mut sensors = Vec::new();
        if self.yes(&of("UseCurve")) != Some(false) {
            let same = self.get(&of("commonCurve")).filter(|_| self.yes(&of("UseSameCurve")).unwrap_or(true)).map(curve_of);
            sensors = self.get(&of("Sensor")).map(|text| sensors_of(text, same.as_ref())).unwrap_or_default();
        }
        Opt { strength, sensors }
    }
}

/// `x,y;x,y;`, perhaps with more after the numbers.
fn curve_of(text: &str) -> Curve {
    let point = |p: &str| {
        let mut n = p.split(',').map(|v| v.trim().parse::<f32>());
        Some([n.next()?.ok()?, n.next()?.ok()?])
    };
    Curve::new(text.split(';').filter_map(point).collect())
}

fn sensors_of(text: &str, same: Option<&Curve>) -> Vec<Sensed> {
    let Ok(doc) = parse(text) else { return Vec::new() };
    let root = doc.root_element();
    let nodes: Vec<_> = if root.attribute("id") == Some("sensorslist") {
        root.children().filter(|n| n.tag_name().name() == "ChildSensor").collect()
    } else {
        vec![root]
    };
    let one = |n: roxmltree::Node<'_, '_>| {
        let num = |name: &str| n.attribute(name).and_then(|v| v.parse::<f32>().ok());
        let mut curve = match same {
            Some(c) => c.clone(),
            None => n.children().find(|c| c.tag_name().name() == "curve").and_then(|c| c.text()).map(curve_of).unwrap_or_default(),
        };
        let mut span = 200.0;
        let mut offset = 0.0;
        let id = n.attribute("id")?;
        let from = match id {
            "pressure" | "pressurein" => Some(Sensor::Pressure),
            "fuzzy" => Some(Sensor::Chance),
            "fuzzystroke" => Some(Sensor::StrokeChance),
            "speed" => Some(Sensor::Speed),
            "drawingangle" => {
                offset = num("angleOffset").unwrap_or(0.0);
                Some(Sensor::Direction)
            }
            // Krita's is 1 for a pen that stands upright.
            "declination" | "xtilt" | "ytilt" => {
                curve = Curve::new(curve.points().iter().map(|p| [1.0 - p[0], p[1]]).collect());
                Some(Sensor::Tilt)
            }
            "time" => {
                span = num("duration").unwrap_or(30.0) / 1000.0;
                Some(Sensor::Time)
            }
            "distance" | "fade" => {
                span = num("length").unwrap_or(30.0);
                Some(Sensor::Distance)
            }
            "ascension" => None,
            _ => return None,
        };
        let again = n.attribute("periodic").is_some_and(|v| v == "1" || v == "true");
        Some(Sensed { from, curve, span, again, offset, dabs: id == "fade" })
    };
    nodes.into_iter().filter_map(one).collect()
}

impl Opt {
    /// Lead what the setting listens to to an aim of the brush.
    fn link(&self, brush: &mut Brush, to: Aim) {
        for s in &self.sensors {
            let Some(from) = s.from else { continue };
            // What the simple settings can say, they do.
            if from == Sensor::Pressure
                && let Some([low, high]) = s.curve.straight()
                && high == 1.0
            {
                let plain = match to {
                    Aim::Size => &mut brush.size_pressure,
                    Aim::Flow => &mut brush.flow_pressure,
                    _ => &mut 1.0,
                };
                if *plain == 0.0 {
                    *plain = 1.0 - low;
                    continue;
                }
            }
            let span = if s.dabs { s.span * brush.spacing * brush.size } else { s.span };
            brush.links.push(Link { from, to, curve: s.curve.clone(), amount: 1.0, span, again: s.again });
        }
    }

    /// The same for what it moves to either side.
    fn shift(&self, brush: &mut Brush, to: Aim) {
        for s in &self.sensors {
            if let Some(from) = s.from {
                let amount = self.strength.clamp(0.0, 1.0);
                brush.links.push(Link { from, to, curve: s.curve.clone(), amount, span: s.span, again: s.again });
            }
        }
    }
}

// ---------------------------------------------------------- the engines

/// The brush engine most presets use: dabs of a tip along the stroke.
fn stamp(p: Params<'_>, stock: &mut Stock, notes: &mut Vec<String>) -> Brush {
    let mut b = tip(p, stock, notes);
    if let Some(size) = p.opt("Size") {
        b.size *= size.strength;
        size.link(&mut b, Aim::Size);
    }
    let (opacity, flow) = (p.always("Opacity"), p.always("Flow"));
    if p.get("PaintOpAction") == Some("1") {
        // Dabs build up on one another, and only the opacity counts.
        b.flow = opacity.strength.clamp(0.0, 1.0);
        opacity.link(&mut b, Aim::Flow);
    } else {
        b.flow = flow.strength.clamp(0.0, 1.0);
        flow.link(&mut b, Aim::Flow);
        b.opacity = opacity.strength.clamp(0.0, 1.0);
        opacity.link(&mut b, Aim::Opacity);
    }
    if let Some(ratio) = p.opt("Ratio") {
        b.roundness = (b.roundness * ratio.strength).clamp(0.03, 1.0);
        ratio.link(&mut b, Aim::Roundness);
    }
    if let Some(turn) = p.opt("Rotation").filter(|t| t.strength > 0.0) {
        rotation(&mut b, &turn);
    }
    if let Some(soft) = p.opt("Softness") {
        b.hardness *= soft.strength.clamp(0.0, 1.0);
        soft.link(&mut b, Aim::Hardness);
    }
    if let Some(gaps) = p.opt("Spacing") {
        b.spacing *= gaps.strength;
        gaps.link(&mut b, Aim::Spacing);
    }
    if let Some(scatter) = p.opt("Scatter") {
        b.scatter = scatter.strength.max(0.0);
        scatter.link(&mut b, Aim::Scatter);
        b.scatter_way = match (p.yes("Scattering/AxisX").unwrap_or(true), p.yes("Scattering/AxisY").unwrap_or(true)) {
            (true, false) => ScatterWay::Along,
            (false, true) => ScatterWay::Across,
            _ => ScatterWay::Around,
        };
    }
    if let Some(sharp) = p.opt("Sharpness") {
        // The sharper, the less paint it takes for a pixel to be whole.
        b.cut = (1.0 - sharp.strength).clamp(0.02, 0.98);
        sharp.link(&mut b, Aim::Edge);
    }
    if p.opt("Mirror").is_some() {
        b.flip = ["HorizontalMirrorEnabled", "VerticalMirrorEnabled"].map(|n| p.yes(n).unwrap_or(false));
    }
    for (name, to) in [("h", Aim::Hue), ("s", Aim::Saturation), ("v", Aim::Brightness)] {
        if let Some(o) = p.opt(name) {
            o.shift(&mut b, to);
        }
    }
    if p.yes("PaintOpSettings/isAirbrushing") == Some(true) {
        (b.hold, b.rate) = (true, p.num("PaintOpSettings/rate").unwrap_or(20.0).clamp(1.0, 200.0));
    } else if p.yes("AirbrushOption/isAirbrushing") == Some(true) {
        (b.hold, b.rate) = (true, (1000.0 / p.num("AirbrushOption/rate").unwrap_or(50.0).max(1.0)).clamp(1.0, 200.0));
    }
    texture(&mut b, p, stock, notes);
    if p.prefix.is_empty() && p.yes("MaskingBrush/Enabled") == Some(true) {
        let inner = Params { prefix: "MaskingBrush/Preset/", ..p };
        let brush = Brush { name: "Second brush".to_owned(), ..stamp(inner, stock, notes) };
        let beside = p.yes("MaskingBrush/UseMasterSize").unwrap_or(true);
        let scale = p.num("MaskingBrush/MasterSizeCoeff").filter(|_| beside).unwrap_or(brush.size / b.size.max(0.1));
        let meld = meld_of(p.get("MaskingBrush/MaskingCompositeOp").unwrap_or("multiply"));
        b.second = Some(Box::new(Second { brush, meld, scale }));
    }
    b
}

fn rotation(b: &mut Brush, turn: &Opt) {
    for s in &turn.sensors {
        match s.from {
            Some(Sensor::Direction) => {
                b.rotation = Rotation::Direction;
                b.angle += s.offset;
            }
            None => b.rotation = Rotation::Tilt,
            Some(Sensor::Chance) if s.curve.is_plain() => b.jitter_angle = turn.strength.clamp(0.0, 1.0),
            Some(from) => {
                let amount = turn.strength.clamp(0.0, 1.0);
                b.links.push(Link { from, to: Aim::Angle, curve: s.curve.clone(), amount, span: s.span, again: s.again });
            }
        }
    }
}

/// A brush with the tip that the preset describes, and nothing else yet.
fn tip(p: Params<'_>, stock: &mut Stock, notes: &mut Vec<String>) -> Brush {
    let mut b = Brush { hardness: 1.0, spread: Spread::Reach, ..Default::default() };
    let Some(text) = p.get("brush_definition") else { return b };
    let Ok(doc) = parse(text) else { return b };
    let root = doc.root_element();
    let num = |n: roxmltree::Node<'_, '_>, name: &str| n.attribute(name).and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite());
    let of = |name: &str| num(root, name);
    b.spacing = of("spacing").unwrap_or(0.1).clamp(0.01, 10.0);
    b.angle = -of("angle").unwrap_or(0.0).to_degrees();
    if let Some(mask) = root.descendants().find(|n| n.tag_name().name() == "MaskGenerator") {
        let m = |name: &str| num(mask, name);
        b.size = m("diameter").or(m("radius").map(|r| r * 2.0)).unwrap_or(20.0);
        let mut ratio = m("ratio").unwrap_or(1.0).max(0.01);
        if ratio > 1.0 {
            (b.size, b.angle, ratio) = (b.size * ratio, b.angle + 90.0, 1.0 / ratio);
        }
        b.roundness = ratio;
        b.speckle = 1.0 - of("density").unwrap_or(1.0).clamp(0.0, 1.0);
        b.roughness = of("randomness").unwrap_or(0.0).clamp(0.0, 1.0);
        let square = mask.attribute("type") == Some("rect");
        b.tip = if square { Tip::Square } else { Tip::Round };
        let fade = (m("hfade").unwrap_or(1.0) + m("vfade").unwrap_or(1.0)) * 0.5;
        let drawn = mask.attribute("softness_curve").map(curve_of);
        b.falloff = falloff(mask.attribute("id").unwrap_or("default"), square, fade, drawn);
        let spikes = m("spikes").unwrap_or(2.0).round();
        if spikes > 2.0 {
            let (curve, part) = (b.falloff.take(), std::f32::consts::TAU / spikes);
            let star = OwnTip::worked_out(&format!("Star of {spikes}"), 256, |x, y| {
                let (r, a) = (x.hypot(y), (y.atan2(x) + part / 2.0).rem_euclid(part) - part / 2.0);
                let (u, v) = (r * a.cos(), r * a.sin() / ratio);
                let d = if square { u.abs().max(v.abs()) } else { u.hypot(v) };
                let edge = ((1.0 - d) * 128.0).clamp(0.0, 1.0);
                edge * curve.as_ref().map_or(1.0, |c| c.at(d))
            });
            if let Ok(star) = star {
                (b.tip, b.own_tip, b.roundness) = (Tip::Own, Some(Arc::new(star)), 1.0);
            }
        }
    } else {
        let file = root.attribute("filename").or_else(|| p.get("requiredBrushFile")).unwrap_or_default();
        let way = match root.attribute("brushApplication") {
            Some("1") => TipColour::Own,
            Some("2") => TipColour::Light,
            Some(_) => TipColour::Paint,
            None if root.attribute("preserveLightness") == Some("1") => TipColour::Light,
            None if root.attribute("ColorAsMask") == Some("0") => TipColour::Own,
            None => TipColour::Paint,
        };
        let look =
            [of("AdjustmentMidPoint").unwrap_or(127.0), of("BrightnessAdjustment").unwrap_or(0.0), of("ContrastAdjustment").unwrap_or(0.0)];
        match stock.tip(file, way, look) {
            Ok(ready) => {
                b.size = ready.size * of("scale").unwrap_or(1.0);
                (b.tip, b.own_tip) = (Tip::Own, Some(ready.tip));
                b.tip_colour = if ready.coloured { way } else { TipColour::Paint };
            }
            Err(e) => {
                b.size = 40.0;
                notes.push(e);
            }
        }
    }
    if root.attribute("useAutoSpacing").is_some_and(|v| v == "1" || v == "true") {
        b.spread = Spread::Root;
        b.spacing = of("autoSpacingCoeff").unwrap_or(1.0).clamp(0.01, 10.0);
    } else if p.yes("Spacing/Isotropic") == Some(true) || b.roundness == 1.0 && b.own_tip.as_ref().is_none_or(|t| t.extent == [1.0; 2]) {
        b.spread = Spread::Size;
    }
    b
}

/// How Krita's soft tips thin out from the middle to the edge, or `None`
/// for one that is hard.
fn falloff(id: &str, square: bool, fade: f32, drawn: Option<Curve>) -> Option<Curve> {
    let f: Box<dyn Fn(f32) -> f32> = match (id, drawn) {
        ("soft", Some(c)) => Box::new(move |r| c.at(r * r)),
        ("gauss", _) => {
            let fade = (1.0 - fade).clamp(1e-3, 1.0 - 1e-3);
            let centre = 2.5 * (6761.0 * fade - 10000.0) / (std::f32::consts::SQRT_2 * 6761.0 * fade);
            let wide = std::f32::consts::SQRT_2 * 12500.0 / (6761.0 * fade);
            let whole = 2.0 * erf(-centre);
            Box::new(move |r| (erf(r * wide - centre) - erf(r * wide + centre)) / whole)
        }
        _ if fade > 0.97 => return None,
        _ if square => Box::new(move |r| (1.0 - r) / (1.0 - fade)),
        _ => Box::new(move |r| (1.0 - r * r) / (1.0 - fade * fade)),
    };
    let mut at: Vec<f32> = (0..=12).map(|i| i as f32 / 12.0).collect();
    if id == "default" {
        // The one corner it has.
        at.extend([fade - 0.02, fade, fade + 0.02]);
    }
    Some(Curve::new(at.into_iter().filter(|r| (0.0..=1.0).contains(r)).map(|r| [r, f(r).clamp(0.0, 1.0)]).collect()))
}

fn erf(x: f32) -> f32 {
    let t = 1.0 / (1.0 + 0.327_591_1 * x.abs());
    let sum = t * (0.254_829_6 + t * (-0.284_496_74 + t * (1.421_413_7 + t * (-1.453_152 + t * 1.061_405_4))));
    (1.0 - sum * (-x * x).exp()).copysign(x)
}

fn texture(b: &mut Brush, p: Params<'_>, stock: &mut Stock, notes: &mut Vec<String>) {
    if p.yes("Texture/Pattern/Enabled") != Some(true) {
        return;
    }
    let num = |name: &str, or: f32| p.num(&format!("Texture/Pattern/{name}")).unwrap_or(or);
    let (brightness, contrast) = (num("Brightness", 0.0), num("Contrast", 1.0));
    let (left, right) = (num("CutoffLeft", 0.0) / 255.0, num("CutoffRight", 255.0) / 255.0);
    let (policy, invert) = (num("CutoffPolicy", 0.0), p.yes("Texture/Pattern/Invert") == Some(true));
    let look = move |v: f32| {
        let v = ((v - 0.5) * contrast + 0.5 - brightness).clamp(0.0, 1.0);
        let v = if invert { 1.0 - v } else { v };
        match policy as i32 {
            1 if v < left || v > right => 0.0,
            2 if v < left || v > right => 1.0,
            _ => v,
        }
    };
    let name = p.get("Texture/Pattern/PatternFileName").or_else(|| p.get("Texture/Pattern/Name")).unwrap_or("Pattern");
    let within = p.get("Texture/Pattern/Pattern").unwrap_or_default();
    let cached = format!("{}/{}/{brightness}/{contrast}/{left}/{right}/{policy}/{invert}", key(name), within.len());
    let paper = match stock.papers.get(&cached) {
        Some(paper) => paper.clone(),
        None => {
            let is_png = |d: &Vec<u8>| d.starts_with(b"\x89PNG");
            // Some of them are letters made of letters.
            let twice = |d: Vec<u8>| if is_png(&d) { Some(d) } else { crate::base64::decode(std::str::from_utf8(&d).ok()?).filter(is_png) };
            let data = crate::base64::decode(within).and_then(twice).or_else(|| stock.find(name));
            let picture = data.and_then(|d| {
                let pat = crate::gimp::read_pat(&d).map(|p| p.1);
                pat.or_else(|_| Picture::read(&d)).ok()
            });
            let plain = key(name);
            let plain = plain.rsplit_once('.').map_or(&*plain, |n| n.0).replace('_', " ");
            let paper = picture.and_then(|p| Paper::from_picture(&plain, &p, look).ok()).map(Arc::new);
            stock.papers.insert(cached, paper.clone());
            paper
        }
    };
    let Some(paper) = paper else {
        notes.push(format!("its paper “{name}” is not there"));
        return;
    };
    b.paper = Some(paper);
    b.grain = 1.0;
    b.grain_scale = num("Scale", 1.0).clamp(0.02, 20.0);
    let meld = match num("TexturingMode", 0.0) as i32 {
        1 => Meld::Subtract,
        4 => Meld::Darken,
        5 => Meld::Overlay,
        6 => Meld::Dodge,
        7 => Meld::Burn,
        8 => Meld::LinearDodge,
        9 => Meld::LinearBurn,
        10 => Meld::HardMix,
        11 => Meld::SoftMix,
        _ => Meld::Multiply,
    };
    let soft = p.yes("Texture/Pattern/UseSoftTexturing") == Some(true);
    b.grain_mode = if soft { GrainMode::Meld(meld) } else { GrainMode::Press(meld) };
    let strength = p.opt("Texture/Strength/").or_else(|| p.opt("Texture/Strength"));
    if let Some(o) = strength {
        o.link(b, Aim::Grain);
        if o.strength < 1.0 {
            // A level line stands for less of it throughout.
            b.links.push(Link { to: Aim::Grain, curve: Curve::level(o.strength.max(0.0)), ..Default::default() });
        }
    }
}

fn smudge(p: Params<'_>, stock: &mut Stock, notes: &mut Vec<String>) -> Brush {
    let mut b = stamp(p, stock, notes);
    b.engine = EngineKind::Smudge;
    (b.opacity, b.flow_pressure) = (1.0, 0.0);
    b.dull = p.get("SmudgeRateMode") == Some("1");
    let rate = p.always("SmudgeRate");
    b.strength = rate.strength.clamp(0.0, 1.0) * if b.dull { 0.8 } else { 1.0 };
    rate.link(&mut b, Aim::Strength);
    if let Some(own) = p.opt("ColorRate") {
        b.paint = own.strength.clamp(0.0, 1.0);
        own.link(&mut b, Aim::Paint);
        if !b.dull {
            // There it counts twice over.
            b.paint *= b.paint;
            own.link(&mut b, Aim::Paint);
        }
    }
    b
}

fn deform(p: Params<'_>, notes: &mut Vec<String>) -> Result<Brush, String> {
    let n = |name: &str, or: f32| p.num(name).unwrap_or(or);
    let push = match n("Deform/deformAction", 1.0) as i32 {
        // Its lenses do in one dab what growing and shrinking do in many.
        1 | 6 => Push::Grow,
        2 | 7 => Push::Shrink,
        3 => Push::TwirlRight,
        4 => Push::TwirlLeft,
        5 => Push::Along,
        _ => return Err("brushes that scatter the colours under them".to_owned()),
    };
    let mut b = Brush {
        engine: EngineKind::Warp,
        push,
        size: n("Brush/diameter", 20.0) * n("Brush/scale", 1.0),
        roundness: n("Brush/aspect", 1.0).clamp(0.03, 1.0),
        angle: -n("Brush/rotation", 0.0),
        spacing: n("Brush/spacing", 0.3).clamp(0.01, 2.0),
        hardness: 0.0,
        // The picture gives way most in the middle, evenly less outwards.
        falloff: Some(Curve::new(vec![[0.0, 1.0], [1.0, 0.0]])),
        size_pressure: 0.0,
        flow_pressure: 0.0,
        ..Brush::default()
    };
    // There the amount is that of a dab; here, of a way travelled.
    let amount = n("Deform/deformAmount", 0.2).clamp(0.0, 1.0);
    b.strength = if push == Push::Along { amount } else { (amount / b.spacing).min(1.0) };
    if let Some(size) = p.opt("Size") {
        b.size *= size.strength;
        size.link(&mut b, Aim::Size);
    }
    if let Some(opacity) = p.opt("Opacity") {
        b.strength *= opacity.strength.clamp(0.0, 1.0);
        opacity.link(&mut b, Aim::Strength);
    }
    if p.yes("Brush/jitterMovementEnabled").unwrap_or(false) {
        notes.push("its scattering is left out".to_owned());
    }
    Ok(b)
}

fn sketch(p: Params<'_>, stock: &mut Stock, notes: &mut Vec<String>) -> Brush {
    let b = stamp(p, stock, notes);
    Brush {
        engine: EngineKind::Sketch,
        fibre_width: p.num("Sketch/lineWidth").unwrap_or(1.0).clamp(0.3, 20.0),
        density: (p.num("Sketch/probability").unwrap_or(0.5) * 30.0).clamp(1.0, 100.0),
        sketch: match () {
            _ if p.yes("Sketch/distanceDensity") == Some(true) => SketchMode::Shaded,
            _ if p.yes("Sketch/magnetify") == Some(false) => SketchMode::Fur,
            _ if p.num("Sketch/offset").unwrap_or(30.0) < 5.0 => SketchMode::Web,
            _ => SketchMode::Sketchy,
        },
        spacing: 0.05,
        spread: Spread::Size,
        ..b
    }
}

fn hairs(p: Params<'_>, stock: &mut Stock, notes: &mut Vec<String>) -> Brush {
    let b = stamp(p, stock, notes);
    // Krita has a hair for each pixel of the tip.
    let many = b.size * b.size * b.roundness * 0.78 * p.num("HairyBristle/density").unwrap_or(100.0) / 100.0;
    let bristles = many.clamp(6.0, 160.0);
    Brush {
        engine: EngineKind::Bristle,
        bristles: bristles as u32,
        fibre_width: (b.size / bristles.sqrt() * 0.8).clamp(0.8, 6.0),
        tip: Tip::Round,
        own_tip: None,
        ..b
    }
}

fn spray(p: Params<'_>, stock: &mut Stock, notes: &mut Vec<String>) -> Brush {
    let num = |name: &str, or: f32| p.num(name).unwrap_or(or);
    let size = num("Spray/diameter", 100.0).max(1.0);
    let part = num("SprayShape/width", 6.0);
    let mut part = if p.yes("SprayShape/proportional") == Some(true) { part / 100.0 } else { part / size };
    // Either small shapes or the tip itself is what it sprays.
    let tip = if p.yes("SprayShape/enabled") == Some(false) { Some(tip(p, stock, notes)) } else { None };
    part = tip.as_ref().map_or(part, |t| t.size / size);
    let count = if p.yes("Spray/useDensity") == Some(true) {
        num("Spray/coverage", 0.1) * if num("Spray/coverage", 0.1) > 1.0 { 0.01 } else { 1.0 } / (part * part).max(1e-4)
    } else {
        num("Spray/particleCount", 12.0)
    };
    let mut b = Brush {
        engine: EngineKind::Spray,
        size: size * num("Spray/scale", 1.0).clamp(0.1, 10.0),
        density: count.clamp(1.0, 200.0),
        particle_size: part.clamp(0.005, 1.0),
        spacing: num("Spray/spacing", 0.5).clamp(0.02, 2.0),
        spread: Spread::Size,
        rotation: Rotation::Fixed,
        ..tip.unwrap_or_default()
    };
    b.opacity = p.always("Opacity").strength.clamp(0.0, 1.0);
    if let Some(size) = p.opt("Size") {
        size.link(&mut b, Aim::Size);
    }
    coloured(&mut b, p);
    b
}

fn hatching(p: Params<'_>, stock: &mut Stock, notes: &mut Vec<String>) -> Brush {
    let num = |name: &str, or: f32| p.num(&format!("Hatching/{name}")).unwrap_or(or);
    let yes = |name: &str| p.yes(&format!("Hatching/bool_{name}")) == Some(true);
    let mut b = Brush {
        engine: EngineKind::Hatch,
        rotation: Rotation::Fixed,
        angle: num("angle", -60.0),
        gap: num("separation", 6.0).clamp(1.0, 500.0),
        // Krita draws them about half as thick as it says.
        fibre_width: (num("thickness", 6.0) * 0.5).clamp(0.2, 200.0),
        divide: num("separationintervals", 2.0).clamp(1.0, 7.0) as u32,
        crossing: match () {
            _ if yes("perpendicular") => Crossing::Square,
            _ if yes("minusthenplus") || yes("plusthenminus") => Crossing::Thrice,
            _ if yes("moirepattern") => Crossing::Turning,
            _ => Crossing::None,
        },
        ..stamp(p, stock, notes)
    };
    if let Some(o) = p.opt("Thickness") {
        b.fibre_width *= o.strength;
        o.link(&mut b, Aim::Line);
    }
    for (name, to) in [("Separation", Aim::Gap), ("Crosshatching", Aim::Cross)] {
        if let Some(o) = p.opt(name) {
            o.link(&mut b, to);
        }
    }
    if let Some(o) = p.opt("Angle") {
        o.shift(&mut b, Aim::Angle);
    }
    b
}

/// How far the pen goes, more or less, between two of the places that
/// Krita's curves are counted in.
const PLACE: f32 = 6.0;

fn curves(p: Params<'_>, stock: &mut Stock, notes: &mut Vec<String>) -> Brush {
    let num = |name: &str, or: f32| p.num(&format!("Curve/{name}")).unwrap_or(or);
    let yes = |name: &str| p.yes(&format!("Curve/{name}")) == Some(true);
    let mut b = Brush {
        engine: EngineKind::Curve,
        size: num("lineWidth", 1.0).max(1.0),
        gap: PLACE,
        reach: (num("strokeHistorySize", 30.0) * PLACE).clamp(12.0, 2000.0),
        spine: yes("makeConnection"),
        taut: yes("smoothing"),
        strength: num("curvesOpacity", 1.0).clamp(0.0, 1.0),
        ..stamp(p, stock, notes)
    };
    for (name, to) in [("Line width", Aim::Size), ("Curves opacity", Aim::Strength)] {
        if let Some(o) = p.opt(name) {
            o.link(&mut b, to);
        }
    }
    b
}

/// What several engines do with the colour in hand.
fn coloured(b: &mut Brush, p: Params<'_>) {
    if p.yes("ColorOption/useRandomHSV") == Some(true) {
        [b.jitter_hue, b.jitter_sat, b.jitter_val] = [("hue", 180.0), ("saturation", 100.0), ("value", 100.0)]
            .map(|(n, all)| (p.num(&format!("ColorOption/{n}")).unwrap_or(0.0).abs() / all).min(1.0));
    }
    if p.yes("ColorOption/useRandomOpacity") == Some(true) {
        b.jitter_flow = 1.0;
    }
    b.from_image = p.yes("ColorOption/sampleInputColor") == Some(true);
}

fn grid(p: Params<'_>) -> Brush {
    let num = |name: &str, or: f32| p.num(&format!("Grid/{name}")).unwrap_or(or);
    let scale = num("scale", 1.0);
    let (wide, high) = ((num("gridWidth", 25.0) * scale).max(1.0), (num("gridHeight", 25.0) * scale).max(1.0));
    let divide = num("divisionLevel", 1.0).clamp(1.0, 32.0).round();
    let shape = p.num("GridShape/shape").unwrap_or(0.0) as i32;
    let bare = (num("horizontalBorder", 0.0) / wide + num("verticalBorder", 0.0) / high) * scale * divide;
    let mut b = Brush {
        engine: EngineKind::Grid,
        size: wide,
        roundness: (high / wide).clamp(0.05, 1.0),
        hardness: 1.0,
        divide: divide as u32,
        mark: match shape {
            0 => Mark::Round,
            2 => Mark::Line,
            _ => Mark::Square,
        },
        // The last two are a pixel each.
        margin: if shape > 2 { 1.0 - divide / wide } else { bare }.clamp(0.0, 0.95),
        ..Default::default()
    };
    coloured(&mut b, p);
    b
}

fn particles(p: Params<'_>) -> Brush {
    let num = |name: &str, or: f32| p.num(&format!("Particle/{name}")).unwrap_or(or);
    let (count, turns) = (num("count", 50.0).clamp(1.0, 400.0), num("iterations", 10.0).clamp(1.0, 200.0));
    let scale = (num("scaleX", 1.0) + num("scaleY", 1.0)) * 0.5;
    Brush {
        engine: EngineKind::Thread,
        size: 1.0,
        fibre_width: 1.0,
        bristles: count as u32,
        // Found by laying the strokes of both side by side.
        pull: ((turns / 16.0).powi(3) * scale).clamp(0.001, 100.0),
        fan: 1.0 + count / turns,
        swing: ((num("gravity", 0.99).clamp(0.0, 1.0).powf(turns / 16.0) - 0.75) / 0.25).clamp(0.0, 1.0),
        flow: (1.0 - (1.0 - 1.7 * num("weight", 0.2)).clamp(0.0, 1.0).powf(2.5)).clamp(0.02, 1.0),
        ..Default::default()
    }
}

fn outline(p: Params<'_>, notes: &mut Vec<String>) -> Brush {
    let yes = |name: &str| p.yes(&format!("Experiment/{name}")) == Some(true);
    if yes("displacementEnabled") || yes("speedEnabled") {
        notes.push("the outline is not pushed about".to_owned());
    }
    let flow = p.always("Opacity").strength.clamp(0.0, 1.0);
    Brush { engine: EngineKind::Fill, flow, cut: if yes("hardEdge") { 0.5 } else { 0.0 }, ..Default::default() }
}

fn normals(p: Params<'_>, stock: &mut Stock, notes: &mut Vec<String>) -> Brush {
    let mut b = stamp(p, stock, notes);
    // Which of left, right, down, up, away and towards each colour is.
    let down = p.num("Tangent/swizzleGreen") == Some(3.0);
    b.paints = if down { Paints::NormalsDown } else { Paints::Normals };
    if p.num("Tangent/directionType") == Some(1.0) {
        b.rotation = Rotation::Direction;
    }
    if p.num("Tangent/swizzleRed").unwrap_or(0.0) != 0.0 || p.num("Tangent/swizzleBlue").unwrap_or(4.0) != 4.0 {
        notes.push("its normals have red to the right and blue towards you".to_owned());
    }
    b
}

fn marker(p: Params<'_>) -> Brush {
    let mut b = Brush { engine: EngineKind::Ink, size: p.num("diameter").unwrap_or(40.0), hardness: 1.0, ..Default::default() };
    if let Some(size) = p.opt("Size") {
        size.link(&mut b, Aim::Size);
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush::StrokePoint;
    use std::io::Write;

    fn curve(points: &str) -> String {
        format!("<!DOCTYPE params> <params id=\"pressure\"><curve>{points}</curve></params>")
    }

    /// A preset as Krita makes them: a picture with the settings in it.
    fn kpp(name: &str, engine: &str, params: &[(&str, &str)]) -> Vec<u8> {
        let mut text = format!("<Preset paintopid=\"{engine}\" name=\"{name}\">");
        for (name, value) in params {
            text += &format!("<param type=\"string\" name=\"{name}\"><![CDATA[{value}]]></param>");
        }
        text += "</Preset>";
        let mut out = Vec::new();
        let mut png = png::Encoder::new(&mut out, 1, 1);
        png.add_ztxt_chunk("preset".to_owned(), text).unwrap();
        png.write_header().unwrap().write_image_data(&[0]).unwrap();
        out
    }

    fn bundle(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, data) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    const ROUND: &str = "<Brush type=\"auto_brush\" spacing=\"0.2\" angle=\"0\" density=\"0.9\" randomness=\"0\">\
        <MaskGenerator type=\"circle\" id=\"default\" diameter=\"60\" ratio=\"0.5\" hfade=\"1\" vfade=\"1\" spikes=\"2\"/></Brush>";

    #[test]
    fn a_bundle_gives_its_brushes_with_their_tips() {
        let bent = curve("0,0;0.5,0.2;1,1;");
        let straight = curve("0,0.25;1,1;");
        let round = kpp(
            "b)_Round_one",
            "paintbrush",
            &[
                ("brush_definition", ROUND),
                ("PressureSize", "true"),
                ("SizeValue", "1"),
                ("SizeSensor", &straight),
                ("OpacityValue", "0.8"),
                ("OpacityUseCurve", "true"),
                ("OpacitySensor", &bent),
                ("FlowValue", "0.5"),
                ("FlowUseCurve", "false"),
                ("CompositeOp", "multiply"),
            ],
        );
        let dot = "<Brush type=\"gbr_brush\" filename=\"dot.gbr\" spacing=\"0.3\" scale=\"2\" angle=\"0\" ColorAsMask=\"1\"/>";
        let stamp = kpp("", "colorsmudge", &[("brush_definition", dot), ("CompositeOp", "erase")]);
        let dyna = kpp("Dyna", "dynabrush", &[]);
        let gbr = crate::gimp::tests::gbr(20, 10, 200);
        let meta = b"<?xml version=\"1.0\"?><m:meta xmlns:m=\"m\" xmlns:dc=\"dc\"><dc:title>My set</dc:title></m:meta>";
        let files: [(&str, &[u8]); 5] = [
            ("meta.xml", meta),
            ("brushes/dot.gbr", &gbr),
            ("paintoppresets/b_round.kpp", &round),
            ("paintoppresets/c_stamp.kpp", &stamp),
            ("paintoppresets/d_dyna.kpp", &dyna),
        ];
        let found = read_bundle(&bundle(&files), "file", Stock::default()).unwrap();
        assert_eq!(found.name, "My set");
        assert_eq!(found.notes, ["Left out: d dyna (dynamic brushes)"]);
        let [a, b] = &found.brushes[..] else { panic!() };
        assert_eq!((&*a.name, a.size, a.roundness, a.spacing, a.opacity, a.flow), ("b) Round one", 60.0, 0.5, 0.2, 0.8, 0.5));
        assert_eq!((a.size_pressure, a.blend), (0.75, crate::blend::BlendMode::Multiply));
        assert!((a.speckle - 0.1).abs() < 1e-6);
        // The bent curve is a link of its own: half the pressure, a fifth of it.
        let half = StrokePoint { pressure: 0.5, ..Default::default() };
        assert!((a.most_at(&half).unwrap() - 0.2).abs() < 1e-3);
        assert_eq!((&*b.name, b.engine, b.size, b.erase, b.tip), ("c stamp", EngineKind::Smudge, 40.0, true, Tip::Own));
        assert_eq!(b.own_tip.as_ref().unwrap().extent, [1.0, 0.5]);
    }

    #[test]
    fn brushes_that_push_the_picture_about_become_warp_brushes() {
        let preset = |action: &str, amount: &str| {
            let params =
                [("Deform/deformAction", action), ("Deform/deformAmount", amount), ("Brush/diameter", "80"), ("Brush/spacing", "0.15")];
            read_preset(&kpp("x", "deformbrush", &params), "x", &mut Stock::default())
        };
        let (along, _) = preset("5", "0.3").unwrap();
        assert_eq!((along.engine, along.push, along.size), (EngineKind::Warp, Push::Along, 80.0));
        assert!((along.strength - 0.3).abs() < 1e-6);
        let (grow, _) = preset("1", "0.05").unwrap();
        assert_eq!(grow.push, Push::Grow);
        assert!((grow.strength - 1.0 / 3.0).abs() < 1e-5);
        assert!(preset("8", "0.1").is_err(), "scattering colours is something else");
    }

    #[test]
    fn a_brush_whose_tip_is_missing_says_so() {
        let gone = "<Brush type=\"gbr_brush\" filename=\"no such one.gbr\" spacing=\"0.3\" scale=\"1\"/>";
        let (_, notes) = read_preset(&kpp("x", "paintbrush", &[("brush_definition", gone)]), "x", &mut Stock::default()).unwrap();
        assert!(notes.iter().any(|n| n.contains("no such one")), "{notes:?}");
    }

    #[test]
    fn broken_files_are_refused_and_never_crash() {
        let whole = kpp("x", "paintbrush", &[("brush_definition", ROUND)]);
        for n in 0..whole.len() {
            let _ = read_preset(&whole[..n], "x", &mut Stock::default());
            let mut bad = whole.clone();
            bad[n] ^= 0x55;
            let _ = read_preset(&bad, "x", &mut Stock::default());
        }
        assert!(read_bundle(b"PK nothing", "x", Stock::default()).is_err());
        assert!(read_bundle(&bundle(&[("meta.xml", b"<a/>")]), "x", Stock::default()).is_err());
    }

    #[test]
    fn engines_that_draw_figures_come_over() {
        let read = |engine: &str, params: &[(&str, &str)]| read_preset(&kpp("x", engine, params), "x", &mut Stock::default()).unwrap().0;
        let b = read(
            "hatchingbrush",
            &[
                ("Hatching/separation", "12"),
                ("Hatching/thickness", "20"),
                ("Hatching/angle", "45"),
                ("Hatching/bool_perpendicular", "true"),
                ("PressureThickness", "true"),
                ("ThicknessSensor", &curve("0,0;1,1;")),
            ],
        );
        assert_eq!((b.engine, b.gap, b.fibre_width, b.angle, b.crossing), (EngineKind::Hatch, 12.0, 10.0, 45.0, Crossing::Square));
        assert!(b.links.iter().any(|l| l.to == Aim::Line && l.from == Sensor::Pressure));
        let b = read(
            "gridbrush",
            &[("Grid/gridWidth", "20"), ("Grid/gridHeight", "10"), ("GridShape/shape", "1"), ("ColorOption/sampleInputColor", "true")],
        );
        assert_eq!((b.engine, b.size, b.roundness, b.mark, b.from_image), (EngineKind::Grid, 20.0, 0.5, Mark::Square, true));
        let b = read("curvebrush", &[("Curve/lineWidth", "4"), ("Curve/strokeHistorySize", "10"), ("Curve/makeConnection", "true")]);
        assert_eq!((b.engine, b.size, b.reach, b.spine, b.taut), (EngineKind::Curve, 4.0, 60.0, true, false));
        let b = read("particlebrush", &[("Particle/count", "32"), ("Particle/iterations", "16"), ("Particle/gravity", "1")]);
        assert_eq!((b.engine, b.bristles, b.pull, b.fan, b.swing), (EngineKind::Thread, 32, 1.0, 3.0, 1.0));
        assert_eq!(read("experimentbrush", &[]).engine, EngineKind::Fill);
        assert_eq!(read("tangentnormal", &[("Tangent/swizzleGreen", "3")]).paints, Paints::NormalsDown);
        assert_eq!(read("filter", &[("Filter/id", "unsharp")]).engine, EngineKind::Sharpen);
        let settings = r#"<params version="1"><param name="exposure">30</param><param name="type">2</param></params>"#;
        let burn = read("filter", &[("Filter/id", "burn"), ("Filter/configuration", settings)]);
        assert_eq!((burn.engine, burn.touch, burn.tones, burn.opacity), (EngineKind::Retouch, Touch::Darken, Tones::Lights, 0.3));
    }
}
