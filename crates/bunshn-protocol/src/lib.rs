//! Wire protocol shared by the Bunshn server and clients.
//!
//! Frames are a `u32` little-endian length prefix followed by `postcard` bytes.
//! postcard encodes enum variants and struct fields by position, so changes are
//! append-only: add new variants and fields at the end, never reorder, rename
//! or remove.

#![forbid(unsafe_code)]

mod frame;
mod limit;
mod passed;
mod report;
mod settling;
mod version;

pub use frame::{
    FrameError, MAX_FRAME, decode, decode_payload, encode, read_frame, read_frame_within,
    read_payload, response_id, welcome_protocol, write_frame,
};
pub use limit::Refusal;
pub use passed::{PASSED_ON, PassedOn};
pub use report::{ChildReport, Document, answers as report_answers, answers_in, not_ours};
pub use settling::{is_main, one_main, settled_with};
pub use version::Version;

use serde::{Deserialize, Serialize};

/// No release speaks 24.
pub const PROTOCOL_VERSION: u32 = 40;

/// The system message the server records when `/clear` empties a thread's context: the agent knows
/// nothing from before it.
pub const CONTEXT_CLEARED: &str = "Context cleared";
/// The `message_id` of a user message that steered a running turn (`SteerPrompt`). It starts no
/// turn: whoever pairs the n-th user message with the n-th turn skips it (appended, v15).
pub const STEERED: &str = "steer";
/// Before the number of a handoff (`HandedOver::id`) in the `message_id` of the system message that
/// says an agent got the conversation. Its text says the same in plain words (appended, v16).
pub const HANDOFF: &str = "handoff:";
/// The `message_id` of a system message about the thread's goal: how a round ended, or the goal
/// (appended, v31).
pub const GOAL_NOTE: &str = "goal";
/// Before the number of a card (`NoteCard::id`) in the `message_id` of the system message that says
/// what an agent did with a note. Its text says the same in plain words (appended, v36).
pub const NOTE: &str = "note:";
/// Default QUIC (UDP) listen address.
pub const DEFAULT_ADDR: &str = "127.0.0.1:7878";
/// QUIC ALPN protocol id.
pub const ALPN: &[u8] = b"bunshn/1";
/// A running server holds an exclusive lock on this file in its data dir, so one data dir has at
/// most one server and a client can tell at once whether one is running.
pub const SERVER_LOCK: &str = "server.lock";
/// The folder in a client's data dir with what no server has yet (`bunshn_client::here`). An
/// update keeps a copy of it, as of the database.
pub const UNSENT_HERE: &str = "unsent-here";
/// Beside it: the names of the folders that undoing an update set aside, one a line, until the
/// client has told the user.
pub const UNSENT_UNDONE: &str = "unsent-here.undone";

/// Where `UNSENT_HERE` goes when it must make room and nothing may be lost: a name that is free.
pub fn unsent_aside(data_dir: &std::path::Path) -> std::path::PathBuf {
    let mut n = 1;
    loop {
        let aside = data_dir.join(format!("{UNSENT_HERE}-unread-{n}"));
        if !aside.exists() {
            return aside;
        }
        n += 1;
    }
}

/// Application close codes used when the server rejects a connection.
pub mod close {
    pub const UNAUTHORIZED: u32 = 1;
    pub const VERSION_MISMATCH: u32 = 2;
    pub const BAD_HELLO: u32 = 3;
    pub const LAGGED: u32 = 4;
    /// No hello in time; before protocol 18 that was `BAD_HELLO` too.
    pub const HELLO_LATE: u32 = 5;
}

/// Why a server of protocol `server` refuses a client of protocol `client`, in words for the
/// client's user. Sent as the QUIC close reason and in the `--stdio` refusal frame.
pub fn version_mismatch(server: u32, client: u32) -> String {
    let fix = if server > client {
        "update this app"
    } else {
        "update bunshn-server"
    };
    format!("Server speaks protocol {server}, this app {client}: {fix}")
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProjectId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ThreadId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TurnId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ApprovalId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    /// Empty for a project without a folder (v25): each of its threads has one of its own
    /// ([`Workspace::Folder`]). See [`Self::folder`].
    pub path: String,
    pub name: String,
    /// The project's always-present default thread (PLAN §9); empty only for "No project"
    /// (see [`Self::main_thread`]).
    pub default_thread_id: ThreadId,
    /// The project keeps one main thread (its default thread); work runs in sub-threads of it.
    pub single_thread: bool,
    /// More folders its agents work in beside `path`, e.g. the project's other repositories.
    pub folders: Vec<String>,
    /// The user's standing instructions for the project's agents, put before the prompts of its
    /// threads (not slash commands); empty is none.
    pub steering: String,
    /// The commands the user saved, in their order (appended, v26).
    pub actions: Vec<ProjectAction>,
    /// What each new worktree gets before its thread starts (appended, v27).
    pub setup: ProjectSetup,
    /// How `UpdateFromBase` and `Pull` bring commits in (appended, v39).
    pub update_method: UpdateMethod,
}

/// What becomes of a branch's own commits when others come in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdateMethod {
    #[default]
    Merge,
    /// They are made again on top. Merged all the same where that would harm somebody
    /// (`BranchList::merges_why`).
    Rebase,
}

/// How a new worktree of a project gets ready, beside the actions that run in each.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSetup {
    /// The files that git ignores to copy from the project's folder, as lines of a `.gitignore`:
    /// ".env*". A `.worktreeinclude` in the repository counts instead.
    pub copy: Vec<String>,
}

/// The most entries of `ProjectSetup.copy`, and the most characters of one.
pub const MAX_COPY_PATTERNS: usize = 50;
pub const MAX_COPY_PATTERN: usize = 200;

/// A command of a project that the user saved under a name, and runs with a press. No agent can
/// add, change or run one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectAction {
    /// Used once in its project, whatever the case.
    pub name: String,
    /// One line for the shell that `Request::Run` commands have too.
    pub run: String,
    /// It also runs by itself in every new worktree, before the thread's first message goes to
    /// the agent (appended, v27).
    #[serde(default)]
    pub new_worktree: bool,
}

/// Where a repository keeps the actions it brings, from the top of the thread's folder:
/// `{"version": 1, "actions": [{"name": "Test", "run": "cargo test", "newWorktree": false}]}`.
pub const SHARED_ACTIONS_FILE: &str = ".bunshn/actions.json";

/// What the file `SHARED_ACTIONS_FILE` of a thread's folder holds now. None of it runs until the
/// user trusts exactly this content.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedActions {
    /// The SHA-256 of the file, for `Request::TrustActions`. Empty without a file.
    pub version: String,
    /// All its commands, exactly as they would run. One with the name of an action of the user's
    /// own never does.
    pub actions: Vec<ProjectAction>,
    /// Why the file offers nothing: what is wrong with it.
    pub mistake: Option<String>,
    pub trusted: bool,
    /// Unless `trusted`: the version that was trusted last, to show what changed since.
    pub last: Option<TrustedActions>,
    /// Whether this client may trust them: only one on the server's own machine.
    pub may_trust: bool,
}

/// A version of the file that the user trusted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedActions {
    pub actions: Vec<ProjectAction>,
    /// Unix ms.
    pub at: i64,
}

/// The most actions of a project, and the most characters of a name and of a command.
pub const MAX_ACTIONS: usize = 50;
pub const MAX_ACTION_NAME: usize = 40;
pub const MAX_ACTION_RUN: usize = 2000;

impl Project {
    /// The project's default thread. Only "No project" has none: the last entry of every server's
    /// list, for threads without a project. Each of those has a folder of its own
    /// ([`Workspace::Folder`]).
    pub fn main_thread(&self) -> Option<&ThreadId> {
        Some(&self.default_thread_id).filter(|id| !id.0.is_empty())
    }

    /// The folder its agents start in, if it has one. "No project" has none.
    pub fn folder(&self) -> Option<&str> {
        (self.main_thread().is_some() && !self.path.is_empty()).then_some(&self.path)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThreadStatus {
    Idle,
    Working,
    /// Blocked on an approval from the user.
    NeedsYou,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provider {
    ClaudeCode,
    OpenCode,
    Codex,
    Grok,
    Antigravity,
}

impl Provider {
    /// It takes a message into its running turn. One that cannot is stopped, and then gets it
    /// (`SteerPrompt`).
    pub fn steers(self) -> bool {
        self != Self::Grok
    }

    /// What its agent is called in a chat.
    pub fn agent(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude",
            Self::OpenCode => "OpenCode",
            Self::Codex => "Codex",
            Self::Grok => "Grok",
            Self::Antigravity => "Antigravity",
        }
    }
}

/// Reasoning effort for a harness call or a thread's turns; each harness maps it to its nearest
/// level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effort {
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PermissionMode {
    #[default]
    Default,
    AcceptEdits,
    Plan,
    BypassPermissions,
    /// A reviewer of the harness decides instead of the user. One without a reviewer (OpenCode)
    /// lets edits and commands that only read run, and asks about the rest.
    Auto,
}

impl PermissionMode {
    /// How much runs without the user; an agent gives a child at most its own.
    pub fn rank(self) -> u8 {
        match self {
            Self::Plan => 0,
            Self::Default => 1,
            Self::AcceptEdits => 2,
            Self::Auto => 3,
            Self::BypassPermissions => 4,
        }
    }
}

/// How a child thread relates to its parent (PLAN §9): `Fork` copies its conversation,
/// `Spawn` starts fresh and reports back, `Agent` (not yet used) is started by an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThreadOrigin {
    Fork,
    Spawn,
    Agent,
    /// A side chat: a fork that answers the user's question about its parent. It only reads,
    /// reports nothing and is no delegated work (appended, v15).
    Side,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub id: ThreadId,
    pub project_id: ProjectId,
    pub title: String,
    /// Unix milliseconds.
    pub created_at: i64,
    /// Unix milliseconds.
    pub updated_at: i64,
    pub status: ThreadStatus,
    pub provider: Provider,
    /// Provider model alias or id; `None` means the provider's default.
    pub model: Option<String>,
    pub permission_mode: PermissionMode,
    pub parent_id: Option<ThreadId>,
    pub origin: Option<ThreadOrigin>,
    /// Where the thread's agent runs: the project's main checkout or its own git worktree.
    pub workspace: Workspace,
    /// Current branch of the thread's checkout; `None` when not a git repository, detached, or
    /// not yet read (the server refreshes it on thread creation, after turns and git actions).
    pub branch: Option<String>,
    /// The pull request created for this thread, if any.
    pub pr: Option<PrInfo>,
    /// The harness agent (an ACP session mode, e.g. an OpenCode agent) picked for this thread;
    /// `None` uses the harness default. Cleared when the harness changes.
    pub agent: Option<String>,
    /// How far the thread's agent may reach through the Bunshn MCP tools; `None` is the default
    /// for its kind (see `AgentAccess::default_for`).
    pub agent_access: Option<AgentAccess>,
    /// When a child this thread spawned finishes a turn, send the child's report to this
    /// thread's agent as its next prompt.
    pub auto_continue: bool,
    /// Archived: done with, hidden from the sidebar unless asked for. Default and orchestrator
    /// threads cannot be archived.
    pub archived: bool,
    /// When the thread was settled (marked done, before archival), Unix milliseconds; `None`
    /// while active. A new turn clears it; settled threads archive after the server's
    /// auto-archive delay.
    pub settled_at: Option<i64>,
    /// Reasoning effort for the thread's turns; `None` is the harness default. Each harness maps
    /// it to its nearest level.
    pub effort: Option<Effort>,
    /// When the user pinned the thread, Unix milliseconds; `None` when not pinned. Pinned
    /// threads keep their place at the top of a list, oldest pin first.
    pub pinned_at: Option<i64>,
    /// The only tools its agent has beyond those that read, when the agent that started it set
    /// limits: `edit`, `shell`, `web`, a Bunshn tool, `server__tool` or `server__*`. Its children
    /// have them too. `None` is no limit.
    pub tools: Option<Vec<String>>,
    /// The thread's agent does not know the conversation, and gets it from Bunshn with the next
    /// message: why (`Request::PreviewHandoff`). `None` once the agent has answered (appended,
    /// v16).
    pub handoff: Option<HandoffReason>,
    /// When its agent finished without the user having looked since (`Request::MarkRead`), Unix
    /// milliseconds. A new turn clears it. Always `None` for side chats (appended, v18).
    pub unread_at: Option<i64>,
}

/// Why an agent gets the conversation from Bunshn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HandoffReason {
    /// The thread went to another harness.
    Harness,
    /// The harness no longer has the thread's session.
    SessionLost,
    /// The thread is a fork.
    Fork,
    /// The thread's folder changed, and its session could not follow.
    Folder,
}

/// An agent got the conversation of a thread from Bunshn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandedOver {
    /// For `Request::GetHandoff`; 0 in a preview.
    pub id: i64,
    /// Whose conversation it was; the same as `to` if the harness did not change.
    pub from: Provider,
    pub to: Provider,
    pub reason: HandoffReason,
    /// Messages of the conversation; 0 when the user had the agent start empty.
    pub messages: u32,
    /// The size of the text, at four characters a token.
    pub tokens: u32,
}

/// What an agent got, or is about to get.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handoff {
    pub info: HandedOver,
    pub text: String,
    /// Messages too large for any handoff, cut in the middle.
    pub shortened: u32,
    /// Messages that did not fit at all.
    pub left_out: u32,
    pub conversation_tokens: u32,
    pub files: u32,
    pub files_tokens: u32,
    pub tasks_done: u32,
    pub tasks_open: u32,
    pub tasks_tokens: u32,
    /// Their names; the text has the paths.
    pub attachments: Vec<String>,
    /// Tool calls whose output stayed behind.
    pub tool_calls: u32,
    /// `info.from` had a memory of its own, which stayed behind. Not so while Bunshn's is on
    /// (appended, v37).
    #[serde(default = "yes")]
    pub own_memory: bool,
}

/// For what was stored before the field was there.
fn yes() -> bool {
    true
}

/// The most characters `Project.steering` holds.
pub const MAX_STEERING: usize = 8000;

/// `Thread.project_id` of the global orchestrator thread and the children it starts without a
/// project. No `Project` with this id is ever listed.
pub const ORCHESTRATOR_PROJECT: &str = "orchestrator";

impl Thread {
    /// The thread belongs to no project: the orchestrator or a child it started on its own.
    pub fn projectless(&self) -> bool {
        self.project_id.0 == ORCHESTRATOR_PROJECT
    }
}

/// What a thread's agent may do to other threads through the Bunshn MCP tools. Every level can
/// list and read what it may touch; spawned threads are always children of the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentAccess {
    /// No Bunshn tools.
    Off,
    /// Its own descendants: spawn children, message, interrupt and wait on them. It may also read
    /// the other threads of its project.
    Tree,
    /// Any thread in its project; of a thread without one, as [`Self::Tree`].
    Project,
    /// Any thread in any project, and children in other projects.
    All,
}

impl AgentAccess {
    /// A project's default thread orchestrates its project; other threads their own tree.
    pub fn default_for(is_default_thread: bool) -> Self {
        if is_default_thread {
            AgentAccess::Project
        } else {
            AgentAccess::Tree
        }
    }
}

/// When an automation runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Trigger {
    /// Every `minutes` (at least 5), from when it was saved.
    Every { minutes: u32 },
    /// At `minute` past local midnight (0..1440) on the given weekdays (bit 0 Monday .. bit 6
    /// Sunday; 0 means every day).
    Daily { minute: u16, days: u8 },
    /// When a turn of `source` (or, with `children`, of any thread below it) ends; `ok`
    /// limits it to turns that succeeded (`Some(true)`) or failed (`Some(false)`).
    TurnEnded {
        source: ThreadId,
        children: bool,
        ok: Option<bool>,
    },
    /// When `source` (or a thread below it) starts waiting for the user's approval.
    NeedsApproval { source: ThreadId, children: bool },
}

/// Where an automation's prompt goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AutomationTarget {
    /// Sent to this thread (queued while it is busy).
    Thread(ThreadId),
    /// A new child of this thread, each run.
    NewChild(ThreadId),
    /// A new top-level thread in the automation's project, each run.
    NewThread,
}

/// A scheduled or event-driven prompt, run by the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Automation {
    /// Empty when saving a new one.
    pub id: String,
    pub project_id: ProjectId,
    pub name: String,
    /// `{title}`, `{result}` and `{thread_id}` are filled in from the thread that fired an
    /// event trigger.
    pub prompt: String,
    pub trigger: Trigger,
    pub target: AutomationTarget,
    pub enabled: bool,
    /// The thread whose agent created it, if any.
    pub created_by: Option<ThreadId>,
    /// Unix milliseconds.
    pub last_run: Option<i64>,
    /// Unix milliseconds; `None` for event triggers and disabled automations.
    pub next_run: Option<i64>,
    /// Why the last run failed, if it did.
    pub last_error: Option<String>,
}

/// What the user set for an automation beside what `Automation` holds.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AutomationOptions {
    /// A thread it started settles by itself when its first turn ends well and asks nothing.
    pub settles: bool,
    /// The harness of the threads it starts; `None`: as the project's main thread, or for a
    /// sub-thread as its parent.
    pub provider: Option<Provider>,
    /// The model there; `None`: the harness's default. Only with `provider`.
    pub model: Option<String>,
}

/// How one run of an automation went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunState {
    Working,
    Well,
    /// It ended with a question, or waits for one to be answered.
    Asks,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationRun {
    /// Unix milliseconds.
    pub at: i64,
    /// The thread it wrote in; `None`: it failed before there was one.
    pub thread_id: Option<ThreadId>,
    pub state: RunState,
    /// The first line of the reply, or why it failed; empty while it works.
    pub said: String,
}

/// An automation's options and its latest runs, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationLog {
    pub automation_id: String,
    pub options: AutomationOptions,
    pub runs: Vec<AutomationRun>,
}

/// One entry of `Response::Dir`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    /// Bytes; 0 for directories.
    pub size: u64,
}

/// A folder listing for the project picker (`Response::Folders`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderList {
    /// Absolute path of the listed folder.
    pub path: String,
    pub parent: Option<String>,
    /// Subfolders by name, hidden and system ones left out.
    pub folders: Vec<FolderEntry>,
    /// Home, Desktop, Documents, Downloads and the drives (or `/`), where they exist.
    pub places: Vec<Place>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderEntry {
    pub name: String,
    /// Holds a `.git`: probably a project.
    pub git: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub name: String,
    pub path: String,
}

/// A file read for viewing (`Response::File`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileText {
    pub path: String,
    pub size: u64,
    /// `None` for a binary file.
    pub text: Option<String>,
    /// Only the first `text.len()` bytes were read (large file).
    pub truncated: bool,
    /// What `Request::WriteFile` calls this content. `None`: the file cannot be edited here, as
    /// it is cut off, binary or not UTF-8 (appended, v29). `text` has no byte-order mark.
    pub version: Option<String>,
}

/// What became of a `Request::WriteFile`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Written {
    Saved {
        version: String,
    },
    /// Nothing was written: the file is this now.
    Changed(FileText),
    /// Nothing was written: the file is gone.
    Gone,
}

/// A client of the server (see `Request::ListClients`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientInfo {
    /// Where it connects from, `ip:port`.
    pub addr: String,
    /// It came in with this machine's own token (the desktop here), not as a paired device.
    pub local: bool,
    /// When it connected, Unix seconds; for a device that is away, when it was last here.
    pub since: i64,
    /// Its id for `Request::RemoveDevice`; `None` when `local`.
    pub device: Option<i64>,
    pub connected: bool,
}

/// A harness on the server's machine (see `Request::ListHarnesses`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessInfo {
    pub provider: Provider,
    /// The executable the server runs.
    pub path: String,
    /// From `--version`; `None` when it is not installed or did not answer.
    pub version: Option<String>,
}

/// How `LimitState::Unknown` ends when nobody is signed in to the harness: the apps read it.
pub const NOT_SIGNED_IN: &str = " is not signed in.";

/// `SkillsAsked::failed` of a harness that the server's computer does not have.
pub const NOT_INSTALLED: &str = "not installed";

