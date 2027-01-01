//! Packing pictures as VP8 (RFC 6386), and unpacking what was packed here.
//!
//! A picture is taken block by block, 16 pixels square. Each is told from the
//! same one in the frame before, or from its neighbours above and to the
//! left, and only the difference is written. What has not changed costs next
//! to nothing.

use super::tables::*;

/// A picture as video has it: how light it is, and at half the size in each
/// direction its two colour differences. All are whole blocks large.
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    /// Blocks across and down.
    bw: usize,
    bh: usize,
    planes: [Vec<u8>; 3],
}

impl Picture {
    fn new(w: i32, h: i32) -> Picture {
        let (bw, bh) = ((w.max(1) as usize).div_ceil(16), (h.max(1) as usize).div_ceil(16));
        Picture { bw, bh, planes: [vec![0; bw * bh * 256], vec![128; bw * bh * 64], vec![128; bw * bh * 64]] }
    }

    /// Of a picture's pixels, row by row. To the last whole block its edges
    /// go on.
    pub fn from_rgb(rgb: &[[u8; 3]], w: i32, h: i32) -> Picture {
        let mut p = Picture::new(w, h);
        let (wide, high) = (p.bw * 16, p.bh * 16);
        let (w, h) = (w as usize, h as usize);
        let at = |x: usize, y: usize| rgb[y.min(h - 1) * w + x.min(w - 1)].map(f32::from);
        for y in 0..high {
            for x in 0..wide {
                let [r, g, b] = at(x, y);
                p.planes[0][y * wide + x] = (16.5 + 0.256_788 * r + 0.504_129 * g + 0.097_906 * b) as u8;
            }
        }
        for y in (0..high).step_by(2) {
            for x in (0..wide).step_by(2) {
                let four = [at(x, y), at(x + 1, y), at(x, y + 1), at(x + 1, y + 1)];
                let [r, g, b] = [0, 1, 2].map(|c| four.iter().map(|p| p[c]).sum::<f32>() / 4.0);
                let i = y / 2 * wide / 2 + x / 2;
                p.planes[1][i] = (128.5 - 0.148_223 * r - 0.290_993 * g + 0.439_216 * b) as u8;
                p.planes[2][i] = (128.5 + 0.439_216 * r - 0.367_788 * g - 0.071_427 * b) as u8;
            }
        }
        p
    }

    /// The pixels, for the screen.
    pub fn rgb(&self, w: i32, h: i32) -> Vec<[u8; 3]> {
        let wide = self.bw * 16;
        let mut out = Vec::with_capacity((w * h) as usize);
        for y in 0..h as usize {
            for x in 0..w as usize {
                let l = 1.164_384 * (f32::from(self.planes[0][y * wide + x]) - 16.0);
                let i = y / 2 * wide / 2 + x / 2;
                let (u, v) = (f32::from(self.planes[1][i]) - 128.0, f32::from(self.planes[2][i]) - 128.0);
                let all = [l + 1.596_027 * v, l - 0.391_762 * u - 0.812_968 * v, l + 2.017_232 * u];
                out.push(all.map(|c| (c + 0.5) as u8));
            }
        }
        out
    }

    /// The three, without what goes beyond the picture.
    #[cfg(test)]
    fn rows(&self, w: i32, h: i32) -> Vec<u8> {
        let size = |plane: usize| if plane == 0 { (w as usize, h as usize) } else { ((w as usize).div_ceil(2), (h as usize).div_ceil(2)) };
        let rows = |p: usize| (0..size(p).1).flat_map(move |y| &self.planes[p][y * self.stride(p)..][..size(p).0]);
        (0..3).flat_map(rows).copied().collect()
    }

    fn stride(&self, plane: usize) -> usize {
        if plane == 0 { self.bw * 16 } else { self.bw * 8 }
    }

    /// Whether a block is the same in both.
    fn same_block(&self, other: &Picture, bx: usize, by: usize) -> bool {
        (0..3).all(|p| {
            let (n, stride) = (side(p), self.stride(p));
            (0..n).all(|y| {
                let i = (by * n + y) * stride + bx * n;
                self.planes[p][i..i + n] == other.planes[p][i..i + n]
            })
        })
    }
}

/// How many pixels a block has across in one of the three.
fn side(plane: usize) -> usize {
    if plane == 0 { 16 } else { 8 }
}

// ------------------------------------------------------------------- bits

/// Writes answers to questions, each in as much room as it is a surprise.
struct Writer {
    out: Vec<u8>,
    range: u32,
    low: u32,
    left: i32,
}

impl Writer {
    fn new() -> Writer {
        Writer { out: Vec::new(), range: 255, low: 0, left: 24 }
    }

    fn carry(&mut self) {
        for b in self.out.iter_mut().rev() {
            *b = b.wrapping_add(1);
            if *b != 0 {
                break;
            }
        }
    }

