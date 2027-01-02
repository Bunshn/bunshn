//! SQLite state plus the broadcast side of the event log.
//!
//! Every mutation commits its rows and event(s) in one transaction, then
//! broadcasts them while still holding the store lock, so subscribers see events
//! in seq order with no gaps.

use std::{
    collections::{BTreeSet, HashSet},
    ops::RangeInclusive,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::Result;
use bunshn_client::{
    unsent::{both, unattached},
    workers::INTERRUPTED,
};
use bunshn_protocol::{
    AgentAccess, AgentLimits, AgentPriority, Approval, ApprovalId, Automation, COMPACTED,
    CONTEXT_CLEARED, CheckCounts, ChildEffort, ChildOf, ComputerLook, DiffScope, Effort,
    EphemeralEvent, ErrorCode, Event, FailedTurn, FileAt, GitStatus, LINKED, LINKED_ID,
    LOOK_NAME_MAX, LimitReading, LimitWindow, MAX_FRAME, MAX_SCRATCH, MAX_SCRATCH_PAGES,
    MAX_STEERING, MAX_UNSENT, MAX_UNSENT_FILES, MergeHow, Message, MessageTo, ORCHESTRATOR_PROJECT,
    OpenMerge, PermissionMode, PrInfo, PrState, Project, ProjectAction, ProjectId, ProjectLink,
    ProjectSetup, ProtoError, Provider, QueuedPrompt, Rebased, Request, Response, Role,
    RunDefaults, RunsWith, STEERED, ScratchPage, ShownPlace, Snapshot, Stash, Thread,
    ThreadActivity, ThreadId, ThreadOrigin, ThreadStatus, Timeline, ToolCall, TurnId, TurnInfo,
    TurnTimes, Unsent, UnsentFile, UpdateMethod, Usage, Wait, Workspace,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use tokio::sync::{broadcast, mpsc};

use crate::acp_adapter::truncate;
use crate::attachments;
use crate::automation::{IdleLimits, MAX_AUTO_TURNS};
use crate::checkpoint::{Beside, Checkpoints, Range, Target};
use crate::handoff::Pending;
use crate::limits::{Beyond, ChildSetup, Facts, Limits, Plan, effort_word, own_effort};
use crate::merge::{Merging, Phase};
use crate::moving::{Arrived, Moving};
use crate::rebase::Done;
use crate::shared::clean_text;

pub type SeqEvent = (u64, Event);

/// What is kept of a tool's output, and of the line that says what a tool does. Only
/// `Store::shorten` cuts to these: see `ProviderAdapter`.
pub(crate) const OUTPUT_EXCERPT_MAX: usize = 4096;
pub(crate) const SUMMARY_MAX: usize = 160;

/// (turn_id, before commit, after commit, reverted)
pub(crate) type TurnCommits = (TurnId, Option<String>, Option<String>, bool);

/// The longest model name that is kept as a project's default, or gone on with.
pub(crate) const MAX_MODEL: usize = 256;
/// A client further behind than this gets a snapshot instead of a replay.
const MAX_REPLAY: u64 = 5_000;
/// Harnesses give the time of the same reset with some seconds of difference.
pub const SAME_RESET: i64 = 5 * 60_000;
/// The most readings of one limit that a client gets: one every five minutes for eight days fit.
const MAX_HISTORY: i64 = 2_400;
/// Texts that Bunshn offered, and as many that a client said were pasted, which are kept to tell
/// them from typed ones.
const MAX_OFFERED: usize = 256;
/// The most one `Request::NotTyped` takes.
const MAX_PASTED: (usize, usize) = (64, 1 << 20);
/// The `config` key that says that more was pasted than that, until the next message is judged.
const PASTE_REFUSED: &str = "paste_refused";
/// Messages on each side of the one that `GetTimelineAround` is about.
const MAX_AROUND: u32 = 200;
/// Events kept for replays (each can hold a whole tool input, such as a file write).
const KEEP_EVENTS: u64 = 20_000;

/// Lock, carrying on after a panic elsewhere: every guarded value here stays usable.
pub fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// What `add_project` and `update_project` change of what a main thread runs on.
pub struct MainChange {
    pub provider: Option<Provider>,
    /// `Some(None)`: the harness default. So for `effort`.
    pub model: Option<Option<String>>,
    pub effort: Option<Option<Effort>>,
}

pub struct Store {
    pub(crate) db: Connection,
    bus: broadcast::Sender<SeqEvent>,
    eph: broadcast::Sender<EphemeralEvent>,
    pub(crate) clocks: crate::turn_clock::Clocks,
    /// Changes that are not in the log, but that a client must not miss: unsent text and
    /// scratchpads.
    kept_bus: broadcast::Sender<EphemeralEvent>,
    /// Turn ends and approval requests again, for the automation runner: it acts on each, and
    /// `bus` drops events when a receiver lags.
    ends: mpsc::UnboundedSender<Event>,
    ends_rx: Option<mpsc::UnboundedReceiver<Event>>,
    checkpoints: Arc<Checkpoints>,
    data_dir: PathBuf,
    /// How harnesses start the Bunshn MCP shim; `None` leaves the tools out.
    mcp: Option<crate::mcp::Launch>,
    /// Threads whose checkout is being rewound, removed or merged: no turn starts in it meanwhile.
    held: std::collections::HashSet<ThreadId>,
    /// An update is about to restart this server: prompts are queued, not sent.
    pub(crate) restarting: bool,
    /// A worktree is to be made ready (`setup.rs`).
    pub(crate) setup_news: Arc<tokio::sync::Notify>,
    /// The threads into whose new worktree files are being copied (`setup.rs`).
    pub(crate) copying: HashSet<ThreadId>,
    /// `Timeouts::stop_grace`, here because every harness has the store.
    pub(crate) stop_grace: std::time::Duration,
    /// The server's fingerprint, once it has started.
    pub(crate) cert_sha256: String,
    /// Here for the same reason: whether Claude may load a project's settings.
    pub(crate) project_answers: crate::project_trust::Answers,
    /// `skill_check::Places::own` of this server's Claude.
    pub(crate) own_claude: Vec<std::path::PathBuf>,
    /// Projects being removed: no thread is created in them meanwhile.
    held_projects: std::collections::HashSet<ProjectId>,
    /// The last reading of each harness's plan.
    pub(crate) limits_read: Vec<bunshn_protocol::AccountLimits>,
    /// What each harness listed (`models.rs`).
    pub(crate) kept_models: crate::models::Kept,
    /// Suggested prompts that came before the end of their turn was recorded.
    pub(crate) suggested_early: std::collections::HashMap<ThreadId, String>,
    /// The turns the last server left open, for `checkpoint::recover`.
    pub(crate) cut_off: Vec<(ThreadId, TurnId)>,
    /// Who is told when a widget changes.
    pub(crate) widget_watches: crate::widgets::Watches,
    /// What the git hosts said of the pull requests (`pull_widget.rs`).
    pub(crate) pulls: crate::pull_widget::Pulls,
    pub(crate) scripts: crate::widget_script::Desk,
    /// What the widgets beside a chat say that is not in the database (`side_widgets.rs`).
    pub(crate) sides: crate::side_widgets::Sides,
    /// What waits for an answer that can last (`allowed.rs`).
    pub(crate) open_calls: Vec<crate::allowed::Open>,
}

/// What the prompt after a compaction begins with.
const READ_BACK: &str = "Note: your context was compacted. Bunshn still has this whole thread: \
                         read_thread without a thread_id reads its earlier messages, with tools: \
                         true also what the tools gave back, and search_threads finds a place in it.";

/// What a provider adapter needs to run a turn.
#[derive(Debug, Clone)]
pub struct ThreadCtx {
    pub thread: Thread,
    /// The directory the agent runs in: the thread's worktree, else the project directory.
    pub cwd: String,
    /// The project's own folder. For a thread in a folder of its own that is `cwd`, also when the
    /// project has got one since: it is then among `folders`. So the repository of `cwd` is always
    /// the one here.
    pub project_path: String,
    /// Where the files attached to the thread's prompts are; its agent may read them.
    pub attachments: String,
    /// The same of the thread that started this one, which the agent may read too: it may be told
    /// to work on a file the user gave there.
    pub parent_attachments: Option<String>,
    /// The project's other folders (`Project.folders`).
    pub folders: Vec<String>,
    /// The provider's own session id, once the first turn has started.
    pub session_id: Option<String>,
    /// The folder that session is in; not `cwd` when the thread has moved since.
    pub session_dir: String,
    /// The prompt as the user wrote it, without what the server puts before it: only the files it
    /// names go along as images.
    pub asked: String,
    /// What Bunshn says before this prompt; the chat does not show it (`questions.rs`).
    pub before: String,
    /// Set by `begin_turn` when the workspace was rewound since the last prompt.
    pub rewind_note: Option<String>,
    /// The turn works on the thread's goal.
    pub goal: Option<crate::goal::GoalRun>,
    /// Claude gets the prompt without the project's settings, whatever is said meanwhile
    /// (`project_trust.rs`).
    pub closed: bool,
}

impl ThreadCtx {
    /// The other folders the agent may work in, without those that are gone (an unplugged drive).
    pub fn extra_folders(&self) -> Vec<String> {
        let there = |f: &&String| Path::new(f).is_dir();
        self.folders.iter().filter(there).cloned().collect()
    }

    /// Where to ask Claude what it offers. All threads with a folder of their own have one place
    /// for that, as each new one would start a Claude to ask.
    pub fn listing_dir(&self) -> String {
        let own = matches!(self.thread.workspace, Workspace::Folder { .. });
        let all = Path::new(&self.cwd).parent().filter(|_| own);
        all.map_or_else(
            || self.project_path.clone(),
            |p| p.to_string_lossy().into_owned(),
        )
    }

    /// The checkpoint target for this thread's work tree.
    pub fn target(&self) -> Target {
        Target {
            project_id: self.thread.project_id.0.clone(),
            thread_id: self.thread.id.0.clone(),
            path: PathBuf::from(&self.cwd),
            project_path: PathBuf::from(&self.project_path),
            folders: self.extra_folders(),
        }
    }

    /// The folder of the project that `path` lies in, and the path inside it: a full path into
    /// one of the other folders, else one inside `cwd`.
    pub fn place(&self, path: &str) -> (PathBuf, String) {
        self.extra_folders()
            .into_iter()
            .find_map(|f| Some((PathBuf::from(&f), crate::files::inside(&f, path)?)))
            .unwrap_or_else(|| (PathBuf::from(&self.cwd), path.to_owned()))
    }
}

/// What to tidy up once a pull request is merged.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Tidy {
    pub how: MergeHow,
    /// The commit that the host was told to merge, when it still was at it, and since when.
    /// Otherwise it merges by itself once all is ready.
    pub merging: Option<(String, i64)>,
}

/// Which turns of a thread are undone.
#[derive(Clone, Copy)]
pub enum Undo<'a> {
    Only(&'a TurnId),
    /// This one and all later ones that were not undone yet.
    From(&'a TurnId),
    All,
}

/// Threads checked and held for deletion, and what to clean up outside the database.
pub struct Doomed {
    /// Children before parents.
    pub ids: Vec<ThreadId>,
    /// (project id, thread id) of each, for its checkpoint refs and index.
    pub checkpoints: Vec<(String, String)>,
    /// (project path, worktree path, branch) of worktrees no other thread uses. The branch is
    /// empty when the worktree was switched to another than the one made for it.
    pub worktrees: Vec<(String, String, String)>,
    /// The folders of threads with no project.
    pub folders: Vec<String>,
    /// Their stashes.
    pub stashes: Vec<Stash>,
    /// Set when the whole project goes.
    pub project: Option<Project>,
}

/// Everything a new connection needs, captured atomically.
pub struct Attach {
    pub head: u64,
    pub snapshot: Option<Snapshot>,
    pub replay: Vec<SeqEvent>,
    pub live: broadcast::Receiver<SeqEvent>,
    pub ephemeral: broadcast::Receiver<EphemeralEvent>,
    pub unsent: Vec<Unsent>,
    /// Later changes to it, and to scratchpads.
    pub kept_changes: broadcast::Receiver<EphemeralEvent>,
}

/// A thread title from a prompt: its first non-empty line, at most 60 characters.
pub fn title_from(prompt: &str) -> String {
    let prompt = bunshn_client::review::brief(prompt);
    let line = prompt
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("Agent thread");
    match line.char_indices().nth(60) {
        Some((i, _)) => format!("{}…", &line[..i]),
        None => line.to_owned(),
    }
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

pub(crate) fn bad(msg: impl Into<String>) -> ProtoError {
    ProtoError {
        code: ErrorCode::BadRequest,
        message: msg.into(),
    }
}

pub(crate) fn downloading(what: &str, bytes: u64) -> ProtoError {
    ProtoError {
        code: ErrorCode::Downloading,
        message: format!(
            "The server is downloading {what} ({} MB). Try again in a few minutes.",
            bytes >> 20
        ),
    }
}

pub(crate) fn internal(e: impl std::fmt::Display) -> ProtoError {
    ProtoError {
        code: ErrorCode::Internal,
        message: e.to_string(),
    }
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS projects(
    id TEXT PRIMARY KEY, path TEXT NOT NULL UNIQUE, name TEXT NOT NULL, created_at INTEGER NOT NULL,
    default_thread_id TEXT);
CREATE TABLE IF NOT EXISTS threads(
    id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id), title TEXT NOT NULL,
    status INTEGER NOT NULL, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
    provider INTEGER NOT NULL DEFAULT 0, model TEXT, permission_mode INTEGER NOT NULL DEFAULT 0,
    parent_id TEXT, origin INTEGER, session_id TEXT);
CREATE TABLE IF NOT EXISTS messages(
    id INTEGER PRIMARY KEY, thread_id TEXT NOT NULL REFERENCES threads(id),
    role INTEGER NOT NULL, text TEXT NOT NULL, created_at INTEGER NOT NULL, message_id TEXT);
CREATE TABLE IF NOT EXISTS tool_calls(
    thread_id TEXT NOT NULL REFERENCES threads(id), call_id TEXT NOT NULL, name TEXT NOT NULL,
    input_summary TEXT NOT NULL, input_json TEXT NOT NULL, ok INTEGER, output_excerpt TEXT,
    after_message_id INTEGER NOT NULL, PRIMARY KEY(thread_id, call_id));
CREATE TABLE IF NOT EXISTS approvals(
    approval_id TEXT PRIMARY KEY, thread_id TEXT NOT NULL REFERENCES threads(id), call_id TEXT,
    tool_name TEXT NOT NULL, input_summary TEXT NOT NULL, input_json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS plans(thread_id TEXT PRIMARY KEY, entries BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS events(seq INTEGER PRIMARY KEY, payload BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS automations(
    id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id), json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS automation_runs(
    automation_id TEXT NOT NULL, at INTEGER NOT NULL, thread_id TEXT, state INTEGER,
    said TEXT NOT NULL DEFAULT '', PRIMARY KEY(automation_id, at));
CREATE INDEX IF NOT EXISTS automation_runs_thread ON automation_runs(thread_id);
CREATE TABLE IF NOT EXISTS automation_options(
    automation_id TEXT PRIMARY KEY, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS turns(
    turn_id TEXT PRIMARY KEY, thread_id TEXT NOT NULL REFERENCES threads(id),
    started_at INTEGER NOT NULL, finished_at INTEGER, before_commit TEXT, after_commit TEXT,
    ok INTEGER, reverted INTEGER NOT NULL DEFAULT 0, files_changed INTEGER NOT NULL DEFAULT 0,
    additions INTEGER NOT NULL DEFAULT 0, deletions INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS config(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS waits(
    approval_id TEXT PRIMARY KEY, thread_id TEXT NOT NULL, started_at INTEGER NOT NULL,
    ended_at INTEGER);
CREATE INDEX IF NOT EXISTS waits_ended ON waits(ended_at);
CREATE INDEX IF NOT EXISTS waits_thread ON waits(thread_id);
CREATE INDEX IF NOT EXISTS turns_thread ON turns(thread_id);
CREATE INDEX IF NOT EXISTS messages_thread ON messages(thread_id, id);
CREATE TABLE IF NOT EXISTS spans(
    id INTEGER PRIMARY KEY AUTOINCREMENT, thread_id TEXT NOT NULL, reply INTEGER NOT NULL,
    at INTEGER NOT NULL, ms INTEGER NOT NULL, key TEXT NOT NULL, text TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS spans_thread ON spans(thread_id);
CREATE INDEX IF NOT EXISTS turns_finished ON turns(finished_at);
CREATE TABLE IF NOT EXISTS prompt_queue(
    seq INTEGER PRIMARY KEY, thread_id TEXT NOT NULL, text TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS auto_turns(thread_id TEXT PRIMARY KEY, n INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS queue_hold(thread_id TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS limit_readings(
    provider TEXT NOT NULL, name TEXT NOT NULL, at INTEGER NOT NULL, used INTEGER NOT NULL,
    resets_at INTEGER);
CREATE TABLE IF NOT EXISTS project_runs(project_id TEXT PRIMARY KEY, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS thread_extra(thread_id TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS project_links(
    project_id TEXT PRIMARY KEY, linked TEXT NOT NULL, rev INTEGER NOT NULL,
    carried INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS offered(
    id INTEGER PRIMARY KEY AUTOINCREMENT, pasted INTEGER NOT NULL, text TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS judged(
    thread_id TEXT NOT NULL, written INTEGER NOT NULL,
    text TEXT NOT NULL, words TEXT NOT NULL, PRIMARY KEY(thread_id, written, text));
CREATE TABLE IF NOT EXISTS unsent(
    box TEXT PRIMARY KEY, thread_id TEXT, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS scratch(
    id INTEGER PRIMARY KEY AUTOINCREMENT, thread_id TEXT NOT NULL, text TEXT NOT NULL,
    version INTEGER NOT NULL, by_thread TEXT, mark INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS scratch_thread ON scratch(thread_id);
CREATE TABLE IF NOT EXISTS handoffs(
    id INTEGER PRIMARY KEY AUTOINCREMENT, thread_id TEXT NOT NULL, info TEXT NOT NULL,
    json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS fork_base(thread_id TEXT PRIMARY KEY, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS stashes(
    id TEXT PRIMARY KEY, project_id TEXT NOT NULL, thread_id TEXT NOT NULL, branch TEXT NOT NULL,
    worktree TEXT, created_at INTEGER NOT NULL, files INTEGER NOT NULL,
    conflicts TEXT NOT NULL DEFAULT '[]', state INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS moves(
    thread_id TEXT NOT NULL, old TEXT NOT NULL, new TEXT NOT NULL,
    turn INTEGER NOT NULL, switched INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS moves_thread ON moves(thread_id);
CREATE TABLE IF NOT EXISTS merges(
    id TEXT PRIMARY KEY, project_id TEXT NOT NULL, worktree TEXT, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS rebases(
    id TEXT PRIMARY KEY, project_id TEXT NOT NULL, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS moving(id TEXT PRIMARY KEY, json TEXT NOT NULL);
";

/// Columns added after M0, for databases created before them.
const ADDED_COLUMNS: &[(&str, &str, &str)] = &[
    // Text from the web can be on the page. Not known of the pages from before.
    ("scratch", "web", "INTEGER NOT NULL DEFAULT 1"),
    ("projects", "default_thread_id", "TEXT"),
    ("threads", "provider", "INTEGER NOT NULL DEFAULT 0"),
    ("threads", "model", "TEXT"),
    ("threads", "permission_mode", "INTEGER NOT NULL DEFAULT 0"),
    ("threads", "parent_id", "TEXT"),
    ("threads", "origin", "INTEGER"),
    ("threads", "session_id", "TEXT"),
    ("threads", "rewind_note", "TEXT"),
    ("messages", "message_id", "TEXT"),
    ("tool_calls", "started_at", "INTEGER NOT NULL DEFAULT 0"),
    ("tool_calls", "finished_at", "INTEGER"),
    ("threads", "workspace_path", "TEXT"),
    ("threads", "workspace_branch", "TEXT"),
    ("threads", "branch", "TEXT"),
    ("threads", "agent", "TEXT"),
    ("threads", "pr_url", "TEXT"),
    ("threads", "pr_number", "INTEGER"),
    ("threads", "pr_state", "INTEGER"),
    // Where a plan first appeared (the last message id then).
    ("plans", "after_message_id", "INTEGER"),
    // The turn's `Usage` as JSON.
    ("turns", "usage", "TEXT"),
    // `AgentAccess` as 0..3; NULL is the default for the thread's kind.
    ("threads", "agent_access", "INTEGER"),
    ("threads", "auto_continue", "INTEGER NOT NULL DEFAULT 0"),
    ("threads", "archived", "INTEGER NOT NULL DEFAULT 0"),
    // Unix ms the thread was settled; NULL while active.
    ("threads", "settled_at", "INTEGER"),
    // `Effort` as 0..4; NULL is the harness default.
    ("threads", "effort", "INTEGER"),
    // 1 when the user queued the prompt (`Request::QueuePrompt`).
    ("prompt_queue", "user", "INTEGER NOT NULL DEFAULT 0"),
    // 1 for the user's answer to a question of the agent: a failed turn does not hold it back.
    ("prompt_queue", "answer", "INTEGER NOT NULL DEFAULT 0"),
    // Unix ms it was written, which its place in the queue does not say.
    ("prompt_queue", "written", "INTEGER NOT NULL DEFAULT 0"),
    // Its place, once the queue was reordered; NULL is the order they came in (`seq`).
    ("prompt_queue", "ord", "INTEGER"),
    // An agent question approval's `Vec<Question>` (postcard).
    ("approvals", "questions", "BLOB"),
    // Unix ms the user pinned the thread; NULL when not pinned.
    ("threads", "pinned_at", "INTEGER"),
    ("threads", "unread_at", "INTEGER"),
    // When a widget's script last made content (Unix ms), and what "Ask an agent" under its
    // notice is pressed with.
    ("widget_scripts", "ok_at", "INTEGER"),
    ("widget_scripts", "ask", "INTEGER"),
    // The timers its agent set itself, as a JSON object: each one's id, and when it goes off for
    // the last time (Unix ms).
    ("threads", "timers", "TEXT"),
    // The folder `session_id` is in; NULL is the thread's own.
    ("threads", "session_dir", "TEXT"),
    // 1 when the project keeps one main thread.
    ("projects", "single_thread", "INTEGER NOT NULL DEFAULT 0"),
    // `Project.folders` as a JSON list.
    ("projects", "folders", "TEXT NOT NULL DEFAULT '[]'"),
    // 1 when the parent's agent sent this thread work: its replies go to the parent.
    ("threads", "owes_reply", "INTEGER NOT NULL DEFAULT 0"),
    // 1 while a sub-thread's turn has ended and its parent is still to be told; 0 once settled.
    ("turns", "report_due", "INTEGER"),
    // The document its agent showed last in that turn, as a `ShownPlace` in JSON.
    ("turns", "shown", "TEXT"),
    // Unix ms the user wrote the message of their own that began it; NULL if none did.
    ("turns", "user_wrote_at", "INTEGER"),
    // Unix ms the user typed the message, if its words are their own (`stated.rs`).
    ("messages", "typed_at", "INTEGER"),
    // Cleared or rewound since: it can only take a wish back.
    ("messages", "typed_gone", "INTEGER NOT NULL DEFAULT 0"),
    // The turn it began or went into.
    ("messages", "typed_turn", "TEXT"),
    // The user's own words of it, as `stated::own` judged them when it arrived.
    ("messages", "typed_words", "TEXT"),
    // `Thread.tools` as a JSON list; NULL is no limit.
    ("threads", "tools", "TEXT"),
    // `handoff::Pending` as JSON while the agent has yet to get the conversation.
    ("threads", "handoff", "TEXT"),
    // What `base_for`, the branch of its worktree or pull request, was started from or goes to.
    ("threads", "base_branch", "TEXT"),
    ("threads", "base_for", "TEXT"),
    // 1 once its worktree was switched to another branch: that is not Bunshn's to delete.
    ("threads", "switched", "INTEGER NOT NULL DEFAULT 0"),
    // The branch the turn began on.
    ("turns", "branch", "TEXT"),
    // 1 when the turn ended without its after-snapshot. One that a restart cut off has NULL.
    ("turns", "end_missed", "INTEGER"),
    // What was asked and how it was answered (an `ApprovalDecision`, 0..2), for observability.
    ("waits", "tool_name", "TEXT NOT NULL DEFAULT ''"),
    ("waits", "summary", "TEXT NOT NULL DEFAULT ''"),
    ("waits", "input_json", "TEXT NOT NULL DEFAULT ''"),
    ("waits", "question", "INTEGER NOT NULL DEFAULT 0"),
    ("waits", "decision", "INTEGER"),
    // `TurnTimes` in milliseconds: NULL is not recorded, -1 is `None`.
    ("turns", "begin_ms", "INTEGER"),
    ("turns", "thinking_ms", "INTEGER"),
    // `Project.steering`.
    ("projects", "steering", "TEXT NOT NULL DEFAULT ''"),
    // `Project.actions` as a JSON list.
    ("projects", "actions", "TEXT NOT NULL DEFAULT '[]'"),
    // `Project.setup` as JSON.
    ("projects", "setup", "TEXT NOT NULL DEFAULT ''"),
    // 1 when updates rebase (`Project.update_method`).
    ("projects", "rebase", "INTEGER NOT NULL DEFAULT 0"),
    // The pull request's title, for the search.
    ("threads", "pr_title", "TEXT NOT NULL DEFAULT ''"),
    // `CheckCounts` as JSON; NULL when it has no checks.
    ("threads", "pr_checks", "TEXT"),
    // `Tidy` as JSON: what to tidy up when the host has merged it.
    ("threads", "pr_tidy", "TEXT"),
    // Where a paired device last connected from, and when it was last here (Unix seconds).
    ("devices", "addr", "TEXT NOT NULL DEFAULT 'unknown'"),
    ("devices", "seen", "INTEGER NOT NULL DEFAULT 0"),
    // 1 once text from the web can be in the thread (`lookup::used_web`).
    ("threads", "web", "INTEGER NOT NULL DEFAULT 0"),
    // `notes::Told` as JSON; NULL while the agent's session knows no notes.
    ("threads", "notes_told", "TEXT"),
    ("threads", "reads", "TEXT"),
    ("threads", "reads_told", "TEXT"),
    ("threads", "reads_begun", "TEXT"),
    // 0 when the user switched memory off for the project.
    ("projects", "memory", "INTEGER NOT NULL DEFAULT 1"),
    // What `TurnCompleted` said of a turn that failed; NULL for one the user stopped.
    ("turns", "error", "TEXT"),
];

/// A message box's key in `unsent`.
fn box_key(to: &MessageTo) -> Result<String, ProtoError> {
    serde_json::to_string(to).map_err(internal)
}

fn permission_to_i(m: PermissionMode) -> i64 {
    match m {
        PermissionMode::Default => 0,
        PermissionMode::AcceptEdits => 1,
        PermissionMode::Plan => 2,
        PermissionMode::BypassPermissions => 3,
        PermissionMode::Auto => 4,
    }
}

fn permission_from_i(i: i64) -> PermissionMode {
    match i {
        1 => PermissionMode::AcceptEdits,
        2 => PermissionMode::Plan,
        3 => PermissionMode::BypassPermissions,
        4 => PermissionMode::Auto,
        _ => PermissionMode::Default,
    }
}

fn effort_to_i(e: Effort) -> i64 {
    match e {
        Effort::Low => 0,
        Effort::Medium => 1,
        Effort::High => 2,
        Effort::XHigh => 3,
        Effort::Max => 4,
    }
}

fn effort_from_i(i: i64) -> Option<Effort> {
    Some(match i {
        0 => Effort::Low,
        1 => Effort::Medium,
        2 => Effort::High,
        3 => Effort::XHigh,
        4 => Effort::Max,
        _ => return None,
    })
}

/// Thread levels: a top-level thread, its children and their children.
const MAX_DEPTH: usize = 3;
/// Children of one thread that may be working or waiting at once.
const MAX_BUSY_CHILDREN: usize = 8;
/// The child's reply quoted in a report to its parent.
const REPORT_MAX: usize = 1_500;
/// Days a settled thread waits before it is archived, until a client sets it.
const DEFAULT_AUTO_ARCHIVE_DAYS: u32 = 7;
/// What the agent limits may be set to.
const IDLE_MINUTES: RangeInclusive<u32> = 1..=120;
const WARM: RangeInclusive<u32> = 0..=32;

/// Whether the tool `name`, as any harness calls it, changes no file and runs no command.
pub(crate) fn only_reads(name: &str) -> bool {
    if let Some(own) = bunshn_client::words::own_tool(name) {
        return !matches!(own, "run_command" | "merge_thread");
    }
    matches!(
        name.to_ascii_lowercase().as_str(),
        "read"
            | "read_file"
            | "view"
            | "grep"
            | "grep_search"
            | "glob"
            | "search"
            | "search_web"
            | "find"
            | "find_by_name"
            | "list"
            | "list_dir"
            | "ls"
            | "fetch"
            | "read_url_content"
            | "think"
            | "webfetch"
            | "websearch"
            | "toolsearch"
            | "todowrite"
            | "askuserquestion"
    )
}

/// Added to a sub-thread's reply in its report: a claim of a change can be checked against it.
pub(crate) fn files_line(files: Option<u32>) -> String {
    files.map_or_else(String::new, |n| {
        format!("\n\nFiles changed in this turn: {n}")
    })
}

/// `s` cut to at most `max` bytes at a character boundary, with an ellipsis when cut.
fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

pub fn access_to_i(a: AgentAccess) -> i64 {
    match a {
        AgentAccess::Off => 0,
        AgentAccess::Tree => 1,
        AgentAccess::Project => 2,
        AgentAccess::All => 3,
    }
}

fn access_from_i(i: i64) -> AgentAccess {
    match i {
        0 => AgentAccess::Off,
        2 => AgentAccess::Project,
        3 => AgentAccess::All,
        _ => AgentAccess::Tree,
    }
}

pub(crate) fn origin_to_i(o: ThreadOrigin) -> i64 {
    match o {
        ThreadOrigin::Fork => 0,
        ThreadOrigin::Spawn => 1,
        ThreadOrigin::Agent => 2,
        ThreadOrigin::Side => 3,
    }
}

fn origin_from_i(i: i64) -> Option<ThreadOrigin> {
    match i {
        0 => Some(ThreadOrigin::Fork),
        1 => Some(ThreadOrigin::Spawn),
        2 => Some(ThreadOrigin::Agent),
        3 => Some(ThreadOrigin::Side),
        _ => None,
    }
}

fn status_to_i(s: ThreadStatus) -> i64 {
    match s {
        ThreadStatus::Idle => 0,
        ThreadStatus::Working => 1,
        ThreadStatus::NeedsYou => 2,
    }
}

pub(crate) fn status_from_i(i: i64) -> ThreadStatus {
    match i {
        1 => ThreadStatus::Working,
        2 => ThreadStatus::NeedsYou,
        _ => ThreadStatus::Idle,
    }
}

pub(crate) fn role_to_i(r: Role) -> i64 {
    match r {
        Role::User => 0,
        Role::Assistant => 1,
        Role::System => 2,
    }
}

fn role_from_i(i: i64) -> Role {
    match i {
        0 => Role::User,
        2 => Role::System,
        _ => Role::Assistant,
    }
}

pub fn provider_name(p: Provider) -> &'static str {
    match p {
        Provider::ClaudeCode => "Claude Code",
        Provider::OpenCode => "OpenCode",
        Provider::Codex => "Codex",
        Provider::Grok => "Grok Build",
        Provider::Antigravity => "Antigravity",
    }
}

pub(crate) fn provider_to_i(p: Provider) -> i64 {
    match p {
        Provider::ClaudeCode => 0,
        Provider::OpenCode => 1,
        Provider::Codex => 2,
        Provider::Grok => 3,
        Provider::Antigravity => 4,
    }
}

pub(crate) fn provider_from_i(i: i64) -> Provider {
    match i {
        1 => Provider::OpenCode,
        2 => Provider::Codex,
        3 => Provider::Grok,
        4 => Provider::Antigravity,
        _ => Provider::ClaudeCode,
    }
}

fn folder_list(json: &str) -> Vec<String> {
    serde_json::from_str(json).unwrap_or_default()
}

fn project_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: ProjectId(r.get(0)?),
        path: r.get(1)?,
        name: r.get(2)?,
        default_thread_id: ThreadId(r.get::<_, Option<String>>(3)?.unwrap_or_default()),
        single_thread: r.get::<_, i64>(4)? != 0,
        folders: folder_list(&r.get::<_, String>(5)?),
        steering: r.get(6)?,
        actions: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
        setup: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
        update_method: match r.get::<_, i64>(9)? {
            0 => UpdateMethod::Merge,
            _ => UpdateMethod::Rebase,
        },
    })
}

fn thread_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Thread> {
    let checks: Option<String> = r.get(27)?;
    let checks = checks.and_then(|c| serde_json::from_str(&c).ok());
    Ok(Thread {
        id: ThreadId(r.get(0)?),
        project_id: ProjectId(r.get(1)?),
        title: r.get(2)?,
        status: status_from_i(r.get(3)?),
        created_at: r.get(4)?,
        updated_at: r.get(5)?,
        provider: provider_from_i(r.get(6)?),
        model: r.get(7)?,
        permission_mode: permission_from_i(r.get(8)?),
        parent_id: r.get::<_, Option<String>>(9)?.map(ThreadId),
        origin: r.get::<_, Option<i64>>(10)?.and_then(origin_from_i),
        workspace: match (
            r.get::<_, Option<String>>(11)?,
            r.get::<_, Option<String>>(12)?,
        ) {
            (Some(path), Some(branch)) => Workspace::Worktree { path, branch },
            (Some(path), None) => Workspace::Folder { path },
            _ => Workspace::Main,
        },
        branch: r.get(13)?,
        pr: r.get::<_, Option<String>>(14)?.map(|url| PrInfo {
            url,
            number: r.get::<_, Option<i64>>(15).ok().flatten().map(|n| n as u64),
            state: match r.get::<_, Option<i64>>(16).ok().flatten() {
                Some(1) => PrState::Merged,
                Some(2) => PrState::Closed,
                _ => PrState::Open,
            },
            checks,
        }),
        agent: r.get(17)?,
        agent_access: r.get::<_, Option<i64>>(18)?.map(access_from_i),
        auto_continue: r.get::<_, i64>(19)? != 0,
        archived: r.get::<_, i64>(20)? != 0,
        settled_at: r.get(21)?,
        effort: r.get::<_, Option<i64>>(22)?.and_then(effort_from_i),
        pinned_at: r.get(23)?,
        // A list that does not read allows nothing.
        tools: r
            .get::<_, Option<String>>(24)?
            .map(|t| serde_json::from_str(&t).unwrap_or_default()),
        handoff: r
            .get::<_, Option<String>>(25)?
            .and_then(|p| Pending::read(&p))
            .map(|p| p.reason),
        unread_at: r.get(26)?,
    })
}

const THREAD_COLS: &str = "id, project_id, title, status, created_at, updated_at, provider, model, \
     permission_mode, parent_id, origin, workspace_path, workspace_branch, branch, pr_url, \
     pr_number, pr_state, agent, agent_access, auto_continue, archived, settled_at, effort, \
     pinned_at, tools, handoff, unread_at, pr_checks";

/// A project without a folder has its id for a path in the table, where each must be another.
const PROJECT_COLS: &str = "id, CASE WHEN path = id THEN '' ELSE path END, name, \
     default_thread_id, single_thread, folders, steering, actions, setup, rebase";

fn message_row(r: &rusqlite::Row<'_>, thread_id: &ThreadId) -> rusqlite::Result<Message> {
    Ok(Message {
        id: r.get(0)?,
        thread_id: thread_id.clone(),
        role: role_from_i(r.get(1)?),
        text: r.get(2)?,
        created_at: r.get(3)?,
        message_id: r.get(4)?,
    })
}

fn not_found(what: &str) -> ProtoError {
    ProtoError {
        code: ErrorCode::NotFound,
        message: format!("no such {what}"),
    }
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        // No disk flush for every commit, made under the store's lock. A power cut may lose the
        // last commits; in WAL mode the database is not corrupted by it.
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.pragma_update(None, "foreign_keys", "ON")?;
        // What is deleted is overwritten, not only marked as free.
        db.pragma_update(None, "secure_delete", "ON")?;
        db.execute_batch(SCHEMA)?;
        db.execute_batch(crate::devices::SCHEMA)?;
        db.execute_batch(crate::notes::SCHEMA)?;
        db.execute_batch(crate::goal::SCHEMA)?;
        db.execute_batch(crate::helpers::SCHEMA)?;
        db.execute_batch(crate::questions::SCHEMA)?;
        db.execute_batch(crate::widgets::SCHEMA)?;
        crate::widgets::tidy(&db)?;
        db.execute_batch(crate::allowed::SCHEMA)?;
        db.execute_batch(crate::message::SCHEMA)?;
        db.execute_batch(crate::widget_script::SCHEMA)?;
        crate::widget_script::tidy(&db)?;
        db.execute_batch(crate::code_mode::SCHEMA)?;
        for (table, col, decl) in ADDED_COLUMNS {
            let has = db
                .prepare(&format!(
                    "SELECT 1 FROM pragma_table_info('{table}') WHERE name = ?1"
                ))?
                .exists([col])?;
            if !has {
                db.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {col} {decl}"))?;
            }
        }
        // After ADDED_COLUMNS: older databases only now have `parent_id`.
        db.execute_batch(
            "CREATE INDEX IF NOT EXISTS messages_thread ON messages(thread_id);
             CREATE INDEX IF NOT EXISTS turns_thread ON turns(thread_id);
             CREATE INDEX IF NOT EXISTS tool_calls_page ON tool_calls(thread_id, after_message_id);
             CREATE INDEX IF NOT EXISTS tool_calls_started ON tool_calls(thread_id, started_at);
             CREATE INDEX IF NOT EXISTS threads_parent ON threads(parent_id);",
        )?;
        crate::search::set_up(&db)?;
        crate::resume::set_up(&db)?;
        crate::setup::set_up(&db)?;
        db.execute_batch(crate::repo_actions::SCHEMA)?;
        db.execute_batch(crate::skill_ask::SCHEMA)?;
        db.execute_batch(crate::project_trust::SCHEMA)?;
        let (bus, _) = broadcast::channel(1024);
        let (eph, _) = broadcast::channel(1024);
        let (kept_bus, _) = broadcast::channel(1024);
        let data_dir = path.parent().unwrap_or(Path::new("."));
        // The place of threads with no project. It has no default thread ('', where a project
        // from an older database has NULL) and comes last in the list. No event tells of it: a
        // client that knows it has never seen this server without it.
        let folders = data_dir.join("threads");
        std::fs::create_dir_all(&folders)?;
        let folders = folders.to_string_lossy();
        let moved = "UPDATE projects SET path = ?1 WHERE default_thread_id = ''";
        if db.execute(moved, [&folders])? == 0 {
            db.execute(
                "INSERT INTO projects(id, path, name, created_at, default_thread_id)
                 VALUES (?1, ?2, 'No project', ?3, '')",
                params![new_id(), folders, i64::MAX],
            )?;
        }
        let (ends, ends_rx) = mpsc::unbounded_channel();
        let checkpoints = Arc::new(Checkpoints::new(data_dir));
        let mut store = Self {
            db,
            bus,
            eph,
            clocks: Default::default(),
            kept_bus,
            ends,
            ends_rx: Some(ends_rx),
            checkpoints,
            data_dir: data_dir.to_path_buf(),
            mcp: None,
            held: Default::default(),
            restarting: false,
            setup_news: Default::default(),
            copying: HashSet::new(),
            stop_grace: crate::acp_adapter::CANCEL_GRACE,
            cert_sha256: String::new(),
            project_answers: Default::default(),
            own_claude: Vec::new(),
            held_projects: Default::default(),
            limits_read: Vec::new(),
            kept_models: Default::default(),
            suggested_early: Default::default(),
            cut_off: Vec::new(),
            widget_watches: Default::default(),
            pulls: Default::default(),
            scripts: Default::default(),
            sides: Default::default(),
            open_calls: Vec::new(),
        };
        store.recover()?;
        store.load_models();
        store.allow_git()?;
        Ok(store)
    }

    /// Agent processes do not survive a server restart: settle their threads, drop pending
    /// approvals but for the questions that wait after their turn (`questions.rs`), and give projects from older databases a default thread.
    fn recover(&mut self) -> Result<()> {
        let missing: Vec<(String, String)> = self
            .db
            .prepare("SELECT id, name FROM projects WHERE default_thread_id IS NULL")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let busy: Vec<String> = self
            .db
            .prepare("SELECT id FROM threads WHERE status != 0")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        self.cut_off = self
            .db
            .prepare(
                "SELECT thread_id, turn_id FROM turns
                 WHERE finished_at IS NULL AND before_commit IS NOT NULL ORDER BY rowid",
            )?
            .query_map([], |r| Ok((ThreadId(r.get(0)?), TurnId(r.get(1)?))))?
            .collect::<rusqlite::Result<_>>()?;
        // Before the turns: a helper that ended with its turn did not outlast it.
        let helped: Vec<String> = self
            .db
            .prepare("SELECT thread_id FROM helpers UNION SELECT thread_id FROM helper_runs")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for id in helped {
            self.helpers_gone(&ThreadId(id), |_| false);
        }
        self.mutate(|tx, events| {
            // A turn that was cut off asks nothing.
            tx.execute("DELETE FROM open_questions WHERE approval_id IS NULL", [])
                .map_err(internal)?;
            let waits = "(SELECT approval_id FROM open_questions)";
            tx.execute(
                &format!("DELETE FROM approvals WHERE approval_id NOT IN {waits}"),
                [],
            )
            .map_err(internal)?;
            // The answers begun to them.
            tx.execute(
                &format!(
                    "DELETE FROM unsent WHERE box LIKE '{{\"Answer\":%'
                     AND json_extract(box, '$.Answer[1]') NOT IN {waits}"
                ),
                [],
            )
            .map_err(internal)?;
            // MCP tokens of threads deleted before deletion took them along.
            tx.execute(
                "DELETE FROM config WHERE key LIKE 'mcp:%' AND value NOT IN (SELECT id FROM threads)",
                [],
            )
            .map_err(internal)?;
            tx.execute(
                &format!(
                    "UPDATE waits SET ended_at = ?1
                     WHERE ended_at IS NULL AND approval_id NOT IN {waits}"
                ),
                [now_ms()],
            )
            .map_err(internal)?;
            // The restart cut these off: their parents are still to hear of it.
            tx.execute(
                "UPDATE turns SET report_due = 1 WHERE finished_at IS NULL
                 AND thread_id IN (SELECT id FROM threads WHERE parent_id IS NOT NULL)",
                [],
            )
            .map_err(internal)?;
            tx.execute(
                "UPDATE turns SET finished_at = ?1, ok = 0 WHERE finished_at IS NULL",
                [now_ms()],
            )
            .map_err(internal)?;
            // Nor may a later turn of the user's end the run that it was.
            tx.execute(
                "UPDATE automation_runs SET state = 3, said = 'Bunshn restarted'
                 WHERE state IS NULL",
                [],
            )
            .map_err(internal)?;
            // The counter of the queue starts above what an older version put there.
            next_queue_seq(tx).map_err(internal)?;
            for (project_id, name) in missing {
                let thread = insert_thread(
                    tx,
                    events,
                    ProjectId(project_id.clone()),
                    name,
                    Provider::ClaudeCode,
                    None,
                    PermissionMode::Default,
                )?;
                tx.execute(
                    "UPDATE projects SET default_thread_id = ?2 WHERE id = ?1",
                    params![project_id, thread.id.0],
                )
                .map_err(internal)?;
            }
            for id in busy {
                set_status(tx, events, &ThreadId(id), ThreadStatus::Idle)?;
            }
            crate::goal::recover(tx, events)
        })
        .map_err(|e| anyhow::anyhow!(e.message))?;
        Ok(())
    }

    /// The number of the last event. It only grows, also across restarts.
    pub fn head(&self) -> Result<u64> {
        let head: Option<i64> = self
            .db
            .query_row("SELECT MAX(seq) FROM events", [], |r| r.get(0))?;
        Ok(head.unwrap_or(0) as u64)
    }

    pub fn projects(&self) -> Result<Vec<Project>, ProtoError> {
        self.db
            .prepare(&format!(
                "SELECT {PROJECT_COLS} FROM projects WHERE id != ?1 ORDER BY created_at, id"
            ))
            .and_then(|mut s| s.query_map([ORCHESTRATOR_PROJECT], project_row)?.collect())
            .map_err(internal)
    }

    fn snapshot(&self) -> Result<Snapshot> {
        let projects = self.projects().map_err(|e| anyhow::anyhow!(e.message))?;
        let threads = self
            .db
            .prepare(&format!(
                "SELECT {THREAD_COLS} FROM threads ORDER BY created_at, id"
            ))?
            .query_map([], thread_row)?
            .collect::<rusqlite::Result<_>>()?;
        let automations = self.automations().map_err(|e| anyhow::anyhow!(e.message))?;
        let queued = queue_of(&self.db, None)?;
        Ok(Snapshot {
            projects,
            threads,
            automations,
            queued,
            limited: self.limit_stops().map_err(|e| anyhow::anyhow!(e.message))?,
            auto_resume: self.auto_resume(),
            stashes: stashes_of(&self.db, None)?,
            setups: self.setups().map_err(|e| anyhow::anyhow!(e.message))?,
            goals: self.goals().map_err(|e| anyhow::anyhow!(e.message))?,
            goal_cap: self.goal_cap(),
            merges: open_merges(&self.db)?,
            rebased: live_rebases(&self.db)?,
        })
    }

    /// Events after `seq`. Fails if a stored event no longer decodes (older protocol).
    fn events_after(&self, seq: u64) -> Result<Vec<SeqEvent>> {
        let mut stmt = self
            .db
            .prepare("SELECT seq, payload FROM events WHERE seq > ?1 ORDER BY seq")?;
        let rows = stmt.query_map([seq as i64], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, payload) = row?;
            out.push((seq as u64, postcard::from_bytes(&payload)?));
        }
        Ok(out)
    }

    /// Live persisted events from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<SeqEvent> {
        self.bus.subscribe()
    }

    /// Forget all but the newest [`KEEP_EVENTS`] events: the log only serves replays to
    /// reconnecting clients, and older ones get a snapshot. The newest row stays, so a `seq` is
    /// never reused.
    pub fn prune_events(&self) -> Result<usize, ProtoError> {
        self.db
            .execute(
                "DELETE FROM events WHERE seq <= (SELECT MAX(seq) FROM events) - ?1",
                [KEEP_EVENTS as i64],
            )
            .map_err(internal)
    }

    /// Subscribe and read the catch-up data under one lock, so nothing is missed or duplicated.
    pub fn attach(&self, last_seq: Option<u64>) -> Result<Attach> {
        let live = self.bus.subscribe();
        let ephemeral = self.eph.subscribe();
        let kept_changes = self.kept_bus.subscribe();
        let unsent = self.unsent()?;
        let head = self.head()?;
        let first: Option<i64> = self
            .db
            .query_row("SELECT MIN(seq) FROM events", [], |r| r.get(0))?;
        // The log is replayable if `n` is at most the head, every event after it is still stored,
        // and there are not so many that a snapshot is cheaper.
        let replayable =
            |n: u64| n <= head && head - n <= MAX_REPLAY && first.is_none_or(|f| n + 1 >= f as u64);
        // An undecodable log (written by an older protocol) falls back to a snapshot.
        let replay = last_seq
            .filter(|&n| replayable(n))
            .and_then(|n| self.events_after(n).ok());
        match replay {
            Some(replay) => Ok(Attach {
                head,
                snapshot: None,
                replay,
                live,
                ephemeral,
                unsent,
                kept_changes,
            }),
            None => Ok(Attach {
                head,
                snapshot: Some(self.snapshot()?),
                replay: Vec::new(),
                live,
                ephemeral,
                unsent,
                kept_changes,
            }),
        }
    }

    /// The unsent messages, for what they keep of the uploads.
    pub fn drafts(&self) -> Result<attachments::Drafts, ProtoError> {
        let mut stmt = self
            .db
            .prepare("SELECT json FROM unsent")
            .map_err(internal)?;
        let rows = stmt.query_map([], |r| r.get(0)).map_err(internal)?;
        let rows = rows.collect::<Result<_, _>>().map_err(internal)?;
        Ok(attachments::Drafts(rows))
    }

    /// What every message box has that is not sent.
    fn unsent(&self) -> Result<Vec<Unsent>> {
        let mut stmt = self.db.prepare("SELECT json FROM unsent")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for json in rows {
            // One that only a newer server can read must not keep every client out.
            out.extend(serde_json::from_str::<Unsent>(&json?));
        }
        Ok(out)
    }

    /// Keep a message box's unsent text and files (nothing when it is empty) and tell every
    /// connection.
    /// Not an event: the log would hold every version of it, with text the user has since
    /// deleted.
    fn set_unsent(&self, u: Unsent) -> Result<Response, ProtoError> {
        if u.text.len() > MAX_UNSENT {
            return Err(bad(format!("unsent text is over {MAX_UNSENT} bytes")));
        }
        let long = |f: &UnsentFile| {
            let (FileAt::Upload(at) | FileAt::Message(at)) = &f.at;
            f.name.len().max(at.len()) > 4096
        };
        if u.files.len() > MAX_UNSENT_FILES || u.files.iter().any(long) {
            return Err(bad("too many attached files, or too long a name"));
        }
        let thread = u.to.thread();
        match &u.to {
            MessageTo::New(p) => self.exists("project", &p.0),
            MessageTo::Thread(t)
            | MessageTo::Child(ChildOf::Spawn(t) | ChildOf::Fork(t, _) | ChildOf::Side(t)) => {
                self.thread_exists(t)
            }
            // Emptied after the answer: nothing is wrong with that.
            MessageTo::Answer(t, _) if u.is_empty() => self.thread_exists(t),
            MessageTo::Answer(t, a) => self
                .db
                .prepare("SELECT 1 FROM approvals WHERE approval_id = ?1 AND thread_id = ?2")
                .and_then(|mut s| s.exists([&a.0, &t.0]))
                .map_err(internal)?
                .then_some(())
                .ok_or_else(|| not_found("question")),
        }?;
        let key = box_key(&u.to)?;
        let json = serde_json::to_string(&u).map_err(internal)?;
        let others: u32 = self
            .db
            .query_row(
                "SELECT COALESCE(SUM(LENGTH(CAST(json AS BLOB))), 0) FROM unsent WHERE box <> ?1",
                [&key],
                |r| r.get(0),
            )
            .map_err(internal)?;
        // All of it goes out in one `Welcome` frame: too big for one, and nobody could connect.
        if others as usize + json.len() > MAX_FRAME / 2 {
            return Err(bad("too much unsent text is kept already"));
        }
        let before = self.unsent().map_err(internal)?;
        let before = before.into_iter().find(|b| b.to == u.to);
        if u.is_empty() {
            self.db.execute("DELETE FROM unsent WHERE box = ?1", [key])
        } else {
            self.db.execute(
                "INSERT INTO unsent(box, thread_id, json) VALUES (?1, ?2, ?3)
                 ON CONFLICT(box) DO UPDATE SET json = excluded.json",
                params![key, thread.map(|t| &t.0), json],
            )
        }
        .map_err(internal)?;
        let files = before.iter().flat_map(|b| &b.files);
        let dropped: Vec<_> = files
            .filter(|f| !u.files.contains(f))
            .map(|f| &f.at)
            .collect();
        attachments::release(&self.data_dir, &dropped);
        // No receivers is fine.
        let _ = self.kept_bus.send(EphemeralEvent::UnsentChanged(u));
        Ok(Response::Ok)
    }

    /// `text`, with the files it names, went to `to`: its message box is empty now, unless it has
    /// something else already.
    pub fn sent(&self, to: MessageTo, text: &str) {
        let emptied = self.unsent().map_err(internal).and_then(|kept| {
            // The box holds the message without the list of files attached to it. Each file has
            // its id in either place.
            let (paths, text) = bunshn_protocol::split_attachments(text);
            let ids = |files: Vec<FileAt>| -> BTreeSet<String> {
                let id = |at| attachments::id_of(at).to_owned();
                files.iter().map(id).collect()
            };
            let sent = ids(paths.iter().map(|p| FileAt::Message((*p).into())).collect());
            let same = |u: &Unsent| {
                let there = ids(u.files.iter().map(|f| f.at.clone()).collect());
                u.to == to && u.text.trim() == text.trim() && there == sent
            };
            if kept.iter().any(same) {
                self.set_unsent(Unsent::nothing(to))?;
            }
            Ok(())
        });
        if let Err(e) = emptied {
            eprintln!("unsent text: {}", e.message);
        }
    }

    /// The thread at the top of `thread`'s tree, which has the scratchpad for all of it.
    fn top(&self, thread: &ThreadId) -> Result<ThreadId, ProtoError> {
        let mut t = self.ctx(thread)?.thread;
        while let Some(p) = t.parent_id {
            t = self.ctx(&p)?.thread;
        }
        Ok(t.id)
    }

    /// The scratchpad `thread` shares, oldest page first.
    pub fn scratch(&self, thread: &ThreadId) -> Result<Vec<ScratchPage>, ProtoError> {
        let top = self.top(thread)?;
        self.db
            .prepare(
                "SELECT id, text, version, by_thread, mark, web FROM scratch
                 WHERE thread_id = ?1 ORDER BY id",
            )
            .and_then(|mut s| {
                s.query_map([top.0], |r| {
                    Ok(ScratchPage {
                        id: r.get(0)?,
                        text: r.get(1)?,
                        version: r.get::<_, i64>(2)? as u64,
                        by: r.get::<_, Option<String>>(3)?.map(ThreadId),
                        mark: r.get::<_, i64>(4)? as u64,
                        web: r.get(5)?,
                    })
                })?
                .collect()
            })
            .map_err(internal)
    }

    /// Whether text from the web can be on a page, whoever wrote on it since.
    pub fn scratch_web(&self, page: i64) -> bool {
        let sql = "SELECT web FROM scratch WHERE id = ?1";
        // Not known is not a no.
        self.db.query_row(sql, [page], |r| r.get(0)).unwrap_or(true)
    }

    /// Write a page of the scratchpad `thread` shares, or a new one, and tell every connection.
    /// Returns it as it is now: untouched when it is not at version `base` any more. `mark` is
    /// the user's (`SetScratch`); without one it is `thread`'s agent that writes. Not an event,
    /// for the same reason as unsent text.
    pub fn set_scratch(
        &self,
        thread: &ThreadId,
        id: Option<i64>,
        text: &str,
        base: u64,
        mark: Option<u64>,
    ) -> Result<ScratchPage, ProtoError> {
        let text = text.replace("\r\n", "\n");
        if text.len() > MAX_SCRATCH {
            let kb = MAX_SCRATCH / 1024;
            return Err(bad(format!("a scratchpad page holds at most {kb} KB")));
        }
        let pages = self.scratch(thread)?;
        let mut page = match id {
            Some(id) => (pages.into_iter().find(|p| p.id == id))
                .ok_or_else(|| not_found("scratchpad page"))?,
            None if pages.len() >= MAX_SCRATCH_PAGES => {
                let full = format!("the scratchpad has {MAX_SCRATCH_PAGES} pages, the most it can");
                return Err(bad(full));
            }
            None => ScratchPage {
                id: 0,
                text: String::new(),
                version: base,
                by: None,
                mark: 0,
                web: false,
            },
        };
        if page.version != base {
            return Ok(page);
        }
        page.text = text;
        page.version += 1;
        page.by = mark.is_none().then(|| thread.clone());
        page.mark = mark.unwrap_or(page.mark);
        page.web = page.web
            || page.by.is_some() && {
                let threads = self.threads()?;
                let me = threads.iter().find(|t| t.id == *thread);
                me.is_none_or(|t| crate::lookup::used_web(self, &threads, t))
            };
        let top = self.top(thread)?;
        self.db
            .execute(
                "INSERT INTO scratch(id, thread_id, text, version, by_thread, mark, web)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(id) DO UPDATE SET text = excluded.text, version = excluded.version,
                     by_thread = excluded.by_thread, mark = excluded.mark, web = excluded.web",
                params![
                    id,
                    top.0,
                    page.text,
                    page.version as i64,
                    page.by.as_ref().map(|t| &t.0),
                    page.mark as i64,
                    page.web
                ],
            )
            .map_err(internal)?;
        page.id = id.unwrap_or_else(|| self.db.last_insert_rowid());
        let _ = self.kept_bus.send(EphemeralEvent::ScratchChanged {
            thread_id: top,
            page: page.clone(),
        });
        Ok(page)
    }

    fn delete_scratch(&self, thread: &ThreadId, id: i64) -> Result<Response, ProtoError> {
        let thread_id = self.top(thread)?;
        self.db
            .execute(
                "DELETE FROM scratch WHERE id = ?1 AND thread_id = ?2",
                params![id, thread_id.0],
            )
            .map_err(internal)?;
        let _ = self
            .kept_bus
            .send(EphemeralEvent::ScratchDeleted { thread_id, id });
        Ok(Response::Ok)
    }

    /// Live-only events from now on.
    pub fn subscribe_ephemeral(&self) -> broadcast::Receiver<EphemeralEvent> {
        self.eph.subscribe()
    }

    /// How many files `turn` changed, if it was snapshotted before and after.
    pub fn files_changed(&self, turn: &TurnId) -> Option<u32> {
        self.db
            .query_row(
                "SELECT files_changed FROM turns WHERE turn_id = ?1
                 AND before_commit IS NOT NULL AND after_commit IS NOT NULL",
                [&turn.0],
                |r| r.get(0),
            )
            .ok()
    }

    /// The count a report says for `turn`. No 0 when a tool may have written: the snapshots
    /// see only the thread's own folder, not a worktree the agent made elsewhere.
    pub fn files_said(&self, turn: &TurnId) -> Option<u32> {
        let n = self.files_changed(turn)?;
        (n > 0 || !self.may_have_written(turn)).then_some(n)
    }

    /// Whether `turn` called a tool that is not known to only read, or a helper from before it did.
    fn may_have_written(&self, turn: &TurnId) -> bool {
        let helped = self.db.query_row(
            "SELECT EXISTS (SELECT 1 FROM turns t JOIN helper_runs r ON r.thread_id = t.thread_id
                AND r.wrote >= t.started_at AND r.began <= COALESCE(t.finished_at, r.began)
             WHERE t.turn_id = ?1)",
            [&turn.0],
            |r| r.get(0),
        );
        if helped.unwrap_or(true) {
            return true;
        }
        let names = || -> rusqlite::Result<Vec<String>> {
            self.db
                .prepare_cached(
                    "SELECT c.name FROM turns t JOIN tool_calls c ON c.thread_id = t.thread_id
                     AND c.started_at >= t.started_at
                     AND c.started_at <= COALESCE(t.finished_at, c.started_at)
                     WHERE t.turn_id = ?1",
                )?
                .query_map([&turn.0], |r| r.get(0))?
                .collect()
        };
        names().map_or(true, |all| all.iter().any(|n| !only_reads(n)))
    }

    /// The turn `thread_id` is in.
    pub fn open_turn(&self, thread_id: &ThreadId) -> Option<TurnId> {
        self.db
            .query_row(
                "SELECT turn_id FROM turns WHERE thread_id = ?1 AND finished_at IS NULL
                 ORDER BY rowid DESC LIMIT 1",
                [&thread_id.0],
                |r| Ok(TurnId(r.get(0)?)),
            )
            .ok()
    }

    pub fn last_finished_turn(&self, thread_id: &ThreadId) -> Option<TurnId> {
        self.db
            .query_row(
                "SELECT turn_id FROM turns WHERE thread_id = ?1 AND finished_at IS NOT NULL
                 ORDER BY rowid DESC LIMIT 1",
                [&thread_id.0],
                |r| Ok(TurnId(r.get(0)?)),
            )
            .ok()
    }

    /// The agent of `thread` shows `place`. A document is named in the report of its turn.
    pub fn shown(&self, thread: &ThreadId, place: &ShownPlace) -> Result<(), ProtoError> {
        if !matches!(place, ShownPlace::File { .. } | ShownPlace::Page(_)) {
            return Ok(());
        }
        let Some(turn) = self.open_turn(thread) else {
            return Ok(());
        };
        let json = serde_json::to_string(place).map_err(internal)?;
        self.db
            .execute(
                "UPDATE turns SET shown = ?2 WHERE turn_id = ?1",
                [&turn.0, &json],
            )
            .map(drop)
            .map_err(internal)
    }

    /// The document that was shown last in `turn`.
    pub fn document(&self, turn: &TurnId) -> Option<ShownPlace> {
        let shown = self.db.query_row(
            "SELECT shown FROM turns WHERE turn_id = ?1",
            [&turn.0],
            |r| r.get::<_, Option<String>>(0),
        );
        serde_json::from_str(&shown.ok()??).ok()
    }

    /// Append a system note to a thread's timeline.
    pub fn note(&mut self, thread_id: &ThreadId, text: String) -> Result<(), ProtoError> {
        self.mutate(|tx, events| {
            let note = Event::MessageAppended {
                thread_id: thread_id.clone(),
                role: Role::System,
                text,
                message_id: None,
            };
            record(tx, events, note)?;
            touch(tx, events, thread_id)
        })
    }

    /// Keep a reading of an account's limits, for eight days, and say when each will be full at
    /// the pace so far: only once a tenth of its window has passed and it was read three times.
    pub fn pace(
        &self,
        provider: Provider,
        windows: &mut [LimitWindow],
        now: i64,
    ) -> anyhow::Result<()> {
        let key = crate::defaults::key(provider);
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM limit_readings WHERE at < ?1",
            [now - 8 * 86_400_000],
        )?;
        for w in windows {
            tx.execute(
                "INSERT INTO limit_readings(provider, name, at, used, resets_at)
                 VALUES(?1, ?2, ?3, ?4, ?5)",
                params![key, w.short, now, w.used, w.resets_at],
            )?;
            let (Some(resets), Some(minutes)) = (w.resets_at, w.minutes) else {
                continue;
            };
            let read: i64 = tx.query_row(
                "SELECT COUNT(*) FROM limit_readings
                 WHERE provider = ?1 AND name = ?2 AND ABS(resets_at - ?3) < ?4",
                params![key, w.short, resets, SAME_RESET],
                |r| r.get(0),
            )?;
            let length = i64::from(minutes) * 60_000;
            let start = resets - length;
            let passed = now - start;
            if read >= 3 && w.used > 0 && !w.full && passed * 10 >= length {
                let full = start + passed.saturating_mul(1000) / i64::from(w.used);
                w.full_at = (full > now && full < resets).then_some(full);
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// How the limit called `name` filled up until the reset at `resets_at`.
    fn limit_history(
        &self,
        provider: Provider,
        name: &str,
        resets_at: Option<i64>,
    ) -> anyhow::Result<Vec<LimitReading>> {
        let key = crate::defaults::key(provider);
        let mut newest = self
            .db
            .prepare(
                "SELECT at, used FROM limit_readings
                 WHERE provider = ?1 AND name = ?2
                   AND (resets_at IS ?3 OR ABS(resets_at - ?3) < ?4)
                 ORDER BY at DESC LIMIT ?5",
            )?
            .query_map(
                params![key, name, resets_at, SAME_RESET, MAX_HISTORY],
                |r| {
                    Ok(LimitReading {
                        at: r.get(0)?,
                        used: r.get(1)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        newest.reverse();
        Ok(newest)
    }

    /// Broadcast a live-only event (never logged).
    pub fn ephemeral(&self, event: EphemeralEvent) {
        self.clocks.streamed(&event);
        let _ = self.eph.send(event);
    }

    /// The same for one that no client may miss.
    pub fn kept(&self, event: EphemeralEvent) {
        let _ = self.kept_bus.send(event);
    }

    /// The thread's latest call of Bunshn's tool `tool` that has not returned yet. Each harness
    /// puts its own prefix before the name. What a script calls is known without this.
    pub fn open_call(&self, thread: &ThreadId, tool: &str) -> Option<String> {
        let call = self.db.query_row(
            "SELECT call_id FROM tool_calls
             WHERE thread_id = ?1 AND ok IS NULL AND substr(name, -length(?2)) = ?2
             AND substr(call_id, 1, length(?3)) <> ?3
             ORDER BY rowid DESC LIMIT 1",
            [&thread.0, tool, bunshn_client::words::SCRIPT_CALL],
            |r| r.get(0),
        );
        call.optional().ok().flatten()
    }

    pub fn handle(&mut self, req: Request) -> Result<Response, ProtoError> {
        match req {
            Request::ListProjects => Ok(Response::Projects(self.projects()?)),
            Request::AddProject { path } => self.add_project(path),
            Request::NewProject { name } => self.new_project(&name),
            Request::CreateThread {
                project_id,
                title,
                provider,
                model,
                permission_mode,
            } => self.create_thread(project_id, title, provider, model, permission_mode),
            // With `worktree`, `Core` creates the worktree once the child exists.
            Request::SpawnThread {
                parent_id,
                title,
                worktree,
                ..
            } => self.child_thread(&parent_id, ThreadOrigin::Spawn, title, None, None, worktree),
            Request::ForkThread {
                thread_id,
                before_user_message,
                title,
            } => {
                let ctx = self.ctx(&thread_id)?;
                let base = self.fork_base(&ctx.thread, before_user_message)?;
                let title = if title.trim().is_empty() {
                    format!("{} (fork)", ctx.thread.title)
                } else {
                    title
                };
                let made =
                    self.child_thread(&thread_id, ThreadOrigin::Fork, title, None, None, false)?;
                self.forked(made, base)
            }
            Request::GetMessages { thread_id } => self.get_messages(thread_id),
            Request::GetTimeline { thread_id } => self.get_timeline(thread_id),
            Request::GetTimelinePage {
                thread_id,
                before,
                limit,
            } => self.get_timeline_page(thread_id, before, limit),
            Request::GetTimelineAround {
                thread_id,
                at,
                before,
                after,
            } => self.get_timeline_around(thread_id, at, before, after),
            Request::SetHandoff { thread_id, empty } => self.set_handoff(&thread_id, empty),
            Request::GetHandoff { thread_id, id } => self.get_handoff(&thread_id, id),
            Request::SetThreadOptions {
                thread_id,
                model,
                permission_mode,
            } => self.set_options(thread_id, model, permission_mode),
            Request::SetThreadProvider {
                thread_id,
                provider,
                model,
            } => self.set_provider(thread_id, provider, model, None),
            Request::RenameThread { thread_id, title } => self.rename_thread(thread_id, title),
            Request::SetThreadAgent { thread_id, agent } => self.set_agent(thread_id, agent),
            Request::SetThreadEffort { thread_id, effort } => self.set_effort(thread_id, effort),
            Request::SetAgentAccess { thread_id, access } => self.set_thread_flag(
                &thread_id,
                "UPDATE threads SET agent_access = ?2 WHERE id = ?1",
                access.map(access_to_i),
            ),
            Request::SetAutoContinue { thread_id, on } => self.set_thread_flag(
                &thread_id,
                "UPDATE threads SET auto_continue = ?2 WHERE id = ?1",
                Some(i64::from(on)),
            ),
            Request::ArchiveThread {
                thread_id,
                archived,
            } => self.archive_thread(&thread_id, archived),
            Request::SettleThread { thread_id, settled } => self.settle_thread(&thread_id, settled),
            Request::PinThread { thread_id, pinned } => self.pin_thread(&thread_id, pinned),
            Request::MarkRead { thread_id } => self.mark_read(&thread_id),
            Request::SetUnsent(u) => self.set_unsent(u),
            Request::GetScratch { thread_id } => self.scratch(&thread_id).map(Response::Scratch),
            Request::SetScratch {
                thread_id,
                id,
                text,
                base,
                mark,
            } => self
                .set_scratch(&thread_id, id, &text, base, Some(mark))
                .map(|page| Response::Scratch(vec![page])),
            Request::DeleteScratch { thread_id, id } => self.delete_scratch(&thread_id, id),
            Request::SetProjectSingleThread { project_id, on } => {
                self.set_single_thread(&project_id, on)
            }
            Request::SetProjectFolders {
                project_id,
                folders,
            } => self.set_folders(&project_id, folders),
            Request::RenameProject { project_id, name } => self.rename_project(&project_id, &name),
            Request::SetUpdateMethod { project_id, method } => {
                self.set_update_method(&project_id, method)
            }
            Request::SetProjectLink {
                project_id,
                linked,
                rev,
                carried,
            } => self.set_project_link(&project_id, linked, rev, carried),
            Request::SetProjectSteering { project_id, text } => {
                self.set_steering(&project_id, &text)
            }
            Request::ListNotes(scope) => self.list_notes(&scope),
            Request::ListThreadNotes { thread_id } => self.thread_notes(&thread_id),
            Request::SaveNote {
                id,
                scope,
                title,
                text,
                files,
                base,
            } => self.save_note(id, scope, (title, text, files), base),
            Request::DeleteNote { id } => self.delete_note(id),
            Request::RestoreNote { id, version } => self.restore_note(id, version),
            Request::KeepNote { card, keep } => self.keep_note(card, keep),
            Request::PinNote { id, pinned } => self.pin_note(id, pinned),
            Request::SetMemory { project_id, on } => self.set_memory(project_id, on),
            Request::SetProjectActions {
                project_id,
                actions,
            } => self.set_actions(&project_id, actions),
            Request::SetProjectSetup { project_id, setup } => self.set_setup(&project_id, setup),
            Request::SetAutoArchive { days } => self.set_auto_archive(days),
            Request::GetAgentLimits => Ok(Response::AgentLimits(self.agent_limits())),
            Request::SetAgentLimits {
                sub_thread_minutes,
                other_minutes,
                warm,
                priority,
            } => self
                .set_agent_limits(sub_thread_minutes, other_minutes, warm, priority)
                .map(Response::AgentLimits),
            Request::SetCodeMode { on } => {
                self.set_config("code_mode", Some(if on { "on" } else { "off" }))?;
                Ok(Response::Ok)
            }
            Request::SetComputerLook(look) => self.set_computer_look(look).map(|()| Response::Ok),
            Request::ResumeAtReset { thread_id } => {
                self.plan_resume(&thread_id)?;
                Ok(Response::Ok)
            }
            Request::SetAutoResume { on } => {
                self.set_auto_resume(on)?;
                Ok(Response::Ok)
            }
            Request::SetGoalDefaults(cap) => self.set_goal_cap(cap).map(|()| Response::Ok),
            Request::SetPromptSuggestions { provider, on } => {
                self.set_suggests(provider, on).map(|()| Response::Ok)
            }
            Request::GetPromptSuggestions { provider } => {
                Ok(Response::PromptSuggestions(self.suggests(provider)))
            }
            Request::Orchestrator => self.orchestrator().map(Response::Thread),
            Request::DeleteAutomation { id } => self.delete_automation(&id),
            Request::GetTurns { thread_id } => self
                .thread_exists(&thread_id)
                .and_then(|()| self.turns(&thread_id))
                .map(Response::Turns),
            Request::Overview { since } => self.overview(since).map(Response::Overview),
            Request::LimitHistory {
                provider,
                name,
                resets_at,
            } => self
                .limit_history(provider, &name, resets_at)
                .map(Response::LimitHistory)
                .map_err(internal),
            Request::CancelQueuedPrompt { thread_id, id } => {
                self.cancel_queued(&thread_id, id).map(|()| Response::Ok)
            }
            Request::EditQueuedPrompt {
                thread_id,
                id,
                text,
            } => self
                .edit_queued(&thread_id, id, &text)
                .map(|()| Response::Ok),
            Request::MoveQueuedPrompt {
                thread_id,
                id,
                before,
            } => self
                .move_queued(&thread_id, id, before)
                .map(|()| Response::Ok),
            Request::SendPrompt { .. }
            | Request::SendMessage(_)
            | Request::StartThread(_)
            | Request::QueuePrompt { .. }
            | Request::SteerPrompt { .. }
            | Request::SendQueuedNow { .. }
            | Request::Interrupt { .. }
            | Request::AnswerApproval { .. }
            | Request::AllowFor { .. }
            | Request::AnswerQuestion { .. }
            | Request::AllowWithKeys { .. }
            | Request::GetDiff { .. }
            | Request::RevertFile { .. }
            | Request::RevertHunk { .. }
            | Request::CommitHunks { .. }
            | Request::RewindToTurn { .. }
            | Request::CreateWorktree { .. }
            | Request::GetGitStatus { .. }
            | Request::ListBranches { .. }
            | Request::Commit { .. }
            | Request::MergeIntoParent { .. }
            | Request::Push { .. }
            | Request::CreatePullRequest { .. }
            | Request::RemoveWorktree { .. }
            | Request::GenerateCommitMessage { .. }
            | Request::ListDir { .. }
            | Request::ReadFile { .. }
            | Request::WriteFile { .. }
            | Request::ListAgents { .. }
            | Request::ListModels { .. }
            | Request::OpenTerminal { .. }
            | Request::TerminalInput { .. }
            | Request::ResizeTerminal { .. }
            | Request::CloseTerminal { .. }
            | Request::WatchTerminal { .. }
            | Request::Follow { .. }
            | Request::GetWidgets { .. }
            | Request::SetWidget { .. }
            | Request::PressWidget { .. }
            | Request::ListHarnesses
            | Request::HarnessDefault { .. }
            | Request::PlanLimits { .. }
            | Request::CancelResume { .. }
            | Request::GoOn { .. }
            | Request::SetGoal { .. }
            | Request::PauseGoal { .. }
            | Request::ResumeGoal { .. }
            | Request::ClearGoal { .. }
            | Request::ListCommands { .. }
            | Request::PolishText { .. }
            | Request::Transcribe { .. }
            | Request::Speak { .. }
            | Request::GetVoice { .. }
            | Request::DownloadVoice { .. }
            | Request::CancelVoiceDownload
            | Request::RemoveVoice
            | Request::PairToken
            | Request::ListClients
            | Request::RemoveDevice { .. }
            | Request::ReadImage { .. }
            | Request::GetGitSettings
            | Request::SetGitSettings { .. }
            | Request::ListForges
            | Request::ForgeSignIn { .. }
            | Request::ForgeSignInPoll { .. }
            | Request::ForgeSetToken { .. }
            | Request::ForgeSignOut { .. }
            | Request::BrowseFolders { .. }
            | Request::ProjectFacts { .. }
            | Request::Mcp { .. }
            | Request::LspDiagnostics { .. }
            | Request::LspHover { .. }
            | Request::AllowLanguageServers { .. }
            | Request::CodeOutline { .. }
            | Request::CodeSearch { .. }
            | Request::Search { .. }
            | Request::FindInThread { .. }
            | Request::CodeMap { .. }
            | Request::FindFiles { .. }
            | Request::SaveAutomation(_)
            | Request::RunAutomation { .. }
            | Request::GetAutomationLogs
            | Request::SetAutomationOptions { .. }
            | Request::DraftAutomation { .. }
            | Request::TellLayout { .. }
            | Request::LastLayout
            | Request::LayoutDone { .. }
            | Request::DeleteThread { .. }
            | Request::DeleteThreadStashed { .. }
            | Request::RemoveProjectStashed { .. }
            | Request::ListBranchesDetailed { .. }
            | Request::Fetch { .. }
            | Request::SwitchBranch { .. }
            | Request::Pull { .. }
            | Request::UpdateFromBase { .. }
            | Request::RestoreStash { .. }
            | Request::StashToBranch { .. }
            | Request::DropStash { .. }
            | Request::StartMerge { .. }
            | Request::SolveStash { .. }
            | Request::PrepareMergeFix { .. }
            | Request::GetConflict { .. }
            | Request::ResolveConflict { .. }
            | Request::FinishMerge { .. }
            | Request::AbortMerge { .. }
            | Request::BringIn { .. }
            | Request::UndoRebase { .. }
            | Request::ForcePush { .. }
            | Request::TakeRemote { .. }
            | Request::PreviewMove { .. }
            | Request::MoveThread { .. }
            | Request::GetPullRequest { .. }
            | Request::GetCheckLog { .. }
            | Request::PrepareCheckFix { .. }
            | Request::MergePullRequest { .. }
            | Request::SetAutoMerge { .. }
            | Request::MarkPullRequestReady { .. }
            | Request::SuggestActions { .. }
            | Request::RunAction { .. }
            | Request::RunScript { .. }
            | Request::PrepareRunFix { .. }
            | Request::SkipSetup { .. }
            | Request::RetrySetup { .. }
            | Request::GetSharedActions { .. }
            | Request::TrustActions { .. }
            | Request::ForgetActionsTrust { .. }
            | Request::Upload { .. }
            | Request::ReadAttached { .. }
            | Request::StartWithFiles { .. }
            | Request::SendWithFiles { .. }
            | Request::RemoveProject { .. }
            | Request::GetRuns { .. }
            | Request::GetAddresses { .. }
            | Request::ClearContext { .. }
            | Request::RestartAgent { .. }
            | Request::ListToolServers { .. }
            | Request::ListSharedTools
            | Request::ListSkills { .. }
            | Request::CheckSharedTool(_)
            | Request::KeySharedTool { .. }
            | Request::SignInSharedTool { .. }
            | Request::SignedInSharedTool { .. }
            | Request::AddSharedTool { .. }
            | Request::SetSharedTool { .. }
            | Request::RemoveSharedTool { .. }
            | Request::FindSharedTools
            | Request::PreviewHandoff { .. }
            | Request::HarnessModels { .. }
            | Request::GoOnWith { .. }
            | Request::Run { .. } => Err(bad("request needs the server core")),
            Request::SetProjectRuns { project_id, runs } => {
                self.set_project_runs(&project_id, runs)
            }
            Request::SetChildEffort(children) => self.set_child_effort(children),
            Request::SetThreadExtra { thread_id, on } => self.set_thread_extra(&thread_id, on),
            Request::NotTyped { texts } => self.pasted(&texts),
            Request::GetHelpers { thread_id } => self.helpers(&thread_id),
            Request::ListAllowed => self.allowed_lines().map(Response::Allowed),
            Request::TakeBackAllowed { id } => self.take_back(id).map(|()| Response::Ok),
            Request::GetFigures {
                thread_id,
                subs,
                turn,
            } => self
                .figures(&thread_id, subs, turn.as_ref(), &|_| true)
                .map(|f| Response::Figures(Box::new(f))),
            Request::GetEvents { thread_id, ask } => self
                .events(&thread_id, &ask, &|_| true)
                .map(Response::Events),
            Request::GetEventDetail { thread_id, id } => self
                .event_detail(&thread_id, &id)
                .map(Response::EventDetail),
            Request::GetTurnTimes { thread_id, turn_id } => {
                self.turn_times(&thread_id, turn_id.as_ref())
            }
            Request::GetHelper {
                thread_id,
                call_id,
                after,
            } => self.helper(&thread_id, &call_id, after),
        }
    }

    /// Run `f` in a transaction, then broadcast the events it appended.
    pub(crate) fn mutate<T>(
        &mut self,
        f: impl FnOnce(&Transaction<'_>, &mut Vec<SeqEvent>) -> Result<T, ProtoError>,
    ) -> Result<T, ProtoError> {
        let tx = self.db.transaction().map_err(internal)?;
        let mut events = Vec::new();
        let out = f(&tx, &mut events)?;
        tx.commit().map_err(internal)?;
        let mut heard = crate::widgets::Heard::default();
        for ev in events {
            heard.add(&ev.1);
            // No receivers is fine.
            if matches!(
                ev.1,
                Event::TurnCompleted { .. } | Event::ApprovalRequested { .. }
            ) {
                let _ = self.ends.send(ev.1.clone());
            }
            let _ = self.bus.send(ev);
        }
        if !heard.nothing() {
            self.widgets_hear(heard);
        }
        Ok(out)
    }

    fn add_project(&mut self, path: String) -> Result<Response, ProtoError> {
        let p = Path::new(&path);
        if !p.is_dir() {
            return Err(bad(format!("not a directory: {path}")));
        }
        let name = p
            .file_name()
            .map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned());
        self.insert_project(name, Some(path))
    }

    /// A project without a folder.
    fn new_project(&mut self, name: &str) -> Result<Response, ProtoError> {
        self.insert_project(project_name(name)?, None)
    }

    fn insert_project(
        &mut self,
        name: String,
        path: Option<String>,
    ) -> Result<Response, ProtoError> {
        let id = ProjectId(new_id());
        self.mutate(|tx, events| {
            let res = tx.execute(
                "INSERT INTO projects(id, path, name, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![id.0, path.as_ref().unwrap_or(&id.0), name, now_ms()],
            );
            match res {
                Err(rusqlite::Error::SqliteFailure(e, _))
                    if e.code == rusqlite::ErrorCode::ConstraintViolation =>
                {
                    return Err(bad("project already added"));
                }
                other => other.map_err(internal)?,
            };
            let mut default_thread = insert_thread_row(
                tx,
                id.clone(),
                name.clone(),
                Provider::ClaudeCode,
                None,
                PermissionMode::Default,
            )?;
            tx.execute(
                "UPDATE projects SET default_thread_id = ?2 WHERE id = ?1",
                params![id.0, default_thread.id.0],
            )
            .map_err(internal)?;
            own_folder(tx, &mut default_thread)?;
            let project = Project {
                id,
                path: path.unwrap_or_default(),
                name,
                default_thread_id: default_thread.id.clone(),
                single_thread: false,
                folders: Vec::new(),
                steering: String::new(),
                actions: Vec::new(),
                setup: Default::default(),
                update_method: UpdateMethod::Merge,
            };
            append(tx, events, Event::ProjectAdded(project.clone()))?;
            append(tx, events, Event::ThreadCreated(default_thread))?;
            Ok(Response::Project(project))
        })
    }

    /// Levels above a thread: 0 for a top-level one.
    fn depth(&self, thread_id: &ThreadId) -> Result<usize, ProtoError> {
        let mut depth = 0;
        let mut id = self.ctx(thread_id)?.thread.parent_id;
        while let Some(p) = id {
            depth += 1;
            if depth > MAX_DEPTH {
                break;
            }
            id = self.ctx(&p)?.thread.parent_id;
        }
        Ok(depth)
    }

    /// A child of `parent_id` with its settings and workspace; `note` is put before the
    /// child's first prompt. `own_checkout` starts it in the main checkout instead of the
    /// parent's workspace (its worktree is created next).
    fn child_thread(
        &mut self,
        parent_id: &ThreadId,
        origin: ThreadOrigin,
        title: String,
        note: Option<String>,
        project: Option<ProjectId>,
        own_checkout: bool,
    ) -> Result<Response, ProtoError> {
        let parent = self.ctx(parent_id)?.thread;
        // A child in another project works in that project's main checkout.
        let project = project.unwrap_or_else(|| parent.project_id.clone());
        let same_project = project == parent.project_id;
        if self.held.contains(parent_id) || self.held_projects.contains(&project) {
            return Err(bad("that thread or project is being deleted"));
        }
        if !same_project {
            self.db
                .query_row("SELECT 1 FROM projects WHERE id = ?1", [&project.0], |_| {
                    Ok(())
                })
                .optional()
                .map_err(internal)?
                .ok_or_else(|| not_found("project"))?;
        }
        // A side chat is no work handed on: it may hang on any thread but another one, and does
        // not count among the busy ones.
        let side = origin == ThreadOrigin::Side;
        if side && parent.origin == Some(ThreadOrigin::Side) {
            return Err(bad("a side chat cannot have one of its own"));
        }
        if !side && self.depth(parent_id)? + 1 >= MAX_DEPTH {
            return Err(bad("threads nest at most 3 levels deep"));
        }
        let live = self
            .db
            .query_row(
                "SELECT COUNT(*) FROM threads WHERE parent_id = ?1 AND status != ?2
                 AND (origin IS ?3) = ?4",
                params![
                    parent_id.0,
                    status_to_i(ThreadStatus::Idle),
                    origin_to_i(ThreadOrigin::Side),
                    side
                ],
                |r| r.get::<_, i64>(0),
            )
            .map_err(internal)?;
        if live as usize >= MAX_BUSY_CHILDREN {
            return Err(bad("this thread already has 8 sub-threads running"));
        }
        let what = match origin {
            ThreadOrigin::Fork => "Forked from",
            ThreadOrigin::Side => "Side chat about",
            _ => "Started from",
        };
        let started = format!("{what} \u{201c}{}\u{201d}", parent.title);
        let runs = self.run_defaults()?;
        let made = self.mutate(|tx, events| {
            let mut child = insert_thread_row(
                tx,
                project,
                title,
                parent.provider,
                parent.model.clone(),
                parent.permission_mode,
            )?;
            let beside = same_project && !own_checkout;
            if !beside {
                own_folder(tx, &mut child)?;
            }
            let sql = if beside {
                "UPDATE threads SET parent_id = ?2, origin = ?3, rewind_note = ?4,
                    (workspace_path, workspace_branch, switched, branch, agent, tools) =
                    (SELECT workspace_path, workspace_branch, switched, branch, agent, tools
                     FROM threads WHERE id = ?2)
                 WHERE id = ?1"
            } else {
                "UPDATE threads SET parent_id = ?2, origin = ?3, rewind_note = ?4,
                    (agent, tools) = (SELECT agent, tools FROM threads WHERE id = ?2)
                 WHERE id = ?1"
            };
            tx.execute(
                sql,
                params![child.id.0, parent_id.0, origin_to_i(origin), note],
            )
            .map_err(internal)?;
            let child = thread_by_id(tx, &child.id)?;
            append(tx, events, Event::ThreadCreated(child.clone()))?;
            let note = Event::MessageAppended {
                thread_id: child.id.clone(),
                role: Role::System,
                text: started,
                message_id: None,
            };
            record(tx, events, note)?;
            // Only what the user starts takes the parent's extra mode: never an agent's child.
            if matches!(origin, ThreadOrigin::Fork | ThreadOrigin::Spawn) {
                tx.execute(
                    "INSERT INTO thread_extra(thread_id)
                     SELECT ?1 FROM thread_extra WHERE thread_id = ?2",
                    params![child.id.0, parent_id.0],
                )
                .map_err(internal)?;
            }
            Ok(Response::Thread(child))
        });
        self.tell_runs(&runs);
        made
    }

    /// A side chat of `parent_id` on `provider`: it knows the conversation so far, and only reads.
    pub fn side_chat(
        &mut self,
        parent_id: &ThreadId,
        title: String,
        provider: Provider,
    ) -> Result<Response, ProtoError> {
        const TASK: &str = "This is a side chat: the user asks about that conversation while its \
             agent carries on with the work. Answer the user only. Do not take the work up, and \
             change nothing.";
        let parent = self.ctx(parent_id)?.thread;
        let base = self.fork_base(&parent, None)?;
        let origin = ThreadOrigin::Side;
        let made = self.child_thread(parent_id, origin, title, Some(TASK.into()), None, false)?;
        let made = self.forked(made, base)?;
        let Response::Thread(child) = made else {
            return Err(internal("child_thread returned no thread"));
        };
        // Grok cannot be held to a list of tools: its plan mode is what only reads.
        let tools = crate::limits::fits(provider, Some(&[])).is_ok();
        self.mutate(|tx, events| {
            tx.execute(
                "UPDATE threads SET tools = ?2, agent = NULL WHERE id = ?1",
                params![child.id.0, tools.then_some("[]")],
            )
            .map_err(internal)?;
            touch(tx, events, &child.id)
        })?;
        Ok(Response::Thread(self.ctx(&child.id)?.thread))
    }

    /// `parent`'s agent sends `child` work: if it is `parent`'s sub-thread, its replies are
    /// sent there from now on.
    pub fn owe_reply(&self, parent: &ThreadId, child: &ThreadId) -> Result<(), ProtoError> {
        self.db
            .execute(
                "UPDATE threads SET owes_reply = 1 WHERE id = ?1 AND parent_id = ?2",
                [&child.0, &parent.0],
            )
            .map(drop)
            .map_err(internal)
    }

    pub fn owes_reply(&self, child: &ThreadId) -> bool {
        self.db
            .query_row(
                "SELECT 1 FROM threads WHERE id = ?1 AND owes_reply = 1",
                [&child.0],
                |_| Ok(()),
            )
            .is_ok()
    }

    /// Whether `child` has more to do before the parent's agent has its reply: a prompt of an
    /// agent's or a report waits, or a sub-thread of its own still owes it one.
    pub fn more_asked(&self, child: &ThreadId) -> bool {
        self.db
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM prompt_queue WHERE thread_id = ?1 AND NOT user)
                 OR EXISTS (SELECT 1 FROM threads WHERE parent_id = ?1 AND owes_reply = 1
                            AND origin IN (?2, ?3))",
                params![
                    child.0,
                    origin_to_i(ThreadOrigin::Spawn),
                    origin_to_i(ThreadOrigin::Agent)
                ],
                |r| r.get(0),
            )
            .unwrap_or(false)
    }

    /// The parent has the reply it asked for.
    pub fn reply_paid(&self, child: &ThreadId) {
        let paid = self.db.execute(
            "UPDATE threads SET owes_reply = 0 WHERE id = ?1",
            [&child.0],
        );
        if let Err(e) = paid {
            eprintln!("auto-continue: {e}");
        }
    }

    /// Have the automation runner see `ended`, the end of a turn, once more.
    pub fn end_again(&self, ended: Event) {
        let _ = self.ends.send(ended);
    }

    /// The automation runner's receiver of turn ends and approval requests; taken once.
    pub fn take_ends(&mut self) -> Option<mpsc::UnboundedReceiver<Event>> {
        self.ends_rx.take()
    }

    /// Settle the report of a sub-thread's turn. True for one caller only, ever: whoever gets it
    /// sends the report, or decides there is none.
    pub fn claim_report(&self, turn: &TurnId) -> bool {
        let claimed = self.db.execute(
            "UPDATE turns SET report_due = 0 WHERE turn_id = ?1 AND report_due = 1",
            [&turn.0],
        );
        claimed.is_ok_and(|n| n == 1)
    }

    /// The (thread, turn, ok) of the reports a restart left unsent: of each thread's last turn
    /// only, since the report carries the thread's last reply.
    pub fn reports_due(&self) -> Result<Vec<(ThreadId, TurnId, bool)>, ProtoError> {
        self.db
            .execute(
                "UPDATE turns SET report_due = 0 WHERE report_due = 1
                 AND rowid NOT IN (SELECT max(rowid) FROM turns GROUP BY thread_id)",
                [],
            )
            .map_err(internal)?;
        self.db
            .prepare("SELECT thread_id, turn_id, ok FROM turns WHERE report_due = 1")
            .and_then(|mut q| {
                q.query_map([], |r| {
                    Ok((ThreadId(r.get(0)?), TurnId(r.get(1)?), r.get(2)?))
                })?
                .collect()
            })
            .map_err(internal)
    }

    /// Why a turn of `thread_id` failed, in one line for whoever reads of it above: the usage
    /// limit that stopped it and when that resets, else what the harness said.
    pub fn why_stopped(&self, thread_id: &ThreadId, error: Option<&str>) -> Option<String> {
        if let Some(s) = self.limit_stop(thread_id) {
            let limit = match s.name.as_str() {
                "" => "Usage limit".to_owned(),
                name => format!("{name} limit"),
            };
            let reset = s.resets_at.and_then(clock_time);
            let reset = reset.map_or_else(String::new, |(at, today)| {
                let on = if today { "at" } else { "on" };
                format!(" It resets {on} {at}.")
            });
            return Some(format!("{limit} reached.{reset}"));
        }
        // Said by the user, or with nothing more to say.
        let error = error.filter(|e| !matches!(*e, "interrupted" | "failed"))?;
        let line = error.split_whitespace().collect::<Vec<_>>().join(" ");
        (!line.is_empty()).then(|| clip(&line, 200))
    }

    /// The user's last message of a thread that no agent ever replied in.
    pub fn never_had(&self, thread_id: &ThreadId) -> Option<String> {
        let sql = "SELECT text FROM messages WHERE thread_id = ?1 AND role = ?2
                   AND text NOT LIKE '[Bunshn%'
                   AND NOT EXISTS(SELECT 1 FROM messages WHERE thread_id = ?1 AND role = ?3)
                   ORDER BY id DESC LIMIT 1";
        let roles = params![
            thread_id.0,
            role_to_i(Role::User),
            role_to_i(Role::Assistant)
        ];
        let found = self.db.query_row(sql, roles, |r| r.get(0));
        found.optional().ok().flatten()
    }

    /// When a turn of a spawned child ends, tell its parent. `error`: of one that failed.
    pub fn report_to_parent(&mut self, thread_id: &ThreadId, ok: bool, error: Option<&str>) {
        let Ok(child) = self.ctx(thread_id).map(|c| c.thread) else {
            return;
        };
        let (Some(parent), Some(ThreadOrigin::Spawn | ThreadOrigin::Agent)) =
            (child.parent_id.clone(), child.origin)
        else {
            return;
        };
        let last: Option<String> = self
            .db
            .query_row(
                "SELECT text FROM messages WHERE thread_id = ?1 AND role = ?2
                 ORDER BY id DESC LIMIT 1",
                params![thread_id.0, role_to_i(Role::Assistant)],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        let files = self
            .last_finished_turn(thread_id)
            .and_then(|turn| self.files_said(&turn));
        let text = match (ok, last) {
            (true, Some(reply)) => format!(
                "\u{201c}{}\u{201d} finished:\n\n{}{}",
                child.title,
                clip(&reply, REPORT_MAX),
                files_line(files)
            ),
            (true, None) => format!("\u{201c}{}\u{201d} finished.", child.title),
            (false, _) => match self.why_stopped(thread_id, error) {
                Some(why) => format!(
                    "\u{201c}{}\u{201d} stopped without finishing: {why}",
                    child.title
                ),
                None => format!("\u{201c}{}\u{201d} stopped without finishing.", child.title),
            },
        };
        let res = self.mutate(|tx, events| {
            let note = Event::MessageAppended {
                thread_id: parent.clone(),
                role: Role::System,
                text,
                message_id: None,
            };
            record(tx, events, note)?;
            touch(tx, events, &parent)
        });
        if let Err(e) = res {
            eprintln!("reporting to the parent thread: {}", e.message);
        }
    }

    fn create_thread(
        &mut self,
        project_id: ProjectId,
        title: String,
        provider: Provider,
        model: Option<String>,
        permission_mode: PermissionMode,
    ) -> Result<Response, ProtoError> {
        if self.held_projects.contains(&project_id) {
            return Err(bad("that project is being removed"));
        }
        self.mutate(|tx, events| {
            let exists = tx
                .query_row(
                    "SELECT 1 FROM projects WHERE id = ?1",
                    [&project_id.0],
                    |_| Ok(()),
                )
                .optional()
                .map_err(internal)?;
            if exists.is_none() {
                return Err(not_found("project"));
            }
            let thread = insert_thread(
                tx,
                events,
                project_id,
                title,
                provider,
                model,
                permission_mode,
            )?;
            Ok(Response::Thread(thread))
        })
    }

    pub(crate) fn thread_exists(&self, thread_id: &ThreadId) -> Result<(), ProtoError> {
        self.exists("thread", &thread_id.0)
    }

    /// `what`: "thread" or "project".
    fn exists(&self, what: &'static str, id: &str) -> Result<(), ProtoError> {
        self.db
            .query_row(
                &format!("SELECT 1 FROM {what}s WHERE id = ?1"),
                [id],
                |_| Ok(()),
            )
            .optional()
            .map_err(internal)?
            .ok_or_else(|| not_found(what))
    }

    pub(crate) fn messages(&self, thread_id: &ThreadId) -> Result<Vec<Message>, ProtoError> {
        self.db
            .prepare(
                "SELECT id, role, text, created_at, message_id FROM messages
                 WHERE thread_id = ?1 ORDER BY id",
            )
            .map_err(internal)?
            .query_map([&thread_id.0], |r| message_row(r, thread_id))
            .map_err(internal)?
            .collect::<rusqlite::Result<_>>()
            .map_err(internal)
    }

    fn get_messages(&self, thread_id: ThreadId) -> Result<Response, ProtoError> {
        self.thread_exists(&thread_id)?;
        Ok(Response::Messages(self.messages(&thread_id)?))
    }

    fn get_timeline(&self, thread_id: ThreadId) -> Result<Response, ProtoError> {
        self.timeline(thread_id, None)
            .map(|(t, ..)| Response::Timeline(t))
    }

    fn get_timeline_page(
        &self,
        thread_id: ThreadId,
        before: Option<i64>,
        limit: u32,
    ) -> Result<Response, ProtoError> {
        let (timeline, more, users_before) = self.timeline(thread_id, Some((before, limit)))?;
        Ok(Response::TimelinePage {
            timeline,
            more,
            users_before,
        })
    }

    fn get_timeline_around(
        &self,
        thread_id: ThreadId,
        at: i64,
        before: u32,
        after: u32,
    ) -> Result<Response, ProtoError> {
        let (before, after) = (before.min(MAX_AROUND), after.min(MAX_AROUND));
        // The message and those behind it, with one more: the page ends before that.
        let ids: Vec<i64> = self
            .db
            .prepare(
                "SELECT id FROM messages WHERE thread_id = ?1 AND id >= ?2 ORDER BY id LIMIT ?3",
            )
            .map_err(internal)?
            .query_map(params![thread_id.0, at, i64::from(after) + 2], |r| r.get(0))
            .map_err(internal)?
            .collect::<rusqlite::Result<_>>()
            .map_err(internal)?;
        if ids.first() != Some(&at) {
            return Err(not_found("message"));
        }
        let end = ids.get(after as usize + 1).copied();
        let behind = ids.len() as u32 - u32::from(end.is_some());
        self.get_timeline_page(thread_id, end, before + behind)
    }

    /// The whole timeline, or with `page = (before, limit)` the latest `limit` messages before
    /// `before` and the tool calls placed after them. Also returns whether older messages exist
    /// and how many of them are user messages.
    fn timeline(
        &self,
        thread_id: ThreadId,
        page: Option<(Option<i64>, u32)>,
    ) -> Result<(Timeline, bool, u32), ProtoError> {
        self.thread_exists(&thread_id)?;
        let before = page.and_then(|p| p.0);
        let (messages, more) = match page {
            None => (self.messages(&thread_id)?, false),
            Some((_, limit)) => {
                let limit = limit.max(1) as usize;
                let mut m: Vec<Message> = self
                    .db
                    .prepare(
                        "SELECT id, role, text, created_at, message_id FROM messages
                         WHERE thread_id = ?1 AND id < ?2 ORDER BY id DESC LIMIT ?3",
                    )
                    .map_err(internal)?
                    .query_map(
                        params![thread_id.0, before.unwrap_or(i64::MAX), limit as i64 + 1],
                        |r| message_row(r, &thread_id),
                    )
                    .map_err(internal)?
                    .collect::<rusqlite::Result<_>>()
                    .map_err(internal)?;
                let more = m.len() > limit;
                m.truncate(limit);
                m.reverse();
                (m, more)
            }
        };
        // A page holds the calls placed after its messages; the oldest page also those placed
        // before any message (0) or after one that no longer exists.
        let lo = if more { messages[0].id } else { i64::MIN };
        let hi = before.unwrap_or(i64::MAX);
        let users_before: u32 = if more {
            self.db
                .query_row(
                    "SELECT COUNT(*) FROM messages WHERE thread_id = ?1 AND role = ?2 AND id < ?3
                     AND message_id IS NOT ?4",
                    params![thread_id.0, role_to_i(Role::User), lo, STEERED],
                    |r| r.get(0),
                )
                .map_err(internal)?
        } else {
            0
        };
        let mut tool_calls: Vec<ToolCall> = self
            .db
            .prepare(
                "SELECT call_id, name, input_summary, input_json, ok, output_excerpt, after_message_id,
                        started_at, finished_at
                 FROM tool_calls
                 WHERE thread_id = ?1 AND after_message_id >= ?2 AND after_message_id < ?3
                 ORDER BY rowid",
            )
            .map_err(internal)?
            .query_map(params![thread_id.0, lo, hi], |r| {
                Ok(ToolCall {
                    thread_id: thread_id.clone(),
                    call_id: r.get(0)?,
                    name: r.get(1)?,
                    input_summary: r.get(2)?,
                    input_json: r.get(3)?,
                    ok: r.get::<_, Option<bool>>(4)?,
                    output_excerpt: r.get(5)?,
                    after_message_id: r.get(6)?,
                    started_at: r.get(7)?,
                    finished_at: r.get(8)?,
                })
            })
            .map_err(internal)?
            .collect::<rusqlite::Result<_>>()
            .map_err(internal)?;
        crate::code_mode::lighten(&mut tool_calls);
        // Pending approvals belong to the newest page only.
        let approvals = if before.is_some() {
            Vec::new()
        } else {
            self.db
                .prepare(
                    "SELECT approval_id, call_id, tool_name, input_summary, input_json, questions
                 FROM approvals WHERE thread_id = ?1 ORDER BY rowid",
                )
                .map_err(internal)?
                .query_map([&thread_id.0], |r| {
                    Ok(Approval {
                        approval_id: ApprovalId(r.get(0)?),
                        thread_id: thread_id.clone(),
                        call_id: r.get(1)?,
                        tool_name: r.get(2)?,
                        input_summary: r.get(3)?,
                        input_json: r.get(4)?,
                        questions: r
                            .get::<_, Option<Vec<u8>>>(5)?
                            .and_then(|b| postcard::from_bytes(&b).ok())
                            .unwrap_or_default(),
                    })
                })
                .map_err(internal)?
                .collect::<rusqlite::Result<_>>()
                .map_err(internal)?
        };
        let row = self
            .db
            .query_row(
                "SELECT entries, after_message_id FROM plans WHERE thread_id = ?1",
                [&thread_id.0],
                |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Option<i64>>(1)?)),
            )
            .optional()
            .map_err(internal)?;
        let plan_after_message_id = row.as_ref().and_then(|r| r.1);
        // A plan this build cannot read (written by a newer one, say) is left out, not fatal.
        let plan = row.and_then(|(b, _)| {
            postcard::from_bytes(&b)
                .inspect_err(|e| eprintln!("skipped the unreadable plan of {}: {e}", thread_id.0))
                .ok()
        });
        Ok((
            Timeline {
                handoffs: self.handoffs_of(&messages)?,
                notes: self.note_cards_of(&messages)?,
                messages,
                tool_calls,
                approvals,
                plan,
                plan_after_message_id,
            },
            more,
            users_before,
        ))
    }

    fn set_options(
        &mut self,
        thread_id: ThreadId,
        model: Option<String>,
        permission_mode: PermissionMode,
    ) -> Result<Response, ProtoError> {
        self.mutate(|tx, events| {
            let changed = tx
                .execute(
                    "UPDATE threads SET model = ?2, permission_mode = ?3 WHERE id = ?1",
                    params![thread_id.0, model, permission_to_i(permission_mode)],
                )
                .map_err(internal)?;
            if changed == 0 {
                return Err(not_found("thread"));
            }
            touch(tx, events, &thread_id)?;
            Ok(Response::Ok)
        })
    }

    /// The harness runs the thread in another mode than `from`, the one it was told. A mode that
    /// the user has picked meanwhile stays.
    pub fn mode_changed(
        &mut self,
        thread_id: &ThreadId,
        from: PermissionMode,
        to: PermissionMode,
    ) -> Result<(), ProtoError> {
        if self.ctx(thread_id)?.thread.permission_mode != from || from == to {
            return Ok(());
        }
        self.mutate(|tx, events| {
            tx.execute(
                "UPDATE threads SET permission_mode = ?2 WHERE id = ?1",
                params![thread_id.0, permission_to_i(to)],
            )
            .map_err(internal)?;
            touch(tx, events, thread_id)
        })
    }

    fn set_agent(
        &mut self,
        thread_id: ThreadId,
        agent: Option<String>,
    ) -> Result<Response, ProtoError> {
        self.mutate(|tx, events| {
            let changed = tx
                .execute(
                    "UPDATE threads SET agent = ?2 WHERE id = ?1",
                    params![thread_id.0, agent],
                )
                .map_err(internal)?;
            if changed == 0 {
                return Err(not_found("thread"));
            }
            touch(tx, events, &thread_id)?;
            Ok(Response::Ok)
        })
    }

    fn set_effort(
        &mut self,
        thread_id: ThreadId,
        effort: Option<Effort>,
    ) -> Result<Response, ProtoError> {
        self.mutate(|tx, events| {
            let changed = tx
                .execute(
                    "UPDATE threads SET effort = ?2 WHERE id = ?1",
                    params![thread_id.0, effort.map(effort_to_i)],
                )
                .map_err(internal)?;
            if changed == 0 {
                return Err(not_found("thread"));
            }
            touch(tx, events, &thread_id)?;
            Ok(Response::Ok)
        })
    }

    fn rename_thread(
        &mut self,
        thread_id: ThreadId,
        title: String,
    ) -> Result<Response, ProtoError> {
        let title = title.trim().to_owned();
        if title.is_empty() {
            return Err(bad("title is empty"));
        }
        self.mutate(|tx, events| {
            let changed = tx
                .execute(
                    "UPDATE threads SET title = ?2 WHERE id = ?1",
                    params![thread_id.0, title],
                )
                .map_err(internal)?;
            if changed == 0 {
                return Err(not_found("thread"));
            }
            let thread = thread_by_id(tx, &thread_id)?;
            append(tx, events, Event::ThreadUpdated(thread))?;
            Ok(Response::Ok)
        })
    }

    fn set_provider(
        &mut self,
        thread_id: ThreadId,
        provider: Provider,
        model: Option<String>,
        // For `go_to`: the effort and extra switch it gets too, and the limit that stops it stays.
        with: Option<(Option<Effort>, bool)>,
    ) -> Result<Response, ProtoError> {
        let ctx = self.ctx(&thread_id)?;
        if ctx.thread.status != ThreadStatus::Idle {
            return Err(bad("a turn is in progress"));
        }
        crate::limits::fits(provider, ctx.thread.tools.as_deref()).map_err(bad)?;
        if ctx.thread.provider == provider {
            let Some(with) = with else {
                return self.set_options(thread_id, model, ctx.thread.permission_mode);
            };
            let runs = self.run_defaults()?;
            let done = self.mutate(|tx, events| {
                let sql = "UPDATE threads SET model = ?2 WHERE id = ?1";
                tx.execute(sql, params![thread_id.0, model])
                    .map_err(internal)?;
                set_effort_and_extra(tx, &thread_id, with)?;
                touch(tx, events, &thread_id)?;
                Ok(Response::Ok)
            });
            self.tell_runs(&runs);
            return done;
        }
        // A side chat on Grok has no list; every other harness holds it to one.
        let reads = ctx.thread.origin == Some(ThreadOrigin::Side)
            && crate::limits::fits(provider, Some(&[])).is_ok();
        let switch = self.switch(&ctx, provider)?;
        let runs = self.run_defaults()?;
        let done = self.mutate(|tx, events| {
            tx.execute(
                "UPDATE threads SET provider = ?2, model = ?3, session_id = NULL, timers = NULL,
                                    agent = NULL, effort = NULL, tools = iif(?4, '[]', tools)
                 WHERE id = ?1",
                params![thread_id.0, provider_to_i(provider), model, reads],
            )
            .map_err(internal)?;
            match with {
                Some(with) => set_effort_and_extra(tx, &thread_id, with)?,
                None => {
                    let sql = "DELETE FROM thread_extra WHERE thread_id = ?1";
                    tx.execute(sql, [&thread_id.0]).map_err(internal)?;
                    // That limit is the other harness's.
                    crate::resume::clear(tx, events, &thread_id)?;
                }
            }
            if switch.apply(tx, &thread_id).map_err(internal)? {
                // The chat says it once the agent gets the conversation, or need not.
                touch(tx, events, &thread_id)?;
                return Ok(Response::Ok);
            }
            let note = Event::MessageAppended {
                thread_id: thread_id.clone(),
                role: Role::System,
                text: format!("Switched to {}", provider_name(provider)),
                message_id: None,
            };
            record(tx, events, note)?;
            touch(tx, events, &thread_id)?;
            Ok(Response::Ok)
        });
        self.tell_runs(&runs);
        done
    }

    /// Set the main thread of a project to what was planned and nothing else: going back to the
    /// harness it came from would otherwise bring back the model it had there. True if the
    /// harness is another one.
    pub fn set_main(
        &mut self,
        thread_id: &ThreadId,
        provider: Provider,
        model: Option<String>,
        effort: Option<Effort>,
    ) -> Result<bool, ProtoError> {
        let ctx = self.ctx(thread_id)?;
        let was = ctx.thread.provider;
        // A session that is gone back to, or that goes on, can have a model of its own, which it
        // runs if none is named: then it is not what was planned.
        let other_model = match (was == provider, ctx.thread.model.is_some()) {
            (true, had) => had && model.is_none(),
            (false, _) => matches!(
                self.switch(&ctx, provider)?,
                crate::handoff::Switch::Back(old, _) if old.model() != model.as_deref()
            ),
        };
        self.set_provider(thread_id.clone(), provider, model.clone(), None)?;
        self.mutate(|tx, events| {
            let sql = "UPDATE threads SET model = ?2, effort = ?3 WHERE id = ?1";
            tx.execute(sql, params![thread_id.0, model, effort.map(effort_to_i)])
                .map_err(internal)?;
            touch(tx, events, thread_id)
        })?;
        if other_model {
            self.drop_session(thread_id, was)?;
        }
        Ok(was != provider || other_model)
    }

    /// The switch of `Request::GoOnWith`, before the prompt that goes on begins, which takes the
    /// limit away. Either all of `to` is set, or nothing is. True if the harness is another one.
    pub fn go_to(&mut self, thread_id: &ThreadId, to: &RunsWith) -> Result<bool, ProtoError> {
        let ctx = self.ctx(thread_id)?;
        check_model(to.model.as_deref())?;
        self.may_begin(&ctx)?;
        let changed = ctx.thread.provider != to.provider;
        let with = Some((to.effort, to.extra));
        self.set_provider(thread_id.clone(), to.provider, to.model.clone(), with)?;
        Ok(changed)
    }

    /// Whether the user turned the harness's extra mode on for the thread.
    pub fn extra_on(&self, thread_id: &ThreadId) -> bool {
        let sql = "SELECT 1 FROM thread_extra WHERE thread_id = ?1";
        self.db.query_row(sql, [&thread_id.0], |_| Ok(())).is_ok()
    }

    /// `/clear`: forget the thread's session and how full its context was, and say so.
    pub fn clear_context(&mut self, thread_id: &ThreadId, text: &str) -> Result<(), ProtoError> {
        if !self.free(&self.ctx(thread_id)?.thread) {
            return Err(bad("a turn is already in progress"));
        }
        self.mutate(|tx, events| {
            crate::message::arrived(tx, thread_id)?;
            crate::questions::dismiss(tx, events, thread_id)?;
            set_status(tx, events, thread_id, ThreadStatus::Idle)?;
            crate::resume::clear(tx, events, thread_id)?;
            crate::goal::clear(tx, events, thread_id)?;
            tx.execute(
                "UPDATE threads SET session_id = NULL, timers = NULL, rewind_note = NULL,
                                    handoff = NULL
                 WHERE id = ?1",
                [&thread_id.0],
            )
            .map_err(internal)?;
            tx.execute(
                "UPDATE turns SET usage = json_set(usage, '$.context_used', NULL)
                 WHERE thread_id = ?1 AND usage IS NOT NULL",
                [&thread_id.0],
            )
            .map_err(internal)?;
            let sql = "UPDATE messages SET typed_gone = 1 WHERE thread_id = ?1";
            tx.execute(sql, [&thread_id.0]).map_err(internal)?;
            let note = Event::MessageAppended {
                thread_id: thread_id.clone(),
                role: Role::System,
                text: CONTEXT_CLEARED.to_owned(),
                message_id: None,
            };
            record(tx, events, note)?;
            touch(tx, events, thread_id)
        })?;
        self.sent(MessageTo::Thread(thread_id.clone()), text);
        Ok(())
    }

    pub fn ctx(&self, thread_id: &ThreadId) -> Result<ThreadCtx, ProtoError> {
        let ctx = self
            .db
            .query_row(
                &format!(
                    "SELECT {}, t.session_id, t.rewind_note, t.session_dir,
                            CASE WHEN p.path = p.id THEN '' ELSE p.path END AS project_path,
                            p.folders AS project_folders, p.default_thread_id AS main_thread
                     FROM threads t JOIN projects p ON p.id = t.project_id WHERE t.id = ?1",
                    THREAD_COLS
                        .split(", ")
                        .map(|c| format!("t.{c}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                [&thread_id.0],
                |r| {
                    let thread = thread_row(r)?;
                    let project_path: String = r.get("project_path")?;
                    // Not across projects: a thread that may reach them all, such as the
                    // orchestrator, starts threads that see only their own project.
                    let beside = |parent: &&ThreadId| {
                        let sql = "SELECT 1 FROM threads WHERE id = ?1 AND project_id = ?2";
                        let ids = params![parent.0, thread.project_id.0];
                        self.db.query_row(sql, ids, |_| Ok(())).is_ok()
                    };
                    let parent_attachments =
                        thread.parent_id.as_ref().filter(beside).map(|parent| {
                            attachments::thread_dir(&self.data_dir, parent)
                                .to_string_lossy()
                                .into_owned()
                        });
                    let cwd = match &thread.workspace {
                        Workspace::Worktree { path, .. } | Workspace::Folder { path } => path,
                        Workspace::Main => &project_path,
                    };
                    let mut folders = folder_list(&r.get::<_, String>("project_folders")?);
                    let main: Option<String> = r.get("main_thread")?;
                    // "No project" has no main thread. Its path is that of all their folders.
                    let in_project = main.is_none_or(|id| !id.is_empty());
                    let own = matches!(thread.workspace, Workspace::Folder { .. });
                    if own && in_project && !project_path.is_empty() {
                        // The project got its folder after the thread started.
                        folders.insert(0, project_path.clone());
                    }
                    let project_path = if own { cwd } else { &project_path }.clone();
                    Ok(ThreadCtx {
                        parent_attachments,
                        session_dir: r
                            .get::<_, Option<_>>("session_dir")?
                            .unwrap_or_else(|| cwd.clone()),
                        cwd: cwd.clone(),
                        attachments: attachments::thread_dir(&self.data_dir, thread_id)
                            .to_string_lossy()
                            .into_owned(),
                        thread,
                        project_path,
                        folders,
                        session_id: r.get("session_id")?,
                        asked: String::new(),
                        before: String::new(),
                        rewind_note: r.get("rewind_note")?,
                        goal: None,
                        closed: false,
                    })
                },
            )
            .optional()
            .map_err(internal)?
            .ok_or_else(|| not_found("thread"))?;
        // An empty path would be the server's own folder to git and to a harness.
        if ctx.cwd.is_empty() {
            return Err(bad("this thread has no folder to work in"));
        }
        Ok(ctx)
    }

    /// The folder that a message box writes for: its thread's, its parent's or its project's.
    /// "No project", or a project without a folder, has none until there is a thread.
    pub fn workspace_of(&self, to: &MessageTo) -> Result<Option<PathBuf>, ProtoError> {
        if let Some(id) = to.thread() {
            return self.ctx(id).map(|c| Some(PathBuf::from(c.cwd)));
        }
        let MessageTo::New(id) = to else {
            return Ok(None);
        };
        let p = self.projects()?.into_iter().find(|p| p.id == *id);
        let p = p.ok_or_else(|| not_found("project"))?;
        Ok(p.folder().map(PathBuf::from))
    }

    /// Record the user's prompt and start a turn: the thread becomes Working. Questions that wait
    /// for the user are closed by it.
    pub fn begin_turn(
        &mut self,
        thread_id: &ThreadId,
        text: &str,
    ) -> Result<(ThreadCtx, TurnId), ProtoError> {
        self.begin(thread_id, text, false, false)
    }

    /// As [`Self::begin_turn`], for a thread that goes on after a usage limit.
    pub fn begin_resumed(
        &mut self,
        thread_id: &ThreadId,
        text: &str,
    ) -> Result<(ThreadCtx, TurnId), ProtoError> {
        self.begin(thread_id, text, true, false)
    }

    /// Why no turn of the thread can begin now.
    fn may_begin(&self, ctx: &ThreadCtx) -> Result<(), ProtoError> {
        if !self.free(&ctx.thread) {
            return Err(bad("a turn is already in progress"));
        }
        let me = &ctx.thread;
        let in_held_checkout = self.held.iter().any(|id| {
            self.ctx(id).is_ok_and(|h| {
                h.thread.id == me.id
                    || (h.thread.project_id == me.project_id
                        && (h.thread.workspace == me.workspace || !ctx.folders.is_empty()))
            })
        });
        if in_held_checkout {
            return Err(bad("the checkout is being rewound, removed or merged"));
        }
        Ok(())
    }

    fn begin(
        &mut self,
        thread_id: &ThreadId,
        text: &str,
        resumed: bool,
        own: bool,
    ) -> Result<(ThreadCtx, TurnId), ProtoError> {
        let mut ctx = self.ctx(thread_id)?;
        self.may_begin(&ctx)?;
        if ctx.session_id.is_none() {
            crate::notes::forget(&self.db, thread_id).map_err(internal)?;
            self.no_session(&ctx)?;
        } else if ctx.thread.handoff.is_none() && self.compacted(&ctx)? {
            if self.mcp_server(&ctx.thread).is_some() {
                let notes = ctx.rewind_note.take().into_iter();
                let notes = notes.chain([READ_BACK.to_owned()]);
                ctx.rewind_note = Some(notes.collect::<Vec<_>>().join("\n"));
            }
            crate::notes::forget(&self.db, thread_id).map_err(internal)?;
        }
        let turn_id = TurnId(new_id());
        let first = self.turn_count(thread_id)? == 0;
        self.mutate(|tx, events| {
            crate::message::arrived(tx, thread_id)?;
            if !own {
                crate::questions::dismiss(tx, events, thread_id)?;
            }
            crate::resume::began(tx, events, thread_id, resumed)?;
            crate::setup::began(tx, events, thread_id, first)?;
            let user = Event::MessageAppended {
                thread_id: thread_id.clone(),
                role: Role::User,
                text: text.to_owned(),
                message_id: None,
            };
            record(tx, events, user)?;
            let started = Event::TurnStarted {
                thread_id: thread_id.clone(),
                turn_id: turn_id.clone(),
            };
            record(tx, events, started)?;
            tx.execute(
                "INSERT INTO turns(turn_id, thread_id, started_at) VALUES (?1, ?2, ?3)",
                params![turn_id.0, thread_id.0, now_ms()],
            )
            .map_err(internal)?;
            tx.execute(
                "UPDATE threads SET rewind_note = NULL WHERE id = ?1",
                [&thread_id.0],
            )
            .map_err(internal)?;
            // It may search the web and not say so (`lookup::used_web`), or a page wrote a part
            // of the message.
            if ctx.thread.provider == Provider::Grok || bunshn_client::review::has_page(text) {
                tx.execute("UPDATE threads SET web = 1 WHERE id = ?1", [&thread_id.0])
                    .map_err(internal)?;
            }
            // New work reopens a settled thread, and restores an archived one: its agent would be
            // stopped when the next thread is archived (`set_status` broadcasts the change).
            tx.execute(
                "UPDATE threads SET settled_at = NULL, archived = 0 WHERE id = ?1",
                [&thread_id.0],
            )
            .map_err(internal)?;
            set_status(tx, events, thread_id, ThreadStatus::Working)
        })?;
        self.clocks.start(thread_id, &turn_id);
        self.sent(MessageTo::Thread(thread_id.clone()), text);
        let mut fresh = self.ctx(thread_id)?;
        fresh.rewind_note = ctx.rewind_note;
        Ok((fresh, turn_id))
    }

    /// The harness has compacted the conversation since the last prompt. Grok does not say when it
    /// does.
    fn compacted(&mut self, ctx: &ThreadCtx) -> Result<bool, ProtoError> {
        let sql = "SELECT EXISTS(SELECT 1 FROM messages
                       WHERE thread_id = ?1 AND role = 2 AND text = ?2 AND id >
                         (SELECT COALESCE(MAX(id), 0) FROM messages
                          WHERE thread_id = ?1 AND role = 0 AND message_id IS NOT ?3))";
        let since = params![ctx.thread.id.0, COMPACTED, STEERED];
        let since = self.db.query_row(sql, since, |r| r.get::<_, bool>(0));
        since.map_err(internal)
    }

    /// The running turn took `text`, a message of the user's.
    /// `typed`: when the user wrote it, if they did.
    pub fn steered(
        &mut self,
        thread_id: &ThreadId,
        text: &str,
        typed: Option<i64>,
    ) -> Result<(), ProtoError> {
        self.mutate(|tx, events| {
            crate::message::arrived(tx, thread_id)?;
            let user = Event::MessageAppended {
                thread_id: thread_id.clone(),
                role: Role::User,
                text: text.to_owned(),
                message_id: Some(STEERED.to_owned()),
            };
            record(tx, events, user)
        })?;
        if bunshn_client::review::has_page(text) {
            self.mark_web(thread_id)?;
        }
        if let Some(written) = typed {
            let turn = self.open_turn(thread_id);
            self.mark_typed(thread_id, turn.as_ref(), written, false)?;
        }
        self.sent(MessageTo::Thread(thread_id.clone()), text);
        Ok(())
    }

    /// The user typed the newest user message of the thread then. `gone`: it can only take a
    /// wish back.
    pub fn mark_typed(
        &self,
        thread_id: &ThreadId,
        turn: Option<&TurnId>,
        written: i64,
        gone: bool,
    ) -> Result<(), ProtoError> {
        let sql = "SELECT id, text FROM messages WHERE thread_id = ?1 AND role = ?2
                   ORDER BY id DESC LIMIT 1";
        let newest = self
            .db
            .query_row(sql, params![thread_id.0, role_to_i(Role::User)], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })
            .optional()
            .map_err(internal)?;
        let Some((id, text)) = newest else {
            return Ok(());
        };
        let words = match gone {
            true => None,
            false => Some(self.judge(thread_id, written, &text, Some(id), true)?),
        };
        self.db
            .execute(
                "UPDATE messages SET typed_at = ?2, typed_turn = ?3, typed_gone = ?4,
                                     typed_words = ?5
                 WHERE id = ?1",
                params![id, written, turn.map(|t| &t.0), gone, words],
            )
            .map_err(internal)?;
        // The message keeps it now.
        let sql = "DELETE FROM judged WHERE thread_id = ?1 AND written = ?2 AND text = ?3";
        self.db
            .execute(sql, params![thread_id.0, written, text])
            .map(drop)
            .map_err(internal)
    }

    /// The user's own words of `text`, which they wrote to `thread_id` at `written`. Judged once,
    /// when it arrives: what is forgotten later changes nothing. `marked`: its own message. `sent`:
    /// a client sends it now, rather than edits one that waits.
    fn judge(
        &self,
        thread_id: &ThreadId,
        written: i64,
        text: &str,
        marked: Option<i64>,
        sent: bool,
    ) -> Result<String, ProtoError> {
        let sql = "SELECT words FROM judged WHERE thread_id = ?1 AND written = ?2 AND text = ?3";
        let key = params![thread_id.0, written, text];
        let had = self.db.query_row(sql, key, |r| r.get::<_, String>(0));
        if let Some(words) = had.optional().map_err(internal)? {
            return Ok(words);
        }
        let typed = bunshn_protocol::split_attachments(text).1;
        let names = self.model_names();
        let needles = names.needles(&typed);
        // Too much was pasted to be noted: this message grants nothing.
        let sql = "SELECT COUNT(*) FROM config WHERE key = ?1";
        let refused: i64 = self
            .db
            .query_row(sql, [PASTE_REFUSED], |r| r.get(0))
            .map_err(internal)?;
        let words = match refused > 0 || needles.is_empty() {
            true => String::new(),
            false => match self.not_typed(thread_id, marked, &needles)? {
                Some(sources) => crate::stated::own(&typed, sources, &names).0,
                None => String::new(),
            },
        };
        let sql = "INSERT INTO judged(thread_id, written, text, words) VALUES (?1, ?2, ?3, ?4)";
        let row = params![thread_id.0, written, text, words];
        self.db.execute(sql, row).map_err(internal)?;
        // What was pasted into this message has had its say.
        if sent {
            let sql = "DELETE FROM config WHERE key = ?1";
            self.db.execute(sql, [PASTE_REFUSED]).map_err(internal)?;
            let sql = "DELETE FROM offered
                       WHERE pasted AND length(trim(text, char(9, 10, 13, 32))) < ?1";
            let short = crate::stated::SHORT_PASTE as i64;
            self.db.execute(sql, [short]).map_err(internal)?;
        }
        Ok(words)
    }

    /// What the user could have sent on to `thread_id` without writing it: what Bunshn offered,
    /// what was pasted, and each earlier message there, or in what it was forked from, that is
    /// not all their own. Of the messages only those that have one of `needles`; `None` if
    /// there are more of them than are looked through.
    fn not_typed(
        &self,
        thread_id: &ThreadId,
        marked: Option<i64>,
        needles: &[String],
    ) -> Result<Option<Vec<crate::stated::Source>>, ProtoError> {
        use crate::stated::{Kind, Source};
        let mut out = Vec::new();
        let mut stmt = self
            .db
            .prepare_cached("SELECT text, pasted FROM offered")
            .map_err(internal)?;
        let rows = stmt.query_map([], |r| {
            let kind = match r.get(1)? {
                true => Kind::Pasted,
                false => Kind::Offered,
            };
            Ok(Source {
                text: r.get(0)?,
                kind,
            })
        });
        for row in rows.map_err(internal)? {
            out.push(row.map_err(internal)?);
        }
        let threads = self.threads()?;
        let mut at = threads.iter().find(|t| &t.id == thread_id);
        let mut left = threads.len();
        let has = (0..needles.len())
            .map(|i| format!("instr(lower(text), ?{}) > 0", i + 3))
            .collect::<Vec<_>>()
            .join(" OR ");
        let sql = format!(
            "SELECT role, text, typed_at, typed_words FROM messages
             WHERE thread_id = ?1 AND id IS NOT ?2 AND ({has})
             LIMIT {}",
            crate::stated::MAX_COMPARED + 1
        );
        while let Some(t) = at {
            let mut stmt = self.db.prepare(&sql).map_err(internal)?;
            stmt.raw_bind_parameter(1, &t.id.0).map_err(internal)?;
            stmt.raw_bind_parameter(2, marked).map_err(internal)?;
            for (i, needle) in needles.iter().enumerate() {
                stmt.raw_bind_parameter(i + 3, needle).map_err(internal)?;
            }
            let mut rows = stmt.raw_query();
            let mut read = 0;
            while let Some(r) = rows.next().map_err(internal)? {
                // Too many to look through: then nothing is known to be the user's own.
                read += 1;
                if read > crate::stated::MAX_COMPARED {
                    return Ok(None);
                }
                let role: i64 = r.get(0).map_err(internal)?;
                let text: String = r.get(1).map_err(internal)?;
                let typed: Option<i64> = r.get(2).map_err(internal)?;
                let words: Option<String> = r.get(3).map_err(internal)?;
                // Their own in full, or only to take a wish back.
                let theirs = |w: String| w == bunshn_protocol::split_attachments(&text).1;
                if typed.is_some() && words.is_none_or(theirs) {
                    continue;
                }
                let prompt = role == role_to_i(Role::User) && !text.starts_with("[Bunshn");
                let kind = match prompt {
                    true => Kind::Prompt,
                    false => Kind::Reply,
                };
                out.push(Source { text, kind });
            }
            let forked = matches!(t.origin, Some(ThreadOrigin::Fork | ThreadOrigin::Side));
            let from = t.parent_id.as_ref().filter(|_| forked && left > 0);
            left = left.saturating_sub(1);
            at = from.and_then(|p| threads.iter().find(|t| &t.id == p));
        }
        Ok(Some(out))
    }

    /// Keep what Bunshn offered to the user to send.
    pub fn offered(&mut self, text: &str) {
        if let Err(e) = self.keep_not_typed(text, false) {
            eprintln!("keeping what was offered: {}", e.message);
        }
    }

    fn keep_not_typed(&self, text: &str, pasted: bool) -> Result<(), ProtoError> {
        let sql = "INSERT INTO offered(pasted, text) VALUES (?1, ?2)";
        self.db
            .execute(sql, params![pasted, text])
            .map_err(internal)?;
        let sql = "DELETE FROM offered WHERE pasted = ?1 AND id NOT IN
                   (SELECT id FROM offered WHERE pasted = ?1 ORDER BY id DESC LIMIT ?2)";
        self.db
            .execute(sql, params![pasted, MAX_OFFERED as i64])
            .map(drop)
            .map_err(internal)
    }

    /// `Request::NotTyped`.
    fn pasted(&mut self, texts: &[String]) -> Result<Response, ProtoError> {
        let bytes: usize = texts.iter().map(String::len).sum();
        if texts.len() > MAX_PASTED.0 || bytes > MAX_PASTED.1 {
            let sql = "INSERT OR REPLACE INTO config(key, value) VALUES (?1, '1')";
            self.db.execute(sql, [PASTE_REFUSED]).map_err(internal)?;
            return Err(bad("that is more than can be noted as pasted at once"));
        }
        for text in texts {
            self.keep_not_typed(text, true)?;
        }
        Ok(Response::Ok)
    }

    /// What the user typed in `thread` and above it, oldest first, with what waits in a queue.
    fn said(&self, thread: &Thread) -> Result<Vec<crate::stated::Said>, ProtoError> {
        let threads = self.threads()?;
        let mut all: Vec<(i64, i64, crate::stated::Said)> = Vec::new();
        for t in crate::limits::upward(&threads, thread) {
            for sql in [
                "SELECT typed_at, id, text, typed_gone, typed_words FROM messages
                 WHERE thread_id = ?1 AND typed_at IS NOT NULL",
                // Not the answers to a card of the agent: the agent wrote what they pick from.
                "SELECT q.written, q.seq, q.text, 0, j.words FROM prompt_queue q
                 LEFT JOIN judged j ON j.thread_id = q.thread_id AND j.written = q.written
                     AND j.text = q.text
                 WHERE q.thread_id = ?1 AND q.user AND NOT q.answer",
            ] {
                let mut stmt = self.db.prepare_cached(sql).map_err(internal)?;
                let rows = stmt.query_map([&t.id.0], |r| {
                    let said = crate::stated::Said {
                        text: r.get(2)?,
                        own: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                        gone: r.get(3)?,
                    };
                    Ok((r.get(0)?, r.get(1)?, said))
                });
                for row in rows.map_err(internal)? {
                    all.push(row.map_err(internal)?);
                }
            }
        }
        all.sort_by_key(|(at, id, _)| (*at, *id));
        Ok(all.into_iter().map(|(.., said)| said).collect())
    }

    /// Whether the user wants a thread of `project`, started from `thread`, on this harness and
    /// model: they said so, or it is the project's default.
    fn user_wants(
        &self,
        thread: &Thread,
        project: &ProjectId,
        provider: Provider,
        model: Option<&str>,
        names: &crate::stated::Names,
    ) -> Result<bool, ProtoError> {
        let wanted = crate::stated::Wanted {
            harness: provider,
            model,
        };
        if let Some(said) = crate::stated::verdict(&self.said(thread)?, wanted, names) {
            return Ok(said);
        }
        let runs = self.run_defaults()?.projects;
        Ok(runs.iter().any(|(id, r)| {
            id == project
                && r.provider == provider
                && names.canonical(provider, r.model.as_deref()) == names.canonical(provider, model)
        }))
    }

    /// Whether `provider` and `model` are what `thread` runs on, by whatever name.
    fn runs_on(
        thread: &Thread,
        provider: Provider,
        model: Option<&str>,
        names: &crate::stated::Names,
    ) -> bool {
        provider == thread.provider
            && names.canonical(provider, model)
                == names.canonical(provider, thread.model.as_deref())
    }

    /// What a child of `parent_id` would start with, and where that goes beyond its parent.
    pub fn child_plan(
        &self,
        parent_id: &ThreadId,
        setup: &ChildSetup,
        project: Option<&ProjectId>,
    ) -> Result<Plan, ProtoError> {
        let parent = self.ctx(parent_id)?.thread;
        let (provider, model) = setup.runs(&parent);
        let project = project.unwrap_or(&parent.project_id);
        let names = self.model_names();
        let wanted_model = Self::runs_on(&parent, provider, model.as_deref(), &names)
            || self.user_wants(&parent, project, provider, model.as_deref(), &names)?;
        let parent_model = self.listed_model(parent.provider, parent.model.as_deref());
        let child_model = self.listed_model(provider, model.as_deref());
        let facts = Facts {
            parent_model: parent_model.as_ref(),
            child_model: child_model.as_ref(),
            parent_extra: self.extra_on(parent_id),
            children: self.run_defaults()?.children,
            wanted_model,
        };
        setup.check(&parent, self.access(&parent), &facts)
    }

    /// What the main thread `main` (`None`: of a project yet to be added) runs on after
    /// `change`, and where that goes beyond the agent of `me`.
    pub fn main_plan(
        &self,
        me: &ThreadId,
        main: Option<&Thread>,
        change: &MainChange,
        project: Option<&ProjectId>,
    ) -> Result<Plan, ProtoError> {
        let me = self.ctx(me)?.thread;
        // A new project's main thread starts with the agent's own settings.
        let was = main.map_or(me.provider, |m| m.provider);
        let had = main.map_or(&me, |m| m).model.clone();
        let extra_on = main.is_some_and(|m| self.extra_on(&m.id));
        let provider = change.provider.unwrap_or(was);
        // A model belongs to its harness.
        let kept = had.clone().filter(|_| provider == was);
        let model = change.model.clone().unwrap_or(kept);
        let names = self.model_names();
        let moved = provider != was
            || names.canonical(provider, model.as_deref()) != names.canonical(was, had.as_deref());
        let effort = match change.effort {
            Some(e) => e,
            None => main.map_or(&me, |m| m).effort.filter(|_| provider == was),
        };
        let mut beyond = Vec::new();
        // A new main thread is in Default mode with every tool, which the agent may not be.
        if main.is_none() {
            let mut goes = |setting, wanted: &str, own: String| {
                beyond.push(Beyond {
                    setting,
                    wanted: wanted.into(),
                    own,
                    rank: None,
                })
            };
            if me.permission_mode == PermissionMode::Plan {
                goes("permission_mode", "default", "plan".into());
            }
            if let Some(tools) = &me.tools {
                goes("tools", "all", tools.join(", "));
            }
        }
        // No project yet: no default of one.
        let none = ProjectId(String::new());
        let project = project.unwrap_or(&none);
        if moved
            && !Self::runs_on(&me, provider, model.as_deref(), &names)
            && !self.user_wants(&me, project, provider, model.as_deref(), &names)?
        {
            let named = |p, m: Option<&str>| {
                let harness = crate::mcp::harness_str(p);
                format!("{harness}, {}", m.unwrap_or("default model"))
            };
            beyond.push(Beyond {
                setting: if provider == me.provider {
                    "model"
                } else {
                    "harness"
                },
                wanted: named(provider, model.as_deref()),
                own: named(me.provider, me.model.as_deref()),
                rank: None,
            });
        }
        let info = self.listed_model(provider, model.as_deref());
        let after = own_effort(effort, extra_on && provider == was, info.as_ref()).1;
        let before = main.map(|m| self.effort_of_thread(m));
        let cap = self.effort_of_thread(&me);
        if (moved || change.effort.is_some())
            && after as u8 > cap as u8
            && before.is_none_or(|b| after as u8 > b as u8)
        {
            beyond.push(Beyond {
                setting: "effort",
                wanted: effort_word(after).into(),
                own: effort_word(cap).into(),
                rank: Some(cap as u8),
            });
        }
        Ok(Plan {
            provider,
            model,
            mode: main.map_or(PermissionMode::Default, |m| m.permission_mode),
            access: None,
            tools: None,
            effort,
            extra: extra_on && provider == was,
            beyond,
        })
    }

    /// How hard `t` thinks, at most.
    fn effort_of_thread(&self, t: &Thread) -> Effort {
        let model = self.listed_model(t.provider, t.model.as_deref());
        own_effort(t.effort, self.extra_on(&t.id), model.as_ref()).1
    }

    /// Why `a`, which an agent made, would send its prompt where more is done than that agent may
    /// do by itself: asked when it is made and each time it fires. Nobody is there to ask.
    pub fn automation_exceeds(&self, a: &Automation) -> Result<(), String> {
        use bunshn_protocol::AutomationTarget;
        let Some(by) = &a.created_by else {
            return Ok(());
        };
        let why = |e: ProtoError| e.message;
        let maker = self.ctx(by).map_err(|_| {
            "the thread that made it is gone: ask the user to create this automation".to_owned()
        })?;
        let maker = maker.thread;
        let access = self.access(&maker);
        let mine = Limits::of(&maker, access);
        let (who, there, extra, effort) = match &a.target {
            AutomationTarget::Thread(id) if id == by => return Ok(()),
            AutomationTarget::Thread(id) => {
                let t = self.ctx(id).map_err(why)?.thread;
                let limits = (
                    t.provider,
                    t.model.clone(),
                    t.permission_mode,
                    self.access(&t),
                    t.tools.clone(),
                );
                let extra = self.extra_on(id);
                ("that thread has", limits, extra, self.effort_of_thread(&t))
            }
            AutomationTarget::NewChild(parent) => {
                let setup = ChildSetup::default();
                let plan = self.child_plan(parent, &setup, None).map_err(why)?;
                let parent = self.ctx(parent).map_err(why)?.thread;
                let effort = plan.effort.unwrap_or(Effort::Low);
                let limits = (
                    plan.provider,
                    plan.model,
                    plan.mode,
                    AgentAccess::default_for(false),
                    parent.tools,
                );
                ("a new child would have", limits, plan.extra, effort)
            }
            AutomationTarget::NewThread => {
                let (runs, mode) = self.top_setup(&a.project_id).map_err(why)?;
                let model = self.listed_model(runs.provider, runs.model.as_deref());
                let effort = own_effort(runs.effort, runs.extra, model.as_ref()).1;
                let access = AgentAccess::default_for(false);
                let limits = (runs.provider, runs.model, mode, access, None);
                ("a new thread would have", limits, runs.extra, effort)
            }
        };
        let (provider, model, mode, access_there, tools) = there;
        let limits = Limits {
            provider,
            mode,
            access: access_there,
            tools: tools.as_deref(),
        };
        let names = self.model_names();
        let wanted = Self::runs_on(&maker, provider, model.as_deref(), &names)
            || self
                .user_wants(&maker, &a.project_id, provider, model.as_deref(), &names)
                .map_err(why)?;
        let more = limits.beyond(&mine).or_else(|| {
            if extra && !self.extra_on(by) {
                Some("the extra mode on, unlike you")
            } else if effort as u8 > self.effort_of_thread(&maker) as u8 {
                Some("a higher effort")
            } else if !wanted {
                Some("a harness or model that the user did not name, unlike")
            } else {
                None
            }
        });
        more.map_or(Ok(()), |more| {
            let than = if more.ends_with("unlike") || more.ends_with("unlike you") {
                ""
            } else {
                " than you"
            };
            let than = if more.ends_with("unlike") {
                " you"
            } else {
                than
            };
            Err(format!(
                "{who} {more}{than}: ask the user to create this automation"
            ))
        })
    }

    /// A turn the agent began by itself. `why` stands in for the prompt: the apps pair each turn
    /// with a user message. What the next prompt has to tell the agent still waits for that one,
    /// and questions for the user stay open.
    pub fn begin_own_turn(
        &mut self,
        thread_id: &ThreadId,
        why: &str,
    ) -> Result<(ThreadCtx, TurnId), ProtoError> {
        // It would only be cut off. A prompt is queued before it gets here.
        if self.restarting {
            return Err(bad("Bunshn is restarting to update"));
        }
        let (ctx, turn_id) = self.begin(thread_id, why, false, true)?;
        self.keep_rewind_note(thread_id, ctx.rewind_note.as_deref());
        Ok((ctx, turn_id))
    }

    /// Put back the note `begin_turn` took for a turn whose prompt the agent does not get.
    pub fn keep_rewind_note(&self, thread_id: &ThreadId, note: Option<&str>) {
        let kept = self.db.execute(
            "UPDATE threads SET rewind_note = ?2 WHERE id = ?1",
            params![thread_id.0, note],
        );
        if let Err(e) = kept {
            eprintln!("keeping the note about a rewind: {e}");
        }
    }

    /// Only the start is kept of a tool's output, and of the line that says what it does. Keys are
    /// taken out before that: one that the cut goes through would not be found later.
    fn shorten(&self, events: &mut [Event]) {
        for ev in events {
            let (text, max) = match ev {
                Event::ToolCallFinished { output_excerpt, .. } => {
                    (output_excerpt, OUTPUT_EXCERPT_MAX)
                }
                Event::ToolCallStarted { input_summary, .. }
                | Event::ApprovalRequested { input_summary, .. } => (input_summary, SUMMARY_MAX),
                // It is kept, and told to whoever connects later.
                Event::TurnCompleted {
                    error: Some(error), ..
                } => (error, OUTPUT_EXCERPT_MAX),
                _ => continue,
            };
            if !text.is_empty() {
                *text = self.short(std::mem::take(text), max);
            }
        }
    }

    fn short(&self, mut text: String, max: usize) -> String {
        clean_text(&mut text, &self.shared_secrets());
        truncate(&text, max)
    }

    /// `line` as short as the summary of a tool call, and like that without keys.
    pub(crate) fn short_line(&self, line: &str) -> String {
        self.short(line.to_owned(), SUMMARY_MAX)
    }

    /// Persist and broadcast provider events for a thread, optionally changing its status,
    /// all in one transaction.
    pub fn emit(
        &mut self,
        thread_id: &ThreadId,
        status: Option<ThreadStatus>,
        mut new_events: Vec<Event>,
    ) -> Result<(), ProtoError> {
        self.shorten(&mut new_events);
        self.mutate(|tx, events| {
            for ev in new_events {
                record(tx, events, ev)?;
            }
            match status {
                Some(s) => set_status(tx, events, thread_id, s),
                None => Ok(()),
            }
        })
    }

    /// Record the answer to an approval. It sets `status` only while the thread is in a turn:
    /// that may have ended while the agent was told.
    pub fn emit_answer(
        &mut self,
        thread_id: &ThreadId,
        status: ThreadStatus,
        new_events: Vec<Event>,
    ) {
        let busy = self
            .ctx(thread_id)
            .is_ok_and(|c| c.thread.status != ThreadStatus::Idle);
        if let Err(e) = self.emit(thread_id, busy.then_some(status), new_events) {
            eprintln!("recording an answered approval: {}", e.message);
        }
    }

    pub fn checkpoints(&self) -> Arc<Checkpoints> {
        self.checkpoints.clone()
    }

    pub fn set_turn_before(&mut self, turn_id: &TurnId, commit: &str, branch: Option<&str>) {
        let res = self.db.execute(
            "UPDATE turns SET before_commit = ?2, branch = ?3 WHERE turn_id = ?1",
            params![turn_id.0, commit, branch],
        );
        if let Err(e) = res {
            eprintln!("checkpoint: recording before snapshot: {e}");
        }
    }

    pub fn turn_before(&self, turn_id: &TurnId) -> Option<Option<String>> {
        self.db
            .query_row(
                "SELECT before_commit FROM turns WHERE turn_id = ?1",
                [&turn_id.0],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
    }

    /// Settle a turn: its outcome, after snapshot and change summary, then record `tail` (the
    /// `TurnCompleted` and what follows, with `TurnCheckpointed` put after it) and `status`. One
    /// transaction, so the thread never stays Working with its turn already settled.
    #[allow(clippy::too_many_arguments)]
    pub fn finish_turn(
        &mut self,
        thread_id: &ThreadId,
        turn_id: &TurnId,
        ok: bool,
        after: Option<&str>,
        (files, adds, dels): (u32, u32, u32),
        usage: Option<&Usage>,
        status: Option<ThreadStatus>,
        mut tail: Vec<Event>,
    ) -> Result<(), ProtoError> {
        self.shorten(&mut tail);
        let watched = self.clocks.take(thread_id, turn_id);
        let times = watched.as_ref().map(|w| w.0);
        let secrets = self.shared_secrets();
        let mut spans = watched.map(|w| w.1).unwrap_or_default();
        for s in &mut spans {
            clean_text(&mut s.text, &secrets);
        }
        let early = self.suggested_early.remove(thread_id);
        let early = early.filter(|_| ok && status == Some(ThreadStatus::Idle));
        self.mutate(|tx, events| {
            let limited = |e: &Event| matches!(e, Event::LimitStopChanged { stop: Some(_), .. });
            if !tail.iter().any(limited) {
                crate::resume::clear(tx, events, thread_id)?;
            }
            let changed = tx.execute(
                "UPDATE turns SET finished_at = ?2, ok = ?3, after_commit = ?4, files_changed = ?5,
                                  additions = ?6, deletions = ?7, usage = ?8,
                                  end_missed = before_commit IS NOT NULL AND ?4 IS NULL,
                                  begin_ms = COALESCE(?9, begin_ms),
                                  thinking_ms = COALESCE(?10, thinking_ms)
                 WHERE turn_id = ?1",
                params![
                    turn_id.0,
                    now_ms(),
                    ok,
                    after,
                    files,
                    adds,
                    dels,
                    usage.and_then(|u| serde_json::to_string(u).ok()),
                    times.map(|t| t.begin.unwrap_or(-1)),
                    times.map(|t| t.thinking.unwrap_or(-1)),
                ],
            )
            .map_err(internal)?;
            for s in &spans {
                tx.execute(
                    "INSERT INTO spans(thread_id, reply, at, ms, key, text)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![thread_id.0, s.reply, s.at, s.ms, s.key, s.text],
                )
                .map_err(internal)?;
            }
            if changed > 0 {
                // In the same transaction, so a restart cannot lose it (`claim_report`). NULL:
                // a second end of the turn does not bring a settled report back.
                tx.execute(
                    "UPDATE turns SET report_due = 1 WHERE turn_id = ?1 AND report_due IS NULL
                     AND thread_id IN (SELECT id FROM threads WHERE parent_id IS NOT NULL)",
                    [&turn_id.0],
                )
                .map_err(internal)?;
                // An approval still open when the turn ends was dropped with it.
                tx.execute(
                    "UPDATE waits SET ended_at = ?2 WHERE thread_id = ?1 AND ended_at IS NULL
                     AND approval_id NOT IN
                         (SELECT approval_id FROM open_questions WHERE approval_id IS NOT NULL)",
                    params![thread_id.0, now_ms()],
                )
                .map_err(internal)?;
                let turn = tx
                    .query_row(
                        "SELECT turn_id, started_at, finished_at, ok, before_commit, after_commit,
                                reverted, files_changed, additions, deletions, usage
                         FROM turns WHERE turn_id = ?1",
                        [&turn_id.0],
                        |r| turn_row(r, thread_id.clone()),
                    )
                    .map_err(internal)?;
                let at = tail.len().min(1);
                tail.insert(
                    at,
                    Event::TurnCheckpointed {
                        thread_id: thread_id.clone(),
                        turn,
                    },
                );
            }
            let end = tail.clone();
            for ev in tail {
                record(tx, events, ev)?;
            }
            // After them: a client hears of the limit first.
            if changed > 0 {
                crate::goal::turn_over(tx, events, thread_id, &end, usage)?;
                crate::questions::turn_over(tx, events, thread_id, turn_id, ok)?;
            }
            match status {
                // It ends with a question open, unless that was answered while the turn was
                // stored.
                Some(ThreadStatus::NeedsYou) => {
                    let sql = "SELECT EXISTS(SELECT 1 FROM approvals WHERE thread_id = ?1)";
                    let open = tx.query_row(sql, [&thread_id.0], |r| r.get(0));
                    let s = match open.map_err(internal)? {
                        true => ThreadStatus::NeedsYou,
                        false => ThreadStatus::Idle,
                    };
                    set_status(tx, events, thread_id, s)
                }
                Some(s) => set_status(tx, events, thread_id, s),
                None => Ok(()),
            }
        })?;
        if let Some(text) = early {
            self.suggest(thread_id, &text);
        }
        Ok(())
    }

    pub(crate) fn turns(&self, thread_id: &ThreadId) -> Result<Vec<TurnInfo>, ProtoError> {
        self.db
            .prepare(
                "SELECT turn_id, started_at, finished_at, ok, before_commit, after_commit, reverted,
                        files_changed, additions, deletions, usage
                 FROM turns WHERE thread_id = ?1 ORDER BY rowid",
            )
            .map_err(internal)?
            .query_map([&thread_id.0], |r| turn_row(r, thread_id.clone()))
            .map_err(internal)?
            .collect::<rusqlite::Result<_>>()
            .map_err(internal)
    }

    /// The server is stopping: an agent that ends with it has not failed.
    pub(crate) fn stopping(&self) {
        let sql = "CREATE TEMP TRIGGER IF NOT EXISTS stopping AFTER UPDATE OF error ON turns
                   BEGIN UPDATE turns SET error = NULL WHERE rowid = new.rowid; END";
        if let Err(e) = self.db.execute_batch(sql) {
            eprintln!("store: stopping: {e}");
        }
    }

    /// The threads whose last turn failed, and why: the newest, and not those that are archived.
    pub(crate) fn failed_turns(&self) -> Result<Vec<FailedTurn>, ProtoError> {
        // A turn that runs has no `ok` yet. Rewound ones are left out after the last one is
        // picked, so that an older failure does not come back. The limits keep it in one frame.
        let sql = "SELECT t.thread_id, t.turn_id, substr(t.error, 1, 1000)
                   FROM turns t JOIN threads h ON h.id = t.thread_id
                   WHERE t.rowid IN (SELECT MAX(rowid) FROM turns GROUP BY thread_id)
                     AND t.reverted = 0 AND t.ok = 0 AND t.error IS NOT NULL AND h.archived = 0
                   ORDER BY t.rowid DESC LIMIT 200";
        self.db
            .prepare(sql)
            .map_err(internal)?
            .query_map([], |r| {
                Ok(FailedTurn {
                    thread_id: ThreadId(r.get(0)?),
                    turn_id: TurnId(r.get(1)?),
                    error: r.get(2)?,
                })
            })
            .map_err(internal)?
            .collect::<rusqlite::Result<_>>()
            .map_err(internal)
    }

    /// `Request::GetTurnTimes`.
    fn turn_times(
        &self,
        thread_id: &ThreadId,
        turn_id: Option<&TurnId>,
    ) -> Result<Response, ProtoError> {
        self.ctx(thread_id)?;
        let times = self
            .db
            .prepare(
                "SELECT turn_id, begin_ms, thinking_ms FROM turns
                 WHERE thread_id = ?1 AND (?2 IS NULL OR turn_id = ?2) AND begin_ms IS NOT NULL
                 ORDER BY rowid",
            )
            .map_err(internal)?
            .query_map(params![thread_id.0, turn_id.map(|t| &t.0)], |r| {
                let ms = |i| r.get::<_, i64>(i).map(|ms| u64::try_from(ms).ok());
                Ok(TurnTimes {
                    turn_id: TurnId(r.get(0)?),
                    begin_ms: ms(1)?,
                    thinking_ms: ms(2)?,
                })
            })
            .map_err(internal)?
            .collect::<rusqlite::Result<_>>()
            .map_err(internal)?;
        Ok(Response::TurnTimes(times))
    }

    /// Turns and approval waits overlapping `since..now`, grouped by thread (threads with
    /// neither are left out). One query per table.
    fn overview(&self, since: i64) -> Result<Vec<ThreadActivity>, ProtoError> {
        let mut out: Vec<ThreadActivity> = Vec::new();
        let mut at: std::collections::HashMap<String, usize> = Default::default();
        let mut slot = |id: String| {
            *at.entry(id.clone()).or_insert_with(|| {
                out.push(ThreadActivity {
                    thread_id: ThreadId(id),
                    turns: Vec::new(),
                    waits: Vec::new(),
                });
                out.len() - 1
            })
        };
        let turns: Vec<TurnInfo> = self
            .db
            .prepare(
                "SELECT turn_id, started_at, finished_at, ok, before_commit, after_commit, reverted,
                        files_changed, additions, deletions, usage, thread_id
                 FROM turns WHERE finished_at IS NULL OR finished_at >= ?1 ORDER BY rowid",
            )
            .map_err(internal)?
            .query_map([since], |r| turn_row(r, ThreadId(r.get(11)?)))
            .map_err(internal)?
            .collect::<rusqlite::Result<_>>()
            .map_err(internal)?;
        let mut placed: Vec<(usize, TurnInfo)> = Vec::with_capacity(turns.len());
        for t in turns {
            placed.push((slot(t.thread_id.0.clone()), t));
        }
        let waits: Vec<(String, Wait)> = self
            .db
            .prepare(
                "SELECT thread_id, started_at, ended_at FROM waits
                 WHERE ended_at IS NULL OR ended_at >= ?1 ORDER BY started_at, rowid",
            )
            .map_err(internal)?
            .query_map([since], |r| {
                Ok((
                    r.get(0)?,
                    Wait {
                        started_at: r.get(1)?,
                        ended_at: r.get(2)?,
                    },
                ))
            })
            .map_err(internal)?
            .collect::<rusqlite::Result<_>>()
            .map_err(internal)?;
        let waits: Vec<(usize, Wait)> = waits.into_iter().map(|(id, w)| (slot(id), w)).collect();
        for (i, t) in placed {
            out[i].turns.push(t);
        }
        for (i, w) in waits {
            out[i].waits.push(w);
        }
        Ok(out)
    }

    fn target(&self, thread_id: &ThreadId) -> Result<Target, ProtoError> {
        Ok(self.ctx(thread_id)?.target())
    }

    /// (turn_id, before, after, reverted) of the thread's turns, oldest first.
    pub(crate) fn turn_commits(
        &self,
        thread_id: &ThreadId,
    ) -> Result<Vec<TurnCommits>, ProtoError> {
        self.db
            .prepare(
                "SELECT turn_id, before_commit, after_commit, reverted FROM turns
                 WHERE thread_id = ?1 ORDER BY rowid",
            )
            .map_err(internal)?
            .query_map([&thread_id.0], |r| {
                Ok((TurnId(r.get(0)?), r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .map_err(internal)?
            .collect::<rusqlite::Result<_>>()
            .map_err(internal)
    }

    /// The commits bounding a diff scope: a turn's before to after, or for the thread the first
    /// live turn's before to the latest live turn's after.
    pub fn range(&self, thread_id: &ThreadId, scope: &DiffScope) -> Result<Range, ProtoError> {
        let target = self.target(thread_id)?;
        let turns = self.turn_commits(thread_id)?;
        let none = || bad("no checkpoint for this turn");
        let (from, to) = match scope {
            DiffScope::Turn(id) => {
                let t = turns
                    .iter()
                    .find(|t| t.0 == *id)
                    .ok_or_else(|| not_found("turn"))?;
                let from = t.1.clone().ok_or_else(none)?;
                (vec![from], t.2.clone().ok_or_else(none)?)
            }
            DiffScope::Thread => {
                let live = || turns.iter().filter(|t| !t.3);
                let from: Vec<_> = live().filter_map(|t| t.1.clone()).collect();
                let to = live().rev().find_map(|t| t.2.clone());
                let to = to.filter(|_| !from.is_empty());
                (
                    from,
                    to.ok_or_else(|| bad("no checkpoints in this thread"))?,
                )
            }
            DiffScope::Uncommitted | DiffScope::Base(_) | DiffScope::Stash(_) => {
                return Err(internal("a git scope has no checkpoints"));
            }
        };
        Ok(Range { target, from, to })
    }

    /// Validate a rewind and return what to restore: the project, the turn's before commit, and
    /// the (before, after) commits of the live turns from it on, whose files are the ones put back.
    /// Refused if one of them may have changed files that no two snapshots show.
    #[allow(clippy::type_complexity)]
    pub fn rewind_target(
        &self,
        thread_id: &ThreadId,
        turn_id: &TurnId,
    ) -> Result<(Target, String, Vec<(String, Option<String>)>), ProtoError> {
        let turns = self.turn_commits(thread_id)?;
        let at = turns
            .iter()
            .position(|t| t.0 == *turn_id)
            .ok_or_else(|| not_found("turn"))?;
        if turns[at].3 {
            return Err(bad("turn is already reverted"));
        }
        let commit = turns[at]
            .1
            .clone()
            .ok_or_else(|| bad("no checkpoint for this turn"))?;
        // A turn that was cut off can lack its end. It was over when the next one began, and only
        // that one's snapshot will do: a later one also has what the user did after it.
        let next = |n: usize| turns.get(n + 1).and_then(|t| t.1.clone());
        let mut live = Vec::new();
        for (n, (id, before, after, reverted)) in turns.iter().enumerate().skip(at) {
            if *reverted {
                continue;
            }
            // Not where only the end is missing: the user may have worked there until the next.
            let end = || next(n).filter(|_| !self.end_missed(id));
            match (before, after.clone().or_else(end)) {
                (Some(before), after @ Some(_)) => live.push((before.clone(), after)),
                _ if self.may_have_written(id) => {
                    return Err(bad(format!(
                        "turn {} may have changed files, but Bunshn has no complete checkpoint \
                         of it, so it cannot take them back; nothing was rewound. Revert files \
                         one by one instead",
                        n + 1
                    )));
                }
                _ => {}
            }
        }
        Ok((self.target(thread_id)?, commit, live))
    }

    /// Whether the turn has a snapshot from before it and ended without the one after.
    fn end_missed(&self, turn: &TurnId) -> bool {
        let sql = "SELECT end_missed IS 1 FROM turns WHERE turn_id = ?1";
        let missed = self.db.query_row(sql, [&turn.0], |r| r.get(0));
        missed.unwrap_or(true)
    }

    /// The turns of the project's other threads that were at work since `turn_id` began and may
    /// have changed files, oldest first; then what helpers of any thread, this one too, may have
    /// changed after the turn that started them. Refused while such a helper is at work, and if one
    /// of those turns has no snapshot from before it: nobody knows what it changed.
    pub fn worked_beside(
        &self,
        thread_id: &ThreadId,
        turn_id: &TurnId,
    ) -> Result<Vec<Beside>, ProtoError> {
        let found: Vec<(TurnId, Beside)> = self
            .db
            .prepare(
                "SELECT u.turn_id, o.title, u.before_commit,
                        COALESCE(u.after_commit, (SELECT n.before_commit FROM turns n
                            WHERE n.thread_id = u.thread_id AND n.rowid > u.rowid
                            AND n.before_commit IS NOT NULL ORDER BY n.rowid LIMIT 1)),
                        o.workspace_path IS t.workspace_path
                 FROM threads t
                 JOIN threads o ON o.project_id = t.project_id AND o.id <> t.id
                 JOIN turns u ON u.thread_id = o.id
                 WHERE t.id = ?1 AND u.reverted = 0 AND u.before_commit IS NOT NULL
                    AND (u.finished_at IS NULL OR u.finished_at >=
                        (SELECT started_at FROM turns WHERE turn_id = ?2))
                 ORDER BY u.rowid",
            )
            .and_then(|mut s| {
                s.query_map([&thread_id.0, &turn_id.0], |r| {
                    let beside = Beside {
                        who: format!("\"{}\"", r.get::<_, String>(1)?),
                        before: r.get(2)?,
                        after: r.get(3)?,
                        same_tree: r.get(4)?,
                    };
                    Ok((TurnId(r.get(0)?), beside))
                })?
                .collect()
            })
            .map_err(internal)?;
        let wrote = |(turn, beside)| self.may_have_written(&turn).then_some(beside);
        let mut all: Vec<Beside> = found.into_iter().filter_map(wrote).collect();
        let shares = !self.ctx(thread_id)?.folders.is_empty();
        let unknown: Vec<(TurnId, String)> = self
            .db
            .prepare(
                "SELECT u.turn_id, o.title
                 FROM threads t
                 JOIN threads o ON o.project_id = t.project_id AND o.id <> t.id
                 JOIN turns u ON u.thread_id = o.id
                 WHERE t.id = ?1 AND u.reverted = 0 AND u.before_commit IS NULL
                    AND o.origin IS NOT ?3 AND (?4 OR o.workspace_path IS t.workspace_path)
                    AND (u.finished_at IS NULL OR u.finished_at >=
                        (SELECT started_at FROM turns WHERE turn_id = ?2))
                 ORDER BY u.rowid",
            )
            .and_then(|mut s| {
                let side = origin_to_i(ThreadOrigin::Side);
                s.query_map(params![thread_id.0, turn_id.0, side, shares], |r| {
                    Ok((TurnId(r.get(0)?), r.get(1)?))
                })?
                .collect()
            })
            .map_err(internal)?;
        if let Some((_, who)) = unknown.iter().find(|(id, _)| self.may_have_written(id)) {
            return Err(bad(format!(
                "\"{who}\" worked here too since then, and Bunshn has no checkpoint of what it \
                 changed; nothing was rewound. Revert files one by one instead"
            )));
        }
        all.extend(self.helpers_beside(thread_id, turn_id)?);
        Ok(all)
    }

    /// See [`Self::worked_beside`]. A turn's snapshots do not tell the work of its agent from that
    /// of a helper an earlier turn left at work.
    fn helpers_beside(
        &self,
        thread_id: &ThreadId,
        turn_id: &TurnId,
    ) -> Result<Vec<Beside>, ProtoError> {
        // From the end of the turn that started it, or from `turn_id` on if that is later, to the
        // first snapshot after its last change.
        let mut q = self
            .db
            .prepare(
                "SELECT o.id = t.id, o.title, o.workspace_path IS t.workspace_path,
                        r.ended IS NULL,
                        COALESCE(CASE WHEN s.finished_at > me.started_at THEN s.after_commit END,
                                 me.before_commit),
                        (SELECT n.before_commit FROM turns n
                         WHERE n.thread_id = o.id AND n.started_at >= r.wrote
                            AND n.before_commit IS NOT NULL ORDER BY n.rowid LIMIT 1)
                 FROM turns me JOIN threads t ON t.id = me.thread_id
                 JOIN threads o ON o.project_id = t.project_id
                 JOIN helper_runs r ON r.thread_id = o.id
                 LEFT JOIN turns s ON s.rowid =
                    (SELECT MAX(rowid) FROM turns
                     WHERE thread_id = o.id AND started_at <= r.began)
                 WHERE t.id = ?1 AND me.turn_id = ?2 AND (r.ended IS NULL
                    OR r.wrote >= me.started_at AND r.ended > COALESCE(s.finished_at, 0))
                 ORDER BY r.rowid",
            )
            .map_err(internal)?;
        let shares = !self.ctx(thread_id)?.folders.is_empty();
        let mut rows = q.query(params![thread_id.0, turn_id.0]).map_err(internal)?;
        let mut all = Vec::new();
        while let Some(r) = rows.next().map_err(internal)? {
            let row = || -> rusqlite::Result<(bool, Beside)> {
                let who = match r.get(0)? {
                    true => "A background helper".to_owned(),
                    false => format!("A background helper of \"{}\"", r.get::<_, String>(1)?),
                };
                let beside = Beside {
                    who,
                    before: r.get(4)?,
                    after: r.get(5)?,
                    same_tree: r.get(2)?,
                };
                Ok((r.get(3)?, beside))
            };
            let (at_work, beside) = row().map_err(internal)?;
            if !at_work {
                all.push(beside);
            } else if shares || beside.same_tree {
                return Err(bad(format!(
                    "{} is still working here; nothing was rewound. Try again when it is done",
                    beside.who
                )));
            }
        }
        Ok(all)
    }

    /// What `checkpoint::recover` found out about a turn that was cut off.
    pub fn set_turn_after(
        &mut self,
        thread_id: &ThreadId,
        turn_id: &TurnId,
        after: &str,
        (files, adds, dels): (u32, u32, u32),
    ) -> Result<(), ProtoError> {
        self.mutate(|tx, events| {
            // Once the next turn has begun, its changes are in this snapshot too.
            let set = tx.execute(
                "UPDATE turns SET after_commit = ?2, files_changed = ?3, additions = ?4,
                                  deletions = ?5
                 WHERE turn_id = ?1 AND after_commit IS NULL AND NOT EXISTS (
                     SELECT 1 FROM turns l
                     WHERE l.thread_id = turns.thread_id AND l.rowid > turns.rowid)",
                params![turn_id.0, after, files, adds, dels],
            );
            if set.map_err(internal)? == 0 {
                return Ok(());
            }
            let turn = tx
                .query_row(
                    "SELECT turn_id, started_at, finished_at, ok, before_commit, after_commit,
                            reverted, files_changed, additions, deletions, usage
                     FROM turns WHERE turn_id = ?1",
                    [&turn_id.0],
                    |r| turn_row(r, thread_id.clone()),
                )
                .map_err(internal)?;
            let thread_id = thread_id.clone();
            record(tx, events, Event::TurnCheckpointed { thread_id, turn })
        })
    }

    /// For a thread that is idle or only waits with questions, has not changed since `before` and whose agent waits for no
    /// timer: when its first tool call since `start` began, or `i64::MAX` if it made none, or is
    /// deleted. `None` for a thread in use. All in Unix milliseconds.
    pub fn quiet(&self, id: &ThreadId, before: i64, start: i64) -> Option<i64> {
        let first = self.db.query_row(
            "SELECT COALESCE((SELECT MIN(c.started_at) FROM tool_calls c
                              WHERE c.thread_id = t.id AND c.started_at >= ?3), ?4)
             FROM (SELECT 1) LEFT JOIN threads t ON t.id = ?1
             WHERE t.id IS NULL OR (t.updated_at <= ?2 AND (t.status = ?5
                 OR EXISTS (SELECT 1 FROM open_questions q WHERE q.thread_id = t.id
                            AND q.approval_id IS NOT NULL)
                    AND NOT EXISTS (SELECT 1 FROM turns u WHERE u.thread_id = t.id
                                    AND u.finished_at IS NULL)) AND NOT EXISTS
                 (SELECT 1 FROM json_each(t.timers) WHERE value > MIN(?2, ?6)))",
            params![
                id.0,
                before,
                start,
                i64::MAX,
                status_to_i(ThreadStatus::Idle),
                // A timer that just went off still counts: its reply may be a moment in coming.
                now_ms() - crate::claude::WAKEUP_LATE
            ],
            |r| r.get(0),
        );
        first.ok()
    }

    /// Whether a turn runs in the project.
    pub fn works_in(&self, project: &str) -> bool {
        let sql = "SELECT EXISTS(SELECT 1 FROM threads t JOIN turns u ON u.thread_id = t.id
                   WHERE t.project_id = ?1 AND u.finished_at IS NULL)";
        self.db
            .query_row(sql, [project], |r| r.get(0))
            .unwrap_or(true)
    }

    /// When the thread called its first tool since `start`.
    pub fn first_tool(&self, id: &ThreadId, start: i64) -> Option<i64> {
        let sql =
            "SELECT MIN(started_at) FROM tool_calls WHERE thread_id = ?1 AND started_at >= ?2";
        let first = self.db.query_row(sql, params![id.0, start], |r| r.get(0));
        first.ok().flatten()
    }

    /// Keep turns out of a thread's checkout until [`Self::release`]. Refused while this thread
    /// or another one works there: changing the files would undo its work.
    pub fn hold(&mut self, thread_id: &ThreadId) -> Result<(), ProtoError> {
        let ctx = self.ctx(thread_id)?;
        let me = &ctx.thread;
        if me.status != ThreadStatus::Idle {
            return Err(bad("a turn is in progress"));
        }
        // Worktrees share the project's other folders.
        let shares = !ctx.folders.is_empty();
        let mut beside = self.threads()?;
        beside.retain(|t| t.project_id == me.project_id && (shares || t.workspace == me.workspace));
        if beside.iter().any(|t| !self.free(t)) {
            return Err(bad("another thread is working in this checkout"));
        }
        if beside.iter().any(|t| self.held.contains(&t.id)) {
            return Err(bad("the checkout is already being changed"));
        }
        self.no_merge(thread_id)?;
        self.held.insert(thread_id.clone());
        Ok(())
    }

    /// [`Self::hold`] for a merge: the checkouts of a sub-thread and of its parent. `caller` is
    /// the thread whose agent asks; if it is the parent, its own turn does not stand in the way.
    pub fn hold_merge(
        &mut self,
        child: &ThreadId,
        parent: &ThreadId,
        caller: Option<&ThreadId>,
    ) -> Result<(), ProtoError> {
        self.no_merge(child)?;
        self.no_merge(parent)?;
        let (c, p) = (self.ctx(child)?.thread, self.ctx(parent)?.thread);
        let inside =
            |t: &Thread, of: &Thread| t.project_id == of.project_id && t.workspace == of.workspace;
        let threads = self.threads()?;
        for t in &threads {
            if !inside(t, &c) && !inside(t, &p) {
                continue;
            }
            if self.held.contains(&t.id) {
                return Err(bad("the checkout is already being changed"));
            }
            if self.free(t) || (t.id == p.id && caller == Some(&p.id)) {
                continue;
            }
            let side = |t: &Thread| t.origin == Some(ThreadOrigin::Side);
            let reads = side(t) && t.tools.as_ref().is_some_and(Vec::is_empty);
            if reads && t.id != p.id {
                continue;
            }
            return Err(bad(if t.id == c.id {
                "the sub-thread is working; merge when its turn is over".to_owned()
            } else if t.id == p.id {
                "the parent is working; merge when its turn is over".to_owned()
            } else if crate::limits::upward(&threads, t).any(side) {
                // Its title is the user's question, which is not for the agent that asks.
                "a side chat of the user is working in one of the two checkouts".to_owned()
            } else {
                format!("\"{}\" is working in one of the two checkouts", t.title)
            }));
        }
        self.held.extend([c.id, p.id]);
        Ok(())
    }

    /// [`Self::hold`] for the checkout alone, not the project's other folders. Says which thread
    /// is at work there.
    pub fn hold_checkout(&mut self, thread_id: &ThreadId) -> Result<(), ProtoError> {
        for t in self.checkout_threads(thread_id)? {
            if self.held.contains(&t.id) {
                return Err(bad("the checkout is already being changed"));
            }
            if !self.free(&t) {
                return Err(bad(if t.id == *thread_id {
                    "a turn is in progress; try again after it".to_owned()
                } else {
                    format!("\"{}\" is working in this checkout", t.title)
                }));
            }
        }
        self.held.insert(thread_id.clone());
        Ok(())
    }

    /// The threads that work in the same checkout as this one, itself included.
    pub fn checkout_threads(&self, thread_id: &ThreadId) -> Result<Vec<Thread>, ProtoError> {
        let me = self.ctx(thread_id)?.thread;
        let mut all = self.threads()?;
        all.retain(|t| t.project_id == me.project_id && t.workspace == me.workspace);
        Ok(all)
    }

    /// The checkout of `thread_id` went from commit `old` to `new`, on `branch` now. For all
    /// threads there: a worktree's recorded branch follows, and the diff of the whole thread
    /// leaves out what came this way.
    pub fn checkout_moved(
        &mut self,
        thread_id: &ThreadId,
        branch: &str,
        old: Option<&str>,
        new: Option<&str>,
        switched: bool,
    ) -> Result<(), ProtoError> {
        let threads = self.checkout_threads(thread_id)?;
        // What was found before is another question now.
        if let Some(m) = self.merge_in(thread_id)?
            && m.phase == Phase::Found
        {
            self.drop_merge(&m)?;
        }
        self.mutate(|tx, events| {
            for t in &threads {
                // Only a worktree has a `workspace_branch`: not a folder of the thread's own.
                tx.execute(
                    "UPDATE threads SET branch = ?2,
                        switched = switched OR COALESCE(workspace_branch <> ?2, 0),
                        workspace_branch = CASE WHEN workspace_branch IS NULL THEN NULL ELSE ?2 END
                     WHERE id = ?1",
                    params![t.id.0, branch],
                )
                .map_err(internal)?;
                if let (Some(old), Some(new)) = (old, new)
                    && old != new
                {
                    tx.execute(
                        "INSERT INTO moves(thread_id, old, new, turn, switched)
                         SELECT ?1, ?2, ?3, MAX(rowid), ?4 FROM turns WHERE thread_id = ?1
                         HAVING MAX(rowid) IS NOT NULL",
                        params![t.id.0, old, new, switched],
                    )
                    .map_err(internal)?;
                }
                let now = thread_by_id(tx, &t.id)?;
                if now != *t {
                    append(tx, events, Event::ThreadUpdated(now))?;
                }
            }
            Ok(())
        })
    }

    pub fn moves(&self, thread_id: &ThreadId) -> Result<Vec<(String, String)>, ProtoError> {
        self.db
            .prepare("SELECT DISTINCT old, new FROM moves WHERE thread_id = ?1")
            .and_then(|mut s| {
                s.query_map([&thread_id.0], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect()
            })
            .map_err(internal)
    }

    /// (before, after) of the thread's turns that changed files and were not undone.
    pub fn live_turns(&self, thread_id: &ThreadId) -> Result<Vec<(String, String)>, ProtoError> {
        let turns = self.turn_commits(thread_id)?.into_iter();
        Ok(turns
            .filter(|t| !t.3)
            .filter_map(|t| t.1.zip(t.2))
            .collect())
    }

    /// Tell the agents of the checkout, in front of their next prompt. One that has not run yet
    /// finds things as they are.
    pub fn tell_agents(&mut self, thread_id: &ThreadId, note: &str) -> Result<(), ProtoError> {
        for t in self.checkout_threads(thread_id)? {
            add_note(&self.db, &t.id, note).map_err(internal)?;
        }
        Ok(())
    }

    /// The threads of the project that work in the folder `root`, be it as their checkout or as
    /// one of the project's other folders, which worktrees share. With each, how its clients
    /// name the file `rel` in it.
    pub fn threads_at(
        &self,
        project_id: &ProjectId,
        root: &Path,
        rel: &str,
    ) -> Result<Vec<(ThreadId, String)>, ProtoError> {
        let rel = rel.replace('\\', "/");
        let mut found = Vec::new();
        for t in self.threads()? {
            if t.project_id != *project_id {
                continue;
            }
            // One without a folder works nowhere.
            let Ok(ctx) = self.ctx(&t.id) else { continue };
            if Path::new(&ctx.cwd) == root {
                found.push((t.id, rel.clone()));
            } else if let Some(f) = ctx.folders.iter().find(|f| Path::new(f) == root) {
                found.push((t.id, format!("{}/{rel}", f.replace('\\', "/"))));
            }
        }
        Ok(found)
    }

    /// The user saved the file that these threads name so. Their agents are told once, however
    /// often that was.
    pub fn tell_edited(&mut self, threads: &[(ThreadId, String)]) -> Result<(), ProtoError> {
        let hidden = |c: &char| c.is_control() || bunshn_client::words::hides(*c);
        for (id, path) in threads {
            let path: String = path.chars().filter(|c| !hidden(c)).take(300).collect();
            let note = format!("Note: the user edited the file `{path}` since your last turn.");
            let get = "SELECT rewind_note FROM threads WHERE id = ?1";
            let told: Option<String> = self
                .db
                .query_row(get, [&id.0], |r| r.get(0))
                .map_err(internal)?;
            if !told.is_some_and(|told| told.lines().any(|l| l == note)) {
                add_note(&self.db, id, &note).map_err(internal)?;
            }
        }
        Ok(())
    }

    /// Refused while one of these threads' files are being removed or changed.
    pub fn none_held(&self, threads: &[(ThreadId, String)]) -> Result<(), ProtoError> {
        match threads.iter().any(|(id, _)| self.held.contains(id)) {
            true => Err(bad("the checkout is being changed")),
            false => Ok(()),
        }
    }

    /// What `branch`, checked out where this thread works, was started from or goes to.
    pub fn base_of(&self, thread_id: &ThreadId, branch: &str) -> Option<String> {
        self.db
            .query_row(
                "SELECT o.base_branch FROM threads t JOIN threads o
                    ON o.project_id = t.project_id AND o.workspace_path IS t.workspace_path
                 WHERE t.id = ?1 AND o.base_for = ?2 AND o.base_branch IS NOT NULL
                 ORDER BY o.id = t.id DESC LIMIT 1",
                [&thread_id.0, branch],
                |r| r.get(0),
            )
            .ok()
    }

    pub fn set_base(&self, thread_id: &ThreadId, branch: &str, base: &str) {
        let set = "UPDATE threads SET base_branch = ?3, base_for = ?2 WHERE id = ?1";
        if let Err(e) = self.db.execute(set, [&thread_id.0, branch, base]) {
            eprintln!("git: failed to store the base branch: {e}");
        }
    }

    /// The latest turns of the other threads in this checkout that changed files: the thread, and
    /// the commits before and after. Newest first.
    pub fn turns_beside(
        &self,
        thread_id: &ThreadId,
    ) -> Result<Vec<(ThreadId, String, String)>, ProtoError> {
        self.db
            .prepare(
                "SELECT o.id, u.before_commit, u.after_commit FROM threads t
                 JOIN threads o ON o.project_id = t.project_id
                    AND o.workspace_path IS t.workspace_path
                 JOIN turns u ON u.thread_id = o.id
                 WHERE t.id = ?1 AND u.files_changed > 0 AND u.reverted = 0
                    AND u.before_commit IS NOT NULL AND u.after_commit IS NOT NULL
                 ORDER BY u.rowid DESC LIMIT 200",
            )
            .and_then(|mut s| {
                s.query_map([&thread_id.0], |r| {
                    Ok((ThreadId(r.get(0)?), r.get(1)?, r.get(2)?))
                })?
                .collect()
            })
            .map_err(internal)
    }

    /// Undoing turns must not put one branch's files on another: refused when the user has
    /// switched since, unless all that is undone was done on the branch that is there now.
    pub fn check_branch(
        &self,
        thread_id: &ThreadId,
        undo: Undo<'_>,
        now: Option<&str>,
    ) -> Result<(), ProtoError> {
        let (which, turn_id) = match undo {
            Undo::Only(id) => ("t.turn_id = ?2", id.0.as_str()),
            Undo::From(id) => (
                "t.reverted = 0
                 AND t.rowid >= (SELECT rowid FROM turns WHERE turn_id = ?2)",
                id.0.as_str(),
            ),
            Undo::All => ("t.reverted = 0 AND ?2 = ''", ""),
        };
        // Without a checkpoint there is nothing to undo.
        let sql = format!(
            "SELECT t.branch, EXISTS (SELECT 1 FROM moves m WHERE m.thread_id = t.thread_id
                                      AND m.switched = 1 AND m.turn >= t.rowid)
             FROM turns t
             WHERE t.thread_id = ?1 AND t.before_commit IS NOT NULL AND {which} ORDER BY t.rowid"
        );
        let turns: Vec<(Option<String>, bool)> = self
            .db
            .prepare(&sql)
            .and_then(|mut s| {
                s.query_map([&thread_id.0, turn_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect()
            })
            .map_err(internal)?;
        if !turns.iter().any(|(_, followed)| *followed) {
            return Ok(());
        }
        // Older than this record, or on a detached HEAD.
        if turns.iter().any(|(on, followed)| on.is_none() && *followed) {
            return Err(bad(
                "this checkout was switched since, and it is not known which branch that work \
                 was done on",
            ));
        }
        let on: Vec<String> = turns.into_iter().filter_map(|t| t.0).collect();
        match on.first() {
            Some(first) if Some(first.as_str()) != now => {
                Err(bad(format!("Switch back to {first} first")))
            }
            _ if on.iter().any(|b| Some(b.as_str()) != now) => Err(bad(
                "the thread worked on another branch since; only turns after the last switch can \
                 be undone",
            )),
            _ => Ok(()),
        }
    }

    /// Every stash of these threads, in whatever project and state: also one that is not whole,
    /// which holds the only copy of the files it took.
    fn stashes_of_threads(&self, ids: &[ThreadId]) -> Result<Vec<Stash>, ProtoError> {
        let sql = format!("SELECT {STASH_COLS} FROM stashes ORDER BY created_at, id");
        let mut all: Vec<Stash> = self
            .db
            .prepare(&sql)
            .and_then(|mut s| s.query_map([], stash_row)?.collect())
            .map_err(internal)?;
        all.retain(|s| ids.contains(&s.thread_id));
        Ok(all)
    }

    /// Every stash of a project that is whole, oldest first.
    pub fn stashes(&self, project_id: &ProjectId) -> Result<Vec<Stash>, ProtoError> {
        stashes_of(&self.db, Some(project_id)).map_err(internal)
    }

    /// Whether the thread's worktree was switched to another branch than the one made for it: what
    /// is checked out there is then not known to be Bunshn's to delete.
    pub fn switched(&self, thread_id: &ThreadId) -> Result<bool, ProtoError> {
        let switched = "SELECT switched FROM threads WHERE id = ?1";
        self.db
            .query_row(switched, [&thread_id.0], |r| r.get(0))
            .map_err(internal)
    }

    /// One a crash cut off: its state too.
    pub fn unfinished_stashes(&self) -> Result<Vec<(Stash, StashState)>, ProtoError> {
        self.db
            .prepare(&format!(
                "SELECT {STASH_COLS}, state FROM stashes WHERE state <> 0 ORDER BY created_at"
            ))
            .and_then(|mut s| {
                s.query_map([], |r| {
                    let state = match r.get::<_, i64>(8)? {
                        1 => StashState::PuttingAway,
                        _ => StashState::BringingBack,
                    };
                    Ok((stash_row(r)?, state))
                })?
                .collect()
            })
            .map_err(internal)
    }

    /// Record a stash whose files are still to be taken out of the checkout. Nobody hears of it
    /// before it is [`StashState::Kept`].
    pub fn add_stash(&self, s: &Stash) -> Result<(), ProtoError> {
        self.db
            .execute(
                "INSERT INTO stashes(id, project_id, thread_id, branch, worktree, created_at,
                                     files, state) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1)",
                params![
                    s.id,
                    s.project_id.0,
                    s.thread_id.0,
                    s.branch,
                    s.worktree,
                    s.created_at,
                    s.files
                ],
            )
            .map(drop)
            .map_err(internal)
    }

    pub fn set_stash(
        &mut self,
        id: &str,
        state: StashState,
        conflicts: &[String],
    ) -> Result<(), ProtoError> {
        let conflicts = serde_json::to_string(conflicts).map_err(internal)?;
        self.db
            .execute(
                "UPDATE stashes SET state = ?2, conflicts = ?3 WHERE id = ?1",
                params![id, state as i64, conflicts],
            )
            .map_err(internal)?;
        if state != StashState::Kept {
            return Ok(());
        }
        let project =
            self.db
                .query_row("SELECT project_id FROM stashes WHERE id = ?1", [id], |r| {
                    Ok(ProjectId(r.get(0)?))
                });
        self.tell_stashes(&project.map_err(internal)?)
    }

    pub fn delete_stash(&mut self, project_id: &ProjectId, id: &str) -> Result<(), ProtoError> {
        self.db
            .execute("DELETE FROM stashes WHERE id = ?1", [id])
            .map_err(internal)?;
        self.tell_stashes(project_id)
    }

    pub fn tell_stashes(&mut self, project_id: &ProjectId) -> Result<(), ProtoError> {
        let stashes = self.stashes(project_id)?;
        self.mutate(|tx, events| {
            let project_id = project_id.clone();
            let ev = Event::StashesChanged {
                project_id,
                stashes,
            };
            append(tx, events, ev)
        })
    }

    /// The merge with conflicts in the checkout of this thread.
    pub fn merge_in(&self, thread_id: &ThreadId) -> Result<Option<Merging>, ProtoError> {
        let t = self.ctx(thread_id)?.thread;
        let all = merges_of(&self.db).map_err(internal)?;
        Ok(all.into_iter().find(|m| m.open.is_in(&t)))
    }

    pub fn merges(&self) -> Result<Vec<Merging>, ProtoError> {
        merges_of(&self.db).map_err(internal)
    }

    /// Refused while conflicts are being solved in this checkout: its files are then not what a
    /// commit, a rewind or another merge takes them for.
    pub fn no_merge(&self, thread_id: &ThreadId) -> Result<(), ProtoError> {
        match self.merge_in(thread_id)? {
            Some(m) if m.phase != Phase::Found && !m.open.committed => Err(bad(
                "conflicts are being solved here; finish or undo that first",
            )),
            _ => Ok(()),
        }
    }

    /// Record a merge, instead of the one its checkout had.
    pub fn put_merge(&mut self, m: &Merging) -> Result<(), ProtoError> {
        let json = serde_json::to_string(m).map_err(internal)?;
        let (project, worktree) = (&m.open.project_id, &m.open.worktree);
        self.mutate(|tx, events| {
            tx.execute(
                "DELETE FROM merges WHERE project_id = ?1 AND worktree IS ?2",
                params![project.0, worktree],
            )
            .map_err(internal)?;
            tx.execute(
                "INSERT INTO merges(id, project_id, worktree, json) VALUES (?1, ?2, ?3, ?4)",
                params![m.id, project.0, worktree, json],
            )
            .map_err(internal)?;
            tell_merges(tx, events, project)
        })
    }

    /// `new` instead of `old`, unless that has changed meanwhile.
    pub fn update_merge(&mut self, old: &Merging, new: &Merging) -> Result<(), ProtoError> {
        let json = |m| serde_json::to_string(m).map_err(internal);
        let (was, now) = (json(old)?, json(new)?);
        self.mutate(|tx, events| {
            let set = "UPDATE merges SET json = ?3 WHERE id = ?1 AND json = ?2";
            let n = tx.execute(set, [&old.id, &was, &now]).map_err(internal)?;
            match n {
                0 => Ok(()),
                _ => tell_merges(tx, events, &old.open.project_id),
            }
        })
    }

    pub fn drop_merge(&mut self, m: &Merging) -> Result<(), ProtoError> {
        self.mutate(|tx, events| {
            tx.execute("DELETE FROM merges WHERE id = ?1", [&m.id])
                .map_err(internal)?;
            tell_merges(tx, events, &m.open.project_id)
        })
    }

    /// Every rebase whose old commits are kept, oldest first.
    pub fn rebases(&self) -> Result<Vec<Done>, ProtoError> {
        rebases_of(&self.db).map_err(internal)
    }

    /// Record a rebase, or how it stands now. It is the last one of its branch if it is live.
    pub fn put_rebase(&mut self, d: &Done) -> Result<(), ProtoError> {
        self.mutate(|tx, events| {
            let mut all = vec![d.clone()];
            if d.live {
                let mut others = rebases_of(tx).map_err(internal)?;
                others.retain(|o| {
                    let same = o.open.project_id == d.open.project_id;
                    same && o.live && o.id != d.id && o.open.branch == d.open.branch
                });
                others.iter_mut().for_each(|o| o.live = false);
                all.extend(others);
            }
            for d in all {
                let json = serde_json::to_string(&d).map_err(internal)?;
                tx.execute(
                    "INSERT INTO rebases(id, project_id, json) VALUES (?1, ?2, ?3)
                     ON CONFLICT(id) DO UPDATE SET json = ?3",
                    params![d.id, d.open.project_id.0, json],
                )
                .map_err(internal)?;
            }
            tell_rebased(tx, events, &d.open.project_id)
        })
    }

    pub fn drop_rebase(&mut self, d: &Done) -> Result<(), ProtoError> {
        self.mutate(|tx, events| {
            tx.execute("DELETE FROM rebases WHERE id = ?1", [&d.id])
                .map_err(internal)?;
            tell_rebased(tx, events, &d.open.project_id)
        })
    }

    /// While a rebase waits for its conflicts, HEAD is on no branch. For the user it still is.
    pub fn name_branch(&self, thread_id: &ThreadId, status: &mut GitStatus) {
        if status.branch.is_none()
            && let Ok(Some(m)) = self.merge_in(thread_id)
            && m.open.started
            && m.rebase.is_some()
        {
            status.branch = Some(m.open.into);
        }
    }

    /// Whether the checkout of this thread is held for a change.
    pub fn is_held(&self, thread_id: &ThreadId) -> bool {
        let threads = self.checkout_threads(thread_id).unwrap_or_default();
        threads.iter().any(|t| self.held.contains(&t.id))
    }

    pub fn release(&mut self, thread_id: &ThreadId) {
        self.held.remove(thread_id);
    }

    /// After the work tree was restored: mark the turn and all later ones reverted, leave a note
    /// for the next prompt, and broadcast `ThreadRewound`.
    pub fn finish_rewind(
        &mut self,
        thread_id: &ThreadId,
        turn_id: &TurnId,
    ) -> Result<(), ProtoError> {
        let n = self
            .turn_commits(thread_id)?
            .iter()
            .position(|t| t.0 == *turn_id)
            .ok_or_else(|| not_found("turn"))?
            + 1;
        self.mutate(|tx, events| {
            tx.execute(
                "UPDATE turns SET reverted = 1 WHERE thread_id = ?1
                 AND rowid >= (SELECT rowid FROM turns WHERE turn_id = ?2)",
                params![thread_id.0, turn_id.0],
            )
            .map_err(internal)?;
            tx.execute(
                "UPDATE messages SET typed_gone = 1 WHERE typed_turn IN
                 (SELECT turn_id FROM turns WHERE thread_id = ?1 AND reverted = 1)",
                [&thread_id.0],
            )
            .map_err(internal)?;
            tx.execute(
                "UPDATE threads SET rewind_note = COALESCE(rewind_note || char(10), '') || ?2
                 WHERE id = ?1",
                params![thread_id.0, format!(
                    "Note: the workspace was rewound to before turn {n}; files changed after that point were reverted."
                )],
            )
            .map_err(internal)?;
            crate::resume::clear(tx, events, thread_id)?;
            record(
                tx,
                events,
                Event::ThreadRewound {
                    thread_id: thread_id.clone(),
                    turn_id: turn_id.clone(),
                },
            )
        })
    }

    /// For `devices`: the paired devices live in the same database.
    /// One step of what [`crate::search::tend`] does; `false` when nothing is left.
    pub fn tend_index(&mut self) -> Result<bool, ProtoError> {
        use crate::search::{clean_more, index_more};
        self.mutate(|tx, _| {
            index_more(tx)
                .and_then(|more| Ok(more || clean_more(tx)?))
                .map_err(internal)
        })
    }

    pub(crate) fn db(&self) -> &Connection {
        &self.db
    }

    /// Every thread there is, archived ones too.
    pub fn thread_ids(&self) -> Result<std::collections::HashSet<String>, ProtoError> {
        let mut q = self
            .db
            .prepare("SELECT id FROM threads")
            .map_err(internal)?;
        let ids = q.query_map([], |r| r.get(0)).map_err(internal)?;
        ids.collect::<Result<_, _>>().map_err(internal)
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn turn_count(&self, thread_id: &ThreadId) -> Result<usize, ProtoError> {
        self.db
            .query_row(
                "SELECT COUNT(*) FROM turns WHERE thread_id = ?1",
                [&thread_id.0],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n as usize)
            .map_err(internal)
    }

    /// Move an Idle thread without turns into a worktree (`Some`), or back to the main checkout
    /// (`None`). There it keeps its provider session, which its harness takes along at the next
    /// turn at the latest; `followed` says that it already has.
    pub fn set_workspace(
        &mut self,
        thread_id: &ThreadId,
        worktree: Option<(&str, &str)>,
        followed: bool,
    ) -> Result<Thread, ProtoError> {
        let ctx = self.ctx(thread_id)?;
        if ctx.thread.status != ThreadStatus::Idle {
            return Err(bad("a turn is in progress"));
        }
        if worktree.is_some() {
            if ctx.thread.workspace != Workspace::Main {
                return Err(bad("thread already has a worktree"));
            }
            if self.turn_count(thread_id)? > 0 {
                return Err(bad(
                    "a worktree can only be created before the thread's first turn",
                ));
            }
        }
        if worktree.is_none() {
            self.take_back_waiting(thread_id)?;
        }
        let keep = worktree.is_none() && ctx.session_id.is_some();
        let pending = match worktree {
            None if !keep => self.moved(&ctx)?,
            _ => None,
        };
        let whole = keep && ctx.thread.handoff.is_none();
        self.mutate(|tx, events| {
            if let Some(p) = &pending {
                p.write(tx, thread_id).map_err(internal)?;
            }
            let (path, branch) = worktree.unzip();
            tx.execute(
                "UPDATE threads SET workspace_path = ?2, workspace_branch = ?3, branch = ?3,
                                    switched = 0,
                                    session_id = iif(?4, session_id, NULL),
                                    timers = iif(?4, timers, NULL), session_dir = ?5
                 WHERE id = ?1",
                params![
                    thread_id.0,
                    path,
                    branch,
                    keep,
                    keep.then_some(&ctx.session_dir)
                ],
            )
            .map_err(internal)?;
            if whole {
                let now = format!("Note: this thread now works in {}.", ctx.project_path);
                let note = ctx.rewind_note.iter().cloned().chain([now]);
                let note = note.collect::<Vec<_>>().join("\n");
                tx.execute(
                    "UPDATE threads SET rewind_note = ?2 WHERE id = ?1",
                    params![thread_id.0, note],
                )
                .map_err(internal)?;
            }
            if worktree.is_none() {
                crate::setup::clear(tx, events, thread_id)?;
                let mut text = "Worktree removed; continuing in the main checkout".to_owned();
                if whole && followed {
                    text += &format!(". {} keeps its whole session", ctx.thread.provider.agent());
                }
                let note = Event::MessageAppended {
                    thread_id: thread_id.clone(),
                    role: Role::System,
                    text,
                    message_id: None,
                };
                record(tx, events, note)?;
            }
            touch(tx, events, thread_id)?;
            thread_by_id(tx, thread_id)
        })
    }

    /// The end of a move, all at once: the threads work in the other folder from now on, and what
    /// was kept for the case that it fails goes. Each keeps its provider session, which its
    /// harness takes along at the next turn at the latest.
    pub fn arrived(&mut self, m: &Moving, a: &Arrived<'_>) -> Result<(), ProtoError> {
        let mut all = Vec::new();
        for id in &m.threads {
            let ctx = self.ctx(id)?;
            let pending = match ctx.session_id {
                None if self.turn_count(id)? > 0 => self.moved(&ctx)?,
                _ => None,
            };
            all.push((ctx, pending));
        }
        let project = &all.first().ok_or_else(|| not_found("thread"))?.0;
        let project_id = project.thread.project_id.clone();
        self.mutate(|tx, events| {
            for (ctx, pending) in &all {
                let id = &ctx.thread.id;
                if let Some(p) = pending {
                    p.write(tx, id).map_err(internal)?;
                }
                let dir = ctx.session_id.is_some().then_some(&ctx.session_dir);
                tx.execute(
                    "UPDATE threads SET workspace_path = ?2,
                            workspace_branch = iif(?2 IS NULL, NULL, ?3), branch = ?3,
                            switched = 0, session_dir = ?4,
                            base_branch = COALESCE(?5, base_branch),
                            base_for = iif(?5 IS NULL, base_for, ?3)
                     WHERE id = ?1",
                    params![id.0, a.worktree, a.branch, dir, a.base],
                )
                .map_err(internal)?;
                add_note(tx, id, &a.agents).map_err(internal)?;
                if a.worktree.is_none() {
                    // What waited for the worktree goes now.
                    crate::setup::clear(tx, events, id)?;
                }
                // What is undone after a merge must be what was done after it.
                if let Some((old, new)) = a.merged {
                    tx.execute(
                        "INSERT INTO moves(thread_id, old, new, turn, switched)
                         SELECT ?1, ?2, ?3, MAX(rowid), 1 FROM turns WHERE thread_id = ?1
                         HAVING MAX(rowid) IS NOT NULL",
                        params![id.0, old, new],
                    )
                    .map_err(internal)?;
                }
                // Its stashes move with it, and a worktree that goes leaves none behind.
                tx.execute(
                    "UPDATE stashes SET worktree = ?2
                     WHERE worktree IS ?3 AND (thread_id = ?1 OR ?2 IS NULL)",
                    params![id.0, a.worktree, m.from()],
                )
                .map_err(internal)?;
            }
            if let Some(id) = a.stash {
                tx.execute("DELETE FROM stashes WHERE id = ?1", [id])
                    .map_err(internal)?;
            }
            put_moving(tx, m, a.leaves.as_ref()).map_err(internal)?;
            let note = Event::MessageAppended {
                thread_id: all[0].0.thread.id.clone(),
                role: Role::System,
                text: a.line.clone(),
                message_id: None,
            };
            record(tx, events, note)?;
            for (ctx, _) in &all {
                touch(tx, events, &ctx.thread.id)?;
            }
            Ok(())
        })?;
        self.tell_stashes(&project_id)
    }

    pub fn moving(&self) -> Result<Vec<Moving>, ProtoError> {
        let all: Vec<String> = self
            .db
            .prepare("SELECT json FROM moving ORDER BY rowid")
            .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect())
            .map_err(internal)?;
        let read = |json: &String| {
            let read = serde_json::from_str(json);
            read.map_err(|e| eprintln!("a move cannot be read: {e}"))
                .ok()
        };
        Ok(all.iter().filter_map(read).collect())
    }

    /// Record how far a move is, or with `None` that nothing is left to do about it.
    pub fn put_moving(&self, m: &Moving, now: Option<&Moving>) -> Result<(), ProtoError> {
        put_moving(&self.db, m, now).map_err(internal)
    }

    /// A stash that was taken in a worktree comes back in the local checkout, on `branch`.
    pub fn rehome_stash(&self, id: &str, branch: &str) -> Result<(), ProtoError> {
        self.db
            .execute(
                "UPDATE stashes SET worktree = NULL, branch = ?2, state = ?3 WHERE id = ?1",
                params![id, branch, StashState::BringingBack as i64],
            )
            .map(drop)
            .map_err(internal)
    }

    /// Record the thread's current branch; broadcasts `ThreadUpdated` only on a change. Not a
    /// change to the thread itself: this runs when it is opened, which must not move it up the
    /// list.
    pub fn set_branch(
        &mut self,
        thread_id: &ThreadId,
        branch: Option<&str>,
    ) -> Result<(), ProtoError> {
        let current = self.ctx(thread_id)?.thread.branch;
        if current.as_deref() == branch {
            return Ok(());
        }
        self.mutate(|tx, events| {
            tx.execute(
                "UPDATE threads SET branch = ?2 WHERE id = ?1",
                params![thread_id.0, branch],
            )
            .map_err(internal)?;
            let thread = thread_by_id(tx, thread_id)?;
            append(tx, events, Event::ThreadUpdated(thread))
        })
    }

    pub fn record_git_status(&mut self, thread_id: &ThreadId, status: GitStatus) {
        let ev = Event::GitStatusChanged {
            thread_id: thread_id.clone(),
            status,
        };
        if let Err(e) = self.emit(thread_id, None, vec![ev]) {
            eprintln!("git: failed to record status: {}", e.message);
        }
    }

    /// Store the thread's pull request and broadcast `PullRequestCreated` then `ThreadUpdated`.
    pub fn set_pr(
        &mut self,
        thread_id: &ThreadId,
        url: &str,
        number: Option<u64>,
        title: &str,
    ) -> Result<(), ProtoError> {
        self.mutate(|tx, events| {
            tx.execute(
                "UPDATE threads SET pr_url = ?2, pr_number = ?3, pr_state = 0, pr_title = ?4,
                 pr_checks = NULL, pr_tidy = NULL
                 WHERE id = ?1",
                params![thread_id.0, url, number.map(|n| n as i64), title],
            )
            .map_err(internal)?;
            let ev = Event::PullRequestCreated {
                thread_id: thread_id.clone(),
                url: url.to_owned(),
                number,
            };
            append(tx, events, ev)?;
            touch(tx, events, thread_id)
        })
    }

    /// Store a polled pull request's title, state and checks; when the state or the checks
    /// changed, broadcast `ThreadUpdated`.
    pub fn set_pr_state(
        &mut self,
        thread_id: &ThreadId,
        state: PrState,
        title: &str,
        checks: Option<CheckCounts>,
    ) -> Result<(), ProtoError> {
        self.db
            .execute(
                "UPDATE threads SET pr_title = ?2 WHERE id = ?1 AND pr_title != ?2 AND ?2 != ''",
                params![thread_id.0, title],
            )
            .map_err(internal)?;
        let Some(pr) = self.ctx(thread_id)?.thread.pr else {
            return Ok(());
        };
        if (pr.state, pr.checks) == (state, checks) {
            return Ok(());
        }
        let n = match state {
            PrState::Open => 0,
            PrState::Merged => 1,
            PrState::Closed => 2,
        };
        self.mutate(|tx, events| {
            let json = checks.map(|c| serde_json::to_string(&c)).transpose();
            tx.execute(
                "UPDATE threads SET pr_state = ?2, pr_checks = ?3 WHERE id = ?1",
                params![thread_id.0, n, json.map_err(internal)?],
            )
            .map_err(internal)?;
            if pr.state != state {
                return touch(tx, events, thread_id);
            }
            // A check that ends is no news of the thread: it keeps its place in the lists.
            let thread = thread_by_id(tx, thread_id)?;
            append(tx, events, Event::ThreadUpdated(thread))
        })
    }

    /// What to tidy up once the host has merged the thread's pull request.
    pub fn set_tidy(&self, thread_id: &ThreadId, tidy: Option<&Tidy>) -> Result<(), ProtoError> {
        let json = tidy.map(|h| serde_json::to_string(&h)).transpose();
        self.db
            .execute(
                "UPDATE threads SET pr_tidy = ?2 WHERE id = ?1",
                params![thread_id.0, json.map_err(internal)?],
            )
            .map_err(internal)?;
        Ok(())
    }

    /// The same, for the one that does it now.
    pub fn take_tidy(&self, thread_id: &ThreadId) -> Result<Option<MergeHow>, ProtoError> {
        let tidy = self.tidy_of(thread_id);
        if tidy.is_some() {
            self.set_tidy(thread_id, None)?;
        }
        Ok(tidy.map(|t| t.how))
    }

    pub fn tidy_of(&self, thread_id: &ThreadId) -> Option<Tidy> {
        let sql = "SELECT pr_tidy FROM threads WHERE id = ?1";
        let json: Option<String> = (self.db)
            .query_row(sql, [&thread_id.0], |r| r.get(0))
            .ok()?;
        serde_json::from_str(&json?).ok()
    }

    /// Whether `session_id` is a thread's own conversation, also one it left for another harness
    /// (`handoff::Old`) and finds again when it goes back.
    pub fn is_session(&self, session_id: &str) -> Result<bool> {
        let sql = "SELECT EXISTS(SELECT 1 FROM threads
                                 WHERE session_id = ?1 OR instr(handoff, ?1) > 0)";
        Ok(self.db.query_row(sql, [session_id], |r| r.get(0))?)
    }

    /// The thread's session is `session_id`, open in the folder `dir`.
    pub fn set_session_id(
        &mut self,
        thread_id: &ThreadId,
        session_id: &str,
        dir: &str,
    ) -> Result<()> {
        // Listing its agents or models can start a session before any prompt does.
        if let Ok(ctx) = self.ctx(thread_id)
            && ctx.session_id.is_none()
            && let Err(e) = self.no_session(&ctx)
        {
            eprintln!("handoff: {}", e.message);
        }
        self.db.execute(
            "UPDATE threads SET session_id = ?2, session_dir = ?3 WHERE id = ?1",
            params![thread_id.0, session_id, dir],
        )?;
        Ok(())
    }

    /// The thread's agent set itself the timer `id`, which goes off for the last time at `last`
    /// (Unix ms), or took it back (`None`). Kept with the thread: Claude brings its timers back
    /// with the conversation, without a word.
    pub fn set_timer(&self, thread_id: &ThreadId, id: &str, last: Option<i64>) -> Result<()> {
        // In a JSON merge patch, null removes the key.
        self.db.execute(
            "UPDATE threads SET timers = json_patch(COALESCE(timers, '{}'), json_object(?2, ?3))
             WHERE id = ?1",
            params![thread_id.0, id, last],
        )?;
        Ok(())
    }

    /// The timers the thread's agent has set itself (`set_timer`).
    pub fn timers(&self, thread_id: &ThreadId) -> Vec<(String, i64)> {
        let read = || -> rusqlite::Result<Vec<(String, i64)>> {
            let mut stmt = self.db.prepare(
                "SELECT j.key, j.value FROM threads t, json_each(t.timers) j WHERE t.id = ?1",
            )?;
            let rows = stmt.query_map([&thread_id.0], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect()
        };
        read().unwrap_or_else(|e| {
            eprintln!("reading a thread's timers: {e}");
            Vec::new()
        })
    }

    // ---- agent tools and automations ----------------------------------------------------

    pub fn set_mcp_launch(&mut self, launch: crate::mcp::Launch) {
        self.mcp = Some(launch);
    }

    /// The Bunshn MCP server to give `thread`'s agent, or `None` when its access is `Off`.
    pub fn mcp_server(&mut self, thread: &Thread) -> Option<crate::mcp::Spec> {
        let launch = self.mcp.clone()?;
        if self.access(thread) == AgentAccess::Off {
            return None;
        }
        // Kept in `config` as `mcp:<token>` -> thread, so a shim that reconnects after a server
        // restart is still recognised.
        let saved: Option<String> = self
            .db
            .query_row(
                "SELECT substr(key, 5) FROM config WHERE key LIKE 'mcp:%' AND value = ?1",
                [&thread.id.0],
                |r| r.get(0),
            )
            .optional()
            .ok()?;
        let token = match saved {
            Some(tok) => tok,
            None => {
                let tok = format!("{}.{}", thread.id.0, uuid::Uuid::new_v4().simple());
                self.db
                    .execute(
                        "INSERT INTO config(key, value) VALUES (?1, ?2)",
                        params![format!("mcp:{tok}"), thread.id.0],
                    )
                    .ok()?;
                tok
            }
        };
        Some(launch.spec(&self.data_dir, token))
    }

    /// The MCP servers whose tools come with Bunshn's.
    pub fn shared_servers(&self) -> Vec<String> {
        let mcp = self.mcp.as_ref();
        mcp.map_or_else(Vec::new, |m| crate::shared::names(&m.defs))
    }

    /// The keys of shared tools and of scripts, which no agent may see.
    pub fn shared_secrets(&self) -> Vec<String> {
        let mcp = self.mcp.as_ref();
        let mut all = mcp.map_or_else(Vec::new, |m| crate::shared::secrets(&m.defs));
        all.extend(self.script_secrets());
        all
    }

    pub fn mcp_thread(&self, token: &str) -> Option<ThreadId> {
        self.db
            .query_row(
                "SELECT value FROM config WHERE key = ?1",
                [format!("mcp:{token}")],
                |r| r.get(0),
            )
            .ok()
            .map(ThreadId)
    }

    fn set_thread_flag(
        &mut self,
        thread_id: &ThreadId,
        sql: &str,
        value: Option<i64>,
    ) -> Result<Response, ProtoError> {
        self.mutate(|tx, events| {
            let changed = tx
                .execute(sql, params![thread_id.0, value])
                .map_err(internal)?;
            if changed == 0 {
                return Err(not_found("thread"));
            }
            touch(tx, events, thread_id)?;
            Ok(Response::Ok)
        })
    }

    /// Every thread, oldest first.
    pub fn threads(&self) -> Result<Vec<Thread>, ProtoError> {
        self.db
            .prepare(&format!(
                "SELECT {THREAD_COLS} FROM threads ORDER BY created_at, id"
            ))
            .and_then(|mut s| s.query_map([], thread_row)?.collect())
            .map_err(internal)
    }

    /// The thread's access level, with the default for its kind filled in.
    pub fn access(&self, thread: &Thread) -> AgentAccess {
        thread.agent_access.unwrap_or_else(|| {
            let is_default = self.is_default(&thread.id).unwrap_or_default();
            if is_default && thread.projectless() {
                // The orchestrator manages every project.
                AgentAccess::All
            } else {
                AgentAccess::default_for(is_default)
            }
        })
    }

    /// The orchestrator thread, created (with its hidden project, working in
    /// `<data>/orchestrator`) on first ask.
    pub fn orchestrator(&mut self) -> Result<Thread, ProtoError> {
        let existing: Option<String> = self
            .db
            .query_row(
                "SELECT default_thread_id FROM projects WHERE id = ?1",
                [ORCHESTRATOR_PROJECT],
                |r| r.get(0),
            )
            .optional()
            .map_err(internal)?
            .flatten();
        if let Some(id) = existing {
            return Ok(self.ctx(&ThreadId(id))?.thread);
        }
        let dir = self.data_dir.join("orchestrator");
        std::fs::create_dir_all(&dir).map_err(internal)?;
        let path = dir.to_string_lossy().into_owned();
        self.mutate(|tx, events| {
            // Not announced: the project is never listed.
            tx.execute(
                "INSERT INTO projects(id, path, name, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![ORCHESTRATOR_PROJECT, path, "Orchestrator", now_ms()],
            )
            .map_err(internal)?;
            let thread = insert_thread(
                tx,
                events,
                ProjectId(ORCHESTRATOR_PROJECT.to_owned()),
                "Orchestrator".to_owned(),
                Provider::ClaudeCode,
                None,
                PermissionMode::Default,
            )?;
            tx.execute(
                "UPDATE projects SET default_thread_id = ?2 WHERE id = ?1",
                params![ORCHESTRATOR_PROJECT, thread.id.0],
            )
            .map_err(internal)?;
            Ok(thread)
        })
    }

    /// Archive a thread with what is settled along with it, or restore it with everything below it:
    /// the fork of a main thread is a main thread itself and stays. A restored thread that is settled
    /// waits its days again, or `auto_archive` would take it back at once.
    fn archive_thread(
        &mut self,
        thread_id: &ThreadId,
        archived: bool,
    ) -> Result<Response, ProtoError> {
        let thread = self.ctx(thread_id)?.thread;
        if archived && self.is_default(thread_id)? {
            return Err(bad("a project's default thread cannot be archived"));
        }
        let ids = match archived {
            true => self.settles_with(&thread.id)?,
            false => self.subtree(&thread.id)?,
        };
        if archived {
            let mut aside = false;
            let threads = self.threads()?;
            // A question that waits is declined with it.
            let busy = |t: &&Thread| ids.contains(&t.id.0) && !self.free(t);
            for t in threads.iter().filter(busy) {
                // Up to the thread itself, which may be in a side chat.
                aside = crate::limits::upward(&threads, t)
                    .take_while(|x| x.id != thread.id)
                    .any(|x| x.origin == Some(ThreadOrigin::Side));
                if !aside {
                    return Err(bad(
                        "stop the thread (and its sub-threads) before archiving",
                    ));
                }
            }
            if aside {
                return Err(bad(
                    "a side chat of the user is running on this thread: archive it when that is over, or the user stops it",
                ));
            }
        }
        self.mutate(|tx, events| {
            for id in ids {
                let id = ThreadId(id);
                if archived {
                    crate::questions::refuse(tx, events, &id)?;
                }
                tx.execute(
                    "UPDATE threads SET archived = ?2,
                     settled_at = iif(?2 OR settled_at IS NULL, settled_at, ?3) WHERE id = ?1",
                    params![id.0, i64::from(archived), now_ms()],
                )
                .map_err(internal)?;
                append(tx, events, Event::ThreadUpdated(thread_by_id(tx, &id)?))?;
                if archived {
                    crate::goal::stays(tx, &id)?;
                    crate::resume::clear(tx, events, &id)?;
                }
            }
            Ok(Response::Ok)
        })
    }

    /// A thread and all its descendants.
    pub(crate) fn subtree(&self, id: &ThreadId) -> Result<Vec<String>, ProtoError> {
        self.db
            .prepare(
                "WITH RECURSIVE tree(id) AS (
                    SELECT ?1 UNION SELECT t.id FROM threads t JOIN tree ON t.parent_id = tree.id)
                 SELECT id FROM tree",
            )
            .and_then(|mut s| s.query_map([&id.0], |r| r.get(0))?.collect())
            .map_err(internal)
    }

    /// Check that a thread and its subtree may be deleted, and hold them (no turn starts) until
    /// [`Self::delete_rows`] or [`Self::release_doomed`].
    pub fn doom_thread(&mut self, id: &ThreadId) -> Result<Doomed, ProtoError> {
        self.ctx(id)?;
        self.doom("SELECT ?1, 0", &id.0, None)
    }

    /// As [`Self::doom_thread`], for every thread of a project and the project itself.
    pub fn doom_project(&mut self, id: &ProjectId) -> Result<Doomed, ProtoError> {
        if id.0 == ORCHESTRATOR_PROJECT {
            return Err(bad("the orchestrator's project cannot be removed"));
        }
        let project = self
            .projects()?
            .into_iter()
            // "No project" stays.
            .find(|p| p.id == *id && p.main_thread().is_some())
            .ok_or_else(|| not_found("project"))?;
        self.doom(
            "SELECT id, 0 FROM threads WHERE project_id = ?1",
            &id.0,
            Some(project),
        )
    }

    fn doom(
        &mut self,
        roots: &str,
        key: &str,
        project: Option<Project>,
    ) -> Result<Doomed, ProtoError> {
        // Deepest first, so `ThreadDeleted` never leaves a child without its parent.
        let ids: Vec<ThreadId> = self
            .db
            .prepare(&format!(
                "WITH RECURSIVE tree(id, d) AS (
                    {roots} UNION SELECT t.id, tree.d + 1 FROM threads t
                    JOIN tree ON t.parent_id = tree.id)
                 SELECT id FROM tree GROUP BY id ORDER BY MAX(d) DESC"
            ))
            .and_then(|mut s| s.query_map([key], |r| Ok(ThreadId(r.get(0)?)))?.collect())
            .map_err(internal)?;
        let mut doomed = Doomed {
            checkpoints: Vec::new(),
            worktrees: Vec::new(),
            folders: Vec::new(),
            stashes: self.stashes_of_threads(&ids)?,
            ids,
            project,
        };
        let threads = self.threads()?;
        for id in &doomed.ids {
            let ctx = self.ctx(id)?;
            let t = &ctx.thread;
            if doomed.project.is_none() && self.is_default(id)? {
                return Err(bad(
                    "a project's default thread and the orchestrator cannot be deleted",
                ));
            }
            if !self.free(t) {
                return Err(bad("stop the thread (and its sub-threads) before deleting"));
            }
            doomed
                .checkpoints
                .push((t.project_id.0.clone(), t.id.0.clone()));
            // Children share their parent's worktree or folder; one used outside the subtree stays.
            let shared = threads
                .iter()
                .any(|o| !doomed.ids.contains(&o.id) && o.workspace == t.workspace);
            match &t.workspace {
                Workspace::Worktree { path, branch }
                    if !shared && !doomed.worktrees.iter().any(|w| &w.1 == path) =>
                {
                    let branch = match self.switched(&t.id)? {
                        true => String::new(),
                        false => branch.clone(),
                    };
                    doomed
                        .worktrees
                        .push((ctx.project_path.clone(), path.clone(), branch));
                }
                Workspace::Folder { path } if !shared && !doomed.folders.contains(path) => {
                    doomed.folders.push(path.clone());
                }
                _ => {}
            }
        }
        let project_held = doomed
            .project
            .as_ref()
            .is_some_and(|p| self.held_projects.contains(&p.id));
        if project_held || doomed.ids.iter().any(|id| self.held.contains(id)) {
            return Err(bad("the checkout is already being changed"));
        }
        self.held.extend(doomed.ids.iter().cloned());
        if let Some(p) = &doomed.project {
            self.held_projects.insert(p.id.clone());
        }
        Ok(doomed)
    }

    /// The threads of the projects whose threads are doomed, those included.
    pub fn beside(&self, doomed: &Doomed) -> Vec<ThreadId> {
        let threads = self.threads().unwrap_or_default();
        let projects: HashSet<_> = (threads.iter().filter(|t| doomed.ids.contains(&t.id)))
            .map(|t| &t.project_id)
            .collect();
        (threads.iter())
            .filter(|t| projects.contains(&t.project_id))
            .map(|t| t.id.clone())
            .collect()
    }

    pub fn release_doomed(&mut self, doomed: &Doomed) {
        for id in &doomed.ids {
            self.held.remove(id);
        }
        if let Some(p) = &doomed.project {
            self.held_projects.remove(&p.id);
        }
    }

    /// Delete the rows of doomed threads (and their project) in one transaction, then release
    /// them.
    pub fn delete_rows(&mut self, doomed: &Doomed) -> Result<(), ProtoError> {
        use bunshn_protocol::AutomationTarget;
        let automations: Vec<String> = self
            .automations()?
            .into_iter()
            .filter(|a| {
                doomed
                    .project
                    .as_ref()
                    .is_some_and(|p| a.project_id == p.id)
                    || matches!(&a.target,
                        AutomationTarget::Thread(t) | AutomationTarget::NewChild(t)
                            if doomed.ids.contains(t))
            })
            .map(|a| a.id)
            .collect();
        // What a sub-thread brought in from the web stays with the thread that it reported to.
        let threads = self.threads()?;
        for t in threads.iter().filter(|t| !doomed.ids.contains(&t.id)) {
            let above =
                |d: &&Thread| doomed.ids.contains(&d.id) && d.parent_id.as_ref() == Some(&t.id);
            if threads.iter().any(|d| above(&d)) && crate::lookup::used_web(self, &threads, t) {
                self.mark_web(&t.id)?;
            }
        }
        let runs = self.run_defaults()?;
        let allowed = self.allowed_lines()?.len();
        let res = self.mutate(|tx, events| {
            crate::notes::deleted(tx, &doomed.ids, doomed.project.as_ref().map(|p| &p.id))
                .map_err(internal)?;
            for id in &doomed.ids {
                for table in [
                    "messages",
                    "tool_calls",
                    "approvals",
                    "plans",
                    "turns",
                    "waits",
                    "spans",
                    "prompt_queue",
                    "auto_turns",
                    "queue_hold",
                    "limit_stops",
                    "setups",
                    "goals",
                    "goal_armed",
                    "unsent",
                    "scratch",
                    "handoffs",
                    "fork_base",
                    "open_questions",
                    "answered",
                    "moves",
                    "stashes",
                    "thread_extra",
                    "judged",
                    "helpers",
                    "helper_steps",
                    "helper_runs",
                    "script_answers",
                ] {
                    tx.execute(
                        &format!("DELETE FROM {table} WHERE thread_id = ?1"),
                        [&id.0],
                    )
                    .map_err(internal)?;
                }
                tx.execute(
                    "DELETE FROM config WHERE (key LIKE 'mcp:%' AND value = ?1)
                     OR key = 'codex_told:' || ?1",
                    [&id.0],
                )
                .map_err(internal)?;
                tx.execute("DELETE FROM allowed WHERE of = ?1", [&id.0])
                    .map_err(internal)?;
                tx.execute("DELETE FROM threads WHERE id = ?1", [&id.0])
                    .map_err(internal)?;
                append(
                    tx,
                    events,
                    Event::ThreadDeleted {
                        thread_id: id.clone(),
                    },
                )?;
            }
            for id in automations.iter().cloned() {
                tx.execute("DELETE FROM automations WHERE id = ?1", [&id])
                    .map_err(internal)?;
                append(tx, events, Event::AutomationDeleted { id })?;
            }
            if let Some(p) = &doomed.project {
                // Also any automation too old to read.
                tx.execute("DELETE FROM automations WHERE project_id = ?1", [&p.id.0])
                    .map_err(internal)?;
                tx.execute("DELETE FROM projects WHERE id = ?1", [&p.id.0])
                    .map_err(internal)?;
                tx.execute("DELETE FROM actions_trust WHERE project_id = ?1", [&p.id.0])
                    .map_err(internal)?;
                tx.execute("DELETE FROM skills_trust WHERE project_id = ?1", [&p.id.0])
                    .map_err(internal)?;
                tx.execute("DELETE FROM project_trust WHERE project_id = ?1", [&p.id.0])
                    .map_err(internal)?;
                tx.execute("DELETE FROM project_runs WHERE project_id = ?1", [&p.id.0])
                    .map_err(internal)?;
                tx.execute("DELETE FROM project_links WHERE project_id = ?1", [&p.id.0])
                    .map_err(internal)?;
                tx.execute("DELETE FROM allowed WHERE of = ?1", [&p.id.0])
                    .map_err(internal)?;
                let new = box_key(&MessageTo::New(p.id.clone()))?;
                tx.execute("DELETE FROM unsent WHERE box = ?1", [new])
                    .map_err(internal)?;
                append(
                    tx,
                    events,
                    Event::ProjectRemoved {
                        project_id: p.id.clone(),
                    },
                )?;
            }
            // The log has their texts too. An event about one of these starts with its id
            // (postcard: the variant, the length, the id).
            let gone: Vec<&String> = (doomed.ids.iter().map(|t| &t.0))
                .chain(doomed.project.iter().map(|p| &p.id.0))
                .chain(&automations)
                .collect();
            let first_new = events.first().map_or(0, |(seq, _)| *seq as i64);
            tx.execute(
                "DELETE FROM events WHERE seq < ?1 AND substr(payload, 3, 36) IN
                    (SELECT CAST(value AS BLOB) FROM json_each(?2))",
                params![first_new, serde_json::json!(gone).to_string()],
            )
            .map_err(internal)?;
            Ok(())
        });
        self.tell_runs(&runs);
        if self.allowed_lines()?.len() < allowed {
            self.kept(EphemeralEvent::AllowedChanged);
        }
        self.release_doomed(doomed);
        res
    }

    /// The thread belongs to no project: it is in "No project", or one of the orchestrator's.
    pub fn no_project(&self, thread: &Thread) -> Result<bool, ProtoError> {
        let none = "SELECT 1 FROM projects WHERE id = ?1 AND default_thread_id = ''";
        let found = self
            .db
            .query_row(none, [&thread.project_id.0], |_| Ok(()))
            .optional()
            .map_err(internal)?;
        Ok(thread.projectless() || found.is_some())
    }

    fn is_default(&self, thread_id: &ThreadId) -> Result<bool, ProtoError> {
        self.db
            .query_row(
                "SELECT 1 FROM projects WHERE default_thread_id = ?1",
                [&thread_id.0],
                |_| Ok(()),
            )
            .optional()
            .map(|r| r.is_some())
            .map_err(internal)
    }

    /// The thread is the main thread of a project in one-main-thread mode.
    pub fn single_main(&self, thread_id: &ThreadId) -> bool {
        self.db
            .query_row(
                "SELECT 1 FROM projects WHERE default_thread_id = ?1 AND single_thread = 1",
                [&thread_id.0],
                |_| Ok(()),
            )
            .optional()
            .is_ok_and(|r| r.is_some())
    }

    /// The user has seen what the thread's agent did.
    fn mark_read(&mut self, thread_id: &ThreadId) -> Result<Response, ProtoError> {
        self.thread_exists(thread_id)?;
        self.mutate(|tx, events| {
            let changed = tx
                .execute(
                    "UPDATE threads SET unread_at = NULL WHERE id = ?1 AND unread_at IS NOT NULL",
                    [&thread_id.0],
                )
                .map_err(internal)?;
            if changed > 0 {
                let read = Event::ThreadUpdated(thread_by_id(tx, thread_id)?);
                append(tx, events, read)?;
            }
            Ok(Response::Ok)
        })
    }

    /// Pin or unpin a thread. Pinning again keeps the first pin time, and so its place.
    fn pin_thread(&mut self, thread_id: &ThreadId, pinned: bool) -> Result<Response, ProtoError> {
        self.thread_exists(thread_id)?;
        let at = pinned.then(now_ms);
        self.mutate(|tx, events| {
            let changed = tx
                .execute(
                    "UPDATE threads SET pinned_at = ?2 WHERE id = ?1
                     AND (pinned_at IS NULL) != (?2 IS NULL)",
                    params![thread_id.0, at],
                )
                .map_err(internal)?;
            if changed > 0 {
                append(
                    tx,
                    events,
                    Event::ThreadUpdated(thread_by_id(tx, thread_id)?),
                )?;
            }
            Ok(Response::Ok)
        })
    }

    fn rename_project(
        &mut self,
        project_id: &ProjectId,
        name: &str,
    ) -> Result<Response, ProtoError> {
        let name = project_name(name)?;
        let mut project = self
            .projects()?
            .into_iter()
            .find(|p| p.id == *project_id && p.main_thread().is_some())
            .ok_or_else(|| not_found("project"))?;
        let old = std::mem::replace(&mut project.name, name.clone());
        let main = project.default_thread_id.clone();
        self.mutate(|tx, events| {
            tx.execute(
                "UPDATE projects SET name = ?2 WHERE id = ?1",
                params![project_id.0, name],
            )
            .map_err(internal)?;
            append(tx, events, Event::ProjectUpdated(project))?;
            let titled = tx
                .execute(
                    "UPDATE threads SET title = ?2 WHERE id = ?1 AND title = ?3",
                    params![main.0, name, old],
                )
                .map_err(internal)?;
            if titled > 0 {
                append(tx, events, Event::ThreadUpdated(thread_by_id(tx, &main)?))?;
            }
            Ok(Response::Ok)
        })
    }

    fn set_steering(&mut self, project_id: &ProjectId, text: &str) -> Result<Response, ProtoError> {
        let text = text.trim();
        if text.chars().count() > MAX_STEERING {
            return Err(bad(format!(
                "steering is longer than {MAX_STEERING} characters"
            )));
        }
        let project = self
            .projects()?
            .into_iter()
            .find(|p| p.id == *project_id && p.main_thread().is_some())
            .ok_or_else(|| not_found("project"))?;
        self.mutate(|tx, events| {
            tx.execute(
                "UPDATE projects SET steering = ?2 WHERE id = ?1",
                params![project_id.0, text],
            )
            .map_err(internal)?;
            let updated = Project {
                steering: text.to_owned(),
                ..project
            };
            append(tx, events, Event::ProjectUpdated(updated))?;
            Ok(Response::Ok)
        })
    }

    fn set_actions(
        &mut self,
        project_id: &ProjectId,
        actions: Vec<ProjectAction>,
    ) -> Result<Response, ProtoError> {
        let actions = crate::actions::checked(actions).map_err(bad)?;
        let project = self
            .projects()?
            .into_iter()
            .find(|p| p.id == *project_id && p.main_thread().is_some())
            .ok_or_else(|| not_found("project"))?;
        let json = serde_json::to_string(&actions).map_err(internal)?;
        self.mutate(|tx, events| {
            tx.execute(
                "UPDATE projects SET actions = ?2 WHERE id = ?1",
                params![project_id.0, json],
            )
            .map_err(internal)?;
            let updated = Project { actions, ..project };
            append(tx, events, Event::ProjectUpdated(updated))?;
            Ok(Response::Ok)
        })
    }

    fn set_setup(
        &mut self,
        project_id: &ProjectId,
        setup: ProjectSetup,
    ) -> Result<Response, ProtoError> {
        let setup = crate::setup::checked(setup).map_err(bad)?;
        let project = self
            .projects()?
            .into_iter()
            .find(|p| p.id == *project_id && p.main_thread().is_some())
            .ok_or_else(|| not_found("project"))?;
        let json = serde_json::to_string(&setup).map_err(internal)?;
        self.mutate(|tx, events| {
            tx.execute(
                "UPDATE projects SET setup = ?2 WHERE id = ?1",
                params![project_id.0, json],
            )
            .map_err(internal)?;
            let updated = Project { setup, ..project };
            append(tx, events, Event::ProjectUpdated(updated))?;
            Ok(Response::Ok)
        })
    }

    /// The actions of the thread's project.
    pub fn actions(&self, thread_id: &ThreadId) -> Vec<ProjectAction> {
        let json: Option<String> = self
            .db
            .query_row(
                "SELECT p.actions FROM projects p JOIN threads t ON t.project_id = p.id
                 WHERE t.id = ?1",
                [&thread_id.0],
                |r| r.get(0),
            )
            .ok();
        json.and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_default()
    }

    /// The thread, if the user may start something in its workspace now.
    pub fn may_run(&self, thread_id: &ThreadId) -> Result<ThreadCtx, ProtoError> {
        let ctx = self.ctx(thread_id)?;
        if ctx.thread.archived {
            return Err(bad("this thread is archived"));
        }
        let same = |id: &ThreadId| id == thread_id || self.ctx(id).is_ok_and(|c| c.cwd == ctx.cwd);
        if self.held.iter().any(same) {
            return Err(bad("the checkout is being changed"));
        }
        Ok(ctx)
    }

    /// The action `name` that can run in the thread's folder now: the user's own, else the
    /// repository's from this one `reading` of its file, if the user trusts exactly that.
    pub fn action(
        &self,
        thread_id: &ThreadId,
        name: &str,
        reading: Option<&(ProjectId, PathBuf, crate::repo_actions::Reading)>,
    ) -> Result<(ThreadCtx, ProjectAction), ProtoError> {
        let ctx = self.may_run(thread_id)?;
        let its = |a: &ProjectAction| crate::actions::same_name(&a.name, name);
        if let Some(own) = self.actions(thread_id).into_iter().find(its) {
            return Ok((ctx, own));
        }
        let found = reading.and_then(|r| Some((r, r.2.actions().iter().find(|a| its(a))?)));
        let ((project, folder, reading), action) =
            found.ok_or_else(|| bad(format!("this project has no action {name}")))?;
        if *project != ctx.thread.project_id || *folder != Path::new(&ctx.cwd) {
            return Err(bad("the thread has just moved to another folder"));
        }
        if !self.trusts(project, &reading.hash) {
            return Err(bad(format!(
                "{} is not trusted as it is now",
                bunshn_protocol::SHARED_ACTIONS_FILE
            )));
        }
        Ok((ctx, action.clone()))
    }

    fn set_update_method(
        &mut self,
        project_id: &ProjectId,
        method: UpdateMethod,
    ) -> Result<Response, ProtoError> {
        let project = self
            .projects()?
            .into_iter()
            .find(|p| p.id == *project_id && p.main_thread().is_some())
            .ok_or_else(|| not_found("project"))?;
        self.mutate(|tx, events| {
            tx.execute(
                "UPDATE projects SET rebase = ?2 WHERE id = ?1",
                params![project_id.0, method == UpdateMethod::Rebase],
            )
            .map_err(internal)?;
            let updated = Project {
                update_method: method,
                ..project
            };
            append(tx, events, Event::ProjectUpdated(updated))?;
            Ok(Response::Ok)
        })
    }

    pub fn update_method(&self, project_id: &ProjectId) -> UpdateMethod {
        let rebase = "SELECT rebase FROM projects WHERE id = ?1";
        let rebase = self.db.query_row(rebase, [&project_id.0], |r| r.get(0));
        match rebase.unwrap_or(false) {
            true => UpdateMethod::Rebase,
            false => UpdateMethod::Merge,
        }
    }

    /// The steering of the thread's project; empty when it has none.
    pub fn steering(&self, thread_id: &ThreadId) -> String {
        self.db
            .query_row(
                "SELECT p.steering FROM projects p JOIN threads t ON t.project_id = p.id
                 WHERE t.id = ?1",
                [&thread_id.0],
                |r| r.get(0),
            )
            .unwrap_or_default()
    }

    /// The thread is the global orchestrator's own, not one it started.
    pub fn orchestrator_root(&self, thread_id: &ThreadId) -> bool {
        self.db
            .query_row(
                "SELECT 1 FROM projects WHERE id = ?1 AND default_thread_id = ?2",
                [ORCHESTRATOR_PROJECT, &thread_id.0],
                |_| Ok(()),
            )
            .is_ok()
    }

    /// Set the folders a project has beside its own, or, when it has none yet, all of them. Those
    /// it has already are kept unchecked: one that is gone must not stand in the way of the
    /// others.
    fn set_folders(
        &mut self,
        project_id: &ProjectId,
        folders: Vec<String>,
    ) -> Result<Response, ProtoError> {
        let project = self
            .projects()?
            .into_iter()
            .find(|p| p.id == *project_id && p.main_thread().is_some())
            .ok_or_else(|| not_found("project"))?;
        let real =
            |p: &str| crate::folders::canonical(Path::new(p)).unwrap_or_else(|_| PathBuf::from(p));
        let mut taken: Vec<PathBuf> = project.folder().map(real).into_iter().collect();
        let mut kept = Vec::new();
        for f in folders {
            let path = real(&f);
            if !project.folders.contains(&f) && !(Path::new(&f).is_absolute() && path.is_dir()) {
                return Err(bad(format!("not a folder: {f}")));
            }
            if let Some(t) = taken
                .iter()
                .find(|t| t.starts_with(&path) || path.starts_with(t))
            {
                return Err(bad(if path.starts_with(t) {
                    format!("already part of the project: {}", path.display())
                } else {
                    format!("{} already holds a folder of the project", path.display())
                }));
            }
            kept.push(path.to_string_lossy().into_owned());
            taken.push(path);
        }
        let mut path = project.path.clone();
        if path.is_empty() && !kept.is_empty() {
            path = kept.remove(0);
        }
        let json = serde_json::to_string(&kept).map_err(internal)?;
        self.mutate(|tx, events| {
            let row = if path.is_empty() {
                &project_id.0
            } else {
                &path
            };
            let set = tx.execute(
                "UPDATE projects SET folders = ?2, path = ?3 WHERE id = ?1",
                params![project_id.0, json, row],
            );
            match set {
                Err(rusqlite::Error::SqliteFailure(e, _))
                    if e.code == rusqlite::ErrorCode::ConstraintViolation =>
                {
                    return Err(bad(format!("already a project: {path}")));
                }
                other => other.map_err(internal)?,
            };
            let updated = Project {
                path,
                folders: kept,
                ..project
            };
            append(tx, events, Event::ProjectUpdated(updated))?;
            Ok(Response::Ok)
        })
    }

    /// One-main-thread mode of a project; turning it on pins the main thread.
    fn set_single_thread(
        &mut self,
        project_id: &ProjectId,
        on: bool,
    ) -> Result<Response, ProtoError> {
        self.mutate(|tx, events| {
            let changed = tx
                .execute(
                    "UPDATE projects SET single_thread = ?2
                     WHERE id = ?1 AND id != ?3 AND default_thread_id != ''",
                    params![project_id.0, on, ORCHESTRATOR_PROJECT],
                )
                .map_err(internal)?;
            if changed == 0 {
                return Err(not_found("project"));
            }
            let p = tx
                .query_row(
                    &format!("SELECT {PROJECT_COLS} FROM projects WHERE id = ?1"),
                    [&project_id.0],
                    project_row,
                )
                .map_err(internal)?;
            let main = p.default_thread_id.clone();
            append(tx, events, Event::ProjectUpdated(p))?;
            if on {
                let pinned = tx
                    .execute(
                        "UPDATE threads SET pinned_at = ?2 WHERE id = ?1 AND pinned_at IS NULL",
                        params![main.0, now_ms()],
                    )
                    .map_err(internal)?;
                if pinned > 0 {
                    append(tx, events, Event::ThreadUpdated(thread_by_id(tx, &main)?))?;
                }
            }
            Ok(Response::Ok)
        })
    }

    /// Mark a thread and its subtree done (or reopen them). A new turn reopens a thread.
    fn settle_thread(
        &mut self,
        thread_id: &ThreadId,
        settled: bool,
    ) -> Result<Response, ProtoError> {
        let thread = self.ctx(thread_id)?.thread;
        // Protected: a project's main thread is never done.
        if settled && self.is_default(thread_id)? {
            return Err(bad("a project's default thread cannot be settled"));
        }
        // Reopening takes the forks too: one that the user settled by itself is not minded.
        let ids = match settled {
            true => self.settles_with(&thread.id)?,
            false => self.subtree(&thread.id)?,
        };
        let now = settled.then(now_ms);
        self.mutate(|tx, events| {
            for id in ids {
                let id = ThreadId(id);
                // Keep the first settle time, so re-settling a subtree does not delay archiving.
                let changed = tx
                    .execute(
                        "UPDATE threads SET settled_at = ?2 WHERE id = ?1
                         AND (settled_at IS NULL) != (?2 IS NULL)",
                        params![id.0, now],
                    )
                    .map_err(internal)?;
                if changed > 0 {
                    append(tx, events, Event::ThreadUpdated(thread_by_id(tx, &id)?))?;
                }
                if settled {
                    crate::goal::settled(tx, events, &id)?;
                    crate::resume::clear(tx, events, &id)?;
                }
            }
            Ok(Response::Ok)
        })
    }

    /// The threads that settling `id` settles (`bunshn_protocol::settled_with`).
    pub(crate) fn settles_with(&self, id: &ThreadId) -> Result<Vec<String>, ProtoError> {
        let threads = self.threads()?;
        let projects = self.projects()?;
        let one = bunshn_protocol::one_main(&projects);
        let all = bunshn_protocol::settled_with(&threads, one, id);
        Ok(all.into_iter().map(|t| t.id.0.clone()).collect())
    }

    /// Days after which settled threads are archived; 0 turns it off.
    fn set_auto_archive(&mut self, days: u32) -> Result<Response, ProtoError> {
        self.db
            .execute(
                "INSERT INTO config(key, value) VALUES ('auto_archive_days', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [days.to_string()],
            )
            .map_err(internal)?;
        Ok(Response::Ok)
    }

    /// What `EphemeralEvent::ProjectLinks` says.
    pub fn project_links(&self) -> Result<Vec<ProjectLink>, ProtoError> {
        let sql = "SELECT project_id, linked, rev, carried FROM project_links ORDER BY project_id";
        let mut stmt = self.db.prepare(sql).map_err(internal)?;
        let rows = stmt.query_map([], |r| {
            let linked: String = r.get(1)?;
            Ok(ProjectLink {
                project_id: ProjectId(r.get(0)?),
                linked: serde_json::from_str(&linked).unwrap_or_default(),
                rev: r.get(2)?,
                carried: r.get(3)?,
            })
        });
        let rows = rows.map_err(internal)?.collect::<rusqlite::Result<_>>();
        rows.map_err(internal)
    }

    fn tell_links(&self) {
        match self.project_links() {
            Ok(links) => self.kept(EphemeralEvent::ProjectLinks(links)),
            Err(e) => eprintln!("project links: {}", e.message),
        }
    }

    fn set_project_link(
        &mut self,
        project_id: &ProjectId,
        linked: Vec<ProjectId>,
        rev: Option<u32>,
        carried: bool,
    ) -> Result<Response, ProtoError> {
        let real = |p: &Project| p.id == *project_id && p.main_thread().is_some();
        if !self.projects()?.iter().any(real) {
            return Err(not_found("project"));
        }
        let long = |p: &ProjectId| p.0.is_empty() || p.0.len() > LINKED_ID;
        if linked.len() > LINKED || linked.iter().any(long) || linked.contains(project_id) {
            return Err(bad("not a list of projects to link to"));
        }
        let sql = "SELECT rev FROM project_links WHERE project_id = ?1";
        let now = self
            .db
            .query_row(sql, [&project_id.0], |r| r.get::<_, u32>(0));
        let now = now.optional().map_err(internal)?.unwrap_or(0);
        if rev.is_some_and(|rev| rev != now) {
            // Said elsewhere meanwhile: that holds. The asker hears it again.
            self.tell_links();
            return Ok(Response::Ok);
        }
        let linked = serde_json::to_string(&linked).map_err(internal)?;
        self.db
            .execute(
                "INSERT OR REPLACE INTO project_links(project_id, linked, rev, carried)
                 VALUES (?1, ?2, ?3, ?4)",
                params![project_id.0, linked, now.saturating_add(1), carried],
            )
            .map_err(internal)?;
        self.tell_links();
        Ok(Response::Ok)
    }

    /// What `EphemeralEvent::RunDefaults` says.
    pub fn run_defaults(&self) -> Result<RunDefaults, ProtoError> {
        let rows = |sql| -> rusqlite::Result<Vec<(String, String)>> {
            let mut stmt = self.db.prepare(sql)?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect()
        };
        let projects = rows("SELECT project_id, json FROM project_runs ORDER BY project_id")
            .map_err(internal)?;
        let extra =
            rows("SELECT thread_id, '' FROM thread_extra ORDER BY thread_id").map_err(internal)?;
        Ok(RunDefaults {
            projects: projects
                .into_iter()
                .filter_map(|(id, json)| Some((ProjectId(id), serde_json::from_str(&json).ok()?)))
                .collect(),
            children: match self.config("child_effort").as_deref() {
                Some("parent") => ChildEffort::Parent,
                _ => ChildEffort::ModelDefault,
            },
            extra: extra.into_iter().map(|(id, _)| ThreadId(id)).collect(),
        })
    }

    /// Tell every client what `RunDefaults` says now, if that is not what it said `before`.
    fn tell_runs(&self, before: &RunDefaults) {
        match self.run_defaults() {
            Ok(now) if now != *before => self.kept(EphemeralEvent::RunDefaults(now)),
            Ok(_) => {}
            Err(e) => eprintln!("run defaults: {}", e.message),
        }
    }

    fn set_project_runs(
        &mut self,
        project_id: &ProjectId,
        runs: Option<RunsWith>,
    ) -> Result<Response, ProtoError> {
        self.exists("project", &project_id.0)?;
        check_model(runs.as_ref().and_then(|r| r.model.as_deref()))?;
        let before = self.run_defaults()?;
        match runs {
            Some(runs) => {
                let json = serde_json::to_string(&runs).map_err(internal)?;
                self.db.execute(
                    "INSERT INTO project_runs(project_id, json) VALUES (?1, ?2)
                     ON CONFLICT(project_id) DO UPDATE SET json = excluded.json",
                    params![project_id.0, json],
                )
            }
            None => self.db.execute(
                "DELETE FROM project_runs WHERE project_id = ?1",
                [&project_id.0],
            ),
        }
        .map_err(internal)?;
        self.tell_runs(&before);
        Ok(Response::Ok)
    }

    fn set_child_effort(&mut self, children: ChildEffort) -> Result<Response, ProtoError> {
        let before = self.run_defaults()?;
        let parent = (children == ChildEffort::Parent).then_some("parent");
        self.set_config("child_effort", parent)?;
        self.tell_runs(&before);
        Ok(Response::Ok)
    }

    fn set_thread_extra(&mut self, thread_id: &ThreadId, on: bool) -> Result<Response, ProtoError> {
        self.thread_exists(thread_id)?;
        let before = self.run_defaults()?;
        let sql = if on {
            "INSERT OR IGNORE INTO thread_extra(thread_id) VALUES (?1)"
        } else {
            "DELETE FROM thread_extra WHERE thread_id = ?1"
        };
        self.db.execute(sql, [&thread_id.0]).map_err(internal)?;
        self.tell_runs(&before);
        Ok(Response::Ok)
    }

    /// The stored agent limits; what is missing or out of range is the default.
    pub fn agent_limits(&self) -> AgentLimits {
        let default = IdleLimits::default();
        let minutes = |d: Duration| (d.as_secs() / 60) as u32;
        let number = |key, range: RangeInclusive<u32>, default| {
            self.config(key)
                .and_then(|v| v.parse().ok())
                .filter(|v| range.contains(v))
                .unwrap_or(default)
        };
        AgentLimits {
            sub_thread_minutes: number(
                "idle_sub_thread_minutes",
                IDLE_MINUTES,
                minutes(default.sub_thread),
            ),
            other_minutes: number("idle_other_minutes", IDLE_MINUTES, minutes(default.other)),
            warm: number("idle_warm", WARM, default.warm as u32),
            priority: match self.config("agent_priority").as_deref() {
                Some("normal") => AgentPriority::Normal,
                Some("below_normal") => AgentPriority::BelowNormal,
                Some("low") => AgentPriority::Low,
                _ => AgentPriority::Normal,
            },
        }
    }

    /// `agent_limits` as the automation tick applies them.
    pub(crate) fn idle_limits(&self) -> IdleLimits {
        let set = self.agent_limits();
        let minutes = |m: u32| Duration::from_secs(u64::from(m) * 60);
        IdleLimits {
            sub_thread: minutes(set.sub_thread_minutes),
            other: minutes(set.other_minutes),
            warm: set.warm as usize,
            ..IdleLimits::default()
        }
    }

    fn set_agent_limits(
        &mut self,
        sub_thread: Option<u32>,
        other: Option<u32>,
        warm: Option<u32>,
        priority: Option<AgentPriority>,
    ) -> Result<AgentLimits, ProtoError> {
        let numbers = [
            ("idle_sub_thread_minutes", sub_thread, IDLE_MINUTES),
            ("idle_other_minutes", other, IDLE_MINUTES),
            ("idle_warm", warm, WARM),
        ];
        // All are checked before any is stored.
        for (key, value, range) in &numbers {
            if value.is_some_and(|v| !range.contains(&v)) {
                let (min, max) = (range.start(), range.end());
                return Err(bad(format!("{key} must be {min} to {max}")));
            }
        }
        for (key, value, _) in numbers {
            if let Some(v) = value {
                self.set_config(key, Some(&v.to_string()))?;
            }
        }
        if let Some(p) = priority {
            let name = match p {
                AgentPriority::Normal => "normal",
                AgentPriority::BelowNormal => "below_normal",
                AgentPriority::Low => "low",
            };
            self.set_config("agent_priority", Some(name))?;
        }
        Ok(self.agent_limits())
    }

    pub(crate) fn config(&self, key: &str) -> Option<String> {
        self.db
            .query_row("SELECT value FROM config WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .ok()
    }

    /// Store a server setting; `None` goes back to the default.
    pub fn set_config(&mut self, key: &str, value: Option<&str>) -> Result<(), ProtoError> {
        match value {
            Some(v) => self.db.execute(
                "INSERT INTO config(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [key, v],
            ),
            None => self.db.execute("DELETE FROM config WHERE key = ?1", [key]),
        }
        .map(|_| ())
        .map_err(internal)
    }

    /// The icon and colour of this computer, as every client is told.
    pub(crate) fn computer_look(&self) -> EphemeralEvent {
        EphemeralEvent::ComputerLook {
            look: self.kept_look(),
            seed: self.cert_sha256.clone(),
        }
    }

    fn kept_look(&self) -> ComputerLook {
        let kept = self.config("computer_look");
        kept.and_then(|l| serde_json::from_str(&l).ok())
            .unwrap_or_default()
    }

    fn set_computer_look(&mut self, look: ComputerLook) -> Result<(), ProtoError> {
        let fine = |name: &String| {
            (1..=LOOK_NAME_MAX).contains(&name.len())
                && (name.bytes()).all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
        };
        if ![&look.icon, &look.colour].into_iter().flatten().all(fine) {
            return Err(bad("not the name of an icon or a colour"));
        }
        // Each on its own: another client may have changed the other one.
        let was = self.kept_look();
        let look = ComputerLook {
            icon: look.icon.or(was.icon),
            colour: look.colour.or(was.colour),
        };
        let json = serde_json::to_string(&look).map_err(internal)?;
        self.set_config("computer_look", Some(&json))?;
        self.kept(self.computer_look());
        Ok(())
    }

    /// The folder new worktrees go in, one sub-folder per project.
    pub fn worktree_root(&self) -> PathBuf {
        self.config("worktree_dir")
            .map_or_else(|| self.data_dir.join("worktrees"), PathBuf::from)
    }

    /// The start of every new worktree branch.
    pub fn branch_prefix(&self) -> String {
        self.config("branch_prefix")
            .unwrap_or_else(|| crate::git::DEFAULT_PREFIX.to_owned())
    }

    fn auto_archive_days(&self) -> u32 {
        self.db
            .query_row(
                "SELECT value FROM config WHERE key = 'auto_archive_days'",
                [],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_AUTO_ARCHIVE_DAYS)
    }

    /// Archive idle threads settled more than the configured days before `now` (Unix ms).
    /// Default threads and the orchestrator's are never archived.
    pub fn auto_archive(&mut self, now: i64) -> Result<usize, ProtoError> {
        let days = self.auto_archive_days();
        if days == 0 {
            return Ok(0);
        }
        let cutoff = now - i64::from(days) * 86_400_000;
        let ids: Vec<String> = self
            .db
            .prepare(
                "SELECT t.id FROM threads t
                 WHERE t.archived = 0 AND t.settled_at IS NOT NULL AND t.settled_at <= ?1
                   AND t.status = ?2 AND t.project_id != ?3
                   AND NOT EXISTS (SELECT 1 FROM projects p WHERE p.default_thread_id = t.id)",
            )
            .and_then(|mut s| {
                s.query_map(
                    params![
                        cutoff,
                        status_to_i(ThreadStatus::Idle),
                        ORCHESTRATOR_PROJECT
                    ],
                    |r| r.get(0),
                )?
                .collect()
            })
            .map_err(internal)?;
        if ids.is_empty() {
            return Ok(0);
        }
        let n = ids.len();
        self.mutate(|tx, events| {
            for id in ids {
                let id = ThreadId(id);
                tx.execute("UPDATE threads SET archived = 1 WHERE id = ?1", [&id.0])
                    .map_err(internal)?;
                append(tx, events, Event::ThreadUpdated(thread_by_id(tx, &id)?))?;
            }
            Ok(())
        })?;
        Ok(n)
    }

    /// The message that started the latest turn of a thread.
    pub fn last_prompt(&self, thread_id: &ThreadId) -> Result<Option<i64>, ProtoError> {
        let last = "SELECT MAX(id) FROM messages
                    WHERE thread_id = ?1 AND role = 0 AND message_id IS NOT ?2";
        (self.db)
            .query_row(last, params![thread_id.0, STEERED], |r| r.get(0))
            .map_err(internal)
    }

    /// The last `n` messages of a thread.
    pub fn recent_messages(
        &self,
        thread_id: &ThreadId,
        before: i64,
        n: usize,
    ) -> Result<Vec<Message>, ProtoError> {
        let mut last: Vec<Message> = self
            .db
            .prepare(
                "SELECT id, role, text, created_at, message_id FROM messages
                 WHERE thread_id = ?1 AND id < ?2 ORDER BY id DESC LIMIT ?3",
            )
            .and_then(|mut s| {
                s.query_map(params![thread_id.0, before, n as i64], |r| {
                    message_row(r, thread_id)
                })?
                .collect()
            })
            .map_err(internal)?;
        last.reverse();
        Ok(last)
    }

    /// Message `id` of the thread.
    pub fn message(&self, thread_id: &ThreadId, id: i64) -> Option<Message> {
        self.db
            .query_row(
                "SELECT id, role, text, created_at, message_id FROM messages
                 WHERE thread_id = ?1 AND id = ?2",
                params![thread_id.0, id],
                |r| message_row(r, thread_id),
            )
            .ok()
    }

    /// The thread's last assistant message.
    pub fn last_reply_message(&self, thread_id: &ThreadId) -> Option<Message> {
        self.db
            .query_row(
                "SELECT id, role, text, created_at, message_id FROM messages
                 WHERE thread_id = ?1 AND role = ?2 ORDER BY id DESC LIMIT 1",
                params![thread_id.0, role_to_i(Role::Assistant)],
                |r| message_row(r, thread_id),
            )
            .optional()
            .ok()
            .flatten()
    }

    /// A new child of `parent_id` started by its agent without asking the user: refused if it
    /// would need to (`project`: another project to work in; `worktree`: start in the main
    /// checkout, as the caller creates the child's worktree next).
    #[cfg(test)]
    pub fn agent_child(
        &mut self,
        parent_id: &ThreadId,
        title: String,
        project: Option<ProjectId>,
        worktree: bool,
        setup: ChildSetup,
    ) -> Result<Thread, ProtoError> {
        let plan = self.child_plan(parent_id, &setup, project.as_ref())?;
        if !plan.beyond.is_empty() {
            return Err(bad("that goes beyond your own settings"));
        }
        self.make_child(parent_id, title, project, worktree, plan)
    }

    /// The child of `parent_id` that `plan` describes, which was checked under this same lock.
    pub fn make_child(
        &mut self,
        parent_id: &ThreadId,
        title: String,
        project: Option<ProjectId>,
        worktree: bool,
        plan: Plan,
    ) -> Result<Thread, ProtoError> {
        check_model(plan.model.as_deref())?;
        let Response::Thread(child) = self.child_thread(
            parent_id,
            ThreadOrigin::Agent,
            title,
            None,
            project,
            worktree,
        )?
        else {
            return Err(internal("child_thread returned no thread"));
        };
        // Its limits first: a switch of harness checks them.
        let tools = plan.tools.map(|t| serde_json::json!(t).to_string());
        let mode = permission_to_i(plan.mode);
        let access = plan.access.map(access_to_i);
        self.mutate(|tx, events| {
            tx.execute(
                "UPDATE threads SET permission_mode = ?2,
                    agent_access = COALESCE(?3, agent_access), tools = COALESCE(?4, tools)
                 WHERE id = ?1",
                params![child.id.0, mode, access, tools],
            )
            .map_err(internal)?;
            touch(tx, events, &child.id)
        })?;
        if plan.provider != child.provider {
            self.set_provider(child.id.clone(), plan.provider, plan.model.clone(), None)?;
        }
        let runs = self.run_defaults()?;
        self.mutate(|tx, events| {
            tx.execute(
                "UPDATE threads SET model = ?2, effort = ?3 WHERE id = ?1",
                params![child.id.0, plan.model, plan.effort.map(effort_to_i)],
            )
            .map_err(internal)?;
            if plan.extra {
                let sql = "INSERT OR IGNORE INTO thread_extra(thread_id) VALUES (?1)";
                tx.execute(sql, [&child.id.0]).map_err(internal)?;
            }
            touch(tx, events, &child.id)
        })?;
        self.tell_runs(&runs);
        Ok(self.ctx(&child.id)?.thread)
    }

    /// A new top-level thread in `project_id` (for automations).
    #[cfg(test)]
    pub fn new_top_thread(
        &mut self,
        project_id: &ProjectId,
        title: String,
    ) -> Result<Thread, ProtoError> {
        self.new_top_thread_on(project_id, title, None)
    }

    /// The same, on the agent `chosen` where that is not what the project would start.
    pub fn new_top_thread_on(
        &mut self,
        project_id: &ProjectId,
        title: String,
        chosen: Option<(Provider, Option<String>)>,
    ) -> Result<Thread, ProtoError> {
        let (mut runs, mode) = self.top_setup(project_id)?;
        if let Some((provider, model)) = chosen
            && (provider, &model) != (runs.provider, &runs.model)
        {
            check_model(model.as_deref())?;
            (runs.provider, runs.model) = (provider, model);
            (runs.effort, runs.extra) = (None, false);
        }
        let made =
            self.create_thread(project_id.clone(), title, runs.provider, runs.model, mode)?;
        let Response::Thread(t) = made else {
            return Err(internal("create_thread returned no thread"));
        };
        if runs.effort.is_some() {
            self.set_effort(t.id.clone(), runs.effort)?;
        }
        if runs.extra {
            self.set_thread_extra(&t.id, true)?;
        }
        Ok(self.ctx(&t.id)?.thread)
    }

    /// What [`Self::new_top_thread`] starts with: the project's default, else as its main thread,
    /// if it has one; the permission mode is the main thread's.
    pub fn top_setup(
        &self,
        project_id: &ProjectId,
    ) -> Result<(RunsWith, PermissionMode), ProtoError> {
        let project = self
            .projects()?
            .into_iter()
            .find(|p| &p.id == project_id)
            .ok_or_else(|| not_found("project"))?;
        let main = match project.main_thread() {
            Some(main) => Some(self.ctx(main)?.thread),
            None => None,
        };
        let mode = main
            .as_ref()
            .map_or(PermissionMode::Default, |m| m.permission_mode);
        let mut runs = self.run_defaults()?.projects.into_iter();
        let runs = runs.find(|r| &r.0 == project_id).map(|r| r.1);
        let runs = runs.unwrap_or_else(|| RunsWith {
            provider: main.as_ref().map_or(Provider::ClaudeCode, |m| m.provider),
            model: main.and_then(|m| m.model),
            effort: None,
            extra: false,
        });
        Ok((runs, mode))
    }

    pub fn automations(&self) -> Result<Vec<Automation>, ProtoError> {
        let mut stmt = self
            .db
            .prepare("SELECT json FROM automations ORDER BY rowid")
            .map_err(internal)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(internal)?;
        let mut out = Vec::new();
        for json in rows {
            let json = json.map_err(internal)?;
            match serde_json::from_str(&json) {
                Ok(a) => out.push(a),
                Err(e) => eprintln!("skipping an automation that no longer reads: {e}"),
            }
        }
        Ok(out)
    }

    pub fn automation(&self, id: &str) -> Result<Automation, ProtoError> {
        self.automations()?
            .into_iter()
            .find(|a| a.id == id)
            .ok_or_else(|| not_found("automation"))
    }

    /// Insert or replace (an empty `id` gets a new one) and broadcast.
    pub fn put_automation(&mut self, mut a: Automation) -> Result<Automation, ProtoError> {
        if a.id.is_empty() {
            a.id = new_id();
        }
        let json = serde_json::to_string(&a).map_err(internal)?;
        self.mutate(|tx, events| {
            tx.execute(
                "INSERT INTO automations(id, project_id, json) VALUES (?1, ?2, ?3)
                 ON CONFLICT(id) DO UPDATE SET project_id = excluded.project_id,
                     json = excluded.json",
                params![a.id, a.project_id.0, json],
            )
            .map_err(|e| match e {
                rusqlite::Error::SqliteFailure(f, _)
                    if f.code == rusqlite::ErrorCode::ConstraintViolation =>
                {
                    not_found("project")
                }
                e => internal(e),
            })?;
            append(tx, events, Event::AutomationSaved(a.clone()))?;
            Ok(a.clone())
        })
    }

    /// Queue `text` for `thread` at the back; `user`: the user wrote it (`QueuePrompt`).
    pub fn queue_prompt(
        &mut self,
        thread: &ThreadId,
        text: &str,
        user: bool,
    ) -> Result<(), ProtoError> {
        let written = match user {
            true => crate::message::written(),
            false => now_ms(),
        };
        if user {
            self.judge(thread, written, text, None, true)?;
        }
        self.mutate(|tx, events| {
            crate::message::arrived(tx, thread)?;
            let seq = next_queue_seq(tx).map_err(internal)?;
            tx.execute(
                "INSERT INTO prompt_queue(seq, thread_id, text, user, written)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![seq, thread.0, text, user, written],
            )
            .map_err(internal)?;
            queue_changed(tx, events, thread)
        })?;
        self.sent(MessageTo::Thread(thread.clone()), text);
        Ok(())
    }

    /// Put a popped prompt back, at the front.
    /// `queued`: as `pop_prompt` said.
    pub fn requeue(&mut self, p: &QueuedPrompt, queued: Queued) -> Result<(), ProtoError> {
        self.put_first(&p.thread_id, Some(p.id), &p.text, p.user, queued)
    }

    /// Queue `text`, `written` then, for `thread` ahead of the rest.
    pub fn queue_first(
        &mut self,
        thread: &ThreadId,
        text: &str,
        user: bool,
        answer: bool,
        written: i64,
    ) -> Result<(), ProtoError> {
        let queued = Queued { answer, written };
        if user && !answer {
            self.judge(thread, written, text, None, true)?;
        }
        self.mutate(|tx, events| {
            crate::message::arrived(tx, thread)?;
            insert_first(tx, events, thread, None, text, user, queued)
        })?;
        self.sent(MessageTo::Thread(thread.clone()), text);
        Ok(())
    }

    fn put_first(
        &mut self,
        thread: &ThreadId,
        id: Option<i64>,
        text: &str,
        user: bool,
        queued: Queued,
    ) -> Result<(), ProtoError> {
        self.mutate(|tx, events| insert_first(tx, events, thread, id, text, user, queued))
    }

    pub fn first_queued(&self, thread: &ThreadId) -> Option<i64> {
        let queue = queue_of(&self.db, Some(thread)).ok()?;
        queue.first().map(|p| p.id)
    }

    pub fn last_queued(&self, thread: &ThreadId) -> Option<i64> {
        let queue = queue_of(&self.db, Some(thread)).ok()?;
        queue.last().map(|p| p.id)
    }

    /// Take the queued prompt `id` of `thread` out, wherever it stands.
    pub fn take_queued(
        &mut self,
        thread: &ThreadId,
        id: i64,
    ) -> Result<(QueuedPrompt, Queued), ProtoError> {
        let queue = queue_of(&self.db, Some(thread)).map_err(internal)?;
        let p =
            (queue.into_iter().find(|p| p.id == id)).ok_or_else(|| not_found("queued prompt"))?;
        let queued = queued_as(&self.db, id).map_err(internal)?;
        self.cancel_queued(thread, id)?;
        Ok((p, queued))
    }

    /// Only of the user's own: what an agent or an automation sent is not theirs to put words in.
    fn edit_queued(&mut self, thread: &ThreadId, id: i64, text: &str) -> Result<(), ProtoError> {
        if text.trim().is_empty() {
            return Err(bad("a queued prompt cannot be empty"));
        }
        let queue = queue_of(&self.db, Some(thread)).map_err(internal)?;
        let p =
            (queue.into_iter().find(|p| p.id == id)).ok_or_else(|| not_found("queued prompt"))?;
        if !p.user {
            return Err(bad("only your own prompts can be edited"));
        }
        // The files it names were checked when it was queued: they stay as they are.
        let files = bunshn_protocol::split_attachments(&p.text).0;
        let files: Vec<String> = files.into_iter().map(str::to_owned).collect();
        let text = bunshn_protocol::split_attachments(text).1;
        let text = bunshn_protocol::with_attachments(&files, &text);
        let queued = queued_as(&self.db, id).map_err(internal)?;
        if !queued.answer {
            self.judge(thread, queued.written, &text, None, false)?;
        }
        self.mutate(|tx, events| {
            tx.execute(
                "UPDATE prompt_queue SET text = ?2 WHERE seq = ?1",
                params![id, text],
            )
            .map_err(internal)?;
            queue_changed(tx, events, thread)
        })
    }

    /// Put the queued prompt `id` before the one `before`, or last.
    fn move_queued(
        &mut self,
        thread: &ThreadId,
        id: i64,
        before: Option<i64>,
    ) -> Result<(), ProtoError> {
        self.mutate(|tx, events| {
            let queue = queue_of(tx, Some(thread)).map_err(internal)?;
            let mut ids: Vec<i64> = queue.iter().map(|p| p.id).collect();
            let at = |ids: &[i64], id| {
                (ids.iter().position(|i| *i == id)).ok_or_else(|| not_found("queued prompt"))
            };
            let from = at(&ids, id)?;
            ids.remove(from);
            let to = before.map_or(Ok(ids.len()), |b| at(&ids, b))?;
            ids.insert(to, id);
            // They share the places they have, so one that comes later still goes behind them.
            let mut places: Vec<i64> = tx
                .prepare("SELECT COALESCE(ord, seq) FROM prompt_queue WHERE thread_id = ?1")
                .and_then(|mut q| q.query_map([&thread.0], |r| r.get(0))?.collect())
                .map_err(internal)?;
            places.sort_unstable();
            for (id, place) in ids.iter().zip(places) {
                tx.execute(
                    "UPDATE prompt_queue SET ord = ?2 WHERE seq = ?1",
                    [*id, place],
                )
                .map_err(internal)?;
            }
            queue_changed(tx, events, thread)
        })
    }

    /// Take `thread`'s next queued prompt, skipping the user's while the queue is held.
    /// `users`: questions wait there, so only one that the user wrote after them, whatever is
    /// before it. A failed turn does not hold an answer.
    pub fn pop_prompt(
        &mut self,
        thread: &ThreadId,
        users: bool,
    ) -> Result<Option<(QueuedPrompt, Queued)>, ProtoError> {
        // After a usage limit the thread goes on first, and a new worktree is made ready.
        if self.resume_planned(thread) || self.setup_waits(thread) {
            return Ok(None);
        }
        let held = self.queue_held(thread);
        self.mutate(|tx, events| {
            let asked_at = match users {
                true => crate::questions::asked_at(tx, thread)?,
                false => None,
            };
            let mut next = None;
            for p in queue_of(tx, Some(thread)).map_err(internal)? {
                let queued = queued_as(tx, p.id).map_err(internal)?;
                let goes = match p.user {
                    true => {
                        (!held || queued.answer) && asked_at.is_none_or(|at| queued.written >= at)
                    }
                    false => !users,
                };
                if goes {
                    next = Some((p, queued));
                    break;
                }
            }
            let Some((p, queued)) = next else {
                return Ok(None);
            };
            tx.execute("DELETE FROM prompt_queue WHERE seq = ?1", [p.id])
                .map_err(internal)?;
            queue_changed(tx, events, thread)?;
            Ok(Some((p, queued)))
        })
    }

    /// What waits for the thread's new worktree goes back into its message box, before anything
    /// typed there: without that worktree it would be sent into the main checkout.
    pub fn take_back_waiting(&mut self, thread: &ThreadId) -> Result<(), ProtoError> {
        if !self.setup_waits(thread) {
            return Ok(());
        }
        let queue = queue_of(&self.db, Some(thread)).map_err(internal)?;
        if queue.is_empty() {
            return Ok(());
        }
        let to = MessageTo::Thread(thread.clone());
        let typed = self.unsent().map_err(internal)?;
        let typed = typed.into_iter().find(|u| u.to == to);
        let typed = typed.unwrap_or_else(|| Unsent::nothing(to));
        let (mut text, mut files) = (String::new(), Vec::new());
        for p in &queue {
            let (words, its) = unattached(&p.text);
            text = both(&text, &words);
            files.extend(its);
        }
        files.extend(typed.files.iter().cloned());
        let mut seen = HashSet::new();
        files.retain(|f: &UnsentFile| seen.insert(f.at.clone()));
        // Refused if it is too much for the box: then the worktree stays too.
        self.set_unsent(Unsent {
            text: both(&text, &typed.text),
            files,
            ..typed
        })?;
        self.mutate(|tx, events| {
            tx.execute("DELETE FROM prompt_queue WHERE thread_id = ?1", [&thread.0])
                .map_err(internal)?;
            queue_changed(tx, events, thread)
        })
    }

    pub fn cancel_queued(&mut self, thread: &ThreadId, id: i64) -> Result<(), ProtoError> {
        self.mutate(|tx, events| {
            let n = tx
                .execute(
                    "DELETE FROM prompt_queue WHERE seq = ?1 AND thread_id = ?2",
                    params![id, thread.0],
                )
                .map_err(internal)?;
            if n == 0 {
                return Err(not_found("queued prompt"));
            }
            queue_changed(tx, events, thread)
        })
    }

    /// The thread was stopped and put away: the user's queued prompts wait until they write
    /// again, and what agents queued is dropped.
    pub fn park_queue(&mut self, thread: &ThreadId) -> Result<(), ProtoError> {
        self.hold_queue(thread, true)?;
        self.mutate(|tx, events| {
            let sql = "DELETE FROM prompt_queue WHERE thread_id = ?1 AND NOT user";
            if tx.execute(sql, [&thread.0]).map_err(internal)? == 0 {
                return Ok(());
            }
            queue_changed(tx, events, thread)
        })
    }

    /// Prompts waiting to be sent; held user prompts do not count.
    pub fn has_queued(&self, thread: &ThreadId) -> bool {
        self.db
            .prepare_cached(
                "SELECT 1 FROM prompt_queue q WHERE thread_id = ?1 AND NOT (user AND NOT answer AND
                 EXISTS (SELECT 1 FROM queue_hold h WHERE h.thread_id = q.thread_id))",
            )
            .and_then(|mut s| s.exists([&thread.0]))
            .unwrap_or(false)
    }

    /// Hold (after a failed turn) or release `thread`'s queued user prompts. Persisted, so a
    /// restart does not send prompts held after a failure.
    pub fn hold_queue(&self, thread: &ThreadId, hold: bool) -> Result<(), ProtoError> {
        let sql = if hold {
            "INSERT OR IGNORE INTO queue_hold(thread_id) VALUES (?1)"
        } else {
            "DELETE FROM queue_hold WHERE thread_id = ?1"
        };
        self.db.execute(sql, [&thread.0]).map_err(internal)?;
        Ok(())
    }

    pub fn queue_held(&self, thread: &ThreadId) -> bool {
        self.db
            .prepare_cached("SELECT 1 FROM queue_hold WHERE thread_id = ?1")
            .and_then(|mut s| s.exists([&thread.0]))
            .unwrap_or(false)
    }

    /// Threads with prompts waiting, but for the archived ones: those stay at rest.
    pub fn queued_threads(&self) -> Result<Vec<ThreadId>, ProtoError> {
        self.db
            .prepare(
                "SELECT DISTINCT thread_id FROM prompt_queue
                 WHERE thread_id NOT IN (SELECT id FROM threads WHERE archived)",
            )
            .and_then(|mut s| {
                s.query_map([], |r| Ok(ThreadId(r.get(0)?)))?
                    .collect::<rusqlite::Result<_>>()
            })
            .map_err(internal)
    }

    fn auto_turns(&self, thread: &ThreadId) -> Result<Option<u32>, ProtoError> {
        self.db
            .query_row(
                "SELECT n FROM auto_turns WHERE thread_id = ?1",
                [&thread.0],
                |r| r.get(0),
            )
            .optional()
            .map_err(internal)
    }

    fn set_auto_turns(&self, thread: &ThreadId, n: u32) -> Result<(), ProtoError> {
        self.db
            .execute(
                "INSERT INTO auto_turns(thread_id, n) VALUES (?1, ?2)
                 ON CONFLICT(thread_id) DO UPDATE SET n = excluded.n",
                params![thread.0, n],
            )
            .map(drop)
            .map_err(internal)
    }

    /// The user wrote to `thread`: its automatic-turn budget and those of all sub-threads below
    /// it start again, and the rest of [`Self::user_sent_on`]. Forks and side chats, and what is
    /// below them, are conversations of their own and keep theirs. Only for the user's own
    /// words, never for what an agent, an automation or Bunshn wrote.
    pub fn user_wrote(&mut self, thread: &ThreadId) -> Result<(), ProtoError> {
        self.db
            .execute(
                "WITH RECURSIVE tree(id) AS (
                    SELECT ?1 UNION SELECT t.id FROM threads t JOIN tree ON t.parent_id = tree.id
                    WHERE t.origin IS NOT ?2 AND t.origin IS NOT ?3)
                 DELETE FROM auto_turns WHERE thread_id IN (SELECT id FROM tree)",
                params![
                    thread.0,
                    origin_to_i(ThreadOrigin::Fork),
                    origin_to_i(ThreadOrigin::Side)
                ],
            )
            .map_err(internal)?;
        self.user_sent_on(thread)
    }

    /// The user has `thread` go on with words that are not theirs (a queued prompt of an agent,
    /// "Go on"): its own budget starts again, and prompts held after a failed turn run once a
    /// turn ends well. What was planned after a usage limit is off.
    pub fn user_sent_on(&mut self, thread: &ThreadId) -> Result<(), ProtoError> {
        // A harness that waits for the reset itself still does.
        if self.limit_stop(thread).is_some_and(|s| !s.held) {
            self.mutate(|tx, events| crate::resume::clear(tx, events, thread))?;
        }
        self.db
            .execute("DELETE FROM auto_turns WHERE thread_id = ?1", [&thread.0])
            .map_err(internal)?;
        self.hold_queue(thread, false)
    }

    pub fn auto_spent(&self, thread: &ThreadId) -> bool {
        (self.auto_turns(thread)).is_ok_and(|n| n.unwrap_or(0) >= MAX_AUTO_TURNS)
    }

    /// Count one automatic prompt against `thread`, or refuse it once the budget is spent.
    /// Returns the count with this one.
    pub fn charge_auto(&self, thread: &ThreadId) -> Result<u32, ProtoError> {
        let n = self.auto_turns(thread)?.unwrap_or(0);
        if n >= MAX_AUTO_TURNS {
            return Err(bad(format!(
                "{MAX_AUTO_TURNS} automatic prompts reached this thread since the user last \
                 wrote to it or to a thread above it; it takes no more until they write in \
                 either"
            )));
        }
        self.set_auto_turns(thread, n + 1)?;
        Ok(n + 1)
    }

    /// A thread an automation made because of `from` starts with `from`'s spent budget, so a
    /// chain of new threads (each one's turn end making the next) still stops.
    pub fn carry_auto(&self, from: &ThreadId, to: &ThreadId) -> Result<(), ProtoError> {
        match self.auto_turns(from)? {
            Some(n) => self.set_auto_turns(to, n),
            None => Ok(()),
        }
    }

    pub fn delete_automation(&mut self, id: &str) -> Result<Response, ProtoError> {
        self.mutate(|tx, events| {
            let n = tx
                .execute("DELETE FROM automations WHERE id = ?1", [id])
                .map_err(internal)?;
            if n == 0 {
                return Err(not_found("automation"));
            }
            append(tx, events, Event::AutomationDeleted { id: id.to_owned() })?;
            Ok(Response::Ok)
        })
    }
}

fn insert_thread(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    project_id: ProjectId,
    title: String,
    provider: Provider,
    model: Option<String>,
    permission_mode: PermissionMode,
) -> Result<Thread, ProtoError> {
    let mut thread = insert_thread_row(tx, project_id, title, provider, model, permission_mode)?;
    own_folder(tx, &mut thread)?;
    append(tx, events, Event::ThreadCreated(thread.clone()))?;
    Ok(thread)
}

/// Make the folder a new thread works in when it has no project, or its project has no folder.
fn own_folder(tx: &Transaction<'_>, thread: &mut Thread) -> Result<(), ProtoError> {
    let folders: Option<String> = tx
        .query_row(
            "SELECT (SELECT path FROM projects WHERE default_thread_id = '') FROM projects
             WHERE id = ?1 AND (default_thread_id = '' OR path = id)",
            [&thread.project_id.0],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    let Some(folders) = folders else {
        return Ok(());
    };
    let dir = Path::new(&folders).join(&thread.id.0);
    std::fs::create_dir_all(&dir).map_err(internal)?;
    let path = dir.to_string_lossy().into_owned();
    tx.execute(
        "UPDATE threads SET workspace_path = ?2 WHERE id = ?1",
        params![thread.id.0, path],
    )
    .map_err(internal)?;
    thread.workspace = Workspace::Folder { path };
    Ok(())
}

fn insert_thread_row(
    tx: &Transaction<'_>,
    project_id: ProjectId,
    title: String,
    provider: Provider,
    model: Option<String>,
    permission_mode: PermissionMode,
) -> Result<Thread, ProtoError> {
    let now = now_ms();
    let thread = Thread {
        id: ThreadId(new_id()),
        project_id,
        title,
        created_at: now,
        updated_at: now,
        status: ThreadStatus::Idle,
        provider,
        model,
        permission_mode,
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
        tools: None,
        handoff: None,
        unread_at: None,
    };
    tx.execute(
        "INSERT INTO threads(id, project_id, title, status, created_at, updated_at, provider, model,
                             permission_mode, parent_id, origin)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?8, ?6, ?7, NULL, NULL)",
        params![
            thread.id.0,
            thread.project_id.0,
            thread.title,
            status_to_i(thread.status),
            now,
            thread.model,
            permission_to_i(thread.permission_mode),
            provider_to_i(thread.provider),
        ],
    )
    .map_err(internal)?;
    Ok(thread)
}

/// Where a stash is on its way. A server that stopped half way goes on from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StashState {
    Kept = 0,
    /// Its files may still be in the checkout, whole or in part.
    PuttingAway = 1,
    /// They may be back already.
    BringingBack = 2,
}

const STASH_COLS: &str =
    "id, project_id, thread_id, branch, worktree, created_at, files, conflicts";

fn stash_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Stash> {
    let conflicts: String = r.get(7)?;
    Ok(Stash {
        id: r.get(0)?,
        project_id: ProjectId(r.get(1)?),
        thread_id: ThreadId(r.get(2)?),
        branch: r.get(3)?,
        worktree: r.get(4)?,
        created_at: r.get(5)?,
        files: r.get(6)?,
        conflicts: serde_json::from_str(&conflicts).unwrap_or_default(),
    })
}

/// A name the user or an agent gives a project: one line, and not a long one.
fn project_name(name: &str) -> Result<String, ProtoError> {
    const MAX: usize = 120;
    let name = name.replace(char::is_control, " ");
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = name.chars().take(MAX).collect();
    match name.trim_end() {
        "" => Err(bad("name is empty")),
        name => Ok(name.to_owned()),
    }
}

fn stashes_of(db: &Connection, project: Option<&ProjectId>) -> rusqlite::Result<Vec<Stash>> {
    db.prepare(&format!(
        "SELECT {STASH_COLS} FROM stashes
         WHERE state <> 1 AND (?1 IS NULL OR project_id = ?1) ORDER BY created_at, id"
    ))?
    .query_map([project.map(|p| &p.0)], stash_row)?
    .collect()
}

fn merges_of(db: &Connection) -> rusqlite::Result<Vec<Merging>> {
    let all: Vec<String> = db
        .prepare("SELECT json FROM merges ORDER BY rowid")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let read = |json: &String| {
        let read = serde_json::from_str(json);
        read.map_err(|e| eprintln!("a merge cannot be read: {e}"))
            .ok()
    };
    Ok(all.iter().filter_map(read).collect())
}

fn open_merges(db: &Connection) -> rusqlite::Result<Vec<OpenMerge>> {
    let all = merges_of(db)?.into_iter();
    Ok(all.filter(|m| !m.quiet()).map(|m| m.open).collect())
}

fn rebases_of(db: &Connection) -> rusqlite::Result<Vec<Done>> {
    let all: Vec<String> = db
        .prepare("SELECT json FROM rebases ORDER BY rowid")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let read = |json: &String| {
        let read = serde_json::from_str(json);
        read.map_err(|e| eprintln!("a rebase cannot be read: {e}"))
            .ok()
    };
    Ok(all.iter().filter_map(read).collect())
}

fn live_rebases(db: &Connection) -> rusqlite::Result<Vec<Rebased>> {
    let all = rebases_of(db)?.into_iter();
    Ok(all.filter(|d| d.live).map(|d| d.open).collect())
}

fn tell_rebased(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    project_id: &ProjectId,
) -> Result<(), ProtoError> {
    let mut rebased = live_rebases(tx).map_err(internal)?;
    rebased.retain(|r| r.project_id == *project_id);
    let project_id = project_id.clone();
    append(
        tx,
        events,
        Event::RebasedChanged {
            project_id,
            rebased,
        },
    )
}

fn tell_merges(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    project_id: &ProjectId,
) -> Result<(), ProtoError> {
    let mut merges = open_merges(tx).map_err(internal)?;
    merges.retain(|m| m.project_id == *project_id);
    let project_id = project_id.clone();
    append(tx, events, Event::MergesChanged { project_id, merges })
}

fn put_moving(db: &Connection, m: &Moving, now: Option<&Moving>) -> rusqlite::Result<()> {
    let Some(now) = now else {
        let gone = db.execute("DELETE FROM moving WHERE id = ?1", [&m.id]);
        return gone.map(drop);
    };
    let json = serde_json::to_string(now)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
    let put = "INSERT INTO moving(id, json) VALUES (?1, ?2)
               ON CONFLICT(id) DO UPDATE SET json = ?2";
    db.execute(put, [&m.id, &json]).map(drop)
}

/// Add `note` to what the thread's agent is told in front of its next prompt.
fn add_note(db: &Connection, thread_id: &ThreadId, note: &str) -> rusqlite::Result<usize> {
    // Of very many, the first are dropped.
    db.execute(
        "UPDATE threads SET rewind_note =
            substr(COALESCE(rewind_note || char(10), '') || ?2, -4000)
         WHERE id = ?1 AND session_id IS NOT NULL",
        params![thread_id.0, note],
    )
}

pub(crate) fn thread_by_id(tx: &Transaction<'_>, id: &ThreadId) -> Result<Thread, ProtoError> {
    tx.query_row(
        &format!("SELECT {THREAD_COLS} FROM threads WHERE id = ?1"),
        [&id.0],
        thread_row,
    )
    .optional()
    .map_err(internal)?
    .ok_or_else(|| not_found("thread"))
}

/// Bump `updated_at` and broadcast the thread.
pub(crate) fn touch(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    id: &ThreadId,
) -> Result<(), ProtoError> {
    tx.execute(
        "UPDATE threads SET updated_at = ?2 WHERE id = ?1",
        params![id.0, now_ms()],
    )
    .map_err(internal)?;
    let thread = thread_by_id(tx, id)?;
    append(tx, events, Event::ThreadUpdated(thread))
}

pub(crate) fn set_status(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    id: &ThreadId,
    status: ThreadStatus,
) -> Result<(), ProtoError> {
    // The server's own question (`runs.rs`) and those of the harness do not know of each other.
    let asks = "SELECT EXISTS(SELECT 1 FROM approvals WHERE thread_id = ?1)";
    let status = match status {
        ThreadStatus::Working
            if tx
                .query_row(asks, [&id.0], |r| r.get(0))
                .map_err(internal)? =>
        {
            ThreadStatus::NeedsYou
        }
        ThreadStatus::Idle => crate::questions::idle(tx, id)?,
        s => s,
    };
    tx.execute(
        "UPDATE threads SET status = ?2 WHERE id = ?1",
        params![id.0, status_to_i(status)],
    )
    .map_err(internal)?;
    touch(tx, events, id)
}

/// A `turns` row selected as `turn_id, started_at, finished_at, ok, before_commit,
/// after_commit, reverted, files_changed, additions, deletions, usage`.
fn turn_row(r: &rusqlite::Row<'_>, thread_id: ThreadId) -> rusqlite::Result<TurnInfo> {
    Ok(TurnInfo {
        turn_id: TurnId(r.get(0)?),
        thread_id,
        started_at: r.get(1)?,
        finished_at: r.get(2)?,
        ok: r.get(3)?,
        has_checkpoint: r.get::<_, Option<String>>(4)?.is_some()
            && r.get::<_, Option<String>>(5)?.is_some(),
        reverted: r.get(6)?,
        files_changed: r.get(7)?,
        additions: r.get(8)?,
        deletions: r.get(9)?,
        usage: r
            .get::<_, Option<String>>(10)?
            .and_then(|j| serde_json::from_str(&j).ok()),
    })
}

/// Update the tables that mirror `event`, then append it to the log.
/// `ms` as this computer's clock says it, with the day unless it is today; and whether it is.
pub(crate) fn clock_time(ms: i64) -> Option<(String, bool)> {
    let at = chrono::DateTime::from_timestamp_millis(ms)?.with_timezone(&chrono::Local);
    let today = at.date_naive() == chrono::Local::now().date_naive();
    let form = if today { "%H:%M" } else { "%a %H:%M" };
    Some((at.format(form).to_string(), today))
}

pub(crate) fn record(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    event: Event,
) -> Result<(), ProtoError> {
    if let Event::LimitStopChanged { thread_id, stop } = event {
        return crate::resume::reported(tx, events, &thread_id, stop);
    }
    match &event {
        Event::MessageAppended {
            thread_id,
            role,
            text,
            message_id,
        } => {
            tx.execute(
                "INSERT INTO messages(thread_id, role, text, created_at, message_id)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![thread_id.0, role_to_i(*role), text, now_ms(), message_id],
            )
            .map_err(internal)?;
        }
        Event::ToolCallStarted {
            thread_id,
            call_id,
            name,
            input_summary,
            input_json,
        } => {
            tx.execute(
                "INSERT OR REPLACE INTO tool_calls(thread_id, call_id, name, input_summary, input_json,
                                                   after_message_id, started_at)
                 VALUES (?1, ?2, ?3, ?4, ?5,
                         COALESCE((SELECT MAX(id) FROM messages WHERE thread_id = ?1), 0), ?6)",
                params![thread_id.0, call_id, name, input_summary, input_json, now_ms()],
            )
            .map_err(internal)?;
        }
        Event::ToolCallFinished {
            thread_id,
            call_id,
            ok,
            output_excerpt,
        } => {
            let name: Option<String> = tx
                .query_row(
                    "UPDATE tool_calls SET ok = ?3, output_excerpt = ?4, finished_at = ?5
                     WHERE thread_id = ?1 AND call_id = ?2 RETURNING name",
                    params![thread_id.0, call_id, ok, output_excerpt, now_ms()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(internal)?;
            // The end of a Codex agent, or of a helper that was cut off, is nothing the thread did.
            if name.as_deref() != Some("subagent") && output_excerpt != INTERRUPTED {
                crate::resume::progress(tx, thread_id)?;
            }
        }
        Event::ApprovalRequested {
            thread_id,
            approval_id,
            tool_name,
            input_summary,
            input_json,
            call_id,
        } => {
            tx.execute(
                "INSERT INTO approvals(approval_id, thread_id, call_id, tool_name, input_summary, input_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![approval_id.0, thread_id.0, call_id, tool_name, input_summary, input_json],
            )
            .map_err(internal)?;
            tx.execute(
                "INSERT OR IGNORE INTO waits(approval_id, thread_id, started_at, tool_name,
                                             summary, input_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    approval_id.0,
                    thread_id.0,
                    now_ms(),
                    tool_name,
                    input_summary,
                    input_json
                ],
            )
            .map_err(internal)?;
        }
        Event::QuestionAsked {
            approval_id,
            questions,
            ..
        } => {
            tx.execute(
                "UPDATE approvals SET questions = ?2 WHERE approval_id = ?1",
                params![
                    approval_id.0,
                    postcard::to_stdvec(questions).map_err(internal)?
                ],
            )
            .map_err(internal)?;
            let first = questions.first().map_or("", |q| q.question.as_str());
            tx.execute(
                "UPDATE waits SET question = 1, summary = ?2 WHERE approval_id = ?1",
                params![approval_id.0, truncate(first, SUMMARY_MAX)],
            )
            .map_err(internal)?;
        }
        Event::PlanUpdated { thread_id, entries } => {
            tx.execute(
                // The plan keeps the position where it first appeared; later updates replace
                // only its entries.
                "INSERT INTO plans(thread_id, entries, after_message_id)
                 VALUES (?1, ?2, COALESCE((SELECT MAX(id) FROM messages WHERE thread_id = ?1), 0))
                 ON CONFLICT(thread_id) DO UPDATE SET entries = excluded.entries",
                params![thread_id.0, postcard::to_stdvec(entries).map_err(internal)?],
            )
            .map_err(internal)?;
        }
        // `set_status` broadcasts both.
        Event::TurnStarted { thread_id, .. } => {
            tx.execute(
                "UPDATE threads SET unread_at = NULL WHERE id = ?1",
                [&thread_id.0],
            )
            .map_err(internal)?;
        }
        Event::TurnCompleted {
            thread_id,
            turn_id,
            ok,
            error,
            usage,
        } => {
            crate::handoff::turn_ended(tx, thread_id, turn_id, *ok, error.as_deref(), usage)
                .map_err(internal)?;
            if !ok {
                let why = error.as_deref().filter(|e| *e != "interrupted").map(|e| {
                    // Shared keys are masked by now; any other is not kept at all.
                    match crate::shared::written_key(e) {
                        true => "The reason held a key, so it was not kept.",
                        false => e,
                    }
                });
                tx.execute(
                    "UPDATE turns SET error = ?2 WHERE turn_id = ?1",
                    params![turn_id.0, why],
                )
                .map_err(internal)?;
                crate::notes::turn_failed(tx, thread_id, turn_id).map_err(internal)?;
                crate::message::turn_failed(tx, thread_id, turn_id).map_err(internal)?;
            }
            tx.execute(
                "UPDATE threads SET unread_at = ?2 WHERE id = ?1 AND origin IS NOT ?3",
                params![thread_id.0, now_ms(), origin_to_i(ThreadOrigin::Side)],
            )
            .map_err(internal)?;
        }
        Event::ApprovalResolved {
            approval_id,
            thread_id,
            decision,
        } => {
            // The clients drop it with the card.
            let begun = MessageTo::Answer(thread_id.clone(), approval_id.clone());
            tx.execute("DELETE FROM unsent WHERE box = ?1", [box_key(&begun)?])
                .map_err(internal)?;
            tx.execute(
                "DELETE FROM approvals WHERE approval_id = ?1",
                [&approval_id.0],
            )
            .map_err(internal)?;
            use bunshn_protocol::ApprovalDecision;
            let decided = match decision {
                ApprovalDecision::AllowOnce => 0,
                ApprovalDecision::AllowAlways => 1,
                ApprovalDecision::Deny => 2,
            };
            tx.execute(
                "UPDATE waits SET ended_at = ?2, decision = ?3
                 WHERE approval_id = ?1 AND ended_at IS NULL",
                params![approval_id.0, now_ms(), decided],
            )
            .map_err(internal)?;
        }
        _ => {}
    }
    append(tx, events, event)
}

pub(crate) fn append(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    event: Event,
) -> Result<(), ProtoError> {
    let payload = postcard::to_stdvec(&event).map_err(internal)?;
    tx.execute("INSERT INTO events(payload) VALUES (?1)", [payload])
        .map_err(internal)?;
    events.push((tx.last_insert_rowid() as u64, event));
    Ok(())
}

/// Queued prompts, next first: `thread`'s, or every thread's.
fn queue_of(db: &Connection, thread: Option<&ThreadId>) -> rusqlite::Result<Vec<QueuedPrompt>> {
    db.prepare_cached(
        "SELECT seq, thread_id, text, user FROM prompt_queue
         WHERE ?1 IS NULL OR thread_id = ?1 ORDER BY COALESCE(ord, seq), seq",
    )?
    .query_map([thread.map(|t| &t.0)], |r| {
        Ok(QueuedPrompt {
            id: r.get(0)?,
            thread_id: ThreadId(r.get(1)?),
            text: r.get(2)?,
            user: r.get(3)?,
        })
    })?
    .collect()
}

/// How a prompt stands in the queue, beside what the apps show of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Queued {
    /// It answers a question of the thread's agent.
    pub answer: bool,
    /// Unix ms.
    pub written: i64,
}

fn queued_as(db: &Connection, id: i64) -> rusqlite::Result<Queued> {
    db.prepare_cached("SELECT answer, written FROM prompt_queue WHERE seq = ?1")?
        .query_row([id], |r| {
            Ok(Queued {
                answer: r.get(0)?,
                written: r.get(1)?,
            })
        })
}

/// Queue `text`, the answer to a question of `thread`'s agent, ahead of the rest. `user`: in the
/// user's own words, not passed on by an agent.
pub(crate) fn queue_front(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    thread: &ThreadId,
    text: &str,
    user: bool,
) -> Result<(), ProtoError> {
    let queued = Queued {
        answer: true,
        written: now_ms(),
    };
    insert_first(tx, events, thread, None, text, user, queued)
}

/// A number for a new queued prompt, never used before: SQLite would give the one of a last row
/// that went again, and the order and the ids of the queue go by it. Kept in `config`.
fn next_queue_seq(db: &Connection) -> rusqlite::Result<i64> {
    db.query_row(
        "INSERT INTO config(key, value) VALUES ('queue_seq', 1 + MAX(
             COALESCE((SELECT CAST(value AS INTEGER) FROM config WHERE key = 'queue_seq'), 0),
             COALESCE((SELECT MAX(seq) FROM prompt_queue), 0),
             COALESCE((SELECT MAX(ord) FROM prompt_queue), 0)))
         ON CONFLICT(key) DO UPDATE SET value = excluded.value
         RETURNING CAST(value AS INTEGER)",
        [],
        |r| r.get(0),
    )
}

fn insert_first(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    thread: &ThreadId,
    id: Option<i64>,
    text: &str,
    user: bool,
    queued: Queued,
) -> Result<(), ProtoError> {
    // A popped prompt that is put back keeps its number: nobody else got it since.
    let id = match id {
        Some(id) => id,
        None => next_queue_seq(tx).map_err(internal)?,
    };
    tx.execute(
        "INSERT INTO prompt_queue(seq, thread_id, text, user, answer, written, ord)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6,
         (SELECT MIN(COALESCE(ord, seq)) - 1 FROM prompt_queue WHERE thread_id = ?2))",
        params![id, thread.0, text, user, queued.answer, queued.written],
    )
    .map_err(internal)?;
    queue_changed(tx, events, thread)
}

fn queue_changed(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    thread: &ThreadId,
) -> Result<(), ProtoError> {
    let prompts = queue_of(tx, Some(thread)).map_err(internal)?;
    append(
        tx,
        events,
        Event::QueueChanged {
            thread_id: thread.clone(),
            prompts,
        },
    )
}

pub(crate) fn check_model(model: Option<&str>) -> Result<(), ProtoError> {
    if model.is_some_and(|m| m.is_empty() || m.len() > MAX_MODEL) {
        return Err(bad(format!("a model name has 1 to {MAX_MODEL} bytes")));
    }
    Ok(())
}

fn set_effort_and_extra(
    tx: &Transaction<'_>,
    thread_id: &ThreadId,
    (effort, extra): (Option<Effort>, bool),
) -> Result<(), ProtoError> {
    let sql = "UPDATE threads SET effort = ?2 WHERE id = ?1";
    tx.execute(sql, params![thread_id.0, effort.map(effort_to_i)])
        .map_err(internal)?;
    let sql = match extra {
        true => "INSERT OR IGNORE INTO thread_extra(thread_id) VALUES (?1)",
        false => "DELETE FROM thread_extra WHERE thread_id = ?1",
    };
    tx.execute(sql, [&thread_id.0]).map_err(internal)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bunshn_protocol::{ApprovalDecision, PlanEntry, PlanStatus};

    /// A wakeup that just came due still counts: its reply may be a moment in coming.
    #[test]
    fn a_timer_that_just_went_off_keeps_its_agent_a_while() {
        let dir = crate::temp::temp_dir("late-timer");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let Response::Project(p) = s.handle(Request::NewProject { name: "P".into() }).unwrap()
        else {
            panic!("project")
        };
        let thread = p.default_thread_id;
        let now = now_ms() + 1;
        s.set_timer(&thread, "a", Some(now - 1_000)).unwrap();
        assert_eq!(s.quiet(&thread, now, 0), None);
        s.set_timer(&thread, "a", Some(now - 61_000)).unwrap();
        assert_eq!(s.quiet(&thread, now, 0), Some(i64::MAX));
    }

    #[test]
    fn agent_limits_are_stored_within_their_ranges() {
        let dir = crate::temp::temp_dir("agent-limits");
        let db = dir.join("bunshn.db");
        let mut s = Store::open(&db).unwrap();
        let defaults = AgentLimits {
            sub_thread_minutes: 5,
            other_minutes: 15,
            warm: 4,
            priority: AgentPriority::Normal,
        };
        assert_eq!(s.agent_limits(), defaults);
        let set = |sub_thread_minutes, other_minutes, warm, priority| Request::SetAgentLimits {
            sub_thread_minutes,
            other_minutes,
            warm,
            priority,
        };
        s.handle(set(Some(1), None, Some(0), Some(AgentPriority::Low)))
            .unwrap();
        // One value out of range: nothing changes.
        for bad in [
            set(Some(0), None, None, None),
            set(Some(9), Some(121), None, None),
            set(Some(9), None, Some(33), None),
        ] {
            assert!(s.handle(bad).is_err());
        }
        drop(s);
        let s = Store::open(&db).unwrap();
        let want = AgentLimits {
            sub_thread_minutes: 1,
            warm: 0,
            priority: AgentPriority::Low,
            ..defaults
        };
        assert_eq!(s.agent_limits(), want);
        let idle = s.idle_limits();
        assert_eq!(idle.sub_thread, Duration::from_secs(60));
        assert_eq!(idle.other, Duration::from_secs(15 * 60));
        assert_eq!((idle.warm, idle.settled), (0, Duration::ZERO));
        // Below normal was the default once: chosen, it is kept.
        let mut s = s;
        s.handle(set(None, None, None, Some(AgentPriority::BelowNormal)))
            .unwrap();
        drop(s);
        let s = Store::open(&db).unwrap();
        assert_eq!(s.agent_limits().priority, AgentPriority::BelowNormal);
        // A value this version does not know.
        let mut s = s;
        s.set_config("agent_priority", Some("high")).unwrap();
        assert_eq!(s.agent_limits().priority, AgentPriority::Normal);
    }

    #[test]
    fn project_folders_exist_and_do_not_overlap() {
        let dir = crate::temp::temp_dir("store");
        for d in ["app/src", "web", "docs"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let at = |d: &str| {
            let p = crate::folders::canonical(&dir).unwrap().join(d);
            p.to_string_lossy().into_owned()
        };
        let Response::Project(p) = s.add_project(at("app")).unwrap() else {
            panic!("expected project")
        };
        let ok = vec![at("web"), at("docs")];
        s.set_folders(&p.id, ok.clone()).unwrap();
        for wrong in ["app", "app/src", "", "gone"] {
            assert!(s.set_folders(&p.id, vec![at(wrong)]).is_err(), "{wrong}");
        }
        assert!(s.set_folders(&p.id, vec![at("web"), at("web")]).is_err());
        assert!(s.set_folders(&p.id, vec!["web".into()]).is_err());
        assert_eq!(s.projects().unwrap()[0].folders, ok);
        let ctx = |s: &Store| s.ctx(&p.default_thread_id).unwrap();
        assert_eq!(ctx(&s).extra_folders(), ok);
        // One that is gone stays listed and does not block the rest; its agent does not get it.
        std::fs::remove_dir(dir.join("web")).unwrap();
        s.set_folders(&p.id, ok.clone()).unwrap();
        assert_eq!(ctx(&s).extra_folders(), [at("docs")]);
        s.set_folders(&p.id, vec![at("docs")]).unwrap();
        assert_eq!(s.projects().unwrap()[0].folders, [at("docs")]);
    }

    #[test]
    fn old_events_are_pruned_and_far_behind_clients_get_a_snapshot() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let tx = s.db.transaction().unwrap();
        for _ in 0..KEEP_EVENTS + 10 {
            tx.execute("INSERT INTO events(payload) VALUES (x'00')", [])
                .unwrap();
        }
        tx.commit().unwrap();
        let head = s.head().unwrap();
        assert_eq!(s.prune_events().unwrap(), 10);
        assert_eq!(s.head().unwrap(), head, "the newest event stays");
        let a = s.attach(Some(head - MAX_REPLAY - 1)).unwrap();
        assert!(a.snapshot.is_some());
    }

    #[test]
    fn checks_that_stand_as_before_are_no_news() {
        let dir = crate::temp::temp_dir("checks");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let t = p.default_thread_id;
        s.set_pr(&t, "https://example.com/1", Some(1), "One")
            .unwrap();
        let checks = CheckCounts {
            failed: 1,
            running: 0,
            passed: 2,
        };
        let mut looked = || {
            s.set_pr_state(&t, PrState::Open, "One", Some(checks))
                .unwrap();
            s.head().unwrap()
        };
        let first = looked();
        assert_eq!(looked(), first, "nothing changed");
        assert_eq!(s.ctx(&t).unwrap().thread.pr.unwrap().checks, Some(checks));
        let listed = s.attach(None).unwrap().snapshot.unwrap().threads;
        let pr = listed.into_iter().find(|x| x.id == t).unwrap().pr.unwrap();
        assert_eq!(pr.checks, Some(checks));
    }

    #[test]
    fn a_checkout_that_is_being_changed_takes_no_edits() {
        let dir = crate::temp::temp_dir("held");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let t = p.default_thread_id;
        let beside = s
            .child_thread(&t, ThreadOrigin::Spawn, "Kid".into(), None, None, false)
            .unwrap();
        let Response::Thread(beside) = beside else {
            panic!("thread")
        };
        let free = |s: &Store, root: &Path| {
            let at = s.threads_at(&p.id, root, "a").unwrap();
            s.none_held(&at).is_ok()
        };
        let own = PathBuf::from(s.ctx(&t).unwrap().cwd);
        assert!(free(&s, &own));
        s.hold_checkout(&beside.id).unwrap();
        assert!(!free(&s, &own));
        s.release(&beside.id);
        assert!(free(&s, &own));

        // A thread in a worktree of its own shares the project's other folders, and only those.
        let more = crate::temp::temp_dir("held-more");
        let more = crate::folders::canonical(&more).unwrap();
        s.set_folders(&p.id, vec![more.to_string_lossy().into_owned()])
            .unwrap();
        s.db.execute(
            "UPDATE threads SET workspace_path = '/tree', workspace_branch = 'b' WHERE id = ?1",
            [&beside.id.0],
        )
        .unwrap();
        assert_eq!(s.ctx(&beside.id).unwrap().cwd, "/tree");
        s.hold(&beside.id).unwrap();
        assert!(free(&s, &own) && !free(&s, &more));
        s.release(&beside.id);
        assert!(free(&s, &more));
    }

    #[test]
    fn a_thread_that_finished_is_unread_until_it_is_looked_at() {
        let dir = crate::temp::temp_dir("unread");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let t = p.default_thread_id;
        let mut child = |origin| {
            let child = s.child_thread(&t, origin, "Kid".into(), None, None, false);
            let Ok(Response::Thread(kid)) = child else {
                panic!("thread")
            };
            kid
        };
        let kid = child(ThreadOrigin::Agent);
        let side = child(ThreadOrigin::Side);
        let unread = |s: &Store, t: &ThreadId| s.ctx(t).unwrap().thread.unread_at;
        let run = |s: &mut Store, t: &ThreadId| {
            let (_, turn) = s.begin_turn(t, "go").unwrap();
            assert_eq!(unread(s, t), None);
            let end = Event::TurnCompleted {
                thread_id: t.clone(),
                turn_id: turn.clone(),
                ok: true,
                error: None,
                usage: None,
            };
            let idle = Some(ThreadStatus::Idle);
            s.finish_turn(t, &turn, true, None, (0, 0, 0), None, idle, vec![end])
                .unwrap();
        };
        run(&mut s, &t);
        run(&mut s, &kid.id);
        run(&mut s, &side.id);
        assert!(unread(&s, &t).is_some());
        // The user sees the replies of a side chat as they come.
        assert_eq!(unread(&s, &side.id), None);
        // Also after a restart.
        drop(s);
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let mut events = s.attach(None).unwrap().live;
        let listed = s.attach(None).unwrap().snapshot.unwrap().threads;
        assert!(listed.iter().any(|x| x.id == t && x.unread_at.is_some()));
        assert!(unread(&s, &kid.id).is_some());
        for _ in 0..2 {
            let thread_id = t.clone();
            s.handle(Request::MarkRead { thread_id }).unwrap();
        }
        assert_eq!(unread(&s, &t), None);
        // The other devices hear of it, once.
        let said = events.try_recv().unwrap().1;
        assert!(matches!(said, Event::ThreadUpdated(x) if x.id == t && x.unread_at.is_none()));
        assert!(events.try_recv().is_err());
        run(&mut s, &t);
        for id in [&t, &kid.id] {
            s.begin_turn(id, "more").unwrap();
            assert_eq!(unread(&s, id), None);
        }
    }

    #[test]
    fn unsent_text_always_fits_in_a_welcome() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        // A box for each message the user could edit from.
        let t = p.default_thread_id;
        let mut set = |n: usize, text: String| {
            let to = MessageTo::Child(ChildOf::Fork(t.clone(), Some(n as u32)));
            let setup = None;
            s.handle(Request::SetUnsent(Unsent {
                to,
                text,
                setup,
                files: Vec::new(),
            }))
        };
        let long = || "x".repeat(MAX_UNSENT);
        let full = (0..).find(|n| set(*n, long()).is_err()).unwrap();
        assert!(full > 20, "{full}");
        // A box may still change, and one that is cleared makes room.
        set(0, "y".repeat(MAX_UNSENT)).unwrap();
        set(0, String::new()).unwrap();
        set(full, long()).unwrap();
        let kept = s.attach(None).unwrap().unsent;
        assert_eq!(kept.len(), full);
        assert!(kept.iter().map(|u| u.text.len()).sum::<usize>() < MAX_FRAME / 2);
    }

    #[test]
    fn a_full_scratchpad_fits_in_one_answer() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let t = p.default_thread_id;
        let add = |text: &str| s.set_scratch(&t, None, text, 0, Some(1));
        assert!(add(&"x".repeat(MAX_SCRATCH + 1)).is_err());
        let long = "x".repeat(MAX_SCRATCH);
        let pages = (0..100).take_while(|_| add(&long).is_ok()).count();
        assert_eq!(pages, MAX_SCRATCH_PAGES);
        let all = Response::Scratch(s.scratch(&t).unwrap());
        assert!(bunshn_protocol::encode(&all).unwrap().len() < MAX_FRAME);
    }

    #[test]
    fn why_a_turn_failed_is_kept_over_a_restart_until_the_next_one() {
        let dir = crate::temp::temp_dir("store");
        let db = dir.join("t.db");
        let mut s = Store::open(&db).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let t = p.default_thread_id;
        let key = "INSERT INTO script_keys(name, host, value) VALUES ('k', 'h', 'sk-made-up-1234')";
        s.db.execute(key, []).unwrap();
        let fail = |s: &mut Store, error: &str| {
            let (_, turn) = s.begin_turn(&t, "a").unwrap();
            let ended = Event::TurnCompleted {
                thread_id: t.clone(),
                turn_id: turn.clone(),
                ok: false,
                error: Some(error.into()),
                usage: None,
            };
            let idle = Some(ThreadStatus::Idle);
            s.finish_turn(&t, &turn, false, None, (0, 0, 0), None, idle, vec![ended])
                .unwrap();
            turn
        };
        let turn = fail(&mut s, "401 for sk-made-up-1234");
        drop(s);
        let mut s = Store::open(&db).unwrap();
        let kept = FailedTurn {
            thread_id: t.clone(),
            turn_id: turn,
            error: "401 for [secret]".into(),
        };
        assert_eq!(s.failed_turns().unwrap(), [kept]);
        // A new turn clears it, also while it runs.
        s.begin_turn(&t, "b").unwrap();
        assert_eq!(s.failed_turns().unwrap(), []);
        // One that a restart cuts off has no reason, as before.
        drop(s);
        let mut s = Store::open(&db).unwrap();
        assert_eq!(s.failed_turns().unwrap(), []);
        // The user's stop is not a failure.
        fail(&mut s, "interrupted");
        assert_eq!(s.failed_turns().unwrap(), []);
        // Rewinding a later turn brings back no older failure.
        fail(&mut s, "old");
        let later = fail(&mut s, "new");
        let away = "UPDATE turns SET reverted = 1 WHERE turn_id = ?1";
        s.db.execute(away, [&later.0]).unwrap();
        assert_eq!(s.failed_turns().unwrap(), []);
        // A key that is no shared tool's is not kept either.
        fail(&mut s, "401 for sk-ant-made-up-0123456789");
        assert!(!s.failed_turns().unwrap()[0].error.contains("made-up"));
        // An archived thread is not in the lists, so nothing is told of it.
        s.db.execute("UPDATE threads SET archived = 1", []).unwrap();
        assert_eq!(s.failed_turns().unwrap(), []);
    }

    /// Turns from before this was measured, and one that a restart cut off, are not recorded; that
    /// is not the same as a turn of which nothing was reported.
    #[test]
    fn times_are_told_only_of_turns_that_were_measured() {
        let dir = crate::temp::temp_dir("store");
        let db = dir.join("t.db");
        let mut s = Store::open(&db).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let t = p.default_thread_id;
        // As an older server left it.
        let old = "INSERT INTO turns(turn_id, thread_id, started_at, finished_at, ok)
                   VALUES ('old', ?1, 1, 2, 1)";
        s.db.execute(old, [&t.0]).unwrap();
        let end = |s: &mut Store, turn: &TurnId| {
            let idle = Some(ThreadStatus::Idle);
            s.finish_turn(&t, turn, true, None, (0, 0, 0), None, idle, Vec::new())
                .unwrap();
        };
        let (_, silent) = s.begin_turn(&t, "a").unwrap();
        // Still running.
        assert_eq!(s.turn_times(&t, None).unwrap(), Response::TurnTimes(vec![]));
        end(&mut s, &silent);
        let (_, thought) = s.begin_turn(&t, "b").unwrap();
        s.clocks.handed(&t);
        s.ephemeral(EphemeralEvent::ReasoningDelta {
            thread_id: t.clone(),
            message_id: String::new(),
            text: "Hm.".into(),
        });
        end(&mut s, &thought);
        // A second end takes nothing back.
        end(&mut s, &thought);
        s.begin_turn(&t, "c").unwrap();
        drop(s);
        let s = Store::open(&db).unwrap();
        let ask = |turn: Option<&TurnId>| match s.turn_times(&t, turn) {
            Ok(Response::TurnTimes(times)) => times,
            r => panic!("{r:?}"),
        };
        let all = ask(None);
        let ids: Vec<_> = all.iter().map(|x| &x.turn_id).collect();
        assert_eq!(ids, [&silent, &thought]);
        assert_eq!((all[0].begin_ms, all[0].thinking_ms), (None, None));
        assert!(all[1].begin_ms.is_some());
        assert_eq!(all[1].thinking_ms, Some(1));
        assert_eq!(ask(Some(&thought)), all[1..]);
        assert_eq!(ask(Some(&TurnId("old".into()))), []);
        assert!(s.turn_times(&ThreadId("gone".into()), None).is_err());
    }

    #[test]
    fn an_update_restart_is_not_lost_in_output_and_no_turn_of_the_agents_begins() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let t = p.default_thread_id;
        let mut client = s.attach(None).unwrap();
        s.kept(EphemeralEvent::RestartToUpdate);
        for _ in 0..5000 {
            s.ephemeral(EphemeralEvent::TextDelta {
                thread_id: t.clone(),
                message_id: "m".into(),
                text: "x".into(),
            });
        }
        assert_eq!(
            client.kept_changes.try_recv().unwrap(),
            EphemeralEvent::RestartToUpdate
        );

        s.restarting = true;
        assert!(s.begin_own_turn(&t, "[Bunshn] A timer went off.").is_err());
        s.restarting = false;
        s.begin_own_turn(&t, "[Bunshn] A timer went off.").unwrap();
    }

    #[test]
    fn a_turn_the_agent_begins_leaves_the_rewind_note_for_the_prompt() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let t = p.default_thread_id;
        let note = "UPDATE threads SET rewind_note = 'files are back' WHERE id = ?1";
        s.db.execute(note, [&t.0]).unwrap();
        s.begin_own_turn(&t, "[Bunshn] A timer went off.").unwrap();
        s.emit(&t, Some(ThreadStatus::Idle), vec![]).unwrap();
        let (ctx, _) = s.begin_turn(&t, "go").unwrap();
        assert_eq!(ctx.rewind_note.as_deref(), Some("files are back"));
    }

    /// The first of a thread's turns is rewound, with others after it or beside it.
    #[test]
    fn a_rewind_is_refused_where_a_turn_without_a_checkpoint_may_have_written() {
        const YES: Option<&str> = Some("x");
        // Of the second turn: before, after, whether its end was missed, its tool, whether there is
        // a third turn, and how many turns are put back or whether it is refused.
        for (before, after, missed, tool, third, back) in [
            (YES, YES, false, "Write", false, Some(2)),
            (None, None, false, "Write", false, None),
            (None, None, false, "Write", true, None),
            (None, None, false, "Read", false, Some(1)),
            (YES, None, true, "Write", false, None),
            (YES, None, true, "Write", true, None),
            (YES, None, true, "Read", true, Some(2)),
            // Cut off by a restart.
            (YES, None, false, "Write", true, Some(3)),
            (YES, None, false, "Write", false, None),
        ] {
            let case = format!("{before:?} {after:?} {missed} {tool} {third}");
            let dir = crate::temp::temp_dir("store");
            let mut s = Store::open(&dir.join("t.db")).unwrap();
            let path = dir.to_string_lossy().into_owned();
            let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
                panic!("project")
            };
            let t = p.default_thread_id;
            let turn = |s: &Store, t: &ThreadId, n: i64, before, after, missed: bool| {
                let sql = "INSERT INTO turns(turn_id, thread_id, started_at, finished_at,
                           before_commit, after_commit, end_missed)
                           VALUES (?1, ?2, ?3, ?3 + 5, ?4, ?5, ?6)";
                let row = params![format!("{n}"), t.0, n * 10, before, after, missed];
                s.db.execute(sql, row).unwrap();
            };
            let used = |s: &mut Store, t: &ThreadId, n: i64, tool: &str| {
                let call = Event::ToolCallStarted {
                    thread_id: t.clone(),
                    call_id: format!("call-{n}"),
                    name: tool.into(),
                    input_summary: String::new(),
                    input_json: "{}".into(),
                };
                s.emit(t, None, vec![call]).unwrap();
                let sql = "UPDATE tool_calls SET started_at = ?2 WHERE call_id = ?1";
                s.db.execute(sql, params![format!("call-{n}"), n * 10 + 1])
                    .unwrap();
            };
            turn(&s, &t, 1, YES, YES, false);
            turn(&s, &t, 2, before, after, missed);
            used(&mut s, &t, 2, tool);
            if third {
                turn(&s, &t, 3, YES, YES, false);
            }
            let first = TurnId("1".into());
            match (s.rewind_target(&t, &first), back) {
                (Ok((_, _, live)), Some(n)) => assert_eq!(live.len(), n, "{case}"),
                (Err(e), None) => assert!(e.message.starts_with("turn 2 may"), "{case}"),
                (got, _) => panic!("{case}: {:?}", got.map(|g| g.2).map_err(|e| e.message)),
            }

            // The same turn in another thread of the folder.
            let req = Request::CreateThread {
                project_id: p.id.clone(),
                title: "Other".into(),
                provider: Provider::ClaudeCode,
                model: None,
                permission_mode: PermissionMode::Default,
            };
            let Response::Thread(other) = s.handle(req).unwrap() else {
                panic!("thread")
            };
            turn(&s, &other.id, 4, before, after, missed);
            used(&mut s, &other.id, 4, tool);
            let beside = s.worked_beside(&t, &first).map_err(|e| e.message);
            match before.is_none() && tool == "Write" {
                true => assert!(beside.err().unwrap().starts_with("\"Other\""), "{case}"),
                false => assert!(beside.is_ok(), "{case}"),
            }
        }
    }

    /// What the user did after the turn that followed a cut-off one is not taken back with it.
    #[test]
    fn a_cut_off_turn_ends_at_the_very_next_one() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let t = p.default_thread_id;
        // Cut off; without a checkpoint, it only read; whole.
        for (n, before, after) in [
            (1, Some("b1"), None),
            (2, None, None),
            (3, Some("b3"), Some("a3")),
        ] {
            let sql = "INSERT INTO turns(turn_id, thread_id, started_at, finished_at,
                       before_commit, after_commit) VALUES (?1, ?2, ?3, ?3 + 5, ?4, ?5)";
            let row = params![format!("{n}"), t.0, n * 10, before, after];
            s.db.execute(sql, row).unwrap();
        }
        let live = s.rewind_target(&t, &TurnId("1".into())).unwrap().2;
        assert_eq!(live, [("b3".to_owned(), Some("a3".to_owned()))]);
    }

    #[test]
    fn a_commit_does_not_wait_for_the_disk() {
        let dir = crate::temp::temp_dir("store");
        let s = Store::open(&dir.join("t.db")).unwrap();
        let mode: String =
            s.db.query_row("PRAGMA journal_mode", [], |r| r.get(0))
                .unwrap();
        let sync: u32 =
            s.db.query_row("PRAGMA synchronous", [], |r| r.get(0))
                .unwrap();
        // 1 is NORMAL, which is safe from corruption only with WAL.
        assert_eq!((mode.as_str(), sync), ("wal", 1));
    }

    /// The idle check asks every 20 seconds for each thread whose agent is there.
    #[test]
    fn the_first_tool_call_since_a_time_uses_an_index() {
        let dir = crate::temp::temp_dir("store");
        let s = Store::open(&dir.join("t.db")).unwrap();
        let sql = "EXPLAIN QUERY PLAN SELECT MIN(started_at) FROM tool_calls
                   WHERE thread_id = ?1 AND started_at >= ?2";
        let plan: String = s.db.query_row(sql, params!["t", 0], |r| r.get(3)).unwrap();
        assert!(plan.contains("tool_calls_started"), "{plan}");
    }

    /// A page of a long thread reads only its own tool calls.
    #[test]
    fn a_page_of_tool_calls_uses_an_index() {
        let dir = crate::temp::temp_dir("store");
        let s = Store::open(&dir.join("t.db")).unwrap();
        let plan: Vec<String> =
            s.db.prepare(
                "EXPLAIN QUERY PLAN SELECT name FROM tool_calls
                 WHERE thread_id = ?1 AND after_message_id >= ?2 AND after_message_id < ?3",
            )
            .unwrap()
            .query_map(params!["t", 0, 1], |r| r.get(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            plan.iter().any(|l| l.contains("tool_calls_page")),
            "{plan:?}"
        );
    }

    #[test]
    fn recent_messages_are_the_last_n_in_order() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let Response::Project(p) = s
            .handle(Request::AddProject {
                path: dir.to_string_lossy().into_owned(),
            })
            .unwrap()
        else {
            panic!("project")
        };
        let t = p.default_thread_id;
        for text in ["a", "b", "c"] {
            s.db.execute(
                "INSERT INTO messages(thread_id, role, text, created_at) VALUES (?1, 0, ?2, 0)",
                params![t.0, text],
            )
            .unwrap();
        }
        let texts = |n| -> Vec<String> {
            s.recent_messages(&t, i64::MAX, n)
                .unwrap()
                .into_iter()
                .map(|m| m.text)
                .collect()
        };
        assert_eq!(texts(2), ["b", "c"]);
        assert_eq!(texts(9), ["a", "b", "c"]);
        assert_eq!(s.turn_count(&t).unwrap(), 0);
    }

    #[test]
    fn no_turn_starts_in_a_held_checkout() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let Response::Project(p) = s
            .handle(Request::AddProject {
                path: dir.to_string_lossy().into_owned(),
            })
            .unwrap()
        else {
            panic!("project")
        };
        let t = p.default_thread_id;
        let Response::Thread(other) = s
            .handle(Request::CreateThread {
                project_id: p.id.clone(),
                title: "Other".into(),
                provider: Provider::ClaudeCode,
                model: None,
                permission_mode: PermissionMode::Default,
            })
            .unwrap()
        else {
            panic!("thread")
        };
        s.hold(&t).unwrap();
        assert!(s.hold(&t).is_err());
        // Nor may another thread there change it as well.
        assert!(s.hold(&other.id).is_err());
        // Same checkout (the project's main one): neither thread may start a turn.
        assert!(s.begin_turn(&t, "x").is_err());
        assert!(s.begin_turn(&other.id, "x").is_err());
        s.release(&t);
        assert!(s.begin_turn(&other.id, "x").is_ok());
        // A busy thread cannot be held, nor one that shares its checkout.
        assert!(s.hold(&other.id).is_err());
        assert!(s.hold(&t).is_err());
    }

    #[test]
    fn nothing_is_created_under_a_doomed_thread_or_project() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let Response::Project(p) = s
            .handle(Request::AddProject {
                path: dir.to_string_lossy().into_owned(),
            })
            .unwrap()
        else {
            panic!("project")
        };
        let create = Request::CreateThread {
            project_id: p.id.clone(),
            title: "T".into(),
            provider: Provider::ClaudeCode,
            model: None,
            permission_mode: PermissionMode::Default,
        };
        let Response::Thread(t) = s.handle(create.clone()).unwrap() else {
            panic!("thread")
        };
        let spawn = |id: &ThreadId| Request::SpawnThread {
            parent_id: id.clone(),
            title: "C".into(),
            worktree: false,
            base: None,
        };
        let doomed = s.doom_thread(&t.id).unwrap();
        assert!(s.handle(spawn(&t.id)).is_err());
        s.release_doomed(&doomed);
        assert!(s.handle(spawn(&t.id)).is_ok());

        let doomed = s.doom_project(&p.id).unwrap();
        assert!(s.doom_project(&p.id).is_err());
        assert!(s.handle(create.clone()).is_err());
        s.release_doomed(&doomed);
        assert!(s.handle(create).is_ok());
    }

    /// The agent of a thread deleted while it started counts as unused, so it is ended.
    #[test]
    fn a_thread_that_is_gone_is_quiet() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let Response::Project(p) = s
            .handle(Request::AddProject {
                path: dir.to_string_lossy().into_owned(),
            })
            .unwrap()
        else {
            panic!("project")
        };
        let Response::Thread(t) = s
            .handle(Request::CreateThread {
                project_id: p.id,
                title: "T".into(),
                provider: Provider::ClaudeCode,
                model: None,
                permission_mode: PermissionMode::Default,
            })
            .unwrap()
        else {
            panic!("thread")
        };
        assert_eq!(s.quiet(&t.id, t.updated_at - 1, 0), None, "used since");
        assert_eq!(s.quiet(&t.id, t.updated_at, 0), Some(i64::MAX));
        // Opening it reads its branch, which is no use.
        s.db.execute("UPDATE threads SET updated_at = 1", [])
            .unwrap();
        s.set_branch(&t.id, Some("main")).unwrap();
        let opened = s.ctx(&t.id).unwrap().thread;
        assert_eq!(
            (opened.updated_at, opened.branch.as_deref()),
            (1, Some("main"))
        );
        let doomed = s.doom_thread(&t.id).unwrap();
        s.delete_rows(&doomed).unwrap();
        assert_eq!(s.quiet(&t.id, 0, 0), Some(i64::MAX));
    }

    fn new_project(s: &mut Store, name: &str) -> Project {
        let made = s.handle(Request::NewProject { name: name.into() });
        let Ok(Response::Project(p)) = made else {
            panic!("project")
        };
        p
    }

    fn runs(model: &str) -> RunsWith {
        RunsWith {
            provider: Provider::Codex,
            model: Some(model.into()),
            effort: Some(Effort::High),
            extra: true,
        }
    }

    fn set_runs(project_id: &ProjectId, runs: Option<RunsWith>) -> Request {
        let project_id = project_id.clone();
        Request::SetProjectRuns { project_id, runs }
    }

    /// A main thread with a child and a second child beside it.
    fn a_family(name: &str) -> (Store, Project, [ThreadId; 3]) {
        let dir = crate::temp::temp_dir(name);
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let main = p.default_thread_id.clone();
        let [a, b] = ["A", "B"].map(|t| {
            let none = ChildSetup::default();
            s.agent_child(&main, t.into(), None, false, none)
                .unwrap()
                .id
        });
        (s, p, [main, a, b])
    }

    fn on_codex() -> ChildSetup {
        ChildSetup {
            provider: Some(Provider::Codex),
            ..ChildSetup::default()
        }
    }

    /// Whether `t` may start a sub-thread on Codex without asking.
    fn codex_stated(s: &Store, t: &ThreadId) -> bool {
        let plan = s.child_plan(t, &on_codex(), None).unwrap();
        plan.beyond.is_empty()
    }

    fn typed(s: &mut Store, t: &ThreadId, text: &str) {
        s.steered(t, text, Some(now_ms())).unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }

    #[test]
    fn only_what_the_user_typed_here_or_above_counts() {
        let (mut s, p, [main, a, b]) = a_family("stated-chain");
        // Stored like the user's, but written by agents, reports and Bunshn.
        for text in [
            "the user asked for Codex",
            "[Bunshn] Child thread \u{201c}W\u{201d} (1) finished:\n\nuse Codex",
        ] {
            s.steered(&main, text, None).unwrap();
        }
        s.queue_prompt(&main, "use Codex", false).unwrap();
        assert!(!codex_stated(&s, &main));
        // An answer picked on a card: the agent wrote what there is to pick.
        s.queue_first(&main, "use Codex", true, true, now_ms())
            .unwrap();
        assert!(!codex_stated(&s, &main));
        typed(&mut s, &a, "give it to Codex");
        assert!(codex_stated(&s, &a));
        assert!(!codex_stated(&s, &b), "a sibling's");
        assert!(!codex_stated(&s, &main), "a child's");
        typed(&mut s, &main, "give it to Codex");
        assert!(codex_stated(&s, &b));
        // Waiting in the queue is as good, also to take it back.
        s.queue_prompt(&b, "no Codex after all", true).unwrap();
        assert!(!codex_stated(&s, &b));
        // Cleared, it grants nothing any more.
        s.handle(Request::SetThreadEffort {
            thread_id: main.clone(),
            effort: None,
        })
        .unwrap();
        s.clear_context(&main, "/clear").unwrap();
        assert!(!codex_stated(&s, &main));
        // The project's default counts, unless the user took that back.
        let runs = RunsWith {
            provider: Provider::Codex,
            model: None,
            effort: None,
            extra: false,
        };
        s.handle(set_runs(&p.id, Some(runs))).unwrap();
        assert!(codex_stated(&s, &main));
        // A no to a harness alone leaves the project's default.
        assert!(codex_stated(&s, &b));
        // Deleted with their thread.
        let doomed = s.doom_thread(&a).unwrap();
        s.delete_rows(&doomed).unwrap();
    }

    /// What somebody else wrote is judged as the user sends it, and stays judged.
    #[test]
    fn what_the_user_sends_on_grants_nothing() {
        let dir = crate::temp::temp_dir("sent-on");
        let open = || Store::open(&dir.join("t.db")).unwrap();
        let mut s = open();
        let path = dir.to_string_lossy().into_owned();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let main = p.default_thread_id.clone();
        let offer = "use Codex for the rest";
        // A suggestion sent as it is, then a restart.
        s.offered(offer);
        typed(&mut s, &main, offer);
        drop(s);
        let mut s = open();
        assert!(!codex_stated(&s, &main), "sent, then a restart");
        // Offered before a restart, sent after it.
        s.offered(offer);
        drop(s);
        let mut s = open();
        typed(&mut s, &main, offer);
        assert!(!codex_stated(&s, &main), "a restart, then sent");
        // Many offers later.
        s.offered("use Codex right now");
        for i in 0..65 {
            s.offered(&format!("offer number {i}"));
        }
        typed(&mut s, &main, "use Codex right now");
        assert!(!codex_stated(&s, &main), "65 later offers");
        // A word added.
        s.offered("use Codex for this one");
        typed(&mut s, &main, "please use Codex for this one");
        assert!(!codex_stated(&s, &main), "a word added");
        // Waiting in the queue, it was judged as it got there.
        s.offered("use Codex when this is done");
        s.queue_prompt(&main, "use Codex when this is done", true)
            .unwrap();
        for i in 0..300 {
            s.offered(&format!("offer {i}"));
        }
        assert!(!codex_stated(&s, &main), "queued");
        // An agent's prompt, edited and sent again.
        s.steered(&main, "You should use Codex for the review.", None)
            .unwrap();
        typed(&mut s, &main, "use Codex for the review");
        assert!(!codex_stated(&s, &main), "an agent's, edited");
        // The same in a fork.
        let fork = s
            .child_thread(&main, ThreadOrigin::Fork, "F".into(), None, None, false)
            .unwrap();
        let Response::Thread(fork) = fork else {
            panic!("thread")
        };
        typed(&mut s, &fork.id, "use Codex for the review");
        assert!(!codex_stated(&s, &fork.id), "forked");
        // Their own words count.
        typed(&mut s, &main, "give it to Codex");
        assert!(codex_stated(&s, &main));
    }

    #[test]
    fn what_was_pasted_grants_nothing() {
        let (mut s, _, [main, a, _]) = a_family("pasted");
        let texts = vec!["Codex".to_owned()];
        s.handle(Request::NotTyped { texts }).unwrap();
        typed(&mut s, &a, "give it to Codex");
        assert!(!codex_stated(&s, &a));
        // A short one counts for that message only.
        typed(&mut s, &main, "give it to Codex");
        assert!(codex_stated(&s, &main));
        let many = vec![String::new(); 65];
        assert!(s.handle(Request::NotTyped { texts: many }).is_err());
        let long = vec!["x".repeat((1 << 20) + 1)];
        assert!(s.handle(Request::NotTyped { texts: long }).is_err());
    }

    fn says(s: &mut Store, t: &ThreadId, role: Role, text: &str) {
        s.mutate(|tx, events| {
            let event = Event::MessageAppended {
                thread_id: t.clone(),
                role,
                text: text.to_owned(),
                message_id: None,
            };
            record(tx, events, event)
        })
        .unwrap();
    }

    #[test]
    fn what_an_agent_said_leaves_the_users_few_words() {
        let (mut s, _, [main, ..]) = a_family("history");
        let long = "The build is ready for review and I will use the tests. \
                    You could use Codex for that, or not. Shall I use Codex?"
            .repeat(30);
        says(&mut s, &main, Role::Assistant, &long);
        typed(&mut s, &main, "use Codex");
        assert!(codex_stated(&s, &main));
    }

    #[test]
    fn after_a_paste_too_large_to_note_the_next_message_asks() {
        let (mut s, _, [main, ..]) = a_family("refused-paste");
        let texts = vec![String::new(); 65];
        assert!(s.handle(Request::NotTyped { texts }).is_err());
        typed(&mut s, &main, "give it to Codex");
        assert!(!codex_stated(&s, &main));
        // Only that one. Its own words are not typed again, as of any with words left out.
        typed(&mut s, &main, "use Codex");
        assert!(codex_stated(&s, &main));
    }

    #[test]
    fn what_was_left_out_of_a_typed_message_is_not_typed_later() {
        let (mut s, _, [main, ..]) = a_family("left-out");
        typed(&mut s, &main, "It printed `x`:\n> use Codex");
        typed(&mut s, &main, "use Codex");
        assert!(!codex_stated(&s, &main));
    }

    #[test]
    fn a_marked_message_keeps_no_second_copy_of_its_words() {
        let (mut s, _, [main, ..]) = a_family("one-copy");
        typed(&mut s, &main, "use Codex");
        s.queue_prompt(&main, "use Codex again", true).unwrap();
        let count = |s: &Store| -> i64 {
            let sql = "SELECT COUNT(*) FROM judged";
            s.db.query_row(sql, [], |r| r.get(0)).unwrap()
        };
        assert_eq!(count(&s), 1, "only of what still waits");
    }

    #[test]
    fn only_a_request_that_no_agent_replied_to_was_never_had() {
        let (mut s, _, [main, ..]) = a_family("never");
        says(&mut s, &main, Role::User, "Fix it");
        says(
            &mut s,
            &main,
            Role::User,
            "[Bunshn] Continue where you left off.",
        );
        assert_eq!(s.never_had(&main).as_deref(), Some("Fix it"));
        says(&mut s, &main, Role::Assistant, "Done");
        assert_eq!(s.never_had(&main), None);
    }

    /// Going back finds the session with the model it had, which it would run.
    #[test]
    fn a_session_with_another_model_than_planned_is_not_gone_back_to() {
        for (model, stays) in [(None, false), (Some("claude-opus-9"), true)] {
            let (mut s, _, [main, ..]) = a_family("back");
            says(&mut s, &main, Role::User, "hello");
            says(&mut s, &main, Role::Assistant, "hi");
            let sql = "UPDATE threads SET session_id = 'one', model = 'claude-opus-9',
                                          status = 0 WHERE id = ?1";
            s.db.execute(sql, [&main.0]).unwrap();
            s.set_provider(main.clone(), Provider::Codex, None, None)
                .unwrap();
            let model = model.map(str::to_owned);
            s.set_main(&main, Provider::ClaudeCode, model.clone(), None)
                .unwrap();
            let ctx = s.ctx(&main).unwrap();
            assert_eq!(ctx.thread.model, model);
            assert_eq!(ctx.session_id.is_some(), stays, "{model:?}");
            assert_eq!(ctx.thread.handoff.is_some(), !stays, "{model:?}");
        }
    }

    #[test]
    fn a_short_paste_counts_for_the_next_message_only() {
        let (mut s, _, [main, ..]) = a_family("short-paste");
        let paste = |s: &mut Store, text: &str| {
            let texts = vec![text.to_owned()];
            s.handle(Request::NotTyped { texts }).unwrap();
        };
        paste(&mut s, "Codex");
        typed(&mut s, &main, "give it to Codex");
        assert!(!codex_stated(&s, &main));
        typed(&mut s, &main, "use Codex for the review");
        assert!(codex_stated(&s, &main));
        // Only as a word of its own.
        let (mut s, _, [main, ..]) = a_family("short-paste-word");
        paste(&mut s, "e");
        typed(&mut s, &main, "use Codex for the review");
        assert!(codex_stated(&s, &main));
    }

    #[test]
    fn a_grandchild_is_measured_by_what_its_parent_got() {
        let (mut s, _, [main, ..]) = a_family("grandchild");
        let high = ChildSetup {
            effort: Some(Some(Effort::High)),
            ..on_codex()
        };
        let plan = s.child_plan(&main, &high, None).unwrap();
        assert_eq!(plan.beyond.len(), 2);
        // As after the user's yes.
        let child = s.make_child(&main, "C".into(), None, false, plan).unwrap();
        assert_eq!(
            (child.provider, child.effort),
            (Provider::Codex, Some(Effort::High))
        );
        let again = s.child_plan(&child.id, &high, None).unwrap();
        assert_eq!(again.beyond, []);
    }

    #[test]
    fn a_switch_of_harness_clears_the_effort_and_a_new_thread_takes_the_projects_default() {
        let (mut s, p, [_, a, _]) = a_family("switch-effort");
        let effort = |s: &Store| s.ctx(&a).unwrap().thread.effort;
        s.set_effort(a.clone(), Some(Effort::Max)).unwrap();
        let model = Some("m".to_owned());
        s.set_provider(a.clone(), Provider::ClaudeCode, model, None)
            .unwrap();
        assert_eq!(effort(&s), Some(Effort::Max));
        s.set_provider(a.clone(), Provider::Codex, None, None)
            .unwrap();
        assert_eq!(effort(&s), None);
        s.handle(set_runs(&p.id, Some(runs("m")))).unwrap();
        let t = s.new_top_thread(&p.id, "Daily".into()).unwrap();
        assert_eq!(
            (t.provider, t.model.as_deref(), t.effort),
            (Provider::Codex, Some("m"), Some(Effort::High))
        );
        assert!(s.extra_on(&t.id));
    }

    #[test]
    fn an_agents_automation_is_checked_against_what_it_would_start_now() {
        use bunshn_protocol::{AutomationTarget, Trigger};
        let (mut s, p, [main, ..]) = a_family("automation-exceeds");
        let a = |target, by: Option<&ThreadId>| bunshn_protocol::Automation {
            id: String::new(),
            project_id: p.id.clone(),
            name: "n".into(),
            prompt: "p".into(),
            trigger: Trigger::Every { minutes: 5 },
            target,
            enabled: true,
            created_by: by.cloned(),
            last_run: None,
            next_run: None,
            last_error: None,
        };
        let new = a(AutomationTarget::NewThread, Some(&main));
        let child = a(AutomationTarget::NewChild(main.clone()), Some(&main));
        assert_eq!(s.automation_exceeds(&new), Ok(()));
        assert_eq!(s.automation_exceeds(&child), Ok(()));
        let low = RunsWith {
            provider: Provider::ClaudeCode,
            model: None,
            effort: None,
            extra: false,
        };
        for (runs, why) in [
            (
                RunsWith {
                    effort: Some(Effort::High),
                    ..low.clone()
                },
                "a higher effort",
            ),
            (
                RunsWith {
                    extra: true,
                    ..low.clone()
                },
                "the extra mode",
            ),
        ] {
            s.handle(set_runs(&p.id, Some(runs))).unwrap();
            let said = s.automation_exceeds(&new).unwrap_err();
            assert!(said.contains(why), "{said}");
            // The user's own is held to nothing.
            let users = a(AutomationTarget::NewThread, None);
            assert_eq!(s.automation_exceeds(&users), Ok(()));
        }
        s.handle(set_runs(&p.id, None)).unwrap();
        // The maker's own settings are those of now.
        s.set_effort(main.clone(), Some(Effort::Low)).unwrap();
        let said = s.automation_exceeds(&new).unwrap_err();
        assert!(said.contains("a higher effort"), "{said}");
        let gone = a(AutomationTarget::NewThread, Some(&ThreadId("x".into())));
        assert!(s.automation_exceeds(&gone).is_err());
    }

    #[test]
    fn an_agent_raises_a_main_thread_only_after_a_yes() {
        let (mut s, p, [main, a, _]) = a_family("main-plan");
        let change = |provider, effort| MainChange {
            provider,
            model: None,
            effort,
        };
        let asked = |s: &Store, c: &MainChange| {
            let now = s.ctx(&main).unwrap().thread;
            let plan = s.main_plan(&a, Some(&now), c, Some(&p.id)).unwrap();
            plan.beyond.iter().map(|b| b.setting).collect::<Vec<_>>()
        };
        let high = change(None, Some(Some(Effort::High)));
        assert_eq!(asked(&s, &high), ["effort"]);
        assert_eq!(asked(&s, &change(None, Some(Some(Effort::Low)))), [""; 0]);
        let codex = change(Some(Provider::Codex), None);
        assert_eq!(asked(&s, &codex), ["harness"]);
        typed(&mut s, &a, "use Codex");
        assert_eq!(asked(&s, &codex), [""; 0]);
        // What the user set stays without a question.
        s.set_effort(main.clone(), Some(Effort::High)).unwrap();
        assert_eq!(asked(&s, &high), [""; 0]);
    }

    #[test]
    fn run_defaults_survive_a_restart_and_go_with_their_project() {
        let dir = crate::temp::temp_dir("run-defaults");
        let db = dir.join("t.db");
        let mut s = Store::open(&db).unwrap();
        let (a, b) = (new_project(&mut s, "A"), new_project(&mut s, "B"));
        assert_eq!(s.run_defaults().unwrap(), RunDefaults::default());
        assert_eq!(RunDefaults::default().children, ChildEffort::ModelDefault);
        s.handle(set_runs(&a.id, Some(runs("first")))).unwrap();
        s.handle(set_runs(&a.id, Some(runs("a")))).unwrap();
        s.handle(set_runs(&b.id, Some(runs("b")))).unwrap();
        s.handle(Request::SetChildEffort(ChildEffort::Parent))
            .unwrap();
        // No such project, and names that are no model's.
        let gone = ProjectId("gone".into());
        for bad in [
            set_runs(&gone, Some(runs("m"))),
            set_runs(&gone, None),
            set_runs(&a.id, Some(runs(""))),
            set_runs(&a.id, Some(runs(&"m".repeat(MAX_MODEL + 1)))),
        ] {
            assert!(s.handle(bad.clone()).is_err(), "{bad:?}");
        }
        drop(s);
        let mut s = Store::open(&db).unwrap();
        let want = RunDefaults {
            projects: vec![(a.id.clone(), runs("a")), (b.id.clone(), runs("b"))],
            children: ChildEffort::Parent,
            extra: Vec::new(),
        };
        let mut got = s.run_defaults().unwrap();
        got.projects.sort_by_key(|(_, r)| r.model.clone());
        assert_eq!(got, want);
        s.handle(set_runs(&b.id, None)).unwrap();
        let doomed = s.doom_project(&a.id).unwrap();
        s.delete_rows(&doomed).unwrap();
        assert!(s.run_defaults().unwrap().projects.is_empty());
    }

    #[test]
    fn a_link_is_kept_told_and_gone_with_its_project() {
        let dir = crate::temp::temp_dir("project-links");
        let db = dir.join("t.db");
        let mut s = Store::open(&db).unwrap();
        let a = new_project(&mut s, "A").id;
        let other = ProjectId("on-another-computer".into());
        let set = |linked: &[&ProjectId], rev, carried| Request::SetProjectLink {
            project_id: a.clone(),
            linked: linked.iter().map(|p| (*p).clone()).collect(),
            rev,
            carried,
        };
        let now = |s: &Store| {
            let links = s.project_links().unwrap().into_iter();
            let all = links.map(|l| (l.linked.len(), l.rev, l.carried));
            all.collect::<Vec<_>>()
        };
        // Only where nothing was said.
        s.handle(set(&[&other], Some(0), true)).unwrap();
        assert_eq!(now(&s), [(1, 1, true)]);
        // Of two presses the later holds.
        s.handle(set(&[], None, false)).unwrap();
        assert_eq!(now(&s), [(0, 2, false)]);
        // What was waiting since before them changes nothing.
        s.handle(set(&[&other], Some(1), false)).unwrap();
        s.handle(set(&[&other], Some(0), true)).unwrap();
        assert_eq!(now(&s), [(0, 2, false)]);

        let long = ProjectId("x".repeat(LINKED_ID + 1));
        let many = vec![&other; LINKED + 1];
        for bad in [
            set(&[&a], None, false),
            set(&[&long], None, false),
            set(&many, None, false),
        ] {
            assert!(s.handle(bad.clone()).is_err(), "{bad:?}");
        }
        s.handle(Request::RenameProject {
            project_id: a.clone(),
            name: "B".into(),
        })
        .unwrap();
        drop(s);
        let mut s = Store::open(&db).unwrap();
        assert_eq!(now(&s), [(0, 2, false)]);
        let doomed = s.doom_project(&a).unwrap();
        s.delete_rows(&doomed).unwrap();
        assert!(now(&s).is_empty());
        assert!(s.handle(set(&[], None, false)).is_err(), "no such project");
    }

    #[test]
    fn the_extra_switch_stays_with_its_thread_and_harness() {
        let dir = crate::temp::temp_dir("extra-switch");
        let db = dir.join("t.db");
        let mut s = Store::open(&db).unwrap();
        let t = new_project(&mut s, "P").default_thread_id;
        let turn = |thread_id: &ThreadId, on| Request::SetThreadExtra {
            thread_id: thread_id.clone(),
            on,
        };
        let on = |s: &Store| {
            let mut ids = s.run_defaults().unwrap().extra;
            ids.sort_by(|a, b| a.0.cmp(&b.0));
            ids
        };
        let sorted = |ids: &[&ThreadId]| {
            let mut ids: Vec<ThreadId> = ids.iter().map(|t| (*t).clone()).collect();
            ids.sort_by(|a, b| a.0.cmp(&b.0));
            ids
        };
        assert!(s.handle(turn(&ThreadId("gone".into()), true)).is_err());
        s.handle(turn(&t, true)).unwrap();
        s.handle(turn(&t, true)).unwrap();
        drop(s);
        let mut s = Store::open(&db).unwrap();
        assert_eq!(on(&s), std::slice::from_ref(&t));
        // What the user starts has it too; a side chat and an agent's child never do.
        let child = |s: &mut Store, origin| {
            let made = s.child_thread(&t, origin, "Kid".into(), None, None, false);
            let Ok(Response::Thread(kid)) = made else {
                panic!("child")
            };
            kid.id
        };
        let fork = child(&mut s, ThreadOrigin::Fork);
        let spawn = child(&mut s, ThreadOrigin::Spawn);
        child(&mut s, ThreadOrigin::Side);
        s.agent_child(&t, "Kid".into(), None, false, Default::default())
            .unwrap();
        assert_eq!(on(&s), sorted(&[&t, &fork, &spawn]));
        // Another model of the same harness keeps it, another harness does not.
        let pick = |provider| Request::SetThreadProvider {
            thread_id: t.clone(),
            provider,
            model: Some("m".into()),
        };
        s.handle(pick(Provider::ClaudeCode)).unwrap();
        assert_eq!(on(&s), sorted(&[&t, &fork, &spawn]));
        s.handle(pick(Provider::Codex)).unwrap();
        assert_eq!(on(&s), sorted(&[&fork, &spawn]));
        s.handle(turn(&fork, false)).unwrap();
        let doomed = s.doom_thread(&spawn).unwrap();
        s.delete_rows(&doomed).unwrap();
        assert!(on(&s).is_empty());
    }

    /// Each change is told on the channel whose slow listeners are cut off, not on the one that
    /// drops what they miss.
    #[test]
    fn every_change_of_the_run_defaults_is_told() {
        let dir = crate::temp::temp_dir("run-defaults-told");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let p = new_project(&mut s, "P");
        let t = p.default_thread_id.clone();
        let mut seen = s.attach(None).unwrap();
        let mut told = |s: &Store| {
            let Ok(EphemeralEvent::RunDefaults(d)) = seen.kept_changes.try_recv() else {
                panic!("nothing told")
            };
            assert_eq!(d, s.run_defaults().unwrap());
            assert!(seen.kept_changes.try_recv().is_err(), "told twice");
            assert!(seen.ephemeral.try_recv().is_err());
        };
        s.handle(set_runs(&p.id, Some(runs("m")))).unwrap();
        told(&s);
        s.handle(Request::SetChildEffort(ChildEffort::Parent))
            .unwrap();
        told(&s);
        let on = true;
        let thread_id = t.clone();
        s.handle(Request::SetThreadExtra { thread_id, on }).unwrap();
        told(&s);
        s.child_thread(&t, ThreadOrigin::Fork, "Kid".into(), None, None, false)
            .unwrap();
        told(&s);
        s.handle(Request::SetThreadProvider {
            thread_id: t,
            provider: Provider::Codex,
            model: None,
        })
        .unwrap();
        told(&s);
        let doomed = s.doom_project(&p.id).unwrap();
        s.delete_rows(&doomed).unwrap();
        told(&s);
    }

    /// What was said in a deleted thread is in no table any more, nor in the file.
    #[test]
    fn a_deleted_threads_texts_are_gone() {
        let dir = crate::temp::temp_dir("store");
        let file = dir.join("t.db");
        let mut s = Store::open(&file).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let Response::Thread(gone) = s
            .handle(Request::CreateThread {
                project_id: p.id.clone(),
                title: "secret title".into(),
                provider: Provider::ClaudeCode,
                model: None,
                permission_mode: PermissionMode::Default,
            })
            .unwrap()
        else {
            panic!("thread")
        };
        let before = s.head().unwrap();
        let mut say = |thread: &ThreadId, text: String| {
            s.mutate(|tx, events| {
                let said = Event::MessageAppended {
                    thread_id: thread.clone(),
                    role: Role::User,
                    text,
                    message_id: None,
                };
                record(tx, events, said)
            })
            .unwrap();
        };
        // The other thread's message names the deleted one.
        say(&p.default_thread_id, format!("about {}", gone.id.0));
        say(&gone.id, "a secret text quicksilver".into());
        s.hold_queue(&gone.id, true).unwrap();

        let last = s.head().unwrap();
        let doomed = s.doom_thread(&gone.id).unwrap();
        s.delete_rows(&doomed).unwrap();
        while s.tend_index().unwrap() {}
        let log = s.events_after(before).unwrap();
        assert!(matches!(&log[..], [
            (_, Event::MessageAppended { thread_id, .. }),
            (seq, Event::ThreadDeleted { .. }),
        ] if *thread_id == p.default_thread_id && *seq == last + 1));
        let held = |r: &rusqlite::Row<'_>| r.get::<_, i64>(0);
        let held = s.db.query_row("SELECT COUNT(*) FROM queue_hold", [], held);
        assert_eq!(held.unwrap(), 0);
        drop(s);
        let bytes = std::fs::read(&file).unwrap();
        let has = |text: &str| bytes.windows(text.len()).any(|w| w == text.as_bytes());
        assert!(has("about ") && !has("a secret text") && !has("secret title"));
        // Nor are its words in the index of the search.
        assert!(!has("quicksilver"));
    }

    #[test]
    fn a_side_chat_that_leaves_grok_only_reads() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        for to in [Provider::ClaudeCode, Provider::Codex, Provider::OpenCode] {
            let made = s.side_chat(&p.default_thread_id, "why?".into(), Provider::Grok);
            let Ok(Response::Thread(side)) = made else {
                panic!("thread")
            };
            s.set_provider(side.id.clone(), Provider::Grok, None, None)
                .unwrap();
            assert_eq!(s.ctx(&side.id).unwrap().thread.tools, None);
            s.set_provider(side.id.clone(), to, None, None).unwrap();
            let now = s.ctx(&side.id).unwrap().thread;
            assert_eq!((now.provider, now.tools), (to, Some(Vec::new())));
        }
        // Another thread keeps what it has.
        let id = p.default_thread_id;
        s.set_provider(id.clone(), Provider::Codex, None, None)
            .unwrap();
        assert_eq!(s.ctx(&id).unwrap().thread.tools, None);
    }

    #[test]
    fn mcp_tokens_go_with_their_thread() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let Response::Project(p) = s
            .handle(Request::AddProject {
                path: dir.to_string_lossy().into_owned(),
            })
            .unwrap()
        else {
            panic!("project")
        };
        let Response::Thread(t) = s
            .handle(Request::CreateThread {
                project_id: p.id,
                title: "T".into(),
                provider: Provider::ClaudeCode,
                model: None,
                permission_mode: PermissionMode::Default,
            })
            .unwrap()
        else {
            panic!("thread")
        };
        let put = |s: &Store, tok: &str, id: &str| {
            s.db.execute(
                "INSERT INTO config(key, value) VALUES (?1, ?2)",
                params![format!("mcp:{tok}"), id],
            )
            .unwrap();
        };
        put(&s, "live", &t.id.0);
        put(&s, "orphan", "gone");
        drop(s);

        // Reopening drops tokens of threads that no longer exist.
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        assert_eq!(s.mcp_thread("live"), Some(t.id.clone()));
        assert_eq!(s.mcp_thread("orphan"), None);

        // Deleting the thread drops its token.
        let doomed = s.doom_thread(&t.id).unwrap();
        s.delete_rows(&doomed).unwrap();
        assert_eq!(s.mcp_thread("live"), None);
    }

    #[test]
    fn timeline_carries_plan_and_call_times() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let Response::Project(p) = s
            .handle(Request::AddProject {
                path: dir.to_string_lossy().into_owned(),
            })
            .unwrap()
        else {
            panic!("project")
        };
        let t = p.default_thread_id;
        let entries = vec![PlanEntry {
            content: "step".into(),
            status: PlanStatus::InProgress,
        }];
        s.emit(
            &t,
            None,
            vec![
                Event::ToolCallStarted {
                    thread_id: t.clone(),
                    call_id: "c".into(),
                    name: "Bash".into(),
                    input_summary: String::new(),
                    input_json: String::new(),
                },
                Event::ToolCallFinished {
                    thread_id: t.clone(),
                    call_id: "c".into(),
                    ok: true,
                    output_excerpt: String::new(),
                },
                Event::PlanUpdated {
                    thread_id: t.clone(),
                    entries: entries.clone(),
                },
            ],
        )
        .unwrap();
        // A later update replaces the entries but keeps where the plan first appeared.
        let entries2 = vec![PlanEntry {
            content: "step".into(),
            status: PlanStatus::Completed,
        }];
        s.emit(
            &t,
            None,
            vec![Event::PlanUpdated {
                thread_id: t.clone(),
                entries: entries2.clone(),
            }],
        )
        .unwrap();
        let Response::Timeline(tl) = s
            .handle(Request::GetTimeline {
                thread_id: t.clone(),
            })
            .unwrap()
        else {
            panic!("timeline")
        };
        assert_eq!(tl.plan, Some(entries2));
        assert_eq!(tl.plan_after_message_id, Some(0));
        let _ = entries;
        let c = &tl.tool_calls[0];
        assert!(c.started_at > 0 && c.finished_at.is_some_and(|f| f >= c.started_at));
        // An unreadable plan row is left out; the timeline still loads.
        s.db.execute("UPDATE plans SET entries = x'ff'", [])
            .unwrap();
        let Response::Timeline(tl) = s.handle(Request::GetTimeline { thread_id: t }).unwrap()
        else {
            panic!("timeline")
        };
        assert_eq!(tl.plan, None);
        assert_eq!(tl.tool_calls.len(), 1);
    }

    #[test]
    fn timeline_pages_back_from_the_newest() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let Response::Project(p) = s
            .handle(Request::AddProject {
                path: dir.to_string_lossy().into_owned(),
            })
            .unwrap()
        else {
            panic!("project")
        };
        let t = p.default_thread_id;
        let msg = |role, text: &str| Event::MessageAppended {
            thread_id: t.clone(),
            role,
            text: text.into(),
            message_id: None,
        };
        let call = |id: &str| Event::ToolCallStarted {
            thread_id: t.clone(),
            call_id: id.into(),
            name: "Bash".into(),
            input_summary: String::new(),
            input_json: String::new(),
        };
        let events = vec![
            call("c0"),
            msg(Role::User, "u1"),
            call("c1"),
            msg(Role::Assistant, "a1"),
            msg(Role::User, "u2"),
            call("c2"),
            msg(Role::Assistant, "a2"),
        ];
        s.emit(&t, None, events).unwrap();
        let page = |s: &mut Store, before, limit| {
            let Response::TimelinePage {
                timeline,
                more,
                users_before,
            } = s
                .handle(Request::GetTimelinePage {
                    thread_id: t.clone(),
                    before,
                    limit,
                })
                .unwrap()
            else {
                panic!("page")
            };
            let texts: Vec<String> = timeline.messages.iter().map(|m| m.text.clone()).collect();
            let calls: Vec<String> = timeline
                .tool_calls
                .iter()
                .map(|c| c.call_id.clone())
                .collect();
            (
                texts,
                calls,
                more,
                users_before,
                timeline.messages.first().map(|m| m.id),
            )
        };
        let (texts, calls, more, users, first) = page(&mut s, None, 2);
        assert_eq!(
            (texts, calls, more, users),
            (vec!["u2".into(), "a2".into()], vec!["c2".into()], true, 1)
        );
        let (texts, calls, more, users, _) = page(&mut s, first, 1);
        assert_eq!(
            (texts, calls, more, users),
            (vec!["a1".into()], vec![], true, 1)
        );
        // The oldest page also holds calls made before any message.
        let (texts, calls, more, users, _) = page(&mut s, first, 2);
        assert_eq!(
            (texts, calls, more, users),
            (
                vec!["u1".into(), "a1".into()],
                vec!["c0".into(), "c1".into()],
                false,
                0
            )
        );
        let ids: Vec<i64> = s.messages(&t).unwrap().iter().map(|m| m.id).collect();
        let mut around = |at, before, after| {
            let get = Request::GetTimelineAround {
                thread_id: t.clone(),
                at,
                before,
                after,
            };
            s.handle(get).map(|r| match r {
                Response::TimelinePage {
                    timeline,
                    more,
                    users_before,
                } => {
                    let texts = timeline.messages.into_iter().map(|m| m.text);
                    let calls = timeline.tool_calls.into_iter().map(|c| c.call_id);
                    (
                        texts.chain(calls).collect::<Vec<_>>().join(" "),
                        more,
                        users_before,
                    )
                }
                _ => panic!("page"),
            })
        };
        assert_eq!(around(ids[1], 0, 1), Ok(("a1 u2 c2".into(), true, 1)));
        assert_eq!(around(ids[1], 9, 0), Ok(("u1 a1 c0 c1".into(), false, 0)));
        // At the end there is less behind it, and not more before it.
        assert_eq!(
            around(ids[3], 1, u32::MAX),
            Ok(("u2 a2 c2".into(), true, 1))
        );
        assert_eq!(
            around(ids[3] + 1, 1, 1).unwrap_err().code,
            ErrorCode::NotFound
        );
    }

    #[test]
    fn overview_lists_turns_and_approval_waits() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let Response::Project(p) = s
            .handle(Request::AddProject {
                path: dir.to_string_lossy().into_owned(),
            })
            .unwrap()
        else {
            panic!("project")
        };
        let t = p.default_thread_id;
        let overview = |s: &mut Store, since| match s.handle(Request::Overview { since }).unwrap() {
            Response::Overview(v) => v,
            _ => panic!("overview"),
        };
        assert!(overview(&mut s, 0).is_empty());
        let (_, turn) = s.begin_turn(&t, "hi").unwrap();
        let approval = |id: &str| Event::ApprovalRequested {
            thread_id: t.clone(),
            approval_id: ApprovalId(id.into()),
            tool_name: "Bash".into(),
            input_summary: String::new(),
            input_json: String::new(),
            call_id: None,
        };
        s.emit(&t, None, vec![approval("a1"), approval("a2")])
            .unwrap();
        s.emit(
            &t,
            None,
            vec![Event::ApprovalResolved {
                approval_id: ApprovalId("a1".into()),
                decision: ApprovalDecision::AllowOnce,
                thread_id: t.clone(),
            }],
        )
        .unwrap();
        let v = overview(&mut s, 0);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].turns.len(), 1);
        assert!(v[0].turns[0].finished_at.is_none());
        assert!(v[0].waits[0].ended_at.is_some());
        assert!(v[0].waits[1].ended_at.is_none());
        // Ending the turn closes the approval it dropped.
        s.finish_turn(&t, &turn, true, None, (0, 0, 0), None, None, Vec::new())
            .unwrap();
        let v = overview(&mut s, 0);
        assert!(v[0].waits.iter().all(|w| w.ended_at.is_some()));
        assert!(overview(&mut s, now_ms() + 60_000).is_empty());
    }

    #[test]
    fn a_renamed_project_takes_its_untitled_main_thread_along() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let rename = |s: &mut Store, id: &ProjectId, name: &str| {
            s.handle(Request::RenameProject {
                project_id: id.clone(),
                name: name.into(),
            })
        };
        let now = |s: &Store| {
            let mut projects = s.projects().unwrap().into_iter();
            let project = projects.find(|q| q.id == p.id).unwrap();
            assert_eq!(project.path, p.path);
            let main = s.ctx(&p.default_thread_id).unwrap().thread.title;
            (project.name, main)
        };
        let both = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        rename(&mut s, &p.id, "  Shop ").unwrap();
        assert_eq!(now(&s), both("Shop", "Shop"));
        // A title that the user gave stays.
        s.handle(Request::RenameThread {
            thread_id: p.default_thread_id.clone(),
            title: "Plans".into(),
        })
        .unwrap();
        rename(&mut s, &p.id, "Store").unwrap();
        assert_eq!(now(&s), both("Store", "Plans"));
        assert!(rename(&mut s, &p.id, " ").is_err());
        // Neither an unknown project nor "No project" has a name to change.
        let none = s.projects().unwrap().into_iter();
        let none = none.filter(|q| q.main_thread().is_none()).map(|q| q.id);
        for id in none.chain([ProjectId("nope".into())]) {
            assert!(rename(&mut s, &id, "x").is_err());
        }
    }

    #[test]
    fn rename_thread_updates_title_and_broadcasts() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let Response::Project(p) = s
            .handle(Request::AddProject {
                path: dir.to_string_lossy().into_owned(),
            })
            .unwrap()
        else {
            panic!("project")
        };
        let t = p.default_thread_id;
        let mut rx = s.bus.subscribe();
        let rename = |s: &mut Store, title: &str| {
            s.handle(Request::RenameThread {
                thread_id: t.clone(),
                title: title.into(),
            })
        };
        assert!(matches!(rename(&mut s, "  New name "), Ok(Response::Ok)));
        let Ok((_, Event::ThreadUpdated(th))) = rx.try_recv() else {
            panic!("no ThreadUpdated")
        };
        assert_eq!(th.title, "New name");
        assert!(rename(&mut s, "   ").is_err());
        let missing = s.handle(Request::RenameThread {
            thread_id: ThreadId("nope".into()),
            title: "x".into(),
        });
        assert!(missing.is_err());
    }

    /// An automation can start its threads in "No project", which has no main thread to take the
    /// harness from.
    #[test]
    fn an_automation_starts_a_thread_with_no_project() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let none = s.projects().unwrap().pop().unwrap();
        assert!(none.main_thread().is_none());
        let t = s.new_top_thread(&none.id, "Daily".into()).unwrap();
        assert!(matches!(t.workspace, Workspace::Folder { .. }));
    }

    #[test]
    fn a_project_needs_no_folder() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let mut make = |name: &str| {
            let name = name.to_owned();
            match s.handle(Request::NewProject { name }) {
                Ok(Response::Project(p)) => Some(p),
                _ => None,
            }
        };
        assert_eq!((make("  "), make("\u{1b}\n")), (None, None));
        // Two of them, of one name.
        let (p, q) = (make(" Trip ").unwrap(), make("Trip").unwrap());
        assert_eq!((p.name.as_str(), p.folder()), ("Trip", None));
        assert!(p.path.is_empty() && s.projects().unwrap()[..2] == [p.clone(), q.clone()]);
        let own = |s: &Store, id: &ThreadId| {
            let ctx = s.ctx(id).unwrap();
            let Workspace::Folder { path } = &ctx.thread.workspace else {
                panic!("{:?}", ctx.thread)
            };
            assert!(Path::new(path).is_dir() && path == &ctx.cwd);
            assert!(!ctx.thread.projectless());
            path.clone()
        };
        let main = p.default_thread_id.clone();
        let t = s.new_top_thread(&p.id, "Hotels".into()).unwrap().id;
        assert_ne!(own(&s, &main), own(&s, &t));
        assert_eq!(s.ctx(&t).unwrap().folders, [""; 0]);
        let to = MessageTo::New(p.id.clone());
        assert_eq!(s.workspace_of(&to).unwrap(), None);

        // The first folder it gets is the one where new threads start.
        let (a, b) = (dir.join("a"), dir.join("b"));
        let text = |p: &Path| {
            std::fs::create_dir_all(p).unwrap();
            let p = crate::folders::canonical(p).unwrap();
            p.to_string_lossy().into_owned()
        };
        let (a, b) = (text(&a), text(&b));
        let set = |id: &ProjectId, folders: &[&String]| Request::SetProjectFolders {
            project_id: id.clone(),
            folders: folders.iter().map(|f| f.to_string()).collect(),
        };
        s.handle(set(&p.id, &[])).unwrap();
        assert_eq!(s.projects().unwrap()[0].folder(), None);
        s.handle(set(&p.id, &[&a, &b])).unwrap();
        let now = s.projects().unwrap().remove(0);
        assert_eq!(
            (now.folder(), &now.folders),
            (Some(a.as_str()), &vec![b.clone()])
        );
        let new = s.new_top_thread(&p.id, "Code".into()).unwrap();
        assert_eq!(new.workspace, Workspace::Main);
        assert_eq!(s.ctx(&new.id).unwrap().cwd, a);
        // Those that are there keep their own, and may work in the project's too.
        let its = own(&s, &t);
        let ctx = s.ctx(&t).unwrap();
        assert_eq!((ctx.folders, ctx.project_path), (vec![a.clone(), b], its));
        // "No project" has a path too, which holds the folders of all threads.
        let none = s.projects().unwrap().pop().unwrap();
        assert!(none.main_thread().is_none() && !none.path.is_empty());
        let loose = s.new_top_thread(&none.id, "Loose".into()).unwrap().id;
        let its = own(&s, &loose);
        let ctx = s.ctx(&loose).unwrap();
        assert_eq!((ctx.folders, ctx.project_path), (vec![], its));
        // Each value is that of its own column.
        let columns =
            "UPDATE threads SET session_id = 'sid', rewind_note = 'note', session_dir = 'sdir'
                   WHERE id = ?1";
        s.db.execute(columns, [&t.0]).unwrap();
        let ctx = s.ctx(&t).unwrap();
        assert_eq!(
            (ctx.session_id.as_deref(), ctx.rewind_note.as_deref()),
            (Some("sid"), Some("note"))
        );
        assert_eq!(ctx.session_dir, "sdir");
        // One without any folder is refused, not run where the server happens to be.
        let lost = "UPDATE threads SET workspace_path = NULL WHERE id = ?1";
        s.db.execute(lost, [&q.default_thread_id.0]).unwrap();
        assert!(s.ctx(&q.default_thread_id).is_err());
        // A name is one short line.
        let long = format!("Trip\n to\u{7} {}", "x".repeat(500));
        let rename = Request::RenameProject {
            project_id: p.id.clone(),
            name: long,
        };
        s.handle(rename).unwrap();
        let name = s.projects().unwrap().remove(0).name;
        assert!(name.starts_with("Trip to xxx") && name.chars().count() == 120);
        // No other project can have the same.
        assert!(s.handle(set(&q.id, &[&a])).is_err());
        assert_eq!(s.projects().unwrap()[1].folder(), None);
    }

    #[test]
    fn orchestrator_is_projectless_and_reaches_everything() {
        let dir = crate::temp::temp_dir("store");
        std::fs::create_dir_all(dir.join("work")).unwrap();
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let Response::Project(p) = s
            .handle(Request::AddProject {
                path: dir.join("work").to_string_lossy().into_owned(),
            })
            .unwrap()
        else {
            panic!("project")
        };
        let Response::Thread(o) = s.handle(Request::Orchestrator).unwrap() else {
            panic!("thread")
        };
        assert!(o.projectless());
        assert_eq!(s.access(&o), AgentAccess::All);
        assert!(dir.join("orchestrator").is_dir());
        let Response::Thread(again) = s.handle(Request::Orchestrator).unwrap() else {
            panic!("thread")
        };
        assert_eq!(again.id, o.id);
        // Never listed as a project.
        let listed = s.projects().unwrap();
        assert!(listed.contains(&p) && listed.iter().all(|p| p.id.0 != ORCHESTRATOR_PROJECT));
        // A child in a real project works there, not in the orchestrator's folder.
        let child = s
            .agent_child(
                &o.id,
                "c".into(),
                Some(p.id.clone()),
                false,
                ChildSetup::default(),
            )
            .unwrap();
        assert_eq!(child.project_id, p.id);
        assert_eq!(s.ctx(&child.id).unwrap().cwd, p.path);
    }

    #[test]
    fn archive_hides_a_tree_but_not_default_threads() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let Response::Project(p) = s
            .handle(Request::AddProject {
                path: dir.to_string_lossy().into_owned(),
            })
            .unwrap()
        else {
            panic!("project")
        };
        let archive = |s: &mut Store, t: &ThreadId, archived| {
            s.handle(Request::ArchiveThread {
                thread_id: t.clone(),
                archived,
            })
        };
        assert!(archive(&mut s, &p.default_thread_id, true).is_err());
        let Response::Thread(t) = s
            .handle(Request::CreateThread {
                project_id: p.id.clone(),
                title: "t".into(),
                provider: Provider::ClaudeCode,
                model: None,
                permission_mode: PermissionMode::Default,
            })
            .unwrap()
        else {
            panic!("thread")
        };
        let Response::Thread(c) = s
            .handle(Request::SpawnThread {
                parent_id: t.id.clone(),
                title: "c".into(),
                worktree: false,
                base: None,
            })
            .unwrap()
        else {
            panic!("child")
        };
        archive(&mut s, &t.id, true).unwrap();
        assert!(s.ctx(&t.id).unwrap().thread.archived);
        assert!(s.ctx(&c.id).unwrap().thread.archived);
        archive(&mut s, &t.id, false).unwrap();
        assert!(!s.ctx(&c.id).unwrap().thread.archived);
        // Its fork has a row of its own in the list, and stays there.
        let Response::Thread(fork) = s
            .child_thread(&t.id, ThreadOrigin::Fork, "f".into(), None, None, false)
            .unwrap()
        else {
            panic!("fork")
        };
        archive(&mut s, &t.id, true).unwrap();
        assert!(s.ctx(&c.id).unwrap().thread.archived);
        assert!(!s.ctx(&fork.id).unwrap().thread.archived);
    }

    #[test]
    fn settle_reopens_on_a_new_turn_and_archives_later() {
        let dir = crate::temp::temp_dir("store");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let Response::Project(p) = s
            .handle(Request::AddProject {
                path: dir.to_string_lossy().into_owned(),
            })
            .unwrap()
        else {
            panic!("project")
        };
        let Response::Thread(t) = s
            .handle(Request::CreateThread {
                project_id: p.id.clone(),
                title: "t".into(),
                provider: Provider::ClaudeCode,
                model: None,
                permission_mode: PermissionMode::Default,
            })
            .unwrap()
        else {
            panic!("thread")
        };
        let Response::Thread(c) = s
            .handle(Request::SpawnThread {
                parent_id: t.id.clone(),
                title: "c".into(),
                worktree: false,
                base: None,
            })
            .unwrap()
        else {
            panic!("child")
        };
        let settle = |s: &mut Store, t: &ThreadId, settled| {
            s.handle(Request::SettleThread {
                thread_id: t.clone(),
                settled,
            })
            .unwrap();
        };
        let settled = |s: &Store, t: &ThreadId| s.ctx(t).unwrap().thread.settled_at;
        settle(&mut s, &t.id, true);
        // Protected: the default thread is never settled.
        let main = Request::SettleThread {
            thread_id: p.default_thread_id.clone(),
            settled: true,
        };
        assert!(s.handle(main).is_err());
        let at = settled(&s, &c.id).expect("child settled too");
        // A pin keeps its first time; one-main-thread mode pins the main thread.
        let pinned = |s: &Store, t: &ThreadId| s.ctx(t).unwrap().thread.pinned_at;
        let pin = |s: &mut Store, t: &ThreadId, pinned| {
            s.handle(Request::PinThread {
                thread_id: t.clone(),
                pinned,
            })
            .unwrap();
        };
        pin(&mut s, &t.id, true);
        let first = pinned(&s, &t.id).expect("pinned");
        pin(&mut s, &t.id, true);
        assert_eq!(pinned(&s, &t.id), Some(first));
        pin(&mut s, &t.id, false);
        assert_eq!(pinned(&s, &t.id), None);
        assert!(!s.single_main(&p.default_thread_id));
        s.handle(Request::SetProjectSingleThread {
            project_id: p.id.clone(),
            on: true,
        })
        .unwrap();
        assert!(s.single_main(&p.default_thread_id) && !s.single_main(&t.id));
        assert!(pinned(&s, &p.default_thread_id).is_some());
        assert!(s.projects().unwrap()[0].single_thread);
        // Re-settling keeps the first time.
        settle(&mut s, &t.id, true);
        assert_eq!(settled(&s, &c.id), Some(at));
        // A new turn reopens only that thread.
        s.begin_turn(&c.id, "more").unwrap();
        assert_eq!(settled(&s, &c.id), None);
        assert!(settled(&s, &t.id).is_some());
        // Too soon, then old enough; the default thread and the working child stay.
        let day = 86_400_000;
        assert_eq!(s.auto_archive(at + day).unwrap(), 0);
        assert_eq!(s.auto_archive(at + 8 * day).unwrap(), 1);
        assert!(s.ctx(&t.id).unwrap().thread.archived);
        assert!(!s.ctx(&c.id).unwrap().thread.archived);
        assert!(!s.ctx(&p.default_thread_id).unwrap().thread.archived);
        // Restored, it waits its days again.
        let long_ago = params![t.id.0, at - 8 * day];
        s.db.execute("UPDATE threads SET settled_at = ?2 WHERE id = ?1", long_ago)
            .unwrap();
        s.handle(Request::ArchiveThread {
            thread_id: t.id.clone(),
            archived: false,
        })
        .unwrap();
        assert!(settled(&s, &t.id).is_some());
        assert_eq!(s.auto_archive(at + day).unwrap(), 0);
        // Off.
        settle(&mut s, &t.id, false);
        settle(&mut s, &t.id, true);
        s.handle(Request::SetAutoArchive { days: 0 }).unwrap();
        let t2 = settled(&s, &t.id).unwrap();
        assert_eq!(s.auto_archive(t2 + 100 * day).unwrap(), 0);
        // New work restores an archived thread.
        s.handle(Request::SetAutoArchive { days: 1 }).unwrap();
        assert_eq!(s.auto_archive(t2 + 100 * day).unwrap(), 1);
        s.begin_turn(&t.id, "again").unwrap();
        assert!(!s.ctx(&t.id).unwrap().thread.archived);
    }

    /// A number that SQLite would give again breaks the order after a move, and loses a popped
    /// prompt that is put back.
    #[test]
    fn a_queue_number_is_never_used_again() {
        let dir = crate::temp::temp_dir("store");
        let a = ThreadId("a".into());
        {
            let s = Store::open(&dir.join("t.db")).unwrap();
            // As an older version left it: no counter.
            let old = "INSERT INTO prompt_queue(thread_id, text, ord) VALUES ('a', 'old', 7)";
            s.db.execute(old, []).unwrap();
            s.db.execute("DELETE FROM config WHERE key = 'queue_seq'", [])
                .unwrap();
        }
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let (old, queued) = s.pop_prompt(&a, false).unwrap().unwrap();
        s.queue_prompt(&a, "new", false).unwrap();
        let new = s.first_queued(&a).unwrap();
        assert!(new > 7 && new > old.id, "{new}");
        s.requeue(&old, queued).unwrap();
        assert_eq!(s.pop_prompt(&a, false).unwrap().unwrap().0, old);
        assert_eq!(s.pop_prompt(&a, false).unwrap().unwrap().0.id, new);
        s.queue_first(&a, "first", false, false, 0).unwrap();
        assert!(s.first_queued(&a).unwrap() > new);
    }

    #[test]
    fn prompt_queue_and_auto_turns_survive_a_reopen() {
        let dir = crate::temp::temp_dir("store");
        let (a, b) = (ThreadId("a".into()), ThreadId("b".into()));
        {
            let mut s = Store::open(&dir.join("t.db")).unwrap();
            s.queue_prompt(&a, "one", true).unwrap();
            s.queue_prompt(&a, "two", false).unwrap();
            s.queue_prompt(&b, "other", false).unwrap();
            s.charge_auto(&a).unwrap();
            s.charge_auto(&a).unwrap();
        }
        let s = Store::open(&dir.join("t.db")).unwrap();
        let mut queued = s.queued_threads().unwrap();
        queued.sort_by(|x, y| x.0.cmp(&y.0));
        assert_eq!(queued, [a.clone(), b.clone()]);
        assert_eq!(s.snapshot().unwrap().queued.len(), 3);
        // Held (a failed turn, kept over a reopen): the user's prompt stays, the one behind
        // it goes.
        s.hold_queue(&a, true).unwrap();
        drop(s);
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        assert!(s.queue_held(&a) && s.has_queued(&a));
        let two = s.pop_prompt(&a, false).unwrap().unwrap().0;
        assert_eq!((two.text.as_str(), two.user), ("two", false));
        assert_eq!(s.pop_prompt(&a, false).unwrap(), None);
        assert!(!s.has_queued(&a));
        s.hold_queue(&a, false).unwrap();
        assert!(s.has_queued(&a));
        let (one, queued) = s.pop_prompt(&a, false).unwrap().unwrap();
        assert_eq!((one.text.as_str(), one.user), ("one", true));
        // A prompt put back goes before the rest, with its id.
        s.requeue(&one, queued).unwrap();
        assert_eq!(s.pop_prompt(&a, false).unwrap(), Some((one, queued)));
        assert_eq!(s.pop_prompt(&a, false).unwrap(), None);
        assert!(!s.has_queued(&a) && s.has_queued(&b));
        let other = s.snapshot().unwrap().queued.remove(0);
        assert!(s.cancel_queued(&a, other.id).is_err());
        s.cancel_queued(&b, other.id).unwrap();
        assert!(!s.has_queued(&b));
        assert_eq!(s.auto_turns(&a).unwrap(), Some(2));
        s.user_wrote(&a).unwrap();
        assert_eq!(s.auto_turns(&a).unwrap(), None);
    }

    #[test]
    fn a_chain_of_new_threads_spends_one_budget() {
        let dir = crate::temp::temp_dir("store");
        let s = Store::open(&dir.join("t.db")).unwrap();
        let mut from = ThreadId("start".into());
        let mut sent = 0;
        for i in 0..100 {
            let next = ThreadId(format!("child-{i}"));
            s.carry_auto(&from, &next).unwrap();
            if s.charge_auto(&next).is_err() {
                break;
            }
            sent += 1;
            from = next;
        }
        assert_eq!(sent, MAX_AUTO_TURNS);
    }

    #[test]
    fn the_user_writing_resets_the_threads_below_only() {
        let dir = crate::temp::temp_dir("store");
        let db = dir.join("t.db");
        let mut s = Store::open(&db).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let top = p.default_thread_id;
        let spawn = |s: &mut Store, parent: &ThreadId| {
            let req = Request::SpawnThread {
                parent_id: parent.clone(),
                title: "c".into(),
                worktree: false,
                base: None,
            };
            let Response::Thread(t) = s.handle(req).unwrap() else {
                panic!("thread")
            };
            t.id
        };
        let child = spawn(&mut s, &top);
        let sibling = spawn(&mut s, &top);
        let grandchild = spawn(&mut s, &child);
        let all = [&top, &child, &sibling, &grandchild];
        let spend = |s: &Store| {
            for t in all {
                while s.charge_auto(t).is_ok() {}
            }
        };
        let open = |s: &Store| all.map(|t| s.auto_turns(t).unwrap().is_none());

        spend(&s);
        drop(s);
        let mut s = Store::open(&db).unwrap();
        assert!(all.iter().all(|t| s.charge_auto(t).is_err()), "a restart");
        s.user_wrote(&grandchild).unwrap();
        assert_eq!(open(&s), [false, false, false, true]);
        spend(&s);
        s.user_wrote(&sibling).unwrap();
        assert_eq!(open(&s), [false, false, true, false]);
        spend(&s);
        s.user_wrote(&child).unwrap();
        assert_eq!(open(&s), [false, true, false, true]);
        spend(&s);
        s.user_sent_on(&top).unwrap();
        assert_eq!(open(&s), [true, false, false, false]);
        spend(&s);
        s.user_wrote(&top).unwrap();
        assert_eq!(open(&s), [true; 4]);
        assert_eq!(s.charge_auto(&grandchild).unwrap(), 1);

        // Not through a fork or a side chat, but from one down.
        for origin in [ThreadOrigin::Fork, ThreadOrigin::Side] {
            s.db.execute(
                "UPDATE threads SET origin = ?2 WHERE id = ?1",
                params![child.0, origin_to_i(origin)],
            )
            .unwrap();
            spend(&s);
            s.user_wrote(&top).unwrap();
            assert_eq!(open(&s), [true, false, true, false], "{origin:?}");
            s.user_wrote(&child).unwrap();
            assert_eq!(open(&s), [true; 4], "{origin:?}");
        }
    }
}
