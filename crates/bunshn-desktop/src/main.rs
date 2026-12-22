// No console window when started from Explorer (release builds; debug keeps stderr).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod activity;
mod automations;
mod cards;
mod children;
mod chrome;
mod codemap;
mod complete;
mod composer;
mod context;
mod delete;
mod diagram;
mod dictate;
mod diff;
mod env;
mod files;
mod forge;
mod git;
mod html;
mod image_gallery;
mod keymap;
mod layout;
mod linked_image;
mod modelpick;
mod net;
mod notify;
mod overview;
mod pairphone;
mod palette;
mod panel;
mod picker;
mod prefs;
mod preview;
mod providers;
mod remote;
mod settings;
mod shell;
mod sidebar;
mod subthread;
mod terminal;
mod theme;
mod timeline;
#[cfg(windows)]
mod tray;
mod zoom;

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use async_channel::Sender;
use bunshn_protocol::{
    ApprovalDecision, EphemeralEvent, Event, GitStatus, PermissionMode, Project, ProjectId,
    Provider, Request, Response, Snapshot, Thread, ThreadId, ThreadStatus, TurnInfo, Usage,
};
use composer::{To, Unsent};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::{
    ActiveTheme as _, IndexPath, ThemeMode,
    input::{InputEvent, InputState, TextareaState},
    resizable::{ResizablePanelEvent, ResizableState, h_resizable, resizable_panel},
    searchable_list::SearchableVec,
    select::{SelectEvent, SelectState},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use keymap::Cmd as Key;
use net::{NetEvent, Reply, Status};
use settings::{Group, Settings, ThemeChoice};
use sidebar::Filter;
use timeline::TimelineState;

/// Range the user may drag the tool panel in.
const PANEL_MIN: f32 = 360.;
const PANEL_MAX: f32 = 1200.;
/// Narrower than this, the panel's tabs show icons only.
const PANEL_LABELS: f32 = 560.;
/// Messages per timeline page: the newest on open, older ones on "Load earlier messages".
const TIMELINE_PAGE: u32 = 200;

type Choice = SelectState<SearchableVec<composer::Opt>>;

/// What fills the window: the thread view, the settings screen or the Overview.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum View {
    Chat,
    Settings,
    Overview,
}

/// A new thread that exists only in the composer until its first message is sent.
struct Draft {
    project_id: ProjectId,
    provider: Provider,
    model: Option<String>,
    mode: PermissionMode,
    effort: Option<bunshn_protocol::Effort>,
    /// Set when the draft becomes a child of another thread.
    child: Option<children::ChildOf>,
}

