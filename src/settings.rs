//! Settings that outlive the program: one JSON file in the user's
//! configuration folder, read at start-up and rewritten when something in
//! it changes.
//!
//! Reading is forgiving. Every part has a default, and a part that cannot
//! be understood (a hand edit gone wrong, a file from a different version)
//! is skipped with a warning instead of costing the rest.

use crate::app::RightTab;
use crate::app::colors::Selector;
use crate::brush::Brush;
use crate::color::{Model, Rgba};
use crate::colorspace::{ColorSpace, Standard};
use crate::colouring::Colouring;
use crate::fill::FillOptions;
use crate::gradient::{GradientOptions, Stop, Stops};
use crate::paper::Unit;
use crate::pixel::PixelOptions;
use crate::print::PrintSettings;
use crate::proof::ProofSettings;
use crate::resample::Filter;
use crate::tablet::{PenButtonAction, PressureCurve};
use crate::text::TextOptions;
use crate::tilemap::TileEditing;
use crate::tools::{SelectOptions, TileMode, ToolTab, TransformOptions, VectorOptions};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// How many recently used files and colours are kept.
pub const RECENT_FILES: usize = 10;

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Keyboard shortcuts that differ from the defaults: action, then its keys.
    pub keys: BTreeMap<String, Vec<String>>,
    /// The brush and the eraser as they were last set up.
    pub brush: Option<Brush>,
    pub eraser: Option<Brush>,
    /// Brushes saved to "My brushes".
    pub brushes: Vec<Brush>,
    /// Those that always are in the pop-up at the pen, and those used last:
    /// the set and the name, a line each.
    pub ring_brushes: Vec<String>,
    pub used_brushes: Vec<String>,
    pub colors: Colors,
    pub tools: Tools,
    pub tablet: TabletSettings,
    pub interface: InterfaceSettings,
    pub view: ViewSettings,
    pub files: FileSettings,
    pub window: WindowSettings,
    /// Most recent first.
    pub recent_files: Vec<PathBuf>,
    /// Steps recorded to be done again.
    pub steps: Vec<crate::routine::Routine>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Colors {
    /// `#rrggbb`.
    pub foreground: String,
    pub background: String,
    pub recent: Vec<String>,
    pub selector: Selector,
    pub sliders: Model,
    /// The user's own palettes, and the name of the one in use (empty for
    /// the built-in one).
    pub palettes: Vec<SavedPalette>,
    pub palette: String,
    /// The saved gradients, and the name of the one the gradient tool
    /// last used.
    pub gradients: Vec<SavedGradient>,
    pub gradient: String,
}

/// A gradient as the file holds it: each stop's place along it, and its
/// colour as `#rrggbbaa`.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedGradient {
    pub name: String,
    pub stops: Vec<(f32, String)>,
}

impl SavedGradient {
    pub fn of(gradient: &Stops) -> Self {
        let hex = |c: Rgba| format!("{}{:02x}", c.hex(), (c.a.clamp(0.0, 1.0) * 255.0).round() as u8);
        Self { name: gradient.name.clone(), stops: gradient.stops.iter().map(|s| (s.at, hex(s.colour))).collect() }
    }

    /// The gradient, leaving out stops whose colour cannot be read.
    pub fn gradient(&self) -> Stops {
        let colour = |text: &str| {
            let hex = text.trim().trim_start_matches('#');
            let (rgb, alpha) = if hex.len() == 8 && hex.is_ascii() { hex.split_at(6) } else { (hex, "ff") };
            Some(Rgba { a: u8::from_str_radix(alpha, 16).ok()? as f32 / 255.0, ..Rgba::parse_hex(rgb)? })
        };
        let stops = self.stops.iter().filter_map(|(at, text)| Some(Stop { at: *at, colour: colour(text)? })).collect();
        Stops { name: self.name.clone(), stops }
    }
}

/// A palette as the file holds it: colours as `#rrggbb`.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedPalette {
    pub name: String,
    pub colors: Vec<String>,
}

