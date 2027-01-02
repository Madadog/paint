//! A text being written: what it says, where the caret is, what has been
//! done to it, and the picture of it on the image.

use crate::blend::BlendMode;
use crate::color::{PX_ZERO, Rgba};
use crate::composite::merge_stroke_tile;
use crate::document::{DocId, Document, StrokeMode, Target};
use crate::selection::{MaskTile, Selection};
use crate::text::{Look, Setting, TextOptions, Words, with_fonts};
use crate::tiles::{IRect, TILE_AREA, TILE_SHIFT, TileLayer};
use crate::vector::balloon::{Balloon, Tail};
use crate::vector::{Affine, Along, Kind, Object, Paint, Rail, Style, TextObject, Vector, numbers};
use eframe::egui::{Key, Modifiers, Vec2, vec2};
use std::ops::Range;
use std::sync::Arc;

/// Where a text sits on the image.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// From the text's own coordinates to the image's. The text's own
    /// origin is where its first line's baseline starts, or has its
    /// middle or its end, as the lines are aligned.
    pub matrix: Affine,
    /// The path the text runs along instead, if it does.
    pub along: Option<Along>,
    /// How wide the box is that the lines are wrapped in, if they are. It
    /// starts at the origin.
    pub width: Option<f32>,
}

impl Place {
    pub fn at(origin: Vec2) -> Place {
        Place { matrix: Affine::translate(origin), along: None, width: None }
    }
}

/// What the image shows of a text.
#[derive(PartialEq)]
struct Shown {
    words: Words,
    place: Place,
    options: TextOptions,
    fill: Option<Paint>,
}

/// What becomes of a text.
enum Mode {
    /// It is painted onto a picture: a layer's paint, or its mask.
    Paint {
        target: Target,
        /// The picture as it was.
        original: TileLayer,
        /// Where paint may land, and whether it must keep to what is
        /// painted already, as things stood when the text was begun.
        selection: Option<Arc<Selection>>,
        lock: bool,
        /// The pixels the text takes up now.
        area: IRect,
    },
    /// It is an object on a layer of shapes, and stays text.
    Shape {
        layer: u64,
        object: u64,
        /// The layer's shapes as they were.
        before: Arc<Vector>,
        /// A text that was there already is being changed.
        existing: bool,
        /// A layer was made for the text.
        own_layer: bool,
    },
}

/// What was done last: more of the same is one step to take back.
#[derive(Clone, Copy, PartialEq)]
pub enum Edit {
    Type,
    Delete,
    Look,
    Other,
}

/// The text as it was before something was done to it.
#[derive(Clone)]
struct Snap {
    words: Words,
    options: TextOptions,
    fill: Option<Paint>,
    place: Place,
    caret: usize,
    anchor: usize,
}

/// What of a text being written is at a point of the image.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Zone {
    Inside,
    /// Just outside the box round its lines, where it is taken hold of.
    Edge,
    /// A grip that makes the box wider: on the right, or the left.
    Side(bool),
    Outside,
}

/// A text being written, not yet kept.
pub struct Session {
    pub doc: DocId,
    /// The document's revision as the session left it: anything else
    /// changing the image shows as a different one.
    revision: u64,
    mode: Mode,
    pub words: Words,
    /// How it is set, and how the letters look that have no look of their own.
    pub options: TextOptions,
    fill: Option<Paint>,
    pub place: Place,
    /// Where the next letter goes, and the other end of what is picked.
    caret: usize,
    anchor: usize,
    /// How far along the line the caret keeps to on its way up and down.
    keep: Option<f32>,
    /// Letters an input method is still at work on.
    composing: Option<Range<usize>>,
    /// The text as it is set.
    setting: Setting,
    shown: Option<Shown>,
    /// The tool's settings as the session left them, and the foreground
    /// colour: what differs from these was changed by someone.
    seen: TextOptions,
    fg: Rgba,
    past: Vec<Snap>,
    future: Vec<Snap>,
    last: (Edit, f64),
    /// The time now, and when the caret last moved.
    pub now: f64,
    pub stirred: f64,
    /// When and where it was last clicked, and how often in a row.
    clicked: (f64, Vec2, u8),
}

/// How many steps of writing can be taken back.
const STEPS: usize = 200;

impl Session {
    fn new(d: &Document, mode: Mode, words: Words, options: TextOptions, fg: Rgba, place: Place) -> Session {
        let caret = words.text.len();
        let setting = with_fonts(|library| crate::text::set(library, &words, &options, Vec2::ZERO, place.width));
        Session {
            doc: d.id,
            revision: d.revision(),
            mode,
            words,
            seen: options.clone(),
            options,
            fill: Some(fg.into()),
            place,
            caret,
            anchor: caret,
            keep: None,
            composing: None,
            setting,
            shown: None,
            fg,
            past: Vec::new(),
            future: Vec::new(),
            last: (Edit::Other, 0.0),
            now: 0.0,
            stirred: 0.0,
            clicked: (f64::NEG_INFINITY, Vec2::ZERO, 0),
        }
    }

