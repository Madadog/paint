//! Writing GIMP's documents, as GIMP 2.10 and later read them. Layers are as
//! large as the canvas, so that they can be painted on everywhere there too,
//! but for texts. Colours are mixed as they are here, which each layer says.

use crate::blend::BlendMode;
use crate::color::Px;
use crate::document::{Document, Layer, mask_cover};
use crate::plainer::{self, Keep, Notes};
use crate::psd::straight;
use crate::psd_text::only_text;
use crate::rows::Row;
use crate::rulers::RulerKind;
use crate::selection::Selection;
use crate::text::{Align, Look, TextOptions, with_fonts};
use crate::tiles::{IRect, TileLayer, tile_index};
use crate::vector::{Affine, Vector};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use rayon::prelude::*;
use std::collections::HashMap;
use std::io::Write;

const SIDE: i32 = 64;
/// The version that first has masks of groups where they belong.
const VERSION: u32 = 13;
/// The longest side there can be in GIMP.
const LONGEST: i32 = 1 << 18;
/// What a pass-through group says instead of how it is blended.
const THROUGH: u32 = 61;

/// The number of a way of blending, and whether it is the same there.
fn number(mode: BlendMode) -> (u32, bool) {
    use BlendMode as B;
    match mode {
        B::Normal => (28, true),
        B::Dissolve => (1, true),
        B::Multiply => (30, true),
        B::Screen => (31, true),
        B::Overlay => (23, true),
        B::Difference => (32, true),
        B::Add => (33, true),
        B::Subtract => (34, true),
        B::Darken => (35, true),
        B::Lighten => (36, true),
        B::Divide => (41, true),
        B::ColorDodge => (42, true),
        B::ColorBurn => (43, true),
        B::HardLight => (44, true),
        B::SoftLight => (45, false),
        B::GrainExtract => (46, true),
        B::GrainMerge => (47, true),
        B::VividLight => (48, true),
        B::PinLight => (49, true),
        B::LinearLight => (50, true),
        B::HardMix => (51, true),
        B::Exclusion => (52, true),
        B::LinearBurn => (53, true),
        B::DarkerColor => (54, false),
        B::LighterColor => (55, false),
        B::Hue => (24, false),
        B::Saturation => (25, false),
        B::Color => (26, false),
        B::Luminosity => (27, false),
    }
}

/// The older form of some of them, for what is partly seen through: where a
/// colour goes past black or white it is held there before it is mixed with
/// what is below, as it is here, which the newer ones only do afterwards. It
/// goes by how light colours look, and is the same over what is solid.
fn older(mode: BlendMode) -> Option<u32> {
    use BlendMode as B;
    Some(match mode {
        B::Add => 7,
        B::Subtract => 8,
        B::Divide => 15,
        B::ColorDodge => 16,
        B::ColorBurn => 17,
        B::GrainExtract => 20,
        B::GrainMerge => 21,
        _ => return None,
    })
}

/// Where a picture can not be seen through, a row of pixels after another.
#[derive(Clone)]
struct Solid {
    there: Vec<bool>,
    width: i32,
    /// The image is mixed as light, which the older form is not.
    light: bool,
}

impl Solid {
    fn new(width: i32, height: i32, light: bool) -> Solid {
        Solid { there: vec![false; width as usize * height as usize], width, light }
    }

