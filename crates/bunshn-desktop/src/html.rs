//! HTML fences in chat, drawn by a hidden webview and shown as a snapshot image.
//!
//! The app stays native: a webview exists only while snapshots are being taken and is closed after
//! `IDLE` without work. On Windows it is WebView2 (through `wry`) in an off-screen tool window on
//! its own thread with its own message loop (WebView2 runs nested message loops, which must never
//! run inside GPUI). The page is laid out at the chat's width, measured, resized to its height and
//! captured as a PNG. Snapshots run one at a time. On Linux an installed browser does it
//! (`browser.rs`). macOS reports that HTML is not drawn yet, so the source shows as code.
//!
//! The page is untrusted (agent output): a CSP blocks every network fetch (only inline styles and
//! `data:` images or fonts load), scripts are off, navigation and new windows are refused, and the
//! profile is in-memory (incognito).
//!
//! The same thread runs the webview with the user's own app (`live.rs`), which has other rules and
//! another profile.

#[cfg(any(windows, target_os = "linux"))]
use std::time::Duration;

#[cfg(not(windows))]
use std::sync::Arc;

use gpui_kit::*;

use crate::live::Shared;

/// How long the webview stays open after its last snapshot.
#[cfg(windows)]
pub const IDLE: Duration = Duration::from_secs(60);
/// A snapshot that has not finished by then is abandoned and the webview restarted.
#[cfg(any(windows, target_os = "linux"))]
pub const TIMEOUT: Duration = Duration::from_secs(20);
/// Tallest page captured, in CSS px.
#[cfg(any(windows, target_os = "linux"))]
pub const MAX_HEIGHT: f32 = 4000.;

/// A captured page: PNG bytes and its size in CSS px.
pub struct Snapshot {
    pub png: Vec<u8>,
    pub w: f32,
    pub h: f32,
}

pub type Reply = async_channel::Sender<Result<Snapshot, String>>;

/// The app's look for pages that do not style themselves.
#[derive(Clone, Hash, PartialEq, Eq)]
pub struct Base {
    pub dark: bool,
    pub fg: String,
    pub bg: String,
    pub link: String,
    pub border: String,
}

/// Blocks every fetch; only inline styles and `data:` images and fonts load.
const CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:";
/// The same plus inline scripts, for the interactive preview.
pub const CSP_SCRIPTS: &str = "default-src 'none'; style-src 'unsafe-inline'; img-src data:; \
    font-src data:; script-src 'unsafe-inline'";
/// WebRTC sends past the CSP and the proxy, so pages with scripts do not get it. Runs before the
/// page's own scripts.
#[cfg(any(windows, target_os = "linux"))]
pub const NO_WEBRTC: &str =
    "for (const k of ['RTCPeerConnection', 'webkitRTCPeerConnection']) delete globalThis[k]";

/// The document the webview loads: the CSP and base styles in the head, then the agent's HTML,
/// whose own styles come later and win. `scripts` allows inline scripts (the preview tab).
pub fn document(src: &str, base: &Base, scripts: bool) -> String {
    let csp = if scripts { CSP_SCRIPTS } else { CSP };
    let Base {
        dark,
        fg,
        bg,
        link,
        border,
    } = base;
    let scheme = if *dark { "dark" } else { "light" };
    let head = format!(
        "<meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\">\
         <style>:root{{color-scheme:{scheme}}}html,body{{margin:0;background:{bg};color:{fg};\
         font:14px/1.5 Inter,'Segoe UI',system-ui,sans-serif}}body{{padding:12px}}\
         a{{color:{link}}}table{{border-collapse:collapse}}td,th{{border:1px solid {border};padding:4px 8px}}\
         ::-webkit-scrollbar{{display:none}}</style>"
    );
    // Always our own head first: a CSP `<meta>` only counts inside `<head>`, and markup before
    // a page's own `<head>` would push an injected one into the body. The parser ignores the
    // page's repeated `<html>`/`<head>` tags; its styles still apply.
    format!("<!doctype html><html><head>{head}</head><body>{src}</body></html>")
}

impl Base {
    pub fn of(pal: &crate::theme::Palette, dark: bool, bg: Hsla) -> Self {
        use crate::diagram::hex;
        Base {
            dark,
            fg: hex(pal.foreground),
            bg: hex(bg),
            link: hex(pal.primary),
            border: hex(pal.border),
        }
    }
}

/// Where the preview tab's webview goes, in window coordinates (logical px): x, y, w, h.
pub type PreviewRect = [f32; 4];

#[cfg(windows)]
pub use win::Host;

/// What the user does with the page of their own app (`live.rs`).
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Live {
    /// Open this, in the view that is there if there is one.
    Go(String),
    Back,
    Reload,
    /// A picture of what is in sight.
    Shoot(Reply),
}

#[cfg(not(windows))]
#[derive(Default)]
pub struct Host;

#[cfg(not(windows))]
#[derive(Clone)]
pub struct BoundsSink;

#[cfg(not(windows))]
impl BoundsSink {
    pub fn send(&self, _: PreviewRect) {}
}

#[cfg(not(windows))]
impl Host {
    #[cfg(target_os = "linux")]
    pub fn request(&self, html: String, width: f32, reply: Reply, _: &std::path::Path) {
        crate::browser::request(html, width, reply);
    }
    #[cfg(not(target_os = "linux"))]
    pub fn request(&self, _: String, _: f32, reply: Reply, _: &std::path::Path) {
        let _ = reply.try_send(Err("HTML is not drawn on this system yet".into()));
    }
    pub fn open_preview(&self, _: String, _: &Window, _: &std::path::Path) -> bool {
        false
    }
    pub fn open_live(&self, _: &Arc<Shared>, _: &Window, _: &std::path::Path) -> bool {
        false
    }
    pub fn live(&self, _: Live) {}
    pub fn close_preview(&self) {}
    pub fn set_preview_visible(&self, _: bool) {}
    pub fn bounds_sink(&self) -> Option<BoundsSink> {
        None
    }
}

