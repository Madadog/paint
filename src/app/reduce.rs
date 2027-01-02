//! The dialog that brings an image down to a few colours, with the image
//! showing what comes of it.

use super::dialogs::confirm_row;
use super::{App, DocId};
use crate::color::Rgba;
use crate::document::{Document, Target};
use crate::pixel::{self, Reduce};
use crate::tiles::TileLayer;
use eframe::egui::{self, Color32, RichText, vec2};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;

/// How often each colour is in an image.
type Counts = Vec<([u8; 3], usize)>;
/// Some of a document's pictures, and where they are in it.
type Pictures = Vec<(Target, TileLayer)>;

/// Where the few colours come from.
#[derive(Clone, Copy, PartialEq)]
enum Whence {
    /// The palette that is showing.
    Palette,
    /// Those the image is best shown with.
    Best,
    /// The palette that the image's file has.
    File,
}

/// All that says what comes out.
#[derive(Clone, PartialEq)]
struct Want {
    how: Reduce,
    /// The colours, if they are not to be found out.
    colours: Option<Vec<Rgba>>,
    count: usize,
    everywhere: bool,
}

pub struct ReduceDialog {
    pub doc: DocId,
    how: Reduce,
    from: Whence,
    count: usize,
    /// All layers, frames and tiles, or only the active layer as it is now.
    everywhere: bool,
    /// The image keeps to the colours from then on.
    keep: bool,
    preview: bool,
    /// The pictures of this frame as they are.
    were: Pictures,
    /// What the image shows at the moment, if not itself.
    shown: Option<Want>,
    /// What is being made, and of what.
    work: Option<(Want, JoinHandle<Pictures>)>,
    /// The colours of the active layer, and of all of the image, once counted.
    counts: [Arc<OnceLock<Counts>>; 2],
}

/// The colours that are in the active layer, or anywhere in the image.
fn counted(doc: &Document, everywhere: bool) -> impl FnOnce() -> Counts + Send + use<> {
    let (state, one) = (doc.state.clone(), doc.target().clone());
    move || {
        let pictures = if everywhere { state.flat_frames() } else { vec![Arc::new(one)] };
        let pictures: Vec<_> = match state.space.to_srgb() {
            Some(convert) => pictures.iter().map(|p| Arc::new(convert.layer(p))).collect(),
            None => pictures,
        };
        pixel::colours_in(pictures.iter().map(|p| &**p))
    }
}

impl ReduceDialog {
    pub fn new(doc: &Document, keep: bool) -> Self {
        let from = if keep && doc.file_palette.is_some() { Whence::File } else { Whence::Palette };
        let rows = doc.state.layers.iter().filter(|l| l.has_paint() && l.vector.is_none() && l.map.is_none());
        let mut were: Pictures = rows.map(|l| (Target { layer: l.id, mask: false }, l.pixels.clone())).collect();
        let at = doc.active_target();
        if at.mask
            && let Some(mask) = doc.picture(at)
        {
            were.push((at, mask.clone()));
        }
        Self {
            doc: doc.id,
            how: Reduce::Nearest,
            from,
            count: 16,
            everywhere: true,
            keep,
            preview: true,
            were,
            shown: None,
            work: None,
            counts: Default::default(),
        }
    }

    /// Put the pictures back as they were.
    fn restore(&mut self, doc: &mut Document) {
        if self.shown.take().is_some() {
            lay(doc, &self.were);
        }
    }

    /// The colours to bring it down to.
    fn colours(&self, doc: &Document, want: &Want) -> Vec<Rgba> {
        want.colours.clone().unwrap_or_else(|| {
            let counts = self.counts[usize::from(want.everywhere)].get_or_init(counted(doc, want.everywhere));
            pixel::best_colours(counts, want.count)
        })
    }

    /// Have the image show what is wanted, as soon as that is made.
    fn follow(&mut self, ctx: &egui::Context, doc: &mut Document, want: &Want) {
        if let Some((of, work)) = self.work.take_if(|w| w.1.is_finished())
            && let Ok(pictures) = work.join()
        {
            if self.preview {
                // What it was may be more than what is changed now.
                lay(doc, &self.were);
                lay(doc, &pictures);
                self.shown = Some(of);
            }
            ctx.request_repaint();
        }
        if !self.preview {
            self.restore(doc);
            return;
        }
        if self.work.is_some() || self.shown.as_ref() == Some(want) {
            return;
        }
        // The colours are counted in the image as it is, and not as it shows.
        let counts = self.counts[usize::from(want.everywhere)].clone();
        let count = (want.colours.is_none() && counts.get().is_none()).then(|| {
            self.restore(doc);
            counted(doc, want.everywhere)
        });
        let at = doc.active_target();
        let pictures: Pictures = self.were.iter().filter(|(t, _)| if want.everywhere { !t.mask } else { *t == at }).cloned().collect();
        let (sel, space, of, wake) = (doc.selection().cloned(), doc.state.space.clone(), want.clone(), ctx.clone());
        let work = std::thread::spawn(move || {
            let best = || pixel::best_colours(counts.get_or_init(|| count.map_or_else(Vec::new, |count| count())), of.count);
            let colours = of.colours.unwrap_or_else(best);
            let made = pictures.into_iter().map(|(t, p)| (t, pixel::reduce(&p, sel.as_deref(), &space, &colours, of.how))).collect();
            wake.request_repaint();
            made
        });
        self.work = Some((want.clone(), work));
    }
}

