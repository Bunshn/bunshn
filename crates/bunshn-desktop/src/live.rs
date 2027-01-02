//! The user's own running app in the Preview tool. It is a real page with the network, unlike an
//! HTML fence (`html.rs`), so it is kept apart from Bunshn and from everything else:
//!
//! - only pages on this computer open (`address.rs`), never a port of Bunshn's own. A link or a
//!   redirect to elsewhere goes to the browser, by itself only once after the user opened a page,
//!   and once for a click.
//! - a profile of its own, in memory, which is gone when the page is closed.
//! - Bunshn listens on UDP only, and a page has no way to send that: no QUIC, WebTransport or WebRTC.
//! - camera, clipboard, files, downloads and the like are refused without a question.
//! - nothing of Bunshn can be called from the page. What it prints is kept as text, and goes into a
//!   message only when the user puts it there (`bunshn_client::review`).
//!
//! The webview runs on the thread of `html.rs`; the window reads what it says in [`Shared`].

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use bunshn_client::words::visible;
use serde_json::Value;

use crate::address::{Go, frame, go};

/// Errors kept of one page, and the longest, in characters.
const ERRORS: usize = 20;
const LONGEST: usize = 4000;
/// The longest address of a page that is shown, and the longest that goes to the browser. A page
/// can make its own of megabytes.
const ADDRESS: usize = 2048;
const OUTSIDE: usize = 8192;
/// A click opens the browser once. WebView2 counts what a page does for some seconds after one as
/// the user's.
const CLICK: Duration = Duration::from_secs(5);

fn cut(text: &str, most: usize) -> String {
    text.chars().take(most).collect()
}

/// What the window shows of the page.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Seen {
    /// Where it is. Empty until the first page has begun to come.
    pub address: String,
    pub back: bool,
    pub loading: bool,
    /// Why there is no page.
    pub failed: Option<String>,
    /// What it printed as an error, and how often. Newest last.
    pub errors: Vec<(String, u32)>,
    /// An address elsewhere that the page led to, and whether the browser got it already.
    pub outside: Option<(String, bool)>,
    /// A part of the page is not shown: it is from here.
    pub hidden: Option<String>,
}

#[derive(Default)]
struct State {
    seen: Seen,
    /// Where it goes, or wanted to go when that failed.
    to: String,
    /// The number of the navigation that goes on.
    nav: Option<u64>,
    closed: Vec<u16>,
    /// The page may open the browser once without a click: some sign in like that.
    may_leave: bool,
    /// When a click last opened the browser.
    left: Option<Instant>,
    /// For the browser, now.
    open: Option<String>,
}

pub struct Shared {
    state: Mutex<State>,
    news: async_channel::Sender<()>,
}

impl Shared {
    /// `closed`: the ports that no page gets. The receiver hears of each change.
    pub fn new(closed: Vec<u16>) -> (Self, async_channel::Receiver<()>) {
        let (news, heard) = async_channel::bounded(1);
        let state = Mutex::new(State {
            closed,
            ..State::default()
        });
        (Self { state, news }, heard)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let out = f(&mut self.state());
        let _ = self.news.try_send(());
        out
    }

    pub fn seen(&self) -> Seen {
        self.state().seen.clone()
    }

    /// Whether the page is kept from all of `ports`.
    pub fn closes(&self, ports: &[u16]) -> bool {
        let state = self.state();
        ports.iter().all(|p| state.closed.contains(p))
    }

    /// Where the page is, or would be.
    pub fn address(&self) -> String {
        let state = self.state();
        match state.seen.failed.is_some() || state.seen.address.is_empty() {
            true => state.to.clone(),
            false => state.seen.address.clone(),
        }
    }

    /// The address that the browser is to open now, once.
    pub fn take_open(&self) -> Option<String> {
        self.state().open.take()
    }

    /// The user opens `to`, or loads it again.
    pub fn asked(&self, to: &str) {
        self.change(|s| {
            s.to = to.to_owned();
            s.may_leave = true;
            s.seen.failed = None;
            s.seen.loading = true;
        });
    }

    /// The user has read where the page led to.
    pub fn outside_done(&self) {
        self.change(|s| s.seen.outside = None);
    }
}

