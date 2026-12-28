//! Settings > Tools: the MCP servers that Bunshn runs for the agents of every harness.

use bunshn_protocol::{
    FoundTool, Request, Response, SharedTool, ToolCheck, ToolNeeds, ToolServerState, ToolSource,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _, Size, WindowExt as _,
    button::{Button, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenuItem},
    notification::Notification,
    switch::Switch,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::add_tool::sentence;
use crate::env::EnvId;
use crate::git::wait_for_reply;
use crate::net::Reply;
use crate::prefs::{card, heading};
use crate::sidebar::{icon, spinner};
use crate::theme::{self, Palette};

/// What the page shows, of one computer.
pub struct ToolsPage {
    pub env: EnvId,
    /// Asked since the page was last opened.
    pub asked: bool,
    pub list: Vec<SharedTool>,
    /// That computer has no keychain for the keys.
    pub plain: bool,
    /// In the harnesses' own settings, and not shared.
    pub found: Vec<FoundTool>,
    /// The tool that is starting.
    pub busy: Option<String>,
}

impl Default for ToolsPage {
    fn default() -> Self {
        Self {
            env: crate::env::LOCAL.to_owned(),
            asked: false,
            list: Vec::new(),
            plain: false,
            found: Vec::new(),
            busy: None,
        }
    }
}

fn mode_label(per_thread: bool) -> &'static str {
    if per_thread {
        "One per thread"
    } else {
        "One for all threads"
    }
}

impl BunshnApp {
    fn tools_page_for(&mut self, env: EnvId, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs.tools = ToolsPage {
            env,
            asked: true,
            ..ToolsPage::default()
        };
        self.tools_ask(Request::ListSharedTools, None, window, cx);
        self.tools_ask(Request::FindSharedTools, None, window, cx);
        cx.notify();
    }

