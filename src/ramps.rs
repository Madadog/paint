//! The files that other programs keep gradients in: GIMP's `.ggr`, which
//! Krita reads too, SVG, which Krita and Inkscape write, and Photoshop's
//! `.grd`.

use crate::adobe::made::{obj, object};
use crate::adobe::{Bytes, Object, Value};
use crate::color::{Rgba, hsv_to_rgb, rgb_to_hsv};
use crate::colorspace::ColorSpace;
use crate::gradient::{MAX_STOPS, Stop, Stops};
use crate::psd_adjust;
use crate::psd_shapes::{gradient_of, stops_of, with_middles};

pub const READABLE: &[&str] = &["ggr", "grd", "svg"];
pub const WRITABLE: &[(&str, &str)] = &[("ggr", "GIMP, Krita and others"), ("svg", "SVG, Krita and Inkscape"), ("grd", "Photoshop")];

/// Whether this is a file of nothing but gradients.
pub fn is_one(path: &std::path::Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(&*e.to_ascii_lowercase(), "ggr" | "grd"))
}

/// What came of a file.
#[derive(Debug)]
pub struct Taken {
    pub gradients: Vec<Stops>,
    /// How many of them have fewer colours now, and look a little different.
    pub simpler: usize,
    /// How many were left out, for they are made by chance.
    pub left: usize,
}

/// This near to what it was, nobody sees that a colour was left out.
const NEAR: f32 = 1.5 / 255.0;

/// Read whatever gradients a file holds. `fallback` is what one is called
/// that has no name there.
pub fn read(bytes: &[u8], fallback: &str) -> Result<Taken, String> {
    let mut left = 0;
    let all = if let Some(rest) = bytes.strip_prefix(b"8BGR") {
        let (all, by_chance) = adobe(Bytes(rest))?;
        left = by_chance;
        all
    } else {
        let text = String::from_utf8_lossy(bytes);
        let text = text.trim_start_matches('\u{feff}').trim_start();
        if text.starts_with("GIMP Gradient") {
            vec![segments(text)?]
        } else if text.starts_with('<') {
            drawn(text)?
        } else {
            return Err("it is no gradient that can be read".to_owned());
        }
    };
    if all.is_empty() {
        return Err(if left > 0 {
            "its gradients are made by chance, which there is nothing for here"
        } else {
            "there are no gradients in it"
        }
        .to_owned());
    }
    let (mut gradients, mut simpler) = (Vec::new(), 0);
    for (name, stops) in all {
        let (stops, apart) = fewer(stops, MAX_STOPS);
        simpler += usize::from(apart > 2.0 * NEAR);
        let name = if name.trim().is_empty() { fallback.to_owned() } else { name.trim().to_owned() };
        gradients.push(Stops { name, stops });
    }
    Ok(Taken { gradients, simpler, left })
}

/// The same gradient with no more stops than one may have.
pub fn fitting(all: Vec<Stop>) -> Vec<Stop> {
    if all.len() > MAX_STOPS { fewer(all, MAX_STOPS).0 } else { all }
}

/// As few of the stops as look the same, or as near to that as there is room
/// for; and how far off the furthest colour is then. They have to be in order.
fn fewer(all: Vec<Stop>, most: usize) -> (Vec<Stop>, f32) {
    let parts = |s: &Stop| [s.colour.r, s.colour.g, s.colour.b, s.colour.a];
    if all.len() < 3 {
        return (all, 0.0);
    }
    // How far each is from the straight way between two others.
    let worst = |from: usize, to: usize| -> (usize, f32) {
        let (a, b) = (&all[from], &all[to]);
        let apart = |i: usize| {
            let t = if b.at - a.at > 1e-6 { (all[i].at - a.at) / (b.at - a.at) } else { 0.5 };
            let off = |c: usize| (parts(a)[c] + (parts(b)[c] - parts(a)[c]) * t - parts(&all[i])[c]).abs();
            (0..4).map(off).fold(0.0, f32::max)
        };
        (from + 1..to).map(|i| (i, apart(i))).fold((from, 0.0), |best, one| if one.1 > best.1 { one } else { best })
    };
    let mut kept = vec![0, all.len() - 1];
    let mut gaps = vec![worst(0, all.len() - 1)];
    loop {
        let (i, &(at, off)) = gaps.iter().enumerate().max_by(|a, b| a.1.1.total_cmp(&b.1.1)).unwrap();
        if off <= NEAR || kept.len() >= most {
            return (kept.iter().map(|i| all[*i]).collect(), off);
        }
        kept.insert(i + 1, at);
        gaps[i] = worst(kept[i], at);
        gaps.insert(i + 1, worst(at, kept[i + 2]));
    }
}