    /// Begin a text that will be painted onto the picture being worked
    /// on. The step it will be is begun here: giving the text up takes
    /// the step back.
    pub fn paint(d: &mut Document, options: &TextOptions, fg: Rgba, place: Place) -> Session {
        d.checkpoint("Text");
        let mode = Mode::Paint {
            target: d.active_target(),
            original: d.target().clone(),
            selection: d.selection().cloned(),
            lock: d.target_lock(),
            area: IRect::EMPTY,
        };
        Session::new(d, mode, Words::default(), options.clone(), fg, place)
    }

    /// Begin a text that stays text: on the active layer if it is a layer
    /// of shapes, else on a new one.
    pub fn shape(d: &mut Document, options: &TextOptions, fg: Rgba, place: Place) -> Session {
        d.checkpoint("Text");
        let own_layer = d.active_vector().is_none();
        let layer = if own_layer { d.add_vector_layer_at("Text", place.matrix.apply(Vec2::ZERO)) } else { d.active_layer().id };
        let before = d.vector_of(layer).cloned().unwrap_or_default();
        // What the object will be known by: it is put on afresh each time
        // the text changes, and gets the same number each time.
        let object = (*before).clone().add(Kind::Path(Default::default()), Style::default(), Affine::IDENTITY);
        let mode = Mode::Shape { layer, object, before, existing: false, own_layer };
        Session::new(d, mode, Words::default(), options.clone(), fg, place)
    }

    /// Take up a text that is on the image, to change it. `fg` is the
    /// foreground colour as it stands: the text keeps its own until
    /// another is chosen.
    pub fn edit(d: &mut Document, layer: u64, object: u64, fg: Rgba) -> Option<Session> {
        let before = d.vector_of(layer)?.clone();
        let o = before.get(object)?;
        let TextObject { words, options, along, width } = o.text()?.clone();
        let (place, fill) = (Place { matrix: o.matrix, along, width }, o.style.fill.clone());
        d.checkpoint("Edit text");
        let mode = Mode::Shape { layer, object, before, existing: true, own_layer: false };
        let mut s = Session::new(d, mode, words, options, fg, place);
        s.fill = fill;
        s.set();
        Some(s)
    }

    /// Nothing but the session has changed the image since it began.
    pub fn is_live(&self, doc: &Document) -> bool {
        doc.revision() == self.revision
            && match &self.mode {
                Mode::Paint { target, .. } => doc.picture(*target).is_some(),
                Mode::Shape { layer, .. } => doc.vector_of(*layer).is_some(),
            }
    }

    /// The text is this object of this layer.
    #[cfg(test)]
    pub fn is_object(&self, layer: u64, object: u64) -> bool {
        matches!(&self.mode, Mode::Shape { layer: l, object: o, .. } if (*l, *o) == (layer, object))
    }

    /// The layer of shapes the text is on, if it stays text.
    pub fn layer(&self) -> Option<u64> {
        match &self.mode {
            Mode::Shape { layer, .. } => Some(*layer),
            Mode::Paint { .. } => None,
        }
    }

    pub fn is_blank(&self) -> bool {
        self.words.text.trim().is_empty()
    }

    fn object(&self) -> TextObject {
        let options = TextOptions { editable: true, ..self.options.clone() };
        TextObject { words: self.words.clone(), options, along: self.place.along, width: self.place.width }
    }

    /// Where the tail of its balloon ends, on the image.
    pub fn tail_tip(&self) -> Option<Vec2> {
        Some(self.place.matrix.apply(self.object().tail_tip()?))
    }

    /// The tail that ends at a place on the image.
    pub fn tail_to(&self, at: Vec2) -> Option<Tail> {
        Some(Tail::At(self.place.matrix.inverse()?.apply(at).into()))
    }

    /// Where the lines hang from has moved: a tail that was pulled to a
    /// place on the image still ends there.
    pub fn keep_tail(&mut self, tip: Option<Vec2>) {
        let tail = tip.and_then(|tip| self.tail_to(tip));
        if let Some(Balloon { tail: Some(now @ Tail::At(_)), .. }) = self.options.balloon.as_deref_mut() {
            *now = tail.unwrap_or(*now);
        }
    }

    /// Work out anew where the letters go.
    fn set(&mut self) {
        self.setting = self.object().setting();
        self.stirred = self.now;
    }

