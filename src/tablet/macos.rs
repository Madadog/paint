//! Pens on macOS, read from AppKit's own events.
//!
//! AppKit tells of a pen inside the mouse events it already sends: one whose
//! subtype is "tablet point" carries pressure and tilt, and proximity events
//! say when a pen comes and goes and which end of it is in use. winit passes
//! on the mouse part and drops the rest, so a local event monitor reads each
//! event on its way there. The pointer stays winit's to move; this adds what
//! it leaves out.
//!
//! What the events mean is worked out by [`Reader`], which knows nothing of
//! AppKit and is tested wherever the tests run. The part that talks to
//! AppKit is built only on macOS.

use super::{PenEvent, PointScale};
use eframe::egui::{Pos2, Vec2, pos2, vec2};

#[cfg(target_os = "macos")]
pub use appkit::MacBackend;

/// What the tip was doing in a mouse event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tip {
    /// The left button went down: the tip touched.
    Lands,
    /// The left button came up.
    Lifts,
    /// Moving with the left button down.
    Drags,
    /// Moving with no button down.
    Hovers,
    /// Moving with another button down, which says nothing of the tip.
    Passes,
}

/// What one AppKit event said, in plain numbers.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Note {
    /// A pen came near the tablet, or left it.
    Near { entering: bool, eraser: bool },
    /// A mouse event that a pen made. `pos` is in the view's points from
    /// its top left corner, `tilt` as AppKit gives it, `time` in seconds.
    Point { tip: Tip, pos: [f64; 2], pressure: f32, tilt: [f64; 2], time: f64 },
    /// The pen pressed harder or leant another way without moving.
    Still { pressure: f32, tilt: [f64; 2], time: f64 },
    /// A mouse event that no pen made.
    Mouse { tip: Tip },
}

impl Note {
    fn time(&self) -> Option<f64> {
        match self {
            Note::Point { time, .. } | Note::Still { time, .. } => Some(*time),
            Note::Near { .. } | Note::Mouse { .. } => None,
        }
    }
}

/// AppKit's tilt, −1 to 1 each way with up the screen positive, as a lean
/// vector: the sine of the angle each way, with down the screen positive.
fn lean(tilt: [f64; 2]) -> Vec2 {
    // Full tilt is 60° on the tablets there are.
    let part = |t: f64| (t.clamp(-1.0, 1.0) * 60.0).to_radians().sin() as f32;
    vec2(part(tilt[0]), -part(tilt[1]))
}

/// Turns what AppKit said into what the pen did.
#[derive(Debug, Default)]
struct Reader {
    near: bool,
    down: bool,
    eraser: bool,
    /// Where the pen last was, in egui points.
    pos: Option<Pos2>,
    /// Which ends of a pen have shown themselves: the tip, the eraser.
    seen: [bool; 2],
}

impl Reader {
    fn read(&mut self, notes: &[Note], scale: PointScale, out: &mut Vec<PenEvent>) {
        let newest = notes.iter().filter_map(Note::time).fold(f64::MIN, f64::max);
        for note in notes {
            match *note {
                Note::Near { entering: true, eraser } => {
                    self.eraser = eraser;
                    out.push(self.arrive());
                }
                Note::Near { entering: false, .. } => {
                    if self.near || self.down {
                        out.push(PenEvent::Out);
                    }
                    self.near = false;
                    self.down = false;
                }
                Note::Point { tip, pos, pressure, tilt, time } => {
                    if !self.near {
                        // It came near while another program had it, and nobody said.
                        out.push(self.arrive());
                    }
                    let pos = pos2(pos[0] as f32 * scale.from_logical, pos[1] as f32 * scale.from_logical);
                    self.pos = Some(pos);
                    let (tilt, age) = (Some(lean(tilt)), (newest - time).max(0.0));
                    match tip {
                        Tip::Lands | Tip::Drags => {
                            out.push(PenEvent::Move { pos, pressure: Some(pressure), tilt, age });
                            // A drag whose landing went unheard still has the tip down.
                            if !std::mem::replace(&mut self.down, true) {
                                out.push(PenEvent::Down);
                            }
                        }
                        Tip::Lifts => self.lift(out),
                        Tip::Hovers => {
                            // No button is down, so the tip is up, heard or not.
                            self.lift(out);
                            out.push(PenEvent::Move { pos, pressure: Some(0.0), tilt, age });
                        }
                        Tip::Passes => out.push(PenEvent::Move { pos, pressure: None, tilt, age }),
                    }
                }
                Note::Still { pressure, tilt, time } => {
                    if let (true, Some(pos)) = (self.near, self.pos) {
                        let age = (newest - time).max(0.0);
                        out.push(PenEvent::Move { pos, pressure: self.down.then_some(pressure), tilt: Some(lean(tilt)), age });
                    }
                }
                // The end of a stroke the pen began, told as a plain mouse's.
                Note::Mouse { tip: Tip::Lifts } => self.lift(out),
                Note::Mouse { .. } => {}
            }
        }
    }

