//! Colour spaces: what the red, green and blue numbers of an image mean.
//!
//! Every document works in one RGB colour space, described by an ICC
//! profile. Its pixels are stored and blended in that space, and
//! converted to the screen's space to be shown.
//!
//! The colours the tools hold are written in sRGB's terms, but not kept
//! to its range: a number below 0 or above 1 says a colour sRGB has not
//! got, so one colour can be carried between images of any space, and is
//! converted into an image's space to be painted with.

use crate::color::{Pf, Px, Rgba};
use crate::tiles::{TileData, TileLayer};
use moxcms::{
    ColorProfile, DataColorSpace, Layout, LocalizableString, ProfileText, ToneReprCurve, Transform16BitExecutor, TransformOptions,
};
use rayon::prelude::*;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

/// The colour spaces Specks can make itself. Others come embedded in files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Standard {
    Srgb,
    DisplayP3,
    AdobeRgb,
    Rec2020,
    ProPhoto,
    LinearSrgb,
}

impl Standard {
    pub const ALL: [Standard; 6] =
        [Standard::Srgb, Standard::DisplayP3, Standard::AdobeRgb, Standard::Rec2020, Standard::ProPhoto, Standard::LinearSrgb];

    pub fn name(self) -> &'static str {
        match self {
            Standard::Srgb => "sRGB",
            Standard::DisplayP3 => "Display P3",
            Standard::AdobeRgb => "Adobe RGB (1998)",
            Standard::Rec2020 => "Rec. 2020",
            Standard::ProPhoto => "ProPhoto RGB",
            Standard::LinearSrgb => "sRGB (linear light)",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Standard::Srgb => "The space of the web and of most screens and files. The safe choice.",
            Standard::DisplayP3 => "Wider than sRGB, mostly in reds and greens. What recent phones and laptops show.",
            Standard::AdobeRgb => "Wider than sRGB in greens and cyans. Common in photography and print work.",
            Standard::Rec2020 => "The very wide space of ultra-high-definition video.",
            Standard::ProPhoto => "Wider than any screen. For photographs that will be converted later.",
            Standard::LinearSrgb => "sRGB's colours with numbers proportional to light, so paint mixes the way light does.",
        }
    }

    fn index(self) -> usize {
        Standard::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }

    fn profile(self) -> ColorProfile {
        match self {
            Standard::Srgb => ColorProfile::new_srgb(),
            Standard::DisplayP3 => ColorProfile::new_display_p3(),
            Standard::AdobeRgb => ColorProfile::new_adobe_rgb(),
            Standard::Rec2020 => ColorProfile::new_bt2020(),
            Standard::ProPhoto => ColorProfile::new_pro_photo_rgb(),
            Standard::LinearSrgb => {
                let mut p = ColorProfile::new_srgb();
                // An empty curve is the identity.
                let curve = ToneReprCurve::Lut(Vec::new());
                p.red_trc = Some(curve.clone());
                p.green_trc = Some(curve.clone());
                p.blue_trc = Some(curve);
                p.cicp = None;
                p.description = Some(ProfileText::Localizable(vec![LocalizableString::new(
                    "en".to_owned(),
                    "US".to_owned(),
                    "sRGB (linear light)".to_owned(),
                )]));
                p
            }
        }
    }
}

/// Pixels handed to a transform at a time.
const CHUNK: usize = 4096;

/// A conversion of colours from one space to another. Colours the
/// destination cannot hold are clipped to the nearest it can.
#[derive(Clone)]
pub struct Converter(Arc<Transform16BitExecutor>);

impl Converter {
    fn new(from: &ColorProfile, to: &ColorProfile) -> Result<Converter, String> {
        // Floating point inside: the fixed-point paths are made for 8-bit data.
        let options = TransformOptions { prefer_fixed_point: false, ..Default::default() };
        from.create_transform_16bit(Layout::Rgba, to, Layout::Rgba, options).map(Converter).map_err(|e| e.to_string())
    }

