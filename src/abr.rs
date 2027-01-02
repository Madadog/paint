//! Photoshop's brushes (`.abr`), from the oldest kind to the newest.

use crate::adobe::{Bytes, Object, unpack_bits};
use crate::brush::own::{Cover, OwnTip, Paper, Picture};
use crate::brush::sets::Found;
use crate::brush::{Aim, Brush, EngineKind, GrainMode, Link, Meld, Rotation, ScatterWay, Second, Sensor, Tip, Touch};
use crate::curve::Curve;
use std::collections::HashMap;
use std::sync::Arc;

/// The pictures of the tips and the patterns in a file, by their ids.
#[derive(Default)]
struct Stock {
    tips: HashMap<String, (Arc<OwnTip>, f32)>,
    /// In the order of the file, for files that have nothing else.
    order: Vec<String>,
    patterns: HashMap<String, (String, Picture)>,
}

/// Every set of brushes in a file: they can be in groups.
pub fn read(bytes: &[u8], fallback: &str) -> Result<Vec<Found>, String> {
    let mut b = Bytes(bytes);
    let version = b.u16()?;
    let found = match version {
        1 | 2 => vec![read_old(&mut b, version, fallback)?],
        6 | 7 | 9 | 10 => read_new(&mut b, fallback)?,
        _ => return Err("it is not a brush file of Photoshop's that can be read".to_owned()),
    };
    if found.iter().all(|f| f.brushes.is_empty()) {
        return Err("there are no brushes in it".to_owned());
    }
    Ok(found.into_iter().filter(|f| !f.brushes.is_empty()).collect())
}

/// The size, depth, packing and pixels of a tip: how much paint is where.
fn bitmap(b: &mut Bytes) -> Result<Picture, String> {
    let area = b.rect()?;
    let (w, h) = (area.width(), area.height());
    if !(1..=10_000).contains(&w) || !(1..=10_000).contains(&h) {
        return Err("a tip has no size that can be".to_owned());
    }
    let (w, h) = (w as usize, h as usize);
    let wide = match b.u16()? {
        8 => 1,
        16 => 2,
        _ => return Err("a tip is of a depth that is not known".to_owned()),
    };
    let data = unpacked(b, w * wide, h)?;
    let all = if wide == 1 {
        data
    } else {
        let deep: Vec<u32> = data.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]]) as u32).collect();
        // Photoshop itself counts to half of what there is room for.
        let most = if deep.iter().any(|v| *v > 32768) { 65535 } else { 32768 };
        deep.iter().map(|v| (v * 255 / most) as u8).collect()
    };
    Ok(Picture { w, h, px: all.iter().map(|v| [255 - v, 255 - v, 255 - v, 255]).collect() })
}

fn unpacked(b: &mut Bytes, row: usize, h: usize) -> Result<Vec<u8>, String> {
    if b.u8()? == 0 {
        return Ok(b.take(row * h)?.to_vec());
    }
    let sizes = (0..h).map(|_| b.u16()).collect::<Result<Vec<_>, _>>()?;
    let mut out = Vec::new();
    for size in sizes {
        unpack_bits(b.take(size as usize)?, row, &mut out)?;
    }
    Ok(out)
}

fn tip_of(name: &str, picture: Picture) -> Result<(Arc<OwnTip>, f32), String> {
    let size = picture.w.max(picture.h) as f32;
    Ok((Arc::new(OwnTip::from_frames(name, &[picture], Cover::Dark, Vec::new())?), size))
}

