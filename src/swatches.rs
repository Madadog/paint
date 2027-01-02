//! The files that other programs keep palettes in, besides the texts that
//! [`crate::palette`] reads: Adobe's swatches (`.ase`, `.aco`, `.act` and the
//! colour books, `.acb`), Krita's `.kpl`, Procreate's `.swatches`, the
//! palettes of Windows, and lists of colours in XML.

use crate::adobe::Bytes;
use crate::color::{Rgba, px_to_f};
use crate::colorspace::ColorSpace;
use crate::composite::flatten_to_layer;
use crate::device::{self, Press, Taking, Which};
use crate::document::Document;
use crate::palette::{MAX_COLORS, Palette};
use std::collections::HashSet;
use std::io::{Cursor, Read};
use std::path::Path;

/// What a palette can be read from, and written as. Anything else with that
/// ending is read for what it is.
pub const READABLE: &[&str] = &["gpl", "ase", "aco", "act", "acb", "kpl", "swatches", "pal", "hex", "txt", "sbz", "xml", "soc"];
pub const WRITABLE: &[(&str, &str)] = &[
    ("gpl", "GIMP, Krita and others"),
    ("ase", "Adobe's programs"),
    ("aco", "Photoshop swatches"),
    ("act", "Photoshop colour table"),
    ("swatches", "Procreate"),
    ("pal", "JASC, Aseprite"),
    ("hex", "Hex colours"),
    ("txt", "Paint.NET"),
];

/// Whether this is a file of nothing but colours. Adobe's swatches end as some
/// of Aseprite's pictures do.
pub fn is_one(path: &Path) -> bool {
    let ending = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    match &*ending {
        "ase" => {
            let mut start = [0; 4];
            std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut start)).is_ok() && start == *b"ASEF"
        }
        "txt" | "xml" => false,
        ending => READABLE.contains(&ending),
    }
}

/// A colour in the way its file says it. Shares are from 0 to 1, and inks at
/// their fullest at 1.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Said {
    Rgb([f32; 3]),
    Hsv([f32; 3]),
    Inks([f32; 4]),
    Lab([f32; 3]),
    Grey(f32),
}

/// What came of a file.
#[derive(Debug)]
pub struct Taken {
    pub palette: Palette,
    /// How many colours the file has, which can be more than are taken in.
    pub of: usize,
}

const SHORT: &str = "the file ends too soon";

/// Read whatever palette a file holds. `fallback` is its name if the file has
/// none.
pub fn read(bytes: &[u8], fallback: &str) -> Result<Taken, String> {
    let (name, mut said) = match bytes {
        [b'A', b'S', b'E', b'F', ..] => exchange(Bytes(&bytes[4..]))?,
        [b'8', b'B', b'C', b'B', ..] => book(Bytes(&bytes[4..]))?,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'P', b'A', b'L', b' ', rest @ ..] => (String::new(), windows(rest)?),
        [b'P', b'K', 3, 4, ..] => zipped(bytes)?,
        [0, 1 | 2, ..] if swatches(Bytes(bytes)).is_ok() => (String::new(), swatches(Bytes(bytes))?),
        _ if matches!(bytes.len(), 768 | 772) && std::str::from_utf8(bytes).is_err() || bytes.len() == 772 && bytes[768] < 2 => {
            (String::new(), table(bytes))
        }
        _ => {
            let text = String::from_utf8_lossy(bytes);
            let text = text.trim_start_matches('\u{feff}');
            if !text.trim_start().starts_with('<') {
                let palette = Palette::parse(text, fallback)?;
                return Ok(Taken { of: palette.colors.len(), palette });
            }
            listed(text)?
        }
    };
    if said.is_empty() {
        return Err("there are no colours in it".to_owned());
    }
    let of = said.len();
    said.truncate(MAX_COLORS);
    let name = if name.trim().is_empty() { fallback.to_owned() } else { name.trim().to_owned() };
    Ok(Taken { palette: Palette { name, colors: shown(&said)? }, of })
}

