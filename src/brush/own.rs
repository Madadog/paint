//! Tips and paper made from pictures. They are kept as the small picture
//! files they came from or were made into, and looked at closely only once
//! something is painted with them: a set of brushes may bring hundreds.

use super::links::lot;
use super::path::StrokePoint;
use super::tips::TipMask;
use crate::document::Document;
use crate::tiles::{IRect, px_to_rgba8};
use serde::{Deserialize, Serialize};
use std::f32::consts::TAU;
use std::sync::OnceLock;

/// The largest side of a tip made from a picture.
pub const LARGEST: usize = 512;
/// The most pictures one tip can go through.
pub const MOST_FRAMES: usize = 400;

/// A picture to make something of: rows of straight RGBA.
pub struct Picture {
    pub w: usize,
    pub h: usize,
    pub px: Vec<[u8; 4]>,
}

/// What of a picture is paint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cover {
    /// What is solid; its colours are kept.
    Solid,
    /// What is dark, as far as it is solid.
    Dark,
}

/// Brightness as the eye has it, 0 to 1.
fn grey(p: [u8; 4]) -> f32 {
    (0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32) / 255.0
}

impl Picture {
    pub fn read(bytes: &[u8]) -> Result<Picture, String> {
        let p = image::load_from_memory(bytes).map_err(|e| e.to_string())?.into_rgba8();
        let (w, h) = (p.width() as usize, p.height() as usize);
        Ok(Picture { w, h, px: p.pixels().map(|p| p.0).collect() })
    }

    /// What of an image is in its selection.
    pub fn part_of(d: &Document, area: IRect) -> Picture {
        let flat = crate::composite::flatten_to_layer(d.source());
        let pixel = |x: i32, y: i32| {
            let mut p = px_to_rgba8(flat.get(x, y));
            p[3] = d.selection().map_or(p[3], |s| (p[3] as u32 * s.get(x, y) as u32 / 255) as u8);
            p
        };
        let px = (area.y0..area.y1).flat_map(|y| (area.x0..area.x1).map(move |x| (x, y))).map(|(x, y)| pixel(x, y)).collect();
        Picture { w: area.width() as usize, h: area.height() as usize, px }
    }

    pub fn of(d: &Document) -> Picture {
        Picture::part_of(d, d.bounds())
    }

    pub fn has_clear_parts(&self) -> bool {
        self.px.iter().any(|p| p[3] < 250)
    }

    pub fn is_grey(&self) -> bool {
        self.px.iter().all(|p| p[3] == 0 || p[0].abs_diff(p[1]) < 3 && p[1].abs_diff(p[2]) < 3)
    }

    /// The part where there is something, at least one pixel of it.
    fn content(&self, cover: Cover) -> [usize; 4] {
        let there = |x: usize, y: usize| self.cover(x, y, cover) > 0.04;
        let columns: Vec<usize> = (0..self.w).filter(|x| (0..self.h).any(|y| there(*x, y))).collect();
        let rows: Vec<usize> = (0..self.h).filter(|y| (0..self.w).any(|x| there(x, *y))).collect();
        match (columns.first(), columns.last(), rows.first(), rows.last()) {
            (Some(x0), Some(x1), Some(y0), Some(y1)) => [*x0, *y0, x1 + 1, y1 + 1],
            _ => [0, 0, self.w, self.h],
        }
    }

    fn cover(&self, x: usize, y: usize, cover: Cover) -> f32 {
        let p = self.px[y * self.w + x];
        let solid = p[3] as f32 / 255.0;
        if cover == Cover::Dark { (1.0 - grey(p)) * solid } else { solid }
    }

    /// The paper comes to nothing and the darkest to all there is.
    fn stretch(&mut self) -> Result<(), String> {
        let (low, high) = self.px.iter().fold((255u8, 0u8), |(a, b), p| {
            let g = (grey(*p) * 255.0) as u8;
            (a.min(g), b.max(g))
        });
        if high - low < 5 {
            return Err("it is the same all over, and makes no tip".to_owned());
        }
        for p in &mut self.px {
            let g = (grey(*p) * 255.0 - low as f32) / (high - low) as f32;
            *p = [(g.clamp(0.0, 1.0) * 255.0) as u8; 4];
            p[3] = 255;
        }
        Ok(())
    }
}

/// The colours of a tip that stamps its own, at every size.
pub struct Tint {
    levels: Vec<Vec<[u8; 4]>>,
    side: usize,
}

