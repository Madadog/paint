//! Writing Krita's documents. What Krita has too stays what it is:
//! adjustments and filters that do the same there, effects of layers, shapes,
//! frames. All else goes as the paint that it comes to.

use crate::adobe::{Object, Value, made};
use crate::anim::Frame;
use crate::blend::BlendMode;
use crate::brush::own::Picture;
use crate::color::Px;
use crate::colorspace::ColorSpace;
use crate::curve::Curve;
use crate::document::{DocState, Document, mask_cover};
use crate::filters::{Effect, EffectKind};
use crate::looks::{Look, LookKind, Style};
use crate::plainer::{self, Keep, Notes};
use crate::psd::straight;
use crate::psd_adjust::as_curve;
use crate::psd_looks;
use crate::rows::Row;
use crate::rulers::RulerKind;
use crate::svg::escaped;
use crate::tiles::{TILE, TileLayer, tile_index};
use crate::tones::Curves;
use crate::vector::Swatch;
use rayon::prelude::*;
use std::fmt::Write as _;
use std::io::{Cursor, Write};
use std::sync::Arc;
use zip::write::SimpleFileOptions;

/// Where all but a few of the files are.
const PLACE: &str = "image";

fn mode_name(mode: BlendMode) -> &'static str {
    use BlendMode as B;
    match mode {
        B::Normal => "normal",
        B::Dissolve => "dissolve",
        B::Multiply => "multiply",
        B::Screen => "screen",
        B::Overlay => "overlay",
        B::Darken => "darken",
        B::Lighten => "lighten",
        B::ColorDodge => "dodge",
        B::ColorBurn => "burn",
        B::HardLight => "hard_light",
        B::SoftLight => "soft_light_svg",
        B::Difference => "diff",
        B::Exclusion => "exclusion",
        B::Add => "add",
        B::Subtract => "subtract",
        B::Divide => "divide",
        B::Hue => "hue",
        B::Saturation => "saturation",
        B::Color => "color",
        B::Luminosity => "luminize",
        B::LinearBurn => "linear_burn",
        B::DarkerColor => "darker color",
        B::LighterColor => "lighter color",
        B::VividLight => "vivid_light",
        B::LinearLight => "linear light",
        B::PinLight => "pin_light",
        B::HardMix => "hard_mix_photoshop",
        B::GrainExtract => "grain_extract",
        B::GrainMerge => "grain_merge",
    }
}

