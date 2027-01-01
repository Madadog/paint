//! Type: finding the fonts on the system, setting lines of text and
//! painting them into pixels.
//!
//! Letters go one after another, left to right, with the font's own
//! kerning. Nothing is shaped: scripts whose letters join or reorder
//! (Arabic, Devanagari…) and right-to-left text come out as their
//! separate letters would.

use crate::color::Pf;
use crate::tiles::{IRect, TileLayer};
use ab_glyph::{Font, FontArc, FontRef, FontVec, Glyph, OutlineCurve, PxScale, ScaleFont, point};
use eframe::egui::{Vec2, vec2};
use std::cell::RefCell;
use std::collections::HashMap;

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
}

impl Align {
    pub const ALL: [Align; 3] = [Align::Left, Align::Centre, Align::Right];

    pub fn name(self) -> &'static str {
        match self {
            Align::Left => "Left",
            Align::Centre => "Centre",
            Align::Right => "Right",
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
            antialias: true,
            editable: true,
        }
    }
}

const REGULAR: &str = "Regular";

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
    loaded: HashMap<(String, String), Option<FontArc>>,
    /// Specks' own fonts, which stand in for letters a font lacks.
    own: [FontArc; 3],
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
            .map(|data| FontArc::new(FontRef::try_from_slice(data).expect("the fonts Specks is built with are sound")));
        Self { collection, families, faces: HashMap::new(), loaded: HashMap::new(), own }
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

    /// The font to draw with. One that cannot be found or read is stood
    /// in for by Specks' own.
    pub fn font(&mut self, family: &str, face: &str) -> FontArc {
        if let Some(at) = BUILT_IN.iter().position(|name| *name == family) {
            return self.own[at].clone();
        }
        let key = (family.to_owned(), face.to_owned());
        if !self.loaded.contains_key(&key) {
            let entries = self.entries(family);
            let info = entries.iter().find(|e| e.label == face).or(entries.first()).map(|e| e.info.clone());
            let font = info.and_then(|info| {
                let blob = info.load(None)?;
                let font = FontVec::try_from_vec_and_index(blob.data().to_vec(), info.index()).ok()?;
                Some(FontArc::new(font))
            });
            if font.is_none() {
                log::warn!("cannot read the font {family} {face}");
            }
            self.loaded.insert(key.clone(), font);
        }
        self.loaded[&key].clone().unwrap_or_else(|| self.own[0].clone())
    }

    /// The fonts to look for a letter in, in turn: the chosen one, then
    /// Specks' own for what it lacks.
    pub fn chain(&mut self, options: &TextOptions) -> Vec<FontArc> {
        let mut chain = vec![self.font(&options.family, &options.face)];
        chain.extend(self.own.iter().cloned());
        chain
    }
}

/// The scale at which a font's em square is `size` pixels high.
fn scale(font: &FontArc, size: f32) -> PxScale {
    let em = font.units_per_em().filter(|em| *em > 0.0).unwrap_or_else(|| font.height_unscaled());
    PxScale::from(size * font.height_unscaled() / em)
}

/// One letter of set text as an outline.
pub struct Letter {
    /// Where the letter starts on its baseline.
    pub at: Vec2,
    /// How far on the next letter would start.
    pub advance: f32,
    /// Its closed outlines, as offsets from `at`. Where one lies inside
    /// another and runs the other way round, it is a hole.
    pub contours: Vec<Vec<Vec2>>,
}

/// Text set in lines, ready to paint.
pub struct Setting {
    /// Each letter with the font it is in, placed on the canvas.
    glyphs: Vec<(usize, Glyph)>,
    /// Each line's baseline: where it starts, where it ends, how far down.
    pub lines: Vec<(f32, f32, f32)>,
    /// How far the first font's letters rise above the baseline, and
    /// fall below it.
    pub ascent: f32,
    pub descent: f32,
}

