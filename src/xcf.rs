//! Reading GIMP's documents: properties and pictures of layers, each found by
//! where in the file it is. Pictures are in tiles of 64 pixels, whose bytes
//! are packed by runs.

use crate::adobe::Bytes;
use crate::blend::BlendMode;
use crate::color::{PX_ZERO, Px, Rgba, linear_to_srgb, srgb_to_linear};
use crate::colorspace::ColorSpace;
use crate::composite::flatten_to_layer;
use crate::curve::Curve;
use crate::document::{DocId, Document, Group, Layer, LayerMask, MAX_DEPTH};
use crate::filters::{Effect, EffectKind};
use crate::indexed::Indexed;
use crate::kept::Kept;
use crate::live::{Live, LiveFilter};
use crate::looks::{self, LookKind};
use crate::mixing::{Balance, Mixer};
use crate::numbers::{Numbers, Sort, Width, put};
use crate::palette::MAX_COLORS;
use crate::photo::Exposure;
use crate::rows::{Row, clipped, is_all, lay};
use crate::rulers::{self, Ruler, RulerKind};
use crate::selection::Selection;
use crate::text::words::Stretch;
use crate::text::{Align, Look, TextOptions, Words, with_fonts};
use crate::tiles::{IRect, TileLayer, tile_index};
use crate::tones::{Curves, GradientMap};
use crate::vector::{Affine, Kind, Paint, Style, TextObject, Vector};
use eframe::egui::vec2;
use rayon::prelude::*;
use std::collections::BTreeSet;
use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const SIDE: i32 = 64;
/// Nothing is larger than this in GIMP.
const LARGEST: i32 = 1 << 19;
/// How much of each colour is in how light another looks.
const LUMA: [f32; 4] = [0.2225, 0.7169, 0.0606, 0.0];
const LARGEST_FILE: u64 = 1 << 32;
const MOST_LAYERS: usize = 10_000;

/// Whether the colours of a way of blending are blended, or laid over those
/// below, by their amounts of light.
#[derive(Clone, Copy, PartialEq, Eq)]
enum By {
    Light,
    Look,
    /// As one likes: it comes out the same.
    Either,
}

/// A way of blending: what comes nearest to it here, and whether that is the
/// same; and by what its colours are blended.
type Mode = (BlendMode, bool, By);

/// Those before GIMP 2.10 go by the look of colours in all they do; those
/// since then lay the colours over one another by their light.
fn mode(number: u32) -> Option<Mode> {
    use {BlendMode as B, By::*};
    Some(match number {
        0 | 28 => (B::Normal, true, Either),
        1 => (B::Dissolve, true, Either),
        20 | 46 => (B::GrainExtract, true, Look),
        21 | 47 => (B::GrainMerge, true, Look),
        3 => (B::Multiply, true, Look),
        30 => (B::Multiply, true, Light),
        4 | 31 => (B::Screen, true, Look),
        5 | 19 | 45 => (B::SoftLight, false, Look),
        23 => (B::Overlay, true, Look),
        6 | 32 => (B::Difference, true, Look),
        7 => (B::Add, true, Look),
        33 => (B::Add, true, Light),
        8 => (B::Subtract, true, Look),
        34 => (B::Subtract, true, Light),
        9 | 35 => (B::Darken, true, Either),
        10 | 36 => (B::Lighten, true, Either),
        11 | 24 | 37 => (B::Hue, false, Look),
        12 | 25 | 38 => (B::Saturation, false, Look),
        13 | 26 | 39 => (B::Color, false, Look),
        14 | 27 | 40 | 56 => (B::Luminosity, false, Look),
        15 => (B::Divide, true, Look),
        41 => (B::Divide, true, Light),
        16 | 42 => (B::ColorDodge, true, Look),
        17 | 43 => (B::ColorBurn, true, Look),
        18 | 44 => (B::HardLight, true, Look),
        48 => (B::VividLight, true, Look),
        49 => (B::PinLight, true, Look),
        50 => (B::LinearLight, true, Look),
        51 => (B::HardMix, true, Look),
        52 => (B::Exclusion, true, Look),
        53 => (B::LinearBurn, true, Look),
        54 => (B::DarkerColor, false, Look),
        55 => (B::LighterColor, false, Look),
        _ => return None,
    })
}

/// What is said of a layer or a channel before its picture.
#[derive(Default)]
struct Said {
    name: String,
    /// How large its picture is, and whether it has an alpha channel.
    size: (i32, i32),
    alpha: bool,
    at: (i32, i32),
    opacity: f32,
    hidden: bool,
    mode: u32,
    /// How it is laid over what is below it, if not as is usual.
    laid: i32,
    /// By what its colours are blended, and laid over those below: 1 for
    /// their light, 2 and 4 for their look.
    blended: i32,
    mixed: i32,
    locked: bool,
    alpha_lock: bool,
    label: u32,
    group: bool,
    folded: bool,
    /// Which row of which row it is, from the top.
    path: Vec<u32>,
    mask_off: bool,
    active: bool,
    floating: bool,
    selection: bool,
    text: Option<String>,
}

/// A row as it is in the file: the topmost first.
struct Found {
    said: Said,
    layer: Layer,
    inside: Vec<Found>,
}

/// What a filter of GIMP's is here.
enum Added {
    Filter(LiveFilter),
    Shadow(looks::Look),
}

struct Reader<'a> {
    all: &'a [u8],
    version: u32,
    doc: Document,
    sort: Option<Sort>,
    width: Width,
    packed: u8,
    icc: Option<Vec<u8>>,
    numbers: Option<Numbers>,
    /// For images with a palette.
    inks: Vec<Px>,
    lost: BTreeSet<&'static str>,
    fonts: BTreeSet<String>,
    /// Some of a picture was outside of the canvas.
    cut: AtomicBool,
    /// A layer asks for colours to be mixed as light.
    lit: bool,
}

fn text(b: &mut Bytes) -> Result<String, String> {
    let n = b.u32()? as usize;
    Ok(String::from_utf8_lossy(b.take(n)?).trim_end_matches('\0').to_owned())
}

fn float(b: &mut Bytes) -> Result<f32, String> {
    Ok(f32::from_bits(b.u32()?))
}

/// One property after another: its number, and what it says.
fn properties<'a>(b: &mut Bytes<'a>) -> Result<Vec<(u32, Bytes<'a>)>, String> {
    let mut out = Vec::new();
    loop {
        let (kind, size) = (b.u32()?, b.u32()? as usize);
        if kind == 0 {
            return Ok(out);
        }
        // Old versions wrote a wrong size for the palette.
        let size = if kind == 1 { Bytes(b.0).u32()? as usize * 3 + 4 } else { size };
        out.push((kind, Bytes(b.take(size)?)));
    }
}

/// Named pieces of data that go with an image or a layer.
fn extras<'a>(mut b: Bytes<'a>) -> Result<Vec<(String, &'a [u8])>, String> {
    let mut out = Vec::new();
    while !b.is_empty() {
        let name = text(&mut b)?;
        b.u32()?;
        let n = b.u32()? as usize;
        out.push((name, b.take(n)?));
    }
    Ok(out)
}

/// Unpack a tile: the first bytes of all its numbers, then the second ones,
/// each as runs.
fn unpack(mut b: Bytes, pixels: usize, pixel: usize) -> Result<Vec<u8>, String> {
    let mut out = vec![0; pixels * pixel];
    for plane in 0..pixel {
        let mut at = 0;
        while at < pixels {
            let c = b.u8()? as usize;
            let (run, mut n) = (c < 128, if c < 128 { c + 1 } else { 256 - c });
            if n == 128 {
                n = b.u16()? as usize;
            }
            if n == 0 || n > pixels - at {
                return Err("the picture of a layer cannot be unpacked".to_owned());
            }
            let same = if run { Some(b.u8()?) } else { None };
            let own = if run { &[][..] } else { b.take(n)? };
            for i in 0..n {
                out[(at + i) * pixel + plane] = same.unwrap_or_else(|| own[i]);
            }
            at += n;
        }
    }
    Ok(out)
}

