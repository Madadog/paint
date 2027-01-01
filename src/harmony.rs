//! Colours that go with a colour: those at set places round the wheel from
//! it, the same one darker and lighter, greyer and more vivid, and what lies
//! between it and another.

use crate::color::{Rgba, oklab_to_rgb, oklch_max_chroma, oklch_to_rgb, rgb_to_oklab, rgb_to_oklch};

/// Where round the wheel from a colour the others are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rule {
    #[default]
    Opposite,
    Beside,
    Split,
    Three,
    Four,
}

impl Rule {
    pub const ALL: [Rule; 5] = [Rule::Opposite, Rule::Beside, Rule::Split, Rule::Three, Rule::Four];

    pub fn name(self) -> &'static str {
        match self {
            Rule::Opposite => "Opposite",
            Rule::Beside => "Beside",
            Rule::Split => "Split",
            Rule::Three => "Three",
            Rule::Four => "Four",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Rule::Opposite => "The one across the wheel, which sets it off most",
            Rule::Beside => "Its neighbours, which keep the peace",
            Rule::Split => "The two on either side of the opposite one",
            Rule::Three => "Three, as far from each other as can be",
            Rule::Four => "Four, a quarter of the wheel apart",
        }
    }

    /// Parts of a turn from the colour itself, which comes first.
    fn places(self) -> &'static [f32] {
        match self {
            Rule::Opposite => &[0.0, 0.5],
            Rule::Beside => &[0.0, -1.0 / 12.0, 1.0 / 12.0],
            Rule::Split => &[0.0, 5.0 / 12.0, 7.0 / 12.0],
            Rule::Three => &[0.0, 1.0 / 3.0, 2.0 / 3.0],
            Rule::Four => &[0.0, 0.25, 0.5, 0.75],
        }
    }
}

/// Hues, in turns, of red, orange, yellow, green, blue and violet, which are
/// evenly spaced on the wheel that painters use: red is across from green
/// there, yellow from violet and blue from orange.
const PAINTS: [f32; 7] = [29.0 / 360.0, 60.0 / 360.0, 105.0 / 360.0, 142.0 / 360.0, 260.0 / 360.0, 310.0 / 360.0, 389.0 / 360.0];

fn to_paints(hue: f32) -> f32 {
    let hue = PAINTS[0] + (hue - PAINTS[0]).rem_euclid(1.0);
    let i = (0..5).rfind(|i| PAINTS[*i] <= hue).unwrap_or(0).max((hue >= PAINTS[5]) as usize * 5);
    (i as f32 + (hue - PAINTS[i]) / (PAINTS[i + 1] - PAINTS[i])) / 6.0
}

fn from_paints(place: f32) -> f32 {
    let at = place.rem_euclid(1.0) * 6.0;
    let i = (at as usize).min(5);
    (PAINTS[i] + (PAINTS[i + 1] - PAINTS[i]) * (at - i as f32)).rem_euclid(1.0)
}

/// Lightness, chroma and hue.
pub fn lch(c: Rgba) -> [f32; 3] {
    rgb_to_oklch([c.r, c.g, c.b].map(|v| v.clamp(0.0, 1.0)))
}

pub fn from_lch(lch: [f32; 3]) -> Rgba {
    let [r, g, b] = oklch_to_rgb(lch);
    Rgba::rgb(r, g, b)
}

/// The hues that go with one by a rule, itself first: on a wheel where equal
/// steps look equal, or on that of `paints`.
pub fn hues(hue: f32, rule: Rule, paints: bool) -> Vec<f32> {
    let turned = |by: f32| if paints { from_paints(to_paints(hue) + by) } else { (hue + by).rem_euclid(1.0) };
    rule.places().iter().map(|by| if *by == 0.0 { hue } else { turned(*by) }).collect()
}

/// A row of numbers from `from` to `to` in even steps on either side of
/// `own`, which is one of them; and which.
fn row(own: f32, from: f32, to: f32, count: usize) -> (Vec<f32>, usize) {
    let own = own.clamp(from, to);
    let last = count - 1;
    let at = ((own - from) / (to - from).max(1e-6) * last as f32).round() as usize;
    let value = |i: usize| {
        if i == at {
            own
        } else if i < at {
            from + (own - from) * i as f32 / at as f32
        } else {
            own + (to - own) * (i - at) as f32 / (last - at) as f32
        }
    };
    ((0..count).map(value).collect(), at)
}

