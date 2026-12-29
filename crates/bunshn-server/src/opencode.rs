//! OpenCode: the HTTP adapter (`opencode_http.rs`) by default, or `opencode acp` through the
//! generic ACP adapter.

use std::ffi::OsString;

use bunshn_protocol::{ApprovalDecision, ApprovalId, PermissionMode, ProtoError, ThreadId, TurnId};
use serde_json::json;

use crate::{
    acp_adapter::{AcpSpec, resolve_program},
    provider::{Before, Left, ProviderAdapter},
    store::ThreadCtx,
};

/// `BUNSHN_OPENCODE_BIN`, else `opencode` on `PATH`.
pub fn spec(bin: Option<OsString>) -> AcpSpec {
    AcpSpec {
        name: "opencode",
        bin: bin.unwrap_or_else(|| resolve_program("BUNSHN_OPENCODE_BIN", "opencode")),
        args: vec!["acp".into()],
        extra_args: |_| Vec::new(),
        folder_arg: None,
        fork: None,
        env,
        mode,
        modes_are_agents: true,
        steers: false,
        command_key: "command",
        command_tool: None,
        after_open: |_| Vec::new(),
    }
}

/// OpenCode has no per-session permission setting, so the policy goes in through its inline
/// config (merged over the user's own). Without it OpenCode allows edits and commands, and
/// no permission request ever reaches Bunshn.
fn env(ctx: &ThreadCtx) -> Vec<(String, String)> {
    let (edit, bash) = match ctx.thread.permission_mode {
        PermissionMode::Default | PermissionMode::Plan => ("ask", "ask"),
        // In Auto the adapter answers for commands that only read.
        PermissionMode::AcceptEdits | PermissionMode::Auto => ("allow", "ask"),
        PermissionMode::BypassPermissions => ("allow", "allow"),
    };
    // ACP sessions start on `build` and do not load plugin agents (OpenCode 2.0.6), so a setup
    // that disables `build` in favour of a plugin's agents leaves the session with no agent and
    // every prompt hangs. Keep `build` on for Bunshn's sessions; the user's own config is untouched.
    // Bunshn's tools follow the thread's mode like Claude's: they ask unless permissions are
    // bypassed (the adapter answers the read-only ones itself).
    let bunshn = if ctx.thread.permission_mode == PermissionMode::BypassPermissions {
        "allow"
    } else {
        "ask"
    };
    let config = json!({
        "permission": {"edit": edit, "bash": bash, "bunshn_*": bunshn,
            "external_directory": folder_rules(ctx)},
        "agent": {"build": {"disable": false}},
    });
    vec![("OPENCODE_CONFIG_CONTENT".to_owned(), config.to_string())]
}

/// Leave to work in the project's other folders and in the thread's attachments
/// (`external_directory`; what may be edited there stays with the `edit` permission). `*` goes
/// past `/`.
pub fn folder_rules(ctx: &ThreadCtx) -> serde_json::Value {
    let rule = |f: String| {
        let f = f.replace('\\', "/");
        (format!("{}/*", f.trim_end_matches('/')), json!("allow"))
    };
    ctx.extra_folders()
        .into_iter()
        .chain([ctx.attachments.clone()])
        .map(rule)
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// Plan mode runs OpenCode's `plan` agent when the setup has one. Otherwise the session keeps
/// its default agent (or the one picked for the thread): agents are user-configurable, and
/// plugins may remove `build`.
fn mode(m: PermissionMode) -> Option<&'static str> {
    (m == PermissionMode::Plan).then_some("plan")
}

/// OpenCode's transport: the HTTP API (default) or `opencode acp` (`BUNSHN_OPENCODE_TRANSPORT=acp`,
/// and the ACP tests).
#[derive(Clone)]
pub enum OpenCode {
    Http(crate::opencode_http::OpenCodeHttp),
    Acp(crate::acp_adapter::AcpAdapter),
}

impl OpenCode {
    /// Whether it takes `$name` along with a prompt as a skill.
    pub fn takes_skills(&self) -> bool {
        matches!(self, Self::Http(_))
    }

