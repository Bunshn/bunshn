//! Claude Code adapter: one long-lived `claude` child per active thread, speaking the CLI's
//! stream-json protocol (see docs/agents/providers/claude-code.md).

use crate::limited::Lines;
use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    path::Path,
    process::Stdio,
    sync::{Arc, Mutex},
};

use bunshn_protocol::{
    ApprovalDecision, ApprovalId, EphemeralEvent, Event, GoalStatus, PermissionMode, PlanEntry,
    PlanStatus, ProjectId, ProtoError, Question, QuestionOption, Role, ThreadId, ThreadStatus,
    ToolServer, TurnId, Usage,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::{mpsc, oneshot},
};

use crate::{
    acp_adapter::{approval_json, input_json},
    allowed::{Call, without},
    checkpoint::fail_turn,
    project_trust,
    provider::{
        Before, Left, ProviderAdapter, compacted, idle_since, is_compact, note, still_running,
        tool_state, unused,
    },
    skill_check::{self, Listed, Places},
    store::{Store, ThreadCtx, bad, lock, now_ms},
};

/// Where to find `claude`: `BUNSHN_CLAUDE_BIN`, else the first match on `PATH` (trying the
/// Windows launcher extensions), else plain `claude`.
pub fn resolve_bin() -> OsString {
    crate::acp_adapter::resolve_program("BUNSHN_CLAUDE_BIN", "claude")
}

const ASK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// It takes 0.2 s.
const RELOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

struct Pending {
    request_id: String,
    tool_name: String,
    input: Value,
    thread_id: ThreadId,
}

#[derive(Default)]
struct SessionState {
    /// The permission mode Claude is in, as far as we know.
    mode: PermissionMode,
    /// The open turn. After Claude's reply it stays open while background agents work.
    turn: Option<TurnId>,
    interrupting: bool,
    pending: HashMap<ApprovalId, Pending>,
    /// `total_cost_usd` is cumulative per process; this is the last value seen.
    cost_base: f64,
    /// What the replies of the open turn used.
    usage: Option<Usage>,
    /// Id of the assistant message currently streaming.
    stream_message: String,
    /// What was streamed of a text whose whole message has not come yet.
    said: String,
    /// The session announced itself (`system`/`init`).
    started: bool,
    /// The current turn's prompt, resent once if a resume fails before the session starts.
    prompt: Option<String>,
    /// The same as the user wrote it.
    asked: String,
    /// An error result said the resumed conversation is gone.
    resume_missing: bool,
    /// When it last wrote a line (Unix ms).
    heard: i64,
    /// Claude is at a reply: from our prompt, or its own start, to the `result`.
    replying: bool,
    /// Our prompt waits behind a reply Claude began by itself, whose `result` is not ours.
    behind: bool,
    /// Messages that steer the turn and that Claude has not read yet, by their uuid.
    steers: Vec<String>,
    /// What Claude started works in the background: an agent, or anything at all.
    agents: bool,
    /// What each of those is, in Claude's words.
    background: Vec<String>,
    /// The calls that started such agents. Each stays open until its agent ends.
    agent_calls: HashSet<String>,
    /// The other calls that have no result yet.
    tool_calls: HashSet<String>,
    /// Why Claude goes on by itself.
    woke: Option<String>,
    /// The conversation was compacted in this turn, to so many tokens if Claude said.
    compacted: Option<Option<u64>>,
    /// Our control requests that wait for their answer.
    asks: HashMap<String, oneshot::Sender<Value>>,
    /// The folder each command is about to run in, by its call, as Claude's hook said: `cd` holds
    /// for the commands after it.
    folders: HashMap<String, (Value, String)>,
    /// The usage limit that refused the last model call: its name, and when it resets (Unix ms).
    limit: Option<(String, Option<i64>)>,
    /// Claude waits for that reset itself, in the open turn.
    waits: bool,
    /// The turn works on this goal, whose check has not said yet how it ends.
    goal: Option<crate::goal::GoalRun>,
    /// Bunshn ends that turn, not the user.
    stopping: bool,
    /// Claude itself ended the rounds at the number it was given.
    at_rounds: bool,
    /// A goal that the session may still hold is being cleared; this prompt waits for it.
    clearing: Option<Value>,
}

impl SessionState {
    fn open(&mut self, turn_id: TurnId) {
        self.turn = Some(turn_id);
        self.interrupting = false;
        self.behind = false;
        self.usage = None;
        self.woke = None;
        self.compacted = None;
        self.limit = None;
        self.waits = false;
        self.goal = None;
        self.stopping = false;
        self.at_rounds = false;
        self.clearing = None;
    }

    /// Whether the open turn has its reply and only waits for background agents.
    fn only_waits(&self) -> bool {
        self.turn.is_some() && !self.replying && !self.interrupting && self.pending.is_empty()
    }

    /// The thread's status after an approval.
    fn status(&self) -> ThreadStatus {
        if !self.pending.is_empty() {
            ThreadStatus::NeedsYou
        } else if self.turn.is_some() {
            ThreadStatus::Working
        } else {
            ThreadStatus::Idle
        }
    }
}

/// A usage limit as Claude names it, and its reset, from Unix seconds.
fn limit_of(kind: &Value, resets: &Value) -> (String, Option<i64>) {
    let name = match kind.as_str().unwrap_or_default() {
        "five_hour" => "5-hour",
        "seven_day" => "7-day",
        "seven_day_opus" => "7-day Opus",
        "seven_day_sonnet" => "7-day Sonnet",
        _ => "",
    };
    let at = resets.as_f64().map(|s| (s * 1000.) as i64);
    (name.to_owned(), at)
}

struct Session {
    generation: u64,
    thread_id: ThreadId,
    model: Option<String>,
    effort: Option<bunshn_protocol::Effort>,
    /// The thread's extra switch when it started.
    extra: bool,
    agent: Option<String>,
    folders: Vec<String>,
    /// Bunshn's memory is on, and Claude's own off.
    memory: bool,
    cwd: String,
    /// Started with `--resume`.
    resumed: bool,
    /// Started for a goal, with what is left of its cap: good for no other prompt.
    goal: bool,
    /// Started to suggest the next prompt after a reply.
    suggests: bool,
    /// Started with the project's own settings, which the user said yes to.
    open: bool,
    stdin: mpsc::UnboundedSender<String>,
    child: Mutex<Child>,
    tree: crate::job::Tree,
    stderr_tail: Arc<Mutex<String>>,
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
    /// Its turn starts again in a new session: whether Stop was pressed before it has one.
    again: Option<bool>,
    /// Tools the user chose "allow always" for.
    always: HashSet<String>,
    /// The mode in which they chose so: in another one nothing of it holds.
    always_in: PermissionMode,
}

impl ThreadState {
    /// The thread is in `mode` now.
    fn in_mode(&mut self, mode: PermissionMode) {
        if std::mem::replace(&mut self.always_in, mode) != mode {
            self.always.clear();
        }
    }
}

struct Inner {
    store: Arc<Mutex<Store>>,
    bin: OsString,
    /// Claude's own folder, with the files of its sessions.
    home: std::path::PathBuf,
    threads: Mutex<HashMap<ThreadId, ThreadState>>,
    approvals: Mutex<HashMap<ApprovalId, ThreadId>>,
    next_generation: std::sync::atomic::AtomicU64,
    /// Goes up with each [`ClaudeAdapter::end_open`], under the lock of `threads`.
    withdrawn: std::sync::atomic::AtomicU64,
}

/// Where the thread's agent reads how to reach the Bunshn tools.
pub fn mcp_file(data_dir: &std::path::Path, thread: &ThreadId) -> std::path::PathBuf {
    data_dir.join("mcp").join(format!("{}.json", thread.0))
}

/// Where the thread's agent reads the project's instructions that it does not find by itself.
pub fn instructions_file(data_dir: &std::path::Path, thread: &ThreadId) -> std::path::PathBuf {
    data_dir.join("mcp").join(format!("{}.md", thread.0))
}

#[derive(Clone)]
pub struct ClaudeAdapter(Arc<Inner>);

