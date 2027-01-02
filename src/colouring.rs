//! Colouring line art from a few dabs: each area between the lines gets the
//! colour that was dabbed on it, right up to the middle of the lines.
//!
//! An area ends at the lines and at the gaps in them. A gap is a place where
//! the way is narrow and that opens on something much wider, so that a thin
//! strip that gets thinner for a bit is still one. Such an area
//! takes its colour from the dabs on it, or stays clear, which keeps colour
//! from running out through a gap. Several dabs on one area share it out, each
//! getting what is nearest to it by a way that crosses no line. Last, the
//! colours move under the lines, where they meet.

use crate::color::{PX_ZERO, Px};
use crate::looks::nearest;
use crate::resample::Dense;
use crate::tiles::TileLayer;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Colouring {
    /// Gaps in the lines up to so many pixels count as closed.
    pub gap: i32,
    /// How dark a pixel must be to be a line, from 0 to 1.
    pub dark: f32,
}

impl Default for Colouring {
    fn default() -> Self {
        Self { gap: 8, dark: 0.3 }
    }
}

impl Colouring {
    /// As the settings in the window can be.
    pub fn sane(self) -> Self {
        let dark = if self.dark.is_finite() { self.dark } else { Self::default().dark };
        Self { gap: self.gap.clamp(0, 80), dark: dark.clamp(0.03, 0.95) }
    }
}

const NONE: u32 = u32::MAX;
/// No dab, or none that gets here.
const CLEAR: u16 = 0;
/// Not decided yet.
const OPEN: u16 = u16::MAX;
/// Specks up to so far from the lines round them go with what is beyond.
const SPECK: f32 = 2.5;

/// How much of a line each pixel is, from 0 to 1: its darkness on paper, or
/// its cover if the layer holds nothing but the lines.
pub fn lines_of(layer: &TileLayer) -> Vec<f32> {
    let px = Dense::from_layer(layer, layer.bounds()).px;
    let solid = px.iter().filter(|p| p[3] > 32768).count();
    let paper = solid * 2 > px.len();
    let of = |p: &Px| {
        if !paper {
            return p[3] as f32 / 65535.0;
        }
        // Without cover it counts as white.
        let luma = 0.3 * p[0] as f32 + 0.59 * p[1] as f32 + 0.11 * p[2] as f32;
        (p[3] as f32 - luma).max(0.0) / 65535.0
    };
    px.iter().map(of).collect()
}

/// Whether a layer is paper with lines on it, not lines alone.
pub fn is_paper(layer: &TileLayer) -> bool {
    let mut solid = 0i64;
    layer.for_each_tile(layer.bounds(), |t, r| {
        solid += (r.y0..r.y1)
            .flat_map(|y| (r.x0..r.x1).map(move |x| (x, y)))
            .filter(|(x, y)| t[crate::tiles::tile_index(*x, *y)][3] > 32768)
            .count() as i64;
    });
    solid * 2 > layer.bounds().area()
}

/// The pixels beside one, above, below and to the sides.
fn beside(i: usize, w: usize, h: usize) -> impl Iterator<Item = usize> {
    let x = i % w;
    [
        (x > 0).then(|| i.wrapping_sub(1)),
        (x + 1 < w).then_some(i + 1),
        (i >= w).then(|| i.wrapping_sub(w)),
        (i + w < w * h).then_some(i + w),
    ]
    .into_iter()
    .flatten()
}

/// Give a number to each piece of what `same` holds together, and say how
/// many pixels each has. What is not `in_it` gets [`NONE`].
fn pieces(w: usize, h: usize, in_it: impl Fn(usize) -> bool, same: impl Fn(usize, usize) -> bool) -> (Vec<u32>, Vec<usize>) {
    let mut of = vec![NONE; w * h];
    let mut sizes = Vec::new();
    let mut todo = Vec::new();
    for start in 0..w * h {
        if of[start] != NONE || !in_it(start) {
            continue;
        }
        let n = sizes.len() as u32;
        of[start] = n;
        todo.push(start);
        let mut size = 0;
        while let Some(i) = todo.pop() {
            size += 1;
            for j in beside(i, w, h) {
                if of[j] == NONE && in_it(j) && same(i, j) {
                    of[j] = n;
                    todo.push(j);
                }
            }
        }
        sizes.push(size);
    }
    (of, sizes)
}

