//! Recording what is done to an image, and doing it again: on the image in
//! hand, or on any number of files.

use super::dialogs::{ABOVE_IMAGES, Aids, Notes, PathPurpose, effect_controls};
use super::{App, Cmd, DocId};
use crate::blend::BlendMode;
use crate::color::Rgba;
use crate::crop::{LIMIT, Piece};
use crate::document::Document;
use crate::filters::Effect;
use crate::io;
use crate::keymap::Shortcut;
use crate::looks::Style;
use crate::mend::Near;
use crate::resample::Filter;
use crate::routine::{EXTENSION, Entry, FORMATS, Output, Plain, Routine, Size, Step};
use crate::selection::{Reshape, SelectOp};
use eframe::egui::{self, Color32, DragValue, RichText, vec2};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};

/// What of an image is looked at while recording, as it is changed in
/// panels that show it at once.
#[derive(Clone, PartialEq)]
struct Seen {
    layer: u64,
    row: usize,
    rows: usize,
    opacity: f32,
    blend: BlendMode,
    style: Option<Arc<Style>>,
    live: Option<Arc<crate::live::Live>>,
    adjust: Option<Effect>,
    visible: bool,
    locked: bool,
    name: String,
}

impl Seen {
    fn of(doc: &Document) -> Self {
        let l = doc.active_layer();
        Self {
            layer: l.id,
            row: doc.state.active,
            rows: doc.state.layers.len(),
            opacity: l.opacity,
            blend: l.blend,
            style: l.style.clone(),
            live: l.live.clone(),
            adjust: l.adjust.clone(),
            visible: l.visible,
            locked: l.locked,
            name: l.name.clone(),
        }
    }
}

/// A recording under way.
pub struct Recorder {
    doc: DocId,
    /// Each step, and how many steps the image had been through by then.
    steps: Vec<(usize, Step)>,
    /// Those taken back, the last first.
    undone: Vec<(usize, Step)>,
    taken: usize,
    seen: Seen,
}

impl Recorder {
    fn new(doc: &Document) -> Self {
        Self { doc: doc.id, steps: Vec::new(), undone: Vec::new(), taken: doc.steps_taken(), seen: Seen::of(doc) }
    }

    fn add(&mut self, doc: &Document, step: Step) {
        let taken = doc.steps_taken();
        match self.steps.last_mut() {
            Some((at, before)) if step.replaces(before) => {
                step.onto(before);
                *at = taken;
            }
            _ => self.steps.push((taken, step)),
        }
        self.undone.clear();
        (self.taken, self.seen) = (taken, Seen::of(doc));
    }

    /// Notice what came about without a command: changes made in panels,
    /// and steps taken back.
    fn watch(&mut self, doc: &Document) {
        let taken = doc.steps_taken();
        if taken < self.taken {
            while self.steps.last().is_some_and(|(at, _)| *at > taken) {
                self.undone.extend(self.steps.pop());
            }
            (self.taken, self.seen) = (taken, Seen::of(doc));
            return;
        }
        let now = Seen::of(doc);
        if now == self.seen {
            self.taken = taken;
            return;
        }
        let was = std::mem::replace(&mut self.seen, now.clone());
        if now.layer != was.layer {
            if now.rows == was.rows {
                self.add(doc, Step::Pick(now.row as i32 - was.row as i32));
            }
            return;
        }
        if now.opacity != was.opacity {
            self.add(doc, Step::Opacity(now.opacity));
        }
        if now.blend != was.blend {
            self.add(doc, Step::Blend(now.blend));
        }
        if now.visible != was.visible {
            self.add(doc, Step::Show(now.visible));
        }
        if now.locked != was.locked {
            self.add(doc, Step::Lock(now.locked));
        }
        if now.name != was.name {
            self.add(doc, Step::Rename(now.name.clone()));
        }
        if now.style != was.style {
            self.add(doc, Step::Style(now.style.unwrap_or_default()));
        }
        if now.live != was.live {
            self.add(doc, Step::Filters(now.live.map_or_else(Vec::new, |l| l.list.clone())));
        }
        if let Some(effect) = now.adjust.filter(|_| doc.active_layer().adjust != was.adjust) {
            self.add(doc, Step::SetAdjust(effect));
        }
    }

    /// Steps were done again after being taken back.
    fn redone(&mut self, doc: &Document) {
        let taken = doc.steps_taken();
        while self.undone.last().is_some_and(|(at, _)| *at <= taken) {
            self.steps.extend(self.undone.pop());
        }
        (self.taken, self.seen) = (taken, Seen::of(doc));
    }
}

