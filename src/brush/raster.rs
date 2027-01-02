//! Rasterisation primitives shared by the brush engines: analytic dabs,
//! variable-width capsules, butt-ended fibres and rounded triangles. All of
//! them antialias by estimating pixel coverage from a distance function.

use super::own::Tint;
use super::tips::TipMask;
use crate::color::{Pf, Px, f_to_px, px_to_f};
use crate::tiles::{IRect, TileLayer, tile_index};
use eframe::egui::{Vec2, vec2};

/// Falloff profile of a round dab between its hard core and its edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Profile<'a> {
    /// Smoothstep falloff controlled by hardness.
    Smooth,
    /// Bell curve, ignoring hardness. Used by the airbrush.
    Gaussian,
    /// As it says, evenly from the middle to the edge. Less hardness than 1
    /// draws it in towards the middle.
    Drawn(&'a [f32]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outline {
    Round,
    Square,
}

/// One brush footprint.
#[derive(Clone, Copy)]
pub struct Dab<'a> {
    pub cx: f32,
    pub cy: f32,
    /// Half the dab's size along its major axis, in pixels.
    pub radius: f32,
    /// 1.0 is a hard edge, 0.0 fades from the centre.
    pub hardness: f32,
    /// Minor / major axis ratio, `0 < roundness <= 1`.
    pub roundness: f32,
    /// Rotation of the major axis, radians.
    pub angle: f32,
    pub outline: Outline,
    pub profile: Profile<'a>,
    /// A sampled tip replaces the analytic outline.
    pub tip: Option<&'a TipMask>,
    /// The sampled tip is turned over, left to right and top to bottom.
    pub flip: [bool; 2],
}

impl<'a> Dab<'a> {
    pub fn round(cx: f32, cy: f32, radius: f32, hardness: f32) -> Self {
        Self {
            cx,
            cy,
            radius,
            hardness,
            roundness: 1.0,
            angle: 0.0,
            outline: Outline::Round,
            profile: Profile::Smooth,
            tip: None,
            flip: [false; 2],
        }
    }

    pub fn bounds(&self) -> IRect {
        // Square and sampled tips reach into the corners of their box.
        let reach =
            if self.tip.is_some() || self.outline == Outline::Square { self.radius * std::f32::consts::SQRT_2 } else { self.radius };
        IRect::around(self.cx, self.cy, reach.max(0.5))
    }

    fn prepared(&self) -> PreparedDab<'a> {
        let radius = self.radius.max(0.05);
        // Sub-pixel dabs are drawn as a half-pixel disc scaled down in
        // intensity by the area ratio, so thin strokes fade instead of aliasing.
        let (r_eff, gain) = if radius < 0.5 { (0.5, (radius / 0.5) * (radius / 0.5)) } else { (radius, 1.0) };
        let (sin, cos) = self.angle.sin_cos();
        let roundness = self.roundness.clamp(0.02, 1.0);
        PreparedDab {
            r: r_eff,
            inv_r: 1.0 / r_eff,
            gain,
            hardness: self.hardness.clamp(0.0, 0.999),
            cos,
            sin,
            inv_round: 1.0 / roundness,
            elliptical: roundness < 0.999,
            outline: self.outline,
            profile: self.profile,
            tip: self.tip,
            turn: self.flip.map(|f| if f { -1.0 } else { 1.0 }),
            tip_level: self.tip.map_or(0, |t| t.level_for(r_eff * 2.0)),
        }
    }
}

struct PreparedDab<'a> {
    r: f32,
    inv_r: f32,
    gain: f32,
    hardness: f32,
    cos: f32,
    sin: f32,
    inv_round: f32,
    elliptical: bool,
    outline: Outline,
    profile: Profile<'a>,
    tip: Option<&'a TipMask>,
    turn: [f32; 2],
    tip_level: usize,
}