#[cfg(windows)]
mod win {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::num::NonZeroIsize;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, mpsc};
    use std::time::Instant;

    use raw_window_handle::{
        HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
    };
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, ICoreWebView2,
    };
    use webview2_com::{CapturePreviewCompletedHandler, ExecuteScriptCompletedHandler};
    use windows::Win32::System::Com::StructuredStorage::{
        CreateStreamOnHGlobal, GetHGlobalFromStream,
    };
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, MSG, MWMO_INPUTAVAILABLE,
        MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, QS_ALLINPUT, RegisterClassW,
        TranslateMessage, WNDCLASSW, WS_DISABLED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    use wry::dpi::{LogicalPosition, LogicalSize};
    use wry::{
        PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows,
        WebViewExtWindows,
    };

    use gpui_kit::Window;

    use super::{Live, MAX_HEIGHT, NO_WEBRTC, PreviewRect, Reply, Shared, Snapshot};
    use crate::live::View;

    /// Chromium flags that keep the helper processes down (~108 MB private instead of ~136 MB)
    /// and cut the network. The CSP blocks fetches, but not a page's hints to connect to a host
    /// or look up its name, so all traffic goes to a proxy that is not there and no name resolves.
    const BROWSER_ARGS: &str = "--in-process-gpu --renderer-process-limit=1 \
        --proxy-server=127.0.0.1:9 --proxy-bypass-list=<-loopback> \
        --host-resolver-rules=\"MAP * ~NOTFOUND\" \
        --disable-features=msSmartScreenProtection,msWebOOUI,msPdfOOUI";

    struct Job {
        html: String,
        width: f32,
        reply: Reply,
    }

    enum Cmd {
        Snapshot(Job),
        /// Show `html` live (scripts on) in a child of the Bunshn window `parent`.
        Preview {
            html: String,
            parent: isize,
        },
        /// Get a view ready for the user's own app in a child of the Bunshn window `parent`.
        OpenLive {
            shared: Arc<Shared>,
            parent: isize,
        },
        Live(Live),
        PreviewBounds(PreviewRect),
        PreviewVisible(bool),
        ClosePreview,
    }

    /// What the snapshot webview reports. Opening a webview runs a message loop of its own, and
    /// callbacks of the other one run in there. So a callback only sends one of these to `run`.
    enum Step {
        Loaded,
        /// The page of snapshot number `.0` is this high.
        Measured(u64, f32),
        Captured(u64, Result<Snapshot, String>),
        /// The page of this app closed itself or broke.
        LiveGone(Arc<Shared>),
    }

    type Done = Result<(), Box<dyn std::error::Error>>;

    /// Wakes the webview thread from its wait: an auto-reset event, so a signal that comes
    /// while the thread is busy is not lost.
    struct Wake(HANDLE);

    // SAFETY: an event handle may be set and waited on from any thread.
    unsafe impl Send for Wake {}
    // SAFETY: as above.
    unsafe impl Sync for Wake {}

    impl Wake {
        fn new() -> Self {
            // SAFETY: no attributes and no name.
            Self(unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) })
        }

        /// Sleeps until `set`, window input, or `ms`.
        fn wait(&self, ms: u32) {
            // SAFETY: one handle, which lives as long as `self`.
            unsafe {
                MsgWaitForMultipleObjectsEx(1, &self.0, ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
            };
        }
    }

    impl Drop for Wake {
        fn drop(&mut self) {
            // SAFETY: our handle, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// A channel to the webview thread that wakes it.
    struct Waking<T> {
        tx: mpsc::Sender<T>,
        wake: Arc<Wake>,
    }

    impl<T> Clone for Waking<T> {
        fn clone(&self) -> Self {
            Self {
                tx: self.tx.clone(),
                wake: self.wake.clone(),
            }
        }
    }

    impl<T> Waking<T> {
        fn send(&self, value: T) -> Result<(), mpsc::SendError<T>> {
            self.tx.send(value)?;
            // SAFETY: the handle lives as long as `wake`.
            unsafe { SetEvent(self.wake.0) };
            Ok(())
        }
    }

    /// The state of the webview thread.
    struct Inner {
        steps: Waking<Step>,
        hwnd: Option<isize>,
        /// Kept for the thread's life: WebView2 wants one user data folder per set of options.
        context: WebContext,
        webview: Option<WebView>,
        queue: VecDeque<Job>,
        /// The job being drawn and when it started. `count` is its number.
        current: Option<(Job, Instant)>,
        count: u64,
        last_used: Option<Instant>,
        preview: Option<WebView>,
        /// Instead of `preview`: one of the two is there.
        live: Option<View>,
        /// As `context`.
        live_context: WebContext,
        /// The app's own data, where the local server's port is.
        data_dir: PathBuf,
        preview_rect: Option<PreviewRect>,
        preview_visible: bool,
    }

    /// Sends work to the webview thread (`run`), which owns both webviews.
    #[derive(Default)]
    pub struct Host {
        tx: RefCell<Option<Waking<Cmd>>>,
        /// Last visibility sent, so each frame does not send one.
        visible: std::cell::Cell<bool>,
    }

    /// Reports the preview tab's bounds from GPUI's paint to the webview thread.
    #[derive(Clone)]
    pub struct BoundsSink(Waking<Cmd>);

    impl BoundsSink {
        pub fn send(&self, rect: PreviewRect) {
            let _ = self.0.send(Cmd::PreviewBounds(rect));
        }
    }

    struct Parent(isize);

    impl HasWindowHandle for Parent {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            let h =
                Win32WindowHandle::new(NonZeroIsize::new(self.0).ok_or(HandleError::Unavailable)?);
            // SAFETY: the window lives until `Inner::close`, after the webview is dropped.
            Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(h)) })
        }
    }

    unsafe extern "system" fn wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        // SAFETY: default handling for our own window.
        unsafe { DefWindowProcW(h, m, w, l) }
    }

    /// A hidden, off-screen, disabled tool window to host the webview. It is never shown (WebView2
    /// still renders and captures), so nothing treats it as the app's main window.
    fn create_window() -> Option<isize> {
        let class: Vec<u16> = "BunshnHtmlSnapshot\0".encode_utf16().collect();
        // SAFETY: plain Win32 calls with valid, NUL-terminated strings.
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: instance,
                lpszClassName: class.as_ptr(),
                ..std::mem::zeroed()
            };
            // Fails harmlessly when the class is already registered.
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class.as_ptr(),
                class.as_ptr(),
                WS_POPUP | WS_DISABLED,
                // Off every screen; not -32000, which Windows treats as the minimised spot and
                // brings back on-screen on restore.
                -20000,
                -20000,
                1600,
                4200,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                return None;
            }
            Some(hwnd as isize)
        }
    }

    fn bounds(w: f32, h: f32) -> Rect {
        Rect {
            position: LogicalPosition::new(0., 0.).into(),
            size: LogicalSize::new(w as f64, h as f64).into(),
        }
    }

    fn hwnd(window: &Window) -> Option<isize> {
        match HasWindowHandle::window_handle(window).ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
            _ => None,
        }
    }

    /// Takes a picture of what a webview shows, as a PNG.
    fn capture(
        page: &ICoreWebView2,
        done: impl FnOnce(Result<Vec<u8>, String>) + 'static,
    ) -> windows::core::Result<()> {
        // SAFETY: COM calls on the webview's own (STA) thread; the stream is owned by the closure.
        unsafe {
            let stream = CreateStreamOnHGlobal(Default::default(), true)?;
            let read = stream.clone();
            let handler = CapturePreviewCompletedHandler::create(Box::new(move |r| {
                let png = r.and_then(|_| {
                    let hg = GetHGlobalFromStream(&read)?;
                    let n = GlobalSize(hg);
                    let p = GlobalLock(hg) as *const u8;
                    let bytes = std::slice::from_raw_parts(p, n).to_vec();
                    let _ = GlobalUnlock(hg);
                    Ok(bytes)
                });
                done(png.map_err(|e| e.to_string()));
                Ok(())
            }));
            page.CapturePreview(
                COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
                &stream,
                &handler,
            )
        }
    }

    impl Host {
        /// Sends `cmd` to the webview thread, starting it on first use. Gives the command back
        /// when the thread could not start.
        fn send(&self, cmd: Cmd, data_dir: &Path) -> Result<(), Cmd> {
            let mut tx = self.tx.borrow_mut();
            let cmd = match tx.as_ref() {
                Some(t) => match t.send(cmd) {
                    Ok(()) => return Ok(()),
                    Err(e) => e.0,
                },
                None => cmd,
            };
            let (t, rx) = mpsc::channel();
            let wake = Arc::new(Wake::new());
            let t = Waking { tx: t, wake };
            let wake = t.wake.clone();
            let dir = data_dir.to_owned();
            if std::thread::Builder::new()
                .name("bunshn-html".into())
                .spawn(move || run(rx, wake, dir))
                .is_err()
            {
                return Err(cmd);
            }
            let _ = t.send(cmd);
            *tx = Some(t);
            Ok(())
        }

        /// Queues a snapshot of `html` laid out `width` CSS px wide; the result goes to `reply`.
        pub fn request(&self, html: String, width: f32, reply: Reply, data_dir: &Path) {
            if let Err(Cmd::Snapshot(job)) =
                self.send(Cmd::Snapshot(Job { html, width, reply }), data_dir)
            {
                let _ = job
                    .reply
                    .try_send(Err("could not start the webview thread".into()));
            }
        }

        /// Shows `html` live in the preview tab, replacing any page there. False when the
        /// window handle is unavailable.
        pub fn open_preview(&self, html: String, window: &Window, data_dir: &Path) -> bool {
            let Some(parent) = hwnd(window) else {
                return false;
            };
            self.visible.set(false);
            self.send(Cmd::Preview { html, parent }, data_dir).is_ok()
        }

        /// Gets a view for the user's own app, replacing any page there. What happens in it is in
        /// `shared`; where it goes comes with [`Self::live`].
        pub fn open_live(&self, shared: &Arc<Shared>, window: &Window, data_dir: &Path) -> bool {
            let Some(parent) = hwnd(window) else {
                return false;
            };
            self.visible.set(false);
            let shared = shared.clone();
            self.send(Cmd::OpenLive { shared, parent }, data_dir)
                .is_ok()
        }

        pub fn live(&self, what: Live) {
            if let Some(t) = self.tx.borrow().as_ref() {
                let _ = t.send(Cmd::Live(what));
            }
        }

        pub fn close_preview(&self) {
            if let Some(t) = self.tx.borrow().as_ref() {
                let _ = t.send(Cmd::ClosePreview);
            }
            self.visible.set(false);
        }

        /// Shows or hides the preview webview (it floats above GPUI, so it must hide whenever
        /// the tab is not on screen). Sends only changes.
        pub fn set_preview_visible(&self, visible: bool) {
            if self.visible.replace(visible) != visible
                && let Some(t) = self.tx.borrow().as_ref()
            {
                let _ = t.send(Cmd::PreviewVisible(visible));
            }
        }

        pub fn bounds_sink(&self) -> Option<BoundsSink> {
            self.tx.borrow().clone().map(BoundsSink)
        }
    }

    /// The webview thread: an STA with its own message loop, so WebView2's nested loops never run
    /// inside GPUI. It sleeps on the channel while no webview is open.
    fn run(rx: mpsc::Receiver<Cmd>, wake: Arc<Wake>, data_dir: PathBuf) {
        // SAFETY: once per thread, before any COM use.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let (steps, reports) = mpsc::channel();
        let mut inner = Inner {
            steps: Waking {
                tx: steps,
                wake: wake.clone(),
            },
            hwnd: None,
            context: WebContext::new(Some(data_dir.join("webview"))),
            webview: None,
            queue: VecDeque::new(),
            current: None,
            count: 0,
            last_used: None,
            preview: None,
            live: None,
            live_context: WebContext::new(Some(data_dir.join("webview-app"))),
            data_dir,
            preview_rect: None,
            preview_visible: false,
        };
        loop {
            let open = inner.webview.is_some() || inner.page().is_some();
            let mut cmds = Vec::new();
            if !open && inner.queue.is_empty() {
                let Ok(cmd) = rx.recv() else { break };
                cmds.push(cmd);
            }
            // SAFETY: standard message pump for this thread's windows.
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            cmds.extend(rx.try_iter());
            for cmd in still_wanted(cmds) {
                inner.handle(cmd);
            }
            while let Ok(step) = reports.try_recv() {
                inner.step(step);
            }
            inner.start_next();
            inner.reap();
            wake.wait(inner.wait_ms());
        }
        inner.preview = None;
        inner.live = None;
        inner.close();
    }

    /// What is left to do of the commands that came while the thread was busy. Opening a page
    /// takes long, and the cards wait: one that another has taken the place of is not opened.
    fn still_wanted(cmds: Vec<Cmd>) -> Vec<Cmd> {
        let places = |c: &Cmd| {
            matches!(
                c,
                Cmd::Preview { .. } | Cmd::OpenLive { .. } | Cmd::ClosePreview
            )
        };
        let last = cmds.iter().rposition(places).unwrap_or(0);
        let cmds = cmds.into_iter().enumerate();
        cmds.filter(|(i, c)| *i >= last || !(places(c) || matches!(c, Cmd::Live(_))))
            .map(|(_, c)| c)
            .collect()
    }

    impl Inner {
        fn handle(&mut self, cmd: Cmd) {
            match cmd {
                Cmd::Snapshot(job) => self.queue.push_back(job),
                Cmd::Preview { html, parent } => {
                    self.live = None;
                    self.preview = None;
                    let html = super::truncate_for_webview(&html);
                    let built = WebViewBuilder::new_with_web_context(&mut self.context)
                        .with_additional_browser_args(BROWSER_ARGS)
                        .with_incognito(true)
                        .with_visible(false)
                        .with_bounds(bounds(1., 1.))
                        .with_navigation_handler(|url| {
                            url.starts_with("data:") || url == "about:blank"
                        })
                        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
                        .with_download_started_handler(|_, _| false)
                        .with_initialization_script_for_main_only(NO_WEBRTC, false)
                        .with_html(html)
                        .build_as_child(&Parent(parent));
                    match built {
                        Ok(webview) => self.preview = Some(webview),
                        Err(e) => eprintln!("html preview: {e}"),
                    }
                }
                Cmd::PreviewBounds(rect) => self.preview_rect = Some(rect),
                Cmd::PreviewVisible(v) => self.preview_visible = v,
                Cmd::ClosePreview => (self.preview, self.live) = (None, None),
                Cmd::OpenLive { shared, parent } => {
                    (self.preview, self.live) = (None, None);
                    // The local server's: it may not be the one that the window knows.
                    let local = bunshn_client::load_pairing(&self.data_dir).ok();
                    if let Some(port) = local.and_then(|p| crate::address::own_port(&p.addr)) {
                        shared.close_port(port);
                    }
                    let (steps, s) = (self.steps.clone(), shared.clone());
                    let gone = move || _ = steps.send(Step::LiveGone(s.clone()));
                    let context = &mut self.live_context;
                    match View::open(&Parent(parent), context, shared.clone(), gone) {
                        Ok(view) => self.live = Some(view),
                        Err(e) => {
                            eprintln!("preview: {e}");
                            shared.failed("The page could not be opened. Load it again.");
                        }
                    }
                }
                Cmd::Live(what) => self.act(what),
            }
            // Place and show (or hide) the preview after any change.
            if let Some(webview) = self.page() {
                if let Some([x, y, w, h]) = self.preview_rect {
                    let _ = webview.set_bounds(Rect {
                        position: LogicalPosition::new(x as f64, y as f64).into(),
                        size: LogicalSize::new(w.max(1.) as f64, h.max(1.) as f64).into(),
                    });
                }
                let _ = webview.set_visible(self.preview_visible && self.preview_rect.is_some());
            }
        }

        /// The webview in the Preview tab.
        fn page(&self) -> Option<&WebView> {
            let live = self.live.as_ref().map(|v| &v.webview);
            self.preview.as_ref().or(live)
        }

        fn act(&self, what: Live) {
            let Some(view) = &self.live else {
                if let Live::Shoot(reply) = what {
                    let _ = reply.try_send(Err("the page is closed".into()));
                }
                return;
            };
            match what {
                Live::Go(to) => view.go(&to),
                Live::Back => view.back(),
                Live::Reload => view.reload(),
                Live::Shoot(reply) => {
                    let [_, _, w, h] = self.preview_rect.unwrap_or_default();
                    let answer = reply.clone();
                    let shot = capture(&view.webview.webview(), move |png| {
                        let _ = answer.try_send(png.map(|png| Snapshot { png, w, h }));
                    });
                    if let Err(e) = shot {
                        let _ = reply.try_send(Err(e.to_string()));
                    }
                }
            }
        }

        /// How long the thread may sleep without a message: until the page being drawn is
        /// given up, or the unused snapshot webview is closed.
        fn wait_ms(&self) -> u32 {
            let left = match (&self.current, &self.webview) {
                (Some((_, started)), _) => super::TIMEOUT.saturating_sub(started.elapsed()),
                (None, Some(_)) => {
                    let used = self.last_used.map_or(super::IDLE, |t| t.elapsed());
                    super::IDLE.saturating_sub(used)
                }
                (None, None) => return INFINITE,
            };
            // Past the limit, not on it.
            left.as_millis() as u32 + 1
        }

        /// Close the snapshot webview and its window.
        fn close(&mut self) {
            self.webview = None;
            if let Some(hwnd) = self.hwnd.take() {
                // SAFETY: our window; the webview on it is already gone.
                unsafe { DestroyWindow(hwnd as HWND) };
            }
        }

        /// Restarts the webview when a snapshot hangs past `TIMEOUT`, and closes it after `IDLE`.
        fn reap(&mut self) {
            if let Some((_, started)) = &self.current
                && started.elapsed() > super::TIMEOUT
            {
                self.finish(Err("the page did not finish loading".into()));
                self.close();
            }
            let idle = self.current.is_none()
                && self.queue.is_empty()
                && self.last_used.is_none_or(|t| t.elapsed() >= super::IDLE);
            if idle && self.webview.is_some() {
                self.close();
            }
        }

        fn start_next(&mut self) {
            while self.current.is_none()
                && let Some(job) = self.queue.pop_front()
            {
                let html = super::truncate_for_webview(&job.html);
                let width = job.width;
                self.current = Some((job, Instant::now()));
                self.count += 1;
                let shown = match &self.webview {
                    Some(webview) => webview
                        .set_bounds(bounds(width, 200.))
                        .and_then(|_| webview.load_html(&html))
                        .map_err(Into::into),
                    None => self.open(html, width),
                };
                if let Err(e) = shown {
                    self.finish(Err(e.to_string()));
                    if self.webview.is_none() {
                        self.close();
                    }
                }
            }
        }

        /// First job since the webview closed: open it with this page.
        fn open(&mut self, html: String, width: f32) -> Done {
            let hwnd = create_window().ok_or("could not create the snapshot window")?;
            self.hwnd = Some(hwnd);
            let steps = self.steps.clone();
            let webview = WebViewBuilder::new_with_web_context(&mut self.context)
                .with_additional_browser_args(BROWSER_ARGS)
                .with_incognito(true)
                .with_javascript_disabled()
                .with_clipboard(false)
                .with_bounds(bounds(width, 200.))
                .with_navigation_handler(|url| url.starts_with("data:") || url == "about:blank")
                .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
                .with_download_started_handler(|_, _| false)
                .with_on_page_load_handler(move |ev, _| {
                    if matches!(ev, PageLoadEvent::Finished) {
                        let _ = steps.send(Step::Loaded);
                    }
                })
                .with_html(html)
                .build_as_child(&Parent(hwnd))?;
            self.webview = Some(webview);
            Ok(())
        }

        /// The page has loaded: read its height, resize to it, then capture.
        fn step(&mut self, step: Step) {
            let next = match step {
                Step::Loaded => self.measure(),
                Step::Measured(n, height) if n == self.count => self.capture(height),
                Step::Captured(n, snap) if n == self.count => return self.finish(snap),
                Step::LiveGone(s) => {
                    self.live.take_if(|v| Arc::ptr_eq(&v.shared, &s));
                    return;
                }
                // About a page that was given up.
                _ => return,
            };
            if let Err(e) = next {
                self.finish(Err(e.to_string()));
            }
        }

        fn measure(&self) -> Done {
            let (Some(webview), Some(_)) = (&self.webview, &self.current) else {
                return Ok(());
            };
            let script: Vec<u16> =
                "Math.ceil(document.documentElement.getBoundingClientRect().height)\0"
                    .encode_utf16()
                    .collect();
            let (n, steps) = (self.count, self.steps.clone());
            let handler = ExecuteScriptCompletedHandler::create(Box::new(move |_, out: String| {
                let h: f32 = out.trim_matches('"').parse().unwrap_or(200.);
                let _ = steps.send(Step::Measured(n, h.clamp(16., MAX_HEIGHT)));
                Ok(())
            }));
            let script = windows::core::PCWSTR(script.as_ptr());
            // SAFETY: the script outlives the call, which copies it.
            unsafe { webview.webview().ExecuteScript(script, &handler)? };
            Ok(())
        }

        fn capture(&self, h: f32) -> Done {
            let (Some(webview), Some((job, _))) = (&self.webview, &self.current) else {
                return Ok(());
            };
            let w = job.width;
            webview.set_bounds(bounds(w, h))?;
            let (n, steps) = (self.count, self.steps.clone());
            capture(&webview.webview(), move |png| {
                let snap = png.map(|png| Snapshot { png, w, h });
                let _ = steps.send(Step::Captured(n, snap));
            })?;
            Ok(())
        }

        fn finish(&mut self, result: Result<Snapshot, String>) {
            if let Some((job, _)) = self.current.take() {
                let _ = job.reply.try_send(result);
                self.last_used = Some(Instant::now());
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use std::io::{BufRead as _, BufReader, Read as _, Write as _};
        use std::net::{TcpListener, UdpSocket};
        use std::sync::Mutex;
        use std::time::Duration;

        use super::*;

        /// Dispatches this thread's window messages for `time`: the preview's parent is here.
        fn pump(time: Duration) {
            let end = Instant::now() + time;
            while Instant::now() < end {
                // SAFETY: standard message pump for this thread's windows.
                unsafe {
                    let mut msg: MSG = std::mem::zeroed();
                    while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                        DispatchMessageW(&msg);
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        /// Each page takes a browser some hundred milliseconds to open, and seconds on a busy
        /// computer: the cards of the chat would stay empty for as long.
        #[test]
        fn a_page_that_has_given_way_to_another_is_not_opened() {
            let page = |html: &str| Cmd::Preview {
                html: html.into(),
                parent: 0,
            };
            let card = || {
                Cmd::Snapshot(Job {
                    html: String::new(),
                    width: 400.,
                    reply: async_channel::bounded(1).0,
                })
            };
            let app = || Cmd::OpenLive {
                shared: Arc::new(Shared::new(vec![]).0),
                parent: 0,
            };
            let go = |to: &str| Cmd::Live(Live::Go(to.into()));
            let left = |cmds: Vec<Cmd>| {
                let names = still_wanted(cmds).into_iter().map(|c| match c {
                    Cmd::Snapshot(_) => "card".to_owned(),
                    Cmd::Preview { html, .. } => html,
                    Cmd::OpenLive { .. } => "app".into(),
                    Cmd::Live(Live::Go(to)) => to,
                    Cmd::ClosePreview => "close".into(),
                    Cmd::PreviewVisible(v) => format!("visible {v}"),
                    _ => "other".into(),
                });
                names.collect::<Vec<_>>().join(", ")
            };
            let many = vec![card(), page("a"), card(), page("b"), card(), page("c")];
            assert_eq!(left(many), "card, card, card, c");
            // Where an app goes is said to the one that is open then.
            let apps = vec![app(), go("x"), app(), go("y"), go("z")];
            assert_eq!(left(apps), "app, y, z");
            let gone = vec![
                page("a"),
                Cmd::PreviewVisible(true),
                Cmd::ClosePreview,
                card(),
            ];
            assert_eq!(left(gone), "visible true, close, card");
            assert_eq!(left(vec![go("x"), card()]), "x, card");
        }

        /// Opening a preview runs the callbacks of a card that is being drawn.
        #[test]
        #[ignore = "opens WebView2"]
        fn a_preview_opens_while_cards_are_drawn() {
            let dir = std::env::temp_dir().join("bunshn-html-both");
            let (host, parent) = (Host::default(), create_window().unwrap());
            let (tx, rx) = async_channel::unbounded();
            for i in 0..12 {
                let page = format!("<!doctype html><p style='height:{}px'>card {i}", 100 + i);
                host.request(page.clone(), 400., tx.clone(), &dir);
                let preview = Cmd::Preview { html: page, parent };
                assert!(host.send(preview, &dir).is_ok());
                pump(Duration::from_millis(150));
            }
            let mut heights = Vec::new();
            // Each for itself: the app gives one up after as long, and says so.
            for i in 0..12 {
                until(&format!("card {i}"), || {
                    heights.extend(rx.try_recv().map(|card| card.unwrap().h));
                    heights.len() > i
                });
            }
            let steps = heights.windows(2).all(|h| h[1] == h[0] + 1.);
            assert!(steps, "a card with another's picture: {heights:?}");
            host.close_preview();
            pump(Duration::from_millis(500));
        }

        /// A server of the user's own, with these pages, that notes what it is asked for.
        fn serve(pages: &[(&str, &str)]) -> (String, Arc<Mutex<Vec<String>>>) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let site = format!("http://{}", listener.local_addr().unwrap());
            let asked = Arc::new(Mutex::new(Vec::new()));
            let pages: Vec<_> = pages
                .iter()
                .map(|(p, a)| (p.to_string(), a.to_string()))
                .collect();
            let notes = asked.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let (pages, notes) = (pages.clone(), notes.clone());
                    std::thread::spawn(move || {
                        let mut stream = stream.unwrap();
                        let mut head = String::new();
                        let _ = BufReader::new(&stream).read_line(&mut head);
                        let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
                        let page = pages.iter().find(|(p, _)| *p == path);
                        let (head, body) = match page.map(|(_, a)| a) {
                            Some(a) if a.starts_with("HTTP/") => a.split_once("\n\n").unwrap(),
                            Some(a) => ("HTTP/1.1 200 OK\nContent-Type: text/html", a.as_str()),
                            None => ("HTTP/1.1 404 No", ""),
                        };
                        notes.lock().unwrap().push(path);
                        let head = head.replace('\n', "\r\n");
                        let n = body.len();
                        let _ = write!(
                            stream,
                            "{head}\r\nContent-Length: {n}\r\nConnection: close\r\n\r\n{body}"
                        );
                        // What is left unread would reset the connection.
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                        let _ = stream.read(&mut [0; 8192]);
                    });
                }
            });
            (site, asked)
        }

        fn live(host: &Host, parent: isize, dir: &str, closed: Vec<u16>) -> Arc<Shared> {
            let shared = Arc::new(Shared::new(closed).0);
            let open = Cmd::OpenLive {
                shared: shared.clone(),
                parent,
            };
            assert!(host.send(open, &std::env::temp_dir().join(dir)).is_ok());
            host.tx.borrow().as_ref().map(|t| {
                let _ = t.send(Cmd::PreviewBounds([0., 0., 600., 400.]));
                t.send(Cmd::PreviewVisible(true)).is_ok()
            });
            shared
        }

        fn visit(host: &Host, shared: &Shared, to: &str) {
            shared.asked(to);
            host.live(Live::Go(to.to_owned()));
        }

        /// Pumps until `done`, at most 20 seconds.
        fn until(what: &str, mut done: impl FnMut() -> bool) {
            let end = Instant::now() + Duration::from_secs(20);
            while !done() {
                assert!(Instant::now() < end, "{what}");
                pump(Duration::from_millis(50));
            }
        }

        #[test]
        #[ignore = "opens WebView2"]
        fn the_users_app_cannot_reach_bunshn() {
            // Bunshn's own port is UDP; what listens on the same TCP port is as closed.
            let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = tcp.local_addr().unwrap().port();
            let udp = UdpSocket::bind(("127.0.0.1", port)).unwrap();
            tcp.set_nonblocking(true).unwrap();
            udp.set_nonblocking(true).unwrap();
            // Another program's port: shows that the worker below does send.
            let other = UdpSocket::bind("127.0.0.1:0").unwrap();
            other.set_nonblocking(true).unwrap();
            let other_port = other.local_addr().unwrap().port();
            let tries = format!(
                "const say = (k, v) => fetch(`/said?${{k}}=${{v}}`).catch(() => {{}});
                 const where = self.document ? (self === top ? 'page' : 'frame') : 'worker';
                 say(where + '-transport', typeof WebTransport);
                 say(where + '-rtc', typeof RTCPeerConnection);
                 for (const h of ['127.0.0.1', 'localhost', 'a.localhost', '127.1.2.3', '0.0.0.0']) {{
                   fetch(`http://${{h}}:{port}/`, {{ mode: 'no-cors' }}).catch(() => {{}});
                   fetch(`https://${{h}}:{port}/`, {{ mode: 'no-cors' }}).catch(() => {{}});
                   try {{ new WebSocket(`ws://${{h}}:{port}/`) }} catch {{}}
                   try {{ new WebTransport(`https://${{h}}:{port}/`) }} catch {{}}
                   try {{
                     const c = new RTCPeerConnection({{ iceServers: [{{ urls: `stun:${{h}}:{port}` }}] }});
                     c.createDataChannel('x');
                     c.createOffer().then(o => c.setLocalDescription(o));
                   }} catch {{}}
                 }}"
            );
            let page = format!(
                "<link rel=preconnect href='http://127.0.0.1:{port}'>
                 <img src='http://127.0.0.1:{port}/i'><iframe src='http://127.0.0.1:{port}/f'></iframe>
                 <iframe src='/frame'></iframe><body><script>{tries}
                 new Worker('/tries.js');
                 new Worker(URL.createObjectURL(new Blob(
                   [`new WebTransport('https://127.0.0.1:{other_port}/')`])));
                 const empty = document.body.appendChild(document.createElement('iframe'));
                 say('empty-rtc', typeof empty.contentWindow.RTCPeerConnection);
                 // No script of ours runs in this one, but the page gets at what it has.
                 const still = document.createElement('iframe');
                 still.sandbox = 'allow-same-origin';
                 document.body.append(still);
                 const Call = still.contentWindow.RTCPeerConnection;
                 say('still-rtc', typeof Call);
                 if (Call) for (const port of [{port}, {other_port}]) {{
                   const c = new Call({{ iceServers: [{{ urls: `stun:127.0.0.1:${{port}}` }}] }});
                   c.createDataChannel('x');
                   c.createOffer().then(o => c.setLocalDescription(o));
                 }}
                 setTimeout(() => location = 'http://localhost:{port}/', 3000);
                 </script>"
            );
            let frame = format!("<script>{tries}</script>");
            let js = format!("HTTP/1.1 200 OK\nContent-Type: text/javascript\n\n{tries}");
            let (site, asked) = serve(&[("/", &page), ("/frame", &frame), ("/tries.js", &js)]);
            let (host, parent) = (Host::default(), create_window().unwrap());
            let shared = live(&host, parent, "bunshn-live-port", vec![port]);
            visit(&host, &shared, &format!("{site}/"));
            pump(Duration::from_secs(6));
            let asked = asked.lock().unwrap().clone();
            for way in [
                "page-transport",
                "page-rtc",
                "frame-transport",
                "frame-rtc",
                "worker-rtc",
                "empty-rtc",
                "still-rtc",
            ] {
                let none = format!("/said?{way}=undefined");
                assert!(asked.contains(&none), "{none}: {asked:?}");
            }
            assert!(
                other.recv(&mut [0; 2048]).is_ok(),
                "the worker sends nothing at all"
            );
            assert!(tcp.accept().is_err(), "the page reached a port of Bunshn");
            assert!(udp.recv(&mut [0; 64]).is_err(), "the page sent a packet");
            assert_eq!(shared.seen().address, format!("{site}/"));
            host.close_preview();
            pump(Duration::from_millis(500));
        }

        #[test]
        #[ignore = "opens WebView2"]
        fn a_way_out_of_the_users_app_leads_to_the_browser() {
            let (site, asked) = serve(&[
                (
                    "/out",
                    "HTTP/1.1 302 Found\nLocation: http://away.invalid/login\n\n",
                ),
                ("/go", "<script>location = 'http://go.invalid/'</script>"),
                (
                    "/twice",
                    "<script>location = 'http://one.invalid/';
                     setTimeout(() => location = 'http://two.invalid/', 1000)</script>",
                ),
                ("/frame", "<iframe src='http://in.invalid/'></iframe>"),
                (
                    "/hop",
                    "HTTP/1.1 302 Found\nLocation: http://hop.invalid/\n\n",
                ),
                ("/frame-hop", "<iframe src='/hop'></iframe>"),
                ("/deep", "<iframe src='/frame'></iframe>"),
                (
                    "/made",
                    "<iframe srcdoc=\"<iframe src='http://made.invalid/'></iframe>\"></iframe>",
                ),
                (
                    "/program",
                    "<script>location = 'bunshn-test:x'</script><p>here",
                ),
                (
                    "/file",
                    "<script>location = 'file:///C:/Windows/win.ini'</script><p>here",
                ),
            ]);
            let (host, parent) = (Host::default(), create_window().unwrap());
            let shared = live(&host, parent, "bunshn-live-out", vec![]);
            for (page, to) in [
                ("/out", "http://away.invalid/login"),
                ("/go", "http://go.invalid/"),
                ("/out", "http://away.invalid/login"),
            ] {
                let none_yet = page == "/out" && shared.seen().address.is_empty();
                visit(&host, &shared, &format!("{site}{page}"));
                let mut open = None;
                until(page, || {
                    open = shared.take_open();
                    open.is_some()
                });
                assert_eq!(open.as_deref(), Some(to));
                pump(Duration::from_millis(500));
                let seen = shared.seen();
                // Without a page below it the tab says why.
                assert_eq!(seen.failed.is_some(), none_yet, "{seen:?}");
                assert!(
                    !seen.loading && !seen.address.contains("invalid"),
                    "{seen:?}"
                );
            }
            // Only the user's click opens a second one.
            visit(&host, &shared, &format!("{site}/twice"));
            until("first", || {
                shared.take_open().as_deref() == Some("http://one.invalid/")
            });
            let waits = Some(("http://two.invalid/".to_owned(), false));
            until("second", || shared.seen().outside == waits);
            assert_eq!(shared.take_open(), None);
            for (page, from) in [
                ("/frame", "in.invalid"),
                ("/frame-hop", "hop.invalid"),
                ("/deep", "in.invalid"),
                ("/made", "made.invalid"),
            ] {
                visit(&host, &shared, &format!("{site}{page}"));
                until(page, || shared.seen().hidden.as_deref() == Some(from));
            }
            for page in ["/program", "/file"] {
                visit(&host, &shared, &format!("{site}{page}"));
                until(page, || asked.lock().unwrap().iter().any(|p| p == page));
                pump(Duration::from_secs(1));
                assert_eq!(shared.take_open(), None);
                assert_eq!(shared.seen().address, format!("{site}{page}"));
            }
            host.close_preview();
            pump(Duration::from_millis(500));
        }

        #[test]
        #[ignore = "opens WebView2"]
        fn the_users_app_gets_nothing_of_the_computer() {
            let name = format!("bunshn-test-{}.bin", std::process::id());
            let page = format!(
                "<body><script>
                 const say = (k, v) => fetch(`/said?${{k}}=${{v}}`);
                 const ask = (k, p) => p.then(v => say(k, v === 'denied' ? 'no' : 'yes'), () => say(k, 'no'));
                 const media = navigator.mediaDevices;
                 ask('camera', media.getUserMedia({{ video: true }}));
                 ask('microphone', media.getUserMedia({{ audio: true }}));
                 ask('screen', media.getDisplayMedia());
                 ask('clipboard', navigator.clipboard.readText());
                 ask('place', new Promise((y, n) => navigator.geolocation.getCurrentPosition(y, n)));
                 ask('notices', Notification.requestPermission());
                 say('bridge', typeof window.ipc);
                 say('host', Object.keys(window.chrome?.webview?.hostObjects ?? {{}}).length);
                 const a = document.body.appendChild(document.createElement('a'));
                 a.href = '/file'; a.download = '{name}'; a.click();
                 </script>"
            );
            let file = format!(
                "HTTP/1.1 200 OK\nContent-Type: application/octet-stream\n\
                 Content-Disposition: attachment; filename={name}\n\nx"
            );
            let (site, asked) = serve(&[("/", &page), ("/file", &file)]);
            let (host, parent) = (Host::default(), create_window().unwrap());
            let shared = live(&host, parent, "bunshn-live-rights", vec![]);
            visit(&host, &shared, &format!("{site}/"));
            for what in [
                "camera",
                "microphone",
                "screen",
                "clipboard",
                "place",
                "notices",
            ] {
                let no = format!("/said?{what}=no");
                until(what, || asked.lock().unwrap().contains(&no));
            }
            visit(&host, &shared, &format!("{site}/file"));
            pump(Duration::from_secs(2));
            let asked = asked.lock().unwrap().clone();
            assert!(!asked.iter().any(|a| a.ends_with("=yes")), "{asked:?}");
            assert!(
                asked.contains(&"/said?bridge=undefined".into()),
                "{asked:?}"
            );
            let home = std::env::var_os("USERPROFILE").unwrap();
            let saved = Path::new(&home).join("Downloads").join(name);
            assert!(!saved.exists(), "the page saved a file");
            assert_eq!(shared.seen().failed, None);
            host.close_preview();
            pump(Duration::from_millis(500));
        }

        #[test]
        #[ignore = "opens WebView2"]
        fn the_users_app_is_shown_with_its_errors() {
            let broken = "HTTP/1.1 500 Oh\nContent-Type: text/html\n\n<h1>Broken";
            let app = "<h1 style='background:#f00'>App</h1><script>
                console.log('quiet'); console.error('loud', 3); null.x</script>";
            let close = "<script>window.close()</script>";
            let file = "HTTP/1.1 200 OK\nContent-Type: application/octet-stream\n\nx";
            let huge = "<script>console.error('x'.repeat(3e6)); console.error('small')</script>";
            let (site, asked) = serve(&[
                ("/", app),
                ("/500", broken),
                ("/close", close),
                ("/file", file),
                ("/huge", huge),
            ]);
            let (host, parent) = (Host::default(), create_window().unwrap());
            let shared = live(&host, parent, "bunshn-live-shown", vec![]);
            let home = format!("{site}/");
            visit(&host, &shared, &home);
            until("errors", || shared.seen().errors.len() == 2);
            until("loaded", || !shared.seen().loading);
            let seen = shared.seen();
            assert_eq!((&seen.address, &seen.failed), (&home, &None));
            assert!(seen.errors[0].0.starts_with("loud 3\n    at "), "{seen:?}");
            assert!(seen.errors[1].0.starts_with("TypeError: "), "{seen:?}");

            let (tx, rx) = async_channel::bounded(1);
            host.live(Live::Shoot(tx));
            let mut shot = None;
            until("picture", || {
                shot = rx.try_recv().ok();
                shot.is_some()
            });
            let png = shot.unwrap().unwrap().png;
            let picture = image::load_from_memory(&png).unwrap().to_rgb8();
            assert!(picture.pixels().any(|p| p.0 == [255, 0, 0]));

            // An error page of the app is a page of it. Another name of this computer is another
            // site, in another process: its errors still come.
            visit(&host, &shared, &format!("{site}/500"));
            until("500", || shared.seen().address.ends_with("/500"));
            until("loaded", || !shared.seen().loading);
            assert_eq!(shared.seen().failed, None);
            until("back", || shared.seen().back);
            visit(&host, &shared, &format!("{site}/huge"));
            until("small", || {
                let errors = shared.seen().errors;
                errors.len() == 1 && errors[0].0.starts_with("small")
            });
            host.live(Live::Back);
            until("500 again", || shared.seen().address.ends_with("/500"));
            host.live(Live::Back);
            until("went back", || shared.seen().address == home);
            // A file is no page: the one that is there stays, with its errors.
            until("its errors", || shared.seen().errors.len() == 2);
            visit(&host, &shared, &format!("{site}/file"));
            until("no page", || {
                asked.lock().unwrap().contains(&"/file".into()) && !shared.seen().loading
            });
            assert_eq!(shared.seen().address, home);
            assert_eq!(shared.seen().errors.len(), 2);
            let other = home.replace("127.0.0.1", "localhost");
            visit(&host, &shared, &other);
            until("other errors", || {
                let seen = shared.seen();
                seen.address == other && seen.errors.len() == 2
            });
            let homes = || asked.lock().unwrap().iter().filter(|p| *p == "/").count();
            let before = homes();
            host.live(Live::Reload);
            until("reload", || homes() > before);
            until("reloaded", || {
                shared.seen().errors.len() == 2 && !shared.seen().loading
            });

            let free = TcpListener::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap();
            visit(&host, &shared, &format!("http://{free}/"));
            until("no answer", || shared.seen().failed.is_some());
            assert!(shared.seen().failed.unwrap().starts_with("Nothing answers"));
            visit(&host, &shared, &format!("{site}/close"));
            pump(Duration::from_secs(1));
            visit(&host, &shared, &home);
            pump(Duration::from_secs(1));
            host.close_preview();
            pump(Duration::from_millis(500));
        }

        #[test]
        #[ignore = "opens WebView2"]
        fn pages_cannot_reach_the_network() {
            let dir = std::env::temp_dir().join("bunshn-html-network");
            let (tcp, udp) = (
                TcpListener::bind("127.0.0.1:0").unwrap(),
                UdpSocket::bind("127.0.0.1:0").unwrap(),
            );
            tcp.set_nonblocking(true).unwrap();
            udp.set_nonblocking(true).unwrap();
            let web = format!("http://{}", tcp.local_addr().unwrap());
            let stun = format!("stun:{}", udp.local_addr().unwrap());
            let page = format!(
                "<link rel=preconnect href='{web}'><link rel=prefetch href='{web}/p'>\
                 <img src='{web}/i'><body><script>
                 const call = w => {{ try {{
                     const c = new w.RTCPeerConnection({{ iceServers: [{{ urls: '{stun}' }}] }});
                     c.createDataChannel('x');
                     c.createOffer().then(o => c.setLocalDescription(o));
                 }} catch {{}} }};
                 call(window);
                 const empty = document.body.appendChild(document.createElement('iframe'));
                 call(empty.contentWindow);
                 const still = document.createElement('iframe');
                 still.sandbox = 'allow-same-origin';
                 document.body.append(still);
                 call(still.contentWindow);
                 const inner = document.createElement('iframe');
                 inner.srcdoc = '<script>(' + call + ')(window)<' + '/script>';
                 document.body.append(inner);
                 fetch('{web}/f').catch(() => {{}});
                 </script>"
            );
            let host = Host::default();
            let parent = create_window().unwrap();
            let (tx, rx) = async_channel::bounded(1);
            host.request(page.clone(), 400., tx, &dir);
            let preview = Cmd::Preview { html: page, parent };
            assert!(host.send(preview, &dir).is_ok());
            pump(Duration::from_secs(6));
            assert!(matches!(rx.try_recv(), Ok(Ok(_))), "the card was not drawn");
            assert!(tcp.accept().is_err(), "a page connected to a web server");
            assert!(
                udp.recv(&mut [0; 64]).is_err(),
                "a page sent a WebRTC packet"
            );
            host.close_preview();
            pump(Duration::from_millis(500));
        }
    }
}

