//! Type: what a text says ([`words`]), finding the fonts on the system,
//! and setting lines of text ([`layout`]).

pub mod layout;
pub mod words;

pub use layout::{Letter, Setting, set};
pub use words::{Look, Words};

use ab_glyph::{Font, FontArc, FontRef, FontVec};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

thread_local! {
    /// The fonts there are. Looking them up takes a moment, so it waits
    /// until they are first wanted. (Under test there are only Specks'
    /// own: the same on every machine.)
    static FONTS: RefCell<Library> = RefCell::new(Library::with(!cfg!(test)));
}

/// Do something with the fonts there are. Not to be called from within
/// itself.
pub fn with_fonts<R>(f: impl FnOnce(&mut Library) -> R) -> R {
    FONTS.with(|library| f(&mut library.borrow_mut()))
}

/// Fonts that come with Specks, so that there is always something to set
/// text in: the first is what a new text is set in.
pub const BUILT_IN: [&str; 2] = ["Ubuntu Light", "Hack"];

/// The largest and smallest letters the tool makes, in pixels.
pub const SIZES: std::ops::RangeInclusive<f32> = 4.0..=2000.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Align {
    #[default]
    Left,
    Centre,
    Right,
    /// Both edges straight, in a box that wraps its lines.
    Justified,
}

impl Align {
    pub const ALL: [Align; 4] = [Align::Left, Align::Centre, Align::Right, Align::Justified];

    pub fn name(self) -> &'static str {
        match self {
            Align::Left => "Left",
            Align::Centre => "Centre",
            Align::Right => "Right",
            Align::Justified => "Justified",
        }
    }
}

/// How the text tool sets its text.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TextOptions {
    /// The font's family, as the system names it.
    pub family: String,
    /// Which of the family's fonts: "Regular", "Bold Italic"…
    pub face: String,
    /// The height of the font's em square, in pixels.
    pub size: f32,
    pub align: Align,
    /// The distance from one line to the next, as a multiple of what the
    /// font itself asks for.
    pub line_height: f32,
    /// Extra room after every letter, in pixels.
    pub spacing: f32,
    pub underline: bool,
    pub strike: bool,
    /// Smooth edges. Off, every pixel is either inked or not.
    pub antialias: bool,
    /// The text stays text, on a layer of shapes, instead of being
    /// painted onto the active layer.
    #[serde(alias = "new_layer")]
    pub editable: bool,
}

impl Default for TextOptions {
    fn default() -> Self {
        Self {
            family: BUILT_IN[0].to_owned(),
            face: REGULAR.to_owned(),
            size: 48.0,
            align: Align::Left,
            line_height: 1.0,
            spacing: 0.0,
            underline: false,
            strike: false,
            antialias: true,
            editable: true,
        }
    }
}

impl TextOptions {
    /// What of these goes for each letter by itself.
    pub fn look(&self) -> Look {
        let Self { size, spacing, underline, strike, .. } = *self;
        Look { family: self.family.clone(), face: self.face.clone(), size, spacing, underline, strike, color: None }
    }

    pub fn set_look(&mut self, look: &Look) {
        (self.family, self.face) = (look.family.clone(), look.face.clone());
        (self.size, self.spacing, self.underline, self.strike) = (look.size, look.spacing, look.underline, look.strike);
    }
}

const REGULAR: &str = "Regular";

/// A font to set text in: for its outlines, and for how its letters go
/// together.
pub struct Face {
    pub outlines: FontArc,
    pub shapes: harfrust::Font,
}

impl Face {
    fn built_in(data: &'static [u8]) -> Self {
        let outlines = FontArc::new(FontRef::try_from_slice(data).expect("the fonts Specks is built with are sound"));
        Self { outlines, shapes: harfrust::Font::new(data, 0).expect("the fonts Specks is built with are sound") }
    }

    fn read(info: &fontique::FontInfo) -> Option<Self> {
        let blob = info.load(None)?;
        let outlines = FontVec::try_from_vec_and_index(blob.data().to_vec(), info.index()).ok()?;
        Some(Self { outlines: FontArc::new(outlines), shapes: harfrust::Font::new(blob.data().to_vec(), info.index())? })
    }

    pub fn has(&self, c: char) -> bool {
        self.outlines.glyph_id(c).0 != 0
    }
}

/// One font of a family and where it is kept.
struct FaceEntry {
    label: String,
    info: fontique::FontInfo,
}

