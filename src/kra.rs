//! Reading Krita's documents: a zip with the list of layers as XML, and for
//! each layer its paint in packed tiles, its shapes as SVG, or the settings
//! of its filter.

use crate::adobe::{Bytes, Object};
use crate::anim::{Cel, DURATIONS, Frame, MAX_FRAMES};
use crate::blend::BlendMode;
use crate::color::{Px, Rgba, hsl_to_rgb};
use crate::colorspace::ColorSpace;
use crate::curve::Curve;
use crate::document::{DocId, Document, Group, Layer, LayerMask, MAX_DEPTH};
use crate::filters::{Effect, EffectKind};
use crate::gradient::{Mix, Stop, Stops};
use crate::kept::Kept;
use crate::live::{Live, LiveFilter};
use crate::looks::Style;
use crate::mixing::{Balance, Mixer};
use crate::numbers::{Numbers, Sort, Width, put};
use crate::photo::Greys;
use crate::psd_looks::{self, Patterns};
use crate::selection::Selection;
use crate::tiles::{IRect, TILE, TileLayer, tile_index};
use crate::tones::{Curves, GradientMap};
use crate::vector::Vector;
use rayon::prelude::*;
use std::collections::{BTreeSet, HashMap};
use std::io::{Cursor, Read};
use std::sync::Arc;

/// No part of a file is read beyond this.
const LARGEST: u64 = 2 << 30;
/// Nor are more layers, which could be there by being named over and over.
const MOST_LAYERS: usize = 10_000;

/// The ways of blending there are here as well, and whether they come out
/// the same.
const MODES: [(&str, BlendMode, bool); 38] = [
    ("normal", BlendMode::Normal, true),
    ("copy", BlendMode::Normal, true),
    ("multiply", BlendMode::Multiply, true),
    ("screen", BlendMode::Screen, true),
    ("overlay", BlendMode::Overlay, true),
    ("darken", BlendMode::Darken, true),
    ("lighten", BlendMode::Lighten, true),
    ("dodge", BlendMode::ColorDodge, true),
    ("burn", BlendMode::ColorBurn, true),
    ("hard_light", BlendMode::HardLight, true),
    ("soft_light", BlendMode::SoftLight, true),
    ("soft_light_svg", BlendMode::SoftLight, true),
    ("diff", BlendMode::Difference, true),
    ("exclusion", BlendMode::Exclusion, true),
    ("add", BlendMode::Add, true),
    ("linear_dodge", BlendMode::Add, true),
    ("subtract", BlendMode::Subtract, true),
    ("hue", BlendMode::Hue, true),
    ("saturation", BlendMode::Saturation, true),
    ("color", BlendMode::Color, true),
    ("luminize", BlendMode::Luminosity, true),
    ("hue_hsl", BlendMode::Hue, false),
    ("hue_hsv", BlendMode::Hue, false),
    ("hue_hsi", BlendMode::Hue, false),
    ("saturation_hsl", BlendMode::Saturation, false),
    ("saturation_hsv", BlendMode::Saturation, false),
    ("saturation_hsi", BlendMode::Saturation, false),
    ("color_hsl", BlendMode::Color, false),
    ("color_hsv", BlendMode::Color, false),
    ("color_hsi", BlendMode::Color, false),
    ("linear_burn", BlendMode::LinearBurn, true),
    ("darker color", BlendMode::DarkerColor, true),
    ("lighter color", BlendMode::LighterColor, true),
    ("vivid_light", BlendMode::VividLight, true),
    ("linear light", BlendMode::LinearLight, true),
    ("pin_light", BlendMode::PinLight, true),
    ("hard_mix_photoshop", BlendMode::HardMix, true),
    ("divide", BlendMode::Divide, true),
];

type Node<'a> = roxmltree::Node<'a, 'a>;

/// A row with all that is in it, while it is not yet known where it goes.
#[derive(Clone)]
struct Unit {
    layer: Layer,
    /// Bottom to top.
    inside: Vec<Unit>,
    /// It is seen only where there is something below it in its group.
    inherits: bool,
    uuid: String,
    /// What it is a copy of, and how far that is moved.
    copy_of: Option<(String, i32, i32)>,
}

/// The pictures of a layer over time: when each is first seen, and which.
struct Key {
    time: i32,
    pixels: TileLayer,
}

struct Reader<'a> {
    zip: zip::ZipArchive<Cursor<&'a [u8]>>,
    doc: Document,
    /// What is in the folder for layers, by the end of its name.
    files: HashMap<String, String>,
    icc: Option<Vec<u8>>,
    /// By what the colours are and the profile they have.
    numbers: Vec<(Sort, Option<Vec<u8>>, bool, Numbers)>,
    /// By the id of the layer.
    keys: HashMap<u64, Vec<Key>>,
    /// The effects of layers, by their ids.
    styles: HashMap<String, Style>,
    lost: BTreeSet<&'static str>,
    count: usize,
}

/// What the name of a colour space says: what the colours are, and how wide
/// the numbers.
fn sort_of(name: &str) -> Option<(Sort, Width)> {
    let sorts = [("RGBA", Sort::Rgb), ("GRAYA", Sort::Grey), ("CMYK", Sort::Inks), ("LABA", Sort::Lab)];
    let (start, sort) = sorts.into_iter().find(|(start, _)| name.starts_with(start))?;
    let rest = name[start.len()..].trim_start_matches('A');
    let width = match rest {
        "U8" => Width::Byte,
        "16" | "U16" => Width::Short,
        "F16" => Width::Half,
        "F32" => Width::Float,
        // This one has never had another.
        "" if sort == Sort::Lab => Width::Short,
        "" => Width::Byte,
        _ => return None,
    };
    Some((sort, width))
}

/// Unpack what LZF packed.
fn unpack(packed: &[u8], size: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(size);
    let mut at = 0;
    while at < packed.len() {
        let c = packed[at] as usize;
        at += 1;
        if c < 32 {
            out.extend_from_slice(packed.get(at..at + c + 1)?);
            at += c + 1;
        } else {
            let mut n = (c >> 5) + 2;
            if n == 9 {
                n += *packed.get(at)? as usize;
                at += 1;
            }
            let back = ((c & 31) << 8 | *packed.get(at)? as usize) + 1;
            at += 1;
            let from = out.len().checked_sub(back)?;
            for i in from..from + n {
                out.push(out[i]);
            }
        }
        if out.len() > size {
            return None;
        }
    }
    (out.len() == size).then_some(out)
}

/// A tile of a picture, still packed, by where its first pixel is.
struct Tile<'a> {
    x: i32,
    y: i32,
    data: &'a [u8],
}

/// A picture as it is in the file.
struct Packed<'a> {
    side: [i32; 2],
    /// Bytes to a pixel.
    pixel: usize,
    tiles: Vec<Tile<'a>>,
}

