//! Tiles that find their own place: grass that grows an edge where it ends,
//! walls that turn corners.
//!
//! A [`Terrain`] is a name and some tiles of a set, each with a note of
//! which of its eight neighbours it joins. Painting with a terrain says only
//! where there is some; the tile for each cell follows from the cells round
//! it. A terrain can be made whole from one tile, or from a few drawn ones
//! that hold every kind of corner, and then be drawn over by hand. They work
//! on boxes, diamonds and hexagons.

use crate::color::{PX_ZERO, Px};
use crate::document::Document;
use crate::grid::{Grid, Laid, Lean, around, sides};
use crate::tilemap::{Cell, TilePixels, Tilemap, Tileset};
use eframe::egui::{Vec2, vec2};
use std::collections::BTreeMap;

/// Joined on every side.
pub const ALL: u8 = 255;

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Terrain {
    pub name: String,
    /// Which of its neighbours each tile joins. Several that join the same
    /// ones are variations, used by turns. Which bit is which neighbour
    /// depends on the grid the tiles are for: see [`around`].
    pub joins: BTreeMap<usize, u8>,
}

/// What counts of the neighbours a tile joins: a corner only matters between
/// two sides that are joined, and hexagons have none.
pub fn plain(joins: u8, lean: Lean) -> u8 {
    let sides = sides(lean);
    let mut out = joins & sides;
    if sides.count_ones() == 4 {
        for corner in [1, 3, 5, 7] {
            let (before, after) = (1 << (corner - 1), 1 << ((corner + 1) % 8));
            if joins & before != 0 && joins & after != 0 {
                out |= joins & (1 << corner);
            }
        }
    }
    out
}

/// All the ways of joining that differ: 47 of them on boxes and diamonds and
/// 64 on hexagons, from a tile that stands alone to one joined all round.
pub fn every_way(lean: Lean) -> Vec<u8> {
    (0..=ALL).filter(|m| plain(*m, lean) == *m).collect()
}

/// The ways of joining of the tiles whose pieces make up all the others.
pub fn pieces(lean: Lean) -> Vec<u8> {
    match lean {
        Lean::Rows(side) if side > 0 => vec![0, 0b0010_0101, 0b0101_0010, 0b0111_0111],
        Lean::Columns(side) if side > 0 => vec![0, 0b1001_0100, 0b0100_1001, 0b1101_1101],
        _ => vec![0, 0b0001_0001, 0b0100_0100, 0b0101_0101, ALL],
    }
}

/// For each place round a tile that is mirrored or turned as a cell shows it,
/// which place of the tile that was.
pub(crate) fn came_from(cell: Cell, lean: Lean) -> [usize; 8] {
    let around = around(lean);
    std::array::from_fn(|bit| {
        let (x, y) = around[bit];
        let (sx, sy) = cell.source(x + 1, y + 1, 3, 3);
        around.iter().position(|d| *d == (sx - 1, sy - 1)).unwrap_or(bit)
    })
}

/// What a tile joins when it is mirrored or turned as a cell shows it.
fn turned(joins: u8, cell: Cell, lean: Lean) -> u8 {
    came_from(cell, lean).iter().enumerate().fold(0, |out, (bit, from)| out | (joins >> from & 1) << bit)
}

/// Which of so many tiles that would all do a cell gets: always the same,
/// with no order to be seen in it.
pub(crate) fn one_of(c: i32, r: i32, many: usize) -> usize {
    ((c.wrapping_mul(73_856_093) ^ r.wrapping_mul(19_349_663)).unsigned_abs() as usize >> 3) % many.max(1)
}

/// A cell of a grid as it lies in a tile of `w` by `h`. On grids that lean,
/// the face of a tile that is taller than its cell is at its top, with its
/// walls below.
pub(crate) struct Face {
    pub laid: Laid,
    at: (i32, i32),
    pub w: i32,
    pub h: i32,
}

