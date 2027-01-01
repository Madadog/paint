//! Setting text: which letters go where.
//!
//! A text goes line break by line break. Each of those parts is split where
//! its look, its script, its direction or its font changes; the font then
//! says which of its shapes stand for the letters, joined and placed as the
//! script wants them. What comes of it is cut into lines where they have to
//! be wrapped, and each line put in the order it is read in.

use super::words::{Look, Words};
use super::{Align, Face, Library, SIZES, TextOptions, glyphs, hyphens};
use crate::vector::{Affine, Pattern};
use eframe::egui::{Vec2, vec2};
use harfrust::{Buffer, Direction, Feature, GlyphId, ShapeOptions, ShaperFont, Tag};
use std::ops::Range;
use std::sync::Arc;
use unicode_linebreak::BreakOpportunity;
use unicode_script::{Script, UnicodeScript};
use unicode_segmentation::UnicodeSegmentation;
use unicode_vo::{Orientation, char_orientation};

/// Lines that run down are set as if they ran across, and turned a quarter
/// to the right. This is where a place among them comes to lie.
pub fn turned(p: Vec2) -> Vec2 {
    vec2(-p.y, p.x)
}

/// One of a font's shapes, and where it goes from the start of its piece.
#[derive(Clone, Copy)]
struct Glyph {
    id: GlyphId,
    at: Vec2,
}

/// How large one of a font's units is at a size.
fn unit(font: &Face, size: f32) -> f32 {
    size.clamp(*SIZES.start(), *SIZES.end()) / font.font.units_per_em().max(1) as f32
}

/// One letter of set text as an outline, or as many of them as are one
/// shape.
pub struct Letter {
    /// Where the letter starts on its baseline.
    pub at: Vec2,
    /// How much room it takes along the line.
    pub advance: f32,
    /// Its closed outlines, as offsets from `at`. Where one lies inside
    /// another and runs the other way round, it is a hole.
    pub contours: Vec<Vec<Vec2>>,
    /// Its own colour, if it has one.
    pub color: Option<[f32; 4]>,
    /// The pictures it is, if its font has it in colours of its own: each
    /// fills an outline, and lies as far from `at`.
    pub pictures: Vec<(Vec<Vec2>, Pattern)>,
}

/// The letters that cannot be told apart once they are set: mostly one.
struct Piece {
    /// What of the text they are, in bytes.
    from: usize,
    to: usize,
    /// Which shapes of a font, each as far from the piece's start as its
    /// position says.
    font: Option<Arc<Face>>,
    glyphs: Vec<Glyph>,
    look: usize,
    /// How deep it is in text of the other direction: odd runs to the left.
    level: u8,
    /// Where it starts, left to right, and how much room it takes.
    x: f32,
    advance: f32,
    /// The room after it that only counts if something follows.
    gap: f32,
    blank: bool,
    /// It stands upright in a line that runs down. Its shapes' places are
    /// then as they are seen, from the middle of the line.
    upright: bool,
}

/// One line of set text.
pub struct Line {
    /// The baseline: where it starts, where it ends, how far down.
    pub left: f32,
    pub right: f32,
    pub baseline: f32,
    /// How far the letters rise above it and fall below it.
    pub ascent: f32,
    pub descent: f32,
    /// What of the text it has, without the line break.
    pub from: usize,
    pub to: usize,
    /// It is read from right to left.
    pub leftward: bool,
    /// It goes on in the next because there was no more room.
    wrapped: bool,
    pieces: Range<usize>,
}

/// Text set in lines, ready to draw.
pub struct Setting {
    pieces: Vec<Piece>,
    looks: Vec<Look>,
    pub lines: Vec<Line>,
    smooth: bool,
    vertical: bool,
}

/// Where the caret stands: how far along, and the line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Caret {
    pub x: f32,
    pub line: usize,
}

/// How far the letters of a look rise and fall, and how far its lines are
/// apart.
pub struct Measure {
    pub ascent: f32,
    pub descent: f32,
    pub advance: f32,
    tab: f32,
}

pub fn measure(library: &mut Library, look: &Look, line_height: f32) -> Measure {
    let face = library.font(look);
    let (font, unit) = (&face.font, unit(&face, look.size));
    let line = font.metrics().h_line().unwrap_or_default();
    let [up, down, gap] = [line.ascender, line.descender, line.line_gap].map(|v| v.to_f32() * unit);
    let blank = font.charmap().map_unicode(' ').unwrap_or_default();
    Measure {
        ascent: up,
        descent: -down,
        advance: (up - down + gap) * line_height,
        tab: 4.0 * (font.glyph_metrics().h_advance(blank) * unit + look.spacing),
    }
}

impl Piece {
    /// One with nothing to be seen.
    fn blank(from: usize, to: usize, look: usize, level: u8) -> Piece {
        let (font, glyphs) = (None, Vec::new());
        Piece { from, to, font, glyphs, look, level, x: 0.0, advance: 0.0, gap: 0.0, blank: true, upright: false }
    }
}

/// Scripts whose letters join, which room between them would tear apart.
fn joins(script: Script) -> bool {
    use Script::*;
    matches!(
        script,
        Arabic
            | Syriac
            | Mongolian
            | Nko
            | Mandaic
            | Manichaean
            | Psalter_Pahlavi
            | Adlam
            | Hanifi_Rohingya
            | Devanagari
            | Bengali
            | Gurmukhi
    )
}

