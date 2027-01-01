//! What colours are made with: screens, and printing presses and their inks.
//!
//! An ICC profile says what comes of the numbers a device is sent. Colours
//! go to a device and come back from one by way of [`wide`], where what its
//! darkest ink cannot do is made up for, so that the darks stay apart.

use crate::colorspace::{ColorSpace, Standard, profile_name};
use moxcms::{ColorProfile, DataColorSpace, Layout, RenderingIntent, ToneReprCurve, Transform16BitExecutor, TransformOptions};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

/// How the numbers of [`wide`] go with light.
pub const GAMMA: f32 = 2.2;

/// Printing as it is mostly done, by profiles that come with the program
/// (see `assets/icc`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Press {
    #[default]
    Coated,
    Uncoated,
    CoatedAmerica,
    Newspaper,
}

impl Press {
    pub const ALL: [Press; 4] = [Press::Coated, Press::Uncoated, Press::CoatedAmerica, Press::Newspaper];

    pub fn name(self) -> &'static str {
        match self {
            Press::Coated => "Offset, coated paper",
            Press::Uncoated => "Offset, uncoated paper",
            Press::CoatedAmerica => "Offset, coated paper (America)",
            Press::Newspaper => "Newspaper",
        }
    }

    /// What those in the trade call it.
    pub fn standard(self) -> &'static str {
        match self {
            Press::Coated => "FOGRA39",
            Press::Uncoated => "FOGRA47",
            Press::CoatedAmerica => "GRACoL 2006, by CGATS TR 006",
            Press::Newspaper => "IFRA26",
        }
    }

    pub fn icc(self) -> &'static [u8] {
        match self {
            Press::Coated => include_bytes!("../assets/icc/FOGRA39L_coated.icc"),
            Press::Uncoated => include_bytes!("../assets/icc/FOGRA47L_uncoated.icc"),
            Press::CoatedAmerica => include_bytes!("../assets/icc/GRACoL_TR006_coated.icc"),
            Press::Newspaper => include_bytes!("../assets/icc/IFRA26S_2004_newsprint.icc"),
        }
    }
}

/// Which device.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Which {
    Screen(Standard),
    Press(Press),
    /// What the ICC profile in a file tells of.
    File(PathBuf),
}

impl Default for Which {
    fn default() -> Self {
        Which::Press(Press::default())
    }
}

impl Which {
    pub fn device(&self) -> Result<Device, String> {
        match self {
            Which::Screen(standard) => Ok(Device::standard(*standard)),
            Which::Press(press) => Device::read(press.icc()).map(|d| Device { name: press.name().to_owned(), ..d }),
            Which::File(path) => Device::read(&std::fs::read(path).map_err(|e| e.to_string())?),
        }
    }
}

/// Something that shows colours in its own way.
pub struct Device {
    pub name: String,
    profile: ColorProfile,
    icc: Vec<u8>,
    layout: Layout,
}

impl Device {
    pub fn standard(standard: Standard) -> Self {
        let space = ColorSpace::standard(standard);
        Self { name: space.name().to_owned(), profile: space.profile().clone(), icc: space.icc().to_vec(), layout: Layout::Rgb }
    }

    /// One that an ICC profile tells of: in red, green and blue, in four
    /// inks, or in greys.
    pub fn read(icc: &[u8]) -> Result<Self, String> {
        let profile = ColorProfile::new_from_slice(icc).map_err(|e| format!("unreadable colour profile ({e})"))?;
        let layout = match profile.color_space {
            DataColorSpace::Rgb => Layout::Rgb,
            // Four of them are four, whatever they are called.
            DataColorSpace::Cmyk => Layout::Rgba,
            DataColorSpace::Gray => Layout::Gray,
            other => return Err(format!("it is for {other:?} data, not RGB, CMYK or grey")),
        };
        let name = profile_name(&profile).unwrap_or_else(|| "A device without a name".to_owned());
        let device = Self { name, profile, icc: icc.to_vec(), layout };
        // It has to go both ways.
        device.to(false).and(device.from()).map_err(|e| format!("it cannot be used ({e})"))?;
        Ok(device)
    }