/// Steps being done to files, beside everything else.
struct Job {
    results: Receiver<Result<(PathBuf, Vec<String>), String>>,
    files: Vec<PathBuf>,
    done: usize,
    trouble: Vec<String>,
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct StepsWindow {
    pub open: bool,
    at: usize,
    /// Which step's settings are shown.
    step: Option<usize>,
    /// The name has just been given by the program.
    fresh: bool,
    /// The next key pressed is for these.
    pub capture: bool,
    files: FilesWindow,
}

#[derive(Default)]
struct FilesWindow {
    open: bool,
    files: Vec<PathBuf>,
    beside: bool,
    folder: Option<PathBuf>,
    ending: String,
    format: Option<&'static str>,
    job: Option<Job>,
}

/// What a command does, if it is one that can be done again.
pub(super) fn step_of(cmd: &Cmd, fg: Rgba) -> Option<Step> {
    let plain = match cmd {
        Cmd::LayerAdd => Plain::AddLayer,
        Cmd::LayerDuplicate => Plain::DuplicateLayer,
        Cmd::LayerDelete => Plain::DeleteLayer,
        Cmd::LayerMergeDown => Plain::MergeDown,
        Cmd::LayerGroup => Plain::Group,
        Cmd::LayerUngroup => Plain::Ungroup,
        Cmd::LayerClip => Plain::Clip,
        Cmd::LayerTurn(how) => Plain::Turn(*how),
        Cmd::LayerRasterise => Plain::Rasterise,
        Cmd::MaskAdd => Plain::AddMask,
        Cmd::MaskDelete => Plain::DeleteMask,
        Cmd::MaskApply => Plain::ApplyMask,
        Cmd::MaskToggle => Plain::ToggleMask,
        Cmd::MaskSelect => Plain::SelectMask,
        Cmd::Flatten => Plain::Flatten,
        Cmd::LayerClear => Plain::Clear,
        Cmd::FlipH => Plain::FlipAcross,
        Cmd::FlipV => Plain::FlipOver,
        Cmd::Rotate90(true) => Plain::TurnRight,
        Cmd::Rotate90(false) => Plain::TurnLeft,
        Cmd::Trim => Plain::Trim,
        Cmd::Crop => Plain::Crop,
        Cmd::SelectAll => Plain::SelectAll,
        Cmd::Deselect => Plain::Deselect,
        Cmd::InvertSelection => Plain::InvertSelection,
        Cmd::SelectLayer => Plain::SelectLayer,
        Cmd::LayerMove(by) => return Some(Step::MoveLayer(*by)),
        Cmd::LayerFill => return Some(Step::Fill([fg.r, fg.g, fg.b, fg.a])),
        Cmd::SetDeep(deep) => return Some(Step::Deep(*deep)),
        _ => return None,
    };
    Some(Step::Plain(plain))
}

impl App {
    /// Keep a step that was just done to an image, if that is being recorded.
    pub(super) fn record(&mut self, doc: DocId, step: Step) {
        let Some(di) = self.doc_index(doc) else { return };
        if let Some(r) = self.recording.as_mut().filter(|r| r.doc == doc) {
            r.add(&self.docs[di].doc, step);
        }
    }

    /// How many steps the image being recorded has been through.
    pub(super) fn recorded_depth(&self) -> Option<(DocId, usize)> {
        let doc = self.recording.as_ref()?.doc;
        let di = self.doc_index(doc).filter(|di| Some(*di) == self.active_doc_index())?;
        Some((doc, self.docs[di].doc.steps_taken()))
    }

    /// A command has run: keep it if it did something.
    pub(super) fn record_command(&mut self, cmd: &Cmd, before: Option<(DocId, usize)>) {
        let (Some((doc, before)), Some((now, after))) = (before, self.recorded_depth()) else { return };
        let Some(di) = self.doc_index(doc).filter(|_| doc == now) else { return };
        if matches!(cmd, Cmd::Redo | Cmd::HistoryGoto(_)) && after > before {
            if let Some(r) = &mut self.recording {
                r.redone(&self.docs[di].doc);
            }
        } else if after > before {
            let adjust = match cmd {
                Cmd::LayerAdjust(_) => self.docs[di].doc.active_layer().adjust.clone().map(Step::Adjust),
                _ => step_of(cmd, self.tools.fg),
            };
            if let Some(step) = adjust {
                self.record(doc, step);
            }
        }
    }

    pub(super) fn watch_recording(&mut self) {
        let Some(r) = &mut self.recording else { return };
        match self.docs.iter().find(|d| d.doc.id == r.doc) {
            Some(d) if self.drag.is_none() => r.watch(&d.doc),
            Some(_) => {}
            None => self.stop_recording(),
        }
    }

    pub(super) fn toggle_recording(&mut self) {
        if self.recording.is_some() {
            self.stop_recording();
        } else if let Some(d) = self.active_doc() {
            self.recording = Some(Recorder::new(d));
            self.notify("Recording: what you do to this image now can be done to others. Strokes and what is drawn are left out.");
        } else {
            self.notify("Open an image first: the steps are recorded as you do them");
        }
    }

