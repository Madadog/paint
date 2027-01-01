//! Films as WebM files: boxes within boxes, each with its number and its
//! size in front (EBML).

use super::{Film, Packed};

const EBML: u32 = 0x1A45_DFA3;
const SEGMENT: u32 = 0x1853_8067;
const INFO: u32 = 0x1549_A966;
const TRACKS: u32 = 0x1654_AE6B;
const TRACK: u32 = 0xAE;
const VIDEO: u32 = 0xE0;
const WIDTH: u32 = 0xB0;
const HEIGHT: u32 = 0xBA;
const CUES: u32 = 0x1C53_BB6B;
const CLUSTER: u32 = 0x1F43_B675;
const BLOCK: u32 = 0xA3;

fn put(out: &mut Vec<u8>, id: u32, body: &[u8]) {
    let bytes = id.to_be_bytes();
    out.extend(&bytes[id.leading_zeros() as usize / 8..]);
    // Sizes are all written at their longest.
    out.extend((body.len() as u64 | 1 << 56).to_be_bytes());
    out.extend(body);
}

fn number(out: &mut Vec<u8>, id: u32, n: u64) {
    put(out, id, &n.to_be_bytes());
}

fn within(out: &mut Vec<u8>, id: u32, fill: impl FnOnce(&mut Vec<u8>)) {
    let mut body = Vec::new();
    fill(&mut body);
    put(out, id, &body);
}

/// A film as a file. `times` says when each frame is shown, in milliseconds,
/// and has one more: when the last is over.
pub fn write(film: &Film, times: &[u64]) -> Vec<u8> {
    let end = times.last().copied().unwrap_or(0);
    // Groups of frames: a new one at each that is whole, and where the time
    // since the last no longer fits.
    let mut groups: Vec<(u64, bool, Vec<u8>)> = Vec::new();
    for (frame, time) in film.frames.iter().zip(times) {
        if groups.last().is_none_or(|g| frame.whole || time - g.0 > 30_000) {
            let mut body = Vec::new();
            number(&mut body, 0xE7, *time);
            groups.push((*time, frame.whole, body));
        }
        let Some((start, _, body)) = groups.last_mut() else { continue };
        let mut block = vec![0x81];
        block.extend(((time - *start) as i16).to_be_bytes());
        block.push(if frame.whole { 0x80 } else { 0 });
        block.extend(&frame.bytes[..]);
        put(body, BLOCK, &block);
    }

    let mut out = Vec::new();
    within(&mut out, EBML, |b| {
        number(b, 0x4286, 1);
        number(b, 0x42F7, 1);
        number(b, 0x42F2, 4);
        number(b, 0x42F3, 8);
        put(b, 0x4282, b"webm");
        number(b, 0x4287, 4);
        number(b, 0x4285, 2);
    });
    within(&mut out, SEGMENT, |b| {
        within(b, INFO, |b| {
            number(b, 0x002A_D7B1, 1_000_000);
            put(b, 0x4D80, b"Specks");
            put(b, 0x5741, b"Specks");
            put(b, 0x4489, &(end as f64).to_be_bytes());
        });
        within(b, TRACKS, |b| {
            within(b, TRACK, |b| {
                number(b, 0xD7, 1);
                number(b, 0x73C5, 1);
                number(b, 0x83, 1);
                number(b, 0x9C, 0);
                put(b, 0x86, b"V_VP8");
                within(b, VIDEO, |b| {
                    number(b, WIDTH, film.w as u64);
                    number(b, HEIGHT, film.h as u64);
                    // Which colours are meant: sRGB, as video writes them.
                    within(b, 0x55B0, |b| {
                        number(b, 0x55B1, 6);
                        number(b, 0x55B9, 1);
                        number(b, 0x55BA, 13);
                        number(b, 0x55BB, 1);
                    });
                });
            });
        });
        // Where there are whole frames, to jump to. All is as long whatever
        // the numbers are, so that they can be known beforehand.
        let cues = |at: &dyn Fn(usize) -> u64| {
            let mut all = Vec::new();
            within(&mut all, CUES, |b| {
                for (i, g) in groups.iter().enumerate().filter(|(_, g)| g.1) {
                    within(b, 0xBB, |b| {
                        number(b, 0xB3, g.0);
                        within(b, 0xB7, |b| {
                            number(b, 0xF7, 1);
                            number(b, 0xF1, at(i));
                        });
                    });
                }
            });
            all
        };
        let first = b.len() + cues(&|_| 0).len();
        let at = |i: usize| first + groups[..i].iter().map(|g| g.2.len() + 12).sum::<usize>();
        b.extend(cues(&|i| at(i) as u64));
        for (_, _, body) in &groups {
            put(b, CLUSTER, body);
        }
    });
    out
}