/// The skills the harnesses have in one folder (see `Request::ListSkills`). Names and descriptions
/// are written by whoever made the skill.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillList {
    /// By name. The same file in two harnesses is one entry, the same name in two places two.
    pub skills: Vec<SkillInfo>,
    pub asked: Vec<SkillsAsked>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsAsked {
    pub provider: Provider,
    /// Why it did not answer.
    pub failed: Option<String>,
    /// It has not answered yet.
    pub waiting: bool,
    /// It leaves out what waits for the user's trust in the project.
    pub closed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillInfo {
    pub name: String,
    pub about: Option<String>,
    pub from: SkillFrom,
    /// Its `SKILL.md`, on the server's computer.
    pub path: Option<String>,
    /// The harnesses that list it.
    pub uses: Vec<SkillUse>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillUse {
    pub provider: Provider,
    pub state: SkillState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SkillFrom {
    Project,
    You,
    Plugin(String),
    BuiltIn,
    Shared,
    /// The harness does not say.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SkillState {
    On,
    Off,
    /// For the user's yes.
    Waits,
}

/// A model a harness offers (see `Request::ListModels`). `id` is what `Thread.model` holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommandKind {
    Command,
    Skill,
    Agent,
}

/// Something the composer can complete (see `Request::ListCommands`). `text` is what goes into
/// the prompt, sigil included (`/review`, `$pdf`, `@agent-explore`); the server reads it back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandInfo {
    pub name: String,
    pub description: Option<String>,
    pub kind: CommandKind,
    pub text: String,
}

/// An agent a harness offers for a thread (see `Request::ListAgents`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentInfo {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    /// A subagent: the thread keeps its primary agent and each prompt is handed to this one.
    pub subagent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Workspace {
    /// The project directory itself.
    Main,
    /// A git worktree owned by the server (`<data>/worktrees/<project>/<thread>`).
    Worktree { path: String, branch: String },
    /// The own folder of a thread with no project, or of one whose project had no folder when it
    /// started (`<data>/threads/<thread>`), which its sub-threads share. It is deleted with the thread.
    Folder { path: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrState {
    Open,
    Merged,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrInfo {
    pub url: String,
    pub number: Option<u64>,
    pub state: PrState,
    /// How its checks stand; `None` when it has none, or they cannot be seen (appended, v22).
    #[serde(default)]
    pub checks: Option<CheckCounts>,
}

/// How many checks of a pull request ended how. Skipped ones are left out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckCounts {
    pub failed: u32,
    pub running: u32,
    pub passed: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CheckState {
    Failed,
    Running,
    Passed,
    /// Did not have to run, or may fail.
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRun {
    /// For `Request::GetCheckLog`; `None` when the host gives no log of it.
    pub log: Option<String>,
    pub name: String,
    pub state: CheckState,
    /// Unix milliseconds.
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    /// Its page on the web.
    pub url: Option<String>,
}

/// A thread's pull request as its host has it now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestDetails {
    pub url: String,
    pub number: Option<u64>,
    pub state: PrState,
    pub draft: bool,
    pub title: String,
    /// The branch it goes into.
    pub base: String,
    /// The commit the host has, which the checks are about.
    pub head: String,
    /// Failed ones first, then running, passed and skipped.
    pub checks: Vec<CheckRun>,
    /// Why it, or some of its checks, cannot be seen: something to put right in the Git settings.
    pub missing: Option<String>,
    /// How it can be merged; `None` once it is closed, or when that cannot be seen (appended, v23).
    pub merge: Option<MergeState>,
}

/// Whether and how a host merges a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MergeState {
    /// The ways its repository allows.
    pub methods: Vec<MergeMethod>,
    /// How many commits it has, where the host says.
    pub commits: Option<u32>,
    /// What else than its checks is in the way, in a few words.
    pub blocked: Option<String>,
    /// The base has to come into its branch first: they conflict, or a rule asks for it.
    pub update: bool,
    /// Whether the host will merge it once it is ready; `None` when that cannot be asked of it now.
    pub auto: Option<bool>,
    /// Its branch.
    pub branch: String,
    /// Why Bunshn does not delete that branch after the merge, in a few words. `None`: Bunshn made
    /// it, and deletes it if asked.
    pub keeps: Option<String>,
    /// The folders of build output, which git ignores, that go with the thread's worktree. Empty
    /// also when it stays because of something else that git ignores in it.
    pub removes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergeMethod {
    Squash,
    Merge,
    /// The commits one by one, without a merge commit.
    Rebase,
}

/// How to merge a pull request, and what to tidy up once it is merged: what the user was shown and
/// said yes to. The server refuses it when it would do something else by now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeHow {
    pub method: MergeMethod,
    /// The branch it goes into (`PullRequestDetails::base`).
    pub base: String,
    /// Its branch (`MergeState::branch`), if that is to be deleted: on the remote, and here when its
    /// worktree goes too. Only one that Bunshn made (`MergeState::keeps`).
    pub delete_branch: Option<String>,
    /// Only one that is clean and holds nothing that was not merged.
    pub remove_worktree: bool,
}

impl PullRequestDetails {
    pub fn counts(&self) -> Option<CheckCounts> {
        let n = |s| self.checks.iter().filter(|c| c.state == s).count() as u32;
        let counts = CheckCounts {
            failed: n(CheckState::Failed),
            running: n(CheckState::Running),
            passed: n(CheckState::Passed),
        };
        (counts != CheckCounts::default()).then_some(counts)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub projects: Vec<Project>,
    pub threads: Vec<Thread>,
    pub automations: Vec<Automation>,
    /// Every thread's queued prompts, oldest first.
    pub queued: Vec<QueuedPrompt>,
    /// The threads a usage limit stops (appended, v20).
    pub limited: Vec<LimitStop>,
    /// `Request::SetAutoResume` (appended, v20).
    pub auto_resume: bool,
    /// Every stash there is, oldest first (appended, v21).
    pub stashes: Vec<Stash>,
    /// The worktrees that are being made ready, or were for their thread's last turn (appended,
    /// v27).
    pub setups: Vec<SetupState>,
    /// The last goal of each thread that had one (appended, v31).
    pub goals: Vec<Goal>,
    /// What a new goal starts with (appended, v31).
    pub goal_cap: GoalCap,
    /// Every merge with conflicts that is found or under way (appended, v38).
    pub merges: Vec<OpenMerge>,
    /// Every rebase that can be undone or waits for a force-push (appended, v39).
    pub rebased: Vec<Rebased>,
}

/// How the worktree of a thread is made ready.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupState {
    pub thread_id: ThreadId,
    /// In the order they run, one after the other.
    pub steps: Vec<SetupStep>,
    /// Unix ms.
    pub started_at: i64,
    /// When the last step was done, or one failed.
    pub ended_at: Option<i64>,
    /// What is sent to the thread waits in its queue until all is done, or the user says so
    /// (`Request::SkipSetup`).
    pub waits: bool,
}

impl SetupState {
    /// Every step is done.
    pub fn ok(&self) -> bool {
        self.steps.iter().all(|s| s.state == StepState::Done)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupStep {
    pub work: SetupWork,
    pub state: StepState,
    /// The `Run` of an action, while the server knows it.
    pub run: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SetupWork {
    /// Copy the files that git ignores. Once done: the names of the first few, and how many.
    Copy { files: Vec<String>, count: u32 },
    /// Run an action of the project, as it was when the setup began.
    Action { name: String, run: String },
    /// Run an action of the repository's own file (`SharedActions`), as the file had it when the
    /// setup began (appended, v28).
    Shared { name: String, run: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepState {
    Waits,
    Runs,
    Done,
    /// Why, such as "exit code 1". The steps after it do not run.
    Failed(String),
    /// A `SetupWork::Shared` that the user has not trusted as the file is now. While
    /// `SetupState.waits` the setup ends here, until `Request::TrustActions`; else it goes on
    /// without it (appended, v28).
    Locked,
}

/// What a thread works towards, round after round, until a check of its harness says that it is
/// so. Only a user starts one or raises its cap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Goal {
    pub thread_id: ThreadId,
    /// What must be true at the end.
    pub text: String,
    pub status: GoalStatus,
    pub cap: GoalCap,
    /// Oldest first; the last one runs while the goal is `Working`.
    pub rounds: Vec<GoalRound>,
    /// Spent so far, with the sub-threads: what has a price, in US cents,
    pub cents: u32,
    /// and the tokens of what has none.
    pub tokens: u64,
}

/// Where a goal stops, whichever comes first. Totals for the whole goal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalCap {
    pub rounds: u32,
    /// US cents.
    pub cents: u32,
    /// Of work that has no price (Codex).
    pub tokens: u64,
}

impl Default for GoalCap {
    fn default() -> Self {
        Self {
            rounds: 25,
            cents: 1000,
            tokens: 10_000_000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GoalStatus {
    Working,
    /// The user paused it, or stopped its turn.
    Paused,
    /// A usage limit stops the thread (`LimitStop`); it goes on with the thread.
    Limited,
    /// At its rounds, money or tokens.
    Capped,
    /// Rounds that got nowhere.
    Stuck,
    /// Its turn failed, or the server ended meanwhile.
    Failed,
    // From here on it is over.
    Met,
    /// The harness says that it cannot be met.
    Unmet,
    /// Over, and the harness did not say how.
    Ended,
}

impl GoalStatus {
    /// It can still go on.
    pub fn open(self) -> bool {
        !matches!(self, Self::Met | Self::Unmet | Self::Ended)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalRound {
    /// From 1.
    pub number: u32,
    /// Unix ms.
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub tokens: u64,
    /// Why it was not enough; empty when the harness did not say.
    pub reason: String,
}

/// A usage limit of the harness's account stops a thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitStop {
    pub thread_id: ThreadId,
    /// "5-hour", "7-day Fable"; empty when the harness did not say.
    pub name: String,
    /// Unix ms.
    pub resets_at: Option<i64>,
    /// When the server goes on with the thread (Unix ms); `None`: once the user says so.
    pub resume_at: Option<i64>,
    /// The harness itself waits for the reset, with the turn still open.
    pub held: bool,
    /// How often in a row the server went on without getting anywhere.
    pub tries: u32,
}

/// A prompt waiting for its thread's running turn to end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedPrompt {
    pub thread_id: ThreadId,
    pub id: i64,
    pub text: String,
    /// Written by the user (`QueuePrompt`), not sent by an agent or automation. After a failed
    /// turn the queue waits while a user prompt is next; after an ok or interrupted one it runs.
    pub user: bool,
}

/// What is typed into a message box, or attached there, but not sent yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unsent {
    pub to: MessageTo,
    /// Empty when nothing is typed.
    pub text: String,
    /// What the thread will start with; `None` once it exists, unless it still gets a worktree
    /// with its first message, and when nothing is typed.
    pub setup: Option<ThreadSetup>,
    /// What is attached. Not read in `StartThread` and `StartWithFiles` (v14).
    #[serde(default)]
    pub files: Vec<UnsentFile>,
}

/// A file attached to a message that is not sent yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsentFile {
    pub at: FileAt,
    pub name: String,
    /// Bytes; 0 when not known.
    pub size: u64,
}

/// Where the server has an attached file.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FileAt {
    /// An upload, by its id (`Response::Uploaded`).
    Upload(String),
    /// A file of an earlier message that is edited or sent again: its path as that message names
    /// it.
    Message(String),
}

impl Unsent {
    /// A message box with nothing in it.
    pub fn nothing(to: MessageTo) -> Self {
        Unsent {
            to,
            text: String::new(),
            setup: None,
            files: Vec::new(),
        }
    }

    /// Neither text nor files.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.files.is_empty()
    }
}

/// Longest `Request::SetUnsent` text, in bytes.
pub const MAX_UNSENT: usize = 256 * 1024;

/// The most bytes of one attached file (`Request::Upload`), and the most files of one prompt
/// (`Request::StartWithFiles`, `SendWithFiles`).
pub const MAX_ATTACHMENT: usize = 10 * 1024 * 1024;
pub const MAX_ATTACHMENTS: usize = 10;
/// The most files of one `Unsent`: more than a message takes, so that those attached on two
/// devices that were apart are all kept.
pub const MAX_UNSENT_FILES: usize = 2 * MAX_ATTACHMENTS;

const ATTACHED: &str = "[Bunshn: Attached files, read them from these paths:\n";

/// A prompt's text with the files at `paths` (on the server) named in it: what the agent gets and
/// what the timeline keeps. The list stands before the text, but after a slash command, which
/// only works at the start.
pub fn with_attachments(paths: &[String], text: &str) -> String {
    if paths.is_empty() {
        return text.to_owned();
    }
    let block = format!("{ATTACHED}{}\n]", paths.join("\n"));
    match text {
        "" => block,
        t if t.starts_with('/') => format!("{t}\n\n{block}"),
        t => format!("{block}\n\n{t}"),
    }
}

/// The reverse of [`with_attachments`]: the paths a message names, and its text without them.
pub fn split_attachments(text: &str) -> (Vec<&str>, std::borrow::Cow<'_, str>) {
    let none = (Vec::new(), text.into());
    let Some(start) = text.find(ATTACHED) else {
        return none;
    };
    let list = &text[start + ATTACHED.len()..];
    let Some(end) = list.find("\n]") else {
        return none;
    };
    let before = text[..start].trim_end_matches('\n');
    let after = list[end + 2..].trim_start_matches('\n');
    let rest = match (before, after) {
        ("", after) => after.into(),
        (before, "") => before.into(),
        (before, after) => format!("{before}\n\n{after}").into(),
    };
    (list[..end].lines().collect(), rest)
}

/// A page of a scratchpad: Markdown that the user and a thread's agents write together. A
/// thread shares its scratchpad with all its sub-threads, and it goes when that top thread is
/// deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScratchPage {
    /// Never used again for another page.
    pub id: i64,
    pub text: String,
    /// Goes up by one with every change.
    pub version: u64,
    /// The thread whose agent changed it last; `None`: the user did.
    pub by: Option<ThreadId>,
    /// `SetScratch::mark` of the last save by the user that was taken, also when agents changed
    /// the page since. A client whose answer got lost sees from it that its save arrived.
    pub mark: u64,
    /// Text from the web can be on it.
    pub web: bool,
}

/// Longest text of a `ScratchPage`, in bytes, and how many a scratchpad has at most: all of them
/// fit in one frame.
pub const MAX_SCRATCH: usize = 256 * 1024;
pub const MAX_SCRATCH_PAGES: usize = 50;

/// A place that an agent shows the user (`EphemeralEvent::Shown`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShownPlace {
    /// A file of the thread's workspace, `/` between its folders. Lines count from 1.
    File { path: String, line: Option<u32> },
    /// What a turn changed, at one of its files. The turn may still run; its changes are known
    /// once it has ended.
    Diff {
        turn_id: TurnId,
        path: Option<String>,
    },
    /// A page of the thread's scratchpad.
    Page(i64),
    /// The terminal of a command the agent runs (`Run::id`).
    Run(u64),
}

/// A command that a thread's agent runs in the thread's workspace, on a terminal of its own that
/// the user can watch, type in and end. It outlives the agent's turn, but not the thread or the
/// server. No number is used twice, also after a restart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub id: u64,
    pub command: String,
    /// Unix milliseconds.
    pub started_at: i64,
    /// `None` while it runs.
    pub ended_at: Option<i64>,
    /// Its exit code, once it has ended by itself.
    pub code: Option<i32>,
    /// The last line it has written that is not blank.
    pub last_line: String,
    /// The name of the project's action that the user started with it; `None`: a command of the
    /// agent (appended, v26).
    pub action: Option<String>,
    /// It gets a new worktree ready (`SetupState`), which nobody pressed a button for (appended,
    /// v27).
    pub setup: bool,
}

/// What a user does with a `Run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunOp {
    /// Its output so far, as `Response::RunOpened`. From then on clients get what it writes
    /// (`EphemeralEvent::RunOutput`). The terminal gets this size.
    Open {
        cols: u16,
        rows: u16,
    },
    Input(Vec<u8>),
    Resize {
        cols: u16,
        rows: u16,
    },
    /// Interrupt it, as Ctrl+C does. What still runs a moment later is killed.
    Stop,
    /// Take one that has ended off the list.
    Remove,
    /// As `Open`, to read only: the terminal keeps its size (appended, v17).
    Watch,
}

/// A terminal of a thread: its shell, or that of one of its agent's commands (`Run::id`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TerminalOf {
    pub thread_id: ThreadId,
    pub run: Option<u64>,
}

/// What a scratchpad page is called: its first line with words, without the Markdown marks.
pub fn page_title(text: &str) -> String {
    let mut lines = text.lines().map(|l| {
        let l = l.trim_start_matches(|c: char| !c.is_alphanumeric());
        l.replace(['*', '`'], "").trim_end().to_owned()
    });
    let Some(line) = lines.find(|l| !l.is_empty()) else {
        return "Untitled".into();
    };
    match line.char_indices().nth(60) {
        Some((end, _)) => format!("{}…", line[..end].trim_end()),
        None => line,
    }
}

/// Who a message box writes to: a thread, or one that its first message will make.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MessageTo {
    Thread(ThreadId),
    /// A new top-level thread.
    New(ProjectId),
    /// A new sub-thread or fork.
    Child(ChildOf),
    /// The question of a thread's agent that waits for the user, by its approval: what is picked
    /// and typed on its card but not submitted. `Unsent.text` is then a `Vec<HalfAnswer>` as
    /// JSON, one for each question, or one without picks for a permission: what to say
    /// with a no. Without files and setup. Gone once the question is answered
    /// (appended, v18).
    Answer(ThreadId, ApprovalId),
}

/// What is filled in for one question of an agent, not submitted yet (`MessageTo::Answer`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HalfAnswer {
    /// The labels of the picked options.
    pub picks: Vec<String>,
    /// What is typed instead of a pick, or beside it.
    pub typed: String,
}

impl MessageTo {
    /// The thread it is about: the one written to, or the new one's parent.
    pub fn thread(&self) -> Option<&ThreadId> {
        match self {
            MessageTo::Thread(id)
            | MessageTo::Answer(id, _)
            | MessageTo::Child(ChildOf::Spawn(id) | ChildOf::Fork(id, _) | ChildOf::Side(id)) => {
                Some(id)
            }
            MessageTo::New(_) => None,
        }
    }
}

/// The choices a thread starts with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadSetup {
    pub provider: Provider,
    pub model: Option<String>,
    pub permission_mode: PermissionMode,
    pub effort: Option<Effort>,
    /// In a new worktree of its own, from the branch or commit `base` (as `SpawnThread` for a
    /// sub-thread, else as `CreateWorktree`).
    pub worktree: bool,
    pub base: Option<String>,
}

/// What a new thread is to an existing one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChildOf {
    Spawn(ThreadId),
    /// A fork with the parent's conversation before its n-th user message (all when `None`).
    Fork(ThreadId, Option<u32>),
    /// A side chat with the parent's conversation so far (`ThreadOrigin::Side`; appended, v15).
    Side(ThreadId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    User,
    Assistant,
    /// Server-generated note shown muted in the timeline (e.g. a harness switch).
    System,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// Monotonic per database; orders messages.
    pub id: i64,
    pub thread_id: ThreadId,
    pub role: Role,
    pub text: String,
    /// Unix milliseconds.
    pub created_at: i64,
    /// Provider message id; matches `EphemeralEvent::TextDelta::message_id`. `None` for user
    /// messages, but `STEERED` for one that steered a turn.
    pub message_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    pub thread_id: ThreadId,
    pub call_id: String,
    pub name: String,
    pub input_summary: String,
    pub input_json: String,
    /// `None` while the call is still running.
    pub ok: Option<bool>,
    pub output_excerpt: Option<String>,
    /// Id of the last message before this call (0 if none); orders calls among messages.
    pub after_message_id: i64,
    /// Unix milliseconds the call started (0 for rows from before this field).
    pub started_at: i64,
    /// Unix milliseconds the call finished; `None` while running.
    pub finished_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub approval_id: ApprovalId,
    pub thread_id: ThreadId,
    pub call_id: Option<String>,
    pub tool_name: String,
    pub input_summary: String,
    pub input_json: String,
    /// The agent's questions when this approval asks the user something (see
    /// `Event::QuestionAsked`); empty for tool approvals.
    pub questions: Vec<Question>,
}

/// One question an agent asks the user (Claude `AskUserQuestion`, Codex `requestUserInput`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    /// Short chip label, e.g. "Library".
    pub header: String,
    pub question: String,
    /// Empty: answer with free text.
    pub options: Vec<QuestionOption>,
    pub multi_select: bool,
    /// The user may type their own answer instead of picking an option.
    pub allow_other: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

/// Everything needed to render a thread: messages, tool calls, and approvals still pending.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Timeline {
    pub messages: Vec<Message>,
    pub tool_calls: Vec<ToolCall>,
    pub approvals: Vec<Approval>,
    /// The agent's latest plan, if it has sent one.
    pub plan: Option<Vec<PlanEntry>>,
    /// Where the plan first appeared: after the message with this id (0: before any).
    /// `None` from servers that did not record it.
    pub plan_after_message_id: Option<i64>,
    /// The handoffs that its messages name (`HANDOFF`; appended, v16).
    pub handoffs: Vec<HandedOver>,
    /// The cards about notes that its messages name (`NOTE`; appended, v36).
    pub notes: Vec<NoteCard>,
}

// Memory (v36).

/// Longest title and text of a note, in characters, and how many files it can be about.
pub const MAX_NOTE_TITLE: usize = 120;
pub const MAX_NOTE_TEXT: usize = 2_000;
pub const MAX_NOTE_FILES: usize = 10;

