//! Layer effects in Photoshop's files.

use crate::abr::blend_of;
use crate::adobe::made::{self, obj};
use crate::adobe::{Bytes, Object, Value};
use crate::blend::BlendMode;
use crate::color::Rgba;
use crate::colorspace::ColorSpace;
use crate::curve::{Curve, MOST_POINTS};
use crate::gradient::Mix;
use crate::looks::{FURTHEST, LARGEST, Look, LookKind, Place, Style};
use crate::psd_adjust;
use crate::psd_shapes;
use crate::ramps::fitting;
use crate::relief::{DEEPEST, Relief, SOFTEST, Slope};
use crate::vector::Swatch;
use crate::veil::{SCALES, Veil, Weave};
use std::collections::HashMap;
use std::sync::Arc;

/// What each kind is called, alone and where there are several of it.
const KINDS: [(LookKind, &str, &str); 10] = [
    (LookKind::Shadow, "DrSh", "dropShadowMulti"),
    (LookKind::InnerShadow, "IrSh", "innerShadowMulti"),
    (LookKind::Glow, "OrGl", ""),
    (LookKind::InnerGlow, "IrGl", ""),
    (LookKind::Colour, "SoFi", "solidFillMulti"),
    (LookKind::Outline, "FrFX", "frameFXMulti"),
    (LookKind::Gradient, "GrFl", "gradientFillMulti"),
    (LookKind::Pattern, "patternFill", ""),
    (LookKind::Satin, "ChFX", ""),
    (LookKind::Bevel, "ebbl", ""),
];

/// The pictures that repeat in a file, by their ids.
pub type Patterns = HashMap<String, Arc<Swatch>>;

/// Read the effects of a layer, `light` being where it comes from for those
/// that do not say.
pub fn read(mut b: Bytes, light: f32, patterns: &Patterns, space: &ColorSpace, lost: &mut Vec<&str>) -> Result<Style, String> {
    if b.is_empty() {
        return Err("they are only there as older versions wrote them".to_owned());
    }
    b.u32()?;
    Ok(read_all(&Object::read(&mut b)?, light, patterns, space, lost))
}

/// The same once they are taken apart.
pub fn read_all(all: &Object, light: f32, patterns: &Patterns, space: &ColorSpace, lost: &mut Vec<&str>) -> Style {
    let mut style = Style { on: all.is("masterFXSwitch"), ..Style::default() };
    for (kind, one, several) in KINDS {
        let list = all.objects(several).collect::<Vec<_>>();
        let list = if list.is_empty() { all.object(one).into_iter().collect() } else { list };
        for o in list {
            match take(o, kind, light, patterns, space) {
                Some((look, whole)) => {
                    if !whole && look.on {
                        lost.push("some layer effects only come near what they were");
                    }
                    style.looks.push(look);
                }
                None if o.is("enab") && (kind == LookKind::Pattern || o.text("PntT") == Some("Ptrn")) => {
                    lost.push("patterns that are not in the file were left out")
                }
                None if o.is("enab") => lost.push("layer effects with gradients made of noise were left out"),
                None => {}
            }
        }
    }
    style.checked()
}

