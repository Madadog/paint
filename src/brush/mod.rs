//! Brushes: settings, the engine interface and the preset library.

pub mod engines;
pub mod figures;
pub mod hairs;
pub mod hand;
pub mod links;
pub mod meld;
pub mod nib;
pub mod own;
pub mod path;
pub mod presets;
pub mod preview;
pub mod raster;
pub mod retouch;
pub mod ridges;
pub mod sets;
pub mod sheet;
pub mod stick;
pub mod stroke;
pub mod tips;
pub mod warp;
pub mod water;
pub mod wet;

use crate::blend::BlendMode;
use crate::color::{Rgba, Rng};
use crate::colorspace::ColorSpace;
use crate::curve::Curve;
use crate::tiles::{IRect, TileLayer};
pub use figures::{Crossing, Mark};
pub use hairs::{Ferrule, Hairs};
pub use links::{Aim, Link, Sensor};
pub use meld::Meld;
pub use nib::{Cut, Nib};
pub use own::{OwnTip, Paper};
pub use path::{RawSample, StrokePoint};
pub use retouch::{Tones, Touch};
use serde::{Deserialize, Serialize};
pub use sheet::Sheet;
pub use stick::{Medium, Stick};
pub use stroke::{Stroke, StrokeParams, lay_paths, paint_along};
pub use tips::Tip;
pub use warp::Push;
pub use water::Water;

/// The algorithm a brush paints with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EngineKind {
    /// Classic dab stamping: round, square or textured tips, with jitter and grain.
    Stamp,
    /// Paint builds up over time, even while the pen is still.
    Airbrush,
    /// Crisp variable-width line that never darkens where it overlaps itself.
    Ink,
    /// A flat nib held at an angle: thick and thin strokes by direction.
    Calligraphy,
    /// Many individual bristles dragging separate streaks.
    Bristle,
    /// Scattered particles.
    Spray,
    /// Lines that web back to earlier parts of the stroke.
    Sketch,
    /// Hard, unantialiased pixels.
    Pixel,
    /// Drags existing paint along.
    Smudge,
    /// Wet paint that picks up and mixes with what is on the canvas.
    Mixer,
    /// Softens what is under the brush.
    Blur,
    /// Pushes the picture about: along, in, out or round.
    Warp,
    /// Copies from another part of the layer.
    Clone,
    /// Ruled lines that stay put under the dabs that show them.
    Hatch,
    /// Marks in the cells of a grid.
    Grid,
    /// Curves that bow across the stroke.
    Curve,
    /// Threads drawn along behind the pen.
    Thread,
    /// The inside of what the stroke goes round.
    Fill,
    /// Brings out what is under the brush.
    Sharpen,
    /// Makes what is under the brush lighter, darker, more or less colourful.
    Retouch,
    /// Copies from elsewhere, and fits the colours to what is round it.
    Heal,
    /// A stick that wears on the paper, by the laws of it.
    Stick,
    /// Hairs that bend, and paint that goes from them to the canvas and back.
    Hairs,
    /// A film of water that flows, carries pigment along and dries.
    Water,
    /// Tines that part, and ink that follows them.
    Nib,
}

impl EngineKind {
    pub const ALL: [EngineKind; 25] = [
        EngineKind::Stamp,
        EngineKind::Airbrush,
        EngineKind::Ink,
        EngineKind::Calligraphy,
        EngineKind::Bristle,
        EngineKind::Spray,
        EngineKind::Sketch,
        EngineKind::Curve,
        EngineKind::Thread,
        EngineKind::Hatch,
        EngineKind::Grid,
        EngineKind::Fill,
        EngineKind::Stick,
        EngineKind::Hairs,
        EngineKind::Water,
        EngineKind::Nib,
        EngineKind::Pixel,
        EngineKind::Smudge,
        EngineKind::Mixer,
        EngineKind::Blur,
        EngineKind::Sharpen,
        EngineKind::Warp,
        EngineKind::Clone,
        EngineKind::Heal,
        EngineKind::Retouch,
    ];

