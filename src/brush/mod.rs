//! Brushes: settings, the engine interface and the preset library.

pub mod engines;
pub mod path;
pub mod presets;
pub mod preview;
pub mod raster;
pub mod stroke;
pub mod tips;

use crate::blend::BlendMode;
use crate::color::{Rgba, Rng};
use crate::tiles::{IRect, TileLayer};
pub use path::{RawSample, StrokePoint};
use serde::{Deserialize, Serialize};
pub use stroke::{Stroke, StrokeParams, lay_paths};
pub use tips::Tip;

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
    /// Copies from another part of the layer.
    Clone,
}

impl EngineKind {
    pub const ALL: [EngineKind; 12] = [
        EngineKind::Stamp,
        EngineKind::Airbrush,
        EngineKind::Ink,
        EngineKind::Calligraphy,
        EngineKind::Bristle,
        EngineKind::Spray,
        EngineKind::Sketch,
        EngineKind::Pixel,
        EngineKind::Smudge,
        EngineKind::Mixer,
        EngineKind::Blur,
        EngineKind::Clone,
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
            EngineKind::Clone => "Clone",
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
            EngineKind::Clone => "Paints with pixels from elsewhere. Ctrl-click sets the source.",
        }
    }

    /// Direct engines edit the layer's pixels in place instead of depositing
    /// into the stroke buffer, so stroke opacity and erasing do not apply.
    pub fn is_direct(self) -> bool {
        matches!(self, EngineKind::Smudge | EngineKind::Mixer | EngineKind::Blur)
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
    pub own_tip: Option<std::sync::Arc<tips::OwnTip>>,
    /// Paper texture strength.
    pub grain: f32,
    pub grain_scale: f32,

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
    /// Smudge and blur strength.
    pub strength: f32,
    /// Wet mix: how much canvas colour replaces the brush colour.
    pub wetness: f32,
    /// Wet mix: how quickly the brush takes on the colour beneath it.
    pub pickup: f32,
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
            grain: 0.0,
            grain_scale: 1.0,
            rate: 30.0,
            bristles: 40,
            fibre_width: 1.0,
            density: 20.0,
            particle_size: 0.08,
            sketch: SketchMode::Sketchy,
            strength: 0.7,
            wetness: 0.6,
            pickup: 0.3,
        }
    }
}

pub const MIN_BRUSH_SIZE: f32 = 1.0;
pub const MAX_BRUSH_SIZE: f32 = 1000.0;

impl Brush {
    /// The picture of the tip, or `None` for one that is worked out.
    pub fn tip_mask(&self) -> Option<&tips::TipMask> {
        match &self.own_tip {
            Some(own) if self.tip == Tip::Own => Some(own.mask()),
            _ => self.tip.mask(),
        }
    }

    fn speed_factor(amount: f32, speed: f32) -> f32 {
        if amount >= 0.0 { 1.0 - amount * speed } else { 1.0 + amount * (1.0 - speed) }
    }

    /// Size multiplier from pressure and speed at a path point.
    pub fn size_factor(&self, p: &StrokePoint) -> f32 {
        let pressure = 1.0 - self.size_pressure * (1.0 - p.pressure);
        (pressure * Self::speed_factor(self.size_speed, p.speed)).clamp(0.0, 1.0)
    }

    /// Dab radius in pixels at a path point.
    pub fn radius_at(&self, p: &StrokePoint) -> f32 {
        (self.size * 0.5 * self.size_factor(p)).max(0.05)
    }

    /// Per-dab deposit at a path point.
    pub fn flow_at(&self, p: &StrokePoint) -> f32 {
        let pressure = 1.0 - self.flow_pressure * (1.0 - p.pressure);
        (self.flow * pressure * Self::speed_factor(self.flow_speed, p.speed)).clamp(0.0, 1.0)
    }

    /// Tip rotation in radians at a path point.
    pub fn angle_at(&self, p: &StrokePoint) -> f32 {
        let base = self.angle.to_radians();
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
        (self.roundness * (1.0 - self.tilt_stretch * p.tilt.length().min(1.0) * 0.85)).clamp(0.03, 1.0)
    }

    /// Distance between dabs for a given radius.
    pub fn step_for(&self, radius: f32) -> f32 {
        (self.spacing * radius * 2.0).max(0.5)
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
    /// The canvas rectangle; nothing may be drawn outside it.
    pub clip: IRect,
    /// Accumulates everything this call touched.
    pub dirty: IRect,
    pub rng: &'a mut Rng,
    pub color: Rgba,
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
    /// Time passed with the pen resting at `p`.
    fn tick(&mut self, _cx: &mut PaintCtx<'_>, _brush: &Brush, _p: &StrokePoint, _dt: f32) {}
    /// The pen lifted.
    fn end(&mut self, _cx: &mut PaintCtx<'_>, _brush: &Brush, _p: &StrokePoint) {}
}

pub fn make_engine(kind: EngineKind) -> Box<dyn Engine> {
    use engines::*;
    match kind {
        EngineKind::Stamp => Box::new(StampEngine::default()),
        EngineKind::Airbrush => Box::new(AirbrushEngine::default()),
        EngineKind::Ink => Box::new(InkEngine),
        EngineKind::Calligraphy => Box::new(CalligraphyEngine::default()),
        EngineKind::Bristle => Box::new(BristleEngine::default()),
        EngineKind::Spray => Box::new(SprayEngine::default()),
        EngineKind::Sketch => Box::new(SketchEngine::default()),
        EngineKind::Pixel => Box::new(PixelEngine::default()),
        EngineKind::Smudge => Box::new(SmudgeEngine::default()),
        EngineKind::Mixer => Box::new(MixerEngine::default()),
        EngineKind::Blur => Box::new(BlurEngine::default()),
        EngineKind::Clone => Box::new(CloneEngine::default()),
    }
}
