//! Asking the system for the colour profile of the screen that a window is on.
//!
//! X11, Windows and macOS tell, and leave it to the program to convert for
//! it. On Wayland the compositor converts what it takes to be sRGB, so there
//! is nothing to ask for.

use raw_window_handle::RawWindowHandle;

/// The ICC profile set up for the screen that shows most of the window.
pub fn profile(window: RawWindowHandle) -> Option<Vec<u8>> {
    let found = ask(window)?;
    // The shortest there can be is a header and a count of parts.
    (found.len() > 132 && found.len() < 64 << 20).then_some(found)
}

/// The root window's property `_ICC_PROFILE` is the first monitor's; those
/// of others have their number after the name.
#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
fn ask(window: RawWindowHandle) -> Option<Vec<u8>> {
    use x11rb::connection::Connection;
    use x11rb::protocol::randr::ConnectionExt as _;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};
    let window = match window {
        RawWindowHandle::Xlib(h) => h.window as u32,
        RawWindowHandle::Xcb(h) => h.window.get(),
        _ => return None,
    };
    let (conn, screen) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots[screen].root;
    let monitors = || {
        let list = conn.randr_get_monitors(root, true).ok()?.reply().ok()?.monitors;
        let size = conn.get_geometry(window).ok()?.reply().ok()?;
        let at = conn.translate_coordinates(window, root, 0, 0).ok()?.reply().ok()?;
        let window = [at.dst_x as i32, at.dst_y as i32, size.width as i32, size.height as i32];
        let monitors: Vec<[i32; 4]> = list.iter().map(|m| [m.x as i32, m.y as i32, m.width as i32, m.height as i32]).collect();
        Some(most_shared(window, &monitors))
    };
    let read = |name: &str| {
        let atom = conn.intern_atom(true, name.as_bytes()).ok()?.reply().ok()?.atom;
        if atom == 0 {
            return None;
        }
        let found = conn.get_property(false, root, atom, AtomEnum::ANY, 0, 16 << 20).ok()?.reply().ok()?;
        (found.format == 8 && !found.value.is_empty()).then_some(found.value)
    };
    match monitors().unwrap_or(0) {
        0 => read("_ICC_PROFILE"),
        n => read(&format!("_ICC_PROFILE_{n}")),
    }
}

/// Which of some rectangles (left, top, width, height) has the most of a
/// window; the first if none has any.
#[cfg(any(test, all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android")))))]
fn most_shared(window: [i32; 4], monitors: &[[i32; 4]]) -> usize {
    let along = |m: &[i32; 4], i: usize| ((window[i] + window[i + 2]).min(m[i] + m[i + 2]) - window[i].max(m[i])).max(0) as i64;
    let mut best = (0, 0);
    for (i, m) in monitors.iter().enumerate() {
        let shared = along(m, 0) * along(m, 1);
        if shared > best.1 {
            best = (i, shared);
        }
    }
    best.0
}

/// The profile of the window's device context, which is a file.
#[cfg(windows)]
fn ask(window: RawWindowHandle) -> Option<Vec<u8>> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
    use windows_sys::Win32::UI::ColorSystem::GetICMProfileW;
    let RawWindowHandle::Win32(handle) = window else { return None };
    let window = handle.hwnd.get() as *mut core::ffi::c_void;
    let mut name = [0u16; 1024];
    let mut len = name.len() as u32;
    // SAFETY: the window is this program's own and open; the context is given
    // back, and the name is written into an array of the length told.
    let found = unsafe {
        let dc = GetDC(window);
        if dc.is_null() {
            return None;
        }
        let found = GetICMProfileW(dc, &mut len, name.as_mut_ptr());
        ReleaseDC(window, dc);
        found != 0
    };
    if !found {
        return None;
    }
    let len = name.iter().position(|c| *c == 0).unwrap_or(name.len());
    std::fs::read(std::ffi::OsString::from_wide(&name[..len])).ok()
}

#[cfg(target_os = "macos")]
fn ask(window: RawWindowHandle) -> Option<Vec<u8>> {
    use objc2::rc::Retained;
    use objc2_app_kit::NSView;
    use objc2_foundation::MainThreadMarker;
    let RawWindowHandle::AppKit(handle) = window else { return None };
    MainThreadMarker::new()?;
    // SAFETY: the handle is the content view of this program's open window,
    // and this is the main thread, where views may be used.
    let view: Retained<NSView> = unsafe { Retained::retain(handle.ns_view.as_ptr().cast()) }?;
    let space = unsafe { view.window()?.screen()?.colorSpace()? };
    let data = unsafe { space.ICCProfileData()? };
    Some(data.bytes().to_vec())
}

#[cfg(not(any(unix, windows)))]
fn ask(_: RawWindowHandle) -> Option<Vec<u8>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_is_on_the_monitor_that_has_the_most_of_it() {
        let monitors = [[0, 0, 1920, 1080], [1920, 0, 2560, 1440]];
        assert_eq!(most_shared([100, 100, 800, 600], &monitors), 0);
        assert_eq!(most_shared([1700, 100, 800, 600], &monitors), 1);
        assert_eq!(most_shared([1300, 100, 800, 600], &monitors), 0);
        // Out of sight, or with no monitors known.
        assert_eq!(most_shared([-5000, 0, 10, 10], &monitors), 0);
        assert_eq!(most_shared([0, 0, 10, 10], &[]), 0);
    }
}