impl Face {
    pub fn new(grid: Grid, w: i32, h: i32) -> Face {
        let grid = if grid.is_square() { Grid { cell: [w, h], lean: Lean::Square } } else { grid };
        let mut laid = Laid { grid, origin: [0, 0], pushed: false, cols: 5, rows: 5 };
        let b = laid.cell_rect(2, 2);
        laid.origin = [-b.x0, -b.y0];
        Face { laid, at: (2, 2), w, h }
    }

    pub fn has(&self, x: i32, y: i32) -> bool {
        self.laid.cell_of(x, y) == self.at
    }

    /// For each pixel of the tile, the neighbours it is right beside.
    fn edges(&self) -> Vec<u8> {
        let around = self.laid.around(self.at.0, self.at.1);
        let bit = |x: i32, y: i32| around.iter().position(|c| *c == self.laid.cell_of(x, y)).map_or(0, |n| 1u8 << n);
        let corners = if self.laid.grid.is_square() { [-1, 1] } else { [0, 0] };
        (0..self.w * self.h)
            .map(|i| (i % self.w, i / self.w))
            .map(|(x, y)| {
                if !self.has(x, y) {
                    return 0;
                }
                let straight = bit(x - 1, y) | bit(x + 1, y) | bit(x, y - 1) | bit(x, y + 1);
                corners.iter().flat_map(|dx| corners.map(|dy| bit(x + dx, y + dy))).fold(straight, |a, b| a | b)
            })
            .collect()
    }

    fn middle(&self) -> Vec2 {
        let points = self.laid.grid.outline();
        points.iter().fold(Vec2::ZERO, |a, b| a + *b) / points.len() as f32
    }

    /// The sides of a hexagon, clockwise: which neighbour is there, and the
    /// way out to it.
    pub fn ways(&self) -> Vec<(u8, Vec2)> {
        let (points, middle) = (self.laid.grid.outline(), self.middle());
        let ways = around(self.laid.grid.lean);
        (0..points.len())
            .map(|i| {
                let (a, b) = (points[i] - middle, points[(i + 1) % points.len()] - middle);
                let along = b - a;
                let normal = vec2(along.y, -along.x);
                let normal = normal / normal.dot(a);
                let to = |v: f32| if v.abs() < 1e-3 { 0 } else { v.signum() as i32 };
                let half = (a + b) / 2.0;
                let bit = ways.iter().position(|d| *d == (to(half.x), to(half.y))).unwrap_or(0);
                (bit as u8, normal)
            })
            .collect()
    }

    /// How far a place is on the way out to a side, which is at 1.
    pub fn far(&self, way: Vec2, x: f32, y: f32) -> f32 {
        (vec2(x, y) - self.middle()).dot(way)
    }

    /// For each pixel of the tile, the corner of the cell it is nearest to:
    /// the neighbours on both sides of that, and the one at the corner
    /// itself if there is one.
    fn corners(&self) -> Vec<[u8; 3]> {
        let pixels = (0..self.w * self.h).map(|i| (i % self.w, i / self.w));
        let lean = self.laid.grid.lean;
        if sides(lean).count_ones() == 4 {
            let [w, h] = self.laid.grid.cell.map(|n| n as f32);
            return pixels
                .map(|(x, y)| {
                    let (x, y) = ((x as f32 + 0.5) / w - 0.5, (y as f32 + 0.5) / h - 0.5);
                    // The sides of a diamond run slantwise.
                    let (u, v) = if lean == Lean::Square { (x, y) } else { (y + x, y - x) };
                    match (v < 0.0, u < 0.0) {
                        (true, false) => [0, 2, 1],
                        (false, false) => [4, 2, 3],
                        (false, true) => [4, 6, 5],
                        (true, true) => [0, 6, 7],
                    }
                })
                .collect();
        }
        let out = self.ways();
        pixels
            .map(|(x, y)| {
                let far = |i: usize| self.far(out[i % 6].1, x as f32 + 0.5, y as f32 + 0.5);
                let most = (0..6).max_by(|a, b| far(*a).total_cmp(&far(*b))).unwrap_or(0);
                let (before, after) = (most + 5, most + 1);
                // The same way round whichever of the two is nearer.
                let (a, b) = if far(before) > far(after) { (before, most) } else { (most, after) };
                let (a, b) = (out[a % 6].0, out[b % 6].0);
                [a, b, a]
            })
            .collect()
    }
}

