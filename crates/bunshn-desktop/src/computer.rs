//! The page of one computer (`prefs::Page::Computer`): all that belongs to it, and for this one
//! the sharing with other devices.

use bunshn_protocol::{AgentLimits, AgentPriority, ChildEffort, EphemeralEvent, Request, Response};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::{
    Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    input::{Input, InputState},
    radio::{Radio, RadioGroup},
    switch::Switch,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::env::{Env, EnvId, Kind, LOCAL};
use crate::picker::machine_name;
use crate::prefs::{Page, card, heading, row, sized};
use crate::providers::HARNESSES;
use crate::sidebar::icon;
use crate::theme::{self, Palette};

/// The rows of a computer's page, named here so that they also show while it is off.
const AGENTS: [&str; 5] = [
    "Go on after a usage limit",
    "New goals stop at",
    "Suggest the next prompt",
    "Effort of sub-threads that agents start",
    "Many calls in one script",
];
const GIT: [&str; 4] = [
    "Sign in to pull requests",
    "New worktrees go in",
    "Branch names start with",
    "Author",
];
const IDLE: [&str; 4] = [
    "End idle sub-thread agents after",
    "End other idle agents after",
    "Idle agents kept ready",
    "Processor priority",
];

impl BunshnApp {
    /// Settings on the page of the computer `env`.
    pub(crate) fn open_computer(&mut self, env: EnvId, cx: &mut Context<Self>) {
        self.computer = env;
        self.open_settings(Page::Computer, cx);
    }

    /// One row for each computer with its state, then "Add computer".
    pub(crate) fn computer_nav(&self, pal: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let item = |id: ElementId, lead: AnyElement, label: SharedString, active: bool| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .gap(px(10.))
                .h(px(30.))
                .px_2()
                .rounded(px(6.))
                .cursor_pointer()
                .text_color(if active { pal.foreground } else { pal.muted_fg })
                .when(active, |d| d.bg(pal.accent).font_weight(FontWeight::MEDIUM))
                .when(!active, |d| d.hover(|s| s.bg(pal.accent.opacity(0.5))))
                .child(
                    div()
                        .flex()
                        .justify_center()
                        .w(px(theme::glyph::MD))
                        .child(lead),
                )
                .child(div().min_w_0().truncate().child(label))
        };
        let mut all: Vec<AnyElement> = self
            .envs
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let env = e.cfg.id.clone();
                let active = self.page == Page::Computer && self.computer == env;
                let dot = div().size(px(7.)).rounded_full().bg(state(e, pal).0);
                let id = ElementId::from(("computer-nav", i));
                item(id, dot.into_any_element(), machine_name(&e.cfg), active)
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.computer.clone_from(&env);
                        app.show_page(Page::Computer, cx);
                    }))
                    .into_any_element()
            })
            .collect();
        let plus = icon("plus").with_size(Size::Size(px(theme::glyph::MD)));
        all.push(
            item(
                "computer-add".into(),
                plus.into_any_element(),
                "Add computer".into(),
                false,
            )
            .on_click(cx.listener(|app, _, window, cx| {
                app.open_add_env(window, cx);
            }))
            .into_any_element(),
        );
        all
    }

    pub(crate) fn page_computer(
        &mut self,
        pal: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = self.computer.clone();
        let Some(e) = self.env(&id) else {
            return div().into_any_element();
        };
        let (live, local) = (e.connected(), id == LOCAL);
        let top = self.computer_top(&id, pal, cx);
        let agents = if live {
            self.computer_agents(&id, pal, cx)
        } else {
            self.computer_agents_off(&id, pal, cx)
        };
        let git = if live {
            self.computer_git(&id, pal, window, cx)
        } else {
            vec![card(pal, greyed(pal, &GIT)).into_any_element()]
        };
        let idle = if live {
            self.computer_idle(&id, pal, window, cx)
        } else {
            greyed(pal, &IDLE)
        };
        let share = local.then(|| self.computer_share(pal, cx));
        let certificate = self.certificate(&id).map(|print| {
            let print = mono(pal, print);
            card(pal, vec![row(pal, "Certificate", None, print)]).mt(px(22.))
        });
        let remove = (!local).then(|| {
            let id = id.clone();
            let button = Button::new("computer-rm")
                .label("Remove\u{2026}")
                .small()
                .on_click(cx.listener(move |app, _, window, cx| {
                    app.confirm_remove_environment(id.clone(), window, cx)
                }));
            card(pal, vec![row(pal, "Remove computer", None, button)]).mt(px(22.))
        });
        div()
            .child(card(pal, top).mt(px(22.)))
            .children(share)
            .child(heading("Agents", pal))
            .child(card(pal, agents))
            .child(heading("Git", pal))
            .children(git)
            .when(!idle.is_empty(), |d| {
                d.child(heading("Idle agents", pal)).child(card(pal, idle))
            })
            .children(certificate)
            .children(remove)
            .into_any_element()
    }

    /// Its state, name, address and server.
    fn computer_top(&self, id: &EnvId, pal: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some((i, e)) = (self.envs.iter().enumerate()).find(|(_, e)| &e.cfg.id == id) else {
            return Vec::new();
        };
        let (dot, said) = state(e, pal);
        let shown = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(div().size(px(7.)).rounded_full().bg(dot));
        let connected = if e.connected() { "Connected" } else { "" };
        let mut rows = vec![row(
            pal,
            "State",
            said.as_deref(),
            shown.child(mono(pal, connected.to_owned())),
        )];
        if *id != LOCAL {
            let named = id.clone();
            let rename = Button::new("computer-name")
                .icon(icon("pencil"))
                .ghost()
                .small()
                .tooltip("Rename computer")
                .on_click(cx.listener(move |app, _, window, cx| {
                    let what = crate::menus::Renamed::Environment(named.clone());
                    app.open_rename(what, window, cx)
                }));
            let name = div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(theme::text::MD))
                        .child(e.cfg.name.clone()),
                )
                .child(rename);
            rows.push(row(pal, "Name", None, name));
            rows.push(row(pal, "Address", None, mono(pal, e.cfg.describe())));
        }
        let version = match (&e.version, e.connected()) {
            (Some(v), true) => v.to_string(),
            (Some(v), false) => format!("{v} (offline)"),
            (None, _) => "not connected yet".to_owned(),
        };
        rows.push(row(pal, "Server version", None, mono(pal, version)));
        if let Some(update) = self.server_update_line(id, i, pal, cx) {
            rows.push(
                div()
                    .px(px(16.))
                    .py(px(8.))
                    .child(update)
                    .into_any_element(),
            );
        }
        rows
    }

    fn certificate(&self, id: &str) -> Option<String> {
        let print = match &self.env(id)?.cfg.kind {
            Kind::Quic { cert_sha256, .. } => cert_sha256.clone(),
            _ if id == LOCAL => {
                bunshn_client::load_pairing(&self.data_dir)
                    .ok()?
                    .cert_sha256
            }
            _ => return None,
        };
        Some(crate::env::short_fingerprint(&print))
    }

    /// Agents: what goes on by itself, and what each harness there is.
    fn computer_agents(
        &mut self,
        id: &EnvId,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if !self.prefs.suggests_asked {
            self.fetch_suggests(cx);
        }
        let switch = self.always_switch("always-go-on", id.clone(), cx);
        let what = "Threads that a usage limit stopped, when it resets within a day";
        let mut rows = vec![row(pal, AGENTS[0], Some(what), switch)];
        if let Some(fields) = self.goal_default_fields(id, pal) {
            let what = "Whichever comes first. Tokens count where the harness gives no price";
            rows.push(row(pal, AGENTS[1], Some(what), fields));
        }
        rows.extend(self.harness_rows(id, pal));
        if let Some(switch) = self.suggest_switch(id, cx) {
            let what = "Claude Code: one more request after each reply, from your plan";
            rows.push(row(pal, AGENTS[2], Some(what), switch));
        }
        rows.extend(self.child_effort_row(id, pal, cx));
        rows.extend(self.code_mode_row(id, pal, cx));
        rows
    }

    /// Whether agents get scripts: only of a server that says so.
    fn code_mode_row(
        &self,
        id: &EnvId,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (on, barred) = self.code_mode.get(id)?;
        let env = id.clone();
        let switch = Switch::new("code-mode").checked(*on).on_click(cx.listener(
            move |app, on: &bool, _, cx| {
                let Some(e) = app.env(&env) else { return };
                // The server tells what it then is.
                e.dispatch(Request::SetCodeMode { on: *on });
                cx.notify();
            },
        ));
        let what = code_mode_text(*on, barred.as_deref());
        Some(row(pal, AGENTS[4], Some(&what), switch))
    }

    /// Which harnesses are there, as last heard.
    fn harness_rows(&self, id: &EnvId, pal: &Palette) -> Vec<AnyElement> {
        let e = self.env(id);
        let live = e.is_some_and(Env::connected);
        let known = e.and_then(|e| e.harnesses.as_ref());
        (HARNESSES.iter())
            .map(|h| {
                let found = known.and_then(|l| l.iter().find(|x| x.provider == h.provider));
                let (colour, text) = match found.map(|x| &x.version) {
                    Some(Some(v)) => (pal.muted_fg, format!("v{v}")),
                    Some(None) => (pal.warning_fg, "Not found".to_owned()),
                    None if live => (pal.muted_fg, "checking\u{2026}".to_owned()),
                    None => (pal.muted_fg, "offline".to_owned()),
                };
                row(pal, h.name, None, mono(pal, text).text_color(colour))
            })
            .collect()
    }

    /// The same rows for a computer that is off: greyed, with what is still known.
    fn computer_agents_off(
        &self,
        id: &EnvId,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        // Both switches are disabled while their computer is off.
        let on = self.always_switch("always-go-on", id.clone(), cx);
        let mut rows = vec![
            row(pal, AGENTS[0], None, on),
            row(pal, AGENTS[1], None, div()),
        ];
        rows.extend(self.harness_rows(id, pal));
        let suggest = div().children(self.suggest_switch(id, cx));
        rows.push(row(pal, AGENTS[2], None, suggest));
        rows.push(row(pal, AGENTS[3], None, div()));
        rows.push(row(pal, AGENTS[4], None, div()));
        rows.into_iter()
            .map(|r| div().opacity(0.5).child(r).into_any_element())
            .collect()
    }

    /// The effort of sub-threads that agents start: each server keeps its own, one that says so.
    fn child_effort_row(
        &self,
        id: &EnvId,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        const CHOICES: [(&str, ChildEffort); 2] = [
            ("The model's default effort", ChildEffort::ModelDefault),
            ("The parent's effort", ChildEffort::Parent),
        ];
        let now = self.env(id)?.runs.get()?.children;
        let env = id.clone();
        let pick = RadioGroup::horizontal("child-effort")
            .children(CHOICES.map(|(label, _)| Radio::new(label).label(label)))
            .selected_index(CHOICES.iter().position(|(_, c)| *c == now))
            .on_click(cx.listener(move |app, ix: &usize, _, cx| {
                app.set_child_effort(&env, CHOICES[*ix].1, cx);
            }));
        Some(row(pal, AGENTS[3], None, pick))
    }

    fn set_child_effort(&mut self, env: &str, effort: ChildEffort, cx: &mut Context<Self>) {
        let Some(e) = self.env_mut(env) else {
            return;
        };
        let Some(mut told) = e.runs.get().cloned() else {
            return;
        };
        // Shown at once; what the server says then holds.
        told.children = effort;
        e.runs.hear(&EphemeralEvent::RunDefaults(told));
        if let Some(rx) = e.dispatch(Request::SetChildEffort(effort)) {
            cx.spawn(async move |this, cx| {
                let reply = rx.recv().await.ok();
                this.update(cx, |app, cx| app.on_reply(reply, cx)).ok();
            })
            .detach();
        }
        cx.notify();
    }

    /// Show the git settings and sign-ins of the computer `env`.
    fn git_page_for(&mut self, env: EnvId, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs.git_asked = true;
        if self.prefs.git_env != env {
            self.prefs.git_env.clone_from(&env);
            self.prefs.git = None;
            self.prefs.forges.clear();
            for input in [&self.prefs.git_dir, &self.prefs.git_prefix] {
                input.update(cx, |i, cx| i.set_value("", window, cx));
            }
        }
        self.git_settings_ask(Request::GetGitSettings, window, cx);
        self.forges_ask(Request::ListForges, window, cx);
        cx.notify();
    }

    /// Sign-ins, worktrees and the author, of this computer's git.
    fn computer_git(
        &mut self,
        id: &EnvId,
        pal: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if !self.prefs.git_asked || self.prefs.git_env != *id {
            self.git_page_for(id.clone(), window, cx);
        }
        let info = self.prefs.git.as_ref();
        let author = match info.map(|g| g.author.clone()) {
            Some(Some(a)) => mono(pal, a),
            Some(None) => mono(pal, "not set".into()),
            None => div(),
        };
        let input = |state: &Entity<InputState>, w: f32| {
            sized(w)
                .font_family(theme::mono())
                .child(Input::new(state).small())
        };
        // Hosts come from the projects' remotes: with none, there is nothing to sign in to.
        let mut rows = self.forge_rows(pal, cx);
        rows.push(row(pal, GIT[1], None, input(&self.prefs.git_dir, 460.)));
        rows.push(row(pal, GIT[2], None, input(&self.prefs.git_prefix, 140.)));
        rows.push(row(pal, GIT[3], None, author));
        vec![card(pal, rows).into_any_element()]
    }

    /// The limits on agents, where the server there has them.
    fn computer_idle(
        &mut self,
        id: &EnvId,
        pal: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(limits) = self.agent_limits.get(id).copied() else {
            return Vec::new();
        };
        // Another desktop may have changed them.
        if !std::mem::replace(&mut self.prefs.limits_asked, true) {
            self.agent_limits_ask(id, Request::GetAgentLimits, window, cx);
        }
        self.agent_rows(pal, id, limits, cx)
    }

    /// Ask `env` for its agent limits, or to change them.
    fn agent_limits_ask(
        &self,
        env: &EnvId,
        req: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = env.clone();
        let done = move |app: &mut Self, reply, window: &mut Window, cx: &mut Context<Self>| {
            use gpui_kit::component::notification::Notification;
            match reply {
                Some(Ok(Response::AgentLimits(limits))) => {
                    app.agent_limits.insert(id, limits);
                    cx.notify();
                }
                Some(Err(e)) => window.push_notification(Notification::error(e), cx),
                _ => {}
            }
        };
        self.request_to(env, req, window, cx, done);
    }

    fn agent_rows(
        &self,
        pal: &Palette,
        env: &EnvId,
        limits: AgentLimits,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let change = |sub_thread_minutes, other_minutes, warm, priority| Request::SetAgentLimits {
            sub_thread_minutes,
            other_minutes,
            warm,
            priority,
        };
        let radios = |id: &'static str,
                      labels: &[&'static str],
                      selected: Option<usize>,
                      request: Box<dyn Fn(usize) -> Request>| {
            let env = env.clone();
            labels
                .iter()
                .enumerate()
                .fold(RadioGroup::horizontal(id), |g, (i, l)| {
                    g.child(Radio::new((id, i)).label(*l))
                })
                .selected_index(selected)
                .on_click(cx.listener(move |app, ix: &usize, window, cx| {
                    app.agent_limits_ask(&env, request(*ix), window, cx);
                }))
        };
        let at = |all: &[u32], value| all.iter().position(|v| *v == value);
        const SUB: [u32; 4] = [1, 5, 15, 30];
        const OTHER: [u32; 4] = [5, 15, 30, 60];
        const WARM: [u32; 5] = [0, 2, 4, 8, 16];
        const PRIORITY: [AgentPriority; 3] = [
            AgentPriority::Normal,
            AgentPriority::BelowNormal,
            AgentPriority::Low,
        ];
        let sub = radios(
            "sub-idle",
            &["1 min", "5 min", "15 min", "30 min"],
            at(&SUB, limits.sub_thread_minutes),
            Box::new(move |i| change(Some(SUB[i]), None, None, None)),
        );
        let other = radios(
            "other-idle",
            &["5 min", "15 min", "30 min", "60 min"],
            at(&OTHER, limits.other_minutes),
            Box::new(move |i| change(None, Some(OTHER[i]), None, None)),
        );
        let warm = radios(
            "warm",
            &["0", "2", "4", "8", "16"],
            at(&WARM, limits.warm),
            Box::new(move |i| change(None, None, Some(WARM[i]), None)),
        );
        let priority = radios(
            "priority",
            &["Normal", "Below normal", "Low"],
            PRIORITY.iter().position(|p| *p == limits.priority),
            Box::new(move |i| change(None, None, None, Some(PRIORITY[i]))),
        );
        vec![
            row(pal, IDLE[0], None, sub),
            row(pal, IDLE[1], None, other),
            row(pal, IDLE[2], None, warm),
            row(
                pal,
                IDLE[3],
                Some(
                    "Agents and what they start themselves. Commands they run through Bunshn stay \
                     at normal. Applies to agents started after the change",
                ),
                priority,
            ),
        ]
    }

    /// Only for this computer: whether phones and other computers reach it, and which do.
    fn computer_share(&mut self, pal: &Palette, cx: &mut Context<Self>) -> Div {
        let pairing = bunshn_client::load_pairing(&self.data_dir).ok();
        let address = pairing.map_or("unknown".into(), |p| p.addr.to_string());
        let mut rows = vec![
            row(
                pal,
                "Allow other devices",
                self.pair_restart()
                    .then_some("Applies when Bunshn next starts"),
                self.switch(
                    "set-listen-public",
                    self.settings.listen_public,
                    cx,
                    |a, v, _, cx| {
                        a.settings.listen_public = v;
                        crate::net::set_listen_public(v);
                        a.hide_pair_code(cx);
                    },
                ),
            ),
            row(pal, "Server address", None, mono(pal, address)),
        ];
        rows.extend(self.pair_phone_rows(pal, cx));
        let devices = self.device_rows(pal, cx);
        div()
            .child(heading("Share it", pal))
            .child(card(pal, rows))
            .when(!devices.is_empty(), |d| {
                d.child(heading("Paired devices", pal))
                    .child(card(pal, devices))
            })
    }
}

