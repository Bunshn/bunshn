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

#[cfg(any(windows, target_os = "linux"))]
use std::time::Duration;

use gpui_kit::*;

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
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG;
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

    use super::{MAX_HEIGHT, NO_WEBRTC, PreviewRect, Reply, Snapshot};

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
            let dir = data_dir.join("webview");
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
            let handle = HasWindowHandle::window_handle(window);
            let Some(parent) = handle.ok().and_then(|h| match h.as_raw() {
                RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
                _ => None,
            }) else {
                return false;
            };
            self.visible.set(false);
            self.send(Cmd::Preview { html, parent }, data_dir).is_ok()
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
            context: WebContext::new(Some(data_dir)),
            webview: None,
            queue: VecDeque::new(),
            current: None,
            count: 0,
            last_used: None,
            preview: None,
            preview_rect: None,
            preview_visible: false,
        };
        loop {
            if inner.webview.is_none() && inner.preview.is_none() && inner.queue.is_empty() {
                let Ok(cmd) = rx.recv() else { break };
                inner.handle(cmd);
            }
            // SAFETY: standard message pump for this thread's windows.
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            while let Ok(cmd) = rx.try_recv() {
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
        inner.close();
    }

    impl Inner {
        fn handle(&mut self, cmd: Cmd) {
            match cmd {
                Cmd::Snapshot(job) => self.queue.push_back(job),
                Cmd::Preview { html, parent } => {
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
                Cmd::ClosePreview => self.preview = None,
            }
            // Place and show (or hide) the preview after any change.
            if let Some(webview) = &self.preview {
                if let Some([x, y, w, h]) = self.preview_rect {
                    let _ = webview.set_bounds(Rect {
                        position: LogicalPosition::new(x as f64, y as f64).into(),
                        size: LogicalSize::new(w.max(1.) as f64, h.max(1.) as f64).into(),
                    });
                }
                let _ = webview.set_visible(self.preview_visible && self.preview_rect.is_some());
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
            // SAFETY: COM calls on this (STA) thread; the stream is owned by the closure.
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
                    let snap = png
                        .map(|png| Snapshot { png, w, h })
                        .map_err(|e| e.to_string());
                    let _ = steps.send(Step::Captured(n, snap));
                    Ok(())
                }));
                webview.webview().CapturePreview(
                    COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
                    &stream,
                    &handler,
                )?;
            }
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
        use std::net::{TcpListener, UdpSocket};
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

        /// Opening a preview runs the callbacks of a card that is being drawn.
        #[test]
        #[ignore = "opens WebView2"]
        fn a_preview_opens_while_cards_are_drawn() {
            let dir = std::env::temp_dir().join("bunshn-html-both");
            let (host, parent) = (Host::default(), create_window().unwrap());
            let (tx, rx) = async_channel::unbounded();
            for i in 0..12 {
                let page = format!("<p style='height:{}px'>card {i}</p>", 100 + i);
                host.request(page.clone(), 400., tx.clone(), &dir);
                let preview = Cmd::Preview { html: page, parent };
                assert!(host.send(preview, &dir).is_ok());
                pump(Duration::from_millis(150));
            }
            pump(Duration::from_secs(3));
            let mut heights = Vec::new();
            while let Ok(card) = rx.try_recv() {
                heights.push(card.unwrap().h);
            }
            assert_eq!(heights.len(), 12);
            assert!(heights.is_sorted(), "{heights:?}");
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