/// A colour from dark to light. It is in there itself.
pub fn tones(c: Rgba, count: usize) -> Vec<Rgba> {
    let [l, chroma, hue] = lch(c);
    let (row, at) = row(l, 0.15, 0.97, count);
    let exact = (row[at] - l).abs() < 1e-4;
    row.into_iter().enumerate().map(|(i, l)| if i == at && exact { c } else { from_lch([l, chroma, hue]) }).collect()
}

/// And from grey to as vivid as it can be.
pub fn strengths(c: Rgba, count: usize) -> Vec<Rgba> {
    let [l, chroma, hue] = lch(c);
    let most = oklch_max_chroma(l, hue).max(chroma);
    let (row, at) = row(chroma, 0.0, most, count);
    row.into_iter().enumerate().map(|(i, chroma)| if i == at { c } else { from_lch([l, chroma, hue]) }).collect()
}

/// From one colour to another, both included.
pub fn between(a: Rgba, b: Rgba, count: usize) -> Vec<Rgba> {
    let [from, to] = [a, b].map(|c| rgb_to_oklab([c.r, c.g, c.b].map(|v| v.clamp(0.0, 1.0))));
    let at = |i: usize| {
        let t = i as f32 / (count - 1) as f32;
        let [r, g, b] = oklab_to_rgb(std::array::from_fn(|k| from[k] + (to[k] - from[k]) * t));
        Rgba::rgb(r, g, b)
    };
    (0..count)
        .map(|i| {
            if i == 0 {
                a
            } else if i == count - 1 {
                b
            } else {
                at(i)
            }
        })
        .collect()
}

