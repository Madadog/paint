//! Layers put together from tiles.
//!
//! A [`Tileset`] is a set of small pictures of one size. A [`Tilemap`] says
//! which of them goes in each cell of a grid laid over the canvas, and which
//! way round. Like a layer of shapes, a layer with a map has its paint made
//! for it: change a tile and it changes wherever it is used.
//!
//! It works the other way too. Paint on such a layer with any tool and what
//! was painted goes back into the tiles ([`Document::absorb_tiles`]): into the
//! tile that was there, or into new ones made as they are needed.
//!
//! The cells of a map need not be boxes, nor of its tiles' size: see
//! [`crate::grid`]. Tiles taller than their cell stand on it and hide some of
//! what is behind them.

use crate::color::{PX_ZERO, Px, f_to_px, over_pf, px_to_f};
use crate::colorspace::Converter;
use crate::document::{DocState, Document};
use crate::grid::{Grid, Laid, Lean};
use crate::ground::Ground;
use crate::resample::{self, Filter};
use crate::terrain::Terrain;
use crate::tiles::{IRect, TileLayer, tile_index};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

/// The smallest and largest side a tile can have.
pub const TILE_SIDES: std::ops::RangeInclusive<i32> = 1..=512;

/// What is in one cell of a map: a tile and which way round it is, or
/// nothing. The number is laid out as the Tiled map editor lays out its own,
/// one more than the tile's place in its set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Cell(pub u32);

impl Cell {
    pub const EMPTY: Cell = Cell(0);
    /// Mirrored left to right.
    pub const FLIP_X: u32 = 1 << 31;
    /// Mirrored top to bottom.
    pub const FLIP_Y: u32 = 1 << 30;
    /// Rows and columns changed places, before either mirroring.
    pub const SWAP: u32 = 1 << 29;
    const FLAGS: u32 = Self::FLIP_X | Self::FLIP_Y | Self::SWAP;

    /// The tile at a place in the set, as it was drawn.
    pub fn of(tile: usize) -> Cell {
        Cell(tile as u32 + 1)
    }

    /// The place in the set of the tile here.
    pub fn tile(self) -> Option<usize> {
        (self.0 & !Self::FLAGS).checked_sub(1).map(|t| t as usize)
    }

    /// The same way round, with another tile.
    fn with_tile(self, tile: usize) -> Cell {
        Cell(self.0 & Self::FLAGS | Cell::of(tile).0)
    }

    pub fn flags(self) -> u32 {
        self.0 & Self::FLAGS
    }

    pub fn with_flags(self, flags: u32) -> Cell {
        if self.tile().is_none() { Cell::EMPTY } else { Cell(self.0 & !Self::FLAGS | flags & Self::FLAGS) }
    }

    /// Seen in a mirror standing beside it, or lying under it.
    pub fn flipped(self, upright: bool) -> Cell {
        self.with_flags(self.flags() ^ if upright { Self::FLIP_Y } else { Self::FLIP_X })
    }

    /// Given a quarter turn. Only square tiles can be.
    pub fn turned(self, clockwise: bool) -> Cell {
        let (x, y) = (self.0 & Self::FLIP_X != 0, self.0 & Self::FLIP_Y != 0);
        let (x, y) = if clockwise { (!y, x) } else { (y, !x) };
        let mut flags = (self.0 & Self::SWAP) ^ Self::SWAP;
        flags |= if x { Self::FLIP_X } else { 0 };
        flags |= if y { Self::FLIP_Y } else { 0 };
        self.with_flags(flags)
    }

    /// Which pixel of the tile shows at a pixel of the cell.
    #[inline]
    pub fn source(self, x: i32, y: i32, w: i32, h: i32) -> (i32, i32) {
        let x = if self.0 & Self::FLIP_X != 0 { w - 1 - x } else { x };
        let y = if self.0 & Self::FLIP_Y != 0 { h - 1 - y } else { y };
        if self.0 & Self::SWAP != 0 { (y, x) } else { (x, y) }
    }

    /// Every way round a tile of this size can be put: as it is first.
    fn ways(w: i32, h: i32) -> impl Iterator<Item = u32> {
        (0..if w == h { 8u32 } else { 4 }).map(|n| n.reverse_bits())
    }
}

/// One small picture, row by row.
pub type TilePixels = Arc<[Px]>;

/// Pictures of one size to build maps from.
#[derive(Clone, PartialEq)]
pub struct Tileset {
    pub id: u64,
    pub name: String,
    pub w: i32,
    pub h: i32,
    /// The grid they are laid on, if it is not one of boxes of their size.
    pub grid: Option<Grid>,
    pub tiles: Vec<TilePixels>,
    /// Tiles that choose themselves to join up.
    pub terrains: Vec<Terrain>,
    /// Tiles in which several kinds of ground meet.
    pub grounds: Vec<Ground>,
}

impl Tileset {
    /// The tiles that are to stay though no cell may have them.
    pub fn kept(&self) -> impl Iterator<Item = usize> {
        self.terrains.iter().flat_map(|t| t.joins.keys()).chain(self.grounds.iter().flat_map(|g| g.tiles.keys())).copied()
    }

    /// An empty set of tiles for a grid.
    pub fn empty(w: i32, h: i32, grid: Option<Grid>) -> Tileset {
        let grid = grid.filter(|g| *g != Grid { cell: [w, h], lean: Lean::Square });
        Tileset { id: 0, name: String::new(), w, h, grid, tiles: Vec::new(), terrains: Vec::new(), grounds: Vec::new() }
    }

    /// The grid its tiles are laid on.
    pub fn laid_on(&self) -> Grid {
        self.grid.unwrap_or(Grid { cell: [self.w, self.h], lean: Lean::Square })
    }

    /// Whether its tiles can be given a quarter turn.
    pub fn can_turn(&self) -> bool {
        self.w == self.h && self.laid_on().is_square()
    }

    pub fn blank(&self) -> TilePixels {
        vec![PX_ZERO; (self.w * self.h) as usize].into()
    }

    /// A tile's pixel where a cell shows it.
    #[inline]
    fn pixel(&self, cell: Cell, x: i32, y: i32) -> Px {
        let Some(tile) = cell.tile().and_then(|t| self.tiles.get(t)) else { return PX_ZERO };
        let (x, y) = cell.source(x, y, self.w, self.h);
        tile[(y * self.w + x) as usize]
    }

    /// How many tiles a sheet of them has in a row.
    pub fn sheet_columns(&self) -> i32 {
        let n = self.tiles.len().max(1) as f32;
        // As near square as whole tiles allow.
        ((n * self.h as f32 / self.w as f32).sqrt().ceil() as i32).clamp(1, self.tiles.len().max(1) as i32)
    }

    /// All the tiles laid out in rows, for looking at and for files.
    pub fn sheet(&self, columns: i32) -> TileLayer {
        let columns = columns.max(1);
        let rows = (self.tiles.len() as i32 + columns - 1) / columns;
        let mut out = TileLayer::new(columns * self.w, rows.max(1) * self.h);
        for (i, tile) in self.tiles.iter().enumerate() {
            let (cx, cy) = (i as i32 % columns, i as i32 / columns);
            let at = IRect::new(cx * self.w, cy * self.h, (cx + 1) * self.w, (cy + 1) * self.h);
            put_rect(&mut out, at, |x, y| tile[(y * self.w + x) as usize]);
        }
        out
    }

    /// Cut a sheet up into tiles. Blank ones at the end are left out.
    pub fn from_sheet(name: impl Into<String>, sheet: &TileLayer, w: i32, h: i32) -> Tileset {
        let (columns, rows) = (sheet.width() / w, sheet.height() / h);
        let mut tiles: Vec<TilePixels> = (0..rows)
            .flat_map(|cy| (0..columns).map(move |cx| (cx, cy)))
            .map(|(cx, cy)| (0..w * h).map(|i| sheet.get(cx * w + i % w, cy * h + i / w)).collect())
            .collect();
        while tiles.last().is_some_and(|t| blank(t)) {
            tiles.pop();
        }
        Tileset { name: name.into(), tiles, ..Tileset::empty(w, h, None) }
    }

    /// Every tile made into something else by way of a layer of its own.
    fn map_tiles(&mut self, w: i32, h: i32, f: impl Fn(&TileLayer) -> TileLayer) {
        for tile in &mut self.tiles {
            let mut layer = TileLayer::new(self.w, self.h);
            let bounds = layer.bounds();
            put_rect(&mut layer, bounds, |x, y| tile[(y * self.w + x) as usize]);
            let new = f(&layer);
            *tile = (0..w * h).map(|i| new.get(i % w, i / w)).collect();
        }
        (self.w, self.h) = (w, h);
    }
}

pub fn blank(pixels: &[Px]) -> bool {
    pixels.iter().all(|p| p[3] == 0)
}

/// Set every pixel of a rectangle; `f` counts from its corner.
fn put_rect(layer: &mut TileLayer, rect: IRect, f: impl Fn(i32, i32) -> Px) {
    layer.for_each_tile_mut(rect, |t, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                t[tile_index(x, y)] = f(x - rect.x0, y - rect.y0);
            }
        }
    });
}

/// Which tile goes where. The grid always just covers the canvas.
#[derive(Clone, Debug, PartialEq)]
pub struct Tilemap {
    /// The set the tiles are from.
    pub tileset: u64,
    pub laid: Laid,
    pub cells: Vec<Cell>,
}

impl std::ops::Deref for Tilemap {
    type Target = Laid;
    fn deref(&self) -> &Laid {
        &self.laid
    }
}

/// What a part of a map looks like, and which cell each pixel belongs to:
/// the foremost whose tile shows there, or else the one it is in.
struct Look {
    rect: IRect,
    pixels: Vec<Px>,
    owners: Vec<(i32, i32)>,
}

impl Tilemap {
    /// An empty map over a canvas, its lines running through `origin`.
    pub fn over(tileset: &Tileset, w: i32, h: i32, origin: [i32; 2]) -> Tilemap {
        Tilemap::laid(tileset, w, h, origin, false)
    }