type Found = Vec<(String, Vec<Stop>)>;

/// GIMP's: pieces, each with a colour at both ends, where half the way is
/// done, and how it goes from the one to the other.
fn segments(text: &str) -> Result<(String, Vec<Stop>), String> {
    let mut name = String::new();
    let mut stops: Vec<Stop> = Vec::new();
    for line in text.lines().skip(1) {
        if let Some(rest) = line.strip_prefix("Name:") {
            name = rest.trim().to_owned();
            continue;
        }
        let n: Vec<f32> = line.split_whitespace().map_while(|w| w.parse().ok()).filter(|v: &f32| v.is_finite()).collect();
        if n.len() < 11 {
            continue;
        }
        let (from, middle, to) = (n[0].clamp(0.0, 1.0), n[1].clamp(0.0, 1.0), n[2].clamp(0.0, 1.0));
        let (a, b) = ([n[3], n[4], n[5], n[6]], [n[7], n[8], n[9], n[10]]);
        let (way, turning) = (n.get(11).map_or(0, |v| *v as i32), n.get(12).map_or(0, |v| *v as i32));
        let long = (to - from).max(0.0);
        let half = if long > 1e-6 { ((middle - from) / long).clamp(0.0, 1.0) } else { 0.5 };
        let even = |t: f32| match t <= half {
            true if half <= 1e-6 => 0.0,
            true => 0.5 * t / half,
            false if 1.0 - half <= 1e-6 => 1.0,
            false => 0.5 + 0.5 * (t - half) / (1.0 - half),
        };
        let share = |t: f32| match way {
            1 if half < 1e-6 => 1.0,
            1 => t.powf(0.5f32.ln() / half.min(0.999_999).ln()),
            2 => ((even(t) - 0.5) * std::f32::consts::PI).sin() * 0.5 + 0.5,
            3 => (1.0 - (even(t) - 1.0).powi(2)).max(0.0).sqrt(),
            4 => 1.0 - (1.0 - even(t).powi(2)).max(0.0).sqrt(),
            _ => even(t),
        };
        let mixed = |t: f32| {
            let mix = |i: usize| a[i] + (b[i] - a[i]) * t;
            let [r, g, bl] = if turning == 0 {
                [mix(0), mix(1), mix(2)]
            } else {
                let (c, d) = (rgb_to_hsv([a[0], a[1], a[2]]), rgb_to_hsv([b[0], b[1], b[2]]));
                // Round the circle the one way or the other.
                // To the same colour is once all the way.
                let round = match ((d[0] - c[0]).rem_euclid(1.0), turning) {
                    (round, 2) => round - 1.0,
                    (0.0, _) => 1.0,
                    (round, _) => round,
                };
                hsv_to_rgb([c[0] + round * t, c[1] + (d[1] - c[1]) * t, c[2] + (d[2] - c[2]) * t])
            };
            Rgba { r, g, b: bl, a: mix(3) }.within()
        };
        let mut put = |t: f32, share: f32| stops.push(Stop { at: from + long * t, colour: mixed(share) });
        if way == 5 {
            [(0.0, 0.0), (half, 0.0), (half, 1.0), (1.0, 1.0)].into_iter().for_each(|(t, s)| put(t, s));
        } else if way == 0 && turning == 0 {
            [0.0, half, 1.0].into_iter().for_each(|t| put(t, if t == half { 0.5 } else { t }));
        } else {
            (0..=48).for_each(|i| put(i as f32 / 48.0, share(i as f32 / 48.0)));
        }
    }
    if stops.is_empty() { Err("the gradient has no colours".to_owned()) } else { Ok((name, stops)) }
}

