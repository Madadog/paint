//! Photoshop's adjustment layers: what the settings of one say, as one of
//! the adjustments there are here, and the other way round.
//!
//! What has no counterpart but works on each channel by itself becomes
//! curves, which can be made to do the same.

use crate::adobe::made::{self, obj};
use crate::adobe::{Bytes, Object, Value};
use crate::color::{Rgba, hsl_to_rgb, hsv_to_rgb};
use crate::colorspace::ColorSpace;
use crate::curve::Curve;
use crate::device::{self, Press, Taking, Which};
use crate::filters::Effect;
use crate::gradient::{Mix, Stop, Stops};
use crate::mixing::{Balance, Inks, Mixer};
use crate::photo::{Exposure, Glass, Greys, Vibrance};
use crate::tones::{Curves, GradientMap};

/// The names of the settings of all its adjustments.
pub const NAMES: [&[u8; 4]; 18] = [
    b"levl", b"curv", b"hue ", b"hue2", b"blnc", b"brit", b"CgEd", b"expA", b"nvrt", b"post", b"thrs", b"grdm", b"selc", b"vibA", b"blwh",
    b"phfl", b"mixr", b"clrL",
];

/// An adjustment read from a file.
#[derive(Debug, PartialEq)]
pub struct Found {
    pub effect: Effect,
    /// Whether it only comes near what it was there.
    pub near: bool,
}

/// How much of each hue a picture in greys is made of, in per cent: red,
/// yellow, green, cyan, blue, magenta. These make the greys made here.
const GREYS: [(&str, f32); 6] = [("Rd", 21.0), ("Yllw", 93.0), ("Grn", 72.0), ("Cyn", 79.0), ("Bl", 7.0), ("Mgnt", 28.0)];

/// How many points Photoshop lets a curve have.
const ITS_POINTS: usize = 19;

