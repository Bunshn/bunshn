#![cfg(any(target_os = "linux", target_os = "freebsd"))]
mod linux;

pub use linux::{current_platform, linux_platform};

// Bunshn patch: window zoom.
static ZOOM: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x3f80_0000);

/// Bunshn patch: the factor multiplied into every window's scale factor (1.0 by default).
pub fn zoom() -> f32 {
    f32::from_bits(ZOOM.load(std::sync::atomic::Ordering::Relaxed))
}

/// Bunshn patch: sets the zoom. A window takes it at the start of its next frame, so the caller
/// makes the open ones draw (`App::refresh_windows`).
pub fn set_zoom(zoom: f32) {
    ZOOM.store(zoom.to_bits(), std::sync::atomic::Ordering::Relaxed);
}
