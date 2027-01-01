//! Pictures meant for a printing press: JPEG and TIFF files in cyan,
//! magenta, yellow and black, or in CIE Lab, and the colours that they are.
//! Photoshop's own files in these are read in [`crate::psd`].

use crate::colorspace::{ColorSpace, Standard};
use crate::device::{self, Device, Press, Taking, Which};
use image::metadata::Orientation;
use image::{DynamicImage, ImageFormat};
use std::path::Path;

/// A picture that has been made one of red, green and blue.
pub struct Printed {
    pub image: DynamicImage,
    /// The space its colours are in now.
    pub space: ColorSpace,
    /// Whether it came with 16 bits to a channel.
    pub deep: bool,
    /// What has been done, to be told.
    pub note: String,
}

/// Read a file, if it is one of these.
pub fn read(path: &Path, format: ImageFormat) -> Option<Result<Printed, String>> {
    // Most of what can be printed is in this one.
    let space = || ColorSpace::standard(Standard::AdobeRgb);
    match format {
        ImageFormat::Jpeg => jpeg(&std::fs::read(path).ok()?, space),
        ImageFormat::Tiff => tiff(path, space),
        _ => None,
    }
}

/// A picture in greys, which a profile says how light they are, in sRGB. None
/// if it is not that.
pub fn greys(image: &DynamicImage, icc: &[u8]) -> Option<(DynamicImage, String)> {
    let device = Device::read(icc).ok().filter(|d| d.channels() == 1 && !image.color().has_color())?;
    let pixels = image.to_luma_alpha16();
    let sent: Vec<u16> = pixels.pixels().map(|p| p.0[0]).collect();
    let mut out = Taking::new(&device, &ColorSpace::srgb()).ok()?.take(&sent).ok()?;
    out.chunks_exact_mut(4).zip(pixels.pixels()).for_each(|(o, p)| o[3] = p.0[1]);
    let image = upright(pixels.width(), pixels.height(), out, None).ok()?;
    Some((image, format!("Its greys (“{}”) became those of sRGB.", device.name)))
}

fn upright(w: u32, h: u32, pixels: Vec<u16>, orientation: Option<Orientation>) -> Result<DynamicImage, String> {
    let image = image::ImageBuffer::from_raw(w, h, pixels).ok_or("it is cut short")?;
    let mut image = DynamicImage::ImageRgba16(image);
    if let Some(o) = orientation {
        image.apply_orientation(o);
    }
    Ok(image)
}

/// Whether a JPEG says that Adobe's programs wrote it, which write how much
/// paper the inks leave and not how much there is of them.
fn by_adobe(jpeg: &[u8]) -> bool {
    let mut at = 2;
    while let Some(&[0xff, mark, high, low]) = jpeg.get(at..at + 4) {
        if mark == 0xda {
            break;
        }
        if mark == 0xee && jpeg.get(at + 4..at + 9) == Some(b"Adobe") {
            return true;
        }
        at += 2 + u16::from_be_bytes([high, low]) as usize;
    }
    false
}

fn jpeg(bytes: &[u8], space: impl Fn() -> ColorSpace) -> Option<Result<Printed, String>> {
    use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace as Parts, options::DecoderOptions};
    let mut decoder = zune_jpeg::JpegDecoder::new(ZCursor::new(bytes));
    decoder.decode_headers().ok()?;
    let parts = decoder.input_colorspace().filter(|p| matches!(p, Parts::CMYK | Parts::YCCK))?;
    decoder.set_options(DecoderOptions::default().jpeg_set_out_colorspace(parts));
    let info = decoder.info()?;
    let pixels = match decoder.decode() {
        Ok(pixels) => pixels,
        Err(e) => return Some(Err(e.to_string())),
    };
    let flip = if by_adobe(bytes) { 65535 } else { 0 };
    let inks = pixels.as_chunks::<4>().0.iter().flat_map(|&p| {
        let [c, m, y, k] = p.map(|v| v as f32);
        let sent = if parts == Parts::YCCK {
            // Three of them went as light and two colours.
            let (cb, cr) = (m - 128.0, y - 128.0);
            [c + 1.402 * cr, c - 0.344136 * cb - 0.714136 * cr, c + 1.772 * cb].map(|v| 255.0 - v)
        } else {
            [c, m, y]
        };
        [sent[0], sent[1], sent[2], k].map(|v| (v.round().clamp(0.0, 255.0) as u16 * 257) ^ flip)
    });
    let (inks, space) = (inks.collect::<Vec<u16>>(), space());
    let orientation = decoder.exif().and_then(|e| Orientation::from_exif_chunk(e));
    Some(of_inks(&inks, decoder.icc_profile().as_deref(), &space).and_then(|(pixels, note)| {
        let image = upright(info.width as u32, info.height as u32, pixels, orientation)?;
        Ok(Printed { image, space, deep: false, note })
    }))
}

