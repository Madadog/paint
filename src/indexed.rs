//! Images that keep to a palette of their own.
//!
//! Such an image has up to 256 colours, and every pixel of its layers and
//! tiles is exactly one of them or wholly clear. Whatever paints on it, the
//! outcome is brought to the nearest of them. So a colour can be changed in
//! the palette and changes wherever it was used, and a palette can come in
//! several *variants*, one showing at a time: day and night, or the players
//! of a game.
//!
//! No numbers are kept beside the pixels. A pixel's exact value says which
//! colour it is: where a variant has the same colour twice, the second is a
//! hair off ([`Indexed::inks`]), by less than any screen or 8-bit file shows.

use crate::color::{PX_ZERO, Px, Rgba, px_to_f};
use crate::colorspace::ColorSpace;
use crate::document::{DocState, Document};
use crate::palette::Palette;
use crate::pixel::{self, Reduce};
use crate::tiles::{IRect, TileLayer, tile_index};
use std::collections::HashMap;
use std::sync::Arc;

/// The most colours an image's palette can have: as many as files with
/// palettes hold.
pub const MOST: usize = 256;

/// The palette of an image that keeps to one.
#[derive(Clone, Debug, PartialEq)]
pub struct Indexed {
    /// Other versions of the same palette. All are as long as each other,
    /// and there is always one.
    pub variants: Vec<Palette>,
    pub current: usize,
}

impl Indexed {
    /// One variant of these colours, as many as there is room for.
    pub fn new(name: &str, colours: &[Rgba]) -> Indexed {
        let colors = colours.iter().take(MOST).map(|c| Rgba { a: 1.0, ..*c }).collect();
        Indexed { variants: vec![Palette { name: name.to_owned(), colors }], current: 0 }
    }

    /// Put right what a file may have got wrong; `None` if there is nothing
    /// to keep to.
    pub fn checked(mut self) -> Option<Indexed> {
        let count = self.variants.iter().map(|v| v.colors.len()).max()?.min(MOST);
        if count == 0 {
            return None;
        }
        for v in &mut self.variants {
            v.colors.resize(count, Rgba::BLACK);
        }
        self.current = self.current.min(self.variants.len() - 1);
        Some(self)
    }

    /// The colours showing, in sRGB.
    pub fn colours(&self) -> &[Rgba] {
        &self.variants[self.current].colors
    }

    /// Whether two of the colours showing look the same.
    pub fn has_twins(&self) -> bool {
        let mut seen = std::collections::HashSet::new();
        !self.colours().iter().all(|c| seen.insert(c.to_rgb8()))
    }

    /// The pixel that stands for each colour. No two are the same.
    pub fn inks(&self, space: &ColorSpace) -> Vec<Px> {
        let mut out: Vec<Px> = Vec::new();
        for c in self.colours() {
            let plain = pixel::ink(space, *c);
            let mut p = plain;
            let mut step = 0;
            while out.contains(&p) {
                // Blue first: the eye is least good at it.
                let (channel, by) = (2 - step as usize % 3, step / 3 + 1);
                p = plain;
                p[channel] = if p[channel] < 32768 { p[channel] + by } else { p[channel] - by };
                step += 1;
            }
            out.push(p);
        }
        out
    }

    /// The colours as the pixels have them, in sRGB: painting with one of
    /// these paints with that place of the palette, even if it has a twin.
    pub fn exact(&self, space: &ColorSpace) -> Vec<Rgba> {
        self.inks(space).iter().map(|p| space.color_to_srgb(Rgba::from_premul(px_to_f(*p)))).collect()
    }

    fn all(&mut self, mut f: impl FnMut(&mut Vec<Rgba>)) {
        self.variants.iter_mut().for_each(|v| f(&mut v.colors));
    }
}

/// Finds the palette's pixel for any other.
struct Snap {
    space: ColorSpace,
    inks: Vec<Px>,
    labs: Vec<[f32; 3]>,
    known: HashMap<Px, Px>,
}