/// One effect, and whether it is all there.
fn take(o: &Object, kind: LookKind, light: f32, patterns: &Patterns, space: &ColorSpace) -> Option<(Look, bool)> {
    // What the outline is made of.
    let made = (kind == LookKind::Outline).then(|| o.text("PntT").unwrap_or("SClr"));
    let new = Look::new(kind);
    let share = |name: &str, otherwise: f32| o.number(name).map_or(otherwise, |v| v / 100.0);
    let angle = if o.is("uglg") { Some(light) } else { o.number("lagl").or(o.number("Angl")) };
    let of = |name: &str| space_colour(o.object(name)?, space);
    let way = |name: &str| o.text(name).map_or(BlendMode::Normal, |m| blend_of(m).0);
    let mut near = false;
    let veil = match (kind, made) {
        (LookKind::Gradient, _) | (_, Some("GrFl")) => Some(Veil {
            shape: psd_shapes::shape_of(o.text("Type")?, &mut near),
            mix: if o.text("gradientsInterpolationMethod") == Some("Perc") { Mix::Perceptual } else { Mix::Plain },
            scale: share("Scl", 1.0),
            at: o.object("Ofst").map_or([0.0; 2], |p| ["Hrzn", "Vrtc"].map(|n| p.number(n).unwrap_or(0.0) / 100.0)),
            fitted: o.get("Algn") != Some(&Value::Bool(false)),
            ..Veil::default()
        }),
        // It goes along with the glow.
        _ if kind.glows() && o.object("Grad").is_some() => {
            near |= o.number("ShdN").is_some_and(|v| v >= 1.0);
            let mix = if o.text("gradientsInterpolationMethod") == Some("Perc") { Mix::Perceptual } else { Mix::Plain };
            Some(Veil { mix, fitted: false, ..Veil::default() })
        }
        _ => None,
    };
    let veil = match veil {
        Some(mut v) => {
            v.set_stops(&fitting(psd_shapes::stops_of(o.object("Grad")?, false, space)?));
            Some(v)
        }
        None => None,
    };
    let weave = || {
        Some(Weave {
            picture: patterns.get(o.object("Ptrn")?.text("Idnt")?)?.clone(),
            scale: share("Scl", 1.0),
            at: o.object("phase").map_or([0.0; 2], |p| ["Hrzn", "Vrtc"].map(|n| p.number(n).unwrap_or(0.0))),
            fitted: o.get("Algn").or(o.get("Lnkd")) != Some(&Value::Bool(false)),
        })
    };
    let weave = match (kind, made) {
        (LookKind::Pattern, _) | (_, Some("Ptrn")) => Some(weave()?),
        // The bevel is there without it too.
        (LookKind::Bevel, _) if o.is("useTexture") => {
            let found = weave();
            near |= found.is_none();
            found
        }
        _ => None,
    };
    let relief = match kind {
        LookKind::Bevel => Some(Relief {
            slope: match o.text("bvlS") {
                Some("OtrB") => Slope::Outside,
                Some("Embs") => Slope::Across,
                Some("PlEb") => Slope::Pressed,
                other => {
                    near |= other != Some("InrB");
                    Slope::Inside
                }
            },
            cut: o.text("bvlT").is_some_and(|t| t != "SfBL"),
            depth: share("srgR", 1.0),
            soften: o.number("Sftn").unwrap_or(0.0),
            height: o.number("Lald").unwrap_or(30.0),
            dark: of("sdwC")?,
            dark_opacity: share("sdwO", 1.0),
            dark_blend: way("sdwM"),
            rough: share("textureDepth", 1.0) * if o.is("InvT") { -1.0 } else { 1.0 },
        }),
        _ => None,
    };
    let relief_whole = relief.is_none_or(|r| r.depth <= DEEPEST && r.soften <= SOFTEST);
    let whole = |scale: Option<f32>| scale.is_none_or(|s| SCALES.contains(&s));
    let whole = relief_whole && whole(veil.as_ref().map(|v| v.scale)) && whole(weave.as_ref().map(|w| w.scale));
    let (colour, opacity, blend) = match kind {
        LookKind::Bevel => (of("hglC")?, share("hglO", 1.0), way("hglM")),
        _ if kind.glows() && veil.is_some() => (of("Clr").unwrap_or(new.colour), share("Opct", 1.0), way("Md")),
        _ if veil.is_some() || weave.is_some() => (new.colour, share("Opct", 1.0), way("Md")),
        _ => (of("Clr")?, share("Opct", 1.0), way("Md")),
    };
    // The shape it fades by. A bevel has one for its slope, which can be
    // off, and one for its light.
    let mut shape = |name: &str| contour_of(o.object(name)?, &mut near);
    let (contour, gloss) = match kind {
        LookKind::Bevel => (if o.is("useShape") { shape("MpgS") } else { None }, shape("TrnS")),
        LookKind::Satin => (shape("MpgS"), None),
        _ if kind.has_contour() => (shape("TrnS"), None),
        _ => (None, None),
    };
    let look = Look {
        on: o.is("enab"),
        kind,
        colour,
        opacity,
        blend,
        size: o.number(if kind == LookKind::Outline { "Sz" } else { "blur" }).unwrap_or(new.size),
        spread: share("Ckmt", 0.0),
        range: if kind.glows() || kind == LookKind::Bevel && o.is("useShape") { share("Inpr", 0.5) } else { 1.0 },
        noise: if kind.has_spread() { share("Nose", 0.0) } else { 0.0 },
        angle: angle.unwrap_or(match (&veil, &weave) {
            _ if kind.glows() || kind == LookKind::Bevel => new.angle,
            (Some(_), _) => 90.0,
            (_, Some(_)) => 0.0,
            _ => new.angle,
        }),
        distance: o.number("Dstn").unwrap_or(0.0),
        place: match o.text("Styl") {
            Some("InsF") => Place::Inside,
            Some("CtrF") => Place::Centre,
            _ => Place::Outside,
        },
        turned: match kind {
            _ if veil.is_some() && !kind.glows() => o.is("Rvrs"),
            LookKind::Satin => o.is("Invr"),
            LookKind::InnerGlow => o.text("glwS") == Some("SrcC"),
            _ => o.text("bvlD") == Some("Out"),
        },
        contour,
        gloss,
        veil,
        weave,
        relief,
    };
    let whole = whole && !near;
    let whole = whole && look.size <= LARGEST && look.distance <= FURTHEST;
    Some((look, whole))
}