impl PreparedDab<'_> {
    /// Where on the tip an offset from the dab centre is, −1 to 1 each way.
    #[inline(always)]
    fn place(&self, dx: f32, dy: f32) -> [f32; 2] {
        let u = dx * self.cos + dy * self.sin;
        let v = (dy * self.cos - dx * self.sin) * self.inv_round;
        [u * self.inv_r * self.turn[0], v * self.inv_r * self.turn[1]]
    }

    /// Coverage in `0..=1` at an offset from the dab centre.
    #[inline(always)]
    fn mask(&self, dx: f32, dy: f32) -> f32 {
        if let Some(tip) = self.tip {
            let [u, v] = self.place(dx, dy);
            return tip.sample(u, v, self.tip_level) * self.gain;
        }
        let u = dx * self.cos + dy * self.sin;
        let v = (dy * self.cos - dx * self.sin) * self.inv_round;
        let d = match self.outline {
            Outline::Round => (u * u + v * v).sqrt(),
            Outline::Square => u.abs().max(v.abs()),
        };
        if d >= self.r + 1.0 {
            return 0.0;
        }
        // Distance to the edge in real pixels: the squashed axis compresses
        // the distance field, so divide by its gradient there.
        let mut edge = self.r - d;
        if self.elliptical && d > 1e-3 {
            let grad = match self.outline {
                Outline::Round => {
                    let vg = v * self.inv_round;
                    (u * u + vg * vg).sqrt() / d
                }
                Outline::Square => {
                    if v.abs() > u.abs() {
                        self.inv_round
                    } else {
                        1.0
                    }
                }
            };
            edge /= grad;
        }
        let aa = (edge + 0.5).clamp(0.0, 1.0);
        // The falloff is evaluated half a pixel inward so that it reaches
        // zero where the antialiasing fringe does, instead of cutting the
        // outer half of that fringe off.
        let t = (d - 0.5).max(0.0) * self.inv_r;
        let fall = match self.profile {
            Profile::Smooth => {
                if t <= self.hardness {
                    1.0
                } else {
                    let s = ((t - self.hardness) / (1.0 - self.hardness)).min(1.0);
                    1.0 - s * s * (3.0 - 2.0 * s)
                }
            }
            Profile::Drawn(table) => {
                let far = if self.hardness < 1.0 { t.powf(self.hardness.max(0.05)) } else { t };
                let at = far.min(1.0) * (table.len() - 1) as f32;
                let i = (at as usize).min(table.len() - 2);
                table[i] + (table[i + 1] - table[i]) * (at - i as f32)
            }
            Profile::Gaussian => {
                const K: f32 = 4.5;
                const FLOOR: f32 = 0.011_108_997; // exp(-K)
                (((-K * t * t).exp() - FLOOR) / (1.0 - FLOOR)).max(0.0)
            }
        };
        aa.min(fall) * self.gain
    }
}

/// How long a way is. `Vec2::length` minds lengths whose squares are beyond
/// all numbers, and takes its time for it.
#[inline(always)]
pub(super) fn length(v: Vec2) -> f32 {
    v.length_sq().sqrt()
}

/// Visit every pixel a dab covers. The callback gets the stored pixel, the
/// coverage and the pixel coordinates. Returns the touched rectangle.
pub fn for_each_dab_px(target: &mut TileLayer, clip: IRect, dab: &Dab<'_>, f: impl Fn(&mut Px, f32, i32, i32) + Sync) -> IRect {
    let (centre, p) = (vec2(dab.cx, dab.cy), dab.prepared());
    visit(target, dab.bounds().intersect(clip), |px, x, y| {
        let m = p.mask(x as f32 + 0.5 - centre.x, y as f32 + 0.5 - centre.y);
        if m > 0.0 {
            f(px, m, x, y);
        }
    })
}

/// The same for a tip with colours, which are given too, premultiplied.
pub fn for_each_tint_px(
    target: &mut TileLayer,
    clip: IRect,
    dab: &Dab<'_>,
    tint: &Tint,
    f: impl Fn(&mut Px, Pf, i32, i32) + Sync,
) -> IRect {
    let (centre, p) = (vec2(dab.cx, dab.cy), dab.prepared());
    visit(target, dab.bounds().intersect(clip), |px, x, y| {
        let [u, v] = p.place(x as f32 + 0.5 - centre.x, y as f32 + 0.5 - centre.y);
        let c = tint.sample(u, v, p.tip_level);
        if c[3] > 0.0 {
            f(px, c, x, y);
        }
    })
}