    /// Bring the image up to date with the text and how it is to be set:
    /// for pixel mode, as whole pixels.
    pub fn show(&mut self, d: &mut Document, pixels: bool) {
        let mut object = self.object();
        object.options.antialias &= !pixels;
        let want = Shown { words: self.words.clone(), place: self.place, options: object.options.clone(), fill: self.fill.clone() };
        if self.shown.as_ref() == Some(&want) {
            return;
        }
        let style = Style { fill: self.fill.clone(), ..Style::default() };
        match &mut self.mode {
            Mode::Paint { target, original, selection, lock, area } => {
                let mut ink = Vector::default();
                ink.add(Kind::Text(object), style, self.place.matrix);
                let ink = ink.render(d.width(), d.height(), &d.state.space);
                let inked = ink.content_bounds();
                // The letters go onto the picture as a stroke would: inside the
                // selection, and only onto paint where the layer is locked.
                let mut out = original.clone();
                let mut merged = Box::new([PX_ZERO; TILE_AREA]);
                if !inked.is_empty() {
                    for ty in (inked.y0 >> TILE_SHIFT)..=((inked.y1 - 1) >> TILE_SHIFT) {
                        for tx in (inked.x0 >> TILE_SHIFT)..=((inked.x1 - 1) >> TILE_SHIFT) {
                            let Some(stroke) = ink.tile(tx, ty) else { continue };
                            let mask = selection.as_ref().map_or(MaskTile::Full, |m| m.tile(tx, ty));
                            if matches!(mask, MaskTile::Empty) {
                                continue;
                            }
                            let mode = StrokeMode::Paint(BlendMode::Normal);
                            merge_stroke_tile([tx, ty], original.tile(tx, ty), stroke, 1.0, mode, *lock, mask, &mut merged);
                            *out.tile_mut(tx, ty) = *merged;
                        }
                    }
                }
                let Some(picture) = d.picture_mut(*target) else { return };
                *picture = out;
                d.damage(area.union(inked));
                *area = inked;
            }
            Mode::Shape { layer, object: id, before, existing, .. } => {
                let mut next = (**before).clone();
                if *existing {
                    let Some(o) = next.get_mut(*id) else { return };
                    o.kind = Kind::Text(object);
                    o.matrix = self.place.matrix;
                    o.style.fill = self.fill.clone();
                } else {
                    next.add(Kind::Text(object), style, self.place.matrix);
                }
                if d.vector_of(*layer).is_none_or(|now| **now != next) {
                    d.set_vector(*layer, next);
                }
            }
        }
        self.shown = Some(want);
    }

    /// Keep the text. One with nothing in it leaves nothing behind. Gives
    /// the layer and the object the text now is, if it stays text.
    pub fn apply(self, d: &mut Document) -> Option<(u64, u64)> {
        if !self.is_live(d) {
            return None;
        }
        let blank = self.is_blank();
        match self.mode {
            Mode::Paint { .. } => {
                if blank {
                    d.revert_checkpoint();
                } else {
                    // On a tilemap, the letters become tiles.
                    d.absorb_target();
                }
                None
            }
            Mode::Shape { existing: false, .. } if blank => {
                d.revert_checkpoint();
                None
            }
            Mode::Shape { layer, object, existing: false, own_layer, .. } => {
                if own_layer && let Some(l) = d.state.layers.iter_mut().find(|l| l.id == layer) {
                    // The layer is called by what it says.
                    let line = self.words.text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("Text");
                    let mut name: String = line.chars().take(24).collect();
                    if line.chars().count() > 24 {
                        name.push('…');
                    }
                    l.name = name;
                }
                Some((layer, object))
            }
            Mode::Shape { layer, object, before, .. } => {
                if blank {
                    // With nothing left to say, the text goes.
                    let mut next = (*before).clone();
                    next.remove(object);
                    d.set_vector(layer, next);
                    return None;
                }
                if d.vector_of(layer).is_some_and(|now| *now == before) {
                    // Taken up and put down as it was: no step to take back.
                    d.revert_checkpoint();
                }
                Some((layer, object))
            }
        }
    }

    /// Give the text up: the image is as it was before it was begun.
    pub fn cancel(self, d: &mut Document) {
        if self.is_live(d) {
            d.revert_checkpoint();
        }
    }

    // ------------------------------------------------- taking steps back

    fn snap(&self) -> Snap {
        let (words, options, fill, place) = (self.words.clone(), self.options.clone(), self.fill.clone(), self.place);
        Snap { words, options, fill, place, caret: self.caret, anchor: self.anchor }
    }

    /// Something is about to be done to the text.
    pub fn note(&mut self, edit: Edit) {
        let more = self.last.0 == edit && edit != Edit::Other && self.now - self.last.1 < 1.5 && !self.past.is_empty();
        self.last = (edit, self.now);
        if !more {
            self.past.push(self.snap());
            if self.past.len() > STEPS {
                self.past.remove(0);
            }
        }
        self.future.clear();
    }