    fn stop_recording(&mut self) {
        let Some(r) = self.recording.take() else { return };
        if r.steps.is_empty() {
            self.notify("Nothing was recorded");
            return;
        }
        let steps: Vec<Entry> = r.steps.into_iter().map(|(_, step)| Entry { on: true, step }).collect();
        let taken = |name: &str| self.routines.iter().any(|r| r.name == name);
        let name = (1..).map(|n| format!("Steps {n}")).find(|n| !taken(n)).unwrap_or_default();
        self.notify(format!("Recorded {} step{}", steps.len(), if steps.len() == 1 { "" } else { "s" }));
        self.routines.push(Routine { name, steps, key: None });
        let window = &mut self.dialogs.steps;
        (window.open, window.at, window.step, window.fresh) = (true, self.routines.len() - 1, None, true);
    }

    /// Do the steps last picked, or those given, to the image in hand.
    pub(super) fn play_steps(&mut self, which: Option<usize>) {
        let Some(routine) = self.routines.get(which.unwrap_or(self.dialogs.steps.at)).cloned() else {
            self.notify("No steps have been recorded yet. Edit ▸ Recorded Steps… is the place to.");
            return;
        };
        let Some(di) = self.active_doc_index() else {
            self.notify("Open an image to do them to first");
            return;
        };
        let doc = &mut self.docs[di].doc;
        let (id, size) = (doc.id, (doc.width(), doc.height()));
        let notes = routine.play(doc);
        if size != (doc.width(), doc.height()) {
            self.refit_active_doc();
        }
        if self.recording.as_ref().is_some_and(|r| r.doc == id) {
            routine.steps.iter().filter(|e| e.on).for_each(|e| self.record(id, e.step.clone()));
        }
        if notes.is_empty() {
            self.notify(format!("Did “{}”", routine.name));
        } else {
            self.dialogs.notes = Some(Notes { title: "Not all of it could be done".to_owned(), lines: notes });
        }
    }

    pub(super) fn steps_window(&mut self, ctx: &egui::Context) {
        let mut window = std::mem::take(&mut self.dialogs.steps);
        window.at = window.at.min(self.routines.len().saturating_sub(1));
        let mut open = window.open;
        if open {
            let at = self.mdi_rect.left_top() + vec2(30.0, 40.0);
            let frame = egui::Window::new("Recorded Steps").order(ABOVE_IMAGES).open(&mut open).resizable(false).collapsible(false);
            frame.default_pos(at).default_width(360.0).show(ctx, |ui| {
                ui.set_width(360.0);
                self.steps(ui, &mut window);
            });
        }
        window.open = open;
        self.files_window(ctx, &mut window);
        // Recording may have been stopped in it, which opens it at the new one.
        if !self.dialogs.steps.open {
            self.dialogs.steps = window;
        } else {
            self.dialogs.steps.files = window.files;
        }
    }

