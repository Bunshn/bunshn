//! The Preview tab runs an HTML fence in a WebView with network access disabled, or the user's own
//! app from an address on this computer (`live.rs`). Windows places the WebView above GPUI, so
//! Bunshn hides it when another view covers it. Without a WebView an address opens in the browser.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use bunshn_client::review::{Comment, PICTURE};
use bunshn_protocol::{Request, Response, Run, ThreadId};

use gpui_kit::component::notification::Notification;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
};
use gpui_kit::*;

use crate::BunshnApp;
use crate::env::{EnvId, Kind};
use crate::html::{Base, Live, PreviewRect, Snapshot, document};
use crate::live::{Seen, Shared};
use crate::panel::toolbar;
use crate::settings::PanelTab;
use crate::sidebar::icon;
use crate::theme::{self, palette};
use crate::windows::{KeepWindow as _, UpdateAt as _};

/// How often the window follows a page that changes all the time.
const PACE: Duration = Duration::from_millis(100);
/// A command says where it listens soon after it began: later it is asked about only while the
/// tab is on show.
const BEGINS: i64 = 60_000;
/// How long a picture may take: a page that hangs gives none.
const SHOOTS: Duration = Duration::from_secs(20);

/// The size of a phone's page, in its own pixels.
const PHONE: (f32, f32) = (390., 844.);

/// The Preview tab's part for the user's own app.
#[derive(Default)]
pub(crate) struct Web {
    /// The page that is open, if it is one of an address.
    live: Option<Arc<Shared>>,
    input: Option<Entity<InputState>>,
    /// What is wrong with the typed address.
    wrong: Option<&'static str>,
    /// Where the commands of this thread listen.
    offers: Option<(ThreadId, Vec<String>)>,
    /// The offers are on their way, and whether to ask once more then.
    asking: bool,
    again: bool,
    /// The servers that can say that.
    finds: HashSet<EnvId>,
    /// A picture is being taken.
    shooting: bool,
    /// The page is as large as on a phone.
    phone: bool,
}

/// An address without what may be secret in it, for a message and the name of a picture.
fn plain(address: &str) -> String {
    let end = address.find(['?', '#']).unwrap_or(address.len());
    address[..end].to_owned()
}

/// `web-page-localhost-5173.png`: by its name the server knows that the web is in it.
fn picture_name(address: &str) -> String {
    let site = address.split_once("://").map_or(address, |(_, rest)| rest);
    let site = site.split(['/', '?', '#']).next().unwrap_or_default();
    let words = site.split(|c: char| !c.is_ascii_alphanumeric());
    let words: Vec<_> = words.filter(|w| !w.is_empty()).collect();
    format!("{PICTURE}{}.png", words.join("-"))
}

impl BunshnApp {
    /// Opens `src` in the Preview tab, replacing what was there.
    pub(crate) fn open_preview(
        &mut self,
        src: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Its web view is a part of that window.
        if !self.in_main_window(window) {
            return self.show_in_main(window, cx, |app, window, cx| {
                app.open_preview(src, window, cx)
            });
        }
        let pal = palette(cx);
        let base = Base::of(&pal, cx.theme().is_dark(), pal.background);
        let html = document(&src, &base, true);
        if !self.html.open_preview(html, window, &self.data_dir) {
            return;
        }
        self.web.live = None;
        self.preview = true;
        // New webview: send its bounds again on the next paint.
        self.preview_rect.set(None);
        self.set_panel_tab(PanelTab::Preview, window, cx);
    }

