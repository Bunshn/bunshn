//! The Automations page, and the agent-tools controls of the Context tab.
//!
//! Automations are prompts the server sends on a schedule or when a thread's turn ends; agents
//! create them through the Bunshn MCP tools and the user on this page: every project's, those
//! that work inside a thread apart, with each run and how it went. A server that announced
//! `TracksAutomations` also keeps that, and fills the form in from a sentence. The thread's
//! agent access level and auto-continue switch live here too.

use std::collections::{HashMap, HashSet};

use bunshn_client::choices::{harness_name, mode_label};
use bunshn_protocol::{
    AgentAccess, Automation, AutomationLog, AutomationOptions, AutomationTarget, ProjectId,
    Provider, Request, Response, RunState, Thread, ThreadId, Trigger,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    switch::Switch,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::panel::section;
use crate::sidebar::icon;
use crate::theme::{Palette, palette, text};
use crate::windows::UpdateAt as _;
use crate::{BunshnApp, View, env};

/// Narrower than this, the page shows the list or what is picked from it, not both.
const TWO_PANES: f32 = 700.;
const DETAIL: f32 = 340.;
const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const AGENTS: [Provider; 5] = [
    Provider::ClaudeCode,
    Provider::Codex,
    Provider::OpenCode,
    Provider::Grok,
    Provider::Antigravity,
];

/// What the page keeps.
#[derive(Default)]
pub(crate) struct Page {
    /// Options and runs, by automation.
    logs: HashMap<String, AutomationLog>,
    /// The environments whose server keeps them.
    tracking: HashSet<env::EnvId>,
    /// Environments asked and not yet answered; true: ask once more, something changed.
    asking: HashMap<env::EnvId, bool>,
    /// Environments to ask as soon as there is a `Context`.
    due: Vec<env::EnvId>,
    /// Only this project's.
    only: Option<ProjectId>,
    /// The one picked from the list.
    picked: Option<String>,
    form: Option<Form>,
    /// The next dictation is for the form's sentence.
    pub(crate) wants_words: bool,
    /// Enter was pressed in the sentence's box; drafting needs the window.
    draft_wanted: bool,
    /// What settling took with it, until Undo or dismissed.
    gone: Option<(ThreadId, Vec<Automation>)>,
}

impl Page {
    /// The sentence's box of the open form.
    pub(crate) fn say(&self) -> Option<Entity<InputState>> {
        self.form.as_ref().map(|f| f.say.clone())
    }
}

pub(crate) fn access_label(a: AgentAccess) -> &'static str {
    match a {
        AgentAccess::Off => "Off",
        AgentAccess::Tree => "Its sub-threads, and reads its project",
        AgentAccess::Project => "Threads in this project",
        AgentAccess::All => "All threads",
    }
}

