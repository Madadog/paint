//! Layer effects: shadows, glows, outlines, bevels and what is laid over the
//! paint, made from the shape of what a layer or group shows, every time it is shown. The
//! paint itself stays as it is.
//!
//! What an effect puts where depends on paint some way off. It is worked out
//! in blocks of a few tiles, for each of which the shape is taken from a
//! larger area around it.

use crate::blend::{BlendMode, blend, blend_at};
use crate::brush::tips::hash2;
use crate::color::{Pf, Rgba, scale_pf};
use crate::composite::{Work, shape_tile};
use crate::curve::Curve;
use crate::document::{DocState, Layer, StrokeMode, StrokeOverlay};
use crate::filters::place_in;
use crate::relief::{Relief, Slope};
use crate::tiles::{IRect, TILE, TILE_AREA};
use crate::veil::{Cover, Veil, Weave};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// The most of any effect there can be on a layer.
pub const MOST: usize = 24;
pub const LARGEST: f32 = 250.0;
pub const FURTHEST: f32 = 500.0;

/// Where an outline goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Place {
    #[default]
    Outside,
    Centre,
    Inside,
}

impl Place {
    pub const ALL: [Place; 3] = [Place::Outside, Place::Centre, Place::Inside];

    pub fn name(self) -> &'static str {
        match self {
            Place::Outside => "Outside",
            Place::Centre => "Centre",
            Place::Inside => "Inside",
        }
    }
}

/// What an effect does, in the order they are laid down.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum LookKind {
    Shadow,
    Glow,
    Pattern,
    Gradient,
    Colour,
    Satin,
    InnerGlow,
    InnerShadow,
    Outline,
    Bevel,
}

impl LookKind {
    /// In the order they are laid down.
    pub const ALL: [LookKind; 10] = [
        LookKind::Shadow,
        LookKind::Glow,
        LookKind::Pattern,
        LookKind::Gradient,
        LookKind::Colour,
        LookKind::Satin,
        LookKind::InnerGlow,
        LookKind::InnerShadow,
        LookKind::Outline,
        LookKind::Bevel,
    ];

    pub fn name(self) -> &'static str {
        match self {
            LookKind::Shadow => "Shadow",
            LookKind::Glow => "Glow",
            LookKind::Pattern => "Pattern",
            LookKind::Gradient => "Gradient",
            LookKind::Colour => "Colour",
            LookKind::Satin => "Satin",
            LookKind::InnerGlow => "Inner Glow",
            LookKind::InnerShadow => "Inner Shadow",
            LookKind::Outline => "Outline",
            LookKind::Bevel => "Bevel",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            LookKind::Shadow => "What the layer throws on what is below it",
            LookKind::Glow => "Light around it",
            LookKind::Pattern => "A picture that repeats, all over it",
            LookKind::Gradient => "A gradient all over it",
            LookKind::Colour => "One colour all over it",
            LookKind::Satin => "Folds of light and shade that follow its shape, as on cloth",
            LookKind::InnerGlow => "Light along its edges, on the inside",
            LookKind::InnerShadow => "A shadow of its edges on it, as if it were cut out",
            LookKind::Outline => "A line around it",
            LookKind::Bevel => "Its edges raised or sunk, with a light on them",
        }
    }

    /// Whether it falls to one side.
    pub fn is_thrown(self) -> bool {
        matches!(self, LookKind::Shadow | LookKind::InnerShadow)
    }

    /// Whether it goes by where the light comes from.
    pub fn is_lit(self) -> bool {
        self.is_thrown() || self == LookKind::Bevel
    }

    pub fn has_distance(self) -> bool {
        self.is_thrown() || self == LookKind::Satin
    }

    pub fn has_spread(self) -> bool {
        matches!(self, LookKind::Shadow | LookKind::Glow | LookKind::InnerGlow | LookKind::InnerShadow)
    }

    pub fn has_size(self) -> bool {
        !self.covers()
    }

    /// Whether it can be of a gradient that goes outwards with it.
    pub fn glows(self) -> bool {
        matches!(self, LookKind::Glow | LookKind::InnerGlow)
    }

    pub fn has_range(self) -> bool {
        self.glows() || self == LookKind::Bevel
    }

    /// Whether it is all over the layer, whatever shape that has.
    pub fn covers(self) -> bool {
        matches!(self, LookKind::Colour | LookKind::Gradient | LookKind::Pattern)
    }

    /// Whether it lies on the layer, and so ends where that does.
    fn within(self) -> bool {
        self.inner() || self == LookKind::Satin
    }

    /// Whether it fades in a way that can be given a shape.
    pub fn has_contour(self) -> bool {
        !self.covers() && self != LookKind::Outline
    }

    /// Whether it goes by where the layer is not.
    fn inner(self) -> bool {
        matches!(self, LookKind::InnerGlow | LookKind::InnerShadow)
    }
}

pub mod hex {
    use crate::color::Rgba;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(c: &Rgba, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&c.hex())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Rgba, D::Error> {
        Ok(Rgba::parse_hex(&String::deserialize(d)?).unwrap_or(Rgba::BLACK))
    }
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

fn is_one(v: &f32) -> bool {
    *v == 1.0
}

/// One effect.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub on: bool,
    pub kind: LookKind,
    /// In sRGB, as the pickers and the files have it.
    #[serde(with = "hex")]
    pub colour: Rgba,
    pub opacity: f32,
    pub blend: BlendMode,
    /// How far it goes, or how wide the outline is, in pixels.
    pub size: f32,
    /// How much of that is solid, from 0 to 1.
    pub spread: f32,
    /// Of a glow or a slope, what share of the way up is as far as it gets:
    /// with less than all it is there in full sooner.
    #[serde(skip_serializing_if = "is_one")]
    pub range: f32,
    /// How much of what fades does so in specks, from 0 to 1.
    #[serde(skip_serializing_if = "is_zero")]
    pub noise: f32,
    /// Where the light comes from, in degrees: 0 is the right and 90 above.
    /// Of a gradient, a pattern or satin, which way it runs.
    pub angle: f32,
    pub distance: f32,
    pub place: Place,
    /// The other way round: a gradient from its end, satin dark where it
    /// would be light, a bevel sunk, a glow from the middle.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub turned: bool,
    /// How it fades: how much there is of it by how much there would be
    /// without. Of a bevel, how its slope rises. None is as it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contour: Option<Curve>,
    /// Of a bevel, what becomes of its light: dark below the middle, light
    /// above it, what lies flat in the middle itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gloss: Option<Curve>,
    /// What some effects are made of: a gradient along them, or a picture,
    /// which of a bevel is how uneven it is. And what only a bevel has.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub veil: Option<Veil>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weave: Option<Weave>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relief: Option<Relief>,
}

impl Default for Look {
    fn default() -> Self {
        Look::new(LookKind::Shadow)
    }
}

impl Look {
    pub fn new(kind: LookKind) -> Self {
        let plain = Self {
            on: true,
            kind,
            colour: Rgba::BLACK,
            opacity: 1.0,
            blend: BlendMode::Normal,
            size: 8.0,
            spread: 0.0,
            range: 1.0,
            noise: 0.0,
            angle: 120.0,
            distance: 0.0,
            place: Place::Outside,
            turned: false,
            contour: None,
            gloss: None,
            veil: None,
            weave: None,
            relief: None,
        };
        match kind {
            LookKind::Shadow | LookKind::InnerShadow => Self { opacity: 0.6, blend: BlendMode::Multiply, distance: 8.0, ..plain },
            LookKind::Glow | LookKind::InnerGlow => {
                Self { colour: Rgba::from_u8(255, 240, 170), opacity: 0.8, size: 16.0, range: 0.5, ..plain }
            }
            LookKind::Colour => Self { colour: Rgba::from_u8(200, 60, 50), ..plain },
            LookKind::Outline => Self { size: 4.0, ..plain },
            LookKind::Gradient => Self { angle: 90.0, veil: Some(Veil::default()), ..plain },
            LookKind::Pattern => Self { angle: 0.0, weave: Some(Weave::default()), ..plain },
            LookKind::Satin => {
                let blend = BlendMode::Multiply;
                Self { opacity: 0.5, blend, size: 14.0, angle: 20.0, distance: 11.0, turned: true, ..plain }
            }
            LookKind::Bevel => {
                Self { colour: Rgba::WHITE, opacity: 0.75, blend: BlendMode::Screen, relief: Some(Relief::default()), ..plain }
            }
        }
    }

