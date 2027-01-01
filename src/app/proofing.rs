//! What the screen shows, as the system tells it, and showing images as
//! another device would.

use super::App;
use super::dialogs::confirm_row;
use crate::colorspace::{ColorSpace, Standard};
use crate::device::{Device, Press, Which};
use crate::document::DocId;
use crate::keymap::Action;
use crate::monitor;
use crate::print::{PrintFile, PrintSettings};
use crate::proof::ProofSettings;
use crate::settings::ScreenSettings;
use eframe::egui::{self, Key, RichText};
use raw_window_handle::HasWindowHandle;
use std::path::{Path, PathBuf};

/// What the system has last said of the screen.
#[derive(Default)]
pub struct SystemScreen {
    icc: Option<Vec<u8>>,
    /// The same, if it can be used.
    pub space: Option<ColorSpace>,
    /// Where the window was when it was asked, and when that was.
    window: Option<egui::Rect>,
    asked: Option<f64>,
}

impl App {
    /// Ask the system about the screen: at the start, when the window comes
    /// to the front, and when it has been moved.
    pub(super) fn watch_screen(&mut self, ctx: &egui::Context, window: &impl HasWindowHandle) {
        let (now, at, front) = ctx.input(|i| {
            let front = i.raw.events.iter().any(|e| matches!(e, egui::Event::WindowFocused(true)));
            (i.time, i.viewport().outer_rect, front)
        });
        let moved = self.system_screen.window != at;
        match self.system_screen.asked {
            Some(asked) if !front && (!moved || now < asked + 1.0) => {
                if moved {
                    ctx.request_repaint_after(std::time::Duration::from_secs(1));
                }
                return;
            }
            _ => {}
        }
        (self.system_screen.window, self.system_screen.asked) = (at, Some(now));
        let icc = window.window_handle().ok().and_then(|h| monitor::profile(h.as_raw()));
        if icc == self.system_screen.icc {
            return;
        }
        self.system_screen.space = icc.as_ref().and_then(|icc| match ColorSpace::from_icc(icc) {
            Ok(space) => {
                log::info!("the system says that the screen shows {}", space.name());
                Some(space)
            }
            Err(e) => {
                log::warn!("the screen's profile cannot be used: {e}");
                None
            }
        });
        self.system_screen.icc = icc;
        self.set_screen(self.screen_choice.clone());
    }

    /// Take the screen to show the colours of `choice`.
    pub(super) fn set_screen(&mut self, choice: ScreenSettings) {
        self.screen = choice.space(self.system_screen.space.as_ref());
        self.screen_choice = choice;
    }

    /// Show images by these settings.
    pub(super) fn set_proof(&mut self, choice: ProofSettings) {
        if choice != self.proof_choice {
            self.proof = choice.proof().unwrap_or_else(|e| {
                self.notify(format!("Images cannot be shown as that device would: {e}"));
                None
            });
            self.proof_choice = choice;
        }
    }

    /// Show images as the device that was chosen would, or as they are.
    pub(super) fn toggle_proof(&mut self) {
        let choice = ProofSettings { on: !self.proof_choice.on, ..self.proof_choice.clone() };
        if choice.on && (ProofSettings { on: false, ..choice.clone() }) == ProofSettings::default() {
            // Nothing has been chosen yet.
            return self.open_proof();
        }
        self.set_proof(choice);
        match &self.proof {
            Some(proof) => self.notify(format!("Images are shown as “{}” would show them", proof.name())),
            None => self.notify("Images are shown as they are".to_owned()),
        }
    }

    pub(super) fn open_proof(&mut self) {
        self.dialogs.proof = Some(ProofDialog::new(&self.proof_choice));
    }

    pub(super) fn proof_dialog(&mut self, ctx: &egui::Context) {
        // The file dialog for a profile takes over while it is up.
        if self.native_dialog_open {
            return;
        }
        let Some(mut d) = self.dialogs.proof.take() else { return };
        let native = !self.simple_dialogs;
        let mut result = None;
        let mut browse = false;
        // To one side, as the image is what there is to look at.
        let window = egui::Window::new("Proof Colours")
            .id(egui::Id::unique("specks-proof"))
            .order(super::dialogs::ABOVE_IMAGES)
            .collapsible(false)
            .resizable(false)
            .default_pos(ctx.content_rect().left_top() + egui::vec2(120.0, 90.0));
        window.show(ctx, |ui| {
            ui.set_width(360.0);
            result = d.show(ui, native, &mut browse);
        });
        if browse {
            self.ask_profile(ctx);
        }
        match result {
            Some(false) => self.set_proof(d.before.clone()),
            done => {
                // The image follows the choice while the window is up.
                self.set_proof(d.choice.clone());
                if done.is_none() {
                    self.dialogs.proof = Some(d);
                }
            }
        }
    }

