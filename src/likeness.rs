//! Giving one picture the colours of another: how its colours lie about
//! their middle, in lightness and hue, is turned and stretched to how those
//! of the other lie.

use crate::color::{Pf, linear_to_srgb, oklab_to_rgb, rgb_to_oklab, srgb_to_linear};
use crate::colorspace::ColorSpace;
use crate::selection::Selection;
use crate::tiles::{TILE, TileLayer};
use serde::{Deserialize, Serialize};

type Matrix = [[f32; 3]; 3];

const ONE: Matrix = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// The most that differences between colours are made larger, past which
/// it is mostly noise that grows.
const MOST: f32 = 4.0;

/// About so many pixels of a picture are looked at.
const LOOKS: i64 = 200_000;

/// The middle of a picture's colours, and how they spread about it, which
/// way more and which way less.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cast {
    middle: [f32; 3],
    spread: Matrix,
}

impl Cast {
    /// Of a picture in the colour space `own`, or the selected part of it,
    /// for an image in `space`. None if there is nothing there.
    pub fn of(picture: &TileLayer, sel: Option<&Selection>, own: &ColorSpace, space: &ColorSpace) -> Option<Cast> {
        let b = picture.bounds();
        let step = ((b.width() as i64 * b.height() as i64 / LOOKS) as f64).sqrt().ceil().max(1.0) as i32;
        let mut px: Vec<Pf> = Vec::new();
        for y in (step / 2..b.y1).step_by(step as usize) {
            for x in (step / 2..b.x1).step_by(step as usize) {
                if x % TILE < step && picture.tile(x / TILE, y / TILE).is_none() {
                    continue;
                }
                let p = picture.get_f(x, y);
                let much = p[3] * sel.map_or(1.0, |s| s.get(x, y) as f32 / 255.0);
                if much > 0.0 {
                    px.push([p[0] / p[3], p[1] / p[3], p[2] / p[3], much]);
                }
            }
        }
        if let Some(convert) = own.converter_to(space) {
            convert.floats(&mut px);
        }
        let (mut all, mut sum, mut by) = (0.0f64, [0.0f64; 3], [[0.0f64; 3]; 3]);
        for [r, g, b, much] in px {
            let (c, much) = (to_lab([r, g, b], space.is_linear()).map(f64::from), much as f64);
            all += much;
            for i in 0..3 {
                sum[i] += c[i] * much;
                (0..3).for_each(|j| by[i][j] += c[i] * c[j] * much);
            }
        }
        if all <= 0.0 {
            return None;
        }
        let middle = sum.map(|v| v / all);
        let spread = std::array::from_fn(|i| std::array::from_fn(|j| (by[i][j] / all - middle[i] * middle[j]) as f32));
        Some(Cast { middle: middle.map(|v| v as f32), spread })
    }
}

/// The numbers of an image, which are amounts of light in a `linear` one.
fn to_lab(rgb: [f32; 3], linear: bool) -> [f32; 3] {
    let rgb = rgb.map(|v| v.clamp(0.0, 1.0));
    rgb_to_oklab(if linear { rgb.map(linear_to_srgb) } else { rgb })
}

fn times(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

/// Change how much a symmetric matrix stretches along each of its axes.
fn along_axes(mut m: Matrix, f: impl Fn(f32) -> f32) -> Matrix {
    // Jacobi's way: turn it until it is plain stretching, one pair of axes
    // after another.
    let mut axes = ONE;
    for _ in 0..12 {
        for (i, j) in [(0, 1), (0, 2), (1, 2)] {
            if m[i][j].abs() < 1e-12 {
                continue;
            }
            let angle = 0.5 * (2.0 * m[i][j]).atan2(m[j][j] - m[i][i]);
            let (sin, cos) = angle.sin_cos();
            let mut turn = ONE;
            (turn[i][i], turn[j][j], turn[i][j], turn[j][i]) = (cos, cos, sin, -sin);
            let back = transposed(&turn);
            m = times(&times(&back, &m), &turn);
            axes = times(&axes, &turn);
        }
    }
    let mut plain = [[0.0; 3]; 3];
    (0..3).for_each(|i| plain[i][i] = f(m[i][i]));
    times(&times(&axes, &plain), &transposed(&axes))
}

fn transposed(m: &Matrix) -> Matrix {
    std::array::from_fn(|i| std::array::from_fn(|j| m[j][i]))
}

/// One picture made like another.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Likeness {
    /// What the other is called; nothing if none has been picked.
    pub like: String,
    pub from: Option<Cast>,
    pub to: Option<Cast>,
    /// How far it goes, from 0 to 1.
    pub strength: f32,
    /// Only hue and how strong it is change.
    pub keep_light: bool,
}