/// The settings under one name, or `None` if nothing here does the like.
/// `space` is that of the image, whose numbers the colours in them are.
pub fn read(name: &[u8; 4], mut b: Bytes, space: &ColorSpace) -> Result<Option<Found>, String> {
    let b = &mut b;
    let exact = |effect| Ok(Some(Found { effect, near: false }));
    let near = |effect| Ok(Some(Found { effect, near: true }));
    match name {
        b"nvrt" => exact(Effect::Invert),
        b"post" => exact(Effect::Posterize { levels: (b.u16()? as u32).clamp(2, 256) }),
        b"thrs" => exact(Effect::Threshold { level: (b.u16()? as f32 / 255.0).clamp(0.0, 1.0) }),
        b"levl" => {
            b.u16()?;
            let mut all = Vec::new();
            for _ in 0..4 {
                let [black, white, out_black, out_white, gamma] =
                    [b.u16()?, b.u16()?, b.u16()?, b.u16()?, b.u16()?].map(|v| v as i16 as f32);
                let part = |v: f32| (v / 255.0).clamp(0.0, 1.0);
                let gamma = (gamma / 100.0).clamp(0.05, 20.0);
                all.push(Effect::Levels {
                    black: part(black),
                    white: part(white),
                    gamma,
                    out_black: part(out_black),
                    out_white: part(out_white),
                });
            }
            let plain = crate::filters::EffectKind::Levels.start();
            if all[1..].iter().all(|l| *l == plain) {
                return exact(all.swap_remove(0));
            }
            exact(Effect::Curves(Curves::from_channels([0, 1, 2, 3].map(|i| as_curve(&all[i], space)))))
        }
        b"curv" => {
            let drawn = b.u8()? != 0;
            let (version, which) = (b.u16()?, b.u32()?);
            let mut curves = Curves::default();
            let mut channels = (0..32usize).filter(|i| if version == 1 { which >> i & 1 != 0 } else { (*i as u32) < which });
            for i in &mut channels {
                let curve = if drawn {
                    Curve::through(&b.take(256)?.iter().map(|v| *v as f32 / 255.0).collect::<Vec<_>>())
                } else {
                    let mut points = Vec::new();
                    for _ in 0..b.u16()? {
                        let (to, from) = (b.u16()?, b.u16()?);
                        points.push([from as f32 / 255.0, to as f32 / 255.0]);
                    }
                    Curve::new(points)
                };
                if i < 4 {
                    curves.set_channel(i, curve);
                }
            }
            exact(Effect::Curves(curves))
        }
        b"brit" => {
            // The old kind, which shifts and stretches without any bend.
            let [by, contrast, mean] = [b.u16()?, b.u16()?, b.u16()?].map(|v| v as i16 as f32);
            let slope = if contrast < 0.0 { 1.0 + contrast.max(-100.0) / 100.0 } else { 1.0 / (1.0 - contrast.min(99.5) / 100.0) };
            let middle = mean.clamp(0.0, 255.0) / 255.0;
            near(Effect::Curves(Curves::of(line(slope, (by / 255.0 - middle) * slope + middle))))
        }
        b"CgEd" => {
            let o = Object::read(b)?;
            if o.is("useLegacy") {
                return Ok(None);
            }
            // White and black stay where they are, and the middle moves.
            let (by, contrast) = (o.number("Brgh").unwrap_or(0.0) / 150.0, o.number("Cntr").unwrap_or(0.0) / 100.0);
            let (by, contrast) = (by.clamp(-1.0, 1.0), contrast.clamp(-1.0, 1.0));
            let bend = move |v: f32| {
                let v = v.powf((-by * 1.1).exp2());
                v + contrast * 0.16 * (-(v * std::f32::consts::TAU).sin())
            };
            near(Effect::Curves(Curves::of(sampled(bend))))
        }
        b"expA" => {
            b.u16()?;
            let [exposure, offset, gamma] = [b.u32()?, b.u32()?, b.u32()?].map(f32::from_bits);
            if ![exposure, offset, gamma].iter().all(|v| v.is_finite()) {
                return Ok(None);
            }
            near(Effect::Exposure(Exposure {
                stops: exposure.clamp(-20.0, 20.0),
                offset: offset.clamp(-0.5, 0.5),
                gamma: gamma.clamp(0.01, 10.0),
            }))
        }
        b"vibA" => {
            let o = Object::read(b)?;
            let part = |name| (o.number(name).unwrap_or(0.0) / 100.0).clamp(-1.0, 1.0);
            near(Effect::Vibrance(Vibrance { vibrance: part("vibrance"), saturation: part("Strt") }))
        }
        b"hue2" => {
            b.u16()?;
            let one_hue = b.u8()? != 0;
            b.u8()?;
            let mut three = || -> Result<[f32; 3], String> { Ok([b.u16()?, b.u16()?, b.u16()?].map(|v| v as i16 as f32)) };
            let (single, [hue, saturation, lightness]) = (three()?, three()?);
            if one_hue {
                let [hue, saturation, lightness] = single;
                let middle = hsl_to_rgb([(hue / 360.0).rem_euclid(1.0), (saturation / 100.0).clamp(0.0, 1.0), 0.5]);
                let shade = |v: f32| if lightness < 0.0 { v * (1.0 + lightness / 100.0) } else { v + (1.0 - v) * lightness / 100.0 };
                let [dark, light] = [shade(0.0), shade(1.0)].map(|v| Rgba::rgb(v, v, v));
                return near(tinted(dark, Rgba::rgb(shade(middle[0]), shade(middle[1]), shade(middle[2])), light, space));
            }
            // Six stretches of hues that can be changed by themselves.
            let mut single_hues = false;
            for _ in 0..6 {
                b.take(8)?;
                single_hues |= b.take(6)?.iter().any(|v| *v != 0);
            }
            let part = |v: f32| (v / 100.0).clamp(-1.0, 1.0);
            let effect = Effect::HueSaturation { hue: hue.clamp(-180.0, 180.0), saturation: part(saturation), lightness: part(lightness) };
            Ok(Some(Found { effect, near: single_hues }))
        }
        b"blwh" => {
            let o = Object::read(b)?;
            let tint = o.object("tintColor").filter(|_| o.is("useTint")).and_then(|c| colour(c, space)).map(|c| [c.r, c.g, c.b]);
            let same = GREYS.iter().all(|(name, share)| o.number(name).is_some_and(|v| (v - share).abs() < 1.5));
            if same && tint.is_none() {
                return exact(Effect::Desaturate);
            }
            let usual = Greys::default().parts;
            let parts = std::array::from_fn(|i| o.number(GREYS[i].0).map_or(usual[i], |v| (v / 100.0).clamp(-2.0, 3.0)));
            // How strong a tint is at each grey is a guess.
            Ok(Some(Found { effect: Effect::Greys(Greys { parts, tint }), near: tint.is_some() }))
        }
        b"phfl" => {
            let colour = match b.u16()? {
                2 => short_colour(b, space)?,
                3 => {
                    let [x, y, z] = [b.u32()?, b.u32()?, b.u32()?].map(|v| (v as i32 as f32 / 32768.0).clamp(0.0, 2.0));
                    let f = |v: f32| if v > 216.0 / 24389.0 { v.cbrt() } else { (v * 24389.0 / 27.0 + 16.0) / 116.0 };
                    // Each is a share of what white has.
                    let [x, y, z] = [x, y, z].map(f);
                    lab([116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)], space).unwrap_or(Rgba::WHITE)
                }
                _ => return Ok(None),
            };
            let density = (b.u32()? as f32 / 100.0).clamp(0.0, 1.0);
            near(Effect::Glass(Glass { colour: [colour.r, colour.g, colour.b], density, keep_light: b.u8()? != 0 }))
        }
        b"grdm" => gradient_map(b, space),
        b"blnc" => {
            let mut three = || -> Result<[f32; 3], String> { Ok([b.u16()?, b.u16()?, b.u16()?].map(share)) };
            let (darks, middles, lights) = (three()?, three()?, three()?);
            near(Effect::Balance(Balance { darks, middles, lights, keep_light: b.u8()? != 0 }))
        }
        b"selc" => {
            b.u16()?;
            let absolute = b.u16()? != 0;
            // The first of its ten colours is for nothing.
            b.take(8)?;
            let mut inks = [[0.0; 4]; 9];
            for ink in inks.iter_mut().flatten() {
                *ink = share(b.u16()?);
            }
            exact(Effect::Inks(Inks { inks, absolute }))
        }
        b"mixr" => {
            b.u16()?;
            let in_greys = b.u16()? != 0;
            let part = |v: u16| (v as i16 as f32 / 100.0).clamp(-2.0, 2.0);
            let mut row = || -> Result<[f32; 4], String> {
                let [red, green, blue, _, always] = [b.u16()?, b.u16()?, b.u16()?, b.u16()?, b.u16()?].map(part);
                Ok([red, green, blue, always])
            };
            let first = row()?;
            if in_greys {
                return exact(Effect::Mixer(Mixer { grey: first, in_greys, ..Mixer::default() }));
            }
            let channels = [first, row()?, row()?];
            // What its greys would be made of is there as well, if all is.
            let grey = row().ok().filter(|r| *r != [0.0; 4]).unwrap_or(Mixer::default().grey);
            exact(Effect::Mixer(Mixer { channels, grey, in_greys }))
        }
        _ => Ok(None),
    }
}

