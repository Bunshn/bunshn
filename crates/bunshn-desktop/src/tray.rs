//! Windows tray icon. Closing the window hides it here, so the server and its agents keep
//! running; the icon reopens the window, and its menu's Quit ends the app (and the server
//! the desktop started). A second launch shows the running instance instead.

use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};

use async_channel::Sender;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentProcessId},
    UI::{
        Shell::{
            NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIIF_NOSOUND, NIM_ADD, NIM_DELETE,
            NIM_MODIFY, NIN_BALLOONUSERCLICK, NOTIFYICONDATAW, Shell_NotifyIconW,
        },
        WindowsAndMessaging::{
            AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
            DispatchMessageW, FLASHW_TIMERNOFG, FLASHW_TRAY, FLASHWINFO, FindWindowW,
            FlashWindowEx, GWLP_HWNDPARENT, GetCursorPos, GetForegroundWindow, GetMessageW,
            GetSystemMetrics, GetWindowThreadProcessId, HICON, IMAGE_ICON, IsIconic,
            IsWindowVisible, IsZoomed, LoadImageW, MF_SEPARATOR, MF_STRING, MSG, PostMessageW,
            RegisterClassW, RegisterWindowMessageW, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE,
            SM_CXSMICON, SM_CYSMICON, SW_HIDE, SW_RESTORE, SW_SHOW, SetForegroundWindow,
            SetWindowLongPtrW, ShowOwnedPopups, ShowWindow, TPM_BOTTOMALIGN, TPM_RIGHTBUTTON,
            TrackPopupMenu, TranslateMessage, WM_APP, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU,
            WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_SYSCOMMAND, WNDCLASSW,
            WS_OVERLAPPED,
        },
    },
};

/// What the tray asks of the app.
pub enum TrayEvent {
    Quit,
    /// A notification balloon was clicked: open this thread, or what it asks.
    Open(
        bunshn_protocol::ThreadId,
        Option<bunshn_protocol::ApprovalId>,
    ),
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
    // Each instance finds only itself.
    wide(&format!(
        "BunshnTray{}",
        crate::chrome::instance().unwrap_or_default()
    ))
}

/// Show an already running Bunshn, if there is one. True when the caller should exit.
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

/// What the window's close button does: hide to the tray (true) or quit.
static CLOSE_TO_TRAY: AtomicBool = AtomicBool::new(true);

pub fn set_close_to_tray(on: bool) {
    CLOSE_TO_TRAY.store(on, Ordering::SeqCst);
}

pub fn close_to_tray() -> bool {
    CLOSE_TO_TRAY.load(Ordering::SeqCst)
}

/// A caption button press, posted to its window so it runs like the system's own (close goes
/// through the window's should-close handler).
pub fn caption(hwnd: HWND, area: gpui_kit::WindowControlArea) {
    use gpui_kit::WindowControlArea as A;
    // SAFETY: `hwnd` is a window of this app; posting never re-enters GPUI mid-update.
    unsafe {
        match area {
            A::Min => PostMessageW(hwnd, WM_SYSCOMMAND, SC_MINIMIZE as usize, 0),
            A::Max if IsZoomed(hwnd) != 0 => {
                PostMessageW(hwnd, WM_SYSCOMMAND, SC_RESTORE as usize, 0)
            }
            A::Max => PostMessageW(hwnd, WM_SYSCOMMAND, SC_MAXIMIZE as usize, 0),
            _ => PostMessageW(hwnd, WM_CLOSE, 0, 0),
        };
    }
}

/// The system's handle of a window; none in tests.
pub fn hwnd(window: &gpui_kit::Window) -> Option<HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get() as HWND),
        _ => None,
    }
}

/// Hide the app window (to the tray), and with it those that are kept above it.
pub fn hide(main: HWND) {
    // SAFETY: `main` is our live window.
    unsafe {
        ShowOwnedPopups(main, 0);
        ShowWindow(main, SW_HIDE);
    }
}

/// Keep `window` above `main`, and only above that: `main` owns it from now on.
pub fn keep_above(main: HWND, window: HWND) {
    // SAFETY: both are live windows of this thread.
    unsafe { SetWindowLongPtrW(window, GWLP_HWNDPARENT, main as isize) };
}

/// On the screen again after [`hide`], with those above it. Any other window stays as it is.
pub fn unhide(hwnd: HWND) {
    // SAFETY: `hwnd` is a live window of this app.
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            ShowWindow(hwnd, SW_SHOW);
            ShowOwnedPopups(hwnd, 1);
        }
    }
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

/// The thread the last balloon names, and what it asks, opened when it is clicked.
type Told = (
    bunshn_protocol::ThreadId,
    Option<bunshn_protocol::ApprovalId>,
);
static BALLOON: std::sync::Mutex<Option<Told>> = std::sync::Mutex::new(None);

/// Show a notification balloon (a toast on Windows 10 and later) from the tray icon, and with
/// `mark` flash the taskbar button while no window of Bunshn is in front.
#[cfg_attr(test, allow(dead_code))]
pub fn balloon(
    title: &str,
    text: &str,
    thread: bunshn_protocol::ThreadId,
    ask: Option<bunshn_protocol::ApprovalId>,
    sound: bool,
    mark: bool,
) {
    let hwnd = TRAY.load(Ordering::SeqCst);
    if hwnd.is_null() {
        return;
    }
    *BALLOON.lock().unwrap_or_else(|e| e.into_inner()) = Some((thread, ask));
    let mut nid = notify_data(hwnd);
    nid.uFlags = NIF_INFO;
    nid.dwInfoFlags = NIIF_INFO | if sound { 0 } else { NIIF_NOSOUND };
    fill(&mut nid.szInfoTitle, title);
    fill(&mut nid.szInfo, text);
    let main = MAIN.load(Ordering::SeqCst);
    // SAFETY: `nid` names our icon; `main` is the app window (or null, then nothing flashes).
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &nid);
        if mark && !main.is_null() && !ours_in_front() {
            FlashWindowEx(&FLASHWINFO {
                cbSize: size_of::<FLASHWINFO>() as u32,
                hwnd: main,
                dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
                uCount: 0,
                dwTimeout: 0,
            });
        }
    }
}