impl<'a> Reader<'a> {
    fn from(&self, place: u64) -> Result<Bytes<'a>, String> {
        let place = usize::try_from(place).ok();
        place.and_then(|p| self.all.get(p..)).map(Bytes).ok_or_else(|| "it ends too soon".to_owned())
    }

    /// A place in the file.
    fn place(&self, b: &mut Bytes) -> Result<u64, String> {
        Ok(if self.version >= 11 { (b.u32()? as u64) << 32 | b.u32()? as u64 } else { b.u32()? as u64 })
    }

    fn size(&self) -> (i32, i32) {
        (self.doc.width(), self.doc.height())
    }

    /// Put a picture where it is in the image.
    fn picture(
        &self,
        place: u64,
        said: &Said,
        channels: usize,
        beyond: Px,
        of: impl Fn(&[u8]) -> Result<Vec<Px>, String> + Sync,
    ) -> Result<TileLayer, String> {
        let odd = || "the picture of a layer makes no sense".to_owned();
        let mut b = self.from(place)?;
        let (w, h, pixel) = (b.i32()?, b.i32()?, b.u32()? as usize);
        if (w, h) != said.size || pixel != channels * self.width.bytes() {
            return Err(odd());
        }
        let level = self.place(&mut b)?;
        let mut b = self.from(level)?;
        b.take(8)?;
        let (wide, high) = ((w + SIDE - 1) / SIDE, (h + SIDE - 1) / SIDE);
        let (width, height) = self.size();
        let mut layer = TileLayer::new(width, height);
        if beyond != PX_ZERO {
            layer.fill(beyond);
        }
        let mut tiles = Vec::new();
        for i in 0..wide as i64 * high as i64 {
            let place = self.place(&mut b)?;
            // Nothing is there at all.
            if place == 0 && i == 0 {
                return Ok(layer);
            }
            let (x, y) = ((i % wide as i64) as i32 * SIDE, (i / wide as i64) as i32 * SIDE);
            let rect = IRect::new(x, y, (x + SIDE).min(w), (y + SIDE).min(h)).translate(said.at.0, said.at.1);
            tiles.push((place, rect));
        }
        let block = |(place, rect): &(u64, IRect)| -> Result<Vec<Px>, String> {
            let (count, mut data) = ((rect.width() * rect.height()) as usize, self.from(*place)?);
            let bytes = match self.packed {
                0 => data.take(count * pixel)?.to_vec(),
                1 => unpack(data, count, pixel)?,
                2 => {
                    let mut out = vec![0; count * pixel];
                    flate2::read::ZlibDecoder::new(data.0).read_exact(&mut out).map_err(|e| e.to_string())?;
                    out
                }
                _ => return Err("its layers are packed in a way that is not known".to_owned()),
            };
            of(&bytes)
        };
        for some in tiles.chunks(256) {
            let blocks: Vec<Vec<Px>> = some.par_iter().map(block).collect::<Result<_, String>>()?;
            for ((_, rect), block) in some.iter().zip(blocks) {
                let seen = rect.intersect(layer.bounds());
                let place = |i: usize| (rect.x0 + i as i32 % rect.width(), rect.y0 + i as i32 / rect.width());
                let out = |(x, y): (i32, i32)| x < seen.x0 || x >= seen.x1 || y < seen.y0 || y >= seen.y1;
                if seen != *rect && block.iter().enumerate().any(|(i, p)| p[3] != 0 && out(place(i))) {
                    self.cut.store(true, Ordering::Relaxed);
                }
                if seen.is_empty() {
                    continue;
                }
                put(&mut layer, *rect, &block);
            }
        }
        let all = layer.bounds();
        layer.compact(all);
        Ok(layer)
    }

    fn number(&self, b: &[u8]) -> f32 {
        // What is wider than a byte was written as it was in memory.
        self.width.read(b, self.version < 12)
    }

    /// The paint of a layer.
    fn paint(&self, place: u64, said: &Said) -> Result<TileLayer, String> {
        let n = self.width.bytes();
        let Some(sort) = self.sort else {
            let ink = |p: &[u8]| if said.alpha && p[1] < 128 { PX_ZERO } else { self.inks.get(p[0] as usize).copied().unwrap_or(PX_ZERO) };
            let channels = 1 + said.alpha as usize;
            return self.picture(place, said, channels, PX_ZERO, |b| Ok(b.chunks_exact(channels).map(ink).collect()));
        };
        let channels = sort.channels() + said.alpha as usize;
        let numbers = self.numbers.as_ref().ok_or("internal error: no numbers")?;
        let pixel = |p: &[u8]| {
            let mut out = [0.0; 5];
            out[sort.channels()] = 1.0;
            out.iter_mut().zip(p.chunks_exact(n)).for_each(|(o, b)| *o = self.number(b));
            out
        };
        self.picture(place, said, channels, PX_ZERO, |b| numbers.paint(&b.chunks_exact(channels * n).map(pixel).collect::<Vec<_>>()))
    }

    /// The picture of a mask or a channel, and what is said of it. What is
    /// `beyond` it is let through, or not.
    fn channel(&self, place: u64, at: Option<(i32, i32)>, beyond: u16) -> Result<(Said, TileLayer), String> {
        let mut b = self.from(place)?;
        let mut said = Said { size: (b.i32()?, b.i32()?), name: text(&mut b)?, ..Said::default() };
        said.at = at.unwrap_or_default();
        said.selection = properties(&mut b)?.iter().any(|(kind, _)| *kind == 4);
        let place = self.place(&mut b)?;
        let n = self.width.bytes();
        let of = |p: &[u8]| {
            let v = crate::numbers::sixteen(self.number(p));
            [v, v, v, 65535]
        };
        let beyond = if beyond == 0 { PX_ZERO } else { [beyond, beyond, beyond, 65535] };
        let pixels = self.picture(place, &said, 1, beyond, |b| Ok(b.chunks_exact(n).map(of).collect()))?;
        Ok((said, pixels))
    }

    fn said(&mut self, b: &mut Bytes) -> Result<Said, String> {
        let size = (b.i32()?, b.i32()?);
        let kind = b.u32()?;
        let mut said = Said { size, alpha: kind % 2 == 1, name: text(b)?, opacity: 1.0, ..Said::default() };
        for (kind, mut b) in properties(b)? {
            match kind {
                2 => said.active = true,
                5 => said.floating = true,
                6 => said.opacity = b.u32()? as f32 / 255.0,
                7 => said.mode = b.u32()?,
                8 => said.hidden = b.u32()? == 0,
                10 => said.alpha_lock = b.u32()? != 0,
                11 => said.mask_off = b.u32()? == 0,
                15 => said.at = (b.i32()?.clamp(-LARGEST, LARGEST), b.i32()?.clamp(-LARGEST, LARGEST)),
                21 => {
                    let found = extras(b).unwrap_or_default().into_iter().find(|(name, _)| name == "gimp-text-layer");
                    said.text = found.map(|(_, data)| String::from_utf8_lossy(data).trim_end_matches('\0').to_owned());
                }
                28 => said.locked = b.u32()? != 0,
                29 => said.group = true,
                30 => {
                    while let Ok(i) = b.u32() {
                        said.path.push(i);
                    }
                }
                31 => said.folded = b.u32()? & 1 == 0,
                33 => said.opacity = float(&mut b)?,
                34 => said.label = b.u32()?,
                35 => said.laid = b.i32()?,
                36 => {
                    let how = b.i32()?;
                    // What is usual is written with a minus.
                    self.lit |= how == 1;
                    said.mixed = how.saturating_abs();
                }
                37 => said.blended = b.i32()?.saturating_abs(),
                _ => {}
            }
        }
        // None, blue, green, yellow, orange, brown, red, violet and grey.
        said.label = [0, 5, 4, 3, 2, 2, 1, 6, 7].get(said.label as usize).copied().unwrap_or(0);
        said.opacity = if said.opacity.is_finite() { said.opacity.clamp(0.0, 1.0) } else { 1.0 };
        Ok(said)
    }

    fn layer(&mut self, place: u64) -> Result<Found, String> {
        let (w, h) = self.size();
        let mut b = self.from(place)?;
        let said = self.said(&mut b)?;
        let (picture, mask) = (self.place(&mut b)?, self.place(&mut b)?);
        let pixels = if said.group {
            TileLayer::new(w, h)
        } else if said.size.0 <= 0 || said.size.1 <= 0 || said.size.0 > LARGEST || said.size.1 > LARGEST {
            return Err("the picture of a layer makes no sense".to_owned());
        } else {
            self.paint(picture, &said)?
        };
        let (x, y) = said.at;
        let all = IRect::new(x, y, x + said.size.0, y + said.size.1);
        if !said.group && self.cut.swap(false, Ordering::Relaxed) {
            self.lost.insert("what lay outside the canvas was cut off");
        }
        self.doc.push_layer(&said.name, pixels);
        let mut layer = self.doc.state.layers.pop().expect("one was put there");
        (layer.visible, layer.opacity, layer.label) = (!said.hidden, said.opacity, said.label as u8);
        (layer.locked, layer.alpha_lock) = (said.locked, said.alpha_lock);
        if said.group {
            layer.group = Some(Group { isolate: said.mode != 61, folded: said.folded });
        }
        match mode(said.mode) {
            Some((blend, same, _)) => {
                layer.blend = blend;
                if !same {
                    self.lost.insert("the way some layers are blended only comes near");
                }
            }
            None if said.mode == 61 => {}
            None => {
                self.lost.insert("some layers are blended in a way there is not here, and are normal now");
            }
        }
        if mask != 0 {
            let (_, pixels) = self.channel(mask, Some(said.at), 65535)?;
            layer.mask = Some(LayerMask { pixels, on: !said.mask_off });
        }
        if let Some(set) = said.text.as_deref().filter(|_| !said.group) {
            match self.words(set, &said) {
                Some(vector) => layer.vector = Some(Arc::new(vector)),
                None => log::warn!("the text of “{}” cannot be read", said.name),
            }
        }
        if self.version >= 20 {
            let (mut filters, mut looks) = (Vec::new(), Vec::new());
            loop {
                let place = self.place(&mut b)?;
                if place == 0 {
                    break;
                }
                match self.filter(place, &said)? {
                    Some(Added::Filter(filter)) => filters.push(filter),
                    Some(Added::Shadow(look)) => looks.push(look),
                    None => {}
                }
            }
            // The uppermost is first in the file, and works last.
            filters.reverse();
            if !looks.is_empty() {
                layer.style = Some(Arc::new(looks::Style { looks, ..looks::Style::default() }.checked()));
            }
            let goes_on = filters.iter().any(|f| f.on && f.effect.reach() != Some(0));
            if goes_on && !said.group && has_edges(&layer.pixels, all) {
                self.lost.insert("blurs go beyond the edges of their layers");
            }
            if said.group && said.mode == 61 {
                // There they do nothing.
                filters.iter_mut().for_each(|f| f.on = false);
            }
            if !filters.is_empty() {
                layer.live = Some(Arc::new(Live::new(filters).checked()));
            }
        }
        Ok(Found { said, layer, inside: Vec::new() })
    }

    /// A filter that stays on a layer. Nothing if it is not here.
    fn filter(&mut self, place: u64, said: &Said) -> Result<Option<Added>, String> {
        let mut b = self.from(place)?;
        text(&mut b)?;
        text(&mut b)?;
        let name = text(&mut b)?;
        if self.version >= 22 {
            text(&mut b)?;
        }
        let mut settings = Settings::default();
        let (mut on, mut strength, mut how) = (true, 1.0, 28);
        for (kind, mut b) in properties(&mut b)? {
            match kind {
                8 => on = b.u32()? != 0,
                33 => strength = float(&mut b)?,
                7 => how = b.u32()?,
                45 => settings.take(&mut b)?,
                _ => {}
            }
        }
        let mask = self.place(&mut b)?;
        if mask != 0 {
            let (of, cover) = self.channel(mask, Some(said.at), 65535)?;
            let there = IRect::new(said.at.0, said.at.1, said.at.0 + of.size.0, said.at.1 + of.size.1).intersect(cover.bounds());
            let any = |odd: u16| (there.y0..there.y1).any(|y| (there.x0..there.x1).any(|x| cover.get(x, y)[0] != odd));
            // With nothing selected a filter works everywhere.
            if any(65535) && any(0) {
                self.lost.insert("filters work on all of their layer");
            }
        }
        if name == "gegl:dropshadow" && on {
            return Ok(Some(Added::Shadow(shadow(&settings, strength))));
        }
        // Replaced, or laid over it, which comes to the same where that is
        // solid.
        let found = effect_of(&name, &settings).filter(|_| matches!(how, 0 | 28 | 62));
        let Some((effect, same)) = found else {
            self.lost.insert("filters of a kind there is not here were left out");
            return Ok(None);
        };
        if !same {
            self.lost.insert("some filters only come near what they were");
        }
        Ok(Some(Added::Filter(LiveFilter { on, much: strength.clamp(0.0, 1.0), ..LiveFilter::new(effect) })))
    }

    /// The text of a layer, from the settings that are kept of it.
    fn words(&mut self, set: &str, said: &Said) -> Option<Vector> {
        let set = List::read(set);
        let one = |name: &str| set.find(name).and_then(|l| l.0.get(1));
        let number = |name: &str| one(name).and_then(Item::number);
        let word = |name: &str| one(name).and_then(Item::text);
        let ppi = self.doc.state.ppi.unwrap_or(72.0);
        let unit = |name: &str| match word(name).unwrap_or("pixels") {
            "pixels" => 1.0,
            "inches" => ppi,
            "millimeters" => ppi / 25.4,
            "picas" => ppi / 6.0,
            _ => ppi / 72.0,
        };
        let marked = word("markup");
        let size = number("font-size").unwrap_or(18.0) * unit("font-size-unit");
        // Newer versions have the font in several parts.
        let font = set.find("font");
        let full = font.and_then(|f| f.find("fullname")).and_then(|l| l.0.get(1)).and_then(Item::text);
        let name = full.or_else(|| word("font")).unwrap_or("Sans").to_owned();
        let (family, face) = font_of(&name).unwrap_or_else(|| {
            self.fonts.insert(name.clone());
            (name.clone(), "Regular".to_owned())
        });
        let color = set.find("color").and_then(colour_of).unwrap_or(Rgba::BLACK);
        let color = self.doc.state.space.for_picking().color_to_srgb(color);
        let base =
            Look { family, face, size: size.clamp(1.0, 5000.0), spacing: number("letter-spacing").unwrap_or(0.0), ..Look::default() };
        let words = match marked {
            Some(marked) => marked_up(marked, &base)?,
            None => Words::from(word("text")?),
        };
        if words.text.trim().is_empty() {
            return None;
        }
        let align = match word("justify") {
            Some("right") => Align::Right,
            Some("center") => Align::Centre,
            Some("fill") => Align::Justified,
            _ => Align::Left,
        };
        let natural = with_fonts(|l| l.line_of(&base)).advance.max(0.01);
        let more = number("line-spacing").unwrap_or(0.0);
        let mut options = TextOptions {
            align,
            line_height: ((natural + more) / natural).clamp(0.1, 10.0),
            antialias: word("antialias") != Some("no"),
            vertical: word("base-direction").is_some_and(|d| d.starts_with("ttb")),
            ..TextOptions::default()
        };
        options.set_look(&base);
        let mut object = TextObject::new(words, options);
        let fixed = word("box-mode") == Some("fixed");
        object.width = fixed.then_some(said.size.0 as f32).filter(|w| *w >= 1.0);
        if object.options.vertical {
            return None;
        }
        // Its box begins where the first line does, and where it has none the
        // lines begin, end or have their middle at a place.
        let wide = said.size.0 as f32;
        let across = match align {
            Align::Right if !fixed => wide,
            Align::Centre if !fixed => wide / 2.0,
            _ => 0.0,
        };
        let top = object.setting().frame()[1];
        let map = Affine::translate(vec2(said.at.0 as f32 + across, said.at.1 as f32 - top));
        let mut vector = Vector::default();
        let fill = Some(Paint::Flat([color.r, color.g, color.b, color.a]));
        vector.add(Kind::Text(object), Style { fill, ..Style::default() }, map);
        Some(vector)
    }

    /// How much of the picture would come out otherwise if its colours were
    /// numbers of each kind: as they look, and as amounts of light.
    fn costs(&self, rows: &[Found]) -> [f32; 2] {
        let mut out = [0.0; 2];
        let seen = rows.iter().rposition(|r| r.layer.visible);
        for (i, row) in rows.iter().enumerate().filter(|(_, r)| r.layer.visible) {
            let [look, light] = self.costs(&row.inside);
            (out[0], out[1]) = (out[0] + look, out[1] + light);
            let Some((_, _, by)) = mode(row.said.mode) else { continue };
            // What is lowest is not blended with anything.
            let own = |by: i32| match by {
                1 => Some(By::Light),
                2 | 4 => Some(By::Look),
                _ => None,
            };
            let by = if by == By::Either { by } else { own(row.said.blended).unwrap_or(by) };
            let old = own(row.said.mixed).map_or(row.said.mode < 23, |by| by == By::Look);
            let (by, old) = if Some(i) == seen { (By::Either, true) } else { (by, old) };
            let (mut thin, mut all) = (0.0, 0.0);
            let mask = row.layer.mask.as_ref().filter(|m| m.on);
            for pixels in row.pictures() {
                pixels.for_each_tile(pixels.bounds(), |t, r| {
                    for y in r.y0..r.y1 {
                        for x in r.x0..r.x1 {
                            let held = mask.map_or(1.0, |m| m.pixels.get(x, y)[0] as f32 / 65535.0);
                            let a = t[tile_index(x, y)][3] as f32 / 65535.0 * row.layer.opacity * held;
                            thin += a * (1.0 - a);
                            all += a;
                        }
                    }
                });
            }
            let by_look = |f: &LiveFilter| {
                let recolours = f.effect.recolour(&ColorSpace::srgb()).is_some();
                f.on && (recolours || f.effect.kind() == EffectKind::HighPass)
            };
            let live = row.layer.live.as_ref().is_some_and(|l| l.list.iter().any(by_look));
            out[0] += match by {
                By::Light => all,
                _ if !old => thin,
                _ => 0.0,
            };
            out[1] += match by {
                _ if live => all,
                By::Look => all,
                By::Either if old && Some(i) != seen => thin,
                _ => 0.0,
            };
        }
        out
    }
}