    /// The same, with the row at `origin` pushed along or not.
    pub fn laid(tileset: &Tileset, w: i32, h: i32, origin: [i32; 2], pushed: bool) -> Tilemap {
        let laid = Laid::over(tileset.laid_on(), w, h, origin, pushed);
        Tilemap { tileset: tileset.id, laid, cells: vec![Cell::EMPTY; (laid.cols * laid.rows) as usize] }
    }

    /// Where a cell's tile goes: on the cell, and up from it if it is taller.
    pub fn tile_rect(&self, set: &Tileset, c: i32, r: i32) -> IRect {
        let b = self.cell_rect(c, r);
        IRect::new(b.x0, b.y1 - set.h, b.x0 + set.w, b.y1)
    }

    /// The cells whose tiles can reach into a rectangle, from the back to
    /// the front.
    fn reaching(&self, set: &Tileset, rect: IRect) -> Vec<(i32, i32)> {
        let [w, h] = self.grid.cell;
        let wide = IRect::new(rect.x0 - (set.w - w).max(0), rect.y0, rect.x1, rect.y1 + (set.h - h).max(0));
        let near = self.cells_near(wide);
        let mut out: Vec<(i32, i32)> = (near.y0..near.y1)
            .flat_map(|r| (near.x0..near.x1).map(move |c| (c, r)))
            .filter(|(c, r)| !self.tile_rect(set, *c, *r).intersect(rect).is_empty())
            .collect();
        if matches!(self.grid.lean, Lean::Columns(_)) {
            out.sort_by_key(|(c, r)| (self.cell_rect(*c, *r).y0, *c));
        }
        out
    }

    fn look(&self, set: &Tileset, rect: IRect) -> Look {
        let (w, n) = (rect.width(), rect.area().max(0) as usize);
        let owners = (0..n as i32).map(|i| self.cell_of(rect.x0 + i % w, rect.y0 + i / w)).collect();
        let mut look = Look { rect, pixels: vec![PX_ZERO; n], owners };
        for (c, r) in self.reaching(set, rect) {
            let (cell, at) = (self.get(c, r), self.tile_rect(set, c, r));
            if cell == Cell::EMPTY {
                continue;
            }
            let part = at.intersect(rect);
            for y in part.y0..part.y1 {
                for x in part.x0..part.x1 {
                    let px = set.pixel(cell, x - at.x0, y - at.y0);
                    if px[3] == 0 {
                        continue;
                    }
                    let i = ((y - rect.y0) * w + x - rect.x0) as usize;
                    let under = look.pixels[i];
                    look.pixels[i] = if px[3] == 65535 || under[3] == 0 { px } else { f_to_px(over_pf(px_to_f(under), px_to_f(px))) };
                    look.owners[i] = (c, r);
                }
            }
        }
        look
    }

    /// Paint a part of the map afresh.
    fn redraw(&self, set: &Tileset, pixels: &mut TileLayer, rect: IRect) {
        let rect = rect.intersect(pixels.bounds());
        if !rect.is_empty() {
            let look = self.look(set, rect);
            put_rect(pixels, rect, |x, y| look.pixels[(y * rect.width() + x) as usize]);
        }
    }

    fn at(&self, c: i32, r: i32) -> Option<usize> {
        ((0..self.cols).contains(&c) && (0..self.rows).contains(&r)).then_some((r * self.cols + c) as usize)
    }

    pub fn get(&self, c: i32, r: i32) -> Cell {
        self.at(c, r).map_or(Cell::EMPTY, |i| self.cells[i])
    }

    pub fn set(&mut self, c: i32, r: i32, cell: Cell) {
        if let Some(i) = self.at(c, r) {
            self.cells[i] = cell;
        }
    }

    /// Paint one cell afresh.
    fn draw_cell(&self, set: &Tileset, pixels: &mut TileLayer, c: i32, r: i32) {
        if set.grid.is_some() {
            return self.redraw(set, pixels, self.tile_rect(set, c, r));
        }
        let cell = self.get(c, r);
        put_rect(pixels, self.cell_rect(c, r), |x, y| set.pixel(cell, x, y));
    }

    /// The whole map as paint.
    pub fn render(&self, set: &Tileset, w: i32, h: i32) -> TileLayer {
        let mut out = TileLayer::new(w, h);
        if set.grid.is_some() {
            if self.cells.iter().any(|c| *c != Cell::EMPTY) {
                let all = out.bounds();
                self.redraw(set, &mut out, all);
                out.compact(all);
            }
            return out;
        }
        for r in 0..self.rows {
            for c in 0..self.cols {
                if self.get(c, r) != Cell::EMPTY {
                    self.draw_cell(set, &mut out, c, r);
                }
            }
        }
        out
    }

    /// The cells that `pixels` no longer shows as they are, each with what
    /// its tile would have to be. Only for maps of tiles that may overlap.
    fn repainted(&self, set: &Tileset, pixels: &TileLayer, rect: IRect) -> Vec<(i32, i32, Vec<Px>)> {
        if rect.is_empty() {
            return Vec::new();
        }
        let was = self.look(set, rect);
        let mut out: BTreeMap<(i32, i32), Vec<Px>> = BTreeMap::new();
        for (i, (old, owner)) in was.pixels.iter().zip(&was.owners).enumerate() {
            let (x, y) = (was.rect.x0 + i as i32 % rect.width(), was.rect.y0 + i as i32 / rect.width());
            let now = pixels.get(x, y);
            if now == *old || (now[3] == 0 && old[3] == 0) {
                continue;
            }
            let (c, r) = *owner;
            let (cell, at) = (self.get(c, r), self.tile_rect(set, c, r));
            let picture = out.entry((r, c)).or_insert_with(|| (0..set.w * set.h).map(|i| set.pixel(cell, i % set.w, i / set.w)).collect());
            // A tile smaller than its cell has no place for it.
            if at.contains(x, y) {
                picture[((y - at.y0) * set.w + x - at.x0) as usize] = now;
            }
        }
        out.into_iter().map(|((r, c), picture)| (c, r, picture)).collect()
    }

    /// The cells connected to one that hold the same, itself among them;
    /// or all that do, connected or not.
    pub fn alike(&self, c: i32, r: i32, connected: bool) -> Vec<(i32, i32)> {
        let Some(start) = self.at(c, r) else { return Vec::new() };
        let want = self.cells[start];
        let place = |i: usize| (i as i32 % self.cols, i as i32 / self.cols);
        if !connected {
            return (0..self.cells.len()).filter(|&i| self.cells[i] == want).map(place).collect();
        }
        let mut seen = vec![false; self.cells.len()];
        seen[start] = true;
        let (mut todo, mut out) = (vec![(c, r)], Vec::new());
        while let Some((c, r)) = todo.pop() {
            out.push((c, r));
            for (c, r) in self.beside(c, r) {
                if let Some(i) = self.at(c, r).filter(|&i| !seen[i] && self.cells[i] == want) {
                    seen[i] = true;
                    todo.push((c, r));
                }
            }
        }
        out
    }
}

/// A few cells put down together: what the tile tool lays.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    /// The set the tiles are from.
    pub tileset: u64,
    pub w: i32,
    pub h: i32,
    pub cells: Vec<Cell>,
    /// Whether its first row (or column) was pushed along where it is from,
    /// on a grid that has such.
    pub pushed: bool,
}

impl Block {
    pub fn one(tileset: u64, cell: Cell) -> Block {
        Block { tileset, w: 1, h: 1, cells: vec![cell], pushed: false }
    }

    /// The cells of a map in a box. Outside the grid there is nothing.
    pub fn from_map(map: &Tilemap, area: IRect) -> Block {
        let cells = (area.y0..area.y1).flat_map(|r| (area.x0..area.x1).map(move |c| (c, r))).map(|(c, r)| map.get(c, r)).collect();
        Block { tileset: map.tileset, w: area.width(), h: area.height(), cells, pushed: map.pushed_at(area.x0, area.y0) }
    }

    pub fn is_empty(&self) -> bool {
        self.cells.iter().all(|c| *c == Cell::EMPTY)
    }

    /// The cell at a place, the block repeating in every direction.
    pub fn get(&self, c: i32, r: i32) -> Cell {
        if self.cells.is_empty() {
            return Cell::EMPTY;
        }
        self.cells[(r.rem_euclid(self.h) * self.w + c.rem_euclid(self.w)) as usize]
    }

    /// What goes where when the block is put down on a map with its first
    /// cell at a place. Its empty cells leave alone what is there.
    pub fn at<'a>(&'a self, map: &'a Laid, c: i32, r: i32) -> impl Iterator<Item = (i32, i32, Cell)> + 'a {
        let w = self.w.max(1);
        self.cells.iter().enumerate().filter(|(_, cell)| **cell != Cell::EMPTY).map(move |(i, cell)| {
            let (c, r) = map.moved((c, r), (i as i32 % w, i as i32 / w), self.pushed);
            (c, r, *cell)
        })
    }

    /// The block's cell for one of a map's, when it repeats from a first one
    /// on.
    pub fn spread(&self, map: &Laid, first: (i32, i32), at: (i32, i32)) -> Cell {
        let (c, r) = map.counted(first, at, self.pushed);
        self.get(c, r)
    }

    /// Mirrored, as it was picked up from a grid of this form.
    pub fn flipped(&self, upright: bool, lean: Lean) -> Block {
        let from = |c: i32, r: i32| if upright { self.get(c, self.h - 1 - r) } else { self.get(self.w - 1 - c, r) };
        let cells = (0..self.w * self.h).map(|i| from(i % self.w, i / self.w).flipped(upright)).collect();
        // What was pushed one way is now pushed the other; or else another
        // row comes first.
        let pushed = match lean {
            Lean::Square => false,
            Lean::Rows(_) if upright => self.pushed != (self.h % 2 == 0),
            Lean::Columns(_) if !upright => self.pushed != (self.w % 2 == 0),
            _ => !self.pushed,
        };
        Block { cells, pushed, ..*self }
    }

