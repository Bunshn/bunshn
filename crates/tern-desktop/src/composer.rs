//! Composer: textarea, send/stop, and one row of selects: host, project, harness, model and
//! permission mode. A draft (a new thread that does not exist yet) can change all of them;
//! an existing thread locks host and project, and keeps the rest editable.

use gpui_kit::component::{
    Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::Textarea,
    select::{Select, SelectItem},
};
use gpui_kit::*;
use tern_protocol::{PermissionMode, ProjectId, Provider, Request, ThreadStatus};

use crate::{Draft, TernApp, timeline::Item};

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
        let action = if working {
            Button::new("stop")
                .label("Stop")
                .danger()
                .on_click(cx.listener(|app, _, _, cx| app.interrupt(cx)))
        } else {
            Button::new("send")
                .label("Send")
                .primary()
                .disabled(!self.connected() || view.status != ThreadStatus::Idle)
                .on_click(cx.listener(|app, _, window, cx| app.send(window, cx)))
        };
        let live = self.connected();
        // Fixed-width cells in one left-aligned row, all the same (small) height.
        let cell = |w: f32, select: Select<_>| div().flex_none().w(px(w)).child(select.small());
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(16.))
            .bg(pal.card)
            .border_1()
            .border_color(pal.border)
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .child(Textarea::new(&self.input).disabled(!live)),
                    )
                    .child(action),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_start()
                    .gap(px(6.))
                    .child(cell(
                        104.,
                        Select::new(&self.host_sel).disabled(!live || view.started),
                    ))
                    .child(cell(
                        140.,
                        Select::new(&self.project_sel).disabled(!live || !view.draft),
                    ))
                    .child(cell(
                        124.,
                        Select::new(&self.harness_sel).disabled(!live || working),
                    ))
                    .child(cell(190., Select::new(&self.model_sel).disabled(!live)))
                    .child(cell(124., Select::new(&self.mode_sel).disabled(!live))),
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
                d.model = None;
                self.last_provider = provider;
                self.last_model = None;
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

    /// Open an empty draft composer; the thread is created when the first message is sent.
    pub(crate) fn start_draft(
        &mut self,
        project_id: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = None;
        self.tl = Default::default();
        self.draft = Some(Draft {
            project_id,
            provider: self.last_provider,
            model: self.last_model.clone(),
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
            self.start_draft(p, window, cx);
        }
    }
}
