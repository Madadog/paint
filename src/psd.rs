//! Photoshop's files: layers, groups, masks, clipping and blending, read and
//! written.
//!
//! The format is described at
//! <https://www.adobe.com/devnet-apps/photoshop/fileformatashtml/>. What one
//! program has and the other has not goes as paint (tiles, bent text) or stays
//! behind, and both ways the person is told so. Adjustments are in
//! [`crate::psd_adjust`], effects in [`crate::psd_looks`], text in
//! [`crate::psd_text`] and shapes in [`crate::psd_shapes`].

use crate::abr;
use crate::adobe::{Bytes, Object, unpack_bits};
use crate::blend::BlendMode;
use crate::brush::own::Picture;
use crate::color::{Px, f_to_px, px_to_f};
use crate::colorspace::{ColorSpace, Standard};
use crate::composite::flatten_to_layer;
use crate::device::{self, Device, Press, Taking, Which};
use crate::document::{DocId, DocState, Document, Group, Layer, LayerMask, MAX_DEPTH, mask_cover};
use crate::kept::Kept;
use crate::looks::{self, Style};
use crate::psd_adjust;
use crate::psd_looks::{self, Patterns};
use crate::psd_shapes;
use crate::psd_text;
use crate::rulers::{self, Ruler, RulerKind};
use crate::selection::Selection;
use crate::tiles::{IRect, TileLayer};
use crate::vector::{Swatch, Vector};
use eframe::egui::{Vec2, vec2};
use std::io::Read;
use std::sync::Arc;

/// The longest side the format has room for.
const LONGEST: i32 = 30_000;

/// The parts that have a longer length in the format for large files.
const LONG: [&[u8; 4]; 13] =
    [b"LMsk", b"Lr16", b"Lr32", b"Layr", b"Mt16", b"Mt32", b"Mtrn", b"Alph", b"FMsk", b"lnk2", b"FEid", b"FXid", b"PxSD"];

// ------------------------------------------------------------- blend modes

const MODES: [(&[u8; 4], BlendMode); 27] = [
    (b"norm", BlendMode::Normal),
    (b"diss", BlendMode::Dissolve),
    (b"mul ", BlendMode::Multiply),
    (b"scrn", BlendMode::Screen),
    (b"over", BlendMode::Overlay),
    (b"dark", BlendMode::Darken),
    (b"lite", BlendMode::Lighten),
    (b"div ", BlendMode::ColorDodge),
    (b"idiv", BlendMode::ColorBurn),
    (b"hLit", BlendMode::HardLight),
    (b"sLit", BlendMode::SoftLight),
    (b"diff", BlendMode::Difference),
    (b"smud", BlendMode::Exclusion),
    (b"lddg", BlendMode::Add),
    (b"fsub", BlendMode::Subtract),
    (b"hue ", BlendMode::Hue),
    (b"sat ", BlendMode::Saturation),
    (b"colr", BlendMode::Color),
    (b"lum ", BlendMode::Luminosity),
    (b"lbrn", BlendMode::LinearBurn),
    (b"dkCl", BlendMode::DarkerColor),
    (b"lgCl", BlendMode::LighterColor),
    (b"vLit", BlendMode::VividLight),
    (b"lLit", BlendMode::LinearLight),
    (b"pLit", BlendMode::PinLight),
    (b"hMix", BlendMode::HardMix),
    (b"fdiv", BlendMode::Divide),
];

fn mode(key: &[u8]) -> Option<BlendMode> {
    MODES.iter().find(|(k, _)| *k == key).map(|(_, m)| *m)
}

fn key(mode: BlendMode) -> &'static [u8; 4] {
    MODES.iter().find(|(_, m)| *m == mode).map_or(b"norm", |(k, _)| k)
}

// ------------------------------------------------------------------- read

/// What kind of picture the whole file is.
#[derive(Clone, Copy)]
struct Kind {
    large: bool,
    /// Bytes to a number: 1 or 2.
    bytes: usize,
    grey: bool,
}

/// What the numbers of each pixel stand for.
enum Meaning {
    /// Red, green and blue, in the image's own space.
    Rgb,
    Grey,
    /// Something a profile tells of: inks, or greys.
    Device(Taking, usize),
    Lab,
}

impl Meaning {
    /// How many channels hold a colour.
    fn channels(&self) -> usize {
        match self {
            Meaning::Grey => 1,
            Meaning::Rgb | Meaning::Lab => 3,
            Meaning::Device(_, n) => *n,
        }
    }

    /// A picture, channel by channel, as red, green, blue and alpha.
    fn plain(
        &self,
        mut planes: [Vec<u8>; 4],
        alpha: Vec<u8>,
        size: usize,
        kind: Kind,
        space: &ColorSpace,
    ) -> Result<([Vec<u8>; 4], Kind), String> {
        let straight = match self {
            Meaning::Rgb | Meaning::Grey => {
                planes[3] = alpha;
                return Ok((planes, kind));
            }
            Meaning::Device(taking, n) => {
                // Of inks it is said how much paper they leave.
                let flip = if *n == 4 { 65535 } else { 0 };
                let sent: Vec<u16> = (0..size).flat_map(|i| planes[..*n].iter().map(move |p| wide(p, i, kind.bytes) ^ flip)).collect();
                taking.take(&sent)?
            }
            Meaning::Lab => {
                let of = |i: usize| {
                    let [l, a, b] = [0, 1, 2].map(|n| wide(&planes[n], i, kind.bytes) as f32);
                    // The middle is 128 of 255, or half of all there is.
                    let side = |v: f32| if kind.bytes == 1 { v / 257.0 - 128.0 } else { v / 256.0 - 128.0 };
                    [l / 655.35, side(a), side(b)]
                };
                device::take_lab((0..size).map(of), space)?
            }
        };
        let plane = |n: usize| straight.iter().skip(n).step_by(4).flat_map(|v| v.to_be_bytes()).collect();
        let alpha = if kind.bytes == 1 { alpha.iter().flat_map(|v| [*v, *v]).collect() } else { alpha };
        Ok(([plane(0), plane(1), plane(2), alpha], Kind { bytes: 2, grey: false, ..kind }))
    }
}

struct Mask {
    rect: IRect,
    /// What the mask is outside its box.
    outside: u8,
    off: bool,
    inverted: bool,
}

/// A layer as the file describes it, its pictures still packed.
struct Record<'a> {
    rect: IRect,
    channels: Vec<(i16, usize)>,
    blend: [u8; 4],
    opacity: u8,
    clip: bool,
    hidden: bool,
    mask: Option<Mask>,
    name: String,
    /// 1 and 2 for a group, open or folded, 3 for the bottom end of one.
    section: u32,
    text: bool,
    /// The settings of an adjustment, by their names.
    adjusts: Vec<([u8; 4], Bytes<'a>)>,
    /// The settings of a layer that is one colour all over.
    colour: Option<Bytes<'a>>,
    /// Whether a path cuts it to shape.
    /// The lines that make it a shape, what that is filled with, and how it
    /// is outlined.
    path: Option<Bytes<'a>>,
    content: Option<Bytes<'a>>,
    stroke: Option<Bytes<'a>>,
    /// The mask someone painted, where the other has the lines in it too.
    own_mask: Option<Mask>,
    /// What text it is, unless that is as the oldest versions wrote it.
    type_tool: Option<Bytes<'a>>,
    /// How much of the paint shows beside its effects.
    fill: u8,
    looks: Option<Bytes<'a>>,
    /// The place that patterns bound to the layer are measured from.
    from: [f32; 2],
    /// Those are not in the place where groups have theirs.
    old_looks: bool,
    /// What is locked: 1 what is clear, 2 the paint, 4 the place.
    locks: u32,
    label: u16,
}

/// Whether the file says it is Photoshop's.
pub fn is_one(bytes: &[u8]) -> bool {
    bytes.starts_with(b"8BPS")
}

/// One number of a picture as 16 bits.
fn wide(data: &[u8], i: usize, bytes: usize) -> u16 {
    match bytes {
        1 => data.get(i).map_or(0, |v| *v as u16 * 257),
        _ => data.get(i * 2..i * 2 + 2).map_or(0, |v| u16::from_be_bytes([v[0], v[1]])),
    }
}

