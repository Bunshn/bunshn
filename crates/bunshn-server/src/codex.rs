//! Codex through `codex app-server` (JSON-RPC over stdio; verified protocol in
//! docs/providers/codex.md). Unlike the other harnesses, one app-server process serves every
//! Codex thread: model, sandbox and approval policy are set per turn, so nothing forces a
//! restart, and one process keeps memory low. Codex threads are opened (`thread/start` or
//! `thread/resume`) in the process on their first turn and stay loaded until it exits.

use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    path::Path,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicI64, AtomicU64, Ordering},
    },
    time::Duration,
};

use bunshn_protocol::{
    ApprovalDecision, ApprovalId, Effort, EphemeralEvent, Event, GoalStatus, ModelInfo,
    PermissionMode, PlanEntry, PlanStatus, ProjectId, ProtoError, Provider, Question,
    QuestionOption, Role, Thread, ThreadId, ThreadStatus, ToolServer, ToolServerState, TurnId,
    Usage,
};
use serde_json::{Value, json};
use tokio::process::Command;

use crate::{
    acp::{AcpProcess, Incoming},
    acp_adapter::{approval_json, changes_input, input_json, resolve_program, truncate},
    allowed::{Call, without},
    checkpoint::fail_turn,
    project_trust,
    provider::{Before, Left, ProviderAdapter, compacted, is_compact, tool_state},
    store::{Store, ThreadCtx, bad, lock, now_ms},
};

/// Of a command that is still running, for the list of what a restart would end.
const LEFT_MAX: usize = 160;
/// How long the app-server may take to answer what needs no model.
const ASK_TIMEOUT: Duration = Duration::from_secs(30);

/// A skill of Codex's `skills/list`.
struct Skill {
    name: String,
    path: String,
    on: bool,
    /// Whoever wrote the project wrote it, or Codex does not say whose it is.
    project: bool,
}

fn turn_skills(list: &Value) -> Vec<Skill> {
    let folders = list["data"].as_array().into_iter().flatten();
    let rows = folders.flat_map(|d| d["skills"].as_array().into_iter().flatten());
    rows.filter_map(|s| {
        Some(Skill {
            name: s["name"].as_str()?.to_owned(),
            path: s["path"].as_str().unwrap_or_default().to_owned(),
            on: s["enabled"].as_bool().unwrap_or(true) && s["path"].is_string(),
            project: !matches!(s["scope"].as_str(), Some("user" | "system" | "admin")),
        })
    })
    .collect()
}

/// The skills that Codex could find by name for a text.
#[derive(Default)]
struct Skills {
    list: Vec<Skill>,
    disk: project_trust::CodexSkills,
}

impl Skills {
    fn own(&self, name: &str) -> bool {
        self.list.iter().any(|s| !s.project && s.name == name)
    }

    fn project(&self, name: &str) -> bool {
        let listed = self.list.iter().any(|s| s.project && s.name == name);
        listed || self.disk.project.iter().any(|n| n == name)
    }

    fn any(&self, name: &str) -> bool {
        self.own(name) || self.project(name) || self.disk.own.iter().any(|n| n == name)
    }

    /// A text of others for Codex: no `$name` in it is a skill.
    fn unnamed(&self, text: &str) -> String {
        crate::skills::for_codex(text, "", |name, _| self.any(name))
    }
}

const AGENTS_DELETED: &str = "Sub-agents with more access than the permission mode allows were \
    ended, and their conversations deleted.";

/// `BUNSHN_CODEX_BIN`, else `codex` on `PATH`.
pub fn resolve(bin: Option<OsString>) -> OsString {
    bin.unwrap_or_else(|| resolve_program("BUNSHN_CODEX_BIN", "codex"))
}

/// `(approvalPolicy, approvalsReviewer, sandbox mode, sandboxPolicy type)` for a Bunshn permission
/// mode.
type Policy = (&'static str, &'static str, &'static str, &'static str);

fn policy(m: PermissionMode) -> Policy {
    match m {
        PermissionMode::Default => ("untrusted", "user", "read-only", "readOnly"),
        PermissionMode::AcceptEdits => ("untrusted", "user", "workspace-write", "workspaceWrite"),
        PermissionMode::Plan => ("never", "user", "read-only", "readOnly"),
        PermissionMode::BypassPermissions => {
            ("never", "user", "danger-full-access", "dangerFullAccess")
        }
        // Codex's reviewer model decides about what leaves the sandbox.
        PermissionMode::Auto => (
            "on-request",
            "auto_review",
            "workspace-write",
            "workspaceWrite",
        ),
    }
}

/// The mode whose policy the thread has. Without `edit` and `shell` (`Thread.tools`) nothing
/// leaves a sandbox that only reads, whatever its own mode.
fn mode_of(t: &Thread) -> PermissionMode {
    if crate::limits::permits(t.tools.as_deref(), "edit") {
        t.permission_mode
    } else {
        PermissionMode::Plan
    }
}

fn policy_of(t: &Thread) -> Policy {
    policy(mode_of(t))
}

/// The permission mode that `thread/settings/updated` tells of, if it is one of Bunshn's.
fn mode_from(settings: &Value) -> Option<PermissionMode> {
    [
        PermissionMode::Default,
        PermissionMode::AcceptEdits,
        PermissionMode::Plan,
        PermissionMode::BypassPermissions,
        PermissionMode::Auto,
    ]
    .into_iter()
    .find(|m| {
        let (approval, reviewer, _, sandbox) = policy(*m);
        settings["approvalPolicy"] == approval
            && settings["approvalsReviewer"] == reviewer
            && settings["sandboxPolicy"]["type"] == sandbox
    })
}

struct Proc {
    rpc: Arc<AcpProcess>,
    generation: u64,
    /// Codex threads opened in this process.
    loaded: Mutex<HashSet<String>>,
    /// When it was last asked for something (Unix ms).
    used: AtomicI64,
}

struct Tool {
    finished: bool,
    /// Card summary and input, reused by a file change's approval.
    summary: String,
    input: Value,
}

/// An agent that a Codex thread started, at any depth: a Codex thread of its own.
struct Agent {
    /// The Bunshn thread above it.
    thread: ThreadId,
    /// `PermissionMode::rank` of the widest mode it can have: it keeps the one it was started in.
    rank: u8,
    /// The turn that used it was given up: nobody is asked for it.
    quiet: bool,
    /// The process it runs in, and ends with.
    generation: u64,
    /// Archived, and not named since: it is not at work.
    archived: bool,
}

#[derive(Default)]
struct Run {
    /// `PermissionMode::rank` of what the current or last turn runs with.
    rank: u8,
    /// Held while its agents are ended, so that one is not ended twice.
    ending: Arc<tokio::sync::Mutex<()>>,
    /// The permission mode Codex runs the thread in; `None` until a turn says so, and for one
    /// with limits, whose policy is not that of its mode.
    mode: Option<PermissionMode>,
    /// A turn was accepted but the process or Codex thread is still being set up.
    starting: bool,
    interrupt_requested: bool,
    /// Generation of the process running the current turn.
    generation: u64,
    codex_thread: Option<String>,
    /// The yes to the project's settings (`project_trust::Look::open`) that a Codex thread has, and
    /// which one. Stays until that is unloaded, also when Bunshn has closed it.
    open: Option<(String, String)>,
    /// The Codex thread that was last opened, and whether without a list of skills. Kept as `open`
    /// is.
    quiet: Option<(bool, String)>,
    /// Held while Codex opens the thread, or two would be started and one forgotten.
    opening: Arc<tokio::sync::Mutex<()>>,
    turn: Option<TurnId>,
    codex_turn: Option<String>,
    interrupting: bool,
    /// The assistant message being streamed: `(item id, text so far)`.
    msg: Option<(String, String)>,
    tools: HashMap<String, Tool>,
    /// File changes of the agents below it, for the card that asks about one. They have no card
    /// of their own. By Codex thread and item: two agents can have the same item id.
    below: HashMap<(String, String), Tool>,
    /// Open approvals and the JSON-RPC id of the request to answer.
    pending: HashMap<ApprovalId, Value>,
    /// The `pending` entries that are `requestUserInput` questions, with their question ids.
    questions: HashMap<ApprovalId, Vec<String>>,
    /// This turn's async questions (`agentMessage.questions`), asked once the turn ends.
    asked: Vec<Question>,
    usage: Option<Usage>,
    error: Option<String>,
    /// A usage limit is why it fails.
    limited: bool,
    /// The turn compacts the conversation; Codex names it only in `turn/started`.
    compacting: bool,
    /// Codex turns that ignored their interrupt and were given up, with their `rank`; their late
    /// events are dropped.
    abandoned: HashMap<String, u8>,
    /// Turns given up before Codex named them.
    unnamed: HashSet<TurnId>,
    /// Commands that went on when their turn ended, such as a development server.
    left: HashMap<String, String>,
    /// The turn works on this goal. Codex begins a turn of its own for every round of it; to
    /// Bunshn all of them are one.
    goal: Option<Rounds>,
}

/// Codex at work on a goal of Bunshn's.
struct Rounds {
    run: crate::goal::GoalRun,
    /// Codex's word for how the goal is.
    status: String,
    /// Between two rounds: Codex is about to begin the next one.
    between: bool,
}

/// Take the goal from the Codex thread `codex` before its turn is stopped, or Codex begins the next
/// round. The turn is stopped also when there is no answer.
async fn clear_first(rpc: &AcpProcess, codex: &str) {
    let clear = json!({"threadId": codex, "origin": "user"});
    let clear = rpc.request("thread/goal/clear", clear);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), clear).await;
}

/// Codex begins the next round of a goal at once. Later than this it does not.
const NEXT_ROUND: std::time::Duration = std::time::Duration::from_secs(30);

/// `codexErrorInfo` of an error that is a usage limit.
const LIMIT_REACHED: &str = "usageLimitExceeded";

struct Inner {
    store: Arc<Mutex<Store>>,
    bin: OsString,
    proc: tokio::sync::Mutex<Option<Arc<Proc>>>,
    next_generation: AtomicU64,
    runs: Mutex<HashMap<ThreadId, Run>>,
    /// Codex thread id -> Bunshn thread.
    by_codex: Mutex<HashMap<String, ThreadId>>,
    /// Codex thread id -> agent. Only what it asks is for the user; its text and its turns are not
    /// the thread's. It stays here until Bunshn has ended it, Codex has deleted it or the process
    /// ends: it goes on when the turn or the thread above it is closed.
    agents: Mutex<HashMap<String, Agent>>,
    /// Every Codex thread that is a Bunshn thread's own. An agent that writes to the thread above
    /// it names that one too, and it must never be ended as an agent.
    own: Mutex<HashSet<String>>,
    approvals: Mutex<HashMap<ApprovalId, ThreadId>>,
}

#[derive(Clone)]
pub struct CodexAdapter(Arc<Inner>);

impl CodexAdapter {
    pub fn new(store: Arc<Mutex<Store>>, bin: OsString) -> Self {
        Self(Arc::new(Inner {
            store,
            bin,
            proc: tokio::sync::Mutex::default(),
            next_generation: 1.into(),
            runs: Mutex::default(),
            by_codex: Mutex::default(),
            agents: Mutex::default(),
            own: Mutex::default(),
            approvals: Mutex::default(),
        }))
    }

    fn emit(&self, thread_id: &ThreadId, status: Option<ThreadStatus>, events: Vec<Event>) {
        if events.is_empty() && status.is_none() {
            return;
        }
        if let Err(e) = crate::checkpoint::emit(&self.0.store, thread_id, status, events) {
            eprintln!("codex: failed to record events: {}", e.message);
        }
    }

    fn run<R>(&self, id: &ThreadId, f: impl FnOnce(&mut Run) -> R) -> R {
        f(lock(&self.0.runs).entry(id.clone()).or_default())
    }

    /// Forget the thread's Codex thread; the next turn resumes it, with the cwd of then. Codex
    /// unloads a thread nobody listens to, and stops its tool servers. Call with the process's
    /// slot locked: a turn that starts meanwhile must not find the thread still open.
    fn forget(&self, proc: Option<&Arc<Proc>>, thread_id: &ThreadId) {
        let codex = lock(&self.0.runs).get_mut(thread_id).and_then(|r| {
            r.left.clear();
            r.codex_thread.take()
        });
        if let Some(c) = codex {
            lock(&self.0.by_codex).remove(&c);
            if let Some(p) = proc.filter(|p| lock(&p.loaded).remove(&c)) {
                let listen_no_more = json!({"threadId": c});
                drop(p.rpc.request("thread/unsubscribe", listen_no_more));
            }
        }
    }

    /// Close every thread of `project` that has its settings, also at work: the user took their yes
    /// back. The next turn resumes the conversation without them.
    pub async fn end_open(&self, project: &ProjectId) {
        let open = |(id, r): (&ThreadId, &Run)| r.open.is_some().then(|| id.clone());
        let all: Vec<_> = lock(&self.0.runs).iter().filter_map(open).collect();
        for id in all {
            let ctx = lock(&self.0.store).ctx(&id);
            if ctx.is_ok_and(|ctx| ctx.thread.project_id != *project) {
                continue;
            }
            if self.run(&id, |r| r.turn.is_none() && !r.starting) {
                self.end_opened(&id).await;
                continue;
            }
            let _ = self.interrupt(&id).await;
            let (this, grace) = (self.clone(), lock(&self.0.store).stop_grace);
            tokio::spawn(async move {
                // By then the turn is over, or given up.
                tokio::time::sleep(grace + Duration::from_secs(1)).await;
                if this.run(&id, |r| r.turn.is_none() && !r.starting) {
                    this.end_opened(&id).await;
                }
            });
        }
    }

