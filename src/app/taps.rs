//! Taps with several fingers on a touch screen: two undo, three redo.

use super::{App, Cmd};
use crate::document::DocId;
use eframe::egui::{self, Event, Pos2, TouchId, TouchPhase};

/// How long the fingers may be down, in seconds, and how far each may move.
const SHORT: f64 = 0.35;
const STILL: f32 = 14.0;

/// What a tap asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tap {
    Undo,
    Redo,
}

/// The fingers on the screen, and what they have been up to since the first
/// of them came down.
pub struct Taps {
    /// Whether taps do anything.
    pub on: bool,
    fingers: Vec<(TouchId, Pos2)>,
    began: f64,
    most: usize,
    /// One moved or was lost: this is no tap any more.
    spoilt: bool,
    /// They came down on an image. That is for the image to say.
    pub on_image: bool,
    /// How many steps each image had when the first finger came down.
    steps: Vec<(DocId, usize)>,
}

impl Default for Taps {
    fn default() -> Self {
        Self { on: true, fingers: Vec::new(), began: 0.0, most: 0, spoilt: false, on_image: false, steps: Vec::new() }
    }
}

impl Taps {
    /// Follow the fingers through a frame's events. Says what was tapped, if
    /// that is now done.
    fn follow(&mut self, events: &[Event], now: f64) -> Option<Tap> {
        let mut done = None;
        for event in events {
            let Event::Touch { id, phase, pos, .. } = event else { continue };
            match phase {
                TouchPhase::Start => {
                    self.fingers.retain(|f| f.0 != *id);
                    if self.fingers.is_empty() {
                        *self = Self { on: self.on, began: now, ..Self::default() };
                    }
                    self.fingers.push((*id, *pos));
                    self.most = self.most.max(self.fingers.len());
                }
                TouchPhase::Move => {
                    self.spoilt |= self.fingers.iter().any(|f| f.0 == *id && f.1.distance(*pos) > STILL);
                }
                TouchPhase::End | TouchPhase::Cancel => {
                    self.spoilt |= *phase == TouchPhase::Cancel;
                    self.fingers.retain(|f| f.0 != *id);
                    if self.fingers.is_empty() && !self.spoilt && self.on_image && now - self.began <= SHORT {
                        done = match self.most {
                            2 => Some(Tap::Undo),
                            3 => Some(Tap::Redo),
                            _ => None,
                        };
                    }
                }
            }
        }
        done.filter(|_| self.on)
    }

    /// Whether a second finger has come down just after the first.
    fn joined(&self, before: usize, now: f64) -> bool {
        before < 2 && self.most >= 2 && now - self.began <= SHORT
    }
}

impl App {
    /// Undo and redo by taps. What the first finger did by itself before the
    /// next one came down, such as to select by colour, was not meant.
    pub(super) fn follow_taps(&mut self, ctx: &egui::Context) {
        let (events, now, any) = ctx.input(|i| (i.events.clone(), i.time, i.any_touches()));
        if !any && !events.iter().any(|e| matches!(e, Event::Touch { .. })) {
            self.taps.fingers.clear();
            return;
        }
        let (most, begins) = (self.taps.most, self.taps.fingers.is_empty());
        let tap = self.taps.follow(&events, now);
        if begins {
            self.taps.steps = self.docs.iter().map(|e| (e.doc.id, e.doc.steps_taken())).collect();
        } else if self.taps.on_image && self.taps.joined(most, now) {
            self.cancel_drag();
            for (id, steps) in std::mem::take(&mut self.taps.steps) {
                if let Some(di) = self.doc_index(id).filter(|di| self.docs[*di].doc.steps_taken() == steps + 1) {
                    self.docs[di].doc.revert_checkpoint();
                }
            }
        }
        match tap.filter(|_| !self.dialogs.any_open() && self.pending_close.is_none()) {
            Some(Tap::Undo) => self.cmds.push(Cmd::Undo),
            Some(Tap::Redo) => self.cmds.push(Cmd::Redo),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{TouchDeviceId, pos2};

    fn touch(id: u64, phase: TouchPhase, x: f32) -> Event {
        Event::Touch { device_id: TouchDeviceId(1), id: TouchId(id), phase, pos: pos2(x, 50.0), force: None }
    }

    /// Some fingers that come down one after the other, a little apart in
    /// time, move by so much and go up again after so long.
    fn tap(taps: &mut Taps, fingers: u64, by: f32, long: f64) -> Option<Tap> {
        for i in 0..fingers {
            let x = i as f32 * 60.0;
            assert_eq!(taps.follow(&[touch(i, TouchPhase::Start, x)], 5.0 + i as f64 * 0.02), None);
            taps.on_image = true;
            assert_eq!(taps.follow(&[touch(i, TouchPhase::Move, x + by)], 5.1), None);
        }
        let ends: Vec<Event> = (0..fingers).map(|i| touch(i, TouchPhase::End, i as f32 * 60.0 + by)).collect();
        assert_eq!(taps.follow(&ends[1..], 5.0 + long - 0.02), None);
        taps.follow(&ends[..1], 5.0 + long)
    }

    #[test]
    fn two_fingers_undo_and_three_redo() {
        let mut taps = Taps::default();
        assert_eq!(tap(&mut taps, 2, 3.0, 0.2), Some(Tap::Undo));
        assert_eq!(tap(&mut taps, 3, 3.0, 0.2), Some(Tap::Redo));
        assert_eq!(tap(&mut taps, 2, 0.0, 0.2), Some(Tap::Undo), "and again");
        for (fingers, by, long) in [(1, 0.0, 0.2), (4, 0.0, 0.2), (2, 40.0, 0.2), (2, 0.0, 0.6)] {
            assert_eq!(tap(&mut taps, fingers, by, long), None, "{fingers} by {by} for {long}");
        }
        taps.on = false;
        assert_eq!(tap(&mut taps, 2, 0.0, 0.2), None);
    }

    #[test]
    fn only_on_an_image_and_with_no_finger_lost() {
        let mut taps = Taps::default();
        let both = |phase| [touch(1, phase, 10.0), touch(2, phase, 80.0)];
        assert_eq!(taps.follow(&both(TouchPhase::Start), 1.0), None);
        assert!(taps.joined(0, 1.0) && !taps.joined(2, 1.0) && !taps.joined(0, 2.0));
        assert_eq!(taps.follow(&both(TouchPhase::End), 1.1), None, "on a panel");
        taps.follow(&both(TouchPhase::Start), 2.0);
        taps.on_image = true;
        assert_eq!(taps.follow(&[touch(1, TouchPhase::Cancel, 10.0), touch(2, TouchPhase::End, 80.0)], 2.1), None);
        // The system never said that a finger went up.
        taps.follow(&both(TouchPhase::Start)[..1], 3.0);
        taps.follow(&both(TouchPhase::Start), 4.0);
        taps.on_image = true;
        assert_eq!(taps.follow(&both(TouchPhase::End), 4.1), Some(Tap::Undo));
    }
}