/// The colours of a picture, in the order they come in, as palettes are often
/// handed out; or those that its file has a list of.
pub fn of_picture(d: &Document, name: &str) -> Result<Taken, String> {
    let mut colors: Vec<Rgba> = d.file_palette.clone().unwrap_or_default();
    if colors.is_empty() {
        let flat = flatten_to_layer(d.source());
        let convert = d.state.space.to_srgb();
        let mut seen = HashSet::new();
        for y in 0..d.height() {
            for x in 0..d.width() {
                let p = flat.get(x, y);
                if p[3] >= 32768 && seen.insert(p) {
                    if seen.len() > 4 * MAX_COLORS {
                        return Err(MANY.to_owned());
                    }
                    let c = Rgba::from_premul(px_to_f(p));
                    let c = Rgba { a: 1.0, ..convert.map_or(c, |k| k.rgba(c)) };
                    if !colors.iter().any(|o| o.to_rgb8() == c.to_rgb8()) {
                        colors.push(c);
                    }
                }
            }
        }
    }
    match colors.len() {
        0 => Err("the picture is empty".to_owned()),
        n if n > MAX_COLORS => Err(MANY.to_owned()),
        of => Ok(Taken { palette: Palette { name: name.to_owned(), colors }, of }),
    }
}

const MANY: &str =
    "the picture has too many colours to be a palette. Open it and use Pixel ▸ Palette from Image, which finds those that stand for them";

/// What they look like.
fn shown(said: &[Said]) -> Result<Vec<Rgba>, String> {
    let space = ColorSpace::srgb();
    let of = |c: &[u16]| Rgba::rgb(c[0] as f32 / 65535.0, c[1] as f32 / 65535.0, c[2] as f32 / 65535.0);
    // Profiles take a while to get ready, so each sort goes at one go.
    let inks: Vec<u16> = said
        .iter()
        .filter_map(|s| if let Said::Inks(v) = s { Some(v.map(|v| (v.clamp(0.0, 1.0) * 65535.0).round() as u16)) } else { None })
        .flatten()
        .collect();
    let inks = if inks.is_empty() { inks } else { Taking::new(&Which::Press(Press::default()).device()?, &space)?.take(&inks)? };
    let labs = said.iter().filter_map(|s| if let Said::Lab(v) = s { Some(*v) } else { None });
    let labs = if labs.clone().next().is_some() { device::take_lab(labs, &space)? } else { Vec::new() };
    let (mut inks, mut labs) = (inks.as_chunks::<4>().0.iter(), labs.as_chunks::<4>().0.iter());
    let all = said.iter().map(|s| match *s {
        Said::Rgb(v) => Rgba::rgb(v[0], v[1], v[2]),
        Said::Hsv(v) => Rgba::from_hsv(v),
        Said::Grey(v) => Rgba::rgb(v, v, v),
        Said::Inks(_) => inks.next().map_or(Rgba::BLACK, |c| of(c)),
        Said::Lab(_) => labs.next().map_or(Rgba::BLACK, |c| of(c)),
    });
    Ok(all.map(Rgba::within).collect())
}

fn single(b: &mut Bytes) -> Result<f32, String> {
    Ok(f32::from_bits(b.u32()?))
}

/// A text with its length in letters before it, which here are two bytes.
fn wide_text(b: &mut Bytes) -> Result<String, String> {
    let n = b.u16()? as usize;
    let units: Vec<u16> = b.take(n * 2)?.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).take_while(|c| *c != 0).collect();
    Ok(String::from_utf16_lossy(&units))
}

/// Adobe's Swatch Exchange, which all of its programs read.
fn exchange(mut b: Bytes) -> Result<(String, Vec<Said>), String> {
    b.u32()?;
    let count = b.u32()?;
    let (mut groups, mut all) = (Vec::new(), Vec::new());
    for _ in 0..count {
        // How many there are is wrong in the files of some programs.
        let Ok(kind) = b.u16() else { break };
        let mut part = b.part(false)?;
        match kind {
            0xc001 => groups.push(wide_text(&mut part)?),
            1 => {
                wide_text(&mut part)?;
                let model = part.take(4)?;
                let mut next = || single(&mut part);
                all.push(match model {
                    b"RGB " => Said::Rgb([next()?, next()?, next()?]),
                    b"CMYK" => Said::Inks([next()?, next()?, next()?, next()?]),
                    b"LAB " | b"Lab " => Said::Lab([next()? * 100.0, next()?, next()?]),
                    b"Gray" | b"GRAY" => Said::Grey(next()?),
                    _ => continue,
                });
            }
            _ => {}
        }
    }
    Ok((if groups.len() == 1 { groups.remove(0) } else { String::new() }, all))
}

