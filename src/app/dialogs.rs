//! Dialogs: new image, image and canvas size, colour space, unsaved
//! changes, tablet settings, help.

use super::App;
use super::sound::SoundDialog;
use super::tiles::TileSizeDialog;
use super::timeline::{ExportDialog, SheetDialog, TagDialog};
use crate::color::Rgba;
use crate::colorspace::{ColorSpace, Standard};
use crate::curve::Curve;
use crate::document::{DocId, Document, Target};
use crate::export::FrameExport;
use crate::filename;
use crate::filters::{self, Effect};
use crate::gradient::{Fade, MAX_STOPS, Mix, Stop, Stops};
use crate::keymap::{self, Action};
use crate::likeness::{Cast, Likeness};
use crate::live::LiveFilter;
use crate::mixing::{Balance, Inks, Mixer};
use crate::noise::Scan;
use crate::paper::{self, Measure, Unit};
use crate::photo::{Exposure, Glass, Greys, Vibrance};
use crate::pixel::{self, Reduce};
use crate::resample::Filter;
use crate::routine::{Size, Step};
use crate::screentone::{Colours, Marks, Screentone};
use crate::selection::Reshape;
use crate::settings::ScreenSettings;
use crate::tablet::PenButtonAction;
use crate::tiles::TileLayer;
use crate::tones::{Curves, GradientMap};
use eframe::egui::{self, Color32, Key, RichText, Sense, Slider, Vec2, pos2, vec2};
use std::cell::Cell;
use std::path::PathBuf;

const MAX_SIDE: i32 = 16384;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Background {
    White,
    Transparent,
    ToolColor,
    Black,
}

pub struct NewImage {
    size: Measure,
    background: Background,
    space: Standard,
    /// Its files keep 16 bits per channel.
    deep: bool,
}

impl NewImage {
    /// In pixel mode an image starts out small, with nothing on it.
    pub fn new(deep: bool, pixel: bool, unit: Unit, ppi: f32) -> Self {
        let (width, height, background) = if pixel { (64, 64, Background::Transparent) } else { (1920, 1080, Background::White) };
        let size = Measure::new(width, height, unit, ppi);
        Self { size, background, space: Standard::Srgb, deep }
    }
}

/// What keeping 16 bits per channel in files means, for tool tips.
pub const DEEP_HINT: &str = "Specks always paints with 16 bits to each channel. Ticked, PNG, TIFF and OpenRaster files of the image keep them all, for smooth gradients and for work that will be adjusted further; unticked they get 8, which is smaller and what every program reads. Other types of file hold 8 either way.";

/// Changing an image's colour space.
pub struct SpaceDialog {
    doc: DocId,
    /// The standard space to move to, unless a profile from a file is chosen.
    standard: Standard,
    /// A space read from an ICC profile file, and whether it is the choice.
    loaded: Option<ColorSpace>,
    use_loaded: bool,
    file: String,
    message: String,
    /// Change the numbers to keep the look, rather than the other way round.
    convert: bool,
}

impl SpaceDialog {
    pub fn new(doc: DocId, current: &ColorSpace) -> Self {
        // Offer the likeliest move: out of sRGB to Display P3, else back to sRGB.
        let standard = if current.is_srgb() { Standard::DisplayP3 } else { Standard::Srgb };
        Self { doc, standard, loaded: None, use_loaded: false, file: String::new(), message: String::new(), convert: true }
    }

    /// Read an ICC profile file and make it the choice.
    pub fn load(&mut self, path: &std::path::Path) {
        self.file = path.display().to_string();
        match read_space(path) {
            Ok(space) => {
                self.message = format!("Read “{}”.", space.name());
                self.loaded = Some(space);
                self.use_loaded = true;
            }
            Err(e) => {
                self.message = format!("That file cannot be used: {e}.");
                self.loaded = None;
                self.use_loaded = false;
            }
        }
    }

    fn target(&self) -> ColorSpace {
        match &self.loaded {
            Some(space) if self.use_loaded => space.clone(),
            _ => ColorSpace::standard(self.standard),
        }
    }
}

/// Read an ICC profile from a file as a colour space.
fn read_space(path: &std::path::Path) -> Result<ColorSpace, String> {
    std::fs::read(path).map_err(|e| e.to_string()).and_then(|bytes| ColorSpace::from_icc(&bytes))
}

/// Saying what colours the screen shows.
pub struct ScreenDialog {
    /// Leave it to the system, and what that says.
    by_system: bool,
    system: Option<ColorSpace>,
    standard: Standard,
    /// A space read from an ICC profile file, and whether it is the choice.
    loaded: Option<ColorSpace>,
    use_loaded: bool,
    file: String,
    message: String,
    /// How things stood when the window opened, to go back to.
    before: ScreenSettings,
}

impl ScreenDialog {
    /// The spaces a screen can be said to show.
    const SCREENS: [(Standard, &str); 4] = [
        (Standard::Srgb, "most screens"),
        (Standard::DisplayP3, "recent laptops, phones and wide-gamut monitors"),
        (Standard::AdobeRgb, "monitors made for print work"),
        (Standard::Rec2020, "the widest video screens"),
    ];

    pub fn new(current: &ScreenSettings, space: &ColorSpace, system: Option<&ColorSpace>) -> Self {
        let from_file = current.profile.is_some() && space.as_standard() != Some(current.space);
        Self {
            by_system: current.asks(),
            system: system.cloned(),
            standard: if Self::SCREENS.iter().any(|(s, _)| *s == current.space) { current.space } else { Standard::Srgb },
            loaded: from_file.then(|| space.clone()),
            use_loaded: from_file,
            file: current.profile.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
            message: String::new(),
            before: current.clone(),
        }
    }

    /// Read an ICC profile file and make it the choice.
    pub fn load(&mut self, path: &std::path::Path) {
        self.file = path.display().to_string();
        match read_space(path) {
            Ok(space) => {
                self.message = format!("Read “{}”.", space.name());
                self.loaded = Some(space);
                (self.use_loaded, self.by_system) = (true, false);
            }
            Err(e) => {
                self.message = format!("That file cannot be used: {e}.");
                self.loaded = None;
                self.use_loaded = false;
            }
        }
    }

    fn choice(&self) -> ScreenSettings {
        if self.by_system {
            return ScreenSettings::default();
        }
        let profile = (self.use_loaded && self.loaded.is_some()).then(|| PathBuf::from(self.file.trim()));
        ScreenSettings { space: self.standard, profile, by_system: false }
    }
}

pub struct CanvasSize {
    doc: DocId,
    size: Measure,
    old: (i32, i32),
    /// Which part of the old image stays put: 0 = start, 1 = middle, 2 = end.
    anchor: (i32, i32),
}

impl CanvasSize {
    pub fn new(doc: &Document, unit: Unit) -> Self {
        let (w, h) = (doc.width(), doc.height());
        Self { doc: doc.id, size: Measure::new(w, h, unit, doc.state.ppi.unwrap_or(paper::USUAL)), old: (w, h), anchor: (1, 1) }
    }
}

/// Scaling the whole image.
pub struct ScaleImage {
    doc: DocId,
    size: Measure,
    old: (i32, i32),
    /// How many pixels went to an inch, if that was known.
    was: Option<f32>,
    /// No pixel changes, only how large they are on paper.
    kept: bool,
    /// Width and height change together.
    linked: bool,
    filter: Filter,
}

impl ScaleImage {
    pub fn new(doc: &Document, unit: Unit, filter: Filter) -> Self {
        let (w, h) = (doc.width(), doc.height());
        let was = doc.state.ppi;
        let size = Measure::new(w, h, unit, was.unwrap_or(paper::USUAL));
        Self { doc: doc.id, size, old: (w, h), was, kept: false, linked: true, filter }
    }

    /// Both sides at `factor` times the old size, as near as the limits allow.
    fn set_factor(&mut self, factor: f64) {
        let (w, h) = (self.old.0 as f64, self.old.1 as f64);
        let factor = factor.min(MAX_SIDE as f64 / w.max(h)).max(1.0 / w.min(h));
        self.size.size = [w * factor, h * factor];
    }
}

/// The ways the Select menu can change the selection's outline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReshapeKind {
    Grow,
    Shrink,
    Feather,
    Border,
}

/// Asking by how much to change the selection's outline.
pub struct ReshapeDialog {
    pub doc: DocId,
    pub kind: ReshapeKind,
}

/// The amounts last used for each kind of change, in pixels.
pub struct ReshapeAmounts {
    grow: i32,
    shrink: i32,
    feather: f32,
    border: i32,
    from_edges: bool,
}

impl Default for ReshapeAmounts {
    fn default() -> Self {
        Self { grow: 4, shrink: 4, feather: 8.0, border: 4, from_edges: false }
    }
}

/// An adjustment or filter being set up, with the image showing what it
/// would do.
pub struct EffectDialog {
    doc: DocId,
    /// The picture being worked on: a layer's paint, or its mask.
    target: Target,
    effect: Effect,
    /// The picture as it was, which is what cancelling goes back to.
    original: TileLayer,
    /// What the effect works from: a mask is filled out with white.
    source: TileLayer,
    /// Whether the layer's transparency is locked.
    lock: bool,
    /// The effect the picture shows at the moment, if any.
    shown: Option<Effect>,
    preview: bool,
    /// It is to stay on the layer, to be changed later; none where nothing
    /// can.
    stay: Option<bool>,
    /// How long working it out took last time, in seconds.
    cost: f64,
    /// How much of the picture is at each brightness, for levels and curves.
    histograms: Option<[Vec<f32>; 4]>,
}

impl EffectDialog {
    /// For the picture a document is editing; none if it has none.
    pub fn new(doc: &Document, mut effect: Effect) -> Option<Self> {
        let target = doc.active_target();
        let original = doc.picture(target)?.clone();
        let source = doc.effect_source(target)?;
        if let Effect::Likeness(like) = &mut effect {
            let space = &doc.state.space;
            like.from = Cast::of(&source, doc.selection().map(|s| &**s), space, space);
        }
        let histograms = matches!(effect, Effect::Levels { .. } | Effect::Curves(_)).then(|| filters::histograms(&source));
        Some(Self {
            doc: doc.id,
            target,
            effect,
            original,
            source,
            lock: doc.target_lock(),
            shown: None,
            preview: true,
            stay: (!doc.editing_mask() && doc.active_layer().has_paint()).then_some(false),
            cost: 0.0,
            histograms,
        })
    }

    pub(super) fn doc(&self) -> DocId {
        self.doc
    }

    pub(super) fn effect_mut(&mut self) -> &mut Effect {
        &mut self.effect
    }

    /// The image as it was before, if it is the one being worked on.
    pub(super) fn without(&self, doc: &Document) -> Option<Document> {
        let mut doc = (doc.id == self.doc).then(|| doc.snapshot())?;
        *doc.picture_mut(self.target)? = self.original.clone();
        Some(doc)
    }
}

/// A slider from −100% to 100%.
fn swing(ui: &mut egui::Ui, value: &mut f32, label: &str) {
    ui.add(
        Slider::new(value, -1.0..=1.0)
            .text(label)
            .custom_formatter(|v, _| format!("{:+.0}", v * 100.0))
            .custom_parser(|s| s.trim().trim_end_matches('%').parse::<f64>().ok().map(|v| v / 100.0)),
    );
}

/// A slider from nothing to `most`, in percent.
fn percent(ui: &mut egui::Ui, value: &mut f32, most: f32, label: &str) {
    ui.add(
        Slider::new(value, 0.0..=most)
            .text(label)
            .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
            .custom_parser(|s| s.trim().trim_end_matches('%').parse::<f64>().ok().map(|v| v / 100.0)),
    );
}

/// A slider over a channel's range, shown as 0 to 255.
fn level(ui: &mut egui::Ui, value: &mut f32, label: &str) {
    ui.add(
        Slider::new(value, 0.0..=1.0)
            .text(label)
            .custom_formatter(|v, _| format!("{:.0}", v * 255.0))
            .custom_parser(|s| s.trim().parse::<f64>().ok().map(|v| v / 255.0)),
    );
}

/// What there is to help with setting an effect.
#[derive(Clone, Copy, Default)]
pub(super) struct Aids<'a> {
    /// Of the picture it is for: see [`filters::histograms`].
    pub histograms: Option<&'a [Vec<f32>; 4]>,
    /// The saved gradients, to pick one from.
    pub gradients: &'a [Stops],
    /// The names of the pictures there are to take colours from, and where to
    /// say which it is to be: one past the last for one in a file.
    pub pictures: Option<(&'a [String], &'a Cell<Option<usize>>)>,
}

fn bars(painter: &egui::Painter, rect: egui::Rect, bins: &[f32], colour: Color32) {
    let wide = rect.width() / bins.len().max(1) as f32;
    for (i, bin) in bins.iter().enumerate() {
        // The square root keeps the small bins visible beside a big one.
        let x = rect.left() + (i as f32 + 0.5) * wide;
        let top = rect.bottom() - bin.sqrt() * rect.height();
        painter.line_segment([pos2(x, rect.bottom()), pos2(x, top)], egui::Stroke::new(wide.max(1.0), colour));
    }
}