    /// End the thread's Codex thread that has the project's settings.
    async fn end_opened(&self, thread_id: &ThreadId) {
        // Locked: a turn that starts meanwhile must not find the thread still open.
        let slot = self.0.proc.lock().await;
        let Some((_, codex)) = self.run(thread_id, |r| r.open.clone()) else {
            return;
        };
        self.forget(None, thread_id);
        if let Some(p) = slot.as_ref().filter(|p| !p.rpc.is_closed())
            && let Err(e) = self.unload(p, thread_id, &codex).await
        {
            // All threads are in this process, but the user took their yes back.
            eprintln!("codex: {e}; ending the process");
            p.rpc.kill();
        }
        self.run(thread_id, |r| (r.open, r.quiet) = (None, None));
    }

    /// Have Codex end its thread `id` and the agents below it, with their tool servers. One that
    /// only nobody listens to stays for long; one that is archived ends at once.
    async fn unload(&self, proc: &Proc, thread_id: &ThreadId, id: &str) -> anyhow::Result<()> {
        self.end_wider(&proc.rpc, thread_id, None).await?;
        self.archive(proc, id, true).await
    }

    /// End Codex's thread `id`. `back`: it can be resumed after that.
    async fn archive(&self, proc: &Proc, id: &str, back: bool) -> anyhow::Result<()> {
        let ending = async {
            let p = json!({"threadId": id});
            let archived = proc.rpc.request("thread/archive", p.clone()).await;
            if loaded(&proc.rpc).await?.contains(id) {
                return Err(format!("it goes on: {archived:?}"));
            }
            lock(&proc.loaded).remove(id);
            // Else it was gone already.
            if back && archived.is_ok() {
                let back = proc.rpc.request("thread/unarchive", p).await;
                back.map_err(|e| e.to_string())?;
            }
            Ok(())
        };
        let ended = tokio::time::timeout(ASK_TIMEOUT, ending).await;
        ended
            .unwrap_or_else(|_| Err("no answer".to_owned()))
            .map_err(|e| anyhow::anyhow!("a Codex thread could not be ended: {e}"))
    }

    /// The running app-server, started (and initialised) if there is none. The start goes on when
    /// the caller gives up: the process is for every thread.
    async fn ensure_proc(&self) -> anyhow::Result<Arc<Proc>> {
        let this = self.clone();
        tokio::spawn(async move { this.start_proc().await }).await?
    }

    #[allow(clippy::disallowed_methods)]
    async fn start_proc(&self) -> anyhow::Result<Arc<Proc>> {
        let mut slot = self.0.proc.lock().await;
        if let Some(p) = slot.as_ref().filter(|p| !p.rpc.is_closed()) {
            p.used.store(now_ms(), Ordering::Relaxed);
            return Ok(p.clone());
        }
        let generation = self.0.next_generation.fetch_add(1, Ordering::Relaxed);
        let mut cmd = Command::new(&self.0.bin);
        cmd.arg("app-server");
        let (this, cell) = (self.clone(), Arc::new(OnceLock::<Arc<AcpProcess>>::new()));
        let c = cell.clone();
        let rpc = AcpProcess::spawn(cmd, move |inc| this.handle_incoming(&c, generation, inc))?;
        let _ = cell.set(rpc.clone());
        let init = rpc.request(
            "initialize",
            json!({"clientInfo": {"name": "bunshn", "title": "Bunshn", "version": env!("CARGO_PKG_VERSION")}}),
        );
        let init = async { init.await.map_err(|e| anyhow::anyhow!("initialize: {e}")) };
        if let Err(e) = crate::provider::start(|| false, init).await {
            // Its reader holds the process (through `cell`): kill it, or it runs on untracked.
            rpc.kill();
            return Err(e);
        }
        rpc.notify("initialized", Value::Null);
        let p = Arc::new(Proc {
            rpc,
            generation,
            loaded: Mutex::default(),
            used: now_ms().into(),
        });
        *slot = Some(p.clone());
        Ok(p)
    }

    /// The app-server if one runs. Does not count as use of it, so it is not kept for this.
    pub async fn running(&self) -> Option<Arc<AcpProcess>> {
        let slot = self.0.proc.lock().await;
        let p = slot.as_ref().filter(|p| !p.rpc.is_closed())?;
        Some(p.rpc.clone())
    }

    /// Ask the app-server for something it has at hand.
    async fn ask(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        let answer = self.ensure_proc().await?.rpc.request(method, params);
        match tokio::time::timeout(ASK_TIMEOUT, answer).await {
            Ok(res) => res.map_err(|e| anyhow::anyhow!("{method}: {e}")),
            Err(_) => anyhow::bail!("{method}: no answer"),
        }
    }

    /// The models the account may use (`model/list`, hidden ones left out).
    pub async fn list_models(&self) -> anyhow::Result<Vec<ModelInfo>> {
        let list = self.ask("model/list", json!({})).await?;
        Ok(parse_model_list(&list))
    }

    /// `skills/list` for `cwd` as it is.
    pub async fn skills(&self, cwd: &str) -> anyhow::Result<Value> {
        self.ask("skills/list", json!({"cwds": [cwd]})).await
    }

    /// `config/read` and `model/list` as they are.
    pub async fn config_and_models(&self) -> anyhow::Result<(Value, Value)> {
        let config = self.ask("config/read", json!({})).await?;
        Ok((config, self.ask("model/list", json!({})).await?))
    }

    /// The model Codex runs when none is picked: `config/read`'s `model`, else `model/list`'s.
    pub async fn default_model(&self) -> anyhow::Result<crate::defaults::Default> {
        let (config, list) = self.config_and_models().await?;
        Ok(crate::defaults::parse_codex(&config, &list))
    }

    /// The MCP servers of the thread's Codex thread (see `Request::ListToolServers`).
    pub async fn tool_servers(
        &self,
        ctx: &ThreadCtx,
        start: bool,
    ) -> anyhow::Result<Vec<ToolServer>> {
        let thread_id = &ctx.thread.id;
        let open = lock(&self.0.runs)
            .get(thread_id)
            .and_then(|r| r.codex_thread.clone());
        let codex_thread = match open {
            Some(id) => id,
            None if start => {
                let proc = self.ensure_proc().await?;
                // Codex keeps its settings for all threads; an old one cannot read them again.
                let _ = self.ask("config/mcpServer/reload", json!({})).await;
                let opened = self.open_thread(&proc, ctx);
                let id = crate::provider::start(|| false, opened).await?;
                lock(&self.0.by_codex).insert(id.clone(), thread_id.clone());
                self.run(thread_id, |r| {
                    r.generation = proc.generation;
                    r.codex_thread = Some(id.clone());
                });
                id
            }
            None => return Ok(Vec::new()),
        };
        let p = json!({"threadId": codex_thread, "detail": "toolsAndAuthOnly"});
        let list = self.ask("mcpServerStatus/list", p).await?;
        Ok(parse_tool_servers(&list))
    }

    /// Open the thread's Codex thread in `proc`: resume the stored one, else start a new one.
    async fn open_thread(&self, proc: &Arc<Proc>, ctx: &ThreadCtx) -> anyhow::Result<String> {
        let mut ctx = ctx.clone();
        let opening = self.run(&ctx.thread.id, |r| r.opening.clone());
        let one = Arc::new(opening.lock_owned().await);
        if ctx.session_id.is_none()
            && let Ok(now) = lock(&self.0.store).ctx(&ctx.thread.id)
            && now.thread.provider == ctx.thread.provider
        {
            // Started while this waited.
            (ctx.session_id, ctx.session_dir) = (now.session_id, now.session_dir);
        }
        // A thread with limits has only Bunshn's tool servers. Codex does not say which ones the
        // project would bring, so that they could be switched off.
        let limited = ctx.thread.tools.is_some();
        // The yes to the project's settings, and whether Codex gets no list of skills. It lists a
        // project's skills also of a folder that it does not trust, and can then open one by
        // itself. It can only leave out the whole list, the user's own skills with it.
        let look = async |ctx: &ThreadCtx| {
            let open = match limited {
                true => None,
                false => project_trust::look(&self.0.store, ctx).await.open,
            };
            let quiet = open.is_none() && {
                let cwd = std::path::PathBuf::from(&ctx.cwd);
                let has = move || project_trust::codex_has_project_skills(&cwd);
                tokio::task::spawn_blocking(has).await.unwrap_or(true)
            };
            (open, quiet)
        };
        let mut found = look(&ctx).await;
        loop {
            let id = self.open_with(proc, &ctx, found.clone(), &one).await?;
            // The yes can be taken back while Codex starts it, or a skill come. After this
            // `end_open` finds it.
            let now = look(&ctx).await;
            if now == found {
                return Ok(id);
            }
            found = now;
            ctx.session_dir = ctx.cwd.clone();
            ctx.session_id = Some(id);
        }
    }

    async fn open_with(
        &self,
        proc: &Arc<Proc>,
        ctx: &ThreadCtx,
        (open, quiet): (Option<String>, bool),
        one: &Arc<tokio::sync::OwnedMutexGuard<()>>,
    ) -> anyhow::Result<String> {
        let (had, was) = self.run(&ctx.thread.id, |r| (r.open.clone(), r.quiet.clone()));
        let same = had.as_ref().map(|(yes, _)| yes) == open.as_ref()
            && was.as_ref().is_none_or(|(was, _)| *was == quiet);
        let here = ctx.session_id.as_ref();
        let here = here.filter(|id| lock(&proc.loaded).contains(*id));
        if let Some(id) = here
            && ctx.session_dir == ctx.cwd
            && same
        {
            // Open already: nothing to work out, or to ask Codex for.
            return Ok(id.clone());
        }
        // Codex reads the settings only as it opens a thread that it does not have.
        let old = had.as_ref().map(|(_, id)| id);
        let old = old.or(was.as_ref().map(|(_, id)| id)).or(here);
        if let Some(id) = old.filter(|_| !same) {
            self.unload(proc, &ctx.thread.id, id).await?;
            // What ran in it has ended with it.
            self.run(&ctx.thread.id, |r| {
                (r.open, r.quiet) = (None, None);
                r.left.clear();
            });
        }
        let (approval, reviewer, sandbox, _) = policy_of(&ctx.thread);
        let mut p = json!({
            "cwd": ctx.cwd,
            "approvalPolicy": approval,
            "approvalsReviewer": reviewer,
            "sandbox": sandbox,
        });
        let spec = lock(&self.0.store).mcp_server(&ctx.thread);
        if let Some(spec) = spec {
            p["config"] = spec.codex_config();
            if !spec.shared.is_empty() {
                // Codex refuses to start a thread that switches off a server it does not know.
                let read = match open.is_some() {
                    true => json!({"cwd": ctx.cwd}),
                    false => json!({}),
                };
                let known = proc
                    .rpc
                    .request("config/read", read)
                    .await
                    .unwrap_or_default();
                let known = &known["config"]["mcp_servers"];
                for own in spec.shared.iter().filter(|s| known.get(s).is_some()) {
                    p["config"]["mcp_servers"][own] = json!({"enabled": false});
                }
            }
        }
        // Always, or in bypass Codex writes a yes of its own into the user's settings.
        p["config"]["projects"] = project_trust::codex_trust(&ctx.cwd, open.is_some());
        if quiet {
            p["config"]["skills"] = json!({"include_instructions": false});
        }
        if let Some(tools) = ctx.thread.tools.as_deref() {
            // Without the project's, which it does not know.
            let read = proc.rpc.request("config/read", json!({})).await;
            let read = read.map_err(|e| anyhow::anyhow!("config/read: {e}"))?;
            // Of the MCP servers only Bunshn's, which knows the limits.
            for own in read["config"]["mcp_servers"]
                .as_object()
                .into_iter()
                .flatten()
            {
                if own.0 != crate::mcp::NAME {
                    p["config"]["mcp_servers"][own.0] = json!({"enabled": false});
                }
            }
            p["config"]["features"] = json!({"apps": false, "plugins": false});
            if !crate::limits::permits(Some(tools), "web") {
                p["config"]["web_search"] = json!("disabled");
            }
        }
        if let Some(m) = &ctx.thread.model {
            p["model"] = json!(m);
        }
        if let Some(id) = &ctx.session_id {
            let mut r = p.clone();
            r["threadId"] = json!(id);
            r["excludeTurns"] = json!(true);
            // Before the answer, for which nobody may wait any more.
            self.run(&ctx.thread.id, |r| {
                if let Some(yes) = &open {
                    r.open = Some((yes.clone(), id.clone()));
                }
                r.quiet = Some((quiet, id.clone()));
            });
            // It goes on too when the caller gives up, and then nobody else may open it: a yes that
            // is taken back meanwhile would end the thread before Codex has it.
            let (tell, told) = tokio::sync::oneshot::channel();
            let (this, proc_, one) = (self.clone(), proc.clone(), one.clone());
            let (id_, open_) = (id.clone(), open.is_some());
            tokio::spawn(async move {
                let _one = one;
                let answer = proc_.rpc.request("thread/resume", r);
                let answer = tokio::time::timeout(crate::provider::START_TIMEOUT, answer).await;
                let ended = match answer {
                    Ok(answer) if !tell.is_closed() => return drop(tell.send(answer)),
                    _ if !open_ => return,
                    Ok(_) => this.archive(&proc_, &id_, true).await,
                    Err(_) => Err(anyhow::anyhow!("thread/resume: no answer")),
                };
                if let Err(e) = ended {
                    eprintln!("codex: {e}; ending the process");
                    proc_.rpc.kill();
                }
            });
            match told.await? {
                Ok(_) => {
                    self.opened(proc, ctx, id, open, quiet);
                    return Ok(id.clone());
                }
                Err(e) if e.code == -1 => anyhow::bail!("thread/resume: {e}"),
                // Codex no longer has the thread: start over.
                Err(e) => {
                    eprintln!("codex: resume {id} failed ({e}); starting a new thread");
                    lock(&self.0.store).lost_session(ctx);
                }
            }
        }
        // The start goes on when the caller gives up, or nobody would know of the thread and what
        // the project started in it.
        let (tell, told) = tokio::sync::oneshot::channel();
        let (this, proc, ctx) = (self.clone(), proc.clone(), ctx.clone());
        tokio::spawn(async move {
            let started = proc.rpc.request("thread/start", p).await;
            let id = started
                .map_err(|e| anyhow::anyhow!("thread/start: {e}"))
                .and_then(|res| {
                    let id = res["thread"]["id"].as_str().map(str::to_owned);
                    id.ok_or_else(|| anyhow::anyhow!("thread/start returned no thread id"))
                });
            if let Ok(id) = &id {
                if tell.is_closed() {
                    if let Err(e) = this.archive(&proc, id, false).await {
                        eprintln!("codex: {e}");
                        if open.is_some() {
                            proc.rpc.kill();
                        }
                    }
                    return;
                }
                this.opened(&proc, &ctx, id, open, quiet);
            }
            let _ = tell.send(id);
        });
        told.await?
    }