    pub fn name(self) -> &'static str {
        match self {
            EngineKind::Stamp => "Stamp",
            EngineKind::Airbrush => "Airbrush",
            EngineKind::Ink => "Ink",
            EngineKind::Calligraphy => "Calligraphy",
            EngineKind::Bristle => "Bristle",
            EngineKind::Spray => "Spray",
            EngineKind::Sketch => "Sketch",
            EngineKind::Pixel => "Pixel",
            EngineKind::Smudge => "Smudge",
            EngineKind::Mixer => "Wet mix",
            EngineKind::Blur => "Blur",
            EngineKind::Warp => "Warp",
            EngineKind::Clone => "Clone",
            EngineKind::Hatch => "Hatching",
            EngineKind::Grid => "Grid",
            EngineKind::Curve => "Curves",
            EngineKind::Thread => "Threads",
            EngineKind::Fill => "Fill outline",
            EngineKind::Sharpen => "Sharpen",
            EngineKind::Retouch => "Dodge and burn",
            EngineKind::Heal => "Heal",
            EngineKind::Stick => "Simulated pencil and chalk",
            EngineKind::Hairs => "Simulated hairs and paint",
            EngineKind::Water => "Simulated watercolour",
            EngineKind::Nib => "Simulated pen and ink",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            EngineKind::Stamp => "Stamps a tip along the stroke. The general-purpose engine.",
            EngineKind::Airbrush => "Sprays continuously: linger to build up, move fast for a light mist.",
            EngineKind::Ink => "Sharp, pressure-tapered lines with even opacity. For line art.",
            EngineKind::Calligraphy => "A flat nib at a fixed angle, like a broad-edge pen.",
            EngineKind::Bristle => "Separate bristles leave streaks; press harder to engage more of them.",
            EngineKind::Spray => "Scatters particles within the brush area.",
            EngineKind::Sketch => "Connects to nearby earlier points for shading and webbing.",
            EngineKind::Pixel => "Aliased pixels for pixel art.",
            EngineKind::Smudge => "Smears the paint already on the layer.",
            EngineKind::Mixer => "Loads colour from the canvas and blends it with the brush colour.",
            EngineKind::Blur => "Blurs the layer under the brush.",
            EngineKind::Warp => "Pushes the picture about under the brush without smearing it.",
            EngineKind::Clone => "Paints with pixels from elsewhere. Ctrl-click sets the source.",
            EngineKind::Hatch => "Ruled lines that stay where they are on the image, so that strokes join up.",
            EngineKind::Grid => "Puts marks into the cells of a grid, or makes the image coarse.",
            EngineKind::Curve => "Curves from each place of the stroke back to an earlier one.",
            EngineKind::Thread => "Threads that are pulled along behind the pen and swing out.",
            EngineKind::Fill => "Fills what you draw round, as you draw.",
            EngineKind::Sharpen => "Brings out edges and detail under the brush.",
            EngineKind::Retouch => "Makes what is there lighter, darker, more or less colourful.",
            EngineKind::Heal => "Covers blemishes with texture from elsewhere, in the colours of what is round them.",
            EngineKind::Stick => "Graphite, charcoal, pastel or crayon, worked out from how it presses on the paper and wears.",
            EngineKind::Hairs => "Hairs that bend and trail, and wet paint that goes to the canvas and back, mixes and piles up.",
            EngineKind::Water => "Water that flows on the paper, carries pigment to its edges and leaves it there as it dries.",
            EngineKind::Nib => {
                "Tines that part as they are pressed, with ink that keeps up with them or breaks off, and creeps into the paper."
            }
        }
    }

    /// Direct engines edit the layer's pixels in place instead of depositing
    /// into the stroke buffer, so stroke opacity and erasing do not apply.
    pub fn is_direct(self) -> bool {
        matches!(
            self,
            EngineKind::Smudge | EngineKind::Mixer | EngineKind::Blur | EngineKind::Sharpen | EngineKind::Warp | EngineKind::Hairs
        )
    }
}

/// What steers the tip's rotation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Rotation {
    Fixed,
    /// Follows the direction of travel.
    Direction,
    /// Follows the pen's tilt direction.
    Tilt,
}

impl Rotation {
    pub const ALL: [Rotation; 3] = [Rotation::Fixed, Rotation::Direction, Rotation::Tilt];

