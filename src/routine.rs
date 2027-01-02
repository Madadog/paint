//! Steps done to an image that are kept, to be done again on others.

use crate::app::turn_layers;
use crate::blend::BlendMode;
use crate::color::Rgba;
use crate::colorspace::{ColorSpace, Standard};
use crate::comic::Page;
use crate::composite::flatten_to_layer;
use crate::crop::{Cut, Piece};
use crate::document::Document;
use crate::filters::{Effect, EffectKind};
use crate::io;
use crate::live::LiveFilter;
use crate::looks::Style;
use crate::mend::{self, Near};
use crate::range::ColourRange;
use crate::resample::{Filter, Turn};
use crate::selection::{Reshape, SelectOp};
use crate::trace::{self, Of, Trace};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Images do not get larger than this by being scaled.
const MOST: i64 = 30_000;
/// And no more pixels than this.
const MOST_PIXELS: i64 = 1 << 29;

/// What needs no settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Plain {
    AddLayer,
    DuplicateLayer,
    DeleteLayer,
    MergeDown,
    Group,
    Ungroup,
    Clip,
    Turn(Turn),
    Rasterise,
    AddMask,
    DeleteMask,
    ApplyMask,
    ToggleMask,
    SelectMask,
    Flatten,
    Clear,
    FlipAcross,
    FlipOver,
    TurnRight,
    TurnLeft,
    Trim,
    Crop,
    SelectAll,
    Deselect,
    InvertSelection,
    SelectLayer,
    PanelFolders,
}

impl Plain {
    pub fn name(self) -> &'static str {
        match self {
            Plain::AddLayer => "New layer",
            Plain::DuplicateLayer => "Duplicate the layer",
            Plain::DeleteLayer => "Delete the layer",
            Plain::MergeDown => "Merge the layer down",
            Plain::Group => "Group the layer",
            Plain::Ungroup => "Ungroup",
            Plain::Clip => "Clip the layer to the one below, or no longer",
            Plain::Turn(Turn::Across) => "Flip the layer horizontally",
            Plain::Turn(Turn::Over) => "Flip the layer vertically",
            Plain::Turn(Turn::Right) => "Turn the layer 90° clockwise",
            Plain::Turn(Turn::Left) => "Turn the layer 90° anticlockwise",
            Plain::Rasterise => "Rasterise the layer",
            Plain::AddMask => "Add a mask",
            Plain::DeleteMask => "Delete the mask",
            Plain::ApplyMask => "Apply the mask",
            Plain::ToggleMask => "Mask on or off",
            Plain::SelectMask => "Select what the mask shows",
            Plain::Flatten => "Flatten the image",
            Plain::Clear => "Clear",
            Plain::FlipAcross => "Flip horizontally",
            Plain::FlipOver => "Flip vertically",
            Plain::TurnRight => "Turn 90° clockwise",
            Plain::TurnLeft => "Turn 90° anticlockwise",
            Plain::Trim => "Trim to the contents",
            Plain::Crop => "Crop to the selection",
            Plain::SelectAll => "Select all",
            Plain::Deselect => "Deselect",
            Plain::InvertSelection => "Invert the selection",
            Plain::SelectLayer => "Select the layer's contents",
            Plain::PanelFolders => "Folders for the panels",
        }
    }
}

/// What size an image is brought to.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Size {
    Percent(f32),
    /// The longer side, the width or the height in pixels, and the other in
    /// proportion.
    Longest(i32),
    Width(i32),
    Height(i32),
    Exactly(i32, i32),
}

/// Whether an image of that size is more than there can be.
pub fn too_large(w: i64, h: i64) -> bool {
    w > MOST || h > MOST || w * h > MOST_PIXELS
}