/// The numbers of one channel, `w` × `h` of them, as bytes.
fn channel(mut b: Bytes, w: usize, h: usize, kind: Kind) -> Result<Vec<u8>, String> {
    let row = w * kind.bytes;
    let size = row * h;
    if size == 0 {
        return Ok(Vec::new());
    }
    match b.u16()? {
        0 => Ok(b.take(size)?.to_vec()),
        1 => {
            let mut counts = Vec::with_capacity(h);
            for _ in 0..h {
                counts.push(if kind.large { b.u32()? as usize } else { b.u16()? as usize });
            }
            let mut out = Vec::new();
            for n in counts {
                unpack_bits(b.take(n)?, row, &mut out)?;
            }
            Ok(out)
        }
        how @ (2 | 3) => {
            let mut out = Vec::new();
            let unpacked = flate2::read::ZlibDecoder::new(b.0).take(size as u64).read_to_end(&mut out);
            unpacked.map_err(|e| format!("a layer cannot be unpacked: {e}"))?;
            if out.len() < size {
                return Err("a layer is cut short".to_owned());
            }
            if how == 3 {
                // Each number is how far it is from the one before.
                for line in out.chunks_exact_mut(row) {
                    for x in 1..w {
                        if kind.bytes == 1 {
                            line[x] = line[x].wrapping_add(line[x - 1]);
                        } else {
                            let at = |x: usize| u16::from_be_bytes([line[x * 2], line[x * 2 + 1]]);
                            let v = at(x).wrapping_add(at(x - 1)).to_be_bytes();
                            (line[x * 2], line[x * 2 + 1]) = (v[0], v[1]);
                        }
                    }
                }
            }
            Ok(out)
        }
        other => Err(format!("a layer is packed in a way that is not known ({other})")),
    }
}

fn record<'a>(b: &mut Bytes<'a>, large: bool) -> Result<Record<'a>, String> {
    let rect = b.rect()?;
    let mut channels = Vec::new();
    for _ in 0..b.u16()? {
        channels.push((b.u16()? as i16, b.length(large)?));
    }
    if b.take(4)? != b"8BIM" {
        return Err("a layer is not where it should be".to_owned());
    }
    let blend = b.take(4)?.try_into().unwrap();
    let (opacity, clip, flags) = (b.u8()?, b.u8()? != 0, b.u8()?);
    b.u8()?;
    let mut extra = b.part(false)?;
    let (mut mask, mut own_mask) = (None, None);
    let mut about = extra.part(false)?;
    if about.0.len() >= 18 {
        let rect = about.rect()?;
        let (outside, flags) = (about.u8()?, about.u8()?);
        mask = Some(Mask { rect, outside, off: flags & 2 != 0, inverted: flags & 4 != 0 });
        if channels.iter().any(|c| c.0 == -3) && about.0.len() >= 18 {
            let (flags, outside) = (about.u8()?, about.u8()?);
            own_mask = Some(Mask { rect: about.rect()?, outside, off: flags & 2 != 0, inverted: flags & 4 != 0 });
        }
    }
    extra.part(false)?;
    let n = extra.u8()? as usize;
    let name = String::from_utf8_lossy(extra.take(n)?).into_owned();
    extra.take((4 - (n + 1) % 4) % 4)?;
    let mut out = Record {
        rect,
        channels,
        blend,
        opacity,
        clip,
        hidden: flags & 2 != 0,
        mask,
        name,
        section: 0,
        text: false,
        adjusts: Vec::new(),
        colour: None,
        path: None,
        content: None,
        stroke: None,
        own_mask,
        type_tool: None,
        fill: 255,
        looks: None,
        from: [0.0; 2],
        old_looks: false,
        locks: 0,
        label: 0,
    };
    while extra.0.len() >= 12 {
        let sign = extra.take(4)?;
        if sign != b"8BIM" && sign != b"8B64" {
            break;
        }
        let what: [u8; 4] = extra.take(4)?.try_into().unwrap();
        let long = large && LONG.contains(&&what);
        let mut data = extra.part(long)?;
        match &what {
            b"luni" => {
                let n = data.u32()? as usize;
                let units: Vec<u16> = data.take(n * 2)?.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
                out.name = String::from_utf16_lossy(&units).trim_end_matches('\0').to_owned();
            }
            b"lsct" | b"lsdk" => {
                out.section = data.u32()?;
                if data.0.len() >= 8 {
                    data.take(4)?;
                    out.blend = data.take(4)?.try_into().unwrap();
                }
            }
            b"TySh" | b"tySh" => {
                out.text = true;
                out.type_tool = (&what == b"TySh").then_some(data);
            }
            b"SoCo" | b"GdFl" | b"PtFl" => {
                out.colour = (&what == b"SoCo").then_some(data);
                out.content = Some(data);
            }
            // The same, where there is an outline too.
            b"vscg" => {
                out.colour = (data.take(4)? == b"SoCo").then_some(data);
                out.content = Some(data);
            }
            b"lspf" => out.locks = data.u32()?,
            b"lclr" => out.label = data.u16()?,
            b"vstk" => out.stroke = Some(data),
            b"vmsk" | b"vsms" => out.path = Some(data),
            b"iOpa" => out.fill = data.u8()?,
            b"fxrp" => {
                let mut place = || data.take(8).map(|b| f64::from_be_bytes(b.try_into().unwrap()) as f32);
                out.from = [place()?, place()?];
            }
            // The second is there when there are several of a kind, and the
            // third on groups.
            b"lfx2" | b"lmfx" | b"lfxs" => {
                out.old_looks = &what != b"lfxs";
                out.looks = Some(data);
            }
            b"lrFX" if out.looks.is_none() => out.looks = Some(Bytes(&[])),
            name if psd_adjust::NAMES.contains(&name) => out.adjusts.push((what, data)),
            _ => {}
        }
    }
    Ok(out)
}

/// Turns the numbers of a picture, channel by channel, into paint.
fn paint(w: i32, h: i32, rect: IRect, planes: &[Vec<u8>; 4], kind: Kind) -> TileLayer {
    let mut out = TileLayer::new(w, h);
    let wide_row = rect.width() as usize;
    out.for_each_tile_mut(rect, |t, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let i = (y - rect.y0) as usize * wide_row + (x - rect.x0) as usize;
                let get = |p: &Vec<u8>| wide(p, i, kind.bytes);
                let a = if planes[3].is_empty() { 65535 } else { get(&planes[3]) as u32 };
                let on = |v: u16| ((v as u32 * a + 32767) / 65535) as u16;
                let (r, g, b) = if kind.grey {
                    let v = get(&planes[0]);
                    (v, v, v)
                } else {
                    (get(&planes[0]), get(&planes[1]), get(&planes[2]))
                };
                t[crate::tiles::tile_index(x, y)] = [on(r), on(g), on(b), a as u16];
            }
        }
    });
    out.compact(rect);
    out
}

/// A box a picture is in has to be one, and no larger than the format has
/// room for.
fn sane(rect: IRect) -> Result<IRect, String> {
    if rect.is_empty() {
        return Ok(IRect::EMPTY);
    }
    let (w, h) = (rect.x1 as i64 - rect.x0 as i64, rect.y1 as i64 - rect.y0 as i64);
    if w > 300_000 || h > 300_000 { Err("the size of a layer makes no sense".to_owned()) } else { Ok(rect) }
}

