//! Provider adapter interface. An adapter owns the agent processes for its threads and maps
//! the provider's native events onto Bunshn events through the store.

use crate::job::Ending;
use std::{sync::Mutex, time::Duration};

use bunshn_protocol::{
    ApprovalDecision, ApprovalId, COMPACT, COMPACTED, Event, PermissionMode, ProtoError, Role,
    ThreadId, ToolServerState, TurnId,
};

use crate::{
    job::Tree,
    store::{Store, ThreadCtx, lock, now_ms},
};

/// What a harness is driven by.
///
/// An adapter never shortens the output of a tool (`output_excerpt`) or the line that says what a
/// tool does (`input_summary`): it reports them whole, and the store cuts them (`Store::shorten`).
/// The store takes the user's keys out first. In a text that was cut before, half a key could be
/// left, which nothing would find any more.
pub trait ProviderAdapter {
    /// Run a turn, starting the provider session for the thread or resuming it from
    /// `ctx.session_id` as needed. The turn is already recorded (`Store::begin_turn`); progress
    /// and failure are reported as events, ending in `TurnCompleted`.
    async fn send_turn(&self, ctx: ThreadCtx, turn_id: TurnId, text: String);

    /// Give the running turn `text`, a message of the user's. False when the harness cannot take
    /// one mid-turn, or not now: then it was not sent.
    async fn steer(&self, _ctx: &ThreadCtx, _text: &str) -> bool {
        false
    }

    /// Abort the turn in progress, if any. A message that steered it and was not read yet goes
    /// with it.
    async fn interrupt(&self, thread_id: &ThreadId) -> Result<(), ProtoError>;

    /// `message` is what the user typed with a deny. A harness that has no way to take it gets
    /// it back here, with its thread, and it goes out as the next message.
    async fn answer_approval(
        &self,
        approval_id: &ApprovalId,
        decision: ApprovalDecision,
        message: Option<String>,
    ) -> Result<Option<(ThreadId, String)>, ProtoError>;

    /// Whether this adapter holds the pending approval.
    fn has_approval(&self, approval_id: &ApprovalId) -> bool;

    /// Stop the thread's agent process, if any (its directory is about to go away). The next
    /// turn starts a new one. Does not wait for it: what is returned is waited for with
    /// `Ending::gone`, by callers that hold the thread so that no new session starts meanwhile.
    async fn end_session(&self, thread_id: &ThreadId) -> Option<Ending>;

    /// Take the idle thread's session along to `ctx.cwd` from `ctx.session_dir`. A harness that
    /// cannot follow starts a new one, which gets the conversation (`Store::lost_session`). On an
    /// error it is where it was, and the next turn tries again.
    async fn move_session(&self, ctx: &ThreadCtx) -> anyhow::Result<()>;

    /// Stop the agents nobody has used since `before` says; each holds hundreds of MB. The next
    /// turn resumes them.
    async fn end_unused(&self, before: Before<'_>);

    /// The agents that `end_unused` could stop now: their threads, and when each was last used.
    async fn idle(&self) -> Vec<(ThreadId, i64)>;

    /// What its threads left running after their turns, such as a development server. An update
    /// waits for it: a restart would end it.
    fn left_at_work(&self) -> Vec<Left>;

    /// Stop all agent processes.
    async fn shutdown(&self);
}

/// Whether a prompt asks to compact the conversation; Claude takes instructions after the word.
pub fn is_compact(prompt: &str) -> bool {
    prompt.split_whitespace().next() == Some(COMPACT)
}

pub fn compacted(thread_id: &ThreadId) -> Event {
    note(thread_id, COMPACTED)
}

pub fn note(thread_id: &ThreadId, text: &str) -> Event {
    Event::MessageAppended {
        thread_id: thread_id.clone(),
        role: Role::System,
        text: text.to_owned(),
        message_id: None,
    }
}

/// The permission mode after an agent went into its plan mode or left it by itself, if that is
/// another one than `now`. `base` is the mode its permissions were set for.
pub fn plan_mode(plan: bool, now: PermissionMode, base: PermissionMode) -> Option<PermissionMode> {
    match (plan, now == PermissionMode::Plan) {
        (true, false) => Some(PermissionMode::Plan),
        (false, true) if base == PermissionMode::Plan => Some(PermissionMode::Default),
        (false, true) => Some(base),
        _ => None,
    }
}

/// A harness's word for how an MCP server is.
pub fn tool_state(word: &str) -> ToolServerState {
    match word {
        "connected" => ToolServerState::Ready,
        "pending" | "starting" | "notStarted" => ToolServerState::Starting,
        "needs-auth" | "needs_auth" | "authenticationRequired" => ToolServerState::SignIn,
        "disabled" => ToolServerState::Off,
        _ => ToolServerState::Failed,
    }
}

/// How long an agent may take to get ready. OpenCode installs its plugins at the first start.
pub const START_TIMEOUT: Duration = Duration::from_secs(120);

/// Wait for an agent to get ready, but not after `START_TIMEOUT`, nor once `stopped` says that
/// the turn it starts for is not wanted any more. On an error the caller ends the agent.
pub async fn start<T>(
    stopped: impl Fn() -> bool,
    ready: impl Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    let stop = async {
        while !stopped() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::select! {
        r = tokio::time::timeout(START_TIMEOUT, ready) => r.unwrap_or_else(|_| {
            anyhow::bail!("no answer in {} seconds", START_TIMEOUT.as_secs())
        }),
        () = stop => anyhow::bail!("interrupted"),
    }
}

/// Something a harness left running: its thread, if the harness tells, and the program or what
/// its command said.
pub struct Left {
    pub thread: Option<ThreadId>,
    pub what: String,
}

/// The program a command left behind in `tree` that still runs, while its thread is idle.
pub fn still_running(store: &Mutex<Store>, thread: &ThreadId, tree: &Tree) -> Option<Left> {
    let first_tool = lock(store).quiet(thread, i64::MAX, tree.since);
    let first_tool = first_tool.filter(|at| *at != i64::MAX)?;
    Some(Left {
        thread: Some(thread.clone()),
        what: tree.left_program(first_tool, true)?,
    })
}

/// The time (Unix ms) since which the agent of a thread must be unused to be stopped; `None` asks
/// for a process that serves no thread of its own.
pub type Before<'a> = &'a (dyn Fn(Option<&ThreadId>) -> i64 + Sync);

/// When the agent in `tree` was last used, if it can stop now.
pub fn idle_since(store: &Mutex<Store>, thread: &ThreadId, tree: &Tree) -> Option<i64> {
    if !unused(store, thread, tree, now_ms()) {
        return None;
    }
    let updated = lock(store).ctx(thread).map(|c| c.thread.updated_at);
    Some(updated.unwrap_or_default().max(tree.since))
}

/// Whether the agent in `tree` can stop until its thread's next prompt: nobody has used it since
/// `before`, and no command it ran is still going.
pub fn unused(store: &Mutex<Store>, thread: &ThreadId, tree: &Tree, before: i64) -> bool {
    if tree.since > before {
        return false;
    }
    let first_tool = lock(store).quiet(thread, before, tree.since);
    first_tool.is_some_and(|at| at == i64::MAX || !tree.left_running(at, true))
}