fn lay(doc: &mut Document, pictures: &Pictures) {
    for (target, picture) in pictures {
        if let Some(to) = doc.picture_mut(*target) {
            *to = picture.clone();
        }
    }
    doc.damage_all();
}

impl App {
    pub(super) fn reduce_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut r) = self.dialogs.reduce.take() else { return };
        let Some(di) = self.doc_index(r.doc) else { return };
        let palette = self.current_palette().into_owned();
        let in_file = self.docs[di].doc.file_palette.clone().filter(|p| !p.is_empty());
        let mut result = None;
        if self.pending_close.is_some() {
            result = Some(false);
        } else {
            // Off to the side, as the image is what there is to look at.
            let id = egui::Id::unique("specks-reduce");
            let area = egui::Modal::default_area(id).anchor(egui::Align2::RIGHT_TOP, vec2(-8.0, 62.0));
            egui::Modal::new(id).area(area).backdrop_color(Color32::TRANSPARENT).show(ctx, |ui| {
                ui.set_width(300.0);
                ui.heading(if r.keep { "Keep to a Palette" } else { "Reduce Colours" });
                ui.label(RichText::new("Every pixel gets one of a few colours, and is there wholly or not at all.").weak());
                if r.keep {
                    let more = "The image then has a palette of its own: whatever you paint gets the nearest of its colours, and changing a colour there changes it everywhere.";
                    ui.label(RichText::new(more).weak());
                }
                ui.add_space(6.0);
                let name = format!("The palette “{}”, {} colours", palette.name, palette.colors.len());
                if let Some(colours) = &in_file {
                    ui.radio_value(&mut r.from, Whence::File, format!("The palette of its file, {} colours", colours.len()));
                }
                ui.add_enabled_ui(!palette.colors.is_empty(), |ui| ui.radio_value(&mut r.from, Whence::Palette, name));
                ui.radio_value(&mut r.from, Whence::Best, "The image's best");
                let slider = egui::Slider::new(&mut r.count, 2..=256).logarithmic(true).suffix(" colours");
                if ui.add(slider).changed() {
                    r.from = Whence::Best;
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("Dithering");
                    for how in Reduce::ALL {
                        ui.selectable_value(&mut r.how, how, how.name());
                    }
                });
                if r.keep {
                    r.everywhere = true;
                } else {
                    ui.add_space(6.0);
                    ui.radio_value(&mut r.everywhere, true, "All layers, frames and tiles");
                    ui.radio_value(&mut r.everywhere, false, "The active layer in this frame");
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut r.preview, "Preview");
                    if r.work.is_some() {
                        ui.spinner();
                    }
                });
                result = confirm_row(ui, if r.keep { "Keep to It" } else { "Reduce" });
            });
        }
        let (name, colours) = match (r.from, in_file) {
            (Whence::File, Some(colours)) => ("File".to_owned(), Some(colours)),
            (Whence::Palette, _) if !palette.colors.is_empty() => (palette.name, Some(palette.colors)),
            _ => ("Main".to_owned(), None),
        };
        let want = Want { how: r.how, count: if colours.is_none() { r.count } else { 0 }, colours, everywhere: r.everywhere };
        let d = &mut self.docs[di].doc;
        match result {
            Some(true) => {
                // Undo goes back to the image as it was before any of this.
                r.restore(d);
                if !r.everywhere && !d.paintable() {
                    self.notify("The active layer has no paint. Pick another, or reduce them all.");
                    return;
                }
                let colours = r.colours(d, &want);
                if r.keep {
                    let most = crate::indexed::MOST;
                    let many = colours.len();
                    if !d.index_colours(&name, &colours, r.how) {
                        self.notify("There are no colours to keep to");
                    } else if many > most {
                        self.notify(format!("Only the first {most} of its {many} colours were taken: an image keeps to no more"));
                    }
                    return;
                }
                if colours.is_empty() || !d.reduce_colours(&colours, r.how, r.everywhere) {
                    self.notify("That changed nothing");
                }
            }
            Some(false) => r.restore(d),
            None => {
                r.follow(ctx, d, &want);
                self.dialogs.reduce = Some(r);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn painted() -> Document {
        let mut d = Document::new(1, "t", 200, 90, Some(Rgba::WHITE));
        for x in 0..200 {
            (0..90).for_each(|y| d.target_mut().put(x, y, [(x * 300) as u16, (y * 700) as u16, 9000, 65535]));
        }
        d
    }

    /// Ask until it shows.
    fn shows(r: &mut ReduceDialog, d: &mut Document, want: &Want) {
        let ctx = egui::Context::default();
        while r.shown.as_ref() != Some(want) {
            r.follow(&ctx, d, want);
            std::thread::yield_now();
        }
    }

    #[test]
    fn what_shows_is_what_comes_of_it_and_goes_again() {
        let mut d = painted();
        let was = d.target().clone();
        let mut r = ReduceDialog::new(&d, false);
        for (count, everywhere) in [(5, true), (12, false)] {
            let want = Want { how: Reduce::Diffuse, colours: None, count, everywhere };
            shows(&mut r, &mut d, &want);
            let shown = d.target().clone();
            assert!(!shown.same_as(&was));
            r.restore(&mut d);
            assert!(d.target().same_as(&was));
            let mut other = painted();
            let colours = r.colours(&other, &want);
            assert_eq!(colours.len(), count);
            other.reduce_colours(&colours, want.how, everywhere);
            assert!(other.target().same_as(&shown));
        }
    }
}