    pub fn name(self) -> &'static str {
        match self {
            Rotation::Fixed => "Fixed",
            Rotation::Direction => "Stroke direction",
            Rotation::Tilt => "Pen tilt",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SketchMode {
    Sketchy,
    Shaded,
    Web,
    Fur,
}

impl SketchMode {
    pub const ALL: [SketchMode; 4] = [SketchMode::Sketchy, SketchMode::Shaded, SketchMode::Web, SketchMode::Fur];

    pub fn name(self) -> &'static str {
        match self {
            SketchMode::Sketchy => "Sketchy",
            SketchMode::Shaded => "Shaded",
            SketchMode::Web => "Web",
            SketchMode::Fur => "Fur",
        }
    }
}

/// What the colours of a tip that has some are for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TipColour {
    /// Nothing: the tip paints with the colour in hand.
    #[default]
    Paint,
    /// They go down as they are, like a rubber stamp.
    Own,
    /// The colour in hand, lighter and darker as the tip is: thick paint.
    Light,
}

impl TipColour {
    pub const ALL: [TipColour; 3] = [TipColour::Paint, TipColour::Own, TipColour::Light];

    pub fn name(self) -> &'static str {
        match self {
            TipColour::Paint => "The colour in hand",
            TipColour::Own => "Its own colours",
            TipColour::Light => "Its light and shade",
        }
    }
}

/// What a stroke is painted with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Paints {
    /// The colour in hand.
    #[default]
    Colour,
    /// Which way a surface faces, as games keep it: red is right, green up.
    Normals,
    /// The same with green down.
    NormalsDown,
}

impl Paints {
    pub const ALL: [Paints; 3] = [Paints::Colour, Paints::Normals, Paints::NormalsDown];

    pub fn name(self) -> &'static str {
        match self {
            Paints::Colour => "The colour in hand",
            Paints::Normals => "A normal map",
            Paints::NormalsDown => "A normal map, green down",
        }
    }
}

/// What the spacing of dabs is a fraction of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Spread {
    /// The size of the tip.
    #[default]
    Size,
    /// How far the tip reaches the way the stroke goes: less for a flat one
    /// that goes broadside.
    Reach,
    /// Grows ever slower with the size, so that large brushes stay smooth.
    Root,
}

impl Spread {
    pub const ALL: [Spread; 3] = [Spread::Size, Spread::Reach, Spread::Root];

    pub fn name(self) -> &'static str {
        match self {
            Spread::Size => "Of the size",
            Spread::Reach => "Of the reach",
            Spread::Root => "Automatic",
        }
    }
}

/// Where scattered dabs may go.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ScatterWay {
    #[default]
    Around,
    Along,
    Across,
}

impl ScatterWay {
    pub const ALL: [ScatterWay; 3] = [ScatterWay::Around, ScatterWay::Along, ScatterWay::Across];

    pub fn name(self) -> &'static str {
        match self {
            ScatterWay::Around => "All round",
            ScatterWay::Along => "Along the stroke",
            ScatterWay::Across => "Across the stroke",
        }
    }
}

/// How paper shows in what is painted on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum GrainMode {
    /// Light strokes catch the high places only, firm ones fill the low.
    #[default]
    Tooth,
    Meld(Meld),
    /// The same, and a light touch leaves less paint.
    Press(Meld),
}

impl GrainMode {
    /// What is left of `m` on paper that stands `high`. `touch` is how
    /// firmly it is pressed there.
    #[inline]
    fn apply(self, m: f32, high: f32, depth: f32, touch: f32, pressure: f32) -> f32 {
        match self {
            GrainMode::Tooth => m * tooth(high, depth * touch, pressure),
            GrainMode::Meld(meld) => m + (meld.apply(m, high) - m) * depth * touch,
            GrainMode::Press(meld) => {
                let left = match meld {
                    Meld::Subtract => meld.apply(m, high + 1.0 - touch),
                    Meld::LinearBurn => meld.apply(m, high - 1.0 + touch),
                    _ => meld.apply(m, high) * touch,
                };
                m + (left - m) * depth
            }
        }
    }
}

/// How much pigment the paper takes at a given tooth height: light pressure
/// only catches the peaks, heavy pressure fills the valleys.
#[inline]
fn tooth(height: f32, depth: f32, pressure: f32) -> f32 {
    let threshold = 0.15 + 0.75 * (1.0 - pressure);
    let t = ((height - (threshold - 0.25)) / 0.5).clamp(0.0, 1.0);
    1.0 - depth * (1.0 - t * t * (3.0 - 2.0 * t))
}

/// A second brush that paints along with the first and takes away from it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Second {
    pub brush: Brush,
    pub meld: Meld,
    /// How large it is beside the first.
    pub scale: f32,
}