impl<'a> Packed<'a> {
    fn read(data: &'a [u8]) -> Result<Self, String> {
        let odd = || "the picture of a layer makes no sense".to_owned();
        let mut at = 0;
        let mut line = || -> Result<(&'a str, usize), String> {
            let n = data[at..].iter().take(128).position(|b| *b == b'\n').ok_or_else(odd)?;
            let text = std::str::from_utf8(&data[at..at + n]).map_err(|_| odd())?;
            at += n + 1;
            Ok((text, at))
        };
        let (mut side, mut pixel) = ([64; 2], 0);
        let (count, mut at) = loop {
            let (text, at) = line()?;
            let (name, value) = text.split_once(' ').ok_or_else(odd)?;
            let value: usize = value.trim().parse().map_err(|_| odd())?;
            match name {
                "VERSION" if value != 2 => return Err("its layers are packed in a way that is not known".to_owned()),
                "VERSION" => {}
                "TILEWIDTH" => side[0] = value as i32,
                "TILEHEIGHT" => side[1] = value as i32,
                "PIXELSIZE" => pixel = value,
                "DATA" => break (value, at),
                _ => return Err(odd()),
            }
        };
        if side.iter().any(|s| !(1..=1024).contains(s)) || !(1..=64).contains(&pixel) {
            return Err(odd());
        }
        let mut tiles = Vec::new();
        for _ in 0..count {
            let n = data[at..].iter().take(128).position(|b| *b == b'\n').ok_or_else(odd)?;
            let text = std::str::from_utf8(&data[at..at + n]).map_err(|_| odd())?;
            at += n + 1;
            let parts: Vec<&str> = text.split(',').collect();
            let &[x, y, "LZF", size] = parts.as_slice() else { return Err(odd()) };
            let (x, y) = (x.parse().map_err(|_| odd())?, y.parse().map_err(|_| odd())?);
            let size: usize = size.parse().map_err(|_| odd())?;
            let data = data.get(at..).and_then(|d| d.get(..size)).ok_or_else(odd)?;
            at += size;
            tiles.push(Tile { x, y, data });
        }
        Ok(Self { side, pixel, tiles })
    }

    /// The bytes of a tile, pixel after pixel.
    fn bytes(&self, tile: &Tile) -> Result<Vec<u8>, String> {
        let area = (self.side[0] * self.side[1]) as usize;
        let size = area * self.pixel;
        match tile.data.split_first() {
            Some((0, plain)) if plain.len() == size => Ok(plain.to_vec()),
            // Packed, first the first bytes of all pixels, then the second.
            Some((1, packed)) => {
                let planes = unpack(packed, size).ok_or("the picture of a layer cannot be unpacked")?;
                let mut out = vec![0; size];
                for (plane, data) in planes.chunks_exact(area).enumerate() {
                    out.iter_mut().skip(plane).step_by(self.pixel).zip(data).for_each(|(o, d)| *o = *d);
                }
                Ok(out)
            }
            _ => Err("the picture of a layer is cut short".to_owned()),
        }
    }

    /// The whole as paint, moved and with its tiles turned to it by `of`.
    /// `beyond` is what there is where no tile is.
    fn paint(
        &self,
        (w, h): (i32, i32),
        (dx, dy): (i32, i32),
        beyond: Px,
        of: impl Fn(&[u8]) -> Result<Vec<Px>, String> + Sync,
    ) -> Result<TileLayer, String> {
        let mut layer = TileLayer::new(w, h);
        if beyond[3] != 0 {
            layer.fill(beyond);
        }
        let place = |t: &Tile| {
            let (x, y) = (t.x.saturating_add(dx), t.y.saturating_add(dy));
            IRect::new(x, y, x.saturating_add(self.side[0]), y.saturating_add(self.side[1]))
        };
        let seen: Vec<&Tile> = self.tiles.iter().filter(|t| !place(t).intersect(layer.bounds()).is_empty()).collect();
        // Some at a time, so that they need not all be unpacked at once.
        for some in seen.chunks(256) {
            let blocks: Vec<Vec<Px>> = some.par_iter().map(|t| of(&self.bytes(t)?)).collect::<Result<_, String>>()?;
            for (tile, block) in some.iter().zip(blocks) {
                put(&mut layer, place(tile), &block);
            }
        }
        let all = layer.bounds();
        layer.compact(all);
        Ok(layer)
    }
}

/// How much is let through, as the paint of a mask.
fn shade(v: u8) -> Px {
    let v = v as u16 * 257;
    [v, v, v, 65535]
}

fn whole(node: Node, name: &str) -> i32 {
    node.attribute(name).and_then(|v| v.parse::<f32>().ok()).filter(|v| v.abs() < 1e6).map_or(0, |v| v.round() as i32)
}

fn is(node: Node, name: &str) -> bool {
    node.attribute(name) == Some("1")
}

fn elements<'a>(node: Node<'a>, list: &'a str, each: &'a str) -> impl DoubleEndedIterator<Item = Node<'a>> {
    let list = node.children().find(move |n| n.tag_name().name() == list);
    list.into_iter().flat_map(|l| l.children()).filter(move |n| n.tag_name().name() == each)
}

fn xml(text: &str) -> Result<roxmltree::Document<'_>, String> {
    let options = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
    roxmltree::Document::parse_with_options(text, options).map_err(|e| format!("its list of layers is not sound XML: {e}"))
}