/// The colours that say most of what a picture looks like, from dark to
/// light: not only those there is most of, but also small ones that stand
/// out. `counts` has each colour with how often it is there.
pub fn telling(counts: &[([u8; 3], usize)], most: usize) -> Vec<Rgba> {
    // Much alike is counted together.
    let mut cells: std::collections::BTreeMap<[i32; 3], ([f64; 3], f64)> = Default::default();
    for (rgb, count) in counts {
        let lab = rgb_to_oklab(rgb.map(|v| f32::from(v) / 255.0));
        let (sum, all) = cells.entry(lab.map(|v| (v / 0.04).round() as i32)).or_default();
        (0..3).for_each(|k| sum[k] += f64::from(lab[k]) * *count as f64);
        *all += *count as f64;
    }
    let all: f64 = cells.values().map(|(_, n)| n).sum();
    // A few pixels are no more than specks; past that, the root of how many
    // there are is what counts.
    let cells: Vec<([f32; 3], f32)> = cells
        .values()
        .filter(|(_, n)| *n >= all * 0.0003)
        .map(|(sum, n)| (sum.map(|v| (v / n) as f32), ((n / all).sqrt()) as f32))
        .collect();
    let apart = |a: &[f32; 3], b: &[f32; 3]| (a[0] - b[0]).powi(2) + 3.0 * ((a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2));
    let Some(first) = cells.iter().max_by(|a, b| a.1.total_cmp(&b.1)) else { return Vec::new() };
    let mut picks = vec![first.0];
    let nearest = |picks: &[[f32; 3]], c: &[f32; 3]| {
        picks.iter().enumerate().map(|(i, p)| (i, apart(p, c))).min_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or((0, 0.0))
    };
    while picks.len() < most {
        let worth = |c: &([f32; 3], f32)| nearest(&picks, &c.0).1 * c.1;
        match cells.iter().max_by(|a, b| worth(a).total_cmp(&worth(b))).filter(|c| worth(c) > 0.0) {
            Some(next) => picks.push(next.0),
            None => break,
        }
    }
    // Each goes to the middle of what is nearest to it.
    for _ in 0..6 {
        let mut sums = vec![([0.0f32; 3], 0.0f32); picks.len()];
        for (c, weight) in &cells {
            let (sum, all) = &mut sums[nearest(&picks, c).0];
            (0..3).for_each(|k| sum[k] += c[k] * weight);
            *all += weight;
        }
        for (pick, (sum, all)) in picks.iter_mut().zip(sums) {
            if all > 0.0 {
                *pick = sum.map(|v| v / all);
            }
        }
    }
    picks.sort_by(|a, b| a[0].total_cmp(&b[0]));
    picks.into_iter().map(oklab_to_rgb).map(|[r, g, b]| Rgba::rgb(r, g, b)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_painters_wheel_has_its_own_opposites() {
        let hue = |r: f32, g: f32, b: f32| lch(Rgba::rgb(r, g, b))[2];
        for i in 0..36 {
            let h = i as f32 / 36.0;
            let off = (from_paints(to_paints(h)) - h + 0.5).rem_euclid(1.0) - 0.5;
            assert!(off.abs() < 1e-4, "{h} {off}");
        }
        let (red, green, blue, orange) = (hue(1.0, 0.0, 0.0), hue(0.0, 1.0, 0.0), hue(0.0, 0.0, 1.0), hue(1.0, 0.55, 0.0));
        let near = |a: f32, b: f32| ((a - b + 0.5).rem_euclid(1.0) - 0.5).abs() < 0.04;
        assert!(near(hues(red, Rule::Opposite, true)[1], green));
        assert!(near(hues(green, Rule::Opposite, true)[1], red));
        assert!(near(hues(blue, Rule::Opposite, true)[1], orange));
        assert!(!near(hues(red, Rule::Opposite, false)[1], green));
        for rule in Rule::ALL {
            assert_eq!(hues(0.3, rule, true)[0], 0.3);
            assert_eq!(hues(0.3, rule, false).len(), hues(0.3, rule, true).len());
        }
    }

    #[test]
    fn rows_hold_the_colour_they_are_of() {
        for c in [
            Rgba::rgb(0.8, 0.3, 0.2),
            Rgba::rgb(0.1, 0.1, 0.3),
            Rgba::BLACK,
            Rgba::WHITE,
            Rgba::rgb(0.5, 0.5, 0.5),
            Rgba::rgb(0.0, 1.0, 1.0),
        ] {
            let (tones, strengths) = (tones(c, 9), strengths(c, 9));
            assert!(tones.len() == 9 && strengths.len() == 9);
            assert!(strengths.contains(&c), "{c:?}");
            // Black is darker than the darkest there.
            assert!(tones.contains(&c) || c == Rgba::BLACK || c == Rgba::WHITE, "{c:?}");
            assert!(tones.windows(2).all(|w| lch(w[0])[0] < lch(w[1])[0] + 0.005), "{tones:?}");
            assert!(strengths.windows(2).all(|w| lch(w[0])[1] < lch(w[1])[1] + 0.005), "{strengths:?}");
        }
        let mix = between(Rgba::BLACK, Rgba::WHITE, 5);
        assert!(mix[0] == Rgba::BLACK && mix[4] == Rgba::WHITE && (lch(mix[2])[0] - 0.5).abs() < 0.01);
    }

    #[test]
    fn small_colours_that_stand_out_are_told() {
        // Mostly greys and greens, and a little red.
        let mut counts: Vec<([u8; 3], usize)> = (0..200u8).map(|i| ([i, i + 10, i], 1000)).collect();
        counts.extend((0..20u8).map(|i| ([200 + i, 20, 30], 100)));
        counts.push(([0, 0, 255], 5));
        let got = telling(&counts, 5);
        assert_eq!(got.len(), 5);
        assert!(got.iter().any(|c| c.r > 0.7 && c.g < 0.2), "{got:?}");
        // Five pixels are specks.
        assert!(got.iter().all(|c| c.b < 0.95 || c.r > 0.5), "{got:?}");
        assert!(got.windows(2).all(|w| lch(w[0])[0] <= lch(w[1])[0] + 1e-3));
        // No more than there are.
        assert_eq!(telling(&[([255, 0, 0], 3), ([0, 0, 0], 3)], 9).len(), 2);
        assert!(telling(&[], 9).is_empty());
    }
}
