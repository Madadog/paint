//! Settings that outlive the program: one JSON file in the user's
//! configuration folder, read at start-up and rewritten when something in
//! it changes.
//!
//! Reading is forgiving. Every part has a default, and a part that cannot
//! be understood (a hand edit gone wrong, a file from a different version)
//! is skipped with a warning instead of costing the rest.

use crate::app::colors::Selector;
use crate::brush::Brush;
use crate::color::Model;
use crate::fill::FillOptions;
use crate::gradient::GradientOptions;
use crate::resample::Filter;
use crate::tablet::{PenButtonAction, PressureCurve};
use crate::tools::{SelectOptions, TransformOptions};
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
    pub colors: Colors,
    pub tools: Tools,
    pub tablet: TabletSettings,
    pub view: ViewSettings,
    /// Most recent first.
    pub recent_files: Vec<PathBuf>,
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
    pub pick_from_all_layers: bool,
    pub shapes_from_centre: bool,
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
            pick_from_all_layers: true,
            shapes_from_centre: false,
            scale_filter: Filter::Cubic,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TabletSettings {
    pub curve: PressureCurve,
    pub buttons: [PenButtonAction; 2],
}

impl Default for TabletSettings {
    fn default() -> Self {
        Self { curve: PressureCurve::default(), buttons: [PenButtonAction::Pan, PenButtonAction::RightClick] }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewSettings {
    pub pixel_grid: bool,
}

impl Default for ViewSettings {
    fn default() -> Self {
        Self { pixel_grid: true }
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
    folder.map(|f| f.join("daub").join("settings.json"))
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
        take(&mut file, "colors", &mut out.colors);
        take(&mut file, "tools", &mut out.tools);
        take(&mut file, "tablet", &mut out.tablet);
        take(&mut file, "view", &mut out.view);
        take(&mut file, "recent_files", &mut out.recent_files);
        out.recent_files.truncate(RECENT_FILES);
        for brush in out.brush.iter_mut().chain(out.eraser.iter_mut()).chain(out.brushes.iter_mut()) {
            brush.clamp_size();
        }
        out
    }

    /// Read the settings file. A missing file is simply the defaults.
    pub fn load(path: &Path) -> Settings {
        match std::fs::read_to_string(path) {
            Ok(text) => Settings::parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
            Err(e) => {
                log::warn!("settings: cannot read {}: {e}", path.display());
                Settings::default()
            }
        }
    }

    /// Write the settings file, by way of a temporary file so that a crash
    /// half-way cannot leave a broken one behind.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let mut temporary = path.as_os_str().to_owned();
        temporary.push(".tmp");
        let temporary = PathBuf::from(temporary);
        std::fs::write(&temporary, text + "\n")?;
        std::fs::rename(&temporary, path)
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
        s.tools.fill.tolerance = 0.4;
        s.tools.select.feather = 12.0;
        s.tablet.curve.gamma = 0.7;
        s.tablet.buttons = [PenButtonAction::Nothing, PenButtonAction::Pan];
        s.view.pixel_grid = false;
        s.recent_files = vec![PathBuf::from("/tmp/a.png"), PathBuf::from("/tmp/b.ora")];
        s
    }

    #[test]
    fn settings_survive_a_round_trip_through_the_file() {
        let s = sample();
        let dir = std::env::temp_dir().join(format!("daub-settings-test-{}", std::process::id()));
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

        assert_eq!(Settings::parse("not json at all {"), Settings::default());
        assert_eq!(Settings::parse("[1, 2]"), Settings::default());
        assert_eq!(Settings::parse("{}"), Settings::default());
    }
}
