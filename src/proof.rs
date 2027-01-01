//! Showing an image as a printer or another screen would: soft-proofing.
//!
//! Every colour goes by way of the device: to the numbers it would be sent,
//! back to the colour those come out as, and from there to this screen. That
//! is worked out once for a grid of colours, and looked up in between.

use crate::color::Pf;
use crate::colorspace::{ColorSpace, Converter, Standard, profile_name};
use moxcms::{ColorProfile, DataColorSpace, Layout, RenderingIntent, ToneReprCurve, Transform16BitExecutor, TransformOptions};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

/// Colours along each side of the grid.
const SIDE: usize = 33;

/// How far off a colour has to come out to be marked, as people see
/// differences: a just visible one is about 1.
const OFF: f32 = 5.0;

const GAMMA: f32 = 2.2;

/// What marked colours are shown as.
const MARK: f32 = 0.5;

/// What to show images as.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProofSettings {
    /// Not kept: a picture that looks dull for no reason is no good start.
    #[serde(skip)]
    pub on: bool,
    pub space: Standard,
    /// Used instead of `space` as long as the file can be read.
    pub profile: Option<PathBuf>,
    /// Keep the colours the device has as they are, and give the others the
    /// nearest it has; otherwise all of them move closer together.
    pub exact: bool,
    /// Show the white of the paper and the black of the ink as they are.
    pub paper: bool,
    /// Mark the colours that the device has not got.
    pub mark: bool,
}

impl Default for ProofSettings {
    fn default() -> Self {
        Self { on: false, space: Standard::Srgb, profile: None, exact: true, paper: false, mark: false }
    }
}

/// Something that shows colours in its own way.
pub struct Device {
    pub name: String,
    profile: ColorProfile,
    layout: Layout,
}

impl Device {
    pub fn standard(standard: Standard) -> Self {
        let space = ColorSpace::standard(standard);
        Self { name: space.name().to_owned(), profile: space.profile().clone(), layout: Layout::Rgba }
    }

    /// One that an ICC profile tells of: in red, green and blue, in four
    /// inks, or in greys.
    pub fn read(icc: &[u8]) -> Result<Self, String> {
        let profile = ColorProfile::new_from_slice(icc).map_err(|e| format!("unreadable colour profile ({e})"))?;
        let layout = match profile.color_space {
            DataColorSpace::Rgb | DataColorSpace::Cmyk => Layout::Rgba,
            DataColorSpace::Gray => Layout::Gray,
            other => return Err(format!("it is for {other:?} data, not RGB, CMYK or grey")),
        };
        let name = profile_name(&profile).unwrap_or_else(|| "A device without a name".to_owned());
        let device = Self { name, profile, layout };
        // It has to go both ways.
        device.to(RenderingIntent::RelativeColorimetric).and(device.from()).map_err(|e| format!("it cannot be used ({e})"))?;
        Ok(device)
    }

    /// The way from colours as [`wide`] has them to what the device is sent,
    /// and back to what it shows.
    fn to(&self, intent: RenderingIntent) -> Result<Arc<Transform16BitExecutor>, String> {
        wide().create_transform_16bit(Layout::Rgba, &self.profile, self.layout, options(intent)).map_err(|e| e.to_string())
    }

    fn from(&self) -> Result<Arc<Transform16BitExecutor>, String> {
        let intent = RenderingIntent::RelativeColorimetric;
        self.profile.create_transform_16bit(self.layout, &wide(), Layout::Rgba, options(intent)).map_err(|e| e.to_string())
    }

    /// The colour of its white, as parts of this screen's: XYZ.
    fn white(&self) -> [f32; 3] {
        // Only for what is printed on: the white of a screen is white.
        if self.profile.color_space == DataColorSpace::Rgb {
            return [1.0; 3];
        }
        let Some(w) = self.profile.media_white_point else { return [1.0; 3] };
        [w.x / 0.9642, w.y, w.z / 0.8249].map(|v| if v.is_finite() && v > 0.05 { (v as f32).min(1.0) } else { 1.0 })
    }
}

impl ProofSettings {
    /// What the settings say to imitate.
    pub fn device(&self) -> Device {
        let read = |path: &PathBuf| std::fs::read(path).ok().and_then(|bytes| Device::read(&bytes).ok());
        self.profile.as_ref().and_then(read).unwrap_or_else(|| Device::standard(self.space))
    }