    fn steps(&mut self, ui: &mut egui::Ui, window: &mut StepsWindow) {
        let recording = self.recording.as_ref().map(|r| r.steps.iter().map(|(_, s)| s.name()).collect::<Vec<_>>());
        ui.horizontal(|ui| {
            let text = if recording.is_some() { "■ Stop" } else { "● Record" };
            let text =
                RichText::new(text).color(if recording.is_some() { Color32::from_rgb(255, 110, 100) } else { ui.visuals().text_color() });
            let tip = "Keep what is done to the image from now on: filters, adjustments, layers, sizes and the like. Strokes are left out.";
            if ui.button(text).on_hover_text(tip).clicked() {
                self.toggle_recording();
            }
            let some = recording.is_none() && !self.routines.is_empty();
            if ui.add_enabled(some, egui::Button::new("Play")).on_hover_text("Do the steps to the image in hand, as one to undo").clicked()
            {
                self.cmds.push(Cmd::PlaySteps(window.at));
            }
            if ui.add_enabled(some, egui::Button::new("Do to Files…")).clicked() {
                window.files.open = true;
            }
        });
        ui.separator();
        if let Some(names) = recording {
            if names.is_empty() {
                ui.weak("Recording. Nothing yet.");
            }
            egui::ScrollArea::vertical().max_height(320.0).stick_to_bottom(true).show(ui, |ui| {
                for (i, name) in names.iter().enumerate() {
                    ui.label(format!("{}. {name}", i + 1));
                }
            });
            return;
        }
        if self.routines.is_empty() {
            ui.weak("What is done to one image can be kept and done to others. Press Record, go through it once, and press Stop.");
            if ui.button("Import…").on_hover_text("Steps that were saved to a file").clicked() {
                self.ask_file(&ui.ctx().clone(), PathPurpose::ImportSteps);
            }
            return;
        }
        let was = window.at;
        egui::ComboBox::from_id_salt("steps-which").width(340.0).selected_text(&self.routines[window.at].name).show_ui(ui, |ui| {
            for (i, r) in self.routines.iter().enumerate() {
                ui.selectable_value(&mut window.at, i, &r.name);
            }
        });
        if window.at != was {
            window.step = None;
        }
        let mut drop_it = false;
        let (mut copy, mut ask) = (false, None);
        ui.horizontal(|ui| {
            ui.label("Name");
            let name = &mut self.routines[window.at].name;
            let end = egui::text::CCursor::new(name.chars().count());
            let mut field = egui::TextEdit::singleline(name).desired_width(170.0).show(ui);
            if std::mem::take(&mut window.fresh) {
                // All of it, for another to be typed in its place.
                field.state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), end)));
                field.state.store(ui.ctx(), field.response.id);
                field.response.request_focus();
            }
            copy = ui.button("Copy").on_hover_text("Another like it, to change").clicked();
            ui.menu_button("Delete", |ui| {
                drop_it = ui.button("Delete these steps").clicked();
            });
        });
        ui.horizontal(|ui| {
            ui.label("Key");
            let routine = &mut self.routines[window.at];
            let key = routine.key.as_ref().and_then(|k| k.parse::<Shortcut>().ok()).map(|k| k.label());
            let text = if window.capture { "press a key…" } else { key.as_deref().unwrap_or("none") };
            let button = ui.add(egui::Button::new(RichText::new(text).monospace()).selected(window.capture));
            if button.on_hover_text("Click, then press the key that is to do these steps").clicked() {
                window.capture = !window.capture;
            }
            if key.is_some() && ui.small_button("✕").on_hover_text("No key").clicked() {
                (routine.key, window.capture) = (None, false);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Export…").on_hover_text("Save these steps to a file, for others to use").clicked() {
                    ask = Some(PathPurpose::ExportSteps(window.at));
                }
                if ui.button("Import…").clicked() {
                    ask = Some(PathPurpose::ImportSteps);
                }
            });
        });
        ui.add_space(4.0);
        let routine = &mut self.routines[window.at];
        let (mut gone, mut swap) = (None, None);
        let n = routine.steps.len();
        egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
            for (i, entry) in routine.steps.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut entry.on, "").on_hover_text("Whether it is done");
                    let open = window.step == Some(i);
                    let can = settable(&entry.step);
                    let text = RichText::new(entry.step.name());
                    let text = if entry.on { text } else { text.weak() };
                    if can {
                        if ui.selectable_label(open, text).on_hover_text("Show its settings").clicked() {
                            window.step = (!open).then_some(i);
                        }
                    } else {
                        ui.label(text);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("✕").on_hover_text("Take it out").clicked() {
                            gone = Some(i);
                        }
                        if ui.add_enabled(i + 1 < n, egui::Button::new("⏷").small()).on_hover_text("Later").clicked() {
                            swap = Some((i, i + 1));
                        }
                        if ui.add_enabled(i > 0, egui::Button::new("⏶").small()).on_hover_text("Sooner").clicked() {
                            swap = Some((i, i - 1));
                        }
                    });
                });
                if window.step == Some(i) {
                    ui.indent(("step", i), |ui| {
                        ui.spacing_mut().slider_width = 150.0;
                        settings(ui, &mut entry.step, Aids { gradients: &self.ui.gradients, ..Default::default() });
                    });
                }
            }
        });
        if let Some((a, b)) = swap {
            routine.steps.swap(a, b);
            window.step = None;
        }
        if let Some(i) = gone {
            routine.steps.remove(i);
            window.step = None;
        }
        if copy {
            let mut more = routine.clone();
            more.name += " copy";
            more.key = None;
            self.routines.insert(window.at + 1, more);
            window.at += 1;
        }
        if drop_it {
            self.routines.remove(window.at);
            (window.at, window.step) = (window.at.saturating_sub(1), None);
        }
        if let Some(ask) = ask {
            self.ask_file(&ui.ctx().clone(), ask);
        }
    }

    /// The key pressed for the steps being shown: it is taken from whatever
    /// had it.
    pub(super) fn steps_key(&mut self, key: Shortcut) {
        self.dialogs.steps.capture = false;
        if key == Shortcut::plain(egui::Key::Escape) {
            return;
        }
        if let Some(why) = key.reserved() {
            return self.notify(format!("{} {why}.", key.label()));
        }
        let at = self.dialogs.steps.at;
        let mut loser = None;
        for (i, r) in self.routines.iter_mut().enumerate() {
            if i != at && r.key.take_if(|k| k.parse() == Ok(key)).is_some() {
                loser = Some(r.name.clone());
            }
        }
        if let Some(action) = self.keymap.owner(key) {
            self.keymap.take(key);
            loser = Some(action.name().to_owned());
        }
        let Some(routine) = self.routines.get_mut(at) else { return };
        routine.key = Some(key.to_string());
        let (key, name) = (key.label(), routine.name.clone());
        self.notify(match loser {
            Some(loser) => format!("{key} does “{name}” now. It was taken from “{loser}”."),
            None => format!("{key} does “{name}” now"),
        });
    }

    /// Which steps a key does.
    pub(super) fn steps_on(&self, key: Shortcut) -> Option<usize> {
        self.routines.iter().position(|r| r.key.as_ref().is_some_and(|k| k.parse() == Ok(key)))
    }

    pub(super) fn export_steps(&mut self, which: usize, mut path: PathBuf) {
        let Some(routine) = self.routines.get(which) else { return };
        if path.extension().is_none() {
            path.set_extension(EXTENSION);
        }
        match routine.save(&path) {
            Ok(()) => self.notify(format!("Saved the steps to {}", path.display())),
            Err(e) => self.dialogs.error = Some(format!("Could not save {}:\n{e}.", path.display())),
        }
    }

    pub(super) fn import_steps(&mut self, paths: Vec<PathBuf>) {
        let mut lines = Vec::new();
        for path in paths {
            let file = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            match Routine::load(&path) {
                Ok((mut routine, missing)) => {
                    let taken = |name: &str| self.routines.iter().any(|r| r.name == name);
                    let names = (1..).map(|n| if n == 1 { routine.name.clone() } else { format!("{} {n}", routine.name) });
                    routine.name = names.into_iter().find(|n| !taken(n)).unwrap_or_default();
                    if missing > 0 {
                        lines.push(format!("{file}: {missing} of its steps are not known to this version and were left out"));
                    }
                    self.routines.push(routine);
                    let window = &mut self.dialogs.steps;
                    (window.at, window.step) = (self.routines.len() - 1, None);
                }
                Err(e) => lines.push(format!("{file} could not be read: {e}")),
            }
        }
        if !lines.is_empty() {
            self.dialogs.notes = Some(Notes { title: "Recorded steps".to_owned(), lines });
        }
    }

    /// Files, or the files of a folder, to do steps to.
    pub(super) fn add_step_files(&mut self, paths: Vec<PathBuf>) {
        let files = &mut self.dialogs.steps.files.files;
        for path in paths {
            let all = if path.is_dir() {
                let inside = std::fs::read_dir(&path).into_iter().flatten().filter_map(|e| Some(e.ok()?.path()));
                let mut all: Vec<PathBuf> = inside.filter(|p| p.is_file() && io::is_supported(p)).collect();
                all.sort();
                all
            } else {
                vec![path]
            };
            for path in all {
                if !files.contains(&path) {
                    files.push(path);
                }
            }
        }
    }

    pub(super) fn set_step_folder(&mut self, folder: PathBuf) {
        self.dialogs.steps.files.folder = Some(folder);
    }

    fn files_window(&mut self, ctx: &egui::Context, window: &mut StepsWindow) {
        let w = &mut window.files;
        if let Some(job) = &mut w.job {
            while let Ok(result) = job.results.try_recv() {
                let name = job.files[job.done].file_name().unwrap_or_default().to_string_lossy();
                match result {
                    Ok((_, notes)) => job.trouble.extend(notes.iter().map(|n| format!("{name}: {n}"))),
                    Err(e) => job.trouble.push(format!("{name} was not done: {e}")),
                }
                job.done += 1;
            }
            if job.done == job.files.len() || job.stop.load(Ordering::Relaxed) {
                let job = w.job.take();
                if let Some(job) = job {
                    let title = format!("{} of {} files done", job.done, job.files.len());
                    if job.trouble.is_empty() {
                        self.notice = Some((title, self.now + 5.0));
                    } else {
                        self.dialogs.notes = Some(Notes { title, lines: job.trouble });
                    }
                }
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
        }
        let Some(routine) = self.routines.get(window.at).filter(|_| w.open) else {
            w.open = false;
            return;
        };
        let mut open = true;
        let mut ask = None;
        let at = self.mdi_rect.left_top() + vec2(420.0, 40.0);
        let frame = egui::Window::new("Steps on Files").order(ABOVE_IMAGES).open(&mut open).resizable(false).collapsible(false);
        frame.default_pos(at).default_width(400.0).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.label(format!("Do “{}” to these files:", routine.name));
            ui.add_enabled_ui(w.job.is_none(), |ui| {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(384.0);
                    egui::ScrollArea::vertical().max_height(180.0).min_scrolled_height(60.0).auto_shrink([false, true]).show(ui, |ui| {
                        if w.files.is_empty() {
                            ui.weak("None yet.");
                        }
                        let mut gone = None;
                        for (i, file) in w.files.iter().enumerate() {
                            ui.horizontal(|ui| {
                                if ui.small_button("✕").clicked() {
                                    gone = Some(i);
                                }
                                let name = file.file_name().unwrap_or_default().to_string_lossy();
                                ui.add(egui::Label::new(name).truncate()).on_hover_text(file.display().to_string());
                            });
                        }
                        gone.map(|i| w.files.remove(i));
                    });
                });
                ui.horizontal(|ui| {
                    if ui.button("Add Files…").clicked() {
                        ask = Some(PathPurpose::StepFiles);
                    }
                    if ui.add_enabled(!w.files.is_empty(), egui::Button::new("Clear")).clicked() {
                        w.files.clear();
                    }
                });
                ui.add_space(6.0);
                egui::Grid::new("step-files").num_columns(2).show(ui, |ui| {
                    ui.label("Put them");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut w.beside, false, "in a folder");
                        ui.radio_value(&mut w.beside, true, "beside each file");
                    });
                    ui.end_row();
                    if !w.beside {
                        ui.label("");
                        ui.horizontal(|ui| {
                            if ui.button("Folder…").clicked() {
                                ask = Some(PathPurpose::StepFolder);
                            }
                            let name = w.folder.as_ref().map_or("None picked yet".to_owned(), |f| f.display().to_string());
                            ui.add(egui::Label::new(name).truncate());
                        });
                        ui.end_row();
                    }
                    ui.label("Add to names");
                    ui.add(egui::TextEdit::singleline(&mut w.ending).desired_width(120.0).hint_text("nothing"));
                    ui.end_row();
                    ui.label("As");
                    let name = |f: Option<&str>| f.map_or("what each is".to_owned(), |f| format!(".{f}"));
                    egui::ComboBox::from_id_salt("step-format").selected_text(name(w.format)).show_ui(ui, |ui| {
                        for f in std::iter::once(None).chain(FORMATS.map(Some)) {
                            ui.selectable_value(&mut w.format, f, name(f));
                        }
                    });
                    ui.end_row();
                });
                ui.label(RichText::new("No file is written over: where there is one by that name, a number is added.").weak().small());
            });
            ui.add_space(6.0);
            match &w.job {
                Some(job) => {
                    let n = job.files.len();
                    ui.add(egui::ProgressBar::new(job.done as f32 / n as f32).text(format!("{} of {n}", job.done)));
                    if ui.button("Stop").clicked() {
                        job.stop.store(true, Ordering::Relaxed);
                    }
                }
                None => {
                    let ready = !w.files.is_empty() && (w.beside || w.folder.is_some());
                    if ui.add_enabled(ready, egui::Button::new("Start")).clicked() {
                        let output = Output {
                            folder: w.folder.clone().filter(|_| !w.beside),
                            ending: w.ending.trim().to_owned(),
                            format: w.format,
                            ..Default::default()
                        };
                        w.job = Some(start(routine.clone(), w.files.clone(), output, ctx.clone()));
                    }
                }
            }
        });
        w.open = open || w.job.is_some();
        if let Some(ask) = ask {
            self.ask_file(ctx, ask);
        }
    }
}