/// The fonts there are to set text in: the system's, and Specks' own.
pub struct Library {
    collection: fontique::Collection,
    families: Vec<String>,
    faces: HashMap<String, Vec<FaceEntry>>,
    loaded: HashMap<(String, String), Option<Arc<Face>>>,
    /// What the system has for scripts the other fonts lack.
    others: HashMap<unicode_script::Script, Vec<Arc<Face>>>,
    /// Specks' own fonts, which stand in for letters a font lacks.
    own: [Arc<Face>; 3],
}

/// What a font of a family is called, from its weight, width and slope.
fn face_label(info: &fontique::FontInfo) -> String {
    let weight = match info.weight().value().round() as i32 {
        ..=150 => "Thin",
        151..=250 => "Extra Light",
        251..=325 => "Light",
        326..=375 => "Semi Light",
        376..=450 => "",
        451..=550 => "Medium",
        551..=650 => "Semi Bold",
        651..=750 => "Bold",
        751..=850 => "Extra Bold",
        851..=925 => "Black",
        _ => "Extra Black",
    };
    let width = match info.width().ratio() {
        r if r < 0.7 => "Extra Condensed",
        r if r < 0.97 => "Condensed",
        r if r > 1.3 => "Extra Expanded",
        r if r > 1.03 => "Expanded",
        _ => "",
    };
    let slope = match info.style() {
        fontique::FontStyle::Normal => "",
        fontique::FontStyle::Italic => "Italic",
        fontique::FontStyle::Oblique(_) => "Oblique",
    };
    let label = [width, weight, slope].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
    if label.is_empty() { REGULAR.to_owned() } else { label }
}

impl Library {
    /// Specks' own fonts only: the same on every machine.
    #[cfg(test)]
    pub fn own() -> Self {
        Self::with(false)
    }

    /// Specks' own fonts, and the system's if they are asked for.
    fn with(system_fonts: bool) -> Self {
        let mut collection = fontique::Collection::new(fontique::CollectionOptions { shared: false, system_fonts });
        let mut families: Vec<String> =
            collection.family_names().map(str::to_owned).filter(|name| !BUILT_IN.contains(&name.as_str())).collect();
        families.sort_by_key(|name| name.to_lowercase());
        families.dedup();
        // Specks' own come first: they are what is there on every machine.
        families.splice(0..0, BUILT_IN.map(str::to_owned));
        let own = [epaint_default_fonts::UBUNTU_LIGHT, epaint_default_fonts::HACK_REGULAR, epaint_default_fonts::NOTO_EMOJI_REGULAR]
            .map(|data| Arc::new(Face::built_in(data)));
        Self { collection, families, faces: HashMap::new(), loaded: HashMap::new(), others: HashMap::new(), own }
    }

    /// Family names: Specks' own first, then the system's in order.
    pub fn families(&self) -> &[String] {
        &self.families
    }

    fn entries(&mut self, family: &str) -> &[FaceEntry] {
        if !self.faces.contains_key(family) {
            let mut entries: Vec<FaceEntry> = Vec::new();
            if !BUILT_IN.contains(&family)
                && let Some(info) = self.collection.family_by_name(family)
            {
                let mut fonts: Vec<&fontique::FontInfo> = info.fonts().iter().collect();
                // Upright before sloped, light before heavy, as type menus go.
                fonts.sort_by(|a, b| {
                    let key = |f: &fontique::FontInfo| (f.width().ratio(), f.style() != fontique::FontStyle::Normal, f.weight().value());
                    key(a).partial_cmp(&key(b)).unwrap_or(std::cmp::Ordering::Equal)
                });
                for font in fonts {
                    let mut label = face_label(font);
                    // Two fonts the same by these measures are told apart by number.
                    let same = entries.iter().filter(|e| e.label == label || e.label.starts_with(&format!("{label} ("))).count();
                    if same > 0 {
                        label = format!("{label} ({})", same + 1);
                    }
                    entries.push(FaceEntry { label, info: font.clone() });
                }
            }
            self.faces.insert(family.to_owned(), entries);
        }
        &self.faces[family]
    }

    /// What the fonts of a family are called. Specks' own, and a family
    /// that is not there, have the one.
    pub fn faces(&mut self, family: &str) -> Vec<String> {
        let labels: Vec<String> = self.entries(family).iter().map(|e| e.label.clone()).collect();
        if labels.is_empty() { vec![REGULAR.to_owned()] } else { labels }
    }

    /// The face of a family that is nearest to an asked-for one: that
    /// one if the family has it, else its regular or first.
    pub fn nearest_face(&mut self, family: &str, face: &str) -> String {
        let faces = self.faces(family);
        [face, REGULAR].iter().find_map(|want| faces.iter().find(|f| f == want)).unwrap_or(&faces[0]).clone()
    }

