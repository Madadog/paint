//! A flattened copy of an image to send or to put on a page: in a size, a
//! format and as many bytes as suit, and with how it will look.

use crate::color::{Px, Rgba};
use crate::colorspace::ColorSpace;
use crate::io;
use crate::pixel::{self, Reduce};
use crate::resample::{Filter, scale_layer};
use crate::routine::{Size, too_large};
use crate::tiles::{TileLayer, px_to_rgba8};
use image::ImageEncoder;
use jpeg_encoder::{ColorType, Encoder, SamplingFactor};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Format {
    Jpeg,
    Png,
    /// A PNG with a palette.
    FewColours,
    WebP,
}

impl Format {
    pub const ALL: [Format; 4] = [Format::Jpeg, Format::Png, Format::FewColours, Format::WebP];

    pub fn name(self) -> &'static str {
        match self {
            Format::Jpeg => "JPEG",
            Format::Png => "PNG",
            Format::FewColours => "PNG of few colours",
            Format::WebP => "WebP",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Format::Jpeg => "Small files for paintings and photographs. Nothing in it is clear, and hard edges suffer a little.",
            Format::Png => "Exactly as it is, clear parts too. Large for paintings, small for flat colours.",
            Format::FewColours => "Up to 255 colours: small, and good for drawings. A pixel is there wholly or not at all.",
            Format::WebP => "Exactly as it is, clear parts too, and mostly smaller than PNG. Not every program opens it.",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Jpeg => "jpg",
            Format::Png | Format::FewColours => "png",
            Format::WebP => "webp",
        }
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct CopySettings {
    pub format: Format,
    pub size: Size,
    pub filter: Filter,
    /// From 1 to 100, for a JPEG.
    pub quality: u8,
    /// The most kilobytes a JPEG may take, whatever quality that leaves it.
    pub most: Option<u32>,
    /// Colours at their full size. Otherwise they have half that, which is
    /// seen only at sharp edges between strong colours.
    pub full_colour: bool,
    pub colours: usize,
    pub dither: Reduce,
    /// What goes behind a JPEG, in sRGB.
    pub behind: [u8; 3],
    /// In sRGB, which every program shows rightly.
    pub srgb: bool,
}

impl Default for CopySettings {
    fn default() -> Self {
        Self {
            format: Format::Jpeg,
            size: Size::Percent(100.0),
            filter: Filter::Cubic,
            quality: 85,
            most: None,
            full_colour: false,
            colours: 64,
            dither: Reduce::Diffuse,
            behind: [255; 3],
            srgb: true,
        }
    }
}

/// The copy, and how it looks.
pub struct Copy {
    pub bytes: Vec<u8>,
    pub size: [usize; 2],
    /// In sRGB, with straight alpha.
    pub look: Vec<u8>,
    /// Before the file's format had its way with it, if that shows.
    pub before: Option<Vec<u8>>,
    /// The quality it came to.
    pub quality: u8,
}

/// Make the copy of an image given flattened.
pub fn make(flat: &TileLayer, space: &ColorSpace, what: &CopySettings) -> Result<Copy, String> {
    let (w, h) = what.size.of((flat.width(), flat.height()));
    if too_large(i64::from(w), i64::from(h)) {
        return Err("the image would be too large".to_owned());
    }
    let mut picture = if (w, h) == (flat.width(), flat.height()) { flat.clone() } else { scale_layer(flat, w, h, what.filter) };
    let mut space = space.clone();
    // Colours for a palette are chosen in sRGB, and so are those of light in
    // equal steps, which needs more than 8 bits.
    if what.srgb || what.format == Format::FewColours || space.is_linear() {
        if let Some(convert) = space.to_srgb() {
            picture = convert.layer(&picture);
        }
        space = ColorSpace::srgb();
    }
    let bounds = picture.bounds();
    // As it will be seen, whatever it is written in.
    let shown = |p: &TileLayer| match space.to_srgb() {
        Some(convert) => io::layer_rgba8(&convert.layer(p), bounds),
        None => io::layer_rgba8(p, bounds),
    };
    let icc = (!space.is_srgb()).then(|| space.icc().to_vec());
    let size = [w as usize, h as usize];
    let (w, h) = (w as u32, h as u32);
    let mut bytes = Vec::new();
    match what.format {
        Format::Png | Format::WebP => {
            let pixels = io::layer_rgba8(&picture, bounds);
            // No use in keeping that nothing is clear.
            let solid = pixels.chunks_exact(4).all(|p| p[3] == 255);
            let (data, color) = if solid {
                (pixels.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect(), image::ExtendedColorType::Rgb8)
            } else {
                (pixels, image::ExtendedColorType::Rgba8)
            };
            fn write(
                mut to: impl ImageEncoder,
                icc: Option<Vec<u8>>,
                data: &[u8],
                w: u32,
                h: u32,
                color: image::ExtendedColorType,
            ) -> Result<(), String> {
                if let Some(icc) = icc {
                    to.set_icc_profile(icc).map_err(|e| e.to_string())?;
                }
                to.write_image(data, w, h, color).map_err(|e| e.to_string())
            }
            if what.format == Format::Png {
                use image::codecs::png::{CompressionType, FilterType, PngEncoder};
                write(PngEncoder::new_with_quality(&mut bytes, CompressionType::Best, FilterType::Adaptive), icc, &data, w, h, color)?;
            } else {
                write(image::codecs::webp::WebPEncoder::new_lossless(&mut bytes), icc, &data, w, h, color)?;
            }
            Ok(Copy { bytes, size, look: shown(&picture), before: None, quality: 100 })
        }
        Format::FewColours => {
            let counts = pixel::colours_in(std::iter::once(&picture));
            // One place is left for what is clear.
            let colours = pixel::best_colours(&counts, what.colours.clamp(2, 255));
            let few = pixel::reduce(&picture, None, &space, &colours, what.dither);
            let indexed = crate::indexed::Indexed::new("Copy", &colours);
            let bytes = match crate::indexed::png_with_palette(&few, &indexed, &space) {
                Some(bytes) => bytes,
                None => io::encode_picture(&few, bounds)?,
            };
            Ok(Copy { bytes, size, look: shown(&few), before: Some(shown(&picture)), quality: 100 })
        }
        Format::Jpeg => {
            if w > 65_535 || h > 65_535 {
                return Err("a JPEG has at most 65535 pixels to a side".to_owned());
            }
            let behind = space
                .color_from_srgb({
                    let [r, g, b] = what.behind.map(|v| f32::from(v) / 255.0);
                    Rgba::rgb(r, g, b)
                })
                .to_rgb8();
            let rgb: Vec<u8> = io::layer_rgba8(&picture, bounds)
                .chunks_exact(4)
                .flat_map(|p| {
                    let a = u32::from(p[3]);
                    [0, 1, 2].map(|i| ((u32::from(p[i]) * a + u32::from(behind[i]) * (255 - a) + 127) / 255) as u8)
                })
                .collect();
            let write = |quality: u8| -> Result<Vec<u8>, String> {
                let mut bytes = Vec::new();
                let mut to = Encoder::new(&mut bytes, quality);
                to.set_progressive(true);
                to.set_optimized_huffman_tables(true);
                to.set_sampling_factor(if what.full_colour { SamplingFactor::F_1_1 } else { SamplingFactor::F_2_2 });
                if let Some(icc) = &icc {
                    to.add_icc_profile(icc).map_err(|e| e.to_string())?;
                }
                to.encode(&rgb, w as u16, h as u16, ColorType::Rgb).map_err(|e| e.to_string())?;
                Ok(bytes)
            };
            let mut quality = what.quality.clamp(1, 100);
            let mut bytes = write(quality)?;
            if let Some(most) = what.most.map(|kb| kb as usize * 1000).filter(|most| bytes.len() > *most) {
                // The best that fits.
                let (mut fits, mut over) = (0, quality);
                while over - fits > 1 {
                    let middle = fits + (over - fits) / 2;
                    let tried = write(middle)?;
                    if tried.len() <= most {
                        (fits, bytes) = (middle, tried);
                    } else {
                        over = middle;
                    }
                }
                if fits == 0 {
                    bytes = write(1)?;
                }
                quality = fits.max(1);
            }
            let see = |rgb: &[u8]| -> Vec<u8> {
                let Some(convert) = space.to_srgb() else {
                    return rgb.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect();
                };
                let wide = |v: u8| u16::from(v) * 257;
                let mut px: Vec<Px> = rgb.chunks_exact(3).map(|p| [wide(p[0]), wide(p[1]), wide(p[2]), 65535]).collect();
                convert.pixels(&mut px);
                px.into_iter().flat_map(px_to_rgba8).collect()
            };
            let read = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).map_err(|e| e.to_string())?.into_rgb8();
            Ok(Copy { look: see(read.as_raw()), before: Some(see(&rgb)), bytes, size, quality })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::colorspace::Standard;

    /// Soft waves, with a clear corner.
    fn sample() -> TileLayer {
        let mut out = TileLayer::new(120, 80);
        for (x, y) in (0..80).flat_map(|y| (0..120).map(move |x| (x, y))).filter(|(x, y)| x + y > 20) {
            let v = |a: f32, b: f32| ((a * x as f32 + b * y as f32).sin() * 30000.0 + 32000.0) as u16;
            out.put(x, y, [v(0.1, 0.0), v(0.03, 0.09), v(0.0, 0.2), 65535]);
        }
        out
    }

    fn with(format: Format) -> CopySettings {
        CopySettings { format, ..Default::default() }
    }

    #[test]
    fn each_format_can_be_read_again_and_is_what_was_shown() {
        for format in Format::ALL {
            let what = CopySettings { size: Size::Longest(60), ..with(format) };
            let made = make(&sample(), &ColorSpace::srgb(), &what).unwrap();
            assert_eq!(made.size, [60, 40]);
            let read = image::load_from_memory(&made.bytes).unwrap().into_rgba8();
            let off = read.as_raw().iter().zip(&made.look).filter(|(a, b)| a.abs_diff(**b) > 1).count();
            assert!(off < 200, "{format:?}: {off}");
            let corner = if format == Format::Jpeg { 255 } else { 0 };
            assert!(made.look[3].abs_diff(corner) < 3, "{format:?}");
        }
    }

    #[test]
    fn a_jpeg_keeps_to_the_bytes_it_may_take() {
        let all = make(&sample(), &ColorSpace::srgb(), &with(Format::Jpeg)).unwrap();
        let most = (all.bytes.len() as u32 / 1000).max(2) - 1;
        let what = CopySettings { most: Some(most), ..with(Format::Jpeg) };
        let less = make(&sample(), &ColorSpace::srgb(), &what).unwrap();
        assert!(less.bytes.len() <= most as usize * 1000 && less.quality < all.quality, "{} at {}", less.bytes.len(), less.quality);
        let worse = CopySettings { quality: 30, ..with(Format::Jpeg) };
        assert!(make(&sample(), &ColorSpace::srgb(), &worse).unwrap().bytes.len() < all.bytes.len());
    }

    #[test]
    fn wide_colours_go_to_srgb_or_take_their_profile_along() {
        let space = ColorSpace::standard(Standard::DisplayP3);
        for format in [Format::Jpeg, Format::Png, Format::WebP] {
            let plain = make(&sample(), &space, &with(format)).unwrap();
            let tagged = make(&sample(), &space, &CopySettings { srgb: false, ..with(format) }).unwrap();
            let has = |bytes: &[u8]| {
                use image::ImageDecoder;
                let reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().unwrap();
                reader.into_decoder().unwrap().icc_profile().unwrap().is_some()
            };
            assert!(!has(&plain.bytes) && has(&tagged.bytes), "{format:?}");
            // Either way it looks the same.
            let off = plain.look.iter().zip(&tagged.look).map(|(a, b)| u64::from(a.abs_diff(*b))).sum::<u64>() / plain.look.len() as u64;
            assert!(off < 4, "{format:?}: {off}");
        }
    }
}