    /// Give Codex the project's `AGENTS.md`, which it leaves out without a yes. As text of the
    /// user's side, where Codex has it too: not with the authority of `developerInstructions`.
    async fn tell_instructions(&self, ctx: &ThreadCtx, codex_thread: &str) {
        if self.run(&ctx.thread.id, |r| r.open.is_some()) {
            return;
        }
        // Once for a Codex thread, which keeps it when it is resumed. They can be long.
        let key = told_key(&ctx.thread.id);
        if lock(&self.0.store).config(&key).as_deref() == Some(codex_thread) {
            return;
        }
        let names = ["AGENTS.override.md", "AGENTS.md"];
        let cwd = std::path::Path::new(&ctx.cwd);
        let Some(text) = project_trust::agents_md(cwd, &names) else {
            return;
        };
        // As Codex itself marks it.
        let text = format!(
            "# AGENTS.md instructions for {}\n\n<INSTRUCTIONS>\n{text}\n</INSTRUCTIONS>",
            ctx.cwd
        );
        let text = self.skills_for(&ctx.cwd, &text).await.unnamed(&text);
        let item = json!({"type": "message", "role": "user",
            "content": [{"type": "input_text", "text": text}]});
        let p = json!({"threadId": codex_thread, "items": [item]});
        // It could compact as soon as it has them, which takes the note away.
        let sending = format!("sending {codex_thread}");
        self.note_told(&ctx.thread.id, Some(&sending));
        if let Err(e) = self.ask("thread/inject_items", p).await {
            return eprintln!("codex: the project's instructions: {e}");
        }
        let still = lock(&self.0.store).config(&key) == Some(sending);
        if still {
            self.note_told(&ctx.thread.id, Some(codex_thread));
        }
    }

    /// Which Codex thread has the project's instructions.
    fn note_told(&self, thread: &ThreadId, codex_thread: Option<&str>) {
        let noted = lock(&self.0.store).set_config(&told_key(thread), codex_thread);
        if let Err(e) = noted {
            eprintln!("codex: noting who has the instructions: {}", e.message);
        }
    }

    fn opened(&self, proc: &Proc, ctx: &ThreadCtx, id: &str, open: Option<String>, quiet: bool) {
        self.run(&ctx.thread.id, |r| {
            r.open = open.map(|yes| (yes, id.to_owned()));
            r.quiet = Some((quiet, id.to_owned()));
        });
        lock(&proc.loaded).insert(id.to_owned());
        lock(&self.0.own).insert(id.to_owned());
        if let Err(e) = lock(&self.0.store).set_session_id(&ctx.thread.id, id, &ctx.cwd) {
            eprintln!("codex: failed to store thread id: {e}");
        }
    }

    /// The effort word to send with a turn, if any, and what the thread has to be told once the
    /// extra mode is off again: Codex keeps the effort of the turn before.
    fn turn_effort(&self, ctx: &ThreadCtx) -> (Option<String>, Option<String>) {
        let store = lock(&self.0.store);
        let model = ctx.thread.model.as_deref();
        let info = store.listed_model(Provider::Codex, model);
        let own = ctx.thread.effort;
        let after = store.config(&after_ultra(&ctx.thread.id));
        if store.extra_on(&ctx.thread.id)
            && let Some(m) = info.as_ref().filter(|m| m.extra.is_some())
        {
            let default = m.default_effort.unwrap_or(Effort::Medium);
            let default = crate::models::word(Some(m), Provider::Codex, default);
            return (Some(crate::models::ULTRA.to_owned()), default);
        }
        let word = own.and_then(|e| crate::models::word(info.as_ref(), Provider::Codex, e));
        (word.or(after), None)
    }

    fn keep_after_ultra(&self, thread: &ThreadId, word: Option<String>) {
        let mut store = lock(&self.0.store);
        let key = after_ultra(thread);
        if store.config(&key) != word
            && let Err(e) = store.set_config(&key, word.as_deref())
        {
            eprintln!("codex: {}", e.message);
        }
    }

    async fn run_turn(&self, ctx: ThreadCtx, turn_id: TurnId, text: String) {
        let thread_id = ctx.thread.id.clone();
        let opened = async {
            let proc = self.ensure_proc().await?;
            // Before Codex opens it: it goes on with a goal by itself then, without a cap.
            if lock(&self.0.store).goal_armed(&thread_id) {
                self.disarm(&proc, &ctx).await?;
            }
            self.end_wider(&proc.rpc, &thread_id, Some(mode_of(&ctx.thread)))
                .await?;
            let id = self.open_thread(&proc, &ctx).await?;
            anyhow::Ok((proc, id))
        };
        let stopped = || self.run(&thread_id, |r| r.interrupt_requested);
        let (proc, codex_thread) = match crate::provider::start(stopped, opened).await {
            Ok(v) => v,
            Err(e) => {
                if let Some(note) = &ctx.rewind_note {
                    lock(&self.0.store).keep_rewind_note(&thread_id, Some(note));
                }
                let interrupted = self.run(&thread_id, |r| {
                    r.starting = false;
                    std::mem::take(&mut r.interrupt_requested)
                });
                let why = if interrupted {
                    "interrupted".to_owned()
                } else {
                    format!("failed to start codex: {e}")
                };
                fail_turn(&self.0.store, &thread_id, turn_id, why);
                return;
            }
        };
        let text = crate::handoff::carry(&self.0.store, &ctx, &turn_id, text).await;
        lock(&self.0.by_codex).insert(codex_thread.clone(), thread_id.clone());
        let interrupted = self.run(&thread_id, |r| {
            r.starting = false;
            if r.generation != proc.generation {
                r.left.clear();
            }
            r.generation = proc.generation;
            r.codex_thread = Some(codex_thread.clone());
            r.turn = Some(turn_id.clone());
            r.codex_turn = None;
            r.usage = None;
            r.error = None;
            r.limited = false;
            r.compacting = is_compact(&text);
            r.goal = ctx.goal.clone().map(|run| Rounds {
                run,
                status: "active".to_owned(),
                between: false,
            });
            r.interrupting = std::mem::take(&mut r.interrupt_requested);
            r.interrupting
        });
        if interrupted {
            if let Some(note) = &ctx.rewind_note {
                lock(&self.0.store).keep_rewind_note(&thread_id, Some(note));
            }
            self.finish(&thread_id, "interrupted", None);
            return;
        }

        if is_compact(&text) {
            let p = json!({"threadId": codex_thread});
            lock(&self.0.store).clocks.handed(&thread_id);
            if let Err(e) = proc.rpc.request("thread/compact/start", p).await {
                self.finish_turn(&thread_id, Some(&turn_id), "failed", Some(e.message));
            }
            return;
        }
        let (approval, reviewer, _, sandbox) = policy_of(&ctx.thread);
        let mode = ctx.thread.permission_mode;
        let rank = mode_of(&ctx.thread).rank();
        self.run(&thread_id, |r| {
            r.mode = ctx.thread.tools.is_none().then_some(mode);
            r.rank = rank;
        });
        self.tell_instructions(&ctx, &codex_thread).await;
        let goal = ctx.goal.as_ref().map(|g| g.text.as_str());
        let all = format!("{text}\n{}", goal.unwrap_or_default());
        let skills = self.skills_for(&ctx.cwd, &all).await;
        // Now: a short turn can be over before Codex has its goal.
        let goal = skills.unnamed(goal.unwrap_or_default());
        let same = self.same_skills(&ctx, &skills).await;
        // Stopped meanwhile, or its yes was taken back: Codex may have closed the thread already.
        let (mine, stopped) = self.run(&thread_id, |r| {
            (r.turn.as_ref() == Some(&turn_id), r.interrupting)
        });
        if !mine {
            return;
        }
        if stopped {
            // The next prompt carries it. Without one, a file edited meanwhile may have left its own.
            if let Some(note) = &ctx.rewind_note {
                lock(&self.0.store).keep_rewind_note(&thread_id, Some(note));
            }
            self.finish_turn(&thread_id, Some(&turn_id), "interrupted", None);
            return;
        }
        let (input, held) = self.input(&ctx, &text, &skills, same);
        self.note_held(&ctx, &held);
        let mut p = json!({
            "threadId": codex_thread,
            "input": input,
            "cwd": ctx.cwd,
            "approvalPolicy": approval,
            "approvalsReviewer": reviewer,
            "sandboxPolicy": {"type": sandbox},
        });
        if sandbox == "workspaceWrite" {
            p["sandboxPolicy"]["writableRoots"] = json!(ctx.extra_folders());
        }
        if let Some(m) = &ctx.thread.model {
            p["model"] = json!(m);
        }
        let (effort, after) = self.turn_effort(&ctx);
        if let Some(e) = effort {
            p["effort"] = json!(e);
        }
        lock(&self.0.store).clocks.handed(&thread_id);
        match proc.rpc.request("turn/start", p).await {
            Ok(res) => {
                let id = res["turn"]["id"].as_str().map(str::to_owned);
                // An interrupt that came in before Codex named the turn is sent now.
                let late = self.run(&thread_id, |r| {
                    if r.unnamed.remove(&turn_id) {
                        // Drop what it still sends.
                        r.abandoned.extend(id.clone().map(|id| (id, rank)));
                    }
                    // Given up, or over already: a quick turn may end before this runs.
                    if r.turn.as_ref() != Some(&turn_id) {
                        return false;
                    }
                    r.codex_turn = id.clone();
                    r.interrupting
                });
                // After the turn has its name, which a steer needs.
                self.keep_after_ultra(&ctx.thread.id, after);
                if late && let Some(id) = id {
                    self.send_interrupt(&proc, &codex_thread, &id);
                } else if let Some(run) = &ctx.goal {
                    // During the turn, which has the thread's settings: those after it keep them.
                    self.give_goal(&proc, &ctx.thread.id, &codex_thread, run, &goal)
                        .await;
                }
            }
            // Also on a process exit (-1); only this turn, which `on_exit` may already have ended.
            Err(e) => self.finish_turn(&thread_id, Some(&turn_id), "failed", Some(e.message)),
        }
    }

    /// Take the goal away that the thread's Codex thread may still have.
    async fn disarm(&self, proc: &Proc, ctx: &ThreadCtx) -> anyhow::Result<()> {
        if let Some(id) = &ctx.session_id {
            let p = json!({"threadId": id, "origin": "user"});
            match proc.rpc.request("thread/goal/clear", p).await {
                Ok(_) => {}
                Err(e) if e.code == -1 => anyhow::bail!("thread/goal/clear: {e}"),
                // It no longer has the thread, or never had goals.
                Err(e) => eprintln!("codex: thread/goal/clear: {e}"),
            }
        }
        let off = lock(&self.0.store).arm_goal(&ctx.thread.id, false);
        off.map_err(|e| anyhow::anyhow!(e.message))
    }

