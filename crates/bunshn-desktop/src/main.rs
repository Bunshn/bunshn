// No console window when started from Explorer (release builds; debug keeps stderr).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod actions;
mod active;
mod add_tool;
mod address;
mod allowed;
mod aloud;
mod arrange;
mod ask;
mod attach;
mod automations;
mod below;
mod beyond;
mod board;
mod branchmenu;
#[cfg(target_os = "linux")]
mod browser;
mod cards;
mod children;
mod chrome;
mod clock;
mod codemap;
mod complete;
mod composer;
mod computer;
mod conflict;
mod context;
mod delete;
mod diagram;
mod dialog_keys;
mod dictate;
mod diff;
#[cfg(test)]
mod drawn;
mod edits;
mod env;
mod facts;
mod fault;
mod files;
mod find;
mod find_file;
mod flow;
mod forge;
mod git;
mod goal;
mod helpers;
mod html;
mod image_gallery;
mod image_view;
mod image_zoom;
mod join;
mod keymap;
mod keys;
mod layout;
mod limitlens;
mod limits;
mod limitstop;
mod lines;
mod linked_image;
mod links;
#[cfg(target_os = "linux")]
mod linux;
mod live;
mod looks;
#[cfg(any(target_os = "macos", test))]
mod mac;
mod math;
mod memory;
mod menus;
mod modelpick;
mod moving;
mod msgbox;
mod net;
mod notes;
mod notify;
mod observe;
mod open_in;
mod outbox;
mod overview;
mod pairphone;
mod palette;
mod panel;
mod panes;
mod picker;
mod picks;
mod place;
mod places_grid;
mod plans;
mod play;
mod prefs;
mod preview;
mod projects;
mod providers;
mod pull;
mod rebase;
mod remote;
mod reports;
mod review;
mod runs;
mod scratchpad;
mod search;
mod sections;
mod serverupdate;
mod session;
mod settings;
mod settings_window;
mod settle;
mod setup;
mod shell;
mod side;
mod sidebar;
mod skills;
mod subthread;
mod suggest;
mod tab_list;
mod tab_row;
mod tabs;
mod takeover;
mod terminal;
mod theme;
mod threads;
mod timeline;
mod tool_paste;
mod tools;
mod toolwin;
#[cfg(windows)]
mod tray;
mod trust;
mod turns;
mod unsent;
mod update;
mod updater;
mod viewer;
mod whatsnew;
mod widgets;
mod window_place;
mod windows;
mod workers;
mod zoom;

use crate::msgbox::{MsgBox, Seat};
use crate::windows::{KeepWindow as _, UpdateAt as _};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use async_channel::Sender;
use bunshn_client::words::tokens;
use bunshn_client::workers::Kind;
use bunshn_protocol::{
    ApprovalDecision, ChildOf, EphemeralEvent, Event, GitStatus, MessageTo, PermissionMode,
    Project, ProjectId, Provider, Request, Response, Role, Run, Snapshot, Stash, Thread, ThreadId,
    ThreadStatus, TurnInfo, Unsent, Usage,
};
use gpui_kit::component::{
    ActiveTheme as _, IndexPath, ThemeMode,
    input::{InputEvent, InputState, TextareaState},
    resizable::{ResizablePanelEvent, ResizableState, h_resizable, resizable_panel},
    searchable_list::SearchableVec,
    select::{SelectEvent, SelectState},
};
use gpui_kit::component::{WindowExt as _, notification::Notification};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use keymap::Cmd as Key;
use net::{NetEvent, Reply, Status};
use settings::{Group, PanelTab, Settings, ThemeChoice};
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

/// What fills the main window: the thread view or the Overview.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum View {
    Chat,
    Overview,
    Automations,
}

/// A new thread that exists only in the composer until its first message is sent.
struct Draft {
    project_id: ProjectId,
    provider: Provider,
    model: Option<String>,
    mode: PermissionMode,
    effort: Option<bunshn_protocol::Effort>,
    /// The harness's own extra mode.
    extra: bool,
    /// Set when the draft becomes a child of another thread.
    child: Option<ChildOf>,
}

impl Draft {
    /// Who its message box writes to.
    fn to(&self) -> MessageTo {
        match &self.child {
            Some(c) => MessageTo::Child(c.clone()),
            None => MessageTo::New(self.project_id.clone()),
        }
    }
}