    /// Given a quarter turn clockwise. Only for square tiles.
    pub fn turned(&self) -> Block {
        let (w, h) = (self.h, self.w);
        let cells = (0..w * h).map(|i| self.get(i / w, self.h - 1 - i % w).turned(true)).collect();
        Block { tileset: self.tileset, w, h, cells, pushed: false }
    }
}

/// What is happening to the whole canvas.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reframe {
    Shift(i32, i32),
    /// Mirrored left to right, or top to bottom.
    Flip {
        upright: bool,
    },
    Turn {
        clockwise: bool,
    },
    Scale(Filter),
    /// Turned by some other angle: no grid can follow.
    Lean,
}

/// Which cell of an old map one of the new map's comes from.
type Back = Box<dyn Fn(i32, i32) -> (i32, i32)>;

impl Reframe {
    /// What a scale from one canvas size to another makes of a length, if
    /// that is whole pixels.
    fn scaled(length: i32, from: i32, to: i32) -> Option<i32> {
        let v = length as i64 * to as i64;
        (v % from as i64 == 0).then_some((v / from as i64) as i32)
    }

    fn scaled_grid(grid: Grid, old: [i32; 2], new: [i32; 2]) -> Option<Grid> {
        let by = |length: i32, way: usize| Self::scaled(length, old[way], new[way]);
        let lean = match grid.lean {
            Lean::Square => Lean::Square,
            Lean::Rows(side) => Lean::Rows(by(side, 1)?),
            Lean::Columns(side) => Lean::Columns(by(side, 0)?),
        };
        Some(Grid { cell: [by(grid.cell[0], 0)?, by(grid.cell[1], 1)?], lean }).filter(Grid::is_sound)
    }

    /// The same for a map whose cells are not boxes of its tiles' size.
    fn leaning(self, map: &Tilemap, set: &Tileset, old: [i32; 2], new: [i32; 2]) -> Option<Tilemap> {
        let [w, h] = new;
        let (grid, last) = (map.grid, map.cell_rect(map.cols - 1, map.rows - 1));
        let half = |way: usize, on: bool| if on { grid.cell[way] / 2 } else { 0 };
        let mut cells: Box<dyn Fn(Cell) -> Cell> = Box::new(|c| c);
        // Where the new grid goes, and where its cells' middles come from.
        let (origin, pushed, back): (_, _, Back) = match self {
            Reframe::Shift(dx, dy) => ([map.origin[0] + dx, map.origin[1] + dy], map.laid.pushed, Box::new(move |x, y| (x - dx, y - dy))),
            // A mirror lying down would hang tall tiles from their cells.
            Reframe::Flip { upright: true } if set.h != grid.cell[1] => return None,
            Reframe::Flip { upright: false } if set.w != grid.cell[0] => return None,
            Reframe::Flip { upright } => {
                cells = Box::new(move |c| c.flipped(upright));
                let pushed = map.pushed_at(map.cols - 1, map.rows - 1);
                let mut at = if upright { [last.x0, h - last.y1] } else { [w - last.x1, last.y0] };
                match grid.lean {
                    Lean::Rows(_) => at[0] -= half(0, pushed),
                    Lean::Columns(_) => at[1] -= half(1, pushed),
                    Lean::Square => {}
                }
                (at, pushed, Box::new(move |x, y| if upright { (x, h - 1 - y) } else { (w - 1 - x, y) }))
            }
            Reframe::Turn { .. } | Reframe::Lean => return None,
            Reframe::Scale(_) => {
                let origin = [Self::scaled(map.origin[0], old[0], w)?, Self::scaled(map.origin[1], old[1], h)?];
                if Self::scaled_grid(grid, old, new)? != set.laid_on() {
                    return None;
                }
                let mut out = Tilemap::laid(set, w, h, origin, map.laid.pushed);
                for r in 0..out.rows {
                    for c in 0..out.cols {
                        out.set(c, r, map.get(c, r));
                    }
                }
                return Some(out);
            }
        };
        let mut out = Tilemap::laid(set, w, h, origin, pushed);
        for r in 0..out.rows {
            for c in 0..out.cols {
                let b = out.cell_rect(c, r);
                let (x, y) = back((b.x0 + b.x1) / 2, (b.y0 + b.y1) / 2);
                let (c0, r0) = map.cell_of(x, y);
                out.set(c, r, cells(map.get(c0, r0)));
            }
        }
        Some(out)
    }

    /// Do to a set of tiles what is done to a canvas they are used on.
    pub fn tileset(self, set: &mut Arc<Tileset>, old: [i32; 2], new: [i32; 2]) {
        match self {
            // Square tiles stay as they are: their cells are turned.
            Reframe::Turn { .. } if set.grid.is_some() => {}
            Reframe::Turn { clockwise } if set.w != set.h => {
                let (w, h) = (set.w, set.h);
                let from = move |x: i32, y: i32| if clockwise { (y, h - 1 - x) } else { (w - 1 - y, x) };
                Arc::make_mut(set).map_tiles(h, w, |t| t.remapped(h, w, from));
            }
            Reframe::Scale(filter) => {
                let sides = (Self::scaled(set.w, old[0], new[0]), Self::scaled(set.h, old[1], new[1]));
                let grid = set.grid.map(|g| Self::scaled_grid(g, old, new));
                if let (Some(w @ 1..), Some(h @ 1..), None | Some(Some(_))) = (sides.0, sides.1, grid) {
                    Arc::make_mut(set).grid = grid.flatten();
                    Arc::make_mut(set).map_tiles(w, h, |t| resample::scale_layer(t, w, h, filter));
                }
            }
            _ => {}
        }
    }

    /// The map as it is after the change, or `None` if tiles can no longer
    /// make it. `set` is its tileset after [`Self::tileset`].
    pub fn map(self, map: &Tilemap, set: &Tileset, old: [i32; 2], new: [i32; 2]) -> Option<Tilemap> {
        if set.grid.is_some() {
            return self.leaning(map, set, old, new);
        }
        let [w, h] = new;
        let cell = map.grid.cell;
        let end = [map.origin[0] + map.cols * cell[0], map.origin[1] + map.rows * cell[1]];
        let grid = |origin| Tilemap::over(set, w, h, origin);
        Some(match self {
            Reframe::Lean => return None,
            Reframe::Shift(dx, dy) => {
                let mut out = grid([map.origin[0] + dx, map.origin[1] + dy]);
                for r in 0..out.rows {
                    for c in 0..out.cols {
                        let at = out.cell_rect(c, r);
                        let (mc, mr) = map.cell_of(at.x0 - dx, at.y0 - dy);
                        out.set(c, r, map.get(mc, mr));
                    }
                }
                out
            }
            Reframe::Flip { upright } => {
                let mut out = grid(if upright { [map.origin[0], h - end[1]] } else { [w - end[0], map.origin[1]] });
                for r in 0..out.rows {
                    for c in 0..out.cols {
                        let cell = if upright { map.get(c, map.rows - 1 - r) } else { map.get(map.cols - 1 - c, r) };
                        out.set(c, r, cell.flipped(upright));
                    }
                }
                out
            }
            Reframe::Turn { clockwise } => {
                let square = cell[0] == cell[1];
                let mut out = grid(if clockwise { [old[1] - end[1], map.origin[0]] } else { [map.origin[1], old[0] - end[0]] });
                for r in 0..out.rows {
                    for c in 0..out.cols {
                        let cell = if clockwise { map.get(r, map.rows - 1 - c) } else { map.get(map.cols - 1 - r, c) };
                        out.set(
                            c,
                            r,
                            if square {
                                cell.turned(clockwise)
                            } else {
                                // The tile itself was turned: what mirrored
                                // it one way now has to the other.
                                let (x, y) = (cell.0 & Cell::FLIP_X, cell.0 & Cell::FLIP_Y);
                                cell.with_flags(x >> 1 | y << 1)
                            },
                        );
                    }
                }
                out
            }
            Reframe::Scale(_) => {
                let origin = [Self::scaled(map.origin[0], old[0], w)?, Self::scaled(map.origin[1], old[1], h)?];
                let tile = [Self::scaled(cell[0], old[0], w)?, Self::scaled(cell[1], old[1], h)?];
                if tile != [set.w, set.h] {
                    return None;
                }
                // A canvas scaled down can end short of the last cells.
                let mut fresh = grid(origin);
                for r in 0..fresh.rows {
                    for c in 0..fresh.cols {
                        fresh.set(c, r, map.get(c, r));
                    }
                }
                fresh
            }
        })
    }
}

/// What painting on a layer of tiles does to them.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TileEditing {
    /// Make new tiles for what is painted, instead of changing the tile
    /// that is there wherever it is used.
    pub grow: bool,
    /// A picture that is some tile mirrored or turned uses that tile.
    pub mirrored: bool,
}

impl Default for TileEditing {
    fn default() -> Self {
        Self { grow: true, mirrored: true }
    }
}

/// Finds the tile that looks like a picture.
struct Finder {
    known: HashMap<TilePixels, usize>,
    size: [i32; 2],
    /// How many ways round a tile may be to be taken for a picture.
    ways: usize,
}

impl Finder {
    fn new(set: &Tileset, mirrored: bool) -> Finder {
        let mut known = HashMap::new();
        for (i, tile) in set.tiles.iter().enumerate() {
            known.entry(tile.clone()).or_insert(i);
        }
        let ways = match (mirrored, set.laid_on().is_square()) {
            (false, _) => 1,
            (true, true) => 8,
            (true, false) => 4,
        };
        Finder { known, size: [set.w, set.h], ways }
    }

