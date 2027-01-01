//! Sounds that go with an animation: reading them from files, and playing
//! them along with it.
//!
//! A sound hangs on the frame it starts with, and sounds at its own speed
//! from there, whatever the frames' times. While an animation with sounds
//! plays, the sound card's clock leads and the pictures follow it: see
//! [`Player::elapsed`].

#![cfg_attr(not(feature = "sound"), allow(dead_code))]

use crate::document::{DocState, Document};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Kinds of files that can be read, by what their names end in.
pub const EXTENSIONS: &[&str] = &["wav", "ogg", "oga", "mp3", "flac", "m4a", "aac", "aif", "aiff"];

/// The longest a sound can be, in seconds. What is after that is left out.
const LONGEST: usize = 15 * 60;

/// How many looks at the waveform are kept of each second.
const PEAKS: f64 = 200.0;

/// What a file with a sound in it holds.
pub struct Clip {
    /// The file as it was, which is what goes into the image's own file.
    pub bytes: Vec<u8>,
    pub ending: String,
    rate: u32,
    channels: usize,
    /// The channels' samples by turns.
    samples: Vec<i16>,
    /// The lowest and highest sample of each stretch.
    peaks: Vec<[i8; 2]>,
}

impl Clip {
    pub fn read(bytes: Vec<u8>, ending: &str) -> Result<Clip, String> {
        use symphonia::core::errors::Error;
        use symphonia::core::formats::{TrackType, probe::Hint};
        let mut hint = Hint::new();
        hint.with_extension(ending);
        let bytes: Arc<[u8]> = bytes.into();
        let source = symphonia::core::io::MediaSourceStream::new(Box::new(std::io::Cursor::new(bytes.clone())), Default::default());
        let mut file = symphonia::default::get_probe()
            .probe(&hint, source, Default::default(), Default::default())
            .map_err(|_| "it is no sound of a kind that can be read".to_owned())?;
        let track = file.default_track(TrackType::Audio).ok_or("there is no sound in it")?;
        let id = track.id;
        let codec = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or("there is no sound in it")?;
        let mut decoder = symphonia::default::get_codecs()
            .make_audio_decoder(codec, &Default::default())
            .map_err(|_| "its sound is packed in a way that cannot be read".to_owned())?;
        let (mut rate, mut channels) = (0, 0);
        let mut samples: Vec<i16> = Vec::new();
        let mut part: Vec<f32> = Vec::new();
        // What is broken further on leaves what came before it.
        while let Ok(Some(packet)) = file.next_packet() {
            if packet.track_id != id {
                continue;
            }
            let heard = match decoder.decode(&packet) {
                Ok(heard) => heard,
                Err(Error::DecodeError(_) | Error::IoError(_)) => continue,
                Err(_) => break,
            };
            let (r, c) = (heard.spec().rate(), heard.spec().channels().count());
            if c == 0 || r == 0 || (rate != 0 && (r, c) != (rate, channels)) {
                continue;
            }
            (rate, channels) = (r, c);
            part.clear();
            heard.copy_to_vec_interleaved(&mut part);
            // The first two of several are left and right.
            let keep = c.min(2);
            samples.extend(part.chunks_exact(c).flat_map(|f| &f[..keep]).map(|v| (v.clamp(-1.0, 1.0) * 32767.0).round() as i16));
            if samples.len() / keep >= LONGEST * rate as usize {
                samples.truncate(LONGEST * rate as usize * keep);
                break;
            }
        }
        if samples.is_empty() {
            return Err("there is no sound in it".to_owned());
        }
        Ok(Clip::new(bytes.to_vec(), ending.to_owned(), rate, channels.min(2), samples))
    }

    fn new(bytes: Vec<u8>, ending: String, rate: u32, channels: usize, samples: Vec<i16>) -> Clip {
        let step = (rate as f64 / PEAKS).round().max(1.0) as usize * channels;
        let peaks = samples
            .chunks(step)
            .map(|c| {
                let (low, high) = c.iter().fold((0i16, 0i16), |(l, h), v| (l.min(*v), h.max(*v)));
                [low >> 8, high >> 8].map(|v| v as i8)
            })
            .collect();
        Clip { bytes, ending, rate, channels, samples, peaks }
    }

