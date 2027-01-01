//! The Wayland pen back-end, run against a small mock compositor.
//!
//! There is no way to plug a tablet into a test, so these stand up a
//! compositor over a socket pair that speaks just enough of the protocol:
//! it offers a seat, surfaces and the tablet manager, announces one tablet
//! with a pen and an eraser, and then sends whatever pen input a test asks
//! for. The back-end under test sees exactly what it would see from a real
//! compositor, down to the bytes on the socket.

use super::octo::OctoBackend;
use super::{Backend, Bell, PenEvent, PointScale};
use eframe::egui::{Pos2, pos2, vec2};
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle,
    WaylandWindowHandle, WindowHandle,
};
use std::os::unix::net::UnixStream;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;
use wayland_client::Proxy;
use wayland_protocols::wp::tablet::zv2::server::{
    zwp_tablet_manager_v2::{self, ZwpTabletManagerV2},
    zwp_tablet_seat_v2::{self, ZwpTabletSeatV2},
    zwp_tablet_tool_v2::{self, ButtonState, ZwpTabletToolV2},
    zwp_tablet_v2::{self, ZwpTabletV2},
};
use wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use wayland_server::protocol::wl_compositor::{self, WlCompositor};
use wayland_server::protocol::wl_seat::{self, WlSeat};
use wayland_server::protocol::wl_surface::{self, WlSurface};
use wayland_server::{Client, DataInit, Dispatch, Display, DisplayHandle as ServerHandle, GlobalDispatch, New, Resource};

/// The side buttons of a stylus, as Linux numbers them.
const BTN_STYLUS: u32 = 0x14b;
const BTN_STYLUS2: u32 = 0x14c;

// ───────────────────────────── compositor ─────────────────────────────

/// What the compositor saw the client do.
#[derive(Default)]
struct Seen {
    manager_version: AtomicU32,
    seat_version: AtomicU32,
    sent_bustype: AtomicBool,
    /// `set_cursor` requests on tools: the serial, and whether an image was given.
    cursors: Mutex<Vec<(u32, bool)>>,
    client_gone: Mutex<Option<String>>,
}

struct Compositor {
    seen: Arc<Seen>,
    /// The client's surfaces, in the order it made them.
    surfaces: Vec<WlSurface>,
    tablet: Option<ZwpTabletV2>,
    pen: Option<ZwpTabletToolV2>,
    eraser: Option<ZwpTabletToolV2>,
}

impl Compositor {
    fn tablet(&self) -> &ZwpTabletV2 {
        self.tablet.as_ref().expect("the client asked for the tablet seat")
    }
    fn pen(&self) -> &ZwpTabletToolV2 {
        self.pen.as_ref().expect("the client asked for the tablet seat")
    }
    fn eraser(&self) -> &ZwpTabletToolV2 {
        self.eraser.as_ref().expect("the client asked for the tablet seat")
    }
}

impl GlobalDispatch<WlCompositor, ()> for Compositor {
    fn bind(_: &mut Self, _: &ServerHandle, _: &Client, resource: New<WlCompositor>, _: &(), init: &mut DataInit<'_, Self>) {
        init.init(resource, ());
    }
}

impl Dispatch<WlCompositor, ()> for Compositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &WlCompositor,
        request: wl_compositor::Request,
        _: &(),
        _: &ServerHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let wl_compositor::Request::CreateSurface { id } = request {
            state.surfaces.push(init.init(id, ()));
        }
    }
}

