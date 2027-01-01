//! Setting text: which letters go where.
//!
//! A text goes line break by line break. Each of those parts is split where
//! its look, its script, its direction or its font changes; the font then
//! says which of its shapes stand for the letters, joined and placed as the
//! script wants them. What comes of it is cut into lines where they have to
//! be wrapped, and each line put in the order it is read in.

use super::words::{Look, Words};
use super::{Align, Face, Library, SIZES, TextOptions};
use ab_glyph::{Font, Glyph, GlyphId, OutlineCurve, PxScale, ScaleFont, point};
use eframe::egui::{Vec2, vec2};
use harfrust::{Buffer, Direction, Feature, ShapeOptions, ShaperFont, Tag};
use std::ops::Range;
use std::sync::Arc;
use unicode_linebreak::BreakOpportunity;
use unicode_script::{Script, UnicodeScript};
use unicode_segmentation::UnicodeSegmentation;

/// The scale at which a font's em square is `size` pixels high.
fn scale(font: &Face, size: f32) -> PxScale {
    let font = &font.outlines;
    let em = font.units_per_em().filter(|em| *em > 0.0).unwrap_or_else(|| font.height_unscaled());
    PxScale::from(size * font.height_unscaled() / em)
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
}

/// Where the caret stands: how far along, and the line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Caret {
    pub x: f32,
    pub line: usize,
}

/// How far the letters of a look rise and fall, and how far its lines are
/// apart.
struct Measure {
    ascent: f32,
    descent: f32,
    advance: f32,
    tab: f32,
}