    /// Lay rows down one after another, and take note of those whose blending
    /// has to be of the older form, or can only come near (0).
    fn lay(&mut self, rows: &[Row<()>], old: &mut HashMap<u64, u32>) {
        for row in rows {
            let layer = &row.layer;
            let holds = older(layer.blend).is_some() || matches!(layer.blend, BlendMode::LinearBurn | BlendMode::LinearLight);
            let whole = layer.opacity >= 1.0 && layer.mask.is_none();
            if layer.group.is_some() {
                if !layer.isolated() && !row.inherits && whole && layer.visible {
                    self.lay(&row.inside, old);
                    continue;
                }
                if holds && !whole {
                    old.insert(layer.id, 0);
                }
                let mut own = match layer.isolated() {
                    true => Solid { there: vec![false; self.there.len()], ..*self },
                    false => self.clone(),
                };
                own.lay(&row.inside, old);
                if layer.isolated() && whole && layer.visible {
                    self.there.iter_mut().zip(&own.there).for_each(|(all, own)| *all |= own);
                }
                continue;
            }
            let (mut thin, mut bare) = (!whole, false);
            layer.pixels.for_each_tile(layer.pixels.bounds(), |tile, r| {
                for (x, y) in (r.y0..r.y1).flat_map(|y| (r.x0..r.x1).map(move |x| (x, y))) {
                    let (a, at) = (tile[tile_index(x, y)][3], (y * self.width + x) as usize);
                    if a > 0 {
                        thin |= a < 65535;
                        bare |= !self.there[at];
                        self.there[at] |= a == 65535 && whole && layer.visible;
                    }
                }
            });
            if holds && thin {
                old.insert(layer.id, older(layer.blend).filter(|_| !bare && !self.light).unwrap_or(0));
            }
        }
    }
}

/// How the numbers of a picture are written.
enum Ink {
    Byte,
    Short,
    /// Each colour is one of a palette.
    Places(HashMap<Px, u8>),
}

struct Writer {
    out: Vec<u8>,
    ink: Ink,
    /// Colours are mixed as amounts of light.
    light: bool,
    size: (i32, i32),
    active: u64,
    /// The layers that are blended in an older way.
    old: HashMap<u64, u32>,
    notes: Notes,
}

/// A piece of a picture, packed.
fn packed(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut z = ZlibEncoder::new(Vec::new(), Compression::new(6));
    z.write_all(bytes).and_then(|()| z.finish()).map_err(|e| e.to_string())
}

/// Words as they stand between quotes.
fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' => out += "\\n",
            '\t' => out += "\\t",
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out + "\""
}

impl Writer {
    fn u32(&mut self, v: u32) {
        self.out.extend(v.to_be_bytes());
    }

    fn text(&mut self, text: &str) {
        let text = text.replace('\0', "");
        self.u32(text.len() as u32 + 1);
        self.out.extend(text.as_bytes());
        self.out.push(0);
    }

    fn property(&mut self, kind: u32, data: &[u8]) {
        self.u32(kind);
        self.u32(data.len() as u32);
        self.out.extend(data);
    }

    fn number(&mut self, kind: u32, v: u32) {
        self.property(kind, &v.to_be_bytes());
    }

    /// Room for a place in the file that is not yet known.
    fn room(&mut self) -> usize {
        self.out.extend([0; 8]);
        self.out.len() - 8
    }

    /// Say that what comes now is what that place is of.
    fn here(&mut self, room: usize) {
        let at = self.out.len() as u64;
        self.out[room..room + 8].copy_from_slice(&at.to_be_bytes());
    }

    /// A picture of some size, whose tiles are made from where they are in it.
    fn picture(&mut self, (w, h): (i32, i32), pixel: usize, tile: impl Fn(IRect) -> Vec<u8> + Sync) -> Result<(), String> {
        self.u32(w as u32);
        self.u32(h as u32);
        self.u32(pixel as u32);
        let level = self.room();
        self.room();
        self.here(level);
        self.u32(w as u32);
        self.u32(h as u32);
        let places: Vec<(i32, i32)> = (0..(h + SIDE - 1) / SIDE).flat_map(|y| (0..(w + SIDE - 1) / SIDE).map(move |x| (x, y))).collect();
        let rooms: Vec<usize> = places.iter().map(|_| self.room()).collect();
        self.room();
        for (places, rooms) in places.chunks(512).zip(rooms.chunks(512)) {
            let make = |(x, y): &(i32, i32)| {
                let (x, y) = (x * SIDE, y * SIDE);
                packed(&tile(IRect::new(x, y, (x + SIDE).min(w), (y + SIDE).min(h))))
            };
            let made: Vec<Vec<u8>> = places.par_iter().map(make).collect::<Result<_, String>>()?;
            for (room, tile) in rooms.iter().zip(made) {
                self.here(*room);
                self.out.extend(tile);
            }
        }
        Ok(())
    }