    fn find(&self, picture: &[Px]) -> Option<Cell> {
        let [w, h] = self.size;
        Cell::ways(w, h).take(self.ways).find_map(|flags| {
            if flags == 0 {
                return self.known.get(picture).map(|&i| Cell::of(i));
            }
            let tile = unturned(picture, Cell::of(0).with_flags(flags), w, h);
            self.known.get(&tile[..]).map(|&i| Cell::of(i).with_flags(flags))
        })
    }
}

/// The tile that looks like `picture` when put in a cell this way round.
fn unturned(picture: &[Px], cell: Cell, w: i32, h: i32) -> Vec<Px> {
    let mut tile = vec![PX_ZERO; picture.len()];
    for y in 0..h {
        for x in 0..w {
            let (tx, ty) = cell.source(x, y, w, h);
            tile[(ty * w + tx) as usize] = picture[(y * w + x) as usize];
        }
    }
    tile
}

/// Cut paint up into a map, adding the tiles it takes to the set.
fn cut_up(pixels: &TileLayer, set: &mut Tileset, mirrored: bool) -> Tilemap {
    let mut map = Tilemap::over(set, pixels.width(), pixels.height(), [0, 0]);
    let mut finder = Finder::new(set, mirrored);
    for r in 0..map.rows {
        for c in 0..map.cols {
            let at = map.tile_rect(set, c, r);
            let own = |x: i32, y: i32| set.grid.is_none() || map.cell_of(x, y) == (c, r);
            let pixel = |x: i32, y: i32| if own(x, y) { pixels.get(x, y) } else { PX_ZERO };
            let picture: Vec<Px> = (0..set.w * set.h).map(|i| pixel(at.x0 + i % set.w, at.y0 + i / set.w)).collect();
            if blank(&picture) {
                continue;
            }
            let cell = finder.find(&picture).unwrap_or_else(|| {
                let tile: TilePixels = picture.into();
                finder.known.insert(tile.clone(), set.tiles.len());
                set.tiles.push(tile);
                Cell::of(set.tiles.len() - 1)
            });
            map.set(c, r, cell);
        }
    }
    map
}

impl DocState {
    pub fn tileset(&self, id: u64) -> Option<&Arc<Tileset>> {
        self.tilesets.iter().find(|t| t.id == id)
    }

    fn tileset_mut(&mut self, id: u64) -> Option<&mut Tileset> {
        self.tilesets.iter_mut().find(|t| t.id == id).map(Arc::make_mut)
    }

    /// Every map there is, in whatever frame. Maps shared between frames
    /// come once.
    fn each_map(&self, mut f: impl FnMut(&Tilemap)) {
        for layer in &self.layers {
            layer.each_map(self.frame, &mut f);
        }
    }

    /// How often each tile of a set is used.
    pub fn tile_uses(&self, id: u64) -> Vec<usize> {
        let mut uses = vec![0; self.tileset(id).map_or(0, |t| t.tiles.len())];
        self.each_map(|map| {
            if map.tileset == id {
                for tile in map.cells.iter().filter_map(|c| c.tile()) {
                    if let Some(n) = uses.get_mut(tile) {
                        *n += 1;
                    }
                }
            }
        });
        uses
    }

    /// Whether any layer is made from a set.
    pub fn tileset_used(&self, id: u64) -> bool {
        let mut used = false;
        self.each_map(|map| used |= map.tileset == id);
        used
    }

    /// Change what every cell that uses a set holds, and paint the maps
    /// afresh.
    fn renumber(&mut self, id: u64, f: impl Fn(usize) -> Option<usize>) {
        let Some(set) = self.tileset(id).cloned() else { return };
        let (w, h, frame) = (self.width, self.height, self.frame);
        for layer in &mut self.layers {
            layer.each_cel(frame, |cel| {
                let Some(map) = cel.map.as_mut().filter(|m| m.tileset == id) else { return };
                for cell in &mut Arc::make_mut(map).cells {
                    *cell = cell.tile().and_then(&f).map_or(Cell::EMPTY, |t| cell.with_tile(t));
                }
                cel.pixels = map.render(&set, w, h);
            });
        }
    }

    /// Paint the cells that have any of these tiles afresh.
    fn redraw_tiles(&mut self, id: u64, tiles: &BTreeSet<usize>) {
        let Some(set) = self.tileset(id).cloned().filter(|_| !tiles.is_empty()) else { return };
        let frame = self.frame;
        for layer in &mut self.layers {
            layer.each_cel(frame, |cel| {
                let Some(map) = cel.map.as_ref().filter(|m| m.tileset == id) else { return };
                for r in 0..map.rows {
                    for c in 0..map.cols {
                        if map.get(c, r).tile().is_some_and(|t| tiles.contains(&t)) {
                            map.draw_cell(&set, &mut cel.pixels, c, r);
                        }
                    }
                }
            });
        }
    }
}

impl Document {
    /// The map being worked on, and the set its tiles are from.
    pub fn active_map(&self) -> Option<(&Arc<Tilemap>, &Arc<Tileset>)> {
        let map = self.active_layer().map.as_ref().filter(|_| !self.editing_mask())?;
        Some((map, self.state.tileset(map.tileset)?))
    }

    fn free_tileset_name(&self) -> String {
        (1..).map(|n| format!("Tiles {n}")).find(|name| self.state.tilesets.iter().all(|t| t.name != *name)).unwrap()
    }

    pub(crate) fn add_tileset(&mut self, mut set: Tileset) -> u64 {
        set.id = self.next_layer_id;
        self.next_layer_id += 1;
        if set.name.is_empty() {
            set.name = self.free_tileset_name();
        }
        let id = set.id;
        self.state.tilesets.push(Arc::new(set));
        id
    }

    /// Add an empty layer of tiles from a set the image has, or from a new
    /// one of tiles of some size.
    pub fn add_tilemap(&mut self, set: Result<u64, Tileset>) -> bool {
        if matches!(set, Ok(id) if self.state.tileset(id).is_none()) {
            return false;
        }
        self.checkpoint("Add tilemap");
        let id = set.unwrap_or_else(|set| self.add_tileset(set));
        let Some(set) = self.state.tileset(id).cloned() else { return false };
        let mut layer = self.fresh_layer(self.free_name("Tilemap"));
        layer.map = Some(Arc::new(Tilemap::over(&set, self.state.width, self.state.height, [0, 0])));
        self.insert_layer(layer);
        true
    }

    /// Cut the active layer up into tiles of a size, in every frame. Its
    /// looks stay as they are.
    pub fn tiles_from_layer(&mut self, w: i32, h: i32, grid: Option<Grid>) -> bool {
        let layer = self.active_layer();
        if !layer.has_paint() || layer.map.is_some() || self.locked() {
            return false;
        }
        self.checkpoint("Make tilemap from layer");
        let mut set = Tileset::empty(w, h, grid);
        let id = self.add_tileset(set.clone());
        set.id = id;
        let (frame, mirrored) = (self.state.frame, self.tile_editing.mirrored);
        self.active_layer_mut().each_cel(frame, |cel| {
            cel.vector = None;
            let map = cut_up(&cel.pixels, &mut set, mirrored);
            if set.grid.is_some() {
                // Tiles smaller than their cells do not hold all of it.
                cel.pixels = map.render(&set, cel.pixels.width(), cel.pixels.height());
            }
            cel.map = Some(Arc::new(map));
        });
        if let Some(slot) = self.state.tileset_mut(id) {
            slot.tiles = set.tiles;
        }
        true
    }

    /// Put tiles in cells of the active map, as part of a step already
    /// begun. What is outside the map or outside the selection is passed by.
    pub fn set_cells(&mut self, cells: &[(i32, i32, Cell)]) -> bool {
        if self.editing_mask() {
            return false;
        }
        let selection = self.state.selection.clone();
        let index = self.state.active.min(self.state.layers.len() - 1);
        let Some(mut map) = self.state.layers[index].map.clone() else { return false };
        let Some(set) = self.state.tileset(map.tileset).cloned() else { return false };
        let bounds = self.bounds();
        let mut changed = IRect::EMPTY;
        for &(c, r, cell) in cells {
            if map.at(c, r).is_none() || map.get(c, r) == cell || cell.tile().is_some_and(|t| t >= set.tiles.len()) {
                continue;
            }
            let rect = map.tile_rect(&set, c, r);
            if let Some(sel) = &selection {
                let b = map.cell_rect(c, r).intersect(bounds);
                if b.is_empty() || sel.get((b.x0 + b.x1) / 2, (b.y0 + b.y1) / 2) < 128 {
                    continue;
                }
            }
            Arc::make_mut(&mut map).set(c, r, cell);
            map.draw_cell(&set, &mut self.state.layers[index].pixels, c, r);
            changed.add(rect);
        }
        if changed.is_empty() {
            return false;
        }
        let layer = &mut self.state.layers[index];
        layer.pixels.compact(changed);
        layer.map = Some(map);
        self.damage(changed);
        true
    }

    /// Move the active map as a whole, as part of a step already begun: the
    /// grid goes along, so that the tiles stay as they are. `map` is how it
    /// was before.
    pub fn shift_map(&mut self, map: &Tilemap, dx: i32, dy: i32) {
        let Some(set) = self.state.tileset(map.tileset).cloned() else { return };
        let size = [self.state.width, self.state.height];
        let Some(moved) = Reframe::Shift(dx, dy).map(map, &set, size, size) else { return };
        let layer = self.active_layer_mut();
        layer.pixels = moved.render(&set, size[0], size[1]);
        layer.map = Some(Arc::new(moved));
        self.damage_all();
    }