    /// Give Codex the goal that the running turn works on.
    async fn give_goal(
        &self,
        proc: &Arc<Proc>,
        thread_id: &ThreadId,
        codex: &str,
        goal: &crate::goal::GoalRun,
        text: &str,
    ) {
        let armed = lock(&self.0.store).arm_goal(thread_id, true);
        let set = async {
            armed.map_err(|e| e.message)?;
            let p = json!({"threadId": codex, "objective": text, "tokenBudget": goal.tokens,
                "status": "active", "origin": "user"});
            let set = proc.rpc.request("thread/goal/set", p).await;
            set.map_err(|e| format!("Codex did not take the goal: {}", e.message))?;
            if goal.rounds <= 1 {
                self.pause_goal(proc, codex).await?;
            }
            Ok::<_, String>(())
        };
        if let Err(e) = set.await {
            let _ = lock(&self.0.store).note(thread_id, e);
            lock(&self.0.store).goal_ends(thread_id, GoalStatus::Failed);
            self.end_goal(thread_id, true);
        }
    }

    /// The round that runs is the last one.
    async fn pause_goal(&self, proc: &Proc, codex: &str) -> Result<(), String> {
        let p = json!({"threadId": codex, "status": "paused", "origin": "user"});
        let set = proc.rpc.request("thread/goal/set", p).await;
        set.map(drop)
            .map_err(|e| format!("Codex did not pause the goal: {}", e.message))
    }

    /// No other round: take the goal from Codex, and with `now` stop the round that runs.
    fn end_goal(&self, thread_id: &ThreadId, now: bool) {
        let codex = self.run(thread_id, |r| r.codex_thread.clone());
        let (this, thread_id) = (self.clone(), thread_id.clone());
        tokio::spawn(async move {
            let proc = this.0.proc.lock().await.clone();
            if let (Some(proc), Some(codex)) = (proc, codex) {
                // `disarm` asks again before the next turn, so a failure here is no matter.
                let p = json!({"threadId": codex, "origin": "user"});
                if let Err(e) = proc.rpc.request("thread/goal/clear", p).await {
                    eprintln!("codex: thread/goal/clear: {e}");
                }
            }
            if now && let Err(e) = this.interrupt(&thread_id).await {
                eprintln!("codex: {}", e.message);
            }
        });
    }

    /// [`Self::next_round`], with what the round leaves put in order.
    fn round_ended(&self, thread_id: &ThreadId) -> bool {
        let said = self.run(thread_id, |r| {
            r.goal.as_ref()?;
            flush_msg(r, thread_id)
        });
        self.emit(thread_id, None, said.into_iter().collect());
        self.next_round(thread_id)
    }

    /// A Codex turn of the goal ended well. False: that was the last round, or no goal's, and
    /// Bunshn's turn is to end.
    fn next_round(&self, thread_id: &ThreadId) -> bool {
        let status = self.run(thread_id, |r| {
            let g = r.goal.as_ref()?;
            // A question ends the rounds: the user is to answer it first.
            let asks = !r.asked.is_empty();
            Some(if asks {
                "asks".to_owned()
            } else {
                g.status.clone()
            })
        });
        let Some(status) = status else {
            return false;
        };
        if status == "usageLimited" {
            self.run(thread_id, |r| r.limited = true);
            let why = "The usage limit is reached".to_owned();
            self.finish(thread_id, "failed", Some(why));
            return true;
        }
        let mut store = lock(&self.0.store);
        let ends = match status.as_str() {
            "complete" => Some(GoalStatus::Met),
            "blocked" => Some(GoalStatus::Unmet),
            "budgetLimited" => Some(GoalStatus::Capped),
            "asks" => Some(GoalStatus::Paused),
            // Active, or paused by Bunshn for the last round.
            _ => None,
        };
        if let Some(how) = ends {
            store.goal_ends(thread_id, how);
            return false;
        }
        if !store.goal_next(thread_id, "") {
            return false;
        }
        drop(store);
        let (turn, stopped) = self.run(thread_id, |r| {
            r.codex_turn = None;
            if let Some(g) = &mut r.goal {
                g.between = true;
            }
            (r.turn.clone(), r.interrupting)
        });
        if stopped {
            // Stopped since the store began the next round: [`Self::interrupt`] asked Codex to stop
            // the one that has just ended. The next is stopped as it begins.
            self.finish(thread_id, "interrupted", None);
            return true;
        }
        let (this, thread_id) = (self.clone(), thread_id.clone());
        tokio::spawn(async move {
            tokio::time::sleep(NEXT_ROUND).await;
            let waits = this.run(&thread_id, |r| {
                r.turn == turn && r.goal.as_ref().is_some_and(|g| g.between)
            });
            if waits {
                this.finish(&thread_id, "completed", None);
            }
        });
        true
    }

    /// `turn/started`: a round of the goal, or a turn nobody asked for.
    fn turn_started(&self, rpc: &Arc<AcpProcess>, thread_id: &ThreadId, p: &Value) {
        let Some(id) = p["turn"]["id"].as_str().map(str::to_owned) else {
            return;
        };
        let codex = p["threadId"].as_str().unwrap_or_default().to_owned();
        let now = lock(&self.0.store).goal(thread_id);
        let full = now.is_none_or(|n| n.rounds.len() >= n.cap.rounds as usize);
        let (known, last) = self.run(thread_id, |r| {
            if r.turn.is_none() {
                return (false, false);
            }
            let Some(g) = r.goal.as_mut().filter(|g| g.between) else {
                return (true, false);
            };
            g.between = false;
            r.codex_turn = Some(id.clone());
            (true, full)
        });
        if !known {
            // Only a goal has Codex begin by itself, and none is at work.
            let rpc = rpc.clone();
            tokio::spawn(async move {
                clear_first(&rpc, &codex).await;
                let p = json!({"threadId": codex, "turnId": id});
                drop(rpc.request("turn/interrupt", p).await);
            });
        } else if last {
            let (this, thread_id) = (self.clone(), thread_id.clone());
            tokio::spawn(async move {
                let Some(proc) = this.0.proc.lock().await.clone() else {
                    return;
                };
                if let Err(e) = this.pause_goal(&proc, &codex).await {
                    eprintln!("codex: {e}");
                    this.end_goal(&thread_id, false);
                }
            });
        }
    }

    /// `thread/goal/updated`. The model can set a goal itself, without a budget: that one goes.
    fn goal_updated(&self, thread_id: &ThreadId, goal: &Value) {
        let status = goal["status"].as_str().unwrap_or_default();
        let objective = goal["objective"].as_str().map(crate::skills::from_codex);
        let is = |text: &str| {
            let text = crate::skills::from_codex(text);
            objective.as_deref().map(str::trim) == Some(text.trim())
        };
        let ours = |run: &crate::goal::GoalRun| {
            is(&run.text) && goal["tokenBudget"].as_u64() == Some(run.tokens)
        };
        let (mine, over) = self.run(thread_id, |r| {
            let Some(g) = r.goal.as_mut() else {
                return (false, false);
            };
            if !ours(&g.run) {
                return (false, false);
            }
            g.status = status.to_owned();
            (true, g.between && status != "active")
        });
        if over {
            // Between two rounds: no other turn ends.
            if !self.next_round(thread_id) {
                self.finish(thread_id, "completed", None);
            }
        }
        if mine || status != "active" {
            return;
        }
        // Late news of the goal that just ended.
        let known = lock(&self.0.store).goal(thread_id);
        if known.is_some_and(|k| is(&k.text)) && self.run(thread_id, |r| r.goal.is_none()) {
            return self.end_goal(thread_id, false);
        }
        let _ = lock(&self.0.store).arm_goal(thread_id, true);
        let _ = lock(&self.0.store).note(thread_id, crate::goal::FOREIGN.to_owned());
        self.end_goal(thread_id, false);
    }

    /// What Codex could take a `$name` in `text` for, when it runs in `cwd`.
    async fn skills_for(&self, cwd: &str, text: &str) -> Skills {
        if !crate::skills::dollar(text) {
            return Skills::default();
        }
        // Read anew: a skill can have come since Codex last looked.
        let list = self.ask("skills/list", json!({"cwds": [cwd], "forceReload": true}));
        let list = tokio::time::timeout(crate::DOLLAR_WAIT, list).await;
        let list = list.ok().and_then(Result::ok);
        // After it, for what came meanwhile.
        let dir = std::path::PathBuf::from(cwd);
        // Of the user's own Codex's list says enough.
        let with_own = list.is_none();
        let disk = move || project_trust::codex_skills(Some(&dir), with_own);
        Skills {
            list: list.map(|l| turn_skills(&l)).unwrap_or_default(),
            disk: tokio::task::spawn_blocking(disk).await.unwrap_or_default(),
        }
    }

    /// Whether the project still has what the user said yes to, if the prompt names a skill of it:
    /// it can have changed since the turn began.
    async fn same_skills(&self, ctx: &ThreadCtx, skills: &Skills) -> bool {
        let named = crate::skills::mentioned(&ctx.asked);
        if !named.iter().any(|(_, _, name)| skills.project(name)) {
            return true;
        }
        let yes = self.run(&ctx.thread.id, |r| r.open.as_ref().map(|o| o.0.clone()));
        yes.is_some() && project_trust::look(&self.0.store, ctx).await.open == yes
    }

    /// `text` as the input of a turn, with the images and skills it names, and the names of those
    /// that are held back: none of the project's skills goes along without the user's yes
    /// (`Run::open`) to what is there now (`same`).
    fn input(
        &self,
        ctx: &ThreadCtx,
        text: &str,
        skills: &Skills,
        same: bool,
    ) -> (Vec<Value>, Vec<String>) {
        // A yes that is taken back stops the turn first ([`Self::end_open`]).
        let (open, runs) = self.run(&ctx.thread.id, |r| {
            (
                r.open.is_some() && same,
                r.turn.is_some() && !r.interrupting,
            )
        });
        let trusted = open && runs;
        // Codex cannot be left to choose by the name between the user's and the project's.
        let text = crate::skills::for_codex(text, &ctx.asked, |name, counts| match counts {
            true => skills.project(name) && (!trusted || skills.own(name)),
            false => skills.any(name),
        });
        let mut input = vec![json!({"type": "text", "text": text, "text_elements": []})];
        // Codex reads files anywhere in every sandbox, so attachments need no grant.
        for image in crate::attachments::images(&ctx.attachments, &ctx.asked) {
            input.push(json!({"type": "localImage", "path": image.path}));
        }
        // `$name` mentions of known skills go along as skill inputs, as the Codex TUI sends them.
        let mut held = Vec::new();
        for (_, _, name) in crate::skills::mentioned(&ctx.asked) {
            let mut same = skills.list.iter().filter(|s| s.on && s.name == name);
            let own = same.clone().find(|s| !s.project);
            if let Some(s) = own.or_else(|| same.next().filter(|_| trusted)) {
                input.push(json!({"type": "skill", "name": s.name, "path": s.path}));
            } else if !open && skills.project(&name) && !held.contains(&name) {
                held.push(name);
            }
        }
        (input, held)
    }

    /// Say in the chat why a skill that the prompt names does nothing.
    fn note_held(&self, ctx: &ThreadCtx, held: &[String]) {
        if held.is_empty() {
            return;
        }
        let names: Vec<String> = held.iter().map(|n| format!("${n}")).collect();
        let why = match ctx.thread.tools {
            Some(_) => {
                "In a thread with limited tools Bunshn gives Codex none of the project's skills, \
                 and where the project has some, no list of skills: name your own ones with $ too."
            }
            None => {
                "Bunshn gives Codex a project's skills only after your yes to what is in the \
                 project now. It asks before a prompt that starts a turn; after a no, use Settings \
                 > Projects > Ask again. Until then Codex gets no list of skills, so name your own \
                 ones with $ too."
            }
        };
        let note = format!("Not loaded: {}. {why}", names.join(", "));
        let _ = lock(&self.0.store).note(&ctx.thread.id, note);
    }

    fn send_interrupt(&self, proc: &Arc<Proc>, thread: &str, turn: &str) {
        let (rpc, p) = (
            proc.rpc.clone(),
            json!({"threadId": thread, "turnId": turn}),
        );
        tokio::spawn(async move {
            if let Err(e) = rpc.request("turn/interrupt", p).await {
                eprintln!("codex: turn/interrupt failed: {e}");
            }
        });
    }

    fn deny_all_pending(&self, r: &mut Run, thread_id: &ThreadId) -> Vec<Event> {
        r.questions.clear();
        let mut approvals = lock(&self.0.approvals);
        r.pending
            .drain()
            .map(|(id, _)| {
                approvals.remove(&id);
                Event::ApprovalResolved {
                    approval_id: id,
                    decision: ApprovalDecision::Deny,
                    thread_id: thread_id.clone(),
                }
            })
            .collect()
    }

    /// End the thread's current turn. `status` is Codex's turn status.
    fn finish(&self, thread_id: &ThreadId, status: &str, error: Option<String>) {
        self.finish_turn(thread_id, None, status, error);
    }