impl Found {
    /// What is painted on it, or on all that is in it.
    fn pictures(&self) -> Vec<&TileLayer> {
        match self.said.group {
            true => self.inside.iter().filter(|r| r.layer.visible).flat_map(Found::pictures).collect(),
            false => vec![&self.layer.pixels],
        }
    }
}

/// Rows within rows from the list that the file has, each with its path.
fn tree(list: Vec<Found>) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    for row in list {
        let mut into = &mut out;
        // A path goes by the numbers of rows, and ends with its own.
        for &step in row.said.path.iter().rev().skip(1).rev() {
            let step = (step as usize).min(into.len().wrapping_sub(1));
            match into.get(step) {
                Some(next) if next.said.group => into = &mut into[step].inside,
                _ => break,
            }
        }
        into.push(row);
    }
    out
}

/// The rows from bottom to top. Those that are seen only where there is
/// something below them are marked, if that is not everywhere they are.
///
/// In a group that lets through what is below it, `under` is what of that is
/// solid.
fn rows(
    found: Vec<Found>,
    depth: u8,
    under: Option<&[TileLayer]>,
    lost: &mut BTreeSet<&'static str>,
    active: &mut Option<u64>,
) -> Result<Vec<Row<()>>, String> {
    if depth > MAX_DEPTH {
        return Err("it has more groups within groups than there can be here".to_owned());
    }
    let mut out: Vec<Row<()>> = Vec::new();
    let mut solid: Vec<TileLayer> = under.unwrap_or_default().to_vec();
    for Found { said, mut layer, inside } in found.into_iter().rev() {
        // The lowest of all has nothing to be blended with.
        let lowest = out.is_empty() && under.is_none();
        if lowest && !said.group {
            layer.blend = BlendMode::Normal;
        }
        if said.active {
            *active = Some(layer.id);
        }
        let usual = if matches!(said.mode, 0 | 1 | 28 | 61) { 1 } else { 2 };
        let laid = if said.laid > 0 { said.laid } else { usual };
        if laid > 2 {
            lost.insert("some layers do not cut off what is below them, as they did");
        }
        let mut inherits = laid == 2 && !lowest && !solid.iter().any(|below| covers(below, &layer.pixels, said.group));
        if inherits && under.is_some() {
            // Here it cannot be cut off by what is outside of its group.
            inherits = false;
            lost.insert("some layers in groups are seen where there is nothing below them");
        }
        let through = said.mode == 61 && !lowest;
        let inside = rows(inside, depth + 1, through.then_some(solid.as_slice()), lost, active)?;
        if layer.visible && layer.opacity >= 1.0 && layer.mask.is_none() && layer.has_paint() && layer.live.is_none() && !inherits {
            solid.push(layer.pixels.clone());
        }
        out.push(Row { inherits, ..Row::new(layer, inside) });
    }
    Ok(out)
}

