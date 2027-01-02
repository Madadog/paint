//! Opening and saving images.
//!
//! Flat formats go through the `image` crate. Layered documents use
//! OpenRaster (`.ora`), a zip of PNG layers plus an XML stack description
//! that Krita, GIMP and MyPaint also read and write.
//!
//! A file's embedded ICC profile becomes the document's colour space. On
//! the way out, an image that is not in sRGB takes its profile with it
//! where the file type has a place for one, and is converted to sRGB
//! where it has not.

use crate::anim::{Cel, DURATIONS, Frame, MAX_FRAMES, Tag};
use crate::blend::BlendMode;
use crate::color::{Px, Rgba};
use crate::colorspace::{self, ColorSpace, Converter};
use crate::composite::flatten_to_layer;
use crate::document::{DocId, Document, Group, LayerMask, MAX_DEPTH};
use crate::filters::{Effect, EffectKind};
use crate::grid::Grid;
use crate::ground::Ground;
use crate::indexed::{self, Indexed};
use crate::kept::Kept;
use crate::live::Live;
use crate::looks::Style;
use crate::palette::Palette;
use crate::rulers::{self, Ruler};
use crate::selection::Selection;
use crate::sound::{Clip, LOUDEST, Sound};
use crate::terrain::Terrain;
use crate::tilemap::{Cell, TILE_SIDES, Tilemap, Tileset};
use crate::tiles::{IRect, TileLayer, px_to_rgba8, tile_index};
use crate::timelapse::Recording;
use crate::vector::Vector;
use image::{DynamicImage, ExtendedColorType, ImageEncoder, ImageFormat};
use std::io::{BufRead, Read, Seek, Write};
use std::path::Path;
use std::sync::Arc;

/// Flat formats that can be both read and written.
pub const FLAT_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "tga", "tif", "tiff", "gif", "qoi"];
pub const LAYERED_EXTENSION: &str = "ora";
/// Files of other programs that are read whole but not written.
pub const FOREIGN_EXTENSIONS: &[&str] = &["aseprite", "ase", "psb", "krz", "xcfgz", "gz", "tmx", "tmj"];
/// Photoshop's: holds layers, though not all that one can have here.
pub const PHOTOSHOP_EXTENSION: &str = "psd";
/// Drawings: layers of shapes stay shapes, and the others go as pictures.
pub const DRAWING_EXTENSION: &str = "svg";
/// Krita's.
pub const KRITA_EXTENSION: &str = "kra";
/// GIMP's.
pub const GIMP_EXTENSION: &str = "xcf";
/// The files of other programs that layers can go to.
pub const LAYERED_ELSEWHERE: [&str; 4] = [PHOTOSHOP_EXTENSION, KRITA_EXTENSION, GIMP_EXTENSION, DRAWING_EXTENSION];

pub fn extension(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// True for the files of other programs that layers can go to.
fn is_foreign(path: &Path) -> bool {
    LAYERED_ELSEWHERE.contains(&extension(path).as_str())
}

/// Make a picture of the bytes of a file that holds one, with its size.
pub fn decode_picture(bytes: &[u8]) -> Option<(TileLayer, i32, i32)> {
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let img = reader.decode().ok()?;
    let (w, h) = (img.width() as i32, img.height() as i32);
    Some((layer_from_image(img, w, h, 0, 0), w, h))
}

/// Part of a layer as the bytes of a PNG.
pub fn encode_picture(pixels: &TileLayer, rect: IRect) -> Result<Vec<u8>, String> {
    let mut png = std::io::Cursor::new(Vec::new());
    let (data, w, h) = (layer_rgba8(pixels, rect), rect.width() as u32, rect.height() as u32);
    image::write_buffer_with_format(&mut png, &data, w, h, ExtendedColorType::Rgba8, ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(png.into_inner())
}

/// True if the layers go to a file of this kind, if perhaps not all about
/// them.
pub fn holds_layers(path: &Path) -> bool {
    keeps_layers(path) || is_foreign(path)
}

/// True if saving to this path keeps layers, and all else there is.
pub fn keeps_layers(path: &Path) -> bool {
    extension(path) == LAYERED_EXTENSION
}

/// True if saving to this path keeps all frames of an animation.
pub fn keeps_frames(path: &Path) -> bool {
    keeps_layers(path) || ["gif", KRITA_EXTENSION].contains(&extension(path).as_str())
}

/// Whether a file's ending is that of a picture.
pub fn is_picture(path: &Path) -> bool {
    readable().any(|e| e == extension(path))
}

/// The endings of all files that can be opened.
pub fn readable() -> impl Iterator<Item = &'static str> {
    FLAT_EXTENSIONS.iter().copied().chain([LAYERED_EXTENSION]).chain(LAYERED_ELSEWHERE).chain(FOREIGN_EXTENSIONS.iter().copied())
}

/// True if a file of this kind can be read but not written.
pub fn only_read(path: &Path) -> bool {
    FOREIGN_EXTENSIONS.contains(&extension(path).as_str())
}

pub fn is_supported(path: &Path) -> bool {
    let ext = extension(path);
    readable().any(|e| e == ext)
}

fn file_stem(path: &Path) -> String {
    path.file_name().and_then(|n| n.to_str()).unwrap_or("Untitled").to_owned()
}

// ---------------------------------------------------------------- pixels

/// Place a decoded image on a layer of the given size at an offset,
/// keeping 16-bit precision when the file has it.
fn layer_from_image(img: DynamicImage, w: i32, h: i32, ox: i32, oy: i32) -> TileLayer {
    let img = img.into_rgba16();
    let (iw, ih) = (img.width() as i32, img.height() as i32);
    let data = img.as_raw();
    let mut out = TileLayer::new(w, h);
    let rect = IRect::new(ox, oy, ox + iw, oy + ih);
    out.for_each_tile_mut(rect, |t, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let i = (((y - oy) * iw + (x - ox)) * 4) as usize;
                let a = data[i + 3] as u64;
                let ch = |c: u16| ((c as u64 * a + 32767) / 65535) as u16;
                t[tile_index(x, y)] = [ch(data[i]), ch(data[i + 1]), ch(data[i + 2]), a as u16];
            }
        }
    });
    out.compact(rect);
    out
}

/// A rectangle of a layer as 8-bit straight-alpha RGBA.
pub(crate) fn layer_rgba8(layer: &TileLayer, rect: IRect) -> Vec<u8> {
    let w = rect.width().max(0) as usize;
    let mut out = vec![0u8; rect.area().max(0) as usize * 4];
    layer.for_each_tile(rect, |t, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let p: Px = t[tile_index(x, y)];
                let i = ((y - rect.y0) as usize * w + (x - rect.x0) as usize) * 4;
                out[i..i + 4].copy_from_slice(&px_to_rgba8(p));
            }
        }
    });
    out
}

/// A rectangle of a layer as 16-bit straight-alpha RGBA, in the byte
/// order encoders take.
fn layer_rgba16(layer: &TileLayer, rect: IRect) -> Vec<u8> {
    let w = rect.width().max(0) as usize;
    let mut out = vec![0u8; rect.area().max(0) as usize * 8];
    layer.for_each_tile(rect, |t, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let p: Px = t[tile_index(x, y)];
                let a = p[3] as u32;
                if a == 0 {
                    continue;
                }
                let un = |c: u16| ((c as u32 * 65535 + a / 2) / a).min(65535) as u16;
                let i = ((y - rect.y0) as usize * w + (x - rect.x0) as usize) * 8;
                for (k, v) in [un(p[0]), un(p[1]), un(p[2]), p[3]].into_iter().enumerate() {
                    out[i + k * 2..i + k * 2 + 2].copy_from_slice(&v.to_ne_bytes());
                }
            }
        }
    });
    out
}

/// A picture as decoded has more than 8 bits to each channel.
fn is_deep(img: &DynamicImage) -> bool {
    let color = img.color();
    color.bytes_per_pixel() > color.channel_count()
}

