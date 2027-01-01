//! Where the colours of another picture come from: the images that are open,
//! reference images, and files.

use super::App;
use super::dialogs::PathPurpose;
use crate::colorspace::ColorSpace;
use crate::composite::flatten_to_layer;
use crate::document::DocId;
use crate::filters::Effect;
use crate::io;
use crate::likeness::Cast;
use crate::tiles::TileLayer;
use eframe::egui;
use std::path::Path;

pub(super) enum Picture {
    Image(DocId),
    Reference(usize),
}

impl App {
    /// Every picture there is to take colours from, with its name.
    pub(super) fn pictures(&self) -> Vec<(Picture, String)> {
        let images = self.docs.iter().map(|e| (Picture::Image(e.doc.id), e.doc.name.clone()));
        let references = self.references.iter().enumerate().map(|(i, r)| (Picture::Reference(i), format!("{} (reference)", r.name())));
        images.chain(references).collect()
    }

    /// Of one of them by number, or past the last of one in a file.
    pub(super) fn take_colours(&mut self, ctx: &egui::Context, i: usize) {
        let Some((picture, name)) = self.pictures().into_iter().nth(i) else {
            self.ask_file(ctx, PathPurpose::Likeness);
            return;
        };
        let (flat, space) = match picture {
            Picture::Image(id) => {
                let Some(di) = self.doc_index(id) else { return };
                let doc = &self.docs[di].doc;
                // The one being worked on may be showing what comes of it.
                let as_it_was = self.dialogs.effect.as_ref().and_then(|d| d.without(doc));
                (flatten_to_layer(as_it_was.as_ref().unwrap_or(doc).source()), doc.state.space.clone())
            }
            Picture::Reference(r) => (self.references[r].layer(), ColorSpace::srgb()),
        };
        self.like(&name, &flat, &space);
    }

    pub(super) fn colours_from_file(&mut self, path: &Path) {
        match io::load(path, 0) {
            Ok(doc) => self.like(&doc.name, &flatten_to_layer(doc.source()), &doc.state.space),
            Err(e) => self.dialogs.error = Some(format!("Could not open {}:\n{e}", path.display())),
        }
    }

    /// Have the effect being set up, or else the active adjustment, go by
    /// this picture.
    fn like(&mut self, name: &str, flat: &TileLayer, own: &ColorSpace) {
        let id = self.dialogs.effect.as_ref().map(|d| d.doc()).or_else(|| self.active_doc().map(|d| d.id));
        let Some(di) = id.and_then(|id| self.doc_index(id)) else { return };
        let doc = &mut self.docs[di].doc;
        let Some(to) = Cast::of(flat, None, own, &doc.state.space) else {
            self.notify("There is nothing in that picture");
            return;
        };
        if let Some(d) = &mut self.dialogs.effect {
            if let Effect::Likeness(like) = d.effect_mut() {
                (like.like, like.to) = (name.to_owned(), Some(to));
            }
            return;
        }
        let Some(Effect::Likeness(mut like)) = doc.active_layer().adjust.clone() else { return };
        (like.like, like.to, like.from) = (name.to_owned(), Some(to), doc.cast_below());
        doc.set_adjustment(Effect::Likeness(like));
    }
}