/// Read a file. With the image comes what there is to say about what could
/// not be taken over. `space` makes a colour space of a profile.
pub fn read(
    bytes: &[u8],
    name: &str,
    id: DocId,
    space: impl Fn(&[u8]) -> Option<ColorSpace>,
) -> Result<(Document, Option<String>), String> {
    let mut b = Bytes(bytes);
    if b.take(4)? != b"8BPS" {
        return Err("it is not a Photoshop file".to_owned());
    }
    let large = match b.u16()? {
        1 => false,
        2 => true,
        other => return Err(format!("it is of version {other}, which is not known")),
    };
    b.take(6)?;
    let channels = b.u16()? as usize;
    let (h, w) = (b.i32()?, b.i32()?);
    let (depth, colours) = (b.u16()?, b.u16()?);
    if !(1..=65536).contains(&w) || !(1..=65536).contains(&h) {
        return Err(format!("it is {w} × {h} pixels, which cannot be"));
    }
    let grey = match colours {
        1 | 8 => true,
        2 | 3 | 4 | 9 => false,
        other => return Err(format!("its colours are kept in a way that is not known (mode {other})")),
    };
    if depth != 8 && depth != 16 {
        return Err(format!("it has {depth} bits per channel. Only 8 and 16 can be read"));
    }
    let kind = Kind { large, bytes: depth as usize / 8, grey };
    let table = b.part(false)?;
    let mut doc = Document::empty(id, name, w, h);
    doc.state.deep = depth == 16;
    let (mut profile, mut light) = (None, None);
    let (mut names, mut wide_names) = (Vec::new(), Vec::new());
    let mut resources = b.part(false)?;
    while resources.0.len() >= 12 {
        resources.take(4)?;
        let what = resources.u16()?;
        let n = resources.u8()? as usize;
        resources.take(n + (n + 1) % 2)?;
        let data = resources.part(false)?;
        resources.take((data.0.len() % 2).min(resources.0.len()))?;
        match what {
            1039 => profile = Some(data.0),
            1005 => {
                let ppi = Bytes(data.0).i32().map_or(0.0, |v| v as f32 / 65536.0);
                doc.state.ppi = (10.0..=*crate::paper::RANGE.end()).contains(&ppi).then_some(ppi);
            }
            1037 => light = Bytes(data.0).i32().ok(),
            1006 => names = pascal(data),
            1045 => wide_names = units(data),
            1032 => doc.state.rulers = guides(data, w, h).unwrap_or_default(),
            _ => {}
        }
    }
    let mut lost = Lost::default();
    let mut about = None;
    let meaning = match colours {
        1 | 8 => {
            let device = profile.and_then(|icc| Device::read(icc).ok()).filter(|d| d.channels() == 1);
            device.and_then(|d| Some(Meaning::Device(Taking::new(&d, &doc.state.space).ok()?, 1))).unwrap_or(Meaning::Grey)
        }
        4 => {
            // Most of what can be printed is in this one.
            doc.state.space = ColorSpace::standard(Standard::AdobeRgb);
            let own = profile.and_then(|icc| Device::read(icc).ok()).filter(Device::inks);
            about = Some(device::taken(own.as_ref(), &doc.state.space));
            let device = own.map_or_else(|| Which::Press(Press::default()).device(), Ok)?;
            Meaning::Device(Taking::new(&device, &doc.state.space)?, 4)
        }
        9 => {
            doc.state.space = ColorSpace::standard(Standard::AdobeRgb);
            about = Some(format!("Its Lab colours became {}.", doc.state.space.name()));
            Meaning::Lab
        }
        _ => {
            doc.state.space = profile.and_then(space).unwrap_or_default();
            Meaning::Rgb
        }
    };

    let mut all = b.part(large)?;
    let mut layers = if all.0.is_empty() { Bytes(&[]) } else { all.part(large)? };
    let patterns = patterns_in(all, large);
    if layers.0.len() < 2 && all.0.len() >= 4 {
        // Files of 16 bits have their layers further on, under a name.
        all.part(false)?;
        while all.0.len() >= 12 {
            let sign = all.take(4)?;
            if sign != b"8BIM" && sign != b"8B64" {
                break;
            }
            let what = all.take(4)?;
            let data = all.part(large && matches!(what, b"Lr16" | b"Lr32" | b"Mt16" | b"Mt32" | b"Mtrn" | b"LMsk" | b"Layr"))?;
            if what == b"Lr16" || what == b"Layr" {
                layers = data;
                break;
            }
            all.take(((4 - data.0.len() % 4) % 4).min(all.0.len()))?;
        }
    }
    let end = b;
    let see_through = layers.0.len() >= 2 && layers.0[0] & 0x80 != 0;
    // Indexed images have no layers, though some programs write one.
    if layers.0.len() >= 2
        && colours != 2
        && let Err(e) = take_layers(layers, &mut doc, kind, &meaning, light.unwrap_or(30) as f32, &patterns, &mut lost)
    {
        // The picture at the end is there still.
        log::warn!("cannot read the layers of {name}: {e}");
        doc.state.layers.clear();
        lost = Lost { what: vec!["its layers make no sense, and this is the flattened picture"], fonts: Vec::new() };
    }
    if doc.state.layers.iter().all(|l| !l.has_paint()) {
        doc.state.layers.clear();
        let pixels = flat(b, doc.bounds(), channels, kind, &meaning, &doc.state.space, (colours == 2).then_some(table.0))?;
        doc.push_layer("Layer 1", pixels);
        lost.what.retain(|l| !l.contains("adjustments"));
    }
    // Beside the colours are selections that were put by; if the picture has
    // clear parts, what is clear comes first.
    let own = if colours == 2 { 1 } else { meaning.channels() } + see_through as usize;
    if channels > own {
        let names = if wide_names.is_empty() { names } else { wide_names };
        doc.state.kept = kept(end, w, h, own..channels, kind, &names).unwrap_or_default();
    }
    doc.state.active = doc.state.layers.iter().rposition(|l| l.has_paint()).unwrap_or(0);
    doc.state.tidy();
    let Lost { mut what, mut fonts } = lost;
    what.sort_unstable();
    what.dedup();
    let note = (!what.is_empty()).then(|| format!("Not all could be taken over: {}.", what.join("; ")));
    fonts.sort_unstable();
    fonts.dedup();
    let missing = (!fonts.is_empty())
        .then(|| format!("These fonts are not on this computer: {}. Text in them keeps its look until it is changed.", fonts.join(", ")));
    let notes: Vec<String> = about.into_iter().chain(note).chain(missing).collect();
    Ok((doc, (!notes.is_empty()).then(|| notes.join(" "))))
}

/// Pictures that repeat, one after another.
pub fn take_patterns(data: &mut Bytes, out: &mut Patterns) -> Result<(), String> {
    while let Ok(size) = data.u32() {
        let size = (size as usize).next_multiple_of(4).min(data.0.len());
        let (id, _, picture) = match abr::pattern(&mut Bytes(data.take(size)?)) {
            Ok(one) => one,
            Err(e) => {
                log::warn!("a pattern cannot be read: {e}");
                continue;
            }
        };
        if let Ok(swatch) = Swatch::of(&picture) {
            out.insert(id, Arc::new(swatch));
        }
    }
    Ok(())
}

/// The pictures that repeat in what comes after the layers.
fn patterns_in(mut all: Bytes, large: bool) -> Patterns {
    let mut out = Patterns::new();
    let mut take = || -> Result<(), String> {
        // Some programs end a file's layers with nothing at all after them.
        if all.0.len() < 4 {
            return Ok(());
        }
        all.part(false)?;
        while all.0.len() >= 12 {
            if !matches!(all.take(4)?, b"8BIM" | b"8B64") {
                break;
            }
            let what: [u8; 4] = all.take(4)?.try_into().unwrap();
            let mut data = all.part(large && LONG.contains(&&what))?;
            all.take(((4 - data.0.len() % 4) % 4).min(all.0.len()))?;
            if !matches!(&what, b"Patt" | b"Pat2" | b"Pat3") {
                continue;
            }
            take_patterns(&mut data, &mut out)?;
        }
        Ok(())
    };
    if let Err(e) = take() {
        log::warn!("the patterns end too soon: {e}");
    }
    out
}

/// What could not be taken over.
#[derive(Default)]
struct Lost {
    what: Vec<&'static str>,
    /// Fonts that are not there.
    fonts: Vec<String>,
}