    fn paint(&mut self, pixels: &TileLayer, rect: IRect) -> Result<(), String> {
        let ink = std::mem::replace(&mut self.ink, Ink::Byte);
        let pixel = match &ink {
            Ink::Byte => 4,
            Ink::Short => 8,
            Ink::Places(_) => 2,
        };
        let done = self.picture((rect.width(), rect.height()), pixel, |r| {
            let mut out = Vec::with_capacity((r.width() * r.height()) as usize * pixel);
            for (x, y) in (r.y0..r.y1).flat_map(|y| (r.x0..r.x1).map(move |x| (x + rect.x0, y + rect.y0))) {
                let p = pixels.get(x, y);
                match &ink {
                    Ink::Byte => out.extend(straight(p).map(|v| ((v as u32 + 128) / 257) as u8)),
                    Ink::Short => out.extend(straight(p).iter().flat_map(|v| v.to_be_bytes())),
                    Ink::Places(all) => out.extend([all.get(&p).copied().unwrap_or(0), if p[3] == 0 { 0 } else { 255 }]),
                }
            }
            out
        });
        self.ink = ink;
        done
    }

    /// The mask of a layer, or a selection: how much shows at each place.
    fn cover(&mut self, name: &str, rect: IRect, hidden: bool, of: impl Fn(i32, i32) -> u16 + Sync) -> Result<(), String> {
        self.u32(rect.width() as u32);
        self.u32(rect.height() as u32);
        self.text(name);
        self.number(6, 128);
        self.number(8, !hidden as u32);
        self.property(16, &[0, 0, 0]);
        self.property(0, &[]);
        let room = self.room();
        self.here(room);
        let deep = matches!(self.ink, Ink::Short);
        self.picture((rect.width(), rect.height()), 1 + deep as usize, |r| {
            let values = (r.y0..r.y1).flat_map(|y| (r.x0..r.x1).map(move |x| (x, y))).map(|(x, y)| of(x + rect.x0, y + rect.y0));
            match deep {
                true => values.flat_map(u16::to_be_bytes).collect(),
                false => values.map(|v| ((v as u32 + 128) / 257) as u8).collect(),
            }
        })
    }

    fn row(&mut self, row: &Row<()>, path: &[u32], under_mask: bool) -> Result<(), String> {
        let layer = &row.layer;
        let all = IRect::new(0, 0, self.size.0, self.size.1);
        let mut rect = all;
        let mut said = None;
        if let Some(vector) = layer.vector.as_ref().filter(|_| layer.group.is_none()) {
            match (!under_mask && layer.mask.is_none()).then(|| self.words(vector, &layer.pixels)).flatten() {
                Some((text, at)) => (said, rect) = (Some(text), at),
                None => {
                    self.notes.insert("shapes, and text that is more than GIMP has words for, went as paint");
                }
            }
        }
        if layer.map.is_some() {
            self.notes.insert("tiles went as paint");
        }
        self.u32(rect.width() as u32);
        self.u32(rect.height() as u32);
        self.u32(if matches!(self.ink, Ink::Places(_)) { 5 } else { 1 });
        self.text(&layer.name);
        if layer.group.is_some() {
            self.property(29, &[]);
        }
        if path.len() > 1 {
            self.property(30, &path.iter().flat_map(|i| i.to_be_bytes()).collect::<Vec<_>>());
        }
        if layer.id == self.active {
            self.property(2, &[]);
        }
        let opacity = layer.opacity.clamp(0.0, 1.0);
        self.number(6, (opacity * 255.0).round() as u32);
        self.number(33, opacity.to_bits());
        self.number(8, layer.visible as u32);
        self.number(34, [0, 6, 4, 3, 2, 1, 7, 8].get(layer.label as usize).copied().unwrap_or(0));
        self.number(28, layer.locked as u32);
        self.number(10, layer.alpha_lock as u32);
        self.number(11, layer.mask.as_ref().is_some_and(|m| m.on) as u32);
        self.number(12, 0);
        self.number(13, 0);
        self.property(15, &[rect.x0, rect.y0].map(i32::to_be_bytes).concat());
        let (mode, same) = number(layer.blend);
        let old = self.old.get(&layer.id).copied();
        let mode = old.filter(|m| *m > 0).unwrap_or(mode);
        if !same || old == Some(0) {
            self.notes.insert("the way some layers are blended only comes near");
        }
        let through = layer.group.is_some() && !layer.isolated() && !row.inherits;
        self.number(7, if through { THROUGH } else { mode });
        // All of it is mixed by what the numbers are, and nothing but what is
        // clipped goes by what is below it.
        let space = match mode {
            1..=21 => 4,
            _ if self.light => 1,
            _ => 2,
        };
        self.number(37, space);
        self.number(36, space);
        self.number(35, if row.inherits { 2 } else { 1 });
        if let Some(text) = said {
            self.number(26, 0);
            let mut data = Vec::new();
            parasite(&mut data, "gimp-text-layer", format!("{text}\0").as_bytes());
            self.property(21, &data);
        }
        if let Some(group) = layer.group {
            self.number(31, !group.folded as u32);
        }
        self.property(0, &[]);
        let (picture, mask) = (self.room(), self.room());
        self.here(picture);
        self.paint(&layer.pixels, rect)?;
        if let Some(own) = &layer.mask {
            self.here(mask);
            let cover = |x: i32, y: i32| (mask_cover(own.pixels.get(x, y)) * 65535.0 + 0.5) as u16;
            self.cover(&format!("{} mask", layer.name), rect, false, cover)?;
        }
        Ok(())
    }