    /// Take the last thing done back, or with `again` do it again. False
    /// if there is nothing.
    pub fn back(&mut self, again: bool) -> bool {
        let Some(to) = (if again { self.future.pop() } else { self.past.pop() }) else { return false };
        let now = self.snap();
        if again {
            self.past.push(now)
        } else {
            self.future.push(now)
        }
        Snap { words: self.words, options: self.options, fill: self.fill, place: self.place, caret: self.caret, anchor: self.anchor } = to;
        (self.last, self.composing, self.keep) = ((Edit::Other, self.now), None, None);
        self.set();
        true
    }

    /// What was about to be done was not done.
    pub fn forget(&mut self) {
        self.past.pop();
    }

    /// Put the text where it was when a drag began that came to nothing.
    pub fn put_at(&mut self, place: Place) {
        self.place = place;
        self.forget();
        self.set();
    }

    // ----------------------------------------------------------- writing

    /// The part of the text that is picked.
    pub fn picked(&self) -> Range<usize> {
        self.caret.min(self.anchor)..self.caret.max(self.anchor)
    }

    pub fn picked_words(&self) -> Option<Words> {
        let part = self.picked();
        (!part.is_empty()).then(|| self.words.part(part, &self.options.look()))
    }

    fn put(&mut self, words: &Words) {
        let (base, part) = (self.options.look(), self.picked());
        if !part.is_empty() {
            // What takes the place of letters looks as the first of them did.
            let look = self.words.look_at(part.start + 1, &base);
            let words = Words { text: words.text.clone(), looks: words.stretches(&look) };
            self.words.insert(part.end, &words, &base);
            self.words.remove(part.clone(), &base);
        } else {
            self.words.insert(part.start, words, &base);
        }
        self.go(part.start + words.text.len(), false);
        self.set();
    }

    /// Type something, over what is picked.
    pub fn insert(&mut self, text: &str) {
        let text: String = text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect();
        if !text.is_empty() {
            self.stop_composing();
            self.note(Edit::Type);
            self.put(&text.as_str().into());
            self.last.0 = Edit::Type;
        }
    }

    pub fn insert_words(&mut self, words: &Words) {
        self.stop_composing();
        self.note(Edit::Other);
        self.put(words);
    }

    fn delete(&mut self, part: Range<usize>) {
        self.composing = None;
        if !part.is_empty() {
            self.note(Edit::Delete);
            self.words.remove(part.clone(), &self.options.look());
            self.go(part.start, false);
            self.last.0 = Edit::Delete;
            self.set();
        }
    }

    pub fn delete_picked(&mut self) {
        self.delete(self.picked());
    }

    /// An input method shows what it is about to write.
    pub fn compose(&mut self, text: &str) {
        if self.composing.is_none() {
            if text.is_empty() {
                return;
            }
            self.note(Edit::Other);
        }
        self.stop_composing();
        if !text.is_empty() {
            self.put(&text.into());
            self.composing = Some(self.caret - text.len()..self.caret);
        }
    }

    fn stop_composing(&mut self) {
        if let Some(part) = self.composing.take().filter(|p| p.end <= self.words.text.len()) {
            self.words.remove(part.clone(), &self.options.look());
            self.go(part.start, false);
            self.set();
        }
    }

    /// The input method wants letters about the caret gone.
    pub fn delete_around(&mut self, before: usize, after: usize) {
        let text = &self.words.text;
        let from = text[..self.caret].char_indices().rev().take(before).last().map_or(self.caret, |(i, _)| i);
        let to = text[self.caret..].char_indices().nth(after).map_or(text.len(), |(i, _)| self.caret + i);
        self.delete(from..to);
    }

    /// Put the caret somewhere, picking what lies between if `pick`.
    fn go(&mut self, to: usize, pick: bool) {
        self.caret = to;
        if !pick {
            self.anchor = to;
        }
        (self.keep, self.stirred) = (None, self.now);
        self.last = (Edit::Other, self.now);
    }