/// All the settings of a brush. Not every engine uses every field.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Brush {
    pub name: String,
    pub engine: EngineKind,

    /// Diameter in document pixels.
    pub size: f32,
    /// Ceiling on the opacity of a whole stroke.
    pub opacity: f32,
    /// Paint deposited by each dab.
    pub flow: f32,
    pub hardness: f32,
    /// Dab spacing as a fraction of the diameter.
    pub spacing: f32,
    /// Tip rotation in degrees.
    pub angle: f32,
    /// Minor/major axis ratio of the tip.
    pub roundness: f32,
    /// Stabiliser strength, `0..=1`.
    pub smoothing: f32,
    /// And what else steadies the hand.
    #[serde(skip_serializing_if = "hand::Hand::is_none")]
    pub hand: hand::Hand,
    pub blend: BlendMode,
    pub erase: bool,

    /// How strongly pressure scales size (0 = not at all, 1 = down to nothing).
    pub size_pressure: f32,
    /// How strongly pressure scales flow.
    pub flow_pressure: f32,
    /// Speed's effect on size: positive thins fast strokes, negative thickens them.
    pub size_speed: f32,
    /// Speed's effect on flow, likewise.
    pub flow_speed: f32,
    pub rotation: Rotation,
    /// How much leaning the pen stretches the tip.
    pub tilt_stretch: f32,

    pub jitter_size: f32,
    pub jitter_angle: f32,
    /// Random offset of each dab, as a fraction of the diameter.
    pub scatter: f32,
    pub jitter_flow: f32,
    pub jitter_hue: f32,
    pub jitter_sat: f32,
    pub jitter_val: f32,

    pub tip: Tip,
    /// The tip made from a picture, if the brush has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own_tip: Option<std::sync::Arc<OwnTip>>,
    pub tip_colour: TipColour,
    /// Turn the tip over, left to right and top to bottom, as chance has it.
    pub flip: [bool; 2],
    /// How many of a dab's pixels are left out, 0 to 1.
    pub speckle: f32,
    /// How unevenly the others are painted.
    pub roughness: f32,
    /// Every pixel whole or not at all: how much paint it takes for one to
    /// be whole, or 0 to have them in between.
    pub cut: f32,
    /// How the paint thins out from the middle of the tip to its edge, for
    /// round and square ones, in place of a plain soft edge.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub falloff: Option<Curve>,
    /// Go on painting while the pen is held still, `rate` dabs a second.
    pub hold: bool,
    pub spread: Spread,
    /// How many dabs there are at each place.
    pub count: u32,
    pub scatter_way: ScatterWay,
    /// What the pen and chance do to it, beyond the simple settings above.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Link>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub second: Option<Box<Second>>,
    /// Paper texture strength.
    pub grain: f32,
    pub grain_scale: f32,
    pub grain_mode: GrainMode,
    /// Paper made from a picture, used instead of what is built in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paper: Option<std::sync::Arc<Paper>>,

    /// Airbrush / spray: deposits per second.
    pub rate: f32,
    /// Bristle engine: number of bristles.
    pub bristles: u32,
    /// Bristle and sketch engines: line width in pixels.
    pub fibre_width: f32,
    /// Spray: particles per dab. Sketch: chance of each connection.
    pub density: f32,
    /// Spray: particle size as a fraction of the brush size.
    pub particle_size: f32,
    pub sketch: SketchMode,
    /// Smudge, blur and warp strength.
    pub strength: f32,
    /// Warp: what it does to the picture.
    pub push: Push,
    /// Retouching: what it does, and to which tones most.
    pub touch: Touch,
    pub tones: Tones,
    /// Healing: looks for somewhere to copy from by itself.
    pub find: bool,
    /// Cloning and healing: copies what all layers show, not the one.
    pub from_all: bool,
    /// Smudge: how much of its own colour the brush adds.
    pub paint: f32,
    /// Smudge: drag the one colour that is under the brush, not the paint
    /// as it lies.
    pub dull: bool,
    /// Wet mix: how much canvas colour replaces the brush colour.
    pub wetness: f32,
    /// Wet mix: how quickly the brush takes on the colour beneath it.
    pub pickup: f32,
    /// Smudge and wet mix: colours mix as paint does, not as light.
    pub pigment: bool,

    /// Paint gathers at the edges of the stroke and thins within.
    pub wet_edge: f32,
    /// What a stamping brush paints.
    pub paints: Paints,
    /// Hatching: from one line to the next. Curves: from the start of one
    /// to that of the next. In pixels.
    pub gap: f32,
    /// How the ruled lines cross.
    pub crossing: Crossing,
    /// Grid: how many marks there are across a cell. Hatching: how many
    /// steps a linked gap has.
    pub divide: u32,
    /// What is in the cells of a grid.
    pub mark: Mark,
    /// How much of a cell is left bare round the mark.
    pub margin: f32,
    /// The marks take their colours from the image.
    pub from_image: bool,
    /// Curves: how far back along the stroke they go, in pixels.
    pub reach: f32,
    /// They keep closer to the straight line.
    pub taut: bool,
    /// Draw the stroke itself too.
    pub spine: bool,
    /// Simulated brushes: what they paint on.
    pub sheet: Sheet,
    /// Simulated pens.
    #[serde(skip_serializing_if = "Nib::is_usual")]
    pub nib: Nib,
    /// Simulated watercolour.
    #[serde(skip_serializing_if = "Water::is_usual")]
    pub water: Water,
    /// Simulated brushes of hairs.
    #[serde(skip_serializing_if = "Hairs::is_usual")]
    pub hairs: Hairs,
    /// Simulated pencils and chalks.
    #[serde(skip_serializing_if = "Stick::is_usual")]
    pub stick: Stick,
    /// Threads: how firmly the slackest is pulled along,
    pub pull: f32,
    /// how many times as firmly the tightest is,
    pub fan: f32,
    /// and how much they swing.
    pub swing: f32,
}