    /// The settings that make a layer a text, and where the layer is: if it is
    /// one that GIMP has words for.
    fn words(&self, vector: &Vector, pixels: &TileLayer) -> Option<(String, IRect)> {
        let (object, text, fill) = only_text(vector)?;
        let options = &text.options;
        let Affine([a, b, c, d, x, y]) = object.matrix;
        let straight = (a - 1.0).abs() < 1e-4 && (d - 1.0).abs() < 1e-4 && b.abs() < 1e-4 && c.abs() < 1e-4;
        if !straight || options.vertical || fill.a < 1.0 {
            return None;
        }
        let base = options.look();
        let natural = with_fonts(|l| l.line_of(&base)).advance;
        let [left, top, right, bottom] = text.setting().frame();
        let (x0, x1) = text.width.map_or((left, right), |w| (0.0, w));
        let [x0, y0] = [x + x0, y + top].map(|v| v.round() as i32);
        let own = IRect::new(x0, y0, ((x + x1).ceil() as i32).max(x0 + 1), ((y + bottom).ceil() as i32).max(y0 + 1));
        // It starts where the text does, for the letters are set anew from
        // there, but none may be cut off at the end.
        let there = pixels.content_bounds();
        let rect = IRect { x1: own.x1.max(there.x1), y1: own.y1.max(there.y1), ..own };
        let mut out = String::new();
        let stretches = text.words.stretches(&base);
        if stretches.iter().all(|s| s.look == base) && !base.underline && !base.strike {
            out += &format!("(text {})\n", quoted(&text.words.text));
        } else {
            let marked: String = stretches.iter().map(|s| marked(&text.words.text[s.from..s.to], &s.look, &base)).collect();
            out += &format!("(markup {})\n", quoted(&format!("<markup>{marked}</markup>")));
        }
        out += &format!("(font {})\n(font-size {:.6})\n(font-size-unit pixels)\n", quoted(&font(&base)), base.size);
        out += &format!("(antialias {})\n(hinting no)\n(base-direction ltr)\n", if options.antialias { "yes" } else { "no" });
        let [r, g, b] = base.color.map_or([fill.r, fill.g, fill.b], |c| [c[0], c[1], c[2]]);
        out += &format!("(color (color-rgb {r:.6} {g:.6} {b:.6}))\n");
        let justify = match options.align {
            Align::Left => "left",
            Align::Right => "right",
            Align::Centre => "center",
            Align::Justified => "fill",
        };
        out += &format!("(justify {justify})\n(indent 0.000000)\n");
        out += &format!("(line-spacing {:.6})\n(letter-spacing {:.6})\n", natural * (options.line_height - 1.0), base.spacing);
        match text.width {
            Some(w) => {
                let high = bottom - top;
                out += &format!("(box-mode fixed)\n(box-width {w:.6})\n(box-height {high:.6})\n(box-unit pixels)\n");
            }
            None => out += "(box-mode dynamic)\n",
        }
        Some((out, rect))
    }
}