    /// Convert straight-alpha (not premultiplied) 16-bit RGBA. Alpha is
    /// carried over unchanged.
    pub fn straight(&self, src: &[u16], dst: &mut [u16]) {
        debug_assert!(src.len() == dst.len() && src.len().is_multiple_of(4));
        if self.0.transform(src, dst).is_err() {
            dst.copy_from_slice(src);
        }
        for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
            d[3] = s[3];
        }
    }

    /// Convert one colour.
    pub fn rgba(&self, c: Rgba) -> Rgba {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16;
        let src = [q(c.r), q(c.g), q(c.b), 65535];
        let mut dst = [0u16; 4];
        self.straight(&src, &mut dst);
        Rgba { r: dst[0] as f32 / 65535.0, g: dst[1] as f32 / 65535.0, b: dst[2] as f32 / 65535.0, a: c.a }
    }

    /// Convert stored (premultiplied) pixels where they lie.
    pub fn pixels(&self, px: &mut [Px]) {
        let mut src = vec![0u16; CHUNK.min(px.len()) * 4];
        let mut dst = vec![0u16; src.len()];
        for block in px.chunks_mut(CHUNK) {
            let n = block.len() * 4;
            let mut any = false;
            for (s, p) in src.chunks_exact_mut(4).zip(block.iter()) {
                let a = p[3] as u32;
                if a == 0 {
                    s.fill(0);
                } else if a == 65535 {
                    s.copy_from_slice(p);
                    any = true;
                } else {
                    let un = |c: u16| ((c as u32 * 65535 + a / 2) / a).min(65535) as u16;
                    s.copy_from_slice(&[un(p[0]), un(p[1]), un(p[2]), 65535]);
                    any = true;
                }
            }
            if !any {
                continue;
            }
            self.straight(&src[..n], &mut dst[..n]);
            for (p, d) in block.iter_mut().zip(dst.chunks_exact(4)) {
                let a = p[3] as u32;
                if a == 65535 {
                    *p = [d[0], d[1], d[2], 65535];
                } else if a != 0 {
                    let pm = |c: u16| ((c as u32 * a + 32767) / 65535) as u16;
                    *p = [pm(d[0]), pm(d[1]), pm(d[2]), p[3]];
                }
            }
        }
    }

    /// Convert working (premultiplied, floating-point) pixels where they lie.
    pub fn floats(&self, px: &mut [Pf]) {
        let mut src = vec![0u16; CHUNK.min(px.len()) * 4];
        let mut dst = vec![0u16; src.len()];
        for block in px.chunks_mut(CHUNK) {
            let n = block.len() * 4;
            let mut any = false;
            for (s, p) in src.chunks_exact_mut(4).zip(block.iter()) {
                if p[3] <= 0.0 {
                    s.fill(0);
                    continue;
                }
                any = true;
                let k = 65535.0 / p[3];
                // `as` saturates, which clamps whatever blending overshot.
                s.copy_from_slice(&[(p[0] * k + 0.5) as u16, (p[1] * k + 0.5) as u16, (p[2] * k + 0.5) as u16, 65535]);
            }
            if !any {
                continue;
            }
            self.straight(&src[..n], &mut dst[..n]);
            for (p, d) in block.iter_mut().zip(dst.chunks_exact(4)) {
                if p[3] > 0.0 {
                    let k = p[3] / 65535.0;
                    *p = [d[0] as f32 * k, d[1] as f32 * k, d[2] as f32 * k, p[3]];
                }
            }
        }
    }

    /// A converted copy of a layer. Tiles the layer shares (a filled
    /// background is one tile repeated) are converted once and stay shared.
    pub fn layer(&self, layer: &TileLayer) -> TileLayer {
        let mut unique: HashMap<*const TileData, Arc<TileData>> = HashMap::new();
        for ty in 0..layer.tiles_high() {
            for tx in 0..layer.tiles_wide() {
                if let Some(tile) = layer.tile_arc(tx, ty) {
                    unique.entry(Arc::as_ptr(tile)).or_insert_with(|| tile.clone());
                }
            }
        }
        let sources: Vec<Arc<TileData>> = unique.into_values().collect();
        let converted: HashMap<*const TileData, Arc<TileData>> = sources
            .par_iter()
            .map(|tile| {
                let mut out = Box::new(**tile);
                self.pixels(&mut out[..]);
                (Arc::as_ptr(tile) as usize, Arc::<TileData>::from(out))
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|(key, tile)| (key as *const TileData, tile))
            .collect();
        let mut out = TileLayer::new(layer.width(), layer.height());
        for ty in 0..layer.tiles_high() {
            for tx in 0..layer.tiles_wide() {
                if let Some(tile) = layer.tile_arc(tx, ty) {
                    out.set_tile(tx, ty, converted.get(&Arc::as_ptr(tile)).cloned());
                }
            }
        }
        out
    }
}

/// A tone curve: how a channel's number becomes an amount of light.
#[derive(Clone, Debug)]
enum Curve {
    /// `(a·x + b)^g + e` from `d` up, and `c·x + f` below it.
    Formula { g: f64, a: f64, b: f64, c: f64, d: f64, e: f64, f: f64 },
    /// Samples at equal steps from 0 to 1.
    Table(Vec<f64>),
}

impl Curve {
    fn of(trc: &ToneReprCurve) -> Option<Curve> {
        let formula = |g: f64, a: f64, b: f64, c: f64, d: f64, e: f64, f: f64| {
            (g > 0.0 && a != 0.0 && [g, a, b, c, d, e, f].iter().all(|v| v.is_finite())).then_some(Curve::Formula { g, a, b, c, d, e, f })
        };
        match trc {
            ToneReprCurve::Lut(table) => match table.len() {
                // No samples is the straight line; one is a plain gamma.
                0 => formula(1.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0),
                1 => formula(table[0] as f64 / 256.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0),
                _ => Some(Curve::Table(table.iter().map(|&v| v as f64 / 65535.0).collect())),
            },
            // The five kinds of formula an ICC profile can give.
            ToneReprCurve::Parametric(p) => match p.iter().map(|&v| v as f64).collect::<Vec<_>>()[..] {
                [g] => formula(g, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0),
                [g, a, b] => formula(g, a, b, 0.0, -b / a, 0.0, 0.0),
                [g, a, b, c] => formula(g, a, b, 0.0, -b / a, c, c),
                [g, a, b, c, d] => formula(g, a, b, c, d, 0.0, 0.0),
                [g, a, b, c, d, e, f] => formula(g, a, b, c, d, e, f),
                _ => None,
            },
        }
    }