/// Photoshop 6 and earlier: tips and hardly anything else.
fn read_old(b: &mut Bytes, version: u16, fallback: &str) -> Result<Found, String> {
    let mut found = Found { name: fallback.to_owned(), ..Default::default() };
    for i in 1..=b.u16()? {
        let kind = b.u16()?;
        let Ok(mut part) = b.part(false) else { break };
        let p = &mut part;
        let mut one = || -> Result<Brush, String> {
            p.take(4)?;
            let spacing = p.u16()? as f32 / 100.0;
            let mut brush =
                Brush { name: format!("{fallback} {i}"), spacing: if spacing > 0.0 { spacing } else { 0.1 }, ..Default::default() };
            if kind == 1 {
                brush.size = p.u16()? as f32;
                brush.roundness = p.u16()? as f32 / 100.0;
                brush.angle = -(p.u16()? as i16 as f32);
                brush.hardness = p.u16()? as f32 / 100.0;
            } else {
                let name = if version == 2 { p.text()? } else { String::new() };
                if !name.is_empty() {
                    brush.name = name;
                }
                // Whether it is smooth, and its place in fewer bytes.
                p.take(9)?;
                let (tip, size) = tip_of(&brush.name, bitmap(p)?)?;
                (brush.tip, brush.own_tip, brush.size) = (Tip::Own, Some(tip), size);
            }
            brush.clamp_size();
            Ok(brush)
        };
        match one() {
            Ok(brush) => found.brushes.push(brush),
            Err(e) => found.notes.push(format!("Left out: brush {i} ({e})")),
        }
    }
    Ok(found)
}

fn read_new(b: &mut Bytes, fallback: &str) -> Result<Vec<Found>, String> {
    let minor = b.u16()?;
    let mut stock = Stock::default();
    let (mut settings, mut groups) = (None, None);
    while b.0.len() >= 12 {
        if b.take(4)? != b"8BIM" {
            break;
        }
        let kind = b.take(4)?;
        let size = b.u32()? as usize;
        let mut part = Bytes(b.take(size.min(b.0.len()))?);
        b.take(size.wrapping_neg() % 4 % (b.0.len() + 1))?;
        match kind {
            b"samp" => {
                while let Ok(size) = part.u32() {
                    let size = (size as usize).next_multiple_of(4).min(part.0.len());
                    let mut one = Bytes(part.take(size)?);
                    let id = one.short_text()?;
                    // What is skipped has the size again, and more.
                    let tip = one.take(if minor == 1 { 10 } else { 264 }).map(|_| ()).and_then(|()| bitmap(&mut one));
                    if let Ok(tip) = tip.and_then(|p| tip_of("Tip", p)) {
                        stock.tips.insert(id.clone(), tip);
                        stock.order.push(id);
                    }
                }
            }
            b"patt" => {
                while let Ok(size) = part.u32() {
                    let size = (size as usize).next_multiple_of(4).min(part.0.len());
                    if let Ok((id, name, picture)) = pattern(&mut Bytes(part.take(size)?)) {
                        stock.patterns.insert(id, (name, picture));
                    }
                }
            }
            b"desc" => settings = Some(Object::read(&mut part)?),
            b"phry" => groups = Object::read(&mut part).ok(),
            _ => {}
        }
    }
    let Some(settings) = settings else {
        // The tips alone are better than nothing.
        let mut found = Found { name: fallback.to_owned(), ..Default::default() };
        for (i, id) in stock.order.iter().enumerate() {
            let (tip, size) = stock.tips[id].clone();
            let mut brush = Brush {
                name: format!("{fallback} {}", i + 1),
                tip: Tip::Own,
                own_tip: Some(tip),
                size,
                spacing: 0.25,
                ..Default::default()
            };
            brush.clamp_size();
            found.brushes.push(brush);
        }
        return Ok(vec![found]);
    };
    // Which group each of the brushes is in, if they are in any.
    let mut of: Vec<String> = Vec::new();
    let mut open: Vec<String> = Vec::new();
    for o in groups.iter().flat_map(|g| g.objects("hierarchy")) {
        match &*o.class {
            "Grup" => open.push(plain_name(o.text("Nm").unwrap_or_default())),
            "groupEnd" => drop(open.pop()),
            "preset" => of.push(open.join(" – ")),
            _ => {}
        }
    }
    let mut sets: Vec<Found> = Vec::new();
    for (i, o) in settings.objects("Brsh").enumerate() {
        let group = of.get(i).filter(|g| !g.is_empty()).map_or(fallback, |g| g);
        let at = sets.iter().position(|s| s.name == group).unwrap_or_else(|| {
            sets.push(Found { name: group.to_owned(), ..Default::default() });
            sets.len() - 1
        });
        let mut name = plain_name(o.text("Nm").unwrap_or_default());
        if name.is_empty() {
            name = format!("{group} {}", sets[at].brushes.len() + 1);
        }
        let mut notes = Vec::new();
        let mut brush = brush_of(o, &stock, &mut notes);
        brush.name = name;
        brush.clamp_size();
        sets[at].notes.extend(notes.iter().map(|n| format!("{}: {n}", brush.name)));
        sets[at].brushes.push(brush);
    }
    Ok(sets)
}

