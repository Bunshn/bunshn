//! The dialog that adds a shared tool, one step at a time: where it is, what it needs (a sign-in
//! or a key), and its name. The server tries the tool after each step and says what comes next.

use std::net::TcpListener;
use std::time::Duration;

use bunshn_client::choices::KNOWN_TOOLS;
use bunshn_protocol::{NewSharedTool, Request, Response, Secret, ToolCheck, ToolNeeds, ToolSource};
use futures_lite::{AsyncReadExt as _, AsyncWriteExt as _};
use gpui_kit::component::{
    Disableable as _, Icon, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    tab::{self, TabBar},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::env::EnvId;
use crate::git::wait_for_reply;
use crate::net::Reply;
use crate::sidebar::{icon, spinner};
use crate::theme::{self, Palette, palette};
use crate::tool_paste::{Pasted, belongs, read};

/// The mark of a `KNOWN_TOOLS` entry, in its own colour unless that is black or too dark for a
/// dark theme.
fn mark(name: &str, pal: &Palette) -> Icon {
    // Simple Icons has no AWS mark any more.
    if name == "AWS" {
        return icon("cloud");
    }
    let colour = match name {
        "Airtable" => rgb(0x18bfff).into(),
        "Atlassian" => rgb(0x1868db).into(),
        "ClickUp" => rgb(0x7b68ee).into(),
        "Cloudflare" => rgb(0xf38020).into(),
        "DigitalOcean" => rgb(0x0080ff).into(),
        "GitLab" => rgb(0xfc6d26).into(),
        "Linear" => rgb(0x5e6ad2).into(),
        "Stripe" => rgb(0x635bff).into(),
        "Supabase" => rgb(0x3fcf8e).into(),
        _ => pal.foreground,
    };
    icon(&format!("tool-{}", name.to_lowercase())).text_color(colour)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    Place,
    SignIn,
    Key,
    Name,
}

type KeyInputs = (Entity<InputState>, Entity<InputState>);

pub(crate) struct AddTool {
    app: WeakEntity<BunshnApp>,
    env: EnvId,
    step: Step,
    /// It was set up elsewhere, so there is no first step to go back to.
    known: bool,
    web: bool,
    address: Entity<InputState>,
    command: Entity<InputState>,
    /// What this put in those two itself, which is no change by the user.
    filled: String,
    /// The usual kind of key for a web address.
    token: Entity<InputState>,
    /// Environment variables, or headers when `headers` is set.
    keys: Vec<KeyInputs>,
    headers: bool,
    name: Entity<InputState>,
    hint: String,
    check: Option<ToolCheck>,
    busy: bool,
    /// The sign-in page, while the browser has it.
    page: Option<String>,
    waiting: Option<Task<()>>,
    /// The browser came back with a sign-in.
    signed_in: bool,
    error: Option<String>,
}

fn key_inputs(name: &str, value: &str, window: &mut Window, cx: &mut App) -> KeyInputs {
    let mut input = |text: &str, hint: &str, masked| {
        let text = text.to_owned();
        let hint = hint.to_owned();
        cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder(hint).masked(masked);
            s.set_value(text, window, cx);
            s
        })
    };
    (input(name, "Name", false), input(value, "Key", true))
}

fn value(s: &Entity<InputState>, cx: &App) -> String {
    s.read(cx).value().trim().to_owned()
}

/// "Bearer x" and "Basic x" are whole already.
fn bearer(key: String) -> String {
    match key.contains(' ') {
        true => key,
        false => format!("Bearer {key}"),
    }
}

/// An error of the server as a sentence.
pub(crate) fn sentence(mut e: String) -> String {
    if let Some(first) = e.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    e
}

/// `http://` to another computer, where anyone on the way can read a key.
fn open_to_all(url: &str) -> bool {
    let local = ["localhost", "127.0.0.1", "[::1]"];
    url.strip_prefix("http://")
        .is_some_and(|host| !local.iter().any(|l| host.starts_with(l)))
}