    /// A key that writes, rubs out or moves the caret. False if it is none.
    pub fn key(&mut self, key: Key, m: Modifiers) -> bool {
        let (command, word, pick) = (m.command || m.ctrl, m.command || m.ctrl || m.alt, m.shift);
        let part = self.picked();
        let here = self.setting.caret(&self.words.text, self.caret);
        let line = &self.setting.lines[here.line];
        let (from, to, leftward) = (line.from, line.to, line.leftward);
        let on = |s: &Session| if word { s.words.next_word(s.caret) } else { s.words.next(s.caret) };
        let back = |s: &Session| if word { s.words.word_before(s.caret) } else { s.words.before(s.caret) };
        // In lines that run down, down is on and left is the next one.
        let key = match key {
            _ if !self.setting.is_vertical() => key,
            Key::ArrowDown => Key::ArrowRight,
            Key::ArrowUp => Key::ArrowLeft,
            Key::ArrowLeft => Key::ArrowDown,
            Key::ArrowRight => Key::ArrowUp,
            other => other,
        };
        match key {
            Key::ArrowLeft | Key::ArrowRight => {
                let forward = (key == Key::ArrowRight) != leftward;
                let to = match forward {
                    _ if !part.is_empty() && !pick => {
                        if forward {
                            part.end
                        } else {
                            part.start
                        }
                    }
                    true => on(self),
                    false => back(self),
                };
                self.go(to, pick);
            }
            Key::ArrowUp | Key::ArrowDown => {
                let x = self.keep.unwrap_or(here.x);
                let to = match key {
                    Key::ArrowUp if here.line == 0 => 0,
                    Key::ArrowUp => self.setting.nearest_on(&self.words.text, here.line - 1, x),
                    _ if here.line + 1 == self.setting.lines.len() => self.words.text.len(),
                    _ => self.setting.nearest_on(&self.words.text, here.line + 1, x),
                };
                self.go(to, pick);
                self.keep = Some(x);
            }
            Key::Home => self.go(if command { 0 } else { from }, pick),
            Key::End if command => self.go(self.words.text.len(), pick),
            // Past its last blank a wrapped line is the next one.
            Key::End if here.line + 1 < self.setting.lines.len() && self.setting.lines[here.line + 1].from == to => {
                self.go(self.words.before(to).max(from), pick);
            }
            Key::End => self.go(to, pick),
            Key::Backspace if part.is_empty() => self.delete(back(self)..self.caret),
            Key::Delete if part.is_empty() => self.delete(self.caret..on(self)),
            Key::Backspace | Key::Delete => self.delete(part),
            Key::Enter if !command => self.insert("\n"),
            Key::Tab if !command => self.insert("\t"),
            Key::A if command => (self.anchor, self.caret, self.stirred) = (0, self.words.text.len(), self.now),
            Key::U if command => {
                let look = self.look();
                self.restyle(|l| l.underline = !look.underline);
            }
            Key::B | Key::I if command => {
                let look = self.look();
                let face = with_fonts(|library| library.other_face(&look.family, &look.face, key == Key::B));
                self.restyle(|l| {
                    l.face = face.clone();
                    l.axes.clear();
                });
            }
            _ => return false,
        }
        true
    }

    // ------------------------------------------------------------- looks

    /// How what is picked begins to look, or what would be typed now.
    pub fn look(&self) -> Look {
        let part = self.picked();
        self.words.look_at(if part.is_empty() { self.caret } else { part.start + 1 }, &self.options.look())
    }

    /// Change the look of what is picked, or with nothing picked of it all.
    fn restyle(&mut self, change: impl Fn(&mut Look)) {
        self.note(Edit::Look);
        let (mut base, part) = (self.options.look(), self.picked());
        if part.is_empty() {
            for s in &mut self.words.looks {
                change(&mut s.look);
            }
            change(&mut base);
            self.options.set_look(&base);
            if let Some(color) = base.color {
                self.fill = Some(Paint::Flat(color));
                self.words.looks.iter_mut().for_each(|s| s.look.color = None);
            }
            self.words.tidy(&self.options.look());
        } else {
            self.words.restyle(part, &base, change);
        }
        self.set();
    }

