//! Type: what a text says ([`words`]), finding the fonts on the system,
//! and setting lines of text ([`layout`]).

mod glyphs;
pub mod hyphens;
pub mod layout;
pub mod words;

pub use layout::{Letter, Setting, set};
pub use words::{Look, Words};

use crate::vector::{Affine, Swatch};
use harfrust::font::glyph::bitmap::BitmapSource;
use harfrust::font::name::Name;
use harfrust::{Font, GlyphId, Tag};
use read_fonts::TableProvider;
use read_fonts::types::NameId;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use unicode_script::Script;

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
    /// What of a font that slides is set otherwise than its face has it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub axes: Vec<(String, f32)>,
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
    /// The lines run down, the first at the right. Text along a path keeps
    /// to the path.
    pub vertical: bool,
    /// The language by whose rules words are divided where lines are
    /// wrapped, if they are: see [`hyphens::LANGUAGES`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hyphens: Option<String>,
    /// What goes round the text, in a comic.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub balloon: Option<Box<crate::vector::balloon::Balloon>>,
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
            axes: Vec::new(),
            size: 48.0,
            align: Align::Left,
            line_height: 1.0,
            spacing: 0.0,
            underline: false,
            strike: false,
            antialias: true,
            vertical: false,
            hyphens: None,
            balloon: None,
            editable: true,
        }
    }
}

impl TextOptions {
    /// What of these goes for each letter by itself.
    pub fn look(&self) -> Look {
        let Self { size, spacing, underline, strike, .. } = *self;
        let (family, face, axes) = (self.family.clone(), self.face.clone(), self.axes.clone());
        Look { family, face, axes, size, spacing, underline, strike, color: None }
    }

    pub fn set_look(&mut self, look: &Look) {
        (self.family, self.face, self.axes) = (look.family.clone(), look.face.clone(), look.axes.clone());
        (self.size, self.spacing, self.underline, self.strike) = (look.size, look.spacing, look.underline, look.strike);
    }
}

const REGULAR: &str = "Regular";

type Pictures = HashMap<(u32, u32), Option<Arc<Pictured>>>;

/// A font to set text in.
pub struct Face {
    pub font: Font,
    /// It has letters in colours of their own.
    pub colour: bool,
    /// Those that were wanted lately, by the shape and how large it was.
    pictures: Mutex<Pictures>,
}

/// A letter in colours of its own, and where its pixels belong about the
/// start of the letter, as parts of its size.
pub struct Pictured {
    pub picture: Arc<Swatch>,
    pub map: Affine,
}

impl Face {
    fn new(font: Font) -> Self {
        let kept = font.bitmap_strikes().source().is_some_and(|s| matches!(s, BitmapSource::Sbix | BitmapSource::Cbdt));
        let colour = kept || !font.color_glyphs().is_empty();
        Self { font, colour, pictures: Mutex::default() }
    }

    fn built_in(data: &'static [u8]) -> Self {
        Self::new(Font::new(data, 0).expect("the fonts Specks is built with are sound"))
    }

    pub fn has(&self, c: char) -> bool {
        self.font.charmap().map_unicode(c).is_some_and(|g| g.to_u32() != 0)
    }

    /// The picture a letter has in this font, if it has one, good for
    /// letters so and so many pixels high.
    fn picture(&self, glyph: GlyphId, size: f32) -> Option<Arc<Pictured>> {
        if !self.colour {
            return None;
        }
        let size = (size.clamp(32.0, 1024.0) as u32).next_power_of_two();
        let mut known = self.pictures.lock().unwrap_or_else(|e| e.into_inner());
        known
            .entry((glyph.to_u32(), size))
            .or_insert_with(|| {
                let (picture, map) = glyphs::picture(&self.font, glyph, size as f32)?;
                Some(Arc::new(Pictured { picture: Arc::new(Swatch::of(&picture).ok()?), map }))
            })
            .clone()
    }
}

/// Something of a font that slides, such as its weight: what it is called,
/// how far it goes, and where a face has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Axis {
    pub tag: String,
    pub name: String,
    pub least: f32,
    pub most: f32,
    pub usual: f32,
}

/// One font of a family and where it is kept.
struct FaceEntry {
    label: String,
    info: fontique::FontInfo,
    /// Where it is among those that one file holds all of.
    at: Vec<(Tag, f32)>,
    weight: f32,
    width: f32,
    sloped: bool,
}