    /// Take what was painted on a layer of tiles, inside `rect`, into its
    /// tiles, as part of the step that painted it. Does nothing to other
    /// layers. Call it after every change to a layer's paint.
    pub fn absorb_tiles(&mut self, index: usize, rect: IRect) {
        self.keep_to_palette(index, rect);
        let Some(mut map) = self.state.layers.get(index).and_then(|l| l.map.clone()) else { return };
        let Some(set) = self.state.tileset(map.tileset).cloned() else { return };
        let bounds = self.bounds();
        let pixels = &self.state.layers[index].pixels;
        let (w, h) = (set.w, set.h);
        // The cells that no longer look like their tile, with what they
        // look like now. What is off the canvas is as the tile has it.
        let mut painted: Vec<(i32, i32, Vec<Px>)> = Vec::new();
        let leaning = set.grid.is_some();
        if leaning {
            painted = map.repainted(&set, pixels, rect.intersect(bounds));
        }
        let over = if leaning { IRect::EMPTY } else { map.cells_near(rect.intersect(bounds)) };
        for r in over.y0..over.y1 {
            for c in over.x0..over.x1 {
                let (cell, at) = (map.get(c, r), map.cell_rect(c, r));
                let mut same = true;
                let picture: Vec<Px> = (0..w * h)
                    .map(|i| {
                        let (x, y) = (i % w, i / w);
                        let was = set.pixel(cell, x, y);
                        let (dx, dy) = (at.x0 + x, at.y0 + y);
                        if dx < 0 || dy < 0 || dx >= bounds.x1 || dy >= bounds.y1 {
                            return was;
                        }
                        let now = pixels.get(dx, dy);
                        same &= now == was || (now[3] == 0 && was[3] == 0);
                        now
                    })
                    .collect();
                if !same {
                    painted.push((c, r, picture));
                }
            }
        }
        if painted.is_empty() {
            return;
        }
        let id = map.tileset;
        let mut fresh = Tileset::clone(&set);
        // Tiles that now look different where other cells have them too, and
        // cells whose paint cannot stay.
        let (mut edited, mut refused) = (BTreeSet::new(), Vec::new());
        if self.tile_editing.grow {
            let mut uses = self.state.tile_uses(id);
            // A terrain or a ground needs its tiles as they are.
            for tile in set.kept() {
                uses.get_mut(tile).into_iter().for_each(|n| *n += 1);
            }
            let mut finder = Finder::new(&set, self.tile_editing.mirrored);
            // Tiles that this very change left without a use.
            let mut dropped = BTreeSet::new();
            let map = Arc::make_mut(&mut map);
            for (c, r, picture) in painted {
                let old = map.get(c, r);
                let cell = if blank(&picture) {
                    Cell::EMPTY
                } else if let Some(cell) = finder.find(&picture) {
                    cell
                } else {
                    let own = old.tile().filter(|&t| uses.get(t) == Some(&1));
                    let (place, cell, tile) = match own {
                        // Nothing else uses this tile: change it.
                        Some(t) => (t, old, unturned(&picture, old, w, h)),
                        None => {
                            // Such a tile makes room for the new one.
                            let t = dropped.pop_first().unwrap_or(fresh.tiles.len());
                            (t, Cell::of(t), picture)
                        }
                    };
                    let tile: TilePixels = tile.into();
                    if place == fresh.tiles.len() {
                        fresh.tiles.push(tile.clone());
                        uses.push(0);
                    } else {
                        if finder.known.get(&fresh.tiles[place]) == Some(&place) {
                            finder.known.remove(&fresh.tiles[place]);
                        }
                        fresh.tiles[place] = tile.clone();
                    }
                    finder.known.insert(tile, place);
                    cell
                };
                if let Some(t) = cell.tile() {
                    uses[t] += 1;
                    dropped.remove(&t);
                }
                if let Some(t) = old.tile().filter(|&t| t < uses.len()) {
                    uses[t] -= 1;
                    if uses[t] == 0 {
                        dropped.insert(t);
                    }
                }
                map.set(c, r, cell);
            }
            // The same goes for one left without a use only now.
            for t in dropped {
                let last = fresh.tiles.len() - 1;
                if last < set.tiles.len() {
                    break;
                }
                fresh.tiles[t] = fresh.tiles.pop().unwrap_or_else(|| fresh.blank());
                for cell in map.cells.iter_mut().filter(|c| c.tile() == Some(last)) {
                    *cell = cell.with_tile(t);
                }
            }
        } else {
            // Paint each tile as its cells were painted, wherever a pixel
            // is not what it was. Cells with no tile have none to change.
            let mut edits: HashMap<usize, Vec<Px>> = HashMap::new();
            for (c, r, picture) in &painted {
                let cell = map.get(*c, *r);
                let Some(tile) = cell.tile().filter(|&t| t < set.tiles.len()) else {
                    refused.push((*c, *r));
                    continue;
                };
                let old = &set.tiles[tile];
                let now = unturned(picture, cell, w, h);
                let edit = edits.entry(tile).or_insert_with(|| old.to_vec());
                for ((e, n), o) in edit.iter_mut().zip(&now).zip(old.iter()) {
                    if n != o {
                        *e = *n;
                    }
                }
            }
            for (tile, edit) in edits {
                fresh.tiles[tile] = edit.into();
                edited.insert(tile);
            }
        }
        let before = self.state.clone();
        self.state.layers[index].map = Some(map);
        if let Some(slot) = self.state.tileset_mut(id) {
            *slot = fresh;
        }
        self.state.redraw_tiles(id, &edited);
        // A cell with no tile to change goes back to being empty.
        if let (Some(set), Some(map)) = (self.state.tileset(id).cloned(), self.state.layers[index].map.clone()) {
            if leaning {
                // What is behind a tile may show where it was rubbed out.
                map.redraw(&set, &mut self.state.layers[index].pixels, rect);
            }
            for (c, r) in refused {
                map.draw_cell(&set, &mut self.state.layers[index].pixels, c, r);
            }
        }
        self.state.layers[index].pixels.compact(rect);
        self.damage_between(&before);
        self.damage(rect.expand(w.max(h)));
    }

    /// Change a set of tiles as one undo step. `f` says where each tile
    /// went to, or `None` for one that is gone.
    pub(crate) fn edit_tileset(&mut self, id: u64, label: &str, change: impl FnOnce(&mut Tileset) -> Vec<Option<usize>>) -> bool {
        let Some(mut set) = self.state.tileset(id).map(|t| Tileset::clone(t)) else { return false };
        let (old, marked) = (set.terrains.clone(), set.grounds.clone());
        let places = change(&mut set);
        // Unless the change was to the terrains themselves.
        if set.terrains == old {
            set.terrains.iter_mut().for_each(|t| t.renumber(&places));
        }
        if set.grounds == marked {
            set.grounds.iter_mut().for_each(|g| g.renumber(&places));
        }
        if self.state.tileset(id).is_some_and(|old| **old == set) {
            return false;
        }
        self.checkpoint(label);
        let before = self.state.clone();
        if let Some(slot) = self.state.tileset_mut(id) {
            *slot = set;
        }
        self.state.renumber(id, |t| places.get(t).copied().flatten());
        self.damage_between(&before);
        true
    }

    pub fn rename_tileset(&mut self, id: u64, name: &str) -> bool {
        if name.trim().is_empty() || self.state.tileset(id).is_none_or(|t| t.name == name.trim()) {
            return false;
        }
        self.checkpoint("Rename tileset");
        if let Some(set) = self.state.tileset_mut(id) {
            set.name = name.trim().to_owned();
        }
        true
    }

    /// Add a set of tiles read from somewhere, and give its id.
    pub fn import_tileset(&mut self, set: Tileset) -> u64 {
        self.checkpoint("Import tileset");
        let id = self.add_tileset(set);
        self.keep_all_to_palette();
        id
    }

    /// Remove a set that no layer uses.
    pub fn delete_tileset(&mut self, id: u64) -> bool {
        if self.state.tileset(id).is_none() || self.state.tileset_used(id) {
            return false;
        }
        self.checkpoint("Delete tileset");
        self.state.tilesets.retain(|t| t.id != id);
        true
    }

    /// Add a tile: a blank one, or a copy of another put after it. Says
    /// where it is.
    pub fn add_tile(&mut self, id: u64, copy: Option<usize>) -> Option<usize> {
        let count = self.state.tileset(id)?.tiles.len();
        let at = copy.filter(|&t| t < count).map_or(count, |t| t + 1);
        self.edit_tileset(id, if copy.is_some() { "Duplicate tile" } else { "Add tile" }, |set| {
            let tile = copy.and_then(|t| set.tiles.get(t).cloned()).unwrap_or_else(|| set.blank());
            set.tiles.insert(at, tile);
            (0..count).map(|t| Some(t + (t >= at) as usize)).collect()
        });
        Some(at)
    }

    /// Add several tiles at the end.
    pub fn add_tiles(&mut self, id: u64, tiles: Vec<TilePixels>) -> bool {
        self.edit_tileset(id, "Add tiles", |set| {
            let count = set.tiles.len();
            set.tiles.extend(tiles);
            (0..count).map(Some).collect()
        })
    }

    /// Remove a tile. Cells that had it are left empty.
    pub fn delete_tile(&mut self, id: u64, tile: usize) -> bool {
        self.edit_tileset(id, "Delete tile", |set| {
            let count = set.tiles.len();
            if tile < count {
                set.tiles.remove(tile);
            }
            (0..count).map(|t| (t != tile).then_some(t - (t > tile) as usize)).collect()
        })
    }

    /// Move a tile to another place in its set. The maps look the same.
    pub fn move_tile(&mut self, id: u64, from: usize, to: usize) -> bool {
        if from == to {
            return false;
        }
        self.edit_tileset(id, "Move tile", |set| {
            let count = set.tiles.len();
            let mut order: Vec<usize> = (0..count).collect();
            if from < count && to < count {
                let t = order.remove(from);
                order.insert(to, t);
                set.tiles = order.iter().map(|&t| set.tiles[t].clone()).collect();
            }
            let mut places = vec![None; count];
            for (now, &was) in order.iter().enumerate() {
                places[was] = Some(now);
            }
            places
        })
    }

