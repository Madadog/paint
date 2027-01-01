//! A scripted pen, for exercising the pen path without a tablet.
//!
//! Only built with the `sim-pen` feature. `SPECKS_PEN_SCRIPT=<file>` then
//! replaces the real back-end with one that plays the file back in real
//! time, behaving like the Wayland one: it is the only source of pointer
//! events for the pen. One step per line, positions in window points:
//!
//! ```text
//! wait 500                 pause, milliseconds
//! in pen                   come into range (or `in eraser`)
//! move 300 200 0.5         position and pressure; `-` for no pressure
//! move 300 200 0.5 0.3 0   …and a tilt vector
//! line 300 200 500 260 0.1 1.0 400
//!                          glide between two points over 400 ms, pressure ramping
//! down / up / out          tip down, tip up, leave range
//! button 0 down            barrel button 0 or 1, `down` or `up`
//! ```

use super::{Backend, PenEvent, PointScale};
use eframe::egui::{pos2, vec2};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub struct SimBackend {
    /// Events with the time they are due, seconds from the first poll.
    steps: VecDeque<(f64, PenEvent)>,
    started: Option<Instant>,
}

impl SimBackend {
    pub fn from_env() -> Option<Result<Self, String>> {
        let path = std::env::var_os("SPECKS_PEN_SCRIPT")?;
        Some(std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display())).and_then(|text| Self::parse(&text)))
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let mut steps = VecDeque::new();
        let mut at = 0.0f64;
        for (n, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or("").trim();
            let words: Vec<&str> = line.split_whitespace().collect();
            let bad = || format!("pen script line {}: {line:?}", n + 1);
            let num = |i: usize| words.get(i).and_then(|w| w.parse::<f32>().ok()).ok_or_else(bad);
            match words.first().copied() {
                None => {}
                Some("wait") => at += f64::from(num(1)?) / 1000.0,
                Some("in") => steps.push_back((at, PenEvent::In { eraser: words.get(1) == Some(&"eraser"), tool: "Scripted pen".into() })),
                Some("out") => steps.push_back((at, PenEvent::Out)),
                Some("down") => steps.push_back((at, PenEvent::Down)),
                Some("up") => steps.push_back((at, PenEvent::Up)),
                Some("move") => {
                    let pressure = match words.get(3) {
                        None | Some(&"-") => None,
                        Some(_) => Some(num(3)?),
                    };
                    let tilt = if words.len() > 5 { Some(vec2(num(4)?, num(5)?)) } else { None };
                    steps.push_back((at, PenEvent::Move { pos: pos2(num(1)?, num(2)?), pressure, tilt, age: 0.0 }));
                }
                Some("line") => {
                    let (a, b) = (pos2(num(1)?, num(2)?), pos2(num(3)?, num(4)?));
                    let (p0, p1, ms) = (num(5)?, num(6)?, num(7)?);
                    // A report every 5 ms, as a 200 Hz tablet would.
                    let count = (ms / 5.0).ceil().max(1.0) as usize;
                    for i in 1..=count {
                        let f = i as f32 / count as f32;
                        at += f64::from(ms) / 1000.0 / count as f64;
                        steps.push_back((
                            at,
                            PenEvent::Move { pos: a + (b - a) * f, pressure: Some(p0 + (p1 - p0) * f), tilt: None, age: 0.0 },
                        ));
                    }
                }
                Some("button") => {
                    let pressed = match words.get(2) {
                        Some(&"down") => true,
                        Some(&"up") => false,
                        _ => return Err(bad()),
                    };
                    steps.push_back((at, PenEvent::Button { index: num(1)? as u8, pressed }));
                }
                Some(_) => return Err(bad()),
            }
        }
        Ok(Self { steps, started: None })
    }
}

impl Backend for SimBackend {
    fn name(&self) -> &'static str {
        "scripted pen"
    }

    fn drives_pointer(&self) -> bool {
        true
    }

    fn poll(&mut self, _: PointScale, out: &mut Vec<PenEvent>) {
        let now = self.started.get_or_insert_with(Instant::now).elapsed().as_secs_f64();
        let first = out.len();
        while self.steps.front().is_some_and(|(due, _)| *due <= now) {
            let (due, mut event) = self.steps.pop_front().unwrap();
            if let PenEvent::Move { age, .. } = &mut event {
                *age = due;
            }
            out.push(event);
        }
        // Ages count back from the newest report of the batch.
        let newest = out[first..].iter().rev().find_map(|e| if let PenEvent::Move { age, .. } = e { Some(*age) } else { None });
        for event in &mut out[first..] {
            if let (PenEvent::Move { age, .. }, Some(newest)) = (event, newest) {
                *age = (newest - *age).clamp(0.0, 0.25);
            }
        }
    }

    fn devices(&self) -> Vec<String> {
        vec!["Scripted pen (pen; pressure, tilt)".to_owned()]
    }

    fn poll_interval(&self, _: bool) -> Option<Duration> {
        Some(Duration::from_millis(6))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_play_back_in_order_and_on_time() {
        let mut sim =
            SimBackend::parse("in eraser\nmove 10 20 -\n# a comment\ndown\nline 10 20 30 20 0 1 10\nbutton 1 down\nup\nwait 60000\nout\n")
                .unwrap();
        let scale = PointScale { from_pixels: 1.0, from_logical: 1.0 };
        let mut out = Vec::new();
        sim.poll(scale, &mut out);
        // Everything before the glide is due at once.
        assert_eq!(out[0], PenEvent::In { eraser: true, tool: "Scripted pen".into() });
        assert_eq!(out[1], PenEvent::Move { pos: pos2(10.0, 20.0), pressure: None, tilt: None, age: 0.0 });
        assert_eq!(out[2], PenEvent::Down);
        std::thread::sleep(Duration::from_millis(30));
        sim.poll(scale, &mut out);
        assert_eq!(out.last(), Some(&PenEvent::Up));
        assert!(out.contains(&PenEvent::Button { index: 1, pressed: true }));
        let moves: Vec<_> =
            out.iter().filter_map(|e| if let PenEvent::Move { pos, pressure, .. } = e { Some((pos.x, *pressure)) } else { None }).collect();
        assert_eq!(moves.last(), Some(&(30.0, Some(1.0))));
        // The minute-long wait has not passed.
        assert!(!out.contains(&PenEvent::Out));
        assert!(SimBackend::parse("jump 1 2").is_err());
        assert!(SimBackend::parse("move 1").is_err());
    }
}
