//! Layer effects in Photoshop's files.

use crate::abr::blend_of;
use crate::adobe::made::{self, obj};
use crate::adobe::{Bytes, Object, Value};
use crate::blend::BlendMode;
use crate::color::Rgba;
use crate::colorspace::ColorSpace;
use crate::looks::{FURTHEST, LARGEST, Look, LookKind, Place, Style};
use crate::psd_adjust;

/// What each kind is called, alone and where there are several of it.
const KINDS: [(LookKind, &str, &str); 6] = [
    (LookKind::Shadow, "DrSh", "dropShadowMulti"),
    (LookKind::InnerShadow, "IrSh", "innerShadowMulti"),
    (LookKind::Glow, "OrGl", ""),
    (LookKind::InnerGlow, "IrGl", ""),
    (LookKind::Colour, "SoFi", "solidFillMulti"),
    (LookKind::Outline, "FrFX", "frameFXMulti"),
];

/// Read the effects of a layer, `light` being where it comes from for those
/// that do not say.
pub fn read(mut b: Bytes, light: f32, space: &ColorSpace, lost: &mut Vec<&str>) -> Result<Style, String> {
    if b.is_empty() {
        return Err("they are only there as older versions wrote them".to_owned());
    }
    b.u32()?;
    let all = Object::read(&mut b)?;
    let mut style = Style { on: all.is("masterFXSwitch"), ..Style::default() };
    for (kind, one, several) in KINDS {
        let list = all.objects(several).collect::<Vec<_>>();
        let list = if list.is_empty() { all.object(one).into_iter().collect() } else { list };
        for o in list {
            match take(o, kind, light, space) {
                Some((look, whole)) => {
                    style.looks.push(look);
                    if !whole && look.on {
                        lost.push("some layer effects only come near what they were");
                    }
                }
                None if o.is("enab") => lost.push("effects with a gradient or a pattern were left out"),
                None => {}
            }
        }
    }
    let other = |name: &str| all.object(name).into_iter().chain(all.objects("gradientFillMulti")).any(|o| o.is("enab"));
    if other("ebbl") || other("ChFX") || other("GrFl") || other("patternFill") {
        lost.push("bevels, satin and gradients or patterns laid over a layer were left out");
    }
    Ok(style.checked())
}

/// One effect, and whether it is all there.
fn take(o: &Object, kind: LookKind, light: f32, space: &ColorSpace) -> Option<(Look, bool)> {
    if kind == LookKind::Outline && o.text("PntT").is_some_and(|t| t != "SClr") {
        return None;
    }
    let new = Look::new(kind);
    let share = |name: &str, otherwise: f32| o.number(name).map_or(otherwise, |v| v / 100.0);
    let angle = if o.is("uglg") { Some(light) } else { o.number("lagl") };
    let look = Look {
        on: o.is("enab"),
        kind,
        colour: space.color_to_srgb(psd_adjust::colour(o.object("Clr")?, space)?),
        opacity: share("Opct", 1.0),
        blend: o.text("Md").map_or(BlendMode::Normal, |m| blend_of(m).0),
        size: o.number(if kind == LookKind::Outline { "Sz" } else { "blur" }).unwrap_or(new.size),
        spread: share("Ckmt", 0.0),
        angle: angle.unwrap_or(new.angle),
        distance: o.number("Dstn").unwrap_or(0.0),
        place: match o.text("Styl") {
            Some("InsF") => Place::Inside,
            Some("CtrF") => Place::Centre,
            _ => Place::Outside,
        },
    };
    // Noise, a shape of its own to fade by, and light from the middle.
    let straight = o.object("TrnS").is_none_or(|t| match t.get("Crv") {
        Some(Value::List(all)) => all.iter().all(|p| if let Value::Object(p) = p { p.number("Hrzn") == p.number("Vrtc") } else { true }),
        _ => true,
    });
    let whole = straight && o.number("Nose").is_none_or(|v| v < 1.0) && o.text("glwS") != Some("SrcC");
    Some((look, whole && look.size <= LARGEST && look.distance <= FURTHEST))
}

