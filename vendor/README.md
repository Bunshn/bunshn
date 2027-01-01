# Vendored crates

## gpui-pre-windows 0.3.15

GPUI's Windows backend, patched for window zoom (Ctrl/Cmd +, -, 0 in `bunshn-desktop`) and for links. GPUI has
no public zoom, and most of Bunshn's layout is in px, so zoom scales the window's DPI factor:
layout, text rasterisation and mouse hit-testing then all agree.

Changes (search for "Bunshn patch"):

- `src/gpui_windows.rs`: `zoom()` / `set_zoom()`; `set_zoom` sends `WM_BUNSHN_ZOOM_CHANGED` to every
  window of the calling thread.
- `src/window.rs`: the initial scale factor is multiplied by `zoom()`; a window that opens on a
  monitor with another scale is placed again, as `WM_DPICHANGED` resizes it.
- `src/events.rs`: `WM_DPICHANGED` multiplies by `zoom()`; `WM_BUNSHN_ZOOM_CHANGED` re-scales the
  window at its current size and place.
- `src/platform.rs`: `open_url` opens only http and https. GPUI hands any link to Windows, which
  would run a script a link names; gpui-kit's own popups (editor hover) go through it too.

Upgrading GPUI: copy the new version from `~/.cargo/registry/src/*/gpui-pre-windows-<ver>`
(drop `Cargo.lock`, `.cargo_vcs_info.json`, `Cargo.toml.orig`) and re-apply these changes.

## gpui-pre-linux 0.3.15

GPUI's Linux backend, patched for the same window zoom and for links. An open window takes a changed zoom at the
start of its next frame: it keeps its size on the screen, and its size in GPUI's pixels changes.

Changes (search for "Bunshn patch"):

- `src/gpui_linux.rs`: `zoom()` / `set_zoom()`.
- `src/linux/x11/window.rs`: `scale_factor` is the desktop's scale times `zoom()`; `apply_zoom()`,
  called by `refresh()`; `set_size_hints()`, taken out of `X11WindowState::new`.
- `src/linux/x11/client.rs`: `zoomed_scale()` in place of `scale_factor` for places, displays and
  the input method.
- `src/linux/wayland/window.rs`: `scale` is the compositor's scale times the window's `zoom`.
  Everything sent to the compositor goes through `to_surface()`, everything it sends through
  `from_surface()` or a division by `zoom`; `apply_zoom()`, called by `frame()`;
  `set_window_geometry()`, one place for what two had. Popups and layer surfaces (Bunshn opens
  none) stay unzoomed.
- `src/linux/wayland/client.rs`: pointer, scroll and drag places come through `from_surface()`;
  displays are measured in zoomed pixels.
- `src/linux/platform.rs`: `open_url` opens only http and https, as on Windows. A file Bunshn wrote
  itself is opened with `open_with_system`.

Upgrading GPUI: as above.

## gpui-pre-macos 0.3.15

GPUI's macOS backend, patched for the same window zoom and for links. AppKit counts in points and knows nothing of
the zoom; `src/zoom.rs` has the sums, which `bunshn-desktop`'s tests run on every OS.

Changes (search for "Bunshn patch"):

- `src/zoom.rs`: new. `src/gpui_macos.rs` exports `zoom()` / `set_zoom()`.
- `src/window.rs`: `set_zoom()` gives every open window its new scale right after the update that
  asks. `scale_factor`, `bounds`, `content_size`, `resize`, the input method and
  `convert_mouse_position` count in zoomed pixels; the Metal layer, `is_maximized` and the bounds
  kept in full screen stay in points. The traffic lights keep their size and move with the header.
  The smallest window size, the place a window opens at and the displays are without the zoom.
- `src/events.rs`: places come through `convert_mouse_position`; precise scrolling is in zoomed pixels.
- `src/platform.rs`: `open_url` opens only http and https, as on Windows.

Upgrading GPUI: as above.

## dirs 5.0.1

A stand-in, not a copy: the two functions `zed-font-kit` (GPUI fonts on Linux and macOS) calls, on
std alone. The real crate links `option-ext` (MPL-2.0), which our licence rule forbids. If a new
zed-font-kit calls another function, the Linux build fails; add it here.
