//! Claude Code adapter: one long-lived `claude` child per active thread, speaking the CLI's
//! stream-json protocol (see docs/providers/claude-code.md).

use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
};

use serde_json::{Value, json};
use tern_protocol::{
    ApprovalDecision, ApprovalId, EphemeralEvent, ErrorCode, Event, PermissionMode, ProtoError,
    Role, ThreadId, ThreadStatus, TurnId, Usage,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::mpsc,
};

use crate::{
    provider::ProviderAdapter,
    store::{Store, ThreadCtx, lock},
};

const OUTPUT_EXCERPT_MAX: usize = 4096;
const INPUT_JSON_MAX: usize = 32 * 1024;
const SUMMARY_MAX: usize = 160;

/// Where to find `claude`: `TERN_CLAUDE_BIN`, else the first match on `PATH` (trying the
/// Windows launcher extensions), else plain `claude`.
pub fn resolve_bin() -> OsString {
    if let Some(bin) = std::env::var_os("TERN_CLAUDE_BIN").filter(|b| !b.is_empty()) {
        return bin;
    }
    let names: &[&str] = if cfg!(windows) {
        &["claude.exe", "claude.cmd", "claude.bat"]
    } else {
        &["claude"]
    };
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            for name in names {
                let candidate: PathBuf = dir.join(name);
                if candidate.is_file() {
                    return candidate.into_os_string();
                }
            }
        }
    }
    "claude".into()
}

struct Pending {
    request_id: String,
    tool_name: String,
    input: Value,
    thread_id: ThreadId,
}

#[derive(Default)]
struct SessionState {
    turn: Option<TurnId>,
    interrupting: bool,
    pending: HashMap<ApprovalId, Pending>,
    /// `total_cost_usd` is cumulative per process; this is the last value seen.
    cost_base: f64,
    /// Id of the assistant message currently streaming.
    stream_message: String,
    stderr_tail: String,
}

struct Session {
    generation: u64,
    thread_id: ThreadId,
    model: Option<String>,
    permission_mode: PermissionMode,
    effort: Option<tern_protocol::Effort>,
    stdin: mpsc::UnboundedSender<String>,
    child: Mutex<Child>,
    tree: crate::job::Tree,
    state: Mutex<SessionState>,
}

impl Session {
    fn send(&self, line: Value) {
        let _ = self.stdin.send(line.to_string());
    }

    fn kill(&self) {
        self.tree.kill();
        let _ = self
            .child
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .start_kill();
    }