    /// Mirror or turn the picture of a tile, wherever it is used.
    pub fn turn_tile(&mut self, id: u64, tile: usize, how: impl Fn(Cell) -> Cell) -> bool {
        self.edit_tileset(id, "Turn tile", |set| {
            let cell = how(Cell::of(tile));
            if tile < set.tiles.len() {
                set.tiles[tile] = (0..set.w * set.h).map(|i| set.pixel(cell, i % set.w, i / set.w)).collect();
            }
            let lean = set.laid_on().lean;
            set.terrains.iter_mut().for_each(|t| t.turn(tile, cell, lean));
            set.grounds.iter_mut().for_each(|g| g.turn(tile, cell, lean));
            (0..set.tiles.len()).map(Some).collect()
        })
    }

    /// Remove the tiles of a set that no cell uses and no terrain or ground
    /// needs.
    pub fn drop_unused_tiles(&mut self, id: u64) -> bool {
        let mut uses = self.state.tile_uses(id);
        for tile in self.state.tileset(id).iter().flat_map(|s| s.kept()) {
            uses.get_mut(tile).into_iter().for_each(|n| *n += 1);
        }
        self.edit_tileset(id, "Remove unused tiles", |set| {
            let mut kept = 0;
            let places: Vec<Option<usize>> = uses
                .iter()
                .map(|&n| {
                    (n > 0).then(|| {
                        kept += 1;
                        kept - 1
                    })
                })
                .collect();
            let mut place = places.iter();
            set.tiles.retain(|_| place.next().is_some_and(|p| p.is_some()));
            places
        })
    }

    /// Change the picture of every tile, and draw the maps anew with them.
    /// Part of a step begun already. True if any of them came out different.
    pub(crate) fn change_tiles(&mut self, f: impl Fn(&TileLayer) -> TileLayer) -> bool {
        let before = self.state.tilesets.clone();
        for set in &mut self.state.tilesets {
            let (w, h) = (set.w, set.h);
            Arc::make_mut(set).map_tiles(w, h, &f);
        }
        if self.state.tilesets == before {
            return false;
        }
        let (w, h, frame) = (self.width(), self.height(), self.state.frame);
        let sets = self.state.tilesets.clone();
        for layer in self.state.layers.iter_mut().filter(|l| l.map.is_some()) {
            layer.each_cel(frame, |cel| {
                if let Some(map) = &cel.map
                    && let Some(set) = sets.iter().find(|s| s.id == map.tileset)
                {
                    cel.pixels = map.render(set, w, h);
                }
            });
        }
        true
    }

