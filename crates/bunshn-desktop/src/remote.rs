//! Remote environments in the UI: adding (QUIC pairing or SSH host), removing, and keeping
//! each environment's projects and threads apart.

use std::collections::HashSet;

use bunshn_protocol::{ORCHESTRATOR_PROJECT, Project, ProjectId, Thread};
use gpui_kit::component::{
    Disableable as _, Sizable as _, Size, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    notification::Notification,
    tab::{self, TabBar},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::env::{self, Kind};
use crate::sidebar::icon;
use crate::theme::{self, palette};

/// Every server has an orchestrator, all under one project id. Only Local's is shown: another
/// server's would get what is typed for ours.
pub(crate) fn shown(env_id: &str, project: &ProjectId) -> bool {
    env_id == env::LOCAL || project.0 != ORCHESTRATOR_PROJECT
}

impl BunshnApp {
    /// Swap in an environment's snapshot, leaving the other environments' state alone.
    /// Projects stay grouped in environment order.
    pub(crate) fn replace_env_state(
        &mut self,
        env_id: &str,
        mut projects: Vec<Project>,
        mut threads: Vec<Thread>,
    ) {
        projects.retain(|p| shown(env_id, &p.id));
        threads.retain(|t| shown(env_id, &t.project_id));
        let old: HashSet<_> = self
            .project_env
            .iter()
            .filter(|(_, e)| e.as_str() == env_id)
            .map(|(p, _)| p.clone())
            .collect();
        self.projects.retain(|p| !old.contains(&p.id));
        // Projectless threads (the orchestrator's) live on the Local server.
        let local = self.envs[0].cfg.id == env_id;
        self.threads
            .retain(|t| !old.contains(&t.project_id) && !(local && t.projectless()));
        self.project_env.retain(|_, e| e != env_id);
        for p in &projects {
            self.project_env.insert(p.id.clone(), env_id.to_owned());
        }
        self.projects.extend(projects);
        self.threads.extend(threads);
        self.sort_projects();
        self.rejoin();
    }

    /// List a new or changed project.
    pub(crate) fn put_project(&mut self, env_id: env::EnvId, p: Project) {
        // Other folders hold other repositories: ask for them again.
        let moved = |old: &Project| old.path != p.path || old.folders != p.folders;
        if self.projects.iter().any(|o| o.id == p.id && moved(o)) {
            self.asked_remotes.remove(&p.id);
        }
        self.project_env.insert(p.id.clone(), env_id);
        crate::upsert(&mut self.projects, p, |p| &p.id);
        self.sort_projects();
        self.rejoin();
    }

    /// By environment, as the user put them, "No project" last in each.
    fn sort_projects(&mut self) {
        let mut projects = std::mem::take(&mut self.projects);
        projects.sort_by_cached_key(|p| {
            let id = self.project_env.get(&p.id);
            let env = self.envs.iter().position(|e| Some(&e.cfg.id) == id);
            let place = self.settings.project_order.iter().position(|o| o == &p.id);
            (
                env.unwrap_or(usize::MAX),
                p.main_thread().is_none(),
                place.unwrap_or(usize::MAX),
            )
        });
        self.projects = projects;
    }

    /// Connect a remote environment and remember it; one that is known connects anew.
    pub(crate) fn add_environment(
        &mut self,
        kind: Kind,
        typed: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cfg = env::put(&mut self.settings.environments, kind, typed);
        self.save_settings();
        let started = crate::start_env(cfg, &self.data_dir, &self.net_tx, cx);
        // Dropping the old command sender ends its network loop.
        match self.env_mut(&started.cfg.id) {
            Some(e) => *e = started,
            None => self.envs.push(started),
        }
        self.sync_selects(window, cx);
        cx.notify();
    }

    pub(crate) fn rename_environment(
        &mut self,
        id: &str,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = env::free_name(&self.settings.environments, name, Some(id));
        let saved = self.settings.environments.iter_mut();
        let live = self.envs.iter_mut().map(|e| &mut e.cfg);
        for cfg in saved.chain(live).filter(|c| c.id == id) {
            cfg.name.clone_from(&name);
        }
        self.save_settings();
        // Overview's lanes carry the name.
        self.overview.version += 1;
        self.sync_selects(window, cx);
        cx.notify();
    }

    /// Disconnect and forget a remote environment; its projects leave the sidebar.
    pub(crate) fn remove_environment(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if id == env::LOCAL {
            return;
        }
        self.forget_asked(id);
        self.forget_facts_server(id);
        self.settings.seen.retain(|s| s.env != id);
        self.settings.looks.remove(id);
        self.settings.waiting.retain(|w| w.env != id);
        let of = &self.project_env;
        self.links
            .said
            .retain(|p, _| of.get(p).is_none_or(|e| e != id));
        // Dropping the command sender ends the environment's network loop.
        self.envs.retain(|e| e.cfg.id != id);
        self.settings.environments.retain(|e| e.id != id);
        self.save_settings();
        self.edits_of_env(id);
        self.outbox_forget(id, window, cx);
        self.replace_env_state(id, Vec::new(), Vec::new());
        if self.add_env == id {
            self.add_env = env::LOCAL.to_owned();
        }
        let gone = |p: &bunshn_protocol::ProjectId| !self.projects.iter().any(|q| &q.id == p);
        if self.draft.as_ref().is_some_and(|d| gone(&d.project_id)) {
            self.draft = None;
        }
        if self.selected_thread().is_none() {
            self.drop_dictation(cx);
            self.selected = self.first_thread();
            if let Some(id) = self.selected.clone() {
                self.select(id, window, cx);
            }
        }
        cx.notify();
    }

    /// Composer host select: switch a draft to another environment (its first project), or
    /// start adding a project there when it has none.
    pub(crate) fn set_host(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if name == crate::composer::ADD_HOST {
            self.open_add_env(window, cx);
            self.sync_selects(window, cx);
            return;
        }
        let Some(env_id) = self
            .envs
            .iter()
            .find(|e| e.cfg.name == name)
            .map(|e| e.cfg.id.clone())
        else {
            return;
        };
        self.add_env = env_id.clone();
        // In a joined project the computer changes and the project stays.
        let of = self.draft.as_ref().map(|d| &d.project_id);
        let of = of.or_else(|| self.selected_thread().map(|t| &t.project_id));
        if let Some(of) = of.filter(|p| self.joined.is_joined(p)).cloned()
            && let Some(there) = self.member_on(&of, &env_id)
        {
            // Without a draft only an unused main thread moves over; any other thread stays.
            let on_main = self
                .selected_thread()
                .is_some_and(|t| self.project(&of).and_then(|p| p.main_thread()) == Some(&t.id));
            if there == of || (self.draft.is_none() && !on_main) {
                return self.sync_selects(window, cx);
            }
            if self.env(&env_id).is_some_and(|e| e.connected()) {
                if self.draft.is_some() {
                    self.move_draft(there, window, cx);
                } else if let Some(main) =
                    self.project(&there).and_then(|p| p.main_thread().cloned())
                {
                    // An unused main thread was open: its box goes to the other one.
                    self.readdress(bunshn_protocol::MessageTo::Thread(main.clone()), window, cx);
                    self.select(main, window, cx);
                }
            }
            self.sync_selects(window, cx);
            return cx.notify();
        }
        let first = self
            .projects
            .iter()
            .find(|p| self.project_env.get(&p.id) == Some(&env_id))
            .map(|p| p.id.clone());
        match first {
            Some(p) => self.move_draft(p, window, cx),
            None => self.open_add_project(window, cx),
        }
        self.sync_selects(window, cx);
        cx.notify();
    }

    /// Ask before removing: a paired server's token is gone once removed.
    pub(crate) fn confirm_remove_environment(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self.env(&id).map(|e| e.cfg.name.clone()) else {
            return;
        };
        let app = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, id) = (app.clone(), id.clone());
            alert
                .title(format!("Remove {name}?"))
                .description(
                    "Its projects leave the sidebar; nothing on that machine is deleted. To come \
                     back, a paired one needs a new code.",
                )
                .confirm()
                .ok_text("Remove")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Cancel")
                .on_ok(move |_, window, cx| {
                    app.update(cx, |app, cx| app.remove_environment(&id, window, cx));
                    true
                })
        });
    }

    pub(crate) fn open_add_env(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<AddEnvView> {
        let app = cx.entity().downgrade();
        let view = cx.new(|cx| AddEnvView::new(app, self.data_dir.clone(), window, cx));
        let focus = std::cell::Cell::new(true);
        let first = view.read(cx).addr.clone();
        let form = view.clone();
        window.open_dialog(cx, move |d, window, cx| {
            if focus.replace(false) {
                first.update(cx, |i, cx| i.focus(window, cx));
            }
            let enter = view.clone();
            d.title("Add computer")
                .w(px(520.))
                // Enter is the Add button; the form closes itself once added.
                .on_ok(move |_, window, cx| {
                    enter.update(cx, |v, cx| v.submit(window, cx));
                    false
                })
                .child(view.clone())
        });
        form
    }
}

