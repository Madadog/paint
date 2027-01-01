//! The grids tiles are laid on: squares, diamonds and hexagons.
//!
//! In the last two, every other row (or column) is pushed along by half a
//! cell, and the rows reach into each other. A diamond is a hexagon whose
//! upright sides have no length, so one way of reckoning does for both.
//! Every pixel belongs to exactly one cell.

use crate::tiles::IRect;
use eframe::egui::{Vec2, vec2};

/// Whether every other row or column of a grid is pushed along, and how long
/// the straight sides between them are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Lean {
    /// None is: a grid of boxes.
    #[default]
    Square,
    /// Rows of diamonds (with sides of 0) or of hexagons that stand on a
    /// point.
    Rows(i32),
    /// Columns of them, lying on a side.
    Columns(i32),
}

/// The size and form of a grid's cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Grid {
    pub cell: [i32; 2],
    #[serde(default)]
    pub lean: Lean,
}

/// Which way the eight neighbours of a cell lie, clockwise. On boxes the
/// first is the one above, and every other one meets it at a corner. On
/// diamonds and hexagons it is the one up and to the right. The Tiled map
/// editor goes round the same way.
pub fn around(lean: Lean) -> [(i32, i32); 8] {
    match lean {
        Lean::Square => [(0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1)],
        _ => [(1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1)],
    }
}

/// Which of the neighbours share a side with a cell, as bits.
pub fn sides(lean: Lean) -> u8 {
    match lean {
        Lean::Rows(side) if side > 0 => 0b0111_0111,
        Lean::Columns(side) if side > 0 => 0b1101_1101,
        _ => 0b0101_0101,
    }
}

/// A side for hexagons of this breadth: about half, and such that the pixels
/// come out even.
pub fn fair_side(across: i32) -> i32 {
    let side = across / 2;
    if (across - side) % 2 == 0 { side } else { side + 1 }
}

fn up(a: i32, b: i32) -> i32 {
    -(-a).div_euclid(b)
}

fn swapped(p: [i32; 2]) -> [i32; 2] {
    [p[1], p[0]]
}

impl Grid {
    /// Whether the numbers make a grid at all.
    pub fn is_sound(&self) -> bool {
        let [w, h] = self.cell;
        let fits = |across: i32, along: i32, side: i32| across % 2 == 0 && side >= 0 && side < along && (along - side) % 2 == 0;
        w > 0
            && h > 0
            && match self.lean {
                Lean::Square => true,
                Lean::Rows(side) => fits(w, h, side),
                Lean::Columns(side) => fits(h, w, side),
            }
    }

    pub fn is_square(&self) -> bool {
        self.lean == Lean::Square
    }

    /// For grids that lean: the breadth of a cell along its row, its height
    /// across it, and its side, whichever way the rows run.
    fn across(&self) -> (i32, i32, i32) {
        match self.lean {
            Lean::Rows(side) => (self.cell[0], self.cell[1], side),
            Lean::Columns(side) => (self.cell[1], self.cell[0], side),
            Lean::Square => (self.cell[0], self.cell[1], self.cell[1]),
        }
    }

    /// How far it is from one cell to the next, across and down.
    pub fn step(&self) -> [i32; 2] {
        let (w, h, side) = self.across();
        match self.lean {
            Lean::Square => self.cell,
            Lean::Rows(_) => [w, (h + side) / 2],
            Lean::Columns(_) => [(h + side) / 2, w],
        }
    }

    /// The lines round a cell, from the corner of the box it is in.
    pub fn outline(&self) -> Vec<Vec2> {
        let (w, h, side) = self.across();
        let (cap, half) = ((h - side) / 2, w / 2);
        let points = match self.lean {
            Lean::Square => vec![[0, 0], [w, 0], [w, h], [0, h]],
            _ if side == 0 => vec![[half, 0], [w, cap], [half, h], [0, cap]],
            _ => vec![[half, 0], [w, cap], [w, cap + side], [half, h], [0, cap + side], [0, cap]],
        };
        let turned = matches!(self.lean, Lean::Columns(_));
        points.into_iter().map(|p| if turned { swapped(p) } else { p }).map(|[x, y]| vec2(x as f32, y as f32)).collect()
    }
}