/// A filter of Krita's: its name, the version of its settings, and those.
type Filter = (&'static str, u32, Vec<(String, String)>);

/// The filter that does there what an effect does here, if there is one.
fn filter_of(effect: &Effect, space: &ColorSpace) -> Option<Filter> {
    let all = |list: &[(&str, String)]| list.iter().map(|(n, v)| (n.to_string(), v.clone())).collect::<Vec<_>>();
    let percent = |v: f32| (v * 100.0).round().to_string();
    // The other way round than it is read.
    let reach = |radius: f32| ((radius - 0.3) / 0.3).max(0.0);
    let curves = |curves: &Curves| {
        let text = |c: &Curve| c.smooth().points().iter().map(|[x, y]| format!("{x},{y};")).collect::<String>();
        let mut of = vec![("nTransfers".to_owned(), "8".to_owned())];
        of.extend((0..8).map(|i| (format!("curve{i}"), if i < 4 { text(curves.channel(i)) } else { "0,0;1,1;".to_owned() })));
        ("perchannel", 1, of)
    };
    Some(match effect {
        Effect::Invert => ("invert", 0, Vec::new()),
        Effect::Desaturate => ("desaturate", 0, all(&[("type", "1".to_owned())])),
        // Done in sRGB there, whatever the image is in.
        Effect::Posterize { levels } if (2..=256).contains(levels) && space.is_srgb() => {
            ("posterize", 0, all(&[("steps", (levels - 1).to_string())]))
        }
        Effect::Levels { black, white, gamma, out_black, out_white } => {
            let plain = || "0;1;1;0;1".to_owned();
            let mut of = all(&[("mode", "channels".to_owned()), ("histogram_mode", "linear".to_owned()), ("lightness", plain())]);
            of.push(("number_of_channels".to_owned(), "5".to_owned()));
            of.push(("channel_0".to_owned(), format!("{black};{white};{gamma};{out_black};{out_white}")));
            of.extend((1..5).map(|i| (format!("channel_{i}"), plain())));
            ("levels", 2, of)
        }
        Effect::Curves(c) => curves(c),
        Effect::BrightnessContrast { .. } => curves(&Curves::of(as_curve(effect, space))),
        Effect::HueSaturation { hue, saturation, lightness: 0.0 } => {
            // More of it goes up faster there.
            let s = if *saturation > 0.0 { ((1.0 + 8.0 * saturation).sqrt() - 1.0) / 4.0 } else { *saturation };
            let no = || "false".to_owned();
            let of = [("colorize", no()), ("compatibilityMode", no()), ("h", hue.round().to_string()), ("s", percent(s))];
            ("hsvadjustment", 0, all(&[&of[..], &[("v", "0".to_owned()), ("type", "1".to_owned())]].concat()))
        }
        Effect::Balance(b) if !b.keep_light => {
            let mut of = Vec::new();
            for (part, by) in [("shadows", b.darks), ("midtones", b.middles), ("highlights", b.lights)] {
                for (name, v) in ["cyan_red", "magenta_green", "yellow_blue"].iter().zip(by) {
                    of.push((format!("{name}_{part}"), percent(v)));
                }
            }
            of.push(("preserve_luminosity".to_owned(), "false".to_owned()));
            ("colorbalance", 0, of)
        }
        Effect::Blur { radius } => {
            let v = reach(*radius).to_string();
            ("gaussian blur", 1, all(&[("horizRadius", v.clone()), ("vertRadius", v), ("lockAspect", "true".to_owned())]))
        }
        Effect::MotionBlur { length, angle } if length.fract() == 0.0 => {
            ("motion blur", 1, all(&[("blurAngle", (-angle).round().to_string()), ("blurLength", length.to_string())]))
        }
        Effect::LensBlur { radius, blades, turn, glow: 0.0 } if (3..=8).contains(blades) => {
            let names = ["Triangle", "Quadrilateral", "Pentagon", "Hexagon", "Heptagon", "Octagon"];
            let shape = format!("{} ({blades})", names[*blades as usize - 3]);
            let of = [("irisShape", shape), ("irisRadius", radius.round().to_string()), ("irisRotation", turn.round().to_string())];
            ("lens blur", 1, all(&of))
        }
        Effect::Sharpen { amount, radius, threshold } => {
            let of = [("amount", amount.to_string()), ("halfSize", reach(*radius).to_string())];
            let more = [("threshold", (threshold * 255.0).round().to_string()), ("lightnessOnly", "false".to_owned())];
            ("unsharp", 1, all(&[of, more].concat()))
        }
        Effect::HighPass { radius } => ("gaussianhighpass", 1, all(&[("blurAmount", reach(*radius).to_string())])),
        Effect::Pixelate { size } => ("pixelize", 1, all(&[("pixelWidth", size.to_string()), ("pixelHeight", size.to_string())])),
        _ => return None,
    })
}

fn settings((_, version, of): &Filter) -> String {
    let mut out = format!("<!DOCTYPE params>\n<params version=\"{version}\">\n");
    for (name, value) in of {
        _ = writeln!(out, " <param name=\"{name}\">{}</param>", escaped(value));
    }
    out + "</params>\n"
}

/// Whether Krita can have these effects as they are, or nearly.
fn fits(style: &Style) -> bool {
    let once = |i: usize| style.looks[..i].iter().all(|l| l.kind != style.looks[i].kind);
    let like = |l: &Look| !matches!(l.kind, LookKind::Pattern | LookKind::Satin | LookKind::Bevel);
    style.fill >= 1.0 && !style.looks.is_empty() && style.looks.iter().all(like) && (0..style.looks.len()).all(once)
}

/// A picture in tiles, of so many bytes to a pixel. Those in which there is
/// nothing but what is everywhere are left out.
fn device(w: i32, h: i32, pixel: usize, tile: impl Fn(i32, i32) -> Option<Vec<u8>> + Sync) -> Vec<u8> {
    let places: Vec<(i32, i32)> = (0..(h + TILE - 1) / TILE).flat_map(|y| (0..(w + TILE - 1) / TILE).map(move |x| (x, y))).collect();
    let made: Vec<(i32, i32, Vec<u8>)> = places.par_iter().filter_map(|&(x, y)| Some((x, y, tile(x, y)?))).collect();
    let mut out = format!("VERSION 2\nTILEWIDTH {TILE}\nTILEHEIGHT {TILE}\nPIXELSIZE {pixel}\nDATA {}\n", made.len()).into_bytes();
    for (x, y, data) in made {
        out.extend(format!("{},{},LZF,{}\n", x * TILE, y * TILE, data.len() + 1).bytes());
        // As it is, for the whole is packed once more.
        out.push(0);
        out.extend(data);
    }
    out
}

/// How much of a place shows, from a picture of that.
fn cover(w: i32, h: i32, usual: u8, of: impl Fn(i32, i32) -> u8 + Sync) -> Vec<u8> {
    device(w, h, 1, |tx, ty| {
        let mut out = vec![usual; (TILE * TILE) as usize];
        for y in ty * TILE..((ty + 1) * TILE).min(h) {
            for x in tx * TILE..((tx + 1) * TILE).min(w) {
                out[tile_index(x, y)] = of(x, y);
            }
        }
        out.iter().any(|v| *v != usual).then_some(out)
    })
}

/// Frames of one length each, as Krita has them: how many there are in a
/// second, and when each of ours begins. At the end is when the last is over.
fn beat(frames: &[Frame]) -> (u32, Vec<u32>) {
    let off = |rate: u32| {
        let one = |f: &Frame| {
            let much = f.duration as f32 * rate as f32 / 1000.0;
            (much - much.round().max(1.0)).abs() / much.max(0.1)
        };
        frames.iter().map(one).fold(0.0, f32::max)
    };
    let rates = 1..=100;
    let rate = rates.clone().find(|r| off(*r) < 0.02).or_else(|| rates.min_by(|a, b| off(*a).total_cmp(&off(*b)))).unwrap_or(24);
    let mut times = vec![0];
    for f in frames {
        times.push(times.last().unwrap_or(&0) + (f.duration as f32 * rate as f32 / 1000.0).round().max(1.0) as u32);
    }
    (rate, times)
}

struct Writer<'a> {
    zip: zip::ZipWriter<Cursor<Vec<u8>>>,
    st: &'a DocState,
    /// The list of layers.
    list: String,
    deep: bool,
    count: usize,
    times: Vec<u32>,
    styles: Vec<(String, Arc<Style>)>,
    ppi: f32,
    active: u64,
    notes: Notes,
}