    /// [`Self::finish`], but with `only` just while that turn is the current one.
    fn finish_turn(
        &self,
        thread_id: &ThreadId,
        only: Option<&TurnId>,
        status: &str,
        error: Option<String>,
    ) {
        let mut runs = lock(&self.0.runs);
        let Some(r) = runs.get_mut(thread_id) else {
            return;
        };
        if only.is_some_and(|t| r.turn.as_ref() != Some(t)) {
            return;
        }
        let Some(turn_id) = r.turn.take() else {
            return;
        };
        r.codex_turn = None;
        let goal = r.goal.take().is_some();
        let interrupting = std::mem::take(&mut r.interrupting);
        let mut events: Vec<Event> = flush_msg(r, thread_id).into_iter().collect();
        // Tools cut off by an interrupt never complete.
        for (call_id, t) in r.tools.drain() {
            if !t.finished {
                if status == "completed" {
                    r.left
                        .insert(call_id.clone(), truncate(&t.summary, LEFT_MAX));
                }
                events.push(Event::ToolCallFinished {
                    thread_id: thread_id.clone(),
                    call_id,
                    ok: false,
                    output_excerpt: String::new(),
                });
            }
        }
        r.below.clear();
        // Codex waits for these: an agent below can ask while the turn above it ends.
        let open: Vec<(Value, Value)> = r
            .pending
            .iter()
            .map(|(a, id)| {
                let no = if r.questions.contains_key(a) {
                    json!({"answers": {}})
                } else {
                    json!({"decision": "decline"})
                };
                (id.clone(), no)
            })
            .collect();
        let generation = r.generation;
        events.extend(self.deny_all_pending(r, thread_id));
        let (ok, error) = match status {
            "completed" => (true, None),
            "interrupted" if interrupting => (false, Some("interrupted".to_owned())),
            other => (
                false,
                Some(
                    error
                        .or_else(|| r.error.take())
                        .unwrap_or_else(|| other.to_owned()),
                ),
            ),
        };
        events.push(Event::TurnCompleted {
            thread_id: thread_id.clone(),
            turn_id,
            ok,
            error,
            usage: r.usage.take(),
        });
        // When it resets Codex does not say here.
        if !ok && !interrupting && std::mem::take(&mut r.limited) {
            events.push(crate::resume::stopped(
                thread_id,
                String::new(),
                None,
                false,
            ));
        }
        let mut asked = std::mem::take(&mut r.asked);
        asked.truncate(crate::questions::MOST);
        drop(runs);
        // The user gets them once the turn is over (`questions.rs`).
        if ok
            && !asked.is_empty()
            && let Err(e) = lock(&self.0.store).ask(thread_id, asked, crate::questions::MOST)
        {
            eprintln!("codex: its questions: {}", e.message);
        }
        if !open.is_empty() {
            let this = self.clone();
            tokio::spawn(async move {
                let proc = this.0.proc.lock().await.clone();
                if let Some(p) = proc.filter(|p| p.generation == generation) {
                    for (id, no) in open {
                        p.rpc.respond(&id, no);
                    }
                }
            });
        }
        if goal {
            self.end_goal(thread_id, false);
        }
        self.emit(thread_id, Some(ThreadStatus::Idle), events);
    }

