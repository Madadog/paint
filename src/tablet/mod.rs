//! Pen tablet input.
//!
//! winit (and therefore egui) only reports pen pressure on a few platforms,
//! so pens are read through platform back-ends alongside egui's own input:
//!
//! * **Wayland** – `tablet-unstable-v2` via `octotablet`. The compositor
//!   sends pen input *only* through this protocol, so the back-end also
//!   feeds pointer events into egui to let the pen operate the interface.
//! * **X11** – XInput2 on a second connection ([`x11`]). winit already moves
//!   the pointer; this adds pressure, tilt and sub-pixel positions.
//! * **Windows** – Windows Ink (`RealTimeStylus`) via `octotablet`.
//! * **macOS** – the tablet data AppKit puts in its mouse events
//!   ([`macos`]). winit moves the pointer here too.
//! * **Anywhere else** – pressure from egui touch events when the platform
//!   provides it, otherwise the pen acts as a mouse.

#[cfg(any(
    target_os = "windows",
    all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android", target_family = "wasm")))
))]
mod octo;
// What its events mean is tested everywhere; only macOS builds the rest.
#[cfg(any(target_os = "macos", test))]
mod macos;
#[cfg(feature = "sim-pen")]
mod sim;
#[cfg(all(test, unix, not(any(target_os = "macos", target_os = "ios", target_os = "android", target_family = "wasm"))))]
mod wayland_tests;
#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android", target_family = "wasm"))))]
mod x11;

use eframe::egui::{self, Pos2, Vec2};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Conversion factors from back-end coordinates to egui points.
// Which of these a build reads depends on the platform's back-end.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub struct PointScale {
    /// Physical pixels → points.
    pub from_pixels: f32,
    /// OS logical pixels → points.
    pub from_logical: f32,
}

// Built by the platform back-ends; a platform without one builds none.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
pub enum PenEvent {
    /// The pen came into range of the tablet.
    In { eraser: bool, tool: String },
    /// The pen left the tablet's range.
    Out,
    /// The tip touched the surface.
    Down,
    /// The tip lifted.
    Up,
    Move {
        /// Window position in egui points.
        pos: Pos2,
        /// `0..=1`, if the report included it.
        pressure: Option<f32>,
        /// Lean vector in the tablet plane (see `RawSample::tilt`).
        tilt: Option<Vec2>,
        /// How long before the newest event of this batch it happened, seconds.
        age: f64,
    },
    /// A barrel button. `index` 0 is the first (lower) button.
    Button { index: u8, pressed: bool },
}

/// What a back-end rings when the pen has done something, from whatever
/// thread it hears of it, so that a frame comes round to ask it.
pub struct Bell {
    ctx: egui::Context,
    /// Rung since the back-end was last asked.
    rung: AtomicBool,
}

impl Bell {
    fn new(ctx: &egui::Context) -> Arc<Self> {
        Arc::new(Self { ctx: ctx.clone(), rung: AtomicBool::new(false) })
    }

    // A platform without a back-end never does.
    #[allow(dead_code)]
    pub fn ring(&self) {
        self.rung.store(true, Ordering::SeqCst);
        self.ctx.request_repaint();
    }
}

pub trait Backend {
    fn name(&self) -> &'static str;
    /// True if the windowing layer delivers no pointer events for the pen,
    /// so they must be synthesised for egui.
    fn drives_pointer(&self) -> bool;
    fn poll(&mut self, scale: PointScale, out: &mut Vec<PenEvent>);
    /// Human-readable list of detected devices.
    fn devices(&self) -> Vec<String>;
    /// How long to wait before asking again if nothing else wakes the
    /// interface; `None` if the bell is enough.
    fn poll_interval(&self, pen_near: bool) -> Option<Duration>;
}

/// Which pen back-end to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendChoice {
    /// The best one for the current session.
    Auto,
    /// No back-end: rely on egui's own events only.
    Off,
}

/// Maps raw pen pressure to the pressure brushes see.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct PressureCurve {
    /// Raw pressure at or below this is zero (ignores a resting hand's weight).
    pub min: f32,
    /// Raw pressure at or above this is full (for light-handed users).
    pub max: f32,
    /// Below 1 makes light touches count for more; above 1 needs a firmer hand.
    pub gamma: f32,
}

impl Default for PressureCurve {
    fn default() -> Self {
        Self { min: 0.0, max: 1.0, gamma: 1.0 }
    }
}

