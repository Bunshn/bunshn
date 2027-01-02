//! Grok Build as an ACP agent: `grok agent --no-leader stdio` (verified protocol in
//! docs/agents/providers/grok-acp.md).

use std::ffi::OsString;

use bunshn_protocol::PermissionMode;
use serde_json::{Value, json};

use crate::{
    acp_adapter::{AcpSpec, resolve_program},
    store::ThreadCtx,
};

/// `BUNSHN_GROK_BIN`, else `grok` on `PATH`.
pub fn spec(bin: Option<OsString>) -> AcpSpec {
    AcpSpec {
        name: "grok",
        bin: bin.unwrap_or_else(|| resolve_program("BUNSHN_GROK_BIN", "grok")),
        // A local agent per thread, never a shared leader process.
        args: vec!["agent".into(), "--no-leader".into(), "stdio".into()],
        extra_args: |_| Vec::new(),
        folder_arg: Some("--add-dir"),
        fork: Some("_x.ai/session/fork"),
        env: |_| Vec::new(),
        mode,
        modes_are_agents: true,
        steers: false,
        command_key: "command",
        // Its `run_terminal_command`: over ACP a call has no name, only its kind.
        command_tool: Some("execute"),
        // Variables, aliases and the folder hold for the commands after (its source, `shell_state`).
        fresh_shell: false,
        wraps_tools: true,
        after_open,
    }
}

/// Grok seeds its permission mode from the user's config (including a Claude `defaultMode`
/// such as `auto`), and `_meta` on `session/new` does not override that. This notification
/// does: ask for every tool, let Grok's classifier decide in auto mode, or approve everything in
/// bypass mode. Grok has no accept-edits
/// mode over ACP, so Accept edits asks too.
fn after_open(ctx: &ThreadCtx) -> Vec<(&'static str, Value)> {
    let mode = ctx.thread.permission_mode;
    vec![(
        "_x.ai/yolo_mode_changed",
        json!({
            "yolo_mode": mode == PermissionMode::BypassPermissions,
            "auto_mode": mode == PermissionMode::Auto,
            "permission_mode": match mode {
                PermissionMode::BypassPermissions => "always-approve",
                PermissionMode::Auto => "auto",
                _ => "ask",
            },
        }),
    )]
}

/// Plan mode is a session mode; any other id leaves it.
fn mode(m: PermissionMode) -> Option<&'static str> {
    Some(match m {
        PermissionMode::Plan => "plan",
        _ => "default",
    })
}
