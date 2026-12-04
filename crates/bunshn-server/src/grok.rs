//! Grok Build as an ACP agent: `grok agent --no-leader stdio` (verified protocol in
//! docs/providers/grok-acp.md).

use std::ffi::OsString;

use bunshn_protocol::PermissionMode;
use serde_json::{Value, json};

use crate::{
    acp_adapter::{AcpSpec, resolve_bin},
    store::ThreadCtx,
};

/// `BUNSHN_GROK_BIN`, else `grok` on `PATH`.
pub fn spec(bin: Option<OsString>) -> AcpSpec {
    let names: &[&str] = if cfg!(windows) {
        &["grok.exe", "grok.cmd", "grok.bat"]
    } else {
        &["grok"]
    };
    AcpSpec {
        name: "grok",
        bin: bin.unwrap_or_else(|| resolve_bin("BUNSHN_GROK_BIN", names)),
        // A local agent per thread, never a shared leader process.
        args: vec!["agent".into(), "--no-leader".into(), "stdio".into()],
        env: |_| Vec::new(),
        mode,
        after_open,
    }
}

/// Grok seeds its permission mode from the user's config (including a Claude `defaultMode`
/// such as `auto`), and `_meta` on `session/new` does not override that. This notification
/// does: ask for every tool, or approve everything in bypass mode. Grok has no accept-edits
/// mode over ACP, so Accept edits asks too.
fn after_open(ctx: &ThreadCtx) -> Vec<(&'static str, Value)> {
    let yolo = ctx.thread.permission_mode == PermissionMode::BypassPermissions;
    vec![(
        "_x.ai/yolo_mode_changed",
        json!({
            "yolo_mode": yolo,
            "auto_mode": false,
            "permission_mode": if yolo { "always-approve" } else { "ask" },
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