    /// The app-server exited: every turn it was running fails, and the next turn starts a
    /// new process (which resumes the Codex threads).
    fn on_exit(&self, generation: u64, rpc_tail: String) {
        let mut agents = lock(&self.0.agents);
        let gone = agents.values().filter(|a| a.generation == generation);
        let gone: HashSet<ThreadId> = gone.map(|a| a.thread.clone()).collect();
        agents.retain(|_, a| a.generation != generation);
        let left: HashSet<String> = agents.keys().cloned().collect();
        drop(agents);
        for t in gone {
            lock(&self.0.store).helpers_gone(&t, |id| left.contains(id));
        }
        let threads: Vec<ThreadId> = lock(&self.0.runs)
            .iter()
            .filter(|(_, r)| r.generation == generation && r.turn.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        let tail = rpc_tail.trim();
        let msg = if tail.is_empty() {
            "codex exited".to_owned()
        } else {
            format!("codex exited: {tail}")
        };
        for t in threads {
            self.finish(&t, "failed", Some(msg.clone()));
        }
        // What it had left running ended with it, also in threads that were idle.
        let mut runs = lock(&self.0.runs);
        for r in runs.values_mut().filter(|r| r.generation == generation) {
            r.left.clear();
        }
    }

    fn thread_of(&self, params: &Value) -> Option<ThreadId> {
        let codex = params["threadId"].as_str()?;
        lock(&self.0.by_codex).get(codex).cloned()
    }

    /// Of the agent that `params` is about: the thread above it, its `rank` and `quiet`.
    fn above(&self, params: &Value) -> Option<(ThreadId, u8, bool)> {
        let codex = params["threadId"].as_str()?;
        let agents = lock(&self.0.agents);
        let a = agents.get(codex)?;
        Some((a.thread.clone(), a.rank, a.quiet))
    }

    /// Remember the agents that `item` names as below the thread, used by what has `rank`. One
    /// that is known stays below its thread: the model chooses whom it names.
    fn adopt(&self, thread_id: &ThreadId, item: &Value, rank: u8, quiet: bool) {
        let generation = self.run(thread_id, |r| r.generation);
        let many = item["receiverThreadIds"].as_array().into_iter().flatten();
        let ids = many.chain([&item["agentThreadId"]]);
        let mut widened = false;
        let own = lock(&self.0.own);
        let mut agents = lock(&self.0.agents);
        for id in ids
            .filter_map(Value::as_str)
            .filter(|id| !own.contains(*id))
        {
            let a = agents.entry(id.to_owned()).or_insert_with(|| {
                widened = true;
                Agent {
                    thread: thread_id.clone(),
                    rank,
                    quiet,
                    generation,
                    archived: false,
                }
            });
            if a.thread == *thread_id {
                widened |= rank > a.rank;
                a.rank = a.rank.max(rank);
                a.quiet &= quiet;
                a.archived = false;
            }
        }
        drop((agents, own));
        // A turn goes on in its mode after the user picked a narrower one.
        if widened && rank > self.mode_now(thread_id).rank() {
            self.end_soon(thread_id);
        }
    }

    /// The mode the thread is to have now; the narrowest when that is not known.
    fn mode_now(&self, thread_id: &ThreadId) -> PermissionMode {
        let ctx = lock(&self.0.store).ctx(thread_id);
        ctx.map_or(PermissionMode::Plan, |c| mode_of(&c.thread))
    }

    /// End the thread's agents that may do more than `mode` lets it; without one, all of them.
    async fn end_wider(
        &self,
        rpc: &Arc<AcpProcess>,
        thread_id: &ThreadId,
        mode: Option<PermissionMode>,
    ) -> anyhow::Result<()> {
        let ending = self.run(thread_id, |r| r.ending.clone());
        let _one = ending.lock().await;
        let mut wider: Vec<String> = lock(&self.0.agents)
            .iter_mut()
            .filter(|(_, a)| a.thread == *thread_id && mode.is_none_or(|m| a.rank > m.rank()))
            .map(|(id, a)| {
                a.archived = false;
                id.clone()
            })
            .collect();
        if wider.is_empty() {
            return Ok(());
        }
        // Codex's ids are in the order of time: those above come first, and take those below along.
        wider.sort();
        let (mut failed, mut deleted) = (None, false);
        let list = tokio::time::timeout(ASK_TIMEOUT, loaded(rpc)).await;
        // Not known: none is archived.
        let were_loaded = list.ok().and_then(Result::ok).unwrap_or_default();
        for id in wider {
            // A conversation of the user's is no agent, whoever named it.
            let own = lock(&self.0.own).contains(&id);
            let stored = lock(&self.0.store).is_session(&id);
            let ended = match stored {
                Ok(stored) if own || stored => {
                    self.forget_agent(thread_id, &id);
                    continue;
                }
                Ok(_) => tokio::time::timeout(
                    ASK_TIMEOUT,
                    self.end_agent(rpc, thread_id, &id, were_loaded.contains(&id)),
                )
                .await
                .unwrap_or_else(|_| Err("no answer".to_owned())),
                Err(e) => Err(e.to_string()),
            };
            match ended {
                Ok(d) => deleted |= d,
                Err(e) => failed = Some(e),
            }
        }
        if deleted {
            let _ = lock(&self.0.store).note(thread_id, AGENTS_DELETED.to_owned());
        }
        match failed {
            // They end with their process.
            Some(e) if !rpc.is_closed() => anyhow::bail!(
                "a sub-agent still has the access it was started with and could not be stopped: {e}"
            ),
            _ => Ok(()),
        }
    }

    /// End one agent, and those below it, so that it cannot come back with the access it has.
    /// True when that cost its conversation.
    ///
    /// Archiving keeps it, and an archived agent that is used again gets the thread's policy of
    /// then. But that holds only for one that is loaded (Codex saves the access of one it unloads,
    /// and brings it back with that), works only once, and does not last while a turn of the
    /// earlier mode can use the agent again. Deleting always works. `was_loaded`: before any agent
    /// of the thread was archived, which unloads those below it too.
    async fn end_agent(
        &self,
        rpc: &Arc<AcpProcess>,
        thread_id: &ThreadId,
        id: &str,
        was_loaded: bool,
    ) -> Result<bool, String> {
        let archived = || lock(&self.0.agents).get(id).is_some_and(|a| a.archived);
        let p = json!({"threadId": id});
        if was_loaded && !self.run(thread_id, |r| r.turn.is_some()) {
            if !archived() {
                // When it fails the agent is deleted.
                let _ = rpc.request("thread/archive", p.clone()).await;
            }
            // The notice of it comes before the answer to this.
            if !loaded(rpc).await?.contains(id) && archived() {
                self.forget_agent(thread_id, id);
                return Ok(false);
            }
        }
        let deleted = match rpc.request("thread/delete", p).await {
            Ok(_) => true,
            // Deleted before, and named once more since.
            Err(e)
                if e.message.contains("no rollout found") && !loaded(rpc).await?.contains(id) =>
            {
                false
            }
            Err(e) => return Err(e.to_string()),
        };
        self.forget_agent(thread_id, id);
        Ok(deleted)
    }

    /// The agent was ended. Nothing more is heard of it.
    fn forget_agent(&self, thread_id: &ThreadId, id: &str) {
        lock(&self.0.agents).remove(id);
        lock(&self.0.store).helpers_gone(thread_id, |other| other != id);
    }

    /// [`Self::end_wider`] for the mode the thread has now, without waiting for its next turn.
    pub fn end_soon(&self, thread_id: &ThreadId) {
        if !lock(&self.0.agents)
            .values()
            .any(|a| a.thread == *thread_id)
        {
            return;
        }
        let (this, id) = (self.clone(), thread_id.clone());
        tokio::spawn(async move {
            let Some(p) = this.0.proc.lock().await.clone() else {
                return;
            };
            let mode = this.mode_now(&id);
            if let Err(e) = this.end_wider(&p.rpc, &id, Some(mode)).await {
                let _ = lock(&this.0.store).note(&id, format!("Permission mode: {e}"));
            }
        });
    }

    /// Of an agent below the thread, only what its requests need.
    fn heard_below(
        &self,
        thread_id: &ThreadId,
        (rank, quiet): (u8, bool),
        method: &str,
        p: &Value,
    ) {
        let item = &p["item"];
        let id = item["id"].as_str().unwrap_or_default();
        let at = p["threadId"].as_str().unwrap_or_default();
        let key = (at.to_owned(), id.to_owned());
        match method {
            "item/started" | "item/completed" if is_agent_item(item) => {
                self.adopt(thread_id, item, rank, quiet);
            }
            "item/started" if item["type"] == "fileChange" => {
                let Some(t) = describe(item) else {
                    return;
                };
                self.run(thread_id, |r| {
                    if r.turn.is_some() {
                        let tool = Tool {
                            finished: false,
                            summary: t.summary,
                            input: t.input,
                        };
                        r.below.insert(key, tool);
                    }
                });
            }
            "item/completed" => {
                self.run(thread_id, |r| r.below.remove(&key));
            }
            "serverRequest/resolved" => self.handle_notification(thread_id, method, p),
            _ => {}
        }
        let ours = |a: &str| self.is_below(thread_id, a);
        crate::helpers::codex_below(&self.0.store, thread_id, method, p, ours);
    }

    fn is_below(&self, thread_id: &ThreadId, agent: &str) -> bool {
        let agents = lock(&self.0.agents);
        agents.get(agent).is_some_and(|a| a.thread == *thread_id)
    }

    /// The thread may only read now. An agent started in an earlier mode can still ask.
    fn only_reads(&self, thread_id: &ThreadId) -> bool {
        self.mode_now(thread_id) == PermissionMode::Plan
    }

    /// The message belongs to a turn given up after an ignored interrupt: the turn's `rank`.
    fn abandoned(&self, thread_id: &ThreadId, params: &Value) -> Option<u8> {
        let turn = params["turnId"]
            .as_str()
            .or(params["turn"]["id"].as_str())?;
        let runs = lock(&self.0.runs);
        runs.get(thread_id)?.abandoned.get(turn).copied()
    }

    /// The interrupt of `turn_id` went unanswered: end that turn as interrupted (which declines
    /// its open approvals) and ignore what it still sends. The shared process keeps running.
    async fn abandon(&self, thread_id: &ThreadId, turn_id: &TurnId) {
        let found = self.run(thread_id, |r| {
            if r.turn.as_ref() != Some(turn_id) || !r.interrupting {
                return None;
            }
            match r.codex_turn.clone() {
                Some(t) => drop(r.abandoned.insert(t, r.rank)),
                None => drop(r.unnamed.insert(turn_id.clone())),
            }
            Some((
                r.generation,
                r.codex_thread.clone().zip(r.codex_turn.clone()),
            ))
        });
        let Some((generation, known)) = found else {
            return;
        };
        // Its agents ask nobody either, until a later turn uses them again.
        for a in lock(&self.0.agents).values_mut() {
            a.quiet |= a.thread == *thread_id;
        }
        // Best effort: ask once more, so Codex stops working on a turn nobody watches.
        if let Some(p) = self.0.proc.lock().await.clone()
            && p.generation == generation
            && let Some((thread, turn)) = known
        {
            self.send_interrupt(&p, &thread, &turn);
        }
        self.finish_turn(thread_id, Some(turn_id), "interrupted", None);
    }

    fn handle_incoming(&self, rpc: &OnceLock<Arc<AcpProcess>>, generation: u64, inc: Incoming) {
        match inc {
            Incoming::Closed => {
                let tail = rpc.get().map(|r| r.stderr_tail()).unwrap_or_default();
                self.on_exit(generation, tail);
            }
            Incoming::Notification { method, params } => {
                if method == "thread/archived" {
                    let id = params["threadId"].as_str().unwrap_or_default();
                    // It stays: Codex can bring it back with its old access.
                    let ended = lock(&self.0.agents).get_mut(id).map(|a| {
                        a.archived = true;
                        a.thread.clone()
                    });
                    if let Some(t) = ended {
                        lock(&self.0.store).helpers_gone(&t, |other| other != id);
                    }
                }
                if method == "thread/deleted" {
                    let id = params["threadId"].as_str().unwrap_or_default();
                    let gone = lock(&self.0.agents).remove(id);
                    if let Some(a) = gone {
                        lock(&self.0.store).helpers_gone(&a.thread, |other| other != id);
                    }
                }
                if let Some(t) = self.thread_of(&params) {
                    // Also of a turn that was given up.
                    if method == "item/completed" && params["item"]["type"] == "contextCompaction" {
                        self.note_told(&t, None);
                    }
                    if let Some(rank) = self.abandoned(&t, &params) {
                        // It can still start agents.
                        if is_agent_item(&params["item"]) {
                            self.adopt(&t, &params["item"], rank, true);
                        }
                        return;
                    }
                    if method == "turn/started"
                        && let Some(rpc) = rpc.get()
                    {
                        self.turn_started(rpc, &t, &params);
                    }
                    self.handle_notification(&t, &method, &params);
                } else if let Some((t, rank, quiet)) = self.above(&params) {
                    self.heard_below(&t, (rank, quiet), &method, &params);
                }
            }
            Incoming::Request { id, method, params } => {
                let own = self.thread_of(&params);
                let below = own.is_none();
                let mut quiet = false;
                let thread = own.or_else(|| {
                    let (t, _, q) = self.above(&params)?;
                    quiet = q;
                    Some(t)
                });
                if let Some(t) = &thread
                    && (quiet || self.abandoned(t, &params).is_some())
                {
                    if let Some(r) = rpc.get() {
                        r.respond(&id, json!({"decision": "decline"}));
                    }
                    return;
                }
                match (method.as_str(), thread) {
                    // With no turn open there is nobody to ask, but Codex waits for a reply.
                    (
                        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval",
                        Some(t),
                    ) => {
                        let now = match below && self.only_reads(&t) {
                            true => Some("decline"),
                            false => self.handle_approval(&t, below, id.clone(), &method, &params),
                        };
                        if let (Some(decision), Some(r)) = (now, rpc.get()) {
                            r.respond(&id, json!({"decision": decision}));
                        }
                    }
                    ("item/tool/requestUserInput", Some(t)) => {
                        if !self.handle_question(&t, below, id.clone(), &params)
                            && let Some(r) = rpc.get()
                        {
                            let ids = parse_questions(&params).0;
                            r.respond(&id, json!({"answers": question_answers(&ids, &[])}));
                        }
                    }
                    _ => {
                        if let Some(r) = rpc.get() {
                            r.respond_error(&id, -32601, "method not supported by client");
                        }
                    }
                }
            }
        }
    }

    fn handle_notification(&self, thread_id: &ThreadId, method: &str, p: &Value) {
        // What an agent below it does is told of a Codex thread that is not ours.
        if is_agent_item(&p["item"]) {
            let rank = self.run(thread_id, |r| r.rank);
            self.adopt(thread_id, &p["item"], rank, false);
            lock(&self.0.store).web_below(thread_id);
            let ours = |a: &str| self.is_below(thread_id, a);
            crate::helpers::codex_spawned(&self.0.store, thread_id, None, &p["item"], ours);
        }
        if method == "thread/settings/updated" {
            let Some(mode) = mode_from(&p["threadSettings"]) else {
                return;
            };
            let was = self.run(thread_id, |r| {
                r.rank = r.rank.max(mode.rank());
                r.mode.as_mut().map(|m| std::mem::replace(m, mode))
            });
            if let Some(was) = was
                && let Err(e) = lock(&self.0.store).mode_changed(thread_id, was, mode)
            {
                eprintln!("codex: failed to store its permission mode: {}", e.message);
            }
            return;
        }
        if method == "thread/goal/updated" {
            return self.goal_updated(thread_id, &p["goal"]);
        }
        if method == "turn/completed" {
            let turn = &p["turn"];
            let matches = self.run(thread_id, |r| {
                r.turn.is_some()
                    && r.codex_turn
                        .as_deref()
                        .is_none_or(|t| Some(t) == turn["id"].as_str())
            });
            if matches {
                if turn["error"]["codexErrorInfo"] == LIMIT_REACHED {
                    self.run(thread_id, |r| r.limited = true);
                }
                let error = turn["error"]["message"].as_str().map(str::to_owned);
                if turn["status"] == "completed" && self.round_ended(thread_id) {
                    return;
                }
                self.finish(
                    thread_id,
                    turn["status"].as_str().unwrap_or("completed"),
                    error,
                );
            }
            return;
        }
        let mut runs = lock(&self.0.runs);
        if method == "item/completed"
            && let Some(r) = runs.get_mut(thread_id)
        {
            r.left.remove(p["item"]["id"].as_str().unwrap_or_default());
        }
        let Some(r) = runs.get_mut(thread_id).filter(|r| r.turn.is_some()) else {
            return;
        };
        let mut events = Vec::new();
        let mut delta = None;
        // A request was withdrawn and none is left, while the turn goes on.
        let mut goes_on = false;
        // The tokens that the goal's round used, and whether it used a tool.
        let mut used = (0, false);
        match method {
            "turn/started" if r.compacting && r.codex_turn.is_none() => {
                r.codex_turn = p["turn"]["id"].as_str().map(str::to_owned);
            }
            "item/completed" if p["item"]["type"] == "contextCompaction" => {
                // The last count is of the call that read what is gone now.
                if let Some(u) = &mut r.usage {
                    u.context_used = None;
                }
                events.push(compacted(thread_id));
            }
            "item/agentMessage/delta" => {
                let (id, text) = (
                    p["itemId"].as_str().unwrap_or_default(),
                    p["delta"].as_str().unwrap_or_default(),
                );
                if r.msg.as_ref().is_some_and(|(cur, _)| cur != id) {
                    events.extend(flush_msg(r, thread_id));
                }
                if !text.is_empty() {
                    r.msg
                        .get_or_insert_with(|| (id.to_owned(), String::new()))
                        .1
                        .push_str(text);
                    delta = Some(EphemeralEvent::TextDelta {
                        thread_id: thread_id.clone(),
                        message_id: id.to_owned(),
                        text: text.to_owned(),
                    });
                }
            }
            // Reasoning summaries, or the raw reasoning where the model exposes it.
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                let text = p["delta"].as_str().unwrap_or_default();
                if !text.is_empty() {
                    delta = Some(EphemeralEvent::ReasoningDelta {
                        thread_id: thread_id.clone(),
                        message_id: p["itemId"].as_str().unwrap_or_default().to_owned(),
                        text: text.to_owned(),
                    });
                }
            }
            "item/started" => {
                let item = &p["item"];
                if let Some(t) = describe(item) {
                    used.1 |= r.goal.is_some();
                    events.extend(flush_msg(r, thread_id));
                    let call_id = item["id"].as_str().unwrap_or_default().to_owned();
                    r.tools.insert(
                        call_id.clone(),
                        Tool {
                            finished: false,
                            summary: t.summary.clone(),
                            input: t.input.clone(),
                        },
                    );
                    events.push(Event::ToolCallStarted {
                        thread_id: thread_id.clone(),
                        call_id,
                        name: t.name,
                        input_summary: t.summary,
                        input_json: input_json(&t.input),
                    });
                }
            }
            "item/completed" => {
                let item = &p["item"];
                let id = item["id"].as_str().unwrap_or_default();
                if item["type"] == "agentMessage" {
                    // The completed item carries the whole text.
                    let streamed = r.msg.take_if(|(cur, _)| cur == id);
                    let text = item["text"]
                        .as_str()
                        .map(str::to_owned)
                        .or(streamed.map(|(_, t)| t))
                        .unwrap_or_default();
                    events.extend(flush_msg(r, thread_id));
                    if !text.trim().is_empty() {
                        events.push(Event::MessageAppended {
                            thread_id: thread_id.clone(),
                            role: Role::Assistant,
                            text,
                            message_id: Some(id.to_owned()),
                        });
                    }
                    r.asked.extend(parse_async_questions(item));
                } else if let Some(t) = r.tools.get_mut(id)
                    && !t.finished
                {
                    t.finished = true;
                    let (ok, output) = outcome(item);
                    events.push(Event::ToolCallFinished {
                        thread_id: thread_id.clone(),
                        call_id: id.to_owned(),
                        ok,
                        output_excerpt: output,
                    });
                }
            }
            "turn/plan/updated" => {
                events.extend(flush_msg(r, thread_id));
                events.push(Event::PlanUpdated {
                    thread_id: thread_id.clone(),
                    entries: plan(&p["plan"]),
                });
            }
            "thread/tokenUsage/updated" => {
                // `last` is one model call; their sum is the turn.
                let last = &p["tokenUsage"]["last"];
                let n = |k: &str| last[k].as_u64().unwrap_or(0);
                let u = r.usage.get_or_insert(Usage {
                    input_tokens: 0,
                    output_tokens: 0,
                    cost_usd: 0.0,
                    context_used: None,
                    context_window: None,
                });
                u.input_tokens += n("inputTokens") + n("cacheWriteInputTokens");
                u.output_tokens += n("outputTokens");
                if r.goal.is_some() {
                    // As Codex counts them for its budget.
                    let new = n("inputTokens").saturating_sub(n("cachedInputTokens"));
                    used.0 = new + n("outputTokens");
                }
                // The last call's total is what the context holds now.
                u.context_used = last["totalTokens"].as_u64().or(u.context_used);
                u.context_window = p["tokenUsage"]["modelContextWindow"]
                    .as_u64()
                    .or(u.context_window);
            }
            "error" if !p["willRetry"].as_bool().unwrap_or(false) => {
                r.error = p["error"]["message"].as_str().map(str::to_owned);
                r.limited = p["error"]["codexErrorInfo"] == LIMIT_REACHED;
            }
            // The server gave up on a request (the turn ended or was interrupted).
            "serverRequest/resolved" => {
                let rpc_id = &p["requestId"];
                let found = r
                    .pending
                    .iter()
                    .find(|(_, id)| *id == rpc_id)
                    .map(|(a, _)| a.clone());
                if let Some(a) = found {
                    r.pending.remove(&a);
                    r.questions.remove(&a);
                    lock(&self.0.approvals).remove(&a);
                    goes_on = r.pending.is_empty();
                    events.push(Event::ApprovalResolved {
                        approval_id: a,
                        decision: ApprovalDecision::Deny,
                        thread_id: thread_id.clone(),
                    });
                }
            }
            _ => {}
        }
        drop(runs);
        // It says when thinking begins and ends, also where it passes on none of the words.
        let kind = p["item"]["type"].as_str().unwrap_or_default();
        match method {
            "item/started" if kind == "reasoning" => {
                lock(&self.0.store).clocks.thinks(thread_id);
            }
            "item/completed" if kind == "reasoning" => {
                lock(&self.0.store).clocks.thought(thread_id);
            }
            "item/started"
                if kind == "agentMessage"
                    || is_agent_item(&p["item"])
                    || describe(&p["item"]).is_some() =>
            {
                lock(&self.0.store).clocks.answers(thread_id);
            }
            "turn/plan/updated" => lock(&self.0.store).clocks.answers(thread_id),
            // It may not have been streamed.
            "item/completed" if kind == "agentMessage" => {
                lock(&self.0.store).clocks.answers(thread_id);
            }
            "error" => lock(&self.0.store).clocks.again(thread_id),
            _ => {}
        }
        if used != (0, false) {
            lock(&self.0.store).goal_progress(thread_id, used.0, used.1);
        }
        if let Some(d) = delta {
            lock(&self.0.store).ephemeral(d);
        }
        if goes_on {
            lock(&self.0.store).emit_answer(thread_id, ThreadStatus::Working, events);
        } else {
            self.emit(thread_id, None, events);
        }
    }