/// Photoshop's swatches: once without names, and in newer files again with.
fn swatches(mut b: Bytes) -> Result<Vec<Said>, String> {
    let named = b.u16()? == 2;
    let mut all = Vec::new();
    for _ in 0..b.u16()? {
        let kind = b.u16()?;
        let whole = [b.u16()?, b.u16()?, b.u16()?, b.u16()?];
        if named {
            b.text()?;
        }
        let v = whole.map(|v| v as f32 / 65535.0);
        let side = |v: u16| v as i16 as f32 / 100.0;
        all.push(match kind {
            0 => Said::Rgb([v[0], v[1], v[2]]),
            1 => Said::Hsv([v[0], v[1], v[2]]),
            // Nothing is all of the ink here.
            2 => Said::Inks(v.map(|v| 1.0 - v)),
            7 => Said::Lab([whole[0] as f32 / 100.0, side(whole[1]), side(whole[2])]),
            8 => Said::Grey(whole[0] as f32 / 10000.0),
            _ => continue,
        });
    }
    // Something else can begin the same way.
    if !b.is_empty() && b.0.len() < 4 { Err("there is something else behind it".to_owned()) } else { Ok(all) }
}

/// Photoshop's table for a picture of 256 colours.
fn table(bytes: &[u8]) -> Vec<Said> {
    let all = bytes[..768].as_chunks::<3>().0;
    let said = bytes.get(768..770).map(|n| u16::from_be_bytes([n[0], n[1]]) as usize).filter(|n| (1..=256).contains(n));
    // Where it does not say how many there are, the last one fills it up.
    let count = said.unwrap_or_else(|| all.iter().rposition(|c| *c != all[255]).map_or(1, |i| i + 2));
    all[..count].iter().map(|c| Said::Rgb(c.map(|v| v as f32 / 255.0))).collect()
}

/// A colour book. Some programs put a byte more behind each of its colours.
fn book(b: Bytes) -> Result<(String, Vec<Said>), String> {
    let plain = book_of(b, 0);
    if plain.as_ref().is_ok_and(|p| p.2) {
        return plain.map(|p| (p.0, p.1));
    }
    book_of(b, 1).ok().filter(|p| p.2).map_or(plain, Ok).map(|p| (p.0, p.1))
}

/// The same with some bytes between, and whether it then ends where the file
/// does. Its pages are filled up with colours that have no name.
fn book_of(mut b: Bytes, between: usize) -> Result<(String, Vec<Said>, bool), String> {
    b.take(4)?;
    let title = b.text()?;
    for _ in 0..3 {
        b.text()?;
    }
    let count = b.u16()?;
    b.take(4)?;
    let model = b.u16()?;
    let mut all = Vec::new();
    for _ in 0..count {
        let name = b.text()?;
        b.take(6)?;
        let mut next = || b.u8().map(|v| v as f32);
        let colour = match model {
            0 => Said::Rgb([next()? / 255.0, next()? / 255.0, next()? / 255.0]),
            2 => Said::Inks([1.0 - next()? / 255.0, 1.0 - next()? / 255.0, 1.0 - next()? / 255.0, 1.0 - next()? / 255.0]),
            7 => Said::Lab([next()? / 2.55, next()? - 128.0, next()? - 128.0]),
            _ => return Err("its colours are in a way that is not known here".to_owned()),
        };
        b.take(between)?;
        if !name.is_empty() {
            all.push(colour);
        }
    }
    // Newer ones say behind all whether the inks are mixed of others.
    let whole = b.is_empty() || b.0.starts_with(b"spfl");
    // Some titles are names of a text that the program has: "$$$/…=Title".
    let title = if title.starts_with("$$$") { title.rsplit('=').next().unwrap_or_default().to_owned() } else { title };
    Ok((title.trim_matches('"').to_owned(), all, whole))
}

