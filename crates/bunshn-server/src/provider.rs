//! Provider adapter interface. An adapter owns the agent processes for its threads and maps
//! the provider's native events onto Bunshn events through the store.

use std::sync::Mutex;

use bunshn_protocol::{ApprovalDecision, ApprovalId, ProtoError, ThreadId, TurnId};

use crate::{
    job::Tree,
    store::{Store, ThreadCtx, lock},
};

pub trait ProviderAdapter {
    /// Run a turn, starting the provider session for the thread or resuming it from
    /// `ctx.session_id` as needed. The turn is already recorded (`Store::begin_turn`); progress
    /// and failure are reported as events, ending in `TurnCompleted`.
    async fn send_turn(&self, ctx: ThreadCtx, turn_id: TurnId, text: String);

    /// Abort the turn in progress, if any.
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
    /// turn starts a new one.
    async fn end_session(&self, thread_id: &ThreadId);

    /// Stop the agents nobody has used since `before` (Unix ms); each holds hundreds of MB.
    /// The next turn resumes them.
    async fn end_unused(&self, before: i64);

    /// Stop all agent processes.
    async fn shutdown(&self);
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