fn visit(target: &mut TileLayer, b: IRect, f: impl Fn(&mut Px, i32, i32) + Sync) -> IRect {
    if !b.is_empty() {
        target.each_tile_mut(b, |tile, r| {
            for y in r.y0..r.y1 {
                for x in r.x0..r.x1 {
                    f(&mut tile[tile_index(x, y)], x, y);
                }
            }
        });
    }
    b
}

/// The colours a dab's tip has over a rectangle, row by row.
pub fn dab_tints(dab: &Dab<'_>, tint: &Tint, rect: IRect) -> Vec<Pf> {
    let p = dab.prepared();
    let places = (rect.y0..rect.y1).flat_map(|y| (rect.x0..rect.x1).map(move |x| (x, y)));
    let at = places.map(|(x, y)| p.place(x as f32 + 0.5 - dab.cx, y as f32 + 0.5 - dab.cy));
    at.map(|[u, v]| tint.sample(u, v, p.tip_level)).collect()
}

/// Evaluate a dab's coverage without touching any pixels (for engines that
/// work on their own float buffers).
pub fn dab_mask(dab: &Dab<'_>, rect: IRect, out: &mut Vec<f32>) {
    out.clear();
    out.reserve(rect.area().max(0) as usize);
    let p = dab.prepared();
    for y in rect.y0..rect.y1 {
        let dy = y as f32 + 0.5 - dab.cy;
        for x in rect.x0..rect.x1 {
            out.push(p.mask(x as f32 + 0.5 - dab.cx, dy));
        }
    }
}

/// Deposit `src · a` over a stored pixel.
#[inline(always)]
pub fn deposit(px: &mut Px, src: Pf, a: f32) {
    let d = px_to_f(*px);
    let k = 1.0 - src[3] * a;
    *px = f_to_px([src[0] * a + d[0] * k, src[1] * a + d[1] * k, src[2] * a + d[2] * k, src[3] * a + d[3] * k]);
}

/// Deposit `src · a`, but never come to cover more than `most`: dabs of a
/// faint touch do not add up to a firm one.
#[inline(always)]
pub fn deposit_up_to(px: &mut Px, src: Pf, a: f32, most: f32) {
    let d = px_to_f(*px);
    let whole = d[3] + (most * src[3] - d[3]).max(0.0) * a;
    if whole <= 0.0 || src[3] <= 0.0 {
        return;
    }
    let share = if d[3] <= 0.0 { 1.0 } else { a };
    let mix = |c: usize| (d[c] / d[3].max(1e-6) * (1.0 - share) + src[c] / src[3] * share) * whole;
    *px = f_to_px([mix(0), mix(1), mix(2), whole]);
}

/// Raise a stored pixel to coverage `a` of a uniform colour, never lowering
/// it. Overlapping pieces of one stroke therefore do not darken each other.
#[inline(always)]
pub fn raise(px: &mut Px, color: Pf, a: f32) {
    let want = (a * color[3] * 65535.0 + 0.5) as u16;
    if want > px[3] {
        *px = f_to_px([color[0] * a, color[1] * a, color[2] * a, color[3] * a]);
    }
}

/// Coverage of a one-pixel box filter by a band of half-width `r` at distance `d >= 0`.
#[inline(always)]
pub(super) fn band_coverage(d: f32, r: f32) -> f32 {
    ((d + 0.5).min(r) - (d - 0.5).max(-r)).clamp(0.0, 1.0)
}

/// How to combine a primitive with what is already in the stroke buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combine {
    Over,
    Max,
}

#[inline(always)]
fn apply(px: &mut Px, color: Pf, a: f32, combine: Combine) {
    match combine {
        Combine::Over => deposit(px, color, a),
        Combine::Max => raise(px, color, a),
    }
}

