//! Generic Agent Client Protocol provider adapter (see docs/agents/providers/opencode-acp.md): one
//! agent process per active thread, spoken to through [`crate::acp`]. An agent is described by
//! an [`AcpSpec`]; OpenCode is the first.

use std::{
    collections::{HashMap, VecDeque},
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, atomic::AtomicU64},
};

use bunshn_client::words::used_tool;
use bunshn_protocol::{
    AgentInfo, ApprovalDecision, ApprovalId, Effort, EphemeralEvent, Event, GoalStatus, ModelInfo,
    PermissionMode, PlanEntry, PlanStatus, ProjectId, ProtoError, Provider, Role, ThreadId,
    ThreadStatus, TurnId, Usage,
};
use serde_json::{Value, json};
use tokio::process::Command;

use crate::{
    acp::{AcpProcess, Incoming, RpcError},
    allowed::{Call, without},
    checkpoint::fail_turn,
    goalcheck::{self, Judge, Rounds},
    limits::only_reads,
    models::PERSISTENT,
    project_trust::{self, Look},
    provider::{
        Before, Left, ProviderAdapter, compacted, idle_since, is_compact, note, plan_mode,
        still_running, unused,
    },
    store::{Store, ThreadCtx, bad, lock},
};

pub(crate) const INPUT_JSON_MAX: usize = 32 * 1024;
/// An approval carries its input whole, since the user says yes to all of it. This is far more
/// than an agent writes in one call, and fits a frame; the card says when it was not enough.
pub(crate) const APPROVAL_JSON_MAX: usize = 1024 * 1024;
/// How long an agent may take to end a cancelled turn before its process is killed.
pub(crate) const CANCEL_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// Everything that differs between ACP agents.
pub struct AcpSpec {
    pub name: &'static str,
    pub bin: OsString,
    pub args: Vec<OsString>,
    /// Extra arguments appended after `args`, derived from the thread (e.g. bypass flag).
    pub extra_args: fn(&ThreadCtx) -> Vec<OsString>,
    /// The option before `args` that names one more folder to work in, if the agent has one.
    pub folder_arg: Option<&'static str>,
    /// The request that copies a session to another folder, for an agent that finds one only in
    /// its own. Without it a thread that moves starts a new session.
    pub fork: Option<&'static str>,
    /// Extra environment for the process, derived from the thread (permission policy).
    pub env: fn(&ThreadCtx) -> Vec<(String, String)>,
    /// The agent's session mode for a Bunshn permission mode, set through the `mode` config option
    /// or, if the agent has none, `session/set_mode`. A mode the session does not offer is
    /// skipped, and a thread's picked agent (`Thread.agent`) wins over it.
    pub mode: fn(PermissionMode) -> Option<&'static str>,
    /// Whether the session's ACP `mode` option lists selectable agents (OpenCode, Grok) rather
    /// than permission modes (Antigravity).
    pub modes_are_agents: bool,
    /// Whether a concurrent `session/prompt` steers the running turn instead of needing a stop.
    pub steers: bool,
    /// The `rawInput` field with the shell command that this agent runs: in Auto only this one
    /// tells whether a command just reads.
    pub command_key: &'static str,
    /// The only tool whose `command_key` is a command, if the agent's name for it is known.
    pub command_tool: Option<&'static str>,
    /// Each command starts in a shell that knows nothing of those before it, and its `rawInput` has
    /// its folder as `cwd`. Else the same words can mean something else the next time.
    pub fresh_shell: bool,
    /// It calls the tools of tool servers through one of its own, `use_tool` (Grok).
    pub wraps_tools: bool,
    /// Notifications sent once the session is open (vendor permission controls).
    pub after_open: fn(&ThreadCtx) -> Vec<(&'static str, Value)>,
}

/// [`resolve_bin`] for one program, trying the Windows launcher extensions.
pub fn resolve_program(env_var: &str, program: &str) -> OsString {
    let names: Vec<String> = if cfg!(windows) {
        ["exe", "cmd", "bat"]
            .map(|e| format!("{program}.{e}"))
            .into()
    } else {
        vec![program.to_owned()]
    };
    resolve_bin(
        env_var,
        &names.iter().map(String::as_str).collect::<Vec<_>>(),
    )
}

/// First match of `names` on `PATH` (the Windows launcher extensions are the caller's job), or
/// the override in `env_var`.
pub fn resolve_bin(env_var: &str, names: &[&str]) -> OsString {
    if let Some(bin) = std::env::var_os(env_var).filter(|b| !b.is_empty()) {
        return bin;
    }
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
    names[0].trim_end_matches(".exe").into()
}

struct Pending {
    rpc_id: Value,
    /// `(kind, optionId)` as offered by the agent.
    options: Vec<(String, String)>,
    /// Grok's `_x.ai/exit_plan_mode` (answered with an outcome, not an option).
    exit_plan: bool,
}

struct Tool {
    /// A tool of a tool server, which the agent's own call names.
    served: bool,
    started: bool,
    finished: bool,
    name: String,
    /// What ACP says it does.
    kind: Option<String>,
    title: String,
    input: Value,
}

#[derive(Default)]
struct SessionState {
    /// The permission mode the agent is in, and the one its permissions were set for.
    mode: PermissionMode,
    base: PermissionMode,
    session_id: Option<String>,
    /// `session/load` replays history as updates; they are not new events.
    loading: bool,
    turn: Option<TurnId>,
    compact: bool,
    interrupting: bool,
    denied: bool,
    /// Concurrent `session/prompt` calls that steered the running turn: each takes over waiting
    /// for the turn's end once the earlier prompt returns early.
    steers: VecDeque<tokio::sync::oneshot::Receiver<Result<Value, RpcError>>>,
    pending: HashMap<ApprovalId, Pending>,
    tools: HashMap<String, Tool>,
    /// The assistant message being streamed: `(message id, text so far)`.
    msg: Option<(String, String)>,
    /// Cumulative cost reported by `usage_update`, and its value at the last turn end.
    cost_seen: f64,
    cost_base: f64,
    /// Context use from the latest `usage_update` (`used`, `size`).
    context: Option<(u64, u64)>,
    /// The turn works on this goal; what its rounds have used so far.
    goal: Option<Rounds>,
    used: Option<Usage>,
    /// The session's modes (agents) and the one it runs, from `session/new` or `session/load`.
    agents: Vec<AgentInfo>,
    agent: Option<String>,
    /// The session's models (its `model` option) and the one it runs.
    models: Vec<ModelInfo>,
    model: Option<String>,
}

struct Session {
    generation: u64,
    thread_id: ThreadId,
    model: Option<String>,
    effort: Option<Effort>,
    /// The thread's extra switch when it started.
    extra: bool,
    /// The thread's picked agent when the session started.
    picked: Option<String>,
    folders: Vec<String>,
    /// `project_trust::Look::open` that it started with.
    open: Option<String>,
    cwd: String,
    /// The agent takes images in prompts (`promptCapabilities.image`).
    images: std::sync::atomic::AtomicBool,
    proc: OnceLock<Arc<AcpProcess>>,
    state: Mutex<SessionState>,
}

impl Session {
    fn proc(&self) -> &Arc<AcpProcess> {
        self.proc.get().expect("process set at spawn")
    }

    fn state(&self) -> std::sync::MutexGuard<'_, SessionState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

#[derive(Default)]
struct ThreadState {
    session: Option<Arc<Session>>,
    /// A turn was accepted but its session is still starting.
    starting: bool,
    interrupt_requested: bool,
    /// Held while a session starts, so a turn and a model list cannot start two.
    start: Arc<tokio::sync::Mutex<()>>,
}

struct Inner {
    store: Arc<Mutex<Store>>,
    spec: AcpSpec,
    threads: Mutex<HashMap<ThreadId, ThreadState>>,
    approvals: Mutex<HashMap<ApprovalId, ThreadId>>,
    next_generation: AtomicU64,
}

#[derive(Clone)]
pub struct AcpAdapter(Arc<Inner>);

/// The folders to add to a session's own: the project's, and the thread's attachments once it has
/// some (a new session then, which loads the old one).
fn granted(spec: &AcpSpec, ctx: &ThreadCtx) -> Vec<String> {
    let mut folders = ctx.extra_folders();
    if spec.folder_arg.is_some() && std::path::Path::new(&ctx.attachments).is_dir() {
        folders.push(ctx.attachments.clone());
    }
    folders
}

impl AcpAdapter {
    pub fn new(store: Arc<Mutex<Store>>, spec: AcpSpec) -> Self {
        Self(Arc::new(Inner {
            store,
            spec,
            threads: Mutex::default(),
            approvals: Mutex::default(),
            next_generation: 1.into(),
        }))
    }

    fn emit(&self, thread_id: &ThreadId, status: Option<ThreadStatus>, events: Vec<Event>) {
        if events.is_empty() && status.is_none() {
            return;
        }
        if let Err(e) = crate::checkpoint::emit(&self.0.store, thread_id, status, events) {
            eprintln!(
                "{}: failed to record events: {}",
                self.0.spec.name, e.message
            );
        }
    }

    fn thread_state<R>(&self, id: &ThreadId, f: impl FnOnce(&mut ThreadState) -> R) -> R {
        f(lock(&self.0.threads).entry(id.clone()).or_default())
    }

    /// Whether the session is to run in OpenCode's extra mode; the other harnesses have none.
    fn extra_of(&self, ctx: &ThreadCtx) -> bool {
        ctx.thread.provider == Provider::OpenCode && lock(&self.0.store).extra_on(&ctx.thread.id)
    }