fn start(routine: Routine, files: Vec<PathBuf>, output: Output, ctx: egui::Context) -> Job {
    let (tx, results) = channel();
    let stop = Arc::new(AtomicBool::new(false));
    let (halt, todo) = (stop.clone(), files.clone());
    std::thread::spawn(move || {
        for file in todo {
            if halt.load(Ordering::Relaxed) || tx.send(output.run(&routine, &file)).is_err() {
                break;
            }
            ctx.request_repaint();
        }
    });
    Job { results, files, done: 0, trouble: Vec::new(), stop }
}

fn settable(step: &Step) -> bool {
    match step {
        Step::Effect(e) | Step::Adjust(e) | Step::SetAdjust(e) => e.kind().has_options(),
        Step::Plain(_)
        | Step::Style(_)
        | Step::Filters(_)
        | Step::Convert(_)
        | Step::Deep(_)
        | Step::Panels(_)
        | Step::Trace { .. }
        | Step::Shape(_) => false,
        _ => true,
    }
}

/// A step's settings, to be changed.
fn settings(ui: &mut egui::Ui, step: &mut Step, aids: Aids) {
    match step {
        Step::Effect(e) | Step::Adjust(e) | Step::SetAdjust(e) => effect_controls(ui, e, aids),
        Step::Fill([r, g, b, _]) => {
            let mut rgb = Rgba::rgb(*r, *g, *b).to_rgb8();
            if ui.color_edit_button_srgb(&mut rgb).changed() {
                [*r, *g, *b] = rgb.map(|v| f32::from(v) / 255.0);
            }
        }
        Step::Opacity(v) => {
            super::panels::percent(ui, v, "Opacity");
        }
        Step::Blend(mode) => {
            egui::ComboBox::from_id_salt("step-blend").selected_text(mode.name()).show_ui(ui, |ui| {
                for m in BlendMode::ALL {
                    ui.selectable_value(mode, m, m.name());
                }
            });
        }
        Step::Pick(n) | Step::MoveLayer(n) => {
            ui.horizontal(|ui| {
                ui.add(DragValue::new(n).range(-100..=100));
                ui.label("rows up, or down if negative");
            });
        }
        Step::Scale { to, by } => size_settings(ui, to, by),
        Step::Crop(cut) => {
            ui.horizontal(|ui| {
                let tip = "As large a share of each image, and from the same place in it";
                ui.selectable_value(&mut cut.pixels, false, "The same part").on_hover_text(tip);
                ui.selectable_value(&mut cut.pixels, true, "The same pixels").on_hover_text("As many pixels of each image");
            });
            if let Some(shape) = &mut cut.shape {
                ui.horizontal(|ui| {
                    ui.label("Wide for its height");
                    ui.add(DragValue::new(shape).speed(0.01).range(0.02..=50.0).max_decimals(3));
                });
            }
            match &mut cut.what {
                Piece::Frame { angle, inside, .. } => {
                    ui.horizontal(|ui| {
                        ui.label("Turn");
                        let mut degrees = 0.0 - angle.to_degrees();
                        let turn = DragValue::new(&mut degrees).speed(0.05).range(-180.0..=180.0).max_decimals(2).suffix("°");
                        if ui.add(turn).changed() {
                            *angle = -degrees.to_radians();
                        }
                    });
                    ui.checkbox(inside, "Keep to the image");
                }
                Piece::Aslant { size: Some([w, h]), .. } => {
                    ui.horizontal(|ui| {
                        ui.add(DragValue::new(w).range(1.0..=LIMIT).max_decimals(0));
                        ui.label("×");
                        ui.add(DragValue::new(h).range(1.0..=LIMIT).max_decimals(0).suffix(" px"));
                    });
                }
                Piece::Aslant { .. } => {}
            }
        }
        Step::Margins(sides) => {
            ui.horizontal(|ui| {
                for (v, name) in sides.iter_mut().zip(["Left", "Top", "Right", "Bottom"]) {
                    ui.add(DragValue::new(v).range(-30_000..=30_000)).on_hover_text(name);
                }
                ui.weak("left, top, right, bottom");
            });
        }
        Step::Reshape(change) => match change {
            Reshape::Grow(n) | Reshape::Shrink { by: n, .. } | Reshape::Border(n) => {
                ui.add(DragValue::new(n).range(1..=250).suffix(" px"));
            }
            Reshape::Feather(v) => {
                ui.add(DragValue::new(v).range(0.5..=250.0).suffix(" px").max_decimals(1));
            }
        },
        Step::Mend { near, all, fresh } => {
            egui::ComboBox::from_id_salt("step-near").selected_text(near.name()).show_ui(ui, |ui| {
                for n in Near::ALL {
                    ui.selectable_value(near, n, n.name());
                }
            });
            ui.checkbox(all, "From all layers");
            ui.checkbox(fresh, "On a layer of its own");
        }
        Step::Show(on) => drop(ui.checkbox(on, "Shown")),
        Step::Lock(on) => drop(ui.checkbox(on, "Locked")),
        Step::Rename(name) | Step::Keep(name) => drop(ui.add(egui::TextEdit::singleline(name).desired_width(170.0))),
        Step::Kept { name, op } => {
            ui.add(egui::TextEdit::singleline(name).desired_width(170.0));
            how_selected(ui, op);
        }
        Step::Colours { range, op, layer } => {
            super::panels::percent(ui, &mut range.reach, "Reach");
            ui.checkbox(&mut range.invert, "Everything else instead");
            ui.checkbox(layer, "In the layer alone");
            how_selected(ui, op);
        }
        Step::Ppi(ppi) => drop(ui.add(DragValue::new(ppi).range(crate::paper::RANGE).suffix(" to an inch"))),
        Step::Plain(_)
        | Step::Style(_)
        | Step::Filters(_)
        | Step::Convert(_)
        | Step::Deep(_)
        | Step::Panels(_)
        | Step::Trace { .. }
        | Step::Shape(_) => {}
    }
}