/// Encode a PNG of 8- or 16-bit RGBA, with a colour profile if one is given.
fn encode_png(pixels: &[u8], w: u32, h: u32, color: ExtendedColorType, icc: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut encoder = image::codecs::png::PngEncoder::new(&mut out);
    if let Some(icc) = icc {
        encoder.set_icc_profile(icc.to_vec()).map_err(|e| e.to_string())?;
    }
    encoder.write_image(pixels, w, h, color).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Decode a picture, upright, along with the ICC profile it carries.
fn decode<R: BufRead + Seek>(reader: image::ImageReader<R>) -> Result<(DynamicImage, Option<Vec<u8>>), String> {
    use image::ImageDecoder;
    let mut decoder = reader.with_guessed_format().map_err(|e| e.to_string())?.into_decoder().map_err(|e| e.to_string())?;
    // Cameras store rotation as metadata; apply it so photos open upright.
    let orientation = decoder.orientation().ok();
    let icc = decoder.icc_profile().ok().flatten().filter(|p| !p.is_empty());
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    Ok((img, icc))
}

/// What to make of a picture's profile.
struct Tagged {
    /// The space its pixels can be worked in.
    space: ColorSpace,
    /// What has to be done to them first, if they are not in it yet.
    import: Option<Converter>,
    /// Anything about this the person opening the file should hear.
    note: Option<String>,
}

fn read_profile(icc: Option<&[u8]>) -> Tagged {
    let Some(icc) = icc else { return Tagged { space: ColorSpace::srgb(), import: None, note: None } };
    match ColorSpace::from_icc(icc) {
        Ok(space) => {
            let note = (!space.is_srgb()).then(|| format!("It is in the {} colour space, and stays in it.", space.name()));
            Tagged { space, import: None, note }
        }
        Err(why) => match colorspace::import_to_srgb(icc) {
            Some((convert, name)) => Tagged {
                space: ColorSpace::srgb(),
                import: Some(convert),
                note: Some(format!("It was converted from “{name}” to sRGB, as that profile cannot be painted in.")),
            },
            None => Tagged { space: ColorSpace::srgb(), import: None, note: Some(format!("Its colours are taken to be sRGB: {why}.")) },
        },
    }
}

// ------------------------------------------------------------------ load

/// An SVG drawing that is part of something else.
pub fn read_drawing(text: &str, name: &str) -> Result<Document, String> {
    crate::svg::read(text, name, 0, &decode_picture).map(|(doc, _)| doc)
}

/// Open a file, whatever there is to say about its colours.
pub fn load(path: &Path, id: DocId) -> Result<Document, String> {
    load_noted(path, id).map(|(doc, _)| doc)
}

/// Open a file. Along with the document comes anything worth telling
/// about how its colours were read.
pub fn load_noted(path: &Path, id: DocId) -> Result<(Document, Option<String>), String> {
    if crate::tiled::EXTENSIONS.contains(&extension(path).as_str()) {
        let (mut doc, note) = crate::tiled::read(path, &file_stem(path), id)?;
        doc.mark_saved();
        return Ok((doc, note));
    }
    if only_read(path) || is_foreign(path) {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        // It has no file of its own yet, only the name of the one it is
        // from: saving must not take away what was not understood.
        let name = path.file_stem().and_then(|n| n.to_str()).unwrap_or("Untitled");
        let (mut doc, note) = if extension(path) == DRAWING_EXTENSION {
            crate::svg::read(&String::from_utf8_lossy(&bytes), name, id, &decode_picture)?
        } else if crate::psd::is_one(&bytes) {
            crate::psd::read(&bytes, name, id, |icc| ColorSpace::from_icc(icc).ok())?
        } else if ["kra", "krz"].contains(&extension(path).as_str()) {
            crate::kra::read(&bytes, name, id)?
        } else if ["xcf", "xcfgz", "gz"].contains(&extension(path).as_str()) {
            let name = name.strip_suffix(".xcf").unwrap_or(name);
            crate::xcf::read(&crate::xcf::unpacked(bytes)?, name, id)?
        } else {
            crate::aseprite::read(&bytes, name, id)?
        };
        doc.mark_saved();
        return Ok((doc, note));
    }
    let (mut doc, note) = if keeps_layers(path) {
        let (mut doc, note) = load_ora(path, id)?;
        doc.path = Some(path.to_owned());
        (doc, note)
    } else {
        load_flat(path, id)?
    };
    doc.mark_saved();
    Ok((doc, note))
}

fn load_flat(path: &Path, id: DocId) -> Result<(Document, Option<String>), String> {
    let reader = image::ImageReader::open(path).and_then(image::ImageReader::with_guessed_format).map_err(|e| e.to_string())?;
    let printed = reader.format().and_then(|format| crate::inks::read(path, format)).transpose()?;
    // Saving must not put other colours in the place of inks.
    let inks = printed.is_some();
    let (img, tagged, deep) = match printed {
        Some(p) => (p.image, Tagged { space: p.space, import: None, note: Some(p.note) }, p.deep),
        None => {
            let (img, icc) = decode(reader)?;
            let deep = is_deep(&img);
            match icc.as_deref().and_then(|icc| crate::inks::greys(&img, icc)) {
                Some((img, note)) => (img, Tagged { space: ColorSpace::srgb(), import: None, note: Some(note) }, deep),
                None => (img, read_profile(icc.as_deref()), deep),
            }
        }
    };
    let (w, h) = (img.width() as i32, img.height() as i32);
    if w < 1 || h < 1 {
        return Err("the image is empty".to_owned());
    }
    let mut pixels = layer_from_image(img, w, h, 0, 0);
    if let Some(convert) = &tagged.import {
        pixels = convert.layer(&pixels);
    }
    let mut doc = Document::empty(id, file_stem(path), w, h);
    if inks {
        doc.name = path.file_stem().and_then(|n| n.to_str()).unwrap_or("Untitled").to_owned();
    } else {
        doc.path = Some(path.to_owned());
    }
    doc.state.space = tagged.space;
    // A file that came with 16 bits per channel goes back out with them.
    doc.state.deep = deep;
    doc.state.ppi = std::fs::File::open(path).ok().and_then(|f| crate::paper::read(std::io::BufReader::new(f)));
    doc.push_layer("Layer 1", pixels);
    doc.file_palette = indexed::palette_of_png(path);
    let frames = moving_pictures(path);
    if frames.len() > 1 {
        doc.state.frames = frames.iter().map(|(_, ms)| Frame { duration: *ms }).collect();
        let cel = |(i, (img, _)): (usize, (image::RgbaImage, u32))| {
            let mut pixels = layer_from_image(DynamicImage::ImageRgba8(img), w, h, 0, 0);
            if let Some(convert) = &tagged.import {
                pixels = convert.layer(&pixels);
            }
            Cel { link: i as u32 + 1, pixels, vector: None, map: None }
        };
        let cels: Vec<Cel> = frames.into_iter().enumerate().map(cel).collect();
        let layer = doc.active_layer_mut();
        layer.pixels = cels[0].pixels.clone();
        layer.cels = cels;
        doc.state.fit_cels();
    }
    Ok((doc, tagged.note))
}

/// The frames of an animated GIF, WebP or PNG and how long each is shown.
/// For a file that holds one picture, or has something wrong with it past
/// the first, there are none.
fn moving_pictures(path: &Path) -> Vec<(image::RgbaImage, u32)> {
    use image::AnimationDecoder;
    let Ok(file) = std::fs::File::open(path) else { return Vec::new() };
    let file = std::io::BufReader::new(file);
    let format = image::ImageReader::open(path).ok().and_then(|r| r.with_guessed_format().ok()).and_then(|r| r.format());
    let frames = match format {
        Some(ImageFormat::Gif) => image::codecs::gif::GifDecoder::new(file).map(|d| d.into_frames()),
        Some(ImageFormat::WebP) => match image::codecs::webp::WebPDecoder::new(file) {
            Ok(d) if d.has_animation() => Ok(d.into_frames()),
            _ => return Vec::new(),
        },
        Some(ImageFormat::Png) => match image::codecs::png::PngDecoder::new(file) {
            Ok(d) if d.is_apng().unwrap_or(false) => d.apng().map(|d| d.into_frames()),
            _ => return Vec::new(),
        },
        _ => return Vec::new(),
    };
    let Ok(frames) = frames else { return Vec::new() };
    frames
        .take(MAX_FRAMES)
        .map_while(|f| f.map_err(|e| log::warn!("{}: a frame cannot be read: {e}", path.display())).ok())
        .map(|f| {
            let (numer, denom) = f.delay().numer_denom_ms();
            let ms = numer / denom.max(1);
            // Files that name no time, or next to none, are shown at ten
            // frames a second by everything.
            let ms = if ms < 20 { 100 } else { ms.min(*DURATIONS.end()) };
            (f.into_buffer(), ms)
        })
        .collect()
}

/// A picture kept in an OpenRaster file, and where its corner goes.
struct OraPicture {
    src: String,
    x: i32,
    y: i32,
}

/// A row of the layer list as an OpenRaster file describes it.
struct OraLayer {
    name: String,
    /// The layer's paint; a group has none.
    picture: Option<OraPicture>,
    /// What makes the row a group, if it is one.
    group: Option<Group>,
    depth: u8,
    opacity: f32,
    visible: bool,
    blend: BlendMode,
    alpha_lock: bool,
    locked: bool,
    label: u8,
    selected: bool,
    /// The mask and whether it is switched on: something only Specks writes.
    mask: Option<(OraPicture, bool)>,
    /// Where the layer's shapes are written down: also only Specks'.
    vector: Option<String>,
    /// The layer is the same in every frame.
    still: bool,
    /// What the row does to the colours below it, in place of a picture.
    adjust: Option<Effect>,
    clip: bool,
    style: Option<Arc<Style>>,
    live: Option<Arc<Live>>,
}

/// What Specks keeps in an OpenRaster file beside what the format has a place
/// for: frames and tiles. Other programs see the frame that was showing.
#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct Extras {
    /// How long each frame is shown, in milliseconds.
    frames: Vec<u32>,
    /// The frame that the layers' own pictures are of.
    frame: usize,
    tags: Vec<Tag>,
    sounds: Vec<SavedSound>,
    tilesets: Vec<SavedTiles>,
    /// For each layer, from the bottom up.
    layers: Vec<SavedLayer>,
    /// The variants of the palette the image keeps to, and the one showing.
    palettes: Vec<SavedPalette>,
    palette: usize,
    /// Whether the image keeps 16 bits per channel, where its pictures have
    /// them for another reason.
    deep: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    rulers: Vec<Ruler>,
    /// A film of how the image came to be, and whether it goes on.
    #[serde(skip_serializing_if = "Option::is_none")]
    timelapse: Option<(String, bool)>,
    /// Selections put by: what each is called, its picture and where it goes.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    kept: Vec<(String, String, i32, i32)>,
}

