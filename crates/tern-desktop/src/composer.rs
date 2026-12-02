//! Composer: textarea, send/stop, and one row of selects: host, project, harness, model and
//! permission mode, plus the harness agent when the harness offers agents. A draft (a new thread that does not exist yet) can change all of them;
//! an existing thread locks host and project, and keeps the rest editable.

use std::rc::Rc;

use gpui_kit::component::{
    Disableable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    input::Textarea,
    menu::{DropdownMenu as _, PopupMenuItem},
    select::{Select, SelectItem},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::{
    AgentInfo, ModelInfo, PermissionMode, ProjectId, Provider, Request, Response, ThreadStatus,
};

use crate::{Draft, TernApp, settings::NewOpens, sidebar::icon, timeline::Item};

pub const DEFAULT_MODEL: &str = "Default";

/// A thread's agents as the server listed them, and the harness they belong to.
pub struct Agents {
    pub provider: Provider,
    pub list: Vec<AgentInfo>,
    /// The agent the session runs now.
    pub current: Option<String>,
}

/// A thread's models as its harness listed them.
pub struct Models {
    pub provider: Provider,
    pub list: Vec<ModelInfo>,
}

/// Select labels for listed models: the name, or the id where names repeat (OpenCode lists
/// the same model under several providers).
fn model_labels(list: &[ModelInfo]) -> Vec<String> {
    list.iter()
        .map(|m| {
            if list.iter().filter(|o| o.name == m.name).count() > 1 {
                m.id.clone()
            } else {
                m.name.clone()
            }
        })
        .collect()
}

/// Harnesses whose sessions report agents (ACP session modes).
fn has_agents(p: Provider) -> bool {
    matches!(p, Provider::OpenCode | Provider::Grok)
}
pub const MODES: [(&str, PermissionMode); 4] = [
    ("Default", PermissionMode::Default),
    ("Accept edits", PermissionMode::AcceptEdits),
    ("Plan", PermissionMode::Plan),
    ("Bypass", PermissionMode::BypassPermissions),
];
pub const PROVIDERS: [(&str, Provider); 4] = [
    ("Claude Code", Provider::ClaudeCode),
    ("OpenCode", Provider::OpenCode),
    ("Codex", Provider::Codex),
    ("Grok Build", Provider::Grok),
];
pub const ADD_HOST: &str = "Add environment…";

/// Model choices per harness; the first entry is the harness's own default.
pub fn models_for(p: Provider) -> &'static [&'static str] {
    match p {
        Provider::ClaudeCode => &[DEFAULT_MODEL, "haiku", "sonnet", "opus"],
        Provider::OpenCode => &[
            DEFAULT_MODEL,
            "opencode-go/glm-5.3-flash",
            "opencode-go/deepseek-v4.1-flash",
            "opencode/claude-haiku-5-5",
            "opencode/claude-sonnet-5-5",
            "opencode/gpt-6-luna",
        ],
        Provider::Codex => &[DEFAULT_MODEL, "gpt-6-luna", "gpt-5.6-terra", "gpt-5.6-luna"],
        Provider::Grok => &[
            DEFAULT_MODEL,
            "grok-4.7",
            "grok-4.7-build-fast",
            "grok-4.6",
            "grok-4.5",
        ],
    }
}

pub fn provider_label(p: Provider) -> &'static str {
    PROVIDERS
        .iter()
        .find(|(_, q)| *q == p)
        .map_or("Claude Code", |(l, _)| l)
}

pub fn model_label(model: &Option<String>) -> &str {
    model.as_deref().unwrap_or(DEFAULT_MODEL)
}

pub fn mode_label(mode: PermissionMode) -> &'static str {
    MODES
        .iter()
        .find(|(_, m)| *m == mode)
        .map_or("Default", |(l, _)| l)
}

type PickFn = dyn Fn(&mut TernApp, &str, &mut Window, &mut Context<TernApp>);

/// A row of a composer select.
#[derive(Clone)]
pub struct Opt {
    pub title: SharedString,
    pub disabled: bool,
    /// Draw a green "connected" dot before the title.
    pub dot: bool,
}