/// What an effect is to fade by, or none if that is a straight line.
fn contour_of(o: &Object, near: &mut bool) -> Option<Curve> {
    let Some(Value::List(all)) = o.get("Crv") else { return None };
    let point = |v: &Value| match v {
        // One that is not said to be smooth or not is.
        Value::Object(p) => {
            Some((["Hrzn", "Vrtc"].map(|n| p.number(n).unwrap_or(0.0) / 255.0), p.get("Cnty") == Some(&Value::Bool(false))))
        }
        _ => None,
    };
    let points: Vec<_> = all.iter().filter_map(point).collect();
    *near |= points.len() > MOST_POINTS;
    if points.iter().all(|(p, _)| (p[0] - p[1]).abs() < 1e-3) && points.first().is_none_or(|p| p.0[0] < 1e-3) {
        return None;
    }
    Some(Curve::bent(points)).filter(|c| !c.is_plain())
}

fn space_colour(o: &Object, space: &ColorSpace) -> Option<Rgba> {
    Some(space.color_to_srgb(psd_adjust::colour(o, space)?))
}

/// Whether a file cannot hold all of them.
pub fn more_than_fit(style: &Style) -> bool {
    KINDS.iter().filter(|k| k.2.is_empty()).any(|k| style.looks.iter().filter(|l| l.kind == k.0).count() > 1)
}

/// What a picture that repeats is called in a file. The same one is always
/// called the same.
pub fn id_of(picture: &Swatch) -> String {
    // FNV's, twice over.
    let hash = |from: u64| picture.png().iter().fold(from, |h, b| (h ^ *b as u64).wrapping_mul(0x0100_0000_01b3));
    let (a, b) = (hash(0xcbf2_9ce4_8422_2325), hash(0x6c62_272e_07bb_0142));
    format!("{:08x}-{:04x}-{:04x}-{:04x}-{:012x}", a >> 32, a >> 16 & 0xffff, a & 0xffff, b >> 48, b & 0xffff_ffff_ffff)
}

/// The effects as settings of a class, and whether there are several of a
/// kind.
pub fn all(style: &Style, class: &str, space: &ColorSpace) -> (Object, bool) {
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
    (Object { class: class.to_owned(), items: items.into_iter().map(|(n, v)| (n.to_owned(), v)).collect() }, several)
}