/// A sound, whose file is in the image's just as it was.
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedSound {
    name: String,
    src: String,
    from: usize,
    #[serde(default)]
    skip: u32,
    volume: f32,
    #[serde(default)]
    muted: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedTiles {
    id: u64,
    name: String,
    w: i32,
    h: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grid: Option<Grid>,
    count: usize,
    /// All the tiles in one picture.
    src: String,
    #[serde(default)]
    terrains: Vec<Terrain>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    grounds: Vec<Ground>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedPalette {
    name: String,
    colours: Vec<String>,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct SavedLayer {
    map: Option<SavedMap>,
    cels: Vec<SavedCel>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedMap {
    tileset: u64,
    origin: [i32; 2],
    /// Whether the first row is pushed along, on a grid where every other
    /// one is.
    #[serde(default)]
    pushed: bool,
    cols: i32,
    rows: i32,
    /// The numbers are those of the Tiled map editor.
    cells: Vec<u32>,
}

/// A layer's picture in one frame. Only the first of those that are linked
/// says what is on it, and none that is the layer's own.
#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct SavedCel {
    link: u32,
    src: Option<String>,
    x: i32,
    y: i32,
    vector: Option<Vector>,
    map: Option<SavedMap>,
}

impl SavedMap {
    fn of(map: &Tilemap) -> SavedMap {
        let cells = map.cells.iter().map(|c| c.0).collect();
        SavedMap { tileset: map.tileset, origin: map.origin, pushed: map.pushed, cols: map.cols, rows: map.rows, cells }
    }

    /// The map, if it fits a canvas and a set it can be made from.
    fn map(&self, sets: &[(u64, Arc<Tileset>)], w: i32, h: i32) -> Option<(Arc<Tilemap>, Arc<Tileset>)> {
        let (_, set) = sets.iter().find(|(id, _)| *id == self.tileset)?;
        let mut map = Tilemap::laid(set, w, h, self.origin, self.pushed);
        if (map.origin, map.pushed, map.cols, map.rows, map.cells.len())
            != (self.origin, self.pushed, self.cols, self.rows, self.cells.len())
        {
            return None;
        }
        map.cells = self
            .cells
            .iter()
            .map(|c| Cell(*c))
            .map(|c| if c.tile().is_some_and(|t| t < set.tiles.len()) { c } else { Cell::EMPTY })
            .collect();
        Some((Arc::new(map), set.clone()))
    }
}

/// What the program's own attributes start with in an OpenRaster file. It
/// was called Daub until 2027, and files from then are as good as ever.
const OWN_PREFIXES: [&str; 2] = ["specks", "daub"];

/// An attribute that only this program writes.
fn own_attribute<'a>(node: roxmltree::Node<'a, '_>, name: &str) -> Option<&'a str> {
    OWN_PREFIXES.iter().find_map(|prefix| node.attribute(format!("{prefix}-{name}").as_str()))
}

/// Collect the rows of a stack element, top first. Groups nested deeper
/// than the layer list goes are folded into the deepest group there is.
fn collect_layers(node: roxmltree::Node<'_, '_>, depth: u8, out: &mut Vec<OraLayer>) {
    for child in node.children().filter(|n| n.is_element()) {
        let attr = |name: &str| child.attribute(name);
        let own = |name: &str| own_attribute(child, name);
        let own_number = |name: &str| own(name).and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
        let number = |name: &str| attr(name).and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
        let stack = match child.tag_name().name() {
            "stack" => true,
            "layer" => false,
            _ => continue,
        };
        let picture = attr("src").map(|src| OraPicture { src: src.to_owned(), x: number("x"), y: number("y") });
        if !stack && picture.is_none() {
            continue;
        }
        let opacity = attr("opacity").and_then(|v| v.parse::<f32>().ok()).unwrap_or(1.0).clamp(0.0, 1.0);
        let grouped = stack && depth < MAX_DEPTH;
        if stack && !grouped {
            // Too deep to be a group of its own: its layers join the one
            // they are in, which is right unless it had settings.
            collect_layers(child, depth, out);
            continue;
        }
        out.push(OraLayer {
            name: attr("name").unwrap_or(if stack { "Group" } else { "Layer" }).to_owned(),
            picture: picture.filter(|_| !stack),
            // A stack is one picture unless the file says its layers
            // may blend with what is below it.
            group: stack.then(|| Group { isolate: attr("isolation") != Some("auto"), folded: false }),
            depth,
            opacity,
            visible: attr("visibility").is_none_or(|v| v != "hidden"),
            blend: BlendMode::from_svg_name(attr("composite-op").unwrap_or("svg:src-over")),
            alpha_lock: attr("alpha-lock") == Some("true"),
            locked: attr("edit-locked") == Some("true"),
            label: own("label").and_then(|v| v.parse().ok()).filter(|n| *n as usize <= crate::layers::LABELS.len()).unwrap_or(0),
            selected: attr("selected") == Some("true"),
            mask: own("mask-src").map(|src| {
                let picture = OraPicture { src: src.to_owned(), x: own_number("mask-x"), y: own_number("mask-y") };
                (picture, own("mask") != Some("off"))
            }),
            vector: own("vector-src").filter(|_| !stack).map(str::to_owned),
            still: own("still") == Some("true"),
            adjust: own("adjust").filter(|_| !stack).and_then(|text| {
                let effect = serde_json::from_str::<Effect>(text);
                effect
                    .map_err(|e| log::warn!("an adjustment cannot be read ({e})"))
                    .ok()
                    .filter(|e| EffectKind::ADJUSTMENTS.contains(&e.kind()))
            }),
            clip: own("clip") == Some("true"),
            style: own("effects").and_then(|text| {
                let style = serde_json::from_str::<Style>(text).map_err(|e| log::warn!("layer effects cannot be read ({e})")).ok()?;
                Some(Arc::new(style.checked()))
            }),
            live: own("filters").and_then(|text| {
                let live = serde_json::from_str::<Live>(text).map_err(|e| log::warn!("a layer's filters cannot be read ({e})")).ok()?;
                Some(Arc::new(live.checked()))
            }),
        });
        if stack {
            collect_layers(child, depth + 1, out);
        }
    }
}

fn load_ora(path: &Path, id: DocId) -> Result<(Document, Option<String>), String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|e| format!("not an OpenRaster file: {e}"))?;
    let mut xml = String::new();
    zip.by_name("stack.xml")
        .map_err(|_| "not an OpenRaster file: stack.xml is missing".to_owned())?
        .read_to_string(&mut xml)
        .map_err(|e| e.to_string())?;
    let tree = roxmltree::Document::parse(&xml).map_err(|e| format!("bad stack.xml: {e}"))?;
    let root = tree.root_element();
    let dim = |name: &str| root.attribute(name).and_then(|v| v.parse::<i32>().ok()).filter(|v| (1..=65536).contains(v));
    let (Some(w), Some(h)) = (dim("w"), dim("h")) else {
        return Err("bad stack.xml: missing image size".to_owned());
    };
    // The outermost stack is the image itself, not a group in it.
    let mut layers = Vec::new();
    match root.children().find(|n| n.is_element() && n.tag_name().name() == "stack") {
        Some(stack) => collect_layers(stack, 0, &mut layers),
        None => collect_layers(root, 0, &mut layers),
    }
    if layers.iter().all(|l| l.picture.is_none()) {
        return Err("the file has no layers".to_owned());
    }

    let mut doc = Document::empty(id, file_stem(path), w, h);
    // Programs that do not know how large it is on paper write 72.
    let said = own_attribute(root, "ppi").or(root.attribute("xres").filter(|v| *v != "72"));
    doc.state.ppi = said.and_then(|v| v.parse().ok()).filter(|v| (10.0..=*crate::paper::RANGE.end()).contains(v));
    let mut active = None;
    let mut note = None;
    let mut space_known = false;
    // Any picture in the file has 16 bits per channel.
    let mut deep = false;
    // The shapes each layer was painted from. If they cannot be read the
    // layer is still there, as the paint it was saved with.
    let mut shapes: Vec<Option<Arc<Vector>>> = layers
        .iter()
        .rev()
        .map(|l| {
            let mut text = String::new();
            zip.by_name(l.vector.as_ref()?).ok()?.read_to_string(&mut text).ok()?;
            match serde_json::from_str::<Vector>(&text) {
                Ok(vector) => Some(Arc::new(vector)),
                Err(e) => {
                    log::warn!("the shapes of layer “{}” cannot be read ({e}); it is opened as paint", l.name);
                    None
                }
            }
        })
        .collect();
    // Frames and tiles, as long as they are about the layers there are.
    let extras = own_attribute(root, "extras").and_then(|name| {
        let mut text = String::new();
        zip.by_name(name).ok()?.read_to_string(&mut text).ok()?;
        serde_json::from_str::<Extras>(&text).map_err(|e| log::warn!("the frames and tiles cannot be read ({e})")).ok()
    });
    let extras = extras.filter(|e| e.layers.len() == layers.len());
    // An image without one of its sounds is still the image.
    let mut lost = Vec::new();
    for saved in extras.iter().flat_map(|e| &e.sounds) {
        let mut bytes = Vec::new();
        let read =
            zip.by_name(&saved.src).map_err(|e| e.to_string()).and_then(|mut f| f.read_to_end(&mut bytes).map_err(|e| e.to_string()));
        match read.and_then(|_| Clip::read(bytes, &extension(Path::new(&saved.src)))) {
            Ok(clip) => doc.state.sounds.push(Sound {
                name: saved.name.clone(),
                clip: Arc::new(clip),
                from: saved.from,
                skip: saved.skip,
                volume: if saved.volume.is_finite() { saved.volume.clamp(0.0, LOUDEST) } else { 1.0 },
                muted: saved.muted,
            }),
            Err(e) => {
                log::warn!("the sound “{}” cannot be read: {e}", saved.name);
                lost.push(format!("The sound “{}” cannot be read.", saved.name));
            }
        }
    }
    if let Some((src, on)) = extras.as_ref().and_then(|e| e.timelapse.as_ref()) {
        let mut bytes = Vec::new();
        let read = zip.by_name(src).map_err(|e| e.to_string()).and_then(|mut f| f.read_to_end(&mut bytes).map_err(|e| e.to_string()));
        match read.and_then(|_| Recording::read(&bytes, *on)) {
            Ok(recording) => doc.recording = Some(Arc::new(recording)),
            Err(e) => {
                log::warn!("the time-lapse cannot be read: {e}");
                lost.push("Its time-lapse cannot be read.".to_owned());
            }
        }
    }
    let mut read_at = |picture: &OraPicture, w: i32, h: i32| -> Result<(TileLayer, Tagged), String> {
        let src = &picture.src;
        let mut bytes = Vec::new();
        zip.by_name(src).map_err(|_| format!("layer image {src} is missing"))?.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        let (img, icc) = decode(image::ImageReader::new(std::io::Cursor::new(&bytes))).map_err(|e| format!("{src}: {e}"))?;
        deep |= is_deep(&img);
        // Sheets of tiles are as large as they are.
        let (w, h) = if w == 0 { (img.width() as i32, img.height() as i32) } else { (w, h) };
        Ok((layer_from_image(img, w, h, picture.x, picture.y), read_profile(icc.as_deref())))
    };
    let mut read = |picture: &OraPicture| read_at(picture, w, h);
    // The file lists layers top first; documents store them bottom first.
    for (index, l) in layers.iter().rev().enumerate() {
        let mut pixels = TileLayer::new(w, h);
        if let Some(picture) = &l.picture {
            let tagged;
            (pixels, tagged) = read(picture)?;
            if let Some(convert) = &tagged.import {
                pixels = convert.layer(&pixels);
            }
            if !space_known {
                // The bottom layer says what space the image is in.
                space_known = true;
                doc.state.space = tagged.space;
                note = tagged.note;
            } else if let Some(convert) = tagged.space.converter_to(&doc.state.space) {
                // A layer in some other space is brought into it.
                pixels = convert.layer(&pixels);
            }
        }
        // A mask's numbers say how much shows: they are no colours to convert.
        let mask = match &l.mask {
            Some((picture, on)) => Some(LayerMask { pixels: read(picture)?.0, on: *on }),
            None => None,
        };
        let layer = doc.push_layer(l.name.clone(), pixels);
        layer.vector = shapes[index].take();
        layer.opacity = l.opacity;
        layer.visible = l.visible;
        layer.blend = l.blend;
        layer.alpha_lock = l.alpha_lock;
        (layer.locked, layer.label) = (l.locked, l.label);
        layer.group = l.group;
        layer.depth = l.depth;
        layer.mask = mask;
        layer.still = l.still;
        layer.clip = l.clip;
        layer.style.clone_from(&l.style);
        layer.live.clone_from(&l.live);
        if l.adjust.is_some() {
            (layer.adjust, layer.vector) = (l.adjust.clone(), None);
            layer.pixels.clear();
        }
        if l.selected {
            active = Some(index);
        }
    }
    let mut keeps_deep = None;
    if let Some(extras) = extras {
        keeps_deep = extras.deep;
        let space = doc.state.space.clone();
        load_extras(&mut doc, extras, |src, x, y, sheet| {
            let picture = OraPicture { src: src.to_owned(), x, y };
            let (pixels, tagged) = if sheet { read_at(&picture, 0, 0)? } else { read_at(&picture, w, h)? };
            Ok(match tagged.space.converter_to(&space) {
                Some(convert) => convert.layer(&pixels),
                None => pixels,
            })
        })?;
    }
    if !lost.is_empty() {
        note = Some(note.into_iter().chain(lost).collect::<Vec<_>>().join(" "));
    }
    doc.state.active = active.unwrap_or(doc.state.layers.len() - 1);
    doc.state.deep = keeps_deep.unwrap_or(deep);
    doc.state.tidy();
    Ok((doc, note))
}

/// Put the frames and tiles of a file into the document made from the rest
/// of it. `read` gives a picture from the file, by its name and place.
fn load_extras(
    doc: &mut Document,
    extras: Extras,
    mut read: impl FnMut(&str, i32, i32, bool) -> Result<TileLayer, String>,
) -> Result<(), String> {
    let (w, h) = (doc.width(), doc.height());
    let mut sets: Vec<(u64, Arc<Tileset>)> = Vec::new();
    for saved in &extras.tilesets {
        if !TILE_SIDES.contains(&saved.w) || !TILE_SIDES.contains(&saved.h) {
            return Err(format!("the tiles of “{}” are {} × {} pixels, which cannot be", saved.name, saved.w, saved.h));
        }
        if saved.grid.is_some_and(|g| !g.is_sound() || g.cell.iter().any(|side| !TILE_SIDES.contains(side))) {
            return Err(format!("the tiles of “{}” are on a grid that cannot be", saved.name));
        }
        let sheet = read(&saved.src, 0, 0, true)?;
        let mut set = Tileset::from_sheet(saved.name.clone(), &sheet, saved.w, saved.h);
        // Blank tiles at the end are tiles all the same, up to as many as
        // the sheet has room for.
        let room = (sheet.width() / saved.w) as usize * (sheet.height() / saved.h) as usize;
        let blank = set.blank();
        set.tiles.resize(saved.count.min(room), blank);
        let count = set.tiles.len();
        set.grid = saved.grid;
        set.terrains = saved.terrains.clone();
        set.terrains.iter_mut().for_each(|t| t.joins.retain(|tile, _| *tile < count));
        set.grounds = saved.grounds.iter().map(|g| g.clone().checked(count)).collect();
        let id = doc.add_tileset(set);
        let set = doc.state.tileset(id).cloned().ok_or("internal error: no tileset")?;
        sets.push((saved.id, set));
    }
    let colours = |p: &SavedPalette| p.colours.iter().map(|c| Rgba::parse_hex(c).unwrap_or(Rgba::BLACK)).collect();
    let variants: Vec<Palette> = extras.palettes.iter().map(|p| Palette { name: p.name.clone(), colors: colours(p) }).collect();
    doc.state.indexed = Indexed { variants, current: extras.palette }.checked().map(Arc::new);
    doc.state.rulers = extras.rulers.into_iter().filter(Ruler::is_sound).take(rulers::MOST).collect();
    for (name, src, x, y) in extras.kept.into_iter().take(crate::kept::MOST) {
        let pixels = read(&src, x, y, false)?;
        let area = Selection::from_fn(w, h, pixels.content_bounds(), |x, y| (pixels.get(x, y)[3] >> 8) as u8);
        if !area.is_empty() {
            doc.state.kept.push(Kept { name, area: Arc::new(area) });
        }
    }
    let count = extras.frames.len().clamp(1, MAX_FRAMES);
    if count > 1 {
        doc.state.frames =
            extras.frames.iter().take(count).map(|ms| Frame { duration: (*ms).clamp(*DURATIONS.start(), *DURATIONS.end()) }).collect();
        doc.state.frame = extras.frame.min(count - 1);
        doc.state.tags = extras.tags.into_iter().filter(|t| t.from <= t.to && t.to < count).collect();
    }
    let frame = doc.state.frame;
    doc.state.sounds.iter_mut().for_each(|s| s.from = s.from.min(count - 1));
    for (layer, saved) in doc.state.layers.iter_mut().zip(extras.layers) {
        if !layer.has_paint() {
            continue;
        }
        if let Some((map, set)) = saved.map.as_ref().and_then(|m| m.map(&sets, w, h)) {
            layer.pixels = map.render(&set, w, h);
            layer.map = Some(map);
        }
        if count == 1 || layer.still || saved.cels.len() != count {
            continue;
        }
        let own = saved.cels[frame].link;
        let mut made: Vec<Cel> =
            vec![Cel { link: own, pixels: layer.pixels.clone(), vector: layer.vector.clone(), map: layer.map.clone() }];
        for cel in saved.cels {
            if let Some(done) = made.iter().find(|c| c.link == cel.link) {
                layer.cels.push(done.clone());
                continue;
            }
            let mut pixels = match &cel.src {
                Some(src) => read(src, cel.x, cel.y, false)?,
                None => TileLayer::new(w, h),
            };
            let map = match cel.map.as_ref().and_then(|m| m.map(&sets, w, h)) {
                Some((map, set)) => {
                    pixels = map.render(&set, w, h);
                    Some(map)
                }
                None => None,
            };
            // Every picture of a layer is of the kind the layer is.
            let vector = layer.vector.as_ref().map(|_| Arc::new(cel.vector.unwrap_or_default()));
            let map = layer
                .map
                .as_ref()
                .map(|own| map.unwrap_or_else(|| Arc::new(Tilemap { cells: vec![Cell::EMPTY; own.cells.len()], ..(**own).clone() })));
            let cel = Cel { link: cel.link, pixels, vector, map };
            made.push(cel.clone());
            layer.cels.push(cel);
        }
    }
    doc.state.fit_cels();
    Ok(())
}

// ------------------------------------------------------------------ save

/// How a document's colours go into a file of some type.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Colours {
    /// sRGB at 8 bits with no profile: what every program takes a file to be.
    Plain,
    /// As they are, with the document's profile.
    Tagged,
    /// Converted to sRGB first.
    Converted,
}