/// Each pixel's dab, from 1, and the colours of the dabs.
fn dabs_of(layer: &TileLayer) -> (Vec<u16>, Vec<Px>) {
    let px = Dense::from_layer(layer, layer.bounds()).px;
    let plain = |p: Px| -> Option<[u8; 3]> {
        let a = p[3] as u32;
        (a > 32768).then(|| [p[0], p[1], p[2]].map(|v| ((v as u32 * 255 + a / 2) / a).min(255) as u8))
    };
    let mut counts: HashMap<[u8; 3], usize> = HashMap::new();
    for c in px.iter().filter_map(|p| plain(*p)) {
        *counts.entry(c).or_default() += 1;
    }
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_by_key(|(c, n)| (std::cmp::Reverse(*n), *c));
    // Colours that are all but alike are one: rounding, and a brush that
    // varies a little.
    let near = |a: [u8; 3], b: [u8; 3]| (0..3).all(|i| a[i].abs_diff(b[i]) <= 6);
    let mut colours: Vec<[u8; 3]> = Vec::new();
    let mut label: HashMap<[u8; 3], u16> = HashMap::new();
    for (c, n) in counts {
        let known = colours.iter().position(|k| near(*k, c));
        let at = known.or_else(|| {
            (n >= 4 && colours.len() < 4000).then(|| {
                colours.push(c);
                colours.len() - 1
            })
        });
        label.insert(c, at.map_or(CLEAR, |i| i as u16 + 1));
    }
    let of = px.iter().map(|p| plain(*p).map_or(CLEAR, |c| label[&c])).collect();
    (of, colours.iter().map(|c| [c[0] as u16 * 257, c[1] as u16 * 257, c[2] as u16 * 257, 65535]).collect())
}

/// The area that each pixel is in, if it is no line, and how many pixels each
/// has and how far its middle is from the lines. `far` is how far each pixel
/// is from them, and `half` half the width of the gaps that count as closed.
fn areas(w: usize, h: usize, far: &[f32], half: f32) -> (Vec<u32>, Vec<(usize, f32)>) {
    // The pixels from the middles of the areas outwards.
    let level = |i: usize| (far[i] * 4.0).min(20_000.0) as usize;
    let mut starts = vec![0usize; 20_002];
    (0..w * h).filter(|i| far[*i] > 0.0).for_each(|i| starts[level(i)] += 1);
    let mut sum = 0;
    for n in starts.iter_mut().rev() {
        sum += std::mem::replace(n, sum);
    }
    let mut order = vec![0u32; sum];
    for i in (0..w * h).filter(|i| far[*i] > 0.0) {
        let at = &mut starts[level(i)];
        order[*at] = i as u32;
        *at += 1;
    }
    // Each joins the area beside it that is there already, or begins one.
    // Where two areas meet they become one, unless it is at a gap.
    let mut of = vec![NONE; w * h];
    let mut up: Vec<u32> = Vec::new();
    let mut deep: Vec<f32> = Vec::new();
    fn top(up: &mut [u32], mut a: u32) -> u32 {
        while up[a as usize] != a {
            up[a as usize] = up[up[a as usize] as usize];
            a = up[a as usize];
        }
        a
    }
    for i in order.into_iter().map(|i| i as usize) {
        let mut mine = NONE;
        // It goes with what it lies on the slope of.
        let (mut best, mut with) = (-1.0, NONE);
        for j in beside(i, w, h).filter(|j| of[*j] != NONE).collect::<Vec<_>>() {
            if far[j] > best {
                (best, with) = (far[j], of[j]);
            }
            let other = top(&mut up, of[j]);
            if mine == NONE || mine == other {
                mine = other;
                continue;
            }
            let (small, large) = if deep[mine as usize] < deep[other as usize] { (mine, other) } else { (other, mine) };
            // At a gap the way is much narrower than the wider of the two, and
            // narrower than the other.
            let (thin, wide) = (deep[small as usize], deep[large as usize]);
            if far[i] > half || thin <= (far[i] * 1.25 + 1.0).max(SPECK) || wide <= far[i] * 2.5 + 1.0 {
                up[small as usize] = large;
            }
            mine = large;
        }
        if mine == NONE {
            mine = up.len() as u32;
            up.push(mine);
            deep.push(far[i]);
        }
        of[i] = if with == NONE { mine } else { with };
    }
    let mut kinds = vec![(0, 0.0); up.len()];
    for a in of.iter_mut().filter(|a| **a != NONE) {
        *a = top(&mut up, *a);
        let kind = &mut kinds[*a as usize];
        *kind = (kind.0 + 1, deep[*a as usize]);
    }
    (of, kinds)
}