impl ClaudeAdapter {
    pub fn new(
        store: Arc<Mutex<Store>>,
        bin: Option<OsString>,
        home: Option<std::path::PathBuf>,
    ) -> Self {
        let set = || std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty());
        Self(Arc::new(Inner {
            home: (home.or_else(|| set().map(Into::into)))
                .unwrap_or_else(|| crate::shared::home().join(".claude")),
            store,
            bin: bin.unwrap_or_else(resolve_bin),
            threads: Mutex::default(),
            approvals: Mutex::default(),
            next_generation: 1.into(),
            withdrawn: 0.into(),
        }))
    }

    /// Whether a Claude for `ctx` may have the project's settings: only with the user's yes to
    /// exactly what is there now.
    pub(crate) fn may_open(&self, ctx: &ThreadCtx) -> bool {
        let places = self.skill_places(&ctx.cwd, ctx.extra_folders());
        !ctx.closed
            && project_trust::read(&places).is_some_and(|found| {
                lock(&self.0.store).project_answer(&ctx.thread, &found.id) == Some(true)
            })
    }

    /// The threads, and [`Self::may_open`] as it is until they are let go: `end_open` waits for
    /// them. The project's files are read before, as that can take long.
    fn threads_and_open(
        &self,
        ctx: &ThreadCtx,
    ) -> (
        std::sync::MutexGuard<'_, HashMap<ThreadId, ThreadState>>,
        bool,
    ) {
        let count = || {
            let withdrawn = &self.0.withdrawn;
            withdrawn.load(std::sync::atomic::Ordering::SeqCst)
        };
        loop {
            let before = count();
            let open = self.may_open(ctx);
            let threads = lock(&self.0.threads);
            if count() == before {
                return (threads, open);
            }
        }
    }

    /// Keep the project's settings out of `cmd`, but not its instructions.
    fn close(&self, cmd: &mut Command, ctx: &ThreadCtx) {
        cmd.args(project_trust::CLOSED)
            .args(["--add-dir", &ctx.cwd])
            .env(project_trust::WITH_CLAUDE_MD, "1");
        let places = self.skill_places(&ctx.cwd, Vec::new());
        let file = instructions_file(lock(&self.0.store).data_dir(), &ctx.thread.id);
        let written = std::fs::create_dir_all(file.parent().expect("has parent"))
            .and_then(|()| std::fs::write(&file, project_trust::instructions(&places)));
        match written {
            Ok(()) => {
                cmd.arg("--append-system-prompt-file").arg(&file);
            }
            Err(e) => eprintln!("claude: writing the project's instructions: {e}"),
        }
    }

    /// The one place where a Claude for a thread starts. `open` is from
    /// [`Self::threads_and_open`], still held.
    #[allow(clippy::disallowed_methods)]
    fn spawn(&self, ctx: &ThreadCtx, open: bool) -> anyhow::Result<Arc<Session>> {
        let mut cmd = Command::new(&self.0.bin);
        cmd.args([
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            // Without it thinking deltas arrive empty (display "updates").
            "--thinking-display",
            "summarized",
            "--permission-prompt-tool",
            "stdio",
            "--permission-mode",
        ]);
        cmd.arg(match ctx.thread.permission_mode {
            PermissionMode::Default => "default",
            PermissionMode::AcceptEdits => "acceptEdits",
            PermissionMode::Plan => "plan",
            PermissionMode::BypassPermissions => "bypassPermissions",
            PermissionMode::Auto => "auto",
        });
        if let Some(tools) = built_in(ctx.thread.tools.as_deref()) {
            // Of the MCP servers only Bunshn's, which knows the limits.
            cmd.args(["--strict-mcp-config", "--tools", &tools]);
        }
        if let Some(model) = &ctx.thread.model {
            cmd.args(["--model", model]);
        }
        let (info, extra) = {
            let store = lock(&self.0.store);
            let model = ctx.thread.model.as_deref();
            let info = store.listed_model(bunshn_protocol::Provider::ClaudeCode, model);
            (info, store.extra_on(&ctx.thread.id))
        };
        let effort = ctx.thread.effort.and_then(|e| {
            crate::models::word(info.as_ref(), bunshn_protocol::Provider::ClaudeCode, e)
        });
        if let Some(word) = &effort {
            cmd.args(["--effort", word]);
        }
        if let Some(agent) = &ctx.thread.agent {
            cmd.args(["--agent", agent]);
        }
        if !open {
            self.close(&mut cmd, ctx);
        }
        let folders = ctx.extra_folders();
        for f in &folders {
            cmd.args(["--add-dir", f]);
        }
        // It may read, and only read, what the user attaches, here or in the parent.
        let mut allowed = vec![read_rule(&ctx.attachments)];
        allowed.extend(ctx.parent_attachments.as_deref().map(read_rule));
        // The Bunshn tools, from a per-thread config file (JSON on a Windows command line is
        // fragile). Some of them run without asking; the rest follow the permission mode.
        let memory = crate::notes::has_memory(&lock(&self.0.store), &ctx.thread);
        let spec = lock(&self.0.store).mcp_server(&ctx.thread);
        // Said both ways: a project's settings file must not turn it on.
        let ultracode = extra && info.as_ref().is_none_or(|m| m.extra.is_some());
        let mut settings = json!({"ultracode": ultracode});
        if let Some(spec) = spec {
            let file = mcp_file(&spec.data_dir, &ctx.thread.id);
            let written = std::fs::create_dir_all(file.parent().expect("has parent"))
                .and_then(|()| std::fs::write(&file, spec.claude_config().to_string()));
            match written {
                Ok(()) => {
                    cmd.arg("--mcp-config").arg(&file);
                    if !spec.shared.is_empty() {
                        // Claude then does not start its own copy.
                        let own = spec.shared.iter().map(|s| json!({"serverName": s}));
                        settings["deniedMcpServers"] = own.collect();
                    }
                    allowed.extend(
                        crate::mcp::FREE_TOOLS.map(|t| format!("mcp__{}__{t}", crate::mcp::NAME)),
                    );
                }
                Err(e) => eprintln!("claude: writing the MCP config: {e}"),
            }
        }
        if memory {
            settings["autoMemoryEnabled"] = json!(false);
        }
        cmd.arg("--settings").arg(settings.to_string());
        cmd.arg("--allowedTools").arg(allowed.join(","));
        // Without it a sub-agent's steps come, but not its words.
        cmd.env("CLAUDE_CODE_FORWARD_SUBAGENT_TEXT", "1");
        // Only the user gives a thread a goal.
        cmd.args(["--disallowedTools", "SetGoal"]);
        if let Some(goal) = &ctx.goal {
            // Claude's own stops, should Bunshn miss a round or a cost: it counts what this process
            // spends, and allows one round more than the number.
            cmd.arg("--max-budget-usd")
                .arg(format!("{:.4}", goal.usd.max(0.0001)));
            let blocks = goal.rounds.saturating_sub(1).max(1);
            cmd.env("CLAUDE_CODE_STOP_HOOK_BLOCK_CAP", blocks.to_string());
        }
        let suggests = self.wants_suggestions(ctx);
        if suggests {
            cmd.arg("--prompt-suggestions");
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
        crate::job::prepare_agent(&mut cmd);
        crate::job::skip_current_dir(&mut cmd);
        let mut child = cmd.spawn()?;
        let mut stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");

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

        // `can_use_tool` does not say in which folder a command runs; this does, before it.
        let hook = json!({"matcher": "Bash|PowerShell", "hookCallbackIds": [FOLDER_HOOK]});
        let begin = json!({"type": "control_request", "request_id": "bunshn-hooks",
            "request": {"subtype": "initialize", "hooks": {"PreToolUse": [hook]}}});
        let _ = tx.send(begin.to_string());

        let session = Arc::new(Session {
            generation: self
                .0
                .next_generation
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            thread_id: ctx.thread.id.clone(),
            model: ctx.thread.model.clone(),
            effort: ctx.thread.effort,
            extra,
            agent: ctx.thread.agent.clone(),
            folders,
            memory,
            cwd: ctx.cwd.clone(),
            resumed: ctx.session_id.is_some(),
            goal: ctx.goal.is_some(),
            suggests,
            open,
            stdin: tx,
            tree: crate::job::contain_agent(&child),
            stderr_tail: Arc::default(),
            child: Mutex::new(child),
            state: Mutex::new(SessionState {
                mode: ctx.thread.permission_mode,
                ..SessionState::default()
            }),
        });

        let stderr_done = crate::acp::keep_stderr_tail(stderr, session.stderr_tail.clone());

        let (this, s) = (self.clone(), session.clone());
        tokio::spawn(async move {
            let mut lines = Lines::new(BufReader::new(stdout));
            let mut refused = None;
            loop {
                let line = match lines.next_line().await {
                    Ok(Some(line)) => line,
                    Ok(None) => break,
                    Err(e) => {
                        refused = Some(e.to_string());
                        s.tree.kill();
                        break;
                    }
                };
                match serde_json::from_str::<Value>(&line) {
                    // Not a sign of life of the thread: it would keep the process.
                    Ok(v) if is_usage(&v) => this.handle_line(&s, &v),
                    Ok(v) => {
                        s.state().heard = now_ms();
                        this.handle_line(&s, &v);
                    }
                    Err(e) => eprintln!("claude: unparseable line ({e}): {line:.120}"),
                }
            }
            // Let the last stderr arrive (it names why the process ended); a grandchild may
            // hold the pipe open, so not for long.
            let _ = tokio::time::timeout(std::time::Duration::from_millis(500), stderr_done).await;
            if let Some(why) = refused {
                *lock(&s.stderr_tail) = why;
            }
            this.on_exit(&s);
        });
        Ok(session)
    }

    /// The MCP servers of the thread's Claude (see `Request::ListToolServers`).
    pub async fn tool_servers(
        &self,
        ctx: &ThreadCtx,
        start: bool,
    ) -> anyhow::Result<Vec<ToolServer>> {
        let (tx, answer) = oneshot::channel();
        {
            let runs = |t: &ThreadState| t.session.is_some();
            let mut threads = lock(&self.0.threads);
            if start && !threads.get(&ctx.thread.id).is_some_and(runs) {
                drop(threads);
                let open;
                (threads, open) = self.threads_and_open(ctx);
                let t = threads.entry(ctx.thread.id.clone()).or_default();
                if t.session.is_none() {
                    t.session = Some(self.spawn(ctx, open)?);
                }
            }
            let t = threads.entry(ctx.thread.id.clone()).or_default();
            let Some(s) = &t.session else {
                return Ok(Vec::new());
            };
            let id = format!("bunshn-tools-{}", uuid::Uuid::new_v4());
            s.state().asks.insert(id.clone(), tx);
            s.send(json!({"type": "control_request", "request_id": id,
                "request": {"subtype": "mcp_status"}}));
        }
        let answer = tokio::time::timeout(ASK_TIMEOUT, answer)
            .await
            .map_err(|_| anyhow::anyhow!("Claude did not say which tools it has"))?
            .map_err(|_| anyhow::anyhow!("Claude stopped"))?;
        Ok(parse_tool_servers(&answer["response"]))
    }

    /// Claude's own folder.
    pub fn home(&self) -> std::path::PathBuf {
        self.0.home.clone()
    }

    /// Where a Claude in `cwd` finds the project's skills.
    pub fn skill_places(&self, cwd: &str, folders: Vec<String>) -> Places {
        Places {
            cwd: cwd.into(),
            folders,
            own: vec![self.0.home.clone(), crate::shared::home().join(".claude")],
        }
    }

    /// Have the thread's running Claude read its skills from disk again, and get its list of them.
    /// Else it could run one as it was before a change. `None`: none runs, or it did not answer
    /// (an older one) and was ended: the next one reads them as it starts.
    pub async fn reload_skills(&self, thread_id: &ThreadId) -> Option<Value> {
        let (tx, answer) = oneshot::channel();
        {
            let threads = lock(&self.0.threads);
            let s = threads.get(thread_id)?.session.as_ref()?;
            let id = format!("bunshn-skills-{}", uuid::Uuid::new_v4());
            s.state().asks.insert(id.clone(), tx);
            s.send(json!({"type": "control_request", "request_id": id,
                "request": {"subtype": "reload_skills"}}));
        }
        let answer = tokio::time::timeout(RELOAD_TIMEOUT, answer).await;
        if let Ok(Ok(mut r)) = answer
            && r["response"]["skills"].is_array()
        {
            return Some(r["response"]["skills"].take());
        }
        self.end_session(thread_id).await;
        None
    }

    /// `get_usage` of a Claude that runs for some thread; `None` when none does. It costs
    /// nothing, and a working Claude answers too.
    pub async fn usage(&self) -> Option<anyhow::Result<Value>> {
        let (tx, answer) = oneshot::channel();
        {
            let threads = lock(&self.0.threads);
            let s = threads.values().find_map(|t| t.session.as_ref())?;
            let id = format!("{USAGE}{}", uuid::Uuid::new_v4());
            s.state().asks.insert(id.clone(), tx);
            s.send(json!({"type": "control_request", "request_id": id,
                "request": {"subtype": "get_usage"}}));
        }
        Some(match tokio::time::timeout(ASK_TIMEOUT, answer).await {
            Ok(Ok(r)) => crate::plan::claude_answer(&r),
            Ok(Err(_)) | Err(_) => Err(crate::plan::NO_ANSWER.into()),
        })
    }

    fn emit(&self, thread_id: &ThreadId, status: Option<ThreadStatus>, events: Vec<Event>) {
        if let Err(e) = crate::checkpoint::emit(&self.0.store, thread_id, status, events) {
            eprintln!("claude: failed to record events: {}", e.message);
        }
    }

    fn deny_all_pending(&self, st: &mut SessionState) -> Vec<Event> {
        let mut out = Vec::new();
        let mut approvals = lock(&self.0.approvals);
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
        let replaced = {
            let mut threads = lock(&self.0.threads);
            let t = threads.get_mut(&s.thread_id);
            t.and_then(|t| {
                t.session.take_if(|c| c.generation == s.generation);
                t.session.as_ref().map(|new| new.tree.since)
            })
        };
        let stderr = lock(&s.stderr_tail).clone();
        let mut st = s.state();
        st.asks.clear();
        // Claude no longer has the session (its store was wiped or moved): start a new one and
        // send the turn again, as the other adapters do when a resume fails.
        if s.resumed
            && !st.started
            && !st.interrupting
            && (st.resume_missing || stderr.contains("No conversation found"))
            && let Some(turn_id) = st.turn.take()
        {
            let text = st.prompt.take().unwrap_or_default();
            let asked = std::mem::take(&mut st.asked);
            let goal = st.goal.take();
            drop(st);
            eprintln!("claude: resume failed; starting a new session");
            let ctx = {
                let mut store = lock(&self.0.store);
                store
                    .ctx(&s.thread_id)
                    .inspect(|ctx| store.lost_session(ctx))
                    .and_then(|_| store.ctx(&s.thread_id))
            };
            let ctx = match ctx {
                Ok(ctx) => ThreadCtx { asked, ..ctx },
                Err(e) => return fail_turn(&self.0.store, &s.thread_id, turn_id, e.message),
            };
            // The conversation cannot go along with `/goal`, which would take it for the goal.
            if goal.is_some() {
                let why = crate::goal::NO_TALK.to_owned();
                return fail_turn(&self.0.store, &s.thread_id, turn_id, why);
            }
            let again = |on: Option<bool>| {
                let mut threads = lock(&self.0.threads);
                let t = threads.entry(s.thread_id.clone()).or_default();
                std::mem::replace(&mut t.again, on)
            };
            again(Some(false));
            let this = self.clone();
            tokio::spawn(async move {
                let text = crate::handoff::carry(&this.0.store, &ctx, &turn_id, text).await;
                let stopped = lock(&this.0.threads)
                    .get_mut(&ctx.thread.id)
                    .and_then(|t| t.again.take());
                if stopped == Some(true) {
                    let why = "interrupted".to_owned();
                    return fail_turn(&this.0.store, &ctx.thread.id, turn_id, why);
                }
                this.start(&ctx, turn_id, text);
            });
            return;
        }
        // Its tools and background agents ended with it.
        let mut open: Vec<String> = st.agent_calls.drain().collect();
        open.extend(st.tool_calls.drain());
        // Helpers have steps of their own to end, and say that they were stopped. Not those of a
        // process that took this one's place.
        let gone =
            lock(&self.0.store).helpers_gone(&s.thread_id, |id| !open.iter().any(|o| o == id));
        // Nor is any other of its helpers at work.
        let own = |began| replaced.is_none_or(|since| began < since);
        lock(&self.0.store).runs_end(&s.thread_id, |_, _, began| own(began));
        open.retain(|id| !gone.contains(id));
        let ended = open.into_iter().map(|call_id| Event::ToolCallFinished {
            thread_id: s.thread_id.clone(),
            call_id,
            ok: false,
            output_excerpt: String::new(),
        });
        let ended: Vec<_> = ended.collect();
        if !ended.is_empty() {
            self.emit(&s.thread_id, None, ended);
        }
        if st.turn.is_some() {
            let tail = stderr.trim();
            let error = if st.interrupting {
                // Killed after ignoring the interrupt.
                "interrupted".to_owned()
            } else if tail.is_empty() {
                "claude exited".to_owned()
            } else {
                format!("claude exited: {tail}")
            };
            // No result came to name what the goal had running.
            if s.goal {
                lock(&self.0.store).goal_takes(&s.thread_id, st.background.clone());
            }
            return self.end_turn(s, st, Some(error));
        }
        let events = self.deny_all_pending(&mut st);
        drop(st);
        if !events.is_empty() {
            self.emit(&s.thread_id, Some(ThreadStatus::Idle), events);
        }
    }

    /// End the open turn, if any.
    fn end_turn(
        &self,
        s: &Session,
        mut st: std::sync::MutexGuard<'_, SessionState>,
        error: Option<String>,
    ) {
        let Some(turn_id) = st.turn.take() else {
            return;
        };
        st.interrupting = false;
        let stopped = (st.limit.take())
            .filter(|_| error.as_deref().is_some_and(|e| e != "interrupted"))
            .map(|(name, at)| crate::resume::stopped(&s.thread_id, name, at, false));
        let mut events = self.deny_all_pending(&mut st);
        // Its helpers end with the turn; background agents work on.
        let gone = lock(&self.0.store).helpers_gone(&s.thread_id, |id| !st.tool_calls.contains(id));
        st.tool_calls.retain(|id| !gone.contains(id));
        // A call without a result by now gets none.
        events.extend(
            st.tool_calls
                .drain()
                .map(|call_id| Event::ToolCallFinished {
                    thread_id: s.thread_id.clone(),
                    call_id,
                    ok: false,
                    output_excerpt: String::new(),
                }),
        );
        // The process ended in the middle of a reply: keep what it said so far.
        let text = std::mem::take(&mut st.said);
        if !text.trim().is_empty() {
            events.push(Event::MessageAppended {
                thread_id: s.thread_id.clone(),
                role: Role::Assistant,
                text,
                message_id: Some(st.stream_message.clone()),
            });
        }
        events.push(Event::TurnCompleted {
            thread_id: s.thread_id.clone(),
            turn_id,
            ok: error.is_none(),
            error,
            usage: st.usage.take(),
        });
        events.extend(stopped);
        drop(st);
        self.emit(&s.thread_id, Some(ThreadStatus::Idle), events);
    }

    /// Claude works although no turn is open: a timer went off, a command it left running ended.
    /// Open one, so the thread shows it. The store refuses while the last turn is still being
    /// recorded; the next line of the reply tries again. It has no checkpoint: Claude is at work
    /// already, and a snapshot could hold some of what it changes.
    fn own_turn(&self, s: &Session, mut st: std::sync::MutexGuard<'_, SessionState>, why: &str) {
        let why = format!("[Bunshn] {}", st.woke.as_deref().unwrap_or(why));
        let begun = lock(&self.0.store).begin_own_turn(&s.thread_id, &why);
        if let Ok((_, turn_id)) = begun {
            st.open(turn_id);
        }
    }

    /// A prompt may wait for the thread's turn to end. One that is only open for background agents
    /// ends now: they work on, and the prompt goes at once.
    pub fn make_way(&self, thread_id: &ThreadId) {
        let session = lock(&self.0.threads)
            .get(thread_id)
            .and_then(|t| t.session.clone());
        let Some(s) = session else {
            return;
        };
        let st = s.state();
        if st.only_waits() && lock(&self.0.store).has_queued(thread_id) {
            self.end_turn(&s, st, None);
        }
    }

    /// What runs in the background of the thread, and would end with its Claude.
    pub fn background(&self, thread_id: &ThreadId) -> Vec<String> {
        lock(&self.0.threads)
            .get(thread_id)
            .and_then(|t| t.session.as_ref())
            .map(|s| s.state().background.clone())
            .unwrap_or_default()
    }

    /// Whether something runs in the background of the thread, which Claude replies to later.
    pub fn has_background(&self, thread_id: &ThreadId) -> bool {
        lock(&self.0.threads)
            .get(thread_id)
            .and_then(|t| t.session.as_ref())
            .is_some_and(|s| !s.state().background.is_empty())
    }

    /// Whether something that Claude started still runs in the background, also what it left.
    fn works_on(&self, thread_id: &ThreadId, s: &Session) -> bool {
        if !s.state().background.is_empty() {
            return true;
        }
        let first = lock(&self.0.store).first_tool(thread_id, s.tree.since);
        first.is_some_and(|at| s.tree.left_running(at, true))
    }

    /// End every Claude of `project` that has its settings, also at work: the user took their yes
    /// back. The next turn resumes the conversation without them.
    pub fn end_open(&self, project: &ProjectId) {
        let mut threads = lock(&self.0.threads);
        let withdrawn = &self.0.withdrawn;
        withdrawn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        for (id, t) in threads.iter_mut() {
            let ctx = lock(&self.0.store).ctx(id);
            if ctx.is_ok_and(|ctx| ctx.thread.project_id != *project) {
                continue;
            }
            if let Some(s) = t.session.take_if(|s| s.open) {
                // `on_exit` then ends the turn as Stop does.
                s.state().interrupting = true;
                s.kill();
            }
        }
    }

    /// Whether Claude is at work or has something in the background that it replies to later.
    pub fn busy(&self, thread_id: &ThreadId) -> bool {
        lock(&self.0.threads)
            .get(thread_id)
            .and_then(|t| t.session.as_ref())
            .is_some_and(|s| {
                let st = s.state();
                !st.background.is_empty() || st.replying || st.turn.is_some()
            })
    }

    /// Whether agents work in the background of the thread. They can be quiet for long.
    pub fn has_agents(&self, thread_id: &ThreadId) -> bool {
        lock(&self.0.threads)
            .get(thread_id)
            .and_then(|t| t.session.as_ref())
            .is_some_and(|s| s.state().agents)
    }

    /// `v["tasks"]` is all that Claude runs in the background now.
    fn background_changed(&self, s: &Arc<Session>, v: &Value) {
        let mut st = s.state();
        st.agents = false;
        st.background.clear();
        for t in v["tasks"].as_array().into_iter().flatten() {
            // Claude's own housekeeping.
            if t["ambient"] == true {
                continue;
            }
            let what = t["description"].as_str().or(t["task_type"].as_str());
            st.background
                .push(what.unwrap_or("a background task").to_owned());
            st.agents |= matches!(
                t["task_type"].as_str(),
                Some("local_agent" | "local_workflow")
            );
        }
        // Not each one's end is told by its own call. One that waits for a command is no task.
        let waiting = v["waiting_task_ids"].as_array();
        if !st.agents && waiting.is_none_or(Vec::is_empty) {
            let in_turn = |root: &str| st.tool_calls.contains(root);
            lock(&self.0.store).runs_end(&s.thread_id, |root, _, _| !in_turn(root));
        }
        if st.agents && st.turn.is_none() {
            self.own_turn(s, st, "A background agent goes on.");
        } else if !st.agents && !st.replying && st.interrupting {
            // Stopped while only agents worked: no `result` follows.
            self.end_turn(s, st, Some("interrupted".to_owned()));
        } else if !st.agents && st.only_waits() {
            // Claude replies to what they found at once. Should it ever not, the turn still ends.
            let (this, s, turn) = (self.clone(), s.clone(), st.turn.clone());
            let grace = lock(&self.0.store).stop_grace;
            tokio::spawn(async move {
                tokio::time::sleep(grace).await;
                let st = s.state();
                if st.only_waits() && !st.agents && st.turn == turn {
                    this.end_turn(&s, st, None);
                }
            });
        }
    }

    /// Something in the background ended.
    fn task_ended(&self, s: &Session, v: &Value) {
        let summary = v["summary"].as_str().unwrap_or_default();
        let call_id = v["tool_use_id"].as_str().unwrap_or_default();
        let mut st = s.state();
        if v["summary_is_report"] == true {
            st.woke = Some("A background agent finished.".to_owned());
        } else if v["owned_by_subagent"] != true {
            // Of a command: `Background command "…" completed (exit code 0)`.
            let line = summary.lines().next().unwrap_or_default();
            st.woke = Some(lock(&self.0.store).short_line(line));
        }
        if st.agent_calls.remove(call_id) {
            drop(st);
            let ended = Event::ToolCallFinished {
                thread_id: s.thread_id.clone(),
                call_id: call_id.to_owned(),
                ok: v["status"] == "completed",
                output_excerpt: summary.to_owned(),
            };
            self.emit(&s.thread_id, None, vec![ended]);
        }
    }

    /// Claude's check says that the goal is not met yet. The line's own field says so; the reason
    /// stands behind `Stop hook feedback:` and the goal.
    fn round_over(&self, s: &Arc<Session>, v: &Value) {
        let thread_id = &s.thread_id;
        let Some(goal) = s.state().goal.clone() else {
            // Not one of Bunshn's, so nothing would stop it.
            let mut store = lock(&self.0.store);
            let _ = store.arm_goal(thread_id, true);
            let _ = store.note(thread_id, crate::goal::FOREIGN.to_owned());
            drop(store);
            return self.stop(s);
        };
        let said = tool_result_text(&v["message"]["content"]);
        let said = said.trim_start_matches("Stop hook feedback:").trim();
        let reason = said
            .strip_prefix(&format!("[{}]:", goal.text))
            .unwrap_or(said)
            .trim();
        if !lock(&self.0.store).goal_next(thread_id, reason) {
            return self.stop(s);
        }
        self.goal_cost(s);
    }

    /// Ask what the goal's turn has cost so far, and stop it at the cap.
    fn goal_cost(&self, s: &Arc<Session>) {
        let (tx, answer) = oneshot::channel();
        let id = format!("{USAGE}{}", uuid::Uuid::new_v4());
        s.state().asks.insert(id.clone(), tx);
        s.send(json!({"type": "control_request", "request_id": id,
            "request": {"subtype": "get_usage"}}));
        let (this, s) = (self.clone(), s.clone());
        tokio::spawn(async move {
            let answer = tokio::time::timeout(ASK_TIMEOUT, answer).await;
            // Unknown: the cap Claude was started with still holds, and its tokens count as long
            // as no cost is known.
            let usd = match answer {
                Ok(Ok(r)) => r["response"]["session"]["total_cost_usd"].as_f64(),
                _ => None,
            };
            let usd = usd.unwrap_or(0.0);
            if s.state().goal.is_none() {
                return;
            }
            if !lock(&this.0.store).goal_cost(&s.thread_id, usd) {
                this.stop(&s);
            }
        });
    }

    /// End the turn of `s`, which works on a goal.
    fn stop(&self, s: &Session) {
        s.state().stopping = true;
        let (this, id) = (self.clone(), s.thread_id.clone());
        tokio::spawn(async move {
            if let Err(e) = this.interrupt(&id).await {
                eprintln!("claude: {}", e.message);
            }
        });
    }

    /// The goal's turn is about to end with this result: how the goal ended.
    fn goal_over(&self, s: &Session, st: &mut SessionState, v: &Value, ok: bool) {
        let Some(goal) = st.goal.take() else { return };
        let how = if v["subtype"] == "error_max_budget_usd" || st.at_rounds {
            GoalStatus::Capped
        } else if ok {
            let session = v["session_id"].as_str().unwrap_or_default();
            verdict(&self.0.home, session, &goal.text)
        } else {
            return;
        };
        lock(&self.0.store).goal_ends(&s.thread_id, how);
    }

    fn handle_line(&self, s: &Arc<Session>, v: &Value) {
        let thread_id = &s.thread_id;
        // Output of the model's own subagents is shown through their Task tool call only.
        let nested = v.get("parent_tool_use_id").is_some_and(|p| !p.is_null());
        if nested && v["type"] == "assistant" {
            let blocks = v["message"]["content"].as_array().into_iter().flatten();
            let mut tools = blocks.filter(|b| b["type"] == "tool_use");
            if tools.any(crate::lookup::block_is_web) {
                lock(&self.0.store).web_below(thread_id);
            }
        }
        if s.state().clearing.is_some()
            && matches!(
                v["type"].as_str(),
                Some("stream_event" | "assistant" | "user")
            )
        {
            return;
        }
        crate::helpers::claude_line(&self.0.store, thread_id, v);
        if v["type"] == "user"
            && let Some((id, last)) = timer(&v["tool_use_result"])
            && let Err(e) = lock(&self.0.store).set_timer(thread_id, id, last)
        {
            eprintln!("claude: failed to store its timer: {e}");
        }
        if !nested && matches!(v["type"].as_str(), Some("stream_event" | "assistant")) {
            let mut st = s.state();
            st.replying = true;
            if st.turn.is_none() {
                self.own_turn(s, st, "Claude goes on by itself.");
            }
        }
        if !nested
            && v["type"] == "system"
            && let Some(mode) = v["permissionMode"].as_str().and_then(mode_from)
        {
            // Claude goes into plan mode and out of it by itself, and may refuse Auto.
            let was = std::mem::replace(&mut s.state().mode, mode);
            if let Err(e) = lock(&self.0.store).mode_changed(thread_id, was, mode) {
                eprintln!("claude: failed to store its permission mode: {}", e.message);
            }
        }
        match v["type"].as_str() {
            Some("control_response") => {
                let r = &v["response"];
                let id = r["request_id"].as_str().unwrap_or_default();
                if let Some(tx) = s.state().asks.remove(id) {
                    let _ = tx.send(r.clone());
                }
            }
            Some("system") if v["key"] == "stop-hook-block-cap" => s.state().at_rounds = true,
            Some("system") if v["subtype"] == "compact_boundary" => {
                let left = v["compact_metadata"]["post_tokens"].as_u64();
                s.state().compacted = Some(left);
                self.emit(thread_id, None, vec![compacted(thread_id)]);
            }
            Some("system") if v["subtype"] == "background_tasks_changed" => {
                self.background_changed(s, v);
            }
            Some("system") if v["subtype"] == "task_notification" => self.task_ended(s, v),
            Some("rate_limit_event") => {
                let info = &v["rate_limit_info"];
                if info["status"] == "rejected" {
                    s.state().limit = Some(limit_of(&info["rateLimitType"], &info["resetsAt"]));
                }
            }
            // It waits for a limit to reset. The field that says so has no documented name.
            Some("system") if v["subtype"] == "api_retry" => {
                lock(&self.0.store).clocks.again(thread_id);
                let wait = v.as_object().into_iter().flat_map(|o| o.values());
                if let Some(w) = wait.into_iter().find(|w| w["resets_at"].is_number()) {
                    let (name, at) = limit_of(&w["rate_limit_type"], &w["resets_at"]);
                    let mut st = s.state();
                    if st.turn.is_some() && !std::mem::replace(&mut st.waits, true) {
                        drop(st);
                        let held = crate::resume::stopped(thread_id, name, at, true);
                        self.emit(thread_id, None, vec![held]);
                    }
                }
            }
            // What became of a prompt: ours, named by its turn, or one Claude gave itself.
            Some("command_lifecycle") => {
                let mut st = s.state();
                if v["wakeup_source"].is_string() {
                    st.woke = Some("A timer went off.".to_owned());
                }
                if st
                    .turn
                    .as_ref()
                    .is_some_and(|t| v["command_uuid"] == t.0.as_str())
                {
                    let was = std::mem::replace(&mut st.behind, v["state"] == "queued");
                    if was && !st.behind {
                        lock(&self.0.store).clocks.not_yet(thread_id);
                    }
                }
                if v["state"] != "queued"
                    && let Some(i) = st.steers.iter().position(|id| v["command_uuid"] == **id)
                {
                    st.steers.swap_remove(i);
                    // One that came during the last words of the reply has a reply of its own.
                    st.replying |= v["state"] == "started" && st.turn.is_some();
                }
            }
            Some("system") if v["subtype"] == "init" => {
                {
                    let mut st = s.state();
                    st.started = true;
                    st.replying = true;
                }
                if let Some(id) = v["session_id"].as_str()
                    && let Err(e) = lock(&self.0.store).set_session_id(thread_id, id, &s.cwd)
                {
                    eprintln!("claude: failed to store session id: {e}");
                }
            }
            Some("stream_event") if !nested => {
                let ev = &v["event"];
                match ev["type"].as_str() {
                    Some("message_start") => {
                        let mut st = s.state();
                        st.said.clear();
                        if let Some(id) = ev["message"]["id"].as_str() {
                            st.stream_message = id.to_owned();
                        }
                        // The model answers again.
                        st.limit = None;
                        lock(&self.0.store).clocks.again(thread_id);
                        if std::mem::take(&mut st.waits) {
                            drop(st);
                            let over = Event::LimitStopChanged {
                                thread_id: thread_id.clone(),
                                stop: None,
                            };
                            self.emit(thread_id, None, vec![over]);
                        }
                    }
                    // One model call of the goal's round.
                    Some("message_delta") if s.state().goal.is_some() => {
                        let n = |k: &str| ev["usage"][k].as_u64().unwrap_or(0);
                        let used = n("input_tokens")
                            + n("cache_creation_input_tokens")
                            + n("cache_read_input_tokens")
                            + n("output_tokens");
                        lock(&self.0.store).goal_progress(thread_id, used, false);
                    }
                    // An empty delta still opens the "Thinking…" row when the summary is omitted.
                    Some("content_block_stop") => lock(&self.0.store).clocks.thought(thread_id),
                    Some("content_block_start")
                        if ev["content_block"]["type"] == "redacted_thinking" =>
                    {
                        lock(&self.0.store).clocks.thinks(thread_id);
                    }
                    Some("content_block_start") if ev["content_block"]["type"] == "thinking" => {
                        let message_id = v["api_message_id"]
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| s.state().stream_message.clone());
                        let store = lock(&self.0.store);
                        store.clocks.thinks(thread_id);
                        store.ephemeral(EphemeralEvent::ReasoningDelta {
                            thread_id: thread_id.clone(),
                            message_id,
                            text: String::new(),
                        });
                    }
                    // Text, or a tool call, whose input can take long to write.
                    Some("content_block_start") => {
                        lock(&self.0.store).clocks.answers(thread_id);
                    }
                    Some("content_block_delta") => {
                        let d = &ev["delta"];
                        let thinking = d["type"] == "thinking_delta";
                        let text = if thinking {
                            d["thinking"].as_str()
                        } else if d["type"] == "text_delta" {
                            d["text"].as_str()
                        } else {
                            None
                        };
                        let Some(text) = text.filter(|t| !t.is_empty()) else {
                            return;
                        };
                        let message_id = v["api_message_id"]
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| s.state().stream_message.clone());
                        if !thinking {
                            s.state().said.push_str(text);
                        }
                        let (thread_id, text) = (thread_id.clone(), text.to_owned());
                        lock(&self.0.store).ephemeral(if thinking {
                            EphemeralEvent::ReasoningDelta {
                                thread_id,
                                message_id,
                                text,
                            }
                        } else {
                            EphemeralEvent::TextDelta {
                                thread_id,
                                message_id,
                                text,
                            }
                        });
                    }
                    _ => {}
                }
            }
            // Not the model's words but Claude's, for a limit that the thread's card tells of.
            Some("assistant") if v["error"].is_string() && s.state().limit.is_some() => {}
            // "Goal set: …": the prompt says so.
            Some("assistant")
                if v["message"]["model"] == "<synthetic>"
                    && s.state().goal.is_some()
                    && tool_result_text(&v["message"]["content"]).starts_with("Goal set:") => {}
            Some("user") if !nested && v["goal_not_met"] == true => self.round_over(s, v),
            Some("assistant") if !nested => {
                let message_id = v["message"]["id"].as_str().map(str::to_owned);
                let mut events = Vec::new();
                for block in v["message"]["content"].as_array().into_iter().flatten() {
                    match block["type"].as_str() {
                        Some("text") => {
                            s.state().said.clear();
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
                        Some("tool_use") => {
                            let call_id = block["id"].as_str().unwrap_or_default().to_owned();
                            s.state().tool_calls.insert(call_id);
                            if s.state().goal.is_some() {
                                lock(&self.0.store).goal_progress(thread_id, 0, true);
                            }
                            events.push(Event::ToolCallStarted {
                                thread_id: thread_id.clone(),
                                call_id: block["id"].as_str().unwrap_or_default().to_owned(),
                                name: block["name"].as_str().unwrap_or_default().to_owned(),
                                input_summary: summarize(
                                    block["name"].as_str().unwrap_or_default(),
                                    &block["input"],
                                ),
                                input_json: input_json(&block["input"]),
                            });
                            // The tool row stays, as for ACP agents; the plan card shows the list.
                            if block["name"] == "TodoWrite" {
                                events.push(Event::PlanUpdated {
                                    thread_id: thread_id.clone(),
                                    entries: todo_plan(&block["input"]),
                                });
                            }
                        }
                        _ => {}
                    }
                }
                if !events.is_empty() {
                    // Should it not have been streamed. An error is not the model's words.
                    if !v["error"].is_string() && v["message"]["model"] != "<synthetic>" {
                        lock(&self.0.store).clocks.answers(thread_id);
                    }
                    self.emit(thread_id, None, events);
                }
            }
            Some("user") if !nested => {
                let result = &v["tool_use_result"];
                // The call started an agent, or `SendMessage` woke one, that works on by itself.
                let agent =
                    result["status"] == "async_launched" || result["resumedAgentId"].is_string();
                let mut events = Vec::new();
                for block in v["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] == "tool_result" {
                        let call_id = block["tool_use_id"].as_str().unwrap_or_default().to_owned();
                        s.state().tool_calls.remove(&call_id);
                        if agent {
                            s.state().agent_calls.insert(call_id);
                            continue;
                        }
                        events.push(Event::ToolCallFinished {
                            thread_id: thread_id.clone(),
                            call_id,
                            ok: !block["is_error"].as_bool().unwrap_or(false),
                            output_excerpt: tool_result_text(&block["content"]),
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
                    lock(&self.0.approvals).remove(&id);
                    let status = st.status();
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
            // Too late once the next turn began.
            Some("prompt_suggestion") if s.state().turn.is_none() => {
                let text = v["suggestion"].as_str().unwrap_or_default();
                lock(&self.0.store).suggest(thread_id, text);
            }
            _ => {}
        }
    }

    fn handle_control_request(&self, s: &Arc<Session>, v: &Value) {
        let request_id = v["request_id"].as_str().unwrap_or_default().to_owned();
        let req = &v["request"];
        if req["subtype"] == "hook_callback" && req["callback_id"] == FOLDER_HOOK {
            let told = &req["input"];
            if let (Some(call), Some(cwd)) = (told["tool_use_id"].as_str(), told["cwd"].as_str()) {
                let mut st = s.state();
                // Those of calls that never asked.
                if st.folders.len() >= FOLDERS_MAX {
                    st.folders.clear();
                }
                let said = (told["tool_input"].clone(), cwd.to_owned());
                st.folders.insert(call.to_owned(), said);
            }
            s.send(json!({"type": "control_response", "response": {
                "subtype": "success", "request_id": request_id, "response": {}}}));
            return;
        }
        if req["subtype"] != "can_use_tool" {
            s.send(json!({"type": "control_response", "response": {
                "subtype": "error", "request_id": request_id,
                "error": "unsupported control request"}}));
            return;
        }
        let tool_name = req["tool_name"].as_str().unwrap_or_default().to_owned();
        let input = req["input"].clone();
        let always = lock(&self.0.threads)
            .get(&s.thread_id)
            .zip(always_key(&tool_name, &input))
            .is_some_and(|(t, key)| t.always.contains(&key));
        // A question always waits for the user, even if its tool was once allowed for good.
        let shared = lock(&self.0.store).shared_servers();
        let own = crate::mcp::own_call(&tool_name, &shared);
        let free = own.is_some_and(crate::mcp::is_free_tool);
        let folder = req["tool_use_id"]
            .as_str()
            .and_then(|call| s.state().folders.remove(call));
        // Bunshn's own tools start threads and the like: not for good.
        let call = match own {
            Some(_) => None,
            None => as_call(&tool_name, &input, folder),
        };
        let listed = lock(&self.0.store).allows(&s.thread_id, call.as_ref());
        if (always || free || listed) && tool_name != ASK_USER {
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
        lock(&self.0.approvals).insert(approval_id.clone(), s.thread_id.clone());
        let questions = if tool_name == ASK_USER {
            parse_questions(&input)
        } else {
            Vec::new()
        };
        let mut card = self.with_skill(s, &tool_name, &input);
        if call.is_some() {
            lock(&self.0.store).offer(&s.thread_id, &approval_id, call, &mut card);
        }
        let mut events = vec![Event::ApprovalRequested {
            thread_id: s.thread_id.clone(),
            approval_id: approval_id.clone(),
            input_summary: summarize(&tool_name, &input),
            input_json: approval_json(&card),
            tool_name,
            call_id: req["tool_use_id"].as_str().map(str::to_owned),
        }];
        if !questions.is_empty() {
            events.push(Event::QuestionAsked {
                thread_id: s.thread_id.clone(),
                approval_id,
                questions,
            });
        }
        self.emit(&s.thread_id, Some(ThreadStatus::NeedsYou), events);
    }

    /// The input of a call that waits for the user, for the card: of a skill that Claude starts by
    /// itself also what that allows itself.
    fn with_skill(&self, s: &Session, tool_name: &str, input: &Value) -> Value {
        let mut card = input.clone();
        crate::allowed::clean(&mut card);
        if let ("Skill", Some(name)) = (tool_name, input["skill"].as_str()) {
            let places = self.skill_places(&s.cwd, s.folders.clone());
            let found = skill_check::look(name.trim_start_matches('/'), &places, Listed::No);
            let (more, _) = crate::skill_ask::describe(&found);
            if let (Some(card), Value::Object(more)) = (card.as_object_mut(), more) {
                card.extend(more);
            }
        }
        if tool_name != ASK_USER
            && let (Some(card), Some(covers)) = (card.as_object_mut(), covers(tool_name, input))
        {
            card.insert("always_allow".to_owned(), json!(covers));
        }
        card
    }

    /// Answer an `AskUserQuestion` approval: allow it with the answers in its input.
    pub fn answer_question(
        &self,
        approval_id: &ApprovalId,
        answers: Vec<Vec<String>>,
    ) -> Result<(), ProtoError> {
        self.resolve(
            approval_id,
            ApprovalDecision::AllowOnce,
            None,
            Some(answers),
        )
    }

    fn resolve(
        &self,
        approval_id: &ApprovalId,
        decision: ApprovalDecision,
        message: Option<String>,
        answers: Option<Vec<Vec<String>>>,
    ) -> Result<(), ProtoError> {
        let thread_id = lock(&self.0.approvals)
            .get(approval_id)
            .cloned()
            .ok_or_else(|| bad("no such pending approval"))?;
        let session = lock(&self.0.threads)
            .get(&thread_id)
            .and_then(|t| t.session.clone());
        let is_question = session.as_ref().is_some_and(|s| {
            s.state()
                .pending
                .get(approval_id)
                .is_some_and(|p| p.tool_name == ASK_USER)
        });
        if answers.is_some() && !is_question {
            return Err(bad("this approval is not a question"));
        }
        lock(&self.0.approvals).remove(approval_id);
        let session = session.ok_or_else(|| bad("approval is no longer pending"))?;
        let (pending, status) = {
            let mut st = session.state();
            let p = st
                .pending
                .remove(approval_id)
                .ok_or_else(|| bad("approval is no longer pending"))?;
            (p, st.status())
        };
        let offered = lock(&self.0.store).lasting(approval_id);
        let decision = match (decision, always_key(&pending.tool_name, &pending.input)) {
            // It is on the list.
            (ApprovalDecision::AllowAlways, _) if offered => decision,
            (ApprovalDecision::AllowAlways, Some(key)) => {
                let mode = lock(&self.0.store).ctx(&thread_id)?.thread.permission_mode;
                let mut threads = lock(&self.0.threads);
                let thread = threads.entry(thread_id.clone()).or_default();
                thread.in_mode(mode);
                thread.always.insert(key);
                decision
            }
            (ApprovalDecision::AllowAlways, None) => ApprovalDecision::AllowOnce,
            _ => decision,
        };
        session.send(match (decision, answers) {
            (_, Some(answers)) => {
                allow_response(&pending.request_id, &with_answers(&pending.input, &answers))
            }
            (ApprovalDecision::AllowOnce | ApprovalDecision::AllowAlways, None) => {
                allow_response(&pending.request_id, &pending.input)
            }
            (ApprovalDecision::Deny, None) => json!({"type": "control_response", "response": {
                "subtype": "success", "request_id": pending.request_id,
                "response": {"behavior": "deny",
                             "message": message.as_deref().unwrap_or("User denied")}}}),
        });
        lock(&self.0.store).emit_answer(
            &thread_id,
            status,
            vec![Event::ApprovalResolved {
                approval_id: approval_id.clone(),
                decision,
                thread_id: thread_id.clone(),
            }],
        );
        self.make_way(&thread_id);
        Ok(())
    }

    fn handle_result(&self, s: &Arc<Session>, v: &Value) {
        let mut st = s.state();
        // A failed resume can also come as an error result: end the process and let `on_exit`
        // start a new session, as for the stderr message.
        let missing = v["is_error"] == true && v.to_string().contains("No conversation found");
        if s.resumed && !st.started && !st.interrupting && st.turn.is_some() && missing {
            st.resume_missing = true;
            drop(st);
            s.kill();
            return;
        }
        if let Some(prompt) = st.clearing.take() {
            if let Err(e) = lock(&self.0.store).arm_goal(&s.thread_id, false) {
                eprintln!("claude: {}", e.message);
            }
            st.cost_base = v["total_cost_usd"].as_f64().unwrap_or(st.cost_base);
            if st.interrupting {
                return self.end_turn(s, st, Some("interrupted".to_owned()));
            }
            lock(&self.0.store).clocks.handed(&s.thread_id);
            s.send(prompt);
            return;
        }
        // The reply to a prompt behind this one is still to come.
        st.replying = st.behind;
        st.woke = None;
        if st.turn.is_none() {
            return;
        }
        let compact = st.prompt.as_deref().is_some_and(is_compact);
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
        // Of a turn that compacts, that call read what is gone now.
        let context_used = if compact {
            st.compacted.flatten()
        } else {
            context_used
        };
        let context_window = v["modelUsage"]
            .as_object()
            .and_then(|m| m.values().filter_map(|x| x["contextWindow"].as_u64()).max());
        if usage.is_object() {
            let mut sum = Usage {
                input_tokens: n("input_tokens")
                    + n("cache_creation_input_tokens")
                    + n("cache_read_input_tokens"),
                output_tokens: n("output_tokens"),
                cost_usd: cost,
                context_used,
                context_window,
            };
            // Claude replies once more when its background agents are done.
            if let Some(before) = &st.usage {
                sum.input_tokens += before.input_tokens;
                sum.output_tokens += before.output_tokens;
                sum.cost_usd += before.cost_usd;
            }
            st.usage = Some(sum);
        }
        if st.behind {
            return;
        }
        // Claude calls it a success too when a goal's round is interrupted.
        let ok = v["subtype"] == "success"
            && !v["is_error"].as_bool().unwrap_or(false)
            && !(st.goal.is_some() && st.interrupting);
        // Why it did not compact, such as too little to sum up, stands in the result alone.
        if ok
            && compact
            && st.compacted.is_none()
            && let Some(why) = v["result"].as_str().filter(|r| !r.is_empty())
        {
            self.emit(&s.thread_id, None, vec![note(&s.thread_id, why)]);
        }
        // Claude reads what it was sent during this reply next, and replies to that. Should it
        // ever not, the turn still ends.
        if ok && !st.steers.is_empty() {
            st.replying = true;
            let (this, s, turn) = (self.clone(), s.clone(), st.turn.clone());
            let unread = st.steers.clone();
            let grace = lock(&self.0.store).stop_grace;
            tokio::spawn(async move {
                tokio::time::sleep(grace).await;
                let mut st = s.state();
                // Only if none of those was read: else Claude went on, and a later reply ends it.
                let ignored = unread.iter().all(|id| st.steers.contains(id));
                if st.turn == turn && ignored && !st.interrupting {
                    st.steers.clear();
                    st.replying = false;
                    this.end_turn(&s, st, None);
                }
            });
            return;
        }
        self.goal_over(s, &mut st, v, ok);
        // The turn goes on with its agents, unless a prompt waits for it to end.
        if ok && st.agents && !(st.only_waits() && lock(&self.0.store).has_queued(&s.thread_id)) {
            return;
        }
        let error = if ok {
            None
        } else if st.interrupting {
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
        let capped = v["subtype"] == "error_max_budget_usd";
        let error = error.filter(|_| !(s.goal && (capped || st.stopping)));
        // Claude still holds the goal, and would go on with one that is not met by itself. What
        // ran before the goal was named as it began; what it started since is named in the chat.
        let ends = s.goal && {
            let mut store = lock(&self.0.store);
            let armed = store.goal_armed(&s.thread_id);
            if armed {
                store.goal_takes(&s.thread_id, st.background.clone());
            }
            armed
        };
        self.end_turn(s, st, error);
        if ends {
            s.kill();
        }
    }

    /// A goal goes on by itself: there is nothing to suggest.
    fn wants_suggestions(&self, ctx: &ThreadCtx) -> bool {
        ctx.goal.is_none() && lock(&self.0.store).wants_suggestion(&ctx.thread)
    }

    /// Start a process for `ctx` and send it the turn.
    fn start(&self, ctx: &ThreadCtx, turn_id: TurnId, text: String) {
        // Held until the turn is open, or `end_open` could miss this one or end it too early.
        let (mut threads, open) = self.threads_and_open(ctx);
        match self.spawn(ctx, open) {
            Ok(s) => {
                let t = threads.entry(ctx.thread.id.clone()).or_default();
                let before = t.session.replace(s.clone());
                // One that was started meanwhile to ask for its tools.
                if let Some(before) = before {
                    before.kill();
                }
                begin(&self.0.store, &s, ctx, turn_id, text);
            }
            Err(e) => {
                // The next prompt carries it.
                if let Some(note) = &ctx.rewind_note {
                    lock(&self.0.store).keep_rewind_note(&ctx.thread.id, Some(note));
                }
                fail_turn(
                    &self.0.store,
                    &ctx.thread.id,
                    turn_id,
                    format!("failed to start claude: {e}"),
                )
            }
        }
    }
}

/// `permissionMode` in Claude's `system` messages.
fn mode_from(word: &str) -> Option<PermissionMode> {
    Some(match word {
        "default" | "manual" => PermissionMode::Default,
        "acceptEdits" => PermissionMode::AcceptEdits,
        "plan" => PermissionMode::Plan,
        "auto" => PermissionMode::Auto,
        "bypassPermissions" => PermissionMode::BypassPermissions,
        _ => return None,
    })
}

/// Claude's own tools for a thread with these limits (`Thread.tools`); `None` is all of them.
fn built_in(limits: Option<&[String]>) -> Option<String> {
    limits?;
    let mut tools =
        "Read,Glob,Grep,Task,TodoWrite,AskUserQuestion,EnterPlanMode,ExitPlanMode,ToolSearch"
            .to_owned();
    for (what, more) in [
        ("edit", ",Edit,Write,NotebookEdit"),
        // A skill may run commands while it loads.
        ("shell", ",Bash,PowerShell,Monitor,TaskStop,Skill"),
        ("web", ",WebFetch,WebSearch"),
    ] {
        if crate::limits::permits(limits, what) {
            tools += more;
        }
    }
    Some(tools)
}

impl ClaudeAdapter {
    /// The user picked another permission mode: a running Claude takes it at once. Bypass needs a
    /// new process, which the next turn starts.
    pub fn set_mode(&self, ctx: &ThreadCtx) {
        let mode = ctx.thread.permission_mode;
        if let Some(t) = lock(&self.0.threads).get_mut(&ctx.thread.id) {
            t.in_mode(mode);
        }
        let word = match mode {
            PermissionMode::Default => "default",
            PermissionMode::AcceptEdits => "acceptEdits",
            PermissionMode::Plan => "plan",
            PermissionMode::Auto => "auto",
            PermissionMode::BypassPermissions => return,
        };
        let session = lock(&self.0.threads)
            .get(&ctx.thread.id)
            .and_then(|t| t.session.clone());
        let Some(s) = session else { return };
        let id = format!("bunshn-mode-{}", uuid::Uuid::new_v4());
        let (tx, rx) = oneshot::channel();
        let was = {
            let mut st = s.state();
            if st.mode == mode {
                return;
            }
            st.asks.insert(id.clone(), tx);
            std::mem::replace(&mut st.mode, mode)
        };
        s.send(json!({"type": "control_request", "request_id": id,
            "request": {"subtype": "set_permission_mode", "mode": word}}));
        tokio::spawn(async move {
            let answer = tokio::time::timeout(ASK_TIMEOUT, rx).await;
            if !matches!(answer, Ok(Ok(r)) if r["subtype"] == "success") {
                // The next turn then starts a new process in the mode the user wants.
                let mut st = s.state();
                st.asks.remove(&id);
                if st.mode == mode {
                    st.mode = was;
                }
            }
        });
    }
}

/// How long past its time a wakeup still counts: its reply may be a moment in coming.
pub(crate) const WAKEUP_LATE: i64 = 60_000;

/// The timers of the running Claude processes, which a restart ends.
#[derive(Default)]
pub struct Timers {
    /// Threads with a `ScheduleWakeup` to come. It does not come back with the conversation.
    pub wakeups: Vec<ThreadId>,
    /// Threads with `CronCreate` timers. Those come back at the thread's next prompt.
    pub crons: Vec<ThreadId>,
}

impl ClaudeAdapter {
    pub fn timers(&self) -> Timers {
        let threads = lock(&self.0.threads);
        let running = threads.iter().filter(|(_, t)| t.session.is_some());
        let store = lock(&self.0.store);
        let now = now_ms();
        let mut timers = Timers::default();
        for (id, _) in running {
            let set = store.timers(id);
            let (wakeups, crons): (Vec<_>, Vec<_>) = set.iter().partition(|t| t.0 == "wakeup");
            if wakeups.iter().any(|t| t.1 + WAKEUP_LATE > now) {
                timers.wakeups.push(id.clone());
            }
            if crons.iter().any(|t| t.1 > now) {
                timers.crons.push(id.clone());
            }
        }
        timers
    }
}

impl ProviderAdapter for ClaudeAdapter {
    async fn send_turn(&self, ctx: ThreadCtx, turn_id: TurnId, text: String) {
        let thread_id = ctx.thread.id.clone();
        let text = match ctx.goal {
            Some(_) => text,
            None => crate::handoff::carry(&self.0.store, &ctx, &turn_id, text).await,
        };
        let memory = crate::notes::has_memory(&lock(&self.0.store), &ctx.thread);
        let open = self.may_open(&ctx);
        let extra = lock(&self.0.store).extra_on(&thread_id);
        // Reuse the live process unless its start-up options are stale. `end_unused` leaves it
        // alone: the thread is marked working by now.
        let existing = lock(&self.0.threads)
            .entry(thread_id.clone())
            .or_default()
            .session
            .clone();
        match existing {
            Some(s)
                if s.model == ctx.thread.model
                    && s.state().mode == ctx.thread.permission_mode
                    && s.effort == ctx.thread.effort
                    && s.extra == extra
                    && s.agent == ctx.thread.agent
                    && s.folders == ctx.extra_folders()
                    // A new process would end what runs in the background: the switch can wait.
                    && (s.memory == memory || self.works_on(&thread_id, &s))
                    && s.cwd == ctx.cwd
                    // Not worth what it runs in the background, which would end with it.
                    && (s.suggests == self.wants_suggestions(&ctx)
                        || !s.state().background.is_empty())
                    // To load more can wait for that too, to load less cannot.
                    && (s.open == open || (open && self.works_on(&thread_id, &s)))
                    && !s.goal
                    && ctx.goal.is_none() =>
            {
                let threads = lock(&self.0.threads);
                let now = threads.get(&thread_id).and_then(|t| t.session.as_ref());
                if now.is_some_and(|now| now.generation == s.generation) {
                    return begin(&self.0.store, &s, &ctx, turn_id, text);
                }
                // It ended meanwhile.
                drop(threads);
                self.start(&ctx, turn_id, text);
            }
            stale => {
                if let Some(s) = stale {
                    s.kill();
                    lock(&self.0.threads)
                        .entry(thread_id.clone())
                        .or_default()
                        .session = None;
                }
                self.start(&ctx, turn_id, text);
            }
        }
    }

    async fn steer(&self, ctx: &ThreadCtx, text: &str) -> bool {
        let session = lock(&self.0.threads)
            .get(&ctx.thread.id)
            .and_then(|t| t.session.clone());
        let Some(s) = session else { return false };
        let id = uuid::Uuid::new_v4().to_string();
        let message = user_message(ctx, &id, text);
        let mut st = s.state();
        let compact = st.prompt.as_deref().is_some_and(is_compact);
        // Before the session is up, a failed resume would lose it.
        if st.turn.is_none() || !st.started || !st.replying || st.interrupting || compact {
            return false;
        }
        st.steers.push(id);
        s.send(message);
        true
    }

    async fn interrupt(&self, thread_id: &ThreadId) -> Result<(), ProtoError> {
        let session = {
            let mut threads = lock(&self.0.threads);
            let t = threads.get_mut(thread_id);
            t.and_then(|t| {
                t.again = t.again.map(|_| true);
                t.session.clone()
            })
        };
        let Some(session) = session else {
            return Ok(());
        };
        let mut st = session.state();
        if st.turn.is_none() {
            return Ok(());
        }
        st.interrupting = true;
        let turn = st.turn.clone();
        // Else Claude goes on with it once it has stopped.
        for id in std::mem::take(&mut st.steers) {
            session.send(json!({
                "type": "control_request",
                "request_id": format!("bunshn-cancel-{id}"),
                "request": {"subtype": "cancel_async_message", "message_uuid": id}
            }));
        }
        drop(st);
        session.send(json!({
            "type": "control_request",
            "request_id": format!("bunshn-interrupt-{}", uuid::Uuid::new_v4()),
            "request": {"subtype": "interrupt"}
        }));
        // A process that ignores the interrupt is killed; `on_exit` ends the turn as interrupted.
        let grace = lock(&self.0.store).stop_grace;
        tokio::spawn(async move {
            tokio::time::sleep(grace).await;
            let st = session.state();
            if st.interrupting && st.turn == turn {
                drop(st);
                session.kill();
            }
        });
        Ok(())
    }

    async fn answer_approval(
        &self,
        approval_id: &ApprovalId,
        decision: ApprovalDecision,
        message: Option<String>,
    ) -> Result<Option<(ThreadId, String)>, ProtoError> {
        self.resolve(approval_id, decision, message, None)?;
        Ok(None)
    }

    fn has_approval(&self, approval_id: &ApprovalId) -> bool {
        lock(&self.0.approvals).contains_key(approval_id)
    }

    /// `--resume` finds a session from any folder, so there is nothing to do before the next turn.
    async fn move_session(&self, _ctx: &ThreadCtx) -> anyhow::Result<()> {
        Ok(())
    }

    async fn end_session(&self, thread_id: &ThreadId) -> Option<crate::job::Ending> {
        let session = lock(&self.0.threads)
            .get_mut(thread_id)
            .and_then(|t| t.session.take());
        session.map(|s| {
            let ending = s.tree.ending();
            s.kill();
            ending
        })
    }

    fn left_at_work(&self) -> Vec<Left> {
        let threads = lock(&self.0.threads);
        let sessions = threads
            .iter()
            .filter_map(|(id, t)| Some((id, t.session.as_ref()?)));
        let mut left = Vec::new();
        for (id, s) in sessions {
            // Agents keep the turn open: such a thread is named as working already.
            let background = {
                let st = s.state();
                if st.agents && st.turn.is_some() {
                    Vec::new()
                } else {
                    st.background.clone()
                }
            };
            if background.is_empty() {
                left.extend(still_running(&self.0.store, id, &s.tree));
            }
            left.extend(background.into_iter().map(|what| Left {
                thread: Some(id.clone()),
                what,
            }));
        }
        left
    }

    async fn end_unused(&self, before: Before<'_>) {
        for (id, t) in lock(&self.0.threads).iter_mut() {
            let before = before(Some(id));
            let quiet = |s: &Session| {
                let st = s.state();
                // Something woke it and its reply is yet to come: it gets as long as a timer.
                let owes = st.woke.is_some() && st.heard > now_ms() - WAKEUP_LATE;
                st.heard <= before && st.background.is_empty() && !owes
            };
            if let Some(s) = &t.session
                && quiet(s)
                && unused(&self.0.store, id, &s.tree, before)
            {
                s.kill();
                t.session = None;
            }
        }
    }

    async fn idle(&self) -> Vec<(ThreadId, i64)> {
        let threads = lock(&self.0.threads);
        let idle = threads.iter().filter_map(|(id, t)| {
            let s = t.session.as_ref()?;
            if !s.state().background.is_empty() {
                return None;
            }
            Some((id.clone(), idle_since(&self.0.store, id, &s.tree)?))
        });
        idle.collect()
    }

    async fn shutdown(&self) {
        let sessions: Vec<_> = lock(&self.0.threads)
            .values_mut()
            .filter_map(|t| t.session.take())
            .collect();
        for s in sessions {
            s.kill();
        }
    }
}

/// Make `text` the session's current turn and send it. Claude names it by the turn's id when it
/// says what became of it (`command_lifecycle`).
fn begin(store: &Mutex<Store>, s: &Session, ctx: &ThreadCtx, turn_id: TurnId, text: String) {
    let mut message = user_message(ctx, &turn_id.0, &text);
    let armed = {
        let store = lock(store);
        let id = &ctx.thread.id;
        match ctx.goal {
            // Before Claude has it. A new one takes the place of an old one.
            Some(_) => {
                if let Err(e) = store.arm_goal(id, true) {
                    eprintln!("claude: {}", e.message);
                }
                false
            }
            None => store.goal_armed(id),
        }
    };
    {
        let mut st = s.state();
        st.open(turn_id);
        st.replying = true;
        st.prompt = Some(text);
        st.asked = ctx.asked.clone();
        st.goal = ctx.goal.clone();
        if armed {
            // Free, and answered at once. The prompt follows on its result.
            let clear = user_message(ctx, &uuid::Uuid::new_v4().to_string(), "/goal clear");
            st.clearing = Some(std::mem::replace(&mut message, clear));
        }
    }
    if !armed {
        lock(store).clocks.handed(&ctx.thread.id);
    }
    s.send(message);
}

/// How Claude's check judged `goal` last: only its session file says it. A small wait, since the
/// file is written while the result is on its way.
fn verdict(home: &std::path::Path, session: &str, goal: &str) -> GoalStatus {
    // The name comes from the harness and becomes a path.
    if uuid::Uuid::parse_str(session).is_err() {
        return GoalStatus::Ended;
    }
    let name = format!("{session}.jsonl");
    let dirs = std::fs::read_dir(home.join("projects"));
    let file = dirs
        .into_iter()
        .flatten()
        .flatten()
        .map(|d| d.path().join(&name))
        .find(|f| f.is_file());
    let Some(file) = file else {
        return GoalStatus::Ended;
    };
    for _ in 0..5 {
        if let Some(how) = tail(&file).and_then(|t| judged(&t, goal)) {
            return how;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    GoalStatus::Ended
}

/// The end of a file that can be very long.
fn tail(file: &std::path::Path) -> Option<String> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    const END: u64 = 512 * 1024;
    let mut f = std::fs::File::open(file).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(END))).ok()?;
    let mut bytes = Vec::new();
    f.take(END).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The last `goal_status` about `goal` in a session file, if it says that the goal is over.
fn judged(lines: &str, goal: &str) -> Option<GoalStatus> {
    let status = |l: &str| {
        let v: Value = serde_json::from_str(l).ok()?;
        let a = &v["attachment"];
        (a["type"] == "goal_status" && a["condition"] == goal).then(|| a.clone())
    };
    let mut last = lines.lines().rev().filter(|l| l.contains("goal_status"));
    let last = last.find_map(status)?;
    match (&last["met"], &last["failed"]) {
        (Value::Bool(true), _) => Some(GoalStatus::Met),
        (_, Value::Bool(true)) => Some(GoalStatus::Unmet),
        _ => None,
    }
}

/// `text` as Claude reads it from its input, named `uuid`.
fn user_message(ctx: &ThreadCtx, uuid: &str, text: &str) -> Value {
    // Attached images go along as image blocks. A slash command only works as plain text.
    let images = match text.starts_with('/') {
        true => Vec::new(),
        false => crate::attachments::images(&ctx.attachments, &ctx.asked),
    };
    let content = if images.is_empty() {
        json!(text)
    } else {
        let image = |i: &crate::attachments::Image| {
            json!({"type": "image", "source": {"type": "base64", "media_type": i.mime,
                "data": crate::http::base64(&i.bytes)}})
        };
        let mut blocks: Vec<Value> = images.iter().map(image).collect();
        blocks.push(json!({"type": "text", "text": text}));
        json!(blocks)
    };
    json!({"type": "user", "uuid": uuid, "message": {"role": "user", "content": content}})
}

/// The permission rule that lets Claude read what lies in `dir`, without asking and without
/// leave to write there. Claude writes a path as `//c/Users/…` on Windows and `//home/…` else.
fn read_rule(dir: &str) -> String {
    let dir = dir.replace('\\', "/");
    let dir = match dir.split_once(":/") {
        Some((drive, rest)) => format!("{}/{rest}", drive.to_ascii_lowercase()),
        None => dir.trim_start_matches('/').to_owned(),
    };
    format!("Read(//{dir}/**)")
}

/// Our hook that says where a command runs.
const FOLDER_HOOK: &str = "bunshn-folder";
const FOLDERS_MAX: usize = 256;

/// A call that can be on the list of what is allowed: a command, if Claude said in which `folder`
/// this very input runs, or a tool of a tool server.
fn as_call(tool: &str, input: &Value, folder: Option<(Value, String)>) -> Option<Call> {
    const WHO: &str = "Claude Code";
    if let "Bash" | "PowerShell" = tool {
        let (_, cwd) = folder.filter(|(said, _)| said == input)?;
        let rest = without(input, &["command", "description", "timeout"]);
        return Call::command(
            WHO,
            tool,
            input["command"].as_str()?,
            &rest,
            Path::new(&cwd),
        );
    }
    let (server, name) = tool.strip_prefix("mcp__")?.split_once("__")?;
    Call::tool(WHO, server, name, None, false)
}

/// What "allow always" remembers where the list of what is allowed cannot: the tool, and of one that runs commands (Bash, PowerShell) the
/// whole call, so one approved command does not approve every later one. Another description or
/// time limit does not make it another command. `None`: a skill or a plan is allowed once only, since
/// a yes to one says nothing about the next.
fn always_key(tool_name: &str, input: &Value) -> Option<String> {
    if ["Skill", "ExitPlanMode"].contains(&tool_name) {
        return None;
    }
    let mut call = input.clone();
    let Some(args) = call.as_object_mut().filter(|a| a.contains_key("command")) else {
        return Some(tool_name.to_owned());
    };
    args.retain(|name, _| name != "description" && name != "timeout");
    Some(format!("{tool_name}\0{call}"))
}

/// What a yes for always covers, for the card.
fn covers(tool_name: &str, input: &Value) -> Option<String> {
    let what = match always_key(tool_name, input)?.contains('\0') {
        true => "Exactly this command".to_owned(),
        false => format!("Every later {tool_name}, whatever it is for"),
    };
    Some(format!(
        "{what}, in this thread, until its permission mode changes or the server restarts"
    ))
}

/// The answer to `mcp_status`: `{mcpServers: [{name, status, error?, tools?: [..]}]}`.
fn parse_tool_servers(v: &Value) -> Vec<ToolServer> {
    let list = v["mcpServers"].as_array().into_iter().flatten();
    list.map(|s| ToolServer {
        name: s["name"].as_str().unwrap_or_default().to_owned(),
        state: tool_state(s["status"].as_str().unwrap_or_default()),
        tools: s["tools"].as_array().map(|t| t.len() as u32),
        error: s["error"].as_str().map(str::to_owned),
    })
    .collect()
}

/// Begins the id of our `get_usage` requests.
const USAGE: &str = "bunshn-usage-";

fn is_usage(v: &Value) -> bool {
    let id = v["response"]["request_id"].as_str();
    v["type"] == "control_response" && id.is_some_and(|id| id.starts_with(USAGE))
}

fn allow_response(request_id: &str, input: &Value) -> Value {
    json!({"type": "control_response", "response": {
        "subtype": "success", "request_id": request_id,
        "response": {"behavior": "allow", "updatedInput": input}}})
}

/// Claude's tool for asking the user questions; its approval carries the answers back.
const ASK_USER: &str = "AskUserQuestion";

/// `AskUserQuestion` input `{questions: [{question, header, options: [{label, description}],
/// multiSelect}]}`. The CLI always offers its own "Other", so free text is allowed.
fn parse_questions(input: &Value) -> Vec<Question> {
    let s = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    input["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|q| Question {
            header: s(&q["header"]),
            question: s(&q["question"]),
            options: q["options"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|o| QuestionOption {
                    label: s(&o["label"]),
                    description: s(&o["description"]),
                })
                .collect(),
            multi_select: q["multiSelect"].as_bool().unwrap_or(false),
            allow_other: true,
        })
        .collect()
}

/// The `AskUserQuestion` input with the user's `answers` (question text -> answer, several
/// picks joined by ", "), as the Agent SDK returns them in `updatedInput`. Unanswered
/// questions are left out.
fn with_answers(input: &Value, answers: &[Vec<String>]) -> Value {
    let mut map = serde_json::Map::new();
    let questions = input["questions"].as_array().map_or(&[][..], Vec::as_slice);
    for (q, a) in questions.iter().zip(answers) {
        if let (Some(text), false) = (q["question"].as_str(), a.is_empty()) {
            map.insert(text.to_owned(), a.join(", ").into());
        }
    }
    let mut out = input.clone();
    out["answers"] = Value::Object(map);
    out
}

/// The timer a tool's result says Claude set itself, and when that goes off for the last time (Unix
/// ms), or `None` if Claude took it back. Its process has to run for a timer to go off.
fn timer(result: &Value) -> Option<(&str, Option<i64>)> {
    let ms = |k: &str| result[k].as_f64().map(|t| t as i64);
    // `ScheduleWakeup`: a session has one at most, and 0 is none.
    if let Some(at) = ms("scheduledFor") {
        return Some(("wakeup", Some(at)));
    }
    // `CronCreate`, or `CronDelete` with just the id. A repeating one has an age at which it ends.
    let last = ms("nextFireAt").map(|at| at + ms("maxAgeMs").unwrap_or(0));
    Some((result["id"].as_str()?, last))
}

pub(crate) fn tool_result_text(content: &Value) -> String {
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

/// `TodoWrite` input `{todos: [{content, status, activeForm}]}` as plan entries.
fn todo_plan(input: &Value) -> Vec<PlanEntry> {
    input["todos"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| PlanEntry {
            content: t["content"].as_str().unwrap_or_default().to_owned(),
            status: match t["status"].as_str() {
                Some("completed") => PlanStatus::Completed,
                Some("in_progress") => PlanStatus::InProgress,
                _ => PlanStatus::Pending,
            },
        })
        .collect()
}

/// One-line description of a tool call for cards and approval prompts. The store cuts it.
pub(crate) fn summarize(tool: &str, input: &Value) -> String {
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
        ASK_USER => input
            .pointer("/questions/0/question")
            .and_then(Value::as_str),
        _ => None,
    };
    let text = text.map_or_else(|| input.to_string(), str::to_owned);
    text.lines().next().unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_on_char_boundary() {
        use crate::acp_adapter::truncate;
        assert_eq!(truncate("abc", 8), "abc");
        assert_eq!(truncate("aéé", 2), "a…");
    }

    #[test]
    fn summarizes_tools() {
        assert_eq!(summarize("Bash", &json!({"command": "ls\nmore"})), "ls");
        assert_eq!(summarize("Edit", &json!({"file_path": "a.rs"})), "a.rs");
        assert_eq!(summarize("Other", &json!({"x": 1})), r#"{"x":1}"#);
        // Whole: the store cuts it.
        let long = "x".repeat(999);
        assert_eq!(summarize("Bash", &json!({"command": long})), long);
    }

    #[test]
    fn questions_and_answers() {
        let input = json!({"questions": [
            {"question": "Which?", "header": "Lib", "multiSelect": false,
             "options": [{"label": "a", "description": "A"}, {"label": "b", "description": "B"}]},
            {"question": "Features?", "header": "Feat", "multiSelect": true, "options": []},
            {"question": "Skipped?", "header": "S", "options": []}]});
        let qs = parse_questions(&input);
        assert_eq!(qs.len(), 3);
        assert_eq!(qs[0].options[1].label, "b");
        assert!(qs[1].multi_select && qs[0].allow_other);
        let out = with_answers(&input, &[vec!["a".into()], vec!["x".into(), "y".into()]]);
        assert_eq!(out["answers"], json!({"Which?": "a", "Features?": "x, y"}));
        assert_eq!(out["questions"], input["questions"]);
    }

    #[test]
    fn how_claude_judged_a_goal() {
        let lines = include_str!("../tests/fixtures/claude/goal_status.jsonl");
        let numbers = "the assistant has said the numbers one to three, one number per reply";
        assert_eq!(judged(lines, numbers), Some(GoalStatus::Met));
        let sums = "it is proven that 2+2=5 in ordinary arithmetic";
        assert_eq!(judged(lines, sums), Some(GoalStatus::Unmet));
        // Not yet, and another goal's verdict.
        let early: String = lines.lines().take(3).map(|l| format!("{l}\n")).collect();
        assert_eq!(judged(&early, numbers), None);
        assert_eq!(judged(lines, "something else"), None);
        // The end of a file can begin in the middle of a line.
        assert_eq!(judged(&lines[40..], sums), Some(GoalStatus::Unmet));
        // A name that is no session leads nowhere.
        let home = std::path::Path::new("no-such-folder");
        assert_eq!(verdict(home, "../secret", sums), GoalStatus::Ended);
    }

    #[test]
    fn reads_the_timers_claude_sets() {
        let daily = json!({"id": "7d6ac3af", "nextFireAt": 5000.5, "maxAgeMs": 1000});
        assert_eq!(timer(&daily), Some(("7d6ac3af", Some(6000))));
        assert_eq!(timer(&json!({"id": "a"})), Some(("a", None)));
        let wake = json!({"scheduledFor": 7000, "clampedDelaySeconds": 60});
        assert_eq!(timer(&wake), Some(("wakeup", Some(7000))));
        assert_eq!(timer(&json!({"stdout": "", "stderr": ""})), None);
    }

    #[test]
    fn always_allow_is_per_command() {
        for tool in ["Bash", "PowerShell"] {
            let k = |c: &str| always_key(tool, &json!({"command": c}));
            assert_ne!(k("git status"), k("rm -rf ."));
            let again = json!({"command": "ls", "description": "List files", "timeout": 5000});
            assert_eq!(k("ls"), always_key(tool, &again));
            let unsafe_ls = json!({"command": "ls", "dangerouslyDisableSandbox": true});
            assert_ne!(k("ls"), always_key(tool, &unsafe_ls));
        }
        let edit = always_key("Edit", &json!({"file_path": "a"}));
        assert_eq!(edit.as_deref(), Some("Edit"));
        assert_eq!(always_key("Skill", &json!({"skill": "a"})), None);
        assert_eq!(always_key("ExitPlanMode", &json!({"plan": "a"})), None);
        // The card says which it is.
        let covers = |tool, input| covers(tool, &input).unwrap();
        assert!(covers("Bash", json!({"command": "ls"})).starts_with("Exactly this command"));
        assert!(covers("Edit", json!({"file_path": "a"})).starts_with("Every later Edit"));
    }

    #[test]
    fn always_allow_ends_with_the_mode() {
        let mut t = ThreadState::default();
        t.in_mode(PermissionMode::Default);
        t.always.insert("Edit".into());
        t.in_mode(PermissionMode::Default);
        assert_eq!(t.always.len(), 1);
        t.in_mode(PermissionMode::Plan);
        assert!(t.always.is_empty());
    }
}