/// Whether a file cannot hold all of them.
pub fn more_than_fit(style: &Style) -> bool {
    [LookKind::Glow, LookKind::InnerGlow].iter().any(|k| style.looks.iter().filter(|l| l.kind == *k).count() > 1)
}

/// The effects as a part of a layer, and what that part is called.
pub fn write(style: &Style, group: bool, space: &ColorSpace) -> Option<(&'static [u8; 4], Vec<u8>)> {
    if style.looks.is_empty() {
        return None;
    }
    let mut items = vec![("Scl", percent(1.0)), ("masterFXSwitch", Value::Bool(style.on))];
    let mut several = false;
    for (kind, one, many) in KINDS {
        let mut all: Vec<Value> = style.looks.iter().filter(|l| l.kind == kind).map(|l| Value::Object(put(l, one, space))).collect();
        if all.len() > 1 && !many.is_empty() {
            several = true;
            items.push((many, Value::List(all)));
        } else if !all.is_empty() {
            items.push((one, all.swap_remove(0)));
        }
    }
    items.push(("numModifyingFX", Value::Number(style.looks.iter().filter(|l| l.on).count() as f64)));
    let all = Object { class: "null".to_owned(), items: items.into_iter().map(|(n, v)| (n.to_owned(), v)).collect() };
    let mut out = vec![0, 0, 0, 0, 0, 0, 0, 16];
    made::object(&mut out, &all);
    let name = match (group, several) {
        (true, _) => b"lfxs",
        (_, true) => b"lmfx",
        _ => b"lfx2",
    };
    Some((name, out))
}

fn percent(v: f32) -> Value {
    Value::Unit(b"#Prc", (v * 100.0) as f64)
}

fn pixels(v: f32) -> Value {
    Value::Unit(b"#Pxl", v as f64)
}

fn put(l: &Look, class: &str, space: &ColorSpace) -> Object {
    let Rgba { r, g, b, .. } = space.color_from_srgb(l.colour);
    let part = |v: f32| Value::Number(v.clamp(0.0, 1.0) as f64 * 255.0);
    let colour = Value::Object(obj("RGBC", [("Rd", part(r)), ("Grn", part(g)), ("Bl", part(b))]));
    let straight = || {
        let point = |v: f64| Value::Object(obj("CrPt", [("Hrzn", Value::Number(v)), ("Vrtc", Value::Number(v))]));
        let curve = Value::List(vec![point(0.0), point(255.0)]);
        Value::Object(obj("ShpC", [("Nm", Value::Text("Linear".to_owned())), ("Crv", curve)]))
    };
    let mut items = vec![("enab", Value::Bool(l.on)), ("present", Value::Bool(true)), ("showInDialog", Value::Bool(true))];
    let (mode, much) = (("Md", Value::Of("BlnM", name_of(l.blend))), ("Opct", percent(l.opacity)));
    match l.kind {
        LookKind::Outline => {
            let place = match l.place {
                Place::Outside => "OutF",
                Place::Centre => "CtrF",
                Place::Inside => "InsF",
            };
            items.extend([("Styl", Value::Of("FStl", place)), ("PntT", Value::Of("FrFl", "SClr")), mode, much]);
            items.extend([("Sz", pixels(l.size)), ("Clr", colour), ("overprint", Value::Bool(false))]);
        }
        LookKind::Colour => items.extend([mode, much, ("Clr", colour)]),
        LookKind::Shadow | LookKind::InnerShadow => {
            let angle = Value::Unit(b"#Ang", l.angle as f64);
            items.extend([mode, ("Clr", colour), much, ("uglg", Value::Bool(false)), ("lagl", angle)]);
            items.extend([("Dstn", pixels(l.distance)), ("Ckmt", pixels(l.spread * 100.0)), ("blur", pixels(l.size))]);
            items.extend([("Nose", percent(0.0)), ("AntA", Value::Bool(false)), ("TrnS", straight())]);
            if l.kind == LookKind::Shadow {
                items.push(("layerConceals", Value::Bool(true)));
            }
        }
        LookKind::Glow | LookKind::InnerGlow => {
            items.extend([mode, much, ("Clr", colour), ("GlwT", Value::Of("BETE", "SfBL"))]);
            items.extend([("Ckmt", pixels(l.spread * 100.0)), ("blur", pixels(l.size)), ("Nose", percent(0.0))]);
            items.extend([("ShdN", percent(0.0)), ("AntA", Value::Bool(false))]);
            if l.kind == LookKind::InnerGlow {
                items.push(("glwS", Value::Of("IGSr", "SrcE")));
            }
            items.extend([("TrnS", straight()), ("Inpr", percent(0.5))]);
        }
    }
    Object { class: class.to_owned(), items: items.into_iter().map(|(n, v)| (n.to_owned(), v)).collect() }
}

