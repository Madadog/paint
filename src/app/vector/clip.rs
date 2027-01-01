//! Shapes on the clipboard, and pictures from elsewhere that shapes are
//! filled with.
//!
//! Shapes are put on the system's clipboard as the text of a drawing, which
//! other programs can use; Specks' own are kept beside it as they are, and
//! taken instead while that text is still what the clipboard holds.

use super::wash::on_line;
use super::*;
use crate::brush::own::Picture;
use crate::colorspace::ColorSpace;
use crate::document::Clip;
use crate::tiles::IRect;
use crate::tools::ToolTab;
use crate::vector::{Paint, Pattern, Swatch};
use std::path::Path as FilePath;

/// Shapes that were copied here.
#[derive(Default)]
pub struct CopiedShapes {
    /// As the system's clipboard has them.
    text: String,
    shapes: Vector,
    /// How large the image was that they come from.
    size: [i32; 2],
    /// The image they were pasted into last, or come from, and how many of
    /// them lie there in one place already.
    times: (DocId, u32),
}

/// What was pasted, when it is not the picture another program copied.
pub enum Delivered {
    Shapes(Vector, [i32; 2]),
    Paint(Clip),
}

/// A drawing as text: its shapes, or if it has none, what it looks like.
fn drawing(text: &str) -> Option<Delivered> {
    let text = text.trim_start();
    if !(text.starts_with("<svg") || text.starts_with("<?xml") || text.starts_with("<!--")) || !text.contains("<svg") {
        return None;
    }
    let (doc, _) = crate::svg::read(text, "", 0, &crate::io::decode_picture).ok()?;
    let mut shapes = Vector::default();
    for vector in doc.state.layers.iter().filter(|l| l.visible).filter_map(|l| l.vector.as_ref()) {
        shapes.take_in(vector, &Affine::IDENTITY);
    }
    if !shapes.objects.is_empty() {
        return Some(Delivered::Shapes(shapes, [doc.width(), doc.height()]));
    }
    let pixels = crate::composite::flatten_to_layer(doc.source());
    Some(Delivered::Paint(Clip { pixels, origin: [-1, -1], space: ColorSpace::srgb() }))
}

impl App {
    /// Copy the picked shapes, if these tools are in hand and there are any.
    pub(in crate::app) fn copy_shapes(&mut self, ctx: &egui::Context, cut: bool) -> bool {
        if !matches!(self.tools.tool, Tool::Arrange | Tool::Nodes) {
            return false;
        }
        let picks = self.picks();
        let Some(p) = self.picked else { return false };
        let Some(di) = self.doc_index(p.doc) else { return false };
        let d = &self.docs[di].doc;
        let Some(vector) = d.vector_of(p.layer) else { return false };
        let shapes = vector.only(&picks);
        let size = [d.width(), d.height()];
        let text = crate::svg::write_shapes(&shapes, size[0], size[1]);
        ctx.copy_text(text.clone());
        let n = picks.len();
        self.copied_shapes = Some(CopiedShapes { text, shapes, size, times: (p.doc, !cut as u32) });
        self.clipboard = None;
        if cut {
            self.vector_ask(Ask::Delete);
        }
        let what = if n == 1 { "the shape".to_owned() } else { format!("{n} shapes") };
        self.notify(format!("{} {what}", if cut { "Cut" } else { "Copied" }));
        true
    }

    /// Paste shapes, if that is what there is: `text` is what the system's
    /// clipboard holds, if it is text. Gives back a drawing that has none.
    pub(in crate::app) fn paste_shapes(&mut self, text: Option<String>) -> Result<(), Option<Clip>> {
        let ours = self.copied_shapes.as_ref().filter(|c| text.as_ref().is_none_or(|t| *t == c.text));
        let (shapes, size, times) = match ours {
            Some(c) => (c.shapes.clone(), c.size, Some(c.times)),
            None => match text.as_deref().and_then(drawing) {
                Some(Delivered::Shapes(shapes, size)) => (shapes, size, None),
                Some(Delivered::Paint(clip)) => return Err(Some(clip)),
                None => return Err(None),
            },
        };
        if self.active_doc().is_none() {
            self.new_document(size[0], size[1], None);
        }
        let Some(di) = self.active_doc_index() else { return Ok(()) };
        if !self.can_draw_shapes(di) {
            return Ok(());
        }
        let d = &mut self.docs[di].doc;
        let doc = d.id;
        // Aside from those that are there already; into another image where
        // they were in theirs, or in its middle if that is beyond its edge.
        let before = times.filter(|(from, _)| *from == doc).map_or(0, |(_, n)| n);
        let mut by = Vec2::splat(12.0 * before as f32);
        let bounds = shapes.objects.iter().filter_map(|o| shapes.bounds(o));
        let around = bounds.reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
        if let Some([x0, y0, x1, y1]) = around {
            let (w, h) = (d.width() as f32, d.height() as f32);
            if x0 + by.x > w - 1.0 || y0 + by.y > h - 1.0 || x1 + by.x < 1.0 || y1 + by.y < 1.0 {
                by = (vec2(w - x0 - x1, h - y0 - y1) * 0.5).round();
            }
        }
        d.checkpoint("Paste shapes");
        let middle = around.map_or(Vec2::ZERO, |[x0, y0, x1, y1]| vec2(x0 + x1, y0 + y1) * 0.5 + by);
        let layer = shape_layer(d, middle);
        let mut vector = d.vector_of(layer).map(|v| (**v).clone()).unwrap_or_default();
        let ids = vector.take_in(&shapes, &Affine::translate(by));
        d.set_vector(layer, vector);
        if times.is_some()
            && let Some(copied) = &mut self.copied_shapes
        {
            copied.times = (doc, before + 1);
        }
        self.pick_all(doc, layer, ids);
        self.tools.tool = Tool::Arrange;
        self.ui.tool_tab = ToolTab::Vector;
        Ok(())
    }