    /// Opens `src` in the default browser, with its scripts on: where no webview fits in a tab.
    #[cfg(target_os = "linux")]
    #[allow(clippy::disallowed_methods)]
    pub(crate) fn open_in_browser(
        &mut self,
        src: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pal = palette(cx);
        let base = Base::of(&pal, cx.theme().is_dark(), pal.background);
        let dir = self.data_dir.clone();
        let saved = cx
            .background_executor()
            .spawn(async move { crate::browser::save_page(&src, &base, &dir) });
        cx.spawn_in(window, async move |_, cx| {
            let saved = saved.await;
            let _ = cx.update(|window, cx| match saved {
                // Not `open_url`, which opens only web addresses (vendor/README.md).
                Ok(url) => {
                    if let Ok(file) = url.to_file_path() {
                        cx.open_with_system(&file);
                    }
                }
                Err(e) => window.push_notification(
                    Notification::error(format!("Could not save the page: {e}")),
                    cx,
                ),
            });
        })
        .detach();
    }

    pub(crate) fn close_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_panel_tab(PanelTab::Preview, window, cx);
    }

    /// What is typed in the address box. Without a WebView the browser opens it.
    fn open_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = &self.web.input else {
            return;
        };
        let text = input.read(cx).value();
        match crate::address::typed(&text, &self.own_ports()) {
            Ok(url) => self.open_address(url.into(), window, cx),
            Err(why) => {
                self.web.wrong = Some(why);
                cx.notify();
            }
        }
    }

    /// The ports of Bunshn's own servers on this computer, as this window knows them.
    fn own_ports(&self) -> Vec<u16> {
        let paired = self.envs.iter().filter_map(|e| match &e.cfg.kind {
            Kind::Quic { addr, .. } => crate::address::own_port(addr),
            Kind::Local | Kind::Ssh { .. } => None,
        });
        let usual = crate::address::own_port(bunshn_protocol::DEFAULT_ADDR);
        paired.chain(usual).collect()
    }

    /// Opens an address on this computer, which has been looked at, in the Preview tab.
    fn open_address(&mut self, to: String, window: &mut Window, cx: &mut Context<Self>) {
        self.web.wrong = None;
        // A view that closed itself is gone: it takes a new one. So does one from before another
        // server was added, whose port it does not know.
        let ports = self.own_ports();
        let there = self.web.live.clone().filter(|l| {
            let seen = l.seen();
            !seen.address.is_empty() && seen.failed.is_none() && l.closes(&ports)
        });
        let shared = match there {
            Some(shared) => shared,
            None => {
                let (shared, heard) = Shared::new(ports);
                let shared = Arc::new(shared);
                if !self.html.open_live(&shared, window, &self.data_dir) {
                    return cx.open_url(&to);
                }
                self.follow_page(shared.clone(), heard, window, cx);
                self.preview_rect.set(None);
                shared
            }
        };
        self.web.live = Some(shared.clone());
        self.preview = true;
        shared.asked(&to);
        self.html.live(Live::Go(to));
        window.focus(&self.focus, cx);
        self.set_panel_tab(PanelTab::Preview, window, cx);
    }

    /// Shows what happens in the page, until another one is open.
    fn follow_page(
        &self,
        shared: Arc<Shared>,
        heard: async_channel::Receiver<()>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shared = Arc::downgrade(&shared);
        cx.spawn_in(window, async move |this, cx| {
            while heard.recv().await.is_ok() {
                let went_on = this.update_at(cx, |app, window, cx| {
                    let Some(shared) = shared.upgrade() else {
                        return false;
                    };
                    let here = app.web.live.as_ref();
                    if !here.is_some_and(|l| Arc::ptr_eq(l, &shared)) {
                        return false;
                    }
                    if let Some(url) = shared.take_open() {
                        cx.open_url(&url);
                    }
                    app.show_address(window, cx);
                    cx.notify();
                    true
                });
                if !went_on.unwrap_or(false) {
                    return;
                }
                cx.background_executor().timer(PACE).await;
            }
        })
        .detach();
    }

    /// The address box says where the page is, unless the user types in it.
    fn show_address(&self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(input), Some(live)) = (&self.web.input, &self.web.live) else {
            return;
        };
        let typing = input.focus_handle(cx).is_focused(window);
        let address = live.address();
        if !typing && input.read(cx).value() != address {
            input.update(cx, |i, cx| i.set_value(address, window, cx));
        }
    }

    /// The address box is there before the tab is drawn.
    pub(crate) fn ensure_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.web.input.is_some() || !self.in_sight(PanelTab::Preview) {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("localhost:3000"));
        cx.subscribe_at(
            &input,
            window,
            |app, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => app.open_typed(window, cx),
                InputEvent::Change if app.web.wrong.take().is_some() => cx.notify(),
                // Left without Enter: it must not name a page that is not the one below it.
                InputEvent::Blur => app.show_address(window, cx),
                _ => {}
            },
        )
        .detach();
        self.web.input = Some(input);
        self.show_address(window, cx);
    }

    fn load_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(live) = self.web.live.clone() else {
            return;
        };
        if live.seen().failed.is_some() {
            return self.open_address(live.address(), window, cx);
        }
        live.asked(&live.address());
        self.html.live(Live::Reload);
    }

    /// A picture of the page goes into the message box, where the user sees it and can take it
    /// out.
    fn picture_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(live), Some(to)) = (&self.web.live, self.unsent.to.clone()) else {
            return;
        };
        let name = picture_name(&live.address());
        let (tx, rx) = async_channel::bounded(1);
        self.html.live(Live::Shoot(tx));
        self.web.shooting = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let shot = async {
                let shot = rx.recv().await;
                shot.unwrap_or_else(|_| Err("the page is closed".into()))
            };
            let late = cx.background_executor().timer(SHOOTS);
            let given_up = async {
                late.await;
                Err("the page does not answer".into())
            };
            let shot = futures_lite::future::or(shot, given_up).await;
            let _ = this.update_at(cx, |app, window, cx| {
                app.web.shooting = false;
                cx.notify();
                match shot {
                    Ok(Snapshot { png, .. }) => app.attach_png(&to, name, png, window, cx),
                    Err(e) => window.push_notification(
                        Notification::error(format!("No picture of the page: {e}")),
                        cx,
                    ),
                }
            });
        })
        .detach();
    }

    /// An error of the page goes into the message box, as what the page printed.
    fn add_page_error(&mut self, error: &str, cx: &mut Context<Self>) {
        let (Some(live), Some(to)) = (&self.web.live, self.unsent.to.clone()) else {
            return;
        };
        let note = Comment::page(&plain(&live.address()), error);
        let mut list = self.review.of(&to).to_vec();
        if !list.contains(&note) {
            list.push(note);
            self.review.put(&to, list);
        }
        cx.notify();
    }

    /// The server of `env` can say where commands listen.
    pub(crate) fn finds_addresses(&mut self, env: EnvId, cx: &mut Context<Self>) {
        self.web.finds.insert(env);
        self.addresses_sync(cx);
    }

    /// Ask where the open thread's commands listen: only on this computer, whose pages Preview
    /// opens.
    pub(crate) fn addresses_sync(&mut self, cx: &mut Context<Self>) {
        let here = self.selected_thread().filter(|t| {
            let env = &self.env_of_project(&t.project_id).cfg;
            matches!(env.kind, Kind::Local) && self.web.finds.contains(&env.id)
        });
        let Some(thread_id) = here.map(|t| t.id.clone()) else {
            self.web.offers = None;
            return;
        };
        if self.web.offers.as_ref().is_some_and(|o| o.0 != thread_id) {
            self.web.offers = None;
        }
        if self.web.asking {
            self.web.again = true;
            return;
        }
        let req = Request::GetAddresses {
            thread_id: thread_id.clone(),
        };
        // Without a connection it is asked at the next.
        let Some(rx) = self.dispatch(req) else {
            return;
        };
        self.web.asking = true;
        cx.spawn(async move |this, cx| {
            let reply = rx.recv().await.ok();
            let _ = this.update(cx, |app, cx| {
                app.web.asking = false;
                if let Some(Ok(Response::Addresses(found))) = reply {
                    app.addresses_got(thread_id, found.into_iter().map(|a| a.address), cx);
                }
                if std::mem::take(&mut app.web.again) {
                    app.addresses_sync(cx);
                }
            });
        })
        .detach();
    }

    fn addresses_got(
        &mut self,
        thread: ThreadId,
        found: impl Iterator<Item = String>,
        cx: &mut Context<Self>,
    ) {
        if self.selected.as_ref() != Some(&thread) {
            return;
        }
        // What a command printed is looked at like what is typed.
        let ports = self.own_ports();
        let mut offers: Vec<String> = Vec::new();
        for address in found {
            if let Ok(url) = crate::address::typed(&address, &ports)
                && !offers.contains(&url.to_string())
            {
                offers.push(url.into());
            }
        }
        let old = self.web.offers.as_ref().map(|o| &o.1);
        if old == Some(&offers) {
            return;
        }
        // Not for what ran before the thread was opened.
        let new = old.is_some_and(|old| offers.iter().any(|o| !old.contains(o)));
        self.web.offers = Some((thread, offers));
        if new && !self.in_sight(PanelTab::Preview) {
            self.offer_tab(PanelTab::Preview, None, cx);
        }
        cx.notify();
    }

    /// A command of the open thread has printed something, or has ended.
    pub(crate) fn run_printed(&mut self, run: &Run, news: bool, cx: &mut Context<Self>) {
        let begins = crate::facts::now_ms() - run.started_at < BEGINS;
        if news || begins || self.in_sight(PanelTab::Preview) {
            self.addresses_sync(cx);
        }
    }

    pub(crate) fn clear_preview(&mut self) {
        self.web.live = None;
        self.web.wrong = None;
        if std::mem::take(&mut self.preview) {
            self.html.close_preview();
        }
    }

    /// Shows the webview only while its tab is what the user sees.
    pub(crate) fn sync_preview(&self, window: &mut Window, cx: &mut App) {
        self.html.set_preview_visible(self.preview_seen(window, cx));
    }

    pub(crate) fn preview_seen(&self, window: &mut Window, cx: &mut App) -> bool {
        let shows = |l: &Arc<Shared>| {
            let seen = l.seen();
            seen.failed.is_none() && !seen.address.is_empty()
        };
        self.preview
            && self.web.live.as_ref().is_none_or(shows)
            && self.in_sight(PanelTab::Preview)
            // It lies over all that is drawn, also over the places to drop a tab.
            && !self.boards.drags()
            && self.palette.is_none()
            && self.viewer.is_none()
            && !window.has_active_dialog(cx)
            && !window.has_active_sheet(cx)
    }

    /// Where the webview goes.
    fn preview_place(&self) -> impl IntoElement {
        let sink = self.html.bounds_sink();
        let last: Rc<Cell<Option<PreviewRect>>> = self.preview_rect.clone();
        div().flex_1().min_h_0().child(
            canvas(
                move |b, _, _| {
                    let rect = [
                        b.origin.x.as_f32(),
                        b.origin.y.as_f32(),
                        b.size.width.as_f32(),
                        b.size.height.as_f32(),
                    ];
                    if last.replace(Some(rect)) != Some(rect)
                        && let Some(sink) = &sink
                    {
                        sink.send(rect);
                    }
                },
                |_, _, _, _| {},
            )
            .size_full(),
        )
    }

    /// The address box, and under it what is wrong with what is typed.
    fn address_box(&self) -> Div {
        div()
            .flex_1()
            .min_w(px(120.))
            .children(self.web.input.as_ref().map(|i| Input::new(i).small()))
    }

    fn address_wrong(&self, cx: &App) -> Option<Div> {
        let why = self.web.wrong?;
        let text = div().px_3().py_1().text_size(px(theme::text::SM));
        Some(text.text_color(palette(cx).error_fg).child(why))
    }

    /// The tab with nothing open: an address to type, and those that the thread's commands said.
    pub(crate) fn render_no_preview(&self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let offers = self.web.offers.iter().flat_map(|o| &o.1);
        let offers = offers.enumerate().map(|(ix, address)| {
            let to = address.clone();
            Button::new(("offer", ix))
                .small()
                .icon(icon("globe"))
                .label(address.clone())
                .on_click(
                    cx.listener(move |app, _, window, cx| app.open_address(to.clone(), window, cx)),
                )
        });
        let offers: Vec<_> = offers.collect();
        let quiet = |text: &'static str| {
            div()
                .text_size(px(theme::text::SM))
                .text_color(pal.muted_fg)
                .child(text)
        };
        let whats = if cfg!(windows) {
            "See your own app while it runs: type its address on this computer."
        } else {
            "Type the address of your own app on this computer. It opens in your browser."
        };
        div()
            .id("no-preview")
            .size_full()
            .overflow_y_scroll()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(quiet(whats))
            .child(
                div().flex().gap_2().child(self.address_box()).child(
                    Button::new("open-address")
                        .small()
                        .label("Open")
                        .on_click(cx.listener(|app, _, window, cx| app.open_typed(window, cx))),
                ),
            )
            .children(self.address_wrong(cx))
            .children((!offers.is_empty()).then(|| {
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_2()
                    .child(quiet("From this thread's commands:"))
                    .children(offers)
            }))
            .child(quiet(
                "An HTML page from the chat or Files opens here when you press Preview on it.",
            ))
            .into_any_element()
    }

    fn render_live(&self, live: &Shared, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let seen = live.seen();
        let (shown, chat) = (
            seen.failed.is_none() && !seen.address.is_empty(),
            self.unsent.to.is_some(),
        );
        let button = |id: &'static str, glyph: &'static str, tip: &'static str| {
            Button::new(id)
                .icon(icon(glyph))
                .ghost()
                .small()
                .tooltip(tip)
        };
        // It can be pressed while a page comes, as some never end to.
        let (reload, tip) = match seen.loading {
            true => ("loader-circle", "Loading. Press to load again"),
            false => ("refresh-cw", "Load again"),
        };
        let bar = toolbar(&pal)
            .child(
                button("page-back", "arrow-left", "Back")
                    .disabled(!seen.back)
                    .on_click(cx.listener(|app, _, _, _| app.html.live(Live::Back))),
            )
            .child(
                button("page-reload", reload, tip)
                    .on_click(cx.listener(|app, _, window, cx| app.load_again(window, cx))),
            )
            .child(self.address_box())
            .child(
                button("page-phone", "smartphone", "Size of a phone")
                    .selected(self.web.phone)
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.web.phone = !app.web.phone;
                        cx.notify();
                    })),
            )
            .child(
                button(
                    "page-picture",
                    "camera",
                    "Add a picture of the page to the message",
                )
                .disabled(!shown || !chat || self.web.shooting)
                .on_click(cx.listener(|app, _, window, cx| app.picture_page(window, cx))),
            )
            .child(
                button(
                    "page-browser",
                    "square-arrow-out-up-right",
                    "Open in the browser",
                )
                .on_click(cx.listener(|app, _, _, cx| {
                    if let Some(live) = &app.web.live {
                        cx.open_url(&live.address());
                    }
                })),
            )
            .child(
                button("close-preview", "x", "Close preview")
                    .on_click(cx.listener(|app, _, window, cx| app.close_preview(window, cx))),
            );
        let says = |text: String| {
            div()
                .p_4()
                .flex_1()
                .text_size(px(theme::text::MD))
                .text_color(pal.muted_fg)
                .child(text)
        };
        let body = match (&seen.failed, shown) {
            (Some(why), _) => says(why.clone()).into_any_element(),
            (None, false) => says("Opening…".into()).into_any_element(),
            (None, true) if self.web.phone => div()
                .flex_1()
                .min_h_0()
                .flex()
                .justify_center()
                .bg(pal.muted)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .w(px(PHONE.0))
                        .h(px(PHONE.1))
                        .max_w_full()
                        .max_h_full()
                        .child(self.preview_place()),
                )
                .into_any_element(),
            (None, true) => self.preview_place().into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(bar)
            .children(self.address_wrong(cx))
            .children(self.page_notes(&seen, cx))
            .child(body)
            .children(self.page_errors(&seen, chat, cx))
            .into_any_element()
    }

    /// Where the page led to, and what of it is not shown.
    fn page_notes(&self, seen: &Seen, cx: &mut Context<Self>) -> Vec<Div> {
        let pal = palette(cx);
        let line = |text: String| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(pal.border)
                .text_size(px(theme::text::SM))
                .text_color(pal.muted_fg)
                .child(div().flex_1().min_w_0().truncate().child(text))
        };
        let outside = seen.outside.as_ref().map(|(url, opened)| {
            let shown: String = url.chars().take(300).collect();
            let says = match opened {
                true => format!("Opened in your browser: {shown}"),
                false => format!("The page wants to open {shown}"),
            };
            let to = url.clone();
            let open = (!opened).then(|| {
                Button::new("page-outside")
                    .xsmall()
                    .label("Open in the browser")
                    .on_click(cx.listener(move |app, _, _, cx| {
                        cx.open_url(&to);
                        if let Some(live) = &app.web.live {
                            live.outside_done();
                        }
                    }))
            });
            line(says).children(open)
        });
        let hidden = seen.hidden.as_ref();
        let hidden = hidden.map(|from| {
            line(format!(
                "A part of the page is not shown, as it is from {from}"
            ))
        });
        outside.into_iter().chain(hidden).collect()
    }

    /// The errors that the page printed, newest first.
    fn page_errors(&self, seen: &Seen, chat: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pal = palette(cx);
        let rows = seen
            .errors
            .iter()
            .enumerate()
            .rev()
            .map(|(ix, (text, times))| {
                let first = text.lines().next().unwrap_or_default();
                let first: String = first.chars().take(300).collect();
                let (error, tip) = (text.clone(), text.chars().take(600).collect::<String>());
                div()
                    .id(("page-error", ix))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        crate::cards::glyph("circle-x", theme::glyph::MD, pal.error_fg).flex_none(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme::mono())
                            .text_size(px(theme::text::SM))
                            .child(first),
                    )
                    .tooltip(crate::panel::tip(tip))
                    .children((*times > 1).then(|| {
                        div()
                            .text_size(px(theme::text::XS))
                            .text_color(pal.muted_fg)
                            .child(format!("{times}×"))
                    }))
                    .child(
                        Button::new(("add-error", ix))
                            .xsmall()
                            .label("Add to message")
                            .disabled(!chat)
                            .on_click(
                                cx.listener(move |app, _, _, cx| app.add_page_error(&error, cx)),
                            ),
                    )
            });
        let rows: Vec<_> = rows.collect();
        (!rows.is_empty()).then(|| {
            div()
                .id("page-errors")
                .flex_none()
                .max_h(px(112.))
                .overflow_y_scroll()
                .px_3()
                .py_2()
                .flex()
                .flex_col()
                .gap_1()
                .border_t_1()
                .border_color(pal.border)
                .children(rows)
                .into_any_element()
        })
    }

    pub(crate) fn render_preview(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(live) = self.web.live.clone() {
            return self.render_live(&live, cx);
        }
        let pal = palette(cx);
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                toolbar(&pal)
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(theme::text::SM))
                            .text_color(pal.muted_fg)
                            .child("Live HTML · scripts on, network off"),
                    )
                    .child(
                        Button::new("preview-address")
                            .icon(icon("globe"))
                            .ghost()
                            .small()
                            .tooltip("Open an address instead")
                            .on_click(cx.listener(|app, _, window, cx| {
                                app.clear_preview();
                                app.show_tab(PanelTab::Preview, window, cx);
                            })),
                    )
                    .child(
                        Button::new("close-preview")
                            .icon(icon("x"))
                            .ghost()
                            .small()
                            .tooltip("Close preview")
                            .on_click(
                                cx.listener(|app, _, window, cx| app.close_preview(window, cx)),
                            ),
                    ),
            )
            .child(self.preview_place())
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use async_channel::Receiver;
    use bunshn_client::review::{join, split};
    use bunshn_protocol::{EphemeralEvent, MessageTo, RunAddress};
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use super::*;
    use crate::drawn;
    use crate::net::{Cmd, NetEvent};
    // Not the one of gpui, which would expand to itself.
    use core::prelude::v1::test;

    fn here() -> ThreadId {
        ThreadId("t1".into())
    }

    /// The window with the thread "t1" open and the Preview beside it, and what it asks.
    fn window(
        cx: &mut TestAppContext,
    ) -> (Entity<BunshnApp>, Receiver<Cmd>, &mut VisualTestContext) {
        let (app, cx) = drawn::main_window(cx);
        let (cmds, asked) = async_channel::unbounded();
        app.update_in(cx, |app, window, cx| {
            app.envs[0].cmds = cmds;
            app.envs[0].status = crate::net::Status::Connected;
            app.threads = vec![drawn::working(1), drawn::working(2)].into();
            app.select(here(), window, cx);
        });
        (app, asked, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    /// Requests other than for addresses are dropped.
    fn asks(asked: &Receiver<Cmd>) -> Vec<Cmd> {
        let all = std::iter::from_fn(|| asked.try_recv().ok());
        all.filter(|c| matches!(c.req, Request::GetAddresses { .. }))
            .collect()
    }

    fn sends(asked: &Receiver<Cmd>) -> bool {
        let mut all = std::iter::from_fn(|| asked.try_recv().ok());
        all.any(|c| {
            let name = format!("{:?}", c.req);
            ["Send", "Steer", "Queue", "StartT", "StartW"]
                .iter()
                .any(|s| name.starts_with(s))
        })
    }

    #[gpui_kit::test]
    fn an_error_and_a_picture_wait_in_the_message_box(cx: &mut TestAppContext) {
        let (app, asked, cx) = window(cx);
        let to = MessageTo::Thread(here());
        app.update_in(cx, |app, window, cx| {
            let shared = Arc::new(Shared::new(vec![]).0);
            shared.asked("http://localhost:5173/a?token=secret#b");
            app.web.live = Some(shared);
            app.preview = true;
            app.set_panel_tab(PanelTab::Preview, window, cx);
        });
        draw(cx);
        let error = "TypeError: x\n    at a.js:1";
        app.update(cx, |app, cx| {
            app.add_page_error(error, cx);
            app.add_page_error(error, cx);
        });
        draw(cx);
        let note = Comment::page("http://localhost:5173/a", error);
        app.read_with(cx, |app, cx| {
            let text = app.typed(&to, cx).text;
            assert_eq!(text, join("", std::slice::from_ref(&note)));
            assert!(!text.contains("secret"));
        });
        app.update_in(cx, |app, window, cx| {
            let png = vec![0; 8];
            app.attach_png(
                &to,
                picture_name("http://localhost:5173/a"),
                png,
                window,
                cx,
            );
        });
        draw(cx);
        app.read_with(cx, |app, _| assert!(app.has_attached(&to)));
        assert!(!sends(&asked), "it was sent by itself");
        // The chip's x.
        app.update(cx, |app, _| app.review.put(&to, vec![]));
        app.read_with(cx, |app, cx| {
            assert_eq!(split(&app.typed(&to, cx).text).1, []);
        });
    }

    /// The web view goes where the last bounds say.
    #[gpui_kit::test]
    fn the_page_takes_the_size_of_a_phone_and_gives_it_back(cx: &mut TestAppContext) {
        let (app, _asked, cx) = window(cx);
        app.update_in(cx, |app, window, cx| {
            let shared = Arc::new(Shared::new(vec![]).0);
            shared.arrived("http://localhost:5173/");
            app.web.live = Some(shared);
            app.preview = true;
            app.set_panel_tab(PanelTab::Preview, window, cx);
        });
        let place = |phone: bool, cx: &mut VisualTestContext| {
            app.update(cx, |app, cx| {
                app.web.phone = phone;
                cx.notify();
            });
            draw(cx);
            app.read_with(cx, |app, _| app.preview_rect.get().unwrap())
        };
        let all = place(false, cx);
        let [x, y, w, h] = place(true, cx);
        assert_eq!((w, h), (PHONE.0.min(all[2]), PHONE.1.min(all[3])));
        assert!(w < all[2], "the tab is too narrow to tell");
        assert_eq!((x - all[0], y), ((all[2] - w) / 2., all[1]));
        assert_eq!(place(false, cx), all);
    }

    #[gpui_kit::test]
    fn what_a_command_listens_on_is_offered_on_this_computer_only(cx: &mut TestAppContext) {
        let (app, asked, cx) = window(cx);
        draw(cx);
        assert!(
            asks(&asked).is_empty(),
            "the server has not said that it can"
        );
        let env = app.read_with(cx, |app, _| app.envs[0].cfg.id.clone());
        let can = NetEvent::Ephemeral(EphemeralEvent::FindsAddresses);
        app.update_in(cx, |app, window, cx| app.hear(vec![(env, can)], window, cx));
        let answer = |found: &[&str], cx: &mut VisualTestContext| {
            let mut all = asks(&asked);
            assert_eq!(all.len(), 1);
            let found = found.iter().map(|a| RunAddress {
                run: 1,
                address: (*a).into(),
            });
            let found = Response::Addresses(found.collect());
            all.remove(0).reply.try_send(Ok(found)).unwrap();
            draw(cx);
        };
        answer(&[], cx);
        let run = Run {
            id: 1,
            command: "npm run dev".into(),
            started_at: crate::facts::now_ms(),
            ended_at: None,
            code: None,
            last_line: "ready".into(),
            action: None,
            setup: false,
        };
        app.update(cx, |app, cx| {
            app.run_changed(here(), run.clone(), cx);
            // One answer is enough for both.
            app.run_changed(here(), run.clone(), cx);
        });
        let found = [
            "http://localhost:5173/",
            "http://localhost:7878/",
            "https://example.org/",
        ];
        answer(&found, cx);
        app.read_with(cx, |app, _| {
            let offers = app.web.offers.clone().unwrap();
            assert_eq!(offers, (here(), vec![found[0].to_owned()]));
            let dot = |t: &(PanelTab, _)| t.0 == PanelTab::Preview;
            assert!(app.offers.dots.iter().any(dot));
        });
        answer(&found, cx);
        // Another computer's `localhost` is not this one's.
        app.update(cx, |app, cx| {
            app.envs[0].cfg.kind = Kind::Ssh {
                host: "box".into(),
                command: String::new(),
            };
            app.run_changed(here(), run, cx);
            assert!(app.web.offers.is_none());
        });
        assert!(asks(&asked).is_empty());
    }

    #[test]
    fn a_picture_is_named_after_its_page() {
        let name = picture_name("http://localhost:5173/a/../b?c#d");
        assert_eq!(name, "web-page-localhost-5173.png");
        assert_eq!(picture_name("http://[::1]:80/"), "web-page-1-80.png");
    }
}