fn name_of(mode: BlendMode) -> &'static str {
    use BlendMode as B;
    match mode {
        B::Multiply => "Mltp",
        B::Screen => "Scrn",
        B::Overlay => "Ovrl",
        B::Darken => "Drkn",
        B::Lighten => "Lghn",
        B::ColorDodge => "CDdg",
        B::ColorBurn => "CBrn",
        B::HardLight => "HrdL",
        B::SoftLight => "SftL",
        B::Difference => "Dfrn",
        B::Exclusion => "Xclu",
        B::Add => "linearDodge",
        B::Subtract => "blendSubtraction",
        B::Divide => "blendDivide",
        B::LinearBurn => "linearBurn",
        B::LinearLight => "linearLight",
        B::VividLight => "vividLight",
        B::PinLight => "pinLight",
        B::HardMix => "hardMix",
        B::DarkerColor => "darkerColor",
        B::LighterColor => "lighterColor",
        B::Hue => "H",
        B::Saturation => "Strt",
        B::Color => "Clr",
        B::Luminosity => "Lmns",
        _ => "Nrml",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effects_are_read_as_they_were_written() {
        let space = ColorSpace::default();
        let mut looks: Vec<Look> = KINDS.iter().map(|k| Look { angle: 33.0, distance: 0.0, ..Look::new(k.0) }).collect();
        looks[0].distance = 12.0;
        (looks[1].spread, looks[1].on) = (0.25, false);
        looks[5].place = Place::Centre;
        for l in looks.iter_mut().filter(|l| !l.kind.has_direction()) {
            l.angle = Look::new(l.kind).angle;
        }
        looks.iter_mut().filter(|l| matches!(l.kind, LookKind::Colour)).for_each(|l| l.size = Look::new(l.kind).size);
        let near = |a: &Look, b: &Look| {
            let close = |x: f32, y: f32| (x - y).abs() < 1e-3;
            assert!(close(a.opacity, b.opacity) && close(a.spread, b.spread) && close(a.colour.r, b.colour.r));
            assert_eq!(
                Look { opacity: 0.0, spread: 0.0, colour: Rgba::BLACK, ..*a },
                Look { opacity: 0.0, spread: 0.0, colour: Rgba::BLACK, ..*b }
            );
        };
        let mut style = Style { looks, ..Style::default() };
        for (more, group, name) in [(false, false, b"lfx2"), (true, false, b"lmfx"), (false, true, b"lfxs")] {
            if more {
                style.looks.insert(1, Look { size: 3.0, ..style.looks[0] });
            }
            let (found, data) = write(&style, group, &space).unwrap();
            assert_eq!(found, name);
            let mut lost = Vec::new();
            let back = read(Bytes(&data), 90.0, &space, &mut lost).unwrap();
            assert!(lost.is_empty(), "{lost:?}");
            assert_eq!(back.looks.len(), style.looks.len());
            back.looks.iter().zip(&style.looks).for_each(|(a, b)| near(a, b));
            assert!((0..data.len()).step_by(7).all(|n| read(Bytes(&data[..n]), 90.0, &space, &mut lost).is_err()));
            if more {
                style.looks.remove(1);
            }
        }
        for mode in BlendMode::ALL {
            assert!(blend_of(name_of(mode)).0 == mode || name_of(mode) == "Nrml", "{mode:?}");
        }
    }
}
