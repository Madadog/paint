//! Ground of several kinds that go over into each other: grass into sand,
//! and sand into water.
//!
//! A [`Ground`] says of some tiles of a set which kind lies at each of their
//! corners. Cells that meet at a corner have the same kind there, so that to
//! lay one kind in a cell is to choose anew the tiles round it. Hexagons,
//! three of which meet at a corner, go by their sides instead. The Tiled map
//! editor has the same, and calls it a wang set.

use crate::color::Px;
use crate::document::Document;
use crate::grid::{Lean, sides};
use crate::terrain::{Face, came_from, one_of};
use crate::tilemap::{Cell, TilePixels, Tilemap, Tileset};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

/// The most kinds one ground can have.
pub const MOST: usize = 32;
/// The most tiles that are made for one at once.
const ENOUGH: usize = 256;

/// Which kind lies where round a tile, in the order of [`crate::grid::around`]: the first
/// kind is 1, and 0 is none.
pub type Lies = [u8; 8];

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Kind {
    pub name: String,
    /// What it is marked with, in sRGB.
    pub colour: [u8; 3],
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Ground {
    pub name: String,
    pub kinds: Vec<Kind>,
    /// Several tiles with the same kinds round them are variations.
    pub tiles: BTreeMap<usize, Lies>,
}

/// What lies between two kinds in tiles that are made.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edge {
    Smooth,
    Rough,
    Line(Px),
}

/// The places round a tile that kinds can be at on a grid.
pub fn places(lean: Lean) -> u8 {
    let sides = sides(lean);
    if sides.count_ones() == 4 { !sides } else { sides }
}

/// How many kinds can be mixed in every way without it being too much.
pub fn most_mixed(lean: Lean) -> usize {
    (2..=MOST).take_while(|n| n.pow(places(lean).count_ones()) <= ENOUGH).last().unwrap_or(2)
}

/// Where a place round a tile is found again round its neighbours: which of
/// them, and which place there.
fn shared(place: usize, lean: Lean) -> impl Iterator<Item = (usize, usize)> {
    let sides = sides(lean);
    let side = sides >> place & 1 != 0;
    let corner = !side && sides.count_ones() == 4;
    let whole = (side || corner).then_some((place, (place + 4) % 8));
    let beside = corner.then_some([((place + 7) % 8, (place + 2) % 8), ((place + 1) % 8, (place + 6) % 8)]);
    whole.into_iter().chain(beside.into_iter().flatten())
}

impl Ground {
    /// Leave out what makes no sense, for one that has been read.
    pub(crate) fn checked(mut self, tiles: usize) -> Ground {
        self.kinds.truncate(MOST);
        let most = self.kinds.len() as u8;
        self.tiles.retain(|tile, lies| *tile < tiles && lies.iter().all(|k| *k <= most));
        self
    }

    pub(crate) fn renumber(&mut self, places: &[Option<usize>]) {
        self.tiles = self.tiles.iter().filter_map(|(t, l)| Some((places.get(*t).copied().flatten()?, *l))).collect();
    }

    pub(crate) fn turn(&mut self, tile: usize, cell: Cell, lean: Lean) {
        if let Some(l) = self.tiles.get_mut(&tile) {
            *l = came_from(cell, lean).map(|from| l[from]);
        }
    }

    /// Whether some of its tiles go over into nothing, so that a cell with no
    /// tile is one of it too.
    fn open(&self) -> bool {
        let used = self.used();
        self.tiles.values().any(|l| (0..8).any(|i| used >> i & 1 != 0 && l[i] == 0))
    }

    /// What lies round a cell, if its tile is one of these.
    fn lies(&self, cell: Cell, lean: Lean) -> Option<Lies> {
        let Some(tile) = cell.tile() else { return self.open().then_some([0; 8]) };
        let lies = self.tiles.get(&tile)?;
        Some(came_from(cell, lean).map(|from| lies[from]))
    }

    /// The places that any tile has a kind at.
    pub fn used(&self) -> u8 {
        self.tiles.values().flat_map(|l| l.iter().enumerate()).filter(|(_, k)| **k > 0).fold(0, |all, (i, _)| all | 1 << i)
    }