impl Opt {
    /// The title with an optional dot; a fixed green reads on both themes.
    fn row(&self) -> AnyElement {
        let mut row = div().flex().items_center().gap_1();
        if self.dot {
            row = row.child(div().size_2().rounded_full().bg(hsla(0.38, 0.6, 0.45, 1.)));
        }
        row.child(self.title.clone()).into_any_element()
    }

    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            disabled: false,
            dot: false,
        }
    }
}

impl SelectItem for Opt {
    type Value = SharedString;
    fn title(&self) -> SharedString {
        self.title.clone()
    }
    fn display_title(&self) -> Option<AnyElement> {
        self.dot.then(|| self.row())
    }
    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.row()
    }
    fn value(&self) -> &SharedString {
        &self.title
    }
    fn disabled(&self) -> bool {
        self.disabled
    }
}

/// What the composer currently edits: a draft or the selected thread.
pub struct CView {
    pub draft: bool,
    pub project_id: ProjectId,
    pub provider: Provider,
    pub model: Option<String>,
    pub mode: PermissionMode,
    pub status: ThreadStatus,
    /// The thread already has messages: host and project are read-only.
    pub started: bool,
    /// The thread runs in its own git worktree.
    pub worktree: bool,
}

impl TernApp {
    /// The selected thread's agents, if its harness has some and they are listed.
    pub(crate) fn thread_agents(&self) -> Option<&Agents> {
        let t = self.selected_thread().filter(|_| self.draft.is_none())?;
        self.agents
            .get(&t.id)
            .filter(|a| a.provider == t.provider && !a.list.is_empty())
    }

    /// The agent select's label: the picked agent, else the one the session runs.
    pub(crate) fn agent_label(&self) -> Option<String> {
        let a = self.thread_agents()?;
        let t = self.selected_thread()?;
        let id = t.agent.as_ref().or(a.current.as_ref());
        Some(
            match id.and_then(|id| a.list.iter().find(|x| &x.id == id)) {
                Some(x) => x.name.clone(),
                None => id.cloned().unwrap_or_else(|| "Agent".to_owned()),
            },
        )
    }