    fn state(&self) -> std::sync::MutexGuard<'_, SessionState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

#[derive(Default)]
struct ThreadState {
    session: Option<Arc<Session>>,
    /// Tools the user chose "allow always" for.
    always: HashSet<String>,
}

struct Inner {
    store: Arc<Mutex<Store>>,
    bin: OsString,
    threads: Mutex<HashMap<ThreadId, ThreadState>>,
    approvals: Mutex<HashMap<ApprovalId, ThreadId>>,
    next_generation: std::sync::atomic::AtomicU64,
}

#[derive(Clone)]
pub struct ClaudeAdapter(Arc<Inner>);

fn bad(msg: impl Into<String>) -> ProtoError {
    ProtoError {
        code: ErrorCode::BadRequest,
        message: msg.into(),
    }
}

fn lock_map<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl ClaudeAdapter {
    pub fn new(store: Arc<Mutex<Store>>, bin: Option<OsString>) -> Self {
        Self(Arc::new(Inner {
            store,
            bin: bin.unwrap_or_else(resolve_bin),
            threads: Mutex::default(),
            approvals: Mutex::default(),
            next_generation: 1.into(),
        }))
    }

    fn spawn(&self, ctx: &ThreadCtx) -> anyhow::Result<Arc<Session>> {
        let mut cmd = Command::new(&self.0.bin);
        cmd.args([
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--permission-prompt-tool",
            "stdio",
            "--permission-mode",
        ]);
        cmd.arg(match ctx.thread.permission_mode {
            PermissionMode::Default => "default",
            PermissionMode::AcceptEdits => "acceptEdits",
            PermissionMode::Plan => "plan",
            PermissionMode::BypassPermissions => "bypassPermissions",
        });
        if let Some(model) = &ctx.thread.model {
            cmd.args(["--model", model]);
        }
        if let Some(e) = ctx.thread.effort {
            cmd.args([
                "--effort",
                crate::polish::effort_word(tern_protocol::Provider::ClaudeCode, e),
            ]);
        }
        // The Tern tools, from a per-thread config file (JSON on a Windows command line is
        // fragile). Read-only tools run without asking; the rest follow the permission mode.
        if let Some(spec) = lock(&self.0.store).mcp_server(&ctx.thread) {
            let dir = spec.data_dir.join("mcp");
            let file = dir.join(format!("{}.json", ctx.thread.id.0));
            let written = std::fs::create_dir_all(&dir)
                .and_then(|()| std::fs::write(&file, spec.claude_config().to_string()));
            match written {
                Ok(()) => {
                    cmd.arg("--mcp-config").arg(&file);
                    cmd.arg("--allowedTools").arg(
                        crate::mcp::READ_TOOLS
                            .map(|t| format!("mcp__{}__{t}", crate::mcp::NAME))
                            .join(","),
                    );
                }
                Err(e) => eprintln!("claude: writing the MCP config: {e}"),
            }
        }
        match &ctx.session_id {
            Some(id) => cmd.args(["--resume", id]),
            None => cmd.args(["--session-id", &uuid::Uuid::new_v4().to_string()]),
        };
        cmd.current_dir(&ctx.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let mut child = cmd.spawn()?;
        let mut stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                if stdin.write_all(line.as_bytes()).await.is_err()
                    || stdin.write_all(b"\n").await.is_err()
                    || stdin.flush().await.is_err()
                {
                    break;
                }
            }
        });

        let session = Arc::new(Session {
            generation: self
                .0
                .next_generation
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            thread_id: ctx.thread.id.clone(),
            model: ctx.thread.model.clone(),
            permission_mode: ctx.thread.permission_mode,
            effort: ctx.thread.effort,
            stdin: tx,
            tree: crate::job::contain(&child),
            child: Mutex::new(child),
            state: Mutex::default(),
        });

        let s = session.clone();
        tokio::spawn(async move {
            let mut buf = String::new();
            let mut tail = [0u8; 1024];
            while let Ok(n) = stderr.read(&mut tail).await {
                if n == 0 {
                    break;
                }
                buf.push_str(&String::from_utf8_lossy(&tail[..n]));
                let keep = buf.len().saturating_sub(2048);
                let keep = (keep..=buf.len())
                    .find(|&i| buf.is_char_boundary(i))
                    .unwrap_or(0);
                buf.drain(..keep);
                s.state().stderr_tail = buf.clone();
            }
        });

