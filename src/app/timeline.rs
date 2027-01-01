//! Animation: the timeline, playing, the frames that show through, and
//! the dialogs that go with them.

use super::{App, Cmd, dialogs, sound};
use crate::anim::{DURATIONS, Direction, Tag};
use crate::color::Rgba;
use crate::composite::{Source, flatten_to_layer};
use crate::document::{DocId, Document};
use crate::export::{FrameExport, FrameFile};
use crate::keymap::Action;
use crate::settings::MAX_ONION;
use crate::sound::Sound;
use crate::view::{View, ViewTransform, textured_quad};
use eframe::egui::{self, Color32, Rect, RichText, Sense, Stroke, Vec2, pos2, vec2};
use std::ops::RangeInclusive;

/// What can be done with frames. Those that work on several take the ones
/// picked in the timeline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FrameCmd {
    /// Turn to a frame, by its place.
    GoTo(usize),
    /// Turn to one so many places on, going round at the ends.
    Step(i32),
    Play,
    New,
    NewEmpty,
    Delete,
    Move(i32),
    Reverse,
    Duration(u32),
    AddTag,
    Link,
    Unlink,
    /// Copy the active layer's picture to the next frame.
    CopyOn,
    /// The active layer is the same in every frame, or no longer.
    Still(bool),
}

/// An animation that is playing.
pub struct Playing {
    pub doc: DocId,
    /// The frame it goes back to.
    home: usize,
    order: Vec<usize>,
    at: usize,
    /// When the next frame is due.
    next: f64,
    /// Its sounds are heard, and lead.
    sound: Option<Heard>,
}

/// What the sound card was given to go with the frames.
struct Heard {
    times: Vec<f64>,
    sounds: Vec<Sound>,
    looped: bool,
    /// When it was asked for.
    asked: f64,
}

/// A frame that shows through, as a texture.
pub struct OnionSkin {
    pub(super) doc: DocId,
    revision: u64,
    frame: usize,
    /// How far it is from the current one.
    away: i32,
    tinted: bool,
    texture: egui::TextureHandle,
}

/// Changing a tag.
pub struct TagDialog {
    doc: DocId,
    index: usize,
    tag: Tag,
    /// Added for this dialog, so it goes again if that is called off.
    new: bool,
    /// Put the cursor in the name.
    focus: bool,
}

/// Cutting a sheet up into frames.
pub struct SheetDialog {
    doc: DocId,
    w: i32,
    h: i32,
    count: usize,
}

/// Writing an animation to a file.
pub struct ExportDialog {
    doc: DocId,
    what: FrameExport,
}

/// The larger dimensions are left without skins: one would take as long to
/// make as several frames take to draw.
const MAX_SKIN: i64 = 4096 * 4096;

const NAMES: f32 = 150.0;
const CELL: Vec2 = vec2(24.0, 20.0);
const TAGS: f32 = 17.0;
const NUMBERS: f32 = 18.0;

impl App {
    /// Whether the timeline has a place on the screen.
    fn timeline_wanted(&self) -> bool {
        self.ui.timeline && self.active_doc().is_some_and(|d| d.state.animated() || !d.state.sounds.is_empty() || self.pixel_mode())
    }

    /// The frames picked in the timeline: a stretch, or the current one.
    fn picked_frames(&self, d: &Document) -> RangeInclusive<usize> {
        let now = d.state.frame;
        match self.ui.frame_anchor {
            Some((doc, from)) if doc == d.id => {
                let from = from.min(d.state.frames.len() - 1);
                from.min(now)..=from.max(now)
            }
            _ => now..=now,
        }
    }

    pub(super) fn frame_command(&mut self, ctx: &egui::Context, cmd: FrameCmd) {
        if cmd == FrameCmd::Play {
            if self.playing.is_none() {
                self.start_playing(ctx);
            } else {
                self.stop_playing();
            }
            return;
        }
        let Some(d) = self.active_doc() else { return };
        let picked = self.picked_frames(d);
        let (now, count, active) = (d.state.frame, d.state.frames.len(), d.state.active);
        let Some(d) = self.active_doc_mut() else { return };
        // Frames picked stay picked only if they are still there after it.
        let mut keep = false;
        let mut failed = None;
        match cmd {
            FrameCmd::Play => {}
            FrameCmd::GoTo(n) => {
                d.go_to_frame(n.min(count - 1));
                keep = true;
            }
            FrameCmd::Step(by) => {
                d.go_to_frame((now as i32 + by).rem_euclid(count as i32) as usize);
            }
            FrameCmd::New => {
                d.add_frame(true);
            }
            FrameCmd::NewEmpty => {
                d.add_frame(false);
            }
            FrameCmd::Delete => {
                if !d.delete_frames(picked) {
                    failed = Some("An image has at least one frame");
                }
            }
            FrameCmd::Move(by) => {
                let to = (*picked.start() as i32 + by).max(0) as usize;
                keep = d.move_frames(picked.clone(), to);
                let id = d.id;
                if keep && picked.start() != picked.end() {
                    let shift = d.state.frame as i32 - now as i32;
                    if let Some((_, from)) = self.ui.frame_anchor.filter(|(doc, _)| *doc == id) {
                        self.ui.frame_anchor = Some((id, (from as i32 + shift).max(0) as usize));
                    }
                }
            }
            FrameCmd::Reverse => {
                let range = if picked.start() == picked.end() { 0..=count - 1 } else { picked };
                keep = d.reverse_frames(range);
            }
            FrameCmd::Duration(ms) => {
                d.set_duration(picked, ms);
                keep = true;
            }
            FrameCmd::AddTag => {
                let index = d.add_tag(picked);
                let (doc, tag) = (d.id, d.state.tags[index].clone());
                self.dialogs.tag = Some(TagDialog { doc, index, tag, new: true, focus: true });
                keep = true;
            }
            FrameCmd::Link | FrameCmd::Unlink => {
                let range = if picked.start() == picked.end() && cmd == FrameCmd::Link { now..=(now + 1).min(count - 1) } else { picked };
                keep = true;
                let done = if cmd == FrameCmd::Link { d.link_cels(active, range) } else { d.unlink_cels(active, range) };
                if !done {
                    failed = Some(if cmd == FrameCmd::Link {
                        "Pick several frames to have the layer show one picture in them"
                    } else {
                        "The layer's picture here belongs to this frame alone"
                    });
                }
            }
            FrameCmd::CopyOn => {
                if now + 1 >= count || !d.copy_cel(active, now, now + 1) {
                    failed = Some("There is no next frame with a picture of its own");
                }
            }
            FrameCmd::Still(still) => {
                d.set_still(active, still);
                keep = true;
            }
        }
        if !keep {
            self.ui.frame_anchor = None;
        }
        if let Some(text) = failed {
            self.notify(text);
        }
        if matches!(cmd, FrameCmd::GoTo(_) | FrameCmd::Step(_)) {
            self.sound_frame(ctx);
        }
    }

