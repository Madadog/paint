//! How large an image is on paper: how many of its pixels go to an inch,
//! sheets and units to measure it by, and where files say so.

use std::io::{Read, Result, Seek, SeekFrom, Write};

/// What is printed well seen from near.
pub const USUAL: f32 = 300.0;
pub const RANGE: std::ops::RangeInclusive<f32> = 1.0..=9600.0;

const MM: f64 = 25.4;

/// Sheets, in millimetres, upright.
pub const SHEETS: [(&str, f64, f64); 10] = [
    ("A3", 297.0, 420.0),
    ("A4", 210.0, 297.0),
    ("A5", 148.0, 210.0),
    ("A6", 105.0, 148.0),
    ("B4 (Japan)", 257.0, 364.0),
    ("B5 (Japan)", 182.0, 257.0),
    ("Letter", 215.9, 279.4),
    ("Tabloid, comic page", 279.4, 431.8),
    ("Postcard", 100.0, 148.0),
    ("Photo 10 × 15 cm", 102.0, 152.0),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Unit {
    #[default]
    Pixels,
    Millimetres,
    Inches,
}

impl Unit {
    pub const ALL: [Unit; 3] = [Unit::Pixels, Unit::Millimetres, Unit::Inches];

    pub fn name(self) -> &'static str {
        ["Pixels", "Millimetres", "Inches"][self as usize]
    }

    pub fn short(self) -> &'static str {
        [" px", " mm", " in"][self as usize]
    }

    pub fn decimals(self) -> usize {
        [0, 1, 2][self as usize]
    }

    /// How many pixels one is.
    pub fn pixels(self, ppi: f32) -> f64 {
        match self {
            Unit::Pixels => 1.0,
            Unit::Millimetres => f64::from(ppi) / MM,
            Unit::Inches => f64::from(ppi),
        }
    }
}

/// A size being typed, in pixels but not rounded to whole ones, so that
/// going from unit to unit loses nothing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measure {
    pub size: [f64; 2],
    pub unit: Unit,
    pub ppi: f32,
}

impl Measure {
    pub fn new(w: i32, h: i32, unit: Unit, ppi: f32) -> Self {
        Self { size: [f64::from(w), f64::from(h)], unit, ppi }
    }

    pub fn whole(&self, most: i32) -> (i32, i32) {
        let [w, h] = self.size.map(|v| (v.round() as i32).clamp(1, most));
        (w, h)
    }

    /// With more or fewer pixels to an inch, what is measured on paper stays
    /// as large there, and what is measured in pixels keeps them.
    pub fn set_ppi(&mut self, ppi: f32) {
        let ppi = ppi.clamp(*RANGE.start(), *RANGE.end());
        if self.unit != Unit::Pixels {
            self.size = self.size.map(|v| v * f64::from(ppi / self.ppi));
        }
        self.ppi = ppi;
    }

    /// An upright sheet.
    pub fn set_sheet(&mut self, w: f64, h: f64) {
        self.unit = if self.unit == Unit::Pixels { Unit::Millimetres } else { self.unit };
        self.size = [w, h].map(|v| v * Unit::Millimetres.pixels(self.ppi));
    }
}

/// “210 × 297 mm”.
pub fn told(w: i32, h: i32, ppi: f32) -> String {
    let mm = |v: i32| f64::from(v) * MM / f64::from(ppi);
    let places = if mm(w.min(h)) < 20.0 { 1 } else { 0 };
    format!("{:.places$} × {:.places$} mm", mm(w), mm(h))
}

/// What a file says, if it can be meant.
fn sensible(ppi: f64) -> Option<f32> {
    // Most are whole, and came through centimetres or metres.
    let ppi = if (ppi - ppi.round()).abs() < 0.03 { ppi.round() } else { ppi };
    (10.0..=9600.0).contains(&ppi).then_some(ppi as f32)
}

/// Where a TIFF or a BMP, PNG or JPEG file says how large it is.
enum Place {
    /// At this place it can be written, over as much as is there or between
    /// what is before and after.
    Png {
        at: u64,
        old: u64,
    },
    Jpeg {
        at: u64,
        old: u64,
    },
    Bmp,
    Tiff(Tiff),
}