impl Size {
    pub fn of(self, (w, h): (i32, i32)) -> (i32, i32) {
        let (fw, fh) = (w as f32, h as f32);
        let by = match self {
            Size::Percent(p) => p / 100.0,
            Size::Longest(n) => n as f32 / fw.max(fh),
            Size::Width(n) => n as f32 / fw,
            Size::Height(n) => n as f32 / fh,
            Size::Exactly(w, h) => return (w.max(1), h.max(1)),
        };
        let side = |v: f32| (v * by).round().max(1.0) as i32;
        (side(fw), side(fh))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Step {
    Plain(Plain),
    Effect(Effect),
    /// A new adjustment layer.
    Adjust(Effect),
    /// Other settings for the one there is.
    SetAdjust(Effect),
    /// Fill with a colour, in sRGB.
    Fill([f32; 4]),
    Opacity(f32),
    Blend(BlendMode),
    Style(Arc<Style>),
    /// The filters that stay on the layer.
    Filters(Vec<LiveFilter>),
    /// Go to another layer, so many rows further up.
    Pick(i32),
    MoveLayer(i32),
    Scale {
        to: Size,
        by: Filter,
    },
    /// Add to the canvas, or take away, at the left, top, right and bottom.
    Margins([i32; 4]),
    /// Cut the image down to a frame, or to four corners seen aslant.
    Crop(Cut),
    Reshape(Reshape),
    Mend {
        near: Near,
        all: bool,
        fresh: bool,
    },
    Convert(Standard),
    Deep(bool),
    /// How many pixels go to an inch on paper.
    Ppi(f32),
    Show(bool),
    Lock(bool),
    Rename(String),
    /// Select by colour, the colours in sRGB: in the image, or in the layer.
    Colours {
        range: ColourRange,
        op: SelectOp,
        layer: bool,
    },
    /// Keep the selection by a name.
    Keep(String),
    /// Select what is kept by a name.
    Kept {
        name: String,
        op: SelectOp,
    },
    /// Lay the page out in panels.
    Panels(Page),
    /// Make shapes of the layer.
    Trace {
        how: Trace,
        hide: bool,
    },
    /// Make a shape of what is selected, in this colour.
    Shape([f32; 4]),
}

impl Step {
    pub fn name(&self) -> String {
        match self {
            Step::Plain(p) => p.name().to_owned(),
            Step::Effect(e) => e.name().to_owned(),
            Step::Adjust(e) => format!("New adjustment layer: {}", e.name()),
            Step::SetAdjust(e) => format!("Set the adjustment layer: {}", e.name()),
            Step::Fill([r, g, b, _]) => format!("Fill with {}", Rgba::rgb(*r, *g, *b).hex()),
            Step::Opacity(v) => format!("Layer opacity {:.0}%", v * 100.0),
            Step::Blend(m) => format!("Layer mode {}", m.name()),
            Step::Filters(list) if list.is_empty() => "No filters on the layer".to_owned(),
            Step::Filters(list) => format!("Filters on the layer: {}", list.iter().map(|f| f.effect.name()).collect::<Vec<_>>().join(", ")),
            Step::Style(s) if s.looks.is_empty() => "No layer effects".to_owned(),
            Step::Style(s) => format!("Layer effects: {}", s.looks.iter().map(|l| l.kind.name()).collect::<Vec<_>>().join(", ")),
            Step::Pick(n) | Step::MoveLayer(n) => {
                let what = if matches!(self, Step::Pick(_)) { "Go" } else { "Move the layer" };
                format!("{what} {} {}", n.abs(), if *n > 0 { "up" } else { "down" })
            }
            Step::Scale { to, .. } => match to {
                Size::Percent(p) => format!("Scale to {p:.0}%"),
                Size::Longest(n) => format!("Scale the longer side to {n} px"),
                Size::Width(n) => format!("Scale to a width of {n} px"),
                Size::Height(n) => format!("Scale to a height of {n} px"),
                Size::Exactly(w, h) => format!("Scale to {w} × {h} px"),
            },
            Step::Crop(cut) => match cut.what {
                Piece::Frame { angle: 0.0, .. } => "Crop",
                Piece::Frame { .. } => "Crop and straighten",
                Piece::Aslant { .. } => "Crop in perspective",
            }
            .to_owned(),
            Step::Margins(_) => "Change the canvas".to_owned(),
            Step::Reshape(r) => match r {
                Reshape::Grow(n) => format!("Grow the selection by {n} px"),
                Reshape::Shrink { by, .. } => format!("Shrink the selection by {by} px"),
                Reshape::Feather(v) => format!("Feather the selection by {v:.1} px"),
                Reshape::Border(n) => format!("Border the selection, {n} px wide"),
            },
            Step::Mend { .. } => "Fill from what is around it".to_owned(),
            Step::Convert(s) => format!("Convert to {}", s.name()),
            Step::Ppi(ppi) => format!("{ppi:.0} pixels to an inch on paper"),
            Step::Deep(deep) => format!("Files with {} bits per channel", if *deep { 16 } else { 8 }),
            Step::Show(on) => if *on { "Show the layer" } else { "Hide the layer" }.to_owned(),
            Step::Lock(on) => if *on { "Lock the layer" } else { "Unlock the layer" }.to_owned(),
            Step::Rename(name) => format!("Call the layer “{name}”"),
            Step::Colours { range, .. } => format!("Select by colour: {}", range.wanted.name()),
            Step::Keep(name) => format!("Keep the selection as “{name}”"),
            Step::Kept { name, .. } => format!("Select “{name}”"),
            Step::Trace { how, .. } => match how.of {
                Of::Colours(n) => format!("Make shapes of the layer, {n} colours"),
                Of::Dark { .. } => "Make shapes of the layer's dark lines".to_owned(),
            },
            Step::Shape(_) => "Make a shape of the selection".to_owned(),
            Step::Panels(page) => format!("Comic panels in {} row{}", page.rows.len(), if page.rows.len() == 1 { "" } else { "s" }),
        }
    }

    /// Whether it only sets what the same step just before it set.
    pub fn replaces(&self, before: &Step) -> bool {
        use Step::*;
        matches!(
            (self, before),
            (Opacity(_), Opacity(_))
                | (Blend(_), Blend(_))
                | (Style(_), Style(_))
                | (Filters(_), Filters(_))
                | (Pick(_), Pick(_))
                | (Show(_), Show(_))
                | (Lock(_), Lock(_))
                | (Rename(_), Rename(_))
                | (SetAdjust(_), SetAdjust(_) | Adjust(_))
        )
    }

    /// Put it in the place of the one before it, that it
    /// [replaces](Self::replaces).
    pub fn onto(self, before: &mut Step) {
        *before = match (self, &before) {
            (Step::SetAdjust(e), Step::Adjust(_)) => Step::Adjust(e),
            (Step::Pick(a), Step::Pick(b)) => Step::Pick(a + *b),
            (step, _) => step,
        };
    }

    /// Do it to an image, or say why that cannot be.
    pub fn play(&self, doc: &mut Document) -> Result<(), &'static str> {
        const NO_PAINT: &str = "the layer has no paint of its own";
        const NO_MASK: &str = "the layer has no mask";
        const NONE: &str = "nothing is selected";
        const LOCKED: &str = "the layer is locked";
        doc.paint_selection(false);
        let could = |done: bool, why: &'static str| if done { Ok(()) } else { Err(why) };
        let paints = matches!(self, Step::Effect(_) | Step::Fill(_) | Step::Plain(Plain::Clear));
        if paints && !doc.paintable() {
            return Err(if doc.locked() { LOCKED } else { NO_PAINT });
        }
        let changes = matches!(self, Step::Mend { .. } | Step::SetAdjust(_))
            || matches!(self, Step::Plain(Plain::DeleteLayer | Plain::MergeDown | Plain::Rasterise | Plain::ApplyMask));
        if changes && doc.picks_locked() {
            return Err(LOCKED);
        }
        if let Step::Adjust(e) | Step::SetAdjust(e) = self
            && !EffectKind::ADJUSTMENTS.contains(&e.kind())
        {
            return Err("a layer cannot do that");
        }
        match self {
            Step::Plain(plain) => {
                match plain {
                    Plain::AddLayer => doc.add_layer(),
                    Plain::PanelFolders => {
                        let made = doc.active_vector().is_some() && doc.add_panel_folders(doc.active_layer().id) > 0;
                        return could(made, "the layer has no panels without a folder");
                    }
                    Plain::DuplicateLayer => doc.duplicate_layer(),
                    Plain::DeleteLayer => doc.delete_layer(),
                    Plain::MergeDown => doc.merge_down(),
                    Plain::Group => return could(doc.group_layer(), "groups cannot go any deeper"),
                    Plain::Ungroup => return could(doc.ungroup(), "the layer is not in a group"),
                    Plain::Clip => return could(doc.toggle_clip(), "there is no layer below to clip it to"),
                    Plain::Turn(how) => return turn_layers(doc, *how),
                    Plain::Rasterise => return could(doc.rasterise_layer(), "there are no shapes on the layer"),
                    Plain::AddMask => return could(doc.add_mask(), "the layer has a mask already"),
                    Plain::DeleteMask => return could(doc.delete_mask(), NO_MASK),
                    Plain::ApplyMask => return could(doc.apply_mask(), NO_MASK),
                    Plain::ToggleMask => return could(doc.toggle_mask(), NO_MASK),
                    Plain::SelectMask => return could(doc.select_mask(), NO_MASK),
                    Plain::Flatten => doc.flatten(),
                    Plain::Clear => doc.clear_layer(),
                    Plain::FlipAcross => doc.flip_horizontal(),
                    Plain::FlipOver => doc.flip_vertical(),
                    Plain::TurnRight => doc.rotate_quarter(true),
                    Plain::TurnLeft => doc.rotate_quarter(false),
                    // That there is nothing to trim is no trouble.
                    Plain::Trim => drop(doc.trim_to_content()),
                    Plain::Crop => return could(doc.crop_to_selection(), NONE),
                    Plain::SelectAll => doc.select_all(),
                    Plain::Deselect => drop(doc.deselect()),
                    Plain::InvertSelection => doc.invert_selection(),
                    Plain::SelectLayer => return could(doc.select_layer_content(), "the layer is empty"),
                }
                Ok(())
            }
            Step::Effect(effect) => {
                doc.apply_effect(effect);
                Ok(())
            }
            Step::Adjust(effect) => {
                doc.add_adjustment(effect.clone());
                Ok(())
            }
            Step::SetAdjust(effect) => {
                if doc.active_layer().adjust.is_none() {
                    return Err("the layer is no adjustment");
                }
                let mut effect = effect.clone();
                if let Effect::Likeness(like) = &mut effect {
                    like.from = doc.cast_below();
                }
                doc.set_adjustment(effect);
                Ok(())
            }
            Step::Fill([r, g, b, a]) => {
                doc.fill_layer(Rgba { r: *r, g: *g, b: *b, a: *a });
                Ok(())
            }
            Step::Opacity(opacity) => {
                doc.checkpoint("Layer opacity");
                doc.active_layer_mut().opacity = opacity.clamp(0.0, 1.0);
                doc.damage_all();
                Ok(())
            }
            Step::Blend(mode) => {
                doc.checkpoint("Blend mode");
                doc.active_layer_mut().blend = *mode;
                doc.damage_all();
                Ok(())
            }
            Step::Filters(list) => {
                if !doc.active_layer().can_have_live() {
                    return Err(NO_PAINT);
                }
                doc.set_live(list.clone());
                Ok(())
            }
            Step::Style(style) => {
                if doc.active_layer().adjust.is_some() {
                    return Err(NO_PAINT);
                }
                doc.set_style((**style).clone().checked());
                Ok(())
            }
            Step::Pick(by) => {
                let to = doc.state.active as i64 + i64::from(*by);
                if to < 0 || to >= doc.state.layers.len() as i64 {
                    return Err("there is no layer there");
                }
                doc.pick(to as usize);
                Ok(())
            }
            Step::MoveLayer(by) => {
                doc.move_layer(*by);
                Ok(())
            }
            Step::Scale { to, by } => {
                let (w, h) = to.of((doc.width(), doc.height()));
                if too_large(i64::from(w), i64::from(h)) {
                    return Err("the image would be too large");
                }
                doc.scale_image(w, h, *by);
                Ok(())
            }
            Step::Crop(cut) => cut.make(doc),
            Step::Margins([left, top, right, bottom]) => {
                let side = |a: i32, b: &i32, c: &i32| i64::from(a) + i64::from(*b) + i64::from(*c);
                let (w, h) = (side(doc.width(), left, right), side(doc.height(), top, bottom));
                if w < 1 || h < 1 {
                    return Err("nothing would be left of the canvas");
                }
                if too_large(w, h) || [left, top].iter().any(|v| i64::from(**v).abs() > MOST) {
                    return Err("the canvas would be too large");
                }
                let (w, h) = (w as i32, h as i32);
                doc.resize_canvas(w, h, *left, *top);
                Ok(())
            }
            Step::Reshape(change) => could(doc.selection().is_some() && doc.reshape_selection(*change), NONE),
            Step::Mend { near, all, fresh } => {
                let Some(sel) = doc.selection().cloned() else { return Err(NONE) };
                let from = if *all { Some(flatten_to_layer(doc.source())) } else { doc.effect_source(doc.active_target()) };
                let patch = from.and_then(|from| mend::patch(&from, &sel, *near, &|_| true));
                let patch = patch.ok_or("there is too little round the selection to copy from")?;
                could(doc.lay_patch(&patch, *fresh) || doc.paintable(), NO_PAINT)
            }
            Step::Convert(space) => {
                doc.convert_space(ColorSpace::standard(*space));
                Ok(())
            }
            Step::Ppi(ppi) => {
                if !ppi.is_finite() {
                    return Err("that is no size on paper");
                }
                doc.set_ppi(*ppi);
                Ok(())
            }
            Step::Deep(deep) => {
                doc.set_deep(*deep);
                Ok(())
            }
            Step::Show(on) => {
                doc.checkpoint(if *on { "Show layer" } else { "Hide layer" });
                doc.active_layer_mut().visible = *on;
                doc.damage_all();
                Ok(())
            }
            Step::Lock(on) => {
                if doc.active_layer().locked != *on {
                    doc.toggle_lock();
                }
                Ok(())
            }
            Step::Rename(name) => {
                doc.checkpoint("Rename layer");
                doc.active_layer_mut().name = name.clone();
                Ok(())
            }
            Step::Colours { range, op, layer } => {
                if *layer && !doc.has_picture() {
                    return Err(NO_PAINT);
                }
                let range = range.with_colours(|c| doc.state.space.color_from_srgb(c));
                let area = if *layer { range.select(doc.target()) } else { range.select(&flatten_to_layer(doc.source())) };
                doc.select(area, *op, "Select colours");
                could(doc.selection().is_some(), "nothing has those colours")
            }
            Step::Keep(name) => {
                if doc.selection().is_none() {
                    return Err(NONE);
                }
                could(doc.keep_selection(name), "the image keeps as many selections as it can")
            }
            Step::Kept { name, op } => {
                let at = doc.state.kept.iter().position(|k| k.name == *name);
                could(at.is_some_and(|at| doc.select_kept(at, *op)), "no selection is kept by that name")
            }
            Step::Trace { how, hide } => {
                if !trace::can_trace(doc) {
                    return Err(NO_PAINT);
                }
                could(doc.trace_layer(how, *hide), "nothing is large enough to make a shape of")
            }
            Step::Shape([r, g, b, a]) => {
                if doc.selection().is_none() {
                    return Err(NONE);
                }
                could(doc.shape_of_selection(Rgba { r: *r, g: *g, b: *b, a: *a }), "no shape could be made of the selection")
            }
            Step::Panels(page) => could(doc.add_panels(page), "there is no room for the panels"),
        }
    }
}

/// A step, and whether it is done.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub on: bool,
    pub step: Step,
}