impl BunshnApp {
    /// First run (no projects anywhere): where Bunshn runs, and the next step.
    pub(crate) fn render_onboarding(&self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let any_up = self.envs.iter().any(|e| e.connected());
        let hosts = self.hosts();
        let rows = self.envs.iter().zip(&hosts).map(|(e, host)| {
            let (dot, state) = match &e.status {
                crate::net::Status::Connected => (
                    pal.success,
                    match e.cfg.kind {
                        // Its address is of no use to the user.
                        Kind::Local => "Connected".to_owned(),
                        _ => e.cfg.describe(),
                    },
                ),
                crate::net::Status::Connecting => {
                    (pal.warning_fg, e.cfg.kind.connecting().to_owned())
                }
                crate::net::Status::Disconnected(r) => (pal.error, r.clone()),
            };
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(10.))
                .p(px(12.))
                .rounded(px(8.))
                .border_1()
                .border_color(pal.border)
                .child(
                    div()
                        .size(px(30.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .bg(pal.muted)
                        .child(crate::looks::look_icon(
                            host.look,
                            crate::theme::glyph::MD,
                            cx,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.foreground)
                                .child(if e.cfg.kind == Kind::Local {
                                    "This computer".to_owned()
                                } else {
                                    e.cfg.name.clone()
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .text_size(px(crate::theme::text::SM))
                                // Beside the first line of a long reason.
                                .child(
                                    div()
                                        .mt(px(7.))
                                        .size(px(6.))
                                        .flex_none()
                                        .rounded_full()
                                        .bg(dot),
                                )
                                .child(div().min_w_0().font_family(theme::mono()).child(state)),
                        ),
                )
        });
        let step = |n: &'static str, label: &'static str, on: bool| {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .size(px(18.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .text_size(px(crate::theme::text::XS))
                        .when(on, |d| d.bg(pal.primary).text_color(pal.background))
                        .when(!on, |d| d.border_1().border_color(pal.border))
                        .child(n),
                )
                .child(
                    div()
                        .text_size(px(crate::theme::text::SM))
                        .when(on, |d| d.text_color(pal.foreground))
                        .child(label),
                )
        };
        let line = || div().w(px(28.)).h(px(1.)).bg(pal.border);
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_color(pal.muted_fg)
            .child(
                div()
                    .w(px(460.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .text_size(px(crate::theme::text::XL))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.foreground)
                            .child(if any_up {
                                "Add a project"
                            } else {
                                "Connect to a computer"
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(crate::theme::text::MD))
                            .child(if any_up {
                                "Pick a folder on a connected machine; its agents run there."
                            } else {
                                "Choose where Bunshn runs your coding agents."
                            }),
                    )
                    .children(rows)
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .pt(px(4.))
                            .child(
                                Button::new("onb-env")
                                    .icon(icon("plus"))
                                    .label("Add computer")
                                    .when(!any_up, |b| b.primary())
                                    .on_click(cx.listener(|app, _, window, cx| {
                                        app.open_add_env(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("onb-project")
                                    .icon(icon("folder-plus"))
                                    .label("Add project")
                                    .when(any_up, |b| b.primary())
                                    .disabled(!any_up)
                                    .on_click(cx.listener(|app, _, window, cx| {
                                        // Add to the first connected environment.
                                        if let Some(e) = app.envs.iter().find(|e| e.connected()) {
                                            app.add_env = e.cfg.id.clone();
                                        }
                                        app.open_add_project(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("onb-none")
                                    .ghost()
                                    .label("Start without one")
                                    .disabled(!any_up)
                                    .on_click(cx.listener(|app, _, window, cx| {
                                        app.new_draft_here(window, cx)
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(8.))
                            .pt(px(16.))
                            .child(step("1", "Connect", !any_up))
                            .child(line())
                            .child(step("2", "Add project", any_up))
                            .child(line())
                            .child(step("3", "Start a thread", false)),
                    ),
            )
            .into_any_element()
    }
}

// ---- add environment dialog -----------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Server,
    Ssh,
}

/// Where a test or pairing stands.
enum Check {
    Idle,
    Busy,
    /// The certificate the server showed, waiting for the user to trust it.
    Seen(String),
    Ok(String),
    Failed(String),
}

pub(crate) struct AddEnvView {
    app: WeakEntity<BunshnApp>,
    data_dir: std::path::PathBuf,
    tab: Tab,
    /// An address, or a whole pairing link.
    addr: Entity<InputState>,
    token: Entity<InputState>,
    host: Entity<InputState>,
    command: Entity<InputState>,
    name: Entity<InputState>,
    show_token: bool,
    check: Check,
    /// Hosts from `~/.ssh/config`.
    ssh_hosts: Vec<String>,
}

impl AddEnvView {
    fn new(
        app: WeakEntity<BunshnApp>,
        data_dir: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let addr =
            cx.new(|cx| InputState::new(window, cx).placeholder("bunshn://pair?… or devbox:7878"));
        let token = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("pair-… from `bunshn-server pair` on that machine")
                .masked(true)
        });
        let host = cx.new(|cx| {
            InputState::new(window, cx).placeholder("user@host, or a Host from ~/.ssh/config")
        });
        let command = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder(env::DEFAULT_SSH_COMMAND);
            s.set_value(env::DEFAULT_SSH_COMMAND, window, cx);
            s
        });
        // Changes to focus, masking, and the disabled state also notify input observers.
        for input in [&addr, &token, &host, &command] {
            cx.subscribe(input, |v, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && !matches!(v.check, Check::Busy) {
                    v.check = Check::Idle;
                    cx.notify();
                }
            })
            .detach();
        }
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name (optional)"));
        Self {
            app,
            data_dir,
            tab: Tab::Server,
            addr,
            token,
            host,
            command,
            name,
            show_token: false,
            check: Check::Idle,
            ssh_hosts: ssh_config_hosts(),
        }
    }

    fn value(i: &Entity<InputState>, cx: &App) -> String {
        i.read(cx).value().trim().to_owned()
    }

    /// The environment the form describes, given a pinned certificate for a server.
    fn kind(&self, cert: Option<&str>, cx: &App) -> Option<Kind> {
        match self.tab {
            Tab::Server => {
                let addr = Self::value(&self.addr, cx);
                if let Ok(p) = bunshn_client::parse_pair_link(&addr) {
                    return Some(Kind::Quic {
                        addr: p.addr,
                        cert_sha256: p.cert_sha256,
                        token: p.token,
                    });
                }
                let token = Self::value(&self.token, cx);
                (!addr.is_empty() && !token.is_empty()).then(|| Kind::Quic {
                    addr: with_port(&addr),
                    cert_sha256: cert.unwrap_or_default().to_owned(),
                    token: token.into(),
                })
            }
            Tab::Ssh => {
                let host = Self::value(&self.host, cx);
                let command = Self::value(&self.command, cx);
                (!host.is_empty()).then(|| Kind::Ssh {
                    host,
                    command: if command.is_empty() {
                        env::DEFAULT_SSH_COMMAND.to_owned()
                    } else {
                        command
                    },
                })
            }
        }
    }

    /// Server tab, step one: see which certificate the server presents. No token is sent
    /// until the user trusts it.
    fn probe(&mut self, cx: &mut Context<Self>) {
        let addr = with_port(&Self::value(&self.addr, cx));
        if addr.is_empty() {
            return;
        }
        self.check = Check::Busy;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { bunshn_client::probe(&addr).await.map_err(|e| (addr, e)) });
        cx.spawn(async move |v, cx| {
            let res = task.await;
            v.update(cx, |v, cx| {
                v.check = match res {
                    Ok(fp) => Check::Seen(fp),
                    Err((addr, e)) => Check::Failed(unreachable(&addr, &e)),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The form has enough for its main button.
    fn ready(&self, cx: &App) -> bool {
        match self.tab {
            Tab::Server => {
                let addr = Self::value(&self.addr, cx);
                is_link(&addr) || !addr.is_empty() && !Self::value(&self.token, cx).is_empty()
            }
            Tab::Ssh => !Self::value(&self.host, cx).is_empty(),
        }
    }

    /// The main button.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.check, Check::Busy) && self.ready(cx) {
            self.test(true, window, cx);
        }
    }

    /// Connect with the form's settings (and the trusted certificate); on success with `add`,
    /// add the environment and close.
    fn test(&mut self, add: bool, window: &mut Window, cx: &mut Context<Self>) {
        let cert = match &self.check {
            Check::Seen(fp) => Some(fp.clone()),
            _ => None,
        };
        if self.tab == Tab::Server && cert.is_none() {
            let addr = Self::value(&self.addr, cx);
            if !is_link(&addr) {
                return self.probe(cx);
            }
            // A link names the certificate, as the code on that computer's screen does.
            if let Err(e) = bunshn_client::parse_pair_link(&addr) {
                self.check = Check::Failed(format!("{e:#}"));
                return cx.notify();
            }
        }
        let Some(kind) = self.kind(cert.as_deref(), cx) else {
            return;
        };
        if let (Kind::Quic { cert_sha256, .. }, Ok(own)) =
            (&kind, bunshn_client::load_pairing(&self.data_dir))
            && cert_sha256.eq_ignore_ascii_case(&own.cert_sha256)
        {
            self.check = Check::Failed("That is this computer.".to_owned());
            return cx.notify();
        }
        self.check = Check::Busy;
        cx.notify();
        let dir = self.data_dir.clone();
        let k = kind.clone();
        let task = cx
            .background_executor()
            .spawn(async move { crate::net::test(k, dir).await });
        cx.spawn_in(window, async move |v, cx| {
            let res = task.await;
            v.update_in(cx, |v, window, cx| {
                match res {
                    Ok((version, projects, token)) => {
                        // The code is spent: from here on the form holds the token it bought.
                        let mut kind = kind;
                        if let (Kind::Quic { token: t, .. }, Some(new)) = (&mut kind, token) {
                            v.token
                                .update(cx, |i, cx| i.set_value(new.clone(), window, cx));
                            *t = new.into();
                        }
                        let s = if projects == 1 { "" } else { "s" };
                        let what = match &kind {
                            Kind::Ssh { .. } => "Connected over SSH",
                            _ => "Paired",
                        };
                        let text =
                            format!("{what} · bunshn-server {version} · {projects} project{s}");
                        if add {
                            v.add(kind, window, cx);
                            window.push_notification(Notification::success(text), cx);
                            window.close_dialog(cx);
                            return;
                        }
                        v.check = Check::Ok(text);
                    }
                    Err(e) => v.check = Check::Failed(refusal(&kind, &e)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn add(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        let typed = Self::value(&self.name, cx);
        self.app
            .update(cx, |app, cx| app.add_environment(kind, &typed, window, cx))
            .ok();
    }
}

fn is_link(text: &str) -> bool {
    text.starts_with("bunshn:")
}

/// Why a connection did not come about, with what to do about it.
fn refusal(kind: &Kind, e: &anyhow::Error) -> String {
    let Kind::Quic { addr, .. } = kind else {
        return format!("{e:#}");
    };
    if e.is::<bunshn_client::Unauthorized>() {
        return "The code did not work. It lasts 5 minutes and works once: get a new one."
            .to_owned();
    }
    if e.is::<bunshn_client::Refused>() || e.is::<bunshn_client::OtherServer>() {
        return format!("{e:#}");
    }
    unreachable(addr, e)
}

fn unreachable(addr: &str, e: &anyhow::Error) -> String {
    format!(
        "{addr} does not answer. \"Allow other devices\" must be on there, its firewall must let \
         Bunshn through, and both must be on the same network. ({e:#})"
    )
}

/// `host` alone gets the default port.
fn with_port(addr: &str) -> String {
    let a = addr.trim();
    if a.is_empty()
        || a.rsplit_once(':')
            .is_some_and(|(_, p)| p.parse::<u16>().is_ok())
    {
        return a.to_owned();
    }
    let port = bunshn_protocol::DEFAULT_ADDR
        .rsplit(':')
        .next()
        .unwrap_or("7878");
    format!("{a}:{port}")
}

/// Concrete `Host` names in `~/.ssh/config` (no patterns).
fn ssh_config_hosts() -> Vec<String> {
    let Some(home) = std::env::home_dir() else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(home.join(".ssh").join("config")) else {
        return Vec::new();
    };
    parse_ssh_hosts(&text)
}

fn parse_ssh_hosts(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let Some((k, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        if !k.eq_ignore_ascii_case("host") {
            continue;
        }
        for h in rest.split_whitespace() {
            if !h.contains(['*', '?', '!']) && !out.iter().any(|o| o == h) {
                out.push(h.to_owned());
            }
        }
    }
    out
}

impl Render for AddEnvView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = palette(cx);
        let busy = matches!(self.check, Check::Busy);
        let label = |t: &'static str| {
            div()
                .text_size(px(crate::theme::text::SM))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.muted_fg)
                .child(t)
        };
        let note = |ic: &'static str, text: String, fg: Hsla, bg: Hsla| {
            div()
                .flex()
                .items_start()
                .gap(px(8.))
                .p(px(10.))
                .rounded(px(8.))
                .bg(bg)
                .text_size(px(crate::theme::text::SM))
                .child(
                    icon(ic)
                        .with_size(Size::Size(px(crate::theme::glyph::MD)))
                        .text_color(fg)
                        .mt(px(1.)),
                )
                .child(div().flex_1().min_w_0().child(text))
        };
        let tabs = TabBar::new("env-kind")
            .segmented()
            .w_full()
            .selected_index(match self.tab {
                Tab::Server => 0,
                Tab::Ssh => 1,
            })
            .child(tab::Tab::new().label("Server").disabled(busy))
            .child(tab::Tab::new().label("SSH host").disabled(busy))
            .on_click(cx.listener(|v, ix: &usize, window, cx| {
                let tab = if *ix == 0 { Tab::Server } else { Tab::Ssh };
                if v.tab != tab {
                    v.tab = tab;
                    v.check = Check::Idle;
                }
                let target = if v.tab == Tab::Server {
                    &v.addr
                } else {
                    &v.host
                };
                target.update(cx, |i, cx| i.focus(window, cx));
                cx.notify();
            }));
        let link = is_link(&Self::value(&self.addr, cx));
        let mut body = div().flex().flex_col().gap(px(8.)).child(tabs);
        match self.tab {
            Tab::Server => {
                body = body
                    .child(label("Pairing link or address"))
                    .child(
                        Input::new(&self.addr)
                            .prefix(
                                icon("server").with_size(Size::Size(px(crate::theme::glyph::MD))),
                            )
                            .disabled(busy),
                    )
                    .when(!link, |d| {
                        d.child(note(
                            "info",
                            "On the other computer: Settings > This computer (or Environments) > Show code, then \
                             Copy link."
                                .to_owned(),
                            pal.primary,
                            pal.muted,
                        ))
                        .child(label("Pairing code"))
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .child(
                                    div().flex_1().child(
                                        Input::new(&self.token)
                                            .prefix(
                                                icon("key-round").with_size(Size::Size(px(
                                                    crate::theme::glyph::MD,
                                                ))),
                                            )
                                            .disabled(busy),
                                    ),
                                )
                                .child(
                                    Button::new("token-eye")
                                        .icon(icon(if self.show_token { "eye-off" } else { "eye" }))
                                        .tooltip(if self.show_token { "Hide" } else { "Show" })
                                        .on_click(cx.listener(|v, _, window, cx| {
                                            v.show_token = !v.show_token;
                                            let show = v.show_token;
                                            v.token.update(cx, |i, cx| {
                                                i.set_masked(!show, window, cx)
                                            });
                                            cx.notify();
                                        })),
                                ),
                        )
                    });
                if let Check::Seen(fp) = &self.check {
                    body = body.child(
                        div()
                            .flex()
                            .gap(px(10.))
                            .p(px(12.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(pal.border)
                            .child(
                                icon("shield-check")
                                    .with_size(Size::Size(px(crate::theme::glyph::MD)))
                                    .text_color(pal.success_fg),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(crate::theme::text::SM))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child("Server certificate"),
                                    )
                                    .child(
                                        div()
                                            .font_family(theme::mono())
                                            .text_size(px(crate::theme::text::XS))
                                            .child(env::full_fingerprint(fp)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(crate::theme::text::SM))
                                            .text_color(pal.muted_fg)
                                            .child(
                                                "Check this matches \"bunshn-server pair\" on the \
                                                 server before trusting it.",
                                            ),
                                    ),
                            ),
                    );
                }
            }
            Tab::Ssh => {
                body = body.child(label("Host")).child(
                    Input::new(&self.host)
                        .prefix(icon("terminal").with_size(Size::Size(px(crate::theme::glyph::MD))))
                        .disabled(busy),
                );
                if !self.ssh_hosts.is_empty() {
                    let chips = self.ssh_hosts.iter().take(8).enumerate().map(|(i, h)| {
                        let h2 = h.clone();
                        Button::new(("ssh-host", i))
                            .label(h.clone())
                            .xsmall()
                            .ghost()
                            .disabled(busy)
                            .on_click(cx.listener(move |v, _, window, cx| {
                                if Self::value(&v.host, cx) != h2 {
                                    v.host
                                        .update(cx, |i, cx| i.set_value(h2.clone(), window, cx));
                                    v.check = Check::Idle;
                                    cx.notify();
                                }
                            }))
                    });
                    body = body.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(crate::theme::text::SM))
                                    .text_color(pal.muted_fg)
                                    .child("From ~/.ssh/config:"),
                            )
                            .children(chips),
                    );
                }
                body = body
                    .child(label("Remote command"))
                    .child(Input::new(&self.command).disabled(busy))
                    .child(note(
                        "info",
                        "Bunshn runs bunshn-server on the host over SSH; nothing listens on the \
                         network. Key or agent sign-in only (no password prompt)."
                            .to_owned(),
                        pal.primary,
                        pal.muted,
                    ));
            }
        }
        body = body
            .child(label("Name"))
            .child(Input::new(&self.name).disabled(busy));
        match &self.check {
            Check::Ok(t) => {
                body = body.child(note("circle-check", t.clone(), pal.success_fg, pal.muted))
            }
            Check::Failed(e) => {
                body = body.child(note("circle-x", e.clone(), pal.error_fg, pal.muted))
            }
            _ => {}
        }
        let seen = matches!(self.check, Check::Seen(_));
        let ready = self.ready(cx);
        let (primary, secondary): (&'static str, Option<&'static str>) = match self.tab {
            Tab::Server if seen => ("Trust and add", None),
            Tab::Server if link => ("Add", None),
            Tab::Server => ("Pair", None),
            Tab::Ssh => ("Add", Some("Test connection")),
        };
        body.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .pt(px(4.))
                .when_some(secondary, |d, s| {
                    d.child(
                        Button::new("env-test")
                            .icon(icon("plug-zap"))
                            .label(s)
                            .loading(busy)
                            .disabled(busy || !ready)
                            .on_click(cx.listener(|v, _, window, cx| v.test(false, window, cx))),
                    )
                })
                .child(div().flex_1())
                .child(
                    Button::new("env-cancel")
                        .label("Cancel")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .child(
                    Button::new("env-add")
                        .primary()
                        .icon(icon(if self.tab == Tab::Server && !seen && !link {
                            "link"
                        } else {
                            "check"
                        }))
                        .label(primary)
                        .loading(busy && secondary.is_none())
                        .disabled(busy || !ready)
                        .on_click(cx.listener(|v, _, window, cx| v.submit(window, cx))),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn another_servers_orchestrator_is_not_shown() {
        let orchestrator = ProjectId(ORCHESTRATOR_PROJECT.into());
        assert!(shown(env::LOCAL, &orchestrator) && !shown("box", &orchestrator));
        assert!(shown("box", &ProjectId("p".into())));
    }

    #[core::prelude::v1::test]
    fn ssh_config_hosts_skip_patterns() {
        let cfg = "Host devbox pi\n  HostName 10.0.0.2\nHost *.lan\nhost  build-? gpu\nMatch all\n";
        assert_eq!(parse_ssh_hosts(cfg), ["devbox", "pi", "gpu"]);
    }

    #[core::prelude::v1::test]
    fn a_failed_pairing_says_what_to_do() {
        let kind = super::window_tests::server("ab", "pair-x");
        let spent = refusal(&kind, &bunshn_client::Unauthorized.into());
        assert!(spent.contains("get a new one"), "{spent}");
        let silent = refusal(&kind, &anyhow::anyhow!("timed out"));
        assert!(
            silent.starts_with("box:7878 does not answer") && silent.contains("timed out"),
            "{silent}"
        );
    }

    #[core::prelude::v1::test]
    fn bare_hosts_get_the_default_port() {
        assert_eq!(with_port("devbox"), "devbox:7878");
        assert_eq!(with_port("devbox:9000"), "devbox:9000");
        assert_eq!(with_port("10.0.0.5"), "10.0.0.5:7878");
        assert_eq!(with_port(""), "");
    }
}

// `gpui_kit::test` cannot be used beside `use gpui_kit::*`.
#[cfg(test)]
pub(crate) mod window_tests {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{AppContext as _, Context, TestAppContext, VisualTestContext};

    use super::{AddEnvView, Check, Kind};
    use crate::BunshnApp;

    const FP: &str = "9f3ac19f3ac19f3ac19f3ac19f3ac19f3ac19f3ac19f3ac19f3ac19f3ac19f3a";

    pub fn server(cert: &str, token: &str) -> Kind {
        Kind::Quic {
            addr: "box:7878".into(),
            cert_sha256: cert.into(),
            token: token.into(),
        }
    }

    #[gpui_kit::test]
    fn environments_are_added_renamed_paired_again_and_removed(cx: &mut TestAppContext) {
        let (app, cx) = crate::drawn::main_window(cx);
        app.update_in(cx, |app, window, cx| {
            app.add_environment(server("aa", "1"), "Tower", window, cx);
            app.add_environment(server("bb", "2"), "", window, cx);
            let names = |app: &BunshnApp| -> Vec<String> {
                let live = app.envs.iter().map(|e| e.cfg.name.clone()).collect();
                let saved = app.settings.environments.iter().map(|e| e.name.clone());
                let all: Vec<String> = std::iter::once("This computer".to_owned())
                    .chain(saved)
                    .collect();
                assert_eq!(all, live, "what is saved is what runs");
                live
            };
            assert_eq!(names(app), ["This computer", "Tower", "box"]);
            let (tower, other) = (app.envs[1].cfg.id.clone(), app.envs[2].cfg.id.clone());

            // The composer picks by name, so two never have the same.
            app.rename_environment(&other, "Tower", window, cx);
            assert_eq!(names(app), ["This computer", "Tower", "Tower 2"]);

            // Paired again: the same place in the list and its projects, with the new token.
            let p = crate::drawn::project("p", "t");
            app.put_project(tower.clone(), p.clone());
            app.add_environment(server("aa", "3"), "", window, cx);
            assert_eq!(names(app), ["This computer", "Tower", "Tower 2"]);
            assert_eq!(app.envs[1].cfg.kind, server("aa", "3"));
            assert_eq!(app.settings.environments[0].kind, server("aa", "3"));
            assert_eq!(app.env_of_project(&p.id).cfg.id, tower);

            app.open_computer(crate::env::LOCAL.to_owned(), cx);
        });
        // The page draws with several of them.
        cx.run_until_parked();
        app.update_in(cx, |app, window, cx| {
            app.remove_environment(&app.envs[1].cfg.id.clone(), window, cx);
            assert_eq!(app.envs.len(), 2);
            assert!(app.projects.is_empty());
        });
    }

    #[gpui_kit::test]
    fn a_pairing_link_is_all_the_dialog_needs(cx: &mut TestAppContext) {
        let (app, cx) = crate::drawn::app(cx);
        let dir = std::env::temp_dir().join(format!("bunshn-own-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let own = "ab".repeat(32);
        let pairing = format!(r#"{{"addr":"127.0.0.1:1","cert_sha256":"{own}","token":"t"}}"#);
        std::fs::write(dir.join("pairing.json"), pairing).unwrap();
        let weak = app.downgrade();
        let view =
            cx.update(|window, cx| cx.new(|cx| AddEnvView::new(weak, dir.clone(), window, cx)));
        view.update_in(cx, |v, window, cx| {
            let mut enter = |v: &mut AddEnvView, text: String, cx: &mut Context<AddEnvView>| {
                v.addr.update(cx, |i, cx| i.set_value(text, window, cx));
                v.test(true, window, cx);
                match &v.check {
                    Check::Failed(why) => why.clone(),
                    Check::Busy => "connecting".to_owned(),
                    _ => String::new(),
                }
            };
            let link = |fp: &str| format!("bunshn://pair?addr=box:7878&fp={fp}&token=pair-x");
            assert!(enter(v, link("ab12"), cx).contains("64 hex"));
            assert_eq!(enter(v, link(&own), cx), "That is this computer.");
            // Straight to the pinned connection: no certificate to compare by eye.
            assert_eq!(enter(v, link(FP), cx), "connecting");
            assert_eq!(v.kind(None, cx), Some(server(FP, "pair-x")));
        });
        std::fs::remove_dir_all(&dir).ok();
    }

    #[gpui_kit::test]
    fn enter_does_what_the_add_button_does(cx: &mut TestAppContext) {
        let (app, cx) = crate::drawn::main_window(cx);
        let view = app.update_in(cx, |app, window, cx| app.open_add_env(window, cx));
        cx.run_until_parked();
        let open = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.has_active_dialog(cx))
        };
        // Nothing typed: nothing to add, so the form stays.
        cx.simulate_keystrokes("enter");
        assert!(open(cx));
        view.update_in(cx, |v, window, cx| {
            let link = "bunshn://pair?addr=box:7878&fp=ab12&token=pair-x";
            v.addr.update(cx, |i, cx| i.set_value(link, window, cx));
        });
        cx.simulate_keystrokes("enter");
        assert!(open(cx));
        view.read_with(cx, |v, _| {
            assert!(matches!(&v.check, Check::Failed(why) if why.contains("64 hex")));
        });
        cx.simulate_keystrokes("escape");
        assert!(!open(cx));
    }
}