/// The palettes of Windows, which have their numbers the other way round.
fn windows(mut rest: &[u8]) -> Result<Vec<Said>, String> {
    while let [a, b, c, d, n0, n1, n2, n3, data @ ..] = rest {
        let n = u32::from_le_bytes([*n0, *n1, *n2, *n3]) as usize;
        if [*a, *b, *c, *d] == *b"data" {
            let count = data.get(2..4).map_or(0, |n| u16::from_le_bytes([n[0], n[1]]) as usize);
            let all = data.get(4..).unwrap_or_default().as_chunks::<4>().0;
            return Ok(all.iter().take(count).map(|c| Said::Rgb([c[0], c[1], c[2]].map(|v| v as f32 / 255.0))).collect());
        }
        rest = data.get(n.next_multiple_of(2)..).unwrap_or_default();
    }
    Err(SHORT.to_owned())
}

/// Krita's, Procreate's and SwatchBooker's are packed up.
fn zipped(bytes: &[u8]) -> Result<(String, Vec<Said>), String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let mut get = |name: &str| -> Option<String> {
        let mut text = String::new();
        zip.by_name(name).ok()?.take(16 << 20).read_to_string(&mut text).ok()?;
        Some(text)
    };
    if let Some(text) = get("Swatches.json") {
        return procreate(&text);
    }
    match get("colorset.xml").or_else(|| get("swatchbook.xml")) {
        Some(text) => listed(&text),
        None => Err("there is no palette in it that can be read".to_owned()),
    }
}

/// A list of palettes, in most files of one. Where nothing is, nothing stays.
fn procreate(text: &str) -> Result<(String, Vec<Said>), String> {
    let all: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let list: Vec<&serde_json::Value> = all.as_array().map_or_else(|| vec![&all], |a| a.iter().collect());
    let name = list.first().and_then(|p| p["name"].as_str()).unwrap_or_default().to_owned();
    let of = |c: &serde_json::Value| {
        let part = |name: &str| c[name].as_f64().map(|v| v as f32);
        Some(Said::Hsv([part("hue")?, part("saturation")?, part("brightness")?]))
    };
    Ok((name, list.iter().filter_map(|p| p["swatches"].as_array()).flatten().filter_map(of).collect()))
}

/// Lists in XML: Krita's, SwatchBooker's, those of Scribus and of office
/// programs.
fn listed(text: &str) -> Result<(String, Vec<Said>), String> {
    let options = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
    let xml = roxmltree::Document::parse_with_options(text, options).map_err(|e| e.to_string())?;
    let root = xml.root_element();
    let mut name = ["name", "Name"].iter().find_map(|n| root.attribute(*n)).unwrap_or_default().to_owned();
    if name.is_empty() && root.has_tag_name("SwatchBook") {
        name = root.descendants().find(|n| n.tag_name().name() == "title").and_then(|n| n.text()).unwrap_or_default().to_owned();
    }
    let all = root.descendants().filter(|n| n.is_element()).filter_map(|n| {
        let part = |name: &str| n.attribute(name).and_then(|v| v.trim().parse::<f32>().ok());
        let hex = |text: &str| Rgba::parse_hex(text).map(|c| Said::Rgb([c.r, c.g, c.b]));
        match n.tag_name().name() {
            "RGB" | "sRGB" => {
                let c = [part("r")?, part("g")?, part("b")?];
                // The names of its spaces that count light itself.
                let straight = n.attribute("space").is_some_and(|s| s.contains("-g10") || s.contains("scRGB") || s.contains("linear"));
                Some(Said::Rgb(if straight { c.map(crate::color::linear_to_srgb) } else { c }))
            }
            "CMYK" => Some(Said::Inks([part("c")?, part("m")?, part("y")?, part("k")?])),
            "Lab" => Some(Said::Lab([part("L")?, part("a")?, part("b")?])),
            "Gray" => Some(Said::Grey(part("g")?)),
            // A colour can be there in several ways, of which the first is
            // the one that is meant.
            "values" if n.prev_siblings().skip(1).all(|n| n.tag_name().name() != "values") => {
                let v: Vec<f32> = n.text()?.split_whitespace().filter_map(|v| v.parse().ok()).collect();
                match (n.attribute("model")?, &v[..]) {
                    ("RGB" | "sRGB", &[r, g, b, ..]) => Some(Said::Rgb([r, g, b])),
                    ("HSV", &[h, s, v, ..]) => Some(Said::Hsv([h, s, v])),
                    ("CMYK", &[c, m, y, k, ..]) => Some(Said::Inks([c, m, y, k])),
                    ("Lab", &[l, a, b, ..]) => Some(Said::Lab([l, a, b])),
                    // That of ink, so that none is white.
                    ("GRAY", &[v, ..]) => Some(Said::Grey(1.0 - v)),
                    _ => None,
                }
            }
            "COLOR" => match (n.attribute("RGB"), n.attribute("CMYK")) {
                (Some(rgb), _) => hex(rgb),
                (None, Some(inks)) => {
                    let v = u32::from_str_radix(inks.trim_start_matches('#'), 16).ok()?;
                    Some(Said::Inks(v.to_be_bytes().map(|v| v as f32 / 255.0)))
                }
                _ => match [part("R"), part("G"), part("B")] {
                    [Some(r), Some(g), Some(b)] => Some(Said::Rgb([r, g, b].map(|v| v / 255.0))),
                    _ => None,
                },
            },
            "color" => hex(n.attributes().find(|a| a.name() == "color")?.value()),
            _ => None,
        }
    });
    Ok((name, all.collect()))
}

