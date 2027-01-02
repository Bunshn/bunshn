//! Google Antigravity CLI as an ACP agent: `agy acp --stdio` (verified protocol in
//! docs/agents/providers/antigravity-acp.md).

use std::ffi::OsString;

use bunshn_protocol::PermissionMode;

use crate::{
    acp_adapter::{AcpSpec, resolve_program},
    store::ThreadCtx,
};

/// `BUNSHN_ANTIGRAVITY_BIN`, else `agy` on `PATH`.
pub fn spec(bin: Option<OsString>) -> AcpSpec {
    AcpSpec {
        name: "antigravity",
        bin: bin.unwrap_or_else(|| resolve_program("BUNSHN_ANTIGRAVITY_BIN", "agy")),
        args: vec!["acp".into(), "--stdio".into()],
        extra_args,
        folder_arg: Some("--add-dir"),
        // `session/load` in another folder keeps the original working directory (agy 1.5.18), so
        // moving a thread starts a fresh session with the conversation handoff.
        fork: None,
        env: |_| Vec::new(),
        mode,
        // Antigravity's `mode` config option lists execution/permission modes, not custom agents.
        modes_are_agents: false,
        steers: true,
        command_key: "CommandLine",
        command_tool: Some("run_command"),
        // Not known.
        fresh_shell: false,
        wraps_tools: false,
        after_open: |_| Vec::new(),
    }
}

/// Bypass skips all permission prompts with `--dangerously-skip-permissions`.
fn extra_args(ctx: &ThreadCtx) -> Vec<OsString> {
    if ctx.thread.permission_mode == PermissionMode::BypassPermissions {
        vec!["--dangerously-skip-permissions".into()]
    } else {
        Vec::new()
    }
}

/// Antigravity's ACP `mode` option matches Bunshn's permission modes directly. `auto` is skipped
/// automatically by `pick_mode` when the account or host does not offer it.
fn mode(m: PermissionMode) -> Option<&'static str> {
    match m {
        PermissionMode::Default => Some("default"),
        PermissionMode::AcceptEdits => Some("accept-edits"),
        PermissionMode::Auto => Some("auto"),
        PermissionMode::Plan => Some("plan"),
        PermissionMode::BypassPermissions => None,
    }
}
