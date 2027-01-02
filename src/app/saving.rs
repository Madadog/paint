//! Writing files on a thread of its own, and keeping copies of unsaved work.
//!
//! One thread does all the writing, one thing after another, so that two
//! saves to the same file cannot cross. It is handed a snapshot of the image,
//! which goes on being painted on meanwhile.

use super::{App, dialogs};
use crate::document::DocId;
use crate::io;
use crate::recovery::{self, About, Found, Keeper};
use eframe::egui::{self, RichText};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

/// What is being written, which says what to do once it is.
enum Purpose {
    /// The image's own file: the state it was in, and what to say if the
    /// file does not hold everything.
    Save {
        doc: DocId,
        path: PathBuf,
        version: u64,
        left_out: Option<String>,
    },
    Export {
        path: PathBuf,
    },
    /// A copy in case of a crash.
    Copy {
        doc: DocId,
    },
    /// Nothing to tell: a copy that is removed.
    Quiet,
}

type Work = Box<dyn FnOnce() -> Result<Option<String>, String> + Send>;

pub struct Writer {
    jobs: Option<Sender<(Purpose, Work)>>,
    done: Receiver<(Purpose, Result<Option<String>, String>)>,
    thread: Option<JoinHandle<()>>,
    /// Images with a save under way, and since when.
    saving: Vec<(DocId, f64)>,
}

