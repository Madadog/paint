//! Animations and tilemaps on their way to other programs: animated GIFs,
//! sprite sheets, numbered pictures, tile sheets, and maps for the Tiled
//! editor.
//!
//! What leaves here is in sRGB at 8 bits per channel, which is what game
//! engines and sprite tools take a picture to be.

use crate::anim::Direction;
use crate::document::{DocState, Document};
use crate::io;
use crate::terrain::Terrain;
use crate::tilemap::{Cell, Tileset};
use crate::tiles::{IRect, TileLayer};
use image::codecs::gif::{GifEncoder, Repeat};
use image::{Delay, Frame, RgbaImage};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What an animation is written as.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameFile {
    #[default]
    Gif,
    Sheet,
    Sequence,
}

impl FrameFile {
    pub const ALL: [FrameFile; 3] = [FrameFile::Gif, FrameFile::Sheet, FrameFile::Sequence];

    pub fn name(self) -> &'static str {
        match self {
            FrameFile::Gif => "Animated GIF",
            FrameFile::Sheet => "Sprite sheet",
            FrameFile::Sequence => "A picture for each frame",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            FrameFile::Gif => "One file that plays anywhere. It holds 256 colours to a frame, and pixels are either there or not.",
            FrameFile::Sheet => "All frames side by side in one PNG, for games",
            FrameFile::Sequence => "PNG files with numbers at the end of their names",
        }
    }

    pub fn extension(self) -> &'static str {
        if self == FrameFile::Gif { "gif" } else { "png" }
    }
}

/// How an animation is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameExport {
    pub file: FrameFile,
    /// Only the frames of this tag.
    pub tag: Option<usize>,
    /// Each pixel becomes a square of this many.
    pub scale: i32,
    /// Sheets: frames to a row, or 0 for a sheet about as wide as high.
    pub columns: i32,
    /// Sheets: clear pixels between the frames.
    pub space: i32,
    /// Sheets: describe them in a JSON file.
    pub data: bool,
    /// GIFs: start over at the end.
    pub forever: bool,
}

impl Default for FrameExport {
    fn default() -> Self {
        Self { file: FrameFile::Gif, tag: None, scale: 1, columns: 0, space: 0, data: true, forever: true }
    }
}

/// Every pixel as a square of `by`.
pub fn enlarged(layer: &TileLayer, by: i32) -> TileLayer {
    let by = by.max(1);
    if by == 1 { layer.clone() } else { layer.remapped(layer.width() * by, layer.height() * by, |x, y| (x / by, y / by)) }
}

/// The frames an export is about, flattened, in sRGB and enlarged, each with
/// its place in the image and how long it is shown.
fn pictures(state: &DocState, what: &FrameExport, order: &[usize]) -> Vec<(usize, Arc<TileLayer>)> {
    let flat = state.flat_frames();
    let convert = state.space.to_srgb();
    let mut made: Vec<(*const TileLayer, Arc<TileLayer>)> = Vec::new();
    let picture = |&n: &usize| {
        let from = Arc::as_ptr(&flat[n]);
        if let Some((_, done)) = made.iter().find(|(p, _)| *p == from) {
            return (n, done.clone());
        }
        let in_srgb = convert.map(|c| c.layer(&flat[n]));
        let done = Arc::new(enlarged(in_srgb.as_ref().unwrap_or(&flat[n]), what.scale));
        made.push((from, done.clone()));
        (n, done)
    };
    order.iter().map(picture).collect()
}

/// The frames of a tag from first to last, or all there are.
fn stretch(state: &DocState, tag: Option<usize>) -> Vec<usize> {
    match tag.and_then(|t| state.tags.get(t)) {
        Some(tag) => (tag.from..=tag.to).collect(),
        None => (0..state.frames.len()).collect(),
    }
}

/// The path with the ending its file should have. One that had to be given
/// it may not be a file that is there: nobody was asked about that one.
fn with_ending(path: &Path, ending: &str) -> Result<PathBuf, String> {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case(ending)) {
        return Ok(path.to_owned());
    }
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(format!(".{ending}"));
    let path = path.with_file_name(name);
    if path.exists() { Err(there_already(&path)) } else { Ok(path) }
}