/// Steps to be done one after the other.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Routine {
    pub name: String,
    #[serde(deserialize_with = "those_known")]
    pub steps: Vec<Entry>,
    /// The key that does them, as [`crate::keymap::Shortcut`] writes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

/// What files with steps in them are called.
pub const EXTENSION: &str = "specksteps";
/// No such file is larger than this.
const LARGEST: u64 = 16 << 20;

/// What is in such a file.
#[derive(Serialize, Deserialize)]
struct Shared {
    /// What kind of file it is, and the version of that.
    specks_steps: u32,
    #[serde(flatten)]
    routine: Routine,
}

/// The steps that can be read: a file may be from a later version.
fn those_known<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Vec<Entry>, D::Error> {
    let all = Vec::<serde_json::Value>::deserialize(from)?;
    Ok(all.into_iter().filter_map(|v| serde_json::from_value(v).map_err(|e| log::warn!("leaving out a step: {e}")).ok()).collect())
}

impl Routine {
    /// Write them to a file for others. The key stays here.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let shared = Shared { specks_steps: 1, routine: Routine { key: None, ..self.clone() } };
        let text = serde_json::to_string_pretty(&shared).map_err(|e| e.to_string())?;
        crate::files::replace_with(path, text.as_bytes())
    }

    /// Read such a file. Gives how many steps in it are not known here, too.
    pub fn load(path: &Path) -> Result<(Routine, usize), String> {
        const WHAT: &str = "it is not a file of recorded steps";
        if std::fs::metadata(path).map_err(|e| e.to_string())?.len() > LARGEST {
            return Err(WHAT.to_owned());
        }
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let all: serde_json::Value = serde_json::from_str(&text).map_err(|_| WHAT)?;
        let count = all.get("steps").and_then(|s| s.as_array()).map_or(0, Vec::len);
        let Shared { mut routine, .. } = serde_json::from_value(all).map_err(|_| WHAT)?;
        routine.key = None;
        if routine.name.trim().is_empty() {
            routine.name = path.file_stem().map_or_else(String::new, |s| s.to_string_lossy().into_owned());
        }
        let missing = count - routine.steps.len();
        Ok((routine, missing))
    }

    /// Do the steps to an image, as one that can be undone. Says what could
    /// not be done.
    pub fn play(&self, doc: &mut Document) -> Vec<String> {
        let mut notes = Vec::new();
        doc.as_one_step(&self.name, |doc| {
            for (i, entry) in self.steps.iter().enumerate().filter(|(_, e)| e.on) {
                if let Err(why) = entry.step.play(doc) {
                    notes.push(format!("Step {}, “{}”: {why}", i + 1, entry.step.name()));
                }
            }
        });
        notes
    }
}

