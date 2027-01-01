//! Files to have printed: one flat picture in the inks of a press, as a PDF,
//! a TIFF or a Photoshop file.

use crate::composite::flatten_to_layer;
use crate::device::{Device, Sending, Which};
use crate::document::Document;
use crate::filename::Moment;
use crate::tiles::tile_index;
use serde::{Deserialize, Serialize};
use std::io::{BufWriter, Write};
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrintFile {
    #[default]
    Pdf,
    Tiff,
    Photoshop,
}

impl PrintFile {
    pub const ALL: [PrintFile; 3] = [PrintFile::Pdf, PrintFile::Tiff, PrintFile::Photoshop];

    pub fn name(self) -> &'static str {
        match self {
            PrintFile::Pdf => "PDF",
            PrintFile::Tiff => "TIFF",
            PrintFile::Photoshop => "Photoshop",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            PrintFile::Pdf => "One page, made to the rules of PDF/X-1a that printers ask for",
            PrintFile::Tiff => "A picture to place in a layout. Keeps 16 bits if the image has them",
            PrintFile::Photoshop => "The flattened picture, to go on with in Photoshop. Keeps 16 bits if the image has them",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            PrintFile::Pdf => "pdf",
            PrintFile::Tiff => "tif",
            PrintFile::Photoshop => "psd",
        }
    }
}

/// How to go about it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PrintSettings {
    pub device: Which,
    /// Bring all colours closer together, rather than only those the press
    /// has not got to the nearest it has.
    pub closer: bool,
    pub file: PrintFile,
    /// Pixels to an inch.
    pub ppi: u32,
    /// How much of the image on each side is cut off after printing, in
    /// millimetres.
    pub bleed: f32,
}

impl Default for PrintSettings {
    fn default() -> Self {
        Self { device: Which::default(), closer: false, file: PrintFile::default(), ppi: 300, bleed: 0.0 }
    }
}

impl PrintSettings {
    /// So many pixels in millimetres.
    pub fn length(&self, pixels: i32) -> f32 {
        pixels as f32 * 25.4 / self.ppi as f32
    }
}

/// The picture on white paper, without what is clear in it.
fn on_paper(doc: &Document) -> Vec<u16> {
    let flat = flatten_to_layer(doc.source());
    let bounds = doc.bounds();
    let w = bounds.width() as usize;
    let mut out = vec![65535u16; w * bounds.height() as usize * 4];
    flat.for_each_tile(bounds, |t, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let p = t[tile_index(x, y)];
                let i = (y as usize * w + x as usize) * 4;
                for c in 0..3 {
                    out[i + c] = p[c].saturating_add(65535 - p[3]);
                }
            }
        }
    });
    out
}

/// Write the image as these settings say. What comes back is to be told.
pub fn write(doc: &Document, settings: &PrintSettings, path: &Path) -> Result<String, String> {
    let device = settings.device.device()?;
    let sent = Sending::new(&doc.state.space, &device, settings.closer)?.send(&on_paper(doc))?;
    let (w, h, deep) = (doc.width() as u32, doc.height() as u32, doc.state.deep);
    let ppi = settings.ppi.max(1);
    crate::files::replace(path, |part| match settings.file {
        PrintFile::Pdf => {
            let sent: Vec<u8> = sent.iter().map(|v| to_8(*v)).collect();
            let page = Page { w, h, ppi, bleed: settings.bleed.max(0.0), title: &doc.name, at: Moment::now() };
            std::fs::write(part, pdf(&page, &sent, &device)?).map_err(|e| e.to_string())
        }
        PrintFile::Tiff => tiff(part, w, h, &sent, &device, deep, ppi),
        PrintFile::Photoshop => std::fs::write(part, crate::psd::write_sent(w, h, &sent, &device, deep, ppi)?).map_err(|e| e.to_string()),
    })?;
    Ok(format!("Saved {} for “{}”, {:.0} × {:.0} mm", path.display(), device.name, settings.length(w as i32), settings.length(h as i32)))
}

fn to_8(v: u16) -> u8 {
    ((v as u32 * 255 + 32767) / 65535) as u8
}