impl Terrain {
    /// The tile for a cell that is to join these neighbours: one made for
    /// it, or else the one that comes nearest. `choose` picks one of so many
    /// variations.
    pub fn tile_for(&self, joins: u8, choose: impl Fn(usize) -> usize, lean: Lean) -> Option<usize> {
        let want = plain(joins, lean);
        let fits: Vec<usize> = self.joins.iter().filter(|(_, j)| plain(**j, lean) == want).map(|(t, _)| *t).collect();
        if !fits.is_empty() {
            return Some(fits[choose(fits.len())]);
        }
        // A wrong side shows more than a wrong corner.
        let off = |j: u8| {
            let wrong = plain(j, lean) ^ want;
            (wrong & sides(lean)).count_ones() * 4 + (wrong & !sides(lean)).count_ones()
        };
        self.joins.iter().min_by_key(|(_, j)| off(**j)).map(|(t, _)| *t)
    }

    /// The tiles went to other places in their set, or are gone.
    pub(crate) fn renumber(&mut self, places: &[Option<usize>]) {
        self.joins = self.joins.iter().filter_map(|(t, j)| Some((places.get(*t).copied().flatten()?, *j))).collect();
    }

    /// The tile was mirrored or turned.
    pub(crate) fn turn(&mut self, tile: usize, cell: Cell, lean: Lean) {
        if let Some(j) = self.joins.get_mut(&tile) {
            *j = turned(*j, cell, lean);
        }
    }
}

impl Tileset {
    /// The terrain that a cell's tile belongs to.
    pub fn terrain_of(&self, cell: Cell) -> Option<usize> {
        let tile = cell.tile()?;
        self.terrains.iter().position(|t| t.joins.contains_key(&tile))
    }

    /// Add tiles for a terrain, using those that look right already.
    fn add_terrain(&mut self, name: String, mut picture: impl FnMut(u8, usize) -> Px) {
        let mut joins = BTreeMap::new();
        for way in every_way(self.laid_on().lean) {
            let tile: TilePixels = (0..(self.w * self.h) as usize).map(|i| picture(way, i)).collect();
            let free = |(i, t): (usize, &TilePixels)| (*t == tile && !joins.contains_key(&i)).then_some(i);
            let at = self.tiles.iter().enumerate().find_map(free).unwrap_or_else(|| {
                self.tiles.push(tile);
                self.tiles.len() - 1
            });
            joins.insert(at, way);
        }
        self.terrains.push(Terrain { name, joins });
    }
}

/// What a new terrain is made from.
#[derive(Clone, Debug, PartialEq)]
pub enum Made {
    /// One tile repeated, with a line of a colour round the edge of it all.
    Outlined { tile: usize, line: Px },
    /// The tiles that [`pieces`] asks for. On boxes, and on diamonds turned
    /// to suit, those are five: one on its own, one joined above and below,
    /// one joined left and right, one joined to all four sides but at no
    /// corner, and one joined all round. On hexagons they are four: one on
    /// its own, one joined at every other side, one at those between, and
    /// one joined all round. Pieces of them make up the rest.
    Pieces(Vec<usize>),
    /// Nothing: tiles are put in it one at a time.
    Empty,
}

