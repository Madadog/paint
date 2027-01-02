//! Adjustments and filters: changes worked on a whole layer at once, or on
//! the selected part of it.
//!
//! Adjustments change each pixel's colour by itself and go tile by tile, so
//! empty tiles stay empty and the shared tiles of a flat fill stay shared.
//! Filters that look at a pixel's neighbours (blur, sharpen, pixelate) work
//! on a dense copy of just the area they can change.
//!
//! Colours are worked on as the image stores them — the encoded numbers of
//! its colour space — which is what the sliders of every paint program mean.

use crate::blurs;
use crate::color::{PX_ZERO, Px, Rgba, hsl_to_rgb, rgb_to_hsl};
use crate::colorspace::ColorSpace;
use crate::haste;
use crate::likeness::Likeness;
use crate::mixing::{Balance, Inks, Mixer};
use crate::noise::{self, Scan};
use crate::photo::{Exposure, Glass, Greys, Vibrance};
use crate::resample::Dense;
use crate::screentone::Screentone;
use crate::selection::{MaskTile, Selection};
use crate::tiles::{IRect, TILE, TILE_AREA, TILE_SHIFT, TileData, TileLayer, tile_index, tile_rect};
use crate::tones::{Curves, GradientMap};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

/// What a colour-by-colour effect makes of one straight (not premultiplied) colour.
pub type Recolour = Box<dyn Fn([f32; 3]) -> [f32; 3] + Sync>;
/// The same, for one that also has to do with where the colour is.
type Placed = Box<dyn Fn([f32; 3], [i32; 2]) -> [f32; 3] + Sync>;
/// A tile's column and row.
type Place = (i32, i32);

/// What an effect makes of a colour and, for some, of where it is.
pub enum Change {
    Anywhere(Recolour),
    Placed(Placed),
}

impl Change {
    #[inline]
    pub fn of(&self, rgb: [f32; 3], at: [i32; 2]) -> [f32; 3] {
        match self {
            Change::Anywhere(f) => f(rgb),
            Change::Placed(f) => f(rgb, at),
        }
    }
}

/// The kinds of change on offer, in menu order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EffectKind {
    BrightnessContrast,
    HueSaturation,
    Levels,
    Invert,
    Desaturate,
    Posterize,
    Threshold,
    Curves,
    GradientMap,
    Screentone,
    Likeness,
    Balance,
    Inks,
    Mixer,
    Exposure,
    Vibrance,
    Greys,
    Glass,
    Blur,
    Sharpen,
    Pixelate,
    Noise,
    MotionBlur,
    RadialBlur,
    LensBlur,
    HighPass,
    Median,
    Calm,
    Scan,
    Clouds,
    Offset,
}

impl EffectKind {
    pub const ALL: [EffectKind; 31] = [
        EffectKind::BrightnessContrast,
        EffectKind::HueSaturation,
        EffectKind::Levels,
        EffectKind::Curves,
        EffectKind::Exposure,
        EffectKind::Vibrance,
        EffectKind::Balance,
        EffectKind::Inks,
        EffectKind::Mixer,
        EffectKind::Glass,
        EffectKind::Invert,
        EffectKind::Desaturate,
        EffectKind::Greys,
        EffectKind::Posterize,
        EffectKind::Threshold,
        EffectKind::GradientMap,
        EffectKind::Screentone,
        EffectKind::Likeness,
        EffectKind::Blur,
        EffectKind::MotionBlur,
        EffectKind::RadialBlur,
        EffectKind::LensBlur,
        EffectKind::Sharpen,
        EffectKind::HighPass,
        EffectKind::Median,
        EffectKind::Calm,
        EffectKind::Scan,
        EffectKind::Pixelate,
        EffectKind::Noise,
        EffectKind::Clouds,
        EffectKind::Offset,
    ];

    pub fn name(self) -> &'static str {
        match self {
            EffectKind::BrightnessContrast => "Brightness and contrast",
            EffectKind::HueSaturation => "Hue and saturation",
            EffectKind::Levels => "Levels",
            EffectKind::Invert => "Invert colours",
            EffectKind::Desaturate => "Desaturate",
            EffectKind::Posterize => "Posterise",
            EffectKind::Threshold => "Threshold",
            EffectKind::Curves => "Curves",
            EffectKind::GradientMap => "Gradient map",
            EffectKind::Screentone => "Screentone",
            EffectKind::Likeness => "Colours of another picture",
            EffectKind::Balance => "Colour balance",
            EffectKind::Inks => "Selective colour",
            EffectKind::Mixer => "Channel mixer",
            EffectKind::Exposure => "Exposure",
            EffectKind::Vibrance => "Vibrance",
            EffectKind::Greys => "Black and white",
            EffectKind::Glass => "Photo filter",
            EffectKind::Blur => "Gaussian blur",
            EffectKind::Sharpen => "Sharpen",
            EffectKind::Pixelate => "Pixelate",
            EffectKind::Noise => "Add noise",
            EffectKind::MotionBlur => "Motion blur",
            EffectKind::RadialBlur => "Radial blur",
            EffectKind::LensBlur => "Lens blur",
            EffectKind::HighPass => "High pass",
            EffectKind::Offset => "Offset",
            EffectKind::Median => "Median",
            EffectKind::Calm => "Take out noise",
            EffectKind::Scan => "Clean a scanned page",
            EffectKind::Clouds => "Clouds",
        }
    }

    /// The kinds that go colour by colour, and so can be a layer that
    /// adjusts what is below it.
    pub const ADJUSTMENTS: [EffectKind; 18] = [
        EffectKind::BrightnessContrast,
        EffectKind::HueSaturation,
        EffectKind::Levels,
        EffectKind::Curves,
        EffectKind::Exposure,
        EffectKind::Vibrance,
        EffectKind::Balance,
        EffectKind::Inks,
        EffectKind::Mixer,
        EffectKind::Glass,
        EffectKind::Invert,
        EffectKind::Desaturate,
        EffectKind::Greys,
        EffectKind::Posterize,
        EffectKind::Threshold,
        EffectKind::GradientMap,
        EffectKind::Screentone,
        EffectKind::Likeness,
    ];

    /// True if there is anything to set before it is applied.
    pub fn has_options(self) -> bool {
        !matches!(self, EffectKind::Invert | EffectKind::Desaturate)
    }

    /// The effect as its dialog first shows it.
    pub fn start(self) -> Effect {
        match self {
            EffectKind::BrightnessContrast => Effect::BrightnessContrast { brightness: 0.0, contrast: 0.0 },
            EffectKind::HueSaturation => Effect::HueSaturation { hue: 0.0, saturation: 0.0, lightness: 0.0 },
            EffectKind::Levels => Effect::Levels { black: 0.0, white: 1.0, gamma: 1.0, out_black: 0.0, out_white: 1.0 },
            EffectKind::Invert => Effect::Invert,
            EffectKind::Desaturate => Effect::Desaturate,
            EffectKind::Posterize => Effect::Posterize { levels: 4 },
            EffectKind::Threshold => Effect::Threshold { level: 0.5 },
            EffectKind::Curves => Effect::Curves(Curves::default()),
            EffectKind::GradientMap => Effect::GradientMap(GradientMap::default()),
            EffectKind::Likeness => Effect::Likeness(Likeness::default()),
            EffectKind::Screentone => Effect::Screentone(Screentone::default()),
            EffectKind::Balance => Effect::Balance(Balance::default()),
            EffectKind::Inks => Effect::Inks(Inks::default()),
            EffectKind::Mixer => Effect::Mixer(Mixer::default()),
            EffectKind::Exposure => Effect::Exposure(Exposure::default()),
            EffectKind::Vibrance => Effect::Vibrance(Vibrance::default()),
            EffectKind::Greys => Effect::Greys(Greys::default()),
            EffectKind::Glass => Effect::Glass(Glass::default()),
            EffectKind::Blur => Effect::Blur { radius: 4.0 },
            EffectKind::Sharpen => Effect::Sharpen { amount: 0.6, radius: 1.5, threshold: 0.0 },
            EffectKind::Pixelate => Effect::Pixelate { size: 8 },
            EffectKind::Noise => Effect::Noise { amount: 0.1, coloured: false, seed: 1 },
            EffectKind::MotionBlur => Effect::MotionBlur { length: 30.0, angle: 0.0 },
            EffectKind::RadialBlur => Effect::RadialBlur { zoom: false, amount: 0.1, centre: [0.5; 2] },
            EffectKind::LensBlur => Effect::LensBlur { radius: 8.0, blades: 0, turn: 0.0, glow: 0.3 },
            EffectKind::HighPass => Effect::HighPass { radius: 8.0 },
            EffectKind::Median => Effect::Median { radius: 2 },
            EffectKind::Calm => Effect::Calm { light: 1.0, colour: 1.5 },
            EffectKind::Scan => Effect::Scan(Scan::default()),
            EffectKind::Offset => Effect::Offset { across: 0.5, down: 0.5 },
            EffectKind::Clouds => Effect::Clouds { size: 200.0, detail: 0.5, seed: 1, colours: [[0.0, 0.0, 0.0, 1.0], [1.0; 4]] },
        }
    }
}

