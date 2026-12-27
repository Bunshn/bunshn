//! Window chrome: no OS title bar. The app's own top rows (sidebar header, thread header, dock
//! header) are the drag area, and the caption buttons sit at the window's top-right. On
//! Windows the OS handles dragging, snapping and the buttons through
//! `WindowControlArea` hit-testing; elsewhere the rows move the window themselves. macOS keeps
//! its native traffic lights.

use gpui_kit::component::{Sizable as _, TitleBar};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::sidebar::icon;
use crate::theme::Palette;

/// Width of one caption button (the Windows size).
const BUTTON_W: f32 = 46.;
/// The header height less its bottom border, so the buttons line up with the header row.
const BUTTON_H: f32 = crate::theme::layout::TOPBAR - 1.;

/// Horizontal space the caption buttons take at the top-right; the rightmost header leaves it
/// free.
pub fn reserved_right() -> f32 {
    if cfg!(target_os = "macos") {
        0.
    } else {
        BUTTON_W * 3.
    }
}

/// Space the macOS traffic lights take at the top-left.
pub fn reserved_left() -> f32 {
    if cfg!(target_os = "macos") { 72. } else { 0. }
}

/// `--instance NAME`: this Bunshn runs beside the normal one, with its own data.
static INSTANCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

pub fn set_instance(name: String) {
    let _ = INSTANCE.set(name);
}

pub fn instance() -> Option<&'static str> {
    INSTANCE.get().map(String::as_str)
}

/// "Bunshn", or "Bunshn (test)" for the instance `test`.
pub fn app_name() -> String {
    instance().map_or("Bunshn".into(), |name| format!("Bunshn ({name})"))
}

pub fn window_options() -> WindowOptions {
    WindowOptions {
        // Not drawn: Alt+Tab, the taskbar and screen readers read it.
        titlebar: Some(TitlebarOptions {
            title: Some(app_name().into()),
            ..TitleBar::title_bar_options()
        }),
        window_min_size: Some(size(px(720.), px(480.))),
        ..TitleBar::window_options()
    }
}

/// Make a part of a header row (its text, the space beside it) drag the window; double-click
/// maximises. Never wrap buttons: on Windows a click inside the area is a title-bar click.
pub fn drag_region(d: Div) -> Div {
    let d = d.debug_selector(|| "drag".into());
    if cfg!(target_os = "windows") {
        d.window_control_area(WindowControlArea::Drag)
    } else {
        d.on_mouse_down(MouseButton::Left, |ev, window, _| {
            if ev.click_count == 2 {
                window.zoom_window();
            } else {
                window.start_window_move();
            }
        })
    }
}

/// Minimise, maximise/restore and close, pinned to the window's top-right.
pub fn caption_buttons(pal: &Palette, window: &Window) -> Option<AnyElement> {
    if cfg!(target_os = "macos") {
        return None;
    }
    let button = |id: &'static str, glyph: &'static str, area: WindowControlArea, close: bool| {
        let (hover_bg, hover_fg) = if close {
            (rgb(0xc42b1c).into(), white())
        } else {
            (pal.foreground.opacity(0.08), pal.foreground)
        };
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .w(px(BUTTON_W))
            .h(px(BUTTON_H))
            .text_color(pal.muted_fg)
            .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
            .active(move |s| s.bg(hover_bg.opacity(0.8)).text_color(hover_fg))
            // Only Max is a caption area on Windows (for the Snap Layouts flyout). GPUI's caption
            // hit test reads the hover state of the last frame, so a first click on a caption
            // area can be lost; the buttons handle their own clicks instead (this also wins over
            // the caption action, as the click stops propagation).
            .when(
                cfg!(target_os = "windows") && area == WindowControlArea::Max,
                |d| d.window_control_area(area),
            )
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                #[cfg(windows)]
                if crate::tray::caption(area) {
                    return;
                }
                match area {
                    WindowControlArea::Min => window.minimize_window(),
                    WindowControlArea::Max => window.zoom_window(),
                    #[cfg(target_os = "linux")]
                    _ => crate::linux::close(window, cx),
                    #[cfg(not(target_os = "linux"))]
                    _ => window.remove_window(),
                }
            })
            .child(
                icon(glyph).with_size(gpui_kit::component::Size::Size(px(crate::theme::glyph::MD))),
            )
    };
    let max_glyph = if window.is_maximized() {
        "window-restore"
    } else {
        "window-maximize"
    };
    Some(
        div()
            .absolute()
            .top_0()
            .right_0()
            .flex()
            .child(button(
                "win-min",
                "window-minimize",
                WindowControlArea::Min,
                false,
            ))
            .child(button("win-max", max_glyph, WindowControlArea::Max, false))
            .child(button(
                "win-close",
                "window-close",
                WindowControlArea::Close,
                true,
            ))
            .into_any_element(),
    )
}