    /// `chance` of 256 says how likely the answer is no.
    fn put(&mut self, chance: u8, yes: bool) {
        let split = 1 + (((self.range - 1) * u32::from(chance)) >> 8);
        if yes {
            let (low, over) = self.low.overflowing_add(split);
            self.low = low;
            if over {
                self.carry();
            }
            self.range -= split;
        } else {
            self.range = split;
        }
        while self.range < 128 {
            self.range <<= 1;
            if self.low & (1 << 31) != 0 {
                self.carry();
            }
            self.low <<= 1;
            self.left -= 1;
            if self.left == 0 {
                self.out.push((self.low >> 24) as u8);
                self.low &= (1 << 24) - 1;
                self.left = 8;
            }
        }
    }

    fn number(&mut self, n: u32, bits: u32) {
        for bit in (0..bits).rev() {
            self.put(128, n >> bit & 1 != 0);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        // Enough nothing to push out what is still held back.
        self.number(0, 32);
        self.out
    }
}

/// And reads them.
struct Reader<'a> {
    data: &'a [u8],
    at: usize,
    value: u32,
    range: u32,
    bits: i32,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Reader<'a> {
        let mut r = Reader { data, at: 0, value: 0, range: 255, bits: 0 };
        r.value = u32::from(r.byte()) << 8;
        r.value |= u32::from(r.byte());
        r
    }

    fn byte(&mut self) -> u8 {
        self.at += 1;
        self.data.get(self.at - 1).copied().unwrap_or(0)
    }

    fn get(&mut self, chance: u8) -> bool {
        let split = 1 + (((self.range - 1) * u32::from(chance)) >> 8);
        let yes = self.value >= split << 8;
        if yes {
            self.range -= split;
            self.value -= split << 8;
        } else {
            self.range = split;
        }
        while self.range < 128 {
            self.value <<= 1;
            self.range <<= 1;
            self.bits += 1;
            if self.bits == 8 {
                self.bits = 0;
                self.value |= u32::from(self.byte());
            }
        }
        yes
    }

    fn number(&mut self, bits: u32) -> u32 {
        (0..bits).fold(0, |n, _| n << 1 | u32::from(self.get(128)))
    }

    /// Whether more was read than there is, by more than what runs ahead.
    fn overrun(&self) -> bool {
        self.at > self.data.len() + 8
    }
}

// -------------------------------------------------------------- transforms

fn turned(d: &[i32; 16]) -> [i32; 16] {
    let mul = |x: i32, by: i64| ((i64::from(x) * by) >> 16) as i32;
    let line = |a: i32, b: i32, c: i32, d: i32| {
        let (s, t) = (a + c, a - c);
        let u = mul(b, 35468) - d - mul(d, 20091);
        let v = b + mul(b, 20091) + mul(d, 35468);
        [s + v, t + u, t - u, s - v]
    };
    let (mut mid, mut out) = ([0; 16], [0; 16]);
    for x in 0..4 {
        for (y, v) in line(d[x], d[x + 4], d[x + 8], d[x + 12]).into_iter().enumerate() {
            mid[y * 4 + x] = v;
        }
    }
    for y in 0..4 {
        for (x, v) in line(mid[y * 4], mid[y * 4 + 1], mid[y * 4 + 2], mid[y * 4 + 3]).into_iter().enumerate() {
            out[y * 4 + x] = (v + 4) >> 3;
        }
    }
    out
}

/// The other way round, to eight times as much.
fn turn(d: &[i32; 16]) -> [f32; 16] {
    const C: f32 = 1.306_563;
    const S: f32 = 0.541_196_1;
    let line = |a: f32, b: f32, c: f32, d: f32| {
        let (s, t, u, v) = (a + d, b + c, b - c, a - d);
        [s + t, v * C + u * S, s - t, v * S - u * C]
    };
    let (mut mid, mut out) = ([0.0; 16], [0.0; 16]);
    for y in 0..4 {
        let row = [0, 1, 2, 3].map(|x| d[y * 4 + x] as f32);
        for (x, v) in line(row[0], row[1], row[2], row[3]).into_iter().enumerate() {
            mid[y * 4 + x] = v;
        }
    }
    for x in 0..4 {
        for (y, v) in line(mid[x], mid[x + 4], mid[x + 8], mid[x + 12]).into_iter().enumerate() {
            out[y * 4 + x] = v / 2.0;
        }
    }
    out
}

/// The sixteen first numbers of a block's parts are turned once more.
fn firsts_back(d: &[i32; 16]) -> [i32; 16] {
    let line = |a: i32, b: i32, c: i32, d: i32| {
        let (p, q, r, s) = (a + d, b + c, b - c, a - d);
        [p + q, r + s, p - q, s - r]
    };
    let (mut mid, mut out) = ([0; 16], [0; 16]);
    for x in 0..4 {
        for (y, v) in line(d[x], d[x + 4], d[x + 8], d[x + 12]).into_iter().enumerate() {
            mid[y * 4 + x] = v;
        }
    }
    for y in 0..4 {
        for (x, v) in line(mid[y * 4], mid[y * 4 + 1], mid[y * 4 + 2], mid[y * 4 + 3]).into_iter().enumerate() {
            out[y * 4 + x] = (v + 3) >> 3;
        }
    }
    out
}