    /// The light a number stands for. Below zero the curve is mirrored,
    /// and above one a formula simply goes on; a table stops at its ends.
    fn light(&self, x: f64) -> f64 {
        if x < 0.0 {
            return -self.light(-x);
        }
        match self {
            Curve::Formula { g, a, b, c, d, e, f } => {
                if x >= *d {
                    (a * x + b).max(0.0).powf(*g) + e
                } else {
                    c * x + f
                }
            }
            Curve::Table(table) => {
                let at = x.min(1.0) * (table.len() - 1) as f64;
                let i = (at as usize).min(table.len() - 2);
                table[i] + (table[i + 1] - table[i]) * (at - i as f64)
            }
        }
    }

    /// The number that stands for an amount of light: [`Self::light`] backwards.
    fn number(&self, y: f64) -> f64 {
        if y < 0.0 {
            return -self.number(-y);
        }
        match self {
            Curve::Formula { g, a, b, c, d, e, f } => {
                let join = (a * d + b).max(0.0).powf(*g) + e;
                if y >= join {
                    ((y - e).max(0.0).powf(1.0 / g) - b) / a
                } else if *c != 0.0 {
                    (y - f) / c
                } else {
                    *d
                }
            }
            Curve::Table(_) => {
                // The samples rise, so the place is found by halving.
                let (mut lo, mut hi) = (0.0f64, 1.0f64);
                for _ in 0..40 {
                    let mid = (lo + hi) * 0.5;
                    if self.light(mid) < y { lo = mid } else { hi = mid }
                }
                (lo + hi) * 0.5
            }
        }
    }
}

type Matrix = [[f64; 3]; 3];

fn times(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

fn inverse(m: &Matrix) -> Option<Matrix> {
    let cofactor = |i: usize, j: usize| {
        let (r0, r1, c0, c1) = ((i + 1) % 3, (i + 2) % 3, (j + 1) % 3, (j + 2) % 3);
        m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0]
    };
    let det: f64 = (0..3).map(|j| m[0][j] * cofactor(0, j)).sum();
    (det.abs() > 1e-12).then(|| std::array::from_fn(|i| std::array::from_fn(|j| cofactor(j, i) / det)))
}

/// A profile as three primaries and three curves, if that is all it is:
/// the matrix takes light in its primaries to the profile connection space.
fn primaries(profile: &ColorProfile) -> Option<([Curve; 3], Matrix)> {
    let tables = [
        &profile.lut_a_to_b_perceptual,
        &profile.lut_a_to_b_colorimetric,
        &profile.lut_a_to_b_saturation,
        &profile.lut_b_to_a_perceptual,
        &profile.lut_b_to_a_colorimetric,
        &profile.lut_b_to_a_saturation,
    ];
    if tables.iter().any(|t| t.is_some()) {
        return None;
    }
    let curve = |trc: &Option<ToneReprCurve>| trc.as_ref().and_then(Curve::of);
    let curves = [curve(&profile.red_trc)?, curve(&profile.green_trc)?, curve(&profile.blue_trc)?];
    let (r, g, b) = (profile.red_colorant, profile.green_colorant, profile.blue_colorant);
    Some((curves, [[r.x, g.x, b.x], [r.y, g.y, b.y], [r.z, g.z, b.z]]))
}

/// A conversion of single colours that does not stop at the edge of
/// the destination: what it cannot hold comes out below 0 or above 1.
/// Only profiles that are three primaries and their curves can be
/// followed out there; others clip, as a [`Converter`] does.
#[derive(Clone)]
struct Wide {
    light: [Curve; 3],
    matrix: Matrix,
    number: [Curve; 3],
}

impl Wide {
    fn new(from: &ColorProfile, to: &ColorProfile) -> Option<Wide> {
        let (light, out) = primaries(from)?;
        let (number, back) = primaries(to)?;
        Some(Wide { light, matrix: times(&inverse(&back)?, &out), number })
    }

    fn rgba(&self, c: Rgba) -> Option<Rgba> {
        let light: [f64; 3] = std::array::from_fn(|i| self.light[i].light([c.r, c.g, c.b][i] as f64));
        let out: [f32; 3] =
            std::array::from_fn(|i| self.number[i].number((0..3).map(|k| self.matrix[i][k] * light[k]).sum::<f64>()) as f32);
        out.iter().all(|v| v.is_finite()).then_some(Rgba { r: out[0], g: out[1], b: out[2], a: c.a })
    }
}

struct Inner {
    name: String,
    standard: Option<Standard>,
    profile: ColorProfile,
    /// The profile as it goes into files.
    icc: Vec<u8>,
    to_srgb: Option<Converter>,
    from_srgb: Option<Converter>,
    /// The same for single colours, beyond either space's range.
    wide_to_srgb: Option<Wide>,
    wide_from_srgb: Option<Wide>,
    linear: bool,
}

/// An RGB colour space. Cheap to clone and to compare.
#[derive(Clone)]
pub struct ColorSpace(Arc<Inner>);

impl std::fmt::Debug for ColorSpace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ColorSpace({})", self.0.name)
    }
}

impl PartialEq for ColorSpace {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || (self.0.standard.is_some() && self.0.standard == other.0.standard) || self.0.icc == other.0.icc
    }
}

impl Default for ColorSpace {
    fn default() -> Self {
        Self::srgb()
    }
}

/// How far apart, in 16-bit steps of linear light, two profiles may put a
/// colour and still count as the same space. Profiles of one space differ
/// by a few steps in how their numbers were rounded; different spaces
/// differ by hundreds.
const SAME: i32 = 40;