struct Tiff {
    big_end: bool,
    /// Tag, type, how many, and the value or where it is, as in the file.
    entries: Vec<(u16, [u8; 10])>,
    next: [u8; 4],
}

impl Tiff {
    fn u16(&self, b: &[u8]) -> u16 {
        let b = [b[0], b[1]];
        if self.big_end { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) }
    }

    fn u32(&self, b: &[u8]) -> u32 {
        let b = [b[0], b[1], b[2], b[3]];
        if self.big_end { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) }
    }

    fn two(&self, v: u16) -> [u8; 2] {
        if self.big_end { v.to_be_bytes() } else { v.to_le_bytes() }
    }

    fn four(&self, v: u32) -> [u8; 4] {
        if self.big_end { v.to_be_bytes() } else { v.to_le_bytes() }
    }
}

fn bytes<const N: usize>(file: &mut impl Read) -> Result<[u8; N]> {
    let mut out = [0; N];
    file.read_exact(&mut out)?;
    Ok(out)
}

/// Look for the place, and what stands there.
fn find(file: &mut (impl Read + Seek)) -> Result<Option<(Place, Option<f32>)>> {
    file.rewind()?;
    let head = bytes::<8>(file)?;
    if head == *b"\x89PNG\r\n\x1a\n" {
        let mut at = 8;
        loop {
            file.seek(SeekFrom::Start(at))?;
            let size = u64::from(u32::from_be_bytes(bytes(file)?));
            match &bytes::<4>(file)? {
                b"pHYs" => {
                    let [x, metres] = [bytes::<4>(file)?, {
                        bytes::<4>(file)?;
                        [bytes::<1>(file)?[0], 0, 0, 0]
                    }];
                    let ppi = (metres[0] == 1).then(|| f64::from(u32::from_be_bytes(x)) * MM / 1000.0);
                    return Ok(Some((Place::Png { at, old: size + 12 }, ppi.and_then(sensible))));
                }
                b"IDAT" | b"IEND" => return Ok(Some((Place::Png { at, old: 0 }, None))),
                _ => at += size + 12,
            }
        }
    }
    if head[..2] == [0xff, 0xd8] {
        file.seek(SeekFrom::Start(2))?;
        let b = bytes::<18>(file)?;
        if b[..2] != [0xff, 0xe0] || b[4..9] != *b"JFIF\0" {
            return Ok(Some((Place::Jpeg { at: 2, old: 0 }, from_camera(file).ok().flatten())));
        }
        let x = f64::from(u16::from_be_bytes([b[12], b[13]]));
        let ppi = match b[11] {
            1 => sensible(x),
            2 => sensible(x * 2.54),
            _ => from_camera(file).ok().flatten(),
        };
        return Ok(Some((Place::Jpeg { at: 2, old: 2 + u64::from(u16::from_be_bytes([b[2], b[3]])) }, ppi)));
    }
    if head[..2] == *b"BM" {
        file.seek(SeekFrom::Start(14))?;
        let b = bytes::<28>(file)?;
        // An older kind has no place for it.
        if u32::from_le_bytes([b[0], b[1], b[2], b[3]]) < 40 {
            return Ok(None);
        }
        return Ok(Some((Place::Bmp, sensible(f64::from(u32::from_le_bytes([b[24], b[25], b[26], b[27]])) * MM / 1000.0))));
    }
    if [*b"II\x2a\0", *b"MM\0\x2a"].contains(&[head[0], head[1], head[2], head[3]]) {
        let mut tiff = Tiff { big_end: head[0] == b'M', entries: Vec::new(), next: [0; 4] };
        file.seek(SeekFrom::Start(u64::from(tiff.u32(&head[4..]))))?;
        let count = tiff.u16(&bytes::<2>(file)?);
        for _ in 0..count {
            let tag = tiff.u16(&bytes::<2>(file)?);
            tiff.entries.push((tag, bytes(file)?));
        }
        tiff.next = bytes(file)?;
        let entry = |tag: u16| tiff.entries.iter().find(|e| e.0 == tag).map(|e| e.1);
        let mut ppi = None;
        if let Some(across) = entry(282) {
            file.seek(SeekFrom::Start(u64::from(tiff.u32(&across[6..]))))?;
            let b = bytes::<8>(file)?;
            let much = f64::from(tiff.u32(&b)) / f64::from(tiff.u32(&b[4..]).max(1));
            ppi = match entry(296).map_or(2, |b| tiff.u16(&b[6..])) {
                2 => sensible(much),
                3 => sensible(much * 2.54),
                _ => None,
            };
        }
        return Ok(Some((Place::Tiff(tiff), ppi)));
    }
    Ok(None)
}