        let (this, s) = (self.clone(), session.clone());
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                match serde_json::from_str::<Value>(&line) {
                    Ok(v) => this.handle_line(&s, &v),
                    Err(e) => eprintln!("claude: unparseable line ({e}): {line:.120}"),
                }
            }
            this.on_exit(&s);
        });
        Ok(session)
    }

    fn emit(&self, thread_id: &ThreadId, status: Option<ThreadStatus>, events: Vec<Event>) {
        if let Err(e) = crate::checkpoint::emit(&self.0.store, thread_id, status, events) {
            eprintln!("claude: failed to record events: {}", e.message);
        }
    }

    fn deny_all_pending(&self, st: &mut SessionState) -> Vec<Event> {
        let mut out = Vec::new();
        let mut approvals = lock_map(&self.0.approvals);
        for (id, p) in st.pending.drain() {
            approvals.remove(&id);
            out.push(Event::ApprovalResolved {
                approval_id: id,
                decision: ApprovalDecision::Deny,
                thread_id: p.thread_id,
            });
        }
        out
    }

    /// The child's stdout closed: it exited, was killed, or crashed.
    fn on_exit(&self, s: &Arc<Session>) {
        {
            let mut threads = lock_map(&self.0.threads);
            if let Some(t) = threads.get_mut(&s.thread_id)
                && t.session
                    .as_ref()
                    .is_some_and(|c| c.generation == s.generation)
            {
                t.session = None;
            }
        }
        let mut st = s.state();
        let mut events = self.deny_all_pending(&mut st);
        if let Some(turn_id) = st.turn.take() {
            let tail = st.stderr_tail.trim();
            events.push(Event::TurnCompleted {
                thread_id: s.thread_id.clone(),
                turn_id,
                ok: false,
                error: Some(if tail.is_empty() {
                    "claude exited".to_owned()
                } else {
                    format!("claude exited: {tail}")
                }),
                usage: None,
            });
            drop(st);
            self.emit(&s.thread_id, Some(ThreadStatus::Idle), events);
        } else if !events.is_empty() {
            drop(st);
            self.emit(&s.thread_id, Some(ThreadStatus::Idle), events);
        }
    }

    fn handle_line(&self, s: &Arc<Session>, v: &Value) {
        let thread_id = &s.thread_id;
        // Output of the model's own subagents is shown through their Task tool call only.
        let nested = v.get("parent_tool_use_id").is_some_and(|p| !p.is_null());
        match v["type"].as_str() {
            Some("system") if v["subtype"] == "init" => {
                if let Some(id) = v["session_id"].as_str()
                    && let Err(e) = lock(&self.0.store).set_session_id(thread_id, id)
                {
                    eprintln!("claude: failed to store session id: {e}");
                }
            }
            Some("stream_event") if !nested => {
                let ev = &v["event"];
                match ev["type"].as_str() {
                    Some("message_start") => {
                        if let Some(id) = ev["message"]["id"].as_str() {
                            s.state().stream_message = id.to_owned();
                        }
                    }
                    Some("content_block_delta") if ev["delta"]["type"] == "text_delta" => {
                        let text = ev["delta"]["text"].as_str().unwrap_or_default();
                        let message_id = v["api_message_id"]
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| s.state().stream_message.clone());
                        if !text.is_empty() {
                            lock(&self.0.store).ephemeral(EphemeralEvent::TextDelta {
                                thread_id: thread_id.clone(),
                                message_id,
                                text: text.to_owned(),
                            });
                        }
                    }
                    _ => {}
                }
            }
            Some("assistant") if !nested => {
                let message_id = v["message"]["id"].as_str().map(str::to_owned);
                let mut events = Vec::new();
                for block in v["message"]["content"].as_array().into_iter().flatten() {
                    match block["type"].as_str() {
                        Some("text") => {
                            let text = block["text"].as_str().unwrap_or_default();
                            if !text.trim().is_empty() {
                                events.push(Event::MessageAppended {
                                    thread_id: thread_id.clone(),
                                    role: Role::Assistant,
                                    text: text.to_owned(),
                                    message_id: message_id.clone(),
                                });
                            }
                        }
                        Some("tool_use") => events.push(Event::ToolCallStarted {
                            thread_id: thread_id.clone(),
                            call_id: block["id"].as_str().unwrap_or_default().to_owned(),
                            name: block["name"].as_str().unwrap_or_default().to_owned(),
                            input_summary: summarize(
                                block["name"].as_str().unwrap_or_default(),
                                &block["input"],
                            ),
                            input_json: input_json(&block["input"]),
                        }),
                        _ => {}
                    }
                }
                if !events.is_empty() {
                    self.emit(thread_id, None, events);
                }
            }
            Some("user") if !nested => {
                let mut events = Vec::new();
                for block in v["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] == "tool_result" {
                        events.push(Event::ToolCallFinished {
                            thread_id: thread_id.clone(),
                            call_id: block["tool_use_id"].as_str().unwrap_or_default().to_owned(),
                            ok: !block["is_error"].as_bool().unwrap_or(false),
                            output_excerpt: truncate(
                                &tool_result_text(&block["content"]),
                                OUTPUT_EXCERPT_MAX,
                            ),
                        });
                    }
                }
                if !events.is_empty() {
                    self.emit(thread_id, None, events);
                }
            }
            Some("control_request") => self.handle_control_request(s, v),
            Some("control_cancel_request") => {
                let rid = v["request_id"].as_str().unwrap_or_default();
                let mut st = s.state();
                let found = st
                    .pending
                    .iter()
                    .find(|(_, p)| p.request_id == rid)
                    .map(|(id, _)| id.clone());
                if let Some(id) = found {
                    let p = st.pending.remove(&id).expect("found");
                    lock_map(&self.0.approvals).remove(&id);
                    let status = if st.pending.is_empty() {
                        ThreadStatus::Working
                    } else {
                        ThreadStatus::NeedsYou
                    };
                    drop(st);
                    self.emit(
                        thread_id,
                        Some(status),
                        vec![Event::ApprovalResolved {
                            approval_id: id,
                            decision: ApprovalDecision::Deny,
                            thread_id: p.thread_id,
                        }],
                    );
                }
            }
            Some("result") => self.handle_result(s, v),
            _ => {}
        }
    }

    fn handle_control_request(&self, s: &Arc<Session>, v: &Value) {
        let request_id = v["request_id"].as_str().unwrap_or_default().to_owned();
        let req = &v["request"];
        if req["subtype"] != "can_use_tool" {
            s.send(json!({"type": "control_response", "response": {
                "subtype": "error", "request_id": request_id,
                "error": "unsupported control request"}}));
            return;
        }
        let tool_name = req["tool_name"].as_str().unwrap_or_default().to_owned();
        let input = req["input"].clone();
        let always = lock_map(&self.0.threads)
            .get(&s.thread_id)
            .is_some_and(|t| t.always.contains(&tool_name));
        if always {
            s.send(allow_response(&request_id, &input));
            return;
        }
        let approval_id = ApprovalId(uuid::Uuid::now_v7().to_string());
        s.state().pending.insert(
            approval_id.clone(),
            Pending {
                request_id,
                tool_name: tool_name.clone(),
                input: input.clone(),
                thread_id: s.thread_id.clone(),
            },
        );
        lock_map(&self.0.approvals).insert(approval_id.clone(), s.thread_id.clone());
        self.emit(
            &s.thread_id,
            Some(ThreadStatus::NeedsYou),
            vec![Event::ApprovalRequested {
                thread_id: s.thread_id.clone(),
                approval_id,
                input_summary: summarize(&tool_name, &input),
                input_json: input_json(&input),
                tool_name,
                call_id: req["tool_use_id"].as_str().map(str::to_owned),
            }],
        );
    }

    fn handle_result(&self, s: &Arc<Session>, v: &Value) {
        let mut st = s.state();
        let Some(turn_id) = st.turn.take() else {
            return;
        };
        let interrupted = std::mem::take(&mut st.interrupting);
        let mut events = self.deny_all_pending(&mut st);
        let ok = v["subtype"] == "success" && !v["is_error"].as_bool().unwrap_or(false);
        let error = if ok {
            None
        } else if interrupted {
            Some("interrupted".to_owned())
        } else {
            Some(
                v["result"]
                    .as_str()
                    .filter(|r| !r.is_empty())
                    .or(v["subtype"].as_str())
                    .unwrap_or("error")
                    .to_owned(),
            )
        };
        let usage = &v["usage"];
        let total = v["total_cost_usd"].as_f64().unwrap_or(0.0);
        let cost = (total - st.cost_base).max(0.0);
        st.cost_base = total;
        let n = |k: &str| usage[k].as_u64().unwrap_or(0);
        // The last model call's tokens are what the context holds now.
        let context_used = usage["iterations"]
            .as_array()
            .and_then(|it| it.last())
            .map(|l| {
                let m = |k: &str| l[k].as_u64().unwrap_or(0);
                m("input_tokens")
                    + m("cache_read_input_tokens")
                    + m("cache_creation_input_tokens")
                    + m("output_tokens")
            });
        let context_window = v["modelUsage"]
            .as_object()
            .and_then(|m| m.values().filter_map(|x| x["contextWindow"].as_u64()).max());
        events.push(Event::TurnCompleted {
            thread_id: s.thread_id.clone(),
            turn_id,
            ok,
            error,
            usage: usage.is_object().then(|| Usage {
                input_tokens: n("input_tokens")
                    + n("cache_creation_input_tokens")
                    + n("cache_read_input_tokens"),
                output_tokens: n("output_tokens"),
                cost_usd: cost,
                context_used,
                context_window,
            }),
        });
        drop(st);
        self.emit(&s.thread_id, Some(ThreadStatus::Idle), events);
    }

    fn fail_turn(&self, thread_id: &ThreadId, turn_id: TurnId, error: String) {
        self.emit(
            thread_id,
            Some(ThreadStatus::Idle),
            vec![Event::TurnCompleted {
                thread_id: thread_id.clone(),
                turn_id,
                ok: false,
                error: Some(error),
                usage: None,
            }],
        );
    }
}