impl Tint {
    /// Premultiplied, at the same places as [`TipMask::sample`].
    pub fn sample(&self, u: f32, v: f32, level: usize) -> [f32; 4] {
        if u.abs() >= 1.0 || v.abs() >= 1.0 {
            return [0.0; 4];
        }
        let level = level.min(self.levels.len() - 1);
        let n = (self.side >> level) as i32;
        let data = &self.levels[level];
        let (fx, fy) = ((u + 1.0) * 0.5 * n as f32 - 0.5, (v + 1.0) * 0.5 * n as f32 - 0.5);
        let (x0, y0) = (fx.floor(), fy.floor());
        let (tx, ty) = (fx - x0, fy - y0);
        let mut out = [0.0; 4];
        for (dx, dy, k) in [(0, 0, (1.0 - tx) * (1.0 - ty)), (1, 0, tx * (1.0 - ty)), (0, 1, (1.0 - tx) * ty), (1, 1, tx * ty)] {
            let (x, y) = (x0 as i32 + dx, y0 as i32 + dy);
            if x >= 0 && y >= 0 && x < n && y < n {
                let p = data[(y * n + x) as usize];
                (0..4).for_each(|c| out[c] += p[c] as f32 * k / 255.0);
            }
        }
        out
    }
}

struct Ready {
    mask: TipMask,
    tint: Option<Tint>,
}

/// One picture of a tip: a square PNG, grey for how much paint there is
/// where, or in colour.
struct Frame {
    png: Vec<u8>,
    ready: OnceLock<Ready>,
}

impl Frame {
    /// Check that it can be a tip, but leave the looking for later.
    fn kept(png: Vec<u8>) -> Result<Frame, String> {
        let size = image::ImageReader::with_format(std::io::Cursor::new(&png), image::ImageFormat::Png).into_dimensions();
        let (w, h) = size.map_err(|e| e.to_string())?;
        if w != h || !w.is_power_of_two() || !(4..=LARGEST as u32).contains(&w) {
            return Err("a brush tip is not of a size that can be".to_owned());
        }
        Ok(Frame { png, ready: OnceLock::new() })
    }

    fn ready(&self) -> &Ready {
        self.ready.get_or_init(|| {
            let blank = || Ready { mask: TipMask::from_pixels(4, vec![0.0; 16]), tint: None };
            let Ok(picture) = image::load_from_memory_with_format(&self.png, image::ImageFormat::Png) else { return blank() };
            let side = picture.width() as usize;
            if !picture.color().has_color() {
                let cover = picture.into_luma8().into_raw();
                return Ready { mask: TipMask::from_pixels(side, cover.iter().map(|v| *v as f32 / 255.0).collect()), tint: None };
            }
            let px: Vec<[u8; 4]> = picture
                .into_rgba8()
                .pixels()
                .map(|p| {
                    let solid = |v: u8| (v as u32 * p[3] as u32).div_ceil(255) as u8;
                    [solid(p[0]), solid(p[1]), solid(p[2]), p[3]]
                })
                .collect();
            let mask = TipMask::from_pixels(side, px.iter().map(|p| p[3] as f32 / 255.0).collect());
            let mut levels = vec![px];
            let mut n = side;
            while n > 4 {
                let last = &levels[levels.len() - 1];
                let at = |x: usize, y: usize, c: usize| last[y * n + x][c] as u32;
                let next = (0..(n / 2) * (n / 2)).map(|i| {
                    let (x, y) = (i % (n / 2) * 2, i / (n / 2) * 2);
                    std::array::from_fn(|c| ((at(x, y, c) + at(x + 1, y, c) + at(x, y + 1, c) + at(x + 1, y + 1, c) + 2) / 4) as u8)
                });
                levels.push(next.collect());
                n /= 2;
            }
            Ready { mask, tint: Some(Tint { levels, side }) }
        })
    }