/// Whom a note is for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoteScope {
    /// About the user: every agent, in every project.
    You,
    Project(ProjectId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoteState {
    /// Agents use it.
    Active,
    /// An agent wrote it, and the user has yet to say yes. No other agent sees it.
    Waiting,
    /// `Request::RestoreNote` brings it back, for 30 days.
    Deleted,
}

/// What was learned earlier and later agents should know.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub id: i64,
    pub scope: NoteScope,
    pub title: String,
    pub text: String,
    /// Paths in the project, or full ones in its other folders.
    pub files: Vec<String>,
    pub state: NoteState,
    pub pinned: bool,
    /// The user wrote or edited it: an agent's change waits for their yes.
    pub yours: bool,
    /// The thread whose agent wrote it as it is now, and its harness; `None`: the user did.
    pub by: Option<ThreadId>,
    pub harness: Option<Provider>,
    pub created_at: i64,
    pub changed_at: i64,
    /// When an agent last read it, and how often agents have.
    pub used_at: Option<i64>,
    pub uses: u32,
    /// Goes up with every change.
    pub version: u64,
    /// Those of `files` that are gone.
    pub missing: Vec<String>,
    /// Agents start with its title.
    pub listed: bool,
    /// What an agent wants to do with it and the user has yet to say yes to.
    pub waits: Option<NoteCard>,
    /// As it was before, newest first.
    pub older: Vec<NoteVersion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteVersion {
    pub version: u64,
    pub title: String,
    pub text: String,
    pub files: Vec<String>,
    /// As in `Note::by`.
    pub by: Option<ThreadId>,
    pub at: i64,
}

/// `Response::Notes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notes {
    pub notes: Vec<Note>,
    /// Memory is on at all, and for this project.
    pub on: bool,
    pub project_on: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoteAct {
    Added,
    Changed,
    Deleted,
}

/// Why an agent's note waits for the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoteWaits {
    /// Text from the web can be in it.
    Web,
    /// It is about the user.
    AboutYou,
    /// The user wrote, edited or pinned the note.
    Yours,
    /// Its thread may use only some tools.
    Limited,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CardState {
    /// In use. `Request::KeepNote` with `keep: false` undoes it.
    Applied,
    /// Not in use until `Request::KeepNote`.
    Waiting,
    /// The user undid or discarded it.
    Declined,
    /// The note has changed since: nothing is left to decide here.
    Past,
}

/// What an agent did with a note, or wants to do, as its thread's chat shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteCard {
    pub id: i64,
    pub note: i64,
    pub scope: NoteScope,
    pub act: NoteAct,
    pub state: CardState,
    /// Set when it waits, or did.
    pub why: Option<NoteWaits>,
    /// The note as the agent wrote it; as it was, when it deleted it.
    pub title: String,
    pub text: String,
    pub files: Vec<String>,
    /// The note's version that `Request::SaveNote` names to change it from here.
    pub version: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApprovalDecision {
    AllowOnce,
    /// What the card's `always_allow` says: for a call that can be on the list of what is allowed,
    /// `AllowFor` with `AllowScope::Thread`; else the harness's or the server's own memory.
    AllowAlways,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    /// Includes cache reads and writes.
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
    /// Tokens in the model's context after the turn (its last model call), when the harness
    /// says.
    pub context_used: Option<u64>,
    /// The model's context window, when the harness says.
    pub context_window: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    ListProjects,
    AddProject {
        path: String,
    },
    CreateThread {
        project_id: ProjectId,
        title: String,
        provider: Provider,
        model: Option<String>,
        permission_mode: PermissionMode,
    },
    SendPrompt {
        thread_id: ThreadId,
        text: String,
    },
    GetMessages {
        thread_id: ThreadId,
    },
    Interrupt {
        thread_id: ThreadId,
    },
    AnswerApproval {
        approval_id: ApprovalId,
        decision: ApprovalDecision,
        message: Option<String>,
    },
    SetThreadOptions {
        thread_id: ThreadId,
        model: Option<String>,
        permission_mode: PermissionMode,
    },
    GetTimeline {
        thread_id: ThreadId,
    },
    /// Switch the thread's harness (and model, which is provider specific). Takes effect on the
    /// next turn with a fresh provider session; context does not carry over.
    SetThreadProvider {
        thread_id: ThreadId,
        provider: Provider,
        model: Option<String>,
    },
    /// Rename a thread; broadcast as `ThreadUpdated`.
    RenameThread {
        thread_id: ThreadId,
        title: String,
    },
    /// Turns of a thread, oldest first, with their checkpoint summary.
    GetTurns {
        thread_id: ThreadId,
    },
    /// Structured diff of a turn (before to after), of the whole thread, or from git.
    GetDiff {
        thread_id: ThreadId,
        scope: DiffScope,
    },
    /// Restore one file to its state before the turn (or before the thread's first turn); a file
    /// added in that range is deleted. `path` is project-relative with `/` separators.
    RevertFile {
        thread_id: ThreadId,
        scope: DiffScope,
        path: String,
    },
    /// Restore the whole work tree to its state before `turn_id` and mark that turn and later
    /// ones reverted. Refused while the thread is Working.
    RewindToTurn {
        thread_id: ThreadId,
        turn_id: TurnId,
    },
    /// Move a thread to its own git worktree on a new branch `bunshn/<slug>`, created from `base`
    /// (a branch or commit; default: the project's current HEAD). Only for an Idle thread with
    /// no turns yet, in a project that is a git repository root. Responds `Thread`.
    CreateWorktree {
        thread_id: ThreadId,
        base: Option<String>,
    },
    /// Branch, upstream, ahead/behind and changed files of the thread's checkout.
    GetGitStatus {
        thread_id: ThreadId,
    },
    /// Local and remote-tracking branches (`origin/x`) of the thread's repository.
    ListBranches {
        thread_id: ThreadId,
    },
    /// Commit in the thread's checkout with the user's own git identity. `paths: None` commits
    /// all changes (`git add -A`); otherwise only those project-relative paths.
    Commit {
        thread_id: ThreadId,
        message: String,
        paths: Option<Vec<String>>,
    },
    /// Push the thread's branch (`-u origin <branch>` when it has no upstream).
    Push {
        thread_id: ThreadId,
    },
    /// Open a pull request for the thread's pushed branch. Responds `PullRequest`.
    CreatePullRequest {
        thread_id: ThreadId,
        title: String,
        body: String,
        base: Option<String>,
        draft: bool,
    },
    /// Remove the thread's worktree and return it to the main checkout. Refused while the thread
    /// is not Idle or the worktree has uncommitted changes, unless `force`.
    RemoveWorktree {
        thread_id: ThreadId,
        delete_branch: bool,
        force: bool,
    },
    /// Draft a conventional commit message for the thread's changes with a cheap Claude call.
    /// Responds `CommitMessage`; fails when `claude` is unavailable.
    GenerateCommitMessage {
        thread_id: ThreadId,
    },
    /// The agents the thread's harness offers, as reported by a live session (the server starts
    /// one if needed). Responds `Agents`; empty for harnesses without agents.
    ListAgents {
        thread_id: ThreadId,
    },
    /// Pick the thread's agent (`None`: the harness default). Takes effect on the next turn.
    SetThreadAgent {
        thread_id: ThreadId,
        agent: Option<String>,
    },
    /// The models the thread's harness offers, from the harness itself (an ACP session's model
    /// option, Codex's `model/list`). Responds `Models`; empty when the harness cannot say
    /// (Claude Code), and the client keeps its own list.
    ListModels {
        thread_id: ThreadId,
    },
    /// Open the thread's terminal (a shell in its workspace) at this size, or attach to the
    /// one already running. Responds `Terminal`. Output arrives as `TerminalOutput`.
    OpenTerminal {
        thread_id: ThreadId,
        cols: u16,
        rows: u16,
    },
    /// Keystrokes and pastes for the thread's terminal, as bytes.
    TerminalInput {
        thread_id: ThreadId,
        data: Vec<u8>,
    },
    ResizeTerminal {
        thread_id: ThreadId,
        cols: u16,
        rows: u16,
    },
    /// End the thread's terminal (its shell is killed).
    CloseTerminal {
        thread_id: ThreadId,
    },
    /// Which harnesses are installed where the server runs. Responds `Harnesses`.
    ListHarnesses,
    /// Start a child thread under `parent_id`, with the parent's project, harness, model,
    /// permission mode and workspace. Responds `Thread`. Whenever a turn of the child ends,
    /// the parent gets a system message with the child's last reply.
    SpawnThread {
        parent_id: ThreadId,
        title: String,
        // Child worktree (appended, v3).
        /// Start the child in a new worktree of its own instead of the parent's checkout.
        worktree: bool,
        /// The worktree's base branch or commit; `None` for the parent's HEAD.
        base: Option<String>,
    },
    /// Copy a thread into a new child with the same settings and workspace. Its first prompt
    /// is preceded by the conversation before the thread's `before_user_message`-th user
    /// message (counting from 0; all of it when `None`), so any harness can continue from
    /// there. Responds `Thread`.
    ForkThread {
        thread_id: ThreadId,
        before_user_message: Option<u32>,
        /// Empty for "<parent title> (fork)".
        title: String,
    },
    /// Entries of a directory in the thread's workspace (`path` relative to it, "" for the root;
    /// `.git` is left out). Responds `Dir`.
    ListDir {
        thread_id: ThreadId,
        path: String,
    },
    /// A file in the thread's workspace, read-only. Responds `File`.
    ReadFile {
        thread_id: ThreadId,
        path: String,
    },
    /// `None` restores the default for the thread's kind. Responds `Ok`.
    SetAgentAccess {
        thread_id: ThreadId,
        access: Option<AgentAccess>,
    },
    SetAutoContinue {
        thread_id: ThreadId,
        on: bool,
    },
    /// One MCP JSON-RPC message from `bunshn-server mcp`, on behalf of the thread `token` belongs
    /// to. Responds `Mcp` with the JSON-RPC reply (empty for a notification).
    Mcp {
        token: Secret,
        message: String,
    },
    /// Create (empty `id`) or replace an automation. Responds `Automation`.
    SaveAutomation(Box<Automation>),
    DeleteAutomation {
        id: String,
    },
    /// Run an automation now, whatever its trigger. Responds `Ok`.
    RunAutomation {
        id: String,
    },
    /// Rewrite `text` (a dictation) per `instruction` with a one-shot call to `provider`, run on
    /// the server with no tools. `None` model or effort uses the harness default. Responds `Text`.
    PolishText {
        provider: Provider,
        model: Option<String>,
        effort: Option<Effort>,
        instruction: String,
        text: String,
    },
    /// Folders on the server's machine, for picking a project folder. `None` starts in the home
    /// folder. Responds `Folders`.
    BrowseFolders {
        path: Option<String>,
    },
    /// Archive or restore a thread (and its children). Refused for default threads, the
    /// orchestrator, and threads that are not Idle. Broadcast as `ThreadUpdated`; responds `Ok`.
    ArchiveThread {
        thread_id: ThreadId,
        archived: bool,
    },
    /// The global orchestrator thread, created on first ask: a thread with no project (see
    /// `ORCHESTRATOR_PROJECT`) whose agent reaches every thread and project through the Bunshn MCP
    /// tools. Responds `Thread`.
    Orchestrator,
    /// Settle (mark done) or reopen a thread and its children. Broadcast as `ThreadUpdated`;
    /// responds `Ok`.
    SettleThread {
        thread_id: ThreadId,
        settled: bool,
    },
    /// Archive threads settled at least `days` days ago (0 turns it off). Clients send their
    /// preference on connect and when it changes. Responds `Ok`.
    SetAutoArchive {
        days: u32,
    },
    /// Language-server diagnostics for a workspace-relative file, which the server opens and
    /// re-reads from disk (starting the language server on first use). Responds `Diagnostics`.
    LspDiagnostics {
        thread_id: ThreadId,
        path: String,
    },
    /// Hover text (markdown) at a 0-based `line` and `column` (in chars) of a workspace-relative
    /// file. Responds `Text` (empty when there is none).
    LspHover {
        thread_id: ThreadId,
        path: String,
        line: u32,
        column: u32,
    },
    /// The definitions in a workspace-relative file (tree-sitter). Responds `Symbols`.
    CodeOutline {
        thread_id: ThreadId,
        path: String,
    },
    /// Definitions across the workspace whose name matches `query`. Responds `Symbols`.
    CodeSearch {
        thread_id: ThreadId,
        query: String,
    },
    /// Every source file ranked by how much the rest of the code depends on it, with its
    /// top-level definitions (in a big workspace only the best files have them; `defs` counts
    /// those left out, and `CodeOutline` gives them). Responds `CodeMap`.
    CodeMap {
        thread_id: ThreadId,
    },
    /// Set the thread's reasoning effort (`None`: the harness default), applied from its next
    /// turn. Responds `Ok`.
    SetThreadEffort {
        thread_id: ThreadId,
        effort: Option<Effort>,
    },
    /// The model a harness runs when none is picked, as the harness resolves it on this machine.
    /// Responds `DefaultModel` (`None` when the harness cannot say).
    HarnessDefault {
        provider: Provider,
    },
    /// The slash commands, skills and agents `provider` offers in the project, for the
    /// composer's `/`, `$` and `@` completions. Responds `Commands`.
    ListCommands {
        project_id: ProjectId,
        provider: Provider,
    },
    /// Turns and approval waits of every thread active at or after `since` (Unix ms), for the
    /// Overview. Responds `Overview`.
    Overview {
        since: i64,
    },
    /// The latest `limit` messages before message id `before` (`None`: the newest), with their
    /// tool calls. Pending approvals come only with the newest page. Responds `TimelinePage`.
    GetTimelinePage {
        thread_id: ThreadId,
        before: Option<i64>,
        limit: u32,
    },
    // Delete and remove (appended together).
    /// Delete a thread and its children for good: history, checkpoints, and a worktree (with its
    /// `bunshn/` branch) no other thread uses. Refused while any of them is busy, and for default
    /// threads and the orchestrator. Broadcast as `ThreadDeleted`; responds `Ok`.
    DeleteThread {
        thread_id: ThreadId,
    },
    /// Remove a project from Bunshn: every thread as `DeleteThread` does, its automations and its
    /// checkpoints. The project folder and the user's own branches are never touched. Refused for
    /// the orchestrator's project. Broadcast as `ProjectRemoved`; responds `Ok`.
    RemoveProject {
        project_id: ProjectId,
    },
    // Prompt queue.
    /// Send `text` to the thread as the user: now if it is idle, else after the prompts already
    /// queued, as each turn ends. Responds `Ok`.
    QueuePrompt {
        thread_id: ThreadId,
        text: String,
    },
    /// Drop a queued prompt (`QueuedPrompt.id`). Responds `Ok`; `NotFound` once it was sent.
    CancelQueuedPrompt {
        thread_id: ThreadId,
        id: i64,
    },
    // Agent questions.
    /// Answer a question approval (`Event::QuestionAsked`): one list of picked labels or typed
    /// text per question, in order. Responds `Ok`. Decline with `AnswerApproval` `Deny`.
    AnswerQuestion {
        approval_id: ApprovalId,
        answers: Vec<Vec<String>>,
    },
    /// Speech to text on the server's machine (for clients too small to run the model): mono
    /// 16 kHz samples, at most `MAX_TRANSCRIBE_SAMPLES`. Responds `Text`.
    Transcribe {
        pcm: Vec<i16>,
    },
    /// Text to speech on the server's machine: at most `MAX_SPEAK_CHARS` of plain English,
    /// in a Kokoro voice ("bf_emma"). Responds `Audio`. Refused while the voice is not there
    /// (`GetVoice`).
    Speak {
        text: String,
        voice: String,
    },
    /// The token to present at the next hello. Clients on another machine ask after every
    /// hello and keep the answer: a pairing code is swapped for the device's own token, and
    /// that token for a fresh one now and then (tokens expire). Responds `Text`.
    PairToken,
    /// Who is connected to the server right now, each paired device once, then the paired
    /// devices that are away. Responds `Clients`; only to a client with this machine's own
    /// token (`BadRequest` otherwise), as it lists every address.
    ListClients,
    /// An image a reply points to, for clients that cannot open the server's files: `path` is
    /// absolute or relative to the thread's workspace. Image files only, at most 10 MiB.
    /// Responds `Image`.
    ReadImage {
        thread_id: ThreadId,
        path: String,
    },
    /// Pin or unpin a thread. Broadcast as `ThreadUpdated`; responds `Ok`.
    PinThread {
        thread_id: ThreadId,
        pinned: bool,
    },
    /// Turn a project's one-main-thread mode on or off; turning it on pins the main thread.
    /// Broadcast as `ProjectUpdated`; responds `Ok`.
    SetProjectSingleThread {
        project_id: ProjectId,
        on: bool,
    },
    /// The server's git settings. Responds `GitSettings`.
    GetGitSettings,
    /// Change where new worktrees go and how their branches start; `None` leaves a value as it
    /// is, an empty `worktree_dir` goes back to `<data>/worktrees`. Existing worktrees and
    /// branches stay as they are. Responds `GitSettings`.
    SetGitSettings {
        worktree_dir: Option<String>,
        branch_prefix: Option<String>,
    },
    /// The git hosts of the projects' `origin` remotes, plus every host with an account, and
    /// who is signed in to each. Responds `Forges`.
    ListForges,
    /// Start signing in to `host` with a code the user enters in their browser (only hosts
    /// with `Forge.code_sign_in`). Responds `DeviceCode`; then send `ForgeSignInPoll`.
    ForgeSignIn {
        host: String,
    },
    /// Ask whether the user has entered the code yet, no more often than
    /// `DeviceCode.interval`. Responds `Ok` while waiting, `Forges` once signed in, and an
    /// error when the code expired or was refused.
    ForgeSignInPoll {
        host: String,
    },
    /// Sign in to `host` with an access token the user made there; the server checks it
    /// first. `user` is the account name for hosts whose tokens need one (Bitbucket Cloud
    /// API tokens: the account's email). Responds `Forges`.
    ForgeSetToken {
        host: String,
        user: Option<String>,
        token: Secret,
    },
    /// Forget the token for `host`. Responds `Forges`.
    ForgeSignOut {
        host: String,
    },
    /// Keep what is typed in a message box but not sent, for the next start and the user's
    /// other devices; an empty text forgets it. At most `MAX_UNSENT` bytes, and half a frame
    /// for all boxes together. Every client gets `EphemeralEvent::UnsentChanged`; responds `Ok`.
    /// Sending the text of a box (`SendPrompt`, `QueuePrompt`, `StartThread`) empties it.
    SetUnsent(Unsent),
    /// Send a thread's first message: make the thread if it is a new one, with the settings in
    /// `setup` (which it needs), then its worktree. After an error nothing of it is left.
    /// Responds `Thread`.
    StartThread(Unsent),
    /// Unpair a device: its token stops working and its connections close at once. Only for a
    /// client with this machine's own token (`BadRequest` otherwise). Responds `Clients`.
    RemoveDevice {
        id: i64,
    },
    // Scratchpad.
    /// The pages of the scratchpad the thread shares with the threads above and below it, oldest
    /// first. Responds `Scratch`.
    GetScratch {
        thread_id: ThreadId,
    },
    /// Change a page as the user, or add one (`id: None`). `base` is the version the change was
    /// made to: when the page has moved on since, nothing is saved. Responds `Scratch` with that
    /// page as it is now, so the client can tell, put both changes together and send that.
    /// `mark` is a number of the client's choice, another one for each save. Broadcast as
    /// `EphemeralEvent::ScratchChanged`.
    SetScratch {
        thread_id: ThreadId,
        id: Option<i64>,
        text: String,
        base: u64,
        mark: u64,
    },
    /// Delete a page for good. Broadcast as `EphemeralEvent::ScratchDeleted`; responds `Ok`.
    DeleteScratch {
        thread_id: ThreadId,
        id: i64,
    },
    /// The commands the thread's agent runs, and the last few that have ended, oldest first.
    /// Responds `Runs`; changes come as `EphemeralEvent::RunChanged` and `RunRemoved`.
    GetRuns {
        thread_id: ThreadId,
    },
    /// Responds `RunOpened` to `RunOp::Open` and otherwise `Ok`.
    Run {
        thread_id: ThreadId,
        id: u64,
        op: RunOp,
    },
    /// Make the agent forget the conversation: its next prompt starts a new one. The messages stay,
    /// with a `CONTEXT_CLEARED` note after them. Refused while the thread is busy. A prompt that is just
    /// `/clear` does the same. Broadcast as `MessageAppended`; responds `Ok`.
    ClearContext {
        thread_id: ThreadId,
    },
    /// Stop the agent, so that its next start reads the MCP settings and starts the MCP servers
    /// again; the conversation goes on. Refused while the thread is busy. Responds `Ok`.
    RestartAgent {
        thread_id: ThreadId,
    },
    /// The MCP servers the thread's agent uses, as the agent reports them. When none runs, the
    /// answer is empty, unless `start` says to start it (no prompt is sent); that can take
    /// seconds. Responds `ToolServers`.
    ListToolServers {
        thread_id: ThreadId,
        start: bool,
    },
    /// The MCP servers that Bunshn runs for the agents of every harness. This and the requests
    /// after it that change them respond `SharedTools`.
    ListSharedTools,
    /// Start an MCP server once, to see whether it works and what it needs first. Nothing is
    /// kept until `AddSharedTool`. This and the three after it respond `ToolCheck`, except
    /// `SignInSharedTool`.
    CheckSharedTool(ToolSource),
    /// Try a check again with other keys in place of those it had.
    KeySharedTool {
        id: String,
        keys: Vec<(String, Secret)>,
    },
    /// Begin signing in through the user's browser, which comes back to `redirect`: a
    /// `http://127.0.0.1:PORT/…` address where the client listens. Responds `ToolSignIn`.
    SignInSharedTool {
        id: String,
        redirect: String,
    },
    /// What the browser came back with.
    SignedInSharedTool {
        id: String,
        state: String,
        code: Secret,
        /// Who says so (`iss`), if the sign-in page told.
        issuer: Option<String>,
    },
    /// Keep what a check found to work. `name` is unused for a tool that is shared already.
    AddSharedTool {
        id: String,
        name: String,
    },
    /// `on: true` also tries again a server that did not start.
    SetSharedTool {
        name: String,
        on: bool,
        /// Each thread gets a copy of its own, in its folder.
        per_thread: bool,
    },
    RemoveSharedTool {
        name: String,
    },
    /// The MCP servers in the user's Claude Code and Codex settings that are not shared yet.
    /// Responds `FoundTools`.
    FindSharedTools,
    /// Allow once a question whose `keys` name secrets (`add_mcp_server`, `set_mcp_server`), and
    /// give them. No event and no agent gets them.
    AllowWithKeys {
        approval_id: ApprovalId,
        keys: Vec<(String, Secret)>,
    },
    /// Set `Project.folders`, in this order. A new one must exist, and no folder may hold another
    /// one or the project's own. Agents get them with their next turn. In a project without a
    /// folder the first one becomes `Project.path`. Broadcast as `ProjectUpdated`; responds `Ok`.
    SetProjectFolders {
        project_id: ProjectId,
        folders: Vec<String>,
    },
    /// Set `Project.name`; the folder keeps its own. A main thread that still has the project's
    /// name is renamed with it. Broadcast as `ProjectUpdated`; responds `Ok`.
    RenameProject {
        project_id: ProjectId,
        name: String,
    },
    /// Set `Project.steering`, trimmed, at most `MAX_STEERING` characters; empty removes it.
    /// Threads get it from their next prompt. Broadcast as `ProjectUpdated`; responds `Ok`.
    SetProjectSteering {
        project_id: ProjectId,
        text: String,
    },
    // Attachments.
    /// Hand the server a file to send with the next message of the box `to`: at most
    /// `MAX_ATTACHMENT` bytes. Only the last part of `name` counts. Responds `Uploaded` with the
    /// id that `StartWithFiles` and `SendWithFiles` name; a file that no message named is gone after a day.
    Upload {
        to: MessageTo,
        name: String,
        bytes: Vec<u8>,
    },
    /// `StartThread` with these uploaded files, at most `MAX_ATTACHMENTS`. The message's text
    /// then names where the server keeps them (see `with_attachments`). Responds as
    /// `StartThread` does.
    ///
    /// No request holds a request: a type that nests itself lets a small frame overflow the
    /// stack of whoever decodes it.
    StartWithFiles {
        files: Vec<String>,
        start: Unsent,
    },
    /// `SendPrompt`, or `QueuePrompt` if `queue`, with these uploaded files, like
    /// `StartWithFiles`. Responds as those do.
    SendWithFiles {
        files: Vec<String>,
        thread_id: ThreadId,
        text: String,
        queue: bool,
    },
    /// Merge the branch of a sub-thread's worktree into the branch checked out in its parent's
    /// checkout (`git merge --no-edit`). Refused while either works, while the sub-thread has
    /// uncommitted changes, and while the parent is detached, merging or rebasing. A conflict
    /// is aborted and leaves the parent as it was. Responds `Merge` (appended, v10).
    MergeIntoParent {
        thread_id: ThreadId,
    },
    /// Undo one hunk of a `Diff` in the work tree. Refused, with nothing changed, when the hunk is
    /// not in that scope's diff any more or its lines have changed since. Broadcast as
    /// `GitStatusChanged` in a git repository; responds `Ok`.
    RevertHunk {
        thread_id: ThreadId,
        scope: DiffScope,
        /// `FileDiff::path` and `old_path`.
        path: String,
        old_path: Option<String>,
        /// As the diff gave it, with all its lines.
        hunk: Hunk,
    },
    /// Like `Commit` with paths, with only some hunks of some files. What is not picked stays
    /// uncommitted in the work tree. Refused when a picked hunk has changed since its diff.
    CommitHunks {
        thread_id: ThreadId,
        message: String,
        files: Vec<CommitFile>,
    },
    /// Search the messages of every thread, and what the threads are called: title, project,
    /// branch, pull request. All words must be in one message; text in "quotes" must be there
    /// exactly (`bunshn_client::find`). Responds `Search`.
    Search {
        query: String,
    },
    /// The user and agent messages of a thread that have `text` in them, whatever its case.
    /// `before`: only those older than this message (a client looks through what it has loaded
    /// itself). Responds `Found`.
    FindInThread {
        thread_id: ThreadId,
        text: String,
        before: Option<i64>,
    },
    /// Files and folders of the workspace that a message box writes for, best match first, for
    /// completing an `@` mention. Responds `Paths` (v13).
    FindFiles {
        to: MessageTo,
        query: String,
        limit: u32,
    },
    /// The bytes of a file attached to the message box `to`. Only an upload, or a file of a
    /// message. Responds `Image`, whatever the file is (v14).
    ReadAttached {
        to: MessageTo,
        at: FileAt,
    },
    /// Give the running turn this message now, with these uploaded files. A harness that cannot
    /// take one mid-turn (`Provider::steers`) is stopped and gets it next, ahead of the queue. An
    /// idle thread gets it as `SendPrompt`; a slash command waits in the queue. Responds `Ok`
    /// (appended, v15).
    SteerPrompt {
        thread_id: ThreadId,
        text: String,
        files: Vec<String>,
    },
    /// Replace the text of a queued prompt the user wrote. `NotFound` if it was sent meanwhile.
    /// Broadcast as `QueueChanged`; responds `Ok` (appended, v15).
    EditQueuedPrompt {
        thread_id: ThreadId,
        id: i64,
        text: String,
    },
    /// Put a queued prompt before the one with id `before`, or last. Broadcast as `QueueChanged`;
    /// responds `Ok` (appended, v15).
    MoveQueuedPrompt {
        thread_id: ThreadId,
        id: i64,
        before: Option<i64>,
    },
    /// Send a queued prompt now, ahead of the rest: as `SteerPrompt` does. Responds `Ok`
    /// (appended, v15).
    SendQueuedNow {
        thread_id: ThreadId,
        id: i64,
    },
    /// What the thread's agent will get with the next message, while `Thread.handoff` is set.
    /// Responds `Handoff` (appended, v16).
    PreviewHandoff {
        thread_id: ThreadId,
    },
    /// Choose what the agent will get. Broadcast as `ThreadUpdated`; responds `Ok` (appended, v16).
    SetHandoff {
        thread_id: ThreadId,
        empty: bool,
    },
    /// What an agent got: `id` is `HandedOver::id`. Responds `Handoff` (appended, v16).
    GetHandoff {
        thread_id: ThreadId,
        id: i64,
    },
    /// Which live events this connection wants from now on; each one replaces the one before. Of
    /// `threads`: streamed text and reasoning, and `RunChanged` and `RunRemoved`. Of `terminals`:
    /// their output. Everything else still comes. Until its first `Follow`, a connection gets all.
    /// Responds `Ok` (appended, v17).
    Follow {
        threads: Vec<ThreadId>,
        terminals: Vec<TerminalOf>,
    },
    /// Read the thread's terminal as it is: this neither starts nor resizes it. A client that
    /// watches must not answer what programs ask their terminal. Responds `RunOpened`, or
    /// `BadRequest` when none is open; `TerminalOutput` goes on from there, for a connection that
    /// follows it (appended, v17).
    WatchTerminal {
        thread_id: ThreadId,
    },
    /// The user has the thread on screen: clears `Thread.unread_at` for all their devices.
    /// Broadcast as `ThreadUpdated` if it was set; responds `Ok` (appended, v18).
    MarkRead {
        thread_id: ThreadId,
    },
    /// How much of its plan the account of this harness has used. The server asks the harness when
    /// its last reading is older than five minutes, or with `again` (at most every ten seconds).
    /// Without `start` it asks only a harness that runs already, and else answers with what it
    /// has. Responds `PlanLimits`, also when the harness could not say (appended, v19).
    PlanLimits {
        provider: Provider,
        again: bool,
        start: bool,
    },
    /// Go on with a thread that a usage limit stopped a minute after the limit resets (`LimitStop`).
    /// The server does it, also with no client connected. Responds `Ok` (appended, v20).
    ResumeAtReset {
        thread_id: ThreadId,
    },
    /// Take that back. Responds `Ok` (appended, v20).
    CancelResume {
        thread_id: ThreadId,
    },
    /// Tell the idle thread's agent now to go on where it left off; with `provider`, that
    /// harness's, which gets the conversation (`SetThreadProvider`). Responds `Ok` (appended, v20).
    GoOn {
        thread_id: ThreadId,
        provider: Option<Provider>,
    },
    /// Go on after every reset that is less than a day away, without asking. Off at first.
    /// Responds `Ok` (appended, v20).
    SetAutoResume {
        on: bool,
    },
    // Branches and stashes (appended together, v21).
    /// The branches the thread's checkout can switch to, and how far it is from its remote and
    /// its base, as of the last fetch. Responds `BranchList`.
    ListBranchesDetailed {
        thread_id: ThreadId,
    },
    /// Fetch first, unless that was done less than a minute ago. Responds `BranchList`, with
    /// `fetch_error` when the remote could not be reached.
    Fetch {
        thread_id: ThreadId,
    },
    /// Switch the thread's checkout to another branch. Changed files go along when git can carry
    /// them; else nothing is done and `Sync(Blocked)` names those in the way, unless `stash` puts
    /// all changes away first. What was stashed on that branch comes back. Responds `Sync`.
    SwitchBranch {
        thread_id: ThreadId,
        to: SwitchTo,
        stash: bool,
    },
    /// Bring in what the branch's remote has, as of the last fetch. Responds `Sync`.
    Pull {
        thread_id: ThreadId,
        stash: bool,
    },
    /// Merge the newest base (`BranchList::base`), as of the last fetch. Responds `Sync`.
    UpdateFromBase {
        thread_id: ThreadId,
        stash: bool,
    },
    /// Bring a stash back into this thread's checkout, on whichever branch that is. Responds
    /// `Sync`: `Conflicts` when files have changed since, and nothing was touched.
    RestoreStash {
        thread_id: ThreadId,
        id: String,
    },
    /// Turn a stash into a commit on a new branch, made where it was taken. Responds `Branches`
    /// with its name.
    StashToBranch {
        thread_id: ThreadId,
        id: String,
    },
    /// Delete a stash for good. Responds `Ok`.
    DropStash {
        thread_id: ThreadId,
        id: String,
    },
    /// `DeleteThread` for a thread that has stashes, or whose sub-threads do: without this it is
    /// refused. Responds `Ok`.
    DeleteThreadStashed {
        thread_id: ThreadId,
        stashes: StashFate,
    },
    /// The same for `RemoveProject`.
    RemoveProjectStashed {
        project_id: ProjectId,
        stashes: StashFate,
    },
    /// Ask the host about the thread's pull request and its checks. Responds
    /// `PullRequestDetails`, and `Thread.pr` follows (appended, v22).
    GetPullRequest {
        thread_id: ThreadId,
    },
    /// The end of a check's log (`CheckRun::log`). Responds `CheckLog`.
    GetCheckLog {
        thread_id: ThreadId,
        log: String,
    },
    /// Get a message for the agent ready about the checks that fail now, with the end of up to
    /// [`MAX_CHECK_LOGS`] logs kept as uploads. Sends nothing. Responds `CheckFix`.
    PrepareCheckFix {
        thread_id: ThreadId,
    },
    /// Merge the thread's pull request, if `head` is still its commit and nothing is in the way.
    /// A line in the chat says what was tidied up. For a person's press only: agents have no tool
    /// for it. Responds `PullRequestDetails` (appended, v23, as the next two).
    MergePullRequest {
        thread_id: ThreadId,
        head: String,
        how: MergeHow,
    },
    /// Have the host merge it once it is ready, or no longer (`None`). Responds
    /// `PullRequestDetails`.
    SetAutoMerge {
        thread_id: ThreadId,
        head: String,
        how: Option<MergeHow>,
    },
    /// It is no draft any more. Responds `PullRequestDetails`.
    MarkPullRequestReady {
        thread_id: ThreadId,
    },
    /// A project without a folder. Its threads each work in an empty one of their own. Responds
    /// `Project`; events as for `AddProject` (appended, v25).
    NewProject {
        name: String,
    },
    /// Replace the actions of a project. Responds `Ok` (appended, v26, as the next three).
    SetProjectActions {
        project_id: ProjectId,
        actions: Vec<ProjectAction>,
    },
    /// What the project's own files offer as actions and it has not yet. Nothing is added or run.
    /// Responds `ActionSuggestions`.
    SuggestActions {
        project_id: ProjectId,
    },
    /// Run the project's action `name` in the thread's folder. For a person's press only: agents
    /// have no tool for it. Responds `Runs` with the one run, which is the one that goes on
    /// already if there is one.
    RunAction {
        thread_id: ThreadId,
        name: String,
    },
    /// Get a message for the agent ready about an action's run that failed, with its output kept
    /// as an upload. Sends nothing. Responds `CheckFix`.
    PrepareRunFix {
        thread_id: ThreadId,
        id: u64,
    },
    /// Replace what each new worktree of a project gets. Responds `Ok` (appended, v27, as the
    /// next two).
    SetProjectSetup {
        project_id: ProjectId,
        setup: ProjectSetup,
    },
    /// Send the agent what waits for the thread's worktree now. The setup goes on, unless files are
    /// being copied: that stops, and the setup ends. Responds `Ok`.
    SkipSetup {
        thread_id: ThreadId,
    },
    /// Go on with a setup that failed, from the step that did. Responds `Ok`.
    RetrySetup {
        thread_id: ThreadId,
    },
    /// What the repository in the thread's folder brings as actions. Responds `SharedActions`
    /// (appended, v28, as the next two).
    GetSharedActions {
        thread_id: ThreadId,
    },
    /// The user has seen every command of this `SharedActions.version` and trusts it, for the
    /// thread's project. Refused if the file is another one now, and from any client that is not
    /// on the server's own machine; agents have no tool for it. Setups that waited for it go on.
    /// Responds `Ok`.
    TrustActions {
        thread_id: ThreadId,
        version: String,
    },
    /// Trust no version of the project's file any more. From the server's own machine only.
    /// Responds `Ok`.
    ForgetActionsTrust {
        project_id: ProjectId,
    },
    /// Save a file that the user edited: `path` as in `ReadFile`, `text` with lines that end in
    /// `\n` (each keeps the line end that it has in the file). Written only if the file still is
    /// the version `base`; without a `base` only if there is none. Replies `Response::Written`
    /// (appended, v29).
    WriteFile {
        thread_id: ThreadId,
        path: String,
        base: Option<String>,
        text: String,
    },
    /// How the limit `LimitWindow::short` of this harness's account filled up until the reset at
    /// `resets_at`, from the readings of the last eight days. The harness is not asked. Responds
    /// `LimitHistory` (appended, v30).
    LimitHistory {
        provider: Provider,
        name: String,
        resets_at: Option<i64>,
    },
    // Goals (appended together, v31).
    /// Without `cap`: give the idle thread a new goal, with the machine's cap, which starts at
    /// once. With `cap`: change the one it has; its counts go on, and a round that runs starts
    /// again. Responds `Ok`, or `GoalWouldEnd` unless `anyway`.
    SetGoal {
        thread_id: ThreadId,
        text: String,
        cap: Option<GoalCap>,
        anyway: bool,
    },
    /// End the running turn and keep the goal. Responds `Ok`.
    PauseGoal {
        thread_id: ThreadId,
    },
    /// Go on with a goal that is not working, with `cap` as its new one. Responds `Ok`.
    ResumeGoal {
        thread_id: ThreadId,
        cap: Option<GoalCap>,
    },
    /// Forget the goal; a turn that works on it ends. Responds `Ok`.
    ClearGoal {
        thread_id: ThreadId,
    },
    /// The cap of new goals on this machine. Responds `Ok`.
    SetGoalDefaults(GoalCap),
    // Suggested prompts (appended together, v32).
    /// Whether the harness suggests the next prompt after a reply, on this machine. Off at first:
    /// each one is a request more from the user's plan. Responds `Ok`; an error for a harness that
    /// has none.
    SetPromptSuggestions {
        provider: Provider,
        on: bool,
    },
    /// Responds `PromptSuggestions`.
    GetPromptSuggestions {
        provider: Provider,
    },
    /// Whether this server can `Speak` in `voice`. Responds `Voice`, as the next three
    /// (appended, v33).
    GetVoice {
        voice: String,
    },
    /// Fetch what `voice` still needs, for which the user was asked: nothing else starts it.
    /// `VoiceProgress` tells how it goes on.
    DownloadVoice {
        voice: String,
    },
    /// End the download and delete what had arrived.
    CancelVoiceDownload,
    /// Delete every voice and the model from the disk and the memory.
    RemoveVoice,
    /// The message `at` of a thread, with up to `before` messages before it and `after` behind it,
    /// and their tool calls. With fewer than `after` behind it, the page ends with the newest.
    /// Responds `TimelinePage`; `NotFound` if the thread does not have that message (appended,
    /// v35).
    GetTimelineAround {
        thread_id: ThreadId,
        at: i64,
        before: u32,
        after: u32,
    },
    // Memory (appended, v36).
    /// All notes of one scope, with those deleted in the last 30 days. Responds `Notes`.
    ListNotes(NoteScope),
    /// The user writes a note: a new one, or `id`, which must still be at version `base`. What
    /// waited there is settled by it. Responds `Note`.
    SaveNote {
        id: Option<i64>,
        scope: NoteScope,
        title: String,
        text: String,
        files: Vec<String>,
        base: u64,
    },
    DeleteNote {
        id: i64,
    },
    /// Bring a deleted note back, or an earlier version of one (`NoteVersion::version`).
    /// Responds `Note`.
    RestoreNote {
        id: i64,
        version: Option<u64>,
    },
    /// The user's answer to a card (`NoteCard::id`): keep what waits, or discard it; without
    /// `keep`, undo what was applied. Fails when the note has changed since.
    KeepNote {
        card: i64,
        keep: bool,
    },
    PinNote {
        id: i64,
        pinned: bool,
    },
    /// Memory on or off, for one project or (`None`) altogether.
    SetMemory {
        project_id: Option<ProjectId>,
        on: bool,
    },
    /// The notes whose titles the thread's session started with, or got since. Responds `Notes`,
    /// with whether memory is on for the thread (appended, v37).
    ListThreadNotes {
        thread_id: ThreadId,
    },
    // Solving conflicts (appended together, v38). For a person's press only: agents have no tool
    // for any of them.
    /// Start the [`OpenMerge`] that was found in the thread's checkout: its files get the places to
    /// solve. Responds `Sync`: `Blocked` names the changed files in the way, which `stash` puts
    /// away until the merge is finished or undone.
    StartMerge {
        thread_id: ThreadId,
        stash: bool,
    },
    /// The same for a stash whose return conflicts (`Stash::conflicts`). Nothing is committed in
    /// the end, and the stash stays until `FinishMerge`. Responds `Sync`.
    SolveStash {
        thread_id: ThreadId,
        id: String,
    },
    /// Get a message for the agent ready about what is left to solve. Sends nothing. Responds
    /// `CheckFix`, without files.
    PrepareMergeFix {
        thread_id: ThreadId,
    },
    /// A file of the merge, taken apart at the places left. Responds `Conflicted`.
    GetConflict {
        thread_id: ThreadId,
        path: String,
    },
    /// Solve a place of a file, or the whole file where it has no lines to choose from (`place`
    /// is 0). Refused if the file is not at `version` any more. Responds `Conflicted`.
    ResolveConflict {
        thread_id: ThreadId,
        path: String,
        version: String,
        place: u32,
        keep: Keep,
    },
    /// Make the merge commit, once nothing is left to solve. Responds `Sync`.
    FinishMerge {
        thread_id: ThreadId,
    },
    /// Put the checkout back to before the merge; one that was only found is forgotten. Responds
    /// `Ok`.
    AbortMerge {
        thread_id: ThreadId,
    },
    // Rebasing (appended together, v39). For a person's press only: agents have no tool for any
    // of them.
    /// Set `Project::update_method`. Responds `Ok`.
    SetUpdateMethod {
        project_id: ProjectId,
        method: UpdateMethod,
    },
    /// `UpdateFromBase` (`MergeOf::Base`) or `Pull` (`MergeOf::Remote`) with the user's answer to
    /// `SyncOutcome::OnRemote`. `Merge` while a rebase with conflicts is found or under way takes
    /// that back first ("Merge instead"). Responds `Sync`.
    BringIn {
        thread_id: ThreadId,
        what: MergeOf,
        method: UpdateMethod,
        stash: bool,
    },
    /// Go back to the commits from before the last rebase (`Rebased::undo`). Responds `Sync`.
    UndoRebase {
        thread_id: ThreadId,
        stash: bool,
    },
    /// Replace the branch's commits on the remote after a rebase (`Rebased::push`), only while it
    /// is at the commit `expect` there. Responds `Ok`.
    ForcePush {
        thread_id: ThreadId,
        expect: String,
    },
    /// After `SyncOutcome::Replaced`: keep the own commits as a new branch, and take the remote's.
    /// Responds `Sync`.
    TakeRemote {
        thread_id: ThreadId,
        stash: bool,
    },
    // Moving a thread (appended together, v40). For a person's press only: agents have no tool for
    // it.
    /// What `MoveThread` has to be asked about: to a worktree for a thread in the local checkout,
    /// else back. Responds `MovePreview`.
    PreviewMove {
        thread_id: ThreadId,
    },
    /// Move an idle thread, and those of its sub-threads that work in the same folder, to a
    /// worktree of its own, or all threads of a worktree back to the local checkout. Its session
    /// goes along. Responds `Sync`: `Blocked` names the changed files of the local checkout, which
    /// `stash` puts away; after `Conflicts` there is an [`OpenMerge`] in the worktree.
    MoveThread {
        thread_id: ThreadId,
        to: MoveTo,
        stash: bool,
    },
    /// How long idle agents stay and the CPU priority agents run at. Responds `AgentLimits`.
    /// Send only to a server that announced them (`EphemeralEvent::AgentLimits`).
    GetAgentLimits,
    /// Change them; `None` leaves a value as it is. Responds `AgentLimits`.
    SetAgentLimits {
        sub_thread_minutes: Option<u32>,
        other_minutes: Option<u32>,
        warm: Option<u32>,
        priority: Option<AgentPriority>,
    },
    /// The skills of every harness for a project's folder (appended, v40). Responds `Skills` within
    /// a second or so; while a harness in `SkillList::asked` is `waiting`, ask again for the rest.
    /// Send only to a server that announced it (`EphemeralEvent::ListsSkills`).
    ListSkills {
        project_id: ProjectId,
        /// Do not use the kept lists: for the first ask only. With it on the asks for the rest,
        /// every one starts the harnesses again.
        again: bool,
    },
    /// The models of a harness and the effort levels of each, without a thread. Responds
    /// `HarnessModels` (appended, v40). Send only to a server that announced
    /// `EphemeralEvent::RunDefaults`.
    HarnessModels {
        provider: Provider,
    },
    /// What new threads of a project run on; `None` forgets it. Responds `Ok`, and every client
    /// gets `RunDefaults`. Send only to a server that announced `EphemeralEvent::RunDefaults`.
    SetProjectRuns {
        project_id: ProjectId,
        runs: Option<RunsWith>,
    },
    /// The effort of a sub-thread for which an agent names none. Responds `Ok`, and every client
    /// gets `RunDefaults`. Send only to a server that announced `EphemeralEvent::RunDefaults`.
    SetChildEffort(ChildEffort),
    /// Go on with a thread that a limit stopped, on the harness and model picked. Responds `Ok`.
    /// Send only to a server that announced `EphemeralEvent::RunDefaults`.
    GoOnWith {
        thread_id: ThreadId,
        provider: Provider,
        model: Option<String>,
        effort: Option<Effort>,
        extra: bool,
    },
    /// Turn the harness's own extra mode (`ExtraMode`) on or off for a thread. Responds `Ok`, and
    /// every client gets `RunDefaults`. Send only to a server that announced
    /// `EphemeralEvent::RunDefaults`.
    SetThreadExtra {
        thread_id: ThreadId,
        on: bool,
    },
    /// Texts that the user did not type, such as what they pasted into the message box: what
    /// stands in them is not their own words in the messages that follow, whatever the thread.
    /// At most 64 texts and 1 MiB. Responds `Ok`; send it before the prompt. Send only to a
    /// server that announced `EphemeralEvent::RunDefaults`.
    NotTyped {
        texts: Vec<String>,
    },
    /// Let language servers run in the thread's project, which can run its code (build scripts,
    /// plugins). Until then `LspDiagnostics` and `LspHover` fail with `LANGUAGE_SERVERS_OFF`.
    /// From the server's own machine only; `ForgetActionsTrust` takes it back. Responds `Ok`
    /// (appended, v40).
    AllowLanguageServers {
        thread_id: ThreadId,
    },
    // Helpers: a harness's own sub-agents (appended, v40). Send these only to a server that
    // announced `EphemeralEvent::ShowsHelpers`.
    /// What each helper of a thread did last. Responds `Helpers`; `HelperChanged` goes on from
    /// there.
    GetHelpers {
        thread_id: ThreadId,
    },
    /// The steps and messages of a helper that are new or changed after `after`, which is
    /// `HelperSteps::rev` of the last answer, or 0 for all. Responds `Helper`. This is the only
    /// way they are sent: a client asks while it has the helper open.
    GetHelper {
        thread_id: ThreadId,
        call_id: String,
        after: u64,
    },
    /// The user pressed play on a script in the chat: run `script` with `shell`, on a terminal of
    /// its own in the thread's workspace. Only a press by the user sends it; no tool of an agent
    /// does. The permission mode does not limit it, and the agent is not told. The same script
    /// that still runs is not started again. Responds `Runs` with its run (appended, v40). Send
    /// only to a server that announced `EphemeralEvent::RunsScripts`.
    RunScript {
        thread_id: ThreadId,
        shell: ScriptShell,
        /// At most `SCRIPT_MAX` bytes.
        script: String,
    },
    /// What these projects' folders hold, read when asked. `full` adds the branch, the commits
    /// that are not pushed and the files that are not committed, which can take seconds in a
    /// large repository. At most `FACTS_PROJECTS` of them. Responds `ProjectFacts`, without the
    /// ids it does not know (appended, v40). Send only to a server that announced
    /// `EphemeralEvent::TellsProjects`.
    ProjectFacts {
        projects: Vec<ProjectId>,
        full: bool,
    },
    /// Appended, v40. Say what a project of this computer is linked to (see `ProjectLink`). With
    /// `rev`, only if that is still the revision it has (0: it has none), so that what was said
    /// elsewhere meanwhile is kept. Responds `Ok`, also when nothing changed, and every client is
    /// told. Only sent to a server that sent `EphemeralEvent::ProjectLinks`.
    SetProjectLink {
        project_id: ProjectId,
        linked: Vec<ProjectId>,
        rev: Option<u32>,
        carried: bool,
    },
    /// How long the model took to begin its answer and how long it thought, for each turn of the
    /// thread that has ended, or for `turn_id` alone. Responds `TurnTimes` (appended, v40). Send
    /// only to a server that announced `EphemeralEvent::TimesTurns`.
    GetTurnTimes {
        thread_id: ThreadId,
        turn_id: Option<TurnId>,
    },
    // Widgets (appended together, v40). Send these only to a server that announced
    // `EphemeralEvent::ShowsWidgets`.
    /// The widgets of these scopes whose revision differs from the one in `have`, and the ids in
    /// `have` that are not among them any more. From here on the connection hears of changes in
    /// these scopes, and in no others: each ask replaces the last one's, and an empty list ends
    /// it. At most `WIDGET_SCOPES` scopes and `WIDGET_HAVE` ids. Responds `Widgets`. A client has
    /// one under way at a time and gathers the changes meanwhile.
    GetWidgets {
        scopes: Vec<WidgetScope>,
        have: Vec<WidgetHave>,
    },
    /// The user changes a widget. `change` is a JSON object with one of: `{"fold": bool, "on":
    /// "computer" | "phone"}`, `{"hide": bool}`, `{"remove": true}`. One that the server does not
    /// know is refused with the reason. The last one wins. Responds `Ok`.
    SetWidget {
        id: String,
        change: String,
    },
    /// The user presses a button, or a row that does something. Responds `WidgetPressed`.
    PressWidget {
        id: String,
        /// The `id` of the part or row, or `title`.
        part: String,
        /// Its `act`: another one than it has now is refused, as what it does has changed.
        act: u64,
        /// What was entered in the parts that the button `takes`, as a JSON object by their ids: a
        /// text of a `choice`, a boolean of a `switch`. Empty for none.
        values: String,
        /// From `WidgetPressed::Ask`, once the user said yes to its text.
        confirm: Option<String>,
        /// The chat it was pressed in, which has to belong to the widget's scope.
        thread: Option<ThreadId>,
    },
    // The list of what runs without asking (appended together, v40). For a person's press only:
    // agents have no tool for any of them. Send these only to a server that announced
    // `EphemeralEvent::AllowedChanged`.
    /// Answer an approval with yes, and put what it asks for on the list. Only for one whose card
    /// offers it (`bunshn_client::words::offers`), and that scope. Responds `Ok`.
    AllowFor {
        approval_id: ApprovalId,
        scope: AllowScope,
    },
    /// Responds `Allowed`.
    ListAllowed,
    /// Take a line off the list: from then on it is asked about again. Responds `Ok`, also when it
    /// is gone already.
    TakeBackAllowed {
        id: i64,
    },
    // Automations page (appended together, v40). Send only to a server that announced
    // `EphemeralEvent::TracksAutomations`.
    /// The options and latest runs of every automation. Responds `AutomationLogs`.
    GetAutomationLogs,
    /// Replace the options of the automation `id`; every client gets it as `AutomationSaved`
    /// again. Responds `Ok`.
    SetAutomationOptions {
        id: String,
        options: AutomationOptions,
    },
    /// Have an agent turn `text`, a sentence of the user's, into an automation, for the form:
    /// nothing is stored. Responds `Automation` with an empty `id`.
    DraftAutomation {
        project_id: ProjectId,
        text: String,
    },
    /// Send a message that its device keeps until this is answered, and sends again if the answer
    /// was lost: it arrives once. For every message: to a thread, working or not, with or without
    /// files, or the first one of a new thread. The server sends it to an idle agent and queues it
    /// for one that works. Responds `Thread` for a first message, else `Ok`; the same for one that
    /// it has already, and `Ok` if the thread that it made is gone. After an error nothing of it is
    /// left, and the device may send it again. Appended, v40. Send only to a server that announced
    /// `EphemeralEvent::TakesMessages`.
    SendMessage(Outgoing),
    // Observability (appended together, v40). Send these only to a server that announced
    // `EphemeralEvent::ShowsFigures`.
    /// The totals and figures of a whole thread. With `subs` its sub-threads, at any depth, are
    /// added in. Responds `Figures`.
    GetFigures {
        thread_id: ThreadId,
        subs: bool,
        /// The totals and tools of this turn alone, without the sub-threads' work. `turns` still
        /// has them all.
        turn: Option<TurnId>,
    },
    /// One page of a thread's events, as `EventAsk` says. Responds `Events`.
    GetEvents {
        thread_id: ThreadId,
        ask: EventAsk,
    },
    /// The input and output of the event `id` of this thread. Responds `EventDetail`.
    GetEventDetail {
        thread_id: ThreadId,
        id: String,
    },

    // Where the tools of the computer's app are (appended together, v40). Send only to a server
    // that announced `EphemeralEvent::TakesLayout`. `bunshn_client::layout` has the JSON.
    /// What is where in this app, now and after each change. `shows` is for agents to read;
    /// `keep` is the app's own and goes back to it or another one with `LastLayout`. Each at most
    /// `LAYOUT_MAX` bytes. From here on the server may send `ArrangeLayout` on this connection.
    /// Responds `Ok`.
    TellLayout {
        shows: String,
        keep: String,
    },
    /// The `keep` that any app told last, for an app that has no arrangement yet. Responds
    /// `LastLayout`.
    LastLayout,
    /// The answer to `EphemeralEvent::ArrangeLayout`: what the agent is told. `Err` says why
    /// nothing was changed. Only from the connection that was asked. Responds `Ok`.
    LayoutDone {
        ask: u64,
        result: Result<String, String>,
    },
    /// The addresses on the server's computer that the thread's running commands printed (appended,
    /// v40). Send only to a server that announced `EphemeralEvent::FindsAddresses`. Responds
    /// `Addresses`.
    GetAddresses {
        thread_id: ThreadId,
    },

    /// Whether agents whose harness has nothing like it get `run_script`, with which one script
    /// makes many calls. For a person's press only. Send only to a server that sent
    /// `EphemeralEvent::CodeMode`, which also tells the change. Responds `Ok` (appended, v40).
    SetCodeMode {
        on: bool,
    },
    /// The icon and the colour by which every client shows this server's computer; `None` leaves
    /// that one as it is. Send only to a server that sent `EphemeralEvent::ComputerLook`, which
    /// also tells the change. Responds `Ok` (appended, v40).
    SetComputerLook(ComputerLook),
}

/// How a computer is shown: names out of `bunshn_client::look`. What is `None` was never chosen: a
/// client shows a default, as it does for a name that it does not know.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ComputerLook {
    pub icon: Option<String>,
    pub colour: Option<String>,
}

