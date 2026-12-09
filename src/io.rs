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

use crate::blend::BlendMode;
use crate::color::Px;
use crate::colorspace::{self, ColorSpace, Converter};
use crate::composite::flatten_to_layer;
use crate::document::{DocId, Document};
use crate::tiles::{IRect, TileLayer, px_to_rgba8, tile_index};
use image::{DynamicImage, ExtendedColorType, ImageEncoder, ImageFormat};
use std::io::{BufRead, Read, Seek, Write};
use std::path::Path;

/// Flat formats that can be both read and written.
pub const FLAT_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "tga", "tif", "tiff", "gif", "qoi"];
pub const LAYERED_EXTENSION: &str = "ora";

fn extension(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// True if saving to this path keeps layers.
pub fn keeps_layers(path: &Path) -> bool {
    extension(path) == LAYERED_EXTENSION
}

pub fn is_supported(path: &Path) -> bool {
    let ext = extension(path);
    ext == LAYERED_EXTENSION || FLAT_EXTENSIONS.contains(&ext.as_str())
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
fn layer_rgba8(layer: &TileLayer, rect: IRect) -> Vec<u8> {
    let w = rect.width();
    let mut out = vec![0u8; (w * rect.height()).max(0) as usize * 4];
    layer.for_each_tile(rect, |t, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let p: Px = t[tile_index(x, y)];
                let i = (((y - rect.y0) * w + (x - rect.x0)) * 4) as usize;
                out[i..i + 4].copy_from_slice(&px_to_rgba8(p));
            }
        }
    });
    out
}

/// A rectangle of a layer as 16-bit straight-alpha RGBA, in the byte
/// order encoders take.
fn layer_rgba16(layer: &TileLayer, rect: IRect) -> Vec<u8> {
    let w = rect.width();
    let mut out = vec![0u8; (w * rect.height()).max(0) as usize * 8];
    layer.for_each_tile(rect, |t, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let p: Px = t[tile_index(x, y)];
                let a = p[3] as u32;
                if a == 0 {
                    continue;
                }
                let un = |c: u16| ((c as u32 * 65535 + a / 2) / a).min(65535) as u16;
                let i = (((y - rect.y0) * w + (x - rect.x0)) * 8) as usize;
                for (k, v) in [un(p[0]), un(p[1]), un(p[2]), p[3]].into_iter().enumerate() {
                    out[i + k * 2..i + k * 2 + 2].copy_from_slice(&v.to_ne_bytes());
                }
            }
        }
    });
    out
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

#[cfg(test)]
pub fn load(path: &Path, id: DocId) -> Result<Document, String> {
    load_noted(path, id).map(|(doc, _)| doc)
}

/// Open a file. Along with the document comes anything worth telling
/// about how its colours were read.
pub fn load_noted(path: &Path, id: DocId) -> Result<(Document, Option<String>), String> {
    let (mut doc, note) = if keeps_layers(path) { load_ora(path, id)? } else { load_flat(path, id)? };
    doc.path = Some(path.to_owned());
    doc.mark_saved();
    Ok((doc, note))
}

fn load_flat(path: &Path, id: DocId) -> Result<(Document, Option<String>), String> {
    let (img, icc) = decode(image::ImageReader::open(path).map_err(|e| e.to_string())?)?;
    let (w, h) = (img.width() as i32, img.height() as i32);
    if w < 1 || h < 1 {
        return Err("the image is empty".to_owned());
    }
    let tagged = read_profile(icc.as_deref());
    let mut pixels = layer_from_image(img, w, h, 0, 0);
    if let Some(convert) = &tagged.import {
        pixels = convert.layer(&pixels);
    }
    let mut doc = Document::empty(id, file_stem(path), w, h);
    doc.state.space = tagged.space;
    doc.push_layer("Layer 1", pixels);
    Ok((doc, tagged.note))
}

struct OraLayer {
    name: String,
    src: String,
    x: i32,
    y: i32,
    opacity: f32,
    visible: bool,
    blend: BlendMode,
    alpha_lock: bool,
    selected: bool,
}