/// A change with its settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Effect {
    /// Both from −1 to 1.
    BrightnessContrast {
        brightness: f32,
        contrast: f32,
    },
    /// Hue in degrees; saturation and lightness from −1 to 1.
    HueSaturation {
        hue: f32,
        saturation: f32,
        lightness: f32,
    },
    /// Stretch `black..white` over the whole range, bend the middle by
    /// `gamma` (above 1 lightens), then squeeze into `out_black..out_white`.
    Levels {
        black: f32,
        white: f32,
        gamma: f32,
        out_black: f32,
        out_white: f32,
    },
    Invert,
    Desaturate,
    /// So many levels to each channel.
    Posterize {
        levels: u32,
    },
    /// Black below this brightness, white from it up.
    Threshold {
        level: f32,
    },
    /// A curve for each channel.
    Curves(Curves),
    /// A gradient's colours, by brightness.
    GradientMap(GradientMap),
    /// Tones as dots or lines.
    Screentone(Screentone),
    /// The colours of one picture for another.
    Likeness(Likeness),
    /// Red against cyan and so on, for dark and light by themselves.
    Balance(Balance),
    /// Ink for some colours and not for others.
    Inks(Inks),
    /// Channels made of one another.
    Mixer(Mixer),
    /// More or less light.
    Exposure(Exposure),
    /// Stronger colours, the weak ones above all.
    Vibrance(Vibrance),
    /// Black and white, with a say in how light each colour comes out.
    Greys(Greys),
    /// A coloured glass before the lens.
    Glass(Glass),
    /// A Gaussian blur of this standard deviation, in pixels.
    Blur {
        radius: f32,
    },
    /// Unsharp mask: add back `amount` of what a blur of `radius` took away,
    /// where that is more than `threshold` of the whole range.
    Sharpen {
        amount: f32,
        radius: f32,
        threshold: f32,
    },
    /// Squares of this many pixels a side.
    Pixelate {
        size: u32,
    },
    /// Grain of up to `amount` either way, the same on every run for one `seed`.
    Noise {
        amount: f32,
        coloured: bool,
        seed: u32,
    },
    /// Smeared along a line of so many pixels, at an angle in degrees,
    /// anticlockwise from the right.
    MotionBlur {
        length: f32,
        angle: f32,
    },
    /// Smeared round a place, by this part of a whole turn, or out from it, by
    /// this part of the way there. The place is in parts of the image's sides.
    RadialBlur {
        zoom: bool,
        amount: f32,
        centre: [f32; 2],
    },
    /// As a lens out of focus, whose opening has so many straight sides, or is
    /// round with fewer than three. `glow`, up to 1, favours what is bright.
    LensBlur {
        radius: f32,
        blades: u32,
        turn: f32,
        glow: f32,
    },
    /// The difference from a blur, about a middle grey.
    HighPass {
        radius: f32,
    },
    /// The middle one of the values within so many pixels.
    Median {
        radius: u32,
    },
    /// The grain of a photograph taken out, for so many times as much as there
    /// is found to be.
    Calm {
        light: f32,
        colour: f32,
    },
    /// The paper of a page made white.
    Scan(Scan),
    /// Lumps up to `size` pixels across between two colours, in sRGB and
    /// with their opacity, over whatever was there.
    Clouds {
        size: f32,
        detail: f32,
        seed: u32,
        colours: [[f32; 4]; 2],
    },
    /// Everything moved by a part of the image's width and height, and what
    /// goes out on one side comes in on the other.
    Offset {
        across: f32,
        down: f32,
    },
}

pub fn luma([r, g, b]: [f32; 3]) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

impl Effect {
    pub fn kind(&self) -> EffectKind {
        match self {
            Effect::BrightnessContrast { .. } => EffectKind::BrightnessContrast,
            Effect::HueSaturation { .. } => EffectKind::HueSaturation,
            Effect::Levels { .. } => EffectKind::Levels,
            Effect::Invert => EffectKind::Invert,
            Effect::Desaturate => EffectKind::Desaturate,
            Effect::Posterize { .. } => EffectKind::Posterize,
            Effect::Threshold { .. } => EffectKind::Threshold,
            Effect::Curves(_) => EffectKind::Curves,
            Effect::GradientMap(_) => EffectKind::GradientMap,
            Effect::Screentone(_) => EffectKind::Screentone,
            Effect::Likeness(_) => EffectKind::Likeness,
            Effect::Balance(_) => EffectKind::Balance,
            Effect::Inks(_) => EffectKind::Inks,
            Effect::Mixer(_) => EffectKind::Mixer,
            Effect::Exposure(_) => EffectKind::Exposure,
            Effect::Vibrance(_) => EffectKind::Vibrance,
            Effect::Greys(_) => EffectKind::Greys,
            Effect::Glass(_) => EffectKind::Glass,
            Effect::Blur { .. } => EffectKind::Blur,
            Effect::Sharpen { .. } => EffectKind::Sharpen,
            Effect::Pixelate { .. } => EffectKind::Pixelate,
            Effect::Noise { .. } => EffectKind::Noise,
            Effect::MotionBlur { .. } => EffectKind::MotionBlur,
            Effect::RadialBlur { .. } => EffectKind::RadialBlur,
            Effect::LensBlur { .. } => EffectKind::LensBlur,
            Effect::HighPass { .. } => EffectKind::HighPass,
            Effect::Offset { .. } => EffectKind::Offset,
            Effect::Median { .. } => EffectKind::Median,
            Effect::Calm { .. } => EffectKind::Calm,
            Effect::Scan(_) => EffectKind::Scan,
            Effect::Clouds { .. } => EffectKind::Clouds,
        }
    }

