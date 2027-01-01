//! The text tool: text typed straight onto the image, at a caret.
//!
//! Kept as text, it is an object on a layer of shapes: it can be taken up
//! again and changed, arranged with the vector tools, and set along a
//! path. Or it is painted onto the active layer, and is paint from then on.

mod session;

use super::canvas::Drag;
use super::vector::{ACCENT, Picked, activate, dot, guides, line, outline, path_at, path_marks, shape_at};
use super::{App, ViewId};
use crate::document::{DocId, Document};
use crate::keymap::{Action, Shortcut};
use crate::text::{Align, Axis, SIZES, TextOptions, Words, hyphens, with_fonts};
use crate::tools::Tool;
use crate::vector::Along;
use crate::vector::balloon::{Balloon, Form, Tail};
use crate::view::ViewTransform;
use eframe::egui::{self, Color32, CursorIcon, Key, Modifiers, PointerButton, Pos2, Vec2};
use session::{Edit, PAD, Zone};
pub use session::{Place, Session};
use std::ops::Range;

/// How near a path's line the pointer must come for a text to be set
/// along it, in screen points.
const NEAR: f32 = 6.0;

/// What a drag with the tool does to the text being written.
#[derive(Clone)]
pub enum Hold {
    /// It was begun by the press: dragging draws the box it wraps in, or
    /// slides it along its path.
    Begin,
    /// Dragging moves it.
    Move,
    /// Dragging pulls one side of its box, which was this wide: the right
    /// one, or the left.
    Side(bool, [f32; 4]),
    /// Dragging pulls the tail of its balloon, which was this.
    Tail(Option<Tail>),
    /// Dragging picks letters, or after more clicks words or lines, from
    /// these on.
    Pick(Range<usize>, u8),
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

/// What goes round the text: a balloon of speech, and how it looks.
fn balloon_menu(ui: &mut egui::Ui, options: &mut TextOptions, on_path: bool) {
    let (balloon, align) = (&mut options.balloon, &mut options.align);
    let name = balloon.as_ref().map_or("No balloon", |b| b.form.name());
    let button = egui::containers::menu::MenuButton::new(format!("{name} ⏷"))
        .config(egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside));
    let menu = |ui: &mut egui::Ui| {
        ui.set_width(210.0);
        ui.horizontal_wrapped(|ui| {
            if ui.selectable_label(balloon.is_none(), "None").clicked() {
                *balloon = None;
            }
            for form in Form::ALL {
                if ui.selectable_label(balloon.as_ref().is_some_and(|b| b.form == form), form.name()).clicked() {
                    // What is told comes from nobody in the picture.
                    let tail = (form != Form::Box).then_some(Tail::USUAL);
                    if balloon.is_none() && form != Form::Box && *align == Align::Left {
                        *align = Align::Centre;
                    }
                    let b = balloon.get_or_insert_with(|| Box::new(Balloon { tail, ..Default::default() }));
                    b.form = form;
                }
            }
        });
        let Some(b) = balloon else { return };
        ui.separator();
        ui.spacing_mut().slider_width = 110.0;
        ui.add(egui::Slider::new(&mut b.room, 0.0..=3.0).fixed_decimals(2).text("Room"))
            .on_hover_text("Between the letters and the edge, in heights of the letters");
        ui.add(egui::Slider::new(&mut b.width, 0.0..=30.0).logarithmic(true).smallest_positive(0.5).max_decimals(1).text("Line"));
        for (colour, name) in [(&mut b.fill, "Paper"), (&mut b.line, "Line colour")] {
            ui.horizontal(|ui| {
                let [r, g, b, a] = colour.map(|v| (v * 255.0).round() as u8);
                let mut shown = Color32::from_rgba_unmultiplied(r, g, b, a);
                if ui.color_edit_button_srgba(&mut shown).changed() {
                    *colour = shown.to_srgba_unmultiplied().map(|v| f32::from(v) / 255.0);
                }
                ui.label(name);
            });
        }
        let mut tail = b.tail.is_some();
        if ui.checkbox(&mut tail, "Tail").on_hover_text("Pull the dot at its tip to where it is to point").changed() {
            b.tail = tail.then_some(Tail::USUAL);
        }
    };
    ui.add_enabled_ui(!on_path, |ui| button.ui(ui, menu)).response.on_hover_text("A balloon round the text, for comics");
}

impl App {
    /// True while a text is being written and Ctrl+Enter or Esc would settle it.
    pub(super) fn text_pending(&self) -> bool {
        self.text.is_some()
    }

    /// True while what is typed goes into a text on the image.
    pub(super) fn text_typing(&self, ctx: &egui::Context) -> bool {
        self.text.is_some()
            && self.tools.tool == Tool::Text
            && !self.popup_open
            && !self.dialogs.any_open()
            && self.pending_close.is_none()
            && !ctx.text_edit_focused()
    }

    /// Take the session away, whatever is to become of its text.
    fn text_end(&mut self) -> Option<Box<Session>> {
        let s = self.text.take()?;
        if matches!(self.drag, Drag::Text { .. }) {
            self.drag = Drag::None;
        }
        Some(s)
    }

