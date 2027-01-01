//! What the numbers in the pictures of other programs stand for: colours as
//! red, green and blue, greys, inks or Lab, in any of the usual widths, and
//! how they become paint.

use crate::color::{PX_ZERO, Px};
use crate::colorspace::{ColorSpace, Converter, Standard};
use crate::device::{self, Device, Press, Taking, Which};
use crate::tiles::{IRect, TileLayer, tile_index};

/// How each number is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Width {
    Byte,
    Short,
    #[allow(dead_code)] // For GIMP's files.
    Long,
    Half,
    Float,
    #[allow(dead_code)]
    Double,
}

impl Width {
    pub fn bytes(self) -> usize {
        match self {
            Width::Byte => 1,
            Width::Short | Width::Half => 2,
            Width::Long | Width::Float => 4,
            Width::Double => 8,
        }
    }

    pub fn is_float(self) -> bool {
        matches!(self, Width::Half | Width::Float | Width::Double)
    }

    /// One of them, the whole of a number being 1.
    pub fn read(self, b: &[u8], little: bool) -> f32 {
        let bytes = |n: usize| -> [u8; 8] {
            let mut out = [0; 8];
            for (o, b) in out.iter_mut().zip(&b[..n]) {
                *o = *b;
            }
            if !little {
                out[..n].reverse();
            }
            out
        };
        let whole = |n: usize| u64::from_le_bytes(bytes(n));
        match self {
            Width::Byte => b[0] as f32 / 255.0,
            Width::Short => whole(2) as f32 / 65535.0,
            Width::Long => (whole(4) as f64 / u32::MAX as f64) as f32,
            Width::Half => half(whole(2) as u16),
            Width::Float => f32::from_bits(whole(4) as u32),
            Width::Double => f64::from_bits(whole(8)) as f32,
        }
    }
}

/// A number of 16 bits with a point in it.
fn half(v: u16) -> f32 {
    let sign = if v & 0x8000 != 0 { -1.0 } else { 1.0 };
    let (power, rest) = ((v >> 10 & 31) as i32, (v & 1023) as f32 / 1024.0);
    sign * match power {
        0 => rest * 2f32.powi(-14),
        31 => {
            if rest == 0.0 {
                f32::INFINITY
            } else {
                f32::NAN
            }
        }
        _ => (1.0 + rest) * 2f32.powi(power - 15),
    }
}

pub fn sixteen(v: f32) -> u16 {
    (v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16
}

/// What kind of colours there are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    Rgb,
    Grey,
    Inks,
    Lab,
}

impl Sort {
    /// How many numbers make a colour.
    pub fn channels(self) -> usize {
        match self {
            Sort::Rgb | Sort::Lab => 3,
            Sort::Grey => 1,
            Sort::Inks => 4,
        }
    }

    /// The colour space for an image of these, with what there is to say of
    /// it.
    pub fn home(self, icc: Option<&[u8]>, linear: bool) -> (ColorSpace, Option<String>) {
        match self {
            Sort::Rgb => {
                let own = icc.and_then(|icc| ColorSpace::from_icc(icc).ok());
                let usual = || if linear { ColorSpace::standard(Standard::LinearSrgb) } else { ColorSpace::srgb() };
                (own.unwrap_or_else(usual), None)
            }
            Sort::Grey => (ColorSpace::srgb(), None),
            // Most of what can be printed is in this one.
            Sort::Inks => {
                let space = ColorSpace::standard(Standard::AdobeRgb);
                let own = icc.and_then(|icc| Device::read(icc).ok()).filter(Device::inks);
                let note = device::taken(own.as_ref(), &space);
                (space, Some(note))
            }
            Sort::Lab => {
                let space = ColorSpace::standard(Standard::AdobeRgb);
                let note = format!("Its Lab colours became {}.", space.name());
                (space, Some(note))
            }
        }
    }
}

enum Way {
    /// Red, green and blue: as they are, or from another space.
    Plain(Option<Converter>),
    /// By a profile for greys or inks.
    Device(Box<Taking>),
    /// Greys without one, whose numbers go by the same curve as sRGB's or are
    /// amounts of light.
    Grey(Option<Converter>),
    Lab,
}

/// Makes paint of numbers.
pub struct Numbers {
    sort: Sort,
    way: Way,
    space: ColorSpace,
}

impl Numbers {
    /// From colours of a `sort`, by their profile, to those of `space`.
    /// `linear` is whether they are amounts of light if nothing else is said.
    pub fn new(sort: Sort, icc: Option<&[u8]>, linear: bool, space: &ColorSpace) -> Result<Self, String> {
        let way = match sort {
            Sort::Rgb => Way::Plain(sort.home(icc, linear).0.converter_to(space)),
            Sort::Grey => {
                let device = icc.and_then(|icc| Device::read(icc).ok()).filter(|d| d.channels() == 1);
                match device.and_then(|d| Taking::new(&d, space).ok()) {
                    Some(taking) => Way::Device(Box::new(taking)),
                    None => Way::Grey(Sort::Rgb.home(None, linear).0.converter_to(space)),
                }
            }
            Sort::Inks => {
                let own = icc.and_then(|icc| Device::read(icc).ok()).filter(Device::inks);
                let device = own.map_or_else(|| Which::Press(Press::default()).device(), Ok)?;
                Way::Device(Box::new(Taking::new(&device, space)?))
            }
            Sort::Lab => Way::Lab,
        };
        Ok(Self { sort, way, space: space.clone() })
    }