/// The most bytes of a name in `ComputerLook`.
pub const LOOK_NAME_MAX: usize = 32;

/// The most bytes of each part of `Request::TellLayout`.
pub const LAYOUT_MAX: usize = 64 * 1024;

/// The version of a widget's content (`Widget::content`) that this build knows. It rises only when
/// a part that was there changes its meaning.
pub const WIDGET_SCHEMA: u32 = 1;
/// The most scopes that a connection asks about, and the most widgets it says it has.
pub const WIDGET_SCOPES: usize = 64;
pub const WIDGET_HAVE: usize = 10_000;
/// The most bytes of widgets in one answer.
pub const WIDGETS_MAX: usize = 4 * 1024 * 1024;

/// Whose widgets: `kind` is `thread` or `project`, `id` that one's. A client skips a kind that it
/// does not know.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct WidgetScope {
    pub kind: String,
    pub id: String,
}

/// A widget that a client has (`Request::GetWidgets`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WidgetHave {
    pub id: String,
    pub rev: u64,
}

/// A small card that an agent or Bunshn itself puts in the app. Nothing can be added to this
/// struct, as it stands in lists: what may grow is JSON, in `about` and `content`.
/// `bunshn_client::widgets` reads both.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Widget {
    /// Made by the server, unique on it and never used again.
    pub id: String,
    /// Of all widgets of the server no two states have the same, also after a restart.
    pub rev: u64,
    pub scope: WidgetScope,
    /// `chat.side`. A client skips a place that it does not know.
    pub place: String,
    /// JSON: who made it, and what the user set.
    pub about: String,
    /// JSON: what it shows.
    pub content: String,
}