/// Where files go that steps are done to, and as what.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Output {
    /// Nothing for the folder that each is in.
    pub folder: Option<PathBuf>,
    /// Put at the end of each name.
    pub ending: String,
    /// The extension, or nothing to keep that of each file.
    pub format: Option<&'static str>,
    /// Write over what is there. Otherwise a number is put to the name.
    pub replace: bool,
    /// Of a JPEG, from 1 to 100.
    pub quality: Option<u8>,
}

/// The formats there are to choose from.
pub const FORMATS: [&str; 6] = ["png", "jpg", "webp", "tiff", "ora", "psd"];

impl Output {
    /// Where a file is to go, and never over itself.
    fn path(&self, of: &Path) -> Result<PathBuf, String> {
        let folder = self.folder.as_deref().or(of.parent()).unwrap_or(Path::new("."));
        let stem = of.file_stem().unwrap_or_default().to_string_lossy();
        let own = of.extension().and_then(|e| e.to_str()).filter(|_| io::is_supported(of) && !io::only_read(of));
        let extension = self.format.or(own).unwrap_or("png");
        if self.replace {
            let path = folder.join(format!("{stem}{}.{extension}", self.ending));
            let itself = path.canonicalize().is_ok_and(|p| of.canonicalize().is_ok_and(|of| of == p));
            return if itself { Err("it would be written over by what is made of it".to_owned()) } else { Ok(path) };
        }
        let free = (1..)
            .map(|n| if n == 1 { String::new() } else { format!("-{n}") })
            .map(|n| folder.join(format!("{stem}{}{n}.{extension}", self.ending)))
            .find(|path| !path.exists());
        Ok(free.unwrap_or_default())
    }