impl ProviderAdapter for ClaudeAdapter {
    async fn send_turn(&self, ctx: ThreadCtx, turn_id: TurnId, text: String) {
        let thread_id = ctx.thread.id.clone();
        // Reuse the live process unless its start-up options are stale.
        let existing = lock_map(&self.0.threads)
            .entry(thread_id.clone())
            .or_default()
            .session
            .clone();
        let session = match existing {
            Some(s)
                if s.model == ctx.thread.model
                    && s.permission_mode == ctx.thread.permission_mode
                    && s.effort == ctx.thread.effort =>
            {
                s
            }
            stale => {
                if let Some(s) = stale {
                    s.kill();
                    lock_map(&self.0.threads)
                        .entry(thread_id.clone())
                        .or_default()
                        .session = None;
                }
                match self.spawn(&ctx) {
                    Ok(s) => {
                        lock_map(&self.0.threads)
                            .entry(thread_id.clone())
                            .or_default()
                            .session = Some(s.clone());
                        s
                    }
                    Err(e) => {
                        self.fail_turn(&thread_id, turn_id, format!("failed to start claude: {e}"));
                        return;
                    }
                }
            }
        };
        {
            let mut st = session.state();
            st.turn = Some(turn_id);
            st.interrupting = false;
        }
        session.send(json!({"type": "user", "message": {"role": "user", "content": text}}));
    }