    /// The way from colours as [`wide`] has them to what the device is sent,
    /// and back to what it shows.
    /// `closer` brings all colours closer together rather than leaving alone
    /// those that the device has.
    pub fn to(&self, closer: bool) -> Result<Arc<Transform16BitExecutor>, String> {
        let intent = if closer { RenderingIntent::Perceptual } else { RenderingIntent::RelativeColorimetric };
        wide().create_transform_16bit(Layout::Rgba, &self.profile, self.layout, options(intent)).map_err(|e| e.to_string())
    }

    pub fn from(&self) -> Result<Arc<Transform16BitExecutor>, String> {
        let intent = RenderingIntent::RelativeColorimetric;
        self.profile.create_transform_16bit(self.layout, &wide(), Layout::Rgba, options(intent)).map_err(|e| e.to_string())
    }

    /// The colour of its white, as parts of this screen's: XYZ.
    pub fn white(&self) -> [f32; 3] {
        // Only for what is printed on: the white of a screen is white.
        if self.profile.color_space == DataColorSpace::Rgb {
            return [1.0; 3];
        }
        let Some(w) = self.profile.media_white_point else { return [1.0; 3] };
        [w.x / 0.9642, w.y, w.z / 0.8249].map(|v| if v.is_finite() && v > 0.05 { (v as f32).min(1.0) } else { 1.0 })
    }

    /// How many numbers it is sent for a pixel.
    pub fn channels(&self) -> usize {
        self.layout.channels()
    }

    /// The profile, as the bytes of a file.
    pub fn icc(&self) -> &[u8] {
        &self.icc
    }

    /// Whether those numbers are amounts of cyan, magenta, yellow and black.
    pub fn inks(&self) -> bool {
        self.profile.color_space == DataColorSpace::Cmyk
    }

    /// How light black comes out.
    pub fn darkest(&self, into: &Transform16BitExecutor) -> Result<f32, String> {
        let (mut sent, mut back) = (vec![0; self.channels()], [0; 4]);
        into.transform(&from_light([0.0; 3]), &mut sent).map_err(|e| e.to_string())?;
        self.from()?.transform(&sent, &mut back).map_err(|e| e.to_string())?;
        Ok(by(&TO_XYZ, to_light(&back)[0])[1].clamp(0.0, 0.5))
    }
}

/// Pixels that a thread does at once.
const CHUNK: usize = 4096;

/// What a device has to be sent for the colours of an image.
pub struct Sending {
    whole: Arc<Transform16BitExecutor>,
    into: Arc<Transform16BitExecutor>,
    /// Dark colours are lifted by as much as black is not black.
    floor: f32,
    channels: usize,
    inks: bool,
}

impl Sending {
    pub fn new(space: &ColorSpace, device: &Device, closer: bool) -> Result<Self, String> {
        let into = device.to(closer)?;
        let floor = if closer { 0.0 } else { device.darkest(&*into)? };
        Ok(Self { whole: to_wide(space.profile())?, into, floor, channels: device.channels(), inks: device.inks() })
    }

    /// From straight red, green, blue and an alpha that is not looked at.
    pub fn send(&self, rgba: &[u16]) -> Result<Vec<u16>, String> {
        let mut out = vec![0; rgba.len() / 4 * self.channels];
        let parts = out.par_chunks_mut(CHUNK * self.channels).zip(rgba.par_chunks(CHUNK * 4));
        parts.try_for_each(|(out, rgba)| {
            let mut whole = vec![0; rgba.len()];
            self.whole.transform(rgba, &mut whole).map_err(|e| e.to_string())?;
            if self.floor > 0.0 {
                let lift = |v: u16| {
                    let light = (v as f32 / 65535.0).powf(GAMMA);
                    ((self.floor + light * (1.0 - self.floor)).powf(1.0 / GAMMA) * 65535.0).round() as u16
                };
                whole.chunks_exact_mut(4).flat_map(|c| &mut c[..3]).for_each(|v| *v = lift(*v));
            }
            self.into.transform(&whole, out).map_err(|e| e.to_string())?;
            // Where there is nothing, the paper is to stay bare, whatever
            // has come of it in the tables.
            if self.inks {
                for (o, c) in out.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
                    if c[..3] == [65535; 3] {
                        o.fill(0);
                    }
                }
            }
            Ok::<(), String>(())
        })?;
        Ok(out)
    }
}

