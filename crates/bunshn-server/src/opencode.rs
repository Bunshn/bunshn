//! OpenCode: the HTTP adapter (`opencode_http.rs`) by default, or `opencode acp` through the
//! generic ACP adapter.

use std::{ffi::OsString, path::PathBuf};

use bunshn_protocol::{ApprovalDecision, ApprovalId, PermissionMode, ProtoError, ThreadId, TurnId};
use serde_json::{Value, json};

use crate::{
    acp_adapter::{AcpSpec, resolve_program},
    limits::permits,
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
        fresh_shell: true,
        wraps_tools: false,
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
    let bypass = ctx.thread.permission_mode == PermissionMode::BypassPermissions;
    // ACP cannot tell whether the check of plugins' tools is in force (`opencode_asks.rs`), so
    // outside Bypass the user's plugins are left out, and a tool that is not OpenCode's own asks.
    // The order counts: the last rule that fits wins.
    let mut permission = if bypass {
        json!({})
    } else {
        let mut own = json!({"*": "ask"});
        // As OpenCode has it for its own agents.
        own["read"] = json!({"*": "allow", "*.env": "ask", "*.env.*": "ask",
            "*.env.example": "allow"});
        for tool in [
            "glob",
            "grep",
            "list",
            "question",
            "skill",
            "subagent",
            "todowrite",
            "cancel",
            "execute",
        ] {
            own[tool] = json!("allow");
        }
        own
    };
    for (action, rule) in [("edit", edit), ("bash", bash), ("bunshn_*", bunshn)] {
        permission[action] = json!(rule);
    }
    permission["external_directory"] = folder_rules(ctx);
    let mut ruled = serde_json::Map::new();
    for (action, resource, effect) in session_rules(ctx, &[]) {
        ruled.entry(action).or_insert_with(|| json!({}))[resource] = json!(effect);
    }
    // It takes some actions, the web's among them, with one word only, and drops an agent's block
    // over any other form.
    for rules in ruled.values_mut() {
        if let Some(all) = rules
            .as_object()
            .filter(|r| r.len() == 1)
            .and_then(|r| r.get("*"))
        {
            *rules = all.clone();
        }
    }
    for (action, rules) in &ruled {
        permission[action] = rules.clone();
    }
    let mut config = json!({
        "permission": permission,
        // Rules of an agent come after those for all.
        "agent": {"build": {"disable": false, "permission": ruled}, "plan": {"permission": ruled}},
        "plugins": REMOVED_PLUGINS,
    });
    let mut env = Vec::new();
    if !bypass {
        let plugins = ["-*", "opencode.*"].into_iter().chain(REMOVED_PLUGINS);
        config["plugins"] = plugins.collect();
        let watch = crate::opencode_asks::NO_WATCH.map(|(k, v)| (k.to_owned(), v.to_owned()));
        env.extend(watch);
    }
    env.push(("OPENCODE_CONFIG_CONTENT".to_owned(), config.to_string()));
    env
}

/// OpenCode's plugins with tools for what Bunshn does itself (sessions, worktrees, automations),
/// which the timeline would not show. The inline config is applied last, so this holds against the
/// user's and the project's settings.
pub const REMOVED_PLUGINS: [&str; 5] = [
    "-opencode.tools",
    "-opencode.tool.automation",
    "-opencode.tool.cross-session",
    "-opencode.tool.session-interrupt",
    "-opencode.tool.session-search",
];

