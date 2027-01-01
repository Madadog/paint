//! Pixel art made larger by its shapes: where pixels of one colour go down
//! in steps, the new ones in between go on with the slope. No colour comes
//! out that was not there. These are the rules known as Scale2x and Scale3x.

use crate::color::Px;

/// The pixel at a place of the picture made `k` times as large, 2 or 3.
#[inline]
pub fn enlarged(k: i32, x: i32, y: i32, at: impl Fn(i32, i32) -> Px) -> Px {
    let (cx, cy) = (x.div_euclid(k), y.div_euclid(k));
    let (px, py) = (x.rem_euclid(k), y.rem_euclid(k));
    let own = at(cx, cy);
    if k == 3 && (px, py) == (1, 1) {
        return own;
    }
    let [up, left, right, down] = [at(cx, cy - 1), at(cx - 1, cy), at(cx + 1, cy), at(cx, cy + 1)];
    if up == down || left == right {
        return own;
    }
    // The corner this part is in, or those at both ends of its side.
    let corner = |right_side: bool, lower: bool| {
        let side = if right_side { right } else { left };
        (side == if lower { down } else { up }).then_some(side)
    };
    if k == 2 {
        return corner(px == 1, py == 1).unwrap_or(own);
    }
    match (px, py) {
        (1, _) => {
            let lower = py == 2;
            let far = |x: i32| at(cx + x, cy + if lower { 1 } else { -1 });
            let goes_on = corner(false, lower).is_some() && own != far(1) || corner(true, lower).is_some() && own != far(-1);
            if goes_on { if lower { down } else { up } } else { own }
        }
        (_, 1) => {
            let right_side = px == 2;
            let far = |y: i32| at(cx + if right_side { 1 } else { -1 }, cy + y);
            let goes_on = corner(right_side, false).is_some() && own != far(1) || corner(right_side, true).is_some() && own != far(-1);
            if goes_on { if right_side { right } else { left } } else { own }
        }
        _ => corner(px == 2, py == 2).unwrap_or(own),
    }
}

/// By what to enlarge, one after another, to get to `times` the size or just
/// beyond it.
pub fn steps(times: f64) -> Vec<i32> {
    // No further than so, past which there is little left to smooth.
    let all = [(1, 0), (0, 1), (2, 0), (1, 1), (3, 0), (0, 2), (2, 1), (4, 0), (1, 2)];
    let size = |(twos, threes): (u32, u32)| 2f64.powi(twos as i32) * 3f64.powi(threes as i32);
    if times <= 1.0 {
        return Vec::new();
    }
    let (twos, threes) = all.into_iter().find(|s| size(*s) >= times - 1e-6).unwrap_or((1, 2));
    [vec![3; threes as usize], vec![2; twos as usize]].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    const INK: Px = [0, 0, 0, 65535];
    const PAPER: Px = [65535; 4];

    /// A slope of single pixels going down to the right.
    fn slope(x: i32, y: i32) -> Px {
        if x == y { INK } else { PAPER }
    }

    #[test]
    fn slopes_go_on_between_the_pixels() {
        for k in [2, 3] {
            // Along the slope there is ink all the way, touching by sides.
            for i in 3..30 {
                assert_eq!(enlarged(k, i, i, slope), INK, "{k} {i}");
            }
            // And none of it has got wider than it was.
            let row = |y: i32| (0..30).filter(|x| enlarged(k, *x, y, slope) == INK).count() as i32;
            assert!((6..24).all(|y| (1..=k + 1).contains(&row(y))), "{k}");
        }
        // The middle of each pixel stays, and a lone dot and a straight edge do.
        let dot = |x: i32, y: i32| if (x, y) == (2, 2) { INK } else { PAPER };
        let edge = |x: i32, _| if x < 2 { INK } else { PAPER };
        for (x, y) in (0..15).flat_map(|y| (0..15).map(move |x| (x, y))) {
            assert_eq!(enlarged(3, x, y, dot), dot(x / 3, y / 3));
            assert_eq!(enlarged(2, x, y, edge), edge(x / 2, y / 2));
        }
        assert_eq!(steps(4.0), [2, 2]);
        assert_eq!(steps(5.0), [3, 2]);
        assert!(steps(0.5).is_empty());
        assert_eq!(steps(40.0), [3, 3, 2]);
    }
}