    /// As it can be worked with, whatever a file says.
    pub fn checked(mut self) -> Self {
        let new = Look::new(self.kind);
        let fix = |v: &mut f32, least: f32, most: f32, otherwise: f32| *v = if v.is_finite() { v.clamp(least, most) } else { otherwise };
        fix(&mut self.opacity, 0.0, 1.0, new.opacity);
        fix(&mut self.size, 0.0, LARGEST, new.size);
        fix(&mut self.spread, 0.0, 1.0, new.spread);
        fix(&mut self.range, if self.kind.has_range() { 0.01 } else { 1.0 }, 1.0, new.range);
        fix(&mut self.noise, 0.0, if self.kind.has_spread() { 1.0 } else { 0.0 }, new.noise);
        fix(&mut self.angle, -360.0, 360.0, new.angle);
        fix(&mut self.distance, 0.0, FURTHEST, new.distance);
        let Rgba { r, g, b, .. } = self.colour;
        if ![r, g, b].iter().all(|v| v.is_finite()) {
            self.colour = new.colour;
        }
        let kind = self.kind;
        let line = kind == LookKind::Outline;
        self.veil = self.veil.filter(|_| line || kind.glows() || kind == LookKind::Gradient).map(Veil::checked).or(new.veil);
        // That of a glow goes by the glow alone.
        self.veil.iter_mut().filter(|_| kind.glows()).for_each(|v| v.fitted = false);
        let weave = self.weave.filter(|_| line && self.veil.is_none() || matches!(kind, LookKind::Pattern | LookKind::Bevel));
        self.weave = weave.map(Weave::checked).or(new.weave);
        self.relief = self.relief.filter(|_| kind == LookKind::Bevel).map(Relief::checked).or(new.relief);
        self.contour = self.contour.filter(|c| kind.has_contour() && !c.is_plain());
        self.gloss = self.gloss.filter(|c| kind == LookKind::Bevel && !c.is_plain());
        self
    }

    /// Whether it goes by the box that the layer's paint is in.
    fn is_fitted(&self) -> bool {
        self.veil.as_ref().is_some_and(|v| v.fitted) || self.weave.as_ref().is_some_and(|w| w.fitted)
    }

    fn shown(&self) -> bool {
        let some = self.opacity > 0.0 || self.relief.is_some_and(|r| r.dark_opacity > 0.0);
        self.on && some && (!self.kind.has_size() || self.size > 0.0 || self.kind.has_distance())
    }

    /// Where a shadow falls, in whole pixels.
    fn offset(&self) -> (i32, i32) {
        if !self.kind.is_thrown() {
            return (0, 0);
        }
        self.away()
    }

    /// The way from the light, as far as the distance goes.
    fn away(&self) -> (i32, i32) {
        let (sin, cos) = self.angle.to_radians().sin_cos();
        ((-cos * self.distance).round() as i32, (sin * self.distance).round() as i32)
    }

    /// How far off paint can change what it puts somewhere.
    fn reach(&self) -> i32 {
        let (dx, dy) = self.offset();
        self.around() + dx.abs().max(dy.abs())
    }

    /// The same without the way a shadow is moved.
    fn around(&self) -> i32 {
        match self.kind {
            LookKind::Colour | LookKind::Gradient | LookKind::Pattern => 0,
            LookKind::Outline => self.size.ceil() as i32 + 2,
            LookKind::Bevel => {
                let soft = self.relief.map_or(0.0, |r| r.soften);
                (self.size + 3.0 * (half_box(soft + 2.0) + 1.0)).ceil() as i32 + 4
            }
            LookKind::Satin => (self.distance + self.size.max(1.0) + 1.0).ceil() as i32 + 8,
            _ => {
                let solid = self.spread * self.size;
                (solid + (self.size - solid).max(1.0) + 1.0).ceil() as i32 + 8
            }
        }
    }
}

/// All the effects of a layer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Style {
    pub on: bool,
    /// How much of the paint itself shows: the effects do in any case.
    pub fill: f32,
    pub looks: Vec<Look>,
}

impl Default for Style {
    fn default() -> Self {
        Self { on: true, fill: 1.0, looks: Vec::new() }
    }
}

impl Style {
    pub fn checked(mut self) -> Self {
        self.fill = if self.fill.is_finite() { self.fill.clamp(0.0, 1.0) } else { 1.0 };
        self.looks.truncate(MOST);
        self.looks.iter_mut().for_each(|l| *l = l.clone().checked());
        self
    }

    /// Whether a layer with it looks as it would without.
    pub fn is_nothing(&self) -> bool {
        self.fill >= 1.0 && self.looks.is_empty()
    }

    pub fn reach(&self) -> i32 {
        if !self.on { 0 } else { self.looks.iter().filter(|l| l.shown()).map(Look::reach).max().unwrap_or(0) }
    }

    /// The effects to be shown, the first laid down first, with their places
    /// in the list. Of one kind, the first in the list ends up on top.
    fn shown(&self) -> impl Iterator<Item = (usize, &Look)> {
        let of = move |kind| self.looks.iter().enumerate().rev().filter(move |(_, l)| l.kind == kind && l.shown());
        LookKind::ALL.into_iter().flat_map(of)
    }

    /// The same for an image of which the sides are `by` times as long.
    pub fn scaled(&self, by: f32) -> Style {
        let look = |l: &Look| {
            let mut l = Look { size: l.size * by, distance: l.distance * by, ..l.clone() };
            if let Some(w) = &mut l.weave {
                (w.scale, w.at) = (w.scale * by, w.at.map(|v| v * by));
            }
            if let Some(r) = &mut l.relief {
                r.soften *= by;
                // What is twice as wide has to be twice as high.
                r.rough *= by;
            }
            l.checked()
        };
        Style { looks: self.looks.iter().map(look).collect(), ..self.clone() }
    }

    /// The same for an image that all that is on it was moved across.
    pub fn moved(&self, dx: f32, dy: f32) -> Style {
        let mut style = self.clone();
        for w in style.looks.iter_mut().filter_map(|l| l.weave.as_mut()).filter(|w| !w.fitted) {
            w.at = [w.at[0] + dx, w.at[1] + dy];
        }
        style
    }

    pub fn is_fitted(&self) -> bool {
        self.looks.iter().any(|l| l.shown() && l.is_fitted())
    }
}

impl Layer {
    /// Its effects, if there are any to be shown.
    pub fn style_on(&self) -> Option<&Style> {
        self.style.as_deref().filter(|s| s.on && self.adjust.is_none() && (s.fill < 1.0 || s.looks.iter().any(Look::shown)))
    }
}

impl DocState {
    /// How far a change to the paint of the row at `index` is seen around
    /// it, by its own effects and those of the groups it is in: at once, if a
    /// stroke is `being_painted`.
    pub fn reach_of(&self, index: usize, being_painted: bool) -> i32 {
        if index >= self.layers.len() {
            return 0;
        }
        let reach = |i: usize| {
            let layer = &self.layers[i];
            let filters = layer.live_on().map_or(0, |l| if being_painted { l.reach_in_haste() } else { l.reach(self.width, self.height) });
            filters + layer.style_on().map_or(0, Style::reach)
        };
        self.groups_over(index).chain([index]).map(reach).fold(0, i32::saturating_add)
    }

    /// The most that is so of any row.
    pub fn reach(&self) -> i32 {
        if self.layers.iter().all(|l| l.style.is_none() && l.live.is_none()) {
            return 0;
        }
        (0..self.layers.len()).map(|i| self.reach_of(i, false)).max().unwrap_or(0)
    }
}