/// The four curves, one at a time.
fn curves_controls(ui: &mut egui::Ui, curves: &mut Curves, aids: Aids) {
    const COLOURS: [Color32; 4] =
        [Color32::from_gray(225), Color32::from_rgb(255, 110, 100), Color32::from_rgb(110, 215, 110), Color32::from_rgb(120, 160, 255)];
    let id = ui.scope_id().with("curves-channel");
    let mut at = ui.data(|d| d.get_temp::<usize>(id)).unwrap_or(0);
    ui.horizontal(|ui| {
        for (i, name) in Curves::NAMES.into_iter().enumerate() {
            let changed = !curves.channel(i).is_plain();
            // On light panels those colours are too light to read.
            let own = if ui.visuals().dark_mode { COLOURS[i] } else { COLOURS[i].lerp_to_gamma(Color32::BLACK, 0.45) };
            let text = RichText::new(name).color(if at == i { ui.visuals().selection.stroke.color } else { own });
            let hover = if i == 0 { "All three channels, after what their own curves do" } else { "This channel by itself" };
            if ui.selectable_label(at == i, if changed { text.strong().underline() } else { text }).on_hover_text(hover).clicked() {
                at = i;
            }
        }
    });
    ui.data_mut(|d| d.insert_temp(id, at));
    // In the Layers panel it has to leave room for the layers.
    let size = if aids.histograms.is_some() { Vec2::splat(256.0) } else { vec2(ui.available_width(), 170.0) };
    let mut curve = curves.channel(at).clone();
    super::curves::curve_edit(ui, ["all", "red", "green", "blue"][at], &mut curve, size, COLOURS[at], |painter, rect| {
        if let Some(bins) = aids.histograms {
            bars(painter, rect, &bins[at], COLOURS[at].gamma_multiply(0.22));
        }
        // Where the other channels' curves go.
        for i in (0..4).filter(|i| *i != at && !curves.channel(*i).is_plain()) {
            let line = curves.channel(i).table(64).into_iter().enumerate();
            let place = |(x, y): (usize, f32)| pos2(rect.left() + x as f32 / 63.0 * rect.width(), rect.bottom() - y * rect.height());
            painter.add(egui::Shape::line(line.map(place).collect(), egui::Stroke::new(1.0, COLOURS[i].gamma_multiply(0.45))));
        }
    });
    if curve != *curves.channel(at) {
        curves.set_channel(at, curve);
    }
    ui.horizontal(|ui| {
        if ui.add_enabled(!curves.channel(at).is_plain(), egui::Button::new("Straighten")).clicked() {
            curves.set_channel(at, Curve::default());
        }
        if let Some(bins) = aids.histograms
            && ui.button("Automatic").on_hover_text("Each colour from its darkest to its lightest, which also takes a tint away").clicked()
        {
            for (i, bins) in bins.iter().enumerate().skip(1) {
                let [dark, light] = filters::ends(bins);
                curves.set_channel(i, Curve::new(vec![[dark, 0.0], [light, 1.0]]));
            }
        }
        ui.label(RichText::new("Click for a point, double-click it away.").weak().small());
    });
}

/// The gradient whose colours go to the dark and the light.
fn map_controls(ui: &mut egui::Ui, map: &mut GradientMap, aids: Aids) {
    let (mut gradient, mut mix) = (map.gradient().clone(), map.mix());
    ramp_controls(
        ui,
        &mut gradient,
        &mut mix,
        aids.gradients,
        ["The brightness that gets this colour", "Swap what goes to the dark and to the light"],
    );
    if gradient != *map.gradient() || mix != map.mix() {
        *map = GradientMap::new(gradient, mix);
    }
}

/// The colours of a gradient, to be changed or taken from one that was
/// saved. The `hints` are to what the place of a colour is, and to what
/// turning them round does.
pub(super) fn ramp_controls(ui: &mut egui::Ui, gradient: &mut Stops, mix: &mut Mix, saved: &[Stops], hints: [&str; 2]) {
    let id = ui.scope_id().with("map-stop");
    let mut picked = ui.data(|d| d.get_temp::<usize>(id)).unwrap_or(0);
    let wide = ui.available_width().min(256.0) - 14.0;
    stops_bar(ui, gradient, &mut picked, *mix, wide);
    picked = picked.min(gradient.stops.len().saturating_sub(1));
    ui.horizontal(|ui| {
        let count = gradient.stops.len();
        if let Some(stop) = gradient.stops.get_mut(picked) {
            stop_colour(ui, stop);
            let mut percent = stop.at * 100.0;
            let place = egui::DragValue::new(&mut percent).range(0.0..=100.0).suffix(" %").max_decimals(1).speed(0.2);
            if ui.add(place).on_hover_text(hints[0]).changed() {
                stop.at = percent / 100.0;
            }
        }
        if ui.add_enabled(count > 2, egui::Button::new("Remove")).on_hover_text("Take this colour out").clicked() {
            gradient.stops.remove(picked);
            picked = picked.saturating_sub(1);
        }
        if ui.button("Turn round").on_hover_text(hints[1]).clicked() {
            gradient.stops.iter_mut().for_each(|s| s.at = 1.0 - s.at);
        }
    });
    ui.data_mut(|d| d.insert_temp(id, picked));
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt("map-gradients").selected_text("Saved gradients").width(130.0).show_ui(ui, |ui| {
            for saved in saved {
                ui.horizontal(|ui| {
                    let (rect, bar) = ui.allocate_exact_size(vec2(70.0, 16.0), Sense::click());
                    super::panels::paint_gradient(ui.painter(), rect, &saved.in_order(), *mix);
                    if ui.selectable_label(gradient.stops == saved.stops, &saved.name).clicked() || bar.clicked() {
                        *gradient = saved.clone();
                        ui.close();
                    }
                });
            }
        });
        let mut even = *mix == Mix::Perceptual;
        if ui.checkbox(&mut even, "Even").on_hover_text(Mix::Perceptual.description()).changed() {
            *mix = if even { Mix::Perceptual } else { Mix::Plain };
        }
    });
}

fn stop_colour(ui: &mut egui::Ui, stop: &mut Stop) {
    let [r, g, b] = stop.colour.to_rgb8();
    let mut rgba = [r, g, b, (stop.colour.a.clamp(0.0, 1.0) * 255.0).round() as u8];
    if ui.color_edit_button_srgba_unmultiplied(&mut rgba).changed() {
        stop.colour = Rgba { a: rgba[3] as f32 / 255.0, ..Rgba::from_u8(rgba[0], rgba[1], rgba[2]) };
    }
}

/// A row of names to pick one from, which is remembered. Those in use are
/// underlined.
fn one_of<const N: usize>(ui: &mut egui::Ui, salt: &str, names: [&str; N], used: [bool; N]) -> usize {
    let id = ui.scope_id().with(salt);
    let mut at = ui.data(|d| d.get_temp::<usize>(id)).unwrap_or(0).min(N - 1);
    ui.horizontal(|ui| {
        for (i, name) in names.into_iter().enumerate() {
            let text = RichText::new(name);
            ui.selectable_value(&mut at, i, if used[i] { text.underline() } else { text });
        }
    });
    ui.data_mut(|d| d.insert_temp(id, at));
    at
}

fn likeness_controls(ui: &mut egui::Ui, like: &mut Likeness, aids: Aids) {
    let name = if like.to.is_none() { "Pick a picture" } else { &like.like };
    match aids.pictures {
        Some((names, picked)) => {
            ui.horizontal(|ui| {
                ui.label("Like");
                egui::ComboBox::from_id_salt("specks-likeness").selected_text(name).width(170.0).truncate().show_ui(ui, |ui| {
                    for (i, name) in names.iter().enumerate() {
                        if ui.selectable_label(false, name).clicked() {
                            picked.set(Some(i));
                        }
                    }
                    if ui.selectable_label(false, "From a file…").clicked() {
                        picked.set(Some(names.len()));
                    }
                });
            });
        }
        None => {
            ui.label(format!("Like {name}"));
        }
    }
    ui.add_enabled_ui(like.to.is_some(), |ui| {
        percent(ui, &mut like.strength, 1.0, "Strength");
        ui.checkbox(&mut like.keep_light, "Keep its lights and darks").on_hover_text("Only the colours change, not how light anything is");
    });
}

fn balance_controls(ui: &mut egui::Ui, balance: &mut Balance) {
    let used = [balance.darks, balance.middles, balance.lights].map(|p| p != [0.0; 3]);
    let at = one_of(ui, "balance-part", Balance::NAMES, used);
    let part = balance.part(at);
    for (value, [less, more]) in part.iter_mut().zip([["Cyan", "Red"], ["Magenta", "Green"], ["Yellow", "Blue"]]) {
        swing(ui, value, &format!("{less} – {more}"));
    }
    ui.checkbox(&mut balance.keep_light, "Keep how light it is").on_hover_text("Only the hue changes, and how strong it is");
}

fn exposure_controls(ui: &mut egui::Ui, exposure: &mut Exposure) {
    ui.add(Slider::new(&mut exposure.stops, -6.0..=6.0).text("Stops").max_decimals(2)).on_hover_text("Each is twice the light");
    ui.add(Slider::new(&mut exposure.offset, -0.5..=0.5).text("Offset").fixed_decimals(3).smallest_positive(0.001))
        .on_hover_text("Light added everywhere, which shows most in the darks");
    ui.add(Slider::new(&mut exposure.gamma, 0.1..=10.0).logarithmic(true).text("Midtones").max_decimals(2));
}

fn screentone_controls(ui: &mut egui::Ui, tone: &mut Screentone) {
    ui.horizontal(|ui| {
        for marks in Marks::ALL {
            ui.selectable_value(&mut tone.marks, marks, marks.name());
        }
    });
    ui.add(Slider::new(&mut tone.spacing, 2.0..=200.0).logarithmic(true).text("Spacing").suffix(" px").max_decimals(1))
        .on_hover_text("From one to the next");
    ui.add(Slider::new(&mut tone.angle, -90.0..=90.0).text("Angle").suffix("°").max_decimals(0));
    ui.horizontal(|ui| {
        let mut few = tone.tones.is_some();
        if ui
            .checkbox(&mut few, "Flat tones")
            .on_hover_text("A few sizes of mark and none between, as with tones cut from sheets")
            .changed()
        {
            tone.tones = few.then_some(5);
        }
        if let Some(tones) = &mut tone.tones {
            ui.add(egui::DragValue::new(tones).range(2..=32).speed(0.05));
        }
    });
    ui.horizontal(|ui| {
        let printed = tone.colours == Colours::Printed;
        if ui.radio(!printed, "Ink").clicked() && printed {
            tone.colours = Colours::USUAL;
        }
        if let Colours::Two(ink, paper) = &mut tone.colours {
            flat_colour(ui, ink);
            ui.label("on");
            flat_colour(ui, paper);
        }
        let tip = "Cyan, magenta, yellow and black, each at its own angle";
        if ui.radio(printed, "In print").on_hover_text(tip).clicked() {
            tone.colours = Colours::Printed;
        }
    });
}

/// A colour of the image that is not see-through.
fn flat_colour(ui: &mut egui::Ui, colour: &mut [f32; 3]) {
    let mut rgb = colour.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
    if ui.color_edit_button_srgb(&mut rgb).changed() {
        *colour = rgb.map(|v| v as f32 / 255.0);
    }
}

fn greys_controls(ui: &mut egui::Ui, greys: &mut Greys) {
    ui.label("How light these become:");
    for (part, name) in greys.parts.iter_mut().zip(Greys::NAMES) {
        let mut shown = *part * 100.0;
        if ui.add(Slider::new(&mut shown, -200.0..=300.0).text(name).suffix("%").max_decimals(0)).changed() {
            *part = shown / 100.0;
        }
    }
    ui.horizontal(|ui| {
        let mut tinted = greys.tint.is_some();
        if ui.checkbox(&mut tinted, "Tint").on_hover_text("Give the greys a colour, as old photographs have").changed() {
            greys.tint = tinted.then_some(Greys::TINT);
        }
        if let Some(tint) = &mut greys.tint {
            flat_colour(ui, tint);
        }
    });
}

fn glass_controls(ui: &mut egui::Ui, glass: &mut Glass) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (name, [r, g, b]) in Glass::SORTS {
            let (rect, spot) = ui.allocate_exact_size(vec2(22.0, 18.0), Sense::click());
            ui.painter().rect_filled(rect.shrink(2.0), 3.0, Color32::from_rgb(r, g, b));
            let colour = [r, g, b].map(|v| v as f32 / 255.0);
            if glass.colour == colour {
                ui.painter().rect_stroke(rect.shrink(1.0), 3.0, egui::Stroke::new(2.0, Color32::WHITE), egui::StrokeKind::Middle);
            }
            if spot.on_hover_text(name).clicked() {
                glass.colour = colour;
            }
        }
        flat_colour(ui, &mut glass.colour);
    });
    percent(ui, &mut glass.density, 1.0, "Density");
    ui.checkbox(&mut glass.keep_light, "Keep how light it is").on_hover_text("Else the glass takes light away, as a real one does");
}

fn inks_controls(ui: &mut egui::Ui, inks: &mut Inks) {
    const COLOURS: [[u8; 3]; 9] = [
        [230, 50, 50],
        [235, 220, 50],
        [60, 190, 60],
        [50, 200, 210],
        [70, 90, 235],
        [215, 60, 205],
        [245, 245, 245],
        [128, 128, 128],
        [25, 25, 25],
    ];
    let id = ui.scope_id().with("inks-colour");
    let mut at = ui.data(|d| d.get_temp::<usize>(id)).unwrap_or(0).min(8);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (i, [r, g, b]) in COLOURS.into_iter().enumerate() {
            let (rect, spot) = ui.allocate_exact_size(vec2(22.0, 18.0), Sense::click());
            ui.painter().rect_filled(rect.shrink(2.0), 3.0, Color32::from_rgb(r, g, b));
            let edge = if i == at { Color32::WHITE } else { Color32::from_gray(70) };
            ui.painter().rect_stroke(
                rect.shrink(1.0),
                3.0,
                egui::Stroke::new(if i == at { 2.0 } else { 1.0 }, edge),
                egui::StrokeKind::Middle,
            );
            if inks.inks[i] != [0.0; 4] {
                let foot = rect.center_bottom() + vec2(0.0, 2.0);
                ui.painter().circle_filled(foot, 1.5, Color32::WHITE);
            }
            if spot.on_hover_text(Inks::NAMES[i]).clicked() {
                at = i;
            }
        }
    });
    ui.data_mut(|d| d.insert_temp(id, at));
    ui.label(format!("In the {}:", Inks::NAMES[at].to_lowercase()));
    for (value, name) in inks.inks[at].iter_mut().zip(["Cyan", "Magenta", "Yellow", "Black"]) {
        swing(ui, value, name);
    }
    ui.horizontal(|ui| {
        ui.radio_value(&mut inks.absolute, false, "Of what is there")
            .on_hover_text("Shares of the ink a colour already has: 10% more of half is 5%");
        ui.radio_value(&mut inks.absolute, true, "Of all").on_hover_text("Shares of all the ink there could be: 10% more of half is 10%");
    });
}