/// What the webview's events do. Apart from the webview, so that it can be tried without one.
#[cfg_attr(not(windows), allow(dead_code))]
impl Shared {
    pub fn failed(&self, why: &str) {
        self.change(|s| {
            s.nav = None;
            s.seen.loading = false;
            s.seen.failed = Some(why.to_owned());
        });
    }

    pub fn close_port(&self, port: u16) {
        self.state().closed.push(port);
    }

    fn closed(&self) -> Vec<u16> {
        self.state().closed.clone()
    }

    /// The page, or a redirect, goes to `to`. Returns whether that happens in the view.
    fn goes(&self, to: &str, nav: u64, by_user: bool) -> bool {
        self.change(|s| {
            let stays = go(to, &s.closed);
            if stays == Go::Here {
                // The webview tries again by itself when nothing answered: no news until it does.
                let to = cut(to, ADDRESS);
                let again = !by_user && s.to == to && s.seen.failed.is_some();
                if !again {
                    s.seen.loading = true;
                    s.seen.failed = None;
                }
                s.to = to;
                s.nav = Some(nav);
                s.seen.outside = None;
                return true;
            }
            // Its end is no failure.
            s.nav = None;
            s.seen.loading = false;
            // With no page below it, the tab would wait for one without end.
            if s.seen.address.is_empty() {
                let why = match &stays {
                    Go::Browser(_) => "This address leads to another site, not to a page here.",
                    _ => "This address cannot be opened here.",
                };
                s.seen.failed = Some(why.to_owned());
            }
            s.leave(stays, by_user);
            false
        })
    }

    /// A part of the page goes to `to`. Returns whether it may.
    fn frame_goes(&self, to: &str) -> bool {
        let may = frame(to, &self.closed());
        if !may {
            let host = url::Url::parse(to).ok();
            let host = host.and_then(|u| u.host_str().map(str::to_owned));
            self.change(|s| s.seen.hidden = Some(host.unwrap_or_else(|| "elsewhere".into())));
        }
        may
    }

    /// The page opens a window. Returns what the view shows instead.
    fn new_window(&self, to: &str, by_user: bool) -> Option<String> {
        self.change(|s| {
            let stays = go(to, &s.closed);
            if stays == Go::Here {
                return by_user.then(|| to.to_owned());
            }
            s.leave(stays, by_user);
            None
        })
    }

    pub fn arrived(&self, address: &str) {
        // Before the first page.
        if address != "about:blank" {
            self.change(|s| s.seen.address = cut(address, ADDRESS));
        }
    }

    /// Another page is there: what the last one said is over.
    fn begins(&self) {
        self.change(|s| {
            s.seen.errors.clear();
            s.seen.hidden = None;
        });
    }

    fn ended(&self, nav: u64, end: End) {
        self.change(|s| {
            if s.nav != Some(nav) {
                return;
            }
            s.nav = None;
            s.seen.loading = false;
            match end {
                End::Came => s.seen.failed = None,
                End::Failed(why) => {
                    s.seen.failed = Some(why.to_owned());
                    s.seen.errors.clear();
                }
                End::Stopped if s.seen.address.is_empty() && s.seen.failed.is_none() => {
                    s.seen.failed = Some("There is no page to show at this address.".into());
                }
                End::Stopped => {}
            }
        });
    }

    /// The page printed an error.
    fn error(&self, text: &str) {
        let mut text = visible(&cut(text, LONGEST + 1));
        if let Some((at, _)) = text.char_indices().nth(LONGEST) {
            text.truncate(at);
            text.push('…');
        }
        self.change(|s| {
            let errors = &mut s.seen.errors;
            let times = match errors.iter().position(|(old, _)| *old == text) {
                Some(ix) => errors.remove(ix).1,
                None => 0,
            };
            errors.push((text, times.saturating_add(1)));
            if errors.len() > ERRORS {
                errors.remove(0);
            }
        });
    }
}

