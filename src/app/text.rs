//! The text tool: text typed in a box, shown on the image as it is typed
//! and dragged into place, and painted there for good when it is kept.

use super::canvas::Drag;
use super::{App, ViewId};
use crate::blend::BlendMode;
use crate::color::{PX_ZERO, Rgba};
use crate::composite::merge_stroke_tile;
use crate::document::{DocId, Document, StrokeMode, Target};
use crate::selection::{MaskTile, Selection};
use crate::text::{Align, Library, SIZES, TextOptions};
use crate::tiles::{IRect, TILE_AREA, TILE_SHIFT, TileLayer};
use crate::tools::Tool;
use crate::view::ViewTransform;
use eframe::egui::{self, Color32, Key, Modifiers, PointerButton, Vec2, vec2};
use std::sync::Arc;

/// What the image shows of a text: all that decides how it looks.
#[derive(Clone, PartialEq)]
struct Shown {
    text: String,
    origin: Vec2,
    options: TextOptions,
    color: Rgba,
}

/// A text being written, not yet kept.
pub struct Session {
    pub doc: DocId,
    /// The picture it is painted on: a layer's paint, or its mask.
    target: Target,
    /// The document's revision as the session left it: anything else
    /// changing the image shows as a different one.
    revision: u64,
    /// The picture as it was.
    original: TileLayer,
    /// Where paint may land, and whether it must keep to what is painted
    /// already, as things stood when the text was begun.
    selection: Option<Arc<Selection>>,
    lock: bool,
    /// A layer was made for the text.
    own_layer: bool,
    pub text: String,
    /// Where the first line's baseline starts, or has its middle or its
    /// end, as the lines are aligned.
    pub origin: Vec2,
    shown: Option<Shown>,
    /// The pixels the text takes up now, and the box round its lines.
    area: IRect,
    frame: [f32; 4],
    /// The box to type in wants the keyboard.
    focus: bool,
}

impl Session {
    /// Begin a text at a place in a document. The step it will be is
    /// begun here: giving the text up takes the step back.
    fn begin(d: &mut Document, at: Vec2, options: &TextOptions) -> Session {
        let own_layer = options.new_layer && !d.editing_mask();
        d.checkpoint("Text");
        if own_layer {
            d.add_layer_in_step("Text");
        }
        Session {
            doc: d.id,
            target: d.active_target(),
            revision: d.revision(),
            original: d.target().clone(),
            selection: d.selection().cloned(),
            lock: d.target_lock(),
            own_layer,
            text: String::new(),
            origin: at,
            shown: None,
            area: IRect::EMPTY,
            frame: [at.x, at.y, at.x, at.y],
            focus: true,
        }
    }

    /// Nothing but the session has changed the image since it began.
    fn is_live(&self, doc: &Document) -> bool {
        doc.revision() == self.revision && doc.picture(self.target).is_some()
    }

    /// Bring the image up to date with the text and how it is to be set.
    fn show(&mut self, d: &mut Document, library: &mut Library, options: &TextOptions, color: Rgba) {
        let want = Shown { text: self.text.clone(), origin: self.origin, options: options.clone(), color };
        if self.shown.as_ref() == Some(&want) {
            return;
        }
        let chain = library.chain(options);
        let setting = crate::text::set(&chain, &self.text, options, self.origin);
        let mut ink = TileLayer::new(d.width(), d.height());
        let paint = d.state.space.color_from_srgb(Rgba { a: 1.0, ..color }).premul(1.0);
        let area = setting.paint(&chain, paint, options.antialias, &mut ink);
        // The letters go onto the picture as a stroke would: inside the
        // selection, and only onto paint where the layer is locked.
        let mut out = self.original.clone();
        let mut merged = Box::new([PX_ZERO; TILE_AREA]);
        if !area.is_empty() {
            for ty in (area.y0 >> TILE_SHIFT)..=((area.y1 - 1) >> TILE_SHIFT) {
                for tx in (area.x0 >> TILE_SHIFT)..=((area.x1 - 1) >> TILE_SHIFT) {
                    let Some(stroke) = ink.tile(tx, ty) else { continue };
                    let mask = self.selection.as_ref().map_or(MaskTile::Full, |m| m.tile(tx, ty));
                    if matches!(mask, MaskTile::Empty) {
                        continue;
                    }
                    let mode = StrokeMode::Paint(BlendMode::Normal);
                    merge_stroke_tile(self.original.tile(tx, ty), stroke, 1.0, mode, self.lock, mask, &mut merged);
                    *out.tile_mut(tx, ty) = *merged;
                }
            }
        }
        let Some(picture) = d.picture_mut(self.target) else { return };
        *picture = out;
        d.damage(self.area.union(area));
        self.area = area;
        self.frame = setting.frame();
        self.shown = Some(want);
    }

    /// Keep the text. One with nothing in it leaves nothing behind.
    fn apply(self, d: &mut Document) {
        if !self.is_live(d) {
            return;
        }
        if self.text.trim().is_empty() {
            return d.revert_checkpoint();
        }
        if self.own_layer {
            // The layer is called by what it says.
            let line = self.text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("Text");
            let mut name: String = line.chars().take(24).collect();
            if line.chars().count() > 24 {
                name.push('…');
            }
            d.active_layer_mut().name = name;
        }
    }