    /// In the status bar: that images are not shown as they are.
    pub(super) fn proof_note(&mut self, ui: &mut egui::Ui) {
        let Some(proof) = &self.proof else { return };
        let note = egui::Label::new(format!("as {}", proof.name())).sense(egui::Sense::click());
        let hint = "Images are shown as this device would show them, and not as they are. Click to change that.";
        if ui.add(note).on_hover_text(hint).clicked() {
            self.act(Action::ProofSetup);
        }
    }
}

/// A list of devices to choose one from.
pub struct DevicePicker {
    pub choice: Which,
    /// What it is called, and where its file is.
    name: String,
    file: String,
    message: String,
    /// The printers that the system has profiles of.
    printers: Vec<(String, PathBuf)>,
}

impl DevicePicker {
    const SCREENS: [(Standard, &'static str); 3] = [
        (Standard::Srgb, "Most screens, and the web"),
        (Standard::DisplayP3, "Recent laptops and phones"),
        (Standard::AdobeRgb, "Monitors made for print work"),
    ];

    fn new(current: &Which) -> Self {
        let mut d = Self {
            choice: current.clone(),
            name: String::new(),
            file: String::new(),
            message: String::new(),
            printers: printers(&folders()),
        };
        d.choose(current.clone());
        d
    }

    fn choose(&mut self, which: Which) {
        if let Which::File(path) = &which {
            self.file = path.display().to_string();
        }
        match which.device() {
            Ok(device) => {
                self.name = device.name;
                self.message.clear();
                self.choice = which;
            }
            Err(e) => {
                self.message = format!("That file cannot be used: {e}.");
                if self.name.is_empty() {
                    // Something has to be.
                    self.choice = Which::default();
                    self.name = Press::default().name().to_owned();
                }
            }
        }
    }

    /// Read an ICC profile file and make it the choice.
    pub fn load(&mut self, path: &Path) {
        self.choose(Which::File(path.to_owned()));
    }

    /// Returns whether a file is to be looked for.
    fn show(&mut self, ui: &mut egui::Ui, screens: bool, native: bool) -> bool {
        let mut picked = None;
        egui::ComboBox::from_id_salt("specks-device").width(ui.available_width() - 8.0).height(420.0).selected_text(&self.name).show_ui(
            ui,
            |ui| {
                let mut row = |ui: &mut egui::Ui, which: Which, name: &str, hint: &str| {
                    if ui.selectable_label(self.choice == which, name).on_hover_text(hint).clicked() {
                        picked = Some(which);
                    }
                };
                ui.weak("Printing");
                for press in Press::ALL {
                    row(ui, Which::Press(press), press.name(), press.standard());
                }
                if screens {
                    ui.weak("Screens");
                    for (standard, hint) in Self::SCREENS {
                        row(ui, Which::Screen(standard), standard.name(), hint);
                    }
                }
                if !self.printers.is_empty() {
                    ui.weak("Installed printers");
                    for (name, path) in &self.printers {
                        row(ui, Which::File(path.clone()), name, &path.display().to_string());
                    }
                }
            },
        );
        if let Some(which) = picked {
            self.choose(which);
        }
        let mut browse = false;
        ui.horizontal(|ui| {
            let edit = egui::TextEdit::singleline(&mut self.file).desired_width(210.0).hint_text("or a printer's ICC profile");
            let entered = ui.add(edit).lost_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
            if (ui.button("Read").clicked() || entered) && !self.file.trim().is_empty() {
                self.load(&PathBuf::from(self.file.trim()));
            }
            browse = native && ui.button("Browse…").clicked();
        });
        if !self.message.is_empty() {
            ui.label(RichText::new(&self.message).weak().small());
        }
        browse
    }
}

/// Choosing what to show images as.
pub struct ProofDialog {
    choice: ProofSettings,
    pub picker: DevicePicker,
    /// How things stood when the window opened, to go back to.
    before: ProofSettings,
}

impl ProofDialog {
    fn new(current: &ProofSettings) -> Self {
        Self { choice: ProofSettings { on: true, ..current.clone() }, picker: DevicePicker::new(&current.device), before: current.clone() }
    }