impl Reader<'_> {
    fn bytes(&mut self, name: &str) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        self.zip.by_name(name).ok()?.take(LARGEST).read_to_end(&mut out).map_err(|e| log::warn!("{name}: {e}")).ok()?;
        Some(out)
    }

    /// A file of a layer, and its name to the full.
    fn file(&mut self, name: &str) -> Option<Vec<u8>> {
        let name = self.files.get(name)?.clone();
        self.bytes(&name)
    }

    fn size(&self) -> (i32, i32) {
        (self.doc.width(), self.doc.height())
    }

    /// The paint in a file of that name.
    fn picture(&mut self, file: &str, space: &str, moved: (i32, i32)) -> Result<TileLayer, String> {
        let (w, h) = self.size();
        let Some(data) = self.file(file) else {
            self.lost.insert("the pictures of some layers are missing");
            return Ok(TileLayer::new(w, h));
        };
        let (sort, width) = sort_of(space).ok_or_else(|| format!("its layers have colours of a kind that is not known ({space})"))?;
        let packed = Packed::read(&data)?;
        let channels = sort.channels() + 1;
        if packed.pixel != channels * width.bytes() {
            return Err("the picture of a layer makes no sense".to_owned());
        }
        // The frames of a layer share the profile of its first picture.
        let first = file.rsplit_once(".f").filter(|(_, n)| n.parse::<u32>().is_ok()).map_or(file, |(first, _)| first);
        let icc = self.file(&format!("{first}.icc")).or_else(|| self.icc.clone());
        let key = (sort, icc, width.is_float());
        let place = match self.numbers.iter().position(|(s, i, l, _)| (*s, i, *l) == (key.0, &key.1, key.2)) {
            Some(place) => place,
            None => {
                let numbers = Numbers::new(key.0, key.1.as_deref(), key.2, &self.doc.state.space)?;
                self.numbers.push((key.0, key.1, key.2, numbers));
                self.numbers.len() - 1
            }
        };
        let numbers = &self.numbers[place].3;
        let pixel = |p: &[u8]| {
            let mut out = [0.0; 5];
            for (o, b) in out.iter_mut().zip(p.chunks_exact(width.bytes())) {
                *o = width.read(b, true);
            }
            match sort {
                // Blue comes first in whole numbers.
                Sort::Rgb if !width.is_float() => out.swap(0, 2),
                Sort::Inks if width.is_float() => out[..4].iter_mut().for_each(|v| *v /= 100.0),
                Sort::Lab if width.is_float() => {
                    out = [out[0] / 100.0, (out[1] + 128.0) / 255.0, (out[2] + 128.0) / 255.0, out[3], 0.0];
                }
                _ => {}
            }
            out
        };
        let tile = |bytes: &[u8]| numbers.paint(&bytes.chunks_exact(packed.pixel).map(pixel).collect::<Vec<_>>());
        let beyond = self.zip.by_name(&format!("{}.defaultpixel", self.files[file])).ok().and_then(|mut f| {
            let mut pixel = vec![0; packed.pixel];
            f.read_exact(&mut pixel).ok()?;
            Some(pixel)
        });
        let beyond = beyond.map(|p| tile(&p)).transpose()?.map_or([0; 4], |p| p[0]);
        packed.paint((w, h), moved, beyond, tile)
    }

    /// How much of a layer shows, in a file of that name. Nothing if it is all.
    fn cover(&mut self, file: &str, moved: (i32, i32)) -> Result<Option<TileLayer>, String> {
        let Some(data) = self.file(&format!("{file}.pixelselection")) else { return Ok(None) };
        let packed = Packed::read(&data)?;
        if packed.pixel != 1 {
            return Err("a mask makes no sense".to_owned());
        }
        let beyond = self.file(&format!("{file}.pixelselection.defaultpixel")).and_then(|b| b.first().copied()).unwrap_or(0);
        let of = |b: &[u8]| Ok(b.iter().map(|v| shade(*v)).collect());
        let cover = packed.paint(self.size(), moved, shade(beyond), of)?;
        Ok((!is_all(&cover, |p| p[0] == 65535)).then_some(cover))
    }

    /// The effects of all layers, which are kept as in a file of Photoshop's for
    /// styles.
    fn take_styles(&mut self, bytes: &[u8]) -> Result<(), String> {
        let mut b = Bytes(bytes);
        b.take(8)?;
        let size = b.u32()? as usize;
        let mut patterns = Patterns::new();
        crate::psd::take_patterns(&mut Bytes(b.take(size)?), &mut patterns)?;
        let mut lost = Vec::new();
        for _ in 0..b.u32()? {
            let size = b.u32()? as usize;
            let mut one = Bytes(b.take(size)?);
            b.take(((4 - size % 4) % 4).min(b.0.len()))?;
            let about = Object::read(&mut one)?;
            let style = Object::read(&mut one)?;
            if let (Some(id), Some(looks)) = (about.text("Idnt"), style.object("Lefx")) {
                let light = looks.number("gblA").unwrap_or(120.0);
                let style = psd_looks::read_all(looks, light, &patterns, &self.doc.state.space, &mut lost);
                self.styles.insert(id.to_owned(), style);
            }
        }
        self.lost.extend(lost);
        Ok(())
    }

    /// The settings of a filter, by their names.
    fn settings(&mut self, file: &str) -> HashMap<String, String> {
        let text = self.file(&format!("{file}.filterconfig")).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let Ok(tree) = xml(&text) else { return HashMap::new() };
        let params = tree.descendants().filter(|n| n.tag_name().name() == "param");
        params.filter_map(|n| Some((n.attribute("name")?.to_owned(), n.text().unwrap_or("").to_owned()))).collect()
    }

    /// The whole image covered with a pattern that is in the file.
    fn pattern(&mut self, settings: &HashMap<String, String>) -> Option<TileLayer> {
        let names = self.zip.file_names().flatten().filter(|n| n.starts_with("resources/patterns/"));
        let mut names: Vec<String> = names.map(|n| n.into_owned()).collect();
        // Without a name it is the only one there is.
        match settings.get("pattern") {
            Some(name) => names.retain(|n| n.ends_with(&format!("/{}", name.trim()))),
            None => names.truncate(if names.len() == 1 { 1 } else { 0 }),
        }
        let bytes = self.bytes(names.first()?)?;
        let (tile, w, h) = match crate::gimp::read_pat(&bytes) {
            Ok((_, p)) => (TileLayer::from_rgba8(p.w as i32, p.h as i32, p.px.as_flattened()), p.w as i32, p.h as i32),
            Err(_) => crate::io::decode_picture(&bytes)?,
        };
        let convert = ColorSpace::srgb().converter_to(&self.doc.state.space);
        let tile = convert.map_or_else(|| tile.clone(), |c| c.layer(&tile));
        let (wide, high) = self.size();
        let mut all = TileLayer::new(wide, high);
        all.for_each_tile_mut(IRect::new(0, 0, wide, high), |t, r| {
            for y in r.y0..r.y1 {
                for x in r.x0..r.x1 {
                    t[tile_index(x, y)] = tile.get(x % w, y % h);
                }
            }
        });
        Some(all)
    }

    fn new_layer(&mut self, node: Node, pixels: TileLayer) -> Layer {
        self.doc.push_layer(node.attribute("name").unwrap_or("Layer"), pixels);
        let mut layer = self.doc.state.layers.pop().expect("one was put there");
        layer.visible = node.attribute("visible") != Some("0");
        layer.locked = is(node, "locked");
        // Blue, green, yellow, orange, brown, red, violet and grey.
        layer.label = [0, 5, 4, 3, 2, 2, 1, 6, 7].get(whole(node, "colorlabel").max(0) as usize).copied().unwrap_or(0);
        layer.opacity = node.attribute("opacity").and_then(|v| v.parse::<f32>().ok()).map_or(1.0, |v| (v / 255.0).clamp(0.0, 1.0));
        let mode = node.attribute("compositeop").unwrap_or("normal");
        match MODES.iter().find(|(name, ..)| *name == mode) {
            Some((_, blend, same)) => {
                layer.blend = *blend;
                if !same {
                    self.lost.insert("the way some layers are blended only comes near");
                }
            }
            None => {
                self.lost.insert("some layers are blended in a way there is not here, and are normal now");
            }
        }
        layer
    }

    /// Bottom to top, the rows in a list of them.
    fn rows(&mut self, parent: Node, depth: u8) -> Result<Vec<Unit>, String> {
        let mut out = Vec::new();
        for node in elements(parent, "layers", "layer").rev() {
            self.count += 1;
            if self.count > MOST_LAYERS {
                return Err("it has too many layers".to_owned());
            }
            if let Some(unit) = self.row(node, depth)? {
                out.push(unit);
            }
        }
        Ok(out)
    }

    fn row(&mut self, node: Node, depth: u8) -> Result<Option<Unit>, String> {
        let (w, h) = self.size();
        let file = node.attribute("filename").unwrap_or("").to_owned();
        let moved = (whole(node, "x"), whole(node, "y"));
        let blank = TileLayer::new(w, h);
        let mut inside = Vec::new();
        let mut copy_of = None;
        let mut layer = match node.attribute("nodetype").unwrap_or("") {
            "paintlayer" => {
                let space = node.attribute("colorspacename").unwrap_or("RGBA");
                let keys = match node.attribute("keyframes") {
                    Some(keys) => self.keys(keys, space)?,
                    None => Vec::new(),
                };
                let pixels = match keys.first() {
                    Some(key) => key.pixels.clone(),
                    None => self.picture(&file, space, moved)?,
                };
                let layer = self.new_layer(node, pixels);
                if !keys.is_empty() {
                    self.keys.insert(layer.id, keys);
                }
                layer
            }
            "grouplayer" => {
                if depth >= MAX_DEPTH {
                    return Err("it has more groups within groups than there can be here".to_owned());
                }
                inside = self.rows(node, depth + 1)?;
                let mut layer = self.new_layer(node, blank);
                layer.group = Some(Group { isolate: !is(node, "passthrough"), folded: is(node, "collapsed") });
                layer
            }
            "shapelayer" => {
                let text = self.file(&format!("{file}.shapelayer/content.svg")).unwrap_or_default();
                let mut layer = self.new_layer(node, blank);
                let drawn = crate::svg::read_sized(&String::from_utf8_lossy(&text), "", 0, &crate::io::decode_picture, Some((w, h)));
                let rows = match drawn {
                    Ok((drawn, _)) => drawn.state.layers,
                    Err(e) => {
                        log::info!("no shapes on “{}”: {e}", layer.name);
                        Vec::new()
                    }
                };
                let space = self.doc.state.space.clone();
                let taken = |mut row: Layer, of: &mut Self| {
                    of.doc.push_layer("", TileLayer::new(w, h));
                    row.id = of.doc.state.layers.pop().map_or(0, |l| l.id);
                    if let Some(vector) = &row.vector {
                        row.pixels = vector.render(w, h, &space);
                    } else if let Some(convert) = ColorSpace::srgb().converter_to(&space) {
                        row.pixels = convert.layer(&row.pixels);
                    }
                    row
                };
                let rows: Vec<Layer> = rows.into_iter().map(|row| taken(row, self)).collect();
                match rows.as_slice() {
                    [] => layer.vector = Some(Arc::new(Vector::default())),
                    [one] => (layer.vector, layer.pixels) = (one.vector.clone(), one.pixels.clone()),
                    _ => {
                        layer.group = Some(Group { isolate: true, folded: true });
                        inside = nested(rows);
                    }
                }
                if moved != (0, 0) {
                    layer.pixels = layer.pixels.shifted(w, h, moved.0, moved.1);
                    layer.vector = None;
                }
                layer
            }
            "clonelayer" => {
                copy_of = node.attribute("clonefromuuid").map(|of| (of.to_owned(), moved.0, moved.1));
                self.new_layer(node, blank)
            }
            "adjustmentlayer" => {
                let settings = self.settings(&file);
                let name = node.attribute("filtername").unwrap_or("");
                let found = effect_of(name, &settings).filter(|(e, _)| EffectKind::ADJUSTMENTS.contains(&e.kind()));
                let Some((effect, same)) = found else {
                    self.lost.insert("filter layers of a kind there is not here were left out");
                    return Ok(None);
                };
                if !same {
                    self.lost.insert("some filters only come near what they were");
                }
                let mut layer = self.new_layer(node, blank);
                layer.adjust = Some(effect);
                layer.mask = self.cover(&file, moved)?.map(|pixels| LayerMask { pixels, on: true });
                layer
            }
            "generatorlayer" => {
                let settings = self.settings(&file);
                let all = match node.attribute("generatorname") {
                    Some("color") => settings.get("color").and_then(|c| colour_of(c)).map(|colour| {
                        let mut all = blank;
                        all.fill(self.doc.state.space.color_from_srgb(colour).to_px());
                        all
                    }),
                    Some("pattern") => self.pattern(&settings),
                    _ => None,
                };
                let Some(all) = all else {
                    self.lost.insert("fill layers of a kind there is not here were left out");
                    return Ok(None);
                };
                let mut layer = self.new_layer(node, all);
                layer.mask = self.cover(&file, moved)?.map(|pixels| LayerMask { pixels, on: true });
                layer
            }
            "filelayer" => {
                self.lost.insert("layers that show another file are empty");
                self.new_layer(node, blank)
            }
            _ => return Ok(None),
        };
        layer.alpha_lock = node.attribute("channellockflags").is_some_and(|f| f.len() > 1 && f.ends_with('0'));
        // What is not worked on: when opacity is not, the row is seen only
        // where there is something below it.
        let flags = node.attribute("channelflags").unwrap_or("");
        let inherits = flags.len() > 1 && flags.ends_with('0');
        if flags.trim_end_matches('0').contains('0') {
            self.lost.insert("layers that leave some channels alone work on all of them");
        }
        let style = node.attribute("layerstyle").and_then(|id| self.styles.get(id.trim_matches(['{', '}'])));
        layer.style = style.filter(|s| !s.looks.is_empty()).map(|s| Arc::new(s.clone()));
        self.masks(node, &mut layer)?;
        Ok(Some(Unit { layer, inside, inherits, uuid: node.attribute("uuid").unwrap_or("").to_owned(), copy_of }))
    }

    fn masks(&mut self, node: Node, layer: &mut Layer) -> Result<(), String> {
        let mut filters = Vec::new();
        for node in elements(node, "masks", "mask").rev() {
            let file = node.attribute("filename").unwrap_or("").to_owned();
            let moved = (whole(node, "x"), whole(node, "y"));
            let on = node.attribute("visible") != Some("0");
            match node.attribute("nodetype").unwrap_or("") {
                "transparencymask" => {
                    let Some(pixels) = self.cover(&file, moved)? else { continue };
                    match &mut layer.mask {
                        None => layer.mask = Some(LayerMask { pixels, on }),
                        // Of one that is off there is no need.
                        Some(_) if !on => {
                            self.lost.insert("of several masks on a layer, those that were off were left out");
                        }
                        Some(mask) if !mask.on => *mask = LayerMask { pixels, on },
                        Some(mask) => both(&mut mask.pixels, &pixels),
                    }
                }
                "filtermask" => {
                    let settings = self.settings(&file);
                    let name = node.attribute("filtername").unwrap_or("");
                    let found = effect_of(name, &settings).filter(|_| layer.has_paint());
                    let Some((effect, same)) = found.filter(|(e, _)| crate::live::kinds().any(|k| k == e.kind())) else {
                        self.lost.insert("filter masks of a kind there is not here were left out");
                        continue;
                    };
                    if !same {
                        self.lost.insert("some filters only come near what they were");
                    }
                    if self.cover(&file, moved)?.is_some() {
                        self.lost.insert("filter masks work on all of their layer");
                    }
                    filters.push(LiveFilter { on, ..LiveFilter::new(effect) });
                }
                "selectionmask" => self.keep(node)?,
                _ => {
                    self.lost.insert("masks that transform or colour were left out");
                }
            }
        }
        if !filters.is_empty() {
            layer.live = Some(Arc::new(Live::new(filters).checked()));
        }
        Ok(())
    }

    /// Keep a selection that is in the file.
    fn keep(&mut self, node: Node) -> Result<(), String> {
        let moved = (whole(node, "x"), whole(node, "y"));
        let Some(cover) = self.cover(node.attribute("filename").unwrap_or(""), moved)? else { return Ok(()) };
        let (w, h) = self.size();
        let area = Selection::from_fn(w, h, cover.bounds(), |x, y| (cover.get(x, y)[0] >> 8) as u8);
        if !area.is_empty() && self.doc.state.kept.len() < crate::kept::MOST {
            let name = node.attribute("name").unwrap_or("Selection").to_owned();
            self.doc.state.kept.push(Kept { name, area: Arc::new(area) });
        }
        Ok(())
    }

    /// The pictures of a layer that changes, in order of time.
    fn keys(&mut self, file: &str, space: &str) -> Result<Vec<Key>, String> {
        let Some(text) = self.file(file).map(|b| String::from_utf8_lossy(&b).into_owned()) else { return Ok(Vec::new()) };
        let tree = xml(&text)?;
        let mut keys: Vec<Key> = Vec::new();
        for channel in tree.root_element().children().filter(|n| n.tag_name().name() == "channel") {
            if channel.attribute("name") != Some("content") {
                self.lost.insert("what changes over time besides the pictures was left out");
                continue;
            }
            for key in channel.children().filter(|n| n.tag_name().name() == "keyframe") {
                if keys.len() >= MAX_FRAMES {
                    break;
                }
                let Some(frame) = key.attribute("frame") else { continue };
                let offset = key.children().find(|n| n.tag_name().name() == "offset");
                let moved = offset.map_or((0, 0), |o| (whole(o, "x"), whole(o, "y")));
                let pixels = self.picture(frame, space, moved)?;
                keys.push(Key { time: whole(key, "time"), pixels });
            }
        }
        keys.sort_by_key(|k| k.time);
        keys.dedup_by_key(|k| k.time);
        Ok(keys)
    }

    /// Put the rows in the document, each group above what is in it.
    fn lay(&mut self, units: Vec<Unit>, depth: u8) {
        for unit in units {
            self.lay(unit.inside, depth + 1);
            self.doc.state.layers.push(Layer { depth, ..unit.layer });
        }
    }

    /// Make frames of the times at which any layer changes.
    fn animate(&mut self, image: Node) {
        let Some(about) = image.children().find(|n| n.tag_name().name() == "animation") else { return };
        let child = |name: &str| about.children().find(|n| n.tag_name().name() == name);
        let rate = child("framerate").and_then(|n| n.attribute("value")?.parse::<f32>().ok()).filter(|r| (0.01..=1000.0).contains(r));
        let (from, to) = child("range").map_or((0, 0), |n| (whole(n, "from"), whole(n, "to")));
        let now = child("currentTime").map_or(0, |n| whole(n, "value"));
        // Without one that is set, the first and the last change are the ends.
        let last = self.keys.values().flatten().map(|k| k.time).max().unwrap_or(0);
        let to = if to > from { to } else { last };
        let mut times: BTreeSet<i32> = self.keys.values().flatten().map(|k| k.time).filter(|t| (from..=to).contains(t)).collect();
        times.insert(from);
        let times: Vec<i32> = times.into_iter().take(MAX_FRAMES).collect();
        let shown = |keys: &[Key], time: i32| keys.iter().rposition(|k| k.time <= time);
        let current = times.iter().rposition(|t| *t <= now).unwrap_or(0);
        let (w, h) = self.size();
        let state = &mut self.doc.state;
        if times.len() > 1 {
            let ends = times[1..].iter().copied().chain([to + 1]);
            let long = |(from, to): (&i32, i32)| {
                let ms = (to - from) as f32 * 1000.0 / rate.unwrap_or(24.0);
                Frame { duration: (ms.round() as u32).clamp(*DURATIONS.start(), *DURATIONS.end()) }
            };
            state.frames = times.iter().zip(ends).map(long).collect();
            state.frame = current;
        }
        for layer in state.layers.iter_mut().filter(|l| l.has_paint()) {
            let Some(keys) = self.keys.get(&layer.id) else {
                layer.still = times.len() > 1;
                continue;
            };
            let cel = |time: &i32| {
                let key = shown(keys, *time);
                let pixels = key.map_or_else(|| TileLayer::new(w, h), |k| keys[k].pixels.clone());
                Cel { link: key.map_or(0, |k| k as u32 + 1), pixels, vector: None, map: None }
            };
            let cels: Vec<Cel> = times.iter().map(cel).collect();
            layer.pixels = cels[current].pixels.clone();
            if cels.len() > 1 {
                layer.cels = cels;
            }
        }
        state.fit_cels();
    }
}

