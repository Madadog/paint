//! How an image came to be, as a film: a picture of it is taken whenever it
//! has changed, no more than twice a second, and the film is kept with it.
//!
//! The pictures are taken on a thread of their own, from copies of the image
//! that share its pixels, so that painting never waits for one.

use crate::colorspace::ColorSpace;
use crate::composite::{MAX_LOD, Source, render_cells};
use crate::document::{DocId, DocState, StrokeOverlay};
use crate::proof::Way;
use crate::tiles::{IRect, TILE, TILE_SHIFT};
use crate::video::vp8::{FINE, Packer, Picture, Unpacker};
use crate::video::{Film, Packed, webm};
use eframe::egui::{self, Color32};
use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};

/// Seconds between two pictures, at least.
pub const EVERY: f64 = 0.5;
/// How many of them a second of film has.
pub const RATE: usize = 30;
/// How long the finished picture stays at the end, in milliseconds.
const HOLD: u64 = 2000;
/// What the longer side of a film can be, in pixels.
pub const SIZES: [(i32, &str); 3] = [(720, "Small"), (1280, "Medium"), (1920, "Large")];
/// What is beside an image that has another shape than the film.
const BARS: [u8; 3] = [40; 3];

/// The film of an image so far.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Recording {
    pub film: Film,
    /// It goes on as the image does.
    pub on: bool,
    /// Which one it is, among all that were begun or read.
    pub id: u64,
}

impl Recording {
    /// A new one for an image of this size. The film is as large as the
    /// image or smaller; small images are enlarged by a whole number.
    pub fn new(w: i32, h: i32, longest: i32) -> Recording {
        let scale = fit(w, h, longest, longest);
        let side = |n: i32| (((n as f32 * scale / 2.0).round() as i32) * 2).clamp(16, longest);
        Recording { film: Film { w: side(w), h: side(h), frames: Vec::new() }, on: true, id: fresh() }
    }

    /// One from a file.
    pub fn read(data: &[u8], on: bool) -> Result<Recording, String> {
        Ok(Recording { film: webm::read(data)?, on, id: fresh() })
    }

    /// As a file, to go on with later.
    pub fn file(&self) -> Vec<u8> {
        webm::write(&self.film, &even(self.film.frames.len(), 0))
    }
}