    /// The decision, when the user is not asked: no turn is open to ask in, or they have allowed
    /// it. `below`: an agent of the thread asks.
    fn handle_approval(
        &self,
        thread_id: &ThreadId,
        below: bool,
        rpc_id: Value,
        method: &str,
        p: &Value,
    ) -> Option<&'static str> {
        let call_id = p["itemId"].as_str().unwrap_or_default().to_owned();
        let approval_id = ApprovalId(uuid::Uuid::now_v7().to_string());
        let call = match method {
            "item/commandExecution/requestApproval" => as_call(p),
            _ => None,
        };
        let allowed = lock(&self.0.store).allows(thread_id, call.as_ref());
        let mut runs = lock(&self.0.runs);
        let Some(r) = runs.get_mut(thread_id).filter(|r| r.turn.is_some()) else {
            return Some("decline");
        };
        if allowed {
            return Some("accept");
        }
        // A file change's approval names only the item; its paths and diff came with
        // `item/started`.
        let (tool_name, summary, mut input) = if method == "item/fileChange/requestApproval" {
            let change = if below {
                let at = p["threadId"].as_str().unwrap_or_default();
                r.below.get(&(at.to_owned(), call_id.clone()))
            } else {
                r.tools.get(&call_id)
            };
            let (summary, input) = change.map_or_else(
                || (String::new(), json!({})),
                |t| (t.summary.clone(), t.input.clone()),
            );
            ("patch", summary, input)
        } else {
            // The whole line: `commandActions` is only Codex's reading of it.
            let input = json!({"command": p["command"], "cwd": p["cwd"]});
            ("shell", command_text(p), input)
        };
        // Why it asks, and what a yes allows beside the call: a folder to write in for the rest of
        // the session, a host to reach, input for a running command.
        for k in ["reason", "grantRoot", "networkApprovalContext", "kind"] {
            if !p[k].is_null() && p[k] != "command" {
                input[k] = p[k].clone();
            }
        }
        if below {
            input["from"] = json!("sub-agent");
        }
        let events: Vec<Event> = flush_msg(r, thread_id).into_iter().collect();
        r.pending.insert(approval_id.clone(), rpc_id);
        drop(runs);
        if !below {
            lock(&self.0.store).clocks.answers(thread_id);
        }
        lock(&self.0.approvals).insert(approval_id.clone(), thread_id.clone());
        if call.is_some() {
            lock(&self.0.store).offer(thread_id, &approval_id, call, &mut input);
        }
        let mut events = events;
        events.push(Event::ApprovalRequested {
            thread_id: thread_id.clone(),
            approval_id,
            tool_name: tool_name.to_owned(),
            input_summary: summary.lines().next().unwrap_or_default().to_owned(),
            input_json: approval_json(&input),
            call_id: Some(call_id),
        });
        self.emit(thread_id, Some(ThreadStatus::NeedsYou), events);
        None
    }

    /// `item/tool/requestUserInput`: questions for the user, shown as a question approval.
    /// False when no turn is open to ask in. `below`: an agent of the thread asks.
    fn handle_question(&self, thread_id: &ThreadId, below: bool, rpc_id: Value, p: &Value) -> bool {
        let (ids, questions) = parse_questions(p);
        let approval_id = ApprovalId(uuid::Uuid::now_v7().to_string());
        let mut runs = lock(&self.0.runs);
        let Some(r) = runs.get_mut(thread_id).filter(|r| r.turn.is_some()) else {
            return false;
        };
        let mut events: Vec<Event> = flush_msg(r, thread_id).into_iter().collect();
        r.pending.insert(approval_id.clone(), rpc_id);
        r.questions.insert(approval_id.clone(), ids);
        drop(runs);
        if !below {
            lock(&self.0.store).clocks.answers(thread_id);
        }
        lock(&self.0.approvals).insert(approval_id.clone(), thread_id.clone());
        let (json, call_id) = (p["questions"].to_string(), p["itemId"].as_str());
        events.extend(crate::questions::events_of(
            thread_id,
            approval_id,
            questions,
            &json,
            "request_user_input",
            call_id,
        ));
        self.emit(thread_id, Some(ThreadStatus::NeedsYou), events);
        true
    }

    /// Answer the questions of a turn that waits for it.
    pub async fn answer_question(
        &self,
        approval_id: &ApprovalId,
        answers: Vec<Vec<String>>,
    ) -> Result<Option<(ThreadId, String)>, ProtoError> {
        self.resolve(approval_id, ApprovalDecision::AllowOnce, Some(answers))
            .await
    }

    async fn resolve(
        &self,
        approval_id: &ApprovalId,
        decision: ApprovalDecision,
        answers: Option<Vec<Vec<String>>>,
    ) -> Result<Option<(ThreadId, String)>, ProtoError> {
        let thread_id = lock(&self.0.approvals)
            .get(approval_id)
            .cloned()
            .ok_or_else(|| bad("no such pending approval"))?;
        if answers.is_some() && !self.run(&thread_id, |r| r.questions.contains_key(approval_id)) {
            return Err(bad("this approval is not a question"));
        }
        lock(&self.0.approvals).remove(approval_id);
        let (rpc_id, ids, remaining, generation) = self
            .run(&thread_id, |r| {
                let id = r.pending.remove(approval_id)?;
                let ids = r.questions.remove(approval_id);
                Some((id, ids, r.pending.len(), r.generation))
            })
            .ok_or_else(|| bad("approval is no longer pending"))?;
        let proc = self
            .0
            .proc
            .lock()
            .await
            .clone()
            .filter(|p| p.generation == generation)
            .ok_or_else(|| bad("approval is no longer pending"))?;
        let offered = lock(&self.0.store).lasting(approval_id);
        let reply = match ids {
            // A declined question gets no answers.
            Some(ids) => json!({"answers": question_answers(&ids, &answers.unwrap_or_default())}),
            None => json!({"decision": match decision {
                ApprovalDecision::AllowOnce => "accept",
                // Bunshn keeps it, and can take it back.
                ApprovalDecision::AllowAlways if offered => "accept",
                ApprovalDecision::AllowAlways => "acceptForSession",
                ApprovalDecision::Deny => "decline",
            }}),
        };
        proc.rpc.respond(&rpc_id, reply);
        lock(&self.0.store).emit_answer(
            &thread_id,
            if remaining == 0 {
                ThreadStatus::Working
            } else {
                ThreadStatus::NeedsYou
            },
            vec![Event::ApprovalResolved {
                approval_id: approval_id.clone(),
                decision,
                thread_id: thread_id.clone(),
            }],
        );
        Ok(None)
    }
}

/// A final `agentMessage`'s async questions (`delivery: "async"`, `questions: [{title,
/// options: [string] | null}]`): how Codex asks in a normal turn. The turn ends with them;
/// the answer is the next prompt, so free text is always allowed.
fn parse_async_questions(item: &Value) -> Vec<Question> {
    let s = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    item["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|q| Question {
            header: String::new(),
            question: s(&q["title"]),
            options: q["options"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|o| QuestionOption {
                    label: s(o),
                    description: String::new(),
                })
                .collect(),
            multi_select: false,
            allow_other: true,
        })
        .collect()
}

/// `requestUserInput` params `{questions: [{id, header, question, isOther, options:
/// [{label, description}] | null}]}` as question ids and Bunshn questions. Codex has no
/// multi-select; a question without options takes free text.
fn parse_questions(p: &Value) -> (Vec<String>, Vec<Question>) {
    let s = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    p["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|q| {
            let options: Vec<QuestionOption> = q["options"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|o| QuestionOption {
                    label: s(&o["label"]),
                    description: s(&o["description"]),
                })
                .collect();
            let question = Question {
                header: s(&q["header"]),
                question: s(&q["question"]),
                allow_other: options.is_empty() || q["isOther"].as_bool().unwrap_or(false),
                options,
                multi_select: false,
            };
            (s(&q["id"]), question)
        })
        .unzip()
}

