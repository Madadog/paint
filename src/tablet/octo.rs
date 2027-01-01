//! Pen input through `octotablet`: the Wayland tablet protocol and Windows Ink.

use super::{Backend, Bell, PenEvent, PointScale};
use eframe::egui::{pos2, vec2};
use octotablet::events::{Event, FrameTimestamp, ToolEvent};
use octotablet::tool::{ButtonID, Tool, Type};
use octotablet::{Manager, builder::Builder};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use std::sync::Arc;
use std::time::Duration;

pub struct OctoBackend {
    manager: Manager,
    drives_pointer: bool,
    /// Barrel buttons seen so far, sorted, to give them stable indices.
    buttons: Vec<ButtonID>,
    /// The tool that is in range, going by the events so far.
    current: Option<octotablet::tool::ID>,
}

impl OctoBackend {
    /// `drives_pointer`: whether this is the only source of pointer events
    /// for the pen (true on Wayland, false on Windows).
    pub fn new(cc: &eframe::CreationContext<'_>, drives_pointer: bool, bell: &Arc<Bell>) -> Result<Self, String> {
        // SAFETY: the manager borrows the display connection without a
        // lifetime. `Tablet::shutdown` drops it in `App::on_exit`, before
        // eframe tears the window and display down.
        unsafe { Self::from_handles(cc, drives_pointer, bell) }
    }

    /// # Safety
    /// The display and window behind `handles` must outlive the back-end.
    pub unsafe fn from_handles(
        handles: impl HasDisplayHandle + HasWindowHandle,
        drives_pointer: bool,
        bell: &Arc<Bell>,
    ) -> Result<Self, String> {
        let bell = bell.clone();
        let builder = Builder::new().emulate_tool_from_mouse(false).waker(Arc::new(move || bell.ring()));
        // SAFETY: passed on to the caller.
        let manager = unsafe { builder.build_raw(handles) }.map_err(|e| e.to_string())?;
        Ok(Self { manager, drives_pointer, buttons: Vec::new(), current: None })
    }
}

fn describe(tool: &Tool) -> PenEvent {
    PenEvent::In {
        eraser: tool.tool_type == Some(Type::Eraser),
        tool: tool.name.clone().or_else(|| tool.tool_type.map(|t| t.as_ref().to_owned())).unwrap_or_else(|| "Pen".to_owned()),
    }
}

impl Backend for OctoBackend {
    fn name(&self) -> &'static str {
        match self.manager.backed() {
            octotablet::Backend::WaylandTabletUnstableV2 => "Wayland tablet-v2",
            octotablet::Backend::WindowsInkRealTimeStylus => "Windows Ink",
        }
    }

    fn drives_pointer(&self) -> bool {
        self.drives_pointer
    }

    fn poll(&mut self, scale: PointScale, out: &mut Vec<PenEvent>) {
        let events = match self.manager.pump() {
            Ok(events) => events,
            Err(e) => {
                log::warn!("tablet pump failed: {e}");
                return;
            }
        };
        // Poses are stamped by the frame event that follows them.
        let first = out.len();
        let mut unstamped: Vec<usize> = Vec::new();
        let mut stamps: Vec<(usize, FrameTimestamp)> = Vec::new();
        // What happens within one frame happens at once, and the library
        // reports the tip landing ahead of where it landed. Hold it back so
        // that a touch never starts from the pen's previous position.
        let mut landing = false;
        for event in events {
            let Event::Tool { tool, event } = event else { continue };
            // A compositor may send "in range" and "tip down" in one frame,
            // of which the library passes on only the second; so whichever
            // tool speaks is the one in range, announced or not.
            let speaks = matches!(event, ToolEvent::In { .. } | ToolEvent::Down | ToolEvent::Pose(_) | ToolEvent::Button { .. });
            if speaks && self.current.as_ref() != Some(&tool.id()) {
                if self.current.is_some() {
                    out.push(PenEvent::Out);
                }
                self.current = Some(tool.id());
                out.push(describe(tool));
            }
            if landing && !matches!(event, ToolEvent::Pose(_)) {
                landing = false;
                out.push(PenEvent::Down);
            }
            match event {
                ToolEvent::In { .. } | ToolEvent::Added => {}
                ToolEvent::Out | ToolEvent::Removed => {
                    if self.current.as_ref() == Some(&tool.id()) {
                        self.current = None;
                        out.push(PenEvent::Out);
                    }
                }
                ToolEvent::Down => landing = true,
                ToolEvent::Up => out.push(PenEvent::Up),
                ToolEvent::Pose(pose) => {
                    unstamped.push(out.len());
                    out.push(PenEvent::Move {
                        pos: pos2(pose.position[0] * scale.from_logical, pose.position[1] * scale.from_logical),
                        pressure: pose.pressure.get(),
                        // Tilt angles from vertical become a lean vector.
                        tilt: pose.tilt.map(|[x, y]| vec2(x.sin(), y.sin())),
                        age: 0.0,
                    });
                    if landing {
                        landing = false;
                        out.push(PenEvent::Down);
                    }
                }
                ToolEvent::Frame(stamp) => {
                    if let Some(stamp) = stamp {
                        stamps.extend(unstamped.iter().map(|&i| (i, stamp)));
                    }
                    unstamped.clear();
                }
                ToolEvent::Button { button_id, pressed } => {
                    let index = match self.buttons.binary_search(&button_id) {
                        Ok(i) => i,
                        Err(i) => {
                            self.buttons.insert(i, button_id);
                            i
                        }
                    };
                    out.push(PenEvent::Button { index: index.min(255) as u8, pressed });
                }
            }
        }
        if landing {
            out.push(PenEvent::Down);
        }
        if let Some(&(_, newest)) = stamps.iter().max_by_key(|(_, s)| *s) {
            for (i, stamp) in stamps {
                if let Some(PenEvent::Move { age, .. }) = out.get_mut(i).filter(|_| i >= first) {
                    *age = if newest > stamp { (newest - stamp).as_secs_f64().min(0.25) } else { 0.0 };
                }
            }
        }
    }

    fn devices(&self) -> Vec<String> {
        let mut out: Vec<String> =
            self.manager.tablets().iter().map(|t| t.name.clone().unwrap_or_else(|| "Unnamed tablet".to_owned())).collect();
        for tool in self.manager.tools() {
            let kind = tool.tool_type.map_or("tool", |t| match t {
                Type::Eraser => "eraser",
                Type::Mouse | Type::Lens => "puck",
                Type::Finger => "finger",
                _ => "pen",
            });
            let mut caps = Vec::new();
            if tool.axes.pressure.is_some() {
                caps.push("pressure");
            }
            if tool.axes.tilt.is_some() {
                caps.push("tilt");
            }
            out.push(format!("  {} ({kind}; {})", tool.name.as_deref().unwrap_or("stylus"), caps.join(", ")));
        }
        out
    }

    fn poll_interval(&self, pen_near: bool) -> Option<Duration> {
        // The library says when there is something to hear. Only a pen that
        // goes without saying so has to be looked after (see `Tablet::pump`).
        (pen_near && !self.drives_pointer).then_some(Duration::from_millis(500))
    }
}