/// The effects as a part of a layer, and what that part is called.
pub fn write(style: &Style, group: bool, space: &ColorSpace) -> Option<(&'static [u8; 4], Vec<u8>)> {
    if style.looks.is_empty() {
        return None;
    }
    let (all, several) = all(style, "null", space);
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
    let colour = psd_adjust::put_colour(l.colour, space);
    let degrees = |v: f32| Value::Unit(b"#Ang", v as f64);
    let contour = |c: &Option<Curve>| {
        let (name, c) = (if c.is_some() { "Custom" } else { "Linear" }, c.clone().unwrap_or_default());
        let point = |(i, p): (usize, &[f32; 2])| {
            let [x, y] = p.map(|v| Value::Number(f64::from(v) * 255.0));
            let mut point = obj("CrPt", [("Hrzn", x), ("Vrtc", y)]);
            point.items.extend(c.is_corner(i).then(|| ("Cnty".to_owned(), Value::Bool(false))));
            Value::Object(point)
        };
        let curve = Value::List(c.points().iter().enumerate().map(point).collect());
        Value::Object(obj("ShpC", [("Nm", Value::Text(name.to_owned())), ("Crv", curve)]))
    };
    let veil = |v: &Veil| {
        let at = obj("Pnt", [("Hrzn", percent(v.at[0])), ("Vrtc", percent(v.at[1]))]);
        [
            ("gradientsInterpolationMethod", psd_shapes::mix_name(v.mix)),
            ("Grad", psd_shapes::gradient_of(&v.stops(), space)),
            ("Angl", degrees(l.angle)),
            ("Type", psd_shapes::shape_name(v.shape)),
            ("Rvrs", Value::Bool(l.turned)),
            ("Dthr", Value::Bool(false)),
            ("Algn", Value::Bool(v.fitted)),
            ("Scl", percent(v.scale)),
            ("Ofst", Value::Object(at)),
        ]
    };
    let weave = |w: &Weave, bound: &'static str| {
        let pattern = obj("Ptrn", [("Nm", Value::Text("Pattern".to_owned())), ("Idnt", Value::Text(id_of(&w.picture)))]);
        let at = obj("Pnt", [("Hrzn", Value::Real(w.at[0] as f64)), ("Vrtc", Value::Real(w.at[1] as f64))]);
        [
            ("Ptrn", Value::Object(pattern)),
            ("Angl", degrees(l.angle)),
            ("Scl", percent(w.scale)),
            (bound, Value::Bool(w.fitted)),
            ("phase", Value::Object(at)),
        ]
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
            let made = match (&l.veil, &l.weave) {
                (Some(_), _) => "GrFl",
                (None, Some(_)) => "Ptrn",
                (None, None) => "SClr",
            };
            items.extend([("Styl", Value::Of("FStl", place)), ("PntT", Value::Of("FrFl", made)), mode, much]);
            items.extend([("Sz", pixels(l.size)), ("Clr", colour)]);
            items.extend(l.veil.iter().flat_map(veil));
            items.extend(l.weave.iter().flat_map(|w| weave(w, "Lnkd")));
            items.push(("overprint", Value::Bool(false)));
        }
        LookKind::Colour => items.extend([mode, much, ("Clr", colour)]),
        LookKind::Gradient => {
            items.extend([mode, much]);
            items.extend(veil(&l.veil.clone().unwrap_or_default()));
        }
        LookKind::Pattern => {
            items.extend([mode, much]);
            items.extend(weave(&l.weave.clone().unwrap_or_default(), "Algn"));
        }
        LookKind::Satin => {
            items.extend([mode, ("Clr", colour), ("AntA", Value::Bool(false)), ("Invr", Value::Bool(l.turned)), much]);
            items.extend([
                ("lagl", degrees(l.angle)),
                ("Dstn", pixels(l.distance)),
                ("blur", pixels(l.size)),
                ("MpgS", contour(&l.contour)),
            ]);
        }
        LookKind::Bevel => {
            let r = l.relief.unwrap_or_default();
            let slope = match r.slope {
                Slope::Inside => "InrB",
                Slope::Outside => "OtrB",
                Slope::Across => "Embs",
                Slope::Pressed => "PlEb",
            };
            items.extend([("hglM", mode.1), ("hglC", colour), ("hglO", much.1)]);
            items.extend([("sdwM", Value::Of("BlnM", name_of(r.dark_blend))), ("sdwC", psd_adjust::put_colour(r.dark, space))]);
            items.extend([("sdwO", percent(r.dark_opacity)), ("bvlT", Value::Of("bvlT", if r.cut { "PrBL" } else { "SfBL" }))]);
            items.extend([("bvlS", Value::Of("BESl", slope)), ("uglg", Value::Bool(false)), ("lagl", degrees(l.angle))]);
            items.extend([("Lald", degrees(r.height)), ("srgR", percent(r.depth)), ("blur", pixels(l.size))]);
            items.extend([("bvlD", Value::Of("BESs", if l.turned { "Out" } else { "In" })), ("TrnS", contour(&l.gloss))]);
            items.extend([("antialiasGloss", Value::Bool(false)), ("Sftn", pixels(r.soften))]);
            let shaped = l.contour.is_some() || l.range < 1.0;
            items.push(("useShape", Value::Bool(shaped)));
            if shaped {
                items.extend([("MpgS", contour(&l.contour)), ("AntA", Value::Bool(false)), ("Inpr", percent(l.range))]);
            }
            items.push(("useTexture", Value::Bool(l.weave.is_some())));
            if let Some(w) = &l.weave {
                items.extend([("InvT", Value::Bool(r.rough < 0.0)), ("textureDepth", percent(r.rough.abs()))]);
                items.extend(weave(w, "Algn").into_iter().filter(|i| i.0 != "Angl"));
            }
        }
        LookKind::Shadow | LookKind::InnerShadow => {
            items.extend([mode, ("Clr", colour), much, ("uglg", Value::Bool(false)), ("lagl", degrees(l.angle))]);
            items.extend([("Dstn", pixels(l.distance)), ("Ckmt", pixels(l.spread * 100.0)), ("blur", pixels(l.size))]);
            items.extend([("Nose", percent(l.noise)), ("AntA", Value::Bool(false)), ("TrnS", contour(&l.contour))]);
            if l.kind == LookKind::Shadow {
                items.push(("layerConceals", Value::Bool(true)));
            }
        }
        LookKind::Glow | LookKind::InnerGlow => {
            items.extend([mode, much]);
            match &l.veil {
                Some(v) => items.extend(veil(v).into_iter().filter(|i| ["gradientsInterpolationMethod", "Grad"].contains(&i.0))),
                None => items.push(("Clr", colour)),
            }
            items.push(("GlwT", Value::Of("BETE", "SfBL")));
            items.extend([("Ckmt", pixels(l.spread * 100.0)), ("blur", pixels(l.size)), ("Nose", percent(l.noise))]);
            items.extend([("ShdN", percent(0.0)), ("AntA", Value::Bool(false))]);
            if l.kind == LookKind::InnerGlow {
                items.push(("glwS", Value::Of("IGSr", if l.turned { "SrcC" } else { "SrcE" })));
            }
            items.extend([("TrnS", contour(&l.contour)), ("Inpr", percent(l.range))]);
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
        B::Dissolve => "Dslv",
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
        let mut looks: Vec<Look> = KINDS.iter().map(|k| Look { angle: 33.0, distance: 0.0, turned: false, ..Look::new(k.0) }).collect();
        looks[0].distance = 12.0;
        (looks[1].spread, looks[1].on) = (0.25, false);
        looks[5].place = Place::Centre;
        (looks[6].turned, looks[9].turned, looks[9].size) = (true, true, 12.0);
        looks[6].veil =
            Some(Veil { at: [0.25, -0.5], scale: 1.5, fitted: false, shape: crate::gradient::Shape::Conical, ..Veil::default() });
        looks[7].weave = Some(Weave { at: [3.0, 7.5], scale: 2.0, ..Weave::default() });
        // Each that can has a contour, corners and all.
        for (l, name) in looks.iter_mut().filter(|l| l.kind.has_contour()).zip(["Roof", "Ring", "Steps", "Valley", "Dome", "Bowl"]) {
            l.contour = Curve::contour(name);
        }
        (looks[2].range, looks[9].range) = (0.75, 0.25);
        looks[9].gloss = Curve::contour("Two rings");
        looks[3].turned = true;
        looks[9].relief = Some(Relief { slope: Slope::Pressed, cut: true, soften: 2.0, depth: 2.5, rough: -1.5, ..Relief::default() });
        looks[9].weave = Some(Weave { at: [1.0, 2.0], scale: 0.5, fitted: true, ..Weave::default() });
        (looks[0].noise, looks[2].noise, looks[3].noise) = (0.25, 0.5, 1.0);
        looks[2].veil = Some(Veil { fitted: false, mix: Mix::Plain, ..Veil::default() });
        let patterns = Patterns::from([(id_of(&Weave::default().picture), Weave::default().picture)]);
        let angled = |l: &Look| l.kind.is_lit() || l.veil.is_some() && !l.kind.glows() || l.weave.is_some() || l.kind == LookKind::Satin;
        for l in looks.iter_mut().filter(|l| !angled(l)) {
            l.angle = Look::new(l.kind).angle;
        }
        looks.iter_mut().filter(|l| l.kind.covers()).for_each(|l| l.size = Look::new(l.kind).size);
        let near = |a: &Look, b: &Look| {
            let close = |x: f32, y: f32| (x - y).abs() < 1e-3;
            assert!(
                close(a.opacity, b.opacity)
                    && close(a.spread, b.spread)
                    && close(a.range, b.range)
                    && close(a.noise, b.noise)
                    && close(a.colour.r, b.colour.r)
            );
            assert_eq!(
                Look { opacity: 0.0, spread: 0.0, range: 1.0, noise: 0.0, colour: Rgba::BLACK, ..a.clone() },
                Look { opacity: 0.0, spread: 0.0, range: 1.0, noise: 0.0, colour: Rgba::BLACK, ..b.clone() }
            );
        };
        let mut style = Style { looks, ..Style::default() };
        for (more, group, name) in [(false, false, b"lfx2"), (true, false, b"lmfx"), (false, true, b"lfxs")] {
            if more {
                let (veil, weave) = (style.looks[6].veil.clone(), style.looks[7].weave.clone());
                style.looks.insert(6, Look { veil, angle: 33.0, ..style.looks[5].clone() });
                style.looks.insert(7, Look { weave, angle: 33.0, ..style.looks[5].clone() });
                style.looks.insert(1, Look { size: 3.0, ..style.looks[0].clone() });
            }
            let (found, data) = write(&style, group, &space).unwrap();
            assert_eq!(found, name);
            let mut lost = Vec::new();
            let back = read(Bytes(&data), 90.0, &patterns, &space, &mut lost).unwrap();
            assert!(lost.is_empty(), "{lost:?}");
            assert_eq!(back.looks.len(), style.looks.len());
            back.looks.iter().zip(&style.looks).for_each(|(a, b)| near(a, b));
            assert!((0..data.len()).step_by(7).all(|n| read(Bytes(&data[..n]), 90.0, &patterns, &space, &mut lost).is_err()));
            if more {
                style.looks.remove(1);
            }
        }
        for mode in BlendMode::ALL {
            assert!(blend_of(name_of(mode)).0 == mode || name_of(mode) == "Nrml", "{mode:?}");
        }
    }
}
