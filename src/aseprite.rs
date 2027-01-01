//! Reading the files of Aseprite, the sprite editor: frames and tags, layers
//! and groups, palettes, and tilemaps with their tiles.
//!
//! The format is described at
//! <https://github.com/aseprite/aseprite/blob/main/docs/ase-file-specs.md>.
//! Files are only read: what is made of one is saved as OpenRaster.

use crate::anim::{Cel, DURATIONS, Direction, Frame, MAX_FRAMES, Tag};
use crate::blend::BlendMode;
use crate::color::{PX_ZERO, Px, Rgba};
use crate::document::{DocId, Document, Group, MAX_DEPTH};
use crate::indexed::Indexed;
use crate::tilemap::{Cell, TILE_SIDES, Tilemap, Tileset};
use crate::tiles::TileLayer;
use std::io::Read;
use std::sync::Arc;

/// The bytes of a part of the file, taken off from the front.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let (head, rest) = self.0.split_at_checked(n).ok_or("the file ends too soon")?;
        self.0 = rest;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn i16(&mut self) -> Result<i32, String> {
        Ok(self.u16()? as i16 as i32)
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn text(&mut self) -> Result<String, String> {
        let n = self.u16()? as usize;
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }

    /// The rest, unpacked. It has to come to `n` bytes.
    fn unpack(&mut self, n: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        flate2::read::ZlibDecoder::new(self.0)
            .take(n as u64)
            .read_to_end(&mut out)
            .map_err(|e| format!("a picture cannot be unpacked: {e}"))?;
        if out.len() < n { Err("a picture is cut short".to_owned()) } else { Ok(out) }
    }
}

/// What the numbers of a pixel are.
#[derive(Clone, Copy, PartialEq)]
enum Depth {
    Rgba,
    Grey,
    Indexed,
}

impl Depth {
    fn bytes(self) -> usize {
        match self {
            Depth::Rgba => 4,
            Depth::Grey => 2,
            Depth::Indexed => 1,
        }
    }
}

struct Row {
    name: String,
    flags: u16,
    kind: u16,
    depth: u16,
    blend: u16,
    opacity: u8,
    tileset: u32,
}

impl Row {
    fn background(&self) -> bool {
        self.flags & 8 != 0
    }
}

/// What a layer has in a frame.
struct Found {
    layer: usize,
    frame: usize,
    x: i32,
    y: i32,
    opacity: u8,
    what: What,
}

enum What {
    Picture {
        w: i32,
        h: i32,
        data: Vec<u8>,
    },
    Tiles {
        w: i32,
        cells: Vec<Cell>,
    },
    /// The same as in another frame.
    Link(usize),
}

struct Tiles {
    id: u32,
    name: String,
    w: i32,
    h: i32,
    count: usize,
    /// The first tile stands for none.
    first_empty: bool,
    data: Vec<u8>,
}

#[derive(Default)]
struct Sprite {
    durations: Vec<u32>,
    rows: Vec<Row>,
    cels: Vec<Found>,
    tags: Vec<Tag>,
    palette: Vec<Rgba>,
    tilesets: Vec<Tiles>,
}

/// Whether the file says it is one of Aseprite's.
pub fn is_one(bytes: &[u8]) -> bool {
    bytes.len() >= 128 && bytes[4..6] == [0xE0, 0xA5]
}

/// Read a file. With the image comes what there is to say about what could
/// not be taken over.
pub fn read(bytes: &[u8], name: &str, id: DocId) -> Result<(Document, Option<String>), String> {
    if !is_one(bytes) {
        return Err("it is not an Aseprite file".to_owned());
    }
    let mut head = Bytes(&bytes[6..128]);
    let frames = head.u16()? as usize;
    let (w, h) = (head.u16()? as i32, head.u16()? as i32);
    let depth = match head.u16()? {
        32 => Depth::Rgba,
        16 => Depth::Grey,
        8 => Depth::Indexed,
        other => return Err(format!("it has {other} bits to a pixel, which is not known")),
    };
    let flags = head.u32()?;
    head.take(10)?;
    let clear = head.u8()?;
    if w < 1 || h < 1 || frames < 1 {
        return Err("the image is empty".to_owned());
    }
    let mut sprite = Sprite::default();
    let mut rest = Bytes(&bytes[128..]);
    for frame in 0..frames.min(MAX_FRAMES) {
        let size = rest.u32()? as usize;
        let mut part = Bytes(rest.take(size.checked_sub(4).ok_or("a frame makes no sense")?)?);
        if part.u16()? != 0xF1FA {
            return Err("a frame is not where it should be".to_owned());
        }
        let old = part.u16()? as u32;
        sprite.durations.push((part.u16()? as u32).clamp(*DURATIONS.start(), *DURATIONS.end()));
        part.take(2)?;
        let chunks = match part.u32()? {
            0 => old,
            n => n,
        };
        for _ in 0..chunks {
            let size = part.u32()? as usize;
            let mut chunk = Bytes(part.take(size.checked_sub(4).ok_or("a part of a frame makes no sense")?)?);
            let kind = chunk.u16()?;
            sprite.chunk(kind, &mut chunk, frame, depth)?;
        }
    }
    build(sprite, name, id, (w, h), depth, clear, flags)
}