    /// Part of a picture, in the middle of a square that holds it.
    fn of(p: &Picture, cover: Cover, [x0, y0, x1, y1]: [usize; 4]) -> Result<Frame, String> {
        let long = (x1 - x0).max(y1 - y0).max(1);
        let side = long.next_power_of_two().clamp(32, LARGEST);
        let scale = long as f32 / side as f32;
        let (left, top) = ((x0 + x1) as f32 / 2.0 - long as f32 / 2.0, (y0 + y1) as f32 / 2.0 - long as f32 / 2.0);
        // Premultiplied, so that what is clear does not colour its neighbours.
        let get = |x: i32, y: i32| -> [f32; 4] {
            if x < x0 as i32 || y < y0 as i32 || x >= x1 as i32 || y >= y1 as i32 {
                return [0.0; 4];
            }
            let (x, y) = (x as usize, y as usize);
            let (c, a) = (p.px[y * p.w + x], p.cover(x, y, cover));
            [c[0] as f32 * a, c[1] as f32 * a, c[2] as f32 * a, a]
        };
        // Looked at in several places each where it is made smaller.
        let n = (scale.ceil() as i32).clamp(1, 16);
        let mut out = Vec::with_capacity(side * side * 4);
        for i in 0..side * side {
            let mut sum = [0.0f32; 4];
            for (sx, sy) in (0..n).flat_map(|sy| (0..n).map(move |sx| (sx, sy))) {
                let place = |p: usize, s: i32, from: f32| from + (p as f32 + (s as f32 + 0.5) / n as f32) * scale - 0.5;
                let (x, y) = (place(i % side, sx, left), place(i / side, sy, top));
                let (fx, fy) = (x.floor(), y.floor());
                let (tx, ty, px, py) = (x - fx, y - fy, fx as i32, fy as i32);
                let corners = [(0, 0, (1.0 - tx) * (1.0 - ty)), (1, 0, tx * (1.0 - ty)), (0, 1, (1.0 - tx) * ty), (1, 1, tx * ty)];
                for (dx, dy, k) in corners.into_iter().filter(|c| c.2 > 0.0) {
                    let c = get(px + dx, py + dy);
                    (0..4).for_each(|i| sum[i] += c[i] * k);
                }
            }
            let solid = sum[3] / (n * n) as f32;
            let byte = |v: f32| (v + 0.5).clamp(0.0, 255.0) as u8;
            if cover == Cover::Solid {
                out.extend((0..3).map(|c| byte(sum[c] / sum[3].max(1e-6))));
            }
            out.push(byte(solid * 255.0));
        }
        let kind = if cover == Cover::Solid { image::ExtendedColorType::Rgba8 } else { image::ExtendedColorType::L8 };
        Ok(Frame { png: png(&out, side, side, kind)?, ready: OnceLock::new() })
    }
}

fn png(data: &[u8], w: usize, h: usize, kind: image::ExtendedColorType) -> Result<Vec<u8>, String> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::write_buffer_with_format(&mut out, data, w as u32, h as u32, kind, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

/// How a tip of several pictures goes through them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pick {
    /// Always the first.
    First,
    InOrder,
    Chance,
    /// A round of them, by the way the stroke goes.
    Direction,
    Pressure,
    Speed,
    Tilt,
}

/// A tip made from one picture or several: how much paint each place of it
/// lays down, and in what colours if it has its own.
pub struct OwnTip {
    pub name: String,
    frames: Vec<Frame>,
    /// How many ways there are to choose among the pictures, each by
    /// something else, and how many choices each has.
    ranks: Vec<(usize, Pick)>,
    /// How much of its square it reaches across, each way.
    pub extent: [f32; 2],
}

impl PartialEq for OwnTip {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.ranks == other.ranks && self.frames.iter().map(|f| &f.png).eq(other.frames.iter().map(|f| &f.png))
    }
}

/// So that two that are the same one need not be looked through.
impl Eq for OwnTip {}

impl std::fmt::Debug for OwnTip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "OwnTip({:?}, {})", self.name, self.frames.len())
    }
}

fn reach(size: [usize; 2]) -> [f32; 2] {
    size.map(|v| (v as f32 / size[0].max(size[1]).max(1) as f32).max(0.02))
}

fn all() -> [f32; 2] {
    [1.0; 2]
}

impl OwnTip {
    /// From a picture that was not made to be one: if any of it is clear,
    /// what is solid is the tip; if not, what is dark is, on light paper.
    /// Also, how large the tip was in the picture.
    pub fn from_picture(name: &str, mut picture: Picture) -> Result<(OwnTip, f32), String> {
        if picture.w * picture.h == 0 {
            return Err("it has no size".to_owned());
        }
        let cover = if picture.has_clear_parts() { Cover::Solid } else { Cover::Dark };
        if cover == Cover::Dark {
            picture.stretch()?;
        }
        let part = picture.content(cover);
        let size = (part[2] - part[0]).max(part[3] - part[1]);
        let frame = Frame::of(&picture, cover, part)?;
        Ok((
            OwnTip { name: name.to_owned(), frames: vec![frame], ranks: Vec::new(), extent: reach([part[2] - part[0], part[3] - part[1]]) },
            size as f32,
        ))
    }

