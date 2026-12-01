//! Wire protocol shared by the Tern server and clients.
//!
//! Frames are a `u32` little-endian length prefix followed by `postcard` bytes.
//! postcard encodes enum variants and struct fields by position, so changes are
//! append-only: add new variants and fields at the end, never reorder, rename
//! or remove.

mod frame;

pub use frame::{FrameError, MAX_FRAME, decode, encode, read_frame, write_frame};

use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 2;
/// Default QUIC (UDP) listen address.
pub const DEFAULT_ADDR: &str = "127.0.0.1:7878";
/// QUIC ALPN protocol id.
pub const ALPN: &[u8] = b"tern/1";

/// Application close codes used when the server rejects a connection.
pub mod close {
    pub const UNAUTHORIZED: u32 = 1;
    pub const VERSION_MISMATCH: u32 = 2;
    pub const BAD_HELLO: u32 = 3;
    pub const LAGGED: u32 = 4;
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
    pub path: String,
    pub name: String,
    /// The project's always-present default thread (PLAN §9).
    pub default_thread_id: ThreadId,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PermissionMode {
    #[default]
    Default,
    AcceptEdits,
    Plan,
    BypassPermissions,
}

/// How a child thread relates to its parent (PLAN §9). No behaviour yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThreadOrigin {
    Fork,
    Spawn,
    Agent,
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
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub projects: Vec<Project>,
    pub threads: Vec<Thread>,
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
    /// Provider message id; matches `EphemeralEvent::TextDelta::message_id`. `None` for user messages.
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
}

/// Everything needed to render a thread: messages, tool calls, and approvals still pending.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Timeline {
    pub messages: Vec<Message>,
    pub tool_calls: Vec<ToolCall>,
    pub approvals: Vec<Approval>,
    /// The agent's latest plan, if it has sent one.
    pub plan: Option<Vec<PlanEntry>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApprovalDecision {
    AllowOnce,
    /// Also auto-allow this tool for the rest of the server's lifetime on this thread.
    AllowAlways,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    /// Includes cache reads and writes.
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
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
    /// Structured diff of a turn (before to after) or of the whole thread.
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Response {
    Ok,
    Projects(Vec<Project>),
    Project(Project),
    Thread(Thread),
    Messages(Vec<Message>),
    Timeline(Timeline),
    Turns(Vec<TurnInfo>),
    Diff(Vec<FileDiff>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorCode {
    BadRequest,
    NotFound,
    Internal,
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientMsg {
    /// Must be the first message on the stream.
    Hello {
        protocol_version: u32,
        token: String,
        /// Last event seq the client has applied, if reconnecting.
        last_seq: Option<u64>,
    },
    Request {
        id: u64,
        req: Request,
    },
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
}

/// Contents of the server's `pairing.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pairing {
    pub addr: String,
    /// Lowercase hex SHA-256 of the server certificate (DER).
    pub cert_sha256: String,
    pub token: String,
}

/// A turn and the summary of what it changed on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffScope {
    /// One turn: its before snapshot to its after snapshot.
    Turn(TurnId),
    /// All changes: the first live turn's before to the latest live turn's after.
    Thread,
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