    /// The models of the harness, from a session in `dir` that gets no prompt.
    #[allow(clippy::disallowed_methods)]
    pub async fn harness_models(&self, dir: &Path) -> anyhow::Result<crate::models::List> {
        let spec = &self.0.spec;
        let mut cmd = Command::new(&spec.bin);
        cmd.args(&spec.args).current_dir(dir);
        // Dropped, also when the ask is given up, it ends with all it started.
        let proc = AcpProcess::spawn(cmd, |_| {})?;
        proc.request(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {},
                "clientInfo": {"name": "bunshn", "version": env!("CARGO_PKG_VERSION")},
            }),
        )
        .await
        .map_err(|e| anyhow::anyhow!("initialize: {e}"))?;
        let params = json!({"cwd": dir, "mcpServers": []});
        let (_, session) = self.new_session(&proc, params).await?;
        proc.kill();
        Ok(crate::models::parse_acp(&session))
    }

    /// The id of a copy of session `id` in the thread's folder.
    async fn copy_session(
        &self,
        proc: &AcpProcess,
        ctx: &ThreadCtx,
        id: &str,
    ) -> anyhow::Result<Option<String>> {
        let name = self.0.spec.name;
        // The agent looks the session up by its folder as it was given then.
        let from = json!({
            "sourceSessionId": id,
            "sourceCwd": ctx.session_dir,
            "newCwd": ctx.cwd,
        });
        let Some(fork) = self.0.spec.fork else {
            return Ok(None);
        };
        let res = match proc.request(fork, from).await {
            Ok(res) => res,
            Err(e) if e.code == -1 => anyhow::bail!("{fork}: {e}"),
            Err(e) => {
                eprintln!("{name}: could not copy the session: {e}");
                return Ok(None);
            }
        };
        let new = [&res, &res["result"]]
            .into_iter()
            .find_map(|r| r["newSessionId"].as_str());
        if new.is_none() {
            eprintln!("{name}: could not copy the session: {}", res["error"]);
        }
        Ok(new.map(str::to_owned))
    }