    /// Do the steps to a file and write what comes of it to another.
    /// Returns where that is, and what there is to say about it.
    pub fn run(&self, routine: &Routine, file: &Path) -> Result<(PathBuf, Vec<String>), String> {
        let (mut doc, note) = io::load_noted(file, 0)?;
        let mut notes: Vec<String> = note.into_iter().chain(routine.play(&mut doc)).collect();
        if let Some(folder) = &self.folder {
            std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        }
        let path = self.path(file)?;
        // What was said on opening it matters less than what it is now.
        notes.extend(io::save_as(&doc, &path, self.quality.unwrap_or(io::QUALITY))?);
        if doc.state.animated() && !io::keeps_frames(&path) {
            notes.push("only the frame it was left at".to_owned());
        }
        Ok((path, notes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filters::EffectKind;

    fn entry(step: Step) -> Entry {
        Entry { on: true, step }
    }

    fn sample() -> Routine {
        let looks = vec![crate::looks::Look::new(crate::looks::LookKind::Glow)];
        let steps = vec![
            entry(Step::Plain(Plain::DuplicateLayer)),
            entry(Step::Effect(Effect::Blur { radius: 2.0 })),
            entry(Step::Blend(BlendMode::Screen)),
            entry(Step::Opacity(0.5)),
            entry(Step::Style(Arc::new(Style { looks, ..Default::default() }))),
            Entry { on: false, step: Step::Plain(Plain::Clear) },
            entry(Step::Adjust(EffectKind::Curves.start())),
            entry(Step::Scale { to: Size::Longest(50), by: Filter::Cubic }),
            entry(Step::Reshape(Reshape::Grow(3))),
            entry(Step::Plain(Plain::Flatten)),
        ];
        Routine { name: "Glow".to_owned(), steps, key: Some("Ctrl+F5".to_owned()) }
    }

    #[test]
    fn steps_are_one_to_undo_and_say_what_they_could_not() {
        let mut doc = Document::new(0, "x", 100, 60, Some(Rgba::WHITE));
        doc.add_layer();
        doc.undo_limit = 4;
        let rows = doc.state.layers.len();
        let before = (doc.undo_depth(), doc.version());
        let notes = sample().play(&mut doc);
        assert_eq!(notes, ["Step 9, “Grow the selection by 3 px”: nothing is selected"]);
        assert_eq!((doc.width(), doc.height(), doc.state.layers.len()), (50, 30, 1));
        assert_eq!((doc.undo_depth(), doc.undo_label()), (before.0 + 1, Some("Glow")));
        doc.undo();
        assert_eq!((doc.width(), doc.height(), doc.state.layers.len()), (100, 60, rows));
        assert_eq!((doc.undo_depth(), doc.version()), before);
        doc.redo();
        assert_eq!(doc.width(), 50);
    }

    #[test]
    fn they_are_kept_and_those_unknown_left_out() {
        let all = sample();
        let text = serde_json::to_string(&all).unwrap();
        assert_eq!(serde_json::from_str::<Routine>(&text).unwrap(), all);
        let strange = text.replacen("\"Flatten\"", "\"Levitate\"", 1);
        let read: Routine = serde_json::from_str(&strange).unwrap();
        assert_eq!(read.steps.len(), all.steps.len() - 1);
    }

    #[test]
    fn they_go_to_a_file_and_back_without_their_key() {
        let folder = std::env::temp_dir().join(format!("specks-shared-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (file, other) = (folder.join("a.specksteps"), folder.join("b.specksteps"));
        sample().save(&file).unwrap();
        assert_eq!(Routine::load(&file), Ok((Routine { key: None, ..sample() }, 0)));
        // One from a later version, with no name of its own.
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&other, text.replacen("\"Flatten\"", "\"Levitate\"", 1).replacen("Glow\",", "\",", 1)).unwrap();
        let (read, missing) = Routine::load(&other).unwrap();
        assert_eq!((read.name.as_str(), read.steps.len(), missing), ("b", sample().steps.len() - 1, 1));
        std::fs::write(&other, "{\"name\": \"x\"}").unwrap();
        assert!(Routine::load(&other).is_err() && Routine::load(&folder.join("none")).is_err());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn selections_are_made_by_colour_kept_and_taken_up_again() {
        let mut doc = Document::new(0, "x", 40, 20, Some(Rgba::WHITE));
        doc.target_mut().fill_rect(crate::tiles::IRect::new(0, 0, 10, 20), Rgba::rgb(1.0, 0.0, 0.0).to_px());
        let reds = ColourRange { wanted: crate::range::Wanted::Reds, ..Default::default() };
        let steps = vec![
            entry(Step::Colours { range: reds, op: SelectOp::Replace, layer: false }),
            entry(Step::Keep("red".into())),
            entry(Step::Plain(Plain::Deselect)),
            entry(Step::Kept { name: "red".into(), op: SelectOp::Replace }),
            entry(Step::Kept { name: "blue".into(), op: SelectOp::Replace }),
            entry(Step::Rename("Ground".into())),
            entry(Step::Lock(true)),
            entry(Step::Plain(Plain::Clear)),
        ];
        let notes = Routine { name: "Reds".into(), steps, key: None }.play(&mut doc);
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes[0].contains("blue") && notes[1].contains("locked"));
        let sel = doc.selection().unwrap();
        assert!(sel.get(5, 5) > 200 && sel.get(20, 5) == 0);
        assert_eq!((doc.active_layer().name.as_str(), doc.active_layer().locked), ("Ground", true));
    }

    #[test]
    fn files_go_beside_and_never_over_others() {
        let folder = std::env::temp_dir().join(format!("specks-steps-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("a.png");
        io::save(&Document::new(0, "a", 100, 60, Some(Rgba::WHITE)), &file).unwrap();
        let out = Output::default();
        let half =
            Routine { name: "Half".into(), steps: vec![entry(Step::Scale { to: Size::Percent(50.0), by: Filter::Linear })], key: None };
        assert_eq!(out.run(&half, &file).unwrap(), (folder.join("a-2.png"), vec![]));
        assert_eq!(io::load(&folder.join("a-2.png"), 0).unwrap().width(), 50);
        assert_eq!(io::load(&file, 0).unwrap().width(), 100);
        let out = Output { folder: Some(folder.join("b")), ending: "-s".into(), format: Some("jpg"), ..Default::default() };
        assert_eq!(out.run(&half, &file).unwrap().0, folder.join("b/a-s.jpg"));
        assert!(out.run(&half, &folder.join("none.png")).is_err());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn sizes_keep_their_proportions() {
        for (to, size) in [
            (Size::Percent(50.0), (300, 200)),
            (Size::Longest(60), (60, 40)),
            (Size::Height(100), (150, 100)),
            (Size::Exactly(7, 9), (7, 9)),
        ] {
            assert_eq!(to.of((600, 400)), size);
        }
        // What is asked for too large is told so, and nothing is done.
        let mut doc = Document::new(0, "x", 24, 24, None);
        for to in [Size::Longest(100_000), Size::Exactly(i32::MAX, 1), Size::Exactly(29_000, 29_000), Size::Percent(f32::MAX)] {
            let routine = Routine { name: "a".into(), steps: vec![entry(Step::Scale { to, by: Filter::Nearest })], key: None };
            assert!(!routine.play(&mut doc).is_empty(), "{to:?}");
            assert_eq!(doc.width(), 24);
        }
    }

    #[test]
    fn wild_numbers_in_a_file_do_no_harm() {
        use crate::looks::{Look, LookKind};
        use serde_json::Value;
        /// With the number at `at` of all there are put in place of another.
        fn with(v: &mut Value, at: &mut usize, new: &Value) -> bool {
            match v {
                Value::Number(_) if *at == 0 => {
                    *v = new.clone();
                    true
                }
                Value::Number(_) => {
                    *at -= 1;
                    false
                }
                Value::Array(all) => all.iter_mut().any(|v| with(v, at, new)),
                Value::Object(all) => all.values_mut().any(|v| with(v, at, new)),
                _ => false,
            }
        }
        let wild = [1e30, -1e30, 1e9, -1e9, 70_000.0, 0.0, -1.0, 1e-30].map(|v| serde_json::json!(v));
        let whole = [i64::from(i32::MAX), i64::from(i32::MIN), i64::from(u32::MAX), 255, 0].map(|v| serde_json::json!(v));
        let mut steps: Vec<Step> = EffectKind::ALL.iter().map(|k| Step::Effect(k.start())).collect();
        steps.extend([Step::Margins([1; 4]), Step::Opacity(1.0)]);
        steps.extend([Step::Reshape(Reshape::Grow(1)), Step::Reshape(Reshape::Feather(1.0)), Step::Reshape(Reshape::Border(1))]);
        steps.extend([Step::Pick(1), Step::MoveLayer(1), Step::Panels(Page::for_image(40, 30))]);
        steps.extend([Step::Trace { how: Trace::default(), hide: true }, Step::Shape([0.5; 4])]);
        let of = Of::Dark { than: 0.5, colour: [0.0, 0.0, 0.0, 1.0] };
        steps.push(Step::Trace { how: Trace { of, ..Trace::default() }, hide: false });
        steps.extend(EffectKind::ADJUSTMENTS.iter().map(|k| Step::Adjust(k.start())));
        steps.extend(EffectKind::ALL.iter().map(|k| Step::Filters(vec![LiveFilter::new(k.start())])));
        steps.extend(LookKind::ALL.map(|k| Step::Style(Arc::new(Style { looks: vec![Look::new(k)], ..Style::default() }))));
        let range = ColourRange { has: vec![[1.0, 0.5, 0.2]], not: vec![[0.1; 3]], ..ColourRange::default() };
        steps.push(Step::Colours { range, op: SelectOp::Replace, layer: false });
        let turned = Piece::Frame { center: [20.0, 15.0], size: [20.0, 10.0], angle: 0.1, inside: false };
        let aslant = Piece::Aslant { quad: [[5.0, 5.0], [30.0, 6.0], [31.0, 25.0], [4.0, 24.0]], size: Some([20.0, 10.0]) };
        for pixels in [false, true] {
            let cut = |what: &Piece| Step::Crop(Cut { what: what.clone(), of: [40, 30], pixels, shape: Some(1.5), hard: false });
            steps.extend([cut(&turned), cut(&aslant)]);
        }
        let mut bad = Vec::new();
        for step in steps {
            let plain = serde_json::to_value(&step).unwrap();
            for place in 0.. {
                let mut any = false;
                for new in wild.iter().chain(&whole) {
                    let (mut odd, mut at) = (plain.clone(), place);
                    any |= with(&mut odd, &mut at, new);
                    let Ok(step) = serde_json::from_value::<Step>(odd) else { continue };
                    let took = std::time::Instant::now();
                    let done = std::panic::catch_unwind(|| {
                        let mut doc = crate::document::Document::new(1, "a", 40, 30, Some(Rgba::WHITE));
                        doc.fill_layer(Rgba::rgb(0.9, 0.3, 0.1));
                        doc.select_all();
                        let _ = step.play(&mut doc);
                        flatten_to_layer(doc.source());
                    });
                    // Most take a few thousandths; this is for what never
                    // ends, on a machine that is busy with other tests.
                    if done.is_err() || took.elapsed().as_secs() >= 8 {
                        bad.push(format!("{step:?} {:?}", took.elapsed()));
                    }
                }
                if !any {
                    break;
                }
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }
}
