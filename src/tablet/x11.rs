//! Pen input on X11 through XInput2.
//!
//! winit turns the pen into ordinary pointer motion and drops its extra
//! axes. This opens a second connection to the X server, asks for device
//! events on the application window, and reads pressure and tilt from the
//! valuators of every device that has a pressure axis. A background thread
//! blocks on the connection and wakes egui when something arrives.

use super::{Backend, PenEvent, PointScale};
use eframe::egui::{self, pos2, vec2};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xinput::{self, ConnectionExt as _, DeviceClassData, DeviceType, Fp3232, XIEventMask};
use x11rb::protocol::xproto::{ConnectionExt as _, Window};
use x11rb::rust_connection::RustConnection;

/// An axis of a pen device.
#[derive(Clone, Copy, Debug)]
struct Axis {
    number: u16,
    min: f64,
    max: f64,
    /// Units per radian for tilt axes, when the driver says.
    resolution: u32,
}

#[derive(Clone, Debug)]
struct PenDevice {
    name: String,
    eraser: bool,
    pressure: Axis,
    tilt: Option<(Axis, Axis)>,
    /// Latest value of every axis: reports only carry the ones that changed.
    values: HashMap<u16, f64>,
}

/// What the reader thread sends to the UI thread.
enum Msg {
    /// Position in physical pixels, relative to the window.
    Move {
        device: u16,
        x: f64,
        y: f64,
        pressure: f32,
        tilt: Option<[f32; 2]>,
        time: u32,
    },
    Down,
    Up,
    Button {
        index: u8,
        pressed: bool,
    },
}

pub struct X11Backend {
    rx: Receiver<Msg>,
    devices: Arc<Mutex<HashMap<u16, PenDevice>>>,
    /// The device whose pen is currently reporting.
    current: Option<u16>,
}

fn fp3232(v: Fp3232) -> f64 {
    v.integral as f64 + v.frac as f64 / 4_294_967_296.0
}

fn atom_name(conn: &RustConnection, atom: u32) -> String {
    if atom == 0 {
        return String::new();
    }
    conn.get_atom_name(atom).ok().and_then(|c| c.reply().ok()).map(|r| String::from_utf8_lossy(&r.name).into_owned()).unwrap_or_default()
}

/// Find every slave device with a pressure axis.
fn query_pens(conn: &RustConnection) -> HashMap<u16, PenDevice> {
    let mut out = HashMap::new();
    let Ok(Ok(reply)) = conn.xinput_xi_query_device(xinput::Device::ALL).map(|c| c.reply()) else {
        return out;
    };
    for info in reply.infos {
        if info.type_ != DeviceType::SLAVE_POINTER && info.type_ != DeviceType::FLOATING_SLAVE {
            continue;
        }
        let (mut pressure, mut tilt_x, mut tilt_y) = (None, None, None);
        for class in &info.classes {
            let DeviceClassData::Valuator(v) = &class.data else { continue };
            let axis = Axis { number: v.number, min: fp3232(v.min), max: fp3232(v.max), resolution: v.resolution };
            match atom_name(conn, v.label).as_str() {
                "Abs Pressure" => pressure = Some(axis),
                "Abs Tilt X" => tilt_x = Some(axis),
                "Abs Tilt Y" => tilt_y = Some(axis),
                _ => {}
            }
        }
        let Some(pressure) = pressure.filter(|a| a.max > a.min) else { continue };
        let name = String::from_utf8_lossy(&info.name).trim_end_matches('\0').to_owned();
        let eraser = name.to_ascii_lowercase().contains("eraser");
        out.insert(info.deviceid, PenDevice { name, eraser, pressure, tilt: tilt_x.zip(tilt_y), values: HashMap::new() });
    }
    let mut names: Vec<&str> = out.values().map(|d| d.name.as_str()).collect();
    names.sort();
    log::info!("pen devices: {}", if names.is_empty() { "none yet".to_owned() } else { names.join(", ") });
    out
}