/// Make layers of those in the file.
/// The `light` is where it comes from for all effects that share one.
fn take_layers(
    mut layers: Bytes,
    doc: &mut Document,
    kind: Kind,
    meaning: &Meaning,
    light: f32,
    patterns: &Patterns,
    lost: &mut Lost,
) -> Result<(), String> {
    let (w, h) = (doc.width(), doc.height());
    let count = (layers.u16()? as i16).unsigned_abs();
    let mut records = Vec::new();
    for _ in 0..count {
        records.push(record(&mut layers, kind.large)?);
    }
    let (mut level, mut places) = (0u8, Vec::new());
    for r in &records {
        let mut planes: [Vec<u8>; 4] = Default::default();
        let mut alpha = Vec::new();
        let (mut mask_plane, mut own_plane) = (None, None);
        let rect = sane(r.rect)?;
        for &(which, length) in &r.channels {
            let data = Bytes(layers.take(length)?);
            let size = |r: IRect| (r.width().max(0) as usize, r.height().max(0) as usize);
            match which {
                -1 if !rect.is_empty() => alpha = channel(data, size(rect).0, size(rect).1, kind)?,
                0.. if !rect.is_empty() && (which as usize) < meaning.channels() => {
                    planes[which as usize] = channel(data, size(rect).0, size(rect).1, kind)?;
                }
                -2 | -3 => {
                    let (mask, plane) = if which == -2 { (&r.mask, &mut mask_plane) } else { (&r.own_mask, &mut own_plane) };
                    if let Some(m) = mask {
                        let rect = sane(m.rect)?;
                        let (cw, ch) = size(rect);
                        *plane = Some((rect, channel(data, cw, ch, kind)?));
                    }
                }
                _ => {}
            }
        }
        if r.section == 3 {
            level += 1;
            continue;
        }
        let group = matches!(r.section, 1 | 2);
        if group {
            level = level.saturating_sub(1);
        }
        let mut adjust = None;
        if !r.adjusts.is_empty() && !group {
            // The last settings that are understood: an old kind of them may
            // stand beside the new.
            let inks = !matches!(meaning, Meaning::Rgb | Meaning::Grey) && meaning.channels() > 1;
            let understood = |(name, data): &([u8; 4], Bytes)| {
                // What is done to one channel after the other makes no sense
                // with others.
                let by_channel = inks && [b"levl", b"curv", b"mixr"].contains(&name);
                if by_channel { None } else { psd_adjust::read(name, *data, &doc.state.space).ok().flatten() }
            };
            let Some(found) = r.adjusts.iter().rev().find_map(understood) else {
                lost.what.push("adjustments of a kind there is not here were left out");
                continue;
            };
            if found.near || inks {
                lost.what.push("some adjustments only come near what they were");
            }
            adjust = Some(found.effect);
        }
        // One colour all over: where, its mask says.
        let empty = rect.is_empty() || !alpha.is_empty() && alpha.iter().all(|a| *a == 0);
        let shape = r.path.zip(r.content).filter(|_| !group).map(|(path, fill)| {
            let parts = psd_shapes::Parts { path, fill, stroke: r.stroke };
            psd_shapes::read(parts, vec2(w as f32, h as f32), &doc.state.space).unwrap_or_else(|e| {
                log::warn!("the shape of “{}” cannot be read: {e}", r.name);
                None
            })
        });
        let strange = shape.as_ref().is_some_and(Option::is_none);
        let shape = shape.flatten();
        if strange || r.content.is_some() && r.colour.is_none() && shape.is_none() {
            lost.what.push("some shapes are paint now");
        }
        if shape.as_ref().is_some_and(|s| s.near) {
            lost.what.push("some shapes only come near what they were");
        }
        let fill = r.colour.filter(|_| empty && !group && shape.is_none() && (r.path.is_none() || mask_plane.is_some()));
        let fill = fill.and_then(|mut b| psd_adjust::colour(Object::read(&mut b).ok()?.object("Clr")?, &doc.state.space));
        let pixels = if let Some(shape) = shape.as_ref().filter(|s| empty || s.outline.is_some() || s.unpainted) {
            // The file need not have a picture of it.
            shape.vector.render(w, h, &doc.state.space)
        } else if let Some(colour) = fill {
            let mut all = TileLayer::new(w, h);
            all.fill(colour.to_px());
            all
        } else if group || rect.is_empty() {
            TileLayer::new(w, h)
        } else {
            let size = rect.width() as usize * rect.height() as usize;
            let (planes, kind) = meaning.plain(planes, alpha, size, kind, &doc.state.space)?;
            paint(w, h, rect, &planes, kind)
        };
        if !rect.is_empty() && rect.intersect(doc.bounds()) != rect && !group {
            lost.what.push("what lay outside the canvas was cut off");
        }
        let text = r.type_tool.map(|data| psd_text::read(data, &doc.state.space)).transpose();
        let text = text.unwrap_or_else(|e| {
            log::warn!("the text of “{}” cannot be read: {e}", r.name);
            None
        });
        let text = text.flatten().map(|text| {
            if text.near {
                lost.what.push("some text is set a little differently once it is changed");
            }
            lost.fonts.extend(text.missing);
            text.vector
        });
        if r.text && text.is_none() {
            lost.what.push("bent text, and text along paths, is paint now");
        }
        let blend = mode(&r.blend);
        if !matches!(meaning, Meaning::Rgb | Meaning::Grey) && meaning.channels() > 1 && blend.is_some_and(|b| b != BlendMode::Normal) {
            lost.what.push("layers that are blended mix light now, and look a little different");
        }
        if blend.is_none() && r.blend != *b"pass" {
            lost.what.push("a layer is blended in a way there is not here, and is normal now");
        }
        let mut style = match r.looks {
            Some(data) if adjust.is_none() => {
                psd_looks::read(data, light, patterns, &doc.state.space, &mut lost.what).unwrap_or_else(|e| {
                    log::warn!("the effects of “{}” cannot be read: {e}", r.name);
                    lost.what.push("layer effects that cannot be read were left out");
                    Style::default()
                })
            }
            _ => Style::default(),
        };
        if adjust.is_none() {
            style.fill = r.fill as f32 / 255.0;
        }
        if group && r.old_looks {
            // From when groups had none: they were kept, and not to be seen.
            style.on = false;
        }
        if let Some(shape) = &shape {
            if !style.on && (shape.outline.is_some() || shape.unpainted) {
                style.looks.iter_mut().for_each(|l| l.on = false);
                style.on = true;
            }
            style.looks.extend(shape.outline.clone());
            if shape.unpainted {
                style.fill = 0.0;
            }
        }
        let layer = doc.push_layer(r.name.clone(), pixels);
        layer.style = (!style.is_nothing()).then(|| Arc::new(style));
        // It keeps the picture that is in the file until it is changed.
        layer.vector = text.or(shape.map(|s| s.vector)).map(Arc::new);
        layer.visible = !r.hidden;
        // Backgrounds have the first and the last, and are painted on.
        layer.locked = r.locks & 2 != 0;
        layer.alpha_lock = r.locks & 1 != 0 && r.locks & 6 != 4;
        layer.label = Some(r.label as u8).filter(|l| *l as usize <= crate::layers::LABELS.len()).unwrap_or(0);
        layer.opacity = r.opacity as f32 / 255.0;
        if adjust.is_some() {
            layer.opacity *= r.fill as f32 / 255.0;
        }
        layer.blend = blend.unwrap_or_default();
        layer.clip = r.clip;
        layer.adjust = adjust;
        layer.depth = level.min(MAX_DEPTH);
        layer.group = group.then_some(Group { isolate: r.blend != *b"pass", folded: r.section == 2 });
        // The lines of a shape are in the one mask, and not in the other.
        let (mask, plane) = if layer.vector.is_some() && r.path.is_some() { (&r.own_mask, own_plane) } else { (&r.mask, mask_plane) };
        if let (Some(m), Some((rect, plane))) = (mask, plane) {
            let shade = |v: u16| {
                let v = if m.inverted { 65535 - v } else { v };
                [v, v, v, 65535]
            };
            let mut pixels = TileLayer::new(w, h);
            let outside = shade(m.outside as u16 * 257);
            // White is the same as nothing there.
            if outside[0] != 65535 {
                pixels.fill(outside);
            }
            pixels.for_each_tile_mut(rect, |t, r| {
                for y in r.y0..r.y1 {
                    for x in r.x0..r.x1 {
                        let i = (y - rect.y0) as usize * rect.width() as usize + (x - rect.x0) as usize;
                        t[crate::tiles::tile_index(x, y)] = shade(wide(&plane, i, kind.bytes));
                    }
                }
            });
            layer.mask = Some(LayerMask { pixels, on: !m.off });
        }
        places.push((doc.state.layers.len() - 1, r.from));
    }
    // Here such a pattern goes by the corner of what is on the layer.
    for (i, from) in places {
        let st = &mut doc.state;
        if !st.layers[i].style.as_ref().is_some_and(|s| s.looks.iter().any(|l| l.weave.as_ref().is_some_and(|w| w.fitted))) {
            continue;
        }
        let corner = looks::box_of(st, None, i);
        let style = Arc::make_mut(st.layers[i].style.as_mut().unwrap());
        for w in style.looks.iter_mut().filter_map(|l| l.weave.as_mut()).filter(|w| w.fitted) {
            w.at = [w.at[0] + from[0] - corner.x0 as f32, w.at[1] + from[1] - corner.y0 as f32];
            *w = w.clone().checked();
        }
    }
    Ok(())
}

/// Names one after another, each with its length before it.
fn pascal(mut data: Bytes) -> Vec<String> {
    let mut out = Vec::new();
    while let Ok(n) = data.u8()
        && let Ok(text) = data.take(n as usize)
    {
        out.push(String::from_utf8_lossy(text).into_owned());
    }
    out
}

/// The same with all letters there are.
fn units(mut data: Bytes) -> Vec<String> {
    let mut out = Vec::new();
    while let Ok(n) = data.u32()
        && let Some(n) = (n as usize).checked_mul(2)
        && let Ok(text) = data.take(n)
    {
        let units: Vec<u16> = text.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
        out.push(String::from_utf16_lossy(&units).trim_end_matches('\0').to_owned());
    }
    out
}

/// The selections that are put by in some channels of the picture at the end.
fn kept(mut b: Bytes, w: i32, h: i32, which: std::ops::Range<usize>, kind: Kind, names: &[String]) -> Result<Vec<Kept>, String> {
    let data = channel(b, w as usize, h as usize * which.end, kind)?;
    b.take(2)?;
    let size = w as usize * h as usize;
    let count = which.len();
    let mut out = Vec::new();
    for (n, plane) in which.enumerate().take(crate::kept::MOST) {
        let at = |x: i32, y: i32| {
            let i = plane * size + (y * w + x) as usize;
            data.get(i * kind.bytes).copied().unwrap_or(0)
        };
        let area = Selection::from_fn(w, h, IRect::from_size(w, h), at);
        if !area.is_empty() {
            // The names may count what is clear as well: the last ones fit.
            let name = (names.len() + n).checked_sub(count).and_then(|i| names.get(i)).filter(|n| !n.is_empty());
            let name = name.cloned().unwrap_or_else(|| format!("Alpha {}", n + 1));
            out.push(Kept { name, area: Arc::new(area) });
        }
    }
    Ok(out)
}