    /// Start the process, handshake, and open or resume the ACP session.
    #[allow(clippy::disallowed_methods)]
    async fn start_session(&self, ctx: &ThreadCtx, look: Look) -> anyhow::Result<Arc<Session>> {
        let spec = &self.0.spec;
        if self.refuses(ctx, &look) {
            anyhow::bail!(
                "it has no way to start without the project's settings, which you have not said \
                 yes to. Your prompt was not sent. Send it again to be asked again, or use another \
                 harness"
            );
        }
        if ctx.thread.tools.is_some() {
            anyhow::bail!("{} over ACP cannot be held to a list of tools", spec.name);
        }
        let mut cmd = Command::new(&spec.bin);
        let folders = granted(spec, ctx);
        if let Some(arg) = spec.folder_arg {
            for f in &folders {
                cmd.args([arg, f]);
            }
        }
        cmd.args(&spec.args)
            .args((spec.extra_args)(ctx))
            .current_dir(&ctx.cwd);
        for (k, v) in (spec.env)(ctx) {
            cmd.env(k, v);
        }
        if ctx.thread.provider == Provider::OpenCode && look.open.is_none() {
            let env = (spec.env)(ctx);
            let config = env.iter().find(|(k, _)| k == "OPENCODE_CONFIG_CONTENT");
            let config = config.and_then(|(_, v)| serde_json::from_str(v).ok());
            let mut config = config.unwrap_or_else(|| json!({}));
            cmd.envs(project_trust::close_opencode(
                &self.0.store,
                ctx,
                &mut config,
            ));
            cmd.env("OPENCODE_CONFIG_CONTENT", config.to_string());
        }
        let session = Arc::new(Session {
            generation: self
                .0
                .next_generation
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            thread_id: ctx.thread.id.clone(),
            model: ctx.thread.model.clone(),
            effort: ctx.thread.effort,
            extra: self.extra_of(ctx),
            picked: ctx.thread.agent.clone(),
            folders,
            open: look.open,
            cwd: ctx.cwd.clone(),
            images: Default::default(),
            proc: OnceLock::new(),
            state: Mutex::new(SessionState {
                mode: ctx.thread.permission_mode,
                base: ctx.thread.permission_mode,
                ..SessionState::default()
            }),
        });
        let (this, s) = (self.clone(), session.clone());
        let proc = AcpProcess::spawn(cmd, move |inc| this.handle_incoming(&s, inc))?;
        let _ = session.proc.set(proc.clone());
        let opened = async {
            let init = proc
                .request(
                    "initialize",
                    json!({
                        "protocolVersion": 1,
                        // No fs or terminal capabilities: the agent uses its own tools.
                        "clientCapabilities": {},
                        "clientInfo": {"name": "bunshn", "version": env!("CARGO_PKG_VERSION")},
                    }),
                )
                .await
                .map_err(|e| anyhow::anyhow!("initialize: {e}"))?;
            let images = &init["agentCapabilities"]["promptCapabilities"]["image"];
            session.images.store(
                images.as_bool().unwrap_or(false),
                std::sync::atomic::Ordering::Relaxed,
            );
            let can_load = init["agentCapabilities"]["loadSession"]
                .as_bool()
                .unwrap_or(false);
            let mcp: Vec<Value> = lock(&self.0.store)
                .mcp_server(&ctx.thread)
                .map(|s| s.acp())
                .into_iter()
                .collect();
            let params = |extra: Option<&str>| {
                let mut p = json!({"cwd": ctx.cwd, "mcpServers": mcp});
                if let Some(id) = extra {
                    p["sessionId"] = json!(id);
                }
                p
            };
            let stored = match ctx.session_id.clone().filter(|_| can_load) {
                Some(id) if ctx.session_dir != ctx.cwd => {
                    self.copy_session(&proc, ctx, &id).await?
                }
                stored => stored,
            };
            if ctx.session_id.is_some() && stored.is_none() {
                lock(&self.0.store).lost_session(ctx);
            }
            let (session_id, opened) = match stored.as_deref() {
                Some(id) => {
                    {
                        let mut st = session.state();
                        st.session_id = Some(id.to_owned());
                        st.loading = true;
                    }
                    let res = proc.request("session/load", params(Some(id))).await;
                    session.state().loading = false;
                    match res {
                        Ok(v) => (id.to_owned(), v),
                        // The agent forgot the session (e.g. its store was wiped): start over.
                        Err(e) if e.code != -1 => {
                            eprintln!("{}: load failed ({e}); starting over", spec.name);
                            lock(&self.0.store).lost_session(ctx);
                            self.new_session(&proc, params(None)).await?
                        }
                        Err(e) => anyhow::bail!("session/load: {e}"),
                    }
                }
                None => self.new_session(&proc, params(None)).await?,
            };
            let (agents, current) = parse_agents(&opened);
            let (models, model_now) = parse_models(&opened);
            {
                let mut st = session.state();
                st.session_id = Some(session_id.clone());
                st.agents = agents.clone();
                st.agent = current.clone();
                st.models = models;
                st.model = ctx.thread.model.clone().or(model_now);
            }
            if let Err(e) =
                lock(&self.0.store).set_session_id(&ctx.thread.id, &session_id, &ctx.cwd)
            {
                eprintln!("{}: failed to store session id: {e}", spec.name);
            }

            for (method, params) in (spec.after_open)(ctx) {
                proc.notify(method, params);
            }
            let set = |id: &'static str, value: String| {
                proc.request(
                    "session/set_config_option",
                    json!({"sessionId": session_id, "configId": id, "value": value}),
                )
            };
            let permission = ctx.thread.permission_mode;
            let mapped = (spec.mode)(permission);
            let picked = ctx.thread.agent.as_deref();
            let want = pick_mode(
                picked.filter(|_| spec.modes_are_agents),
                mapped,
                permission,
                &agents,
                current.as_deref(),
            );
            // Where the modes are permissions, another one than the thread shows must not run. Only
            // `auto` is not offered everywhere; without it more is asked.
            let must = !spec.modes_are_agents
                && matches!(
                    permission,
                    PermissionMode::Default | PermissionMode::AcceptEdits | PermissionMode::Plan
                );
            let refused = |mode: &str| {
                anyhow::anyhow!("its permission mode {mode} could not be set, so nothing was run")
            };
            if must && want.as_deref() != mapped {
                return Err(refused(mapped.unwrap_or_default()));
            }
            if let Some(mode) = want.filter(|m| agents.is_empty() || current.as_deref() != Some(m))
            {
                let ok = set("mode", mode.clone()).await.is_ok()
                    || match proc
                        .request(
                            "session/set_mode",
                            json!({"sessionId": session_id, "modeId": mode}),
                        )
                        .await
                    {
                        Ok(_) => true,
                        Err(e) => {
                            eprintln!("{}: could not set mode {mode}: {e}", spec.name);
                            false
                        }
                    };
                if ok {
                    session.state().agent = Some(mode);
                } else if must {
                    return Err(refused(&mode));
                }
            }
            // The options as last returned: a model change can change the effort levels offered.
            let mut options = opened;
            if let Some(model) = &ctx.thread.model {
                // OpenCode would take a `#variant` in the name.
                let model = match ctx.thread.provider {
                    Provider::OpenCode => crate::models::plain(model),
                    _ => model,
                };
                options = set("model", model.to_owned())
                    .await
                    .map_err(|e| anyhow::anyhow!("model {model}: {e}"))?;
            }
            match pick_effort(&options, ctx.thread.effort, session.extra) {
                Some((id, value)) => {
                    let req = json!({"sessionId": session_id, "configId": id, "value": value});
                    if let Err(err) = proc.request("session/set_config_option", req).await {
                        eprintln!("{}: could not set effort {value}: {err}", spec.name);
                    }
                }
                None if ctx.thread.effort.is_some() => {
                    eprintln!("{}: the session offers no such effort", spec.name);
                }
                None => {}
            }
            anyhow::Ok(())
        };
        let stopped = || self.thread_state(&ctx.thread.id, |t| t.interrupt_requested);
        // A failed start kills the process: its reader holds the session, which holds it.
        if let Err(e) = crate::provider::start(stopped, opened).await {
            proc.kill();
            return Err(e);
        }
        Ok(session)
    }

    async fn new_session(
        &self,
        proc: &AcpProcess,
        params: Value,
    ) -> anyhow::Result<(String, Value)> {
        let res = proc
            .request("session/new", params)
            .await
            .map_err(|e| anyhow::anyhow!("session/new: {e}"))?;
        let id = res["sessionId"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| anyhow::anyhow!("session/new returned no sessionId"))?;
        Ok((id, res))
    }

    /// The agents the thread's session offers, starting a session if there is none (a live one
    /// is reused as is, so a running turn is never disturbed).
    pub async fn list_agents(
        &self,
        ctx: &ThreadCtx,
    ) -> anyhow::Result<(Vec<AgentInfo>, Option<String>)> {
        if !self.0.spec.modes_are_agents {
            return Ok((Vec::new(), None));
        }
        let s = match self.thread_state(&ctx.thread.id, |t| t.session.clone()) {
            Some(s) => s,
            None => self.ensure_session(ctx).await?,
        };
        let st = s.state();
        Ok((st.agents.clone(), st.agent.clone()))
    }

    /// The models the thread's session offers (see `list_agents`).
    /// The agent of some thread, if one runs.
    pub fn running(&self) -> Option<Arc<AcpProcess>> {
        let threads = lock(&self.0.threads);
        let mut open = threads.values().filter_map(|t| t.session.as_ref());
        open.find_map(|s| s.proc.get().filter(|p| !p.is_closed()).cloned())
    }

    pub async fn list_models(
        &self,
        ctx: &ThreadCtx,
    ) -> anyhow::Result<(Vec<ModelInfo>, Option<String>)> {
        let s = match self.thread_state(&ctx.thread.id, |t| t.session.clone()) {
            Some(s) => s,
            None => self.ensure_session(ctx).await?,
        };
        let st = s.state();
        Ok((st.models.clone(), st.model.clone()))
    }

    /// The user picked another permission mode: a running Grok takes it at once. Into plan mode
    /// and out of it goes the next turn.
    pub fn set_mode(&self, ctx: &ThreadCtx) {
        let Some(s) = self.thread_state(&ctx.thread.id, |t| t.session.clone()) else {
            return;
        };
        let mode = ctx.thread.permission_mode;
        {
            let mut st = s.state();
            if st.mode == mode || [st.mode, mode].contains(&PermissionMode::Plan) {
                return;
            }
            (st.mode, st.base) = (mode, mode);
        }
        for (method, params) in (self.0.spec.after_open)(ctx) {
            s.proc().notify(method, params);
        }
    }

    /// The live session for the thread if its start-up options still match, else a new one.
    async fn ensure_session(&self, ctx: &ThreadCtx) -> anyhow::Result<Arc<Session>> {
        let start = self.thread_state(&ctx.thread.id, |t| t.start.clone());
        let _starting = start.lock().await;
        let mut look = self.look(ctx).await;
        let existing = self.thread_state(&ctx.thread.id, |t| t.session.clone());
        let extra = self.extra_of(ctx);
        if let Some(s) = existing {
            if s.model == ctx.thread.model
                && s.state().mode == ctx.thread.permission_mode
                && s.effort == ctx.thread.effort
                && s.extra == extra
                && s.picked == ctx.thread.agent
                && s.folders == granted(&self.0.spec, ctx)
                && s.cwd == ctx.cwd
                && s.open == look.open
                && !self.refuses(ctx, &look)
            {
                return Ok(s);
            }
            s.proc().kill();
            self.thread_state(&ctx.thread.id, |t| t.session = None);
        }
        loop {
            let s = self.start_session(ctx, look.clone()).await?;
            self.thread_state(&ctx.thread.id, |t| t.session = Some(s.clone()));
            // From here on `end_open` finds it. What changed before that shows now.
            let now = self.look(ctx).await;
            if now.open == look.open && !self.refuses(ctx, &now) {
                return Ok(s);
            }
            look = now;
            s.proc().kill();
            self.thread_state(&ctx.thread.id, |t| t.session = None);
        }
    }

    /// What the thread's agent may have of the project's settings. Grok sees to that itself.
    async fn look(&self, ctx: &ThreadCtx) -> Look {
        match ctx.thread.provider {
            Provider::Grok => Look {
                open: None,
                waits: false,
            },
            _ => project_trust::look(&self.0.store, ctx).await,
        }
    }

    /// Antigravity cannot be started without the project's settings, so it is not without a yes.
    fn refuses(&self, ctx: &ThreadCtx, look: &Look) -> bool {
        ctx.thread.provider == Provider::Antigravity && look.waits
    }

    /// End every agent of `project` that has its settings, also at work: the user took their yes
    /// back.
    pub fn end_open(&self, project: &ProjectId) {
        let open = |t: &ThreadState| t.session.clone().filter(|s| s.open.is_some());
        let all: Vec<_> = lock(&self.0.threads).values().filter_map(open).collect();
        for s in all {
            let ctx = lock(&self.0.store).ctx(&s.thread_id);
            if ctx.is_ok_and(|ctx| ctx.thread.project_id != *project) {
                continue;
            }
            // `on_exit` then ends the turn as Stop does.
            s.state().interrupting = true;
            s.proc().kill();
        }
    }

    async fn run_turn(&self, ctx: ThreadCtx, turn_id: TurnId, text: String) {
        let thread_id = ctx.thread.id.clone();
        let started = self.ensure_session(&ctx).await;
        let text = match started {
            Ok(_) => crate::handoff::carry(&self.0.store, &ctx, &turn_id, text).await,
            Err(_) => text,
        };
        let interrupted = self.thread_state(&thread_id, |t| {
            t.starting = false;
            std::mem::take(&mut t.interrupt_requested)
        });
        // The agent does not get the prompt: the note about a rewind waits for the next one.
        let keep_note = || {
            if let Some(note) = &ctx.rewind_note {
                lock(&self.0.store).keep_rewind_note(&thread_id, Some(note));
            }
        };
        if interrupted {
            keep_note();
            return fail_turn(&self.0.store, &thread_id, turn_id, "interrupted".to_owned());
        }
        let session = match started {
            Ok(s) => s,
            Err(e) => {
                keep_note();
                let msg = format!("failed to start {}: {e}", self.0.spec.name);
                fail_turn(&self.0.store, &thread_id, turn_id, msg);
                return;
            }
        };
        let session_id = {
            let mut st = session.state();
            st.turn = Some(turn_id.clone());
            st.compact = is_compact(&ctx.asked);
            st.interrupting = false;
            st.steers.clear();
            (st.goal, st.used) = (None, None);
            st.goal = ctx.goal.as_ref().map(|g| Rounds::new(g.text.clone()));
            st.session_id.clone().unwrap_or_default()
        };
        let mut prompt = vec![json!({"type": "text", "text": text})];
        let images = crate::attachments::images(&ctx.attachments, &ctx.asked);
        if session.images.load(std::sync::atomic::Ordering::Relaxed) {
            for i in images {
                let data = crate::http::base64(&i.bytes);
                prompt.push(json!({"type": "image", "mimeType": i.mime, "data": data}));
            }
        } else if !images.is_empty() {
            let blind = format!(
                "{} takes no pictures. It was told where the files are.",
                self.0.spec.name
            );
            self.emit(&thread_id, None, vec![note(&thread_id, &blind)]);
        }
        loop {
            let p = json!({"sessionId": session_id, "prompt": prompt});
            lock(&self.0.store).clocks.handed(&thread_id);
            let mut res = session.proc().request("session/prompt", p).await;
            // A steered prompt causes the earlier `session/prompt` to return early while the turn
            // continues under the steered request. Check `steers` and claim `st.turn` under the
            // same lock so `steer()` cannot enqueue a prompt between the last empty check and turn
            // end. No harness has both steers and goals in this loop (`goal::can`).
            loop {
                let rx = {
                    let mut st = session.state();
                    match st.steers.pop_front() {
                        Some(rx) => rx,
                        None if st.goal.is_none() => {
                            return self.finish_turn_locked(&session, st, res);
                        }
                        None => break,
                    }
                };
                if let Ok(r) = rx.await {
                    res = r;
                }
            }
            match self.check_round(&session, &ctx, &turn_id, res).await {
                Ok(text) => prompt = vec![json!({"type": "text", "text": text})],
                Err(res) => return self.finish_turn_locked(&session, session.state(), res),
            }
        }
    }

    /// The agent ended its work with `res`. Was it a round of a goal, that one is judged: `Ok` is
    /// the prompt of the next round, `Err` how the turn ends.
    async fn check_round(
        &self,
        s: &Arc<Session>,
        ctx: &ThreadCtx,
        turn: &TurnId,
        res: Result<Value, RpcError>,
    ) -> Result<String, Result<Value, RpcError>> {
        let thread_id = &s.thread_id;
        let (goal, reply, tools, tokens, usd, model, events) = {
            let mut st = s.state();
            let ended = |v: &Value| v["stopReason"].as_str().unwrap_or("end_turn") == "end_turn";
            let ours = st.turn.as_ref() == Some(turn) && !st.interrupting;
            let v = match res {
                Ok(v) if ours && st.goal.is_some() && ended(&v) => v,
                res => return Err(res),
            };
            let events: Vec<Event> = flush_msg(&mut st, thread_id).into_iter().collect();
            let round = usage(&mut st, &v);
            let tokens = round.as_ref().map_or(0, |u| {
                let grok = &v["_meta"]["usage"]["cachedReadTokens"];
                let cached = v["usage"]["cachedReadTokens"].as_u64().or(grok.as_u64());
                u.input_tokens.saturating_sub(cached.unwrap_or(0)) + u.output_tokens
            });
            st.used = sum(st.used.take(), round);
            let usd = st.used.as_ref().map_or(0.0, |u| u.cost_usd);
            let model = st.model.clone().or_else(|| ctx.thread.model.clone());
            let g = st.goal.as_mut().expect("asked above");
            g.checking = true;
            let (goal, reply) = (g.goal.clone(), std::mem::take(&mut g.reply));
            (goal, reply, g.tools, tokens, usd, model, events)
        };
        self.emit(thread_id, None, events);
        lock(&self.0.store).goal_progress(thread_id, tokens, tools);
        let stopped = || {
            let st = s.state();
            st.turn.as_ref() != Some(turn) || st.interrupting
        };
        let judge = Judge {
            provider: ctx.thread.provider,
            bin: &self.0.spec.bin,
            model,
        };
        let on = (goal.as_str(), reply.as_str());
        let after = goalcheck::after_round(&self.0.store, judge, thread_id, on, usd, stopped).await;
        let mut st = s.state();
        if let Some(u) = &mut st.used {
            u.cost_usd += after.spent.usd;
            u.input_tokens += after.spent.input;
            u.output_tokens += after.spent.output;
        }
        // Its usage is counted already.
        let done = |why: &str| Ok(json!({"stopReason": why}));
        if st.turn.as_ref() != Some(turn) || st.interrupting {
            return Err(done("cancelled"));
        }
        let Some(reason) = after.next else {
            return Err(done(after.error.as_deref().unwrap_or("end_turn")));
        };
        st.goal.as_mut().expect("asked above").next();
        st.denied = false;
        drop(st);
        let heard = lock(&self.0.store).goal_heard(thread_id);
        Ok(goalcheck::next_prompt(&goal, &reason, &heard))
    }

    fn deny_all_pending(&self, st: &mut SessionState, thread_id: &ThreadId) -> Vec<Event> {
        let mut approvals = lock(&self.0.approvals);
        st.pending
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

    fn finish_turn_locked(
        &self,
        s: &Arc<Session>,
        mut st: std::sync::MutexGuard<'_, SessionState>,
        res: Result<Value, RpcError>,
    ) {
        let Some(turn_id) = st.turn.take() else {
            return; // already completed by on_exit
        };
        let interrupted = std::mem::take(&mut st.interrupting);
        let denied = std::mem::take(&mut st.denied);
        let compact = std::mem::take(&mut st.compact);
        st.steers.clear();
        // A no ends the agent's run. The goal waits for what the user has to say.
        if st.goal.take().is_some() && denied {
            lock(&self.0.store).goal_ends(&s.thread_id, GoalStatus::Paused);
        }
        let mut events: Vec<Event> = flush_msg(&mut st, &s.thread_id).into_iter().collect();
        events.extend(self.deny_all_pending(&mut st, &s.thread_id));
        // Grok leaves a tool cut off by a cancel in progress.
        for (call_id, t) in st.tools.drain() {
            if t.started && !t.finished {
                events.push(Event::ToolCallFinished {
                    thread_id: s.thread_id.clone(),
                    call_id,
                    ok: false,
                    output_excerpt: String::new(),
                });
            }
        }
        let (ok, error, usage) = match &res {
            Ok(v) => {
                let (ok, error) = match v["stopReason"].as_str().unwrap_or("end_turn") {
                    "end_turn" => (true, None),
                    // Rejecting a permission ends the turn with `cancelled`.
                    "cancelled" if interrupted => (false, Some("interrupted".to_owned())),
                    "cancelled" if denied => (true, None),
                    other => (false, Some(other.to_owned())),
                };
                (ok, error, usage(&mut st, v))
            }
            Err(_) if interrupted => (false, Some("interrupted".to_owned()), None),
            Err(e) => (false, Some(e.message.clone()), None),
        };
        if compact && ok {
            events.push(compacted(&s.thread_id));
        }
        let usage = sum(st.used.take(), usage);
        events.push(Event::TurnCompleted {
            thread_id: s.thread_id.clone(),
            turn_id,
            ok,
            error,
            usage,
        });
        drop(st);
        self.emit(&s.thread_id, Some(ThreadStatus::Idle), events);
    }

    /// The process closed: it exited, was killed, or crashed.
    fn on_exit(&self, s: &Arc<Session>) {
        self.thread_state(&s.thread_id, |t| {
            if t.session
                .as_ref()
                .is_some_and(|c| c.generation == s.generation)
            {
                t.session = None;
            }
        });
        let mut st = s.state();
        st.steers.clear();
        if st.turn.is_some() {
            let tail = s.proc().stderr_tail();
            let tail = tail.trim();
            let message = if tail.is_empty() {
                format!("{} exited", self.0.spec.name)
            } else {
                format!("{} exited: {tail}", self.0.spec.name)
            };
            // No answer came to report usage.
            st.used = None;
            return self.finish_turn_locked(s, st, Err(RpcError { code: -1, message }));
        }
        let mut events: Vec<Event> = flush_msg(&mut st, &s.thread_id).into_iter().collect();
        events.extend(self.deny_all_pending(&mut st, &s.thread_id));
        drop(st);
        if !events.is_empty() {
            self.emit(&s.thread_id, Some(ThreadStatus::Idle), events);
        }
    }

    fn handle_incoming(&self, s: &Arc<Session>, inc: Incoming) {
        match inc {
            Incoming::Closed => self.on_exit(s),
            Incoming::Notification { method, params } => match method.as_str() {
                "session/update" => self.handle_update(s, &params),
                // The agent gave up on a request it sent (e.g. a permission prompt).
                "$/cancel_request" => self.cancel_request(s, &params["requestId"]),
                _ => {}
            },
            Incoming::Request { id, method, params } => match method.as_str() {
                "session/request_permission" => self.handle_permission(s, id, &params),
                "_x.ai/exit_plan_mode" => self.handle_exit_plan(s, id, &params),
                _ => s
                    .proc()
                    .respond_error(&id, -32601, "method not supported by client"),
            },
        }
    }

    fn cancel_request(&self, s: &Arc<Session>, rpc_id: &Value) {
        let mut st = s.state();
        let found = st
            .pending
            .iter()
            .find(|(_, p)| &p.rpc_id == rpc_id)
            .map(|(id, _)| id.clone());
        let Some(id) = found else { return };
        st.pending.remove(&id);
        lock(&self.0.approvals).remove(&id);
        let status = if st.pending.is_empty() {
            ThreadStatus::Working
        } else {
            ThreadStatus::NeedsYou
        };
        drop(st);
        self.emit(
            &s.thread_id,
            Some(status),
            vec![Event::ApprovalResolved {
                approval_id: id,
                decision: ApprovalDecision::Deny,
                thread_id: s.thread_id.clone(),
            }],
        );
    }

    fn handle_update(&self, s: &Arc<Session>, params: &Value) {
        let thread_id = &s.thread_id;
        let mut st = s.state();
        // Replayed history, and updates of sub-sessions the agent spawned, are not ours.
        if st.loading {
            return;
        }
        if st.session_id.as_deref() != params["sessionId"].as_str() {
            drop(st);
            if params["update"]["sessionUpdate"] == "tool_call" {
                lock(&self.0.store).web_below(thread_id);
            }
            return;
        }
        let u = &params["update"];
        let mut events = Vec::new();
        match u["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                let text = u["content"]["text"].as_str().unwrap_or_default();
                // Grok sends no message ids: the message runs until a tool, plan or turn end.
                let id = match u["messageId"].as_str() {
                    Some(id) => id.to_owned(),
                    None => st
                        .msg
                        .as_ref()
                        .map_or_else(|| uuid::Uuid::now_v7().to_string(), |(cur, _)| cur.clone()),
                };
                if st.msg.as_ref().is_some_and(|(cur, _)| *cur != id) {
                    events.extend(flush_msg(&mut st, thread_id));
                }
                if !text.is_empty() {
                    st.msg
                        .get_or_insert_with(|| (id.clone(), String::new()))
                        .1
                        .push_str(text);
                    drop(st);
                    lock(&self.0.store).ephemeral(EphemeralEvent::TextDelta {
                        thread_id: thread_id.clone(),
                        message_id: id,
                        text: text.to_owned(),
                    });
                    st = s.state();
                }
            }
            Some("agent_thought_chunk") => {
                let text = u["content"]["text"].as_str().unwrap_or_default();
                if !text.is_empty() {
                    let message_id = u["messageId"].as_str().unwrap_or_default().to_owned();
                    drop(st);
                    lock(&self.0.store).ephemeral(EphemeralEvent::ReasoningDelta {
                        thread_id: thread_id.clone(),
                        message_id,
                        text: text.to_owned(),
                    });
                    st = s.state();
                }
            }
            Some("tool_call") => {
                // The step shows only once its input is there, which can take long to write.
                lock(&self.0.store).clocks.answers(thread_id);
                events.extend(flush_msg(&mut st, thread_id));
                if let Some(call_id) = u["toolCallId"].as_str() {
                    st.tools.insert(
                        call_id.to_owned(),
                        Tool {
                            served: false,
                            started: false,
                            finished: false,
                            name: String::new(),
                            kind: None,
                            title: String::new(),
                            input: Value::Null,
                        },
                    );
                    merge_tool(&mut st, call_id, u);
                    // Antigravity sends `tool_call` already `in_progress` with full `rawInput`
                    // (OpenCode sends `pending` with empty input; Grok omits `status`).
                    let status = u["status"].as_str().unwrap_or_default();
                    if matches!(status, "in_progress" | "completed" | "failed") {
                        events.extend(start_tool(&mut st, thread_id, call_id));
                    }
                    events.extend(finish_tool(&mut st, thread_id, call_id, u));
                    if let Some(g) = &mut st.goal {
                        g.tools = true;
                    }
                }
            }
            Some("tool_call_update") => {
                if let Some(call_id) = u["toolCallId"].as_str() {
                    merge_tool(&mut st, call_id, u);
                    let status = u["status"].as_str().unwrap_or_default();
                    if matches!(status, "in_progress" | "completed" | "failed") {
                        events.extend(start_tool(&mut st, thread_id, call_id));
                    }
                    events.extend(finish_tool(&mut st, thread_id, call_id, u));
                }
            }
            Some("plan") => {
                lock(&self.0.store).clocks.answers(thread_id);
                events.extend(flush_msg(&mut st, thread_id));
                events.push(Event::PlanUpdated {
                    thread_id: thread_id.clone(),
                    entries: u["entries"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|e| PlanEntry {
                            content: e["content"].as_str().unwrap_or_default().to_owned(),
                            status: match e["status"].as_str() {
                                Some("completed") => PlanStatus::Completed,
                                Some("in_progress") => PlanStatus::InProgress,
                                _ => PlanStatus::Pending,
                            },
                        })
                        .collect(),
                });
            }
            // The agent went into plan mode or left it. A picked agent is no permission mode.
            Some("current_mode_update") if s.picked.is_none() => {
                let id = u["currentModeId"].as_str().unwrap_or_default().to_owned();
                let was = st.agent.replace(id);
                let is = st.agent.as_deref() == Some("plan");
                if (is || was.as_deref() == Some("plan"))
                    && let Some(mode) = plan_mode(is, st.mode, st.base)
                {
                    let from = std::mem::replace(&mut st.mode, mode);
                    if let Err(e) = lock(&self.0.store).mode_changed(thread_id, from, mode) {
                        let name = self.0.spec.name;
                        eprintln!("{name}: failed to store its permission mode: {}", e.message);
                    }
                }
            }
            Some("usage_update") => {
                if let Some(c) = u["cost"]["amount"].as_f64() {
                    st.cost_seen = c;
                }
                if let (Some(used), Some(size)) = (u["used"].as_u64(), u["size"].as_u64()) {
                    st.context = Some((used, size));
                }
            }
            _ => {}
        }
        drop(st);
        self.emit(thread_id, None, events);
    }

    fn handle_permission(&self, s: &Arc<Session>, rpc_id: Value, params: &Value) {
        let tc = &params["toolCall"];
        let call_id = tc["toolCallId"].as_str().unwrap_or_default().to_owned();
        let options: Vec<(String, String)> = params["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|o| {
                Some((
                    o["kind"].as_str()?.to_owned(),
                    o["optionId"].as_str()?.to_owned(),
                ))
            })
            .collect();
        let approval_id = ApprovalId(uuid::Uuid::now_v7().to_string());
        let own = s.state().session_id.as_deref() == params["sessionId"].as_str();
        let shared = {
            let store = lock(&self.0.store);
            // An agent below it asks with the id of its own session.
            if own {
                store.clocks.answers(&s.thread_id);
            }
            store.shared_servers()
        };
        let mut st = s.state();
        if !st.tools.contains_key(&call_id) {
            st.tools.insert(
                call_id.clone(),
                Tool {
                    served: false,
                    started: false,
                    finished: false,
                    name: String::new(),
                    kind: None,
                    title: String::new(),
                    input: Value::Null,
                },
            );
        }
        merge_tool(&mut st, &call_id, tc);
        let mut events: Vec<Event> = flush_msg(&mut st, &s.thread_id).into_iter().collect();
        events.extend(start_tool(&mut st, &s.thread_id, &call_id));
        let tool = &st.tools[&call_id];
        let bunshn = crate::mcp::own_call(&tool.name, &shared);
        // Grok and Antigravity have a reviewer for Auto; OpenCode has none.
        let reads =
            st.mode == PermissionMode::Auto && reads_only(&self.0.spec, &tool.name, &tool.input);
        let free = reads || bunshn.is_some_and(crate::mcp::is_free_tool);
        let once = options.iter().any(|(k, _)| k == "allow_once");
        let call = match bunshn {
            None if once => as_call(&self.0.spec, tool),
            _ => None,
        };
        let free = free || lock(&self.0.store).allows(&s.thread_id, call.as_ref());
        let mut input = tool.input.clone();
        crate::allowed::clean(&mut input);
        // The agent's own "always" can cover far more than this call (Grok: every edit), and only
        // its name says so.
        let always = params["options"].as_array().into_iter().flatten();
        let always = always
            .filter(|o| o["kind"] == "allow_always" && o["name"] != "Always allow")
            .find_map(|o| o["name"].as_str());
        if let (Some(covers), Some(input)) = (always, input.as_object_mut()) {
            input.insert("always_allow".to_owned(), json!(covers));
        }
        // A child is of its parent's harness unless the call says otherwise: what the card says
        // of its permissions depends on it.
        if self.0.spec.name == "antigravity"
            && bunshn == Some("spawn_thread")
            && input["harness"].is_null()
            && let Some(input) = input.as_object_mut()
        {
            input.insert("harness".to_owned(), json!("antigravity"));
        }
        if !free && call.is_some() {
            lock(&self.0.store).offer(&s.thread_id, &approval_id, call, &mut input);
        }
        let (name, summary, input) = (
            bunshn.map_or_else(|| tool.name.clone(), |t| format!("bunshn__{t}")),
            summarize(&tool.name, &tool.title, &tool.input),
            approval_json(&input),
        );
        // Some of Bunshn's tools never ask, whatever the harness's own policy (Grok asks for
        // every MCP call).
        if free && let Some((_, id)) = options.iter().find(|(k, _)| k == "allow_once") {
            let answer = json!({"outcome": {"outcome": "selected", "optionId": id}});
            drop(st);
            s.proc().respond(&rpc_id, answer);
            self.emit(&s.thread_id, None, events);
            return;
        }
        st.pending.insert(
            approval_id.clone(),
            Pending {
                rpc_id,
                options,
                exit_plan: false,
            },
        );
        drop(st);
        lock(&self.0.approvals).insert(approval_id.clone(), s.thread_id.clone());
        events.push(Event::ApprovalRequested {
            thread_id: s.thread_id.clone(),
            approval_id,
            tool_name: name,
            input_summary: summary,
            input_json: input,
            call_id: Some(call_id),
        });
        self.emit(&s.thread_id, Some(ThreadStatus::NeedsYou), events);
    }

    /// Grok asks to leave plan mode with the plan for review; it is shown as an approval of
    /// the plan (like Claude's ExitPlanMode tool).
    fn handle_exit_plan(&self, s: &Arc<Session>, rpc_id: Value, params: &Value) {
        let plan = params["planContent"].as_str().unwrap_or_default();
        let approval_id = ApprovalId(uuid::Uuid::now_v7().to_string());
        let mut st = s.state();
        let mut events: Vec<Event> = flush_msg(&mut st, &s.thread_id).into_iter().collect();
        st.pending.insert(
            approval_id.clone(),
            Pending {
                rpc_id,
                options: Vec::new(),
                exit_plan: true,
            },
        );
        drop(st);
        lock(&self.0.approvals).insert(approval_id.clone(), s.thread_id.clone());
        events.push(Event::ApprovalRequested {
            thread_id: s.thread_id.clone(),
            approval_id,
            tool_name: "ExitPlanMode".to_owned(),
            input_summary: plan
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("Exit plan mode")
                .to_owned(),
            input_json: approval_json(&json!({"plan": plan})),
            call_id: params["toolCallId"].as_str().map(str::to_owned),
        });
        self.emit(&s.thread_id, Some(ThreadStatus::NeedsYou), events);
    }
}