impl Dispatch<WlSurface, ()> for Compositor {
    fn request(_: &mut Self, _: &Client, _: &WlSurface, _: wl_surface::Request, _: &(), _: &ServerHandle, _: &mut DataInit<'_, Self>) {}
}

impl GlobalDispatch<WlSeat, ()> for Compositor {
    fn bind(state: &mut Self, _: &ServerHandle, _: &Client, resource: New<WlSeat>, _: &(), init: &mut DataInit<'_, Self>) {
        let seat = init.init(resource, ());
        state.seen.seat_version.store(seat.version(), Ordering::SeqCst);
        seat.capabilities(wl_seat::Capability::Pointer);
    }
}

impl Dispatch<WlSeat, ()> for Compositor {
    fn request(_: &mut Self, _: &Client, _: &WlSeat, _: wl_seat::Request, _: &(), _: &ServerHandle, _: &mut DataInit<'_, Self>) {}
}

impl GlobalDispatch<ZwpTabletManagerV2, ()> for Compositor {
    fn bind(state: &mut Self, _: &ServerHandle, _: &Client, resource: New<ZwpTabletManagerV2>, _: &(), init: &mut DataInit<'_, Self>) {
        let manager = init.init(resource, ());
        state.seen.manager_version.store(manager.version(), Ordering::SeqCst);
    }
}

impl Dispatch<ZwpTabletManagerV2, ()> for Compositor {
    fn request(
        state: &mut Self,
        client: &Client,
        _: &ZwpTabletManagerV2,
        request: zwp_tablet_manager_v2::Request,
        _: &(),
        handle: &ServerHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        let zwp_tablet_manager_v2::Request::GetTabletSeat { tablet_seat, .. } = request else { return };
        let tablet_seat = init.init(tablet_seat, ());
        let version = tablet_seat.version();
        // Announce a tablet the way current compositors do: objects take the
        // version the manager was bound at, and newer events go only to
        // clients that asked for a version that has them.
        let tablet = client.create_resource::<ZwpTabletV2, (), Self>(handle, version, ()).unwrap();
        tablet_seat.tablet_added(&tablet);
        tablet.name("Mock tablet".to_owned());
        tablet.id(0x056a, 0x0357);
        if version >= 2 {
            tablet.bustype(zwp_tablet_v2::Bustype::Usb);
            state.seen.sent_bustype.store(true, Ordering::SeqCst);
        }
        tablet.done();
        state.tablet = Some(tablet);

        // A pen with pressure and tilt, and the eraser on its other end.
        use zwp_tablet_tool_v2::{Capability, Type};
        let pen = client.create_resource::<ZwpTabletToolV2, (), Self>(handle, version, ()).unwrap();
        tablet_seat.tool_added(&pen);
        pen._type(Type::Pen);
        pen.hardware_serial(0, 0x1234);
        pen.capability(Capability::Pressure);
        pen.capability(Capability::Tilt);
        pen.done();
        state.pen = Some(pen);

        let eraser = client.create_resource::<ZwpTabletToolV2, (), Self>(handle, version, ()).unwrap();
        tablet_seat.tool_added(&eraser);
        eraser._type(Type::Eraser);
        eraser.hardware_serial(0, 0x1234);
        eraser.capability(Capability::Pressure);
        eraser.done();
        state.eraser = Some(eraser);
    }
}

impl Dispatch<ZwpTabletSeatV2, ()> for Compositor {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZwpTabletSeatV2,
        _: zwp_tablet_seat_v2::Request,
        _: &(),
        _: &ServerHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<ZwpTabletV2, ()> for Compositor {
    fn request(_: &mut Self, _: &Client, _: &ZwpTabletV2, _: zwp_tablet_v2::Request, _: &(), _: &ServerHandle, _: &mut DataInit<'_, Self>) {
    }
}

impl Dispatch<ZwpTabletToolV2, ()> for Compositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ZwpTabletToolV2,
        request: zwp_tablet_tool_v2::Request,
        _: &(),
        _: &ServerHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let zwp_tablet_tool_v2::Request::SetCursor { serial, surface, .. } = request {
            state.seen.cursors.lock().unwrap().push((serial, surface.is_some()));
        }
    }
}

struct ClientState(Arc<Seen>);
impl ClientData for ClientState {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, reason: DisconnectReason) {
        *self.0.client_gone.lock().unwrap() = Some(format!("{reason:?}"));
    }
}

// ─────────────────────────────── client ───────────────────────────────

