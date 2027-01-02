//! An image as programs can have it whose layers can do less: layer effects
//! are part of the paint, what is clipped to a layer is in a group with it and
//! seen only where there is something below it, and adjustments have become the
//! colours that they make.

use crate::blend::BlendMode;
use crate::color::{PX_ZERO, f_to_px};
use crate::composite::{Source, flatten_rows, flatten_to_layer};
use crate::document::{DocState, Group, Layer};
use crate::filters::place_in;
use crate::live::Live;
use crate::looks::Style;
use crate::rows::{Row, flat, nested};
use crate::tiles::{TILE_SHIFT, TileLayer};
use std::collections::BTreeSet;

/// What can stay as it is.
pub struct Keep<'a> {
    pub adjust: &'a dyn Fn(&Layer) -> bool,
    pub live: &'a dyn Fn(&Live) -> bool,
    /// The effects of a layer that has nothing clipped to it.
    pub style: &'a dyn Fn(&Style) -> bool,
}

impl Keep<'_> {
    pub const NOTHING: Keep<'static> = Keep { adjust: &|_| false, live: &|_| false, style: &|_| false };
}

pub type Notes = BTreeSet<&'static str>;

/// The rows of an image, bottom to top, and what became of some of them.
pub fn rows(st: &DocState, keep: &Keep) -> (Vec<Row<()>>, Notes) {
    let mut notes = Notes::new();
    let (st, had) = st.without_live_but(keep.live);
    if had {
        notes.insert("filters on layers went as part of their paint");
    }
    let rows = Plainer { st: &st, keep, notes: &mut notes }.rows(nested(st.layers.clone()));
    (rows, notes)
}

struct Plainer<'a> {
    st: &'a DocState,
    keep: &'a Keep<'a>,
    notes: &'a mut Notes,
}