    async fn interrupt(&self, thread_id: &ThreadId) -> Result<(), ProtoError> {
        let session = lock_map(&self.0.threads)
            .get(thread_id)
            .and_then(|t| t.session.clone());
        let Some(session) = session else {
            return Ok(());
        };
        let mut st = session.state();
        if st.turn.is_none() {
            return Ok(());
        }
        st.interrupting = true;
        drop(st);
        session.send(json!({
            "type": "control_request",
            "request_id": format!("tern-interrupt-{}", uuid::Uuid::new_v4()),
            "request": {"subtype": "interrupt"}
        }));
        Ok(())
    }

    async fn answer_approval(
        &self,
        approval_id: &ApprovalId,
        decision: ApprovalDecision,
        message: Option<String>,
    ) -> Result<(), ProtoError> {
        let thread_id = lock_map(&self.0.approvals)
            .remove(approval_id)
            .ok_or_else(|| bad("no such pending approval"))?;
        let session = lock_map(&self.0.threads)
            .get(&thread_id)
            .and_then(|t| t.session.clone())
            .ok_or_else(|| bad("approval is no longer pending"))?;
        let (pending, remaining) = {
            let mut st = session.state();
            let p = st
                .pending
                .remove(approval_id)
                .ok_or_else(|| bad("approval is no longer pending"))?;
            (p, st.pending.len())
        };
        if decision == ApprovalDecision::AllowAlways {
            lock_map(&self.0.threads)
                .entry(thread_id.clone())
                .or_default()
                .always
                .insert(pending.tool_name.clone());
        }
        session.send(match decision {
            ApprovalDecision::AllowOnce | ApprovalDecision::AllowAlways => {
                allow_response(&pending.request_id, &pending.input)
            }
            ApprovalDecision::Deny => json!({"type": "control_response", "response": {
                "subtype": "success", "request_id": pending.request_id,
                "response": {"behavior": "deny",
                             "message": message.as_deref().unwrap_or("User denied")}}}),
        });
        self.emit(
            &thread_id,
            Some(if remaining == 0 {
                ThreadStatus::Working
            } else {
                ThreadStatus::NeedsYou
            }),
            vec![Event::ApprovalResolved {
                approval_id: approval_id.clone(),
                decision,
                thread_id: thread_id.clone(),
            }],
        );
        Ok(())
    }