impl Writer<'_> {
    fn file(&mut self, name: &str, data: &[u8]) -> Result<(), String> {
        let options = SimpleFileOptions::default().compression_level(Some(3)).large_file(data.len() > u32::MAX as usize / 2);
        self.zip.start_file(name, options).map_err(|e| e.to_string())?;
        self.zip.write_all(data).map_err(|e| e.to_string())
    }

    fn of_layer(&mut self, name: &str, data: &[u8]) -> Result<(), String> {
        self.file(&format!("{PLACE}/layers/{name}"), data)
    }

    fn pixel(&self) -> usize {
        if self.deep { 8 } else { 4 }
    }

    /// The id of a layer as Krita has them.
    fn uuid(&self) -> String {
        format!("{{5becc500-0000-4000-8000-{:012x}}}", self.count)
    }

    fn paint(&mut self, name: &str, pixels: &TileLayer) -> Result<(), String> {
        let (pixel, deep) = (self.pixel(), self.deep);
        // Blue comes first.
        let bytes = |p: Px| {
            let [r, g, b, a] = straight(p);
            [b, g, r, a]
        };
        let data = device(self.st.width, self.st.height, pixel, |x, y| {
            let tile = pixels.tile(x, y)?;
            let whole = tile.iter().any(|p| p[3] != 0);
            let each = tile.iter().map(|p| bytes(*p));
            whole.then(|| match deep {
                true => each.flatten().flat_map(u16::to_le_bytes).collect(),
                false => each.flatten().map(|v| ((v as u32 + 128) / 257) as u8).collect(),
            })
        });
        self.of_layer(name, &data)?;
        self.of_layer(&format!("{name}.defaultpixel"), &vec![0; pixel])
    }

    fn cover(&mut self, name: &str, usual: u8, of: impl Fn(i32, i32) -> u8 + Sync) -> Result<(), String> {
        let data = cover(self.st.width, self.st.height, usual, of);
        self.of_layer(&format!("{name}.pixelselection"), &data)?;
        self.of_layer(&format!("{name}.pixelselection.defaultpixel"), &[usual])
    }

    fn all_of_it(&mut self, name: &str) -> Result<(), String> {
        self.cover(name, 255, |_, _| 255)
    }

    fn mask(&mut self, name: &str, kind: &str, on: bool, more: &str) -> String {
        self.count += 1;
        let file = format!("mask{}", self.count);
        let (on, uuid) = (on as u8, self.uuid());
        _ = writeln!(
            self.list,
            "<mask name=\"{}\" nodetype=\"{kind}\" filename=\"{file}\" visible=\"{on}\" locked=\"0\" colorlabel=\"0\" intimeline=\"0\" x=\"0\" y=\"0\" uuid=\"{uuid}\"{more}/>",
            escaped(name)
        );
        file
    }

    /// A row, as it is in each frame.
    fn row(&mut self, frames: &[&Row<()>]) -> Result<(), String> {
        let row = frames[0];
        let layer = &row.layer;
        let (w, h) = (self.st.width, self.st.height);
        self.count += 1;
        let (file, uuid) = (format!("layer{}", self.count), self.uuid());
        let inherits = frames.iter().any(|r| r.inherits);
        let changes = frames.iter().any(|r| !r.layer.pixels.same_as(&layer.pixels));
        let drawn = layer.vector.as_ref().filter(|_| !changes).and_then(|v| crate::svg::write_for_krita(v, w, h, self.ppi));
        if layer.vector.is_some() && drawn.is_none() {
            self.notes.insert("some shapes went as paint");
        }
        if layer.map.is_some() {
            self.notes.insert("tiles went as paint");
        }
        let filter = layer.adjust.as_ref().and_then(|e| filter_of(e, &self.st.space));
        let mut more = String::new();
        let kind = if layer.group.is_some() {
            let through = !layer.isolated() && !inherits;
            _ = write!(more, " passthrough=\"{}\"", through as u8);
            "grouplayer"
        } else if let Some((name, version, _)) = &filter {
            _ = write!(more, " filtername=\"{name}\" filterversion=\"{version}\"");
            "adjustmentlayer"
        } else if drawn.is_some() {
            "shapelayer"
        } else {
            let locked = if layer.alpha_lock { "1110" } else { "" };
            let space = if self.deep { "RGBA16" } else { "RGBA" };
            _ = write!(more, " colorspacename=\"{space}\" channellockflags=\"{locked}\" onionskin=\"0\"");
            if changes {
                _ = write!(more, " keyframes=\"{file}.keyframes.xml\"");
            }
            "paintlayer"
        };
        if let Some(style) = &layer.style {
            let id = format!("5becc500-0000-4000-9000-{:012x}", self.count);
            _ = write!(more, " layerstyle=\"{{{id}}}\"");
            self.styles.push((id, style.clone()));
            self.notes.insert("layer effects look a little different there");
        }
        if layer.id == self.active {
            more += " selected=\"true\"";
        }
        let mode = if filter.is_some() { "copy" } else { mode_name(layer.blend) };
        let label = [0, 6, 4, 3, 2, 1, 7, 8].get(layer.label as usize).copied().unwrap_or(0);
        _ = writeln!(
            self.list,
            "<layer name=\"{}\" nodetype=\"{kind}\" filename=\"{file}\" uuid=\"{uuid}\" visible=\"{}\" locked=\"{}\" opacity=\"{}\" \
             compositeop=\"{mode}\" colorlabel=\"{label}\" collapsed=\"{}\" intimeline=\"{}\" x=\"0\" y=\"0\" channelflags=\"{}\"{more}>",
            escaped(&layer.name),
            layer.visible as u8,
            layer.locked as u8,
            (layer.opacity.clamp(0.0, 1.0) * 255.0).round(),
            layer.group.is_some_and(|g| g.folded) as u8,
            changes as u8,
            if inherits { "1110" } else { "" },
        );

        let mut mask = layer.mask.as_ref();
        match kind {
            "grouplayer" => {
                self.list += "<layers>\n";
                for i in (0..row.inside.len()).rev() {
                    let inside: Vec<&Row<()>> = frames.iter().map(|r| &r.inside[i]).collect();
                    self.row(&inside)?;
                }
                self.list += "</layers>\n";
            }
            "adjustmentlayer" => {
                self.of_layer(&format!("{file}.filterconfig"), settings(&filter.ok_or("no filter")?).as_bytes())?;
                // Its mask is where it works, unless that is off.
                match mask.take_if(|m| m.on) {
                    Some(m) => self.cover(&file, 255, |x, y| (mask_cover(m.pixels.get(x, y)) * 255.0 + 0.5) as u8)?,
                    None => self.all_of_it(&file)?,
                }
            }
            "shapelayer" => {
                let (text, letters) = drawn.ok_or("no shapes")?;
                if letters {
                    self.notes.insert("text went as the outlines of its letters");
                }
                self.of_layer(&format!("{file}.shapelayer/content.svg"), text.as_bytes())?;
            }
            _ => {
                let icc = self.st.space.icc().to_vec();
                self.of_layer(&format!("{file}.icc"), &icc)?;
                self.pictures(&file, frames, changes)?;
            }
        }

        let filters = layer.live.iter().flat_map(|l| &l.list).filter_map(|f| Some((f, filter_of(&f.effect, &self.st.space)?)));
        let filters: Vec<_> = filters.collect();
        if mask.is_some() || !filters.is_empty() {
            self.list += "<masks>\n";
            if let Some(m) = mask {
                let name = self.mask("Mask", "transparencymask", m.on, "");
                self.cover(&name, 255, |x, y| (mask_cover(m.pixels.get(x, y)) * 255.0 + 0.5) as u8)?;
            }
            // The first that is worked is the lowest.
            for (live, filter) in filters.iter().rev() {
                if matches!(live.effect, Effect::HighPass { .. } | Effect::LensBlur { .. }) {
                    self.notes.insert("some filters only come near");
                }
                let about = format!(" filtername=\"{}\" filterversion=\"{}\"", filter.0, filter.1);
                let name = self.mask(live.effect.name(), "filtermask", live.on, &about);
                self.of_layer(&format!("{name}.filterconfig"), settings(filter).as_bytes())?;
                self.all_of_it(&name)?;
            }
            self.list += "</masks>\n";
        }
        self.list += "</layer>\n";
        Ok(())
    }

    /// The paint of a layer, in every frame in which it is another.
    fn pictures(&mut self, file: &str, frames: &[&Row<()>], changes: bool) -> Result<(), String> {
        if !changes {
            return self.paint(file, &frames[0].layer.pixels);
        }
        let mut keys = String::new();
        let mut made: Vec<(&TileLayer, String)> = Vec::new();
        let mut last = None;
        for (i, row) in frames.iter().enumerate() {
            let pixels = &row.layer.pixels;
            if last.is_some_and(|l: &TileLayer| l.same_as(pixels)) {
                continue;
            }
            last = Some(pixels);
            // Each has a file of its own, for it can be painted on by itself.
            let name = if made.is_empty() { file.to_owned() } else { format!("{file}.f{}", made.len()) };
            self.paint(&name, pixels)?;
            let time = self.times[i];
            _ = writeln!(
                keys,
                "<keyframe frame=\"{name}\" time=\"{time}\" color-label=\"0\"><offset type=\"point\" x=\"0\" y=\"0\"/></keyframe>"
            );
            made.push((pixels, name));
        }
        let text = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE keyframes PUBLIC '-//KDE//DTD krita-keyframes 1.0//EN' \
             'http://www.calligra.org/DTD/krita-keyframes-1.0.dtd'>\n<keyframes xmlns=\"http://www.calligra.org/DTD/krita-keyframes\">\n\
             <channel name=\"content\">\n{keys}</channel>\n</keyframes>\n"
        );
        self.of_layer(&format!("{file}.keyframes.xml"), text.as_bytes())
    }

    /// The effects of all layers, as in a file for styles of Photoshop's.
    fn effects(&mut self) -> Result<(), String> {
        if self.styles.is_empty() {
            return Ok(());
        }
        let mut patterns = Vec::new();
        let mut all: Vec<&Arc<Swatch>> = Vec::new();
        for one in self.styles.iter().flat_map(|s| &s.1.looks).filter_map(|l| l.weave.as_ref()).map(|w| &w.picture) {
            if !all.contains(&one) {
                all.push(one);
                let picture = Picture::read(one.png())?;
                crate::abr::write_pattern(&mut patterns, &psd_looks::id_of(one), "Pattern", &picture);
            }
        }
        let mut out = b"\0\x028BSL\0\x03".to_vec();
        out.extend((patterns.len() as u32).to_be_bytes());
        out.extend(patterns);
        out.extend((self.styles.len() as u32).to_be_bytes());
        for (id, style) in &self.styles {
            let text = |t: &str| Value::Text(t.to_owned());
            let about = made::obj("null", [("Nm", text("Layer style")), ("Idnt", text(id))]);
            let (looks, _) = psd_looks::all(style, "Lefx", &self.st.space);
            let about_it = Object { class: "documentMode".to_owned(), items: Vec::new() };
            let style = made::obj("Styl", [("documentMode", Value::Object(about_it)), ("Lefx", Value::Object(looks))]);
            let mut one = Vec::new();
            for object in [&about, &style] {
                one.extend(16u32.to_be_bytes());
                made::object(&mut one, object);
            }
            out.extend((one.len() as u32).to_be_bytes());
            one.resize(one.len().next_multiple_of(4), 0);
            out.extend(one);
        }
        self.file(&format!("{PLACE}/annotations/layerstyles.asl"), &out)
    }
}