impl Plainer<'_> {
    fn rows(&mut self, rows: Vec<Row<()>>) -> Vec<Row<()>> {
        let mut out = Vec::new();
        let mut rows = rows.into_iter().filter(|r| r.layer.quick.is_none()).peekable();
        while let Some(base) = rows.next() {
            let mut clipped = Vec::new();
            while base.layer.can_be_clip_base()
                && let Some(next) = rows.next_if(|r| r.layer.clip)
            {
                clipped.push(next);
            }
            out.push(self.run(base, clipped));
        }
        out
    }

    /// A row with those that are clipped to it.
    fn run(&mut self, base: Row<()>, clipped: Vec<Row<()>>) -> Row<()> {
        let stays = clipped.is_empty() && base.layer.style.as_ref().is_some_and(|s| (self.keep.style)(s));
        if stays {
            let style = base.layer.style.clone();
            let mut row = self.one(base);
            row.layer.style = style;
            return row;
        }
        if base.layer.style_on().is_some() {
            self.notes.insert("layer effects went as part of the paint");
            let pixels = self.alone(&base, &clipped);
            return Row::new(painted(base.layer, pixels), Vec::new());
        }
        if base.layer.adjust.is_some() {
            return self.adjustment(base, |p, i| p.below(i));
        }
        if clipped.is_empty() {
            return self.one(base);
        }
        let whole = base.layer.clone();
        let mut inside = Vec::new();
        for (i, row) in clipped.iter().cloned().enumerate() {
            let mut row = match row.layer.adjust {
                Some(_) => self.adjustment(row, |p, _| p.alone(&base, &clipped[..i])),
                None if row.layer.style_on().is_some() => self.run(row, Vec::new()),
                None => self.one(row),
            };
            row.inherits = true;
            row.layer.clip = false;
            if let Some(group) = &mut row.layer.group {
                group.isolate = true;
            }
            inside.push(row);
        }
        let mut below = self.one(base);
        (below.layer.opacity, below.layer.blend, below.layer.visible) = (1.0, BlendMode::Normal, true);
        inside.insert(0, below);
        let (w, h) = (self.st.width, self.st.height);
        let group = Layer {
            id: u64::MAX - whole.id,
            group: Some(Group { isolate: true, folded: false }),
            mask: None,
            live: None,
            ..painted(whole, TileLayer::new(w, h))
        };
        Row::new(group, inside)
    }

    /// A row by itself that has no effects.
    fn one(&mut self, mut row: Row<()>) -> Row<()> {
        row.layer.style = None;
        row.layer.clip = false;
        row.inside = self.rows(std::mem::take(&mut row.inside));
        row
    }

    /// An adjustment as the colours that it makes of what is below it, seen
    /// wherever there is something, if it cannot stay itself.
    fn adjustment(&mut self, mut row: Row<()>, below: impl Fn(&Self, u64) -> TileLayer) -> Row<()> {
        row.layer.clip = false;
        let Some(effect) = row.layer.adjust.clone() else { return row };
        if (self.keep.adjust)(&row.layer) {
            return row;
        }
        self.notes.insert("adjustment layers went as the colours that they make of what is below them now");
        let mut pixels = TileLayer::new(self.st.width, self.st.height);
        let mut thin = false;
        if let Some(change) = effect.change(&self.st.space) {
            pixels = below(self, row.layer.id);
            let all = pixels.bounds();
            pixels.for_each_tile_mut(all, |tile, r| {
                let (tx, ty) = (r.x0 >> TILE_SHIFT, r.y0 >> TILE_SHIFT);
                for (i, p) in tile.iter_mut().enumerate() {
                    if p[3] == 0 {
                        *p = PX_ZERO;
                        continue;
                    }
                    thin |= p[3] != 65535;
                    let a = p[3] as f32;
                    let [r, g, b] = change.of([p[0] as f32 / a, p[1] as f32 / a, p[2] as f32 / a], place_in(tx, ty, i));
                    *p = f_to_px([r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0), 1.0]);
                }
            });
            pixels.compact(all);
        }
        row.layer = painted(row.layer, pixels);
        // Over what is solid or not there at all it is as it is.
        row.inherits = thin;
        row
    }

    /// What a row and some of those clipped to it come to, by themselves.
    fn alone(&self, base: &Row<()>, clipped: &[Row<()>]) -> TileLayer {
        let mut all = vec![base.clone()];
        all.extend(clipped.iter().cloned());
        let layer = &mut all[0].layer;
        (layer.opacity, layer.blend, layer.visible, layer.clip) = (1.0, BlendMode::Normal, true, false);
        let mut layers = Vec::new();
        flat(&all, 0, &mut layers);
        flatten_to_layer(Source { state: &DocState { layers, active: 0, ..self.st.clone() }, overlay: None })
    }

    /// All that an adjustment has below it to change, which ends where a group
    /// is laid down as one picture.
    fn below(&self, id: u64) -> TileLayer {
        let st = self.st;
        let Some(at) = st.layers.iter().position(|l| l.id == id) else { return TileLayer::new(st.width, st.height) };
        let whole = |g: &usize| {
            let layer = &st.layers[*g];
            let has_clipped = layer.can_be_clip_base() && st.layers.get(g + 1).is_some_and(|l| l.depth == layer.depth && l.clip);
            layer.isolated() || layer.clip || layer.style_on().is_some() || has_clipped
        };
        let holder = st.groups_over(at).find(whole);
        let (from, to) = holder.map_or((0, st.layers.len()), |g| (st.unit_start(g), g));
        let over: Vec<usize> = st.groups_over(at).collect();
        let mut state = st.clone();
        for (i, layer) in state.layers.iter_mut().enumerate().skip(at) {
            layer.visible = over.contains(&i);
        }
        flatten_rows(Source { state: &state, overlay: None }, from, to)
    }
}

/// A layer that is paint and no more.
fn painted(layer: Layer, pixels: TileLayer) -> Layer {
    Layer {
        pixels,
        group: None,
        adjust: None,
        vector: None,
        map: None,
        style: None,
        live: None,
        clip: false,
        mask: mask_of(&layer),
        ..layer
    }
}