    fn has_approval(&self, approval_id: &ApprovalId) -> bool {
        lock_map(&self.0.approvals).contains_key(approval_id)
    }

    async fn end_session(&self, thread_id: &ThreadId) {
        let session = lock_map(&self.0.threads)
            .get_mut(thread_id)
            .and_then(|t| t.session.take());
        if let Some(s) = session {
            s.kill();
        }
    }

    async fn shutdown(&self) {
        let sessions: Vec<_> = lock_map(&self.0.threads)
            .values_mut()
            .filter_map(|t| t.session.take())
            .collect();
        for s in sessions {
            s.kill();
        }
    }
}

fn allow_response(request_id: &str, input: &Value) -> Value {
    json!({"type": "control_response", "response": {
        "subtype": "success", "request_id": request_id,
        "response": {"behavior": "allow", "updatedInput": input}}})
}

/// Cut `s` to at most `max` bytes on a char boundary, marking the cut.
fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let end = (0..=max)
        .rev()
        .find(|&i| s.is_char_boundary(i))
        .unwrap_or(0);
    format!("{}…", &s[..end])
}

fn input_json(input: &Value) -> String {
    truncate(&input.to_string(), INPUT_JSON_MAX)
}

fn tool_result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// One-line description of a tool call for cards and approval prompts.
fn summarize(tool: &str, input: &Value) -> String {
    let field = |k: &str| input[k].as_str();
    let text = match tool {
        "Bash" => field("command"),
        "Read" | "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => {
            field("file_path").or(field("notebook_path"))
        }
        "Grep" | "Glob" => field("pattern"),
        "WebFetch" => field("url"),
        "WebSearch" => field("query"),
        "Task" | "Agent" => field("description"),
        _ => None,
    };
    let text = text.map_or_else(|| input.to_string(), str::to_owned);
    let line = text.lines().next().unwrap_or_default();
    truncate(line, SUMMARY_MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_on_char_boundary() {
        assert_eq!(truncate("abc", 8), "abc");
        assert_eq!(truncate("aéé", 2), "a…");
    }

    #[test]
    fn summarizes_tools() {
        assert_eq!(summarize("Bash", &json!({"command": "ls\nmore"})), "ls");
        assert_eq!(summarize("Edit", &json!({"file_path": "a.rs"})), "a.rs");
        assert_eq!(summarize("Other", &json!({"x": 1})), r#"{"x":1}"#);
    }
}
