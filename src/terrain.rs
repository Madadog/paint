//! Tiles that find their own place: grass that grows an edge where it ends,
//! walls that turn corners.
//!
//! A [`Terrain`] is a name and some tiles of a set, each with a note of
//! which of its eight neighbours it joins. Painting with a terrain says only
//! where there is some; the tile for each cell follows from the cells round
//! it. A terrain can be made whole from one tile, or from five drawn ones
//! that hold every kind of corner, and then be drawn over by hand.

use crate::color::{PX_ZERO, Px};
use crate::document::Document;
use crate::tilemap::{Cell, TilePixels, Tilemap, Tileset};
use std::collections::BTreeMap;

/// The neighbours of a cell, clockwise from the one above, and the bit that
/// stands for joining it. The Tiled map editor goes round the same way.
pub const AROUND: [(i32, i32); 8] = [(0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1)];

/// Joined on every side.
pub const ALL: u8 = 255;

/// The sides alone, without the corners.
const SIDES: u8 = 0b0101_0101;

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Terrain {
    pub name: String,
    /// Which of its neighbours each tile joins. Several that join the same
    /// ones are variations, used by turns.
    pub joins: BTreeMap<usize, u8>,
}

/// A corner only matters between two sides that are joined.
pub fn plain(joins: u8) -> u8 {
    let mut out = joins & SIDES;
    for corner in [1, 3, 5, 7] {
        let (before, after) = (1 << (corner - 1), 1 << ((corner + 1) % 8));
        if joins & before != 0 && joins & after != 0 {
            out |= joins & (1 << corner);
        }
    }
    out
}

/// All the ways of joining that differ: 47 of them, from a tile that stands
/// alone to one joined all round.
pub fn every_way() -> Vec<u8> {
    (0..=ALL).filter(|m| plain(*m) == *m).collect()
}

/// What a tile joins when it is mirrored or turned as a cell shows it.
fn turned(joins: u8, cell: Cell) -> u8 {
    AROUND.iter().enumerate().fold(0, |out, (bit, (x, y))| {
        let (sx, sy) = cell.source(x + 1, y + 1, 3, 3);
        let from = AROUND.iter().position(|d| *d == (sx - 1, sy - 1)).unwrap_or(bit);
        out | (joins >> from & 1) << bit
    })
}

impl Terrain {
    /// The tile for a cell that is to join these neighbours: one made for
    /// it, or else the one that comes nearest. `turn` chooses among
    /// variations.
    pub fn tile_for(&self, joins: u8, turn: usize) -> Option<usize> {
        let want = plain(joins);
        let fits: Vec<usize> = self.joins.iter().filter(|(_, j)| plain(**j) == want).map(|(t, _)| *t).collect();
        if !fits.is_empty() {
            return Some(fits[turn % fits.len()]);
        }
        // A wrong side shows more than a wrong corner.
        let off = |j: u8| {
            let wrong = plain(j) ^ want;
            (wrong & SIDES).count_ones() * 4 + (wrong & !SIDES).count_ones()
        };
        self.joins.iter().min_by_key(|(_, j)| off(**j)).map(|(t, _)| *t)
    }

    /// The tiles went to other places in their set, or are gone.
    pub(crate) fn renumber(&mut self, places: &[Option<usize>]) {
        self.joins = self.joins.iter().filter_map(|(t, j)| Some((places.get(*t).copied().flatten()?, *j))).collect();
    }