/// The palette as a file with some ending.
pub fn write(p: &Palette, ending: &str) -> Result<Vec<u8>, String> {
    let all: Vec<[u8; 3]> = p.colors.iter().map(|c| c.to_rgb8()).collect();
    let big = |n: usize| (n as u32).to_be_bytes();
    Ok(match ending {
        "gpl" => p.to_gpl().into_bytes(),
        "hex" => p.colors.iter().flat_map(|c| format!("{}\n", &c.hex()[1..]).into_bytes()).collect(),
        "pal" => {
            let lines: String = all.iter().map(|[r, g, b]| format!("{r} {g} {b}\r\n")).collect();
            format!("JASC-PAL\r\n0100\r\n{}\r\n{lines}", all.len()).into_bytes()
        }
        "txt" => {
            let lines: String = p.colors.iter().map(|c| format!("FF{}\r\n", c.hex()[1..].to_uppercase())).collect();
            format!("; Paint.NET Palette\r\n; {}\r\n{lines}", p.name.replace(['\n', '\r'], " ")).into_bytes()
        }
        "act" if all.len() > 256 => return Err("such a table has room for 256 colours".to_owned()),
        "act" => {
            let mut out = all.concat();
            out.resize(768, 0);
            // None of them stands for what is clear.
            out.extend([(all.len() as u16).to_be_bytes(), [0xff; 2]].concat());
            out
        }
        "aco" => {
            let mut out = Vec::new();
            for version in [1u16, 2] {
                out.extend([version.to_be_bytes(), (all.len() as u16).to_be_bytes()].concat());
                for c in &all {
                    out.extend([0, 0]);
                    c.iter().for_each(|v| out.extend([*v; 2]));
                    out.extend([0, 0]);
                    if version == 2 {
                        let name: Vec<u16> = hex(c).encode_utf16().chain([0]).collect();
                        out.extend(big(name.len()));
                        name.iter().for_each(|u| out.extend(u.to_be_bytes()));
                    }
                }
            }
            out
        }
        "ase" => {
            let mut out = [b"ASEF".as_slice(), &[0, 1, 0, 0], &big(all.len() + 2)].concat();
            let mut block = |kind: u16, name: &str, rest: &[u8]| {
                let units: Vec<u16> = name.encode_utf16().take(1000).chain([0]).collect();
                out.extend(kind.to_be_bytes());
                out.extend(big(if kind == 0xc002 { 0 } else { 2 + units.len() * 2 + rest.len() }));
                if kind != 0xc002 {
                    out.extend((units.len() as u16).to_be_bytes());
                    units.iter().for_each(|u| out.extend(u.to_be_bytes()));
                    out.extend(rest);
                }
            };
            block(0xc001, &p.name, &[]);
            for c in &all {
                let parts = c.map(|v| (v as f32 / 255.0).to_be_bytes()).concat();
                // One that stands for itself, and for no ink of that name.
                block(1, &hex(c), &[b"RGB ".as_slice(), &parts, &[0, 2]].concat());
            }
            block(0xc002, "", &[]);
            out
        }
        "swatches" => {
            // Procreate has 30 to a palette, and several to a file.
            let some = |c: &Rgba| {
                let [h, s, v] = crate::color::rgb_to_hsv([c.r, c.g, c.b]);
                serde_json::json!({"hue": h, "saturation": s, "brightness": v, "alpha": 1, "colorSpace": 0})
            };
            let sets: Vec<serde_json::Value> = p
                .colors
                .chunks(30)
                .enumerate()
                .map(|(i, set)| {
                    let name = if i == 0 { p.name.clone() } else { format!("{} {}", p.name, i + 1) };
                    serde_json::json!({"name": name, "swatches": set.iter().map(some).collect::<Vec<_>>()})
                })
                .collect();
            let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
            let wrong = |e: &dyn std::fmt::Display| e.to_string();
            zip.start_file("Swatches.json", zip::write::SimpleFileOptions::default()).map_err(|e| wrong(&e))?;
            std::io::Write::write_all(&mut zip, serde_json::Value::from(sets).to_string().as_bytes()).map_err(|e| wrong(&e))?;
            zip.finish().map_err(|e| wrong(&e))?.into_inner()
        }
        _ => {
            let all: Vec<String> = WRITABLE.iter().map(|(e, _)| format!(".{e}")).collect();
            return Err(format!("palettes can be written as {}", all.join(", ")));
        }
    })
}