/// The answer to `Request::GetWidgets`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Widgets {
    pub list: Vec<Widget>,
    pub gone: Vec<String>,
    /// There are more than one answer takes: ask again with what you have now.
    pub more: bool,
}

/// The answer to `Request::PressWidget`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WidgetPressed {
    Done,
    /// Nothing is done yet. Ask the user this, and after a yes press again with `confirm`. It
    /// holds once, for a minute, on this connection, and for the same press.
    Ask {
        text: String,
        confirm: String,
    },
    /// Put this into the message box; the user sends it.
    Put {
        text: String,
        files: Vec<UnsentFile>,
    },
    /// Open this: JSON, an object with one of `tool`, `thread`, `file` (with `line`), `web` and `log`
    /// (a check's, for `Request::GetCheckLog`, with its `name` and maybe its `page`).
    Open {
        target: String,
    },
    /// As `Ask`, with more than one way to go on: press again with the `confirm` of the one that the
    /// user picks, and any of them ends the question. Without `ways` it only tells something. It
    /// answers only the action `command`, which a client from before it does not offer (appended,
    /// v40).
    Choose {
        text: String,
        ways: Vec<WidgetWay>,
    },
}

/// One way on from `WidgetPressed::Choose`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WidgetWay {
    pub label: String,
    pub confirm: String,
}

/// How far a yes that lasts goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AllowScope {
    /// The thread that asks, without its sub-threads.
    Thread,
    /// Every thread of its project.
    Project,
    /// Every thread of this server.
    Everywhere,
}

/// One line of the list of what runs without asking (`Request::ListAllowed`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllowedLine {
    pub id: i64,
    pub scope: AllowScope,
    /// Of a line for a thread or a project.
    pub thread_id: Option<ThreadId>,
    pub project_id: Option<ProjectId>,
    /// `command` or `tool`. A later server may have others: show `text` with this word beside it.
    pub kind: String,
    /// The whole command, or the tool.
    pub text: String,
    /// Where the command runs; in another folder it is asked about.
    pub folder: Option<String>,
    /// Who runs it, such as `Claude Code, Bash`: the same words elsewhere are another command.
    pub by: String,
    /// Unix milliseconds.
    pub added_at: i64,
}

/// A message on its way from a device (`Request::SendMessage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outgoing {
    /// Its number: `MESSAGE_ID` hex digits, made at random by the device, and the same each time it
    /// sends this message.
    pub id: String,
    /// What is sent, as its box had it: `files` counts here. A new thread needs its `setup`.
    pub message: Unsent,
    /// A running turn takes it at once, as `SteerPrompt`.
    pub steer: bool,
    /// The thread was not settled when the user wrote this: refused if it is by now.
    pub open: bool,
    /// How long ago the user wrote it, in ms; by the device's own clock, which may be wrong.
    pub waited_ms: u64,
    /// The harness's own extra mode of a new thread (`SetThreadExtra`), set before its first turn.
    /// `None`: as the server would have it.
    pub extra: Option<bool>,
    pub reads: Reads,
}

/// Length of `Outgoing::id`.
pub const MESSAGE_ID: usize = 32;

/// How the device that sends a message shows the chat. Only values: what the agent is told of them
/// is the server's to say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Reads {
    pub shows: Shows,
    /// New replies of this chat are read aloud.
    pub aloud: bool,
}

/// How much of an agent's work a device shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Shows {
    #[default]
    All,
    /// One line for the steps.
    Summarised,
    /// Only the last reply of a turn.
    Minimal,
}

/// What the server measured of a turn, whichever harness ran it. Not fields of `TurnInfo`, which
/// older clients decode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnTimes {
    pub turn_id: TurnId,
    /// Milliseconds from giving the agent the message to the first sign of its answer: thinking,
    /// text or a tool call. `None`: no answer began, or the agent began the turn by itself.
    pub begin_ms: Option<u64>,
    /// Milliseconds the model thought, summed over the turn; never 0. `None`: not reported, the
    /// harness passed on no thinking.
    pub thinking_ms: Option<u64>,
}

/// A page of events holds no more than this.
pub const EVENT_PAGE: u32 = 200;