    pub fn name(&self) -> &'static str {
        self.kind().name()
    }

    /// What the effect makes of one colour of an image in `space`, for those
    /// that go colour by colour.
    pub fn recolour(&self, space: &ColorSpace) -> Option<Recolour> {
        Some(match *self {
            Effect::BrightnessContrast { brightness, contrast } => {
                let slant = ((contrast.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4).tan().min(1e4);
                Box::new(move |rgb| {
                    rgb.map(|v| {
                        let v = if brightness < 0.0 { v * (1.0 + brightness) } else { v + (1.0 - v) * brightness };
                        (v - 0.5) * slant + 0.5
                    })
                })
            }
            Effect::HueSaturation { hue, saturation, lightness } => Box::new(move |rgb| {
                let [h, s, l] = rgb_to_hsl(rgb);
                let h = (h + hue / 360.0).rem_euclid(1.0);
                let s = (s * (1.0 + saturation)).clamp(0.0, 1.0);
                let l = if lightness < 0.0 { l * (1.0 + lightness) } else { l + (1.0 - l) * lightness };
                hsl_to_rgb([h, s, l.clamp(0.0, 1.0)])
            }),
            Effect::Levels { black, white, gamma, out_black, out_white } => {
                let span = (white - black).max(1e-4);
                let power = 1.0 / gamma.clamp(0.05, 20.0);
                Box::new(move |rgb| rgb.map(|v| out_black + ((v - black) / span).clamp(0.0, 1.0).powf(power) * (out_white - out_black)))
            }
            Effect::Invert => Box::new(|rgb| rgb.map(|v| 1.0 - v)),
            Effect::Desaturate => Box::new(|rgb| [luma(rgb); 3]),
            Effect::Posterize { levels } => {
                let steps = (levels.clamp(2, 256) - 1) as f32;
                Box::new(move |rgb| rgb.map(|v| (v * steps).round() / steps))
            }
            Effect::Threshold { level } => Box::new(move |rgb| [if luma(rgb) >= level { 1.0 } else { 0.0 }; 3]),
            Effect::Curves(ref curves) => Box::new(curves.recolour()),
            Effect::GradientMap(ref map) => Box::new(map.recolour(space)),
            Effect::Likeness(ref like) => Box::new(like.recolour(space.is_linear())),
            Effect::Balance(balance) => Box::new(move |rgb| balance.of(rgb)),
            Effect::Inks(inks) => Box::new(move |rgb| inks.of(rgb)),
            Effect::Mixer(mixer) => Box::new(move |rgb| mixer.of(rgb)),
            Effect::Exposure(exposure) => {
                let linear = space.is_linear();
                Box::new(move |rgb| exposure.of(rgb, linear))
            }
            Effect::Vibrance(vibrance) => Box::new(move |rgb| vibrance.of(rgb)),
            Effect::Greys(greys) => Box::new(move |rgb| greys.of(rgb)),
            Effect::Glass(glass) => Box::new(move |rgb| glass.of(rgb)),
            _ => return None,
        })
    }

    /// As [`Effect::recolour`], and also for those that have to do with where
    /// a colour is.
    pub fn change(&self, space: &ColorSpace) -> Option<Change> {
        match self {
            Effect::Screentone(tone) => Some(Change::Placed(Box::new(tone.recolour(space)))),
            _ => self.recolour(space).map(Change::Anywhere),
        }
    }

    /// Whether it can change where there is paint and how much.
    fn moves_paint(&self) -> bool {
        use EffectKind::*;
        matches!(self.kind(), Blur | MotionBlur | RadialBlur | LensBlur | Sharpen | Median | Scan | Pixelate | Clouds | Offset)
    }

    /// How far off paint can be that what the effect makes of a place depends
    /// on, or none if all of the picture has a say.
    pub fn reach(&self) -> Option<i32> {
        let tamed = |v: f32| v.clamp(0.0, FURTHEST);
        Some(match *self {
            Effect::Blur { radius } | Effect::Sharpen { radius, .. } | Effect::HighPass { radius } => {
                (tamed(radius) * 3.0).ceil() as i32 + 1
            }
            Effect::Pixelate { size } => size.clamp(1, 4096) as i32,
            Effect::MotionBlur { length, .. } => (tamed(length) / 2.0).ceil() as i32 + 1,
            Effect::LensBlur { radius, .. } => tamed(radius).ceil() as i32 + 1,
            Effect::Median { radius } => radius.min(100) as i32,
            Effect::RadialBlur { .. } | Effect::Calm { .. } | Effect::Scan(_) | Effect::Offset { .. } => return None,
            _ => 0,
        })
    }

    /// The same for a picture so many times as large.
    pub fn scaled(&self, by: f32) -> Effect {
        let mut out = self.clone();
        let whole = |v: u32| (v as f32 * by).round().max(1.0) as u32;
        match &mut out {
            Effect::Blur { radius } | Effect::Sharpen { radius, .. } | Effect::HighPass { radius } | Effect::LensBlur { radius, .. } => {
                *radius *= by
            }
            Effect::MotionBlur { length, .. } => *length *= by,
            Effect::Clouds { size, .. } => *size *= by,
            Effect::Pixelate { size } => *size = whole(*size),
            Effect::Median { radius } => *radius = whole(*radius),
            Effect::Screentone(tone) => tone.spacing *= by,
            _ => {}
        }
        out
    }

    /// As [`Effect::apply`], for a layer that may have its transparency
    /// locked: then paint changes colour, but none appears and none goes.
    pub fn apply_for(&self, layer: &TileLayer, space: &ColorSpace, sel: Option<&Selection>, alpha_lock: bool) -> TileLayer {
        let mut out = self.apply(layer, space, sel);
        out.set_around([false; 2]);
        // The rest keep each pixel's alpha anyway.
        if alpha_lock && self.moves_paint() { keep_alpha(layer, out) } else { out }
    }

    /// The layer with the effect worked on it, where `sel` allows.
    pub fn apply(&self, layer: &TileLayer, space: &ColorSpace, sel: Option<&Selection>) -> TileLayer {
        if let Some(f) = self.change(space) {
            return map_tiles(layer, sel, matches!(f, Change::Anywhere(_)), |tx, ty, src, dst| {
                for (i, (d, s)) in dst.iter_mut().zip(src.iter()).enumerate() {
                    if s[3] != 0 {
                        let a = s[3] as f32;
                        let rgb = f.of([s[0] as f32 / a, s[1] as f32 / a, s[2] as f32 / a], place_in(tx, ty, i));
                        *d = premultiplied(rgb, s[3]);
                    }
                }
            });
        }
        // Steps and images come from files too, where a size may be anything.
        let tamed = |v: f32| v.clamp(0.0, FURTHEST);
        match *self {
            Effect::Noise { amount, coloured, seed } => map_tiles(layer, sel, false, |tx, ty, src, dst| {
                let (ox, oy) = ((tx << TILE_SHIFT) as u32, (ty << TILE_SHIFT) as u32);
                for (i, (d, s)) in dst.iter_mut().zip(src.iter()).enumerate() {
                    if s[3] == 0 {
                        continue;
                    }
                    let (x, y) = (ox + (i as u32 & (TILE as u32 - 1)), oy + (i as u32 >> TILE_SHIFT));
                    let a = s[3] as f32;
                    let grain = |channel: u32| triangular(x, y, seed.wrapping_add(if coloured { channel } else { 0 })) * amount;
                    *d = premultiplied([s[0] as f32 / a + grain(0), s[1] as f32 / a + grain(1), s[2] as f32 / a + grain(2)], s[3]);
                }
            }),
            Effect::Blur { radius } => {
                let radius = tamed(radius);
                let reach = (radius * 3.0).ceil() as i32 + 1;
                filter_area(layer, sel, reach, reach, |block, _| gaussian(&mut block.px, block.w as usize, block.h as usize, radius))
            }
            Effect::Sharpen { amount, radius, threshold } => {
                let radius = tamed(radius);
                let reach = (radius * 3.0).ceil() as i32 + 1;
                filter_area(layer, sel, 0, reach, |block, _| {
                    let mut soft = block.px.clone();
                    gaussian(&mut soft, block.w as usize, block.h as usize, radius);
                    block.px.par_iter_mut().zip(soft.par_iter()).for_each(|(p, b)| {
                        let off: [f32; 4] = std::array::from_fn(|c| p[c] as f32 - b[c] as f32);
                        // All channels by the same share, so that none of them
                        // changes the colour by itself.
                        let most = off.iter().fold(0.0f32, |a, v| a.max(v.abs()));
                        let enough = threshold.max(0.0) * 65535.0;
                        let share = if most <= enough { 0.0 } else { amount * (1.0 - enough / most) };
                        let v: [f32; 4] = std::array::from_fn(|c| p[c] as f32 + share * off[c]);
                        let alpha = v[3].clamp(0.0, 65535.0);
                        *p = [v[0].clamp(0.0, alpha) as u16, v[1].clamp(0.0, alpha) as u16, v[2].clamp(0.0, alpha) as u16, alpha as u16];
                    });
                })
            }
            Effect::Pixelate { size } => {
                let size = size.clamp(1, 4096) as i32;
                // Squares are laid out from the image's corner, and do not go on
                // over its edges.
                let mut alone = layer.clone();
                alone.set_around([false; 2]);
                filter_area(&alone, sel, size, size, |block, origin| mosaic(block, origin, size, layer.bounds()))
            }
            Effect::MotionBlur { length, angle } => {
                let length = tamed(length);
                let reach = (length / 2.0).ceil() as i32 + 1;
                filter_area(layer, sel, reach, reach, |block, origin| blurs::motion(block, origin, length, angle.to_radians()))
            }
            Effect::RadialBlur { zoom, amount, centre } => {
                let bounds = layer.bounds();
                let all = bounds.width().max(bounds.height());
                filter_area(layer, sel, all, all, |block, origin| {
                    let at = [centre[0] * bounds.width() as f32 - origin[0] as f32, centre[1] * bounds.height() as f32 - origin[1] as f32];
                    blurs::radial(block, at, if zoom { amount } else { amount * std::f32::consts::TAU }, zoom);
                })
            }
            Effect::LensBlur { radius, blades, turn, glow } => {
                let radius = tamed(radius);
                let reach = radius.ceil() as i32 + 1;
                let opening = blurs::Opening { radius, blades: blades.min(64), turn: turn.to_radians() };
                filter_area(layer, sel, reach, reach, |block, _| blurs::lens(block, opening, glow.clamp(0.0, 4.0)))
            }
            Effect::HighPass { radius } => {
                let radius = tamed(radius);
                let reach = (radius * 3.0).ceil() as i32 + 1;
                filter_area(layer, sel, 0, reach, |block, _| blurs::high_pass(block, radius))
            }
            Effect::Median { radius } => {
                let radius = radius.min(100) as i32;
                filter_area(layer, sel, radius, radius, |block, _| blurs::median(block, radius))
            }
            Effect::Calm { light, colour } => filter_area(layer, sel, 0, noise::REACH, |block, _| {
                noise::as_seen(block, space.is_linear(), |block| noise::calm(block, light, colour))
            }),
            // All of the page tells what its paper is like.
            Effect::Scan(how) => filter_area(layer, sel, 0, layer.width().max(layer.height()), |block, _| {
                noise::as_seen(block, space.is_linear(), |block| noise::clean(block, how))
            }),
            Effect::Offset { across, down } => {
                let (w, h) = (layer.width(), layer.height());
                let (dx, dy) = ((across.fract() * w as f32).round() as i32, (down.fract() * h as f32).round() as i32);
                fill_tiles(
                    layer,
                    sel,
                    |x, y| if x < w && y < h { layer.get((x - dx).rem_euclid(w), (y - dy).rem_euclid(h)) } else { PX_ZERO },
                )
            }
            Effect::Clouds { size, detail, seed, colours } => {
                let [a, b] = colours.map(|[r, g, b, a]| crate::pixel::ink(space, Rgba { r, g, b, a }).map(f32::from));
                let bounds = layer.bounds();
                fill_rows(layer, sel, |x, y, row| {
                    if y >= bounds.y1 {
                        return;
                    }
                    let mut lumps = [0.0; TILE as usize];
                    blurs::clouds(x, y, size, detail, seed, &mut lumps);
                    for (o, t) in row.iter_mut().zip(lumps).take((bounds.x1 - x).max(0) as usize) {
                        *o = std::array::from_fn(|c| (a[c] + (b[c] - a[c]) * t + 0.5) as u16);
                    }
                })
            }
            _ => layer.clone(),
        }
    }
}

