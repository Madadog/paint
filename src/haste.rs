//! Filters while their sliders are being pulled: worked on a smaller picture
//! and only where one looks, so that what they do shows at once whatever
//! they are and however large the image is. What shows in the end, and what
//! stays, is worked out in full.

use crate::color::{PX_ZERO, Px};
use crate::colorspace::ColorSpace;
use crate::filters::{Effect, blend_masked, keep_alpha};
use crate::live::{self, LiveFilter};
use crate::selection::{MaskTile, Selection};
use crate::tiles::{IRect, TILE, TILE_AREA, TILE_SHIFT, TileData, TileLayer, tile_rect, tiles_over};
use rayon::prelude::*;
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Instant;

/// The most that a picture is halved for a draft.
const MOST: u8 = 5;
/// How long one may take to make, in seconds.
const SOON: f64 = 0.045;
/// What is done sooner than this is done without a draft first.
const AT_ONCE: f64 = 0.025;
/// How large a part of a picture is made before asking whether it is still
/// wanted.
const BLOCK: i32 = 1024;

thread_local! {
    /// Set in the threads that work for a [`Worker`], once nobody waits for
    /// what they do.
    static STOP: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// Whether what this thread is at is for nothing, as something else is wanted
/// by now. Filters that take long ask it now and again, and may leave off
/// wherever they are: what they have made by then is not looked at.
pub fn unwanted() -> bool {
    STOP.with_borrow(|s| s.as_ref().is_some_and(|s| s.load(Ordering::Relaxed)))
}

/// Do something in threads of its own, so that the screen and the brush never
/// stand in line behind it.
pub fn aside<T: Send>(stop: &Arc<AtomicBool>, draft: bool, f: impl FnOnce() -> T + Send) -> T {
    let all = std::thread::available_parallelism().map_or(1, |n| n.get());
    // A draft is soon done. All of a picture leaves some for others.
    let threads = if draft { all } else { (all - 1).max(1) };
    let stop = stop.clone();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(|i| format!("filter {i}"))
        .start_handler(move |_| STOP.set(Some(stop.clone())))
        .build();
    match pool {
        Ok(pool) => pool.install(f),
        Err(_) => f(),
    }
}

/// What is to be made.
#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub filters: Vec<LiveFilter>,
    /// How many times the picture is halved first.
    pub fold: u8,
    /// Where it is wanted.
    pub area: IRect,
}

impl Task {
    /// Whether it is no draft, but what the filters make of all there is.
    pub fn is_whole(&self, bounds: IRect) -> bool {
        self.fold == 0 && self.area.intersect(bounds) == bounds
    }
}

/// What the filters work on and what has a say in it.
#[derive(Clone)]
pub struct Ground {
    pub picture: TileLayer,
    pub space: ColorSpace,
    pub within: Option<Arc<Selection>>,
    /// No paint may appear or go.
    pub lock: bool,
}

/// Every pixel the average of a square of `1 << fold` each way, as far as
/// `area` needs them.
fn smaller(layer: &TileLayer, fold: u8, area: IRect) -> TileLayer {
    let by = 1 << fold;
    let bounds = layer.bounds();
    let less = |v: i32| (v + by - 1) >> fold;
    let mut out = TileLayer::new(less(bounds.x1), less(bounds.y1));
    let area = area.intersect(bounds);
    if area.is_empty() {
        return out;
    }
    let made: Vec<_> = tiles_over(IRect::new(area.x0 >> fold, area.y0 >> fold, less(area.x1), less(area.y1)))
        .into_par_iter()
        .map(|(tx, ty)| {
            let mut sums = vec![[0u32; 4]; TILE_AREA];
            let part = TILE >> fold;
            let mut any = false;
            for (ox, oy) in (0..by).flat_map(|oy| (0..by).map(move |ox| (ox, oy))) {
                let (sx, sy) = ((tx << fold) + ox, (ty << fold) + oy);
                if sx >= layer.tiles_wide() || sy >= layer.tiles_high() {
                    continue;
                }
                let Some(tile) = layer.tile(sx, sy) else { continue };
                any = true;
                for (y, row) in tile.chunks_exact(TILE as usize).enumerate() {
                    let to = ((oy * part) as usize + (y >> fold)) * TILE as usize + (ox * part) as usize;
                    for (sum, few) in sums[to..to + part as usize].iter_mut().zip(row.chunks_exact(by as usize)) {
                        few.iter().for_each(|p| (0..4).for_each(|c| sum[c] += u32::from(p[c])));
                    }
                }
            }
            if !any {
                return ((tx, ty), None);
            }
            // At the far edges there are fewer to a square.
            let count = |at: i32, end: i32| (end - (at << fold)).clamp(1, by) as u32;
            let mut new = Box::new([PX_ZERO; TILE_AREA]);
            for (i, (p, sum)) in new.iter_mut().zip(&sums).enumerate() {
                let (x, y) = (tx * TILE + i as i32 % TILE, ty * TILE + i as i32 / TILE);
                let of = count(x, bounds.x1) * count(y, bounds.y1);
                *p = sum.map(|v| ((v + of / 2) / of) as u16);
            }
            ((tx, ty), Some(Arc::<TileData>::from(new)))
        })
        .collect();
    made.into_iter().for_each(|((tx, ty), tile)| out.set_tile(tx, ty, tile));
    out.set_around(layer.around());
    out
}

