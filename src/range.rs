//! Selecting by colour: everywhere that has some colours, one family of
//! colours, or some of the tones.

use crate::color::{PX_ZERO, Pf, rgb_to_oklch};
use crate::selection::Selection;
use crate::tiles::{TILE, TILE_SHIFT, TileLayer, tile_index};
use rayon::prelude::*;

/// What to select.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Wanted {
    /// Colours that were picked.
    #[default]
    Picked,
    Reds,
    Yellows,
    Greens,
    Cyans,
    Blues,
    Magentas,
    Shadows,
    Middle,
    Lights,
}

impl Wanted {
    pub const ALL: [Wanted; 10] = [
        Wanted::Picked,
        Wanted::Reds,
        Wanted::Yellows,
        Wanted::Greens,
        Wanted::Cyans,
        Wanted::Blues,
        Wanted::Magentas,
        Wanted::Shadows,
        Wanted::Middle,
        Wanted::Lights,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Wanted::Picked => "Colours picked",
            Wanted::Reds => "Reds",
            Wanted::Yellows => "Yellows",
            Wanted::Greens => "Greens",
            Wanted::Cyans => "Cyans",
            Wanted::Blues => "Blues",
            Wanted::Magentas => "Magentas",
            Wanted::Shadows => "Shadows",
            Wanted::Middle => "Middle tones",
            Wanted::Lights => "Lights",
        }
    }

    /// The hue of a family of colours, in turns as OKLCH has them.
    fn hue(self) -> Option<f32> {
        let rgb = match self {
            Wanted::Reds => [1.0, 0.0, 0.0],
            Wanted::Yellows => [1.0, 1.0, 0.0],
            Wanted::Greens => [0.0, 1.0, 0.0],
            Wanted::Cyans => [0.0, 1.0, 1.0],
            Wanted::Blues => [0.0, 0.0, 1.0],
            Wanted::Magentas => [1.0, 0.0, 1.0],
            _ => return None,
        };
        Some(rgb_to_oklch(rgb)[2])
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ColourRange {
    pub wanted: Wanted,
    /// Colours to have, and colours not to, in the image's numbers.
    pub has: Vec<[f32; 3]>,
    pub not: Vec<[f32; 3]>,
    /// How unlike them a colour may be, from 0 to 1.
    pub reach: f32,
    pub invert: bool,
}

impl Default for ColourRange {
    fn default() -> Self {
        Self { wanted: Wanted::Picked, has: Vec::new(), not: Vec::new(), reach: 0.3, invert: false }
    }
}

fn smooth(from: f32, to: f32, v: f32) -> f32 {
    let t = ((v - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// A colour where distances are about what they look like.
fn place(rgb: [f32; 3]) -> [f32; 3] {
    let [l, c, h] = rgb_to_oklch(rgb);
    let (s, cos) = (h * std::f32::consts::TAU).sin_cos();
    [l, c * cos, c * s]
}

/// A range that is ready to be asked about many colours.
struct Judge {
    wanted: Wanted,
    has: Vec<[f32; 3]>,
    not: Vec<[f32; 3]>,
    reach: f32,
    hue: f32,
    /// How far it is to the next family of colours, either way.
    room: [f32; 2],
    invert: bool,
}

impl Judge {
    fn of(r: &ColourRange) -> Judge {
        let hue = r.wanted.hue().unwrap_or(0.0);
        let apart = |to: Wanted| (to.hue().unwrap_or(0.0) - hue).rem_euclid(1.0);
        let others = Wanted::ALL[1..7].iter().filter(|w| **w != r.wanted);
        let up = others.clone().map(|w| apart(*w)).fold(1.0, f32::min);
        let down = others.map(|w| 1.0 - apart(*w)).fold(1.0, f32::min);
        Judge {
            wanted: r.wanted,
            has: r.has.iter().map(|c| place(*c)).collect(),
            not: r.not.iter().map(|c| place(*c)).collect(),
            reach: r.reach.clamp(0.0, 1.0),
            hue,
            room: [up, down],
            invert: r.invert,
        }
    }

    /// How much of a premultiplied pixel is to be selected.
    fn part(&self, p: Pf) -> f32 {
        if p[3] <= 0.0 {
            return 0.0;
        }
        let rgb = [p[0], p[1], p[2]].map(|v| (v / p[3]).clamp(0.0, 1.0));
        let part = match self.wanted {
            Wanted::Picked => {
                let at = place(rgb);
                let near = |of: &[[f32; 3]]| {
                    // Lightness counts for less, so that light and shade on
                    // a thing do not take it apart.
                    let d2 = |c: &[f32; 3]| ((at[0] - c[0]) * 0.5).powi(2) + (at[1] - c[1]).powi(2) + (at[2] - c[2]).powi(2);
                    let d = of.iter().map(d2).fold(f32::MAX, f32::min).sqrt();
                    let far = 0.004 + self.reach * self.reach * 0.5;
                    1.0 - smooth(far * 0.5, far, d)
                };
                near(&self.has) * (1.0 - near(&self.not))
            }
            Wanted::Shadows | Wanted::Middle | Wanted::Lights => {
                let l = rgb_to_oklch(rgb)[0];
                // Where one gives way to the next, more softly the more reach.
                let soft = 0.02 + self.reach * 0.3;
                let (low, high) = (smooth(0.42 - soft, 0.42 + soft, l), smooth(0.75 - soft, 0.75 + soft, l));
                match self.wanted {
                    Wanted::Shadows => 1.0 - low,
                    Wanted::Lights => high,
                    _ => low * (1.0 - high),
                }
            }
            _ => {
                let [_, c, h] = rgb_to_oklch(rgb);
                let turn = (h - self.hue).rem_euclid(1.0);
                let off = if turn <= 0.5 { turn / self.room[0] } else { (1.0 - turn) / self.room[1] };
                let edge = 0.3 + self.reach * 0.7;
                (1.0 - smooth(edge * 0.6, edge, off)) * smooth(0.02, 0.06, c)
            }
        };
        (if self.invert { 1.0 - part } else { part }) * p[3].min(1.0)
    }
}

impl ColourRange {
    /// The same with its colours in other numbers.
    pub fn with_colours(&self, change: impl Fn(crate::color::Rgba) -> crate::color::Rgba) -> ColourRange {
        let to = |c: &[f32; 3]| {
            let c = change(crate::color::Rgba::rgb(c[0], c[1], c[2]));
            [c.r, c.g, c.b]
        };
        ColourRange { has: self.has.iter().map(to).collect(), not: self.not.iter().map(to).collect(), ..self.clone() }
    }

    /// How much of each of some pixels is selected.
    pub fn parts(&self, pixels: &[Pf]) -> Vec<f32> {
        let judge = Judge::of(self);
        pixels.par_iter().map(|p| judge.part(*p)).collect()
    }

    /// The selection it makes of a picture.
    pub fn select(&self, of: &TileLayer) -> Selection {
        let judge = Judge::of(self);
        let (w, h) = (of.width(), of.height());
        let (tw, th) = (of.tiles_wide(), of.tiles_high());
        let tiles: Vec<Option<Vec<u8>>> = (0..tw * th)
            .into_par_iter()
            .map(|i| {
                let tile = of.tile(i % tw, i / tw)?;
                // Neighbours are often the same.
                let mut last = (PX_ZERO, 0);
                let part = |p: &crate::color::Px| {
                    if *p != last.0 {
                        last = (*p, (judge.part(crate::color::px_to_f(*p)) * 255.0 + 0.5) as u8);
                    }
                    last.1
                };
                Some(tile.iter().map(part).collect())
            })
            .collect();
        Selection::from_fn(w, h, of.bounds(), |x, y| {
            let tile = tiles[((y >> TILE_SHIFT) * tw + (x >> TILE_SHIFT)) as usize].as_ref();
            tile.map_or(0, |t| t[tile_index(x & (TILE - 1), y & (TILE - 1))])
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(r: &ColourRange, [red, g, b]: [f32; 3]) -> f32 {
        r.parts(&[[red, g, b, 1.0]])[0]
    }

    #[test]
    fn families_and_tones_share_out_the_colours() {
        let of = |wanted| ColourRange { wanted, ..Default::default() };
        let pure = [[1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0], [0.0, 1.0, 1.0], [0.0, 0.0, 1.0], [1.0, 0.0, 1.0]];
        for (i, wanted) in Wanted::ALL[1..7].iter().enumerate() {
            for (j, c) in pure.iter().enumerate() {
                let got = part(&of(*wanted), *c);
                assert_eq!(got, if i == j { 1.0 } else { 0.0 }, "{wanted:?} of {c:?}");
            }
            // Greys belong to none.
            assert_eq!(part(&of(*wanted), [0.5; 3]), 0.0);
        }
        for (grey, want) in [(0.02, [1.0, 0.0, 0.0]), (0.45, [0.0, 1.0, 0.0]), (0.98, [0.0, 0.0, 1.0])] {
            let got = [Wanted::Shadows, Wanted::Middle, Wanted::Lights].map(|w| part(&of(w), [grey; 3]));
            assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.05), "{grey}: {got:?}");
        }
    }

    #[test]
    fn picked_colours_take_in_what_is_like_them() {
        let blue = [0.2, 0.4, 0.8];
        let mut r = ColourRange { has: vec![blue], reach: 0.2, ..Default::default() };
        assert_eq!(part(&r, blue), 1.0);
        assert!(part(&r, [0.22, 0.42, 0.8]) > 0.9 && part(&r, [0.8, 0.4, 0.2]) == 0.0);
        r.has.push([0.8, 0.4, 0.2]);
        assert_eq!(part(&r, [0.8, 0.4, 0.2]), 1.0);
        r.not.push(blue);
        assert_eq!(part(&r, blue), 0.0);
        r.invert = true;
        assert_eq!(part(&r, blue), 1.0);
        // Nothing picked, nothing selected.
        assert_eq!(part(&ColourRange::default(), blue), 0.0);
    }

    #[test]
    fn a_picture_gives_a_selection() {
        let mut of = TileLayer::new(150, 90);
        of.fill_rect(crate::tiles::IRect::new(60, 60, 100, 80), crate::color::Rgba::rgb(1.0, 0.0, 0.0).to_px());
        let sel = ColourRange { wanted: Wanted::Reds, ..Default::default() }.select(&of);
        assert_eq!(sel.bounds(), crate::tiles::IRect::new(60, 60, 100, 80));
        assert_eq!((sel.get(63, 79), sel.get(64, 60), sel.get(10, 10)), (255, 255, 0));
    }
}