/// Set text in lines from `origin`, which is where the first line's
/// baseline starts, has its middle, or ends, as the alignment has it.
pub fn set(chain: &[FontArc], text: &str, options: &TextOptions, origin: Vec2) -> Setting {
    let size = options.size.clamp(*SIZES.start(), *SIZES.end());
    let first = chain[0].as_scaled(scale(&chain[0], size));
    let advance = (first.height() + first.line_gap()) * options.line_height;
    let mut setting = Setting { glyphs: Vec::new(), lines: Vec::new(), ascent: first.ascent(), descent: -first.descent() };
    for (row, line) in text.split('\n').enumerate() {
        let from = setting.glyphs.len();
        let mut x = 0.0_f32;
        let mut end = 0.0_f32;
        let mut before: Option<(usize, ab_glyph::GlyphId)> = None;
        for ch in line.chars() {
            if ch == '\t' {
                x += 4.0 * (first.h_advance(first.glyph_id(' ')) + options.spacing);
                before = None;
                continue;
            }
            if ch.is_control() {
                continue;
            }
            // The first font that has the letter; the chosen one's blank if none has.
            let which = chain.iter().position(|f| f.glyph_id(ch).0 != 0).unwrap_or(0);
            let font = chain[which].as_scaled(scale(&chain[which], size));
            let id = font.glyph_id(ch);
            if let Some((font_before, id_before)) = before
                && font_before == which
            {
                x += font.kern(id_before, id);
            }
            setting.glyphs.push((which, id.with_scale_and_position(font.scale(), point(x, 0.0))));
            x += font.h_advance(id);
            end = x;
            x += options.spacing;
            before = Some((which, id));
        }
        let left = match options.align {
            Align::Left => origin.x,
            Align::Centre => origin.x - end / 2.0,
            Align::Right => origin.x - end,
        };
        let baseline = origin.y + row as f32 * advance;
        for (_, glyph) in &mut setting.glyphs[from..] {
            glyph.position.x += left;
            glyph.position.y = baseline;
            if !options.antialias {
                // Whole pixels keep hard-edged letters evenly spaced.
                glyph.position.x = glyph.position.x.round();
                glyph.position.y = glyph.position.y.round();
            }
        }
        setting.lines.push((left, left + end, baseline));
    }
    setting
}

impl Setting {
    /// The box round the lines, from the top of the tallest letters to
    /// the bottom of the longest tails.
    pub fn frame(&self) -> [f32; 4] {
        let left = self.lines.iter().map(|l| l.0).fold(f32::INFINITY, f32::min);
        let right = self.lines.iter().map(|l| l.1).fold(f32::NEG_INFINITY, f32::max);
        let top = self.lines.first().map_or(0.0, |l| l.2) - self.ascent;
        let bottom = self.lines.last().map_or(0.0, |l| l.2) + self.descent;
        [left, top, right.max(left), bottom]
    }