/// What is next in a box: its number, and what is in it.
fn next<'a>(data: &mut &'a [u8]) -> Option<(u32, &'a [u8])> {
    let long = data.first()?.leading_zeros() as usize + 1;
    if long > 4 {
        return None;
    }
    let id = data.get(..long)?.iter().fold(0, |n, b| n << 8 | u32::from(*b));
    let rest = &data[long..];
    let long = rest.first()?.leading_zeros() as usize + 1;
    if long > 8 {
        return None;
    }
    let size = rest.get(..long)?.iter().fold(0, |n, b| n << 8 | u64::from(*b)) & !(1 << (7 * long));
    let body = rest[long..].get(..usize::try_from(size).ok()?)?;
    *data = &rest[long + body.len()..];
    Some((id, body))
}

fn inside(mut data: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    std::iter::from_fn(move || next(&mut data))
}

fn find(data: &[u8], id: u32) -> Option<&[u8]> {
    inside(data).find(|(i, _)| *i == id).map(|(_, body)| body)
}

/// A film that [`write`] has written. When its frames are shown is left out.
pub fn read(data: &[u8]) -> Result<Film, String> {
    let bad = || "its recording is not one of Specks's".to_owned();
    let segment = find(data, SEGMENT).ok_or_else(bad)?;
    let video = find(segment, TRACKS).and_then(|t| find(t, TRACK)).and_then(|t| find(t, VIDEO)).ok_or_else(bad)?;
    let size = |id| {
        let n = find(video, id)?.iter().try_fold(0u64, |n, b| n.checked_mul(256).map(|n| n | u64::from(*b)))?;
        i32::try_from(n).ok().filter(|n| (1..=super::LARGEST).contains(n))
    };
    let (w, h) = (size(WIDTH).ok_or_else(bad)?, size(HEIGHT).ok_or_else(bad)?);
    let blocks = inside(segment).filter(|(id, _)| *id == CLUSTER).flat_map(|(_, c)| inside(c)).filter(|(id, _)| *id == BLOCK);
    let frames = blocks.filter(|(_, b)| b.len() > 4).map(|(_, b)| Packed { whole: b[3] & 0x80 != 0, bytes: b[4..].into() });
    Ok(Film { w, h, frames: frames.collect() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_film_comes_back_from_its_file() {
        let frame = |whole, n: u8| Packed { whole, bytes: vec![n; 300 + n as usize].into() };
        let film = Film { w: 320, h: 200, frames: vec![frame(true, 1), frame(false, 2), frame(false, 3), frame(true, 4)] };
        let file = write(&film, &[0, 40, 50_000, 50_040, 50_080]);
        assert_eq!(read(&file).unwrap(), film);
        // Cut anywhere or with a byte changed it is read as far as it goes,
        // or not at all.
        for end in (0..file.len()).step_by(7) {
            read(&file[..end]).ok();
            let mut wrong = file.clone();
            wrong[end] ^= 0x55;
            read(&wrong).ok();
        }
    }
}