impl Document {
    /// Add a terrain to a set of tiles, and give its place.
    pub fn add_terrain(&mut self, id: u64, made: Made) -> Option<usize> {
        let set = self.state.tileset(id)?;
        let at = set.terrains.len();
        let name = (at + 1..).map(|n| format!("Terrain {n}")).find(|n| set.terrains.iter().all(|t| t.name != *n)).unwrap();
        let (w, h, grid) = (set.w, set.h, set.laid_on());
        let get = |t: usize| set.tiles.get(t).cloned();
        match made {
            Made::Empty => {
                self.edit_terrains(id, "New terrain", |set| set.terrains.push(Terrain { name, joins: BTreeMap::new() }));
            }
            Made::Outlined { tile, line } => {
                let fill = get(tile)?;
                let edges = Face::new(grid, w, h).edges();
                self.edit_terrains(id, "New terrain", |set| {
                    set.add_terrain(name, |way, i| if edges[i] & !way != 0 { line } else { fill[i] });
                });
            }
            Made::Pieces(from) => {
                let from: Vec<TilePixels> = from.iter().filter_map(|t| get(*t)).collect();
                if from.len() != pieces(grid.lean).len() {
                    return None;
                }
                let corners = Face::new(grid, w, h).corners();
                self.edit_terrains(id, "New terrain", |set| {
                    set.add_terrain(name, |way, i| {
                        // The one whose corner here joins in the same way.
                        let [a, b, corner] = corners[i];
                        let joined = |way: u8| (way >> a & 1, way >> b & 1, way >> a & way >> b & way >> corner & 1);
                        let which = pieces(grid.lean).iter().position(|p| joined(*p) == joined(way)).unwrap_or(0);
                        from[which][i]
                    });
                });
            }
        }
        Some(at)
    }

    fn edit_terrains(&mut self, id: u64, label: &str, change: impl FnOnce(&mut Tileset)) -> bool {
        self.edit_tileset(id, label, |set| {
            let count = set.tiles.len();
            change(set);
            (0..count).map(Some).collect()
        })
    }

    pub fn delete_terrain(&mut self, id: u64, terrain: usize) -> bool {
        self.edit_terrains(id, "Delete terrain", |set| {
            if terrain < set.terrains.len() {
                set.terrains.remove(terrain);
            }
        })
    }

    pub fn rename_terrain(&mut self, id: u64, terrain: usize, name: &str) -> bool {
        self.edit_terrains(id, "Rename terrain", |set| {
            if let Some(t) = set.terrains.get_mut(terrain).filter(|_| !name.trim().is_empty()) {
                t.name = name.trim().to_owned();
            }
        })
    }

    /// Say what a tile joins in a terrain, or take it out. A tile is in one
    /// terrain at a time.
    pub fn set_joins(&mut self, id: u64, terrain: usize, tile: usize, joins: Option<u8>) -> bool {
        self.edit_terrains(id, "Change a terrain", |set| {
            if tile >= set.tiles.len() || terrain >= set.terrains.len() {
                return;
            }
            for t in &mut set.terrains {
                t.joins.remove(&tile);
            }
            if let Some(joins) = joins {
                set.terrains[terrain].joins.insert(tile, joins);
            }
        })
    }

    /// Put some of a terrain in cells of the active map, or with `None`
    /// empty them, as part of a step begun. Cells with any terrain round
    /// them change to suit.
    pub fn lay_terrain(&mut self, cells: &[(i32, i32)], terrain: Option<usize>) -> bool {
        let Some((map, set)) = self.active_map() else { return false };
        let (map, set) = (map.clone(), set.clone());
        let changes = settle(&map, &set, cells, terrain);
        self.set_cells(&changes)
    }
}