/// A share of −100 to 100 per cent.
fn share(v: u16) -> f32 {
    (v as i16 as f32 / 100.0).clamp(-1.0, 1.0)
}

/// A gradient map from dark over a colour to light. The colours are those
/// of the image.
fn tinted(dark: Rgba, middle: Rgba, light: Rgba, space: &ColorSpace) -> Effect {
    let at = crate::filters::luma([middle.r, middle.g, middle.b]).clamp(0.05, 0.95);
    let stops = [(0.0, dark), (at, middle), (1.0, light)].map(|(at, c)| Stop { at, colour: space.color_to_srgb(c) });
    Effect::GradientMap(GradientMap::new(Stops { name: "Tint".to_owned(), stops: stops.to_vec() }, Mix::Plain))
}

/// A colour as it is written, from one in sRGB.
pub fn put_colour(c: Rgba, space: &ColorSpace) -> Value {
    let own = space.color_from_srgb(c);
    let part = |v: f32| Value::Number(v.clamp(0.0, 1.0) as f64 * 255.0);
    Value::Object(obj("RGBC", [("Rd", part(own.r)), ("Grn", part(own.g)), ("Bl", part(own.b))]))
}

/// A colour in a descriptor, as the image's numbers.
pub fn colour(o: &Object, space: &ColorSpace) -> Option<Rgba> {
    let part = |name: &str, of: f32| o.number(name).map(|v| (v / of).clamp(0.0, 1.0));
    match o.class.as_str() {
        "RGBC" => Some(Rgba::rgb(part("Rd", 255.0)?, part("Grn", 255.0)?, part("Bl", 255.0)?)),
        "HSBC" => {
            let [r, g, b] = hsv_to_rgb([part("H", 360.0)?, part("Strt", 100.0)?, part("Brgh", 100.0)?]);
            Some(Rgba::rgb(r, g, b))
        }
        "CMYC" => inks([part("Cyn", 100.0)?, part("Mgnt", 100.0)?, part("Ylw", 100.0)?, part("Blck", 100.0)?], space),
        "LbCl" => lab([o.number("Lmnc")?, o.number("A")?, o.number("B")?], space),
        "Grsc" => part("Gry", 100.0).map(|v| Rgba::rgb(1.0 - v, 1.0 - v, 1.0 - v)),
        _ => None,
    }
}

/// Inks, from none to all of each, as a colour of the image.
pub fn inks(sent: [f32; 4], space: &ColorSpace) -> Option<Rgba> {
    let device = Which::Press(Press::default()).device().ok()?;
    let sent = sent.map(|v| (v.clamp(0.0, 1.0) * 65535.0) as u16);
    let c = Taking::new(&device, space).ok()?.take(&sent).ok()?;
    Some(Rgba::rgb(c[0] as f32 / 65535.0, c[1] as f32 / 65535.0, c[2] as f32 / 65535.0))
}

