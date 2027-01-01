//! The text tool: text typed in a box, shown on the image as it is typed
//! and dragged into place.
//!
//! Kept as text, it is an object on a layer of shapes: it can be taken up
//! again and changed, arranged with the vector tools, and set along a
//! path. Or it is painted onto the active layer, and is paint from then on.

use super::canvas::Drag;
use super::vector::{ACCENT, Picked, activate, dot, guides, line, outline, path_at, path_marks, shape_at};
use super::{App, ViewId};
use crate::blend::BlendMode;
use crate::color::{PX_ZERO, Rgba};
use crate::composite::merge_stroke_tile;
use crate::document::{DocId, Document, StrokeMode, Target};
use crate::selection::{MaskTile, Selection};
use crate::text::{Align, SIZES, TextOptions, with_fonts};
use crate::tiles::{IRect, TILE_AREA, TILE_SHIFT, TileLayer};
use crate::tools::Tool;
use crate::vector::{Affine, Along, Kind, Style, TextObject, Vector, numbers};
use crate::view::ViewTransform;
use eframe::egui::{self, Color32, Key, Modifiers, PointerButton, Pos2, Vec2, vec2};
use std::sync::Arc;

/// How near a path's line the pointer must come for a text to be set
/// along it, in screen points.
const NEAR: f32 = 6.0;

/// Where a text sits on the image.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// From the text's own coordinates to the image's. The text's own
    /// origin is where its first line's baseline starts, or has its
    /// middle or its end, as the lines are aligned.
    pub matrix: Affine,
    /// The path the text runs along instead, if it does.
    pub along: Option<Along>,
}

impl Place {
    fn at(origin: Vec2) -> Place {
        Place { matrix: Affine::translate(origin), along: None }
    }

    /// The point the text hangs from when it is set straight.
    pub fn origin(&self) -> Vec2 {
        self.matrix.apply(Vec2::ZERO)
    }

    /// The same, with the origin moved to a point of the image.
    fn moved_to(&self, origin: Vec2) -> Place {
        Place { matrix: self.matrix.then(&Affine::translate(origin - self.origin())), along: None }
    }
}

/// What the image shows of a text: all that decides how it looks.
#[derive(Clone, PartialEq)]
struct Shown {
    text: String,
    place: Place,
    options: TextOptions,
    color: Rgba,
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
        /// The pixels the text takes up now, and the box round its lines.
        area: IRect,
        frame: [f32; 4],
    },
    /// It is an object on a layer of shapes, and stays text.
    Shape {
        layer: u64,
        object: u64,
        /// The layer's shapes as they were.
        before: Arc<Vector>,
        /// A text that was there already is being changed: the colour it
        /// had, and the foreground colour when it was taken up. It keeps
        /// its colour until another is chosen.
        existing: Option<(Option<[f32; 4]>, Rgba)>,
        /// A layer was made for the text.
        own_layer: bool,
    },
}

/// A text being written, not yet kept.
pub struct Session {
    pub doc: DocId,
    /// The document's revision as the session left it: anything else
    /// changing the image shows as a different one.
    revision: u64,
    mode: Mode,
    pub text: String,
    pub place: Place,
    shown: Option<Shown>,
    /// The box to type in wants the keyboard.
    focus: bool,
}

impl Session {
    fn new(d: &Document, mode: Mode, text: String, place: Place) -> Session {
        Session { doc: d.id, revision: d.revision(), mode, text, place, shown: None, focus: true }
    }

    /// Begin a text that will be painted onto the picture being worked
    /// on. The step it will be is begun here: giving the text up takes
    /// the step back.
    fn paint(d: &mut Document, at: Vec2) -> Session {
        d.checkpoint("Text");
        let mode = Mode::Paint {
            target: d.active_target(),
            original: d.target().clone(),
            selection: d.selection().cloned(),
            lock: d.target_lock(),
            area: IRect::EMPTY,
            frame: [at.x, at.y, at.x, at.y],
        };
        Session::new(d, mode, String::new(), Place::at(at))
    }

    /// Begin a text that stays text: on the active layer if it is a layer
    /// of shapes, else on a new one.
    fn shape(d: &mut Document, place: Place) -> Session {
        d.checkpoint("Text");
        let own_layer = d.active_vector().is_none();
        let layer = if own_layer { d.add_vector_layer_in_step("Text") } else { d.active_layer().id };
        let before = d.vector_of(layer).cloned().unwrap_or_default();
        // What the object will be known by: it is put on afresh each time
        // the text changes, and gets the same number each time.
        let object = (*before).clone().add(Kind::Path(Default::default()), Style::default(), Affine::IDENTITY);
        Session::new(d, Mode::Shape { layer, object, before, existing: None, own_layer }, String::new(), place)
    }

    /// Take up a text that is on the image, to change it. `fg` is the
    /// foreground colour as it stands.
    fn edit(d: &mut Document, layer: u64, object: u64, fg: Rgba) -> Option<Session> {
        let before = d.vector_of(layer)?.clone();
        let o = before.get(object)?;
        let text = o.text()?;
        let (words, place, fill) = (text.text.clone(), Place { matrix: o.matrix, along: text.along }, o.style.fill);
        d.checkpoint("Edit text");
        Some(Session::new(d, Mode::Shape { layer, object, before, existing: Some((fill, fg)), own_layer: false }, words, place))
    }