/// The picture at the end of the file, for one without layers.
fn flat(
    mut b: Bytes,
    rect: IRect,
    channels: usize,
    kind: Kind,
    meaning: &Meaning,
    space: &ColorSpace,
    table: Option<&[u8]>,
) -> Result<TileLayer, String> {
    let (w, h) = (rect.width(), rect.height());
    // The channels are packed as if they were one tall picture.
    let data = channel(b, w as usize, h as usize * channels, kind)?;
    b.take(2)?;
    let pixels = w as usize * h as usize;
    let size = pixels * kind.bytes;
    let plane = |n: usize| data.get(n * size..(n + 1) * size).map(<[u8]>::to_vec).unwrap_or_default();
    let own = if table.is_some() { 1 } else { meaning.channels() };
    if channels < own {
        return Err("it has too few channels".to_owned());
    }
    if let Some(table) = table.filter(|t| t.len() >= 768) {
        let places = plane(0);
        let of = |n: usize| places.iter().map(|p| table[n * 256 + *p as usize]).collect();
        return Ok(paint(w, h, rect, &[of(0), of(1), of(2), Vec::new()], kind));
    }
    let planes = [0, 1, 2, 3].map(|n| if n < own { plane(n) } else { Vec::new() });
    let (planes, kind) = meaning.plain(planes, Vec::new(), pixels, kind, space)?;
    Ok(paint(w, h, rect, &planes, kind))
}

// ------------------------------------------------------------------ write

/// Pack a row: runs of one value, and stretches with none.
fn pack_bits(row: &[u8], out: &mut Vec<u8>) {
    let mut i = 0;
    while i < row.len() {
        let run = row[i..].iter().take(128).take_while(|v| **v == row[i]).count();
        if run >= 2 {
            out.extend([(1 - run as i32) as i8 as u8, row[i]]);
            i += run;
            continue;
        }
        // On until three alike begin: two alike cost no more this way.
        let mut n = 1;
        while i + n < row.len() && n < 128 && !(i + n + 2 < row.len() && row[i + n] == row[i + n + 1] && row[i + n] == row[i + n + 2]) {
            n += 1;
        }
        out.push(n as u8 - 1);
        out.extend(&row[i..i + n]);
        i += n;
    }
}

/// Channels one after the other, packed row by row.
fn packed(planes: &[Vec<u8>], row: usize) -> Vec<u8> {
    let (mut counts, mut data) = (Vec::new(), Vec::new());
    for line in planes.iter().flat_map(|p| p.chunks(row.max(1))) {
        let before = data.len();
        pack_bits(line, &mut data);
        counts.extend(((data.len() - before) as u16).to_be_bytes());
    }
    [&[0, 1][..], &counts, &data].concat()
}

/// The numbers of a picture, channel by channel: red, green, blue, alpha.
fn planes(pixels: &TileLayer, rect: IRect, deep: bool, look: impl Fn(Px) -> [u16; 4]) -> [Vec<u8>; 4] {
    let mut out: [Vec<u8>; 4] = Default::default();
    for y in rect.y0..rect.y1 {
        for x in rect.x0..rect.x1 {
            for (plane, v) in out.iter_mut().zip(look(pixels.get(x, y))) {
                if deep { plane.extend(v.to_be_bytes()) } else { plane.push(((v as u32 * 255 + 32767) / 65535) as u8) }
            }
        }
    }
    out
}

pub fn straight(p: Px) -> [u16; 4] {
    let a = p[3] as u32;
    if a == 0 {
        return [0; 4];
    }
    let un = |c: u16| ((c as u32 * 65535 + a / 2) / a).min(65535) as u16;
    [un(p[0]), un(p[1]), un(p[2]), p[3]]
}

#[derive(Default)]
struct Writer {
    records: Vec<u8>,
    pictures: Vec<u8>,
    count: i16,
    deep: bool,
    space: ColorSpace,
    size: Vec2,
    /// The corner of what is on the layer to come.
    corner: [i32; 2],
}

/// What a record is besides a layer.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    Layer,
    Group,
    GroupEnd,
}

impl Writer {
    /// What makes a layer a text or a shape, if it is one that can be said.
    fn said(&self, vector: &Vector) -> Vec<psd_shapes::Part> {
        match psd_text::write(vector, &self.space) {
            Some(text) => vec![(b"TySh", text)],
            None => psd_shapes::write(vector, self.size, &self.space).unwrap_or_default(),
        }
    }

    fn row(&mut self, layer: &Layer, part: Part) {
        self.count += 1;
        let bytes = 1 + self.deep as usize;
        let rect = if part == Part::Layer { layer.pixels.content_bounds() } else { IRect::EMPTY };
        let rect = if rect.is_empty() { IRect::new(0, 0, 0, 0) } else { rect };
        let mut channels: Vec<(i16, Vec<u8>)> = Vec::new();
        let [r, g, b, a] = planes(&layer.pixels, rect, self.deep, straight);
        for (id, plane) in [(-1i16, a), (0, r), (1, g), (2, b)] {
            let data = if plane.is_empty() { vec![0, 0] } else { packed(&[plane], rect.width() as usize * bytes) };
            channels.push((id, data));
        }
        let mut about_mask = Vec::new();
        if let Some(mask) = layer.mask.as_ref().filter(|_| part != Part::GroupEnd) {
            let rect = mask.pixels.content_bounds();
            let rect = if rect.is_empty() { IRect::new(0, 0, 0, 0) } else { rect };
            let cover = |p: Px| [(mask_cover(p) * 65535.0 + 0.5) as u16; 4];
            let [plane, ..] = planes(&mask.pixels, rect, self.deep, cover);
            let data = if plane.is_empty() { vec![0, 0] } else { packed(&[plane], rect.width() as usize * bytes) };
            channels.push((-2, data));
            put_rect(&mut about_mask, rect);
            about_mask.extend([255, if mask.on { 0 } else { 2 }, 0, 0]);
        }
        let said = layer.vector.as_ref().map(|v| self.said(v)).unwrap_or_default();
        let out = &mut self.records;
        put_rect(out, rect);
        out.extend((channels.len() as u16).to_be_bytes());
        for (id, data) in &channels {
            out.extend(id.to_be_bytes());
            out.extend((data.len() as u32).to_be_bytes());
            self.pictures.extend(data);
        }
        let through = part == Part::Group && layer.group.is_some_and(|g| !g.isolate) && layer.blend == BlendMode::Normal;
        let name = if part == Part::GroupEnd { "</Layer group>" } else { &layer.name };
        out.extend(b"8BIM");
        out.extend(if part == Part::GroupEnd { b"norm" } else { key(layer.blend) });
        if part == Part::GroupEnd {
            out.extend([255, 0, 0, 0]);
        } else {
            let opacity = (layer.opacity.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            out.extend([opacity, layer.clip as u8, if layer.visible { 0 } else { 2 }, 0]);
        }
        let mut extra = Vec::new();
        extra.extend((about_mask.len() as u32).to_be_bytes());
        extra.extend(&about_mask);
        extra.extend(0u32.to_be_bytes());
        // The short name has room for plain letters only; the other is whole.
        let short: Vec<u8> = name.chars().take(31).map(|c| if c.is_ascii() && !c.is_control() { c as u8 } else { b'_' }).collect();
        extra.push(short.len() as u8);
        extra.extend(&short);
        extra.resize(extra.len().next_multiple_of(4), 0);
        let units: Vec<u16> = name.encode_utf16().collect();
        let mut whole = (units.len() as u32).to_be_bytes().to_vec();
        whole.extend(units.iter().flat_map(|u| u.to_be_bytes()));
        whole.resize(whole.len().next_multiple_of(4), 0);
        block(&mut extra, b"luni", &whole);
        if part != Part::GroupEnd {
            // What is clear, the paint and the place, each with a lock.
            let locks = layer.alpha_lock as u32 | if layer.locked { 6 } else { 0 };
            if locks != 0 {
                block(&mut extra, b"lspf", &locks.to_be_bytes());
            }
            if layer.label != 0 {
                block(&mut extra, b"lclr", &[0, layer.label, 0, 0, 0, 0, 0, 0]);
            }
        }
        if part != Part::Layer {
            let folded = layer.group.is_some_and(|g| g.folded);
            let section: u32 = if part == Part::GroupEnd { 3 } else { 1 + folded as u32 };
            let mut data = section.to_be_bytes().to_vec();
            if part == Part::Group {
                data.extend(b"8BIM");
                data.extend(if through { b"pass" } else { key(layer.blend) });
            }
            block(&mut extra, b"lsct", &data);
        }
        if let Some((name, mut data, _)) = layer.adjust.as_ref().and_then(|e| psd_adjust::write(e, &self.space)) {
            data.resize(data.len().next_multiple_of(4), 0);
            block(&mut extra, name, &data);
        }
        for (name, mut data) in said {
            data.resize(data.len().next_multiple_of(4), 0);
            block(&mut extra, name, &data);
        }
        if let Some(style) = layer.style.as_ref().filter(|_| part != Part::GroupEnd) {
            if let Some((name, mut data)) = psd_looks::write(style, part == Part::Group, &self.space) {
                data.resize(data.len().next_multiple_of(4), 0);
                block(&mut extra, name, &data);
            }
            if style.looks.iter().any(|l| l.weave.as_ref().is_some_and(|w| w.fitted)) {
                let place: Vec<u8> = self.corner.iter().flat_map(|v| f64::from(*v).to_be_bytes()).collect();
                block(&mut extra, b"fxrp", &place);
            }
            block(&mut extra, b"iOpa", &[(style.fill * 255.0 + 0.5) as u8, 0, 0, 0]);
        }
        out.extend((extra.len() as u32).to_be_bytes());
        out.extend(extra);
    }
}

/// The guides of a file.
fn guides(mut b: Bytes, w: i32, h: i32) -> Result<Vec<Ruler>, String> {
    b.take(12)?;
    let count = b.i32()?.clamp(0, rulers::MOST as i32);
    let (w, h) = (w as f32, h as f32);
    let guide = |_| {
        let at = b.i32()? as f32 / 32.0;
        let ends = if b.u8()? == 0 { [vec2(at, 0.0), vec2(at, h)] } else { [vec2(0.0, at), vec2(w, at)] };
        Ok(Ruler::new(RulerKind::Guide, &ends))
    };
    (0..count).map(guide).collect()
}

fn put_rect(out: &mut Vec<u8>, r: IRect) {
    for v in [r.y0, r.x0, r.y1, r.x1] {
        out.extend(v.to_be_bytes());
    }
}

fn block(out: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
    out.extend(b"8BIM");
    out.extend(name);
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(data);
}

/// Photoshop has no grain modes, but what they do is Linear Light with other
/// colours in the layer. What there is to say about it is told.
fn grains_as_light(st: &mut DocState) -> Vec<&'static str> {
    let mut said = Vec::new();
    for layer in &mut st.layers {
        let (by, from) = match layer.blend {
            BlendMode::GrainMerge => (0.5, 0.25),
            BlendMode::GrainExtract => (-0.5, 0.75),
            _ => continue,
        };
        if layer.adjust.is_some() || layer.group.is_some() {
            layer.blend = BlendMode::Normal;
            said.push("groups and adjustments in grain modes are normal there");
            continue;
        }
        (layer.blend, layer.vector, layer.map) = (BlendMode::LinearLight, None, None);
        let all = layer.pixels.bounds();
        layer.pixels.for_each_tile_mut(all, |tile, _| {
            for p in tile.iter_mut().filter(|p| p[3] != 0) {
                let [r, g, b, a] = px_to_f(*p);
                *p = f_to_px([r * by + a * from, g * by + a * from, b * by + a * from, a]);
            }
        });
        said.push("layers in grain modes went as paint in Linear Light, with colours that come to the same");
    }
    said
}