    /// From pictures that were made to be a tip, with the room they have
    /// around them.
    pub fn from_frames(name: &str, pictures: &[Picture], cover: Cover, ranks: Vec<(usize, Pick)>) -> Result<OwnTip, String> {
        let some = pictures.iter().filter(|p| p.w * p.h > 0).take(MOST_FRAMES);
        let frames = some.map(|p| Frame::of(p, cover, [0, 0, p.w, p.h])).collect::<Result<Vec<_>, _>>()?;
        if frames.is_empty() {
            return Err("there is no picture in it".to_owned());
        }
        let extent = reach([pictures[0].w, pictures[0].h]);
        Ok(OwnTip { name: name.to_owned(), frames, ranks: ranks.into_iter().filter(|r| r.0 > 1).collect(), extent })
    }

    /// A grey tip, worked out from how far each place is from the middle.
    pub fn worked_out(name: &str, side: usize, f: impl Fn(f32, f32) -> f32) -> Result<OwnTip, String> {
        let at = |i: usize| (i as f32 + 0.5) / side as f32 * 2.0 - 1.0;
        let cover: Vec<u8> = (0..side * side).map(|i| (f(at(i % side), at(i / side)).clamp(0.0, 1.0) * 255.0 + 0.5) as u8).collect();
        let png = png(&cover, side, side, image::ExtendedColorType::L8)?;
        Ok(OwnTip { name: name.to_owned(), frames: vec![Frame::kept(png)?], ranks: Vec::new(), extent: [1.0; 2] })
    }

    /// The same with its pictures turned left to right or top to bottom.
    pub fn turned_over(&self, across: bool, down: bool) -> OwnTip {
        let turn = |f: &Frame| {
            let turned = image::load_from_memory_with_format(&f.png, image::ImageFormat::Png).ok().and_then(|p| {
                let p = if across { p.fliph() } else { p };
                let p = if down { p.flipv() } else { p };
                png(p.as_bytes(), p.width() as usize, p.height() as usize, p.color().into()).ok()
            });
            Frame { png: turned.unwrap_or_else(|| f.png.clone()), ready: OnceLock::new() }
        };
        OwnTip { name: self.name.clone(), frames: self.frames.iter().map(turn).collect(), ranks: self.ranks.clone(), extent: self.extent }
    }

    #[cfg(test)]
    pub fn frames(&self) -> usize {
        self.frames.len()
    }

    /// Whether it has colours of its own.
    pub fn is_coloured(&self) -> bool {
        // Byte 25 of a PNG says what its pixels are.
        self.frames[0].png.get(25).is_some_and(|kind| kind & 2 != 0)
    }

    /// The picture for the dab at `p`, the `n`th of its stroke.
    pub fn at(&self, p: &StrokePoint, n: usize) -> (&TipMask, Option<&Tint>) {
        let (mut index, mut turns) = (0, n);
        for (salt, (count, pick)) in self.ranks.iter().rev().enumerate() {
            let part = |v: f32| ((v * *count as f32) as usize).min(count - 1);
            let chosen = match pick {
                Pick::First => 0,
                Pick::InOrder => {
                    let now = turns % count;
                    turns /= count;
                    now
                }
                Pick::Chance => part(lot(p.dist.to_bits() ^ p.seed, 211 + salt as u32)),
                Pick::Direction => ((p.dir / TAU).rem_euclid(1.0) * *count as f32).round() as usize % count,
                Pick::Pressure => part(p.pressure),
                Pick::Speed => part(p.speed),
                Pick::Tilt => part(p.tilt.length()),
            };
            index += chosen * self.ranks[self.ranks.len() - salt..].iter().map(|r| r.0).product::<usize>();
        }
        let ready = self.frames[index % self.frames.len()].ready();
        (&ready.mask, ready.tint.as_ref())
    }

    /// The first picture, for showing what the tip is.
    #[cfg(test)]
    pub fn first(&self) -> &TipMask {
        &self.frames[0].ready().mask
    }
}

/// How files hold one: small pictures, as letters.
#[derive(Serialize, Deserialize)]
struct KeptTip {
    name: String,
    png: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    more: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ranks: Vec<(usize, Pick)>,
    #[serde(default = "all")]
    extent: [f32; 2],
}

impl Serialize for OwnTip {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut pictures = self.frames.iter().map(|f| crate::base64::encode(&f.png));
        KeptTip {
            name: self.name.clone(),
            png: pictures.next().unwrap_or_default(),
            more: pictures.collect(),
            ranks: self.ranks.clone(),
            extent: self.extent,
        }
        .serialize(s)
    }
}

