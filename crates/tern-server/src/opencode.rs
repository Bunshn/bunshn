//! OpenCode as an ACP agent: `opencode acp`.

use std::ffi::OsString;

use serde_json::json;
use tern_protocol::PermissionMode;

use crate::{
    acp_adapter::{AcpSpec, resolve_bin},
    store::ThreadCtx,
};

/// `TERN_OPENCODE_BIN`, else `opencode` on `PATH`.
pub fn spec(bin: Option<OsString>) -> AcpSpec {
    let names: &[&str] = if cfg!(windows) {
        &["opencode.exe", "opencode.cmd", "opencode.bat"]
    } else {
        &["opencode"]
    };
    AcpSpec {
        name: "opencode",
        bin: bin.unwrap_or_else(|| resolve_bin("TERN_OPENCODE_BIN", names)),
        args: vec!["acp".into()],
        env,
        mode,
        after_open: |_| Vec::new(),
    }
}

/// OpenCode has no per-session permission setting, so the policy goes in through its inline
/// config (merged over the user's own). Without it OpenCode allows edits and commands, and
/// no permission request ever reaches Tern.
fn env(ctx: &ThreadCtx) -> Vec<(String, String)> {
    let (edit, bash) = match ctx.thread.permission_mode {
        PermissionMode::Default | PermissionMode::Plan => ("ask", "ask"),
        PermissionMode::AcceptEdits => ("allow", "ask"),
        PermissionMode::BypassPermissions => ("allow", "allow"),
    };
    // ACP sessions start on `build` and do not load plugin agents (OpenCode 2.0.6), so a setup
    // that disables `build` in favour of a plugin's agents leaves the session with no agent and
    // every prompt hangs. Keep `build` on for Tern's sessions; the user's own config is untouched.
    // Tern's tools follow the thread's mode like Claude's: they ask unless permissions are
    // bypassed (the adapter answers the read-only ones itself).
    let tern = if ctx.thread.permission_mode == PermissionMode::BypassPermissions {
        "allow"
    } else {
        "ask"
    };
    let config = json!({
        "permission": {"edit": edit, "bash": bash, "tern_*": tern},
        "agent": {"build": {"disable": false}},
    });
    vec![("OPENCODE_CONFIG_CONTENT".to_owned(), config.to_string())]
}

/// Plan mode runs OpenCode's `plan` agent when the setup has one. Otherwise the session keeps
/// its default agent (or the one picked for the thread): agents are user-configurable, and
/// plugins may remove `build`.
fn mode(m: PermissionMode) -> Option<&'static str> {
    (m == PermissionMode::Plan).then_some("plan")
}
