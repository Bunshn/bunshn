# Vendored crates

## gpui-pre-windows 0.3.15

GPUI's Windows backend, patched for window zoom (Ctrl/Cmd +, -, 0 in `tern-desktop`). GPUI has
no public zoom, and most of Tern's layout is in px, so zoom scales the window's DPI factor:
layout, text rasterisation and mouse hit-testing then all agree.

Changes (search for "Tern patch"):

- `src/gpui_windows.rs`: `zoom()` / `set_zoom()`; `set_zoom` sends `WM_TERN_ZOOM_CHANGED` to every
  window of the calling thread.
- `src/window.rs`: the initial scale factor is multiplied by `zoom()`.
- `src/events.rs`: `WM_DPICHANGED` multiplies by `zoom()`; `WM_TERN_ZOOM_CHANGED` re-scales the
  window at its current size.

Upgrading GPUI: copy the new version from `~/.cargo/registry/src/*/gpui-pre-windows-<ver>`
(drop `Cargo.lock`, `.cargo_vcs_info.json`, `Cargo.toml.orig`) and re-apply these three changes.