fn firsts(d: &[f32; 16]) -> [f32; 16] {
    let line = |a: f32, b: f32, c: f32, d: f32| [a + b + c + d, a + b - c - d, a - b - c + d, a - b + c - d];
    let (mut mid, mut out) = ([0.0; 16], [0.0; 16]);
    for y in 0..4 {
        for (x, v) in line(d[y * 4], d[y * 4 + 1], d[y * 4 + 2], d[y * 4 + 3]).into_iter().enumerate() {
            mid[y * 4 + x] = v;
        }
    }
    for x in 0..4 {
        for (y, v) in line(mid[x], mid[x + 4], mid[x + 8], mid[x + 12]).into_iter().enumerate() {
            out[y * 4 + x] = v / 2.0;
        }
    }
    out
}

// ------------------------------------------------------------------ blocks

/// How large the steps are that differences are written in.
#[derive(Clone, Copy)]
struct Steps {
    light: [i32; 2],
    firsts: [i32; 2],
    colour: [i32; 2],
}

impl Steps {
    fn of(grade: usize) -> Steps {
        let (dc, ac) = (DC_STEP[grade.min(127)], AC_STEP[grade.min(127)]);
        Steps { light: [dc, ac], firsts: [dc * 2, (ac * 155 / 100).max(8)], colour: [dc.min(132), ac] }
    }
}

/// What a block is told from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum From {
    /// The one in the frame before.
    Before,
    /// The mean of what is next to it, above and on the left.
    Mean,
    /// What is above, going on down.
    Above,
    /// What is on the left, going on.
    Left,
    /// Both, as on a slope.
    Slope,
}

const WITHIN: [From; 4] = [From::Mean, From::Above, From::Left, From::Slope];

/// The differences of a block: sixteen parts of its lightness, four of each
/// colour difference, and the first numbers of the sixteen. In steps, and in
/// the order of the picture.
#[derive(Clone, Copy)]
struct Block {
    from: From,
    /// The colours may be told from elsewhere.
    colours: From,
    parts: [[i16; 16]; 25],
    /// There is no difference to write.
    plain: bool,
}

/// Where the sixteen first numbers are in `parts`.
const FIRSTS: usize = 24;

/// A block as it is foretold, in one of the three.
fn foretold(now: &Picture, plane: usize, bx: usize, by: usize, from: From) -> [u8; 256] {
    let (n, stride) = (side(plane), now.stride(plane));
    let data = &now.planes[plane];
    let start = by * n * stride + bx * n;
    let mut out = [0; 256];
    let above = |x: usize| if by > 0 { data[start + x - stride] } else { 127 };
    let left = |y: usize| if bx > 0 { data[start + y * stride - 1] } else { 129 };
    match from {
        From::Before => (0..n).for_each(|y| out[y * n..(y + 1) * n].copy_from_slice(&data[start + y * stride..][..n])),
        From::Mean => {
            let mut sum = 0;
            if by > 0 {
                sum += (0..n).map(|x| u32::from(above(x))).sum::<u32>();
            }
            if bx > 0 {
                sum += (0..n).map(|y| u32::from(left(y))).sum::<u32>();
            }
            let count = n as u32 * (u32::from(by > 0) + u32::from(bx > 0));
            let mean = (sum + count / 2).checked_div(count).unwrap_or(128);
            out[..n * n].fill(mean as u8);
        }
        From::Above => (0..n * n).for_each(|i| out[i] = above(i % n)),
        From::Left => (0..n * n).for_each(|i| out[i] = left(i / n)),
        From::Slope => {
            let corner = if bx > 0 && by > 0 { i32::from(data[start - stride - 1]) } else { 0 };
            (0..n * n).for_each(|i| out[i] = (i32::from(above(i % n)) + i32::from(left(i / n)) - corner).clamp(0, 255) as u8);
        }
    }
    out
}

/// Put a part of a block where it belongs: what was foretold, and the
/// difference.
fn lay(now: &mut Picture, plane: usize, bx: usize, by: usize, told: &[u8; 256], part: usize, d: &[i32; 16]) {
    let (n, stride) = (side(plane), now.stride(plane));
    let (px, py) = (part % (n / 4) * 4, part / (n / 4) * 4);
    for y in 0..4 {
        for x in 0..4 {
            let v = i32::from(told[(py + y) * n + px + x]) + d[y * 4 + x];
            now.planes[plane][(by * n + py + y) * stride + bx * n + px + x] = v.clamp(0, 255) as u8;
        }
    }
}

/// Make a block of what it is told from and its differences, as whoever
/// unpacks it does.
fn build(now: &mut Picture, bx: usize, by: usize, block: &Block, steps: &Steps) {
    if block.plain && block.from == From::Before {
        return;
    }
    let times = |part: &[i16; 16], step: [i32; 2]| -> [i32; 16] {
        std::array::from_fn(|i| i32::from(part[i]) * if i == 0 { step[0] } else { step[1] })
    };
    let firsts = firsts_back(&times(&block.parts[FIRSTS], steps.firsts));
    for plane in 0..3 {
        let (from, step, at) = if plane == 0 { (block.from, steps.light, 0) } else { (block.colours, steps.colour, 12 + plane * 4) };
        let told = foretold(now, plane, bx, by, from);
        for part in 0..if plane == 0 { 16 } else { 4 } {
            let mut d = times(&block.parts[at + part], step);
            if plane == 0 {
                d[0] = firsts[part];
            }
            lay(now, plane, bx, by, &told, part, &turned(&d));
        }
    }
}