fn mixer_controls(ui: &mut egui::Ui, mixer: &mut Mixer) {
    let plain = Mixer::default().channels;
    let row = if mixer.in_greys {
        ui.label("The greys are made of:");
        &mut mixer.grey
    } else {
        let used = std::array::from_fn(|i| mixer.channels[i] != plain[i]);
        let at = one_of(ui, "mixer-channel", Mixer::NAMES, used);
        &mut mixer.channels[at]
    };
    for (value, name) in row.iter_mut().zip(["Red", "Green", "Blue", "Always"]) {
        let slider = Slider::new(value, if name == "Always" { -1.0..=1.0 } else { -2.0..=2.0 }).text(name);
        let percent = |s: &str| s.trim().trim_end_matches('%').parse::<f64>().ok().map(|v| v / 100.0);
        ui.add(slider.custom_formatter(|v, _| format!("{:.0}%", v * 100.0)).custom_parser(percent));
    }
    let sum = row[..3].iter().sum::<f32>() * 100.0;
    ui.horizontal(|ui| {
        ui.checkbox(&mut mixer.in_greys, "In greys");
        ui.weak(format!("{sum:.0}% in all")).on_hover_text("At 100% white stays white");
    });
}

/// The sliders for an effect.
pub(super) fn effect_controls(ui: &mut egui::Ui, effect: &mut Effect, aids: Aids) {
    match effect {
        Effect::BrightnessContrast { brightness, contrast } => {
            swing(ui, brightness, "Brightness");
            swing(ui, contrast, "Contrast");
        }
        Effect::HueSaturation { hue, saturation, lightness } => {
            ui.add(Slider::new(hue, -180.0..=180.0).text("Hue").suffix("°").max_decimals(0));
            swing(ui, saturation, "Saturation");
            swing(ui, lightness, "Lightness");
        }
        Effect::Levels { black, white, gamma, out_black, out_white } => {
            if let Some([bins, ..]) = aids.histograms {
                let (rect, _) = ui.allocate_exact_size(vec2(256.0, 56.0), Sense::hover());
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 2.0, Color32::from_gray(18));
                bars(&painter, rect, bins, Color32::from_gray(170));
                for (at, colour) in [(*black, Color32::from_rgb(90, 160, 255)), (*white, Color32::from_rgb(255, 200, 90))] {
                    let x = rect.left() + at * 255.0 + 0.5;
                    painter.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], egui::Stroke::new(1.0, colour));
                }
            }
            if let Some([_, red, green, blue]) = aids.histograms
                && ui.button("Automatic").on_hover_text("From the darkest to the lightest that is there").clicked()
            {
                let ends = [red, green, blue].map(|bins| filters::ends(bins));
                *black = ends.iter().map(|e| e[0]).fold(1.0, f32::min);
                *white = ends.iter().map(|e| e[1]).fold(0.0, f32::max);
            }
            level(ui, black, "Black point");
            level(ui, white, "White point");
            ui.add(Slider::new(gamma, 0.1..=10.0).logarithmic(true).text("Midtones").max_decimals(2));
            ui.add_space(4.0);
            level(ui, out_black, "Darkest out");
            level(ui, out_white, "Lightest out");
            // The two points cannot cross.
            *white = white.max(*black + 1.0 / 255.0).min(1.0);
            *black = black.min(*white - 1.0 / 255.0).max(0.0);
        }
        Effect::Posterize { levels } => {
            ui.add(Slider::new(levels, 2..=32).text("Levels"));
        }
        Effect::Threshold { level: at } => level(ui, at, "Level"),
        Effect::Curves(curves) => curves_controls(ui, curves, aids),
        Effect::GradientMap(map) => map_controls(ui, map, aids),
        Effect::Screentone(tone) => screentone_controls(ui, tone),
        Effect::Likeness(like) => likeness_controls(ui, like, aids),
        Effect::Balance(balance) => balance_controls(ui, balance),
        Effect::Inks(inks) => inks_controls(ui, inks),
        Effect::Mixer(mixer) => mixer_controls(ui, mixer),
        Effect::Exposure(exposure) => exposure_controls(ui, exposure),
        Effect::Vibrance(Vibrance { vibrance, saturation }) => {
            swing(ui, vibrance, "Vibrance");
            swing(ui, saturation, "Saturation");
        }
        Effect::Greys(greys) => greys_controls(ui, greys),
        Effect::Glass(glass) => glass_controls(ui, glass),
        Effect::Blur { radius } => {
            ui.add(Slider::new(radius, 0.2..=250.0).logarithmic(true).text("Radius").suffix(" px").max_decimals(1));
        }
        Effect::MotionBlur { length, angle } => {
            ui.add(Slider::new(length, 1.0..=1000.0).logarithmic(true).text("Length").suffix(" px").max_decimals(0));
            ui.add(Slider::new(angle, -90.0..=90.0).text("Angle").suffix("°").max_decimals(0));
        }
        Effect::RadialBlur { zoom, amount, centre } => {
            ui.horizontal(|ui| {
                ui.radio_value(zoom, false, "Spin").on_hover_text("Smeared round the middle");
                ui.radio_value(zoom, true, "Zoom").on_hover_text("Smeared out from the middle");
            });
            if *zoom {
                percent(ui, amount, 1.0, "Amount");
            } else {
                let mut degrees = *amount * 360.0;
                if ui.add(Slider::new(&mut degrees, 0.0..=360.0).text("Angle").suffix("°").max_decimals(1)).changed() {
                    *amount = degrees / 360.0;
                }
            }
            ui.add_space(4.0);
            percent(ui, &mut centre[0], 1.0, "Middle, across");
            percent(ui, &mut centre[1], 1.0, "Middle, down");
        }
        Effect::LensBlur { radius, blades, turn, glow } => {
            ui.add(Slider::new(radius, 0.5..=100.0).logarithmic(true).text("Radius").suffix(" px").max_decimals(1));
            percent(ui, glow, 1.0, "Glow of the lights");
            ui.horizontal(|ui| {
                ui.label("Opening");
                let text = |n: u32| if n < 3 { "Round".to_owned() } else { format!("{n} sides") };
                egui::ComboBox::from_id_salt("lens-blades").selected_text(text(*blades)).width(80.0).show_ui(ui, |ui| {
                    for n in [0, 3, 4, 5, 6, 7, 8] {
                        ui.selectable_value(blades, n, text(n));
                    }
                });
                if *blades >= 3 {
                    ui.add(egui::DragValue::new(turn).range(-180.0..=180.0).suffix("°").max_decimals(0))
                        .on_hover_text("How far it is turned");
                }
            });
        }
        Effect::HighPass { radius } => {
            ui.add(Slider::new(radius, 0.3..=250.0).logarithmic(true).text("Radius").suffix(" px").max_decimals(1));
        }
        Effect::Offset { across, down } => {
            for (by, name) in [(across, "Across"), (down, "Down")] {
                let mut part = *by * 100.0;
                if ui.add(Slider::new(&mut part, 0.0..=100.0).text(name).suffix("%").max_decimals(1)).changed() {
                    *by = part / 100.0;
                }
            }
            ui.label(RichText::new("What goes out on one side comes in on the other").weak().small());
        }
        Effect::Calm { light, colour } => {
            percent(ui, light, 4.0, "Light");
            percent(ui, colour, 4.0, "Colour");
            ui.label(RichText::new("Of the noise that is found in it. Edges stay.").weak().small());
        }
        Effect::Scan(Scan { lines, paper, clear }) => {
            percent(ui, lines, 0.7, "Darker lines");
            percent(ui, paper, 0.7, "Whiter paper");
            ui.checkbox(clear, "Take the paper away").on_hover_text("Only what is drawn on it stays, for a layer over your colours");
        }
        Effect::Median { radius } => {
            ui.add(Slider::new(radius, 1..=50).logarithmic(true).text("Radius").suffix(" px"));
        }
        Effect::Clouds { size, detail, seed, .. } => {
            ui.add(Slider::new(size, 4.0..=2000.0).logarithmic(true).text("Size").suffix(" px").max_decimals(0));
            percent(ui, detail, 0.9, "Detail");
            if ui.button("Different clouds").clicked() {
                *seed = seed.wrapping_add(1);
            }
            ui.label(RichText::new("From the foreground to the background colour").weak().small());
        }
        Effect::Sharpen { amount, radius, threshold } => {
            percent(ui, amount, 4.0, "Amount");
            ui.add(Slider::new(radius, 0.3..=30.0).logarithmic(true).text("Radius").suffix(" px").max_decimals(1));
            percent(ui, threshold, 0.25, "Threshold");
        }
        Effect::Pixelate { size } => {
            ui.add(Slider::new(size, 2..=256).logarithmic(true).text("Square").suffix(" px"));
        }
        Effect::Noise { amount, coloured, seed } => {
            percent(ui, amount, 1.0, "Amount");
            ui.horizontal(|ui| {
                ui.checkbox(coloured, "Coloured");
                if ui.button("Different grain").clicked() {
                    *seed = seed.wrapping_add(1);
                }
            });
        }
        Effect::Invert | Effect::Desaturate => {}
    }
}

/// What is to be written for other programs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportKind {
    Frames(FrameExport),
    /// A set of tiles, by its id.
    Tileset(u64),
    /// The tilemap layers, for the Tiled editor.
    Tiled,
    /// The picture in inks.
    Print(crate::print::PrintFile),
    /// A flattened copy, which is made already.
    Copy(crate::copy::Format),
    /// How the image came to be.
    Timelapse(crate::timelapse::Cut),
}

impl ExportKind {
    pub fn extension(self) -> &'static str {
        match self {
            ExportKind::Frames(what) => what.file.extension(),
            ExportKind::Tileset(_) => "png",
            ExportKind::Tiled => "tmj",
            ExportKind::Print(file) => file.extension(),
            ExportKind::Copy(format) => format.extension(),
            ExportKind::Timelapse(cut) => cut.extension(),
        }
    }
}

/// What a file is being asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathPurpose {
    Open,
    Save(DocId),
    ImportPalette,
    ExportPalette,
    ImportGradients,
    ExportGradients,
    /// Files to do recorded steps to, and the folder for what comes of it.
    StepFiles,
    StepFolder,
    ImportSteps,
    /// Which of them.
    ExportSteps(usize),
    Export(DocId, ExportKind),
    /// A sheet to cut tiles from.
    ImportTiles(DocId),
    ImportFrames(DocId),
    ImportSound(DocId),
    Reference,
    /// A picture to make a brush tip of.
    BrushTip,
    /// And one for the paper under a brush.
    BrushPaper,
    Pattern,
    /// A picture to take the colours of.
    Likeness,
    ImportBrushes,
    /// Which of the sets.
    ExportBrushes(usize),
}

impl PathPurpose {
    pub fn saves(self) -> bool {
        matches!(
            self,
            PathPurpose::Save(_)
                | PathPurpose::ExportPalette
                | PathPurpose::ExportGradients
                | PathPurpose::ExportSteps(_)
                | PathPurpose::ExportBrushes(_)
                | PathPurpose::Export(..)
        )
    }

    pub fn title(self) -> &'static str {
        match self {
            PathPurpose::Open => "Open Image",
            PathPurpose::Save(_) => "Save Image As",
            PathPurpose::ImportPalette => "Import Palette",
            PathPurpose::StepFiles => "Files to Do the Steps To",
            PathPurpose::StepFolder => "Folder for the New Files",
            PathPurpose::ImportSteps => "Import Recorded Steps",
            PathPurpose::ExportSteps(_) => "Export Recorded Steps",
            PathPurpose::ExportPalette => "Export Palette",
            PathPurpose::ImportGradients => "Import Gradients",
            PathPurpose::ExportGradients => "Export Gradient",
            PathPurpose::Export(_, ExportKind::Frames(_)) => "Export Animation",
            PathPurpose::Export(_, ExportKind::Tileset(_)) => "Export Tileset",
            PathPurpose::Export(_, ExportKind::Tiled) => "Export Tilemap for Tiled",
            PathPurpose::Export(_, ExportKind::Print(_)) => "Save for Print",
            PathPurpose::Export(_, ExportKind::Copy(_)) => "Export a Copy",
            PathPurpose::Export(_, ExportKind::Timelapse(_)) => "Save Time-lapse",
            PathPurpose::ImportTiles(_) => "Import Tileset",
            PathPurpose::ImportFrames(_) => "Add Images as Frames",
            PathPurpose::ImportSound(_) => "Add Sound",
            PathPurpose::Reference => "Open Reference Image",
            PathPurpose::BrushTip => "Brush Tip from a Picture",
            PathPurpose::BrushPaper => "Brush Paper from a Picture",
            PathPurpose::Pattern => "Picture to Fill With",
            PathPurpose::Likeness => "Picture With the Colours Wanted",
            PathPurpose::ImportBrushes => "Import Brushes",
            PathPurpose::ExportBrushes(_) => "Export Brushes",
        }
    }
}

/// A plain text box for a file name, for systems without a file dialog.
pub struct PathDialog {
    pub purpose: PathPurpose,
    pub text: String,
    pub focus: bool,
}

/// Things to be told of that went only so far.
pub struct Notes {
    pub title: String,
    pub lines: Vec<String>,
}

/// The shortcut editor's own state.
#[derive(Default)]
pub struct KeyEditor {
    /// The action waiting for a key press, and which of its keys the press
    /// replaces (`None` adds one).
    pub capture: Option<(Action, Option<usize>)>,
    /// What the last change did.
    pub message: String,
    filter: String,
}

enum KeyChange {
    Remove(Action, usize),
    Reset(Action),
    ResetAll,
}

/// Choosing what new images are called.
pub struct NamesDialog {
    pattern: String,
    /// Put the cursor in the box when it opens.
    focus: bool,
}

/// Bringing an image down to a few colours.
pub struct ReduceDialog {
    doc: DocId,
    how: Reduce,
    colours: TheseColours,
    count: usize,
    /// All layers, frames and tiles, or only the active layer as it is now.
    everywhere: bool,
    /// The image keeps to the colours from then on.
    keep: bool,
}

/// Where the few colours come from.
#[derive(Clone, Copy, PartialEq)]
enum TheseColours {
    /// The palette that is showing.
    Palette,
    /// Those the image is best shown with.
    Best,
    /// The palette that the image's file has.
    File,
}