impl AddTool {
    fn new(
        app: &BunshnApp,
        window: &mut Window,
        cx: &mut Context<Self>,
        me: WeakEntity<BunshnApp>,
    ) -> Self {
        let mut input = |hint: &str| {
            let hint = hint.to_owned();
            cx.new(|cx| InputState::new(window, cx).placeholder(hint))
        };
        let (address, command) = (input("Another one: https://…"), input("npx …"));
        let name = input("Name");
        let token = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("Key"));
        for (place, web) in [(&address, true), (&command, false)] {
            cx.subscribe_in(place, window, move |v, s, ev, window, cx| {
                if let InputEvent::Change = ev {
                    let text = value(s, cx);
                    if text != v.filled {
                        v.typed(text, web, window, cx);
                    }
                }
            })
            .detach();
        }
        Self {
            app: me,
            env: app.prefs.tools.env.clone(),
            step: Step::Place,
            known: false,
            web: true,
            address,
            command,
            filled: String::new(),
            token,
            keys: vec![key_inputs("", "", window, cx)],
            headers: false,
            name,
            hint: String::new(),
            check: None,
            busy: false,
            page: None,
            waiting: None,
            signed_in: false,
            error: None,
        }
    }

    /// The user changed the address or the command.
    fn typed(&mut self, text: String, web: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        if let Some(p) = read(&text) {
            self.fill(p, window, cx);
        } else if belongs(&text, web) {
            let source = text;
            self.fill(
                Pasted {
                    web: !web,
                    source,
                    ..Pasted::default()
                },
                window,
                cx,
            );
        } else if web && !self.filled.is_empty() {
            // The key that came with an address goes to no other.
            self.filled.clear();
            self.set_keys(Vec::new(), window, cx);
        }
        cx.notify();
    }

    fn fill(&mut self, p: Pasted, window: &mut Window, cx: &mut Context<Self>) {
        self.web = p.web;
        self.hint = p.name;
        self.filled = p.source.clone();
        let (on, off) = match p.web {
            true => (self.address.clone(), self.command.clone()),
            false => (self.command.clone(), self.address.clone()),
        };
        off.update(cx, |s, cx| s.set_value("", window, cx));
        on.update(cx, |s, cx| {
            s.set_value(p.source, window, cx);
            s.focus(window, cx);
        });
        self.set_keys(p.keys, window, cx);
    }

    fn set_keys(
        &mut self,
        keys: Vec<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let usual = match keys.as_slice() {
            [] => Some(String::new()),
            [(k, v)] if self.web && k.eq_ignore_ascii_case("Authorization") => Some(v.clone()),
            _ => None,
        };
        self.headers = self.web && usual.is_none();
        let token = usual.unwrap_or_default();
        self.token
            .update(cx, |s, cx| s.set_value(token, window, cx));
        let mut rows = |(k, v): &(String, String)| key_inputs(k, v, window, cx);
        self.keys = keys.iter().map(&mut rows).collect();
        if self.keys.is_empty() {
            self.keys.push(rows(&Default::default()));
        }
    }

    /// The keys as they are sent.
    fn typed_keys(&self, cx: &App) -> Result<Vec<(String, Secret)>, String> {
        if self.web && !self.headers {
            let token = value(&self.token, cx);
            let one = (!token.is_empty()).then(|| Secret(bearer(token)));
            return Ok(one
                .map(|t| ("Authorization".to_owned(), t))
                .into_iter()
                .collect());
        }
        let mut out = Vec::new();
        for (name, key) in &self.keys {
            let (name, key) = (value(name, cx), value(key, cx));
            match (name.is_empty(), key.is_empty()) {
                // A pasted name with only an example for a key. On the web, first see if it needs one.
                (false, true) if !self.web || self.step == Step::Key => {
                    return Err(format!("{name} needs its key"));
                }
                (_, true) => {}
                (true, false) => return Err("The key needs its name too".to_owned()),
                (false, false) => out.push((name, Secret(key))),
            }
        }
        Ok(out)
    }

    fn dispatch(&self, req: Request, cx: &App) -> Option<async_channel::Receiver<Reply>> {
        let send = |a: &BunshnApp, _: &App| a.env(&self.env)?.dispatch(req);
        self.app.read_with(cx, send).ok().flatten()
    }

    fn id(&self) -> String {
        self.check
            .as_ref()
            .map(|c| c.id.clone())
            .unwrap_or_default()
    }

    /// Enter.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.step {
            Step::SignIn if !self.busy => self.sign_in(window, cx),
            Step::SignIn => {}
            _ => self.go_on(window, cx),
        }
    }

    /// The main button of the step.
    fn go_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.page.is_some() {
            return;
        }
        let keys = match self.typed_keys(cx) {
            Ok(keys) => keys,
            Err(e) => {
                self.error = Some(e);
                return cx.notify();
            }
        };
        let req = match self.step {
            Step::Place => {
                let source = match self.web {
                    true => value(&self.address, cx),
                    false => value(&self.command, cx),
                };
                if source.is_empty() {
                    return;
                }
                let source = match self.web && !source.contains("://") {
                    true => format!("https://{source}"),
                    false => source,
                };
                Request::CheckSharedTool(ToolSource::New(NewSharedTool {
                    name: self.hint.clone(),
                    source,
                    keys,
                }))
            }
            Step::SignIn => return self.sign_in(window, cx),
            Step::Key if keys.is_empty() => {
                self.error = Some("Enter the key".to_owned());
                return cx.notify();
            }
            Step::Key => Request::KeySharedTool {
                id: self.id(),
                keys,
            },
            Step::Name => Request::AddSharedTool {
                id: self.id(),
                name: value(&self.name, cx),
            },
        };
        self.send(req, window, cx);
    }

    fn send(&mut self, req: Request, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        let Some(rx) = self.dispatch(req, cx) else {
            self.error = Some("That computer is not connected".to_owned());
            return cx.notify();
        };
        self.busy = true;
        cx.notify();
        wait_for_reply(rx, window, cx, |v, reply, window, cx| {
            v.busy = false;
            match reply {
                Some(Ok(Response::ToolCheck(check))) => v.checked(check, window, cx),
                Some(Ok(reply)) => {
                    let env = v.env.clone();
                    let show = |a: &mut BunshnApp, cx: &mut Context<BunshnApp>| {
                        a.tools_got(&env, false, Some(Ok(reply)), window, cx)
                    };
                    v.app.update(cx, show).ok();
                    window.close_dialog(cx);
                }
                Some(Err(e)) => v.error = Some(sentence(e)),
                None => v.error = Some("The connection was lost".to_owned()),
            }
            cx.notify();
        })
        .detach();
    }

    /// The server tried it: what comes next.
    fn checked(&mut self, check: ToolCheck, window: &mut Window, cx: &mut Context<Self>) {
        self.error = check.error.clone().map(sentence);
        self.step = match check.needs {
            ToolNeeds::Nothing => Step::Name,
            // The user chose to give a key.
            ToolNeeds::SignIn if self.step == Step::Key => Step::Key,
            ToolNeeds::SignIn => Step::SignIn,
            ToolNeeds::Key => Step::Key,
            ToolNeeds::Failed if self.known => Step::Key,
            ToolNeeds::Failed => self.step,
        };
        if !check.keys.is_empty() {
            let keys = check.keys.iter().map(|k| (k.clone(), String::new()));
            self.set_keys(keys.collect(), window, cx);
        }
        let (id, name) = (check.id.clone(), check.name.clone());
        self.check = Some(check);
        if self.step == Step::Name && self.known {
            return self.send(Request::AddSharedTool { id, name }, window, cx);
        }
        if self.step == Step::Name {
            self.name.update(cx, |s, cx| s.set_value(name, window, cx));
        }
        self.focus(window, cx);
    }

    fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let on = match self.step {
            Step::Place if self.web => &self.address,
            Step::Place => &self.command,
            Step::Key if self.web && !self.headers => &self.token,
            Step::Key => {
                let (name, key) = &self.keys[0];
                if value(name, cx).is_empty() {
                    name
                } else {
                    key
                }
            }
            Step::Name => &self.name,
            Step::SignIn => return,
        };
        on.update(cx, |s, cx| s.focus(window, cx));
    }

    fn show(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        self.step = step;
        self.error = None;
        self.page = None;
        self.waiting = None;
        self.signed_in = false;
        self.focus(window, cx);
        cx.notify();
    }

    /// Open the sign-in page in the browser, and wait here for the browser to come back. The
    /// server may be another computer, so it cannot wait there.
    fn sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let bound = TcpListener::bind(("127.0.0.1", 0));
        let bound = bound.and_then(|l| Ok((l.local_addr()?.port(), smol::Async::new(l)?)));
        let (port, listener) = match bound {
            Ok(both) => both,
            Err(e) => {
                self.error = Some(format!("The browser could not come back here: {e}"));
                return cx.notify();
            }
        };
        let id = self.id();
        let redirect = format!("http://127.0.0.1:{port}/callback");
        let Some(rx) = self.dispatch(Request::SignInSharedTool { id, redirect }, cx) else {
            return;
        };
        self.busy = true;
        self.error = None;
        cx.notify();
        self.waiting = Some(cx.spawn_in(window, async move |this, cx| {
            let reply = rx.recv().await.ok();
            let opened = this.update(cx, |v, cx| {
                v.busy = false;
                cx.notify();
                match reply {
                    Some(Ok(Response::ToolSignIn { url })) if web_page(&url) => {
                        cx.open_url(&url);
                        v.page = Some(url.clone());
                        Some(url)
                    }
                    Some(Err(e)) => {
                        v.error = Some(sentence(e));
                        None
                    }
                    _ => {
                        v.error = Some("Its sign-in page could not be opened".to_owned());
                        None
                    }
                }
            });
            let Ok(Some(url)) = opened else {
                return;
            };
            let state = query(&url, "state").unwrap_or_default();
            let expected = state.clone();
            let back =
                cx.background_spawn(async move { wait_for_browser(listener, &expected).await });
            let back = back.await;
            this.update_in(cx, |v, window, cx| {
                v.page = None;
                window.activate_window();
                match back {
                    Ok(b) => {
                        v.signed_in = true;
                        let id = v.id();
                        let (code, issuer) = (Secret(b.code), b.issuer);
                        let req = Request::SignedInSharedTool {
                            id,
                            state,
                            code,
                            issuer,
                        };
                        v.send(req, window, cx);
                    }
                    Err(e) => v.error = Some(e),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn key_step(&self, pal: &Palette, cx: &mut Context<Self>) -> Div {
        let col = || div().flex().flex_col().gap(px(10.));
        if !self.web {
            return col().child(self.key_rows(pal, cx));
        }
        let me = cx.entity();
        let headers = self.headers;
        let github = self.check.as_ref().is_some_and(|c| c.host == GITHUB);
        let kinds = [
            ("Bearer token (usual)", false),
            ("Header with another name", true),
        ];
        let kind = Button::new("tool-key-kind")
            .outline()
            .label(if headers { kinds[1].0 } else { kinds[0].0 })
            .dropdown_caret(true)
            .disabled(self.busy)
            .dropdown_menu(move |mut menu, _, _| {
                for (label, on) in kinds {
                    let me = me.clone();
                    let item = PopupMenuItem::new(label).checked(on == headers);
                    menu = menu.item(item.on_click(move |_, window, cx| {
                        me.update(cx, |v, cx| {
                            v.headers = on;
                            v.focus(window, cx);
                            cx.notify();
                        })
                    }));
                }
                menu
            });
        col()
            .children(github.then(|| {
                div().flex().child(
                    Button::new("tool-github-key")
                        .outline()
                        .label("Make a key on GitHub")
                        .on_click(|_, _, cx| cx.open_url(GITHUB_KEY)),
                )
            }))
            .child(match headers {
                true => self.key_rows(pal, cx),
                false => div().child(Input::new(&self.token).disabled(self.busy)),
            })
            .child(hint(
                pal,
                match github {
                    true => "The page opens filled in. Press Generate token there, then paste the key here. It can read and change your repositories.",
                    false => "Make a key on the tool's website, usually under Settings › API keys or Access tokens.",
                },
            ))
            .children((!github).then(|| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().text_color(pal.muted_fg).child("Send it as"))
                    .child(kind)
            }))
    }

    /// Name and value of each key, and a way to get another row.
    fn key_rows(&self, _: &Palette, cx: &mut Context<Self>) -> Div {
        let rows = self.keys.iter().map(|(name, key)| {
            div()
                .flex()
                .gap(px(8.))
                .child(div().flex_1().child(Input::new(name).disabled(self.busy)))
                .child(div().flex_1().child(Input::new(key).disabled(self.busy)))
        });
        let more = Button::new("tool-more-keys")
            .link()
            .small()
            .label(if self.web {
                "Another header"
            } else {
                "Another key"
            })
            .disabled(self.busy)
            .on_click(cx.listener(|v, _, window, cx| {
                v.keys.push(key_inputs("", "", window, cx));
                cx.notify();
            }));
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(rows)
            .child(div().flex().child(more))
    }

    fn place_step(&self, pal: &Palette, cx: &mut Context<Self>) -> Div {
        let tabs = TabBar::new("tool-place")
            .segmented()
            .w_full()
            .selected_index(if self.web { 0 } else { 1 })
            .child(tab::Tab::new().label("On the web").disabled(self.busy))
            .child(
                tab::Tab::new()
                    .label(match self.env == crate::env::LOCAL {
                        true => "On this computer",
                        false => "On that computer",
                    })
                    .disabled(self.busy),
            )
            .on_click(cx.listener(|v, ix: &usize, window, cx| {
                let web = *ix == 0;
                if v.web != web {
                    v.web = web;
                    v.filled.clear();
                    v.hint.clear();
                    v.set_keys(Vec::new(), window, cx);
                }
                v.show(Step::Place, window, cx);
            }));
        let page = div().flex().flex_col().gap(px(10.)).child(tabs);
        if self.web {
            let known = KNOWN_TOOLS.iter().enumerate().map(|(ix, &(name, url))| {
                Button::new(("tool-known", ix))
                    .outline()
                    .w_full()
                    .icon(mark(name, pal))
                    .label(name)
                    .disabled(self.busy)
                    .on_click(cx.listener(move |v, _, window, cx| {
                        let p = Pasted {
                            name: name.to_lowercase(),
                            web: true,
                            source: url.to_owned(),
                            keys: Vec::new(),
                        };
                        v.fill(p, window, cx);
                        v.go_on(window, cx);
                    }))
            });
            let known = div().grid().grid_cols(3).gap(px(8.)).children(known);
            page.child(known).child(Input::new(&self.address).disabled(self.busy)).child(hint(
                pal,
                "The address is in the tool's own help pages, often under “MCP”. You can also paste the whole settings block from there.",
            ))
        } else {
            page.child(Input::new(&self.command).disabled(self.busy))
                .child(div().text_color(pal.muted_fg).child("Keys it asks for"))
                .child(self.key_rows(pal, cx))
        }
    }

    fn sign_in_step(&self, pal: &Palette, cx: &mut Context<Self>) -> Div {
        let col = div().flex().flex_col().gap(px(10.));
        if let Some(url) = self.page.clone() {
            return col
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(spinner(pal, theme::glyph::SM))
                        .child("Go on in your browser"),
                )
                .child(
                    div().flex().child(
                        Button::new("tool-open-again")
                            .link()
                            .small()
                            .label("Open the page again")
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    ),
                );
        }
        col.child(
            Button::new("tool-sign-in")
                .primary()
                .w_full()
                .label("Sign in with your browser")
                .loading(self.busy)
                .disabled(self.busy)
                .on_click(cx.listener(|v, _, window, cx| v.sign_in(window, cx))),
        )
        .child(hint(
            pal,
            match self.check.as_ref().is_some_and(|c| CLOUDS.contains(&c.host.as_str())) {
                true => "Agents can then change, delete and buy things there, as far as your account may. Safest is a user with few rights, never the main (root) one.",
                false => "You choose there what it may do. Bunshn never sees your password.",
            },
        ))
    }

    fn name_step(&self, pal: &Palette) -> Div {
        let n = self.check.as_ref().map_or(0, |c| c.tools);
        let s = if n == 1 { "" } else { "s" };
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(crate::panel::dot(pal).bg(pal.success_fg))
                    .child(format!("Connected, {n} tool{s}")),
            )
            .child(div().text_color(pal.muted_fg).child("Name"))
            .child(Input::new(&self.name).disabled(self.busy))
    }

    /// Below the step: another way to do it, back, and on.
    fn buttons(&self, cx: &mut Context<Self>) -> Div {
        let needs = self.check.as_ref().map(|c| c.needs);
        // A tool that works without a key may do more with one.
        let with_key = match self.step {
            Step::SignIn => Some("Use a key instead"),
            Step::Name if !self.signed_in => Some("Use a key"),
            // Some refuse without saying that they want one.
            Step::Place if self.error.as_ref().is_some_and(|e| e.contains("HTTP 4")) => {
                Some("Use a key")
            }
            _ => None,
        };
        let keyless = self.typed_keys(cx).is_ok_and(|k| k.is_empty());
        let with_key = with_key.filter(|_| self.web && keyless);
        let to_sign_in = self.step == Step::Key && needs == Some(ToolNeeds::SignIn);
        let link = |id: &'static str, label: &'static str, step: Step| {
            Button::new(id)
                .link()
                .small()
                .label(label)
                .disabled(self.busy)
                .on_click(cx.listener(move |v, _, window, cx| v.show(step, window, cx)))
        };
        let other = with_key.map(|label| link("tool-with-key", label, Step::Key));
        let other =
            other.or(to_sign_in.then(|| link("tool-to-sign-in", "Sign in instead", Step::SignIn)));
        let back = (self.step != Step::Place && !self.known).then(|| {
            Button::new("tool-back")
                .label("Back")
                .disabled(self.busy)
                .on_click(cx.listener(|v, _, window, cx| v.show(Step::Place, window, cx)))
        });
        let on = (self.step != Step::SignIn).then(|| {
            Button::new("tool-go-on")
                .primary()
                .label(if self.step == Step::Name {
                    "Add"
                } else {
                    "Continue"
                })
                .loading(self.busy)
                .disabled(self.busy)
                .on_click(cx.listener(|v, _, window, cx| v.go_on(window, cx)))
        });
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .children(other)
            .child(div().flex_1())
            .children(back)
            .children(on)
    }
}

/// A sign-in here reaches servers, data and the bill.
const CLOUDS: [&str; 3] = [
    "aws-mcp.us-east-1.api.aws",
    "mcp.cloudflare.com",
    "mcp.digitalocean.com",
];

/// GitHub lets only apps it knows sign users in, so its key page opens filled in instead.
const GITHUB: &str = "api.githubcopilot.com";
const GITHUB_KEY: &str =
    "https://github.com/settings/tokens/new?scopes=repo,read:org&description=Bunshn";

fn hint(pal: &Palette, text: &'static str) -> Div {
    div()
        .text_size(px(theme::text::SM))
        .text_color(pal.muted_fg)
        .child(text)
}

impl Render for AddTool {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = palette(cx);
        let step = match self.step {
            Step::Place => self.place_step(&pal, cx),
            Step::SignIn => self.sign_in_step(&pal, cx),
            Step::Key => self.key_step(&pal, cx),
            Step::Name => self.name_step(&pal),
        };
        let host = self.check.as_ref().map(|c| c.host.clone());
        let host = host.filter(|h| !h.is_empty() && self.step != Step::Place);
        let address = value(&self.address, cx);
        let unsafe_address = self.step == Step::Place && self.web && open_to_all(&address);
        let swap = (unsafe_address && self.error.is_some() && !self.busy).then(|| {
            Button::new("tool-https")
                .link()
                .small()
                .label("Use https instead")
                .on_click(cx.listener(move |v, _, window, cx| {
                    let better = address.replacen("http://", "https://", 1);
                    v.address
                        .update(cx, |s, cx| s.set_value(better, window, cx));
                    v.go_on(window, cx);
                }))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .text_size(px(theme::text::MD))
            .children(host.map(|h| div().font_weight(FontWeight::MEDIUM).truncate().child(h)))
            .child(step)
            .when_some(self.error.clone(), |d, e| {
                d.child(
                    div()
                        .text_size(px(theme::text::SM))
                        .text_color(pal.error_fg)
                        .child(e),
                )
            })
            .children(swap.map(|b| div().flex().child(b)))
            .child(self.buttons(cx))
    }
}

impl BunshnApp {
    /// Add a tool, or go on with `check` of one that is set up already.
    pub(crate) fn open_add_tool(
        &mut self,
        check: Option<ToolCheck>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = check.as_ref().map(|c| c.name.clone());
        let title = title.unwrap_or_else(|| "Add a tool".to_owned());
        let view = self.add_tool_view(check, window, cx);
        let content = view.clone();
        window.open_dialog(cx, move |d, _, _| {
            let enter = content.clone();
            d.title(title.clone())
                .w(px(480.))
                // Enter is the step's main button, from whichever field.
                .on_ok(move |_, window, cx| {
                    enter.update(cx, |v, cx| v.submit(window, cx));
                    false
                })
                .child(content.clone())
        });
        // Else the first button has it.
        view.update(cx, |v, cx| v.focus(window, cx));
    }

    pub(crate) fn add_tool_view(
        &mut self,
        check: Option<ToolCheck>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<AddTool> {
        let me = cx.entity().downgrade();
        cx.new(|cx| {
            let mut v = AddTool::new(self, window, cx, me);
            match check {
                Some(check) => {
                    v.known = true;
                    v.web = !check.host.is_empty();
                    v.checked(check, window, cx);
                }
                None => v.focus(window, cx),
            }
            v
        })
    }
}

// ---- the browser comes back ------------------------------------------------------------------

struct Back {
    code: String,
    issuer: Option<String>,
}

fn query(url: &str, name: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    let found = url.query_pairs().find(|(k, _)| k == name);
    found.map(|(_, v)| v.into_owned())
}

/// The server names the page: nothing but a web page may open.
fn web_page(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
}

/// What the browser asks for: the answer to the sign-in with `state`, or `None` for anything
/// else, such as the page's icon or a page that guesses.
fn read_back(request: &str, state: &str) -> Option<Result<Back, String>> {
    let path = request.strip_prefix("GET ")?.split(' ').next()?;
    let url = format!("http://127.0.0.1{path}");
    if !path.starts_with("/callback?") || query(&url, "state").as_deref() != Some(state) {
        return None;
    }
    if let Some(code) = query(&url, "code") {
        let issuer = query(&url, "iss");
        return Some(Ok(Back { code, issuer }));
    }
    let error = query(&url, "error").unwrap_or_default();
    Some(Err(match error.as_str() {
        "access_denied" => "You did not allow it".to_owned(),
        _ => {
            let why = query(&url, "error_description").unwrap_or(error);
            let why: String = why.chars().take(200).collect();
            format!("The sign-in page said: {why}")
        }
    }))
}

async fn wait_for_browser(listener: smol::Async<TcpListener>, state: &str) -> Result<Back, String> {
    loop {
        let Ok((mut s, _)) = listener.accept().await else {
            return Err("The browser could not come back here".to_owned());
        };
        let head = async {
            let (mut got, mut buf) = (Vec::new(), [0; 2048]);
            while got.len() < 32 << 10 && !got.windows(4).any(|w| w == b"\r\n\r\n") {
                match s.read(&mut buf).await {
                    Ok(n) if n > 0 => got.extend_from_slice(&buf[..n]),
                    _ => break,
                }
            }
            String::from_utf8_lossy(&got).into_owned()
        };
        // Browsers open connections that they then do not use.
        let given_up = async {
            smol::Timer::after(Duration::from_secs(2)).await;
            String::new()
        };
        let head = futures_lite::future::or(head, given_up).await;
        let back = read_back(&head, state);
        let (code, text) = match back {
            Some(_) => ("200 OK", "You can close this page and go back to Bunshn."),
            None => ("404 Not Found", ""),
        };
        let body = format!(
            "<!doctype html><meta charset=utf-8><title>Bunshn</title>\
             <body style=\"font:16px system-ui;margin:20vh auto;text-align:center\">{text}"
        );
        let answer = format!(
            "HTTP/1.1 {code}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
             Referrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let sent = async {
            let _ = s.write_all(answer.as_bytes()).await;
            let _ = s.flush().await;
        };
        let given_up = async {
            smol::Timer::after(Duration::from_secs(2)).await;
        };
        futures_lite::future::or(sent, given_up).await;
        if let Some(back) = back {
            return back;
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::AssetSource as _;

    use super::{TcpListener, bearer, open_to_all, read_back, wait_for_browser};

    #[test]
    fn every_known_tool_has_its_mark() {
        for (name, _) in super::KNOWN_TOOLS {
            let path = match name {
                "AWS" => "icons/cloud.svg".to_owned(),
                _ => format!("icons/tool-{}.svg", name.to_lowercase()),
            };
            assert!(
                crate::theme::Assets.load(&path).unwrap().is_some(),
                "{name}"
            );
        }
    }

    #[test]
    fn only_the_answer_to_this_sign_in_counts() {
        let get = |q: &str| read_back(&format!("GET /callback?{q} HTTP/1.1\r\n\r\n"), "s1");
        let ok = get("code=a%2Fb&state=s1&iss=https%3A%2F%2Fx").unwrap();
        let ok = ok.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            (ok.code.as_str(), ok.issuer.as_deref()),
            ("a/b", Some("https://x"))
        );
        assert!(get("code=a&state=other").is_none());
        assert!(get("code=a").is_none());
        assert!(read_back("GET /favicon.ico HTTP/1.1", "s1").is_none());
        let no = get("error=access_denied&state=s1").unwrap();
        assert_eq!(no.err().as_deref(), Some("You did not allow it"));
    }

    #[test]
    fn waits_for_the_browser() {
        use std::io::{Read as _, Write as _};
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        let browser = std::thread::spawn(move || {
            // One that is never used, and one for the icon.
            let _idle = std::net::TcpStream::connect(at).unwrap();
            let ask = |path: &str| {
                let mut s = std::net::TcpStream::connect(at).unwrap();
                write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
                let mut got = String::new();
                s.read_to_string(&mut got).unwrap();
                got
            };
            assert!(ask("/favicon.ico").starts_with("HTTP/1.1 404"));
            assert!(ask("/callback?code=c&state=s1").contains("close this page"));
        });
        let l = smol::Async::new(l).unwrap();
        let back = smol::block_on(wait_for_browser(l, "s1"));
        assert_eq!(back.ok().map(|b| b.code).as_deref(), Some("c"));
        browser.join().unwrap();
    }

    #[gpui_kit::test]
    fn enter_with_nothing_typed_keeps_the_dialog(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::component::WindowExt as _;
        let (app, cx) = crate::drawn::main_window(cx);
        app.update_in(cx, |a, window, cx| a.open_add_tool(None, window, cx));
        for (key, open) in [("enter", true), ("escape", false)] {
            cx.run_until_parked();
            cx.simulate_keystrokes(key);
            cx.run_until_parked();
            assert_eq!(cx.update(|w, cx| w.has_active_dialog(cx)), open, "{key}");
        }
    }

    #[gpui_kit::test]
    fn each_step_asks_for_what_the_tool_needs(cx: &mut gpui_kit::TestAppContext) {
        use super::{Step, ToolCheck, ToolNeeds};
        let (app, cx) = crate::drawn::app(cx);
        let v = app.update_in(cx, |a, window, cx| a.add_tool_view(None, window, cx));
        let write = |text: &str, cx: &mut gpui_kit::VisualTestContext| {
            v.update_in(cx, |v, window, cx| {
                let s = if v.web { &v.address } else { &v.command };
                s.clone().update(cx, |s, cx| {
                    s.set_value("", window, cx);
                    s.insert(text.to_owned(), window, cx);
                });
            });
            cx.run_until_parked();
        };
        // Settings from a help page, pasted where the address goes.
        let page = "{\"mcpServers\": {\n\"w\": {\n\"command\": \"npx\", \"args\": [\"w\"], \"env\": {\"K\": \"<k>\"}}}}";
        write(page, cx);
        v.read_with(cx, |v, cx| {
            assert_eq!((v.web, v.hint.as_str()), (false, "w"));
            assert_eq!(super::value(&v.command, cx), "npx w");
            assert_eq!(super::value(&v.keys[0].0, cx), "K");
            assert_eq!(v.typed_keys(cx).unwrap_err(), "K needs its key");
        });
        let page =
            r#"{"a": {"url": "https://a.dev/mcp", "headers": {"Authorization": "Bearer k"}}}"#;
        write(page, cx);
        v.read_with(cx, |v, cx| {
            assert_eq!(super::value(&v.address, cx), "https://a.dev/mcp");
            assert!(v.web && !v.headers);
            assert_eq!(v.typed_keys(cx).unwrap().len(), 1);
        });
        // The key that came with it goes to no other address.
        write("https://b.dev/mcp", cx);
        v.read_with(cx, |v, cx| assert!(v.typed_keys(cx).unwrap().is_empty()));

        let mut came = |needs, error: Option<&str>| {
            let check = ToolCheck {
                id: "1".into(),
                name: "b".into(),
                host: "b.dev".into(),
                needs,
                tools: 2,
                error: error.map(Into::into),
                keys: Vec::new(),
            };
            v.update_in(cx, |v, window, cx| {
                v.checked(check, window, cx);
                v.step
            })
        };
        assert_eq!(came(ToolNeeds::Failed, Some("no")), Step::Place);
        assert_eq!(came(ToolNeeds::SignIn, None), Step::SignIn);
        assert_eq!(came(ToolNeeds::Key, Some("refused")), Step::Key);
        // The user is giving a key: no sending back to the sign-in.
        assert_eq!(came(ToolNeeds::SignIn, Some("refused")), Step::Key);
        assert_eq!(came(ToolNeeds::Nothing, None), Step::Name);
        v.read_with(cx, |v, cx| assert_eq!(super::value(&v.name, cx), "b"));

        // An agent set it up and named the key that the user has to give.
        let check = ToolCheck {
            id: "1".into(),
            name: "b".into(),
            host: String::new(),
            needs: ToolNeeds::Key,
            tools: 0,
            error: None,
            keys: vec!["K".into()],
        };
        v.update_in(cx, |v, window, cx| {
            v.web = false;
            v.checked(check, window, cx);
            assert_eq!(super::value(&v.keys[0].0, cx), "K");
            assert_eq!(v.typed_keys(cx).unwrap_err(), "K needs its key");
        });
    }

    #[test]
    fn keys_only_go_over_https() {
        assert!(open_to_all("http://tools.example.com/mcp"));
        assert!(!open_to_all("http://localhost:3000/mcp"));
        assert!(!open_to_all("https://tools.example.com/mcp"));
        assert_eq!(bearer("k".into()), "Bearer k");
        assert_eq!(bearer("Basic k".into()), "Basic k");
    }
}