/// File types that can hold 16 bits to a channel. The others hold 8.
fn holds_deep(format: ImageFormat) -> bool {
    matches!(format, ImageFormat::Png | ImageFormat::Tiff)
}

fn colours_for(space: &ColorSpace, format: ImageFormat) -> Colours {
    if space.is_srgb() {
        return Colours::Plain;
    }
    match format {
        _ if holds_deep(format) => Colours::Tagged,
        // Light in equal steps needs more than 8 bits, or the shadows band.
        ImageFormat::Jpeg | ImageFormat::WebP if !space.is_linear() => Colours::Tagged,
        _ => Colours::Converted,
    }
}

/// Write the document. `.ora` keeps layers; everything else is flattened.
/// Returns what was done about the colour space and the bits per channel,
/// when that is worth telling.
///
/// The file is put together beside the one it replaces, so a save that fails
/// cannot destroy the previous version.
pub fn save(doc: &Document, path: &Path) -> Result<Option<String>, String> {
    save_as(doc, path, QUALITY)
}

/// How good a JPEG is if nothing else is asked for.
pub const QUALITY: u8 = 92;

/// The same with the quality of a JPEG, from 1 to 100.
pub fn save_as(doc: &Document, path: &Path, quality: u8) -> Result<Option<String>, String> {
    crate::files::replace(path, |part| {
        let note = write_image(doc, path, part, quality)?;
        if let Some(ppi) = doc.state.ppi.filter(|_| !keeps_layers(path)) {
            crate::paper::stamp_file(part, ppi).map_err(|e| e.to_string())?;
        }
        Ok(note)
    })
}

/// Write the document to `file`, in the format that `path` asks for.
fn write_image(doc: &Document, path: &Path, file: &Path, quality: u8) -> Result<Option<String>, String> {
    if keeps_layers(path) {
        return save_ora(doc, file).map(|()| None);
    }
    if extension(path) == DRAWING_EXTENSION {
        let (text, note) = crate::svg::write(doc, &encode_picture)?;
        std::fs::write(file, text).map_err(|e| e.to_string())?;
        return Ok(note);
    }
    if extension(path) == PHOTOSHOP_EXTENSION {
        let (bytes, note) = crate::psd::write(doc)?;
        std::fs::write(file, bytes).map_err(|e| e.to_string())?;
        return Ok(note);
    }
    if extension(path) == KRITA_EXTENSION {
        let [whole, small] = looks_of(doc)?;
        let (bytes, note) = crate::kra_write::write(doc, [&whole, &small])?;
        std::fs::write(file, bytes).map_err(|e| e.to_string())?;
        return Ok(note);
    }
    if extension(path) == GIMP_EXTENSION {
        let (bytes, note) = crate::xcf_write::write(doc)?;
        std::fs::write(file, bytes).map_err(|e| e.to_string())?;
        return Ok(note);
    }
    let format = ImageFormat::from_path(path).map_err(|_| format!("unknown image type “.{}”", extension(path)))?;
    if format == ImageFormat::Gif && doc.state.animated() {
        let count = crate::export::gif(&doc.state, &Default::default(), file)?;
        return Ok(Some(format!("all {count} frames")));
    }
    let (w, h) = (doc.width() as u32, doc.height() as u32);
    let space = &doc.state.space;
    let colours = colours_for(space, format);
    let mut flat = flatten_to_layer(doc.source());
    if colours == Colours::Converted
        && let Some(convert) = space.to_srgb()
    {
        flat = convert.layer(&flat);
    }
    if format == ImageFormat::Png
        && colours == Colours::Plain
        && let Some(png) = doc.state.indexed.as_ref().and_then(|i| indexed::png_with_palette(&flat, i, space))
    {
        std::fs::write(file, png).map_err(|e| e.to_string())?;
        return Ok(Some("with its palette".to_owned()));
    }
    let deep = doc.saves_deep() && holds_deep(format);
    let icc = (colours == Colours::Tagged).then(|| space.icc().to_vec());
    let create = || std::fs::File::create(file).map(std::io::BufWriter::new).map_err(|e| e.to_string());
    let (pixels, color) = if deep {
        (layer_rgba16(&flat, doc.bounds()), ExtendedColorType::Rgba16)
    } else {
        (layer_rgba8(&flat, doc.bounds()), ExtendedColorType::Rgba8)
    };

    /// Encode with a profile if there is one to embed.
    fn write(
        mut encoder: impl ImageEncoder,
        icc: Option<Vec<u8>>,
        pixels: &[u8],
        w: u32,
        h: u32,
        color: ExtendedColorType,
    ) -> Result<(), String> {
        if let Some(icc) = icc {
            encoder.set_icc_profile(icc).map_err(|e| e.to_string())?;
        }
        encoder.write_image(pixels, w, h, color).map_err(|e| e.to_string())
    }
    match format {
        ImageFormat::Jpeg => {
            // No transparency in JPEG: put the image on white.
            let rgb: Vec<u8> = pixels
                .chunks_exact(4)
                .flat_map(|p| {
                    let a = p[3] as u32;
                    let over = |c: u8| ((c as u32 * a + 255 * (255 - a) + 127) / 255) as u8;
                    [over(p[0]), over(p[1]), over(p[2])]
                })
                .collect();
            write(image::codecs::jpeg::JpegEncoder::new_with_quality(create()?, quality), icc, &rgb, w, h, ExtendedColorType::Rgb8)?;
        }
        ImageFormat::Png => write(image::codecs::png::PngEncoder::new(create()?), icc, &pixels, w, h, color)?,
        ImageFormat::Tiff => write(image::codecs::tiff::TiffEncoder::new(create()?), icc, &pixels, w, h, color)?,
        ImageFormat::WebP => write(image::codecs::webp::WebPEncoder::new_lossless(create()?), icc, &pixels, w, h, color)?,
        ImageFormat::Tga => std::fs::write(file, tga(&pixels, w, h)?).map_err(|e| e.to_string())?,
        _ => {
            image::save_buffer_with_format(file, &pixels, w, h, color, format).map_err(|e| e.to_string())?;
        }
    }
    let mut notes = Vec::new();
    match colours {
        Colours::Plain => {}
        Colours::Tagged => notes.push(format!("in {}, with its profile", space.name())),
        Colours::Converted => notes.push(format!("converted from {} to sRGB", space.name())),
    }
    // Sixteen bits were asked for and this is not a file that holds them.
    if doc.state.deep && !deep {
        notes.push(format!("at 8 bits per channel, all a .{} file holds", extension(path)));
    }
    Ok((!notes.is_empty()).then(|| notes.join(", ")))
}

/// A picture as a TGA file, packed by runs. None of them goes on into the next
/// row, which not all programs could read.
fn tga(rgba: &[u8], w: u32, h: u32) -> Result<Vec<u8>, String> {
    let size = |v: u32| u16::try_from(v).map(u16::to_le_bytes).map_err(|_| "a .tga file holds no more than 65535 pixels a side".to_owned());
    let ([w0, w1], [h0, h1]) = (size(w)?, size(h)?);
    // Colours in runs, no palette, 32 bits a pixel of which 8 are alpha, and
    // the uppermost row first.
    let mut out = vec![0, 0, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, w0, w1, h0, h1, 32, 0x28];
    for row in rgba.chunks_exact(w as usize * 4) {
        let row: Vec<[u8; 4]> = row.chunks_exact(4).map(|p| [p[2], p[1], p[0], p[3]]).collect();
        let mut rest = row.as_slice();
        while let Some(first) = rest.first() {
            let run = rest.iter().take(128).take_while(|p| *p == first).count();
            if run > 1 {
                out.push(127 + run as u8);
                out.extend(first);
                rest = &rest[run..];
            } else {
                // As they are, up to where two are the same.
                let n = rest.windows(2).take(127).take_while(|p| p[0] != p[1]).count();
                let n = if n + 1 == rest.len().min(128) { n + 1 } else { n };
                out.push(n as u8 - 1);
                out.extend(rest[..n].as_flattened());
                rest = &rest[n..];
            }
        }
    }
    Ok(out)
}