impl Default for Brush {
    fn default() -> Self {
        Self {
            name: "Brush".to_owned(),
            engine: EngineKind::Stamp,
            size: 20.0,
            opacity: 1.0,
            flow: 1.0,
            hardness: 0.8,
            spacing: 0.1,
            angle: 0.0,
            roundness: 1.0,
            smoothing: 0.15,
            hand: hand::Hand::default(),
            blend: BlendMode::Normal,
            erase: false,
            size_pressure: 0.0,
            flow_pressure: 0.0,
            size_speed: 0.0,
            flow_speed: 0.0,
            rotation: Rotation::Fixed,
            tilt_stretch: 0.0,
            jitter_size: 0.0,
            jitter_angle: 0.0,
            scatter: 0.0,
            jitter_flow: 0.0,
            jitter_hue: 0.0,
            jitter_sat: 0.0,
            jitter_val: 0.0,
            tip: Tip::Round,
            own_tip: None,
            tip_colour: TipColour::Paint,
            flip: [false; 2],
            speckle: 0.0,
            roughness: 0.0,
            cut: 0.0,
            falloff: None,
            hold: false,
            spread: Spread::Size,
            count: 1,
            scatter_way: ScatterWay::Around,
            links: Vec::new(),
            second: None,
            grain: 0.0,
            grain_scale: 1.0,
            grain_mode: GrainMode::Tooth,
            paper: None,
            rate: 30.0,
            bristles: 40,
            fibre_width: 1.0,
            density: 20.0,
            particle_size: 0.08,
            sketch: SketchMode::Sketchy,
            strength: 0.7,
            push: Push::Along,
            touch: Touch::Lighten,
            tones: Tones::Middle,
            find: true,
            from_all: false,
            paint: 0.0,
            dull: false,
            wetness: 0.6,
            pickup: 0.3,
            pigment: false,
            wet_edge: 0.0,
            paints: Paints::Colour,
            gap: 8.0,
            crossing: Crossing::None,
            divide: 1,
            mark: Mark::Round,
            margin: 0.0,
            from_image: false,
            reach: 120.0,
            taut: false,
            spine: true,
            sheet: Sheet::default(),
            nib: Nib::default(),
            water: Water::default(),
            hairs: Hairs::default(),
            stick: Stick::default(),
            pull: 1.0,
            fan: 4.0,
            swing: 0.7,
        }
    }
}

pub const MIN_BRUSH_SIZE: f32 = 1.0;
pub const MAX_BRUSH_SIZE: f32 = 1000.0;

impl Brush {
    /// The picture of the tip for the `n`th dab, or `None` for one that is
    /// worked out, and its colours if they are to be used.
    pub fn tip_at(&self, p: &StrokePoint, n: usize) -> (Option<&tips::TipMask>, Option<&own::Tint>) {
        match &self.own_tip {
            Some(own) if self.tip == Tip::Own => {
                let (mask, tint) = own.at(p, n);
                (Some(mask), tint.filter(|_| self.tip_colour != TipColour::Paint))
            }
            _ => (self.tip.mask(), None),
        }
    }