struct BunshnApp {
    /// Local first, then the remote ones in `settings.environments` order.
    envs: Vec<env::Env>,
    /// Which environment each project lives in.
    project_env: HashMap<ProjectId, env::EnvId>,
    /// Where each environment's network loop sends its updates.
    net_tx: Sender<(env::EnvId, NetEvent)>,
    /// Environment that "Add project" adds to.
    add_env: env::EnvId,
    projects: Vec<Project>,
    threads: Vec<Thread>,
    /// Automations of every connected environment.
    automations: Vec<bunshn_protocol::Automation>,
    /// Prompts waiting for each thread's running turn to end, oldest first.
    queued: HashMap<ThreadId, Vec<bunshn_protocol::QueuedPrompt>>,
    auto_form: Option<automations::AutoForm>,
    selected: Option<ThreadId>,
    tl: TimelineState,
    kids: subthread::Kids,
    usage: HashMap<ThreadId, Usage>,
    /// History fetch in flight; live events for the thread are covered by its response.
    loading: bool,
    error: Option<String>,
    input: Entity<TextareaState>,
    unsent: Unsent,
    host_sel: Entity<Choice>,
    project_sel: Entity<Choice>,
    mode_sel: Entity<Choice>,
    /// The harness, model, effort and agent picker.
    pick: modelpick::PickState,
    /// Agents per thread from `ListAgents`, with the harness they were listed for.
    agents: HashMap<ThreadId, composer::Agents>,
    agents_loading: Option<ThreadId>,
    /// Models per thread from `ListModels`.
    models: HashMap<ThreadId, composer::Models>,
    models_loading: Option<ThreadId>,
    /// Composer completions per project and harness (`ListCommands`).
    cmds: HashMap<(ProjectId, &'static str), Vec<bunshn_protocol::CommandInfo>>,
    cmds_loading: HashSet<(ProjectId, &'static str)>,
    /// The `/`, `$` or `@` word being completed in the composer.
    complete: Option<complete::Complete>,
    complete_scroll: ScrollHandle,
    draft: Option<Draft>,
    last_provider: Provider,
    last_model: Option<String>,
    settings: Settings,
    data_dir: PathBuf,
    /// A failed `desktop.json` write waiting to be shown, and whether this failure run was shown.
    settings_err: std::cell::Cell<Option<String>>,
    settings_err_shown: std::cell::Cell<bool>,
    /// OS notifications waiting out the coalescing gap.
    notes: notify::Coalescer,
    pair_phone: pairphone::PairPhone,
    collapsed: HashSet<ThreadId>,
    collapsed_projects: HashSet<ProjectId>,
    filter: Filter,
    group_sel: Entity<Choice>,
    search: Entity<InputState>,
    searching: bool,
    /// The sidebar also lists archived threads.
    show_archived: bool,
    /// The chat list and the rows it was last given (`timeline.rs`).
    tl_list: ListState,
    tl_rows: Vec<timeline::TlRow>,
    view: View,
    overview: overview::OverviewState,
    page: prefs::Page,
    palette: Option<palette::PaletteUi>,
    prefs: prefs::PrefSelects,
    /// Project shown in Settings > "New thread opens".
    opens_project: Option<ProjectId>,
    /// Keeps keyboard focus inside the window so shortcuts always reach the root.
    focus: FocusHandle,
    /// Taken by a click in the timeline or the tool panel: Esc denies only from the chat.
    chat_focus: FocusHandle,
    panel_focus: FocusHandle,
    renaming: bool,
    focus_rename: bool,
    rename_input: Entity<InputState>,
    /// Token and cost totals of the turns seen this session, with the turn count.
    usage_sum: HashMap<ThreadId, (Usage, usize)>,
    /// Turns of the selected thread, oldest first.
    turns: Vec<TurnInfo>,
    diff: diff::DiffPanel,
    files: files::FilesState,
    code: codemap::CodeState,
    turn_sel: Entity<Choice>,
    /// Changed files of the last turn, for the details panel.
    latest: Option<diff::Latest>,
    /// The turn the Activity tab is narrowed to; `None` covers the whole thread.
    activity_turn: Option<usize>,
    /// What the selected thread's sub-threads did, for the Activity tab's totals.
    activity_subs: HashMap<ThreadId, activity::SubAct>,
    /// Git status by thread, from `GetGitStatus` and `GitStatusChanged`.
    git: HashMap<ThreadId, GitStatus>,
    /// The composer's workspace choice (new worktree and its base) for the thread to start.
    ws: git::WsDraft,
    /// Branches for the base picker.
    branches: Vec<String>,
    ws_sel: Entity<Choice>,
    base_sel: Entity<Choice>,
    /// Resizable shell panels, kept to read the sidebar width.
    /// Panel sizes per layout (sidebar shown x dock), so each layout keeps its own sizes.
    /// The resizable group does not apply `visible` changes reliably, so a layout only ever
    /// holds the panels it shows.
    shells: HashMap<String, Entity<ResizableState>>,
    shell_key: String,
    /// Estimated width of the chat column from the last render.
    chat_w: f32,
    /// Mermaid diagrams rendered for the timeline.
    diagrams: diagram::Cache,
    /// A diagram maximised over the window.
    viewer: Option<diagram::Viewer>,
    /// The webview that snapshots HTML fences, open only while drawing.
    html: html::Host,
    /// The content open in the Preview tab.
    preview: Option<preview::Preview>,
    linked_images: Entity<linked_image::Cache>,
    /// The Preview tab's last bounds sent to the webview.
    preview_rect: std::rc::Rc<std::cell::Cell<Option<html::PreviewRect>>>,
    /// Terminals seen this session, by thread.
    terms: HashMap<ThreadId, terminal::TermView>,
    /// The terminal drawer is shown (for whichever thread is selected).
    term_open: bool,
    term_focus: FocusHandle,
    /// Where the terminal body was laid out last frame, to size the shell.
    term_bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    /// Dragging the drawer's top edge: (pointer y, height) at the start.
    term_drag: Option<(f32, f32)>,
    /// Terminal output redraws are spaced out (see `terminal::TERM_FRAME`).
    term_drawn: std::time::Instant,
    term_redraw_pending: bool,
    /// Microphone dictation into the composer.
    dictation: dictate::Dictation,
}

fn choice(
    items: Vec<composer::Opt>,
    window: &mut Window,
    cx: &mut Context<BunshnApp>,
) -> Entity<Choice> {
    cx.new(|cx| {
        SelectState::new(
            SearchableVec::new(items),
            Some(IndexPath::default()),
            window,
            cx,
        )
    })
}

fn opts<'a>(labels: impl IntoIterator<Item = &'a str>) -> Vec<composer::Opt> {
    labels.into_iter().map(composer::Opt::new).collect()
}

impl BunshnApp {
    fn new(
        net_tx: Sender<(env::EnvId, NetEvent)>,
        data_dir: PathBuf,
        settings: Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let linked_images = cx.new(|_| linked_image::Cache::default());
        cx.observe(&linked_images, |_, _, cx| cx.notify()).detach();
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .placeholder("Ask anything, / for commands, @ for agents, $ for skills")
                .submit_on_enter(true)
        });
        cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::Change = ev {
                this.complete_typed(cx);
            }
            if let InputEvent::PressEnter { shift: false, .. } = ev {
                // With an approval pending, Enter allows it (submits a question's answers), or
                // denies it with the typed reply.
                let pending = this
                    .tl
                    .pending_approval()
                    .map(|a| (a.id.clone(), !a.questions.is_empty()));
                let typed = this.input.read(cx).value().trim().to_owned();
                let pending = match pending {
                    Some((id, true)) if typed.is_empty() => {
                        this.submit_question(id, cx);
                        return;
                    }
                    p => p.map(|(id, _)| id),
                };
                match pending {
                    Some(id) if typed.is_empty() => {
                        this.answer(id, ApprovalDecision::AllowOnce, None, cx);
                    }
                    Some(id) => {
                        this.answer(id, ApprovalDecision::Deny, Some(typed), cx);
                        this.input.update(cx, |i, cx| i.set_value("", window, cx));
                    }
                    None => this.send(window, cx),
                }
            }
        })
        .detach();
        let host_sel = choice(opts(["Local", composer::ADD_HOST]), window, cx);
        cx.subscribe_in(
            &host_sel,
            window,
            |this, _, ev: &SelectEvent<_>, window, cx| {
                if let SelectEvent::Confirm(Some(v)) = ev {
                    this.set_host(v.as_ref(), window, cx);
                }
            },
        )
        .detach();
        let project_sel = choice(opts([]), window, cx);
        let mode_sel = choice(opts(composer::MODES.map(|(l, _)| l)), window, cx);
        cx.subscribe_in(
            &project_sel,
            window,
            |this, _, ev: &SelectEvent<_>, _, cx| {
                if let SelectEvent::Confirm(Some(v)) = ev {
                    this.set_project(v.as_ref(), cx);
                }
            },
        )
        .detach();
        cx.subscribe_in(&mode_sel, window, |this, _, ev: &SelectEvent<_>, _, cx| {
            if let SelectEvent::Confirm(Some(v)) = ev
                && let Some((_, m)) = composer::MODES.iter().find(|(l, _)| *l == v.as_ref())
            {
                this.set_options(None, Some(*m), cx);
            }
        })
        .detach();
        let group_sel = choice(opts(Group::ALL.map(Group::label)), window, cx);
        group_sel.update(cx, |s, cx| {
            s.set_selected_value(&SharedString::from(settings.group.label()), window, cx)
        });
        cx.subscribe_in(
            &group_sel,
            window,
            |this, _, ev: &SelectEvent<_>, window, cx| {
                if let SelectEvent::Confirm(Some(v)) = ev
                    && let Some(g) = Group::ALL.iter().find(|g| g.label() == v.as_ref())
                {
                    // Keeps Settings > Default grouping in step.
                    this.set_group(*g, window, cx);
                }
            },
        )
        .detach();
        let turn_sel = choice(opts([]), window, cx);
        cx.subscribe_in(&turn_sel, window, |this, _, ev: &SelectEvent<_>, _, cx| {
            if let SelectEvent::Confirm(Some(v)) = ev {
                this.pick_turn(v.as_ref(), cx);
            }
        })
        .detach();
        let ws_sel = choice(opts([git::LOCAL]), window, cx);
        cx.subscribe_in(
            &ws_sel,
            window,
            |this, _, ev: &SelectEvent<_>, window, cx| {
                if let SelectEvent::Confirm(Some(v)) = ev {
                    this.set_new_worktree(v.as_ref() == git::NEW_WORKTREE, window, cx);
                }
            },
        )
        .detach();
        let base_sel = choice(opts([]), window, cx);
        cx.subscribe_in(&base_sel, window, |this, _, ev: &SelectEvent<_>, _, cx| {
            if let SelectEvent::Confirm(Some(v)) = ev {
                this.set_base(v.as_ref(), cx);
            }
        })
        .detach();
        let prefs = prefs::PrefSelects::new(window, cx, &settings);
        let rename_input = cx.new(|cx| InputState::new(window, cx).placeholder("Thread title"));
        cx.subscribe_in(
            &rename_input,
            window,
            |this, _, ev: &InputEvent, _, cx| match ev {
                InputEvent::PressEnter { .. } => this.commit_rename(cx),
                InputEvent::Blur => {
                    this.renaming = false;
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search threads"));
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        cx.observe_window_appearance(window, |this, _, cx| {
            if this.settings.theme == ThemeChoice::System {
                theme::apply(ThemeChoice::System, cx);
            }
        })
        .detach();
        // Re-render each second so "Working for Ns" and running durations tick.
        cx.spawn(async move |this, cx| {
            let mut tick = 0u64;
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                tick += 1;
                let alive = this.update(cx, |app, cx| {
                    let busy = |s| app.threads.iter().any(|t| t.status == s);
                    if app
                        .selected_thread()
                        .is_some_and(|t| t.status == ThreadStatus::Working)
                        // The Overview's "now" and running bars move slowly: every 10 s.
                        || (app.view == View::Overview
                            && tick.is_multiple_of(10)
                            && (busy(ThreadStatus::Working) || busy(ThreadStatus::NeedsYou)))
                    {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        theme::set_reduce_motion(settings.reduce_motion);
        let envs = std::iter::once(env::EnvConfig::local())
            .chain(settings.environments.iter().cloned())
            .map(|cfg| start_env(cfg, &data_dir, &net_tx, cx))
            .collect();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            view: View::Chat,
            overview: Default::default(),
            page: prefs::Page::Appearance,
            palette: None,
            prefs,
            opens_project: None,
            focus,
            renaming: false,
            focus_rename: false,
            rename_input,
            usage_sum: HashMap::new(),
            turns: Vec::new(),
            diff: diff::DiffPanel::new(),
            files: Default::default(),
            code: codemap::CodeState::new(window, cx),
            turn_sel,
            latest: None,
            activity_turn: None,
            activity_subs: HashMap::new(),
            git: HashMap::new(),
            ws: git::WsDraft::default(),
            branches: Vec::new(),
            ws_sel,
            base_sel,
            shells: HashMap::new(),
            shell_key: String::new(),
            chat_w: layout::MIN_CHAT,
            diagrams: Default::default(),
            viewer: None,
            html: Default::default(),
            preview: None,
            linked_images,
            preview_rect: Default::default(),
            terms: HashMap::new(),
            term_open: false,
            term_focus: cx.focus_handle(),
            chat_focus: cx.focus_handle(),
            panel_focus: cx.focus_handle(),
            term_bounds: Default::default(),
            term_drag: None,
            term_drawn: std::time::Instant::now(),
            term_redraw_pending: false,
            dictation: Default::default(),
            settings,
            data_dir,
            settings_err: Default::default(),
            settings_err_shown: Default::default(),
            notes: Default::default(),
            pair_phone: Default::default(),
            collapsed: HashSet::new(),
            collapsed_projects: HashSet::new(),
            filter: Filter::All,
            group_sel,
            search,
            searching: false,
            show_archived: false,
            envs,
            project_env: HashMap::new(),
            net_tx,
            add_env: env::LOCAL.to_owned(),
            projects: Vec::new(),
            automations: Vec::new(),
            queued: HashMap::new(),
            auto_form: None,
            threads: Vec::new(),
            selected: None,
            tl: TimelineState::default(),
            kids: subthread::Kids::default(),
            usage: HashMap::new(),
            loading: false,
            error: None,
            input,
            unsent: Unsent {
                to: To::New(None),
                texts: HashMap::new(),
            },
            host_sel,
            project_sel,
            pick: modelpick::PickState::new(window, cx),
            agents: HashMap::new(),
            agents_loading: None,
            models: HashMap::new(),
            models_loading: None,
            cmds: HashMap::new(),
            cmds_loading: HashSet::new(),
            complete: None,
            complete_scroll: ScrollHandle::new(),
            mode_sel,
            draft: None,
            last_provider: Provider::ClaudeCode,
            last_model: None,
            tl_list: {
                let list = ListState::new(0, ListAlignment::Top, px(600.));
                list.set_follow_mode(FollowMode::Tail);
                let app = cx.weak_entity();
                // Scrolling to the top loads the page before it.
                // `visible_range` is from before this scroll, so read the new top after it.
                list.set_scroll_handler(move |_, window, cx| {
                    let app = app.clone();
                    window.defer(cx, move |_, cx| {
                        app.update(cx, |app, cx| {
                            if app.tl_list.logical_scroll_top().item_ix == 0 {
                                app.load_earlier(cx);
                            }
                        })
                        .ok();
                    });
                });
                list
            },
            tl_rows: Vec::new(),
        }
    }

    /// Scroll to the newest content and follow it as it grows, until the user scrolls up.
    fn stick_bottom(&self) {
        self.tl_list.set_follow_mode(FollowMode::Tail);
    }

    /// The environment the chat view is in: the selected thread's or the draft's, else the
    /// one projects are added to.
    pub(crate) fn current_env(&self) -> &env::Env {
        let project = match (&self.draft, self.selected_thread()) {
            (Some(d), _) => Some(&d.project_id),
            (None, Some(t)) => Some(&t.project_id),
            _ => None,
        };
        let id = project
            .and_then(|p| self.project_env.get(p))
            .unwrap_or(&self.add_env);
        self.env(id).unwrap_or(&self.envs[0])
    }

    pub(crate) fn env(&self, id: &str) -> Option<&env::Env> {
        self.envs.iter().find(|e| e.cfg.id == id)
    }

    pub(crate) fn env_mut(&mut self, id: &str) -> Option<&mut env::Env> {
        self.envs.iter_mut().find(|e| e.cfg.id == id)
    }

    /// The environment a project lives in (Local while unknown).
    pub(crate) fn env_of_project(&self, p: &ProjectId) -> &env::Env {
        self.project_env
            .get(p)
            .and_then(|id| self.env(id))
            .unwrap_or(&self.envs[0])
    }

    pub(crate) fn status(&self) -> &Status {
        &self.current_env().status
    }

    fn connected(&self) -> bool {
        self.current_env().connected()
    }

    /// Route project and thread requests to their environment. Other requests use the current one.
    fn route(&self, req: &Request) -> &env::Env {
        let project = match req {
            Request::CreateThread { project_id, .. }
            | Request::RemoveProject { project_id }
            | Request::SetProjectSingleThread { project_id, .. } => Some(project_id.clone()),
            r => r
                .thread_id()
                .and_then(|id| self.threads.iter().find(|t| &t.id == id))
                .map(|t| t.project_id.clone()),
        };
        match project {
            Some(p) => self.env_of_project(&p),
            None => self.current_env(),
        }
    }

    fn selected_thread(&self) -> Option<&Thread> {
        let id = self.selected.as_ref()?;
        self.threads.iter().find(|t| &t.id == id)
    }

    /// Queue a request; returns the reply channel (`None` if the command queue is closed).
    fn dispatch(&self, req: Request) -> Option<async_channel::Receiver<Reply>> {
        self.route(&req).dispatch(req)
    }

    /// Ask one environment which harnesses it has.
    fn fetch_harnesses(&self, env_id: env::EnvId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.env(&env_id) else {
            return;
        };
        let Some(rx) = e.dispatch(Request::ListHarnesses) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Response::Harnesses(list))) = rx.recv().await {
                this.update_in(cx, |app, window, cx| {
                    if let Some(e) = app.env_mut(&env_id) {
                        e.harnesses = Some(list);
                        // Ask again after a reconnect: the server may have changed.
                        e.defaults.clear();
                    }
                    // The harness select marks what this environment lacks.
                    app.sync_selects(window, cx);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// With the global orchestrator on, make sure the Local server has it (it arrives as a
    /// `ThreadCreated` when new; the reply also adds it in case the event raced the snapshot).
    pub(crate) fn ensure_orchestrator(&self, cx: &mut Context<Self>) {
        if !self.settings.global_thread || !self.envs[0].connected() {
            return;
        }
        let Some(rx) = self.envs[0].dispatch(Request::Orchestrator) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Response::Thread(t))) = rx.recv().await {
                this.update(cx, |app, cx| {
                    upsert(&mut app.threads, t, |t| &t.id);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// The orchestrator thread, when it is shown.
    pub(crate) fn orchestrator(&self) -> Option<&Thread> {
        self.settings
            .global_thread
            .then(|| {
                self.threads
                    .iter()
                    .find(|t| t.projectless() && t.parent_id.is_none())
            })
            .flatten()
    }

    /// Archive or restore a thread and its children.
    pub(crate) fn archive(&mut self, id: ThreadId, archived: bool, cx: &mut Context<Self>) {
        self.fire(
            Request::ArchiveThread {
                thread_id: id,
                archived,
            },
            cx,
        );
    }

    pub(crate) fn pin(&mut self, id: ThreadId, pinned: bool, cx: &mut Context<Self>) {
        self.fire(
            Request::PinThread {
                thread_id: id,
                pinned,
            },
            cx,
        );
    }

    /// In one-main-thread mode a new thread is a sub-thread of the project's main thread.
    pub(crate) fn main_parent(&self, project: &ProjectId) -> Option<children::ChildOf> {
        self.projects
            .iter()
            .find(|p| &p.id == project && p.single_thread)
            .map(|p| children::ChildOf::Spawn(p.default_thread_id.clone()))
    }

    pub(crate) fn settle(&mut self, id: ThreadId, settled: bool, cx: &mut Context<Self>) {
        self.fire(
            Request::SettleThread {
                thread_id: id,
                settled,
            },
            cx,
        );
    }

    /// Tell one environment (or all) how long settled threads wait before they are archived.
    pub(crate) fn send_auto_archive(&self, only: Option<&env::EnvId>) {
        let days = self.settings.auto_archive_days;
        for e in self
            .envs
            .iter()
            .filter(|e| only.is_none_or(|id| &e.cfg.id == id))
        {
            e.dispatch(Request::SetAutoArchive { days });
        }
    }

    /// Queue a request; `done` runs on the UI thread with the reply (`None` if the connection dropped).
    fn request(
        &self,
        req: Request,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Option<Reply>, &mut Context<Self>) + 'static,
    ) {
        let Some(rx) = self.dispatch(req) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let reply = rx.recv().await.ok();
            this.update(cx, |app, cx| done(app, reply, cx)).ok();
        })
        .detach();
    }

    /// Like `request`, but `done` also gets the window.
    fn request_in(
        &self,
        req: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Option<Reply>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(rx) = self.dispatch(req) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let reply = rx.recv().await.ok();
            this.update_in(cx, |app, window, cx| done(app, reply, window, cx))
                .ok();
        })
        .detach();
    }

    pub(crate) fn select(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        self.write_to(To::Thread(id.clone()), window, cx);
        self.selected = Some(id);
        self.draft = None;
        self.tl = TimelineState::default();
        self.diagrams.clear(cx);
        self.turns.clear();
        self.activity_turn = None;
        self.activity_subs.clear();
        self.latest = None;
        self.diff.reset();
        self.ws = git::WsDraft::default();
        self.sync_selects(window, cx);
        self.load(cx);
        if self.term_open {
            self.ensure_terminal(cx);
        }
        self.fetch_turns(window, cx);
        self.activity_sync(cx);
        self.fetch_git(cx);
        self.files_sync(cx);
        self.code_sync(cx);
        cx.notify();
    }

    /// Show the composer's host, project, harness, model and permission mode in its selects.
    fn sync_selects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.cview() else {
            return;
        };
        let project = self
            .projects
            .iter()
            .find(|p| p.id == v.project_id)
            .map(|p| SharedString::from(p.name.clone()));
        // Only the projects of the thread's environment.
        let env = self.env_of_project(&v.project_id).cfg.id.clone();
        let names = opts(
            self.projects
                .iter()
                .filter(|p| self.project_env.get(&p.id) == Some(&env))
                .map(|p| p.name.as_str()),
        );
        self.project_sel.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(names), window, cx);
            if let Some(p) = &project {
                s.set_selected_value(p, window, cx);
            }
        });
        self.sync_models(window, cx);
        self.sync_agents(window, cx);
        // Warm the composer completions before the first `/`, `@` or `$`.
        self.fetch_commands(false, cx);
        let mode = SharedString::from(composer::mode_label(v.mode));
        self.mode_sel
            .update(cx, |s, cx| s.set_selected_value(&mode, window, cx));
        let host = SharedString::from(self.env_of_project(&v.project_id).cfg.name.clone());
        let hosts: Vec<composer::Opt> = self
            .envs
            .iter()
            .map(|e| composer::Opt {
                dot: e.connected(),
                ..composer::Opt::new(e.cfg.name.as_str())
            })
            .chain([composer::Opt::new(composer::ADD_HOST)])
            .collect();
        self.host_sel.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(hosts), window, cx);
            s.set_selected_value(&host, window, cx)
        });
        let ws_items = if self.can_new_worktree() {
            opts([git::LOCAL, git::NEW_WORKTREE])
        } else if v.worktree {
            opts([git::WORKTREE])
        } else {
            opts([git::LOCAL])
        };
        let ws_cur = SharedString::from(if self.ws.new_worktree {
            git::NEW_WORKTREE
        } else if v.worktree {
            git::WORKTREE
        } else {
            git::LOCAL
        });
        self.ws_sel.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(ws_items), window, cx);
            s.set_selected_value(&ws_cur, window, cx);
        });
        let base = self.base_label();
        let items = git::branch_opts(&self.branches, base.as_deref());
        self.base_sel.update(cx, |s, cx| {
            s.set_items(items, window, cx);
            if let Some(b) = base {
                s.set_selected_value(&SharedString::from(b), window, cx);
            }
        });
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        self.loading = true;
        self.kids.tl.clear();
        self.load_kids(cx);
        self.request(
            Request::GetTimelinePage {
                thread_id: id.clone(),
                before: None,
                limit: TIMELINE_PAGE,
            },
            cx,
            move |app, reply, cx| {
                if app.selected.as_ref() != Some(&id) {
                    return;
                }
                match reply {
                    Some(Ok(Response::TimelinePage {
                        timeline,
                        more,
                        users_before,
                    })) => app.tl = TimelineState::from_page(timeline, more, users_before),
                    Some(Ok(_)) => {}
                    Some(Err(e)) => app.error = Some(e),
                    // Connection dropped; the reconnect reloads.
                    None => return,
                }
                app.loading = false;
                app.stick_bottom();
                cx.notify();
            },
        );
    }

    /// Fetch the page before the oldest loaded message and put it on top.
    fn load_earlier(&mut self, cx: &mut Context<Self>) {
        let (Some(id), Some(before)) = (self.selected.clone(), self.tl.first_id) else {
            return;
        };
        if self.tl.fetching || !self.tl.more {
            return;
        }
        self.tl.fetching = true;
        self.request(
            Request::GetTimelinePage {
                thread_id: id.clone(),
                before: Some(before),
                limit: TIMELINE_PAGE,
            },
            cx,
            move |app, reply, cx| {
                // A reload or an earlier click may have moved the cursor since.
                if app.selected.as_ref() != Some(&id) || app.tl.first_id != Some(before) {
                    return;
                }
                app.tl.fetching = false;
                match reply {
                    Some(Ok(Response::TimelinePage {
                        timeline,
                        more,
                        users_before,
                    })) => {
                        // Keep the row at the top where it is ("Load earlier" stays on top, so
                        // keep the one under it).
                        let top = app.tl_list.logical_scroll_top();
                        let (keep, offset) = match app.tl_rows.get(top.item_ix) {
                            Some(r) if r.row == timeline::Row::LoadEarlier => {
                                (app.tl_rows.get(top.item_ix + 1).copied(), px(0.))
                            }
                            r => (r.copied(), top.offset_in_item),
                        };
                        app.tl.prepend(timeline, more, users_before);
                        let working = app
                            .selected_thread()
                            .is_some_and(|t| t.status == ThreadStatus::Working);
                        app.sync_timeline(working);
                        if let Some(ix) =
                            keep.and_then(|k| app.tl_rows.iter().position(|r| r.row == k.row))
                        {
                            app.tl_list.scroll_to(ListOffset {
                                item_ix: ix,
                                offset_in_item: offset,
                            });
                        }
                    }
                    Some(Ok(_)) | None => {}
                    Some(Err(e)) => app.error = Some(e),
                }
                cx.notify();
            },
        );
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_owned();
        if text.is_empty() || !self.connected() {
            return;
        }
        // A new worktree is created before the first prompt (`Some(base)`).
        let mut wt =
            (self.ws.new_worktree && self.can_new_worktree()).then(|| self.ws.base.clone());
        if let Some(d) = &self.draft {
            // Create the thread now, then send the first message into it.
            let req = draft_create(d, title_from_prompt(&text), &mut wt);
            let wanted = (d.provider, d.model.clone(), d.mode);
            let effort = d.effort;
            self.input.update(cx, |i, cx| i.set_value("", window, cx));
            self.request_in(req, window, cx, move |app, reply, window, cx| match reply {
                Some(Ok(Response::Thread(t))) => {
                    let id = t.id.clone();
                    let changes = draft_changes(&t, wanted, effort);
                    upsert(&mut app.threads, t, |t| &t.id);
                    // What was typed while it was being made is for this thread too.
                    if app.draft.is_some() {
                        app.unsent.to = To::Thread(id.clone());
                    }
                    app.select(id.clone(), window, cx);
                    app.run_steps(send_steps(changes, wt), id, text, window, cx);
                }
                other => {
                    app.on_reply(other, cx);
                    if failed(&Step::Create) == Next::Restore {
                        app.restore_prompt(None, &text, window, cx);
                    }
                }
            });
            return;
        }
        let Some(thread) = self.selected_thread() else {
            return;
        };
        let thread_id = thread.id.clone();
        self.input.update(cx, |i, cx| i.set_value("", window, cx));
        self.run_steps(send_steps(Vec::new(), wt), thread_id, text, window, cx);
    }

    /// Queue a request whose only interesting reply is an error.
    fn fire(&self, req: Request, cx: &mut Context<Self>) {
        self.request(req, cx, |app, reply, cx| app.on_reply(reply, cx));
    }

    fn on_reply(&mut self, reply: Option<Reply>, cx: &mut Context<Self>) {
        if let Some(Err(e)) = reply {
            self.error = Some(e);
            cx.notify();
        }
    }

    /// Run a send's steps in order (`send_steps`); after a failed step `failed` says whether
    /// the send carries on or the text goes back into the composer.
    fn run_steps(
        &mut self,
        mut steps: Vec<Step>,
        thread_id: ThreadId,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if steps.is_empty() {
            return;
        }
        let step = steps.remove(0);
        let req = match &step {
            Step::Create => unreachable!("create runs before the thread exists"),
            Step::Prompt => return self.send_prompt(thread_id, text, window, cx),
            Step::Change(req) => req.clone(),
            Step::Worktree(base) => Request::CreateWorktree {
                thread_id: thread_id.clone(),
                base: base.clone(),
            },
        };
        self.request_in(req, window, cx, move |app, reply, window, cx| {
            let ok = match (&step, reply) {
                (Step::Worktree(_), Some(Ok(Response::Thread(t)))) => {
                    upsert(&mut app.threads, t, |t| &t.id);
                    app.sync_selects(window, cx);
                    true
                }
                (Step::Worktree(_), Some(Err(e))) => {
                    window.push_notification(
                        gpui_kit::component::notification::Notification::error(format!(
                            "Could not create the worktree: {e}"
                        )),
                        cx,
                    );
                    false
                }
                (Step::Worktree(_), _) => false,
                (_, Some(Ok(_))) => true,
                (_, other) => {
                    app.on_reply(other, cx);
                    false
                }
            };
            match if ok { Next::Continue } else { failed(&step) } {
                Next::Continue => app.run_steps(steps, thread_id, text, window, cx),
                Next::Restore => app.restore_prompt(Some(&thread_id), &text, window, cx),
            }
        });
    }

    /// Send a prompt, or queue it while a turn runs; if that fails or the reply is lost, the
    /// text goes back into the composer.
    fn send_prompt(
        &mut self,
        thread_id: ThreadId,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let busy = self
            .threads
            .iter()
            .any(|t| t.id == thread_id && t.status != ThreadStatus::Idle);
        let req = prompt_request(busy, &thread_id, &text);
        let Some(rx) = self.dispatch(req) else {
            return self.restore_prompt(Some(&thread_id), &text, window, cx);
        };
        cx.spawn_in(window, async move |this, cx| {
            let reply = rx.recv().await.ok();
            this.update_in(cx, |app, window, cx| match reply {
                Some(Ok(_)) => {}
                other => {
                    app.on_reply(other, cx);
                    app.restore_prompt(Some(&thread_id), &text, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Put an unsent prompt for thread `to` (`None`: a draft) back into the box it came from: the
    /// composer, or a sub-thread's in the side panel. Anything typed since is kept. If the user has
    /// moved to another thread or draft, it waits for them there and a notification says so.
    fn restore_prompt(
        &mut self,
        to: Option<&ThreadId>,
        lost: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = match to {
            Some(id) if self.selected.as_ref() != Some(id) => self.kids.inputs.get(id),
            None if self.selected.is_some() || self.draft.is_none() => None,
            _ => Some(&self.input),
        };
        let Some(input) = input.cloned() else {
            let to = to.map_or(To::New(None), |id| To::Thread(id.clone()));
            let text = self.unsent.texts.entry(to).or_default();
            *text = restored_prompt(lost, text);
            window.push_notification(
                gpui_kit::component::notification::Notification::error(format!(
                    "Prompt not sent: {lost}"
                )),
                cx,
            );
            return;
        };
        let now = input.read(cx).value().to_string();
        let text = restored_prompt(lost, &now);
        if text != now {
            input.update(cx, |i, cx| i.set_value(text, window, cx));
        }
    }

    fn apply_ephemeral(&mut self, ev: EphemeralEvent, cx: &mut Context<Self>) {
        if let EphemeralEvent::ReasoningDelta {
            thread_id, text, ..
        } = &ev
        {
            if !self.loading && self.selected.as_ref() == Some(thread_id) {
                self.tl.reasoning(text);
                // Collapsed, the row only changes when it first appears.
                if self
                    .tl
                    .thinking
                    .last()
                    .is_some_and(|t| t.open || t.text == *text)
                {
                    cx.notify();
                }
            }
            return;
        }
        let EphemeralEvent::TextDelta {
            thread_id,
            message_id,
            text,
        } = ev
        else {
            return self.apply_terminal_event(ev, cx);
        };
        if !self.loading && self.selected.as_ref() == Some(&thread_id) {
            self.tl.delta(&message_id, &text);
            cx.notify();
        } else if self.kids.panel.as_ref() == Some(&thread_id)
            && let Some(kid) = self.kids.tl.get_mut(&thread_id)
        {
            kid.delta(&message_id, &text);
            self.sync_kid_list();
            if self.kid_beside(&thread_id) {
                cx.notify();
            }
        }
    }

    fn apply(
        &mut self,
        env_id: env::EnvId,
        ev: NetEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.env(&env_id).is_none() {
            // A removed environment's last words.
            return;
        }
        match ev {
            NetEvent::Version(v) => {
                if let Some(e) = self.env_mut(&env_id) {
                    e.version = Some(v);
                }
            }
            NetEvent::Token(new) => {
                // Both copies: the live environment and the one saved in `desktop.json`.
                let saved = self.settings.environments.iter_mut();
                let live = self.envs.iter_mut().map(|e| &mut e.cfg);
                for cfg in saved.chain(live).filter(|c| c.id == env_id) {
                    if let env::Kind::Quic { token, .. } = &mut cfg.kind {
                        token.clone_from(&new);
                    }
                }
                self.save_settings();
            }
            NetEvent::Status(s) => {
                if let Some(e) = self.env_mut(&env_id) {
                    e.status = s;
                }
                if self.env(&env_id).is_some_and(|e| e.connected()) {
                    self.fetch_harnesses(env_id.clone(), window, cx);
                    self.overview_queue(cx);
                    self.send_auto_archive(Some(&env_id));
                    if env_id == self.envs[0].cfg.id {
                        self.ensure_orchestrator(cx);
                    }
                }
                // The host select lists environments with their connection dots.
                self.sync_selects(window, cx);
                if self.connected() && self.current_env().cfg.id == env_id {
                    self.error = None;
                    self.load(cx);
                    self.fetch_turns(window, cx);
                    self.fetch_git(cx);
                    self.files_sync(cx);
                    self.code_sync(cx);
                    self.sync_agents(window, cx);
                    self.sync_models(window, cx);
                    // Output may have been missed while away: attach again for the scrollback.
                    if self.term_open
                        && let Some(id) = self.selected.clone()
                    {
                        self.terms.remove(&id);
                        self.ensure_terminal(cx);
                    }
                }
            }
            NetEvent::Snapshot(Snapshot {
                projects,
                threads,
                automations,
                queued,
            }) => {
                let ids: HashSet<ThreadId> = threads.iter().map(|t| t.id.clone()).collect();
                self.queued.retain(|id, _| !ids.contains(id));
                for p in queued {
                    self.queued.entry(p.thread_id.clone()).or_default().push(p);
                }
                self.replace_env_state(&env_id, projects, threads);
                // Keep the other environments' automations.
                let envs = &self.project_env;
                self.automations
                    .retain(|a| envs.get(&a.project_id).is_some_and(|e| *e != env_id));
                self.automations.extend(automations);
                if self.selected.is_none()
                    && self.draft.is_none()
                    && let Some(p) = self.projects.first()
                {
                    let id = p.default_thread_id.clone();
                    self.write_to(To::Thread(id.clone()), window, cx);
                    self.selected = Some(id);
                    self.sync_selects(window, cx);
                }
                self.sync_prefs_projects(window, cx);
            }
            NetEvent::Ephemeral(ev) => return self.apply_ephemeral(ev, cx),
            NetEvent::Event(Event::ProjectAdded(p) | Event::ProjectUpdated(p)) => {
                self.project_env.insert(p.id.clone(), env_id);
                upsert(&mut self.projects, p, |p| &p.id);
                self.sync_selects(window, cx);
                self.sync_prefs_projects(window, cx);
            }
            NetEvent::Event(Event::ThreadCreated(t) | Event::ThreadUpdated(t)) => {
                let is_selected = self.selected.as_ref() == Some(&t.id);
                upsert(&mut self.threads, t, |t| &t.id);
                self.load_kids(cx);
                if is_selected {
                    self.sync_selects(window, cx);
                }
            }
            NetEvent::Event(Event::AutomationSaved(a)) => self.apply_automation(a),
            NetEvent::Event(Event::AutomationDeleted { id }) => {
                self.automations.retain(|a| a.id != id);
            }
            NetEvent::Event(Event::ThreadDeleted { thread_id }) => {
                self.thread_deleted(&thread_id, window, cx);
            }
            NetEvent::Event(Event::ProjectRemoved { project_id }) => {
                self.project_removed(&project_id, window, cx);
            }
            NetEvent::Event(Event::QueueChanged { thread_id, prompts }) => {
                if prompts.is_empty() {
                    self.queued.remove(&thread_id);
                } else {
                    self.queued.insert(thread_id, prompts);
                }
            }
            NetEvent::Event(Event::GitStatusChanged { thread_id, status }) => {
                self.git.insert(thread_id, status);
            }
            NetEvent::Event(
                ev @ (Event::TurnCheckpointed { .. }
                | Event::FilesReverted { .. }
                | Event::ThreadRewound { .. }),
            ) => {
                let (Event::TurnCheckpointed { thread_id, .. }
                | Event::FilesReverted { thread_id, .. }
                | Event::ThreadRewound { thread_id, .. }) = &ev
                else {
                    return;
                };
                // The turn's after-snapshot is taken: its numbers are final.
                if matches!(ev, Event::TurnCheckpointed { .. }) {
                    self.overview_queue(cx);
                }
                if self.selected.as_ref() == Some(thread_id) {
                    match &ev {
                        // The diff compares checkpoints, so a reverted file stays listed; mark it.
                        Event::FilesReverted { paths, .. } => {
                            self.diff.reverted.extend(paths.iter().cloned())
                        }
                        Event::ThreadRewound { .. } => self.diff.reverted.clear(),
                        _ => {}
                    }
                    self.fetch_turns(window, cx);
                    // A turn, revert or rewind changed files on disk.
                    if self.files.thread.as_ref() == Some(thread_id) {
                        self.files_refresh(window, cx);
                    }
                    if self.code.thread.as_ref() == Some(thread_id) {
                        self.code_refresh(cx);
                    }
                }
            }
            NetEvent::Event(ev) => {
                let thread_id = match &ev {
                    Event::MessageAppended { thread_id, .. }
                    | Event::TurnStarted { thread_id, .. }
                    | Event::ToolCallStarted { thread_id, .. }
                    | Event::ToolCallFinished { thread_id, .. }
                    | Event::ApprovalRequested { thread_id, .. }
                    | Event::ApprovalResolved { thread_id, .. }
                    | Event::QuestionAsked { thread_id, .. }
                    | Event::PlanUpdated { thread_id, .. }
                    | Event::TurnCompleted { thread_id, .. } => thread_id.clone(),
                    _ => return,
                };
                if let Event::TurnCompleted { usage: Some(u), .. } = &ev {
                    self.usage.insert(thread_id.clone(), u.clone());
                    let sum = self.usage_sum.entry(thread_id.clone()).or_insert((
                        Usage {
                            input_tokens: 0,
                            output_tokens: 0,
                            cost_usd: 0.,
                            context_used: None,
                            context_window: None,
                        },
                        0,
                    ));
                    sum.0.input_tokens += u.input_tokens;
                    sum.0.output_tokens += u.output_tokens;
                    sum.0.cost_usd += u.cost_usd;
                    sum.1 += 1;
                }
                if matches!(ev, Event::TurnCompleted { .. }) {
                    self.activity_refresh(&thread_id, cx);
                }
                if matches!(
                    ev,
                    Event::TurnStarted { .. }
                        | Event::ApprovalRequested { .. }
                        | Event::ApprovalResolved { .. }
                ) {
                    self.overview_queue(cx);
                }
                self.notify_event(&ev, window, cx);
                let started = matches!(ev, Event::TurnStarted { .. });
                if !self.loading && self.selected.as_ref() == Some(&thread_id) {
                    if started {
                        self.fetch_turns(window, cx);
                        // A new turn brings the view down; otherwise the list follows the end
                        // unless the user scrolled up.
                        self.stick_bottom();
                    }
                    self.tl.apply(ev);
                } else if let Some(kid) = self.kids.tl.get_mut(&thread_id) {
                    kid.apply(ev);
                    self.sync_kid_list();
                }
            }
        }
        cx.notify();
    }
}

/// Start an environment's network loop.
fn start_env(
    cfg: env::EnvConfig,
    data_dir: &std::path::Path,
    net_tx: &Sender<(env::EnvId, NetEvent)>,
    cx: &App,
) -> env::Env {
    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    cx.background_executor()
        .spawn(net::run(
            cfg.id.clone(),
            cfg.kind.clone(),
            data_dir.to_path_buf(),
            net_tx.clone(),
            cmd_rx,
        ))
        .detach();
    env::Env {
        cfg,
        status: Status::Connecting,
        version: None,
        cmds: cmd_tx,
        harnesses: None,
        defaults: Vec::new(),
    }
}

fn upsert<T, K: PartialEq>(items: &mut Vec<T>, item: T, key: impl Fn(&T) -> &K) {
    match items.iter().position(|i| key(i) == key(&item)) {
        Some(ix) => items[ix] = item,
        None => items.push(item),
    }
}

/// A mouse-down listener that focuses `handle` unless something inside it already took focus
/// (children see the event first, so an editor keeps the focus it just took).
fn click_focus(
    handle: fn(&BunshnApp) -> &FocusHandle,
    cx: &mut Context<BunshnApp>,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |app, _: &MouseDownEvent, window, cx| {
        let h = handle(app);
        if !h.contains_focused(window, cx) {
            window.focus(h, cx);
        }
    })
}

/// The composer text after an unsent prompt `lost` comes back while `now` is in the box:
/// an empty box gets the prompt, and typed text stays after it.
fn restored_prompt(lost: &str, now: &str) -> String {
    if now.trim().is_empty() {
        lost.to_owned()
    } else {
        format!("{lost}\n{now}")
    }
}

/// A thread's title from its first prompt: the first line, about 60 chars.
fn title_from_prompt(text: &str) -> String {
    const MAX: usize = 60;
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    if line.chars().count() <= MAX {
        return line.to_owned();
    }
    let cut: String = line.chars().take(MAX).collect();
    format!("{}…", cut.trim_end())
}

/// One step of a send. A draft runs `Create` (`draft_create`) first; `send_steps` gives the rest.
#[derive(Debug, Clone, PartialEq)]
enum Step {
    Create,
    /// A setting the new thread still lacks (`draft_changes`).
    Change(Request),
    /// Move the thread to a new worktree from this base.
    Worktree(Option<String>),
    /// `prompt_request`.
    Prompt,
}

/// What a send does after a failed step.
#[derive(Debug, PartialEq)]
enum Next {
    Continue,
    Restore,
}

/// The steps once the thread exists: its missing settings, then the worktree when `wt` is set,
/// then the prompt.
fn send_steps(changes: Vec<Request>, wt: Option<Option<String>>) -> Vec<Step> {
    let mut steps: Vec<Step> = changes.into_iter().map(Step::Change).collect();
    steps.extend(wt.map(Step::Worktree));
    steps.push(Step::Prompt);
    steps
}

/// After a failed step: a setting only shows its error and the send carries on; a failed
/// create, worktree or prompt puts the text back into the composer.
fn failed(step: &Step) -> Next {
    match step {
        Step::Change(_) => Next::Continue,
        Step::Create | Step::Worktree(_) | Step::Prompt => Next::Restore,
    }
}

/// The request that creates a draft's thread. A spawned child takes the worktree choice `wt`
/// (the server creates it from the parent's HEAD); otherwise `wt` is left for after creation.
fn draft_create(d: &Draft, title: String, wt: &mut Option<Option<String>>) -> Request {
    match d.child.clone() {
        None => Request::CreateThread {
            project_id: d.project_id.clone(),
            title,
            provider: d.provider,
            model: d.model.clone(),
            permission_mode: d.mode,
        },
        Some(children::ChildOf::Spawn(parent_id)) => Request::SpawnThread {
            parent_id,
            title,
            worktree: wt.is_some(),
            base: wt.take().flatten(),
        },
        Some(children::ChildOf::Fork(thread_id, before)) => Request::ForkThread {
            thread_id,
            before_user_message: before,
            title,
        },
    }
}

/// The settings a new thread `t` still lacks from its draft, in order. A child starts with its
/// parent's settings.
fn draft_changes(
    t: &Thread,
    wanted: (Provider, Option<String>, PermissionMode),
    effort: Option<bunshn_protocol::Effort>,
) -> Vec<Request> {
    let mut changes: Vec<Request> = children::settings_change(t, wanted).into_iter().collect();
    if t.effort != effort {
        changes.push(Request::SetThreadEffort {
            thread_id: t.id.clone(),
            effort,
        });
    }
    changes
}

/// Send the prompt now, or queue it while a turn runs.
fn prompt_request(busy: bool, thread_id: &ThreadId, text: &str) -> Request {
    let (thread_id, text) = (thread_id.clone(), text.to_owned());
    if busy {
        Request::QueuePrompt { thread_id, text }
    } else {
        Request::SendPrompt { thread_id, text }
    }
}

/// `950`, `18.9k`, `1.2M`; whole numbers drop the `.0` (`200k`, `1M`).
fn tokens(n: u64) -> String {
    let short = |v: f64, unit: &str| {
        let s = format!("{v:.1}");
        format!("{}{unit}", s.strip_suffix(".0").unwrap_or(&s))
    };
    if n >= 1_000_000 {
        short(n as f64 / 1e6, "M")
    } else if n >= 1000 {
        short(n as f64 / 1000.0, "k")
    } else {
        n.to_string()
    }
}

impl Render for BunshnApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.settings.look_reset) {
            // Saved now, at the new version, so the notice shows once.
            self.save_settings();
            cx.defer_in(window, |_, window, cx| {
                window.push_notification(
                    gpui_kit::component::notification::Notification::info(
                        "Bunshn has a new look. Palette, sidebar grouping and density were reset \
                         to the new defaults; change them back in Settings > Appearance.",
                    )
                    .autohide(false),
                    cx,
                );
            });
        }
        if let Some(e) = self.settings_err.take() {
            cx.defer_in(window, move |_, window, cx| {
                window.push_notification(
                    gpui_kit::component::notification::Notification::error(format!(
                        "Could not save settings (desktop.json): {e}"
                    )),
                    cx,
                );
            });
        }
        // Shortcuts need a focused element; take focus back when the focused one was removed.
        // Only when nothing has focus: a select's open list lives in an overlay outside the root,
        // and pulling focus from it closed the select at once.
        if !self.renaming && window.focused(cx).is_none() {
            cx.defer_in(window, |app, window, cx| window.focus(&app.focus, cx));
        }
        self.sync_preview(window, cx);
        self.ensure_question_inputs(window, cx);
        let pal = theme::palette(cx);
        // Chat column width rules: the right dock shrinks first, then the sidebar collapses.
        let win_w = window.viewport_size().width.as_f32();
        let sidebar_w = self.sidebar_width(cx);
        // One user-sized dock for every tab; maximised, it takes the chat's place.
        let in_overview = self.view == View::Overview;
        // The Overview has its own inspector instead of the tool panel.
        let open = self.settings.details_open && !in_overview;
        let max = open && self.settings.panel_max;
        let dock_kind = (open && !max).then_some(layout::Dock {
            min: PANEL_MIN,
            max: PANEL_MAX,
        });
        let plan = layout::plan(win_w, sidebar_w, self.settings.sidebar_open, dock_kind);
        self.remember_panel_width(plan.dock_max, cx);
        let dock_w = match dock_kind {
            Some(d) => self
                .settings
                .panel_width
                .min(plan.dock_max)
                .max(d.min.min(plan.dock_max)),
            None => 0.,
        };
        self.chat_w = layout::chat_width(
            win_w,
            if plan.sidebar { sidebar_w } else { 0. },
            dock_w,
            self.settings.chat_width.max(),
        ) - 24.;
        let chat_max = self.settings.chat_width.max();
        let selected = self.selected_thread().cloned();
        let usage = selected
            .as_ref()
            .and_then(|t| self.usage.get(&t.id))
            .map(|u| {
                format!(
                    "{} in · {} out · ${:.4}",
                    tokens(u.input_tokens),
                    tokens(u.output_tokens),
                    u.cost_usd
                )
            });
        let title = match (&selected, &self.draft) {
            (Some(t), _) => Some(t.title.clone()),
            (None, Some(d)) => Some(self.draft_title(d)),
            (None, None) => None,
        };
        let view = self.cview();
        if let Some(v) = &view {
            self.sync_timeline(v.status == ThreadStatus::Working);
        }
        let main: AnyElement = match (title, view) {
            _ if in_overview => self.render_overview(cx),
            (Some(title), Some(view)) => div()
                .flex()
                .flex_col()
                .size_full()
                .min_w_0()
                .child(self.render_header(title, selected.as_ref(), cx))
                .children(self.render_sub_tabs(selected.as_ref(), cx))
                .child(
                    div().flex().flex_1().min_h_0().justify_center().child(
                        div()
                            .flex()
                            .flex_col()
                            .size_full()
                            .when(chat_max.is_finite(), |d| d.max_w(px(chat_max)))
                            .track_focus(&self.chat_focus)
                            .on_mouse_down(
                                MouseButton::Left,
                                click_focus(|app| &app.chat_focus, cx),
                            )
                            .child(self.render_timeline(view.status == ThreadStatus::Working, cx)),
                    ),
                )
                .child(
                    div().flex().justify_center().px_3().pb_3().child(
                        div()
                            .w_full()
                            .when(chat_max.is_finite(), |d| d.max_w(px(chat_max)))
                            .child(self.render_composer(&view, cx)),
                    ),
                )
                .when(self.term_open && !view.draft, |d| {
                    d.child(self.render_terminal(window, cx))
                })
                .into_any_element(),
            _ => div()
                .flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(self.render_no_thread(cx))
                .into_any_element(),
        };
        let panel = self.render_panel(selected.as_ref(), !max && dock_w < PANEL_LABELS, cx);
        let status_bar = self.render_status_bar(usage, cx);
        let content: AnyElement = match self.view {
            View::Settings => self.render_settings(window, cx),
            View::Chat | View::Overview => {
                let sidebar = self.render_sidebar(cx);
                let range = |min: f32, max: f32| {
                    let top = plan.dock_max.min(max);
                    px(min.min(top))..px(top)
                };
                let dock = match (open, max) {
                    (false, _) => "none",
                    (true, true) => "max",
                    (true, false) => "dock",
                };
                let key = format!("shell-{}-{dock}", u8::from(plan.sidebar));
                let state = self
                    .shells
                    .entry(key.clone())
                    .or_insert_with(|| {
                        let s = cx.new(|_| ResizableState::default());
                        // Save the dragged width once, when the drag ends.
                        cx.subscribe(&s, |this, _, _: &ResizablePanelEvent, _| {
                            this.save_settings()
                        })
                        .detach();
                        s
                    })
                    .clone();
                self.shell_key = key.clone();
                let mut group = h_resizable(SharedString::from(key)).with_state(&state);
                if plan.sidebar {
                    group = group.child(
                        resizable_panel()
                            .size(px(theme::layout::SIDEBAR))
                            .size_range(px(200.)..px(420.))
                            .fixed()
                            .child(sidebar),
                    );
                }
                if !max {
                    group = group.child(
                        resizable_panel()
                            .size_range(px(layout::MIN_CHAT)..px(f32::MAX / 4.))
                            .child(main),
                    );
                }
                match dock {
                    "dock" => group.child(
                        resizable_panel()
                            .size(px(dock_w))
                            .size_range(range(PANEL_MIN, PANEL_MAX))
                            .fixed()
                            .child(panel),
                    ),
                    "max" => group.child(resizable_panel().child(panel)),
                    _ => group,
                }
                .into_any_element()
            }
        };
        let palette = self.render_palette(window, cx);
        let viewer = self.render_viewer(window, cx);
        if self.focus_rename {
            // The title field exists now; focus it (focusing before it is rendered gets undone).
            self.focus_rename = false;
            let input = self.rename_input.clone();
            cx.defer_in(window, move |_, window, cx| {
                input.update(cx, |i, cx| i.focus(window, cx))
            });
        }
        let root = div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .key_context("Bunshn")
            .track_focus(&self.focus)
            .bg(pal.background)
            .text_color(pal.foreground)
            .text_size(px(self.settings.ui_font_size))
            .on_key_down(cx.listener(|app, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key != "escape" {
                    return;
                }
                if app.viewer.is_some() {
                    app.close_viewer(window, cx);
                } else if app.renaming {
                    app.renaming = false;
                    cx.notify();
                } else if app.searching {
                    app.searching = false;
                    app.search.update(cx, |i, cx| i.set_value("", window, cx));
                    cx.notify();
                } else if app.palette.is_some() {
                    // The palette handles its own Esc.
                } else if matches!(app.view, View::Settings | View::Overview) {
                    app.view = View::Chat;
                    cx.notify();
                } else if let Some(id) = app.tl.pending_approval().map(|a| a.id.clone())
                    // Only from the chat: Esc elsewhere (editor, diff, terminal, root) is not a deny.
                    && (app.chat_focus.contains_focused(window, cx)
                        || app.input.read(cx).focus_handle(cx).is_focused(window))
                {
                    app.answer(id, ApprovalDecision::Deny, None, cx);
                }
            }))
            .child(div().flex_1().min_h_0().child(content))
            .children(status_bar)
            .children(chrome::caption_buttons(&pal, window))
            .children(palette)
            .children(viewer);
        keymap::handlers(root, cx)
    }
}

impl BunshnApp {
    /// Current sidebar width (the user can drag it); the default until it has been measured.
    fn sidebar_width(&self, cx: &App) -> f32 {
        self.shells
            .get(&self.shell_key)
            .filter(|_| self.shell_key.starts_with("shell-1"))
            .and_then(|s| s.read(cx).sizes().first().map(|s| s.as_f32()))
            .filter(|w| (200.0..=420.0).contains(w))
            .unwrap_or(theme::layout::SIDEBAR)
    }

    /// Keep the width the user dragged the tool panel to (not one the window squeezed it to).
    fn remember_panel_width(&mut self, dock_max: f32, cx: &App) {
        if !self.shell_key.ends_with("-dock") {
            return;
        }
        let Some(w) = self
            .shells
            .get(&self.shell_key)
            .and_then(|s| s.read(cx).sizes().last().map(|s| s.as_f32()))
        else {
            return;
        };
        if (PANEL_MIN..dock_max - 1.).contains(&w) && (w - self.settings.panel_width).abs() > 0.5 {
            // Saved when the drag ends (`ResizablePanelEvent`), not on every frame of it.
            self.settings.panel_width = w;
        }
    }

    fn save_settings(&self) {
        // Chat font, size, width or theme may have changed: off-screen rows keep stale heights.
        self.tl_list.remeasure();
        self.kids.list.remeasure();
        #[cfg(windows)]
        tray::set_close_to_tray(self.settings.close_to_tray);
        match self.settings.save(&self.data_dir) {
            Ok(()) => self.settings_err_shown.set(false),
            // Shown once per run of failures (next render), not on every save.
            Err(e) if !self.settings_err_shown.replace(true) => {
                self.settings_err.set(Some(e.to_string()))
            }
            Err(_) => {}
        }
    }

    /// Run a keymap command (from a shortcut or the palette).
    pub(crate) fn run(&mut self, cmd: Key, window: &mut Window, cx: &mut Context<Self>) {
        match cmd {
            Key::NewThread => self.new_draft_here(window, cx),
            Key::Palette => {
                if self.palette.is_some() {
                    self.close_palette(window, cx);
                } else {
                    self.open_palette(window, cx);
                }
            }
            Key::Settings => {
                let page = self.page;
                self.open_settings(page, cx);
            }
            Key::ToggleTheme => self.toggle_theme(cx),
            Key::ToggleSidebar => {
                self.settings.sidebar_open = !self.settings.sidebar_open;
                self.save_settings();
                cx.notify();
            }
            Key::ToggleDetails => {
                self.settings.details_open = !self.settings.details_open;
                if self.settings.panel_tabs.is_empty() {
                    self.settings.panel_tabs.push(settings::PanelTab::Context);
                    self.settings.panel_tab = settings::PanelTab::Context;
                }
                self.save_settings();
                self.refresh_latest(cx);
                cx.notify();
            }
            Key::ToggleDiff => self.toggle_diff(window, cx),
            Key::ToggleTerminal => self.toggle_terminal(window, cx),
            Key::Dictate => self.toggle_dictation(window, cx),
            Key::ZoomIn => self.zoom_step(1, cx),
            Key::ZoomOut => self.zoom_step(-1, cx),
            Key::ZoomReset => self.set_zoom(1., cx),
            Key::Overview => {
                if self.view == View::Overview {
                    self.view = View::Chat;
                    cx.notify();
                } else {
                    self.open_overview(cx);
                }
            }
            Key::Stop => {
                if self
                    .selected_thread()
                    .is_some_and(|t| t.status != ThreadStatus::Idle)
                {
                    self.interrupt(cx);
                }
            }
            Key::PickModel => self.open_model_pick(window, cx),
        }
    }

    /// Show a thread in the chat view.
    fn open_thread(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        self.view = View::Chat;
        self.select(id, window, cx);
    }

    /// Edit the selected thread's title in the header (double-click, or the palette).
    fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(title) = self.selected_thread().map(|t| t.title.clone()) else {
            return;
        };
        self.view = View::Chat;
        self.renaming = true;
        self.focus_rename = true;
        self.rename_input
            .update(cx, |i, cx| i.set_value(title, window, cx));
        cx.notify();
    }

    fn commit_rename(&mut self, cx: &mut Context<Self>) {
        self.renaming = false;
        let title = self.rename_input.read(cx).value().trim().to_owned();
        if let Some(id) = self.selected.clone()
            && !title.is_empty()
            && self.selected_thread().is_some_and(|t| t.title != title)
        {
            self.fire(
                Request::RenameThread {
                    thread_id: id,
                    title,
                },
                cx,
            );
        }
        cx.notify();
    }

    /// Ctrl+Shift+L: flip between Mocha and Latte (an explicit choice replaces "follow the OS").
    fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        let dark = cx.theme().mode == ThemeMode::Dark;
        self.settings.theme = if dark {
            ThemeChoice::Latte
        } else {
            ThemeChoice::Mocha
        };
        theme::apply(self.settings.theme, cx);
        self.save_settings();
        cx.notify();
    }
}