impl<'de> Deserialize<'de> for OwnTip {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let kept = KeptTip::deserialize(d)?;
        if kept.more.len() >= MOST_FRAMES || kept.ranks.iter().any(|r| r.0 == 0 || r.0 > MOST_FRAMES) {
            return Err(D::Error::custom("a brush tip has too many pictures"));
        }
        let frames = std::iter::once(&kept.png).chain(&kept.more).map(|text| {
            let png = crate::base64::decode(text).ok_or_else(|| D::Error::custom("a brush tip is damaged"))?;
            Frame::kept(png).map_err(D::Error::custom)
        });
        Ok(OwnTip {
            name: kept.name,
            frames: frames.collect::<Result<_, _>>()?,
            ranks: kept.ranks,
            extent: kept.extent.map(|v| v.clamp(0.02, 1.0)),
        })
    }
}

// --------------------------------------------------------------- paper

/// A picture that repeats across the canvas as the paper a brush paints
/// on: how high it stands at each place.
pub struct Paper {
    pub name: String,
    png: Vec<u8>,
    ready: OnceLock<(usize, usize, Vec<u8>)>,
}

impl PartialEq for Paper {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.png == other.png
    }
}

impl Eq for Paper {}

impl std::fmt::Debug for Paper {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Paper({:?})", self.name)
    }
}

/// The largest side of a paper.
const LARGEST_PAPER: usize = 4096;

impl Paper {
    /// Bright stands high. `look` may change how bright each place is.
    pub fn from_picture(name: &str, p: &Picture, look: impl Fn(f32) -> f32) -> Result<Paper, String> {
        if p.w * p.h == 0 || p.w.max(p.h) > LARGEST_PAPER {
            return Err("it is not of a size that can be".to_owned());
        }
        let on_white = |p: &[u8; 4]| 1.0 - (1.0 - grey(*p)) * p[3] as f32 / 255.0;
        let data: Vec<u8> = p.px.iter().map(|p| (look(on_white(p)).clamp(0.0, 1.0) * 255.0 + 0.5) as u8).collect();
        Ok(Paper { name: name.to_owned(), png: png(&data, p.w, p.h, image::ExtendedColorType::L8)?, ready: OnceLock::new() })
    }

    /// How high it stands, 0 to 1, at a place of the document. Above 1,
    /// `scale` makes it larger.
    pub fn sample(&self, x: f32, y: f32, scale: f32) -> f32 {
        let (w, h, data) = self.ready.get_or_init(|| {
            let read = image::load_from_memory_with_format(&self.png, image::ImageFormat::Png).map(|p| p.into_luma8());
            read.map_or((1, 1, vec![255]), |p| (p.width() as usize, p.height() as usize, p.into_raw()))
        });
        let one = |x: f32, y: f32| {
            let (fx, fy) = ((x / scale - 0.5).rem_euclid(*w as f32), (y / scale - 0.5).rem_euclid(*h as f32));
            let (x0, y0) = (fx as usize % w, fy as usize % h);
            let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
            let at = |x: usize, y: usize| data[y % h * w + x % w] as f32;
            let row = |y: usize| at(x0, y) + (at(x0 + 1, y) - at(x0, y)) * tx;
            (row(y0) + (row(y0 + 1) - row(y0)) * ty) / 255.0
        };
        // Made smaller, several places of it come to one pixel.
        let n = ((1.0 / scale).ceil() as i32).clamp(1, 4);
        if n == 1 {
            return one(x + 0.5, y + 0.5);
        }
        let sub = |i: i32| (i as f32 + 0.5) / n as f32;
        (0..n * n).map(|i| one(x + sub(i % n), y + sub(i / n))).sum::<f32>() / (n * n) as f32
    }
}

#[derive(Serialize, Deserialize)]
struct KeptPaper {
    name: String,
    png: String,
}

impl Serialize for Paper {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        KeptPaper { name: self.name.clone(), png: crate::base64::encode(&self.png) }.serialize(s)
    }
}