    /// The same, ready to show images by; none if that is switched off.
    pub fn proof(&self) -> Option<Proof> {
        self.on.then(|| Proof(Arc::new((self.clone(), self.device()))))
    }
}

fn options(rendering_intent: RenderingIntent) -> TransformOptions {
    TransformOptions { rendering_intent, prefer_fixed_point: false, ..Default::default() }
}

/// Colours on their way: primaries wide enough for every printer and screen,
/// and numbers that are not amounts of light but go by [`GAMMA`]. Tables are
/// made of them on the way, which would be too coarse for the darks.
fn wide() -> ColorProfile {
    let mut wide = ColorProfile::new_pro_photo_rgb();
    let curve = ToneReprCurve::Parametric(vec![GAMMA]);
    (wide.red_trc, wide.green_trc, wide.blue_trc) = (Some(curve.clone()), Some(curve.clone()), Some(curve));
    wide.cicp = None;
    wide
}

/// From those to XYZ under the light that profiles are made for, and back.
const TO_XYZ: [[f32; 3]; 3] = [[0.797_67, 0.135_19, 0.031_35], [0.288_04, 0.711_87, 0.000_09], [0.0, 0.0, 0.825_21]];
const FROM_XYZ: [[f32; 3]; 3] = [[1.345_95, -0.255_61, -0.051_11], [-0.544_6, 1.508_17, 0.020_53], [0.0, 0.0, 1.211_81]];

fn by(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    m.map(|row| row[0] * v[0] + row[1] * v[1] + row[2] * v[2])
}