/// The dot of a computer, and why it is not connected.
fn state(e: &Env, pal: &Palette) -> (Hsla, Option<String>) {
    match &e.status {
        crate::net::Status::Connected => (pal.success, None),
        crate::net::Status::Connecting => {
            (pal.warning_fg, Some(e.cfg.kind.connecting().to_owned()))
        }
        crate::net::Status::Disconnected(r) => (pal.error, Some(r.clone())),
    }
}

fn mono(pal: &Palette, t: String) -> Div {
    div()
        .max_w(px(320.))
        .truncate()
        .font_family(theme::mono())
        .text_size(px(theme::text::SM))
        .text_color(pal.muted_fg)
        .child(t)
}

/// The rows of a computer that is off: there, and greyed.
fn greyed(pal: &Palette, titles: &[&str]) -> Vec<AnyElement> {
    titles
        .iter()
        .map(|t| {
            div()
                .opacity(0.5)
                .child(row(pal, t, None, div()))
                .into_any_element()
        })
        .collect()
}

/// What the switch for scripts does, or why it does nothing though it is on.
fn code_mode_text(on: bool, barred: Option<&str>) -> String {
    match barred.filter(|_| on) {
        Some(why) => format!("No effect now. {}", bunshn_client::words::visible(why)),
        None => "Claude Code: only the answer fills the context. Each call still asks as it does \
                 now. For agents that start from now on"
            .into(),
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{
        AgentLimits, AgentPriority, ChildEffort, EphemeralEvent, Forge, Request, RunDefaults,
    };
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use crate::env::{EnvConfig, Kind, LOCAL};
    use crate::net::{Cmd, Status};
    use crate::prefs::Page;
    use crate::prefs::tests::{SHOWN, git, settings};
    use crate::settings::DictationMode;
    use crate::{BunshnApp, drawn};

    #[test]
    fn the_switch_for_scripts_says_why_it_does_nothing() {
        let why = Some("A hook may block tools");
        let text = super::code_mode_text(true, why);
        assert_eq!(text, "No effect now. A hook may block tools");
        for (on, barred) in [(true, None), (false, why), (false, None)] {
            assert!(super::code_mode_text(on, barred).starts_with("Claude Code:"));
        }
    }

    /// This computer and a paired one, both there and with everything said, and what they are
    /// asked. The Settings window is open.
    fn two_computers(
        cx: &mut TestAppContext,
    ) -> (
        Entity<BunshnApp>,
        VisualTestContext,
        [async_channel::Receiver<Cmd>; 2],
    ) {
        let (app, cx) = drawn::main_window(cx);
        let (near, near_asked) = async_channel::unbounded();
        let (far, far_asked) = async_channel::unbounded();
        app.update(cx, |app, cx| {
            let cfg = EnvConfig {
                id: "far".into(),
                name: "Tower".into(),
                kind: Kind::Quic {
                    addr: "tower:7878".into(),
                    cert_sha256: "ab".repeat(32),
                    token: "t".to_owned().into(),
                },
            };
            let env = crate::start_env(cfg, &app.data_dir, &app.net_tx, cx);
            app.envs.push(env);
            for (e, cmds) in app.envs.iter_mut().zip([near, far]) {
                e.cmds = cmds;
                e.status = Status::Connected;
                e.suggests = Some(true);
                e.harnesses = Some(Vec::new());
                e.runs.hear(&EphemeralEvent::RunDefaults(RunDefaults {
                    projects: Vec::new(),
                    children: ChildEffort::Parent,
                    extra: Vec::new(),
                }));
                let limits = AgentLimits {
                    sub_thread_minutes: 5,
                    other_minutes: 15,
                    warm: 4,
                    priority: AgentPriority::BelowNormal,
                };
                app.agent_limits.insert(e.cfg.id.clone(), limits);
                app.code_mode.insert(e.cfg.id.clone(), (true, None));
            }
            app.open_settings(Page::Appearance, cx);
        });
        let there = settings(cx);
        (app, there, [near_asked, far_asked])
    }

    /// The rows of the page that `open` leads to.
    fn rows(
        app: &Entity<BunshnApp>,
        cx: &mut VisualTestContext,
        open: impl FnOnce(&mut BunshnApp, &mut gpui_kit::Context<BunshnApp>),
    ) -> Vec<String> {
        SHOWN.with_borrow_mut(Vec::clear);
        app.update(cx, open);
        cx.run_until_parked();
        SHOWN.take()
    }

    /// The rows that the settings of the specification's table have, by their page. Memory,
    /// Tools, Skills, Projects, Agents and Shortcuts are lists of their own.
    #[gpui_kit::test]
    fn every_setting_has_a_page(cx: &mut TestAppContext) {
        let (app, mut cx, _asked) = two_computers(cx);
        app.update(&mut cx, |app, _| {
            app.settings.dictation.mode = DictationMode::Custom;
            app.settings.dictation.custom = "shorter".into();
        });
        let mut pages: Vec<(Page, Vec<&str>)> = vec![
            (
                Page::Appearance,
                vec![
                    "Palette",
                    "Reduce motion",
                    "Zoom",
                    "Font",
                    "Font size",
                    "Chat font",
                    "Chat font size",
                    "Reply font",
                    "Line height",
                    "Code font",
                    "Code block size",
                    "Code colours",
                    "Diagram font",
                    "Sidebar",
                    "Details panel",
                    "Open files in another editor",
                    "Tools open in",
                    "Tool panel tabs",
                ],
            ),
            (
                Page::Chats,
                vec![
                    "Agent's work",
                    "Chat width",
                    "Show timestamps",
                    "While an agent works, Enter",
                    "Group threads",
                    "Sub-threads",
                    "Density",
                    "Inbox: show a thread in",
                    "Archive settled threads",
                    "Global orchestrator thread",
                    "Delete the branch with its worktree",
                ],
            ),
            (
                Page::Notifications,
                vec![
                    "An agent needs you",
                    "A turn is finished",
                    "A turn failed",
                    "A goal is met, or stops",
                    "A limit stops a thread, or it goes on again",
                    "While Bunshn is in front",
                ],
            ),
            (
                Page::Voice,
                vec![
                    "Read replies aloud",
                    "Voice",
                    "Speed",
                    "Read the last reply",
                    "English voice",
                    "Dictate",
                    "Tidy dictation",
                    "Rewrite with",
                    "Speech model",
                ],
            ),
            (
                Page::About,
                vec![
                    "Update automatically",
                    "What's new",
                    "Bunshn desktop",
                    "Protocol",
                    "Data directory",
                    "ssh",
                    "Reset desktop settings",
                ],
            ),
        ];
        if !cfg!(target_os = "macos") {
            pages[0]
                .1
                .push("Keep running in the tray when the window closes");
        }
        if cfg!(windows) {
            pages[2].1.push("Sound");
        }
        for (page, wanted) in pages {
            let shown = rows(&app, &mut cx, |app, cx| app.show_page(page, cx));
            for title in wanted {
                assert!(shown.iter().any(|t| t == title), "{page:?}: {title}");
            }
        }

        let computer = [
            super::AGENTS.as_slice(),
            &super::GIT[1..],
            &super::IDLE,
            &["State", "Server version", "Certificate", "Claude Code"],
        ]
        .concat();
        let near = ["Allow other devices", "Server address"];
        let far = ["Name", "Address", "Remove computer"];
        for (env, own) in [(LOCAL, near.as_slice()), ("far", &far)] {
            let open = |app: &mut BunshnApp, cx: &mut gpui_kit::Context<BunshnApp>| {
                app.computer = env.to_owned();
                app.show_page(Page::Computer, cx);
            };
            rows(&app, &mut cx, open);
            // The git settings come from the computer.
            let shown = rows(&app, &mut cx, |app, cx| {
                app.prefs.git = Some(git());
                app.set_forges(
                    &env.to_owned(),
                    vec![Forge {
                        host: "github.com".into(),
                        kind: None,
                        user: None,
                        code_sign_in: true,
                    }],
                    cx,
                );
                cx.notify();
            });
            let host = crate::forge::name("github.com");
            for title in computer.iter().chain(own).chain([&host]) {
                // The certificate of this computer is read from a pairing file, not there here.
                if *title == "Certificate" && env == LOCAL {
                    continue;
                }
                assert!(shown.iter().any(|t| t == title), "{env}: {title}");
            }
        }

        // Off: nothing of it is hidden.
        app.update(&mut cx, |app, _| {
            app.envs[1].status = Status::Disconnected("asleep".into());
        });
        let off = rows(&app, &mut cx, |app, cx| {
            app.computer = "far".into();
            app.show_page(Page::Computer, cx);
            cx.notify();
        });
        let all = [
            &super::AGENTS[..],
            &super::GIT,
            &super::IDLE,
            &["Claude Code"],
        ];
        for title in all.concat() {
            assert!(off.iter().any(|t| t == title), "offline: {title}");
        }
    }

    #[gpui_kit::test]
    fn what_was_typed_is_saved_when_its_page_is_left(cx: &mut TestAppContext) {
        let (app, mut cx, [near, far]) = two_computers(cx);
        let open = |cx: &mut VisualTestContext, env: &str| {
            app.update(cx, |app, cx| {
                app.computer = env.to_owned();
                app.show_page(Page::Computer, cx);
            });
            cx.run_until_parked();
            app.update(cx, |app, cx| {
                app.prefs.git = Some(git());
                cx.notify();
            });
        };
        let typed = |cx: &mut VisualTestContext, text: &str| {
            app.update_in(cx, |app, window, cx| {
                let field = app.prefs.git_prefix.clone();
                field.update(cx, |i, cx| i.set_value(text, window, cx));
            });
        };
        let sent = |asked: &async_channel::Receiver<Cmd>| {
            std::iter::from_fn(|| asked.try_recv().ok())
                .filter_map(|cmd| {
                    let prefix = match &cmd.req {
                        Request::SetGitSettings { branch_prefix, .. } => branch_prefix.clone(),
                        _ => None,
                    };
                    // Not answered, but not lost either.
                    std::mem::forget(cmd.reply);
                    prefix
                })
                .collect::<Vec<_>>()
        };
        // To another computer.
        open(&mut cx, LOCAL);
        typed(&mut cx, "near/");
        open(&mut cx, "far");
        assert_eq!(sent(&near), ["near/"]);
        // To another page.
        typed(&mut cx, "far/");
        app.update(&mut cx, |app, cx| app.show_page(Page::Appearance, cx));
        cx.run_until_parked();
        assert_eq!(sent(&far), ["far/"]);
        app.update_in(&mut cx, |app, window, cx| {
            let field = app.prefs.own_editor.clone();
            field.update(cx, |i, cx| i.set_value("ed {file}", window, cx));
        });
        app.update(&mut cx, |app, cx| app.show_page(Page::Chats, cx));
        cx.run_until_parked();
        app.read_with(&cx, |app, _| {
            assert_eq!(app.settings.own_editor, "ed {file}");
        });
    }
}