/// Which cells are to change, and to what, for some of them to have (or no
/// longer have) a terrain.
fn settle(map: &Tilemap, set: &Tileset, cells: &[(i32, i32)], terrain: Option<usize>) -> Vec<(i32, i32, Cell)> {
    let inside = |c: i32, r: i32| c >= 0 && r >= 0 && c < map.cols && r < map.rows;
    let laid: std::collections::HashSet<(i32, i32)> = cells.iter().copied().filter(|(c, r)| inside(*c, *r)).collect();
    let of = |c: i32, r: i32| if laid.contains(&(c, r)) { terrain } else { set.terrain_of(map.get(c, r)) };
    let lean = map.grid.lean;
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for &(c, r) in &laid {
        for (c, r) in map.around(c, r).into_iter().chain([(c, r)]) {
            if !inside(c, r) || !seen.insert((c, r)) {
                continue;
            }
            let Some(own) = of(c, r) else {
                if laid.contains(&(c, r)) {
                    out.push((c, r, Cell::EMPTY));
                }
                continue;
            };
            // Beyond the edge of the map it goes on.
            let joins = map
                .around(c, r)
                .into_iter()
                .enumerate()
                .fold(0u8, |joins, (bit, (c, r))| joins | ((!inside(c, r) || of(c, r) == Some(own)) as u8) << bit);
            let terrain = &set.terrains[own];
            // One that is right already stays, whichever variation it is.
            let now = map.get(c, r);
            let right = |t: usize| terrain.joins.get(&t).is_some_and(|j| plain(turned(*j, now, lean), lean) == plain(joins, lean));
            if now.tile().is_some_and(right) {
                continue;
            }
            if let Some(tile) = terrain.tile_for(joins, |n| one_of(c, r, n), lean) {
                out.push((c, r, Cell::of(tile)));
            }
        }
    }
    out
}

/// Small pictures of the tiles that [`Made::Pieces`] asks for, to draw over:
/// a filled shape with a line round it. Where tiles are taller than their
/// cells, they have walls.
pub fn starter(grid: Grid, w: i32, h: i32, fill: Px, line: Px) -> Vec<TilePixels> {
    let face = Face::new(grid, w, h);
    let edges = face.edges();
    let pixel = |way: u8, i: i32| {
        let (x, y) = (i % w, i / w);
        if face.has(x, y) {
            if edges[i as usize] & !way != 0 { line } else { fill }
        } else if (0..=h - face.laid.grid.cell[1]).any(|lift| face.has(x, y - lift)) {
            line
        } else {
            PX_ZERO
        }
    };
    pieces(grid.lean).into_iter().map(|way| (0..w * h).map(|i| pixel(way, i)).collect()).collect()
}

