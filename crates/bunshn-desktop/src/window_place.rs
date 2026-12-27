//! Where a window goes when it opens: its place from the last time, or one beside the main window
//! if the monitor is gone. Only sums; `windows.rs` asks the system.
//!
//! Places count in the desktop's pixels, without Bunshn's zoom, from the corner GPUI measures that
//! monitor from.

use std::collections::BTreeMap;

use gpui_kit::{Bounds, DisplayId, Pixels, Point, Size, point, px, size};
use serde::{Deserialize, Serialize};

/// Kept in `desktop.json`, by the window's name.
pub type Places = BTreeMap<String, Place>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Place {
    /// The system's lasting name for the monitor, where it has one.
    #[serde(default)]
    pub monitor: Option<String>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// The rest is then what it goes back to.
    #[serde(default)]
    pub maximized: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Monitor {
    pub id: DisplayId,
    pub name: Option<String>,
    pub all: Bounds<Pixels>,
    /// Without the taskbar and the like.
    pub free: Bounds<Pixels>,
}

/// Where to open a window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub monitor: DisplayId,
    pub bounds: Bounds<Pixels>,
    pub maximized: bool,
}

/// How far below the top of the main window another one starts that has to lie over it: the main
/// window's caption buttons stay in sight.
const BELOW_CAPTION: f32 = crate::theme::layout::TOPBAR;

/// The place from last time. If that is on no screen now, the size from then beside `main`, or in
/// the middle of the first monitor for the main window itself. `first` is the size of a window that
/// was never open; with neither, the system chooses.
pub fn spot(
    saved: Option<&Place>,
    first: Option<Size<Pixels>>,
    main: Option<&Spot>,
    monitors: &[Monitor],
) -> Option<Spot> {
    let maximized = saved.is_some_and(|p| p.maximized);
    if let Some((monitor, bounds)) = saved.and_then(|p| back(p, monitors)) {
        return Some(Spot {
            monitor: monitor.id,
            bounds,
            maximized,
        });
    }
    let size = saved.map(Place::size).or(first)?;
    let of_main = main.and_then(|m| Some((m, monitors.iter().find(|o| o.id == m.monitor)?)));
    let (monitor, bounds) = match of_main {
        Some((main, monitor)) => (monitor, beside(size, main.bounds, monitor.free)),
        None => {
            let monitor = monitors.first()?;
            let bounds = Bounds::centered_at(monitor.free.center(), size);
            (monitor, inside(bounds, monitor.free))
        }
    };
    Some(Spot {
        monitor: monitor.id,
        bounds,
        maximized,
    })
}

/// Its size alone, and if it is maximised, for a system that puts windows where it likes. It is not
/// made to fit: Wayland's screens are measured by their scale rounded up, so they look smaller than
/// they are.
pub fn unplaced(
    saved: Option<&Place>,
    first: Option<Size<Pixels>>,
) -> Option<(Size<Pixels>, bool)> {
    let size = saved.map(Place::size).or(first)?;
    Some((size, saved.is_some_and(|p| p.maximized)))
}

/// The saved place, if some of it is still on its monitor.
fn back<'a>(place: &Place, monitors: &'a [Monitor]) -> Option<(&'a Monitor, Bounds<Pixels>)> {
    let monitor = monitors.iter().find(|m| m.name == place.monitor)?;
    let was = Bounds::new(point(px(place.x), px(place.y)), place.size());
    // GPUI opens a window only where its middle is on the monitor.
    let fits = was.size.width <= monitor.all.size.width
        && was.size.height <= monitor.all.size.height
        && monitor.all.contains(&was.center());
    let bounds = if fits {
        was
    } else if was.intersects(&monitor.all) {
        inside(was, monitor.free)
    } else {
        return None;
    };
    Some((monitor, bounds))
}

/// Right of `main`, or left of it, or over its right edge.
fn beside(size: Size<Pixels>, main: Bounds<Pixels>, free: Bounds<Pixels>) -> Bounds<Pixels> {
    let at = |x, y| inside(Bounds::new(point(x, y), size), free);
    if main.right() + size.width <= free.right() {
        at(main.right(), main.top())
    } else if main.left() - size.width >= free.left() {
        at(main.left() - size.width, main.top())
    } else {
        at(main.right() - size.width, main.top() + px(BELOW_CAPTION))
    }
}

/// Moved, and made smaller if it must be, until it is all in `area`.
fn inside(bounds: Bounds<Pixels>, area: Bounds<Pixels>) -> Bounds<Pixels> {
    let size = bounds.size.min(&area.size);
    let last = area.bottom_right() - point(size.width, size.height);
    let origin: Point<Pixels> = bounds.origin.min(&last).max(&area.origin);
    Bounds::new(origin, size)
}