    // ------------------------------------------------------------ playing

    fn start_playing(&mut self, ctx: &egui::Context) {
        let Some(d) = self.active_doc().filter(|d| d.state.animated()) else {
            self.notify("There is only one frame. Animation ▸ New Frame adds another.");
            return;
        };
        let home = d.state.frame;
        // The shortest tag round the current frame is what plays.
        let tags = d.state.tags.iter().enumerate().filter(|(_, t)| (t.from..=t.to).contains(&home));
        // One frame is nothing to play.
        let tag = tags.filter(|(_, t)| t.to > t.from).min_by_key(|(_, t)| t.to - t.from).map(|(i, _)| i).filter(|_| self.ui.play_tag);
        let order = d.state.play_order(tag);
        let at = order.iter().position(|&f| f == home).unwrap_or(0);
        let next = self.now + d.state.frames[home].duration as f64 / 1000.0;
        self.playing = Some(Playing { doc: d.id, home, order, at, next, sound: None });
        self.start_sound(ctx);
        ctx.request_repaint();
    }

    /// Have the sounds heard from the frame that is showing on. They are
    /// only when the frames go by in order: what is played backwards is
    /// silent.
    fn start_sound(&mut self, ctx: &egui::Context) {
        let Some(p) = &self.playing else { return };
        let Some(d) = self.doc_index(p.doc).map(|di| &self.docs[di].doc) else { return };
        let (first, last, now) = (p.order[0], p.order[p.order.len() - 1], p.order[p.at]);
        let forward = p.order.iter().copied().eq(first..=last);
        let sounds = d.state.sounds.clone();
        if sounds.is_empty() || !forward || !self.ui.play_sound {
            self.playing.as_mut().unwrap().sound = None;
            return;
        }
        let times = d.state.frame_times();
        let reel = d.state.reel(first, last, now, self.ui.play_loop);
        let next = self.now + times[now + 1] - times[now];
        let heard = self.sound_out(ctx, reel);
        let p = self.playing.as_mut().unwrap();
        p.next = next;
        p.sound = heard.then_some(Heard { times, sounds, looped: self.ui.play_loop, asked: self.now });
    }

    /// The time the frames go by: the sound card's while there is sound,
    /// counted from when it was asked for it.
    fn play_clock(&mut self, ctx: &egui::Context) -> f64 {
        let Some(p) = &self.playing else { return self.now };
        let Some(d) = self.doc_index(p.doc).map(|di| &self.docs[di].doc) else { return self.now };
        let Some(heard) = &p.sound else { return self.now };
        let wanted = self.ui.play_sound && !d.state.sounds.is_empty();
        if !wanted || d.state.frame_times() != heard.times {
            self.start_sound(ctx);
            if let Some((player, _)) = self.player.as_ref().filter(|_| !wanted) {
                player.stop();
                self.playing.as_mut().unwrap().next = self.now;
            }
            return self.now;
        }
        let Some((player, _)) = self.player.as_ref().filter(|(p, _)| !p.is_broken()) else {
            let p = self.playing.as_mut().unwrap();
            (p.sound, p.next) = (None, self.now);
            return self.now;
        };
        let (asked, looped) = (heard.asked, self.ui.play_loop);
        let changed = heard.sounds != d.state.sounds || heard.looped != looped;
        if changed {
            player.change(d.state.reel(p.order[0], p.order[p.order.len() - 1], p.order[p.at], looped));
        }
        let elapsed = player.elapsed();
        let sounds = changed.then(|| d.state.sounds.clone());
        let p = self.playing.as_mut().unwrap();
        if let (Some(sounds), Some(heard)) = (sounds, &mut p.sound) {
            (heard.sounds, heard.looped) = (sounds, looped);
        }
        match elapsed {
            Some(elapsed) => asked + elapsed,
            // It takes a moment to start. If it never does, go on without.
            None if self.now - asked < 1.0 => asked,
            None => {
                (p.sound, p.next) = (None, self.now);
                self.now
            }
        }
    }

    pub(super) fn stop_playing(&mut self) {
        if let Some((player, _)) = self.player.as_ref().filter(|_| self.playing.is_some()) {
            player.stop();
        }
        if let Some(p) = self.playing.take()
            && let Some(di) = self.doc_index(p.doc)
        {
            self.docs[di].doc.go_to_frame(p.home);
        }
    }

