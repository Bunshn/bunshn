//! Bunshn patch: window zoom. AppKit counts in points; GPUI's pixels are points divided by the
//! zoom, and its scale factor is the screen's times the zoom. Plain numbers only: Bunshn's tests
//! include this file on every OS.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

static ZOOM: AtomicU32 = AtomicU32::new(0x3f80_0000);

/// The factor multiplied into every window's scale factor (1.0 by default).
pub fn zoom() -> f32 {
    f32::from_bits(ZOOM.load(Relaxed))
}

pub(crate) fn store(zoom: f32) {
    ZOOM.store(zoom.to_bits(), Relaxed);
}

/// Points as GPUI's pixels.
pub(crate) fn to_gpui(points: f64) -> f32 {
    (points / f64::from(zoom())) as f32
}

/// GPUI's pixels as points.
pub(crate) fn to_points(pixels: f32) -> f64 {
    f64::from(pixels) * f64::from(zoom())
}

/// How far from the top the traffic lights go, in points. They keep their size, and their middle
/// moves with the header they are in.
pub(crate) fn lights_top(top: f64, height: f64) -> f64 {
    ((top + height / 2.) * f64::from(zoom()) - height / 2.).max(0.)
}