impl Writer {
    pub fn new(ctx: egui::Context) -> Writer {
        let (jobs, queue) = channel::<(Purpose, Work)>();
        let (tx, done) = channel();
        let thread = std::thread::Builder::new().name("writer".to_owned()).spawn(move || {
            for (purpose, work) in queue {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
                let result = result.unwrap_or_else(|_| Err("something went wrong inside Specks while writing it".to_owned()));
                if tx.send((purpose, result)).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        Writer { jobs: Some(jobs), done, thread: thread.ok(), saving: Vec::new() }
    }

    fn give(&self, purpose: Purpose, work: Work) {
        if let Some(jobs) = &self.jobs {
            jobs.send((purpose, work)).ok();
        }
    }

    /// Since when an image is being saved, if it is.
    pub fn saving(&self, doc: DocId) -> Option<f64> {
        self.saving.iter().find(|(d, _)| *d == doc).map(|(_, since)| *since)
    }

    /// Finish everything that was asked for.
    fn finish(&mut self) {
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            thread.join().ok();
        }
    }
}

/// Copies of unsaved work in case of a crash.
#[derive(Default)]
pub struct Copies {
    keeper: Option<Keeper>,
    /// How often, in minutes; 0 for never.
    pub every: u32,
    /// Making one failed: no more are tried until the program starts again.
    failed: bool,
    /// For each image with unsaved changes, when they were first seen or
    /// last copied, and the state the copy holds.
    images: HashMap<DocId, (f64, Option<u64>)>,
    /// What other runs of the program left behind.
    pub found: Vec<Found>,
}

/// The box that offers what was found.
pub struct RecoverDialog;

impl App {
    /// Write a document to `path`, which will be its file once that is done.
    pub(super) fn save_doc_to(&mut self, doc: DocId, mut path: PathBuf) {
        // A line that is only being previewed is not part of the image.
        self.clear_hover();
        let Some(di) = self.doc_index(doc) else { return };
        let d = &self.docs[di].doc;
        if !io::is_supported(&path) || io::only_read(&path) {
            // No (or an unknown) extension: choose by whether layers matter.
            let mut name = path.file_name().unwrap_or_default().to_owned();
            name.push(if d.state.needs_layers() || d.recording.is_some() { ".ora" } else { ".png" });
            path.set_file_name(name);
        }
        let (layers, frames) = (d.state.layers.len(), d.state.frames.len());
        let left_out = if io::keeps_layers(&path) {
            None
        } else if frames > 1 && !io::keeps_frames(&path) {
            Some(format!("only the frame showing. Use .ora to keep all {frames}."))
        } else if io::holds_layers(&path) {
            None
        } else if layers > 1 {
            Some(format!("a flattened image. Use .ora to keep the {layers} layers."))
        } else if d.state.layers.iter().any(|l| l.map.is_some()) {
            Some("the picture. Use .ora to keep the tiles too.".to_owned())
        } else {
            let filmed = d.recording.as_ref().is_some_and(|r| !r.film.frames.is_empty());
            filmed.then(|| "the picture. Use .ora to keep the time-lapse too.".to_owned())
        };
        let (copy, to) = (d.snapshot(), path.clone());
        let purpose = Purpose::Save { doc, path, version: d.version(), left_out };
        self.writer.saving.push((doc, self.now));
        self.writer.give(purpose, Box::new(move || io::save(&copy, &to)));
    }

    /// Write something of an image for other programs.
    pub(super) fn export(&mut self, doc: DocId, what: dialogs::ExportKind, path: &Path) {
        let Some(di) = self.doc_index(doc) else { return };
        let (copy, path) = (self.docs[di].doc.snapshot(), path.to_owned());
        let print = self.print_choice.clone();
        let bytes = std::mem::take(&mut self.copy_bytes);
        self.notify("Exporting…");
        let to = path.clone();
        self.writer.give(
            Purpose::Export { path },
            Box::new(move || {
                let done = match what {
                    dialogs::ExportKind::Frames(what) => crate::export::animation(&copy, &what, &to),
                    dialogs::ExportKind::Tileset(id) => crate::export::tileset(&copy, id, &to),
                    dialogs::ExportKind::Layers(what) => crate::export::layers(&copy, &what, &to),
                    dialogs::ExportKind::Tiled => crate::tiled::write(&copy, &to),
                    dialogs::ExportKind::Copy(_) => {
                        crate::files::replace_with(&to, &bytes).map(|()| format!("Exported a copy to {}", to.display()))
                    }
                    dialogs::ExportKind::Print(_) => crate::print::write(&copy, &print, &to),
                    dialogs::ExportKind::Timelapse(cut) => match &copy.recording {
                        Some(recording) => crate::timelapse::save(recording, cut, &to),
                        None => Err("nothing has been recorded".to_owned()),
                    },
                };
                done.map(Some)
            }),
        );
    }

    /// Take note of what has been written.
    pub(super) fn poll_writer(&mut self) {
        while let Ok((purpose, result)) = self.writer.done.try_recv() {
            match (purpose, result) {
                (Purpose::Save { doc, path, version, left_out }, result) => {
                    if let Some(i) = self.writer.saving.iter().position(|(d, _)| *d == doc) {
                        self.writer.saving.remove(i);
                    }
                    self.saved(doc, &path, version, left_out, result);
                }
                (Purpose::Export { .. }, Ok(text)) => self.notify(text.unwrap_or_default()),
                (Purpose::Export { path }, Err(e)) => self.dialogs.error = Some(format!("Could not export to {}:\n{e}.", path.display())),
                (Purpose::Copy { doc }, Err(e)) => {
                    log::warn!("cannot put aside a copy of image {doc}: {e}");
                    // Nor is it there after a crash. Once is enough to say so.
                    if !self.copies.failed {
                        self.copies.failed = true;
                        self.notify(format!("Copies for after a crash cannot be made ({e}); there will be none until Specks starts again"));
                    }
                }
                (Purpose::Copy { .. } | Purpose::Quiet, _) => {}
            }
        }
    }

    fn saved(&mut self, doc: DocId, path: &Path, version: u64, left_out: Option<String>, result: Result<Option<String>, String>) {
        let note = match result {
            Ok(note) => note,
            Err(e) => {
                log::warn!("cannot save {}: {e}", path.display());
                self.dialogs.error = Some(format!("Could not save {}:\n{e}", path.display()));
                return;
            }
        };
        self.note_recent(path);
        let colours = note.map(|c| format!(" ({c})")).unwrap_or_default();
        let to = path.display();
        self.notify(match left_out {
            None => format!("Saved {to}{colours}"),
            Some(what) => {
                let (what, advice) = what.split_once(". ").unwrap_or((&what, ""));
                format!("Saved {what} to {to}{colours}. {advice}")
            }
        });
        let Some(di) = self.doc_index(doc) else { return };
        let d = &mut self.docs[di].doc;
        d.name = path.file_name().and_then(|n| n.to_str()).unwrap_or("image").to_owned();
        d.path = Some(path.to_owned());
        d.mark_saved_at(version);
        // If this save was part of closing the document, carry on.
        if !d.is_modified() && self.pending_close.as_ref().is_some_and(|p| p.queue.first() == Some(&doc)) {
            self.finish_pending_close(doc);
        }
    }

    // ------------------------------------------------- in case of a crash

    /// Get ready to keep copies, and look for what a crash left behind.
    pub(super) fn start_recovery(&mut self) {
        let Some(folder) = self.settings_path.as_deref().and_then(crate::settings::recovery_folder) else { return };
        match Keeper::new(folder) {
            Ok(keeper) => {
                self.copies.found = keeper.left_behind();
                self.copies.keeper = Some(keeper);
                if !self.copies.found.is_empty() {
                    self.dialogs.recover = Some(RecoverDialog);
                }
            }
            Err(e) => log::warn!("no copies will be kept for after a crash: {e}"),
        }
    }

    /// Put a copy of every image with unsaved changes aside when it is time,
    /// and clear away those no longer needed.
    pub(super) fn keep_copies(&mut self, ctx: &egui::Context) {
        let Some(keeper) = &self.copies.keeper else { return };
        let wait = self.copies.every as f64 * 60.0;
        let mut next = f64::INFINITY;
        for entry in &self.docs {
            let d = &entry.doc;
            if !d.is_modified() {
                continue;
            }
            let (since, held) = *self.copies.images.entry(d.id).or_insert((self.now, None));
            if self.copies.every == 0 || self.copies.failed || held == Some(d.version()) {
                continue;
            }
            let due = since + wait - self.now;
            // Not in the middle of a stroke, while its paint is wet or while it
            // shows what a filter would do or has pixels taken up, but soon after it.
            let tries = self.dialogs.tries_out(d.id) || self.transforming(d.id);
            if due > 0.0 || !self.drag.is_none() || d.is_wet() || tries {
                next = next.min(due.max(0.5));
                continue;
            }
            let (copy, file) = (d.snapshot(), keeper.file(d.id));
            let about = About::now(&d.name, d.path.as_deref());
            self.copies.images.insert(d.id, (self.now, Some(d.version())));
            self.writer.give(
                Purpose::Copy { doc: d.id },
                Box::new(move || {
                    recovery::describe(&file, &about)?;
                    io::save(&copy, &file)
                }),
            );
        }
        let docs = &self.docs;
        let needless = |id: &DocId| !docs.iter().any(|e| e.doc.id == *id && e.doc.is_modified());
        for id in self.copies.images.keys().copied().filter(needless).collect::<Vec<_>>() {
            if let Some((_, Some(_))) = self.copies.images.remove(&id) {
                let file = keeper.file(id);
                // In its turn: the copy itself may still be being written.
                let forget = move || {
                    recovery::forget(&file);
                    Ok(None)
                };
                self.writer.give(Purpose::Quiet, Box::new(forget));
            }
        }
        if next.is_finite() {
            ctx.request_repaint_after(Duration::from_secs_f64(next));
        }
    }

    /// Open what a crash left behind.
    fn recover(&mut self) {
        let mut failed = Vec::new();
        // The blank image the program starts with, if it is still that.
        let blank = self.docs.iter().map(|e| &e.doc).find(|d| d.path.is_none() && !d.is_modified() && d.undo_depth() == 0).map(|d| d.id);
        for found in std::mem::take(&mut self.copies.found) {
            let mut doc = match io::load(&found.file, 0) {
                Ok(doc) => doc,
                Err(e) => {
                    failed.push(format!("{} ({e}), at {}", found.about.name, found.file.display()));
                    continue;
                }
            };
            doc.name = found.about.name.clone();
            doc.path = found.about.path.clone();
            doc.mark_unsaved();
            let version = doc.version();
            let id = self.add_document(doc);
            if let Some(keeper) = &self.copies.keeper
                && let Err(e) = keeper.adopt(&found, id)
            {
                log::warn!("cannot take over the copy of {}: {e}", found.about.name);
            }
            self.copies.images.insert(id, (self.now, Some(version)));
        }
        if let Some(blank) = blank
            && self.docs.last().is_some_and(|e| e.doc.id != blank)
        {
            self.remove_doc(blank);
        }
        if !failed.is_empty() {
            self.dialogs.error = Some(format!("These copies could not be read, and are still there:\n{}", failed.join("\n")));
        }
    }

    pub(super) fn recover_dialog(&mut self, ctx: &egui::Context) {
        if self.dialogs.recover.is_none() {
            return;
        }
        enum Choice {
            Open,
            Later,
            Delete,
        }
        let mut choice = None;
        egui::Modal::new(egui::Id::unique("specks-recover")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading("Recover Unsaved Work");
            ui.label("Specks ended without closing these images. It had put copies of them aside:");
            ui.add_space(4.0);
            egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                for found in &self.copies.found {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&found.about.name).strong());
                        if found.about.when > 0 {
                            ui.weak(format!("as it was {}", found.about.age()));
                        }
                    });
                }
            });
            ui.add_space(4.0);
            ui.weak("They open as images with unsaved changes. Nothing is written over until you save.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Open Them").clicked() {
                    choice = Some(Choice::Open);
                }
                if ui.button("Later").on_hover_text("Ask again the next time Specks starts, or with File ▸ Recovery Copies").clicked() {
                    choice = Some(Choice::Later);
                }
                if ui.button("Delete the Copies").clicked() {
                    choice = Some(Choice::Delete);
                }
            });
            let none = egui::Modifiers::NONE;
            let (enter, escape) = ui.input_mut(|i| (i.consume_key(none, egui::Key::Enter), i.consume_key(none, egui::Key::Escape)));
            if enter {
                choice = Some(Choice::Open);
            } else if escape {
                choice = Some(Choice::Later);
            }
        });
        match choice {
            Some(Choice::Open) => self.recover(),
            Some(Choice::Delete) => {
                for found in std::mem::take(&mut self.copies.found) {
                    recovery::forget(&found.file);
                }
            }
            Some(Choice::Later) => {}
            None => return,
        }
        self.dialogs.recover = None;
    }

    /// The program is ending in good order: whatever was asked for gets
    /// written, and no copies are needed.
    pub(super) fn finish_writing(&mut self) {
        self.writer.finish();
        if let Some(keeper) = self.copies.keeper.take() {
            keeper.finish();
        }
    }
}
