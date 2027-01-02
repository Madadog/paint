//! Lines that keep to the edges in a picture: the cheapest way from one
//! place to another, where going along an edge costs least.

use crate::tiles::{IRect, TileLayer};
use eframe::egui::{Vec2, vec2};

/// What a step costs at the most, for the queue to have room for it.
const MOST: u32 = 400;
/// No way is known to here yet.
const FAR: u32 = u32::MAX;
const WAYS: [[i32; 2]; 8] = [[1, 0], [0, 1], [-1, 0], [0, -1], [1, 1], [-1, 1], [-1, -1], [1, -1]];

/// The ways from one place to all those round it. They run between the
/// pixels, from one corner of them to the next.
pub struct Wire {
    /// The corner that is the first of them, and how many there are across
    /// and down.
    origin: [i32; 2],
    size: [i32; 2],
    /// Where the picture ends.
    end: [i32; 2],
    /// How many pixels there are from one corner to the next that is looked at.
    step: i32,
    /// How plain an edge there is, from 0 to 1.
    edge: Vec<f32>,
    cost: Vec<u16>,
    /// What the cheapest way known to here costs, and which of the `WAYS` it
    /// comes by.
    spent: Vec<u32>,
    by: Vec<u8>,
    settled: Vec<bool>,
    /// What is to be looked at next, by what it costs, round and round.
    queue: Vec<Vec<u32>>,
    now: u32,
    waiting: usize,
}

impl Wire {
    /// The ways from a place to all those no more than `reach` corners away.
    pub fn new(picture: &TileLayer, from: Vec2, step: i32, reach: i32) -> Wire {
        let step = step.max(1);
        let end = [picture.width(), picture.height()];
        let most = end.map(|e| (e + step - 1) / step);
        let at = [from.x, from.y].map(|v| (v / step as f32).round() as i32);
        let at = [at[0].clamp(0, most[0]), at[1].clamp(0, most[1])];
        let origin = at.map(|v| (v - reach).max(0));
        let size = [0, 1].map(|i| (at[i] + reach).min(most[i]) - origin[i] + 1);
        let count = (size[0] * size[1]) as usize;

        // What is in each square of pixels between four corners.
        let cells = [size[0] + 1, size[1] + 1];
        let first = [origin[0] - 1, origin[1] - 1];
        let mut squares = vec![[0.0f32; 4]; (cells[0] * cells[1]) as usize];
        let mut row = Vec::new();
        for (j, line) in squares.chunks_exact_mut(cells[0] as usize).enumerate() {
            // Two rows of pixels say enough of a square of many.
            for k in 0..step.min(2) {
                let y = ((first[1] + j as i32) * step + k * (step / 2).max(1)).clamp(0, end[1] - 1);
                picture.read_rect(IRect::new(0.max(first[0] * step), y, end[0].min((first[0] + cells[0]) * step), y + 1), &mut row);
                let left = 0.max(first[0] * step);
                for (i, square) in line.iter_mut().enumerate() {
                    for l in 0..step.min(2) {
                        let x = ((first[0] + i as i32) * step + l * (step / 2).max(1)).clamp(left, left + row.len() as i32 - 1);
                        let px = row[(x - left) as usize];
                        (0..4).for_each(|c| square[c] += px[c] / (step.min(2) * step.min(2)) as f32);
                    }
                }
            }
        }
        let mut edge = Vec::with_capacity(count);
        for (i, j) in (0..size[1]).flat_map(|j| (0..size[0]).map(move |i| (i, j))) {
            let square = |i: i32, j: i32| squares[(j * cells[0] + i) as usize];
            let (a, b, c, d) = (square(i, j), square(i + 1, j), square(i, j + 1), square(i + 1, j + 1));
            let most = (0..4).map(|k| (b[k] + d[k] - a[k] - c[k]).hypot(c[k] + d[k] - a[k] - b[k]) * 0.5).fold(0.0, f32::max);
            // Where the picture ends is something of an edge.
            let [x, y] = [origin[0] + i, origin[1] + j];
            let ends = x == 0 || y == 0 || x == most_of(end[0], step) || y == most_of(end[1], step);
            edge.push(if ends { most.max(0.08) } else { most.min(1.0) });
        }
        let cost = edge.iter().map(|e| (4.0 + 250.0 / (1.0 + 30.0 * e)) as u16).collect();
        let mut wire = Wire {
            origin,
            size,
            end,
            step,
            edge,
            cost,
            spent: vec![FAR; count],
            by: vec![0; count],
            settled: vec![false; count],
            queue: vec![Vec::new(); MOST as usize],
            now: 0,
            waiting: 1,
        };
        let start = wire.index(at);
        wire.spent[start] = 0;
        wire.queue[0].push(start as u32);
        wire
    }