impl ColorSpace {
    pub fn srgb() -> ColorSpace {
        Self::standard(Standard::Srgb)
    }

    /// Which of those Specks can make it is, if one.
    pub fn known(&self) -> Option<Standard> {
        self.0.standard
    }

    pub fn standard(standard: Standard) -> ColorSpace {
        static MADE: [OnceLock<ColorSpace>; 6] = [const { OnceLock::new() }; 6];
        MADE[standard.index()]
            .get_or_init(|| {
                let profile = standard.profile();
                let srgb = ColorProfile::new_srgb();
                let plain = standard == Standard::Srgb;
                // These are profiles this program builds, between which
                // conversion always exists.
                let convert = |from: &ColorProfile, to: &ColorProfile| if plain { None } else { Converter::new(from, to).ok() };
                ColorSpace(Arc::new(Inner {
                    name: standard.name().to_owned(),
                    standard: Some(standard),
                    icc: conforming(profile.encode().unwrap_or_default()),
                    to_srgb: convert(&profile, &srgb),
                    from_srgb: convert(&srgb, &profile),
                    wide_to_srgb: if plain { None } else { Wide::new(&profile, &srgb) },
                    wide_from_srgb: if plain { None } else { Wide::new(&srgb, &profile) },
                    linear: standard == Standard::LinearSrgb,
                    profile,
                }))
            })
            .clone()
    }

    /// The space an ICC profile describes: one of the standard ones if it
    /// behaves as they do, else a space of its own. Fails for profiles
    /// that are not RGB or cannot be converted both to and from.
    pub fn from_icc(icc: &[u8]) -> Result<ColorSpace, String> {
        let profile = ColorProfile::new_from_slice(icc).map_err(|e| format!("unreadable colour profile ({e})"))?;
        if profile.color_space != DataColorSpace::Rgb {
            return Err(format!("its colour profile is for {:?} data, not RGB", profile.color_space));
        }
        if let Some(standard) = recognise(&profile) {
            return Ok(Self::standard(standard));
        }
        let srgb = ColorProfile::new_srgb();
        let name = profile_name(&profile).unwrap_or_else(|| "Embedded profile".to_owned());
        let to_srgb = Converter::new(&profile, &srgb).map_err(|e| format!("its colour profile “{name}” cannot be used ({e})"))?;
        let from_srgb =
            Converter::new(&srgb, &profile).map_err(|e| format!("its colour profile “{name}” only describes a device ({e})"))?;
        // Middle grey comes out much lighter from a linear space.
        let linear = to_srgb.rgba(Rgba::rgb(0.1, 0.1, 0.1)).g > 0.25;
        Ok(ColorSpace(Arc::new(Inner {
            name,
            standard: None,
            wide_to_srgb: Wide::new(&profile, &srgb),
            wide_from_srgb: Wide::new(&srgb, &profile),
            profile,
            icc: icc.to_vec(),
            to_srgb: Some(to_srgb),
            from_srgb: Some(from_srgb),
            linear,
        })))
    }

    pub fn name(&self) -> &str {
        &self.0.name
    }

    pub fn is_srgb(&self) -> bool {
        self.0.standard == Some(Standard::Srgb)
    }

    pub fn as_standard(&self) -> Option<Standard> {
        self.0.standard
    }

    pub(crate) fn profile(&self) -> &ColorProfile {
        &self.0.profile
    }

    /// The ICC profile to put in files.
    pub fn icc(&self) -> &[u8] {
        &self.0.icc
    }

    /// Numbers proportional to light: too coarse in the shadows for 8 bits.
    pub fn is_linear(&self) -> bool {
        self.0.linear
    }

    /// The space of the same colours whose numbers are amounts of light. None
    /// if its profile does not say how to get there.
    pub fn in_light(&self) -> Option<ColorSpace> {
        if self.is_linear() {
            return Some(self.clone());
        }
        if self.is_srgb() {
            return Some(Self::standard(Standard::LinearSrgb));
        }
        let mut profile = self.0.profile.clone();
        if profile.lut_a_to_b_perceptual.is_some() || profile.lut_a_to_b_colorimetric.is_some() || !profile.is_matrix_shaper() {
            return None;
        }
        let curve = Some(ToneReprCurve::Lut(Vec::new()));
        (profile.red_trc, profile.green_trc, profile.blue_trc) = (curve.clone(), curve.clone(), curve);
        profile.cicp = None;
        let name = LocalizableString::new("en".to_owned(), "US".to_owned(), format!("{} (linear light)", self.name()));
        profile.description = Some(ProfileText::Localizable(vec![name]));
        Self::from_icc(&conforming(profile.encode().ok()?)).ok()
    }

    /// The space of the same colours whose numbers go by how light a colour
    /// looks, for one whose numbers are amounts of light.
    pub fn in_looks(&self) -> Option<ColorSpace> {
        if !self.is_linear() {
            return Some(self.clone());
        }
        if self.as_standard() == Some(Standard::LinearSrgb) {
            return Some(Self::srgb());
        }
        let mut profile = self.0.profile.clone();
        let usual = Standard::Srgb.profile();
        (profile.red_trc, profile.green_trc, profile.blue_trc) = (usual.red_trc, usual.green_trc, usual.blue_trc);
        profile.cicp = None;
        let name = self.name().trim_end_matches(" (linear light)");
        let name = LocalizableString::new("en".to_owned(), "US".to_owned(), name.to_owned());
        profile.description = Some(ProfileText::Localizable(vec![name]));
        Self::from_icc(&conforming(profile.encode().ok()?)).ok()
    }