fn lab(space: &ColorSpace, p: Px) -> [f32; 3] {
    let c = space.color_to_srgb(Rgba::from_premul(px_to_f(p)));
    pixel::lab([c.r.clamp(0.0, 1.0), c.g.clamp(0.0, 1.0), c.b.clamp(0.0, 1.0)])
}

impl Snap {
    fn new(indexed: &Indexed, space: &ColorSpace) -> Snap {
        let inks = indexed.inks(space);
        let labs = inks.iter().map(|p| lab(space, *p)).collect();
        let known = inks.iter().map(|p| (*p, *p)).chain([(PX_ZERO, PX_ZERO)]).collect();
        Snap { space: space.clone(), inks, labs, known }
    }

    fn of(&mut self, p: Px) -> Px {
        if let Some(q) = self.known.get(&p) {
            return *q;
        }
        let q = if p[3] < 32768 {
            PX_ZERO
        } else {
            let want = lab(&self.space, p);
            let far = |l: &[f32; 3]| (0..3).map(|i| (l[i] - want[i]).powi(2)).sum::<f32>();
            let best = (0..self.inks.len()).min_by(|a, b| far(&self.labs[*a]).total_cmp(&far(&self.labs[*b])));
            best.map_or(PX_ZERO, |i| self.inks[i])
        };
        // Photographs have no end of colours.
        if self.known.len() < 1 << 20 {
            self.known.insert(p, q);
        }
        q
    }

    /// Change the pixels in a rectangle that are none of the palette's.
    fn layer(&mut self, layer: &mut TileLayer, rect: IRect) -> bool {
        remap(layer, rect, |p| self.of(p))
    }
}

/// Put every pixel of a rectangle through `f`. Tiles that stay as they are
/// stay shared with wherever else they are.
fn remap(layer: &mut TileLayer, rect: IRect, mut f: impl FnMut(Px) -> Px) -> bool {
    let mut changed = Vec::new();
    layer.for_each_tile(rect, |t, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let p = t[tile_index(x, y)];
                let q = f(p);
                if q != p {
                    changed.push((x, y, q));
                }
            }
        }
    });
    for &(x, y, q) in &changed {
        layer.put(x, y, q);
    }
    if !changed.is_empty() {
        layer.compact(rect);
    }
    !changed.is_empty()
}

impl DocState {
    /// Whether the files of the image need more than 8 bits to a channel
    /// for its palette's sake.
    pub fn has_twin_colours(&self) -> bool {
        self.indexed.as_ref().is_some_and(|i| i.has_twins())
    }
}

impl Document {
    /// Bring what was painted on a layer, inside `rect`, to the image's
    /// palette if it keeps to one.
    pub(crate) fn keep_to_palette(&mut self, index: usize, rect: IRect) {
        let Some(indexed) = self.state.indexed.clone() else { return };
        let space = self.state.space.clone();
        let Some(layer) = self.state.layers.get_mut(index).filter(|l| l.has_paint() && l.vector.is_none()) else { return };
        if Snap::new(&indexed, &space).layer(&mut layer.pixels, rect) {
            self.damage(rect);
        }
    }

    /// The same for the whole image: every layer, frame and tile. Called
    /// after what changes more than one layer's paint.
    pub(crate) fn keep_all_to_palette(&mut self) {
        let Some(indexed) = self.state.indexed.clone() else { return };
        let mut snap = Snap::new(&indexed, &self.state.space);
        self.change_every_picture(|layer| {
            let all = layer.bounds();
            snap.layer(layer, all);
        });
    }

    /// Put every picture of paint and every tile through `f`.
    fn change_every_picture(&mut self, mut f: impl FnMut(&mut TileLayer)) {
        let f = std::cell::RefCell::new(&mut f);
        let mut changed = self.change_tiles(|t| {
            let mut t = t.clone();
            (f.borrow_mut())(&mut t);
            t
        });
        let frame = self.state.frame;
        for layer in self.state.layers.iter_mut().filter(|l| l.has_paint() && l.vector.is_none() && l.map.is_none()) {
            layer.each_cel(frame, |cel| {
                let before = cel.pixels.clone();
                (f.borrow_mut())(&mut cel.pixels);
                changed |= !before.diff_rect(&cel.pixels).is_empty();
            });
        }
        if changed {
            self.damage_all();
        }
    }