    /// Turn to the next frame when it is time.
    pub(super) fn play(&mut self, ctx: &egui::Context) {
        let clock = self.play_clock(ctx);
        let Some(p) = &mut self.playing else { return };
        let Some(entry) = self.docs.iter_mut().find(|e| e.doc.id == p.doc) else {
            self.playing = None;
            return;
        };
        let d = &mut entry.doc;
        // The frames may have changed under it.
        if p.order.iter().any(|&f| f >= d.state.frames.len()) {
            self.playing = None;
            return;
        }
        let mut ended = false;
        // After a long pause, do not rush through what was missed.
        if p.sound.is_none() && clock - p.next > 1.0 {
            p.next = clock;
        }
        while clock >= p.next && !ended {
            if p.at + 1 >= p.order.len() && !self.ui.play_loop {
                ended = true;
            } else {
                p.at = (p.at + 1) % p.order.len();
                p.next += d.state.frames[p.order[p.at]].duration as f64 / 1000.0;
            }
        }
        d.go_to_frame(p.order[p.at]);
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(
            (p.next - clock).clamp(0.001, if p.sound.is_some() { 0.02 } else { 1.0 }),
        ));
        if ended {
            self.stop_playing();
        }
    }

    // --------------------------------------------------------- onion skin

    /// Bring the frames that show through up to date for an image.
    pub(super) fn make_skins(&mut self, ctx: &egui::Context, di: usize) {
        let onion = self.ui.onion;
        let d = &self.docs[di].doc;
        let (id, revision, now, count) = (d.id, d.revision(), d.state.frame as i32, d.state.frames.len() as i32);
        let fits = d.width() as i64 * d.height() as i64 <= MAX_SKIN;
        if !onion.on || count < 2 || !fits || self.playing.is_some() {
            self.skins.retain(|s| s.doc != id);
            return;
        }
        let reach = |n: usize| n.min(MAX_ONION) as i32;
        let wanted: Vec<i32> = (-reach(onion.before)..=reach(onion.after)).filter(|a| *a != 0 && (0..count).contains(&(now + a))).collect();
        let current = |s: &OnionSkin| s.revision == revision && s.tinted == onion.tinted && s.frame as i32 == now + s.away;
        if self.skins.iter().filter(|s| s.doc == id).map(|s| s.away).eq(wanted.iter().copied())
            && self.skins.iter().all(|s| s.doc != id || current(s))
        {
            return;
        }
        // While a stroke is going on the neighbours stay as they are.
        if !self.drag.is_none() && self.skins.iter().any(|s| s.doc == id) {
            return;
        }
        self.skins.retain(|s| s.doc != id);
        let picture = |frame: usize| {
            let mut state = d.state.at_frame(frame);
            // What is the same in every frame would only be laid over itself.
            for layer in state.layers.iter_mut().filter(|l| l.has_paint() && l.cels.is_empty()) {
                layer.visible = false;
            }
            let flat = flatten_to_layer(Source { state: &state, overlay: None });
            match d.state.space.converter_to(&self.screen) {
                Some(convert) => convert.layer(&flat).to_rgba8(),
                None => flat.to_rgba8(),
            }
        };
        let here = picture(now as usize);
        for away in wanted {
            let frame = (now + away) as usize;
            let mut rgba = picture(frame);
            // Nor does a frame show where it is no different from this one:
            // that would only tint the colours being worked with.
            for (skin, own) in rgba.chunks_exact_mut(4).zip(here.chunks_exact(4)) {
                if skin == own {
                    skin.fill(0);
                }
            }
            if onion.tinted {
                let tint = if away < 0 { [235, 60, 60] } else { [60, 110, 245] };
                for (i, v) in rgba.iter_mut().enumerate().filter(|(i, _)| i % 4 != 3) {
                    *v = ((*v as u32 + 2 * tint[i % 4]) / 3) as u8;
                }
            }
            let image = egui::ColorImage::from_rgba_unmultiplied([d.width() as usize, d.height() as usize], &rgba);
            let options = egui::TextureOptions { magnification: egui::TextureFilter::Nearest, ..egui::TextureOptions::LINEAR };
            let texture = ctx.load_texture(format!("specks-onion-{away}"), image, options);
            self.skins.push(OnionSkin { doc: id, revision, frame, away, tinted: onion.tinted, texture });
        }
    }

    pub(super) fn paint_skins(&self, painter: &egui::Painter, view: &View, t: &ViewTransform, di: usize) {
        let d = &self.docs[di].doc;
        let (w, h) = (d.width() as f32, d.height() as f32);
        let ppp = painter.pixels_per_point();
        let snap = |p: egui::Pos2| if view.rotation == 0.0 { pos2((p.x * ppp).round() / ppp, (p.y * ppp).round() / ppp) } else { p };
        let corners = [vec2(0.0, 0.0), vec2(w, 0.0), vec2(w, h), vec2(0.0, h)].map(|p| snap(t.doc_to_screen(p)));
        for skin in self.skins.iter().filter(|s| s.doc == d.id) {
            let alpha = self.ui.onion.strength.clamp(0.05, 1.0) / skin.away.unsigned_abs() as f32;
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            painter.add(textured_quad(skin.texture.id(), corners, uv, Color32::from_white_alpha((alpha * 255.0) as u8)));
        }
    }

    // ----------------------------------------------------------- timeline

    pub(super) fn timeline_panel(&mut self, ui: &mut egui::Ui) {
        if !self.timeline_wanted() {
            return;
        }
        let panel = egui::Panel::bottom("specks-timeline").resizable(true).default_size(self.ui.timeline_height).min_size(90.0);
        let shown = panel.show(ui, |ui| {
            ui.add_space(2.0);
            self.timeline_bar(ui);
            ui.separator();
            self.timeline_grid(ui);
        });
        self.ui.timeline_height = shown.response.rect.height();
    }

    fn timeline_bar(&mut self, ui: &mut egui::Ui) {
        let Some(d) = self.active_doc() else { return };
        let keys = self.keymap.labels();
        let (now, count, id) = (d.state.frame, d.state.frames.len(), d.id);
        let picked = self.picked_frames(d);
        let several = picked.start() != picked.end();
        let sounds = !d.state.sounds.is_empty();
        let mut duration = d.state.frames[*picked.start()].duration;
        let playing = self.playing.as_ref().is_some_and(|p| p.doc == id);
        let tip = |text: &str, action: Action| match keys.get(&action).filter(|k| !k.is_empty()) {
            Some(k) => format!("{text}  ({k})"),
            None => text.to_owned(),
        };
        let mut cmd = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let many = count > 1;
            let mut button = |ui: &mut egui::Ui, enabled: bool, text: &str, tip: String, what: FrameCmd| {
                if ui.add_enabled(enabled, egui::Button::new(text)).on_hover_text(tip).clicked() {
                    cmd = Some(what);
                }
            };
            button(ui, many, "⏮", tip("First frame", Action::FrameFirst), FrameCmd::GoTo(0));
            button(ui, many, "◀", tip("Previous frame", Action::FramePrevious), FrameCmd::Step(-1));
            let play =
                if playing { ("⏹ Stop", "Stop, and go back to the frame it began on") } else { ("▶ Play", "Play the animation") };
            button(ui, many, play.0, tip(play.1, Action::Play), FrameCmd::Play);
            button(ui, many, "▶", tip("Next frame", Action::FrameNext), FrameCmd::Step(1));
            button(ui, many, "⏭", tip("Last frame", Action::FrameLast), FrameCmd::GoTo(count - 1));
            ui.label(format!("{} / {count}", now + 1));
            ui.separator();
            button(ui, true, "+ Frame", tip("Add a frame after this one, with the same on it", Action::FrameNew), FrameCmd::New);
            button(ui, true, "+ Empty", tip("Add a frame with nothing on it", Action::FrameNewEmpty), FrameCmd::NewEmpty);
            button(ui, many, "Delete", tip("Delete the picked frames", Action::FrameDelete), FrameCmd::Delete);
            button(ui, *picked.start() > 0, "⬅", "Move the picked frames earlier".to_owned(), FrameCmd::Move(-1));
            button(ui, picked.end() + 1 < count, "➡", "Move the picked frames later".to_owned(), FrameCmd::Move(1));
            ui.separator();
            let drag = egui::DragValue::new(&mut duration).range(DURATIONS).speed(2.0).suffix(" ms");
            let shown =
                ui.add(drag).on_hover_text(if several { "How long each picked frame is shown" } else { "How long this frame is shown" });
            if shown.changed() {
                cmd = Some(FrameCmd::Duration(duration));
            }
            let tag = if several {
                "Name the picked frames, to play and export them on their own"
            } else {
                "Name a stretch of frames, to play and export it on its own. Shift+click in the timeline picks several."
            };
            if ui.button("Tag…").on_hover_text(tag).clicked() {
                cmd = Some(FrameCmd::AddTag);
            }
            ui.separator();
            ui.checkbox(&mut self.ui.play_loop, "Loop").on_hover_text("Start over at the end");
            ui.checkbox(&mut self.ui.play_tag, "By tag").on_hover_text("Play only the tag that the current frame is in, if it is in one");
            if sounds {
                ui.toggle_value(&mut self.ui.play_sound, "🔊").on_hover_text("Play the sounds too, and hear a frame's when turning to it");
            }
            ui.separator();
            let onion = &mut self.ui.onion;
            ui.checkbox(&mut onion.on, "Onion skin").on_hover_text(tip("Let the frames before and after show through", Action::OnionSkin));
            let config = egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
            egui::containers::menu::MenuButton::new("⚙").config(config).ui(ui, |ui| {
                ui.set_min_width(200.0);
                egui::Grid::new("specks-onion").num_columns(2).show(ui, |ui| {
                    ui.label("Frames before");
                    ui.add(egui::Slider::new(&mut onion.before, 0..=MAX_ONION));
                    ui.end_row();
                    ui.label("Frames after");
                    ui.add(egui::Slider::new(&mut onion.after, 0..=MAX_ONION));
                    ui.end_row();
                    ui.label("Strength");
                    ui.add(egui::Slider::new(&mut onion.strength, 0.05..=1.0).custom_formatter(|v, _| format!("{:.0}%", v * 100.0)));
                    ui.end_row();
                });
                ui.checkbox(&mut onion.tinted, "Red before, blue after");
            });
        });
        if let Some(cmd) = cmd {
            self.cmds.push(Cmd::Frames(cmd));
        }
    }

    fn timeline_grid(&mut self, ui: &mut egui::Ui) {
        let Some(di) = self.active_doc_index() else { return };
        let picked = self.picked_frames(&self.docs[di].doc);
        let busy = !self.drag.is_none();
        let mut cmds = Vec::new();
        let mut tag_clicked = None;
        let mut anchor = self.ui.frame_anchor;
        let d = &mut self.docs[di].doc;
        let id = d.id;
        let (now, count) = (d.state.frame, d.state.frames.len());
        // Top of the stack first, without what is in a folded group.
        let mut rows = Vec::new();
        let mut folded: Option<u8> = None;
        for (i, layer) in d.state.layers.iter().enumerate().rev() {
            if folded.is_none_or(|depth| layer.depth <= depth) {
                folded = layer.group.filter(|g| g.folded).map(|_| layer.depth);
                rows.push(i);
            }
        }
        let head = TAGS + NUMBERS;
        let sounds_at = head + rows.len() as f32 * CELL.y;
        let size = vec2(NAMES + count as f32 * CELL.x + 8.0, sounds_at + d.state.sounds.len() as f32 * sound::ROW);
        let times = if d.state.sounds.is_empty() { Vec::new() } else { d.state.frame_times() };
        let mut held = self.ui.sound_held;
        let mut sound_clicked = None;
        let scroll = egui::ScrollArea::both().auto_shrink(false).id_salt("specks-timeline-grid");
        // Keep the current frame in sight when it changes.
        let follow = self.ui.frame_seen != (id, now);
        self.ui.frame_seen = (id, now);
        scroll.show_viewport(ui, |ui, view| {
            let (rect, response) = ui.allocate_exact_size(size.max(view.size()), Sense::click_and_drag());
            let (left, top) = (rect.left() + view.left(), rect.top() + view.top());
            let cell_x = |n: usize| rect.left() + NAMES + n as f32 * CELL.x;
            if follow {
                // The names cover the first part of what is in view.
                let x = cell_x(now);
                let wide = Rect::from_min_max(pos2(x - NAMES, top), pos2(x + CELL.x * 2.0, top + 1.0));
                ui.scroll_to_rect(wide, None);
            }
            let visuals = ui.visuals().clone();
            let (text, weak, accent) = (visuals.text_color(), visuals.weak_text_color(), visuals.selection.bg_fill);
            let font = egui::FontId::proportional(11.0);
            let clip = ui.clip_rect();
            let grid = Rect::from_min_max(pos2(left + NAMES, top + head), clip.max);
            let first = ((view.left() / CELL.x).floor().max(0.0) as usize).min(count - 1);
            let last = (((view.right() - NAMES) / CELL.x).ceil().max(0.0) as usize).min(count - 1);

            // The pictures.
            let painter = ui.painter().with_clip_rect(grid.intersect(clip));
            for (row, &i) in rows.iter().enumerate() {
                let y = rect.top() + head + row as f32 * CELL.y;
                if y > clip.bottom() || y + CELL.y < top {
                    continue;
                }
                let layer = &d.state.layers[i];
                for n in first..=last {
                    let cell = Rect::from_min_size(pos2(cell_x(n), y), CELL);
                    let fill = match (n == now, i == d.state.active, picked.contains(&n)) {
                        (true, true, _) => accent,
                        (true, false, _) | (false, true, true) => accent.gamma_multiply(0.5),
                        (false, false, true) => accent.gamma_multiply(0.3),
                        (false, true, false) => visuals.faint_bg_color.gamma_multiply(2.0),
                        _ => Color32::TRANSPARENT,
                    };
                    painter.rect_filled(cell, 0.0, fill);
                    painter.rect_stroke(cell, 0.0, Stroke::new(0.5, weak.gamma_multiply(0.4)), egui::StrokeKind::Inside);
                    if !layer.has_paint() {
                        continue;
                    }
                    let centre = cell.center();
                    if layer.cels.is_empty() && count > 1 {
                        // One picture all along.
                        painter.line_segment([pos2(cell.left(), centre.y), pos2(cell.right(), centre.y)], Stroke::new(3.0, weak));
                        continue;
                    }
                    let link = layer.link(n);
                    for (other, x) in [(n.checked_sub(1), cell.left()), (Some(n + 1).filter(|m| *m < count), cell.right())] {
                        if other.is_some_and(|m| layer.link(m) == link) {
                            painter.line_segment([pos2(x, centre.y), centre], Stroke::new(2.0, text));
                        }
                    }
                    if layer.cel_pixels(n, now).is_blank() {
                        painter.circle_stroke(centre, 3.5, Stroke::new(1.0, weak));
                    } else {
                        painter.circle_filled(centre, 4.0, text);
                    }
                }
            }

            // What is heard.
            for (i, s) in d.state.sounds.iter().enumerate() {
                let y = rect.top() + sounds_at + i as f32 * sound::ROW;
                let row = Rect::from_min_max(pos2(cell_x(0), y), pos2(cell_x(count), y + sound::ROW));
                if y > clip.bottom() || row.bottom() < top {
                    continue;
                }
                let here = Rect::from_min_size(pos2(cell_x(now), y), vec2(CELL.x, sound::ROW));
                painter.rect_filled(here, 0.0, accent.gamma_multiply(0.5));
                let colours = (Color32::from_rgb(120, 205, 190), Color32::from_rgb(38, 72, 68));
                sound::paint_row(&painter, s, &times, row, (cell_x(0), CELL.x), colours);
            }

            // The numbers and tags above them, which stay in sight.
            let header = Rect::from_min_max(pos2(left + NAMES, top), pos2(clip.right(), top + head));
            let painter = ui.painter().with_clip_rect(header.intersect(clip));
            painter.rect_filled(header, 0.0, visuals.panel_fill);
            for n in first..=last {
                let cell = Rect::from_min_size(pos2(cell_x(n), top + TAGS), vec2(CELL.x, NUMBERS));
                if n == now {
                    painter.rect_filled(cell, 0.0, accent);
                } else if picked.contains(&n) {
                    painter.rect_filled(cell, 0.0, accent.gamma_multiply(0.4));
                }
                painter.text(
                    cell.center(),
                    egui::Align2::CENTER_CENTER,
                    n + 1,
                    font.clone(),
                    if n == now { visuals.strong_text_color() } else { text },
                );
            }
            let tag_rect =
                |tag: &Tag| Rect::from_min_max(pos2(cell_x(tag.from) + 1.0, top + 1.0), pos2(cell_x(tag.to + 1) - 1.0, top + TAGS - 1.0));
            for (i, tag) in d.state.tags.iter().enumerate() {
                let bar = tag_rect(tag);
                painter.rect_filled(bar, 2.0, tag_colour(i));
                let painter = painter.with_clip_rect(bar.intersect(painter.clip_rect()));
                painter.text(bar.left_center() + vec2(3.0, 0.0), egui::Align2::LEFT_CENTER, &tag.name, font.clone(), Color32::WHITE);
            }

            // The names, which stay in sight too.
            let names = Rect::from_min_max(pos2(left, top), pos2(left + NAMES, clip.bottom()));
            let painter = ui.painter().with_clip_rect(names.intersect(clip));
            painter.rect_filled(names, 0.0, visuals.panel_fill);
            for (row, &i) in rows.iter().enumerate() {
                let y = rect.top() + head + row as f32 * CELL.y;
                let line = Rect::from_min_size(pos2(left, y), vec2(NAMES - 2.0, CELL.y));
                if i == d.state.active {
                    painter.rect_filled(line, 2.0, accent.gamma_multiply(0.4));
                }
                let layer = &d.state.layers[i];
                let at = line.left_center() + vec2(4.0 + layer.depth as f32 * 10.0, 0.0);
                painter.text(at, egui::Align2::LEFT_CENTER, &layer.name, font.clone(), if d.state.shown(i) { text } else { weak });
            }
            for (i, s) in d.state.sounds.iter().enumerate() {
                let y = rect.top() + sounds_at + (i as f32 + 0.5) * sound::ROW;
                let name = format!("{} {}", if s.muted { "🔇" } else { "🔊" }, s.name);
                painter.text(pos2(left + 4.0, y), egui::Align2::LEFT_CENTER, name, font.clone(), if s.muted { weak } else { text });
            }
            painter.rect_filled(Rect::from_min_size(names.min, vec2(NAMES, head)), 0.0, visuals.panel_fill);
            painter.text(pos2(left + 4.0, top + TAGS + NUMBERS / 2.0), egui::Align2::LEFT_CENTER, "Layer", font.clone(), weak);

            // What the pointer does. The menu has to be shown whatever that
            // is, or it would close.
            'pointer: {
                let Some(at) = response.interact_pointer_pos().or(response.hover_pos()) else { break 'pointer };
                let over_tag = (at.y < top + TAGS && at.x > left + NAMES)
                    .then(|| d.state.tags.iter().rposition(|t| tag_rect(t).contains(at)))
                    .flatten();
                let frame = (at.x > left + NAMES).then(|| (((at.x - cell_x(0)) / CELL.x).max(0.0) as usize).min(count - 1));
                let row = (at.y > top + head).then(|| ((at.y - rect.top() - head) / CELL.y) as usize).and_then(|r| rows.get(r).copied());
                if let Some(i) = over_tag {
                    response.clone().on_hover_text(format!(
                        "{}, frames {} to {}. Click to change it.",
                        d.state.tags[i].name,
                        d.state.tags[i].from + 1,
                        d.state.tags[i].to + 1
                    ));
                    if response.clicked() {
                        tag_clicked = Some(i);
                        break 'pointer;
                    }
                }
                let over_sound = (at.y > top + head && at.y > rect.top() + sounds_at)
                    .then(|| ((at.y - rect.top() - sounds_at) / sound::ROW) as usize)
                    .filter(|i| *i < d.state.sounds.len());
                if let Some(i) = over_sound
                    && held.is_none()
                {
                    response.clone().on_hover_text(format!("{}. Click to change it; drag it to another frame.", d.state.sounds[i].name));
                }
                let down = response.is_pointer_button_down_on() || response.clicked() || response.secondary_clicked();
                let pressed = ui.input(|i| i.pointer.any_pressed());
                if busy || !down {
                    break 'pointer;
                }
                if ui.input(|i| i.pointer.primary_pressed()) {
                    held = over_sound.map(|i| (i, frame.unwrap_or(0), d.state.sounds[i].from));
                }
                if let Some((i, grabbed, from)) = held {
                    if response.clicked() {
                        sound_clicked = Some(i);
                    } else if response.dragged()
                        && let (Some(n), Some(s)) = (frame, d.state.sounds.get(i).cloned())
                    {
                        d.set_sound(i, Sound { from: (from + n).saturating_sub(grabbed).min(count - 1), ..s });
                    }
                    break 'pointer;
                }
                if pressed && let Some(i) = row {
                    d.state.active = i;
                    d.edit_mask = false;
                }
                // Dragging along the numbers turns the pages.
                let scrub = at.y < top + head && response.dragged();
                if let Some(n) = frame
                    && (pressed || scrub)
                {
                    if ui.input(|i| i.modifiers.shift) {
                        anchor = anchor.filter(|(doc, _)| *doc == id).or(Some((id, now)));
                    } else if ui.input(|i| i.pointer.primary_down()) || !picked.contains(&n) {
                        anchor = None;
                    }
                    // A menu opened over picked frames is about all of them.
                    if n != now && !(ui.input(|i| i.pointer.secondary_down()) && picked.contains(&n)) {
                        cmds.push(Cmd::Frames(FrameCmd::GoTo(n)));
                    }
                }
            }
            response.context_menu(|ui| frame_menu(ui, d, &picked, &mut cmds));
        });
        if !ui.input(|i| i.pointer.primary_down()) {
            held = None;
        }
        self.ui.sound_held = held;
        self.ui.frame_anchor = anchor;
        self.cmds.extend(cmds);
        if let Some(index) = sound_clicked {
            self.open_sound_dialog(id, index);
        }
        if let Some(index) = tag_clicked {
            let tag = self.docs[di].doc.state.tags[index].clone();
            self.dialogs.tag = Some(TagDialog { doc: id, index, tag, new: false, focus: true });
        }
    }

    /// The entries of the Animation menu.
    pub(super) fn animation_menu(&mut self, ui: &mut egui::Ui, key: &dyn Fn(Action) -> String) {
        use super::panels::item;
        let Some(d) = self.active_doc() else {
            ui.weak("No image is open");
            return;
        };
        let many = d.state.animated();
        let picked = self.picked_frames(d);
        for (enabled, text, action) in [
            (many, if self.playing.is_some() { "Stop" } else { "Play" }, Action::Play),
            (many, "Previous Frame", Action::FramePrevious),
            (many, "Next Frame", Action::FrameNext),
            (many, "First Frame", Action::FrameFirst),
            (many, "Last Frame", Action::FrameLast),
        ] {
            if item(ui, enabled, text, &key(action)) {
                self.act(action);
            }
        }
        ui.separator();
        for (enabled, text, action) in [
            (true, "New Frame", Action::FrameNew),
            (true, "New Empty Frame", Action::FrameNewEmpty),
            (many, if picked.start() == picked.end() { "Delete Frame" } else { "Delete Frames" }, Action::FrameDelete),
        ] {
            if item(ui, enabled, text, &key(action)) {
                self.act(action);
            }
        }
        let mut cmds = Vec::new();
        if let Some(d) = self.active_doc_mut() {
            cel_items(ui, d, &picked, &mut cmds);
        }
        self.cmds.extend(cmds);
        ui.separator();
        if ui.checkbox(&mut self.ui.timeline, "Timeline").clicked() {
            ui.close();
        }
        ui.checkbox(&mut self.ui.onion.on, "Onion Skin");
        ui.separator();
        if item(ui, !many, "Cut Sheet Into Frames…", &key(Action::CutSheet)) {
            self.open_sheet_dialog();
        }
        if item(ui, true, "Add Images as Frames…", &key(Action::ImportFrames)) {
            self.cmds.push(Cmd::ImportFrames);
        }
        if item(ui, true, "Add Sound…", &key(Action::ImportSound)) {
            self.cmds.push(Cmd::ImportSound);
        }
        if item(ui, true, "Export Animation…", &key(Action::ExportAnimation)) {
            self.open_export_dialog();
        }
    }

    // ------------------------------------------------------------ dialogs

    pub(super) fn open_sheet_dialog(&mut self) {
        let Some(d) = self.active_doc() else { return };
        // A strip of squares is the likeliest.
        let side = d.width().min(d.height());
        self.dialogs.sheet = Some(SheetDialog { doc: d.id, w: side, h: side, count: usize::MAX });
    }

    pub(super) fn open_export_dialog(&mut self) {
        let Some(d) = self.active_doc() else { return };
        self.dialogs.export = Some(ExportDialog { doc: d.id, what: FrameExport::default() });
    }

    pub(super) fn timeline_dialogs(&mut self, ctx: &egui::Context) {
        self.tag_dialog(ctx);
        self.sound_dialog(ctx);
        self.sheet_dialog(ctx);
        self.export_dialog(ctx);
    }

    fn tag_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut t) = self.dialogs.tag.take() else { return };
        let Some(di) = self.doc_index(t.doc).filter(|&di| t.index < self.docs[di].doc.state.tags.len()) else { return };
        let count = self.docs[di].doc.state.frames.len();
        let (mut result, mut delete) = (None, false);
        egui::Modal::new(egui::Id::unique("specks-tag")).show(ctx, |ui| {
            ui.set_width(280.0);
            ui.heading("Tag");
            ui.add_space(6.0);
            egui::Grid::new("specks-tag-fields").num_columns(2).show(ui, |ui| {
                ui.label("Name");
                let mut edit = egui::TextEdit::singleline(&mut t.tag.name).desired_width(170.0).show(ui);
                if std::mem::take(&mut t.focus) {
                    // The name is there to be typed over.
                    let end = egui::text::CCursor::new(t.tag.name.chars().count());
                    edit.state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), end)));
                    edit.state.store(ui.ctx(), edit.response.id);
                    edit.response.request_focus();
                }
                ui.end_row();
                ui.label("Frames");
                ui.horizontal(|ui| {
                    let (mut from, mut to) = (t.tag.from + 1, t.tag.to + 1);
                    ui.add(egui::DragValue::new(&mut from).range(1..=count));
                    ui.label("to");
                    ui.add(egui::DragValue::new(&mut to).range(1..=count));
                    (t.tag.from, t.tag.to) = (from - 1, to.max(from) - 1);
                });
                ui.end_row();
                ui.label("Plays");
                egui::ComboBox::from_id_salt("specks-tag-direction").selected_text(t.tag.direction.name()).show_ui(ui, |ui| {
                    for direction in Direction::ALL {
                        ui.selectable_value(&mut t.tag.direction, direction, direction.name());
                    }
                });
                ui.end_row();
            });
            ui.add_space(4.0);
            delete = !t.new && ui.button("Delete This Tag").clicked();
            result = dialogs::confirm_row(ui, "OK");
        });
        let d = &mut self.docs[di].doc;
        match result {
            _ if delete => {
                d.delete_tag(t.index);
            }
            Some(true) => {
                if t.tag.name.trim().is_empty() {
                    t.tag.name = d.state.tags[t.index].name.clone();
                }
                d.set_tag(t.index, t.tag);
            }
            Some(false) if t.new => d.revert_checkpoint(),
            Some(false) => {}
            None => self.dialogs.tag = Some(t),
        }
    }

    fn sheet_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut s) = self.dialogs.sheet.take() else { return };
        let Some(di) = self.doc_index(s.doc) else { return };
        let (w, h) = (self.docs[di].doc.width(), self.docs[di].doc.height());
        let mut result = None;
        let mut most = 0;
        egui::Modal::new(egui::Id::unique("specks-sheet")).show(ctx, |ui| {
            ui.set_width(300.0);
            ui.heading("Cut Sheet Into Frames");
            ui.label(RichText::new(format!("The image is {w} × {h} px. Its frames are read in rows from the top left.")).weak());
            ui.add_space(6.0);
            let (mut columns, mut rows) = ((w / s.w).max(1), (h / s.h).max(1));
            egui::Grid::new("specks-sheet-fields").num_columns(2).show(ui, |ui| {
                ui.label("Frame size");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut s.w).range(1..=w).suffix(" px"));
                    ui.label("×");
                    ui.add(egui::DragValue::new(&mut s.h).range(1..=h).suffix(" px"));
                });
                ui.end_row();
                ui.label("Columns and rows");
                ui.horizontal(|ui| {
                    if ui.add(egui::DragValue::new(&mut columns).range(1..=w)).changed() {
                        s.w = (w / columns).max(1);
                    }
                    ui.label("×");
                    if ui.add(egui::DragValue::new(&mut rows).range(1..=h)).changed() {
                        s.h = (h / rows).max(1);
                    }
                });
                ui.end_row();
                most = ((w / s.w) * (h / s.h)).max(1) as usize;
                let mut count = s.count.min(most);
                ui.label("Frames");
                if ui
                    .add(egui::DragValue::new(&mut count).range(1..=most))
                    .on_hover_text("Fewer than there is room for leaves out the last")
                    .changed()
                {
                    s.count = if count == most { usize::MAX } else { count };
                }
                ui.end_row();
            });
            result = dialogs::confirm_row(ui, "Cut");
        });
        match result {
            Some(true) => {
                if self.docs[di].doc.sheet_to_frames(s.w, s.h, s.count.min(most)) {
                    self.refit_active_doc();
                    self.ui.timeline = true;
                    self.notify(format!("{} frames of {} × {} px", s.count.min(most), s.w, s.h));
                } else {
                    self.notify("That would make a single frame: nothing was changed");
                }
            }
            Some(false) => {}
            None => self.dialogs.sheet = Some(s),
        }
    }

    fn export_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut e) = self.dialogs.export.take() else { return };
        let Some(di) = self.doc_index(e.doc) else { return };
        let d = &self.docs[di].doc;
        let mut result = None;
        egui::Modal::new(egui::Id::unique("specks-export")).show(ctx, |ui| {
            ui.set_width(330.0);
            ui.heading("Export Animation");
            ui.add_space(6.0);
            let what = &mut e.what;
            for file in FrameFile::ALL {
                ui.radio_value(&mut what.file, file, file.name()).on_hover_text(file.hint());
            }
            ui.add_space(6.0);
            egui::Grid::new("specks-export-fields").num_columns(2).show(ui, |ui| {
                if !d.state.tags.is_empty() {
                    ui.label("Frames");
                    let name = what.tag.and_then(|t| d.state.tags.get(t)).map_or("All", |t| t.name.as_str());
                    egui::ComboBox::from_id_salt("specks-export-tag").selected_text(name).show_ui(ui, |ui| {
                        ui.selectable_value(&mut what.tag, None, "All");
                        for (i, tag) in d.state.tags.iter().enumerate() {
                            ui.selectable_value(&mut what.tag, Some(i), &tag.name);
                        }
                    });
                    ui.end_row();
                }
                ui.label("Scale");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut what.scale).range(1..=32).suffix("×"));
                    ui.weak(format!("{} × {} px", d.width() * what.scale, d.height() * what.scale));
                });
                ui.end_row();
                if what.file == FrameFile::Sheet {
                    ui.label("Columns");
                    ui.add(
                        egui::DragValue::new(&mut what.columns)
                            .range(0..=256)
                            .custom_formatter(|v, _| if v < 1.0 { "as fits".to_owned() } else { format!("{v}") }),
                    );
                    ui.end_row();
                    ui.label("Space between");
                    ui.add(egui::DragValue::new(&mut what.space).range(0..=64).suffix(" px"));
                    ui.end_row();
                }
                if what.file == FrameFile::Gif {
                    ui.label("Plays");
                    ui.checkbox(&mut what.forever, "Over and over");
                    ui.end_row();
                }
            });
            if what.file == FrameFile::Sheet {
                ui.checkbox(&mut what.data, "Describe the frames in a .json file beside it").on_hover_text(
                    "Where each frame is, how long it is shown, and the tags, laid out as Aseprite does. Game engines read it.",
                );
            }
            result = dialogs::confirm_row(ui, "Export…");
        });
        match result {
            Some(true) => self.cmds.push(Cmd::Export(dialogs::ExportKind::Frames(e.what))),
            Some(false) => {}
            None => self.dialogs.export = Some(e),
        }
    }
}

