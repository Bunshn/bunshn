//! Windows tray icon. Closing the window hides it here, so the server and its agents keep
//! running; the icon reopens the window, and its menu's Quit ends the app (and the server
//! the desktop started). A second launch shows the running instance instead.

use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

use async_channel::Sender;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Shell::{
            NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
        },
        WindowsAndMessaging::{
            AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW,
            DefWindowProcW, DestroyMenu, DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW,
            HICON, IsIconic, LR_DEFAULTCOLOR, MF_SEPARATOR, MF_STRING, MSG, PostMessageW,
            RegisterClassW, RegisterWindowMessageW, SW_HIDE, SW_RESTORE, SW_SHOW,
            SetForegroundWindow, ShowWindow, TPM_BOTTOMALIGN, TPM_RIGHTBUTTON, TrackPopupMenu,
            TranslateMessage, WM_APP, WM_COMMAND, WM_CONTEXTMENU, WM_LBUTTONDBLCLK, WM_LBUTTONUP,
            WM_NULL, WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
        },
    },
};

/// What the tray asks of the app.
pub enum TrayEvent {
    Quit,
}

const WM_TRAY: u32 = WM_APP + 1;
/// Posted by a second launch: show the window.
const WM_SHOW: u32 = WM_APP + 2;
const ID_OPEN: usize = 1;
const ID_QUIT: usize = 2;

static TRAY: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
static MAIN: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static EVENTS: std::sync::OnceLock<Sender<TrayEvent>> = std::sync::OnceLock::new();

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn class() -> Vec<u16> {
    wide("TernTray")
}

/// Show an already running Tern, if there is one. True when the caller should exit.
pub fn show_running_instance() -> bool {
    // SAFETY: plain Win32 calls with valid, NUL-terminated strings.
    unsafe {
        let hwnd = FindWindowW(class().as_ptr(), std::ptr::null());
        !hwnd.is_null() && PostMessageW(hwnd, WM_SHOW, 0, 0) != 0
    }
}

/// Start the tray icon on its own thread. `main` is the app window.
pub fn start(main: HWND, events: Sender<TrayEvent>) {
    MAIN.store(main, Ordering::SeqCst);
    let _ = EVENTS.set(events);
    std::thread::Builder::new()
        .name("tray".into())
        .spawn(|| {
            // SAFETY: the window, its class and the message loop all live on this thread.
            unsafe { run() }
        })
        .ok();
}

/// Hide the app window (to the tray).
pub fn hide(main: HWND) {
    // SAFETY: `main` is our live window.
    unsafe { ShowWindow(main, SW_HIDE) };
}

/// Take the icon off the taskbar before the process exits (it lingers otherwise).
pub fn remove() {
    let hwnd = TRAY.load(Ordering::SeqCst);
    if hwnd.is_null() {
        return;
    }
    let nid = notify_data(hwnd);
    // SAFETY: `nid` names our icon.
    unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
}

fn show_main() {
    let main = MAIN.load(Ordering::SeqCst);
    if main.is_null() {
        return;
    }
    // SAFETY: `main` is the app window; the tray thread just received user input, so it
    // may bring a window to the front.
    unsafe {
        ShowWindow(
            main,
            if IsIconic(main) != 0 {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        SetForegroundWindow(main);
    }
}

fn notify_data(hwnd: HWND) -> NOTIFYICONDATAW {
    // SAFETY: NOTIFYICONDATAW is plain data; all-zero is a valid starting value.
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid
}

unsafe fn add_icon(hwnd: HWND) {
    let mut nid = notify_data(hwnd);
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = icon();
    for (d, s) in nid.szTip.iter_mut().zip("Tern".encode_utf16()) {
        *d = s;
    }
    // SAFETY: `nid` is filled in for our window.
    unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
}

unsafe fn run() {
    // SAFETY: standard window class registration and message loop for this thread.
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let class = class();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: class.as_ptr(),
            // SAFETY: the remaining fields are optional and may be zero.
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);
        TASKBAR_CREATED.store(
            RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
            Ordering::SeqCst,
        );
        // A hidden top-level window (not message-only: the menu needs a foreground window).
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            wide("Tern").as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return;
        }
        TRAY.store(hwnd, Ordering::SeqCst);
        add_icon(hwnd);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let send = |ev| {
        if let Some(tx) = EVENTS.get() {
            let _ = tx.try_send(ev);
        }
    };
    match msg {
        WM_TRAY => match lparam as u32 & 0xffff {
            WM_LBUTTONUP | WM_LBUTTONDBLCLK => show_main(),
            WM_RBUTTONUP | WM_CONTEXTMENU => {
                // SAFETY: a popup menu owned by this thread's window.
                unsafe { menu(hwnd) }
            }
            _ => {}
        },
        WM_SHOW => show_main(),
        WM_COMMAND => match wparam & 0xffff {
            ID_OPEN => show_main(),
            ID_QUIT => send(TrayEvent::Quit),
            _ => {}
        },
        // Explorer restarted: put the icon back.
        m if m != 0 && m == TASKBAR_CREATED.load(Ordering::SeqCst) => {
            // SAFETY: our window.
            unsafe { add_icon(hwnd) }
        }
        // SAFETY: default handling for everything else.
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    0
}

unsafe fn menu(hwnd: HWND) {
    // SAFETY: the menu is created, shown and destroyed here; the window is ours.
    unsafe {
        let menu = CreatePopupMenu();
        AppendMenuW(menu, MF_STRING, ID_OPEN, wide("Open Tern").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING, ID_QUIT, wide("Quit Tern").as_ptr());
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        // Without this the menu does not close when clicking elsewhere.
        SetForegroundWindow(hwnd);
        TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
    }
}

/// A 32px icon drawn here (a white "T" on a blue rounded square), as an in-memory icon
/// resource: BITMAPINFOHEADER, bottom-up BGRA pixels, then an all-zero AND mask.
fn icon() -> HICON {
    const N: i32 = 32;
    let mut res = Vec::with_capacity(40 + 4096 + 128);
    for v in [40u32, N as u32, (N * 2) as u32] {
        res.extend_from_slice(&v.to_le_bytes());
    }
    res.extend_from_slice(&1u16.to_le_bytes()); // planes
    res.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    res.extend_from_slice(&[0; 24]); // compression and the rest
    let inside = |x: i32, y: i32| {
        // Rounded square, radius 7, one pixel margin.
        let (lo, hi, r) = (1, N - 2, 7);
        let cx = x.clamp(lo + r, hi - r);
        let cy = y.clamp(lo + r, hi - r);
        (lo..=hi).contains(&x)
            && (lo..=hi).contains(&y)
            && (x - cx).pow(2) + (y - cy).pow(2) <= r * r
    };
    let letter = |x: i32, y: i32| {
        ((8..=23).contains(&x) && (8..=11).contains(&y))
            || ((14..=17).contains(&x) && (8..=24).contains(&y))
    };
    for row in (0..N).rev() {
        for x in 0..N {
            let px = if letter(x, row) {
                [0xff, 0xff, 0xff, 0xff]
            } else if inside(x, row) {
                [0xf6, 0x82, 0x3b, 0xff] // #3b82f6 as BGRA
            } else {
                [0; 4]
            };
            res.extend_from_slice(&px);
        }
    }
    res.extend_from_slice(&[0; 128]);
    // SAFETY: `res` is a complete icon resource of the stated size.
    unsafe {
        CreateIconFromResourceEx(
            res.as_ptr(),
            res.len() as u32,
            1,
            0x0003_0000,
            N,
            N,
            LR_DEFAULTCOLOR,
        )
    }
}