    /// Have the image keep to these colours from now on, and bring it to
    /// them.
    pub fn index_colours(&mut self, name: &str, colours: &[Rgba], how: Reduce) -> bool {
        let Some(indexed) = Indexed::new(name, colours).checked() else { return false };
        self.checkpoint("Keep to a palette");
        self.reduce_every_picture(indexed.colours(), how, None);
        self.state.indexed = Some(Arc::new(indexed));
        // For colours with twins.
        self.keep_all_to_palette();
        self.damage_all();
        true
    }

    /// Let the image have any colours again.
    pub fn free_colours(&mut self) -> bool {
        if self.state.indexed.is_none() {
            return false;
        }
        self.checkpoint("Free the colours");
        self.state.indexed = None;
        true
    }

    /// Change the palette, and with it everything painted in its colours.
    /// `places` says where each colour went, or `None` for one that is gone,
    /// whose pixels get the nearest that is left.
    fn edit_palette(&mut self, change: impl FnOnce(&mut Indexed), places: impl Fn(usize) -> Option<usize>) {
        let Some(old) = self.state.indexed.clone() else { return };
        let mut new = Indexed::clone(&old);
        change(&mut new);
        let Some(new) = new.checked() else { return };
        let (before, after) = (old.inks(&self.state.space), new.inks(&self.state.space));
        let moved: HashMap<Px, Px> =
            before.iter().enumerate().filter_map(|(i, p)| Some((*p, *after.get(places(i)?)?))).filter(|(a, b)| a != b).collect();
        let lost = (0..before.len()).any(|i| places(i).is_none());
        self.state.indexed = Some(Arc::new(new));
        if !moved.is_empty() {
            self.change_every_picture(|layer| {
                let all = layer.bounds();
                remap(layer, all, |p| moved.get(&p).copied().unwrap_or(p));
            });
        }
        if lost {
            self.keep_all_to_palette();
        }
    }

    /// Make a colour of the palette another. Changes that follow on each
    /// other, as from a slider, are one step.
    pub fn set_palette_colour(&mut self, place: usize, colour: Rgba) -> bool {
        let Some(old) = self.state.indexed.as_ref().and_then(|i| i.colours().get(place).copied()) else { return false };
        let colour = Rgba { a: 1.0, ..colour };
        if old == colour {
            return false;
        }
        self.checkpoint_coalesced("Change a palette colour", 0x9a1e_0000 + place as u64);
        self.edit_palette(
            |i| {
                let current = i.current;
                i.variants[current].colors[place] = colour;
            },
            Some,
        );
        true
    }

    /// Add a colour at the end of every variant. Gives its place.
    pub fn add_palette_colour(&mut self, colour: Rgba) -> Option<usize> {
        let count = self.state.indexed.as_ref()?.colours().len();
        if count >= MOST {
            return None;
        }
        self.checkpoint("Add a palette colour");
        self.edit_palette(|i| i.all(|c| c.push(Rgba { a: 1.0, ..colour })), Some);
        Some(count)
    }

    /// Take a colour out of every variant.
    pub fn remove_palette_colour(&mut self, place: usize) -> bool {
        if self.state.indexed.as_ref().is_none_or(|i| i.colours().len() < 2 || place >= i.colours().len()) {
            return false;
        }
        self.checkpoint("Remove a palette colour");
        self.edit_palette(
            |i| {
                i.all(|c| {
                    c.remove(place);
                })
            },
            |i| (i != place).then(|| if i > place { i - 1 } else { i }),
        );
        true
    }

    /// Show the image in another variant of its palette.
    pub fn show_variant(&mut self, which: usize) -> bool {
        if self.state.indexed.as_ref().is_none_or(|i| which >= i.variants.len() || which == i.current) {
            return false;
        }
        self.checkpoint("Swap the palette");
        self.edit_palette(|i| i.current = which, Some);
        true
    }