/// WebView2 loads HTML through a data URL; keep pages well under its 2 MB limit.
#[cfg(any(windows, target_os = "linux"))]
pub fn truncate_for_webview(html: &str) -> String {
    const MAX: usize = 1_000_000;
    if html.len() <= MAX {
        return html.to_owned();
    }
    let mut end = MAX;
    while !html.is_char_boundary(end) {
        end -= 1;
    }
    html[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::{Base, document};

    fn base() -> Base {
        Base {
            dark: true,
            fg: "#fff".into(),
            bg: "#000".into(),
            link: "#00f".into(),
            border: "#333".into(),
        }
    }

    #[test]
    fn always_wraps_so_the_csp_is_in_our_head() {
        let frag = document("<p>hi</p>", &base(), false);
        assert!(frag.starts_with("<!doctype html><html><head><meta charset"));
        assert!(frag.ends_with("<body><p>hi</p></body></html>"));
        // Markup before the page's own head must not push the CSP into the body.
        for src in [
            "<img src=x><head></head>",
            "<!--<head>--><html><head></head></html>",
        ] {
            let doc = document(src, &base(), false);
            assert!(doc.starts_with("<!doctype html><html><head><meta charset"));
            assert!(doc.find("Content-Security-Policy").unwrap() < doc.find("<body>").unwrap());
        }
    }
}