// ------------------------------------------------------------------ tokens

/// Which parts of the blocks above and on the left had differences: four
/// of lightness, two of each colour difference, and the first numbers.
type Edge = [u8; 9];

/// Go through the parts of a block in the order they are written: which it
/// is, what kind, and where on the two edges it is noted.
fn parts() -> impl Iterator<Item = (usize, usize, usize, usize)> {
    let light = (0..16).map(|i| (i, 0, i % 4, i / 4));
    let colour = (0..8).map(|i| (16 + i, 2, 4 + i / 4 * 2 + i % 2, 4 + i / 4 * 2 + i % 4 / 2));
    std::iter::once((FIRSTS, 1, 8, 8)).chain(light).chain(colour)
}

/// Say a part's numbers as turns on the way to a token. `turn` is given
/// where its chance is in the table, and `bit` has one of its own.
fn say(part: &[i16; 16], kind: usize, mut before: usize, mut turn: impl FnMut([usize; 4], bool), mut bit: impl FnMut(u8, bool)) -> bool {
    let first = usize::from(kind == 0);
    let end = (first..16).rev().find(|i| part[ZIGZAG[*i]] != 0).map_or(first, |i| i + 1);
    let mut after_none = false;
    for i in first..16 {
        let mut turn = |which: usize, yes: bool| turn([kind, BANDS[i], before, which], yes);
        if !after_none {
            turn(0, i < end);
        }
        if i == end {
            break;
        }
        let v = i32::from(part[ZIGZAG[i]]);
        let size = v.abs();
        turn(1, size > 0);
        after_none = size == 0;
        if size > 0 {
            turn(2, size > 1);
            if size > 1 {
                turn(3, size > 4);
                if size <= 4 {
                    turn(4, size > 2);
                    if size > 2 {
                        turn(5, size > 3);
                    }
                } else {
                    let class = CLASSES.iter().rposition(|(least, _)| size >= *least).unwrap_or(0);
                    turn(6, class > 1);
                    match class {
                        0 | 1 => turn(7, class == 1),
                        _ => {
                            turn(8, class > 3);
                            turn(if class > 3 { 10 } else { 9 }, class % 2 == 1);
                        }
                    }
                    let (least, chances) = CLASSES[class];
                    for (k, chance) in chances.iter().enumerate() {
                        bit(*chance, (size - least) >> (chances.len() - 1 - k) & 1 != 0);
                    }
                }
            }
            bit(128, v < 0);
        }
        before = size.min(2) as usize;
    }
    end > first
}

/// Hear a part, and whether there was anything to it.
fn hear(r: &mut Reader, chances: &Chances, kind: usize, mut before: usize, part: &mut [i16; 16]) -> bool {
    let first = usize::from(kind == 0);
    let mut after_none = false;
    for i in first..16 {
        let c = &chances[kind][BANDS[i]][before];
        if !after_none && !r.get(c[0]) {
            return i > first;
        }
        let mut size = 0;
        if r.get(c[1]) {
            size = 1;
            if r.get(c[2]) {
                size = if !r.get(c[3]) {
                    if r.get(c[4]) { 3 + i32::from(r.get(c[5])) } else { 2 }
                } else {
                    let class = if !r.get(c[6]) {
                        usize::from(r.get(c[7]))
                    } else if !r.get(c[8]) {
                        2 + usize::from(r.get(c[9]))
                    } else {
                        4 + usize::from(r.get(c[10]))
                    };
                    let (least, chances) = CLASSES[class];
                    least + chances.iter().fold(0, |n, chance| n << 1 | i32::from(r.get(*chance)))
                };
            }
            let v = if r.get(128) { -size } else { size };
            part[ZIGZAG[i]] = v as i16;
        }
        after_none = size == 0;
        before = size.min(2) as usize;
    }
    true
}

/// A chance as VP8 has them, of how often it was no and yes.
fn chance(no: u32, yes: u32) -> u8 {
    ((u64::from(no) * 256 + u64::from(no + yes) / 2) / u64::from(no + yes).max(1)).clamp(1, 255) as u8
}

/// How many bits so many answers take at a chance.
fn cost(chance: u8, no: u32, yes: u32) -> f32 {
    let p = f32::from(chance) / 256.0;
    -(no as f32 * p.log2() + yes as f32 * (1.0 - p).log2())
}

// ------------------------------------------------------------------ frames

/// Where a block is told from, in a frame that is whole and in one that is
/// not.
const WHOLE_MODES: ([u8; 4], [u8; 3]) = ([145, 156, 163, 128], [142, 114, 183]);
const MODES: ([u8; 4], [u8; 3]) = ([112, 86, 140, 37], [162, 101, 204]);

