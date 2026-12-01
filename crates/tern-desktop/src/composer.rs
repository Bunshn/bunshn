//! Composer: textarea, send/stop, and one row of selects: host, project, harness, model and
//! permission mode. A draft (a new thread that does not exist yet) can change all of them;
//! an existing thread locks host and project, and keeps the rest editable.

use gpui_kit::component::{
    Disableable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    input::Textarea,
    select::{Select, SelectItem},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::{PermissionMode, ProjectId, Provider, Request, ThreadStatus};

use crate::{Draft, TernApp, settings::NewOpens, sidebar::icon, timeline::Item};

pub const DEFAULT_MODEL: &str = "Default";
pub const MODES: [(&str, PermissionMode); 4] = [
    ("Default", PermissionMode::Default),
    ("Accept edits", PermissionMode::AcceptEdits),
    ("Plan", PermissionMode::Plan),
    ("Bypass", PermissionMode::BypassPermissions),
];
pub const PROVIDERS: [(&str, Provider); 2] = [
    ("Claude Code", Provider::ClaudeCode),
    ("OpenCode", Provider::OpenCode),
];
pub const HOST: &str = "Local";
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
}

impl TernApp {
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
                        .with_size(Size::Size(px(14.)))
                        .text_color(pal.muted_fg),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(select.small().appearance(false).menu_width(px(menu))),
                )
        };
        let branch = None::<&str>;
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
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .ml(px(-8.))
                            .child(ghost(
                                "monitor",
                                fit(HOST),
                                200.,
                                Select::new(&self.host_sel).disabled(!live || view.started),
                            ))
                            .child(ghost(
                                "folder",
                                fit(project),
                                220.,
                                Select::new(&self.project_sel).disabled(!live || !view.draft),
                            ))
                            .child(ghost(
                                "sparkles",
                                fit(provider_label(view.provider)),
                                200.,
                                Select::new(&self.harness_sel).disabled(!live || working),
                            ))
                            .child(ghost(
                                "cpu",
                                fit(model_label(&view.model)).min(260.),
                                280.,
                                Select::new(&self.model_sel).disabled(!live),
                            ))
                            .child(ghost(
                                "shield-check",
                                fit(mode_label(view.mode)),
                                200.,
                                Select::new(&self.mode_sel).disabled(!live),
                            ))
                            .child(div().flex_1())
                            .child(action),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(8.))
                    .text_size(px(12.))
                    .text_color(pal.muted_fg)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(icon("laptop").with_size(Size::Size(px(13.))))
                            .child(crate::composer::HOST),
                    )
                    .when_some(branch, |d, b| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .child(icon("git-branch").with_size(Size::Size(px(13.))))
                                .child(b.to_owned()),
                        )
                    }),
            )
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
        let Some(p) = self.projects.iter().find(|p| p.name == name) else {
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
        });
        self.sync_selects(window, cx);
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