/// Rows in a flat list, each as deep as it says, as rows within rows.
fn nested(rows: Vec<Layer>) -> Vec<Unit> {
    let mut levels: Vec<Vec<Unit>> = vec![Vec::new()];
    for layer in rows {
        let depth = layer.depth as usize;
        let inside = if layer.group.is_some() && levels.len() > depth + 1 { levels.split_off(depth + 1).concat() } else { Vec::new() };
        levels.resize(levels.len().max(depth + 1), Vec::new());
        levels[depth].push(Unit { layer, inside, inherits: false, uuid: String::new(), copy_of: None });
    }
    levels.concat()
}

/// Let through only what both masks do.
fn both(mask: &mut TileLayer, other: &TileLayer) {
    let all = mask.bounds();
    mask.for_each_tile_mut(all, |t, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let i = tile_index(x, y);
                let v = (t[i][0] as u32 * other.get(x, y)[0] as u32 / 65535) as u16;
                t[i] = [v, v, v, 65535];
            }
        }
    });
}

/// Fill in what is a copy of another row, which may be one itself.
fn copied(units: &mut [Unit], doc: &Document, lost: &mut BTreeSet<&'static str>) {
    fn all<'a>(units: &'a [Unit], out: &mut HashMap<String, &'a Unit>) {
        for unit in units {
            out.insert(unit.uuid.clone(), unit);
            all(&unit.inside, out);
        }
    }
    fn fill(units: &mut [Unit], of: &HashMap<String, Unit>, doc: &Document, left: &mut bool, lost: &mut BTreeSet<&'static str>) {
        let (w, h) = (doc.width(), doc.height());
        for unit in units {
            fill(&mut unit.inside, of, doc, left, lost);
            let Some((name, dx, dy)) = &unit.copy_of else { continue };
            let Some(source) = of.get(name) else { continue };
            if source.copy_of.is_some() {
                *left = true;
                continue;
            }
            let (from, to) = (&source.layer, &mut unit.layer);
            if from.adjust.is_some() {
                lost.insert("copies of filter layers are empty");
            } else if from.group.is_some() {
                let mut rows = Document::empty(0, "", w, h);
                rows.state.space = doc.state.space.clone();
                let mut reader = Vec::new();
                flat(std::slice::from_ref(source), 0, &mut reader);
                let top = reader.last_mut().expect("the group itself");
                (top.opacity, top.blend, top.visible) = (1.0, BlendMode::Normal, true);
                rows.state.layers = reader;
                to.pixels = crate::composite::flatten_to_layer(rows.source());
            } else {
                to.pixels = from.pixels.clone();
                to.vector.clone_from(&from.vector);
                to.style.clone_from(&from.style);
                to.live.clone_from(&from.live);
                if to.mask.is_none() {
                    to.mask.clone_from(&from.mask);
                }
            }
            if (*dx, *dy) != (0, 0) {
                to.pixels = to.pixels.shifted(w, h, *dx, *dy);
                to.vector = None;
            }
            unit.copy_of = None;
        }
    }
    // A copy of a copy of a copy, but not one of itself.
    for _ in 0..8 {
        let of = {
            let mut found = HashMap::new();
            all(units, &mut found);
            found.into_iter().map(|(name, unit)| (name, unit.clone())).collect()
        };
        let mut left = false;
        fill(units, &of, doc, &mut left, lost);
        if !left {
            break;
        }
    }
}