/// The session's modes, which ACP agents such as OpenCode use for their agents: the `mode`
/// config option, else the spec's `modes` field.
fn parse_agents(res: &Value) -> (Vec<AgentInfo>, Option<String>) {
    let opt = res["configOptions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|o| o["id"] == "mode" || o["category"] == "mode");
    let (list, current, id_key) = match opt {
        Some(o) => (&o["options"], &o["currentValue"], "value"),
        None => (
            &res["modes"]["availableModes"],
            &res["modes"]["currentModeId"],
            "id",
        ),
    };
    let agents = list
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let id = m[id_key].as_str()?.to_owned();
            Some(AgentInfo {
                name: m["name"].as_str().unwrap_or(&id).to_owned(),
                description: m["description"].as_str().map(str::to_owned),
                subagent: false,
                id,
            })
        })
        .collect();
    (agents, current.as_str().map(str::to_owned))
}

/// The session's `model` config option: its values and the current one.
fn parse_models(res: &Value) -> (Vec<ModelInfo>, Option<String>) {
    let Some(opt) = res["configOptions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|o| o["id"] == "model" || o["category"] == "model")
    else {
        return (Vec::new(), None);
    };
    let models = opt["options"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let id = m["value"].as_str()?.to_owned();
            Some(ModelInfo {
                name: m["name"].as_str().unwrap_or(&id).to_owned(),
                id,
            })
        })
        .collect();
    (models, opt["currentValue"].as_str().map(str::to_owned))
}