fn how_selected(ui: &mut egui::Ui, op: &mut SelectOp) {
    ui.horizontal(|ui| {
        ui.label("What is selected by then");
        for (o, name) in [
            (SelectOp::Replace, "goes"),
            (SelectOp::Add, "stays"),
            (SelectOp::Intersect, "is narrowed"),
            (SelectOp::Subtract, "loses these"),
        ] {
            ui.selectable_value(op, o, name);
        }
    });
}

/// What size to bring an image to, and how.
pub(super) fn size_settings(ui: &mut egui::Ui, to: &mut Size, by: &mut Filter) {
    ui.horizontal(|ui| {
        let (kind, value) = match *to {
            Size::Percent(v) => (0, v),
            Size::Longest(n) => (1, n as f32),
            Size::Width(n) => (2, n as f32),
            Size::Height(n) => (3, n as f32),
            Size::Exactly(w, _) => (4, w as f32),
        };
        const NAMES: [&str; 5] = ["Percent", "The longer side", "The width", "The height", "Exactly"];
        egui::ComboBox::from_id_salt("step-size").selected_text(NAMES[kind]).show_ui(ui, |ui| {
            for (i, name) in NAMES.into_iter().enumerate() {
                if ui.selectable_label(i == kind, name).clicked() && i != kind {
                    let px = if kind == 0 { 1000 } else { value as i32 };
                    *to = [Size::Percent(100.0), Size::Longest(px), Size::Width(px), Size::Height(px), Size::Exactly(px, px)][i];
                }
            }
        });
        match to {
            Size::Percent(v) => drop(ui.add(DragValue::new(v).range(1.0..=1000.0).suffix("%").max_decimals(1))),
            Size::Longest(n) | Size::Width(n) | Size::Height(n) => drop(ui.add(DragValue::new(n).range(1..=30_000).suffix(" px"))),
            Size::Exactly(w, h) => {
                ui.add(DragValue::new(w).range(1..=30_000));
                ui.label("×");
                ui.add(DragValue::new(h).range(1..=30_000).suffix(" px"));
            }
        }
    });
    egui::ComboBox::from_id_salt("step-filter").selected_text(by.name()).show_ui(ui, |ui| {
        for f in Filter::ALL {
            ui.selectable_value(by, f, f.name()).on_hover_text(f.description());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filters::EffectKind;

    fn names(r: &Recorder) -> Vec<String> {
        r.steps.iter().map(|(_, s)| s.name()).collect()
    }

    #[test]
    fn names_locks_and_hiding_are_noticed_too() {
        let mut doc = Document::new(0, "x", 20, 20, Some(Rgba::WHITE));
        let mut r = Recorder::new(&doc);
        doc.checkpoint("Rename layer");
        doc.active_layer_mut().name = "Sky".to_owned();
        r.watch(&doc);
        doc.toggle_lock();
        r.watch(&doc);
        for visible in [false, true, false] {
            doc.active_layer_mut().visible = visible;
            r.watch(&doc);
        }
        assert_eq!(names(&r), ["Call the layer “Sky”", "Lock the layer", "Hide the layer"]);
    }

    #[test]
    fn what_is_set_in_panels_is_noticed_and_undoing_takes_steps_out() {
        let mut doc = Document::new(0, "x", 20, 20, Some(Rgba::WHITE));
        let mut r = Recorder::new(&doc);
        doc.duplicate_layer();
        r.add(&doc, Step::Plain(Plain::DuplicateLayer));
        for opacity in [0.9, 0.7, 0.5] {
            doc.checkpoint_coalesced("Layer opacity", 1);
            doc.active_layer_mut().opacity = opacity;
            r.watch(&doc);
        }
        doc.pick(doc.state.active - 1);
        r.watch(&doc);
        assert_eq!(names(&r), ["Duplicate the layer", "Layer opacity 50%", "Go 1 down"]);
        doc.add_adjustment(EffectKind::Posterize.start());
        r.add(&doc, Step::Adjust(EffectKind::Posterize.start()));
        doc.set_adjustment(Effect::Posterize { levels: 7 });
        r.watch(&doc);
        assert_eq!(r.steps.last().unwrap().1, Step::Adjust(Effect::Posterize { levels: 7 }));
        // A stroke, or anything else of the kind, is no step.
        doc.checkpoint("Brush");
        r.watch(&doc);
        assert_eq!(r.steps.len(), 4);
        doc.go_to(1);
        r.watch(&doc);
        assert_eq!(names(&r), ["Duplicate the layer"]);
        doc.redo();
        r.redone(&doc);
        assert_eq!(names(&r), ["Duplicate the layer", "Layer opacity 50%", "Go 1 down"]);
        doc.undo();
        r.watch(&doc);
        doc.flip_horizontal();
        r.add(&doc, Step::Plain(Plain::FlipAcross));
        assert_eq!(names(&r), ["Duplicate the layer", "Flip horizontally"]);
    }
}