impl ReduceDialog {
    pub fn new(doc: &Document, keep: bool) -> Self {
        let colours = if keep && doc.file_palette.is_some() { TheseColours::File } else { TheseColours::Palette };
        Self { doc: doc.id, how: Reduce::Nearest, colours, count: 16, everywhere: true, keep }
    }
}

impl NamesDialog {
    pub fn new(pattern: &str) -> Self {
        Self { pattern: pattern.to_owned(), focus: true }
    }
}

#[derive(Default)]
pub struct Dialogs {
    pub new_image: Option<NewImage>,
    pub canvas_size: Option<CanvasSize>,
    pub scale_image: Option<ScaleImage>,
    pub color_space: Option<SpaceDialog>,
    pub screen: Option<ScreenDialog>,
    pub proof: Option<super::proofing::ProofDialog>,
    pub print: Option<super::proofing::PrintDialog>,
    pub copy: Option<super::copy::CopyDialog>,
    pub keep: Option<super::keep::KeepDialog>,
    pub panels: Option<super::comic::PanelsDialog>,
    pub reshape: Option<ReshapeDialog>,
    pub colours: Option<super::range::ColoursDialog>,
    pub effect: Option<EffectDialog>,
    pub reshape_amounts: ReshapeAmounts,
    pub mend: Option<super::mend::MendDialog>,
    pub colouring: super::colouring::ColouringWindow,
    pub pad: super::pad::Pad,
    pub mend_choice: super::mend::Choice,
    pub steps: super::steps::StepsWindow,
    pub names: Option<NamesDialog>,
    pub timelapse: super::timelapse::TimelapseWindow,
    pub recover: Option<super::saving::RecoverDialog>,
    pub reduce: Option<ReduceDialog>,
    pub sound: Option<SoundDialog>,
    pub tag: Option<TagDialog>,
    pub sheet: Option<SheetDialog>,
    pub export: Option<ExportDialog>,
    pub tile_size: Option<TileSizeDialog>,
    pub path: Option<PathDialog>,
    pub error: Option<String>,
    pub notes: Option<Notes>,
    pub tablet: bool,
    pub shortcuts: bool,
    pub interface: bool,
    pub overview: super::overview::Overview,
    pub histogram: super::histogram::Histogram,
    pub filters: super::filters::FiltersWindow,
    pub harmony: super::harmony::Harmony,
    pub keys: KeyEditor,
    pub gradients: GradientEditor,
    pub effects: super::effects::EffectsWindow,
    pub about: bool,
    pub finder: super::find::Finder,
}

/// Where the program's own windows go, so that clicking on an image does
/// not bury them under it.
pub(super) const ABOVE_IMAGES: egui::Order = egui::Order::Foreground;

/// The window that gradients are made and changed in.
#[derive(Default)]
pub struct GradientEditor {
    pub open: bool,
    /// Which of the gradient's colours is being worked on.
    pub stop: usize,
}

impl Dialogs {
    /// True while a dialog that takes over the keyboard is up.
    pub fn any_open(&self) -> bool {
        self.new_image.is_some()
            || self.canvas_size.is_some()
            || self.scale_image.is_some()
            || self.color_space.is_some()
            || self.screen.is_some()
            || self.proof.is_some()
            || self.print.is_some()
            || self.copy.is_some()
            || self.keep.is_some()
            || self.panels.is_some()
            || self.reshape.is_some()
            || self.mend.is_some()
            || self.colours.is_some()
            || self.effect.is_some()
            || self.names.is_some()
            || self.recover.is_some()
            || self.reduce.is_some()
            || self.tag.is_some()
            || self.sound.is_some()
            || self.sheet.is_some()
            || self.export.is_some()
            || self.tile_size.is_some()
            || self.path.is_some()
            || self.error.is_some()
            || self.notes.is_some()
    }
}

/// A gradient drawn as a bar, with a marker under it for each of its
/// colours: click a marker to pick it, drag it to move it, click between
/// them for a new one.
fn stops_bar(ui: &mut egui::Ui, gradient: &mut Stops, picked: &mut usize, mix: Mix, width: f32) {
    let (bar_height, marker) = (30.0, 14.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width + marker, bar_height + marker + 4.0), Sense::click_and_drag());
    let bar = egui::Rect::from_min_size(rect.min + vec2(marker / 2.0, 0.0), vec2(width, bar_height));
    super::panels::paint_gradient(ui.painter(), bar, &gradient.in_order(), mix);
    ui.painter().rect_stroke(bar, 0.0, egui::Stroke::new(1.0, Color32::from_black_alpha(140)), egui::StrokeKind::Outside);
    let x_of = |at: f32| bar.left() + at.clamp(0.0, 1.0) * bar.width();
    let at_of = |x: f32| ((x - bar.left()) / bar.width()).clamp(0.0, 1.0);
    let nearest = |stops: &[Stop], x: f32| {
        let by_distance = |(_, s): &(usize, &Stop)| (x_of(s.at) - x).abs();
        stops
            .iter()
            .enumerate()
            .min_by(|a, b| by_distance(a).total_cmp(&by_distance(b)))
            .filter(|hit| by_distance(hit) <= marker * 0.6)
            .map(|(i, _)| i)
    };
    let drag_id = response.id.with("stop");
    if let Some(pos) = response.interact_pointer_pos() {
        if response.drag_started() || response.clicked() {
            match nearest(&gradient.stops, pos.x) {
                Some(i) => *picked = i,
                None if gradient.stops.len() < MAX_STOPS => {
                    let at = at_of(pos.x);
                    gradient.stops.push(Stop { at, colour: gradient.colour_at(at, mix) });
                    *picked = gradient.stops.len() - 1;
                }
                None => {}
            }
            ui.data_mut(|d| d.insert_temp(drag_id, *picked));
        }
        if response.dragged()
            && let Some(i) = ui.data(|d| d.get_temp::<usize>(drag_id))
            && let Some(stop) = gradient.stops.get_mut(i)
        {
            stop.at = at_of(pos.x);
        }
    }
    for (i, stop) in gradient.stops.iter().enumerate() {
        let tip = pos2(x_of(stop.at), bar.bottom() + 2.0);
        let half = marker / 2.0;
        let shape =
            vec![tip, tip + vec2(half, half * 0.9), tip + vec2(half, marker), tip + vec2(-half, marker), tip + vec2(-half, half * 0.9)];
        let [r, g, b] = stop.colour.to_rgb8();
        let outline = if i == *picked { egui::Stroke::new(2.0, Color32::WHITE) } else { egui::Stroke::new(1.0, Color32::from_gray(150)) };
        ui.painter().add(egui::Shape::convex_polygon(shape.clone(), Color32::from_rgb(r, g, b), egui::Stroke::new(1.0, Color32::BLACK)));
        ui.painter().add(egui::Shape::closed_line(shape.iter().map(|p| *p + (tip - *p).normalized() * 1.0).collect(), outline));
    }
}

/// Width and height in the unit chosen; which of them was changed.
fn side_fields(ui: &mut egui::Ui, m: &mut Measure, units: bool) -> [bool; 2] {
    let one = m.unit.pixels(m.ppi);
    [0, 1].map(|side| {
        ui.label(["Width", "Height"][side]);
        // Just what was typed, or the field would write it anew.
        let mut v = (m.size[side] / one * 1e6).round() / 1e6;
        let speed = if m.unit == Unit::Pixels { 4.0 } else { 4.0 / one };
        let field = egui::DragValue::new(&mut v).range(1.0 / one..=f64::from(MAX_SIDE) / one).suffix(m.unit.short());
        let changed = ui.add(field.speed(speed).max_decimals(m.unit.decimals())).changed();
        if changed {
            m.size[side] = v * one;
        }
        if side == 0 && units {
            unit_box(ui, &mut m.unit);
        } else if m.unit != Unit::Pixels {
            let (w, h) = m.whole(MAX_SIDE);
            ui.weak(format!("{w} × {h} px"));
        }
        ui.end_row();
        changed
    })
}

fn unit_box(ui: &mut egui::Ui, unit: &mut Unit) {
    egui::ComboBox::from_id_salt("specks-unit").selected_text(unit.name()).width(100.0).show_ui(ui, |ui| {
        for u in Unit::ALL {
            ui.selectable_value(unit, u, u.name());
        }
    });
}

/// How many pixels go to an inch. It changes once it is typed, not with
/// each digit.
fn ppi_field(ui: &mut egui::Ui, ppi: &mut f32) -> bool {
    let field = egui::DragValue::new(ppi).range(paper::RANGE).speed(1.0).max_decimals(2).suffix(" ppi");
    let hint =
        "How many pixels go to an inch on paper. 300 is usual for what is seen from near, 600 for line art, and 72 will do for a banner.";
    ui.add(field.update_while_editing(false)).on_hover_text(hint).changed()
}

/// The rows about paper of a size's table.
fn paper_rows(ui: &mut egui::Ui, m: &mut Measure) {
    ui.label("Resolution");
    let mut ppi = m.ppi;
    if ppi_field(ui, &mut ppi) {
        m.set_ppi(ppi);
    }
    ui.end_row();
    if m.unit == Unit::Pixels {
        let (w, h) = m.whole(MAX_SIDE);
        ui.label("On paper");
        ui.weak(paper::told(w, h, m.ppi));
        ui.end_row();
    }
}

/// OK / Cancel row. Returns `Some(true)` for OK, `Some(false)` for Cancel.
pub(super) fn confirm_row(ui: &mut egui::Ui, ok: &str) -> Option<bool> {
    let mut out = None;
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.button(ok).clicked() {
            out = Some(true);
        }
        if ui.button("Cancel").clicked() {
            out = Some(false);
        }
    });
    // Enter confirms unless a text box is using it; Escape always cancels.
    // The keys are swallowed so they cannot also answer a dialog this one opens.
    let typing = ui.ctx().text_edit_focused();
    let none = egui::Modifiers::NONE;
    let (enter, escape) = ui.input_mut(|i| (!typing && i.consume_key(none, Key::Enter), i.consume_key(none, Key::Escape)));
    if escape {
        out = Some(false);
    } else if enter {
        out = Some(true);
    }
    out
}

impl App {
    pub(super) fn show_dialogs(&mut self, ctx: &egui::Context) {
        self.new_image_dialog(ctx);
        self.canvas_size_dialog(ctx);
        self.scale_image_dialog(ctx);
        self.color_space_dialog(ctx);
        self.screen_dialog(ctx);
        self.proof_dialog(ctx);
        self.print_dialog(ctx);
        self.copy_dialog(ctx);
        self.keep_dialog(ctx);
        self.panels_dialog(ctx);
        self.reshape_dialog(ctx);
        self.mend_dialog(ctx);
        self.colours_dialog(ctx);
        self.effect_dialog(ctx);
        self.names_dialog(ctx);
        self.reduce_dialog(ctx);
        self.recover_dialog(ctx);
        self.timeline_dialogs(ctx);
        self.tile_size_dialog(ctx);
        self.path_dialog(ctx);
        self.unsaved_dialog(ctx);
        self.notes_dialog(ctx);
        self.error_dialog(ctx);
        self.tablet_window(ctx);
        self.shortcuts_window(ctx);
        self.interface_window(ctx);
        self.gradients_window(ctx);
        self.effects_window(ctx);
        self.timelapse_window(ctx);
        self.steps_window(ctx);
        self.colouring_window(ctx);
        self.pad_window(ctx);
        self.harmony_window(ctx);
        self.histogram_window(ctx);
        self.filters_window(ctx);
        self.about_window(ctx);
        self.find_window(ctx);
        self.paint_pen_cursor(ctx);
    }