impl Default for Colors {
    fn default() -> Self {
        Self {
            foreground: "#000000".to_owned(),
            background: "#ffffff".to_owned(),
            recent: Vec::new(),
            selector: Selector::HsvSquare,
            sliders: Model::Hsv,
            palettes: Vec::new(),
            palette: String::new(),
            gradients: Stops::builtin().iter().map(SavedGradient::of).collect(),
            gradient: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tools {
    pub fill: FillOptions,
    pub gradient: GradientOptions,
    pub select: SelectOptions,
    pub transform: TransformOptions,
    pub text: TextOptions,
    /// How new shapes are painted.
    pub shapes: VectorOptions,
    pub pixel: PixelOptions,
    pub tile_mode: TileMode,
    pub tile_editing: TileEditing,
    /// The tab of the toolbox that is showing.
    pub tab: ToolTab,
    pub pick_from_all_layers: bool,
    pub shapes_from_centre: bool,
    /// How line art is coloured from dabs.
    pub colouring: Colouring,
    /// How Scale Image works out the new pixels.
    pub scale_filter: Filter,
}

impl Default for Tools {
    fn default() -> Self {
        Self {
            fill: FillOptions::default(),
            gradient: GradientOptions::default(),
            select: SelectOptions::default(),
            transform: TransformOptions::default(),
            text: TextOptions::default(),
            shapes: VectorOptions::default(),
            pixel: PixelOptions::default(),
            tile_mode: TileMode::Stamp,
            tile_editing: TileEditing::default(),
            tab: ToolTab::Paint,
            pick_from_all_layers: true,
            shapes_from_centre: false,
            colouring: Colouring::default(),
            scale_filter: Filter::Cubic,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TabletSettings {
    pub curve: PressureCurve,
    pub buttons: [PenButtonAction; 2],
    /// Two fingers tap to undo, three to redo.
    pub taps: bool,
}

impl Default for TabletSettings {
    fn default() -> Self {
        Self { curve: PressureCurve::default(), buttons: [PenButtonAction::Pan, PenButtonAction::RightClick], taps: true }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewSettings {
    pub pixel_grid: bool,
    /// Lines between the tiles of a tilemap layer.
    pub tile_grid: bool,
    /// Rulers are shown, and tools keep to them.
    pub rulers: bool,
    pub rulers_hold: bool,
    /// What is moved lines up with the canvas and what else is on it.
    pub line_up: bool,
    pub screen: ScreenSettings,
    pub proof: ProofSettings,
    pub print: PrintSettings,
    pub copy: crate::copy::CopySettings,
    pub onion: Onion,
    /// Pictures kept in view while painting.
    pub references: Vec<PathBuf>,
}

impl Default for ViewSettings {
    fn default() -> Self {
        Self {
            pixel_grid: true,
            tile_grid: true,
            rulers: true,
            rulers_hold: true,
            line_up: true,
            screen: ScreenSettings::default(),
            proof: ProofSettings::default(),
            print: PrintSettings::default(),
            copy: Default::default(),
            onion: Onion::default(),
            references: Vec::new(),
        }
    }
}

/// The frames before and after the one being drawn, showing through it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Onion {
    pub on: bool,
    pub before: usize,
    pub after: usize,
    /// How strongly the nearest frame shows, `0..=1`.
    pub strength: f32,
    /// Earlier frames in red and later ones in blue, not their own colours.
    pub tinted: bool,
}

/// The most frames that can show through on either side.
pub const MAX_ONION: usize = 8;

impl Default for Onion {
    fn default() -> Self {
        Self { on: false, before: 1, after: 1, strength: 0.35, tinted: true }
    }
}

/// What colours the screen shows: one of the standard spaces, or what
/// an ICC profile in a file says.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScreenSettings {
    pub space: Standard,
    /// Used instead of `space` as long as the file can be read.
    pub profile: Option<PathBuf>,
    /// Used instead of plain sRGB: what the system says of the screen, if
    /// it says anything.
    pub by_system: bool,
}

impl Default for ScreenSettings {
    fn default() -> Self {
        Self { space: Standard::Srgb, profile: None, by_system: true }
    }
}

impl ScreenSettings {
    /// Whether it is left to the system to say.
    pub fn asks(&self) -> bool {
        self.by_system && self.space == Standard::Srgb && self.profile.is_none()
    }

    /// The space these settings name, with what the system says of the
    /// screen: sRGB if the profile's file has gone.
    pub fn space(&self, system: Option<&ColorSpace>) -> ColorSpace {
        if let (true, Some(system)) = (self.asks(), system) {
            return system.clone();
        }
        let read = |path: &PathBuf| std::fs::read(path).ok().and_then(|bytes| ColorSpace::from_icc(&bytes).ok());
        self.profile.as_ref().and_then(read).unwrap_or_else(|| ColorSpace::standard(self.space))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileSettings {
    /// New images keep 16 bits per channel in their files.
    pub sixteen_bits: bool,
    /// How many pixels of new images go to an inch, and what sizes are
    /// told in.
    pub ppi: f32,
    pub unit: Unit,
    /// What new images are called: see `filename.rs`.
    pub name_pattern: String,
    /// How often to put a copy of unsaved work aside, in minutes; 0 is never.
    pub recovery_minutes: u32,
    /// Record how new images are painted.
    pub record_new: bool,
    /// The longer side of a time-lapse, in pixels.
    pub film_side: i32,
}

impl Default for FileSettings {
    fn default() -> Self {
        Self {
            sixteen_bits: false,
            ppi: crate::paper::USUAL,
            unit: Unit::default(),
            name_pattern: crate::filename::DEFAULT.to_owned(),
            recovery_minutes: 2,
            record_new: false,
            film_side: 1280,
        }
    }
}

/// The smallest the main window can be made, in points.
pub const MIN_WINDOW: [f32; 2] = [900.0, 560.0];

/// Whether panels and menus are light or dark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shade {
    #[default]
    System,
    Dark,
    Grey,
    Light,
}

impl Shade {
    pub const ALL: [Shade; 4] = [Shade::System, Shade::Dark, Shade::Grey, Shade::Light];

    pub fn name(self) -> &'static str {
        match self {
            Shade::System => "As the system's",
            Shade::Dark => "Dark",
            Shade::Grey => "Grey",
            Shade::Light => "Light",
        }
    }
}

/// How Specks itself looks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InterfaceSettings {
    pub shade: Shade,
    /// In percent.
    pub size: u32,
    /// How light it is round an image, or nothing for what goes with the rest.
    pub around: Option<u8>,
}

impl Default for InterfaceSettings {
    fn default() -> Self {
        Self { shade: Shade::System, size: 100, around: None }
    }
}

/// How the main window and what is docked in it were left.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowSettings {
    /// The size inside the frame, in points, when not maximised.
    pub size: [f32; 2],
    /// The top-left corner on the desktop, where the system says.
    pub position: Option<[f32; 2]>,
    pub maximized: bool,
    /// The tool, colour, brush and layer panels are showing.
    pub panels: bool,
    /// The timeline is showing, where there is a use for it.
    pub timeline: bool,
    pub timeline_height: f32,
    pub right_tab: RightTab,
    /// Height of the layer list.
    pub layers_height: f32,
    /// Image windows fill the work area.
    pub maximize_images: bool,
}

impl Default for WindowSettings {
    fn default() -> Self {
        Self {
            size: [1400.0, 880.0],
            position: None,
            maximized: false,
            panels: true,
            timeline: true,
            timeline_height: 170.0,
            right_tab: RightTab::Brushes,
            layers_height: 300.0,
            maximize_images: false,
        }
    }
}

impl WindowSettings {
    /// The same with anything outlandish brought back into range.
    pub fn sane(mut self) -> Self {
        let fix = |v: f32, lo: f32, hi: f32, or: f32| if v.is_finite() { v.clamp(lo, hi) } else { or };
        self.size = [fix(self.size[0], MIN_WINDOW[0], 16384.0, 1400.0), fix(self.size[1], MIN_WINDOW[1], 16384.0, 880.0)];
        self.position = self.position.filter(|p| p.iter().all(|v| v.is_finite() && v.abs() < 100_000.0));
        self.layers_height = fix(self.layers_height, 150.0, 4000.0, 300.0);
        self.timeline_height = fix(self.timeline_height, 90.0, 4000.0, 170.0);
        self
    }
}

/// Where the settings live unless the command line says otherwise.
pub fn default_path() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from).filter(|p| p.is_absolute());
    let folder = if cfg!(target_os = "windows") {
        var("APPDATA")
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|home| home.join("Library").join("Application Support"))
    } else {
        var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|home| home.join(".config")))
    };
    folder.map(|f| f.join("specks").join("settings.json"))
}