/// A round-capped line whose radius varies linearly from `ra` to `rb`.
#[allow(clippy::too_many_arguments)]
pub fn draw_capsule(
    target: &mut TileLayer,
    clip: IRect,
    a: Vec2,
    ra: f32,
    b: Vec2,
    rb: f32,
    color: Pf,
    alpha: f32,
    combine: Combine,
) -> IRect {
    let rmax = ra.max(rb).max(0.5);
    let bounds =
        IRect::covering(a.x.min(b.x) - rmax - 1.0, a.y.min(b.y) - rmax - 1.0, a.x.max(b.x) + rmax + 1.0, a.y.max(b.y) + rmax + 1.0)
            .intersect(clip);
    if bounds.is_empty() || alpha <= 0.0 {
        return IRect::EMPTY;
    }
    let ab = b - a;
    let inv_len2 = 1.0 / ab.length_sq().max(1e-12);
    target.for_each_tile_mut(bounds, |tile, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let p = vec2(x as f32 + 0.5, y as f32 + 0.5) - a;
                let t = (p.dot(ab) * inv_len2).clamp(0.0, 1.0);
                let d = length(p - ab * t);
                let cov = band_coverage(d, ra + (rb - ra) * t);
                if cov > 0.0 {
                    apply(&mut tile[tile_index(x, y)], color, cov * alpha, combine);
                }
            }
        }
    });
    bounds
}

/// A flat-ended line of constant half-width. Consecutive pieces that share an
/// endpoint tile the stroke without overlapping, so translucent fibres stay
/// even along their length.
#[allow(clippy::too_many_arguments)]
pub fn draw_fibre(
    target: &mut TileLayer,
    clip: IRect,
    a: Vec2,
    b: Vec2,
    half_width: f32,
    color: Pf,
    alpha: f32,
    combine: Combine,
) -> IRect {
    let ab = b - a;
    let len = ab.length();
    if len < 1e-4 || alpha <= 0.0 {
        return IRect::EMPTY;
    }
    let dir = ab / len;
    let pad = half_width.max(0.5) + 1.0;
    let bounds = IRect::covering(a.x.min(b.x) - pad, a.y.min(b.y) - pad, a.x.max(b.x) + pad, a.y.max(b.y) + pad).intersect(clip);
    if bounds.is_empty() {
        return IRect::EMPTY;
    }
    target.for_each_tile_mut(bounds, |tile, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let p = vec2(x as f32 + 0.5, y as f32 + 0.5) - a;
                let s = p.dot(dir);
                let d = (p.x * dir.y - p.y * dir.x).abs();
                // Box-filter overlap along and across the fibre.
                let along = ((s + 0.5).min(len) - (s - 0.5).max(0.0)).clamp(0.0, 1.0);
                let cov = along * band_coverage(d, half_width);
                if cov > 0.0 {
                    apply(&mut tile[tile_index(x, y)], color, cov * alpha, combine);
                }
            }
        }
    });
    bounds
}

/// Signed distance from `p` to a triangle (negative inside).
fn sd_triangle(p: Vec2, a: Vec2, b: Vec2, c: Vec2) -> f32 {
    let (e0, e1, e2) = (b - a, c - b, a - c);
    let (v0, v1, v2) = (p - a, p - b, p - c);
    let perp = |v: Vec2, e: Vec2| v - e * (v.dot(e) / e.length_sq().max(1e-12)).clamp(0.0, 1.0);
    let (q0, q1, q2) = (perp(v0, e0), perp(v1, e1), perp(v2, e2));
    let s = if e0.x * e2.y - e0.y * e2.x < 0.0 { -1.0 } else { 1.0 };
    let dist2 = q0.length_sq().min(q1.length_sq()).min(q2.length_sq());
    let side = (s * (v0.x * e0.y - v0.y * e0.x)).min(s * (v1.x * e1.y - v1.y * e1.x)).min(s * (v2.x * e2.y - v2.y * e2.x));
    if side > 0.0 { -dist2.sqrt() } else { dist2.sqrt() }
}

