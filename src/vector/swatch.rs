//! Pictures that repeat, for shapes to be filled with.

use super::paint::numbers;
use super::{Affine, paint};
use crate::brush::own::Picture;
use crate::color::{PF_ZERO, Pf, Rgba};
use crate::colorspace::ColorSpace;
use eframe::egui::{Vec2, vec2};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

/// The side of [`Swatch::small`].
pub const SMALL: usize = 8;

/// The largest side of a picture that repeats.
pub const LARGEST: usize = 2048;

/// The picture in an image's colours, premultiplied, at its full size and
/// at halves of it: what is shown small is looked at small.
pub struct Levels(Vec<(i32, i32, Vec<Pf>)>);

/// A picture that is laid side by side with itself without end.
pub struct Swatch {
    pub w: usize,
    pub h: usize,
    /// As a file holds it: straight sRGB.
    png: Vec<u8>,
    mean: Rgba,
    /// All of it in a small square, row by row.
    pub small: Vec<[u8; 4]>,
    /// As it was last painted with.
    ready: Mutex<Option<(ColorSpace, Arc<Levels>)>>,
}

impl PartialEq for Swatch {
    fn eq(&self, other: &Self) -> bool {
        self.png == other.png
    }
}

impl Eq for Swatch {}

impl std::fmt::Debug for Swatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Swatch({} × {})", self.w, self.h)
    }
}

impl Swatch {
    /// Of a picture, made smaller if it is very large.
    pub fn of(picture: &Picture) -> Result<Swatch, String> {
        let (w, h) = (picture.w, picture.h);
        if w * h == 0 || picture.px.iter().all(|p| p[3] == 0) {
            return Err("there is nothing in it".to_owned());
        }
        let bytes: Vec<u8> = picture.px.iter().flatten().copied().collect();
        let mut image = image::RgbaImage::from_raw(w as u32, h as u32, bytes).ok_or("it is not of the size it says")?;
        let long = w.max(h);
        if long > LARGEST {
            let fit = |side: usize| ((side * LARGEST / long).max(1)) as u32;
            image = image::imageops::resize(&image, fit(w), fit(h), image::imageops::FilterType::Triangle);
        }
        let mut png = std::io::Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).map_err(|e| e.to_string())?;
        Ok(Swatch::with(&image, png.into_inner()))
    }

    fn with(image: &image::RgbaImage, png: Vec<u8>) -> Swatch {
        let mut sum = [0.0_f64; 4];
        for p in image.pixels() {
            let a = p[3] as f64;
            (0..3).for_each(|c| sum[c] += p[c] as f64 * a);
            sum[3] += a;
        }
        let part = |c: usize| (sum[c] / sum[3].max(1.0) / 255.0) as f32;
        let (w, h) = (image.width() as usize, image.height() as usize);
        let mean = Rgba { r: part(0), g: part(1), b: part(2), a: (sum[3] / (w * h).max(1) as f64 / 255.0) as f32 };
        let small = image::imageops::thumbnail(image, SMALL as u32, SMALL as u32).pixels().map(|p| p.0).collect();
        Swatch { w, h, png, mean, small, ready: Mutex::new(None) }
    }

    fn read(png: Vec<u8>) -> Result<Swatch, String> {
        let size = image::ImageReader::with_format(std::io::Cursor::new(&png), image::ImageFormat::Png).into_dimensions();
        let (w, h) = size.map_err(|e| e.to_string())?;
        if w == 0 || h == 0 || w.max(h) as usize > LARGEST {
            return Err("a picture that repeats is not of a size that can be".to_owned());
        }
        let image = image::load_from_memory_with_format(&png, image::ImageFormat::Png).map_err(|e| e.to_string())?;
        Ok(Swatch::with(&image.into_rgba8(), png))
    }

    pub fn png(&self) -> &[u8] {
        &self.png
    }

    fn levels(&self, space: &ColorSpace) -> Arc<Levels> {
        let mut ready = self.ready.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, levels)) = ready.as_ref().filter(|(s, _)| s == space) {
            return levels.clone();
        }
        let image = image::load_from_memory_with_format(&self.png, image::ImageFormat::Png).map(|i| i.into_rgba8()).unwrap_or_default();
        let mut last = ([0; 4], PF_ZERO);
        let full: Vec<Pf> = image
            .pixels()
            .map(|p| {
                // One colour often comes many times over.
                if p.0 != last.0 {
                    let [r, g, b, a] = p.0;
                    let c = space.color_from_srgb(Rgba { a: 1.0, ..Rgba::from_u8(r, g, b) });
                    last = (p.0, c.premul(a as f32 / 255.0));
                }
                last.1
            })
            .collect();
        let mut levels = vec![(image.width() as i32, image.height() as i32, full)];
        while let Some((w, h, px)) = levels.last().filter(|(w, h, _)| *w > 1 || *h > 1) {
            let (nw, nh) = ((w + 1) / 2, (h + 1) / 2);
            let at = |x: i32, y: i32| px[(y.min(h - 1) * w + x.min(w - 1)) as usize];
            let next = (0..nw * nh).map(|i| {
                let (x, y) = (i % nw * 2, i / nw * 2);
                let four = [at(x, y), at(x + 1, y), at(x, y + 1), at(x + 1, y + 1)];
                std::array::from_fn(|c| four.iter().map(|p| p[c]).sum::<f32>() / 4.0)
            });
            let next = (nw, nh, next.collect());
            levels.push(next);
        }
        let levels = Arc::new(Levels(levels));
        *ready = Some((space.clone(), levels.clone()));
        levels
    }
}