    /// The letters as outlines made of straight pieces, none further than
    /// `tolerance` from the curve it stands for.
    pub fn letters(&self, chain: &[FontArc], tolerance: f32) -> Vec<Letter> {
        let tolerance = tolerance.max(1e-3);
        let mut letters = Vec::with_capacity(self.glyphs.len());
        for (which, glyph) in &self.glyphs {
            let font = chain[*which].as_scaled(glyph.scale);
            let mut letter =
                Letter { at: vec2(glyph.position.x, glyph.position.y), advance: font.h_advance(glyph.id), contours: Vec::new() };
            // Fonts measure upwards from the baseline, images downwards.
            let (h, v) = (font.h_scale_factor(), font.v_scale_factor());
            let place = |p: ab_glyph::Point| vec2(p.x * h, -p.y * v);
            let mut contour: Vec<Vec2> = Vec::new();
            for curve in chain[*which].outline(glyph.id).map(|o| o.curves).unwrap_or_default() {
                let (from, bend, control, to) = match curve {
                    OutlineCurve::Line(a, b) => (place(a), 0.0, [place(a); 2], place(b)),
                    OutlineCurve::Quad(a, b, c) => {
                        let (a, b, c) = (place(a), place(b), place(c));
                        // The same curve with two control points.
                        ((a), (a - b * 2.0 + c).length() * 2.0 / 3.0, [a + (b - a) * (2.0 / 3.0), c + (b - c) * (2.0 / 3.0)], c)
                    }
                    OutlineCurve::Cubic(a, b, c, d) => {
                        let (a, b, c, d) = (place(a), place(b), place(c), place(d));
                        (a, (a - b * 2.0 + c).length().max((b - c * 2.0 + d).length()), [b, c], d)
                    }
                };
                // A curve that does not start where the last ended starts a new outline.
                if contour.last().is_none_or(|last| (*last - from).length_sq() > 1e-6) {
                    letter.contours.extend((contour.len() > 2).then(|| std::mem::take(&mut contour)));
                    contour.clear();
                    contour.push(from);
                }
                let steps = ((0.75 * bend / tolerance).sqrt().ceil() as usize).clamp(1, 64);
                for k in 1..=steps {
                    let t = k as f32 / steps as f32;
                    let u = 1.0 - t;
                    contour.push(if k == steps {
                        to
                    } else {
                        from * (u * u * u) + control[0] * (3.0 * u * u * t) + control[1] * (3.0 * u * t * t) + to * (t * t * t)
                    });
                }
            }
            letter.contours.extend((contour.len() > 2).then_some(contour));
            for contour in &mut letter.contours {
                // An outline ends where it began: once is enough.
                if contour.len() > 1 && (contour[0] - contour[contour.len() - 1]).length_sq() <= 1e-6 {
                    contour.pop();
                }
            }
            // Fonts of one kind draw their letters clockwise and of another
            // anticlockwise. Turned all one way, letters that overlap add
            // up instead of cutting holes in each other.
            let area = |c: &Vec<Vec2>| (0..c.len()).map(|i| c[i].x * c[(i + 1) % c.len()].y - c[(i + 1) % c.len()].x * c[i].y).sum::<f32>();
            if letter.contours.iter().map(area).sum::<f32>() < 0.0 {
                letter.contours.iter_mut().for_each(|c| c.reverse());
            }
            letters.push(letter);
        }
        letters
    }