fn tiff(path: &Path, w: u32, h: u32, sent: &[u16], device: &Device, deep: bool, ppi: u32) -> Result<(), String> {
    use tiff::encoder::{Compression, Rational, TiffEncoder, TiffValue, colortype::*};
    use tiff::tags::{ResolutionUnit, Tag};
    fn go<C: ColorType>(path: &Path, size: (u32, u32), sent: &[C::Inner], icc: &[u8], ppi: u32) -> tiff::TiffResult<()>
    where
        [C::Inner]: TiffValue,
    {
        let file = BufWriter::new(std::fs::File::create(path)?);
        let mut encoder = TiffEncoder::new(file)?.with_compression(Compression::Lzw);
        let mut image = encoder.new_image::<C>(size.0, size.1)?;
        image.resolution(ResolutionUnit::Inch, Rational { n: ppi, d: 1 });
        image.encoder().write_tag(Tag::IccProfile, icc)?;
        image.write_data(sent)
    }
    let (size, icc) = ((w, h), device.icc());
    let small = || sent.iter().map(|v| to_8(*v)).collect::<Vec<u8>>();
    let done = match (device.channels(), deep) {
        (1, true) => go::<Gray16>(path, size, sent, icc, ppi),
        (1, false) => go::<Gray8>(path, size, &small(), icc, ppi),
        (3, true) => go::<RGB16>(path, size, sent, icc, ppi),
        (3, false) => go::<RGB8>(path, size, &small(), icc, ppi),
        (_, true) => go::<CMYK16>(path, size, sent, icc, ppi),
        (_, false) => go::<CMYK8>(path, size, &small(), icc, ppi),
    };
    done.map_err(|e| e.to_string())
}

/// What goes on the one page of a PDF.
struct Page<'a> {
    w: u32,
    h: u32,
    ppi: u32,
    bleed: f32,
    title: &'a str,
    at: Moment,
}

/// Text as PDF has it: the bytes of UTF-16 in hexadecimal numbers.
fn text(s: &str) -> String {
    let units = std::iter::once(0xfeff).chain(s.encode_utf16());
    format!("<{}>", units.map(|u| format!("{u:04x}")).collect::<String>())
}