/// Its mask, unless that has been worked into the paint.
fn mask_of(layer: &Layer) -> Option<crate::document::LayerMask> {
    layer.mask.clone().filter(|_| layer.style_on().is_none())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::color::Rgba;
    use crate::document::Document;
    use crate::filters::Effect;
    use crate::live::LiveFilter;
    use crate::looks::{Look, LookKind};
    use crate::tiles::IRect;

    /// An image in which there is some of everything.
    pub(crate) fn busy() -> Document {
        let mut d = Document::new(1, "busy", 200, 150, None);
        let put = |d: &mut Document, name: &str, r: [i32; 4], c: Rgba| {
            d.add_layer();
            let l = d.active_layer_mut();
            l.name = name.to_owned();
            l.pixels.fill_rect(IRect::new(r[0], r[1], r[2], r[3]), c.to_px());
            d.state.active
        };
        d.active_layer_mut().pixels.fill_rect(IRect::new(0, 0, 200, 150), Rgba::rgb(0.2, 0.5, 0.7).to_px());
        put(&mut d, "base", [20, 20, 120, 120], Rgba::rgb(0.9, 0.3, 0.2));
        let a = put(&mut d, "on it", [60, 10, 180, 60], Rgba { r: 0.1, g: 0.8, b: 0.3, a: 0.7 });
        d.state.layers[a].clip = true;
        d.state.layers[a].blend = BlendMode::Screen;
        d.state.layers[a - 1].opacity = 0.7;
        d.state.layers[a - 1].blend = BlendMode::Multiply;
        d.add_adjustment(Effect::Invert);
        let b = d.state.active;
        d.state.layers[b].clip = true;
        d.state.layers[b].opacity = 0.6;
        put(&mut d, "with a shadow", [130, 30, 170, 130], Rgba::rgb(0.5, 0.5, 0.1));
        d.set_style(Style { looks: vec![Look::new(LookKind::Shadow)], ..Style::default() });
        d.add_adjustment(Effect::Posterize { levels: 4 });
        let c = put(&mut d, "filtered", [10, 90, 90, 140], Rgba { r: 0.3, g: 0.2, b: 0.9, a: 0.9 });
        d.set_live(vec![LiveFilter::new(Effect::Blur { radius: 3.0 })]);
        // Two rows in a group that lets the adjustment in it through.
        put(&mut d, "in a group", [100, 80, 190, 145], Rgba { r: 0.9, g: 0.9, b: 0.2, a: 0.6 });
        d.add_adjustment(Effect::Invert);
        let top = d.state.active;
        for layer in &mut d.state.layers[c..=top] {
            layer.depth = 1;
        }
        let mut group = d.state.layers[c].clone();
        (group.id, group.depth, group.live, group.name) = (999, 0, None, "Group".to_owned());
        group.group = Some(Group { isolate: false, folded: false });
        group.pixels = TileLayer::new(200, 150);
        d.state.layers.push(group);
        d.state.active = top + 1;
        d
    }

    #[test]
    fn plainer_rows_look_the_same() {
        let d = busy();
        let (rows, notes) = rows(&d.state, &Keep::NOTHING);
        assert_eq!(notes.len(), 3);
        fn plain(rows: &[Row<()>]) -> bool {
            rows.iter().all(|r| r.layer.style.is_none() && r.layer.adjust.is_none() && !r.layer.clip && plain(&r.inside))
        }
        assert!(plain(&rows));
        let mut back = Document::empty(2, "back", 200, 150);
        let rows = crate::rows::clipped(rows, 0, &mut back);
        crate::rows::lay(&mut back, rows, 0);
        let (one, other) = (flatten_to_layer(d.source()), flatten_to_layer(back.source()));
        for (x, y) in (0..150).flat_map(|y| (0..200).map(move |x| (x, y))) {
            let (a, b) = (one.get(x, y), other.get(x, y));
            assert!((0..4).all(|c| a[c].abs_diff(b[c]) < 300), "{x} {y}: {a:?} {b:?}");
        }
    }
}