    /// A tile that is all of one kind, to show it by.
    pub fn whole(&self, kind: u8) -> Option<usize> {
        let used = self.used();
        let all = |l: &Lies| (0..8).all(|i| used >> i & 1 == 0 || l[i] == kind);
        self.tiles.iter().find(|(_, l)| used != 0 && all(l)).map(|(t, _)| *t)
    }

    /// From how many tiles on end it takes to get from one kind to another.
    fn steps(&self, used: u8) -> Vec<Vec<u32>> {
        const FAR: u32 = 12;
        let n = self.kinds.len() + 1;
        let mut out = vec![vec![FAR; n]; n];
        for lies in self.tiles.values() {
            for (i, a) in lies.iter().enumerate().filter(|(i, _)| used >> i & 1 != 0) {
                for (_, b) in lies.iter().enumerate().filter(|(j, _)| used >> j & 1 != 0 && i != *j) {
                    out[*a as usize][*b as usize] = 1;
                }
            }
        }
        (0..n).for_each(|i| out[i][i] = 0);
        for via in 0..n {
            for a in 0..n {
                for b in 0..n {
                    out[a][b] = out[a][b].min(out[a][via] + out[via][b]);
                }
            }
        }
        out
    }

    /// Which cells are to change, and to what, for some of them to be all of
    /// one kind. Those round them keep what they can of what they have.
    fn settle(&self, map: &Tilemap, cells: &[(i32, i32)], kind: u8) -> Vec<(i32, i32, Cell)> {
        let lean = map.grid.lean;
        let used = self.used();
        let steps = self.steps(used);
        let nothing = self.open().then_some((None, [0; 8]));
        let choice: Vec<(Option<usize>, Lies)> = self.tiles.iter().map(|(t, l)| (Some(*t), *l)).chain(nothing).collect();
        let inside = |(c, r): (i32, i32)| c >= 0 && r >= 0 && c < map.cols && r < map.rows;
        let counts = |place: &usize| used >> place & 1 != 0;
        let mut done: HashMap<(i32, i32), Lies> = HashMap::new();
        let mut waiting: VecDeque<((i32, i32), bool)> = VecDeque::new();
        let mut seen = HashSet::new();
        for cell in cells.iter().copied().filter(|c| inside(*c)) {
            if seen.insert(cell) {
                waiting.push_back((cell, true));
                // What goes next to them is to fit them all.
                done.insert(cell, [kind; 8]);
            }
        }
        let mut out = Vec::new();
        while let Some(((c, r), laid)) = waiting.pop_front() {
            let now = map.get(c, r);
            let was = self.lies(now, lean);
            let round = map.around(c, r);
            // What has to be at each place, and what would do no harm.
            let want: [(u8, bool); 8] = std::array::from_fn(|place| {
                if laid {
                    return (kind, true);
                }
                let fixed = shared(place, lean).find_map(|(n, there)| done.get(&round[n]).map(|l| l[there]));
                fixed.map_or((was.map_or(0, |l| l[place]), false), |k| (k, true))
            });
            let off = |lies: &Lies| -> u32 {
                let one = |place: usize| steps[want[place].0 as usize][lies[place] as usize] * if want[place].1 { 100 } else { 1 };
                (0..8).filter(counts).map(one).sum()
            };
            let Some(least) = choice.iter().map(|(_, l)| off(l)).min() else { return out };
            let got = match was.filter(|l| off(l) == least) {
                Some(lies) => lies,
                None => {
                    let fits: Vec<&(Option<usize>, Lies)> = choice.iter().filter(|(_, l)| off(l) == least).collect();
                    // Of those that fit as well as each other but are not
                    // alike, always the same.
                    let like = fits[0].1;
                    let fits: Vec<Option<usize>> = fits.into_iter().filter(|(_, l)| *l == like).map(|(t, _)| *t).collect();
                    out.push((c, r, fits[one_of(c, r, fits.len())].map_or(Cell::EMPTY, Cell::of)));
                    like
                }
            };
            done.insert((c, r), got);
            for place in (0..8).filter(counts) {
                for (n, there) in shared(place, lean) {
                    let next = round[n];
                    if !inside(next) || seen.contains(&next) {
                        continue;
                    }
                    if self.lies(map.get(next.0, next.1), lean).is_some_and(|l| l[there] != got[place]) {
                        seen.insert(next);
                        waiting.push_back((next, false));
                    }
                }
            }
        }
        out
    }
}