    /// The conversion for showing this space's pixels; none for sRGB itself.
    pub fn to_srgb(&self) -> Option<&Converter> {
        self.0.to_srgb.as_ref()
    }

    /// The conversion for bringing sRGB pixels into this space.
    pub fn srgb_in(&self) -> Option<&Converter> {
        self.0.from_srgb.as_ref()
    }

    /// A colour of this space in sRGB's terms: with numbers below 0 or
    /// above 1 if sRGB has no such colour (see the top of this file).
    pub fn color_to_srgb(&self, c: Rgba) -> Rgba {
        if self.is_srgb() {
            return c;
        }
        let wide = self.0.wide_to_srgb.as_ref().and_then(|k| k.rgba(c));
        wide.or_else(|| self.to_srgb().map(|k| k.rgba(c))).unwrap_or(c)
    }

    /// A colour given in sRGB's terms as this space writes it: the
    /// nearest it has, if it has not got that one.
    pub fn color_from_srgb(&self, c: Rgba) -> Rgba {
        let c = if self.is_srgb() {
            c
        } else {
            let wide = self.0.wide_from_srgb.as_ref().and_then(|k| k.rgba(c));
            wide.or_else(|| self.srgb_in().map(|k| k.rgba(c))).unwrap_or(c)
        };
        Rgba { r: c.r.clamp(0.0, 1.0), g: c.g.clamp(0.0, 1.0), b: c.b.clamp(0.0, 1.0), a: c.a }
    }

    /// The space the colour pickers work in for an image in this one: the
    /// same colours, but never with numbers proportional to light, which
    /// would squeeze every dark colour into a corner of them.
    pub fn for_picking(&self) -> ColorSpace {
        if self.is_linear() { ColorSpace::srgb() } else { self.clone() }
    }

    /// The conversion from this space to another; none if they are the same.
    pub fn converter_to(&self, other: &ColorSpace) -> Option<Converter> {
        if self == other {
            return None;
        }
        if other.is_srgb() {
            return self.0.to_srgb.clone();
        }
        if self.is_srgb() {
            return other.0.from_srgb.clone();
        }
        Converter::new(&self.0.profile, &other.0.profile).ok()
    }
}

/// A one-off conversion to sRGB for pixels whose profile cannot serve as
/// a working space (a scanner's, say). Returns the profile's name too.
pub fn import_to_srgb(icc: &[u8]) -> Option<(Converter, String)> {
    let profile = ColorProfile::new_from_slice(icc).ok()?;
    if profile.color_space != DataColorSpace::Rgb {
        return None;
    }
    let name = profile_name(&profile).unwrap_or_else(|| "its embedded profile".to_owned());
    Some((Converter::new(&profile, &ColorProfile::new_srgb()).ok()?, name))
}

pub(crate) fn profile_name(profile: &ColorProfile) -> Option<String> {
    let text = match profile.description.as_ref()? {
        ProfileText::PlainString(s) => s.clone(),
        ProfileText::Localizable(all) => all.iter().find(|l| l.language == "en").or(all.first())?.value.clone(),
        ProfileText::Description(d) => {
            if d.ascii_string.trim().is_empty() {
                d.unicode_string.clone()
            } else {
                d.ascii_string.clone()
            }
        }
    };
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.chars().take(60).collect())
}

/// Where a profile puts a spread of colours, in a linear space wide
/// enough to hold them all. Two profiles that agree here are the same
/// space for every purpose, however differently they are written down.
fn fingerprint(profile: &ColorProfile) -> Option<Vec<u16>> {
    let mut wide = ColorProfile::new_pro_photo_rgb();
    let linear = ToneReprCurve::Lut(Vec::new());
    wide.red_trc = Some(linear.clone());
    wide.green_trc = Some(linear.clone());
    wide.blue_trc = Some(linear);
    let convert = Converter::new(profile, &wide).ok()?;
    const STEPS: [u16; 6] = [0, 6554, 16384, 32768, 49151, 65535];
    let mut src = Vec::with_capacity(STEPS.len().pow(3) * 4);
    for r in STEPS {
        for g in STEPS {
            for b in STEPS {
                src.extend_from_slice(&[r, g, b, 65535]);
            }
        }
    }
    let mut dst = vec![0u16; src.len()];
    convert.straight(&src, &mut dst);
    Some(dst)
}