fn fresh() -> u64 {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    LAST.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// When each of so many frames is shown, and when the last is over.
fn even(count: usize, hold: u64) -> Vec<u64> {
    let mut times: Vec<u64> = (0..=count).map(|i| (i * 1000 / RATE) as u64).collect();
    times[count] += hold;
    times
}

/// By how much to scale an image for it to fit: as a whole number if it gets
/// larger.
fn fit(w: i32, h: i32, in_w: i32, in_h: i32) -> f32 {
    let scale = (in_w as f32 / w.max(1) as f32).min(in_h as f32 / h.max(1) as f32);
    if scale >= 1.0 { scale.floor() } else { scale }
}

// ----------------------------------------------------------------- filming

/// Takes the pictures of one image.
struct Camera {
    id: u64,
    w: i32,
    h: i32,
    packer: Packer,
    /// The image's size when the last was taken.
    of: (i32, i32),
    /// The image at a half, a quarter… of its size, in whole cells.
    small: Vec<Color32>,
    /// What the film shows.
    shown: Vec<[u8; 3]>,
}

impl Camera {
    fn new(id: u64, w: i32, h: i32) -> Camera {
        let shown = vec![BARS; (w * h) as usize];
        Camera { id, w, h, packer: Packer::new(w, h, FINE), of: (0, 0), small: Vec::new(), shown }
    }

    /// Take a picture, where something has changed in `rect`. None if it
    /// looks the same as the last.
    fn take(&mut self, src: Source<'_>, mut rect: IRect) -> Option<Packed> {
        let (w, h) = (src.state.width, src.state.height);
        let scale = fit(w, h, self.w, self.h);
        let lod = ((1.0 / scale).log2().floor().max(0.0) as u8).min(MAX_LOD);
        let (cells_w, cells_h) = ((w + TILE - 1) >> TILE_SHIFT, (h + TILE - 1) >> TILE_SHIFT);
        let n = (TILE >> lod) as usize;
        let stride = cells_w as usize * n;
        if self.of != (w, h) {
            self.of = (w, h);
            self.small = vec![Color32::TRANSPARENT; stride * cells_h as usize * n];
            self.shown.fill(BARS);
            rect = IRect::from_size(w, h);
        }
        let rect = rect.intersect(IRect::from_size(w, h));
        if !rect.is_empty() {
            let (x0, y0, x1, y1) =
                (rect.x0 >> TILE_SHIFT, rect.y0 >> TILE_SHIFT, ((rect.x1 - 1) >> TILE_SHIFT) + 1, ((rect.y1 - 1) >> TILE_SHIFT) + 1);
            let way = Way::find(&src.state.space, &ColorSpace::srgb(), None);
            let (pixels, [across, _]) = render_cells(src, x0, y0, x1, y1, lod, way.as_ref());
            for (i, row) in pixels.chunks_exact(across.max(1)).enumerate() {
                let at = (y0 as usize * n + i) * stride + x0 as usize * n;
                self.small[at..at + across].copy_from_slice(row);
            }
            self.scale(rect, scale, lod, stride);
        }
        self.packer.pack(Picture::from_rgb(&self.shown, self.w, self.h), false)
    }

    /// Bring a part of what is shown up to date.
    fn scale(&mut self, rect: IRect, scale: f32, lod: u8, stride: usize) {
        let (w, h) = self.of;
        // Where the image lies in the film, in the middle.
        let size = |n: i32, of: i32| ((n as f32 * scale).round() as i32).clamp(1, of);
        let (wide, high) = (size(w, self.w), size(h, self.h));
        let (left, top) = ((self.w - wide) / 2, (self.h - high) / 2);
        let small = [(w as f32 / (1 << lod) as f32), (h as f32 / (1 << lod) as f32)];
        // Which of the small pixels each of the film's takes in, and how much
        // of each.
        let spans = |from: i32, to: i32, size: i32, small: f32| -> Vec<(usize, Vec<f32>)> {
            let step = small / size as f32;
            let first = ((from as f32 * scale).floor() as i32 - 1).clamp(0, size);
            let end = ((to as f32 * scale).ceil() as i32 + 1).clamp(0, size);
            (first..end)
                .map(|i| {
                    let (a, b) = (i as f32 * step, (i + 1) as f32 * step);
                    if step <= 1.0 {
                        return (((a + b) / 2.0) as usize, vec![1.0]);
                    }
                    let (from, to) = (a.floor() as usize, (b.ceil().min(small.ceil())) as usize);
                    (from, (from..to.max(from + 1)).map(|k| (b.min((k + 1) as f32) - a.max(k as f32)).max(0.0)).collect())
                })
                .collect()
        };
        let first = |from: i32, size: i32| ((from as f32 * scale).floor() as i32 - 1).clamp(0, size);
        let (fx, fy) = (first(rect.x0, wide), first(rect.y0, high));
        let (columns, rows) = (spans(rect.x0, rect.x1, wide, small[0]), spans(rect.y0, rect.y1, high, small[1]));
        for (j, (y0, down)) in rows.iter().enumerate() {
            for (i, (x0, across)) in columns.iter().enumerate() {
                let (mut sum, mut all) = ([0.0f32; 3], 0.0);
                for (k, v) in down.iter().enumerate() {
                    for (l, u) in across.iter().enumerate() {
                        let p = self.small.get((y0 + k) * stride + x0 + l).copied().unwrap_or_default();
                        // What can be seen through is on white.
                        let white = 255.0 - f32::from(p.a());
                        for (s, c) in sum.iter_mut().zip([p.r(), p.g(), p.b()]) {
                            *s += (f32::from(c) + white) * u * v;
                        }
                        all += u * v;
                    }
                }
                let at = (top + fy + j as i32) * self.w + left + fx + i as i32;
                self.shown[at as usize] = sum.map(|s| (s / all.max(1e-6) + 0.5) as u8);
            }
        }
    }
}

/// An image as it is, to take a picture of.
pub struct Shot {
    pub doc: DocId,
    /// Which recording it is for, and how large that is.
    pub id: u64,
    pub size: (i32, i32),
    pub state: DocState,
    pub stroke: Option<StrokeOverlay>,
    /// Where it may have changed.
    pub rect: IRect,
}

/// What the thread that takes the pictures is told.
enum Job {
    Take(Box<Shot>),
    /// The image has been closed.
    Forget(DocId),
}

/// That thread.
pub struct Recorder {
    jobs: Sender<Job>,
    done: Receiver<(DocId, u64, Option<Packed>)>,
    /// Those that one is being taken of.
    busy: Vec<DocId>,
}

impl Recorder {
    pub fn new(ctx: egui::Context) -> Recorder {
        let (jobs, queue) = channel::<Job>();
        let (tx, done) = channel();
        std::thread::Builder::new()
            .name("time-lapse".to_owned())
            .spawn(move || {
                let mut cameras: HashMap<DocId, Camera> = HashMap::new();
                for job in queue {
                    let shot = match job {
                        Job::Take(shot) => *shot,
                        Job::Forget(doc) => {
                            cameras.remove(&doc);
                            continue;
                        }
                    };
                    let Shot { doc, id, size: (w, h), mut state, stroke, rect } = shot;
                    state.settle_quick_mask();
                    let camera = cameras.entry(doc).or_insert_with(|| Camera::new(id, w, h));
                    if camera.id != id {
                        *camera = Camera::new(id, w, h);
                    }
                    let packed = camera.take(Source { state: &state, overlay: stroke.as_ref() }, rect);
                    if tx.send((doc, id, packed)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            })
            .map_err(|e| log::warn!("there will be no time-lapses: {e}"))
            .ok();
        Recorder { jobs, done, busy: Vec::new() }
    }

    pub fn is_busy(&self, doc: DocId) -> bool {
        self.busy.contains(&doc)
    }

    pub fn take(&mut self, shot: Shot) {
        let doc = shot.doc;
        if self.jobs.send(Job::Take(Box::new(shot))).is_ok() {
            self.busy.push(doc);
        }
    }

    pub fn forget(&mut self, doc: DocId) {
        self.jobs.send(Job::Forget(doc)).ok();
    }

    /// A picture that has been taken: of which image, and for which
    /// recording.
    pub fn taken(&mut self) -> Option<(DocId, u64, Option<Packed>)> {
        let taken = self.done.try_recv().ok()?;
        self.busy.retain(|d| *d != taken.0);
        Some(taken)
    }
}

// ------------------------------------------------------------------ saving

/// How to save a recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cut {
    pub gif: bool,
    /// No longer than this many seconds.
    pub seconds: Option<u32>,
}

impl Cut {
    pub fn extension(self) -> &'static str {
        if self.gif { "gif" } else { "webm" }
    }

    /// A GIF takes much more room, and has fewer frames for it.
    fn rate(self) -> usize {
        if self.gif { RATE / 2 } else { RATE }
    }

    /// How many of a recording's frames go in.
    fn frames(self, count: usize) -> usize {
        let count = if self.gif { count.div_ceil(2) } else { count };
        self.seconds.map_or(count, |s| count.min(s as usize * self.rate()))
    }

    /// How long it gets, in seconds.
    pub fn lasts(self, count: usize) -> f32 {
        self.frames(count) as f32 / self.rate() as f32 + HOLD as f32 / 1000.0
    }

    /// Which frame is the `n`th: the first and the last are always there.
    pub fn nth(self, n: usize, count: usize) -> usize {
        let frames = self.frames(count);
        if frames < 2 { count - 1 } else { n * (count - 1) / (frames - 1) }
    }
}

/// A GIF's longer side.
const GIF_SIDE: u32 = 640;

/// Write a recording to a file to show. Says what was written.
pub fn save(recording: &Recording, cut: Cut, path: &Path) -> Result<String, String> {
    let film = &recording.film;
    let count = film.frames.len();
    if count == 0 {
        return Err("nothing has been recorded yet".to_owned());
    }
    let frames = cut.frames(count);
    let path = crate::export::with_ending(path, cut.extension())?;
    crate::files::replace(&path, |part| if cut.gif { write_gif(film, cut, part) } else { write_webm(film, cut, part) })?;
    Ok(format!("Wrote {frames} frames, {:.0} seconds, to {}", cut.lasts(count), path.display()))
}

/// Give the chosen frames of a film one after another.
fn each(film: &Film, cut: Cut, mut show: impl FnMut(usize, &Picture) -> Result<(), String>) -> Result<(), String> {
    let mut unpacker = Unpacker::new(film.w, film.h);
    let count = film.frames.len();
    let mut n = 0;
    for (i, frame) in film.frames.iter().enumerate() {
        let picture = unpacker.unpack(&frame.bytes)?;
        while n < cut.frames(count) && cut.nth(n, count) == i {
            show(n, picture)?;
            n += 1;
        }
    }
    Ok(())
}

fn write_webm(film: &Film, cut: Cut, path: &Path) -> Result<(), String> {
    let mut packer = Packer::new(film.w, film.h, FINE);
    let mut out = if cut.frames(film.frames.len()) == film.frames.len() {
        film.clone()
    } else {
        let mut out = Film { frames: Vec::new(), ..*film };
        each(film, cut, |n, picture| {
            // A whole one every ten seconds, to jump to.
            let packed = packer.pack(picture.clone(), n % (RATE * 10) == 0);
            out.frames.push(packed.unwrap_or_else(|| packer.again()));
            Ok(())
        })?;
        out
    };
    // Some players take no notice of how long the last frame is to stay.
    for _ in 0..HOLD as usize * RATE / 1000 {
        out.frames.push(packer.again());
    }
    std::fs::write(path, webm::write(&out, &even(out.frames.len(), 0))).map_err(|e| e.to_string())
}

fn write_gif(film: &Film, cut: Cut, path: &Path) -> Result<(), String> {
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Delay, Frame, Rgba, RgbaImage, imageops};
    let file = std::io::BufWriter::new(std::fs::File::create(path).map_err(|e| e.to_string())?);
    let mut encoder = GifEncoder::new_with_speed(file, 10);
    encoder.set_repeat(Repeat::Infinite).map_err(|e| e.to_string())?;
    let (w, h) = (film.w as u32, film.h as u32);
    let scale = (GIF_SIDE as f32 / w.max(h) as f32).min(1.0);
    let small = |n: u32| ((n as f32 * scale).round() as u32).max(1);
    let last = cut.frames(film.frames.len()) - 1;
    each(film, cut, |n, picture| {
        let rgb = picture.rgb(film.w, film.h);
        let mut image = RgbaImage::from_fn(w, h, |x, y| {
            let [r, g, b] = rgb[(y * w + x) as usize];
            Rgba([r, g, b, 255])
        });
        if scale < 1.0 {
            image = imageops::resize(&image, small(w), small(h), imageops::FilterType::Triangle);
        }
        let time = 1000 / cut.rate() as u32 + if n == last { HOLD as u32 } else { 0 };
        encoder.encode_frame(Frame::from_parts(image, 0, 0, Delay::from_numer_denom_ms(time, 1))).map_err(|e| e.to_string())
    })
}