/// A permission rule of OpenCode: action, resource, effect. The last one that fits counts.
pub type Rule = (String, String, &'static str);

/// Whether `action` fits the action of a rule, as OpenCode matches them: `*` for any text, `?`
/// for one character, and on Windows without regard to case.
fn fits_action(pattern: &str, action: &str) -> bool {
    fn fits(p: &[u8], t: &[u8]) -> bool {
        match p.split_first() {
            None => t.is_empty(),
            Some((b'*', rest)) => (0..=t.len()).any(|at| fits(rest, &t[at..])),
            Some((&c, rest)) => t.split_first().is_some_and(|(&d, t)| {
                let same = c == b'?' || c == d || (cfg!(windows) && c.eq_ignore_ascii_case(&d));
                same && fits(rest, t)
            }),
        }
    }
    fits(pattern.as_bytes(), action.as_bytes())
}

/// What a thread's session may not do, or not without asking, whatever the settings of the
/// user or the project allow. `agent` is the permissions of the agent it runs: these rules come
/// after them, so what they deny for all stays denied, for its subagents too, and what they
/// allow by exception asks.
pub fn session_rules(ctx: &ThreadCtx, agent: &[Value]) -> Vec<Rule> {
    let tools = ctx.thread.tools.as_deref();
    let may_web = permits(tools, "web");
    let mut rules = Vec::new();
    let mut add = |action: &str, resource: &str, effect| {
        rules.push((action.to_owned(), resource.to_owned(), effect));
    };
    for own in [
        "opencode_session_*",
        "opencode_worktree_*",
        "automation_*",
        // Scripts may not call OpenCode's own server API.
        "opencode_api",
    ] {
        add(own, "*", "deny");
    }
    if !may_web {
        add("webfetch", "*", "deny");
        add("websearch", "*", "deny");
    }
    if ctx.thread.permission_mode == PermissionMode::BypassPermissions {
        return rules;
    }
    // Its tools do not ask.
    add("opencode_artifact_*", "*", "deny");
    for action in [
        "webfetch",
        "websearch",
        "external_directory",
        "generate_image",
        "generate_video",
    ] {
        let web = action.starts_with("web");
        // A thread with limits has only what `limited` names.
        if (web && !may_web) || (!web && tools.is_some()) {
            continue;
        }
        let own: Vec<&Value> = agent
            .iter()
            .filter(|r| r["action"].as_str().is_some_and(|p| fits_action(p, action)))
            .collect();
        // The last rule for everything, and the exceptions that came after it.
        let all = own.iter().rposition(|r| r["resource"] == "*");
        let denied = tools.is_none() && all.is_some_and(|at| own[at]["effect"] == "deny");
        add(action, "*", if denied { "deny" } else { "ask" });
        // Before the agent's exceptions, which can deny something in them.
        let folders = match action {
            "external_directory" if !denied => outside_folders(ctx),
            _ => Vec::new(),
        };
        for folder in &folders {
            add(action, folder, "allow");
        }
        // A limited agent's are only Bunshn's own folders.
        let after = all.map_or(0, |at| at + 1);
        for r in own[after..].iter().filter(|_| tools.is_none()) {
            let Some(resource) = r["resource"].as_str() else {
                continue;
            };
            let effect = if r["effect"] == "deny" { "deny" } else { "ask" };
            // Bunshn's config names its folders there too.
            if effect == "ask" && folders.iter().any(|f| f == resource) {
                continue;
            }
            add(action, resource, effect);
        }
    }
    rules
}

/// What is outside the project and still the thread's to work in: its other folders and
/// attachments, the plans of OpenCode's plan agent, and the temporary folder and saved output
/// that OpenCode tells its agent to use.
fn outside_folders(ctx: &ThreadCtx) -> Vec<String> {
    let home = crate::shared::home();
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"));
    let own = [
        home.join(".opencode/plan"),
        data.join("opencode/tool-output"),
        std::env::temp_dir().join("opencode"),
    ];
    let own = own.map(|p| p.to_string_lossy().into_owned());
    ctx.extra_folders()
        .into_iter()
        .chain([ctx.attachments.clone()])
        .chain(own)
        .map(pattern)
        .collect()
}

/// Everything in the folder, as OpenCode writes a rule for it.
fn pattern(folder: String) -> String {
    let folder = folder.replace('\\', "/");
    format!("{}/*", folder.trim_end_matches('/'))
}

/// Leave to work in the project's other folders and in the thread's attachments
/// (`external_directory`; what may be edited there stays with the `edit` permission). `*` goes
/// past `/`.
pub fn folder_rules(ctx: &ThreadCtx) -> serde_json::Value {
    let rule = |f: String| (pattern(f), json!("allow"));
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

    /// See [`crate::opencode_http::OpenCodeHttp::asked_outside_turn`].
    pub fn asked_outside_turn(&self, approval_id: &ApprovalId) -> Option<ThreadId> {
        match self {
            Self::Http(a) => a.asked_outside_turn(approval_id),
            Self::Acp(_) => None,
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