impl PressureCurve {
    pub fn apply(&self, raw: f32) -> f32 {
        let span = (self.max - self.min).max(1e-3);
        ((raw - self.min) / span).clamp(0.0, 1.0).powf(self.gamma.clamp(0.1, 10.0))
    }
}

/// A point of pen contact, in egui points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PenSample {
    pub pos: Pos2,
    /// Already passed through the pressure curve.
    pub pressure: f32,
    pub tilt: Vec2,
    /// On egui's input clock (`InputState::time`).
    pub time: f64,
    /// Which touch of the pen this belongs to: goes up by one each time the
    /// tip lands, so samples of separate strokes can be told apart.
    pub contact: u32,
}

#[derive(Clone, Debug, Default)]
pub struct PenState {
    pub in_range: bool,
    pub down: bool,
    pub eraser: bool,
    pub tool: String,
    pub pos: Pos2,
    /// Raw, before the pressure curve.
    pub raw_pressure: f32,
    pub tilt: Vec2,
    /// egui time of the last event from the pen.
    pub last_seen: f64,
    /// Whether the device has ever reported pressure.
    pub has_pressure: bool,
    pub has_tilt: bool,
}

/// What pen barrel buttons do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PenButtonAction {
    Pan,
    RightClick,
    /// The pop-up with brushes and colours.
    Wheel,
    Nothing,
}

impl PenButtonAction {
    pub const ALL: [PenButtonAction; 4] =
        [PenButtonAction::Pan, PenButtonAction::RightClick, PenButtonAction::Wheel, PenButtonAction::Nothing];

    pub fn name(self) -> &'static str {
        match self {
            PenButtonAction::Pan => "Pan (middle button)",
            PenButtonAction::RightClick => "Pick colour (right button)",
            PenButtonAction::Wheel => "Brushes and colours",
            PenButtonAction::Nothing => "Nothing",
        }
    }

    fn pointer_button(self) -> Option<egui::PointerButton> {
        match self {
            PenButtonAction::Pan => Some(egui::PointerButton::Middle),
            PenButtonAction::RightClick => Some(egui::PointerButton::Secondary),
            PenButtonAction::Wheel | PenButtonAction::Nothing => None,
        }
    }
}

pub struct Tablet {
    bell: Arc<Bell>,
    backend: Option<Box<dyn Backend>>,
    /// Why no back-end is running, if none is.
    pub status: String,
    pub pen: PenState,
    pub curve: PressureCurve,
    pub buttons: [PenButtonAction; 2],
    /// A button that opens the pop-up has been pressed.
    pub wheel_asked: bool,
    /// Contact samples that arrived this frame, oldest first.
    pub frame_samples: Vec<PenSample>,
    /// Recent raw pressure readings, for the diagnostics graph.
    pub history: VecDeque<f32>,
    pub event_count: u64,
    contact: u32,
    scratch: Vec<PenEvent>,
    /// When the back-end next wants polling, if nothing else wakes the UI.
    wake_after: Option<Duration>,
}

const HISTORY_LEN: usize = 240;

impl Tablet {
    pub fn new(cc: &eframe::CreationContext<'_>, choice: BackendChoice) -> Self {
        let bell = Bell::new(&cc.egui_ctx);
        let (backend, status) = match choice {
            BackendChoice::Off => (None, "disabled on the command line".to_owned()),
            BackendChoice::Auto => create_backend(cc, &bell),
        };
        if let Some(b) = &backend {
            log::info!("tablet back-end: {}", b.name());
        } else {
            log::info!("no tablet back-end: {status}");
        }
        Self {
            bell,
            backend,
            status,
            pen: PenState::default(),
            curve: PressureCurve::default(),
            buttons: [PenButtonAction::Pan, PenButtonAction::RightClick],
            wheel_asked: false,
            frame_samples: Vec::new(),
            history: VecDeque::with_capacity(HISTORY_LEN),
            event_count: 0,
            contact: 0,
            scratch: Vec::new(),
            wake_after: None,
        }
    }

    /// A tablet with no back-end (tests, unsupported platforms).
    #[cfg(test)]
    pub fn disabled() -> Self {
        Self {
            bell: Bell::new(&egui::Context::default()),
            backend: None,
            status: "not available".to_owned(),
            pen: PenState::default(),
            curve: PressureCurve::default(),
            buttons: [PenButtonAction::Pan, PenButtonAction::RightClick],
            wheel_asked: false,
            frame_samples: Vec::new(),
            history: VecDeque::new(),
            event_count: 0,
            contact: 0,
            scratch: Vec::new(),
            wake_after: None,
        }
    }