/// Those of an SVG picture, whatever they are used for there.
fn drawn(text: &str) -> Result<Found, String> {
    let options = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
    let xml = roxmltree::Document::parse_with_options(text, options).map_err(|e| e.to_string())?;
    let mut all = Found::new();
    for g in xml.descendants().filter(|n| matches!(n.tag_name().name(), "linearGradient" | "radialGradient")) {
        let mut stops: Vec<Stop> = Vec::new();
        for s in g.children().filter(|n| n.tag_name().name() == "stop") {
            let style = s.attribute("style").unwrap_or_default();
            let styled = |name: &str| style.split(';').filter_map(|p| p.split_once(':')).find(|p| p.0.trim() == name).map(|p| p.1.trim());
            let get = |name: &str| styled(name).or_else(|| s.attribute(name)).map(str::trim);
            let share = |v: &str| match v.strip_suffix('%') {
                Some(v) => v.trim().parse::<f32>().ok().map(|v| v / 100.0),
                None => v.parse().ok(),
            };
            let least = stops.last().map_or(0.0, |s| s.at);
            let at = get("offset").and_then(share).filter(|v| v.is_finite()).unwrap_or(0.0).clamp(least, 1.0);
            let covers = get("stop-opacity").and_then(share).unwrap_or(1.0);
            let c = get("stop-color").map_or(Some(Rgba::BLACK), named).unwrap_or(Rgba::BLACK);
            stops.push(Stop { at, colour: Rgba { a: c.a * covers, ..c }.within() });
        }
        if !stops.is_empty() {
            let title = g.children().find(|n| n.tag_name().name() == "title").and_then(|n| n.text());
            let label = g.attributes().find(|a| a.name() == "label").map(|a| a.value());
            all.push((title.or(label).or(g.attribute("id")).unwrap_or_default().to_owned(), stops));
        }
    }
    Ok(all)
}

/// A colour as the web writes them, as far as gradients are saved with them.
fn named(s: &str) -> Option<Rgba> {
    let inner = |name: &str| s.strip_prefix(name).and_then(|r| r.trim().strip_prefix('(')?.strip_suffix(')'));
    if let Some(list) = inner("rgba").or_else(|| inner("rgb")) {
        let part = |w: &str, of: f32| match w.strip_suffix('%') {
            Some(v) => v.parse::<f32>().ok().map(|v| v / 100.0),
            None => w.parse::<f32>().ok().map(|v| v / of),
        };
        let v: Vec<&str> = list.split([',', ' ', '/']).filter(|w| !w.is_empty()).collect();
        let [r, g, b] = [part(v.first()?, 255.0)?, part(v.get(1)?, 255.0)?, part(v.get(2)?, 255.0)?];
        return Some(Rgba { r, g, b, a: v.get(3).and_then(|w| part(w, 1.0)).unwrap_or(1.0) });
    }
    if s.len() == 9 && s.is_ascii() && s.starts_with('#') {
        let covers = u8::from_str_radix(&s[7..], 16).ok()?;
        return Some(Rgba { a: covers as f32 / 255.0, ..Rgba::parse_hex(&s[..7])? });
    }
    const NAMES: [(&str, u32); 17] = [
        ("black", 0),
        ("white", 0xffffff),
        ("red", 0xff0000),
        ("lime", 0x00ff00),
        ("blue", 0x0000ff),
        ("yellow", 0xffff00),
        ("cyan", 0x00ffff),
        ("magenta", 0xff00ff),
        ("gray", 0x808080),
        ("grey", 0x808080),
        ("silver", 0xc0c0c0),
        ("green", 0x008000),
        ("navy", 0x000080),
        ("maroon", 0x800000),
        ("orange", 0xffa500),
        ("purple", 0x800080),
        ("teal", 0x008080),
    ];
    if s == "transparent" {
        return Some(Rgba { a: 0.0, ..Rgba::BLACK });
    }
    let hex = NAMES.iter().find(|n| s.eq_ignore_ascii_case(n.0)).map(|n| n.1.to_be_bytes());
    hex.map(|[_, r, g, b]| Rgba::from_u8(r, g, b)).or_else(|| Rgba::parse_hex(s).filter(|_| s.starts_with('#')))
}

/// Photoshop's, and how many of them are made by chance.
fn adobe(mut b: Bytes) -> Result<(Found, usize), String> {
    let space = ColorSpace::srgb();
    let version = b.u16()?;
    if version < 5 {
        // What is at the end of each is told nowhere, but only when it is as
        // long as it is can the next one be read.
        let whole = [6, 4, 8, 2, 10, 0].into_iter().find_map(|tail| older(b, tail, &space).ok());
        return whole.map(|f| (f, 0)).ok_or_else(|| "it is in a way that only very old versions of Photoshop wrote".to_owned());
    }
    let all = Object::read(&mut b)?;
    let (mut found, mut left) = (Found::new(), 0);
    for g in all.objects("GrdL") {
        let g = g.object("Grad").unwrap_or(g);
        match stops_of(g, false, &space) {
            Some(stops) => {
                let name = g.text("Nm").unwrap_or_default();
                // Names of texts that the program has: "$$$/…=Name".
                let name = if name.starts_with("$$$") { name.rsplit('=').next().unwrap_or_default() } else { name };
                found.push((name.to_owned(), stops));
            }
            None => left += 1,
        }
    }
    Ok((found, left))
}