/// The box that all there is on a row is in: of a group, what is on its
/// layers. All of the canvas if there is nothing.
pub fn box_of(state: &DocState, overlay: Option<&StrokeOverlay>, index: usize) -> IRect {
    let mut all = IRect::EMPTY;
    for i in state.unit_start(index)..=index {
        let layer = &state.layers[i];
        if layer.group.is_some() || layer.adjust.is_some() || !layer.visible && i != index {
            continue;
        }
        let own = layer.pixels.content_bounds();
        let live = |row: usize| state.layers[row].live_on().map_or(0, |l| l.reach(state.width, state.height));
        let filters = state.groups_over(i).take_while(|g| *g <= index).chain([i]).map(live).fold(0, i32::saturating_add);
        all.add(if own.is_empty() { own } else { own.expand(filters) });
        if let Some(ov) = overlay.filter(|ov| ov.layer == i && !ov.on_mask && !ov.alpha_lock && matches!(ov.mode, StrokeMode::Paint(..))) {
            let within = ov.mask.as_ref().map_or(state.bounds(), |m| m.bounds());
            all.add(ov.buf.content_bounds().intersect(within));
        }
    }
    let all = all.intersect(state.bounds());
    if all.is_empty() { state.bounds() } else { all }
}

/// The boxes that effects go by, each with its layer. When one of them
/// changes, so does how its layer looks everywhere.
pub fn boxes(state: &DocState, overlay: Option<&StrokeOverlay>) -> Vec<(u64, IRect)> {
    let goes_by = |i: &usize| state.layers[*i].style_on().is_some_and(Style::is_fitted);
    (0..state.layers.len()).filter(goes_by).map(|i| (state.layers[i].id, box_of(state, overlay, i))).collect()
}

// ------------------------------------------------------------------- fields

/// Something being worked out by one while the others wait for it.
type Slot<T> = Arc<OnceLock<T>>;
type Slots<K, T> = Mutex<HashMap<K, Slot<Option<T>>>>;

/// What has been worked out while flattening an image, to do so once.
#[derive(Default)]
pub struct Memo {
    /// How solid a row's picture is, by the row and the tile. None for a
    /// tile with nothing in it.
    shapes: Slots<(usize, i32, i32), Box<[f32]>>,
    /// How much of an effect is where, by the row, the effect and the block.
    fields: Slots<(usize, usize, i32, i32), Vec<f32>>,
    /// The gradients and pictures of effects, by the row and the effect.
    covers: Slots<(usize, usize), Cover>,
}

fn slot<K: std::hash::Hash + Eq, T>(all: &Slots<K, T>, key: K) -> Slot<Option<T>> {
    all.lock().unwrap_or_else(|e| e.into_inner()).entry(key).or_default().clone()
}

/// The tiles along the side of a block that an effect is worked out for: the
/// more there are to look at around it, the more are done at once.
fn side(look: &Look) -> i32 {
    match look.around() {
        ..16 => 1,
        16..96 => 2,
        _ => 4,
    }
}

/// How solid the picture of the row at `index` is over an area. Beyond the
/// canvas it goes on as it is at its edge, so that what fills the canvas has
/// no edge there.
fn shape(work: &Work, index: usize, area: IRect) -> Option<Vec<f32>> {
    let (w, h) = (area.width() as usize, area.height() as usize);
    let (right, bottom) = (work.state.width - 1, work.state.height - 1);
    let mut out = vec![0.0f32; w * h];
    let mut any = false;
    let within = |from: i32, to: i32, last: i32| (from.clamp(0, last) / TILE, (to - 1).clamp(0, last) / TILE);
    let (tx0, tx1) = within(area.x0, area.x1, right);
    let (ty0, ty1) = within(area.y0, area.y1, bottom);
    for ty in ty0..=ty1 {
        for tx in tx0..=tx1 {
            let found = slot(&work.memo.shapes, (index, tx, ty));
            let Some(tile) = found.get_or_init(|| shape_tile(work, index, tx, ty)) else { continue };
            any = true;
            // All that lies nearest to this tile.
            let x0 = if tx == 0 { area.x0 } else { (tx * TILE).max(area.x0) };
            let x1 = if (tx + 1) * TILE > right { area.x1 } else { ((tx + 1) * TILE).min(area.x1) };
            let y0 = if ty == 0 { area.y0 } else { (ty * TILE).max(area.y0) };
            let y1 = if (ty + 1) * TILE > bottom { area.y1 } else { ((ty + 1) * TILE).min(area.y1) };
            for y in y0..y1 {
                let row = ((y.clamp(0, bottom) - ty * TILE) * TILE) as usize;
                let to = (y - area.y0) as usize * w;
                for x in x0..x1 {
                    out[to + (x - area.x0) as usize] = tile[row + (x.clamp(0, right) - tx * TILE) as usize];
                }
            }
        }
    }
    any.then_some(out)
}

/// How many pixels each way are taken as one for what is so soft that it
/// makes no difference.
fn grain(look: &Look) -> usize {
    match look.size * (1.0 - look.spread) {
        _ if matches!(look.kind, LookKind::Outline | LookKind::Bevel) => 1,
        ..24.0 => 1,
        24.0..72.0 => 2,
        _ => 4,
    }
}

/// How much of an effect there is over an area; none if there is none of it.
fn field(work: &Work, index: usize, look: &Look, area: IRect, cover: Option<&Cover>) -> Option<Vec<f32>> {
    let (dx, dy) = look.offset();
    let grain = grain(look);
    let pad = (look.around() + 3) / 4 * 4;
    let wide = IRect::new(area.x0 - dx - pad, area.y0 - dy - pad, area.x1 - dx + pad, area.y1 - dy + pad);
    let mut of = shape(work, index, wide)?;
    let (mut w, mut h) = (wide.width() as usize, wide.height() as usize);
    if look.kind == LookKind::Outline {
        let (from, to) = match look.place {
            Place::Outside => (f32::NEG_INFINITY, look.size),
            Place::Centre => (-look.size / 2.0, look.size / 2.0),
            Place::Inside => (-look.size, f32::INFINITY),
        };
        let cover = |d: f32| (to - d + 0.5).clamp(0.0, 1.0).min((d - from + 0.5).clamp(0.0, 1.0));
        of = distances(&of, w, h).into_iter().map(cover).collect();
    } else if let Some(relief) = look.relief.filter(|_| look.kind == LookKind::Bevel) {
        let far = finer(&of, w, h);
        of = far.iter().map(|d| relief.rise(*d, look.size, look.range, look.contour.as_ref())).collect();
        blur(&mut of, w, h, 2.0);
        let bumps = cover.filter(|_| relief.rough != 0.0).map(|cover| {
            let high = |i: usize| cover.light(wide.x0 + (i % w) as i32, wide.y0 + (i / w) as i32);
            (0..w * h).map(high).collect::<Vec<f32>>()
        });
        of = relief.lit(&of, bumps.as_deref(), w, h, look.angle, look.turned);
        if let Some(gloss) = &look.gloss {
            of.iter_mut().for_each(|v| *v = gloss.at((*v + 1.0) / 2.0) * 2.0 - 1.0);
        }
        // These are not only where the slope is.
        if look.gloss.is_some() || bumps.is_some() {
            of.iter_mut().zip(&far).for_each(|(v, d)| *v *= relief.on(*d, look.size));
        }
        // This smooths what there is on the one side and on the other.
        blur(&mut of, w, h, relief.soften);
    } else {
        if look.kind.inner() {
            of.iter_mut().for_each(|v| *v = 1.0 - *v);
        }
        if grain > 1 {
            of = coarser(&of, w, grain);
            (w, h) = (w / grain, h / grain);
        }
        let (size, solid) = (look.size / grain as f32, look.spread * look.size / grain as f32);
        if solid > 0.0 {
            of = distances(&of, w, h).into_iter().map(|d| (solid - d + 0.5).clamp(0.0, 1.0)).collect();
        }
        soften(&mut of, w, h, size - solid);
        if look.kind == LookKind::Satin {
            of = folds(&of, w, h, look.away(), grain as i32);
        }
    }
    let mut of = part(&of, w, pad as usize, area.width() as usize, area.height() as usize, grain);
    if look.range < 1.0 && look.kind.glows() {
        of.iter_mut().for_each(|v| *v = (*v / look.range).min(1.0));
    }
    if look.turned && look.kind == LookKind::InnerGlow {
        of.iter_mut().for_each(|v| *v = 1.0 - *v);
    }
    if let Some(contour) = look.contour.as_ref().filter(|_| look.kind != LookKind::Bevel) {
        // Where a shadow or a glow does not come to there is none of it,
        // whatever the contour begins with.
        of.iter_mut().filter(|v| **v > 1e-3 || look.kind.within()).for_each(|v| *v = contour.at(*v));
    }
    if look.turned && look.kind == LookKind::Satin {
        of.iter_mut().for_each(|v| *v = 1.0 - *v);
    }
    Some(of)
}