    /// Ask the page's computer for its tools, or to change them. `busy` starts meanwhile.
    fn tools_ask(
        &mut self,
        req: Request,
        busy: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let env = self.prefs.tools.env.clone();
        let Some(rx) = self.env(&env).and_then(|e| e.dispatch(req)) else {
            return;
        };
        let started = busy.is_some();
        if started {
            self.prefs.tools.busy = busy;
        }
        wait_for_reply(rx, window, cx, move |app, reply, window, cx| {
            app.tools_got(&env, started, reply, window, cx)
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn tools_got(
        &mut self,
        env: &EnvId,
        started: bool,
        reply: Option<Reply>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(Err(e)) = &reply {
            window.push_notification(Notification::error(e.clone()), cx);
        }
        let page = &mut self.prefs.tools;
        if page.env != *env {
            return;
        }
        if started {
            page.busy = None;
        }
        match reply {
            Some(Ok(Response::SharedTools {
                tools: all,
                keychain,
            })) => {
                page.plain = !keychain;
                let known = |f: &FoundTool| all.iter().any(|t| t.name == f.name);
                page.found.retain(|f| !known(f));
                page.list = all;
            }
            Some(Ok(Response::FoundTools(all))) => page.found = all,
            _ => {}
        }
        cx.notify();
    }

    /// Try a tool that is set up already. It is shared at once if it works; else the dialog asks
    /// for what it needs.
    fn try_tool(
        &mut self,
        source: ToolSource,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let env = self.prefs.tools.env.clone();
        let req = Request::CheckSharedTool(source);
        let Some(rx) = self.env(&env).and_then(|e| e.dispatch(req)) else {
            return;
        };
        self.prefs.tools.busy = Some(name);
        cx.notify();
        wait_for_reply(rx, window, cx, move |app, reply, window, cx| {
            if app.prefs.tools.env != env {
                return;
            }
            let name = app.prefs.tools.busy.take();
            match reply {
                Some(Ok(Response::ToolCheck(ToolCheck {
                    needs: ToolNeeds::Nothing,
                    id,
                    name: known,
                    ..
                }))) => {
                    let req = Request::AddSharedTool { id, name: known };
                    app.tools_ask(req, name, window, cx)
                }
                Some(Ok(Response::ToolCheck(check))) => app.open_add_tool(Some(check), window, cx),
                reply => app.tools_got(&env, false, reply, window, cx),
            }
            cx.notify();
        })
        .detach();
    }

    fn tool_row(&self, pal: &Palette, ix: usize, t: &SharedTool, cx: &mut Context<Self>) -> Div {
        let starting = self.prefs.tools.busy.as_deref() == Some(&t.name);
        let busy = self.prefs.tools.busy.is_some();
        let colour = match t.state {
            ToolServerState::Ready => pal.success_fg,
            ToolServerState::SignIn => pal.warning_fg,
            ToolServerState::Failed => pal.error_fg,
            ToolServerState::Starting | ToolServerState::Off => pal.input,
        };
        let lead = if starting {
            spinner(pal, theme::glyph::SM)
        } else {
            crate::panel::dot(pal).bg(colour).into_any_element()
        };
        let locked = t.on && t.state == ToolServerState::SignIn;
        // The button says it.
        let why = t.error.clone().filter(|_| !starting && !locked);
        let unlock = locked.then(|| {
            let name = t.name.clone();
            Button::new(("tool-unlock", ix))
                .small()
                .label(match t.tools {
                    None => "Set up",
                    Some(_) if t.signed_in => "Sign in",
                    Some(_) => "New key",
                })
                .disabled(busy)
                .on_click(cx.listener(move |app, _, window, cx| {
                    let source = ToolSource::Shared(name.clone());
                    app.try_tool(source, name.clone(), window, cx)
                }))
        });
        let count = t.tools.filter(|_| t.state == ToolServerState::Ready);
        let set = |on, per_thread| Request::SetSharedTool {
            name: t.name.clone(),
            on,
            per_thread,
        };
        let app = cx.entity();
        let (per_thread, name) = (t.per_thread, t.name.clone());
        let modes = [false, true].map(|m| (m, set(true, m)));
        let mode = Button::new(("tool-mode", ix))
            .small()
            .ghost()
            .label(mode_label(per_thread))
            .dropdown_caret(true)
            .disabled(busy || !t.on)
            .dropdown_menu(move |mut menu, _, _| {
                for (m, req) in modes.clone() {
                    let (app, name) = (app.clone(), name.clone());
                    let item = PopupMenuItem::new(mode_label(m)).checked(m == per_thread);
                    menu = menu.item(item.on_click(move |_, window, cx| {
                        let (req, busy) = (req.clone(), Some(name.clone()));
                        app.update(cx, |app, cx| app.tools_ask(req, busy, window, cx));
                    }));
                }
                menu
            });
        let (turn_on, turn_off) = (set(true, per_thread), set(false, per_thread));
        let name = t.name.clone();
        let on = Switch::new(("tool-on", ix))
            .checked(t.on)
            .disabled(busy)
            .on_click(cx.listener(move |app, on: &bool, window, cx| {
                let req = if *on { &turn_on } else { &turn_off };
                app.tools_ask(req.clone(), Some(name.clone()), window, cx)
            }));
        let name = t.name.clone();
        let remove = Button::new(("tool-remove", ix))
            .small()
            .ghost()
            .icon(icon("trash"))
            .tooltip("Remove, with its keys")
            .disabled(busy)
            .on_click(cx.listener(move |app, _, window, cx| {
                let name = name.clone();
                app.tools_ask(Request::RemoveSharedTool { name }, None, window, cx)
            }));
        line(pal, lead, &t.name, why)
            .children(count.map(|n| {
                let s = if n == 1 { "" } else { "s" };
                div()
                    .flex_none()
                    .text_size(px(theme::text::SM))
                    .text_color(pal.muted_fg)
                    .child(format!("{n} tool{s}"))
            }))
            .children(unlock)
            .child(mode)
            .child(on)
            .child(remove)
    }

    pub(crate) fn page_tools(
        &mut self,
        pal: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.prefs.tools.asked {
            let env = self.current_env().cfg.id.clone();
            self.tools_page_for(env, window, cx);
        }
        let page = &self.prefs.tools;
        let busy = page.busy.is_some();
        let machine = self.env(&page.env).filter(|_| self.envs.len() > 1);
        let machine = machine.map(|e| {
            let app = cx.entity().downgrade();
            crate::picker::machine_button(
                app.clone(),
                e.cfg.id.clone(),
                crate::picker::machine_name(&e.cfg),
                false,
                pal.muted_fg,
                move |env, window, cx| {
                    app.update(cx, |a, cx| a.tools_page_for(env, window, cx))
                        .ok();
                },
            )
        });
        let rows = page.list.iter().enumerate();
        let rows: Vec<_> = rows
            .map(|(ix, t)| self.tool_row(pal, ix, t, cx).into_any_element())
            .collect();
        let found = page.found.iter().enumerate().map(|(ix, f)| {
            let lead = icon(crate::providers::glyph(f.provider))
                .with_size(Size::Size(px(theme::glyph::MD)))
                .into_any_element();
            let tool = f.clone();
            let starting = page.busy.as_deref() == Some(&f.name);
            line(pal, lead, &f.name, None)
                .when(starting, |d| d.child(spinner(pal, theme::glyph::SM)))
                .child(
                    Button::new(("tool-share", ix))
                        .small()
                        .label("Share")
                        .disabled(busy)
                        .tooltip("Every agent can then use it, with the same keys")
                        .on_click(cx.listener(move |app, _, window, cx| {
                            let (source, name) = (tool.clone(), tool.name.clone());
                            app.try_tool(ToolSource::Found(source), name, window, cx)
                        })),
                )
                .into_any_element()
        });
        let found: Vec<_> = found.collect();
        div()
            .mt(px(16.))
            .children(machine.map(|m| div().flex().mb(px(12.)).child(m)))
            .child(if rows.is_empty() {
                div()
                    .text_size(px(theme::text::MD))
                    .text_color(pal.muted_fg)
                    .child("Tools here work in every agent")
            } else {
                card(pal, rows)
            })
            .child(
                div().flex().mt(px(12.)).child(
                    Button::new("tool-add")
                        .small()
                        .icon(icon("plus"))
                        .label("Add")
                        .disabled(busy)
                        .on_click(
                            cx.listener(|app, _, window, cx| app.open_add_tool(None, window, cx)),
                        ),
                ),
            )
            .when(page.plain && !page.list.is_empty(), |d| {
                d.child(
                    div()
                        .mt(px(12.))
                        .text_size(px(theme::text::SM))
                        .text_color(pal.muted_fg)
                        .child("Bunshn cannot reach a keychain on this computer. Keys are in a file that only your account can read."),
                )
            })
            .when(!found.is_empty(), |d| {
                d.child(heading("Only in one agent", pal))
                    .child(card(pal, found))
            })
            .into_any_element()
    }
}

/// A row: what leads it, a name, why it does not work, and room for the controls.
fn line(pal: &Palette, lead: AnyElement, name: &str, why: Option<String>) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(10.))
        .min_h(px(46.))
        .px(px(16.))
        .py(px(8.))
        .child(
            div()
                .flex()
                .flex_none()
                .justify_center()
                .w(px(theme::glyph::MD))
                .child(lead),
        )
        .child(
            div()
                .flex_basis(px(140.))
                .flex_grow(10_000.)
                .min_w_0()
                .child(
                    div()
                        .text_size(px(theme::text::MD))
                        .font_weight(FontWeight::MEDIUM)
                        .truncate()
                        .child(name.to_owned()),
                )
                .children(why.map(|e| {
                    div()
                        .text_size(px(theme::text::SM))
                        .text_color(pal.error_fg)
                        .child(sentence(e))
                })),
        )
}