    /// Bring the tiles into another colour space.
    pub(crate) fn convert_tilesets(&mut self, convert: &Converter) {
        for set in &mut self.state.tilesets {
            let (w, h) = (set.w, set.h);
            Arc::make_mut(set).map_tiles(w, h, |t| convert.layer(t));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;

    /// Everything there is to see of an image, in every frame.
    fn look(d: &Document) -> (Vec<Vec<u8>>, Vec<usize>) {
        (d.state.flat_frames().iter().map(|f| f.to_rgba8()).collect(), d.state.tilesets.iter().map(|t| t.tiles.len()).collect())
    }

    /// Frames, layers and maps fit each other.
    fn check(d: &Document, after: &str) {
        let s = &d.state;
        assert!(s.frame < s.frames.len(), "{after}");
        assert!(s.tags.iter().all(|t| t.from <= t.to && t.to < s.frames.len()), "{after}");
        for layer in &s.layers {
            assert!(layer.cels.is_empty() || layer.cels.len() == s.frames.len(), "{after}: {} cels", layer.cels.len());
            assert_eq!((layer.pixels.width(), layer.pixels.height()), (d.width(), d.height()), "{after}");
            if let Some(map) = &layer.map {
                let set = s.tileset(map.tileset).unwrap_or_else(|| panic!("{after}: the map's tiles are gone"));
                assert_eq!(map.cells.len() as i32, map.cols * map.rows, "{after}");
                assert!(map.cells.iter().filter_map(|c| c.tile()).all(|t| t < set.tiles.len()), "{after}");
                let drawn = map.render(set, d.width(), d.height());
                assert!(drawn.to_rgba8() == layer.pixels.to_rgba8(), "{after}: “{}” does not look like its map", layer.name);
            }
        }
    }

    #[test]
    fn whatever_is_done_fits_together_and_can_be_undone() {
        for seed in 0..300u64 {
            let mut rng = crate::color::Rng::new(seed + 1);
            let mut random = |n: usize| (rng.next_u64() >> 33) as usize % n.max(1);
            let mut d = Document::new(1, "any", 24, 16, Some(Rgba::WHITE));
            d.tile_editing = TileEditing { grow: seed % 3 != 0, mirrored: seed % 2 == 0 };
            let grid = match seed % 5 {
                0 => Some(Grid { cell: [8, 4], lean: Lean::Rows(0) }),
                1 => Some(Grid { cell: [8, 7], lean: Lean::Rows(3) }),
                2 => Some(Grid { cell: [6, 4], lean: Lean::Columns(2) }),
                3 => Some(Grid { cell: [5, 5], lean: Lean::Square }),
                _ => None,
            };
            let start = look(&d);
            let steps = d.undo_depth();
            let mut done = String::new();
            for _ in 0..45 {
                let (frames, layers) = (d.state.frames.len(), d.state.layers.len());
                let set = d.state.tilesets.get(random(d.state.tilesets.len())).map(|t| (t.id, t.tiles.len()));
                let (a, b) = (random(frames), random(frames));
                let range = a.min(b)..=a.max(b);
                let layer = random(layers);
                let what = random(30);
                match what {
                    0..=7 if d.paintable() => {
                        d.checkpoint("Paint");
                        let ink = [Rgba::BLACK, Rgba::rgb(1.0, 0.0, 0.0), Rgba::TRANSPARENT][random(3)].to_px();
                        let (x, y) = (random(24) as i32, random(16) as i32);
                        let (w, h) = (1 + random(9) as i32, 1 + random(9) as i32);
                        for (x, y) in (y..y + h).flat_map(|y| (x..x + w).map(move |x| (x, y))) {
                            if x < d.width() && y < d.height() {
                                d.target_mut().put(x, y, ink);
                            }
                        }
                        d.absorb_target();
                    }
                    8 if frames < 6 => drop(d.add_frame(true)),
                    9 if frames < 6 => drop(d.add_frame(false)),
                    10 => drop(d.delete_frames(range)),
                    11 => drop(d.move_frames(range, random(frames))),
                    12 => drop(d.reverse_frames(range)),
                    13 => drop(d.set_still(layer, random(2) == 0)),
                    14 => drop(d.link_cels(layer, range)),
                    15 => drop(d.unlink_cels(layer, range)),
                    16 => drop(d.copy_cel(layer, a, b)),
                    17 if layers < 5 => {
                        d.add_tilemap(Err(Tileset::empty(8, 8, grid)));
                    }
                    18 => drop(d.tiles_from_layer(8, 4, grid)),
                    19 => {
                        let count = d.active_map().map_or(0, |(_, set)| set.tiles.len());
                        if count > 0 {
                            d.checkpoint("Cells");
                            let cell = Cell::of(random(count)).flipped(random(2) == 0);
                            d.set_cells(&[(random(3) as i32, random(2) as i32, cell)]);
                        }
                    }
                    20 => drop(set.map(|(id, n)| d.delete_tile(id, random(n)))),
                    21 => drop(set.map(|(id, n)| d.turn_tile(id, random(n), |c| c.flipped(false)))),
                    22 => drop(set.map(|(id, _)| d.drop_unused_tiles(id))),
                    23 => drop(set.map(|(id, n)| d.move_tile(id, random(n), random(n)))),
                    24 if layers < 5 => d.duplicate_layer(),
                    25 => d.merge_down(),
                    26 => d.delete_layer(),
                    27 => d.flip_horizontal(),
                    28 => {
                        d.add_tag(range);
                    }
                    29 => {
                        d.move_layer(if random(2) == 0 { 1 } else { -1 });
                    }
                    _ => {}
                }
                d.go_to_frame(random(d.state.frames.len()));
                d.state.active = random(d.state.layers.len());
                done = format!(
                    "seed {seed}, {what} after{}",
                    done.rsplit_once("after").map_or("", |(_, d)| d).to_owned() + &format!(" {what}")
                );
                check(&d, &done);
            }
            let end = look(&d);
            while d.undo_depth() > steps && d.undo() {
                check(&d, &format!("undoing, {done}"));
            }
            assert!(look(&d) == start, "{done}");
            while d.redo() {}
            assert!(look(&d) == end, "{done}");
        }
    }

    #[test]
    fn blocks_of_tiles_turn_as_one() {
        let cells: Vec<Cell> = (0..6).map(Cell::of).collect();
        let b = Block { tileset: 1, w: 3, h: 2, cells, pushed: false };
        let turned = b.turned();
        assert_eq!((turned.w, turned.h), (2, 3));
        assert_eq!(turned.cells.iter().map(|c| c.tile().unwrap()).collect::<Vec<_>>(), [3, 0, 4, 1, 5, 2]);
        assert_eq!(b.turned().turned().turned().turned(), b);
        assert_eq!(b.flipped(false, Lean::Square).flipped(false, Lean::Square), b);
        assert_eq!(b.turned().turned(), b.flipped(true, Lean::Square).flipped(false, Lean::Square));
        let over_boxes = Laid::over(Grid { cell: [4, 4], lean: Lean::Square }, 90, 90, [0, 0], false);
        assert_eq!(b.get(-1, 2), Cell::of(2));
        assert_eq!(b.at(&over_boxes, 5, 7).last(), Some((7, 8, Cell::of(5))));
    }

    #[test]
    fn moving_a_map_keeps_its_tiles() {
        let mut d = Document::new(1, "m", 32, 32, None);
        d.add_tilemap(Err(Tileset {
            id: 0,
            name: String::new(),
            w: 8,
            h: 8,
            grid: None,
            tiles: vec![vec![px(9); 64].into()],
            terrains: Vec::new(),
            grounds: Vec::new(),
        }));
        d.checkpoint("cells");
        d.set_cells(&[(0, 0, Cell::of(0))]);
        let map = d.active_map().unwrap().0.clone();
        d.checkpoint("move");
        d.shift_map(&map, 3, 5);
        let (map, set) = d.active_map().unwrap();
        assert_eq!(set.tiles.len(), 1);
        assert_eq!(map.cell_rect(1, 1), IRect::new(3, 5, 11, 13));
        assert_eq!(d.active_layer().pixels.content_bounds(), IRect::new(3, 5, 11, 13));
    }

    fn px(n: u16) -> Px {
        [n, 0, 0, 65535]
    }

    /// An image with a layer of 4×4 tiles and nothing on it.
    fn mapped(w: i32, h: i32) -> Document {
        let mut d = Document::new(1, "t", w, h, None);
        d.add_tilemap(Err(Tileset {
            id: 0,
            name: String::new(),
            w: 4,
            h: 4,
            grid: None,
            tiles: Vec::new(),
            terrains: Vec::new(),
            grounds: Vec::new(),
        }));
        d
    }

    fn paint(d: &mut Document, dots: &[(i32, i32, Px)]) {
        d.checkpoint("paint");
        for &(x, y, p) in dots {
            d.active_layer_mut().pixels.put(x, y, p);
        }
        let (index, bounds) = (d.state.active, d.bounds());
        d.absorb_tiles(index, bounds);
        settled(d);
    }

    /// The paint is what the map makes it, and names only tiles there are.
    fn settled(d: &Document) {
        let (map, set) = d.active_map().unwrap();
        let made = map.render(set, d.width(), d.height());
        let shown = &d.active_layer().pixels;
        for y in 0..d.height() {
            for x in 0..d.width() {
                assert_eq!(made.get(x, y), shown.get(x, y), "at {x},{y}");
            }
        }
        assert!(map.cells.iter().filter_map(|c| c.tile()).all(|t| t < set.tiles.len()));
    }

    fn tiles(d: &Document) -> usize {
        d.active_map().unwrap().1.tiles.len()
    }

    #[test]
    fn cells_turn_the_way_pictures_do() {
        let (w, h) = (5, 5);
        let show = |cell: Cell, x, y| cell.source(x, y, w, h);
        for flags in Cell::ways(w, h) {
            let cell = Cell::of(3).with_flags(flags);
            for y in 0..h {
                for x in 0..w {
                    // What stands at a place after a turn is what stood
                    // where that place came from.
                    assert_eq!(show(cell.turned(true), x, y), show(cell, y, h - 1 - x));
                    assert_eq!(show(cell.turned(false), x, y), show(cell, w - 1 - y, x));
                    assert_eq!(show(cell.flipped(false), x, y), show(cell, w - 1 - x, y));
                    assert_eq!(show(cell.flipped(true), x, y), show(cell, x, h - 1 - y));
                }
            }
            assert_eq!(cell.turned(true).turned(false), cell);
            assert_eq!(cell.tile(), Some(3));
        }
        assert_eq!(Cell::EMPTY.turned(true).flipped(true), Cell::EMPTY);
        assert_eq!(Cell::ways(5, 5).collect::<BTreeSet<_>>().len(), 8);
        assert!(Cell::ways(5, 4).all(|f| f & Cell::SWAP == 0));
    }

    #[test]
    fn painting_makes_tiles_and_reuses_them() {
        let mut d = mapped(18, 8);
        assert_eq!((d.active_map().unwrap().0.cols, d.active_map().unwrap().0.rows), (5, 2));
        paint(&mut d, &[(0, 0, px(1)), (1, 0, px(2))]);
        assert_eq!(tiles(&d), 1);
        // The same picture elsewhere is the same tile; mirrored, it is that
        // tile mirrored.
        paint(&mut d, &[(4, 0, px(1)), (5, 0, px(2)), (11, 4, px(1)), (10, 4, px(2))]);
        assert_eq!(tiles(&d), 1);
        let map = d.active_map().unwrap().0.clone();
        assert_eq!((map.get(1, 0), map.get(2, 1)), (Cell::of(0), Cell::of(0).flipped(false)));
        // A change to one of them is a tile of its own.
        paint(&mut d, &[(6, 2, px(9))]);
        assert_eq!((tiles(&d), d.active_map().unwrap().0.get(1, 0)), (2, Cell::of(1)));
        assert_eq!(d.active_layer().pixels.get(2, 2), PX_ZERO);
        // Which can then be changed without making another.
        paint(&mut d, &[(6, 3, px(9))]);
        assert_eq!(tiles(&d), 2);
        // Rubbed out, the cell is empty.
        paint(&mut d, &[(0, 0, PX_ZERO), (1, 0, PX_ZERO)]);
        assert_eq!(d.active_map().unwrap().0.get(0, 0), Cell::EMPTY);
        // One undo step each, tiles and all.
        while d.undo_depth() > 2 {
            d.undo();
        }
        assert_eq!(tiles(&d), 1);
        settled(&d);
    }

    #[test]
    fn a_tile_out_of_use_makes_room_for_the_next() {
        let mut d = mapped(16, 4);
        paint(&mut d, &[(0, 0, px(1)), (4, 0, px(1))]);
        assert_eq!(tiles(&d), 1);
        // Both changed alike in one go: the tile they shared is not left
        // over.
        paint(&mut d, &[(0, 1, px(3)), (4, 1, px(3))]);
        let map = d.active_map().unwrap().0.clone();
        assert_eq!(map.get(0, 0), map.get(1, 0));
        assert_eq!((tiles(&d), map.get(0, 0)), (1, Cell::of(0)));
        settled(&d);
    }

    #[test]
    fn painting_a_tile_changes_it_everywhere() {
        let mut d = mapped(16, 8);
        paint(&mut d, &[(0, 0, px(1)), (4, 0, px(1)), (15, 7, px(1))]);
        assert_eq!(tiles(&d), 1);
        d.tile_editing.grow = false;
        paint(&mut d, &[(5, 1, px(7)), (9, 1, px(7))]);
        assert_eq!(tiles(&d), 1);
        let at = |d: &Document, x, y| d.active_layer().pixels.get(x, y);
        assert_eq!((at(&d, 1, 1), at(&d, 5, 1), at(&d, 14, 6)), (px(7), px(7), px(7)));
        // There was no tile here to change.
        assert_eq!(at(&d, 9, 1), PX_ZERO);
    }

    #[test]
    fn turning_the_canvas_turns_the_map() {
        for (w, h) in [(4, 4), (4, 3)] {
            let mut d = Document::new(1, "t", 18, 11, None);
            for i in 0..18 * 11 {
                d.active_layer_mut().pixels.put(i % 18, i / 18, px((i * i % 37) as u16 + 1));
            }
            assert!(d.tiles_from_layer(w, h, None));
            settled(&d);
            let plain = d.active_layer().pixels.clone();
            let mut same = Document::new(1, "t", 18, 11, None);
            same.active_layer_mut().pixels = plain;
            let steps: [fn(&mut Document); 6] = [
                |d| d.flip_horizontal(),
                |d| d.rotate_quarter(true),
                |d| d.flip_vertical(),
                |d| d.resize_canvas(9, 21, -3, 2),
                |d| d.rotate_quarter(false),
                |d| {
                    d.scale_image(d.width() * 2, d.height() * 2, Filter::Nearest);
                },
            ];
            for (n, step) in steps.into_iter().enumerate() {
                step(&mut d);
                step(&mut same);
                assert!(d.active_layer().map.is_some(), "step {n} lost the map");
                settled(&d);
                for y in 0..d.height() {
                    for x in 0..d.width() {
                        assert_eq!(d.active_layer().pixels.get(x, y), same.active_layer().pixels.get(x, y), "{w}×{h} step {n} at {x},{y}");
                    }
                }
            }
            // A size that would cut pixels of a tile in two makes it paint.
            d.scale_image(d.width() + 1, d.height(), Filter::Nearest);
            assert!(d.active_layer().map.is_none());
        }
    }

    #[test]
    fn tiles_can_be_moved_about_without_the_map_changing() {
        let mut d = mapped(12, 4);
        paint(&mut d, &[(0, 0, px(1)), (4, 1, px(2)), (8, 2, px(3))]);
        let id = d.active_map().unwrap().1.id;
        let looks = d.active_layer().pixels.clone();
        let same = |d: &Document| (0..48).all(|i| d.active_layer().pixels.get(i % 12, i / 12) == looks.get(i % 12, i / 12));
        assert!(d.move_tile(id, 0, 2) && same(&d));
        assert_eq!(d.active_map().unwrap().0.get(0, 0), Cell::of(2));
        assert_eq!(d.add_tile(id, Some(0)), Some(1));
        assert!(same(&d) && tiles(&d) == 4);
        assert_eq!(d.state.tile_uses(id), [1, 0, 1, 1]);
        assert!(d.drop_unused_tiles(id) && same(&d) && tiles(&d) == 3);
        assert!(!d.drop_unused_tiles(id));
        // A deleted tile leaves its cells empty and the rest alone.
        assert!(d.delete_tile(id, 2));
        assert_eq!((d.active_layer().pixels.get(0, 0), d.active_layer().pixels.get(4, 1)), (PX_ZERO, px(2)));
        settled(&d);
        assert!(!d.delete_tileset(id), "it is in use");
    }

    #[test]
    fn strokes_and_fills_go_into_the_tiles() {
        let mut d = mapped(16, 16);
        d.fill_layer(Rgba::rgb(1.0, 0.0, 0.0));
        settled(&d);
        assert_eq!(tiles(&d), 1);
        d.clear_layer();
        settled(&d);
        assert!(d.active_map().unwrap().0.cells.iter().all(|c| *c == Cell::EMPTY));
        d.begin_stroke(crate::document::StrokeMode::Paint(crate::blend::BlendMode::Normal), 1.0, "s");
        d.overlay.as_mut().unwrap().buf.fill_rect(IRect::new(2, 2, 6, 3), px(5));
        d.end_stroke(IRect::new(2, 2, 6, 3));
        settled(&d);
        // The two ends of the stroke are mirror images. The red tile is
        // still there to be used again.
        assert_eq!((tiles(&d), d.state.tile_uses(d.active_map().unwrap().1.id)), (2, vec![0, 2]));
        assert_eq!(d.undo_label(), Some("s"));
        assert!(d.rasterise_layer());
        assert!(d.active_layer().map.is_none() && d.active_layer().pixels.get(3, 2) == px(5));
    }

    #[test]
    fn sheets_hold_every_tile() {
        let set = Tileset {
            id: 1,
            name: "s".to_owned(),
            w: 2,
            grid: None,
            h: 3,
            tiles: (1..=5).map(|n| vec![px(n); 6].into()).collect(),
            terrains: Vec::new(),
            grounds: Vec::new(),
        };
        let sheet = set.sheet(2);
        assert_eq!((sheet.width(), sheet.height()), (4, 9));
        let back = Tileset::from_sheet("s", &sheet, 2, 3);
        assert_eq!(back.tiles, set.tiles);
        assert!((2..=5).contains(&set.sheet_columns()));
    }

    #[test]
    fn placing_keeps_to_the_selection_and_the_map() {
        let mut d = mapped(12, 8);
        paint(&mut d, &[(0, 0, px(1))]);
        d.set_selection(Some(crate::selection::Selection::from_rect(12, 8, IRect::new(4, 0, 8, 8))), "Select");
        d.checkpoint("Place tiles");
        assert!(d.set_cells(&[(1, 1, Cell::of(0)), (2, 1, Cell::of(0)), (7, 7, Cell::of(0)), (1, 0, Cell::of(40))]));
        let map = d.active_map().unwrap().0.clone();
        assert_eq!((map.get(1, 1), map.get(2, 1), map.get(1, 0)), (Cell::of(0), Cell::EMPTY, Cell::EMPTY));
        settled(&d);
        assert_eq!(map.alike(0, 1, true), [(0, 1)]);
        assert_eq!(map.alike(1, 1, false), [(0, 0), (1, 1)]);
        assert_eq!(map.alike(1, 0, true).len(), 3);
    }

    /// An image with an empty layer of tiles on diamonds of 8 by 4.
    fn diamonds(h: i32) -> Document {
        let mut d = Document::new(1, "d", 40, 24, None);
        d.add_tilemap(Err(Tileset::empty(8, h, Some(Grid { cell: [8, 4], lean: Lean::Rows(0) }))));
        d
    }

    #[test]
    fn what_is_painted_goes_to_the_cell_it_is_in() {
        let mut d = diamonds(4);
        let map = d.active_map().unwrap().0.clone();
        let (a, b) = (map.cell_of(19, 8), map.cell_of(19, 12));
        // A line down through the points of two diamonds.
        assert_ne!(a, b);
        let line: Vec<_> = (8..13).map(|y| (19, y, px(y as u16))).collect();
        paint(&mut d, &line);
        let map = d.active_map().unwrap().0.clone();
        assert_eq!(tiles(&d), map.cells.iter().filter(|c| **c != Cell::EMPTY).count());
        assert!(map.get(a.0, a.1) != Cell::EMPTY && map.get(b.0, b.1) != Cell::EMPTY);
        // The same diamond filled in two places is one tile.
        let mut d = diamonds(4);
        let fill = |d: &Document, at| {
            let map = d.active_map().unwrap().0.clone();
            let all = (0..24).flat_map(|y| (0..40).map(move |x| (x, y)));
            all.filter(|(x, y)| map.cell_of(*x, *y) == at).map(|(x, y)| (x, y, px(5))).collect::<Vec<_>>()
        };
        let (one, two) = (fill(&d, (2, 3)), fill(&d, (3, 4)));
        assert_eq!((one.len(), two.len()), (16, 16));
        paint(&mut d, &[one, two].concat());
        assert_eq!(tiles(&d), 1);
        // Cut up from a plain layer it comes to the same.
        let looks = d.active_layer().pixels.clone();
        let mut plain = Document::new(1, "p", 40, 24, None);
        plain.active_layer_mut().pixels = looks.clone();
        assert!(plain.tiles_from_layer(8, 4, Some(Grid { cell: [8, 4], lean: Lean::Rows(0) })));
        assert_eq!(plain.active_map().unwrap().1.tiles.len(), 1);
        settled(&plain);
        assert!(plain.active_layer().pixels.to_rgba8() == looks.to_rgba8());
    }

    #[test]
    fn tall_tiles_hide_what_is_behind_them() {
        let mut d = diamonds(10);
        let id = d.active_map().unwrap().1.id;
        let post: TilePixels = (0..80).map(|i| if i % 8 == 3 { px(7) } else { PX_ZERO }).collect();
        d.add_tiles(id, vec![vec![px(1); 80].into(), post]);
        d.checkpoint("cells");
        // A wall, and a post in front of it.
        let map = d.active_map().unwrap().0.clone();
        let (wall, front) = ((2, 3), *map.beside(2, 3).iter().max_by_key(|(_, r)| *r).unwrap());
        d.set_cells(&[(front.0, front.1, Cell::of(1)), (wall.0, wall.1, Cell::of(0))]);
        settled(&d);
        let (at, set) = (map.tile_rect(d.active_map().unwrap().1, front.0, front.1), d.active_map().unwrap().1.clone());
        let back = map.tile_rect(&set, wall.0, wall.1);
        let spot = (at.x0 + 3, back.y1 - 3);
        assert!(at.contains(spot.0, spot.1) && back.contains(spot.0, spot.1));
        assert_eq!(d.active_layer().pixels.get(spot.0, spot.1), px(7));
        // Painting on the post changes the post, and rubbing it out shows
        // the wall behind it.
        d.tile_editing.grow = false;
        paint(&mut d, &[(spot.0, spot.1, px(9))]);
        let t = |d: &Document, n: usize| d.active_map().unwrap().1.tiles[n].iter().filter(|p| **p == px(9)).count();
        assert_eq!((t(&d, 0), t(&d, 1)), (0, 1));
        paint(&mut d, &[(spot.0, spot.1, PX_ZERO)]);
        assert_eq!(d.active_layer().pixels.get(spot.0, spot.1), px(1));
        // Taken away, the wall is whole again.
        d.checkpoint("cells");
        d.set_cells(&[(front.0, front.1, Cell::EMPTY)]);
        settled(&d);
        assert!((back.y0.max(0)..back.y1).all(|y| (back.x0..back.x1).all(|x| d.active_layer().pixels.get(x, y) == px(1))));
    }

    #[test]
    fn canvases_of_other_grids_are_turned_over_and_moved() {
        for (grid, size) in [
            (Grid { cell: [8, 4], lean: Lean::Rows(0) }, [8, 4]),
            (Grid { cell: [8, 7], lean: Lean::Rows(3) }, [8, 7]),
            (Grid { cell: [7, 8], lean: Lean::Columns(3) }, [7, 8]),
            (Grid { cell: [8, 4], lean: Lean::Rows(0) }, [8, 9]),
            (Grid { cell: [6, 6], lean: Lean::Square }, [6, 11]),
        ] {
            let mut d = Document::new(1, "d", 48, 40, None);
            let n = size[0] * size[1];
            // Only what is in the cell, as corners would hide each other.
            let one = Laid::over(grid, 1, 1, [0, 0], false);
            let (at, c) =
                (one.cell_rect(1, 1), one.cell_of(one.cell_rect(1, 1).x0 + size[0] / 2, one.cell_rect(1, 1).y0 + grid.cell[1] / 2));
            let inside = |i: i32| one.cell_of(at.x0 + i % size[0], at.y1 - size[1] + i / size[0]) == c;
            let dot = |t: u16, i: i32| if inside(i) { px(t * 1000 + i as u16) } else { PX_ZERO };
            let tiles: Vec<TilePixels> = (1..4u16).map(|t| (0..n).map(|i| dot(t, i)).collect()).collect();
            d.add_tilemap(Err(Tileset { tiles, ..Tileset::empty(size[0], size[1], Some(grid)) }));
            let map = d.active_map().unwrap().0.clone();
            d.checkpoint("cells");
            // Away from the edges, where a mirror would bring in cells that
            // are not wholly on the canvas.
            let inner: Vec<_> = (2..map.rows - 2).flat_map(|r| (2..map.cols - 2).map(move |c| (c, r))).collect();
            d.set_cells(&inner.iter().map(|(c, r)| (*c, *r, Cell::of(((c * 7 + r * 3) % 3) as usize))).collect::<Vec<_>>());
            let was = d.active_layer().pixels.clone();
            assert!(!was.content_bounds().is_empty());
            d.flip_horizontal();
            assert!(d.active_map().is_some());
            settled(&d);
            if size == grid.cell {
                let l = &d.active_layer().pixels;
                assert!((0..40).all(|y| (0..48).all(|x| l.get(x, y) == was.get(47 - x, y))), "{grid:?}");
                d.flip_vertical();
                settled(&d);
                let l = &d.active_layer().pixels;
                assert!((0..40).all(|y| (0..48).all(|x| l.get(x, y) == was.get(47 - x, 39 - y))), "{grid:?}");
                d.flip_vertical();
            }
            d.flip_horizontal();
            assert!(d.active_layer().pixels.to_rgba8() == was.to_rgba8());
            // Moved, and enlarged to twice the size.
            let map = d.active_map().unwrap().0.clone();
            d.checkpoint("move");
            d.shift_map(&map, 3, -5);
            settled(&d);
            assert_eq!(d.active_layer().pixels.get(20, 15), was.get(17, 20));
            d.scale_image(96, 80, Filter::Nearest);
            assert!(d.active_map().is_some(), "{grid:?}");
            settled(&d);
            assert_eq!(d.active_layer().pixels.get(41, 30), was.get(17, 20));
        }
    }
}