    fn new_image_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialogs.new_image.take() else { return };
        let pixel = self.pixel_mode();
        let mut result = None;
        egui::Modal::new(egui::Id::unique("specks-new-image")).show(ctx, |ui| {
            ui.set_width(320.0);
            ui.heading("New Image");
            ui.add_space(6.0);
            egui::Grid::new("size-fields").num_columns(3).show(ui, |ui| {
                side_fields(ui, &mut d.size, !pixel);
                if !pixel {
                    paper_rows(ui, &mut d.size);
                }
            });
            ui.horizontal_wrapped(|ui| {
                let sizes = if pixel {
                    vec![
                        ("16²", 16, 16),
                        ("32²", 32, 32),
                        ("64²", 64, 64),
                        ("128²", 128, 128),
                        ("256²", 256, 256),
                        ("160×144", 160, 144),
                        ("320×180", 320, 180),
                    ]
                } else {
                    vec![
                        ("1280×720", 1280, 720),
                        ("1920×1080", 1920, 1080),
                        ("3840×2160", 3840, 2160),
                        ("1024²", 1024, 1024),
                        ("2048²", 2048, 2048),
                        ("4096²", 4096, 4096),
                    ]
                };
                for (label, w, h) in sizes {
                    if ui.small_button(label).clicked() {
                        d.size = Measure::new(w, h, Unit::Pixels, d.size.ppi);
                    }
                }
                if ui.small_button("Swap").on_hover_text("Swap width and height").clicked() {
                    d.size.size.swap(0, 1);
                }
                if !pixel {
                    egui::ComboBox::from_id_salt("specks-new-sheet").selected_text("Paper").show_ui(ui, |ui| {
                        for (name, w, h) in paper::SHEETS {
                            if ui.selectable_label(false, name).on_hover_text(format!("{w} × {h} mm")).clicked() {
                                d.size.set_sheet(w, h);
                            }
                        }
                    });
                }
            });
            ui.add_space(6.0);
            ui.label("Background");
            ui.horizontal_wrapped(|ui| {
                ui.radio_value(&mut d.background, Background::White, "White");
                ui.radio_value(&mut d.background, Background::Transparent, "Transparent");
                ui.radio_value(&mut d.background, Background::ToolColor, "Background colour");
                ui.radio_value(&mut d.background, Background::Black, "Black");
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Colour space");
                egui::ComboBox::from_id_salt("specks-new-space").selected_text(d.space.name()).show_ui(ui, |ui| {
                    for standard in Standard::ALL {
                        ui.selectable_value(&mut d.space, standard, standard.name()).on_hover_text(standard.description());
                    }
                });
            });
            if d.space != Standard::Srgb {
                ui.label(RichText::new(d.space.description()).weak().small());
            }
            // Outside sRGB there is no choice: 8 bits are too coarse there.
            let mut deep = d.deep || d.space != Standard::Srgb;
            if ui
                .add_enabled(d.space == Standard::Srgb, egui::Checkbox::new(&mut deep, "16 bits per channel in files"))
                .on_hover_text(DEEP_HINT)
                .changed()
            {
                d.deep = deep;
            }
            result = confirm_row(ui, "Create");
        });
        match result {
            Some(true) => {
                let background = match d.background {
                    Background::White => Some(Rgba::WHITE),
                    Background::Transparent => None,
                    Background::ToolColor => Some(self.tools.bg),
                    Background::Black => Some(Rgba::BLACK),
                };
                // The next new image starts out the same way.
                self.ui.deep_new = d.deep;
                if !pixel {
                    (self.ui.unit, self.ui.ppi_new) = (d.size.unit, d.size.ppi);
                }
                let (w, h) = d.size.whole(MAX_SIDE);
                self.new_document_in(w, h, background, ColorSpace::standard(d.space));
            }
            Some(false) => {}
            None => self.dialogs.new_image = Some(d),
        }
    }

    fn canvas_size_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialogs.canvas_size.take() else { return };
        let pixel = self.pixel_mode();
        let mut result = None;
        egui::Modal::new(egui::Id::unique("specks-canvas-size")).show(ctx, |ui| {
            ui.set_width(280.0);
            ui.heading("Canvas Size");
            ui.label(RichText::new(format!("Currently {} × {} px. The image is not scaled.", d.old.0, d.old.1)).weak());
            ui.add_space(6.0);
            egui::Grid::new("canvas-fields").num_columns(3).show(ui, |ui| side_fields(ui, &mut d.size, !pixel));
            if d.size.unit != Unit::Pixels {
                ui.weak(format!("At {:.0} pixels to an inch", d.size.ppi));
            }
            ui.add_space(6.0);
            ui.label("Keep the image at");
            egui::Grid::new("anchor").spacing(vec2(2.0, 2.0)).show(ui, |ui| {
                for y in 0..3 {
                    for x in 0..3 {
                        let selected = d.anchor == (x, y);
                        let button = egui::Button::new(if selected { "●" } else { " " }).selected(selected).min_size(vec2(24.0, 24.0));
                        if ui.add(button).clicked() {
                            d.anchor = (x, y);
                        }
                    }
                    ui.end_row();
                }
            });
            result = confirm_row(ui, "Resize");
        });
        match result {
            Some(true) => {
                let (w, h) = d.size.whole(MAX_SIDE);
                if !pixel {
                    self.ui.unit = d.size.unit;
                }
                // Split the change in size according to the anchor.
                let dx = (w - d.old.0) * d.anchor.0 / 2;
                let dy = (h - d.old.1) * d.anchor.1 / 2;
                if let Some(di) = self.doc_index(d.doc)
                    && (w, h) != d.old
                {
                    self.docs[di].doc.resize_canvas(w, h, dx, dy);
                    let id = d.doc;
                    self.record(id, Step::Margins([dx, dy, w - d.old.0 - dx, h - d.old.1 - dy]));
                    self.tools.clone_source = self.tools.clone_source.filter(|(doc, _)| *doc != id);
                    self.last_stroke_end = self.last_stroke_end.filter(|(doc, _)| *doc != id);
                    for v in self.views.iter_mut().filter(|v| v.doc == id) {
                        v.auto_fit = true;
                    }
                }
            }
            Some(false) => {}
            None => self.dialogs.canvas_size = Some(d),
        }
    }

    fn scale_image_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialogs.scale_image.take() else { return };
        let pixel = self.pixel_mode();
        let mut result = None;
        let mut filter = d.filter;
        egui::Modal::new(egui::Id::unique("specks-scale-image")).show(ctx, |ui| {
            ui.set_width(300.0);
            ui.heading("Scale Image");
            ui.label(
                RichText::new(format!("Currently {} × {} px. Everything in the image is stretched or shrunk to fit.", d.old.0, d.old.1))
                    .weak(),
            );
            ui.add_space(6.0);
            let old = [f64::from(d.old.0), f64::from(d.old.1)];
            egui::Grid::new("scale-fields").num_columns(3).show(ui, |ui| {
                let changed = side_fields(ui, &mut d.size, !pixel);
                if let Some(side) = changed.iter().position(|c| *c) {
                    if d.kept {
                        // The same pixels over so much paper.
                        let ppi = f64::from(d.size.ppi) * old[side] / d.size.size[side];
                        d.size.ppi = (ppi as f32).clamp(*paper::RANGE.start(), *paper::RANGE.end());
                    } else if d.linked {
                        d.set_factor(d.size.size[side] / old[side]);
                    }
                }
                if !pixel {
                    paper_rows(ui, &mut d.size);
                }
                ui.label("Scale");
                let mut percent = d.size.size[0] / old[0] * 100.0;
                let field = egui::DragValue::new(&mut percent).range(0.1..=10000.0).suffix(" %").speed(0.5).max_decimals(1);
                let hint = "Both sides, as a share of the present size";
                if ui.add_enabled(!d.kept, field).on_hover_text(hint).changed() {
                    d.set_factor(percent / 100.0);
                }
                ui.end_row();
            });
            let hint = "No pixel changes, only how large they are on paper";
            if !pixel
                && ui.checkbox(&mut d.kept, "Keep the pixels as they are").on_hover_text(hint).changed()
                && d.kept
                && d.size.unit == Unit::Pixels
            {
                d.size.unit = Unit::Millimetres;
            }
            if d.kept {
                d.size.size = old;
                // There is nothing to say about pixels that stay.
                if d.size.unit == Unit::Pixels {
                    d.kept = false;
                }
            }
            ui.add_enabled_ui(!d.kept, |ui| {
                if ui.checkbox(&mut d.linked, "Keep the proportions").changed() && d.linked {
                    d.set_factor(d.size.size[0] / old[0]);
                }
                ui.horizontal_wrapped(|ui| {
                    for (label, factor) in [("25%", 0.25), ("50%", 0.5), ("100%", 1.0), ("200%", 2.0), ("400%", 4.0)] {
                        if ui.small_button(label).clicked() {
                            d.set_factor(factor);
                        }
                    }
                });
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Method");
                egui::ComboBox::from_id_salt("specks-scale-method").selected_text(filter.name()).show_ui(ui, |ui| {
                    for f in Filter::ALL {
                        ui.selectable_value(&mut filter, f, f.name()).on_hover_text(f.description());
                    }
                });
            });
            ui.label(RichText::new(filter.description()).weak().small());
            result = confirm_row(ui, "Scale");
        });
        d.filter = filter;
        // Pixel mode has a method of its own to start with.
        if !self.pixel_mode() {
            self.tools.scale_filter = filter;
        }
        match result {
            Some(true) => {
                let (w, h) = d.size.whole(MAX_SIDE);
                let on_paper = d.size.unit != self.ui.unit || d.size.unit != Unit::Pixels;
                if !self.pixel_mode() {
                    self.ui.unit = d.size.unit;
                }
                let Some(di) = self.doc_index(d.doc) else { return };
                let doc = &mut self.docs[di].doc;
                let was = (doc.width(), doc.height());
                let scaled = doc.scale_image(w, h, filter);
                // It is not made known by looking at it.
                let ppi = (d.was != Some(d.size.ppi) && (d.was.is_some() || on_paper || d.size.ppi != paper::USUAL)).then_some(d.size.ppi);
                if let Some(ppi) = ppi {
                    if scaled {
                        // One step for both.
                        doc.state.ppi = Some(ppi);
                    } else {
                        doc.set_ppi(ppi);
                        self.notify(format!("On paper it is {} now", paper::told(w, h, ppi)));
                    }
                }
                if scaled {
                    let id = d.doc;
                    // In proportion, for images of other sizes; what was
                    // meant can be set there.
                    let part = Size::Percent(w as f32 * 100.0 / was.0 as f32);
                    let to = if part.of(was) == (w, h) { part } else { Size::Exactly(w, h) };
                    self.record(id, Step::Scale { to, by: filter });
                    self.tools.clone_source = self.tools.clone_source.filter(|(doc, _)| *doc != id);
                    self.last_stroke_end = self.last_stroke_end.filter(|(doc, _)| *doc != id);
                    for v in self.views.iter_mut().filter(|v| v.doc == id) {
                        v.auto_fit = true;
                    }
                    self.notify(format!("Scaled to {w} × {h} px"));
                }
                if let Some(ppi) = ppi {
                    self.record(d.doc, Step::Ppi(ppi));
                }
            }
            Some(false) => {}
            None => self.dialogs.scale_image = Some(d),
        }
    }

    fn effect_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialogs.effect.take() else { return };
        let Some(di) = self.doc_index(d.doc).filter(|&di| self.docs[di].doc.picture(d.target).is_some()) else { return };
        let names: Vec<String> = self.pictures().into_iter().map(|(_, name)| name).collect();
        let picked = Cell::new(None);
        let mut result = None;
        // Closing the program takes precedence: the layer goes back as it was.
        if self.pending_close.is_some() {
            result = Some(false);
        } else {
            // Off to the side and without the usual dimming: the image is
            // what there is to look at.
            let id = egui::Id::unique("specks-effect");
            let area = egui::Modal::default_area(id).anchor(egui::Align2::RIGHT_TOP, vec2(-8.0, 62.0));
            let waits = self.dialogs.path.is_some();
            egui::Modal::new(id).area(area).backdrop_color(Color32::TRANSPARENT).show(ctx, |ui| {
                ui.set_width(276.0);
                ui.add_enabled_ui(!waits, |ui| {
                    ui.heading(d.effect.name());
                    ui.add_space(4.0);
                    ui.spacing_mut().slider_width = 150.0;
                    let aids = Aids { histograms: d.histograms.as_ref(), gradients: &self.ui.gradients, pictures: Some((&names, &picked)) };
                    effect_controls(ui, &mut d.effect, aids);
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut d.preview, "Preview");
                        if ui.button("Reset").clicked() {
                            let was = d.effect.clone();
                            d.effect = d.effect.kind().start();
                            if let (Effect::Likeness(like), Effect::Likeness(was)) = (&mut d.effect, was) {
                                like.from = was.from;
                            }
                        }
                    });
                    if let Some(stay) = &mut d.stay {
                        let hint = "The paint stays as it is, and is shown through the filter, which can be set differently or taken off at any time: Layer ▸ Filters on the Layer. It works on all of the layer, whatever is selected.";
                        ui.checkbox(stay, "Keep it changeable").on_hover_text(hint);
                    }
                    // The keys are for the dialog in front, if there is one.
                    if !waits {
                        result = confirm_row(ui, "Apply");
                    }
                });
            });
        }
        if let Some(i) = picked.get() {
            self.dialogs.effect = Some(d);
            self.take_colours(ctx, i);
            return;
        }
        if let Effect::Clouds { colours, .. } = &mut d.effect {
            // Always the two in hand, also when it starts anew.
            *colours = [self.tools.fg, self.tools.bg].map(|c| [c.r, c.g, c.b, c.a]);
        }
        let doc = &mut self.docs[di].doc;
        let target = d.target;
        let show = |doc: &mut Document, pixels: TileLayer| {
            let Some(picture) = doc.picture_mut(target) else { return };
            let rect = pixels.diff_rect(picture);
            *picture = pixels;
            doc.damage(rect);
        };
        match result {
            Some(true) if d.stay == Some(true) => {
                show(doc, d.original);
                if doc.add_live(LiveFilter::new(d.effect.clone())) {
                    self.dialogs.filters.at = doc.active_layer().live.as_ref().map_or(0, |l| l.list.len() - 1);
                    self.notify("The filter stays on the layer: Layer ▸ Filters on the Layer changes it");
                } else {
                    self.notify("There are as many filters on the layer as there can be");
                }
                self.effects.insert(d.effect.kind(), d.effect.clone());
            }
            Some(true) => {
                // What is on show will do if it is what was asked for.
                let pixels = match (&d.shown, doc.picture(target)) {
                    (Some(shown), Some(picture)) if *shown == d.effect => picture.clone(),
                    _ => d.effect.apply_for(&d.source, &doc.state.space, doc.selection().map(|s| &**s), d.lock),
                };
                // Undo goes back to the picture as it was before any of this.
                show(doc, d.original);
                if doc.replace_pixels_of(target, d.effect.name(), pixels) {
                    self.record(d.doc, Step::Effect(d.effect.clone()));
                } else {
                    self.notify("That changed nothing");
                }
                self.effects.insert(d.effect.kind(), d.effect.clone());
                self.last_effect = Some(d.effect);
            }
            Some(false) => show(doc, d.original),
            None => {
                let want = d.preview.then(|| d.effect.clone());
                if want != d.shown {
                    // A slow effect waits for the slider to be let go.
                    if d.cost < 0.08 || !ctx.input(|i| i.pointer.any_down()) {
                        match &want {
                            Some(effect) => {
                                let started = std::time::Instant::now();
                                let pixels = effect.apply_for(&d.source, &doc.state.space, doc.selection().map(|s| &**s), d.lock);
                                show(doc, pixels);
                                d.cost = started.elapsed().as_secs_f64();
                            }
                            None => show(doc, d.original.clone()),
                        }
                        d.shown = want;
                    }
                    ctx.request_repaint();
                }
                self.dialogs.effect = Some(d);
            }
        }
    }

    fn reshape_dialog(&mut self, ctx: &egui::Context) {
        let Some(d) = self.dialogs.reshape.take() else { return };
        let a = &mut self.dialogs.reshape_amounts;
        let mut result = None;
        egui::Modal::new(egui::Id::unique("specks-reshape")).show(ctx, |ui| {
            ui.set_width(280.0);
            let (heading, about, ok) = match d.kind {
                ReshapeKind::Grow => ("Grow Selection", "Take in everything this close to the selection.", "Grow"),
                ReshapeKind::Shrink => ("Shrink Selection", "Give up everything this close to the selection's edge.", "Shrink"),
                ReshapeKind::Feather => ("Feather Selection", "Soften the edge over about this distance either side of it.", "Feather"),
                ReshapeKind::Border => ("Border Selection", "Keep only a band of this width along the selection's edge.", "Border"),
            };
            ui.heading(heading);
            ui.label(RichText::new(about).weak());
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(if d.kind == ReshapeKind::Border { "Width" } else { "By" });
                match d.kind {
                    ReshapeKind::Grow => ui.add(egui::DragValue::new(&mut a.grow).range(1..=250).suffix(" px").speed(0.2)),
                    ReshapeKind::Shrink => ui.add(egui::DragValue::new(&mut a.shrink).range(1..=250).suffix(" px").speed(0.2)),
                    ReshapeKind::Feather => {
                        ui.add(egui::DragValue::new(&mut a.feather).range(0.5..=250.0).suffix(" px").speed(0.2).max_decimals(1))
                    }
                    ReshapeKind::Border => ui.add(egui::DragValue::new(&mut a.border).range(1..=250).suffix(" px").speed(0.2)),
                };
            });
            if d.kind == ReshapeKind::Shrink {
                ui.checkbox(&mut a.from_edges, "Away from the image's edges too")
                    .on_hover_text("Otherwise a selection that runs along an edge of the image stays there");
            }
            result = confirm_row(ui, ok);
        });
        match result {
            Some(true) => {
                let change = match d.kind {
                    ReshapeKind::Grow => Reshape::Grow(a.grow),
                    ReshapeKind::Shrink => Reshape::Shrink { by: a.shrink, from_edges: a.from_edges },
                    ReshapeKind::Feather => Reshape::Feather(a.feather),
                    ReshapeKind::Border => Reshape::Border(a.border),
                };
                if let Some(di) = self.doc_index(d.doc) {
                    let doc = &mut self.docs[di].doc;
                    let done = doc.reshape_selection(change);
                    if done && doc.selection().is_none() {
                        self.notify("Nothing is left selected");
                    }
                    if done {
                        self.record(d.doc, Step::Reshape(change));
                    }
                }
            }
            Some(false) => {}
            None => self.dialogs.reshape = Some(d),
        }
    }

    fn reduce_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut r) = self.dialogs.reduce.take() else { return };
        let Some(di) = self.doc_index(r.doc) else { return };
        let palette = self.current_palette().into_owned();
        let in_file = self.docs[di].doc.file_palette.clone().filter(|p| !p.is_empty());
        let mut result = None;
        egui::Modal::new(egui::Id::unique("specks-reduce")).show(ctx, |ui| {
            ui.set_width(300.0);
            ui.heading(if r.keep { "Keep to a Palette" } else { "Reduce Colours" });
            ui.label(RichText::new("Every pixel gets one of a few colours, and is there wholly or not at all.").weak());
            if r.keep {
                let more = "The image then has a palette of its own: whatever you paint gets the nearest of its colours, and changing a colour there changes it everywhere.";
                ui.label(RichText::new(more).weak());
            }
            ui.add_space(6.0);
            let name = format!("The palette “{}”, {} colours", palette.name, palette.colors.len());
            if let Some(colours) = &in_file {
                ui.radio_value(&mut r.colours, TheseColours::File, format!("The palette of its file, {} colours", colours.len()));
            }
            ui.add_enabled_ui(!palette.colors.is_empty(), |ui| ui.radio_value(&mut r.colours, TheseColours::Palette, name));
            ui.horizontal(|ui| {
                ui.radio_value(&mut r.colours, TheseColours::Best, "The image's best");
                if ui.add(egui::DragValue::new(&mut r.count).range(2..=256).suffix(" colours")).changed() {
                    r.colours = TheseColours::Best;
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Dithering");
                for how in Reduce::ALL {
                    ui.selectable_value(&mut r.how, how, how.name());
                }
            });
            if r.keep {
                r.everywhere = true;
            } else {
                ui.add_space(6.0);
                ui.radio_value(&mut r.everywhere, true, "All layers, frames and tiles");
                ui.radio_value(&mut r.everywhere, false, "The active layer in this frame");
            }
            result = confirm_row(ui, if r.keep { "Keep to It" } else { "Reduce" });
        });
        match result {
            Some(true) => {
                let d = &mut self.docs[di].doc;
                if !r.everywhere && !d.paintable() {
                    self.notify("The active layer has no paint. Pick another, or reduce them all.");
                    return;
                }
                let (name, colours) = match (r.colours, in_file) {
                    (TheseColours::File, Some(colours)) => ("File".to_owned(), colours),
                    (TheseColours::Palette, _) if !palette.colors.is_empty() => (palette.name, palette.colors),
                    _ => {
                        let frames = if r.everywhere { d.state.flat_frames() } else { vec![std::sync::Arc::new(d.target().clone())] };
                        let frames: Vec<_> = match d.state.space.to_srgb() {
                            Some(convert) => frames.iter().map(|f| std::sync::Arc::new(convert.layer(f))).collect(),
                            None => frames,
                        };
                        ("Main".to_owned(), pixel::best_colours(&pixel::colours_in(frames.iter().map(|f| &**f)), r.count))
                    }
                };
                if r.keep {
                    let most = crate::indexed::MOST;
                    let many = colours.len();
                    if !d.index_colours(&name, &colours, r.how) {
                        self.notify("There are no colours to keep to");
                    } else if many > most {
                        self.notify(format!("Only the first {most} of its {many} colours were taken: an image keeps to no more"));
                    }
                    return;
                }
                if colours.is_empty() || !d.reduce_colours(&colours, r.how, r.everywhere) {
                    self.notify("That changed nothing");
                }
            }
            Some(false) => {}
            None => self.dialogs.reduce = Some(r),
        }
    }

    fn color_space_dialog(&mut self, ctx: &egui::Context) {
        // The file dialog for a profile takes over while it is up.
        if self.native_dialog_open {
            return;
        }
        let Some(mut d) = self.dialogs.color_space.take() else { return };
        let Some(di) = self.doc_index(d.doc) else { return };
        let current = self.docs[di].doc.state.space.clone();
        let native = !self.simple_dialogs;
        let mut result = None;
        let mut browse = false;
        egui::Modal::new(egui::Id::unique("specks-color-space")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading("Colour Space");
            ui.label(format!("This image is in {}.", current.name()));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.radio_value(&mut d.use_loaded, false, "Change to");
                egui::ComboBox::from_id_salt("specks-space").selected_text(d.standard.name()).show_ui(ui, |ui| {
                    for standard in Standard::ALL {
                        if ui.selectable_value(&mut d.standard, standard, standard.name()).on_hover_text(standard.description()).clicked() {
                            d.use_loaded = false;
                        }
                    }
                });
            });
            ui.horizontal(|ui| {
                let name = d.loaded.as_ref().map_or("A profile from a file", |s| s.name()).to_owned();
                ui.add_enabled(d.loaded.is_some(), egui::RadioButton::new(d.use_loaded, name)).clicked().then(|| d.use_loaded = true);
            });
            ui.horizontal(|ui| {
                let edit = egui::TextEdit::singleline(&mut d.file).desired_width(230.0).hint_text("/path/to/profile.icc");
                let entered = ui.add(edit).lost_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
                if (ui.button("Read").clicked() || entered) && !d.file.trim().is_empty() {
                    let path = PathBuf::from(d.file.trim());
                    d.load(&path);
                }
                if native && ui.button("Browse…").clicked() {
                    browse = true;
                }
            });
            if !d.message.is_empty() {
                ui.label(RichText::new(&d.message).weak().small());
            }
            let target = d.target();
            if let Some(standard) = target.as_standard().filter(|_| !d.use_loaded) {
                ui.label(RichText::new(standard.description()).weak().small());
            }
            ui.add_space(8.0);
            ui.radio_value(&mut d.convert, true, "Convert: keep how the image looks")
                .on_hover_text("The numbers in every layer are changed so that the colours stay the same, as far as the new space can hold them.");
            ui.radio_value(&mut d.convert, false, "Assign: keep the numbers")
                .on_hover_text("Nothing in the layers is changed; the same numbers are read as colours of the new space, so the image looks different. For an image that was given the wrong profile.");
            if target == current {
                ui.add_space(4.0);
                ui.label(RichText::new("The image is in that space already.").weak());
            } else if d.convert && target.is_srgb() {
                ui.add_space(4.0);
                ui.label(RichText::new("Colours that sRGB cannot hold become the nearest it can.").weak().small());
            }
            result = confirm_row(ui, if d.convert { "Convert" } else { "Assign" });
        });
        if browse {
            self.ask_profile(ctx);
        }
        match result {
            Some(true) => {
                let target = d.target();
                let doc = &mut self.docs[di].doc;
                let changed = if d.convert { doc.convert_space(target.clone()) } else { doc.assign_space(target.clone()) };
                if changed {
                    if let (true, Some(space)) = (d.convert, target.known()) {
                        self.record(d.doc, Step::Convert(space));
                    }
                    self.notify(format!("{} {}", if d.convert { "Converted to" } else { "Now read as" }, target.name()));
                }
            }
            Some(false) => {}
            None => self.dialogs.color_space = Some(d),
        }
    }

    fn screen_dialog(&mut self, ctx: &egui::Context) {
        // The file dialog for a profile takes over while it is up.
        if self.native_dialog_open {
            return;
        }
        let Some(mut d) = self.dialogs.screen.take() else { return };
        let native = !self.simple_dialogs;
        let mut result = None;
        let mut browse = false;
        egui::Modal::new(egui::Id::unique("specks-screen")).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.heading("Screen Colours");
            ui.label("The colours this screen shows. Images, the colour pickers and the swatches are converted to them.");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.radio(d.by_system, "What the system says").clicked().then(|| d.by_system = true);
                let said = match &d.system {
                    Some(space) => space.name(),
                    None => "nothing, so it is taken to be sRGB",
                };
                ui.label(RichText::new(said).weak().small());
            });
            for (standard, hint) in ScreenDialog::SCREENS {
                ui.horizontal(|ui| {
                    if ui.radio(!d.by_system && !d.use_loaded && d.standard == standard, standard.name()).clicked() {
                        d.standard = standard;
                        (d.use_loaded, d.by_system) = (false, false);
                    }
                    ui.label(RichText::new(hint).weak().small());
                });
            }
            ui.horizontal(|ui| {
                let name = d.loaded.as_ref().map_or("The screen's own profile, from a file", |s| s.name()).to_owned();
                let button = egui::RadioButton::new(d.use_loaded && !d.by_system, name);
                if ui.add_enabled(d.loaded.is_some(), button).clicked() {
                    (d.use_loaded, d.by_system) = (true, false);
                }
            });
            ui.horizontal(|ui| {
                let edit = egui::TextEdit::singleline(&mut d.file).desired_width(250.0).hint_text("/path/to/screen.icc");
                let entered = ui.add(edit).lost_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
                if (ui.button("Read").clicked() || entered) && !d.file.trim().is_empty() {
                    let path = PathBuf::from(d.file.trim());
                    d.load(&path);
                }
                if native && ui.button("Browse…").clicked() {
                    browse = true;
                }
            });
            if !d.message.is_empty() {
                ui.label(RichText::new(&d.message).weak().small());
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "Mostly this is best left to the system. Say it yourself if the screen shows more than sRGB and the system does not \
                     know: if the pure colours of an sRGB picture look stronger here than in a colour-managed program, that is the case. \
                     If they look duller, something is converting for the screen already, and sRGB is the choice.",
                )
                .weak()
                .small(),
            );
            result = confirm_row(ui, "OK");
        });
        if browse {
            self.ask_profile(ctx);
        }
        // The screen follows the choice while the window is up, to judge by.
        match result {
            Some(false) => self.set_screen(d.before.clone()),
            done => {
                if d.choice() != self.screen_choice {
                    self.set_screen(d.choice());
                }
                if done.is_none() {
                    self.dialogs.screen = Some(d);
                } else {
                    self.notify(format!("The screen is taken to show {}", self.screen.name()));
                }
            }
        }
    }

    /// Choose what new images are called.
    fn names_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialogs.names.take() else { return };
        let mut result = None;
        egui::Modal::new(egui::Id::unique("specks-names")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("Names of New Images");
            ui.label("What an image is called, and its file, until you give it a name of its own.");
            ui.add_space(6.0);
            let edit = ui.add(egui::TextEdit::singleline(&mut d.pattern).desired_width(f32::INFINITY).hint_text("Untitled"));
            if std::mem::take(&mut d.focus) {
                edit.request_focus();
            }
            let enter = edit.lost_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Now that makes").weak());
                ui.label(RichText::new(filename::make(&d.pattern, filename::Moment::now(), |_| false)).strong());
            });
            ui.add_space(6.0);
            ui.label("Click to add:");
            ui.horizontal_wrapped(|ui| {
                for (part, what) in filename::PARTS {
                    if ui.button(RichText::new(part).monospace()).on_hover_text(what).clicked() {
                        d.pattern.push_str(part);
                    }
                }
                let number = "a number, which goes up until the name is free; “###” is a number of at least three digits";
                if ui.button(RichText::new("#").monospace()).on_hover_text(number).clicked() {
                    d.pattern.push('#');
                }
            });
            ui.label(
                RichText::new("Anything else is kept as it is. Without a #, a name that is taken gets “-2”, “-3”… at its end.")
                    .weak()
                    .small(),
            );
            ui.add_space(4.0);
            if ui.add_enabled(d.pattern != filename::DEFAULT, egui::Button::new("Reset")).on_hover_text(filename::DEFAULT).clicked() {
                d.pattern = filename::DEFAULT.to_owned();
            }
            result = confirm_row(ui, "OK");
            if enter {
                result = Some(true);
            }
        });
        match result {
            Some(true) => self.set_name_pattern(d.pattern),
            Some(false) => {}
            None => self.dialogs.names = Some(d),
        }
    }

    fn path_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialogs.path.take() else { return };
        let mut result = None;
        egui::Modal::new(egui::Id::unique("specks-path")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading(d.purpose.title());
            ui.label(RichText::new("File path").weak());
            let mut edit = egui::TextEdit::singleline(&mut d.text).desired_width(f32::INFINITY).hint_text("/path/to/picture.png").show(ui);
            let resp = edit.response.clone();
            if d.focus {
                // Start with the suggestion selected, so typing replaces it;
                // when opening, carry on from the end of the folder instead.
                let end = egui::text::CCursor::new(d.text.chars().count());
                let start = if d.purpose.saves() { egui::text::CCursor::new(0) } else { end };
                edit.state.cursor.set_char_range(Some(egui::text::CCursorRange::two(start, end)));
                edit.state.store(ui.ctx(), resp.id);
                resp.request_focus();
                d.focus = false;
            }
            let hint = match d.purpose {
                PathPurpose::Open => "",
                PathPurpose::Save(_) => "The extension picks the format. “.ora” keeps layers, frames and tiles; “.psd”, “.kra” and “.xcf” keep layers; “.gif” keeps frames; others save a flattened image.",
                PathPurpose::ImportPalette => "A palette of GIMP, Krita (.kpl), Adobe (.ase, .aco, .act), Procreate (.swatches) or others, a list of hex colours, or a picture of few colours.",
                PathPurpose::ExportPalette => {
                    "The ending says for which program: .gpl (most paint programs), .ase (Adobe's), .aco, .act, .swatches (Procreate), .pal, .hex or .txt (Paint.NET)."
                }
                PathPurpose::ImportGradients => "From GIMP or Krita (.ggr, .svg), or Photoshop (.grd).",
                PathPurpose::ExportGradients => "For GIMP and Krita as .ggr, for Inkscape as .svg, or all the gradients for Photoshop as .grd.",
                PathPurpose::Export(_, ExportKind::Tiled) => "A .tmj map, with a picture of its tiles beside it.",
                PathPurpose::Export(..) => "",
                PathPurpose::ImportTiles(_) => "A picture with tiles of one size side by side.",
                PathPurpose::ImportSound(_) => "A .wav, .ogg, .mp3, .flac, .m4a or .aiff file.",
                PathPurpose::ImportFrames(_) => "An image, or an animated GIF for all of its frames.",
                PathPurpose::StepFiles => "An image, or a folder for all the images in it.",
                PathPurpose::StepFolder | PathPurpose::ExportSteps(_) => "",
                PathPurpose::ImportSteps => "A file of steps saved from here (.specksteps).",
                PathPurpose::Reference => "A picture to keep in view while painting.",
                PathPurpose::BrushTip => "Dark shapes on light paper, a picture with clear parts, or a GIMP brush (.gbr, .gih).",
                PathPurpose::Likeness => "How its colours lie is looked at; the picture itself is not kept.",
                PathPurpose::Pattern => "It repeats, side by side. A GIMP pattern (.pat) will do too.",
                PathPurpose::BrushPaper => "Light is high and dark is low. A GIMP pattern (.pat) will do too.",
                PathPurpose::ImportBrushes => "Krita (.bundle, .kpp), Photoshop (.abr), Procreate (.brush, .brushset), GIMP (.gbr, .gih), or a set saved from here.",
                PathPurpose::ExportBrushes(_) => "",
            };
            if !hint.is_empty() {
                ui.label(RichText::new(hint).weak().small());
            }
            // Swallow the Enter that confirms, or it would also dismiss
            // whatever this leads to (an error message, say).
            let enter = resp.lost_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
            result = confirm_row(ui, if d.purpose.saves() { "Save" } else { "Open" });
            if enter {
                result = Some(true);
            }
        });
        match result {
            Some(true) if !d.text.trim().is_empty() => {
                let path = PathBuf::from(d.text.trim());
                let message = match d.purpose {
                    PathPurpose::Save(doc) => super::FileResult::SaveAs(doc, path),
                    PathPurpose::Open => super::FileResult::Open(vec![path]),
                    PathPurpose::ImportPalette => super::FileResult::ImportPalette(path),
                    PathPurpose::StepFiles => super::FileResult::StepFiles(vec![path]),
                    PathPurpose::StepFolder => super::FileResult::StepFolder(path),
                    PathPurpose::ImportSteps => super::FileResult::Steps(vec![path]),
                    PathPurpose::ExportSteps(i) => super::FileResult::ExportSteps(i, path),
                    PathPurpose::ExportPalette => super::FileResult::ExportPalette(path),
                    PathPurpose::ImportGradients => super::FileResult::ImportGradients(vec![path]),
                    PathPurpose::ExportGradients => super::FileResult::ExportGradients(path),
                    PathPurpose::Export(doc, what) => super::FileResult::Export(doc, what, path),
                    PathPurpose::ImportTiles(doc) => super::FileResult::Tiles(doc, path),
                    PathPurpose::ImportFrames(doc) => super::FileResult::Frames(doc, vec![path]),
                    PathPurpose::ImportSound(doc) => super::FileResult::Sounds(doc, vec![path]),
                    PathPurpose::Reference => super::FileResult::References(vec![path]),
                    PathPurpose::BrushTip => super::FileResult::BrushTip(path),
                    PathPurpose::Pattern => super::FileResult::Pattern(path),
                    PathPurpose::Likeness => super::FileResult::Likeness(path),
                    PathPurpose::BrushPaper => super::FileResult::BrushPaper(path),
                    PathPurpose::ImportBrushes => super::FileResult::Brushes(vec![path]),
                    PathPurpose::ExportBrushes(set) => super::FileResult::ExportBrushes(set, path),
                };
                self.file_result(message);
            }
            Some(_) => {}
            None => self.dialogs.path = Some(d),
        }
    }

    /// Ask what to do with unsaved work before a document closes.
    fn unsaved_dialog(&mut self, ctx: &egui::Context) {
        // One question at a time: wait while a file dialog is up.
        if self.dialogs.path.is_some() || self.native_dialog_open {
            return;
        }
        let Some(doc) = self.pending_close.as_ref().and_then(|p| p.queue.first().copied()) else { return };
        let Some(di) = self.doc_index(doc) else {
            self.finish_pending_close(doc);
            return;
        };
        let name = self.docs[di].doc.name.clone();
        let saving = self.writer.saving(doc).is_some();
        if self.dialogs.error.is_some() {
            return;
        }
        let remaining = self.pending_close.as_ref().map_or(0, |p| p.queue.len());
        #[derive(PartialEq)]
        enum Choice {
            Save,
            Discard,
            Cancel,
        }
        let mut choice = None;
        egui::Modal::new(egui::Id::unique("specks-unsaved")).show(ctx, |ui| {
            ui.set_width(340.0);
            if saving {
                ui.heading("Saving…");
                ui.label(format!("“{name}” closes when it is written."));
                ui.add_space(8.0);
                if ui.button("Keep It Open").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    choice = Some(Choice::Cancel);
                }
                return;
            }
            ui.heading("Unsaved Changes");
            ui.label(format!("“{name}” has changes that have not been saved."));
            if remaining > 1 {
                let more = match remaining - 1 {
                    1 => "One more image also has unsaved changes.".to_owned(),
                    n => format!("{n} more images also have unsaved changes."),
                };
                ui.label(RichText::new(more).weak());
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    choice = Some(Choice::Save);
                }
                if ui.button("Discard Changes").clicked() {
                    choice = Some(Choice::Discard);
                }
                if ui.button("Cancel").clicked() {
                    choice = Some(Choice::Cancel);
                }
            });
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                choice = Some(Choice::Cancel);
            }
        });
        match choice {
            // The close goes on when the file is written.
            Some(Choice::Save) => self.save_doc(ctx, doc, false),
            Some(Choice::Discard) => self.finish_pending_close(doc),
            Some(Choice::Cancel) => self.pending_close = None,
            None => {}
        }
    }

    fn notes_dialog(&mut self, ctx: &egui::Context) {
        if self.dialogs.error.is_some() {
            return;
        }
        let Some(notes) = &self.dialogs.notes else { return };
        let mut done = false;
        let modal = egui::Modal::new(egui::Id::unique("specks-notes")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading(&notes.title);
            ui.add_space(4.0);
            egui::ScrollArea::vertical().max_height(320.0).auto_shrink([false, true]).show(ui, |ui| {
                for line in &notes.lines {
                    ui.label(line);
                }
            });
            ui.add_space(8.0);
            done = ui.button("OK").clicked() || ui.input(|i| i.key_pressed(Key::Enter));
        });
        if done || modal.should_close() {
            self.dialogs.notes = None;
        }
    }

    fn error_dialog(&mut self, ctx: &egui::Context) {
        let Some(message) = self.dialogs.error.clone() else { return };
        let mut close = false;
        egui::Modal::new(egui::Id::unique("specks-error")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading("Something Went Wrong");
            ui.label(&message);
            ui.add_space(8.0);
            let none = egui::Modifiers::NONE;
            close = ui.button("OK").clicked() || ui.input_mut(|i| i.consume_key(none, Key::Enter) || i.consume_key(none, Key::Escape));
        });
        if close {
            self.dialogs.error = None;
        }
    }

    fn tablet_window(&mut self, ctx: &egui::Context) {
        let mut open = self.dialogs.tablet;
        if !open {
            return;
        }
        let at = self.mdi_rect.center() - vec2(170.0, 210.0);
        egui::Window::new("Tablet").order(ABOVE_IMAGES).open(&mut open).resizable(false).default_width(320.0).default_pos(at).show(
            ctx,
            |ui| {
                let tablet = &mut self.tablet;
                match tablet.backend_name() {
                    Some(name) => {
                        ui.label(format!("Pen input: {name}"));
                    }
                    None => {
                        ui.label(RichText::new("No pen back-end is running.").strong());
                        if !tablet.status.is_empty() {
                            ui.label(RichText::new(&tablet.status).weak());
                        }
                        ui.label("A pen still works as a mouse, without pressure.");
                    }
                }
                let devices = tablet.devices();
                if !devices.is_empty() {
                    ui.add_space(4.0);
                    ui.label(RichText::new("Devices").strong());
                    for d in devices {
                        ui.label(RichText::new(d).monospace().small());
                    }
                } else if tablet.backend_name().is_some() {
                    ui.label(RichText::new("No tablet detected yet. It will be picked up when plugged in.").weak());
                }

                ui.add_space(6.0);
                ui.label(RichText::new("Live").strong());
                let pen = &tablet.pen;
                let state = if !tablet.pen_in_use(self.now) {
                    "pen away".to_owned()
                } else {
                    format!(
                        "{}{}{}",
                        if pen.eraser { "eraser end" } else { "tip" },
                        if pen.down { ", touching" } else { ", hovering" },
                        if pen.tool.is_empty() { String::new() } else { format!(" ({})", pen.tool) }
                    )
                };
                ui.label(state);
                let curve = tablet.curve;
                let shaped = curve.apply(pen.raw_pressure);
                ui.add(egui::ProgressBar::new(pen.raw_pressure).text(format!("raw pressure {:.0}%", pen.raw_pressure * 100.0)));
                ui.add(egui::ProgressBar::new(shaped).text(format!("after curve {:.0}%", shaped * 100.0)));
                if pen.has_tilt {
                    ui.label(format!(
                        "tilt {:.0}° towards ({:+.2}, {:+.2})",
                        pen.tilt.length().min(1.0).asin().to_degrees(),
                        pen.tilt.x,
                        pen.tilt.y
                    ));
                }

                // Recent pressure, so a scribble shows the pen's range.
                let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::hover());
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 3.0, Color32::from_gray(20));
                let n = tablet.history.len();
                if n > 1 {
                    let points: Vec<egui::Pos2> = tablet
                        .history
                        .iter()
                        .enumerate()
                        .map(|(i, p)| {
                            pos2(rect.left() + rect.width() * i as f32 / (n - 1) as f32, rect.bottom() - 2.0 - (rect.height() - 4.0) * p)
                        })
                        .collect();
                    painter.add(egui::Shape::line(points, egui::Stroke::new(1.5, ui.visuals().selection.bg_fill)));
                }

                ui.add_space(6.0);
                ui.label(RichText::new("Pressure curve").strong());
                ui.horizontal(|ui| {
                    // The curve itself, with the pen's current reading on it.
                    let (rect, _) = ui.allocate_exact_size(vec2(96.0, 96.0), Sense::hover());
                    let painter = ui.painter_at(rect);
                    painter.rect_filled(rect, 3.0, Color32::from_gray(20));
                    let at = |x: f32, y: f32| pos2(rect.left() + x * rect.width(), rect.bottom() - y * rect.height());
                    let line: Vec<egui::Pos2> = (0..=48).map(|i| i as f32 / 48.0).map(|x| at(x, curve.apply(x))).collect();
                    painter.add(egui::Shape::line(line, egui::Stroke::new(1.5, Color32::from_gray(210))));
                    if pen.down {
                        painter.circle_filled(at(pen.raw_pressure, shaped), 3.5, ui.visuals().selection.bg_fill);
                    }
                    ui.vertical(|ui| {
                        ui.spacing_mut().slider_width = 100.0;
                        let c = &mut tablet.curve;
                        ui.add(Slider::new(&mut c.gamma, 0.25..=4.0).logarithmic(true).text("Firmness"))
                            .on_hover_text("Below 1: light touches count for more. Above 1: press harder for the same result.");
                        ui.add(Slider::new(&mut c.min, 0.0..=0.5).text("Ignore below")).on_hover_text("Raw pressure treated as none");
                        ui.add(Slider::new(&mut c.max, 0.5..=1.0).text("Full at")).on_hover_text("Raw pressure treated as full");
                        if ui.small_button("Reset").clicked() {
                            *c = Default::default();
                        }
                    });
                });

                if tablet.drives_pointer() {
                    ui.add_space(6.0);
                    ui.label(RichText::new("Pen buttons").strong());
                    for (i, label) in ["Lower button", "Upper button"].into_iter().enumerate() {
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt(("pen-button", i)).selected_text(tablet.buttons[i].name()).width(170.0).show_ui(
                                ui,
                                |ui| {
                                    for action in PenButtonAction::ALL {
                                        ui.selectable_value(&mut tablet.buttons[i], action, action.name());
                                    }
                                },
                            );
                            ui.label(label);
                        });
                    }
                }
                ui.add_space(4.0);
                ui.label(RichText::new(format!("{} pen events received", tablet.event_count)).weak().small());
            },
        );
        self.dialogs.tablet = open;
    }

    /// The shortcut editor: every bindable action with its keys, which can
    /// be changed, added to and removed, followed by the fixed mouse and
    /// pen gestures for reference.
    fn shortcuts_window(&mut self, ctx: &egui::Context) {
        let mut open = self.dialogs.shortcuts;
        if !open {
            self.dialogs.keys.capture = None;
            return;
        }
        // A click anywhere ends a wait for a key (the click that starts one
        // lands afterwards, on release).
        if ctx.input(|i| i.pointer.any_pressed()) {
            self.dialogs.keys.capture = None;
        }
        const FIXED: &[(&str, &[(&str, &str)])] = &[
            (
                "On the canvas",
                &[
                    ("Alt+click", "Pick a colour while painting"),
                    ("Right-click", "Pick a colour with any tool"),
                    ("Shift+click", "Straight line from the last stroke, shown while Shift is held"),
                    ("Ctrl+click", "Set the clone brush's source"),
                    ("Shift (shapes, gradients)", "Square, circle, or 15° steps"),
                    ("Shift, Alt at the start of a selection", "Add to it, take from it; both intersect"),
                    ("Shift, Alt while dragging a selection", "Square or circle, from the centre"),
                    ("Shift, Alt with the transform tool", "Keep the shape or snap; scale about the middle"),
                    ("Enter with the transform tool", "Keep the result (the Cancel key puts everything back)"),
                ],
            ),
            (
                "Moving around",
                &[
                    ("Space+drag, middle-drag", "Pan"),
                    ("Wheel, Ctrl+Space+drag", "Zoom"),
                    ("Shift+Space+drag", "Rotate the view"),
                    ("Two fingers", "Pan, zoom and rotate"),
                ],
            ),
            (
                "Pen",
                &[
                    ("Pressure, tilt", "Drive size, flow and tip shape per brush"),
                    ("Eraser end", "Erases with the eraser's brush"),
                    ("Barrel buttons", "Pan, pick colour or open the ring (Edit ▸ Tablet Settings)"),
                ],
            ),
        ];
        let at = self.mdi_rect.center() - vec2(270.0, 290.0);
        let mut change: Option<KeyChange> = None;
        let editor = &mut self.dialogs.keys;
        let keymap = &self.keymap;
        egui::Window::new("Keyboard Shortcuts")
            .order(ABOVE_IMAGES)
            .open(&mut open)
            .resizable(false)
            .default_width(540.0)
            .default_pos(at)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Find");
                    ui.add(egui::TextEdit::singleline(&mut editor.filter).desired_width(180.0).hint_text("an action or a key"));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(!keymap.all_default(), egui::Button::new("Reset All"))
                            .on_hover_text("Put every key back where it started")
                            .clicked()
                        {
                            change = Some(KeyChange::ResetAll);
                        }
                    });
                });
                let help = "Click a key and press the new one. Right-click a key to remove it; + adds another.";
                let waiting = editor.capture.map(|(action, _)| format!("Press the key for “{}”…", action.name()));
                let line = waiting.as_deref().unwrap_or(if editor.message.is_empty() { help } else { &editor.message });
                ui.label(RichText::new(line).weak());
                ui.separator();

                let filter = editor.filter.trim().to_lowercase();
                let wanted = |action: Action| {
                    filter.is_empty()
                        || action.name().to_lowercase().contains(&filter)
                        || action.group().to_lowercase().contains(&filter)
                        || keymap.keys(action).iter().any(|k| k.label().to_lowercase().contains(&filter))
                };
                let all = Action::all();
                egui::ScrollArea::vertical().max_height(520.0).min_scrolled_height(460.0).auto_shrink([false, true]).show(ui, |ui| {
                    for group in keymap::GROUPS {
                        let actions: Vec<Action> = all.iter().copied().filter(|a| a.group() == group && wanted(*a)).collect();
                        if actions.is_empty() {
                            continue;
                        }
                        ui.label(RichText::new(group).strong());
                        egui::Grid::new(("keys", group)).num_columns(2).spacing(vec2(16.0, 3.0)).min_col_width(230.0).show(ui, |ui| {
                            for action in actions {
                                ui.label(action.name());
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    for (slot, key) in keymap.keys(action).into_iter().enumerate() {
                                        let capturing = editor.capture == Some((action, Some(slot)));
                                        let text = if capturing { "press a key…".to_owned() } else { key.label() };
                                        if action.fixed() == Some(key) {
                                            ui.add_enabled(false, egui::Button::new(RichText::new(text).monospace()))
                                                .on_disabled_hover_text(
                                                    "The system's own clipboard key: it cannot be moved, but others can be added",
                                                );
                                            continue;
                                        }
                                        let button = ui.add(egui::Button::new(RichText::new(text).monospace()).selected(capturing));
                                        if button.clicked() {
                                            editor.capture = Some((action, Some(slot)));
                                        }
                                        button.context_menu(|ui| {
                                            if ui.button("Remove this key").clicked() {
                                                change = Some(KeyChange::Remove(action, slot));
                                                ui.close();
                                            }
                                        });
                                    }
                                    let adding = editor.capture == Some((action, None));
                                    let plus = if adding { "press a key…" } else { "+" };
                                    if ui.add(egui::Button::new(plus).selected(adding)).on_hover_text("Add a key").clicked() {
                                        editor.capture = Some((action, None));
                                    }
                                    if !keymap.is_default(action) && ui.small_button("⟲").on_hover_text("Back to the default").clicked() {
                                        change = Some(KeyChange::Reset(action));
                                    }
                                });
                                ui.end_row();
                            }
                        });
                        ui.add_space(6.0);
                    }
                    for (title, items) in FIXED {
                        let items: Vec<_> = items
                            .iter()
                            .filter(|(keys, what)| {
                                filter.is_empty() || keys.to_lowercase().contains(&filter) || what.to_lowercase().contains(&filter)
                            })
                            .collect();
                        if items.is_empty() {
                            continue;
                        }
                        ui.label(RichText::new(*title).strong()).on_hover_text("Mouse and pen gestures are fixed");
                        egui::Grid::new(*title).num_columns(2).spacing(vec2(16.0, 3.0)).min_col_width(230.0).show(ui, |ui| {
                            for (keys, what) in items {
                                ui.label(*what);
                                ui.label(RichText::new(*keys).monospace());
                                ui.end_row();
                            }
                        });
                        ui.add_space(6.0);
                    }
                });
            });
        match change {
            Some(KeyChange::Remove(action, slot)) => {
                self.keymap.unbind(action, slot);
                self.dialogs.keys.message = format!("{} lost a key.", action.name());
            }
            Some(KeyChange::Reset(action)) => {
                let losers = self.keymap.reset(action);
                let names: Vec<&str> = losers.iter().map(|a| a.name()).collect();
                self.dialogs.keys.message = if names.is_empty() {
                    format!("{} is back on its default.", action.name())
                } else {
                    format!("{} is back on its default, which was taken from {}.", action.name(), names.join(", "))
                };
            }
            Some(KeyChange::ResetAll) => {
                self.keymap.reset_all();
                self.dialogs.keys.message = "Every key is back where it started.".to_owned();
            }
            None => {}
        }
        if change.is_some() {
            self.dialogs.keys.capture = None;
        }
        self.dialogs.shortcuts = open;
    }

    fn gradients_window(&mut self, ctx: &egui::Context) {
        let mut open = self.dialogs.gradients.open;
        if !open {
            return;
        }
        let mix = self.tools.gradient.mix;
        let (fg, bg) = (self.tools.fg, self.tools.bg);
        let at = self.mdi_rect.center() - vec2(290.0, 190.0);
        let (mut chosen, mut file) = (false, None);
        let window = egui::Window::new("Gradients").order(ABOVE_IMAGES).open(&mut open).resizable(false).collapsible(false).default_pos(at);
        window.show(ctx, |ui| {
            ui.horizontal_top(|ui| {
                // The saved gradients.
                ui.vertical(|ui| {
                    ui.set_width(180.0);
                    egui::ScrollArea::vertical().max_height(230.0).auto_shrink([false, false]).show(ui, |ui| {
                        for (i, saved) in self.ui.gradients.iter().enumerate() {
                            ui.horizontal(|ui| {
                                super::panels::gradient_strip(ui, &saved.in_order(), mix, vec2(44.0, 12.0));
                                let name = if saved.name.is_empty() { "(no name)" } else { &saved.name };
                                if ui.selectable_label(self.ui.gradient == i, name).clicked() {
                                    self.ui.gradient = i;
                                    self.dialogs.gradients.stop = 0;
                                    chosen = true;
                                }
                            });
                        }
                    });
                    ui.horizontal(|ui| {
                        let current = self.ui.gradients.get(self.ui.gradient).cloned();
                        if ui.button("New").on_hover_text("A new gradient from the foreground to the background colour").clicked() {
                            let stops =
                                vec![Stop { at: 0.0, colour: Rgba { a: 1.0, ..fg } }, Stop { at: 1.0, colour: Rgba { a: 1.0, ..bg } }];
                            self.ui.gradients.push(Stops { name: "New gradient".to_owned(), stops });
                            self.ui.gradient = self.ui.gradients.len() - 1;
                            self.dialogs.gradients.stop = 0;
                            chosen = true;
                        }
                        if ui.add_enabled(current.is_some(), egui::Button::new("Duplicate")).clicked()
                            && let Some(copy) = current
                        {
                            self.ui.gradients.insert(self.ui.gradient + 1, Stops { name: format!("{} copy", copy.name), ..copy });
                            self.ui.gradient += 1;
                            chosen = true;
                        }
                        if ui.add_enabled(self.ui.gradient < self.ui.gradients.len(), egui::Button::new("Delete")).clicked() {
                            self.ui.gradients.remove(self.ui.gradient);
                            self.ui.gradient = self.ui.gradient.min(self.ui.gradients.len().saturating_sub(1));
                            self.dialogs.gradients.stop = 0;
                        }
                    });
                    ui.horizontal(|ui| {
                        if ui.button("Import…").on_hover_text("From GIMP or Krita (.ggr, .svg), or Photoshop (.grd)").clicked() {
                            file = Some(PathPurpose::ImportGradients);
                        }
                        let some = egui::Button::new("Export…");
                        let hint = "Save the one that is picked for other programs, or all of them for Photoshop";
                        if ui.add_enabled(!self.ui.gradients.is_empty(), some).on_hover_text(hint).clicked() {
                            file = Some(PathPurpose::ExportGradients);
                        }
                    });
                });
                ui.add_space(8.0);
                // The one being worked on.
                ui.vertical(|ui| {
                    ui.set_width(380.0);
                    let Some(gradient) = self.ui.gradients.get_mut(self.ui.gradient) else {
                        ui.label(RichText::new("There are no saved gradients. New makes one.").weak());
                        return;
                    };
                    let picked = &mut self.dialogs.gradients.stop;
                    ui.horizontal(|ui| {
                        ui.label("Name");
                        ui.add(egui::TextEdit::singleline(&mut gradient.name).desired_width(240.0));
                    });
                    ui.add_space(4.0);
                    stops_bar(ui, gradient, picked, mix, 360.0);
                    ui.label(RichText::new("Click under the bar for another colour; drag a marker to move it.").weak().small());
                    ui.add_space(4.0);
                    *picked = (*picked).min(gradient.stops.len().saturating_sub(1));
                    let count = gradient.stops.len();
                    if let Some(stop) = gradient.stops.get_mut(*picked) {
                        ui.horizontal(|ui| {
                            ui.label("Colour");
                            stop_colour(ui, stop);
                            if ui.button("Foreground").on_hover_text("Use the foreground colour").clicked() {
                                stop.colour = Rgba { a: stop.colour.a, ..fg };
                            }
                            if ui.button("Background").on_hover_text("Use the background colour").clicked() {
                                stop.colour = Rgba { a: stop.colour.a, ..bg };
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label("Place");
                            let mut percent = stop.at * 100.0;
                            if ui
                                .add(egui::DragValue::new(&mut percent).range(0.0..=100.0).suffix(" %").max_decimals(1).speed(0.2))
                                .changed()
                            {
                                stop.at = percent / 100.0;
                            }
                            ui.label("Opacity");
                            let mut percent = stop.colour.a * 100.0;
                            if ui.add(Slider::new(&mut percent, 0.0..=100.0).suffix(" %").max_decimals(0)).changed() {
                                stop.colour.a = percent / 100.0;
                            }
                        });
                    }
                    ui.horizontal(|ui| {
                        if ui.add_enabled(count > 2, egui::Button::new("Remove colour")).clicked() {
                            gradient.stops.remove(*picked);
                            *picked = picked.saturating_sub(1);
                        }
                        if ui.button("Space evenly").on_hover_text("Put the colours at equal distances, in the order they are in").clicked()
                        {
                            let mut order: Vec<usize> = (0..gradient.stops.len()).collect();
                            order.sort_by(|a, b| gradient.stops[*a].at.total_cmp(&gradient.stops[*b].at));
                            let last = (order.len() - 1).max(1) as f32;
                            for (place, i) in order.into_iter().enumerate() {
                                gradient.stops[i].at = place as f32 / last;
                            }
                        }
                        if ui.button("Turn round").on_hover_text("Swap the gradient end for end").clicked() {
                            gradient.stops.iter_mut().for_each(|s| s.at = 1.0 - s.at);
                        }
                    });
                });
            });
        });
        // Choosing or making one here is choosing it for the gradient tool.
        if chosen && !self.ui.gradients.is_empty() {
            self.tools.gradient.fade = Fade::Saved;
        }
        self.dialogs.gradients.open = open;
        if let Some(purpose) = file {
            self.ask_file(ctx, purpose);
        }
    }

    fn about_window(&mut self, ctx: &egui::Context) {
        let mut open = self.dialogs.about;
        if !open {
            return;
        }
        let at = self.mdi_rect.center() - vec2(180.0, 120.0);
        egui::Window::new("About Specks")
            .order(ABOVE_IMAGES)
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .default_width(340.0)
            .default_pos(at)
            .show(ctx, |ui| {
                ui.heading(format!("Specks {}", env!("CARGO_PKG_VERSION")));
                ui.label("A paint program for pens and tablets.");
                ui.add_space(6.0);
                ui.label(
                    "Nineteen brush engines, layers with blend modes, 16-bit colour, and any number of images and views side by side. \
                 Layered images are saved as OpenRaster (.ora), which Krita, GIMP and MyPaint can open.",
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Built with Rust and egui. Writing JPEG files is based in part on the work of the Independent JPEG Group.",
                    )
                    .weak(),
                );
            });
        self.dialogs.about = open;
    }
}