fn say_modes(w: &mut Writer, block: &Block, whole: bool) {
    let (light, colour) = if whole { WHOLE_MODES } else { MODES };
    let from = WITHIN.iter().position(|m| *m == block.from).unwrap_or(0);
    if whole {
        // Not in parts; the mean or what is above, or the others.
        w.put(light[0], true);
        w.put(light[1], from > 1);
        w.put(light[if from > 1 { 3 } else { 2 }], from % 2 == 1);
    } else {
        w.put(light[0], from > 0);
        if from > 0 {
            w.put(light[1], from == 3);
            if from == 3 {
                w.put(light[3], false);
            } else {
                w.put(light[2], from == 2);
            }
        }
    }
    let from = WITHIN.iter().position(|m| *m == block.colours).unwrap_or(0);
    for (i, chance) in colour.iter().enumerate() {
        w.put(*chance, from > i);
        if from == i {
            break;
        }
    }
}

fn hear_modes(r: &mut Reader, whole: bool) -> Result<(From, From), String> {
    let (light, colour) = if whole { WHOLE_MODES } else { MODES };
    let parts = "a block in parts";
    let from = if whole {
        if !r.get(light[0]) {
            return Err(parts.to_owned());
        }
        let two = usize::from(r.get(light[1]));
        two * 2 + usize::from(r.get(light[2 + two]))
    } else if !r.get(light[0]) {
        0
    } else if r.get(light[1]) {
        if r.get(light[3]) {
            return Err(parts.to_owned());
        }
        3
    } else {
        1 + usize::from(r.get(light[2]))
    };
    let colours = colour.iter().position(|chance| !r.get(*chance)).unwrap_or(3);
    Ok((WITHIN[from], WITHIN[colours]))
}

/// How many of the blocks round one are told from the frame before, as its
/// chances go by. `row` is the row above and this one so far.
fn round(row: &[bool], above_left: bool, left: bool, bx: usize) -> usize {
    2 * usize::from(row[bx]) + 2 * usize::from(left) + usize::from(above_left)
}

/// Packs one picture after another.
pub struct Packer {
    w: i32,
    h: i32,
    grade: usize,
    /// As it comes out where it is unpacked.
    now: Picture,
    /// As it was given.
    given: Option<Picture>,
    chances: Chances,
}

/// The grade that recordings and films are made at: paint has soft slopes,
/// which show steps before anything else does.
pub const FINE: usize = 14;
/// And this is for short ones, with sharp edges.
pub const CLEAN: usize = 4;

impl Packer {
    /// For pictures of this size, in steps of a grade from 0, the finest, to
    /// 127.
    pub fn new(w: i32, h: i32, grade: usize) -> Packer {
        Packer { w, h, grade: grade.min(127), now: Picture::new(w, h), given: None, chances: USUAL }
    }

    /// Pack a picture, if it is not the same as the last. The first is whole,
    /// and so is any other that is asked to be.
    pub fn pack(&mut self, picture: Picture, whole: bool) -> Option<super::Packed> {
        let whole = whole || self.given.is_none();
        if !whole && self.given.as_ref() == Some(&picture) {
            return None;
        }
        Some(self.frame(Some(picture), whole))
    }

    /// The last picture once more, for as long as another frame.
    pub fn again(&mut self) -> super::Packed {
        self.frame(None, false)
    }

