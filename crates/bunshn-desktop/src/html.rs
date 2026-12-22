//! HTML fences in chat, drawn by a hidden webview and shown as a snapshot image.
//!
//! The app stays native: a webview exists only while snapshots are being taken and is closed after
//! `IDLE` without work. On Windows it is WebView2 (through `wry`) in an off-screen tool window on
//! its own thread with its own message loop (WebView2 runs nested message loops, which must never
//! run inside GPUI). The page is laid out at the chat's width, measured, resized to its height and
//! captured as a PNG. Snapshots run one at a time. Other platforms report that HTML is not drawn
//! yet, so the source shows as code.
//!
//! The page is untrusted (agent output): a CSP blocks every network fetch (only inline styles and
//! `data:` images or fonts load), scripts are off, navigation and new windows are refused, and the
//! profile is in-memory (incognito).

use std::time::Duration;

use gpui_kit::*;

/// How long the webview stays open after its last snapshot.
pub const IDLE: Duration = Duration::from_secs(60);
/// A snapshot that has not finished by then is abandoned and the webview restarted.
pub const TIMEOUT: Duration = Duration::from_secs(20);
/// Tallest page captured, in CSS px.
const MAX_HEIGHT: f32 = 4000.;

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
const CSP_SCRIPTS: &str = "default-src 'none'; style-src 'unsafe-inline'; img-src data:; \
    font-src data:; script-src 'unsafe-inline'";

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
    pub fn request(&self, _: String, _: f32, reply: Reply, _: &std::path::Path) {
        let _ = reply.try_send(Err("HTML is only drawn on Windows so far".into()));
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
    use std::rc::{Rc, Weak};
    use std::sync::mpsc;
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
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, MSG,
        MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT, RegisterClassW,
        TranslateMessage, WNDCLASSW, WS_DISABLED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    use wry::dpi::{LogicalPosition, LogicalSize};
    use wry::{
        PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows,
        WebViewExtWindows,
    };

    use gpui_kit::Window;

    use super::{MAX_HEIGHT, PreviewRect, Reply, Snapshot};

    /// Chromium flags that keep the helper processes down (~108 MB private instead of ~136 MB)
    /// and cut the network. The CSP blocks fetches, but not a page's hints to connect to a host
    /// or look up its name, so all traffic goes to a proxy that is not there and no name resolves.
    const BROWSER_ARGS: &str = "--in-process-gpu --renderer-process-limit=1 \
        --proxy-server=127.0.0.1:9 --proxy-bypass-list=<-loopback> \
        --host-resolver-rules=\"MAP * ~NOTFOUND\" \
        --disable-features=msSmartScreenProtection,msWebOOUI,msPdfOOUI";

    /// WebRTC sends past the CSP and the proxy, so pages with scripts do not get it. Runs in
    /// every frame before the page's own scripts.
    const NO_WEBRTC: &str =
        "for (const k of ['RTCPeerConnection', 'webkitRTCPeerConnection']) delete globalThis[k]";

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

    #[derive(Default)]
    struct Inner {
        hwnd: Option<isize>,
        /// Kept for the thread's life: WebView2 wants one user data folder per set of options.
        context: Option<WebContext>,
        webview: Option<WebView>,
        queue: VecDeque<Job>,
        /// The job being drawn and when it started.
        current: Option<(Job, Instant)>,
        last_used: Option<Instant>,
        preview: Option<WebView>,
        preview_rect: Option<PreviewRect>,
        preview_visible: bool,
    }

    /// Sends work to the webview thread (`run`), which owns both webviews.
    #[derive(Default)]
    pub struct Host {
        tx: RefCell<Option<mpsc::Sender<Cmd>>>,
        /// Last visibility sent, so each frame does not send one.
        visible: std::cell::Cell<bool>,
    }

    /// Reports the preview tab's bounds from GPUI's paint to the webview thread.
    #[derive(Clone)]
    pub struct BoundsSink(mpsc::Sender<Cmd>);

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

    impl Inner {
        fn close(&mut self) {
            self.webview = None;
            if let Some(hwnd) = self.hwnd.take() {
                // SAFETY: our window; the webview on it is already gone.
                unsafe { DestroyWindow(hwnd as HWND) };
            }
        }

        fn fail_current(&mut self, err: String) {
            if let Some((job, _)) = self.current.take() {
                let _ = job.reply.try_send(Err(err));
            }
            self.last_used = Some(Instant::now());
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
            let dir = data_dir.join("webview");
            if std::thread::Builder::new()
                .name("bunshn-html".into())
                .spawn(move || run(rx, dir))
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
    fn run(rx: mpsc::Receiver<Cmd>, data_dir: PathBuf) {
        // SAFETY: once per thread, before any COM use.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let this = Rc::new(RefCell::new(Inner::default()));
        loop {
            let busy = {
                let i = this.borrow();
                i.webview.is_some()
                    || i.preview.is_some()
                    || i.current.is_some()
                    || !i.queue.is_empty()
            };
            if !busy {
                let Ok(cmd) = rx.recv() else { break };
                handle(&this, cmd, &data_dir);
            }
            while let Ok(cmd) = rx.try_recv() {
                handle(&this, cmd, &data_dir);
            }
            start_next(&this, data_dir.clone());
            // SAFETY: standard message pump for this thread's windows.
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            reap(&this);
            // SAFETY: waits for input or 15 ms; no handles.
            unsafe { MsgWaitForMultipleObjects(0, std::ptr::null(), 0, 15, QS_ALLINPUT) };
        }
        let mut inner = this.borrow_mut();
        inner.preview = None;
        inner.close();
    }

    fn handle(this: &Rc<RefCell<Inner>>, cmd: Cmd, data_dir: &Path) {
        let mut inner = this.borrow_mut();
        match cmd {
            Cmd::Snapshot(job) => inner.queue.push_back(job),
            Cmd::Preview { html, parent } => {
                inner.preview = None;
                let html = super::truncate_for_webview(&html);
                let dir = data_dir.to_path_buf();
                let context = inner
                    .context
                    .get_or_insert_with(|| WebContext::new(Some(dir)));
                let built = WebViewBuilder::new_with_web_context(context)
                    .with_additional_browser_args(BROWSER_ARGS)
                    .with_incognito(true)
                    .with_visible(false)
                    .with_bounds(bounds(1., 1.))
                    .with_navigation_handler(|url| url.starts_with("data:") || url == "about:blank")
                    .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
                    .with_download_started_handler(|_, _| false)
                    .with_initialization_script_for_main_only(NO_WEBRTC, false)
                    .with_html(html)
                    .build_as_child(&Parent(parent));
                match built {
                    Ok(webview) => inner.preview = Some(webview),
                    Err(e) => eprintln!("html preview: {e}"),
                }
            }
            Cmd::PreviewBounds(rect) => inner.preview_rect = Some(rect),
            Cmd::PreviewVisible(v) => inner.preview_visible = v,
            Cmd::ClosePreview => inner.preview = None,
        }
        // Place and show (or hide) the preview after any change.
        if let Some(webview) = &inner.preview {
            if let Some([x, y, w, h]) = inner.preview_rect {
                let _ = webview.set_bounds(Rect {
                    position: LogicalPosition::new(x as f64, y as f64).into(),
                    size: LogicalSize::new(w.max(1.) as f64, h.max(1.) as f64).into(),
                });
            }
            let _ = webview.set_visible(inner.preview_visible && inner.preview_rect.is_some());
        }
    }

    /// Restarts the webview when a snapshot hangs past `TIMEOUT`, and closes it after `IDLE`.
    fn reap(this: &Rc<RefCell<Inner>>) {
        let mut inner = this.borrow_mut();
        if let Some((_, started)) = &inner.current
            && started.elapsed() > super::TIMEOUT
        {
            inner.fail_current("the page did not finish loading".into());
            inner.close();
        }
        let idle = inner.current.is_none()
            && inner.queue.is_empty()
            && inner.last_used.is_none_or(|t| t.elapsed() >= super::IDLE);
        if idle && inner.webview.is_some() {
            inner.close();
        }
    }

    fn start_next(this: &Rc<RefCell<Inner>>, data_dir: PathBuf) {
        let mut inner = this.borrow_mut();
        if inner.current.is_some() {
            return;
        }
        let Some(job) = inner.queue.pop_front() else {
            return;
        };
        let html = super::truncate_for_webview(&job.html);
        let width = job.width;
        inner.current = Some((job, Instant::now()));
        if let Some(webview) = &inner.webview {
            let r = webview
                .set_bounds(bounds(width, 200.))
                .and_then(|_| webview.load_html(&html));
            if let Err(e) = r {
                inner.fail_current(e.to_string());
                drop(inner);
                start_next(this, data_dir);
            }
            return;
        }
        // First job since the webview closed: open it with this page.
        let created = (|| {
            let hwnd = match inner.hwnd {
                Some(h) => h,
                None => {
                    let h = create_window().ok_or("could not create the snapshot window")?;
                    inner.hwnd = Some(h);
                    h
                }
            };
            let weak = Rc::downgrade(this);
            let dir = data_dir.clone();
            let data_dir = data_dir.clone();
            let context = inner
                .context
                .get_or_insert_with(|| WebContext::new(Some(dir)));
            WebViewBuilder::new_with_web_context(context)
                .with_additional_browser_args(BROWSER_ARGS)
                .with_incognito(true)
                .with_javascript_disabled()
                .with_clipboard(false)
                .with_bounds(bounds(width, 200.))
                .with_navigation_handler(|url| url.starts_with("data:") || url == "about:blank")
                .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
                .with_download_started_handler(|_, _| false)
                .with_on_page_load_handler(move |ev, _| {
                    if matches!(ev, PageLoadEvent::Finished)
                        && let Some(this) = weak.upgrade()
                    {
                        measure(&this, data_dir.clone());
                    }
                })
                .with_html(html)
                .build_as_child(&Parent(hwnd))
                .map_err(|e| e.to_string())
        })();
        match created {
            Ok(webview) => inner.webview = Some(webview),
            Err(e) => {
                inner.fail_current(e);
                inner.close();
                drop(inner);
                start_next(this, data_dir);
            }
        }
    }

    /// The page has loaded: read its height, resize to it, then capture.
    fn measure(this: &Rc<RefCell<Inner>>, data_dir: PathBuf) {
        let inner = this.borrow();
        let (Some(webview), Some((job, _))) = (&inner.webview, &inner.current) else {
            return;
        };
        let width = job.width;
        let core = webview.webview();
        drop(inner);
        let weak = Rc::downgrade(this);
        let script: Vec<u16> =
            "Math.ceil(document.documentElement.getBoundingClientRect().height)\0"
                .encode_utf16()
                .collect();
        let handler = ExecuteScriptCompletedHandler::create(Box::new(move |_, out: String| {
            if let Some(this) = weak.upgrade() {
                let h: f32 = out.trim_matches('"').parse().unwrap_or(200.);
                capture(&this, width, h.clamp(16., MAX_HEIGHT), data_dir);
            }
            Ok(())
        }));
        // SAFETY: `script` outlives the call, which copies it.
        let r = unsafe { core.ExecuteScript(windows::core::PCWSTR(script.as_ptr()), &handler) };
        if let Err(e) = r {
            finish(this, Err(e.to_string()), PathBuf::new());
        }
    }

    fn capture(this: &Rc<RefCell<Inner>>, width: f32, height: f32, data_dir: PathBuf) {
        let inner = this.borrow();
        let Some(webview) = &inner.webview else {
            return;
        };
        if let Err(e) = webview.set_bounds(bounds(width, height)) {
            drop(inner);
            finish(this, Err(e.to_string()), data_dir);
            return;
        }
        let core = webview.webview();
        drop(inner);
        let weak: Weak<RefCell<Inner>> = Rc::downgrade(this);
        let r = (|| -> windows::core::Result<()> {
            // SAFETY: COM calls on the main (STA) thread; the stream is owned by the closure.
            unsafe {
                let stream = CreateStreamOnHGlobal(Default::default(), true)?;
                let read = stream.clone();
                let dir = data_dir.clone();
                let handler = CapturePreviewCompletedHandler::create(Box::new(move |r| {
                    let png = r.and_then(|_| {
                        let hg = GetHGlobalFromStream(&read)?;
                        let n = GlobalSize(hg);
                        let p = GlobalLock(hg) as *const u8;
                        let bytes = std::slice::from_raw_parts(p, n).to_vec();
                        let _ = GlobalUnlock(hg);
                        Ok(bytes)
                    });
                    if let Some(this) = weak.upgrade() {
                        let snap = png
                            .map(|png| Snapshot {
                                png,
                                w: width,
                                h: height,
                            })
                            .map_err(|e| e.to_string());
                        finish(&this, snap, dir.clone());
                    }
                    Ok(())
                }));
                core.CapturePreview(
                    COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
                    &stream,
                    &handler,
                )
            }
        })();
        if let Err(e) = r {
            finish(this, Err(e.to_string()), data_dir);
        }
    }

    fn finish(this: &Rc<RefCell<Inner>>, result: Result<Snapshot, String>, data_dir: PathBuf) {
        {
            let mut inner = this.borrow_mut();
            let Some((job, _)) = inner.current.take() else {
                return;
            };
            let _ = job.reply.try_send(result);
            inner.last_used = Some(Instant::now());
        }
        start_next(this, data_dir);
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
#[cfg_attr(not(windows), allow(dead_code))]
fn truncate_for_webview(html: &str) -> String {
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