/// Append to `path`, first moving it to `<path>.1` once it has reached `max` bytes.
fn append_log(path: &std::path::Path, text: &str, max: u64) -> std::io::Result<()> {
    use std::io::Write as _;
    if std::fs::metadata(path).is_ok_and(|m| m.len() >= max) {
        let mut old = path.as_os_str().to_owned();
        old.push(".1");
        std::fs::rename(path, old)?;
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(text.as_bytes())
}

fn data_dir() -> PathBuf {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--data-dir"
            && let Some(dir) = args.next()
        {
            return dir.into();
        }
    }
    bunshn_client::default_data_dir().expect("no platform data dir; pass --data-dir")
}

/// Close hides the window to the tray (or quits, per Settings > General > Close button); the
/// tray's Quit ends the app, and with it the server this desktop started.
#[cfg(windows)]
fn install_tray(view: WeakEntity<BunshnApp>, window: &mut Window, cx: &mut App) {
    use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    let Some(hwnd) = window.window_handle().ok().and_then(|h| match h.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get() as windows_sys::Win32::Foundation::HWND),
        _ => None,
    }) else {
        return;
    };
    let (tx, rx) = async_channel::unbounded();
    tray::start(hwnd, tx);
    window.on_window_should_close(cx, move |_, cx| {
        if tray::close_to_tray() {
            tray::hide(hwnd);
        } else {
            tray::remove();
            cx.quit();
        }
        false
    });
    window
        .spawn(cx, async move |cx| {
            while let Ok(ev) = rx.recv().await {
                match ev {
                    tray::TrayEvent::Quit => {
                        tray::remove();
                        cx.update(|_, cx| cx.quit()).ok();
                    }
                    // A notification balloon was clicked: show its thread.
                    tray::TrayEvent::Open(id) => {
                        view.update_in(cx, |app, window, cx| app.open_thread(id, window, cx))
                            .ok();
                    }
                }
            }
        })
        .detach();
}