/// Some names are keys for a translation, with the English after them.
fn plain_name(name: &str) -> String {
    let name = if name.starts_with("$$$") { name.split_once('=').map_or(name, |n| n.1) } else { name };
    name.trim().to_owned()
}

/// A pattern: its id, its name and its picture.
pub fn pattern(b: &mut Bytes) -> Result<(String, String, Picture), String> {
    let other = || "a pattern is of a kind that is not known".to_owned();
    if b.u32()? != 1 {
        return Err(other());
    }
    let mode = b.u32()?;
    b.take(4)?;
    let name = plain_name(&b.text()?);
    let id = b.short_text()?;
    let mut palette = None;
    if mode == 2 {
        palette = Some(b.take(768)?);
        if b.0.get(..4) != Some(&[0, 0, 0, 3]) {
            b.take(4)?;
        }
    }
    if b.u32()? != 3 {
        return Err(other());
    }
    b.take(4)?;
    let area = b.rect()?;
    let (w, h) = (area.width(), area.height());
    if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) {
        return Err(other());
    }
    let (w, h) = (w as usize, h as usize);
    let parts = match mode {
        1 | 2 => 1,
        3 => 3,
        _ => return Err(other()),
    };
    // The places there are for channels, and two more: what shows through is
    // in the first after the colours that is used.
    let places = b.u32()?.min(64) + 2;
    let mut planes: Vec<Vec<u8>> = Vec::new();
    for _ in 0..places {
        if planes.len() > parts || b.0.len() < 4 {
            break;
        }
        if b.u32()? == 0 {
            continue;
        }
        let mut one = b.part(false)?;
        if one.is_empty() {
            continue;
        }
        one.take(4)?;
        let at = one.rect()?;
        let deep = one.u16()? as usize / 8;
        if at.width() as usize != w || at.height() as usize != h || !matches!(deep, 1 | 2) {
            return Err(other());
        }
        planes.push(unpacked(&mut one, w * deep, h)?.into_iter().step_by(deep).collect());
    }
    if planes.len() < parts {
        return Err(other());
    }
    let solid = |i: usize| planes.get(parts).map_or(255, |p| p[i]);
    let px = (0..w * h).map(|i| match palette {
        Some(p) => [0, 1, 2, 3].map(|c| if c == 3 { solid(i) } else { p[planes[0][i] as usize * 3 + c] }),
        None => [0, 1, 2, 3].map(|c| if c == 3 { solid(i) } else { planes[c.min(parts - 1)][i] }),
    });
    Ok((id, name, Picture { w, h, px: px.collect() }))
}

/// A pattern as files hold it, its length first.
pub fn write_pattern(out: &mut Vec<u8>, id: &str, name: &str, picture: &Picture) {
    let (w, h) = (picture.w as u32, picture.h as u32);
    let mut one = Vec::new();
    for v in [1u32, 3] {
        one.extend(v.to_be_bytes());
    }
    one.extend([h as u16, w as u16].map(u16::to_be_bytes).concat());
    crate::adobe::made::text(&mut one, name);
    one.push(id.len().min(255) as u8);
    one.extend(id.bytes().take(255));
    let rect = [0, 0, h, w].map(u32::to_be_bytes).concat();
    let mut all = rect.clone();
    all.extend(24u32.to_be_bytes());
    let plane = |all: &mut Vec<u8>, c: usize| {
        all.extend(1u32.to_be_bytes());
        all.extend((23 + w * h).to_be_bytes());
        all.extend(8u32.to_be_bytes());
        all.extend(&rect);
        all.extend([0, 8, 0]);
        all.extend(picture.px.iter().map(|p| p[c]));
    };
    (0..3).for_each(|c| plane(&mut all, c));
    // The channels there could be, and one for a mask.
    all.extend([0; 4 * (24 - 3 + 1)]);
    if picture.px.iter().any(|p| p[3] < 255) {
        plane(&mut all, 3);
    } else {
        all.extend([0; 4]);
    }
    one.extend(3u32.to_be_bytes());
    one.extend((all.len() as u32).to_be_bytes());
    one.extend(all);
    out.extend((one.len() as u32).to_be_bytes());
    out.extend(one);
    out.resize(out.len().next_multiple_of(4), 0);
}