    /// Make it dear to go back along a line that ends where the ways begin.
    pub fn avoid(&mut self, line: &[Vec2]) {
        let Some(start) = line.last().map(|p| self.corner(*p)) else { return };
        for p in line {
            let [x, y] = [p.x, p.y].map(|v| (v / self.step as f32).round() as i32);
            for p in (-1..=1).flat_map(|j| (-1..=1).map(move |i| [x + i, y + j])) {
                let inside = (0..2).all(|i| (self.origin[i]..self.origin[i] + self.size[i]).contains(&p[i]));
                if inside && (p[0] - start[0]).abs().max((p[1] - start[1]).abs()) > 2 {
                    let i = self.index(p);
                    self.cost[i] = 254;
                }
            }
        }
    }

    fn index(&self, at: [i32; 2]) -> usize {
        ((at[1] - self.origin[1]) * self.size[0] + at[0] - self.origin[0]) as usize
    }

    fn corner(&self, at: Vec2) -> [i32; 2] {
        let at = [at.x, at.y].map(|v| (v / self.step as f32).round() as i32);
        [0, 1].map(|i| at[i].clamp(self.origin[i], self.origin[i] + self.size[i] - 1))
    }

    fn place(&self, at: [i32; 2]) -> Vec2 {
        vec2((at[0] * self.step).min(self.end[0]) as f32, (at[1] * self.step).min(self.end[1]) as f32)
    }

    /// Whether a place is no further than the ways go.
    pub fn reaches(&self, at: Vec2) -> bool {
        (self.place(self.corner(at)) - at.clamp(Vec2::ZERO, vec2(self.end[0] as f32, self.end[1] as f32))).abs().max_elem()
            <= self.step as f32
    }

    /// The plainest edge no further than `near` pixels from a place, or else
    /// the corner nearest to it.
    pub fn snap(&self, at: Vec2, near: f32) -> Vec2 {
        let middle = self.corner(at);
        let reach = (near / self.step as f32).round() as i32;
        let places = (-reach..=reach).flat_map(|y| (-reach..=reach).map(move |x| [x, y]));
        let worth = places.filter_map(|[x, y]| {
            let (p, away) = ([middle[0] + x, middle[1] + y], ((x * x + y * y) as f32).sqrt());
            let inside = (0..2).all(|i| (self.origin[i]..self.origin[i] + self.size[i]).contains(&p[i]));
            (inside && away <= reach as f32).then(|| (self.edge[self.index(p)] * (1.0 - 0.5 * away / (reach + 1) as f32), p))
        });
        let best = worth.fold((0.02, middle), |a, b| if b.0 > a.0 { b } else { a });
        self.place(best.1)
    }

    /// The way to a place, or to the nearest that is within reach.
    pub fn to(&mut self, at: Vec2) -> Vec<Vec2> {
        let corner = self.corner(at);
        let goal = self.index(corner);
        while !self.settled[goal] && self.waiting > 0 {
            let slot = (self.now % MOST) as usize;
            let Some(i) = self.queue[slot].pop() else {
                self.now += 1;
                continue;
            };
            self.waiting -= 1;
            let i = i as usize;
            if std::mem::replace(&mut self.settled[i], true) {
                continue;
            }
            let [x, y] = [i as i32 % self.size[0], i as i32 / self.size[0]];
            for (way, [dx, dy]) in WAYS.iter().enumerate() {
                let (nx, ny) = (x + dx, y + dy);
                if nx < 0 || ny < 0 || nx >= self.size[0] || ny >= self.size[1] {
                    continue;
                }
                let n = (ny * self.size[0] + nx) as usize;
                let both = u32::from(self.cost[i]) + u32::from(self.cost[n]);
                let spent = self.now + if way < 4 { both / 2 } else { both * 181 / 256 };
                if spent < self.spent[n] {
                    self.spent[n] = spent;
                    self.by[n] = way as u8;
                    self.queue[(spent % MOST) as usize].push(n as u32);
                    self.waiting += 1;
                }
            }
        }
        let mut line = vec![self.place(corner)];
        let mut at = corner;
        while self.spent[self.index(at)] > 0 && self.spent[self.index(at)] != FAR {
            let [dx, dy] = WAYS[self.by[self.index(at)] as usize];
            at = [at[0] - dx, at[1] - dy];
            line.push(self.place(at));
        }
        line.reverse();
        line
    }
}