/// A tile with nothing on it cannot start a terrain.
pub fn usable(tile: &TilePixels) -> bool {
    tile.iter().any(|p| *p != PX_ZERO)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;

    const INK: fn(&str) -> Px = |hex| Rgba::parse_hex(hex).unwrap().to_px();

    /// A 5 × 5 map of 4 × 4 tiles with one terrain.
    fn field(made: impl Fn() -> Made) -> (Document, u64) {
        let mut d = Document::new(1, "t", 20, 20, None);
        let tiles = starter(Grid { cell: [4, 4], lean: Lean::Square }, 4, 4, INK("#00ff00"), INK("#004000"));
        d.add_tilemap(Err(Tileset {
            id: 0,
            name: "ground".to_owned(),
            w: 4,
            h: 4,
            grid: None,
            tiles,
            terrains: Vec::new(),
            grounds: Vec::new(),
        }));
        let id = d.active_map().unwrap().1.id;
        assert_eq!(d.add_terrain(id, made()), Some(0));
        (d, id)
    }

    /// The rows of the image as letters: line, fill and nothing.
    fn look(d: &Document) -> Vec<String> {
        let letter = |p: Px| {
            if p[3] == 0 {
                '.'
            } else if p == INK("#00ff00") {
                'g'
            } else {
                '#'
            }
        };
        (0..20).map(|y| (0..20).map(|x| letter(d.target().get(x, y))).collect()).collect()
    }

    #[test]
    fn there_are_forty_seven_ways_to_join() {
        assert_eq!(every_way(Lean::Square).len(), 47);
        // A corner between two sides that are not both joined is nothing.
        assert_eq!(plain(0b0000_0011, Lean::Square), 0b0000_0001);
        assert_eq!(plain(0b0000_0111, Lean::Square), 0b0000_0111);
        // A tile joined above, turned clockwise, is joined on the right.
        assert_eq!(turned(0b0000_0001, Cell::of(0).turned(true), Lean::Square), 0b0000_0100);
        assert_eq!(turned(0b0000_0010, Cell::of(0).flipped(false), Lean::Square), 0b1000_0000);
    }

    #[test]
    fn a_terrain_draws_its_own_edges() {
        for made in [Made::Pieces(vec![0, 1, 2, 3, 4]), Made::Outlined { tile: 4, line: INK("#004000") }] {
            let (mut d, _) = field(|| made.clone());
            d.checkpoint("lay");
            assert!(d.lay_terrain(&[(1, 1), (2, 1), (1, 2)], Some(0)));
            let shown = look(&d);
            let want = ["....########....", "....#gggggg#....", "....#gggggg#....", "....#gg#####....", "....#gg#........"];
            // The corner inside the bend has its one pixel.
            let rows: Vec<&str> = shown[4..9].iter().map(|r| &r[..16]).collect();
            assert_eq!(rows[..3], want[..3], "{made:?}");
            assert_eq!(rows[3], "....#gg#####....", "{made:?}");
            assert_eq!(rows[4], want[4], "{made:?}");
            // Taking a piece out closes the rest up again.
            assert!(d.lay_terrain(&[(1, 2)], None));
            assert_eq!(&look(&d)[7][..16], "....########....");
        }
    }

    #[test]
    fn terrain_goes_on_past_the_edge_of_the_map() {
        let (mut d, _) = field(|| Made::Pieces(vec![0, 1, 2, 3, 4]));
        d.checkpoint("lay");
        let all: Vec<_> = (0..25).map(|i| (i % 5, i / 5)).collect();
        d.lay_terrain(&all, Some(0));
        assert!(look(&d).iter().all(|r| r.chars().all(|c| c == 'g')));
    }

    #[test]
    fn terrains_follow_their_tiles() {
        let (mut d, id) = field(|| Made::Empty);
        assert!(d.set_joins(id, 0, 2, Some(0)) && d.set_joins(id, 0, 4, Some(ALL)));
        // With few tiles the nearest will do.
        assert_eq!(d.state.tileset(id).unwrap().terrains[0].tile_for(0b0101, |_| 0, Lean::Square), Some(2));
        d.delete_tile(id, 1);
        assert_eq!(d.state.tileset(id).unwrap().terrains[0].joins, BTreeMap::from([(1, 0), (3, ALL)]));
        // Tiles of a terrain are kept though no cell has them yet.
        d.drop_unused_tiles(id);
        let set = d.state.tileset(id).unwrap();
        assert_eq!((set.tiles.len(), &set.terrains[0].joins), (2, &BTreeMap::from([(0, 0), (1, ALL)])));
        d.set_joins(id, 0, 0, Some(1));
        d.turn_tile(id, 0, |c| c.turned(true));
        assert_eq!(d.state.tileset(id).unwrap().terrains[0].joins[&0], 0b0100);
    }

    /// A map of hexagons or diamonds with a terrain made from its pieces.
    fn leaning(grid: Grid, h: i32) -> Document {
        let mut d = Document::new(1, "t", 96, 96, None);
        let w = grid.cell[0];
        let tiles = starter(grid, w, h, INK("#00ff00"), INK("#004000"));
        let count = tiles.len();
        d.add_tilemap(Err(Tileset { tiles, ..Tileset::empty(w, h, Some(grid)) }));
        let id = d.active_map().unwrap().1.id;
        assert_eq!(d.add_terrain(id, Made::Pieces((0..count).collect())), Some(0));
        assert_eq!(d.add_terrain(id, Made::Outlined { tile: count - 1, line: INK("#004000") }), Some(1));
        d
    }

    #[test]
    fn neighbours_lie_where_they_are_said_to() {
        for lean in [Lean::Square, Lean::Rows(0), Lean::Rows(6), Lean::Columns(0), Lean::Columns(6)] {
            let grid = Grid { cell: [12, 12], lean };
            assert!(grid.is_sound());
            for pushed in [false, true] {
                let laid = Laid { grid, origin: [0, 0], pushed, cols: 9, rows: 9 };
                for (c, r) in [(3, 3), (4, 3), (3, 4), (4, 4)] {
                    let middle = |(c, r): (i32, i32)| {
                        let b = laid.cell_rect(c, r);
                        (b.x0 + b.x1, b.y0 + b.y1)
                    };
                    let (x, y) = middle((c, r));
                    let (cells, mut beside) = (laid.around(c, r), laid.beside(c, r));
                    for (bit, (cell, way)) in cells.iter().zip(around(lean)).enumerate() {
                        let (nx, ny) = middle(*cell);
                        assert_eq!(((nx - x).signum(), (ny - y).signum()), way, "{lean:?} {c} {r} {bit}");
                        assert_eq!(sides(lean) >> bit & 1 != 0, beside.contains(cell), "{lean:?} {c} {r} {bit}");
                    }
                    beside.retain(|b| !cells.contains(b));
                    assert!(beside.is_empty());
                }
            }
        }
    }

    #[test]
    fn terrains_join_up_on_leaning_grids() {
        for (grid, h, ways) in [
            (Grid { cell: [16, 8], lean: Lean::Rows(0) }, 8, 47),
            (Grid { cell: [16, 8], lean: Lean::Rows(0) }, 14, 47),
            (Grid { cell: [14, 16], lean: Lean::Rows(8) }, 16, 64),
            (Grid { cell: [16, 14], lean: Lean::Columns(8) }, 14, 64),
        ] {
            let mut d = leaning(grid, h);
            let map = d.active_map().unwrap().0.clone();
            assert_eq!(every_way(grid.lean).len(), ways);
            // A cell and all round it: within, no line is left.
            let (c, r) = (map.cols / 2, map.rows / 2);
            let mut cells = vec![(c, r)];
            cells.extend(map.around(c, r));
            let mut looks = Vec::new();
            for terrain in 0..2 {
                d.checkpoint("lay");
                assert!(d.lay_terrain(&cells, Some(terrain)), "{grid:?}");
                let face = map.cell_rect(c, r);
                let up = h - grid.cell[1];
                let middle = |x, y| map.cell_of(x, y) == (c, r);
                let inner = (face.y0..face.y1).flat_map(|y| (face.x0..face.x1).map(move |x| (x, y))).filter(|(x, y)| middle(*x, *y));
                for (x, y) in inner {
                    assert_eq!(d.target().get(x, y - up), INK("#00ff00"), "{grid:?} {terrain} {x} {y}");
                }
                looks.push((0..96 * 96).map(|i| d.target().get(i % 96, i / 96)).collect::<Vec<_>>());
                d.lay_terrain(&cells, None);
                assert!((0..96 * 96).all(|i| d.target().get(i % 96, i / 96)[3] == 0));
            }
            // Both ways of making one come to the same here.
            let off = looks[0].iter().zip(&looks[1]).filter(|(a, b)| a != b).count();
            assert_eq!(off, 0, "{grid:?}");
        }
        // A mirrored tile joins on the other side.
        assert_eq!(turned(0b1, Cell::of(0).flipped(false), Lean::Rows(4)), 0b100_0000);
        assert_eq!(turned(0b1, Cell::of(0).flipped(true), Lean::Rows(4)), 0b100);
    }
}
