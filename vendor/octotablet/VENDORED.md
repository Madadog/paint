# Vendored octotablet

This is [octotablet](https://github.com/Fuzzyzilla/octotablet) 0.1.0 as published
on crates.io (MIT, see `LICENSE.txt`), with changes to its
Wayland and Windows back-ends (and an `allow(dead_code)` to keep the build quiet). The examples and
their development dependencies are left out. Changed places are marked
`Vendored:` in the source.

## The changes

### 1. Never bind a newer protocol version than the code knows

`src/platform/wl/mod.rs`: when binding `wl_seat` and `zwp_tablet_manager_v2`
from the registry, the version is clamped to what the compiled-in interface
definitions describe, instead of using whatever the compositor advertises.

Upstream binds at the advertised version. Compositors that implement version 2
of the tablet protocol then send `zwp_tablet_v2.bustype`, which this client
cannot decode; libwayland reports `interface 'zwp_tablet_v2' has no event 5`
and closes the connection. Because the connection is the application window's
own, the program dies at start-up whenever a tablet is plugged in.

### 2. Only listen to tools over the application's window

`src/builder.rs`, `src/platform/wl/mod.rs`, `src/platform/wl/tool_impl.rs`:
the builder passes the window's `wl_surface` on (it used to look only at the
display), and a tool whose `proximity_in` names any other surface is ignored
until it leaves.

Tool positions are relative to the surface the tool is over, and upstream does
not say which that is. Where a program draws its own title bar (winit does on
GNOME), the title bar is a separate surface of the same client: a pen over it
would report positions that land somewhere else in the window.

### 3. Hide the tool's cursor

`src/platform/wl/tool_impl.rs`: on `proximity_in` the tool's cursor is set to
nothing (`zwp_tablet_tool_v2.set_cursor` with no surface).

A tablet tool has a cursor separate from the mouse pointer's, which the client
is expected to set. What shows when it does not differs between compositors
(nothing at all on some), so Specks draws the pen cursor itself and this makes
sure there is exactly one.

### 4. Say when there is something to pump for

`src/builder.rs`, `src/platform/wl/mod.rs`, `src/platform/ink/`: the builder
takes a `waker`, which is called, from any thread, whenever events arrive.

Upstream has to be polled. A program that otherwise only draws when something
happens then either redraws all the time or notices the pen late. On Wayland a
thread reads the connection along with the window's own event loop (libwayland
lets several do so) and the event queue calls the waker; on Windows the plug-in
does as it adds events to the shared frame.

### 5. Barrel buttons are let go of on Windows

`src/platform/ink/com_impl.rs`: `StylusButtonUp` reported the button as pressed.

## Tests

`src/tablet/wayland_tests.rs` in the main crate runs the back-end against a
mock compositor: the version 2 crash, pen input (position, pressure, tilt,
eraser, buttons, timing), the other surfaces, the cursor, and the waker. What
is done for Windows is compiled there but has no test.

## Dropping this

When upstream releases a version that binds safely, the first change is no
longer needed; the others would have to be offered upstream or kept. To
return to the published crate, delete this directory and the
`[patch.crates-io]` entry in the top-level `Cargo.toml`.