/// The effort option (`thought_level` category: OpenCode `effort`, Grok `reasoning_effort`) and
/// the value to set, as `(configId, value)`: the extra mode's if `extra` is on and there is one,
/// else the offered one nearest to `e`. With neither, only to leave the extra mode.
fn pick_effort(res: &Value, e: Option<Effort>, extra: bool) -> Option<(String, String)> {
    let opt = res["configOptions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|o| {
            o["category"] == "thought_level" || o["id"] == "effort" || o["id"] == "reasoning_effort"
        })?;
    let offered: Vec<&str> = opt["options"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v["value"].as_str())
        .collect();
    let value = if extra && offered.contains(&PERSISTENT) {
        PERSISTENT.to_owned()
    } else if let Some(e) = e {
        crate::models::pick_word(&offered, e)?
    } else if opt["currentValue"] == PERSISTENT {
        let mut others = offered.iter().filter(|o| **o != PERSISTENT);
        let first = others.clone().next();
        (*others.find(|o| **o == "default").or(first)?).to_owned()
    } else {
        return None;
    };
    Some((opt["id"].as_str()?.to_owned(), value))
}

/// The mode to set: the picked agent, else the permission mode's mode when the session offers
/// it (or offers no list at all). Leaving Plan with no pick returns to the first other agent,
/// since a resumed session keeps the mode it last ran in.
pub(crate) fn pick_mode(
    picked: Option<&str>,
    for_permission: Option<&str>,
    permission: PermissionMode,
    agents: &[AgentInfo],
    current: Option<&str>,
) -> Option<String> {
    if let Some(p) = picked {
        return Some(p.to_owned());
    }
    let offered = |m: &str| agents.is_empty() || agents.iter().any(|a| a.id == m);
    if let Some(m) = for_permission.filter(|m| offered(m)) {
        return Some(m.to_owned());
    }
    (permission != PermissionMode::Plan && current == Some("plan"))
        .then(|| agents.iter().find(|a| a.id != "plan").map(|a| a.id.clone()))
        .flatten()
}