    pub fn backend_name(&self) -> Option<&'static str> {
        self.backend.as_ref().map(|b| b.name())
    }

    pub fn devices(&self) -> Vec<String> {
        self.backend.as_ref().map(|b| b.devices()).unwrap_or_default()
    }

    /// Whether the back-end is what moves egui's pointer for the pen.
    pub fn drives_pointer(&self) -> bool {
        self.backend.as_ref().is_some_and(|b| b.drives_pointer())
    }

    /// True while a pen is the device in use, so strokes should be built
    /// from [`Self::frame_samples`] rather than from mouse events.
    pub fn pen_in_use(&self, now: f64) -> bool {
        self.backend.is_some() && (self.pen.in_range || self.pen.down) && now - self.pen.last_seen < 0.5
    }

    /// Drop the back-end before the window goes away.
    pub fn shutdown(&mut self) {
        self.backend = None;
    }

    /// Collect pen events for this frame and, where needed, turn them into
    /// egui pointer events. Call from `App::raw_input_hook`.
    pub fn pump(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.frame_samples.clear();
        self.wake_after = None;
        let Some(backend) = self.backend.as_mut() else { return };
        let ppp = ctx.pixels_per_point();
        let native = ctx.native_pixels_per_point().unwrap_or(ppp);
        let scale = PointScale { from_pixels: 1.0 / ppp, from_logical: native / ppp };
        let now = raw.time.unwrap_or(0.0);

        self.scratch.clear();
        // Before asking: what comes in while it answers may have been missed.
        self.bell.rung.store(false, Ordering::SeqCst);
        backend.poll(scale, &mut self.scratch);
        let drives = backend.drives_pointer();
        // Modifier state as of this frame: last frame's, plus any change queued now.
        let modifiers = raw
            .events
            .iter()
            .rev()
            .find_map(|e| if let egui::Event::ModifiersChanged(m) = e { Some(*m) } else { None })
            .unwrap_or_else(|| ctx.input(|i| i.modifiers));

        for ev in self.scratch.drain(..) {
            self.event_count += 1;
            self.pen.last_seen = now;
            // `RUST_LOG=specks=debug` shows what the pen is saying, less the stream of positions.
            if !matches!(ev, PenEvent::Move { .. }) {
                log::debug!("pen: {ev:?} at {:?}", self.pen.pos);
            }
            match ev {
                PenEvent::In { eraser, tool } => {
                    self.pen.in_range = true;
                    self.pen.eraser = eraser;
                    self.pen.tool = tool;
                }
                PenEvent::Out => {
                    self.pen.in_range = false;
                    if self.pen.down {
                        self.pen.down = false;
                        if drives {
                            raw.events.push(pointer_button(self.pen.pos, egui::PointerButton::Primary, false, modifiers));
                        }
                    }
                    if drives {
                        raw.events.push(egui::Event::PointerGone);
                    }
                }
                PenEvent::Down => {
                    self.pen.in_range = true;
                    self.pen.down = true;
                    self.contact = self.contact.wrapping_add(1);
                    if drives {
                        raw.events.push(egui::Event::PointerMoved(self.pen.pos));
                        raw.events.push(pointer_button(self.pen.pos, egui::PointerButton::Primary, true, modifiers));
                    }
                    // A pen that reports no pressure paints at full strength.
                    let raw_pressure = if self.pen.has_pressure { self.pen.raw_pressure } else { 1.0 };
                    self.frame_samples.push(PenSample {
                        pos: self.pen.pos,
                        pressure: self.curve.apply(raw_pressure),
                        tilt: self.pen.tilt,
                        time: now,
                        contact: self.contact,
                    });
                }
                PenEvent::Up => {
                    self.pen.down = false;
                    self.pen.raw_pressure = 0.0;
                    if drives {
                        raw.events.push(pointer_button(self.pen.pos, egui::PointerButton::Primary, false, modifiers));
                    }
                }
                PenEvent::Move { pos, pressure, tilt, age } => {
                    self.pen.in_range = true;
                    self.pen.pos = pos;
                    if let Some(p) = pressure {
                        self.pen.raw_pressure = p.clamp(0.0, 1.0);
                        self.pen.has_pressure = true;
                    }
                    if let Some(t) = tilt {
                        self.pen.tilt = t;
                        self.pen.has_tilt = true;
                    }
                    if self.history.len() == HISTORY_LEN {
                        self.history.pop_front();
                    }
                    self.history.push_back(if self.pen.down { self.pen.raw_pressure } else { 0.0 });
                    if drives {
                        raw.events.push(egui::Event::PointerMoved(pos));
                    }
                    if self.pen.down {
                        // A pen that reports no pressure paints at full strength.
                        let raw_pressure = if self.pen.has_pressure { self.pen.raw_pressure } else { 1.0 };
                        self.frame_samples.push(PenSample {
                            pos,
                            pressure: self.curve.apply(raw_pressure),
                            tilt: self.pen.tilt,
                            time: now - age,
                            contact: self.contact,
                        });
                    }
                }
                PenEvent::Button { index, pressed } => {
                    let action = self.buttons[(index as usize).min(1)];
                    self.wheel_asked |= drives && pressed && action == PenButtonAction::Wheel;
                    if let (true, Some(button)) = (drives, action.pointer_button()) {
                        raw.events.push(pointer_button(self.pen.pos, button, pressed, modifiers));
                    }
                }
            }
        }

        // A pen that silently disappears: where the windowing layer moves
        // the pointer, the back-end may never hear of the pen leaving. (Where
        // the back-end is the only source, it is told, and a pen held still
        // above the tablet is quiet but not gone.)
        if !drives && self.pen.in_range && !self.pen.down && now - self.pen.last_seen > 1.0 {
            self.pen.in_range = false;
        }

        self.wake_after = self.backend.as_ref().and_then(|b| b.poll_interval(self.pen.in_range || self.pen.down));
    }

    /// Have another frame if there is news already, or after a while for a
    /// back-end that has to be polled. Call during the frame, every frame: a repaint asked for from
    /// `raw_input_hook`, before the frame has begun, can be lost (egui
    /// forgets it when the frame starts unless eframe has acted on it by
    /// then, which it does not if the frame before asked for a repaint too
    /// or this one takes two passes) — and with it all later polls.
    pub fn keep_polling(&self, ctx: &egui::Context) {
        if self.bell.rung.load(Ordering::SeqCst) {
            ctx.request_repaint();
        } else if let Some(interval) = self.wake_after {
            ctx.request_repaint_after(interval);
        }
    }
}