/// How far apart two colours are to the eye.
fn apart(a: [f32; 3], b: [f32; 3]) -> f32 {
    let lab = |c: [f32; 3]| {
        let [x, y, z] = by(&TO_XYZ, c);
        let f = |v: f32| if v > 0.008_856 { v.cbrt() } else { 7.787 * v + 16.0 / 116.0 };
        let [x, y, z] = [f(x / 0.9642), f(y), f(z / 0.8249)];
        [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
    };
    let (a, b) = (lab(a), lab(b));
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt()
}

/// A way to show images as another device would.
#[derive(Clone)]
pub struct Proof(Arc<(ProofSettings, Device)>);

impl PartialEq for Proof {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Proof {
    /// What the device is called.
    pub fn name(&self) -> &str {
        &self.0.1.name
    }

    /// What is to be looked up for images in one space on a screen that
    /// shows another.
    pub fn table(&self, space: &ColorSpace, screen: &ColorSpace) -> Result<Table, String> {
        let (settings, device) = &*self.0;
        let linear = space.is_linear();
        let step = |i: usize| {
            let v = i as f32 / (SIDE - 1) as f32;
            if linear { v.powf(GAMMA) } else { v }
        };
        let grid = (0..SIDE * SIDE * SIDE).map(|i| [step(i / SIDE / SIDE), step(i / SIDE % SIDE), step(i % SIDE)]);
        let sent: Vec<u16> = grid.flat_map(|c| to_16([c[0], c[1], c[2], 1.0])).collect();
        let intent = if settings.exact { RenderingIntent::RelativeColorimetric } else { RenderingIntent::Perceptual };
        let (into, back) = (device.to(intent)?, device.from()?);
        let through = |into: &Transform16BitExecutor, colours: &[[f32; 3]]| -> Result<Vec<[f32; 3]>, String> {
            let sent: Vec<u16> = colours.iter().flat_map(|c| from_light(*c)).collect();
            let mut inks = vec![0; colours.len() * device.layout.channels()];
            into.transform(&sent, &mut inks).map_err(|e| e.to_string())?;
            let mut out = vec![0; colours.len() * 4];
            back.transform(&inks, &mut out).map_err(|e| e.to_string())?;
            Ok(to_light(&out))
        };
        // The colours of the image in linear light.
        let mut whole = vec![0; sent.len()];
        let way = space.profile().create_transform_16bit(Layout::Rgba, &wide(), Layout::Rgba, options(RenderingIntent::Perceptual));
        way.and_then(|way| way.transform(&sent, &mut whole)).map_err(|e| e.to_string())?;
        let whole = to_light(&whole);
        // Black ink is not quite black. Dark colours are lifted by as much as
        // that, so that they stay apart instead of all becoming one.
        let plain = device.to(RenderingIntent::RelativeColorimetric)?;
        let darkest = |into: &Transform16BitExecutor| -> Result<f32, String> {
            let black = through(into, &[[0.0; 3]])?[0];
            Ok(by(&TO_XYZ, black)[1].clamp(0.0, 0.5))
        };
        let floor = darkest(&*plain)?;
        let lifted: Vec<[f32; 3]> = whole.iter().map(|c| c.map(|v| floor + v * (1.0 - floor))).collect();
        let shown = through(&*into, if settings.exact { &lifted } else { &whole })?;
        let off: Vec<f32> = if settings.mark {
            let nearest = if settings.exact { shown.clone() } else { through(&*plain, &lifted)? };
            lifted.iter().zip(&nearest).map(|(a, b)| apart(*a, *b)).collect()
        } else {
            vec![0.0; whole.len()]
        };
        let (white, floor) = (device.white(), if settings.paper { 0.0 } else { darkest(&*into)? });
        let look = |c: &[f32; 3]| -> [f32; 3] {
            if settings.paper {
                let xyz = by(&TO_XYZ, *c);
                by(&FROM_XYZ, [xyz[0] * white[0], xyz[1] * white[1], xyz[2] * white[2]])
            } else {
                c.map(|v| (v - floor) / (1.0 - floor))
            }
        };
        let light: Vec<u16> = shown.iter().map(look).flat_map(from_light).collect();
        let mut out = vec![0; light.len()];
        let way = wide().create_transform_16bit(Layout::Rgba, screen.profile(), Layout::Rgba, options(RenderingIntent::Perceptual));
        way.and_then(|way| way.transform(&light, &mut out)).map_err(|e| e.to_string())?;
        let colours = from_16(&out).into_iter().zip(off).map(|([r, g, b], off)| [r, g, b, off]).collect();
        Ok(Table { colours, linear })
    }
}

fn to_16(c: [f32; 4]) -> [u16; 4] {
    c.map(|v| (v.clamp(0.0, 1.0) * 65535.0).round() as u16)
}

/// Linear light as the numbers of [`wide`], and back.
fn from_light(c: [f32; 3]) -> [u16; 4] {
    let [r, g, b] = c.map(|v| v.max(0.0).powf(1.0 / GAMMA));
    to_16([r, g, b, 1.0])
}

fn to_light(all: &[u16]) -> Vec<[f32; 3]> {
    from_16(all).into_iter().map(|c| c.map(|v| v.powf(GAMMA))).collect()
}

fn from_16(all: &[u16]) -> Vec<[f32; 3]> {
    all.chunks_exact(4).map(|c| [c[0], c[1], c[2]].map(|v| v as f32 / 65535.0)).collect()
}

/// What colours are to be shown as, for a grid of them.
pub struct Table {
    /// As the screen has them, and how far off the device is.
    colours: Vec<[f32; 4]>,
    /// The image's numbers are amounts of light, so the grid's are not.
    linear: bool,
}

impl Table {
    fn look_up(&self, rgb: [f32; 3]) -> [f32; 3] {
        let at = rgb.map(|v| {
            let v = v.clamp(0.0, 1.0);
            let v = if self.linear { v.powf(1.0 / GAMMA) } else { v } * (SIDE - 1) as f32;
            let i = (v as usize).min(SIDE - 2);
            (i, v - i as f32)
        });
        // Of the cube it is in, the corners between the nearest and the
        // furthest one: along its longest way first, along its shortest last.
        let strides = [SIDE * SIDE, SIDE, 1];
        let mut order = [0, 1, 2];
        order.sort_by(|a, b| at[*b].1.total_cmp(&at[*a].1));
        let mut corner = at[0].0 * strides[0] + at[1].0 * strides[1] + at[2].0;
        let mut out = self.colours[corner].map(|v| v * (1.0 - at[order[0]].1));
        for (n, axis) in order.into_iter().enumerate() {
            corner += strides[axis];
            let share = at[axis].1 - order.get(n + 1).map_or(0.0, |next| at[*next].1);
            for (o, v) in out.iter_mut().zip(self.colours[corner]) {
                *o += v * share;
            }
        }
        if out[3] > OFF { [MARK; 3] } else { [out[0], out[1], out[2]] }
    }

    /// Show pixels (premultiplied) as the device would.
    fn floats(&self, px: &mut [Pf]) {
        // Much of an image is one colour after the same.
        let mut last = ([0.0; 4], [0.0; 4]);
        for p in px.iter_mut().filter(|p| p[3] > 0.0) {
            if *p != last.0 {
                let [r, g, b] = self.look_up([p[0] / p[3], p[1] / p[3], p[2] / p[3]]);
                last = (*p, [r * p[3], g * p[3], b * p[3], p[3]]);
            }
            *p = last.1;
        }
    }
}

/// How an image's colours get to the screen.
#[derive(Clone)]
pub enum Way {
    Straight(Converter),
    Proof(Arc<Table>),
}

impl Way {
    /// None if the numbers can go as they are.
    pub fn find(space: &ColorSpace, screen: &ColorSpace, proof: Option<&Proof>) -> Option<Way> {
        if let Some(proof) = proof {
            match proof.table(space, screen) {
                Ok(table) => return Some(Way::Proof(Arc::new(table))),
                Err(e) => log::warn!("the proof cannot be shown: {e}"),
            }
        }
        space.converter_to(screen).map(Way::Straight)
    }

    pub fn floats(&self, px: &mut [Pf]) {
        match self {
            Way::Straight(convert) => convert.floats(px),
            Way::Proof(table) => table.floats(px),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(settings: &ProofSettings, device: Device, space: Standard, screen: Standard) -> Table {
        let proof = Proof(Arc::new((settings.clone(), device)));
        proof.table(&ColorSpace::standard(space), &ColorSpace::standard(screen)).unwrap()
    }

    fn off(a: [f32; 3], b: [f32; 3]) -> f32 {
        (0..3).map(|i| (a[i] - b[i]).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn a_device_that_shows_all_there_is_changes_nothing() {
        let settings = ProofSettings { mark: true, ..ProofSettings::default() };
        for space in [Standard::Srgb, Standard::LinearSrgb] {
            let t = table(&settings, Device::standard(Standard::DisplayP3), space, space);
            for c in [[0.0; 3], [1.0; 3], [0.3, 0.6, 0.1], [0.9, 0.2, 0.55], [1.0, 0.0, 0.0], [0.02, 0.5, 0.97], [0.26, 0.26, 0.26]] {
                assert!(off(t.look_up(c), c) < 0.012, "{space:?} {c:?} {:?}", t.look_up(c));
            }
        }
    }

    #[test]
    fn what_a_device_has_not_got_is_marked() {
        let mut settings = ProofSettings { mark: true, ..ProofSettings::default() };
        let t = table(&settings, Device::standard(Standard::Srgb), Standard::DisplayP3, Standard::DisplayP3);
        assert_eq!(t.look_up([0.0, 1.0, 0.0]), [MARK; 3]);
        assert!(off(t.look_up([0.5, 0.6, 0.55]), [0.5, 0.6, 0.55]) < 0.012);
        settings.mark = false;
        let t = table(&settings, Device::standard(Standard::Srgb), Standard::DisplayP3, Standard::DisplayP3);
        // sRGB's green is duller than Display P3's.
        let [r, g, b] = t.look_up([0.0, 1.0, 0.0]);
        assert!(r > 0.3 && g < 1.0 && b > 0.2, "{r} {g} {b}");
        // Clear pixels stay clear, and half clear ones half.
        let mut px = [[0.0; 4], [0.2, 0.3, 0.25, 0.5]];
        t.floats(&mut px);
        assert!(px[0] == [0.0; 4] && px[1][3] == 0.5 && (px[1][1] - 0.3).abs() < 0.01);
    }

    #[test]
    fn what_is_no_profile_is_refused() {
        assert!(Device::read(b"nothing of the kind").is_err());
        let gone = ProofSettings { on: true, profile: Some(PathBuf::from("/no/such.icc")), ..ProofSettings::default() };
        assert_eq!(gone.device().name, "sRGB");
        assert!(gone.proof().is_some() && ProofSettings::default().proof().is_none());
    }
}