// ------------------------------------------------------------ settings

fn share(o: &Object, name: &str) -> Option<f32> {
    o.number(name).map(|v| v / 100.0)
}

/// What changes one of the settings along a stroke: something about the
/// pen, and chance. `least` is how little of it there can be.
fn change(b: &mut Brush, o: Option<&Object>, to: Aim, least: f32) {
    let Some(o) = o else { return };
    let least = share(o, "Mnm").unwrap_or(0.0).max(least).clamp(0.0, 1.0);
    let line = |a: f32, z: f32| Curve::new(vec![[0.0, a], [1.0, z]]);
    let from = match o.number("bVTy").unwrap_or(0.0) as i32 {
        1 => Some(Sensor::Distance),
        2 => Some(Sensor::Pressure),
        3 => Some(Sensor::Tilt),
        _ => None,
    };
    if let Some(from) = from {
        // A count of dabs is how far that is.
        let span = o.number("fStp").unwrap_or(25.0).max(1.0) * (b.size * b.spacing).max(1.0);
        let curve = if from == Sensor::Distance { line(1.0, least) } else { line(least, 1.0) };
        match (from, to) {
            (Sensor::Pressure, Aim::Size) => b.size_pressure = 1.0 - least,
            (Sensor::Pressure, Aim::Flow) => b.flow_pressure = 1.0 - least,
            _ => b.links.push(Link { from, to, curve, amount: 1.0, span, again: false }),
        }
    }
    let jitter = share(o, "jitter").unwrap_or(0.0).clamp(0.0, 1.0) * (1.0 - least);
    if jitter > 0.0 {
        match to {
            Aim::Size => b.jitter_size = jitter,
            Aim::Flow => b.jitter_flow = jitter,
            _ => b.links.push(Link { from: Sensor::Chance, to, curve: line(1.0 - jitter, 1.0), ..Default::default() }),
        }
    }
}

/// The shape of a tip, its size and how far apart its dabs are.
fn shape(o: &Object, stock: &Stock, notes: &mut Vec<String>) -> Brush {
    let mut b = Brush {
        size: o.number("Dmtr").unwrap_or(20.0),
        angle: -o.number("Angl").unwrap_or(0.0),
        roundness: share(o, "Rndn").unwrap_or(1.0).clamp(0.03, 1.0),
        hardness: share(o, "Hrdn").unwrap_or(1.0).clamp(0.0, 1.0),
        spacing: share(o, "Spcn").filter(|_| o.is("Intr")).unwrap_or(0.1).clamp(0.01, 10.0),
        ..Default::default()
    };
    match &*o.class {
        "sampledBrush" => match o.text("sampledData").and_then(|id| stock.tips.get(id)) {
            Some((tip, _)) => {
                // One that stands on its head is turned half round or over.
                let (over, down) = (o.is("flipX"), o.is("flipY"));
                let tip = if over || down { Arc::new(tip.turned_over(over, down)) } else { tip.clone() };
                (b.tip, b.own_tip) = (Tip::Own, Some(tip));
            }
            None => notes.push("the picture of its tip is not there".to_owned()),
        },
        "dBrush" => {
            b.engine = EngineKind::Bristle;
            b.bristles = (share(o, "Dnst").unwrap_or(0.5) * 90.0).clamp(8.0, 120.0) as u32;
            b.fibre_width = (share(o, "thickness").unwrap_or(0.1) * b.size * 0.1).clamp(0.8, 6.0);
        }
        "dTips" => {
            b.hardness = share(o, "dtipsHardness").unwrap_or(0.7).clamp(0.0, 1.0);
            notes.push("its tip, which wears or sprays, is a plain round one here".to_owned());
        }
        _ => {}
    }
    b
}