fn most_of(end: i32, step: i32) -> i32 {
    (end + step - 1) / step
}

/// The same line with the steps of its pixels smoothed away. Its ends stay.
pub fn eased(line: &[Vec2]) -> Vec<Vec2> {
    let mut line = line.to_vec();
    for _ in 0..3 {
        let was = line.clone();
        for i in 1..line.len().saturating_sub(1) {
            line[i] = was[i] * 0.5 + (was[i - 1] + was[i + 1]) * 0.25;
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;

    /// A dark disc on a light ground, which has specks in it.
    fn disc(soft: bool) -> TileLayer {
        let mut layer = TileLayer::new(200, 160);
        for (x, y) in (0..200).flat_map(|x| (0..160).map(move |y| (x, y))) {
            let away = (vec2(x as f32 + 0.5, y as f32 + 0.5) - vec2(100.0, 80.0)).length();
            let inside = if soft { (50.5 - away).clamp(0.0, 1.0) } else { f32::from(u8::from(away < 50.0)) };
            let grain = ((x * 7 + y * 13) % 5) as f32 * 0.01;
            let v = 0.8 - 0.5 * inside + grain;
            layer.put(x, y, Rgba::rgb(v, v, v).to_px());
        }
        layer
    }

    #[test]
    fn a_line_goes_round_by_the_edge_rather_than_straight_across() {
        for (soft, step) in [(false, 1), (true, 1), (true, 2)] {
            let layer = disc(soft);
            let mut wire = Wire::new(&layer, vec2(50.0, 80.0), step, 150);
            let line = wire.to(vec2(103.0, 29.0));
            assert!(line.len() > 30 / step as usize && line[0] == vec2(50.0, 80.0));
            for p in &line[1..line.len() - 1] {
                let off = (*p - vec2(100.0, 80.0)).length() - 50.0;
                assert!(off.abs() < 1.5 * step as f32, "{off} at {p:?}, by {step}");
            }
            // Back to where it came from another way round.
            let mut back = Wire::new(&layer, line[line.len() - 1], step, 150);
            back.avoid(&line);
            assert!(back.to(vec2(50.0, 80.0)).iter().any(|p| p.y > 125.0));
            // And on to elsewhere from the same place.
            let other = wire.to(vec2(100.0, 130.0));
            assert!(other.iter().all(|p| p.y >= 79.0) && other[other.len() - 1] == vec2(100.0, 130.0));
        }
    }

    #[test]
    fn places_snap_to_an_edge_near_by_and_no_way_leaves_the_picture() {
        let layer = disc(false);
        let wire = Wire::new(&layer, vec2(40.0, 80.0), 1, 30);
        let at = wire.snap(vec2(47.0, 81.0), 6.0);
        assert!(((at - vec2(100.0, 80.0)).length() - 50.0).abs() < 1.0, "{at:?}");
        assert_eq!(wire.snap(vec2(20.3, 80.2), 0.0), vec2(20.0, 80.0));
        assert!(wire.reaches(vec2(65.0, 100.0)) && !wire.reaches(vec2(90.0, 80.0)));
        let mut wire = Wire::new(&layer, vec2(-5.0, 170.0), 3, 400);
        let line = wire.to(vec2(300.0, -20.0));
        assert!(line[0] == vec2(0.0, 160.0) && line[line.len() - 1] == vec2(200.0, 0.0));
        assert!(wire.reaches(vec2(300.0, -20.0)));
        let steep = [vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(1.0, 1.0), vec2(2.0, 1.0)];
        let eased = eased(&steep);
        assert!(eased[0] == steep[0] && eased[3] == steep[3] && eased[1].y > 0.1);
    }
}