/// Collect the layers of a stack element, top first, folding group
/// opacity and visibility into their members.
fn collect_layers(node: roxmltree::Node<'_, '_>, opacity: f32, visible: bool, out: &mut Vec<OraLayer>) {
    for child in node.children().filter(|n| n.is_element()) {
        let attr = |name: &str| child.attribute(name);
        let own_opacity = attr("opacity").and_then(|v| v.parse::<f32>().ok()).unwrap_or(1.0).clamp(0.0, 1.0);
        let own_visible = attr("visibility").is_none_or(|v| v != "hidden");
        match child.tag_name().name() {
            "stack" => collect_layers(child, opacity * own_opacity, visible && own_visible, out),
            "layer" => {
                let Some(src) = attr("src") else { continue };
                out.push(OraLayer {
                    name: attr("name").unwrap_or("Layer").to_owned(),
                    src: src.to_owned(),
                    x: attr("x").and_then(|v| v.parse().ok()).unwrap_or(0),
                    y: attr("y").and_then(|v| v.parse().ok()).unwrap_or(0),
                    opacity: opacity * own_opacity,
                    visible: visible && own_visible,
                    blend: BlendMode::from_svg_name(attr("composite-op").unwrap_or("svg:src-over")),
                    alpha_lock: attr("alpha-lock") == Some("true"),
                    selected: attr("selected") == Some("true"),
                });
            }
            _ => {}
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
    let mut layers = Vec::new();
    collect_layers(root, 1.0, true, &mut layers);
    if layers.is_empty() {
        return Err("the file has no layers".to_owned());
    }

    let mut doc = Document::empty(id, file_stem(path), w, h);
    let mut active = None;
    let mut note = None;
    // The file lists layers top first; documents store them bottom first.
    for (index, l) in layers.iter().rev().enumerate() {
        let mut bytes = Vec::new();
        zip.by_name(&l.src).map_err(|_| format!("layer image {} is missing", l.src))?.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        let (img, icc) = decode(image::ImageReader::new(std::io::Cursor::new(&bytes))).map_err(|e| format!("{}: {e}", l.src))?;
        let tagged = read_profile(icc.as_deref());
        let mut pixels = layer_from_image(img, w, h, l.x, l.y);
        if let Some(convert) = &tagged.import {
            pixels = convert.layer(&pixels);
        }
        if index == 0 {
            // The bottom layer says what space the image is in.
            doc.state.space = tagged.space;
            note = tagged.note;
        } else if let Some(convert) = tagged.space.converter_to(&doc.state.space) {
            // A layer in some other space is brought into it.
            pixels = convert.layer(&pixels);
        }
        let layer = doc.push_layer(l.name.clone(), pixels);
        layer.opacity = l.opacity;
        layer.visible = l.visible;
        layer.blend = l.blend;
        layer.alpha_lock = l.alpha_lock;
        if l.selected {
            active = Some(index);
        }
    }
    doc.state.active = active.unwrap_or(doc.state.layers.len() - 1);
    Ok((doc, note))
}

// ------------------------------------------------------------------ save

/// How a document's colours go into a file of some type.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Colours {
    /// sRGB at 8 bits with no profile: what every program takes a file to be.
    Plain,
    /// As they are, with the document's profile, at 8 or 16 bits.
    Tagged { deep: bool },
    /// Converted to sRGB first.
    Converted,
}

fn colours_for(space: &ColorSpace, format: ImageFormat) -> Colours {
    if space.is_srgb() {
        return Colours::Plain;
    }
    match format {
        ImageFormat::Png | ImageFormat::Tiff => Colours::Tagged { deep: true },
        // Light in equal steps needs more than 8 bits, or the shadows band.
        ImageFormat::Jpeg | ImageFormat::WebP if !space.is_linear() => Colours::Tagged { deep: false },
        _ => Colours::Converted,
    }
}

/// Write the document. `.ora` keeps layers; everything else is flattened.
/// Returns what was done about the colour space, when that is worth telling.
pub fn save(doc: &Document, path: &Path) -> Result<Option<String>, String> {
    if keeps_layers(path) {
        return save_ora(doc, path).map(|()| None);
    }
    let format = ImageFormat::from_path(path).map_err(|_| format!("unknown image type “.{}”", extension(path)))?;
    let (w, h) = (doc.width() as u32, doc.height() as u32);
    let space = &doc.state.space;
    let colours = colours_for(space, format);
    let mut flat = flatten_to_layer(doc.source());
    if colours == Colours::Converted
        && let Some(convert) = space.to_srgb()
    {
        flat = convert.layer(&flat);
    }
    let deep = colours == Colours::Tagged { deep: true };
    let icc = matches!(colours, Colours::Tagged { .. }).then(|| space.icc().to_vec());
    let file = std::io::BufWriter::new(std::fs::File::create(path).map_err(|e| e.to_string())?);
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
            write(image::codecs::jpeg::JpegEncoder::new_with_quality(file, 92), icc, &rgb, w, h, ExtendedColorType::Rgb8)?;
        }
        ImageFormat::Png => write(image::codecs::png::PngEncoder::new(file), icc, &pixels, w, h, color)?,
        ImageFormat::Tiff => write(image::codecs::tiff::TiffEncoder::new(file), icc, &pixels, w, h, color)?,
        ImageFormat::WebP => write(image::codecs::webp::WebPEncoder::new_lossless(file), icc, &pixels, w, h, color)?,
        _ => {
            drop(file);
            image::save_buffer_with_format(path, &pixels, w, h, color, format).map_err(|e| e.to_string())?;
        }
    }
    Ok(match colours {
        Colours::Plain => None,
        Colours::Tagged { .. } => Some(format!("in {}, with its profile", space.name())),
        Colours::Converted => Some(format!("converted from {} to sRGB", space.name())),
    })
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn save_ora(doc: &Document, path: &Path) -> Result<(), String> {
    use zip::write::SimpleFileOptions;
    let st = &doc.state;
    let err = |e: zip::result::ZipError| e.to_string();
    let io = |e: std::io::Error| e.to_string();
    // Write beside the target and rename, so a failed save cannot destroy
    // the previous version of the file.
    let tmp = path.with_extension("ora.part");
    let file = std::fs::File::create(&tmp).map_err(io)?;
    let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(file));
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);

    // The mimetype entry must come first and be uncompressed.
    zip.start_file("mimetype", stored).map_err(err)?;
    zip.write_all(b"image/openraster").map_err(io)?;

    let mut stack = String::new();
    stack.push_str("<?xml version='1.0' encoding='UTF-8'?>\n");
    stack.push_str(&format!("<image version=\"0.0.3\" w=\"{}\" h=\"{}\" xres=\"72\" yres=\"72\">\n  <stack>\n", st.width, st.height));
    for (index, layer) in st.layers.iter().enumerate().rev() {
        // Store only the part of the layer that has anything on it.
        let mut rect = layer.pixels.content_bounds();
        if rect.is_empty() {
            rect = IRect::new(0, 0, 1, 1);
        }
        let name = format!("data/layer{index}.png");
        let (lw, lh) = (rect.width() as u32, rect.height() as u32);
        // Outside sRGB every layer carries the profile, at full depth.
        let png = if st.space.is_srgb() {
            encode_png(&layer_rgba8(&layer.pixels, rect), lw, lh, ExtendedColorType::Rgba8, None)?
        } else {
            encode_png(&layer_rgba16(&layer.pixels, rect), lw, lh, ExtendedColorType::Rgba16, Some(st.space.icc()))?
        };
        // PNG data is already compressed.
        zip.start_file(name.as_str(), stored).map_err(err)?;
        zip.write_all(&png).map_err(io)?;
        stack.push_str(&format!(
            "    <layer name=\"{}\" visibility=\"{}\" opacity=\"{:.4}\" composite-op=\"{}\" src=\"{}\" x=\"{}\" y=\"{}\"{}{} />\n",
            xml_escape(&layer.name),
            if layer.visible { "visible" } else { "hidden" },
            layer.opacity,
            layer.blend.svg_name(),
            name,
            rect.x0,
            rect.y0,
            if layer.alpha_lock { " alpha-lock=\"true\"" } else { "" },
            if index == st.active { " selected=\"true\"" } else { "" },
        ));
    }
    stack.push_str("  </stack>\n</image>\n");
    zip.start_file("stack.xml", SimpleFileOptions::default()).map_err(err)?;
    zip.write_all(stack.as_bytes()).map_err(io)?;

    // The flattened image and a thumbnail, for viewers and file managers:
    // these are in sRGB whatever the layers are in.
    let (w, h) = (st.width as u32, st.height as u32);
    let mut flat = flatten_to_layer(doc.source());
    if let Some(convert) = st.space.to_srgb() {
        flat = convert.layer(&flat);
    }
    let merged = layer_rgba8(&flat, doc.bounds());
    zip.start_file("mergedimage.png", stored).map_err(err)?;
    zip.write_all(&encode_png(&merged, w, h, ExtendedColorType::Rgba8, None)?).map_err(io)?;
    let scale = (256.0 / w.max(h) as f32).min(1.0);
    let (tw, th) = (((w as f32 * scale) as u32).max(1), ((h as f32 * scale) as u32).max(1));
    let merged = image::RgbaImage::from_raw(w, h, merged).ok_or("internal error: bad buffer size")?;
    let thumb = image::imageops::thumbnail(&merged, tw, th);
    zip.start_file("Thumbnails/thumbnail.png", stored).map_err(err)?;
    zip.write_all(&encode_png(thumb.as_raw(), tw, th, ExtendedColorType::Rgba8, None)?).map_err(io)?;

    zip.finish().map_err(err)?.flush().map_err(io)?;
    std::fs::rename(&tmp, path).map_err(io)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;
    use crate::composite::flatten_rgba8;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("daub-io-test-{}", std::process::id()));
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
        let names: Vec<_> = doc.state.layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["base", "hidden", "in group"]);
        let top = &doc.state.layers[2];
        assert_eq!((top.opacity, top.blend, top.visible), (0.5, BlendMode::Screen, true));
        assert!(!doc.state.layers[1].visible);
        assert_eq!(top.pixels.content_bounds(), IRect::new(3, 4, 5, 6));
        // A layer hanging off the canvas is clipped, not rejected.
        assert_eq!(doc.state.layers[0].pixels.content_bounds(), IRect::new(0, 0, 1, 1));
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
    fn sixteen_bit_files_keep_their_precision() {
        let path = scratch("deep.png");
        let mut img = image::ImageBuffer::<image::Rgba<u16>, Vec<u16>>::new(2, 1);
        img.put_pixel(0, 0, image::Rgba([1000, 2000, 3000, 65535]));
        img.put_pixel(1, 0, image::Rgba([65535, 65535, 65535, 32768]));
        img.save(&path).unwrap();
        let doc = load(&path, 1).unwrap();
        assert_eq!(doc.state.layers[0].pixels.get(0, 0), [1000, 2000, 3000, 65535]);
        assert_eq!(doc.state.layers[0].pixels.get(1, 0), [32768, 32768, 32768, 32768]);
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
        assert_eq!(colours_for(&linear, ImageFormat::Png), Colours::Tagged { deep: true });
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
}