/// Filters look no further than about so many pixels.
const FURTHEST: f32 = 4096.0;

/// Where the pixel at `i` in a tile is in the image.
#[inline]
pub fn place_in(tx: i32, ty: i32, i: usize) -> [i32; 2] {
    [(tx << TILE_SHIFT) + (i as i32 & (TILE - 1)), (ty << TILE_SHIFT) + (i as i32 >> TILE_SHIFT)]
}

#[inline]
pub(crate) fn premultiplied(rgb: [f32; 3], alpha: u16) -> Px {
    let a = alpha as f32;
    [(rgb[0].clamp(0.0, 1.0) * a + 0.5) as u16, (rgb[1].clamp(0.0, 1.0) * a + 0.5) as u16, (rgb[2].clamp(0.0, 1.0) * a + 0.5) as u16, alpha]
}

/// A number from −1 to 1 for a pixel, likelier near the middle, and always
/// the same for the same pixel and seed.
fn triangular(x: u32, y: u32, seed: u32) -> f32 {
    let mut h = x.wrapping_mul(0x9E37_79B1) ^ y.wrapping_mul(0x85EB_CA77) ^ seed.wrapping_mul(0xC2B2_AE3D);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    ((h & 0xFFFF) as f32 + (h >> 16) as f32) / 65535.0 - 1.0
}

/// `new` where the selection covers, `old` where it does not.
pub(crate) fn blend_masked(old: Option<&TileData>, new: &mut TileData, mask: &[u8; TILE_AREA]) {
    for (i, n) in new.iter_mut().enumerate() {
        let m = mask[i] as i32;
        if m == 255 {
            continue;
        }
        let o = old.map_or(PX_ZERO, |t| t[i]);
        *n = std::array::from_fn(|c| (o[c] as i32 + ((n[c] as i32 - o[c] as i32) * m + 127) / 255) as u16);
    }
}

fn boxed_tile() -> Box<TileData> {
    Box::new([PX_ZERO; TILE_AREA])
}