/// A repeating picture as a shape is painted with it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pattern {
    #[serde(serialize_with = "write_swatch", deserialize_with = "read_swatch")]
    pub picture: Arc<Swatch>,
    /// From the picture's pixels to the shape's coordinates.
    pub map: Affine,
    #[serde(default = "whole")]
    pub opacity: f32,
}

fn whole() -> f32 {
    1.0
}

pub fn write_swatch<S: serde::Serializer>(swatch: &Arc<Swatch>, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&crate::base64::encode(&swatch.png))
}

pub fn read_swatch<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Arc<Swatch>, D::Error> {
    use serde::de::Error;
    let text = String::deserialize(d)?;
    let png = crate::base64::decode(&text).ok_or_else(|| D::Error::custom("a picture that repeats is damaged"))?;
    Swatch::read(png).map(Arc::new).map_err(D::Error::custom)
}

impl Pattern {
    pub fn new(picture: Arc<Swatch>, map: Affine) -> Pattern {
        Pattern { picture, map, opacity: 1.0 }
    }

    pub fn mean(&self) -> Rgba {
        let c = self.picture.mean;
        paint::rgba(numbers(Rgba { a: c.a * self.opacity, ..c }))
    }

    /// One whole picture as the unit square, to the shape's coordinates.
    pub fn square(&self) -> Affine {
        Affine::scale(self.picture.w as f32, self.picture.h as f32).then(&self.map)
    }

    /// The same, counted from the piece that a place lies in. It looks no
    /// different: it repeats.
    pub fn counted_from(&self, place: Vec2) -> Pattern {
        let square = self.square();
        let mut moved = self.clone();
        if let Some(back) = square.inverse() {
            let p = back.apply(place);
            moved.set_square(Affine::translate(vec2(p.x.floor(), p.y.floor())).then(&square));
        }
        moved
    }

    pub fn set_square(&mut self, map: Affine) {
        self.map = Affine::scale(1.0 / self.picture.w as f32, 1.0 / self.picture.h as f32).then(&map);
    }
}

/// A repeating picture ready to be laid on an image.
pub struct Laid {
    levels: Arc<Levels>,
    /// From the image to the picture at the size that suits.
    back: Affine,
    level: usize,
    opacity: f32,
}

impl Laid {
    pub fn new(pattern: &Pattern, matrix: &Affine, space: &ColorSpace) -> Option<Laid> {
        let back = pattern.map.then(matrix).inverse()?;
        let levels = pattern.picture.levels(space);
        // How many of the picture's pixels come to one of the image's.
        let level = (back.stretch().max(1.0).log2().round() as usize).min(levels.0.len() - 1);
        let (w, h) = (levels.0[0].0 as f32, levels.0[0].1 as f32);
        let back = back.then(&Affine::scale(levels.0[level].0 as f32 / w, levels.0[level].1 as f32 / h));
        Some(Laid { levels, back, level, opacity: pattern.opacity.clamp(0.0, 1.0) })
    }