/// A thread's totals and figures (`Response::Figures`), worked out by the server over the whole
/// thread.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Figures {
    pub thread_id: ThreadId,
    /// Whether the sub-threads are added in.
    pub subs: bool,
    pub totals: Totals,
    /// This thread's own turns, oldest first.
    pub turns: Vec<TurnFigures>,
    /// Most calls first.
    pub tools: Vec<ToolFigures>,
    /// Every sub-thread, whether or not it is added in.
    pub sub_threads: Vec<SubFigures>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Totals {
    /// Time in turns; work done side by side counts once. It is the sum of the four below.
    pub worked_ms: u64,
    /// For an approval or an answer.
    pub waited_ms: u64,
    pub tools_ms: u64,
    pub thinking_ms: u64,
    /// The rest.
    pub model_ms: u64,
    pub calls: u32,
    pub failed: u32,
    /// `None`: no turn reported what it cost.
    pub cost_usd: Option<f64>,
    pub tokens: Option<u64>,
    /// Of this thread's latest turn that said.
    pub context_used: Option<u64>,
    pub context_window: Option<u64>,
    pub files_changed: u32,
    pub additions: u32,
    pub deletions: u32,
    pub commands: u32,
    pub web_calls: u32,
    pub allowed: u32,
    pub denied: u32,
    pub waiting: u32,
    pub started: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnFigures {
    pub turn_id: TurnId,
    /// From 1.
    pub number: u32,
    pub started_at: i64,
    pub ms: u64,
    pub running: bool,
    pub failed: bool,
    /// The first line of the message that began it; empty if the agent began it by itself.
    pub prompt: String,
    /// The id of that message, to find the turn in the chat.
    pub message: Option<i64>,
    pub calls: u32,
    pub cost_usd: Option<f64>,
    pub tokens: Option<u64>,
    /// Tokens in the model's context after the turn.
    pub context: Option<u64>,
    /// `None`: not recorded (an older turn, or one that still runs).
    pub times: Option<TurnTimes>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolFigures {
    /// As the harness names it.
    pub name: String,
    pub calls: u32,
    pub failed: u32,
    /// The median.
    /// `None`, both: no call's length was recorded.
    pub usual_ms: Option<u64>,
    pub slowest_ms: Option<u64>,
    pub total_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubFigures {
    pub thread_id: ThreadId,
    pub calls: u32,
    pub ms: u64,
    pub cost_usd: Option<f64>,
}

/// Which events of a thread to give (`Request::GetEvents`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventAsk {
    /// With the sub-threads' events.
    pub subs: bool,
    /// Of this turn alone.
    pub turn: Option<TurnId>,
    pub filter: EventFilter,
    /// Longest first, else newest first.
    pub slowest: bool,
    /// `Events::next` of the page before.
    pub after: Option<EventCursor>,
    /// At most `EVENT_PAGE`.
    pub limit: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventFilter {
    #[default]
    All,
    Tools,
    /// Replies.
    Model,
    Thinking,
    /// Approvals and questions.
    Questions,
    SubThreads,
    /// Calls that failed.
    Errors,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventCursor {
    pub key: i64,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Events {
    pub events: Vec<ThreadEvent>,
    /// `None`: there are no more.
    pub next: Option<EventCursor>,
    /// All that the ask matches, over every page.
    pub total: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventKind {
    Thought,
    Reply,
    Tool,
    /// An approval or a question.
    Ask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventResult {
    Done,
    Failed,
    Running,
    Allowed,
    Denied,
    /// Not answered yet.
    Waiting,
    /// The turn ended without an answer.
    Dropped,
    /// An approval from before its answer was kept.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadEvent {
    /// For `GetEventDetail`, with `thread_id`.
    pub id: String,
    pub thread_id: ThreadId,
    pub kind: EventKind,
    /// When it began.
    pub at: i64,
    /// `None`: not recorded.
    pub ms: Option<u64>,
    /// The tool's name; empty for a thought or a reply.
    pub name: String,
    /// One line about it.
    pub line: String,
    pub result: EventResult,
    /// The number of the turn of its thread that it is in.
    pub turn: Option<u32>,
    /// A tool call's id, to find it in the chat.
    pub call_id: Option<String>,
    /// A reply's message id, likewise.
    pub message: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventDetail {
    pub id: String,
    pub input: String,
    pub output: String,
}

/// The most projects that one can be linked to, and the longest of their ids.
pub const LINKED: usize = 16;
pub const LINKED_ID: usize = 64;

/// What the user said of a project beside those on other computers, kept by its computer so that
/// every client of the user sees the same. It changes only what is shown: it gives no computer
/// a right over another. Two projects are linked when each names the other.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLink {
    pub project_id: ProjectId,
    pub linked: Vec<ProjectId>,
    /// Counts up with every change.
    pub rev: u32,
    /// Taken over from the links one device kept itself, not said since.
    pub carried: bool,
}

/// The most projects of one `Request::ProjectFacts`, and repositories told of each.
pub const FACTS_PROJECTS: usize = 200;
pub const FACTS_REPOS: usize = 20;

/// What a project's folders hold on the server's computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectFacts {
    pub project_id: ProjectId,
    /// The project's folder is not there.
    pub missing: bool,
    /// The repository the folder is in, or those right inside it, then those of the project's
    /// other folders.
    pub repos: Vec<RepoFacts>,
    /// There are more than `FACTS_REPOS`.
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoFacts {
    /// The name of its folder.
    pub name: String,
    /// `origin`, without a user or password in an address that could hold one.
    pub remote: Option<String>,
    /// The project's folder itself is in it.
    pub top: bool,
    /// The rest only with `full`, and `None` where git did not say in time. `branch` is `None`
    /// on a detached commit too.
    pub branch: Option<String>,
    /// Commits of local branches that no remote branch has.
    pub unpushed: Option<u32>,
    /// Files of the checkout that are not committed.
    pub uncommitted: Option<u32>,
    /// The remote could not be read, or was not looked at: it may still have one.
    pub unread: bool,
}

/// The most bytes of a script (`Request::RunScript`).
pub const SCRIPT_MAX: usize = 64 * 1024;

/// The kind of shell a script from the chat runs in; never another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ScriptShell {
    Bash,
    Sh,
    Zsh,
    PowerShell,
    Cmd,
}

impl ScriptShell {
    pub const ALL: [Self; 5] = [Self::Bash, Self::Sh, Self::Zsh, Self::PowerShell, Self::Cmd];

    /// `Run::action` of a script, which tells it apart from the agent's commands.
    pub fn run_name(self) -> &'static str {
        match self {
            Self::Bash => "bash script",
            Self::Sh => "sh script",
            Self::Zsh => "zsh script",
            Self::PowerShell => "PowerShell script",
            Self::Cmd => "cmd script",
        }
    }
}

impl Run {
    /// It is a script that the user ran from the chat.
    pub fn is_script(&self) -> bool {
        let name = self.action.as_deref();
        ScriptShell::ALL.iter().any(|s| name == Some(s.run_name()))
    }
}

/// What a helper did last.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperNow {
    /// The step of the thread, or of another helper, that called it.
    pub call_id: String,
    /// One line, at most 200 characters: the step it is on, else its last step or message.
    pub line: String,
    /// `line` is a message of it, not a step.
    pub said: bool,
    /// Grows with each change to its steps.
    pub rev: u64,
}

/// Steps and messages of a helper (`Request::GetHelper`), as a thread's timeline has them. Ids of
/// messages are the helper's own; they order its messages and steps, and name no message of the
/// thread.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperSteps {
    pub messages: Vec<Message>,
    pub tool_calls: Vec<ToolCall>,
    pub rev: u64,
    /// Older ones are not kept.
    pub cut: bool,
}

/// How the error begins where the user has not let language servers run in the project.
pub const LANGUAGE_SERVERS_OFF: &str = "language servers are off in this project";

/// Where `Request::MoveThread` goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MoveTo {
    /// A new worktree on a new branch, from the commit the local checkout is on. These changed
    /// files leave the local checkout with it.
    Worktree { branch: String, files: Vec<String> },
    /// The local checkout, which is switched to the worktree's branch.
    Switch,
    /// The local checkout as it is: the worktree's branch is merged into what is checked out.
    Merge,
}

/// `Request::PreviewMove`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovePreview {
    /// The worktree's branch; a free name for one that is still to be made.
    pub branch: String,
    /// The branch the local checkout is on.
    pub local: Option<String>,
    /// The changed files where the thread works now.
    pub files: Vec<MoveFile>,
    /// The other threads that move along.
    pub along: Vec<ThreadId>,
    /// Those that are in the local checkout already, for the way back.
    pub there: Vec<ThreadId>,
    /// The changed files of the local checkout, for the way back.
    pub in_the_way: Vec<InTheWay>,
    /// The way back: the commits that a merge brings into `local`. Else those of `local` that are
    /// on no remote, which the new branch has too.
    pub commits: u32,
    /// The commands that end.
    pub stops: Vec<String>,
    /// A terminal of the user ends too.
    pub terminal: bool,
    /// All that git ignores in the worktree, which goes with it: files, and folders with a `/`.
    pub ignored: Vec<String>,
    /// The files that git ignores and the new worktree gets a copy of.
    pub copies: Vec<String>,
    /// The repository's `.worktreeinclude` names them, not the project's own setting.
    pub listed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveFile {
    pub file: DirtyFile,
    pub additions: u32,
    pub deletions: u32,
    /// A turn of the thread, or of one that moves along, changed it.
    pub mine: bool,
    /// The other threads whose turns changed it, the last one first.
    pub others: Vec<ThreadId>,
}

/// A merge with conflicts in a checkout, from when they are found until it is finished or undone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenMerge {
    pub project_id: ProjectId,
    /// Who asked. The other threads of the checkout have to do with it too.
    pub thread_id: ThreadId,
    /// The worktree, or the own folder of a thread, it is in; `None` for the project's checkout.
    pub worktree: Option<String>,
    pub what: MergeOf,
    /// The branch that comes in, or the one the stash was taken on.
    pub from: String,
    /// The branch that is checked out.
    pub into: String,
    /// How many commits come in.
    pub commits: u32,
    /// `false`: only found, and no file was touched.
    pub started: bool,
    pub files: Vec<MergeFile>,
    /// Somebody else made the merge commit, such as the agent. `FinishMerge` then leaves it at
    /// that, and `AbortMerge` works until the next commit or push.
    pub committed: bool,
    /// It was cut off half way: `AbortMerge` is all that is left to do.
    pub stuck: bool,
    /// The branch is rebased, one commit at a time: `FinishMerge` goes on to the next that
    /// conflicts, if there is one. `Keep::Ours` is still the branch's side (appended, v39).
    #[serde(default)]
    pub step: Option<RebaseStep>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RebaseStep {
    /// The commit that is made again, counted from 1.
    pub at: u32,
    pub of: u32,
    /// Its first line.
    pub subject: String,
}

/// A branch that was rebased, while that can be undone or has to be pushed with force.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rebased {
    pub project_id: ProjectId,
    /// Who asked.
    pub thread_id: ThreadId,
    pub branch: String,
    /// The branch it now stands on.
    pub from: String,
    /// How many commits were made again.
    pub commits: u32,
    /// `UndoRebase` works: until the next commit or push.
    pub undo: bool,
    pub push: Option<Replaces>,
}

impl Rebased {
    /// Whether it is about the branch that `t` works on: git has a branch in one checkout only.
    pub fn is_in(&self, t: &Thread) -> bool {
        self.project_id == t.project_id && t.branch.as_ref() == Some(&self.branch)
    }
}

/// What a force-push does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Replaces {
    pub remote: String,
    /// The branch's own commits here, and those on the remote that go.
    pub commits: u32,
    pub on_remote: u32,
    /// For `ForcePush`.
    pub expect: String,
    /// Somebody pushed meanwhile: `Pull` first, and then a plain push will do.
    pub moved: bool,
}

/// What the user is asked before commits that are on a remote are made again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RebaseAsk {
    pub branch: String,
    pub remote: String,
    /// The commits that get new ids, and how many of them are on the remote.
    pub commits: u32,
    pub on_remote: u32,
}

impl OpenMerge {
    /// The places left, of all there were.
    pub fn places(&self) -> (u32, u32) {
        let sum = |n: fn(&MergeFile) -> u32| self.files.iter().map(n).sum();
        (sum(|f| f.left), sum(|f| f.places))
    }

    /// Whether it is in the checkout that `t` works in.
    pub fn is_in(&self, t: &Thread) -> bool {
        self.project_id == t.project_id
            && match (&self.worktree, &t.workspace) {
                (None, Workspace::Main) => true,
                (Some(at), Workspace::Worktree { path, .. } | Workspace::Folder { path }) => {
                    at == path
                }
                _ => false,
            }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergeOf {
    /// `UpdateFromBase`.
    Base,
    /// `Pull`.
    Remote,
    /// The parent's branch comes in here first, as `MergeIntoParent` found conflicts.
    Parent,
    /// A stash comes back: the files stay uncommitted.
    Stash,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeFile {
    pub path: String,
    /// The places both sides changed; 1 for a file that has no lines to choose from.
    pub places: u32,
    pub left: u32,
    /// The last commit that comes in and changed it: its first line, and when (Unix ms).
    pub last: Option<(String, i64)>,
}

/// `Request::GetConflict`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictFile {
    pub path: String,
    /// For `ResolveConflict`.
    pub version: String,
    pub parts: Vec<ConflictPart>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConflictPart {
    /// Whole lines that are not, or no longer, in question.
    Text(String),
    /// A place, counted from 0 in the file, as each side has it.
    Place { ours: String, theirs: String },
    /// The whole file: one side deleted it, or it is no text.
    Whole { ours: Side, theirs: Side },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    Deleted,
    /// Its size in bytes.
    File(u64),
}

/// What becomes of a place both sides changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Keep {
    /// The checked-out branch's.
    Ours,
    /// What comes in.
    Theirs,
    /// Ours, then theirs.
    Both,
    Text(String),
}

/// The most of a check's log that is read, from its end.
pub const MAX_CHECK_LOG: usize = 64 * 1024;
/// The most logs that `Request::PrepareCheckFix` attaches.
pub const MAX_CHECK_LOGS: usize = 3;

/// What `Request::SwitchBranch` switches to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SwitchTo {
    Local(String),
    /// One of a remote, such as `origin/x`: gets a local branch that follows it.
    Remote(String),
    /// A new one, from where the checkout is.
    New(String),
}

/// What becomes of the stashes of a thread that is deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StashFate {
    KeepAsBranch,
    Delete,
}

/// Uncommitted changes that Bunshn put away: all of a checkout, for one thread and one branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stash {
    pub id: String,
    pub project_id: ProjectId,
    pub thread_id: ThreadId,
    /// Where it was taken.
    pub branch: String,
    /// The worktree it was taken in; `None` for the project's own checkout, which all threads
    /// without a worktree share: it is theirs as well.
    pub worktree: Option<String>,
    /// Unix milliseconds.
    pub created_at: i64,
    pub files: u32,
    /// The files that kept it from coming back, the last time that was tried.
    pub conflicts: Vec<String>,
}

/// The branches of a checkout, for its menu.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchList {
    /// `None` while HEAD is detached.
    pub current: Option<String>,
    /// No commits yet: only a new branch can be made.
    pub empty: bool,
    /// `merge` or `rebase` while one is under way: nothing can be switched or updated then.
    pub busy: Option<String>,
    /// The last changed first.
    pub branches: Vec<BranchInfo>,
    /// The remote the branch is pushed to and pulled from.
    pub remote: Option<String>,
    /// Commits the remote has and this branch lacks.
    pub behind: u32,
    /// Commits that are on no remote yet.
    pub ahead: u32,
    /// What `UpdateFromBase` merges, and how many commits that has more.
    pub base: Option<String>,
    pub base_behind: u32,
    /// Why the remote could not be reached.
    pub fetch_error: Option<String>,
    /// `UpdateFromBase` rebases the branch (appended, v39).
    pub rebases: bool,
    /// Why it merges although the project is set to rebase (appended, v39).
    pub merges_why: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchInfo {
    /// `origin/x` for one that only the remote has.
    pub name: String,
    pub remote: bool,
    /// Its last commit, Unix milliseconds.
    pub at: i64,
    /// Checked out elsewhere: git allows a branch in one checkout only.
    pub held: Option<BranchHolder>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BranchHolder {
    /// The worktree of this thread.
    Thread(ThreadId),
    /// The project's own checkout.
    Local,
    /// A worktree no thread has.
    Folder(String),
}

/// How a switch, pull, update or the return of a stash ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncOutcome {
    Done,
    /// These changed files are in the way; nothing was done.
    Blocked(Vec<InTheWay>),
    /// These files conflict; nothing was done. For an update or a pull there is an [`OpenMerge`]
    /// now.
    Conflicts(Vec<String>),
    /// Commits that are on the remote would get new ids; nothing was done. `BringIn` is the answer
    /// (appended, v39).
    OnRemote(RebaseAsk),
    /// The remote's branch was replaced from elsewhere, and this many commits are only here;
    /// nothing was done. `TakeRemote` goes on (appended, v39).
    Replaced(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InTheWay {
    pub file: DirtyFile,
    /// Another thread of this checkout whose turn changed it last.
    pub thread: Option<ThreadId>,
}

/// What `Request::CommitHunks` takes of one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitFile {
    pub path: String,
    /// Hunks of its `DiffScope::Uncommitted` diff; `None` for the whole file.
    pub hunks: Option<Vec<Hunk>>,
}

/// A value that must not be printed: `Debug` hides it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(…)")
    }
}

impl From<String> for Secret {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for Secret {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// Which pull request API a git host speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ForgeKind {
    GitHub,
    GitLab,
    /// Bitbucket Cloud.
    Bitbucket,
    /// Bitbucket Data Center.
    BitbucketServer,
}

/// A git host and the account signed in to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Forge {
    /// `github.com`, or a self-hosted address.
    pub host: String,
    /// `None` when the server could not tell what the host runs.
    pub kind: Option<ForgeKind>,
    /// Who is signed in; `None` when nobody is.
    pub user: Option<String>,
    /// The server can sign in to this host with a code (`ForgeSignIn`).
    pub code_sign_in: bool,
}

/// A sign-in code for the user to enter at `verification_uri`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceCode {
    pub user_code: String,
    pub verification_uri: String,
    /// Seconds to wait between `ForgeSignInPoll` requests.
    pub interval: u32,
    /// Seconds until the code stops working.
    pub expires_in: u32,
}

/// Longest `Request::Transcribe` clip: 60 seconds at 16 kHz. Attention memory grows with the
/// square of the clip, so longer ones would need gigabytes.
pub const MAX_TRANSCRIBE_SAMPLES: usize = 60 * 16_000;
/// A hello token that starts with this is a pairing code: short-lived and good for one
/// connection (the QR code and link for a phone carry one, never the lasting token).
pub const PAIR_CODE_PREFIX: &str = "pair-";

/// Longest `Request::Speak` text. Clients send a reply a few sentences at a time.
pub const MAX_SPEAK_CHARS: usize = 2_000;

/// What one thread did over a period (`Response::Overview`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadActivity {
    pub thread_id: ThreadId,
    /// Oldest first.
    pub turns: Vec<TurnInfo>,
    /// Times the thread sat blocked on the user's approval, oldest first.
    pub waits: Vec<Wait>,
}

/// An approval wait: requested at `started_at`, answered (or dropped) at `ended_at`, Unix ms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wait {
    pub started_at: i64,
    /// `None` while still waiting.
    pub ended_at: Option<i64>,
}

/// A definition found by tree-sitter (`Response::Symbols`, `CodeFile`). Lines are 0-based.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeSymbol {
    pub name: String,
    /// `function`, `method`, `class`, `interface`, `module`, `macro`, `constant`, `type`.
    pub kind: String,
    pub path: String,
    pub line: u32,
    pub end_line: u32,
    /// Nesting: 0 at the top level, 1 inside a class or impl.
    pub depth: u32,
    /// The definition's first line, trimmed.
    pub signature: String,
    /// How many places in the workspace use this name.
    pub refs: u32,
}

/// One file of the code map.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodeFile {
    pub path: String,
    /// Importance relative to the top file (1.0).
    pub rank: f32,
    pub defs: u32,
    /// Top-level definitions and their direct members.
    pub symbols: Vec<CodeSymbol>,
}

/// How serious a language-server diagnostic is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Severity {
    Error,
    Warning,
    Info,
    Hint,
}

/// A language-server diagnostic (`Response::Diagnostics`). Lines and columns are 0-based;
/// columns count chars.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspDiagnostic {
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
    pub severity: Severity,
    pub message: String,
    /// The tool that reported it (`rustc`, `clippy`, `ts`).
    pub source: Option<String>,
    pub code: Option<String>,
}