/// A page the size of the picture, `bleed` of which is cut off all round.
fn pdf(page: &Page, sent: &[u8], device: &Device) -> Result<Vec<u8>, String> {
    let n = device.channels();
    let squeeze = |data: &[u8]| -> Result<Vec<u8>, String> {
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(data).and_then(|()| z.finish()).map_err(|e| e.to_string())
    };
    // Each number as how far it is from the one to its left packs smaller.
    let mut rows = sent.to_vec();
    for row in rows.chunks_exact_mut(page.w as usize * n) {
        for i in (n..row.len()).rev() {
            row[i] = row[i].wrapping_sub(row[i - n]);
        }
    }
    let (image, profile) = (squeeze(&rows)?, squeeze(device.icc())?);
    drop(rows);
    let points = |pixels: u32| pixels as f64 * 72.0 / page.ppi as f64;
    let (w, h) = (points(page.w), points(page.h));
    // Something has to be left.
    let cut = (page.bleed as f64 * 72.0 / 25.4).min(w / 3.0).min(h / 3.0);
    let content = format!("q {w:.4} 0 0 {h:.4} 0 0 cm /Im0 Do Q\n");
    let plain = match n {
        1 => "/DeviceGray",
        4 => "/DeviceCMYK",
        _ => "[/ICCBased 6 0 R]",
    };
    // Those rules know of inks only.
    let by_rule = n != 3;
    let at = page.at;
    let date = format!("(D:{:04}{:02}{:02}{:02}{:02}{:02})", at.year, at.month, at.day, at.hour, at.minute, at.second);
    let rule = if by_rule { " /GTS_PDFXVersion (PDF/X-1:2001) /GTS_PDFXConformance (PDF/X-1a:2001)" } else { "" };
    let (title, name) = (text(page.title), text(&device.name));
    let intent = if by_rule {
        format!(
            " /OutputIntents [<< /Type /OutputIntent /S /GTS_PDFX /OutputConditionIdentifier (Custom) /OutputCondition {name} /Info {name} \
             /DestOutputProfile 6 0 R >>]"
        )
    } else {
        String::new()
    };
    let objects: [(String, Option<&[u8]>); 7] = [
        (format!("<< /Type /Catalog /Pages 2 0 R{intent} >>"), None),
        ("<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(), None),
        (
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w:.4} {h:.4}] /BleedBox [0 0 {w:.4} {h:.4}] \
                 /TrimBox [{cut:.4} {cut:.4} {:.4} {:.4}] /Resources << /XObject << /Im0 5 0 R >> /ProcSet [/PDF /ImageC] >> /Contents 4 0 R >>",
                w - cut,
                h - cut
            ),
            None,
        ),
        (format!("<< /Length {} >>", content.len()), Some(content.as_bytes())),
        (
            format!(
                "<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace {plain} /BitsPerComponent 8 /Filter /FlateDecode \
                 /DecodeParms << /Predictor 2 /Colors {n} /BitsPerComponent 8 /Columns {} >> /Length {} >>",
                page.w,
                page.h,
                page.w,
                image.len()
            ),
            Some(&image),
        ),
        (format!("<< /N {n} /Filter /FlateDecode /Length {} >>", profile.len()), Some(&profile)),
        (
            format!("<< /Title {title} /Creator (Specks) /Producer (Specks) /CreationDate {date} /ModDate {date} /Trapped /False{rule} >>"),
            None,
        ),
    ];
    // The second line says that there is more in this than text.
    let mut out = b"%PDF-1.3\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut places = Vec::new();
    for (i, (about, data)) in objects.iter().enumerate() {
        places.push(out.len());
        out.extend(format!("{} 0 obj\n{about}\n", i + 1).bytes());
        if let Some(data) = data {
            out.extend(b"stream\n");
            out.extend(*data);
            out.extend(b"\nendstream\n");
        }
        out.extend(b"endobj\n");
    }
    let table = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", places.len() + 1).bytes());
    for place in &places {
        out.extend(format!("{place:010} 00000 n \n").bytes());
    }
    // Any number that other files are unlikely to have.
    let mut id: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    for v in date.bytes().chain(image.iter().copied()) {
        id = (id ^ v as u128).wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
    }
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R /Info 7 0 R /ID [<{id:032x}> <{id:032x}>] >>\nstartxref\n{table}\n%%EOF\n",
            places.len() + 1
        )
        .bytes(),
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;
    use crate::io;
    use crate::tiles::{TileLayer, px_to_rgba8};

    fn image() -> Document {
        let mut doc = Document::empty(1, "Plakat “ö”", 70, 40);
        let mut pixels = TileLayer::new(70, 40);
        pixels.for_each_tile_mut(crate::tiles::IRect::from_size(70, 30), |t, r| {
            for y in r.y0..r.y1 {
                for x in r.x0..r.x1 {
                    let c = if x < 35 { Rgba::from_u8(190, 120, 90) } else { Rgba::from_u8(90, 120, 140) };
                    t[tile_index(x, y)] = c.to_px();
                }
            }
        });
        doc.push_layer("Paint", pixels);
        doc
    }

    #[test]
    fn what_is_saved_for_print_opens_with_the_colours_it_had() {
        let dir = std::env::temp_dir().join(format!("specks-print-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut doc = image();
        for deep in [false, true] {
            doc.state.deep = deep;
            for file in [PrintFile::Tiff, PrintFile::Photoshop] {
                let settings = PrintSettings { file, ..PrintSettings::default() };
                let path = dir.join(format!("picture.{}", file.extension()));
                let told = write(&doc, &settings, &path).unwrap();
                assert!(told.contains("6 × 3 mm"), "{told}");
                let (back, note) = io::load_noted(&path, 2).unwrap();
                assert!(note.unwrap().contains("FOGRA39L") && back.path.is_none());
                assert_eq!((back.width(), back.height(), back.state.deep), (70, 40, deep));
                let to_srgb = back.state.space.to_srgb().unwrap();
                let flat = to_srgb.layer(&flatten_to_layer(back.source()));
                for (at, want) in [((5, 5), [190, 120, 90]), ((60, 5), [90, 120, 140]), ((5, 35), [255; 3])] {
                    let got = px_to_rgba8(flat.get(at.0, at.1));
                    assert!(got[3] == 255 && (0..3).all(|i| got[i].abs_diff(want[i]) < 5), "{file:?} {got:?} {want:?}");
                }
            }
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_pdf_says_where_everything_in_it_is() {
        let doc = image();
        let device = Which::default().device().unwrap();
        let sent = vec![10u8; 70 * 40 * 4];
        let at = Moment { year: 2026, month: 3, day: 4, hour: 5, minute: 6, second: 7 };
        let page = Page { w: 70, h: 40, ppi: 72, bleed: 2.0, title: &doc.name, at };
        let file = pdf(&page, &sent, &device).unwrap();
        let find = |what: &[u8]| file.windows(what.len()).position(|w| w == what);
        let table = find(b"xref\n0 8\n").unwrap();
        let lines = String::from_utf8_lossy(&file[table..]).into_owned();
        for (i, line) in lines.lines().skip(3).take(7).enumerate() {
            let place: usize = line[..10].parse().unwrap();
            assert!(file[place..].starts_with(format!("{} 0 obj\n", i + 1).as_bytes()));
        }
        assert!(lines.contains(&format!("startxref\n{table}\n")));
        assert!(find(b"/TrimBox [5.6693 5.6693 64.3307 34.3307]").is_some() && find(b"/CreationDate (D:20260304050607)").is_some());
    }
}
