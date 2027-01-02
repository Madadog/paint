//! Finding anything the program can do by typing a part of its name:
//! commands, tools, brushes, adjustment layers and files opened lately.

use super::brushes::Ask;
use super::dialogs::ABOVE_IMAGES;
use super::{App, Cmd};
use crate::filters::EffectKind;
use crate::keymap::{Action, GROUPS, Shortcut};
use eframe::egui::{self, Align, Key, Modifiers, RichText, Sense, vec2};
use std::path::PathBuf;

/// How many are shown at once.
const SHOWN: usize = 14;
/// How many of those used last come first.
const KEPT: usize = 8;

#[derive(Clone, Debug, PartialEq)]
enum What {
    Do(Action),
    Adjust(EffectKind),
    Brush(usize, usize),
    File(PathBuf),
    Play(usize),
}

struct Found {
    what: What,
    name: String,
    /// Where it belongs, shown at its side.
    group: String,
}

/// The finder, while it is open and in between.
#[derive(Default)]
pub struct Finder {
    pub open: bool,
    /// It has just been opened.
    fresh: bool,
    text: String,
    at: usize,
    /// What was used last, by name and group.
    last: Vec<(String, String)>,
}

impl Finder {
    pub fn begin(&mut self) {
        (self.open, self.fresh, self.at) = (true, true, 0);
        self.text.clear();
    }
}

/// Words as they are spelt here, whichever way they are written.
fn plain(text: &str) -> String {
    let mut out = text.to_lowercase();
    for (other, own) in [("color", "colour"), ("gray", "grey"), ("center", "centre"), ("rize", "rise"), ("lize", "lise"), ("tize", "tise")]
    {
        out = out.replace(other, own);
    }
    out
}

/// What other programs call it.
fn also(what: &What) -> &'static str {
    use crate::tools::Tool as T;
    match what {
        What::Do(a) => match a {
            Action::Tool(T::Fill) => "paint bucket flood",
            Action::Tool(T::Eyedropper) => "eyedropper pipette",
            Action::Tool(T::Transform) => "free scale rotate skew distort perspective",
            Action::Tool(T::SelectRect) => "marquee rectangular select",
            Action::Tool(T::SelectEllipse) => "marquee elliptical select",
            Action::Tool(T::Wand) => "fuzzy select similar",
            Action::Tool(T::Pan) => "hand",
            Action::Tool(T::Text) => "type",
            Action::Tool(T::Rulers) => "guides perspective",
            Action::ScaleImage => "resize image size resolution",
            Action::CanvasSize => "resize",
            Action::SaveForPrint => "cmyk pdf",
            Action::ExportLayers => "layers to files split separate png sprites",
            Action::CopyMerged => "copy merged visible flatten all layers",
            Action::ExportCopy => "web jpeg png webp quality compress save as",
            Action::ColorSpace => "profile icc convert",
            Action::LayerFilters => "smart filters live non-destructive blur sharpen",
            Action::LayerEffects => "layer style shadow glow stroke outline bevel",
            Action::LayerClip => "clipping mask",
            Action::LayerFlipH | Action::LayerFlipV => "mirror selection reflect",
            Action::LayerTurnCw | Action::LayerTurnCcw => "rotate selection quarter",
            Action::MaskAdd => "layer mask",
            Action::SelectPaint => "quick mask",
            Action::LayerTrace => "vectorise vectorize image trace potrace bitmap svg outlines",
            Action::SelectToShape => "path from selection vectorise vectorize trace",
            Action::SelectStroke => "stroke selection outline border line brush contour",
            Action::SelectColours => "colour range",
            Action::SeeGreys => "values luminosity monochrome black white colour blind",
            Action::Harmony => "harmony scheme complementary triad analogous shades tints palette",
            Action::Histogram => "levels exposure clipping tones",
            Action::Gradients => "ggr grd ramp",
            Action::ImportPalette | Action::ExportPalette => "swatches colours colors gpl ase aco act procreate lospec",
            Action::Overview => "navigator minimap values mirror",
            Action::ProofColors => "soft proof",
            Action::SwapColors => "foreground background",
            Action::DefaultColors => "black white reset",
            Action::Trim => "crop",
            Action::Interface => "theme dark light scale zoom size colour background preferences settings",
            Action::Steps | Action::StepsRecord | Action::StepsPlay => "actions macro batch",
            Action::Wheel => "radial palette favourite favorite quick ring popup brushes",
            Action::MixingPad => "palette blend pigment paint colours scratch",
            Action::ColourLines => "colorize colourise flat flats lazy brush fill between lines comic ink",
            Action::ComicPanels => "manga page layout frames grid",
            Action::PanelFolders => "comic manga frame mask group",
            Action::SelectKeep => "save selection channel alpha store",
            Action::LayerLock => "protect unlock padlock",
            Action::Mend => "content aware fill heal remove patch inpaint",
            Action::Shortcuts => "hotkeys keys",
            Action::ToggleSymmetry => "mirror kaleidoscope",
            Action::Timelapse => "record video",
            Action::LineUp => "snap smart guides",
            Action::ExportAnimation => "gif webm video sprite sheet",
            Action::ReduceColours => "indexed palette quantise",
            Action::WrapAcross | Action::WrapDown => "seamless tile wrap",
            Action::Effect(kind) => kind_also(*kind),
            _ => "",
        },
        What::Adjust(kind) => kind_also(*kind),
        _ => "",
    }
}