/// Whether a picture that ends within the canvas ends there at once.
fn has_edges(pixels: &TileLayer, all: IRect) -> bool {
    let seen = pixels.bounds();
    let any = |r: IRect| (r.y0..r.y1).any(|y| (r.x0..r.x1).any(|x| pixels.get(x, y)[3] != 0));
    let r = all.intersect(seen);
    (r.x0 > seen.x0 && any(IRect { x1: r.x0 + 1, ..r }))
        || (r.x1 < seen.x1 && any(IRect { x0: r.x1 - 1, ..r }))
        || (r.y0 > seen.y0 && any(IRect { y1: r.y0 + 1, ..r }))
        || (r.y1 < seen.y1 && any(IRect { y0: r.y1 - 1, ..r }))
}

/// Whether one picture is solid wherever the other has anything.
fn covers(below: &TileLayer, above: &TileLayer, whole: bool) -> bool {
    if whole {
        return is_all(below, |p| p[3] == 65535);
    }
    let mut covered = true;
    above.for_each_tile(above.bounds(), |t, r| {
        covered = covered && (r.y0..r.y1).all(|y| (r.x0..r.x1).all(|x| t[tile_index(x, y)][3] == 0 || below.get(x, y)[3] == 65535));
    });
    covered
}

// ---------------------------------------------------------------- settings

/// What settings are written as: words, numbers, texts, and lists of them in
/// brackets.
#[derive(Clone, Debug, PartialEq)]
enum Item {
    Word(String),
    Text(Vec<u8>),
    List(List),
}

#[derive(Clone, Debug, Default, PartialEq)]
struct List(Vec<Item>);

impl Item {
    fn number(&self) -> Option<f32> {
        if let Item::Word(w) = self { w.parse().ok().filter(|v: &f32| v.is_finite()) } else { None }
    }

    fn text(&self) -> Option<&str> {
        match self {
            Item::Word(w) => Some(w),
            Item::Text(t) => std::str::from_utf8(t).ok(),
            Item::List(_) => None,
        }
    }
}

impl List {
    /// What is in no bracket of its own is in one for all.
    fn read(text: &str) -> List {
        let mut open = vec![List::default()];
        let mut b = text.bytes().peekable();
        while let Some(c) = b.next() {
            match c {
                b'(' if open.len() < 64 => open.push(List::default()),
                b')' if open.len() > 1 => {
                    let done = open.pop().unwrap_or_default();
                    open.last_mut().expect("one is left").0.push(Item::List(done));
                }
                b'"' => {
                    let mut text = Vec::new();
                    while let Some(c) = b.next_if(|c| *c != b'"') {
                        if c != b'\\' {
                            text.push(c);
                            continue;
                        }
                        // A letter that stands for another, or its number.
                        let mut number = None;
                        for _ in 0..3 {
                            let Some(d) = b.next_if(|d| (b'0'..b'8').contains(d)) else { break };
                            number = Some(number.unwrap_or(0) * 8 + (d - b'0') as u32);
                        }
                        text.push(match number {
                            Some(n) => n as u8,
                            None => match b.next().unwrap_or(b'\\') {
                                b'n' => b'\n',
                                b't' => b'\t',
                                b'r' => b'\r',
                                b'b' => 8,
                                b'f' => 12,
                                b'v' => 11,
                                c => c,
                            },
                        });
                    }
                    b.next();
                    open.last_mut().expect("one is left").0.push(Item::Text(text));
                }
                b'#' => while b.next_if(|c| *c != b'\n').is_some() {},
                c if c.is_ascii_whitespace() || c == b'(' || c == b')' => {}
                c => {
                    let mut word = vec![c];
                    while let Some(c) = b.next_if(|c| !c.is_ascii_whitespace() && !matches!(c, b'(' | b')' | b'"')) {
                        word.push(c);
                    }
                    open.last_mut().expect("one is left").0.push(Item::Word(String::from_utf8_lossy(&word).into_owned()));
                }
            }
        }
        while open.len() > 1 {
            let done = open.pop().unwrap_or_default();
            open.last_mut().expect("one is left").0.push(Item::List(done));
        }
        open.pop().unwrap_or_default()
    }

    fn name(&self) -> &str {
        self.0.first().and_then(Item::text).unwrap_or("")
    }

    fn lists(&self) -> impl Iterator<Item = &List> {
        self.0.iter().filter_map(|i| if let Item::List(l) = i { Some(l) } else { None })
    }

    /// The list within it that begins with this word.
    fn find(&self, name: &str) -> Option<&List> {
        self.lists().find(|l| l.name() == name)
    }
}

/// A colour that is a setting, as the numbers that the image would have for
/// it.
fn colour_of(list: &List) -> Option<Rgba> {
    let inner = list.lists().next()?;
    let numbers: Vec<f32> = inner.0.iter().filter_map(Item::number).collect();
    match (inner.name(), numbers.as_slice()) {
        ("color-rgb", &[r, g, b, ..]) => Some(Rgba::rgb(r, g, b)),
        ("color-rgba", &[r, g, b, a, ..]) => Some(Rgba { r, g, b, a }),
        ("color", _) => {
            let (Some(Item::Text(how)), Some(Item::Text(data))) = (inner.0.get(1), inner.0.get(3)) else { return None };
            raw_colour(&String::from_utf8_lossy(how), data)
        }
        _ => None,
    }
}

/// A colour as its bytes, by the name of how they are to be taken: such as
/// "R'G'B'A float".
fn raw_colour(how: &str, data: &[u8]) -> Option<Rgba> {
    let (model, width) = how.rsplit_once(' ')?;
    let width = match width {
        "u8" => Width::Byte,
        "u16" => Width::Short,
        "u32" => Width::Long,
        "half" => Width::Half,
        "float" => Width::Float,
        "double" => Width::Double,
        _ => return None,
    };
    let v: Vec<f32> = data.chunks_exact(width.bytes()).map(|b| width.read(b, true)).collect();
    // Those without a stroke after their letters are amounts of light.
    let look = |v: f32| if model.contains('\'') || model.contains('~') { v } else { linear_to_srgb(v) };
    let alpha = model.ends_with('A').then(|| v.last().copied()).flatten().unwrap_or(1.0);
    match (model.chars().next()?, v.as_slice()) {
        ('R', &[r, g, b, ..]) => Some(Rgba { r: look(r), g: look(g), b: look(b), a: alpha }),
        ('Y', &[y, ..]) => Some(Rgba { r: look(y), g: look(y), b: look(y), a: alpha }),
        _ => None,
    }
}