/// Let labels spread within their areas from where they are to all that is
/// [`OPEN`] and can be reached, each place going to the nearest.
fn spread(label: &mut [u16], w: usize, h: usize, area: &[u32]) {
    // Steps cost 5 along the sides and 7 across corners; what is reached at
    // each cost waits in its own list.
    let mut waiting: [Vec<(u32, u16)>; 8] = Default::default();
    let mut cost = vec![u32::MAX; label.len()];
    for i in (0..label.len()).filter(|i| label[*i] != OPEN) {
        cost[i] = 0;
        waiting[0].push((i as u32, label[i]));
    }
    let mut at = 0u32;
    while waiting.iter().any(|l| !l.is_empty()) {
        for (i, by) in std::mem::take(&mut waiting[(at % 8) as usize]) {
            let i = i as usize;
            if cost[i] != at || (at > 0 && label[i] != OPEN) {
                continue;
            }
            label[i] = by;
            let (x, y) = ((i % w) as i32, (i / w) as i32);
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)] {
                let (nx, ny) = (x + dx, y + dy);
                if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                    continue;
                }
                let (nx, ny) = (nx as usize, ny as usize);
                let j = ny * w + nx;
                let across = dx != 0 && dy != 0;
                let to = at + if across { 7 } else { 5 };
                if label[j] != OPEN || area[j] != area[i] || to >= cost[j] {
                    continue;
                }
                // Not through the corner between two pixels of a line.
                if across && area[y as usize * w + nx] != area[i] && area[ny * w + x as usize] != area[i] {
                    continue;
                }
                cost[j] = to;
                waiting[(to % 8) as usize].push((j as u32, by));
            }
        }
        at += 1;
    }
}