fn older(mut b: Bytes, tail: usize, space: &ColorSpace) -> Result<Found, String> {
    let mut all = Found::new();
    let plain = |a: f32, b: f32, t: f32| a + (b - a) * t;
    for _ in 0..b.u16()? {
        let name = b.short_text()?;
        let place = |b: &mut Bytes| -> Result<(f32, f32), String> {
            let (at, middle) = (b.u32()?, b.u32()?);
            if at > 4096 || middle > 100 { Err("it makes no sense".to_owned()) } else { Ok((at as f32 / 4096.0, middle as f32 / 100.0)) }
        };
        let mut colours = Vec::new();
        for _ in 0..b.u16()? {
            let (at, middle) = place(&mut b)?;
            let c = psd_adjust::short_colour(&mut b, space)?;
            let c = match b.u16()? {
                1 => Rgba::BLACK,
                2 => Rgba::WHITE,
                _ => c,
            };
            colours.push((at, middle, c));
        }
        let mut covers = Vec::new();
        for _ in 0..b.u16()? {
            let (at, middle) = place(&mut b)?;
            covers.push((at, middle, (b.u16()? as f32 / 255.0).min(1.0)));
        }
        b.take(tail)?;
        let mixed = |a: Rgba, b: Rgba, t: f32| Rgba::rgb(plain(a.r, b.r, t), plain(a.g, b.g, t), plain(a.b, b.b, t));
        let (colours, covers) = (with_middles(colours, mixed), with_middles(covers, plain));
        all.push((name, crate::psd_shapes::both_rows(&colours, &covers).ok_or("a gradient has no colours")?));
    }
    if b.is_empty() { Ok(all) } else { Err("there is more behind it".to_owned()) }
}