/// What lies between a soft shape moved one way and the same moved the
/// other.
fn folds(of: &[f32], w: usize, h: usize, (dx, dy): (i32, i32), grain: i32) -> Vec<f32> {
    let near = |v: i32| (v as f32 / grain as f32).round() as isize;
    let (dx, dy) = (near(dx), near(dy));
    let at = |x: isize, y: isize| of[y.clamp(0, h as isize - 1) as usize * w + x.clamp(0, w as isize - 1) as usize];
    let apart = |i: usize| {
        let (x, y) = ((i % w) as isize, (i / w) as isize);
        (at(x - dx, y - dy) - at(x + dx, y + dy)).abs().min(1.0)
    };
    (0..w * h).map(apart).collect()
}

/// Each square of `n` by `n` as one: what it is on the whole.
fn coarser(of: &[f32], w: usize, n: usize) -> Vec<f32> {
    let share = 1.0 / (n * n) as f32;
    let mut out = Vec::with_capacity(of.len() / (n * n));
    for rows in of.chunks_exact(w * n) {
        out.extend((0..w / n).map(|x| (0..n).map(|y| rows[y * w + x * n..][..n].iter().sum::<f32>()).sum::<f32>() * share));
    }
    out
}

/// What is left within a border of `pad` pixels, with `n` of them each way for
/// each of those there are.
fn part(of: &[f32], w: usize, pad: usize, width: usize, height: usize, n: usize) -> Vec<f32> {
    if n == 1 {
        return (pad..pad + height).flat_map(|y| &of[y * w + pad..][..width]).copied().collect();
    }
    let near = |i: usize| {
        let at = (pad + i) as f32 / n as f32 + 0.5 / n as f32 - 0.5;
        (at as usize, at.fract())
    };
    let across: Vec<(usize, f32)> = (0..width).map(near).collect();
    let mut out = Vec::with_capacity(width * height);
    for (y, v) in (0..height).map(near) {
        let (upper, lower) = (&of[y * w..][..w], &of[(y + 1) * w..][..w]);
        out.extend(across.iter().map(|&(x, u)| {
            let on = |row: &[f32]| row[x] + (row[x + 1] - row[x]) * u;
            on(upper) + (on(lower) - on(upper)) * v
        }));
    }
    out
}

/// Lay the picture of a row (`own`, as solid as it is shown) with its effects
/// onto what is below it.
pub fn lay_styled(work: &Work, index: usize, tx: i32, ty: i32, acc: &mut [Pf; TILE_AREA], own: &[Pf; TILE_AREA], atop: bool) {
    let layer = &work.state.layers[index];
    let Some(style) = layer.style_on() else { return };
    let opacity = layer.opacity.min(1.0);
    // What is beside the picture, and the picture itself: with what there is
    // of each, they become one. Everything in them is solid where it is.
    let mut under = Box::new(*acc);
    let mut inside = Box::new([[0.0f32; 4]; TILE_AREA]);
    for (i, p) in inside.iter_mut().enumerate() {
        if own[i][3] > 0.0 {
            *p = scale_pf(own[i], style.fill / own[i][3]);
        }
    }
    for (n, look) in style.shown() {
        let solid = |c: Rgba| {
            let c = work.state.space.color_from_srgb(c);
            [c.r, c.g, c.b, 1.0]
        };
        let colour = solid(look.colour);
        let dark = look.relief.filter(|_| look.kind == LookKind::Bevel).map(|r| (solid(r.dark), r.dark_opacity, r.dark_blend));
        let laid = slot(&work.memo.covers, (index, n));
        let cover = laid.get_or_init(|| {
            let (of, space) = (|| box_of(work.state, work.overlay, index), &work.state.space);
            // A line has a colour of every part of a gradient if that goes as
            // far as the line does.
            let beyond = match look.place {
                Place::Outside => look.size.ceil() as i32,
                Place::Centre => (look.size * 0.5).ceil() as i32,
                Place::Inside => 0,
            };
            let beyond = if look.kind == LookKind::Outline && look.veil.is_some() { beyond } else { 0 };
            let of = || if look.is_fitted() { of().expand(beyond) } else { work.state.bounds() };
            match (&look.veil, &look.weave) {
                (Some(veil), _) if look.kind.glows() => Some(Cover::along(veil, space)),
                (None, Some(weave)) if look.kind == LookKind::Bevel => Cover::picture(weave, of(), 0.0, space),
                (Some(veil), _) => Some(Cover::gradient(veil, of(), look.angle, look.turned, space)),
                (None, Some(weave)) => Cover::picture(weave, of(), look.angle, space),
                (None, None) => None,
            }
        });
        if cover.is_none() && (look.veil.is_some() || look.weave.is_some()) && look.kind != LookKind::Bevel {
            continue;
        }
        let side = side(look);
        let (bx, by) = (tx.div_euclid(side), ty.div_euclid(side));
        let held;
        let found = if look.kind.covers() {
            None
        } else {
            held = slot(&work.memo.fields, (index, n, bx, by));
            let block = IRect::new(bx * side * TILE, by * side * TILE, (bx + 1) * side * TILE, (by + 1) * side * TILE);
            match held.get_or_init(|| field(work, index, look, block, cover.as_ref())) {
                Some(f) => Some(f),
                None => continue,
            }
        };
        let (left, top, across) = ((tx - bx * side) * TILE, (ty - by * side) * TILE, (side * TILE) as usize);
        let at = |i: usize| {
            let (x, y) = (i % TILE as usize, i / TILE as usize);
            found.map_or(1.0, |f| f[(top as usize + y) * across + left as usize + x])
        };
        let (outer, inner) = match look.kind {
            LookKind::Shadow | LookKind::Glow => (true, false),
            LookKind::Outline => (look.place != Place::Inside, look.place != Place::Outside),
            LookKind::Bevel => {
                let slope = look.relief.unwrap_or_default().slope;
                (slope != Slope::Inside, slope != Slope::Outside)
            }
            _ => (false, true),
        };
        for i in 0..TILE_AREA {
            let (beside, on) = (outer && own[i][3] < 1.0, inner && own[i][3] > 0.0);
            if !beside && !on {
                continue;
            }
            let (mut much, opaque, colour, mode) = match (at(i), dark) {
                (much, Some((dark, opacity, mode))) if much < 0.0 => (-much, opacity, dark, mode),
                (much, _) => (much, look.opacity, colour, look.blend),
            };
            if much <= 0.0 || opaque <= 0.0 {
                continue;
            }
            let colour = match cover {
                // How much there is of it says where along the gradient it
                // is, and that how much it covers, but for a soft end.
                Some(Cover::Along(ramp)) => {
                    let there = much;
                    much = (there * 10.0).min(1.0);
                    ramp.at(1.0 - there)
                }
                Some(cover) if dark.is_none() => cover.at(tx * TILE + (i % TILE as usize) as i32, ty * TILE + (i / TILE as usize) as i32),
                _ => colour,
            };
            if look.noise > 0.0 && colour[3] > 0.0 {
                let [x, y] = place_in(tx, ty, i);
                let all = (much * colour[3]).min(1.0);
                let speck = if all > hash2(x, y, 0xd057 + n as u32) { 1.0 } else { 0.0 };
                much = (all + (speck - all) * look.noise) / colour[3];
            }
            let much = much * opaque;
            let place = || place_in(tx, ty, i);
            if beside {
                under[i] = blend_at(under[i], scale_pf(colour, much * opacity), mode, atop, place);
            }
            if on {
                inside[i] = blend_at(inside[i], scale_pf(colour, much), mode, false, place);
            }
        }
    }
    for (i, a) in acc.iter_mut().enumerate() {
        let solid = own[i][3].min(1.0);
        if layer.blend == BlendMode::Dissolve {
            // What the layer covers in part has to show whole or not at all.
            *a = blend_at(under[i], scale_pf(inside[i], opacity * solid), layer.blend, atop, || place_in(tx, ty, i));
            continue;
        }
        let p = if solid > 0.0 { blend(*a, scale_pf(inside[i], opacity), layer.blend, atop) } else { [0.0; 4] };
        for c in 0..4 {
            a[c] = under[i][c] * (1.0 - solid) + p[c] * solid;
        }
    }
}