/// A tile of a picture that was halved so many times, as large as it was, and
/// smooth from pixel to pixel.
fn larger(small: &TileLayer, fold: u8, tx: i32, ty: i32) -> Option<Box<TileData>> {
    let part = (TILE >> fold) as usize;
    let (left, top) = ((tx * TILE) >> fold, (ty * TILE) >> fold);
    // One more at each side, for what lies between two.
    let side = part + 2;
    let mut near = vec![[0.0f32; 4]; side * side];
    let mut any = false;
    for (i, p) in near.iter_mut().enumerate() {
        let x = (left + (i % side) as i32 - 1).clamp(0, small.width() - 1);
        let y = (top + (i / side) as i32 - 1).clamp(0, small.height() - 1);
        let q: Px = small.get(x, y);
        any |= q[3] != 0;
        *p = q.map(f32::from);
    }
    if !any {
        return None;
    }
    let by = 1.0 / f32::from(1u8 << fold);
    let between: Vec<(usize, f32)> = (0..TILE as usize)
        .map(|i| {
            let at = (i as f32 + 0.5) * by + 0.5;
            (at as usize, at.fract())
        })
        .collect();
    let mix = |a: [f32; 4], b: [f32; 4], t: f32| -> [f32; 4] { std::array::from_fn(|c| a[c] + (b[c] - a[c]) * t) };
    let wide: Vec<[f32; 4]> =
        near.chunks_exact(side).flat_map(|row| between.iter().map(|&(x, t)| mix(row[x], row[(x + 1).min(side - 1)], t))).collect();
    let mut out = Box::new([PX_ZERO; TILE_AREA]);
    for (row, &(y, t)) in out.chunks_exact_mut(TILE as usize).zip(&between) {
        let (a, b) = (&wide[y * TILE as usize..], &wide[(y + 1).min(side - 1) * TILE as usize..]);
        for (x, p) in row.iter_mut().enumerate() {
            *p = mix(a[x], b[x], t).map(|v| (v + 0.5) as u16);
        }
    }
    Some(out)
}

/// A filter as it has to be for a picture that was halved so many times.
fn lesser(filter: &LiveFilter, fold: u8) -> LiveFilter {
    let by = 1.0 / (1 << fold) as f32;
    let mut out = LiveFilter { effect: filter.effect.scaled(by), ..filter.clone() };
    match (&mut out.effect, &filter.effect) {
        // It looks at whole pixels only, and at one that much is less to be seen.
        (Effect::Median { .. }, Effect::Median { radius }) => out.much *= (*radius as f32 * by).min(1.0),
        // Grain gets lost in the mean of several pixels.
        (Effect::Noise { amount, .. }, _) => *amount *= by,
        _ => {}
    }
    out
}