fn measure(library: &mut Library, look: &Look, line_height: f32) -> Measure {
    let font = library.font(&look.family, &look.face);
    let font = font.outlines.as_scaled(scale(&font, look.size.clamp(*SIZES.start(), *SIZES.end())));
    Measure {
        ascent: font.ascent(),
        descent: -font.descent(),
        advance: (font.height() + font.line_gap()) * line_height,
        tab: 4.0 * (font.h_advance(font.glyph_id(' ')) + look.spacing),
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

/// Work out the shapes for one stretch of text of a single look, script,
/// direction and font.
fn shape(text: &str, range: Range<usize>, font: &Arc<Face>, look: (usize, &Look), script: Script, level: u8, out: &mut Vec<Piece>) {
    let run = &text[range.clone()];
    let mut buffer = Buffer::new();
    buffer.set_pre_context(&text[..range.start]);
    buffer.push_str(run);
    buffer.set_post_context(&text[range.end..]);
    buffer.set_direction(if level % 2 == 1 { Direction::RightToLeft } else { Direction::LeftToRight });
    buffer.set_script(script.short_name().parse().ok());
    buffer.guess_segment_properties();
    // Letters drawn as one could not be set apart.
    let apart = look.1.spacing != 0.0 && !joins(script);
    let features = if apart { [b"liga", b"clig"].map(|t| Feature::new(Tag::new(t), 0, ..)).to_vec() } else { Vec::new() };
    let size = look.1.size.clamp(*SIZES.start(), *SIZES.end());
    let (px, unit) = (scale(font, size), size / font.shapes.units_per_em().max(1) as f32);
    let shaper = ShaperFont::new(&font.shapes);
    if let Err(e) = harfrust::shape(&shaper, &mut buffer, ShapeOptions::new().features(&features)) {
        log::warn!("a text cannot be set: {e:?}");
        return;
    }
    let first = out.len();
    let mut x = 0.0;
    for (info, at) in buffer.glyph_infos().iter().zip(buffer.glyph_positions()) {
        let from = range.start + info.cluster as usize;
        if out.len() == first || out.last().is_some_and(|p| p.from != from) {
            let gap = if apart { look.1.spacing } else { 0.0 };
            let font = Some(font.clone());
            out.push(Piece { from, to: 0, font, glyphs: Vec::new(), look: look.0, level, x: 0.0, advance: 0.0, gap, blank: false });
            x = 0.0;
        }
        let Some(piece) = out.last_mut() else { return };
        let place = point(x + at.x_offset as f32 * unit, -at.y_offset as f32 * unit);
        piece.glyphs.push(GlyphId(info.glyph_id as u16).with_scale_and_position(px, place));
        x += at.x_advance as f32 * unit;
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
) -> (Vec<Piece>, u8) {
    let bidi = unicode_bidi::BidiInfo::new(text, None);
    let base = bidi.paragraphs.first().map_or(0, |p| p.level.number());
    let mut pieces = Vec::new();
    // What is gathered so far to be shaped at one go.
    type Run = (Range<usize>, Arc<Face>, usize, Script, u8);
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
            if let Some((range, font, look, script, level)) = open.take() {
                shape(text, range, &font, (look, &all[look]), script, level, &mut pieces);
            }
            let (advance, level) = if letter == "\t" { (tabs[look], base) } else { (0.0, level) };
            pieces.push(Piece { from: i, to: end, font: None, glyphs: Vec::new(), look, level, x: 0.0, advance, gap: 0.0, blank: true });
            continue;
        }
        let font = library.font_for(&all[look].family, &all[look].face, letter, script);
        match &mut open {
            Some((range, f, l, s, v)) if Arc::ptr_eq(f, &font) && (*l, *s, *v) == (look, script, level) => range.end = end,
            _ => {
                if let Some((range, font, look, script, level)) = open.replace((i..end, font, look, script, level)) {
                    shape(text, range, &font, (look, &all[look]), script, level, &mut pieces);
                }
            }
        }
    }
    if let Some((range, font, look, script, level)) = open {
        shape(text, range, &font, (look, &all[look]), script, level, &mut pieces);
    }
    (pieces, base)
}

/// Where to cut a part into lines no wider than `width`: the piece each
/// starts with.
fn cuts(text: &str, pieces: &[Piece], width: Option<f32>) -> Vec<usize> {
    let mut breaks = unicode_linebreak::linebreaks(text).filter(|b| b.0 < text.len()).peekable();
    let mut out = vec![0];
    let (mut x, mut may) = (0.0, 0);
    let mut i = 0;
    while i < pieces.len() {
        let (piece, line) = (&pieces[i], out[out.len() - 1]);
        while let Some((_, how)) = breaks.next_if(|b| b.0 <= piece.from) {
            may = i;
            if how == BreakOpportunity::Mandatory && i > line {
                out.push(i);
                x = 0.0;
            }
        }
        let line = line.max(out[out.len() - 1]);
        // Blanks may hang over the edge.
        if width.is_some_and(|w| x + piece.advance > w + 0.01) && !piece.blank && i > line {
            let cut = if may > line { may } else { i };
            out.push(cut);
            x = pieces[cut..i].iter().map(|p| p.advance + p.gap).sum();
            // A word too long for a line by itself is cut where it must be.
            if cut < i && width.is_some_and(|w| x + piece.advance > w + 0.01) {
                out.push(i);
                x = 0.0;
            }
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

/// Set text in lines from `origin`, which is where the first line's
/// baseline starts, has its middle, or ends, as the alignment has it. In a
/// box so and so wide, whose lines are wrapped, it is the left end.
pub fn set(library: &mut Library, words: &Words, options: &TextOptions, origin: Vec2, width: Option<f32>) -> Setting {
    let base_look = options.look();
    let stretches = words.stretches(&base_look);
    let mut looks = vec![base_look];
    looks.extend(stretches.iter().map(|s| s.look.clone()));
    let ranges: Vec<(Range<usize>, usize)> = stretches.iter().enumerate().map(|(i, s)| (s.from..s.to, i + 1)).collect();
    let measures: Vec<Measure> = looks.iter().map(|l| measure(library, l, options.line_height)).collect();
    let tabs: Vec<f32> = measures.iter().map(|m| m.tab).collect();
    let width = width.map(|w| w.max(1.0));
    let mut setting = Setting { pieces: Vec::new(), looks, lines: Vec::new(), smooth: options.antialias };
    let mut baseline = origin.y;
    let mut start = 0;
    for part in words.text.split('\n') {
        let (mut pieces, base) = shape_part(library, part, start, &ranges, &setting.looks, &tabs);
        let cuts = cuts(part, &pieces, width);
        for (n, from) in cuts.iter().copied().enumerate() {
            let to = cuts.get(n + 1).copied().unwrap_or(pieces.len());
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
    /// `tolerance` from the curve it stands for.
    pub fn letters(&self, tolerance: f32) -> Vec<Letter> {
        let tolerance = tolerance.max(1e-3);
        let mut letters = Vec::with_capacity(self.pieces.len());
        for line in &self.lines {
            for piece in &self.pieces[line.pieces.clone()] {
                let look = &self.looks[piece.look];
                let mut letter =
                    Letter { at: vec2(piece.x, line.baseline), advance: piece.advance, contours: Vec::new(), color: look.color };
                for glyph in piece.font.iter().flat_map(|_| &piece.glyphs) {
                    let Some(font) = &piece.font else { continue };
                    let mut by = vec2(glyph.position.x, glyph.position.y);
                    if !self.smooth {
                        // Whole pixels keep hard-edged letters evenly spaced.
                        by = (letter.at + by).round() - letter.at;
                    }
                    let mut contours = outline(font, glyph, tolerance);
                    contours.iter_mut().flatten().for_each(|p| *p += by);
                    letter.contours.append(&mut contours);
                }
                // A hanging blank has no line under it.
                let shown = piece.x >= line.left - 0.5 && piece.x + piece.advance <= line.right + 0.5;
                for (on, place) in [(look.underline, 0.13), (look.strike, -0.27)] {
                    if on && shown {
                        let mut half = look.size * 0.03;
                        let mut y = look.size * place;
                        let mut ends = [0.0, piece.advance + if piece.x + piece.advance < line.right - 0.5 { piece.gap } else { 0.0 }];
                        if !self.smooth {
                            half = half.round().max(1.0) / 2.0;
                            y = (letter.at.y + y - half).round() + half - letter.at.y;
                            ends = ends.map(|x| (letter.at.x + x).round() - letter.at.x);
                        }
                        let [a, b] = ends;
                        letter.contours.push(vec![vec2(a, y - half), vec2(b, y - half), vec2(b, y + half), vec2(a, y + half)]);
                    }
                }
                letters.push(letter);
            }
        }
        letters
    }
}

/// The outlines of one of a font's shapes, from where it starts.
fn outline(face: &Face, glyph: &Glyph, tolerance: f32) -> Vec<Vec<Vec2>> {
    let font = face.outlines.as_scaled(glyph.scale);
    // Fonts measure upwards from the baseline, images downwards.
    let (h, v) = (font.h_scale_factor(), font.v_scale_factor());
    let place = |p: ab_glyph::Point| vec2(p.x * h, -p.y * v);
    let mut contours: Vec<Vec<Vec2>> = Vec::new();
    let mut contour: Vec<Vec2> = Vec::new();
    for curve in face.outlines.outline(glyph.id).map(|o| o.curves).unwrap_or_default() {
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
            contours.extend((contour.len() > 2).then(|| std::mem::take(&mut contour)));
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
    contours.extend((contour.len() > 2).then_some(contour));
    for contour in &mut contours {
        // An outline ends where it began: once is enough.
        if contour.len() > 1 && (contour[0] - contour[contour.len() - 1]).length_sq() <= 1e-6 {
            contour.pop();
        }
    }
    // Fonts of one kind draw their letters clockwise and of another
    // anticlockwise. Turned all one way, letters that overlap add
    // up instead of cutting holes in each other.
    let area = |c: &Vec<Vec2>| (0..c.len()).map(|i| c[i].x * c[(i + 1) % c.len()].y - c[(i + 1) % c.len()].x * c[i].y).sum::<f32>();
    if contours.iter().map(area).sum::<f32>() < 0.0 {
        contours.iter_mut().for_each(|c| c.reverse());
    }
    contours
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
        // The area they enclose, holes taken off, is the ink the font's own
        // painter lays.
        let area =
            |c: &Vec<Vec2>| (0..c.len()).map(|i| c[i].x * c[(i + 1) % c.len()].y - c[(i + 1) % c.len()].x * c[i].y).sum::<f32>() / 2.0;
        let enclosed: f32 = letters.iter().flat_map(|l| &l.contours).map(area).sum::<f32>();
        let font = Library::own().font(BUILT_IN[0], "Regular");
        let mut inked = 0.0;
        for c in ['o', 'B'] {
            let glyph = font.outlines.glyph_id(c).with_scale(scale(&font, 120.0));
            font.outlines.outline_glyph(glyph).unwrap().draw(|_, _, cover| inked += cover);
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

    /// Scripts whose letters join need a font that knows how: where this
    /// computer has one.
    #[test]
    fn joined_scripts_join() {
        let options = hack(40.0);
        let shapes = |text: &str| {
            let s = with_fonts(|library| set(library, &text.into(), &options, Vec2::ZERO, None));
            let has = s.pieces.iter().all(|p| p.glyphs.iter().all(|g| g.id.0 != 0));
            has.then(|| s.pieces.iter().map(|p| p.glyphs.iter().map(|g| g.id.0).collect::<Vec<_>>()).collect::<Vec<_>>())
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