fn main() {
    // One Bunshn on the default data dir: a second launch shows the first (from the tray, say).
    #[cfg(windows)]
    if !std::env::args().any(|a| a == "--data-dir") && tray::show_running_instance() {
        return;
    }
    let dir = data_dir();
    // Release builds have no console, so panics go to `<data>/desktop.log`.
    let log = dir.join("desktop.log");
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if diagram::catching_panic() {
            return;
        }
        let bt = std::backtrace::Backtrace::force_capture();
        let _ = append_log(&log, &format!("panic: {info}\n{bt}\n"), 1 << 20);
        default_hook(info);
    }));
    let settings = Settings::load(&dir);
    #[cfg(windows)]
    tray::set_close_to_tray(settings.close_to_tray);
    net::set_listen_public(settings.listen_public);
    application().with_assets(theme::Assets).run(move |cx| {
        init(cx);
        theme::install(&settings, cx);
        zoom::apply(settings.zoom);
        gpui_kit::component::Theme::global_mut(cx).font_size = px(settings.ui_font_size);
        let (tx, rx) = async_channel::unbounded();
        open_window(chrome::window_options(), cx, |window, cx| {
            let view = cx.new(|cx| BunshnApp::new(tx, dir, settings, window, cx));
            let weak = view.downgrade();
            keymap::bind(cx);
            #[cfg(windows)]
            install_tray(weak.clone(), window, cx);
            window
                .spawn(cx, async move |cx| {
                    while let Ok(first) = rx.recv().await {
                        // Apply whatever else has queued up in the same pass: waking the UI
                        // thread once per event costs far more than the events themselves.
                        let mut batch = vec![first];
                        while batch.len() < 256 {
                            match rx.try_recv() {
                                Ok(ev) => batch.push(ev),
                                Err(_) => break,
                            }
                        }
                        let applied = weak.update_in(cx, |app, window, cx| {
                            for (env, ev) in batch {
                                app.apply(env, ev, window, cx);
                            }
                        });
                        if applied.is_err() {
                            break;
                        }
                    }
                })
                .detach();
            view
        })
        .expect("failed to open window");
    });
}