/// What the filters make of the ground, none if that is no longer wanted.
/// Outside of the task's area it stays as it is.
pub fn make(ground: &Ground, task: &Task, stop: &AtomicBool) -> Option<TileLayer> {
    let layer = &ground.picture;
    let bounds = layer.bounds();
    let area = task.area.intersect(bounds);
    let mut out = layer.clone();
    out.set_around([false; 2]);
    if area.is_empty() {
        return Some(out);
    }
    let reach = live::reach(task.filters.iter());
    // Whole tiles, as they are what is put in place.
    let even = |r: IRect, to: i32| {
        IRect::new(r.x0 & !(to - 1), r.y0 & !(to - 1), (r.x1 + to - 1) & !(to - 1), (r.y1 + to - 1) & !(to - 1)).intersect(bounds)
    };
    let fold = task.fold;
    let filters: Vec<_> = task.filters.iter().map(|f| lesser(f, fold)).collect();
    let area = even(area, TILE);
    // All that look far in large pictures are made bit by bit.
    let blocks: Vec<IRect> = match reach {
        Some(r) if r > 0 && r * 2 < BLOCK && fold == 0 && area.area() > 2 * i64::from(BLOCK * BLOCK) => {
            let corners =
                (area.y0..area.y1).step_by(BLOCK as usize).flat_map(|y| (area.x0..area.x1).step_by(BLOCK as usize).map(move |x| (x, y)));
            corners.map(|(x, y)| IRect::new(x, y, x + BLOCK, y + BLOCK).intersect(area)).collect()
        }
        _ => vec![area],
    };
    for block in blocks {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        let needed = reach.map_or(bounds, |r| block.expand(r + (2 << fold)).intersect(bounds));
        let worked = if fold == 0 {
            live::work(layer, &filters, (block != bounds).then_some(block), &ground.space)
        } else {
            let small = smaller(layer, fold, needed);
            let less = IRect::new(block.x0 >> fold, block.y0 >> fold, (block.x1 >> fold) + 1, (block.y1 >> fold) + 1).expand(1);
            live::work(&small, &filters, Some(less.intersect(small.bounds())), &ground.space)
        };
        let tiles: Vec<_> = tiles_over(block)
            .into_par_iter()
            .filter(|(tx, ty)| !matches!(ground.within.as_ref().map(|s| s.tile(*tx, *ty)), Some(MaskTile::Empty)))
            .map(|(tx, ty)| {
                let mask = match ground.within.as_ref().map(|s| s.tile(tx, ty)) {
                    Some(MaskTile::Partial(mask)) => Some(mask),
                    _ => None,
                };
                if fold == 0 && mask.is_none() {
                    return ((tx, ty), worked.tile_arc(tx, ty).cloned());
                }
                let new = if fold == 0 { worked.tile(tx, ty).map(|t| Box::new(*t)) } else { larger(&worked, fold, tx, ty) };
                let mut new = new.unwrap_or_else(|| Box::new([PX_ZERO; TILE_AREA]));
                // Nothing is beyond the edges of the image.
                let at = tile_rect(tx, ty);
                if fold > 0 && at.intersect(bounds) != at {
                    for (i, p) in new.iter_mut().enumerate() {
                        if !bounds.contains(at.x0 + (i as i32 & (TILE - 1)), at.y0 + (i as i32 >> TILE_SHIFT)) {
                            *p = PX_ZERO;
                        }
                    }
                }
                if let Some(mask) = mask {
                    blend_masked(layer.tile(tx, ty), &mut new, mask);
                }
                ((tx, ty), (!new.iter().all(|p| *p == PX_ZERO)).then(|| Arc::<TileData>::from(new)))
            })
            .collect();
        tiles.into_iter().for_each(|((tx, ty), tile)| out.set_tile(tx, ty, tile));
    }
    let out = if ground.lock { keep_alpha(layer, out) } else { out };
    (!stop.load(Ordering::Relaxed)).then_some(out)
}

/// How long filters take, by what they took, and how small the picture has to
/// be for them to keep up with the hand.
#[derive(Clone, Debug, Default)]
pub struct Pace {
    /// Seconds for each pixel of a picture halved so many times.
    each: [Option<f64>; MOST as usize + 1],
}

