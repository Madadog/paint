//! Evening out faint steps in tone where pieces of a picture were put side
//! by side: a smooth change is found that takes the steps away and is
//! nothing where the picture is fixed.
//!
//! That is a large but simple set of equations. They are solved by conjugate
//! gradients, helped along by solving them roughly on coarser and coarser
//! grids first.

use rayon::prelude::*;

type V = [f32; 3];

/// What is asked of the change at each place of a grid: that it differs by
/// so much from that to the right and that below.
pub struct Steps {
    pub w: usize,
    pub h: usize,
    /// The places that may change.
    pub free: Vec<bool>,
    /// By how much more the one to the right, and the one below, is to
    /// change than this one, or nothing where the two have no part in it.
    pub right: Vec<Option<V>>,
    pub down: Vec<Option<V>>,
}

/// How strongly places hang together.
struct Grid {
    w: usize,
    right: Vec<f32>,
    down: Vec<f32>,
    /// All of a place's links, those to what is fixed too.
    all: Vec<f32>,
}

impl Grid {
    /// The grid's equations put to `v`.
    fn of(&self, v: &[V]) -> Vec<V> {
        let w = self.w;
        (0..v.len())
            .into_par_iter()
            .with_min_len(4096)
            .map(|i| {
                let mut out = v[i].map(|v| v * self.all[i]);
                let mut take = |by: f32, n: usize| {
                    if by > 0.0 {
                        (0..3).for_each(|c| out[c] -= by * v[n][c]);
                    }
                };
                take(self.right[i], i + 1);
                take(self.down[i], i + w);
                if i >= 1 {
                    take(self.right[i - 1], i - 1);
                }
                if i >= w {
                    take(self.down[i - w], i - w);
                }
                out
            })
            .collect()
    }

    fn coarser(&self) -> Grid {
        let h = self.all.len() / self.w;
        let (w, ch) = (self.w.div_ceil(2), h.div_ceil(2));
        let mut out = Grid { w, right: vec![0.0; w * ch], down: vec![0.0; w * ch], all: vec![0.0; w * ch] };
        for (i, all) in self.all.iter().enumerate() {
            let (x, y) = (i % self.w, i / self.w);
            let to = y / 2 * w + x / 2;
            out.all[to] += all;
            // A link inside a cell is no link any more.
            if x % 2 == 1 {
                out.right[to] += self.right[i]
            } else {
                out.all[to] -= 2.0 * self.right[i]
            }
            if y % 2 == 1 { out.down[to] += self.down[i] } else { out.all[to] -= 2.0 * self.down[i] }
        }
        out
    }

    /// A little nearer to `want`, from `v`.
    fn relax(&self, v: &mut [V], want: &[V]) {
        let now = self.of(v);
        v.par_iter_mut().enumerate().with_min_len(4096).for_each(|(i, v)| {
            if self.all[i] > 1e-6 {
                (0..3).for_each(|c| v[c] += 0.8 * (want[i][c] - now[i][c]) / self.all[i]);
            }
        });
    }
}

fn dot(a: &[V], b: &[V]) -> [f64; 3] {
    a.iter().zip(b).fold([0.0; 3], |sum, (a, b)| [0, 1, 2].map(|c| sum[c] + f64::from(a[c]) * f64::from(b[c])))
}

/// A rough solution.
fn rough(grids: &[Grid], want: &[V]) -> Vec<V> {
    let grid = &grids[0];
    let mut v = vec![[0.0; 3]; want.len()];
    let turns = if grids.len() == 1 { 20 } else { 2 };
    (0..turns).for_each(|_| grid.relax(&mut v, want));
    if let Some(next) = grids.get(1) {
        let now = grid.of(&v);
        let to = |i: usize| i / grid.w / 2 * next.w + i % grid.w / 2;
        let mut left = vec![[0.0; 3]; next.all.len()];
        for i in 0..v.len() {
            (0..3).for_each(|c| left[to(i)][c] += want[i][c] - now[i][c]);
        }
        let more = rough(&grids[1..], &left);
        v.iter_mut().enumerate().filter(|(i, _)| grid.all[*i] > 1e-6).for_each(|(i, v)| (0..3).for_each(|c| v[c] += more[to(i)][c]));
        (0..turns).for_each(|_| grid.relax(&mut v, want));
    }
    v
}

/// The change that comes nearest to what is asked.
pub fn solve(steps: &Steps) -> Vec<V> {
    let (w, n) = (steps.w, steps.w * steps.h);
    let mut grid = Grid { w, right: vec![0.0; n], down: vec![0.0; n], all: vec![0.0; n] };
    let mut want = vec![[0.0; 3]; n];
    for i in 0..n {
        for (to, step, link) in [(i + 1, &steps.right, &mut grid.right), (i + w, &steps.down, &mut grid.down)] {
            let Some(by) = step[i] else { continue };
            let (a, b) = (steps.free[i], steps.free[to]);
            if a {
                grid.all[i] += 1.0;
                (0..3).for_each(|c| want[i][c] -= by[c]);
            }
            if b {
                grid.all[to] += 1.0;
                (0..3).for_each(|c| want[to][c] += by[c]);
            }
            if a && b {
                link[i] = 1.0;
            }
        }
    }
    let mut grids = vec![grid];
    while let Some(last) = grids.last().filter(|g| g.all.len() > 16 && g.w > 1) {
        let next = last.coarser();
        grids.push(next);
    }
    let mut v = vec![[0.0; 3]; n];
    let mut left = want;
    let mut near = rough(&grids, &left);
    let mut along = near.clone();
    let mut size = dot(&left, &near);
    let first = size;
    for _ in 0..30 {
        let to = grids[0].of(&along);
        let across = dot(&along, &to);
        let by = [0, 1, 2].map(|c| if across[c] > 0.0 { (size[c] / across[c]) as f32 } else { 0.0 });
        for i in 0..n {
            for c in 0..3 {
                v[i][c] += by[c] * along[i][c];
                left[i][c] -= by[c] * to[i][c];
            }
        }
        near = rough(&grids, &left);
        let now = dot(&left, &near);
        if (0..3).all(|c| now[c] <= first[c] * 1e-5) {
            break;
        }
        let turn = [0, 1, 2].map(|c| if size[c] > 0.0 { (now[c] / size[c]) as f32 } else { 0.0 });
        along.par_iter_mut().zip(&near).for_each(|(a, n)| *a = [0, 1, 2].map(|c| n[c] + turn[c] * a[c]));
        size = now;
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_is_spread_out_between_what_is_fixed() {
        // A strip fixed at both ends, with a step of 0.3 in the middle.
        let (w, h) = (130, 9);
        let free: Vec<bool> = (0..w * h).map(|i| (1..w - 1).contains(&(i % w))).collect();
        let right = (0..w * h).map(|i| (i % w + 1 < w).then_some(if i % w == 64 { [-0.3, 0.0, 0.3] } else { [0.0; 3] })).collect();
        let down = (0..w * h).map(|i| (i + w < w * h && free[i]).then_some([0.0; 3])).collect();
        let v = solve(&Steps { w, h, free, right, down });
        for (i, v) in v.iter().enumerate() {
            let x = i % w;
            // Even slopes up to the step and down from it.
            let slope = 0.3 / (w - 1) as f32;
            let should = if x <= 64 { slope * x as f32 } else { slope * x as f32 - 0.3 };
            assert!((v[0] - should).abs() < 2e-3 && v[1].abs() < 1e-6 && (v[2] + should).abs() < 2e-3, "{x}: {v:?} {should}");
        }
    }
}