    /// True for OK, false for Cancel.
    fn show(&mut self, ui: &mut egui::Ui, native: bool, browse: &mut bool) -> Option<bool> {
        ui.label("Show images as a printer or another screen would. Nothing in them changes.");
        ui.add_space(4.0);
        ui.checkbox(&mut self.choice.on, "Show images so");
        ui.add_space(4.0);
        *browse = self.picker.show(ui, true, native);
        self.choice.device = self.picker.choice.clone();
        ui.add_space(6.0);
        ui.label("Colours it has not got");
        ui.radio_value(&mut self.choice.exact, true, "become the nearest it has")
            .on_hover_text("All others stay as they are (relative colorimetric, with black point compensation)");
        ui.radio_value(&mut self.choice.exact, false, "push the others closer together")
            .on_hover_text("As photographs are mostly printed (perceptual), if the profile knows how");
        ui.checkbox(&mut self.choice.mark, "Show them in grey, to find them");
        ui.checkbox(&mut self.choice.paper, "Show the paper's white and the ink's black")
            .on_hover_text("Otherwise white is the screen's white, and black its black, as eyes adapt to both");
        confirm_row(ui, "OK")
    }
}

/// Saving an image in the inks of a press.
pub struct PrintDialog {
    doc: DocId,
    what: PrintSettings,
    pub picker: DevicePicker,
}

impl App {
    pub(super) fn open_print(&mut self) {
        let Some(d) = self.active_doc() else { return };
        let mut what = self.print_choice.clone();
        if let Some(ppi) = d.state.ppi {
            what.ppi = ppi.round() as u32;
        }
        self.dialogs.print = Some(PrintDialog { doc: d.id, picker: DevicePicker::new(&what.device), what });
    }

    pub(super) fn print_dialog(&mut self, ctx: &egui::Context) {
        if self.native_dialog_open {
            return;
        }
        let Some(mut d) = self.dialogs.print.take() else { return };
        let Some(di) = self.doc_index(d.doc) else { return };
        let (w, h) = (self.docs[di].doc.width(), self.docs[di].doc.height());
        let native = !self.simple_dialogs;
        let (mut result, mut browse) = (None, false);
        egui::Modal::new(egui::Id::unique("specks-print")).show(ctx, |ui| {
            ui.set_width(360.0);
            ui.heading("Save for Print");
            ui.label(RichText::new("Writes the flattened image in the inks of a press. The image itself stays as it is.").weak());
            ui.add_space(6.0);
            let what = &mut d.what;
            ui.horizontal(|ui| {
                for file in PrintFile::ALL {
                    ui.radio_value(&mut what.file, file, file.name()).on_hover_text(file.hint());
                }
            });
            ui.add_space(6.0);
            browse = d.picker.show(ui, false, native);
            what.device = d.picker.choice.clone();
            ui.add_space(6.0);
            egui::Grid::new("specks-print-fields").num_columns(2).show(ui, |ui| {
                ui.label("Resolution");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut what.ppi).range(10..=2400).suffix(" ppi"));
                    ui.weak(format!("{:.0} × {:.0} mm", what.length(w), what.length(h)));
                });
                ui.end_row();
                if what.file == PrintFile::Pdf {
                    ui.label("Bleed");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut what.bleed).range(0.0..=20.0).speed(0.1).max_decimals(1).suffix(" mm")).on_hover_text(
                            "What is cut off on each side after printing, so that the picture goes right to the edge. It is part of the image.",
                        );
                        if what.bleed > 0.0 {
                            let cut = |v: i32| (what.length(v) - 2.0 * what.bleed).max(0.0);
                            ui.weak(format!("{:.0} × {:.0} mm when cut", cut(w), cut(h)));
                        }
                    });
                    ui.end_row();
                }
            });
            if what.ppi < 150 {
                ui.label(RichText::new("Below 150 pixels to an inch, they can be seen from near.").weak().small());
            }
            ui.add_space(4.0);
            ui.label("Colours the press has not got");
            ui.radio_value(&mut what.closer, false, "become the nearest it has")
                .on_hover_text("All others stay as they are (relative colorimetric, with black point compensation)");
            ui.radio_value(&mut what.closer, true, "push the others closer together")
                .on_hover_text("As photographs are mostly printed (perceptual), if the profile knows how");
            result = confirm_row(ui, "Save…");
        });
        if browse {
            self.ask_profile(ctx);
        }
        match result {
            Some(true) => {
                let file = d.what.file;
                self.print_choice = d.what;
                self.cmds.push(super::Cmd::Export(super::dialogs::ExportKind::Print(file)));
            }
            Some(false) => {}
            None => self.dialogs.print = Some(d),
        }
    }
}