    pub fn at(&self, p: Vec2) -> Pf {
        let (w, h, px) = &self.levels.0[self.level];
        let p = self.back.apply(p) - vec2(0.5, 0.5);
        // What is laid pixel on pixel is not to blur for a hair's breadth.
        let snap = |v: f32| if (v - v.round()).abs() < 1e-3 { v.round() } else { v };
        let p = vec2(snap(p.x), snap(p.y));
        let (fx, fy) = (p.x.floor(), p.y.floor());
        let (tx, ty) = (p.x - fx, p.y - fy);
        let get =
            |dx: i32, dy: i32| px[((fy as i32).wrapping_add(dy).rem_euclid(*h) * w + (fx as i32).wrapping_add(dx).rem_euclid(*w)) as usize];
        let mut out = PF_ZERO;
        for (dx, dy, k) in [(0, 0, (1.0 - tx) * (1.0 - ty)), (1, 0, tx * (1.0 - ty)), (0, 1, (1.0 - tx) * ty), (1, 1, tx * ty)] {
            if k > 0.0 {
                let c = get(dx, dy);
                (0..4).for_each(|i| out[i] += c[i] * k * self.opacity);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiles::{TileLayer, px_to_rgba8};
    use crate::vector::{Kind, Paint, Path, Style, Vector};

    /// Two by two: red, green, blue and nothing.
    fn four() -> Picture {
        Picture { w: 2, h: 2, px: vec![[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255], [0; 4]] }
    }

    #[test]
    fn a_picture_repeats_pixel_by_pixel() {
        let swatch = Arc::new(Swatch::of(&four()).unwrap());
        let mut v = Vector::default();
        let paint = Paint::Pattern(Pattern::new(swatch.clone(), Affine::IDENTITY));
        let style = Style { fill: Some(paint), ..Style::default() };
        v.add(Kind::Path(Path::rect(vec2(0.0, 0.0), vec2(6.0, 6.0))), style, Affine::translate(vec2(3.0, 2.0)));
        let show = |v: &Vector| -> TileLayer { v.render(20, 20, &ColorSpace::srgb()) };
        let out = show(&v);
        let at = |out: &TileLayer, x, y| px_to_rgba8(out.get(x, y));
        // It moves with the shape.
        assert_eq!(
            (at(&out, 3, 2), at(&out, 4, 2), at(&out, 3, 3), at(&out, 4, 3)),
            ([255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255], [0; 4])
        );
        assert_eq!((at(&out, 7, 6), at(&out, 2, 2)), ([255, 0, 0, 255], [0; 4]));
        // Made very small, it comes to its mean.
        if let Some(Paint::Pattern(p)) = &mut v.objects[0].style.fill {
            p.map = Affine::scale(0.05, 0.05);
        }
        let px = at(&show(&v), 5, 5);
        assert!(px[3].abs_diff(191) < 3 && px[0].abs_diff(85) < 4, "{px:?}");
        // Files hold it.
        let text = serde_json::to_string(&v).unwrap();
        assert_eq!(serde_json::from_str::<Vector>(&text).unwrap(), v);
        assert!(Swatch::of(&Picture { w: 1, h: 1, px: vec![[0; 4]] }).is_err());
    }

    #[test]
    fn it_looks_the_same_counted_from_anywhere() {
        let px = (0..12u8).map(|i| [i * 20, 255 - i * 9, i * i, 255]).collect();
        let swatch = Arc::new(Swatch::of(&Picture { w: 4, h: 3, px }).unwrap());
        let a = Pattern::new(swatch, Affine::rotate(0.5).then(&Affine::translate(vec2(3.0, -7.0))));
        let b = a.counted_from(vec2(40.0, 25.0));
        let corner = b.map.apply(Vec2::ZERO);
        assert!((corner - vec2(40.0, 25.0)).length() <= 5.0 && a != b);
        let drawn = |p: Pattern| {
            let mut v = crate::vector::Vector::default();
            let style = crate::vector::Style { fill: Some(Paint::Pattern(p)), ..Default::default() };
            v.add(crate::vector::Kind::Path(crate::vector::Path::rect(Vec2::ZERO, vec2(64.0, 64.0))), style, Affine::IDENTITY);
            v.render(64, 64, &ColorSpace::srgb()).to_rgba8()
        };
        assert!(drawn(a).iter().zip(drawn(b)).all(|(a, b)| a.abs_diff(b) <= 2));
    }
}