    fn speed_factor(amount: f32, speed: f32) -> f32 {
        if amount >= 0.0 { 1.0 - amount * speed } else { 1.0 + amount * (1.0 - speed) }
    }

    /// Size multiplier from pressure and speed at a path point.
    pub fn size_factor(&self, p: &StrokePoint) -> f32 {
        let pressure = 1.0 - self.size_pressure * (1.0 - p.pressure);
        (pressure * Self::speed_factor(self.size_speed, p.speed) * self.link(Aim::Size, p)).clamp(0.0, 1.0) * (1.0 - p.less)
    }

    /// Dab radius in pixels at a path point.
    pub fn radius_at(&self, p: &StrokePoint) -> f32 {
        (self.size * 0.5 * self.size_factor(p)).max(0.05)
    }

    /// Per-dab deposit at a path point.
    pub fn flow_at(&self, p: &StrokePoint) -> f32 {
        let pressure = 1.0 - self.flow_pressure * (1.0 - p.pressure);
        (self.flow * pressure * Self::speed_factor(self.flow_speed, p.speed) * self.link(Aim::Flow, p)).clamp(0.0, 1.0)
    }

    /// The most a dab at a path point may cover, if that changes along the
    /// stroke.
    pub fn most_at(&self, p: &StrokePoint) -> Option<f32> {
        self.links.iter().any(|l| l.to == Aim::Opacity).then(|| self.link(Aim::Opacity, p))
    }

    /// What the links make of something, as what to multiply it by.
    pub fn link(&self, to: Aim, p: &StrokePoint) -> f32 {
        if self.links.is_empty() { 1.0 } else { links::scale(&self.links, to, p) }
    }

    pub fn hardness_at(&self, p: &StrokePoint) -> f32 {
        self.hardness * self.link(Aim::Hardness, p)
    }

    /// Tip rotation in radians at a path point.
    pub fn angle_at(&self, p: &StrokePoint) -> f32 {
        let base = self.angle.to_radians() + links::shift(&self.links, Aim::Angle, p) * std::f32::consts::PI;
        match self.rotation {
            Rotation::Fixed => base,
            Rotation::Direction => base + p.dir,
            Rotation::Tilt => {
                if p.tilt.length_sq() > 1e-4 {
                    base + p.tilt.y.atan2(p.tilt.x)
                } else {
                    base
                }
            }
        }
    }

    /// Tip roundness after tilt stretching.
    pub fn roundness_at(&self, p: &StrokePoint) -> f32 {
        let stretch = 1.0 - self.tilt_stretch * p.tilt.length().min(1.0) * 0.85;
        (self.roundness * stretch * self.link(Aim::Roundness, p)).clamp(0.03, 1.0)
    }

    /// How far on the dab after one at a path point comes.
    pub fn step_at(&self, p: &StrokePoint) -> f32 {
        let size = self.radius_at(p) * 2.0;
        let of = match self.spread {
            Spread::Size => size,
            Spread::Reach => {
                // Across an ellipse, the way the stroke goes.
                let (s, c) = (p.dir - self.angle_at(p)).sin_cos();
                let [wide, high] = match &self.own_tip {
                    Some(own) if self.tip == Tip::Own => own.extent,
                    _ => [1.0, 1.0],
                };
                size / ((c / wide).powi(2) + (s / (high * self.roundness_at(p))).powi(2)).sqrt()
            }
            Spread::Root => size.max(1.0).sqrt(),
        };
        (self.spacing * of * self.link(Aim::Spacing, p)).max(0.5)
    }

    /// Whether it changes the layer's pixels in place; see
    /// [`EngineKind::is_direct`].
    pub fn is_direct(&self) -> bool {
        self.engine.is_direct() || self.engine == EngineKind::Grid && self.from_image
    }

    /// Whether what it paints is still wet when the pen is lifted.
    pub fn stays_wet(&self) -> bool {
        self.engine == EngineKind::Water && self.water.stays && self.second.is_none() && self.wet_edge <= 0.0
    }

    /// Whether it copies from a place that is to be picked first.
    pub fn is_cloning(&self) -> bool {
        self.engine == EngineKind::Clone || self.engine == EngineKind::Heal && !self.find
    }