impl Place {
    fn size(&self) -> Size<Pixels> {
        size(px(self.width), px(self.height))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    fn monitor(id: u64, all: Bounds<Pixels>) -> Monitor {
        let mut free = all;
        free.size.height -= px(40.);
        Monitor {
            id: DisplayId::new(id),
            name: Some(format!("m{id}")),
            all,
            free,
        }
    }

    /// Two beside each other, the second one larger.
    fn two() -> Vec<Monitor> {
        vec![
            monitor(1, rect(0., 0., 1920., 1080.)),
            monitor(2, rect(1920., 0., 2560., 1440.)),
        ]
    }

    fn place(monitor: &str, x: f32, y: f32, width: f32, height: f32) -> Place {
        Place {
            monitor: Some(monitor.into()),
            x,
            y,
            width,
            height,
            maximized: false,
        }
    }

    fn at(monitor: u64, bounds: Bounds<Pixels>) -> Spot {
        Spot {
            monitor: DisplayId::new(monitor),
            bounds,
            maximized: false,
        }
    }

    #[core::prelude::v1::test]
    fn a_window_opens_where_it_was() {
        let main = at(1, rect(0., 0., 1000., 800.));
        let mut was = place("m2", 2000., 100., 700., 600.);
        was.maximized = true;
        let mut want = at(2, rect(2000., 100., 700., 600.));
        want.maximized = true;
        assert_eq!(spot(Some(&was), None, Some(&main), &two()), Some(want));
        // A part of it may hang over the edge, as the user left it.
        let was = place("m1", -200., 100., 700., 600.);
        let want = at(1, rect(-200., 100., 700., 600.));
        assert_eq!(spot(Some(&was), None, Some(&main), &two()), Some(want));
    }

    #[core::prelude::v1::test]
    fn without_its_monitor_a_window_opens_beside_the_main_one_in_its_old_size() {
        let main = at(1, rect(100., 50., 1000., 800.));
        let mut was = place("gone", 2000., 100., 700., 600.);
        let one = &two()[..1];
        let want = at(1, rect(1100., 50., 700., 600.));
        assert_eq!(spot(Some(&was), None, Some(&main), one), Some(want));
        // Maximised there, it is again.
        was.maximized = true;
        let on = spot(Some(&was), None, Some(&main), one).unwrap();
        assert!(on.maximized && on.bounds == want.bounds);
    }

    #[core::prelude::v1::test]
    fn a_place_off_every_screen_counts_as_a_missing_monitor() {
        let main = at(1, rect(100., 50., 1000., 800.));
        let was = place("m1", 5000., 3000., 700., 600.);
        let want = at(1, rect(1100., 50., 700., 600.));
        assert_eq!(spot(Some(&was), None, Some(&main), &two()), Some(want));
    }

    #[core::prelude::v1::test]
    fn the_main_window_without_its_monitor_keeps_its_size_in_the_middle() {
        let was = place("gone", 3000., 100., 1200., 840.);
        let want = at(1, rect(360., 100., 1200., 840.));
        assert_eq!(spot(Some(&was), None, None, &two()), Some(want));
    }

    #[core::prelude::v1::test]
    fn a_window_too_large_for_its_monitor_now_fits_in() {
        // Saved when it had more pixels.
        let was = place("m1", 300., 200., 3000., 2000.);
        let want = at(1, rect(0., 0., 1920., 1040.));
        assert_eq!(spot(Some(&was), None, None, &two()), Some(want));
        // Its middle is off the screen, but a corner is still there.
        let was = place("m1", 1800., 900., 700., 600.);
        let want = at(1, rect(1220., 440., 700., 600.));
        assert_eq!(spot(Some(&was), None, None, &two()), Some(want));
    }

    /// Wayland counts 2560 x 1440 at 125% as 1280 x 720.
    #[core::prelude::v1::test]
    fn without_a_place_to_choose_the_size_is_not_cut_to_the_screen() {
        let mut was = place("m1", 0., 0., 1900., 1000.);
        was.maximized = true;
        let cut = spot(
            Some(&was),
            None,
            None,
            &[monitor(1, rect(0., 0., 1280., 720.))],
        );
        assert!(cut.unwrap().bounds.size.width < px(1900.));
        let whole = size(px(1900.), px(1000.));
        assert_eq!(unplaced(Some(&was), None), Some((whole, true)));
        assert_eq!(unplaced(None, Some(whole)), Some((whole, false)));
        assert_eq!(unplaced(None, None), None);
    }

    #[core::prelude::v1::test]
    fn a_new_window_goes_where_there_is_room_beside_the_main_one() {
        let new = Some(size(px(700.), px(600.)));
        let opens = |main: Bounds<Pixels>| spot(None, new, Some(&at(1, main)), &two()).unwrap();
        let right = opens(rect(100., 50., 1000., 800.));
        assert_eq!(right.bounds, rect(1100., 50., 700., 600.));
        let left = opens(rect(800., 50., 1000., 800.));
        assert_eq!(left.bounds, rect(100., 50., 700., 600.));
        // No room: over its right edge, so the sidebar and the chat stay in sight.
        let over = opens(rect(0., 0., 1920., 1040.));
        assert_eq!(over.bounds, rect(1220., BELOW_CAPTION, 700., 600.));
        assert_eq!(spot(None, None, None, &two()), None, "the system chooses");
    }
}