impl Default for Likeness {
    fn default() -> Self {
        Self { like: String::new(), from: None, to: None, strength: 1.0, keep_light: false }
    }
}

impl Likeness {
    /// The change to colours of an image whose numbers are amounts of light
    /// if it is `linear`.
    pub fn recolour(&self, linear: bool) -> impl Fn([f32; 3]) -> [f32; 3] + Sync + use<> {
        let (strength, keep_light) = (self.strength.clamp(0.0, 1.0), self.keep_light);
        let (by, from, to) = match (&self.from, &self.to) {
            (Some(from), Some(to)) => {
                // Of all the ways from one spread to the other, the one that
                // moves colours the least.
                // A little is added to both, or a picture of one colour would
                // have no spread to stretch.
                let (mut own, mut other) = (from.spread, to.spread);
                (0..3).for_each(|i| (own[i][i], other[i][i]) = (own[i][i] + 1e-6, other[i][i] + 1e-6));
                let root = along_axes(own, |v| v.max(1e-7).sqrt());
                let back = along_axes(own, |v| v.max(1e-7).sqrt().recip());
                let middle = along_axes(times(&times(&root, &other), &root), |v| v.max(0.0).sqrt());
                let by = along_axes(times(&times(&back, &middle), &back), |v| v.clamp(0.0, MOST));
                (by, from.middle, to.middle)
            }
            _ => (ONE, [0.0; 3], [0.0; 3]),
        };
        move |rgb| {
            let lab = to_lab(rgb, linear);
            let off: [f32; 3] = std::array::from_fn(|i| lab[i] - from[i]);
            let mut new: [f32; 3] = std::array::from_fn(|i| to[i] + (0..3).map(|j| by[i][j] * off[j]).sum::<f32>());
            if keep_light {
                new[0] = lab[0];
            }
            let new = oklab_to_rgb(new);
            let new = if linear { new.map(srgb_to_linear) } else { new };
            std::array::from_fn(|c| rgb[c] + (new[c] - rgb[c]) * strength)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;
    use crate::colorspace::Standard;

    fn srgb() -> ColorSpace {
        ColorSpace::srgb()
    }

    /// A picture with colours about one, more apart in some ways than others.
    fn picture(base: [f32; 3], apart: f32) -> TileLayer {
        let mut out = TileLayer::new(90, 70);
        for i in 0..90 * 70 {
            let (x, y) = (i % 90, i / 90);
            let wave = |n: f32| ((x as f32 * n).sin() + (y as f32 * n * 0.7).cos()) * apart;
            out.put(x, y, Rgba::rgb(base[0] + wave(0.3), base[1] + wave(0.31), base[2] + wave(0.5) * 0.5).to_px());
        }
        out
    }

    fn near(a: &Cast, b: &Cast, off: f32) -> bool {
        (0..3).all(|i| (a.middle[i] - b.middle[i]).abs() < off && (0..3).all(|j| (a.spread[i][j] - b.spread[i][j]).abs() < off))
    }

    #[test]
    fn a_picture_gets_the_colours_of_another() {
        let (a, b) = (picture([0.3, 0.5, 0.7], 0.06), picture([0.7, 0.45, 0.3], 0.1));
        let (from, to) = (Cast::of(&a, None, &srgb(), &srgb()).unwrap(), Cast::of(&b, None, &srgb(), &srgb()).unwrap());
        assert!(!near(&from, &to, 0.01));
        let like = Likeness { from: Some(from), to: Some(to), ..Default::default() };
        let effect = crate::filters::Effect::Likeness(like.clone());
        let out = effect.apply(&a, &srgb(), None);
        assert!(near(&Cast::of(&out, None, &srgb(), &srgb()).unwrap(), &to, 0.002));
        // Half way is half way, and with its own light it is as light as it was.
        let c = [0.3, 0.5, 0.7];
        let (all, half) = (like.recolour(false)(c), Likeness { strength: 0.5, ..like.clone() }.recolour(false)(c));
        assert!((0..3).all(|i| (half[i] - (c[i] + all[i]) / 2.0).abs() < 1e-5));
        let own = Likeness { keep_light: true, ..like }.recolour(false)(c);
        assert!((rgb_to_oklab(own)[0] - rgb_to_oklab(c)[0]).abs() < 0.01);
    }

    #[test]
    fn an_image_in_light_comes_out_the_same() {
        let linear = ColorSpace::standard(Standard::LinearSrgb);
        let (a, b) = (picture([0.3, 0.5, 0.7], 0.06), picture([0.7, 0.45, 0.3], 0.1));
        let of = |p: &TileLayer, space: &ColorSpace| Cast::of(p, None, &srgb(), space);
        let like = |space: &ColorSpace| Likeness { from: of(&a, space), to: of(&b, space), ..Default::default() };
        let plain = like(&srgb()).recolour(false)([0.35, 0.5, 0.65]);
        let light = like(&linear).recolour(true)([0.35, 0.5, 0.65].map(srgb_to_linear)).map(linear_to_srgb);
        assert!((0..3).all(|i| (plain[i] - light[i]).abs() < 0.005), "{plain:?} {light:?}");
    }

    #[test]
    fn one_like_itself_or_like_none_stays_as_it_is() {
        let a = picture([0.3, 0.5, 0.7], 0.06);
        let own = Cast::of(&a, None, &srgb(), &srgb());
        for like in [Likeness { from: own, to: own, ..Default::default() }, Likeness::default()] {
            for c in [[0.3, 0.5, 0.7], [0.1, 0.9, 0.4], [0.0; 3], [1.0; 3]] {
                let got = like.recolour(false)(c);
                assert!((0..3).all(|i| (got[i] - c[i]).abs() < 0.004), "{c:?} {got:?}");
            }
        }
    }

    #[test]
    fn flat_pictures_and_empty_ones_do_no_harm() {
        let mut flat = TileLayer::new(64, 64);
        assert!(Cast::of(&flat, None, &srgb(), &srgb()).is_none());
        flat.fill(Rgba::rgb(0.5, 0.5, 0.5).to_px());
        let (from, to) = (Cast::of(&flat, None, &srgb(), &srgb()), Cast::of(&picture([0.7, 0.45, 0.3], 0.1), None, &srgb(), &srgb()));
        let got = Likeness { from, to, ..Default::default() }.recolour(false)([0.5; 3]);
        assert!((0..3).all(|i| (got[i] - [0.7, 0.45, 0.3][i]).abs() < 0.05), "{got:?}");
        let got = Likeness { from: to, to: from, ..Default::default() }.recolour(false)([0.8, 0.55, 0.35]);
        assert!(got.iter().all(|v| (v - 0.5).abs() < 0.02), "{got:?}");
    }

    #[test]
    fn steps_and_layers_go_by_the_picture_they_are_used_on() {
        use crate::document::Document;
        use crate::filters::Effect;
        use crate::routine::Step;
        let (a, b, c) = (picture([0.3, 0.5, 0.7], 0.06), picture([0.7, 0.45, 0.3], 0.1), picture([0.5, 0.3, 0.3], 0.05));
        let of = |p: &TileLayer| Cast::of(p, None, &srgb(), &srgb());
        let effect = Effect::Likeness(Likeness { like: "b".into(), from: of(&a), to: of(&b), ..Default::default() });
        for step in [Step::Effect(effect.clone()), Step::Adjust(effect)] {
            let mut doc = Document::new(1, "t", 90, 70, None);
            doc.state.layers[0].pixels = c.clone();
            step.play(&mut doc).unwrap();
            let out = crate::composite::flatten_to_layer(doc.source());
            assert!(near(&of(&out).unwrap(), &of(&b).unwrap(), 0.004), "{}", step.name());
        }
    }
}
