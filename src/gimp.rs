//! GIMP's brushes, pipes of brushes and patterns, which Krita uses too.

use crate::brush::OwnTip;
use crate::brush::own::{Cover, MOST_FRAMES, Pick, Picture};

/// A picture with a name, and the number that is between a brush's dabs.
pub struct Brush {
    pub name: String,
    pub picture: Picture,
    /// Grey: how much paint there is, as dark as it is firm.
    pub grey: bool,
    /// As a fraction of its size.
    pub spacing: f32,
}

fn number(bytes: &[u8], i: usize) -> Option<usize> {
    bytes.get(i * 4..i * 4 + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

fn name_of(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim_end_matches('\0').trim().to_owned()
}

const SHORT: &str = "the file ends too soon";
const OTHER: &str = "it is not a brush of GIMP's that can be read";

/// One brush, and how many bytes it took.
pub fn read_gbr(bytes: &[u8]) -> Result<(Brush, usize), String> {
    let at = |i| number(bytes, i).ok_or(SHORT);
    let (head, version, w, h, depth) = (at(0)?, at(1)?, at(2)?, at(3)?, at(4)?);
    let named = if version == 1 { 20 } else { 28 };
    let sides = 1..=16384;
    if !(1..=3).contains(&version) || head < named || !sides.contains(&w) || !sides.contains(&h) || !matches!(depth, 1 | 4) {
        return Err(OTHER.to_owned());
    }
    if version > 1 && bytes.get(20..24) != Some(b"GIMP") {
        return Err(OTHER.to_owned());
    }
    let name = name_of(bytes.get(named..head).ok_or(SHORT)?);
    let end = head.checked_add(w * h * depth).ok_or(SHORT)?;
    let data = bytes.get(head..end).ok_or(SHORT)?;
    let px = data.chunks_exact(depth).map(|p| match *p {
        [v] => [255 - v, 255 - v, 255 - v, 255],
        [r, g, b, a] => [r, g, b, a],
        _ => [0; 4],
    });
    let spacing = if version > 1 { at(6)? as f32 / 100.0 } else { 0.2 };
    Ok((Brush { name, picture: Picture { w, h, px: px.collect() }, grey: depth == 1, spacing: spacing.clamp(0.01, 10.0) }, end))
}

/// A pipe: several brushes that take turns, and how they do.
pub struct Pipe {
    pub name: String,
    pub brushes: Vec<Brush>,
    pub ranks: Vec<(usize, Pick)>,
}

pub fn read_gih(bytes: &[u8]) -> Result<Pipe, String> {
    let mut lines = bytes.splitn(3, |b| *b == b'\n');
    let (Some(name), Some(how), Some(mut rest)) = (lines.next(), lines.next(), lines.next()) else { return Err(SHORT.to_owned()) };
    let how = String::from_utf8_lossy(how);
    let mut words = how.split_whitespace();
    let count: usize = words.next().and_then(|n| n.parse().ok()).ok_or(OTHER)?;
    let say: std::collections::HashMap<&str, &str> = words.filter_map(|w| w.split_once(':')).collect();
    let whole = |key: &str| say.get(key).and_then(|v| v.parse::<usize>().ok());
    let ranks = (0..whole("dim").unwrap_or(1).min(4)).map(|i| {
        let count = whole(&format!("rank{i}")).unwrap_or(count).clamp(1, MOST_FRAMES);
        let pick = match say.get(&*format!("selection{i}")).copied().unwrap_or("incremental") {
            "random" => Pick::Chance,
            "angular" => Pick::Direction,
            "velocity" => Pick::Speed,
            "pressure" => Pick::Pressure,
            "xtilt" | "ytilt" => Pick::Tilt,
            "constant" => Pick::First,
            _ => Pick::InOrder,
        };
        (count, pick)
    });
    let ranks = ranks.collect();
    let mut brushes = Vec::new();
    for _ in 0..count.min(MOST_FRAMES) {
        // One that is cut short still has the brushes before that.
        let Ok((brush, took)) = read_gbr(rest) else { break };
        brushes.push(brush);
        rest = &rest[took..];
    }
    if brushes.is_empty() {
        return Err(OTHER.to_owned());
    }
    Ok(Pipe { name: name_of(name), brushes, ranks })
}

/// A tip from either kind of file, its size, and the spacing of its dabs.
pub fn read_tip(bytes: &[u8], fallback: &str) -> Result<(OwnTip, f32, f32), String> {
    let pipe = match read_gbr(bytes) {
        Ok((brush, _)) => Pipe { name: brush.name.clone(), brushes: vec![brush], ranks: Vec::new() },
        Err(e) => read_gih(bytes).map_err(|_| e)?,
    };
    let name = if pipe.name.is_empty() { fallback } else { &pipe.name };
    let cover = if pipe.brushes[0].grey { Cover::Dark } else { Cover::Solid };
    let first = &pipe.brushes[0].picture;
    let (size, spacing) = (first.w.max(first.h) as f32, pipe.brushes[0].spacing);
    let pictures: Vec<Picture> = pipe.brushes.into_iter().map(|b| b.picture).collect();
    Ok((OwnTip::from_frames(name, &pictures, cover, pipe.ranks)?, size, spacing))
}

/// A pattern: its name and its picture.
pub fn read_pat(bytes: &[u8]) -> Result<(String, Picture), String> {
    let at = |i| number(bytes, i).ok_or(SHORT);
    let (head, w, h, depth) = (at(0)?, at(2)?, at(3)?, at(4)?);
    let sides = 1..=16384;
    if bytes.get(20..24) != Some(b"GPAT") || head < 24 || !sides.contains(&w) || !sides.contains(&h) || !(1..=4).contains(&depth) {
        return Err("it is not a pattern of GIMP's that can be read".to_owned());
    }
    let name = name_of(bytes.get(24..head).ok_or(SHORT)?);
    let data = bytes.get(head..head + w * h * depth).ok_or(SHORT)?;
    let px = data.chunks_exact(depth).map(|p| match *p {
        [v] => [v, v, v, 255],
        [v, a] => [v, v, v, a],
        [r, g, b] => [r, g, b, 255],
        [r, g, b, a] => [r, g, b, a],
        _ => [0; 4],
    });
    Ok((name, Picture { w, h, px: px.collect() }))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::brush::StrokePoint;

    /// A brush of one value all over.
    pub(crate) fn gbr(w: u32, h: u32, v: u8) -> Vec<u8> {
        let mut out = Vec::new();
        [28 + 5, 2, w, h, 1].iter().for_each(|n: &u32| out.extend(n.to_be_bytes()));
        out.extend(b"GIMP");
        out.extend(25u32.to_be_bytes());
        out.extend(b"Test\0");
        out.extend(vec![v; (w * h) as usize]);
        out
    }

    #[test]
    fn a_brush_is_read_and_keeps_its_shape() {
        let (b, took) = read_gbr(&gbr(20, 10, 200)).unwrap();
        assert_eq!((&*b.name, b.spacing, took, b.picture.px[0][0]), ("Test", 0.25, 28 + 5 + 200, 55));
        let (tip, size, _) = read_tip(&gbr(20, 10, 200), "x").unwrap();
        assert_eq!((size, tip.extent), (20.0, [1.0, 0.5]));
        let (mask, _) = tip.at(&StrokePoint::default(), 0);
        assert!((mask.sample(0.0, 0.0, 0) - 200.0 / 255.0).abs() < 0.01 && mask.sample(0.0, 0.8, 0) == 0.0);
        for n in [0, 10, 30, 100] {
            assert!(read_tip(&gbr(20, 10, 200)[..n], "x").is_err());
        }
    }

    #[test]
    fn a_pipe_says_how_its_brushes_take_turns() {
        let mut pipe = b"Six ways\n6 ncells:6 dim:2 rank0:2 rank1:3 selection0:pressure selection1:random\n".to_vec();
        (0..6).for_each(|i| pipe.extend(gbr(4, 4, 255 - i * 40)));
        let p = read_gih(&pipe).unwrap();
        assert_eq!((&*p.name, p.brushes.len()), ("Six ways", 6));
        assert_eq!(p.ranks, [(2, Pick::Pressure), (3, Pick::Chance)]);
        assert_eq!(read_tip(&pipe, "x").unwrap().0.frames(), 6);
        assert!(read_gih(b"just a line\n").is_err());
    }

    #[test]
    fn a_pattern_is_read() {
        let mut pat = Vec::new();
        [24u32 + 2, 1, 2, 1, 3].iter().for_each(|n| pat.extend(n.to_be_bytes()));
        pat.extend(b"GPATp\0\x01\x02\x03\x04\x05\x06");
        let (name, p) = read_pat(&pat).unwrap();
        assert_eq!((&*name, p.w, p.h, p.px[1]), ("p", 2, 1, [4, 5, 6, 255]));
        assert!(read_pat(&pat[..28]).is_err());
    }
}