impl<'de> Deserialize<'de> for Paper {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let kept = KeptPaper::deserialize(d)?;
        let png = crate::base64::decode(&kept.png).ok_or_else(|| D::Error::custom("a brush's paper is damaged"))?;
        let size = image::ImageReader::with_format(std::io::Cursor::new(&png), image::ImageFormat::Png).into_dimensions();
        let (w, h) = size.map_err(D::Error::custom)?;
        if w.max(h) as usize > LARGEST_PAPER {
            return Err(D::Error::custom("a brush's paper is too large"));
        }
        Ok(Paper { name: kept.name, png, ready: OnceLock::new() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush::{Brush, Tip};

    /// A dark bar, 40 × 10, on paper that is not quite white.
    fn bar(clear: bool) -> Picture {
        let px = (0..100 * 80).map(|i| (i % 100, i / 100)).map(|(x, y)| {
            let inside = (30..70).contains(&x) && (20..30).contains(&y);
            if clear { [200, 30, 30, if inside { 255 } else { 0 }] } else { [if inside { 25 } else { 242 }; 4].map(|v| v.max(1)) }
        });
        let mut p = Picture { w: 100, h: 80, px: px.collect() };
        if !clear {
            p.px.iter_mut().for_each(|p| p[3] = 255);
        }
        p
    }

    #[test]
    fn a_tip_is_what_is_dark_or_what_is_solid() {
        let p = StrokePoint::default();
        for clear in [false, true] {
            let (tip, size) = OwnTip::from_picture("bar", bar(clear)).unwrap();
            assert_eq!((size, tip.is_coloured()), (40.0, clear));
            let (mask, tint) = tip.at(&p, 0);
            let at = |u: f32, v: f32| mask.sample(u, v, 0);
            assert!(at(0.0, 0.0) > 0.99 && at(0.9, 0.0) > 0.99 && at(0.0, 0.5) < 0.01);
            if let Some(t) = tint {
                let c = t.sample(0.0, 0.0, 1);
                assert!((c[0] - 200.0 / 255.0).abs() < 0.02 && c[3] > 0.95, "{c:?}");
            }
        }
        let blank = Picture { w: 10, h: 8, px: vec![[255; 4]; 80] };
        assert!(OwnTip::from_picture("blank", blank).is_err());
    }

    fn level(v: u8) -> Picture {
        Picture { w: 4, h: 4, px: vec![[v, v, v, 255]; 16] }
    }

    #[test]
    fn several_pictures_take_turns() {
        let pictures: Vec<Picture> = (0..6).map(|i| level(255 - i * 40)).collect();
        let tip = OwnTip::from_frames("six", &pictures, Cover::Dark, vec![(2, Pick::Pressure), (3, Pick::InOrder)]).unwrap();
        let seen = |pressure: f32, n: usize| {
            let p = StrokePoint { pressure, ..Default::default() };
            (tip.at(&p, n).0.sample(0.0, 0.0, 0) * 255.0 / 40.0).round() as i32
        };
        assert_eq!([0, 1, 2, 3].map(|n| seen(0.2, n)), [0, 1, 2, 0]);
        assert_eq!([0, 1, 2, 3].map(|n| seen(0.9, n)), [3, 4, 5, 3]);
    }

    #[test]
    fn tips_and_paper_are_kept_with_their_brush() {
        let (tip, _) = OwnTip::from_picture("bar", bar(true)).unwrap();
        let paper = Paper::from_picture("steps", &Picture { w: 2, h: 1, px: vec![[0, 0, 0, 255], [255; 4]] }, |v| v).unwrap();
        assert!(paper.sample(0.0, 0.0, 1.0) < 0.01 && paper.sample(7.0, 3.0, 1.0) > 0.99);
        assert!((paper.sample(0.0, 0.0, 0.5) - 0.5).abs() < 0.01);
        let brush = Brush { tip: Tip::Own, own_tip: Some(tip.into()), paper: Some(paper.into()), ..Default::default() };
        let text = serde_json::to_string(&brush).unwrap();
        assert!(serde_json::from_str::<Brush>(&text).unwrap() == brush);
        // Brushes without them say nothing of them.
        let plain = serde_json::to_string(&Brush::default()).unwrap();
        assert!(!plain.contains("own_tip") && !plain.contains("paper"));
    }

    #[test]
    fn a_tip_kept_by_an_earlier_version_is_read() {
        let png = crate::base64::encode(&png(&[128; 16], 4, 4, image::ExtendedColorType::L8).unwrap());
        let text = format!("{{\"name\":\"old\",\"png\":\"{png}\"}}");
        let tip: OwnTip = serde_json::from_str(&text).unwrap();
        assert!(tip.frames() == 1 && (tip.first().sample(0.0, 0.0, 0) - 0.5).abs() < 0.01);
        assert!(serde_json::from_str::<OwnTip>("{\"name\":\"bad\",\"png\":\"AAAA\"}").is_err());
    }
}
