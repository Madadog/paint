//! Maps of the Tiled editor, read and written.
//!
//! Tiled keeps the same things in two kinds of file: `.tmx`, which is XML,
//! and `.tmj`, which is JSON; its sets of tiles can be in files of their own
//! beside them. What is XML is turned into what the JSON would have been, and
//! read as that.

use crate::color::{PX_ZERO, Rgba};
use crate::document::{DocId, Document, Group, Layer, MAX_DEPTH};
use crate::export::{beside, file_name, sheet_in_srgb, with_ending};
use crate::grid::{Grid, Laid, Lean};
use crate::ground::{Ground, Kind, MOST, places};
use crate::io;
use crate::terrain::Terrain;
use crate::tilemap::{Cell, TILE_SIDES, TilePixels, Tilemap, Tileset};
use crate::tiles::{IRect, TileLayer};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

/// What the files' names end in.
pub const EXTENSIONS: [&str; 2] = ["tmx", "tmj"];

/// The most pixels a side of a map may come to, and the most cells in all.
const MOST_SIDE: i64 = 32768;
const MOST_CELLS: i64 = 16 << 20;

// ------------------------------------------------------------------ XML

/// An attribute, as a number if it is one.
fn plain(v: &str) -> Value {
    match v.parse::<i64>() {
        Ok(n) => json!(n),
        Err(_) => v.parse::<f64>().ok().filter(|n| n.is_finite()).map_or_else(|| json!(v), |n| json!(n)),
    }
}

/// A file of Tiled's, whichever kind it is.
fn parse(bytes: &[u8]) -> Result<Value, String> {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_start_matches('\u{feff}').trim_start();
    if text.starts_with('<') {
        let options = roxmltree::ParsingOptions { allow_dtd: true, nodes_limit: 8_000_000, ..Default::default() };
        let xml = roxmltree::Document::parse_with_options(text, options).map_err(|e| e.to_string())?;
        Ok(from_xml(xml.root_element()))
    } else {
        serde_json::from_str(text).map_err(|e| e.to_string())
    }
}

/// An element as the JSON files would have it. Groups may only go so deep.
fn from_xml(node: roxmltree::Node<'_, '_>) -> Value {
    fn element(node: roxmltree::Node<'_, '_>, deep: usize) -> Value {
        let mut out: serde_json::Map<String, Value> = node.attributes().map(|a| (a.name().to_owned(), plain(a.value()))).collect();
        for name in ["name", "class", "source"] {
            if let Some(v) = node.attribute(name) {
                out.insert(name.to_owned(), json!(v));
            }
        }
        let list = |out: &mut serde_json::Map<String, Value>, name: &str, v: Value| {
            if let Value::Array(all) = out.entry(name).or_insert_with(|| json!([])) {
                all.push(v);
            }
        };
        for child in node.children().filter(|c| c.is_element()) {
            let kind = child.tag_name().name();
            match kind {
                "tileset" => list(&mut out, "tilesets", element(child, deep)),
                "layer" | "imagelayer" | "objectgroup" | "group" if deep < 64 && node.tag_name().name() != "tile" => {
                    let mut v = element(child, deep + 1);
                    v["type"] = json!(if kind == "layer" { "tilelayer" } else { kind });
                    if v.get("visible").is_some_and(|v| *v == json!(0)) {
                        v["visible"] = json!(false);
                    }
                    list(&mut out, "layers", v);
                }
                "data" => {
                    let chunks: Vec<_> = child.children().filter(|c| c.has_tag_name("chunk")).collect();
                    for name in ["encoding", "compression"] {
                        if let Some(v) = child.attribute(name) {
                            out.insert(name.to_owned(), json!(v));
                        }
                    }
                    let cells = |node: roxmltree::Node<'_, '_>| match child.attribute("encoding") {
                        Some("csv") => {
                            let text = node.text().unwrap_or("");
                            json!(text.split(',').map(|n| n.trim().parse::<u32>().unwrap_or(0)).collect::<Vec<_>>())
                        }
                        Some(_) => json!(node.text().unwrap_or("").trim()),
                        None => {
                            let tiles = node.children().filter(|t| t.has_tag_name("tile"));
                            json!(tiles.map(|t| t.attribute("gid").and_then(|g| g.parse::<u32>().ok()).unwrap_or(0)).collect::<Vec<_>>())
                        }
                    };
                    if chunks.is_empty() {
                        out.insert("data".to_owned(), cells(child));
                    }
                    for chunk in chunks {
                        let mut v = element(chunk, deep + 1);
                        v["data"] = cells(chunk);
                        list(&mut out, "chunks", v);
                    }
                }
                "image" => {
                    for (from, to) in
                        [("source", "image"), ("width", "imagewidth"), ("height", "imageheight"), ("trans", "transparentcolor")]
                    {
                        if let Some(v) = child.attribute(from) {
                            out.insert(to.to_owned(), json!(v));
                        }
                    }
                }
                "tileoffset" => drop(out.insert("tileoffset".to_owned(), element(child, deep))),
                "tile" => list(&mut out, "tiles", element(child, deep)),
                "animation" => drop(out.insert("animation".to_owned(), json!([]))),
                "wangsets" => drop(out.insert("wangsets".to_owned(), element(child, deep)["wangsets"].take())),
                "wangset" => list(&mut out, "wangsets", element(child, deep)),
                "wangcolor" => list(&mut out, "colors", element(child, deep)),
                "wangtile" => {
                    let mut v = element(child, deep);
                    let way = child.attribute("wangid").unwrap_or("");
                    v["wangid"] = json!(way.split(',').map(|n| n.trim().parse::<u32>().unwrap_or(0)).collect::<Vec<_>>());
                    list(&mut out, "wangtiles", v);
                }
                _ => {}
            }
        }
        Value::Object(out)
    }
    element(node, 0)
}

// -------------------------------------------------------------- reading

fn int(v: &Value, name: &str) -> i64 {
    let v = &v[name];
    v.as_i64().or_else(|| v.as_f64().map(|n| n.round() as i64)).or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or(0)
}