    fn arrive(&mut self) -> PenEvent {
        self.near = true;
        self.seen[self.eraser as usize] = true;
        PenEvent::In { eraser: self.eraser, tool: if self.eraser { "Eraser" } else { "Pen" }.to_owned() }
    }

    fn lift(&mut self, out: &mut Vec<PenEvent>) {
        if std::mem::take(&mut self.down) {
            out.push(PenEvent::Up);
        }
    }

    /// AppKit lists no tablets; these are the pens that have come near.
    fn devices(&self) -> Vec<String> {
        let names = ["Pen", "Eraser end of the pen"];
        names.iter().zip(self.seen).filter(|(_, seen)| *seen).map(|(name, _)| (*name).to_owned()).collect()
    }
}

#[cfg(target_os = "macos")]
mod appkit {
    use super::{Note, Reader, Tip};
    use crate::tablet::{Backend, Bell, PenEvent, PointScale};
    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{NSEvent, NSEventMask, NSEventSubtype, NSEventType, NSPointingDeviceType, NSView};
    use objc2_foundation::MainThreadMarker;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::cell::{Cell, RefCell};
    use std::ptr::NonNull;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::time::Duration;

    pub struct MacBackend {
        /// What the monitor has heard since the last poll.
        heard: Rc<RefCell<Vec<Note>>>,
        batch: Vec<Note>,
        reader: Reader,
        /// AppKit's handle on the monitor, for taking it out again.
        monitor: Retained<AnyObject>,
    }

    impl MacBackend {
        pub fn new(cc: &eframe::CreationContext<'_>, bell: &Arc<Bell>) -> Result<Self, String> {
            if MainThreadMarker::new().is_none() {
                return Err("not on the main thread".to_owned());
            }
            let handle = cc.window_handle().map_err(|e| e.to_string())?;
            let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
                return Err("the window is not AppKit's".to_owned());
            };
            // SAFETY: the handle is the content view of eframe's window,
            // alive as long as the window is, and this is the main thread,
            // where views may be used.
            let view: Retained<NSView> = unsafe { Retained::retain(handle.ns_view.as_ptr().cast()) }.ok_or("the window has no view")?;
            let window = view.window().ok_or("the view is in no window")?;
            // SAFETY: a plain property of a live window.
            let window = unsafe { window.windowNumber() };