impl Request {
    /// The thread a request is about, if any (clients with several servers route by it).
    pub fn thread_id(&self) -> Option<&ThreadId> {
        match self {
            Request::SendPrompt { thread_id, .. }
            | Request::GetMessages { thread_id, .. }
            | Request::Interrupt { thread_id, .. }
            | Request::SetThreadOptions { thread_id, .. }
            | Request::GetTimeline { thread_id, .. }
            | Request::SetThreadProvider { thread_id, .. }
            | Request::RenameThread { thread_id, .. }
            | Request::GetTurns { thread_id, .. }
            | Request::GetDiff { thread_id, .. }
            | Request::RevertFile { thread_id, .. }
            | Request::RevertHunk { thread_id, .. }
            | Request::CommitHunks { thread_id, .. }
            | Request::RewindToTurn { thread_id, .. }
            | Request::CreateWorktree { thread_id, .. }
            | Request::GetGitStatus { thread_id, .. }
            | Request::ListBranches { thread_id, .. }
            | Request::Commit { thread_id, .. }
            | Request::MergeIntoParent { thread_id }
            | Request::SendWithFiles { thread_id, .. }
            | Request::SteerPrompt { thread_id, .. }
            | Request::EditQueuedPrompt { thread_id, .. }
            | Request::MoveQueuedPrompt { thread_id, .. }
            | Request::SendQueuedNow { thread_id, .. }
            | Request::PreviewHandoff { thread_id }
            | Request::ListThreadNotes { thread_id }
            | Request::SetHandoff { thread_id, .. }
            | Request::GetHandoff { thread_id, .. }
            | Request::ResumeAtReset { thread_id }
            | Request::CancelResume { thread_id }
            | Request::GoOn { thread_id, .. }
            | Request::Push { thread_id, .. }
            | Request::CreatePullRequest { thread_id, .. }
            | Request::RemoveWorktree { thread_id, .. }
            | Request::GenerateCommitMessage { thread_id, .. }
            | Request::ListAgents { thread_id, .. }
            | Request::SetThreadAgent { thread_id, .. }
            | Request::ListModels { thread_id, .. }
            | Request::OpenTerminal { thread_id, .. }
            | Request::TerminalInput { thread_id, .. }
            | Request::ResizeTerminal { thread_id, .. }
            | Request::CloseTerminal { thread_id, .. }
            | Request::WatchTerminal { thread_id }
            | Request::ForkThread { thread_id, .. }
            | Request::ListDir { thread_id, .. }
            | Request::ReadFile { thread_id, .. }
            | Request::WriteFile { thread_id, .. }
            | Request::ReadImage { thread_id, .. }
            | Request::SetAgentAccess { thread_id, .. }
            | Request::SetAutoContinue { thread_id, .. }
            | Request::ArchiveThread { thread_id, .. }
            | Request::SettleThread { thread_id, .. }
            | Request::LspDiagnostics { thread_id, .. }
            | Request::LspHover { thread_id, .. }
            | Request::AllowLanguageServers { thread_id }
            | Request::CodeOutline { thread_id, .. }
            | Request::CodeSearch { thread_id, .. }
            | Request::CodeMap { thread_id }
            | Request::SetThreadEffort { thread_id, .. }
            | Request::GetTimelinePage { thread_id, .. }
            | Request::GetTimelineAround { thread_id, .. }
            | Request::FindInThread { thread_id, .. }
            | Request::DeleteThread { thread_id }
            | Request::QueuePrompt { thread_id, .. }
            | Request::CancelQueuedPrompt { thread_id, .. }
            | Request::PinThread { thread_id, .. }
            | Request::MarkRead { thread_id }
            | Request::SetGoal { thread_id, .. }
            | Request::PauseGoal { thread_id }
            | Request::ResumeGoal { thread_id, .. }
            | Request::ClearGoal { thread_id }
            | Request::GetScratch { thread_id }
            | Request::SetScratch { thread_id, .. }
            | Request::DeleteScratch { thread_id, .. }
            | Request::GetRuns { thread_id }
            | Request::Run { thread_id, .. }
            | Request::ClearContext { thread_id }
            | Request::RestartAgent { thread_id }
            | Request::ListToolServers { thread_id, .. }
            | Request::ListBranchesDetailed { thread_id }
            | Request::Fetch { thread_id }
            | Request::SwitchBranch { thread_id, .. }
            | Request::Pull { thread_id, .. }
            | Request::UpdateFromBase { thread_id, .. }
            | Request::RestoreStash { thread_id, .. }
            | Request::StashToBranch { thread_id, .. }
            | Request::DropStash { thread_id, .. }
            | Request::GetPullRequest { thread_id }
            | Request::GetCheckLog { thread_id, .. }
            | Request::PrepareCheckFix { thread_id }
            | Request::MergePullRequest { thread_id, .. }
            | Request::SetAutoMerge { thread_id, .. }
            | Request::MarkPullRequestReady { thread_id }
            | Request::RunAction { thread_id, .. }
            | Request::PrepareRunFix { thread_id, .. }
            | Request::SkipSetup { thread_id }
            | Request::RetrySetup { thread_id }
            | Request::GetSharedActions { thread_id }
            | Request::TrustActions { thread_id, .. }
            | Request::StartMerge { thread_id, .. }
            | Request::SolveStash { thread_id, .. }
            | Request::PrepareMergeFix { thread_id }
            | Request::GetConflict { thread_id, .. }
            | Request::ResolveConflict { thread_id, .. }
            | Request::FinishMerge { thread_id }
            | Request::AbortMerge { thread_id }
            | Request::BringIn { thread_id, .. }
            | Request::UndoRebase { thread_id, .. }
            | Request::ForcePush { thread_id, .. }
            | Request::TakeRemote { thread_id, .. }
            | Request::PreviewMove { thread_id }
            | Request::MoveThread { thread_id, .. }
            | Request::DeleteThreadStashed { thread_id, .. }
            | Request::GoOnWith { thread_id, .. }
            | Request::SetThreadExtra { thread_id, .. }
            | Request::GetHelpers { thread_id }
            | Request::GetHelper { thread_id, .. }
            | Request::RunScript { thread_id, .. }
            | Request::GetTurnTimes { thread_id, .. }
            | Request::GetFigures { thread_id, .. }
            | Request::GetEvents { thread_id, .. }
            | Request::GetEventDetail { thread_id, .. }
            | Request::GetAddresses { thread_id } => Some(thread_id),
            Request::PressWidget { thread, .. } => thread.as_ref(),
            Request::SendMessage(m) => m.message.to.thread(),
            Request::SpawnThread { parent_id, .. } => Some(parent_id),
            Request::SetUnsent(u) | Request::StartThread(u) => u.to.thread(),
            Request::Upload { to, .. }
            | Request::FindFiles { to, .. }
            | Request::ReadAttached { to, .. } => to.thread(),
            Request::StartWithFiles { start, .. } => start.to.thread(),
            Request::ListProjects
            | Request::AddProject { .. }
            | Request::NewProject { .. }
            | Request::CreateThread { .. }
            | Request::AnswerApproval { .. }
            | Request::ListHarnesses
            | Request::Mcp { .. }
            | Request::SaveAutomation(_)
            | Request::DeleteAutomation { .. }
            | Request::RunAutomation { .. }
            | Request::GetAutomationLogs
            | Request::SetAutomationOptions { .. }
            | Request::DraftAutomation { .. }
            | Request::TellLayout { .. }
            | Request::LastLayout
            | Request::LayoutDone { .. }
            | Request::SetCodeMode { .. }
            | Request::SetComputerLook(_)
            | Request::PolishText { .. }
            | Request::BrowseFolders { .. }
            | Request::Orchestrator
            | Request::SetAutoArchive { .. }
            | Request::HarnessDefault { .. }
            | Request::NotTyped { .. }
            | Request::PlanLimits { .. }
            | Request::LimitHistory { .. }
            | Request::SetAutoResume { .. }
            | Request::SetGoalDefaults(_)
            | Request::SetPromptSuggestions { .. }
            | Request::GetPromptSuggestions { .. }
            | Request::GetVoice { .. }
            | Request::DownloadVoice { .. }
            | Request::CancelVoiceDownload
            | Request::RemoveVoice
            | Request::ListCommands { .. }
            | Request::ListSkills { .. }
            | Request::ProjectFacts { .. }
            | Request::SetProjectLink { .. }
            | Request::Overview { .. }
            | Request::RemoveProject { .. }
            | Request::RemoveProjectStashed { .. }
            | Request::SetProjectSingleThread { .. }
            | Request::SetProjectFolders { .. }
            | Request::RenameProject { .. }
            | Request::SetProjectSteering { .. }
            | Request::SetProjectActions { .. }
            | Request::SuggestActions { .. }
            | Request::SetProjectSetup { .. }
            | Request::ForgetActionsTrust { .. }
            | Request::SetUpdateMethod { .. }
            | Request::Search { .. }
            | Request::AnswerQuestion { .. }
            | Request::AllowWithKeys { .. }
            | Request::Transcribe { .. }
            | Request::Speak { .. }
            | Request::PairToken
            | Request::GetGitSettings
            | Request::SetGitSettings { .. }
            | Request::GetAgentLimits
            | Request::SetAgentLimits { .. }
            | Request::ListForges
            | Request::ForgeSignIn { .. }
            | Request::ForgeSignInPoll { .. }
            | Request::ForgeSetToken { .. }
            | Request::ForgeSignOut { .. }
            | Request::RemoveDevice { .. }
            | Request::ListSharedTools
            | Request::CheckSharedTool(_)
            | Request::KeySharedTool { .. }
            | Request::SignInSharedTool { .. }
            | Request::SignedInSharedTool { .. }
            | Request::AddSharedTool { .. }
            | Request::SetSharedTool { .. }
            | Request::RemoveSharedTool { .. }
            | Request::FindSharedTools
            | Request::Follow { .. }
            | Request::ListNotes(_)
            | Request::SaveNote { .. }
            | Request::DeleteNote { .. }
            | Request::RestoreNote { .. }
            | Request::KeepNote { .. }
            | Request::PinNote { .. }
            | Request::SetMemory { .. }
            | Request::ListClients
            | Request::HarnessModels { .. }
            | Request::SetProjectRuns { .. }
            | Request::SetChildEffort(_)
            | Request::GetWidgets { .. }
            | Request::SetWidget { .. }
            | Request::AllowFor { .. }
            | Request::ListAllowed
            | Request::TakeBackAllowed { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Response {
    Ok,
    Projects(Vec<Project>),
    Project(Project),
    Thread(Thread),
    Messages(Vec<Message>),
    Timeline(Timeline),
    Turns(Vec<TurnInfo>),
    Diff(Vec<FileDiff>),
    GitStatus(GitStatus),
    Branches(Vec<String>),
    /// `number` is `None` when `url` is only a compare link for the user to open (no PR exists
    /// yet, and none is recorded on the thread).
    PullRequest {
        url: String,
        number: Option<u64>,
    },
    CommitMessage(String),
    /// `current` is the agent the session runs now.
    Agents {
        agents: Vec<AgentInfo>,
        current: Option<String>,
    },
    /// `current` is the model the session runs now, when known.
    Models {
        models: Vec<ModelInfo>,
        current: Option<String>,
    },
    /// The terminal is open. `scrollback` is its recent output (empty when new), ending at
    /// byte `end` of everything it has printed; live `TerminalOutput` continues from there
    /// (drop what lies before `end`).
    Terminal {
        scrollback: Vec<u8>,
        end: u64,
        fresh: bool,
    },
    Harnesses(Vec<HarnessInfo>),
    Dir(Vec<DirEntry>),
    File(FileText),
    /// A JSON-RPC reply; empty when the message was a notification.
    Mcp(String),
    Automation(Automation),
    Text(String),
    Folders(FolderList),
    /// `pending` is true when the language server was still working when the wait ran out, so
    /// more may follow on the next ask.
    Diagnostics {
        diagnostics: Vec<LspDiagnostic>,
        pending: bool,
    },
    Symbols(Vec<CodeSymbol>),
    CodeMap(Vec<CodeFile>),
    /// `effort` is the harness's own word ("medium", "ultra"), `None` when it has none.
    DefaultModel {
        model: Option<ModelInfo>,
        effort: Option<String>,
    },
    Commands(Vec<CommandInfo>),
    Overview(Vec<ThreadActivity>),
    /// One page of a thread's timeline. `more`: older messages exist (ask again with `before`
    /// set to the first message's id). `users_before`: user messages older than this page, so
    /// turns still pair with user messages by order.
    TimelinePage {
        timeline: Timeline,
        more: bool,
        users_before: u32,
    },
    /// Mono 16-bit samples at `rate` Hz.
    Audio {
        rate: u32,
        pcm: Vec<i16>,
    },
    Clients(Vec<ClientInfo>),
    /// The bytes of an image file.
    Image(Vec<u8>),
    GitSettings(GitSettings),
    Forges(Vec<Forge>),
    DeviceCode(DeviceCode),
    Scratch(Vec<ScratchPage>),
    Runs(Vec<Run>),
    /// `scrollback` and `end` as in `Terminal`. This output was written for a terminal of `cols`
    /// by `rows`, so replay it at that size. The server answers what the program asks its
    /// terminal; a client must not.
    RunOpened {
        scrollback: Vec<u8>,
        end: u64,
        cols: u16,
        rows: u16,
    },
    /// Empty too for a harness that does not report them.
    ToolServers(Vec<ToolServer>),
    SharedTools {
        tools: Vec<SharedTool>,
        /// Their keys are encrypted, with a key from that computer's keychain.
        keychain: bool,
    },
    FoundTools(Vec<FoundTool>),
    ToolCheck(ToolCheck),
    /// The page to open in the user's browser.
    ToolSignIn {
        url: String,
    },
    /// The id of a file taken with `Request::Upload`.
    Uploaded(String),
    /// How `MergeIntoParent` ended (appended, v10).
    Merge(MergeOutcome),
    Search(SearchResults),
    /// Oldest first.
    Found(Vec<FoundMessage>),
    /// Relative to the workspace, `/` between folders and at the end of one (v13).
    Paths(Vec<String>),
    /// (appended, v16)
    Handoff(Handoff),
    /// (appended, v19)
    PlanLimits(AccountLimits),
    /// Appended, v21, as `Sync`.
    BranchList(BranchList),
    Sync(SyncOutcome),
    /// Appended, v22, as the next two.
    PullRequestDetails(PullRequestDetails),
    /// Plain text; `None` when the host has no log of that check.
    CheckLog(Option<String>),
    CheckFix {
        text: String,
        files: Vec<UnsentFile>,
    },
    /// The files that offer something, each with what it offers (appended, v26).
    ActionSuggestions(Vec<SuggestedActions>),
    /// Appended, v28.
    SharedActions(SharedActions),
    /// Appended, v29.
    Written(Written),
    /// Oldest first (appended, v30).
    LimitHistory(Vec<LimitReading>),
    /// What runs in the thread's background and would end if the goal started (appended, v31).
    GoalWouldEnd(Vec<String>),
    /// `Request::SetPromptSuggestions` (appended, v32).
    PromptSuggestions(bool),
    /// Appended, v33.
    Voice(VoiceState),
    // Memory (appended, v36).
    Notes(Notes),
    Note(Note),
    /// Appended, v38.
    Conflicted(ConflictFile),
    /// Appended, v40.
    MovePreview(MovePreview),
    AgentLimits(AgentLimits),
    Skills(SkillList),
    /// Appended, v40. Only answers `Request::HarnessModels`, which is sent only to a server
    /// that announced `EphemeralEvent::RunDefaults`.
    HarnessModels(Vec<HarnessModel>),
    /// Appended, v40.
    Helpers(Vec<HelperNow>),
    Helper(HelperSteps),
    /// Appended, v40. Only answers `Request::ProjectFacts`.
    ProjectFacts(Vec<ProjectFacts>),
    /// Appended, v40. Only answers `Request::GetTurnTimes`. Oldest first. A turn that is not in it
    /// still runs, or was not recorded: it is from before servers measured this, or the server
    /// stopped while it ran.
    TurnTimes(Vec<TurnTimes>),
    /// Appended, v40. Only answers `Request::GetWidgets`.
    Widgets(Widgets),
    /// Appended, v40. Only answers `Request::PressWidget`.
    WidgetPressed(WidgetPressed),
    /// Appended, v40. Only answers `Request::ListAllowed`. Oldest first.
    Allowed(Vec<AllowedLine>),
    /// Appended, v40. Only answers `Request::GetAutomationLogs`.
    AutomationLogs(Vec<AutomationLog>),
    /// Appended, v40. Only answers `Request::GetFigures`.
    Figures(Box<Figures>),
    /// Appended, v40. Only answers `Request::GetEvents`.
    Events(Events),
    /// Appended, v40. Only answers `Request::GetEventDetail`.
    EventDetail(EventDetail),
    /// Appended, v40. Only answers `Request::LastLayout`. `None`: no app told one yet.
    LastLayout(Option<String>),
    /// Appended, v40. Only answers `Request::GetAddresses`.
    Addresses(Vec<RunAddress>),
}

/// An address that a running command printed, such as a development server's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunAddress {
    /// `Run::id`.
    pub run: u64,
    /// `http` or `https`, and a name of the server's own computer.
    pub address: String,
}

/// What one file of a project offers as actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestedActions {
    /// "package.json".
    pub file: String,
    pub actions: Vec<ProjectAction>,
}

/// What `Request::Search` found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResults {
    /// Threads found by what they are called, then the others, newest message first.
    pub threads: Vec<ThreadHits>,
    /// There are more than these.
    pub more: bool,
    /// The server is still indexing messages from before it could search; the oldest are missing.
    pub indexing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadHits {
    pub thread_id: ThreadId,
    /// Set when the thread itself matches, not only its messages.
    pub about: Option<AboutHit>,
    /// The newest few, newest first.
    pub messages: Vec<MessageHit>,
}

/// The part of a thread that matches, with its text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AboutHit {
    pub part: ThreadPart,
    pub snippet: Snippet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ThreadPart {
    Title,
    /// `#12 Its title`; without the title when the server does not know it.
    PullRequest,
    Branch,
    Project,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageHit {
    /// As in `Message::id`.
    pub id: i64,
    pub role: Role,
    pub created_at: i64,
    pub snippet: Snippet,
}

/// One line of text around a match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    pub text: String,
    /// Byte ranges of `text` that match, in order.
    pub marks: Vec<(u32, u32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundMessage {
    /// As in `Message::id`.
    pub id: i64,
    /// How often the text is in it.
    pub count: u32,
}

/// An MCP server that Bunshn runs for every agent. Its keys never leave the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedTool {
    pub name: String,
    pub on: bool,
    pub per_thread: bool,
    /// How it was the last time it was started.
    pub state: ToolServerState,
    pub tools: Option<u32>,
    pub error: Option<String>,
    /// The user signed in to it through the browser, so there is no key to change.
    pub signed_in: bool,
}

/// The MCP server that `Request::CheckSharedTool` is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolSource {
    New(NewSharedTool),
    /// With the keys it has there.
    Found(FoundTool),
    /// One that is shared already, by its name: to sign in again, or for another key.
    Shared(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolNeeds {
    /// It works.
    Nothing,
    /// The user can sign in through the browser. A key may do too.
    SignIn,
    Key,
    /// It does not work: `ToolCheck::error` says why.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCheck {
    /// For the requests that go on from here. The server forgets it after a while.
    pub id: String,
    /// A name for it that is free.
    pub name: String,
    /// The host of its web address; empty for a program.
    pub host: String,
    pub needs: ToolNeeds,
    pub tools: u32,
    pub error: Option<String>,
    /// The names of the keys that the user still has to give, if they are known.
    pub keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewSharedTool {
    /// The name it should get, if there is one in mind.
    pub name: String,
    /// A command line, or a web address (`https://`).
    pub source: String,
    /// Environment variables for the command, or headers for the web address.
    pub keys: Vec<(String, Secret)>,
}

/// An MCP server in the settings of a harness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundTool {
    pub name: String,
    pub provider: Provider,
}

/// The note that the agent has summed up the conversation so far to make room.
pub const COMPACTED: &str = "Conversation compacted";
/// The prompt that asks the agent to do that.
pub const COMPACT: &str = "/compact";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolServerState {
    Starting,
    Ready,
    /// The user has to sign in to it, in the harness.
    SignIn,
    Off,
    Failed,
}

/// An MCP server of an agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolServer {
    pub name: String,
    pub state: ToolServerState,
    /// How many tools it has, when the harness says so.
    pub tools: Option<u32>,
    pub error: Option<String>,
}

/// The result of `MergeIntoParent`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergeOutcome {
    /// The parent's HEAD is now `commit`.
    Merged { commit: String, files: u32 },
    /// The parent has every commit of the branch already.
    NothingToMerge,
    /// Nothing was merged: these files conflict.
    Conflicts(Vec<String>),
}

/// Server-wide limits on agents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLimits {
    /// Minutes an idle agent of a sub-thread stays.
    pub sub_thread_minutes: u32,
    /// Minutes any other idle agent stays.
    pub other_minutes: u32,
    /// Idle agents kept at most.
    pub warm: u32,
    /// The CPU priority of agents started from now on.
    pub priority: AgentPriority,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentPriority {
    Normal,
    BelowNormal,
    Low,
}

/// Server-wide git settings, with the git identity the server found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GitSettings {
    /// New worktrees are made in `<worktree_dir>/<project>/<thread>`.
    pub worktree_dir: String,
    /// Start of every new worktree branch, `bunshn/` unless changed.
    pub branch_prefix: String,
    /// The git identity commits are made with (`name <email>`), when one is set.
    pub author: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorCode {
    BadRequest,
    NotFound,
    Internal,
    /// The server is fetching a model that the request needs: ask again later.
    Downloading,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtoError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Event {
    ProjectAdded(Project),
    ThreadCreated(Thread),
    ThreadUpdated(Thread),
    MessageAppended {
        thread_id: ThreadId,
        role: Role,
        text: String,
        /// Provider message id of the streamed text this replaces; `None` for user messages.
        message_id: Option<String>,
    },
    TurnStarted {
        thread_id: ThreadId,
        turn_id: TurnId,
    },
    ToolCallStarted {
        thread_id: ThreadId,
        call_id: String,
        name: String,
        input_summary: String,
        /// Tool input as JSON; truncated (no longer valid JSON) when very large.
        input_json: String,
    },
    ToolCallFinished {
        thread_id: ThreadId,
        call_id: String,
        ok: bool,
        /// Output truncated to about 4 KB.
        output_excerpt: String,
    },
    ApprovalRequested {
        thread_id: ThreadId,
        approval_id: ApprovalId,
        tool_name: String,
        input_summary: String,
        input_json: String,
        /// The tool call this approval gates, when the provider says.
        call_id: Option<String>,
    },
    ApprovalResolved {
        approval_id: ApprovalId,
        decision: ApprovalDecision,
        thread_id: ThreadId,
    },
    TurnCompleted {
        thread_id: ThreadId,
        turn_id: TurnId,
        ok: bool,
        error: Option<String>,
        usage: Option<Usage>,
    },
    /// The agent's plan, replacing the previous one.
    PlanUpdated {
        thread_id: ThreadId,
        entries: Vec<PlanEntry>,
    },
    /// Emitted with `TurnCompleted`, once the turn's after-snapshot is taken. `has_checkpoint`
    /// is false when snapshotting failed.
    TurnCheckpointed {
        thread_id: ThreadId,
        turn: TurnInfo,
    },
    FilesReverted {
        thread_id: ThreadId,
        paths: Vec<String>,
    },
    ThreadRewound {
        thread_id: ThreadId,
        turn_id: TurnId,
    },
    /// Emitted (when the thread's project is a git repository) after each turn checkpoint,
    /// commit, push and worktree change.
    GitStatusChanged {
        thread_id: ThreadId,
        status: GitStatus,
    },
    /// A pull request was opened; also stored as `Thread.pr` (see the following `ThreadUpdated`).
    PullRequestCreated {
        thread_id: ThreadId,
        url: String,
        number: Option<u64>,
    },
    /// Created, edited, or run (new `last_run` / `next_run` / `last_error`).
    AutomationSaved(Automation),
    AutomationDeleted {
        id: String,
    },
    // Delete and remove (appended together).
    /// A thread is gone for good (one per thread of a deleted subtree, children first).
    ThreadDeleted {
        thread_id: ThreadId,
    },
    /// A project, its threads and its automations are gone from Bunshn.
    ProjectRemoved {
        project_id: ProjectId,
    },
    // Prompt queue.
    /// The thread's queued prompts now, oldest first (empty when none are left).
    QueueChanged {
        thread_id: ThreadId,
        prompts: Vec<QueuedPrompt>,
    },
    // Agent questions.
    /// Follows the `ApprovalRequested` (same id) of an approval that asks the user questions;
    /// the thread stays `NeedsYou` until its `ApprovalResolved`.
    QuestionAsked {
        thread_id: ThreadId,
        approval_id: ApprovalId,
        questions: Vec<Question>,
    },
    /// A project's settings changed.
    ProjectUpdated(Project),
    /// The thread's agent got the conversation, or starts empty as the user asked. Comes right
    /// before the `MessageAppended` that says so in words, in the turn that carries it (appended,
    /// v16).
    HandedOver {
        thread_id: ThreadId,
        handoff: HandedOver,
    },
    /// A usage limit stops the thread, or what is planned for it changed; `None`: it no longer
    /// does. Comes after the `TurnCompleted` it ended (appended, v20).
    LimitStopChanged {
        thread_id: ThreadId,
        stop: Option<LimitStop>,
    },
    /// `Request::SetAutoResume` (appended, v20).
    AutoResumeChanged {
        on: bool,
    },
    /// All stashes of a project now, oldest first (appended, v21).
    StashesChanged {
        project_id: ProjectId,
        stashes: Vec<Stash>,
    },
    /// How the thread's worktree is being made ready now; `None`: nothing to say about it any
    /// more (appended, v27).
    SetupChanged {
        thread_id: ThreadId,
        setup: Option<SetupState>,
    },
    /// What of the project's `SHARED_ACTIONS_FILE` is trusted has changed (appended, v28).
    SharedActionsChanged {
        project_id: ProjectId,
    },
    /// The thread's goal as it is now; `None`: it was cleared (appended, v31).
    GoalChanged {
        thread_id: ThreadId,
        goal: Option<Goal>,
    },
    /// A round of the goal began, went on or ended; `cents` and `tokens` are the goal's
    /// (appended, v31).
    GoalRound {
        thread_id: ThreadId,
        round: GoalRound,
        cents: u32,
        tokens: u64,
    },
    /// `Request::SetGoalDefaults` (appended, v31).
    GoalDefaultsChanged(GoalCap),
    /// An agent did something with a note, or what became of it changed: the card with this id is
    /// new, or replaces the one there was. A new one comes right before the `MessageAppended`
    /// that says so in words (appended, v36).
    NoteChanged {
        thread_id: ThreadId,
        card: NoteCard,
    },
    /// All merges with conflicts of a project now (appended, v38).
    MergesChanged {
        project_id: ProjectId,
        merges: Vec<OpenMerge>,
    },
    /// All of a project's [`Rebased`] now (appended, v39).
    RebasedChanged {
        project_id: ProjectId,
        rebased: Vec<Rebased>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlanStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanEntry {
    pub content: String,
    pub status: PlanStatus,
}

/// Live-only events: never logged, no `seq`, not replayed on reconnect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EphemeralEvent {
    /// Streaming assistant text. The final `MessageAppended` supersedes it.
    TextDelta {
        thread_id: ThreadId,
        message_id: String,
        text: String,
    },
    /// Bytes from a thread's terminal; `offset` is where `data` starts in its whole output.
    TerminalOutput {
        thread_id: ThreadId,
        offset: u64,
        data: Vec<u8>,
    },
    /// The thread's terminal shell ended.
    TerminalExited {
        thread_id: ThreadId,
        code: Option<i32>,
    },
    // Reasoning (append-only).
    /// Streaming reasoning ("thinking") text of the running turn. Live only: never stored.
    ReasoningDelta {
        thread_id: ThreadId,
        message_id: String,
        text: String,
    },
    /// A message box's unsent text changed (`Request::SetUnsent`). The client that changed it
    /// gets this too, so all of them see the changes in one order. Kept by the server but not
    /// logged, as the log would hold text the user has since deleted; the `Welcome` has every
    /// text.
    UnsentChanged(Unsent),
    /// A page was added to a scratchpad or changed, by the user or an agent. `thread_id` is the
    /// top thread, whose scratchpad it is. The client that changed it gets this too. Not logged;
    /// a client that was away asks again (`GetScratch`).
    ScratchChanged {
        thread_id: ThreadId,
        page: ScratchPage,
    },
    ScratchDeleted {
        thread_id: ThreadId,
        id: i64,
    },
    /// The thread's agent shows the user a place. A client opens it if the user looks at this
    /// thread and it takes nothing from them that they opened themselves.
    Shown {
        thread_id: ThreadId,
        place: ShownPlace,
    },
    /// A command of the thread's agent started, wrote a new last line (told at most once a
    /// second) or ended. A client that was away asks again (`GetRuns`).
    RunChanged {
        thread_id: ThreadId,
        run: Run,
    },
    RunRemoved {
        thread_id: ThreadId,
        id: u64,
    },
    /// Bytes from a run's terminal, as `TerminalOutput`; only of one that somebody has opened.
    RunOutput {
        thread_id: ThreadId,
        id: u64,
        offset: u64,
        data: Vec<u8>,
    },
    /// A remote ask updates this computer: the desktop app that started the server restarts.
    /// Sent to this machine's own connections only; older clients elsewhere cannot read it.
    RestartToUpdate,
    /// A harness was asked how much of its plan is used (appended, v19).
    PlanLimitsChanged(AccountLimits),
    /// A client saved this file, whose content is `version` now (`Request::WriteFile`). The one
    /// that saved it gets this too. What agents write is not told (appended, v29).
    FileChanged {
        thread_id: ThreadId,
        path: String,
        version: String,
    },
    /// What the harness thinks the user will ask next, after the thread's last reply. One line, at
    /// most 200 characters. Only the user may send it (appended, v32).
    PromptSuggested {
        thread_id: ThreadId,
        text: String,
    },
    /// How the download of a voice goes on, or that it or a removal ended (appended, v33).
    VoiceProgress(VoiceState),
    /// Sent once on each connection, so a client knows this server has these settings and may
    /// ask for and change them. Older clients skip it.
    AgentLimits(AgentLimits),
    /// Sent once on each connection: this server answers `Request::ListSkills`.
    ListsSkills,
    /// Sent once on each connection and again after each change: this server answers the requests
    /// of `RunDefaults` (appended, v40). Send those only to a server that announced it. Older
    /// clients skip it.
    RunDefaults(RunDefaults),
    /// Sent once on each connection: this server answers `Request::GetHelpers` and `GetHelper`.
    /// Older clients skip it.
    ShowsHelpers,
    /// A helper of the thread did something. As `RunChanged`, only for those that follow the
    /// thread. A client that has it open asks for the steps (`Request::GetHelper`).
    HelperChanged {
        thread_id: ThreadId,
        helper: HelperNow,
    },
    /// Sent once on each connection: this server answers `Request::RunScript`. Older clients
    /// skip it (appended, v40).
    RunsScripts,
    /// Sent once on each connection: this server answers `Request::ProjectFacts`. Older clients
    /// skip it (appended, v40).
    TellsProjects,
    /// Sent on each connection and after every change: what each project of this computer is
    /// linked to, for those the user said something of. A server that sends it answers
    /// `Request::SetProjectLink`. Older clients skip it. Never dropped.
    ProjectLinks(Vec<ProjectLink>),
    /// Sent once on each connection: this server answers `Request::GetTurnTimes`. Older clients
    /// skip it (appended, v40).
    TimesTurns,
    /// Sent once on each connection: this server answers `Request::GetWidgets`, `SetWidget` and
    /// `PressWidget`, and puts in no content of a higher `schema`. Older clients skip it, and show
    /// the cards they have of their own (appended, v40).
    ShowsWidgets {
        schema: u32,
    },
    /// A widget of a scope that this connection asked about (`Request::GetWidgets`) is new or
    /// changed: ask again. At most two a second for a widget; changes meanwhile are one. Never
    /// dropped. Not for other clients, so `Follow` has no part in it (appended, v40).
    WidgetChanged {
        scope: WidgetScope,
        id: String,
        rev: u64,
    },
    /// As `WidgetChanged`: it is no more.
    WidgetGone {
        scope: WidgetScope,
        id: String,
    },
    /// Sent on each connection and after every change of the list of what runs without asking: this
    /// server answers `Request::ListAllowed`, `AllowFor` and `TakeBackAllowed`. Older clients skip
    /// it (appended, v40).
    AllowedChanged,
    /// Sent once on each connection: this server answers `Request::GetAutomationLogs`,
    /// `SetAutomationOptions` and `DraftAutomation`. Older clients skip it (appended, v40).
    TracksAutomations,
    /// Sent once on each connection, before any response: this server answers
    /// `Request::SendMessage`, and knows the number of a message for `days` after it came. A device
    /// must not send one again later than that. Older clients skip it (appended, v40).
    TakesMessages {
        days: u32,
    },
    /// Sent once on each connection: this server answers `Request::GetFigures`, `GetEvents` and
    /// `GetEventDetail`. Older clients skip it (appended, v40).
    ShowsFigures,
    /// Sent once on each connection: this server answers `Request::TellLayout`, `LastLayout` and
    /// `LayoutDone`. Older clients skip it (appended, v40).
    TakesLayout,
    /// An agent of `thread_id` changes what is where in this app: `change` is the JSON of
    /// `bunshn_client::layout::Change`. The app does it at once, all or nothing, and answers with
    /// `Request::LayoutDone`. Only on the connection that the user's last message to the thread,
    /// or to one above it, came from, and only if it sent `TellLayout`. Never dropped
    /// (appended, v40).
    ArrangeLayout {
        ask: u64,
        thread_id: ThreadId,
        change: String,
    },
    /// Sent once on each connection: this server answers `Request::GetAddresses`. Older clients
    /// skip it (appended, v40).
    FindsAddresses,
    /// What `Request::SetCodeMode` set. Sent once on each connection, which also says that this
    /// server takes the request, and after each change. `barred`: why it has no effect on this
    /// computer, in one line for the user. Older clients skip it (appended, v40).
    CodeMode {
        on: bool,
        barred: Option<String>,
    },
    /// Sent once on each connection, after what was missed: every thread whose last turn failed,
    /// and why. It is all of them, so a mark the client has for another thread of this server is
    /// out of date. Older clients skip it (appended, v40).
    FailedTurns(Vec<FailedTurn>),
    /// What `Request::SetComputerLook` set. Sent once on each connection, which also says that this
    /// server takes the request, and after each change. `seed`, the server's certificate
    /// fingerprint, decides the default, so that it is the same in every client. Older clients skip
    /// it. Never dropped (appended, v40).
    ComputerLook {
        look: ComputerLook,
        seed: String,
    },
}

/// A turn that did not end well, as `Event::TurnCompleted` said it. Not one the user stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedTurn {
    pub thread_id: ThreadId,
    pub turn_id: TurnId,
    pub error: String,
}

/// A model of a harness and what it can run with (`Response::HarnessModels`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessModel {
    /// What `Thread.model` holds.
    pub id: String,
    pub name: String,
    /// `None`: the harness does not say; empty: the model has none.
    pub efforts: Option<Vec<EffortLevel>>,
    pub default_effort: Option<Effort>,
    /// The extra mode the model has, if any.
    pub extra: Option<ExtraMode>,
}

/// A step of the effort scale as one harness has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffortLevel {
    pub effort: Effort,
    /// The harness's own word for it.
    pub word: String,
}

/// A harness's own mode beside effort, such as sub-agents of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtraMode {
    pub name: String,
    /// One line about what it does.
    pub note: String,
    /// The effort does not count while it is on.
    pub replaces_effort: bool,
}