fn lab(of: [f32; 3], space: &ColorSpace) -> Option<Rgba> {
    let c = device::take_lab([of].into_iter(), space).ok()?;
    Some(Rgba::rgb(c[0] as f32 / 65535.0, c[1] as f32 / 65535.0, c[2] as f32 / 65535.0))
}

/// A colour written in five numbers, the first of which says what the
/// others count.
pub fn short_colour(b: &mut Bytes, space: &ColorSpace) -> Result<Rgba, String> {
    let kind = b.u16()?;
    let whole = [b.u16()?, b.u16()?, b.u16()?, b.u16()?];
    let v = whole.map(|v| v as f32 / 65535.0);
    Ok(match kind {
        0 => Rgba::rgb(v[0], v[1], v[2]),
        1 => {
            let [r, g, b] = hsv_to_rgb([v[0], v[1], v[2]]);
            Rgba::rgb(r, g, b)
        }
        2 => inks(v.map(|v| 1.0 - v), space).unwrap_or(Rgba::rgb(v[0] * v[3], v[1] * v[3], v[2] * v[3])),
        7 => {
            let side = |v: u16| v as i16 as f32 / 100.0;
            lab([whole[0] as f32 / 100.0, side(whole[1]), side(whole[2])], space).unwrap_or(Rgba::BLACK)
        }
        _ => {
            let grey = (v[0] * 6.5535).min(1.0);
            Rgba::rgb(grey, grey, grey)
        }
    })
}

fn gradient_map(b: &mut Bytes, space: &ColorSpace) -> Result<Option<Found>, String> {
    let version = b.u16()?;
    let turned = b.u8()? != 0;
    b.u8()?;
    let how = if version == 3 { b.take(4)? } else { b"Gcls" };
    let name = b.text()?;
    let mut stops: Vec<Stop> = Vec::new();
    let mut middle = 0.5;
    for _ in 0..b.u16()? {
        let at = (b.u32()? as f32 / 4096.0).clamp(0.0, 1.0);
        let next_middle = b.u32()? as f32 / 100.0;
        let c = short_colour(b, space)?;
        b.u16()?;
        // Where half the way to the next colour is done need not be halfway.
        if let Some(last) = stops.last().copied().filter(|_| (middle - 0.5f32).abs() > 0.01) {
            let half = |a: f32, b: f32| (a + b) / 2.0;
            let colour = Rgba::rgb(half(last.colour.r, c.r), half(last.colour.g, c.g), half(last.colour.b, c.b));
            stops.push(Stop { at: last.at + (at - last.at) * middle, colour });
        }
        middle = next_middle.clamp(0.0, 1.0);
        stops.push(Stop { at, colour: c });
    }
    for _ in 0..b.u16()? {
        b.take(10)?;
    }
    let (_, smooth) = (b.u16()?, b.u16()?);
    b.u16()?;
    let random = b.u16()? != 0;
    if stops.is_empty() || random {
        return Ok(None);
    }
    for s in &mut stops {
        s.colour = space.color_to_srgb(s.colour);
        if turned {
            s.at = 1.0 - s.at;
        }
    }
    stops.truncate(crate::gradient::MAX_STOPS);
    let mix = if how == b"Perc" { Mix::Perceptual } else { Mix::Plain };
    let near = !matches!(how, b"Gcls" | b"Perc") || how == b"Gcls" && smooth > 0 && stops.len() > 2;
    Ok(Some(Found { effect: Effect::GradientMap(GradientMap::new(Stops { name, stops }, mix)), near }))
}

/// The straight line `v * slope + from`, as far as it has room.
fn line(slope: f32, from: f32) -> Curve {
    if slope.abs() < 1e-3 {
        return Curve::level(from.clamp(0.0, 1.0));
    }
    // Where it meets the floor and the ceiling, if that is on the way.
    let x0 = (-from / slope).clamp(0.0, 1.0);
    let x1 = ((1.0 - from) / slope).clamp(0.0, 1.0);
    let y = |x: f32| (x * slope + from).clamp(0.0, 1.0);
    if x1 - x0 < 0.005 { Curve::new(vec![[x0, y(x0)], [(x0 + 0.005).min(1.0), y(x1)]]) } else { Curve::new(vec![[x0, y(x0)], [x1, y(x1)]]) }
}

/// A curve that does as `f` does.
fn sampled(f: impl Fn(f32) -> f32) -> Curve {
    Curve::through(&(0..=255).map(|i| f(i as f32 / 255.0).clamp(0.0, 1.0)).collect::<Vec<_>>())
}