    /// Take over what has been changed in the tool's settings, and the
    /// foreground colour; and show in the settings how the text looks at
    /// the caret.
    pub fn follow(&mut self, tool: &mut TextOptions, fg: Rgba) {
        let (was, now) = (self.seen.look(), tool.look());
        if now != was {
            self.restyle(|l| {
                if (&now.family, &now.face) != (&was.family, &was.face) {
                    l.axes = now.axes.clone();
                } else {
                    // Each axis by itself: letters may differ in the others.
                    let of = |look: &Look, tag: &str| look.axes.iter().find(|a| a.0 == tag).map(|a| a.1);
                    for (tag, _) in was.axes.iter().chain(&now.axes).filter(|(tag, _)| of(&now, tag) != of(&was, tag)) {
                        l.axes.retain(|a| a.0 != *tag);
                        l.axes.extend(of(&now, tag).map(|v| (tag.clone(), v)));
                    }
                }
                if now.family != was.family {
                    // The same weight and slope in the new family, if it has them.
                    l.face = with_fonts(|library| library.nearest_face(&now.family, &l.face));
                    l.family = now.family.clone();
                } else if now.face != was.face {
                    l.face = now.face.clone();
                }
                for (of, was, now) in [(&mut l.size, was.size, now.size), (&mut l.spacing, was.spacing, now.spacing)] {
                    if now != was {
                        *of = now;
                    }
                }
                for (of, was, now) in [(&mut l.underline, was.underline, now.underline), (&mut l.strike, was.strike, now.strike)] {
                    if now != was {
                        *of = now;
                    }
                }
            });
        }
        if fg != self.fg {
            self.fg = fg;
            self.restyle(|l| l.color = Some(numbers(fg)));
        }
        let whole = |o: &TextOptions| (o.align, o.line_height, o.antialias, o.vertical, o.hyphens.clone(), o.balloon.clone());
        if whole(tool) != whole(&self.seen) {
            self.note(Edit::Look);
            let turned = tool.vertical != self.options.vertical;
            let tip = (tool.balloon == self.options.balloon).then(|| self.tail_tip()).flatten();
            let (wide, before) = (self.setting.frame(), self.turn());
            let o = &mut self.options;
            (o.align, o.line_height, o.antialias, o.vertical, o.hyphens, o.balloon) = whole(tool);
            if turned && self.place.along.is_none() {
                // What was the top left of the lines is their top right, or
                // the other way round.
                self.set();
                let corner = |[x0, y0, x1, y1]: [f32; 4], turn: &Affine| {
                    let all = [vec2(x0, y0), vec2(x1, y0), vec2(x1, y1), vec2(x0, y1)].map(|p| turn.apply(p));
                    all.into_iter().fold(Vec2::splat(f32::INFINITY), |a, b| a.min(b))
                };
                let wide = [wide[0], wide[1], self.place.width.unwrap_or(wide[2]), wide[3]];
                let by = corner(wide, &before) - corner(self.frame(), &self.turn());
                self.place.matrix = Affine::translate(by.round()).then(&self.place.matrix);
            } else if self.place.width.is_none() && self.place.along.is_none() {
                // The lines stay where they are; where they hang from moves.
                self.set();
                self.slide(vec2(wide[0] - self.setting.frame()[0], 0.0));
            }
            self.keep_tail(tip);
            self.set();
        }
        self.lead(tool);
    }

    /// Show in the tool's settings how the text looks at the caret.
    pub fn lead(&mut self, tool: &mut TextOptions) {
        tool.set_look(&self.look());
        let TextOptions { align, line_height, antialias, vertical, hyphens, balloon, .. } = self.options.clone();
        tool.balloon = balloon;
        (tool.align, tool.line_height, tool.antialias, tool.vertical, tool.hyphens) = (align, line_height, antialias, vertical, hyphens);
        self.seen = tool.clone();
    }

    // ------------------------------------------------ places on the image

    /// The path the text runs along.
    fn rail(&self, d: &Document) -> Option<(Rail, Affine, f32)> {
        let along = self.place.along?;
        let (rail, matrix) = d.vector_of(self.layer()?)?.rail_of(along.path)?;
        Some((rail, matrix, along.offset))
    }

    /// From places among the lines to those they are seen at: a quarter turn
    /// for lines that run down.
    fn turn(&self) -> Affine {
        if self.setting.is_vertical() { Affine([0.0, 1.0, -1.0, 0.0, 0.0, 0.0]) } else { Affine::IDENTITY }
    }

    /// The same, all the way to the image.
    fn matrix(&self) -> Affine {
        self.turn().then(&self.place.matrix)
    }

    /// Move the text so far along its lines and across them.
    fn slide(&mut self, by: Vec2) {
        self.place.matrix = Affine::translate(self.turn().apply(by)).then(&self.place.matrix);
    }

    /// The lines run down.
    pub fn is_vertical(&self) -> bool {
        self.setting.is_vertical()
    }

    /// A point among the lines of text, on the image.
    pub fn on_image(&self, d: &Document, own: Vec2) -> Option<Vec2> {
        let Some((rail, matrix, offset)) = self.rail(d) else { return Some(self.matrix().apply(own)) };
        let (at, dir) = rail.at(offset + own.x)?;
        Some(matrix.apply(at + vec2(-dir.y, dir.x) * own.y))
    }

    /// A point of the image, among the lines of text.
    fn among_lines(&self, d: &Document, at: Vec2) -> Option<Vec2> {
        let Some((rail, matrix, offset)) = self.rail(d) else { return Some(self.matrix().inverse()?.apply(at)) };
        let at = matrix.inverse()?.apply(at);
        let (along, _) = rail.nearest(at)?;
        let (on, dir) = rail.at(along)?;
        Some(vec2(along - offset, vec2(-dir.y, dir.x).dot(at - on)))
    }