/// The image as a file, and what there is to say about what it has not.
pub fn write(doc: &Document) -> Result<(Vec<u8>, Option<String>), String> {
    let (mut st, had_filters) = doc.state.without_live();
    let grains = grains_as_light(&mut st);
    let st = &st;
    if st.width.max(st.height) > LONGEST {
        return Err(format!("a .psd file holds no more than {LONGEST} pixels each way"));
    }
    let deep = st.deep;
    let mut lost: Vec<&str> = Vec::new();
    if had_filters {
        lost.push("filters on layers went as part of their paint");
    }
    lost.extend(grains);
    let mut w = Writer { deep, space: st.space.clone(), size: vec2(st.width as f32, st.height as f32), ..Writer::default() };
    let mut open = 0;
    for (i, layer) in st.layers.iter().enumerate() {
        if layer.style.is_some() {
            let of = looks::box_of(st, None, i);
            w.corner = [of.x0, of.y0];
        }
        if let Some(effect) = &layer.adjust
            && let Some(what) = match psd_adjust::write(effect, &st.space) {
                None => Some("adjustments that no such file has words for went empty: screentones, and the colours of another picture"),
                Some((.., false)) => Some("gradient maps lost what was see-through in them"),
                _ => None,
            }
        {
            lost.push(what);
        }
        if layer.vector.as_ref().is_some_and(|v| w.said(v).is_empty() && !v.objects.is_empty()) {
            lost.push("layers of more than one shape or text, and those that no such file has words for, went as paint");
        }
        if layer.map.is_some() {
            lost.push("tiles went as paint");
        }
        if layer.style.as_ref().is_some_and(|s| psd_looks::more_than_fit(s)) {
            lost.push("only one pattern, satin, bevel and glow of each kind was kept on a layer");
        }
        // The bottom end of each group comes before what is in it.
        let depth = layer.depth + layer.group.is_some() as u8;
        while open < depth {
            w.row(layer, Part::GroupEnd);
            open += 1;
        }
        if layer.group.is_some() {
            w.row(layer, Part::Group);
            open -= 1;
        } else {
            w.row(layer, Part::Layer);
        }
    }
    let flat = flatten_to_layer(doc.source());
    let bounds = doc.bounds();
    let clear = (0..st.height).any(|y| (0..st.width).any(|x| flat.get(x, y)[3] < 65535));

    let mut out = b"8BPS\0\x01\0\0\0\0\0\0".to_vec();
    out.extend((3 + clear as u16 + st.kept.len() as u16).to_be_bytes());
    out.extend(st.height.to_be_bytes());
    out.extend(st.width.to_be_bytes());
    out.extend([0, if deep { 16 } else { 8 }, 0, 3]);
    out.extend(0u32.to_be_bytes());
    let mut resources = Vec::new();
    if !st.space.is_srgb() {
        let icc = st.space.icc();
        resources.extend(b"8BIM\x04\x0f\0\0");
        resources.extend((icc.len() as u32).to_be_bytes());
        resources.extend(icc);
        resources.resize(resources.len().next_multiple_of(2), 0);
    }
    if let Some(ppi) = st.ppi {
        resources.extend(b"8BIM\x03\xed\0\0\0\0\0\x10");
        resources.extend(across(ppi).repeat(2));
    }
    let guides: Vec<(usize, f32)> = st.rulers.iter().filter_map(Ruler::straight).collect();
    if !guides.is_empty() {
        resources.extend(b"8BIM\x04\x08\0\0");
        resources.extend((16 + 5 * guides.len() as u32).to_be_bytes());
        // First how far apart the lines of a grid are, as they are to begin with.
        for n in [1, 576, 576, guides.len() as u32] {
            resources.extend(n.to_be_bytes());
        }
        for (side, at) in guides {
            resources.extend(((at * 32.0).round() as i32).to_be_bytes());
            resources.push(side as u8);
        }
        resources.resize(resources.len().next_multiple_of(2), 0);
    }
    if !st.kept.is_empty() {
        let names: Vec<&str> = clear.then_some("Transparency").into_iter().chain(st.kept.iter().map(|k| k.name.as_str())).collect();
        let (mut short, mut whole) = (Vec::new(), Vec::new());
        for name in names {
            let plain: Vec<u8> = name.chars().take(255).map(|c| if c.is_ascii() && !c.is_control() { c as u8 } else { b'_' }).collect();
            short.push(plain.len() as u8);
            short.extend(plain);
            let units: Vec<u16> = name.encode_utf16().chain([0]).collect();
            whole.extend((units.len() as u32).to_be_bytes());
            whole.extend(units.iter().flat_map(|u| u.to_be_bytes()));
        }
        for (number, data) in [(1006u16, short), (1045, whole)] {
            resources.extend(b"8BIM");
            resources.extend(number.to_be_bytes());
            resources.extend([0, 0]);
            resources.extend((data.len() as u32).to_be_bytes());
            resources.extend(data);
            resources.resize(resources.len().next_multiple_of(2), 0);
        }
    }
    out.extend((resources.len() as u32).to_be_bytes());
    out.extend(resources);

    // A count below zero says that the picture at the end has a channel
    // for what is clear.
    let mut layers = if clear { -w.count } else { w.count }.to_be_bytes().to_vec();
    layers.append(&mut w.records);
    layers.append(&mut w.pictures);
    layers.resize(layers.len().next_multiple_of(4), 0);
    let mut section = Vec::new();
    if deep {
        section.extend([0; 8]);
        block(&mut section, b"Lr16", &layers);
    } else {
        section.extend((layers.len() as u32).to_be_bytes());
        section.extend(layers);
        section.extend([0; 4]);
    }
    let mut patterns: Vec<&Arc<Swatch>> = Vec::new();
    for weave in st.layers.iter().filter_map(|l| l.style.as_ref()).flat_map(|s| &s.looks).filter_map(|l| l.weave.as_ref()) {
        if !patterns.contains(&&weave.picture) {
            patterns.push(&weave.picture);
        }
    }
    if !patterns.is_empty() {
        let mut data = Vec::new();
        for one in patterns {
            let picture = Picture::read(one.png())?;
            abr::write_pattern(&mut data, &psd_looks::id_of(one), "Pattern", &picture);
        }
        block(&mut section, b"Patt", &data);
    }
    out.extend(u32::try_from(section.len()).map_err(|_| "the image is too large for a .psd file")?.to_be_bytes());
    out.extend(section);

    // The flat picture is on white, with what is clear beside it.
    let on_white = |p: Px| {
        let under = 65535 - p[3];
        [p[0].saturating_add(under), p[1].saturating_add(under), p[2].saturating_add(under), p[3]]
    };
    let [r, g, b, a] = planes(&flat, bounds, deep, on_white);
    let mut all = if clear { vec![r, g, b, a] } else { vec![r, g, b] };
    for kept in &st.kept {
        let each = (0..st.height).flat_map(|y| (0..st.width).map(move |x| (x, y))).map(|(x, y)| kept.area.get(x, y));
        all.push(each.flat_map(|v| std::iter::repeat_n(v, 1 + deep as usize)).collect());
    }
    out.extend(packed(&all, st.width as usize * (1 + deep as usize)));
    lost.sort_unstable();
    lost.dedup();
    Ok((out, (!lost.is_empty()).then(|| lost.join("; "))))
}