/// The decoder will not hear of Lab. Its numbers lie in a TIFF as red, green
/// and blue do, though, so the file is made to say that it has those. Returns
/// whether it was Lab, and if so, whether two of the numbers go below zero.
fn hide_lab(file: &mut [u8]) -> Option<bool> {
    let little = file.starts_with(b"II*\0");
    if !little && !file.starts_with(b"MM\0*") {
        return None;
    }
    let short =
        |at: usize| Some(file.get(at..at + 2)?.try_into().map(if little { u16::from_le_bytes } else { u16::from_be_bytes }).unwrap());
    let long =
        |at: usize| Some(file.get(at..at + 4)?.try_into().map(if little { u32::from_le_bytes } else { u32::from_be_bytes }).unwrap());
    let find = || {
        let first = long(4)? as usize;
        let mut entries = (0..short(first)? as usize).map(|i| first + 2 + i * 12);
        let at = entries.find(|at| short(*at) == Some(262))? + 8;
        let signed = match short(at)? {
            8 => true,
            9 => false,
            _ => return None,
        };
        Some((at, signed))
    };
    let (at, signed) = find()?;
    file[at..at + 2].copy_from_slice(&if little { 2u16.to_le_bytes() } else { 2u16.to_be_bytes() });
    Some(signed)
}

fn tiff(path: &Path, space: impl Fn() -> ColorSpace) -> Option<Result<Printed, String>> {
    use tiff::{ColorType, decoder::DecodingResult, tags::Tag};
    let mut file = std::fs::read(path).ok()?;
    let lab = hide_lab(&mut file);
    let mut decoder = tiff::decoder::Decoder::new(std::io::Cursor::new(file)).ok()?;
    let n = match decoder.colortype().ok()? {
        ColorType::CMYK(8 | 16) => 4,
        ColorType::CMYKA(8 | 16) => 5,
        ColorType::RGB(8 | 16) | ColorType::RGBA(8 | 16) if lab.is_some() => 3,
        _ => return None,
    };
    let space = space();
    let mut read = || {
        let (w, h) = decoder.dimensions().map_err(|e| e.to_string())?;
        let icc = decoder.get_tag_u8_vec(Tag::IccProfile).ok();
        let orientation = decoder.find_tag_unsigned::<u8>(Tag::Orientation).ok().flatten();
        let mut all = DecodingResult::U8(Vec::new());
        decoder.read_image_to_buffer(&mut all).map_err(|e| e.to_string())?;
        let (deep, mut all) = match all {
            DecodingResult::U8(v) => (false, v.into_iter().map(|v| v as u16 * 257).collect::<Vec<u16>>()),
            DecodingResult::U16(v) => (true, v),
            _ => return Err("its numbers are of a kind that is not known".to_owned()),
        };
        let size = w as usize * h as usize;
        if size == 0 || all.len() % size != 0 || all.len() / size < n {
            return Err("it is cut short".to_owned());
        }
        if decoder.find_tag_unsigned::<u16>(Tag::PlanarConfiguration).ok().flatten() == Some(2) {
            // Channel by channel, as it is then, and not pixel by pixel.
            all = (0..size).flat_map(|i| (0..n).map(move |c| (c, i))).map(|(c, i)| all[c * size + i]).collect();
        }
        let n = all.len() / size;
        let (pixels, note) = if let Some(signed) = lab {
            let of = |p: &[u16]| {
                // The two that say which colour go below zero, or start from
                // the middle of what there is room for.
                let side = |v: u16| match (signed, deep) {
                    (true, true) => v as i16 as f32 / 256.0,
                    (true, false) => (v / 257) as u8 as i8 as f32,
                    (false, true) => v as f32 / 256.0 - 128.0,
                    (false, false) => v as f32 / 257.0 - 128.0,
                };
                [p[0] as f32 / 655.35, side(p[1]), side(p[2])]
            };
            (device::take_lab(all.chunks_exact(n).map(of), &space)?, format!("Its Lab colours became {}.", space.name()))
        } else {
            let inks: Vec<u16> = all.chunks_exact(n).flat_map(|p| p[..4].iter().copied()).collect();
            let (mut pixels, note) = of_inks(&inks, icc.as_deref(), &space)?;
            if n > 4 {
                pixels.chunks_exact_mut(4).zip(all.chunks_exact(n)).for_each(|(p, sent)| p[3] = sent[4]);
            }
            (pixels, note)
        };
        let image = upright(w, h, pixels, orientation.and_then(Orientation::from_exif))?;
        Ok(Printed { image, space: space.clone(), deep, note })
    };
    Some(read())
}