    /// Keep the text that is being written.
    pub(super) fn apply_text(&mut self) {
        let pixels = self.pixel_mode();
        let Some(mut s) = self.text_end() else { return };
        let Some(di) = self.doc_index(s.doc) else { return };
        let d = &mut self.docs[di].doc;
        if s.is_live(d) {
            s.follow(&mut self.tools.text, self.tools.fg);
            s.show(d, pixels);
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

    /// Take back the last thing done to the text being written, or do it
    /// again. With nothing left to take back the text is given up.
    pub(super) fn text_back(&mut self, again: bool) {
        let Some(s) = self.text.as_mut() else { return };
        if !s.back(again) && !again {
            self.cancel_text();
            self.notify("Text cancelled");
        }
        // The settings are the text's again.
        if let Some(s) = self.text.as_mut() {
            s.lead(&mut self.tools.text);
        }
    }

    /// Twice a frame, before anything reads the image: a session belongs
    /// to the tool, and to the image as the tool left it.
    pub(super) fn text_guard(&mut self) {
        let pixels = self.pixel_mode();
        let Some(s) = self.text.as_mut() else { return };
        s.now = self.now;
        let doc = self.docs.iter_mut().map(|e| &mut e.doc).find(|d| d.id == s.doc);
        match doc {
            Some(d) if s.is_live(d) => {
                if self.tools.tool == Tool::Text {
                    s.follow(&mut self.tools.text, self.tools.fg);
                    s.show(d, pixels);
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
        if d.vector_of(layer).and_then(|v| v.get(object)?.text()).is_none() {
            return;
        }
        activate(d, index);
        self.text = Session::edit(d, layer, object, fg).map(Box::new);
        if let Some(s) = self.text.as_mut() {
            s.now = self.now;
            s.lead(&mut self.tools.text);
        }
    }

    /// Before the frame begins: Tab is a letter here, not the way from one
    /// button to the next.
    pub(super) fn text_tab(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if !self.text_typing(ctx) {
            return;
        }
        let Some(s) = self.text.as_mut() else { return };
        input.events.retain(|event| match event {
            egui::Event::Key { key: Key::Tab, pressed, modifiers, .. } if modifiers.is_none() => {
                if *pressed {
                    s.key(Key::Tab, *modifiers);
                }
                false
            }
            _ => true,
        });
    }

    /// The keys that write the text. What is left of them are commands.
    pub(super) fn text_keys(&mut self, ctx: &egui::Context) {
        let (mut apply, mut cancel, mut back) = (false, false, None);
        let mut copied: Option<Words> = None;
        let (Some(s), keymap, clip) = (self.text.as_mut(), &self.keymap, &self.text_clip) else { return };
        s.now = self.now;
        ctx.input_mut(|i| {
            i.events.retain(|event| {
                match event {
                    egui::Event::Text(text) => s.insert(text),
                    egui::Event::Ime(ime) => match ime {
                        egui::ImeEvent::Preedit { text, .. } => s.compose(text),
                        egui::ImeEvent::Commit(text) => s.insert(text),
                        egui::ImeEvent::DeleteSurrounding { before_chars, after_chars } => s.delete_around(*before_chars, *after_chars),
                        #[allow(deprecated)]
                        egui::ImeEvent::Enabled | egui::ImeEvent::Disabled => {}
                    },
                    egui::Event::Copy => copied = s.picked_words(),
                    egui::Event::Cut => {
                        copied = s.picked_words();
                        s.delete_picked();
                    }
                    egui::Event::Paste(text) => {
                        let text = text.replace("\r\n", "\n").replace('\r', "\n");
                        // Letters copied from a text here keep their look.
                        match clip.as_ref().filter(|clip| clip.text == text) {
                            Some(words) => s.insert_words(words),
                            None => s.insert_words(&text.as_str().into()),
                        }
                    }
                    egui::Event::PasteImage(_) => {}
                    egui::Event::Key { key, pressed: true, modifiers, .. } => {
                        let action = keymap.action_for(Shortcut::pressed(*modifiers, *key));
                        match (key, action) {
                            (Key::Enter, _) if modifiers.command => apply = true,
                            (Key::Escape, _) => cancel = true,
                            (_, Some(Action::Undo)) => back = Some(false),
                            (_, Some(Action::Redo)) => back = Some(true),
                            _ if s.key(*key, *modifiers) => {}
                            _ => return modifiers.command || modifiers.ctrl || modifiers.alt,
                        }
                    }
                    _ => return true,
                }
                false
            });
        });
        if let Some(words) = copied {
            ctx.copy_text(words.text.clone());
            self.text_clip = Some(words);
        }
        // Where the caret is now says what the settings show.
        if let Some(s) = self.text.as_mut() {
            s.lead(&mut self.tools.text);
        }
        if apply {
            self.apply_text();
        } else if cancel {
            self.cancel_text();
            self.notify("Text cancelled");
        } else if let Some(again) = back {
            self.text_back(again);
        }
    }

    /// A press with the tool on a canvas: begin a text there or along the
    /// path that runs by, take up the text that is there, or take hold of
    /// the one being written.
    pub(super) fn text_press(
        &mut self,
        view: ViewId,
        di: usize,
        t: &ViewTransform,
        pos: Pos2,
        button: PointerButton,
        modifiers: Modifiers,
    ) {
        let (at, point) = (t.screen_to_doc(pos), 1.0 / t.zoom);
        let doc = self.docs[di].doc.id;
        let editable = self.tools.text.editable && !self.pixel_mode();
        if self.text.as_ref().is_some_and(|s| s.doc != doc) {
            self.apply_text();
        }
        // The text being written comes first.
        if let Some(s) = self.text.as_mut() {
            s.now = self.now;
            let d = &self.docs[di].doc;
            if s.tail_tip().is_some_and(|tip| (tip - at).length() <= 7.0 * point) {
                let was = self.tools.text.balloon.as_ref().and_then(|b| b.tail);
                let start = s.place;
                self.drag = Drag::Text { view, button, from: at, start, hold: Hold::Tail(was), moved: false };
                return;
            }
            let zone = match s.zone(d, at, point) {
                _ if modifiers.command || modifiers.ctrl => Zone::Edge,
                // There is nothing to put a caret in yet.
                Zone::Inside if s.words.text.is_empty() => Zone::Outside,
                zone => zone,
            };
            let hold = match zone {
                Zone::Inside => {
                    let (from, clicks) = s.press(d, at, modifiers.shift, point);
                    Some(Hold::Pick(from, clicks))
                }
                Zone::Edge => Some(Hold::Move),
                Zone::Side(right) => Some(Hold::Side(right, s.frame())),
                Zone::Outside => None,
            };
            if let Some(hold) = hold {
                if matches!(hold, Hold::Move | Hold::Side(..)) {
                    s.note(Edit::Other);
                }
                let start = s.place;
                self.drag = Drag::Text { view, button, from: at, start, hold, moved: false };
                return;
            }
            // A click by a path sets the text along it.
            let near = s.layer().and_then(|layer| d.vector_of(layer)?.path_near(at, NEAR * point));
            if let Some((path, offset)) = near {
                s.note(Edit::Other);
                s.place.along = Some(Along { path, offset });
                s.place.width = None;
                let start = s.place;
                self.drag = Drag::Text { view, button, from: at, start, hold: Hold::Move, moved: false };
                return;
            }
        }
        let aim = aim(&self.docs[di].doc, at, t.zoom, editable);
        // Anywhere else a press keeps the text, and is spent on that unless
        // it is on another text. An empty one is begun again where it is.
        if let Some(s) = &self.text {
            let empty = s.words.text.is_empty();
            self.apply_text();
            if !empty && !matches!(aim, Aim::Edit(..)) {
                return;
            }
        }
        if let Some(balloon) = &mut self.tools.text.balloon {
            **balloon = balloon.for_another();
        }
        // A layer may have come and gone with the text that was kept.
        let aim = self::aim(&self.docs[di].doc, at, t.zoom, editable);
        let d = &self.docs[di].doc;
        let (options, fg) = (&self.tools.text, self.tools.fg);
        let mut hold = Hold::Begin;
        match aim {
            Aim::Edit(index, object) => {
                let layer = d.state.layers[index].id;
                self.text_edit(di, layer, object);
                // The caret goes where the press was.
                let Some(s) = self.text.as_mut() else { return };
                let (from, clicks) = s.press(&self.docs[di].doc, at, false, point);
                hold = Hold::Pick(from, clicks);
            }
            Aim::Along(index, along) => {
                let d = &mut self.docs[di].doc;
                activate(d, index);
                // Off the path it would stand where it was begun.
                let place = Place { along: Some(along), ..Place::at(at.round()) };
                self.text = Some(Box::new(Session::shape(d, options, fg, place)));
            }
            // On a layer of shapes text is a shape; on paint it is one if asked.
            Aim::Free if !d.editing_mask() && (editable || d.active_layer().vector.is_some()) => {
                if d.active_vector().is_some() && !d.target_shown() {
                    return self.notify("The active layer is hidden. Show it or pick another layer to work on.");
                }
                self.text = Some(Box::new(Session::shape(&mut self.docs[di].doc, options, fg, Place::at(at.round()))));
            }
            Aim::Free => {
                if !d.target_shown() {
                    return self.notify("The active layer is hidden. Show it or pick another layer to work on.");
                }
                if !self.can_edit() {
                    return;
                }
                let (options, fg) = (&self.tools.text, self.tools.fg);
                self.text = Some(Box::new(Session::paint(&mut self.docs[di].doc, options, fg, Place::at(at.round()))));
            }
        }
        let Some(s) = self.text.as_mut() else { return };
        (s.now, s.stirred) = (self.now, self.now);
        s.lead(&mut self.tools.text);
        let start = s.place;
        self.drag = Drag::Text { view, button, from: at, start, hold, moved: false };
    }

    /// The pointer moves with the text in hand.
    pub(super) fn text_moved(&mut self, drag: &mut Drag, di: usize, at: Vec2, zoom: f32) {
        let Drag::Text { from, start, hold, moved, .. } = drag else { return };
        let Some(s) = self.text.as_mut() else { return };
        s.now = self.now;
        // A hand that only trembles is clicking, not dragging.
        *moved |= (at - *from).length() * zoom > 3.0;
        if !*moved {
            return;
        }
        let d = &self.docs[di].doc;
        match hold {
            Hold::Begin if start.along.is_none() => s.drawn(*from, at, *start, 1.0 / zoom),
            Hold::Begin | Hold::Move => s.dragged(d, *from, at, *start),
            Hold::Side(right, frame) => s.widened(*right, *from, at, (*start, *frame)),
            // The session takes it from the tool's settings.
            Hold::Tail(_) => {
                let tail = s.tail_to(at);
                if let Some(balloon) = &mut self.tools.text.balloon {
                    balloon.tail = tail;
                }
            }
            Hold::Pick(first, clicks) => s.pick_to(d, at, first, *clicks),
        }
    }

    /// The text was let go.
    pub(super) fn text_release(&mut self, drag: Drag) {
        let Drag::Text { hold: Hold::Move | Hold::Side(..), moved: false, start, .. } = drag else { return };
        // Nothing was done to it: there is nothing to take back.
        if let Some(s) = self.text.as_mut().filter(|s| s.place == start) {
            s.forget();
        }
    }

    /// The drag was given up: the text goes back to where it was.
    pub(super) fn text_drag_cancel(&mut self, drag: Drag) {
        let Drag::Text { start, hold, .. } = drag else { return };
        match hold {
            Hold::Begin => self.cancel_text(),
            Hold::Pick(..) => {}
            Hold::Tail(was) => {
                if let Some(balloon) = &mut self.tools.text.balloon {
                    balloon.tail = was;
                }
            }
            Hold::Move | Hold::Side(..) => {
                if let Some(s) = self.text.as_mut() {
                    let tip = s.tail_tip();
                    s.put_at(start);
                    if matches!(hold, Hold::Side(..)) {
                        s.keep_tail(tip);
                    }
                }
            }
        }
    }

    /// What the pointer looks like over a canvas with the tool.
    pub(super) fn text_cursor(&self, di: usize, at: Vec2, zoom: f32, modifiers: Modifiers) -> CursorIcon {
        let Some(s) = self.text.as_ref().filter(|s| s.doc == self.docs[di].doc.id) else { return CursorIcon::Text };
        let moving = modifiers.command || modifiers.ctrl;
        let side = if s.is_vertical() { CursorIcon::ResizeVertical } else { CursorIcon::ResizeHorizontal };
        match &self.drag {
            Drag::Text { hold: Hold::Move | Hold::Tail(_), .. } => CursorIcon::Grabbing,
            Drag::Text { hold: Hold::Side(..), .. } => side,
            Drag::Text { .. } => CursorIcon::Text,
            _ => match s.zone(&self.docs[di].doc, at, 1.0 / zoom) {
                _ if moving || s.tail_tip().is_some_and(|tip| (tip - at).length() * zoom <= 7.0) => CursorIcon::Grab,
                Zone::Side(_) => side,
                Zone::Edge => CursorIcon::Grab,
                Zone::Inside => CursorIcon::Text,
                // A click here keeps the text, or takes up another.
                Zone::Outside => CursorIcon::Default,
            },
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
        let before = (self.tools.text.family.clone(), self.tools.text.face.clone());
        ui.add_enabled_ui(faces.len() > 1, |ui| {
            egui::ComboBox::from_id_salt("specks-text-face").selected_text(&options.face).width(110.0).show_ui(ui, |ui| {
                for face in &faces {
                    ui.selectable_value(&mut options.face, face.clone(), face);
                }
            });
        });
        // What was set of one font means nothing in another.
        if before != (options.family.clone(), options.face.clone()) {
            options.axes.clear();
        }
        let axes = with_fonts(|library| library.axes(&options.family, &options.face));
        if !axes.is_empty() {
            axes_menu(ui, &axes, &mut options.axes);
        }
        ui.add(egui::DragValue::new(&mut options.size).range(SIZES).speed(0.5).max_decimals(0).suffix(" px"))
            .on_hover_text("The size of the letters: the height of the font's em square");
        ui.separator();
        for (on, name, what) in [
            (&mut options.underline, egui::RichText::new("U").underline(), "Underlined  (Ctrl+U)"),
            (&mut options.strike, egui::RichText::new("S").strikethrough(), "Struck through"),
        ] {
            if ui.selectable_label(*on, name).on_hover_text(what).clicked() {
                *on = !*on;
            }
        }
        ui.separator();
        egui::ComboBox::from_id_salt("specks-text-align").selected_text(options.align.name()).width(82.0).show_ui(ui, |ui| {
            for align in Align::ALL {
                ui.selectable_value(&mut options.align, align, align.name());
            }
        });
        let mut boxed = self.text.as_ref().is_some_and(|s| s.place.width.is_some());
        let can = self.text.as_ref().is_some_and(|s| s.place.along.is_none());
        let wrap = ui
            .add_enabled(can, egui::Checkbox::new(&mut boxed, "Wrap"))
            .on_hover_text("Wrap the lines in a box. Pull the grips at its sides to make it wider or narrower.")
            .on_disabled_hover_text("Drag with the tool to draw a box that wraps its lines")
            .clicked();
        if wrap && let Some(s) = self.text.as_mut() {
            s.set_box(boxed);
        }
        let on_path = self.text.as_ref().is_some_and(|s| s.place.along.is_some());
        ui.add_enabled(!on_path, egui::Checkbox::new(&mut options.vertical, "Down"))
            .on_hover_text("The lines run from top to bottom and follow one another from right to left, as in Chinese and Japanese")
            .on_disabled_hover_text("Along a path the lines go as the path goes");
        let hyphens = options.hyphens.as_deref().and_then(hyphens::name);
        egui::ComboBox::from_id_salt("specks-text-hyphens")
            .selected_text(hyphens.unwrap_or("No hyphens"))
            .width(92.0)
            .height(360.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut options.hyphens, None, "No hyphens");
                for (code, name) in hyphens::LANGUAGES {
                    ui.selectable_value(&mut options.hyphens, Some(code.to_owned()), name);
                }
            })
            .response
            .on_hover_text("Divide words at the ends of lines that are wrapped, as this language does");
        balloon_menu(ui, &mut options, on_path);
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

    /// Mark the text being written on a canvas showing `doc`: the box round
    /// its lines or the path it runs along, the caret, and what is picked.
    /// With the pointer over the canvas, mark what a click would take up:
    /// a text that is there, or a path a text would be set along.
    pub(super) fn text_overlay(&self, painter: &egui::Painter, t: &ViewTransform, doc: DocId, pointer: Option<Pos2>) {
        if self.tools.tool != Tool::Text {
            return;
        }
        let Some(d) = self.doc_index(doc).map(|di| &self.docs[di].doc) else { return };
        guides(painter, t, d);
        let at = pointer.filter(|_| self.drag.is_none()).map(|pos| t.screen_to_doc(pos));
        let editable = self.tools.text.editable && !self.pixel_mode();
        let Some(s) = self.text.as_ref().filter(|s| s.doc == doc) else {
            // What a click would take up.
            match at.map(|at| aim(d, at, t.zoom, editable)) {
                Some(Aim::Edit(index, object)) => mark_object(painter, t, d, index, object),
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
        let (picked, composing) = s.marked(d);
        for corners in picked {
            let corners = corners.into_iter().map(|c| t.doc_to_screen(c)).collect();
            painter.add(egui::Shape::convex_polygon(corners, ACCENT.gamma_multiply(0.35), egui::Stroke::NONE));
        }
        for ends in composing {
            line(painter, ends.map(|p| t.doc_to_screen(p)).to_vec(), false, Color32::WHITE);
        }
        match s.corners(d, PAD / t.zoom) {
            Some(corners) => {
                let corners = corners.map(|c| t.doc_to_screen(c));
                for (width, color) in [(2.0, Color32::from_black_alpha(70)), (1.0, Color32::from_white_alpha(170))] {
                    painter.add(egui::Shape::closed_line(corners.to_vec(), egui::Stroke::new(width, color)));
                }
                if !s.words.text.is_empty() {
                    let [a, b, c, e] = corners;
                    for (p, q) in [(a, e), (b, c)] {
                        dot(painter, p + (q - p) * 0.5, 3.5, Color32::WHITE);
                    }
                }
            }
            None => {
                if let Some((v, o)) = s.on_layer(d) {
                    path_marks(painter, t, v, o);
                }
            }
        }
        if let Some(tip) = s.tail_tip() {
            dot(painter, t.doc_to_screen(tip), 5.0, ACCENT);
        }
        // What a click off the text would take up, or set it along.
        if let Some(at) = at
            && s.zone(d, at, 1.0 / t.zoom) == Zone::Outside
        {
            if let Some((v, _)) = s.on_layer(d)
                && let Some((path, _)) = v.path_near(at, NEAR / t.zoom)
                && let Some(host) = v.get(path)
            {
                outline(painter, t, v, host, ACCENT);
            } else if let Aim::Edit(index, object) = aim(d, at, t.zoom, editable) {
                mark_object(painter, t, d, index, object);
            }
        }
        let Some([top, foot]) = s.caret(d).map(|ends| ends.map(|p| t.doc_to_screen(p))) else { return };
        let ctx = painter.ctx();
        if !self.text_typing(ctx) {
            return;
        }
        // Lit for half a second and dark for half, from when it last moved.
        let since = (self.now - s.stirred).max(0.0) % 1.0;
        if since < 0.5 {
            for (width, color) in [(3.5, Color32::from_black_alpha(150)), (1.5, Color32::WHITE)] {
                painter.line_segment([top, foot], egui::Stroke::new(width, color));
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(0.02 + if since < 0.5 { 0.5 - since } else { 1.0 - since }));
        // Input methods put their lists by the caret.
        let cursor_rect = egui::Rect::from_two_pos(top, foot);
        ctx.output_mut(|o| {
            o.ime = Some(egui::output::IMEOutput {
                purpose: egui::IMEPurpose::Normal,
                rect: painter.clip_rect(),
                cursor_rect,
                should_interrupt_composition: false,
            });
        });
    }
}

/// The sliders of a font that has some, such as for its weight. What is as
/// the face has it is not among `set`.
fn axes_menu(ui: &mut egui::Ui, axes: &[Axis], set: &mut Vec<(String, f32)>) {
    let menu = egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let text = if set.is_empty() { "Weight… ⏷" } else { "Own weight… ⏷" };
    egui::containers::menu::MenuButton::new(text)
        .config(menu)
        .ui(ui, |ui| {
            egui::Grid::new("specks-text-axes").show(ui, |ui| {
                for axis in axes {
                    let now = set.iter().find(|a| a.0 == axis.tag).map_or(axis.usual, |a| a.1);
                    let mut value = now;
                    ui.label(&axis.name);
                    let digits = if axis.most - axis.least > 20.0 { 0 } else { 2 };
                    ui.add(egui::Slider::new(&mut value, axis.least..=axis.most).max_decimals(digits));
                    ui.end_row();
                    if value != now {
                        set.retain(|a| a.0 != axis.tag);
                        set.push((axis.tag.clone(), value));
                    }
                }
            });
            if ui.add_enabled(!set.is_empty(), egui::Button::new("As the font has it")).clicked() {
                set.clear();
            }
        })
        .0
        .on_hover_text("This font slides: its weight, and whatever else it has, can be anything in between");
}

/// Mark a text that is on the image.
fn mark_object(painter: &egui::Painter, t: &ViewTransform, d: &Document, index: usize, object: u64) {
    let Some(v) = &d.state.layers[index].vector else { return };
    let Some(o) = v.get(object) else { return };
    match v.frame(o) {
        Some(frame) => line(painter, frame.corners().map(|c| t.doc_to_screen(c)).to_vec(), true, ACCENT),
        None => outline(painter, t, v, o, ACCENT),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;
    use crate::selection::{SelectOp, Selection};
    use crate::text::{BUILT_IN, TextOptions};
    use crate::tiles::IRect;
    use crate::vector::{Affine, Kind, Path, Style, TextObject};
    use eframe::egui::vec2;

    fn painted(d: &mut Document, options: &TextOptions, at: Vec2, text: &str) -> Session {
        let mut s = Session::paint(d, options, Rgba::BLACK, Place::at(at));
        s.insert(text);
        s.show(d, false);
        s
    }

    fn written(d: &mut Document, options: &TextOptions, place: Place, text: &str) -> Session {
        let mut s = Session::shape(d, options, Rgba::BLACK, place);
        s.insert(text);
        s.show(d, false);
        s
    }

    /// Change the tool's settings, or the foreground colour.
    fn set(s: &mut Session, fg: Rgba, change: impl Fn(&mut TextOptions)) {
        let mut tool = TextOptions::default();
        s.lead(&mut tool);
        change(&mut tool);
        s.follow(&mut tool, fg);
    }

    #[test]
    fn a_tail_that_was_pulled_stays_on_who_speaks() {
        let mut d = Document::new(1, "x", 300, 300, None);
        let options = TextOptions {
            size: 20.0,
            balloon: Some(Box::new(Balloon { tail: Some(Tail::USUAL), ..Default::default() })),
            ..Default::default()
        };
        let mut s = written(&mut d, &options, Place::at(vec2(100.0, 60.0)), "Hello there");
        let mouth = vec2(40.0, 200.0);
        let tail = s.tail_to(mouth);
        set(&mut s, Rgba::BLACK, |t| t.balloon.as_mut().unwrap().tail = tail);
        let near = |s: &Session, what: &str| assert!((s.tail_tip().unwrap() - mouth).length() < 0.01, "{what}: {:?}", s.tail_tip());
        near(&s, "pulled");
        set(&mut s, Rgba::BLACK, |t| t.align = Align::Right);
        near(&s, "aligned");
        s.set_box(true);
        near(&s, "boxed");
        let start = (s.place, s.frame());
        s.widened(false, vec2(90.0, 60.0), vec2(70.0, 60.0), start);
        near(&s, "widened");
        // Another text begins with a tail that points nowhere yet.
        assert_eq!(s.options.balloon.as_ref().unwrap().for_another(), **options.balloon.as_ref().unwrap());
        s.show(&mut d, false);
        let (layer, object) = s.apply(&mut d).unwrap();
        // Taken up again, its balloon is among the tool's settings.
        let mut s = Session::edit(&mut d, layer, object, Rgba::BLACK).unwrap();
        let mut tool = TextOptions::default();
        s.lead(&mut tool);
        assert_eq!(tool.balloon, s.options.balloon);
        near(&s, "taken up");
    }

    /// The text object of a layer, and how many objects the layer has.
    fn text_of(d: &Document, layer: u64, object: u64) -> (TextObject, Style, usize) {
        let v = d.vector_of(layer).unwrap();
        let o = v.get(object).unwrap();
        (o.text().unwrap().clone(), o.style.clone(), v.objects.len())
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
        s.show(&mut d, false);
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
        assert_eq!((text.words.text.as_str(), count), ("Hello\nthere", 1));
        assert_eq!(style.fill, Some(Rgba::BLACK.into()));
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
        assert_eq!((s.words.text.as_str(), s.place), ("Hello", Place::at(vec2(30.0, 100.0))));
        assert!(s.is_object(layer, object));
        assert_eq!((d.undo_depth(), d.undo_label()), (2, Some("Edit text")));
        // More words in bigger letters, and still the colour it had: the
        // foreground colour is not the text's until it is changed.
        s.insert(" there");
        set(&mut s, red, |o| o.size = 60.0);
        s.show(&mut d, false);
        assert_eq!(s.apply(&mut d), Some((layer, object)));
        let (text, style, count) = text_of(&d, layer, object);
        assert_eq!((text.words.text.as_str(), text.options.size, count), ("Hello there", 60.0, 1));
        assert_eq!(style.fill, Some(Rgba::BLACK.into()));
        let long = d.active_layer().pixels.content_bounds();
        assert!(long.width() > short.width() * 2 && long.height() > short.height(), "{short:?} {long:?}");
        assert_eq!((d.undo_depth(), d.undo_label()), (2, Some("Edit text")));
        // A step back and it is the short one again.
        assert!(d.undo());
        assert_eq!(text_of(&d, layer, object).0.words.text, "Hello");
        assert_eq!(d.active_layer().pixels.content_bounds(), short);
        assert!(d.redo());

        // Taken up and put down unchanged, there is no step to take back.
        let mut s = Session::edit(&mut d, layer, object, red).unwrap();
        set(&mut s, red, |_| {});
        s.show(&mut d, false);
        assert_eq!(s.apply(&mut d), Some((layer, object)));
        assert_eq!(d.undo_depth(), 2);
        // Another colour chosen while it is in hand is the text's.
        let mut s = Session::edit(&mut d, layer, object, Rgba::BLACK).unwrap();
        set(&mut s, red, |_| {});
        s.show(&mut d, false);
        s.apply(&mut d);
        assert_eq!(text_of(&d, layer, object).1.fill, Some(red.into()));
        assert_eq!(d.undo_depth(), 3);
        // Given up, it is as it was.
        let mut s = Session::edit(&mut d, layer, object, red).unwrap();
        s.key(Key::A, Modifiers::COMMAND);
        s.insert("Never");
        s.place = Place::at(vec2(200.0, 50.0));
        s.show(&mut d, false);
        assert_eq!(text_of(&d, layer, object).0.words.text, "Never");
        s.cancel(&mut d);
        assert_eq!(text_of(&d, layer, object).0.words.text, "Hello there");
        assert_eq!((d.undo_depth(), d.active_layer().pixels.content_bounds()), (3, long));
        // With nothing left to say, it goes: and a step back returns it.
        let mut s = Session::edit(&mut d, layer, object, red).unwrap();
        s.key(Key::A, Modifiers::COMMAND);
        s.key(Key::Backspace, Modifiers::NONE);
        s.show(&mut d, false);
        assert!(s.apply(&mut d).is_none());
        assert!(d.vector_of(layer).unwrap().objects.is_empty() && d.active_layer().pixels.content_bounds().is_empty());
        assert!(d.undo());
        assert_eq!(text_of(&d, layer, object).0.words.text, "Hello there");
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
        s.show(&mut d, false);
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

    /// The corners of what is picked, as boxes: left, top, right, bottom.
    fn picked_boxes(s: &Session, d: &Document) -> Vec<[f32; 4]> {
        s.marked(d).0.iter().map(|c| [c[0].x, c[0].y, c[2].x, c[2].y]).collect()
    }

    #[test]
    fn a_text_is_written_at_a_caret() {
        let options = TextOptions { family: BUILT_IN[1].to_owned(), size: 20.0, ..TextOptions::default() };
        let mut d = Document::new(1, "x", 400, 300, None);
        let mut s = written(&mut d, &options, Place::at(vec2(50.0, 50.0)), "one two\nthree");
        let none = Modifiers::NONE;
        let says = |s: &Session| s.words.text.clone();
        // Back a letter, up to the line above, to its start and end.
        s.key(Key::ArrowLeft, none);
        s.key(Key::ArrowUp, none);
        s.insert("-");
        assert_eq!(says(&s), "one -two\nthree");
        s.key(Key::Home, none);
        s.insert("<");
        s.key(Key::End, none);
        s.insert(">");
        assert_eq!(says(&s), "<one -two>\nthree");
        // A word at a time, and with Shift it is picked.
        s.key(Key::ArrowLeft, Modifiers::COMMAND);
        s.key(Key::ArrowLeft, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(s.words.text[s.picked()], *"one -");
        s.insert("1 ");
        assert_eq!(says(&s), "<1 two>\nthree");
        // Taken back and done again, a run of letters at a time.
        let steps = |s: &mut Session, again: bool| {
            assert!(s.back(again));
            says(s)
        };
        assert_eq!(steps(&mut s, false), "<one -two>\nthree");
        assert_eq!(steps(&mut s, false), "<one -two\nthree");
        assert_eq!(steps(&mut s, true), "<one -two>\nthree");
        assert_eq!(steps(&mut s, true), "<1 two>\nthree");
        assert!(!s.back(true));
        // Off either end there is nothing more.
        for key in [Key::ArrowDown, Key::ArrowDown, Key::ArrowDown, Key::ArrowRight, Key::Delete] {
            s.key(key, none);
        }
        assert_eq!((s.picked(), says(&s).len()), (13..13, 13));
        s.key(Key::Backspace, Modifiers::COMMAND);
        assert_eq!(says(&s), "<1 two>\n");
        // What an input method writes is there while it is at it, once.
        for text in ["n", "ni", "nih"] {
            s.compose(text);
        }
        assert_eq!((says(&s).as_str(), s.marked(&d).1.len()), ("<1 two>\nnih", 1));
        s.insert("你");
        assert_eq!((says(&s).as_str(), s.marked(&d).1.len()), ("<1 two>\n你", 0));
        s.compose("x");
        s.compose("");
        assert_eq!(says(&s), "<1 two>\n你");
        s.delete_around(1, 0);
        assert_eq!(says(&s), "<1 two>\n");
    }

    #[test]
    fn a_text_is_written_downwards() {
        let options = TextOptions { family: BUILT_IN[1].to_owned(), size: 20.0, vertical: true, ..TextOptions::default() };
        let mut d = Document::new(1, "x", 400, 300, None);
        let mut s = written(&mut d, &options, Place::at(vec2(200.0, 50.0)), "one two\nthree");
        let ink = d.active_layer().pixels.content_bounds();
        assert!(ink.height() > ink.width() && ink.y0 >= 50 && ink.x1 <= 212, "{ink:?}");
        // The frame it is drawn with is where it is.
        let v = d.active_vector().unwrap();
        let frame = v.frame(&v.objects[0]).unwrap().corners();
        let least = frame.iter().fold(Vec2::splat(f32::INFINITY), |a, b| a.min(*b));
        let most = frame.iter().fold(Vec2::splat(f32::NEG_INFINITY), |a, b| a.max(*b));
        assert!(least.x <= ink.x0 as f32 && least.y <= ink.y0 as f32 && most.x >= ink.x1 as f32 && most.y >= ink.y1 as f32, "{frame:?}");
        // Right is the line before, down the letter after.
        s.key(Key::ArrowRight, Modifiers::NONE);
        s.key(Key::ArrowUp, Modifiers::NONE);
        s.insert("-");
        assert_eq!(s.words.text, "one -two\nthree");
        s.key(Key::ArrowDown, Modifiers::NONE);
        s.key(Key::ArrowLeft, Modifiers::NONE);
        assert_eq!(s.picked(), 14..14);
        // A click finds the letter that is there: the second of the left line.
        s.now = 50.0;
        let wide = 20.0 * 0.602;
        let left = s.corners(&d, 0.0).unwrap().iter().map(|c| c.x).fold(f32::INFINITY, f32::min);
        s.press(&d, vec2(left + 4.0, 50.0 + wide * 1.1), false, 1.0);
        assert_eq!(s.picked(), 10..10);
        // Its ends are above and below.
        let corners = s.corners(&d, PAD).unwrap();
        let foot = vec2((corners[1].x + corners[2].x) * 0.5, corners[1].y.max(corners[2].y));
        assert_eq!(s.zone(&d, foot, 1.0), Zone::Side(true));
        // Set across, its top left stays where it is.
        let least = |s: &Session| s.corners(&d, 0.0).unwrap().iter().fold(Vec2::splat(f32::INFINITY), |a, b| a.min(*b));
        let before = least(&s);
        set(&mut s, Rgba::BLACK, |o| o.vertical = false);
        assert!(!s.is_vertical() && (least(&s) - before).length() <= 1.0, "{before:?} {:?}", least(&s));
        set(&mut s, Rgba::BLACK, |o| o.vertical = true);
        assert!(s.is_vertical() && (least(&s) - before).length() <= 1.5, "{before:?} {:?}", least(&s));
    }

    #[test]
    fn the_pointer_picks_letters_words_and_lines() {
        // A font with every letter as wide as the next.
        let options = TextOptions { family: BUILT_IN[1].to_owned(), size: 20.0, ..TextOptions::default() };
        let mut d = Document::new(1, "x", 400, 300, None);
        let mut s = written(&mut d, &options, Place::at(vec2(50.0, 50.0)), "one two\nthree");
        let [x0, y0, x1, y1] = s.frame();
        let (wide, high) = ((x1 - x0) / 7.0, (y1 - y0) / 2.0);
        let at = |column: f32, line: f32| vec2(50.0 + wide * column, 50.0 + y0 + high * (line + 0.5));
        let click = |s: &mut Session, p: Vec2, now: f64| {
            s.now = now;
            s.press(&d, p, false, 1.0);
            s.picked()
        };
        assert_eq!(click(&mut s, at(2.1, 0.0), 1.0), 2..2);
        assert_eq!(click(&mut s, at(2.1, 0.0), 1.2), 0..3);
        assert_eq!(click(&mut s, at(2.1, 0.0), 1.4), 0..7);
        assert_eq!(click(&mut s, at(2.1, 0.0), 9.0), 2..2);
        assert_eq!(click(&mut s, at(3.1, 1.0), 9.2), 11..11);
        // Dragged, all from there to here: by whole words if it began so.
        s.now = 20.0;
        let (from, n) = s.press(&d, at(5.0, 0.0), false, 1.0);
        s.pick_to(&d, at(1.0, 1.0), &from, n);
        assert_eq!(s.picked(), 5..9);
        // Marked in both lines, and the line break a little more.
        let boxes = picked_boxes(&s, &d);
        assert_eq!(boxes.len(), 3);
        assert!((boxes[0][0] - at(5.0, 0.0).x).abs() < 0.1 && (boxes[2][2] - at(1.0, 1.0).x).abs() < 0.1, "{boxes:?}");
        s.now = 20.1;
        let (from, n) = s.press(&d, at(5.0, 0.0), false, 1.0);
        s.pick_to(&d, at(1.0, 0.0), &from, n);
        assert_eq!((s.picked(), n), (0..7, 2));
        // With Shift on from where the caret was.
        s.now = 30.0;
        s.press(&d, at(1.0, 0.0), false, 1.0);
        s.now = 31.0;
        s.press(&d, at(3.0, 0.0), true, 1.0);
        assert_eq!(s.picked(), 1..3);
        // What is picked gets another look; the rest keeps its own.
        set(&mut s, Rgba::BLACK, |o| o.size = 40.0);
        let red = Rgba { r: 1.0, g: 0.0, b: 0.0, a: 1.0 };
        set(&mut s, red, |_| {});
        let looks = |s: &Session| s.words.looks.iter().map(|s| (s.from, s.to, s.look.size, s.look.color)).collect::<Vec<_>>();
        assert_eq!(looks(&s), [(1, 3, 40.0, Some([1.0, 0.0, 0.0, 1.0]))]);
        assert_eq!(s.options.size, 20.0);
        // With nothing picked a change is for all of it, and only that change.
        s.key(Key::ArrowLeft, Modifiers::NONE);
        set(&mut s, red, |o| o.underline = true);
        assert!(s.options.underline && s.words.looks[0].look.underline && looks(&s).len() == 1);
        set(&mut s, Rgba::BLACK, |o| o.size = 25.0);
        assert_eq!((looks(&s).len(), s.options.size), (0, 25.0));
        // Round the lines it is taken hold of, and at the sides made wider.
        let corners = s.corners(&d, PAD).unwrap();
        assert_eq!(s.zone(&d, (corners[1] + corners[2]) * 0.5, 1.0), Zone::Side(true));
        assert_eq!(s.zone(&d, corners[0], 1.0), Zone::Edge);
        assert_eq!(s.zone(&d, corners[0] - vec2(20.0, 0.0), 1.0), Zone::Outside);
        assert_eq!(s.zone(&d, (corners[0] + corners[2]) * 0.5, 1.0), Zone::Inside);
    }

    #[test]
    fn a_box_wraps_the_lines() {
        let options = TextOptions { size: 20.0, align: Align::Centre, ..TextOptions::default() };
        let mut d = Document::new(1, "x", 400, 300, None);
        let mut s = Session::shape(&mut d, &options, Rgba::BLACK, Place::at(vec2(90.0, 90.0)));
        // Drawn from any corner, its top left is where it is to be.
        let start = s.place;
        s.drawn(vec2(210.0, 120.0), vec2(90.0, 40.0), start, 1.0);
        s.insert("some words that do not fit on one line");
        let corners = s.corners(&d, 0.0).unwrap();
        assert!((corners[0] - vec2(90.0, 40.0)).length() < 1.5 && (corners[1].x - 210.0).abs() < 0.01, "{corners:?}");
        assert!(corners[2].y > 40.0 + 3.0 * 20.0, "several lines");
        // A side pulled makes it wider and it needs fewer lines; the other stays.
        let (place, frame) = (s.place, s.frame());
        s.widened(false, vec2(90.0, 60.0), vec2(10.0, 60.0), (place, frame));
        let wider = s.corners(&d, 0.0).unwrap();
        assert!((wider[0].x - 10.0).abs() < 0.01 && (wider[1].x - 210.0).abs() < 0.01 && wider[2].y < corners[2].y, "{wider:?}");
        s.widened(true, vec2(0.0, 0.0), vec2(-9999.0, 0.0), (place, frame));
        assert!(s.place.width.unwrap() > 5.0);
        // Let go, it is one line again, about the same middle.
        s.place = place;
        s.set_box(false);
        assert_eq!(s.place.width, None);
        let [x0, _, x1, _] = s.frame();
        assert!(x1 - x0 > 200.0);
        s.set_box(true);
        assert!((s.place.width.unwrap() - (x1 - x0)).abs() <= 1.0);
        // Other alignment without a box leaves the lines where they are.
        s.set_box(false);
        let was = s.corners(&d, 0.0).unwrap();
        set(&mut s, Rgba::BLACK, |o| o.align = Align::Right);
        assert!((s.corners(&d, 0.0).unwrap()[0] - was[0]).length() < 0.01);
        // A line from a click that trembled is no box.
        let start = s.place;
        s.drawn(vec2(10.0, 10.0), vec2(15.0, 12.0), start, 1.0);
        assert_eq!(s.place.width, None);
        s.cancel(&mut d);
    }

    /// Whatever is done in whatever order, the caret stands between
    /// letters and the looks fit the text.
    #[test]
    fn any_writing_at_all_is_sound() {
        let options = TextOptions { size: 14.0, ..TextOptions::default() };
        let mut d = Document::new(1, "x", 120, 90, None);
        let mut s = written(&mut d, &options, Place::at(vec2(20.0, 20.0)), "");
        let mut seed = 7_u32;
        let mut roll = move |n: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize % n
        };
        let bits = ["a", "é", "e\u{301}", "क्षि", "مر", "שלום ", " ", "\n", "👩‍🎨", "漢字。", "\t", "fi 12", "\u{2028}", "\u{202e}x"];
        let keys = [Key::ArrowLeft, Key::ArrowRight, Key::ArrowUp, Key::ArrowDown, Key::Home, Key::End, Key::Backspace, Key::Delete];
        for step in 0..4000 {
            s.now += 0.3;
            let at = vec2(roll(140) as f32 - 10.0, roll(110) as f32 - 10.0);
            match roll(12) {
                0..=3 => s.insert(bits[roll(bits.len())]),
                4..=6 => {
                    let m = [Modifiers::NONE, Modifiers::SHIFT, Modifiers::COMMAND, Modifiers::COMMAND | Modifiers::SHIFT][roll(4)];
                    s.key(keys[roll(keys.len())], m);
                }
                7 => {
                    let (from, n) = s.press(&d, at, roll(3) == 0, 1.0);
                    s.pick_to(&d, vec2(at.y, at.x), &from, n);
                }
                8 => set(&mut s, if roll(2) == 0 { Rgba::BLACK } else { Rgba::WHITE }, |o| o.underline ^= true),
                9 => drop(s.back(roll(3) == 0)),
                10 if roll(2) == 0 => s.set_box(roll(2) == 0),
                10 => s.delete_around(roll(3), roll(3)),
                _ => s.compose(["", "k", "か", "かな"][roll(4)]),
            }
            let picked = s.picked();
            assert!(s.words.text.is_char_boundary(picked.start) && s.words.text.is_char_boundary(picked.end), "step {step}");
            let mut last = 0;
            for l in &s.words.looks {
                assert!(l.from >= last && l.from < l.to && s.words.text.get(l.from..l.to).is_some(), "step {step}");
                last = l.to;
            }
            assert!(s.caret(&d).is_some_and(|c| c[0].x.is_finite() && c[0].y.is_finite()), "step {step}");
            let _ = (s.marked(&d), s.zone(&d, at, 1.0));
            if step % 50 == 0 {
                s.show(&mut d, false);
            }
        }
        s.cancel(&mut d);
    }
}