/// A grid laid over a canvas.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Laid {
    pub grid: Grid,
    /// Where the box of the first cell would be if its row were not pushed.
    pub origin: [i32; 2],
    /// Whether it is the first row (or column) that is pushed along, and
    /// not the second.
    pub pushed: bool,
    pub cols: i32,
    pub rows: i32,
}

impl Laid {
    /// A grid that just covers a canvas of `w` by `h`, one cell of which is
    /// at `origin`, in a row that is pushed along or not.
    pub fn over(grid: Grid, w: i32, h: i32, origin: [i32; 2], pushed: bool) -> Laid {
        if grid.is_square() {
            let snap = |o: i32, side: i32| -((-o).rem_euclid(side));
            let origin = [snap(origin[0], grid.cell[0]), snap(origin[1], grid.cell[1])];
            let (cols, rows) = (up(w - origin[0], grid.cell[0]), up(h - origin[1], grid.cell[1]));
            return Laid { grid, origin, pushed: false, cols, rows };
        }
        let turned = matches!(grid.lean, Lean::Columns(_));
        let (origin, size) = if turned { (swapped(origin), [h, w]) } else { (origin, [w, h]) };
        let (across, along, side) = grid.across();
        let (cap, step) = ((along - side) / 2, (along + side) / 2);
        // The first row's points are off the canvas, and so is the edge of
        // those that are pushed.
        let rows_up = up(origin[1] + cap, step);
        let y = origin[1] - rows_up * step;
        let x = origin[0] - up(origin[0] + across / 2, across) * across;
        let (cols, rows) = (up(size[0] - x, across), up(size[1] - y, step));
        let pushed = pushed != (rows_up.rem_euclid(2) == 1);
        if turned {
            Laid { grid, origin: [y, x], pushed, cols: rows, rows: cols }
        } else {
            Laid { grid, origin: [x, y], pushed, cols, rows }
        }
    }

    /// Whether a row (or column, where they are what leans) is pushed along.
    fn is_pushed(&self, n: i32) -> bool {
        (n.rem_euclid(2) == 1) != self.pushed
    }

    /// Whether a cell's row, or column, is pushed along.
    pub fn pushed_at(&self, c: i32, r: i32) -> bool {
        match self.grid.lean {
            Lean::Square => false,
            Lean::Rows(_) => self.is_pushed(r),
            Lean::Columns(_) => self.is_pushed(c),
        }
    }

    /// The box a cell is in.
    pub fn cell_rect(&self, c: i32, r: i32) -> IRect {
        let (step, half) = (self.grid.step(), |on: bool, side: i32| if on { side / 2 } else { 0 });
        let [w, h] = self.grid.cell;
        let (x, y) = (self.origin[0] + c * step[0], self.origin[1] + r * step[1]);
        let on = self.pushed_at(c, r);
        let (x, y) = match self.grid.lean {
            Lean::Columns(_) => (x, y + half(on, h)),
            _ => (x + half(on, w), y),
        };
        IRect::new(x, y, x + w, y + h)
    }

    /// The cell a pixel is in, which may be outside the grid.
    pub fn cell_of(&self, x: i32, y: i32) -> (i32, i32) {
        let (x, y) = (x - self.origin[0], y - self.origin[1]);
        let turned = match self.grid.lean {
            Lean::Square => return (x.div_euclid(self.grid.cell[0]), y.div_euclid(self.grid.cell[1])),
            Lean::Rows(_) => false,
            Lean::Columns(_) => true,
        };
        let (x, y) = if turned { (y, x) } else { (x, y) };
        let (w, h, side) = self.grid.across();
        let (cap, step) = ((h - side) / 2, (h + side) / 2);
        let in_row = |r: i32| {
            let x = x - if self.is_pushed(r) { w / 2 } else { 0 };
            (x.div_euclid(w), x.rem_euclid(w))
        };
        let (mut r, down) = (y.div_euclid(step), y.rem_euclid(step));
        let (mut c, along) = in_row(r);
        // Up where the rows reach into each other: beside the point of this
        // one is the row above.
        if down < cap && (2 * along + 1 - w).abs() * 2 * cap > (2 * down + 1) * w {
            r -= 1;
            c = in_row(r).0;
        }
        if turned { (r, c) } else { (c, r) }
    }