    fn frame(&mut self, picture: Option<Picture>, whole: bool) -> super::Packed {
        let (bw, bh) = (self.now.bw, self.now.bh);
        let steps = Steps::of(self.grade);
        if whole {
            self.chances = USUAL;
        }
        let blank = Block { from: From::Before, colours: From::Before, parts: [[0; 16]; 25], plain: true };
        let mut blocks: Vec<Block> = Vec::new();
        // Which of them each place has; most have none.
        let mut which = vec![usize::MAX; bw * bh];
        if let Some(picture) = &picture {
            for (i, place) in which.iter_mut().enumerate() {
                let (bx, by) = (i % bw, i / bw);
                if !whole && self.given.as_ref().is_some_and(|g| g.same_block(picture, bx, by)) {
                    continue;
                }
                let block = self.block(picture, bx, by, whole, &steps);
                build(&mut self.now, bx, by, &block, &steps);
                *place = blocks.len();
                blocks.push(block);
            }
            self.given = Some(picture.clone());
        }
        let block = |i: usize| blocks.get(which[i]).unwrap_or(&blank);

        // What is said, first to count and then to write it.
        let mut count = Box::new([[[[[0u32; 2]; 11]; 3]; 8]; 4]);
        let tokens = |turn: &mut dyn FnMut([usize; 4], bool), bit: &mut dyn FnMut(u8, bool)| {
            let mut above: Vec<Edge> = vec![[0; 9]; bw];
            let mut left: Edge = [0; 9];
            for i in 0..bw * bh {
                if i % bw == 0 {
                    left = [0; 9];
                }
                let (block, above) = (block(i), &mut above[i % bw]);
                if block.plain {
                    (*above, left) = ([0; 9], [0; 9]);
                    continue;
                }
                for (part, kind, a, l) in parts() {
                    let some = say(&block.parts[part], kind, usize::from(above[a] + left[l]), &mut *turn, &mut *bit);
                    (above[a], left[l]) = (u8::from(some), u8::from(some));
                }
            }
        };
        tokens(&mut |[a, b, c, d], yes| count[a][b][c][d][usize::from(yes)] += 1, &mut |_, _| {});

        let mut w = Writer::new();
        if whole {
            w.number(0, 2);
        }
        // No areas with steps of their own, and nothing smoothed after.
        w.number(0, 1);
        w.number(0, 1 + 6 + 3 + 1);
        // The tokens are in one piece.
        w.number(0, 2);
        w.number(self.grade as u32, 7);
        w.number(0, 5);
        if !whole {
            // The two other pictures that are kept stay as they are.
            w.number(0, 2 + 2 + 2 + 2);
        }
        // The chances go on to the next frame, and so does the picture.
        w.number(1, 1);
        if !whole {
            w.number(1, 1);
        }
        for (a, b, c, d) in places() {
            let [no, yes] = count[a][b][c][d];
            let (old, new, kept) = (self.chances[a][b][c][d], chance(no, yes), KEPT[a][b][c][d]);
            let gain = cost(old, no, yes) - cost(new, no, yes) - 8.0 - cost(kept, 0, 1) + cost(kept, 1, 0);
            let change = no + yes > 0 && old != new && gain > 0.0;
            w.put(kept, change);
            if change {
                w.number(u32::from(new), 8);
                self.chances[a][b][c][d] = new;
            }
        }
        let plain = (0..bw * bh).filter(|i| block(*i).plain).count() as u32;
        let all = (bw * bh) as u32;
        let before = (0..bw * bh).filter(|i| block(*i).from == From::Before).count() as u32;
        let (something, within) = (chance(all - plain, plain), chance(all - before, before));
        w.number(1, 1);
        w.number(u32::from(something), 8);
        if !whole {
            w.number(u32::from(within), 8);
            // Always from the last picture, never from the two others.
            w.number(255, 8);
            w.number(128, 8);
            w.number(0, 2);
            for c in MOTION_KEPT.as_flattened() {
                w.put(*c, false);
            }
        }
        let mut row = vec![false; bw];
        let (mut above_left, mut left) = (false, false);
        for i in 0..bw * bh {
            let bx = i % bw;
            if bx == 0 {
                (above_left, left) = (false, false);
            }
            let b = block(i);
            w.put(something, b.plain);
            let is = b.from == From::Before;
            if !whole {
                w.put(within, is);
            }
            if is {
                w.put(255, false);
                w.put(STAYS[round(&row, above_left, left, bx)], false);
            } else {
                say_modes(&mut w, b, whole);
            }
            above_left = std::mem::replace(&mut row[bx], is);
            left = is;
        }
        let head = w.finish();

        let w = std::cell::RefCell::new(Writer::new());
        let chances = &self.chances;
        tokens(&mut |[a, b, c, d], yes| w.borrow_mut().put(chances[a][b][c][d], yes), &mut |c, yes| w.borrow_mut().put(c, yes));
        let body = w.into_inner().finish();

        let tag = u32::from(!whole) | 1 << 4 | (head.len() as u32) << 5;
        let mut out = tag.to_le_bytes()[..3].to_vec();
        if whole {
            out.extend([0x9d, 0x01, 0x2a]);
            out.extend((self.w as u16).to_le_bytes());
            out.extend((self.h as u16).to_le_bytes());
        }
        out.extend(head);
        out.extend(body);
        super::Packed { whole, bytes: out.into() }
    }