// ----------------------------------------------------------------- showing

/// Plays a recording in the program.
pub struct Player {
    id: u64,
    unpacker: Unpacker,
    /// The next frame to unpack.
    at: usize,
    started: f64,
}

impl Player {
    pub fn new(recording: &Recording, now: f64) -> Player {
        let film = &recording.film;
        Player { id: recording.id, unpacker: Unpacker::new(film.w, film.h), at: 0, started: now }
    }

    /// The picture for now, if it is another than before. None at all when
    /// the film is over.
    pub fn show(&mut self, recording: &Recording, cut: Cut, now: f64) -> Option<Option<Vec<[u8; 3]>>> {
        let film = &recording.film;
        let count = film.frames.len();
        let n = ((now - self.started) * cut.rate() as f64) as usize;
        if self.id != recording.id || count == 0 || (self.at >= count && n > cut.frames(count)) {
            return None;
        }
        let to = cut.nth(n.min(cut.frames(count).saturating_sub(1)), count);
        let begun = std::time::Instant::now();
        let mut picture = None;
        while self.at <= to {
            picture = Some(self.unpacker.unpack(&film.frames[self.at].bytes).ok()?.clone());
            self.at += 1;
            // Rather fall behind than stop everything else.
            if begun.elapsed().as_millis() > 12 {
                break;
            }
        }
        Some(picture.map(|p| p.rgb(film.w, film.h)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;
    use crate::document::Document;

    fn painted(w: i32, h: i32) -> Document {
        Document::new(1, "Test", w, h, Some(Rgba::WHITE))
    }

    fn square(doc: &mut Document, rect: IRect, color: Rgba) {
        let px = color.to_px();
        for y in rect.y0..rect.y1 {
            for x in rect.x0..rect.x1 {
                doc.active_layer_mut().pixels.put(x, y, px);
            }
        }
    }

    fn last(film: &Film) -> Vec<[u8; 3]> {
        let mut unpacker = Unpacker::new(film.w, film.h);
        let mut out = Vec::new();
        for frame in &film.frames {
            out = unpacker.unpack(&frame.bytes).unwrap().rgb(film.w, film.h);
        }
        out
    }

    #[test]
    fn a_film_has_the_shape_of_the_image() {
        let size = |w, h| {
            let film = Recording::new(w, h, 1280).film;
            (film.w, film.h)
        };
        assert_eq!(size(4000, 3000), (1280, 960));
        assert_eq!(size(900, 700), (900, 700));
        assert_eq!(size(64, 32), (1280, 640));
        assert_eq!(size(33, 33), (1254, 1254));
        assert_eq!(size(20000, 30), (1280, 16));
    }

    #[test]
    fn only_what_changed_is_looked_at_and_all_of_it_shows() {
        let mut doc = painted(1000, 600);
        let recording = Recording::new(1000, 600, 500);
        let mut film = recording.film.clone();
        let mut camera = Camera::new(1, film.w, film.h);
        film.frames.push(camera.take(doc.source(), IRect::EMPTY).unwrap());
        assert!(camera.take(doc.source(), doc.bounds()).is_none(), "nothing has changed");
        let rect = IRect::new(300, 200, 420, 280);
        square(&mut doc, rect, Rgba::rgb(0.8, 0.1, 0.1));
        film.frames.push(camera.take(doc.source(), rect).unwrap());
        let now = last(&film);
        let red = |x: usize, y: usize| now[y * 500 + x][1] < 120;
        assert!(red(151, 101) && red(208, 138));
        assert!(!red(147, 101) && !red(212, 101) && !red(151, 142));
        // Taken from scratch it is the same.
        let mut anew = Camera::new(1, film.w, film.h);
        anew.take(doc.source(), IRect::EMPTY);
        assert!(anew.shown == camera.shown);

        // When the image gets another shape, the film does not.
        doc.rotate_quarter(true);
        film.frames.push(camera.take(doc.source(), IRect::EMPTY).unwrap());
        let now = last(&film);
        assert!(now[150 * 500 + 20][0] < 60 && now[150 * 500 + 250][0] > 200);
    }

    #[test]
    fn a_recording_goes_on_from_the_file() {
        let mut doc = painted(80, 60);
        let mut recording = Recording::new(80, 60, 160);
        let mut camera = Camera::new(recording.id, 160, 120);
        recording.film.frames.extend(camera.take(doc.source(), doc.bounds()));
        square(&mut doc, IRect::new(10, 10, 30, 30), Rgba::BLACK);
        recording.film.frames.extend(camera.take(doc.source(), doc.bounds()));
        doc.recording = Some(std::sync::Arc::new(recording.clone()));
        let path = std::env::temp_dir().join(format!("specks-recorded-{}.ora", std::process::id()));
        crate::io::save(&doc, &path).unwrap();
        let back = crate::io::load(&path, 2).unwrap();
        std::fs::remove_file(&path).ok();
        let back = back.recording.expect("it has a recording");
        assert!(back.on && back.id != recording.id && back.film == recording.film);
        // Another camera begins with a whole picture, which goes after the
        // others.
        let mut film = back.film.clone();
        square(&mut doc, IRect::new(40, 10, 60, 30), Rgba::BLACK);
        film.frames.extend(Camera::new(back.id, 160, 120).take(doc.source(), IRect::EMPTY));
        assert_eq!(film.frames.iter().map(|f| f.whole).collect::<Vec<_>>(), [true, false, true]);
        let now = last(&film);
        assert!(now[40 * 160 + 40][0] < 20 && now[40 * 160 + 100][0] < 20 && now[40 * 160 + 70][0] > 240);
    }

    #[test]
    fn films_are_cut_to_length() {
        let mut doc = painted(64, 48);
        let mut recording = Recording::new(64, 48, 64);
        let mut camera = Camera::new(1, recording.film.w, recording.film.h);
        for i in 0..60 {
            square(&mut doc, IRect::new(i, 0, i + 1, 48), Rgba::BLACK);
            recording.film.frames.extend(camera.take(doc.source(), doc.bounds()));
        }
        assert_eq!(recording.film.frames.len(), 60);
        let folder = std::env::temp_dir().join(format!("specks-timelapse-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let all = Cut { gif: false, seconds: None };
        let short = Cut { seconds: Some(1), ..all };
        assert_eq!((all.lasts(60), short.lasts(60)), (4.0, 3.0));
        assert_eq!((short.nth(0, 60), short.nth(29, 60)), (0, 59));
        for (cut, count) in [(all, 120), (short, 90)] {
            let to = folder.join("film.webm");
            save(&recording, cut, &to).unwrap();
            let back = webm::read(&std::fs::read(&to).unwrap()).unwrap();
            assert_eq!(back.frames.len(), count);
            let (a, b) = (last(&back), last(&recording.film));
            assert!(a.iter().zip(&b).all(|(a, b)| a[0].abs_diff(b[0]) < 12));
        }
        let to = folder.join("film.gif");
        save(&recording, Cut { gif: true, seconds: Some(1) }, &to).unwrap();
        assert_eq!(crate::io::load(&to, 2).unwrap().state.frames.len(), 15);
        std::fs::remove_dir_all(&folder).ok();
    }
}