/// What a stretch of text has in common that is shaped at one go.
#[derive(Clone)]
struct Run {
    range: Range<usize>,
    font: Arc<Face>,
    look: usize,
    script: Script,
    level: u8,
    upright: bool,
}

impl Run {
    fn goes_on(&self, next: &Run) -> bool {
        let same = (self.look, self.script, self.level, self.upright) == (next.look, next.script, next.level, next.upright);
        same && Arc::ptr_eq(&self.font, &next.font)
    }
}

/// Whether a letter stands upright in a line that runs down.
fn stands(letter: &str, font: &Face) -> bool {
    let Some(c) = letter.chars().next() else { return false };
    match char_orientation(c) {
        Orientation::Upright | Orientation::TransformedOrUpright => true,
        Orientation::Rotated => false,
        // Brackets and the like do if the font has others for such lines;
        // else they are turned with the line.
        Orientation::TransformedOrRotated => {
            let mut buffer = Buffer::new();
            buffer.push_str(letter);
            buffer.set_direction(Direction::TopToBottom);
            buffer.guess_segment_properties();
            harfrust::shape(&ShaperFont::new(&font.font), &mut buffer, ShapeOptions::new()).is_ok()
                && buffer
                    .glyph_infos()
                    .first()
                    .is_some_and(|g| font.font.charmap().map_unicode(c).is_none_or(|own| own.to_u32() != g.glyph_id))
        }
    }
}

/// Work out the shapes for one stretch of text of a single look, script,
/// direction and font.
fn shape(text: &str, run: &Run, look: &Look, out: &mut Vec<Piece>) {
    let Run { range, font, script, level, upright, .. } = run.clone();
    let mut buffer = Buffer::new();
    buffer.set_pre_context(&text[..range.start]);
    buffer.push_str(&text[range.clone()]);
    buffer.set_post_context(&text[range.end..]);
    buffer.set_direction(match level % 2 {
        _ if upright => Direction::TopToBottom,
        1 => Direction::RightToLeft,
        _ => Direction::LeftToRight,
    });
    buffer.set_script(script.short_name().parse().ok());
    buffer.guess_segment_properties();
    // Letters drawn as one could not be set apart.
    let apart = look.spacing != 0.0 && !joins(script);
    let features = if apart { [b"liga", b"clig"].map(|t| Feature::new(Tag::new(t), 0, ..)).to_vec() } else { Vec::new() };
    let unit = unit(&font, look.size);
    let shaper = ShaperFont::new(&font.font);
    if let Err(e) = harfrust::shape(&shaper, &mut buffer, ShapeOptions::new().features(&features)) {
        log::warn!("a text cannot be set: {e:?}");
        return;
    }
    let first = out.len();
    let mut x = 0.0;
    for (info, at) in buffer.glyph_infos().iter().zip(buffer.glyph_positions()) {
        let from = range.start + info.cluster as usize;
        if out.len() == first || out.last().is_some_and(|p| p.from != from) {
            let gap = if apart { look.spacing } else { 0.0 };
            out.push(Piece { font: Some(font.clone()), gap, upright, ..Piece::blank(from, 0, run.look, level) });
            x = 0.0;
        }
        let Some(piece) = out.last_mut() else { return };
        let mut by = vec2(at.x_offset as f32, -at.y_offset as f32) * unit;
        let id = GlyphId::new(info.glyph_id);
        let mut down = -at.y_advance as f32 * unit;
        // Some fonts have tables for such lines that say letters take no
        // room in them, or hang far below where they start. Those get a
        // square, as they have across.
        let across = font.font.glyph_metrics().h_advance(id) * unit;
        let odd = down <= 0.0 || !(0.6..=1.2).contains(&(by.y / look.size));
        if upright && odd && across > look.size * 0.5 {
            (by, down) = (vec2(-across * 0.5, look.size * 0.88), look.size);
        }
        piece.glyphs.push(Glyph { id, at: by + if upright { vec2(0.0, x) } else { vec2(x, 0.0) } });
        x += if upright { down } else { at.x_advance as f32 * unit };
        piece.advance = x;
    }
    // They come as they stand, left to right; here they go as they are read.
    out[first..].sort_by_key(|p| p.from);
    let mut end = range.end;
    for piece in out[first..].iter_mut().rev() {
        piece.to = end;
        end = piece.from;
        piece.blank = text[piece.from..piece.to].chars().all(char::is_whitespace);
    }
}