    /// The best way to tell a block, and its differences.
    fn block(&self, picture: &Picture, bx: usize, by: usize, whole: bool, steps: &Steps) -> Block {
        let off = |plane: usize, told: &[u8; 256]| -> u32 {
            let (n, stride) = (side(plane), picture.stride(plane));
            let rows = (0..n).map(|y| &picture.planes[plane][(by * n + y) * stride + bx * n..][..n]);
            rows.zip(told.chunks_exact(n)).flat_map(|(a, b)| a.iter().zip(b)).map(|(a, b)| u32::from(a.abs_diff(*b))).sum()
        };
        // At the edges of the picture some have nothing to go by.
        let can = |from: From| match from {
            From::Before => !whole,
            From::Mean => true,
            From::Above => by > 0,
            From::Left => bx > 0,
            From::Slope => bx > 0 && by > 0,
        };
        let best = |planes: std::ops::Range<usize>, of: &[From]| {
            let off = |from: From| -> u32 { planes.clone().map(|p| off(p, &foretold(&self.now, p, bx, by, from))).sum() };
            of.iter().copied().filter(|f| can(*f)).map(|f| (off(f), f)).min_by_key(|(d, _)| *d).unwrap_or((0, From::Mean))
        };
        let (light, from) = best(0..1, &WITHIN);
        let (colour, colours) = best(1..3, &WITHIN);
        let (mut from, mut colours) = (from, colours);
        if !whole {
            let (a, b) = (best(0..1, &[From::Before]).0, best(1..3, &[From::Before]).0);
            // That takes less to say, too.
            if a + b <= light + colour + 64 {
                (from, colours) = (From::Before, From::Before);
            }
        }

        let mut parts = [[0i16; 16]; 25];
        let mut firsts_of = [0.0; 16];
        // Half a step counts as one, but for the finer numbers, where it takes
        // a little more.
        let steps_in = |v: f32, step: i32, i: usize| {
            let size = (v.abs() / step as f32 + if i == 0 { 0.5 } else { 0.4 }).floor();
            (size.min(2047.0) * v.signum()) as i16
        };
        for plane in 0..3 {
            let (from, step, at) = if plane == 0 { (from, steps.light, 0) } else { (colours, steps.colour, 12 + plane * 4) };
            let told = foretold(&self.now, plane, bx, by, from);
            let (n, stride) = (side(plane), picture.stride(plane));
            for part in 0..if plane == 0 { 16 } else { 4 } {
                let (px, py) = (part % (n / 4) * 4, part / (n / 4) * 4);
                let d: [i32; 16] = std::array::from_fn(|i| {
                    let (x, y) = (px + i % 4, py + i / 4);
                    i32::from(picture.planes[plane][(by * n + y) * stride + bx * n + x]) - i32::from(told[y * n + x])
                });
                let d = turn(&d);
                for i in 0..16 {
                    parts[at + part][i] = steps_in(d[i], if i == 0 { step[0] } else { step[1] }, i);
                }
                if plane == 0 {
                    firsts_of[part] = d[0];
                    parts[part][0] = 0;
                }
            }
        }
        for (i, v) in firsts(&firsts_of).into_iter().enumerate() {
            parts[FIRSTS][i] = steps_in(v, if i == 0 { steps.firsts[0] } else { steps.firsts[1] }, i);
        }
        let plain = parts.iter().all(|p| *p == [0; 16]);
        Block { from, colours, parts, plain }
    }
}

/// Every place in the table of chances.
fn places() -> impl Iterator<Item = (usize, usize, usize, usize)> {
    (0..4 * 8 * 3 * 11).map(|i| (i / 264, i / 33 % 8, i / 11 % 3, i % 11))
}

/// Unpacks what a [`Packer`] has packed. It knows no more of VP8 than that
/// uses, and says so when there is more.
pub struct Unpacker {
    w: i32,
    h: i32,
    now: Option<Picture>,
    chances: Chances,
}

impl Unpacker {
    pub fn new(w: i32, h: i32) -> Unpacker {
        Unpacker { w, h, now: None, chances: USUAL }
    }

    pub fn unpack(&mut self, packed: &[u8]) -> Result<&Picture, String> {
        let other = |what: &str| Err(format!("the recording has {what}, which Specks does not write"));
        let short = || "the recording is cut short".to_owned();
        let tag = packed.get(..3).ok_or_else(short)?;
        let tag = u32::from_le_bytes([tag[0], tag[1], tag[2], 0]);
        let whole = tag & 1 == 0;
        let start = if whole { 10 } else { 3 };
        if whole {
            let head = packed.get(3..10).ok_or_else(short)?;
            let (w, h) = (u16::from_le_bytes([head[3], head[4]]), u16::from_le_bytes([head[5], head[6]]));
            if head[..3] != [0x9d, 0x01, 0x2a] || (i32::from(w), i32::from(h)) != (self.w, self.h) {
                return other("a picture of another size");
            }
            self.now = Some(Picture::new(self.w, self.h));
            self.chances = USUAL;
        }
        let Some(now) = &mut self.now else { return other("no whole picture to begin with") };
        let split = start + (tag >> 5) as usize;
        let mut r = Reader::new(packed.get(start..split).ok_or_else(short)?);
        let mut t = Reader::new(&packed[split..]);

        if whole {
            r.number(2);
        }
        if r.number(1) != 0 || r.number(1 + 6 + 3 + 1) != 0 || r.number(2) != 0 {
            return other("areas or smoothing");
        }
        let steps = Steps::of(r.number(7) as usize);
        if r.number(5) != 0 || (!whole && r.number(8) != 0) || r.number(1) != 1 || (!whole && r.number(1) != 1) {
            return other("other pictures to go by");
        }
        for (a, b, c, d) in places() {
            if r.get(KEPT[a][b][c][d]) {
                self.chances[a][b][c][d] = r.number(8) as u8;
            }
        }
        if r.number(1) != 1 {
            return other("no word on plain blocks");
        }
        let something = r.number(8) as u8;
        let mut from = [0; 3];
        if !whole {
            from = from.map(|_| r.number(8) as u8);
            if r.number(2) != 0 || MOTION_KEPT.as_flattened().iter().any(|c| r.get(*c)) {
                return other("things that move");
            }
        }
        let (bw, bh) = (now.bw, now.bh);
        let mut row = vec![false; bw];
        let (mut above_left, mut left) = (false, false);
        let mut above: Vec<Edge> = vec![[0; 9]; bw];
        let mut beside: Edge = [0; 9];
        for i in 0..bw * bh {
            let bx = i % bw;
            if bx == 0 {
                (above_left, left, beside) = (false, false, [0; 9]);
            }
            let plain = r.get(something);
            let is = !whole && r.get(from[0]);
            let (light, colours) = if is {
                if r.get(from[1]) || r.get(STAYS[round(&row, above_left, left, bx)]) {
                    return other("things that move");
                }
                (From::Before, From::Before)
            } else {
                hear_modes(&mut r, whole)?
            };
            above_left = std::mem::replace(&mut row[bx], is);
            left = is;
            let mut block = Block { from: light, colours, parts: [[0; 16]; 25], plain };
            if plain {
                (above[bx], beside) = ([0; 9], [0; 9]);
            } else {
                for (part, kind, a, l) in parts() {
                    let some = hear(&mut t, &self.chances, kind, usize::from(above[bx][a] + beside[l]), &mut block.parts[part]);
                    (above[bx][a], beside[l]) = (u8::from(some), u8::from(some));
                }
            }
            build(now, bx, i / bw, &block, &steps);
        }
        if r.overrun() || t.overrun() {
            return Err(short());
        }
        Ok(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::{Film, Packed, webm};

    /// A picture with a slope, sharp edges and a disc that has come so far.
    fn scene(w: i32, h: i32, t: i32) -> Picture {
        let mut rgb = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let (dx, dy) = (x - 20 - t * 7, y - 30);
                rgb.push(if dx * dx + dy * dy < 200 {
                    [230, 40, 30]
                } else if (x / 9 + y / 7) % 5 == 0 {
                    [20, 30, 90]
                } else {
                    [(x * 255 / w) as u8, (y * 255 / h) as u8, 120]
                });
            }
        }
        Picture::from_rgb(&rgb, w, h)
    }