/// The fonts there are to set text in: the system's, and Specks' own.
pub struct Library {
    collection: fontique::Collection,
    families: Vec<String>,
    faces: HashMap<String, Vec<FaceEntry>>,
    /// By the family, the face, and what is set otherwise.
    loaded: HashMap<(String, String, String), Option<Arc<Face>>>,
    /// What the system has for scripts the other fonts lack.
    others: HashMap<Script, Vec<Arc<Face>>>,
    /// The system's fonts of emoji in colour, once they were asked for.
    emoji: Option<Vec<Arc<Face>>>,
    /// Families by what their fonts are called in other programs' files,
    /// once that was asked for.
    named: Option<HashMap<String, String>>,
    /// Specks' own fonts, which stand in for letters a font lacks.
    own: [Arc<Face>; 3],
}

fn read(info: &fontique::FontInfo) -> Option<Font> {
    Font::new(info.load(None)?.data().to_vec(), info.index())
}

fn words_of(name: Option<Name<'_>>) -> Option<String> {
    let text: String = name?.english_or_first()?.name().chars().collect();
    Some(text.trim().to_owned()).filter(|t| !t.is_empty())
}

/// What a letter wants to be shown as: a picture, for emoji that are not
/// followed by a sign that asks for a plain one.
fn wants_colour(letter: &str) -> bool {
    let plain = [
        0x231a..=0x231b_u32,
        0x23e9..=0x23ec,
        0x23f0..=0x23f0,
        0x23f3..=0x23f3,
        0x25fd..=0x25fe,
        0x2614..=0x2615,
        0x2648..=0x2653,
        0x267f..=0x267f,
        0x2693..=0x2693,
        0x26a1..=0x26a1,
        0x26aa..=0x26ab,
        0x26bd..=0x26be,
        0x26c4..=0x26c5,
        0x26ce..=0x26ce,
        0x26d4..=0x26d4,
        0x26ea..=0x26ea,
        0x26f2..=0x26f3,
        0x26f5..=0x26f5,
        0x26fa..=0x26fa,
        0x26fd..=0x26fd,
        0x2705..=0x2705,
        0x270a..=0x270b,
        0x2728..=0x2728,
        0x274c..=0x274c,
        0x274e..=0x274e,
        0x2753..=0x2755,
        0x2757..=0x2757,
        0x2795..=0x2797,
        0x27b0..=0x27b0,
        0x27bf..=0x27bf,
        0x2b1b..=0x2b1c,
        0x2b50..=0x2b50,
        0x2b55..=0x2b55,
        0x1f000..=0x1faff,
    ];
    !letter.contains('\u{fe0e}')
        && (letter.contains('\u{fe0f}') || letter.chars().next().is_some_and(|c| plain.iter().any(|r| r.contains(&(c as u32)))))
}