fn meld_of(name: &str) -> Meld {
    match name {
        "Drkn" => Meld::Darken,
        "Ovrl" => Meld::Overlay,
        "CDdg" => Meld::Dodge,
        "CBrn" => Meld::Burn,
        "linearDodge" => Meld::LinearDodge,
        "linearBurn" => Meld::LinearBurn,
        "hardMix" => Meld::HardMix,
        "blendSubtraction" | "Sbtr" => Meld::Subtract,
        _ => Meld::Multiply,
    }
}

/// A way of blending by its name in settings, and whether that is "clear".
pub fn blend_of(name: &str) -> (crate::blend::BlendMode, bool) {
    use crate::blend::BlendMode as B;
    let mode = match name {
        "Mltp" => B::Multiply,
        "Scrn" => B::Screen,
        "Ovrl" => B::Overlay,
        "Drkn" => B::Darken,
        "Lghn" => B::Lighten,
        "CDdg" => B::ColorDodge,
        "CBrn" => B::ColorBurn,
        "HrdL" => B::HardLight,
        "SftL" => B::SoftLight,
        "Dfrn" => B::Difference,
        "Xclu" => B::Exclusion,
        "linearDodge" => B::Add,
        "blendSubtraction" => B::Subtract,
        "blendDivide" => B::Divide,
        "Dslv" => B::Dissolve,
        "linearBurn" => B::LinearBurn,
        "linearLight" => B::LinearLight,
        "vividLight" => B::VividLight,
        "pinLight" => B::PinLight,
        "hardMix" => B::HardMix,
        "darkerColor" => B::DarkerColor,
        "lighterColor" => B::LighterColor,
        "H" => B::Hue,
        "Strt" => B::Saturation,
        "Clr" => B::Color,
        "Lmns" => B::Luminosity,
        _ => B::Normal,
    };
    (mode, name == "Clar")
}

fn scatter(b: &mut Brush, o: &Object) {
    if !o.is("useScatter") {
        return;
    }
    b.scatter_way = if o.is("bothAxes") { ScatterWay::Around } else { ScatterWay::Across };
    let few = 1.0 - o.object("countDynamics").and_then(|d| share(d, "jitter")).unwrap_or(0.0) * 0.5;
    b.count = (o.number("Cnt").unwrap_or(1.0) * few).round().clamp(1.0, 16.0) as u32;
    if let Some(d) = o.object("scatterDynamics") {
        b.scatter = share(d, "jitter").unwrap_or(0.0).clamp(0.0, 10.0);
        let mut pen = d.clone();
        pen.items.retain(|i| i.0 != "jitter");
        change(b, Some(&pen), Aim::Scatter, 0.0);
    }
}