    fn apart(a: &Picture, b: &Picture) -> f32 {
        let (a, b) = (&a.planes[0], &b.planes[0]);
        a.iter().zip(b).map(|(a, b)| f32::from(a.abs_diff(*b)).powi(2)).sum::<f32>() / a.len() as f32
    }

    #[test]
    fn what_is_packed_comes_out_as_the_packer_has_it() {
        let (w, h) = (150, 90);
        let mut packer = Packer::new(w, h, FINE);
        let mut unpacker = Unpacker::new(w, h);
        let mut film = Film { w, h, frames: Vec::new() };
        let mut raw = Vec::new();
        for t in 0..8 {
            let given = scene(w, h, t);
            let packed = packer.pack(given.clone(), t == 5).expect("something moved");
            assert_eq!(packed.whole, t == 0 || t == 5);
            assert!(t % 5 == 0 || packed.bytes.len() < film.frames[0].bytes.len(), "only what is new is written");
            let now = unpacker.unpack(&packed.bytes).unwrap();
            assert!(*now == packer.now);
            assert!(apart(now, &given) < 12.0, "{}", apart(now, &given));
            film.frames.push(packed);
            raw.extend(now.rows(w, h));
            // Nothing new, nothing to write; but a frame can be held.
            assert!(packer.pack(given, false).is_none());
            let held = packer.again();
            assert!(held.bytes.len() < 60);
            assert!(*unpacker.unpack(&held.bytes).unwrap() == packer.now);
            film.frames.push(held);
            raw.extend(packer.now.rows(w, h));
        }
        // To look at with other programs, which are to get the same.
        if let Ok(to) = std::env::var("SPECKS_KEEP_FILM") {
            let times: Vec<u64> = (0..=film.frames.len() as u64).map(|i| i * 100).collect();
            std::fs::write(&to, webm::write(&film, &times)).unwrap();
            std::fs::write(format!("{to}.yuv"), raw).unwrap();
        }
    }

    #[test]
    fn what_was_not_packed_here_is_turned_down() {
        let (w, h) = (64, 48);
        let mut packer = Packer::new(w, h, 30);
        let frames: Vec<Packed> = (0..3).filter_map(|t| packer.pack(scene(w, h, t), false)).collect();
        assert!(Unpacker::new(w, h).unpack(&frames[1].bytes).is_err(), "it goes by one that is not there");
        assert!(Unpacker::new(w + 16, h).unpack(&frames[0].bytes).is_err());
        for frame in &frames {
            for i in 0..frame.bytes.len() {
                let mut wrong = frame.bytes.to_vec();
                wrong[i] ^= 1 << (i % 8);
                let mut unpacker = Unpacker::new(w, h);
                unpacker.unpack(&frames[0].bytes).unwrap();
                unpacker.unpack(&wrong).ok();
                unpacker.unpack(&frame.bytes[..i]).ok();
            }
        }
    }

    #[test]
    fn colours_stay_what_they_are() {
        for rgb in [[0, 0, 0], [255, 255, 255], [200, 30, 40], [20, 180, 90], [40, 60, 220]] {
            let back = Picture::from_rgb(&[rgb; 32 * 32], 32, 32).rgb(32, 32)[40];
            assert!(rgb.iter().zip(back).all(|(a, b)| a.abs_diff(b) < 5), "{rgb:?} {back:?}");
        }
    }
}