/// The colours that go under the lines.
pub fn colour(lines: &[f32], dabs: &TileLayer, how: &Colouring) -> TileLayer {
    let (w, h) = (dabs.width() as usize, dabs.height() as usize);
    let size = w * h;
    let mut out = TileLayer::new(dabs.width(), dabs.height());
    let (mut dab, colours) = dabs_of(dabs);
    if colours.is_empty() || lines.len() != size {
        return out;
    }
    let wall = |i: usize| lines[i] >= how.dark;
    let far: Vec<f32> = {
        let to = nearest(w, h, wall);
        // The edge of the picture closes areas as a line does.
        let edge = |i: usize| (i % w + 1).min(w - i % w).min(i / w + 1).min(h - i / w) as f32;
        let off = |i: usize| match to[i] {
            NONE => edge(i),
            n => {
                let n = n as usize;
                (((i % w) as f32 - (n % w) as f32).powi(2) + ((i / w) as f32 - (n / w) as f32).powi(2)).sqrt().min(edge(i))
            }
        };
        (0..size).map(off).collect()
    };
    let (area, kinds) = areas(w, h, &far, how.gap.max(0) as f32 / 2.0);

    // Strokes: what hangs together and has one colour.
    let (stroke, strokes) = pieces(w, h, |i| dab[i] != CLEAR, |i, j| dab[i] == dab[j]);
    // Where two meet, their colours mix in a thin seam that nobody painted.
    let (mut rim, mut shared) = (vec![0usize; strokes.len()], vec![0usize; strokes.len()]);
    for i in (0..size).filter(|i| stroke[*i] != NONE) {
        for j in beside(i, w, h).filter(|j| dab[*j] != dab[i]) {
            rim[stroke[i] as usize] += 1;
            shared[stroke[i] as usize] += usize::from(dab[j] != CLEAR);
        }
    }
    let seam = |s: usize| shared[s] * 2 > rim[s] && strokes[s] < rim[s];
    for i in 0..size {
        if stroke[i] != NONE && seam(stroke[i] as usize) {
            dab[i] = CLEAR;
        }
    }

    // A stroke that slips over a line colours only where most of it is.
    let mut counts: HashMap<(u32, u32), usize> = HashMap::new();
    for i in (0..size).filter(|i| dab[*i] != CLEAR && area[*i] != NONE) {
        *counts.entry((stroke[i], area[i])).or_default() += 1;
    }
    let mut most: HashMap<u32, usize> = HashMap::new();
    for ((s, _), n) in &counts {
        let most = most.entry(*s).or_default();
        *most = (*most).max(*n);
    }
    // And not where another is at home.
    let homes: std::collections::HashSet<u32> = counts.iter().filter(|((s, _), n)| **n == most[s]).map(|((_, a), _)| *a).collect();
    counts.retain(|(s, a), n| *n == most[s] || (!homes.contains(a) && (*n * 5 >= most[s] || *n * 3 >= kinds[*a as usize].0)));
    let mut label = vec![OPEN; size];
    let mut dabbed = vec![false; kinds.len()];
    for i in (0..size).filter(|i| dab[*i] != CLEAR && area[*i] != NONE) {
        if counts.contains_key(&(stroke[i], area[i])) {
            label[i] = dab[i];
            dabbed[area[i] as usize] = true;
        }
    }
    spread(&mut label, w, h, &area);
    // Areas with no dab stay clear, unless they are mere specks.
    for i in (0..size).filter(|i| area[*i] != NONE) {
        let (pixels, deep) = kinds[area[i] as usize];
        if !dabbed[area[i] as usize] && (deep > SPECK || pixels > 200) {
            label[i] = CLEAR;
        }
    }
    // Last, under the lines.
    let to = nearest(w, h, |i| label[i] != OPEN);
    let of = |i: usize| match to[i] {
        NONE => CLEAR,
        n => label[n as usize],
    };
    let of: Vec<u16> = (0..size).map(of).collect();
    for (tx, ty) in crate::tiles::tiles_over(out.bounds()) {
        let r = crate::tiles::tile_rect(tx, ty).intersect(out.bounds());
        let cells = || (r.y0..r.y1).flat_map(|y| (r.x0..r.x1).map(move |x| (x, y)));
        if cells().all(|(x, y)| of[y as usize * w + x as usize] == CLEAR) {
            continue;
        }
        let tile = out.tile_mut(tx, ty);
        for (x, y) in cells() {
            let i = y as usize * w + x as usize;
            let ink = |l: u16| if l == CLEAR { PX_ZERO } else { colours[l as usize - 1] };
            let mine = of[i];
            let others = beside(i, w, h).filter(|j| of[*j] != mine).count() as u32;
            tile[crate::tiles::tile_index(x, y)] = if others == 0 {
                ink(mine)
            } else {
                // A little of what is beside it, for a soft edge.
                let mut sum = ink(mine).map(|v| u32::from(v) * 4);
                for j in beside(i, w, h) {
                    (0..4).for_each(|k| sum[k] += u32::from(ink(of[j])[k]));
                }
                let n = 4 + beside(i, w, h).count() as u32;
                sum.map(|v| ((v + n / 2) / n) as u16)
            };
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiles::IRect;

    const RED: Px = [65535, 0, 0, 65535];
    const BLUE: Px = [0, 0, 65535, 65535];

    fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> IRect {
        IRect { x0, y0, x1, y1 }
    }

    /// Two boxes side by side with a wall between them that has a gap of 4.
    fn boxes() -> TileLayer {
        let ink = [0, 0, 0, 65535];
        let mut l = TileLayer::new(200, 100);
        for r in [
            rect(20, 20, 180, 23),
            rect(20, 77, 180, 80),
            rect(20, 20, 23, 80),
            rect(177, 20, 180, 80),
            rect(99, 20, 102, 48),
            rect(99, 52, 102, 80),
        ] {
            l.fill_rect(r, ink);
        }
        l
    }

    fn with(dabs: &[(IRect, Px)], how: Colouring) -> TileLayer {
        let mut d = TileLayer::new(200, 100);
        dabs.iter().for_each(|(r, p)| d.fill_rect(*r, *p));
        colour(&lines_of(&boxes()), &d, &how)
    }

    #[test]
    fn each_area_gets_its_dab_and_no_gap_lets_it_out() {
        let out = with(&[(rect(40, 40, 60, 44), RED), (rect(150, 60, 160, 64), BLUE)], Colouring::default());
        assert_eq!([out.get(30, 30), out.get(96, 50), out.get(104, 50), out.get(170, 70)], [RED, RED, BLUE, BLUE]);
        assert_eq!([out.get(5, 5), out.get(100, 10), out.get(195, 50)], [PX_ZERO; 3], "outside stays clear");
        // Under the lines they meet, and at the outer ones they end.
        assert!(out.get(99, 30) == RED && out.get(101, 30)[2] > 50000);
        assert_eq!([out.get(23, 50), out.get(19, 50)], [RED, PX_ZERO]);
    }

    #[test]
    fn without_a_dab_an_area_stays_clear() {
        let out = with(&[(rect(40, 40, 60, 44), RED)], Colouring::default());
        assert_eq!([out.get(50, 50), out.get(150, 50)], [RED, PX_ZERO]);
        // Unless the gap is not to count as closed.
        let out = with(&[(rect(40, 40, 60, 44), RED)], Colouring { gap: 0, ..Default::default() });
        assert_eq!([out.get(50, 50), out.get(150, 50)], [RED, RED]);
    }

    #[test]
    fn dabs_share_an_area_and_slips_over_a_line_do_not_count() {
        let out = with(&[(rect(30, 40, 34, 60), RED), (rect(70, 40, 74, 60), BLUE)], Colouring::default());
        assert_eq!([out.get(45, 50), out.get(60, 50)], [RED, BLUE]);
        // Most of this one is on the left, and its end is over the line.
        let out = with(&[(rect(40, 30, 108, 34), RED), (rect(150, 60, 160, 64), BLUE)], Colouring::default());
        assert_eq!([out.get(50, 50), out.get(104, 31), out.get(110, 40)], [RED, BLUE, BLUE]);
    }

    #[test]
    fn an_area_that_narrows_is_still_one() {
        // A corridor of 14 that is 6 wide in one place.
        let mut l = TileLayer::new(200, 60);
        let ink = [0, 0, 0, 65535];
        for r in [rect(0, 20, 200, 23), rect(0, 37, 200, 40), rect(90, 23, 110, 27), rect(90, 33, 110, 37)] {
            l.fill_rect(r, ink);
        }
        let mut d = TileLayer::new(200, 60);
        d.fill_rect(rect(20, 28, 26, 32), RED);
        let out = colour(&lines_of(&l), &d, &Colouring { gap: 8, ..Default::default() });
        assert_eq!([out.get(50, 30), out.get(100, 30), out.get(180, 30), out.get(50, 10)], [RED, RED, RED, PX_ZERO]);
    }

    #[test]
    fn the_edge_of_the_picture_closes_areas() {
        let mut l = TileLayer::new(200, 100);
        l.fill_rect(rect(8, 50, 192, 53), [0, 0, 0, 65535]);
        let mut d = TileLayer::new(200, 100);
        d.fill_rect(rect(90, 70, 110, 74), RED);
        let out = colour(&lines_of(&l), &d, &Colouring { gap: 12, ..Default::default() });
        assert_eq!([out.get(1, 90), out.get(100, 60), out.get(100, 20), out.get(1, 20)], [RED, RED, PX_ZERO, PX_ZERO]);
    }

    #[test]
    fn a_dab_at_the_very_edge_still_counts() {
        let out = with(&[(rect(24, 40, 26, 44), RED)], Colouring { gap: 16, ..Default::default() });
        assert_eq!([out.get(50, 50), out.get(150, 50)], [RED, PX_ZERO]);
    }

    #[test]
    fn lines_may_be_on_paper() {
        let mut paper = TileLayer::new(200, 100);
        paper.fill([65535; 4]);
        for (x, y) in (0..100).flat_map(|y| (0..200).map(move |x| (x, y))) {
            if boxes().get(x, y)[3] != 0 {
                paper.put(x, y, [3000, 3000, 9000, 65535]);
            }
        }
        assert!(is_paper(&paper) && !is_paper(&boxes()));
        let (a, b) = (lines_of(&paper), lines_of(&boxes()));
        assert!(a.iter().zip(&b).all(|(a, b)| (a - b).abs() < 0.1));
    }
}