/// The rows one after another, as a document has them.
fn flat(units: &[Unit], depth: u8, out: &mut Vec<Layer>) {
    for unit in units {
        flat(&unit.inside, depth + 1, out);
        out.push(Layer { depth, ..unit.layer.clone() });
    }
}

/// What is seen only where there is something below it, as rows that are
/// clipped to one. Where there are several below they are put in a group.
fn clipped(units: Vec<Unit>, depth: u8, doc: &mut Document) -> Vec<Unit> {
    let mut out: Vec<Unit> = Vec::new();
    for mut unit in units {
        unit.inside = clipped(std::mem::take(&mut unit.inside), depth + 1, doc);
        if unit.inherits {
            let solid = |u: &Unit| {
                let l = &u.layer;
                let plain = l.visible && l.opacity >= 1.0 && l.mask.is_none() && l.has_paint() && !l.clip;
                plain && is_all(&l.pixels, |p| p[3] == 65535)
            };
            let bases = out.iter().filter(|u| !u.layer.clip && u.layer.adjust.is_none()).count();
            let base = out.iter().rposition(|u| !u.layer.clip).filter(|i| out[*i].layer.can_be_clip_base());
            if out.is_empty() {
                // With nothing below it nothing of it is seen.
                unit.layer.visible = false;
            } else if !out.iter().any(solid) {
                if (bases > 1 || base.is_none()) && depth < MAX_DEPTH {
                    doc.push_layer("Below", TileLayer::new(doc.width(), doc.height()));
                    let mut layer = doc.state.layers.pop().expect("one was put there");
                    layer.group = Some(Group { isolate: true, folded: false });
                    out = vec![Unit { layer, inside: out, inherits: false, uuid: String::new(), copy_of: None }];
                }
                unit.layer.clip = true;
            }
        }
        out.push(unit);
    }
    out
}