/// A profile as the ICC specification asks for it: every tag starting on a
/// multiple of four bytes, the whole a multiple of four long, and the
/// illuminant in its header the D50 the specification spells out. The
/// encoder leaves tags wherever they fall and rounds D50 its own way;
/// readers built on libpng answer a version 4 profile of an odd length by
/// ignoring it, and complain of the other. Anything that cannot be
/// followed is given back as it came.
fn conforming(icc: Vec<u8>) -> Vec<u8> {
    const HEAD: usize = 128;
    /// D50 as the specification writes it: 0.9642, 1, 0.8249.
    const D50: [u32; 3] = [0x0000_f6d6, 0x0001_0000, 0x0000_d32d];
    fn word(icc: &[u8], at: usize) -> Option<usize> {
        icc.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
    }
    let Some(count) = word(&icc, HEAD) else { return icc };
    let Some(table) = count.checked_mul(12).map(|n| HEAD + 4 + n).filter(|end| *end <= icc.len()) else { return icc };
    let mut out = icc[..table].to_vec();
    // Tags may share their data: each stretch of it is written once.
    let mut moved: Vec<((usize, usize), usize)> = Vec::new();
    for entry in (HEAD + 4..table).step_by(12) {
        let (Some(start), Some(len)) = (word(&icc, entry + 4), word(&icc, entry + 8)) else { return icc };
        let Some(data) = start.checked_add(len).and_then(|end| icc.get(start..end)) else { return icc };
        let at = match moved.iter().find(|(old, _)| *old == (start, len)) {
            Some((_, at)) => *at,
            None => {
                out.resize(out.len().next_multiple_of(4), 0);
                moved.push(((start, len), out.len()));
                out.extend_from_slice(data);
                moved[moved.len() - 1].1
            }
        };
        out[entry + 4..entry + 8].copy_from_slice(&(at as u32).to_be_bytes());
    }
    out.resize(out.len().next_multiple_of(4), 0);
    let len = out.len() as u32;
    out[..4].copy_from_slice(&len.to_be_bytes());
    // A checksum of the old layout would be wrong for this one; none is allowed.
    out[84..100].fill(0);
    // An illuminant that is D50 but for its last digits is written as D50.
    let is_d50 = (0..3).all(|i| word(&out, 68 + i * 4).is_some_and(|v| (v as i64 - D50[i] as i64).abs() < 64));
    if is_d50 {
        for (i, v) in D50.iter().enumerate() {
            out[68 + i * 4..72 + i * 4].copy_from_slice(&v.to_be_bytes());
        }
    }
    out
}