impl Sprite {
    fn chunk(&mut self, kind: u16, b: &mut Bytes, frame: usize, depth: Depth) -> Result<(), String> {
        match kind {
            // The palette as it was written of old: only if there is no other.
            0x0004 | 0x0011 if self.palette.is_empty() => {
                for _ in 0..b.u16()? {
                    let at = self.palette.len() + b.u8()? as usize;
                    self.palette.resize(at, Rgba::BLACK);
                    let count = match b.u8()? {
                        0 => 256,
                        n => n as usize,
                    };
                    for c in b.take(count * 3)?.as_chunks::<3>().0 {
                        let v = |v: u8| if kind == 0x0011 { (v.min(63) as u32 * 255 / 63) as u8 } else { v };
                        self.palette.push(Rgba::from_u8(v(c[0]), v(c[1]), v(c[2])));
                    }
                }
            }
            0x2019 => {
                let count = b.u32()? as usize;
                let (first, last) = (b.u32()? as usize, b.u32()? as usize);
                b.take(8)?;
                if count > 65536 || last >= count.max(1) || first > last {
                    return Err("the palette makes no sense".to_owned());
                }
                self.palette.resize(count, Rgba::BLACK);
                for entry in &mut self.palette[first..=last] {
                    let named = b.u16()? & 1 != 0;
                    let c = b.take(4)?;
                    *entry = Rgba::from_u8(c[0], c[1], c[2]);
                    if named {
                        b.text()?;
                    }
                }
            }
            0x2004 => {
                let (flags, kind, depth) = (b.u16()?, b.u16()?, b.u16()?);
                b.take(4)?;
                let (blend, opacity) = (b.u16()?, b.u8()?);
                b.take(3)?;
                let name = b.text()?;
                let tileset = if kind == 2 { b.u32()? } else { 0 };
                self.rows.push(Row { name, flags, kind, depth, blend, opacity, tileset });
            }
            0x2005 => {
                let (layer, x, y) = (b.u16()? as usize, b.i16()?, b.i16()?);
                let (opacity, kind) = (b.u8()?, b.u16()?);
                b.take(7)?;
                let what = match kind {
                    0 | 2 => {
                        let (w, h) = (b.u16()? as i32, b.u16()? as i32);
                        let size = w as usize * h as usize * depth.bytes();
                        let data = if kind == 0 { b.take(size)?.to_vec() } else { b.unpack(size)? };
                        What::Picture { w, h, data }
                    }
                    1 => What::Link(b.u16()? as usize),
                    3 => {
                        let (w, h) = (b.u16()? as i32, b.u16()? as i32);
                        let bits = b.u16()?;
                        let [id, flip_x, flip_y, swap] = [b.u32()?, b.u32()?, b.u32()?, b.u32()?];
                        b.take(10)?;
                        if bits != 32 {
                            return Err(format!("a tilemap has {bits} bits to a cell, which is not known"));
                        }
                        let data = b.unpack(w as usize * h as usize * 4)?;
                        let cell = |v: &[u8; 4]| {
                            let v = u32::from_le_bytes(*v);
                            let flag = |mask: u32, flag: u32| if v & mask != 0 { flag } else { 0 };
                            // One past the tile: which tile that is depends
                            // on the set.
                            let flags = flag(flip_x, Cell::FLIP_X) | flag(flip_y, Cell::FLIP_Y) | flag(swap, Cell::SWAP);
                            Cell((v & id).saturating_add(1).min(1 << 28) | flags)
                        };
                        What::Tiles { w, cells: data.as_chunks::<4>().0.iter().map(cell).collect() }
                    }
                    // Something from after this was written.
                    _ => return Ok(()),
                };
                self.cels.push(Found { layer, frame, x, y, opacity, what });
            }
            0x2018 => {
                let count = b.u16()?;
                b.take(8)?;
                for _ in 0..count {
                    let (from, to) = (b.u16()? as usize, b.u16()? as usize);
                    let direction = match b.u8()? {
                        0 => Direction::Forward,
                        1 => Direction::Reverse,
                        _ => Direction::PingPong,
                    };
                    b.take(12)?;
                    self.tags.push(Tag { name: b.text()?, from, to, direction });
                }
            }
            0x2023 => {
                let (id, flags, count) = (b.u32()?, b.u32()?, b.u32()? as usize);
                let (w, h) = (b.u16()? as i32, b.u16()? as i32);
                b.take(16)?;
                let name = b.text()?;
                if flags & 1 != 0 {
                    b.take(8)?;
                }
                if flags & 2 == 0 {
                    return Err(format!("the tiles of “{name}” are in another file"));
                }
                if !TILE_SIDES.contains(&w) || !TILE_SIDES.contains(&h) || count > 1 << 20 {
                    return Err(format!("“{name}” has {count} tiles of {w} × {h} pixels, which cannot be"));
                }
                b.u32()?;
                let data = b.unpack(w as usize * h as usize * count * depth.bytes())?;
                self.tilesets.push(Tiles { id, name, w, h, count, first_empty: flags & 4 != 0, data });
            }
            _ => {}
        }
        Ok(())
    }
}

