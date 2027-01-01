//! Sounds in the timeline: adding, hearing and changing them.

use super::{App, dialogs};
use crate::anim::MAX_FRAMES;
use crate::document::{DocId, Document};
use crate::sound::{Clip, EXTENSIONS, LOUDEST, Player, Reel, Sound};
use eframe::egui::{self, Color32, Rect, RichText, Stroke, pos2};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Changing a sound.
pub struct SoundDialog {
    doc: DocId,
    index: usize,
    /// As it was, for calling it off.
    was: Sound,
}

/// How long the sound card is kept after it was last used, in seconds.
const KEEP: f64 = 5.0;

/// How tall a sound's row in the timeline is.
pub(super) const ROW: f32 = 28.0;

pub(super) fn is_one(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTENSIONS.contains(&e.to_lowercase().as_str()))
}

impl App {
    /// Put sounds in the timeline, starting with the current frame.
    pub(super) fn import_sounds(&mut self, doc: DocId, paths: &[PathBuf]) {
        let Some(di) = self.doc_index(doc) else { return };
        let mut failed = Vec::new();
        for path in paths {
            let ending = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
            match std::fs::read(path).map_err(|e| e.to_string()).and_then(|bytes| Clip::read(bytes, &ending)) {
                Ok(clip) => {
                    let name = path.file_stem().and_then(|n| n.to_str()).unwrap_or("Sound").to_owned();
                    let d = &mut self.docs[di].doc;
                    let from = d.state.frame;
                    d.add_sound(name, Arc::new(clip), from);
                    self.ui.timeline = true;
                }
                Err(e) => failed.push(format!("{}: {e}", path.display())),
            }
        }
        if !failed.is_empty() {
            self.dialogs.error = Some(format!("Could not add:\n{}", failed.join("\n")));
        }
    }

    /// Have the sound card play something. False if there is none to do it.
    pub(super) fn sound_out(&mut self, ctx: &egui::Context, reel: Reel) -> bool {
        if self.player.as_ref().is_some_and(|(p, _)| p.is_broken()) {
            self.player = None;
        }
        if self.player.is_none() {
            match Player::open() {
                Ok(player) => (self.player, self.no_sound) = (Some((player, self.now)), false),
                Err(e) => {
                    log::warn!("no sound: {e}");
                    self.no_sound = true;
                    self.notify(format!("The sound cannot be heard: {e}"));
                    return false;
                }
            }
        }
        let Some((player, used)) = &mut self.player else { return false };
        *used = self.now;
        player.play(reel);
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(KEEP + 0.1));
        true
    }

    /// Let go of the sound card when it has not been needed for a while.
    pub(super) fn rest_player(&mut self) {
        let busy = self.playing.is_some();
        if self.player.as_mut().is_some_and(|(_, used)| {
            if busy {
                *used = self.now;
            }
            self.now - *used > KEEP
        }) {
            self.player = None;
        }
    }

    /// Let the current frame's moment be heard, when it was turned to by
    /// hand.
    pub(super) fn sound_frame(&mut self, ctx: &egui::Context) {
        let Some(d) = self.active_doc().filter(|d| !d.state.sounds.is_empty()) else { return };
        if self.ui.play_sound && self.playing.is_none() && !self.no_sound {
            let reel = d.state.snippet(d.state.frame);
            self.sound_out(ctx, reel);
        }
    }

    pub(super) fn open_sound_dialog(&mut self, doc: DocId, index: usize) {
        let Some(was) = self.doc_index(doc).and_then(|di| self.docs[di].doc.state.sounds.get(index)).cloned() else { return };
        self.dialogs.sound = Some(SoundDialog { doc, index, was });
    }

    pub(super) fn sound_dialog(&mut self, ctx: &egui::Context) {
        let Some(s) = self.dialogs.sound.take() else { return };
        let Some(di) = self.doc_index(s.doc) else { return };
        let Some(mut sound) = self.docs[di].doc.state.sounds.get(s.index).cloned() else { return };
        let count = self.docs[di].doc.state.frames.len();
        let short = frames_short(&self.docs[di].doc, &sound);
        let (mut result, mut delete, mut extend, mut listen) = (None, false, false, false);
        egui::Modal::new(egui::Id::unique("specks-sound")).show(ctx, |ui| {
            ui.set_width(300.0);
            ui.heading("Sound");
            ui.label(RichText::new(format!("{:.1} seconds long", sound.clip.length())).weak());
            ui.add_space(6.0);
            egui::Grid::new("specks-sound-fields").num_columns(2).show(ui, |ui| {
                ui.label("Name");
                ui.add(egui::TextEdit::singleline(&mut sound.name).desired_width(170.0));
                ui.end_row();
                ui.label("Starts with frame");
                let mut from = sound.from + 1;
                ui.add(egui::DragValue::new(&mut from).range(1..=count));
                sound.from = from - 1;
                ui.end_row();
                ui.label("Leave out the first");
                let most = (sound.clip.length() * 1000.0) as u32;
                ui.add(egui::DragValue::new(&mut sound.skip).range(0..=most).speed(5.0).suffix(" ms"))
                    .on_hover_text("For a sound that has a pause at its start");
                ui.end_row();
                ui.label("Volume");
                ui.add(
                    egui::Slider::new(&mut sound.volume, 0.0..=LOUDEST)
                        .logarithmic(true)
                        .smallest_positive(0.02)
                        .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
                        .custom_parser(|t| t.trim().trim_end_matches('%').parse::<f64>().ok().map(|v| v / 100.0)),
                );
                ui.end_row();
            });
            ui.checkbox(&mut sound.muted, "Muted");
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                listen = ui.button("Listen").clicked();
                let tip = "The sound goes on for longer than the animation. This adds empty frames until it does not.";
                extend = short > 0 && ui.button(format!("Add {short} Frames")).on_hover_text(tip).clicked();
                delete = ui.button("Delete").clicked();
            });
            result = dialogs::confirm_row(ui, "OK");
        });
        let d = &mut self.docs[di].doc;
        if result == Some(true) && sound.name.trim().is_empty() {
            sound.name = s.was.name.clone();
        }
        if listen {
            let reel = Reel::alone(&sound);
            self.sound_out(ctx, reel);
            self.dialogs.sound = Some(s);
            return;
        }
        // Everything is heard at once, and taken back if it is called off.
        d.set_sound(s.index, sound);
        if delete {
            d.delete_sound(s.index);
        } else if extend {
            d.add_empty_frames(short);
        } else {
            match result {
                Some(true) => {}
                Some(false) => {
                    d.set_sound(s.index, s.was);
                }
                None => {
                    self.dialogs.sound = Some(s);
                    return;
                }
            }
        }
        if let Some((player, _)) = self.player.as_ref().filter(|_| self.playing.is_none()) {
            player.stop();
        }
    }
}