/// What a camera or a scanner wrote into a JPEG file, in a TIFF file of its
/// own within it.
fn from_camera(file: &mut (impl Read + Seek)) -> Result<Option<f32>> {
    let mut at = 2;
    loop {
        file.seek(SeekFrom::Start(at))?;
        let b = bytes::<4>(file)?;
        // The picture itself begins, or this is no list of parts.
        if b[0] != 0xff || b[1] == 0xda {
            return Ok(None);
        }
        let size = u16::from_be_bytes([b[2], b[3]]);
        if b[1] == 0xe1 && size > 8 {
            let mut part = vec![0; usize::from(size) - 2];
            file.read_exact(&mut part)?;
            if let Some(tiff) = part.strip_prefix(b"Exif\0\0") {
                // Cameras say 72 where they mean nothing by it.
                let said = matches!(tiff.get(..2), Some(b"II" | b"MM")).then(|| read(std::io::Cursor::new(tiff))).flatten();
                return Ok(said.filter(|ppi| *ppi != 72.0));
            }
        }
        at += 2 + u64::from(size.max(2));
    }
}

/// How many pixels go to an inch, if the file is a picture that says so.
pub fn read(mut file: impl Read + Seek) -> Option<f32> {
    find(&mut file).ok()??.1
}

/// A picture file, made to say how many pixels go to an inch. Of a kind with
/// no place for that it stays as it is.
pub fn stamp(mut file: Vec<u8>, ppi: f32) -> Vec<u8> {
    let Ok(Some((place, _))) = find(&mut std::io::Cursor::new(&file)) else { return file };
    let metre = (f64::from(ppi) * 1000.0 / MM).round() as u32;
    let mut put = |at: u64, old: u64, new: Vec<u8>| {
        let from = (at as usize).min(file.len());
        let to = (from + old as usize).min(file.len());
        file.splice(from..to, new);
    };
    match place {
        Place::Png { at, old } => {
            let mut said = b"pHYs".to_vec();
            said.extend(metre.to_be_bytes().repeat(2));
            said.push(1);
            let mut sum = flate2::Crc::new();
            sum.update(&said);
            put(at, old, [&9u32.to_be_bytes()[..], &said, &sum.sum().to_be_bytes()].concat());
        }
        Place::Jpeg { at, old } => {
            let much = (ppi.round() as u16).to_be_bytes().repeat(2);
            put(at, old, [&b"\xff\xe0\0\x10JFIF\0\x01\x02\x01"[..], &much, &[0, 0]].concat());
        }
        Place::Bmp => put(38, 8, metre.to_le_bytes().repeat(2)),
        Place::Tiff(tiff) => {
            // A new list of what is in it goes at the end, as does what
            // does not fit in the list.
            if file.len() % 2 == 1 {
                file.push(0);
            }
            let much = file.len() as u32;
            file.extend([tiff.four((ppi * 1000.0).round() as u32), tiff.four(1000)].concat());
            let list = file.len() as u32;
            let entry = |kind: u16, value: [u8; 4]| -> [u8; 10] {
                let all = [&tiff.two(kind)[..], &tiff.four(1), &value].concat();
                std::array::from_fn(|i| all[i])
            };
            let inch = tiff.two(2);
            let mut entries: Vec<_> = tiff.entries.iter().copied().filter(|e| ![282, 283, 296].contains(&e.0)).collect();
            entries.extend([(282, entry(5, tiff.four(much))), (283, entry(5, tiff.four(much)))]);
            entries.push((296, entry(3, [inch[0], inch[1], 0, 0])));
            entries.sort_by_key(|e| e.0);
            file.extend(tiff.two(entries.len() as u16));
            for (tag, rest) in entries {
                file.extend(tiff.two(tag));
                file.extend(rest);
            }
            file.extend(tiff.next);
            file[4..8].copy_from_slice(&tiff.four(list));
        }
    }
    file
}