impl Pace {
    fn took(&mut self, task: &Task, bounds: IRect, seconds: f64) {
        // What was found long ago may have been with other settings.
        for v in self.each.iter_mut().flatten() {
            *v *= 0.97;
        }
        let pixels = (task.area.intersect(bounds).area() >> (2 * task.fold)).max(4096) as f64;
        self.each[task.fold as usize] = Some(seconds / pixels);
    }

    fn guess(&self, fold: u8, area: IRect) -> f64 {
        let pixels = (area.area() >> (2 * fold)).max(4096) as f64;
        // By the nearest that is known. With more to a picture there is also
        // more to look at for each of it.
        let known = (0..=MOST).filter_map(|f| Some((f, self.each[f as usize]?))).min_by_key(|(f, _)| f.abs_diff(fold));
        let each = known.map_or(50e-9, |(f, each)| each * 1.6f64.powi(i32::from(f) - i32::from(fold)));
        each * pixels
    }

    /// The draft to make of what is seen, or all of it if that takes no time.
    fn task(&self, filters: &[LiveFilter], seen: IRect, bounds: IRect) -> Task {
        let filters = filters.to_vec();
        if self.each.iter().any(Option::is_some) && self.guess(0, bounds) < AT_ONCE {
            return Task { filters, fold: 0, area: bounds };
        }
        let area = seen.intersect(bounds);
        let fold = (0..MOST).find(|f| self.guess(*f, area) < SOON).unwrap_or(MOST);
        Task { filters, fold, area }
    }
}

/// What came of a task, for each of the pictures.
pub struct Done {
    pub task: Task,
    pub made: Vec<TileLayer>,
}

struct Job {
    task: Task,
    serial: u64,
    done: Receiver<(Vec<TileLayer>, f64)>,
    stop: Arc<AtomicBool>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Makes what is asked for beside everything else.
#[derive(Default)]
pub struct Worker {
    job: Option<Job>,
    pace: Pace,
}

impl Worker {
    /// Whether there is something being made.
    pub fn is_busy(&self) -> bool {
        self.job.is_some()
    }

    /// Leave off what is being made.
    pub fn rest(&mut self) {
        self.job = None;
    }

    /// Whether what is being made is all of it, with these filters.
    pub fn is_on(&self, filters: &[LiveFilter], bounds: IRect) -> bool {
        self.job.as_ref().is_some_and(|j| j.task.is_whole(bounds) && j.task.filters == filters)
    }

    /// What has been made since the last time.
    pub fn done(&mut self, serial: u64) -> Option<Done> {
        match self.job.as_ref()?.done.try_recv() {
            Ok((made, seconds)) => self.finished(serial, made, seconds),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.job = None;
                None
            }
        }
    }

    /// Wait for what is being made.
    pub fn wait(&mut self, serial: u64) -> Option<Done> {
        let (made, seconds) = self.job.as_ref()?.done.recv().ok()?;
        self.finished(serial, made, seconds)
    }

    fn finished(&mut self, serial: u64, made: Vec<TileLayer>, seconds: f64) -> Option<Done> {
        let job = self.job.take()?;
        let task = job.task.clone();
        if let Some(one) = made.first() {
            self.pace.took(&task, one.bounds(), seconds / made.len() as f64);
        }
        (job.serial == serial).then_some(Done { task, made })
    }

    /// See to it that what is wanted comes to be, if it is not at it yet.
    pub fn ask(&mut self, want: Want, grounds: impl FnOnce() -> Vec<Ground>, wake: impl FnOnce() + Send + 'static) {
        let Want { filters, shown, seen, rests, serial, bounds } = want;
        if let Some(job) = &self.job {
            // A draft is soon done, and shows that something happens, even if
            // it is of a moment ago.
            if job.serial == serial && (job.task.filters == filters || !job.task.is_whole(bounds)) {
                return;
            }
            self.job = None;
        }
        let mut task = self.pace.task(filters, seen, bounds);
        if let Some(shown) = shown.filter(|t| t.filters == filters) {
            if shown.is_whole(bounds) {
                return;
            }
            let covered = shown.area.intersect(task.area) == task.area;
            if covered && !rests {
                return;
            }
            if rests {
                task = Task { filters: filters.to_vec(), fold: 0, area: bounds };
            }
        }
        let grounds = grounds();
        let (tell, done) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (stops, todo) = (stop.clone(), task.clone());
        std::thread::spawn(move || {
            let begun = Instant::now();
            let made: Option<Vec<_>> = aside(&stops, !todo.is_whole(bounds), || grounds.iter().map(|g| make(g, &todo, &stops)).collect());
            if let Some(made) = made {
                // Nobody may be waiting for it any more.
                let _ = tell.send((made, begun.elapsed().as_secs_f64()));
            }
            drop(tell);
            wake();
        });
        self.job = Some(Job { task, serial, done, stop });
    }
}