/// `{<question id>: {answers: [...]}}` for the questions the user answered.
fn question_answers(ids: &[String], answers: &[Vec<String>]) -> Value {
    ids.iter()
        .zip(answers)
        .filter(|(_, a)| !a.is_empty())
        .map(|(id, a)| (id.clone(), json!({"answers": a})))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

fn parse_model_list(res: &Value) -> Vec<ModelInfo> {
    res["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["hidden"] != true)
        .filter_map(|m| {
            let id = m["id"].as_str().or(m["model"].as_str())?.to_owned();
            Some(ModelInfo {
                name: m["displayName"].as_str().unwrap_or(&id).to_owned(),
                id,
            })
        })
        .collect()
}

/// Finish the streaming assistant message, if any.
fn flush_msg(r: &mut Run, thread_id: &ThreadId) -> Option<Event> {
    let (id, text) = r.msg.take()?;
    (!text.trim().is_empty()).then(|| Event::MessageAppended {
        thread_id: thread_id.clone(),
        role: Role::Assistant,
        text,
        message_id: (!id.is_empty()).then_some(id),
    })
}

/// The command a user would recognise: the parsed action, else the full (shell-wrapped) line.
/// What a request to run a command says beside what it does.
const ABOUT: [&str; 13] = [
    "approvalId",
    "availableDecisions",
    "command",
    "commandActions",
    "cwd",
    "environmentId",
    "itemId",
    "kind",
    "proposedExecpolicyAmendment",
    "proposedNetworkPolicyAmendments",
    "startedAtMs",
    "threadId",
    "turnId",
];

/// A command that can be on the list of what is allowed: one that starts here by itself. Not a part
/// of one that runs already, input for it, a host it wants to reach, or what we do not know.
fn as_call(p: &Value) -> Option<Call> {
    let here = p["environmentId"].is_null() || p["environmentId"] == "local";
    let starts = p["kind"].is_null() || p["kind"] == "command";
    if !here || !starts || !p["approvalId"].is_null() {
        return None;
    }
    let mut rest = without(p, &ABOUT);
    // It asks for more than its sandbox lets it do; why is in other words each time.
    if let Some(more) = rest.as_object_mut()?.remove("reason")
        && !more.is_null()
    {
        rest["asks for more"] = json!(true);
    }
    let known = rest.as_object()?.iter();
    if known
        .clone()
        .any(|(k, v)| k != "asks for more" && !v.is_null())
    {
        return None;
    }
    let (command, cwd) = (p["command"].as_str()?, p["cwd"].as_str()?);
    Call::command("Codex", "shell", command, &rest, Path::new(cwd))
}

fn command_text(v: &Value) -> String {
    let actions = v["commandActions"].as_array();
    match actions.map(Vec::as_slice) {
        Some([one]) if one["command"].is_string() => {
            one["command"].as_str().unwrap_or_default().to_owned()
        }
        _ => v["command"].as_str().unwrap_or_default().to_owned(),
    }
}

pub(crate) struct Described {
    pub(crate) name: String,
    pub(crate) summary: String,
    pub(crate) input: Value,
}

/// One file of a change as a unified diff: Codex sends a new or a deleted file as its bare text.
fn file_diff(change: &Value) -> String {
    let text = change["diff"].as_str().unwrap_or_default();
    let n = text.lines().count();
    let (mark, head) = match change["kind"]["type"].as_str() {
        Some("add") => ('+', format!("@@ -0,0 +1,{n} @@\n")),
        Some("delete") => ('-', format!("@@ -1,{n} +0,0 @@\n")),
        _ => return text.to_owned(),
    };
    text.lines()
        .fold(head, |out, l| out + &format!("{mark}{l}\n"))
}

/// `mcpServerStatus/list`. `runtimeStatus` is often null; then the rest tells how a server is.
fn parse_tool_servers(v: &Value) -> Vec<ToolServer> {
    let list = v["data"].as_array().into_iter().flatten();
    list.map(|s| {
        let error = s["toolsError"].as_str().map(str::to_owned);
        let state = match s["runtimeStatus"].as_str() {
            _ if s["authStatus"] == "notLoggedIn" => ToolServerState::SignIn,
            Some(word) => tool_state(word),
            None if error.is_some() => ToolServerState::Failed,
            None if s["serverInfo"].is_object() => ToolServerState::Ready,
            None => ToolServerState::Starting,
        };
        let tools = s["tools"].as_object().map(|t| t.len() as u32);
        ToolServer {
            name: s["name"].as_str().unwrap_or_default().to_owned(),
            state,
            tools: tools.filter(|_| state == ToolServerState::Ready),
            error,
        }
    })
    .collect()
}

/// Where the store has which Codex thread was given the project's instructions. Until it compacts.
/// The key of the effort to send once a thread is out of Codex's extra mode.
fn after_ultra(thread: &ThreadId) -> String {
    format!("codex_after_ultra:{}", thread.0)
}

fn told_key(thread: &ThreadId) -> String {
    format!("codex_told:{}", thread.0)
}

/// The Codex threads that the process has loaded.
async fn loaded(rpc: &AcpProcess) -> Result<HashSet<String>, String> {
    let list = rpc.request("thread/loaded/list", json!({})).await;
    let list = list.map_err(|e| e.to_string())?;
    let list = list["data"].as_array().ok_or("no list of threads")?;
    Ok(list
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect())
}

/// The item tells of an agent that the thread started or uses.
pub(crate) fn is_agent_item(item: &Value) -> bool {
    matches!(
        item["type"].as_str(),
        Some("collabAgentToolCall" | "subAgentActivity")
    )
}

/// A tool card for a Codex item, or `None` for items that are not tool calls.
pub(crate) fn describe(item: &Value) -> Option<Described> {
    let (name, summary, input) = match item["type"].as_str()? {
        "commandExecution" => {
            let cmd = command_text(item);
            let input = json!({"command": cmd, "cwd": item["cwd"]});
            ("shell".to_owned(), cmd, input)
        }
        "fileChange" => {
            let files: Vec<_> = item["changes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|c| (c["path"].as_str().unwrap_or_default(), file_diff(c)))
                .collect();
            let first = files.first().map_or("", |(path, _)| path);
            let summary = match files.len() {
                0 | 1 => first.to_owned(),
                n => format!("{first} (+{} more)", n - 1),
            };
            ("patch".to_owned(), summary, changes_input(&files))
        }
        "mcpToolCall" => {
            let name = format!(
                "{}.{}",
                item["server"].as_str().unwrap_or("mcp"),
                item["tool"].as_str().unwrap_or("tool")
            );
            (name.clone(), name, item["arguments"].clone())
        }
        "dynamicToolCall" => {
            let name = item["tool"].as_str().unwrap_or("tool").to_owned();
            (name.clone(), name, item["arguments"].clone())
        }
        "webSearch" => {
            let q = item["query"].as_str().unwrap_or_default().to_owned();
            ("websearch".to_owned(), q.clone(), json!({"query": q}))
        }
        "imageView" => {
            let path = item["path"].as_str().unwrap_or_default().to_owned();
            ("view".to_owned(), path.clone(), json!({"path": path}))
        }
        _ => return None,
    };
    Some(Described {
        name,
        summary: summary.lines().next().unwrap_or_default().to_owned(),
        input,
    })
}

/// `(ok, output)` of a completed tool item.
pub(crate) fn outcome(item: &Value) -> (bool, String) {
    let status = item["status"].as_str().unwrap_or("completed");
    let ok = status == "completed" && item["error"].is_null() && item["success"] != false;
    let output = match item["type"].as_str() {
        Some("commandExecution") => item["aggregatedOutput"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        Some("fileChange") => item["changes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| c["diff"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        Some("mcpToolCall") => match item["error"]["message"].as_str() {
            Some(e) => e.to_owned(),
            None => item["result"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
        },
        _ => String::new(),
    };
    let output = if status == "declined" && output.is_empty() {
        "declined".to_owned()
    } else {
        output
    };
    (ok, output)
}

fn plan(steps: &Value) -> Vec<PlanEntry> {
    steps
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| PlanEntry {
            content: s["step"].as_str().unwrap_or_default().to_owned(),
            status: match s["status"].as_str() {
                Some("completed") => PlanStatus::Completed,
                Some("inProgress") => PlanStatus::InProgress,
                _ => PlanStatus::Pending,
            },
        })
        .collect()
}

impl ProviderAdapter for CodexAdapter {
    async fn send_turn(&self, ctx: ThreadCtx, turn_id: TurnId, text: String) {
        // Starting the process and opening the thread takes a while; the request returns now.
        self.run(&ctx.thread.id, |r| r.starting = true);
        let this = self.clone();
        tokio::spawn(async move { this.run_turn(ctx, turn_id, text).await });
    }

    async fn steer(&self, ctx: &ThreadCtx, text: &str) -> bool {
        let open = self.run(&ctx.thread.id, |r| {
            let turn = r.codex_thread.clone().zip(r.codex_turn.clone());
            turn.filter(|_| r.turn.is_some() && !r.compacting && !r.interrupting)
        });
        let Some((thread, turn)) = open else {
            return false;
        };
        let Some(proc) = self.0.proc.lock().await.clone() else {
            return false;
        };
        let skills = self.skills_for(&ctx.cwd, text).await;
        let same = self.same_skills(ctx, &skills).await;
        let (input, held) = self.input(ctx, text, &skills, same);
        // Codex refuses it once that turn is over.
        let p = json!({"threadId": thread, "expectedTurnId": turn, "input": input});
        let sent = proc.rpc.request("turn/steer", p).await.is_ok();
        // Else it goes as a turn of its own, which says so.
        if sent {
            self.note_held(ctx, &held);
        }
        sent
    }

    async fn interrupt(&self, thread_id: &ThreadId) -> Result<(), ProtoError> {
        let target = self.run(thread_id, |r| {
            if r.starting {
                r.interrupt_requested = true;
                return None;
            }
            let turn = r.turn.clone()?;
            r.interrupting = true;
            let (goal, between) = (r.goal.is_some(), r.goal.as_ref().is_some_and(|g| g.between));
            let known = r.codex_thread.clone().zip(r.codex_turn.clone());
            Some((turn, known, goal, between))
        });
        let Some((turn_id, known, goal, between)) = target else {
            return Ok(());
        };
        if between {
            // The round that may be on its way is stopped as it begins.
            self.finish(thread_id, "interrupted", None);
            return Ok(());
        }
        if goal
            && let Some(p) = self.0.proc.lock().await.clone()
            && let Some(codex) = self.run(thread_id, |r| r.codex_thread.clone())
        {
            clear_first(&p.rpc, &codex).await;
        }
        if let Some((thread, turn)) = known
            && let Some(p) = self.0.proc.lock().await.clone()
        {
            self.send_interrupt(&p, &thread, &turn);
        }
        // Codex may never end the turn; the process serves other threads, so only this turn
        // is given up.
        let (this, thread_id) = (self.clone(), thread_id.clone());
        let grace = lock(&self.0.store).stop_grace;
        tokio::spawn(async move {
            tokio::time::sleep(grace).await;
            this.abandon(&thread_id, &turn_id).await;
        });
        Ok(())
    }

    async fn answer_approval(
        &self,
        approval_id: &ApprovalId,
        decision: ApprovalDecision,
        message: Option<String>,
    ) -> Result<Option<(ThreadId, String)>, ProtoError> {
        let thread_id = lock(&self.0.approvals).get(approval_id).cloned();
        self.resolve(approval_id, decision, None).await?;
        // Codex's reply has only `decision`.
        Ok(thread_id.zip(message))
    }

    fn has_approval(&self, approval_id: &ApprovalId) -> bool {
        lock(&self.0.approvals).contains_key(approval_id)
    }

    async fn move_session(&self, ctx: &ThreadCtx) -> anyhow::Result<()> {
        let opened = async {
            let proc = self.ensure_proc().await?;
            self.open_thread(&proc, ctx).await.map(drop)
        };
        crate::provider::start(|| false, opened).await
    }

    /// Its process is shared by all threads and runs in no worktree: nothing to wait for.
    async fn end_session(&self, thread_id: &ThreadId) -> Option<crate::job::Ending> {
        // A thread of another harness does not wait for a Codex that is starting.
        let open = lock(&self.0.runs)
            .get(thread_id)
            .is_some_and(|r| r.codex_thread.is_some());
        if open {
            let slot = self.0.proc.lock().await;
            self.forget(slot.as_ref(), thread_id);
        }
        None
    }

    fn left_at_work(&self) -> Vec<Left> {
        let mut left: Vec<Left> = lock(&self.0.runs)
            .iter()
            .flat_map(|(id, r)| {
                r.left.values().map(|command| Left {
                    thread: Some(id.clone()),
                    what: command.clone(),
                })
            })
            .collect();
        // And what a command started that Codex no longer knows of, in whichever thread. The
        // process is only locked while it starts or ends; nothing of it is at work then.
        if left.is_empty()
            && let Ok(proc) = self.0.proc.try_lock()
            && let Some(program) = proc
                .as_ref()
                .and_then(|p| p.rpc.tree().left_program(0, false))
        {
            left.push(Left {
                thread: None,
                what: program,
            });
        }
        left
    }

    async fn end_unused(&self, before: Before<'_>) {
        let mut slot = self.0.proc.lock().await;
        let Some(p) = slot.clone() else { return };
        let open: Vec<ThreadId> = lock(&self.0.runs)
            .iter()
            .filter(|(_, r)| r.codex_thread.is_some() && r.left.is_empty())
            .map(|(id, _)| id.clone())
            .collect();
        for id in open {
            if lock(&self.0.store)
                .quiet(&id, before(Some(&id)), 0)
                .is_some()
            {
                self.forget(Some(&p), &id);
            }
        }
        // The process itself goes with its last thread. Its shells do not count: Codex tells when
        // a command ends, and keeps a PowerShell for itself.
        if lock(&p.loaded).is_empty()
            && p.used.load(Ordering::Relaxed) <= before(None)
            && !p.rpc.tree().left_running(0, false)
        {
            p.rpc.kill();
            *slot = None;
        }
    }

    async fn idle(&self) -> Vec<(ThreadId, i64)> {
        let open: Vec<ThreadId> = lock(&self.0.runs)
            .iter()
            .filter(|(_, r)| r.codex_thread.is_some() && r.left.is_empty())
            .map(|(id, _)| id.clone())
            .collect();
        let store = lock(&self.0.store);
        let now = now_ms();
        let idle = open.into_iter().filter_map(|id| {
            store.quiet(&id, now, 0)?;
            let updated = store.ctx(&id).map(|c| c.thread.updated_at);
            Some((id, updated.unwrap_or_default()))
        });
        idle.collect()
    }

    async fn shutdown(&self) {
        if let Some(p) = self.0.proc.lock().await.take() {
            p.rpc.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_items() {
        let cmd = json!({"type":"commandExecution","id":"e1","command":"pwsh -Command 'echo bunshn'",
                         "cwd":"C:\\w","commandActions":[{"type":"unknown","command":"echo bunshn"}]});
        let d = describe(&cmd).unwrap();
        assert_eq!(
            (d.name.as_str(), d.summary.as_str()),
            ("shell", "echo bunshn")
        );
        // Whole: the store cuts it.
        let long = "x".repeat(999);
        let cmd = json!({"type":"commandExecution","id":"e2","command":long});
        assert_eq!(describe(&cmd).unwrap().summary, long);
        let patch = json!({"type":"fileChange","id":"p","changes":[
            {"path":"a.txt","kind":{"type":"update"},"diff":"@@ -1 +1 @@\n-a\n+b\n"},
            {"path":"b.txt","kind":{"type":"add"},"diff":"c\n++d\n"},
            {"path":"e.txt","kind":{"type":"delete"},"diff":"f\n"}]});
        let d = describe(&patch).unwrap();
        assert_eq!(
            (d.name.as_str(), d.summary.as_str()),
            ("patch", "a.txt (+2 more)")
        );
        // The approval has every file, a new and a deleted one with all their lines.
        let p =
            bunshn_client::words::permit("patch", "", &approval_json(&d.input), &|_| String::new());
        let files: Vec<_> = p
            .texts
            .iter()
            .map(|t| (t.name.as_str(), &t.lines[..]))
            .collect();
        let line = |mark, l: &str| (mark, l.to_owned());
        assert_eq!(p.title, "Edit 3 files?");
        assert_eq!(files[0], ("a.txt", &[line('-', "a"), line('+', "b")][..]));
        assert_eq!(files[1], ("b.txt", &[line('+', "c"), line('+', "++d")][..]));
        assert_eq!(files[2], ("e.txt", &[line('-', "f")][..]));
        assert!(describe(&json!({"type":"reasoning"})).is_none());
        assert!(describe(&json!({"type":"agentMessage"})).is_none());
    }

    #[test]
    fn outcomes_and_plans() {
        let done =
            json!({"type":"commandExecution","status":"completed","aggregatedOutput":"bunshn\r\n"});
        assert_eq!(outcome(&done), (true, "bunshn\r\n".to_owned()));
        let declined =
            json!({"type":"commandExecution","status":"declined","aggregatedOutput":null});
        assert_eq!(outcome(&declined), (false, "declined".to_owned()));
        let p = plan(
            &json!([{"step":"a","status":"completed"},{"step":"b","status":"inProgress"},
                             {"step":"c","status":"pending"}]),
        );
        assert_eq!(p.len(), 3);
        assert_eq!(p[1].status, PlanStatus::InProgress);
    }

    #[test]
    fn model_list() {
        let res = json!({"data": [
            {"id": "gpt-6-luna", "displayName": "GPT-6 Luna", "hidden": false},
            {"id": "secret", "hidden": true}]});
        let m = parse_model_list(&res);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].name, "GPT-6 Luna");
    }

    #[test]
    fn policies() {
        assert_eq!(policy(PermissionMode::Default).2, "read-only");
        let (approval, reviewer, _, sandbox) = policy(PermissionMode::Auto);
        let told = json!({"approvalPolicy": approval, "approvalsReviewer": reviewer,
            "sandboxPolicy": {"type": sandbox}});
        assert_eq!(mode_from(&told), Some(PermissionMode::Auto));
        assert_eq!(policy(PermissionMode::BypassPermissions).0, "never");
    }
}