fn kind_also(kind: EffectKind) -> &'static str {
    match kind {
        EffectKind::Desaturate | EffectKind::Greys => "greyscale monochrome",
        EffectKind::Invert => "negative",
        EffectKind::Glass => "temperature warm cool white balance",
        EffectKind::Exposure => "brightness light",
        EffectKind::Sharpen => "unsharp mask",
        EffectKind::LensBlur => "bokeh depth of field",
        EffectKind::Likeness => "match colour transfer grade look",
        EffectKind::Screentone => "halftone dots hatching comic newspaper print",
        EffectKind::Pixelate => "mosaic",
        EffectKind::Noise => "grain",
        EffectKind::Offset => "shift wrap seamless tile",
        EffectKind::Median => "despeckle denoise",
        EffectKind::Calm => "denoise reduce grain jpeg smooth",
        EffectKind::Scan => "whiten paper line art document photograph shadow",
        _ => "",
    }
}

/// How well a name answers to what was typed: nothing if it does not, and
/// the less the better.
fn rank(typed: &str, name: &str, others: &str) -> Option<u32> {
    let (name, others) = (plain(name), plain(others));
    let mut all = 0;
    for word in typed.split_whitespace() {
        // A whole word is better than the beginning of one.
        let starts = |text: &str| {
            let words = text.split(|c: char| !c.is_alphanumeric()).enumerate().filter(|(_, w)| w.starts_with(word));
            words.map(|(i, w)| 2 * i.min(9) as u32 + u32::from(w != word)).min()
        };
        all += if let Some(i) = starts(&name) {
            i
        } else if name.contains(word) {
            20
        } else if starts(&others).is_some() {
            30
        } else if word.len() >= 3 && runs_through(word, &name) {
            60
        } else {
            return None;
        };
    }
    // Of those as good, the shorter is more nearly what was meant.
    Some(all * 100 + name.chars().count().min(99) as u32)
}

/// The letters are there, in that order, from the first one on.
fn runs_through(word: &str, name: &str) -> bool {
    let mut rest = name.chars();
    word.chars().enumerate().all(|(i, c)| if i == 0 { rest.next() == Some(c) } else { rest.any(|n| n == c) })
}

impl App {
    fn findable(&self) -> Vec<Found> {
        let has_doc = self.active_doc().is_some();
        let mut out = Vec::new();
        let all = Action::all();
        for group in GROUPS {
            for action in all.iter().filter(|a| a.group() == group && !matches!(a, Action::Find | Action::Cancel)) {
                if has_doc || action.without_image() {
                    out.push(Found { what: What::Do(*action), name: action.name().to_owned(), group: group.to_owned() });
                }
            }
        }
        if has_doc {
            let layers =
                EffectKind::ADJUSTMENTS.map(|k| Found { what: What::Adjust(k), name: k.name().into(), group: "Adjustment layer".into() });
            out.extend(layers);
        }
        for (si, set) in self.ui.library.sets.iter().enumerate() {
            for (bi, brush) in set.brushes.iter().enumerate() {
                out.push(Found { what: What::Brush(si, bi), name: brush.name.clone(), group: format!("Brush: {}", set.name) });
            }
        }
        if has_doc {
            for (i, r) in self.routines.iter().enumerate() {
                out.push(Found { what: What::Play(i), name: r.name.clone(), group: "Recorded steps".to_owned() });
            }
        }
        for path in &self.recent_files {
            let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
            out.push(Found { what: What::File(path.clone()), name, group: "Opened lately".to_owned() });
        }
        out
    }

    fn find_matching(&self) -> Vec<Found> {
        let mut all = self.findable();
        let typed = plain(self.dialogs.finder.text.trim());
        let used = |f: &Found| self.dialogs.finder.last.iter().position(|(n, g)| *n == f.name && *g == f.group);
        if typed.is_empty() {
            // Those used last, and then as they come.
            all.sort_by_key(|f| used(f).unwrap_or(KEPT));
        } else {
            let mut ranked: Vec<(u32, Found)> = all
                .into_iter()
                .filter_map(|f| {
                    let by = rank(&typed, &f.name, &format!("{} {}", also(&f.what), f.group))?;
                    Some((by.saturating_sub(if used(&f).is_some() { 150 } else { 0 }), f))
                })
                .collect();
            ranked.sort_by_key(|(by, _)| *by);
            all = ranked.into_iter().map(|(_, f)| f).collect();
        }
        all.truncate(SHOWN);
        all
    }