fn there_already(path: &Path) -> String {
    format!("{} is there already. Pick another name, or move it away first", path.display())
}

/// A file goes beside the main one unasked, so it may only take the place
/// of one that went there with it before.
fn beside(main: &Path, other: PathBuf) -> Result<PathBuf, String> {
    if other.exists() && !main.exists() { Err(there_already(&other)) } else { Ok(other) }
}

/// Write an animation. Says what was written.
pub fn animation(doc: &Document, what: &FrameExport, path: &Path) -> Result<String, String> {
    let path = with_ending(path, what.file.extension())?;
    match what.file {
        FrameFile::Gif => {
            let count = gif(&doc.state, what, &path)?;
            Ok(format!("Wrote {count} frames to {}", path.display()))
        }
        FrameFile::Sheet => {
            let count = sheet(&doc.state, what, &path)?;
            Ok(format!("Wrote a sheet of {count} frames to {}", path.display()))
        }
        FrameFile::Sequence => {
            let count = sequence(&doc.state, what, &path)?;
            Ok(format!("Wrote {count} pictures beside {}", path.display()))
        }
    }
}

/// Write an animated GIF, playing as the tag says it plays.
pub fn gif(state: &DocState, what: &FrameExport, path: &Path) -> Result<usize, String> {
    let order = state.play_order(what.tag);
    let frames = pictures(state, what, &order);
    crate::files::replace(path, |part| write_gif(state, frames, what, part))
}

fn write_gif(state: &DocState, frames: Vec<(usize, Arc<TileLayer>)>, what: &FrameExport, path: &Path) -> Result<usize, String> {
    let file = std::io::BufWriter::new(std::fs::File::create(path).map_err(|e| e.to_string())?);
    // The slowest and best way of choosing colours for frames with too many.
    let mut encoder = GifEncoder::new_with_speed(file, 1);
    encoder.set_repeat(if what.forever { Repeat::Infinite } else { Repeat::Finite(0) }).map_err(|e| e.to_string())?;
    let count = frames.len();
    for (n, picture) in frames {
        let (w, h) = (picture.width() as u32, picture.height() as u32);
        let mut pixels = picture.to_rgba8();
        // A GIF's pixels are there or not.
        for p in pixels.as_chunks_mut::<4>().0 {
            if p[3] < 128 { *p = [0; 4] } else { p[3] = 255 }
        }
        let image = RgbaImage::from_raw(w, h, pixels).ok_or("internal error: bad buffer size")?;
        let delay = Delay::from_numer_denom_ms(state.frames[n].duration, 1);
        encoder.encode_frame(Frame::from_parts(image, 0, 0, delay)).map_err(|e| e.to_string())?;
    }
    Ok(count)
}

/// Where the frames of a sheet go, and how large it is.
fn sheet_places(count: usize, w: i32, h: i32, columns: i32, space: i32) -> (Vec<IRect>, i32, i32) {
    let count = count.max(1) as i32;
    let fitting = (count as f32 * h as f32 / w as f32).sqrt().ceil() as i32;
    let columns = if columns > 0 { columns } else { fitting }.clamp(1, count);
    let rows = (count + columns - 1) / columns;
    let place = |i: i32| {
        let (x, y) = ((i % columns) * (w + space), (i / columns) * (h + space));
        IRect::new(x, y, x + w, y + h)
    };
    ((0..count).map(place).collect(), columns * (w + space) - space, rows * (h + space) - space)
}

fn sheet(state: &DocState, what: &FrameExport, path: &Path) -> Result<usize, String> {
    let order = stretch(state, what.tag);
    let frames = pictures(state, what, &order);
    let (fw, fh) = (state.width * what.scale, state.height * what.scale);
    let (places, w, h) = sheet_places(frames.len(), fw, fh, what.columns, what.space);
    if w.max(h) > 65535 {
        return Err(format!("the sheet would be {w} × {h} pixels, which is too large"));
    }
    let mut out = TileLayer::new(w, h);
    for ((_, picture), at) in frames.iter().zip(&places) {
        let moved = picture.shifted(w, h, at.x0, at.y0);
        moved.for_each_tile(*at, |_, r| {
            for y in r.y0..r.y1 {
                for x in r.x0..r.x1 {
                    out.put(x, y, moved.get(x, y));
                }
            }
        });
    }
    let description = beside(path, path.with_extension("json"))?;
    io::write_png(&out, state.indexed.as_deref(), path)?;
    if what.data {
        let data = describe(state, &order, &places, (w, h), what.scale, path);
        let text = serde_json::to_string_pretty(&data).map_err(|e| e.to_string())?;
        crate::files::replace_with(&description, text.as_bytes())?;
    }
    Ok(frames.len())
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned())
}