/// Tilt axis value → lean component in `-1..=1`.
fn tilt_component(axis: Axis, value: f64) -> f32 {
    let radians = if axis.resolution > 1 {
        value / axis.resolution as f64
    } else {
        // No resolution given: assume the usual ±64° range of Wacom drivers.
        let half = ((axis.max - axis.min) * 0.5).max(1.0);
        (value - (axis.max + axis.min) * 0.5) / half * 64f64.to_radians()
    };
    radians.sin() as f32
}

impl X11Backend {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Result<Self, String> {
        let window: Window = match cc.window_handle().map_err(|e| e.to_string())?.as_raw() {
            RawWindowHandle::Xlib(h) => h.window as Window,
            RawWindowHandle::Xcb(h) => h.window.get(),
            other => return Err(format!("not an X11 window: {other:?}")),
        };
        let (conn, screen) = x11rb::connect(None).map_err(|e| e.to_string())?;
        conn.xinput_xi_query_version(2, 2).map_err(|e| e.to_string())?.reply().map_err(|e| format!("XInput 2 not supported: {e}"))?;
        let root = conn.setup().roots[screen].root;

        // Device events from every device on our window; hot-plug on the root.
        let window_mask = XIEventMask::MOTION | XIEventMask::BUTTON_PRESS | XIEventMask::BUTTON_RELEASE;
        conn.xinput_xi_select_events(window, &[xinput::EventMask { deviceid: xinput::Device::ALL.into(), mask: vec![window_mask] }])
            .map_err(|e| e.to_string())?
            .check()
            .map_err(|e| format!("cannot select pen events: {e}"))?;
        conn.xinput_xi_select_events(
            root,
            &[xinput::EventMask { deviceid: xinput::Device::ALL.into(), mask: vec![XIEventMask::HIERARCHY] }],
        )
        .map_err(|e| e.to_string())?;
        conn.flush().map_err(|e| e.to_string())?;

        let devices = Arc::new(Mutex::new(query_pens(&conn)));
        let (tx, rx) = channel();
        let thread_devices = devices.clone();
        let ctx = cc.egui_ctx.clone();
        std::thread::Builder::new()
            .name("x11-tablet".to_owned())
            .spawn(move || reader(conn, thread_devices, tx, ctx))
            .map_err(|e| e.to_string())?;
        Ok(Self { rx, devices, current: None })
    }
}

fn reader(conn: RustConnection, devices: Arc<Mutex<HashMap<u16, PenDevice>>>, tx: Sender<Msg>, ctx: egui::Context) {
    loop {
        let event = match conn.wait_for_event() {
            Ok(e) => e,
            Err(e) => {
                log::debug!("x11 tablet connection closed: {e}");
                return;
            }
        };
        let msg = match event {
            Event::XinputHierarchy(_) => {
                *devices.lock().unwrap() = query_pens(&conn);
                None
            }
            Event::XinputMotion(ev) | Event::XinputButtonPress(ev) | Event::XinputButtonRelease(ev) => {
                // Slave-device events only: master events repeat them with
                // axis numbering that changes as devices take turns.
                if ev.deviceid != ev.sourceid {
                    continue;
                }
                let mut devices = devices.lock().unwrap();
                let Some(dev) = devices.get_mut(&ev.deviceid) else { continue };
                // Unpack the axes present in this report.
                let mut values = ev.axisvalues.iter();
                for (word, mask) in ev.valuator_mask.iter().enumerate() {
                    for bit in 0..32 {
                        if mask & (1 << bit) != 0
                            && let Some(v) = values.next()
                        {
                            dev.values.insert((word * 32 + bit) as u16, fp3232(*v));
                        }
                    }
                }
                let value = |axis: Axis| dev.values.get(&axis.number).copied();
                let pressure = value(dev.pressure)
                    .map_or(0.0, |v| ((v - dev.pressure.min) / (dev.pressure.max - dev.pressure.min)).clamp(0.0, 1.0))
                    as f32;
                let tilt = dev.tilt.and_then(|(tx, ty)| Some([tilt_component(tx, value(tx)?), tilt_component(ty, value(ty)?)]));
                let device = ev.deviceid;
                let is_press = ev.event_type == xinput::BUTTON_PRESS_EVENT;
                let is_release = ev.event_type == xinput::BUTTON_RELEASE_EVENT;
                let moved =
                    Msg::Move { device, x: ev.event_x as f64 / 65536.0, y: ev.event_y as f64 / 65536.0, pressure, tilt, time: ev.time };
                if is_press || is_release {
                    // Report where the button changed first, then the change.
                    if tx.send(moved).is_err() {
                        return;
                    }
                    match ev.detail {
                        // Button 1 is the tip touching the tablet.
                        1 => Some(if is_press { Msg::Down } else { Msg::Up }),
                        // 2 and 3 are the barrel buttons; 4–7 are scroll emulation.
                        2 | 3 => Some(Msg::Button { index: (ev.detail - 2) as u8, pressed: is_press }),
                        _ => None,
                    }
                } else {
                    Some(moved)
                }
            }
            _ => None,
        };
        if let Some(msg) = msg
            && tx.send(msg).is_err()
        {
            return;
        }
        ctx.request_repaint();
    }
}