fn trigger_text(t: &Trigger, title_of: impl Fn(&ThreadId) -> String) -> String {
    match t {
        Trigger::Every { minutes } if minutes % 60 == 0 => match minutes / 60 {
            1 => "Every hour".into(),
            h => format!("Every {h} hours"),
        },
        Trigger::Every { minutes } => format!("Every {minutes} min"),
        Trigger::Daily { minute, days } => {
            let on = match *days {
                0 | 0x7f => "Daily".to_owned(),
                0x1f => "Weekdays".to_owned(),
                days => (0..7)
                    .filter(|d| days & (1 << d) != 0)
                    .map(|d| DAYS[d])
                    .collect::<Vec<_>>()
                    .join(", "),
            };
            format!("{on} at {:02}:{:02}", minute / 60, minute % 60)
        }
        Trigger::TurnEnded {
            source,
            children,
            ok,
        } => format!(
            "When {}{} {}",
            title_of(source),
            if *children { " or a sub-thread" } else { "" },
            match ok {
                Some(true) => "finishes a turn",
                Some(false) => "fails a turn",
                None => "ends a turn",
            }
        ),
        Trigger::NeedsApproval { source, children } => format!(
            "When {}{} needs approval",
            title_of(source),
            if *children { " or a sub-thread" } else { "" }
        ),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Every,
    Daily,
    TurnEnded,
    NeedsApproval,
}

impl Kind {
    const ALL: [Kind; 4] = [
        Kind::Daily,
        Kind::Every,
        Kind::TurnEnded,
        Kind::NeedsApproval,
    ];

    fn label(self) -> &'static str {
        match self {
            Kind::Every => "Every N minutes",
            Kind::Daily => "Daily at",
            Kind::TurnEnded => "When a thread finishes a turn",
            Kind::NeedsApproval => "When a thread needs approval",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Does {
    NewThread,
    Send,
    SubThread,
}

impl Does {
    const ALL: [Does; 3] = [Does::NewThread, Does::Send, Does::SubThread];

    fn label(self) -> &'static str {
        match self {
            Does::NewThread => "Starts a new thread each run",
            Does::Send => "Writes in a thread",
            Does::SubThread => "Starts a sub-thread each run",
        }
    }
}

/// A new automation, or one that is edited.
struct Form {
    /// The one that is edited; what the form does not show stays as it is.
    of: Option<Automation>,
    project: ProjectId,
    say: Entity<InputState>,
    name: Entity<InputState>,
    prompt: Entity<TextareaState>,
    /// Minutes for "Every", HH:MM for "Daily".
    when: Entity<InputState>,
    kind: Kind,
    days: u8,
    /// The thread whose turns or approvals set it off.
    source: Option<ThreadId>,
    does: Does,
    /// The thread it writes in, or starts sub-threads of.
    thread: Option<ThreadId>,
    options: AutomationOptions,
    /// An agent is filling it in.
    drafting: bool,
    /// It did.
    filled: bool,
    saving: bool,
    error: Option<String>,
}

impl Form {
    fn new(project: ProjectId, window: &mut Window, cx: &mut Context<BunshnApp>) -> Self {
        let line = |hint: &'static str, window: &mut Window, cx: &mut Context<BunshnApp>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(hint))
        };
        let say = line("Say what should run, and when", window, cx);
        cx.subscribe(&say, |app, _, ev, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                app.autos.draft_wanted = true;
                cx.notify();
            }
        })
        .detach();
        Self {
            of: None,
            project,
            say,
            name: line("Name", window, cx),
            when: line("HH:MM", window, cx),
            prompt: cx.new(|cx| {
                TextareaState::new(window, cx).auto_grow(3, 12).placeholder(
                    "Prompt ({title}, {result}, {thread_id} come from the thread that fired it)",
                )
            }),
            kind: Kind::Daily,
            days: 0,
            source: None,
            does: Does::NewThread,
            thread: None,
            options: AutomationOptions::default(),
            drafting: false,
            filled: false,
            saving: false,
            error: None,
        }
    }

    /// Show `a` in the fields.
    fn fill(&mut self, a: &Automation, window: &mut Window, cx: &mut Context<BunshnApp>) {
        let set = |input: &Entity<InputState>, value: String, window: &mut Window, cx: &mut App| {
            input.update(cx, |i, cx| i.set_value(value, window, cx));
        };
        set(&self.name, a.name.clone(), window, cx);
        let prompt = a.prompt.clone();
        self.prompt
            .update(cx, |i, cx| i.set_value(prompt, window, cx));
        self.project = a.project_id.clone();
        let when = match &a.trigger {
            Trigger::Every { minutes } => {
                self.kind = Kind::Every;
                minutes.to_string()
            }
            Trigger::Daily { minute, days } => {
                (self.kind, self.days) = (Kind::Daily, *days);
                format!("{:02}:{:02}", minute / 60, minute % 60)
            }
            Trigger::TurnEnded { source, .. } => {
                (self.kind, self.source) = (Kind::TurnEnded, Some(source.clone()));
                String::new()
            }
            Trigger::NeedsApproval { source, .. } => {
                (self.kind, self.source) = (Kind::NeedsApproval, Some(source.clone()));
                String::new()
            }
        };
        set(&self.when, when, window, cx);
        (self.does, self.thread) = match &a.target {
            AutomationTarget::NewThread => (Does::NewThread, None),
            AutomationTarget::Thread(t) => (Does::Send, Some(t.clone())),
            AutomationTarget::NewChild(t) => (Does::SubThread, Some(t.clone())),
        };
    }

    /// The trigger the fields describe.
    fn trigger(&self, cx: &App) -> Result<Trigger, &'static str> {
        let when = self.when.read(cx).value();
        let when = when.trim();
        // What the form does not show of an edited one stays.
        let old = self.of.as_ref().map(|a| &a.trigger);
        Ok(match self.kind {
            Kind::Every => match when.parse::<u32>() {
                Ok(minutes) if minutes >= 5 => Trigger::Every { minutes },
                _ => return Err("Minutes must be a number, at least 5."),
            },
            Kind::Daily => when
                .split_once(':')
                .and_then(|(h, m)| Some((h.parse::<u16>().ok()?, m.parse::<u16>().ok()?)))
                .filter(|(h, m)| *h < 24 && *m < 60)
                .map(|(h, m)| Trigger::Daily {
                    minute: h * 60 + m,
                    days: self.days,
                })
                .ok_or("Time must be HH:MM.")?,
            Kind::TurnEnded => {
                let source = self.source.clone().ok_or("Choose the thread to watch.")?;
                let (children, ok) = match old {
                    Some(Trigger::TurnEnded { children, ok, .. }) => (*children, *ok),
                    _ => (true, None),
                };
                Trigger::TurnEnded {
                    source,
                    children,
                    ok,
                }
            }
            Kind::NeedsApproval => {
                let source = self.source.clone().ok_or("Choose the thread to watch.")?;
                let children = match old {
                    Some(Trigger::NeedsApproval { children, .. }) => *children,
                    _ => true,
                };
                Trigger::NeedsApproval { source, children }
            }
        })
    }

    /// The automation the fields describe.
    fn automation(&self, cx: &App) -> Result<Automation, &'static str> {
        let name = self.name.read(cx).value().trim().to_owned();
        let prompt = self.prompt.read(cx).value().trim().to_owned();
        let trigger = self.trigger(cx)?;
        if name.is_empty() || prompt.is_empty() {
            return Err("Give it a name and a prompt.");
        }
        let thread = self.thread.clone().ok_or("Choose a thread.");
        let target = match self.does {
            Does::NewThread => AutomationTarget::NewThread,
            Does::Send => AutomationTarget::Thread(thread?),
            Does::SubThread => AutomationTarget::NewChild(thread?),
        };
        let mut a = self.of.clone().unwrap_or_else(|| Automation {
            id: String::new(),
            project_id: self.project.clone(),
            name: String::new(),
            prompt: String::new(),
            trigger: trigger.clone(),
            target: target.clone(),
            enabled: true,
            created_by: None,
            last_run: None,
            next_run: None,
            last_error: None,
        });
        a.project_id = self.project.clone();
        (a.name, a.prompt, a.trigger, a.target) = (name, prompt, trigger, target);
        Ok(a)
    }
}

/// The thread it works inside: settling that one ends it.
fn inside(a: &Automation) -> Option<&ThreadId> {
    match &a.target {
        AutomationTarget::Thread(t) | AutomationTarget::NewChild(t) => Some(t),
        AutomationTarget::NewThread => None,
    }
}

fn state_mark(state: RunState, pal: &Palette) -> AnyElement {
    let size = Size::Size(px(crate::theme::glyph::SM));
    match state {
        RunState::Working => crate::sidebar::spinner(pal, crate::theme::glyph::SM),
        RunState::Well => icon("circle-check")
            .with_size(size)
            .text_color(pal.success_fg)
            .into_any_element(),
        RunState::Failed => icon("circle-x")
            .with_size(size)
            .text_color(pal.error_fg)
            .into_any_element(),
        RunState::Asks => div()
            .flex_none()
            .size(px(8.))
            .rounded_full()
            .bg(pal.warning_fg)
            .into_any_element(),
    }
}

impl BunshnApp {
    fn title_of(&self, id: &ThreadId) -> String {
        self.threads.iter().find(|t| &t.id == id).map_or_else(
            || "a deleted thread".into(),
            |t| format!("\u{201c}{}\u{201d}", t.title),
        )
    }

    pub(crate) fn apply_automation(&mut self, a: Automation) {
        let env = self.env_of_project(&a.project_id).cfg.id.clone();
        match self.automations.iter_mut().find(|x| x.id == a.id) {
            Some(x) => *x = a,
            None => self.automations.push(a),
        }
        self.ask_logs(env);
    }

    /// `env`'s server keeps runs and options of automations.
    pub(crate) fn tracks_automations(&mut self, env: env::EnvId, cx: &mut Context<Self>) {
        // A new connection: what an old one asked is not answered.
        self.autos.asking.remove(&env);
        self.autos.tracking.insert(env.clone());
        self.ask_logs(env);
        self.await_logs(cx);
        cx.notify();
    }

    /// Ask `env` for the logs, if the page is on show.
    fn ask_logs(&mut self, env: env::EnvId) {
        if self.view != View::Automations || !self.autos.tracking.contains(&env) {
            return;
        }
        match self.autos.asking.get_mut(&env) {
            Some(again) => *again = true,
            None => {
                self.autos.asking.insert(env.clone(), false);
                self.autos.due.push(env);
            }
        }
    }