fn hex([r, g, b]: &[u8; 3]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Palette {
        let colors = [[255, 128, 0], [12, 34, 56], [0, 0, 0], [255, 255, 255], [7, 200, 90]].map(|[r, g, b]| Rgba::from_u8(r, g, b));
        Palette { name: "Wärme & more".to_owned(), colors: colors.to_vec() }
    }

    fn rgb(p: &Palette) -> Vec<[u8; 3]> {
        p.colors.iter().map(|c| c.to_rgb8()).collect()
    }

    #[test]
    fn every_kind_of_file_comes_back() {
        let p = sample();
        for (ending, _) in WRITABLE {
            let bytes = write(&p, ending).unwrap();
            let back = read(&bytes, "file").unwrap();
            assert_eq!((rgb(&back.palette), back.of), (rgb(&p), 5), "{ending}");
            let named = matches!(*ending, "gpl" | "ase" | "swatches");
            assert_eq!(back.palette.name, if named { &p.name } else { "file" }, "{ending}");
            // Files that are cut short or spoilt are read for what they are,
            // or not at all.
            for n in 0..bytes.len().min(900) {
                let _ = read(&bytes[..n], "x");
                let mut other = bytes.clone();
                other[n] ^= 0xa5;
                let _ = read(&other, "x");
            }
        }
        assert!(write(&p, "zzz").is_err());
        let many = Palette { colors: vec![Rgba::BLACK; 257], ..p };
        assert!(write(&many, "act").is_err());
        assert_eq!(read(&write(&many, "swatches").unwrap(), "x").unwrap().palette.colors.len(), 257);
    }

    #[test]
    fn a_picture_of_few_colours_is_a_palette() {
        let mut d = Document::new(1, "t", 8, 2, None);
        for (i, c) in [[9, 8, 7], [200, 0, 0], [9, 8, 7], [0, 0, 255]].iter().enumerate() {
            let at = crate::tiles::IRect::new(i as i32 * 2, 0, i as i32 * 2 + 2, 2);
            d.active_layer_mut().pixels.fill_rect(at, Rgba::from_u8(c[0], c[1], c[2]).to_px());
        }
        assert_eq!(rgb(&of_picture(&d, "x").unwrap().palette), [[9, 8, 7], [200, 0, 0], [0, 0, 255]]);
        d.file_palette = Some(vec![Rgba::WHITE]);
        assert_eq!(rgb(&of_picture(&d, "x").unwrap().palette), [[255; 3]]);
        assert!(of_picture(&Document::new(1, "t", 8, 2, None), "x").is_err());
    }

    /// What the files named in `SPECKS_FILES` hold.
    #[test]
    fn files_given_are_read() {
        for path in std::env::var("SPECKS_FILES").unwrap_or_default().split(':').filter(|p| !p.is_empty()) {
            let bytes = std::fs::read(path).unwrap();
            match read(&bytes, "-") {
                Ok(t) => println!("{path}: {} of {} {:?}", t.palette.name, t.of, rgb(&t.palette)),
                Err(e) => println!("{path}: {e}"),
            }
        }
    }

    #[test]
    fn colours_are_read_in_all_the_ways_there_are() {
        let near = |bytes: &[u8], want: &[[i32; 3]], by: i32| {
            let got = read(bytes, "x").unwrap();
            let apart = |a: &[u8; 3], b: &[i32; 3]| (0..3).all(|i| (a[i] as i32 - b[i]).abs() <= by);
            let got = rgb(&got.palette);
            assert!(got.len() == want.len() && got.iter().zip(want).all(|(a, b)| apart(a, b)), "{got:?} {want:?}");
        };
        // Photoshop's: hue, Lab, grey, no ink, and all of the black.
        let mut aco = vec![0, 1, 0, 5];
        for part in [[1, 21845, 65535, 65535, 0], [7, 5000, 0, 0, 0], [8, 10000, 0, 0, 0], [2, 65535, 65535, 65535, 65535], [2, 0, 0, 0, 0]]
        {
            part.iter().for_each(|v: &u16| aco.extend(v.to_be_bytes()));
        }
        near(&aco, &[[0, 255, 0], [119, 119, 119], [255; 3], [255; 3], [0; 3]], 2);
        let krita = r#"<ColorSet name="K" version="2.0"><ColorSetEntry name="a"><RGB r="1" g="0.5" b="0" space="sRGB-elle-V2-srgbtrc.icc"/>
            </ColorSetEntry><Group name="G"><ColorSetEntry name="b"><RGB r="0.2140411" g="0" b="1" space="sRGB-elle-V2-g10.icc"/></ColorSetEntry>
            <ColorSetEntry><Gray g="0.5"/></ColorSetEntry></Group></ColorSet>"#;
        near(krita.as_bytes(), &[[255, 128, 0], [128, 0, 255], [128; 3]], 1);
        near(b"<SCRIBUSCOLORS><COLOR RGB=\"#102030\"/><COLOR CMYK=\"#00000000\"/></SCRIBUSCOLORS>", &[[16, 32, 48], [255; 3]], 1);
        for between in [0, 1] {
            let mut acb = b"8BCB\0\x01\0\x01".to_vec();
            let text = |out: &mut Vec<u8>, s: &str| {
                out.extend((s.len() as u32).to_be_bytes());
                s.bytes().for_each(|b| out.extend([0, b]));
            };
            ["$$$/book/title=A book", "", "", ""].iter().for_each(|s| text(&mut acb, s));
            acb.extend([0, 3, 0, 9, 0, 4, 0, 7]);
            for (name, c) in [("One", [255u8, 128, 128]), ("", [0, 0, 0]), ("Two", [0, 128, 128])] {
                text(&mut acb, name);
                acb.extend([b"000001".as_slice(), &c, &vec![0; between]].concat());
            }
            near(&acb, &[[255; 3], [0; 3]], 1);
            assert_eq!(read(&acb, "x").unwrap().palette.name, "A book");
            near(&[&acb[..], b"spflspot"].concat(), &[[255; 3], [0; 3]], 1);
        }
        let office = r##"<t:color-table xmlns:t="t" xmlns:d="d"><d:color d:name="x" d:color="#ff8000"/></t:color-table>"##;
        near(office.as_bytes(), &[[255, 128, 0]], 0);
        // A table that does not say how many it has.
        let mut act = vec![9u8; 768];
        act[..6].copy_from_slice(&[255, 0, 0, 0, 255, 0]);
        near(&act, &[[255, 0, 0], [0, 255, 0], [9, 9, 9]], 0);
    }
}