/// The description of a sheet, in the form Aseprite writes and many game
/// libraries read.
fn describe(state: &DocState, order: &[usize], places: &[IRect], size: (i32, i32), scale: i32, path: &Path) -> Value {
    let stem = path.file_stem().map_or(String::new(), |n| n.to_string_lossy().into_owned());
    let frames: Vec<Value> = order
        .iter()
        .zip(places)
        .enumerate()
        .map(|(i, (&n, at))| {
            json!({
                "filename": format!("{stem} {i}"),
                "frame": { "x": at.x0, "y": at.y0, "w": at.width(), "h": at.height() },
                "rotated": false,
                "trimmed": false,
                "spriteSourceSize": { "x": 0, "y": 0, "w": at.width(), "h": at.height() },
                "sourceSize": { "w": at.width(), "h": at.height() },
                "duration": state.frames[n].duration,
            })
        })
        .collect();
    let (first, last) = (order.first().copied().unwrap_or(0), order.last().copied().unwrap_or(0));
    let tags: Vec<Value> = state
        .tags
        .iter()
        .filter(|t| t.from >= first && t.to <= last)
        .map(|t| {
            let direction = match t.direction {
                Direction::Forward => "forward",
                Direction::Reverse => "reverse",
                Direction::PingPong => "pingpong",
            };
            json!({ "name": t.name, "from": t.from - first, "to": t.to - first, "direction": direction })
        })
        .collect();
    json!({
        "frames": frames,
        "meta": {
            "app": "Specks",
            "version": env!("CARGO_PKG_VERSION"),
            "image": file_name(path),
            "format": "RGBA8888",
            "size": { "w": size.0, "h": size.1 },
            "scale": scale.to_string(),
            "frameTags": tags,
        },
    })
}

/// The files a numbered series goes to: `walk.png` gives `walk-01.png` and
/// so on, with as many digits as the last needs.
fn numbered(path: &Path, count: usize) -> Vec<PathBuf> {
    let stem = path.file_stem().map_or(String::new(), |n| n.to_string_lossy().into_owned());
    let digits = count.to_string().len().max(2);
    (1..=count).map(|n| path.with_file_name(format!("{stem}-{n:0digits$}.png"))).collect()
}

fn sequence(state: &DocState, what: &FrameExport, path: &Path) -> Result<usize, String> {
    let frames = pictures(state, what, &stretch(state, what.tag));
    let files = numbered(path, frames.len());
    // The dialog asked about one name; these are others.
    if let Some(there) = files.iter().find(|f| f.exists()) {
        return Err(there_already(there));
    }
    for ((_, picture), file) in frames.iter().zip(&files) {
        io::write_png(picture, state.indexed.as_deref(), file)?;
    }
    Ok(frames.len())
}

fn sheet_in_srgb(doc: &Document, set: &Tileset) -> TileLayer {
    let sheet = set.sheet(set.sheet_columns());
    match doc.state.space.to_srgb() {
        Some(convert) => convert.layer(&sheet),
        None => sheet,
    }
}

/// Write a set of tiles as one picture.
pub fn tileset(doc: &Document, id: u64, path: &Path) -> Result<String, String> {
    let set = doc.state.tileset(id).ok_or("the tileset is gone")?;
    if set.tiles.is_empty() {
        return Err("the tileset is empty".to_owned());
    }
    let path = with_ending(path, "png")?;
    io::write_png(&sheet_in_srgb(doc, set), doc.state.indexed.as_deref(), &path)?;
    Ok(format!("Wrote {} tiles to {}", set.tiles.len(), path.display()))
}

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