    /// How much larger the text is on the image.
    fn stretch(&self, d: &Document) -> f32 {
        self.rail(d).map_or(self.place.matrix, |r| r.1).stretch().max(1e-3)
    }

    /// The box round the lines, in their own coordinates.
    pub fn frame(&self) -> [f32; 4] {
        let [left, top, right, bottom] = self.setting.frame();
        match self.place.width {
            Some(width) => [0.0, top, width, bottom],
            None => [left, top, right, bottom],
        }
    }

    /// The corners of that box on the image, `pad` pixels out, clockwise
    /// from the top left. A text on a path has none.
    pub fn corners(&self, d: &Document, pad: f32) -> Option<[Vec2; 4]> {
        if self.rail(d).is_some() {
            return None;
        }
        let ([x0, y0, x1, y1], pad) = (self.frame(), pad / self.stretch(d));
        let corners = [vec2(x0 - pad, y0 - pad), vec2(x1 + pad, y0 - pad), vec2(x1 + pad, y1 + pad), vec2(x0 - pad, y1 + pad)];
        let matrix = self.matrix();
        Some(corners.map(|c| matrix.apply(c)))
    }

    /// What of the text is at a point, where a screen point is `point`
    /// pixels of the image.
    pub fn zone(&self, d: &Document, at: Vec2, point: f32) -> Zone {
        if let Some([a, b, c, e]) = self.corners(d, PAD * point) {
            let near = |p: Vec2| (p - at).length() <= 7.0 * point;
            if near((b + c) * 0.5) {
                return Zone::Side(true);
            }
            if near((a + e) * 0.5) {
                return Zone::Side(false);
            }
        }
        let Some(own) = self.among_lines(d, at) else { return Zone::Outside };
        let ([x0, y0, x1, y1], k) = (self.frame(), point / self.stretch(d));
        let out = (x0 - own.x).max(own.x - x1).max(y0 - own.y).max(own.y - y1) / k;
        match out {
            _ if out <= PAD * 0.5 => Zone::Inside,
            _ if out <= 16.0 => Zone::Edge,
            _ => Zone::Outside,
        }
    }

    /// The place in the text nearest a point of the image.
    fn nearest(&self, d: &Document, at: Vec2) -> usize {
        self.among_lines(d, at).map_or(self.caret, |own| self.setting.nearest(&self.words.text, own))
    }

    /// What `clicks` clicks at a place in the text pick: nothing, a word,
    /// a whole line.
    fn unit(&self, at: usize, clicks: u8) -> Range<usize> {
        match clicks {
            0 | 1 => at..at,
            2 => self.words.word_at(at),
            _ => self.words.paragraph_at(at),
        }
    }

    /// A press among the letters. Gives what it picked, for a drag to go on from.
    pub fn press(&mut self, d: &Document, at: Vec2, pick: bool, point: f32) -> (Range<usize>, u8) {
        let (when, place, clicks) = self.clicked;
        let again = self.now - when < 0.4 && (at - place).length() < 4.0 * point;
        let clicks = if again { clicks % 3 + 1 } else { 1 };
        self.clicked = (self.now, at, clicks);
        self.composing = None;
        let unit = self.unit(self.nearest(d, at), clicks);
        if pick && clicks == 1 {
            self.go(unit.end, true);
            return (self.anchor..self.anchor, 1);
        }
        self.go(unit.start, false);
        self.go(unit.end, true);
        (unit, clicks)
    }

    /// The pointer went on to a place with the button down.
    pub fn pick_to(&mut self, d: &Document, at: Vec2, first: &Range<usize>, clicks: u8) {
        let unit = self.unit(self.nearest(d, at), clicks);
        let (anchor, caret) = if unit.start < first.start { (first.end, unit.start) } else { (first.start, unit.end) };
        if (anchor, caret) != (self.anchor, self.caret) {
            self.go(anchor, false);
            self.go(caret, true);
        }
    }

    /// The boxes of what is picked, and of what an input method is still at
    /// work on, each as corners on the image.
    pub fn marked(&self, d: &Document) -> (Vec<Vec<Vec2>>, Vec<[Vec2; 2]>) {
        let boxes = |part: Range<usize>| self.setting.boxes(&self.words.text, part);
        let round = |[x0, y0, x1, y1]: [f32; 4]| {
            // Along a path a box bends, so it is made of slices.
            let n = if self.place.along.is_some() { ((x1 - x0) / 6.0).ceil().clamp(1.0, 200.0) as usize } else { 1 };
            let across = move |k: usize| x0 + (x1 - x0) * k as f32 / n as f32;
            let slices = (0..n).filter_map(move |k| {
                let (a, b) = (across(k), across(k + 1));
                [vec2(a, y0), vec2(b, y0), vec2(b, y1), vec2(a, y1)].map(|p| self.on_image(d, p)).into_iter().collect::<Option<Vec<Vec2>>>()
            });
            slices.collect::<Vec<_>>()
        };
        let under = |[x0, _, x1, y1]: [f32; 4]| Some([self.on_image(d, vec2(x0, y1))?, self.on_image(d, vec2(x1, y1))?]);
        let composing = self.composing.clone().map(boxes).unwrap_or_default();
        (boxes(self.picked()).into_iter().flat_map(round).collect(), composing.into_iter().filter_map(under).collect())
    }