/// The same for a file on disk, which must not be one that matters yet.
pub fn stamp_file(path: &std::path::Path, ppi: f32) -> Result<()> {
    let stamped = stamp(std::fs::read(path)?, ppi);
    std::fs::File::create(path)?.write_all(&stamped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageFormat;
    use std::io::Cursor;

    #[test]
    fn every_kind_of_file_says_how_large_it_is() {
        let picture = image::RgbImage::from_fn(31, 17, |x, y| image::Rgb([x as u8 * 8, y as u8 * 9, 40]));
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::Bmp, ImageFormat::Tiff] {
            let mut file = Cursor::new(Vec::new());
            picture.write_to(&mut file, format).unwrap();
            let plain = image::load_from_memory_with_format(file.get_ref(), format).unwrap();
            for ppi in [300.0, 72.0, 600.0, 350.0] {
                // Once new, then over what is there.
                file = Cursor::new(stamp(file.into_inner(), ppi));
                assert_eq!(read(&mut file), Some(ppi), "{format:?}");
            }
            assert_eq!(image::load_from_memory_with_format(file.get_ref(), format).unwrap(), plain, "{format:?}");
            // Cut short anywhere, nothing worse happens than that it is not told.
            for n in 0..file.get_ref().len().min(400) {
                let part = file.get_ref()[..n].to_vec();
                read(Cursor::new(&part));
                stamp(part, 100.0);
            }
        }
        assert_eq!(stamp(b"something else".to_vec(), 300.0), b"something else");
    }

    #[test]
    fn what_a_camera_says_is_read_unless_it_means_nothing() {
        let picture = image::RgbImage::new(8, 8);
        let mut file = Cursor::new(Vec::new());
        picture.write_to(&mut file, ImageFormat::Jpeg).unwrap();
        let file = file.into_inner();
        // Without the part that begins most files, as from a camera.
        let rest = if file[2..4] == [0xff, 0xe0] { &file[4 + usize::from(file[5])..] } else { &file[2..] };
        for (ppi, said) in [(300.0, Some(300.0)), (72.0, None)] {
            let mut tiff = Cursor::new(Vec::new());
            image::GrayImage::new(1, 1).write_to(&mut tiff, ImageFormat::Tiff).unwrap();
            let part = [&b"Exif\0\0"[..], &stamp(tiff.into_inner(), ppi)].concat();
            let size = (part.len() as u16 + 2).to_be_bytes();
            let note = b"\xff\xfe\0\x05abc";
            let whole = [&[0xff, 0xd8][..], note, &[0xff, 0xe1], &size, &part, rest].concat();
            assert_eq!(read(Cursor::new(&whole)), said);
            assert!(image::load_from_memory(&whole).is_ok());
            for n in 0..whole.len().min(300) {
                read(Cursor::new(&whole[..n]));
            }
        }
    }

    #[test]
    fn sizes_go_from_unit_to_unit() {
        let mut m = Measure::new(1000, 2000, Unit::Pixels, 300.0);
        m.set_sheet(210.0, 297.0);
        assert_eq!(m.whole(30000), (2480, 3508));
        m.set_ppi(600.0);
        m.set_ppi(150.0);
        m.set_ppi(300.0);
        assert_eq!(m.whole(30000), (2480, 3508));
        m.unit = Unit::Pixels;
        m.set_ppi(150.0);
        assert_eq!(m.whole(30000), (2480, 3508));
        assert_eq!(told(2480, 3508, 300.0), "210 × 297 mm");
        m.size.swap(0, 1);
        m.set_sheet(210.0, 297.0);
        assert_eq!(m.whole(30000), (1240, 1754));
    }
}