    fn frames(&self) -> usize {
        self.samples.len() / self.channels
    }

    /// How long it is, in seconds.
    pub fn length(&self) -> f64 {
        self.frames() as f64 / self.rate as f64
    }

    /// How far the waveform reaches down and up between two times, in
    /// seconds. Nothing at all past the end.
    pub fn reach(&self, from: f64, to: f64) -> Option<[f32; 2]> {
        let per = (self.rate as f64 / PEAKS).round().max(1.0) / self.rate as f64;
        let first = (from / per).max(0.0) as usize;
        let last = ((to / per).ceil().max(0.0) as usize).clamp(first + 1, self.peaks.len().max(first + 1));
        let part = self.peaks.get(first..last)?;
        let (low, high) = part.iter().fold((0, 0), |(l, h), p| (p[0].min(l), p[1].max(h)));
        Some([low as f32 / 128.0, high as f32 / 127.0])
    }

    /// Left and right at a time, which may be between two samples.
    fn at(&self, seconds: f64) -> [f32; 2] {
        let at = seconds * self.rate as f64;
        if at < 0.0 || at >= self.frames() as f64 {
            return [0.0; 2];
        }
        let (i, f) = (at as isize, (at - at.floor()) as f32);
        let get = |n: isize, side: usize| {
            let n = n.clamp(0, self.frames() as isize - 1) as usize;
            self.samples[n * self.channels + side.min(self.channels - 1)] as f32 / 32768.0
        };
        // A smooth curve through the four round it.
        let between = |side: usize| {
            let [a, b, c, d] = [-1, 0, 1, 2].map(|n| get(i + n, side));
            let (k1, k2, k3) = ((c - a) / 2.0, a - 2.5 * b + 2.0 * c - d / 2.0, (d - a) / 2.0 + 1.5 * (b - c));
            ((k3 * f + k2) * f + k1) * f + b
        };
        [between(0), between(1)]
    }
}

/// A sound of an image.
#[derive(Clone)]
pub struct Sound {
    pub name: String,
    pub clip: Arc<Clip>,
    /// The frame it starts with.
    pub from: usize,
    /// How much of its beginning is left out, in milliseconds.
    pub skip: u32,
    /// 1 is as loud as the file is.
    pub volume: f32,
    pub muted: bool,
}

impl PartialEq for Sound {
    fn eq(&self, o: &Sound) -> bool {
        Arc::ptr_eq(&self.clip, &o.clip)
            && (&self.name, self.from, self.skip, self.volume, self.muted) == (&o.name, o.from, o.skip, o.volume, o.muted)
    }
}

impl Sound {
    /// How long it goes on, in seconds.
    pub fn length(&self) -> f64 {
        (self.clip.length() - self.skip as f64 / 1000.0).max(0.0)
    }
}

impl DocState {
    /// When each frame begins, in seconds, and at the end when the last is
    /// over.
    pub fn frame_times(&self) -> Vec<f64> {
        let mut ms = 0u64;
        let begins = self.frames.iter().map(|f| {
            ms += f.duration as u64;
            (ms - f.duration as u64) as f64 / 1000.0
        });
        let mut out: Vec<f64> = begins.collect();
        out.push(ms as f64 / 1000.0);
        out
    }

    fn voices(&self, times: &[f64]) -> Vec<Voice> {
        let heard = self.sounds.iter().filter(|s| !s.muted && s.volume > 0.0);
        heard
            .map(|s| Voice {
                clip: s.clip.clone(),
                begins: times[s.from.min(self.frames.len() - 1)],
                skip: s.skip as f64 / 1000.0,
                volume: s.volume,
            })
            .collect()
    }