    pub(super) fn find_window(&mut self, ctx: &egui::Context) {
        if !self.dialogs.finder.open {
            return;
        }
        let pressed = |key: Key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        if pressed(Key::Escape) {
            self.dialogs.finder.open = false;
            return;
        }
        let (up, down, enter) = (pressed(Key::ArrowUp), pressed(Key::ArrowDown), pressed(Key::Enter));
        let found = self.find_matching();
        let keys = self.keymap.labels();
        let finder = &mut self.dialogs.finder;
        finder.at = match (up, down) {
            (true, _) => finder.at.checked_sub(1).unwrap_or(found.len().saturating_sub(1)),
            (_, true) if finder.at + 1 < found.len() => finder.at + 1,
            (_, true) => 0,
            _ => finder.at.min(found.len().saturating_sub(1)),
        };
        let mut chosen = enter.then_some(finder.at);
        let width = 460.0;
        let place = egui::pos2(ctx.content_rect().center().x - width / 2.0, 90.0);
        let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(10.0);
        let shown = egui::Area::new(egui::Id::unique("specks-find")).order(ABOVE_IMAGES).fixed_pos(place).show(ctx, |ui| {
            frame.show(ui, |ui| {
                ui.set_width(width);
                let hint = "Type what you want to do, or a tool or a brush";
                let field = ui.add(egui::TextEdit::singleline(&mut finder.text).desired_width(f32::INFINITY).hint_text(hint));
                if std::mem::take(&mut finder.fresh) || !field.has_focus() {
                    field.request_focus();
                }
                if field.changed() {
                    finder.at = 0;
                }
                ui.add_space(4.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                for (i, f) in found.iter().enumerate() {
                    let (rect, row) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click());
                    if row.hovered() && ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO) {
                        finder.at = i;
                    }
                    if finder.at == i {
                        ui.painter().rect_filled(rect, 4.0, ui.visuals().selection.bg_fill);
                    }
                    let mut ui = ui.new_child(
                        egui::UiBuilder::new().max_rect(rect.shrink2(vec2(8.0, 0.0))).layout(egui::Layout::left_to_right(Align::Center)),
                    );
                    ui.label(RichText::new(&f.name).color(if finder.at == i {
                        ui.visuals().selection.stroke.color
                    } else {
                        ui.visuals().text_color()
                    }));
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        if let What::Do(action) = f.what
                            && let Some(key) = keys.get(&action).filter(|k| !k.is_empty())
                        {
                            ui.label(RichText::new(key).monospace().small());
                        }
                        if let What::Play(i) = f.what
                            && let Some(key) = self.routines[i].key.as_ref().and_then(|k| k.parse::<Shortcut>().ok())
                        {
                            ui.label(RichText::new(key.label()).monospace().small());
                        }
                        ui.label(RichText::new(&f.group).weak().small());
                    });
                    if row.clicked() {
                        chosen = Some(i);
                    }
                }
                if found.is_empty() {
                    ui.weak("Nothing is called that.");
                }
            });
        });
        if shown.response.clicked_elsewhere() {
            self.dialogs.finder.open = false;
        }
        let Some(f) = chosen.and_then(|i| found.into_iter().nth(i)) else { return };
        let finder = &mut self.dialogs.finder;
        finder.open = false;
        let id = (f.name, f.group);
        finder.last.retain(|l| *l != id);
        finder.last.insert(0, id);
        finder.last.truncate(KEPT);
        match f.what {
            What::Do(action) => self.act(action),
            What::Adjust(kind) => self.cmds.push(Cmd::LayerAdjust(kind)),
            What::Brush(si, bi) => self.brush_ask(Ask::Use(si, bi)),
            What::Play(i) => self.cmds.push(Cmd::PlaySteps(i)),
            What::File(path) => self.cmds.push(Cmd::OpenPaths(vec![path])),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first thing found for what was typed, of commands alone.
    fn first(typed: &str) -> &'static str {
        let typed = plain(typed);
        let ranked =
            Action::all().into_iter().filter_map(|a| Some((rank(&typed, a.name(), &format!("{} {}", also(&What::Do(a)), a.group()))?, a)));
        ranked.min_by_key(|(by, _)| *by).map_or("nothing", |(_, a)| a.name())
    }

    #[test]
    fn commands_answer_to_what_people_type() {
        for (typed, name) in [
            ("gaus", "Gaussian blur"),
            ("blur mot", "Motion blur"),
            ("resize", "Canvas size"),
            ("scale", "Scale image"),
            ("color bal", "Colour balance"),
            ("grayscale", "Desaturate"),
            ("bucket", "Fill"),
            ("quick mask", "Paint the selection"),
            ("lvls", "Levels"),
            ("crop", "Crop"),
            ("record steps", "Record steps, or stop"),
            ("unsharp", "Sharpen"),
        ] {
            assert_eq!(first(typed), name, "{typed}");
        }
        assert_eq!(first("qqq"), "nothing");
    }
}