fn brush_of(o: &Object, stock: &Stock, notes: &mut Vec<String>) -> Brush {
    let Some(tip) = o.object("Brsh") else {
        notes.push("it has no tip".to_owned());
        return Brush::default();
    };
    let mut b = shape(tip, stock, notes);
    if o.is("useTipDynamics") {
        change(&mut b, o.object("szVr"), Aim::Size, share(o, "minimumDiameter").unwrap_or(0.0));
        change(&mut b, o.object("roundnessDynamics"), Aim::Roundness, share(o, "minimumRoundness").unwrap_or(0.25));
        if let Some(turn) = o.object("angleDynamics") {
            b.jitter_angle = share(turn, "jitter").unwrap_or(0.0).clamp(0.0, 1.0);
            match turn.number("bVTy").unwrap_or(0.0) as i32 {
                5 | 6 => b.rotation = Rotation::Direction,
                3 | 7 | 8 => b.rotation = Rotation::Tilt,
                2 => b.links.push(Link { to: Aim::Angle, ..Default::default() }),
                _ => {}
            }
        }
        b.flip = ["flipX", "flipY"].map(|n| o.is(n));
    }
    scatter(&mut b, o);
    if o.is("useTexture")
        && let Some(t) = o.object("Txtr")
    {
        let (bright, steep) = (o.number("textureBrightness").unwrap_or(0.0) / 150.0, o.number("textureContrast").unwrap_or(0.0) / 100.0);
        let invert = o.is("InvT");
        let look = |v: f32| {
            let v = if invert { 1.0 - v } else { v };
            ((v - 0.5) * (1.0 + steep).max(0.0) + 0.5 + bright * 0.5).clamp(0.0, 1.0)
        };
        let paper = t.text("Idnt").and_then(|id| stock.patterns.get(id)).and_then(|(name, p)| Paper::from_picture(name, p, look).ok());
        match paper {
            Some(paper) => {
                b.paper = Some(Arc::new(paper));
                b.grain = share(o, "textureDepth").unwrap_or(1.0).clamp(0.0, 1.0);
                b.grain_scale = share(o, "textureScale").unwrap_or(1.0).clamp(0.02, 20.0);
                b.grain_mode = GrainMode::Meld(meld_of(o.text("textureBlendMode").unwrap_or("Mltp")));
                if o.is("TxtC") {
                    change(&mut b, o.object("textureDepthDynamics"), Aim::Grain, share(o, "minimumDepth").unwrap_or(0.0));
                }
            }
            None => notes.push("its texture is not in the file".to_owned()),
        }
    }
    if let Some(d) = o.object("dualBrush").filter(|d| d.is("useDualBrush"))
        && let Some(tip) = d.object("Brsh")
    {
        let mut other = Brush { name: "Second brush".to_owned(), ..shape(tip, stock, notes) };
        if let Some(gap) = share(d, "Spcn") {
            other.spacing = gap.clamp(0.01, 10.0);
        }
        scatter(&mut other, d);
        let scale = other.size / b.size.max(0.1);
        b.second = Some(Box::new(Second { brush: other, meld: meld_of(d.text("BlnM").unwrap_or("Mltp")), scale }));
    }
    if o.is("useColorDynamics") {
        [b.jitter_hue, b.jitter_sat, b.jitter_val] = ["H", "Strt", "Brgh"].map(|n| share(o, n).unwrap_or(0.0).clamp(0.0, 1.0));
    }
    if o.is("usePaintDynamics") {
        change(&mut b, o.object("opVr"), Aim::Opacity, 0.0);
        change(&mut b, o.object("prVr"), Aim::Flow, 0.0);
    }
    if o.is("Nose") {
        b.roughness = 0.6;
    }
    (b.hold, b.rate) = (o.is("Rpt"), 30.0);
    if o.is("Wtdg") {
        b.wet_edge = 1.0;
    }
    if let Some(tool) = o.object("toolOptions") {
        let whole = |name: &str| tool.number(name).map(|v| (v / 100.0).clamp(0.0, 1.0));
        b.opacity = whole("Opct").unwrap_or(1.0);
        b.flow = whole("flow").unwrap_or(1.0);
        (b.blend, b.erase) = blend_of(tool.text("Md").unwrap_or_default());
        b.smoothing = whole("smoothingValue").or(whole("Smoo")).filter(|v| *v > 0.0).unwrap_or(b.smoothing);
        match &*tool.class {
            "MixB" => {
                b.engine = EngineKind::Mixer;
                b.wetness = whole("wetness").unwrap_or(0.5);
                b.pickup = whole("mix").unwrap_or(0.5);
            }
            "SmTl" => {
                b.engine = EngineKind::Smudge;
                b.strength = whole("Prs").unwrap_or(0.5);
                b.paint = if tool.is("SmdF") { 0.5 } else { 0.0 };
            }
            "ErTl" => b.erase = true,
            "DdTl" | "dodgeTool" | "BrTl" | "burnInTool" => {
                b.engine = EngineKind::Retouch;
                b.touch = if matches!(&*tool.class, "DdTl" | "dodgeTool") { Touch::Lighten } else { Touch::Darken };
                b.opacity = whole("Exps").unwrap_or(0.5);
            }
            "SrTl" | "saturationTool" => (b.engine, b.touch) = (EngineKind::Retouch, Touch::Dull),
            "BlTl" | "blurTool" | "ShTl" | "sharpenTool" => {
                b.engine = if matches!(&*tool.class, "BlTl" | "blurTool") { EngineKind::Blur } else { EngineKind::Sharpen };
                b.strength = whole("Prs").unwrap_or(0.5);
            }
            "ClTl" | "cloneStampTool" => b.engine = EngineKind::Clone,
            _ => {}
        }
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adobe::Value::{self, Bool, Choice, Number};
    use crate::adobe::made::{obj, object, text};
    use crate::brush::StrokePoint;

    fn words(out: &mut Vec<u8>, v: &[u32]) {
        v.iter().for_each(|v| out.extend(v.to_be_bytes()));
    }

    /// A block: what it is, how long, and what is in it.
    fn block(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend(b"8BIM");
        out.extend(kind);
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }

    fn sized(data: Vec<u8>) -> Vec<u8> {
        let mut out = (data.len() as u32).to_be_bytes().to_vec();
        out.extend(data);
        out.resize(out.len().next_multiple_of(4), 0);
        out
    }

    /// A file with one tip, one pattern and one brush that uses both.
    fn sample() -> Vec<u8> {
        let mut tip = b"\x03tip".to_vec();
        tip.extend([0; 264]);
        words(&mut tip, &[5, 5, 15, 25]);
        tip.extend([0, 8, 1]);
        // Each row: twenty times the same.
        (0..10).for_each(|_| tip.extend([0, 2]));
        (0..10).for_each(|_| tip.extend([(1i8 - 20) as u8, 200]));

        let mut pattern = Vec::new();
        words(&mut pattern, &[1, 1, 0]);
        text(&mut pattern, "Rows");
        pattern.extend(b"\x03pat");
        words(&mut pattern, &[3, 0, 0, 0, 2, 4, 1, 1, 23 + 8, 8, 0, 0, 2, 4]);
        pattern.extend([0, 8, 0, 0, 0, 0, 0, 255, 255, 255, 255]);

        let dynamics = |control: f64, jitter: f64, least: f64| {
            Value::Object(obj(
                "brVr",
                [("bVTy", Number(control)), ("fStp", Number(25.0)), ("jitter", Number(jitter)), ("Mnm", Number(least))],
            ))
        };
        let shape = |size: f64| {
            let name = Value::Text("tip".to_owned());
            Value::Object(obj(
                "sampledBrush",
                [("Dmtr", Number(size)), ("Rndn", Number(100.0)), ("Spcn", Number(30.0)), ("Intr", Bool(true)), ("sampledData", name)],
            ))
        };
        let dual = obj("dualBrush", [("useDualBrush", Bool(true)), ("Brsh", shape(20.0)), ("BlnM", Choice("Drkn".to_owned()))]);
        let brush = obj(
            "brushPreset",
            [
                ("Nm", Value::Text("$$$/Brushes/Wet=Wet one".to_owned())),
                ("Brsh", shape(40.0)),
                ("useTipDynamics", Bool(true)),
                ("szVr", dynamics(2.0, 50.0, 0.0)),
                ("minimumDiameter", Number(20.0)),
                ("angleDynamics", dynamics(6.0, 10.0, 0.0)),
                ("useScatter", Bool(true)),
                ("Cnt", Number(3.0)),
                ("scatterDynamics", dynamics(0.0, 150.0, 0.0)),
                ("useTexture", Bool(true)),
                ("Txtr", Value::Object(obj("Ptrn", [("Idnt", Value::Text("pat".to_owned()))]))),
                ("textureBlendMode", Choice("linearBurn".to_owned())),
                ("textureDepth", Number(70.0)),
                ("dualBrush", Value::Object(dual)),
                ("usePaintDynamics", Bool(true)),
                ("opVr", dynamics(2.0, 0.0, 10.0)),
            ],
        );
        let mut settings = 16u32.to_be_bytes().to_vec();
        object(&mut settings, &obj("null", [("Brsh", Value::List(vec![Value::Object(brush)]))]));
        let mut groups = 16u32.to_be_bytes().to_vec();
        let order = [obj("Grup", [("Nm", Value::Text("Inks".to_owned()))]), obj("preset", []), obj("groupEnd", [])];
        object(&mut groups, &obj("null", [("hierarchy", Value::List(order.map(Value::Object).to_vec()))]));

        let mut out = vec![0, 10, 0, 2];
        block(&mut out, b"samp", &sized(tip));
        block(&mut out, b"patt", &sized(pattern));
        block(&mut out, b"desc", &settings);
        block(&mut out, b"phry", &groups);
        out
    }

    #[test]
    fn a_brush_is_read_with_all_that_moves_it() {
        let sets = read(&sample(), "file").unwrap();
        assert_eq!((sets.len(), &*sets[0].name, &sets[0].notes[..]), (1, "Inks", &[][..]));
        let b = &sets[0].brushes[0];
        assert_eq!((&*b.name, b.size, b.spacing, b.count, b.scatter), ("Wet one", 40.0, 0.3, 3, 1.5));
        assert!((b.size_pressure - 0.8).abs() < 1e-6 && (b.jitter_size - 0.4).abs() < 1e-6);
        assert_eq!((b.rotation, b.scatter_way), (Rotation::Direction, ScatterWay::Across));
        assert_eq!((b.grain, b.grain_mode), (0.7, GrainMode::Meld(Meld::LinearBurn)));
        let paper = b.paper.as_ref().unwrap();
        assert_eq!((&*paper.name, paper.sample(0.0, 0.0, 1.0), paper.sample(0.0, 1.0, 1.0)), ("Rows", 0.0, 1.0));
        let second = b.second.as_ref().unwrap();
        assert_eq!((second.scale, second.meld), (0.5, Meld::Darken));
        let light = StrokePoint { pressure: 0.0, ..Default::default() };
        assert!((b.most_at(&light).unwrap() - 0.1).abs() < 1e-6);
        let tip = b.own_tip.as_ref().unwrap();
        assert_eq!(tip.extent, [1.0, 0.5]);
        assert!((tip.first().sample(0.0, 0.0, 0) - 200.0 / 255.0).abs() < 0.01);
    }

    #[test]
    fn the_oldest_files_are_read() {
        let mut out = vec![0, 1, 0, 2];
        // Worked out: size 30, half as high, turned 45°, soft.
        out.extend([0, 1]);
        words(&mut out, &[14, 0]);
        [25u16, 30, 50, 45, 20].iter().for_each(|v| out.extend(v.to_be_bytes()));
        let mut tip = vec![0, 0, 0, 0, 0, 40, 1];
        tip.extend([0; 8]);
        words(&mut tip, &[0, 0, 4, 4]);
        tip.extend([0, 8, 0]);
        tip.extend([255; 16]);
        out.extend([0, 2]);
        words(&mut out, &[tip.len() as u32]);
        out.extend(tip);
        let sets = read(&out, "Old").unwrap();
        let [a, b] = &sets[0].brushes[..] else { panic!() };
        assert_eq!((a.size, a.roundness, a.angle, a.hardness, a.spacing), (30.0, 0.5, -45.0, 0.2, 0.25));
        assert_eq!((&*b.name, b.size, b.spacing, b.tip), ("Old 2", 4.0, 0.4, Tip::Own));
    }

    #[test]
    fn broken_files_are_refused_and_never_crash() {
        let whole = sample();
        for n in (0..whole.len()).step_by(7) {
            let _ = read(&whole[..n], "x");
            let mut bad = whole.clone();
            bad[n] ^= 0xFF;
            let _ = read(&bad, "x");
        }
        assert!(read(b"\0\x03nothing", "x").is_err());
    }
}