/// Where copies of unsaved work are put for when the program crashes.
/// `settings` is the settings file, which they go beside unless it is in its
/// usual place: then they are kept apart from it, as they can be large.
pub fn recovery_folder(settings: &Path) -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from).filter(|p| p.is_absolute());
    let folder = if default_path().as_deref() != Some(settings) || cfg!(target_os = "macos") {
        settings.parent()?.to_owned()
    } else if cfg!(target_os = "windows") {
        var("LOCALAPPDATA")?.join("specks")
    } else {
        var("XDG_STATE_HOME").or_else(|| var("HOME").map(|home| home.join(".local").join("state")))?.join("specks")
    };
    Some(folder.join("recovery"))
}

/// Where the settings were while the program was called Daub, for when there
/// are none under the new name yet. `path` is where they are now.
fn old_path(path: &Path) -> Option<PathBuf> {
    let folder = path.parent().filter(|f| f.ends_with("specks"))?;
    Some(folder.with_file_name("daub").join(path.file_name()?)).filter(|old| !path.exists() && old.is_file())
}

/// Move one part out of the file into `into`, if it is there and makes sense.
fn take<T: DeserializeOwned>(file: &mut Map<String, Value>, key: &str, into: &mut T) {
    if let Some(value) = file.remove(key) {
        match serde_json::from_value(value) {
            Ok(v) => *into = v,
            Err(e) => log::warn!("settings: ignoring “{key}”: {e}"),
        }
    }
}