/// The colours that numbers meant for a device stand for.
pub struct Taking {
    from: Arc<Transform16BitExecutor>,
    into: Arc<Transform16BitExecutor>,
    floor: f32,
    channels: usize,
}

impl Taking {
    /// The darkest the device has is to be black.
    pub fn new(device: &Device, space: &ColorSpace) -> Result<Self, String> {
        let floor = device.darkest(&*device.to(false)?)?;
        Ok(Self { from: device.from()?, into: from_wide(space.profile())?, floor, channels: device.channels() })
    }

    /// Straight red, green, blue and a full alpha for each pixel.
    pub fn take(&self, sent: &[u16]) -> Result<Vec<u16>, String> {
        let mut out = vec![0; sent.len() / self.channels * 4];
        let parts = out.par_chunks_mut(CHUNK * 4).zip(sent.par_chunks(CHUNK * self.channels));
        parts.try_for_each(|(out, sent)| {
            let mut whole = vec![0; out.len()];
            self.from.transform(sent, &mut whole).map_err(|e| e.to_string())?;
            let drop = |v: u16| {
                let light = (v as f32 / 65535.0).powf(GAMMA);
                (((light - self.floor) / (1.0 - self.floor)).max(0.0).powf(1.0 / GAMMA) * 65535.0).round() as u16
            };
            whole.chunks_exact_mut(4).flat_map(|c| &mut c[..3]).for_each(|v| *v = drop(*v));
            self.into.transform(&whole, out).map_err(|e| e.to_string())?;
            out.chunks_exact_mut(4).for_each(|c| c[3] = 65535);
            Ok::<(), String>(())
        })?;
        Ok(out)
    }
}

/// From a space to [`wide`], and back from there.
pub fn to_wide(from: &ColorProfile) -> Result<Arc<Transform16BitExecutor>, String> {
    from.create_transform_16bit(Layout::Rgba, &wide(), Layout::Rgba, options(RenderingIntent::Perceptual)).map_err(|e| e.to_string())
}

pub fn from_wide(to: &ColorProfile) -> Result<Arc<Transform16BitExecutor>, String> {
    wide().create_transform_16bit(Layout::Rgba, to, Layout::Rgba, options(RenderingIntent::Perceptual)).map_err(|e| e.to_string())
}

/// What to say of a picture whose inks have become colours of `space`.
/// Without a profile of its own it is taken to be for the usual press.
pub fn taken(own: Option<&Device>, space: &ColorSpace) -> String {
    let space = space.name();
    match own {
        Some(device) => format!("Its inks (“{}”) became {space}.", device.name),
        None => format!(
            "It does not say for which press its inks are. They were taken to be for offset printing on coated paper, and became {space}."
        ),
    }
}