fn blend_mode(number: u16) -> Option<BlendMode> {
    use BlendMode::*;
    let all = [
        Normal, Multiply, Screen, Overlay, Darken, Lighten, ColorDodge, ColorBurn, HardLight, SoftLight, Difference, Exclusion, Hue,
        Saturation, Color, Luminosity, Add, Subtract, Divide,
    ];
    all.get(number as usize).copied()
}

/// Turns the numbers of pixels into paint.
struct Paint {
    depth: Depth,
    inks: Vec<Px>,
    clear: u8,
}

impl Paint {
    fn pixel(&self, p: &[u8], background: bool) -> Px {
        match self.depth {
            Depth::Rgba => Rgba { a: p[3] as f32 / 255.0, ..Rgba::from_u8(p[0], p[1], p[2]) }.to_px(),
            Depth::Grey => Rgba { a: p[1] as f32 / 255.0, ..Rgba::from_u8(p[0], p[0], p[0]) }.to_px(),
            Depth::Indexed if p[0] == self.clear && !background => PX_ZERO,
            Depth::Indexed => self.inks.get(p[0] as usize).copied().unwrap_or(PX_ZERO),
        }
    }
}

fn build(
    sprite: Sprite,
    name: &str,
    id: DocId,
    (w, h): (i32, i32),
    depth: Depth,
    clear: u8,
    flags: u32,
) -> Result<(Document, Option<String>), String> {
    let mut doc = Document::empty(id, name, w, h);
    let mut lost: Vec<&str> = Vec::new();
    let mut inks = Vec::new();
    if depth == Depth::Indexed {
        let indexed = Indexed::new("Sprite", &sprite.palette).checked().ok_or("it has no palette")?;
        inks = indexed.inks(&doc.state.space);
        doc.state.indexed = Some(Arc::new(indexed));
    } else if !sprite.palette.is_empty() {
        doc.file_palette = Some(sprite.palette.clone());
    }
    let paint = Paint { depth, inks, clear };

    // Tiles first. An empty one at the start is no tile here.
    let mut sets: Vec<(u32, usize, Arc<Tileset>)> = Vec::new();
    for t in &sprite.tilesets {
        let bytes = depth.bytes();
        let skip = t.first_empty as usize;
        let tiles = (skip..t.count)
            .map(|n| {
                let size = (t.w * t.h) as usize * bytes;
                t.data[n * size..(n + 1) * size].chunks_exact(bytes).map(|p| paint.pixel(p, false)).collect()
            })
            .collect();
        let set = Tileset { id: 0, name: t.name.clone(), w: t.w, h: t.h, grid: None, tiles, terrains: Vec::new(), grounds: Vec::new() };
        let id = doc.add_tileset(set);
        sets.push((t.id, skip, doc.state.tileset(id).cloned().ok_or("internal error: no tileset")?));
    }

    let count = sprite.durations.len();
    doc.state.frames = sprite.durations.iter().map(|ms| Frame { duration: *ms }).collect();
    doc.state.tags = sprite.tags.iter().filter(|t| t.from <= t.to && t.to < count).cloned().collect();

    // The file lists a group before what is in it; here it comes after.
    let mut open: Vec<usize> = Vec::new();
    let mut order: Vec<usize> = Vec::new();
    for (i, row) in sprite.rows.iter().enumerate() {
        while open.last().is_some_and(|&g| sprite.rows[g].depth >= row.depth) {
            order.extend(open.pop());
        }
        if row.kind == 1 { open.push(i) } else { order.push(i) }
    }
    order.extend(open.into_iter().rev());

    for index in order {
        let row = &sprite.rows[index];
        // Pictures to trace from, which are no part of the image.
        if row.flags & 64 != 0 {
            lost.push("its reference layers were left out");
            continue;
        }
        let set = sets.iter().find(|s| s.0 == row.tileset).filter(|_| row.kind == 2).cloned();
        let own: Vec<&Found> = sprite.cels.iter().filter(|c| c.layer == index).collect();
        // One opacity for all frames belongs to the layer.
        let drawn: Vec<u8> = own.iter().filter(|c| !matches!(c.what, What::Link(_))).map(|c| c.opacity).collect();
        let shared = drawn.first().copied().filter(|o| drawn.iter().all(|d| d == o));
        let cel = |found: Option<&Found>| -> (TileLayer, Option<Arc<Tilemap>>) {
            let empty = || set.as_ref().map(|(_, _, s)| Tilemap::over(s, w, h, [0, 0]));
            let Some(found) = found else { return (TileLayer::new(w, h), empty().map(Arc::new)) };
            match (&found.what, &set) {
                (What::Picture { w: pw, h: ph, data }, _) => {
                    let mut pixels = TileLayer::new(w, h);
                    for (i, p) in data.chunks_exact(depth.bytes()).enumerate() {
                        let (x, y) = (i as i32 % pw, i as i32 / pw);
                        debug_assert!(y < *ph);
                        let mut p = paint.pixel(p, row.background());
                        if shared.is_none() && depth != Depth::Indexed {
                            p = p.map(|v| (v as u32 * found.opacity as u32 / 255) as u16);
                        }
                        if p != PX_ZERO {
                            pixels.put(found.x + x, found.y + y, p);
                        }
                    }
                    (pixels, None)
                }
                (What::Tiles { w: cols, cells, .. }, Some((_, skip, set))) => {
                    let mut map = Tilemap::over(set, w, h, [found.x, found.y]);
                    let (c0, r0) = map.cell_of(found.x, found.y);
                    for (i, cell) in cells.iter().enumerate() {
                        // One past the tile there, and one of those may be
                        // the tile that is none.
                        let tile = cell.tile().and_then(|t| t.checked_sub(*skip)).filter(|t| *t < set.tiles.len());
                        let cell = tile.map_or(Cell::EMPTY, |t| Cell::of(t).with_flags(cell.flags()));
                        map.set(c0 + i as i32 % cols, r0 + i as i32 / cols, cell);
                    }
                    (map.render(set, w, h), Some(Arc::new(map)))
                }
                _ => (TileLayer::new(w, h), empty().map(Arc::new)),
            }
        };
        if shared.is_none() && !drawn.is_empty() && (depth == Depth::Indexed || set.is_some()) {
            lost.push("frames of one layer have different opacities, which was left out");
        }
        let blend = blend_mode(row.blend);
        if blend.is_none() {
            lost.push("a layer is blended in a way there is not here, and is normal now");
        }
        let mut pictures: Vec<Cel> = Vec::new();
        if row.kind != 1 {
            for frame in 0..count {
                let found = own.iter().find(|c| c.frame == frame).copied();
                // A link may lead to another.
                let linked = |f: Option<&Found>| match f.map(|f| &f.what) {
                    Some(What::Link(to)) if *to < frame => pictures.get(*to).cloned(),
                    _ => None,
                };
                let made = linked(found).unwrap_or_else(|| {
                    let (pixels, map) = cel(found);
                    Cel { link: frame as u32 + 1, pixels, vector: None, map }
                });
                pictures.push(made);
            }
        }
        let layer = doc.push_layer(row.name.clone(), TileLayer::new(w, h));
        layer.visible = row.flags & 1 != 0;
        // Older files have no opacity for layers, and none have it for
        // groups without saying so.
        let meant = if row.kind == 1 { flags & 2 != 0 } else { flags & 1 != 0 };
        if meant {
            layer.opacity = row.opacity as f32 / 255.0;
            layer.blend = blend.unwrap_or_default();
        }
        layer.opacity *= shared.unwrap_or(255) as f32 / 255.0;
        layer.depth = (row.depth as u8).min(MAX_DEPTH);
        if row.kind == 1 {
            layer.group = Some(Group { isolate: false, folded: row.flags & 32 != 0 });
            continue;
        }
        (layer.pixels, layer.map) = (pictures[0].pixels.clone(), pictures[0].map.clone());
        if count > 1 {
            layer.cels = pictures;
        }
    }
    if doc.state.layers.iter().all(|l| !l.has_paint()) {
        return Err("it has no layers that can be read".to_owned());
    }
    doc.state.active = doc.state.layers.iter().rposition(|l| l.has_paint()).unwrap_or(0);
    doc.state.fit_cels();
    doc.state.tidy();
    lost.sort_unstable();
    lost.dedup();
    let note = (!lost.is_empty()).then(|| format!("Not all could be taken over: {}.", lost.join("; ")));
    Ok((doc, note))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiles::px_to_rgba8;
    use std::io::Write;

    fn zlib(data: &[u8]) -> Vec<u8> {
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), Default::default());
        z.write_all(data).unwrap();
        z.finish().unwrap()
    }

    fn chunk(kind: u16, data: &[u8]) -> Vec<u8> {
        [&(data.len() as u32 + 6).to_le_bytes()[..], &kind.to_le_bytes(), data].concat()
    }

    fn words(v: &[i32]) -> Vec<u8> {
        v.iter().flat_map(|v| (*v as u16).to_le_bytes()).collect()
    }

    fn text(s: &str) -> Vec<u8> {
        [&(s.len() as u16).to_le_bytes()[..], s.as_bytes()].concat()
    }

    fn layer(name: &str, kind: i32, depth: i32, tileset: Option<u32>) -> Vec<u8> {
        let mut data = [words(&[1, kind, depth, 0, 0, 0]), vec![255, 0, 0, 0], text(name)].concat();
        data.extend(tileset.iter().flat_map(|t| t.to_le_bytes()));
        chunk(0x2004, &data)
    }

    fn cel(layer: i32, x: i32, y: i32, opacity: u8, kind: i32, rest: &[u8]) -> Vec<u8> {
        chunk(0x2005, &[&words(&[layer, x, y])[..], &[opacity], &words(&[kind]), &[0; 7], rest].concat())
    }

    fn file(depth: i32, w: i32, h: i32, frames: &[Vec<Vec<u8>>]) -> Vec<u8> {
        let mut out = vec![0; 4];
        out.extend(words(&[0xA5E0, frames.len() as i32, w, h, depth]));
        out.extend([3, 0, 0, 0]);
        out.resize(128, 0);
        for (i, chunks) in frames.iter().enumerate() {
            let body: Vec<u8> = chunks.concat();
            out.extend((body.len() as u32 + 16).to_le_bytes());
            out.extend(words(&[0xF1FA, chunks.len() as i32, 100 + i as i32, 0, 0, 0]));
            out.extend(body);
        }
        out
    }

    fn at(d: &Document, layer: usize, frame: usize, x: i32, y: i32) -> [u8; 4] {
        let l = &d.state.layers[layer];
        px_to_rgba8(l.cels.get(frame).map_or(&l.pixels, |c| &c.pixels).get(x, y))
    }

    #[test]
    fn layers_groups_frames_and_links() {
        let red = [255, 0, 0, 255].repeat(4);
        let bytes = file(
            32,
            4,
            4,
            &[
                vec![
                    layer("under", 0, 0, None),
                    layer("things", 1, 0, None),
                    layer("in", 0, 1, None),
                    layer("over", 0, 0, None),
                    cel(0, 1, 1, 255, 2, &[words(&[2, 2]), zlib(&red)].concat()),
                    cel(2, -1, 0, 128, 0, &[words(&[2, 2]), red.clone()].concat()),
                    chunk(0x2018, &[words(&[1]), vec![0; 8], words(&[0, 2]), vec![2], vec![0; 12], text("go")].concat()),
                ],
                vec![cel(0, 0, 0, 255, 1, &words(&[0]))],
                vec![cel(0, 0, 0, 255, 1, &words(&[1]))],
            ],
        );
        let (d, note) = read(&bytes, "t", 1).unwrap();
        assert_eq!(note, None);
        let names: Vec<(&str, u8)> = d.state.layers.iter().map(|l| (l.name.as_str(), l.depth)).collect();
        assert_eq!(names, [("under", 0), ("in", 1), ("things", 0), ("over", 0)]);
        assert!(d.state.layers[2].group.is_some());
        assert_eq!(at(&d, 0, 0, 1, 1), [255, 0, 0, 255]);
        assert_eq!(at(&d, 0, 0, 0, 0), [0; 4]);
        // Linked all the way from the first frame.
        assert_eq!(at(&d, 0, 2, 2, 2), [255, 0, 0, 255]);
        let links: Vec<u32> = d.state.layers[0].cels.iter().map(|c| c.link).collect();
        assert!(links[0] == links[1] && links[1] == links[2]);
        // Half hanging off the canvas, and half there in the one frame.
        assert_eq!((at(&d, 1, 0, 0, 0), at(&d, 1, 0, 1, 0), at(&d, 1, 1, 0, 0)), ([255, 0, 0, 255], [0; 4], [0; 4]));
        assert!((d.state.layers[1].opacity - 128.0 / 255.0).abs() < 1e-3);
        assert_eq!(d.state.frames.iter().map(|f| f.duration).collect::<Vec<_>>(), [100, 101, 102]);
        assert_eq!((d.state.tags[0].name.as_str(), d.state.tags[0].direction), ("go", Direction::PingPong));
    }

    #[test]
    fn palettes_and_tiles() {
        let colours = [[0, 0, 0, 255], [255, 0, 0, 255], [255, 0, 0, 255]];
        let mut palette = [3u32, 0, 2, 0, 0].map(u32::to_le_bytes).concat();
        colours.iter().for_each(|c| palette.extend([&[0, 0][..], c].concat()));
        // Three tiles of 2 × 1: none, one with its left pixel, one full.
        let set = |flags: u32| {
            let pixels = zlib(&[0, 0, 1, 0, 2, 2]);
            let head = [7u32, flags, 3].map(u32::to_le_bytes).concat();
            chunk(
                0x2023,
                &[head, words(&[2, 1, 1]), vec![0; 14], text("set"), (pixels.len() as u32).to_le_bytes().to_vec(), pixels].concat(),
            )
        };
        let masks = [0x1fff_ffffu32, 0x8000_0000, 0x4000_0000, 0x2000_0000].map(u32::to_le_bytes).concat();
        let cells = zlib(&[1u32, 0x8000_0001, 0, 2].map(u32::to_le_bytes).concat());
        let map = [words(&[2, 2, 32]), masks, vec![0; 10], cells].concat();
        let bytes = file(8, 4, 3, &[vec![chunk(0x2019, &palette), set(6), layer("map", 2, 0, Some(7)), cel(0, 0, 1, 255, 3, &map)]]);
        let (mut d, _) = read(&bytes, "t", 1).unwrap();
        let row = |d: &Document, y: i32| (0..4).map(|x| at(d, 0, 0, x, y)[3] != 0).collect::<Vec<_>>();
        assert_eq!(row(&d, 0), [false; 4]);
        assert_eq!(row(&d, 1), [true, false, false, true]);
        assert_eq!(row(&d, 2), [false, false, true, true]);
        assert_eq!(d.state.tilesets[0].tiles.len(), 2);
        // The two reds are still two colours.
        d.set_palette_colour(2, Rgba::from_u8(0, 0, 255));
        assert_eq!((at(&d, 0, 0, 0, 1), at(&d, 0, 0, 2, 2)), ([255, 0, 0, 255], [0, 0, 255, 255]));
    }

    #[test]
    fn files_cut_short_are_refused_and_do_no_harm() {
        let whole = file(32, 4, 4, &[vec![layer("a", 0, 0, None), cel(0, 0, 0, 255, 0, &[words(&[1, 1]), vec![9; 4]].concat())]]);
        assert!(read(&whole, "t", 1).is_ok());
        for n in 0..whole.len() {
            assert!(read(&whole[..n], "t", 1).is_err(), "{n}");
        }
    }
}