/// Write the tilemap layers as a map for the Tiled editor, with a picture
/// beside it for each set of tiles.
pub fn tiled(doc: &Document, path: &Path) -> Result<String, String> {
    let path = with_ending(path, "tmj")?;
    let state = &doc.state;
    // A map has one grid: that of the active layer, or of the lowest one.
    let lead = doc.active_layer().map.as_ref().or(state.layers.iter().find_map(|l| l.map.as_ref()));
    let Some(lead) = lead else { return Err("the image has no tilemap layer".to_owned()) };
    let tile = lead.tile;
    let fits = |l: &&crate::document::Layer| l.map.as_ref().is_some_and(|m| m.tile == tile);
    let layers: Vec<_> = state.layers.iter().filter(fits).collect();
    let left_out = state.layers.iter().filter(|l| l.map.is_some()).count() - layers.len();
    let columns = layers.iter().filter_map(|l| l.map.as_ref()).map(|m| m.cols).max().unwrap_or(1);
    let rows = layers.iter().filter_map(|l| l.map.as_ref()).map(|m| m.rows).max().unwrap_or(1);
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
            "wangsets": set.terrains.iter().map(wang_set).collect::<Vec<_>>(),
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
            let data: Vec<u32> = (0..rows * columns).map(|n| number(map.get(n % columns, n / columns))).collect();
            Some(json!({
                "id": i + 1,
                "name": layer.name,
                "type": "tilelayer",
                "width": columns,
                "height": rows,
                "x": 0,
                "y": 0,
                "offsetx": map.origin[0],
                "offsety": map.origin[1],
                "opacity": layer.opacity,
                "visible": layer.visible,
                "data": data,
            }))
        })
        .collect();
    let count = rows_of_cells.len();
    let map = json!({
        "type": "map",
        "version": "1.10",
        "orientation": "orthogonal",
        "renderorder": "right-down",
        "infinite": false,
        "width": columns,
        "height": rows,
        "tilewidth": tile[0],
        "tileheight": tile[1],
        "nextlayerid": count + 1,
        "nextobjectid": 1,
        "layers": rows_of_cells,
        "tilesets": sets,
    });
    crate::files::replace_with(&path, &serde_json::to_vec(&map).map_err(|e| e.to_string())?)?;
    let note = if left_out > 0 { format!(". Left out {left_out} with tiles of another size") } else { String::new() };
    Ok(format!("Wrote {count} tilemap layer{} to {}{note}", if count == 1 { "" } else { "s" }, path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::Tag;
    use crate::color::{Px, Rgba};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("specks-export-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn px(hex: &str) -> Px {
        Rgba::parse_hex(hex).unwrap().to_px()
    }

    /// Three frames of 8 × 6: a dot that moves along and changes colour.
    fn walk() -> Document {
        let mut d = Document::new(1, "walk", 8, 6, None);
        for (n, c) in ["#ff0000", "#00ff00", "#0000ff"].iter().enumerate() {
            if n > 0 {
                d.add_frame(false);
            }
            d.active_layer_mut().pixels.put(n as i32, 2, px(c));
            d.set_duration(n..=n, 100 * (n as u32 + 1));
        }
        d
    }

    #[test]
    fn a_gif_comes_back_as_it_was() {
        let d = walk();
        let path = scratch("gif").join("walk.gif");
        animation(&d, &FrameExport { scale: 2, ..Default::default() }, &path).unwrap();
        let back = io::load(&path, 2).unwrap();
        assert_eq!((back.width(), back.height(), back.state.frames.len()), (16, 12, 3));
        assert_eq!(back.state.frames.iter().map(|f| f.duration).collect::<Vec<_>>(), [100, 200, 300]);
        let flat = back.state.flat_frames();
        assert_eq!((flat[1].get(2, 4), flat[1].get(3, 5), flat[1].get(0, 4)), (px("#00ff00"), px("#00ff00"), [0; 4]));
        assert_eq!(flat[2].get(4, 4), px("#0000ff"));
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn a_tag_plays_its_own_way() {
        let mut d = walk();
        d.state.tags.push(Tag { name: "to and fro".to_owned(), from: 0, to: 2, direction: Direction::PingPong });
        let path = scratch("tag").join("t.gif");
        assert_eq!(gif(&d.state, &FrameExport { tag: Some(0), ..Default::default() }, &path).unwrap(), 4);
        assert_eq!(io::load(&path, 2).unwrap().state.flat_frames()[3].get(1, 2), px("#00ff00"));
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn sheets_say_where_their_frames_are() {
        let (places, w, h) = sheet_places(5, 10, 10, 0, 2);
        assert_eq!((places.len(), w, h), (5, 34, 22));
        assert_eq!(places[4], IRect::new(12, 12, 22, 22));
        assert_eq!(sheet_places(3, 10, 10, 8, 0).1, 30, "no wider than the frames there are");

        let mut d = walk();
        d.state.tags.push(Tag { name: "end".to_owned(), from: 1, to: 2, direction: Direction::Reverse });
        let path = scratch("sheet").join("walk.png");
        animation(&d, &FrameExport { file: FrameFile::Sheet, columns: 2, space: 1, ..Default::default() }, &path).unwrap();
        let sheet = io::load(&path, 2).unwrap();
        assert_eq!((sheet.width(), sheet.height()), (17, 13));
        assert_eq!(sheet.active_layer().pixels.get(10, 2), px("#00ff00"));
        assert_eq!(sheet.active_layer().pixels.get(2, 9), px("#0000ff"));
        let data: Value = serde_json::from_slice(&std::fs::read(path.with_extension("json")).unwrap()).unwrap();
        assert_eq!(data["frames"][2]["frame"], json!({ "x": 0, "y": 7, "w": 8, "h": 6 }));
        assert_eq!(data["frames"][1]["duration"], 200);
        assert_eq!(data["meta"]["frameTags"][0], json!({ "name": "end", "from": 1, "to": 2, "direction": "reverse" }));
        assert_eq!(data["meta"]["image"], "walk.png");
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn numbered_pictures_do_not_write_over_others() {
        let d = walk();
        let path = scratch("series").join("walk.png");
        let what = FrameExport { file: FrameFile::Sequence, ..Default::default() };
        animation(&d, &what, &path).unwrap();
        assert_eq!(io::load(&path.with_file_name("walk-02.png"), 2).unwrap().active_layer().pixels.get(1, 2), px("#00ff00"));
        assert!(animation(&d, &what, &path).unwrap_err().contains("walk-01.png"));
        // Nor does a sheet's description, or a name that was only completed.
        let named = path.with_file_name("other");
        std::fs::write(path.with_file_name("other.png"), "mine").unwrap();
        let sheet = FrameExport { file: FrameFile::Sheet, ..Default::default() };
        assert!(animation(&d, &sheet, &named).is_err());
        std::fs::write(path.with_file_name("third.json"), "mine").unwrap();
        assert!(animation(&d, &sheet, &path.with_file_name("third.png")).is_err());
        assert_eq!(std::fs::read_to_string(path.with_file_name("third.json")).unwrap(), "mine");
        assert_eq!(numbered(Path::new("/x/a.png"), 120)[0], Path::new("/x/a-001.png"));
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn maps_go_to_tiled_with_their_tiles() {
        let mut d = Document::new(1, "map", 32, 16, None);
        let tiles = vec![vec![px("#ff0000"); 64].into(), vec![px("#00ff00"); 64].into()];
        d.add_tilemap(Err(Tileset { id: 0, name: "ground".to_owned(), w: 8, h: 8, tiles, terrains: Vec::new() }));
        d.checkpoint("cells");
        d.set_cells(&[(0, 0, Cell::of(1)), (3, 1, Cell::of(0).flipped(false))]);
        let path = scratch("tiled").join("map.tmj");
        tiled(&d, &path).unwrap();
        let map: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!((&map["width"], &map["height"], &map["tilewidth"]), (&json!(4), &json!(2), &json!(8)));
        assert_eq!(map["layers"][0]["data"], json!([2, 0, 0, 0, 0, 0, 0, 1u32 | Cell::FLIP_X]));
        assert_eq!(map["tilesets"][0]["image"], "map-tiles.png");
        let sheet = io::load(&path.with_file_name("map-tiles.png"), 2).unwrap();
        assert_eq!((sheet.width(), sheet.active_layer().pixels.get(9, 0)), (16, px("#00ff00")));
        assert!(tiled(&walk(), &path).is_err());
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }
}