    /// Fill the agent select for the selected thread, asking the server for the list once per
    /// thread and harness (it starts the harness session if needed).
    pub(crate) fn sync_agents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self
            .selected_thread()
            .filter(|_| self.draft.is_none())
            .cloned()
        else {
            return;
        };
        if !has_agents(t.provider) {
            return;
        }
        let fresh = self
            .agents
            .get(&t.id)
            .is_some_and(|a| a.provider == t.provider);
        if !fresh && self.agents_loading.as_ref() != Some(&t.id) && self.connected() {
            self.agents_loading = Some(t.id.clone());
            let (id, provider) = (t.id.clone(), t.provider);
            self.request_in(
                Request::ListAgents {
                    thread_id: t.id.clone(),
                },
                window,
                cx,
                move |app, reply, window, cx| {
                    if app.agents_loading.as_ref() == Some(&id) {
                        app.agents_loading = None;
                    }
                    if let Some(Ok(Response::Agents { agents, current })) = reply {
                        app.agents.insert(
                            id,
                            Agents {
                                provider,
                                list: agents,
                                current,
                            },
                        );
                        app.sync_agents(window, cx);
                        cx.notify();
                    }
                },
            );
            return;
        }
        let names = self
            .thread_agents()
            .map(|a| a.list.iter().map(|x| Opt::new(&x.name)).collect::<Vec<_>>())
            .unwrap_or_default();
        let label = self.agent_label();
        self.agent_sel.update(cx, |s, cx| {
            s.set_items(
                gpui_kit::component::select::SearchableVec::new(names),
                window,
                cx,
            );
            if let Some(l) = label {
                s.set_selected_value(&SharedString::from(l), window, cx);
            }
        });
    }

    /// Model choices as `(label, model id)`: the harness's own list for a live thread when it
    /// has one, else the built-in list. The first entry is the harness default (`None`).
    pub(crate) fn model_choices(&self, view: &CView) -> Vec<(String, Option<String>)> {
        let listed = self
            .selected_thread()
            .filter(|_| !view.draft)
            .and_then(|t| self.models.get(&t.id).filter(|m| m.provider == t.provider))
            .filter(|m| !m.list.is_empty());
        match listed {
            Some(m) => std::iter::once((DEFAULT_MODEL.to_owned(), None))
                .chain(
                    model_labels(&m.list)
                        .into_iter()
                        .zip(&m.list)
                        .map(|(l, x)| (l, Some(x.id.clone()))),
                )
                .collect(),
            None => models_for(view.provider)
                .iter()
                .map(|m| {
                    (
                        (*m).to_owned(),
                        (*m != DEFAULT_MODEL).then(|| (*m).to_owned()),
                    )
                })
                .collect(),
        }
    }

    /// The label of the view's model: its listed label, else the id.
    pub(crate) fn model_display(&self, view: &CView) -> String {
        self.model_choices(view)
            .into_iter()
            .find(|(_, id)| *id == view.model)
            .map(|(l, _)| l)
            .unwrap_or_else(|| model_label(&view.model).to_owned())
    }

    /// Pick a model by its label in a select or menu.
    pub(crate) fn pick_model_label(&mut self, label: &str, cx: &mut Context<Self>) {
        let Some(view) = self.cview() else { return };
        if let Some((_, id)) = self
            .model_choices(&view)
            .into_iter()
            .find(|(l, _)| l == label)
        {
            self.set_options(Some(id), None, cx);
        }
    }

    /// Ask the server for the selected thread's models once per thread and harness.
    pub(crate) fn sync_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self
            .selected_thread()
            .filter(|_| self.draft.is_none())
            .cloned()
        else {
            return;
        };
        if t.provider == Provider::ClaudeCode
            || self
                .models
                .get(&t.id)
                .is_some_and(|m| m.provider == t.provider)
            || self.models_loading.as_ref() == Some(&t.id)
            || !self.connected()
        {
            return;
        }
        self.models_loading = Some(t.id.clone());
        let (id, provider) = (t.id.clone(), t.provider);
        self.request_in(
            Request::ListModels { thread_id: t.id },
            window,
            cx,
            move |app, reply, window, cx| {
                if app.models_loading.as_ref() == Some(&id) {
                    app.models_loading = None;
                }
                if let Some(Ok(Response::Models { models, .. })) = reply {
                    app.models.insert(
                        id,
                        Models {
                            provider,
                            list: models,
                        },
                    );
                    app.sync_selects(window, cx);
                    cx.notify();
                }
            },
        );
    }

    /// Pick the thread's agent by its name in the select.
    pub(crate) fn pick_agent(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(t) = self.selected_thread() else {
            return;
        };
        let Some(id) = self
            .thread_agents()
            .and_then(|a| a.list.iter().find(|x| x.name == name))
            .map(|x| x.id.clone())
        else {
            return;
        };
        if t.agent.as_deref() == Some(id.as_str()) {
            return;
        }
        let req = Request::SetThreadAgent {
            thread_id: t.id.clone(),
            agent: Some(id),
        };
        self.request(req, cx, |app, reply, cx| {
            if let Some(Err(e)) = reply {
                app.error = Some(e);
                cx.notify();
            }
        });
    }

    pub(crate) fn cview(&self) -> Option<CView> {
        if let Some(d) = &self.draft {
            return Some(CView {
                draft: true,
                project_id: d.project_id.clone(),
                provider: d.provider,
                model: d.model.clone(),
                mode: d.mode,
                status: ThreadStatus::Idle,
                started: false,
                worktree: false,
            });
        }
        let t = self.selected_thread()?;
        Some(CView {
            draft: false,
            project_id: t.project_id.clone(),
            provider: t.provider,
            model: t.model.clone(),
            mode: t.permission_mode,
            status: t.status,
            started: self.tl.items.iter().any(
                |i| matches!(i, Item::Msg { role, .. } if *role != tern_protocol::Role::System),
            ),
            worktree: matches!(t.workspace, tern_protocol::Workspace::Worktree { .. }),
        })
    }

    pub(crate) fn render_composer(&self, view: &CView, cx: &mut Context<Self>) -> AnyElement {
        let pal = crate::theme::palette(cx);
        let working = view.status == ThreadStatus::Working;
        let live = self.connected();
        let action = if working {
            Button::new("stop")
                .primary()
                .icon(icon("square"))
                .rounded(px(10.))
                .on_click(cx.listener(|app, _, _, cx| app.interrupt(cx)))
        } else {
            Button::new("send")
                .primary()
                .icon(icon("arrow-up"))
                .rounded(px(999.))
                .disabled(!live || view.status != ThreadStatus::Idle)
                .on_click(cx.listener(|app, _, window, cx| app.send(window, cx)))
        };
        // Ghost dropdowns: a leading icon, the value and a caret, no box until hovered.
        // Width follows the label so each caret sits right after its value.
        let fit = |label: &str| 62. + label.chars().count() as f32 * 7.4;
        let project = self
            .projects
            .iter()
            .find(|p| p.id == view.project_id)
            .map_or("", |p| p.name.as_str());
        let ghost = |glyph: &str, w: f32, menu: f32, select: Select<_>| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(2.))
                .w(px(w))
                .h(px(28.))
                .pl(px(8.))
                .rounded(px(8.))
                .hover(|s| s.bg(pal.accent.opacity(0.5)))
                .text_color(pal.muted_fg)
                .child(
                    icon(glyph)
                        .with_size(Size::Size(px(crate::theme::glyph::MD)))
                        .text_color(pal.muted_fg),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(select.small().appearance(false).menu_width(px(menu))),
                )
        };
        let model_now = self.model_display(view);
        // Icon-only menus when the labelled selects would not fit in the composer card.
        let host_name = self.current_env().cfg.name.clone();
        let needed = fit(&host_name)
            + fit(project)
            + fit(provider_label(view.provider))
            + fit(&model_now).min(260.)
            + self.agent_label().map_or(0., |l| fit(&l))
            + fit(mode_label(view.mode))
            + 72.;
        let card = self.chat_w.min(crate::theme::layout::CHAT_MAX) - 24.;
        let compact = crate::layout::composer_compact(self.chat_w) || needed > card;
        let ws_label = if self.ws.new_worktree {
            crate::git::NEW_WORKTREE
        } else if view.worktree {
            crate::git::WORKTREE
        } else {
            crate::git::LOCAL
        };
        let can_ws = self.can_new_worktree();
        let thread = self.selected_thread();
        let branch = match (&self.draft, thread) {
            (_, Some(t)) => self.branch_of(t),
            (Some(_), None) => self.current_git().and_then(|g| g.branch.clone()),
            _ => None,
        };
        let pick_project: Rc<PickFn> = Rc::new(|a, l, _, cx| a.set_project(l, cx));
        let pick_harness: Rc<PickFn> = Rc::new(|a, l, window, cx| {
            if let Some((_, p)) = PROVIDERS.iter().find(|(n, _)| *n == l) {
                a.set_harness(*p, window, cx);
            }
        });
        let pick_model: Rc<PickFn> = Rc::new(|a, l, _, cx| a.pick_model_label(l, cx));
        let pick_agent: Rc<PickFn> = Rc::new(|a, l, _, cx| a.pick_agent(l, cx));
        let agent_items: Vec<(String, bool)> = {
            let label = self.agent_label();
            self.thread_agents()
                .map(|a| {
                    a.list
                        .iter()
                        .map(|x| (x.name.clone(), label.as_deref() == Some(x.name.as_str())))
                        .collect()
                })
                .unwrap_or_default()
        };
        let pick_mode: Rc<PickFn> = Rc::new(|a, l, _, cx| {
            if let Some((_, m)) = MODES.iter().find(|(n, _)| *n == l) {
                a.set_options(None, Some(*m), cx);
            }
        });
        let footer = if compact {
            // Icon-only buttons with tooltips; each opens a menu of the same choices.
            let env_id = self.env_of_project(&view.project_id).cfg.id.clone();
            let host_items: Vec<(String, bool)> = self
                .envs
                .iter()
                .map(|e| (e.cfg.name.clone(), e.cfg.id == env_id))
                .chain([(ADD_HOST.to_owned(), false)])
                .collect();
            let project_items: Vec<(String, bool)> = self
                .projects
                .iter()
                .filter(|p| self.project_env.get(&p.id) == Some(&env_id))
                .map(|p| (p.name.clone(), p.id == view.project_id))
                .collect();
            let pick_host: Rc<PickFn> = Rc::new(|a, l, window, cx| a.set_host(l, window, cx));
            let env = self.env_of_project(&view.project_id);
            let missing_harnesses: Vec<String> = self
                .enabled_providers(Some(view.provider))
                .iter()
                .filter(|(_, p)| *p != view.provider && env.has(*p) == Some(false))
                .map(|(l, _)| (*l).to_owned())
                .collect();
            let harness_items: Vec<(String, bool)> = self
                .enabled_providers(Some(view.provider))
                .iter()
                .map(|(l, p)| ((*l).to_owned(), *p == view.provider))
                .collect();
            let model_items: Vec<(String, bool)> = self
                .model_choices(view)
                .into_iter()
                .map(|(l, _)| {
                    let on = l == model_now;
                    (l, on)
                })
                .collect();
            let mode_items: Vec<(String, bool)> = MODES
                .iter()
                .map(|(l, m)| ((*l).to_owned(), *m == view.mode))
                .collect();
            div()
                .flex()
                .items_center()
                .gap(px(2.))
                .ml(px(-8.))
                .child(self.compact_menu(
                    "c-host",
                    "monitor",
                    format!("Environment: {host_name}"),
                    host_items,
                    !view.draft,
                    pick_host,
                    Vec::new(),
                    cx,
                ))
                .child(self.compact_menu(
                    "c-project",
                    "folder",
                    format!("Project: {project}"),
                    project_items,
                    !live || !view.draft,
                    pick_project,
                    Vec::new(),
                    cx,
                ))
                .child(self.compact_menu(
                    "c-harness",
                    crate::providers::glyph(view.provider),
                    format!("Harness: {}", provider_label(view.provider)),
                    harness_items,
                    !live || working,
                    pick_harness,
                    missing_harnesses.clone(),
                    cx,
                ))
                .child(self.compact_menu(
                    "c-model",
                    "cpu",
                    format!("Model: {model_now}"),
                    model_items,
                    !live,
                    pick_model,
                    Vec::new(),
                    cx,
                ))
                .when_some(self.agent_label(), |d, label| {
                    d.child(self.compact_menu(
                        "c-agent",
                        "bot",
                        format!("Agent: {label}"),
                        agent_items,
                        !live || working,
                        pick_agent,
                        Vec::new(),
                        cx,
                    ))
                })
                .child(self.compact_menu(
                    "c-mode",
                    "shield-check",
                    format!("Permissions: {}", mode_label(view.mode)),
                    mode_items,
                    !live,
                    pick_mode,
                    Vec::new(),
                    cx,
                ))
                .child(div().flex_1())
                .child(self.render_dictate(cx))
                .child(action)
        } else {
            div()
                .flex()
                .items_center()
                .gap(px(2.))
                .ml(px(-8.))
                .child(ghost(
                    "monitor",
                    fit(&host_name),
                    200.,
                    Select::new(&self.host_sel).disabled(view.started),
                ))
                .child(ghost(
                    "folder",
                    fit(project),
                    220.,
                    Select::new(&self.project_sel).disabled(!live || !view.draft),
                ))
                .child(ghost(
                    crate::providers::glyph(view.provider),
                    fit(provider_label(view.provider)),
                    200.,
                    Select::new(&self.harness_sel).disabled(!live || working),
                ))
                .child(ghost(
                    "cpu",
                    fit(&model_now).min(260.),
                    280.,
                    Select::new(&self.model_sel).disabled(!live),
                ))
                .when_some(self.agent_label(), |d, label| {
                    d.child(ghost(
                        "bot",
                        fit(&label),
                        240.,
                        Select::new(&self.agent_sel).disabled(!live || working),
                    ))
                })
                .child(ghost(
                    "shield-check",
                    fit(mode_label(view.mode)),
                    200.,
                    Select::new(&self.mode_sel).disabled(!live),
                ))
                .child(div().flex_1())
                .child(self.render_dictate(cx))
                .child(action)
        };
        let base = self.base_label().unwrap_or_default();
        let ws_row = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .text_size(px(crate::theme::text::SM))
            .text_color(pal.muted_fg)
            .child(ghost(
                if view.worktree || self.ws.new_worktree {
                    "folder-git-2"
                } else {
                    "laptop"
                },
                fit(ws_label),
                200.,
                Select::new(&self.ws_sel).disabled(!live || !can_ws),
            ))
            .when(self.ws.new_worktree, |d| {
                d.child(div().px(px(4.)).child("from")).child(ghost(
                    "git-branch",
                    fit(&base).min(300.),
                    300.,
                    Select::new(&self.base_sel).disabled(!live),
                ))
            })
            .when_some(branch.filter(|_| !self.ws.new_worktree), |d, b| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .min_w_0()
                        .px(px(6.))
                        .child(
                            icon(crate::git::branch_glyph(view.worktree))
                                .with_size(Size::Size(px(crate::theme::glyph::MD))),
                        )
                        .child(div().min_w_0().truncate().child(b)),
                )
            });
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .px(px(14.))
                    .pt(px(10.))
                    .pb(px(10.))
                    .rounded(px(16.))
                    .bg(pal.card)
                    .border_1()
                    .border_color(pal.border)
                    .child(
                        Textarea::new(&self.input)
                            .appearance(false)
                            .bordered(false)
                            .disabled(!live),
                    )
                    .child(footer),
            )
            .child(ws_row)
            .into_any_element()
    }

    /// An icon-only composer button that opens a menu of choices (`items`: label, current).
    #[allow(clippy::too_many_arguments)]
    fn compact_menu(
        &self,
        id: &'static str,
        glyph: &'static str,
        tip: String,
        items: Vec<(String, bool)>,
        disabled: bool,
        pick: Rc<PickFn>,
        // Items listed but not pickable (e.g. harnesses the environment lacks).
        unavailable: Vec<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let app = cx.entity();
        Button::new(id)
            .icon(icon(glyph))
            .ghost()
            .small()
            .disabled(disabled)
            .tooltip(tip)
            .dropdown_menu(move |menu, _, _| {
                // Harness model lists can be long (OpenCode lists every provider's models).
                let menu = menu.scrollable(true).max_h(px(420.));
                items.iter().fold(menu, |m, (label, on)| {
                    let (app, pick, name) = (app.clone(), pick.clone(), label.clone());
                    let off = unavailable.contains(label);
                    m.item(
                        PopupMenuItem::new(label.clone())
                            .checked(*on)
                            .disabled(off)
                            .on_click(move |_, window, cx| {
                                app.update(cx, |a, cx| pick(a, &name, window, cx));
                            }),
                    )
                })
            })
            .into_any_element()
    }

    pub(crate) fn interrupt(&mut self, cx: &mut Context<Self>) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        self.request(Request::Interrupt { thread_id }, cx, |app, reply, cx| {
            if let Some(Err(e)) = reply {
                app.error = Some(e);
                cx.notify();
            }
        });
    }

    pub(crate) fn set_options(
        &mut self,
        model: Option<Option<String>>,
        mode: Option<PermissionMode>,
        cx: &mut Context<Self>,
    ) {
        if let Some(d) = &mut self.draft {
            if let Some(m) = model {
                d.model = m.clone();
                self.last_model = m;
            }
            if let Some(m) = mode {
                d.mode = m;
            }
            cx.notify();
            return;
        }
        let Some(thread) = self.selected_thread() else {
            return;
        };
        let req = Request::SetThreadOptions {
            thread_id: thread.id.clone(),
            model: model.unwrap_or_else(|| thread.model.clone()),
            permission_mode: mode.unwrap_or(thread.permission_mode),
        };
        self.request(req, cx, |app, reply, cx| {
            if let Some(Err(e)) = reply {
                app.error = Some(e);
                cx.notify();
            }
        });
    }

    /// Change the harness: of the draft, or of the thread from its next turn on.
    pub(crate) fn set_harness(
        &mut self,
        provider: Provider,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(d) = &mut self.draft {
            if d.provider != provider {
                d.provider = provider;
                d.model = self
                    .settings
                    .default_models
                    .get(crate::providers::key(provider))
                    .cloned();
                self.last_provider = provider;
                self.last_model = d.model.clone();
                self.sync_selects(window, cx);
                cx.notify();
            }
            return;
        }
        let Some(thread) = self.selected_thread() else {
            return;
        };
        if thread.provider == provider {
            return;
        }
        let req = Request::SetThreadProvider {
            thread_id: thread.id.clone(),
            provider,
            model: None,
        };
        self.last_provider = provider;
        self.last_model = None;
        self.request(req, cx, |app, reply, cx| {
            if let Some(Err(e)) = reply {
                app.error = Some(e);
                cx.notify();
            }
        });
    }

    pub(crate) fn set_project(&mut self, name: &str, cx: &mut Context<Self>) {
        // Names can repeat across environments; the current one's wins.
        let env = self.current_env().cfg.id.clone();
        let in_env = |p: &&tern_protocol::Project| self.project_env.get(&p.id) == Some(&env);
        let Some(p) = self
            .projects
            .iter()
            .filter(in_env)
            .chain(self.projects.iter())
            .find(|p| p.name == name)
        else {
            return;
        };
        if let Some(d) = &mut self.draft {
            d.project_id = p.id.clone();
            cx.notify();
        }
    }

    /// Providers the composer offers: enabled in Settings, plus `keep` (a thread's current one).
    pub(crate) fn enabled_providers(
        &self,
        keep: Option<Provider>,
    ) -> Vec<(&'static str, Provider)> {
        PROVIDERS
            .iter()
            .filter(|(_, p)| {
                Some(*p) == keep || self.settings.harness_enabled(crate::providers::key(*p))
            })
            .copied()
            .collect()
    }

    /// The model a new draft of `provider` starts with: its default from Settings, if set.
    fn default_model(&self, provider: Provider) -> Option<String> {
        self.settings
            .default_models
            .get(crate::providers::key(provider))
            .cloned()
    }

    /// "New thread" in a project: its default thread or a fresh draft, per Settings.
    pub(crate) fn new_thread(
        &mut self,
        project_id: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.view = crate::View::Chat;
        if self.settings.new_opens(&project_id.0) == NewOpens::Default
            && let Some(t) = self
                .projects
                .iter()
                .find(|p| p.id == project_id)
                .map(|p| p.default_thread_id.clone())
        {
            self.select(t, window, cx);
            self.input.update(cx, |i, cx| i.focus(window, cx));
            return;
        }
        self.start_draft(project_id, window, cx);
    }

    /// Open an empty draft composer; the thread is created when the first message is sent.
    pub(crate) fn start_draft(
        &mut self,
        project_id: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = None;
        self.tl = Default::default();
        let provider = self
            .enabled_providers(None)
            .iter()
            .map(|(_, p)| *p)
            .find(|p| *p == self.last_provider)
            .or_else(|| self.enabled_providers(None).first().map(|(_, p)| *p))
            .unwrap_or(self.last_provider);
        let model = if provider == self.last_provider {
            self.last_model.clone()
        } else {
            None
        }
        .or_else(|| self.default_model(provider));
        self.draft = Some(Draft {
            project_id,
            provider,
            model,
            mode: PermissionMode::Default,
            child: None,
        });
        self.ws = crate::git::WsDraft::default();
        self.sync_selects(window, cx);
        self.fetch_git(cx);
        self.input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    /// Ctrl+N: a draft in the current project.
    pub(crate) fn new_draft_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let project = self
            .draft
            .as_ref()
            .map(|d| d.project_id.clone())
            .or_else(|| self.selected_thread().map(|t| t.project_id.clone()))
            .or_else(|| self.projects.first().map(|p| p.id.clone()));
        if let Some(p) = project {
            self.new_thread(p, window, cx);
        }
    }
}