    /// Send what [`Self::ask_logs`] put down.
    pub(crate) fn await_logs(&mut self, cx: &mut Context<Self>) {
        for env in std::mem::take(&mut self.autos.due) {
            let sent = self
                .env(&env)
                .and_then(|e| e.dispatch(Request::GetAutomationLogs));
            let Some(rx) = sent else {
                self.autos.asking.remove(&env);
                continue;
            };
            cx.spawn(async move |this, cx| {
                let reply = rx.recv().await.ok();
                this.update(cx, |app, cx| {
                    let again = app.autos.asking.remove(&env) == Some(true);
                    if let Some(Ok(Response::AutomationLogs(logs))) = reply {
                        let logs = logs.into_iter().map(|l| (l.automation_id.clone(), l));
                        app.autos.logs.extend(logs);
                    }
                    if again {
                        app.ask_logs(env.clone());
                        app.await_logs(cx);
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// A thread changed: a run in it may have ended.
    pub(crate) fn automation_thread_changed(&mut self, t: &Thread, cx: &mut Context<Self>) {
        let ran = |l: &AutomationLog| l.runs.iter().any(|r| r.thread_id.as_ref() == Some(&t.id));
        if self.view == View::Automations && self.autos.logs.values().any(ran) {
            let env = self.env_of_project(&t.project_id).cfg.id.clone();
            self.ask_logs(env);
            self.await_logs(cx);
        }
    }

    pub(crate) fn open_automations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_in_main(window, cx, |app, _, cx| {
            app.view = View::Automations;
            for env in app.autos.tracking.clone() {
                app.ask_logs(env);
            }
            app.await_logs(cx);
            cx.notify();
        });
    }

    /// Esc on the page: the form, then what is picked, then the page itself.
    pub(crate) fn automations_back(&mut self, cx: &mut Context<Self>) {
        if self.autos.form.take().is_none() && self.autos.picked.take().is_none() {
            self.view = View::Chat;
        }
        cx.notify();
    }

    fn save_auto(&mut self, a: Automation, cx: &mut Context<Self>) {
        self.request(Request::SaveAutomation(Box::new(a)), cx, |app, r, cx| {
            if let Some(Err(e)) = r {
                app.error = Some(e);
            }
            cx.notify();
        });
    }

    fn set_auto_options(&mut self, id: String, options: AutomationOptions, cx: &mut Context<Self>) {
        if let Some(log) = self.autos.logs.get_mut(&id) {
            log.options = options.clone();
        }
        let req = Request::SetAutomationOptions { id, options };
        self.request(req, cx, |app, r, cx| {
            if let Some(Err(e)) = r {
                app.error = Some(e);
            }
            cx.notify();
        });
    }

    /// The automations that settling `id` deletes, on a server that does so.
    pub(crate) fn ends_with(&self, id: &ThreadId) -> Vec<Automation> {
        let Some(t) = self.threads.iter().find(|t| &t.id == id) else {
            return Vec::new();
        };
        let env = &self.env_of_project(&t.project_id).cfg.id;
        if !self.autos.tracking.contains(env) {
            return Vec::new();
        }
        let default = |id: &ThreadId| self.projects.iter().any(|p| &p.default_thread_id == id);
        let all = bunshn_protocol::settled_with(&self.threads, default, id);
        let below = |id: &ThreadId| all.iter().any(|t| &t.id == id);
        let ends = |a: &&Automation| inside(a).is_some_and(below);
        self.automations.iter().filter(ends).cloned().collect()
    }

    /// Settling `id` took these with it: say so.
    pub(crate) fn automations_gone(&mut self, id: ThreadId, gone: Vec<Automation>) {
        if !gone.is_empty() {
            self.autos.gone = Some((id, gone));
        }
    }

    /// Take back a settle that deleted automations: the thread and they come back.
    fn undo_settle(&mut self, cx: &mut Context<Self>) {
        let Some((thread, gone)) = self.autos.gone.take() else {
            return;
        };
        // What cannot be sent would be lost: keep the line.
        if gone
            .iter()
            .any(|a| !self.env_of_project(&a.project_id).connected())
        {
            self.autos.gone = Some((thread, gone));
            self.error = Some("That computer is not connected.".into());
            return cx.notify();
        }
        self.settle_now(thread, false, cx);
        for a in gone {
            self.save_auto(a, cx);
        }
        cx.notify();
    }

    /// The line that says what settling deleted.
    pub(crate) fn render_gone_line(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, gone) = self.autos.gone.as_ref()?;
        let pal = palette(cx);
        let said = match gone.as_slice() {
            [one] => format!(
                "Settled. Its automation \u{201c}{}\u{201d} is deleted.",
                one.name
            ),
            many => format!("Settled. Its {} automations are deleted.", many.len()),
        };
        let undo = Button::new("auto-undo")
            .xsmall()
            .outline()
            .label("Undo")
            .on_click(cx.listener(|app, _, _, cx| app.undo_settle(cx)));
        let close = Button::new("auto-undo-close")
            .xsmall()
            .ghost()
            .icon(icon("x"))
            .tooltip("Dismiss")
            .on_click(cx.listener(|app, _, _, cx| {
                app.autos.gone = None;
                cx.notify();
            }));
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .px_3()
                .py(px(4.))
                .border_t_1()
                .border_color(pal.border)
                .text_size(px(text::SM))
                .child(icon("zap").text_color(pal.muted_fg))
                .child(div().min_w_0().truncate().child(said))
                .child(div().debug_selector(|| "auto-undo".into()).child(undo))
                .child(div().flex_1())
                .child(close)
                .into_any_element(),
        )
    }

    /// Context tab: what the thread's agent may do through the Bunshn tools.
    pub(crate) fn render_agent_tools(&self, t: &Thread, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let main_of = self
            .projects
            .iter()
            .find(|p| p.id == t.project_id && p.default_thread_id == t.id);
        let is_default = main_of.is_some();
        // A main thread and the orchestrator get their sub-threads' replies whatever is stored.
        let delegating =
            main_of.is_some_and(|p| p.single_thread) || (t.projectless() && t.parent_id.is_none());
        let current = t
            .agent_access
            .unwrap_or_else(|| AgentAccess::default_for(is_default));
        let app = cx.entity();
        let tid = t.id.clone();
        let access = Button::new("agent-access")
            .small()
            .outline()
            .icon(icon("bot"))
            .label(format!(
                "{}{}",
                access_label(current),
                if t.agent_access.is_none() {
                    " (default)"
                } else {
                    ""
                }
            ))
            .dropdown_menu(move |menu, _, _| {
                let mut menu = menu.min_w(px(220.));
                for a in [
                    AgentAccess::Off,
                    AgentAccess::Tree,
                    AgentAccess::Project,
                    AgentAccess::All,
                ] {
                    let (app, tid) = (app.clone(), tid.clone());
                    menu = menu.item(
                        PopupMenuItem::new(access_label(a))
                            .checked(a == current)
                            .on_click(move |_, _, cx| {
                                app.update(cx, |app, cx| {
                                    let req = Request::SetAgentAccess {
                                        thread_id: tid.clone(),
                                        access: Some(a),
                                    };
                                    app.request(req, cx, |_, _, _| {});
                                });
                            }),
                    );
                }
                menu
            });
        let tid = t.id.clone();
        let auto = Switch::new("auto-continue")
            .checked(delegating || t.auto_continue)
            .disabled(delegating)
            .small()
            .label("Continue when a sub-thread finishes")
            .on_click(cx.listener(move |app, on: &bool, _, cx| {
                let req = Request::SetAutoContinue {
                    thread_id: tid.clone(),
                    on: *on,
                };
                app.request(req, cx, |_, _, _| {});
            }));
        section(
            &pal,
            "Agent tools",
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(8.))
                .child(access)
                .child(auto)
                .into_any_element(),
        )
        .into_any_element()
    }

    /// Open the form, for a new automation or for `of`.
    fn open_form(&mut self, of: Option<Automation>, window: &mut Window, cx: &mut Context<Self>) {
        // The orchestrator's is not a project that a thread can start in.
        let open = (self.selected_thread().map(|t| t.project_id.clone()))
            .filter(|p| self.projects.iter().any(|x| &x.id == p));
        let first = self.projects.first().map(|p| p.id.clone());
        let Some(project) = self.autos.only.clone().or(open).or(first) else {
            self.error = Some("Add a project first.".into());
            return cx.notify();
        };
        let mut form = Form::new(project, window, cx);
        if let Some(a) = of {
            form.fill(&a, window, cx);
            let log = self.autos.logs.get(&a.id);
            form.options = log.map(|l| l.options.clone()).unwrap_or_default();
            form.of = Some(a);
        }
        self.autos.form = Some(form);
        cx.notify();
    }

    /// Have an agent fill the form in from the sentence.
    pub(crate) fn draft_automation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.autos.form.as_mut() else {
            return;
        };
        let said = f.say.read(cx).value().trim().to_owned();
        if said.is_empty() || f.drafting {
            return;
        }
        (f.drafting, f.error) = (true, None);
        let (project_id, say) = (f.project.clone(), f.say.entity_id());
        let sent = self.dispatch(Request::DraftAutomation {
            project_id,
            text: said,
        });
        let Some(rx) = sent else {
            if let Some(f) = self.autos.form.as_mut() {
                (f.drafting, f.error) = (false, Some("Not connected.".into()));
            }
            return cx.notify();
        };
        cx.spawn_in(window, async move |this, cx| {
            let reply = rx.recv().await.ok();
            this.update_at(cx, |app, window, cx| {
                // Only into the form that asked.
                let Some(mut f) = app.autos.form.take_if(|f| f.say.entity_id() == say) else {
                    return;
                };
                f.drafting = false;
                match reply {
                    Some(Ok(Response::Automation(a))) => {
                        f.fill(&a, window, cx);
                        f.filled = true;
                    }
                    Some(Err(e)) => f.error = Some(e),
                    _ => f.error = Some("No answer from the server.".into()),
                }
                app.autos.form = Some(f);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn submit_form(&mut self, cx: &mut Context<Self>) {
        let Some(f) = self.autos.form.as_mut() else {
            return;
        };
        if f.saving {
            return;
        }
        let a = match f.automation(cx) {
            Ok(a) => a,
            Err(e) => {
                f.error = Some(e.into());
                return cx.notify();
            }
        };
        (f.saving, f.error) = (true, None);
        let (options, say) = (f.options.clone(), f.say.entity_id());
        let env = self.env_of_project(&a.project_id);
        if !env.connected() {
            if let Some(f) = self.autos.form.as_mut() {
                (f.saving, f.error) = (false, Some("That computer is not connected.".into()));
            }
            return cx.notify();
        }
        let tracks = self.autos.tracking.contains(&env.cfg.id);
        let req = Request::SaveAutomation(Box::new(a));
        self.request(req, cx, move |app, r, cx| {
            match r {
                Some(Ok(Response::Automation(a))) => {
                    let old = app.autos.logs.get(&a.id).map(|l| l.options.clone());
                    let (id, old) = (a.id.clone(), old.unwrap_or_default());
                    app.autos.picked = Some(id.clone());
                    app.apply_automation(a);
                    if tracks && old != options {
                        app.set_auto_options(id, options, cx);
                    }
                    app.autos.form.take_if(|f| f.say.entity_id() == say);
                    app.await_logs(cx);
                }
                other => {
                    if let Some(f) = app.autos.form.as_mut() {
                        f.saving = false;
                        f.error = other.and_then(Result::err);
                    }
                }
            }
            cx.notify();
        });
        cx.notify();
    }

    pub(crate) fn automation_deleted(&mut self, id: &str) {
        self.automations.retain(|a| a.id != id);
        // Saving an open form would bring it back.
        let editing = |f: &mut Form| f.of.as_ref().is_some_and(|a| a.id == id);
        self.autos.form.take_if(editing);
    }

    /// A server without the ability says nothing again.
    pub(crate) fn forget_automations_server(&mut self, env: &env::EnvId) {
        self.autos.tracking.remove(env);
        self.autos.asking.remove(env);
    }

    fn project_name(&self, id: &ProjectId) -> String {
        let name = self
            .project(id)
            .map_or("No project", |p| p.name.as_str())
            .to_owned();
        match self.host_of(id) {
            Some((host, _)) => format!("{name} ({host})"),
            None => name,
        }
    }

    /// Its computer is off: nothing can be done with it.
    fn away(&self, id: &ProjectId) -> bool {
        self.host_of(id).is_some_and(|(_, there)| !there)
    }

    fn when_text(&self, a: &Automation) -> String {
        trigger_text(&a.trigger, |id| self.title_of(id))
    }

    fn does_text(&self, a: &Automation) -> String {
        match &a.target {
            AutomationTarget::Thread(id) => format!("Writes in {}", self.title_of(id)),
            AutomationTarget::NewChild(id) => {
                format!("Starts a sub-thread of {}", self.title_of(id))
            }
            AutomationTarget::NewThread => {
                format!(
                    "Starts a new thread in {}",
                    self.project_name(&a.project_id)
                )
            }
        }
    }

    /// The Automations page: the list and what is picked from it, or the form.
    pub(crate) fn render_automations(
        &mut self,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if std::mem::take(&mut self.autos.draft_wanted) {
            self.draft_automation(window, cx);
        }
        let pal = palette(cx);
        let picked = (self.autos.picked.as_ref())
            .and_then(|id| self.automations.iter().find(|a| &a.id == id))
            .cloned();
        let two = width >= TWO_PANES;
        let body = if self.autos.form.is_some() {
            self.render_form(&pal, cx)
        } else {
            let list = (two || picked.is_none()).then(|| self.render_list(&pal, cx));
            let detail = picked.map(|a| {
                let detail = self.render_detail(&a, &pal, cx);
                div()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .h_full()
                    .map(|d| match two {
                        true => d
                            .flex_none()
                            .w(px(DETAIL))
                            .border_l_1()
                            .border_color(pal.border),
                        false => d.flex_1().min_w_0(),
                    })
                    .child(detail)
            });
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .children(list)
                .children(detail)
                .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .child(self.render_page_header(&pal, two, cx))
            .child(body)
            .into_any_element()
    }

    fn render_page_header(&self, pal: &Palette, wide: bool, cx: &mut Context<Self>) -> Div {
        let only = self.autos.only.clone();
        let label = only
            .as_ref()
            .map_or("All projects".to_owned(), |p| self.project_name(p));
        let projects: Vec<_> = (self.projects.iter())
            .map(|p| (p.id.clone(), self.project_name(&p.id)))
            .collect();
        let app = cx.entity();
        let filter = Button::new("auto-filter")
            .small()
            .ghost()
            .label(label)
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                let item = |to: Option<ProjectId>, name: &str| {
                    let app = app.clone();
                    PopupMenuItem::new(name.to_owned())
                        .checked(to == only)
                        .on_click(move |_, _, cx| {
                            app.update(cx, |app, cx| {
                                app.autos.only = to.clone();
                                cx.notify();
                            });
                        })
                };
                let first = menu.scrollable(true).max_h(px(360.));
                let first = first.item(item(None, "All projects"));
                (projects.iter()).fold(first, |menu, (id, name)| {
                    menu.item(item(Some(id.clone()), name))
                })
            });
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(crate::theme::layout::TOPBAR))
            .pl_4()
            .pr(px(8. + crate::chrome::reserved_right()))
            .border_b_1()
            .border_color(pal.border)
            .when(!self.sidebar_shown, |d| {
                d.pl_2().child(self.render_sidebar_toggle(cx))
            })
            .child(
                crate::chrome::drag_region(div())
                    .flex()
                    .h_full()
                    .items_center()
                    .text_size(px(text::LG))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Automations"),
            )
            .child(crate::chrome::drag_region(div().flex_1().h_full()))
            .child(filter)
            .child(
                div().debug_selector(|| "auto-new".into()).child(
                    Button::new("auto-new")
                        .small()
                        .primary()
                        .icon(icon("plus"))
                        // The long label would run under the window buttons.
                        .label(if wide { "New automation" } else { "New" })
                        .disabled(self.autos.form.is_some())
                        .on_click(
                            cx.listener(|app, _, window, cx| app.open_form(None, window, cx)),
                        ),
                ),
            )
    }

    fn render_list(&self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let now = chrono::Local::now();
        let only = self.autos.only.as_ref();
        let (threads, projects): (Vec<_>, Vec<_>) = (self.automations.iter())
            .filter(|a| only.is_none_or(|p| p == &a.project_id))
            .partition(|a| inside(a).is_some());
        let group = |label: &'static str, note: Option<&'static str>| {
            div()
                .flex()
                .gap(px(4.))
                .px_2()
                .pt(px(12.))
                .pb(px(4.))
                .text_size(px(text::XS))
                .text_color(pal.muted_fg)
                .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
                .children(note.map(|n| div().child(n)))
        };
        let mut list = div().flex().flex_col().px_3().pb_3();
        if threads.is_empty() && projects.is_empty() {
            list = list.child(
                div()
                    .p_4()
                    .text_size(px(text::MD))
                    .text_color(pal.muted_fg)
                    .child("No automations"),
            );
        }
        if !projects.is_empty() {
            list = list.child(group("Projects", None));
        }
        let first_thread = projects.len();
        for (i, a) in projects.into_iter().chain(threads).enumerate() {
            if i == first_thread {
                let tracked = !self.autos.tracking.is_empty();
                let note = tracked.then_some("· deleted when the thread is settled");
                list = list.child(group("Threads", note));
            }
            list = list.child(self.render_auto_row(i, a, now, pal, cx));
        }
        div()
            .id("auto-list")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .child(list)
            .into_any_element()
    }

    fn render_auto_row(
        &self,
        i: usize,
        a: &Automation,
        now: chrono::DateTime<chrono::Local>,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let clock = |at| crate::timeline::clock_time(at, now);
        let last = self.autos.logs.get(&a.id).and_then(|l| l.runs.first());
        let (mark, said) = match last {
            _ if !a.enabled => (None, "Off".to_owned()),
            Some(r) => (Some(state_mark(r.state, pal)), clock(r.at)),
            None => match a.last_run {
                // An older server: only when, and whether it could start.
                Some(at) => {
                    let failed = a.last_error.is_some();
                    let mark = failed.then(|| state_mark(RunState::Failed, pal));
                    (mark, clock(at))
                }
                None => (None, "Not yet run".to_owned()),
            },
        };
        let place = match inside(a) {
            Some(t) => {
                let title = self.title_of(t);
                title.trim_matches(['\u{201c}', '\u{201d}']).to_owned()
            }
            None => self.project_name(&a.project_id),
        };
        let does = match a.target {
            AutomationTarget::NewThread => "starts a new thread",
            AutomationTarget::Thread(_) => "writes in the thread",
            AutomationTarget::NewChild(_) => "starts a sub-thread",
        };
        let line = format!("{place} · {} · {does}", self.when_text(a));
        let (id, on) = (a.id.clone(), a.clone());
        let picked = self.autos.picked.as_ref() == Some(&a.id);
        let glyph = match a.trigger {
            Trigger::Every { .. } | Trigger::Daily { .. } => "clock",
            _ => "zap",
        };
        let selector = format!("auto-row-{}", a.id);
        let switch = Switch::new(("auto-on", i))
            .small()
            .checked(a.enabled)
            .disabled(self.away(&a.project_id))
            .on_click(cx.listener(move |app, v: &bool, _, cx| {
                cx.stop_propagation();
                let mut a = on.clone();
                a.enabled = *v;
                app.save_auto(a, cx);
            }));
        div()
            .id(("auto-row", i))
            .debug_selector(move || selector.clone())
            .flex()
            .items_center()
            .gap(px(10.))
            .px_2()
            .py(px(8.))
            .rounded(px(8.))
            .cursor_pointer()
            .when(picked, |d| d.bg(pal.accent))
            .on_click(cx.listener(move |app, _, _, cx| {
                app.autos.picked = Some(id.clone());
                cx.notify();
            }))
            .child(icon(glyph).text_color(pal.muted_fg))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(text::MD))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(a.name.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(text::SM))
                            .text_color(pal.muted_fg)
                            .child(line),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(text::SM))
                    .text_color(pal.muted_fg)
                    .children(mark)
                    .child(said),
            )
            .child(switch)
    }

    /// The agent its threads run on, and what they may do: as chosen, else as the thread they
    /// are made like.
    fn agent_and_may(&self, a: &Automation, options: &AutomationOptions) -> (String, String) {
        let like = inside(a)
            .cloned()
            .or_else(|| self.project(&a.project_id)?.main_thread().cloned());
        let like = like.and_then(|id| self.threads.iter().find(|t| t.id == id));
        let (provider, model) = match options.provider {
            Some(p) => (Some(p), options.model.clone()),
            None => (like.map(|t| t.provider), like.and_then(|t| t.model.clone())),
        };
        let agent = provider.map_or_else(String::new, |p| {
            let model = model.unwrap_or_else(|| "Default".into());
            format!("{} · {model}", harness_name(p))
        });
        let may = like.map_or_else(String::new, |t| mode_label(t.permission_mode).to_owned());
        (agent, may)
    }

    fn render_detail(&self, a: &Automation, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let now = chrono::Local::now();
        let log = self.autos.logs.get(&a.id);
        let options = log.map(|l| l.options.clone()).unwrap_or_default();
        let away = self.away(&a.project_id);
        let (run, edit, del) = (a.id.clone(), a.clone(), a.id.clone());
        let button = |id: &'static str, glyph: &str, tip: &'static str| {
            Button::new(id)
                .xsmall()
                .ghost()
                .icon(icon(glyph))
                .tooltip(tip)
        };
        let head = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .px_3()
            .py(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(text::LG))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(a.name.clone()),
            )
            .child(
                button("auto-run", "play", "Run now")
                    .disabled(away)
                    .on_click(cx.listener(move |app, _, _, cx| {
                        let req = Request::RunAutomation { id: run.clone() };
                        app.request(req, cx, |_, _, _| {});
                    })),
            )
            .child(
                button("auto-edit", "pencil", "Edit")
                    .disabled(away)
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.open_form(Some(edit.clone()), window, cx)
                    })),
            )
            .child(
                button("auto-del", "trash", "Delete")
                    .disabled(away)
                    .on_click(cx.listener(move |app, _, _, cx| {
                        let req = Request::DeleteAutomation { id: del.clone() };
                        app.request(req, cx, |_, _, _| {});
                    })),
            )
            .child(
                button("auto-close", "x", "Close").on_click(cx.listener(|app, _, _, cx| {
                    app.autos.picked = None;
                    cx.notify();
                })),
            );
        let fact = |label: &'static str, value: String| {
            (!value.is_empty()).then(|| {
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .w(px(72.))
                            .text_color(pal.muted_fg)
                            .child(label),
                    )
                    .child(div().flex_1().min_w_0().child(value))
            })
        };
        let (agent, may) = self.agent_and_may(a, &options);
        let made_by = match &a.created_by {
            Some(t) => format!("The agent of {}", self.title_of(t)),
            None => "You".into(),
        };
        let next = a.next_run.filter(|_| a.enabled);
        let next = next.map_or_else(String::new, |at| crate::timeline::clock_time(at, now));
        let facts = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .text_size(px(text::MD))
            .children(fact("When", self.when_text(a)))
            .children(fact("Next", next))
            .children(fact("Does", self.does_text(a)))
            .children(fact("Agent", agent))
            .children(fact("May", may))
            .children(fact("Made by", made_by));
        let env = &self.env_of_project(&a.project_id).cfg.id;
        // Only a thread that it made may settle itself.
        // Not before its options are here: switching would overwrite them.
        let settles = (self.autos.tracking.contains(env)
            && log.is_some()
            && !matches!(a.target, AutomationTarget::Thread(_)))
        .then(|| {
            let (id, options) = (a.id.clone(), options.clone());
            Switch::new("auto-settles")
                .small()
                .checked(options.settles)
                .disabled(away)
                .label("Settle a run that ended well and asks nothing")
                .on_click(cx.listener(move |app, on: &bool, _, cx| {
                    let mut options = options.clone();
                    options.settles = *on;
                    app.set_auto_options(id.clone(), options, cx);
                }))
        });
        let runs = log.map(|l| l.runs.as_slice()).unwrap_or_default();
        let rows = runs.iter().enumerate().map(|(i, r)| {
            let there = (r.thread_id.clone()).filter(|t| self.threads.iter().any(|x| &x.id == t));
            let said = match (r.state, r.said.is_empty()) {
                (RunState::Working, _) => "Working".to_owned(),
                (RunState::Asks, true) => "Needs you".to_owned(),
                (_, true) => "No reply".to_owned(),
                _ => r.said.clone(),
            };
            div()
                .id(("auto-past", i))
                .debug_selector(move || format!("auto-past-{i}"))
                .flex()
                .items_center()
                .gap(px(8.))
                .py(px(5.))
                .text_size(px(text::MD))
                .child(state_mark(r.state, pal))
                .child(div().flex_1().min_w_0().truncate().child(said))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(text::SM))
                        .text_color(pal.muted_fg)
                        .child(crate::timeline::clock_time(r.at, now)),
                )
                .when_some(there, |d, t| {
                    d.cursor_pointer()
                        .child(icon("chevron-right").xsmall().text_color(pal.muted_fg))
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.open_thread(t.clone(), window, cx)
                        }))
                })
        });
        let runs_part = (!runs.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(text::XS))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.muted_fg)
                        .child("Runs"),
                )
                .children(rows)
        });
        // With runs listed, the failed one says it.
        let error = a.last_error.clone().filter(|_| runs.is_empty()).map(|e| {
            div()
                .text_size(px(text::SM))
                .text_color(pal.error_fg)
                .child(e)
        });
        let body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .px_3()
            .pb_3()
            .child(div().text_size(px(text::LG)).child(a.prompt.clone()))
            .child(facts)
            .children(settles)
            .children(error)
            .children(runs_part);
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(head)
            .child(
                div()
                    .id("auto-detail")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
            .into_any_element()
    }

    /// A button that opens `choices`, with the one picked ticked; `set` takes the choice.
    fn form_menu<T: Clone + PartialEq + 'static>(
        &self,
        id: &'static str,
        current: &T,
        choices: Vec<(T, String)>,
        set: fn(&mut Form, T),
        cx: &mut Context<Self>,
    ) -> Div {
        let label = (choices.iter())
            .find(|(c, _)| c == current)
            .map_or("Choose…".to_owned(), |(_, l)| l.clone());
        let (app, current) = (cx.entity(), current.clone());
        let button = Button::new(id)
            .small()
            .outline()
            .label(label)
            .dropdown_caret(true)
            .dropdown_menu(move |menu: PopupMenu, _, _| {
                let first = menu.min_w(px(240.)).scrollable(true).max_h(px(360.));
                choices.iter().fold(first, |menu, (choice, label)| {
                    let (app, choice) = (app.clone(), choice.clone());
                    let item = PopupMenuItem::new(label.clone()).checked(choice == current);
                    menu.item(item.on_click(move |_, _, cx| {
                        app.update(cx, |app, cx| {
                            if let Some(f) = app.autos.form.as_mut() {
                                set(f, choice.clone());
                            }
                            cx.notify();
                        });
                    }))
                })
            });
        // A block around it, so it is only as wide as it says.
        div().flex().child(button)
    }

    fn render_form(&self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(f) = self.autos.form.as_ref() else {
            return Empty.into_any_element();
        };
        let env = self.env_of_project(&f.project);
        let tracks = self.autos.tracking.contains(&env.cfg.id);
        let row = |label: &'static str, field: AnyElement| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_none()
                        .w(px(64.))
                        .text_size(px(text::MD))
                        .text_color(pal.muted_fg)
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(field))
        };
        // The sentence: only a server that tracks can have an agent read it.
        let recording = self.dictating_sentence();
        let say = tracks.then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(div().flex_1().child(Input::new(&f.say)))
                .child(
                    Button::new("auto-mic")
                        .small()
                        .ghost()
                        .icon(icon(if recording { "square" } else { "mic" }))
                        .tooltip(if recording { "Stop" } else { "Dictate" })
                        .on_click(
                            cx.listener(|app, _, window, cx| app.dictate_sentence(window, cx)),
                        ),
                )
                .child(
                    Button::new("auto-draft")
                        .small()
                        .primary()
                        .icon(icon("arrow-up"))
                        .tooltip("Fill in the form")
                        .loading(f.drafting)
                        .on_click(
                            cx.listener(|app, _, window, cx| app.draft_automation(window, cx)),
                        ),
                )
        });
        let filled = f.filled.then(|| {
            div()
                .text_size(px(text::SM))
                .text_color(pal.muted_fg)
                .child("Filled in from your sentence. Change what you like.")
        });
        let projects = (self.projects.iter())
            .map(|p| (p.id.clone(), self.project_name(&p.id)))
            .collect();
        let project = self.form_menu(
            "auto-project",
            &f.project,
            projects,
            |f, p| {
                if f.project != p {
                    // Threads are of one project.
                    (f.project, f.thread, f.source) = (p, None, None);
                }
            },
            cx,
        );
        let mut threads: Vec<_> = (self.threads.iter())
            .filter(|t| t.project_id == f.project && !t.archived)
            .collect();
        threads.sort_by_key(|t| std::cmp::Reverse(t.updated_at));
        let threads: Vec<_> = (threads.into_iter().take(100))
            .map(|t| (Some(t.id.clone()), t.title.clone()))
            .collect();
        let kind = self.form_menu(
            "auto-kind",
            &f.kind,
            Kind::ALL.map(|k| (k, k.label().to_owned())).to_vec(),
            |f, k| f.kind = k,
            cx,
        );
        let when = match f.kind {
            Kind::Every | Kind::Daily => div().w(px(90.)).child(Input::new(&f.when).small()),
            _ => self.form_menu(
                "auto-source",
                &f.source,
                threads.clone(),
                |f, t| f.source = t,
                cx,
            ),
        };
        let when = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(kind)
            .child(when);
        let days = (f.kind == Kind::Daily).then(|| {
            let days = f.days;
            let buttons = DAYS.iter().enumerate().map(|(d, name)| {
                let on = days == 0 || days & (1 << d) != 0;
                Button::new(("auto-day", d))
                    .xsmall()
                    .map(|b| match on {
                        true => b.primary(),
                        false => b.outline(),
                    })
                    .label(*name)
                    .on_click(cx.listener(move |app, _, _, cx| {
                        if let Some(f) = app.autos.form.as_mut() {
                            // No day set means every day; the last one stays.
                            let was = if f.days == 0 { 0x7f } else { f.days };
                            f.days = match was ^ (1 << d) {
                                0 => was,
                                0x7f => 0,
                                some => some,
                            };
                        }
                        cx.notify();
                    }))
            });
            div().flex().flex_wrap().gap(px(4.)).children(buttons)
        });
        let does = self.form_menu(
            "auto-does",
            &f.does,
            Does::ALL.map(|d| (d, d.label().to_owned())).to_vec(),
            |f, d| f.does = d,
            cx,
        );
        let thread = (f.does != Does::NewThread)
            .then(|| self.form_menu("auto-thread", &f.thread, threads, |f, t| f.thread = t, cx));
        let agent = (tracks && f.does != Does::Send).then(|| {
            let like = match f.does {
                Does::SubThread => "As its thread",
                _ => "As the main thread",
            };
            let mut agents = vec![((None, None), like.to_owned())];
            for p in AGENTS {
                if env.has(p) != Some(true) {
                    continue;
                }
                for (label, model) in self.models_of(p, env) {
                    let label = format!("{} · {label}", harness_name(p));
                    agents.push(((Some(p), model), label));
                }
            }
            let current = (f.options.provider, f.options.model.clone());
            self.form_menu(
                "auto-agent",
                &current,
                agents,
                |f, (p, m)| (f.options.provider, f.options.model) = (p, m),
                cx,
            )
        });
        let settles = (tracks && f.does != Does::Send).then(|| {
            Switch::new("auto-form-settles")
                .small()
                .checked(f.options.settles)
                .label("Settle a run that ended well and asks nothing")
                .on_click(cx.listener(|app, on: &bool, _, cx| {
                    if let Some(f) = app.autos.form.as_mut() {
                        f.options.settles = *on;
                    }
                    cx.notify();
                }))
        });
        let save = if f.of.is_some() { "Save" } else { "Create" };
        let buttons = div()
            .flex()
            .gap(px(8.))
            .child(
                div().debug_selector(|| "auto-save".into()).child(
                    Button::new("auto-save")
                        .small()
                        .primary()
                        .label(save)
                        .disabled(f.saving || f.drafting)
                        .on_click(cx.listener(|app, _, _, cx| app.submit_form(cx))),
                ),
            )
            .child(
                Button::new("auto-cancel")
                    .small()
                    .outline()
                    .label("Cancel")
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.autos.form = None;
                        cx.notify();
                    })),
            );
        let fields = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .w_full()
            .max_w(px(620.))
            .p_4()
            .children(say)
            .children(filled)
            .child(row("Name", Input::new(&f.name).small().into_any_element()))
            .child(row("When", when.into_any_element()))
            .children(days.map(|d| row("", d.into_any_element())))
            .child(row("Where", project.into_any_element()))
            .child(row("Does", does.into_any_element()))
            .children(thread.map(|t| row("Thread", t.into_any_element())))
            .children(agent.map(|a| row("Agent", a.into_any_element())))
            .child(row("Prompt", Textarea::new(&f.prompt).into_any_element()))
            .children(settles)
            .children(f.error.clone().map(|e| {
                div()
                    .text_size(px(text::SM))
                    .text_color(pal.error_fg)
                    .child(e)
            }))
            .child(buttons);
        div()
            .id("auto-form")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(div().flex().justify_center().child(fields))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{
        Automation, AutomationTarget, ProjectId, Request, Response, ThreadId, ThreadStatus, Trigger,
    };
    use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext};

    use crate::{BunshnApp, View, drawn, env};

    type Sent = async_channel::Receiver<crate::net::Cmd>;

    fn automation(id: &str, target: AutomationTarget) -> Automation {
        Automation {
            id: id.into(),
            project_id: ProjectId("p".into()),
            name: format!("Check {id}"),
            prompt: "Look.".into(),
            trigger: Trigger::Daily {
                minute: 540,
                days: 0x1f,
            },
            target,
            enabled: true,
            created_by: None,
            last_run: None,
            next_run: None,
            last_error: None,
        }
    }

    /// One automation of the project and one that works in thread t1, on a server that tracks.
    fn app(cx: &mut TestAppContext) -> (Entity<BunshnApp>, Sent, &mut VisualTestContext) {
        let (app, cx) = drawn::app(cx);
        let (net, sent) = async_channel::unbounded();
        app.update(cx, |app, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, drawn::project("p", "main"));
            app.threads = vec![drawn::working(1)];
            app.threads[0].status = ThreadStatus::Idle;
            app.envs[0].cmds = net;
            app.envs[0].status = crate::net::Status::Connected;
            app.automations = vec![
                automation("own", AutomationTarget::NewThread),
                automation("inside", AutomationTarget::Thread(ThreadId("t1".into()))),
            ];
            app.tracks_automations(env::LOCAL.to_owned(), cx);
        });
        cx.run_until_parked();
        (app, sent, cx)
    }

    /// What the app asked since the last look, each answered with `Ok`.
    fn asked(sent: &Sent) -> Vec<Request> {
        std::iter::from_fn(|| sent.try_recv().ok())
            .map(|c| {
                let _ = c.reply.try_send(Ok(Response::Ok));
                c.req
            })
            .collect()
    }

    fn click(at: &'static str, cx: &mut VisualTestContext) {
        cx.run_until_parked();
        let there = cx
            .debug_bounds(at)
            .unwrap_or_else(|| panic!("{at} is not drawn"));
        cx.simulate_click(there.center(), Modifiers::default());
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn the_page_opens_from_the_navigation_and_asks_for_the_runs(cx: &mut TestAppContext) {
        let (app, sent, cx) = app(cx);
        assert!(asked(&sent).is_empty(), "nothing while the page is closed");
        click("nav-automations", cx);
        assert!(app.update(cx, |app, _| app.view == View::Automations));
        assert!(matches!(asked(&sent)[..], [Request::GetAutomationLogs]));
        for row in ["auto-row-own", "auto-row-inside"] {
            assert!(cx.debug_bounds(row).is_some(), "{row}");
        }
    }

    #[gpui_kit::test]
    fn nothing_is_made_before_create(cx: &mut TestAppContext) {
        let (app, sent, cx) = app(cx);
        click("nav-automations", cx);
        click("auto-new", cx);
        asked(&sent);
        app.update_in(cx, |app, window, cx| {
            let f = app.autos.form.as_ref().expect("the form is open");
            let mut a = automation("", AutomationTarget::NewThread);
            a.name = "Nightly".into();
            let (name, say) = (f.name.clone(), f.say.clone());
            say.update(cx, |i, cx| i.set_value("every day", window, cx));
            name.update(cx, |i, cx| i.set_value(a.name, window, cx));
        });
        assert!(asked(&sent).is_empty());
        app.update_in(cx, |app, window, cx| {
            let f = app.autos.form.as_ref().expect("open");
            let (when, prompt) = (f.when.clone(), f.prompt.clone());
            when.update(cx, |i, cx| i.set_value("09:00", window, cx));
            prompt.update(cx, |i, cx| i.set_value("Look.", window, cx));
        });
        click("auto-save", cx);
        let made = asked(&sent);
        assert!(
            matches!(&made[..], [Request::SaveAutomation(a)] if a.id.is_empty()
                && a.name == "Nightly"
                && a.trigger == Trigger::Daily { minute: 540, days: 0 }),
            "{made:?}"
        );
    }

    #[gpui_kit::test]
    fn settling_says_what_it_deleted_and_undo_brings_both_back(cx: &mut TestAppContext) {
        let (app, sent, cx) = app(cx);
        app.update(cx, |app, cx| {
            app.settle_now(ThreadId("t1".into()), true, cx)
        });
        assert!(matches!(
            asked(&sent)[..],
            [Request::SettleThread { settled: true, .. }]
        ));
        click("auto-undo", cx);
        let undo = asked(&sent);
        assert!(
            matches!(
                &undo[..],
                [Request::SettleThread { settled: false, .. }, Request::SaveAutomation(a)]
                    if a.id == "inside"
            ),
            "{undo:?}"
        );
        assert!(cx.debug_bounds("auto-undo").is_none());
    }

    /// A fork of a main thread stays open when that is settled, and so do its automations.
    #[gpui_kit::test]
    fn settling_does_not_claim_the_automations_of_a_fork(cx: &mut TestAppContext) {
        let (app, _sent, cx) = app(cx);
        app.update(cx, |app, _| {
            let of = |app: &BunshnApp| -> Vec<String> {
                let gone = app.ends_with(&ThreadId("t1".into())).into_iter();
                gone.map(|a| a.id).collect()
            };
            assert_eq!(of(app), ["inside"]);
            let top = app.threads.iter().find(|t| t.id.0 == "t1").expect("t1");
            let mut fork = top.clone();
            fork.id = ThreadId("fork".into());
            fork.parent_id = Some(ThreadId("t1".into()));
            fork.origin = Some(bunshn_protocol::ThreadOrigin::Fork);
            app.threads.push(fork);
            let mut its = app
                .automations
                .iter()
                .find(|a| a.id == "inside")
                .unwrap()
                .clone();
            its.id = "of the fork".into();
            its.target = AutomationTarget::Thread(ThreadId("fork".into()));
            app.automations.push(its);
            assert_eq!(of(app), ["inside"]);
        });
    }
}