    /// The server of some thread, if one runs.
    pub fn running(&self) -> Option<crate::http::Endpoint> {
        match self {
            Self::Http(a) => a.running(),
            Self::Acp(_) => None,
        }
    }

    /// See [`crate::opencode_http::OpenCodeHttp::end_open`].
    pub fn end_open(&self, project: &bunshn_protocol::ProjectId) {
        match self {
            Self::Http(a) => a.end_open(project),
            Self::Acp(a) => a.end_open(project),
        }
    }

    pub async fn list_agents(
        &self,
        ctx: &ThreadCtx,
    ) -> anyhow::Result<(Vec<bunshn_protocol::AgentInfo>, Option<String>)> {
        match self {
            Self::Http(a) => a.list_agents(ctx).await,
            Self::Acp(a) => a.list_agents(ctx).await,
        }
    }

    /// Over ACP, OpenCode does not say.
    pub async fn tool_servers(
        &self,
        ctx: &ThreadCtx,
        start: bool,
    ) -> anyhow::Result<Vec<bunshn_protocol::ToolServer>> {
        match self {
            Self::Http(a) => a.tool_servers(ctx, start).await,
            Self::Acp(_) => Ok(Vec::new()),
        }
    }

    pub async fn list_models(
        &self,
        ctx: &ThreadCtx,
    ) -> anyhow::Result<(Vec<bunshn_protocol::ModelInfo>, Option<String>)> {
        match self {
            Self::Http(a) => a.list_models(ctx).await,
            Self::Acp(a) => a.list_models(ctx).await,
        }
    }
}

impl ProviderAdapter for OpenCode {
    async fn send_turn(&self, ctx: ThreadCtx, turn_id: TurnId, text: String) {
        match self {
            Self::Http(a) => a.send_turn(ctx, turn_id, text).await,
            Self::Acp(a) => a.send_turn(ctx, turn_id, text).await,
        }
    }

    async fn steer(&self, ctx: &ThreadCtx, text: &str) -> bool {
        match self {
            Self::Http(a) => a.steer(ctx, text).await,
            Self::Acp(a) => a.steer(ctx, text).await,
        }
    }

    async fn interrupt(&self, thread_id: &ThreadId) -> Result<(), ProtoError> {
        match self {
            Self::Http(a) => a.interrupt(thread_id).await,
            Self::Acp(a) => a.interrupt(thread_id).await,
        }
    }

    async fn answer_approval(
        &self,
        approval_id: &ApprovalId,
        decision: ApprovalDecision,
        message: Option<String>,
    ) -> Result<Option<(ThreadId, String)>, ProtoError> {
        match self {
            Self::Http(a) => a.answer_approval(approval_id, decision, message).await,
            Self::Acp(a) => a.answer_approval(approval_id, decision, message).await,
        }
    }

    fn has_approval(&self, approval_id: &ApprovalId) -> bool {
        match self {
            Self::Http(a) => a.has_approval(approval_id),
            Self::Acp(a) => a.has_approval(approval_id),
        }
    }

    async fn move_session(&self, ctx: &ThreadCtx) -> anyhow::Result<()> {
        match self {
            Self::Http(a) => a.move_session(ctx).await,
            Self::Acp(a) => a.move_session(ctx).await,
        }
    }

    async fn end_session(&self, thread_id: &ThreadId) -> Option<crate::job::Ending> {
        match self {
            Self::Http(a) => a.end_session(thread_id).await,
            Self::Acp(a) => a.end_session(thread_id).await,
        }
    }

    fn left_at_work(&self) -> Vec<Left> {
        match self {
            Self::Http(a) => a.left_at_work(),
            Self::Acp(a) => a.left_at_work(),
        }
    }

    async fn end_unused(&self, before: Before<'_>) {
        match self {
            Self::Http(a) => a.end_unused(before).await,
            Self::Acp(a) => a.end_unused(before).await,
        }
    }

    async fn idle(&self) -> Vec<(ThreadId, i64)> {
        match self {
            Self::Http(a) => a.idle().await,
            Self::Acp(a) => a.idle().await,
        }
    }

    async fn shutdown(&self) {
        match self {
            Self::Http(a) => a.shutdown().await,
            Self::Acp(a) => a.shutdown().await,
        }
    }
}