    /// The cells that may touch a rectangle of the canvas: where rows reach
    /// into each other, a few that do not.
    pub fn cells_near(&self, rect: IRect) -> IRect {
        if rect.is_empty() {
            return IRect::EMPTY;
        }
        let [sx, sy] = self.grid.step();
        let (x0, y0, x1, y1) =
            (rect.x0 - self.origin[0], rect.y0 - self.origin[1], rect.x1 - 1 - self.origin[0], rect.y1 - 1 - self.origin[1]);
        let more = i32::from(!self.grid.is_square());
        IRect::new(x0.div_euclid(sx) - more, y0.div_euclid(sy) - more, x1.div_euclid(sx) + 1, y1.div_euclid(sy) + 1)
            .intersect(IRect::from_size(self.cols, self.rows))
    }

    /// The cells that share a side with one.
    pub fn beside(&self, c: i32, r: i32) -> Vec<(i32, i32)> {
        let (along, side) = match self.grid.lean {
            Lean::Square => return vec![(c - 1, r), (c + 1, r), (c, r - 1), (c, r + 1)],
            Lean::Rows(side) => ((c, r), side),
            Lean::Columns(side) => ((r, c), side),
        };
        let (c, r) = along;
        let first = if self.is_pushed(r) { c } else { c - 1 };
        let mut out = vec![(first, r - 1), (first + 1, r - 1), (first, r + 1), (first + 1, r + 1)];
        if side > 0 {
            out.extend([(c - 1, r), (c + 1, r)]);
        }
        if matches!(self.grid.lean, Lean::Columns(_)) {
            out.iter_mut().for_each(|p| *p = (p.1, p.0));
        }
        out
    }

    /// The eight cells round one, in the order of the [`around`] of its grid:
    /// on hexagons, two of them do not touch it.
    pub fn around(&self, c: i32, r: i32) -> [(i32, i32); 8] {
        if self.grid.is_square() {
            return around(Lean::Square).map(|(x, y)| (c + x, r + y));
        }
        // One step slantwise: right or left, up or down.
        let step = |(c, r): (i32, i32), right: bool, down: bool| {
            let on = self.pushed_at(c, r);
            let (x, y) = (if right { 1 } else { -1 }, if down { 1 } else { -1 });
            match self.grid.lean {
                Lean::Columns(_) => (c + x, if on == down { r + y } else { r }),
                _ => (if on == right { c + x } else { c }, r + y),
            }
        };
        let [ur, dr, dl, ul] = [(true, false), (true, true), (false, true), (false, false)].map(|(x, y)| step((c, r), x, y));
        [ur, step(dr, true, false), dr, step(dl, true, true), dl, step(ul, false, true), ul, step(ur, false, false)]
    }

    /// Where cells picked up together go when they are put down again: the
    /// one `dc`, `dr` on from the first, when the first goes to `c`, `r` and
    /// was in a row that was pushed along or not.
    pub fn moved(&self, (c, r): (i32, i32), (dc, dr): (i32, i32), was_pushed: bool) -> (i32, i32) {
        let half = |on: bool| i32::from(on);
        let now = self.pushed_at(c, r);
        let odd = match self.grid.lean {
            Lean::Square => false,
            Lean::Rows(_) => dr.rem_euclid(2) == 1,
            Lean::Columns(_) => dc.rem_euclid(2) == 1,
        };
        let slip = if odd && now != was_pushed { half(now) - half(was_pushed) } else { 0 };
        match self.grid.lean {
            Lean::Columns(_) => (c + dc, r + dr + slip),
            _ => (c + dc + slip, r + dr),
        }
    }