/// The colours of tags in the timeline.
fn tag_colour(index: usize) -> Color32 {
    let [r, g, b] = Rgba::from_hsv([(index as f32 * 0.38 + 0.55).fract(), 0.6, 0.6]).to_rgb8();
    Color32::from_rgb(r, g, b)
}

/// What can be done with the picked frames, and with the active layer's
/// pictures in them.
fn frame_menu(ui: &mut egui::Ui, d: &mut Document, picked: &RangeInclusive<usize>, cmds: &mut Vec<Cmd>) {
    use super::panels::item;
    let several = picked.start() != picked.end();
    let count = d.state.frames.len();
    for (enabled, text, cmd) in [
        (true, "New Frame", FrameCmd::New),
        (true, "New Empty Frame", FrameCmd::NewEmpty),
        (count > picked.end() - picked.start() + 1, if several { "Delete Frames" } else { "Delete Frame" }, FrameCmd::Delete),
    ] {
        if item(ui, enabled, text, "") {
            cmds.push(Cmd::Frames(cmd));
        }
    }
    cel_items(ui, d, picked, cmds);
}

fn cel_items(ui: &mut egui::Ui, d: &mut Document, picked: &RangeInclusive<usize>, cmds: &mut Vec<Cmd>) {
    use super::panels::item;
    let several = picked.start() != picked.end();
    let many = d.state.animated();
    let layer = d.active_layer();
    let (still, group) = (layer.still, !layer.has_paint());
    ui.separator();
    for (enabled, text, cmd) in [
        (many, if several { "Turn Frames Back to Front" } else { "Turn All Back to Front" }, FrameCmd::Reverse),
        (true, if several { "Tag Frames…" } else { "Tag Frame…" }, FrameCmd::AddTag),
    ] {
        if item(ui, enabled, text, "") {
            cmds.push(Cmd::Frames(cmd));
        }
    }
    ui.separator();
    let own = many && !still && !group;
    for (enabled, text, cmd) in [
        (own, "Copy Layer to Next Frame", FrameCmd::CopyOn),
        (own, if several { "One Picture for Picked Frames" } else { "One Picture for This and Next Frame" }, FrameCmd::Link),
        (own, "Separate Pictures Again", FrameCmd::Unlink),
    ] {
        if item(ui, enabled, text, "") {
            cmds.push(Cmd::Frames(cmd));
        }
    }
    let mut on = still;
    if ui
        .add_enabled(!group, egui::Checkbox::new(&mut on, "Layer Stays the Same in Every Frame"))
        .on_hover_text("For backgrounds: one picture, whatever the frame")
        .clicked()
    {
        cmds.push(Cmd::Frames(FrameCmd::Still(on)));
        ui.close();
    }
}