    /// Paint from so many pixels: of each its colour, from 0 to 1, and its
    /// opacity after that. Of inks 1 is all there can be, of Lab the middle of
    /// the second and third is a half.
    pub fn paint(&self, pixels: &[[f32; 5]]) -> Result<Vec<Px>, String> {
        let alpha = self.sort.channels();
        let plain = |convert: &Option<Converter>, of: fn(&[f32; 5]) -> [f32; 3]| {
            let mut out: Vec<Px> = pixels
                .iter()
                .map(|p| {
                    let [r, g, b] = of(p).map(sixteen);
                    [r, g, b, 65535]
                })
                .collect();
            if let Some(convert) = convert {
                convert.pixels(&mut out);
            }
            out.into_flattened()
        };
        let straight = match &self.way {
            Way::Plain(convert) => plain(convert, |p| [p[0], p[1], p[2]]),
            Way::Grey(convert) => plain(convert, |p| [p[0]; 3]),
            Way::Device(taking) => {
                let sent: Vec<u16> = pixels.iter().flat_map(|p| p[..alpha].iter().map(|v| sixteen(*v))).collect();
                taking.take(&sent)?
            }
            Way::Lab => {
                let side = |v: f32| (v - 128.0 / 255.0) * 255.0;
                device::take_lab(pixels.iter().map(|p| [p[0] * 100.0, side(p[1]), side(p[2])]), &self.space)?
            }
        };
        let laid = |(c, p): (&[u16], &[f32; 5])| {
            let a = sixteen(p[alpha]) as u32;
            if a == 0 {
                return PX_ZERO;
            }
            let by = |v: u16| ((v as u32 * a + 32767) / 65535) as u16;
            [by(c[0]), by(c[1]), by(c[2]), a as u16]
        };
        Ok(straight.chunks_exact(4).zip(pixels).map(laid).collect())
    }
}

/// Put a block of pixels at its place in a layer, as far as it is on it.
pub fn put(layer: &mut TileLayer, rect: IRect, block: &[Px]) {
    let inside = rect.intersect(layer.bounds());
    if inside.is_empty() {
        return;
    }
    layer.for_each_tile_mut(inside, |t, r| {
        for y in r.y0..r.y1 {
            let row = (y - rect.y0) as usize * rect.width() as usize;
            for x in r.x0..r.x1 {
                t[tile_index(x, y)] = block[row + (x - rect.x0) as usize];
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_of_every_width_say_the_same() {
        let all = [
            (Width::Byte, vec![51]),
            (Width::Short, 13107u16.to_le_bytes().to_vec()),
            (Width::Long, 858_993_459u32.to_le_bytes().to_vec()),
            (Width::Half, 0x3266u16.to_le_bytes().to_vec()),
            (Width::Float, 0.2f32.to_le_bytes().to_vec()),
            (Width::Double, 0.2f64.to_le_bytes().to_vec()),
        ];
        for (width, mut bytes) in all {
            assert_eq!(bytes.len(), width.bytes());
            assert!((width.read(&bytes, true) - 0.2).abs() < 1e-3, "{width:?}");
            bytes.reverse();
            assert!((width.read(&bytes, false) - 0.2).abs() < 1e-3, "{width:?}");
        }
        assert_eq!((half(0xc000), half(0x0000), half(0x7c00)), (-2.0, 0.0, f32::INFINITY));
    }

    #[test]
    fn colours_of_every_sort_become_paint() {
        let space = ColorSpace::srgb();
        let paint = |sort, linear, p| Numbers::new(sort, None, linear, &space).unwrap().paint(&[p]).unwrap()[0];
        assert_eq!(paint(Sort::Rgb, false, [1.0, 0.0, 0.0, 1.0, 0.0]), [65535, 0, 0, 65535]);
        assert_eq!(paint(Sort::Grey, false, [0.5, 1.0, 0.0, 0.0, 0.0]), [32768, 32768, 32768, 65535]);
        assert_eq!(paint(Sort::Grey, false, [0.5, 0.0, 0.0, 0.0, 0.0]), PX_ZERO);
        // Half the light is a good deal lighter than the middle.
        assert!((paint(Sort::Rgb, true, [0.5, 0.5, 0.5, 1.0, 0.0])[1] as i32 - 48190).abs() < 300);
        let white = paint(Sort::Inks, false, [0.0, 0.0, 0.0, 0.0, 1.0]);
        let cyan = paint(Sort::Inks, false, [1.0, 0.0, 0.0, 0.0, 1.0]);
        assert!(white[0] > 60000 && cyan[0] < 20000 && cyan[2] > 40000, "{white:?} {cyan:?}");
        let grey = paint(Sort::Lab, false, [0.5, 128.0 / 255.0, 128.0 / 255.0, 1.0, 0.0]);
        assert!((grey[0] as i32 - 30500).abs() < 500 && (grey[0] as i32 - grey[2] as i32).abs() < 400, "{grey:?}");
    }
}