/// Hands the back-end a display and a window, the way eframe would.
struct Handles {
    display: NonNull<std::ffi::c_void>,
    surface: NonNull<std::ffi::c_void>,
}
impl HasDisplayHandle for Handles {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        // SAFETY: the connection outlives everything built from it in a test.
        Ok(unsafe { DisplayHandle::borrow_raw(RawDisplayHandle::Wayland(WaylandDisplayHandle::new(self.display))) })
    }
}
impl HasWindowHandle for Handles {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // SAFETY: as above, for the surface.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Wayland(WaylandWindowHandle::new(self.surface))) })
    }
}

/// The part of the program that is not the pen back-end: it owns the
/// connection and the window, as winit does.
struct Windowing;
impl wayland_client::Dispatch<wayland_client::protocol::wl_registry::WlRegistry, wayland_client::globals::GlobalListContents>
    for Windowing
{
    fn event(
        _: &mut Self,
        _: &wayland_client::protocol::wl_registry::WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &wayland_client::globals::GlobalListContents,
        _: &wayland_client::Connection,
        _: &wayland_client::QueueHandle<Self>,
    ) {
    }
}
wayland_client::delegate_noop!(Windowing: wayland_client::protocol::wl_compositor::WlCompositor);
wayland_client::delegate_noop!(Windowing: ignore wayland_client::protocol::wl_surface::WlSurface);

type Script = Box<dyn FnOnce(&mut Compositor) + Send>;

/// A compositor, a client connection with a window, and the back-end
/// under test attached to both.
struct Rig {
    // Dropped in this order: the back-end must go before the connection.
    backend: OctoBackend,
    bell: Arc<Bell>,
    queue: wayland_client::EventQueue<Windowing>,
    _window: wayland_client::protocol::wl_surface::WlSurface,
    _titlebar: wayland_client::protocol::wl_surface::WlSurface,
    _conn: wayland_client::Connection,
    seen: Arc<Seen>,
    scripts: mpsc::Sender<(Script, mpsc::Sender<()>)>,
    stop: Arc<AtomicBool>,
    server: Option<std::thread::JoinHandle<()>>,
}

/// One egui point is half a Wayland logical pixel in these tests, so that
/// forgetting to convert shows.
const SCALE: PointScale = PointScale { from_pixels: 0.25, from_logical: 2.0 };

impl Rig {
    /// `None` if there is no libwayland-client to load: no Wayland, nothing to test.
    fn start(tablet_version: u32) -> Option<Result<Rig, String>> {
        if !have_libwayland() {
            eprintln!("skipped: libwayland-client is not installed");
            return None;
        }
        Some(Self::connect(tablet_version))
    }