/// How a navigation ended.
#[cfg_attr(not(windows), allow(dead_code))]
enum End {
    Came,
    /// Without a page; the user reads this.
    Failed(&'static str),
    /// It has none by itself, such as a download, or another one took its place.
    Stopped,
}

impl State {
    fn leave(&mut self, to: Go, by_user: bool) {
        let Go::Browser(url) = to else { return };
        if url.len() > OUTSIDE {
            return;
        }
        let clicked = by_user && self.left.is_none_or(|t| t.elapsed() >= CLICK);
        if clicked {
            self.left = Some(Instant::now());
        }
        let now = clicked || std::mem::take(&mut self.may_leave);
        if now {
            self.open = Some(url.clone());
        }
        self.seen.outside = Some((url, now));
    }
}

/// The events of the DevTools protocol in which a page's errors come.
#[cfg_attr(not(windows), allow(dead_code))]
const PRINTS: [&str; 3] = [
    "Runtime.exceptionThrown",
    "Runtime.consoleAPICalled",
    "Log.entryAdded",
];

/// The error that such an event tells of, if it is one.
#[cfg_attr(not(windows), allow(dead_code))]
fn printed(event: &str, params: &str) -> Option<String> {
    let v: Value = serde_json::from_str(params).ok()?;
    let place = |at: &Value| {
        let url = at["url"].as_str().filter(|u| !u.is_empty())?;
        let line = at["lineNumber"].as_u64().map_or(0, |l| l + 1);
        let column = at["columnNumber"].as_u64().map_or(0, |c| c + 1);
        Some(format!("{url}:{line}:{column}"))
    };
    let said = |o: &Value| match (&o["value"], o["description"].as_str()) {
        (Value::String(s), _) => s.clone(),
        (Value::Null, Some(d)) => d.to_owned(),
        (Value::Null, None) => {
            let other = o["unserializableValue"].as_str().or(o["type"].as_str());
            match o["subtype"].as_str() {
                Some("null") => "null".to_owned(),
                _ => other.unwrap_or_default().to_owned(),
            }
        }
        (value, _) => value.to_string(),
    };
    let (text, at) = match event {
        "Runtime.exceptionThrown" => {
            let e = &v["exceptionDetails"];
            let what = match e["exception"]["description"].as_str() {
                Some(d) => d.to_owned(),
                None if e["exception"].is_object() => format!("Uncaught {}", said(&e["exception"])),
                None => e["text"].as_str().unwrap_or("Uncaught").to_owned(),
            };
            (what, place(e))
        }
        "Runtime.consoleAPICalled" => {
            let kind = v["type"].as_str()?;
            if !matches!(kind, "error" | "assert") {
                return None;
            }
            let args = v["args"].as_array()?.iter().map(said);
            let mut text = args.collect::<Vec<_>>().join(" ");
            if kind == "assert" {
                text = format!("Assertion failed: {text}");
            }
            (text, place(&v["stackTrace"]["callFrames"][0]))
        }
        "Log.entryAdded" => {
            let e = &v["entry"];
            // No page asks for its icon, the browser does.
            let icon = e["url"]
                .as_str()
                .is_some_and(|u| u.ends_with("/favicon.ico"));
            if e["level"].as_str() != Some("error") || icon {
                return None;
            }
            let text = e["text"].as_str().unwrap_or_default().to_owned();
            (text, e["url"].as_str().map(str::to_owned))
        }
        _ => return None,
    };
    let at = at.filter(|_| !text.contains("\n    at "));
    Some(match at {
        Some(at) => format!("{text}\n    at {at}"),
        None => text,
    })
}

#[cfg(windows)]
pub use win::View;

#[cfg(windows)]
mod win {
    use std::sync::Arc;

    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::*;
    use windows::core::{BOOL, HSTRING, Interface as _, PWSTR};
    use wry::{PermissionResponse, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows};
    use wry::{WebViewExtWindows as _, raw_window_handle::HasWindowHandle};

    use super::{End, PRINTS, Shared, printed};

    /// The longest event of the developer tools that is read, in UTF-16 units. A page prints what
    /// it likes, and each copy would be Bunshn's memory.
    const EVENT: usize = 256 * 1024;

    type Done<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

    /// Takes away what a page can send UDP with. Workers keep WebTransport, which has no switch:
    /// it does not get to the closed ports either ([`browser_args`]).
    const NO_UDP: &str = "for (const k of ['RTCPeerConnection', 'webkitRTCPeerConnection', \
        'WebTransport']) delete globalThis[k]";

    /// No name or number of any computer leads to the ports of Bunshn.
    fn browser_args(closed: &[u16]) -> String {
        let rules = closed.iter().map(|p| format!("MAP *:{p} ~NOTFOUND"));
        let rules = rules.collect::<Vec<_>>().join(",");
        format!(
            "--disable-quic --host-resolver-rules=\"{rules}\" \
             --disable-features=msSmartScreenProtection,msWebOOUI,msPdfOOUI"
        )
    }

