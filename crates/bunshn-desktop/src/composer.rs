//! Composer: textarea, send/stop, and one row of selects: host, project, harness, model and
//! permission mode, plus the harness agent when the harness offers agents. A draft (a new thread that does not exist yet) can change all of them;
//! an existing thread locks host and project, and keeps the rest editable.

use std::rc::Rc;

use bunshn_client::choices::{
    DEFAULT_MODEL, MODES, mode_label, mode_name, mode_named, mode_note, model_list,
};
use bunshn_protocol::{
    AgentInfo, ModelInfo, PermissionMode, Project, ProjectId, Provider, Request, Response,
    RunsWith, ThreadStatus,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    input::Textarea,
    menu::{DropdownMenu as _, PopupMenuItem},
    select::{Select, SelectItem},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::branchmenu::Place;
use crate::keymap::{Cmd, with_hint};
use crate::msgbox::Seat;
use crate::{BunshnApp, Draft, settings::NewOpens, sidebar::icon};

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

/// Harnesses that report agents (ACP session modes, Claude's `initialize` agents).
fn has_agents(p: Provider) -> bool {
    matches!(
        p,
        Provider::OpenCode | Provider::Grok | Provider::ClaudeCode
    )
}
pub const ADD_HOST: &str = "Add computer…";

pub fn model_label(model: &Option<String>) -> &str {
    model.as_deref().unwrap_or(DEFAULT_MODEL)
}

type PickFn = dyn Fn(&mut BunshnApp, &str, &mut Window, &mut Context<BunshnApp>);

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

impl CView {
    /// The first message of a draft is on its way.
    pub fn starting(&self) -> bool {
        self.draft && self.started
    }
}

impl BunshnApp {
    /// The agents of a box's thread, if its harness has some and they are listed.
    pub(crate) fn thread_agents(&self, seat: &Seat) -> Option<&Agents> {
        let t = self.seat_thread(seat)?;
        self.agents
            .get(&t.id)
            .filter(|a| a.provider == t.provider && !a.list.is_empty())
    }

    /// The agent select's label: the picked agent, else the one the session runs.
    pub(crate) fn agent_label(&self, seat: &Seat) -> Option<String> {
        let a = self.thread_agents(seat)?;
        let t = self.seat_thread(seat)?;
        let id = t.agent.as_ref().or(a.current.as_ref());
        Some(
            match id.and_then(|id| a.list.iter().find(|x| &x.id == id)) {
                Some(x) if x.subagent => format!("@{}", x.name),
                Some(x) => x.name.clone(),
                None => id.cloned().unwrap_or_else(|| "Agent".to_owned()),
            },
        )
    }

    /// Fill the agent select for a box's thread, asking the server for the list once per
    /// thread and harness (it starts the harness session if needed).
    pub(crate) fn sync_agents(&mut self, seat: &Seat, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.seat_thread(seat).cloned() else {
            return;
        };
        if !has_agents(t.provider) {
            return;
        }
        let fresh = self
            .agents
            .get(&t.id)
            .is_some_and(|a| a.provider == t.provider);
        if !fresh && !self.agents_loading.contains(&t.id) && self.connected() {
            self.agents_loading.insert(t.id.clone());
            let (id, provider) = (t.id.clone(), t.provider);
            let seat = seat.clone();
            self.request_in(
                Request::ListAgents {
                    thread_id: t.id.clone(),
                },
                window,
                cx,
                move |app, reply, window, cx| {
                    app.agents_loading.remove(&id);
                    if let Some(Ok(Response::Agents { agents, current })) = reply {
                        app.agents.insert(
                            id,
                            Agents {
                                provider,
                                list: agents,
                                current,
                            },
                        );
                        app.sync_agents(&seat, window, cx);
                        cx.notify();
                    }
                },
            );
        }
    }

    /// Model choices as `(label, model id)`: the harness's own list for a live thread when it
    /// has one, else the built-in list. The first entry is the harness default (`None`).
    pub(crate) fn model_choices(&self, view: &CView, seat: &Seat) -> Vec<(String, Option<String>)> {
        let listed = self
            .seat_thread(seat)
            .filter(|_| !view.draft)
            .and_then(|t| self.models.get(&t.id).filter(|m| m.provider == t.provider))
            .filter(|m| !m.list.is_empty());
        let env = self.env_of_project(&view.project_id);
        match listed {
            // Its project's own config can add models.
            Some(m) => model_list(
                view.provider,
                Some(&m.list),
                env.default_label(view.provider),
            ),
            None => self.models_of(view.provider, env),
        }
    }

    /// The label of the view's model: its listed label, else the id.
    pub(crate) fn model_display(&self, view: &CView, seat: &Seat) -> String {
        self.model_choices(view, seat)
            .into_iter()
            .find(|(_, id)| *id == view.model)
            .map(|(l, _)| l)
            .unwrap_or_else(|| model_label(&view.model).to_owned())
    }

    /// Ask the server for the models of a box's thread once per thread and harness.
    pub(crate) fn sync_models(&mut self, seat: &Seat, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.seat_thread(seat).cloned() else {
            return;
        };
        if self
            .models
            .get(&t.id)
            .is_some_and(|m| m.provider == t.provider)
            || self.models_loading.contains(&t.id)
            || !self.connected()
        {
            return;
        }
        self.models_loading.insert(t.id.clone());
        let (id, provider) = (t.id.clone(), t.provider);
        self.request_in(
            Request::ListModels { thread_id: t.id },
            window,
            cx,
            move |app, reply, window, cx| {
                app.models_loading.remove(&id);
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
    pub(crate) fn pick_agent(&mut self, seat: &Seat, name: &str, cx: &mut Context<Self>) {
        let Some(t) = self.seat_thread(seat) else {
            return;
        };
        let Some(id) = self
            .thread_agents(seat)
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
        self.fire(req, cx);
    }

    /// What the main box edits.
    pub(crate) fn cview(&self) -> Option<CView> {
        self.cview_of(&Seat::Main)
    }

    /// The box of `seat`, `width` px wide with its margins. A panel's has no environment, project,
    /// worktree and branch row, goal, takeover card, reading aloud, stash card or suggestion.
    pub(crate) fn render_composer(
        &self,
        view: &CView,
        seat: &Seat,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(b) = self.msg_box(seat) else {
            return div().into_any_element();
        };
        let main = *seat == Seat::Main;
        let pal = crate::theme::palette(cx);
        let working = view.status == ThreadStatus::Working;
        let live = self.connected();
        let busy = view.status != ThreadStatus::Idle;
        let to = self.seat_to(seat);
        // Without a connection a message can still be written, to a server that takes it later.
        let can = live || to.as_ref().is_some_and(|to| self.keeps_messages(to));
        let uploading = to.as_ref().is_some_and(|to| self.upload_blocks(to));
        let action = if working {
            Button::new("stop")
                .primary()
                .icon(icon("square"))
                .rounded(px(10.))
                .tooltip(with_hint("Stop", Cmd::Stop, cx))
                .disabled(view.draft)
                .on_click(cx.listener({
                    let seat = seat.clone();
                    move |app, _, _, cx| app.interrupt(&seat, cx)
                }))
        } else {
            Button::new("send")
                .primary()
                .icon(icon("arrow-up"))
                .rounded(px(999.))
                .disabled(!can || busy || uploading || view.starting())
                .on_click(cx.listener({
                    let seat = seat.clone();
                    move |app, _, window, cx| app.send_from(&seat, false, window, cx)
                }))
        };
        // While a turn runs: what Enter does with a message.
        let off = !can || uploading;
        let queue = (busy && !view.draft)
            .then(|| self.render_busy_send(seat, off, cx))
            .flatten();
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
        // Harness, model, effort and agent share one picker button.
        let pick_w = (fit(&self.pick_label(view, seat)) + 8.).min(360.);
        // Icon-only menus when the labelled selects would not fit in the composer card.
        let host_name = self.current_env().cfg.name.clone();
        // Environment and project are fixed once the thread exists: the header names the project.
        let show_host = main && !view.started;
        let show_project = main && view.draft && !view.started;
        let [ring_w, name_w, bar_w] = self.marks_width(view, seat);
        let needed = ring_w
            + if show_host { fit(&host_name) } else { 0. }
            + if show_project { fit(project) } else { 0. }
            + pick_w
            + fit(mode_name(view.provider, view.mode))
            + if queue.is_some() { 188. } else { 100. };
        let card = width - 24.;
        // Where it is narrow the ring's name goes first, then the context bar; the ring stays.
        let compact = crate::layout::composer_compact(width) || needed > card;
        let used = if compact {
            let menus = [true, show_host, show_project, true];
            let menus = menus.iter().filter(|m| **m).count() as f32 * 30.;
            menus + pick_w.min((card - 260.).max(120.)) + 110. + ring_w
        } else {
            needed
        };
        let show_bar = used + bar_w <= card;
        // The widths above are generous; without this the name would go while there is room for it.
        let show_name = show_bar && used + bar_w + name_w <= card + 40.;
        let new_worktree = self.new_worktree();
        let ws_label = self.ws_label();
        let can_ws = self.can_new_worktree() || self.can_move();
        let thread = self.selected_thread();
        let branch = match (&self.draft, thread) {
            (_, Some(t)) => self.branch_of(t),
            (Some(_), None) => self.current_git().and_then(|g| g.branch.clone()),
            _ => None,
        };
        let pick_project: Rc<PickFn> = Rc::new(|a, l, window, cx| a.set_project(l, window, cx));
        let provider = view.provider;
        let pick_mode: Rc<PickFn> = Rc::new({
            let seat = seat.clone();
            move |a, l, _, cx| {
                if let Some(m) = mode_named(provider, l) {
                    a.set_options(&seat, None, Some(m), cx);
                }
            }
        });
        let footer = if compact {
            // Icon-only buttons with tooltips; each opens a menu of the same choices.
            let env_id = self.env_of_project(&view.project_id).cfg.id.clone();
            // As in the labelled select: not a computer that is off and has a part of this.
            let off = |e: &&crate::env::Env| {
                !e.connected()
                    && self.joined.is_joined(&view.project_id)
                    && self.member_on(&view.project_id, &e.cfg.id).is_some()
            };
            let host_items: Vec<(String, bool)> = self
                .envs
                .iter()
                .filter(|e| e.cfg.id == env_id || !off(e))
                .map(|e| (e.cfg.name.clone(), e.cfg.id == env_id))
                .chain([(ADD_HOST.to_owned(), false)])
                .collect();
            let project_items: Vec<(String, bool)> = self
                .projects_on(&env_id)
                .iter()
                .map(|p| (p.name.clone(), p.id == view.project_id))
                .collect();
            let pick_host: Rc<PickFn> = Rc::new(|a, l, window, cx| a.set_host(l, window, cx));
            let mode_items: Vec<(String, bool)> = MODES
                .iter()
                .map(|(_, m)| (mode_name(provider, *m).to_owned(), *m == view.mode))
                .collect();
            div()
                .flex()
                .items_center()
                .gap(px(2.))
                .ml(px(-8.))
                .child(self.attach_button(seat, can, cx))
                .when(show_host, |d| {
                    d.child(self.compact_menu(
                        "c-host",
                        "monitor",
                        format!("Computer: {host_name}"),
                        host_items,
                        !view.draft,
                        pick_host,
                        cx,
                    ))
                })
                .when(show_project, |d| {
                    d.child(self.compact_menu(
                        "c-project",
                        "folder",
                        format!("Project: {project}"),
                        project_items,
                        !live,
                        pick_project,
                        cx,
                    ))
                })
                // The picker keeps its label: harness, model, effort and agent must stay readable.
                .child(self.render_model_pick(
                    view,
                    seat,
                    false,
                    (card - 260.).clamp(120., pick_w),
                    cx,
                ))
                .child(self.compact_menu(
                    "c-mode",
                    "shield-check",
                    match mode_note(view.provider, view.mode) {
                        Some(note) => format!("Permissions: {}. {note}", mode_label(view.mode)),
                        None => format!("Permissions: {}", mode_label(view.mode)),
                    },
                    mode_items,
                    !live || view.starting(),
                    pick_mode,
                    cx,
                ))
                .child(div().flex_1())
                .child(self.render_marks(view, seat, show_name, show_bar, cx))
                .child(self.render_dictate(seat, cx))
                .children(queue)
                .child(action)
        } else {
            div()
                .flex()
                .items_center()
                .gap(px(2.))
                .ml(px(-8.))
                .child(self.attach_button(seat, can, cx))
                .when(show_host, |d| {
                    d.child(ghost(
                        "monitor",
                        fit(&host_name),
                        200.,
                        Select::new(&self.host_sel),
                    ))
                })
                .when(show_project, |d| {
                    d.child(ghost(
                        "folder",
                        fit(project),
                        220.,
                        Select::new(&self.project_sel).disabled(!live),
                    ))
                })
                .child(self.render_model_pick(view, seat, false, pick_w, cx))
                .child(
                    ghost(
                        "shield-check",
                        fit(mode_name(view.provider, view.mode)),
                        200.,
                        Select::new(&b.mode_sel).disabled(!live || view.starting()),
                    )
                    .id("mode-select")
                    .when_some(mode_note(view.provider, view.mode), |d, note| {
                        d.tooltip(crate::panel::tip(note.to_owned()))
                    }),
                )
                .child(div().flex_1())
                .child(self.render_marks(view, seat, show_name, show_bar, cx))
                .child(self.render_dictate(seat, cx))
                .children(queue)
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
                if view.worktree || new_worktree {
                    "folder-git-2"
                } else if ws_label == crate::picker::NO_FOLDER {
                    "folder"
                } else {
                    "laptop"
                },
                fit(ws_label),
                200.,
                Select::new(&self.ws_sel).disabled(!live || !can_ws),
            ))
            .when(new_worktree, |d| {
                d.child(div().px(px(4.)).child("from")).child(ghost(
                    "git-branch",
                    fit(&base).min(300.),
                    300.,
                    Select::new(&self.base_sel).disabled(!live || !can_ws),
                ))
            })
            .when_some(branch.filter(|_| !new_worktree), |d, b| {
                d.child(self.render_branch_label(Place::Composer, "git-branch", b, cx))
            });
        let card = div()
            .relative()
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
            .children(self.render_complete(seat, cx))
            .children(to.as_ref().and_then(|to| self.render_chips(to, cx)))
            .children(to.as_ref().and_then(|to| self.render_comments(to, cx)))
            .child(
                div()
                    .relative()
                    .child(
                        self.paste_area(to.clone(), Textarea::new(&b.input), cx)
                            .appearance(false)
                            .bordered(false)
                            .disabled(!can),
                    )
                    .children(main.then(|| self.render_suggestion(&pal, cx)).flatten()),
            )
            .when(!b.slim, |d| d.child(footer));
        let card = self.drop_area(to, card, cx);
        let queued = self.seat_thread(seat).filter(|_| !view.draft);
        let queued = queued.and_then(|t| self.render_queued(&t.id, cx));
        let own = main.then_some(view);
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(own.and_then(|v| self.render_stash_card(cx).filter(|_| !v.draft)))
            .children(queued)
            .children(own.and_then(|_| self.render_goal(cx)))
            .children(own.and_then(|v| (!v.draft).then(|| self.render_takeover(cx)).flatten()))
            .children(own.and_then(|_| self.render_aloud(cx)))
            .children(self.render_no_connection(seat, cx))
            .child(self.complete_keys(seat, card, cx))
            // Without a project there is no checkout to choose.
            .children(own.and_then(|v| self.project(&v.project_id).map(|_| ws_row)))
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
                    m.item(PopupMenuItem::new(label.clone()).checked(*on).on_click(
                        move |_, window, cx| {
                            app.update(cx, |a, cx| pick(a, &name, window, cx));
                        },
                    ))
                })
            })
            .into_any_element()
    }

    pub(crate) fn interrupt(&mut self, seat: &Seat, cx: &mut Context<Self>) {
        let Some(thread_id) = self.seat_thread(seat).map(|t| t.id.clone()) else {
            return;
        };
        self.fire(Request::Interrupt { thread_id }, cx);
    }

    pub(crate) fn set_options(
        &mut self,
        seat: &Seat,
        model: Option<Option<String>>,
        mode: Option<PermissionMode>,
        cx: &mut Context<Self>,
    ) {
        if *seat == Seat::Main
            && let Some(d) = &mut self.draft
        {
            if let Some(m) = model {
                d.model = m;
            }
            if let Some(m) = mode {
                d.mode = m;
            }
            cx.notify();
            return;
        }
        let Some(thread) = self.seat_thread(seat) else {
            return;
        };
        let req = Request::SetThreadOptions {
            thread_id: thread.id.clone(),
            model: model.unwrap_or_else(|| thread.model.clone()),
            permission_mode: mode.unwrap_or(thread.permission_mode),
        };
        self.fire(req, cx);
    }

    /// Change the harness: of the draft, or of the thread from its next turn on.
    pub(crate) fn set_harness(
        &mut self,
        seat: &Seat,
        provider: Provider,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if *seat == Seat::Main
            && let Some(d) = &mut self.draft
        {
            if d.provider != provider {
                let mine = self.user_runs(provider);
                if let Some(d) = &mut self.draft {
                    (d.provider, d.model, d.effort, d.extra) =
                        (provider, mine.model, mine.effort, mine.extra);
                }
                self.keep_extra();
                self.last_provider = provider;
                self.sync_selects(window, cx);
                cx.notify();
            }
            return;
        }
        let Some(thread) = self.seat_thread(seat) else {
            return;
        };
        if thread.provider == provider {
            return;
        }
        self.switch_thread(thread.id.clone(), provider, None, cx);
    }

    pub(crate) fn set_project(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        // Names can repeat across environments; the current one's are on offer.
        let env = &self.current_env().cfg.id;
        let named = |p: &&Project| p.name == name && self.project_env.get(&p.id) == Some(env);
        if let Some(p) = self.projects.iter().find(named) {
            self.move_draft(p.id.clone(), window, cx);
        }
    }

    /// The draft, with what is typed, is for another project.
    pub(crate) fn move_draft(
        &mut self,
        project_id: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(d) = &self.draft else {
            return;
        };
        if self.kept_only(&project_id) {
            self.say_off(&project_id, window, cx);
            return self.sync_selects(window, cx);
        }
        // What was not changed follows the project.
        let was = RunsWith {
            provider: d.provider,
            model: d.model.clone(),
            effort: d.effort,
            extra: d.extra,
        };
        let fresh = (was == self.fresh_runs(&d.project_id)).then(|| self.fresh_runs(&project_id));
        let Some(d) = &mut self.draft else {
            return;
        };
        if let Some(r) = fresh {
            (d.provider, d.model, d.effort, d.extra) = (r.provider, r.model, r.effort, r.extra);
        }
        (d.project_id, d.child) = (project_id, None);
        let to = d.to();
        // Another computer's agents, before there is a thread.
        self.ready_look(false, cx);
        self.fetch_git(cx);
        // Its repository has other branches.
        self.set_new_worktree(self.ws.new_worktree, window, cx);
        self.readdress(to, window, cx);
        self.keep_extra();
    }

    /// Providers the composer offers: enabled in Settings, plus `keep` (a thread's current one).
    pub(crate) fn enabled_providers(
        &self,
        keep: Option<Provider>,
    ) -> Vec<(&'static str, Provider)> {
        crate::providers::HARNESSES
            .iter()
            .filter(|h| Some(h.provider) == keep || self.settings.harness_enabled(h.key))
            .map(|h| (h.name, h.provider))
            .collect()
    }

    /// "New thread" in a project: its default thread or a fresh draft, per Settings.
    pub(crate) fn new_thread(
        &mut self,
        project_id: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.kept_only(&project_id) {
            return self.say_off(&project_id, window, cx);
        }
        self.view = crate::View::Chat;
        // A maximised tool panel would hide what opens.
        self.turn_to_chat();
        if let Some(t) = self
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .filter(|_| self.settings.new_opens(&project_id.0) == NewOpens::Default)
            .and_then(|p| p.main_thread().cloned())
        {
            self.select(t, window, cx);
            self.input.update(cx, |i, cx| i.focus(window, cx));
            return;
        }
        self.start_draft(project_id, window, cx);
    }

    /// Open the draft of a project's new thread.
    pub(crate) fn start_draft(
        &mut self,
        project_id: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let runs = self.fresh_runs(&project_id);
        let draft = Draft {
            project_id,
            provider: runs.provider,
            model: runs.model,
            mode: PermissionMode::Default,
            effort: runs.effort,
            extra: runs.extra,
            child: None,
        };
        self.open_draft(draft, window, cx);
    }

    /// Open the message box of a new thread: as it was left if something is typed in it, else with
    /// these settings. The thread is made when its first message is sent. False while the open
    /// thread must stay.
    pub(crate) fn open_draft(
        &mut self,
        draft: Draft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.fault_leave(cx);
        let Some(typed) = self.write_to(draft.to(), window, cx) else {
            return false;
        };
        self.view = crate::View::Chat;
        self.leave_thread(None, cx);
        self.selected = None;
        self.draft = Some(draft);
        self.tl = Default::default();
        self.loading = false;
        self.turns.clear();
        self.diagrams.clear(cx);
        self.ws = Default::default();
        self.put_setup(&typed, window, cx);
        self.keep_extra();
        self.fetch_git(cx);
        self.input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
        true
    }

    /// Ctrl+N: a draft in the current project.
    pub(crate) fn new_draft_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A draft stays on its computer; a new one starts where the project's work last did.
        let project = self
            .draft
            .as_ref()
            .map(|d| d.project_id.clone())
            .or_else(|| {
                let of = self.selected_thread().map(|t| &t.project_id);
                of.or_else(|| self.projects.first().map(|p| &p.id))
                    .map(|p| self.preferred(p))
            });
        if let Some(p) = project {
            self.new_thread(p, window, cx);
        }
    }
}