/// The curve that does what an adjustment does to each channel.
pub fn as_curve(effect: &Effect, space: &ColorSpace) -> Curve {
    match *effect {
        Effect::BrightnessContrast { brightness, contrast } => {
            let slope = ((contrast.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4).tan().min(1e4);
            let (times, plus) = if brightness < 0.0 { (1.0 + brightness, 0.0) } else { (1.0 - brightness, brightness) };
            line(times * slope, (plus - 0.5) * slope + 0.5)
        }
        Effect::Levels { black, white, gamma: 1.0, out_black, out_white } => Curve::new(vec![[black, out_black], [white, out_white]]),
        _ => match effect.recolour(space) {
            Some(f) => sampled(|v| f([v; 3])[0]),
            None => Curve::default(),
        },
    }
}

fn per_cent(v: f32) -> u16 {
    (v * 100.0).round() as i16 as u16
}

fn put(out: &mut Vec<u8>, numbers: &[u16]) {
    numbers.iter().for_each(|v| out.extend(v.to_be_bytes()));
}

/// An adjustment as the settings Photoshop has for one, and whether it
/// means the same there.
pub fn write(effect: &Effect, space: &ColorSpace) -> Option<(&'static [u8; 4], Vec<u8>, bool)> {
    let mut out = Vec::new();
    let level = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u16;
    Some(match effect {
        Effect::Invert => (b"nvrt", out, true),
        Effect::Posterize { levels } => {
            put(&mut out, &[(*levels).clamp(2, 255) as u16]);
            put(&mut out, &[0]);
            (b"post", out, true)
        }
        Effect::Threshold { level: at } => {
            put(&mut out, &[level(*at).max(1)]);
            put(&mut out, &[0]);
            (b"thrs", out, true)
        }
        Effect::HueSaturation { hue, saturation, lightness } => {
            put(&mut out, &[2]);
            put(&mut out, &[0]);
            put(&mut out, &[0, 25, 0]);
            let share = |v: f32| (v.clamp(-1.0, 1.0) * 100.0).round() as i16 as u16;
            put(&mut out, &[hue.clamp(-180.0, 180.0).round() as i16 as u16, share(*saturation), share(*lightness)]);
            for from in [315u16, 15, 75, 135, 195, 255] {
                put(&mut out, &[from, (from + 30) % 360, (from + 60) % 360, (from + 90) % 360, 0, 0, 0]);
            }
            (b"hue2", out, true)
        }
        Effect::Levels { black, white, gamma, out_black, out_white } => {
            put(&mut out, &[2]);
            put(
                &mut out,
                &[level(*black), level(*white), level(*out_black), level(*out_white), (gamma.clamp(0.1, 9.99) * 100.0).round() as u16],
            );
            for _ in 1..29 {
                put(&mut out, &[0, 255, 0, 255, 100]);
            }
            out.extend(b"Lvls\0\x03\0\x3e");
            for _ in 29..62 {
                out.extend([0, 0, 0, 255, 0, 0, 0, 255, 0, 100]);
            }
            (b"levl", out, true)
        }
        Effect::BrightnessContrast { .. } => (b"curv", curves(&Curves::of(as_curve(effect, space))), true),
        Effect::Curves(c) => (b"curv", curves(c), true),
        Effect::Desaturate => {
            greys(&mut out, GREYS.map(|(_, v)| v), None);
            (b"blwh", out, true)
        }
        Effect::Greys(Greys { parts, tint }) => {
            greys(&mut out, parts.map(|v| (v * 100.0).round()), *tint);
            (b"blwh", out, true)
        }
        Effect::Exposure(Exposure { stops, offset, gamma }) => {
            put(&mut out, &[1]);
            out.extend([stops, offset, gamma].iter().flat_map(|v| v.to_be_bytes()));
            put(&mut out, &[0]);
            (b"expA", out, true)
        }
        Effect::Vibrance(Vibrance { vibrance, saturation }) => {
            let parts = [("vibrance", vibrance), ("Strt", saturation)];
            out.extend(16u32.to_be_bytes());
            made::object(&mut out, &made::obj("null", parts.map(|(n, v)| (n, Value::Number((v * 100.0).round() as f64)))));
            (b"vibA", out, true)
        }
        Effect::Glass(Glass { colour, density, keep_light }) => {
            put(&mut out, &[2, 0]);
            put(&mut out, &colour.map(|v| (v.clamp(0.0, 1.0) * 65535.0).round() as u16));
            put(&mut out, &[0]);
            out.extend(((density * 100.0).round() as u32).to_be_bytes());
            out.extend([*keep_light as u8, 0, 0, 0]);
            (b"phfl", out, true)
        }
        Effect::GradientMap(map) => {
            let even = map.mix() == Mix::Perceptual;
            put(&mut out, &[if even { 3 } else { 1 }]);
            put(&mut out, &[0]);
            if even {
                out.extend(b"Perc");
            }
            made::text(&mut out, &map.gradient().name);
            let stops = map.gradient().in_order();
            out.extend((stops.len() as u16).to_be_bytes());
            for s in &stops {
                let c = space.color_from_srgb(s.colour);
                out.extend(((s.at.clamp(0.0, 1.0) * 4096.0).round() as u32).to_be_bytes());
                out.extend(50u32.to_be_bytes());
                out.extend([0, 0]);
                put(&mut out, &[c.r, c.g, c.b, 0.0].map(|v| (v.clamp(0.0, 1.0) * 65535.0).round() as u16));
                out.extend([0, 0]);
            }
            // Solid from end to end; no bend between the colours; and then
            // what would count for a random gradient.
            out.extend([0, 2]);
            for at in [0u32, 4096] {
                out.extend(at.to_be_bytes());
                out.extend([0, 0, 0, 50, 0, 255]);
            }
            put(&mut out, &[2, 0, 32, 0, 0, 0, 0, 0, 0, 0x1000, 3, 0, 0, 0, 0, 0x8000, 0x8000, 0x8000, 0x8000, 0, 0]);
            (b"grdm", out, stops.iter().all(|s| s.colour.a >= 1.0))
        }
        Effect::Balance(Balance { darks, middles, lights, keep_light }) => {
            put(&mut out, &[*darks, *middles, *lights].concat().into_iter().map(per_cent).collect::<Vec<_>>());
            out.extend([*keep_light as u8, 0]);
            (b"blnc", out, false)
        }
        Effect::Inks(Inks { inks, absolute }) => {
            put(&mut out, &[1, *absolute as u16, 0, 0, 0, 0]);
            put(&mut out, &inks.concat().into_iter().map(per_cent).collect::<Vec<_>>());
            (b"selc", out, true)
        }
        Effect::Mixer(Mixer { channels: [r, g, b], grey, in_greys }) => {
            put(&mut out, &[1, *in_greys as u16]);
            let none = [0.0; 4];
            let rows = if *in_greys { [grey, &none, &none, &none] } else { [r, g, b, grey] };
            for [r, g, b, always] in rows {
                put(&mut out, &[*r, *g, *b, 0.0, *always].map(per_cent));
            }
            (b"mixr", out, true)
        }
        _ => return None,
    })
}

/// Greys made of so much of each colour, in per cent.
fn greys(out: &mut Vec<u8>, parts: [f32; 6], tint: Option<[f32; 3]>) {
    let mut items: Vec<_> = GREYS.iter().zip(parts).map(|((name, _), v)| (*name, Value::Number(v as f64))).collect();
    let [r, g, b] = tint.unwrap_or(Greys::TINT).map(|v| Value::Number(v as f64 * 255.0));
    items.push(("useTint", Value::Bool(tint.is_some())));
    items.push(("tintColor", Value::Object(made::obj("RGBC", [("Rd", r), ("Grn", g), ("Bl", b)]))));
    items.push(("bwPresetKind", Value::Number(1.0)));
    items.push(("blackAndWhitePresetFileName", Value::Text(String::new())));
    out.extend(16u32.to_be_bytes());
    let items = items.into_iter().map(|(n, v)| (n.to_owned(), v)).collect();
    made::object(out, &Object { class: "null".to_owned(), items });
}

/// Curves by their points, or, where whole numbers would put those in the
/// wrong place or they are too many, by what becomes of each level.
fn curves(c: &Curves) -> Vec<u8> {
    let level = |v: f32| (v * 255.0).round();
    let points = |c: &Curve| -> Vec<[u16; 2]> { c.smooth().points().iter().map(|p| [level(p[1]) as u16, level(p[0]) as u16]).collect() };
    let fits = |c: &Curve| {
        let c = c.smooth();
        let rounded = Curve::new(c.points().iter().map(|p| p.map(|v| level(v) / 255.0)).collect());
        c.points().len() <= ITS_POINTS
            && rounded.points().len() == c.points().len()
            && c.points().len() > 1
            && (0..=255).map(|i| i as f32 / 255.0).all(|v| (rounded.at(v) - c.at(v)).abs() <= 1.01 / 255.0)
    };
    let used: Vec<usize> = (0..4).filter(|i| *i == 0 || !c.channel(*i).is_plain()).collect();
    let drawn = !used.iter().all(|i| fits(c.channel(*i)));
    let put = |out: &mut Vec<u8>, i: usize| {
        if drawn {
            out.extend(c.channel(i).table(256).into_iter().map(|v| level(v) as u8));
        } else {
            let points = points(c.channel(i));
            out.extend((points.len() as u16).to_be_bytes());
            points.iter().flatten().for_each(|v| out.extend(v.to_be_bytes()));
        }
    };
    let mut out = vec![drawn as u8, 0, 1];
    out.extend(used.iter().fold(0u32, |all, i| all | 1 << i).to_be_bytes());
    used.iter().for_each(|i| put(&mut out, *i));
    // The same over again, for newer versions.
    out.extend(b"Crv \0\x04");
    out.extend((used.len() as u32).to_be_bytes());
    for i in used {
        out.extend((i as u16).to_be_bytes());
        put(&mut out, i);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filters::EffectKind;

    fn there_and_back(effect: &Effect, space: &ColorSpace) -> Found {
        let (name, data, _) = write(effect, space).unwrap();
        // No part of it, and nothing wrong in it, does any harm.
        for n in 0..data.len() {
            let _ = read(name, Bytes(&data[..n]), space);
            let mut wrong = data.clone();
            wrong[n] ^= 0x55;
            let _ = read(name, Bytes(&wrong), space);
        }
        read(name, Bytes(&data), space).unwrap().unwrap()
    }

    /// How far apart two adjustments are, at the most.
    fn apart(a: &Effect, b: &Effect, space: &ColorSpace) -> f32 {
        let (a, b) = (a.recolour(space).unwrap(), b.recolour(space).unwrap());
        let mut most = 0f32;
        for i in 0..1000 {
            let rgb = [i % 10, i / 10 % 10, i / 100].map(|v| v as f32 / 9.0);
            let (p, q) = (a(rgb), b(rgb));
            most = (0..3).map(|c| (p[c].clamp(0.0, 1.0) - q[c].clamp(0.0, 1.0)).abs()).fold(most, f32::max);
        }
        most
    }

    #[test]
    fn adjustments_come_back_doing_the_same() {
        let wide = ColorSpace::standard(crate::colorspace::Standard::DisplayP3);
        let mut curves = Curves::of(Curve::new(vec![[0.0, 0.1], [0.3, 0.2], [0.7, 0.9], [1.0, 1.0]]));
        curves.set_channel(3, Curve::new(vec![[0.0, 1.0], [1.0, 0.0]]));
        let many = Curves::of(Curve::new((0..30).map(|i| [i as f32 / 29.0, if i % 3 == 0 { 0.3 } else { i as f32 / 29.0 }]).collect()));
        let all = [
            Effect::Invert,
            Effect::Desaturate,
            Effect::Posterize { levels: 5 },
            Effect::Threshold { level: 100.0 / 255.0 },
            Effect::HueSaturation { hue: -40.0, saturation: 0.25, lightness: -0.1 },
            Effect::Levels { black: 20.0 / 255.0, white: 200.0 / 255.0, gamma: 1.4, out_black: 0.0, out_white: 1.0 },
            Effect::BrightnessContrast { brightness: 0.2, contrast: 0.3 },
            Effect::BrightnessContrast { brightness: -0.3, contrast: -0.5 },
            Effect::BrightnessContrast { brightness: 0.0, contrast: 1.0 },
            Effect::Curves(curves),
            Effect::Curves(many),
            Effect::Inks(Inks {
                inks: std::array::from_fn(|i| std::array::from_fn(|k| ((i * 4 + k) as f32 / 18.0 - 1.0) * 0.5)),
                absolute: true,
            }),
            Effect::Mixer(Mixer { channels: [[0.5, 0.3, -0.2, 0.1], [0.0, 2.0, 0.0, -1.0], [0.0, 0.0, 1.0, 0.0]], ..Mixer::default() }),
            Effect::Mixer(Mixer { grey: [0.2, 0.7, 0.1, 0.0], in_greys: true, ..Mixer::default() }),
            Effect::GradientMap(GradientMap::new(Stops::builtin().remove(0), Mix::Plain)),
            Effect::GradientMap(GradientMap::new(Stops::builtin().remove(1), Mix::Perceptual)),
        ];
        for (effect, space) in all.iter().flat_map(|e| [(e, ColorSpace::srgb()), (e, wide.clone())]) {
            let back = there_and_back(effect, &space);
            assert!(!back.near, "{effect:?}");
            let steep = matches!(effect, Effect::BrightnessContrast { contrast: 1.0, .. });
            let off = apart(effect, &back.effect, &space);
            assert!(steep || off < 0.02, "{effect:?}, off by {off}: {:?}", back.effect);
        }
        // A balance comes near only, here and there, but comes back whole.
        let balance =
            Effect::Balance(Balance { darks: [0.2, -1.0, 0.0], middles: [0.5, 0.1, -0.3], lights: [1.0, 0.0, -0.07], keep_light: false });
        let back = there_and_back(&balance, &wide);
        assert!(back.near && apart(&balance, &back.effect, &wide) < 1e-3);
        // So do these, which are not worked out as they are there.
        for effect in [
            Effect::Exposure(Exposure { stops: -1.5, offset: 0.02, gamma: 1.3 }),
            Effect::Vibrance(Vibrance { vibrance: 0.6, saturation: -0.25 }),
            Effect::Glass(Glass { colour: [0.1, 0.4, 0.9], density: 0.4, keep_light: false }),
            Effect::Greys(Greys { parts: [-0.5, 0.2, 1.4, 0.0, 0.7, 2.0], tint: Some([0.9, 0.7, 0.3]) }),
        ] {
            let back = there_and_back(&effect, &wide);
            assert!(back.near && apart(&effect, &back.effect, &wide) < 1e-3, "{effect:?} {:?}", back.effect);
        }
        let greys = Effect::Greys(Greys::default());
        let back = there_and_back(&greys, &wide);
        assert!(!back.near && apart(&greys, &back.effect, &wide) < 1e-3);
        // Nothing is left out but what is no adjustment, or none that there is there.
        assert!(EffectKind::ALL.iter().all(|k| {
            matches!(k, EffectKind::Screentone | EffectKind::Likeness)
                || write(&k.start(), &wide).is_some() == EffectKind::ADJUSTMENTS.contains(k)
        }));
    }

    fn numbers(v: &[i16]) -> Vec<u8> {
        v.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    #[test]
    fn levels_of_single_channels_become_curves() {
        let srgb = ColorSpace::srgb();
        let mut data = numbers(&[2, 0, 255, 0, 255, 100, 51, 204, 0, 255, 100, 0, 255, 0, 255, 200]);
        data.extend(numbers(&[0, 255, 0, 255, 100].repeat(26)));
        let found = read(b"levl", Bytes(&data), &srgb).unwrap().unwrap();
        let f = found.effect.recolour(&srgb).unwrap();
        let [r, g, b] = f([0.5, 0.5, 0.5]);
        assert!((r - 0.5).abs() < 0.01 && (g - 0.5f32.sqrt()).abs() < 0.01 && (b - 0.5).abs() < 0.01, "{r} {g} {b}");
        assert!(f([0.2, 0.0, 0.0])[0] < 0.01 && f([0.8, 0.0, 0.0])[0] > 0.99);
    }

    #[test]
    fn what_comes_near_says_so() {
        let srgb = ColorSpace::srgb();
        let at = |f: &Found, v: f32| f.effect.recolour(&srgb).unwrap()([v; 3])[0];
        // Two stops more of light, and one.
        let data = [&[0, 1][..], &1f32.to_be_bytes(), &0f32.to_be_bytes(), &1f32.to_be_bytes()].concat();
        let found = read(b"expA", Bytes(&data), &srgb).unwrap().unwrap();
        assert!(found.near && (at(&found, 0.5) - 0.5 * 2f32.powf(1.0 / 2.2)).abs() < 0.01);
        // The old brightness: 51 levels more.
        let found = read(b"brit", Bytes(&numbers(&[51, 0, 127, 0])), &srgb).unwrap().unwrap();
        assert!(found.near && (at(&found, 0.5) - 0.7).abs() < 0.01 && at(&found, 0.95) > 0.99);
        // Everything in one hue: grey goes to that, black and white stay.
        let mut data = numbers(&[2, 0x100, 210, 50, 0, 0, 0, 0]);
        data.extend(numbers(&[0; 42]));
        let found = read(b"hue2", Bytes(&data), &srgb).unwrap().unwrap();
        let f = found.effect.recolour(&srgb).unwrap();
        let [r, _, b] = f([0.5; 3]);
        assert!(found.near && b > r + 0.3 && f([0.0; 3])[2] < 0.01 && f([1.0; 3])[0] > 0.99);
        // A glass, its colour told as light: that of the usual warm one.
        let mut data = numbers(&[3]);
        data.extend([14_500i32, 12_600, 1_020, 25].iter().flat_map(|v| v.to_be_bytes()));
        data.push(1);
        let Effect::Glass(glass) = read(b"phfl", Bytes(&data), &srgb).unwrap().unwrap().effect else { panic!() };
        let [r, g, b] = glass.colour;
        assert!(r > 0.85 && (0.45..0.65).contains(&g) && b < 0.15 && glass.density == 0.25 && glass.keep_light, "{glass:?}");
    }
}