    /// The webview with the user's app.
    pub struct View {
        pub webview: WebView,
        pub shared: Arc<Shared>,
    }

    /// A text that a WebView2 call gives through a pointer.
    fn text(get: impl FnOnce(*mut PWSTR) -> windows::core::Result<()>) -> String {
        let mut p = PWSTR::null();
        match get(&mut p) {
            Ok(()) => take_pwstr(p),
            Err(_) => String::new(),
        }
    }

    fn flag(get: impl FnOnce(*mut BOOL) -> windows::core::Result<()>) -> bool {
        let mut b = BOOL::default();
        get(&mut b).is_ok() && b.as_bool()
    }

    impl View {
        /// Opens an empty view. That fails for a moment after the closed ports have changed: the
        /// browser of the last view still runs, and WebView2 wants one set of arguments for a
        /// profile's folder. `gone`: the page closed itself or broke, and the view is to be dropped.
        pub fn open(
            parent: &impl HasWindowHandle,
            context: &mut WebContext,
            shared: Arc<Shared>,
            gone: impl Fn() + Clone + 'static,
        ) -> Done<Self> {
            let webview = WebViewBuilder::new_with_web_context(context)
                .with_additional_browser_args(browser_args(&shared.closed()))
                .with_incognito(true)
                .with_visible(false)
                .with_focused(false)
                .with_devtools(false)
                .with_clipboard(false)
                .with_browser_accelerator_keys(false)
                .with_general_autofill_enabled(false)
                .with_permission_handler(|_| PermissionResponse::Deny)
                .with_download_started_handler(|_, _| false)
                .with_initialization_script_for_main_only(NO_UDP, false)
                .build_as_child(parent)?;
            let view = Self { webview, shared };
            view.listen(gone)?;
            Ok(view)
        }

        /// Everything is in place before the first page: one that cannot be watched is not opened.
        fn listen(&self, gone: impl Fn() + Clone + 'static) -> Done {
            let page = self.webview.webview();
            let shared = || self.shared.clone();
            let mut token = 0;
            // SAFETY: COM calls on the webview's own thread; the handlers own what they use.
            unsafe {
                let settings = page.Settings()?;
                settings.SetAreHostObjectsAllowed(false)?;
                settings.SetIsWebMessageEnabled(false)?;
                settings.SetIsBuiltInErrorPageEnabled(false)?;

                let s = shared();
                let starting = NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    // First, so that nothing that fails here lets it through.
                    args.SetCancel(true)?;
                    let mut nav = 0;
                    args.NavigationId(&mut nav)?;
                    let by_user = flag(|b| args.IsUserInitiated(b));
                    if s.goes(&text(|p| args.Uri(p)), nav, by_user) {
                        args.SetCancel(false)?;
                    }
                    Ok(())
                }));
                page.add_NavigationStarting(&starting, &mut token)?;

                let s = shared();
                let framed = NavigationStartingEventHandler::create(Box::new(
                    move |_, args: Option<ICoreWebView2NavigationStartingEventArgs>| {
                        let Some(args) = args else { return Ok(()) };
                        args.SetCancel(true)?;
                        if s.frame_goes(&text(|p| args.Uri(p))) {
                            args.SetCancel(false)?;
                        }
                        Ok(())
                    },
                ));
                page.add_FrameNavigationStarting(&framed, &mut token)?;

                let s = shared();
                let opens = NewWindowRequestedEventHandler::create(Box::new(move |page, args| {
                    let Some(args) = args else { return Ok(()) };
                    args.SetHandled(true)?;
                    let by_user = flag(|b| args.IsUserInitiated(b));
                    let here = s.new_window(&text(|p| args.Uri(p)), by_user);
                    if let (Some(to), Some(page)) = (here, page) {
                        page.Navigate(&HSTRING::from(to))?;
                    }
                    Ok(())
                }));
                page.add_NewWindowRequested(&opens, &mut token)?;