/// The standard space a profile amounts to, if any.
fn recognise(profile: &ColorProfile) -> Option<Standard> {
    static KNOWN: OnceLock<Vec<(Standard, Vec<u16>)>> = OnceLock::new();
    let known = KNOWN.get_or_init(|| Standard::ALL.iter().filter_map(|s| Some((*s, fingerprint(&s.profile())?))).collect());
    let print = fingerprint(profile)?;
    known.iter().find(|(_, k)| k.iter().zip(&print).all(|(a, b)| (*a as i32 - *b as i32).abs() <= SAME)).map(|(s, _)| *s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiles::IRect;

    fn close(a: Rgba, b: Rgba, tolerance: f32) -> bool {
        (a.r - b.r).abs() <= tolerance && (a.g - b.g).abs() <= tolerance && (a.b - b.b).abs() <= tolerance
    }

    #[test]
    fn the_profiles_written_are_laid_out_as_icc_asks() {
        let word = |icc: &[u8], at: usize| u32::from_be_bytes([icc[at], icc[at + 1], icc[at + 2], icc[at + 3]]) as usize;
        for standard in Standard::ALL {
            let space = ColorSpace::standard(standard);
            let icc = space.icc();
            assert_eq!(icc.len() % 4, 0, "{standard:?} is {} bytes", icc.len());
            assert_eq!(word(icc, 0), icc.len(), "{standard:?} says how long it is");
            assert_eq!([word(icc, 68), word(icc, 72), word(icc, 76)], [0xf6d6, 0x10000, 0xd32d], "{standard:?} is told under D50");
            let count = word(icc, 128);
            assert!(count >= 9, "{standard:?} kept its tags");
            for entry in (132..132 + count * 12).step_by(12) {
                let (start, len) = (word(icc, entry + 4), word(icc, entry + 8));
                assert_eq!(start % 4, 0, "{standard:?}: a tag starts at {start}");
                assert!(start >= 132 + count * 12 && start + len <= icc.len(), "{standard:?}: a tag lies outside the profile");
            }
            // And it still reads as the space it was made for.
            let back = ColorSpace::from_icc(icc).unwrap();
            assert_eq!(back.as_standard(), Some(standard));
            assert_eq!(back.name(), standard.name());
        }
        // Laying out a second time changes nothing, and what is no profile is left be.
        let p3 = ColorSpace::standard(Standard::DisplayP3).icc().to_vec();
        assert_eq!(conforming(p3.clone()), p3);
        assert_eq!(conforming(vec![1, 2, 3]), vec![1, 2, 3]);
        let mut torn = p3.clone();
        torn.truncate(200);
        assert_eq!(conforming(torn.clone()), torn);
    }

    #[test]
    fn colours_beyond_srgb_survive_the_trip_through_it() {
        let near = |a: Rgba, b: Rgba| (a.r - b.r).abs() < 2e-3 && (a.g - b.g).abs() < 2e-3 && (a.b - b.b).abs() < 2e-3;
        let samples = [
            Rgba::rgb(1.0, 0.0, 0.0),
            Rgba::rgb(0.0, 1.0, 0.0),
            Rgba::rgb(0.0, 0.0, 1.0),
            Rgba::rgb(0.2, 0.9, 0.4),
            Rgba::rgb(0.5, 0.5, 0.5),
        ];
        for standard in Standard::ALL {
            let space = ColorSpace::standard(standard);
            for c in samples {
                // Written in sRGB's terms and read back, nothing is lost.
                let wide = space.color_to_srgb(c);
                assert!(near(space.color_from_srgb(wide), c), "{standard:?}: {c:?} by way of {wide:?}");
            }
        }
        // The red of Display P3 is one sRGB has not got: it takes numbers
        // outside sRGB's range to say it.
        let p3 = ColorSpace::standard(Standard::DisplayP3);
        let red = p3.color_to_srgb(Rgba::rgb(1.0, 0.0, 0.0));
        assert!(red.r > 1.05 && red.g < -0.1 && red.b < -0.05, "{red:?}");
        // Painted where it cannot be, it is the nearest there is.
        assert_eq!(ColorSpace::srgb().color_from_srgb(red), Rgba::rgb(1.0, 0.0, 0.0));
        // Colours every space has are the same by either road.
        let grey = Rgba::rgb(0.5, 0.5, 0.5);
        assert!(near(p3.color_to_srgb(grey), grey));
        // Pickers do not work in numbers proportional to light.
        assert!(ColorSpace::standard(Standard::LinearSrgb).for_picking().is_srgb());
        assert_eq!(p3.for_picking(), p3);
    }
    #[test]
    fn srgb_needs_no_conversion_and_the_others_round_trip() {
        let srgb = ColorSpace::srgb();
        assert!(srgb.is_srgb() && srgb.to_srgb().is_none() && srgb.srgb_in().is_none());
        assert_eq!(srgb, ColorSpace::default());
        let colours = [
            Rgba::rgb(1.0, 0.0, 0.0),
            Rgba::rgb(0.2, 0.7, 0.4),
            Rgba::rgb(0.02, 0.02, 0.05),
            Rgba::WHITE,
            Rgba::BLACK,
            Rgba::rgb(0.5, 0.5, 0.5),
        ];
        for standard in Standard::ALL {
            let space = ColorSpace::standard(standard);
            assert_eq!(space.as_standard(), Some(standard));
            assert_eq!(space.name(), standard.name());
            assert_eq!(space.is_srgb(), standard == Standard::Srgb);
            assert_eq!(space.is_linear(), standard == Standard::LinearSrgb);
            for c in colours {
                // Every one of these spaces holds all of sRGB.
                let back = space.color_to_srgb(space.color_from_srgb(c));
                assert!(close(back, c, 1e-3), "{standard:?}: {c:?} came back as {back:?}");
            }
            // White and black are the same in all of them.
            assert!(close(space.color_from_srgb(Rgba::WHITE), Rgba::WHITE, 2e-4), "{standard:?}");
            assert!(close(space.color_from_srgb(Rgba::BLACK), Rgba::BLACK, 2e-4), "{standard:?}");
        }
    }

    #[test]
    fn conversions_give_the_published_numbers() {
        // sRGB red in Display P3, as given by the CSS Color 4 sample code.
        let p3 = ColorSpace::standard(Standard::DisplayP3).color_from_srgb(Rgba::rgb(1.0, 0.0, 0.0));
        assert!(close(p3, Rgba::rgb(0.9175, 0.2003, 0.1386), 2e-3), "{p3:?}");
        // Mid grey in linear light: the sRGB transfer function at 0.5.
        let linear = ColorSpace::standard(Standard::LinearSrgb).color_from_srgb(Rgba::rgb(0.5, 0.5, 0.5));
        assert!(close(linear, Rgba::rgb(0.21404, 0.21404, 0.21404), 2e-4), "{linear:?}");
        // Adobe RGB's green is far outside sRGB: as pixels it clips to
        // sRGB's, and as a colour it is written with numbers below zero.
        let adobe = ColorSpace::standard(Standard::AdobeRgb);
        let clipped = adobe.to_srgb().unwrap().rgba(Rgba::rgb(0.0, 1.0, 0.0));
        assert!(close(clipped, Rgba::rgb(0.0, 1.0, 0.0), 1e-3), "{clipped:?}");
        let beyond = adobe.color_to_srgb(Rgba::rgb(0.0, 1.0, 0.0));
        assert!(close(beyond, Rgba::rgb(-0.6642, 1.0, -0.2293), 2e-3), "{beyond:?}");
        // sRGB green in Adobe RGB (1998): 144, 255, 60 in the usual 8-bit tables.
        let green = adobe.color_from_srgb(Rgba::rgb(0.0, 1.0, 0.0));
        assert!(close(green, Rgba::rgb(0.5649, 1.0, 0.2344), 3e-3), "{green:?}");
        // Straight from one wide space to another, without passing through sRGB.
        let direct = adobe.converter_to(&ColorSpace::standard(Standard::Rec2020)).unwrap();
        let wide = direct.rgba(Rgba::rgb(0.0, 1.0, 0.0));
        assert!(close(wide, Rgba::rgb(0.2485, 0.9446, 0.1676), 2e-3), "{wide:?}");
        assert!(adobe.converter_to(&adobe.clone()).is_none());
    }

    #[test]
    fn profiles_are_written_read_back_and_recognised() {
        for standard in Standard::ALL {
            let made = ColorSpace::standard(standard);
            assert!(made.icc().len() > 128, "{standard:?}");
            let read = ColorSpace::from_icc(made.icc()).unwrap();
            assert_eq!(read.as_standard(), Some(standard));
            assert_eq!(read, made);
        }
        assert!(ColorSpace::from_icc(b"not a profile").is_err());
        // sRGB as another colour engine (Little CMS) writes it is still sRGB.
        assert!(ColorSpace::from_icc(include_bytes!("testdata/lcms-srgb.icc")).unwrap().is_srgb());

        // A profile that is none of them stands as its own space.
        let mut odd = ColorProfile::new_display_p3();
        odd.red_trc = Some(moxcms::curve_from_gamma(2.0));
        odd.green_trc = odd.red_trc.clone();
        odd.blue_trc = odd.red_trc.clone();
        odd.cicp = None;
        odd.description = Some(ProfileText::Localizable(vec![LocalizableString::new("en".into(), "US".into(), "Odd P3".into())]));
        let bytes = odd.encode().unwrap();
        let space = ColorSpace::from_icc(&bytes).unwrap();
        assert_eq!((space.as_standard(), space.name()), (None, "Odd P3"));
        assert_eq!(space.icc(), &bytes[..]);
        assert!(!space.is_srgb() && !space.is_linear());
        assert_eq!(space, ColorSpace::from_icc(&bytes).unwrap());
        assert_ne!(space, ColorSpace::standard(Standard::DisplayP3));
        let c = Rgba::rgb(0.3, 0.6, 0.9);
        assert!(close(space.color_to_srgb(space.color_from_srgb(c)), c, 3e-4));
        // Grey 0.5 at gamma 2 is 0.25 of full light, which sRGB writes as 0.537.
        let grey = space.color_to_srgb(Rgba::rgb(0.5, 0.5, 0.5));
        assert!(close(grey, Rgba::rgb(0.5371, 0.5371, 0.5371), 2e-3), "{grey:?}");
        assert!(import_to_srgb(&bytes).is_some_and(|(_, name)| name == "Odd P3"));

        // Grey and CMYK profiles are turned away.
        let grey = ColorProfile::new_gray_with_gamma(2.2).encode().unwrap();
        assert!(ColorSpace::from_icc(&grey).is_err());
        assert!(import_to_srgb(&grey).is_none());
    }

    #[test]
    fn premultiplied_pixels_keep_their_alpha() {
        let p3 = ColorSpace::standard(Standard::DisplayP3);
        let convert = p3.srgb_in().unwrap();
        let red = Rgba::rgb(1.0, 0.0, 0.0);
        let want = convert.rgba(red);
        let half = Rgba { a: 0.5, ..red }.to_px();
        let faint = Rgba { a: 0.01, ..red }.to_px();
        let mut px = [red.to_px(), half, [0, 0, 0, 0], faint];
        convert.pixels(&mut px);
        assert_eq!(px[0], want.to_px());
        assert_eq!(px[1][3], half[3]);
        assert!((px[1][0] as f32 / half[3] as f32 - want.r).abs() < 1e-3 && (px[1][1] as f32 / half[3] as f32 - want.g).abs() < 1e-3);
        assert_eq!(px[2], [0, 0, 0, 0]);
        assert!(px[3][3] == faint[3] && px[3].iter().take(3).all(|c| *c <= faint[3]), "still premultiplied: {:?}", px[3]);

        // The floating-point path agrees with the stored one.
        let mut pf = [red.premul(1.0), red.premul(0.5), [0.0; 4], [1.4, -0.2, 0.0, 1.0]];
        convert.floats(&mut pf);
        assert!((pf[0][0] - want.r).abs() < 1e-4 && (pf[0][1] - want.g).abs() < 1e-4 && pf[0][3] == 1.0);
        assert!((pf[1][0] - want.r * 0.5).abs() < 1e-4 && pf[1][3] == 0.5);
        assert_eq!(pf[2], [0.0; 4]);
        assert!((pf[3][0] - want.r).abs() < 1e-4, "overshoot is clamped: {:?}", pf[3]);
    }

    #[test]
    fn layers_convert_whole_and_keep_sharing_tiles() {
        let p3 = ColorSpace::standard(Standard::DisplayP3);
        let convert = p3.srgb_in().unwrap();
        let red = Rgba::rgb(1.0, 0.0, 0.0);
        let mut layer = TileLayer::new(300, 200);
        layer.fill(Rgba::rgb(0.0, 0.0, 1.0).to_px());
        layer.fill_rect(IRect::new(10, 10, 20, 20), red.to_px());
        let out = convert.layer(&layer);
        assert_eq!((out.width(), out.height()), (300, 200));
        assert_eq!(out.get(15, 15), convert.rgba(red).to_px());
        assert_eq!(out.get(299, 199), convert.rgba(Rgba::rgb(0.0, 0.0, 1.0)).to_px());
        assert_eq!(out.allocated_tiles(), layer.allocated_tiles());
        // Tiles the fill shared are shared still.
        let distinct = |l: &TileLayer| {
            let all = (0..l.tiles_high()).flat_map(|ty| (0..l.tiles_wide()).map(move |tx| (tx, ty)));
            all.filter_map(|(tx, ty)| l.tile_arc(tx, ty).map(Arc::as_ptr)).collect::<std::collections::HashSet<_>>().len()
        };
        assert_eq!(distinct(&out), distinct(&layer));
        assert!(distinct(&out) < out.allocated_tiles());
        // And back again, to within rounding.
        let back = p3.to_srgb().unwrap().layer(&out);
        let p = back.get(15, 15);
        assert!(p[0] >= 65500 && p[1] <= 40 && p[2] <= 40, "{p:?}");
        // An empty layer stays empty.
        assert!(convert.layer(&TileLayer::new(100, 100)).is_blank());
    }
}