/// Straight pixels from CIE Lab: how light, 0 to 100, and the other two.
pub fn take_lab(lab: impl Iterator<Item = [f32; 3]>, space: &ColorSpace) -> Result<Vec<u16>, String> {
    let light = |[l, a, b]: [f32; 3]| {
        let y = (l + 16.0) / 116.0;
        let f = |v: f32| if v > 6.0 / 29.0 { v.powi(3) } else { (v - 16.0 / 116.0) / 7.787 };
        by(&FROM_XYZ, [f(y + a / 500.0) * 0.9642, f(y), f(y - b / 200.0) * 0.8249])
    };
    let whole: Vec<u16> = lab.map(light).flat_map(from_light).collect();
    let mut out = vec![0; whole.len()];
    from_wide(space.profile())?.transform(&whole, &mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

fn options(rendering_intent: RenderingIntent) -> TransformOptions {
    TransformOptions { rendering_intent, prefer_fixed_point: false, ..Default::default() }
}

/// Colours on their way: primaries wide enough for every printer and screen,
/// and numbers that are not amounts of light but go by [`GAMMA`]. Tables are
/// made of them on the way, which would be too coarse for the darks.
pub fn wide() -> ColorProfile {
    let mut wide = ColorProfile::new_pro_photo_rgb();
    let curve = ToneReprCurve::Parametric(vec![GAMMA]);
    (wide.red_trc, wide.green_trc, wide.blue_trc) = (Some(curve.clone()), Some(curve.clone()), Some(curve));
    wide.cicp = None;
    wide
}

/// From those to XYZ under the light that profiles are made for, and back.
pub const TO_XYZ: [[f32; 3]; 3] = [[0.797_67, 0.135_19, 0.031_35], [0.288_04, 0.711_87, 0.000_09], [0.0, 0.0, 0.825_21]];
pub const FROM_XYZ: [[f32; 3]; 3] = [[1.345_95, -0.255_61, -0.051_11], [-0.544_6, 1.508_17, 0.020_53], [0.0, 0.0, 1.211_81]];

pub fn by(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    m.map(|row| row[0] * v[0] + row[1] * v[1] + row[2] * v[2])
}

pub fn to_16(c: [f32; 4]) -> [u16; 4] {
    c.map(|v| (v.clamp(0.0, 1.0) * 65535.0).round() as u16)
}

/// Linear light as the numbers of [`wide`], and back.
pub fn from_light(c: [f32; 3]) -> [u16; 4] {
    let [r, g, b] = c.map(|v| v.max(0.0).powf(1.0 / GAMMA));
    to_16([r, g, b, 1.0])
}

pub fn to_light(all: &[u16]) -> Vec<[f32; 3]> {
    from_16(all).into_iter().map(|c| c.map(|v| v.powf(GAMMA))).collect()
}

pub fn from_16(all: &[u16]) -> Vec<[f32; 3]> {
    all.chunks_exact(4).map(|c| [c[0], c[1], c[2]].map(|v| v as f32 / 65535.0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_press_is_there_and_keeps_what_it_can_print() {
        let space = ColorSpace::standard(Standard::AdobeRgb);
        for press in Press::ALL {
            let device = Which::Press(press).device().unwrap();
            assert!(device.inks() && device.channels() == 4);
            let (sending, taking) = (Sending::new(&space, &device, false).unwrap(), Taking::new(&device, &space).unwrap());
            // Skin, leaf, grey and brown, which all of them have.
            let colours = [[200, 160, 140], [110, 120, 80], [128, 128, 128], [120, 90, 70]];
            let sent: Vec<u16> = colours.iter().flat_map(|[r, g, b]| [r * 257, g * 257, b * 257, 65535]).collect();
            let inks = sending.send(&sent).unwrap();
            let back = taking.take(&inks).unwrap();
            for (a, b) in sent.iter().zip(&back) {
                assert!(a.abs_diff(*b) < 7 * 257, "{press:?} {sent:?} {back:?}");
            }
            // Black ink on bad paper is a grey, and only so much of that can
            // be made up for.
            let black = if matches!(press, Press::Coated | Press::CoatedAmerica) { 4500 } else { 12500 };
            // White is bare paper, and black has the most ink there is.
            let ends = sending.send(&[65535, 65535, 65535, 65535, 0, 0, 0, 65535]).unwrap();
            assert_eq!(ends[..4], [0; 4]);
            assert!(ends[7] > 55000, "{press:?} {ends:?}");
            let ends = taking.take(&ends).unwrap();
            assert!(ends[..3].iter().all(|v| *v > 64000) && ends[4..7].iter().all(|v| *v < black), "{press:?} {ends:?}");
        }
    }

    #[test]
    fn lab_is_read_as_the_colours_it_names() {
        let srgb = ColorSpace::srgb();
        // sRGB's red, a grey and white, by their well known numbers.
        let lab = [[54.29, 80.8, 69.89], [53.39, 0.0, 0.0], [100.0, 0.0, 0.0]];
        let got: Vec<u16> = take_lab(lab.into_iter(), &srgb).unwrap().into_iter().map(|v| ((v as u32 + 128) / 257) as u16).collect();
        for (got, want) in got.chunks_exact(4).zip([[255, 0, 0], [127, 127, 127], [255, 255, 255]]) {
            assert!(got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 3), "{got:?} {want:?}");
        }
    }
}
