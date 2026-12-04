#![cfg(target_os = "windows")]

mod clipboard;
mod destination_list;
mod dialog;
mod direct_manipulation;
mod direct_write;
mod directx_atlas;
mod directx_devices;
mod directx_renderer;
mod dispatcher;
mod display;
mod events;
mod keyboard;
mod platform;
mod system_notifications;
mod system_settings;
mod util;
mod vsync;
mod window;
mod wrapper;

pub(crate) use clipboard::*;
pub(crate) use destination_list::*;
pub(crate) use direct_write::*;
pub(crate) use directx_atlas::*;
pub(crate) use directx_devices::*;
pub(crate) use directx_renderer::*;
pub(crate) use dispatcher::*;
pub(crate) use display::*;
pub(crate) use events::*;
pub(crate) use keyboard::*;
pub(crate) use platform::*;
pub(crate) use system_notifications::*;
pub(crate) use system_settings::*;
pub(crate) use util::*;
pub(crate) use vsync::*;
pub(crate) use window::*;
pub(crate) use wrapper::*;

pub use platform::WindowsPlatform;

// ---- Bunshn patch: window zoom ---------------------------------------------------------------
// A factor multiplied into every window's DPI scale, so GPUI lays out, rasterises and hit-tests
// at the zoomed scale (like a browser's page zoom). See `vendor/README.md`.

static ZOOM: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x3f80_0000);

/// The current zoom factor (1.0 is 100%).
pub fn zoom() -> f32 {
    f32::from_bits(ZOOM.load(std::sync::atomic::Ordering::Relaxed))
}

/// Set the zoom factor and re-scale every window of the calling (main) thread.
pub fn set_zoom(zoom: f32) {
    use windows::Win32::{
        Foundation::{LPARAM, WPARAM},
        System::Threading::GetCurrentThreadId,
        UI::WindowsAndMessaging::{EnumThreadWindows, PostMessageW},
    };
    ZOOM.store(zoom.to_bits(), std::sync::atomic::Ordering::Relaxed);
    // Posted, not sent: the caller is usually inside a GPUI update, where the resize callback
    // could not run.
    unsafe extern "system" fn rescale(hwnd: HWND, _: LPARAM) -> windows::core::BOOL {
        unsafe { PostMessageW(Some(hwnd), WM_BUNSHN_ZOOM_CHANGED, WPARAM(0), LPARAM(0)) }.ok();
        true.into()
    }
    unsafe {
        let _ = EnumThreadWindows(GetCurrentThreadId(), Some(rescale), LPARAM(0));
    }
}

pub(crate) use windows::Win32::Foundation::HWND;