    /// What is heard from a frame on while frames `first` to `last` play.
    pub fn reel(&self, first: usize, last: usize, now: usize, looped: bool) -> Reel {
        let times = self.frame_times();
        Reel { voices: self.voices(&times), start: times[now], round: (times[first], times[last + 1]), looped }
    }

    /// What is heard of one frame, for turning the pages by hand.
    pub fn snippet(&self, frame: usize) -> Reel {
        let times = self.frame_times();
        let start = times[frame];
        // Less than this is a click, whatever it is of.
        let end = times[frame + 1].clamp(start + 0.07, start + 0.25);
        Reel { voices: self.voices(&times), start, round: (start, end), looped: false }
    }
}

impl Document {
    /// Hang a sound on a frame. Gives its place among them.
    pub fn add_sound(&mut self, name: String, clip: Arc<Clip>, from: usize) -> usize {
        self.checkpoint("Add sound");
        let from = from.min(self.state.frames.len() - 1);
        self.state.sounds.push(Sound { name, clip, from, skip: 0, volume: 1.0, muted: false });
        self.state.sounds.len() - 1
    }

    pub fn set_sound(&mut self, index: usize, mut sound: Sound) -> bool {
        sound.from = sound.from.min(self.state.frames.len() - 1);
        sound.volume = sound.volume.clamp(0.0, LOUDEST);
        if self.state.sounds.get(index).is_none_or(|s| *s == sound) {
            return false;
        }
        self.checkpoint_coalesced("Change sound", 0x50D0_0000 + index as u64);
        self.state.sounds[index] = sound;
        true
    }

    pub fn delete_sound(&mut self, index: usize) -> bool {
        if index >= self.state.sounds.len() {
            return false;
        }
        self.checkpoint("Delete sound");
        self.state.sounds.remove(index);
        true
    }
}

/// How much louder than its file a sound can be made.
pub const LOUDEST: f32 = 4.0;

// -------------------------------------------------------------- playing

struct Voice {
    clip: Arc<Clip>,
    /// When it begins, by the animation's time.
    begins: f64,
    skip: f64,
    volume: f32,
}

/// Something to be played: sounds, and the stretch of the animation's time
/// they are heard over.
pub struct Reel {
    voices: Vec<Voice>,
    start: f64,
    round: (f64, f64),
    looped: bool,
}

impl Reel {
    /// A sound by itself, from its beginning.
    pub fn alone(sound: &Sound) -> Reel {
        let skip = sound.skip as f64 / 1000.0;
        let voice = Voice { clip: sound.clip.clone(), begins: 0.0, skip, volume: sound.volume };
        Reel { voices: vec![voice], start: 0.0, round: (0.0, sound.length()), looped: false }
    }

    /// What is heard so many seconds after it began.
    fn at(&self, elapsed: f64) -> [f32; 2] {
        let (first, end) = self.round;
        let mut time = self.start + elapsed;
        if time >= end {
            if !self.looped || end <= first {
                return [0.0; 2];
            }
            time = first + (time - first) % (end - first);
        }
        let mut out = [0.0; 2];
        for voice in self.voices.iter().filter(|v| time >= v.begins) {
            let heard = voice.clip.at(time - voice.begins + voice.skip);
            out[0] += heard[0] * voice.volume;
            out[1] += heard[1] * voice.volume;
        }
        out
    }
}

/// What the sound card's thread works from.
#[derive(Default)]
struct Mix {
    reel: Option<Reel>,
    /// What comes after it, once it has been faded out: a sound cut off
    /// short clicks.
    next: Option<Option<Reel>>,
    level: f32,
    /// How much of the reel has been handed over.
    done: u64,
    /// When some moment of the reel is heard.
    heard: Option<(u64, Instant)>,
}

/// How long a sound takes to fade, in seconds.
const FADE: f32 = 0.004;