fn pointer_button(pos: Pos2, button: egui::PointerButton, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::PointerButton { pos, button, pressed, modifiers }
}

#[allow(unused_variables)]
fn create_backend(cc: &eframe::CreationContext<'_>, bell: &Arc<Bell>) -> (Option<Box<dyn Backend>>, String) {
    #[allow(unused_imports)]
    use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
    #[cfg(feature = "sim-pen")]
    if let Some(sim) = sim::SimBackend::from_env() {
        return match sim {
            Ok(b) => (Some(Box::new(b)), String::new()),
            Err(e) => (None, format!("pen script: {e}")),
        };
    }
    let display = match cc.display_handle() {
        Ok(h) => h.as_raw(),
        Err(e) => return (None, format!("no display handle: {e}")),
    };
    match display {
        #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android", target_family = "wasm"))))]
        RawDisplayHandle::Wayland(_) => match octo::OctoBackend::new(cc, true, bell) {
            Ok(b) => (Some(Box::new(b)), String::new()),
            Err(e) => (None, format!("Wayland tablet protocol unavailable: {e}")),
        },
        #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android", target_family = "wasm"))))]
        RawDisplayHandle::Xlib(_) | RawDisplayHandle::Xcb(_) => match x11::X11Backend::new(cc, bell) {
            Ok(b) => (Some(Box::new(b)), String::new()),
            Err(e) => (None, format!("XInput2 unavailable: {e}")),
        },
        #[cfg(target_os = "windows")]
        RawDisplayHandle::Windows(_) => match octo::OctoBackend::new(cc, false, bell) {
            Ok(b) => (Some(Box::new(b)), String::new()),
            Err(e) => (None, format!("Windows Ink unavailable: {e}")),
        },
        #[cfg(target_os = "macos")]
        RawDisplayHandle::AppKit(_) => match macos::MacBackend::new(cc, bell) {
            Ok(b) => (Some(Box::new(b)), String::new()),
            Err(e) => (None, format!("macOS tablet events unavailable: {e}")),
        },
        _ => (None, "no pen back-end for this platform; pressure is used if the system reports it as touch force".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressure_curve_maps_range_and_gamma() {
        let c = PressureCurve::default();
        assert_eq!(c.apply(0.0), 0.0);
        assert_eq!(c.apply(1.0), 1.0);
        assert!((c.apply(0.5) - 0.5).abs() < 1e-6);
        let c = PressureCurve { min: 0.2, max: 0.8, gamma: 1.0 };
        assert_eq!(c.apply(0.1), 0.0);
        assert_eq!(c.apply(0.9), 1.0);
        assert!((c.apply(0.5) - 0.5).abs() < 1e-6);
        let soft = PressureCurve { gamma: 0.5, ..Default::default() };
        let firm = PressureCurve { gamma: 2.0, ..Default::default() };
        assert!(soft.apply(0.25) > 0.25 && firm.apply(0.25) < 0.25);
        // Degenerate range does not divide by zero.
        assert!(PressureCurve { min: 0.5, max: 0.5, gamma: 1.0 }.apply(0.7).is_finite());
    }

    /// A scripted back-end, to test the event plumbing.
    struct Fake(Vec<PenEvent>, bool);
    impl Backend for Fake {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn drives_pointer(&self) -> bool {
            self.1
        }
        fn poll(&mut self, _: PointScale, out: &mut Vec<PenEvent>) {
            out.append(&mut self.0);
        }
        fn devices(&self) -> Vec<String> {
            vec![]
        }
        fn poll_interval(&self, _: bool) -> Option<Duration> {
            None
        }
    }

    fn script() -> Vec<PenEvent> {
        let mv = |x: f32, p: f32| PenEvent::Move { pos: Pos2::new(x, 10.0), pressure: Some(p), tilt: None, age: 0.0 };
        vec![
            PenEvent::In { eraser: true, tool: "pen".into() },
            mv(1.0, 0.0),
            PenEvent::Down,
            mv(2.0, 0.4),
            mv(3.0, 0.8),
            PenEvent::Button { index: 0, pressed: true },
            PenEvent::Up,
            mv(4.0, 0.0),
        ]
    }

    #[test]
    fn pump_builds_samples_and_pointer_events() {
        let ctx = egui::Context::default();
        let mut t = Tablet::disabled();
        t.backend = Some(Box::new(Fake(script(), true)));
        let mut raw = egui::RawInput { time: Some(5.0), ..Default::default() };
        t.pump(&ctx, &mut raw);
        // Contact samples: the touch-down point and the two moves while down.
        assert_eq!(t.frame_samples.len(), 3);
        assert_eq!(t.frame_samples[1].pos, Pos2::new(2.0, 10.0));
        assert!((t.frame_samples[2].pressure - 0.8).abs() < 1e-6);
        assert!(t.pen.eraser && t.pen.in_range && !t.pen.down && t.pen.has_pressure);
        assert!(t.pen_in_use(5.1));
        assert!(!t.pen_in_use(9.0));
        // Pointer events were synthesised, in order, including the barrel button as middle.
        let buttons: Vec<_> = raw
            .events
            .iter()
            .filter_map(|e| match e {
                egui::Event::PointerButton { button, pressed, .. } => Some((*button, *pressed)),
                _ => None,
            })
            .collect();
        assert_eq!(
            buttons,
            vec![(egui::PointerButton::Primary, true), (egui::PointerButton::Middle, true), (egui::PointerButton::Primary, false)]
        );
        assert_eq!(raw.events.iter().filter(|e| matches!(e, egui::Event::PointerMoved(_))).count(), 5);
    }

    #[test]
    fn passive_backend_leaves_egui_input_alone() {
        let ctx = egui::Context::default();
        let mut t = Tablet::disabled();
        t.backend = Some(Box::new(Fake(script(), false)));
        let mut raw = egui::RawInput { time: Some(1.0), ..Default::default() };
        t.pump(&ctx, &mut raw);
        assert!(raw.events.is_empty());
        assert_eq!(t.frame_samples.len(), 3);
    }

    #[test]
    fn leaving_range_while_down_releases_the_button() {
        let ctx = egui::Context::default();
        let mut t = Tablet::disabled();
        t.backend = Some(Box::new(Fake(vec![PenEvent::In { eraser: false, tool: String::new() }, PenEvent::Down, PenEvent::Out], true)));
        let mut raw = egui::RawInput { time: Some(1.0), ..Default::default() };
        t.pump(&ctx, &mut raw);
        assert!(!t.pen.down && !t.pen.in_range);
        assert!(matches!(raw.events.last(), Some(egui::Event::PointerGone)));
        let released = raw.events.iter().any(|e| matches!(e, egui::Event::PointerButton { pressed: false, .. }));
        assert!(released);
    }
}