struct BunshnApp {
    /// The open chat's message box; `input` is its text area.
    main_box: MsgBox,
    /// Local first, then the remote ones in `settings.environments` order.
    envs: Vec<env::Env>,
    /// Which environment each project lives in.
    project_env: HashMap<ProjectId, env::EnvId>,
    /// The projects on several computers that show as one (`join.rs`).
    joined: join::Joined,
    /// Each project's remote, once its computer said; asked only with several computers.
    remotes: HashMap<ProjectId, Option<String>>,
    /// The projects asked for on the present connection.
    asked_remotes: HashSet<ProjectId>,
    facts: facts::Facts,
    links: links::Links,
    /// Where each environment's network loop sends its updates.
    net_tx: Sender<(env::EnvId, NetEvent)>,
    /// Environment that "Add project" adds to.
    add_env: env::EnvId,
    projects: Vec<Project>,
    threads: threads::Threads,
    /// Automations of every connected environment.
    automations: Vec<bunshn_protocol::Automation>,
    /// Prompts waiting for each thread's running turn to end, oldest first.
    queued: HashMap<ThreadId, Vec<bunshn_protocol::QueuedPrompt>>,
    /// The worktrees that are being made ready (`setup.rs`).
    setups: HashMap<ThreadId, bunshn_protocol::SetupState>,
    /// The actions that repositories bring.
    brought: trust::Brought,
    /// The threads that a usage limit stops.
    stops: limitstop::Stops,
    goals: goal::Goals,
    autos: automations::Page,
    selected: Option<ThreadId>,
    tl: TimelineState,
    kids: subthread::Kids,
    /// What each helper did last (`helpers.rs`).
    helpers: bunshn_client::helpers::Known,
    /// The chats whose helpers were asked about.
    helpers_asked: std::collections::HashSet<ThreadId>,
    /// The environments whose server answers about helpers.
    helper_servers: std::collections::HashSet<env::EnvId>,
    /// Servers that run a script of the chat (`EphemeralEvent::RunsScripts`).
    script_servers: std::collections::HashSet<env::EnvId>,
    /// Those that keep a list of what is allowed.
    allow_servers: std::collections::HashSet<env::EnvId>,
    flow: flow::Flow,
    /// What works below the open chat, as of the last render.
    work: bunshn_client::workers::Work,
    /// Where the working line shows it, a line each.
    work_open: bunshn_client::workers::Opened,
    /// The lines under the pointer, of this chat.
    work_held: Option<(ThreadId, workers::Lines)>,
    /// The chat whose Work list shows more of what is finished, and how many.
    work_more: Option<(ThreadId, usize)>,
    below: below::Below,
    usage: HashMap<ThreadId, Usage>,
    tools: session::Tools,
    limits: limits::Limits,
    /// History fetch in flight; live events for the thread are covered by its response.
    loading: bool,
    error: Option<String>,
    input: Entity<TextareaState>,
    unsent: unsent::UnsentState,
    /// Messages that wait for their server (`outbox.rs`).
    outbox: outbox::OutboxState,
    edits: edits::Edits,
    /// Files attached to message boxes, and thumbnails of sent ones.
    attached: attach::Attachments,
    host_sel: Entity<Choice>,
    project_sel: Entity<Choice>,
    /// The harness, model, effort and agent picker.
    pick: modelpick::PickState,
    /// Agents per thread from `ListAgents`, with the harness they were listed for.
    agents: HashMap<ThreadId, composer::Agents>,
    agents_loading: std::collections::HashSet<ThreadId>,
    /// Models per thread from `ListModels`.
    models: HashMap<ThreadId, composer::Models>,
    models_loading: std::collections::HashSet<ThreadId>,
    /// Composer completions per project and harness (`ListCommands`).
    cmds: HashMap<(ProjectId, &'static str), Vec<bunshn_protocol::CommandInfo>>,
    cmds_loading: HashSet<(ProjectId, &'static str)>,
    draft: Option<Draft>,
    last_provider: Provider,
    /// What was pasted into each message box and is not sent (`NotTyped`).
    pasted: std::collections::HashMap<MessageTo, Vec<String>>,
    /// Texts that came from storage or another device: what of them is still in a box is not
    /// typed either.
    came: std::collections::HashMap<MessageTo, Vec<String>>,
    settings: Settings,
    data_dir: PathBuf,
    /// A failed `desktop.json` read or write waiting to be shown, and whether this failure run
    /// was shown.
    settings_err: std::cell::Cell<Option<String>>,
    settings_err_shown: std::cell::Cell<bool>,
    /// A reply was lost with its connection; said in a notice at the next render.
    reply_lost: Vec<Option<MessageTo>>,
    /// OS notifications waiting out the coalescing gap.
    notes: notify::Coalescer,
    pair_phone: pairphone::PairPhone,
    /// A project's menu was opened from its name: no tooltip over it until the pointer leaves.
    no_path_tip: bool,
    filter: Filter,
    group_sel: Entity<Choice>,
    search: Entity<InputState>,
    searching: bool,
    /// What the palette and the sidebar search for, by [`search::Place`].
    lookups: [search::Lookup; 2],
    find: find::Find,
    /// The sidebar also lists archived threads.
    show_archived: bool,
    /// The settled threads of the Inbox show.
    settled_open: bool,
    /// The chat list and the rows it was last given (`timeline.rs`).
    tl_list: ListState,
    side_list: ListState,
    tl_rows: Vec<timeline::TlRow>,
    tl_laid: turns::Laid,
    /// Why turns did not end well, of those that ended while the app ran: the server does not
    /// keep it.
    turn_errors: turns::Errors,
    faults: fault::Faults,
    asked: ask::Asked,
    view: View,
    overview: overview::OverviewState,
    observe: observe::Observe,
    page: prefs::Page,
    /// The computer of Settings' computer page.
    computer: env::EnvId,
    palette: Option<palette::PaletteUi>,
    prefs: prefs::PrefSelects,
    keys: keys::KeysPage,
    /// The project that is unfolded in Settings > Projects.
    open_project: Option<ProjectId>,
    /// Keeps keyboard focus inside the window so shortcuts always reach the root.
    focus: FocusHandle,
    /// Taken by a click in the timeline or the tool panel: Esc denies only from the chat.
    chat_focus: FocusHandle,
    boards: board::Boards,
    arranged: arrange::Arranged,
    renaming: bool,
    focus_rename: bool,
    rename_input: Entity<InputState>,
    /// Token and cost totals of the turns seen this session, with the turn count.
    usage_sum: HashMap<ThreadId, (Usage, usize)>,
    /// Turns of the selected thread, oldest first.
    turns: Vec<TurnInfo>,
    diff: diff::DiffPanel,
    review: review::Review,
    open_in: open_in::OpenIn,
    tab_list: tab_list::TabList,
    offers: panel::Offers,
    /// The documents that agents began while this app ran: each opens by itself once.
    plans: HashSet<edits::Key>,
    /// The documents that a thread writes, by that thread, until its turn is over.
    writing: HashSet<(ThreadId, edits::Key)>,
    takeover: takeover::Takeover,
    pull: pull::Pull,
    /// The thread whose failing checks a message is being written about.
    fixing: Option<ThreadId>,
    pads: scratchpad::Pads,
    files: files::FilesState,
    code: codemap::CodeState,
    file_find: find_file::FindFile,
    /// The main window: it holds the chat and all connections, and only hides while Bunshn runs.
    main: AnyWindowHandle,
    /// The window that a tool's text boxes were made in, if not the main one (`toolwin.rs`).
    homes: HashMap<PanelTab, AnyWindowHandle>,
    turn_sel: Entity<Choice>,
    /// The branch that the changes are compared with.
    diff_base_sel: Entity<Choice>,
    /// Changed files of the last turn, for the details panel.
    latest: Option<diff::Latest>,
    /// Git status by thread, from `GetGitStatus` and `GitStatusChanged`.
    git: HashMap<ThreadId, GitStatus>,
    /// The composer's workspace choice (new worktree and its base) for the thread to start.
    ws: git::WsDraft,
    /// Branches for the base picker.
    branches: Vec<String>,
    branch_menu: branchmenu::BranchMenu,
    /// Every stash, of all environments, oldest first in each project.
    stashes: Vec<Stash>,
    conflicts: conflict::Conflicts,
    /// Every rebase with something left to do, of all environments.
    rebased: Vec<bunshn_protocol::Rebased>,
    ws_sel: Entity<Choice>,
    /// What `ws_sel` offers.
    ws_items: Vec<&'static str>,
    base_sel: Entity<Choice>,
    /// The sidebar was on screen in the last frame (open, and the window had room for it).
    sidebar_shown: bool,
    /// The resizable shell panels, read for the widths the user dragged the sidebar and the tool
    /// panel to. One per layout (sidebar shown x dock), so each layout keeps its own sizes.
    /// The resizable group does not apply `visible` changes reliably, so a layout only ever
    /// holds the panels it shows.
    shells: HashMap<String, Entity<ResizableState>>,
    shell_key: String,
    /// The sidebar's width, one for every shell.
    sidebar_px: f32,
    /// Estimated width of the chat column from the last render.
    chat_w: f32,
    /// Width of the tool panel in the last render.
    panel_w: f32,
    /// Width of the file viewer, and of the Scratchpad's drawn page, from their last render: their
    /// diagrams are drawn after it.
    file_room: std::cell::Cell<f32>,
    scratch_room: std::cell::Cell<f32>,
    /// How the Files tab reads Markdown pages (`files::page_extensions`), and the Scratchpad.
    page_ext: gpui_kit::component::text::MarkdownExtensions,
    scratch_ext: gpui_kit::component::text::MarkdownExtensions,
    /// Mermaid diagrams rendered for the timeline.
    diagrams: diagram::Cache,
    /// A diagram or a picture shown large over a window.
    viewer: Option<viewer::Viewer>,
    /// What had the keyboard before the last press of the mouse.
    pressed_from: Option<FocusHandle>,
    /// The webview that snapshots HTML fences, open only while drawing.
    html: html::Host,
    /// The Preview tab has a page.
    preview: bool,
    /// The rest of it: an address of the user's own app.
    web: preview::Web,
    linked_images: Entity<linked_image::Cache>,
    /// The Preview tab's last bounds sent to the webview.
    preview_rect: std::rc::Rc<std::cell::Cell<Option<html::PreviewRect>>>,
    /// Terminals seen this session.
    terms: HashMap<terminal::TermId, terminal::TermView>,
    /// The commands that agents run, by thread.
    runs: HashMap<ThreadId, Vec<Run>>,
    /// The one of a thread's terminals that is in front, if it is not the user's own.
    term_front: HashMap<ThreadId, u64>,
    term_tabs: ScrollHandle,
    term_focus: FocusHandle,
    /// Where the terminal body was laid out last frame, to size the shell.
    term_bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    /// What the windows are told now is about the chat alone (`settings_window.rs`).
    only_chat: bool,
    /// See `draw_chat`.
    chat_text: Entity<()>,
    /// Each second while something runs: for the tools that count its time, in their windows.
    clock: Entity<()>,
    /// Terminal output redraws are spaced out (see `terminal::TERM_FRAME`).
    term_drawn: std::time::Instant,
    term_redraw_pending: bool,
    /// Microphone dictation into the composer.
    dictation: dictate::Dictation,
    aloud: aloud::Aloud,
    widgets: widgets::Widgets,
    side: side::Side,
    updates: updater::Updates,
    news: whatsnew::News,
    lines: lines::Lines,
    /// Whether Bunshn may quit is being asked.
    #[cfg(any(target_os = "macos", test))]
    quit_asked: std::rc::Rc<std::cell::Cell<bool>>,
    /// What the other computers' servers said about their updates.
    server_updates: std::collections::HashMap<env::EnvId, serverupdate::Remote>,
    /// The agent limits of each connected computer whose server has them.
    agent_limits: std::collections::HashMap<env::EnvId, bunshn_protocol::AgentLimits>,
    /// Whether agents get scripts, of each connected computer whose server has them.
    code_mode: std::collections::HashMap<env::EnvId, (bool, Option<String>)>,
    /// The computers whose server keeps how they are shown (`looks.rs`).
    look_servers: std::collections::HashSet<env::EnvId>,
    /// Computers whose server answers `ListSkills`.
    pub(crate) skill_servers: std::collections::HashSet<env::EnvId>,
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
        fault::watch(window, cx);
        let linked_images = cx.new(|_| linked_image::Cache::default());
        cx.observe(&linked_images, |_, _, cx| cx.notify()).detach();
        let main_box = MsgBox::new(Seat::Main, flow::PLACEHOLDER, String::new(), window, cx);
        let input = main_box.input.clone();
        let host_sel = choice(opts(["This computer", composer::ADD_HOST]), window, cx);
        cx.subscribe_at(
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
        cx.subscribe_at(
            &project_sel,
            window,
            |this, _, ev: &SelectEvent<_>, window, cx| {
                if let SelectEvent::Confirm(Some(v)) = ev {
                    this.set_project(v.as_ref(), window, cx);
                }
            },
        )
        .detach();
        let group_sel = choice(opts(Group::ALL.map(Group::label)), window, cx);
        group_sel.update(cx, |s, cx| {
            s.set_selected_value(&SharedString::from(settings.group.label()), window, cx)
        });
        cx.subscribe_at(
            &group_sel,
            window,
            |this, _, ev: &SelectEvent<_>, window, cx| {
                if let SelectEvent::Confirm(Some(v)) = ev
                    && let Some(g) = Group::ALL.iter().find(|g| g.label() == v.as_ref())
                {
                    // Keeps Settings > Group threads in step.
                    this.set_group(*g, window, cx);
                }
            },
        )
        .detach();
        let (turn_sel, diff_base_sel) = diff::selects(window, cx);
        let ws_sel = choice(opts([git::LOCAL]), window, cx);
        cx.subscribe_at(
            &ws_sel,
            window,
            |this, _, ev: &SelectEvent<_>, window, cx| {
                if let SelectEvent::Confirm(Some(v)) = ev {
                    let to = v.as_ref();
                    if this.can_move() && to != this.ws_label() {
                        if let Some(id) = this.selected.clone() {
                            this.press_move(id, window, cx);
                        }
                        // It shows where the thread is, not where it may go.
                        return this.sync_selects(window, cx);
                    }
                    this.set_new_worktree(to == git::NEW_WORKTREE, window, cx);
                }
            },
        )
        .detach();
        let base_sel = choice(opts([]), window, cx);
        cx.subscribe_at(&base_sel, window, |this, _, ev: &SelectEvent<_>, _, cx| {
            if let SelectEvent::Confirm(Some(v)) = ev {
                this.set_base(v.as_ref(), cx);
            }
        })
        .detach();
        let prefs = prefs::PrefSelects::new(window, cx, &settings);
        dialog_keys::install(cx);
        let keys = keys::KeysPage::new(window, cx);
        let rename_input = cx.new(|cx| InputState::new(window, cx).placeholder("Thread title"));
        cx.subscribe_at(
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
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search threads and messages"));
        cx.observe(&search, |app, _, cx| {
            let typed = app.search_text(cx);
            app.look_up(search::Place::Sidebar, &typed, cx);
            cx.notify();
        })
        .detach();
        let find = find::Find::new(window, cx);
        cx.observe_window_appearance(window, |this, _, cx| {
            if this.settings.theme == ThemeChoice::System {
                theme::apply(ThemeChoice::System, cx);
            }
        })
        .detach();
        // Each second: save what was typed, and re-render so "Working for Ns" and running
        // durations tick.
        cx.spawn_in(window, async move |this, cx| {
            let mut tick = 0u64;
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                tick += 1;
                let alive = this.update_at(cx, |app, window, cx| {
                    app.save_unsent(cx);
                    app.in_tool(PanelTab::Scratch, window, cx, Self::save_pads);
                    app.tend_edits(window, cx);
                    app.restart_if_asked(window, cx);
                    let busy = |s| app.threads.iter().any(|t| t.status == s);
                    if app.cview().is_some_and(|v| {
                        v.status == ThreadStatus::Working
                            // The rows of what works below count their time too.
                            || app.work.working().any(|w| w.kind() != Kind::Command)
                    })
                        || app.setup_here().is_some_and(|s| s.ended_at.is_none())
                        // The Overview's "now" and running bars move slowly: every 10 s. So do
                        // the time of a command, and how long a request waits.
                        || (tick.is_multiple_of(10)
                            && match app.view {
                                View::Overview => {
                                    busy(ThreadStatus::Working) || busy(ThreadStatus::NeedsYou)
                                }
                                _ => {
                                    app.runs_here().iter().any(|r| r.ended_at.is_none())
                                        || app.cview().is_some_and(|v| {
                                            v.status == ThreadStatus::NeedsYou
                                        })
                                }
                            })
                    {
                        app.draw_chat(cx);
                        app.clock.update(cx, |_, cx| cx.notify());
                    }
                    app.count_panes(cx);
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.on_app_quit(|app, cx| app.save_unsent_at_quit(cx))
            .detach();
        // The windows of the tools follow what `Places` says.
        cx.observe_self(Self::sync_windows).detach();
        cx.observe_self(Self::sync_told).detach();
        cx.on_app_quit(|app, cx| app.save_settings_at_quit(cx))
            .detach();
        theme::set_reduce_motion(settings.reduce_motion);
        let envs = std::iter::once(env::EnvConfig::local())
            .chain(
                settings
                    .environments
                    .iter()
                    .cloned()
                    .map(env::not_the_own_name),
            )
            .map(|cfg| start_env(cfg, &data_dir, &net_tx, cx))
            .collect();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let unsent_dir = data_dir.clone();
        let pair_phone = pairphone::PairPhone::new(settings.listen_public);
        let mut app = Self {
            main_box,
            view: View::Chat,
            overview: Default::default(),
            observe: Default::default(),
            page: prefs::Page::Appearance,
            computer: env::LOCAL.to_owned(),
            palette: None,
            prefs,
            keys,
            open_project: None,
            focus,
            renaming: false,
            focus_rename: false,
            rename_input,
            usage_sum: HashMap::new(),
            turns: Vec::new(),
            diff: diff::DiffPanel::new(),
            open_in: Default::default(),
            tab_list: Default::default(),
            offers: Default::default(),
            plans: Default::default(),
            writing: Default::default(),
            takeover: Default::default(),
            pull: Default::default(),
            fixing: None,
            pads: Default::default(),
            files: Default::default(),
            code: codemap::CodeState::new(window, cx),
            file_find: find_file::FindFile::new(window, cx),
            main: window.window_handle(),
            homes: HashMap::new(),
            turn_sel,
            diff_base_sel,
            latest: None,
            git: HashMap::new(),
            ws: git::WsDraft::default(),
            branches: Vec::new(),
            branch_menu: branchmenu::BranchMenu::new(window, cx),
            stashes: Vec::new(),
            conflicts: conflict::Conflicts::new(),
            rebased: Vec::new(),
            ws_sel,
            ws_items: Vec::new(),
            base_sel,
            shells: HashMap::new(),
            shell_key: String::new(),
            sidebar_px: theme::layout::SIDEBAR,
            sidebar_shown: true,
            chat_w: layout::MIN_CHAT,
            panel_w: PANEL_MIN,
            file_room: Default::default(),
            scratch_room: Default::default(),
            page_ext: files::page_extensions(cx.weak_entity(), |app| app.file_room.get()),
            scratch_ext: files::page_extensions(cx.weak_entity(), |app| app.scratch_room.get()),
            diagrams: Default::default(),
            viewer: None,
            pressed_from: None,
            html: Default::default(),
            preview: false,
            web: Default::default(),
            linked_images,
            preview_rect: Default::default(),
            terms: HashMap::new(),
            runs: HashMap::new(),
            term_front: HashMap::new(),
            term_tabs: ScrollHandle::new(),
            term_focus: cx.focus_handle(),
            chat_focus: cx.focus_handle(),
            boards: board::Boards::new(cx),
            arranged: Default::default(),
            term_bounds: Default::default(),
            term_drawn: std::time::Instant::now(),
            only_chat: false,
            chat_text: cx.new(|_| ()),
            clock: cx.new(|_| ()),
            term_redraw_pending: false,
            dictation: Default::default(),
            aloud: Default::default(),
            updates: Default::default(),
            news: Default::default(),
            lines: Default::default(),
            #[cfg(any(target_os = "macos", test))]
            quit_asked: Default::default(),
            server_updates: Default::default(),
            agent_limits: Default::default(),
            code_mode: Default::default(),
            look_servers: Default::default(),
            skill_servers: Default::default(),
            widgets: Default::default(),
            side: Default::default(),
            settings_err_shown: settings.unread.is_some().into(),
            reply_lost: Vec::new(),
            settings_err: std::cell::Cell::new(settings.unread.as_ref().map(|e| {
                format!(
                    "Could not read your settings (desktop.json): {e}. Until you restart Bunshn, \
                     it uses the defaults and saves no changes."
                )
            })),
            settings,
            data_dir,
            notes: Default::default(),
            pair_phone,
            no_path_tip: false,
            filter: Filter::All,
            group_sel,
            search,
            searching: false,
            lookups: Default::default(),
            find,
            show_archived: false,
            settled_open: false,
            envs,
            project_env: HashMap::new(),
            joined: Default::default(),
            remotes: HashMap::new(),
            asked_remotes: HashSet::new(),
            facts: Default::default(),
            links: Default::default(),
            net_tx,
            add_env: env::LOCAL.to_owned(),
            projects: Vec::new(),
            automations: Vec::new(),
            queued: HashMap::new(),
            setups: HashMap::new(),
            brought: Default::default(),
            stops: Default::default(),
            goals: Default::default(),
            attached: Default::default(),
            autos: Default::default(),
            threads: Default::default(),
            selected: None,
            tl: TimelineState::default(),
            kids: subthread::Kids::default(),
            helpers: Default::default(),
            helpers_asked: Default::default(),
            helper_servers: Default::default(),
            script_servers: Default::default(),
            allow_servers: Default::default(),
            flow: flow::Flow::default(),
            work: Default::default(),
            work_open: Default::default(),
            work_held: None,
            work_more: None,
            below: Default::default(),
            usage: HashMap::new(),
            tools: session::Tools::default(),
            limits: limits::Limits::new(window.is_window_active()),
            loading: false,
            error: None,
            input,
            unsent: Default::default(),
            outbox: Default::default(),
            edits: Default::default(),
            review: Default::default(),
            host_sel,
            project_sel,
            pick: modelpick::PickState::new(window, cx),
            agents: HashMap::new(),
            agents_loading: Default::default(),
            models: HashMap::new(),
            models_loading: Default::default(),
            cmds: HashMap::new(),
            cmds_loading: HashSet::new(),
            draft: None,
            last_provider: Provider::ClaudeCode,
            pasted: Default::default(),
            came: Default::default(),
            side_list: ListState::new(0, ListAlignment::Top, px(300.)),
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
            tl_laid: Default::default(),
            turn_errors: Default::default(),
            faults: Default::default(),
            asked: Default::default(),
        };
        // Tests have folders of their own.
        if !cfg!(test) {
            app.load_unsent(&unsent_dir);
        }
        app.restore_seen();
        // "Last seen" is of a computer that was still there at the end.
        cx.on_app_quit(|app: &mut Self, _| {
            let there = app.envs.iter().filter(|e| e.connected());
            let there: Vec<_> = there.map(|e| e.cfg.id.clone()).collect();
            for env in there {
                app.remember_seen(&env);
            }
            async {}
        })
        .detach();
        app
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
        match project {
            Some(p) => self.env_of_project(p),
            None => self.env(&self.add_env).unwrap_or(&self.envs[0]),
        }
    }

    pub(crate) fn env(&self, id: &str) -> Option<&env::Env> {
        self.envs.iter().find(|e| e.cfg.id == id)
    }

    pub(crate) fn env_mut(&mut self, id: &str) -> Option<&mut env::Env> {
        self.envs.iter_mut().find(|e| e.cfg.id == id)
    }

    /// The environment a project lives in (Local while unknown, and for the orchestrator's).
    pub(crate) fn env_of_project(&self, p: &ProjectId) -> &env::Env {
        self.project_env
            .get(p)
            .and_then(|id| self.env(id))
            .unwrap_or(&self.envs[0])
    }

    /// The project with this id. `None` for "No project": nothing names it beside a thread.
    pub(crate) fn project(&self, id: &ProjectId) -> Option<&Project> {
        self.projects
            .iter()
            .find(|p| &p.id == id && p.main_thread().is_some())
    }

    /// The projects a new thread in `env` can be for, "No project" first.
    pub(crate) fn projects_on(&self, env: &env::EnvId) -> Vec<&Project> {
        let its = |p: &&Project| self.project_env.get(&p.id) == Some(env);
        let mut list: Vec<_> = self.projects.iter().filter(its).collect();
        list.sort_by_key(|p| p.main_thread().is_some());
        list
    }

    /// The main thread of a project, for "No project" the newest one.
    pub(crate) fn leading_thread(&self, p: &Project) -> Option<ThreadId> {
        let newest = || {
            let its = self.threads.iter().filter(|t| t.project_id == p.id);
            its.filter(|t| t.parent_id.is_none() && !t.archived)
                .max_by_key(|t| t.updated_at)
                .map(|t| &t.id)
        };
        // What is kept of a computer that is off names a thread that is not here.
        let main = p.main_thread().filter(|_| !self.kept_only(&p.id));
        main.or_else(newest).cloned()
    }

    /// The thread to open when none is asked for.
    pub(crate) fn first_thread(&self) -> Option<ThreadId> {
        self.projects.iter().find_map(|p| self.leading_thread(p))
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
            | Request::StartThread(Unsent {
                to: MessageTo::New(project_id),
                ..
            })
            | Request::StartWithFiles {
                start:
                    Unsent {
                        to: MessageTo::New(project_id),
                        ..
                    },
                ..
            }
            | Request::Upload {
                to: MessageTo::New(project_id),
                ..
            }
            | Request::FindFiles {
                to: MessageTo::New(project_id),
                ..
            }
            | Request::ReadAttached {
                to: MessageTo::New(project_id),
                ..
            }
            | Request::SetProjectFolders { project_id, .. }
            | Request::RenameProject { project_id, .. }
            | Request::SetProjectSteering { project_id, .. }
            | Request::SetProjectRuns { project_id, .. }
            | Request::SetProjectActions { project_id, .. }
            | Request::SetProjectSetup { project_id, .. }
            | Request::SuggestActions { project_id }
            | Request::ForgetActionsTrust { project_id }
            | Request::SetUpdateMethod { project_id, .. }
            | Request::SetProjectSingleThread { project_id, .. }
            | Request::RemoveProjectStashed { project_id, .. } => Some(project_id.clone()),
            // An automation can be for another computer than the open thread's.
            Request::SaveAutomation(a) => Some(a.project_id.clone()),
            Request::DraftAutomation { project_id, .. } => Some(project_id.clone()),
            Request::DeleteAutomation { id }
            | Request::RunAutomation { id }
            | Request::SetAutomationOptions { id, .. } => {
                let found = self.automations.iter().find(|a| &a.id == id);
                found.map(|a| a.project_id.clone())
            }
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
                this.update_at(cx, |app, window, cx| {
                    if let Some(e) = app.env_mut(&env_id) {
                        e.harnesses = Some(list);
                        // Ask again after a reconnect: the server may have changed.
                        e.defaults.clear();
                    }
                    // The harness select marks what this environment lacks.
                    app.sync_selects(window, cx);
                    app.ready_look(false, cx);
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
        let from = self.unsent.to.clone();
        cx.spawn(async move |this, cx| {
            let reply = rx.recv().await.ok();
            this.update(cx, |app, cx| {
                crate::fault::asked_in(from, cx);
                done(app, reply, cx);
                crate::fault::asked_in(None, cx);
            })
            .ok();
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
        let env = self.route(&req).cfg.id.clone();
        self.request_to(&env, req, window, cx, done);
    }

    /// Like `request_in`, to this environment, whatever thread is open.
    pub(crate) fn request_to(
        &self,
        env: &str,
        req: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Option<Reply>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(rx) = self.env(env).and_then(|e| e.dispatch(req)) else {
            return;
        };
        let (asks, main) = (window.window_handle(), self.main);
        let from = self.unsent.to.clone();
        cx.spawn(async move |this, cx| {
            let reply = rx.recv().await.ok();
            // A tool's window can close meanwhile.
            let open = cx.update(|cx| cx.windows().contains(&asks));
            let window = if open { asks } else { main };
            let _ = window.update(cx, |_, window, cx| {
                this.update(cx, |app, cx| {
                    crate::fault::asked_in(from, cx);
                    done(app, reply, window, cx);
                    crate::fault::asked_in(None, cx);
                })
            });
        })
        .detach();
    }

    pub(crate) fn select(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let there = id.clone();
        if self.to_main(window, cx, |app, window, cx| app.select(there, window, cx)) {
            return;
        }
        if self.selected.as_ref() != Some(&id) {
            self.fault_leave(cx);
        }
        let Some(typed) = self.write_to(MessageTo::Thread(id.clone()), window, cx) else {
            return;
        };
        self.leave_thread(Some(&id), cx);
        self.leave_find(cx);
        // One thread's page in Observability goes where the sidebar goes.
        if self.view == View::Overview && self.observe.thread.is_some() {
            self.observe_thread(id.clone(), None, window, cx);
        }
        self.selected = Some(id);
        self.draft = None;
        self.tl = TimelineState::default();
        self.diagrams.clear(cx);
        self.turns.clear();
        self.latest = None;
        self.diff.reset();
        self.ws = git::WsDraft::default();
        self.put_setup(&typed, window, cx);
        self.load(cx);
        self.fetch_turns(window, cx);
        self.fetch_git(cx);
        self.files_sync(window, cx);
        self.code_sync(cx);
        self.pad_sync(window, cx);
        self.runs_sync(cx);
        self.addresses_sync(cx);
        self.tools_sync(cx);
        self.takeover_sync(window, cx);
        self.pull_sync(cx);
        self.below_sync(cx);
        cx.notify();
    }

    /// Show the composer's host, project, harness, model and permission mode in its selects.
    fn sync_selects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.to_main(window, cx, Self::sync_selects) {
            return;
        }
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
        let names = opts(self.projects_on(&env).iter().map(|p| p.name.as_str()));
        // A computer that is off cannot be picked for the project it has a part of.
        let off: HashSet<&env::EnvId> = self
            .envs
            .iter()
            .filter(|e| !e.connected() && self.joined.is_joined(&v.project_id))
            .filter(|e| self.member_on(&v.project_id, &e.cfg.id).is_some())
            .map(|e| &e.cfg.id)
            .collect();
        let hosts: Vec<composer::Opt> = self
            .envs
            .iter()
            .map(|e| composer::Opt {
                dot: e.connected(),
                disabled: off.contains(&e.cfg.id),
                ..composer::Opt::new(e.cfg.name.as_str())
            })
            .chain([composer::Opt::new(composer::ADD_HOST)])
            .collect();
        self.project_sel.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(names), window, cx);
            if let Some(p) = &project {
                s.set_selected_value(p, window, cx);
            }
        });
        self.sync_models(&Seat::Main, window, cx);
        self.sync_agents(&Seat::Main, window, cx);
        // Warm the composer completions before the first `/`, `@` or `$`.
        self.fetch_commands(&Seat::Main, false, cx);
        self.sync_box_mode(&Seat::Main, window, cx);
        let host = SharedString::from(self.env_of_project(&v.project_id).cfg.name.clone());
        self.host_sel.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(hosts), window, cx);
            s.set_selected_value(&host, window, cx)
        });
        self.sync_places(window, cx);
        self.sync_diff_base(window, cx);
        let base = self.base_label();
        let items = git::branch_opts(&self.branches, base.as_deref());
        self.base_sel.update(cx, |s, cx| {
            s.set_items(items, window, cx);
            if let Some(b) = base {
                s.set_selected_value(&SharedString::from(b), window, cx);
            }
        });
    }

    /// What the picker of the workspace offers now.
    fn ws_places(&self) -> Vec<&'static str> {
        if self.can_new_worktree() {
            vec![git::LOCAL, git::NEW_WORKTREE]
        } else if self.can_move() {
            vec![git::LOCAL, moving::OWN]
        } else {
            vec![self.ws_label()]
        }
    }

    fn sync_places(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ws_items = self.ws_places();
        let (items, now) = (opts(self.ws_items.iter().copied()), self.ws_label());
        self.ws_sel.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(items), window, cx);
            s.set_selected_value(&SharedString::from(now), window, cx);
        });
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.widgets_sync(cx);
        let Some(id) = self.selected.clone() else {
            return;
        };
        self.loading = true;
        self.kids.tl.clear();
        self.kids.brief.clear();
        self.kids.turns.clear();
        self.helpers_asked.clear();
        let open = id.clone();
        // Before all else, so that the chat does not wait for its sub-threads.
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
                app.fault_restore();
                app.stick_bottom();
                app.seek(cx);
                cx.notify();
            },
        );
        self.load_kids(cx);
        self.look_at_brought(&open, cx);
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
                if app.tl.first_id != Some(before) {
                    app.seek(cx);
                }
                cx.notify();
            },
        );
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.send_as(false, window, cx);
    }

    /// `other`: while a turn runs, steer it where Enter would queue, and the other way round.
    fn send_as(&mut self, other: bool, window: &mut Window, cx: &mut Context<Self>) {
        // While a draft's first message is on its way, the next one waits in the box.
        let ready = !self.cview().is_some_and(|v| v.starting());
        if let Some(to) = self.unsent.to.clone().filter(|_| ready) {
            self.send_typed(&to, other, window, cx);
        }
    }

    /// The send button and Ctrl+Enter of a box.
    fn send_from(&mut self, seat: &Seat, other: bool, window: &mut Window, cx: &mut Context<Self>) {
        match seat {
            Seat::Main => self.send_as(other, window, cx),
            Seat::Panel(id) => self.send_typed(&MessageTo::Thread(id.clone()), other, window, cx),
        }
    }

    /// Send what is typed for a thread.
    fn send_typed(
        &mut self,
        to: &MessageTo,
        other: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut u = self.typed(to, cx);
        u.text = u.text.trim().to_owned();
        let live = self.connected();
        let keeps = self.keeps_messages(to);
        if (u.is_empty() && !self.has_attached(to)) || (!live && !keeps) {
            return;
        }
        // Bunshn's own commands are no messages: they are not kept.
        let own = self.own_command(&u);
        if own && !live {
            let note = Notification::info("That needs a connection");
            return window.push_notification(note, cx);
        }
        let kept = keeps && !own;
        if (kept && self.starts_later(to)) || self.attach_blocks(to, window, cx) {
            return;
        }
        // It stays in the box, and the line above says why.
        if let (false, Some((env, provider))) = (own, self.signed_out_of(to)) {
            return self.limits_ask(&env, provider, true, true, cx);
        }
        if let Some(p) = self.project_of(to).cloned() {
            self.note_used(&p);
        }
        if !kept {
            // Before the message, on the same connection.
            self.tell_pasted(to, cx);
            // The server keeps the text until it has the message, whatever happens in between.
            self.save_unsent(cx);
        }
        self.pad_seen(cx);
        self.fault_leave(cx);
        if self.send_settle(&u, window, cx) {
            return;
        }
        if self.send_aside(&u, window, cx) {
            return;
        }
        if !kept {
            self.put_typed(Unsent::nothing(to.clone()), window, cx);
        }
        if let (MessageTo::Thread(id), "/mcp", true) = (to, u.text.as_str(), u.files.is_empty()) {
            return self.refresh_tools(id.clone(), cx);
        }
        if self.send_goal(&u, window, cx) {
            return;
        }
        let steer = match to {
            MessageTo::Thread(id) => self.busy_action(id, &u.text, other),
            _ => None,
        };
        let steer = !matches!(steer, None | Some(flow::Busy::Queue));
        match kept {
            true => self.outbox_add(u, steer, window, cx),
            false => self.send_with(u, steer, window, cx),
        }
    }

    /// What is typed is a command of Bunshn's own, which needs a connection.
    fn own_command(&self, u: &Unsent) -> bool {
        let alone = matches!(u.to, MessageTo::Thread(_)) && u.files.is_empty();
        u.text == "/settle"
            || (matches!(u.to, MessageTo::Thread(_)) && flow::side_question(&u.text).is_some())
            || (alone && (u.text == "/mcp" || bunshn_client::goals::command(&u.text).is_some()))
    }

    /// Send a message, or queue it while a turn runs. The first one of a new thread makes the
    /// thread. If that fails or the reply is lost, the text goes back into its box.
    fn send_message(&mut self, u: Unsent, window: &mut Window, cx: &mut Context<Self>) {
        match self.keeps_messages(&u.to) {
            true => self.outbox_add(u, false, window, cx),
            false => self.send_with(u, false, window, cx),
        }
    }

    /// [`Self::send_message`]. `steer`: a running turn takes it at once.
    fn send_with(&mut self, u: Unsent, steer: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.arranged.said();
        let starts = !matches!((&u.to, &u.setup), (MessageTo::Thread(_), None));
        let queue = match &u.to {
            MessageTo::Thread(id) => {
                let busy = |t: &Thread| &t.id == id && t.status != ThreadStatus::Idle;
                self.threads.iter().any(busy)
            }
            _ => false,
        };
        let req = bunshn_client::unsent::send_request(&u, queue, steer);
        // Also for one that was kept, whose draft may not be on screen now.
        let here = self.draft.as_ref().is_some_and(|d| d.to() == u.to);
        if here && !matches!(u.to, MessageTo::Thread(_)) {
            // Shown at once: a worktree and an agent can take a while.
            let names: Vec<_> = u.files.iter().map(|f| f.name.clone()).collect();
            let shown = bunshn_protocol::with_attachments(&names, &u.text);
            let shown = timeline::Item::message(Role::User, shown, timeline::now_ms());
            self.tl.items.push(shown);
        }
        self.unsent.saved.sending(&u.to);
        let reply = self.start_in_steps(&u, cx).or_else(|| self.dispatch(req));
        cx.spawn_in(window, async move |this, cx| {
            let reply = match reply {
                Some(rx) => rx.recv().await.ok(),
                None => None,
            };
            this.update_at(cx, |app, window, cx| {
                app.unsent.saved.sent(&u.to);
                app.outbox_sent_before(&u.to, window, cx);
                match reply {
                    Some(Ok(Response::Thread(t))) => return app.started(&u, t, window, cx),
                    Some(Ok(_)) => return,
                    Some(Err(e)) if starts => {
                        let note = format!("Could not start the thread: {e}");
                        app.failed_in(Some(u.to.clone()), note, window, cx);
                    }
                    other => app.on_reply_in(Some(u.to.clone()), other, cx),
                }
                if app.starts_here(&u) {
                    app.tl = TimelineState::default();
                }
                app.restore(u, window, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The draft on screen shows this message, on its way.
    fn starts_here(&self, u: &Unsent) -> bool {
        self.draft.as_ref().is_some_and(|d| d.to() == u.to)
            && self
                .tl
                .last_prompt()
                .is_some_and(|p| bunshn_protocol::split_attachments(p).1 == u.text.as_str())
    }

    /// A new thread has its first message: show it, unless the user has moved on.
    fn started(&mut self, u: &Unsent, t: Thread, window: &mut Window, cx: &mut Context<Self>) {
        let id = t.id.clone();
        // Events may have said more about it already.
        if !self.threads.iter().any(|x| x.id == id) {
            self.threads.push(t);
        }
        if self.settings.draft_extras.contains(&u.to) {
            self.settings.draft_extras.retain(|to| *to != u.to);
            self.write_settings();
        }
        if !self.starts_here(u) {
            return;
        }
        self.draft = None;
        // What was typed since is for this thread.
        self.readdress(MessageTo::Thread(id.clone()), window, cx);
        let shown = std::mem::take(&mut self.tl);
        self.select(id, window, cx);
        // Until the thread's own chat is loaded.
        self.tl = shown;
    }

    /// Queue a request whose only interesting reply is an error.
    fn fire(&self, req: Request, cx: &mut Context<Self>) {
        self.request(req, cx, |app, reply, cx| app.on_reply(reply, cx));
    }

    fn on_reply(&mut self, reply: Option<Reply>, cx: &mut Context<Self>) {
        let from = crate::fault::asked_from(cx).or_else(|| self.unsent.to.clone());
        self.on_reply_in(from, reply, cx);
    }

    /// `from`: what was open as the user asked for it.
    fn on_reply_in(
        &mut self,
        from: Option<MessageTo>,
        reply: Option<Reply>,
        cx: &mut Context<Self>,
    ) {
        match reply {
            Some(Ok(_)) => return,
            Some(Err(e)) => self.error = Some(e),
            // Not `error`: the reconnect clears that.
            None => self.reply_lost.push(from),
        }
        cx.notify();
    }

    /// The chat has more text, or a terminal more output. That is for the main window alone: it draws
    /// again, while `cx.notify` would draw every window for each word.
    pub(crate) fn draw_chat(&self, cx: &mut Context<Self>) {
        self.chat_text.update(cx, |_, cx| cx.notify());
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
                    self.draw_text(None, cx);
                }
            } else if self.kids.panes.has(thread_id)
                && let Some(kid) = self.kids.tl.get_mut(thread_id)
            {
                kid.reasoning(text);
                let last = kid.thinking.last();
                let draws = last.is_some_and(|t| t.open || t.text == *text);
                let key = panes::Key::Thread(thread_id.clone());
                if draws && self.pane_in_sight(&key, cx) {
                    self.draw_text(Some(key), cx);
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
            self.draw_text(None, cx);
        } else if self.kids.panes.has(&thread_id)
            && let Some(kid) = self.kids.tl.get_mut(&thread_id)
        {
            kid.delta(&message_id, &text);
            // Out of sight it is kept, and drawn once it is seen.
            let key = panes::Key::Thread(thread_id);
            if self.pane_in_sight(&key, cx) {
                self.draw_text(Some(key), cx);
            }
        }
    }

    /// What the servers said since the last time.
    fn hear(
        &mut self,
        batch: Vec<(env::EnvId, NetEvent)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let only_chat = batch.iter().all(|(_, ev)| settings_window::only_chat(ev));
        for (env, ev) in batch {
            self.apply(env, ev, window, cx);
        }
        if only_chat {
            self.is_only_chat(cx);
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
        match &ev {
            NetEvent::Event(ev) => self.below_hears(ev),
            NetEvent::Status(_) | NetEvent::Snapshot(_) => self.below_unknown(&env_id),
            _ => {}
        }
        match ev {
            NetEvent::Version(v) => {
                // A server that has them says so again.
                self.agent_limits.remove(&env_id);
                self.code_mode.remove(&env_id);
                self.look_servers.remove(&env_id);
                self.skill_servers.remove(&env_id);
                self.helper_servers.remove(&env_id);
                self.script_servers.remove(&env_id);
                self.observe.servers.remove(&env_id);
                self.widgets_lost(&env_id);
                self.allow_servers.remove(&env_id);
                self.forget_automations_server(&env_id);
                self.forget_facts_server(&env_id);
                if let Some(e) = self.env_mut(&env_id) {
                    e.version = Some(v);
                    (e.runs, e.lists, e.failed) = Default::default();
                }
            }
            NetEvent::Token(new) => {
                // Both copies: the live environment and the one saved in `desktop.json`.
                let saved = self.settings.environments.iter_mut();
                let live = self.envs.iter_mut().map(|e| &mut e.cfg);
                for cfg in saved.chain(live).filter(|c| c.id == env_id) {
                    if let env::Kind::Quic { token, .. } = &mut cfg.kind {
                        token.0.clone_from(&new);
                    }
                }
                self.save_settings();
            }
            NetEvent::Status(s) => {
                let was_there = self.env(&env_id).is_some_and(|e| e.connected());
                if let Some(e) = self.env_mut(&env_id) {
                    e.status = s;
                }
                if was_there && !self.env(&env_id).is_some_and(|e| e.connected()) {
                    // When it was last seen.
                    self.remember_seen(&env_id);
                    self.forget_facts_server(&env_id);
                }
                match self.env(&env_id).is_some_and(|e| e.connected()) {
                    true => self.outbox_connected(&env_id),
                    false => {
                        let gone = matches!(
                            self.env(&env_id).map(|e| &e.status),
                            Some(net::Status::Disconnected(_))
                        );
                        self.outbox_disconnected(&env_id, gone);
                    }
                }
                if !self.env(&env_id).is_some_and(|e| e.connected()) {
                    self.helper_servers.remove(&env_id);
                    self.script_servers.remove(&env_id);
                    self.observe.servers.remove(&env_id);
                    self.widgets_lost(&env_id);
                    self.allow_servers.remove(&env_id);
                    self.forget_automations_server(&env_id);
                    self.forget_asked(&env_id);
                }
                self.ask_remotes(cx);
                if self.env(&env_id).is_some_and(|e| e.connected()) {
                    self.pads_back(&env_id, window, cx);
                    self.memory_changed(cx);
                    self.tell_of_memory(&env_id, window, cx);
                    self.upload_waiting(&env_id, window, cx);
                    self.fetch_harnesses(env_id.clone(), window, cx);
                    self.overview_queue(cx);
                    self.send_auto_archive(Some(&env_id));
                    if env_id == self.envs[0].cfg.id {
                        update::works();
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
                    self.pull_sync(cx);
                    self.files_sync(window, cx);
                    self.code_sync(cx);
                    self.pad_sync(window, cx);
                    self.runs_sync(cx);
                    self.addresses_sync(cx);
                    self.sync_agents(&Seat::Main, window, cx);
                    self.sync_models(&Seat::Main, window, cx);
                }
                if self.env(&env_id).is_some_and(|e| e.connected()) {
                    self.terminals_back(&env_id, cx);
                    // Not with the snapshot: what is asked before this is dropped, and a short
                    // break brings none.
                    self.edits_live(&env_id, window, cx);
                }
            }
            NetEvent::Snapshot(Snapshot {
                projects,
                threads,
                automations,
                queued,
                limited,
                auto_resume,
                stashes,
                setups,
                goals,
                goal_cap,
                merges,
                rebased,
            }) => {
                self.put_stashes(&env_id, stashes);
                self.put_merges(&env_id, merges);
                self.put_rebased(&env_id, rebased);
                let ids: HashSet<ThreadId> = threads.iter().map(|t| t.id.clone()).collect();
                self.queued.retain(|id, _| !ids.contains(id));
                self.flow.suggested.retain(|id, _| !ids.contains(id));
                self.put_stops(&ids, limited);
                self.put_setups(&ids, setups);
                self.put_goals(&ids, goals);
                if let Some(e) = self.env_mut(&env_id) {
                    e.auto_resume = auto_resume;
                    e.goal_cap = goal_cap;
                }
                for p in queued {
                    self.queued.entry(p.thread_id.clone()).or_default().push(p);
                }
                self.replace_env_state(&env_id, projects, threads);
                self.remember_seen(&env_id);
                self.outbox_check(&env_id, window, cx);
                // Keep the other environments' automations.
                let envs = &self.project_env;
                self.automations
                    .retain(|a| envs.get(&a.project_id).is_some_and(|e| *e != env_id));
                self.automations.extend(automations);
                if self.selected.is_none()
                    && self.draft.is_none()
                    && let Some(id) = self.first_thread()
                {
                    self.write_to(MessageTo::Thread(id.clone()), window, cx);
                    self.selected = Some(id);
                    self.sync_selects(window, cx);
                } else if self.first_thread().is_none() {
                    self.open_first_draft(window, cx);
                }
            }
            NetEvent::Unsent(list) => return self.unsent_listed(&env_id, list, window, cx),
            // A remote ask: only the app that started the server that says so restarts.
            NetEvent::Ephemeral(ev @ EphemeralEvent::RunDefaults(_)) => {
                if let Some(e) = self.env_mut(&env_id) {
                    e.runs.hear(&ev);
                }
                cx.notify();
            }
            NetEvent::Ephemeral(EphemeralEvent::AgentLimits(limits)) => {
                self.agent_limits.insert(env_id, limits);
                cx.notify();
            }
            NetEvent::Ephemeral(EphemeralEvent::CodeMode { on, barred }) => {
                self.code_mode.insert(env_id, (on, barred));
                cx.notify();
            }
            NetEvent::Ephemeral(EphemeralEvent::ComputerLook { look, seed }) => {
                self.hear_look(env_id, looks::Told { look, seed }, cx);
            }
            NetEvent::Ephemeral(EphemeralEvent::TakesMessages { days }) => {
                self.outbox.list.takes_for(&env_id, days);
                self.outbox_run(&env_id, window, cx);
            }
            NetEvent::Heard => {
                if self.outbox.list.heard(&env_id) {
                    self.outbox_run(&env_id, window, cx);
                }
            }
            NetEvent::Ephemeral(EphemeralEvent::ListsSkills) => {
                self.skill_servers.insert(env_id);
                cx.notify();
            }
            NetEvent::Ephemeral(EphemeralEvent::ShowsHelpers) => {
                self.helpers_shown_by(env_id, cx);
            }
            NetEvent::Ephemeral(EphemeralEvent::ProjectLinks(said)) => {
                self.links_told(env_id, said, cx)
            }
            NetEvent::Ephemeral(EphemeralEvent::TellsProjects) => {
                self.tells_projects(env_id, cx);
            }
            NetEvent::Ephemeral(EphemeralEvent::AllowedChanged) => {
                self.allowed_changed(env_id, cx);
            }
            NetEvent::Ephemeral(EphemeralEvent::TakesLayout) => self.takes_layout(env_id, cx),
            NetEvent::Ephemeral(EphemeralEvent::FindsAddresses) => {
                return self.finds_addresses(env_id, cx);
            }
            NetEvent::Ephemeral(EphemeralEvent::ArrangeLayout {
                ask,
                thread_id,
                change,
            }) => self.arrange_asked(&env_id, ask, &thread_id, &change, window, cx),
            NetEvent::Ephemeral(EphemeralEvent::TracksAutomations) => {
                self.tracks_automations(env_id, cx);
            }
            NetEvent::Ephemeral(EphemeralEvent::ShowsFigures) => {
                self.observe.servers.insert(env_id);
                self.observe_load(cx);
                cx.notify();
            }
            NetEvent::Ephemeral(EphemeralEvent::FailedTurns(failed)) => {
                self.faults_told(&env_id, failed, cx);
            }
            NetEvent::Ephemeral(EphemeralEvent::RunsScripts) => {
                self.script_servers.insert(env_id);
                cx.notify();
            }
            NetEvent::Ephemeral(
                ev @ (EphemeralEvent::ShowsWidgets { .. }
                | EphemeralEvent::WidgetChanged { .. }
                | EphemeralEvent::WidgetGone { .. }),
            ) => return self.widgets_heard(env_id, &ev, cx),
            NetEvent::Ephemeral(EphemeralEvent::HelperChanged { thread_id, helper }) => {
                return self.helper_changed(thread_id, helper, cx);
            }
            NetEvent::Ephemeral(EphemeralEvent::RestartToUpdate) => {
                if env_id == self.envs[0].cfg.id && net::owns_server() {
                    self.updates.asked = Some(std::time::Instant::now());
                    self.restart_if_asked(window, cx);
                }
            }
            NetEvent::Ephemeral(EphemeralEvent::UnsentChanged(u)) => {
                return self.unsent_changed(u, false, window, cx);
            }
            NetEvent::Ephemeral(EphemeralEvent::ScratchChanged { thread_id, page }) => {
                return self.in_tool(PanelTab::Scratch, window, cx, move |app, window, cx| {
                    app.pad_page(&thread_id, page, false, window, cx)
                });
            }
            NetEvent::Ephemeral(EphemeralEvent::ScratchDeleted { thread_id, id }) => {
                return self.pad_gone(&thread_id, id, window, cx);
            }
            NetEvent::Ephemeral(EphemeralEvent::Shown { thread_id, place }) => {
                return self.agent_shows(&thread_id, place, cx);
            }
            NetEvent::Ephemeral(EphemeralEvent::RunChanged { thread_id, run }) => {
                return self.run_changed(thread_id, run, cx);
            }
            NetEvent::Ephemeral(EphemeralEvent::PromptSuggested { thread_id, text }) => {
                return self.suggested(thread_id, text, cx);
            }
            NetEvent::Ephemeral(EphemeralEvent::PlanLimitsChanged(l)) => {
                return self.limits_got(&env_id, l, cx);
            }
            NetEvent::Ephemeral(EphemeralEvent::VoiceProgress(s)) => {
                return self.voice_progress(&env_id, s, cx);
            }
            NetEvent::Ephemeral(EphemeralEvent::RunRemoved { thread_id, id }) => {
                return self.run_removed(thread_id, id, window, cx);
            }
            NetEvent::Ephemeral(EphemeralEvent::FileChanged {
                thread_id,
                path,
                version,
            }) => {
                return self.file_changed((thread_id, path), version, window, cx);
            }
            NetEvent::Ephemeral(ev) => return self.apply_ephemeral(ev, cx),
            NetEvent::Event(Event::ProjectAdded(p) | Event::ProjectUpdated(p))
                if !remote::shown(&env_id, &p.id) => {}
            NetEvent::Event(Event::ThreadCreated(t) | Event::ThreadUpdated(t))
                if !remote::shown(&env_id, &t.project_id) => {}
            NetEvent::Event(Event::ProjectAdded(p) | Event::ProjectUpdated(p)) => {
                self.put_project(env_id.clone(), p);
                self.remember_seen(&env_id);
                self.ask_remotes(cx);
                self.sync_selects(window, cx);
            }
            NetEvent::Event(Event::ThreadCreated(t) | Event::ThreadUpdated(t)) => {
                self.automation_thread_changed(&t, cx);
                let is_selected = self.selected.as_ref() == Some(&t.id);
                let on_show = is_selected || t.parent_id == self.selected;
                // Delegated by the open chat just now: its panel opens by itself.
                let new = t.parent_id == self.selected
                    && self.selected.is_some()
                    && bunshn_client::workers::is_worker(&t)
                    && !t.archived
                    && !self.threads.iter().any(|x| x.id == t.id);
                let id = new.then(|| t.id.clone());
                let had = self.has_threads();
                upsert(&mut self.threads, t, |t| &t.id);
                self.outbox_check(&env_id, window, cx);
                // The first one here: the tool panel does not turn to it by itself.
                if !had && self.has_threads() {
                    self.settings.places.stay_off(PanelTab::Thread);
                }
                self.load_kids(cx);
                if let Some(id) = id {
                    self.in_window(self.main, cx, |app, window, cx| {
                        app.ensure_panes(window, cx);
                        app.open_by_itself(id, window, cx);
                    });
                }
                if is_selected {
                    self.sync_selects(window, cx);
                    self.takeover_sync(window, cx);
                }
                if on_show {
                    self.pull_sync(cx);
                }
            }
            NetEvent::Event(Event::AutomationSaved(a)) => {
                self.apply_automation(a);
                self.await_logs(cx);
            }
            NetEvent::Event(Event::AutomationDeleted { id }) => {
                self.automation_deleted(&id);
            }
            NetEvent::Event(Event::ThreadDeleted { thread_id }) => {
                self.edits_of_gone(&thread_id);
                self.thread_deleted(&thread_id, window, cx);
                self.outbox_check(&env_id, window, cx);
            }
            NetEvent::Event(Event::ProjectRemoved { project_id }) => {
                self.project_removed(&project_id, window, cx);
                self.outbox_check(&env_id, window, cx);
            }
            NetEvent::Event(Event::LimitStopChanged { thread_id, stop }) => {
                let was = self.stop_changed(thread_id.clone(), stop);
                self.notify_limit(&thread_id, was, window, cx);
            }
            NetEvent::Event(Event::SetupChanged { thread_id, setup }) => {
                self.setup_changed(thread_id, setup);
            }
            NetEvent::Event(Event::SharedActionsChanged { project_id }) => {
                self.trust_changed(&project_id, cx);
            }
            NetEvent::Event(Event::AutoResumeChanged { on }) => {
                if let Some(e) = self.env_mut(&env_id) {
                    e.auto_resume = on;
                }
            }
            NetEvent::Event(Event::GoalChanged { thread_id, goal }) => {
                let was = self.goal_changed(thread_id.clone(), goal);
                self.notify_goal(&thread_id, was, window, cx);
            }
            NetEvent::Event(Event::GoalRound {
                thread_id,
                round,
                cents,
                tokens,
            }) => self.goal_round(&thread_id, round, cents, tokens),
            NetEvent::Event(Event::GoalDefaultsChanged(cap)) => {
                if let Some(e) = self.env_mut(&env_id) {
                    e.goal_cap = cap;
                }
            }
            NetEvent::Event(Event::QueueChanged { thread_id, prompts }) => {
                self.queue_changed(thread_id, prompts, window, cx);
            }
            NetEvent::Event(Event::StashesChanged {
                project_id,
                stashes,
            }) => self.stashes_changed(&project_id, stashes, cx),
            NetEvent::Event(Event::MergesChanged { project_id, merges }) => {
                self.merges_changed(&project_id, merges, window, cx);
            }
            NetEvent::Event(Event::RebasedChanged {
                project_id,
                rebased,
            }) => self.rebased_changed(&project_id, rebased, cx),
            NetEvent::Event(Event::GitStatusChanged { thread_id, status }) => {
                let shown = self.selected.as_ref() == Some(&thread_id);
                let branch = self.git.get(&thread_id).map(|g| &g.branch);
                if shown && branch != Some(&status.branch) {
                    self.fetch_branch_list(false, cx);
                }
                if shown {
                    self.look_at_brought(&thread_id, cx);
                }
                self.git.insert(thread_id, status);
                if shown && self.diff.view.git() {
                    self.refresh_diff(cx);
                }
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
                    self.observe_heard(thread_id, cx);
                }
                if self.selected.as_ref() == Some(thread_id) {
                    match &ev {
                        // The diff compares checkpoints, so a reverted file stays listed; mark it.
                        Event::FilesReverted { paths, .. } => {
                            self.diff.reverted.extend(paths.iter().cloned())
                        }
                        Event::ThreadRewound { .. } => self.diff.forget_reverts(),
                        _ => {}
                    }
                    self.fetch_turns(window, cx);
                    self.look_at_brought(thread_id, cx);
                    // A turn, revert or rewind changed files on disk.
                    self.files.stale |= self.files.thread.as_ref() == Some(thread_id);
                    self.agent_acted(thread_id, window, cx);
                    self.code.stale |= self.code.thread.as_ref() == Some(thread_id);
                    self.reload_stale(window, cx);
                } else if self.kids.turns.contains_key(thread_id) {
                    self.load_kid_turns(thread_id.clone(), cx);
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
                    | Event::HandedOver { thread_id, .. }
                    | Event::NoteChanged { thread_id, .. }
                    | Event::TurnCompleted { thread_id, .. } => thread_id.clone(),
                    _ => return,
                };
                self.memory_event(&ev, cx);
                if let Event::ToolCallFinished { .. } = &ev {
                    self.agent_acted(&thread_id, window, cx);
                }
                if matches!(
                    ev,
                    Event::TurnStarted { .. } | Event::MessageAppended { .. }
                ) {
                    self.flow.suggested.remove(&thread_id);
                }
                if let Event::HandedOver { handoff, .. } = &ev {
                    self.handed_over(&thread_id, handoff.id, window, cx);
                }
                if let Event::TurnCompleted { turn_id, error, .. } = &ev
                    && let Some(error) = error
                {
                    self.turn_errors.insert(turn_id.clone(), error.clone());
                    self.fault_heard(&thread_id, error, cx);
                }
                if let Event::TurnCompleted { .. } = &ev {
                    self.faults.trying.remove(&thread_id);
                }
                if let Event::TurnStarted { .. } = &ev {
                    self.faults.failed.remove(&thread_id);
                }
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
                // `/clear` emptied the context: how full it was is stale.
                if matches!(&ev, Event::MessageAppended { role: Role::System, text, .. }
                    if text == bunshn_protocol::CONTEXT_CLEARED)
                {
                    self.usage.remove(&thread_id);
                    if self.selected.as_ref() == Some(&thread_id) {
                        self.fetch_turns(window, cx);
                    }
                    self.overview_queue(cx);
                }
                if matches!(ev, Event::TurnCompleted { .. }) {
                    let ran = self.threads.iter().find(|t| t.id == thread_id);
                    if let Some(p) = ran.map(|t| t.provider) {
                        self.limits_ask(&env_id, p, false, false, cx);
                    }
                    if self.selected.as_ref() == Some(&thread_id) {
                        self.fetch_tools(thread_id.clone(), false, cx);
                    }
                }
                if matches!(
                    ev,
                    Event::TurnStarted { .. }
                        | Event::ApprovalRequested { .. }
                        | Event::ApprovalResolved { .. }
                ) {
                    self.overview_queue(cx);
                }
                self.observe_heard(&thread_id, cx);
                if let Event::ApprovalResolved { approval_id, .. } = &ev {
                    let begun = MessageTo::Answer(thread_id.clone(), approval_id.clone());
                    self.unsent.texts.remove(&begun);
                }
                let acted = match &ev {
                    Event::ToolCallFinished { call_id, ok, .. } => {
                        Some(ok.then(|| call_id.clone()))
                    }
                    Event::TurnCompleted { .. } => Some(None),
                    _ => None,
                };
                let over = matches!(ev, Event::TurnCompleted { .. });
                self.notify_event(&ev, window, cx);
                // A change to the open helper may have been lost: ask as its call ends.
                if let Event::ToolCallFinished { call_id, .. } = &ev {
                    self.helper_call_ended(&thread_id, call_id, cx);
                }
                let started = matches!(ev, Event::TurnStarted { .. });
                if !self.loading && self.selected.as_ref() == Some(&thread_id) {
                    if started {
                        self.fetch_turns(window, cx);
                        // A new turn brings the view down; otherwise the list follows the end
                        // unless the user scrolled up.
                        self.stick_bottom();
                    }
                    if matches!(ev, Event::TurnCompleted { .. }) {
                        self.fetch_thread_notes(cx);
                    }
                    let ended = matches!(ev, Event::TurnCompleted { ok: true, .. });
                    self.tl.apply(ev);
                    if ended {
                        self.read_new(cx);
                    }
                } else if let Some(kid) = self.kids.tl.get_mut(&thread_id) {
                    let ended = matches!(ev, Event::TurnCompleted { .. });
                    kid.apply(ev);
                    if started || ended {
                        self.load_kid_turns(thread_id.clone(), cx);
                    }
                }
                if started {
                    self.writing.retain(|(by, _)| *by != thread_id);
                }
                if let Some(call) = acted {
                    self.writer_acted(&thread_id, call.as_deref(), over, window, cx);
                }
            }
        }
        self.below_sync(cx);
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
        runs: Default::default(),
        lists: Vec::new(),
        failed: Vec::new(),
        limits: Vec::new(),
        auto_resume: false,
        goal_cap: Default::default(),
        suggests: None,
    }
}

fn upsert<T, K: PartialEq>(items: &mut Vec<T>, item: T, key: impl Fn(&T) -> &K) {
    match items.iter().position(|i| key(i) == key(&item)) {
        Some(ix) => items[ix] = item,
        None => items.push(item),
    }
}

impl BunshnApp {
    /// For a dialog that an answer opens: the user may be writing in a text box or the terminal by
    /// now, and then that keeps the keyboard.
    pub(crate) fn open_beside(
        &self,
        window: &mut Window,
        cx: &mut App,
        open: impl FnOnce(&mut Window, &mut App),
    ) {
        match self.writes(window, cx) {
            true => self.open_quietly(window, cx, open),
            false => open(window, cx),
        }
    }

    /// For a dialog that nobody here asked for: it never takes the keyboard. Only who writes keeps
    /// it, as the next key would press a button that has it.
    pub(crate) fn open_quietly(
        &self,
        window: &mut Window,
        cx: &mut App,
        open: impl FnOnce(&mut Window, &mut App),
    ) {
        let at = window.focused(cx).filter(|_| self.writes(window, cx));
        open(window, cx);
        window.focus(at.as_ref().unwrap_or(&self.focus), cx);
    }

    /// The user is in a text box or the terminal.
    pub(crate) fn writes(&self, window: &mut Window, cx: &mut App) -> bool {
        window.has_focused_input(cx) || self.term_focus.is_focused(window)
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

impl Render for BunshnApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Drawn with it, this window draws again when it changes.
        self.chat_text.read(cx);
        self.mark_read(window, cx);
        self.sync_placeholder(&Seat::Main, window, cx);
        self.sync_panes(window, cx);
        self.goal_sync(window, cx);
        // The git status, the messages and the agent's state come after the thread was opened.
        if self.ws_places() != self.ws_items {
            self.sync_places(window, cx);
        }
        self.say_updated();
        if std::mem::take(&mut self.settings.look_reset) {
            // Saved now, at the new version, so the line shows once.
            self.save_settings();
            self.lines.look = true;
        }
        if self.first_start() {
            cx.defer_at(window, |app, window, cx| app.pick_ready(window, cx));
        }
        for e in self
            .settings_err
            .take()
            .into_iter()
            .chain(self.unsent.note.take())
        {
            cx.defer_at(window, move |_, window, cx| {
                crate::fault::failed(e, window, cx);
            });
        }
        for about in std::mem::take(&mut self.reply_lost) {
            cx.defer_at(window, move |app, window, cx| {
                let why = "Connection lost, this may not have been done";
                app.failed_in(about, why, window, cx);
            });
        }
        // Shortcuts need a focused element; take focus back when the focused one was removed.
        // Only when nothing has focus: a select's open list lives in an overlay outside the root,
        // and pulling focus from it closed the select at once.
        if !self.renaming && window.focused(cx).is_none() {
            cx.defer_at(window, |app, window, cx| window.focus(&app.focus, cx));
        }
        // Before the preview, which hides while a tab is dragged.
        self.sync_drag(window, cx);
        self.ensure_address(window, cx);
        self.sync_preview(window, cx);
        self.sync_thumbs(window, cx);
        self.ensure_question_inputs(window, cx);
        self.permit_sync(cx);
        self.ensure_say(window, cx);
        let pal = theme::palette(cx);
        // Chat column width rules: the right dock shrinks first, then the sidebar collapses.
        let win_w = window.viewport_size().width.as_f32();
        self.remember_sidebar_width(cx);
        let sidebar_w = self.sidebar_width();
        // A page of its own: neither chat nor tool panel.
        let on_page = self.view == View::Automations;
        let in_overview = self.view == View::Overview;
        self.sync_side(win_w);
        self.sync_narrow(win_w);
        self.sync_ring(window, cx);
        // The Overview has its own inspector instead of the tools.
        let open = self.side_seen(place::Strip::Dock);
        // The tools stand in the place of the chat.
        let max = open && (self.settings.panel_max || self.boards.narrow);
        let dock_kind = self.dock_kind();
        let plan = layout::plan(win_w, sidebar_w, self.settings.sidebar_open, dock_kind);
        self.sidebar_shown = plan.sidebar;
        self.remember_panel_width(plan.dock_max, cx);
        let dock_w = match dock_kind {
            Some(d) if open && !max => plan.dock_w(d, self.settings.panel_width),
            _ => 0.,
        };
        self.panel_w = if max {
            win_w - if plan.sidebar { sidebar_w } else { 0. }
        } else {
            dock_w
        };
        // Kept free right of the chat's text for the side panel.
        let shift = self.side.margin.map_or(0., |b| b.shift);
        self.chat_w = layout::chat_width(
            win_w - shift,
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
            self.sync_find(cx);
            self.aloud_sync();
            self.follow_read();
            self.sync_timeline(v.status == ThreadStatus::Working);
            self.ask_helpers(cx);
        }
        if max || in_overview || on_page {
            self.leave_lines();
        }
        let chat = !(max || in_overview || on_page) && title.is_some() && view.is_some();
        self.faults.on_show = chat;
        self.note_sight(chat, window, cx);
        self.fault_seen(window, cx);
        // Hidden views are not built: the chat behind a maximised panel, the closed panel
        // and the hidden sidebar.
        let main: AnyElement = match (title, view) {
            _ if max => Empty.into_any_element(),
            _ if in_overview => self.render_overview(window, cx),
            _ if on_page => {
                let beside = if plan.sidebar { sidebar_w } else { 0. };
                self.render_automations(win_w - beside, window, cx)
            }
            (Some(title), Some(view)) => div()
                .flex()
                .flex_col()
                .size_full()
                .min_w_0()
                .child(self.render_header(title, selected.as_ref(), cx))
                .child(
                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .child(
                            div()
                                .relative()
                                .flex()
                                .flex_1()
                                .min_h_0()
                                .justify_center()
                                .pr(px(shift))
                                .child(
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
                                        .child(self.render_timeline(
                                            view.status == ThreadStatus::Working,
                                            cx,
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_center()
                                .pl_3()
                                .pr(px(12. + shift))
                                .pb_3()
                                .child(
                                    div()
                                        .w_full()
                                        .when(chat_max.is_finite(), |d| d.max_w(px(chat_max)))
                                        .children(self.render_active(window, cx))
                                        .children(self.render_arranged(cx))
                                        .children(self.render_signed_out(&Seat::Main, cx))
                                        .children(
                                            self.render_failed(cx)
                                                .or_else(|| self.render_notice(cx)),
                                        )
                                        .child(self.render_composer(
                                            &view,
                                            &Seat::Main,
                                            self.chat_w,
                                            cx,
                                        )),
                                ),
                        )
                        .children(self.render_side(cx)),
                )
                .children(self.render_below(window, cx))
                .relative()
                .children(self.render_drop_places(cx))
                .when(self.ring_on(Some(sections::Section::Chat)), |d| {
                    d.child(sections::ring(&pal))
                })
                .into_any_element(),
            _ => div()
                .flex()
                .flex_col()
                .size_full()
                .child(self.render_header(String::new(), None, cx))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .items_center()
                        .justify_center()
                        .child(self.render_no_thread(cx)),
                )
                .into_any_element(),
        };
        let panel = open
            .then(|| self.render_board(place::Strip::Dock, window, cx))
            .flatten();
        let status_bar = self.render_status_bar(usage, cx);
        let content: AnyElement = {
            let sidebar = plan.sidebar.then(|| self.render_sidebar(cx));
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
            // One name whatever is beside the chat: with another, all that is open or has the
            // focus in it would be made anew as an agent's plan opens the dock.
            let mut group = h_resizable("shell").with_state(&state);
            if let Some(sidebar) = sidebar {
                group = group.child(
                    resizable_panel()
                        .size(px(self.sidebar_px))
                        .size_range(px(200.)..px(420.))
                        .fixed()
                        .child(sidebar),
                );
            }
            if !max {
                group = group.child(
                    resizable_panel()
                        // The smallest window is narrower than both beside each other.
                        .size_range(
                            px(layout::MIN_CHAT
                                .min(win_w - if plan.sidebar { sidebar_w } else { 0. }))
                                ..px(f32::MAX / 4.),
                        )
                        .child(main),
                );
            }
            match panel {
                Some(panel) if max => group.child(resizable_panel().child(panel)),
                Some(panel) => group.child(
                    resizable_panel()
                        .size(px(dock_w))
                        .size_range(px(dock_kind.map_or(0., |d| d.min))..px(plan.dock_max))
                        .fixed()
                        .child(panel),
                ),
                None => group,
            }
            .into_any_element()
        };
        let palette = self.render_palette(window, cx);
        let viewer = self.render_viewer(window, cx);
        if self.focus_rename {
            // The title field exists now; focus it (focusing before it is rendered gets undone).
            self.focus_rename = false;
            let input = self.rename_input.clone();
            cx.defer_at(window, move |_, window, cx| {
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
            .capture_any_mouse_down(cx.listener(|app, _, window, cx| app.note_press(window, cx)))
            .bg(pal.background)
            .text_color(pal.foreground)
            .text_size(px(self.settings.ui_font_size))
            .capture_key_down(cx.listener(|app, _, _, _| app.asked.on_card = false))
            .on_key_down(cx.listener(|app, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key != "escape" {
                    return;
                }
                if app.close_viewer_in(app.main, cx) {
                } else if app.find.open && app.view == View::Chat && app.palette.is_none() {
                    app.close_find(window, cx);
                } else if app.renaming {
                    app.renaming = false;
                    cx.notify();
                } else if app.searching {
                    app.searching = false;
                    app.search.update(cx, |i, cx| i.set_value("", window, cx));
                    app.look_up(search::Place::Sidebar, "", cx);
                    cx.notify();
                } else if app.palette.is_some() {
                    // The palette handles its own Esc.
                } else if app.view == View::Automations {
                    app.automations_back(cx);
                } else if app.view == View::Overview {
                    app.view = View::Chat;
                    cx.notify();
                } else if let Some(id) = app.tl.pending_approval().map(|a| a.id.clone())
                    // Only from its card, the chat itself or the message box: Esc elsewhere (editor,
                    // diff, terminal, root, the card of a sub-thread) is not a deny.
                    && (app.asked.on_card
                        || app.chat_focus.is_focused(window)
                        || app.input.read(cx).focus_handle(cx).is_focused(window))
                    && !ev.is_held
                    && app.ask_seen(window, cx)
                {
                    app.answer(id, ApprovalDecision::Deny, None, cx);
                }
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|app, ev: &MouseUpEvent, window, cx| {
                    app.dropped_outside(ev, window, cx)
                }),
            )
            .child(div().flex_1().min_h_0().child(content))
            .children(self.render_gone_line(cx))
            .children(status_bar)
            .children(chrome::caption_buttons(&pal, window))
            .children(palette)
            .children(viewer)
            .children(self.render_open_in(window))
            .children(self.render_tab_list(window, cx));
        keymap::handlers(root, cx)
    }
}

/// The room that the groups of `tree` need beside the chat.
fn dock_of(tree: &places_grid::Node<PanelTab>) -> layout::Dock {
    let min = PANEL_MIN + layout::GROUP_MIN * (tree.columns() - 1) as f32;
    layout::Dock {
        min,
        max: PANEL_MAX.max(min),
    }
}

impl BunshnApp {
    /// The tools beside the chat and the room that their groups need; the Overview has none.
    fn tools_dock(&self) -> Option<layout::Dock> {
        let there = self.settings.places.dock_open() && self.view == View::Chat;
        let tree = there
            .then(|| self.seen_tree(place::Strip::Dock))
            .flatten()?;
        Some(dock_of(&tree))
    }

    /// Maximised, they take the chat's place, and need no room beside it.
    fn dock_kind(&self) -> Option<layout::Dock> {
        let beside = !self.settings.panel_max || self.boards.narrow;
        self.tools_dock().filter(|_| beside)
    }

    fn sync_narrow(&mut self, win_w: f32) {
        let min = self.tools_dock().map_or(PANEL_MIN, |d| d.min);
        let was = std::mem::replace(&mut self.boards.narrow, layout::narrow(win_w, min));
        let resized = std::mem::replace(&mut self.boards.win_w, win_w) != win_w;
        if self.boards.narrow && !was && resized {
            // What filled the window still does. Without a new size the tools have moved, and
            // whoever moved them has said which of the two shows.
            self.boards.turned = self.settings.panel_max;
        }
    }

    /// With the dock beside the chat, the sidebar stays if it is there.
    fn dock_leaves_sidebar(&self, window: &Window) -> bool {
        let dock = self.tools_dock().unwrap_or(layout::Dock {
            min: PANEL_MIN,
            max: PANEL_MAX,
        });
        let (win_w, open) = (window.viewport_size().width, self.settings.sidebar_open);
        let plan = layout::plan(win_w.as_f32(), self.sidebar_width(), open, Some(dock));
        plan.sidebar == open && !plan.narrow
    }

    /// Current sidebar width (the user can drag it).
    fn sidebar_width(&self) -> f32 {
        self.sidebar_px
    }

    /// Keep the width the user dragged the sidebar to. The other shells are made anew with it:
    /// each with a width of its own, the side panel's place would pick the shell, and the shell's
    /// sidebar the place, over and over.
    fn remember_sidebar_width(&mut self, cx: &App) {
        let shell = self.shells.get(&self.shell_key);
        let width = shell
            .filter(|_| self.shell_key.starts_with("shell-1"))
            .and_then(|s| s.read(cx).sizes().first().map(|s| s.as_f32()))
            .filter(|w| (200.0..=420.0).contains(w));
        if let Some(width) = width.filter(|w| *w != self.sidebar_px) {
            self.sidebar_px = width;
            let key = &self.shell_key;
            self.shells.retain(|k, _| k == key);
        }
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
        for p in &self.kids.panes.open {
            p.list.remeasure();
        }
        self.write_settings();
    }

    /// For what changes nothing in the chat.
    fn write_settings(&self) {
        match self.settings.save(&self.data_dir) {
            Ok(()) => self.settings_err_shown.set(false),
            // Shown once per run of failures (next render), not on every save.
            Err(e) if !self.settings_err_shown.replace(true) => self
                .settings_err
                .set(Some(format!("Could not save settings (desktop.json): {e}"))),
            Err(_) => {}
        }
    }

    fn window_event(&mut self, event: windows::Event, cx: &mut Context<Self>) {
        match event {
            windows::Event::Front(front) => {
                self.limits_front(front, cx);
                self.keys_front(cx);
                if front {
                    // The chat beside the window in front is read now.
                    cx.notify();
                }
            }
            windows::Event::Moved(name, place) => {
                self.settings.windows.insert(name.to_owned(), place);
                self.write_settings();
            }
        }
    }

    /// Run a keymap command (from a shortcut or the palette).
    pub(crate) fn run(&mut self, cmd: Key, window: &mut Window, cx: &mut Context<Self>) {
        // Another window has no panels: the keys do there what they do without them.
        if cmd == Key::ClosePanel && !self.in_main_window(window) {
            return cx.propagate();
        }
        let every = cmd.for_every_window();
        // Behind it nobody sees what the key does.
        if (!every || cmd == Key::MoveTool) && self.viewer_over(window.window_handle()) {
            return;
        }
        if !every && !self.in_main_window(window) {
            self.close_viewer_in(self.main, cx);
            return self.show_in_main(window, cx, move |app, window, cx| app.run(cmd, window, cx));
        }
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
                // By what is on screen: beside a wide tool panel an open sidebar may be hidden.
                self.settings.sidebar_open = !self.sidebar_shown;
                let win_w = window.viewport_size().width.as_f32();
                let (side_w, dock) = (self.sidebar_width(), self.dock_kind());
                if self.settings.sidebar_open && !layout::plan(win_w, side_w, true, dock).sidebar {
                    self.hide_panel();
                }
                self.save_settings();
                cx.notify();
            }
            Key::ToggleDetails if self.side_seen(place::Strip::Dock) => {
                match self.boards.narrow {
                    true => self.turn_to_chat(),
                    false => self.hide_panel(),
                }
                self.save_settings();
                cx.notify();
            }
            Key::ToggleDetails => {
                let places = &self.settings.places;
                let docked = |t: &PanelTab| places.place(*t) == Some(place::Strip::Dock);
                let new = self.offers.dots.iter().map(|(t, _)| *t).find(docked);
                let seen = self.seen_tree(place::Strip::Dock);
                let last = seen.map(|_| places.front(place::Strip::Dock));
                // The Terminal is only shown: no shell starts for this.
                match new.or(last.filter(|t| self.fills(*t))).unwrap_or_default() {
                    PanelTab::Terminal => self.show_tab(PanelTab::Terminal, window, cx),
                    tab => self.pick_tab(tab, window, cx),
                }
            }
            Key::ToggleSide => self.toggle_side(window, cx),
            Key::ToggleDiff => self.toggle_diff(window, cx),
            Key::MoveTool => self.move_front(window, cx),
            Key::ToggleTerminal => self.toggle_terminal(window, cx),
            Key::Dictate => {
                let seat = self.keyboard_seat(window, cx);
                self.toggle_dictation(&seat, window, cx)
            }
            Key::ReadAloud => self.read_last(cx),
            Key::ZoomIn => self.zoom_step(1, cx),
            Key::ZoomOut => self.zoom_step(-1, cx),
            Key::ZoomReset => self.set_zoom(1., cx),
            Key::Automations => self.open_automations(window, cx),
            Key::Overview => {
                if self.view == View::Overview {
                    self.view = View::Chat;
                    cx.notify();
                } else {
                    self.open_overview(cx);
                }
            }
            Key::Stop => {
                let seat = self.keyboard_seat(window, cx);
                if (self.seat_thread(&seat)).is_some_and(|t| t.status != ThreadStatus::Idle) {
                    self.interrupt(&seat, cx);
                }
            }
            Key::PickModel => self.open_model_pick(window, cx),
            Key::Find => self.open_find(window, cx),
            Key::NextNeeding => self.next_needing(window, cx),
            Key::NextPanel => self.step_section(true, window, cx),
            Key::PrevPanel => self.step_section(false, window, cx),
            Key::EnlargePanel => self.enlarge_pane(window, cx),
            Key::ClosePanel => match self.keyboard_pane(window, cx) {
                Some(pane) => {
                    self.close_pane(&pane, window, cx);
                }
                None => match self.keyboard_tool(window, cx) {
                    Some(tool) => self.close_panel_tab(tool, window, cx),
                    // On macOS these keys close the window (`mac.rs`).
                    None => cx.propagate(),
                },
            },
            Key::SideChat => self.ask_aside(window, cx),
            Key::OpenEditor => self.open_editor(window, cx),
            Key::SaveFile => self.save_shown(window, cx),
        }
    }

    /// Show a thread in the chat view.
    fn open_thread(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        self.show_in_main(window, cx, |app, window, cx| {
            app.view = View::Chat;
            app.boards.turned = false;
            app.select(id, window, cx);
        });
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

/// What follows `flag` on the command line.
fn arg(flag: &str) -> Option<String> {
    std::env::args().skip_while(|a| a != flag).nth(1)
}

fn data_dir() -> PathBuf {
    if let Some(dir) = arg("--data-dir") {
        return dir.into();
    }
    let dir = bunshn_client::default_data_dir().expect("no platform data dir; pass --data-dir");
    match chrome::instance() {
        Some(name) => dir.with_file_name(format!("bunshn-{name}")),
        None => dir,
    }
}

/// It becomes part of a folder name.
fn valid_instance(name: &str) -> bool {
    let ok = |c: char| c.is_ascii_alphanumeric() || c == '-';
    (1..=20).contains(&name.len()) && name.chars().all(ok)
}

/// The main window's close button: the windows of tools stay when it only hides, and end with Bunshn
/// when it quits. Never closes the window itself.
#[cfg(windows)]
fn main_closes(
    app: WeakEntity<BunshnApp>,
    hide: impl Fn() + 'static,
    window: &Window,
    cx: &mut App,
) {
    windows::on_close(window, cx, move |window, cx| {
        let hidden = app.update(cx, |app, cx| {
            let hides = app.settings.close_to_tray;
            if hides {
                hide();
                app.window_hidden(window, cx);
            }
            hides
        });
        if !hidden.unwrap_or(false) {
            settings_window::quit(cx, |_| true);
        }
        false
    });
}

/// Close hides the window to the tray (or quits, per Settings > Appearance > tray); the
/// tray's Quit ends the app, and with it the server this desktop started.
#[cfg(windows)]
fn install_tray(view: WeakEntity<BunshnApp>, window: &mut Window, cx: &mut App) {
    let Some(hwnd) = tray::hwnd(window) else {
        return;
    };
    let (tx, rx) = async_channel::unbounded();
    tray::start(hwnd, tx);
    main_closes(view.clone(), move || tray::hide(hwnd), window, cx);
    window
        .spawn(cx, async move |cx| {
            while let Ok(ev) = rx.recv().await {
                match ev {
                    tray::TrayEvent::Quit => {
                        cx.update(|_, cx| settings_window::quit(cx, |_| true)).ok();
                    }
                    // A notification balloon was clicked: show its request, or its thread.
                    tray::TrayEvent::Open(id, ask) => {
                        view.update_at(cx, |app, window, cx| match ask {
                            Some(_) => app.go_to_ask(&id, window, cx),
                            None => app.open_sub(&id, window, cx),
                        })
                        .ok();
                    }
                }
            }
        })
        .detach();
}

fn main() {
    update::program();
    if std::env::args().nth(1).is_some_and(|a| a == "--version") {
        return println!("bunshn-desktop {}", update::CURRENT);
    }
    if std::env::args().any(|a| a == "--instance") {
        let name = arg("--instance").filter(|n| valid_instance(n));
        chrome::set_instance(name.expect("--instance needs a name of letters, digits and -"));
    }
    let dir = data_dir();
    update::wait_for_quit(&dir);
    // One Bunshn on the default data dir, and one for each instance: a second launch shows the
    // first (from the tray, say).
    #[cfg(windows)]
    if !std::env::args().any(|a| a == "--data-dir") && tray::show_running_instance() {
        return;
    }
    #[cfg(target_os = "linux")]
    if !std::env::args().any(|a| a == "--data-dir") && linux::show_running_instance() {
        return;
    }
    // Release builds have no console, so panics go to `<data>/desktop.log`.
    let log = dir.join("desktop.log");
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if diagram::catching_panic() {
            return;
        }
        let bt = std::backtrace::Backtrace::force_capture();
        let at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S %:z");
        let version = env!("CARGO_PKG_VERSION");
        let text = format!("{at} {version} panic: {info}\n{bt}\n");
        let _ = append_log(&log, &text, 1 << 20);
        default_hook(info);
    }));
    let note = |text: &str| {
        drop(append_log(
            &dir.join("desktop.log"),
            &format!("{text}\n"),
            1 << 20,
        ))
    };
    if update::at_start(&dir, &note) {
        return;
    }
    #[cfg(target_os = "linux")]
    if !std::env::args().any(|a| a == "--data-dir") && !linux::be_found() {
        return;
    }
    #[cfg(target_os = "linux")]
    std::thread::spawn(browser::clear_old);
    // Before anything writes it: a first install is not an update.
    whatsnew::note_start(&dir);
    let settings = Settings::load(&dir);
    net::set_listen_public(settings.listen_public);
    let program = application().with_assets(theme::Assets);
    program.run(move |cx| {
        init(cx);
        theme::install(&settings, cx);
        zoom::apply(settings.zoom);
        gpui_kit::component::Theme::global_mut(cx).font_size = px(settings.ui_font_size);
        let (tx, rx) = async_channel::unbounded();
        let app = std::rc::Rc::new(std::cell::OnceCell::<WeakEntity<BunshnApp>>::new());
        let hears = app.clone();
        let tell = move |event, cx: &mut App| {
            if let Some(app) = hears.get() {
                let _ = app.update(cx, |app, cx| app.window_event(event, cx));
            }
        };
        windows::install(settings.windows.clone(), tell, cx);
        let options = chrome::window_options();
        windows::open(windows::MAIN, None, options, cx, |window, cx| {
            let view = cx.new(|cx| BunshnApp::new(tx, dir, settings, window, cx));
            view.update(cx, |app, cx| app.start_updates(cx));
            view.update(cx, |app, cx| app.tell_updated(cx));
            let weak = view.downgrade();
            let _ = app.set(weak.clone());
            #[cfg(target_os = "macos")]
            mac::keys(cx);
            #[cfg(all(target_os = "macos", not(test)))]
            mac::on_dock_click(cx);
            keymap::bind(&view.read(cx).settings.keys.clone(), cx);
            #[cfg(windows)]
            install_tray(weak.clone(), window, cx);
            // Those of the last time, once this one is open.
            view.update(cx, |app, cx| app.sync_windows(cx));
            #[cfg(not(windows))]
            notify::listen(weak.clone(), window, cx);
            #[cfg(target_os = "linux")]
            linux::install(weak.clone(), window, cx);
            #[cfg(target_os = "macos")]
            mac::install(weak.clone(), window, cx);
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
                        let applied =
                            weak.update_at(cx, |app, window, cx| app.hear(batch, window, cx));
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

    #[core::prelude::v1::test]
    fn an_instance_name_stays_one_folder() {
        assert!(super::valid_instance("test-2"));
        for bad in [
            "",
            "..",
            "a/b",
            "a\\b",
            "a b",
            "--data-dir=x",
            &"x".repeat(21),
        ] {
            assert!(!super::valid_instance(bad), "{bad}");
        }
    }
}
