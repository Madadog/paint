//! Animations and tilemaps on their way to other programs: animated GIFs,
//! sprite sheets, numbered pictures and tile sheets. (Maps for the Tiled
//! editor are in [`crate::tiled`].)
//!
//! What leaves here is in sRGB at 8 bits per channel, which is what game
//! engines and sprite tools take a picture to be.

use crate::anim::Direction;
use crate::document::{DocState, Document};
use crate::io;
use crate::tilemap::Tileset;
use crate::tiles::{IRect, TileLayer};
use crate::video::vp8::{CLEAN, Packer, Picture};
use crate::video::{Film, LARGEST, webm};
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
    Video,
    Sheet,
    Sequence,
}

impl FrameFile {
    pub const ALL: [FrameFile; 4] = [FrameFile::Gif, FrameFile::Video, FrameFile::Sheet, FrameFile::Sequence];

    pub fn name(self) -> &'static str {
        match self {
            FrameFile::Gif => "Animated GIF",
            FrameFile::Video => "WebM video",
            FrameFile::Sheet => "Sprite sheet",
            FrameFile::Sequence => "A picture for each frame",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            FrameFile::Gif => "One file that plays anywhere. It holds 256 colours to a frame, and pixels are either there or not.",
            FrameFile::Video => {
                "Plays in browsers and most players, in all its colours. What can be seen through gets a white ground, and fine lines in strong colours blur a little: a larger scale helps. It has no sound."
            }
            FrameFile::Sheet => "All frames side by side in one PNG, for games",
            FrameFile::Sequence => "PNG files with numbers at the end of their names",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            FrameFile::Gif => "gif",
            FrameFile::Video => "webm",
            FrameFile::Sheet | FrameFile::Sequence => "png",
        }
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
pub(crate) fn with_ending(path: &Path, ending: &str) -> Result<PathBuf, String> {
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
pub(crate) fn beside(main: &Path, other: PathBuf) -> Result<PathBuf, String> {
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
        FrameFile::Video => {
            let count = video(&doc.state, what, &path)?;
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

/// Write a video, playing once as the tag says it plays.
fn video(state: &DocState, what: &FrameExport, path: &Path) -> Result<usize, String> {
    let frames = pictures(state, what, &state.play_order(what.tag));
    let (w, h) = frames.first().map_or((1, 1), |(_, p)| (p.width(), p.height()));
    if w.max(h) > LARGEST {
        return Err(format!("videos can be {LARGEST} pixels wide and high, and this would be {w} × {h}"));
    }
    let mut packer = Packer::new(w, h, CLEAN);
    let mut film = Film { w, h, frames: Vec::new() };
    let (mut times, mut now) = (Vec::new(), 0);
    for (n, picture) in &frames {
        let on_white =
            |p: &[u8; 4]| [0, 1, 2].map(|c| ((u32::from(p[c]) * u32::from(p[3]) + 255 * (255 - u32::from(p[3])) + 127) / 255) as u8);
        let rgb: Vec<[u8; 3]> = picture.to_rgba8().as_chunks::<4>().0.iter().map(on_white).collect();
        let packed = packer.pack(Picture::from_rgb(&rgb, w, h), false);
        film.frames.push(packed.unwrap_or_else(|| packer.again()));
        times.push(now);
        now += u64::from(state.frames[*n].duration);
    }
    // Some players are done as soon as the last frame begins.
    let last = times.last().copied().unwrap_or(0);
    film.frames.push(packer.again());
    times.extend([(last + now) / 2, now]);
    crate::files::replace_with(path, &webm::write(&film, &times))?;
    Ok(frames.len())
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

pub(crate) fn file_name(path: &Path) -> String {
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

pub(crate) fn sheet_in_srgb(doc: &Document, set: &Tileset) -> TileLayer {
    let sheet = set.sheet(set.sheet_columns());
    match doc.state.space.to_srgb() {
        Some(convert) => convert.layer(&sheet),
        None => sheet,
    }
}

/// How the layers of an image go to a file each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LayerExport {
    /// What a group holds is one picture.
    pub groups: bool,
    /// Each is cut down to what is painted.
    pub trimmed: bool,
    /// Those that are hidden too.
    pub hidden: bool,
}

/// The rows that go to a file each: the lowest and the highest of each, which
/// are one and the same unless it is a group.
fn apart(state: &DocState, what: &LayerExport) -> Vec<(usize, usize)> {
    let whole = |i: usize| what.groups && state.layers[i].group.is_some();
    let seen = |i: usize| what.hidden || state.shown(i);
    (0..state.layers.len())
        .filter(|&i| state.layers[i].has_paint() || whole(i))
        .filter(|&i| state.layers[i].quick.is_none() && seen(i) && !state.groups_over(i).any(whole))
        .map(|i| (if whole(i) { state.unit_start(i) } else { i }, i))
        .collect()
}

/// Write each layer as a picture of its own, beside the file that is named:
/// its name, a number from the bottom up, and what the layer is called.
pub fn layers(doc: &Document, what: &LayerExport, path: &Path) -> Result<String, String> {
    let state = &doc.state;
    let convert = state.space.to_srgb();
    let rows = apart(state, what);
    let mut pictures = Vec::new();
    for (from, to) in rows {
        let mut layers = state.layers[from..=to].to_vec();
        let depth = state.layers[to].depth;
        layers.iter_mut().for_each(|l| l.depth -= depth);
        let top = layers.last_mut().expect("there is one");
        (top.visible, top.clip, top.blend) = (true, false, crate::blend::BlendMode::Normal);
        let name: String = top.name.chars().map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '-' } else { c }).take(60).collect();
        let flat = state.flattened(layers);
        let flat = convert.as_ref().map(|c| c.layer(&flat)).unwrap_or(flat);
        let bounds = flat.content_bounds();
        if bounds.is_empty() {
            continue;
        }
        let flat = if what.trimmed { flat.shifted(bounds.width(), bounds.height(), -bounds.x0, -bounds.y0) } else { flat };
        pictures.push((name.trim().trim_end_matches('.').to_owned(), flat));
    }
    if pictures.is_empty() {
        return Err("no layer has anything on it".to_owned());
    }
    let files: Vec<PathBuf> = numbered(path, pictures.len())
        .iter()
        .zip(&pictures)
        .map(|(file, (name, _))| match file.file_stem() {
            Some(stem) if !name.is_empty() => file.with_file_name(format!("{}-{name}.png", stem.to_string_lossy())),
            _ => file.clone(),
        })
        .collect();
    // The dialog asked about one name; these are others.
    if let Some(there) = files.iter().find(|f| f.exists()) {
        return Err(there_already(there));
    }
    for ((_, picture), file) in pictures.iter().zip(&files) {
        io::write_png(picture, state.indexed.as_deref(), file)?;
    }
    Ok(format!("Wrote {} layers beside {}", files.len(), path.display()))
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

    #[test]
    fn every_layer_goes_to_a_file_of_its_own() {
        let mut d = Document::new(1, "parts", 20, 10, None);
        let dot = |d: &mut Document, x: i32, name: &str| {
            d.active_layer_mut().name = name.to_owned();
            d.target_mut().put(x, 4, px("#ff0000"));
        };
        dot(&mut d, 2, "low");
        d.add_layer();
        dot(&mut d, 5, "a/b");
        d.add_layer();
        dot(&mut d, 9, "high");
        d.active_layer_mut().visible = false;
        d.add_layer();
        d.active_layer_mut().name = "empty".to_owned();
        let dir = scratch("layers");
        let names = |what: &LayerExport, name: &str| {
            layers(&d, what, &dir.join(name)).unwrap();
            let mut made: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
            made.retain(|n| n.starts_with(name.trim_end_matches(".png")));
            made.sort();
            made
        };
        assert_eq!(names(&LayerExport::default(), "one.png"), ["one-01-low.png", "one-02-a-b.png"]);
        let all = LayerExport { trimmed: true, hidden: true, groups: false };
        assert_eq!(names(&all, "two.png").len(), 3);
        let size = |name: &str| image::image_dimensions(dir.join(name)).unwrap();
        assert_eq!((size("one-01-low.png"), size("two-03-high.png")), ((20, 10), (1, 1)));
        assert!(layers(&d, &all, &dir.join("two.png")).unwrap_err().contains("there already"));
        // Two in a group are one picture.
        d.state.layers[2].visible = true;
        d.state.active = 2;
        d.group_layer();
        let top = d.state.layers.iter().position(|l| l.group.is_some()).unwrap();
        d.state.layers[top - 2].depth = 1;
        d.state.layers[top - 2].clip = false;
        let what = LayerExport { groups: true, ..Default::default() };
        let rows = apart(&d.state, &what);
        assert!(rows.contains(&(top - 2, top)) && !rows.iter().any(|r| *r == (top - 1, top - 1)), "{rows:?}");
        std::fs::remove_dir_all(dir).ok();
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
    fn a_video_shows_the_frames_on_white() {
        let d = walk();
        let path = scratch("video").join("walk.webm");
        animation(&d, &FrameExport { file: FrameFile::Video, scale: 8, ..Default::default() }, &path).unwrap();
        let film = webm::read(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!((film.w, film.h, film.frames.len()), (d.width() * 8, d.height() * 8, d.state.frames.len() + 1));
        let mut unpacker = crate::video::vp8::Unpacker::new(film.w, film.h);
        for (n, frame) in film.frames.iter().enumerate().take(d.state.frames.len()) {
            let shown = unpacker.unpack(&frame.bytes).unwrap().rgb(film.w, film.h);
            let flat = d.state.flat_frames()[n].to_rgba8();
            for (i, p) in flat.as_chunks::<4>().0.iter().enumerate() {
                let (x, y) = (i as i32 % d.width() * 8 + 4, i as i32 / d.width() * 8 + 4);
                let want = if p[3] == 0 { [255; 3] } else { [p[0], p[1], p[2]] };
                let got = shown[(y * film.w + x) as usize];
                assert!(want.iter().zip(got).all(|(a, b)| a.abs_diff(b) < 12), "{n} {x} {y} {want:?} {got:?}");
            }
        }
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
}