/// Rebuild the layer's tiles with `f`, which fills in a blank tile from the
/// one that was there. Tiles the selection leaves out are kept as they are,
/// and empty ones are not visited. With `share`, tiles that were one block
/// of memory before are one block after — right only if `f` does the same
/// thing wherever the tile lies.
fn map_tiles(layer: &TileLayer, sel: Option<&Selection>, share: bool, f: impl Fn(i32, i32, &TileData, &mut TileData) + Sync) -> TileLayer {
    let mut out = layer.clone();
    let mut whole: HashMap<usize, Vec<(i32, i32)>> = HashMap::new();
    let mut single = Vec::new();
    for ty in 0..layer.tiles_high() {
        for tx in 0..layer.tiles_wide() {
            let Some(tile) = layer.tile_arc(tx, ty) else { continue };
            match sel.map_or(MaskTile::Full, |s| s.tile(tx, ty)) {
                MaskTile::Empty => {}
                MaskTile::Full if share => whole.entry(Arc::as_ptr(tile) as usize).or_default().push((tx, ty)),
                _ => single.push((tx, ty)),
            }
        }
    }
    let done: Vec<(Vec<Place>, Box<TileData>)> = whole
        .into_par_iter()
        .map(|(_, places)| {
            let (tx, ty) = places[0];
            let mut new = boxed_tile();
            f(tx, ty, layer.tile(tx, ty).unwrap(), &mut new);
            (places, new)
        })
        .chain(single.into_par_iter().map(|(tx, ty)| {
            let old = layer.tile(tx, ty).unwrap();
            let mut new = boxed_tile();
            f(tx, ty, old, &mut new);
            if let Some(MaskTile::Partial(mask)) = sel.map(|s| s.tile(tx, ty)) {
                blend_masked(Some(old), &mut new, mask);
            }
            (vec![(tx, ty)], new)
        }))
        .collect();
    for (places, tile) in done {
        let tile = (!tile.iter().all(|p| *p == PX_ZERO)).then(|| Arc::<TileData>::from(tile));
        for (tx, ty) in places {
            out.set_tile(tx, ty, tile.clone());
        }
    }
    out
}

/// The layer with every pixel made anew by `f`, where `sel` allows, whether
/// there was anything or not.
fn fill_tiles(layer: &TileLayer, sel: Option<&Selection>, f: impl Fn(i32, i32) -> Px + Sync) -> TileLayer {
    fill_rows(layer, sel, |x, y, row| row.iter_mut().zip(x..).for_each(|(o, x)| *o = f(x, y)))
}

/// The same a tile's row at a time, each given with where it starts.
fn fill_rows(layer: &TileLayer, sel: Option<&Selection>, f: impl Fn(i32, i32, &mut [Px]) + Sync) -> TileLayer {
    let places: Vec<Place> = (0..layer.tiles_high()).flat_map(|ty| (0..layer.tiles_wide()).map(move |tx| (tx, ty))).collect();
    let done: Vec<(Place, Box<TileData>)> = places
        .into_par_iter()
        .filter(|&(tx, ty)| !matches!(sel.map(|s| s.tile(tx, ty)), Some(MaskTile::Empty)))
        .map(|(tx, ty)| {
            let mut new = boxed_tile();
            let at = tile_rect(tx, ty);
            for (row, y) in new.chunks_exact_mut(TILE as usize).zip(at.y0..) {
                if haste::unwanted() {
                    break;
                }
                f(at.x0, y, row);
            }
            if let Some(MaskTile::Partial(mask)) = sel.map(|s| s.tile(tx, ty)) {
                blend_masked(layer.tile(tx, ty), &mut new, mask);
            }
            ((tx, ty), new)
        })
        .collect();
    let mut out = layer.clone();
    for ((tx, ty), tile) in done {
        out.set_tile(tx, ty, (!tile.iter().all(|p| *p == PX_ZERO)).then(|| Arc::from(tile)));
    }
    out
}

/// Run a filter that looks at neighbouring pixels. `spread` is how far it can
/// carry paint into empty parts, `margin` how far away it looks. `f` gets a
/// dense block of the layer to change in place, and where its corner lies.
fn filter_area(layer: &TileLayer, sel: Option<&Selection>, spread: i32, margin: i32, f: impl FnOnce(&mut Dense, [i32; 2])) -> TileLayer {
    let bounds = layer.bounds();
    let mut target = layer.content_bounds().expand(spread);
    if layer.goes_round() && !target.is_empty() && bounds.intersect(target) != target {
        target = bounds;
    }
    target = target.intersect(bounds);
    if let Some(sel) = sel {
        target = target.intersect(sel.bounds());
    }
    if target.is_empty() {
        return layer.clone();
    }
    // The edge of the block is where the filter's reach ends: either the
    // edge of the layer, whose pixels then stand for what lies beyond, or
    // far enough from the target not to matter.
    let mut from = target.expand(margin).intersect(bounds);
    let [across, down] = layer.around();
    if across {
        // Here what lies beyond the edge is what is at the far side.
        let reach = margin.min(bounds.x1 / 2);
        (from.x0, from.x1) = (target.x0 - reach, target.x1 + reach);
    }
    if down {
        let reach = margin.min(bounds.y1 / 2);
        (from.y0, from.y1) = (target.y0 - reach, target.y1 + reach);
    }
    let mut block = Dense::from_layer(layer, from);
    f(&mut block, [from.x0, from.y0]);

    let mut out = layer.clone();
    let places: Vec<(i32, i32)> = ((target.y0 >> TILE_SHIFT)..=((target.y1 - 1) >> TILE_SHIFT))
        .flat_map(|ty| ((target.x0 >> TILE_SHIFT)..=((target.x1 - 1) >> TILE_SHIFT)).map(move |tx| (tx, ty)))
        .filter(|&(tx, ty)| !matches!(sel.map(|s| s.tile(tx, ty)), Some(MaskTile::Empty)))
        .collect();
    let done: Vec<(Place, Option<Box<TileData>>)> = places
        .into_par_iter()
        .map(|(tx, ty)| {
            let old = layer.tile(tx, ty);
            let mut new = boxed_tile();
            if let Some(old) = old {
                *new = *old;
            }
            let part = tile_rect(tx, ty).intersect(target);
            for y in part.y0..part.y1 {
                let row = ((y - from.y0) * block.w - from.x0) as isize;
                for x in part.x0..part.x1 {
                    new[tile_index(x, y)] = block.px[(row + x as isize) as usize];
                }
            }
            if let Some(MaskTile::Partial(mask)) = sel.map(|s| s.tile(tx, ty)) {
                blend_masked(old, &mut new, mask);
            }
            ((tx, ty), (!new.iter().all(|p| *p == PX_ZERO)).then_some(new))
        })
        .collect();
    for ((tx, ty), tile) in done {
        out.set_tile(tx, ty, tile.map(Arc::from));
    }
    out
}

/// `new` with the transparency `old` had. Where both have paint the colour
/// is the new one; where only one has, the old pixel stays.
pub(crate) fn keep_alpha(old: &TileLayer, mut new: TileLayer) -> TileLayer {
    let places: Vec<Place> = (0..old.tiles_high())
        .flat_map(|ty| (0..old.tiles_wide()).map(move |tx| (tx, ty)))
        .filter(|&(tx, ty)| match (old.tile_arc(tx, ty), new.tile_arc(tx, ty)) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        })
        .collect();
    let done: Vec<(Place, Option<Box<TileData>>)> = places
        .into_par_iter()
        .map(|(tx, ty)| {
            let Some(was) = old.tile(tx, ty) else { return ((tx, ty), None) };
            let now = new.tile(tx, ty);
            let mut tile = boxed_tile();
            for (i, d) in tile.iter_mut().enumerate() {
                let (o, n) = (was[i], now.map_or(PX_ZERO, |t| t[i]));
                *d = if o[3] == 0 || n[3] == 0 || n[3] == o[3] {
                    if n[3] == o[3] { n } else { o }
                } else {
                    let k = o[3] as f32 / n[3] as f32;
                    let c = |v: u16| (v as f32 * k).round().min(o[3] as f32) as u16;
                    [c(n[0]), c(n[1]), c(n[2]), o[3]]
                };
            }
            ((tx, ty), Some(tile))
        })
        .collect();
    for ((tx, ty), tile) in done {
        new.set_tile(tx, ty, tile.map(Arc::from));
    }
    new
}