/// How much each place round a tile has to say about each of its pixels.
fn shares(face: &Face) -> Vec<[f32; 8]> {
    let lean = face.laid.grid.lean;
    let [w, h] = face.laid.grid.cell.map(|n| n as f32);
    let pixels = (0..face.w * face.h).map(|i| ((i % face.w) as f32 + 0.5, (i / face.w) as f32 + 0.5));
    if sides(lean).count_ones() == 4 {
        return pixels
            .map(|(x, y)| {
                let (x, y) = (x / w - 0.5, y / h - 0.5);
                let (u, v) = if lean == Lean::Square { (x, y) } else { (y + x, y - x) };
                let (u, v) = ((u + 0.5).clamp(0.0, 1.0), (v + 0.5).clamp(0.0, 1.0));
                [0.0, u * (1.0 - v), 0.0, u * v, 0.0, (1.0 - u) * v, 0.0, (1.0 - u) * (1.0 - v)]
            })
            .collect();
    }
    let ways = face.ways();
    pixels
        .map(|(x, y)| {
            let mut out = [0.0; 8];
            for (place, far) in ways.iter().map(|w| (w.0, face.far(w.1, x, y))) {
                // At a side there is nothing but that side.
                out[place as usize] = 1.0 / (1.0 - far.min(1.0) + 1e-3).powi(2);
            }
            let all: f32 = out.iter().sum();
            out.map(|v| v / all)
        })
        .collect()
}

/// A number from -1 to 1 for a place, that changes smoothly from one to the
/// next.
fn rough(x: f32, y: f32, seed: u32) -> f32 {
    let at = |x: i32, y: i32| {
        let n = (x as u32).wrapping_mul(0x9e37_79b1) ^ (y as u32).wrapping_mul(0x85eb_ca77) ^ seed.wrapping_mul(0xc2b2_ae3d);
        let n = (n ^ n >> 15).wrapping_mul(0x2c1b_3c6d);
        (n ^ n >> 13) as f32 / u32::MAX as f32 * 2.0 - 1.0
    };
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let (x0, y0) = (x0 as i32, y0 as i32);
    let row = |y: i32| at(x0, y) * (1.0 - fx) + at(x0 + 1, y) * fx;
    row(y0) * (1.0 - fy) + row(y0 + 1) * fy
}