fn ours_in_front() -> bool {
    let mut process = 0;
    // SAFETY: the window in front may be null or gone; then the process stays 0.
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), &mut process);
        process == GetCurrentProcessId()
    }
}

/// Copy `s` into a fixed UTF-16 buffer, cut to fit and NUL-terminated.
fn fill(dst: &mut [u16], s: &str) {
    let n = dst.len() - 1;
    for (d, c) in dst[..n]
        .iter_mut()
        .zip(s.encode_utf16().chain(std::iter::repeat(0)))
    {
        *d = c;
    }
    dst[n] = 0;
}

/// Show the app window again, and those above it, if it is hidden or minimised.
pub fn show_if_hidden() {
    let main = MAIN.load(Ordering::SeqCst);
    let tray = TRAY.load(Ordering::SeqCst);
    if main.is_null() || tray.is_null() {
        return;
    }
    // SAFETY: `main` is the app window; the tray thread shows it.
    unsafe {
        if IsWindowVisible(main) == 0 || IsIconic(main) != 0 {
            PostMessageW(tray, WM_SHOW, 0, 0);
        }
    }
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
        // Those that `hide` hid.
        ShowOwnedPopups(main, 1);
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
    for (d, s) in nid
        .szTip
        .iter_mut()
        .zip(crate::chrome::app_name().encode_utf16())
    {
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
            wide(&crate::chrome::app_name()).as_ptr(),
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
            NIN_BALLOONUSERCLICK => {
                show_main();
                if let Some((id, ask)) = BALLOON.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    send(TrayEvent::Open(id, ask));
                }
            }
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
        let name = crate::chrome::app_name();
        let (open, quit) = (wide(&format!("Open {name}")), wide(&format!("Quit {name}")));
        AppendMenuW(menu, MF_STRING, ID_OPEN, open.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING, ID_QUIT, quit.as_ptr());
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

/// The app icon (resource 1, from `build.rs`) at the tray's size; Windows picks the 16-24 px cut.
fn icon() -> HICON {
    // SAFETY: loads a resource from our own module; a null result just leaves the icon blank.
    unsafe {
        LoadImageW(
            GetModuleHandleW(std::ptr::null()),
            1 as _,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            0,
        ) as HICON
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::WindowControlArea as A;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DestroyWindow, GW_OWNER, GetWindow, IsWindowVisible, PM_REMOVE, PeekMessageW, SW_SHOWNA,
    };

    use super::*;

    /// A window nobody sees.
    fn window() -> HWND {
        let class = wide("STATIC");
        let null = std::ptr::null_mut();
        // SAFETY: a system class; destroyed by the test, on this thread.
        unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                WS_OVERLAPPED,
                0,
                0,
                9,
                9,
                null,
                null,
                null,
                std::ptr::null(),
            )
        }
    }

    /// The commands posted to `hwnd`.
    fn posted(hwnd: HWND) -> Vec<(u32, usize)> {
        // SAFETY: plain data, and a window of this thread.
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        let mut all = Vec::new();
        for of in [WM_SYSCOMMAND, WM_CLOSE] {
            while unsafe { PeekMessageW(&mut msg, hwnd, of, of, PM_REMOVE) } != 0 {
                all.push((msg.message, msg.wParam));
            }
        }
        all
    }

    #[core::prelude::v1::test]
    fn a_caption_button_acts_on_its_own_window() {
        let (main, tool) = (window(), window());
        MAIN.store(main, Ordering::SeqCst);
        caption(tool, A::Min);
        caption(tool, A::Max);
        caption(tool, A::Close);
        let commands = [
            (WM_SYSCOMMAND, SC_MINIMIZE as usize),
            (WM_SYSCOMMAND, SC_MAXIMIZE as usize),
            (WM_CLOSE, 0),
        ];
        assert_eq!(posted(tool), commands);
        assert_eq!(posted(main), []);
        MAIN.store(std::ptr::null_mut(), Ordering::SeqCst);
        // SAFETY: both were made above.
        unsafe { (DestroyWindow(main), DestroyWindow(tool)) };
    }

    /// Settings goes to the tray with the main window, and comes back with it.
    #[core::prelude::v1::test]
    fn a_window_kept_above_the_main_one_hides_with_it() {
        let (main, settings) = (window(), window());
        // SAFETY: both were made above, on this thread.
        let seen = |w| unsafe { IsWindowVisible(w) != 0 };
        unsafe { (ShowWindow(main, SW_SHOWNA), ShowWindow(settings, SW_SHOWNA)) };
        keep_above(main, settings);
        assert_eq!(unsafe { GetWindow(settings, GW_OWNER) }, main);
        hide(main);
        assert!(!seen(main) && !seen(settings));
        unsafe { (ShowWindow(main, SW_SHOWNA), ShowOwnedPopups(main, 1)) };
        assert!(seen(settings));
        // The main one last: it takes the other with it.
        unsafe { (DestroyWindow(settings), DestroyWindow(main)) };
    }
}