    // ------------------------------------------------- repeating pictures

    fn use_pattern(&mut self, picture: Result<Picture, String>) {
        self.dialogs.effects.awaits = None;
        let made = picture.and_then(|p| Swatch::of(&p));
        let swatch = match made {
            Ok(swatch) => Arc::new(swatch),
            Err(e) => return self.notify(format!("No pattern: {e}")),
        };
        let (Some(p), picks) = (self.picked, self.picks()) else { return };
        let Some(di) = self.doc_index(p.doc) else { return };
        self.docs[di].doc.edit_vector(p.layer, "Pattern", |v| {
            for id in &picks {
                let Some(o) = v.get(*id) else { continue };
                // Pixel for pixel on the image, from the shape's corner.
                let matrix = v.host(o).map_or(o.matrix, |(host, ..)| host.matrix);
                let Some(back) = matrix.inverse() else { continue };
                let [x, y, ..] = v.bounds(o).unwrap_or_default();
                let map = Affine::translate(vec2(x, y).round()).then(&back);
                let Some(o) = v.get_mut(*id) else { continue };
                let slot = if on_line(&o.style) { &mut o.style.stroke } else { &mut o.style.fill };
                *slot = Some(Paint::Pattern(Pattern::new(swatch.clone(), map)));
            }
        });
    }

    /// What was copied, as a picture to repeat.
    pub(in crate::app) fn picture_copied(&self) -> Option<Picture> {
        let clip = self.clipboard.as_ref()?;
        let (w, h) = (clip.pixels.width(), clip.pixels.height());
        let rgba = match clip.space.to_srgb() {
            Some(convert) => convert.layer(&clip.pixels).to_rgba8(),
            None => clip.pixels.to_rgba8(),
        };
        let px = rgba.chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]]).collect();
        Some(Picture { w: w as usize, h: h as usize, px })
    }

    pub(in crate::app) fn picture_selected(&self) -> Option<Picture> {
        let d = self.active_doc()?;
        let area = d.selection().map(|s| s.bounds()).filter(|b: &IRect| !b.is_empty())?;
        Some(Picture::part_of(d, area))
    }

    pub(super) fn pattern_from_copied(&mut self) {
        if let Some(picture) = self.picture_copied() {
            self.use_pattern(Ok(picture));
        }
    }

    pub(super) fn pattern_from_selection(&mut self) {
        if let Some(picture) = self.picture_selected() {
            self.use_pattern(Ok(picture));
        }
    }

    pub(in crate::app) fn pattern_from_file(&mut self, path: &FilePath) {
        let picture = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pat")) {
            std::fs::read(path).map_err(|e| e.to_string()).and_then(|b| crate::gimp::read_pat(&b)).map(|(_, p)| p)
        } else {
            crate::io::load_noted(path, 0).map(|(d, _)| Picture::of(&d))
        };
        match picture {
            Ok(picture) if self.dialogs.effects.awaits.is_some() => self.effect_pattern(picture),
            Ok(picture) => self.use_pattern(Ok(picture)),
            Err(e) => self.dialogs.error = Some(format!("Could not make a pattern of {}:\n{e}.", path.display())),
        }
    }

    /// Ctrl+G and its like, for the shapes that are picked. False if it is
    /// the layers that are meant.
    pub(in crate::app) fn group_shapes(&mut self, group: bool) -> bool {
        if self.tools.tool != Tool::Arrange || self.picked.is_none() {
            return false;
        }
        let picks = self.picks();
        let Some((_, v, _)) = self.active_doc().and_then(|d| picked_object(self.picked, d)) else { return false };
        if group && v.can_group(&picks) {
            self.vector_ask(Ask::Group);
        } else if !group && v.can_ungroup(&picks) {
            self.vector_ask(Ask::Ungroup);
        } else {
            self.notify(match group {
                true => "Pick two shapes or more to group them. Layer ▸ Group Layer is for layers.",
                false => "These shapes are in no group. Layer ▸ Ungroup is for layers.",
            });
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drawing_on_the_clipboard_is_known_for_one() {
        let of = |body: &str| format!("  <svg xmlns='http://www.w3.org/2000/svg' width='40' height='30'>{body}</svg>");
        let Some(Delivered::Shapes(v, size)) = drawing(&of("<rect width='10' height='5'/><circle r='3'/>")) else { panic!() };
        assert_eq!((v.objects.len(), size), (2, [40, 30]));
        assert!(drawing("words about <svg>").is_none() && drawing(&of("")).is_none() && drawing("<svg").is_none());
    }
}