    /// The bold face that goes with one, or for a bold one the plain face;
    /// else, without `bold`, the sloped or the upright one. The face
    /// itself if the family has no such thing.
    pub fn other_face(&mut self, family: &str, face: &str, bold: bool) -> String {
        let entries = self.entries(family);
        let Some(now) = entries.iter().find(|e| e.label == face) else { return face.to_owned() };
        let heavy = |e: &FaceEntry| e.info.weight().value() >= 600.0;
        let sloped = |e: &FaceEntry| e.info.style() != fontique::FontStyle::Normal;
        let fits = |e: &&FaceEntry| (heavy(e) != heavy(now)) == bold && (sloped(e) != sloped(now)) != bold;
        let want = if !bold {
            now.info.weight().value()
        } else if heavy(now) {
            400.0
        } else {
            700.0
        };
        let far = |e: &&FaceEntry| {
            ((e.info.width().ratio() - now.info.width().ratio()).abs() * 1000.0 + (e.info.weight().value() - want).abs()) as i32
        };
        entries.iter().filter(fits).min_by_key(far).map_or(face, |e| e.label.as_str()).to_owned()
    }

    /// The font to draw with. One that cannot be found or read is stood
    /// in for by Specks' own.
    pub fn font(&mut self, family: &str, face: &str) -> Arc<Face> {
        if let Some(at) = BUILT_IN.iter().position(|name| *name == family) {
            return self.own[at].clone();
        }
        let key = (family.to_owned(), face.to_owned());
        if !self.loaded.contains_key(&key) {
            let entries = self.entries(family);
            let info = entries.iter().find(|e| e.label == face).or(entries.first()).map(|e| e.info.clone());
            let font = info.and_then(|info| Some(Arc::new(Face::read(&info)?)));
            if font.is_none() {
                log::warn!("cannot read the font {family} {face}");
            }
            self.loaded.insert(key.clone(), font);
        }
        self.loaded[&key].clone().unwrap_or_else(|| self.own[0].clone())
    }

    /// A font that has all the letters of a piece of text: the one asked
    /// for, else one of Specks' own, else what the system has for the
    /// script. If none has them it is the one asked for, with its blank.
    pub fn font_for(&mut self, family: &str, face: &str, letters: &str, script: unicode_script::Script) -> Arc<Face> {
        let first = self.font(family, face);
        // What only says how others join is never missed.
        let seen = |c: &char| {
            !c.is_control()
                && !matches!(*c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{fe00}'..='\u{fe0f}')
        };
        let has_all = |f: &Arc<Face>| letters.chars().filter(seen).all(|c| f.has(c));
        if has_all(&first) {
            return first;
        }
        if let Some(own) = self.own.iter().find(|f| has_all(f)) {
            return own.clone();
        }
        if !self.others.contains_key(&script) {
            let fonts = self.others_for(script);
            self.others.insert(script, fonts);
        }
        self.others[&script].iter().find(|f| has_all(f)).cloned().unwrap_or(first)
    }

    fn others_for(&mut self, script: unicode_script::Script) -> Vec<Arc<Face>> {
        let Ok(script) = fontique::Script::parse(script.short_name()) else { return Vec::new() };
        // The system's usual font first: what it names for a script alone
        // can be a last resort, drawn in squares.
        let mut families: Vec<_> = self.collection.generic_families(fontique::GenericFamily::SansSerif).collect();
        let usual = families.len();
        families.extend(self.collection.fallback_families(fontique::FallbackKey::new(script, None)));
        let plain = |f: &fontique::FontInfo| (f.style() != fontique::FontStyle::Normal, (f.weight().value() - 400.0).abs() as i32);
        let mut out = Vec::new();
        for family in families.into_iter().take(usual.min(6) + 6) {
            let Some(family) = self.collection.family(family) else { continue };
            out.extend(family.fonts().iter().min_by_key(|f| plain(f)).and_then(Face::read).map(Arc::new));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_family_that_is_not_there_falls_back() {
        let mut library = Library::own();
        assert_eq!(library.families(), BUILT_IN.map(str::to_owned));
        assert_eq!(library.faces("Hack"), ["Regular"]);
        assert_eq!(library.faces("No Such Font"), ["Regular"]);
        assert_eq!(library.nearest_face("No Such Font", "Bold"), "Regular");
        assert!(library.font("No Such Font", "Bold").has('a'));
        // A letter the font lacks comes from one that has it.
        let light = library.font(BUILT_IN[0], "Regular");
        assert!(!light.has('☺') && library.font_for(BUILT_IN[0], "Regular", "☺", unicode_script::Script::Common).has('☺'));
    }
}
