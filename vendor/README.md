# Vendored crates

## gpui-pre-windows 0.3.15

GPUI's Windows backend, patched for window zoom (Ctrl/Cmd +, -, 0 in `bunshn-desktop`) and for links. GPUI has
no public zoom, and most of Bunshn's layout is in px, so zoom scales the window's DPI factor:
layout, text rasterisation and mouse hit-testing then all agree.

Changes (search for "Bunshn patch"):

- `src/gpui_windows.rs`: `zoom()` / `set_zoom()`; `set_zoom` sends `WM_BUNSHN_ZOOM_CHANGED` to every
  window of the calling thread.
- `src/window.rs`: the initial scale factor is multiplied by `zoom()`.
- `src/events.rs`: `WM_DPICHANGED` multiplies by `zoom()`; `WM_BUNSHN_ZOOM_CHANGED` re-scales the
  window at its current size.
- `src/platform.rs`: `open_url` opens only http and https. GPUI hands any link to Windows, which
  would run a script a link names; gpui-kit's own popups (editor hover) go through it too.

Upgrading GPUI: copy the new version from `~/.cargo/registry/src/*/gpui-pre-windows-<ver>`
(drop `Cargo.lock`, `.cargo_vcs_info.json`, `Cargo.toml.orig`) and re-apply these changes.

## dirs 5.0.1

A stand-in, not a copy: the two functions `zed-font-kit` (GPUI fonts on Linux and macOS) calls, on
std alone. The real crate links `option-ext` (MPL-2.0), which our licence rule forbids. If a new
zed-font-kit calls another function, the Linux build fails; add it here.