// --------------------------------------------------------------------- work

/// Half the width of the box that, used three times, blurs as far as an
/// effect of a size does.
fn half_box(size: f32) -> f32 {
    ((size * size + 1.0).sqrt() - 1.0) / 2.0
}

/// Blur numbers in rows of `w`. What is beyond them counts as nothing.
fn blur(all: &mut Vec<f32>, w: usize, h: usize, size: f32) {
    averages(all, w, h, half_box(size.max(0.0)), 3);
}

/// The same as Photoshop does it for shadows and glows: a box as wide as
/// their size, twice.
fn soften(all: &mut Vec<f32>, w: usize, h: usize, size: f32) {
    averages(all, w, h, (size - 1.0) / 2.0, 2);
}

/// Blur with a box that goes `half` to each side of a pixel, some times over.
fn averages(all: &mut Vec<f32>, w: usize, h: usize, half: f32, times: usize) {
    if half < 0.01 {
        return;
    }
    let (whole, part) = (half as usize, half.fract());
    let share = 1.0 / (2.0 * half + 1.0);
    let mut line = vec![0.0f32; w.max(h)];
    let mut along = |all: &mut [f32], w: usize| {
        for row in all.chunks_exact_mut(w) {
            for _ in 0..times {
                let get = |i: isize| if i >= 0 && (i as usize) < w { row[i as usize] } else { 0.0 };
                let mut sum: f64 = (0..whole.min(w)).map(|i| row[i] as f64).sum();
                for (x, out) in line[..w].iter_mut().enumerate() {
                    let (x, n) = (x as isize, whole as isize);
                    sum += get(x + n) as f64;
                    *out = (sum as f32 + part * (get(x - n - 1) + get(x + n + 1))) * share;
                    sum -= get(x - n) as f64;
                }
                row.copy_from_slice(&line[..w]);
            }
        }
    };
    along(all, w);
    let mut turned = turn(all, w, h);
    along(&mut turned, h);
    *all = turn(&turned, h, w);
}

/// Rows become columns.
fn turn(all: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut out = vec![0.0; w * h];
    for (y, row) in all.chunks_exact(w).enumerate() {
        for (x, v) in row.iter().enumerate() {
            out[x * h + y] = *v;
        }
    }
    out
}

const NONE: u32 = u32::MAX;

/// How far each pixel is from the edge of a shape: above zero outside of it
/// and below inside. Where the edge runs through a pixel, by how much of that
/// is covered.
fn distances(shape: &[f32], w: usize, h: usize) -> Vec<f32> {
    let some = nearest(w, h, |i| shape[i] > 0.0);
    let gaps = nearest(w, h, |i| shape[i] < 1.0);
    let apart = |i: usize, j: usize| {
        let (dx, dy) = ((i % w) as f32 - (j % w) as f32, (i / w) as f32 - (j / w) as f32);
        (dx * dx + dy * dy).sqrt()
    };
    let far = |i: usize, near: u32, left: fn(f32) -> f32| match near {
        NONE => f32::INFINITY,
        near => apart(i, near as usize) + left(shape[near as usize]),
    };
    let of = |i: usize| match shape[i] {
        ..=0.0 => far(i, some[i], |a| 0.5 - a),
        1.0.. => -far(i, gaps[i], |a| a - 0.5),
        a => 0.5 - a,
    };
    (0..w * h).map(of).collect()
}

/// The same, so exact that a slope made of it is even. The edge is where the
/// shape, a little softened, is half there, and it is found between pixels.
fn finer(shape: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut soft = shape.to_vec();
    blur(&mut soft, w, h, 2.0);
    // The place on the edge that is nearest to a pixel's middle, if that is
    // within the pixel or hardly outside it.
    let edge = |i: usize| {
        let (x, y) = (i % w, i / w);
        if x == 0 || y == 0 || x + 1 == w || y + 1 == h || soft[i] <= 0.0 || soft[i] >= 1.0 {
            return None;
        }
        let (gx, gy) = ((soft[i + 1] - soft[i - 1]) / 2.0, (soft[i + w] - soft[i - w]) / 2.0);
        let way = (0.5 - soft[i]) / (gx * gx + gy * gy).max(1e-6);
        let (dx, dy) = (gx * way, gy * way);
        (dx * dx + dy * dy <= 1.0).then_some([x as f32 + dx, y as f32 + dy])
    };
    let edges: Vec<Option<[f32; 2]>> = (0..w * h).map(edge).collect();
    let near = nearest(w, h, |i| edges[i].is_some());
    let of = |i: usize| {
        let side = if soft[i] >= 0.5 { -1.0 } else { 1.0 };
        if near[i] == NONE {
            return side * f32::INFINITY;
        }
        let (x, y) = ((i % w) as f32, (i / w) as f32);
        let (jx, jy) = (near[i] as usize % w, near[i] as usize / w);
        let mut best = f32::INFINITY;
        for v in jy.saturating_sub(2)..(jy + 3).min(h) {
            for [ex, ey] in edges[v * w + jx.saturating_sub(2)..v * w + (jx + 3).min(w)].iter().flatten() {
                best = best.min((x - ex).powi(2) + (y - ey).powi(2));
            }
        }
        side * best.sqrt()
    };
    // Not shared out among threads: while the others wait for this, one of
    // them could come to do it and wait as well.
    (0..w * h).map(of).collect()
}