    fn connect(tablet_version: u32) -> Result<Rig, String> {
        let (client_end, server_end) = UnixStream::pair().unwrap();
        let seen = Arc::new(Seen::default());

        let mut display: Display<Compositor> = Display::new().unwrap();
        let mut handle = display.handle();
        handle.create_global::<Compositor, WlCompositor, ()>(4, ());
        handle.create_global::<Compositor, WlSeat, ()>(9, ());
        handle.create_global::<Compositor, ZwpTabletManagerV2, ()>(tablet_version, ());
        handle.insert_client(server_end, Arc::new(ClientState(seen.clone()))).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let (scripts, inbox) = mpsc::channel::<(Script, mpsc::Sender<()>)>();
        let server = {
            let (stop, seen) = (stop.clone(), seen.clone());
            std::thread::spawn(move || {
                let mut state = Compositor { seen, surfaces: Vec::new(), tablet: None, pen: None, eraser: None };
                while !stop.load(Ordering::SeqCst) {
                    let _ = display.dispatch_clients(&mut state);
                    while let Ok((script, done)) = inbox.try_recv() {
                        script(&mut state);
                        let _ = display.flush_clients();
                        let _ = done.send(());
                    }
                    let _ = display.flush_clients();
                    std::thread::sleep(Duration::from_millis(1));
                }
            })
        };

        let built = (|| {
            let conn = wayland_client::Connection::from_socket(client_end).map_err(|e| e.to_string())?;
            let (globals, mut queue) =
                wayland_client::globals::registry_queue_init::<Windowing>(&conn).map_err(|e| format!("no registry: {e}"))?;
            let qh = queue.handle();
            let compositor: wayland_client::protocol::wl_compositor::WlCompositor =
                globals.bind(&qh, 1..=4, ()).map_err(|e| format!("no wl_compositor: {e}"))?;
            // The window, and a second surface of the same client standing
            // in for a title bar drawn by the client.
            let window = compositor.create_surface(&qh, ());
            let titlebar = compositor.create_surface(&qh, ());
            queue.roundtrip(&mut Windowing).map_err(|e| format!("connection lost: {e}"))?;

            let handles = Handles {
                display: NonNull::new(conn.backend().display_ptr().cast()).ok_or("no wl_display")?,
                surface: NonNull::new(window.id().as_ptr().cast()).ok_or("no wl_surface")?,
            };
            // SAFETY: `Rig` drops the back-end before the window and the connection.
            let bell = Bell::new(&eframe::egui::Context::default());
            let backend = unsafe { OctoBackend::from_handles(handles, true, &bell) }.map_err(|e| format!("cannot build: {e}"))?;
            Ok::<_, String>((backend, bell, queue, window, titlebar, conn))
        })();
        let (backend, bell, queue, window, titlebar, conn) = match built {
            Ok(parts) => parts,
            Err(e) => {
                stop.store(true, Ordering::SeqCst);
                server.join().unwrap();
                return Err(e);
            }
        };
        let mut rig =
            Rig { backend, bell, queue, _window: window, _titlebar: titlebar, _conn: conn, seen, scripts, stop, server: Some(server) };
        // The window's own event loop reads the socket; the back-end only
        // looks at what has arrived. A few rounds settle registry → bind →
        // tablet seat → descriptions of the tablet and its tools.
        for _ in 0..6 {
            let quiet = rig.poll()?;
            assert_eq!(quiet, [], "no pen input was sent yet");
        }
        Ok(rig)
    }

    /// Have the compositor do something.
    fn tell(&mut self, script: impl FnOnce(&mut Compositor) + Send + 'static) {
        let (done, wait) = mpsc::channel();
        self.scripts.send((Box::new(script), done)).unwrap();
        wait.recv_timeout(Duration::from_secs(10)).expect("the compositor thread is alive");
    }

    /// The same, then collect what the back-end makes of it.
    fn send(&mut self, script: impl FnOnce(&mut Compositor) + Send + 'static) -> Vec<PenEvent> {
        self.tell(script);
        self.poll().expect("the connection survives")
    }

    fn poll(&mut self) -> Result<Vec<PenEvent>, String> {
        self.queue.roundtrip(&mut Windowing).map_err(|e| format!("connection lost: {e}"))?;
        let mut out = Vec::new();
        self.backend.poll(SCALE, &mut out);
        Ok(out)
    }