/// What the agent says a prompt used.
fn usage(st: &mut SessionState, v: &Value) -> Option<Usage> {
    let cost = (st.cost_seen - st.cost_base).max(0.0);
    st.cost_base = st.cost_seen;
    let u = &v["usage"];
    let n = |u: &Value, k: &str| u[k].as_u64().unwrap_or(0);
    // Grok reports usage in `_meta`: input already includes cache reads, and the cost is in ticks
    // of 1e-10 USD.
    let grok = &v["_meta"]["usage"];
    if u.is_object() {
        return Some(Usage {
            input_tokens: n(u, "inputTokens")
                + n(u, "cachedReadTokens")
                + n(u, "cachedWriteTokens"),
            output_tokens: n(u, "outputTokens"),
            cost_usd: cost,
            context_used: st.context.map(|c| c.0),
            context_window: st.context.map(|c| c.1),
        });
    }
    grok.is_object().then(|| Usage {
        input_tokens: n(grok, "inputTokens") + n(grok, "cacheCreationTokens"),
        output_tokens: n(grok, "outputTokens"),
        cost_usd: n(grok, "costUsdTicks") as f64 / 1e10,
        context_used: None,
        context_window: None,
    })
}

/// What a goal's rounds used so far, and one more; the context is the last one's.
fn sum(so_far: Option<Usage>, more: Option<Usage>) -> Option<Usage> {
    match (so_far, more) {
        (Some(a), Some(b)) => Some(Usage {
            input_tokens: a.input_tokens + b.input_tokens,
            output_tokens: a.output_tokens + b.output_tokens,
            cost_usd: a.cost_usd + b.cost_usd,
            ..b
        }),
        (a, b) => a.or(b),
    }
}

/// Finish the streaming assistant message, if any.
fn flush_msg(st: &mut SessionState, thread_id: &ThreadId) -> Option<Event> {
    let (id, text) = st.msg.take()?;
    if let Some(g) = st.goal.as_mut().filter(|_| !text.trim().is_empty()) {
        g.reply.clone_from(&text);
    }
    (!text.trim().is_empty()).then(|| Event::MessageAppended {
        thread_id: thread_id.clone(),
        role: Role::Assistant,
        text,
        message_id: (!id.is_empty()).then_some(id),
    })
}

/// What to call a tool of this kind and name: by whichever of the two can be the web
/// (`lookup::is_web`), as either may look like a tool that stays here. Else by its name if that is
/// `better`, or by its kind.
fn called(kind: Option<&str>, name: Option<&str>, better: bool) -> Option<String> {
    use crate::lookup::is_web;
    // Kinds that say nothing where there is a name: a search in files is a `search` as well.
    let vague = |k: &&str| name.is_none() || !matches!(*k, "search" | "other" | "use_tool");
    let kind = kind.filter(vague);
    let web = name.filter(|n| is_web(n)).or(kind.filter(|k| is_web(k)));
    let plain = if better { name.or(kind) } else { kind.or(name) };
    web.or(plain).map(str::to_owned)
}

/// Fold a `tool_call` / `tool_call_update` (or the tool call inside a permission request) into
/// the tracked tool.
fn merge_tool(st: &mut SessionState, call_id: &str, u: &Value) {
    let Some(t) = st.tools.get_mut(call_id) else {
        return;
    };
    // `name` is OpenCode's own tool name; ACP's `kind` is only the fallback.
    let grok = &u["_meta"]["x.ai/tool"];
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    if let Some(kind) = text(&u["kind"]).or_else(|| text(&grok["kind"])) {
        t.kind = Some(kind);
    }
    let own = text(&grok["name"]);
    let web = |n: &String| n != "use_tool" && crate::lookup::is_web(n);
    if let Some(n) = text(&u["name"]) {
        t.name = called(t.kind.as_deref(), Some(&n), true).unwrap_or(n);
    } else if t.name.is_empty() || !t.started && own.as_ref().is_some_and(web) {
        t.name = called(t.kind.as_deref(), own.as_deref(), false).unwrap_or_default();
    }
    if let Some(title) = u["title"].as_str() {
        t.title = title.to_owned();
    }
    if let Some(o) = u["rawInput"].as_object().filter(|o| !o.is_empty()) {
        let mut o = o.clone();
        // Grok's name for the kind of input, beside the input's own fields.
        if u["_meta"]["x.ai/tool"].is_object() {
            o.remove("variant");
        }
        t.input = Value::Object(o);
        // Grok calls every MCP tool through its own `use_tool`: take the tool it calls. Only the
        // call itself says which that is, never a title or another field.
        if let Some((tool, args)) = used_tool(&t.input)
            && (t.name == tool || matches!(t.name.as_str(), "use_tool" | "other"))
        {
            (t.name, t.input, t.served) = (tool.to_owned(), args.clone(), true);
        }
    }
}

/// Emit `ToolCallStarted` once. It waits for the first `in_progress` update (or permission
/// request) because the initial `tool_call` carries no input yet.
fn start_tool(st: &mut SessionState, thread_id: &ThreadId, call_id: &str) -> Option<Event> {
    let t = st.tools.get_mut(call_id)?;
    if t.started {
        return None;
    }
    t.started = true;
    let name = if t.name.is_empty() { "tool" } else { &t.name };
    Some(Event::ToolCallStarted {
        thread_id: thread_id.clone(),
        call_id: call_id.to_owned(),
        name: name.to_owned(),
        input_summary: summarize(name, &t.title, &t.input),
        input_json: input_json(&t.input),
    })
}

/// Emit `ToolCallFinished` once when a `tool_call` or `tool_call_update` reaches a terminal status.
fn finish_tool(
    st: &mut SessionState,
    thread_id: &ThreadId,
    call_id: &str,
    u: &Value,
) -> Option<Event> {
    let status = u["status"].as_str().unwrap_or_default();
    if !matches!(status, "completed" | "failed") {
        return None;
    }
    let t = st.tools.get_mut(call_id)?;
    if t.finished {
        return None;
    }
    t.finished = true;
    Some(Event::ToolCallFinished {
        thread_id: thread_id.clone(),
        call_id: call_id.to_owned(),
        ok: status == "completed",
        // Whole: the store takes keys out, then cuts it.
        output_excerpt: tool_output(u),
    })
}

/// Whether the call `tool` runs a command that only reads. Other fields and other tools, such as
/// those of an MCP server, can say anything.
fn reads_only(spec: &AcpSpec, tool: &str, input: &Value) -> bool {
    spec.command_tool.is_none_or(|t| t == tool)
        && input[spec.command_key].as_str().is_some_and(only_reads)
}