/// For each pixel, the nearest of those that `is` picks, after Felzenszwalb
/// and Huttenlocher.
pub fn nearest(w: usize, h: usize, is: impl Fn(usize) -> bool) -> Vec<u32> {
    // First within each column, then along the rows between the columns.
    let mut out = vec![NONE; w * h];
    for i in 0..w * h {
        out[i] = match () {
            _ if is(i) => i as u32,
            _ if i >= w => out[i - w],
            _ => NONE,
        };
    }
    for i in (0..w * (h - 1)).rev() {
        let (near, below) = (out[i], out[i + w]);
        let rows = |to: u32| (to as usize / w).abs_diff(i / w);
        if below != NONE && (near == NONE || rows(below) < rows(near)) {
            out[i] = below;
        }
    }
    let (mut at, mut until, mut row) = (vec![0usize; w], vec![0.0f32; w + 1], vec![NONE; w]);
    for (y, line) in out.chunks_exact_mut(w).enumerate() {
        row.copy_from_slice(line);
        let high = |x: usize| (row[x] as usize / w) as f32 - y as f32;
        let mut n = 0;
        for x in (0..w).filter(|x| row[*x] != NONE) {
            let mut from = f32::NEG_INFINITY;
            while n > 0 {
                let p = at[n - 1];
                let (a, b) = (high(p), high(x));
                from = (b * b - a * a + ((x * x) as f32 - (p * p) as f32)) / (2 * (x - p)) as f32;
                if from > until[n - 1] {
                    break;
                }
                n -= 1;
                from = f32::NEG_INFINITY;
            }
            (at[n], until[n]) = (x, from);
            n += 1;
        }
        if n == 0 {
            continue;
        }
        until[n] = f32::INFINITY;
        let mut k = 0;
        for (x, v) in line.iter_mut().enumerate() {
            while until[k + 1] < x as f32 {
                k += 1;
            }
            *v = row[at[k]];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush::own::Picture;
    use crate::composite::{Source, flatten_to_layer, sample_merged};
    use crate::document::{Document, Group};
    use crate::tiles::TileLayer;
    use crate::vector::Swatch;

    /// White, and a red square on a layer of its own with some effects.
    fn doc(looks: &[Look]) -> Document {
        let mut d = Document::new(1, "t", 300, 200, Some(Rgba::WHITE));
        d.active_layer_mut().pixels.fill_rect(IRect::new(100, 60, 180, 120), Rgba::from_u8(255, 0, 0).to_px());
        d.set_style(Style { looks: looks.to_vec(), ..Style::default() });
        d
    }

    fn at(d: &Document, x: i32, y: i32) -> [i32; 4] {
        sample_merged(d.source(), x, y).map(|v| (v * 255.0).round() as i32)
    }

    const RED: [i32; 4] = [255, 0, 0, 255];
    const WHITE: [i32; 4] = [255; 4];

    #[test]
    fn a_shadow_falls_away_from_the_light() {
        let sharp = Look { size: 0.0, distance: 20.0, angle: 180.0, opacity: 0.5, ..Look::new(LookKind::Shadow) };
        let d = doc(std::slice::from_ref(&sharp));
        // Light from the left: it falls to the right.
        assert_eq!((at(&d, 99, 90), at(&d, 110, 90), at(&d, 179, 90)), (WHITE, RED, RED));
        assert_eq!((at(&d, 190, 90), at(&d, 201, 90)), ([128, 128, 128, 255], WHITE));
        // A soft one fades out evenly, and has gone where it says it ends.
        let soft = Look { size: 20.0, distance: 0.0, opacity: 1.0, ..sharp.clone() };
        let d = doc(&[soft]);
        let row: Vec<i32> = (180..215).map(|x| at(&d, x, 90)[0]).collect();
        assert!(row.windows(2).all(|w| w[0] <= w[1]) && (110..150).contains(&row[0]) && row[34] > 253, "{row:?}");
    }

    #[test]
    fn a_contour_shapes_how_an_effect_fades() {
        let row = |look: Look| -> Vec<i32> {
            let d = doc(&[look]);
            (180..215).map(|x| 255 - at(&d, x, 90)[0]).collect()
        };
        let black = Rgba::from_u8(0, 0, 0);
        let glow = Look { size: 30.0, opacity: 1.0, colour: black, blend: BlendMode::Normal, ..Look::new(LookKind::Glow) };
        let plain = row(glow.clone());
        for name in ["Roof", "Steps", "Ring"] {
            let curve = Curve::contour(name).unwrap();
            let shaped = row(Look { contour: Some(curve.clone()), ..glow.clone() });
            for (a, b) in plain.iter().zip(&shaped).filter(|(a, _)| **a > 0) {
                assert!((curve.at(*a as f32 / 255.0) * 255.0 - *b as f32).abs() < 9.0, "{name}: {a} becomes {b}");
            }
        }
        // One that begins high does not go on for ever.
        let d = doc(&[Look { contour: Curve::contour("Valley"), ..glow.clone() }]);
        assert!(at(&d, 250, 90) == WHITE && at(&d, 20, 190) == WHITE && at(&d, 184, 90)[0] < 250);
        // A straight one is none, and some effects have none.
        assert!(Look { contour: Some(Curve::default()), ..glow }.checked().contour.is_none());
        assert!(Look { contour: Curve::contour("Roof"), ..Look::new(LookKind::Outline) }.checked().contour.is_none());
    }

    #[test]
    fn an_inner_glow_can_come_from_the_middle() {
        let edge = Look { size: 20.0, opacity: 1.0, colour: Rgba::BLACK, blend: BlendMode::Normal, ..Look::new(LookKind::InnerGlow) };
        let (d, m) = (doc(std::slice::from_ref(&edge)), doc(&[Look { turned: true, ..edge }]));
        assert!(at(&d, 101, 90)[0] < at(&d, 112, 90)[0] && at(&d, 140, 90) == RED);
        assert!(at(&m, 101, 90)[0] > at(&m, 112, 90)[0] && at(&m, 140, 90) == [0, 0, 0, 255]);
        for x in [101, 105, 112] {
            assert!((at(&d, x, 90)[0] + at(&m, x, 90)[0] - 255).abs() <= 1);
        }
    }

    #[test]
    fn a_bevel_has_a_shape_and_a_shine() {
        let bevel = Look { size: 20.0, angle: 180.0, ..Look::new(LookKind::Bevel) };
        let of = |look: Look| doc(&[look]);
        let plain = of(bevel.clone());
        // A roof goes up and down again: light on both sides of each edge's slope.
        let roof = of(Look { contour: Curve::contour("Roof"), ..bevel.clone() });
        let row = |d: &Document| (100..125).map(|x| at(d, x, 90)).collect::<Vec<_>>();
        assert!(row(&plain).iter().all(|p| p[1] >= RED[1] && p[0] > 250), "{:?}", row(&plain));
        assert!(row(&roof).iter().any(|p| p[0] < 240) && row(&roof).iter().any(|p| p[1] > 20), "{:?}", row(&roof));
        // A shine that lights what lies flat stays on the layer.
        let shine = of(Look { gloss: Curve::contour("Roof"), ..bevel });
        assert!(at(&shine, 140, 90)[1] > 100 && at(&shine, 95, 90) == WHITE && at(&plain, 140, 90) == RED, "{:?}", at(&shine, 140, 90));
    }

    #[test]
    fn a_shadow_can_fade_in_specks() {
        let soft = Look { size: 40.0, distance: 0.0, opacity: 1.0, blend: BlendMode::Normal, ..Look::new(LookKind::Shadow) };
        let all = |noise: f32| -> Vec<i32> {
            let d = doc(&[Look { noise, ..soft.clone() }]);
            (62..118).flat_map(|y| (181..195).map(move |x| (x, y))).map(|(x, y)| at(&d, x, y)[0]).collect()
        };
        let (plain, some, specks) = (all(0.0), all(0.3), all(1.0));
        assert!(specks.iter().all(|v| [0, 255].contains(v)) && some.iter().any(|v| !plain.contains(v)));
        let mean = |v: &[i32]| v.iter().sum::<i32>() as f32 / v.len() as f32;
        assert!((mean(&plain) - mean(&specks)).abs() < 12.0 && (mean(&plain) - mean(&some)).abs() < 5.0);
        // Where there is none of it, or all, there are none; nor on what has no soft edge.
        let d = doc(&[Look { noise: 1.0, size: 4.0, distance: 20.0, angle: 180.0, ..soft }]);
        assert!((70..110).all(|y| at(&d, 190, y)[0] == 0 && at(&d, 230, y) == WHITE));
        assert_eq!(Look { noise: 1.0, ..Look::new(LookKind::Satin) }.checked().noise, 0.0);
    }

    #[test]
    fn a_glow_runs_through_a_gradient() {
        let stop = |at: f32, c: [f32; 4]| (at, c);
        let stops = vec![stop(0.0, [0.0, 0.0, 1.0, 1.0]), stop(0.5, [0.0, 1.0, 0.0, 1.0]), stop(1.0, [0.0, 1.0, 0.0, 0.0])];
        let veil = Some(Veil { stops, ..Veil::default() });
        let glow = Look { size: 20.0, opacity: 1.0, blend: BlendMode::Normal, veil, ..Look::new(LookKind::Glow) };
        let d = doc(std::slice::from_ref(&glow));
        let (near, middle, far) = (at(&d, 181, 90), at(&d, 186, 90), at(&d, 205, 90));
        assert!(near[0] < 20 && near[1] > 100 && middle[1] > 240 && far == WHITE, "{near:?} {middle:?} {far:?}");
        // One from before there was a range is as it was.
        let old: Look = serde_json::from_str(r#"{"kind":"Glow","size":20.0}"#).unwrap();
        assert_eq!((old.range, Look::new(LookKind::Glow).range), (1.0, 0.5));
        let half = Look { range: 0.5, ..old.clone() };
        let (a, b) = (at(&doc(&[old]), 184, 90)[0], at(&doc(&[half]), 184, 90)[0]);
        assert!(((255 - a) * 2 - (255 - b)).abs() <= 2 && a > 140, "{a} {b}");
        // On the inside from the edge, or from the middle.
        let inner = Look { kind: LookKind::InnerGlow, ..glow };
        let (d, m) = (doc(std::slice::from_ref(&inner)), doc(&[Look { turned: true, ..inner }]));
        assert!(at(&d, 140, 90) == RED && at(&m, 140, 90) == [0, 0, 255, 255] && at(&d, 185, 90) == WHITE);
    }

    #[test]
    fn a_bevel_can_be_uneven() {
        let bevel = Look { size: 6.0, angle: 180.0, ..Look::new(LookKind::Bevel) };
        let rough = |rough: f32, slope: Slope| Look {
            weave: Some(Weave::default()),
            relief: Some(Relief { rough, slope, ..Relief::default() }),
            ..bevel.clone()
        };
        let flat = |d: &Document| (120..160).all(|x| at(d, x, 90) == RED);
        assert!(flat(&doc(std::slice::from_ref(&bevel))) && flat(&doc(&[rough(0.0, Slope::Inside)])));
        let (up, down) = (doc(&[rough(1.0, Slope::Inside)]), doc(&[rough(-1.0, Slope::Inside)]));
        assert!(!flat(&up) && !flat(&down) && at(&up, 90, 90) == WHITE);
        // What is light the one way is dark the other.
        let sides = |d: &Document| (120..160).map(|x| (at(d, x, 90)[1] > 0, at(d, x, 90)[0] < 255)).collect::<Vec<_>>();
        assert!(sides(&up).iter().zip(sides(&down)).all(|(a, b)| (a.0, a.1) == (b.1, b.0)));
        // Outside no further than the slope goes.
        let d = doc(&[rough(2.0, Slope::Outside)]);
        assert!(flat(&d) && (85..92).all(|x| at(&d, x, 90) == WHITE) && (94..100).any(|x| at(&d, x, 90) != WHITE));
    }

    #[test]
    fn outlines_are_as_wide_as_they_say() {
        for (place, outside, inside) in [(Place::Outside, 6, 0), (Place::Centre, 3, 3), (Place::Inside, 0, 6)] {
            let d = doc(&[Look { size: 6.0, place, ..Look::new(LookKind::Outline) }]);
            let black = |x: i32| at(&d, x, 90) == [0, 0, 0, 255];
            assert_eq!((60..100).filter(|x| black(*x)).count(), outside, "{place:?}");
            assert_eq!((100..140).filter(|x| black(*x)).count(), inside, "{place:?}");
            assert_eq!(at(&d, 140, 90), RED);
        }
        // Round at the corners, and there is none at the edge of the canvas.
        let mut d = doc(&[Look { size: 10.0, ..Look::new(LookKind::Outline) }]);
        assert_eq!((at(&d, 92, 52), at(&d, 94, 54)), (WHITE, [0, 0, 0, 255]));
        d.active_layer_mut().pixels.fill(Rgba::from_u8(255, 0, 0).to_px());
        let inner = Look { place: Place::Inside, ..d.active_layer().style.as_ref().unwrap().looks[0].clone() };
        d.set_style(Style { looks: vec![inner], ..Style::default() });
        assert_eq!(at(&d, 0, 0), RED);
    }

    #[test]
    fn without_its_paint_only_the_effects_are_left() {
        let mut d = doc(&[Look { size: 5.0, ..Look::new(LookKind::Outline) }, Look { distance: 0.0, ..Look::new(LookKind::Shadow) }]);
        let style = d.active_layer().style.as_deref().cloned().unwrap();
        d.set_style(Style { fill: 0.0, ..style });
        assert_eq!((at(&d, 97, 90), at(&d, 102, 90), at(&d, 140, 90)), ([0, 0, 0, 255], WHITE, WHITE));
        // A colour over it is an effect too.
        let colour = Look { colour: Rgba::from_u8(0, 0, 255), ..Look::new(LookKind::Colour) };
        d.set_style(Style { fill: 0.0, looks: vec![colour], ..Style::default() });
        assert_eq!(at(&d, 140, 90), [0, 0, 255, 255]);
        d.set_style(Style::default());
        assert!(d.active_layer().style.is_none() && at(&d, 140, 90) == RED);
    }

    #[test]
    fn a_gradient_runs_across_what_is_on_the_layer() {
        // From black at the bottom to white at the top.
        let plain = Look::new(LookKind::Gradient);
        let mut d = doc(std::slice::from_ref(&plain));
        assert!(at(&d, 140, 118)[0] < 12 && at(&d, 140, 61)[0] > 243 && at(&d, 140, 59) == WHITE);
        assert_eq!(at(&d, 101, 80), at(&d, 178, 80));
        // More paint makes the box larger, and all of it is shown anew.
        d.take_damage();
        d.active_layer_mut().pixels.fill_rect(IRect::new(100, 120, 110, 180), Rgba::BLACK.to_px());
        d.damage(IRect::new(100, 120, 110, 180));
        assert_eq!(d.take_damage().rect, d.bounds());
        assert!((90..115).contains(&at(&d, 140, 119)[0]), "{:?}", at(&d, 140, 119));
        d.damage(IRect::new(0, 0, 1, 1));
        assert_eq!(d.take_damage().rect, IRect::new(0, 0, 1, 1));
        // One that goes by the canvas, and the other way round.
        let wide = Look { turned: true, veil: Some(Veil { fitted: false, ..Veil::default() }), ..plain };
        let d = doc(&[wide]);
        assert!(at(&d, 140, 62)[0] < at(&d, 140, 118)[0] && at(&d, 140, 62)[0] > 40);
    }

    #[test]
    fn an_outline_is_of_a_gradient_or_a_picture() {
        // The gradient goes from edge to edge of the line, not of the square.
        let line = Look { size: 10.0, angle: 90.0, veil: Some(Veil::default()), ..Look::new(LookKind::Outline) };
        let mut d = doc(std::slice::from_ref(&line));
        let (low, high, middle) = (at(&d, 140, 129)[0], at(&d, 140, 50)[0], at(&d, 95, 90)[0]);
        assert!(low < 10 && high > 245 && (90..115).contains(&middle), "{low} {high} {middle}");
        assert!(at(&d, 140, 90) == RED && at(&d, 140, 48) == WHITE);
        d.take_damage();
        d.active_layer_mut().pixels.fill_rect(IRect::new(100, 120, 110, 180), Rgba::BLACK.to_px());
        d.damage(IRect::new(100, 120, 110, 180));
        assert_eq!(d.take_damage().rect, d.bounds());
        let px = vec![[0, 0, 255, 255], [0, 255, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]];
        let picture = Arc::new(Swatch::of(&Picture { w: 2, h: 2, px }).unwrap());
        let d = doc(&[Look { veil: None, angle: 0.0, weave: Some(Weave { picture, ..Weave::default() }), ..line }]);
        assert_eq!([at(&d, 140, 52), at(&d, 141, 52), at(&d, 140, 53)], [[0, 0, 255, 255], [0, 255, 0, 255], [0, 255, 0, 255]]);
        assert!(at(&d, 140, 90) == RED && at(&d, 140, 48) == WHITE);
    }

    #[test]
    fn shadows_are_as_soft_as_photoshops() {
        let d = doc(&[Look { size: 5.0, distance: 0.0, opacity: 1.0, ..Look::new(LookKind::Shadow) }]);
        let found = [180, 181, 182, 183, 184].map(|x| 255 - at(&d, x, 90)[0]);
        assert_eq!(found, [10, 6, 3, 1, 0].map(|n| (n as f32 * 255.0 / 25.0).round() as i32));
    }

    #[test]
    fn a_pattern_repeats_from_its_corner() {
        let px = vec![[0, 0, 255, 255], [0; 4], [0; 4], [0; 4]];
        let picture = Swatch::of(&Picture { w: 2, h: 2, px }).unwrap();
        let weave = Weave { picture: Arc::new(picture), ..Weave::default() };
        let look = Look { weave: Some(weave.clone()), ..Look::new(LookKind::Pattern) };
        let d = doc(std::slice::from_ref(&look));
        assert_eq!((at(&d, 100, 60), at(&d, 101, 60), at(&d, 98, 60)), ([0, 0, 255, 255], RED, WHITE));
        let mut d = doc(&[Look { weave: Some(Weave { at: [1.0, 0.0], ..weave.clone() }), ..look.clone() }]);
        assert_eq!((at(&d, 100, 60), at(&d, 101, 60)), (RED, [0, 0, 255, 255]));
        // It stays on the paint when the canvas gets another frame.
        d.resize_canvas(280, 200, -1, 0);
        assert_eq!((at(&d, 99, 60), at(&d, 100, 60)), (RED, [0, 0, 255, 255]));
    }

    #[test]
    fn a_bevel_is_light_towards_the_light() {
        let grey = Rgba::from_u8(128, 128, 128).to_px();
        let bevel = |relief: Relief, turned: bool| {
            let look = Look { angle: 180.0, size: 10.0, turned, relief: Some(relief), ..Look::new(LookKind::Bevel) };
            let mut d = doc(&[look]);
            d.active_layer_mut().pixels.fill_rect(IRect::new(100, 60, 180, 120), grey);
            // Left and right of the edge on the left, the same on the right, and the middle.
            [95, 104, 175, 184, 140].map(|x| at(&d, x, 90)[0])
        };
        for cut in [false, true] {
            let [beside, left, right, _, middle] = bevel(Relief { cut, ..Relief::default() }, false);
            assert!(left > 150 && right < 100 && middle == 128 && beside == 255, "{left} {right} {middle}");
        }
        let [_, left, right, ..] = bevel(Relief::default(), true);
        assert!(left < 100 && right > 150);
        let [beside, left, right, after, _] = bevel(Relief { slope: Slope::Outside, ..Relief::default() }, false);
        assert!((left, right, beside) == (128, 128, 255) && after < 200);
        let [_, left, right, after, _] = bevel(Relief { slope: Slope::Pressed, ..Relief::default() }, false);
        assert!(left > 150 && right < 100 && after == 255);
    }

    #[test]
    fn satin_shades_where_the_folds_part() {
        let look = Look { size: 4.0, distance: 10.0, angle: 0.0, opacity: 1.0, turned: false, ..Look::new(LookKind::Satin) };
        let d = doc(std::slice::from_ref(&look));
        assert!(at(&d, 102, 90)[0] < 40 && at(&d, 140, 90) == RED && at(&d, 177, 90)[0] < 40 && at(&d, 97, 90) == WHITE);
        let d = doc(&[Look { turned: true, ..look }]);
        assert!(at(&d, 102, 90)[0] > 215 && at(&d, 140, 90)[0] < 3);
    }

    fn all() -> Vec<Look> {
        LookKind::ALL.map(|kind| Look { size: 14.0, spread: 0.3, opacity: 0.7, place: Place::Centre, ..Look::new(kind) }).to_vec()
    }

    #[test]
    fn a_group_looks_as_its_layers_made_one_do() {
        let mut d = doc(&[]);
        d.active_layer_mut().pixels.fill_rect(IRect::new(150, 100, 250, 150), Rgba::from_u8(0, 90, 0).to_px());
        let mut apart = doc(&[]);
        let mut more = TileLayer::new(300, 200);
        more.fill_rect(IRect::new(150, 100, 250, 150), Rgba::from_u8(0, 90, 0).to_px());
        apart.push_layer("more", more).depth = 1;
        apart.state.layers[1].depth = 1;
        apart.push_layer("group", TileLayer::new(300, 200)).group = Some(Group::default());
        for d in [&mut d, &mut apart] {
            d.set_style(Style { looks: all(), ..Style::default() });
        }
        let (one, two) = (flatten_to_layer(d.source()), flatten_to_layer(apart.source()));
        for y in 0..200 {
            for x in 0..300 {
                assert!(one.get(x, y).iter().zip(two.get(x, y)).all(|(a, b)| a.abs_diff(b) < 40), "{x} {y}");
            }
        }
        // And as paint they look the same as before.
        assert!(d.bake_style() && d.active_layer().style.is_none());
        let baked = flatten_to_layer(d.source());
        for y in (0..200).step_by(3) {
            for x in (0..300).step_by(3) {
                // Except for what was blended with what is below.
                let (a, b) = (one.get(x, y), baked.get(x, y));
                assert!(a.iter().zip(b).all(|(a, b)| a.abs_diff(b) < 400), "{x} {y} {a:?} {b:?}");
            }
        }
    }

    #[test]
    fn whatever_changes_is_shown_anew() {
        let mut d = doc(&all());
        d.take_damage();
        let before = flatten_to_layer(d.source());
        d.active_layer_mut().pixels.fill_rect(IRect::new(130, 20, 131, 21), Rgba::BLACK.to_px());
        d.damage(IRect::new(130, 20, 131, 21));
        let damage = d.take_damage().rect;
        let after = flatten_to_layer(d.source());
        let changed = before.diff_rect(&after);
        assert!(!changed.is_empty() && changed.intersect(damage) != IRect::EMPTY);
        let changes = (0..200).flat_map(|y| (0..300).map(move |x| (x, y))).filter(|(x, y)| before.get(*x, *y) != after.get(*x, *y));
        assert!(changes.into_iter().all(|(x, y)| damage.contains(x, y)), "{damage:?}");
    }

    #[test]
    fn blocks_join_up() {
        // The same worked out for the whole canvas and for its blocks.
        for look in [
            Look { size: 90.0, distance: 33.0, ..Look::new(LookKind::Shadow) },
            Look { size: 20.0, spread: 0.5, ..Look::new(LookKind::InnerGlow) },
            Look { size: 9.0, ..Look::new(LookKind::Outline) },
            Look { size: 9.0, ..Look::new(LookKind::Bevel) },
            Look { size: 40.0, distance: 24.0, ..Look::new(LookKind::Satin) },
        ] {
            let d = doc(std::slice::from_ref(&look));
            let src = Source { state: &d.state, overlay: None };
            let whole = field(&Work::new(src), 1, &look, IRect::new(0, 0, 320, 256), None).unwrap();
            for (bx, by) in [(1, 1), (2, 1), (2, 2)] {
                let part = field(&Work::new(src), 1, &look, IRect::new(bx * 64, by * 64, bx * 64 + 64, by * 64 + 64), None).unwrap();
                for (i, got) in part.iter().enumerate() {
                    let (x, y) = (i % 64, i / 64);
                    let want = whole[(by as usize * 64 + y) * 320 + bx as usize * 64 + x];
                    assert!((got - want).abs() < 1e-3, "{look:?} {bx} {by} {x} {y} {got} {want}");
                }
            }
        }
    }

    #[test]
    fn soft_effects_are_as_good_when_coarse() {
        let mut shape = vec![0.0f32; 512 * 512];
        for y in 200..290 {
            shape[y * 512 + 180..y * 512 + 331].fill(1.0);
        }
        for (n, size) in [(2, 24.0), (4, 72.0)] {
            let mut fine = shape.clone();
            soften(&mut fine, 512, 512, size);
            let mut coarse = coarser(&shape, 512, n);
            soften(&mut coarse, 512 / n, 512 / n, size / n as f32);
            let coarse = part(&coarse, 512 / n, 8, 496, 496, n);
            let worst = (0..496 * 496).map(|i| (coarse[i] - fine[(i / 496 + 8) * 512 + i % 496 + 8]).abs()).fold(0.0, f32::max);
            assert!(worst < 0.006, "{n} {worst}");
        }
    }

    #[test]
    fn distances_are_those_to_the_nearest_edge() {
        let (w, h) = (23, 17);
        let mut shape = vec![0.0f32; w * h];
        for i in [3 * w + 4, 3 * w + 5, 4 * w + 4, 12 * w + 20] {
            shape[i] = 1.0;
        }
        shape[9 * w + 9] = 0.25;
        for (i, got) in distances(&shape, w, h).into_iter().enumerate().filter(|(i, _)| shape[*i] == 0.0) {
            let to = |j: usize| ((i % w) as f32 - (j % w) as f32).hypot((i / w) as f32 - (j / w) as f32);
            let near = (0..w * h).filter(|j| shape[*j] > 0.0).map(to).fold(f32::MAX, f32::min);
            assert!((got - near).abs() <= 0.5001, "{i} {got} {near}");
        }
        assert!(distances(&[0.0; 6], 3, 2).iter().all(|v| *v == f32::INFINITY));
    }

    #[test]
    fn what_makes_no_sense_in_a_file_is_put_right() {
        let text = r##"{"looks":[{"kind":"Glow","size":1e9,"opacity":-3,"colour":"#nope"},{"kind":"Outline"}],"fill":7}"##;
        let style = serde_json::from_str::<Style>(text).unwrap().checked();
        assert!(style.on && style.fill == 1.0 && style.looks.len() == 2);
        assert!(style.looks[0].size == LARGEST && style.looks[0].opacity == 0.0);
        let again: Style = serde_json::from_str(&serde_json::to_string(&style).unwrap()).unwrap();
        assert_eq!(again, style);
    }
}