    /// The other way: how far on from the first a cell is.
    pub fn counted(&self, first: (i32, i32), (c, r): (i32, i32), was_pushed: bool) -> (i32, i32) {
        let d = (c - first.0, r - first.1);
        let there = self.moved(first, d, was_pushed);
        (d.0 - (there.0 - c), d.1 - (there.1 - r))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grids() -> Vec<Grid> {
        let g = |w, h, lean| Grid { cell: [w, h], lean };
        vec![
            g(16, 16, Lean::Square),
            g(32, 16, Lean::Rows(0)),
            g(16, 32, Lean::Columns(0)),
            g(24, 28, Lean::Rows(14)),
            g(28, 24, Lean::Columns(14)),
            g(10, 7, Lean::Rows(3)),
        ]
    }

    #[test]
    fn every_pixel_is_in_one_cell_and_in_its_outline() {
        for grid in grids() {
            assert!(grid.is_sound());
            for (origin, pushed) in [([0, 0], false), ([5, -37], true), ([-200, 91], false)] {
                let laid = Laid::over(grid, 130, 95, origin, pushed);
                let mut sizes = std::collections::HashMap::new();
                for y in -40..140 {
                    for x in -60..190 {
                        let (c, r) = laid.cell_of(x, y);
                        let b = laid.cell_rect(c, r);
                        assert!(x >= b.x0 && x < b.x1 && y >= b.y0 && y < b.y1, "{grid:?}: {x},{y} in {c},{r} {b:?}");
                        *sizes.entry((c, r)).or_insert(0) += 1;
                        if (0..130).contains(&x) && (0..95).contains(&y) {
                            assert!((0..laid.cols).contains(&c) && (0..laid.rows).contains(&r), "{grid:?}: {x},{y} in {c},{r} of {laid:?}");
                            assert!(laid.cells_near(IRect::new(x, y, x + 1, y + 1)).contains(c, r));
                        }
                    }
                }
                // All have as many pixels, as steps across and down say.
                let [sx, sy] = grid.step();
                assert_eq!(sizes.values().max(), Some(&(sx * sy)));
                // The cell asked for is one of them, and its row as asked.
                let asked = Laid { grid, origin, pushed, cols: 0, rows: 0 }.cell_rect(0, 0);
                let (c, r) = laid.cell_of((asked.x0 + asked.x1) / 2, (asked.y0 + asked.y1) / 2);
                assert_eq!(laid.cell_rect(c, r), asked);
                // Laid again from where it is, it stays.
                assert_eq!(Laid::over(grid, 130, 95, laid.origin, laid.pushed), laid);
            }
        }
    }

    #[test]
    fn neighbours_touch_and_blocks_keep_their_form() {
        for grid in grids() {
            let laid = Laid::over(grid, 400, 400, [0, 0], false);
            let middle = |(c, r): (i32, i32)| {
                let b = laid.cell_rect(c, r);
                [b.x0 + b.x1, b.y0 + b.y1]
            };
            for at in [(4, 4), (4, 5), (5, 4), (5, 5)] {
                let beside = laid.beside(at.0, at.1);
                assert_eq!(beside.len(), if matches!(grid.lean, Lean::Rows(1..) | Lean::Columns(1..)) { 6 } else { 4 });
                for n in &beside {
                    assert!(laid.beside(n.0, n.1).contains(&at), "{grid:?} {at:?} {n:?}");
                }
                // The same cells, picked up in one place and put down in another.
                for to in [(7, 7), (7, 8), (8, 7), (8, 8)] {
                    let pushed = laid.pushed_at(at.0, at.1);
                    for d in [(0, 0), (1, 0), (0, 1), (2, 3), (3, 2), (1, 1)] {
                        let (from, now) = (middle((at.0 + d.0, at.1 + d.1)), laid.moved(to, d, pushed));
                        let (a, b) = (middle(at), middle(to));
                        assert_eq!(
                            [from[0] - a[0], from[1] - a[1]],
                            [middle(now)[0] - b[0], middle(now)[1] - b[1]],
                            "{grid:?} {at:?} {to:?} {d:?}"
                        );
                        assert_eq!(laid.counted(to, now, pushed), d);
                    }
                }
            }
        }
        assert!(!Grid { cell: [15, 16], lean: Lean::Rows(0) }.is_sound());
        assert!(!Grid { cell: [16, 15], lean: Lean::Rows(8) }.is_sound());
        assert_eq!((fair_side(28), fair_side(27), fair_side(32)), (14, 13, 16));
    }
}