impl Mix {
    /// Hand over the next of the sound. What is first in `out` will be
    /// heard at `when`.
    fn fill(&mut self, out: &mut [f32], channels: usize, rate: f64, when: Instant) {
        let step = 1.0 / (FADE * rate as f32);
        if self.next.is_none() && self.reel.is_some() {
            self.heard = Some((self.done, when));
        }
        for (i, frame) in out.chunks_mut(channels).enumerate() {
            if self.next.is_some() {
                self.level = if self.reel.is_some() { self.level - step } else { 0.0 };
                if self.level <= 0.0 {
                    (self.reel, self.level, self.done) = (self.next.take().flatten(), 0.0, 0);
                    self.heard = self.reel.is_some().then(|| (0, when + Duration::from_secs_f64(i as f64 / rate)));
                }
            } else {
                self.level = (self.level + step).min(1.0);
            }
            let Some(reel) = &self.reel else {
                frame.fill(0.0);
                continue;
            };
            let [l, r] = reel.at(self.done as f64 / rate).map(|v| (v * self.level).clamp(-1.0, 1.0));
            self.done += 1;
            match frame {
                [only] => *only = (l + r) / 2.0,
                [left, right, rest @ ..] => {
                    (*left, *right) = (l, r);
                    rest.fill(0.0);
                }
                [] => {}
            }
        }
    }
}

/// The sound card, for as long as it is needed.
pub struct Player {
    /// Goes on for as long as it is kept.
    _stream: Box<dyn std::any::Any>,
    mix: Arc<Mutex<Mix>>,
    rate: f64,
    broken: Arc<AtomicBool>,
}

fn lock(mix: &Mutex<Mix>) -> MutexGuard<'_, Mix> {
    mix.lock().unwrap_or_else(|e| e.into_inner())
}

impl Player {
    #[cfg(not(feature = "sound"))]
    pub fn open() -> Result<Player, String> {
        Err("the program was built without sound".to_owned())
    }

    #[cfg(feature = "sound")]
    pub fn open() -> Result<Player, String> {
        use cpal::SampleFormat as F;
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        let device = cpal::default_host().default_output_device().ok_or("there is no sound device")?;
        let config = device.default_output_config().map_err(|e| e.to_string())?;
        let (mix, broken) = (Arc::new(Mutex::new(Mix::default())), Arc::new(AtomicBool::new(false)));
        let shared = (mix.clone(), broken.clone());
        let stream = match config.sample_format() {
            F::F32 => stream::<f32>(&device, config.config(), shared),
            F::F64 => stream::<f64>(&device, config.config(), shared),
            F::I8 => stream::<i8>(&device, config.config(), shared),
            F::I16 => stream::<i16>(&device, config.config(), shared),
            F::I24 => stream::<cpal::I24>(&device, config.config(), shared),
            F::I32 => stream::<i32>(&device, config.config(), shared),
            F::U8 => stream::<u8>(&device, config.config(), shared),
            F::U16 => stream::<u16>(&device, config.config(), shared),
            F::U32 => stream::<u32>(&device, config.config(), shared),
            other => return Err(format!("the sound device wants its samples as {other}")),
        }
        .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(Player { _stream: Box::new(stream), mix, rate: config.sample_rate() as f64, broken })
    }

    /// The device is gone, or has stopped taking anything.
    pub fn is_broken(&self) -> bool {
        self.broken.load(Ordering::Relaxed)
    }

    /// Play something in place of what is playing, if anything is.
    pub fn play(&self, reel: Reel) {
        let mut mix = lock(&self.mix);
        mix.next = Some(Some(reel));
        mix.heard = None;
    }

    pub fn stop(&self) {
        let mut mix = lock(&self.mix);
        mix.next = Some(None);
        mix.heard = None;
    }

    /// Go on with other sounds, or the same at other volumes, from where
    /// it is.
    pub fn change(&self, to: Reel) {
        let mut mix = lock(&self.mix);
        let Mix { reel, next, .. } = &mut *mix;
        if let Some(reel) = next.as_mut().map_or(reel.as_mut(), |n| n.as_mut()) {
            (reel.voices, reel.looped) = (to.voices, to.looped);
        }
    }