/// A filled quad `a0 a1 b1 b0`, grown outward by `round` pixels (which also
/// rounds its corners). Used to sweep a flat nib from `a0–a1` to `b0–b1`.
#[allow(clippy::too_many_arguments)]
pub fn draw_swept_nib(
    target: &mut TileLayer,
    clip: IRect,
    a0: Vec2,
    a1: Vec2,
    b0: Vec2,
    b1: Vec2,
    round: f32,
    color: Pf,
    alpha: f32,
) -> IRect {
    let round = round.max(0.5);
    let pad = round + 1.0;
    let bounds = IRect::covering(
        a0.x.min(a1.x).min(b0.x).min(b1.x) - pad,
        a0.y.min(a1.y).min(b0.y).min(b1.y) - pad,
        a0.x.max(a1.x).max(b0.x).max(b1.x) + pad,
        a0.y.max(a1.y).max(b0.y).max(b1.y) + pad,
    )
    .intersect(clip);
    if bounds.is_empty() || alpha <= 0.0 {
        return IRect::EMPTY;
    }
    target.for_each_tile_mut(bounds, |tile, r| {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let p = vec2(x as f32 + 0.5, y as f32 + 0.5);
                // Two triangles cover the quad even if it twists.
                let sd = sd_triangle(p, a0, a1, b1).min(sd_triangle(p, a0, b1, b0));
                let cov = (round - sd + 0.5).clamp(0.0, 1.0);
                if cov > 0.0 {
                    raise(&mut tile[tile_index(x, y)], color, cov * alpha);
                }
            }
        }
    });
    bounds
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;

    fn layer() -> TileLayer {
        TileLayer::new(128, 128)
    }

    fn alpha_sum(l: &TileLayer) -> f64 {
        let mut s = 0.0;
        l.for_each_tile(l.bounds(), |t, r| {
            for y in r.y0..r.y1 {
                for x in r.x0..r.x1 {
                    s += t[tile_index(x, y)][3] as f64 / 65535.0;
                }
            }
        });
        s
    }

    #[test]
    fn hard_dab_area_matches_circle() {
        let black = Rgba::BLACK.premul(1.0);
        for radius in [3.0f32, 10.0, 25.5] {
            let mut l = layer();
            let dab = Dab::round(64.3, 63.8, radius, 1.0);
            let b = l.bounds();
            for_each_dab_px(&mut l, b, &dab, |px, m, _, _| deposit(px, black, m));
            let area = alpha_sum(&l);
            let want = std::f64::consts::PI * (radius as f64).powi(2);
            assert!((area - want).abs() / want < 0.02, "r={radius}: {area} vs {want}");
        }
    }

    #[test]
    fn soft_dab_peaks_at_centre_and_fades() {
        let mut l = layer();
        let black = Rgba::BLACK.premul(1.0);
        let dab = Dab::round(64.5, 64.5, 20.0, 0.0);
        let b = l.bounds();
        for_each_dab_px(&mut l, b, &dab, |px, m, _, _| deposit(px, black, m));
        let centre = l.get(64, 64)[3];
        let mid = l.get(74, 64)[3];
        let edge = l.get(83, 64)[3];
        assert!(centre > 65000, "{centre}");
        assert!(mid < centre && mid > edge && edge < 3000, "{centre} {mid} {edge}");
        assert_eq!(l.get(90, 64)[3], 0);
    }

    #[test]
    fn elliptical_dab_respects_roundness_and_angle() {
        let mut l = layer();
        let black = Rgba::BLACK.premul(1.0);
        let dab = Dab { roundness: 0.25, angle: std::f32::consts::FRAC_PI_2, ..Dab::round(64.0, 64.0, 20.0, 1.0) };
        let b = l.bounds();
        for_each_dab_px(&mut l, b, &dab, |px, m, _, _| deposit(px, black, m));
        // Rotated a quarter turn: long axis is vertical.
        assert!(l.get(64, 80)[3] > 60000);
        assert_eq!(l.get(80, 64)[3], 0);
        let area = alpha_sum(&l);
        let want = std::f64::consts::PI * 20.0 * 5.0;
        assert!((area - want).abs() / want < 0.04, "{area} vs {want}");
    }

    #[test]
    fn tiny_dabs_fade_rather_than_vanish() {
        let black = Rgba::BLACK.premul(1.0);
        let mut small = layer();
        let b = small.bounds();
        for_each_dab_px(&mut small, b, &Dab::round(64.5, 64.5, 0.25, 1.0), |px, m, _, _| deposit(px, black, m));
        let a = alpha_sum(&small);
        assert!(a > 0.05 && a < 0.6, "{a}");
    }

    #[test]
    fn dab_is_clipped() {
        let mut l = layer();
        let black = Rgba::BLACK.premul(1.0);
        let clip = IRect::new(0, 0, 64, 128);
        let dirty = for_each_dab_px(&mut l, clip, &Dab::round(64.0, 64.0, 10.0, 1.0), |px, m, _, _| deposit(px, black, m));
        assert!(dirty.x1 <= 64);
        assert_eq!(l.get(66, 64)[3], 0);
        assert!(l.get(60, 64)[3] > 0);
    }

    #[test]
    fn capsule_width_and_thin_line_coverage() {
        let black = Rgba::BLACK.premul(1.0);
        let mut l = layer();
        let b = l.bounds();
        draw_capsule(&mut l, b, vec2(20.0, 64.0), 4.0, vec2(100.0, 64.0), 4.0, black, 1.0, Combine::Max);
        // Column sum across the line ≈ its width.
        let col: f64 = (50..80).map(|y| l.get(60, y)[3] as f64 / 65535.0).sum();
        assert!((col - 8.0).abs() < 0.05, "{col}");
        // A quarter-pixel-wide hairline deposits a quarter pixel of ink per column.
        let mut thin = layer();
        draw_capsule(&mut thin, b, vec2(20.0, 64.5), 0.125, vec2(100.0, 64.5), 0.125, black, 1.0, Combine::Max);
        let col: f64 = (50..80).map(|y| thin.get(60, y)[3] as f64 / 65535.0).sum();
        assert!((col - 0.25).abs() < 0.01, "{col}");
    }

    #[test]
    fn max_combine_does_not_build_up_but_over_does() {
        let black = Rgba::BLACK.premul(1.0);
        let b = IRect::from_size(128, 128);
        let mut m = layer();
        let mut o = layer();
        for _ in 0..3 {
            draw_capsule(&mut m, b, vec2(20.0, 64.0), 5.0, vec2(100.0, 64.0), 5.0, black, 0.5, Combine::Max);
            draw_capsule(&mut o, b, vec2(20.0, 64.0), 5.0, vec2(100.0, 64.0), 5.0, black, 0.5, Combine::Over);
        }
        let ma = m.get(60, 64)[3] as f32 / 65535.0;
        let oa = o.get(60, 64)[3] as f32 / 65535.0;
        assert!((ma - 0.5).abs() < 1e-3, "{ma}");
        assert!((oa - 0.875).abs() < 1e-3, "{oa}");
    }

    #[test]
    fn fibres_tile_without_overlap() {
        let black = Rgba::BLACK.premul(1.0);
        let b = IRect::from_size(128, 128);
        let mut l = layer();
        // Three abutting pieces, joints at fractional positions.
        let xs = [20.0, 43.3, 71.8, 100.0];
        for w in xs.windows(2) {
            draw_fibre(&mut l, b, vec2(w[0], 64.5), vec2(w[1], 64.5), 0.5, black, 0.5, Combine::Over);
        }
        for x in 25..95 {
            let a = l.get(x, 64)[3] as f32 / 65535.0;
            assert!((a - 0.5).abs() < 0.07, "x={x}: {a}");
        }
    }

    #[test]
    fn triangle_distance_sign() {
        let (a, b, c) = (vec2(0.0, 0.0), vec2(10.0, 0.0), vec2(0.0, 10.0));
        assert!(sd_triangle(vec2(2.0, 2.0), a, b, c) < 0.0);
        assert!((sd_triangle(vec2(5.0, -3.0), a, b, c) - 3.0).abs() < 1e-4);
        // Same with the opposite winding.
        assert!(sd_triangle(vec2(2.0, 2.0), a, c, b) < 0.0);
        // Degenerate (collinear) triangle behaves like a segment.
        let d = sd_triangle(vec2(5.0, 2.0), a, b, vec2(5.0, 0.0));
        assert!((d - 2.0).abs() < 1e-4, "{d}");
    }

    #[test]
    fn swept_nib_fills_parallelogram() {
        let black = Rgba::BLACK.premul(1.0);
        let mut l = layer();
        let b = l.bounds();
        draw_swept_nib(&mut l, b, vec2(30.0, 30.0), vec2(40.0, 40.0), vec2(80.0, 30.0), vec2(90.0, 40.0), 0.5, black, 1.0);
        assert!(l.get(60, 35)[3] > 65000);
        assert_eq!(l.get(60, 45)[3], 0);
        assert_eq!(l.get(25, 35)[3], 0);
    }
}