/// Whether every pixel is as `it` says.
fn is_all(pixels: &TileLayer, it: impl Fn(&Px) -> bool) -> bool {
    (0..pixels.tiles_high()).all(|ty| {
        (0..pixels.tiles_wide()).all(|tx| {
            let Some(tile) = pixels.tile(tx, ty) else { return false };
            let (x, y) = (tx * TILE, ty * TILE);
            let r = IRect::new(x, y, x + TILE, y + TILE).intersect(pixels.bounds());
            (r.y0..r.y1).all(|y| (r.x0..r.x1).all(|x| it(&tile[tile_index(x, y)])))
        })
    })
}

/// A colour in the settings of a filter, in sRGB: by its name as on the web,
/// or as XML.
fn colour_of(text: &str) -> Option<Rgba> {
    if let Some(colour) = Rgba::parse_hex(text.trim()) {
        return Some(colour);
    }
    let tree = xml(text).ok()?;
    let rgb = tree.descendants().find(|n| matches!(n.tag_name().name(), "RGB" | "sRGB"))?;
    let [r, g, b] = ["r", "g", "b"].map(|c| rgb.attribute(c).and_then(|v| v.parse::<f32>().ok()));
    Some(Rgba::rgb(r?, g?, b?))
}

/// Five numbers of a filter for levels, as an effect. Nothing if they change
/// nothing.
fn levels(text: &str) -> Option<Effect> {
    let of: Vec<f32> = text.split(';').filter_map(|v| v.trim().parse().ok()).collect();
    let &[black, white, gamma, out_black, out_white] = of.as_slice() else { return None };
    (of != [0.0, 1.0, 1.0, 0.0, 1.0]).then_some(Effect::Levels { black, white, gamma, out_black, out_white })
}

/// A curve as its points, across and up, one after another.
fn curve(text: &str) -> Option<Curve> {
    let point = |p: &str| {
        let mut of = p.split(',').map(|v| v.trim().parse::<f32>().ok().filter(|v| v.is_finite()));
        Some([of.next()??.clamp(0.0, 1.0), of.next()??.clamp(0.0, 1.0)])
    };
    let points: Vec<[f32; 2]> = text.split(';').filter(|p| !p.trim().is_empty()).map(point).collect::<Option<_>>()?;
    (points.len() > 1).then(|| Curve::new(points)).filter(|c| !c.is_plain())
}

/// The filter that does what one of Krita's does, and whether it comes out the
/// same.
fn effect_of(name: &str, settings: &HashMap<String, String>) -> Option<(Effect, bool)> {
    let text = |name: &str| settings.get(name).map_or("", |v| v.trim());
    let number = |name: &str| text(name).parse::<f32>().ok().filter(|v| v.is_finite());
    let or = |name: &str, usual: f32| number(name).unwrap_or(usual);
    let share = |name: &str| (or(name, 0.0) / 100.0).clamp(-1.0, 1.0);
    // How far one of Krita's blurs reaches, as a radius here.
    let soft = |reach: f32| (0.3 * reach + 0.3).clamp(0.3, 1000.0);
    Some(match name {
        "invert" => (Effect::Invert, true),
        "levels" if text("mode") == "channels" => {
            let of: [Option<Effect>; 4] = std::array::from_fn(|i| levels(text(&format!("channel_{i}"))));
            match of {
                [Some(all), None, None, None] => (all, true),
                // One for each channel, as the curves that do the same.
                of => {
                    let curve = |effect: Option<Effect>| {
                        let Some(does) = effect.as_ref().and_then(|e| e.recolour(&ColorSpace::srgb())) else { return Curve::default() };
                        Curve::through(&(0..=255).map(|v| does([v as f32 / 255.0; 3])[0]).collect::<Vec<_>>())
                    };
                    (Effect::Curves(Curves::from_channels(of.map(curve))), true)
                }
            }
        }
        // Of the lightness alone.
        "levels" => match levels(text("lightness")) {
            Some(levels) => (levels, false),
            None => {
                let old = |name: &str, usual: f32| or(name, usual) / 255.0;
                let (black, white) = (old("blackvalue", 0.0), old("whitevalue", 255.0));
                let (out_black, out_white) = (old("outblackvalue", 0.0), old("outwhitevalue", 255.0));
                (Effect::Levels { black, white, gamma: or("gammavalue", 1.0), out_black, out_white }, true)
            }
        },
        "perchannel" => {
            let of = |i: usize| curve(text(&format!("curve{i}")));
            // The fourth is for opacity, the last for hue, saturation and
            // lightness.
            let same = (4..8).all(|i| of(i).is_none());
            (Effect::Curves(Curves::from_channels([0, 1, 2, 3].map(|i| of(i).unwrap_or_default()))), same)
        }
        "hsvadjustment" if text("colorize") == "true" => {
            // By how light it is: from black through the colour to white.
            let (hue, strength, lift) = (or("h", 0.0) / 360.0, share("s").max(0.0), share("v"));
            let light = |v: f32| if lift < 0.0 { v * (1.0 + lift) } else { v + lift * (1.0 - v) };
            let colour = |v: f32| {
                let [r, g, b] = hsl_to_rgb([hue.rem_euclid(1.0), strength, light(v)]);
                Stop { at: v, colour: Rgba::rgb(r, g, b) }
            };
            // Where the colour is at its fullest.
            let middle = if lift < 0.0 { 0.5 / (1.0 + lift) } else { (0.5 - lift) / (1.0 - lift) };
            let middle = (0.01..0.99).contains(&middle).then(|| colour(middle));
            let stops = [Some(colour(0.0)), middle, Some(colour(1.0))].into_iter().flatten().collect();
            (Effect::GradientMap(GradientMap::new(Stops { name: "Colour".to_owned(), stops }, Mix::Plain)), true)
        }
        "hsvadjustment" => {
            let more = share("s");
            let saturation = if more > 0.0 { (more + 2.0 * more * more).min(1.0) } else { more };
            let (hue, lift) = (or("h", 0.0).clamp(-180.0, 180.0), share("v"));
            if hue == 0.0 && more == 0.0 {
                // Mixed with white or with black.
                let (out_black, out_white) = (lift.max(0.0), 1.0 + lift.min(0.0));
                return Some((Effect::Levels { black: 0.0, white: 1.0, gamma: 1.0, out_black, out_white }, or("type", 0.0) == 1.0));
            }
            (Effect::HueSaturation { hue, saturation, lightness: lift }, or("type", 0.0) == 1.0 && lift == 0.0)
        }
        "colorbalance" => {
            let part = |part: &str| ["cyan_red", "magenta_green", "yellow_blue"].map(|c| share(&format!("{c}_{part}")));
            let keep_light = text("preserve_luminosity") == "true";
            (
                Effect::Balance(Balance { darks: part("shadows"), middles: part("midtones"), lights: part("highlights"), keep_light }),
                !keep_light,
            )
        }
        "desaturate" => {
            let greys = |r: f32, g: f32, b: f32| Effect::Mixer(Mixer { grey: [r, g, b, 0.0], in_greys: true, ..Mixer::default() });
            match or("type", 0.0) as i32 {
                0 => (Effect::HueSaturation { hue: 0.0, saturation: -1.0, lightness: 0.0 }, true),
                1 => (Effect::Desaturate, true),
                2 => (greys(0.299, 0.587, 0.114), true),
                3 => (greys(1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0), true),
                // The least and the most of the three.
                4 => (Effect::Greys(Greys { parts: [0.0; 6], tint: None }), true),
                5 => (Effect::Greys(Greys { parts: [1.0; 6], tint: None }), true),
                _ => (Effect::Desaturate, false),
            }
        }
        // What is light is weighed a little differently.
        "threshold" => (Effect::Threshold { level: (or("threshold", 128.0) / 255.0).clamp(0.0, 1.0) }, false),
        "posterize" => (Effect::Posterize { levels: or("steps", 16.0).clamp(1.0, 255.0) as u32 + 1 }, true),
        "gaussian blur" => {
            let (across, down) = (or("horizRadius", 5.0), or("vertRadius", 5.0));
            (Effect::Blur { radius: soft((across + down) / 2.0) }, across == down)
        }
        "blur" => {
            let (across, down) = (or("halfWidth", 5.0), or("halfHeight", 5.0));
            let even = (0.4 + 0.1 * share("strength").max(0.0)) * ((across + down) / 2.0 + 1.0);
            (Effect::Blur { radius: even.clamp(0.3, 1000.0) }, across == down)
        }
        "motion blur" => {
            let length = or("blurLength", 5.0).clamp(1.0, 2000.0);
            (Effect::MotionBlur { length, angle: -or("blurAngle", 0.0) }, true)
        }
        "lens blur" => {
            let blades = ["Triangle", "Quadrilateral", "Pentagon", "Hexagon", "Heptagon", "Octagon"];
            let blades = blades.iter().position(|b| text("irisShape").starts_with(b)).map_or(0, |i| i as u32 + 3);
            let radius = or("irisRadius", 5.0).clamp(0.5, 500.0);
            (Effect::LensBlur { radius, blades, turn: or("irisRotation", 0.0), glow: 0.0 }, true)
        }
        "unsharp" => {
            let threshold = (or("threshold", 0.0) / 255.0).clamp(0.0, 1.0);
            let same = text("lightnessOnly") != "true";
            (Effect::Sharpen { amount: or("amount", 0.5).clamp(0.0, 10.0), radius: soft(or("halfSize", 1.0)), threshold }, same)
        }
        "gaussianhighpass" => (Effect::HighPass { radius: soft(or("blurAmount", 1.0)) }, true),
        "pixelize" => {
            let (across, down) = (or("pixelWidth", 10.0), or("pixelHeight", 10.0));
            (Effect::Pixelate { size: across.clamp(1.0, 4096.0) as u32 }, across == down)
        }
        _ => return None,
    })
}