/// The font that goes by a name such as "DejaVu Sans Bold", as its family and
/// which of its faces. Nothing if it is not there.
fn font_of(name: &str) -> Option<(String, String)> {
    let name = name.split(',').next().unwrap_or(name).trim();
    if let Some(found) = with_fonts(|l| l.by_name(name)) {
        return Some(found);
    }
    // Names that stand for whatever there is.
    let (first, rest) = name.split_once(' ').unwrap_or((name, ""));
    let even = match first.to_lowercase().as_str() {
        "sans" | "sans-serif" | "serif" => false,
        "monospace" => true,
        _ => return None,
    };
    with_fonts(|l| {
        let family = l.usual(even);
        l.by_name(&format!("{family} {rest}"))
    })
}

/// A text with marks in it for what looks otherwise than the rest.
fn marked_up(text: &str, base: &Look) -> Option<Words> {
    fn go(node: roxmltree::Node, look: &Look, out: &mut Words) {
        for child in node.children() {
            if let Some(text) = child.text().filter(|_| child.is_text()) {
                let from = out.text.len();
                out.text.push_str(text);
                out.looks.push(Stretch { from, to: out.text.len(), look: look.clone() });
                continue;
            }
            let mut look = look.clone();
            let other = |look: &mut Look, bold| look.face = with_fonts(|l| l.other_face(&look.family, &look.face, bold));
            match child.tag_name().name() {
                "b" => other(&mut look, true),
                "i" => other(&mut look, false),
                "u" => look.underline = true,
                "s" => look.strike = true,
                _ => {}
            }
            for a in child.attributes() {
                match a.name() {
                    "foreground" | "color" | "fgcolor" => {
                        if let Some(c) = Rgba::parse_hex(a.value()) {
                            look.color = Some([c.r, c.g, c.b, c.a]);
                        }
                    }
                    "font" | "font_desc" | "face" | "font_family" => {
                        if let Some(found) = font_of(a.value()) {
                            (look.family, look.face) = found;
                        }
                    }
                    // In parts of a pixel, 1024 to each.
                    "size" => look.size = a.value().parse::<f32>().map_or(look.size, |v| (v / 1024.0).clamp(1.0, 5000.0)),
                    "letter_spacing" => look.spacing = a.value().parse::<f32>().map_or(look.spacing, |v| v / 1024.0),
                    "underline" => look.underline = a.value() != "none",
                    "strikethrough" => look.strike = a.value() == "true",
                    _ => {}
                }
            }
            go(child, &look, out);
        }
    }
    let tree = roxmltree::Document::parse(text).ok()?;
    let mut out = Words::default();
    go(tree.root_element(), base, &mut out);
    out.tidy(base);
    Some(out)
}

/// The settings of a filter that stays on a layer.
#[derive(Default)]
struct Settings {
    numbers: Vec<(String, f32)>,
    /// Those that are written out as text.
    list: List,
    colour: Option<Rgba>,
}

impl Settings {
    fn take(&mut self, b: &mut Bytes) -> Result<(), String> {
        let name = text(b)?;
        match b.u32()? {
            1 | 5 => self.numbers.push((name, b.i32()? as f32)),
            2 | 7 => self.numbers.push((name, b.u32()? as f32)),
            3 => self.numbers.push((name, float(b)?)),
            6 => self.list = List::read(&text(b)?),
            8 => {
                let how = text(b)?;
                let n = b.u32()? as usize;
                self.colour = raw_colour(&how, b.take(n)?);
            }
            _ => {}
        }
        Ok(())
    }

    fn of(&self, name: &str, usual: f32) -> f32 {
        let own = self.numbers.iter().find(|(n, _)| n == name).map(|n| n.1);
        let own = own.or_else(|| self.list.find(name)?.0.get(1)?.number());
        own.filter(|v| v.is_finite()).unwrap_or(usual)
    }

    fn is(&self, name: &str, usual: bool) -> bool {
        self.list.find(name).and_then(|l| l.0.get(1)?.text()).map_or(usual, |v| v == "yes")
    }

    /// Settings that are there several times, after the word for what each is
    /// for.
    fn part(&self, of: &str, part: &str) -> Settings {
        let mut out = Settings::default();
        let mut inside = false;
        for item in &self.list.0 {
            let Item::List(list) = item else { continue };
            if list.name() == of {
                inside = list.0.get(1).and_then(Item::text) == Some(part);
            } else if inside {
                out.list.0.push(item.clone());
            }
        }
        out
    }
}

/// A shadow, which is an effect of its layer here.
fn shadow(set: &Settings, strength: f32) -> looks::Look {
    let (x, y) = (set.of("x", 20.0), set.of("y", 20.0));
    let grown = set.of("grow-radius", 0.0).max(0.0);
    // From how far a blur goes by its own measure.
    let size = set.of("radius", 10.0).max(0.0) * 2.0 + grown;
    looks::Look {
        colour: set.colour.unwrap_or(Rgba::BLACK),
        opacity: (set.of("opacity", 0.5) * strength).clamp(0.0, 1.0),
        blend: BlendMode::Normal,
        size,
        spread: if size > 0.0 { grown / size } else { 0.0 },
        angle: y.atan2(-x).to_degrees(),
        distance: x.hypot(y),
        ..looks::Look::new(LookKind::Shadow)
    }
}

/// The filter that does what one of GIMP's does, and whether it comes out the
/// same.
fn effect_of(name: &str, set: &Settings) -> Option<(Effect, bool)> {
    let of = |name: &str, usual: f32| set.of(name, usual);
    let share = |name: &str| of(name, 0.0).clamp(-1.0, 1.0);
    // What is worked out by light comes out otherwise here.
    let plain = of("linear", 0.0) == 0.0 && set.list.find("trc").and_then(|l| l.0.get(1)?.text()).is_none_or(|t| t == "non-linear");
    Some(match name {
        "gegl:gaussian-blur" => {
            let (across, down) = (of("std-dev-x", 1.5), of("std-dev-y", 1.5));
            (Effect::Blur { radius: ((across + down) / 2.0).clamp(0.1, 1000.0) }, across == down)
        }
        "gegl:unsharp-mask" => {
            let (amount, threshold) = (of("scale", 0.5).clamp(0.0, 10.0), of("threshold", 0.0).clamp(0.0, 1.0));
            (Effect::Sharpen { amount, radius: of("std-dev", 3.0).clamp(0.1, 1000.0), threshold }, true)
        }
        "gegl:high-pass" => (Effect::HighPass { radius: of("std-dev", 4.0).clamp(0.1, 1000.0) }, false),
        "gegl:pixelize" => {
            let (across, down) = (of("size-x", 16.0), of("size-y", 16.0));
            (Effect::Pixelate { size: across.clamp(1.0, 4096.0) as u32 }, across == down)
        }
        "gegl:motion-blur-linear" => (Effect::MotionBlur { length: of("length", 10.0).clamp(1.0, 2000.0), angle: -of("angle", 0.0) }, true),
        "gegl:median-blur" => (Effect::Median { radius: of("radius", 3.0).clamp(1.0, 100.0) as u32 }, of("percentile", 50.0) == 50.0),
        "gegl:invert-gamma" => (Effect::Invert, true),
        "gegl:invert-linear" => {
            let turned = (0..=255).map(|v| linear_to_srgb(1.0 - srgb_to_linear(v as f32 / 255.0))).collect::<Vec<_>>();
            let all = Curve::through(&turned);
            (Effect::Curves(Curves::from_channels([all, Curve::default(), Curve::default(), Curve::default()])), true)
        }
        "gegl:exposure" => {
            let exposure = Exposure { stops: of("exposure", 0.0).clamp(-20.0, 20.0), ..Exposure::default() };
            (Effect::Exposure(exposure), of("black-level", 0.0) == 0.0)
        }
        "gimp:desaturate" => {
            let third = 1.0 / 3.0;
            match of("mode", 0.0) as i32 {
                // Half way between the least and the most.
                0 => (Effect::HueSaturation { hue: 0.0, saturation: -1.0, lightness: 0.0 }, true),
                1 => (Effect::Mixer(Mixer { grey: LUMA, in_greys: true, ..Mixer::default() }), true),
                2 => (Effect::Mixer(Mixer { grey: [third, third, third, 0.0], in_greys: true, ..Mixer::default() }), true),
                4 => (Effect::Greys(crate::photo::Greys { parts: [1.0; 6], tint: None }), true),
                _ => (Effect::Desaturate, false),
            }
        }
        "gimp:posterize" => (Effect::Posterize { levels: of("levels", 3.0).clamp(2.0, 256.0) as u32 }, true),
        "gimp:threshold" => {
            (Effect::Threshold { level: of("low", 0.5).clamp(0.0, 1.0) }, of("high", 1.0) >= 1.0 && of("channel", 0.0) == 5.0)
        }
        "gimp:colorize" => {
            let map = GradientMap::colouring(of("hue", 0.5), of("saturation", 0.5).clamp(0.0, 1.0), share("lightness"), true);
            (Effect::GradientMap(map), false)
        }
        "gimp:brightness-contrast" => {
            (Effect::BrightnessContrast { brightness: share("brightness") / 2.0, contrast: share("contrast") }, plain)
        }
        "gimp:hue-saturation" => {
            let all = set.part("range", "all");
            let others = ["red", "yellow", "green", "cyan", "blue", "magenta"];
            let more = |r: &str| ["hue", "saturation", "lightness"].iter().any(|n| set.part("range", r).of(n, 0.0) != 0.0);
            let [hue, saturation, lightness] = ["hue", "saturation", "lightness"].map(|n| all.of(n, 0.0).clamp(-1.0, 1.0));
            (Effect::HueSaturation { hue: hue * 180.0, saturation, lightness }, !others.into_iter().any(more))
        }
        "gimp:color-balance" => {
            let part = |range: &str| {
                let own = set.part("range", range);
                ["cyan-red", "magenta-green", "yellow-blue"].map(|n| own.of(n, 0.0).clamp(-1.0, 1.0))
            };
            let keep_light = set.is("preserve-luminosity", true);
            let balance = Balance { darks: part("shadows"), middles: part("midtones"), lights: part("highlights"), keep_light };
            (Effect::Balance(balance), true)
        }
        "gimp:levels" => {
            let one = |channel: &str| {
                let own = set.part("channel", channel);
                let levels = Effect::Levels {
                    black: own.of("low-input", 0.0),
                    white: own.of("high-input", 1.0),
                    gamma: own.of("gamma", 1.0),
                    out_black: own.of("low-output", 0.0),
                    out_white: own.of("high-output", 1.0),
                };
                (levels != Effect::Levels { black: 0.0, white: 1.0, gamma: 1.0, out_black: 0.0, out_white: 1.0 }).then_some(levels)
            };
            match ["value", "red", "green", "blue"].map(one) {
                [Some(all), None, None, None] => (all, plain),
                all => (Effect::Curves(Curves::doing(all)), plain),
            }
        }
        "gimp:curves" => {
            let one = |channel: &str| {
                let own = set.part("channel", channel);
                let samples = own.list.find("curve").and_then(|c| c.find("samples"));
                let samples: Vec<f32> = samples.map(|s| s.0.iter().skip(2).filter_map(Item::number).collect()).unwrap_or_default();
                if samples.len() < 2 { Curve::default() } else { Curve::through(&samples) }
            };
            (Effect::Curves(Curves::from_channels(["value", "red", "green", "blue"].map(one))), plain)
        }
        _ => return None,
    })
}

