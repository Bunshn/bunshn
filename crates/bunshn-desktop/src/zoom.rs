//! Window zoom (Ctrl/Cmd + `+`, `-`, `0`): scales the whole window, layout and text alike, through
//! the patched GPUI backends (`vendor/README.md`).

use gpui_kit::*;

use crate::BunshnApp;

/// Zoom levels the shortcuts step through.
pub const LEVELS: [f32; 11] = [0.5, 0.67, 0.75, 0.8, 0.9, 1., 1.1, 1.25, 1.5, 1.75, 2.];

/// The level `dir` steps (+1 in, -1 out) from `cur`, staying within `LEVELS`.
pub fn step(cur: f32, dir: i32) -> f32 {
    if dir > 0 {
        LEVELS.iter().copied().find(|l| *l > cur + 0.001)
    } else {
        LEVELS.iter().rev().copied().find(|l| *l < cur - 0.001)
    }
    .unwrap_or(cur)
}

/// Apply `zoom` to every window (and to windows opened later). On Linux an open window takes it
/// with its next frame.
pub fn apply(zoom: f32) {
    let zoom = zoom.clamp(LEVELS[0], LEVELS[LEVELS.len() - 1]);
    #[cfg(windows)]
    gpui_windows::set_zoom(zoom);
    #[cfg(target_os = "linux")]
    gpui_linux::set_zoom(zoom);
    #[cfg(target_os = "macos")]
    gpui_macos::set_zoom(zoom);
}

/// The zoom in every size and place GPUI gives of a window. Without it they are as the system has
/// them.
pub fn now() -> f32 {
    #[cfg(windows)]
    return gpui_windows::zoom();
    #[cfg(target_os = "linux")]
    return gpui_linux::zoom();
    #[cfg(target_os = "macos")]
    return gpui_macos::zoom();
}

/// The zoom in the size of a screen, and in the place a new window is given: Linux counts it in
/// there too, Windows and macOS do not.
pub fn of_screens() -> f32 {
    if cfg!(target_os = "linux") { now() } else { 1. }
}

impl BunshnApp {
    pub(crate) fn zoom_step(&mut self, dir: i32, cx: &mut Context<Self>) {
        self.set_zoom(step(self.settings.zoom, dir), cx);
    }

    pub(crate) fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        if (zoom - self.settings.zoom).abs() < 0.001 {
            return;
        }
        self.settings.zoom = zoom;
        apply(zoom);
        self.save_settings();
        cx.refresh_windows();
    }
}

/// The sums of the macOS backend, which itself builds only there.
#[cfg(test)]
#[path = "../../../vendor/gpui-pre-macos/src/zoom.rs"]
mod mac;

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn a_mac_window_keeps_its_place_on_the_screen_at_every_level() {
        for zoom in LEVELS {
            mac::store(zoom);
            assert_eq!(mac::zoom(), zoom);
            // 1440 points on a Retina screen are 2880 dots, whatever the zoom.
            let (wide, scale) = (mac::to_gpui(1440.), 2. * mac::zoom());
            assert_eq!((wide * scale).round(), 2880.);
            assert!((mac::to_points(wide) - 1440.).abs() < 0.01);
            // The traffic lights (9 from the top, 14 high) stay in the header (40).
            let top = mac::lights_top(9., 14.);
            assert!(
                top >= 0. && top + 14. <= mac::to_points(40.),
                "{zoom}: {top}"
            );
        }
        mac::store(1.);
        assert_eq!(mac::lights_top(9., 14.), 9.);
        mac::store(2.);
        assert_eq!((mac::to_gpui(300.), mac::to_points(150.)), (150., 300.));
    }

    // gpui-kit's glob import has its own `test` attribute.
    #[core::prelude::v1::test]
    fn steps_walk_the_levels_and_stop_at_the_ends() {
        assert_eq!(step(1., 1), 1.1);
        assert_eq!(step(1., -1), 0.9);
        assert_eq!(step(2., 1), 2.);
        assert_eq!(step(0.5, -1), 0.5);
        // An off-level value snaps to the next level in that direction.
        assert_eq!(step(1.05, 1), 1.1);
        assert_eq!(step(1.05, -1), 1.);
    }
}