#[cfg(test)]
mod tests {
    #[core::prelude::v1::test]
    fn log_rotates_at_the_cap() {
        let dir = std::env::temp_dir().join(format!("bunshn-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let log = dir.join("desktop.log");
        super::append_log(&log, "aaaa", 8).unwrap();
        super::append_log(&log, "bbbb", 8).unwrap();
        super::append_log(&log, "cc", 8).unwrap();
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "cc");
        assert_eq!(
            std::fs::read_to_string(dir.join("desktop.log.1")).unwrap(),
            "aaaabbbb"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    mod draft_send {
        use super::super::{
            Draft, Next, Step, children::ChildOf, draft_changes, draft_create, failed,
            prompt_request, send_steps,
        };
        use bunshn_protocol::{
            Effort, PermissionMode, ProjectId, Provider, Request, Thread, ThreadId, ThreadStatus,
            Workspace,
        };

        fn id(s: &str) -> ThreadId {
            ThreadId(s.into())
        }

        fn draft(child: Option<ChildOf>) -> Draft {
            Draft {
                project_id: ProjectId("p".into()),
                provider: Provider::Codex,
                model: Some("m".into()),
                mode: PermissionMode::Plan,
                effort: Some(Effort::High),
                child,
            }
        }

        /// The thread the server made: Claude, no model, default mode and effort.
        fn made() -> Thread {
            Thread {
                id: id("t"),
                project_id: ProjectId("p".into()),
                title: "t".into(),
                created_at: 0,
                updated_at: 0,
                status: ThreadStatus::Idle,
                provider: Provider::ClaudeCode,
                model: None,
                permission_mode: PermissionMode::Default,
                parent_id: None,
                origin: None,
                workspace: Workspace::Main,
                branch: None,
                pr: None,
                agent: None,
                agent_access: None,
                auto_continue: false,
                archived: false,
                settled_at: None,
                effort: None,
                pinned_at: None,
            }
        }

        #[core::prelude::v1::test]
        fn top_level_draft_creates_with_its_settings_and_keeps_the_worktree() {
            let mut wt = Some(Some("main".into()));
            let req = draft_create(&draft(None), "fix".into(), &mut wt);
            assert_eq!(
                req,
                Request::CreateThread {
                    project_id: ProjectId("p".into()),
                    title: "fix".into(),
                    provider: Provider::Codex,
                    model: Some("m".into()),
                    permission_mode: PermissionMode::Plan,
                }
            );
            // Created after the thread exists, before the prompt.
            assert_eq!(wt, Some(Some("main".into())));
        }

        #[core::prelude::v1::test]
        fn spawned_child_takes_the_worktree_choice() {
            let d = draft(Some(ChildOf::Spawn(id("parent"))));
            let mut wt = Some(None);
            let req = draft_create(&d, "fix".into(), &mut wt);
            assert_eq!(
                req,
                Request::SpawnThread {
                    parent_id: id("parent"),
                    title: "fix".into(),
                    worktree: true,
                    base: None,
                }
            );
            assert_eq!(wt, None);
            let mut wt = None;
            assert!(matches!(
                draft_create(&d, "fix".into(), &mut wt),
                Request::SpawnThread {
                    worktree: false,
                    ..
                }
            ));
        }

        #[core::prelude::v1::test]
        fn fork_leaves_the_worktree_for_after_creation() {
            let d = draft(Some(ChildOf::Fork(id("parent"), Some(2))));
            let mut wt = Some(Some("dev".into()));
            assert_eq!(
                draft_create(&d, "fix".into(), &mut wt),
                Request::ForkThread {
                    thread_id: id("parent"),
                    before_user_message: Some(2),
                    title: "fix".into(),
                }
            );
            assert_eq!(wt, Some(Some("dev".into())));
        }

        #[core::prelude::v1::test]
        fn changes_apply_provider_then_effort() {
            let d = draft(None);
            let wanted = (d.provider, d.model.clone(), d.mode);
            assert_eq!(
                draft_changes(&made(), wanted.clone(), d.effort),
                [
                    Request::SetThreadProvider {
                        thread_id: id("t"),
                        provider: Provider::Codex,
                        model: Some("m".into()),
                    },
                    Request::SetThreadEffort {
                        thread_id: id("t"),
                        effort: Some(Effort::High),
                    },
                ]
            );
            // Same harness: model and mode in one request.
            let mut t = made();
            t.provider = Provider::Codex;
            t.effort = Some(Effort::High);
            assert_eq!(
                draft_changes(&t, wanted.clone(), d.effort),
                [Request::SetThreadOptions {
                    thread_id: id("t"),
                    model: Some("m".into()),
                    permission_mode: PermissionMode::Plan,
                }]
            );
            // Nothing to change: straight to the prompt.
            t.model = Some("m".into());
            t.permission_mode = PermissionMode::Plan;
            assert_eq!(draft_changes(&t, wanted, d.effort), []);
        }

        #[core::prelude::v1::test]
        fn prompt_queues_while_busy() {
            let send = Request::SendPrompt {
                thread_id: id("t"),
                text: "go".into(),
            };
            let queue = Request::QueuePrompt {
                thread_id: id("t"),
                text: "go".into(),
            };
            assert_eq!(prompt_request(false, &id("t"), "go"), send);
            assert_eq!(prompt_request(true, &id("t"), "go"), queue);
        }

        #[core::prelude::v1::test]
        fn steps_run_settings_then_worktree_then_prompt() {
            let d = draft(None);
            let changes = draft_changes(&made(), (d.provider, d.model.clone(), d.mode), d.effort);
            let mut want: Vec<Step> = changes.iter().cloned().map(Step::Change).collect();
            assert_eq!(want.len(), 2);
            want.push(Step::Worktree(Some("main".into())));
            want.push(Step::Prompt);
            assert_eq!(send_steps(changes, Some(Some("main".into()))), want);
            // No worktree asked for: settings then the prompt; nothing at all: just the prompt.
            assert_eq!(
                send_steps(Vec::new(), Some(None)),
                [Step::Worktree(None), Step::Prompt]
            );
            assert_eq!(send_steps(Vec::new(), None), [Step::Prompt]);
        }

        #[core::prelude::v1::test]
        fn only_a_failed_setting_carries_on() {
            let change = Step::Change(Request::SetThreadEffort {
                thread_id: id("t"),
                effort: None,
            });
            assert_eq!(failed(&change), Next::Continue);
            for step in [Step::Create, Step::Worktree(None), Step::Prompt] {
                assert_eq!(failed(&step), Next::Restore, "{step:?}");
            }
        }
    }

    #[core::prelude::v1::test]
    fn restored_prompt_keeps_typed_text() {
        assert_eq!(super::restored_prompt("fix it", ""), "fix it");
        assert_eq!(super::restored_prompt("fix it", "  "), "fix it");
        assert_eq!(
            super::restored_prompt("fix it", "and test"),
            "fix it\nand test"
        );
        // A lost prompt that is part of the new text is still put back.
        assert_eq!(
            super::restored_prompt("fix", "fix the tests too"),
            "fix\nfix the tests too"
        );
    }

    #[core::prelude::v1::test]
    fn token_counts() {
        assert_eq!(super::tokens(950), "950");
        assert_eq!(super::tokens(18_870), "18.9k");
        assert_eq!(super::tokens(200_000), "200k");
        assert_eq!(super::tokens(1_048_576), "1M");
        assert_eq!(super::tokens(1_250_000), "1.2M");
    }

    use super::title_from_prompt;

    #[core::prelude::v1::test]
    fn titles_come_from_the_first_line() {
        assert_eq!(
            title_from_prompt(
                "
  Fix the race
more detail"
            ),
            "Fix the race"
        );
        let long = "x".repeat(100);
        let t = title_from_prompt(&long);
        assert_eq!(t.chars().count(), 61);
        assert!(t.ends_with('…'));
    }
}