    /// Paint the letters in a colour (premultiplied, in the image's own
    /// numbers) onto an empty layer, and say what area they took.
    pub fn paint(&self, chain: &[FontArc], color: Pf, antialias: bool, out: &mut TileLayer) -> IRect {
        let canvas = out.bounds();
        let outlines: Vec<_> = self.glyphs.iter().filter_map(|(which, glyph)| chain[*which].outline_glyph(glyph.clone())).collect();
        let mut area = IRect::EMPTY;
        for outline in &outlines {
            let b = outline.px_bounds();
            area.add(IRect::new(b.min.x.floor() as i32, b.min.y.floor() as i32, b.max.x.ceil() as i32, b.max.y.ceil() as i32));
        }
        let area = area.intersect(canvas);
        if area.is_empty() {
            return area;
        }
        // How much of each pixel is inked. Letters that overlap add up
        // as coats of paint do, not past full.
        let (w, h) = (area.width() as usize, area.height() as usize);
        let mut cover = vec![0.0_f32; w * h];
        for outline in &outlines {
            let b = outline.px_bounds();
            let (left, top) = (b.min.x as i32 - area.x0, b.min.y as i32 - area.y0);
            outline.draw(|gx, gy, c| {
                let (x, y) = (left + gx as i32, top + gy as i32);
                if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h {
                    let c = if antialias { c.clamp(0.0, 1.0) } else { (c >= 0.5) as u8 as f32 };
                    let at = &mut cover[y as usize * w + x as usize];
                    *at += c - *at * c;
                }
            });
        }
        let pixels: Vec<Pf> = cover.iter().map(|c| [color[0] * c, color[1] * c, color[2] * c, color[3] * c]).collect();
        out.write_rect(area, &pixels, canvas);
        out.compact(area);
        area
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::vec2;

    fn inked(layer: &TileLayer, rect: IRect) -> usize {
        (rect.y0..rect.y1).flat_map(|y| (rect.x0..rect.x1).map(move |x| (x, y))).filter(|&(x, y)| layer.get(x, y)[3] > 32768).count()
    }

    #[test]
    fn text_is_set_on_its_baseline_and_painted() {
        let mut library = Library::own();
        assert_eq!(library.families(), BUILT_IN.map(str::to_owned));
        assert_eq!(library.faces("Hack"), ["Regular"]);
        let options = TextOptions { size: 40.0, ..TextOptions::default() };
        let chain = library.chain(&options);
        let setting = set(&chain, "Hxg", &options, vec2(20.0, 100.0));
        assert_eq!(setting.lines.len(), 1);
        let (left, right, baseline) = setting.lines[0];
        assert_eq!((left, baseline), (20.0, 100.0));
        assert!((50.0..110.0).contains(&(right - left)), "three letters at 40 px are {} wide", right - left);

        let mut layer = TileLayer::new(200, 160);
        let area = setting.paint(&chain, [0.0, 0.0, 0.0, 1.0], true, &mut layer);
        assert_eq!(layer.content_bounds(), area);
        // Capitals stand on the baseline and are about 0.7 em tall; the g hangs below it.
        assert!(area.x0 >= 19 && area.x1 <= right.ceil() as i32 + 2, "{area:?}");
        assert!((68..=76).contains(&area.y0) && (106..=114).contains(&area.y1), "{area:?}");
        let h = IRect::new(20, 60, 45, 101);
        assert!(inked(&layer, h) > 150 && inked(&layer, IRect::new(20, 101, 45, 120)) == 0, "the H stops at the baseline");
        // An H has two stems and a bar: ink at mid-height all the way, none in the gaps above it.
        let stems = (20..45).filter(|&x| layer.get(x, 80)[3] > 32768).count();
        assert!((4..=10).contains(&stems), "two thin stems of a light font: {stems}");
        // Edges are smooth, or not at all.
        let soft = |l: &TileLayer| l.to_rgba8().chunks_exact(4).filter(|p| p[3] != 0 && p[3] != 255).count();
        assert!(soft(&layer) > 50);
        let hard = TextOptions { antialias: false, ..options.clone() };
        let mut crisp = TileLayer::new(200, 160);
        set(&chain, "Hxg", &hard, vec2(20.0, 100.0)).paint(&chain, [0.0, 0.0, 0.0, 1.0], false, &mut crisp);
        assert_eq!(soft(&crisp), 0);
        assert!(inked(&crisp, crisp.bounds()) > 300);
    }

    #[test]
    fn lines_align_space_out_and_borrow_letters() {
        let mut library = Library::own();
        let mut options = TextOptions { size: 30.0, family: "Hack".to_owned(), ..TextOptions::default() };
        let chain = library.chain(&options);
        // A fixed-width font: every letter as wide as the next.
        let lines = |options: &TextOptions, text: &str| set(&chain, text, options, vec2(200.0, 50.0)).lines;
        let left = lines(&options, "ab\nabcd\n");
        assert_eq!(left.len(), 3);
        let wide = left[0].1 - left[0].0;
        assert!((left[1].1 - left[1].0 - 2.0 * wide).abs() < 0.01 && left[2].0 == left[2].1);
        assert!(left.iter().all(|l| l.0 == 200.0));
        // Lines are a little over an em apart, and further at one and a half.
        let step = left[1].2 - left[0].2;
        assert!((30.0..45.0).contains(&step) && left[2].2 - left[1].2 == step, "{step}");
        options.line_height = 1.5;
        assert!((lines(&options, "a\nb")[1].2 - 50.0 - 1.5 * step).abs() < 0.01);
        // Centred lines share their middle, right-aligned ones their end.
        options.align = Align::Centre;
        assert!(lines(&options, "ab\nabcd").iter().all(|l| ((l.0 + l.1) / 2.0 - 200.0).abs() < 0.01));
        options.align = Align::Right;
        assert!(lines(&options, "ab\nabcd").iter().all(|l| (l.1 - 200.0).abs() < 0.01));
        // Letter spacing goes between letters, not after the last.
        options.spacing = 10.0;
        let spaced = lines(&options, "ab")[0];
        assert!((spaced.1 - spaced.0 - (wide + 10.0)).abs() < 0.01);
        // A letter the font lacks comes from one that has it, at the same size.
        let options = TextOptions { size: 40.0, ..TextOptions::default() };
        let chain = library.chain(&options);
        assert_eq!(chain[0].glyph_id('☺').0, 0, "the test wants a letter Ubuntu Light lacks");
        let setting = set(&chain, "☺", &options, vec2(10.0, 60.0));
        let mut layer = TileLayer::new(100, 100);
        let area = setting.paint(&chain, [1.0, 0.0, 0.0, 1.0], true, &mut layer);
        assert!(area.width() > 20 && area.height() > 20, "a face, not a blank box: {area:?}");
        // Off the canvas nothing is painted, and nothing goes wrong.
        let mut layer = TileLayer::new(100, 100);
        assert!(set(&chain, "away", &options, vec2(500.0, -300.0)).paint(&chain, [1.0; 4], true, &mut layer).is_empty());
        assert!(layer.is_blank());
    }

    #[test]
    fn letters_have_outlines_that_match_their_painted_shapes() {
        let options = TextOptions { size: 120.0, ..TextOptions::default() };
        let chain = with_fonts(|library| library.chain(&options));
        let setting = set(&chain, "oB", &options, vec2(20.0, 150.0));
        let letters = setting.letters(&chain, 0.05);
        assert_eq!(letters.len(), 2);
        // An o is a ring: an outline and a hole. A B has two holes.
        assert_eq!((letters[0].contours.len(), letters[1].contours.len()), (2, 3));
        assert_eq!(letters[0].at, vec2(20.0, 150.0));
        assert!(
            letters[1].at.x > 60.0 && (letters[0].advance - (letters[1].at.x - 20.0)).abs() < 2.0,
            "kerning aside, one follows the other"
        );
        // The area the outlines enclose, holes taken off, is the ink the font's own painter lays.
        let area = |contour: &Vec<Vec2>| {
            (0..contour.len())
                .map(|i| contour[i].x * contour[(i + 1) % contour.len()].y - contour[(i + 1) % contour.len()].x * contour[i].y)
                .sum::<f32>()
                / 2.0
        };
        let enclosed: f32 = letters.iter().flat_map(|l| &l.contours).map(area).sum::<f32>().abs();
        let mut layer = TileLayer::new(260, 200);
        setting.paint(&chain, [0.0, 0.0, 0.0, 1.0], true, &mut layer);
        let inked: f32 = layer.to_rgba8().chunks_exact(4).map(|p| p[3] as f32 / 255.0).sum();
        assert!((enclosed - inked).abs() < inked * 0.01, "outlines enclose {enclosed}, the painter inks {inked}");
        // Letters rise above the baseline: upwards is the smaller y.
        let top = letters[1].contours.iter().flatten().map(|p| p.y).fold(f32::INFINITY, f32::min);
        assert!((-95.0..-75.0).contains(&top), "{top}");
        // Blanks have no outline but take their room.
        let blank = set(&chain, " ", &options, vec2(0.0, 0.0)).letters(&chain, 0.05);
        assert!(blank[0].contours.is_empty() && blank[0].advance > 10.0);
    }

    #[test]
    fn a_family_that_is_not_there_falls_back() {
        let mut library = Library::own();
        assert_eq!(library.faces("No Such Font"), ["Regular"]);
        assert_eq!(library.nearest_face("No Such Font", "Bold"), "Regular");
        let options = TextOptions { family: "No Such Font".to_owned(), face: "Bold".to_owned(), ..TextOptions::default() };
        let chain = library.chain(&options);
        assert!(chain[0].glyph_id('a').0 != 0);
    }
}