                // `mailto:`, `vscode:` and every other program of this computer.
                let launches =
                    LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, args| {
                        args.map_or(Ok(()), |a| a.SetCancel(true))
                    }));
                let newer = page.cast::<ICoreWebView2_18>()?;
                newer.add_LaunchingExternalUriScheme(&launches, &mut token)?;
                let captures = ScreenCaptureStartingEventHandler::create(Box::new(|_, args| {
                    let Some(args) = args else { return Ok(()) };
                    args.SetCancel(true)?;
                    args.SetHandled(true)
                }));
                let newer = page.cast::<ICoreWebView2_27>()?;
                newer.add_ScreenCaptureStarting(&captures, &mut token)?;

                let s = shared();
                let source = SourceChangedEventHandler::create(Box::new(move |page, args| {
                    if args.is_some_and(|a| flag(|b| a.IsNewDocument(b))) {
                        s.begins();
                    }
                    if let Some(page) = page {
                        s.arrived(&text(|p| page.Source(p)));
                    }
                    Ok(())
                }));
                page.add_SourceChanged(&source, &mut token)?;

                // Also when it is loaded again, where the address stays.
                let s = shared();
                let content = ContentLoadingEventHandler::create(Box::new(move |_, _| {
                    s.begins();
                    Ok(())
                }));
                page.add_ContentLoading(&content, &mut token)?;

                let s = shared();
                let history = HistoryChangedEventHandler::create(Box::new(move |page, _| {
                    if let Some(page) = page {
                        let back = flag(|b| page.CanGoBack(b));
                        s.change(|s| s.seen.back = back);
                    }
                    Ok(())
                }));
                page.add_HistoryChanged(&history, &mut token)?;

                let s = shared();
                let ended = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let mut nav = 0;
                    args.NavigationId(&mut nav)?;
                    let mut status = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
                    args.WebErrorStatus(&mut status)?;
                    let well = flag(|b| args.IsSuccess(b));
                    let mut answer = 0;
                    args.cast::<ICoreWebView2NavigationCompletedEventArgs2>()?
                        .HttpStatusCode(&mut answer)?;
                    // An error page of the app is a page too.
                    let end = match well || answer >= 400 {
                        true => End::Came,
                        false => why(status),
                    };
                    s.ended(nav, end);
                    Ok(())
                }));
                page.add_NavigationCompleted(&ended, &mut token)?;

                let (s, g) = (shared(), gone.clone());
                let closes = WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
                    s.failed("The page closed itself.");
                    g();
                    Ok(())
                }));
                page.add_WindowCloseRequested(&closes, &mut token)?;

                let s = shared();
                let broke = ProcessFailedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                    args.ProcessFailedKind(&mut kind)?;
                    if matches!(
                        kind,
                        COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
                            | COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                    ) {
                        s.failed("The page stopped working.");
                        gone();
                    }
                    Ok(())
                }));
                page.add_ProcessFailed(&broke, &mut token)?;

                for event in PRINTS {
                    let s = shared();
                    let hears = DevToolsProtocolEventReceivedEventHandler::create(Box::new(
                        move |_, args| {
                            let Some(args) = args else { return Ok(()) };
                            let mut json = PWSTR::null();
                            args.ParameterObjectAsJson(&mut json)?;
                            if json.is_null() || json.len() > EVENT {
                                drop(CoTaskMemPWSTR::from(json));
                                return Ok(());
                            }
                            if let Some(error) = printed(event, &take_pwstr(json)) {
                                s.error(&error);
                            }
                            Ok(())
                        },
                    ));
                    page.GetDevToolsProtocolEventReceiver(&HSTRING::from(event))?
                        .add_DevToolsProtocolEventReceived(&hears, &mut token)?;
                }
                for on in ["Runtime.enable", "Log.enable"] {
                    let done =
                        CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
                    page.CallDevToolsProtocolMethod(
                        &HSTRING::from(on),
                        &HSTRING::from("{}"),
                        &done,
                    )?;
                }
            }
            Ok(())
        }

        pub fn go(&self, address: &str) {
            if let Err(e) = self.webview.load_url(address) {
                eprintln!("preview: {e}");
                self.shared.failed("The page could not be opened.");
            }
        }

        pub fn back(&self) {
            // SAFETY: a COM call on the webview's own thread.
            let _ = unsafe { self.webview.webview().GoBack() };
        }

        pub fn reload(&self) {
            // SAFETY: as above.
            let _ = unsafe { self.webview.webview().Reload() };
        }
    }

    /// How a navigation ended that brought no page.
    fn why(status: COREWEBVIEW2_WEB_ERROR_STATUS) -> End {
        End::Failed(match status {
            // That one also when nothing listens there.
            COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN
            | COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT
            | COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE
            | COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT
            | COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET
            | COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED
            | COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED => {
                "Nothing answers at this address. Is the app running?"
            }
            COREWEBVIEW2_WEB_ERROR_STATUS_ERROR_HTTP_INVALID_SERVER_RESPONSE => {
                "What answers at this address is not a web page."
            }
            COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT
            | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED
            | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID
            | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED => {
                "This computer does not trust the page's certificate. You can open it in your browser."
            }
            _ => return End::Stopped,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = "http://localhost:3000/";

    fn page() -> Shared {
        let shared = Shared::new(vec![7878]).0;
        shared.asked(APP);
        shared
    }

    #[test]
    fn a_page_opens_the_browser_by_itself_only_once() {
        let s = page();
        assert!(s.goes(APP, 1, false));
        assert!(!s.goes("https://a.example/", 1, false));
        assert_eq!(s.take_open().as_deref(), Some("https://a.example/"));
        assert_eq!(s.take_open(), None);
        // The next one waits for the user, also after the page went on.
        assert!(s.goes(APP, 2, false));
        assert!(!s.goes("https://b.example/", 3, false));
        assert_eq!(s.new_window("https://c.example/", false), None);
        assert_eq!(s.take_open(), None);
        assert_eq!(s.seen().outside, Some(("https://c.example/".into(), false)));
        // A click opens it, one and not many, and the page does not get the address of another
        // program.
        assert!(!s.goes("https://d.example/", 4, true));
        assert_eq!(s.take_open().as_deref(), Some("https://d.example/"));
        assert!(!s.goes("https://more.example/", 4, true));
        assert_eq!(s.take_open(), None);
        assert_eq!(
            s.seen().outside,
            Some(("https://more.example/".into(), false))
        );
        s.state().left = Instant::now().checked_sub(CLICK);
        assert!(!s.goes("https://later.example/", 4, true));
        assert!(s.take_open().is_some());
        assert!(!s.goes("vscode://file/c", 5, true));
        assert!(!s.goes("http://localhost:7878/", 6, true));
        assert_eq!(s.take_open(), None);
        s.asked(APP);
        assert_eq!(s.new_window("https://e.example/", false), None);
        assert_eq!(s.take_open().as_deref(), Some("https://e.example/"));
    }

    #[test]
    fn a_new_window_of_the_app_opens_in_its_place_after_a_click() {
        let s = page();
        let to = "http://localhost:3000/b";
        assert_eq!(s.new_window(to, true).as_deref(), Some(to));
        assert_eq!(s.new_window(to, false), None);
    }

    /// What was refused or has given way to another page ends too, and says nothing about this one.
    #[test]
    fn only_the_page_that_is_awaited_can_fail() {
        let s = page();
        assert!(s.goes(APP, 1, false));
        assert!(s.goes("http://localhost:3000/b", 2, false));
        s.ended(1, End::Failed("no"));
        assert!(s.seen().loading && s.seen().failed.is_none());
        s.arrived("http://localhost:3000/b");
        s.ended(2, End::Came);
        assert!(!s.seen().loading);
        assert!(!s.goes("https://a.example/", 3, false));
        s.ended(3, End::Failed("no"));
        assert_eq!(s.seen().failed, None);
        assert!(s.goes("http://localhost:3001/", 4, false));
        s.ended(4, End::Failed("no"));
        assert_eq!(s.seen().failed.as_deref(), Some("no"));
        assert_eq!(s.address(), "http://localhost:3001/");
        // Tried again by itself: nothing changes until something answers.
        assert!(s.goes("http://localhost:3001/", 5, false));
        s.ended(5, End::Stopped);
        assert_eq!(s.seen().failed.as_deref(), Some("no"));
        assert!(s.goes("http://localhost:3001/", 6, false));
        s.ended(6, End::Came);
        assert_eq!(s.seen().failed, None);
    }

    #[test]
    fn an_address_that_brings_no_page_says_so() {
        for (to, why) in [
            ("https://a.example/", "This address leads to another site"),
            ("http://localhost:7878/", "This address cannot be opened"),
        ] {
            let s = page();
            assert!(s.goes(APP, 1, false));
            assert!(!s.goes(to, 1, false));
            let seen = s.seen();
            assert!(!seen.loading && seen.failed.unwrap().starts_with(why));
            // "Load again" begins where the user did.
            assert_eq!(s.address(), APP);
        }
        let s = page();
        assert!(s.goes(APP, 1, false));
        s.ended(1, End::Stopped);
        assert!(s.seen().failed.unwrap().starts_with("There is no page"));
    }

    #[test]
    fn a_page_cannot_make_an_address_without_end() {
        let s = page();
        let long = format!("{APP}{}", "a".repeat(2_000_000));
        assert!(s.goes(&long, 1, false));
        s.arrived(&long);
        assert_eq!(s.seen().address.len(), ADDRESS);
        assert!(s.state().to.len() <= ADDRESS);
        let out = format!("https://a.example/{}", "a".repeat(2_000_000));
        assert!(!s.goes(&out, 2, true));
        assert_eq!((s.take_open(), s.seen().outside), (None, None));
    }

    #[test]
    fn errors_are_counted_and_do_not_pile_up() {
        let s = page();
        s.error("a\u{202e}b");
        s.error("x");
        s.error("a\u{202e}b");
        let want = [("x".to_owned(), 1), ("a\\u{202e}b".to_owned(), 2)];
        assert_eq!(s.seen().errors, want);
        for n in 0..100 {
            s.error(&format!("{n}{}", "é".repeat(10_000)));
        }
        let errors = s.seen().errors;
        assert_eq!(errors.len(), ERRORS);
        assert!(errors[19].0.starts_with("99"));
        assert!(errors.iter().all(|(e, _)| e.chars().count() <= LONGEST + 1));
        // They are of the page that is there, until another one is.
        assert!(s.goes(APP, 2, false));
        assert_eq!(s.seen().errors.len(), ERRORS);
        s.begins();
        assert!(s.seen().errors.is_empty());
    }

    #[test]
    fn a_pages_errors_are_read_from_the_developer_tools() {
        let thrown = r#"{"exceptionDetails":{"text":"Uncaught","lineNumber":4,"columnNumber":8,
            "url":"http://localhost/a.js","exception":{"type":"object","subtype":"error",
            "description":"TypeError: x is undefined\n    at f (http://localhost/a.js:5:9)"}}}"#;
        let plain = r#"{"exceptionDetails":{"text":"Uncaught","lineNumber":4,"columnNumber":8,
            "url":"http://localhost/a.js","exception":{"type":"string","value":"no"}}}"#;
        let called = |kind: &str| {
            format!(
                r#"{{"type":"{kind}","args":[{{"type":"string","value":"Bad"}},
                {{"type":"number","value":3}},{{"type":"object","subtype":"null","value":null}},
                {{"type":"object","description":"Object"}},{{"type":"undefined"}}],
                "stackTrace":{{"callFrames":[{{"url":"http://localhost/a.js","lineNumber":0,
                "columnNumber":0}}]}}}}"#
            )
        };
        let entry = |level: &str, url: &str| {
            format!(r#"{{"entry":{{"level":"{level}","text":"Failed to load","url":"{url}"}}}}"#)
        };
        let [exception, console, log] = PRINTS;
        let read = |event, json: &str| printed(event, json);
        assert_eq!(
            read(exception, thrown).unwrap(),
            "TypeError: x is undefined\n    at f (http://localhost/a.js:5:9)"
        );
        assert_eq!(
            read(exception, plain).unwrap(),
            "Uncaught no\n    at http://localhost/a.js:5:9"
        );
        let said = "Bad 3 null Object undefined\n    at http://localhost/a.js:1:1";
        assert_eq!(read(console, &called("error")).unwrap(), said);
        let failed = read(console, &called("assert")).unwrap();
        assert_eq!(failed, format!("Assertion failed: {said}"));
        for quiet in ["log", "warning", "info"] {
            assert_eq!(read(console, &called(quiet)), None);
        }
        assert_eq!(
            read(log, &entry("error", "http://localhost/x.css")).unwrap(),
            "Failed to load\n    at http://localhost/x.css"
        );
        assert_eq!(read(log, &entry("warning", "http://localhost/x")), None);
        assert_eq!(
            read(log, &entry("error", "http://localhost/favicon.ico")),
            None
        );
        assert_eq!(read(log, "not json"), None);
    }
}