/// Which of the kinds round a tile each of its pixels is of. Later kinds lie
/// over earlier ones, and go round corners.
fn kinds_of(lies: &Lies, shares: &[[f32; 8]], w: i32, h: i32, ragged: Option<u32>) -> Vec<u8> {
    let mut there: Vec<u8> = lies.iter().copied().filter(|k| *k > 0).collect();
    there.sort_unstable();
    there.dedup();
    let first = there.first().copied().unwrap_or(0);
    let pick = |(i, share): (usize, &[f32; 8])| {
        let (x, y) = (i as i32 % w, i as i32 / w);
        let bump = ragged.map_or(0.0, |seed| {
            // Nothing at the sides, where the next tile goes on.
            let (u, v) = ((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32);
            let middle = (8.0 * (u * (1.0 - u)).min(v * (1.0 - v))).min(1.0);
            rough(x as f32 / 2.0, y as f32 / 2.0, seed) * 0.35 * middle
        });
        let over = |k: u8| (0..8).filter(|p| lies[*p] >= k).map(|p| share[p]).sum::<f32>() + bump >= 0.5 - 1e-4;
        there.iter().rev().copied().find(|k| *k == first || over(*k)).unwrap_or(0)
    };
    shares.iter().enumerate().map(pick).collect()
}

/// The colour a tile has on the whole, to mark it with.
fn mark(tile: &TilePixels) -> [u8; 3] {
    let all = tile.iter().fold([0u64; 4], |a, p| std::array::from_fn(|i| a[i] + p[i] as u64));
    [0, 1, 2].map(|i| (all[i] * 255 / all[3].max(1)).min(255) as u8)
}

impl Document {
    /// Make a ground of these tiles, each all of one kind, with every tile in
    /// which they meet. Gives its place, or none where there are too many of
    /// them or too few.
    pub fn mix_ground(&mut self, id: u64, whole: &[usize], edge: Edge) -> Option<usize> {
        let set = self.state.tileset(id)?;
        let (w, h, grid) = (set.w, set.h, set.laid_on());
        let from: Vec<TilePixels> = whole.iter().map(|t| set.tiles.get(*t).cloned()).collect::<Option<_>>()?;
        let n = from.len();
        if !(2..=most_mixed(grid.lean)).contains(&n) {
            return None;
        }
        let face = Face::new(grid, w, h);
        let shares = shares(&face);
        let spots: Vec<usize> = (0..8).filter(|p| places(grid.lean) >> p & 1 != 0).collect();
        let kinds = from.iter().enumerate().map(|(i, t)| Kind { name: format!("Kind {}", i + 1), colour: mark(t) }).collect();
        let (name, at) = (free_name(set), set.grounds.len());
        let mut ground = Ground { name, kinds, tiles: BTreeMap::new() };
        let whole = whole.to_vec();
        self.edit_grounds(id, "New ground", |set| {
            for mut way in 0..n.pow(spots.len() as u32) {
                let seed = way as u32;
                let mut lies = Lies::default();
                for p in &spots {
                    lies[*p] = (way % n) as u8 + 1;
                    way /= n;
                }
                let first = lies[spots[0]];
                if spots.iter().all(|p| lies[*p] == first) {
                    ground.tiles.insert(whole[first as usize - 1], lies);
                    continue;
                }
                let kinds = kinds_of(&lies, &shares, w, h, (edge == Edge::Rough).then_some(seed));
                let pixel = |i: usize| {
                    let k = kinds[i];
                    if let Edge::Line(line) = edge {
                        let (x, y) = (i as i32 % w, i as i32 / w);
                        let under = |dx: i32, dy: i32| {
                            let (x, y) = (x + dx, y + dy);
                            let there = x >= 0 && y >= 0 && x < w && y < h && face.has(x, y);
                            there && kinds[(y * w + x) as usize] < k
                        };
                        if face.has(x, y) && (under(1, 0) || under(-1, 0) || under(0, 1) || under(0, -1)) {
                            return line;
                        }
                    }
                    from[k as usize - 1][i]
                };
                set.tiles.push((0..(w * h) as usize).map(pixel).collect());
                ground.tiles.insert(set.tiles.len() - 1, lies);
            }
            set.grounds.push(ground);
        });
        Some(at)
    }

    /// A ground of two kinds that has no tiles yet.
    pub fn add_ground(&mut self, id: u64) -> Option<usize> {
        let set = self.state.tileset(id)?;
        let kinds = (0..2).map(new_kind).collect();
        let (ground, at) = (Ground { name: free_name(set), kinds, tiles: BTreeMap::new() }, set.grounds.len());
        self.edit_grounds(id, "New ground", |set| set.grounds.push(ground)).then_some(at)
    }

    /// Change the grounds of a set as a step of its own.
    fn edit_grounds(&mut self, id: u64, label: &str, change: impl FnOnce(&mut Tileset)) -> bool {
        self.edit_tileset(id, label, |set| {
            let count = set.tiles.len();
            change(set);
            (0..count).map(Some).collect()
        })
    }

    pub fn delete_ground(&mut self, id: u64, ground: usize) -> bool {
        self.edit_grounds(id, "Delete ground", |set| {
            if ground < set.grounds.len() {
                set.grounds.remove(ground);
            }
        })
    }

    pub fn add_kind(&mut self, id: u64, ground: usize) -> bool {
        self.edit_grounds(id, "New kind of ground", |set| {
            if let Some(g) = set.grounds.get_mut(ground).filter(|g| g.kinds.len() < MOST) {
                g.kinds.push(new_kind(g.kinds.len()));
            }
        })
    }

    /// Take a kind out of a ground, and with it the tiles that have some.
    pub fn delete_kind(&mut self, id: u64, ground: usize, kind: u8) -> bool {
        self.edit_grounds(id, "Delete kind of ground", |set| {
            if let Some(g) = set.grounds.get_mut(ground).filter(|g| kind > 0 && kind as usize <= g.kinds.len()) {
                g.kinds.remove(kind as usize - 1);
                g.tiles.retain(|_, l| !l.contains(&kind));
                g.tiles.values_mut().flatten().filter(|k| **k > kind).for_each(|k| *k -= 1);
            }
        })
    }

    /// Name a ground, or one of its kinds.
    pub fn rename_ground(&mut self, id: u64, ground: usize, kind: Option<u8>, name: &str) -> bool {
        self.edit_grounds(id, "Rename ground", |set| {
            let Some(g) = set.grounds.get_mut(ground).filter(|_| !name.trim().is_empty()) else { return };
            let slot = match kind {
                Some(k) => g.kinds.get_mut((k as usize).wrapping_sub(1)).map(|k| &mut k.name),
                None => Some(&mut g.name),
            };
            if let Some(slot) = slot {
                *slot = name.trim().to_owned();
            }
        })
    }

    /// Say what lies round a tile, or with `None` take it out of the ground.
    pub fn set_lies(&mut self, id: u64, ground: usize, tile: usize, lies: Option<Lies>) -> bool {
        self.edit_grounds(id, "Change a ground", |set| {
            let count = set.tiles.len();
            let Some(g) = set.grounds.get_mut(ground).filter(|_| tile < count) else { return };
            let most = g.kinds.len() as u8;
            match lies {
                Some(l) => drop(g.tiles.insert(tile, l.map(|k| if k <= most { k } else { 0 }))),
                None => drop(g.tiles.remove(&tile)),
            }
        })
    }

    /// Put a kind of ground in cells of the active map, as part of a step
    /// begun. Cells of the same ground round them change to suit. Kind 0
    /// takes away what is there.
    pub fn lay_ground(&mut self, cells: &[(i32, i32)], ground: usize, kind: u8) -> bool {
        let Some((map, set)) = self.active_map() else { return false };
        let Some(ground) = set.grounds.get(ground).filter(|g| kind as usize <= g.kinds.len()) else { return false };
        let changes = if kind == 0 && !ground.open() {
            cells.iter().map(|(c, r)| (*c, *r, Cell::EMPTY)).collect()
        } else {
            ground.settle(map, cells, kind)
        };
        self.set_cells(&changes)
    }
}

fn new_kind(n: usize) -> Kind {
    const MARKS: [[u8; 3]; 6] = [[86, 160, 74], [226, 196, 120], [66, 130, 200], [150, 110, 80], [170, 170, 176], [200, 90, 80]];
    Kind { name: format!("Kind {}", n + 1), colour: MARKS[n % MARKS.len()] }
}

fn free_name(set: &Tileset) -> String {
    (set.grounds.len() + 1..).map(|n| format!("Ground {n}")).find(|n| set.grounds.iter().all(|g| g.name != *n)).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::Grid;

    fn full(c: [u16; 3], n: i32) -> TilePixels {
        vec![[c[0], c[1], c[2], 65535]; n as usize].into()
    }

    /// A map with a ground of some kinds, all of it the first.
    fn meadow(grid: Grid, [w, h]: [i32; 2], colours: &[[u16; 3]], edge: Edge) -> (Document, u64) {
        let mut d = Document::new(1, "t", 96, 96, None);
        let tiles = colours.iter().map(|c| full(*c, w * h)).collect();
        d.add_tilemap(Err(Tileset { tiles, ..Tileset::empty(w, h, Some(grid)) }));
        let id = d.active_map().unwrap().1.id;
        assert_eq!(d.mix_ground(id, &(0..colours.len()).collect::<Vec<_>>(), edge), Some(0));
        d.checkpoint("lay");
        let (cols, rows) = (d.active_map().unwrap().0.cols, d.active_map().unwrap().0.rows);
        let all: Vec<_> = (0..cols * rows).map(|i| (i % cols, i / cols)).collect();
        assert!(d.lay_ground(&all, 0, 1));
        (d, id)
    }

    const RED: [u16; 3] = [65535, 0, 0];
    const GREEN: [u16; 3] = [0, 65535, 0];
    const BLUE: [u16; 3] = [0, 0, 65535];

    /// Whether what lies at each place is the same from every cell there.
    fn fits(d: &Document) -> bool {
        let (map, set) = d.active_map().unwrap();
        let (ground, lean) = (&set.grounds[0], map.grid.lean);
        (0..map.cols * map.rows).map(|i| (i % map.cols, i / map.cols)).all(|(c, r)| {
            let lies = ground.lies(map.get(c, r), lean).unwrap();
            (0..8).filter(|p| places(lean) >> p & 1 != 0).all(|p| {
                shared(p, lean).all(|(n, there)| {
                    let (c, r) = map.around(c, r)[n];
                    ground.lies(map.get(c, r), lean).is_none_or(|l| l[there] == lies[p])
                })
            })
        })
    }

    #[test]
    fn kinds_meet_without_a_seam_on_every_grid() {
        for (grid, size, n) in [
            (Grid { cell: [8, 8], lean: Lean::Square }, [8, 8], 3),
            (Grid { cell: [16, 8], lean: Lean::Rows(0) }, [16, 12], 3),
            (Grid { cell: [14, 16], lean: Lean::Rows(8) }, [14, 16], 2),
            (Grid { cell: [16, 14], lean: Lean::Columns(8) }, [16, 14], 2),
        ] {
            let (mut d, id) = meadow(grid, size, &[RED, GREEN, BLUE][..n], Edge::Smooth);
            let set = d.state.tileset(id).unwrap();
            assert_eq!(set.tiles.len(), n.pow(places(grid.lean).count_ones()), "{grid:?}");
            assert!(fits(&d));
            let (cols, rows) = (d.active_map().unwrap().0.cols, d.active_map().unwrap().0.rows);
            for i in 0..30 {
                let at = (i * 7 % cols, i * 5 % rows);
                let kind = (i as usize % n) as u8 + 1;
                d.lay_ground(&[at], 0, kind);
                assert!(fits(&d), "{grid:?} {i}");
                let (map, set) = d.active_map().unwrap();
                assert_eq!(map.get(at.0, at.1).tile(), set.grounds[0].whole(kind));
            }
        }
    }

    #[test]
    fn one_cell_is_rounded_off_by_those_beside_it() {
        let (mut d, _) = meadow(Grid { cell: [8, 8], lean: Lean::Square }, [8, 8], &[RED, GREEN], Edge::Smooth);
        d.lay_ground(&[(4, 4)], 0, 2);
        let green = |x: i32, y: i32| d.target().get(x, y)[1] > 0;
        // The cell itself, half of those beside it, and a bit of each corner.
        assert!((32..40).all(|i| green(i, 32) && green(i, 28) && !green(i, 27) && green(43, i) && !green(44, i)));
        assert!(green(30, 30) && !green(28, 28));
        // In this the first kind is a ring round, and nothing further out.
        let (map, set) = d.active_map().unwrap();
        let mixed = (0..144).filter(|i| map.get(i % 12, i / 12).tile() != set.grounds[0].whole(1)).count();
        assert_eq!(mixed, 9);
    }

    #[test]
    fn where_two_kinds_never_meet_a_third_comes_between() {
        let grid = Grid { cell: [8, 8], lean: Lean::Square };
        let (mut d, id) = meadow(grid, [8, 8], &[RED, GREEN, BLUE], Edge::Smooth);
        // No tile in which the first meets the third.
        let set = d.state.tileset(id).unwrap().clone();
        for (t, l) in &set.grounds[0].tiles {
            if l.contains(&1) && l.contains(&3) {
                d.set_lies(id, 0, *t, None);
            }
        }
        d.checkpoint("lay");
        d.lay_ground(&[(5, 5)], 0, 3);
        assert!(fits(&d));
        let (map, set) = d.active_map().unwrap();
        let kinds = |c: i32, r: i32| set.grounds[0].lies(map.get(c, r), Lean::Square).unwrap();
        assert!(kinds(5, 5)[1] == 3 && kinds(6, 5)[1] == 2 && kinds(7, 5)[1] == 1);
    }

    #[test]
    fn edges_can_be_rough_or_have_a_line() {
        let grid = Grid { cell: [16, 16], lean: Lean::Square };
        for edge in [Edge::Rough, Edge::Line([0, 0, 0, 65535])] {
            let (mut d, _) = meadow(grid, [16, 16], &[RED, GREEN], edge);
            d.lay_ground(&[(2, 2), (3, 2), (3, 3)], 0, 2);
            assert!(fits(&d));
            let px = |x: i32, y: i32| d.target().get(x, y);
            let edges: HashSet<i32> = (32..64).filter_map(|x| (16..32).find(|y| px(x, *y)[1] > 0)).collect();
            let black = (0..96 * 96).filter(|i| px(i % 96, i / 96)[..3] == [0, 0, 0]).count();
            // Where the tiles meet, a rough edge is in its place again.
            match edge {
                Edge::Rough => assert!(edges.len() > 2 && black == 0, "{edges:?}"),
                _ => assert!(black > 40),
            }
        }
    }

    #[test]
    fn a_ground_can_end_in_nothing() {
        let (mut d, id) = meadow(Grid { cell: [8, 8], lean: Lean::Square }, [8, 8], &[RED, GREEN], Edge::Smooth);
        let all: Vec<_> = (0..144).map(|i| (i % 12, i / 12)).collect();
        d.lay_ground(&all, 0, 0);
        assert!((0..96 * 96).all(|i| d.target().get(i % 96, i / 96)[3] == 0));
        // The first kind becomes nothing.
        let set = d.state.tileset(id).unwrap().clone();
        for (t, l) in &set.grounds[0].tiles {
            d.set_lies(id, 0, *t, if *t == 0 { None } else { Some(l.map(|k| k.saturating_sub(1))) });
        }
        d.checkpoint("lay");
        d.lay_ground(&[(4, 4), (5, 4)], 0, 1);
        let count = |d: &Document| (0..144).filter(|i| d.active_map().unwrap().0.get(i % 12, i / 12) != Cell::EMPTY).count();
        assert!(fits(&d) && count(&d) == 12);
        d.lay_ground(&[(4, 4), (5, 4)], 0, 0);
        assert_eq!(count(&d), 0);
    }

    #[test]
    fn grounds_follow_their_tiles() {
        let (mut d, id) = meadow(Grid { cell: [8, 8], lean: Lean::Square }, [8, 8], &[RED, GREEN], Edge::Smooth);
        let tile = |d: &Document, lies: Lies| d.state.tileset(id).unwrap().grounds[0].tiles.iter().find(|(_, l)| **l == lies).map(|t| *t.0);
        let (one, turned) = ([0, 2, 0, 1, 0, 1, 0, 1], [0, 1, 0, 2, 0, 1, 0, 1]);
        let at = tile(&d, one).unwrap();
        d.turn_tile(id, at, |c| c.turned(true));
        assert_eq!(d.state.tileset(id).unwrap().grounds[0].tiles[&at], turned);
        // None of them goes with the tiles that no cell has.
        assert!(!d.drop_unused_tiles(id));
        d.delete_tile(id, 1);
        assert_eq!(d.state.tileset(id).unwrap().grounds[0].tiles.len(), 15);
        assert_eq!(d.state.tileset(id).unwrap().grounds[0].tiles[&(at - 1)], turned);
        assert!(d.add_kind(id, 0) && d.delete_kind(id, 0, 1));
        let ground = &d.state.tileset(id).unwrap().grounds[0];
        assert_eq!((ground.kinds.len(), ground.kinds[0].name.as_str(), ground.tiles.len()), (2, "Kind 2", 0));
        assert!(!d.lay_ground(&[(0, 0)], 0, 1));
    }
}