/// Where systems keep colour profiles.
fn folders() -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = Vec::new();
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        all.push(root.join(r"System32\spool\drivers\color"));
    } else if cfg!(target_os = "macos") {
        all.extend(["/System/Library/ColorSync/Profiles", "/Library/ColorSync/Profiles"].map(PathBuf::from));
        all.extend(home.map(|h| h.join("Library/ColorSync/Profiles")));
    } else {
        all.extend(["/usr/share/color/icc", "/usr/local/share/color/icc", "/var/lib/color/icc"].map(PathBuf::from));
        all.extend(home.iter().flat_map(|h| [h.join(".local/share/icc"), h.join(".color/icc")]));
    }
    all
}

/// The names and files of the profiles in some folders that are of printers.
fn printers(folders: &[PathBuf]) -> Vec<(String, PathBuf)> {
    use std::io::Read;
    // However much there may be, this is not to take long.
    let (mut look, mut files) = (folders.iter().map(|f| (f.clone(), 0)).collect::<Vec<_>>(), 0);
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    while let Some((folder, depth)) = look.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            files += 1;
            if files > 2000 || found.len() == 100 {
                return found;
            }
            if path.is_dir() {
                if depth < 4 {
                    look.push((path, depth + 1));
                }
                continue;
            }
            let named =
                path.extension().and_then(|e| e.to_str()).is_some_and(|e| ["icc", "icm"].contains(&e.to_ascii_lowercase().as_str()));
            let mut head = [0; 40];
            let read = named && std::fs::File::open(&path).and_then(|mut f| f.read_exact(&mut head)).is_ok();
            if !read || &head[36..] != b"acsp" || &head[12..16] != b"prtr" {
                continue;
            }
            if let Ok(device) = std::fs::read(&path).map_err(|e| e.to_string()).and_then(|icc| Device::read(&icc)) {
                found.push((device.name, path));
            }
        }
    }
    found.sort_by_key(|(name, _)| name.to_lowercase());
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_profiles_of_printers_are_offered() {
        let dir = std::env::temp_dir().join(format!("specks-printers-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("deeper")).unwrap();
        let screen = ColorSpace::standard(Standard::AdobeRgb).icc().to_vec();
        std::fs::write(dir.join("screen.icc"), &screen).unwrap();
        // The same said to be a printer's, in a folder within.
        let mut printer = screen.clone();
        printer[12..16].copy_from_slice(b"prtr");
        std::fs::write(dir.join("deeper").join("printer.ICC"), &printer).unwrap();
        std::fs::write(dir.join("notes.txt"), &printer).unwrap();
        std::fs::write(dir.join("broken.icc"), &printer[..60]).unwrap();
        let found = printers(&[dir.clone(), dir.join("missing")]);
        assert_eq!(found.iter().map(|(_, p)| p.clone()).collect::<Vec<_>>(), [dir.join("deeper").join("printer.ICC")]);
        // What is chosen is the file, and what cannot be read is not.
        let mut d = DevicePicker::new(&Which::Screen(Standard::AdobeRgb));
        d.load(&found[0].1);
        assert_eq!(d.choice, Which::File(found[0].1.clone()));
        d.load(&dir.join("broken.icc"));
        assert!(d.choice == Which::File(found[0].1.clone()) && !d.message.is_empty());
        // One that is gone by the next time leaves the usual press.
        let gone = DevicePicker::new(&Which::File(dir.join("gone.icc")));
        assert!(gone.choice == Which::default() && !gone.message.is_empty());
        std::fs::remove_dir_all(dir).ok();
    }
}