impl Backend for X11Backend {
    fn name(&self) -> &'static str {
        "X11 XInput2"
    }

    fn drives_pointer(&self) -> bool {
        // The X server already moves the core pointer for tablets.
        false
    }

    fn poll(&mut self, scale: PointScale, out: &mut Vec<PenEvent>) {
        let first = out.len();
        let mut times: Vec<(usize, u32)> = Vec::new();
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Move { device, x, y, pressure, tilt, time } => {
                    if self.current != Some(device) {
                        // XInput2 has no proximity events; a different pen
                        // (or the eraser end) speaking up is how we find out.
                        self.current = Some(device);
                        let devices = self.devices.lock().unwrap();
                        let (eraser, tool) = devices.get(&device).map_or((false, String::new()), |d| (d.eraser, d.name.clone()));
                        out.push(PenEvent::In { eraser, tool });
                    }
                    times.push((out.len(), time));
                    out.push(PenEvent::Move {
                        pos: pos2(x as f32 * scale.from_pixels, y as f32 * scale.from_pixels),
                        pressure: Some(pressure),
                        tilt: tilt.map(|[x, y]| vec2(x, y)),
                        age: 0.0,
                    });
                }
                Msg::Down => out.push(PenEvent::Down),
                Msg::Up => out.push(PenEvent::Up),
                Msg::Button { index, pressed } => out.push(PenEvent::Button { index, pressed }),
            }
        }
        // Server timestamps (milliseconds) give the spacing of the batch.
        if let Some(newest) = times.iter().map(|&(_, t)| t).max() {
            for (i, t) in times {
                if let Some(PenEvent::Move { age, .. }) = out.get_mut(i).filter(|_| i >= first) {
                    *age = (newest.wrapping_sub(t) as f64 / 1000.0).min(0.25);
                }
            }
        }
    }

    fn devices(&self) -> Vec<String> {
        let devices = self.devices.lock().unwrap();
        let mut names: Vec<String> =
            devices.values().map(|d| format!("{} (pressure{})", d.name, if d.tilt.is_some() { ", tilt" } else { "" })).collect();
        names.sort();
        names
    }

    fn poll_interval(&self, _pen_near: bool) -> Option<Duration> {
        // The reader thread requests repaints.
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_point_conversion() {
        assert_eq!(fp3232(Fp3232 { integral: 3, frac: 1 << 31 }), 3.5);
        assert_eq!(fp3232(Fp3232 { integral: -2, frac: 0 }), -2.0);
    }

    #[test]
    fn tilt_uses_resolution_or_range() {
        // Wacom: 57 units per radian, so 57 units is one radian.
        let wacom = Axis { number: 3, min: -64.0, max: 63.0, resolution: 57 };
        assert!((tilt_component(wacom, 57.0) - 1f32.sin()).abs() < 1e-4);
        assert_eq!(tilt_component(wacom, 0.0), 0.0);
        // No resolution: the ends of the range are ±64°.
        let bare = Axis { number: 3, min: 0.0, max: 200.0, resolution: 0 };
        assert!((tilt_component(bare, 200.0) - 64f32.to_radians().sin()).abs() < 1e-4);
        assert!(tilt_component(bare, 100.0).abs() < 1e-6);
    }
}