/// The name of a font with its face, as it is asked for there.
fn font(look: &Look) -> String {
    let plain = look.face.is_empty() || look.face == TextOptions::default().face;
    if plain { look.family.clone() } else { format!("{} {}", look.family, look.face) }
}

/// Part of a text with marks for what is different about it.
fn marked(text: &str, look: &Look, base: &Look) -> String {
    let mut about = String::new();
    if (&look.family, &look.face) != (&base.family, &base.face) {
        about += &format!(" font=\"{}\"", escaped(&font(look)));
    }
    if look.size != base.size {
        about += &format!(" size=\"{}\"", (look.size * 1024.0).round());
    }
    if look.spacing != base.spacing {
        about += &format!(" letter_spacing=\"{}\"", (look.spacing * 1024.0).round());
    }
    if let Some([r, g, b, _]) = look.color.filter(|_| look.color != base.color) {
        let [r, g, b] = [r, g, b].map(byte);
        about += &format!(" foreground=\"#{r:02x}{g:02x}{b:02x}\"");
    }
    let mut out = escaped(text);
    if !about.is_empty() {
        out = format!("<span{about}>{out}</span>");
    }
    if look.underline {
        out = format!("<u>{out}</u>");
    }
    if look.strike {
        out = format!("<s>{out}</s>");
    }
    out
}