/// Write a picture that is in sRGB as an 8-bit PNG, with a palette if it
/// keeps to one.
pub fn write_png(pixels: &TileLayer, indexed: Option<&Indexed>, path: &Path) -> Result<(), String> {
    if let Some(png) = indexed.and_then(|i| indexed::png_with_palette(pixels, i, &ColorSpace::srgb())) {
        return crate::files::replace_with(path, &png);
    }
    let (w, h) = (pixels.width() as u32, pixels.height() as u32);
    let png = encode_png(&layer_rgba8(pixels, pixels.bounds()), w, h, ExtendedColorType::Rgba8, None)?;
    crate::files::replace_with(path, &png)
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The flattened image and a small one, for viewers and file managers: these
/// are in sRGB whatever the layers are in.
fn looks_of(doc: &Document) -> Result<[Vec<u8>; 2], String> {
    let st = &doc.state;
    let (w, h) = (st.width as u32, st.height as u32);
    let mut flat = flatten_to_layer(doc.source());
    if let Some(convert) = st.space.to_srgb() {
        flat = convert.layer(&flat);
    }
    let merged = layer_rgba8(&flat, doc.bounds());
    let whole = encode_png(&merged, w, h, ExtendedColorType::Rgba8, None)?;
    let scale = (256.0 / w.max(h) as f32).min(1.0);
    let (tw, th) = (((w as f32 * scale) as u32).max(1), ((h as f32 * scale) as u32).max(1));
    let merged = image::RgbaImage::from_raw(w, h, merged).ok_or("internal error: bad buffer size")?;
    let small = image::imageops::thumbnail(&merged, tw, th);
    Ok([whole, encode_png(small.as_raw(), tw, th, ExtendedColorType::Rgba8, None)?])
}

fn save_ora(doc: &Document, path: &Path) -> Result<(), String> {
    use zip::write::SimpleFileOptions;
    let st = &doc.state;
    let err = |e: zip::result::ZipError| e.to_string();
    let io = |e: std::io::Error| e.to_string();
    let file = std::fs::File::create(path).map_err(io)?;
    let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(file));
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);

    // The mimetype entry must come first and be uncompressed.
    zip.start_file("mimetype", stored).map_err(err)?;
    zip.write_all(b"image/openraster").map_err(io)?;

    // A picture goes in as a PNG of the part that has anything on it: at
    // 16 bits per channel if the image keeps them, and colours outside
    // sRGB with their profile.
    let deep = doc.saves_deep();
    type Zip = zip::ZipWriter<std::io::BufWriter<std::fs::File>>;
    let picture = |zip: &mut Zip, name: &str, pixels: &TileLayer, colours: bool| -> Result<IRect, String> {
        let mut rect = pixels.content_bounds();
        if rect.is_empty() {
            rect = IRect::new(0, 0, 1, 1);
        }
        let (lw, lh) = (rect.width() as u32, rect.height() as u32);
        let icc = (colours && !st.space.is_srgb()).then(|| st.space.icc());
        let png = if deep {
            encode_png(&layer_rgba16(pixels, rect), lw, lh, ExtendedColorType::Rgba16, icc)?
        } else {
            encode_png(&layer_rgba8(pixels, rect), lw, lh, ExtendedColorType::Rgba8, icc)?
        };
        // PNG data is already compressed.
        zip.start_file(name, stored).map_err(err)?;
        zip.write_all(&png).map_err(io)?;
        Ok(rect)
    };

    let mut shapes: Vec<(String, Vec<u8>)> = Vec::new();
    let mut extras =
        Extras { frames: st.frames.iter().map(|f| f.duration).collect(), frame: st.frame, tags: st.tags.clone(), ..Default::default() };
    for (n, set) in st.tilesets.iter().enumerate() {
        let src = format!("data/tiles{n}.png");
        // The sheet goes in whole, so that every tile is where it should be.
        zip.start_file(src.as_str(), stored).map_err(err)?;
        let sheet = set.sheet(set.sheet_columns());
        let icc = (!st.space.is_srgb()).then(|| st.space.icc());
        let (pixels, colour) = if deep {
            (layer_rgba16(&sheet, sheet.bounds()), ExtendedColorType::Rgba16)
        } else {
            (layer_rgba8(&sheet, sheet.bounds()), ExtendedColorType::Rgba8)
        };
        zip.write_all(&encode_png(&pixels, sheet.width() as u32, sheet.height() as u32, colour, icc)?).map_err(io)?;
        extras.tilesets.push(SavedTiles {
            id: set.id,
            name: set.name.clone(),
            w: set.w,
            h: set.h,
            grid: set.grid,
            count: set.tiles.len(),
            src,
            terrains: set.terrains.clone(),
            grounds: set.grounds.clone(),
        });
    }
    if let Some(indexed) = &st.indexed {
        let saved = |p: &Palette| SavedPalette { name: p.name.clone(), colours: p.colors.iter().map(|c| c.hex()).collect() };
        extras.palettes = indexed.variants.iter().map(saved).collect();
        (extras.palette, extras.deep) = (indexed.current, Some(st.deep));
    }
    for (n, sound) in st.sounds.iter().enumerate() {
        let src = format!("data/sound{n}.{}", sound.clip.ending);
        // Most of them are packed already.
        zip.start_file(src.as_str(), stored).map_err(err)?;
        zip.write_all(&sound.clip.bytes).map_err(io)?;
        let Sound { name, from, skip, volume, muted, .. } = sound.clone();
        extras.sounds.push(SavedSound { name, src, from, skip, volume, muted });
    }
    extras.rulers.clone_from(&st.rulers);
    if let Some(recording) = &doc.recording {
        let src = "data/timelapse.webm".to_owned();
        zip.start_file(src.as_str(), stored).map_err(err)?;
        zip.write_all(&recording.file()).map_err(io)?;
        extras.timelapse = Some((src, recording.on));
    }
    let has_extras = st.animated()
        || !st.sounds.is_empty()
        || !st.tilesets.is_empty()
        || st.indexed.is_some()
        || !st.rulers.is_empty()
        || !st.kept.is_empty()
        || extras.timelapse.is_some();
    let mut picture = |name: &str, pixels: &TileLayer, colours: bool| picture(&mut zip, name, pixels, colours);
    for (n, kept) in st.kept.iter().enumerate() {
        // White, as opaque as it is selected: no colour that could change.
        let mut pixels = TileLayer::new(st.width, st.height);
        crate::selection::fill(&mut pixels, &kept.area, Rgba::WHITE, false);
        let src = format!("data/selection{n}.png");
        let rect = picture(&src, &pixels, false)?;
        extras.kept.push((kept.name.clone(), src, rect.x0, rect.y0));
    }
    for (index, layer) in st.layers.iter().enumerate() {
        let mut saved = SavedLayer { map: layer.map.as_ref().map(|m| SavedMap::of(m)), cels: Vec::new() };
        for (n, cel) in layer.cels.iter().enumerate() {
            let mut out = SavedCel { link: cel.link, ..Default::default() };
            if layer.cels[..n].iter().all(|c| c.link != cel.link) && cel.link != layer.link(st.frame) {
                if !cel.pixels.is_blank() {
                    let name = format!("data/layer{index}-frame{n}.png");
                    let rect = picture(&name, &cel.pixels, true)?;
                    (out.src, out.x, out.y) = (Some(name), rect.x0, rect.y0);
                }
                out.vector = cel.vector.as_ref().map(|v| (**v).clone());
                out.map = cel.map.as_ref().map(|m| SavedMap::of(m));
            }
            saved.cels.push(out);
        }
        extras.layers.push(saved);
    }
    let mut stack = String::new();
    stack.push_str("<?xml version='1.0' encoding='UTF-8'?>\n");
    let link = if has_extras { " specks-extras=\"data/specks.json\"" } else { "" };
    let (across, own) = st.ppi.map_or((72, String::new()), |v| (v.round() as u32, format!(" specks-ppi=\"{v}\"")));
    stack.push_str(&format!(
        "<image version=\"0.0.3\" w=\"{}\" h=\"{}\" xres=\"{across}\" yres=\"{across}\"{own}{link}>\n  <stack>\n",
        st.width, st.height
    ));
    // How many groups are open as the rows go by, top first.
    let mut open = 0;
    let close = |stack: &mut String, open: &mut u8, to: u8| {
        while *open > to {
            *open -= 1;
            stack.push_str(&format!("{}</stack>\n", "  ".repeat(*open as usize + 2)));
        }
    };
    for (index, layer) in st.layers.iter().enumerate().rev() {
        close(&mut stack, &mut open, layer.depth);
        let mut attrs = format!(
            "name=\"{}\" visibility=\"{}\" opacity=\"{:.4}\" composite-op=\"{}\"",
            xml_escape(&layer.name),
            if layer.visible { "visible" } else { "hidden" },
            layer.opacity,
            layer.blend.svg_name(),
        );
        if let Some(group) = layer.group {
            attrs.push_str(if group.isolate { " isolation=\"isolate\"" } else { " isolation=\"auto\"" });
        } else {
            let name = format!("data/layer{index}.png");
            let rect = picture(&name, &layer.pixels, true)?;
            attrs.push_str(&format!(" src=\"{name}\" x=\"{}\" y=\"{}\"", rect.x0, rect.y0));
        }
        // OpenRaster has no shapes either. Other programs get the layer
        // as the paint it is; Specks reads the shapes back from beside it.
        if let Some(vector) = &layer.vector {
            let name = format!("data/layer{index}.json");
            shapes.push((name.clone(), serde_json::to_vec(vector.as_ref()).map_err(|e| e.to_string())?));
            attrs.push_str(&format!(" specks-vector-src=\"{name}\""));
        }
        if layer.alpha_lock {
            attrs.push_str(" alpha-lock=\"true\"");
        }
        if layer.locked {
            attrs.push_str(" edit-locked=\"true\"");
        }
        if layer.label != 0 {
            attrs.push_str(&format!(" specks-label=\"{}\"", layer.label));
        }
        if layer.still {
            attrs.push_str(" specks-still=\"true\"");
        }
        // Nor has it adjustments or clipping: what has no paint is there as
        // a layer with nothing on it.
        if let Some(effect) = &layer.adjust {
            let text = serde_json::to_string(effect).map_err(|e| e.to_string())?;
            attrs.push_str(&format!(" specks-adjust=\"{}\"", xml_escape(&text)));
        }
        if layer.clip {
            attrs.push_str(" specks-clip=\"true\"");
        }
        if let Some(style) = &layer.style {
            let text = serde_json::to_string(style.as_ref()).map_err(|e| e.to_string())?;
            attrs.push_str(&format!(" specks-effects=\"{}\"", xml_escape(&text)));
        }
        if let Some(live) = &layer.live {
            let text = serde_json::to_string(live.as_ref()).map_err(|e| e.to_string())?;
            attrs.push_str(&format!(" specks-filters=\"{}\"", xml_escape(&text)));
        }
        if index == st.active {
            attrs.push_str(" selected=\"true\"");
        }
        // OpenRaster has no masks. Other programs pass these by and show
        // the layer whole; the flattened picture in the file is right.
        if let Some(mask) = &layer.mask {
            let name = format!("data/layer{index}-mask.png");
            let rect = picture(&name, &mask.pixels, false)?;
            attrs.push_str(&format!(" specks-mask-src=\"{name}\" specks-mask-x=\"{}\" specks-mask-y=\"{}\"", rect.x0, rect.y0));
            attrs.push_str(if mask.on { " specks-mask=\"on\"" } else { " specks-mask=\"off\"" });
        }
        let indent = "  ".repeat(open as usize + 2);
        if layer.group.is_some() {
            stack.push_str(&format!("{indent}<stack {attrs}>\n"));
            open += 1;
        } else {
            stack.push_str(&format!("{indent}<layer {attrs} />\n"));
        }
    }
    if has_extras {
        shapes.push(("data/specks.json".to_owned(), serde_json::to_vec(&extras).map_err(|e| e.to_string())?));
    }
    close(&mut stack, &mut open, 0);
    stack.push_str("  </stack>\n</image>\n");
    zip.start_file("stack.xml", SimpleFileOptions::default()).map_err(err)?;
    zip.write_all(stack.as_bytes()).map_err(io)?;
    for (name, shapes) in &shapes {
        zip.start_file(name.as_str(), SimpleFileOptions::default()).map_err(err)?;
        zip.write_all(shapes).map_err(io)?;
    }

    let [whole, small] = looks_of(doc)?;
    for (name, png) in [("mergedimage.png", whole), ("Thumbnails/thumbnail.png", small)] {
        zip.start_file(name, stored).map_err(err)?;
        zip.write_all(&png).map_err(io)?;
    }

    zip.finish().map_err(err)?.flush().map_err(io)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composite::flatten_rgba8;
    use crate::document::mask_cover;
    use crate::ground::Kind;
    use crate::selection::{SelectOp, Selection};

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("specks-io-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    /// A document with three layers that exercise every stored property.
    fn sample() -> Document {
        let mut doc = Document::new(1, "sample", 150, 100, Some(Rgba::WHITE));
        doc.active_layer_mut().pixels.fill_rect(IRect::new(70, 10, 130, 60), Rgba::rgb(1.0, 0.0, 0.0).to_px());
        doc.active_layer_mut().name = "Red <&> \"quoted\"".to_owned();
        doc.add_layer();
        let top = doc.active_layer_mut();
        top.pixels.fill_rect(IRect::new(20, 30, 90, 90), Rgba { r: 0.0, g: 0.0, b: 1.0, a: 0.5 }.to_px());
        top.opacity = 0.75;
        top.blend = BlendMode::Multiply;
        top.alpha_lock = true;
        doc.add_layer();
        doc.active_layer_mut().visible = false;
        doc.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 150, 100), Rgba::BLACK.to_px());
        doc.state.active = 1;
        doc
    }

    #[test]
    fn openraster_keeps_a_palette_with_its_variants() {
        let mut d = Document::new(1, "t", 8, 8, None);
        let rgb = |hex| Rgba::parse_hex(hex).unwrap();
        d.target_mut().put(1, 1, rgb("#ff0000").to_px());
        d.target_mut().put(2, 1, rgb("#00ff00").to_px());
        d.index_colours("Day", &[rgb("#ff0000"), rgb("#00ff00")], crate::pixel::Reduce::Nearest);
        // Two colours that look the same are still two when read back.
        d.add_variant("Night", Some(&[rgb("#202020"), rgb("#202020")]));
        let path = scratch("indexed.ora");
        save(&d, &path).unwrap();
        let mut back = load(&path, 2).unwrap();
        assert_eq!(back.state.indexed, d.state.indexed);
        assert!(!back.state.deep);
        assert!(back.show_variant(0));
        assert_eq!(back.target().get(1, 1), rgb("#ff0000").to_px());
        assert_eq!(back.target().get(2, 1), rgb("#00ff00").to_px());
    }

    #[test]
    fn openraster_keeps_layer_effects() {
        use crate::looks::{Look, LookKind, Style};
        let mut doc = Document::new(1, "t", 64, 48, Some(Rgba::WHITE));
        let looks = LookKind::ALL.map(|k| Look { spread: 0.3, colour: Rgba::from_u8(12, 200, 99), ..Look::new(k) }).to_vec();
        let style = Style { looks, fill: 0.5, on: false };
        doc.set_style(style.clone());
        let filters = vec![crate::live::LiveFilter { much: 0.4, ..crate::live::LiveFilter::new(Effect::Blur { radius: 2.5 }) }];
        doc.set_live(filters.clone());
        let path = std::env::temp_dir().join(format!("specks-effects-{}.ora", std::process::id()));
        save(&doc, &path).unwrap();
        let back = load(&path, 2).unwrap();
        std::fs::remove_file(&path).ok();
        let kept: Vec<_> = back.state.layers.iter().map(|l| l.style.as_deref().cloned()).collect();
        assert_eq!(kept, [None, Some(style)]);
        assert_eq!(back.active_layer().live.as_ref().unwrap().list, filters);
    }

    #[test]
    fn openraster_keeps_adjustments_and_clipping() {
        let mut doc = Document::new(1, "t", 40, 30, Some(Rgba::WHITE));
        doc.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 20, 30), Rgba::rgb(0.2, 0.4, 0.6).to_px());
        let effect = Effect::HueSaturation { hue: 40.0, saturation: -0.5, lightness: 0.125 };
        doc.add_adjustment(effect.clone());
        doc.toggle_clip();
        doc.add_adjustment(Effect::Invert);
        doc.add_mask();
        let path = std::env::temp_dir().join(format!("specks-adjust-{}.ora", std::process::id()));
        save(&doc, &path).unwrap();
        let back = load(&path, 2).unwrap();
        let rows: Vec<_> = back.state.layers.iter().map(|l| (l.adjust.clone(), l.clip, l.mask.is_some())).collect();
        assert_eq!(rows, [(None, false, false), (None, false, false), (Some(effect), true, false), (Some(Effect::Invert), false, true)]);
        for x in [5, 30] {
            assert_eq!(flatten_to_layer(back.source()).get(x, 5), flatten_to_layer(doc.source()).get(x, 5));
        }
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn openraster_keeps_frames_tags_and_tiles() {
        use crate::anim::Direction;
        let red = Rgba::rgb(1.0, 0.0, 0.0).to_px();
        let blue = Rgba::rgb(0.0, 0.0, 1.0).to_px();
        let mut doc = Document::new(1, "moving", 40, 24, None);
        // A layer that is drawn anew in frames 1 and 3; 2 is linked to 1.
        doc.active_layer_mut().pixels.put(3, 4, red);
        doc.add_frame(true);
        doc.link_cels(0, 0..=1);
        doc.add_frame(false);
        doc.active_layer_mut().pixels.put(30, 20, blue);
        doc.set_duration(2..=2, 250);
        let clip = Clip::read(crate::sound::tests::wav(8000, 1, &[100; 800]), "wav").unwrap();
        doc.add_sound("beep".to_owned(), Arc::new(clip), 2);
        doc.state.sounds[0].volume = 0.25;
        doc.state.tags.push(Tag { name: "all".to_owned(), from: 0, to: 2, direction: Direction::PingPong });
        // A still background of tiles, the last of them blank, another set
        // of the same tiles that nothing uses, and shapes.
        let tiles: Vec<Arc<[Px]>> = vec![vec![red; 64].into(), vec![blue; 64].into(), vec![[0; 4]; 64].into()];
        let joined = Terrain { name: "wall".to_owned(), joins: [(0, 7)].into() };
        doc.add_tilemap(Err(Tileset {
            id: 0,
            name: "bricks".to_owned(),
            w: 8,
            h: 8,
            grid: None,
            tiles: tiles.clone(),
            terrains: vec![joined],
            grounds: vec![Ground {
                name: "floor".to_owned(),
                kinds: vec![Kind { name: "sand".to_owned(), colour: [9, 8, 7] }],
                tiles: [(1, [0, 1, 0, 0, 0, 1, 0, 1])].into(),
            }],
        }));
        doc.import_tileset(Tileset {
            id: 0,
            name: "spare".to_owned(),
            w: 8,
            h: 8,
            grid: None,
            tiles,
            terrains: Vec::new(),
            grounds: Vec::new(),
        });
        doc.checkpoint("tiles");
        doc.set_cells(&[(0, 0, Cell::of(1)), (4, 2, Cell::of(0).flipped(true)), (1, 1, Cell::of(2))]);
        doc.go_to_frame(0);
        doc.checkpoint("tiles");
        doc.set_cells(&[(2, 2, Cell::of(0))]);
        doc.add_layer();
        let background = doc.state.active;
        doc.active_layer_mut().pixels.put(0, 0, blue);
        doc.set_still(background, true);
        doc.go_to_frame(1);

        let path = scratch("moving.ora");
        save(&doc, &path).unwrap();
        let mut back = load(&path, 2).unwrap();
        std::fs::remove_file(&path).ok();
        assert_eq!((back.state.frames.len(), back.state.frame), (3, 1));
        assert_eq!(back.state.frames[2].duration, 250);
        assert!(back.state.tags == doc.state.tags);
        let (a, b) = (&doc.state.sounds[0], &back.state.sounds[0]);
        assert_eq!((&a.name, a.from, a.volume, &a.clip.bytes), (&b.name, b.from, b.volume, &b.clip.bytes));
        assert_eq!(b.length(), 0.1);
        assert_eq!(back.state.tilesets.iter().map(|t| (t.name.as_str(), t.tiles.len())).collect::<Vec<_>>(), [("bricks", 3), ("spare", 3)]);
        for n in 0..3 {
            for d in [&mut doc, &mut back] {
                d.go_to_frame(n);
            }
            for (a, b) in doc.state.layers.iter().zip(&back.state.layers) {
                assert_eq!(a.pixels.to_rgba8(), b.pixels.to_rgba8(), "{} in frame {n}", a.name);
                assert_eq!(a.still, b.still);
                assert_eq!(a.map.as_ref().map(|m| m.cells.clone()), b.map.as_ref().map(|m| m.cells.clone()), "frame {n}");
            }
        }
        let first = &back.state.layers[0];
        assert!(first.link(0) == first.link(1) && first.link(1) != first.link(2));
        // The maps read still follow their tiles.
        let set = back.state.tilesets[0].id;
        assert!(back.state.layers.iter().filter_map(|l| l.map.as_ref()).all(|m| m.tileset == set));
        assert!(!back.is_modified());
    }

    #[test]
    fn maps_of_hexagons_come_back_with_their_rows_where_they_were() {
        use crate::grid::Lean;
        let grid = Grid { cell: [8, 7], lean: Lean::Rows(3) };
        let mut doc = Document::new(1, "hex", 40, 30, None);
        let tiles = vec![vec![[65535, 0, 0, 65535]; 8 * 9].into()];
        doc.add_tilemap(Err(Tileset { tiles, ..Tileset::empty(8, 9, Some(grid)) }));
        doc.checkpoint("cells");
        doc.set_cells(&[(1, 1, Cell::of(0)), (2, 2, Cell::of(0))]);
        // Moved by parts of a row, now these rows and now those are the ones
        // pushed along.
        let mut ways = Vec::new();
        let path = scratch("hexagons.ora");
        for _ in 0..4 {
            let map = doc.active_map().unwrap().0.clone();
            doc.checkpoint("move");
            doc.shift_map(&map, 1, 3);
            ways.push(doc.active_map().unwrap().0.pushed);
            save(&doc, &path).unwrap();
            let back = load(&path, 2).unwrap();
            let ((was, _), (now, set)) = (doc.active_map().unwrap(), back.active_map().unwrap());
            assert_eq!((now.laid, set.grid, set.h), (was.laid, Some(grid), 9));
            assert_eq!(now.cells, was.cells);
            assert_eq!(back.active_layer().pixels.to_rgba8(), doc.active_layer().pixels.to_rgba8());
        }
        assert!(ways.contains(&true) && ways.contains(&false));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn files_from_before_the_new_name_still_open_whole() {
        let mut doc = Document::new(1, "old", 32, 16, None);
        doc.active_layer_mut().pixels.put(3, 4, [65535; 4]);
        doc.add_frame(true);
        doc.add_mask();
        doc.add_vector_layer();
        doc.active_layer_mut().blend = BlendMode::Subtract;
        let (path, old) = (scratch("named-new.ora"), scratch("named-old.ora"));
        save(&doc, &path).unwrap();
        // The same file the way it was written then.
        let mut from = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let mut to = zip::ZipWriter::new(std::fs::File::create(&old).unwrap());
        for i in 0..from.len() {
            let mut entry = from.by_index(i).unwrap();
            let name = entry.name().unwrap().replace("specks", "daub");
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            if name.ends_with("xml") {
                bytes = String::from_utf8(bytes).unwrap().replace("specks", "daub").into_bytes();
            }
            to.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            to.write_all(&bytes).unwrap();
        }
        to.finish().unwrap();
        let back = load(&old, 2).unwrap();
        assert_eq!(back.state.frames.len(), 2);
        assert!(back.state.layers[0].mask.is_some() && back.state.layers[1].vector.is_some());
        assert_eq!(back.state.layers[1].blend, BlendMode::Subtract);
        for path in [path, old] {
            std::fs::remove_file(path).ok();
        }
    }

    #[test]
    fn extras_that_make_no_sense_are_passed_over() {
        // A map for a set that is not there, and frames without cels.
        let mut doc = Document::new(1, "odd", 16, 16, None);
        doc.active_layer_mut().pixels.put(1, 1, [65535; 4]);
        let map = SavedMap { tileset: 9, origin: [0, 0], pushed: false, cols: 1000, rows: 1000, cells: vec![1] };
        let layers = vec![SavedLayer { map: Some(map), cels: Vec::new() }];
        let tags = vec![Tag { name: "far".to_owned(), from: 5, to: 9, direction: Default::default() }];
        load_extras(&mut doc, Extras { frames: vec![0, 100], frame: 7, tags, layers, ..Default::default() }, |_, _, _, _| {
            Err("no".to_owned())
        })
        .unwrap();
        assert_eq!((doc.state.frames.len(), doc.state.frame, doc.state.tags.len()), (2, 1, 0));
        assert!(doc.active_layer().map.is_none() && doc.active_layer().cels.len() == 2);
        assert_eq!(doc.active_layer().pixels.get(1, 1), [65535; 4]);
        // Tiles of no size at all are an error.
        let set = SavedTiles {
            id: 1,
            name: "t".to_owned(),
            w: 0,
            h: 8,
            grid: None,
            count: 1,
            src: String::new(),
            terrains: Vec::new(),
            grounds: Vec::new(),
        };
        assert!(load_extras(&mut doc, Extras { tilesets: vec![set], ..Default::default() }, |_, _, _, _| Err("no".to_owned())).is_err());
    }

    #[test]
    fn rulers_come_back() {
        let mut doc = Document::new(1, "r", 60, 40, None);
        doc.state.rulers = crate::rulers::Layout::TwoPoints.rulers(60, 40);
        doc.state.rulers.push(Ruler::oval(eframe::egui::vec2(3.0, 4.0), eframe::egui::vec2(20.0, 30.0)));
        let path = scratch("rulers.ora");
        save(&doc, &path).unwrap();
        let mut back = load(&path, 2).unwrap();
        assert_eq!(back.state.rulers, doc.state.rulers);
        // They turn along with the image, and back.
        back.rotate_quarter(true);
        assert_ne!(back.state.rulers, doc.state.rulers);
        back.rotate_quarter(false);
        assert_eq!(back.state.rulers, doc.state.rulers);
    }

    #[test]
    fn kept_selections_locks_and_labels_come_back() {
        let space = ColorSpace::standard(colorspace::Standard::AdobeRgb);
        let mut doc = Document::new_in(1, "k", 60, 40, None, space);
        doc.set_selection(Some(Selection::from_fn(60, 40, IRect::new(10, 5, 30, 20), |x, _| (x * 8) as u8)), "Select");
        assert!(doc.keep_selection("Soft & wide"));
        doc.toggle_lock();
        doc.set_label(3);
        let path = scratch("kept.ora");
        save(&doc, &path).unwrap();
        let back = load(&path, 2).unwrap();
        assert_eq!(back.state.kept[0].name, "Soft & wide");
        for x in [9, 10, 20, 29, 30] {
            assert_eq!(back.state.kept[0].area.get(x, 10), doc.state.kept[0].area.get(x, 10), "at {x}");
        }
        assert_eq!((back.active_layer().locked, back.active_layer().label), (true, 3));
    }

    #[test]
    fn openraster_round_trip_keeps_layers() {
        let doc = sample();
        let path = scratch("round.ora");
        save(&doc, &path).unwrap();
        let back = load(&path, 2).unwrap();
        assert_eq!((back.width(), back.height()), (150, 100));
        assert_eq!(back.state.layers.len(), 4);
        assert_eq!(back.state.active, 1);
        assert!(!back.is_modified());
        assert_eq!(back.path.as_deref(), Some(path.as_path()));
        for (a, b) in doc.state.layers.iter().zip(&back.state.layers) {
            assert_eq!(a.name, b.name);
            assert_eq!(a.visible, b.visible);
            assert!((a.opacity - b.opacity).abs() < 1e-3);
            assert_eq!(a.blend, b.blend);
            assert_eq!(a.alpha_lock, b.alpha_lock);
        }
        // Pixels survive to 8-bit precision, so the flattened results agree.
        assert_eq!(flatten_rgba8(doc.source()), flatten_rgba8(back.source()));

        // The archive is laid out the way other programs expect.
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(zip.by_index(0).unwrap().name().unwrap(), "mimetype");
        assert_eq!(zip.by_index(0).unwrap().compression(), zip::CompressionMethod::Stored);
        for name in ["stack.xml", "mergedimage.png", "Thumbnails/thumbnail.png", "data/layer0.png"] {
            assert!(zip.by_name(name).is_ok(), "{name}");
        }
        // Layers are cropped to their content.
        let mut png = Vec::new();
        zip.by_name("data/layer1.png").unwrap().read_to_end(&mut png).unwrap();
        let img = image::load_from_memory(&png).unwrap();
        assert_eq!((img.width(), img.height()), (60, 50));
    }

    #[test]
    fn reads_stacks_written_by_other_programs() {
        // Nested groups, a hidden group, missing optional attributes.
        let path = scratch("foreign.ora");
        let png = encode_png(&[255, 0, 0, 255].repeat(4), 2, 2, ExtendedColorType::Rgba8, None).unwrap();
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let opt = zip::write::SimpleFileOptions::default();
        zip.start_file("mimetype", opt).unwrap();
        zip.write_all(b"image/openraster").unwrap();
        zip.start_file("stack.xml", opt).unwrap();
        zip.write_all(
            br#"<?xml version="1.0"?>
<image w="8" h="8"><stack>
  <stack opacity="0.5" name="group">
    <layer name="in group" src="data/a.png" x="3" y="4" composite-op="svg:screen"/>
  </stack>
  <stack visibility="hidden"><layer name="hidden" src="data/a.png"/></stack>
  <layer name="base" src="data/a.png" x="-1" y="-1"/>
</stack></image>"#,
        )
        .unwrap();
        zip.start_file("data/a.png", opt).unwrap();
        zip.write_all(&png).unwrap();
        zip.finish().unwrap();

        let doc = load(&path, 1).unwrap();
        let names: Vec<_> = doc.state.layers.iter().map(|l| (l.name.as_str(), l.depth, l.group.is_some())).collect();
        assert_eq!(names, [("base", 0, false), ("hidden", 1, false), ("Group", 0, true), ("in group", 1, false), ("group", 0, true)]);
        // What a stack says stays with the stack: its layers keep their own.
        let (inside, group) = (&doc.state.layers[3], &doc.state.layers[4]);
        assert_eq!((inside.opacity, inside.blend, inside.visible), (1.0, BlendMode::Screen, true));
        assert_eq!((group.opacity, group.group), (0.5, Some(Group { isolate: true, folded: false })));
        assert!(doc.state.layers[1].visible && !doc.state.layers[2].visible && !doc.state.shown(1));
        assert_eq!(inside.pixels.content_bounds(), IRect::new(3, 4, 5, 6));
        // A layer hanging off the canvas is clipped, not rejected.
        assert_eq!(doc.state.layers[0].pixels.content_bounds(), IRect::new(0, 0, 1, 1));
        // The group shows at half strength; the hidden one not at all.
        let px = flatten_rgba8(doc.source());
        assert_eq!(px[(4 * 8 + 3) * 4..][..4], [255, 0, 0, 128]);
        assert_eq!(px[(8 + 1) * 4..][..4], [0, 0, 0, 0]);
    }

    #[test]
    fn openraster_keeps_a_layers_shapes() {
        use crate::text::TextOptions;
        use crate::vector::balloon::{Balloon, Form, Tail};
        use crate::vector::{Affine, Along, Kind, Path as Outline, Style, TextObject};
        use eframe::egui::vec2;
        let mut doc = Document::new(1, "t", 120, 80, Some(Rgba::WHITE));
        doc.add_vector_layer();
        let id = doc.active_layer().id;
        doc.edit_vector(id, "draw", |v| {
            let style = Style::new(Some(Rgba::rgb(1.0, 0.0, 0.0)), Some(Rgba::BLACK), 3.0);
            let oval = v.add(Kind::Path(Outline::ellipse(vec2(10.0, 10.0), vec2(70.0, 50.0))), style, Affine::translate(vec2(20.0, 5.0)));
            // Text that stays text: set straight, and set round the oval.
            let options = TextOptions { size: 14.0, ..TextOptions::default() };
            let ink = Style::new(Some(Rgba::BLACK), None, 1.0);
            let text = |text: &str, along| Kind::Text(TextObject { along, ..TextObject::new(text, options.clone()) });
            v.add(text("Hi\nthere", None), ink.clone(), Affine::translate(vec2(4.0, 60.0)));
            let mut said = TextObject::new("Oh", options.clone());
            said.options.balloon = Some(Box::new(Balloon { form: Form::Burst, tail: Some(Tail::At([30.0, 20.0])), ..Balloon::default() }));
            v.add(Kind::Text(said), ink.clone(), Affine::translate(vec2(70.0, 20.0)));
            v.add(text("Round", Some(Along { path: oval, offset: 30.0 })), ink, Affine::IDENTITY);
        });
        let path = scratch("shapes.ora");
        save(&doc, &path).unwrap();
        let back = load(&path, 2).unwrap();
        let at = doc.state.active;
        assert_eq!(at, 2);
        let (a, b) = (&doc.state.layers[at], &back.state.layers[at]);
        assert_eq!(a.vector, b.vector, "the shapes come back as they were");
        assert!(b.vector.is_some() && back.state.layers[0].vector.is_none());
        assert_eq!(flatten_rgba8(doc.source()), flatten_rgba8(back.source()));
        // Still shapes: they can be changed, and the paint follows.
        let mut back = back;
        let layer = back.state.layers[at].id;
        assert!(back.edit_vector(layer, "move", |v| v.transform(&Affine::translate(vec2(-20.0, 0.0)))));
        assert_ne!(flatten_rgba8(doc.source()), flatten_rgba8(back.source()));

        // Another program sees an ordinary layer of paint.
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        assert!(zip.by_name("data/layer2.png").is_ok() && zip.by_name("data/layer2.json").is_ok());
        let mut xml = String::new();
        zip.by_name("stack.xml").unwrap().read_to_string(&mut xml).unwrap();
        assert!(xml.contains("src=\"data/layer2.png\"") && xml.contains("specks-vector-src=\"data/layer2.json\""), "{xml}");

        // Shapes that cannot be read leave the paint they were saved with.
        let broken = scratch("shapes-broken.ora");
        let mut out = zip::ZipWriter::new(std::fs::File::create(&broken).unwrap());
        for i in 0..zip.len() {
            let mut file = zip.by_index(i).unwrap();
            let name = file.name().unwrap().to_string();
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).unwrap();
            if name.ends_with(".json") {
                bytes = b"{ not shapes".to_vec();
            }
            let method = if name == "mimetype" { zip::CompressionMethod::Stored } else { zip::CompressionMethod::Deflated };
            out.start_file(name, zip::write::SimpleFileOptions::default().compression_method(method)).unwrap();
            out.write_all(&bytes).unwrap();
        }
        out.finish().unwrap();
        let plain = load(&broken, 3).unwrap();
        assert!(plain.state.layers[at].vector.is_none());
        assert_eq!(flatten_rgba8(doc.source()), flatten_rgba8(plain.source()));
    }

    #[test]
    fn openraster_keeps_groups_and_masks() {
        let mut doc = Document::new(1, "t", 150, 100, Some(Rgba::WHITE));
        doc.active_layer_mut().pixels.fill_rect(IRect::new(10, 10, 140, 90), Rgba::rgb(1.0, 0.0, 0.0).to_px());
        // A mask that hides the right half of the red.
        doc.select(Selection::from_rect(150, 100, IRect::new(0, 0, 75, 100)), SelectOp::Replace, "select");
        assert!(doc.add_mask());
        doc.deselect();
        // In a group, with a blue layer above it that multiplies.
        assert!(doc.group_layer());
        doc.add_layer();
        doc.active_layer_mut().pixels.fill_rect(IRect::new(0, 40, 150, 60), Rgba::rgb(0.0, 0.0, 1.0).to_px());
        doc.active_layer_mut().blend = BlendMode::Multiply;
        // And a group within the group, switched off, with a mask of its own that is off too.
        assert!(doc.group_layer());
        doc.active_layer_mut().visible = false;
        doc.state.active = 4;
        assert!(doc.add_mask() && doc.toggle_mask());
        doc.active_layer_mut().group = Some(Group { isolate: true, folded: false });
        let depths: Vec<_> = doc.state.layers.iter().map(|l| (l.depth, l.group.is_some())).collect();
        assert_eq!(depths, [(0, false), (1, false), (2, false), (1, true), (0, true)]);

        for space in [ColorSpace::srgb(), ColorSpace::standard(colorspace::Standard::DisplayP3)] {
            doc.state.space = space;
            let path = scratch("groups.ora");
            save(&doc, &path).unwrap();
            let back = load(&path, 2).unwrap();
            assert_eq!(back.state.layers.len(), 5);
            assert_eq!(back.state.active, 4);
            for (a, b) in doc.state.layers.iter().zip(&back.state.layers) {
                assert_eq!((&a.name, a.depth, a.group, a.visible, a.blend), (&b.name, b.depth, b.group, b.visible, b.blend));
                assert_eq!(a.mask.as_ref().map(|m| m.on), b.mask.as_ref().map(|m| m.on), "{}", a.name);
            }
            // The masks say the same, and the image looks the same.
            let (m, n) = (doc.state.layers[1].mask.as_ref().unwrap(), back.state.layers[1].mask.as_ref().unwrap());
            for (x, y) in [(5, 5), (74, 50), (75, 50), (149, 99)] {
                assert!((mask_cover(m.pixels.get(x, y)) - mask_cover(n.pixels.get(x, y))).abs() < 0.003, "at {x},{y}");
            }
            assert_eq!(flatten_rgba8(doc.source()), flatten_rgba8(back.source()));
            // What other programs go by is there too, and says what shows.
            let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
            let mut xml = String::new();
            zip.by_name("stack.xml").unwrap().read_to_string(&mut xml).unwrap();
            assert_eq!(xml.matches("<stack ").count(), 2, "{xml}");
            assert_eq!(xml.matches("</stack>").count(), 3, "{xml}");
            assert!(xml.contains("isolation=\"isolate\"") && xml.contains("isolation=\"auto\""), "{xml}");
        }
    }

    #[test]
    fn flat_formats_round_trip() {
        let doc = sample();
        let want = flatten_rgba8(doc.source());
        for ext in ["png", "bmp", "tga", "tiff", "webp", "qoi"] {
            let path = scratch(&format!("flat.{ext}"));
            save(&doc, &path).unwrap_or_else(|e| panic!("{ext}: {e}"));
            let back = load(&path, 3).unwrap_or_else(|e| panic!("{ext}: {e}"));
            assert_eq!(back.state.layers.len(), 1, "{ext}");
            assert_eq!(flatten_rgba8(back.source()), want, "{ext}");
        }
        // JPEG is lossy and opaque: check size and rough colour only.
        let path = scratch("flat.jpg");
        save(&doc, &path).unwrap();
        let back = load(&path, 4).unwrap();
        assert_eq!((back.width(), back.height()), (150, 100));
        let p = back.state.layers[0].pixels.get_f(120, 20);
        assert!(p[0] > 0.9 && p[1] < 0.1 && p[2] < 0.1 && p[3] == 1.0, "{p:?}");
    }

    #[test]
    fn runs_in_a_tga_file_end_with_their_row() {
        let (a, b) = ([1, 2, 3, 255], [9, 9, 9, 0]);
        let of = |rows: &[&[[u8; 4]]]| tga(rows.concat().as_flattened(), rows[0].len() as u32, rows.len() as u32).unwrap()[18..].to_vec();
        assert_eq!(of(&[&[a, a], &[a, a]]), [129, 3, 2, 1, 255, 129, 3, 2, 1, 255]);
        assert_eq!(of(&[&[a, b, b]]), [0, 3, 2, 1, 255, 129, 9, 9, 9, 0]);
        assert_eq!(of(&[&[a, b]]), [1, 3, 2, 1, 255, 9, 9, 9, 0]);
        // Rows longer than any run, alike and not.
        let long: Vec<[u8; 4]> = (0..300u32).map(|i| [(i / 2) as u8, i as u8, 0, if i < 150 { 255 } else { 7 }]).collect();
        for row in [vec![a; 300], long] {
            let bytes = tga(row.as_flattened(), 300, 1).unwrap();
            let back = image::load_from_memory_with_format(&bytes, ImageFormat::Tga).unwrap().into_rgba8();
            assert_eq!(back.as_raw().as_slice(), row.as_flattened());
        }
    }

    #[test]
    fn sixteen_bit_files_keep_their_precision() {
        let path = scratch("deep.png");
        let mut img = image::ImageBuffer::<image::Rgba<u16>, Vec<u16>>::new(2, 1);
        img.put_pixel(0, 0, image::Rgba([1000, 2000, 3000, 65535]));
        img.put_pixel(1, 0, image::Rgba([65535, 65535, 65535, 32768]));
        img.save(&path).unwrap();
        let mut doc = load(&path, 1).unwrap();
        assert_eq!(doc.state.layers[0].pixels.get(0, 0), [1000, 2000, 3000, 65535]);
        assert_eq!(doc.state.layers[0].pixels.get(1, 0), [32768, 32768, 32768, 32768]);

        // What came with 16 bits per channel goes back out with them,
        // into every type of file that has the room.
        assert!(doc.state.deep && doc.saves_deep());
        for ext in ["png", "tiff", "ora"] {
            let path = scratch(&format!("deep-again.{ext}"));
            assert_eq!(save(&doc, &path).unwrap(), None, "{ext}");
            let back = load(&path, 2).unwrap();
            assert!(back.state.deep && back.state.space.is_srgb(), "{ext}");
            assert_eq!(back.state.layers[0].pixels.get(0, 0), [1000, 2000, 3000, 65535], "{ext}");
            assert_eq!(back.state.layers[0].pixels.get(1, 0), [32768, 32768, 32768, 32768], "{ext}");
        }
        // The other types hold 8, and saving says so.
        let path = scratch("deep-again.webp");
        assert_eq!(save(&doc, &path).unwrap().as_deref(), Some("at 8 bits per channel, all a .webp file holds"));
        assert!(!load(&path, 2).unwrap().state.deep);

        // At 8 bits the same files are as every program expects them, and
        // the choice is a step that can be taken back.
        assert!(doc.set_deep(false) && !doc.set_deep(false));
        for ext in ["png", "tiff", "ora"] {
            let path = scratch(&format!("shallow.{ext}"));
            assert_eq!(save(&doc, &path).unwrap(), None, "{ext}");
            let back = load(&path, 2).unwrap();
            assert!(!back.state.deep, "{ext}");
            assert_eq!(back.state.layers[0].pixels.get(0, 0), [4 * 257, 8 * 257, 12 * 257, 65535], "{ext}");
        }
        assert_eq!(doc.undo_label(), Some("8 bits per channel in files"));
        assert!(doc.undo() && doc.state.deep);
        // An image starts out at 8 bits, and can be given 16.
        let mut fresh = Document::new(3, "fresh", 8, 8, Some(Rgba::WHITE));
        assert!(!fresh.saves_deep() && fresh.set_deep(true) && fresh.saves_deep());
    }

    #[test]
    fn colour_profiles_travel_with_files() {
        use crate::colorspace::Standard;
        let p3 = ColorSpace::standard(Standard::DisplayP3);
        let orange = Rgba::rgb(1.0, 0.5, 0.0);
        let mut doc = Document::new_in(1, "wide", 80, 60, Some(Rgba::WHITE), p3.clone());
        doc.fill_layer(orange);
        let stored = doc.active_layer().pixels.get(3, 3);
        assert_ne!(stored, orange.to_px());

        // PNG and TIFF keep the space and every one of the 16 bits.
        for ext in ["png", "tiff"] {
            let path = scratch(&format!("wide.{ext}"));
            assert_eq!(save(&doc, &path).unwrap().as_deref(), Some("in Display P3, with its profile"), "{ext}");
            let (back, note) = load_noted(&path, 2).unwrap();
            assert_eq!(back.state.space, p3, "{ext}");
            assert_eq!(back.state.layers[0].pixels.get(3, 3), stored, "{ext}");
            assert!(note.unwrap().contains("Display P3"));
        }
        // WebP and JPEG keep the space at 8 bits.
        for ext in ["webp", "jpg"] {
            let path = scratch(&format!("wide.{ext}"));
            save(&doc, &path).unwrap();
            let back = load(&path, 2).unwrap();
            assert_eq!(back.state.space, p3, "{ext}");
            let p = back.state.layers[0].pixels.get(3, 3);
            let near = |a: u16, b: u16| (a as i32 - b as i32).abs() < if ext == "jpg" { 2000 } else { 200 };
            assert!(near(p[0], stored[0]) && near(p[1], stored[1]) && near(p[2], stored[2]), "{ext}: {p:?} for {stored:?}");
        }
        // A type with no place for a profile gets the look, in sRGB.
        let path = scratch("wide.bmp");
        assert!(save(&doc, &path).unwrap().unwrap().contains("converted from Display P3 to sRGB"));
        let (back, note) = load_noted(&path, 2).unwrap();
        assert!(back.state.space.is_srgb() && note.is_none());
        assert_eq!(px_to_rgba8(back.state.layers[0].pixels.get(3, 3)), [255, 128, 0, 255]);

        // So does linear light where there are only 8 bits to put it in.
        let linear = ColorSpace::standard(Standard::LinearSrgb);
        let mut dim = Document::new_in(1, "linear", 16, 16, Some(Rgba::rgb(0.1, 0.1, 0.1)), linear.clone());
        dim.flatten();
        assert_eq!(colours_for(&linear, ImageFormat::Jpeg), Colours::Converted);
        assert_eq!(colours_for(&linear, ImageFormat::Png), Colours::Tagged);
        assert_eq!(colours_for(&ColorSpace::srgb(), ImageFormat::Png), Colours::Plain);
        let path = scratch("linear.webp");
        save(&dim, &path).unwrap();
        let back = load(&path, 2).unwrap();
        assert!(back.state.space.is_srgb());
        assert_eq!(px_to_rgba8(back.state.layers[0].pixels.get(3, 3)), [26, 26, 26, 255]);
        let path = scratch("linear.png");
        save(&dim, &path).unwrap();
        let back = load(&path, 2).unwrap();
        assert_eq!(back.state.space, linear);
        assert_eq!(back.state.layers[0].pixels.get(3, 3), dim.state.layers[0].pixels.get(3, 3));

        // OpenRaster keeps the space, the layers and the bits; its merged
        // picture, which other programs show, is in sRGB.
        doc.active_layer_mut().opacity = 0.5;
        let path = scratch("wide.ora");
        assert_eq!(save(&doc, &path).unwrap(), None);
        let back = load(&path, 2).unwrap();
        assert_eq!(back.state.space, p3);
        assert_eq!(back.state.layers.len(), 2);
        assert_eq!(back.state.layers[1].pixels.get(3, 3), stored);
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let mut png = Vec::new();
        zip.by_name("mergedimage.png").unwrap().read_to_end(&mut png).unwrap();
        let (merged, icc) = decode(image::ImageReader::new(std::io::Cursor::new(&png))).unwrap();
        assert!(icc.is_none());
        // Half orange over white, mixed in Display P3's numbers.
        let mixed = Rgba::from_premul(crate::composite::sample_merged(doc.source(), 3, 3));
        let want = p3.color_to_srgb(mixed).to_rgb8();
        let m = merged.into_rgba8().get_pixel(3, 3).0;
        assert!((0..3).all(|c| (m[c] as i32 - want[c] as i32).abs() <= 1) && m[3] == 255, "{m:?} for {want:?}");

        // An sRGB image is written exactly as it always was: no profile.
        let plain = sample();
        let path = scratch("plain.png");
        assert_eq!(save(&plain, &path).unwrap(), None);
        let (_, icc) = decode(image::ImageReader::open(&path).unwrap()).unwrap();
        assert!(icc.is_none());

        // An sRGB profile makes an ordinary sRGB image, without comment.
        let path = scratch("tagged-srgb.png");
        let png = encode_png(&[10, 200, 30, 255].repeat(4), 2, 2, ExtendedColorType::Rgba8, Some(ColorSpace::srgb().icc())).unwrap();
        std::fs::write(&path, png).unwrap();
        let (back, note) = load_noted(&path, 2).unwrap();
        assert!(back.state.space.is_srgb() && note.is_none());
        // A profile that is not for RGB is passed over, with a word about it.
        let path = scratch("tagged-grey.png");
        let grey = moxcms::ColorProfile::new_gray_with_gamma(2.2).encode().unwrap();
        std::fs::write(&path, encode_png(&[10, 200, 30, 255].repeat(4), 2, 2, ExtendedColorType::Rgba8, Some(&grey)).unwrap()).unwrap();
        let (back, note) = load_noted(&path, 2).unwrap();
        assert!(back.state.space.is_srgb());
        assert!(note.unwrap().contains("taken to be sRGB"));
        assert_eq!(px_to_rgba8(back.state.layers[0].pixels.get(0, 0)), [10, 200, 30, 255]);
    }

    #[test]
    fn layers_in_other_spaces_join_the_bottom_one() {
        use crate::colorspace::Standard;
        // The bottom layer is in Display P3, the one above untagged (sRGB).
        let p3 = ColorSpace::standard(Standard::DisplayP3);
        let red = Rgba::rgb(1.0, 0.0, 0.0);
        let wide = p3.color_from_srgb(red).to_rgb8();
        let path = scratch("mixed.ora");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let opt = zip::write::SimpleFileOptions::default();
        zip.start_file("mimetype", opt).unwrap();
        zip.write_all(b"image/openraster").unwrap();
        zip.start_file("stack.xml", opt).unwrap();
        zip.write_all(br#"<image w="2" h="2"><stack><layer name="top" src="b.png"/><layer name="bottom" src="a.png"/></stack></image>"#)
            .unwrap();
        zip.start_file("a.png", opt).unwrap();
        zip.write_all(&encode_png(&[wide[0], wide[1], wide[2], 255].repeat(4), 2, 2, ExtendedColorType::Rgba8, Some(p3.icc())).unwrap())
            .unwrap();
        zip.start_file("b.png", opt).unwrap();
        zip.write_all(&encode_png(&[255, 0, 0, 255].repeat(4), 2, 2, ExtendedColorType::Rgba8, None).unwrap()).unwrap();
        zip.finish().unwrap();
        let doc = load(&path, 1).unwrap();
        assert_eq!(doc.state.space, p3);
        let (bottom, top) = (doc.state.layers[0].pixels.get(0, 0), doc.state.layers[1].pixels.get(0, 0));
        // Both are the same red now, in the same numbers (to 8-bit rounding).
        for c in 0..3 {
            assert!((bottom[c] as i32 - top[c] as i32).abs() < 200, "{bottom:?} and {top:?}");
        }
    }

    #[test]
    fn errors_are_reported_not_panicked() {
        assert!(load(Path::new("/nonexistent/x.png"), 1).is_err());
        let path = scratch("garbage.ora");
        std::fs::write(&path, b"this is not a zip").unwrap();
        assert!(load(&path, 1).err().unwrap().contains("OpenRaster"));
        let path = scratch("garbage.png");
        std::fs::write(&path, b"this is not a png").unwrap();
        assert!(load(&path, 1).is_err());
        assert!(save(&sample(), &scratch("x.unknown")).is_err());
        assert!(is_supported(Path::new("a.ORA")) && is_supported(Path::new("b.JpEg")) && !is_supported(Path::new("c.txt")));
    }

    #[test]
    fn files_keep_how_large_an_image_is_on_paper() {
        for name in ["paper.ora", "paper.png", "paper.jpg", "paper.tif", "paper.bmp", "paper.psd", "paper.xcf"] {
            let path = scratch(name);
            let mut doc = Document::new(1, "a", 40, 30, Some(Rgba::WHITE));
            save(&doc, &path).unwrap();
            let unsaid = if name.ends_with("psd") { doc.state.ppi } else { None };
            assert_eq!(load(&path, 1).unwrap().state.ppi, unsaid, "{name}");
            for ppi in [350.0, 72.0] {
                doc.set_ppi(ppi);
                save(&doc, &path).unwrap();
                let back = load(&path, 1).unwrap();
                assert_eq!((back.state.ppi, back.width()), (Some(ppi), 40), "{name}");
            }
        }
    }
}