    /// The tile was mirrored or turned.
    pub(crate) fn turn(&mut self, tile: usize, cell: Cell) {
        if let Some(j) = self.joins.get_mut(&tile) {
            *j = turned(*j, cell);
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
    fn add_terrain(&mut self, name: String, mut picture: impl FnMut(u8, i32, i32) -> Px) {
        let mut joins = BTreeMap::new();
        for way in every_way() {
            let tile: TilePixels = (0..self.w * self.h).map(|i| picture(way, i % self.w, i / self.w)).collect();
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
    /// Five tiles: one on its own, one joined above and below, one joined
    /// left and right, one joined to all four sides but at no corner, and
    /// one joined all round. Quarters of them make up the rest.
    Quarters([usize; 5]),
    /// Nothing: tiles are put in it one at a time.
    Empty,
}

impl Document {
    /// Add a terrain to a set of tiles, and give its place.
    pub fn add_terrain(&mut self, id: u64, made: Made) -> Option<usize> {
        let set = self.state.tileset(id)?;
        let at = set.terrains.len();
        let name = (at + 1..).map(|n| format!("Terrain {n}")).find(|n| set.terrains.iter().all(|t| t.name != *n)).unwrap();
        let (w, h) = (set.w, set.h);
        let get = |t: usize| set.tiles.get(t).cloned();
        match made {
            Made::Empty => {
                self.edit_terrains(id, "New terrain", |set| set.terrains.push(Terrain { name, joins: BTreeMap::new() }));
            }
            Made::Outlined { tile, line } => {
                let fill = get(tile)?;
                self.edit_terrains(id, "New terrain", |set| {
                    set.add_terrain(name, |way, x, y| {
                        let joined = |bit: u8| way >> bit & 1 != 0;
                        // Which edges the pixel is on, as bits to ask about.
                        let up = [(y == 0, 0), (y == h - 1, 4)].into_iter().find(|e| e.0).map(|e| e.1);
                        let side = [(x == w - 1, 2), (x == 0, 6)].into_iter().find(|e| e.0).map(|e| e.1);
                        let corner = match (up, side) {
                            (Some(0), Some(2)) => Some(1),
                            (Some(4), Some(2)) => Some(3),
                            (Some(4), Some(6)) => Some(5),
                            (Some(0), Some(6)) => Some(7),
                            _ => None,
                        };
                        let edge = [up, side, corner].into_iter().flatten().any(|bit| !joined(bit));
                        if edge { line } else { fill[(y * w + x) as usize] }
                    });
                });
            }
            Made::Quarters(from) => {
                let from: Vec<TilePixels> = from.iter().filter_map(|t| get(*t)).collect();
                if from.len() != 5 {
                    return None;
                }
                self.edit_terrains(id, "New terrain", |set| {
                    set.add_terrain(name, |way, x, y| {
                        let joined = |bit: u8| way >> bit & 1 != 0;
                        let (up, side) = (if y < h / 2 { 0 } else { 4 }, if x < w / 2 { 6 } else { 2 });
                        let corner = match (up, side) {
                            (0, 2) => 1,
                            (4, 2) => 3,
                            (4, _) => 5,
                            _ => 7,
                        };
                        let which = match (joined(up), joined(side)) {
                            (false, false) => 0,
                            (true, false) => 1,
                            (false, true) => 2,
                            (true, true) if !joined(corner) => 3,
                            _ => 4,
                        };
                        from[which][(y * w + x) as usize]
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
        let Some((map, set)) = self.active_map().filter(|(map, _)| map.grid.is_square()) else { return false };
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
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for &(c, r) in &laid {
        for (dx, dy) in AROUND.into_iter().chain([(0, 0)]) {
            let (c, r) = (c + dx, r + dy);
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
            let joins = AROUND.iter().enumerate().fold(0u8, |joins, (bit, (dx, dy))| {
                let (c, r) = (c + dx, r + dy);
                joins | ((!inside(c, r) || of(c, r) == Some(own)) as u8) << bit
            });
            let terrain = &set.terrains[own];
            // One that is right already stays, whichever variation it is.
            let now = map.get(c, r);
            let right = |t: usize| terrain.joins.get(&t).is_some_and(|j| plain(turned(*j, now)) == plain(joins));
            if now.tile().is_some_and(right) {
                continue;
            }
            let turn = (c.wrapping_mul(73_856_093) ^ r.wrapping_mul(19_349_663)).unsigned_abs() as usize >> 3;
            if let Some(tile) = terrain.tile_for(joins, turn) {
                out.push((c, r, Cell::of(tile)));
            }
        }
    }
    out
}

/// Small pictures of the five tiles that [`Made::Quarters`] asks for, to
/// draw over: a filled shape with a line round it.
pub fn starter(w: i32, h: i32, fill: Px, line: Px) -> Vec<TilePixels> {
    let edge = |x: i32, y: i32, n: usize| {
        let (ex, ey) = (x == 0 || x == w - 1, y == 0 || y == h - 1);
        match n {
            0 => ex || ey,
            1 => ex,
            2 => ey,
            3 => ex && ey,
            _ => false,
        }
    };
    let pixel = |n: usize, i: i32| if edge(i % w, i / w, n) { line } else { fill };
    (0..5).map(|n| (0..w * h).map(|i| pixel(n, i)).collect()).collect()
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
        let tiles = starter(4, 4, INK("#00ff00"), INK("#004000"));
        d.add_tilemap(Err(Tileset { id: 0, name: "ground".to_owned(), w: 4, h: 4, grid: None, tiles, terrains: Vec::new() }));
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
        assert_eq!(every_way().len(), 47);
        // A corner between two sides that are not both joined is nothing.
        assert_eq!(plain(0b0000_0011), 0b0000_0001);
        assert_eq!(plain(0b0000_0111), 0b0000_0111);
        // A tile joined above, turned clockwise, is joined on the right.
        assert_eq!(turned(0b0000_0001, Cell::of(0).turned(true)), 0b0000_0100);
        assert_eq!(turned(0b0000_0010, Cell::of(0).flipped(false)), 0b1000_0000);
    }

    #[test]
    fn a_terrain_draws_its_own_edges() {
        for made in [Made::Quarters([0, 1, 2, 3, 4]), Made::Outlined { tile: 4, line: INK("#004000") }] {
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
        let (mut d, _) = field(|| Made::Quarters([0, 1, 2, 3, 4]));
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
        assert_eq!(d.state.tileset(id).unwrap().terrains[0].tile_for(0b0101, 0), Some(2));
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
}