/// A share of a colour, of 255.
fn byte(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Words as they stand in XML, where a new line stays one.
fn escaped(text: &str) -> String {
    text.split('\n').map(crate::svg::escaped).collect::<Vec<_>>().join("\n")
}

/// A named piece of data that goes with an image or a layer.
fn parasite(out: &mut Vec<u8>, name: &str, data: &[u8]) {
    out.extend((name.len() as u32 + 1).to_be_bytes());
    out.extend(name.as_bytes());
    out.push(0);
    // It is to be kept.
    out.extend(1u32.to_be_bytes());
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(data);
}

/// The place of each colour in the palette of an image, if its layers can be
/// written as such.
fn places(doc: &Document, rows: &[Row<()>]) -> Option<HashMap<Px, u8>> {
    let indexed = doc.state.indexed.as_ref()?;
    let mut all = HashMap::new();
    for (i, ink) in indexed.inks(&doc.state.space).into_iter().enumerate().rev() {
        if ink[3] == u16::MAX {
            all.insert(ink, i as u8);
        }
    }
    fn fits(rows: &[Row<()>], all: &HashMap<Px, u8>) -> bool {
        rows.iter().all(|r| {
            let l: &Layer = &r.layer;
            let plain = l.blend == BlendMode::Normal && l.opacity >= 1.0 && l.mask.is_none() && !r.inherits;
            let mut known = true;
            l.pixels.for_each_tile(l.pixels.bounds(), |t, _| known &= t.iter().all(|p| p[3] == 0 || all.contains_key(p)));
            plain && known && fits(&r.inside, all)
        })
    }
    fits(rows, &all).then_some(all)
}

/// The image as a file, and what there is to say about what it has not.
pub fn write(doc: &Document) -> Result<(Vec<u8>, Option<String>), String> {
    let st = &doc.state;
    if st.width.max(st.height) > LONGEST {
        return Err(format!("a .xcf file holds no more than {LONGEST} pixels each way"));
    }
    let (rows, mut notes) = plainer::rows(st, &Keep::NOTHING);
    let places = places(doc, &rows);
    if st.indexed.is_some() && places.is_none() {
        notes.insert("the palette was left out, as there are colours that are not in it or are mixed");
    }
    let light = st.space.is_linear();
    let icc = match light {
        true => st.space.in_looks().filter(|s| !s.is_srgb()).map(|s| s.icc().to_vec()),
        false => (!st.space.is_srgb()).then(|| st.space.icc().to_vec()),
    };
    let ink = match places {
        Some(places) => Ink::Places(places),
        None if st.deep || light => Ink::Short,
        None => Ink::Byte,
    };
    let (kind, precision) = match ink {
        Ink::Places(_) => (2, 150),
        Ink::Byte => (0, 150),
        Ink::Short => (0, if light { 200 } else { 250 }),
    };
    let mut old = HashMap::new();
    Solid::new(st.width, st.height, light).lay(&rows, &mut old);
    let active = st.layers.get(st.active).map_or(0, |l| l.id);
    let mut w = Writer { out: Vec::new(), ink, light, size: (st.width, st.height), active, old, notes };
    w.out.extend(format!("gimp xcf v{VERSION:03}\0").as_bytes());
    for v in [st.width as u32, st.height as u32, kind, precision] {
        w.u32(v);
    }
    if let (Ink::Places(_), Some(indexed)) = (&w.ink, &st.indexed) {
        let mut data = (indexed.colours().len() as u32).to_be_bytes().to_vec();
        data.extend(indexed.colours().iter().flat_map(|c| [c.r, c.g, c.b].map(byte)));
        w.property(1, &data);
    }
    w.property(17, &[2]);
    let mut guides = Vec::new();
    for ruler in st.rulers.iter() {
        let (a, b) = (ruler.point(0), ruler.point(1.min(ruler.points().len() - 1)));
        match ruler.kind {
            RulerKind::Guide if a.y == b.y => guides.extend((a.y.round() as i32).to_be_bytes().into_iter().chain([1])),
            RulerKind::Guide if a.x == b.x => guides.extend((a.x.round() as i32).to_be_bytes().into_iter().chain([2])),
            _ => {
                w.notes.insert("rulers other than level and upright guides were left out");
            }
        }
    }
    if !guides.is_empty() {
        w.property(18, &guides);
    }
    if let Some(ppi) = st.ppi {
        w.property(19, &[ppi, ppi].map(|v| v.to_bits().to_be_bytes()).concat());
    }
    w.number(22, 1);
    if let Some(icc) = icc {
        let mut data = Vec::new();
        parasite(&mut data, "icc-profile", &icc);
        w.property(21, &data);
    }
    w.property(0, &[]);

    // The uppermost is first, and a group is before what is in it.
    fn listed<'a>(rows: &'a [Row<()>], path: &[u32], under_mask: bool, out: &mut Vec<(&'a Row<()>, Vec<u32>, bool)>) {
        for (i, row) in rows.iter().rev().enumerate() {
            let path = [path, &[i as u32]].concat();
            out.push((row, path.clone(), under_mask));
            listed(&row.inside, &path, under_mask || row.layer.mask.is_some(), out);
        }
    }
    let mut list = Vec::new();
    listed(&rows, &[], false, &mut list);
    let rooms: Vec<usize> = list.iter().map(|_| w.room()).collect();
    w.room();
    let kept: Vec<usize> = st.kept.iter().map(|_| w.room()).collect();
    w.room();
    for ((row, path, under_mask), room) in list.iter().zip(rooms) {
        w.here(room);
        w.row(row, path, *under_mask)?;
    }
    for (kept, room) in st.kept.iter().zip(kept) {
        w.here(room);
        let area: &Selection = &kept.area;
        w.cover(&kept.name, IRect::new(0, 0, st.width, st.height), true, |x, y| area.get(x, y) as u16 * 257)?;
    }
    let notes: Vec<&str> = w.notes.iter().copied().collect();
    Ok((w.out, (!notes.is_empty()).then(|| notes.join("; "))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;
    use crate::colorspace::{ColorSpace, Standard};
    use crate::composite::flatten_to_layer;
    use crate::document::{Group, Layer};
    use crate::kept::Kept;
    use crate::pixel::Reduce;
    use crate::rulers::Ruler;
    use crate::text::Words;
    use crate::vector::{Kind, Paint, Style, TextObject};
    use eframe::egui::vec2;

    fn back(d: &Document) -> (Document, Option<String>, Option<String>) {
        let (bytes, lost) = write(d).unwrap();
        // What is broken off says so, and does no more.
        for n in (0..bytes.len()).step_by(bytes.len() / 23 + 1) {
            let _ = crate::xcf::read(&bytes[..n], "broken", 3);
        }
        let (e, note) = crate::xcf::read(&bytes, "back", 2).unwrap();
        (e, lost, note)
    }

    fn alike(d: &Document, e: &Document, near: u16) {
        let (one, other) = (flatten_to_layer(d.source()), flatten_to_layer(e.source()));
        for (x, y) in (0..d.height()).flat_map(|y| (0..d.width()).map(move |x| (x, y))) {
            let (a, b) = (one.get(x, y), other.get(x, y));
            assert!((0..4).all(|c| a[c].abs_diff(b[c]) <= near), "{x} {y}: {a:?} {b:?}");
        }
    }

    #[test]
    fn an_image_comes_back_looking_the_same() {
        let mut d = crate::plainer::tests::busy();
        d.state.ppi = Some(300.0);
        let (e, lost, note) = back(&d);
        assert_eq!(lost.unwrap().matches(';').count(), 2);
        assert_eq!(note, None);
        alike(&d, &e, 600);
        assert_eq!((e.state.ppi, e.state.deep), (Some(300.0), false));
        d.state.deep = true;
        let (e, ..) = back(&d);
        assert!(e.state.deep);
        alike(&d, &e, 8);
    }

    #[test]
    fn every_way_of_blending_has_a_number() {
        for mode in BlendMode::ALL {
            let mut d = Document::new(1, "one", 40, 40, None);
            d.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 40, 30), Rgba::rgb(0.6, 0.3, 0.7).to_px());
            d.add_layer();
            let top = d.active_layer_mut();
            top.pixels.fill_rect(IRect::new(5, 5, 35, 30), Rgba::rgb(0.5, 0.8, 0.2).to_px());
            (top.blend, top.opacity, top.label) = (mode, 0.6, 5);
            let (e, lost, _) = back(&d);
            let layer = e.state.layers.last().unwrap();
            assert_eq!((layer.blend, layer.label), (mode, 5), "{lost:?}");
            assert!((layer.opacity - 0.6).abs() < 1e-3);
        }
    }

    #[test]
    fn what_is_about_an_image_comes_back() {
        let mut d = Document::new(1, "one", 90, 70, None);
        d.add_layer();
        let at = d.state.active;
        d.state.layers[at].name = "Größe “x”".to_owned();
        (d.state.layers[at].locked, d.state.layers[at].alpha_lock, d.state.layers[at].visible) = (true, true, false);
        let mut group = Layer { id: 77, name: "Empty".to_owned(), ..d.state.layers[at].clone() };
        group.group = Some(Group { isolate: false, folded: true });
        d.state.layers.push(group);
        d.state.active = 0;
        d.state.kept.push(Kept { name: "Sky".to_owned(), area: Selection::from_rect(90, 70, IRect::new(10, 5, 80, 20)).into() });
        d.state.rulers = vec![
            Ruler::new(RulerKind::Guide, &[vec2(0.0, 30.0), vec2(90.0, 30.0)]),
            Ruler::new(RulerKind::Guide, &[vec2(45.0, 0.0), vec2(45.0, 70.0)]),
        ];
        let (e, lost, note) = back(&d);
        assert_eq!((lost, note), (None, None));
        let of = |d: &Document| -> Vec<_> {
            d.state
                .layers
                .iter()
                .map(|l| (l.name.clone(), l.visible, l.locked, l.alpha_lock, l.depth, l.group.map(|g| (g.isolate, g.folded))))
                .collect()
        };
        assert_eq!(of(&d), of(&e));
        assert_eq!(e.state.active, 0);
        assert_eq!(e.state.kept[0].name, "Sky");
        assert_eq!([9, 10, 79, 80].map(|x| e.state.kept[0].area.get(x, 10)), [0, 255, 255, 0]);
        let ways: Vec<f32> =
            e.state.rulers.iter().map(|r| if r.point(0).y == r.point(1).y { r.point(0).y } else { -r.point(0).x }).collect();
        assert_eq!(ways, [30.0, -45.0]);
    }

    #[test]
    fn a_palette_goes_along_where_it_can() {
        let mut d = Document::new(1, "one", 70, 70, None);
        let inks = [Rgba::rgb(1.0, 0.0, 0.0), Rgba::rgb(0.0, 0.2, 0.0), Rgba::rgb(0.0, 0.0, 1.0)];
        d.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 50, 70), inks[1].to_px());
        d.index_colours("three", &inks, Reduce::default());
        let (e, lost, _) = back(&d);
        assert_eq!(lost, None);
        assert_eq!(e.state.indexed.as_ref().unwrap().colours().len(), 3);
        alike(&d, &e, 0);
        d.active_layer_mut().opacity = 0.5;
        let (e, lost, _) = back(&d);
        assert!(lost.unwrap().contains("palette") && e.state.indexed.is_none());
        alike(&d, &e, 300);
    }

    #[test]
    fn colour_spaces_come_back() {
        for space in [
            ColorSpace::standard(Standard::DisplayP3),
            ColorSpace::standard(Standard::LinearSrgb),
            ColorSpace::standard(Standard::DisplayP3).in_light().unwrap(),
        ] {
            let mut d = crate::plainer::tests::busy();
            d.convert_space(space.clone());
            let (e, ..) = back(&d);
            assert_eq!(e.state.space.is_linear(), space.is_linear(), "{}", space.name());
            assert_eq!(e.state.space.as_standard(), space.as_standard());
            alike(&d, &e, 700);
        }
    }

    #[test]
    fn a_text_stays_a_text() {
        let mut d = Document::new(1, "one", 300, 200, None);
        let options = TextOptions { size: 30.0, line_height: 1.25, align: Align::Centre, spacing: 1.5, ..TextOptions::default() };
        let base = options.look();
        let mut words = Words::from("Grün & (rot)\nzwei \"<3\"");
        words.restyle(0..5, &base, |l| (l.size, l.underline, l.color) = (44.0, true, Some([0.0, 0.4, 1.0, 1.0])));
        for (words, width) in [(words, None), (Words::from("some words that wrap"), Some(140.0))] {
            d.add_layer();
            let mut v = Vector::default();
            let style = Style { fill: Some(Paint::Flat([0.6, 0.2, 0.0, 1.0])), ..Style::default() };
            v.add(Kind::Text(TextObject { width, ..TextObject::new(words, options.clone()) }), style, Affine::translate(vec2(40.0, 60.0)));
            let (w, h, space) = (d.width(), d.height(), d.state.space.clone());
            let layer = d.active_layer_mut();
            layer.pixels = v.render(w, h, &space);
            layer.vector = Some(v.into());
        }
        let (e, lost, _) = back(&d);
        assert_eq!(lost, None);
        alike(&d, &e, 300);
        for (a, b) in d.state.layers.iter().zip(&e.state.layers).skip(1) {
            let of = |l: &Layer| l.vector.as_ref().unwrap().objects[0].clone();
            let (a, b) = (of(a), of(b));
            let (s, t) = (a.text().unwrap(), b.text().unwrap());
            assert_eq!(s.words.text, t.words.text);
            assert_eq!((s.options.align, s.width), (t.options.align, t.width));
            assert!((s.options.line_height - t.options.line_height).abs() < 1e-3 && (s.options.spacing - t.options.spacing).abs() < 1e-3);
            let (p, q) = (s.words.stretches(&s.options.look()), t.words.stretches(&t.options.look()));
            assert_eq!(p.len(), q.len());
            for (p, q) in p.iter().zip(&q) {
                assert_eq!((p.from, p.to, p.look.underline, &p.look.family), (q.from, q.to, q.look.underline, &q.look.family));
                assert!((p.look.size - q.look.size).abs() < 0.01);
            }
            assert!(
                (a.matrix.0[4] - b.matrix.0[4]).abs() < 1.0 && (a.matrix.0[5] - b.matrix.0[5]).abs() < 1.0,
                "{:?} {:?}",
                a.matrix,
                b.matrix
            );
        }
    }
}