/// The colours of inks, and what to say about them.
fn of_inks(inks: &[u16], icc: Option<&[u8]>, space: &ColorSpace) -> Result<(Vec<u16>, String), String> {
    let own = icc.and_then(|icc| Device::read(icc).ok()).filter(Device::inks);
    let note = device::taken(own.as_ref(), space);
    let device = own.map_or_else(|| Which::Press(Press::default()).device(), Ok)?;
    Ok((Taking::new(&device, space)?.take(inks)?, note))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tiff_in_lab_has_its_colours() {
        let dir = std::env::temp_dir().join(format!("specks-lab-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("lab.tif");
        // A red, a green and a blue, the last two numbers below zero or not.
        let lab: [i8; 9] = [54, 64, 54, 60, -50, 40, 40, 10, -60];
        let numbers: Vec<u8> = lab.chunks(3).flat_map(|c| [(c[0] as f32 * 2.55) as u8, c[1] as u8, c[2] as u8]).collect();
        let mut file = std::io::Cursor::new(Vec::new());
        tiff::encoder::TiffEncoder::new(&mut file).unwrap().write_image::<tiff::encoder::colortype::RGB8>(3, 1, &numbers).unwrap();
        let mut file = file.into_inner();
        assert_eq!(hide_lab(&mut file), None);
        // Say that they are Lab, as the other way round is done when reading.
        let first = u32::from_le_bytes(file[4..8].try_into().unwrap()) as usize;
        let at = (0..30).map(|i| first + 2 + i * 12).find(|at| file[*at..*at + 2] == [6, 1]).unwrap();
        file[at + 8] = 8;
        std::fs::write(&path, &file).unwrap();
        let p = read(&path, ImageFormat::Tiff).unwrap().unwrap();
        assert!(!p.deep && p.note.contains("Lab"));
        let image = p.image.to_rgb8();
        let strongest: Vec<usize> = image.pixels().map(|p| (0..3).max_by_key(|i| p.0[*i]).unwrap()).collect();
        assert_eq!(strongest, [0, 1, 2]);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_jpeg_says_which_way_round_its_inks_are() {
        assert!(by_adobe(b"\xff\xd8\xff\xe0\0\x04ab\xff\xee\0\x0eAdobe\0\x64\0\0\0\0\0"));
        assert!(!by_adobe(b"\xff\xd8\xff\xe0\0\x09Adobe..\xff\xda"));
    }
}