/// Read a document. What comes with it says what could not be taken over.
pub fn read(bytes: &[u8], name: &str, id: DocId) -> Result<(Document, Option<String>), String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("not a Krita document: {e}"))?;
    let mut text = String::new();
    zip.by_name("maindoc.xml")
        .map_err(|_| "not a Krita document: its list of layers is missing")?
        .take(LARGEST)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    let tree = xml(&text)?;
    let image = tree.descendants().find(|n| n.tag_name().name() == "IMAGE").ok_or("it has no image in it")?;
    let side = |name: &str| image.attribute(name).and_then(|v| v.parse::<i32>().ok()).filter(|v| (1..=65536).contains(v));
    let (Some(w), Some(h)) = (side("width"), side("height")) else {
        return Err("it does not say how large it is".to_owned());
    };
    let names: Vec<String> = zip.file_names().flatten().map(|n| n.into_owned()).collect();
    let files: HashMap<String, String> = names.iter().filter_map(|n| Some((n.split_once("/layers/")?.1.to_owned(), n.clone()))).collect();
    let styles = names.iter().find(|n| n.ends_with("/annotations/layerstyles.asl")).cloned();
    let icc = names.into_iter().find(|n| n.ends_with("/annotations/icc"));
    let mut reader = Reader {
        zip,
        doc: Document::empty(id, name, w, h),
        files,
        icc: None,
        numbers: Vec::new(),
        keys: HashMap::new(),
        styles: HashMap::new(),
        lost: BTreeSet::new(),
        count: 0,
    };
    reader.icc = icc.and_then(|name| reader.bytes(&name));
    let (sort, width) = sort_of(image.attribute("colorspacename").unwrap_or("RGBA")).unwrap_or((Sort::Rgb, Width::Byte));
    let (space, about) = sort.home(reader.icc.as_deref(), width.is_float());
    reader.doc.state.space = space;
    reader.doc.state.deep = width != Width::Byte;
    let ppi = image.attribute("x-res").and_then(|v| v.parse::<f32>().ok()).filter(|v| (10.0..=*crate::paper::RANGE.end()).contains(v));
    reader.doc.state.ppi = ppi.map(|v| (v * 100.0).round() / 100.0);

    if let Some(styles) = styles.and_then(|name| reader.bytes(&name))
        && let Err(e) = reader.take_styles(&styles)
    {
        log::warn!("the layer effects cannot be read: {e}");
        reader.lost.insert("layer effects");
    }

    let mut units = reader.rows(image, 0)?;
    // Selections of the image itself are among its layers.
    for node in elements(image, "layers", "mask").filter(|n| n.attribute("nodetype") == Some("selectionmask")) {
        reader.keep(node)?;
    }
    copied(&mut units, &reader.doc, &mut reader.lost);
    let units = clipped(units, 0, &mut reader.doc);
    reader.lay(units, 0);
    if reader.doc.state.layers.iter().all(|l| !l.has_paint()) {
        return Err("it has no layers that can be read".to_owned());
    }
    reader.animate(image);
    let Reader { mut doc, lost, .. } = reader;
    doc.state.active = doc.state.layers.iter().rposition(|l| l.has_paint()).unwrap_or(0);
    doc.state.tidy();
    let lost: Vec<&str> = lost.into_iter().collect();
    let note = (!lost.is_empty()).then(|| format!("Not all could be taken over: {}.", lost.join("; ")));
    let notes: Vec<String> = about.into_iter().chain(note).collect();
    Ok((doc, (!notes.is_empty()).then(|| notes.join(" "))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composite::sample_merged;
    use std::io::Write;

    /// A picture of one tile at a place, packed in runs that are not.
    fn tile(at: (i32, i32), pixel: usize, of: impl Fn(usize, usize) -> u8) -> Vec<u8> {
        let mut out = format!("VERSION 2\nTILEWIDTH 64\nTILEHEIGHT 64\nPIXELSIZE {pixel}\nDATA 1\n").into_bytes();
        let planes: Vec<u8> = (0..pixel).flat_map(|p| (0..4096).map(move |i| (i, p))).map(|(i, p)| of(i, p)).collect();
        let packed: Vec<u8> = planes.chunks(32).flat_map(|c| [&[c.len() as u8 - 1], c].concat()).collect();
        write!(out, "{},{},LZF,{}\n\u{1}", at.0, at.1, packed.len() + 1).unwrap();
        out.extend(packed);
        out
    }

    fn plain(at: (i32, i32), colour: [u8; 4]) -> Vec<u8> {
        let [r, g, b, a] = colour;
        tile(at, 4, move |_, p| [b, g, r, a][p])
    }

    fn file(image: &str, layers: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let mut put = |name: &str, data: &[u8]| {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        };
        put("mimetype", b"application/x-krita");
        let text = format!(
            "<!DOCTYPE DOC><DOC xmlns=\"http://www.calligra.org/DTD/krita\"><IMAGE width=\"100\" height=\"80\" name=\"im\" \
             x-res=\"150\" colorspacename=\"RGBA\"><layers>{layers}</layers>{image}</IMAGE></DOC>"
        );
        put("maindoc.xml", text.as_bytes());
        for (name, data) in files {
            put(&format!("im/layers/{name}"), data);
        }
        zip.finish().unwrap().into_inner()
    }

    fn at(doc: &Document, x: i32, y: i32) -> [u8; 4] {
        sample_merged(doc.source(), x, y).map(|v| (v * 255.0).round() as u8)
    }

    #[test]
    fn what_was_packed_is_unpacked() {
        // Three as they are, then two before taken four times over, and a long
        // run of the last one.
        let packed = [2, b'a', b'b', b'c', 6 << 5, 1, 7 << 5, 2, 0];
        assert_eq!(unpack(&packed, 22).unwrap(), b"abcbcbcbcbcccccccccccc");
        assert!(unpack(&packed, 21).is_none() && unpack(&[5, 1], 6).is_none() && unpack(&[0x20, 9], 3).is_none());
    }

    #[test]
    fn layers_come_with_their_places_masks_and_modes() {
        let layers = r#"<layer nodetype="grouplayer" name="Group" opacity="255" visible="1" collapsed="1" colorlabel="6">
            <layers>
              <layer nodetype="paintlayer" name="Inside" filename="l2" channelflags="1110" opacity="255" x="10" y="0"/>
              <layer nodetype="paintlayer" name="Under" filename="l3" opacity="255" channellockflags="1110" locked="1"/>
            </layers></layer>
          <layer nodetype="adjustmentlayer" name="Turned" filename="l4" filtername="invert" opacity="255" visible="0"/>
          <layer nodetype="paintlayer" name="Below" filename="l1" opacity="255" compositeop="multiply">
            <masks><mask nodetype="transparencymask" filename="m1" visible="1"/></masks></layer>"#;
        let files: [(&str, &[u8]); 7] = [
            ("l1", &plain((0, 0), [255, 0, 0, 255])),
            ("l1.defaultpixel", &[255, 0, 0, 255]),
            ("l2", &plain((0, 0), [0, 255, 0, 255])),
            ("l3", &tile((0, 0), 4, |i, p| if i % 64 < 32 { [0, 0, 255, 255][p] } else { 0 })),
            ("m1.pixelselection", &tile((0, 0), 1, |i, _| if i / 64 < 40 { 255 } else { 0 })),
            ("m1.pixelselection.defaultpixel", &[255]),
            ("l4.filterconfig", b"<params/>"),
        ];
        let (doc, note) = read(&file("", layers, &files), "a", 1).unwrap();
        let names: Vec<(&str, u8)> = doc.state.layers.iter().map(|l| (l.name.as_str(), l.depth)).collect();
        assert_eq!(names, [("Below", 0), ("Turned", 0), ("Under", 1), ("Inside", 1), ("Group", 0)]);
        assert_eq!(note, None);
        let of = |name: &str| doc.state.layers.iter().find(|l| l.name == name).unwrap();
        assert!(of("Inside").clip && of("Under").locked && of("Under").alpha_lock && !of("Turned").visible);
        assert!(of("Group").label == 1 && of("Group").group.is_some_and(|g| g.folded && g.isolate));
        assert_eq!((of("Below").blend, of("Turned").adjust.as_ref()), (BlendMode::Multiply, Some(&Effect::Invert)));
        assert_eq!(doc.state.ppi, Some(150.0));
        // Its paint is moved by ten, and stays within what is below it.
        assert_eq!((at(&doc, 5, 5), at(&doc, 15, 5), at(&doc, 40, 5)), ([255, 0, 0, 255], [0, 255, 0, 255], [255, 0, 0, 255]));
        // Where the mask lets nothing through, and beyond all tiles.
        assert_eq!((at(&doc, 40, 50), at(&doc, 90, 75)), ([0; 4], [0, 0, 255, 255]));
    }

    #[test]
    fn what_changes_over_time_becomes_frames() {
        let keys = br#"<keyframes><channel name="content">
            <keyframe time="0" frame="l1"><offset x="0" y="0"/></keyframe>
            <keyframe time="4" frame="l1.f1"><offset x="20" y="0"/></keyframe></channel></keyframes>"#;
        let layers = r#"<layer nodetype="paintlayer" name="Moves" filename="l1" keyframes="l1.keys.xml" opacity="255"/>
          <layer nodetype="paintlayer" name="Stays" filename="l2" opacity="255"/>"#;
        let animation = r#"<animation><framerate value="10"/><range from="0" to="9"/><currentTime value="5"/></animation>"#;
        let files: [(&str, &[u8]); 4] = [
            ("l1", &plain((0, 0), [255, 0, 0, 255])),
            ("l1.f1", &plain((0, 0), [0, 255, 0, 255])),
            ("l2", &plain((0, 0), [0, 0, 255, 255])),
            ("l1.keys.xml", keys),
        ];
        let (mut doc, _) = read(&file(animation, layers, &files), "a", 1).unwrap();
        assert_eq!(doc.state.frames.iter().map(|f| f.duration).collect::<Vec<_>>(), [400, 600]);
        assert_eq!((doc.state.frame, at(&doc, 5, 5), at(&doc, 70, 5)), (1, [0, 0, 255, 255], [0, 255, 0, 255]));
        doc.state.show_frame(0);
        assert_eq!((at(&doc, 5, 5), at(&doc, 70, 5)), ([255, 0, 0, 255], [0; 4]));
    }

    #[test]
    fn broken_files_are_refused_and_do_no_harm() {
        let layers = r#"<layer nodetype="paintlayer" name="One" filename="l1" opacity="255"/>"#;
        let good = plain((0, 0), [255, 0, 0, 255]);
        assert!(read(&file("", layers, &[("l1", &good[..good.len() - 9])]), "a", 1).is_err());
        assert!(read(&file("", layers, &[("l1", b"VERSION 2\nTILEWIDTH 0\nPIXELSIZE 4\nDATA 1\n")]), "a", 1).is_err());
        assert!(read(&file("", "", &[]), "a", 1).is_err() && read(b"PK no", "a", 1).is_err());
        // One whose picture is missing is empty, and that is said.
        let (doc, note) = read(&file("", layers, &[]), "a", 1).unwrap();
        assert!(doc.state.layers[0].pixels.content_bounds().is_empty() && note.unwrap().contains("missing"));
    }

    #[test]
    fn filters_become_those_that_are_here() {
        let of = |name: &str, settings: &[(&str, &str)]| {
            effect_of(name, &settings.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect())
        };
        let hsv = |h: &str, s: &str, v: &str| of("hsvadjustment", &[("type", "1"), ("h", h), ("s", s), ("v", v)]);
        assert!(matches!(hsv("40", "50", "0"), Some((Effect::HueSaturation { hue: 40.0, saturation: 1.0, .. }, true))));
        assert!(matches!(hsv("0", "0", "-30"), Some((Effect::Levels { out_black: 0.0, out_white: 0.7, .. }, true))));
        assert!(matches!(of("posterize", &[("steps", "5")]), Some((Effect::Posterize { levels: 6 }, true))));
        let Some((Effect::Curves(curves), true)) = of("perchannel", &[("curve2", "0,0;0.3,0.6;1,1;")]) else { panic!() };
        assert!(curves.channel(0).is_plain() && (curves.channel(2).at(0.3) - 0.6).abs() < 1e-3);
        let levels = [("mode", "channels"), ("channel_0", "0;1;1;0;1"), ("channel_1", "0.2;0.6;1;0;1")];
        let Some((Effect::Curves(curves), true)) = of("levels", &levels) else { panic!() };
        assert!((curves.channel(1).at(0.4) - 0.5).abs() < 0.01 && curves.channel(0).is_plain());
        assert!(of("oilpaint", &[]).is_none());
    }
}