/// Gradients as a file with some ending, of which GIMP's holds only one.
pub fn write(all: &[Stops], ending: &str) -> Result<Vec<u8>, String> {
    let first = all.first().ok_or("there is no gradient")?;
    Ok(match ending {
        "ggr" => {
            let mut stops = first.in_order();
            let (start, end) = (stops[0], *stops.last().unwrap());
            stops.insert(0, Stop { at: 0.0, ..start });
            stops.push(Stop { at: 1.0, ..end });
            let pieces: Vec<&[Stop]> = stops.windows(2).filter(|p| p[1].at - p[0].at > 1e-6).collect();
            let mut out = format!("GIMP Gradient\nName: {}\n{}\n", first.name.replace(['\n', '\r'], " "), pieces.len());
            for p in pieces {
                let c = |s: &Stop| format!("{:.6} {:.6} {:.6} {:.6}", s.colour.r, s.colour.g, s.colour.b, s.colour.a);
                let (a, b) = (p[0].at, p[1].at);
                out.push_str(&format!("{a:.6} {:.6} {b:.6} {} {} 0 0 0 0\n", (a + b) / 2.0, c(&p[0]), c(&p[1])));
            }
            out.into_bytes()
        }
        "svg" => {
            let text = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
            let high = all.len() * 40;
            let mut out =
                format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"320\" height=\"{high}\" viewBox=\"0 0 320 {high}\">\n<defs>\n");
            let mut shown = String::new();
            for (i, g) in all.iter().enumerate() {
                // What something is called in the file has fewer letters to
                // choose from than a name.
                let plain = |c: char| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' };
                let id = format!("g{}-{}", i + 1, g.name.chars().map(plain).collect::<String>());
                out.push_str(&format!("<linearGradient id=\"{id}\">\n<title>{}</title>\n", text(&g.name)));
                for s in g.in_order() {
                    let (c, a) = (s.colour.hex(), s.colour.a);
                    out.push_str(&format!("<stop offset=\"{:.5}\" stop-color=\"{c}\" stop-opacity=\"{a:.4}\"/>\n", s.at));
                }
                out.push_str("</linearGradient>\n");
                shown.push_str(&format!("<rect y=\"{}\" width=\"320\" height=\"40\" fill=\"url(#{id})\"/>\n", i * 40));
            }
            format!("{out}</defs>\n{shown}</svg>\n").into_bytes()
        }
        "grd" => {
            let space = ColorSpace::srgb();
            let one = |g: &Stops| {
                let Value::Object(mut o) = gradient_of(&g.in_order(), &space) else { unreachable!() };
                for (name, v) in &mut o.items {
                    match (name.as_str(), v) {
                        ("Nm", v) => *v = Value::Text(g.name.clone()),
                        ("Intr", v) => *v = Value::Real(4096.0),
                        _ => {}
                    }
                }
                Value::Object(obj("Grdn", [("Grad", Value::Object(o))]))
            };
            let mut out = [b"8BGR".as_slice(), &[0, 5, 0, 0, 0, 16]].concat();
            object(&mut out, &obj("null", [("GrdL", Value::List(all.iter().map(one).collect()))]));
            out
        }
        _ => {
            let all: Vec<String> = WRITABLE.iter().map(|(e, _)| format!(".{e}")).collect();
            return Err(format!("gradients can be written as {}", all.join(", ")));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gradient::Mix;

    fn near(a: &Stops, b: &Stops, by: f32) {
        for i in 0..=200 {
            let t = (i as f32 / 200.0).clamp(0.001, 0.999);
            let (c, d) = (a.colour_at(t, Mix::Plain), b.colour_at(t, Mix::Plain));
            // Where nothing shows, its colour is no matter.
            let apart = (c.a - d.a).abs().max([c.r - d.r, c.g - d.g, c.b - d.b].iter().fold(0.0, |m: f32, v| m.max(v.abs())) * c.a);
            assert!(apart <= by, "{} {t} {c:?} {d:?}", a.name);
        }
    }

    #[test]
    fn gradients_come_back() {
        let mut all = Stops::builtin();
        all.push(Stops::new("Höhe <1> & \"2\"", &[(0.2, 0xff_00_00_80), (0.5, 0x00_ff_00_ff), (0.5, 0x00_00_ff_ff), (0.9, 0xff_ff_ff_00)]));
        for (ending, _) in WRITABLE {
            for some in [&all[..], &all[6..]] {
                let bytes = write(some, ending).unwrap();
                let back = read(&bytes, "x").unwrap();
                let some = if *ending == "ggr" { &some[..1] } else { some };
                assert_eq!((back.gradients.len(), back.simpler, back.left), (some.len(), 0, 0));
                for (a, b) in some.iter().zip(&back.gradients) {
                    assert_eq!(a.name, b.name);
                    near(a, b, 0.006);
                }
                for n in (0..bytes.len()).step_by(3) {
                    let _ = read(&bytes[..n], "x");
                    let mut other = bytes.clone();
                    other[n] ^= 0x15;
                    let _ = read(&other, "x");
                }
            }
        }
        assert!(write(&all, "zzz").is_err() && write(&[], "ggr").is_err());
    }

    /// What the files named in `SPECKS_FILES` hold.
    #[test]
    fn files_given_are_read() {
        for path in std::env::var("SPECKS_FILES").unwrap_or_default().split(':').filter(|p| !p.is_empty()) {
            match read(&std::fs::read(path).unwrap(), "-") {
                Ok(t) => {
                    for g in t.gradients {
                        let all = (0..=100).map(|i| g.colour_at(i as f32 / 100.0, Mix::Plain));
                        let all = all.map(|c| format!("{:.4} {:.4} {:.4} {:.4}", c.r, c.g, c.b, c.a)).collect::<Vec<_>>().join(" ");
                        println!("{path}|{}|{}|{}|{all}", g.name, g.stops.len(), t.simpler);
                    }
                }
                Err(e) => println!("{path}: {e}"),
            }
        }
    }

    #[test]
    fn gimps_ways_from_colour_to_colour() {
        let of = |rest: &str| {
            let text = format!("GIMP Gradient\nName: A name\n1\n0.0 0.25 1.0 1 0 0 1 0 0 1 1 {rest}\n");
            let t = read(text.as_bytes(), "x").unwrap();
            assert_eq!((t.gradients[0].name.as_str(), t.simpler), ("A name", 0));
            t.gradients[0].clone()
        };
        let blue = |g: &Stops, t: f32| (g.colour_at(t, Mix::Plain).b * 100.0).round() as i32;
        let even = of("0 0 0 0");
        assert_eq!(even.stops.len(), 3);
        assert_eq!([0.125, 0.25, 0.625].map(|t| blue(&even, t)), [25, 50, 75]);
        // Half done at a quarter of the way: the root.
        let curved = of("1 0");
        assert!((blue(&curved, 0.25) - 50).abs() <= 1 && (blue(&curved, 0.64) - 80).abs() <= 1);
        let soft = of("2 0");
        assert!((blue(&soft, 0.25) - 50).abs() <= 1 && blue(&soft, 0.05) < 6);
        let (up, down) = (of("3 0"), of("4 0"));
        assert!((blue(&up, 0.25) - 87).abs() <= 1 && (blue(&down, 0.25) - 13).abs() <= 1);
        let step = of("5 0 0 0");
        assert_eq!([0.24, 0.26].map(|t| blue(&step, t)), [0, 100]);
        // From red to blue by way of green, and by way of magenta.
        let (green, magenta) = (of("0 1"), of("0 2"));
        let (g, m) = (green.colour_at(0.25, Mix::Plain), magenta.colour_at(0.25, Mix::Plain));
        assert!(g.g > 0.95 && g.r < 0.05 && m.r > 0.95 && m.b > 0.95 && m.g < 0.05, "{g:?} {m:?}");
    }

    #[test]
    fn svg_has_colours_in_many_ways() {
        let text = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"><linearGradient id="one">
            <stop offset="10%" style="stop-color: rgb(255, 50%, 0); stop-opacity:0.5"/><stop offset="0.05" stop-color="teal"/>
            <stop offset="1" stop-color="#ffffff80"/></linearGradient><radialGradient id="two" xlink:href="#one"/></svg>"##;
        let t = read(text.as_bytes(), "x").unwrap();
        assert_eq!(t.gradients.len(), 1);
        let s = &t.gradients[0].stops;
        assert_eq!(s.iter().map(|s| s.at).collect::<Vec<_>>(), [0.1, 0.1, 1.0]);
        assert_eq!(s[0].colour, Rgba { r: 1.0, g: 0.5, b: 0.0, a: 0.5 });
        assert!(s[1].colour == Rgba::from_u8(0, 128, 128) && (s[2].colour.a - 0.502).abs() < 0.001);
    }

    #[test]
    fn photoshops_older_files_are_read() {
        let mut out = b"8BGR\0\x03\0\x02".to_vec();
        for name in ["Ab", "Cde"] {
            out.push(name.len() as u8);
            out.extend(name.bytes());
            out.extend([0, 2]);
            for (at, c) in [(0u32, [65535u16, 0, 0, 0]), (4096, [0, 0, 65535, 0])] {
                out.extend([at.to_be_bytes(), 50u32.to_be_bytes()].concat());
                out.extend([0, 0]);
                c.iter().for_each(|v| out.extend(v.to_be_bytes()));
                out.extend([0, 0]);
            }
            out.extend([0, 2]);
            for (at, a) in [(0u32, 255u16), (2048, 51)] {
                out.extend([at.to_be_bytes(), 50u32.to_be_bytes()].concat());
                out.extend(a.to_be_bytes());
            }
            out.extend([0; 6]);
        }
        let t = read(&out, "x").unwrap();
        assert_eq!(t.gradients.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["Ab", "Cde"]);
        let c = t.gradients[1].colour_at(0.5, Mix::Plain);
        assert!((c.r - 0.5).abs() < 0.01 && (c.b - 0.5).abs() < 0.01 && (c.a - 0.2).abs() < 0.01, "{c:?}");
        assert!(read(&out[..out.len() - 9], "x").is_err());
    }

    #[test]
    fn a_gradient_of_many_colours_is_made_simpler() {
        let busy = |i: usize| Stop { at: i as f32 / 99.0, colour: if i.is_multiple_of(2) { Rgba::BLACK } else { Rgba::WHITE } };
        let (kept, apart) = fewer((0..100).map(busy).collect(), 32);
        assert!(kept.len() == 32 && apart > 0.5);
        let smooth = |i: usize| Stop { at: i as f32 / 99.0, colour: Rgba::rgb(i as f32 / 99.0, 0.0, 0.0) };
        let (kept, apart) = fewer((0..100).map(smooth).collect(), MAX_STOPS);
        assert!(kept.len() == 2 && apart < NEAR);
    }
}