/// What is to be shown.
#[derive(Clone, Copy)]
pub struct Want<'a> {
    pub filters: &'a [LiveFilter],
    /// What has been done of it, or of something else, so far.
    pub shown: Option<&'a Task>,
    /// The part of the image that is on the screen, and how large that is.
    pub seen: IRect,
    pub bounds: IRect,
    /// Nobody is pulling at anything: now all of it can be made.
    pub rests: bool,
    /// Another number when the pictures are others.
    pub serial: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filters::EffectKind;

    /// Something with shapes, slopes, grain and holes in it.
    fn picture(w: i32, h: i32) -> TileLayer {
        let mut out = TileLayer::new(w, h);
        for (x, y) in (0..h).flat_map(|y| (0..w).map(move |x| (x, y))) {
            let hole = (x - w / 3).pow(2) + (y - h / 2).pow(2) < (h / 5).pow(2);
            let a = if hole { 0 } else { 65535 - (y as u32 * 20000 / h as u32) };
            let grain = (x * 31 + y * 17) as u32 % 6000;
            let c = |v: u32| ((v + grain).min(65535) * a / 65535) as u16;
            let band = if (x / 40 + y / 56) % 2 == 0 { 50000 } else { 9000 };
            out.put(x, y, [c(x as u32 * 59000 / w as u32), c(band), c(20000), a as u16]);
        }
        out
    }

    fn all() -> impl Iterator<Item = Vec<LiveFilter>> {
        EffectKind::ALL.iter().map(|k| vec![LiveFilter::new(k.start())])
    }

    fn whole(filters: Vec<LiveFilter>, of: &TileLayer) -> Task {
        Task { filters, fold: 0, area: of.bounds() }
    }

    #[test]
    fn all_of_it_is_what_the_filter_makes() {
        let layer = picture(333, 260);
        let mut round = Selection::from_rect(333, 260, IRect::new(40, 30, 290, 200));
        round = round.feathered(9.0);
        let go = AtomicBool::new(false);
        for (within, lock) in [(None, false), (Some(Arc::new(round)), true)] {
            let ground = Ground { picture: layer.clone(), space: ColorSpace::srgb(), within, lock };
            for filters in all() {
                let effect = filters[0].effect.clone();
                let made = make(&ground, &whole(filters, &layer), &go).unwrap();
                let plain = effect.apply_for(&layer, &ground.space, ground.within.as_deref(), lock);
                assert!(made.same_as(&plain), "{}", effect.name());
            }
        }
    }

    #[test]
    fn large_pictures_made_bit_by_bit_are_the_same() {
        let layer = picture(2300, 1300);
        let go = AtomicBool::new(false);
        let ground = Ground { picture: layer.clone(), space: ColorSpace::srgb(), within: None, lock: false };
        for effect in [Effect::Blur { radius: 20.0 }, Effect::Median { radius: 4 }, Effect::MotionBlur { length: 90.0, angle: 30.0 }] {
            let made = make(&ground, &whole(vec![LiveFilter::new(effect.clone())], &layer), &go).unwrap();
            assert!(made.same_as(&effect.apply(&layer, &ground.space, None)), "{}", effect.name());
        }
        go.store(true, Ordering::Relaxed);
        assert!(make(&ground, &whole(vec![LiveFilter::new(Effect::Invert)], &layer), &go).is_none());
    }

    #[test]
    fn drafts_come_near_and_keep_to_where_one_looks() {
        let layer = picture(1001, 700);
        let go = AtomicBool::new(false);
        let ground = Ground { picture: layer.clone(), space: ColorSpace::srgb(), within: None, lock: false };
        let soft = vec![LiveFilter::new(Effect::Blur { radius: 24.0 }), LiveFilter::new(Effect::Invert)];
        let plain = make(&ground, &whole(soft.clone(), &layer), &go).unwrap();
        let area = IRect::new(128, 64, 1001, 700);
        for fold in 0..=MOST {
            let draft = make(&ground, &Task { filters: soft.clone(), fold, area }, &go).unwrap();
            let far = (0..700).step_by(9).flat_map(|y| (128..1001).step_by(11).map(move |x| (x, y))).filter(|(_, y)| *y >= 64);
            let worst = far
                .flat_map(|(x, y)| (0..4).map(move |c| (x, y, c)))
                .map(|(x, y, c)| draft.get(x, y)[c].abs_diff(plain.get(x, y)[c]))
                .max();
            let most = [0, 700, 1500, 3000, 6000, 14000][fold as usize];
            assert!(worst.unwrap() <= most, "{fold}: {worst:?}");
            assert_eq!(draft.get(30, 300), layer.get(30, 300));
            assert_eq!(draft.get(500, 20), layer.get(500, 20));
        }
        // What is hardly there is hardly there in a draft.
        let faint =
            vec![LiveFilter::new(Effect::Median { radius: 1 }), LiveFilter::new(Effect::Noise { amount: 0.2, coloured: false, seed: 1 })];
        let draft = make(&ground, &Task { filters: faint, fold: 4, area }, &go).unwrap();
        let bare = make(&ground, &Task { filters: vec![], fold: 4, area }, &go).unwrap();
        let off = |x: i32| (0..4).map(|c| draft.get(x, 200)[c].abs_diff(bare.get(x, 200)[c])).max().unwrap();
        assert!((140..1000).all(|x| off(x) < 4000), "{:?}", (140..1000).map(off).max());
        // Each of them can be made small, and is there where the image ends.
        for filters in all() {
            let name = filters[0].effect.name();
            let draft = make(&ground, &Task { filters, fold: 2, area: layer.bounds() }, &go).unwrap();
            assert_eq!(draft.bounds(), layer.bounds());
            assert!(draft.get(1000, 699)[3] > 30000, "{name} {:?}", draft.get(1000, 699));
            assert!(draft.tile(15, 10).unwrap()[63][3] == 0, "{name}");
        }
    }

    #[test]
    fn a_worker_makes_a_draft_first_and_all_of_it_when_the_hand_rests() {
        let layer = picture(1200, 900);
        let ground = || vec![Ground { picture: layer.clone(), space: ColorSpace::srgb(), within: None, lock: false }];
        let filters = [LiveFilter::new(Effect::LensBlur { radius: 30.0, blades: 6, turn: 0.0, glow: 0.0 })];
        let seen = IRect::new(0, 0, 600, 600);
        let mut worker = Worker::default();
        // As slow as one may fear.
        worker.pace.each[0] = Some(1e-6);
        let want = |shown, rests, serial| Want { filters: &filters, shown, seen, bounds: layer.bounds(), rests, serial };
        worker.ask(want(None, false, 1), ground, || ());
        assert!(worker.is_busy() && !worker.is_on(&filters, layer.bounds()));
        let draft = worker.wait(1).unwrap().task;
        assert!(draft.fold > 0 && draft.area == seen);
        // Nothing more while a slider is held.
        worker.pace.each = [None; 6];
        worker.pace.each[0] = Some(1e-6);
        worker.ask(want(Some(&draft), false, 1), ground, || ());
        assert!(!worker.is_busy());
        worker.ask(want(Some(&draft), true, 1), ground, || ());
        assert!(worker.is_on(&filters, layer.bounds()));
        // What was made of other pictures is not taken.
        assert!(worker.wait(2).is_none());
        worker.ask(want(Some(&draft), true, 1), ground, || ());
        let all = worker.wait(1).unwrap();
        assert!(all.task.is_whole(layer.bounds()) && all.made.len() == 1);
        worker.ask(want(Some(&all.task), true, 1), ground, || ());
        assert!(!worker.is_busy());
    }
}