    /// Add a variant and show it: one with these colours, each in place of
    /// the one where it stands, or else a copy of what is showing.
    pub fn add_variant(&mut self, name: &str, colours: Option<&[Rgba]>) -> bool {
        let Some(old) = self.state.indexed.clone() else { return false };
        let mut colors = old.colours().to_vec();
        for (to, from) in colors.iter_mut().zip(colours.unwrap_or(&[])) {
            *to = Rgba { a: 1.0, ..*from };
        }
        let taken = |n: &str| old.variants.iter().any(|v| v.name == n);
        let name = (1..).map(|n| if n == 1 { name.to_owned() } else { format!("{name} {n}") }).find(|n| !taken(n)).unwrap();
        self.checkpoint("Add a palette variant");
        self.edit_palette(
            |i| {
                i.variants.push(Palette { name, colors });
                i.current = i.variants.len() - 1;
            },
            Some,
        );
        true
    }

    pub fn rename_variant(&mut self, name: &str) -> bool {
        let Some(old) = self.state.indexed.clone() else { return false };
        if name.trim().is_empty() || old.variants[old.current].name == name.trim() {
            return false;
        }
        self.checkpoint("Rename a palette variant");
        self.edit_palette(
            |i| {
                let current = i.current;
                i.variants[current].name = name.trim().to_owned();
            },
            Some,
        );
        true
    }

    /// Delete the variant that is showing. The one before it shows instead.
    pub fn delete_variant(&mut self) -> bool {
        if self.state.indexed.as_ref().is_none_or(|i| i.variants.len() < 2) {
            return false;
        }
        self.checkpoint("Delete a palette variant");
        self.edit_palette(
            |i| {
                i.variants.remove(i.current);
                i.current = i.current.saturating_sub(1);
            },
            Some,
        );
        true
    }
}

/// A picture as a PNG with a palette, each colour in its own place and, if
/// any pixel is clear, a clear one after the last. `None` if it has other
/// colours or there is no room: then it takes an ordinary file.
pub fn png_with_palette(pixels: &TileLayer, indexed: &Indexed, space: &ColorSpace) -> Option<Vec<u8>> {
    let places: HashMap<Px, u8> = indexed.inks(space).into_iter().enumerate().map(|(i, p)| (p, i as u8)).collect();
    let count = places.len();
    let (w, h) = (pixels.width(), pixels.height());
    let mut out = Vec::with_capacity((w * h) as usize);
    let mut clear = false;
    for y in 0..h {
        for x in 0..w {
            let p = pixels.get(x, y);
            if p[3] == 0 {
                clear = true;
                out.push(count.min(255) as u8);
            } else {
                out.push(*places.get(&p)?);
            }
        }
    }
    if clear && count >= 256 {
        return None;
    }
    let mut colours: Vec<u8> = indexed.colours().iter().flat_map(|c| c.to_rgb8()).collect();
    let mut file = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut file, w as u32, h as u32);
        encoder.set_color(png::ColorType::Indexed);
        encoder.set_depth(png::BitDepth::Eight);
        if clear {
            colours.extend([0; 3]);
            let mut alphas = vec![255; count];
            alphas.push(0);
            encoder.set_trns(alphas);
        }
        encoder.set_palette(colours);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&out).ok()?;
        writer.finish().ok()?;
    }
    Some(file)
}