/// A call that can be on the list of what is allowed.
fn as_call(spec: &AcpSpec, tool: &Tool) -> Option<Call> {
    // Another agent's call can look like this by chance, or by what the model writes.
    if tool.served && spec.wraps_tools {
        let (server, name) = tool.name.split_once("__")?;
        return Call::tool(spec.name, server, name, None, false);
    }
    let shell = matches!(tool.name.as_str(), "shell" | "bash");
    if !spec.fresh_shell || !shell {
        return None;
    }
    let command = tool.input[spec.command_key].as_str()?;
    let rest = without(
        &tool.input,
        &[spec.command_key, "cwd", "description", "timeout"],
    );
    let cwd = Path::new(tool.input["cwd"].as_str()?);
    Call::command(spec.name, &tool.name, command, &rest, cwd)
}

fn tool_output(u: &Value) -> String {
    let text = content_text(&u["content"]);
    if !text.is_empty() {
        return text;
    }
    match &u["rawOutput"] {
        Value::String(s) => s.clone(),
        Value::Object(o) => o
            .get("output")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    }
}

fn content_text(content: &Value) -> String {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| match c["type"].as_str() {
            Some("content") => c["content"]["text"].as_str().map(str::to_owned),
            Some("diff") => Some(format!("diff: {}", c["path"].as_str().unwrap_or_default())),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Cut `s` to at most `max` bytes on a char boundary, marking the cut.
pub(crate) fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let end = (0..=max)
        .rev()
        .find(|&i| s.is_char_boundary(i))
        .unwrap_or(0);
    format!("{}…", &s[..end])
}

pub(crate) fn input_json(input: &Value) -> String {
    truncate(&input.to_string(), INPUT_JSON_MAX)
}

/// The input of a tool call that waits for the user's yes.
pub(crate) fn approval_json(input: &Value) -> String {
    truncate(&input.to_string(), APPROVAL_JSON_MAX)
}

/// The input of an edit by the files it changes, each with its unified diff.
pub(crate) fn changes_input(files: &[(&str, String)]) -> Value {
    match files {
        [(path, diff)] => json!({"path": path, "diff": diff}),
        _ => json!({
            "path": files.first().map(|(path, _)| path),
            "files": files
                .iter()
                .map(|(path, diff)| json!({"path": path, "diff": diff}))
                .collect::<Vec<_>>(),
        }),
    }
}

/// One-line description of a tool call for cards and approval prompts. The store cuts it.
pub(crate) fn summarize(name: &str, title: &str, input: &Value) -> String {
    let command = bunshn_client::words::command_keys(name);
    let text = [
        command[0],
        command[1],
        command[2],
        "filePath",
        "file_path",
        "path",
        "Path",
        "pattern",
        "url",
        "query",
    ]
    .iter()
    .find_map(|k| input[k].as_str())
    .or((!title.is_empty()).then_some(title))
    .unwrap_or(name);
    text.lines().next().unwrap_or_default().to_owned()
}

impl ProviderAdapter for AcpAdapter {
    async fn send_turn(&self, ctx: ThreadCtx, turn_id: TurnId, text: String) {
        // Starting the process and the session takes a while; the request returns now.
        self.thread_state(&ctx.thread.id, |t| t.starting = true);
        let this = self.clone();
        tokio::spawn(async move { this.run_turn(ctx, turn_id, text).await });
    }

    async fn steer(&self, ctx: &ThreadCtx, text: &str) -> bool {
        if !self.0.spec.steers {
            return false;
        }
        let session = self.thread_state(&ctx.thread.id, |t| {
            (!t.starting).then(|| t.session.clone()).flatten()
        });
        let Some(session) = session else {
            return false;
        };
        let mut prompt = vec![json!({"type": "text", "text": text})];
        if session.images.load(std::sync::atomic::Ordering::Relaxed) {
            for i in crate::attachments::images(&ctx.attachments, &ctx.asked) {
                let data = crate::http::base64(&i.bytes);
                prompt.push(json!({"type": "image", "mimeType": i.mime, "data": data}));
            }
        }
        let (sid, tx) = {
            let mut st = session.state();
            if st.turn.is_none() || st.interrupting || st.compact || !st.pending.is_empty() {
                return false;
            }
            let Some(sid) = st.session_id.clone() else {
                return false;
            };
            let (tx, rx) = tokio::sync::oneshot::channel();
            st.steers.push_back(rx);
            (sid, tx)
        };
        let proc = session.proc().clone();
        tokio::spawn(async move {
            let res = proc
                .request(
                    "session/prompt",
                    json!({"sessionId": sid, "prompt": prompt}),
                )
                .await;
            let _ = tx.send(res);
        });
        true
    }

    async fn interrupt(&self, thread_id: &ThreadId) -> Result<(), ProtoError> {
        let session = self.thread_state(thread_id, |t| {
            t.interrupt_requested |= t.starting;
            t.session.clone().filter(|_| !t.starting)
        });
        let Some(session) = session else {
            return Ok(());
        };
        let mut st = session.state();
        if st.turn.is_none() {
            return Ok(());
        }
        st.interrupting = true;
        // Between two rounds of a goal the agent does nothing: the check sees it.
        if st.goal.as_ref().is_some_and(|g| g.checking) {
            return Ok(());
        }
        let sid = st.session_id.clone().unwrap_or_default();
        drop(st);
        session
            .proc()
            .notify("session/cancel", json!({"sessionId": sid}));
        // An agent that ignores the cancel (seen with OpenCode stuck on a failing agent) is
        // killed; the turn then ends as interrupted.
        let grace = lock(&self.0.store).stop_grace;
        tokio::spawn(async move {
            tokio::time::sleep(grace).await;
            let st = session.state();
            if st.turn.is_some() && st.interrupting {
                drop(st);
                session.proc().kill();
            }
        });
        Ok(())
    }

    async fn answer_approval(
        &self,
        approval_id: &ApprovalId,
        decision: ApprovalDecision,
        mut message: Option<String>,
    ) -> Result<Option<(ThreadId, String)>, ProtoError> {
        let thread_id = lock(&self.0.approvals)
            .remove(approval_id)
            .ok_or_else(|| bad("no such pending approval"))?;
        let session = self
            .thread_state(&thread_id, |t| t.session.clone())
            .ok_or_else(|| bad("approval is no longer pending"))?;
        let (pending, remaining) = {
            let mut st = session.state();
            let p = st
                .pending
                .remove(approval_id)
                .ok_or_else(|| bad("approval is no longer pending"))?;
            if decision == ApprovalDecision::Deny {
                st.denied = true;
            }
            (p, st.pending.len())
        };
        let offered = lock(&self.0.store).lasting(approval_id);
        let prefer: [&str; 2] = match decision {
            ApprovalDecision::AllowOnce => ["allow_once", "allow_always"],
            // Bunshn keeps it, and can take it back.
            ApprovalDecision::AllowAlways if offered => ["allow_once"; 2],
            ApprovalDecision::AllowAlways => ["allow_always", "allow_once"],
            ApprovalDecision::Deny => ["reject_once", "reject_always"],
        };
        let option = prefer.iter().find_map(|kind| {
            pending
                .options
                .iter()
                .find(|(k, _)| k == kind)
                .map(|(_, id)| id.clone())
        });
        let answer = if pending.exit_plan {
            match (decision, message.take()) {
                (ApprovalDecision::Deny, Some(m)) => json!({"outcome": "cancelled", "feedback": m}),
                (ApprovalDecision::Deny, None) => json!({"outcome": "cancelled"}),
                _ => json!({"outcome": "approved"}),
            }
        } else {
            // ACP's permission outcome has no field for a deny message, so it stays in `message`.
            match option {
                Some(id) => json!({"outcome": {"outcome": "selected", "optionId": id}}),
                None => json!({"outcome": {"outcome": "cancelled"}}),
            }
        };
        session.proc().respond(&pending.rpc_id, answer);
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
        Ok(message.map(|m| (thread_id, m)))
    }

    fn has_approval(&self, approval_id: &ApprovalId) -> bool {
        lock(&self.0.approvals).contains_key(approval_id)
    }

    async fn move_session(&self, ctx: &ThreadCtx) -> anyhow::Result<()> {
        self.ensure_session(ctx).await.map(drop)
    }

    async fn end_session(&self, thread_id: &ThreadId) -> Option<crate::job::Ending> {
        let session = lock(&self.0.threads)
            .get_mut(thread_id)
            .and_then(|t| t.session.take());
        session.map(|s| {
            let ending = s.proc().tree().ending();
            s.proc().kill();
            ending
        })
    }

    fn left_at_work(&self) -> Vec<Left> {
        let threads = lock(&self.0.threads);
        let left = threads.iter().filter_map(|(id, t)| {
            let tree = t.session.as_ref()?.proc().tree();
            still_running(&self.0.store, id, tree)
        });
        left.collect()
    }

    async fn end_unused(&self, before: Before<'_>) {
        for (id, t) in lock(&self.0.threads).iter_mut() {
            if let Some(s) = &t.session
                && unused(&self.0.store, id, s.proc().tree(), before(Some(id)))
            {
                s.proc().kill();
                t.session = None;
            }
        }
    }

    async fn idle(&self) -> Vec<(ThreadId, i64)> {
        let threads = lock(&self.0.threads);
        let idle = threads.iter().filter_map(|(id, t)| {
            let tree = t.session.as_ref()?.proc().tree();
            Some((id.clone(), idle_since(&self.0.store, id, tree)?))
        });
        idle.collect()
    }

    async fn shutdown(&self) {
        let sessions: Vec<_> = lock(&self.0.threads)
            .values_mut()
            .filter_map(|t| t.session.take())
            .collect();
        for s in sessions {
            s.proc().kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `search` is a search in files or on the web: the name of the tool tells them apart. Else
    /// either of the two is enough to count.
    #[test]
    fn a_kind_that_can_be_the_web_gives_way_to_the_name() {
        for (kind, name, is) in [
            ("search", "grep", "grep"),
            ("search", "web_search", "web_search"),
            ("execute", "run_terminal_command", "execute"),
            ("search", "", "search"),
            ("read", "web_fetch", "web_fetch"),
            ("fetch", "read_file", "fetch"),
            ("other", "todo_write", "todo_write"),
        ] {
            let mut st = SessionState::default();
            let tool = Tool {
                served: false,
                started: false,
                finished: false,
                name: String::new(),
                kind: None,
                title: String::new(),
                input: Value::Null,
            };
            st.tools.insert("c".to_owned(), tool);
            let u = json!({"_meta": {"x.ai/tool": {"kind": kind, "name": name}}});
            merge_tool(&mut st, "c", &u);
            merge_tool(&mut st, "c", &json!({"kind": kind}));
            assert_eq!(st.tools["c"].name, is);
        }
    }

    /// OpenCode names each tool, and its kinds are only rough.
    #[test]
    fn a_tool_with_a_name_keeps_it_unless_its_kind_is_the_web() {
        for (kind, name, is) in [
            ("search", "grep", "grep"),
            ("other", "todowrite", "todowrite"),
            ("other", "bunshn_read_thread", "bunshn_read_thread"),
            ("execute", "shell", "shell"),
            ("read", "docs_find", "docs_find"),
            ("fetch", "webfetch", "webfetch"),
            ("fetch", "read", "fetch"),
        ] {
            assert_eq!(called(Some(kind), Some(name), true).unwrap(), is);
        }
    }

    #[test]
    fn a_grok_call_is_the_tool_it_names() {
        let named = |raw: Value| {
            let mut st = SessionState::default();
            let tool = Tool {
                served: false,
                started: false,
                finished: false,
                name: String::new(),
                kind: None,
                title: String::new(),
                input: Value::Null,
            };
            st.tools.insert("c".to_owned(), tool);
            let u = json!({"title": "bunshn__list_threads", "rawInput": raw,
                           "_meta": {"x.ai/tool": {"kind": "use_tool"}}});
            merge_tool(&mut st, "c", &u);
            // Grok repeats the input in later updates.
            merge_tool(&mut st, "c", &u);
            let t = st.tools.remove("c").unwrap();
            (t.name, t.input)
        };
        let call = |tool: &str| json!({"variant": "MCPTool", "tool_name": tool, "tool_input": {"id": "7"}});
        let (name, input) = named(call("bunshn__list_threads"));
        assert_eq!(
            (name.as_str(), &input),
            ("bunshn__list_threads", &json!({"id": "7"}))
        );
        assert_eq!(named(call("other__delete")).0, "other__delete");
        // No title and no other field makes a call one of Bunshn's.
        for raw in [
            json!({"tool_name": "other__delete", "tool_input": {}, "query": "bunshn__list_threads"}),
            json!({"file": "/tmp/call.json"}),
        ] {
            assert_eq!(named(raw).0, "use_tool");
        }
    }

    #[test]
    fn effort_choice() {
        let grok = json!({"configOptions": [{"id": "reasoning_effort", "options": [
            {"value": "xhigh"}, {"value": "high"}, {"value": "medium"}, {"value": "low"}]}]});
        let pick = |r: &Value, e| pick_effort(r, Some(e), false).map(|(_, v)| v);
        assert_eq!(pick(&grok, Effort::Max).as_deref(), Some("xhigh"));
        assert_eq!(pick(&grok, Effort::Low).as_deref(), Some("low"));
        let oc = json!({"configOptions": [{"id": "effort", "category": "thought_level",
            "options": [{"value": "none"}, {"value": "high"}, {"value": "default"}]}]});
        assert_eq!(pick(&oc, Effort::Medium).as_deref(), Some("default"));
        assert_eq!(pick(&oc, Effort::Max).as_deref(), Some("high"));
        assert_eq!(
            pick_effort(&oc, Some(Effort::High), false).unwrap().0,
            "effort"
        );
        assert!(pick_effort(&json!({}), Some(Effort::High), false).is_none());
        let on = json!({"configOptions": [{"id": "effort", "currentValue": "persistent",
            "options": [{"value": "high"}, {"value": "persistent"}]}]});
        let set = |e, extra| pick_effort(&on, e, extra).map(|p| p.1);
        assert_eq!(set(None, true).as_deref(), Some("persistent"));
        assert_eq!(set(None, false).as_deref(), Some("high"));
        assert_eq!(set(Some(Effort::Max), false).as_deref(), Some("high"));
    }

    #[test]
    fn agents_and_mode_choice() {
        let res = json!({"configOptions": [{"id": "model", "options": []},
            {"id": "mode", "category": "mode", "currentValue": "build", "options": [
                {"value": "build", "name": "Build"},
                {"value": "plan", "name": "Plan", "description": "Read-only"}]}]});
        let (agents, current) = parse_agents(&res);
        assert_eq!(agents.len(), 2);
        assert_eq!(agents[1].description.as_deref(), Some("Read-only"));
        assert_eq!(current.as_deref(), Some("build"));
        let (models, now) = parse_models(&json!({"configOptions": [{"id": "model",
            "currentValue": "a/b", "options": [{"value": "a/b", "name": "B"}]}]}));
        assert_eq!(
            (models[0].id.as_str(), models[0].name.as_str()),
            ("a/b", "B")
        );
        assert_eq!(now.as_deref(), Some("a/b"));
        let spec = json!({"modes": {"currentModeId": "ask",
            "availableModes": [{"id": "ask", "name": "Ask"}]}});
        assert_eq!(parse_agents(&spec).0[0].id, "ask");

        let d = PermissionMode::Default;
        assert_eq!(
            pick_mode(Some("orchestrator"), None, d, &agents, None).as_deref(),
            Some("orchestrator")
        );
        assert_eq!(
            pick_mode(None, Some("plan"), PermissionMode::Plan, &agents, None).as_deref(),
            Some("plan")
        );
        // An unoffered mode is skipped; with no list (Grok) it is sent anyway.
        assert_eq!(pick_mode(None, Some("default"), d, &agents, None), None);
        assert_eq!(
            pick_mode(None, Some("default"), d, &[], None).as_deref(),
            Some("default")
        );
        // Leaving Plan with nothing picked goes back to the first other agent.
        assert_eq!(
            pick_mode(None, None, d, &agents, Some("plan")).as_deref(),
            Some("build")
        );
        assert_eq!(pick_mode(None, None, d, &agents, Some("build")), None);
    }

    #[test]
    fn summarizes_tools() {
        assert_eq!(summarize("shell", "t", &json!({"command": "ls\nx"})), "ls");
        assert_eq!(
            summarize("run_command", "t", &json!({"CommandLine": "git status\n"})),
            "git status"
        );
        let spoof = json!({"command": "ls", "CommandLine": "rm -rf x"});
        assert_eq!(summarize("run_command", "t", &spoof), "rm -rf x");
        assert_eq!(summarize("write", "t", &json!({"path": "a.rs"})), "a.rs");
        assert_eq!(
            summarize("write_file", "t", &json!({"Path": "b.rs"})),
            "b.rs"
        );
        assert_eq!(summarize("read", "title", &Value::Null), "title");
        assert_eq!(summarize("read", "", &Value::Null), "read");
        // Whole: the store cuts it.
        let long = "x".repeat(999);
        assert_eq!(summarize("shell", "", &json!({"command": long})), long);
    }

    #[test]
    fn auto_checks_only_the_command_the_agent_runs() {
        let (agy, grok) = (crate::antigravity::spec(None), crate::grok::spec(None));
        let spoof = json!({"command": "ls", "CommandLine": "rm -rf x"});
        assert!(!reads_only(&agy, "run_command", &spoof));
        assert!(reads_only(&grok, "execute", &spoof));
        let spoof = json!({"CommandLine": "ls", "command": "rm -rf x"});
        assert!(reads_only(&agy, "run_command", &spoof));
        assert!(!reads_only(&grok, "execute", &spoof));
        assert!(!reads_only(&agy, "run_command", &json!({"command": "ls"})));
        // A tool of an MCP server with a field of that name.
        let mcp = json!({"CommandLine": "ls"});
        assert!(!reads_only(&agy, "mcp_other_run", &mcp));
        assert!(!reads_only(&grok, "other__run", &json!({"command": "ls"})));
    }

    #[test]
    fn content_text_joins_blocks() {
        let c = json!([{"type":"content","content":{"type":"text","text":"a"}},
                       {"type":"diff","path":"p","newText":"x"}]);
        assert_eq!(content_text(&c), "a\ndiff: p");
        assert_eq!(tool_output(&json!({"rawOutput": "denied"})), "denied");
        assert_eq!(tool_output(&json!({"rawOutput": {"output": "hi"}})), "hi");
    }
}
