//! Opening and saving images.
//!
//! Flat formats go through the `image` crate. Layered documents use
//! OpenRaster (`.ora`), a zip of PNG layers plus an XML stack description
//! that Krita, GIMP and MyPaint also read and write.

use crate::blend::BlendMode;
use crate::color::Px;
use crate::composite::flatten_to_layer;
use crate::document::{DocId, Document};
use crate::tiles::{IRect, TileLayer, px_to_rgba8, tile_index};
use image::{DynamicImage, ImageEncoder, ImageFormat};
use std::io::{Read, Write};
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

fn encode_png(rgba: &[u8], w: u32, h: u32) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out).write_image(rgba, w, h, image::ExtendedColorType::Rgba8).map_err(|e| e.to_string())?;
    Ok(out)
}

// ------------------------------------------------------------------ load

pub fn load(path: &Path, id: DocId) -> Result<Document, String> {
    let mut doc = if keeps_layers(path) { load_ora(path, id)? } else { load_flat(path, id)? };
    doc.path = Some(path.to_owned());
    doc.mark_saved();
    Ok(doc)
}

fn load_flat(path: &Path, id: DocId) -> Result<Document, String> {
    use image::ImageDecoder;
    let reader = image::ImageReader::open(path).map_err(|e| e.to_string())?.with_guessed_format().map_err(|e| e.to_string())?;
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    // Cameras store rotation as metadata; apply it so photos open upright.
    let orientation = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    let (w, h) = (img.width() as i32, img.height() as i32);
    if w < 1 || h < 1 {
        return Err("the image is empty".to_owned());
    }
    let mut doc = Document::empty(id, file_stem(path), w, h);
    doc.push_layer("Layer 1", layer_from_image(img, w, h, 0, 0));
    Ok(doc)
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

fn load_ora(path: &Path, id: DocId) -> Result<Document, String> {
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
    // The file lists layers top first; documents store them bottom first.
    for (index, l) in layers.iter().rev().enumerate() {
        let mut bytes = Vec::new();
        zip.by_name(&l.src).map_err(|_| format!("layer image {} is missing", l.src))?.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        let img = image::load_from_memory(&bytes).map_err(|e| format!("{}: {e}", l.src))?;
        let layer = doc.push_layer(l.name.clone(), layer_from_image(img, w, h, l.x, l.y));
        layer.opacity = l.opacity;
        layer.visible = l.visible;
        layer.blend = l.blend;
        layer.alpha_lock = l.alpha_lock;
        if l.selected {
            active = Some(index);
        }
    }
    doc.state.active = active.unwrap_or(doc.state.layers.len() - 1);
    Ok(doc)
}

// ------------------------------------------------------------------ save

/// Write the document. `.ora` keeps layers; everything else is flattened.
pub fn save(doc: &Document, path: &Path) -> Result<(), String> {
    if keeps_layers(path) {
        return save_ora(doc, path);
    }
    let format = ImageFormat::from_path(path).map_err(|_| format!("unknown image type “.{}”", extension(path)))?;
    let (w, h) = (doc.width() as u32, doc.height() as u32);
    let flat = flatten_to_layer(doc.source());
    let rgba = layer_rgba8(&flat, doc.bounds());
    let result = if format == ImageFormat::Jpeg {
        // No transparency in JPEG: put the image on white.
        let rgb: Vec<u8> = rgba
            .chunks_exact(4)
            .flat_map(|p| {
                let a = p[3] as u32;
                let over = |c: u8| ((c as u32 * a + 255 * (255 - a) + 127) / 255) as u8;
                [over(p[0]), over(p[1]), over(p[2])]
            })
            .collect();
        let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
        image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::BufWriter::new(file), 92).write_image(
            &rgb,
            w,
            h,
            image::ExtendedColorType::Rgb8,
        )
    } else {
        image::save_buffer_with_format(path, &rgba, w, h, image::ExtendedColorType::Rgba8, format)
    };
    result.map_err(|e| e.to_string())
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
        let png = encode_png(&layer_rgba8(&layer.pixels, rect), rect.width() as u32, rect.height() as u32)?;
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

    // The flattened image and a thumbnail, for viewers and file managers.
    let (w, h) = (st.width as u32, st.height as u32);
    let merged = layer_rgba8(&flatten_to_layer(doc.source()), doc.bounds());
    zip.start_file("mergedimage.png", stored).map_err(err)?;
    zip.write_all(&encode_png(&merged, w, h)?).map_err(io)?;
    let scale = (256.0 / w.max(h) as f32).min(1.0);
    let (tw, th) = (((w as f32 * scale) as u32).max(1), ((h as f32 * scale) as u32).max(1));
    let merged = image::RgbaImage::from_raw(w, h, merged).ok_or("internal error: bad buffer size")?;
    let thumb = image::imageops::thumbnail(&merged, tw, th);
    zip.start_file("Thumbnails/thumbnail.png", stored).map_err(err)?;
    zip.write_all(&encode_png(thumb.as_raw(), tw, th)?).map_err(io)?;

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
        let png = encode_png(&[255, 0, 0, 255].repeat(4), 2, 2).unwrap();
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