    /// Give the text up: the image is as it was before it was begun.
    fn cancel(self, d: &mut Document) {
        if self.is_live(d) {
            d.revert_checkpoint();
        }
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

    /// Keep the text that is being written.
    pub(super) fn apply_text(&mut self) {
        let Some(mut s) = self.text_end() else { return };
        let (options, color) = (self.tools.text.clone(), self.tools.fg);
        let Some(di) = self.doc_index(s.doc) else { return };
        let library = self.fonts.get_or_insert_with(Library::new);
        let d = &mut self.docs[di].doc;
        if s.is_live(d) {
            s.show(d, library, &options, color);
        }
        s.apply(d);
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
        let Some(s) = self.text.as_mut() else { return };
        let doc = self.docs.iter_mut().map(|e| &mut e.doc).find(|d| d.id == s.doc);
        match doc {
            Some(d) if s.is_live(d) => {
                if self.tools.tool == Tool::Text {
                    let library = self.fonts.get_or_insert_with(Library::new);
                    s.show(d, library, &self.tools.text, self.tools.fg);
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

    /// A press with the tool on a canvas: begin a text there, or take
    /// hold of the one being written to move it.
    pub(super) fn text_press(&mut self, view: ViewId, di: usize, at: Vec2, button: PointerButton) {
        let doc = self.docs[di].doc.id;
        if self.text.as_ref().is_some_and(|s| s.doc != doc) {
            self.apply_text();
        }
        let mut fresh = false;
        if self.text.is_none() {
            let options = self.tools.text.clone();
            let d = &self.docs[di].doc;
            // On a layer of its own the text needs nothing of the active one.
            if !(options.new_layer && !d.editing_mask()) {
                if !d.target_shown() {
                    self.notify("The active layer is hidden. Show it or pick another layer to work on.");
                    return;
                }
                if !self.can_edit() {
                    return;
                }
            }
            self.text = Some(Box::new(Session::begin(&mut self.docs[di].doc, at, &options)));
            fresh = true;
        }
        let Some(s) = self.text.as_ref() else { return };
        self.drag = Drag::Text { view, button, from: at, start: s.origin, moved: false, fresh };
    }

    /// The text was let go: a click moves it to where the click was.
    pub(super) fn text_release(&mut self, drag: Drag) {
        let Drag::Text { from, moved, fresh, .. } = drag else { return };
        let Some(s) = self.text.as_mut() else { return };
        if !moved && !fresh {
            s.origin = from;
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
            s.origin = start;
            s.focus = true;
        }
    }

    // --------------------------------------------------------- interface

    /// The tool's part of the option bar.
    pub(super) fn text_options(&mut self, ui: &mut egui::Ui) {
        let active = self.text.is_some();
        let mut options = self.tools.text.clone();
        let mut filter = std::mem::take(&mut self.ui.font_filter);
        let library = self.fonts.get_or_insert_with(Library::new);

        let family = egui::ComboBox::from_id_salt("daub-text-family")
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
        family.response.on_hover_text("The font. The first two come with Daub; the rest are the ones on this computer.");
        // The same weight and slope in the new family, if it has them.
        options.face = library.nearest_face(&options.family, &options.face);
        let faces = library.faces(&options.family);
        ui.add_enabled_ui(faces.len() > 1, |ui| {
            egui::ComboBox::from_id_salt("daub-text-face").selected_text(&options.face).width(110.0).show_ui(ui, |ui| {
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
        ui.checkbox(&mut options.antialias, "Smooth")
            .on_hover_text("Smooth the edges of the letters. Off, each pixel is inked or it is not.");
        ui.add_enabled(!active, egui::Checkbox::new(&mut options.new_layer, "New layer"))
            .on_hover_text("Put each text on a layer of its own, so that it can be moved and changed apart from the rest")
            .on_disabled_hover_text("Where the text goes was settled when it was begun");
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
        let box_id = egui::Id::unique("daub-text-box");
        if ctx.memory(|m| m.has_focus(box_id)) {
            ctx.input_mut(|i| {
                apply = i.consume_key(Modifiers::COMMAND, Key::Enter);
                cancel = i.consume_key(Modifiers::NONE, Key::Escape);
            });
        }
        let Some(s) = self.text.as_mut() else { return };
        let at = self.mdi_rect.right_top() + vec2(-340.0, 16.0);
        egui::Window::new("Text")
            .id(egui::Id::unique("daub-text"))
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
                    ui.label(egui::RichText::new("Drag on the image to move it").weak());
                });
            });
        if apply {
            self.apply_text();
        } else if cancel {
            self.cancel_text();
        }
    }

    /// Mark where the text sits on a canvas showing `doc`: the box round
    /// its lines, and the baseline it starts from.
    pub(super) fn text_overlay(&self, painter: &egui::Painter, t: &ViewTransform, doc: DocId) {
        let Some(s) = self.text.as_ref().filter(|s| s.doc == doc) else { return };
        let [x0, y0, x1, y1] = s.frame;
        let pad = 4.0 / t.zoom.max(0.01);
        let corners = [vec2(x0 - pad, y0 - pad), vec2(x1 + pad, y0 - pad), vec2(x1 + pad, y1 + pad), vec2(x0 - pad, y1 + pad)]
            .map(|c| t.doc_to_screen(c));
        for (width, color) in [(2.0, Color32::from_black_alpha(70)), (1.0, Color32::from_white_alpha(170))] {
            painter.add(egui::Shape::closed_line(corners.to_vec(), egui::Stroke::new(width, color)));
        }
        // The point the text hangs from.
        let c = t.doc_to_screen(s.origin);
        painter.circle_filled(c, 3.5, Color32::from_black_alpha(160));
        painter.circle_filled(c, 2.0, Color32::WHITE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::selection::SelectOp;

    fn written(d: &mut Document, library: &mut Library, options: &TextOptions, at: Vec2, text: &str) -> Session {
        let mut s = Session::begin(d, at, options);
        s.text = text.to_owned();
        s.show(d, library, options, Rgba::BLACK);
        s
    }

    #[test]
    fn a_text_takes_a_layer_of_its_own_and_one_step() {
        let mut library = Library::own();
        let options = TextOptions::default();
        let mut d = Document::new(1, "x", 300, 200, None);
        let mut s = written(&mut d, &mut library, &options, vec2(40.0, 100.0), "Hello\nthere");
        assert_eq!((d.state.layers.len(), d.undo_depth()), (2, 1));
        let first = d.target().content_bounds();
        assert!(!first.is_empty() && first.x0 >= 38 && first.y1 > 100, "{first:?}");
        // Typing and moving change the picture and take no steps.
        s.origin = vec2(140.0, 60.0);
        s.show(&mut d, &mut library, &options, Rgba::BLACK);
        let moved = d.target().content_bounds();
        assert_eq!((moved.x0 - first.x0, moved.y0 - first.y0), (100, -40));
        assert_eq!((moved.width(), moved.height()), (first.width(), first.height()));
        assert_eq!(d.undo_depth(), 1);
        assert!(s.is_live(&d));
        s.apply(&mut d);
        assert_eq!(d.active_layer().name, "Hello");
        assert_eq!(d.undo_label(), Some("Text"));
        // One step back and the layer is gone; forward and it is there.
        assert!(d.undo());
        assert_eq!(d.state.layers.len(), 1);
        assert!(d.redo());
        assert_eq!(d.target().content_bounds(), moved);
    }

    #[test]
    fn a_text_given_up_leaves_nothing() {
        let mut library = Library::own();
        let options = TextOptions::default();
        let mut d = Document::new(1, "x", 200, 120, None);
        d.add_layer();
        d.undo();
        d.mark_saved();
        let before = d.state.layers[0].pixels.clone();
        let s = written(&mut d, &mut library, &options, vec2(20.0, 60.0), "Gone");
        assert!(d.is_modified());
        s.cancel(&mut d);
        assert_eq!((d.state.layers.len(), d.undo_depth()), (1, 0));
        assert!(!d.is_modified() && d.state.layers[0].pixels.diff_rect(&before).is_empty());
        // What could be redone before the text was begun still can be.
        assert_eq!(d.redo_label(), Some("Add layer"));
        // A text with nothing in it goes the same way when it is kept.
        let s = written(&mut d, &mut library, &options, vec2(20.0, 60.0), "  \n");
        s.apply(&mut d);
        assert_eq!((d.state.layers.len(), d.undo_depth()), (1, 0));
        // A session the image has moved on from does nothing to it.
        let s = written(&mut d, &mut library, &options, vec2(20.0, 60.0), "Late");
        d.add_layer();
        assert!(!s.is_live(&d));
        s.cancel(&mut d);
        assert_eq!((d.state.layers.len(), d.undo_depth()), (3, 2));
    }

    #[test]
    fn text_on_the_layer_keeps_to_the_selection() {
        let mut library = Library::own();
        let options = TextOptions { new_layer: false, size: 80.0, ..TextOptions::default() };
        let mut d = Document::new(1, "x", 320, 160, Some(Rgba::WHITE));
        // On the background, not the empty layer above it.
        d.state.active = 0;
        let white = d.target().get(5, 5);
        d.select(Selection::from_rect(320, 160, IRect::new(0, 0, 100, 160)), SelectOp::Replace, "Select");
        let s = written(&mut d, &mut library, &options, vec2(10.0, 110.0), "MMMMMM");
        assert_eq!(d.state.layers.len(), 2);
        let dark = |d: &Document, x0: i32, x1: i32| {
            (x0..x1).flat_map(|x| (0..160).map(move |y| (x, y))).filter(|&(x, y)| d.target().get(x, y) != white).count()
        };
        assert!(dark(&d, 0, 100) > 500);
        assert_eq!(dark(&d, 100, 320), 0);
        s.apply(&mut d);
        assert_eq!(d.undo_label(), Some("Text"));
        assert!(d.undo() && d.undo());
        assert_eq!(dark(&d, 0, 320), 0);
    }
}