    /// Finish, checking the compositor never had cause to drop the client.
    fn finish(mut self) -> Arc<Seen> {
        self.poll().expect("the connection is still up at the end");
        assert_eq!(*self.seen.client_gone.lock().unwrap(), None, "the compositor disconnected the client");
        self.seen.clone()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

/// libwayland-client is loaded at run time.
fn have_libwayland() -> bool {
    let (a, _b) = UnixStream::pair().unwrap();
    std::panic::catch_unwind(|| wayland_client::Connection::from_socket(a).is_ok()).unwrap_or(false)
}

fn moved(x: f32, y: f32, pressure: Option<f32>, tilt: Option<(f32, f32)>, age: f64) -> PenEvent {
    PenEvent::Move { pos: pos2(x, y), pressure, tilt: tilt.map(|(x, y)| vec2(x, y)), age }
}

/// Compare event lists, allowing for float rounding in the protocol's
/// fixed-point numbers.
#[track_caller]
fn assert_events(got: &[PenEvent], want: &[PenEvent]) {
    let close = |a: f32, b: f32| (a - b).abs() < 2e-3;
    let same = |a: &PenEvent, b: &PenEvent| match (a, b) {
        (PenEvent::Move { pos: p1, pressure: pr1, tilt: t1, age: a1 }, PenEvent::Move { pos: p2, pressure: pr2, tilt: t2, age: a2 }) => {
            let near = |a: Pos2, b: Pos2| close(a.x, b.x) && close(a.y, b.y);
            near(*p1, *p2)
                && match (pr1, pr2) {
                    (Some(a), Some(b)) => close(*a, *b),
                    (None, None) => true,
                    _ => false,
                }
                && match (t1, t2) {
                    (Some(a), Some(b)) => close(a.x, b.x) && close(a.y, b.y),
                    (None, None) => true,
                    _ => false,
                }
                && (a1 - a2).abs() < 1e-6
        }
        _ => a == b,
    };
    let matches = got.len() == want.len() && got.iter().zip(want).all(|(a, b)| same(a, b));
    assert!(matches, "pen events differ.\n   got: {got:#?}\n  want: {want:#?}");
}

// ──────────────────────────────── tests ───────────────────────────────

#[test]
fn version_1_compositor_lists_the_tablet_and_its_tools() {
    let Some(rig) = Rig::start(1) else { return };
    let rig = rig.expect("the pen back-end works with a version 1 compositor");
    assert_eq!(rig.backend.name(), "Wayland tablet-v2");
    let devices = rig.backend.devices();
    assert_eq!(devices, ["Mock tablet", "  stylus (pen; pressure, tilt)", "  stylus (eraser; pressure)"]);
    let seen = rig.finish();
    assert_eq!(seen.manager_version.load(Ordering::SeqCst), 1);
}

/// A compositor offering version 2 of the tablet protocol announces each
/// tablet with a `bustype` event, which version 1 does not have. A client
/// that binds the manager at the offered version without knowing the event
/// is disconnected with "interface 'zwp_tablet_v2' has no event 5" — and as
/// the back-end shares the window's connection, that took the whole program
/// down at start-up.
#[test]
fn version_2_compositor_does_not_kill_the_connection() {
    let Some(rig) = Rig::start(2) else { return };
    let rig = rig.expect("the pen back-end survives a version 2 compositor");
    let devices = rig.backend.devices();
    let seen = rig.finish();
    // It must ask for no more than it understands…
    assert_eq!(seen.manager_version.load(Ordering::SeqCst), 1, "bound the tablet manager at a version it does not know");
    assert!(seen.seat_version.load(Ordering::SeqCst) >= 1);
    // …so the compositor keeps the newer events to itself…
    assert!(!seen.sent_bustype.load(Ordering::SeqCst));
    // …and the tablet still shows up.
    assert_eq!(devices[0], "Mock tablet");
}

#[test]
fn a_stroke_arrives_with_position_pressure_tilt_and_timing() {
    let Some(rig) = Rig::start(1) else { return };
    let mut rig = rig.unwrap();

    // The pen comes into range over the window and hovers.
    let events = rig.send(|c| {
        let pen = c.pen();
        pen.proximity_in(7, c.tablet(), &c.surfaces[0]);
        pen.motion(100.0, 50.0);
        pen.frame(1000);
    });
    assert_events(&events, &[PenEvent::In { eraser: false, tool: "Pen".into() }, moved(200.0, 100.0, None, None, 0.0)]);

    // The tip lands and draws: two reports, 8 ms apart, in one batch.
    let events = rig.send(|c| {
        let pen = c.pen();
        pen.down(8);
        pen.motion(101.0, 50.5);
        pen.pressure(32768);
        pen.tilt(30.0, -45.0);
        pen.frame(1010);
        pen.motion(110.0, 60.0);
        pen.pressure(65535);
        pen.frame(1018);
    });
    let lean = Some((0.5, -std::f32::consts::FRAC_1_SQRT_2));
    assert_events(
        &events,
        &[
            // Where the tip landed comes first, so the touch starts there
            // and not at the last hover position.
            moved(202.0, 101.0, Some(0.5), lean, 0.008),
            PenEvent::Down,
            moved(220.0, 120.0, Some(1.0), lean, 0.0),
        ],
    );

    // Both side buttons, pressed and let go while drawing.
    let events = rig.send(|c| {
        let pen = c.pen();
        pen.button(9, BTN_STYLUS2, ButtonState::Pressed);
        pen.frame(1020);
        pen.button(10, BTN_STYLUS, ButtonState::Pressed);
        pen.button(11, BTN_STYLUS, ButtonState::Released);
        pen.button(12, BTN_STYLUS2, ButtonState::Released);
        pen.frame(1021);
    });
    let buttons: Vec<_> = events.iter().filter(|e| matches!(e, PenEvent::Button { .. })).cloned().collect();
    assert_eq!(
        buttons,
        [
            // The first button seen is index 0 until a lower-numbered one turns up.
            PenEvent::Button { index: 0, pressed: true },
            PenEvent::Button { index: 0, pressed: true },
            PenEvent::Button { index: 0, pressed: false },
            PenEvent::Button { index: 1, pressed: false },
        ]
    );
    assert!(!events.iter().any(|e| matches!(e, PenEvent::Down | PenEvent::Up | PenEvent::In { .. } | PenEvent::Out)));

    // The tip lifts, then the pen leaves.
    let events = rig.send(|c| {
        let pen = c.pen();
        pen.pressure(0);
        pen.up();
        pen.frame(1030);
        pen.proximity_out();
        pen.frame(1040);
    });
    let marks: Vec<_> = events.iter().filter(|e| !matches!(e, PenEvent::Move { .. })).cloned().collect();
    assert_eq!(marks, [PenEvent::Up, PenEvent::Out]);
    // Whatever is repeated along the way, nothing moved.
    for e in &events {
        if let PenEvent::Move { pos, .. } = e {
            assert_eq!(*pos, pos2(220.0, 120.0));
        }
    }

    let seen = rig.finish();
    // The tool's own cursor was hidden when it came in; the application draws one.
    assert_eq!(*seen.cursors.lock().unwrap(), [(7, false)]);
}

/// "In range" and "tip down" can come in a single frame (a quick tap from
/// out of range, or the pen already touching as the window appears under
/// it). The library then reports the tip going down but not the arrival.
#[test]
fn a_tip_landing_in_the_same_frame_as_arriving_is_a_whole_touch() {
    let Some(rig) = Rig::start(1) else { return };
    let mut rig = rig.unwrap();

    // An earlier visit, so that there is a previous position to get wrong.
    rig.send(|c| {
        let pen = c.pen();
        pen.proximity_in(1, c.tablet(), &c.surfaces[0]);
        pen.motion(10.0, 10.0);
        pen.frame(100);
        pen.proximity_out();
        pen.frame(110);
    });

    let events = rig.send(|c| {
        let eraser = c.eraser();
        eraser.proximity_in(2, c.tablet(), &c.surfaces[0]);
        eraser.down(3);
        eraser.motion(300.0, 200.0);
        eraser.pressure(13107);
        eraser.frame(500);
    });
    assert_events(
        &events,
        &[PenEvent::In { eraser: true, tool: "Eraser".into() }, moved(600.0, 400.0, Some(0.2), None, 0.0), PenEvent::Down],
    );

    // Lifting and leaving in one frame ends the touch too.
    let events = rig.send(|c| {
        let eraser = c.eraser();
        eraser.up();
        eraser.proximity_out();
        eraser.frame(520);
    });
    assert_eq!(events.last(), Some(&PenEvent::Out));
    assert!(!events.iter().any(|e| matches!(e, PenEvent::Down | PenEvent::In { .. })));

    // Turning the pen over without an "out" in between: the other end is announced.
    let events = rig.send(|c| {
        let eraser = c.eraser();
        eraser.proximity_in(4, c.tablet(), &c.surfaces[0]);
        eraser.motion(1.0, 1.0);
        eraser.frame(600);
        let pen = c.pen();
        pen.proximity_in(5, c.tablet(), &c.surfaces[0]);
        pen.motion(2.0, 2.0);
        pen.frame(610);
    });
    let arrivals: Vec<_> = events.iter().filter(|e| matches!(e, PenEvent::In { .. } | PenEvent::Out)).cloned().collect();
    assert_eq!(
        arrivals,
        [PenEvent::In { eraser: true, tool: "Eraser".into() }, PenEvent::Out, PenEvent::In { eraser: false, tool: "Pen".into() }]
    );
    rig.finish();
}

/// Positions are relative to whichever surface the pen is over. Over a
/// title bar the client draws itself they would land in the wrong place in
/// the window, so input over anything but the window is dropped.
#[test]
fn a_pen_over_another_surface_of_the_program_is_ignored() {
    let Some(rig) = Rig::start(1) else { return };
    let mut rig = rig.unwrap();

    let events = rig.send(|c| {
        let pen = c.pen();
        pen.proximity_in(20, c.tablet(), &c.surfaces[1]);
        pen.motion(5.0, 5.0);
        pen.frame(100);
        pen.down(21);
        pen.pressure(40000);
        pen.frame(110);
        pen.button(22, BTN_STYLUS, ButtonState::Pressed);
        pen.button(23, BTN_STYLUS, ButtonState::Released);
        pen.up();
        pen.frame(120);
        pen.proximity_out();
        pen.frame(130);
    });
    assert_eq!(events, []);

    // Moving on to the window, it is heard again.
    let events = rig.send(|c| {
        let pen = c.pen();
        pen.proximity_in(24, c.tablet(), &c.surfaces[0]);
        pen.motion(40.0, 30.0);
        pen.frame(140);
    });
    assert_events(&events, &[PenEvent::In { eraser: false, tool: "Pen".into() }, moved(80.0, 60.0, None, None, 0.0)]);

    let seen = rig.finish();
    // And only there is its cursor taken over.
    assert_eq!(*seen.cursors.lock().unwrap(), [(24, false)]);
}

/// The program sleeps while nothing happens, and only the back-end can know
/// that the pen has done something: nothing of it is for the window.
#[test]
fn the_pen_rings_while_the_program_sleeps() {
    let Some(rig) = Rig::start(1) else { return };
    let mut rig = rig.unwrap();
    let rings = |bell: &Bell| {
        let from = std::time::Instant::now();
        while !bell.rung.load(Ordering::SeqCst) {
            if from.elapsed() > Duration::from_secs(10) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    };
    let ask = |rig: &mut Rig| {
        rig.bell.rung.store(false, Ordering::SeqCst);
        let mut out = Vec::new();
        rig.backend.poll(SCALE, &mut out);
        out
    };
    // All is quiet, and stays so.
    ask(&mut rig);
    std::thread::sleep(Duration::from_millis(50));
    assert!(!rig.bell.rung.load(Ordering::SeqCst), "it rang for nothing");

    // From here on nobody but the back-end reads what the compositor sends.
    for i in 0..200 {
        rig.tell(move |c| {
            let pen = c.pen();
            if i == 0 {
                pen.proximity_in(1, c.tablet(), &c.surfaces[0]);
            }
            pen.motion(i as f64, 0.0);
            pen.frame(i);
        });
        let mut heard = Vec::new();
        while heard.is_empty() {
            assert!(rings(&rig.bell), "the pen went unheard");
            heard = ask(&mut rig);
        }
        assert!(matches!(heard.last(), Some(PenEvent::Move { pos, .. }) if pos.x == 2.0 * i as f32), "{heard:?}");
    }

    // With the window reading as well, neither holds the other up.
    for i in 0..200 {
        let events = rig.send(move |c| {
            let pen = c.pen();
            pen.motion(i as f64, 5.0);
            pen.frame(300 + i);
        });
        assert!(events.len() <= 1, "{events:?}");
    }
    rig.finish();
}