/// Shape a part of the text that has no line break in it. `start` is where
/// it starts in the whole.
fn shape_part(
    library: &mut Library,
    text: &str,
    start: usize,
    looks: &[(Range<usize>, usize)],
    all: &[Look],
    tabs: &[f32],
    way: Way,
) -> (Vec<Piece>, u8) {
    let bidi = unicode_bidi::BidiInfo::new(text, None);
    let base = bidi.paragraphs.first().map_or(0, |p| p.level.number());
    let mut pieces = Vec::new();
    // What is gathered so far to be shaped at one go.
    let mut open: Option<Run> = None;
    let mut script = Script::Common;
    // Blanks and signs before the first letter go with that one.
    let real = |c: char| Some(c.script()).filter(|s| !matches!(s, Script::Common | Script::Inherited | Script::Unknown));
    if let Some(first) = text.chars().find_map(real) {
        script = first;
    }
    for (i, letter) in text.grapheme_indices(true) {
        script = letter.chars().find_map(real).unwrap_or(script);
        let level = bidi.levels[i].number();
        let look = looks.iter().find(|(r, _)| r.contains(&(start + i))).map_or(0, |l| l.1);
        let end = i + letter.len();
        let silent = letter.chars().all(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'));
        if silent {
            if let Some(run) = open.take() {
                shape(text, &run, &all[run.look], &mut pieces);
            }
            let (advance, level) = if letter == "\t" { (tabs[look], base) } else { (0.0, level) };
            pieces.push(Piece { advance, ..Piece::blank(i, end, look, level) });
            continue;
        }
        let like = if script == Script::Han && way.japanese { Script::Hiragana } else { script };
        let font = library.font_for(&all[look], letter, like);
        let upright = way.vertical && level.is_multiple_of(2) && stands(letter, &font);
        let run = Run { range: i..end, font, look, script, level, upright };
        match &mut open {
            Some(before) if before.goes_on(&run) => before.range.end = end,
            _ => {
                if let Some(run) = open.replace(run) {
                    shape(text, &run, &all[run.look], &mut pieces);
                }
            }
        }
    }
    if let Some(run) = open {
        shape(text, &run, &all[run.look], &mut pieces);
    }
    (pieces, base)
}

/// How all of a text is set.
#[derive(Clone, Copy)]
struct Way {
    /// Its lines run down.
    vertical: bool,
    /// It has Japanese letters, so the Chinese ones are Japanese too.
    japanese: bool,
}

/// Where a line may end with a hyphen: the places in the text, and how
/// wide the hyphen is after a letter of each look.
struct Hyphens {
    places: Vec<usize>,
    widths: Vec<f32>,
}

/// Where to cut a part into lines no wider than `width`: the piece each
/// starts with, and whether there is a hyphen before it.
fn cuts(text: &str, pieces: &[Piece], width: Option<f32>, hyphens: &Hyphens) -> Vec<(usize, bool)> {
    let mut breaks = unicode_linebreak::linebreaks(text).filter(|b| b.0 < text.len()).peekable();
    let mut out = vec![(0, false)];
    let (mut x, mut may) = (0.0, 0);
    let mut i = 0;
    while i < pieces.len() {
        let (piece, line) = (&pieces[i], out[out.len() - 1].0);
        while let Some((at, how)) = breaks.next_if(|b| b.0 <= piece.from) {
            // After a soft hyphen there has to be room for a real one.
            if !text[..at].ends_with(hyphens::SOFT) {
                may = i;
            }
            if how == BreakOpportunity::Mandatory && i > line {
                out.push((i, false));
                x = 0.0;
            }
        }
        let line = line.max(out[out.len() - 1].0);
        // Blanks may hang over the edge.
        if let Some(width) = width.map(|w| w + 0.01).filter(|w| x + piece.advance > *w)
            && !piece.blank
            && i > line
        {
            let room = |from: usize, to: usize| -> f32 { pieces[from..to].iter().map(|p| p.advance + p.gap).sum() };
            // As much of the word as there is room for with a hyphen after it.
            let divided = (line.max(may) + 1..=i).rev().find(|k| {
                hyphens.places.binary_search(&pieces[*k].from).is_ok() && room(line, *k) + hyphens.widths[pieces[*k - 1].look] <= width
            });
            let cut = divided.unwrap_or(if may > line { may } else { i });
            out.push((cut, divided.is_some()));
            // What goes on in the new line is looked at again: of a long
            // word it may still be too much.
            (i, x, may) = (cut, 0.0, cut);
            continue;
        }
        x += piece.advance + piece.gap;
        i += 1;
    }
    out
}

/// Put the pieces of a line side by side, as they are read, and give where
/// they start and end. Blanks at the end of a line that is wrapped hang out.
fn arrange(pieces: &mut [Piece], base: u8, wrapped: bool, justify: Option<f32>) -> (f32, f32) {
    // Blanks at the end go the way of the line, not of what is before them.
    let end = pieces.iter().rposition(|p| !p.blank).map_or(0, |i| i + 1);
    pieces[end..].iter_mut().for_each(|p| p.level = base);
    let counted = if wrapped { end } else { pieces.len() };
    if let Some(width) = justify {
        let has: f32 = pieces[..end].iter().map(|p| p.advance + p.gap).sum::<f32>() - pieces[..end].last().map_or(0.0, |p| p.gap);
        let blanks = pieces[..end].iter().filter(|p| p.blank).count();
        for p in pieces[..end].iter_mut().filter(|p| p.blank) {
            p.advance += (width - has).max(0.0) / blanks as f32;
        }
    }
    let mut order: Vec<usize> = (0..pieces.len()).collect();
    let most = pieces.iter().map(|p| p.level).max().unwrap_or(0);
    for level in (1..=most).rev() {
        let mut i = 0;
        while i < order.len() {
            let run = order[i..].iter().take_while(|k| pieces[**k].level >= level).count();
            order[i..i + run].reverse();
            i += run.max(1);
        }
    }
    let (mut x, mut left, mut right) = (0.0, f32::INFINITY, f32::NEG_INFINITY);
    for (n, k) in order.iter().enumerate() {
        pieces[*k].x = x;
        if *k < counted {
            left = f32::min(left, x);
            right = f32::max(right, x + pieces[*k].advance);
        }
        x += pieces[*k].advance + if n + 1 < order.len() { pieces[*k].gap } else { 0.0 };
    }
    if left > right { (0.0, 0.0) } else { (left, right) }
}

/// A hyphen in each of the looks.
fn hyphen_signs(library: &mut Library, looks: &[Look]) -> Vec<Piece> {
    let sign = |(i, look): (usize, &Look)| {
        let font = library.font(look);
        let text = if font.has('\u{2010}') { "\u{2010}" } else { "-" };
        let mut out = Vec::new();
        shape(text, &Run { range: 0..text.len(), font, look: i, script: Script::Latin, level: 0, upright: false }, look, &mut out);
        out.pop().unwrap_or(Piece::blank(0, 0, i, 0))
    };
    looks.iter().enumerate().map(sign).collect()
}

/// Set text in lines from `origin`, which is where the first line's
/// baseline starts, has its middle, or ends, as the alignment has it. In a
/// box so and so wide, whose lines are wrapped, it is the left end. Lines
/// that run down are set as if they ran across, to be [`turned`].
pub fn set(library: &mut Library, words: &Words, options: &TextOptions, origin: Vec2, width: Option<f32>) -> Setting {
    let base_look = options.look();
    let stretches = words.stretches(&base_look);
    let mut looks = vec![base_look];
    looks.extend(stretches.iter().map(|s| s.look.clone()));
    let ranges: Vec<(Range<usize>, usize)> = stretches.iter().enumerate().map(|(i, s)| (s.from..s.to, i + 1)).collect();
    let measures: Vec<Measure> = looks.iter().map(|l| measure(library, l, options.line_height)).collect();
    let tabs: Vec<f32> = measures.iter().map(|m| m.tab).collect();
    let width = width.map(|w| w.max(1.0));
    let mut setting = Setting { pieces: Vec::new(), looks, lines: Vec::new(), smooth: options.antialias, vertical: options.vertical };
    let mut baseline = origin.y;
    let japanese = words.text.chars().any(|c| matches!(c.script(), Script::Hiragana | Script::Katakana));
    let way = Way { vertical: options.vertical, japanese };
    let mut start = 0;
    for part in words.text.split('\n') {
        let (mut pieces, base) = shape_part(library, part, start, &ranges, &setting.looks, &tabs, way);
        let places = if width.is_some() { hyphens::places(part, options.hyphens.as_deref()) } else { Vec::new() };
        let signs = if places.is_empty() { Vec::new() } else { hyphen_signs(library, &setting.looks) };
        let widths = signs.iter().map(|s| s.advance).collect();
        let mut cuts = cuts(part, &pieces, width, &Hyphens { places, widths });
        // The hyphens go in where there are to be some: they stand for
        // nothing in the text.
        let mut more = 0;
        for (cut, divided) in &mut cuts {
            *cut += more;
            if *divided {
                let Piece { to, look, level, .. } = pieces[*cut - 1];
                let sign = &signs[look];
                let piece =
                    Piece { font: sign.font.clone(), glyphs: sign.glyphs.clone(), blank: false, ..Piece::blank(to, to, look, level) };
                pieces.insert(*cut, Piece { advance: sign.advance, ..piece });
                more += 1;
                *cut += 1;
            }
        }
        for (n, (from, _)) in cuts.iter().copied().enumerate() {
            let to = cuts.get(n + 1).map_or(pieces.len(), |c| c.0);
            let wrapped = n + 1 < cuts.len();
            let line = &mut pieces[from..to];
            let justify = width.filter(|_| wrapped && options.align == Align::Justified);
            let (left, right) = arrange(line, base, wrapped || width.is_some(), justify);
            let align = match options.align {
                // What is left over at the end stays by the side it starts.
                Align::Justified if base % 2 == 1 => Align::Right,
                Align::Justified => Align::Left,
                other => other,
            };
            let share = match align {
                Align::Centre => 0.5,
                Align::Right => 1.0,
                _ => 0.0,
            };
            let by = origin.x + width.unwrap_or(0.0) * share - (left + (right - left) * share);
            for p in &mut *line {
                p.x += by;
            }
            // The tallest letters say how much room the line takes.
            let text_from = start + line.first().map_or(part.len(), |p| p.from);
            let here = words.look_at(text_from, &setting.looks[0]);
            let empty = setting.looks.iter().position(|l| *l == here).unwrap_or(0);
            let (mut ascent, mut descent, mut advance) = (f32::NEG_INFINITY, f32::NEG_INFINITY, 0.0_f32);
            let mut count = |look: usize| {
                let m = &measures[look];
                (ascent, descent, advance) = (ascent.max(m.ascent), descent.max(m.descent), advance.max(m.advance));
            };
            line.iter().for_each(|p| count(p.look));
            if line.is_empty() {
                count(empty);
            }
            if !setting.lines.is_empty() {
                baseline += advance;
            } else if options.vertical {
                // A line that runs down has its middle where it was begun.
                baseline += (ascent - descent) * 0.5;
            }
            setting.lines.push(Line {
                left: by + left,
                right: by + right,
                baseline,
                ascent,
                descent,
                from: text_from,
                to: start + line.last().map_or(part.len(), |p| p.to),
                leftward: base % 2 == 1,
                wrapped,
                pieces: setting.pieces.len() + from..setting.pieces.len() + to,
            });
        }
        for p in &mut pieces {
            (p.from, p.to) = (p.from + start, p.to + start);
        }
        setting.pieces.extend(pieces);
        start += part.len() + 1;
    }
    setting
}

impl Setting {
    /// The lines run down: what is said of places here is to be [`turned`].
    pub fn is_vertical(&self) -> bool {
        self.vertical
    }

    /// The box round the lines, from the top of the tallest letters to
    /// the bottom of the longest tails.
    pub fn frame(&self) -> [f32; 4] {
        let left = self.lines.iter().map(|l| l.left).fold(f32::INFINITY, f32::min);
        let right = self.lines.iter().map(|l| l.right).fold(f32::NEG_INFINITY, f32::max);
        let top = self.lines.first().map_or(0.0, |l| l.baseline - l.ascent);
        let bottom = self.lines.last().map_or(0.0, |l| l.baseline + l.descent);
        [left, top, right.max(left), bottom]
    }

    /// The letters of a piece, each with its share of the room: where it is
    /// in the text, and where it begins and ends as it is read.
    fn stops<'a>(&'a self, text: &'a str, line: &Line) -> impl Iterator<Item = (Range<usize>, f32, f32)> + 'a {
        self.pieces[line.pieces.clone()].iter().flat_map(move |p| {
            let of = text.get(p.from..p.to).unwrap_or("");
            let n = of.graphemes(true).count().max(1) as f32;
            of.grapheme_indices(true).enumerate().map(move |(k, (i, g))| {
                let share = |k: f32| if p.level % 2 == 1 { p.x + p.advance * (1.0 - k / n) } else { p.x + p.advance * k / n };
                (p.from + i..p.from + i + g.len(), share(k as f32), share(k as f32 + 1.0))
            })
        })
    }

    /// Where the caret stands before the letter at a place in the text.
    pub fn caret(&self, text: &str, at: usize) -> Caret {
        let index = self.lines.iter().rposition(|l| l.from <= at).unwrap_or(0);
        let line = &self.lines[index];
        let mut x = None;
        for (range, begins, ends) in self.stops(text, line) {
            if range.contains(&at) {
                return Caret { x: begins, line: index };
            }
            if range.end == at {
                x = Some(ends);
            }
        }
        Caret { x: x.unwrap_or(if line.leftward { line.right } else { line.left }), line: index }
    }

    /// The place in the text that is nearest to a point.
    pub fn nearest(&self, text: &str, p: Vec2) -> usize {
        // Halfway between one line's tails and the next one's tops.
        let below = |l: &&Line| p.y > l.baseline + l.descent;
        let line = self.lines.iter().take(self.lines.len() - 1).take_while(below).count();
        self.nearest_on(text, line, p.x)
    }

    /// The same on a line, by its number.
    pub fn nearest_on(&self, text: &str, line: usize, x: f32) -> usize {
        let line = &self.lines[line.min(self.lines.len() - 1)];
        let mut best = (f32::INFINITY, line.from);
        for (range, begins, ends) in self.stops(text, line) {
            // The end of a wrapped line is the start of the next.
            let last = line.wrapped && range.end == line.to;
            for (at, place) in [(range.start, begins), (range.end, ends)] {
                let far = (place - x).abs();
                if far < best.0 && !(last && at == range.end) {
                    best = (far, at);
                }
            }
        }
        best.1
    }

    /// The boxes that part of the text takes up: left, top, right, bottom.
    pub fn boxes(&self, text: &str, part: Range<usize>) -> Vec<[f32; 4]> {
        let mut out: Vec<[f32; 4]> = Vec::new();
        for line in &self.lines {
            let first = out.len();
            for (_, a, b) in self.stops(text, line).filter(|s| s.0.start >= part.start && s.0.end <= part.end) {
                let (left, right) = (a.min(b), a.max(b));
                match out[first..].last_mut().filter(|o| (o[2] - left).abs() < 0.5 || (o[0] - right).abs() < 0.5) {
                    Some(o) => (o[0], o[2]) = (o[0].min(left), o[2].max(right)),
                    None => out.push([left, line.baseline - line.ascent, right, line.baseline + line.descent]),
                }
            }
            // A line break that is in it shows as a little more.
            if part.contains(&line.to) && !line.wrapped && line.to < text.len() {
                let end = if line.leftward { line.left } else { line.right };
                let more = line.ascent * 0.3 * if line.leftward { -1.0 } else { 1.0 };
                out.push([end.min(end + more), line.baseline - line.ascent, end.max(end + more), line.baseline + line.descent]);
            }
        }
        out
    }

    /// The letters as outlines made of straight pieces, none further than
    /// `tolerance` from the curve it stands for. They are where they are
    /// seen: lines that run down are turned.
    pub fn letters(&self, tolerance: f32) -> Vec<Letter> {
        let tolerance = tolerance.max(1e-3);
        let mut letters = Vec::with_capacity(self.pieces.len());
        for line in &self.lines {
            for piece in &self.pieces[line.pieces.clone()] {
                let look = &self.looks[piece.look];
                let seen = |p: Vec2| if self.vertical { turned(p) } else { p };
                // Letters that stand upright in such a line have their
                // middle in its middle.
                let middle = line.baseline - (line.ascent - line.descent) * 0.5;
                let at = vec2(piece.x, if piece.upright { middle } else { line.baseline });
                let mut letter =
                    Letter { at: seen(at), advance: piece.advance, contours: Vec::new(), color: look.color, pictures: Vec::new() };
                // Whole pixels keep hard-edged letters evenly spaced.
                let whole = |p: Vec2| if self.smooth { p } else { (letter.at + p).round() - letter.at };
                // From what the letter is set in to what is seen.
                let turn = |p: Vec2| if piece.upright { p } else { seen(p) };
                for glyph in piece.font.iter().flat_map(|_| &piece.glyphs) {
                    let Some(font) = &piece.font else { continue };
                    let by = whole(turn(glyph.at));
                    let size = look.size.clamp(*SIZES.start(), *SIZES.end());
                    // A tenth of a pixel of the image is what is usually asked for.
                    if let Some(own) = font.picture(glyph.id, size * 0.1 / tolerance) {
                        let (right, down) = (turn(vec2(size, 0.0)), turn(vec2(0.0, size)));
                        let map = own.map.then(&Affine([right.x, right.y, down.x, down.y, by.x, by.y]));
                        let (w, h) = (own.picture.w as f32, own.picture.h as f32);
                        let corners = [vec2(0.0, 0.0), vec2(w, 0.0), vec2(w, h), vec2(0.0, h)].map(|p| map.apply(p));
                        letter.pictures.push((corners.to_vec(), Pattern::new(own.picture.clone(), map)));
                        continue;
                    }
                    let mut contours = glyphs::outline(&font.font, glyph.id, unit(font, look.size), tolerance);
                    contours.iter_mut().flatten().for_each(|p| *p = turn(*p) + by);
                    letter.contours.append(&mut contours);
                }
                // A hanging blank has no line under it.
                let shown = piece.x >= line.left - 0.5 && piece.x + piece.advance <= line.right + 0.5;
                for (on, place) in [(look.underline, 0.13), (look.strike, -0.27)] {
                    if on && shown {
                        let mut half = look.size * 0.03;
                        let mut y = line.baseline + look.size * place;
                        let end = piece.x + piece.advance;
                        let mut ends = [piece.x, end + if end < line.right - 0.5 { piece.gap } else { 0.0 }];
                        if !self.smooth {
                            half = half.round().max(1.0) / 2.0;
                            y = (y - half).round() + half;
                            ends = ends.map(f32::round);
                        }
                        let [a, b] = ends;
                        let bar = [vec2(a, y - half), vec2(b, y - half), vec2(b, y + half), vec2(a, y + half)];
                        letter.contours.push(bar.map(|p| seen(p) - letter.at).to_vec());
                    }
                }
                letters.push(letter);
            }
        }
        letters
    }
}

#[cfg(test)]
mod tests {
    use super::super::{BUILT_IN, with_fonts};
    use super::*;

    fn hack(size: f32) -> TextOptions {
        TextOptions { size, family: BUILT_IN[1].to_owned(), ..TextOptions::default() }
    }

    fn put(text: &str, options: &TextOptions, width: Option<f32>) -> Setting {
        set(&mut Library::own(), &text.into(), options, Vec2::ZERO, width)
    }

    /// What each line says.
    fn said<'a>(text: &'a str, s: &Setting) -> Vec<&'a str> {
        s.lines.iter().map(|l| &text[l.from..l.to]).collect()
    }

    #[test]
    fn lines_align_and_space_out() {
        let mut options = hack(30.0);
        let lines = |options: &TextOptions, text: &str| {
            let s = set(&mut Library::own(), &text.into(), options, vec2(200.0, 50.0), None);
            s.lines.iter().map(|l| (l.left, l.right, l.baseline)).collect::<Vec<_>>()
        };
        // A fixed-width font: every letter as wide as the next.
        let left = lines(&options, "ab\nabcd\n");
        assert_eq!(left.len(), 3);
        let wide = left[0].1 - left[0].0;
        assert!((left[1].1 - left[1].0 - 2.0 * wide).abs() < 0.01 && left[2].0 == left[2].1);
        assert!(left.iter().all(|l| l.0 == 200.0) && left[0].2 == 50.0);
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
    }

    #[test]
    fn lines_wrap_in_a_box() {
        let options = hack(20.0);
        let letter = put("a", &options, None).lines[0].right;
        let text = "one two  three\nextraordinarily, yes";
        let s = put(text, &options, Some(letter * 8.5));
        // Blanks may hang over the edge; a word too long by itself is cut.
        assert_eq!(said(text, &s), ["one two  ", "three", "extraord", "inarily, ", "yes"]);
        assert!((s.lines[0].right - 7.0 * letter).abs() < 0.01, "what hangs over is not counted");
        // The ends of the box are where the lines are aligned to.
        let right = put(text, &TextOptions { align: Align::Right, ..options.clone() }, Some(letter * 8.5));
        assert!(right.lines.iter().all(|l| (l.right - letter * 8.5).abs() < 0.01));
        let even = put("a b c d e f", &TextOptions { align: Align::Justified, ..options.clone() }, Some(letter * 5.5));
        // Both edges straight, but for the last line.
        assert_eq!(said("a b c d e f", &even), ["a b c ", "d e f"]);
        assert!(even.lines[0].left == 0.0 && (even.lines[0].right - letter * 5.5).abs() < 0.01);
        assert!((even.lines[1].right - letter * 5.0).abs() < 0.01);
        // Chinese may be cut anywhere but before a full stop.
        let text = "一二三四。";
        assert_eq!(said(text, &put(text, &options, Some(letter * 2.5))), ["一二", "三", "四。"]);
        // The caret goes to the next line with what is wrapped there.
        let text = "aaa bbb";
        let s = put(text, &options, Some(letter * 4.0));
        assert_eq!((s.caret(text, 4), s.caret(text, 7).line), (Caret { x: 0.0, line: 1 }, 1));
        assert_eq!(s.nearest(text, vec2(letter * 4.4, 0.0)), 3, "the end of the line, not the start of the next");
    }

    #[test]
    fn mixed_looks_share_a_baseline() {
        let options = hack(20.0);
        let mut words = Words::from("small BIG");
        words.restyle(6..9, &options.look(), |l| {
            l.size = 60.0;
            l.underline = true;
            l.color = Some([1.0, 0.0, 0.0, 1.0]);
        });
        let s = set(&mut Library::own(), &words, &options, Vec2::ZERO, None);
        let small = put("small ", &options, None).lines[0].right;
        let big = put("BIG", &hack(60.0), None);
        assert!((s.lines[0].right - small - big.lines[0].right).abs() < 0.01);
        assert_eq!(s.lines[0].ascent, big.lines[0].ascent);
        let letters = s.letters(0.1);
        assert_eq!(letters.iter().filter(|l| l.color.is_some()).count(), 3);
        // The line under each letter meets the next one's.
        let foot = |l: &Letter| l.contours.last().unwrap().iter().map(|p| l.at.x + p.x).fold(f32::NEG_INFINITY, f32::max);
        assert!((foot(&letters[6]) - letters[7].at.x).abs() < 0.01);
        // A place between the two is the end of the one.
        assert!((s.caret(&words.text, 6).x - small).abs() < 0.01);
        assert_eq!(s.boxes(&words.text, 5..7).len(), 1);
    }

    #[test]
    fn letters_have_outlines() {
        let options = TextOptions { size: 120.0, ..TextOptions::default() };
        let setting = set(&mut Library::own(), &"oB".into(), &options, vec2(20.0, 150.0), None);
        let letters = setting.letters(0.05);
        assert_eq!(letters.len(), 2);
        // An o is a ring: an outline and a hole. A B has two holes.
        assert_eq!((letters[0].contours.len(), letters[1].contours.len()), (2, 3));
        assert_eq!(letters[0].at, vec2(20.0, 150.0));
        assert!((letters[0].advance - (letters[1].at.x - 20.0)).abs() < 2.0, "one follows the other");
        // The area they enclose, holes taken off, is the ink that is laid.
        let area =
            |c: &Vec<Vec2>| (0..c.len()).map(|i| c[i].x * c[(i + 1) % c.len()].y - c[(i + 1) % c.len()].x * c[i].y).sum::<f32>() / 2.0;
        let enclosed: f32 = letters.iter().flat_map(|l| &l.contours).map(area).sum::<f32>();
        let mut inked = 0.0;
        for letter in &letters {
            let mut edges = crate::vector::Edges::default();
            letter.contours.iter().for_each(|c| edges.polygon(&c.iter().map(|p| letter.at + *p).collect::<Vec<_>>()));
            edges.cover(crate::tiles::IRect::new(0, 0, 200, 200), |_, row| inked += row.iter().sum::<f32>());
        }
        assert!((enclosed - inked).abs() < inked * 0.01, "outlines enclose {enclosed}, the painter inks {inked}");
        // Letters rise above the baseline: upwards is the smaller y.
        let top = letters[1].contours.iter().flatten().map(|p| p.y).fold(f32::INFINITY, f32::min);
        assert!((-95.0..-75.0).contains(&top), "{top}");
        // Blanks have no outline but take their room.
        let blank = put(" ", &options, None).letters(0.05);
        assert!(blank[0].contours.is_empty() && blank[0].advance > 10.0);
        // A letter the font lacks comes from one that has it.
        assert!(!put("☺", &options, None).letters(0.1)[0].contours.is_empty());
    }

    #[test]
    fn right_to_left_runs_right_to_left() {
        // Hack has no Hebrew: its stand-in blanks are all one width, and
        // the order is what counts.
        let text = "אבג abc דה";
        let s = put(text, &hack(20.0), None);
        let line = &s.lines[0];
        assert!(line.leftward);
        let x = |at: usize| s.caret(text, at).x;
        let of = |c: char| text.find(c).unwrap();
        assert!((x(0) - line.right).abs() < 0.01 && (x(text.len()) - line.left).abs() < 0.01);
        assert!(x(of('א')) > x(of('ב')) && x(of('ב')) > x(of('ג')) && x(of('ג')) > x(of('a')));
        // The English in it runs the other way.
        assert!(x(of('a')) < x(of('b')) && x(of('b')) < x(of('c')) && x(of('ד')) < x(of('a')));
        // And a click finds each letter where it stands.
        for (at, c) in text.char_indices().filter(|(_, c)| c.is_alphabetic()) {
            let (range, begins, ends) = s.stops(text, line).find(|s| s.0.start == at).unwrap();
            assert_eq!(s.nearest(text, vec2(begins * 0.9 + ends * 0.1, 0.0)), at, "{c}");
            assert_eq!(range.len(), c.len_utf8());
        }
    }

    #[test]
    fn words_are_hyphenated_where_lines_are_wrapped() {
        let letter = put("a", &hack(20.0), None).lines[0].right;
        let text = "an extensive test";
        let english = TextOptions { hyphens: Some("en".to_owned()), ..hack(20.0) };
        let wide = |n: f32| Some(letter * n);
        assert_eq!(said(text, &put(text, &hack(20.0), wide(9.5))), ["an ", "extensive ", "test"]);
        let s = put(text, &english, wide(9.5));
        assert_eq!(said(text, &s), ["an exten", "sive test"]);
        // The hyphen is seen, and counts for the width, but stands for
        // nothing: there is no place for the caret in it.
        assert!((s.lines[0].right - 9.0 * letter).abs() < 0.01);
        assert_eq!(s.letters(0.1).iter().filter(|l| !l.contours.is_empty()).count(), 16);
        assert_eq!(s.nearest(text, vec2(letter * 9.0, 0.0)), 7, "the last place that is in this line");
        assert_eq!(s.stops(text, &s.lines[0]).count(), 8);
        // With less room the word is divided sooner.
        assert_eq!(said(text, &put(text, &english, wide(6.5))), ["an ex", "ten", "sive ", "test"]);
        // Soft hyphens are seen only at the end of a line.
        let text = "ab\u{ad}cd";
        assert_eq!(put(text, &hack(20.0), None).lines[0].right, 4.0 * letter);
        let s = put(text, &hack(20.0), wide(3.5));
        assert_eq!((said(text, &s), s.lines[0].right), (vec!["ab\u{ad}", "cd"], 3.0 * letter));
        // What is too long stays cut anywhere where there is no hyphenation.
        assert_eq!(said("xxxxxxx", &put("xxxxxxx", &english, wide(3.5))), ["xxx", "xxx", "x"]);
    }

    #[test]
    fn lines_run_down() {
        let down = |text: &str| put(text, &TextOptions { vertical: true, ..hack(40.0) }, None);
        // Latin letters lie on their side: what was their right is below.
        let s = down("il\nx");
        assert!(s.is_vertical() && (s.lines[0].baseline - (s.lines[0].ascent - s.lines[0].descent) * 0.5).abs() < 0.01);
        let (flat, letters) = (put("il\nx", &hack(40.0), None).letters(0.1), s.letters(0.1));
        assert!(letters[1].at.y > letters[0].at.y && letters[1].at.x == letters[0].at.x);
        assert!(letters.last().unwrap().at.x < letters[0].at.x, "the next line is at the left");
        for (a, b) in flat[0].contours[0].iter().zip(&letters[0].contours[0]) {
            assert!((turned(*a) - *b).length() < 1e-3);
        }
        // Signs that stand upright are as they were, about the middle.
        let box_of = |l: &Letter| {
            let all = l.contours.iter().flatten().map(|p| l.at + *p);
            all.fold([f32::INFINITY, f32::INFINITY, -f32::INFINITY, -f32::INFINITY], |b, p| {
                [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)]
            })
        };
        let (flat, s) = (put("☺☺", &hack(40.0), None).letters(0.1), down("☺☺"));
        let letters = s.letters(0.1);
        let ([a, b, c, d], [e, f, g, h]) = (box_of(&flat[0]), box_of(&letters[0]));
        assert!((c - a - (g - e)).abs() < 0.1 && (d - b - (h - f)).abs() < 0.1, "neither turned nor stretched");
        assert!((e + g).abs() < 8.0 && f >= -4.0, "{:?}", [e, f, g, h]);
        assert!(box_of(&letters[1])[1] >= h - 0.1, "one below the other");
    }

    /// Scripts whose letters join need a font that knows how: where this
    /// computer has one.
    #[test]
    fn joined_scripts_join() {
        let options = hack(40.0);
        let shapes = |text: &str| {
            let s = with_fonts(|library| set(library, &text.into(), &options, Vec2::ZERO, None));
            let has = s.pieces.iter().all(|p| p.glyphs.iter().all(|g| g.id.to_u32() != 0));
            has.then(|| s.pieces.iter().map(|p| p.glyphs.iter().map(|g| g.id.to_u32()).collect::<Vec<_>>()).collect::<Vec<_>>())
        };
        // The same letter alone, at the start and in the middle.
        if let Some(joined) = shapes("ببب") {
            assert_eq!(joined.len(), 3);
            assert!(joined[0] != joined[1] && joined[1] != joined[2], "{joined:?}");
        }
        // A vowel sign of Hindi that goes before its letter is one with it.
        if let Some(one) = shapes("कि") {
            assert!(one.len() == 1 && one[0].len() == 2, "{one:?}");
        }
    }
}