    /// How many seconds of the reel have been heard by now. Nothing while
    /// the card has not taken any of it.
    pub fn elapsed(&self) -> Option<f64> {
        let (done, when) = lock(&self.mix).heard?;
        let now = Instant::now();
        let since = if now >= when { (now - when).as_secs_f64() } else { -(when - now).as_secs_f64() };
        Some((done as f64 / self.rate + since).max(0.0))
    }
}

#[cfg(feature = "sound")]
fn stream<T: cpal::SizedSample + cpal::FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    (mix, broken): (Arc<Mutex<Mix>>, Arc<AtomicBool>),
) -> Result<cpal::Stream, cpal::Error> {
    use cpal::traits::DeviceTrait;
    let (channels, rate) = (config.channels.max(1) as usize, config.sample_rate as f64);
    let mut made: Vec<f32> = Vec::new();
    let fill = move |out: &mut [T], info: &cpal::OutputCallbackInfo| {
        let stamp = info.timestamp();
        let ahead = stamp.playback.checked_duration_since(stamp.callback).unwrap_or_default();
        made.resize(out.len(), 0.0);
        // A card that says it is seconds behind does not know.
        lock(&mix).fill(&mut made, channels, rate, Instant::now() + ahead.min(Duration::from_secs(1)));
        out.iter_mut().zip(&made).for_each(|(o, v)| *o = T::from_sample(*v));
    };
    let failed = move |e: cpal::Error| match e.kind() {
        cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::DeviceChanged => log::debug!("sound: {e}"),
        _ => {
            log::warn!("sound: {e}");
            broken.store(true, Ordering::Relaxed);
        }
    };
    device.build_output_stream(config, fill, failed, None)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::anim::Frame;

    /// A WAV file of 16-bit samples.
    pub fn wav(rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
        let size = samples.len() as u32 * 2;
        let mut out = Vec::new();
        out.extend(b"RIFF");
        out.extend((36 + size).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend([1u16, channels].iter().flat_map(|v| v.to_le_bytes()));
        out.extend([rate, rate * channels as u32 * 2].iter().flat_map(|v| v.to_le_bytes()));
        out.extend([channels * 2, 16].iter().flat_map(|v| v.to_le_bytes()));
        out.extend(b"data");
        out.extend(size.to_le_bytes());
        out.extend(samples.iter().flat_map(|v| v.to_le_bytes()));
        out
    }

    /// A second in which each tenth is louder than the last.
    fn steps() -> Arc<Clip> {
        let samples: Vec<i16> = (0..8000).map(|i| (i / 800 + 1) * 2000).collect();
        Arc::new(Clip::read(wav(8000, 1, &samples), "wav").unwrap())
    }

    fn near(a: f32, tenth: i32) -> bool {
        (a - tenth as f32 * 2000.0 / 32768.0).abs() < 0.001
    }

    #[test]
    fn files_are_read_with_their_length_and_sides() {
        let samples: Vec<i16> = (0..4410).flat_map(|i| [i as i16, -(i as i16)]).collect();
        let clip = Clip::read(wav(44100, 2, &samples), "wav").unwrap();
        assert!((clip.length() - 0.1).abs() < 1e-9);
        let [l, r] = clip.at(0.05);
        assert!((l - 2205.0 / 32768.0).abs() < 1e-3 && (l + r).abs() < 1e-4);
        assert_eq!(clip.at(0.2), [0.0; 2]);
        // The waveform is as high as the loudest of each stretch.
        let [low, high] = clip.reach(0.09, 0.1).unwrap();
        assert!(high > 0.1 && low < -0.1 && clip.reach(0.2, 0.3).is_none());
        assert!(Clip::read(b"no sound at all".to_vec(), "wav").is_err());
        assert!(Clip::read(wav(8000, 1, &[]), "wav").is_err());
    }

    #[test]
    fn sounds_keep_to_their_frames_and_go_round() {
        let mut d = Document::new(1, "s", 8, 8, None);
        d.add_frame(true);
        d.add_frame(true);
        d.state.frames = [100, 300, 200].map(|duration| Frame { duration }).to_vec();
        assert_eq!(d.state.frame_times(), [0.0, 0.1, 0.4, 0.6]);
        d.add_sound("steps".to_owned(), steps(), 1);
        // From the start it is quiet for a frame.
        let reel = d.state.reel(0, 2, 0, true);
        assert_eq!(reel.at(0.05), [0.0; 2]);
        assert!(near(reel.at(0.15)[0], 1) && near(reel.at(0.55)[1], 5));
        // Round again, and quiet again.
        assert_eq!(reel.at(0.65), [0.0; 2]);
        assert!(near(reel.at(0.75)[0], 1));
        assert_eq!(d.state.reel(0, 2, 0, false).at(0.75), [0.0; 2]);
        // Part of the frames alone: what has begun before them is under way.
        let reel = d.state.reel(2, 2, 2, true);
        assert!(near(reel.at(0.05)[0], 4) && near(reel.at(0.15)[0], 5) && near(reel.at(0.25)[0], 4));
        // Its beginning left out, and half as loud.
        let sound = Sound { skip: 500, volume: 0.5, ..d.state.sounds[0].clone() };
        assert!(d.set_sound(0, sound));
        assert!(near(d.state.reel(0, 2, 1, true).at(0.05)[0] * 2.0, 6));
        assert_eq!(d.state.snippet(2).at(0.21), [0.0; 2]);
    }

    #[test]
    fn sounds_move_with_the_frames_before_them() {
        let mut d = Document::new(1, "s", 8, 8, None);
        d.add_frame(true);
        d.add_frame(true);
        d.add_sound("a".to_owned(), steps(), 1);
        d.go_to_frame(0);
        d.add_frame(true);
        assert_eq!(d.state.sounds[0].from, 2);
        d.delete_frames(0..=1);
        assert_eq!(d.state.sounds[0].from, 0);
        d.undo();
        d.delete_frames(2..=3);
        assert_eq!(d.state.sounds[0].from, 1);
        d.undo();
        assert_eq!(d.state.sounds[0].from, 2);
        assert!(d.delete_sound(0) && !d.delete_sound(0));
    }

    #[test]
    fn what_is_handed_over_fades_and_says_when_it_is_heard() {
        let mut d = Document::new(1, "s", 8, 8, None);
        d.state.frames = vec![Frame { duration: 1000 }];
        d.add_sound("steps".to_owned(), steps(), 0);
        let (rate, now) = (1000.0, Instant::now());
        let mut mix = Mix::default();
        let mut out = vec![9.0; 40];
        mix.fill(&mut out, 2, rate, now);
        assert!(out.iter().all(|v| *v == 0.0) && mix.heard.is_none());
        mix.next = Some(Some(d.state.reel(0, 0, 0, false)));
        mix.fill(&mut out, 2, rate, now);
        assert_eq!(mix.heard, Some((0, now)));
        assert!(out[0] < out[4] && near(out[38], 1) && near(out[39], 1));
        mix.fill(&mut out, 2, rate, now + Duration::from_millis(20));
        assert_eq!(mix.heard, Some((20, now + Duration::from_millis(20))));
        // Something else: this fades first, and that begins at its start.
        mix.next = Some(Some(d.state.reel(0, 0, 0, false)));
        mix.fill(&mut out, 1, rate, now);
        let begun = mix.heard.unwrap().1 - now;
        assert!(begun > Duration::from_millis(2) && begun < Duration::from_millis(6), "{begun:?}");
        assert!(out.windows(2).all(|w| (w[0] - w[1]).abs() < 0.03));
        mix.next = Some(None);
        mix.fill(&mut out, 1, rate, now);
        assert!(out[39] == 0.0 && mix.reel.is_none() && mix.heard.is_none());
    }
}