            let heard = Rc::new(RefCell::new(Vec::new()));
            let (queue, bell) = (heard.clone(), bell.clone());
            // Whether every report is being asked for, not the latest of several.
            let every = Cell::new(false);
            let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
                // SAFETY: AppKit lends the monitor a live event for the length of the call.
                if let Some(note) = unsafe { note(event.as_ref(), &view, window) } {
                    let pen = match note {
                        Note::Near { entering, .. } => {
                            // Nothing else tells egui of a pen coming or going.
                            bell.ring();
                            Some(entering)
                        }
                        Note::Point { .. } => Some(true),
                        Note::Still { .. } | Note::Mouse { .. } => None,
                    };
                    // A pen's reports are all wanted; a mouse's may be merged as ever.
                    if let Some(pen) = pen
                        && every.replace(pen) != pen
                    {
                        // SAFETY: a setting of the application's, changed on the main thread.
                        unsafe { NSEvent::setMouseCoalescingEnabled(!pen) };
                    }
                    if let Ok(mut queue) = queue.try_borrow_mut() {
                        queue.push(note);
                    }
                }
                event.as_ptr()
            });
            let mask = NSEventMask::LeftMouseDown
                | NSEventMask::LeftMouseUp
                | NSEventMask::LeftMouseDragged
                | NSEventMask::MouseMoved
                | NSEventMask::RightMouseDragged
                | NSEventMask::OtherMouseDragged
                | NSEventMask::TabletPoint
                | NSEventMask::TabletProximity;
            // SAFETY: the block gives back the event it was handed, and is
            // only ever called on the main thread, where its captures live.
            let monitor = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) }
                .ok_or("AppKit would not let its events be watched")?;
            Ok(Self { heard, batch: Vec::new(), reader: Reader::default(), monitor })
        }
    }

    impl Drop for MacBackend {
        fn drop(&mut self) {
            // SAFETY: the monitor is the one AppKit gave out, removed once,
            // on the main thread, which is where the back-end lives and dies.
            unsafe {
                NSEvent::removeMonitor(&self.monitor);
                NSEvent::setMouseCoalescingEnabled(true);
            }
        }
    }

    /// What an event says of a pen, if anything.
    ///
    /// # Safety
    /// Main thread only, with a live event and the view of the window
    /// numbered `window`.
    unsafe fn note(event: &NSEvent, view: &NSView, window: isize) -> Option<Note> {
        // SAFETY (all of it): AppKit raises an exception when an event is
        // asked for something its kind does not carry, so each question
        // below is put only to the kinds that do.
        unsafe {
            let near = |event: &NSEvent| Note::Near {
                entering: event.isEnteringProximity(),
                eraser: event.pointingDeviceType() == NSPointingDeviceType::Eraser,
            };
            let tilt = |event: &NSEvent| {
                let tilt = event.tilt();
                [tilt.x, tilt.y]
            };
            let tip = match event.r#type() {
                NSEventType::TabletProximity => return Some(near(event)),
                NSEventType::TabletPoint => {
                    return Some(Note::Still { pressure: event.pressure(), tilt: tilt(event), time: event.timestamp() });
                }
                NSEventType::LeftMouseDown => Tip::Lands,
                NSEventType::LeftMouseUp => Tip::Lifts,
                NSEventType::LeftMouseDragged => Tip::Drags,
                NSEventType::MouseMoved => Tip::Hovers,
                NSEventType::RightMouseDragged | NSEventType::OtherMouseDragged => Tip::Passes,
                _ => return None,
            };
            // The rest are mouse events, which have a subtype and a place.
            let subtype = event.subtype();
            if subtype == NSEventSubtype::TabletProximity {
                return Some(near(event));
            }
            if event.windowNumber() != window {
                // A file dialog's, say.
                return None;
            }
            if subtype != NSEventSubtype::TabletPoint {
                // Of a mouse, only the lifting of its button matters here.
                return (tip == Tip::Lifts).then_some(Note::Mouse { tip });
            }
            let at = view.convertPoint_fromView(event.locationInWindow(), None);
            let y = if view.isFlipped() { at.y } else { view.bounds().size.height - at.y };
            Some(Note::Point { tip, pos: [at.x, y], pressure: event.pressure(), tilt: tilt(event), time: event.timestamp() })
        }
    }

    impl Backend for MacBackend {
        fn name(&self) -> &'static str {
            "macOS tablet events"
        }

        fn drives_pointer(&self) -> bool {
            // winit moves the pointer and presses its buttons, barrel buttons included.
            false
        }

        fn poll(&mut self, scale: PointScale, out: &mut Vec<PenEvent>) {
            self.batch.clear();
            if let Ok(mut heard) = self.heard.try_borrow_mut() {
                self.batch.append(&mut heard);
            }
            self.reader.read(&self.batch, scale, out);
        }

        fn devices(&self) -> Vec<String> {
            self.reader.devices()
        }

        fn poll_interval(&self, _pen_near: bool) -> Option<Duration> {
            // Every pen event but coming and going is a mouse event too,
            // which wakes the window; the monitor asks for the other two.
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCALE: PointScale = PointScale { from_pixels: 0.5, from_logical: 1.0 };

    fn point(tip: Tip, x: f64, pressure: f32, time: f64) -> Note {
        Note::Point { tip, pos: [x, 20.0], pressure, tilt: [0.0, 0.0], time }
    }

    fn read(reader: &mut Reader, notes: &[Note]) -> Vec<PenEvent> {
        let mut out = Vec::new();
        reader.read(notes, SCALE, &mut out);
        out
    }

    /// The events, less where and how hard: `m` for a move, and the rest by name.
    fn outline(events: &[PenEvent]) -> String {
        let name = |e: &PenEvent| match e {
            PenEvent::In { eraser: false, .. } => "in",
            PenEvent::In { eraser: true, .. } => "in-eraser",
            PenEvent::Out => "out",
            PenEvent::Down => "down",
            PenEvent::Up => "up",
            PenEvent::Move { .. } => "m",
            PenEvent::Button { .. } => "button",
        };
        events.iter().map(name).collect::<Vec<_>>().join(" ")
    }

    fn pressures(events: &[PenEvent]) -> Vec<Option<f32>> {
        events.iter().filter_map(|e| if let PenEvent::Move { pressure, .. } = e { Some(*pressure) } else { None }).collect()
    }

    #[test]
    fn a_stroke_is_read_out_of_mouse_events() {
        let mut reader = Reader::default();
        let events = read(
            &mut reader,
            &[
                Note::Near { entering: true, eraser: false },
                point(Tip::Hovers, 10.0, 0.3, 1.00),
                point(Tip::Lands, 10.0, 0.2, 1.01),
                point(Tip::Drags, 14.0, 0.6, 1.02),
                point(Tip::Drags, 18.0, 0.9, 1.03),
                point(Tip::Lifts, 18.0, 0.0, 1.04),
                Note::Near { entering: false, eraser: false },
            ],
        );
        assert_eq!(outline(&events), "in m m down m m up out");
        // Hovering weighs nothing, whatever the event claims.
        assert_eq!(pressures(&events), [Some(0.0), Some(0.2), Some(0.6), Some(0.9)]);
        // Each move knows how long before the newest it happened.
        let ages: Vec<f64> = events.iter().filter_map(|e| if let PenEvent::Move { age, .. } = e { Some(*age) } else { None }).collect();
        for (age, expected) in ages.iter().zip([0.04, 0.03, 0.02, 0.01]) {
            assert!((age - expected).abs() < 1e-9, "{ages:?}");
        }
        assert_eq!(reader.devices(), ["Pen"]);
        assert!(!reader.near && !reader.down);
    }

    #[test]
    fn places_are_in_points_of_the_interface() {
        // The interface zoomed to 125 %: a logical point is 0.8 of egui's.
        let scale = PointScale { from_pixels: 0.4, from_logical: 0.8 };
        let mut out = Vec::new();
        Reader::default().read(&[point(Tip::Hovers, 100.0, 0.0, 0.0)], scale, &mut out);
        let PenEvent::Move { pos, .. } = out[1] else { panic!("{out:?}") };
        assert_eq!(pos, pos2(80.0, 16.0));
    }

    #[test]
    fn the_eraser_end_is_known_by_its_arrival() {
        let mut reader = Reader::default();
        let events = read(&mut reader, &[Note::Near { entering: true, eraser: true }, point(Tip::Lands, 5.0, 0.5, 0.0)]);
        assert_eq!(outline(&events), "in-eraser m down");
        // Turned over without leaving: the tip arrives while the eraser's stroke is still down.
        let events = read(&mut reader, &[Note::Near { entering: false, eraser: true }, Note::Near { entering: true, eraser: false }]);
        assert_eq!(outline(&events), "out in");
        assert_eq!(reader.devices(), ["Pen", "Eraser end of the pen"]);
    }

    #[test]
    fn a_pen_that_was_near_all_along_is_taken_up() {
        // No word of its coming, and the first heard of it is mid-drag.
        let mut reader = Reader::default();
        let events = read(&mut reader, &[point(Tip::Drags, 5.0, 0.4, 0.0), point(Tip::Drags, 6.0, 0.5, 0.01)]);
        assert_eq!(outline(&events), "in m down m");
        assert_eq!(pressures(&events), [Some(0.4), Some(0.5)]);
    }

    #[test]
    fn a_lift_is_heard_however_it_is_told() {
        // As a plain mouse's button coming up.
        let mut reader = Reader::default();
        let events = read(&mut reader, &[point(Tip::Lands, 5.0, 0.4, 0.0), Note::Mouse { tip: Tip::Lifts }]);
        assert_eq!(outline(&events), "in m down up");
        // Or not at all: moving with no button down is word enough.
        let events = read(&mut reader, &[point(Tip::Lands, 5.0, 0.4, 0.0), point(Tip::Hovers, 9.0, 0.4, 0.01)]);
        assert_eq!(outline(&events), "m down up m");
        // A mouse on its own is none of the pen's business.
        let mut reader = Reader::default();
        assert!(read(&mut reader, &[Note::Mouse { tip: Tip::Lands }, Note::Mouse { tip: Tip::Lifts }]).is_empty());
        // Nor is the pen leaving twice.
        assert!(read(&mut reader, &[Note::Near { entering: false, eraser: false }]).is_empty());
    }

    #[test]
    fn pressing_harder_without_moving_is_felt() {
        let mut reader = Reader::default();
        let still = |pressure| Note::Still { pressure, tilt: [0.5, 0.0], time: 0.0 };
        // Not before the pen is anywhere.
        assert!(read(&mut reader, &[still(0.5)]).is_empty());
        let events = read(&mut reader, &[point(Tip::Lands, 5.0, 0.2, 0.0), still(0.8)]);
        assert_eq!(pressures(&events), [Some(0.2), Some(0.8)]);
        let PenEvent::Move { pos, tilt, .. } = events[3] else { panic!("{events:?}") };
        assert_eq!(pos, pos2(5.0, 20.0));
        assert!((tilt.unwrap().x - 0.5).abs() < 1e-6);
        // Above the tablet it leans, and weighs nothing that the brush should hear of.
        let events = read(&mut reader, &[point(Tip::Lifts, 5.0, 0.0, 0.0), still(0.3)]);
        assert_eq!(pressures(&events), [None]);
        // Dragging with a barrel button says where, not how hard.
        let events = read(&mut reader, &[point(Tip::Passes, 7.0, 1.0, 0.0)]);
        assert_eq!(pressures(&events), [None]);
        assert!(!reader.down);
    }

    #[test]
    fn tilt_is_a_lean_down_the_screen() {
        assert_eq!(lean([0.0, 0.0]), vec2(0.0, 0.0));
        let full = 60f32.to_radians().sin();
        // To the right is to the right; AppKit's up is the screen's minus.
        assert!((lean([1.0, 0.0]).x - full).abs() < 1e-6);
        assert!((lean([0.0, 1.0]).y + full).abs() < 1e-6);
        assert!((lean([-0.5, -0.5]) - vec2(-0.5, 0.5)).length() < 1e-6);
        // Out-of-range numbers do not lean past flat.
        assert!((lean([7.0, 0.0]).x - full).abs() < 1e-6);
    }
}