/// What a new thread runs on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunsWith {
    pub provider: Provider,
    pub model: Option<String>,
    pub effort: Option<Effort>,
    /// The extra mode is on.
    pub extra: bool,
}

/// The stored defaults of a server, and which threads have the extra mode on. Not fields of
/// `Project` and `Thread`: older clients could then not read the snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunDefaults {
    pub projects: Vec<(ProjectId, RunsWith)>,
    pub children: ChildEffort,
    pub extra: Vec<ThreadId>,
}

/// The effort of a sub-thread for which an agent names none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChildEffort {
    /// The same as the parent's.
    Parent,
    /// The model's default, never above the parent's.
    #[default]
    ModelDefault,
}

/// The files that `Request::Speak` needs for one voice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum VoiceState {
    /// `bytes` are to be fetched. `why`: how the last download failed, in words for the user.
    Missing {
        bytes: u64,
        why: Option<String>,
    },
    Downloading {
        got: u64,
        bytes: u64,
    },
    Ready,
}

/// How much of its plan the account that a harness is signed in to has used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountLimits {
    pub provider: Provider,
    /// The harness's name for the plan ("max").
    pub plan: Option<String>,
    pub state: LimitState,
    /// When the harness was asked, in Unix ms of the server's clock; 0 when it never was.
    pub read_at: i64,
    /// The server's clock when it sent this, for a client whose clock differs.
    pub now: i64,
    /// A hash of the account, the same on every machine that is signed in to it, to show it once;
    /// `None` when the harness does not say which it is (appended, v30).
    pub account: Option<String>,
}

/// What was used of a limit at one time (`Response::LimitHistory`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitReading {
    /// Unix ms of the server's clock.
    pub at: i64,
    /// As `LimitWindow::used`.
    pub used: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LimitState {
    /// The harness did not say, and why; empty when it was not asked yet.
    Unknown(String),
    /// There is no plan to use up: an API key, or a provider of the user's own.
    None,
    Known(Vec<LimitWindow>),
}

/// One limit of a plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitWindow {
    /// "5h", "7d Fable".
    pub short: String,
    /// "5-hour", "7 days, Fable".
    pub long: String,
    /// Used, in tenths of a percent. Can be over 1000.
    pub used: u32,
    /// The harness says that it is used up.
    pub full: bool,
    pub resets_at: Option<i64>,
    /// How long the window is, when that is known.
    pub minutes: Option<u32>,
    /// The models it counts for, as the harness names them; one that ends with `/` stands for
    /// all models of that provider. Empty: every model.
    pub models: Vec<String>,
    /// When it will be full at the pace so far, if that is before the reset.
    pub full_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientMsg {
    /// Must be the first message on the stream.
    Hello {
        protocol_version: u32,
        token: Secret,
        /// Last event seq the client has applied, if reconnecting.
        last_seq: Option<u64>,
    },
    Request {
        id: u64,
        req: Request,
    },
    /// Ask the server to update itself. Sent **instead of** `Hello`, as the only message of a
    /// connection of its own, and answered by one `ServerMsg::Update`. It works across protocol
    /// versions, so its bytes are frozen (`tests/frozen.txt`): nothing here ever changes. The
    /// client says only what to do; the server finds, checks and installs the version itself.
    Update {
        token: Secret,
        ask: UpdateAsk,
    },
}

/// Frozen with `ClientMsg::Update`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdateAsk {
    /// Say what there is.
    Look,
    /// Update once no agent, command or terminal is at work.
    WhenIdle,
    /// Update now, and stop what is at work.
    Now,
    /// No longer wait.
    Cancel,
}

/// The answer to `ClientMsg::Update`. Frozen with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateState {
    /// The server's version.
    pub version: String,
    /// Its `PROTOCOL_VERSION`.
    pub protocol: u32,
    /// A newer version of its line, if it knows one.
    pub next: Option<String>,
    /// The protocol of `next`, if its signed list names it.
    pub next_protocol: Option<u32>,
    pub step: UpdateStep,
    /// Why, or what it waits for, in words for the user; may be empty.
    pub words: String,
}

/// Frozen with `ClientMsg::Update`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdateStep {
    /// Nothing newer on its line.
    Newest,
    Available,
    /// An update waits until the work named in `words` is done.
    Waiting,
    Downloading,
    Restarting,
    /// Only someone at that computer can update it; `words` says why.
    ByHand,
    /// The last try did not work; `words` says why.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ServerMsg {
    /// `seq` is the log head at connect time. `snapshot` is `None` when the
    /// missed events are replayed as `Event` frames instead.
    Welcome {
        server_version: String,
        protocol_version: u32,
        seq: u64,
        snapshot: Option<Snapshot>,
        /// Every message box's unsent text, with a replay too: changes to it are not logged.
        unsent: Vec<Unsent>,
    },
    Response {
        id: u64,
        result: Result<Response, ProtoError>,
    },
    Event {
        seq: u64,
        event: Event,
    },
    Ephemeral(EphemeralEvent),
    /// The answer to `ClientMsg::Update`, whose bytes are frozen with it.
    Update(UpdateState),
}

/// Contents of the server's `pairing.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pairing {
    pub addr: String,
    /// Lowercase hex SHA-256 of the server certificate (DER).
    pub cert_sha256: String,
    pub token: Secret,
}

/// A turn and the summary of what it changed on disk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnInfo {
    pub turn_id: TurnId,
    pub thread_id: ThreadId,
    /// Unix milliseconds.
    pub started_at: i64,
    /// `None` while the turn is running.
    pub finished_at: Option<i64>,
    /// `None` while the turn is running.
    pub ok: Option<bool>,
    /// Both snapshots exist, so `GetDiff` and `RevertFile` work for this turn.
    pub has_checkpoint: bool,
    /// Rewound away: this turn and everything after it was undone by `RewindToTurn`.
    pub reverted: bool,
    pub files_changed: u32,
    pub additions: u32,
    pub deletions: u32,
    /// Tokens and cost of the turn, when the harness reported them (appended).
    pub usage: Option<Usage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffScope {
    /// One turn: its before snapshot to its after snapshot.
    Turn(TurnId),
    /// All changes: the first live turn's before to the latest live turn's after.
    Thread,
    /// The last commit to the work tree as it is now, new files included. This and `Base` need a
    /// git repository, and cover the thread's own checkout, not the project's other folders.
    Uncommitted,
    /// Where the checked-out branch left this one, to the work tree as it is now. `None`: the
    /// repository's default branch.
    Base(Option<String>),
    /// What a stash holds, by its id. Only to look at: nothing in it can be reverted (appended,
    /// v21).
    Stash(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffLineKind {
    Context,
    Add,
    Del,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    /// Line number in the old file; `None` for added lines.
    pub old_line: Option<u32>,
    /// Line number in the new file; `None` for deleted lines.
    pub new_line: Option<u32>,
    /// Without the +/-/space marker or line ending.
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hunk {
    /// The full `@@ -a,b +c,d @@ ...` line.
    pub header: String,
    pub old_start: u32,
    pub new_start: u32,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    /// Project-relative, `/` separated (the new path for renames).
    pub path: String,
    /// The previous path, for renames.
    pub old_path: Option<String>,
    pub status: FileStatus,
    /// Counted over the whole file, even when `truncated`.
    pub additions: u32,
    pub deletions: u32,
    /// No hunks are given for binary files.
    pub binary: bool,
    /// Hunks cut short (about 2000 lines per file, about 4 MB per response).
    pub truncated: bool,
    pub hunks: Vec<Hunk>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DirtyStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Untracked,
    Conflicted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirtyFile {
    /// Relative to the checkout root, `/` separated.
    pub path: String,
    pub status: DirtyStatus,
    /// Has a change in the index (staged).
    pub staged: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitStatus {
    /// `None` when HEAD is detached.
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// Capped at 5000 entries.
    pub dirty_files: Vec<DirtyFile>,
    pub is_worktree: bool,
    /// `origin`'s URL with any credentials removed.
    pub remote_url: Option<String>,
    /// The remote's default branch (from `origin/HEAD`, else `main` or `master` if present).
    pub default_branch: Option<String>,
}
