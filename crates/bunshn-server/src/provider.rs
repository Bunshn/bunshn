//! Provider adapter interface. An adapter owns the agent processes for its threads and maps
//! the provider's native events onto Bunshn events through the store.

use bunshn_protocol::{ApprovalDecision, ApprovalId, ProtoError, ThreadId, TurnId};

use crate::store::ThreadCtx;

pub trait ProviderAdapter {
    /// Run a turn, starting the provider session for the thread or resuming it from
    /// `ctx.session_id` as needed. The turn is already recorded (`Store::begin_turn`); progress
    /// and failure are reported as events, ending in `TurnCompleted`.
    async fn send_turn(&self, ctx: ThreadCtx, turn_id: TurnId, text: String);

    /// Abort the turn in progress, if any.
    async fn interrupt(&self, thread_id: &ThreadId) -> Result<(), ProtoError>;

    async fn answer_approval(
        &self,
        approval_id: &ApprovalId,
        decision: ApprovalDecision,
        message: Option<String>,
    ) -> Result<(), ProtoError>;

    /// Whether this adapter holds the pending approval.
    fn has_approval(&self, approval_id: &ApprovalId) -> bool;

    /// Stop the thread's agent process, if any (its directory is about to go away). The next
    /// turn starts a new one.
    async fn end_session(&self, thread_id: &ThreadId);

    /// Stop all agent processes.
    async fn shutdown(&self);
}