/// At how many pixels two pictures are seen to differ.
fn differ(one: &TileLayer, other: &TileLayer) -> f32 {
    let mut count = 0;
    one.for_each_tile(one.bounds(), |t, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let (a, b) = (t[tile_index(x, y)], other.get(x, y));
                count += (0..4).any(|i| a[i].abs_diff(b[i]) > 8 * 257) as u32;
            }
        }
    });
    count as f32
}

/// The bytes of a document that may be packed as a whole.
pub fn unpacked(bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    if !bytes.starts_with(&[0x1f, 0x8b]) {
        return Ok(bytes);
    }
    let mut out = Vec::new();
    // What is no document need not be unpacked to the end.
    let mut all = flate2::read::GzDecoder::new(bytes.as_slice()).take(LARGEST_FILE);
    all.by_ref().take(9).read_to_end(&mut out).map_err(|e| e.to_string())?;
    if out != b"gimp xcf " {
        return Err("not a GIMP document".to_owned());
    }
    all.read_to_end(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Read a document. What comes with it says what could not be taken over.
pub fn read(bytes: &[u8], name: &str, id: DocId) -> Result<(Document, Option<String>), String> {
    let mut b = Bytes(bytes);
    let head = b.take(14).map_err(|_| "not a GIMP document")?;
    let version = match head.strip_prefix(b"gimp xcf ").ok_or("not a GIMP document")? {
        b"file\0" => 0,
        v => std::str::from_utf8(&v[1..4]).ok().and_then(|v| v.parse().ok()).ok_or("not a GIMP document")?,
    };
    let (w, h, kind) = (b.i32()?, b.i32()?, b.u32()?);
    if !(1..=65536).contains(&w) || !(1..=65536).contains(&h) {
        return Err(format!("it is {w} × {h} pixels, more than there can be here"));
    }
    // How its numbers are written, and whether they are amounts of light.
    let (width, light) = match (version, if version >= 4 { b.u32()? } else { 150 }) {
        (4, 0) => (Width::Byte, false),
        (4, 1) => (Width::Short, false),
        (4, 2) => (Width::Long, true),
        (4, 3) => (Width::Half, true),
        (4, 4) => (Width::Float, true),
        (_, n) => {
            // Two kinds have moved since the first versions that had them.
            let n = if version < 7 && n >= 400 { n + 100 } else { n };
            let width = match n / 100 {
                1 => Width::Byte,
                2 => Width::Short,
                3 => Width::Long,
                5 => Width::Half,
                6 => Width::Float,
                7 => Width::Double,
                _ => return Err("its colours are of a kind that is not known".to_owned()),
            };
            (width, n % 100 == 0)
        }
    };
    let sort = match kind {
        0 => Some(Sort::Rgb),
        1 => Some(Sort::Grey),
        2 if width == Width::Byte => None,
        _ => return Err("its colours are of a kind that is not known".to_owned()),
    };
    let mut reader = Reader {
        all: bytes,
        version,
        doc: Document::empty(id, name, w, h),
        sort,
        width,
        packed: 0,
        icc: None,
        numbers: None,
        inks: Vec::new(),
        lost: BTreeSet::new(),
        fonts: BTreeSet::new(),
        cut: AtomicBool::new(false),
        lit: false,
    };
    let mut palette = Vec::new();
    for (kind, mut b) in properties(&mut b)? {
        let state = &mut reader.doc.state;
        match kind {
            1 => {
                let n = (b.u32()? as usize).min(MAX_COLORS);
                palette = b.take(n * 3)?.chunks_exact(3).map(|c| Rgba::from_u8(c[0], c[1], c[2])).collect();
            }
            17 => reader.packed = b.u8()?,
            18 => {
                let (w, h) = (w as f32, h as f32);
                while !b.is_empty() && state.rulers.len() < rulers::MOST {
                    let at = b.i32()? as f32;
                    // First those that are level, then those upright.
                    let ends = if b.u8()? == 1 { [vec2(0.0, at), vec2(w, at)] } else { [vec2(at, 0.0), vec2(at, h)] };
                    state.rulers.push(Ruler::new(RulerKind::Guide, &ends));
                }
            }
            19 => state.ppi = Some(float(&mut b)?).filter(|v| (10.0..=*crate::paper::RANGE.end()).contains(v)),
            21 => {
                let profile = extras(b).unwrap_or_default().into_iter().find(|(name, _)| name == "icc-profile");
                reader.icc = profile.map(|(_, data)| data.to_vec());
            }
            23 | 25 => {
                reader.lost.insert("paths were left out");
            }
            _ => {}
        }
    }
    let (space, _) = sort.unwrap_or(Sort::Rgb).home(reader.icc.as_deref(), false);
    reader.doc.state.deep = width != Width::Byte;
    match sort {
        Some(sort) => {
            // The profile is for numbers as colours look. Those of light have
            // another.
            let icc = if light && sort == Sort::Rgb { space.in_light().map(|s| s.icc().to_vec()) } else { reader.icc.clone() };
            reader.numbers = Some(Numbers::new(sort, icc.as_deref(), light, &space)?);
        }
        None => {
            let indexed = Indexed::new("Image", &palette).checked().ok_or("it has no palette")?;
            reader.inks = indexed.inks(&space);
            reader.doc.state.indexed = Some(Arc::new(indexed));
        }
    }
    reader.doc.state.space = space.clone();

    let mut found = Vec::new();
    loop {
        let place = reader.place(&mut b)?;
        if place == 0 {
            break;
        }
        if found.len() >= MOST_LAYERS {
            return Err("it has too many layers".to_owned());
        }
        let layer = reader.layer(place)?;
        if layer.said.floating {
            reader.lost.insert("a selection that floated is a layer now");
        }
        found.push(layer);
    }
    while let Ok(place) = reader.place(&mut b)
        && place != 0
        && reader.doc.state.kept.len() < crate::kept::MOST
    {
        let (said, cover) = reader.channel(place, None, 0)?;
        let area = Selection::from_fn(w, h, cover.bounds(), |x, y| (cover.get(x, y)[0] >> 8) as u8);
        if !area.is_empty() && !said.selection {
            reader.doc.state.kept.push(Kept { name: said.name, area: Arc::new(area) });
        }
    }
    if version >= 18 && reader.place(&mut b).is_ok_and(|p| p != 0) {
        reader.lost.insert("paths were left out");
    }

    let found = tree(found);
    let [look, by_light] = reader.costs(&found);
    let much = w as f32 * h as f32 * 0.01;
    let mut active = None;
    let rows = rows(found, 0, None, &mut reader.lost, &mut active)?;
    let rows = clipped(rows, 0, &mut reader.doc);
    let Reader { mut doc, mut lost, fonts, lit: asked, .. } = reader;
    lay(&mut doc, rows, 0);
    if doc.state.layers.iter().all(|l| !l.has_paint()) {
        return Err("it has no layers that can be read".to_owned());
    }
    doc.state.active = doc.state.layers.iter().position(|l| Some(l.id) == active).unwrap_or(doc.state.layers.len() - 1);
    // GIMP lays colours over one another by their light. Where that is to be
    // seen the image has to do so as well.
    let mut about = None;
    if let Some(lit) = space.in_light().filter(|_| doc.state.indexed.is_none() && (by_light < look || light && asked && by_light == look)) {
        let before = flatten_to_layer(doc.source());
        let paint: Vec<TileLayer> = doc.state.layers.iter().map(|l| l.pixels.clone()).collect();
        if let (Some(there), Some(back)) = (space.converter_to(&lit), lit.converter_to(&space)) {
            doc.state.layers.iter_mut().for_each(|l| l.pixels = there.layer(&l.pixels));
            doc.state.space = lit.clone();
            if light || differ(&before, &back.layer(&flatten_to_layer(doc.source()))) > much {
                // With fewer bits the darks would not be told apart.
                doc.state.deep = true;
                about = (!light).then(|| format!("GIMP mixes its colours as light, so the image is in {} now.", lit.name()));
            } else {
                doc.state.layers.iter_mut().zip(paint).for_each(|(l, paint)| l.pixels = paint);
                doc.state.space = space;
            }
        }
    }
    if look.min(by_light) > much {
        lost.insert("GIMP mixes some of its layers as light and others not, which cannot both be had here");
    }
    doc.state.tidy();
    let lost: Vec<&str> = lost.into_iter().collect();
    let note = (!lost.is_empty()).then(|| format!("Not all could be taken over: {}.", lost.join("; ")));
    let fonts: Vec<String> = fonts.into_iter().collect();
    let missing = (!fonts.is_empty())
        .then(|| format!("These fonts are not on this computer: {}. Text in them keeps its look until it is changed.", fonts.join(", ")));
    let notes: Vec<String> = about.into_iter().chain(note).chain(missing).collect();
    Ok((doc, (!notes.is_empty()).then(|| notes.join(" "))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composite::sample_merged;

    /// A layer to be written: its properties, its size, and each of its bytes.
    struct Made<'a> {
        name: &'a str,
        size: (i32, i32),
        set: Vec<(u32, Vec<u8>)>,
        paint: &'a dyn Fn(i32, i32) -> [u8; 4],
        mask: Option<&'a dyn Fn(i32, i32) -> u8>,
        /// The name of what each filter does, and its numbers.
        filters: Vec<(&'a str, Vec<(&'a str, f32)>)>,
    }

    impl Default for Made<'_> {
        fn default() -> Self {
            Self { name: "", size: (100, 80), set: Vec::new(), paint: &|_, _| [255; 4], mask: None, filters: Vec::new() }
        }
    }

    /// A file while it is made. What is pointed to goes before what points.
    struct File {
        out: Vec<u8>,
        version: u32,
    }

    fn named(name: &str) -> Vec<u8> {
        [&(name.len() as u32 + 1).to_be_bytes(), name.as_bytes(), &[0]].concat()
    }

    fn list(set: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let one = |(kind, data): &(u32, Vec<u8>)| [&kind.to_be_bytes(), &(data.len() as u32).to_be_bytes(), data.as_slice()].concat();
        set.iter().chain(&[(0, Vec::new())]).flat_map(one).collect()
    }

    fn whole(v: i32) -> Vec<u8> {
        v.to_be_bytes().to_vec()
    }

    impl File {
        fn place(&self, at: usize) -> Vec<u8> {
            if self.version >= 11 { (at as u64).to_be_bytes().to_vec() } else { (at as u32).to_be_bytes().to_vec() }
        }

        fn put(&mut self, data: &[u8]) -> usize {
            self.out.extend(data);
            self.out.len() - data.len()
        }

        fn picture(&mut self, (w, h): (i32, i32), channels: usize, of: &dyn Fn(i32, i32, usize) -> u8) -> usize {
            let mut tiles = Vec::new();
            for (x, y) in (0..h).step_by(64).flat_map(|y| (0..w).step_by(64).map(move |x| (x, y))) {
                let places: Vec<(i32, i32)> = (y..(y + 64).min(h)).flat_map(|y| (x..(x + 64).min(w)).map(move |x| (x, y))).collect();
                let mut packed = Vec::new();
                for c in 0..channels {
                    let bytes: Vec<u8> = places.iter().map(|(x, y)| of(*x, *y, c)).collect();
                    // Runs where they are all the same, and as they are
                    // otherwise, long ones and short ones.
                    for some in bytes.chunks(if c == 0 { 200 } else { 50 }) {
                        let (n, same) = (some.len(), some.iter().all(|b| *b == some[0]));
                        packed.extend(match (same, n < 128) {
                            (true, true) => vec![n as u8 - 1, some[0]],
                            (true, false) => vec![127, 0, n as u8, some[0]],
                            (false, true) => [&[(256 - n) as u8], some].concat(),
                            (false, false) => [&[128, 0, n as u8], some].concat(),
                        });
                    }
                }
                tiles.push(self.put(&packed));
            }
            let places: Vec<u8> = tiles.iter().chain(&[0]).flat_map(|t| self.place(*t)).collect();
            let level = self.put(&[whole(w), whole(h), places].concat());
            self.put(&[whole(w), whole(h), whole(channels as i32), self.place(level), self.place(0)].concat())
        }

        fn channel(&mut self, name: &str, size: (i32, i32), of: &dyn Fn(i32, i32) -> u8) -> usize {
            let picture = self.picture(size, 1, &|x, y, _| of(x, y));
            self.put(&[whole(size.0), whole(size.1), named(name), list(&[]), self.place(picture)].concat())
        }

        fn layer(&mut self, l: &Made) -> usize {
            let picture = self.picture(l.size, 4, &|x, y, c| (l.paint)(x, y)[c]);
            let mask = l.mask.map_or(0, |of| self.channel("mask", l.size, of));
            let mut filters = Vec::new();
            for (name, numbers) in &l.filters {
                let none = self.channel("none", l.size, &|_, _| 0);
                let set: Vec<(u32, Vec<u8>)> =
                    numbers.iter().map(|(n, v)| (45, [named(n), whole(3), v.to_be_bytes().to_vec()].concat())).collect();
                let words = [named("Filter"), named(""), named(name), named("0:0")].concat();
                filters.push(self.put(&[words, list(&set), self.place(none)].concat()));
            }
            let mut all = [whole(l.size.0), whole(l.size.1), whole(1), named(l.name), list(&l.set)].concat();
            all.extend([self.place(picture), self.place(mask)].concat());
            if self.version >= 20 {
                all.extend(filters.iter().chain(&[0]).flat_map(|f| self.place(*f)).collect::<Vec<u8>>());
            }
            self.put(&all)
        }
    }

    /// The topmost layer comes first.
    fn file(version: u32, set: &[(u32, Vec<u8>)], layers: &[Made]) -> Vec<u8> {
        let mut head = format!("gimp xcf v{version:03}\0").into_bytes();
        head.extend([whole(100), whole(80), whole(0), if version >= 4 { whole(150) } else { Vec::new() }].concat());
        head.extend(list(&[&[(17, vec![1])], set].concat()));
        // Where the layers, and one channel, are is known only later.
        let each = if version >= 11 { 8 } else { 4 };
        let gap = head.len();
        head.resize(gap + each * (layers.len() + 4), 0);
        let mut f = File { out: head, version };
        let mut places: Vec<usize> = layers.iter().map(|l| f.layer(l)).collect();
        places.push(0);
        places.push(f.channel("Half", (100, 80), &|x, _| if x < 50 { 255 } else { 0 }));
        let places: Vec<u8> = places.iter().flat_map(|p| f.place(*p)).collect();
        f.out[gap..gap + places.len()].copy_from_slice(&places);
        f.out
    }

    fn at(doc: &Document, x: i32, y: i32) -> [u8; 4] {
        sample_merged(doc.source(), x, y).map(|v| (v * 255.0).round() as u8)
    }

    #[test]
    fn layers_come_with_their_places_masks_and_modes() {
        let path = |steps: &[i32]| (30, steps.iter().flat_map(|s| whole(*s)).collect::<Vec<u8>>());
        let layers = [
            Made {
                name: "Group",
                size: (1, 1),
                set: vec![(29, vec![]), (31, whole(0)), (34, whole(6)), (7, whole(61))],
                ..Made::default()
            },
            Made {
                name: "Red",
                size: (70, 70),
                set: vec![path(&[0, 0]), (15, [whole(20), whole(-10)].concat()), (7, whole(3)), (2, vec![])],
                paint: &|x, _| [255, 0, 0, if x < 35 { 255 } else { 0 }],
                mask: Some(&|_, y| if y < 40 { 255 } else { 0 }),
                ..Made::default()
            },
            Made { name: "Hidden", set: vec![(8, whole(0)), (6, whole(51)), (28, whole(1)), (10, whole(1))], ..Made::default() },
            Made { name: "Under", paint: &|x, _| [200, (x * 2) as u8, 100, 255], ..Made::default() },
        ];
        let set = [(18, [whole(30), vec![2], whole(7), vec![1]].concat()), (19, [150f32.to_be_bytes(), 150f32.to_be_bytes()].concat())];
        for version in [3, 11] {
            let bytes = file(version, &set, &layers);
            let (doc, note) = read(&bytes, "a", 1).unwrap();
            let names: Vec<(&str, u8)> = doc.state.layers.iter().map(|l| (l.name.as_str(), l.depth)).collect();
            assert_eq!(names, [("Under", 0), ("Hidden", 0), ("Red", 1), ("Group", 0)]);
            assert_eq!(note.unwrap(), "Not all could be taken over: what lay outside the canvas was cut off.");
            let of = |name: &str| doc.state.layers.iter().find(|l| l.name == name).unwrap();
            assert!(of("Group").label == 1 && of("Group").group.is_some_and(|g| g.folded && !g.isolate));
            let hidden = of("Hidden");
            assert!(!hidden.visible && hidden.locked && hidden.alpha_lock && hidden.opacity == 0.2);
            assert_eq!((of("Red").blend, doc.active_layer().name.as_str()), (BlendMode::Multiply, "Red"));
            assert_eq!((doc.state.ppi, doc.state.rulers.len()), (Some(150.0), 2));
            assert_eq!((doc.state.kept[0].name.as_str(), doc.state.kept[0].area.bounds().x1), ("Half", 50));
            // Multiplied where it is and its mask lets it through.
            assert_eq!((at(&doc, 19, 5), at(&doc, 20, 5)), ([200, 38, 100, 255], [200, 0, 0, 255]));
            assert_eq!(
                (at(&doc, 54, 29), at(&doc, 54, 30), at(&doc, 55, 5)),
                ([200, 0, 0, 255], [200, 108, 100, 255], [200, 110, 100, 255])
            );
            // Whatever is missing of it, it is no more than an error.
            for n in (0..bytes.len()).step_by(97) {
                let _ = read(&bytes[..n], "a", 1);
            }
        }
    }

    #[test]
    fn what_cuts_off_at_what_is_below_it_is_clipped() {
        let below = |x: i32, _: i32| [255, 255, 255, if x < 50 { 255 } else { 0 }];
        let layers = [
            Made { name: "Multiplied", set: vec![(7, whole(3))], paint: &|_, _| [0, 0, 255, 255], ..Made::default() },
            Made { name: "Below", paint: &below, ..Made::default() },
        ];
        let (doc, _) = read(&file(11, &[], &layers), "a", 1).unwrap();
        assert!(doc.state.layers[1].clip);
        assert_eq!((at(&doc, 10, 10), at(&doc, 60, 10)), ([0, 0, 255, 255], [0; 4]));
    }

    #[test]
    fn colours_are_mixed_as_light_where_it_shows() {
        let layers = |mode| {
            [
                Made { name: "Half", set: vec![(7, whole(mode)), (6, whole(128))], ..Made::default() },
                Made { name: "Black", paint: &|_, _| [0, 0, 0, 255], ..Made::default() },
            ]
        };
        // As it was before 2.10, and since.
        let (old, _) = read(&file(11, &[], &layers(0)), "a", 1).unwrap();
        let (new, note) = read(&file(11, &[], &layers(28)), "a", 1).unwrap();
        assert!(old.state.space.is_srgb() && new.state.space.is_linear() && new.state.deep);
        assert!(note.unwrap().starts_with("GIMP mixes its colours as light"));
        let back = new.state.space.converter_to(&ColorSpace::srgb()).unwrap().layer(&flatten_to_layer(new.source()));
        assert_eq!((at(&old, 5, 5)[0], (back.get(5, 5)[0] + 128) / 257), (128, 188));
    }

    #[test]
    fn filters_and_shadows_stay_on_their_layer() {
        let filters = vec![
            ("gegl:invert-gamma", vec![]),
            ("gegl:gaussian-blur", vec![("std-dev-x", 2.0), ("std-dev-y", 2.0)]),
            ("gegl:dropshadow", vec![("x", 3.0), ("y", 4.0), ("radius", 2.0)]),
            ("gegl:waterpixels", vec![]),
        ];
        let layer = Made { name: "One", filters, ..Made::default() };
        let (doc, note) = read(&file(22, &[], &[layer]), "a", 1).unwrap();
        let live: Vec<Effect> = doc.state.layers[0].live.as_ref().unwrap().list.iter().map(|f| f.effect.clone()).collect();
        // The uppermost is the last to be done.
        assert_eq!(live, [Effect::Blur { radius: 2.0 }, Effect::Invert]);
        let look = doc.state.layers[0].style.as_ref().unwrap().looks[0].clone();
        assert_eq!((look.kind, look.distance, look.size, look.opacity), (LookKind::Shadow, 5.0, 4.0, 0.5));
        assert_eq!(note.unwrap(), "Not all could be taken over: filters of a kind there is not here were left out.");
    }

    #[test]
    fn settings_are_read_as_they_are_written() {
        let set = List::read("(text \"a \\\"b\\\"\\n\\303\\274\") (size 24.5)\n# not this\n(color (color-rgb 1 0.5 0)) (open \"x\"");
        let second = |name: &str| set.find(name).and_then(|l| l.0.get(1)).cloned();
        assert_eq!(second("text").unwrap().text(), Some("a \"b\"\nü"));
        assert_eq!((second("size").unwrap().number(), set.find("open").is_some()), (Some(24.5), true));
        assert_eq!(colour_of(set.find("color").unwrap()), Some(Rgba::rgb(1.0, 0.5, 0.0)));
        let white = raw_colour("R'G'B'A u8", &[255, 255, 255, 255]);
        assert_eq!((white, raw_colour("CIE Lab float", &[0; 12])), (Some(Rgba::WHITE), None));
        // Levels for all channels, and for one.
        let levels = "(channel value) (low-input 0.25) (high-input 1) (channel red) (gamma 2)";
        let set = Settings { list: List::read(levels), ..Settings::default() };
        let Some((Effect::Curves(curves), true)) = effect_of("gimp:levels", &set) else { panic!() };
        assert!(curves.channel(0).at(0.25) < 0.01 && curves.channel(1).at(0.25) > 0.45 && curves.channel(2).is_plain());
    }

    #[test]
    fn text_stays_text() {
        let said = "(text \"Hello\") (font \"Sans\") (font-size 20) (font-size-unit pixels) (color (color-rgb 0 0 1)) \
                    (justify center) (box-mode fixed)\0";
        let parasite = [named("gimp-text-layer"), whole(0), whole(said.len() as i32), said.into()].concat();
        let layer =
            Made { name: "Hello", set: vec![(21, parasite), (15, [whole(4), whole(6)].concat())], size: (60, 30), ..Made::default() };
        let (doc, _) = read(&file(11, &[], &[layer]), "a", 1).unwrap();
        let vector = doc.state.layers[0].vector.as_ref().unwrap();
        let text = vector.objects[0].text().unwrap();
        assert_eq!((text.words.text.as_str(), text.options.size, text.width), ("Hello", 20.0, Some(60.0)));
        assert_eq!((text.options.align, text.options.family.as_str()), (Align::Centre, with_fonts(|l| l.usual(false)).as_str()));
        // Its picture is the one of the file until it is changed.
        assert_eq!(at(&doc, 5, 7), [255; 4]);
    }

    #[test]
    fn a_packed_file_is_unpacked_if_it_is_one() {
        let pack = |data: &[u8]| {
            let mut out = Vec::new();
            flate2::read::GzEncoder::new(data, flate2::Compression::fast()).read_to_end(&mut out).unwrap();
            out
        };
        let all = file(3, &[], &[Made::default()]);
        assert!(unpacked(pack(&all)).unwrap() == all && unpacked(all.clone()).unwrap() == all);
        assert!(unpacked(pack(b"something else")).is_err());
    }
}