/// How many more frames like the last it takes for a sound to end before
/// the animation does.
fn frames_short(d: &Document, sound: &Sound) -> usize {
    let times = d.state.frame_times();
    let (Some(end), Some(last)) = (times.last(), d.state.frames.last()) else { return 0 };
    let over = times[sound.from.min(times.len() - 2)] + sound.length() - end;
    ((over * 1000.0 / last.duration as f64).ceil().max(0.0) as usize).min(MAX_FRAMES - d.state.frames.len())
}

/// Draw a sound's row: its waveform over the frames it is heard in. Frames
/// are as wide as each other, however long they are.
pub(super) fn paint_row(
    painter: &egui::Painter,
    sound: &Sound,
    times: &[f64],
    row: Rect,
    (left, width): (f32, f32),
    colours: (Color32, Color32),
) {
    let (ink, back) = if sound.muted { (colours.0.gamma_multiply(0.4), colours.1.gamma_multiply(0.4)) } else { colours };
    let begins = times[sound.from.min(times.len() - 2)];
    let skip = sound.skip as f64 / 1000.0;
    let end = begins + sound.length();
    // The time at a place along the row.
    let time = |x: f32| {
        let at = ((x - left) / width).max(0.0) as f64;
        let n = (at as usize).min(times.len() - 2);
        times[n] + (at - n as f64).min(1.0) * (times[n + 1] - times[n])
    };
    let place = |t: f64| {
        let n = times.partition_point(|b| *b <= t).clamp(1, times.len() - 1) - 1;
        left + (n as f32 + ((t - times[n]) / (times[n + 1] - times[n])).clamp(0.0, 1.0) as f32) * width
    };
    let (x0, x1) = (place(begins), place(end));
    let body = Rect::from_min_max(pos2(x0, row.top() + 2.0), pos2(x1, row.bottom() - 2.0));
    painter.rect_filled(body, 3.0, back);
    let clip = painter.clip_rect();
    let (mut x, last) = (x0.max(clip.left()).floor(), x1.min(clip.right()));
    let half = body.height() / 2.0 - 1.0;
    let size = sound.volume.min(1.0);
    while x < last {
        let (a, b) = (time(x) - begins, time(x + 1.0) - begins);
        if let Some([low, high]) = sound.clip.reach(a + skip, b + skip) {
            let y = |v: f32| body.center().y - v * size * half;
            painter.line_segment([pos2(x + 0.5, y(high) - 0.5), pos2(x + 0.5, y(low) + 0.5)], Stroke::new(1.0, ink));
        }
        x += 1.0;
    }
}