impl Settings {
    /// Read settings from JSON text, keeping whatever parts are usable.
    pub fn parse(text: &str) -> Settings {
        let mut out = Settings::default();
        let mut file = match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(map)) => map,
            Ok(_) => {
                log::warn!("settings: the file is not a JSON object; using the defaults");
                return out;
            }
            Err(e) => {
                log::warn!("settings: cannot read the file ({e}); using the defaults");
                return out;
            }
        };
        take(&mut file, "keys", &mut out.keys);
        take(&mut file, "brush", &mut out.brush);
        take(&mut file, "eraser", &mut out.eraser);
        // One bad brush should not lose the others.
        if let Some(Value::Array(list)) = file.remove("brushes") {
            for (i, value) in list.into_iter().enumerate() {
                match serde_json::from_value::<Brush>(value) {
                    Ok(b) => out.brushes.push(b),
                    Err(e) => log::warn!("settings: ignoring saved brush {}: {e}", i + 1),
                }
            }
        }
        take(&mut file, "ring_brushes", &mut out.ring_brushes);
        take(&mut file, "used_brushes", &mut out.used_brushes);
        take(&mut file, "colors", &mut out.colors);
        take(&mut file, "tools", &mut out.tools);
        take(&mut file, "tablet", &mut out.tablet);
        take(&mut file, "interface", &mut out.interface);
        take(&mut file, "view", &mut out.view);
        take(&mut file, "files", &mut out.files);
        take(&mut file, "window", &mut out.window);
        out.window = out.window.sane();
        take(&mut file, "recent_files", &mut out.recent_files);
        take(&mut file, "steps", &mut out.steps);
        out.recent_files.truncate(RECENT_FILES);
        for brush in out.brush.iter_mut().chain(out.eraser.iter_mut()).chain(out.brushes.iter_mut()) {
            brush.clamp_size();
        }
        out
    }

    /// Read the settings file. A missing file is simply the defaults.
    pub fn load(path: &Path) -> Settings {
        let old = old_path(path);
        match std::fs::read_to_string(old.as_deref().unwrap_or(path)) {
            Ok(text) => Settings::parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
            Err(e) => {
                log::warn!("settings: cannot read {}: {e}", path.display());
                Settings::default()
            }
        }
    }

    /// Write the settings file, in a way that a crash half-way cannot leave
    /// a broken one behind.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        crate::files::replace_with(path, (text + "\n").as_bytes()).map_err(std::io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush::presets;

    fn sample() -> Settings {
        let mut s = Settings::default();
        s.keys.insert("file.save".to_owned(), vec!["F2".to_owned()]);
        s.brush = presets::by_name("Flat bristle");
        s.eraser = presets::by_name("Soft eraser");
        s.brushes = vec![Brush { name: "Mine".to_owned(), size: 37.5, ..presets::by_name("Watercolour").unwrap() }];
        s.colors.foreground = "#12ab9f".to_owned();
        s.colors.recent = vec!["#ff0000".to_owned(), "#00ff00".to_owned()];
        s.colors.selector = Selector::LchWheel;
        s.colors.sliders = Model::Cmyk;
        s.colors.palettes = vec![SavedPalette { name: "Mine".to_owned(), colors: vec!["#102030".to_owned(), "#ffffff".to_owned()] }];
        s.colors.palette = "Mine".to_owned();
        s.colors.gradients =
            vec![SavedGradient { name: "Dusk".to_owned(), stops: vec![(0.0, "#10203040".to_owned()), (1.0, "#ffffffff".to_owned())] }];
        s.colors.gradient = "Dusk".to_owned();
        s.tools.fill.tolerance = 0.4;
        s.tools.select.feather = 12.0;
        s.tablet.curve.gamma = 0.7;
        s.tablet.buttons = [PenButtonAction::Nothing, PenButtonAction::Pan];
        s.view.pixel_grid = false;
        s.view.screen = ScreenSettings { space: Standard::DisplayP3, profile: Some(PathBuf::from("/no/such/screen.icc")), by_system: true };
        s.files.sixteen_bits = true;
        (s.files.ppi, s.files.unit) = (350.0, Unit::Millimetres);
        s.tools.text.family = "Hack".to_owned();
        s.window = WindowSettings {
            size: [1000.0, 700.0],
            position: Some([40.0, 60.0]),
            maximized: true,
            panels: false,
            right_tab: RightTab::History,
            layers_height: 222.0,
            maximize_images: true,
            timeline: false,
            timeline_height: 240.0,
        };
        s.recent_files = vec![PathBuf::from("/tmp/a.png"), PathBuf::from("/tmp/b.ora")];
        s.ring_brushes = vec!["Basic\nHard round".to_owned()];
        s.used_brushes = vec!["Basic\nPencil".to_owned()];
        s.interface = InterfaceSettings { shade: Shade::Grey, size: 125, around: Some(90) };
        s.steps = vec![crate::routine::Routine { name: "Glow".to_owned(), steps: Vec::new(), key: Some("F7".to_owned()) }];
        // Each part has to have something in it, to be seen to come back.
        let parts = |s: &Settings| serde_json::to_value(s).unwrap().as_object().unwrap().clone();
        let plain = parts(&Settings::default());
        for (name, part) in parts(&s) {
            assert!(plain.get(&name) != Some(&part), "the sample has nothing for {name}");
        }
        s
    }

    #[test]
    fn the_screen_is_what_the_settings_say_or_else_plain() {
        // A profile whose file has gone leaves the space named beside it.
        let gone = ScreenSettings { space: Standard::DisplayP3, profile: Some(PathBuf::from("/no/such/screen.icc")), by_system: true };
        assert_eq!(gone.space(None), ColorSpace::standard(Standard::DisplayP3));
        assert!(ScreenSettings::default().space(None).is_srgb());
        // Left to the system, it is what that says, but not against a choice.
        let wide = ColorSpace::standard(Standard::Rec2020);
        assert_eq!(ScreenSettings::default().space(Some(&wide)), wide);
        assert!(ScreenSettings { by_system: false, ..ScreenSettings::default() }.space(Some(&wide)).is_srgb());
        assert_eq!(gone.space(Some(&wide)), ColorSpace::standard(Standard::DisplayP3));
        // One that can be read is the screen, whatever is named beside it.
        let path = std::env::temp_dir().join(format!("specks-screen-{}.icc", std::process::id()));
        std::fs::write(&path, ColorSpace::standard(Standard::AdobeRgb).icc()).unwrap();
        let read = ScreenSettings { space: Standard::Srgb, profile: Some(path.clone()), by_system: true };
        assert_eq!(read.space(None), ColorSpace::standard(Standard::AdobeRgb));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn settings_from_before_the_new_name_are_found() {
        let dir = std::env::temp_dir().join(format!("specks-old-settings-{}", std::process::id()));
        let (old, new) = (dir.join("daub").join("settings.json"), dir.join("specks").join("settings.json"));
        let sample = sample();
        sample.save(&old).unwrap();
        assert_eq!(Settings::load(&new).colors.foreground, sample.colors.foreground);
        // Once there are settings under the new name, those count.
        Settings::default().save(&new).unwrap();
        assert_eq!(Settings::load(&new).colors.foreground, Settings::default().colors.foreground);
        assert!(old.is_file());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn settings_survive_a_round_trip_through_the_file() {
        let s = sample();
        let dir = std::env::temp_dir().join(format!("specks-settings-test-{}", std::process::id()));
        let path = dir.join("nested").join("settings.json");
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        // Saving again replaces the file; no temporary file is left behind.
        Settings::default().save(&path).unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(Settings::load(&path), Settings::default(), "no file means the defaults");
    }

    #[test]
    fn gradients_are_kept_with_their_transparency() {
        let glow = Stops::new("Glow", &[(0.0, 0xff_80_00_ff), (0.4, 0x10_20_30_80), (1.0, 0x00_00_00_00)]);
        let saved = SavedGradient::of(&glow);
        assert_eq!(saved.stops, [(0.0, "#ff8000ff".to_owned()), (0.4, "#10203080".to_owned()), (1.0, "#00000000".to_owned())]);
        assert_eq!(saved.gradient(), glow);
        // Colours without an alpha are solid; ones that make no sense are left out.
        let odd = SavedGradient {
            name: "x".to_owned(),
            stops: vec![(0.0, "#fff".to_owned()), (0.5, "what".to_owned()), (1.0, "00ff00".to_owned())],
        };
        let read = odd.gradient();
        assert_eq!(read.stops.len(), 2);
        assert_eq!((read.stops[0].colour, read.stops[1].colour), (Rgba::WHITE, Rgba::rgb(0.0, 1.0, 0.0)));
        // A new set-up has the ready-made gradients; an emptied list stays empty.
        assert_eq!(Settings::default().colors.gradients.len(), Stops::builtin().len());
        let mut value = serde_json::to_value(Settings::default()).unwrap();
        value["colors"]["gradients"] = serde_json::json!([]);
        assert!(Settings::parse(&value.to_string()).colors.gradients.is_empty());
        // A file from before there were any gets the ready-made ones.
        value["colors"].as_object_mut().unwrap().remove("gradients");
        assert_eq!(Settings::parse(&value.to_string()).colors.gradients.len(), Stops::builtin().len());
    }

    #[test]
    fn a_damaged_file_costs_only_the_damaged_parts() {
        let mut value = serde_json::to_value(sample()).unwrap();
        value["tablet"] = serde_json::json!("nonsense");
        value["colors"]["selector"] = serde_json::json!("A selector from the future");
        value["brushes"].as_array_mut().unwrap().push(serde_json::json!({"engine": "NoSuchEngine"}));
        value["brushes"].as_array_mut().unwrap().push(serde_json::json!({"name": "Sparse", "size": 99999.0}));
        value["something_new"] = serde_json::json!([1, 2, 3]);
        let s = Settings::parse(&value.to_string());
        let good = sample();
        assert_eq!(s.tablet, TabletSettings::default());
        assert_eq!(s.colors, Colors::default(), "a part with an unknown value falls back as a whole");
        assert_eq!(s.keys, good.keys);
        assert_eq!(s.tools, good.tools);
        assert_eq!(s.recent_files, good.recent_files);
        // The unreadable brush is dropped; the sparse one is filled in and brought into range.
        assert_eq!(s.brushes.len(), 2);
        assert_eq!(s.brushes[0], good.brushes[0]);
        assert_eq!(s.brushes[1], Brush { name: "Sparse".to_owned(), size: crate::brush::MAX_BRUSH_SIZE, ..Brush::default() });

        // A window nobody could use is brought back to one they can.
        let odd = Settings::parse(r#"{"window": {"size": [10, 1e9], "position": [1e12, 0], "layers_height": -5}}"#).window;
        assert_eq!((odd.size, odd.position, odd.layers_height), ([MIN_WINDOW[0], 16384.0], None, 150.0));

        assert_eq!(Settings::parse("not json at all {"), Settings::default());
        assert_eq!(Settings::parse("[1, 2]"), Settings::default());
        assert_eq!(Settings::parse("{}"), Settings::default());
    }
}