/// Where the darkest and the lightest of it are, by a histogram: but for a
/// thousandth at either end, which may be specks. All of it if there is
/// next to nothing between.
pub fn ends(bins: &[f32]) -> [f32; 2] {
    let few = bins.iter().sum::<f32>() * 0.001;
    let past = |bins: &mut dyn Iterator<Item = &f32>| {
        let mut so_far = 0.0;
        bins.take_while(|b| {
            so_far += **b;
            so_far <= few
        })
        .count()
    };
    let last = bins.len().saturating_sub(1);
    let (dark, light) = (past(&mut bins.iter()), last.saturating_sub(past(&mut bins.iter().rev())));
    if light < dark + 4 { [0.0, 1.0] } else { [dark as f32 / last as f32, light as f32 / last as f32] }
}

/// How much of a layer is at each of 256 brightnesses, and then at each
/// strength of red, green and blue, the fullest at 1.
pub fn histograms(layer: &TileLayer) -> [Vec<f32>; 4] {
    let mut all = [(); 4].map(|_| vec![0f64; 256]);
    layer.for_each_tile(layer.bounds(), |tile, _| {
        for p in tile.iter().filter(|p| p[3] != 0) {
            let a = p[3] as f32;
            let [r, g, b] = [0, 1, 2].map(|c| p[c] as f32 / a);
            for (bins, level) in all.iter_mut().zip([luma([r, g, b]), r, g, b]) {
                bins[(level * 255.0 + 0.5).clamp(0.0, 255.0) as usize] += a as f64;
            }
        }
    });
    all.map(|bins| {
        let most = bins.iter().cloned().fold(0.0, f64::max).max(1.0);
        bins.iter().map(|b| (b / most) as f32).collect()
    })
}

// ------------------------------------------------------------------ blur

/// The widths of three box blurs that together come close to a Gaussian.
fn boxes(sigma: f32) -> [usize; 3] {
    let ideal = (12.0 * sigma * sigma / 3.0 + 1.0).sqrt();
    let mut lower = ideal.floor() as i64;
    if lower % 2 == 0 {
        lower -= 1;
    }
    let lower = lower.max(1);
    let m = ((12.0 * sigma * sigma - (3 * lower * lower + 12 * lower + 9) as f32) / (-4 * lower - 4) as f32).round() as i64;
    std::array::from_fn(|i| if (i as i64) < m { lower as usize } else { lower as usize + 2 })
}

/// Blur each row of `px` (rows are `w` long), the end pixels standing for
/// everything beyond them.
fn blur_rows(px: &mut [Px], w: usize, sigma: f32) {
    if w == 0 || sigma <= 0.05 {
        return;
    }
    if sigma < 2.0 {
        // Small blurs are done exactly: three boxes cannot be made narrow enough.
        let r = (sigma * 3.0).ceil() as isize;
        let mut weights: Vec<f32> = (-r..=r).map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp()).collect();
        let total: f32 = weights.iter().sum();
        weights.iter_mut().for_each(|k| *k /= total);
        px.par_chunks_mut(w).for_each_init(Vec::new, |tmp: &mut Vec<Px>, row| {
            tmp.clear();
            tmp.extend_from_slice(row);
            for (x, out) in row.iter_mut().enumerate() {
                let mut sum = [0.0f32; 4];
                for (k, weight) in weights.iter().enumerate() {
                    let p = tmp[(x as isize + k as isize - r).clamp(0, w as isize - 1) as usize];
                    for c in 0..4 {
                        sum[c] += p[c] as f32 * weight;
                    }
                }
                *out = sum.map(|v| (v + 0.5) as u16);
            }
        });
        return;
    }
    let widths = boxes(sigma);
    px.par_chunks_mut(w).for_each_init(Vec::new, |tmp: &mut Vec<Px>, row| {
        for width in widths {
            let k = (width / 2) as isize;
            if k == 0 {
                continue;
            }
            tmp.clear();
            tmp.extend_from_slice(row);
            let at = |i: isize| tmp[i.clamp(0, w as isize - 1) as usize];
            let mut sum = [0u32; 4];
            for i in -k..=k {
                let p = at(i);
                for c in 0..4 {
                    sum[c] += p[c] as u32;
                }
            }
            let n = width as u32;
            for (x, out) in row.iter_mut().enumerate() {
                *out = sum.map(|s| ((s + n / 2) / n) as u16);
                let (add, drop) = (at(x as isize + k + 1), at(x as isize - k));
                for c in 0..4 {
                    sum[c] = sum[c] + add[c] as u32 - drop[c] as u32;
                }
            }
        }
    });
}

/// Rows become columns.
pub(crate) fn transposed(px: &[Px], w: usize, h: usize) -> Vec<Px> {
    let mut out = vec![PX_ZERO; px.len()];
    if h > 0 {
        out.par_chunks_mut(h).enumerate().for_each(|(x, column)| {
            for (y, p) in column.iter_mut().enumerate() {
                *p = px[y * w + x];
            }
        });
    }
    out
}

/// A Gaussian blur of a `w`×`h` block, in place.
pub(crate) fn gaussian(px: &mut Vec<Px>, w: usize, h: usize, sigma: f32) {
    blur_rows(px, w, sigma);
    let mut turned = transposed(px, w, h);
    blur_rows(&mut turned, h, sigma);
    *px = transposed(&turned, h, w);
}