fn number(v: &Value, name: &str, or: f64) -> f64 {
    v[name].as_f64().filter(|n| n.is_finite()).unwrap_or(or)
}

/// A length in pixels, kept to what can be reckoned with.
fn px(v: &Value, name: &str) -> i32 {
    int(v, name).clamp(-1_000_000, 1_000_000) as i32
}

fn list<'a>(v: &'a Value, name: &str) -> &'a [Value] {
    v[name].as_array().map_or(&[], |a| a)
}

/// The numbers of some cells.
fn cells(layer: &Value, data: &Value, count: usize) -> Result<Vec<u32>, String> {
    let Some(text) = data.as_str() else {
        return Ok(data.as_array().map_or_else(Vec::new, |a| a.iter().map(|n| n.as_u64().unwrap_or(0) as u32).collect()));
    };
    let packed = crate::base64::decode(text).ok_or("its cells are not written as they should be")?;
    let most = count as u64 * 4;
    let mut bytes = Vec::new();
    let read = match layer["compression"].as_str().unwrap_or("") {
        "" => packed.as_slice().take(most).read_to_end(&mut bytes),
        "zlib" => flate2::read::ZlibDecoder::new(&packed[..]).take(most).read_to_end(&mut bytes),
        "gzip" => flate2::read::GzDecoder::new(&packed[..]).take(most).read_to_end(&mut bytes),
        "zstd" => ruzstd::decoding::StreamingDecoder::new(&packed[..]).map_err(|e| e.to_string())?.take(most).read_to_end(&mut bytes),
        other => return Err(format!("its cells are packed in a way called “{other}”")),
    };
    read.map_err(|e| e.to_string())?;
    Ok(bytes.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

/// A set of tiles as it is here, and what its tiles are called there.
struct Found {
    first: u32,
    /// How many numbers it takes up, whether or not there are tiles for them.
    set: Arc<Tileset>,
    /// For a set of single pictures, which tile goes by which number.
    places: Option<HashMap<u32, usize>>,
    offset: [i32; 2],
}

struct Reader<'a> {
    folder: &'a Path,
    doc: Document,
    grid: Grid,
    /// Where the first cell is, and whether its row is pushed along.
    start: Laid,
    /// For maps of diamonds that run slantwise: where the first is.
    slant: Option<[i32; 2]>,
    sets: Vec<Found>,
    lost: Vec<String>,
}

impl Reader<'_> {
    fn miss(&mut self, what: impl Into<String>) {
        let what = what.into();
        if !self.lost.contains(&what) {
            self.lost.push(what);
        }
    }

    /// A picture named in a file, in the image's own colours.
    fn picture(&self, from: &Path, name: &str) -> Result<TileLayer, String> {
        let path = from.join(name.replace('\\', "/"));
        if EXTENSIONS.iter().any(|e| path.extension().is_some_and(|p| p.eq_ignore_ascii_case(e))) {
            return Err(format!("“{name}” is a map, not a picture"));
        }
        let from = io::load(&path, 0).map_err(|e| format!("“{name}”: {e}"))?;
        let flat = crate::composite::flatten_to_layer(from.source());
        Ok(match from.state.space.converter_to(&self.doc.state.space) {
            Some(convert) => convert.layer(&flat),
            None => flat,
        })
    }

    fn tileset(&mut self, v: &Value) -> Result<(), String> {
        let first = int(v, "firstgid").clamp(1, u32::MAX as i64) as u32;
        let mut folder = self.folder.to_owned();
        let outside;
        let v = match v["source"].as_str() {
            Some(name) => {
                let path = folder.join(name.replace('\\', "/"));
                let bytes = std::fs::read(&path).map_err(|e| format!("the tileset “{name}”: {e}"))?;
                outside = parse(&bytes).map_err(|e| format!("the tileset “{name}”: {e}"))?;
                folder = path.parent().unwrap_or(Path::new("")).to_owned();
                &outside
            }
            None => v,
        };
        let name = v["name"].as_str().unwrap_or("Tiles").to_owned();
        let sides = |w: i64, h: i64| {
            let fits = |n: i64| i32::try_from(n).ok().filter(|n| TILE_SIDES.contains(n));
            fits(w).zip(fits(h)).ok_or(format!("the tiles of “{name}” are {w} × {h} pixels"))
        };
        let (mut w, mut h) = sides(int(v, "tilewidth"), int(v, "tileheight"))?;
        let mut tiles: Vec<TilePixels> = Vec::new();
        let mut places = None;
        if let Some(image) = v["image"].as_str() {
            let mut sheet = self.picture(&folder, image)?;
            if let Some(clear) = v["transparentcolor"].as_str() {
                let hex = format!("#{}", clear.trim_start_matches('#'));
                if let Some(clear) = crate::color::Rgba::parse_hex(&hex).map(|c| crate::pixel::ink(&self.doc.state.space, c)) {
                    let all = sheet.bounds();
                    sheet.for_each_tile_mut(all, |t, _| t.iter_mut().filter(|p| **p == clear).for_each(|p| *p = PX_ZERO));
                }
            }
            let (margin, space) = (px(v, "margin").max(0), px(v, "spacing").max(0));
            let fit = |side: i32, tile: i32| ((side - margin + space) / (tile + space)).max(0);
            let (columns, rows) = (fit(sheet.width(), w), fit(sheet.height(), h));
            let count = match int(v, "tilecount") {
                n @ 1.. => n.min(columns as i64 * rows as i64) as i32,
                _ => columns * rows,
            };
            tiles.extend((0..count).map(|n| -> TilePixels {
                let (x, y) = (margin + n % columns * (w + space), margin + n / columns * (h + space));
                (0..w * h).map(|i| sheet.get(x + i % w, y + i / w)).collect()
            }));
        } else {
            // A picture for each tile, of whatever size.
            let mut found = Vec::new();
            let old: Vec<(String, &Value)> =
                v["tiles"].as_object().map_or_else(Vec::new, |m| m.iter().map(|(id, v)| (id.clone(), v)).collect());
            let each = list(v, "tiles").iter().map(|t| (int(t, "id"), t));
            for (id, t) in each.chain(old.iter().filter_map(|(id, t)| Some((id.parse().ok()?, *t)))) {
                let Some(image) = t["image"].as_str() else { continue };
                match self.picture(&folder, image) {
                    Ok(p) => {
                        let part = if t.get("width").is_some() && t["image"].is_string() && t.get("x").is_some() {
                            IRect::new(px(t, "x"), px(t, "y"), px(t, "x") + px(t, "width"), px(t, "y") + px(t, "height"))
                                .intersect(p.bounds())
                        } else {
                            p.bounds()
                        };
                        found.push((id as u32, p, part));
                    }
                    Err(e) => self.miss(format!("the picture {e}")),
                }
            }
            let most = |f: fn(&IRect) -> i32| found.iter().map(|(.., part)| f(part)).max().unwrap_or(1) as i64;
            (w, h) = sides(most(IRect::width), most(IRect::height))?;
            places = Some(found.iter().enumerate().map(|(i, (id, ..))| (*id, i)).collect());
            tiles.extend(found.iter().map(|(_, p, part)| -> TilePixels {
                // They stand on their lower left corner.
                let (x, y) = (part.x0, part.y1 - h);
                (0..w * h).map(|i| (x + i % w, y + i / w)).map(|(x, y)| if part.contains(x, y) { p.get(x, y) } else { PX_ZERO }).collect()
            }));
        }
        if tiles.is_empty() {
            return Err(format!("“{name}” has no tiles"));
        }
        if list(v, "tiles").iter().any(|t| t.get("animation").is_some()) {
            self.miss("tiles that move, which show their first picture");
        }
        let (terrains, grounds) = self.terrains(v, tiles.len());
        let set = Tileset { name, tiles, terrains, grounds, ..Tileset::empty(w, h, Some(self.grid)) };
        let id = self.doc.add_tileset(set);
        let set = self.doc.state.tileset(id).cloned().ok_or("internal error: no tileset")?;
        self.sets.push(Found { first, set, places, offset: [px(&v["tileoffset"], "x"), px(&v["tileoffset"], "y")] });
        Ok(())
    }

    /// The terrains of a set, which either go on or end, and its grounds of
    /// several kinds.
    fn terrains(&mut self, v: &Value, count: usize) -> (Vec<Terrain>, Vec<Ground>) {
        let (mut out, mut grounds) = (Vec::new(), Vec::new());
        for set in list(v, "wangsets") {
            let colours = list(set, "colors");
            if colours.len() != 1 || set["type"].as_str() == Some("corner") {
                if colours.len() > MOST {
                    self.miss("more kinds of ground than there can be here");
                }
                let kind = |(i, c): (usize, &Value)| {
                    let hex = c["color"].as_str().and_then(Rgba::parse_hex).unwrap_or(Rgba::BLACK);
                    let name = c["name"].as_str().filter(|n| !n.is_empty()).map_or_else(|| format!("Kind {}", i + 1), str::to_owned);
                    Kind { name, colour: hex.to_rgb8() }
                };
                let tiles = list(set, "wangtiles").iter().filter_map(|t| {
                    let mut lies = [0; 8];
                    list(t, "wangid").iter().zip(&mut lies).for_each(|(n, k)| *k = n.as_u64().unwrap_or(0).min(255) as u8);
                    Some((usize::try_from(int(t, "tileid")).ok()?, lies))
                });
                let name = set["name"].as_str().unwrap_or("Ground").to_owned();
                let ground = Ground { name, kinds: colours.iter().enumerate().map(kind).collect(), tiles: tiles.collect() };
                grounds.push(ground.checked(count));
                continue;
            }
            let joins = list(set, "wangtiles").iter().filter_map(|t| {
                let tile = usize::try_from(int(t, "tileid")).ok().filter(|t| *t < count)?;
                let way = list(t, "wangid").iter().take(8).enumerate();
                Some((tile, way.fold(0, |bits, (i, n)| bits | u8::from(n.as_u64() == Some(1)) << i)))
            });
            out.push(Terrain { name: set["name"].as_str().unwrap_or("Terrain").to_owned(), joins: joins.collect() });
        }
        (out, grounds)
    }

    /// Where the box of a cell is on the canvas.
    fn place(&self, x: i32, y: i32) -> IRect {
        match self.slant {
            Some([x0, y0]) => {
                let [w, h] = self.grid.cell;
                let (px, py) = (x0 + (x - y) * (w / 2), y0 + (x + y) * (h / 2));
                IRect::new(px, py, px + w, py + h)
            }
            None => self.start.cell_rect(x, y),
        }
    }

    fn blank(&self) -> TileLayer {
        TileLayer::new(self.doc.width(), self.doc.height())
    }

    /// Give a row what all kinds of layers have.
    fn dress(layer: &mut Layer, v: &Value, depth: u8) {
        layer.visible = v["visible"].as_bool().unwrap_or(true);
        layer.opacity = number(v, "opacity", 1.0).clamp(0.0, 1.0) as f32;
        layer.depth = depth.min(MAX_DEPTH);
    }

    fn layers(&mut self, v: &Value, offset: [f64; 2], depth: u8) {
        for v in list(v, "layers") {
            let at = [offset[0] + number(v, "offsetx", 0.0), offset[1] + number(v, "offsety", 0.0)];
            let name = v["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("Layer").to_owned();
            if v.get("tintcolor").is_some() {
                self.miss("layers tinted with a colour");
            }
            match v["type"].as_str().unwrap_or("") {
                "tilelayer" => {
                    if let Err(e) = self.tiles(v, at, depth, &name) {
                        self.miss(format!("the layer “{name}”: {e}"));
                    }
                }
                "group" => {
                    self.layers(v, at, depth.saturating_add(1));
                    let blank = self.blank();
                    let layer = self.doc.push_layer(name, blank);
                    Self::dress(layer, v, depth);
                    layer.group = Some(Group { isolate: false, folded: false });
                }
                "imagelayer" => {
                    let Some(image) = v["image"].as_str() else { continue };
                    if v["repeatx"].as_bool().unwrap_or(int(v, "repeatx") == 1) || v["repeaty"].as_bool().unwrap_or(int(v, "repeaty") == 1)
                    {
                        self.miss("pictures that repeat without end, which are there once");
                    }
                    match self.picture(self.folder, image) {
                        Ok(p) => {
                            let pixels = p.shifted(self.doc.width(), self.doc.height(), at[0].round() as i32, at[1].round() as i32);
                            Self::dress(self.doc.push_layer(name, pixels), v, depth);
                        }
                        Err(e) => self.miss(format!("the picture {e}")),
                    }
                }
                "objectgroup" => self.miss("layers of objects"),
                _ => {}
            }
        }
    }

    fn tiles(&mut self, v: &Value, at: [f64; 2], depth: u8, name: &str) -> Result<(), String> {
        // Each cell with its set, its place in it and which way round it is.
        let mut found: Vec<(i32, i32, usize, Cell)> = Vec::new();
        let whole = [json!({ "x": 0, "y": 0, "width": v["width"], "height": v["height"], "data": v["data"] })];
        let chunks = if v.get("chunks").is_some() { list(v, "chunks") } else { &whole };
        for chunk in chunks {
            let (w, h) = (int(chunk, "width"), int(chunk, "height"));
            if w < 1 || h < 1 || w > MOST_CELLS || h > MOST_CELLS || w * h > MOST_CELLS {
                continue;
            }
            for (i, gid) in cells(v, &chunk["data"], (w * h) as usize)?.into_iter().take((w * h) as usize).enumerate() {
                // The fourth says a hexagon is turned by a third.
                let (number, mut flags) = (gid & 0x0fff_ffff, gid & 0xe000_0000);
                if number == 0 {
                    continue;
                }
                let Some(n) = self.sets.iter().rposition(|s| s.first <= number) else { continue };
                let (set, id) = (&self.sets[n], number - self.sets[n].first);
                let tile = match &set.places {
                    Some(places) => places.get(&id).copied(),
                    None => Some(id as usize).filter(|t| *t < set.set.tiles.len()),
                };
                let Some(tile) = tile else { continue };
                if gid & 1 << 28 != 0 || (flags & Cell::SWAP != 0 && !set.set.can_turn()) {
                    flags &= !Cell::SWAP;
                    self.miss("tiles turned in ways that are only for square ones here");
                }
                let (x, y) = (px(chunk, "x") + (i as i64 % w) as i32, px(chunk, "y") + (i as i64 / w) as i32);
                found.push((x, y, n, Cell::of(tile).with_flags(flags)));
            }
        }
        let mut used: Vec<usize> = found.iter().map(|f| f.2).collect();
        used.sort_unstable();
        used.dedup();
        if used.is_empty() {
            used.push(0);
        }
        // A layer here is made from one set.
        let split = used.len() > 1;
        for n in used {
            let Found { set, offset, .. } = &self.sets[n];
            let (dx, dy) = (at[0].round() as i32 + offset[0], at[1].round() as i32 + offset[1]);
            let first = self.place(0, 0);
            let pushed = self.slant.is_none() && self.start.pushed_at(0, 0);
            let mut origin = [first.x0 + dx, first.y0 + dy];
            match self.grid.lean {
                Lean::Rows(_) if pushed => origin[0] -= self.grid.cell[0] / 2,
                Lean::Columns(_) if pushed => origin[1] -= self.grid.cell[1] / 2,
                _ => {}
            }
            let (w, h) = (self.doc.width(), self.doc.height());
            let mut map = Tilemap::laid(set, w, h, origin, pushed);
            for (x, y, _, cell) in found.iter().filter(|f| f.2 == n) {
                let b = self.place(*x, *y);
                let (c, r) = map.cell_of((b.x0 + b.x1) / 2 + dx, (b.y0 + b.y1) / 2 + dy);
                map.set(c, r, *cell);
            }
            let pixels = map.render(set, w, h);
            let title = if split { format!("{name}, {}", set.name) } else { name.to_owned() };
            let layer = self.doc.push_layer(title, pixels);
            layer.map = Some(Arc::new(map));
            if split {
                layer.depth = depth.saturating_add(1).min(MAX_DEPTH);
            } else {
                Self::dress(layer, v, depth);
            }
        }
        if split {
            let blank = self.blank();
            let layer = self.doc.push_layer(name, blank);
            Self::dress(layer, v, depth);
            layer.group = Some(Group { isolate: false, folded: false });
        }
        Ok(())
    }
}

/// The cells a map without an end has anything in.
fn extent(v: &Value) -> IRect {
    let mut out = IRect::EMPTY;
    for layer in list(v, "layers") {
        for c in list(layer, "chunks") {
            let (x, y) = (px(c, "x"), px(c, "y"));
            out.add(IRect::new(x, y, x + px(c, "width"), y + px(c, "height")));
        }
        out.add(extent(layer));
    }
    out
}

/// Read a map, and its tiles and pictures from the files it names. With it
/// comes a note of what could not be taken over.
pub fn read(path: &Path, name: &str, id: DocId) -> Result<(Document, Option<String>), String> {
    let v = parse(&std::fs::read(path).map_err(|e| e.to_string())?)?;
    if !v["layers"].is_array() || v["tilewidth"].is_null() {
        return Err("it is not a map of Tiled's".to_owned());
    }
    let cell = [px(&v, "tilewidth"), px(&v, "tileheight")];
    let side = px(&v, "hexsidelength");
    let form = v["orientation"].as_str().unwrap_or("orthogonal");
    let lean = match (form, v["staggeraxis"].as_str().unwrap_or("y")) {
        ("orthogonal", _) => Lean::Square,
        ("isometric", _) => Lean::Rows(0),
        ("staggered", "x") => Lean::Columns(0),
        ("staggered", _) => Lean::Rows(0),
        ("hexagonal", "x") => Lean::Columns(side),
        ("hexagonal", _) => Lean::Rows(side),
        (other, _) => return Err(format!("its grid is of a kind called “{other}”")),
    };
    let grid = Grid { cell, lean };
    if !grid.is_sound() || cell.iter().any(|s| !TILE_SIDES.contains(s)) {
        return Err(format!("its cells of {} × {} do not come out in whole pixels", cell[0], cell[1]));
    }
    let endless = v["infinite"].as_bool().unwrap_or(int(&v, "infinite") == 1);
    let area = if endless { extent(&v) } else { IRect::from_size(px(&v, "width"), px(&v, "height")) };
    if area.is_empty() {
        return Err("there is nothing in it".to_owned());
    }
    // Where its cells come to lie, and so how large the image has to be.
    let (cols, rows) = (area.width() as i64, area.height() as i64);
    let (step, [w, h]) = (grid.step().map(i64::from), cell.map(i64::from));
    let half = |n: i64, side: i64| if n > 1 { side / 2 } else { 0 };
    let size = match (form, lean) {
        ("isometric", _) => [(cols + rows) * w / 2, (cols + rows) * h / 2],
        (_, Lean::Square) => [cols * w, rows * h],
        (_, Lean::Rows(_)) => [cols * w + half(rows, w), (rows - 1) * step[1] + h],
        (_, Lean::Columns(_)) => [(cols - 1) * step[0] + w, rows * h + half(cols, h)],
    };
    if size.iter().any(|s| *s > MOST_SIDE) || cols * rows > MOST_CELLS {
        return Err(format!("it would be {} × {} pixels, which is too large", size[0], size[1]));
    }
    let origin = [-(area.x0 as i64 * step[0]) as i32, -(area.y0 as i64 * step[1]) as i32];
    let start = Laid { grid, origin, pushed: v["staggerindex"].as_str() == Some("even"), cols: 0, rows: 0 };
    let slant = (form == "isometric").then(|| {
        let (w, h) = (cell[0] / 2, cell[1] / 2);
        // The lowest row's first cell touches the left edge.
        [(area.y1 - 1 - area.x0) * w, -(area.x0 + area.y0) * h]
    });
    let doc = Document::empty(id, name, size[0] as i32, size[1] as i32);
    let folder = path.parent().unwrap_or(Path::new(""));
    let mut reader = Reader { folder, doc, grid, start, slant, sets: Vec::new(), lost: Vec::new() };
    if let Some(colour) = v["backgroundcolor"].as_str() {
        // With alpha, it comes first.
        let hex = colour.trim_start_matches('#');
        if let Some(c) = hex.get(hex.len().saturating_sub(6)..).and_then(|hex| crate::color::Rgba::parse_hex(&format!("#{hex}"))) {
            let mut pixels = reader.blank();
            pixels.fill(crate::pixel::ink(&reader.doc.state.space, c));
            reader.doc.push_layer("Background", pixels);
        }
    }
    let mut trouble = None;
    for set in list(&v, "tilesets") {
        if let Err(e) = reader.tileset(set) {
            trouble.get_or_insert(e.clone());
            reader.miss(e);
        }
    }
    reader.sets.sort_by_key(|s| s.first);
    if reader.sets.is_empty() {
        return Err(trouble.unwrap_or("it has no tiles".to_owned()));
    }
    reader.layers(&v, [0.0, 0.0], 0);
    let Reader { mut doc, lost, .. } = reader;
    if doc.state.layers.iter().all(|l| !l.has_paint()) {
        return Err("it has no layers that can be read".to_owned());
    }
    doc.state.active = doc.state.layers.iter().rposition(|l| l.has_paint()).unwrap_or(0);
    doc.state.tidy();
    let note = (!lost.is_empty()).then(|| format!("Not all could be taken over: {}.", lost.join("; ")));
    Ok((doc, note))
}

// -------------------------------------------------------------- writing

/// A terrain as Tiled has it, which goes round a tile the same way.
fn wang_set(t: &Terrain) -> Value {
    let tile = |(tile, joins): (&usize, &u8)| {
        let way: Vec<u8> = (0..8).map(|bit| joins >> bit & 1).collect();
        json!({ "tileid": tile, "wangid": way })
    };
    let tiles: Vec<Value> = t.joins.iter().map(tile).collect();
    let first = t.joins.keys().next().map_or(-1, |t| *t as i32);
    json!({
        "name": t.name,
        "type": "mixed",
        "tile": first,
        "colors": [{ "name": t.name, "color": "#00aa44", "tile": first, "probability": 1 }],
        "wangtiles": tiles,
    })
}

/// A ground, which Tiled keeps in the same way.
fn mixed_set(g: &Ground, lean: Lean) -> Value {
    let tile = |k: u8| g.whole(k).map_or(-1, |t| t as i32);
    let kind = |(i, k): (usize, &Kind)| {
        let [r, gr, b] = k.colour;
        json!({ "name": k.name, "color": format!("#{r:02x}{gr:02x}{b:02x}"), "tile": tile(i as u8 + 1), "probability": 1 })
    };
    let used = g.used();
    let corners = places(lean) == 0b1010_1010 && used & !places(lean) == 0;
    json!({
        "name": g.name,
        "type": if corners { "corner" } else if used & 0b1010_1010 == 0 { "edge" } else { "mixed" },
        "tile": tile(1),
        "colors": g.kinds.iter().enumerate().map(kind).collect::<Vec<_>>(),
        "wangtiles": g.tiles.iter().map(|(t, l)| json!({ "tileid": t, "wangid": l })).collect::<Vec<_>>(),
    })
}

/// Write the tilemap layers as a map for the Tiled editor, with a picture
/// beside it for each set of tiles.
pub fn write(doc: &Document, path: &Path) -> Result<String, String> {
    let path = with_ending(path, "tmj")?;
    let state = &doc.state;
    // A map has one grid: that of the active layer, or of the lowest one.
    let lead = doc.active_layer().map.as_ref().or(state.layers.iter().find_map(|l| l.map.as_ref()));
    let Some(lead) = lead else { return Err("the image has no tilemap layer".to_owned()) };
    let (grid, pushed) = (lead.grid, lead.pushed);
    let fits = |l: &&crate::document::Layer| l.map.as_ref().is_some_and(|m| m.grid == grid);
    let layers: Vec<_> = state.layers.iter().filter(fits).collect();
    let left_out = state.layers.iter().filter(|l| l.map.is_some()).count() - layers.len();
    // The same rows have to be pushed along in all: a map in which others are
    // gets one more in front.
    let more = |m: &Tilemap| match grid.lean {
        Lean::Rows(_) if m.pushed != pushed => (0, 1),
        Lean::Columns(_) if m.pushed != pushed => (1, 0),
        _ => (0, 0),
    };
    let maps = || layers.iter().filter_map(|l| l.map.as_ref());
    let columns = maps().map(|m| m.cols + more(m).0).max().unwrap_or(1);
    let rows = maps().map(|m| m.rows + more(m).1).max().unwrap_or(1);
    let stem = path.file_stem().map_or(String::new(), |n| n.to_string_lossy().into_owned());

    let mut sets = Vec::new();
    let mut first = Vec::new();
    let mut next = 1;
    for set in
        state.tilesets.iter().filter(|s| !s.tiles.is_empty() && layers.iter().any(|l| l.map.as_ref().is_some_and(|m| m.tileset == s.id)))
    {
        let sheet = sheet_in_srgb(doc, set);
        let number = if sets.is_empty() { String::new() } else { format!("-{}", sets.len() + 1) };
        let file = beside(&path, path.with_file_name(format!("{stem}-tiles{number}.png")))?;
        io::write_png(&sheet, state.indexed.as_deref(), &file)?;
        sets.push(json!({
            "firstgid": next,
            "name": set.name,
            "image": file_name(&file),
            "imagewidth": sheet.width(),
            "imageheight": sheet.height(),
            "columns": set.sheet_columns(),
            "tilecount": set.tiles.len(),
            "tilewidth": set.w,
            "tileheight": set.h,
            "margin": 0,
            "spacing": 0,
            "wangsets": set.terrains.iter().map(wang_set).chain(set.grounds.iter().map(|g| mixed_set(g, grid.lean))).collect::<Vec<_>>(),
        }));
        first.push((set.id, next));
        next += set.tiles.len() as u32;
    }
    let rows_of_cells: Vec<Value> = layers
        .iter()
        .enumerate()
        .filter_map(|(i, layer)| {
            let map = layer.map.as_ref()?;
            let from = first.iter().find(|(id, _)| *id == map.tileset).map_or(1, |(_, n)| *n);
            let number = |c: Cell| c.tile().map_or(0, |t| (t as u32 + from) | c.flags());
            let (dc, dr) = more(map);
            let step = grid.step();
            let data: Vec<u32> = (0..rows * columns).map(|n| number(map.get(n % columns - dc, n / columns - dr))).collect();
            Some(json!({
                "id": i + 1,
                "name": layer.name,
                "type": "tilelayer",
                "width": columns,
                "height": rows,
                "x": 0,
                "y": 0,
                "offsetx": map.origin[0] - dc * step[0],
                "offsety": map.origin[1] - dr * step[1],
                "opacity": layer.opacity,
                "visible": layer.visible,
                "data": data,
            }))
        })
        .collect();
    let count = rows_of_cells.len();
    let mut map = json!({
        "type": "map",
        "version": "1.10",
        "orientation": "orthogonal",
        "renderorder": "right-down",
        "infinite": false,
        "width": columns,
        "height": rows,
        "tilewidth": grid.cell[0],
        "tileheight": grid.cell[1],
        "nextlayerid": count + 1,
        "nextobjectid": 1,
        "layers": rows_of_cells,
        "tilesets": sets,
    });
    let (way, side) = match grid.lean {
        Lean::Square => (None, 0),
        Lean::Rows(side) => (Some("y"), side),
        Lean::Columns(side) => (Some("x"), side),
    };
    if let Some(way) = way {
        map["orientation"] = json!(if side == 0 { "staggered" } else { "hexagonal" });
        map["staggeraxis"] = json!(way);
        map["staggerindex"] = json!(if pushed { "even" } else { "odd" });
        map["hexsidelength"] = json!(side);
    }
    crate::files::replace_with(&path, &serde_json::to_vec(&map).map_err(|e| e.to_string())?)?;
    let note = if left_out > 0 { format!(". Left out {left_out} with tiles of another size") } else { String::new() };
    Ok(format!("Wrote {count} tilemap layer{} to {}{note}", if count == 1 { "" } else { "s" }, path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Px;

    fn px(hex: &str) -> Px {
        Rgba::parse_hex(hex).unwrap().to_px()
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("specks-tiled-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn maps_go_to_tiled_with_their_tiles() {
        let mut d = Document::new(1, "map", 32, 16, None);
        let tiles = vec![vec![px("#ff0000"); 64].into(), vec![px("#00ff00"); 64].into()];
        d.add_tilemap(Err(Tileset {
            id: 0,
            name: "ground".to_owned(),
            w: 8,
            h: 8,
            grid: None,
            tiles,
            terrains: Vec::new(),
            grounds: Vec::new(),
        }));
        d.checkpoint("cells");
        d.set_cells(&[(0, 0, Cell::of(1)), (3, 1, Cell::of(0).flipped(false))]);
        let path = scratch("tiled").join("map.tmj");
        write(&d, &path).unwrap();
        let map: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!((&map["width"], &map["height"], &map["tilewidth"]), (&json!(4), &json!(2), &json!(8)));
        assert_eq!(map["layers"][0]["data"], json!([2, 0, 0, 0, 0, 0, 0, 1u32 | Cell::FLIP_X]));
        assert_eq!(map["tilesets"][0]["image"], "map-tiles.png");
        let sheet = io::load(&path.with_file_name("map-tiles.png"), 2).unwrap();
        assert_eq!((sheet.width(), sheet.active_layer().pixels.get(9, 0)), (16, px("#00ff00")));
        assert!(write(&Document::new(1, "x", 8, 8, None), &path).is_err());
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    /// A set of four tiles of their own colours, `w` by `h`, as a picture.
    fn sheet(dir: &Path, w: i32, h: i32, space: i32) {
        let mut p = TileLayer::new(4 * (w + space), h + space);
        for (i, c) in ["#ff0000", "#00ff00", "#0000ff", "#ffff00"].into_iter().enumerate() {
            let x = space + i as i32 * (w + space);
            p.fill_rect(IRect::new(x, space, x + w, h + space), px(c));
        }
        io::write_png(&p, None, &dir.join("sheet.png")).unwrap();
    }

    fn at(d: &Document, x: i32, y: i32) -> Px {
        crate::composite::flatten_to_layer(d.source()).get(x, y)
    }

    #[test]
    fn xml_maps_come_over_with_their_sets_groups_and_pictures() {
        let dir = scratch("xml");
        sheet(&dir, 8, 8, 1);
        std::fs::write(
            dir.join("set.tsx"),
            r##"<?xml version="1.0"?><tileset name="ground" tilewidth="8" tileheight="8" spacing="1" margin="1" tilecount="4" columns="4">
            <image source="sheet.png" width="36" height="9"/>
            <wangsets><wangset name="Grass" type="mixed" tile="-1"><wangcolor name="" color="#ff0000" tile="-1" probability="1"/>
            <wangtile tileid="2" wangid="1,0,1,0,0,0,0,0"/></wangset></wangsets></tileset>"##,
        )
        .unwrap();
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), Default::default());
        let raw: Vec<u8> = [0u32, 3 | Cell::FLIP_X, 0, 7].iter().flat_map(|n| n.to_le_bytes()).collect();
        std::io::Write::write_all(&mut z, &raw).unwrap();
        let packed = crate::base64::encode(&z.finish().unwrap());
        let map = format!(
            r##"<?xml version="1.0" encoding="UTF-8"?>
            <map version="1.10" orientation="orthogonal" width="2" height="2" tilewidth="8" tileheight="8" infinite="0" backgroundcolor="#101010">
            <tileset firstgid="1" source="set.tsx"/>
            <tileset firstgid="5" name="tall" tilewidth="8" tileheight="8" tilecount="4" columns="0">
              <tile id="0"><image source="sheet.png" width="36" height="9"/></tile>
              <tile id="2"><image source="sheet.png" width="36" height="9"/></tile></tileset>
            <layer id="1" name="floor" width="2" height="2"><data encoding="csv">
            1,2,
            0,4
            </data></layer>
            <group id="2" name="things" opacity="0.5" visible="0">
              <layer id="3" name="both" width="2" height="2"><data encoding="base64" compression="zlib">{packed}</data></layer>
              <objectgroup id="5" name="spawn"><object id="1" x="0" y="0"/></objectgroup>
            </group></map>"##
        );
        let path = dir.join("level.tmx");
        std::fs::write(&path, map).unwrap();
        let (d, note) = io::load_noted(&path, 1).unwrap();
        assert_eq!((d.width(), d.height(), d.path.is_none()), (16, 16, true));
        assert!(note.unwrap().contains("objects"));
        let rows: Vec<(&str, u8, bool)> = d.state.layers.iter().map(|l| (l.name.as_str(), l.depth, l.group.is_some())).collect();
        assert_eq!(
            rows,
            [
                ("Background", 0, false),
                ("floor", 0, false),
                ("both, ground", 2, false),
                ("both, tall", 2, false),
                ("both", 1, true),
                ("things", 0, true)
            ]
        );
        assert_eq!((d.state.layers[5].opacity, d.state.layers[5].visible), (0.5, false));
        assert_eq!((at(&d, 1, 1), at(&d, 9, 1), at(&d, 1, 9), at(&d, 9, 9)), (px("#ff0000"), px("#00ff00"), px("#101010"), px("#ffff00")));
        // The tile there is flipped, and the wide one is from its own set.
        let map = d.state.layers[2].map.as_ref().unwrap();
        assert_eq!(map.get(1, 0), Cell::of(2).flipped(false));
        let (map, set) = (d.state.layers[3].map.as_ref().unwrap(), &d.state.tilesets[1]);
        assert_eq!((map.get(1, 1), set.tiles.len(), set.w, set.h), (Cell::of(1), 2, 36, 9));
        assert_eq!(d.state.tilesets[0].terrains[0].joins[&2], 0b101);
        // Without its tiles there is nothing to show.
        std::fs::remove_file(dir.join("set.tsx")).unwrap();
        let (_, note) = io::load_noted(&path, 1).unwrap();
        assert!(note.unwrap().contains("set.tsx"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn slanting_and_endless_maps_find_their_place() {
        let dir = scratch("iso");
        sheet(&dir, 8, 4, 0);
        let set = json!([{ "firstgid": 1, "name": "s", "image": "sheet.png", "tilewidth": 8, "tileheight": 4, "tilecount": 4, "columns": 4, "margin": 0, "spacing": 0 }]);
        let load = |map: Value| {
            std::fs::write(dir.join("map.tmj"), map.to_string()).unwrap();
            read(&dir.join("map.tmj"), "m", 1).unwrap().0
        };
        // Two along, three down: the corners of the diamond they make.
        let d = load(json!({
            "orientation": "isometric", "width": 2, "height": 3, "tilewidth": 8, "tileheight": 4, "tilesets": set,
            "layers": [{ "type": "tilelayer", "name": "a", "width": 2, "height": 3, "data": [1, 2, 0, 0, 3, 4] }],
        }));
        assert_eq!((d.width(), d.height()), (20, 10));
        let middle = |x: i32, y: i32| ((x - y) * 4 + 8 + 4, (x + y) * 2 + 1);
        for ((x, y), c) in [((0, 0), "#ff0000"), ((1, 0), "#00ff00"), ((0, 2), "#0000ff"), ((1, 2), "#ffff00")] {
            let (x, y) = middle(x, y);
            assert_eq!(at(&d, x, y), px(c), "{x},{y}");
        }
        // No end, and it begins left of nought and above.
        let d = load(json!({
            "orientation": "staggered", "staggeraxis": "y", "staggerindex": "odd", "infinite": true, "width": 9, "height": 9,
            "tilewidth": 8, "tileheight": 4, "tilesets": set,
            "layers": [{ "type": "tilelayer", "name": "a", "chunks": [{ "x": -2, "y": -3, "width": 2, "height": 2, "data": [1, 2, 3, 4] }] }],
        }));
        // Its row -3 is one of those pushed along.
        assert_eq!((d.width(), d.height()), (20, 6));
        assert_eq!((at(&d, 8, 1), at(&d, 16, 1)), (px("#ff0000"), px("#00ff00")));
        assert_eq!((at(&d, 4, 4), at(&d, 12, 4)), (px("#0000ff"), px("#ffff00")));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn maps_of_every_grid_come_back_as_they_went() {
        let dir = scratch("round");
        for (n, (grid, size)) in [
            (Grid { cell: [8, 8], lean: Lean::Square }, [8, 8]),
            (Grid { cell: [8, 4], lean: Lean::Rows(0) }, [8, 9]),
            (Grid { cell: [8, 7], lean: Lean::Rows(3) }, [8, 7]),
            (Grid { cell: [7, 8], lean: Lean::Columns(3) }, [7, 8]),
        ]
        .into_iter()
        .enumerate()
        {
            let mut d = Document::new(1, "d", 48, 40, None);
            let tiles = ["#ff0000", "#00ff00"].map(|c| vec![px(c); (size[0] * size[1]) as usize].into()).to_vec();
            d.add_tilemap(Err(Tileset { tiles, ..Tileset::empty(size[0], size[1], Some(grid)) }));
            let set = d.active_map().unwrap().1.id;
            let lay = |d: &mut Document| {
                let (cols, rows) = (d.active_map().unwrap().0.cols, d.active_map().unwrap().0.rows);
                d.checkpoint("cells");
                let all: Vec<_> = (0..rows).flat_map(|r| (0..cols).map(move |c| (c, r))).filter(|(c, r)| (c * 5 + r * 3) % 4 < 2).collect();
                d.set_cells(&all.iter().map(|(c, r)| (*c, *r, Cell::of(((c + r) % 2) as usize))).collect::<Vec<_>>());
            };
            lay(&mut d);
            // Another layer whose rows are pushed along the other way.
            d.add_tilemap(Ok(set));
            lay(&mut d);
            let map = d.active_map().unwrap().0.clone();
            d.checkpoint("move");
            d.shift_map(&map, 3, grid.step()[1]);
            let path = dir.join(format!("{n}.tmj"));
            write(&d, &path).unwrap();
            let (back, note) = read(&path, "b", 2).unwrap();
            assert_eq!(note, None);
            let (was, now) = (d.active_layer().pixels.clone(), &back.state.layers[1].pixels);
            assert!((0..40).all(|y| (0..48).all(|x| was.get(x, y) == now.get(x, y))), "{grid:?}");
            let (was, now) = (&d.state.layers[1].pixels, &back.state.layers[0].pixels);
            assert!((0..40).all(|y| (0..48).all(|x| was.get(x, y) == now.get(x, y))), "{grid:?}");
            assert_eq!(back.state.tilesets[0].grid, d.state.tilesets[0].grid);
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn grounds_of_several_kinds_come_back() {
        let dir = scratch("ground");
        for (lean, h) in [(Lean::Square, 7), (Lean::Rows(0), 4), (Lean::Rows(3), 7)] {
            let grid = Grid { cell: [8, h], lean };
            let mut d = Document::new(1, "d", 48, 40, None);
            let tiles = ["#ff0000", "#00ff00"].map(|c| vec![px(c); 56].into()).to_vec();
            d.add_tilemap(Err(Tileset { tiles, ..Tileset::empty(8, 7, Some(grid)) }));
            let id = d.active_map().unwrap().1.id;
            d.mix_ground(id, &[0, 1], crate::ground::Edge::Smooth).unwrap();
            d.rename_ground(id, 0, Some(2), "Grass");
            d.checkpoint("lay");
            d.lay_ground(&[(2, 2)], 0, 2);
            let path = dir.join("g.tmj");
            write(&d, &path).unwrap();
            let (back, note) = read(&path, "b", 2).unwrap();
            assert_eq!(note, None);
            assert_eq!(back.state.tilesets[0].grounds, d.state.tilesets[0].grounds);
            let set: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let hexagons = lean == Lean::Rows(3);
            assert_eq!(set["tilesets"][0]["wangsets"][0]["type"], if hexagons { "mixed" } else { "corner" });
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn cells_are_read_however_they_are_packed() {
        let numbers = [1u32, 2, 0x8000_0003, 0];
        let raw: Vec<u8> = numbers.iter().flat_map(|n| n.to_le_bytes()).collect();
        // The least a zstd file can be: a header, and one block as it is.
        let zstd = [&[0x28, 0xb5, 0x2f, 0xfd, 0x20, 16, 0x81, 0, 0], &raw[..]].concat();
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), Default::default());
        std::io::Write::write_all(&mut gzip, &raw).unwrap();
        let gzip = gzip.finish().unwrap();
        for (packed, how) in [(&raw, ""), (&zstd, "zstd"), (&gzip, "gzip")] {
            let data = json!(crate::base64::encode(packed));
            assert_eq!(cells(&json!({ "compression": how }), &data, 4).unwrap(), numbers, "{how}");
            // No more is unpacked than there are cells.
            assert_eq!(cells(&json!({ "compression": how }), &data, 2).unwrap(), numbers[..2], "{how}");
        }
        assert!(cells(&json!({ "compression": "odd" }), &json!("AAAA"), 1).is_err());
    }
}