/// The palette that a PNG file comes with: its colours in order, less the
/// clear ones.
pub fn palette_of_png(path: &std::path::Path) -> Option<Vec<Rgba>> {
    let file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    let reader = png::Decoder::new(file).read_info().ok()?;
    let info = reader.info();
    if info.color_type != png::ColorType::Indexed {
        return None;
    }
    let alphas = info.trns.as_deref().unwrap_or(&[]);
    let colours = info.palette.as_deref()?.as_chunks::<3>().0.iter().enumerate();
    Some(colours.filter(|(i, _)| alphas.get(*i) != Some(&0)).map(|(_, c)| Rgba::from_u8(c[0], c[1], c[2])).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiles::px_to_rgba8;

    fn rgb(hex: &str) -> Rgba {
        Rgba::parse_hex(hex).unwrap()
    }

    /// Four pixels in a row, in an image that keeps to three colours.
    fn image() -> Document {
        let mut d = Document::new(1, "t", 4, 1, None);
        d.target_mut().put(0, 0, rgb("#ff0000").to_px());
        d.target_mut().put(1, 0, rgb("#00ff00").to_px());
        d.target_mut().put(2, 0, rgb("#1010e0").to_px());
        assert!(d.index_colours("Day", &[rgb("#ff0000"), rgb("#00ff00"), rgb("#0000ff")], Reduce::Nearest));
        d
    }

    fn row(d: &Document) -> Vec<String> {
        (0..4).map(|x| px_to_rgba8(d.target().get(x, 0))).map(|p| format!("{:02x}{:02x}{:02x}{:02x}", p[0], p[1], p[2], p[3])).collect()
    }

    #[test]
    fn paint_is_brought_to_the_palette() {
        let mut d = image();
        assert_eq!(row(&d), ["ff0000ff", "00ff00ff", "0000ffff", "00000000"]);
        d.fill_layer(rgb("#d02010"));
        assert_eq!(row(&d), ["ff0000ff"; 4]);
        d.undo();
        d.undo();
        assert!(d.state.indexed.is_none() && row(&d)[2] == "1010e0ff");
    }

    #[test]
    fn a_colour_changes_wherever_it_is_even_beside_its_twin() {
        let mut d = image();
        assert!(d.set_palette_colour(1, rgb("#ff0000")));
        assert_eq!(row(&d), ["ff0000ff", "ff0000ff", "0000ffff", "00000000"]);
        assert!(d.state.indexed.as_ref().unwrap().has_twins());
        // They look the same and are still two colours.
        assert!(d.set_palette_colour(0, rgb("#ffffff")));
        assert_eq!(row(&d), ["ffffffff", "ff0000ff", "0000ffff", "00000000"]);
        // Painting with the exact colour of a twin paints with that twin.
        assert!(d.set_palette_colour(0, rgb("#ff0000")));
        let exact = d.state.indexed.as_ref().unwrap().exact(&d.state.space);
        d.fill_layer(exact[1]);
        d.set_palette_colour(1, rgb("#00ffff"));
        assert_eq!(row(&d), ["00ffffff"; 4]);
    }

    #[test]
    fn variants_swap_and_come_back() {
        let mut d = image();
        assert!(d.add_variant("Night", Some(&[rgb("#200000"), rgb("#200000")])));
        assert_eq!(row(&d), ["200000ff", "200000ff", "0000ffff", "00000000"]);
        assert!(d.show_variant(0));
        assert_eq!(row(&d), ["ff0000ff", "00ff00ff", "0000ffff", "00000000"]);
        // A colour goes from every variant, and its pixels to the nearest.
        assert!(d.remove_palette_colour(0));
        assert_eq!(row(&d)[1], "00ff00ff");
        assert!(d.state.indexed.as_ref().unwrap().variants.iter().all(|v| v.colors.len() == 2));
        assert!(d.show_variant(1) && d.delete_variant() && !d.delete_variant());
        assert_eq!(row(&d)[1], "00ff00ff");
    }

    #[test]
    fn a_png_has_the_palette_in_its_order() {
        let mut d = image();
        d.set_palette_colour(1, rgb("#ff0000"));
        let indexed = d.state.indexed.clone().unwrap();
        let png = png_with_palette(d.target(), &indexed, &d.state.space).unwrap();
        let path = std::env::temp_dir().join(format!("specks-indexed-{}.png", std::process::id()));
        std::fs::write(&path, png).unwrap();
        let colours: Vec<String> = palette_of_png(&path).unwrap().iter().map(|c| c.hex()).collect();
        assert_eq!(colours, ["#ff0000", "#ff0000", "#0000ff"]);
        let mut reader = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&path).unwrap())).read_info().unwrap();
        let mut places = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut places).unwrap();
        assert_eq!(places, [0, 1, 2, 3]);
        let back = crate::io::load(&path, 2).unwrap();
        assert_eq!(row(&back), ["ff0000ff", "ff0000ff", "0000ffff", "00000000"]);
        let _ = std::fs::remove_file(path);
    }
}