/// Give every `size`-pixel square of the image the mean of its pixels. The
/// squares are counted from the image's corner, not the block's.
fn mosaic(block: &mut Dense, origin: [i32; 2], size: i32, image: IRect) {
    let (w, h) = (block.w, block.h);
    let cell = |v: i32| v.div_euclid(size);
    let (cx0, cy0) = (cell(origin[0]), cell(origin[1]));
    let (cols, rows) = (cell(origin[0] + w - 1) - cx0 + 1, cell(origin[1] + h - 1) - cy0 + 1);
    let mut sums = vec![[0u64; 4]; (cols * rows).max(0) as usize];
    for y in 0..h {
        let row = ((cell(origin[1] + y) - cy0) * cols) as usize;
        for x in 0..w {
            let p = block.px[(y * w + x) as usize];
            let sum = &mut sums[row + (cell(origin[0] + x) - cx0) as usize];
            for c in 0..4 {
                sum[c] += p[c] as u64;
            }
        }
    }
    // A square cut off by the block's edge is not all there to be averaged;
    // such squares lie outside what will be kept unless the image's own edge
    // is what cut them, and then what is there is all there is.
    let count = |cx: i32, cy: i32| {
        let square = IRect::new(cx * size, cy * size, (cx + 1) * size, (cy + 1) * size);
        square.intersect(image).intersect(IRect::new(origin[0], origin[1], origin[0] + w, origin[1] + h)).area().max(1) as u64
    };
    for y in 0..h {
        let cy = cell(origin[1] + y);
        for x in 0..w {
            let cx = cell(origin[0] + x);
            let (sum, n) = (sums[((cy - cy0) * cols + (cx - cx0)) as usize], count(cx, cy));
            block.px[(y * w + x) as usize] = sum.map(|s| ((s + n / 2) / n) as u16);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(r: u8, g: u8, b: u8) -> Px {
        Rgba::from_u8(r, g, b).to_px()
    }

    fn rgb8(p: Px) -> [u8; 3] {
        [(p[0] >> 8) as u8, (p[1] >> 8) as u8, (p[2] >> 8) as u8]
    }

    #[test]
    fn adjustments_change_colours_and_nothing_else() {
        let mut layer = TileLayer::new(200, 130);
        layer.fill(px(200, 100, 50));
        layer.fill_rect(IRect::new(20, 20, 60, 60), PX_ZERO);
        layer.put(30, 30, [10000, 5000, 0, 20000]);
        let tiles = layer.allocated_tiles();

        let inverted = Effect::Invert.apply(&layer, &ColorSpace::srgb(), None);
        assert_eq!(rgb8(inverted.get(100, 100)), [55, 155, 205]);
        assert_eq!(inverted.get(25, 25), PX_ZERO, "what was empty stays empty");
        assert_eq!(inverted.get(30, 30), [10000, 15000, 20000, 20000], "see-through pixels keep their alpha");
        assert_eq!(inverted.allocated_tiles(), tiles);
        // The tiles of the flat fill were one block of memory and still are.
        assert!(Arc::ptr_eq(inverted.tile_arc(2, 1).unwrap(), inverted.tile_arc(1, 1).unwrap()));
        assert_eq!(rgb8(Effect::Invert.apply(&inverted, &ColorSpace::srgb(), None).get(100, 100)), [200, 100, 50]);

        assert_eq!(rgb8(Effect::Desaturate.apply(&layer, &ColorSpace::srgb(), None).get(100, 100)), [118, 118, 118]);
        let neutral = [
            Effect::BrightnessContrast { brightness: 0.0, contrast: 0.0 },
            Effect::HueSaturation { hue: 0.0, saturation: 0.0, lightness: 0.0 },
            EffectKind::Levels.start(),
            Effect::Posterize { levels: 256 },
        ];
        for effect in neutral {
            let same = effect.apply(&layer, &ColorSpace::srgb(), None).get(100, 100);
            assert!(same.iter().zip(px(200, 100, 50)).all(|(a, b)| a.abs_diff(b) <= 2), "{effect:?} {same:?}");
        }
        let turned =
            Effect::HueSaturation { hue: 120.0, saturation: 0.0, lightness: 0.0 }.apply(&layer, &ColorSpace::srgb(), None).get(100, 100);
        assert_eq!(rgb8(turned), [50, 200, 100], "a third of a turn moves red to green");
        assert_eq!(
            rgb8(Effect::BrightnessContrast { brightness: 1.0, contrast: 0.0 }.apply(&layer, &ColorSpace::srgb(), None).get(100, 100)),
            [255; 3]
        );
        assert_eq!(rgb8(Effect::Threshold { level: 0.5 }.apply(&layer, &ColorSpace::srgb(), None).get(100, 100)), [0; 3]);
        assert_eq!(rgb8(Effect::Posterize { levels: 2 }.apply(&layer, &ColorSpace::srgb(), None).get(100, 100)), [255, 0, 0]);
        let stretched = Effect::Levels { black: 0.2, white: 0.8, gamma: 1.0, out_black: 0.0, out_white: 1.0 };
        assert_eq!(rgb8(stretched.apply(&layer, &ColorSpace::srgb(), None).get(100, 100))[2], 0);
    }

    #[test]
    fn locked_transparency_survives_filters_that_move_paint() {
        let mut layer = TileLayer::new(200, 130);
        layer.fill_rect(IRect::new(40, 30, 100, 100), px(200, 100, 50));
        layer.fill_rect(IRect::new(100, 30, 160, 100), [0, 0, 20000, 20000]);
        let blobs = EffectKind::ALL.iter().map(|k| k.start()).filter(|e| e.moves_paint() && !matches!(e, Effect::Blur { .. }));
        for effect in [Effect::Blur { radius: 8.0 }].into_iter().chain(blobs) {
            let free = effect.apply(&layer, &ColorSpace::srgb(), None);
            let out = effect.apply_for(&layer, &ColorSpace::srgb(), None, true);
            for (x, y) in [(39, 60), (40, 60), (99, 60), (100, 60), (159, 60), (160, 60), (70, 29), (70, 100), (5, 5)] {
                assert_eq!(out.get(x, y)[3], layer.get(x, y)[3], "{effect:?} at {x},{y}");
            }
            assert!(out.get(120, 60).iter().take(3).all(|&c| c <= 20000), "{effect:?} stays premultiplied");
            if matches!(effect, Effect::Blur { .. }) {
                assert!(free.get(38, 60)[3] > 0, "an unlocked blur spreads");
                assert_ne!(out.get(99, 60), layer.get(99, 60), "the colours still run together");
            }
        }
        // Nothing to hold on to: adjustments never touch alpha.
        assert_eq!(
            Effect::Invert.apply_for(&layer, &ColorSpace::srgb(), None, true).get(120, 60),
            Effect::Invert.apply(&layer, &ColorSpace::srgb(), None).get(120, 60)
        );
    }

    #[test]
    fn effects_keep_to_the_selection() {
        let mut layer = TileLayer::new(200, 130);
        layer.fill(px(200, 100, 50));
        let sel = Selection::from_fn(200, 130, IRect::new(40, 30, 140, 100), |x, _| if x < 90 { 255 } else { 128 });
        for effect in EffectKind::ALL.map(|k| k.start()) {
            let out = effect.apply(&layer, &ColorSpace::srgb(), Some(&sel));
            assert_eq!(out.get(39, 60), layer.get(39, 60), "{effect:?}");
            assert_eq!(out.get(150, 60), layer.get(150, 60), "{effect:?}");
            assert_eq!(out.get(60, 110), layer.get(60, 110), "{effect:?}");
            assert_eq!(out.get(199, 129)[3], 65535, "{effect:?}");
        }
        let out = Effect::Invert.apply(&layer, &ColorSpace::srgb(), Some(&sel));
        assert_eq!(rgb8(out.get(60, 60)), [55, 155, 205]);
        let half = rgb8(out.get(120, 60));
        assert!(half[0].abs_diff(127) <= 1 && half[2].abs_diff(128) <= 1, "half selected is half changed: {half:?}");
    }

    #[test]
    fn blurring_spreads_and_keeps_the_amount_of_paint() {
        let mut layer = TileLayer::new(300, 200);
        layer.fill_rect(IRect::new(100, 60, 200, 140), px(255, 0, 0));
        let total = |l: &TileLayer| -> u64 {
            let b = l.bounds();
            (b.y0..b.y1).flat_map(|y| (b.x0..b.x1).map(move |x| (x, y))).map(|(x, y)| l.get(x, y)[3] as u64).sum()
        };
        for radius in [1.0, 8.0] {
            let soft = Effect::Blur { radius }.apply(&layer, &ColorSpace::srgb(), None);
            assert_eq!(soft.get(150, 100), px(255, 0, 0), "the middle is untouched at radius {radius}");
            let (inside, outside) = (soft.get(100, 100)[3] as i32, soft.get(99, 100)[3] as i32);
            assert!(inside > 32768 && outside < 32768 && (inside + outside - 65535).abs() < 700, "{inside} {outside}");
            assert_eq!(soft.get(60, 100), PX_ZERO, "nothing reaches that far");
            let (before, after) = (total(&layer) as f64, total(&soft) as f64);
            assert!((after / before - 1.0).abs() < 0.002, "radius {radius}: {before} became {after}");
            // The corner is rounder than the sides are soft.
            assert!(soft.get(100, 60)[3] < soft.get(100, 100)[3]);
        }
        // A fill that reaches the image's edge is not eaten away there.
        let mut full = TileLayer::new(300, 200);
        full.fill(px(10, 200, 30));
        let soft = Effect::Blur { radius: 12.0 }.apply(&full, &ColorSpace::srgb(), None);
        assert_eq!((soft.get(0, 0), soft.get(299, 100)), (px(10, 200, 30), px(10, 200, 30)));

        // Sharpening leaves flat areas alone and steepens edges.
        let crisp = Effect::Sharpen { amount: 1.0, radius: 2.0, threshold: 0.0 }.apply(
            &Effect::Blur { radius: 3.0 }.apply(&layer, &ColorSpace::srgb(), None),
            &ColorSpace::srgb(),
            None,
        );
        let soft = Effect::Blur { radius: 3.0 }.apply(&layer, &ColorSpace::srgb(), None);
        assert_eq!(crisp.get(150, 100), px(255, 0, 0));
        assert!(crisp.get(101, 100)[3] > soft.get(101, 100)[3] && crisp.get(97, 100)[3] < soft.get(97, 100)[3]);
    }

    #[test]
    fn pixelating_makes_squares_counted_from_the_corner() {
        let mut layer = TileLayer::new(100, 70);
        for y in 0..70 {
            for x in 0..100 {
                layer.put(x, y, px((x * 2) as u8, (y * 3) as u8, 0));
            }
        }
        let out = Effect::Pixelate { size: 8 }.apply(&layer, &ColorSpace::srgb(), None);
        assert_eq!(out.get(16, 16), out.get(23, 23));
        assert_ne!(out.get(23, 23), out.get(24, 23));
        // The mean of 32, 34 … 46 is 39; of 48, 51 … 69 is 58.5.
        let p = rgb8(out.get(20, 20));
        assert!(p[0].abs_diff(39) <= 1 && p[1].abs_diff(58) <= 1, "{p:?}");
        // The last column of squares is cut short by the image and is the mean of what is there.
        assert_eq!(rgb8(out.get(98, 3))[0], rgb8(out.get(99, 3))[0]);
        assert!(rgb8(out.get(99, 3))[0].abs_diff(195) <= 1);
        assert_eq!(out.get(99, 69)[3], 65535);
    }

    #[test]
    fn noise_is_repeatable_and_centred() {
        let mut layer = TileLayer::new(128, 128);
        layer.fill(px(128, 128, 128));
        let noisy = Effect::Noise { amount: 0.2, coloured: true, seed: 7 }.apply(&layer, &ColorSpace::srgb(), None);
        assert_eq!(
            noisy.get(40, 50),
            Effect::Noise { amount: 0.2, coloured: true, seed: 7 }.apply(&layer, &ColorSpace::srgb(), None).get(40, 50)
        );
        assert_ne!(
            noisy.get(40, 50),
            Effect::Noise { amount: 0.2, coloured: true, seed: 8 }.apply(&layer, &ColorSpace::srgb(), None).get(40, 50)
        );
        let (mut sum, mut differ) = (0f64, 0);
        for y in 0..128 {
            for x in 0..128 {
                let p = noisy.get(x, y);
                sum += p[0] as f64 / 65535.0;
                differ += (p[0] != p[1]) as i32;
                assert_eq!(p[3], 65535);
            }
        }
        assert!((sum / 16384.0 - 128.0 / 255.0).abs() < 0.01, "the grain averages out: {}", sum / 16384.0);
        assert!(differ > 15000, "coloured grain differs between channels");
        let grey = Effect::Noise { amount: 0.2, coloured: false, seed: 7 }.apply(&layer, &ColorSpace::srgb(), None).get(40, 50);
        assert!(grey[0] == grey[1] && grey[1] == grey[2]);
    }

    #[test]
    fn sharpening_can_pass_over_what_is_nearly_smooth() {
        let mut layer = TileLayer::new(120, 40);
        layer.fill(px(100, 100, 100));
        layer.fill_rect(IRect::new(40, 0, 80, 40), px(106, 106, 106));
        layer.fill_rect(IRect::new(80, 0, 120, 40), px(220, 220, 220));
        let sharp = |threshold: f32| Effect::Sharpen { amount: 1.0, radius: 2.0, threshold }.apply(&layer, &ColorSpace::srgb(), None);
        let (all, some) = (sharp(0.0), sharp(0.05));
        assert!(all.get(39, 20)[0] < layer.get(39, 20)[0] && all.get(80, 20)[0] > layer.get(80, 20)[0]);
        assert_eq!(some.get(39, 20), layer.get(39, 20));
        assert!(some.get(80, 20)[0] > layer.get(80, 20)[0] && some.get(80, 20)[0] < all.get(80, 20)[0]);
    }

    #[test]
    fn clouds_fill_an_empty_layer_to_its_edges() {
        let layer = TileLayer::new(100, 70);
        let clouds = Effect::Clouds { size: 30.0, detail: 0.5, seed: 4, colours: [[1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 0.0]] };
        let out = clouds.apply(&layer, &ColorSpace::srgb(), None);
        assert_eq!(out.content_bounds(), layer.bounds());
        assert!((0..7000).all(|i| out.get(i % 100, i / 100)[3] >= out.get(i % 100, i / 100)[0]));
        // With the transparency locked there is nothing to colour.
        assert!(clouds.apply_for(&layer, &ColorSpace::srgb(), None, true).content_bounds().is_empty());
    }

    #[test]
    fn blurs_look_over_the_edges_of_an_image_that_repeats() {
        let mut layer = TileLayer::new(150, 100);
        layer.fill(Rgba::WHITE.to_px());
        layer.fill_rect(IRect::new(0, 0, 10, 100), Rgba::BLACK.to_px());
        let blur = Effect::Blur { radius: 4.0 };
        let at = |l: &TileLayer, x: i32| l.get_f(x, 50)[0];
        let plain = blur.apply_for(&layer, &ColorSpace::srgb(), None, false);
        assert!(at(&plain, 149) > 0.99 && at(&plain, 0) < 0.1);
        layer.set_around([true, false]);
        let round = blur.apply_for(&layer, &ColorSpace::srgb(), None, false);
        assert!((0.4..0.6).contains(&at(&round, 149)) && (at(&round, 149) - at(&round, 0)).abs() < 0.15);
        assert!(!round.goes_round());
    }

    #[test]
    fn what_is_offset_comes_in_on_the_other_side() {
        let mut layer = TileLayer::new(100, 70);
        layer.put(90, 60, [1, 2, 3, 65535]);
        let out = Effect::Offset { across: 0.5, down: 0.5 }.apply(&layer, &ColorSpace::srgb(), None);
        assert_eq!(out.content_bounds(), IRect { x0: 40, y0: 25, x1: 41, y1: 26 });
        let back = Effect::Offset { across: 0.5, down: 0.5 }.apply(&out, &ColorSpace::srgb(), None);
        assert_eq!(back.content_bounds(), layer.content_bounds());
        assert_eq!(back.get(90, 60), layer.get(90, 60));
    }

    #[test]
    fn the_ends_of_a_picture_leave_out_specks() {
        let mut bins = vec![0.0; 256];
        bins[51..=204].fill(1.0);
        assert_eq!(ends(&bins), [0.2, 0.8]);
        (bins[0], bins[255]) = (0.1, 0.1);
        assert_eq!(ends(&bins), [0.2, 0.8]);
        bins.fill(0.0);
        assert_eq!(ends(&bins), [0.0, 1.0]);
        bins[90] = 1.0;
        assert_eq!(ends(&bins), [0.0, 1.0]);
    }
}