    /// The caret on the image, from its top to its foot.
    pub fn caret(&self, d: &Document) -> Option<[Vec2; 2]> {
        let caret = self.setting.caret(&self.words.text, self.caret);
        let line = &self.setting.lines[caret.line];
        // No taller than the letters it stands by.
        let size = self.look().size;
        let (up, down) = (line.ascent.min(size), line.descent.min(size * 0.35));
        Some([self.on_image(d, vec2(caret.x, line.baseline - up))?, self.on_image(d, vec2(caret.x, line.baseline + down))?])
    }

    /// The text is dragged from one place on the image to another, having
    /// been at `start` when the drag began: along its path if it is on
    /// one, else across the image.
    pub fn dragged(&mut self, d: &Document, from: Vec2, at: Vec2, start: Place) {
        let slid = start.along.and_then(|along| {
            let (rail, matrix) = d.vector_of(self.layer()?)?.rail_of(along.path)?;
            let back = matrix.inverse()?;
            Some(Along { path: along.path, offset: along.offset + rail.nearest(back.apply(at))?.0 - rail.nearest(back.apply(from))?.0 })
        });
        self.place = match slid {
            Some(along) => Place { along: Some(along), ..start },
            // By whole pixels: hard-edged letters stay as they were set.
            None => Place { matrix: start.matrix.then(&Affine::translate((at - from).round())), along: None, ..start },
        };
    }

    /// A box for the text is drawn from one corner to another. It is as
    /// tall as the text makes it; one too narrow for anything is no box.
    pub fn drawn(&mut self, from: Vec2, to: Vec2, start: Place, point: f32) {
        let down = self.options.vertical;
        let width = if down { (to.y - from.y).abs().round() } else { (to.x - from.x).abs().round() };
        self.place = start;
        if width > 12.0 * point {
            self.place = Place {
                width: Some(width),
                ..Place::at(vec2(if down { from.x.max(to.x) } else { from.x.min(to.x) }, from.y.min(to.y)).round())
            };
            self.set();
            // The tops of the letters are at the top of the box; lines that
            // run down begin at its right.
            self.slide(vec2(0.0, -self.setting.frame()[1].round()));
        }
        self.set();
    }

    /// One side of the box is pulled, having been at `start`. Lines that
    /// were not wrapped are from now on.
    pub fn widened(&mut self, right: bool, from: Vec2, to: Vec2, start: (Place, [f32; 4])) {
        let (place, [x0, _, x1, _]) = start;
        let tip = self.tail_tip();
        let turn = self.turn();
        let Some(back) = turn.then(&place.matrix).inverse() else { return };
        let by = back.apply(to).x - back.apply(from).x;
        let least = self.options.size * 0.5;
        let (left, width) = if right { (x0, x1 - x0 + by) } else { (x0 + (by.min(x1 - x0 - least)), x1 - x0 - by) };
        let matrix = Affine::translate(turn.apply(vec2(left.round(), 0.0))).then(&place.matrix);
        self.place = Place { matrix, along: None, width: Some(width.round().max(least)) };
        self.keep_tail(tip);
        self.set();
    }

    /// Wrap the lines in a box as wide as they are, or let them run on.
    pub fn set_box(&mut self, on: bool) {
        self.note(Edit::Other);
        let tip = self.tail_tip();
        let [x0, _, x1, _] = self.frame();
        self.place.width = on.then(|| (x1 - x0).ceil().max(self.options.size));
        let shift = if on {
            x0
        } else {
            self.set();
            x0 - self.setting.frame()[0]
        };
        self.slide(vec2(shift, 0.0));
        self.keep_tail(tip);
        self.set();
    }

    /// The text as an object, for marks that go by what is on the image.
    pub fn on_layer<'a>(&self, d: &'a Document) -> Option<(&'a Vector, &'a Object)> {
        let Mode::Shape { layer, object, .. } = &self.mode else { return None };
        let v = d.vector_of(*layer)?;
        Some((v, v.get(*object)?))
    }
}

/// How far out the box round a text is drawn, in screen points.
pub const PAD: f32 = 5.0;