    /// Nothing but the session has changed the image since it began.
    fn is_live(&self, doc: &Document) -> bool {
        doc.revision() == self.revision
            && match &self.mode {
                Mode::Paint { target, .. } => doc.picture(*target).is_some(),
                Mode::Shape { layer, .. } => doc.vector_of(*layer).is_some(),
            }
    }

    /// The text is this object of this layer.
    fn is_object(&self, layer: u64, object: u64) -> bool {
        matches!(&self.mode, Mode::Shape { layer: l, object: o, .. } if (*l, *o) == (layer, object))
    }

    /// The layer of shapes the text is on, if it stays text.
    fn layer(&self) -> Option<u64> {
        match &self.mode {
            Mode::Shape { layer, .. } => Some(*layer),
            Mode::Paint { .. } => None,
        }
    }

    /// Bring the image up to date with the text and how it is to be set.
    fn show(&mut self, d: &mut Document, options: &TextOptions, color: Rgba) {
        let want = Shown { text: self.text.clone(), place: self.place, options: options.clone(), color };
        if self.shown.as_ref() == Some(&want) {
            return;
        }
        match &mut self.mode {
            Mode::Paint { target, original, selection, lock, area, frame } => {
                let chain = with_fonts(|library| library.chain(options));
                let setting = crate::text::set(&chain, &self.text, options, self.place.origin());
                let mut ink = TileLayer::new(d.width(), d.height());
                let paint = d.state.space.color_from_srgb(Rgba { a: 1.0, ..color }).premul(1.0);
                let inked = setting.paint(&chain, paint, options.antialias, &mut ink);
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
                            merge_stroke_tile(original.tile(tx, ty), stroke, 1.0, mode, *lock, mask, &mut merged);
                            *out.tile_mut(tx, ty) = *merged;
                        }
                    }
                }
                let Some(picture) = d.picture_mut(*target) else { return };
                *picture = out;
                d.damage(area.union(inked));
                *area = inked;
                *frame = setting.frame();
            }
            Mode::Shape { layer, object, before, existing, .. } => {
                let mut next = (**before).clone();
                let options = TextOptions { editable: true, ..options.clone() };
                let kind = Kind::Text(TextObject { text: self.text.clone(), options, along: self.place.along });
                match existing {
                    Some((_, fg)) => {
                        let Some(o) = next.get_mut(*object) else { return };
                        o.kind = kind;
                        o.matrix = self.place.matrix;
                        if color != *fg {
                            o.style.fill = Some(numbers(color));
                        }
                    }
                    None => {
                        next.add(kind, Style::new(Some(color), None, 1.0), self.place.matrix);
                    }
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
    fn apply(self, d: &mut Document) -> Option<(u64, u64)> {
        if !self.is_live(d) {
            return None;
        }
        let blank = self.text.trim().is_empty();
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
            Mode::Shape { existing: None, .. } if blank => {
                d.revert_checkpoint();
                None
            }
            Mode::Shape { layer, object, existing: None, own_layer, .. } => {
                if own_layer && let Some(l) = d.state.layers.iter_mut().find(|l| l.id == layer) {
                    // The layer is called by what it says.
                    let line = self.text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("Text");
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
    fn cancel(self, d: &mut Document) {
        if self.is_live(d) {
            d.revert_checkpoint();
        }
    }

    /// The text is dragged from one place on the image to another, having
    /// been at `start` when the drag began: along its path if it is on
    /// one, else across the image.
    pub(super) fn dragged(&mut self, d: &Document, from: Vec2, at: Vec2, start: Place) {
        let slid = start.along.and_then(|along| {
            let (rail, matrix) = d.vector_of(self.layer()?)?.rail_of(along.path)?;
            let back = matrix.inverse()?;
            Some(Along { path: along.path, offset: along.offset + rail.nearest(back.apply(at))?.0 - rail.nearest(back.apply(from))?.0 })
        });
        self.place = match slid {
            Some(along) => Place { matrix: start.matrix, along: Some(along) },
            // By whole pixels: hard-edged letters stay as they were set.
            None => Place { matrix: start.matrix.then(&Affine::translate((at - from).round())), along: None },
        };
    }
}

/// What a press of the text tool does at a place on an image, when no
/// text is being written.
enum Aim {
    /// Take up the text that is there: the layer's place in the stack,
    /// and the object.
    Edit(usize, u64),
    /// Begin a text along the path that runs by.
    Along(usize, Along),
    /// Begin a text there.
    Free,
}

fn aim(d: &Document, at: Vec2, zoom: f32, editable: bool) -> Aim {
    if d.editing_mask() {
        return Aim::Free;
    }
    if let Some((index, object)) = shape_at(d, at, 2.0 / zoom)
        && d.state.layers[index].vector.as_ref().and_then(|v| v.get(object)).is_some_and(|o| o.text().is_some())
    {
        return Aim::Edit(index, object);
    }
    match path_at(d, at, NEAR / zoom).filter(|_| editable) {
        Some((index, along)) => Aim::Along(index, along),
        None => Aim::Free,
    }
}

impl App {
    /// True while a text is being written and Enter or Esc would settle it.
    pub(super) fn text_pending(&self) -> bool {
        self.text.is_some()
    }

    /// Take the session away, whatever is to become of its text.
    fn text_end(&mut self) -> Option<Box<Session>> {
        let s = self.text.take()?;
        if matches!(self.drag, Drag::Text { .. }) {
            self.drag = Drag::None;
        }
        Some(s)
    }

    /// How text is set: as the options say, but in pixel mode always as
    /// whole pixels on the layer.
    fn text_look(&self) -> TextOptions {
        let mut look = self.tools.text.clone();
        if self.pixel_mode() {
            (look.antialias, look.editable) = (false, false);
        }
        look
    }

    /// Keep the text that is being written.
    pub(super) fn apply_text(&mut self) {
        let Some(mut s) = self.text_end() else { return };
        let (options, color) = (self.text_look(), self.tools.fg);
        let Some(di) = self.doc_index(s.doc) else { return };
        let d = &mut self.docs[di].doc;
        if s.is_live(d) {
            s.show(d, &options, color);
        }
        let doc = s.doc;
        if let Some((layer, object)) = s.apply(d) {
            // The vector tools find it picked.
            self.picked = Some(Picked { doc, layer, object, node: None });
        }
    }

    /// Give up the text that is being written.
    pub(super) fn cancel_text(&mut self) {
        let Some(s) = self.text_end() else { return };
        if let Some(di) = self.doc_index(s.doc) {
            s.cancel(&mut self.docs[di].doc);
        }
    }

    /// Twice a frame, before anything reads the image: a session belongs
    /// to the tool, and to the image as the tool left it.
    pub(super) fn text_guard(&mut self) {
        let look = self.text_look();
        let Some(s) = self.text.as_mut() else { return };
        let doc = self.docs.iter_mut().map(|e| &mut e.doc).find(|d| d.id == s.doc);
        match doc {
            Some(d) if s.is_live(d) => {
                if self.tools.tool == Tool::Text {
                    s.show(d, &look, self.tools.fg);
                } else {
                    self.apply_text();
                }
            }
            // The image changed under it, or is gone.
            _ => {
                self.text_end();
            }
        }
    }

    /// Take up a text that is on the image, to change what it says or how
    /// it is set. The tool's settings become the text's.
    pub(super) fn text_edit(&mut self, di: usize, layer: u64, object: u64) {
        self.apply_text();
        let fg = self.tools.fg;
        let d = &mut self.docs[di].doc;
        let Some(index) = d.state.layers.iter().position(|l| l.id == layer) else { return };
        let Some(options) = d.vector_of(layer).and_then(|v| Some(v.get(object)?.text()?.options.clone())) else { return };
        activate(d, index);
        self.tools.text = TextOptions { editable: self.tools.text.editable, ..options };
        self.text = Session::edit(d, layer, object, fg).map(Box::new);
    }

    /// A press with the tool on a canvas: begin a text there or along the
    /// path that runs by, take up the text that is there, or take hold of
    /// the one being written to move it.
    pub(super) fn text_press(&mut self, view: ViewId, di: usize, t: &ViewTransform, pos: Pos2, button: PointerButton) {
        let at = t.screen_to_doc(pos);
        let doc = self.docs[di].doc.id;
        let editable = self.text_look().editable;
        if self.text.as_ref().is_some_and(|s| s.doc != doc) {
            self.apply_text();
        }
        let aim = aim(&self.docs[di].doc, at, t.zoom, editable);
        // A press on another text leaves the one being written for that one.
        if let (Some(s), Aim::Edit(index, object)) = (&self.text, &aim)
            && !s.is_object(self.docs[di].doc.state.layers[*index].id, *object)
        {
            self.apply_text();
        }
        let mut fresh = false;
        if self.text.is_none() {
            let d = &self.docs[di].doc;
            match aim {
                Aim::Edit(index, object) => {
                    let layer = d.state.layers[index].id;
                    self.text_edit(di, layer, object);
                }
                Aim::Along(index, along) => {
                    let d = &mut self.docs[di].doc;
                    activate(d, index);
                    // Off the path it would stand where it was begun.
                    let place = Place { along: Some(along), ..Place::at(at.round()) };
                    self.text = Some(Box::new(Session::shape(d, place)));
                }
                // On a layer of shapes text is a shape; on paint it is one if asked.
                Aim::Free if !d.editing_mask() && (editable || d.active_layer().vector.is_some()) => {
                    if d.active_vector().is_some() && !d.target_shown() {
                        return self.notify("The active layer is hidden. Show it or pick another layer to work on.");
                    }
                    self.text = Some(Box::new(Session::shape(&mut self.docs[di].doc, Place::at(at.round()))));
                }
                Aim::Free => {
                    if !d.target_shown() {
                        return self.notify("The active layer is hidden. Show it or pick another layer to work on.");
                    }
                    if !self.can_edit() {
                        return;
                    }
                    self.text = Some(Box::new(Session::paint(&mut self.docs[di].doc, at)));
                }
            }
            fresh = true;
        }
        let Some(s) = self.text.as_ref() else { return };
        // Where a click, as against a drag, puts the text being written:
        // on the path that runs by, or with its origin where the click is.
        let near = s.layer().and_then(|layer| self.docs[di].doc.vector_of(layer)?.path_near(at, NEAR / t.zoom));
        let click = match near {
            Some((path, offset)) => Place { matrix: s.place.matrix, along: Some(Along { path, offset }) },
            None if s.layer().is_some() => s.place.moved_to(at.round()),
            None => s.place.moved_to(at),
        };
        self.drag = Drag::Text { view, button, from: at, start: s.place, click, moved: false, fresh };
    }

    /// The text was let go: a click moves it to where the click was.
    pub(super) fn text_release(&mut self, drag: Drag) {
        let Drag::Text { click, moved, fresh, .. } = drag else { return };
        let Some(s) = self.text.as_mut() else { return };
        if !moved && !fresh {
            s.place = click;
        }
        // Typing goes on where it left off.
        s.focus = true;
    }

    /// The drag was given up: the text goes back to where it was.
    pub(super) fn text_drag_cancel(&mut self, drag: Drag) {
        let Drag::Text { start, fresh, .. } = drag else { return };
        if fresh {
            self.cancel_text();
        } else if let Some(s) = self.text.as_mut() {
            s.place = start;
            s.focus = true;
        }
    }

    // --------------------------------------------------------- interface

    /// The tool's part of the option bar.
    pub(super) fn text_options(&mut self, ui: &mut egui::Ui) {
        let active = self.text.is_some();
        let mut options = self.tools.text.clone();
        let mut filter = std::mem::take(&mut self.ui.font_filter);

        let faces = with_fonts(|library| {
            let family = egui::ComboBox::from_id_salt("specks-text-family")
                .selected_text(&options.family)
                .width(190.0)
                .height(420.0)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show_ui(ui, |ui| {
                    ui.set_min_width(240.0);
                    let find = ui.add(egui::TextEdit::singleline(&mut filter).hint_text("Find a font").desired_width(f32::INFINITY));
                    if !find.has_focus() && filter.is_empty() && ui.memory(|m| m.focused().is_none()) {
                        find.request_focus();
                    }
                    let wanted = filter.to_lowercase();
                    let names: Vec<&String> = library.families().iter().filter(|name| name.to_lowercase().contains(&wanted)).collect();
                    if names.is_empty() {
                        ui.label(egui::RichText::new("No font is called that").weak());
                    }
                    let mut picked = None;
                    egui::ScrollArea::vertical().max_height(360.0).show_rows(ui, 18.0, names.len(), |ui, rows| {
                        for name in &names[rows] {
                            if ui.selectable_label(**name == options.family, name.as_str()).clicked() {
                                picked = Some((*name).clone());
                            }
                        }
                    });
                    if let Some(name) = picked {
                        options.family = name;
                        ui.close();
                    }
                });
            // The list opens on all the fonts each time.
            if family.inner.is_none() {
                filter.clear();
            }
            family.response.on_hover_text("The font. The first two come with Specks; the rest are the ones on this computer.");
            // The same weight and slope in the new family, if it has them.
            options.face = library.nearest_face(&options.family, &options.face);
            library.faces(&options.family)
        });
        ui.add_enabled_ui(faces.len() > 1, |ui| {
            egui::ComboBox::from_id_salt("specks-text-face").selected_text(&options.face).width(110.0).show_ui(ui, |ui| {
                for face in &faces {
                    ui.selectable_value(&mut options.face, face.clone(), face);
                }
            });
        });
        ui.add(egui::DragValue::new(&mut options.size).range(SIZES).speed(0.5).max_decimals(0).suffix(" px"))
            .on_hover_text("The size of the letters: the height of the font's em square");
        ui.separator();
        for align in Align::ALL {
            ui.selectable_value(&mut options.align, align, align.name());
        }
        ui.separator();
        ui.label("Lines");
        ui.add(egui::DragValue::new(&mut options.line_height).range(0.5..=4.0).speed(0.01).max_decimals(2).suffix("×"))
            .on_hover_text("How far apart the lines are, as a multiple of what the font asks for");
        ui.label("Letters");
        ui.add(egui::DragValue::new(&mut options.spacing).range(-50.0..=500.0).speed(0.2).max_decimals(1).suffix(" px"))
            .on_hover_text("Extra room after every letter");
        // In pixel mode there is no choice about either.
        if !self.pixel_mode() {
            ui.checkbox(&mut options.antialias, "Smooth")
                .on_hover_text("Smooth the edges of the letters. Off, each pixel is inked or it is not.");
            ui.add_enabled(!active, egui::Checkbox::new(&mut options.editable, "Editable"))
                .on_hover_text(
                    "Keep the text as text, on a layer of shapes: it can be taken up again and changed, arranged with the Vector tab's \
                 tools, and set along a path. Off, it is painted onto the active layer.",
                )
                .on_disabled_hover_text("What the text becomes was settled when it was begun");
        }
        ui.separator();
        let apply = ui.add_enabled(active, egui::Button::new("Apply")).on_hover_text("Keep the text  (Ctrl+Enter)").clicked();
        let cancel = ui.add_enabled(active, egui::Button::new("Cancel")).on_hover_text("Give the text up  (Esc)").clicked();

        self.ui.font_filter = filter;
        self.tools.text = options;
        if apply {
            self.apply_text();
        } else if cancel {
            self.cancel_text();
        }
    }

    /// The box the text is typed in, while one is being written.
    pub(super) fn text_window(&mut self, ctx: &egui::Context) {
        if self.text.is_none() {
            return;
        }
        // Ctrl+Enter and Esc settle the text; the box would otherwise
        // take the one for a new line and the other for losing interest.
        let (mut apply, mut cancel) = (false, false);
        let box_id = egui::Id::unique("specks-text-box");
        if ctx.memory(|m| m.has_focus(box_id)) {
            ctx.input_mut(|i| {
                apply = i.consume_key(Modifiers::COMMAND, Key::Enter);
                cancel = i.consume_key(Modifiers::NONE, Key::Escape);
            });
        }
        let Some(s) = self.text.as_mut() else { return };
        let hint = if s.place.along.is_some() { "Drag on the image to slide it" } else { "Drag on the image to move it" };
        let at = self.mdi_rect.right_top() + vec2(-340.0, 16.0);
        egui::Window::new("Text")
            .id(egui::Id::unique("specks-text"))
            .order(egui::Order::Foreground)
            .default_pos(at)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                let edit = ui.add(
                    egui::TextEdit::multiline(&mut s.text).id(box_id).desired_rows(3).desired_width(300.0).hint_text("Type the text here"),
                );
                if std::mem::take(&mut s.focus) {
                    edit.request_focus();
                }
                ui.horizontal(|ui| {
                    apply |= ui.button("Apply").on_hover_text("Keep the text  (Ctrl+Enter)").clicked();
                    cancel |= ui.button("Cancel").on_hover_text("Give the text up  (Esc)").clicked();
                    ui.label(egui::RichText::new(hint).weak());
                });
            });
        if apply {
            self.apply_text();
        } else if cancel {
            self.cancel_text();
        }
    }

    /// Mark where the text sits on a canvas showing `doc`: the box round
    /// its lines and the point it hangs from, or the path it runs along.
    /// With the pointer over the canvas, mark what a click would take up:
    /// a text that is there, or a path a text would be set along.
    pub(super) fn text_overlay(&self, painter: &egui::Painter, t: &ViewTransform, doc: DocId, pointer: Option<Pos2>) {
        if self.tools.tool != Tool::Text {
            return;
        }
        let Some(d) = self.doc_index(doc).map(|di| &self.docs[di].doc) else { return };
        guides(painter, t, d);
        let at = pointer.filter(|_| self.drag.is_none()).map(|pos| t.screen_to_doc(pos));
        let boxed = |corners: [Vec2; 4]| {
            let corners = corners.map(|c| t.doc_to_screen(c)).to_vec();
            for (width, color) in [(2.0, Color32::from_black_alpha(70)), (1.0, Color32::from_white_alpha(170))] {
                painter.add(egui::Shape::closed_line(corners.clone(), egui::Stroke::new(width, color)));
            }
        };
        // The point the text hangs from.
        let hung = |origin: Vec2| {
            let c = t.doc_to_screen(origin);
            painter.circle_filled(c, 3.5, Color32::from_black_alpha(160));
            painter.circle_filled(c, 2.0, Color32::WHITE);
        };
        let Some(s) = self.text.as_ref().filter(|s| s.doc == doc) else {
            // What a click would take up.
            match at.map(|at| aim(d, at, t.zoom, self.text_look().editable)) {
                Some(Aim::Edit(index, object)) => {
                    if let Some(v) = &d.state.layers[index].vector
                        && let Some(o) = v.get(object)
                    {
                        match v.frame(o) {
                            Some(frame) => line(painter, frame.corners().map(|c| t.doc_to_screen(c)).to_vec(), true, ACCENT),
                            None => outline(painter, t, v, o, ACCENT),
                        }
                    }
                }
                Some(Aim::Along(index, along)) => {
                    if let Some(v) = &d.state.layers[index].vector
                        && let Some(host) = v.get(along.path)
                    {
                        outline(painter, t, v, host, ACCENT);
                        if let Some((rail, matrix)) = v.rail_of(along.path)
                            && let Some((on, _)) = rail.at(along.offset)
                        {
                            dot(painter, t.doc_to_screen(matrix.apply(on)), 3.5, Color32::WHITE);
                        }
                    }
                }
                _ => {}
            }
            return;
        };
        match &s.mode {
            Mode::Paint { frame, .. } => {
                let [x0, y0, x1, y1] = *frame;
                let pad = 4.0 / t.zoom.max(0.01);
                boxed([vec2(x0 - pad, y0 - pad), vec2(x1 + pad, y0 - pad), vec2(x1 + pad, y1 + pad), vec2(x0 - pad, y1 + pad)]);
                hung(s.place.origin());
            }
            Mode::Shape { layer, object, .. } => {
                let Some(v) = d.vector_of(*layer) else { return };
                let Some(o) = v.get(*object) else { return };
                match v.frame(o) {
                    Some(frame) => {
                        boxed(frame.corners());
                        hung(s.place.origin());
                    }
                    None => path_marks(painter, t, v, o),
                }
                // A click by another path would set the text along that one.
                if let Some(at) = at
                    && let Some((path, _)) = v.path_near(at, NEAR / t.zoom)
                    && s.place.along.is_none_or(|along| along.path != path)
                    && let Some(host) = v.get(path)
                {
                    outline(painter, t, v, host, ACCENT);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::selection::SelectOp;
    use crate::vector::Path;

    fn painted(d: &mut Document, options: &TextOptions, at: Vec2, text: &str) -> Session {
        let mut s = Session::paint(d, at);
        s.text = text.to_owned();
        s.show(d, options, Rgba::BLACK);
        s
    }

    fn written(d: &mut Document, options: &TextOptions, place: Place, text: &str) -> Session {
        let mut s = Session::shape(d, place);
        s.text = text.to_owned();
        s.show(d, options, Rgba::BLACK);
        s
    }

    /// The text object of a layer, and how many objects the layer has.
    fn text_of(d: &Document, layer: u64, object: u64) -> (TextObject, Style, usize) {
        let v = d.vector_of(layer).unwrap();
        let o = v.get(object).unwrap();
        (o.text().unwrap().clone(), o.style, v.objects.len())
    }

    #[test]
    fn a_text_stays_text_on_a_layer_of_shapes_and_is_one_step() {
        let options = TextOptions::default();
        let mut d = Document::new(1, "x", 300, 200, None);
        let mut s = written(&mut d, &options, Place::at(vec2(40.0, 100.0)), "Hello\nthere");
        assert_eq!((d.state.layers.len(), d.undo_depth()), (2, 1));
        assert!(d.active_vector().is_some());
        let first = d.active_layer().pixels.content_bounds();
        assert!(!first.is_empty() && first.x0 >= 38 && first.y1 > 100, "{first:?}");
        // Typing and moving change the picture and take no steps.
        s.place = Place::at(vec2(140.0, 60.0));
        s.show(&mut d, &options, Rgba::BLACK);
        let moved = d.active_layer().pixels.content_bounds();
        assert_eq!((moved.x0 - first.x0, moved.y0 - first.y0), (100, -40));
        assert_eq!((moved.width(), moved.height()), (first.width(), first.height()));
        assert_eq!(d.undo_depth(), 1);
        assert!(s.is_live(&d));
        let (layer, object) = s.apply(&mut d).expect("the text is an object");
        assert_eq!(d.active_layer().id, layer);
        assert_eq!(d.active_layer().name, "Hello");
        assert_eq!(d.undo_label(), Some("Text"));
        let (text, style, count) = text_of(&d, layer, object);
        assert_eq!((text.text.as_str(), count), ("Hello\nthere", 1));
        assert_eq!(style.fill(), Some(Rgba::BLACK));
        // One step back and the layer is gone; forward and it is there.
        assert!(d.undo());
        assert_eq!(d.state.layers.len(), 1);
        assert!(d.redo());
        assert_eq!(d.active_layer().pixels.content_bounds(), moved);
        // The next text goes onto the same layer, which keeps its name.
        let s = written(&mut d, &options, Place::at(vec2(20.0, 180.0)), "More");
        let (_, other) = s.apply(&mut d).unwrap();
        assert_ne!(other, object);
        assert_eq!((d.state.layers.len(), d.active_layer().name.as_str()), (2, "Hello"));
        assert_eq!(text_of(&d, layer, other).2, 2);
    }

    #[test]
    fn a_text_given_up_leaves_nothing() {
        let options = TextOptions::default();
        let mut d = Document::new(1, "x", 200, 120, None);
        d.add_layer();
        d.undo();
        d.mark_saved();
        let before = d.state.layers[0].pixels.clone();
        let s = written(&mut d, &options, Place::at(vec2(20.0, 60.0)), "Gone");
        assert!(d.is_modified());
        s.cancel(&mut d);
        assert_eq!((d.state.layers.len(), d.undo_depth()), (1, 0));
        assert!(!d.is_modified() && d.state.layers[0].pixels.diff_rect(&before).is_empty());
        // What could be redone before the text was begun still can be.
        assert_eq!(d.redo_label(), Some("Add layer"));
        // A text with nothing in it goes the same way when it is kept,
        // whether it was to be a shape or paint.
        let s = written(&mut d, &options, Place::at(vec2(20.0, 60.0)), "  \n");
        assert!(s.apply(&mut d).is_none());
        assert_eq!((d.state.layers.len(), d.undo_depth()), (1, 0));
        let s = painted(&mut d, &options, vec2(20.0, 60.0), "");
        assert!(s.apply(&mut d).is_none());
        assert_eq!((d.state.layers.len(), d.undo_depth()), (1, 0));
        // A session the image has moved on from does nothing to it.
        let s = written(&mut d, &options, Place::at(vec2(20.0, 60.0)), "Late");
        d.add_layer();
        assert!(!s.is_live(&d));
        s.cancel(&mut d);
        assert_eq!((d.state.layers.len(), d.undo_depth()), (3, 2));
    }

    #[test]
    fn painted_text_keeps_to_the_selection() {
        let options = TextOptions { editable: false, size: 80.0, ..TextOptions::default() };
        let mut d = Document::new(1, "x", 320, 160, Some(Rgba::WHITE));
        // On the background, not the empty layer above it.
        d.state.active = 0;
        let white = d.target().get(5, 5);
        d.select(Selection::from_rect(320, 160, IRect::new(0, 0, 100, 160)), SelectOp::Replace, "Select");
        let s = painted(&mut d, &options, vec2(10.0, 110.0), "MMMMMM");
        assert_eq!(d.state.layers.len(), 2);
        let dark = |d: &Document, x0: i32, x1: i32| {
            (x0..x1).flat_map(|x| (0..160).map(move |y| (x, y))).filter(|&(x, y)| d.target().get(x, y) != white).count()
        };
        assert!(dark(&d, 0, 100) > 500);
        assert_eq!(dark(&d, 100, 320), 0);
        assert!(s.apply(&mut d).is_none());
        assert_eq!(d.undo_label(), Some("Text"));
        assert!(d.undo() && d.undo());
        assert_eq!(dark(&d, 0, 320), 0);
    }

    #[test]
    fn a_text_is_taken_up_again_and_changed() {
        let options = TextOptions::default();
        let red = Rgba { r: 1.0, g: 0.0, b: 0.0, a: 1.0 };
        let mut d = Document::new(1, "x", 400, 200, None);
        let s = written(&mut d, &options, Place::at(vec2(30.0, 100.0)), "Hello");
        let (layer, object) = s.apply(&mut d).unwrap();
        let short = d.active_layer().pixels.content_bounds();

        // Taken up, it says what it said, and sits where it sat.
        let mut s = Session::edit(&mut d, layer, object, red).unwrap();
        assert_eq!((s.text.as_str(), s.place), ("Hello", Place::at(vec2(30.0, 100.0))));
        assert!(s.is_object(layer, object));
        assert_eq!((d.undo_depth(), d.undo_label()), (2, Some("Edit text")));
        // More words in bigger letters, and still the colour it had: the
        // foreground colour is not the text's until it is changed.
        let bigger = TextOptions { size: 60.0, ..options.clone() };
        s.text.push_str(" there");
        s.show(&mut d, &bigger, red);
        assert_eq!(s.apply(&mut d), Some((layer, object)));
        let (text, style, count) = text_of(&d, layer, object);
        assert_eq!((text.text.as_str(), text.options.size, count), ("Hello there", 60.0, 1));
        assert_eq!(style.fill(), Some(Rgba::BLACK));
        let long = d.active_layer().pixels.content_bounds();
        assert!(long.width() > short.width() * 2 && long.height() > short.height(), "{short:?} {long:?}");
        assert_eq!((d.undo_depth(), d.undo_label()), (2, Some("Edit text")));
        // A step back and it is the short one again.
        assert!(d.undo());
        assert_eq!(text_of(&d, layer, object).0.text, "Hello");
        assert_eq!(d.active_layer().pixels.content_bounds(), short);
        assert!(d.redo());

        // Taken up and put down unchanged, there is no step to take back.
        let mut s = Session::edit(&mut d, layer, object, red).unwrap();
        s.show(&mut d, &bigger, red);
        assert_eq!(s.apply(&mut d), Some((layer, object)));
        assert_eq!(d.undo_depth(), 2);
        // Another colour chosen while it is in hand is the text's.
        let mut s = Session::edit(&mut d, layer, object, Rgba::BLACK).unwrap();
        s.show(&mut d, &bigger, red);
        s.apply(&mut d);
        assert_eq!(text_of(&d, layer, object).1.fill(), Some(red));
        assert_eq!(d.undo_depth(), 3);
        // Given up, it is as it was.
        let mut s = Session::edit(&mut d, layer, object, red).unwrap();
        s.text = "Never".into();
        s.place = Place::at(vec2(200.0, 50.0));
        s.show(&mut d, &bigger, red);
        assert_eq!(text_of(&d, layer, object).0.text, "Never");
        s.cancel(&mut d);
        assert_eq!(text_of(&d, layer, object).0.text, "Hello there");
        assert_eq!((d.undo_depth(), d.active_layer().pixels.content_bounds()), (3, long));
        // With nothing left to say, it goes: and a step back returns it.
        let mut s = Session::edit(&mut d, layer, object, red).unwrap();
        s.text.clear();
        s.show(&mut d, &bigger, red);
        assert!(s.apply(&mut d).is_none());
        assert!(d.vector_of(layer).unwrap().objects.is_empty() && d.active_layer().pixels.content_bounds().is_empty());
        assert!(d.undo());
        assert_eq!(text_of(&d, layer, object).0.text, "Hello there");
    }

    #[test]
    fn a_text_is_set_along_a_path_and_slides_on_it() {
        let options = TextOptions::default();
        let mut d = Document::new(1, "x", 400, 300, None);
        d.add_vector_layer();
        let layer = d.active_layer().id;
        let mut path = 0;
        d.edit_vector(layer, "draw", |v| {
            let line = Path::polygon(&[vec2(200.0, 20.0), vec2(200.0, 280.0)], false);
            path = v.add(Kind::Path(line), Style::new(None, Some(Rgba::BLACK), 1.0), Affine::IDENTITY);
        });
        let along = |offset: f32| Some(Along { path, offset });
        // On a line that runs down the image the letters lie on their sides.
        let mut s = written(&mut d, &options, Place { along: along(40.0), ..Place::at(vec2(200.0, 60.0)) }, "Down");
        // On the path's own layer: a text and its path are of one layer.
        assert_eq!((d.state.layers.len(), d.undo_depth()), (2, 3));
        let object = s.layer().map(|l| d.vector_of(l).unwrap().objects.last().unwrap().id).unwrap();
        assert!(s.is_object(layer, object));
        let inked = |d: &Document| {
            let v = d.vector_of(layer).unwrap();
            let mut b = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
            for p in v.lines(v.get(object).unwrap()).iter().flat_map(|(line, _)| line) {
                b = [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)];
            }
            b
        };
        let first = inked(&d);
        assert!(first[3] - first[1] > 2.0 * (first[2] - first[0]), "{first:?}");
        assert!((first[1] - 60.0).abs() < 6.0 && first[2] > 200.0 && first[0] > 150.0, "{first:?}");
        // Dragged, it goes along the line however the pointer strays from it.
        let start = s.place;
        s.dragged(&d, vec2(230.0, 100.0), vec2(120.0, 150.0), start);
        assert_eq!(s.place, Place { along: along(90.0), ..start });
        s.show(&mut d, &options, Rgba::BLACK);
        let slid = inked(&d);
        assert!((slid[1] - first[1] - 50.0).abs() < 0.01 && (slid[0] - first[0]).abs() < 0.01, "{first:?} {slid:?}");
        // Off the path, it is dragged across the image like any other.
        let free = Place::at(vec2(60.0, 200.0));
        s.dragged(&d, vec2(10.0, 10.0), vec2(40.4, 0.2), free);
        assert_eq!(s.place, Place::at(vec2(90.0, 190.0)));
        s.place = Place { along: along(90.0), ..start };
        assert_eq!(s.apply(&mut d), Some((layer, object)));
        assert_eq!((d.undo_depth(), d.undo_label()), (3, Some("Text")));
        assert_eq!(text_of(&d, layer, object).0.along, along(90.0));
    }

    #[test]
    fn a_press_takes_up_a_text_or_a_path_or_begins_afresh() {
        let options = TextOptions::default();
        let mut d = Document::new(1, "x", 400, 300, Some(Rgba::WHITE));
        d.add_vector_layer();
        let layer = d.active_layer().id;
        let index = d.state.active;
        let mut path = 0;
        d.edit_vector(layer, "draw", |v| {
            let line = Path::polygon(&[vec2(50.0, 250.0), vec2(350.0, 250.0)], false);
            path = v.add(Kind::Path(line), Style::new(None, Some(Rgba::BLACK), 1.0), Affine::IDENTITY);
        });
        let s = written(&mut d, &options, Place::at(vec2(60.0, 100.0)), "Here");
        let (_, object) = s.apply(&mut d).unwrap();
        let taken = |d: &Document, at: Vec2, editable: bool| match aim(d, at, 1.0, editable) {
            Aim::Edit(i, o) => format!("edit {i} {o}"),
            Aim::Along(i, along) => format!("along {i} {} {:.0}", along.path, along.offset),
            Aim::Free => "free".to_owned(),
        };
        // Anywhere in the box round a text's lines takes the text up.
        assert_eq!(taken(&d, vec2(80.0, 85.0), true), format!("edit {index} {object}"));
        assert_eq!(taken(&d, vec2(80.0, 85.0), false), format!("edit {index} {object}"));
        // By a path's line a text is set along it, from there: if text is to stay text.
        assert_eq!(taken(&d, vec2(150.0, 254.0), true), format!("along {index} {path} 100"));
        assert_eq!(taken(&d, vec2(150.0, 254.0), false), "free");
        assert_eq!(taken(&d, vec2(150.0, 262.0), true), "free");
        assert_eq!(taken(&d, vec2(300.0, 150.0), true), "free");
        // The layer under the active one is found as well; a hidden one is not.
        d.state.active = 0;
        assert_eq!(taken(&d, vec2(80.0, 85.0), true), format!("edit {index} {object}"));
        d.state.layers[index].visible = false;
        assert_eq!(taken(&d, vec2(80.0, 85.0), true), "free");
        assert_eq!(taken(&d, vec2(150.0, 254.0), true), "free");
    }
}