/// So many pixels to an inch, and to be shown in inches.
fn across(ppi: f32) -> Vec<u8> {
    [&((f64::from(ppi) * 65536.0).round() as u32).to_be_bytes()[..], &[0, 1, 0, 1]].concat()
}

/// A file of one picture without layers, its channels (`sent`, pixel by
/// pixel) being what `device` is to be sent.
pub fn write_sent(w: u32, h: u32, sent: &[u16], device: &Device, deep: bool, ppi: u32) -> Result<Vec<u8>, String> {
    if w.max(h) > LONGEST as u32 {
        return Err(format!("a .psd file holds no more than {LONGEST} pixels each way"));
    }
    let n = device.channels();
    let (mode, flip) = match n {
        1 => (1, 0),
        3 => (3, 0),
        _ => (4, 65535),
    };
    let mut out = b"8BPS\0\x01\0\0\0\0\0\0".to_vec();
    out.extend((n as u16).to_be_bytes());
    out.extend(h.to_be_bytes());
    out.extend(w.to_be_bytes());
    out.extend([0, if deep { 16 } else { 8 }, 0, mode]);
    out.extend(0u32.to_be_bytes());
    let mut resources = Vec::new();
    let across = across(ppi as f32);
    for (number, data) in [(1005u16, [&across[..], &across].concat()), (1039, device.icc().to_vec())] {
        resources.extend(b"8BIM");
        resources.extend(number.to_be_bytes());
        resources.extend([0, 0]);
        resources.extend((data.len() as u32).to_be_bytes());
        resources.extend(data);
        resources.resize(resources.len().next_multiple_of(2), 0);
    }
    out.extend((resources.len() as u32).to_be_bytes());
    out.extend(resources);
    out.extend(0u32.to_be_bytes());
    let plane = |c: usize| -> Vec<u8> {
        let numbers = sent.iter().skip(c).step_by(n).map(|v| v ^ flip);
        if deep {
            numbers.flat_map(u16::to_be_bytes).collect()
        } else {
            numbers.map(|v| ((v as u32 * 255 + 32767) / 65535) as u8).collect()
        }
    };
    let planes: Vec<Vec<u8>> = (0..n).map(plane).collect();
    out.extend(packed(&planes, w as usize * (1 + deep as usize)));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;
    use crate::filters::Effect;
    use crate::gradient::{Mix, Stop, Stops};
    use crate::tiles::px_to_rgba8;
    use crate::tones::GradientMap;

    fn px(hex: &str) -> Px {
        Rgba::parse_hex(hex).unwrap().to_px()
    }

    fn again(d: &Document) -> (Document, Option<String>) {
        let (bytes, _) = write(d).unwrap();
        read(&bytes, "back", 2, |icc| ColorSpace::from_icc(icc).ok()).unwrap()
    }

    fn same(a: &Document, b: &Document) {
        assert_eq!((a.width(), a.height(), a.state.layers.len()), (b.width(), b.height(), b.state.layers.len()));
        for (x, y) in a.state.layers.iter().zip(&b.state.layers) {
            assert_eq!((&x.name, x.depth, x.clip, x.visible, x.blend, x.group), (&y.name, y.depth, y.clip, y.visible, y.blend, y.group));
            assert!((x.opacity - y.opacity).abs() < 0.003);
            let bounds = a.bounds();
            let mut places = (bounds.y0..bounds.y1).flat_map(|py| (bounds.x0..bounds.x1).map(move |px| (px, py)));
            assert!(places.all(|(px, py)| x.pixels.get(px, py) == y.pixels.get(px, py)), "{}", x.name);
            assert_eq!(x.mask.as_ref().map(|m| m.on), y.mask.as_ref().map(|m| m.on));
        }
        let (fa, fb) = (flatten_to_layer(a.source()), flatten_to_layer(b.source()));
        for (x, y) in (0..a.height()).flat_map(|y| (0..a.width()).map(move |x| (x, y))) {
            let (p, q) = (px_to_rgba8(fa.get(x, y)), px_to_rgba8(fb.get(x, y)));
            assert!(p.iter().zip(q).all(|(p, q)| p.abs_diff(q) <= 1), "{x}, {y}: {p:?} {q:?}");
        }
    }

    #[test]
    fn grain_modes_look_the_same_as_linear_light() {
        for mode in [BlendMode::GrainMerge, BlendMode::GrainExtract, BlendMode::Dissolve] {
            let mut d = Document::new(1, "t", 64, 64, None);
            for (x, y) in (0..64).flat_map(|y| (0..64).map(move |x| (x, y))) {
                let (u, v) = (x as f32 / 63.0, y as f32 / 63.0);
                d.target_mut().put(x, y, Rgba { r: u, g: v, b: 0.5, a: 1.0 }.to_px());
            }
            d.add_layer();
            for (x, y) in (0..60).flat_map(|y| (0..64).map(move |x| (x, y))) {
                let (u, v) = (x as f32 / 63.0, y as f32 / 63.0);
                d.target_mut().put(x, y, Rgba { r: v, g: 1.0 - u, b: u * v, a: 0.25 + 0.7 * v }.to_px());
            }
            (d.active_layer_mut().blend, d.active_layer_mut().opacity) = (mode, 0.8);
            let (back, _) = again(&d);
            let note = write(&d).unwrap().1;
            let grain = mode != BlendMode::Dissolve;
            assert_eq!((back.active_layer().blend == BlendMode::LinearLight, note.is_some()), (grain, grain));
            let (fa, fb) = (flatten_to_layer(d.source()), flatten_to_layer(back.source()));
            // Halved, and then as few as 8 bits have room for. What dissolves
            // may fall the other way by so little.
            let far = |x: i32, y: i32| {
                let (p, q) = (px_to_rgba8(fa.get(x, y)), px_to_rgba8(fb.get(x, y)));
                p.iter().zip(q).any(|(p, q)| p.abs_diff(q) > 2)
            };
            let count = (0..64 * 64).filter(|i| far(i % 64, i / 64)).count();
            assert!(count <= if grain { 0 } else { 40 }, "{mode:?}: {count}");
        }
    }

    fn sample() -> Document {
        let mut d = Document::new(1, "t", 90, 70, Some(Rgba::WHITE));
        d.target_mut().fill_rect(IRect::new(3, 4, 70, 60), px("#ff8000"));
        d.add_layer();
        d.target_mut().fill_rect(IRect::new(10, 10, 80, 30), px("#0040ff"));
        d.active_layer_mut().name = "Größe — 絵".to_owned();
        d.active_layer_mut().blend = BlendMode::Multiply;
        d.active_layer_mut().opacity = 0.6;
        d.set_selection(Some(crate::selection::Selection::from_rect(90, 70, IRect::new(20, 0, 60, 70))), "s");
        d.add_mask();
        d.deselect();
        d.group_layer();
        d.add_layer();
        d.target_mut().fill_rect(IRect::new(0, 0, 90, 20), px("#20c020"));
        d.toggle_clip();
        d.add_layer();
        d.group_layer();
        d.active_layer_mut().visible = false;
        d.active_layer_mut().group = Some(Group { isolate: true, folded: true });
        d
    }

    #[test]
    fn effects_come_back_on_layers_and_groups() {
        use crate::looks::{Look, LookKind, Style};
        let mut d = Document::new(1, "t", 120, 90, Some(Rgba::WHITE));
        let red = Rgba::from_u8(220, 30, 30).to_px();
        d.active_layer_mut().pixels.fill_rect(IRect::new(20, 20, 60, 50), red);
        let mut looks = LookKind::ALL.map(|k| Look { size: 6.0, ..Look::new(k) }).to_vec();
        let line = looks.iter_mut().find(|l| l.kind == LookKind::Outline).unwrap();
        (line.weave, line.angle) = (Some(crate::veil::Weave { at: [3.0, 1.0], fitted: true, ..Default::default() }), 0.0);
        d.set_style(Style { looks, fill: 0.4, ..Style::default() });
        d.add_layer();
        d.active_layer_mut().pixels.fill_rect(IRect::new(70, 30, 100, 70), red);
        d.group_layer();
        let two = vec![Look::new(LookKind::Shadow), Look { distance: 2.0, ..Look::new(LookKind::Shadow) }];
        d.set_style(Style { looks: two.clone(), ..Style::default() });
        d.state.active = d.state.layers.iter().position(|l| l.group.is_some()).unwrap();
        d.set_style(Style { looks: two, ..Style::default() });
        for deep in [false, true] {
            d.state.deep = deep;
            let (bytes, note) = write(&d).unwrap();
            assert_eq!(note, None);
            if !deep && let Ok(to) = std::env::var("SPECKS_KEEP_PSD") {
                std::fs::write(to, &bytes).unwrap();
            }
            let (back, note) = read(&bytes, "t", 2, |_| None).unwrap();
            assert_eq!(note, None);
            let line = |d: &Document| d.state.layers[1].style.as_ref().unwrap().looks.iter().find(|l| l.kind == LookKind::Outline).cloned();
            assert_eq!(line(&back).unwrap().weave, line(&d).unwrap().weave);
            let (a, b) = (flatten_to_layer(d.source()), flatten_to_layer(back.source()));
            for y in 0..90 {
                for x in 0..120 {
                    let apart = a.get(x, y).iter().zip(b.get(x, y)).map(|(a, b)| a.abs_diff(b)).max().unwrap();
                    assert!(apart <= 400, "{x} {y} {apart}");
                }
            }
        }
    }

    #[test]
    fn layers_come_back_as_they_went() {
        let d = sample();
        let (back, note) = again(&d);
        assert_eq!(note, None);
        same(&d, &back);
        assert!(!back.state.deep);
    }

    #[test]
    fn sixteen_bits_and_a_colour_space_come_back() {
        let mut d = sample();
        d.set_deep(true);
        d.convert_space(ColorSpace::standard(crate::colorspace::Standard::DisplayP3));
        let (back, _) = again(&d);
        assert!(back.state.deep && back.state.space == d.state.space);
        same(&d, &back);
    }

    #[test]
    fn kept_selections_locks_and_labels_come_back() {
        for (deep, background) in [(false, true), (true, false)] {
            let mut d = Document::new(1, "t", 50, 30, background.then_some(crate::color::Rgba::WHITE));
            d.state.deep = deep;
            for (name, x) in [("Arm", 5), ("Håret – left", 20)] {
                d.set_selection(Some(Selection::from_rect(50, 30, IRect::new(x, 3, x + 9, 20))), "Select");
                assert!(d.keep_selection(name));
            }
            d.add_layer();
            d.toggle_lock();
            d.set_label(5);
            d.add_layer();
            d.active_layer_mut().alpha_lock = true;
            let (e, _) = again(&d);
            let names: Vec<&str> = e.state.kept.iter().map(|k| k.name.as_str()).collect();
            assert_eq!(names, ["Arm", "Håret – left"]);
            assert_eq!([4, 5, 13, 14].map(|x| e.state.kept[0].area.get(x, 10)), [0, 255, 255, 0]);
            assert_eq!(e.state.kept[1].area.get(28, 19), 255);
            let about = |d: &Document| d.state.layers.iter().map(|l| (l.locked, l.label, l.alpha_lock)).collect::<Vec<_>>();
            assert_eq!(about(&e), about(&d));
        }
    }

    #[test]
    fn guides_come_back() {
        let mut d = sample();
        d.state.rulers = crate::rulers::Layout::Thirds.rulers(90, 70);
        d.state.rulers[2] = d.state.rulers[2].moved(vec2(0.0, -0.3));
        let guides = |d: &Document| d.state.rulers.iter().map(|r| r.straight().unwrap()).collect::<Vec<_>>();
        let (before, after) = (guides(&d), guides(&again(&d).0));
        assert_eq!(before.len(), after.len());
        assert!(before.iter().zip(&after).all(|(a, b)| a.0 == b.0 && (a.1 - b.1).abs() <= 1.0 / 64.0));
        // Other rulers are not for such files.
        d.state.rulers = crate::rulers::Layout::OnePoint.rulers(90, 70);
        assert!(again(&d).0.state.rulers.is_empty());
    }

    #[test]
    fn adjustments_come_back() {
        for deep in [false, true] {
            let mut d = sample();
            d.set_deep(deep);
            d.state.active = 1;
            d.add_adjustment(Effect::Levels { black: 0.2, white: 0.8, gamma: 1.5, out_black: 0.0, out_white: 1.0 });
            d.toggle_clip();
            d.set_selection(Some(crate::selection::Selection::from_rect(90, 70, IRect::new(20, 0, 60, 70))), "s");
            d.state.active = d.state.layers.len() - 1;
            d.add_adjustment(Effect::Invert);
            let (back, note) = again(&d);
            assert_eq!(note, None);
            same(&d, &back);
            let kinds = |d: &Document| d.state.layers.iter().map(|l| l.adjust.as_ref().map(|e| e.kind())).collect::<Vec<_>>();
            assert_eq!(kinds(&d), kinds(&back));
            assert_eq!(kinds(&back).iter().flatten().count(), 2);
        }
    }

    #[test]
    fn rows_pack_and_unpack() {
        let mut rng = crate::color::Rng::new(5);
        for n in [1usize, 2, 3, 127, 128, 129, 130, 400] {
            for few in [2, 3, 200] {
                let row: Vec<u8> = (0..n).map(|_| (rng.f32() * few as f32) as u8).collect();
                let (mut packed, mut back) = (Vec::new(), Vec::new());
                pack_bits(&row, &mut packed);
                unpack_bits(&packed, n, &mut back).unwrap();
                assert_eq!(row, back);
            }
        }
    }

    #[test]
    fn what_cannot_go_along_is_told() {
        let clear = Stops { name: String::new(), stops: vec![Stop { at: 0.0, colour: Rgba { a: 0.5, ..Rgba::WHITE } }] };
        let clear = Effect::GradientMap(GradientMap::new(clear, Mix::Plain));
        let mut d = sample();
        d.add_adjustment(clear);
        let (bytes, note) = write(&d).unwrap();
        assert!(note.unwrap().contains("gradient map"));
        // Cut short anywhere, a file is refused and does no harm.
        for n in (0..bytes.len()).step_by(7) {
            let _ = read(&bytes[..n], "t", 1, |_| None);
        }
        assert!(read(&bytes[..bytes.len() / 2], "t", 1, |_| None).is_err());
    }

    #[test]
    fn lab_and_greys_of_a_profile_become_colours() {
        let (srgb, lab) = (Device::standard(Standard::Srgb), |l: f32, a: u16, b: u16| [(l * 655.35) as u16, a * 257, b * 257]);
        let sent: Vec<u16> = [lab(54.29, 209, 198), lab(53.39, 128, 128)].concat();
        let mut file = write_sent(2, 1, &sent, &srgb, false, 72).unwrap();
        // Three channels they are, whatever they stand for.
        file[25] = 9;
        let (doc, note) = read(&file, "lab", 1, |_| None).unwrap();
        assert!(note.unwrap().contains("Lab"));
        let shown = doc.state.space.to_srgb().unwrap().layer(&doc.state.layers[0].pixels);
        let [red, grey] = [0, 1].map(|x| px_to_rgba8(shown.get(x, 0)));
        assert!(red[0] > 250 && red[1] < 12 && red[2] < 12, "{red:?}");
        assert!(grey[..3].iter().all(|v| v.abs_diff(127) < 4), "{grey:?}");
    }
}