/// What a font of a family is called, from its weight, width and slope.
fn face_label(info: &fontique::FontInfo, weight: f32) -> String {
    let weight = match weight.round() as i32 {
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

const WEIGHT: Tag = Tag::new(b"wght");
const WIDTH: Tag = Tag::new(b"wdth");
const WEIGHT_OR_SLOPE: [Tag; 4] = [WEIGHT, Tag::new(b"slnt"), Tag::new(b"ital"), Tag::new(b"CRSV")];

/// The faces one font of the system is. One that slides is all those its
/// maker gave names to, or else the usual weights.
fn entries_of(info: &fontique::FontInfo) -> Vec<FaceEntry> {
    let (weight, width, sloped) = (info.weight().value(), info.width().ratio(), info.style() != fontique::FontStyle::Normal);
    let plain =
        |weight: f32, at: Vec<(Tag, f32)>| FaceEntry { label: face_label(info, weight), info: info.clone(), at, weight, width, sloped };
    if info.axes().is_empty() {
        return vec![plain(weight, Vec::new())];
    }
    let Some(font) = read(info) else { return vec![plain(weight, Vec::new())] };
    let names = font.names();
    let mut out: Vec<FaceEntry> = Vec::new();
    for named in font.named_instances().iter() {
        let at: Vec<(Tag, f32)> = named.variations().map(|v| (v.tag, v.value)).collect();
        let Some(label) = words_of(names.get(named.subfamily_name())) else { continue };
        let of = |tag: Tag| at.iter().find(|(t, _)| *t == tag).map(|p| p.1);
        let leans = of(WEIGHT_OR_SLOPE[1]).is_some_and(|v| v != 0.0) || of(WEIGHT_OR_SLOPE[2]).is_some_and(|v| v > 0.0);
        let (weight, width) = (of(WEIGHT).unwrap_or(weight), of(WIDTH).map_or(width, |w| w / 100.0));
        out.push(FaceEntry { label, info: info.clone(), at, weight, width, sloped: sloped || leans });
    }
    if out.is_empty()
        && let Some(axis) = font.axes().get_by_tag(WEIGHT)
    {
        let usual = (1..=9).map(|w| w as f32 * 100.0).filter(|w| (axis.min_value()..=axis.max_value()).contains(w));
        out.extend(usual.map(|w| plain(w, vec![(WEIGHT, w)])));
    }
    if out.is_empty() {
        out.push(plain(weight, Vec::new()));
    }
    out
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
        Self { collection, families, faces: HashMap::new(), loaded: HashMap::new(), others: HashMap::new(), emoji: None, named: None, own }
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
                let mut seen = Vec::new();
                for font in fonts {
                    // All that one file holds are told of once.
                    let file = match &font.source().kind {
                        fontique::SourceKind::Path(path) => Some((path.to_path_buf(), font.index())),
                        _ => None,
                    };
                    if !font.axes().is_empty() && file.is_some() && seen.contains(&file) {
                        continue;
                    }
                    seen.push(file);
                    for mut entry in entries_of(font) {
                        // Two fonts the same by these measures are told apart by number.
                        let label = &entry.label;
                        let same = entries.iter().filter(|e| e.label == *label || e.label.starts_with(&format!("{label} ("))).count();
                        if same > 0 {
                            entry.label = format!("{label} ({})", same + 1);
                        }
                        entries.push(entry);
                    }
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
        let heavy = |e: &FaceEntry| e.weight >= 600.0;
        let fits = |e: &&FaceEntry| (heavy(e) != heavy(now)) == bold && (e.sloped != now.sloped) != bold;
        let want = if !bold {
            now.weight
        } else if heavy(now) {
            400.0
        } else {
            700.0
        };
        // And most like it in all else that slides.
        let unlike = |e: &FaceEntry| {
            let moved = |(tag, v): &(Tag, f32)| !WEIGHT_OR_SLOPE.contains(tag) && now.at.iter().any(|(t, w)| t == tag && w != v);
            e.at.iter().filter(|a| moved(a)).count() as f32
        };
        let far = |e: &&FaceEntry| ((e.width - now.width).abs() * 1000.0 + (e.weight - want).abs() + unlike(e) * 2000.0) as i32;
        entries.iter().filter(fits).min_by_key(far).map_or(face, |e| e.label.as_str()).to_owned()
    }

    /// How high the lines of a look are, and how far apart its font wants them.
    pub fn line_of(&mut self, look: &Look) -> layout::Measure {
        layout::measure(self, look, 1.0)
    }

    /// What one of the system's fonts calls itself where other programs write
    /// down which font it was: "DejaVuSans-Bold".
    fn postscript_of(entry: &FaceEntry) -> Option<String> {
        let font = read(&entry.info)?;
        let names = font.names();
        if entry.at.is_empty() {
            return words_of(names.get(NameId::POSTSCRIPT_NAME));
        }
        let whole = [NameId::VARIATIONS_POSTSCRIPT_NAME_PREFIX, NameId::TYPOGRAPHIC_FAMILY_NAME, NameId::FAMILY_NAME];
        let family = whole.into_iter().find_map(|id| words_of(names.get(id)))?;
        Some(format!("{}-{}", family.replace(' ', ""), entry.label.replace(' ', "")))
    }

    /// That name for a look. One whose font is not there keeps its own.
    pub fn postscript(&mut self, look: &Look) -> String {
        if let Some(at) = BUILT_IN.iter().position(|name| *name == look.family) {
            return ["Ubuntu-Light", "Hack-Regular"][at].to_owned();
        }
        let entries = self.entries(&look.family);
        let entry = entries.iter().find(|e| e.label == look.face).or(entries.first());
        entry.and_then(Self::postscript_of).unwrap_or_else(|| look.family.replace(' ', ""))
    }

    /// The family and the face that are called that.
    pub fn by_postscript(&mut self, name: &str) -> Option<(String, String)> {
        let plain = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
        let (before, after) = name.split_once('-').unwrap_or((name, ""));
        let mut families: Vec<String> = self.families.iter().filter(|f| plain(f) == plain(before)).cloned().collect();
        let built_in = ["Ubuntu-Light", "Hack-Regular"].iter().position(|n| *n == name).map(|at| BUILT_IN[at].to_owned());
        if families.is_empty() {
            families.extend(built_in.or_else(|| self.named().get(name).cloned()));
        }
        for family in &families {
            if BUILT_IN.contains(&family.as_str()) {
                return Some((family.clone(), REGULAR.to_owned()));
            }
            if let Some(e) = self.entries(family).iter().find(|e| Self::postscript_of(e).as_deref() == Some(name)) {
                return Some((family.clone(), e.label.clone()));
            }
        }
        // Not all that say "Bold" or "Roman" do so in the same words.
        let family = families.into_iter().next()?;
        let want = match plain(after).as_str() {
            "" | "roman" | "book" | "normal" => plain(REGULAR),
            other => other.replace("oblique", "italic"),
        };
        let found = self.entries(&family).iter().find(|e| plain(&e.label).replace("oblique", "italic") == want);
        found.map(|e| e.label.clone()).map(|face| (family, face))
    }

    /// The family that the system has for text of no font in particular, with
    /// letters of one width or of their own. Specks' own if it says none.
    pub fn usual(&mut self, even: bool) -> String {
        let kind = if even { fontique::GenericFamily::Monospace } else { fontique::GenericFamily::SansSerif };
        let families: Vec<_> = self.collection.generic_families(kind).collect();
        let name = families.into_iter().find_map(|id| self.collection.family_name(id).map(str::to_owned));
        name.filter(|n| self.families.contains(n)).unwrap_or_else(|| BUILT_IN[even as usize].to_owned())
    }

    /// The family and the face of a name that is both, such as "DejaVu Sans
    /// Bold". Nothing if the family is not there; its nearest face if only
    /// that is not.
    pub fn by_name(&mut self, name: &str) -> Option<(String, String)> {
        let plain = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase().replace("oblique", "italic");
        let words: Vec<&str> = name.split_whitespace().collect();
        // A family can itself end in what sounds like a face.
        (1..=words.len()).rev().find_map(|n| {
            let (family, rest) = (words[..n].join(" ").to_lowercase(), plain(&words[n..].concat()));
            let family = self.families.iter().find(|f| f.to_lowercase() == family)?.clone();
            let faces = self.faces(&family);
            let face = faces.iter().find(|f| plain(f) == rest).cloned();
            Some((face.unwrap_or_else(|| self.nearest_face(&family, REGULAR)), family)).map(|(face, family)| (family, face))
        })
    }

    /// The families of all fonts by what the fonts call themselves. To find
    /// out takes a moment, and is rarely needed.
    fn named(&mut self) -> &HashMap<String, String> {
        if self.named.is_none() {
            let mut named = HashMap::new();
            for family in self.families.clone() {
                let Some(info) = self.collection.family_by_name(&family) else { continue };
                for font in info.fonts() {
                    let Some(data) = font.load(None) else { continue };
                    let Ok(font) = read_fonts::FontRef::from_index(data.data(), font.index()) else { continue };
                    let Ok(names) = font.name() else { continue };
                    let own = names.name_record().iter().filter(|r| r.name_id() == NameId::POSTSCRIPT_NAME);
                    for name in own.filter_map(|r| r.string(names.string_data()).ok()) {
                        named.entry(name.to_string()).or_insert_with(|| family.clone());
                    }
                }
            }
            self.named = Some(named);
        }
        self.named.get_or_insert_default()
    }

    /// What of a face slides. Nothing, for most.
    pub fn axes(&mut self, family: &str, face: &str) -> Vec<Axis> {
        let at = match self.entries(family) {
            [] => return Vec::new(),
            entries => entries.iter().find(|e| e.label == face).unwrap_or(&entries[0]),
        };
        if at.info.axes().is_empty() {
            return Vec::new();
        }
        let at = at.at.clone();
        let whole = self.font(&Look { family: family.to_owned(), face: face.to_owned(), ..Look::default() });
        let names = whole.font.names();
        let told = |a: harfrust::font::variation::Axis| {
            let tag = a.tag().to_string();
            let name = words_of(names.get(a.name())).unwrap_or_else(|| tag.clone());
            let usual = at.iter().find(|(t, _)| *t == a.tag()).map_or(a.default_value(), |p| p.1);
            Axis { tag, name, least: a.min_value(), most: a.max_value(), usual }
        };
        whole.font.axes().iter().filter(|a| !a.is_hidden() && a.min_value() < a.max_value()).map(told).collect()
    }

    /// The font to draw with. One that cannot be found or read is stood
    /// in for by Specks' own.
    pub fn font(&mut self, look: &Look) -> Arc<Face> {
        let Look { family, face, axes, .. } = look;
        if let Some(at) = BUILT_IN.iter().position(|name| name == family) {
            return self.own[at].clone();
        }
        let set: String = axes.iter().map(|(tag, v)| format!("{tag}={v} ")).collect();
        let key = (family.clone(), face.clone(), set);
        if !self.loaded.contains_key(&key) {
            let entries = self.entries(family);
            let entry = entries.iter().find(|e| e.label == *face).or(entries.first());
            let font = entry.and_then(|entry| {
                let font = read(&entry.info)?;
                let own = axes.iter().filter_map(|(tag, v)| Some((tag.parse::<Tag>().ok()?, *v)));
                let at: Vec<(Tag, f32)> = entry.at.iter().copied().chain(own).collect();
                // The last that is said of an axis counts.
                Some(if at.is_empty() { font } else { font.instance_builder().variations(at).build() })
            });
            if font.is_none() {
                log::warn!("cannot read the font {family} {face}");
            }
            // Not every place a slider passed through is worth keeping.
            if self.loaded.len() > 100 {
                self.loaded.clear();
            }
            self.loaded.insert(key.clone(), font.map(|f| Arc::new(Face::new(f))));
        }
        self.loaded[&key].clone().unwrap_or_else(|| self.own[0].clone())
    }

    /// A font that has all the letters of a piece of text: the one asked
    /// for, else one of Specks' own, else what the system has for the
    /// script. If none has them it is the one asked for, with its blank.
    /// Emoji come from a font that has them in colour, if there is one.
    pub fn font_for(&mut self, look: &Look, letters: &str, script: Script) -> Arc<Face> {
        let first = self.font(look);
        // What only says how others join is never missed.
        let seen = |c: &char| {
            !c.is_control()
                && !matches!(
                    *c,
                    '\u{ad}'
                        | '\u{200b}'..='\u{200f}'
                        | '\u{2028}'..='\u{202e}'
                        | '\u{2060}'..='\u{2069}'
                        | '\u{fe00}'..='\u{fe0f}'
                        | '\u{e0020}'..='\u{e007f}'
                )
        };
        let has_all = |f: &Arc<Face>| letters.chars().filter(seen).all(|c| f.has(c));
        if wants_colour(letters) && !(first.colour && has_all(&first)) {
            if self.emoji.is_none() {
                self.emoji = Some(self.emoji_fonts());
            }
            if let Some(font) = self.emoji.iter().flatten().find(|f| has_all(f)) {
                return font.clone();
            }
        }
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
        match self.others[&script].iter().find(|f| has_all(f)).cloned() {
            Some(font) => font,
            // Of the Chinese letters a Japanese font has only the usual ones.
            None if script == Script::Hiragana => self.font_for(look, letters, Script::Han),
            None => first,
        }
    }

    fn emoji_fonts(&mut self) -> Vec<Arc<Face>> {
        let families: Vec<_> = self.collection.generic_families(fontique::GenericFamily::Emoji).take(4).collect();
        let mut named: Vec<String> = Vec::new();
        for family in families {
            named.extend(self.collection.family(family).map(|f| f.name().to_owned()));
        }
        // Those that systems come with, if nothing is said of them.
        named.extend(["Noto Color Emoji", "Apple Color Emoji", "Segoe UI Emoji", "Twemoji Mozilla"].map(str::to_owned));
        let mut out = Vec::new();
        for name in named {
            let Some(family) = self.collection.family_by_name(&name) else { continue };
            let face = family.fonts().first().and_then(read).map(|f| Arc::new(Face::new(f)));
            out.extend(face.filter(|f| f.colour));
        }
        out
    }

    fn others_for(&mut self, script: Script) -> Vec<Arc<Face>> {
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
            out.extend(family.fonts().iter().min_by_key(|f| plain(f)).and_then(read).map(|f| Arc::new(Face::new(f))));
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
        let look = |family: &str| Look { family: family.to_owned(), ..Look::default() };
        assert!(library.font(&look("No Such Font")).has('a') && library.axes("No Such Font", "Bold").is_empty());
        // A letter the font lacks comes from one that has it.
        let light = library.font(&look(BUILT_IN[0]));
        assert!(!light.has('☺') && library.font_for(&look(BUILT_IN[0]), "☺", Script::Common).has('☺'));
    }
}