    pub fn clamp_size(&mut self) {
        self.size = self.size.clamp(MIN_BRUSH_SIZE, MAX_BRUSH_SIZE);
    }
}

/// What an engine paints onto.
pub struct PaintCtx<'a> {
    /// The active layer. Direct engines write here; others may read it.
    pub layer: &'a mut TileLayer,
    /// The stroke buffer that indirect engines deposit into.
    pub buf: &'a mut TileLayer,
    /// The layer as it was when the stroke began.
    pub snapshot: &'a TileLayer,
    /// How high dry paint stands on it.
    pub ridges: &'a ridges::Ridges,
    /// Where the warp engine has pushed the picture in this stroke.
    pub bent: &'a mut warp::Bent,
    /// What the strokes of a filling brush go round.
    pub outlines: &'a mut Vec<Vec<eframe::egui::Vec2>>,
    /// The canvas rectangle; nothing may be drawn outside it.
    pub clip: IRect,
    /// Accumulates everything this call touched.
    pub dirty: IRect,
    pub rng: &'a mut Rng,
    pub color: Rgba,
    /// What the image's numbers mean, for tips with colours of their own.
    pub space: &'a ColorSpace,
    pub alpha_lock: bool,
    /// Clone engine: offset from the brush to its source, in pixels.
    pub clone_offset: [i32; 2],
}

/// A brush algorithm. One instance lives for one stroke.
pub trait Engine: Send {
    /// The pen touched down at `p`.
    fn begin(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, p: &StrokePoint);
    /// The pen moved along a short straight piece.
    fn segment(&mut self, cx: &mut PaintCtx<'_>, brush: &Brush, a: &StrokePoint, b: &StrokePoint);
    /// All the pieces there are for now have been given.
    fn settle(&mut self, _cx: &mut PaintCtx<'_>, _brush: &Brush) {}
    /// Time passed with the pen resting at `p`.
    fn tick(&mut self, _cx: &mut PaintCtx<'_>, _brush: &Brush, _p: &StrokePoint, _dt: f32) {}
    /// The pen lifted.
    fn end(&mut self, _cx: &mut PaintCtx<'_>, _brush: &Brush, _p: &StrokePoint) {}
    /// The water it has on the paper, if that is what it paints with.
    fn water(&mut self) -> Option<water::WaterEngine> {
        None
    }
    /// How high the paint stands that it has left: where, in squares of how
    /// many pixels, and how high each.
    fn heights(&self) -> Vec<ridges::Patch> {
        Vec::new()
    }
}

pub fn make_engine(kind: EngineKind) -> Box<dyn Engine> {
    use engines::*;
    match kind {
        EngineKind::Stamp | EngineKind::Hatch | EngineKind::Retouch => Box::new(StampEngine::default()),
        EngineKind::Airbrush => Box::new(AirbrushEngine::default()),
        EngineKind::Ink => Box::new(InkEngine),
        EngineKind::Calligraphy => Box::new(CalligraphyEngine::default()),
        EngineKind::Bristle => Box::new(BristleEngine::default()),
        EngineKind::Spray => Box::new(SprayEngine::default()),
        EngineKind::Sketch => Box::new(SketchEngine::default()),
        EngineKind::Pixel => Box::new(PixelEngine::default()),
        EngineKind::Smudge => Box::new(SmudgeEngine::default()),
        EngineKind::Mixer => Box::new(MixerEngine::default()),
        EngineKind::Blur | EngineKind::Sharpen => Box::new(BlurEngine::default()),
        EngineKind::Warp => Box::new(warp::WarpEngine::default()),
        EngineKind::Clone | EngineKind::Heal => Box::new(CloneEngine::default()),
        EngineKind::Grid => Box::new(figures::GridEngine::default()),
        EngineKind::Curve => Box::new(figures::CurveEngine::default()),
        EngineKind::Thread => Box::new(figures::ThreadEngine::default()),
        EngineKind::Fill => Box::new(figures::FillEngine::default()),
        EngineKind::Stick => Box::new(stick::StickEngine::default()),
        EngineKind::Hairs => Box::new(hairs::HairsEngine::default()),
        EngineKind::Water => Box::new(water::WaterEngine::default()),
        EngineKind::Nib => Box::new(nib::NibEngine::default()),
    }
}