/// The image as a file, and what there is to say about what it has not.
/// `pictures` are what it looks like, whole and small.
pub fn write(doc: &Document, [whole, small]: [&[u8]; 2]) -> Result<(Vec<u8>, Option<String>), String> {
    let st = &doc.state;
    let adjust =
        |l: &crate::document::Layer| l.blend == BlendMode::Normal && l.adjust.as_ref().is_some_and(|e| filter_of(e, &st.space).is_some());
    let live = |l: &crate::live::Live| l.list.iter().all(|f| f.much >= 1.0 && filter_of(&f.effect, &st.space).is_some());
    let keep = Keep { adjust: &adjust, live: &live, style: &fits };
    let (first, mut notes) = plainer::rows(st, &keep);
    let mut frames = vec![first];
    let (rate, times) = if st.animated() {
        let all = (0..st.frames.len()).map(|n| plainer::rows(&st.at_frame(n), &keep).0);
        frames = all.collect();
        beat(&st.frames)
    } else {
        (24, vec![0, 1])
    };
    if st.indexed.is_some() {
        notes.insert("the palette was left out");
    }
    if st.layers.iter().filter_map(|l| l.adjust.as_ref()).any(|e| e.kind() == EffectKind::BrightnessContrast) {
        notes.insert("brightness and contrast went as the curve that does the same");
    }
    if !st.tags.is_empty() || !st.sounds.is_empty() {
        notes.insert("the animation's tags and sounds were left out");
    }
    let ppi = st.ppi.unwrap_or(72.0);
    let mut w = Writer {
        zip: zip::ZipWriter::new(Cursor::new(Vec::new())),
        st,
        list: String::new(),
        deep: st.deep || st.space.is_linear(),
        count: 1,
        times,
        styles: Vec::new(),
        ppi,
        active: st.layers.get(st.active).map_or(0, |l| l.id),
        notes,
    };
    // What it is comes first, and is not packed.
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, data) in [("mimetype", b"application/x-kra".as_slice()), ("preview.png", small), ("mergedimage.png", whole)] {
        w.zip.start_file(name, stored).map_err(|e| e.to_string())?;
        w.zip.write_all(data).map_err(|e| e.to_string())?;
    }
    for i in (0..frames[0].len()).rev() {
        let row: Vec<&Row<()>> = frames.iter().map(|rows| &rows[i]).collect();
        w.row(&row)?;
    }
    for kept in &st.kept {
        let name = w.mask(&kept.name, "selectionmask", false, " active=\"0\"");
        w.cover(&name, 0, |x, y| kept.area.get(x, y))?;
    }
    w.effects()?;
    w.file(&format!("{PLACE}/annotations/icc"), st.space.icc())?;

    // Guides are measured in points.
    let (mut level, mut upright) = (Vec::new(), Vec::new());
    for ruler in &st.rulers {
        let points: Vec<_> = ruler.points().collect();
        match (ruler.kind, points.as_slice()) {
            (RulerKind::Guide, [a, b]) if a.y == b.y => level.push(a.y * 72.0 / ppi),
            (RulerKind::Guide, [a, b]) if a.x == b.x => upright.push(a.x * 72.0 / ppi),
            _ => _ = w.notes.insert("rulers other than level and upright guides were left out"),
        }
    }
    let mut guides = String::new();
    if !level.is_empty() || !upright.is_empty() {
        let list = |name: &str, all: &[f32]| {
            let all: String = all.iter().enumerate().map(|(i, v)| format!("<item_{i} type=\"value\" value=\"{v}\"/>")).collect();
            format!("<{name} type=\"array\">{all}</{name}>\n")
        };
        let yes = |name: &str, v: u8| format!("<{name} type=\"value\" value=\"{v}\"/>\n");
        guides = format!(
            "<guides>\n{}{}{}{}{}{}<unit type=\"value\" value=\"px\"/>\n</guides>\n",
            yes("showGuides", 1),
            yes("snapToGuides", 1),
            yes("lockGuides", 0),
            list("horizontalGuides", &level),
            list("verticalGuides", &upright),
            yes("rulersMultiple2", 0),
        );
    }
    let now = w.times.get(st.frame).copied().unwrap_or(0);
    let end = if st.animated() { w.times.last().map_or(0, |t| t - 1) } else { 100 };
    let animation = format!(
        "<framerate type=\"value\" value=\"{rate}\"/>\n<range type=\"timerange\" from=\"0\" to=\"{end}\"/>\n\
         <currentTime type=\"value\" value=\"{now}\"/>\n"
    );
    let head = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";
    let text = format!(
        "{head}<!DOCTYPE DOC PUBLIC '-//KDE//DTD krita 2.0//EN' 'http://www.calligra.org/DTD/krita-2.0.dtd'>\n\
         <DOC xmlns=\"http://www.calligra.org/DTD/krita\" editor=\"Specks\" syntaxVersion=\"2.0\" kritaVersion=\"5.2.0\">\n\
         <IMAGE name=\"{PLACE}\" mime=\"application/x-kra\" width=\"{}\" height=\"{}\" colorspacename=\"{}\" profile=\"{}\" \
         description=\"\" x-res=\"{ppi}\" y-res=\"{ppi}\">\n<layers>\n{}</layers>\n<ProjectionBackgroundColor ColorData=\"AAAAAA==\"/>\n\
         {guides}<animation>\n{animation}</animation>\n</IMAGE>\n</DOC>\n",
        st.width,
        st.height,
        if w.deep { "RGBA16" } else { "RGBA" },
        escaped(st.space.name()),
        w.list,
    );
    w.file("maindoc.xml", text.as_bytes())?;
    let about = format!(
        "{head}<!DOCTYPE document-info PUBLIC '-//KDE//DTD document-info 1.1//EN' 'http://www.calligra.org/DTD/document-info-1.1.dtd'>\n\
         <document-info xmlns=\"http://www.calligra.org/DTD/document-info\">\n<about>\n<title>{}</title>\n</about>\n<author/>\n</document-info>\n",
        escaped(&doc.name)
    );
    w.file("documentinfo.xml", about.as_bytes())?;
    let animation = format!(
        "{head}<!DOCTYPE animation-metadata PUBLIC '-//KDE//DTD krita 1.1//EN' 'http://www.calligra.org/DTD/krita-1.1.dtd'>\n\
         <animation-metadata xmlns=\"http://www.calligra.org/DTD/krita\">\n{animation}</animation-metadata>\n"
    );
    w.file(&format!("{PLACE}/animation/index.xml"), animation.as_bytes())?;
    let notes: Vec<&str> = w.notes.iter().copied().collect();
    let out = w.zip.finish().map_err(|e| e.to_string())?.into_inner();
    Ok((out, (!notes.is_empty()).then(|| notes.join("; "))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;
    use crate::colorspace::Standard;
    use crate::composite::flatten_to_layer;
    use crate::document::LayerMask;
    use crate::kept::Kept;
    use crate::live::LiveFilter;
    use crate::mixing::Balance;
    use crate::rulers::Ruler;
    use crate::selection::Selection;
    use crate::tiles::IRect;
    use crate::vector::{Affine, Kind, Path};
    use eframe::egui::vec2;

    /// Colours of all kinds, with a clear part and soft edges in it.
    fn colourful() -> Document {
        let mut d = Document::new(1, "one", 160, 100, None);
        d.active_layer_mut().pixels.for_each_tile_mut(IRect::new(0, 0, 160, 100), |t, r| {
            for (x, y) in (r.y0..r.y1).flat_map(|y| (r.x0..r.x1).map(move |x| (x, y))) {
                let (u, v) = (x as f32 / 160.0, y as f32 / 100.0);
                t[tile_index(x, y)] = Rgba::rgb(u, v, (1.0 - u) * (0.3 + 0.7 * v)).to_px();
            }
        });
        d.add_layer();
        let top = d.active_layer_mut();
        top.pixels.for_each_tile_mut(IRect::new(30, 20, 130, 90), |t, r| {
            for (x, y) in (r.y0..r.y1).flat_map(|y| (r.x0..r.x1).map(move |x| (x, y))) {
                let far = ((x - 80) as f32 / 50.0).hypot((y - 55) as f32 / 35.0);
                let a = ((1.0 - far) * 4.0).clamp(0.0, 1.0);
                if a > 0.0 {
                    t[tile_index(x, y)] = Rgba { r: 0.9 * far, g: 0.4, b: 1.0 - far, a }.to_px();
                }
            }
        });
        top.pixels.fill_rect(IRect::new(60, 40, 75, 60), Rgba::rgb(0.1, 0.1, 0.1).to_px());
        d
    }

    fn effects() -> Vec<Effect> {
        let curves = Curves::from_channels([
            Curve::new(vec![[0.0, 0.1], [0.4, 0.3], [1.0, 0.9]]),
            Curve::default(),
            Curve::new(vec![[0.0, 0.0], [0.5, 0.7], [1.0, 1.0]]),
            Curve::default(),
        ]);
        vec![
            Effect::Invert,
            Effect::Desaturate,
            Effect::Posterize { levels: 5 },
            Effect::Levels { black: 0.1, white: 0.8, gamma: 1.4, out_black: 0.05, out_white: 0.95 },
            Effect::Curves(curves),
            Effect::BrightnessContrast { brightness: 0.2, contrast: 0.3 },
            Effect::HueSaturation { hue: 40.0, saturation: 0.3, lightness: 0.0 },
            Effect::HueSaturation { hue: -70.0, saturation: -0.5, lightness: 0.0 },
            Effect::Balance(Balance { darks: [0.6, 0.0, 0.0], middles: [0.0, 0.4, 0.0], lights: [0.0, 0.0, -0.5], keep_light: false }),
            Effect::Blur { radius: 3.3 },
            Effect::MotionBlur { length: 15.0, angle: -30.0 },
            Effect::LensBlur { radius: 6.0, blades: 6, turn: 20.0, glow: 0.0 },
            Effect::Sharpen { amount: 1.0, radius: 1.2, threshold: 0.0 },
            Effect::HighPass { radius: 3.3 },
            Effect::Pixelate { size: 7 },
        ]
    }

    fn again(d: &Document) -> (Document, Option<String>) {
        let (bytes, note) = write(d, [b"", b""]).unwrap();
        (crate::kra::read(&bytes, "back", 2).unwrap().0, note)
    }

    /// How far apart two pictures are where they are most.
    fn apart(a: &Document, b: &Document) -> u16 {
        let [a, b] = [a, b].map(|d| flatten_to_layer(d.source()));
        let all = (0..a.height()).flat_map(|y| (0..a.width()).map(move |x| (x, y)));
        all.map(|(x, y)| (0..4).map(|c| a.get(x, y)[c].abs_diff(b.get(x, y)[c])).max().unwrap_or(0)).max().unwrap_or(0)
    }

    #[test]
    fn what_krita_has_too_stays_what_it_is() {
        for effect in effects() {
            let mut d = colourful();
            d.state.deep = true;
            d.set_live(vec![LiveFilter::new(effect.clone())]);
            let (back, _) = again(&d);
            let top = &back.state.layers[1];
            assert_eq!(top.live.as_ref().map(|l| l.list[0].effect.kind() != EffectKind::Invert), Some(effect != Effect::Invert));
            assert!(apart(&d, &back) < 700, "{effect:?}: {}", apart(&d, &back));
            if !EffectKind::ADJUSTMENTS.contains(&effect.kind()) {
                continue;
            }
            let mut d = colourful();
            d.state.deep = true;
            d.add_adjustment(effect.clone());
            let top = d.active_layer_mut();
            let mut half = TileLayer::new(160, 100);
            half.fill_rect(IRect::new(0, 0, 160, 30), [20000, 20000, 20000, 65535]);
            top.mask = Some(LayerMask { pixels: half, on: true });
            top.opacity = 0.8;
            let (back, _) = again(&d);
            let top = &back.state.layers[2];
            assert!(top.adjust.is_some() && top.mask.is_some(), "{effect:?}");
            assert!(apart(&d, &back) < 700, "{effect:?}: {}", apart(&d, &back));
        }
    }

    #[test]
    fn what_it_has_not_goes_as_paint() {
        let mut d = colourful();
        d.state.deep = true;
        d.add_adjustment(Effect::HueSaturation { hue: 20.0, saturation: 0.1, lightness: 0.3 });
        let (back, note) = again(&d);
        assert!(back.state.layers.iter().all(|l| l.adjust.is_none()) && note.is_some());
        assert!(apart(&d, &back) < 300, "{}", apart(&d, &back));

        let mut d = crate::plainer::tests::busy();
        d.state.deep = true;
        for space in [None, Some(Standard::DisplayP3), Some(Standard::LinearSrgb)] {
            if let Some(space) = space {
                d.convert_space(ColorSpace::standard(space));
            }
            let (back, _) = again(&d);
            assert!(apart(&d, &back) < 700, "{space:?}: {}", apart(&d, &back));
            assert_eq!(back.state.space, d.state.space);
        }
    }

    #[test]
    fn effects_go_along_unless_they_look_otherwise_there() {
        for (kind, stays) in [(LookKind::Shadow, true), (LookKind::Outline, true), (LookKind::Bevel, false)] {
            let mut d = colourful();
            d.set_style(Style { looks: vec![Look::new(kind)], ..Style::default() });
            let (back, note) = again(&d);
            assert_eq!(back.state.layers[1].style.is_some(), stays, "{kind:?}");
            assert!(note.is_some() && apart(&d, &back) < 700, "{kind:?}: {}", apart(&d, &back));
        }
    }

    #[test]
    fn shapes_stay_shapes() {
        for ppi in [None, Some(300.0)] {
            let mut d = Document::new(1, "one", 160, 100, None);
            d.state.ppi = ppi;
            d.add_vector_layer();
            let id = d.active_layer().id;
            let ink = crate::vector::Style::new(Some(Rgba::from_u8(200, 30, 20)), Some(Rgba::BLACK), 4.0);
            d.edit_vector(id, "s", |v| {
                v.add(Kind::Path(Path::ellipse(vec2(60.0, 30.0), vec2(140.0, 90.0))), ink.clone(), Affine::rotate(0.1));
            });
            let (back, note) = again(&d);
            assert_eq!(note, None);
            assert!(back.state.layers[1].vector.is_some());
            assert!(apart(&d, &back) < 1000, "{}", apart(&d, &back));
        }
    }

    #[test]
    fn frames_guides_and_selections_go_along() {
        let mut d = colourful();
        d.state.ppi = Some(144.0);
        let guide = |a, b| Ruler::new(RulerKind::Guide, &[a, b]);
        let guides = vec![guide(vec2(0.0, 30.0), vec2(160.0, 30.0)), guide(vec2(45.0, 0.0), vec2(45.0, 100.0))];
        d.state.rulers = guides.clone();
        let area = Selection::from_rect(160, 100, IRect::new(10, 5, 80, 20));
        d.state.kept.push(Kept { name: "Sky".to_owned(), area: area.into() });
        for colour in [None, Some(Rgba::from_u8(255, 0, 0)), None, Some(Rgba::from_u8(0, 255, 0))] {
            d.add_frame(true);
            if let Some(c) = colour {
                d.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 160, 30), c.to_px());
            }
        }
        for (f, t) in d.state.frames.iter_mut().zip([100, 200, 50, 150, 100]) {
            f.duration = t;
        }
        d.state.show_frame(0);
        d.state.active = 0;
        let (mut back, note) = again(&d);
        assert_eq!((note, back.state.ppi, back.state.active), (None, Some(144.0), 0));
        assert_eq!(back.state.rulers, guides);
        assert_eq!((back.state.kept[0].name.as_str(), back.state.kept[0].area.get(20, 10)), ("Sky", 255));
        // Those that look alike are one frame.
        let times: Vec<u32> = back.state.frames.iter().map(|f| f.duration).collect();
        assert_eq!(times, [300, 200, 100]);
        for (mine, theirs) in [(0, 0), (1, 0), (2, 1), (3, 1), (4, 2)] {
            d.state.show_frame(mine);
            back.state.show_frame(theirs);
            assert!(apart(&d, &back) < 300, "{mine}");
        }
    }

    #[test]
    fn a_beat_that_all_frames_keep_to() {
        let of = |times: &[u32]| {
            let frames: Vec<Frame> = times.iter().map(|t| Frame { duration: *t }).collect();
            beat(&frames)
        };
        assert_eq!(of(&[100, 200, 50]), (20, vec![0, 2, 6, 7]));
        assert_eq!(of(&[42, 42]), (24, vec![0, 1, 2]));
        assert_eq!(of(&[1000]), (1, vec![0, 1]));
    }
}
